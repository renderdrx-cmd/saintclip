//! Audioaufnahme ueber WASAPI.
//!
//! * Systemton: Loopback-Aufnahme des Standard-Wiedergabegeraets.
//! * Mikrofon (optional): Standard-Aufnahmegeraet oder Geraet nach Name.
//!
//! Beide Quellen werden in 48 kHz / Stereo / f32 gewandelt, gemischt und als
//! PCM16-Bloecke zu je 1024 Frames (AAC-Framegroesse) an den Audio-Encoder
//! gegeben. Der Systemton liefert die Zeitbasis; bei Stille erzeugt der
//! Loopback-Thread selbst Silence-Pakete, damit die Audiospur durchgehend bleibt.

use crate::config::{AppVolume, Config};
use crate::encoder::RawAudioBlock;
use crate::log;
use anyhow::{anyhow, bail, Context, Result};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::{imp as wimp, Interface, GUID, HRESULT, IUnknown, IUnknown_Vtbl, PROPVARIANT};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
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
            bail!("WAVEFORMATEX ist leer");
        }
        // WAVEFORMATEX ist gepackt (Alignment 1): Felder in lokale Variablen kopieren.
        let base = ptr as *const WAVEFORMATEX;
        let mut tag = std::ptr::addr_of!((*base).wFormatTag).read_unaligned();
        if tag == WAVE_FORMAT_EXTENSIBLE_TAG {
            let ext = ptr as *const WAVEFORMATEXTENSIBLE;
            // Erste 16 Bit der SubFormat-GUID: 1 = PCM, 3 = IEEE Float.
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
            bail!("nicht unterstuetztes Audioformat (Tag {tag})");
        }
        if channels == 0 || channels > 8 {
            bail!("nicht unterstuetzte Kanalzahl: {channels}");
        }
        if rate < 8_000 || rate > 192_000 {
            bail!("nicht unterstuetzte Samplerate: {rate}");
        }
        let ok_bits = if is_float { bits == 32 } else { matches!(bits, 16 | 24 | 32) };
        if !ok_bits {
            bail!("nicht unterstuetzte Bittiefe: {bits} (float={is_float})");
        }
        let bytes_per_sample = bits / 8;
        let block_align = native_block_align.max(channels.saturating_mul(bytes_per_sample));
        if block_align < channels.saturating_mul(bytes_per_sample) {
            bail!("ungueltiges Block-Alignment");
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
                let v = (v << 8) >> 8; // Vorzeichen erweitern
                v as f32 / 8_388_608.0
            }
            (false, 32) => i32::from_le_bytes([data[0], data[1], data[2], data[3]]) as f32 / 2_147_483_648.0,
            _ => 0.0,
        }
    }
}

/// Wandelt rohe WASAPI-Frames in Stereo-f32 (L,R,L,R,...) um.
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
                // 5.1-Standardreihenfolge: FL FR FC LFE BL BR; LFE wird ignoriert.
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

/// Lineare Interpolation von `in_rate` auf 48 kHz (Stereo). Bei 48 kHz exakt
/// eine Kopie. Fuer 44,1 kHz & Co. gut genug fuer Spielton.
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
    name.unwrap_or_else(|_| "Unbekanntes Geraet".to_string())
}

/// Live aenderbare Lautstaerken (f32-Bits in Atomics). Der Mixer liest sie
/// bei jedem Block, daher wirken die Regler ohne Neustart der Audioaufnahme.
pub struct VolumeControl {
    system: AtomicU32,
    microphone: AtomicU32,
    /// Lautstaerke pro App (Prozessname klein, ohne ".exe"). Wird einmal pro
    /// Audioblock gelesen, keine eigenen Threads.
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

/// Prozessname fuer Vergleiche: klein, ohne Pfad und ohne ".exe".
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

/// Messwerte fuer die Diagnose: laufen Audio-Bloecke, und ist Signal darin?
/// So steht im Log, ob Systemton und Mikrofon wirklich in der Spur sind.
#[derive(Default)]
pub struct AudioStats {
    pub mixed_blocks: AtomicU64,
    pub system_signal_blocks: AtomicU64,
    pub mic_signal_blocks: AtomicU64,
    system_peak_bits: AtomicU32,
    mic_peak_bits: AtomicU32,
}

#[derive(Debug, Clone, Copy)]
pub struct AudioStatsSnapshot {
    pub mixed_blocks: u64,
    pub system_signal_blocks: u64,
    pub mic_signal_blocks: u64,
    pub system_peak: f32,
    pub mic_peak: f32,
}

impl AudioStats {
    fn raise_peak(slot: &AtomicU32, value: f32) {
        let mut cur = slot.load(Ordering::Relaxed);
        loop {
            if value <= f32::from_bits(cur) {
                break;
            }
            match slot.compare_exchange_weak(
                cur,
                value.to_bits(),
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(v) => cur = v,
            }
        }
    }

    pub fn snapshot(&self) -> AudioStatsSnapshot {
        AudioStatsSnapshot {
            mixed_blocks: self.mixed_blocks.load(Ordering::Relaxed),
            system_signal_blocks: self.system_signal_blocks.load(Ordering::Relaxed),
            mic_signal_blocks: self.mic_signal_blocks.load(Ordering::Relaxed),
            system_peak: f32::from_bits(self.system_peak_bits.load(Ordering::Relaxed)),
            mic_peak: f32::from_bits(self.mic_peak_bits.load(Ordering::Relaxed)),
        }
    }
}

/// Ein geoeffneter WASAPI-Capture-Client (Loopback oder Mikrofon).
struct CaptureClient {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    format: SampleFormat,
    name: String,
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
        // 500 ms Puffer; gelesen wird pollend alle paar Millisekunden.
        let init_res =
            unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 5_000_000, 0, mix_ptr, None) };
        unsafe { CoTaskMemFree(Some(mix_ptr as *const c_void)) };
        let format = format_res.context("Audioformat nicht unterstuetzt")?;
        init_res.context("AudioClient konnte nicht initialisiert werden")?;
        let capture: IAudioCaptureClient = unsafe { client.GetService()? };
        Ok(Self {
            client,
            capture,
            format,
            name: String::new(),
        })
    }

    fn start(&self) -> Result<()> {
        unsafe { self.client.Start()? };
        Ok(())
    }
}

fn open_loopback() -> Result<CaptureClient> {
    let enumerator: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
        .context("kein Standard-Wiedergabegeraet gefunden")?;
    let mut c = CaptureClient::open(&device, true).context("Systemton (Loopback)")?;
    c.name = device_name(&device);
    Ok(c)
}

/// Listet aktive Aufnahmegeraete (Anzeigenamen) fuer die UI auf.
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

/// Bildet den Prozessnamen (ohne Pfad und ohne ".exe") zu einer PID.
fn process_exe_name(pid: u32) -> Option<String> {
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

/// Aktive Audio-Sessions auf dem Standard-Wiedergabegeraet als (App-Name, PID).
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

/// Listet Apps mit aktiver Audio-Wiedergabe (Prozessname ohne ".exe").
/// Wird nur aus der UI beim Oeffnen der App-Liste aufgerufen, kein Timer.
pub fn list_audio_apps() -> Vec<String> {
    enumerate_active_apps().into_iter().map(|(n, _)| n).collect()
}

/// Abschluss-Handler fuer ActivateAudioInterfaceAsync (Prozess-Loopback).
/// Handgeschriebenes COM-Objekt, weil windows-core kein direktes Crate ist.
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
    if wanted == IUnknown::IID || wanted == IActivateAudioInterfaceCompletionHandler::IID {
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
    let handler = &*(this as *const ActivationHandler);
    let op = IActivateAudioInterfaceAsyncOperation::from_raw(activateoperation);
    let mut hr = HRESULT(0);
    let mut unk: Option<IUnknown> = None;
    let _ = op.GetActivateResult(&mut hr, &mut unk);
    let result = if hr.0 >= 0 { unk } else { None };
    if let Ok(mut guard) = handler.done.lock() {
        if let Some(tx) = guard.take() {
            let _ = tx.send(result);
        }
    }
    drop(op);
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

/// Oeffnet einen Prozess-Loopback-Stream fuer eine PID (Windows 10 2004+).
/// Aendert nie die Windows-Lautstaerke, sondern liefert den Ton der App separat.
fn open_process_loopback(pid: u32) -> Result<CaptureClient> {
    unsafe {
        let size = std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>();
        let blob = CoTaskMemAlloc(size) as *mut AUDIOCLIENT_ACTIVATION_PARAMS;
        if blob.is_null() {
            bail!("Speicher fuer Audio-Parameter fehlgeschlagen");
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
        // PROPVARIANT gibt den BLOB beim Drop per CoTaskMemFree frei.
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
        let op = activation?;
        let result = rx.recv_timeout(Duration::from_secs(3));
        drop(op);
        drop(pv);
        match result {
            Ok(Some(unk)) => {
                let client: IAudioClient = unk.cast()?;
                CaptureClient::from_client(client, true)
            }
            Ok(None) => bail!("Prozess-Loopback-Aktivierung fehlgeschlagen (PID {pid})"),
            Err(_) => bail!("Prozess-Loopback-Aktivierung Zeitueberschreitung (PID {pid})"),
        }
    }
}

/// Oeffnet das Mikrofon laut Konfiguration. `Ok(None)` = absichtlich aus.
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
            .context("kein Standard-Aufnahmegeraet gefunden")?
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
            .ok_or_else(|| anyhow!("Mikrofon \"{req}\" nicht gefunden"))?
    };
    let mut c = CaptureClient::open(&device, false).context("Mikrofon")?;
    c.name = device_name(&device);
    Ok(Some(c))
}

/// Liest alle aktuell verfuegbaren Frames (roh + Anzahl).
fn get_available(client: &CaptureClient) -> Result<(Vec<u8>, u32)> {
    let padding = unsafe { client.client.GetCurrentPadding()? };
    let buffer_size = unsafe { client.client.GetBufferSize()? };
    if padding >= buffer_size {
        return Ok((Vec::new(), 0));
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
        return Ok((Vec::new(), 0));
    }
    let byte_len = frames as usize * client.format.block_align as usize;
    let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
    let raw = if silent || data.is_null() {
        vec![0u8; byte_len]
    } else {
        unsafe { std::slice::from_raw_parts(data, byte_len).to_vec() }
    };
    unsafe { client.capture.ReleaseBuffer(frames)? };
    Ok((raw, frames))
}

/// WASAPI-Interfaces sind COM-Objekte ohne `Send`-Marker. Jeder Client wird
/// ausschliesslich in genau einem Thread benutzt, der Thread-Wechsel direkt
/// nach dem Oeffnen ist daher sicher.
struct SendClient(CaptureClient);
unsafe impl Send for SendClient {}
impl SendClient {
    fn into_inner(self) -> CaptureClient {
        self.0
    }
}

/// Eingang des Mixers: Systemton, eine einzelne App oder Mikrofon.
enum MixerInput {
    System { end_pts: i64, frames: Vec<f32> },
    App { name: String, end_pts: i64, frames: Vec<f32> },
    Microphone { frames: Vec<f32> },
}

/// Loopback-Thread: liest Systemton und erzeugt bei Stille 10-ms-Silence-Bloecke.
fn loopback_thread(client: CaptureClient, tx: SyncSender<MixerInput>, stop: Arc<AtomicBool>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    if let Err(e) = client.start() {
        log::error(&format!("Systemton konnte nicht gestartet werden: {e}"));
        return;
    }
    log::info(&format!(
        "Systemton aktiv: {} ({} Kan., {} Hz, {} Bit{})",
        client.name,
        client.format.channels,
        client.format.rate,
        client.format.bits,
        if client.format.is_float { ", float" } else { "" }
    ));
    let silence = vec![0f32; SILENCE_FRAMES * 2];
    // Kein Ton = Stille. Damit die Zeitachse (und der Puffer des Mixers) exakt
    // weiterlaeuft, wird alle 10 ms ein 480-Frame-Silence-Block erzeugt,
    // solange kein echter Systemton ankommt.
    let mut next_silence = Instant::now() + Duration::from_millis(10);
    while !stop.load(Ordering::Relaxed) {
        let mut got_data = false;
        match get_available(&client) {
            Ok((raw, frames)) if frames > 0 => {
                let stereo = decode_to_stereo(&raw, &client.format);
                let resampled = resample_to_48k(&stereo, client.format.rate);
                if !resampled.is_empty() {
                    let _ = tx.try_send(MixerInput::System {
                        end_pts: qpc_now_100ns(),
                        frames: resampled,
                    });
                }
                got_data = true;
            }
            Ok(_) => {}
            Err(e) => {
                log::warn(&format!("Systemton-Lesefehler: {e}"));
                thread::sleep(Duration::from_millis(50));
            }
        }
        let now = Instant::now();
        if got_data {
            // Echter Ton: Silence-Uhr neu ausrichten (kleiner Vorlauf von 10 ms).
            next_silence = now + Duration::from_millis(10);
        } else {
            while now >= next_silence {
                let _ = tx.try_send(MixerInput::System {
                    end_pts: qpc_now_100ns(),
                    frames: silence.clone(),
                });
                next_silence += Duration::from_millis(10);
                // Nach langer Pause nicht mehrere Bloecke auf einmal nachschieben.
                if next_silence + Duration::from_millis(30) < now {
                    next_silence = now + Duration::from_millis(10);
                    break;
                }
            }
        }
        thread::sleep(Duration::from_millis(3));
    }
    unsafe {
        let _ = client.client.Stop();
    }
    log::info("Systemton-Aufnahme beendet.");
    unsafe { CoUninitialize() };
}

/// Mikrofon-Thread: liest das Aufnahmegeraet und schickt Bloecke an den Mixer.
fn microphone_thread(client: CaptureClient, tx: SyncSender<MixerInput>, stop: Arc<AtomicBool>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let device_label = client.name.clone();
    let format = client.format;
    if let Err(e) = client.start() {
        log::error(&format!(
            "Mikrofon \"{device_label}\" konnte nicht gestartet werden: {e}"
        ));
        return;
    }
    log::info(&format!(
        "Mikrofon aktiv: {device_label} ({} Kan., {} Hz, {} Bit{})",
        format.channels,
        format.rate,
        format.bits,
        if format.is_float { ", float" } else { "" }
    ));
    while !stop.load(Ordering::Relaxed) {
        match get_available(&client) {
            Ok((raw, frames)) if frames > 0 => {
                let stereo = decode_to_stereo(&raw, &format);
                let resampled = resample_to_48k(&stereo, format.rate);
                if !resampled.is_empty() {
                    let _ = tx.try_send(MixerInput::Microphone { frames: resampled });
                }
            }
            Ok(_) => {}
            Err(e) => {
                log::warn(&format!("Mikrofon-Lesefehler: {e}"));
                thread::sleep(Duration::from_millis(50));
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
    unsafe {
        let _ = client.client.Stop();
    }
    log::info("Mikrofon-Aufnahme beendet.");
    unsafe { CoUninitialize() };
}

/// Prozess-Loopback-Thread fuer eine App: liest den Ton nur dieser App.
fn app_loopback_thread(
    name: String,
    client: CaptureClient,
    tx: SyncSender<MixerInput>,
    stop: Arc<AtomicBool>,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    if let Err(e) = client.start() {
        log::warn(&format!("App-Audio '{name}' konnte nicht gestartet werden: {e}"));
        return;
    }
    log::info(&format!(
        "App-Audio aktiv: {name} ({} Kan., {} Hz, {} Bit{})",
        client.format.channels,
        client.format.rate,
        client.format.bits,
        if client.format.is_float { ", float" } else { "" }
    ));
    let silence = vec![0f32; SILENCE_FRAMES * 2];
    let mut next_silence = Instant::now() + Duration::from_millis(10);
    while !stop.load(Ordering::Relaxed) {
        let mut got_data = false;
        match get_available(&client) {
            Ok((raw, frames)) if frames > 0 => {
                let stereo = decode_to_stereo(&raw, &client.format);
                let resampled = resample_to_48k(&stereo, client.format.rate);
                if !resampled.is_empty() {
                    let _ = tx.try_send(MixerInput::App {
                        name: name.clone(),
                        end_pts: qpc_now_100ns(),
                        frames: resampled,
                    });
                }
                got_data = true;
            }
            Ok(_) => {}
            Err(e) => {
                log::warn(&format!("App-Audio '{name}' Lesefehler: {e}"));
                thread::sleep(Duration::from_millis(50));
            }
        }
        let now = Instant::now();
        if got_data {
            next_silence = now + Duration::from_millis(10);
        } else {
            while now >= next_silence {
                let _ = tx.try_send(MixerInput::App {
                    name: name.clone(),
                    end_pts: qpc_now_100ns(),
                    frames: silence.clone(),
                });
                next_silence += Duration::from_millis(10);
                if next_silence + Duration::from_millis(30) < now {
                    next_silence = now + Duration::from_millis(10);
                    break;
                }
            }
        }
        thread::sleep(Duration::from_millis(3));
    }
    unsafe {
        let _ = client.client.Stop();
    }
    log::info(&format!("App-Audio beendet: {name}"));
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
            // Puffer begrenzen (max. ~1 s), falls der Encoder nicht hinterherkommt.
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

/// Mischt Systemton und Mikrofon zu 1024-Frame-PCM16-Bloecken.
fn mixer_thread(
    rx: Receiver<MixerInput>,
    pcm_tx: SyncSender<RawAudioBlock>,
    stop: Arc<AtomicBool>,
    volumes: Arc<VolumeControl>,
    stats: Arc<AudioStats>,
) {
    let mut sys_buf: VecDeque<f32> = VecDeque::with_capacity(OUT_RATE as usize * 2);
    let mut mic_buf: VecDeque<f32> = VecDeque::new();
    let mut app_bufs: HashMap<String, VecDeque<f32>> = HashMap::new();
    let mut sys_end_pts: i64 = 0;
    let mut have_sys = false;
    const BLOCK_100NS: i64 = (BLOCK_FRAMES as i64 * 10_000_000) / OUT_RATE as i64;

    loop {
        // Alle anstehenden Eingaenge einsammeln.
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

        // Bloecke erzeugen, solange genug Systemton da ist (bei App-Modus:
        // sobald der erste App-Puffer einen Block voll hat).
        while have_sys
            && (sys_buf.len() >= BLOCK_FRAMES * 2
                || app_bufs.values().any(|b| b.len() >= BLOCK_FRAMES * 2))
        {
            let sys = if app_bufs.is_empty() {
                take_frames(&mut sys_buf, BLOCK_FRAMES)
            } else {
                // Pro App-Puffer einen Block nehmen (fehlende Frames = Stille),
                // mit der App-Lautstaerke skalieren und aufsummieren.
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
            let mut pcm = Vec::with_capacity(BLOCK_FRAMES * 2);
            let mut sys_peak = 0f32;
            let mut mic_peak = 0f32;
            for i in 0..BLOCK_FRAMES * 2 {
                let s = sys[i] * sys_vol;
                let m = mic[i] * mic_vol;
                sys_peak = sys_peak.max(s.abs());
                mic_peak = mic_peak.max(m.abs());
                let v = (s + m).clamp(-1.0, 1.0);
                pcm.push((v * 32767.0).round() as i16);
            }
            // Diagnose: laufen Bloecke, und ist Signal in Systemton/Mikrofon?
            stats.mixed_blocks.fetch_add(1, Ordering::Relaxed);
            if sys_peak > 0.001 {
                stats.system_signal_blocks.fetch_add(1, Ordering::Relaxed);
            }
            if mic_peak > 0.0005 {
                stats.mic_signal_blocks.fetch_add(1, Ordering::Relaxed);
            }
            AudioStats::raise_peak(&stats.system_peak_bits, sys_peak);
            AudioStats::raise_peak(&stats.mic_peak_bits, mic_peak);
            if pcm_tx.send(RawAudioBlock { pts, pcm }).is_err() {
                return; // Audio-Encoder beendet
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
    log::info("Audio-Mixer beendet.");
}

/// Laufende Audioaufnahme. `stop()` beendet alle Threads sauber.
pub struct AudioPipeline {
    stop: Arc<AtomicBool>,
    handles: Vec<JoinHandle<()>>,
    mixer: Option<JoinHandle<()>>,
    pub system_label: String,
    pub microphone_label: Option<String>,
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

/// Oeffnet Systemton (Pflicht) und optional das Mikrofon und startet alle
/// Audio-Threads. Der Aufrufer muss COM im MTA initialisiert haben.
pub fn start_audio(
    config: &Config,
    pcm_tx: SyncSender<RawAudioBlock>,
    volumes: Arc<VolumeControl>,
    stats: Arc<AudioStats>,
) -> Result<AudioPipeline> {
    volumes.set_app_volumes(&config.app_volumes);

    let (mic, microphone_label) = match open_microphone(&config.microphone) {
        Ok(Some(mic)) => {
            log::info(&format!("Mikrofon geoeffnet: {}", mic.name));
            let label = mic.name.clone();
            (Some(mic), Some(label))
        }
        Ok(None) => (None, None),
        Err(e) => {
            log::warn(&format!(
                "Mikrofon nicht verfuegbar: {e:#}. Aufnahme laeuft ohne Mikrofon."
            ));
            (None, None)
        }
    };

    let stop = Arc::new(AtomicBool::new(false));
    let (mix_tx, mix_rx) = sync_channel::<MixerInput>(512);

    let mut handles = Vec::new();
    let system_label: String;

    // Pro-App-Lautstaerke: nur aktiv, wenn mindestens eine App von 100 %
    // abweicht. Dann bekommt jede aktive Audio-App einen eigenen
    // Prozess-Loopback-Thread; sonst bleibt es beim billigen Geraete-Loopback.
    let app_mode = config
        .app_volumes
        .iter()
        .any(|a| (a.volume - 1.0).abs() > 0.001 && !normalize_app_name(&a.name).is_empty());
    let mut started_apps: Vec<String> = Vec::new();
    let mut app_failed = false;
    if app_mode {
        let apps = enumerate_active_apps();
        for (name, pid) in &apps {
            match open_process_loopback(*pid) {
                Ok(mut client) => {
                    client.name = name.clone();
                    let tx = mix_tx.clone();
                    let stop = stop.clone();
                    let app_name = name.clone();
                    let send_client = SendClient(client);
                    match thread::Builder::new()
                        .name(format!("saintclip-audio-app-{name}"))
                        .spawn(move || {
                            app_loopback_thread(app_name, send_client.into_inner(), tx, stop)
                        })
                    {
                        Ok(h) => {
                            started_apps.push(name.clone());
                            handles.push(h);
                        }
                        Err(e) => {
                            log::warn(&format!("App-Audio-Thread '{name}' fehlgeschlagen: {e}"));
                            app_failed = true;
                        }
                    }
                }
                Err(e) => {
                    log::warn(&format!("App-Audio '{name}' (PID {pid}) nicht verfuegbar: {e:#}"));
                    app_failed = true;
                }
            }
        }
    }
    if app_mode && !started_apps.is_empty() {
        let gains: Vec<String> = config
            .app_volumes
            .iter()
            .map(|a| format!("{} {}%", a.name, (a.volume * 100.0).round() as u32))
            .collect();
        let label = format!("Pro App ({})", started_apps.join(", "));
        log::info(&format!(
            "Audio pro App: {} Apps aktiv, Lautstaerken {}",
            started_apps.len(),
            if gains.is_empty() {
                "Standard".to_string()
            } else {
                gains.join(", ")
            }
        ));
        if app_failed {
            log::warn("Audio pro App: mindestens eine aktive App war nicht aufnehmbar.");
        }
        system_label = label;
    } else {
        if app_mode {
            log::warn(
                "Audio pro App: keine App aufnehmbar, Fallback auf Geraete-Loopback (Lautstaerken pro App nicht aktiv).",
            );
        }
        let loopback = open_loopback()?;
        system_label = loopback.name.clone();
        let tx = mix_tx.clone();
        let stop = stop.clone();
        let client = SendClient(loopback);
        let h = thread::Builder::new()
            .name("saintclip-audio-loopback".into())
            .spawn(move || loopback_thread(client.into_inner(), tx, stop))
            .context("Loopback-Thread konnte nicht gestartet werden")?;
        handles.push(h);
    }
    if let Some(mic) = mic {
        let tx = mix_tx.clone();
        let stop = stop.clone();
        let client = SendClient(mic);
        let h = thread::Builder::new()
            .name("saintclip-audio-mic".into())
            .spawn(move || microphone_thread(client.into_inner(), tx, stop))
            .context("Mikrofon-Thread konnte nicht gestartet werden")?;
        handles.push(h);
    }
    drop(mix_tx);

    let mixer = {
        let stop = stop.clone();
        let volumes = volumes.clone();
        let stats = stats.clone();
        thread::Builder::new()
            .name("saintclip-audio-mixer".into())
            .spawn(move || mixer_thread(mix_rx, pcm_tx, stop, volumes, stats))
            .context("Audio-Mixer-Thread konnte nicht gestartet werden")?
    };

    Ok(AudioPipeline {
        stop,
        handles,
        mixer: Some(mixer),
        system_label,
        microphone_label,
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
    fn resampling_changes_length() {
        let input = vec![0.25f32; 44_100 * 2];
        let out = resample_to_48k(&input, 44_100);
        assert_eq!(out.len() / 2, 48_000);
        assert!((out[0] - 0.25).abs() < 1e-6);
        let same = vec![0.1f32; 960 * 2];
        assert_eq!(resample_to_48k(&same, 48_000), same);
    }
}
