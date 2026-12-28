//! Audio capture via WASAPI.
//!
//! * System sound: loopback capture of the default playback device.
//! * Microphone (optional): default capture device or a device by name.
//!
//! Both sources are converted to 48 kHz / stereo / f32, mixed and passed to
//! the audio encoder as PCM16 blocks of 1024 frames each (AAC frame size).
//! The system sound provides the time base; during silence the loopback
//! thread itself creates silence packets so the audio track stays continuous.

use crate::config::{AppVolume, Config};
use crate::encoder::{RawAudioBlock, AUDIO_TRACK_GAME, AUDIO_TRACK_MIC};
use crate::log;
use anyhow::{anyhow, bail, Context, Result};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::{imp as wimp, Interface, GUID, HRESULT, IUnknown, IUnknown_Vtbl, PROPVARIANT};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemAlloc, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::Variant::VT_BLOB;

const OUT_RATE: u32 = 48_000;
const BLOCK_FRAMES: usize = 1024;
const SILENCE_FRAMES: usize = 480; // 10 ms
const WAVE_FORMAT_PCM_TAG: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;

#[derive(Debug, Clone, Copy)]
struct SampleFormat {
    channels: u16,
    rate: u32,
    bits: u16,
    bytes_per_sample: u16,
    block_align: u16,
    is_float: bool,
}

impl SampleFormat {
    unsafe fn from_waveformat(ptr: *const WAVEFORMATEX) -> Result<Self> {
        if ptr.is_null() {
            bail!("WAVEFORMATEX is empty");
        }
        // WAVEFORMATEX is packed (alignment 1): copy fields into local variables.
        let base = ptr as *const WAVEFORMATEX;
        let mut tag = std::ptr::addr_of!((*base).wFormatTag).read_unaligned();
        if tag == WAVE_FORMAT_EXTENSIBLE_TAG {
            let ext = ptr as *const WAVEFORMATEXTENSIBLE;
            // First 16 bits of the SubFormat GUID: 1 = PCM, 3 = IEEE float.
            let data1 = std::ptr::addr_of!((*ext).SubFormat.data1).read_unaligned();
            tag = (data1 & 0xFFFF) as u16;
        }
        let channels = std::ptr::addr_of!((*base).nChannels).read_unaligned();
        let rate = std::ptr::addr_of!((*base).nSamplesPerSec).read_unaligned();
        let bits = std::ptr::addr_of!((*base).wBitsPerSample).read_unaligned();
        let native_block_align = std::ptr::addr_of!((*base).nBlockAlign).read_unaligned();
        let is_float = tag == WAVE_FORMAT_IEEE_FLOAT;
        let is_pcm = tag == 1;
        if !is_float && !is_pcm {
            bail!("unsupported audio format (tag {tag})");
        }
        if channels == 0 || channels > 8 {
            bail!("unsupported channel count: {channels}");
        }
        if rate < 8_000 || rate > 192_000 {
            bail!("unsupported sample rate: {rate}");
        }
        let ok_bits = if is_float { bits == 32 } else { matches!(bits, 16 | 24 | 32) };
        if !ok_bits {
            bail!("unsupported bit depth: {bits} (float={is_float})");
        }
        let bytes_per_sample = bits / 8;
        let block_align = native_block_align.max(channels.saturating_mul(bytes_per_sample));
        if block_align < channels.saturating_mul(bytes_per_sample) {
            bail!("invalid block alignment");
        }
        Ok(Self {
            channels,
            rate,
            bits,
            bytes_per_sample,
            block_align,
            is_float,
        })
    }

    fn read_sample(&self, data: &[u8]) -> f32 {
        match (self.is_float, self.bits) {
            (true, 32) => f32::from_le_bytes([data[0], data[1], data[2], data[3]]),
            (false, 16) => i16::from_le_bytes([data[0], data[1]]) as f32 / 32768.0,
            (false, 24) => {
                let v = (data[0] as i32) | ((data[1] as i32) << 8) | ((data[2] as i32) << 16);
                let v = (v << 8) >> 8; // sign-extend
                v as f32 / 8_388_608.0
            }
            (false, 32) => i32::from_le_bytes([data[0], data[1], data[2], data[3]]) as f32 / 2_147_483_648.0,
            _ => 0.0,
        }
    }
}

/// Converts raw WASAPI frames to stereo f32 (L,R,L,R,...).
fn decode_to_stereo(raw: &[u8], fmt: &SampleFormat) -> Vec<f32> {
    if raw.is_empty() {
        return Vec::new();
    }
    let ba = fmt.block_align as usize;
    let ch = fmt.channels as usize;
    let bps = fmt.bytes_per_sample as usize;
    let frames = raw.len() / ba;
    let mut out = Vec::with_capacity(frames * 2);
    for f in 0..frames {
        let base = &raw[f * ba..f * ba + ba];
        let s = |i: usize| -> f32 {
            let start = i * bps;
            if start + bps <= base.len() {
                fmt.read_sample(&base[start..start + bps])
            } else {
                0.0
            }
        };
        let (l, r) = match ch {
            1 => {
                let m = s(0);
                (m, m)
            }
            2 => (s(0), s(1)),
            3 => (s(0) + 0.7071 * s(2), s(1) + 0.7071 * s(2)),
            4 => (s(0) + 0.7071 * s(2), s(1) + 0.7071 * s(3)),
            n if n >= 6 => {
                // 5.1 standard order: FL FR FC LFE BL BR; LFE is ignored.
                let c = s(2);
                (s(0) + 0.7071 * c + 0.7071 * s(4), s(1) + 0.7071 * c + 0.7071 * s(5))
            }
            _ => (s(0), s(1)),
        };
        out.push(l);
        out.push(r);
    }
    out
}

/// Linear interpolation from `in_rate` to 48 kHz (stereo). At 48 kHz exactly
/// a copy. For 44.1 kHz and similar good enough for game sound.
fn resample_to_48k(input: &[f32], in_rate: u32) -> Vec<f32> {
    let in_frames = input.len() / 2;
    if in_frames == 0 {
        return Vec::new();
    }
    if in_rate == OUT_RATE {
        return input.to_vec();
    }
    let out_frames =
        (((in_frames as u64) * OUT_RATE as u64 + (in_rate as u64) / 2) / in_rate as u64) as usize;
    let out_frames = out_frames.max(1);
    let step = in_rate as f64 / OUT_RATE as f64;
    let mut out = Vec::with_capacity(out_frames * 2);
    for i in 0..out_frames {
        let pos = (i as f64 * step).min((in_frames - 1) as f64);
        let i0 = pos.floor() as usize;
        let i1 = (i0 + 1).min(in_frames - 1);
        let frac = (pos - i0 as f64) as f32;
        for c in 0..2 {
            let a = input[i0 * 2 + c];
            let b = input[i1 * 2 + c];
            out.push(a + (b - a) * frac);
        }
    }
    out
}

fn qpc_now_100ns() -> i64 {
    unsafe {
        let mut counter = 0i64;
        let mut freq = 0i64;
        if QueryPerformanceCounter(&mut counter).is_err()
            || QueryPerformanceFrequency(&mut freq).is_err()
            || freq <= 0
        {
            return 0;
        }
        ((counter as i128) * 10_000_000 / (freq as i128)) as i64
    }
}

fn device_name(device: &IMMDevice) -> String {
    let name = (|| -> Result<String> {
        let store = unsafe { device.OpenPropertyStore(STGM_READ)? };
        let prop = unsafe { store.GetValue(&PKEY_Device_FriendlyName)? };
        Ok(prop.to_string())
    })();
    name.unwrap_or_else(|_| "Unknown device".to_string())
}

/// Live adjustable volumes (f32 bits in atomics). The mixer reads them on
/// every block, so the sliders take effect without restarting audio capture.
pub struct VolumeControl {
    system: AtomicU32,
    microphone: AtomicU32,
    /// Volume per app (process name lower case, without ".exe"). Read once per
    /// audio block, no extra threads.
    app_volumes: Mutex<Vec<(String, f32)>>,
}

impl VolumeControl {
    pub fn new(system: f32, microphone: f32) -> Arc<Self> {
        Arc::new(Self {
            system: AtomicU32::new(system.to_bits()),
            microphone: AtomicU32::new(microphone.to_bits()),
            app_volumes: Mutex::new(Vec::new()),
        })
    }

    pub fn set(&self, system: f32, microphone: f32) {
        self.system.store(system.to_bits(), Ordering::Relaxed);
        self.microphone.store(microphone.to_bits(), Ordering::Relaxed);
    }

    pub fn system(&self) -> f32 {
        f32::from_bits(self.system.load(Ordering::Relaxed))
    }

    pub fn microphone(&self) -> f32 {
        f32::from_bits(self.microphone.load(Ordering::Relaxed))
    }

    pub fn set_app_volumes(&self, volumes: &[AppVolume]) {
        let list: Vec<(String, f32)> = volumes
            .iter()
            .map(|a| (normalize_app_name(&a.name), a.volume.clamp(0.0, 2.0)))
            .filter(|(n, _)| !n.is_empty())
            .collect();
        if let Ok(mut guard) = self.app_volumes.lock() {
            *guard = list;
        }
    }

    fn app_volumes_snapshot(&self) -> Vec<(String, f32)> {
        self.app_volumes
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

/// Process name for comparisons: lower case, without path and without ".exe".
fn normalize_app_name(name: &str) -> String {
    let trimmed = name.trim();
    let base = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    let stem = base.strip_suffix(".exe").or_else(|| base.strip_suffix(".EXE")).unwrap_or(base);
    stem.trim().to_lowercase()
}

fn app_gain(list: &[(String, f32)], name: &str) -> f32 {
    let key = normalize_app_name(name);
    list.iter()
        .find(|(n, _)| *n == key)
        .map(|(_, v)| *v)
        .unwrap_or(1.0)
}

/// Live diagnostics for the UI microphone meter.
#[derive(Default)]
pub struct AudioStats {
    /// Short-lived microphone level (0.0..1.0) for the live meter in the UI.
    mic_level_bits: AtomicU32,
}

#[derive(Debug, Clone, Copy)]
pub struct AudioStatsSnapshot {
    /// Current microphone level with decay (0.0..1.0).
    pub mic_level: f32,
}

impl AudioStats {
    pub fn snapshot(&self) -> AudioStatsSnapshot {
        AudioStatsSnapshot {
            mic_level: f32::from_bits(self.mic_level_bits.load(Ordering::Relaxed)),
        }
    }

    /// Fast attack, slow release: keeps the live meter smooth without any timer.
    fn set_level(slot: &AtomicU32, value: f32) -> f32 {
        let prev = f32::from_bits(slot.load(Ordering::Relaxed));
        let next = value.max(prev * 0.80).clamp(0.0, 1.0);
        slot.store(next.to_bits(), Ordering::Relaxed);
        next
    }
}

/// An opened WASAPI capture client (loopback or microphone).
struct CaptureClient {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    format: SampleFormat,
    name: String,
    /// Endpoint ID of the playback device this client captures (loopback).
    id: String,
}

impl CaptureClient {
    fn open(device: &IMMDevice, loopback: bool) -> Result<Self> {
        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None)? };
        Self::from_client(client, loopback)
    }

    fn from_client(client: IAudioClient, loopback: bool) -> Result<Self> {
        let mix_ptr = unsafe { client.GetMixFormat()? };
        let format_res = unsafe { SampleFormat::from_waveformat(mix_ptr) };
        let flags = if loopback { AUDCLNT_STREAMFLAGS_LOOPBACK } else { 0 };
        // 500 ms buffer; read by polling every few milliseconds.
        let init_res =
            unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 5_000_000, 0, mix_ptr, None) };
        unsafe { CoTaskMemFree(Some(mix_ptr as *const c_void)) };
        let format = format_res.context("audio format not supported")?;
        init_res.context("audio client could not be initialized")?;
        let capture: IAudioCaptureClient = unsafe { client.GetService()? };
        Ok(Self {
            client,
            capture,
            format,
            name: String::new(),
            id: String::new(),
        })
    }

    /// Process loopback clients are virtual devices: GetMixFormat is not
    /// implemented there (E_NOTIMPL). Windows accepts a plain PCM format;
    /// 48 kHz / stereo / 16 bit matches the rest of the audio pipeline.
    fn from_process_client(client: IAudioClient) -> Result<Self> {
        let mut fmt: WAVEFORMATEX = unsafe { std::mem::zeroed() };
        fmt.wFormatTag = WAVE_FORMAT_PCM_TAG;
        fmt.nChannels = 2;
        fmt.nSamplesPerSec = OUT_RATE;
        fmt.wBitsPerSample = 16;
        fmt.nBlockAlign = 4;
        fmt.nAvgBytesPerSec = OUT_RATE * 4;
        fmt.cbSize = 0;
        unsafe {
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK,
                    5_000_000,
                    0,
                    &fmt,
                    None,
                )
                .context("audio client could not be initialized (process loopback)")?;
        }
        let capture: IAudioCaptureClient = unsafe { client.GetService()? };
        Ok(Self {
            client,
            capture,
            format: SampleFormat {
                channels: 2,
                rate: OUT_RATE,
                bits: 16,
                bytes_per_sample: 2,
                block_align: 4,
                is_float: false,
            },
            name: String::new(),
            id: String::new(),
        })
    }

    fn start(&self) -> Result<()> {
        unsafe { self.client.Start()? };
        Ok(())
    }
}

/// Opens a loopback client on one playback device: the endpoint with the
/// given ID when it still exists, otherwise the current default device.
fn open_loopback_on(device_id: Option<&str>) -> Result<CaptureClient> {
    let enumerator: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
    let device = match device_id {
        Some(id) if !id.is_empty() => {
            let key = windows::core::HSTRING::from(id);
            match unsafe { enumerator.GetDevice(&key) } {
                Ok(d) => d,
                Err(_) => unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
                    .context("no default playback device found")?,
            }
        }
        _ => unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
            .context("no default playback device found")?,
    };
    let mut c = CaptureClient::open(&device, true).context("System sound (loopback)")?;
    c.name = device_name(&device);
    c.id = unsafe { device.GetId() }
        .ok()
        .and_then(|p| unsafe { p.to_string() }.ok())
        .unwrap_or_default();
    Ok(c)
}

fn open_loopback() -> Result<CaptureClient> {
    open_loopback_on(None)
}

/// Opens and starts a playback device again: `device_id` when given (the
/// endpoint where sound is playing), otherwise the current default device.
fn reopen_loopback_started(device_id: Option<&str>) -> Result<CaptureClient> {
    let c = open_loopback_on(device_id)?;
    c.start()?;
    Ok(c)
}

/// Delay before the next reconnect attempt: first retry is immediate, then
/// 500 ms, 1 s, 2 s, and at most every 2 s. Repeated warnings are limited to
/// one every 30 s.
const AUDIO_RETRY_WARN_MS: u64 = 30_000;

/// State for reinitializing one capture stream (system sound or microphone).
/// Kept free of WASAPI calls so the log/backoff rules can be unit-tested.
struct AudioRetry {
    attempts: u32,
    lost: bool,
    last_warn_ms: u64,
}

impl AudioRetry {
    fn new() -> Self {
        Self {
            attempts: 0,
            lost: false,
            last_warn_ms: 0,
        }
    }

    /// The stream was lost (e.g. AUDCLNT_E_DEVICE_INVALIDATED). Returns true
    /// when a WARN should be logged now (first loss only).
    fn on_lost(&mut self, now_ms: u64) -> bool {
        if !self.lost {
            self.lost = true;
            self.attempts = 0;
            self.last_warn_ms = now_ms;
            true
        } else {
            self.warn_due(now_ms)
        }
    }

    /// A reconnect attempt failed. Returns the delay in ms until the next try.
    fn on_retry_failed(&mut self) -> u64 {
        self.attempts = self.attempts.saturating_add(1);
        match self.attempts {
            1 => 500,
            2 => 1000,
            _ => 2000,
        }
    }

    /// True when a repeated WARN is due (at most one every 30 s).
    fn warn_due(&mut self, now_ms: u64) -> bool {
        if now_ms.saturating_sub(self.last_warn_ms) >= AUDIO_RETRY_WARN_MS {
            self.last_warn_ms = now_ms;
            true
        } else {
            false
        }
    }

    /// The stream delivers data again. Returns true when the recovery INFO
    /// should be logged now (once per recovery).
    fn on_recovered(&mut self) -> bool {
        self.attempts = 0;
        if self.lost {
            self.lost = false;
            true
        } else {
            false
        }
    }
}

/// Returns the Windows HRESULT inside an anyhow error chain, if present.
fn audio_error_code(e: &anyhow::Error) -> Option<i32> {
    for cause in e.chain() {
        if let Some(w) = cause.downcast_ref::<windows::core::Error>() {
            return Some(w.code().0);
        }
    }
    None
}

/// Short readable description of an audio device error for the log.
fn audio_error_text(e: &anyhow::Error) -> String {
    match audio_error_code(e).map(|c| c as u32) {
        Some(0x8889000A) => "device is in use by another program (0x8889000A)".to_string(),
        Some(0x88890004) => "device was removed or changed (0x88890004)".to_string(),
        Some(0x80070005) => "access denied, device is in exclusive use (0x80070005)".to_string(),
        Some(0x88890008) => "unsupported audio format (0x88890008)".to_string(),
        Some(0x88890007) => "loopback client not initialized for the device format (0x88890007)".to_string(),
        Some(code) => format!("0x{code:08X}"),
        None => format!("{e:#}"),
    }
}

/// Lists active capture devices (display names) for the UI.
pub fn list_microphones() -> Vec<String> {
    let mut names = Vec::new();
    let enumerator: IMMDeviceEnumerator = match unsafe {
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
    } {
        Ok(e) => e,
        Err(_) => return names,
    };
    let Ok(collection) = (unsafe { enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) }) else {
        return names;
    };
    let count = unsafe { collection.GetCount().unwrap_or(0) };
    for i in 0..count {
        let Ok(dev) = (unsafe { collection.Item(i) }) else {
            continue;
        };
        let name = device_name(&dev);
        if !name.trim().is_empty() && !names.iter().any(|n: &String| n == &name) {
            names.push(name);
        }
    }
    names
}

/// Maps the process name (without path and without ".exe") to a PID.
pub(crate) fn process_exe_name(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 260];
        let mut len = buf.len() as u32;
        let res = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = windows::Win32::Foundation::CloseHandle(handle);
        res.ok()?;
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        let base = full.rsplit(['\\', '/']).next().unwrap_or(&full);
        let stem = base
            .strip_suffix(".exe")
            .or_else(|| base.strip_suffix(".EXE"))
            .unwrap_or(base)
            .trim();
        if stem.is_empty() {
            None
        } else {
            Some(stem.to_string())
        }
    }
}

/// Active audio sessions on the default playback device as (app name, PID).
fn enumerate_active_apps() -> Vec<(String, u32)> {
    let mut out: Vec<(String, u32)> = Vec::new();
    unsafe {
        let Ok(enumerator) = CoCreateInstance::<_, IMMDeviceEnumerator>(
            &MMDeviceEnumerator,
            None,
            CLSCTX_ALL,
        ) else {
            return out;
        };
        let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
            return out;
        };
        let Ok(mgr) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
            return out;
        };
        let Ok(sessions) = mgr.GetSessionEnumerator() else {
            return out;
        };
        let count = sessions.GetCount().unwrap_or(0);
        for i in 0..count {
            let Ok(ctrl) = sessions.GetSession(i) else {
                continue;
            };
            if ctrl.GetState().map(|s| s != AudioSessionStateActive).unwrap_or(true) {
                continue;
            }
            let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let Ok(pid) = ctrl2.GetProcessId() else {
                continue;
            };
            let Some(name) = process_exe_name(pid) else {
                continue;
            };
            if name.eq_ignore_ascii_case("audiodg") || name.eq_ignore_ascii_case("saintclip") {
                continue;
            }
            if !out.iter().any(|(n, _)| n.eq_ignore_ascii_case(&name)) {
                out.push((name, pid));
            }
        }
    }
    out.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    out
}

/// Lists apps with active audio playback (process name without ".exe").
/// Called only from the UI when the app list is opened, no timer.
pub fn list_audio_apps() -> Vec<String> {
    enumerate_active_apps().into_iter().map(|(n, _)| n).collect()
}

/// Completion handler for ActivateAudioInterfaceAsync (process loopback).
/// Hand-written COM object because windows-core is not a direct crate.
#[repr(C)]
struct ActivationHandler {
    vtbl: *const IActivateAudioInterfaceCompletionHandler_Vtbl,
    refcount: AtomicU32,
    done: Mutex<Option<Sender<Option<IUnknown>>>>,
}

unsafe extern "system" fn handler_qi(
    this: *mut c_void,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || iid.is_null() {
        return HRESULT(-2147467261); // E_POINTER
    }
    let wanted = *iid;
    // The handler is free-threaded (mutex + channel, atomics only). Report it
    // as agile (IAgileObject) so the activation can complete on another
    // apartment's thread; without this ActivateAudioInterfaceAsync fails for
    // process loopback with 0x8000000E when called from an MTA thread.
    const IID_AGILE_OBJECT: GUID = GUID::from_u128(0x94EA2B94_E9CC_49E0_C0FF_EE64CA8F5B90);
    if wanted == IUnknown::IID
        || wanted == IActivateAudioInterfaceCompletionHandler::IID
        || wanted == IID_AGILE_OBJECT
    {
        handler_addref(this);
        *out = this;
        HRESULT(0)
    } else {
        *out = std::ptr::null_mut();
        HRESULT(-2147467262) // E_NOINTERFACE
    }
}

unsafe extern "system" fn handler_addref(this: *mut c_void) -> u32 {
    let handler = &*(this as *const ActivationHandler);
    handler.refcount.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn handler_release(this: *mut c_void) -> u32 {
    let handler = &*(this as *const ActivationHandler);
    let prev = handler.refcount.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut ActivationHandler));
        0
    } else {
        prev - 1
    }
}

unsafe extern "system" fn handler_activate_completed(
    this: *mut c_void,
    activateoperation: *mut c_void,
) -> HRESULT {
    if this.is_null() || activateoperation.is_null() {
        return HRESULT(-2147467261); // E_POINTER
    }
    let handler = &*(this as *const ActivationHandler);
    // The operation pointer is borrowed from the caller. Wrapping it in
    // ManuallyDrop prevents a Release of a reference this callback does not
    // own (that would free the operation while COM still uses it).
    let op = std::mem::ManuallyDrop::new(IActivateAudioInterfaceAsyncOperation::from_raw(
        activateoperation,
    ));
    let mut hr = HRESULT(0);
    let mut unk: Option<IUnknown> = None;
    let _ = op.GetActivateResult(&mut hr, &mut unk);
    let result = if hr.0 >= 0 { unk } else { None };
    if let Ok(mut guard) = handler.done.lock() {
        if let Some(tx) = guard.take() {
            let _ = tx.send(result);
        }
    }
    HRESULT(0)
}

static HANDLER_VTBL: IActivateAudioInterfaceCompletionHandler_Vtbl =
    IActivateAudioInterfaceCompletionHandler_Vtbl {
        base__: IUnknown_Vtbl {
            QueryInterface: handler_qi,
            AddRef: handler_addref,
            Release: handler_release,
        },
        ActivateCompleted: handler_activate_completed,
    };

/// Opens a process loopback stream for a PID (Windows 10 2004+).
/// Never changes the Windows volume, but delivers the app's sound separately.
fn open_process_loopback(pid: u32) -> Result<CaptureClient> {
    unsafe {
        let size = std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>();
        let blob = CoTaskMemAlloc(size) as *mut AUDIOCLIENT_ACTIVATION_PARAMS;
        if blob.is_null() {
            bail!("memory for audio parameters failed");
        }
        std::ptr::write(
            blob,
            AUDIOCLIENT_ACTIVATION_PARAMS {
                ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
                Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                    ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                        TargetProcessId: pid,
                        ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                    },
                },
            },
        );
        let mut raw: wimp::PROPVARIANT = std::mem::zeroed();
        {
            let inner = &mut raw.Anonymous.Anonymous;
            inner.vt = VT_BLOB.0;
            inner.Anonymous.blob = wimp::BLOB {
                cbSize: size as u32,
                pBlobData: blob as *mut u8,
            };
        }
        // PROPVARIANT frees the BLOB on drop via CoTaskMemFree.
        let pv = PROPVARIANT::from_raw(raw);
        let (tx, rx) = channel::<Option<IUnknown>>();
        let raw_handler = Box::into_raw(Box::new(ActivationHandler {
            vtbl: &HANDLER_VTBL,
            refcount: AtomicU32::new(1),
            done: Mutex::new(Some(tx)),
        }));
        let handler = IActivateAudioInterfaceCompletionHandler::from_raw(raw_handler as *mut c_void);
        let activation = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&pv),
            &handler,
        );
        drop(handler);
        let op = activation.context("ActivateAudioInterfaceAsync (process loopback)")?;
        let result = rx.recv_timeout(Duration::from_secs(3));
        drop(op);
        drop(pv);
        match result {
            Ok(Some(unk)) => {
                let client: IAudioClient = unk.cast()?;
                CaptureClient::from_process_client(client)
            }
            Ok(None) => bail!("process loopback activation failed (PID {pid})"),
            Err(_) => bail!("process loopback activation timed out (PID {pid})"),
        }
    }
}

/// Opens the microphone as configured. `Ok(None)` = intentionally off.
fn open_microphone(request: &str) -> Result<Option<CaptureClient>> {
    let req = request.trim();
    if req.is_empty()
        || req.eq_ignore_ascii_case("off")
        || req.eq_ignore_ascii_case("aus")
        || req == "-"
    {
        return Ok(None);
    }
    let enumerator: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
    let use_default = req.eq_ignore_ascii_case("default") || req.eq_ignore_ascii_case("standard");
    let device = if use_default {
        unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) }
            .context("no default capture device found")?
    } else {
        let collection = unsafe { enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)? };
        let count = unsafe { collection.GetCount()? };
        let lower = req.to_lowercase();
        let mut exact: Option<IMMDevice> = None;
        let mut partial: Option<IMMDevice> = None;
        for i in 0..count {
            let Ok(dev) = (unsafe { collection.Item(i) }) else {
                continue;
            };
            let name = device_name(&dev);
            let name_l = name.to_lowercase();
            if name_l == lower && exact.is_none() {
                exact = Some(dev);
            } else if partial.is_none() && name_l.contains(&lower) {
                partial = Some(dev);
            }
        }
        exact
            .or(partial)
            .ok_or_else(|| anyhow!("microphone \"{req}\" not found"))?
    };
    let mut c = CaptureClient::open(&device, false).context("microphone")?;
    c.name = device_name(&device);
    Ok(Some(c))
}

/// Opens and starts the microphone again. A missing named device falls back to
/// the current default microphone.
fn reopen_microphone_started(request: &str) -> Result<CaptureClient> {
    let is_default = request.trim().is_empty()
        || request.eq_ignore_ascii_case("default")
        || request.eq_ignore_ascii_case("standard");
    let open = |req: &str| -> Result<CaptureClient> {
        let c = open_microphone(req)?
            .ok_or_else(|| anyhow!("microphone is turned off"))?;
        c.start()?;
        Ok(c)
    };
    match open(request) {
        Ok(c) => Ok(c),
        Err(_) if !is_default => open("default"),
        Err(e) => Err(e),
    }
}

/// Reads all currently available frames (raw + count).
///
/// The whole ready buffer is drained in one call. A full buffer (e.g. after
/// the capture thread was delayed by system load for more than the buffer
/// length) must be read completely: skipping it when `padding == buffer_size`
/// left the stream silent forever while the device still reported "available".
fn get_available(client: &CaptureClient) -> Result<(Vec<u8>, u32)> {
    let buffer_size = unsafe { client.client.GetBufferSize() }.unwrap_or(0);
    let block_align = client.format.block_align as usize;
    let mut out: Vec<u8> = Vec::new();
    let mut total: u32 = 0;
    // At most one full buffer (500 ms) per call.
    for _ in 0..128 {
        // Process loopback clients do not implement GetCurrentPadding
        // (E_NOTIMPL); the capture-side packet size is the portable count.
        let padding = match unsafe { client.client.GetCurrentPadding() } {
            Ok(p) => p,
            Err(_) => unsafe { client.capture.GetNextPacketSize() }.unwrap_or(0),
        };
        if padding == 0 || (buffer_size > 0 && total >= buffer_size) {
            break;
        }
        let mut data: *mut u8 = std::ptr::null_mut();
        let mut frames: u32 = 0;
        let mut flags: u32 = 0;
        unsafe {
            client
                .capture
                .GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
        }
        if frames == 0 {
            break;
        }
        let byte_len = frames as usize * block_align;
        let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
        if silent || data.is_null() {
            out.extend(std::iter::repeat(0u8).take(byte_len));
        } else {
            let slice = unsafe { std::slice::from_raw_parts(data, byte_len) };
            out.extend_from_slice(slice);
        }
        unsafe { client.capture.ReleaseBuffer(frames)? }
        total = total.saturating_add(frames);
    }
    Ok((out, total))
}

/// One active playback endpoint with its current master peak (0.0..1.0).
struct RenderEndpointPeak {
    id: String,
    name: String,
    peak: f32,
}

/// Master peaks of all active playback endpoints. Polled at most twice a
/// second by the loopback watchdog, so it costs no CPU during normal capture.
fn render_endpoint_peaks() -> Vec<RenderEndpointPeak> {
    let mut out = Vec::new();
    unsafe {
        let Ok(enumerator) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
            return out;
        };
        let Ok(collection) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else {
            return out;
        };
        let count = collection.GetCount().unwrap_or(0).min(16);
        for i in 0..count {
            let Ok(device) = collection.Item(i) else {
                continue;
            };
            let id = device
                .GetId()
                .ok()
                .and_then(|p| p.to_string().ok())
                .unwrap_or_default();
            let peak = device
                .Activate::<IAudioMeterInformation>(CLSCTX_ALL, None)
                .ok()
                .and_then(|m| m.GetPeakValue().ok())
                .unwrap_or(0.0);
            out.push(RenderEndpointPeak {
                id,
                name: device_name(&device),
                peak,
            });
        }
    }
    out
}

/// Loopback watchdog: a stream that delivered only silence for this long is
/// checked against the playback endpoint meters.
const LOOPBACK_SILENT_WAIT_MS: u128 = 2_000;
/// Interval of the endpoint meter check while the loopback is silent.
const LOOPBACK_PROBE_MS: u64 = 500;
/// Meter peak above which an endpoint is treated as playing sound.
const LOOPBACK_LOUD_PEAK: f32 = 0.004;
/// Sample level above which a loopback packet counts as real signal.
const LOOPBACK_SIGNAL_PEAK: f32 = 0.0005;

#[derive(Debug, Clone, PartialEq, Eq)]
enum LoopbackAction {
    /// Nothing to do: no sound on any endpoint (genuine silence, or the app
    /// bypasses the Windows mix such as ASIO / exclusive mode).
    None,
    /// The captured endpoint plays sound but the loopback delivers only
    /// silence: the stream is stuck, open it again.
    Reopen,
    /// Sound plays on another endpoint (default device switched, or an app
    /// keeps playing on the old device): capture that endpoint instead.
    Switch(String),
}

/// Decides what the loopback watchdog does after `silent_ms` without real
/// signal. `endpoints` holds (endpoint ID, meter peak) of all active playback
/// devices. Kept free of WASAPI calls so the rules can be unit-tested.
fn loopback_action(captured_id: &str, silent_ms: u128, endpoints: &[(String, f32)]) -> LoopbackAction {
    if silent_ms < LOOPBACK_SILENT_WAIT_MS {
        return LoopbackAction::None;
    }
    let captured_peak = endpoints
        .iter()
        .find(|(id, _)| id == captured_id)
        .map(|(_, p)| *p)
        .unwrap_or(0.0);
    if captured_peak > LOOPBACK_LOUD_PEAK {
        return LoopbackAction::Reopen;
    }
    let loudest = endpoints
        .iter()
        .filter(|(id, p)| id != captured_id && *p > LOOPBACK_LOUD_PEAK)
        .max_by(|a, b| a.1.total_cmp(&b.1));
    match loudest {
        Some((id, _)) => LoopbackAction::Switch(id.clone()),
        None => LoopbackAction::None,
    }
}

/// Detects a capture stream that reports "available" but delivers no data.
/// Kept free of WASAPI calls so the rules can be unit-tested.
struct StallWatch {
    last_data: Instant,
}

/// Microphone: a live capture stream delivers packets at least every few ms.
const STALL_MIC_WAIT_MS: u128 = 3_000;

impl StallWatch {
    fn new(now: Instant) -> Self {
        Self { last_data: now }
    }

    fn on_data(&mut self, now: Instant) {
        self.last_data = now;
    }

    fn quiet_ms(&self, now: Instant) -> u128 {
        now.saturating_duration_since(self.last_data).as_millis()
    }

    /// Microphone: true after 3 s without any packet.
    fn mic_stalled(&self, now: Instant) -> bool {
        self.quiet_ms(now) >= STALL_MIC_WAIT_MS
    }
}

/// WASAPI interfaces are COM objects without the `Send` marker. Each client is
/// used exclusively in exactly one thread, so the thread switch right after
/// opening is safe.
struct SendClient(CaptureClient);
unsafe impl Send for SendClient {}
impl SendClient {
    fn into_inner(self) -> CaptureClient {
        self.0
    }
}

/// Mixer input: system sound, a single app or microphone.
enum MixerInput {
    System { end_pts: i64, frames: Vec<f32> },
    App { name: String, end_pts: i64, frames: Vec<f32> },
    Microphone { frames: Vec<f32> },
}

/// Loopback thread: reads system sound and creates 10 ms silence blocks during silence.
/// A missing or lost device does not end this thread: it keeps retrying in the
/// backoff until the device is free again or capture stops.
fn loopback_thread(
    client: Option<CaptureClient>,
    initial_error: Option<String>,
    tx: SyncSender<MixerInput>,
    stop: Arc<AtomicBool>,
    state: Arc<AudioSourceState>,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let started = Instant::now();
    let mut retry = AudioRetry::new();
    let mut stream: Option<CaptureClient> = None;
    let mut next_retry = started;
    let mut start_error = initial_error;
    if let Some(c) = client {
        match c.start() {
            Ok(()) => {
                log::info(&format!(
                    "System sound active: {} ({} ch, {} Hz, {} bit{})",
                    c.name,
                    c.format.channels,
                    c.format.rate,
                    c.format.bits,
                    if c.format.is_float { ", float" } else { "" }
                ));
                state.set(true, Some(&c.name));
                stream = Some(c);
            }
            Err(e) => start_error = Some(audio_error_text(&e)),
        }
    }
    if let Some(err) = start_error {
        state.set(false, None);
        let now_ms = started.elapsed().as_millis() as u64;
        let _ = retry.on_lost(now_ms);
        log::warn(&format!("System sound unavailable: {err}. Retrying."));
        let delay = retry.on_retry_failed();
        next_retry = Instant::now() + Duration::from_millis(delay);
    }
    let mut fresh = false;
    let mut fresh_reads: u8 = 0;
    let mut watch = StallWatch::new(Instant::now());
    // Endpoint the loopback should capture (None = current default device).
    let mut target_id: Option<String> = None;
    // Time of the last loopback packet that carried real signal.
    let mut last_signal = Instant::now();
    let mut probe_at = Instant::now() + Duration::from_millis(LOOPBACK_PROBE_MS);
    let silence = vec![0f32; SILENCE_FRAMES * 2];
    // No sound = silence. So that the time axis (and the mixer buffer) keeps
    // running exactly, a 480-frame silence block is created every 10 ms
    // while no real system sound arrives (also while the device is lost).
    let mut next_silence = Instant::now() + Duration::from_millis(10);
    // Time of the last real packet: silence is only created after a short
    // grace period, so a poll that merely came before the next packet never
    // adds frames (R34: audio came out 0.65 % longer than the video).
    let mut last_data = Instant::now();
    // Frames of silence already queued ahead of late real data; the same
    // count is dropped from the front of the next real data.
    let mut pending_silence: usize = 0;
    let mut silence_since: Option<Instant> = None;
    while !stop.load(Ordering::Relaxed) {
        let mut got_data = false;
        let mut lost: Option<String> = None;
        let mut switch_to: Option<String> = None;
        if let Some(c) = stream.as_ref() {
            match get_available(c) {
                Ok((raw, frames)) => {
                    if frames > 0 {
                        let stereo = decode_to_stereo(&raw, &c.format);
                        let mut resampled = resample_to_48k(&stereo, c.format.rate);
                        if resampled.iter().fold(0f32, |m, v| m.max(v.abs())) > LOOPBACK_SIGNAL_PEAK {
                            last_signal = Instant::now();
                            state.set_silent_ms(0);
                        }
                        // Real sound after a short silence fill: the silence
                        // already queued for this gap replaces the samples that
                        // arrived late. Drop the same count from the front of
                        // the new data so the time axis stays exact. After a
                        // real pause the new sound is kept as it is.
                        if pending_silence > 0 {
                            let short_gap = silence_since
                                .is_some_and(|t| t.elapsed() <= Duration::from_millis(200));
                            if short_gap {
                                let skip = pending_silence.min(resampled.len() / 2);
                                resampled.drain(..skip * 2);
                                pending_silence -= skip;
                            } else {
                                pending_silence = 0;
                            }
                            if pending_silence == 0 {
                                silence_since = None;
                            }
                        }
                        if !resampled.is_empty() {
                            let _ = tx.try_send(MixerInput::System {
                                end_pts: qpc_now_100ns(),
                                frames: resampled,
                            });
                        }
                        got_data = true;
                        last_data = Instant::now();
                        watch.on_data(Instant::now());
                    }
                    if fresh {
                        fresh_reads = fresh_reads.saturating_add(1);
                    }
                    if fresh && fresh_reads >= 2 {
                        fresh = false;
                        fresh_reads = 0;
                        if retry.on_recovered() {
                            log::info(&format!(
                                "Audio device reinitialized: system sound ({})",
                                c.name
                            ));
                        }
                    } else if !fresh && retry.on_recovered() {
                        log::info(&format!(
                            "Audio device reinitialized: system sound ({})",
                            c.name
                        ));
                    }
                    // Watchdog: the loopback delivers only silence. If a
                    // playback endpoint plays sound, the stream sits on the
                    // wrong or a stuck endpoint (default device switched, an
                    // app keeps playing on the old device, stream stalled).
                    // Follow the sound instead of recording silence.
                    let now = Instant::now();
                    if lost.is_none() && now >= probe_at {
                        probe_at = now + Duration::from_millis(LOOPBACK_PROBE_MS);
                        let silent_ms = last_signal.elapsed().as_millis();
                        state.set_silent_ms(silent_ms as u64);
                        let eps = render_endpoint_peaks();
                        let pairs: Vec<(String, f32)> =
                            eps.iter().map(|e| (e.id.clone(), e.peak)).collect();
                        match loopback_action(&c.id, silent_ms, &pairs) {
                            LoopbackAction::None => {}
                            LoopbackAction::Reopen => {
                                let name = eps
                                    .iter()
                                    .find(|e| e.id == c.id)
                                    .map(|e| e.name.clone())
                                    .unwrap_or_else(|| c.name.clone());
                                log::warn(&format!(
                                    "System sound: '{}' is playing but the loopback delivered only silence for {:.0} s; restarting the capture stream.",
                                    name,
                                    silent_ms as f64 / 1000.0
                                ));
                                lost = Some("silent loopback while the device is playing".to_string());
                            }
                            LoopbackAction::Switch(id) => {
                                let to = eps
                                    .iter()
                                    .find(|e| e.id == id)
                                    .map(|e| e.name.clone())
                                    .unwrap_or_else(|| id.clone());
                                log::info(&format!(
                                    "System sound: sound is playing on '{}' while the loopback captured '{}' (no signal for {:.0} s); switching the loopback.",
                                    to,
                                    c.name,
                                    silent_ms as f64 / 1000.0
                                ));
                                switch_to = Some(id);
                            }
                        }
                    }
                }
                Err(e) => lost = Some(audio_error_text(&e)),
            }
        }
        if let Some(id) = switch_to.take() {
            // Wrong or idle endpoint: reopen on the endpoint that is playing.
            if let Some(c) = stream.take() {
                unsafe {
                    let _ = c.client.Stop();
                }
            }
            target_id = Some(id);
            fresh = false;
            fresh_reads = 0;
            next_retry = Instant::now();
        }
        if let Some(desc) = lost {
            // Device invalidated (removed/switched/asleep) or the stream broke:
            // release it and reopen the current default device.
            if let Some(c) = stream.take() {
                unsafe {
                    let _ = c.client.Stop();
                }
            }
            target_id = None;
            state.set(false, None);
            let now_ms = started.elapsed().as_millis() as u64;
            if fresh {
                // Reopen worked, but the stream failed again at once. Stay in
                // the retry loop and continue with the next backoff delay.
                fresh = false;
                fresh_reads = 0;
                let delay = retry.on_retry_failed();
                next_retry = Instant::now() + Duration::from_millis(delay);
                if retry.warn_due(now_ms) {
                    log::warn(&format!("System sound still unavailable: {desc}"));
                }
            } else {
                if retry.on_lost(now_ms) {
                    log::warn(&format!(
                        "System sound lost ({desc}); reinitializing audio device."
                    ));
                }
                // First reconnect attempt is immediate.
                next_retry = Instant::now();
            }
        }
        if stream.is_none() && Instant::now() >= next_retry {
            let follow_sound = target_id.is_some();
            let reopen = match reopen_loopback_started(target_id.as_deref()) {
                Ok(c) => Ok(c),
                Err(e) => {
                    // The chosen endpoint is gone or blocked: back to default.
                    if follow_sound {
                        target_id = None;
                        reopen_loopback_started(None)
                    } else {
                        Err(e)
                    }
                }
            };
            match reopen {
                Ok(c) => {
                    state.set(true, Some(&c.name));
                    state.set_silent_ms(0);
                    if c.id.is_empty() {
                        target_id = None;
                    } else {
                        target_id = Some(c.id.clone());
                    }
                    if follow_sound {
                        log::info(&format!(
                            "System sound: loopback now capturing '{}'.",
                            c.name
                        ));
                    }
                    stream = Some(c);
                    fresh = true;
                    fresh_reads = 0;
                    last_signal = Instant::now();
                    probe_at = last_signal + Duration::from_millis(LOOPBACK_PROBE_MS);
                    watch.on_data(Instant::now());
                }
                Err(e) => {
                    let desc = audio_error_text(&e);
                    let delay = retry.on_retry_failed();
                    next_retry = Instant::now() + Duration::from_millis(delay);
                    let now_ms = started.elapsed().as_millis() as u64;
                    if follow_sound && !retry.lost {
                        log::warn(&format!("System sound unavailable: {desc}. Retrying."));
                    } else if retry.warn_due(now_ms) {
                        log::warn(&format!("System sound still unavailable: {desc}"));
                    }
                }
            }
        }
        let now = Instant::now();
        if got_data {
            // Real sound: re-align the silence clock (small lead of 10 ms).
            next_silence = now + Duration::from_millis(10);
        } else if now.duration_since(last_data) >= Duration::from_millis(30) {
            // No real packet for 30 ms: the sound is really silent (or the
            // device is gone). Fill the gap on the time axis and remember the
            // silence frames for a later late arrival.
            while now >= next_silence {
                let sent = tx
                    .try_send(MixerInput::System {
                        end_pts: qpc_now_100ns(),
                        frames: silence.clone(),
                    })
                    .is_ok();
                if sent {
                    pending_silence += SILENCE_FRAMES;
                    if silence_since.is_none() {
                        silence_since = Some(now);
                    }
                }
                next_silence += Duration::from_millis(10);
                // After a long pause, do not push several blocks at once.
                if next_silence + Duration::from_millis(30) < now {
                    next_silence = now + Duration::from_millis(10);
                    break;
                }
            }
        }
        // 10 ms poll matches the silence block length: fewer wakeups, the
        // 500 ms WASAPI buffer keeps all data between two reads.
        thread::sleep(Duration::from_millis(10));
    }
    state.set(false, None);
    if let Some(c) = stream.as_ref() {
        unsafe {
            let _ = c.client.Stop();
        }
    }
    log::info("System sound capture stopped.");
    // Release the WASAPI client before CoUninitialize.
    drop(stream);
    unsafe { CoUninitialize() };
}

/// Microphone thread: reads the capture device and sends blocks to the mixer.
/// An unavailable or lost microphone keeps retrying in the backoff; it never
/// ends the thread unless capture stops.
fn microphone_thread(
    client: Option<CaptureClient>,
    initial_error: Option<String>,
    request: String,
    tx: SyncSender<MixerInput>,
    stop: Arc<AtomicBool>,
    state: Arc<AudioSourceState>,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let started = Instant::now();
    let mut retry = AudioRetry::new();
    let mut stream: Option<CaptureClient> = None;
    let mut next_retry = started;
    let mut start_error = initial_error;
    if let Some(c) = client {
        match c.start() {
            Ok(()) => {
                log::info(&format!(
                    "Microphone active: {} ({} ch, {} Hz, {} bit{})",
                    c.name,
                    c.format.channels,
                    c.format.rate,
                    c.format.bits,
                    if c.format.is_float { ", float" } else { "" }
                ));
                state.set(true, Some(&c.name));
                stream = Some(c);
            }
            Err(e) => start_error = Some(audio_error_text(&e)),
        }
    }
    if let Some(err) = start_error {
        state.set(false, None);
        let now_ms = started.elapsed().as_millis() as u64;
        let _ = retry.on_lost(now_ms);
        log::warn(&format!("Microphone unavailable: {err}. Retrying."));
        let delay = retry.on_retry_failed();
        next_retry = Instant::now() + Duration::from_millis(delay);
    }
    let mut fresh = false;
    let mut fresh_reads: u8 = 0;
    let mut watch = StallWatch::new(Instant::now());
    while !stop.load(Ordering::Relaxed) {
        let mut lost: Option<String> = None;
        if let Some(c) = stream.as_ref() {
            match get_available(c) {
                Ok((raw, frames)) => {
                    if frames > 0 {
                        watch.on_data(Instant::now());
                        let stereo = decode_to_stereo(&raw, &c.format);
                        let resampled = resample_to_48k(&stereo, c.format.rate);
                        if !resampled.is_empty() {
                            let _ = tx.try_send(MixerInput::Microphone { frames: resampled });
                        }
                    }
                    if fresh {
                        fresh_reads = fresh_reads.saturating_add(1);
                    }
                    if fresh && fresh_reads >= 2 {
                        fresh = false;
                        fresh_reads = 0;
                        if retry.on_recovered() {
                            log::info(&format!(
                                "Audio device reinitialized: microphone ({})",
                                c.name
                            ));
                        }
                    } else if !fresh && retry.on_recovered() {
                        log::info(&format!(
                            "Audio device reinitialized: microphone ({})",
                            c.name
                        ));
                    }
                    // Watchdog: an open microphone always delivers packets.
                    // Three seconds without any packet = stream is stalled.
                    if lost.is_none() && watch.mic_stalled(Instant::now()) {
                        lost = Some("stalled: no data".to_string());
                    }
                }
                Err(e) => lost = Some(audio_error_text(&e)),
            }
        }
        if let Some(desc) = lost {
            if let Some(c) = stream.take() {
                unsafe {
                    let _ = c.client.Stop();
                }
            }
            state.set(false, None);
            let now_ms = started.elapsed().as_millis() as u64;
            if fresh {
                fresh = false;
                fresh_reads = 0;
                let delay = retry.on_retry_failed();
                next_retry = Instant::now() + Duration::from_millis(delay);
                if retry.warn_due(now_ms) {
                    log::warn(&format!("Microphone still unavailable: {desc}"));
                }
            } else {
                if retry.on_lost(now_ms) {
                    log::warn(&format!(
                        "Microphone lost ({desc}); reinitializing audio device."
                    ));
                }
                // First reconnect attempt is immediate.
                next_retry = Instant::now();
            }
        }
        if stream.is_none() && Instant::now() >= next_retry {
            match reopen_microphone_started(&request) {
                Ok(c) => {
                    state.set(true, Some(&c.name));
                    stream = Some(c);
                    fresh = true;
                    fresh_reads = 0;
                    watch.on_data(Instant::now());
                }
                Err(e) => {
                    let desc = audio_error_text(&e);
                    let delay = retry.on_retry_failed();
                    next_retry = Instant::now() + Duration::from_millis(delay);
                    let now_ms = started.elapsed().as_millis() as u64;
                    if retry.warn_due(now_ms) {
                        log::warn(&format!("Microphone still unavailable: {desc}"));
                    }
                }
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
    state.set(false, None);
    if let Some(c) = stream.as_ref() {
        unsafe {
            let _ = c.client.Stop();
        }
    }
    log::info("Microphone capture stopped.");
    // Release the WASAPI client before CoUninitialize.
    drop(stream);
    unsafe { CoUninitialize() };
}

/// True while the process behind one captured app is still the same program.
fn app_process_alive(pid: u32, name_key: &str) -> bool {
    process_exe_name(pid)
        .map(|n| normalize_app_name(&n) == name_key)
        .unwrap_or(false)
}

/// Starts the process loopback thread for one app. The returned flag stops
/// this one app (process exited) without stopping the whole audio pipeline.
fn spawn_app_loopback(
    name: String,
    pid: u32,
    tx: SyncSender<MixerInput>,
    stop: Arc<AtomicBool>,
) -> Result<(JoinHandle<()>, Arc<AtomicBool>)> {
    let mut client = open_process_loopback(pid)?;
    client.name = name.clone();
    let app_name = name.clone();
    let send_client = SendClient(client);
    let app_stop = Arc::new(AtomicBool::new(false));
    let app_stop_thread = app_stop.clone();
    let handle = thread::Builder::new()
        .name(format!("saintclip-audio-app-{name}"))
        .spawn(move || {
            log::guard_worker(
                "saintclip-audio-app",
                |_| {},
                || {
                    app_loopback_thread(
                        app_name,
                        send_client.into_inner(),
                        tx,
                        stop,
                        app_stop_thread,
                    )
                },
            );
        })
        .context("app audio thread could not be started")?;
    Ok((handle, app_stop))
}

/// Process loopback thread for one app: reads only this app's sound.
fn app_loopback_thread(
    name: String,
    client: CaptureClient,
    tx: SyncSender<MixerInput>,
    stop: Arc<AtomicBool>,
    app_stop: Arc<AtomicBool>,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    if let Err(e) = client.start() {
        log::warn(&format!("app audio '{name}' could not be started: {e}"));
        // Release the WASAPI client before CoUninitialize and close COM.
        drop(client);
        unsafe { CoUninitialize() }
        return;
    }
    log::info(&format!(
        "App audio active: {name} ({} ch, {} Hz, {} bit{})",
        client.format.channels,
        client.format.rate,
        client.format.bits,
        if client.format.is_float { ", float" } else { "" }
    ));
    let silence = vec![0f32; SILENCE_FRAMES * 2];
    let mut next_silence = Instant::now() + Duration::from_millis(10);
    // Same rule as the device loopback: silence only after a short grace
    // period, and silence queued ahead of late data is balanced by dropping
    // the same count from the front of that data.
    let mut last_data = Instant::now();
    let mut pending_silence: usize = 0;
    let mut silence_since: Option<Instant> = None;
    while !stop.load(Ordering::Relaxed) && !app_stop.load(Ordering::Relaxed) {
        let mut got_data = false;
        match get_available(&client) {
            Ok((raw, frames)) if frames > 0 => {
                let stereo = decode_to_stereo(&raw, &client.format);
                let mut resampled = resample_to_48k(&stereo, client.format.rate);
                if pending_silence > 0 {
                    let short_gap = silence_since
                        .is_some_and(|t| t.elapsed() <= Duration::from_millis(200));
                    if short_gap {
                        let skip = pending_silence.min(resampled.len() / 2);
                        resampled.drain(..skip * 2);
                        pending_silence -= skip;
                    } else {
                        pending_silence = 0;
                    }
                    if pending_silence == 0 {
                        silence_since = None;
                    }
                }
                if !resampled.is_empty() {
                    let _ = tx.try_send(MixerInput::App {
                        name: name.clone(),
                        end_pts: qpc_now_100ns(),
                        frames: resampled,
                    });
                }
                got_data = true;
                last_data = Instant::now();
            }
            Ok(_) => {}
            Err(e) => {
                log::warn(&format!("app audio '{name}' read error: {e}"));
                thread::sleep(Duration::from_millis(50));
            }
        }
        let now = Instant::now();
        if got_data {
            next_silence = now + Duration::from_millis(10);
        } else if now.duration_since(last_data) >= Duration::from_millis(30) {
            while now >= next_silence {
                let sent = tx
                    .try_send(MixerInput::App {
                        name: name.clone(),
                        end_pts: qpc_now_100ns(),
                        frames: silence.clone(),
                    })
                    .is_ok();
                if sent {
                    pending_silence += SILENCE_FRAMES;
                    if silence_since.is_none() {
                        silence_since = Some(now);
                    }
                }
                next_silence += Duration::from_millis(10);
                if next_silence + Duration::from_millis(30) < now {
                    next_silence = now + Duration::from_millis(10);
                    break;
                }
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
    unsafe {
        let _ = client.client.Stop();
    }
    log::info(&format!("App audio stopped: {name}"));
    // Release the WASAPI client before CoUninitialize.
    drop(client);
    unsafe { CoUninitialize() }
}

fn take_frames(buf: &mut VecDeque<f32>, frames: usize) -> Vec<f32> {
    let want = frames * 2;
    let take = want.min(buf.len());
    let mut out: Vec<f32> = buf.drain(..take).collect();
    out.resize(want, 0.0);
    out
}

fn push_mixer_input(
    input: MixerInput,
    sys_buf: &mut VecDeque<f32>,
    mic_buf: &mut VecDeque<f32>,
    app_bufs: &mut HashMap<String, VecDeque<f32>>,
    sys_end_pts: &mut i64,
    have_sys: &mut bool,
) {
    match input {
        MixerInput::System { end_pts, frames } => {
            sys_buf.extend(frames);
            *sys_end_pts = end_pts;
            *have_sys = true;
            // Limit the buffer (max. ~1 s) in case the encoder cannot keep up.
            while sys_buf.len() > (OUT_RATE as usize) * 2 {
                let _ = sys_buf.pop_front();
            }
        }
        MixerInput::App {
            name,
            end_pts,
            frames,
        } => {
            let key = normalize_app_name(&name);
            let buf = app_bufs.entry(key).or_default();
            buf.extend(frames);
            while buf.len() > (OUT_RATE as usize) * 2 {
                let _ = buf.pop_front();
            }
            *sys_end_pts = end_pts;
            *have_sys = true;
        }
        MixerInput::Microphone { frames } => {
            mic_buf.extend(frames);
            while mic_buf.len() > (OUT_RATE as usize / 2) * 2 {
                let _ = mic_buf.pop_front();
            }
        }
    }
}

/// Mixes system sound and microphone into 1024-frame PCM16 blocks.
fn mixer_thread(
    rx: Receiver<MixerInput>,
    pcm_tx: SyncSender<RawAudioBlock>,
    stop: Arc<AtomicBool>,
    volumes: Arc<VolumeControl>,
    stats: Arc<AudioStats>,
    mono: bool,
    noise_suppression: bool,
    ptt_enabled: bool,
    separate: bool,
) {
    let mut sys_buf: VecDeque<f32> = VecDeque::with_capacity(OUT_RATE as usize * 2);
    let mut noise = noise_suppression.then(|| crate::audio_fx::NoiseFilter::new(OUT_RATE));
    let mut ptt_gate = ptt_enabled.then(|| crate::audio_fx::PttGate::new(OUT_RATE));
    let channels = if mono { 1usize } else { 2usize };
    let mut mic_buf: VecDeque<f32> = VecDeque::new();
    let mut app_bufs: HashMap<String, VecDeque<f32>> = HashMap::new();
    let mut sys_end_pts: i64 = 0;
    let mut have_sys = false;
    const BLOCK_100NS: i64 = (BLOCK_FRAMES as i64 * 10_000_000) / OUT_RATE as i64;

    loop {
        // Collect all pending inputs.
        while let Ok(input) = rx.try_recv() {
            push_mixer_input(
                input,
                &mut sys_buf,
                &mut mic_buf,
                &mut app_bufs,
                &mut sys_end_pts,
                &mut have_sys,
            );
        }

        // Create blocks while there is enough system sound (in app mode:
        // as soon as the first app buffer has a full block).
        while have_sys
            && (sys_buf.len() >= BLOCK_FRAMES * 2
                || app_bufs.values().any(|b| b.len() >= BLOCK_FRAMES * 2))
        {
            let sys = if app_bufs.is_empty() {
                take_frames(&mut sys_buf, BLOCK_FRAMES)
            } else {
                // Take one block per app buffer (missing frames = silence),
                // scale with the app volume and sum up.
                let gains = volumes.app_volumes_snapshot();
                let mut mix = vec![0f32; BLOCK_FRAMES * 2];
                for (app, buf) in app_bufs.iter_mut() {
                    let block = take_frames(buf, BLOCK_FRAMES);
                    let gain = app_gain(&gains, app);
                    for (m, s) in mix.iter_mut().zip(block.iter()) {
                        *m += *s * gain;
                    }
                }
                mix
            };
            let mic = take_frames(&mut mic_buf, BLOCK_FRAMES);
            let remaining_frames: i64 = if app_bufs.is_empty() {
                (sys_buf.len() / 2) as i64
            } else {
                app_bufs
                    .values()
                    .map(|b| (b.len() / 2) as i64)
                    .min()
                    .unwrap_or(0)
            };
            let end_pts = sys_end_pts.saturating_sub(remaining_frames * 10_000_000 / OUT_RATE as i64);
            let pts = end_pts.saturating_sub(BLOCK_100NS);
            let sys_vol = volumes.system();
            let mic_vol = volumes.microphone();
            let held = if ptt_enabled {
                crate::audio_fx::ptt_held()
            } else {
                true
            };
            let mut pcm = Vec::with_capacity(BLOCK_FRAMES * channels);
            let mut pcm_mic = if separate {
                Vec::with_capacity(BLOCK_FRAMES * channels)
            } else {
                Vec::new()
            };
            let mut sys_peak = 0f32;
            let mut mic_peak = 0f32;
            for frame in 0..BLOCK_FRAMES {
                let i = frame * 2;
                let mut ml = mic[i];
                let mut mr = mic[i + 1];
                if let Some(filter) = noise.as_mut() {
                    let out = filter.process([ml, mr]);
                    ml = out[0];
                    mr = out[1];
                }
                if let Some(gate) = ptt_gate.as_mut() {
                    let gain = gate.process(held);
                    ml *= gain;
                    mr *= gain;
                }
                let s_l = sys[i] * sys_vol;
                let s_r = sys[i + 1] * sys_vol;
                let m_l = ml * mic_vol;
                let m_r = mr * mic_vol;
                sys_peak = sys_peak.max(s_l.abs()).max(s_r.abs());
                mic_peak = mic_peak.max(m_l.abs()).max(m_r.abs());
                if separate {
                    // Two tracks: each source is written on its own. Mono
                    // applies to each track separately; noise suppression and
                    // push-to-talk already shaped the microphone above.
                    let g = crate::audio_fx::track_sample([sys[i], sys[i + 1]], sys_vol, mono);
                    let m = crate::audio_fx::track_sample([ml, mr], mic_vol, mono);
                    if mono {
                        pcm.push((g[0].clamp(-1.0, 1.0) * 32767.0).round() as i16);
                        pcm_mic.push((m[0].clamp(-1.0, 1.0) * 32767.0).round() as i16);
                    } else {
                        pcm.push((g[0].clamp(-1.0, 1.0) * 32767.0).round() as i16);
                        pcm.push((g[1].clamp(-1.0, 1.0) * 32767.0).round() as i16);
                        pcm_mic.push((m[0].clamp(-1.0, 1.0) * 32767.0).round() as i16);
                        pcm_mic.push((m[1].clamp(-1.0, 1.0) * 32767.0).round() as i16);
                    }
                } else if mono {
                    let v = crate::audio_fx::mix_sample(
                        [sys[i], sys[i + 1]],
                        [ml, mr],
                        sys_vol,
                        mic_vol,
                        true,
                    )[0];
                    pcm.push((v.clamp(-1.0, 1.0) * 32767.0).round() as i16);
                } else {
                    let vl = (s_l + m_l).clamp(-1.0, 1.0);
                    let vr = (s_r + m_r).clamp(-1.0, 1.0);
                    pcm.push((vl * 32767.0).round() as i16);
                    pcm.push((vr * 32767.0).round() as i16);
                }
            }
            AudioStats::set_level(&stats.mic_level_bits, mic_peak);
            if separate {
                let game_block = RawAudioBlock {
                    pts,
                    pcm,
                    system_peak: sys_peak,
                    mic_peak: 0.0,
                    track: AUDIO_TRACK_GAME,
                };
                let mic_block = RawAudioBlock {
                    pts,
                    pcm: pcm_mic,
                    system_peak: 0.0,
                    mic_peak,
                    track: AUDIO_TRACK_MIC,
                };
                if pcm_tx.send(game_block).is_err() || pcm_tx.send(mic_block).is_err() {
                    return; // audio encoder stopped
                }
            } else if pcm_tx
                .send(RawAudioBlock {
                    pts,
                    pcm,
                    system_peak: sys_peak,
                    mic_peak,
                    track: AUDIO_TRACK_GAME,
                })
                .is_err()
            {
                return; // audio encoder stopped
            }
        }

        if stop.load(Ordering::Relaxed) {
            break;
        }

        match rx.recv_timeout(Duration::from_millis(15)) {
            Ok(input) => {
                push_mixer_input(
                    input,
                    &mut sys_buf,
                    &mut mic_buf,
                    &mut app_bufs,
                    &mut sys_end_pts,
                    &mut have_sys,
                );
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    log::info("Audio mixer stopped.");
}

/// Live state of one capture source. The capture thread updates it when the
/// device is lost or opens again, so save logs always show the real state.
pub struct AudioSourceState {
    online: AtomicBool,
    label: Mutex<String>,
    /// Milliseconds since the last packet with real signal (system sound).
    silent_ms: AtomicU64,
}

impl AudioSourceState {
    pub fn new(label: &str) -> Arc<Self> {
        Arc::new(Self {
            online: AtomicBool::new(false),
            label: Mutex::new(label.to_string()),
            silent_ms: AtomicU64::new(0),
        })
    }

    /// How long the system sound loopback has delivered only silence.
    pub fn silent_ms(&self) -> u64 {
        self.silent_ms.load(Ordering::Relaxed)
    }

    fn set_silent_ms(&self, ms: u64) {
        self.silent_ms.store(ms, Ordering::Relaxed);
    }

    pub fn is_online(&self) -> bool {
        self.online.load(Ordering::Relaxed)
    }

    pub fn label(&self) -> String {
        self.label
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| String::new())
    }

    fn set(&self, online: bool, label: Option<&str>) {
        self.online.store(online, Ordering::Relaxed);
        if let Some(l) = label {
            if let Ok(mut g) = self.label.lock() {
                *g = l.to_string();
            }
        }
    }
}

/// Running audio capture. `stop()` stops all threads cleanly.
pub struct AudioPipeline {
    stop: Arc<AtomicBool>,
    handles: Vec<JoinHandle<()>>,
    mixer: Option<JoinHandle<()>>,
    /// Device name and live availability of both sources.
    pub system: Arc<AudioSourceState>,
    pub microphone: Arc<AudioSourceState>,
    /// True when the microphone is configured (not "off").
    pub microphone_enabled: bool,
}

impl AudioPipeline {
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
        if let Some(h) = self.mixer.take() {
            let _ = h.join();
        }
    }
}

/// Opens system sound (required) and optionally the microphone and starts all
/// audio threads. The caller must have initialized COM in the MTA.
pub fn start_audio(
    config: &Config,
    pcm_tx: SyncSender<RawAudioBlock>,
    volumes: Arc<VolumeControl>,
    stats: Arc<AudioStats>,
) -> Result<AudioPipeline> {
    volumes.set_app_volumes(&config.app_volumes);
    if config.audio_mono || config.noise_suppression || config.ptt_enabled {
        log::info(&format!(
            "Audio extras: mono {}, noise suppression {}, push to talk {} ({}).",
            if config.audio_mono { "on" } else { "off" },
            if config.noise_suppression { "on" } else { "off" },
            if config.ptt_enabled { "on" } else { "off" },
            if config.ptt_enabled {
                config.ptt_hotkey.as_str()
            } else {
                "-"
            }
        ));
    }

    let mic_enabled = config.microphone_requested() && config.microphone_audio_enabled;
    let (mic, microphone_label, mic_initial_error) = if mic_enabled {
        match open_microphone(&config.microphone) {
            Ok(Some(mic)) => {
                log::info(&format!("Microphone opened: {}", mic.name));
                let label = mic.name.clone();
                (Some(mic), Some(label), None)
            }
            Ok(None) => (None, None, None),
            Err(e) => (None, None, Some(audio_error_text(&e))),
        }
    } else {
        (None, None, None)
    };
    let system_state = AudioSourceState::new("System sound");
    let microphone_state = AudioSourceState::new(
        microphone_label
            .as_deref()
            .unwrap_or("Microphone"),
    );
    if let Some(m) = mic.as_ref() {
        microphone_state.set(true, Some(&m.name));
    }

    let stop = Arc::new(AtomicBool::new(false));
    let (mix_tx, mix_rx) = sync_channel::<MixerInput>(512);

    let mut handles = Vec::new();

    // Specific apps: every active audio app gets its own process loopback
    // thread (new apps are added by the watcher below). In "All apps" mode the
    // cheap device loopback is used unless one app has a custom volume.
    let specific_apps = config.audio_mode == "apps";
    let app_mode = specific_apps
        || config
            .app_volumes
            .iter()
            .any(|a| (a.volume - 1.0).abs() > 0.001 && !normalize_app_name(&a.name).is_empty());
    let selected_table: Vec<(String, f32)> = config
        .app_volumes
        .iter()
        .map(|a| (normalize_app_name(&a.name), a.volume))
        .collect();
    // In "Specific apps" mode only apps that are switched on (volume above 0)
    // are captured; a switched-off app gets no loopback thread at all. In
    // "All apps" mode every app is captured, with its custom volume applied.
    let app_selected = |name: &str| !specific_apps || app_gain(&selected_table, name) > 0.001;
    let mut started_apps: Vec<String> = Vec::new();
    let mut skipped_apps: Vec<String> = Vec::new();
    let mut app_failed = false;
    let seen_apps: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
    // (app key, pid, stop flag) for every captured app, so the watcher can end
    // the loopback when the app exits and a later start gets captured again.
    let app_stops: Arc<Mutex<Vec<(String, u32, Arc<AtomicBool>)>>> = Arc::new(Mutex::new(Vec::new()));
    if app_mode {
        let apps = enumerate_active_apps();
        for (name, pid) in &apps {
            let key = normalize_app_name(name);
            if key.is_empty() {
                continue;
            }
            if !app_selected(name) {
                // Not selected: no loopback thread. It is not marked as seen,
                // so the watcher captures it when it gets switched on later.
                skipped_apps.push(name.clone());
                continue;
            }
            if !seen_apps.lock().map(|mut g| g.insert(key.clone())).unwrap_or(false) {
                continue;
            }
            match spawn_app_loopback(name.clone(), *pid, mix_tx.clone(), stop.clone()) {
                Ok((h, flag)) => {
                    started_apps.push(name.clone());
                    handles.push(h);
                    if let Ok(mut stops) = app_stops.lock() {
                        stops.push((key, *pid, flag));
                    }
                }
                Err(e) => {
                    log::warn(&format!("app audio '{name}' (PID {pid}) not available: {e:#}"));
                    app_failed = true;
                }
            }
        }
        if specific_apps {
            log::info(&format!(
                "Audio per app: mode Specific apps; selected and active: {}; not selected (skipped): {}",
                if started_apps.is_empty() {
                    "none".to_string()
                } else {
                    started_apps.join(", ")
                },
                if skipped_apps.is_empty() {
                    "none".to_string()
                } else {
                    skipped_apps.join(", ")
                }
            ));
        }
        // New apps that start playing audio while recording appear
        // automatically: one cheap enum every 1.5 s, no extra audio work.
        // An app that exits is dropped here so it does not keep a thread.
        let watch_tx = mix_tx.clone();
        let watch_stop = stop.clone();
        let watch_seen = seen_apps.clone();
        let watch_stops = app_stops.clone();
        let watch_state = system_state.clone();
        let watch_volumes = volumes.clone();
        if let Ok(h) = thread::Builder::new()
            .name("saintclip-audio-app-watch".into())
            .spawn(move || {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }
                let mut children: Vec<(JoinHandle<()>, String)> = Vec::new();
                while !watch_stop.load(Ordering::Relaxed) {
                    // 1) Captured apps whose process exited or that were
                    // switched off: stop the loopback, free the thread.
                    let live_gains = watch_volumes.app_volumes_snapshot();
                    let mut ended: Vec<(String, &'static str)> = Vec::new();
                    if let Ok(mut stops) = watch_stops.lock() {
                        stops.retain(|(key, pid, flag)| {
                            let why = if !app_process_alive(*pid, key) {
                                Some("process exited")
                            } else if specific_apps && app_gain(&live_gains, key) <= 0.001 {
                                Some("switched off")
                            } else {
                                None
                            };
                            match why {
                                Some(why) => {
                                    flag.store(true, Ordering::Relaxed);
                                    ended.push((key.clone(), why));
                                    false
                                }
                                None => true,
                            }
                        });
                    }
                    for (key, why) in &ended {
                        if let Ok(mut seen) = watch_seen.lock() {
                            seen.remove(key);
                        }
                        let mut rest = Vec::new();
                        for (h, name) in children.drain(..) {
                            if normalize_app_name(&name) == *key {
                                let _ = h.join();
                            } else {
                                rest.push((h, name));
                            }
                        }
                        children = rest;
                        let running: Vec<String> = watch_stops
                            .lock()
                            .map(|v| v.iter().map(|(k, _, _)| k.clone()).collect())
                            .unwrap_or_default();
                        let selected: Vec<String> = running
                            .iter()
                            .filter(|n| app_gain(&live_gains, n) > 0.001)
                            .cloned()
                            .collect();
                        log::info(&format!(
                            "App audio ended: {key} ({why}); loopbacks still running: {}; selected and active: {}",
                            if running.is_empty() {
                                "none".to_string()
                            } else {
                                running.join(", ")
                            },
                            if selected.is_empty() {
                                "none".to_string()
                            } else {
                                selected.join(", ")
                            }
                        ));
                        watch_state.set(
                            true,
                            Some(&if selected.is_empty() {
                                "Per app (no selected app active)".to_string()
                            } else {
                                format!("Per app ({})", selected.join(", "))
                            }),
                        );
                    }
                    // 2) New apps that play audio while recording.
                    for (name, pid) in enumerate_active_apps() {
                        let key = normalize_app_name(&name);
                        if key.is_empty() {
                            continue;
                        }
                        // Specific apps mode: an app is captured only while
                        // it is switched on (volume above 0). The live volume
                        // table is read, so switching an app on takes effect
                        // within one watcher tick.
                        if specific_apps && app_gain(&live_gains, &name) <= 0.001 {
                            continue;
                        }
                        let is_new = watch_seen
                            .lock()
                            .map(|mut g| g.insert(key.clone()))
                            .unwrap_or(false);
                        if !is_new {
                            continue;
                        }
                        match spawn_app_loopback(name.clone(), pid, watch_tx.clone(), watch_stop.clone()) {
                            Ok((h, flag)) => {
                                log::info(&format!("App audio added while recording: {name}"));
                                children.push((h, name));
                                let active: Vec<String> = match watch_stops.lock() {
                                    Ok(mut stops) => {
                                        stops.push((key, pid, flag));
                                        stops.iter().map(|(k, _, _)| k.clone()).collect()
                                    }
                                    Err(_) => Vec::new(),
                                };
                                if specific_apps && !active.is_empty() {
                                    watch_state.set(true, Some(&format!("Per app ({})", active.join(", "))));
                                }
                            }
                            Err(e) => {
                                log::warn(&format!("app audio '{name}' (PID {pid}) not available: {e:#}"));
                            }
                        }
                    }
                    for _ in 0..15 {
                        if watch_stop.load(Ordering::Relaxed) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                }
                for (h, _) in children {
                    let _ = h.join();
                }
                unsafe { CoUninitialize() }
            })
        {
            handles.push(h);
        }
    }
    if app_mode && !started_apps.is_empty() {
        let gains: Vec<String> = config
            .app_volumes
            .iter()
            .map(|a| format!("{} {}%", a.name, (a.volume * 100.0).round() as u32))
            .collect();
        let label = format!("Per app ({})", started_apps.join(", "));
        log::info(&format!(
            "Audio per app: {} apps active, volumes {}",
            started_apps.len(),
            if gains.is_empty() {
                "Standard".to_string()
            } else {
                gains.join(", ")
            }
        ));
        if app_failed {
            log::warn("Audio per app: at least one active app could not be captured.");
        }
        system_state.set(true, Some(&label));
    } else if specific_apps {
        // No device fallback in "Specific apps" mode: only selected apps may
        // be recorded. A selected app that starts later is picked up by the
        // watcher.
        log::info(
            "Audio per app: Specific apps; no selected app is playing audio right now (no device fallback).",
        );
        system_state.set(true, Some("Per app (no selected app active)"));
    } else {
        if app_mode {
            log::warn(
                "Audio per app: no app could be captured, fallback to device loopback (per-app volumes not active).",
            );
        }
        let (loopback, loopback_error) = match open_loopback() {
            Ok(c) => (Some(c), None),
            Err(e) => (None, Some(audio_error_text(&e))),
        };
        if let Some(c) = loopback.as_ref() {
            system_state.set(true, Some(&c.name));
        } else {
            system_state.set(false, None);
        }
        let tx = mix_tx.clone();
        let stop = stop.clone();
        let state = system_state.clone();
        let state_panic = state.clone();
        let client = loopback.map(SendClient);
        let h = thread::Builder::new()
            .name("saintclip-audio-loopback".into())
            .spawn(move || {
                log::guard_worker(
                    "saintclip-audio-loopback",
                    |_| {
                        state_panic.set(false, None);
                        log::warn("PC audio capture stopped after a panic.");
                    },
                    || {
                        loopback_thread(
                            client.map(|c| c.into_inner()),
                            loopback_error,
                            tx,
                            stop,
                            state,
                        )
                    },
                );
            })
            .context("loopback thread could not be started")?;
        handles.push(h);
    }
    if mic.is_some() || mic_initial_error.is_some() {
        let tx = mix_tx.clone();
        let stop = stop.clone();
        let state = microphone_state.clone();
        let state_panic = state.clone();
        let client = mic.map(SendClient);
        let mic_request = config.microphone.clone();
        let h = thread::Builder::new()
            .name("saintclip-audio-mic".into())
            .spawn(move || {
                log::guard_worker(
                    "saintclip-audio-mic",
                    |_| {
                        state_panic.set(false, None);
                        log::warn("Microphone capture stopped after a panic.");
                    },
                    || {
                        microphone_thread(
                            client.map(|c| c.into_inner()),
                            mic_initial_error,
                            mic_request,
                            tx,
                            stop,
                            state,
                        )
                    },
                );
            })
            .context("microphone thread could not be started")?;
        handles.push(h);
    }
    drop(mix_tx);

    let mixer = {
        let stop = stop.clone();
        let volumes = volumes.clone();
        let stats = stats.clone();
        let mono = config.audio_mono;
        let noise_suppression = config.noise_suppression;
        let ptt_enabled = config.ptt_enabled;
        let separate = config.separate_audio_tracks;
        thread::Builder::new()
            .name("saintclip-audio-mixer".into())
            .spawn(move || {
                log::guard_worker(
                    "saintclip-audio-mixer",
                    |_| {},
                    || {
                        mixer_thread(
                            mix_rx,
                            pcm_tx,
                            stop,
                            volumes,
                            stats,
                            mono,
                            noise_suppression,
                            ptt_enabled,
                            separate,
                        )
                    },
                );
            })
            .context("audio mixer thread could not be started")?
    };

    Ok(AudioPipeline {
        stop,
        handles,
        mixer: Some(mixer),
        system: system_state,
        microphone: microphone_state,
        microphone_enabled: mic_enabled,
    })
}

#[allow(dead_code)]
fn _assert_send<T: Send>() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn float_stereo_decode() {
        let fmt = SampleFormat {
            channels: 2,
            rate: 48_000,
            bits: 32,
            bytes_per_sample: 4,
            block_align: 8,
            is_float: true,
        };
        let mut raw = Vec::new();
        raw.extend_from_slice(&0.5f32.to_le_bytes());
        raw.extend_from_slice(&(-0.5f32).to_le_bytes());
        raw.extend_from_slice(&1.0f32.to_le_bytes());
        raw.extend_from_slice(&0.0f32.to_le_bytes());
        let out = decode_to_stereo(&raw, &fmt);
        assert_eq!(out, vec![0.5, -0.5, 1.0, 0.0]);
    }

    #[test]
    fn pcm16_mono_to_stereo() {
        let fmt = SampleFormat {
            channels: 1,
            rate: 44_100,
            bits: 16,
            bytes_per_sample: 2,
            block_align: 2,
            is_float: false,
        };
        let raw = [0x00, 0x40, 0x00, 0xC0]; // 0.5, -0.5
        let out = decode_to_stereo(&raw, &fmt);
        assert_eq!(out, vec![0.5, 0.5, -0.5, -0.5]);
    }

    #[test]
    fn audio_retry_logs_once_and_backs_off() {
        let mut r = AudioRetry::new();
        // First loss warns once; repeats within 30 s are silent.
        assert!(r.on_lost(0));
        assert!(!r.on_lost(1_000));
        assert!(!r.on_lost(29_999));
        assert!(r.on_lost(30_000));
        assert!(!r.on_lost(30_001));
        // First reconnect attempt is immediate; then 500 ms, 1 s, 2 s, max 2 s.
        assert_eq!(r.on_retry_failed(), 500);
        assert_eq!(r.on_retry_failed(), 1000);
        assert_eq!(r.on_retry_failed(), 2000);
        assert_eq!(r.on_retry_failed(), 2000);
        assert_eq!(r.on_retry_failed(), 2000);
        // Still down: at most one warning every 30 s.
        assert!(!r.warn_due(59_999));
        assert!(r.warn_due(60_000));
        assert!(!r.warn_due(89_999));
        assert!(r.warn_due(90_000));
        // Recovery logs once and resets the backoff.
        assert!(r.on_recovered());
        assert!(!r.on_recovered());
        assert_eq!(r.on_retry_failed(), 500);
        assert!(r.on_lost(100_000));
        assert!(r.on_recovered());
        // A new loss after recovery warns again right away.
        assert!(r.on_lost(100_001));
        assert!(!r.on_lost(101_000));
    }

    #[test]
    fn stall_watch_mic_and_loopback() {
        let t0 = Instant::now();
        let mut w = StallWatch::new(t0);
        // Microphone: no packet for 3 s = stalled.
        assert!(!w.mic_stalled(t0 + Duration::from_millis(2_999)));
        assert!(w.mic_stalled(t0 + Duration::from_millis(3_000)));
        w.on_data(t0 + Duration::from_millis(3_000));
        assert!(!w.mic_stalled(t0 + Duration::from_millis(5_999)));
        // Loopback watchdog: follow the sound to the endpoint that plays it.
        let a = "endpoint-a".to_string();
        let b = "endpoint-b".to_string();
        // Sound on B while the loopback captured A (default switched): switch.
        let eps = vec![(a.clone(), 0.0), (b.clone(), 0.2)];
        assert_eq!(loopback_action(&a, 2_500, &eps), LoopbackAction::Switch(b.clone()));
        // Just-opened stream: wait 2 s before judging.
        assert_eq!(loopback_action(&a, 1_999, &eps), LoopbackAction::None);
        // Captured endpoint plays but the stream delivers only silence: reopen.
        let eps = vec![(a.clone(), 0.2), (b.clone(), 0.0)];
        assert_eq!(loopback_action(&a, 2_000, &eps), LoopbackAction::Reopen);
        // No endpoint audible (quiet, or an app bypasses the Windows mix,
        // e.g. ASIO / exclusive mode): leave the stream alone.
        let eps = vec![(a.clone(), 0.0), (b.clone(), 0.0)];
        assert_eq!(loopback_action(&a, 60_000, &eps), LoopbackAction::None);
        // Both endpoints playing: keep capturing the one we have.
        let eps = vec![(a.clone(), 0.1), (b.clone(), 0.3)];
        assert_eq!(loopback_action(&a, 5_000, &eps), LoopbackAction::Reopen);
    }

    #[test]
    fn resampling_changes_length() {
        let input = vec![0.25f32; 44_100 * 2];
        let out = resample_to_48k(&input, 44_100);
        assert_eq!(out.len() / 2, 48_000);
        assert!((out[0] - 0.25).abs() < 1e-6);
        let same = vec![0.1f32; 960 * 2];
        assert_eq!(resample_to_48k(&same, 48_000), same);
    }
}
