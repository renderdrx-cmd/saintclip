//! In-App-Wiedergabe von MP4-Clips ueber Media Foundation.
//!
//! Ein einzelner Worker-Thread (nur waehrend die Abspielansicht offen ist)
//! dekodiert das Video per IMFSourceReader (Hardware-Decode ueber einen
//! D3D11-Geraetemanager, Ausgabe RGB32 in den Speicher), dekodiert die
//! Audiospur einmalig in PCM und spielt sie ueber winmm `waveOut` ab.
//! Pro neuem Videobild wird `WM_PLAYER_FRAME` an das Hauptfenster geschickt;
//! im Pausen-Zustand wartet der Thread blockierend auf Befehle (kein Polling).
//! Beim Schliessen (`Drop`) wird alles freigegeben, auch Decoder und Geraet.

use anyhow::{anyhow, Context, Result};
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::{GUID, Interface, IUnknown, PCWSTR, PROPVARIANT};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Media::Audio::{
    waveOutClose, waveOutOpen, waveOutPause, waveOutPrepareHeader, waveOutReset, waveOutUnprepareHeader, waveOutWrite, HWAVEOUT, WAVEHDR, WAVEFORMATEX, CALLBACK_NULL,
    WAVE_FORMAT_PCM, WAVE_MAPPER,
};
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMFAttributes, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType, IMFSample, IMFSourceReader,
    MFAudioFormat_PCM, MFCreateAttributes, MFCreateDXGIDeviceManager, MFCreateMediaType,
    MFCreateSourceReaderFromURL, MFMediaType_Audio, MFMediaType_Video, MFStartup, MFShutdown,
    MFVideoFormat_RGB32, MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
    MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_PD_DURATION, MF_SOURCE_READERF_ENDOFSTREAM,
    MF_SOURCE_READER_D3D_MANAGER, MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_AUDIO_STREAM,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MFSTARTUP_FULL, MF_VERSION,
};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::log;

/// Nachricht an das Hauptfenster: neues Videobild liegt in `Player::take_frame`.
pub const WM_PLAYER_FRAME: u32 = WM_APP + 3;

const VIDEO_STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const AUDIO_STREAM: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;

/// Ein dekodiertes Videobild, von oben nach unten, BGRA, dicht gepackt.
pub struct PlayerFrame {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct PlayerSnapshot {
    pub duration_secs: f64,
    pub position_secs: f64,
    pub playing: bool,
    pub muted: bool,
    pub has_audio: bool,
    #[allow(dead_code)]
    pub hw_decode: bool,
    pub finished: bool,
    pub error: Option<String>,
}

enum Cmd {
    Play,
    Pause,
    Toggle,
    Seek(f32),
    SetMuted(bool),
    Shutdown,
}

struct Shared {
    duration: f64,
    pos_at_clock: f64,
    clock_start: Option<Instant>,
    playing: bool,
    muted: bool,
    has_audio: bool,
    hw_decode: bool,
    finished: bool,
    error: Option<String>,
    frame: Option<PlayerFrame>,
    next_seq: u64,
}

impl Shared {
    fn position(&self) -> f64 {
        let base = if self.playing && !self.finished {
            match self.clock_start {
                Some(t) => (self.pos_at_clock + t.elapsed().as_secs_f64()).min(self.duration),
                None => self.pos_at_clock,
            }
        } else {
            self.pos_at_clock
        };
        base.clamp(0.0, self.duration.max(0.0))
    }
}

pub struct Player {
    tx: Sender<Cmd>,
    shared: Arc<Mutex<Shared>>,
    join: Option<JoinHandle<()>>,
}

impl Player {
    /// Oeffnet die MP4-Datei, dekodiert das erste Bild und die Audiospur.
    pub fn open(path: &Path, notify_hwnd: HWND, muted: bool) -> Result<Player> {
        let (tx, rx) = channel::<Cmd>();
        let (init_tx, init_rx) =
            channel::<Result<(f64, bool, bool, u32, u32, Option<PlayerFrame>)>>();
        let shared = Arc::new(Mutex::new(Shared {
            duration: 0.0,
            pos_at_clock: 0.0,
            clock_start: None,
            playing: false,
            muted,
            has_audio: false,
            hw_decode: false,
            finished: false,
            error: None,
            frame: None,
            next_seq: 1,
        }));
        let shared_thread = shared.clone();
        let path_buf: PathBuf = path.to_path_buf();
        let notify_raw = notify_hwnd.0 as isize;
        let join = thread::Builder::new()
            .name("saintclip-player".into())
            .spawn(move || {
                let notify_hwnd = HWND(notify_raw as *mut core::ffi::c_void);
                worker_main(path_buf, notify_hwnd, muted, shared_thread, rx, init_tx);
            })
            .context("Player-Thread konnte nicht gestartet werden")?;
        match init_rx.recv() {
            Ok(Ok((duration, has_audio, hw_decode, w, h, first))) => {
                if let Ok(mut s) = shared.lock() {
                    s.duration = duration;
                    s.has_audio = has_audio;
                    s.hw_decode = hw_decode;
                    if let Some(f) = first {
                        s.frame = Some(f);
                    }
                }
                let file = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                log::info(&format!(
                    "Player: '{}' {}x{}, {:.1} s, Hardware-Decode {}, Audio {}",
                    file,
                    w,
                    h,
                    duration,
                    if hw_decode { "ja" } else { "nein" },
                    if has_audio { "ja" } else { "nein" }
                ));
                Ok(Player {
                    tx,
                    shared,
                    join: Some(join),
                })
            }
            Ok(Err(e)) => {
                let _ = join.join();
                Err(e)
            }
            Err(_) => {
                let _ = join.join();
                Err(anyhow!("Player-Thread antwortet nicht"))
            }
        }
    }

    pub fn play(&self) {
        let _ = self.tx.send(Cmd::Play);
    }

    pub fn pause(&self) {
        let _ = self.tx.send(Cmd::Pause);
    }

    pub fn toggle(&self) {
        let _ = self.tx.send(Cmd::Toggle);
    }

    pub fn seek(&self, frac: f32) {
        let _ = self.tx.send(Cmd::Seek(frac.clamp(0.0, 1.0)));
    }

    pub fn set_muted(&self, muted: bool) {
        let _ = self.tx.send(Cmd::SetMuted(muted));
    }

    pub fn snapshot(&self) -> PlayerSnapshot {
        let s = match self.shared.lock() {
            Ok(s) => s,
            Err(_) => {
                return PlayerSnapshot {
                    duration_secs: 0.0,
                    position_secs: 0.0,
                    playing: false,
                    muted: false,
                    has_audio: false,
                    hw_decode: false,
                    finished: true,
                    error: Some("Player-Zustand nicht lesbar".into()),
                }
            }
        };
        PlayerSnapshot {
            duration_secs: s.duration,
            position_secs: s.position(),
            playing: s.playing,
            muted: s.muted,
            has_audio: s.has_audio,
            hw_decode: s.hw_decode,
            finished: s.finished,
            error: s.error.clone(),
        }
    }

    /// Liefert das neueste noch nicht abgeholte Bild.
    pub fn take_frame(&self) -> Option<PlayerFrame> {
        self.shared.lock().ok().and_then(|mut s| s.frame.take())
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Shutdown);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

// ----------------------------------------------------------------------
// Media-Foundation-Hilfen
// ----------------------------------------------------------------------

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn create_d3d_device() -> Result<ID3D11Device> {
    let levels = [
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    let mut device: Option<ID3D11Device> = None;
    let mut level = D3D_FEATURE_LEVEL_11_0;
    D3D11CreateDevice(
        None,
        D3D_DRIVER_TYPE_HARDWARE,
        windows::Win32::Foundation::HMODULE::default(),
        D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
        Some(&levels),
        D3D11_SDK_VERSION,
        Some(&mut device),
        Some(&mut level),
        None,
    )
    .context("D3D11-Geraet fuer Hardware-Decode fehlgeschlagen")?;
    device.ok_or_else(|| anyhow!("D3D11Device fehlt"))
}

/// Haelt D3D11-Geraet und DXGI-Geraetemanager am Leben, solange der Reader
/// fuer Hardware-Decode benutzt wird.
struct ReaderKeep {
    _device: Option<ID3D11Device>,
    _manager: Option<IMFDXGIDeviceManager>,
}

/// Erzeugt einen Quell-Reader fuer den Videostream. Mit `with_d3d` wird ein
/// D3D11-Geraetemanager gesetzt (Hardware-Decode); Ausgabe ist RGB32 im
/// Systemspeicher.
unsafe fn create_video_reader(
    path: &Path,
    with_d3d: bool,
) -> Result<(IMFSourceReader, bool, ReaderKeep)> {
    let url = wide(&path.to_string_lossy());
    let mut attrs_opt: Option<IMFAttributes> = None;
    MFCreateAttributes(&mut attrs_opt, 4)?;
    let attrs = attrs_opt.ok_or_else(|| anyhow!("Attribute fehlen"))?;
    // Nur EIN Flag setzen: ENABLE_VIDEO_PROCESSING und
    // ENABLE_ADVANCED_VIDEO_PROCESSING zusammen lassen
    // MFCreateSourceReaderFromURL mit 0x80070057 scheitern. Das Advanced-Flag
    // allein macht die Skalierung auf die Zielgroesse (RGB32).
    let _ = attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1);
    let mut hw = false;
    let mut _device_keep: Option<ID3D11Device> = None;
    let mut _manager_keep: Option<IMFDXGIDeviceManager> = None;
    if with_d3d {
        let device = create_d3d_device()?;
        let mut token = 0u32;
        let mut manager: Option<IMFDXGIDeviceManager> = None;
        MFCreateDXGIDeviceManager(&mut token, &mut manager)
            .context("MFCreateDXGIDeviceManager fehlgeschlagen")?;
        let manager = manager.ok_or_else(|| anyhow!("DXGI-Geraetemanager fehlt"))?;
        manager
            .ResetDevice(&device, token)
            .context("DXGI-Geraetemanager ResetDevice fehlgeschlagen")?;
        let unk: IUnknown = device.cast()?;
        let mgr_unk: IUnknown = manager.cast()?;
        attrs
            .SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &mgr_unk)
            .context("D3D-Manager konnte nicht gesetzt werden")?;
        let _ = unk;
        hw = true;
        _device_keep = Some(device);
        _manager_keep = Some(manager);
    }
    let reader = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), &attrs)
        .context("MP4 konnte nicht geoeffnet werden")?;
    // Ausgabe: dekodiertes Bild als RGB32 (BGRA) in den Speicher.
    let mt: IMFMediaType = MFCreateMediaType()?;
    mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
    reader
        .SetCurrentMediaType(VIDEO_STREAM, None, &mt)
        .context("RGB32-Ausgabe konnte nicht gesetzt werden")?;
    Ok((
        reader,
        hw,
        ReaderKeep {
            _device: _device_keep,
            _manager: _manager_keep,
        },
    ))
}

/// Liest die aktuelle Bildgroesse des Videostreams.
unsafe fn video_dimensions(reader: &IMFSourceReader) -> Result<(u32, u32)> {
    let mt = reader.GetCurrentMediaType(VIDEO_STREAM)?;
    let size = mt.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
    let w = (size >> 32) as u32;
    let h = (size & 0xffff_ffff) as u32;
    if w == 0 || h == 0 {
        return Err(anyhow!("Bildgroesse unbekannt"));
    }
    Ok((w, h))
}

/// Liest ein Sample und kopiert es als dicht gepacktes, von oben nach unten
/// gespeichertes BGRA-Bild. `Ok(None)` bedeutet Ende des Streams.
unsafe fn read_video_frame(
    reader: &IMFSourceReader,
    w: u32,
    h: u32,
) -> Result<Option<(i64, Vec<u8>)>> {
    loop {
        let mut flags = 0u32;
        let mut ts = 0i64;
        let mut sample: Option<IMFSample> = None;
        reader.ReadSample(
            VIDEO_STREAM,
            0,
            None,
            Some(&mut flags),
            Some(&mut ts),
            Some(&mut sample),
        )?;
        if let Some(sample) = sample {
            let buffer: IMFMediaBuffer = sample.ConvertToContiguousBuffer()?;
            let len = (w as usize) * (h as usize) * 4;
            let mut out = vec![0u8; len];
            let copied = copy_buffer_to_bgra(&buffer, w, h, &mut out);
            if copied {
                return Ok(Some((ts, out)));
            }
            continue;
        }
        if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
            return Ok(None);
        }
        // Stream-Tick ohne Sample: weiterlesen.
    }
}

/// Kopiert einen RGB32-Puffer (mit moeglichem Zeilen-Padding oder negativer
/// Zeilenfolge) nach `out` (BGRA, dicht, oben zuerst).
unsafe fn copy_buffer_to_bgra(
    buffer: &IMFMediaBuffer,
    w: u32,
    h: u32,
    out: &mut [u8],
) -> bool {
    let row_bytes = (w as usize) * 4;
    let hh = h as usize;
    if let Ok(buf2d) = buffer.cast::<IMF2DBuffer>() {
        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut pitch: i32 = 0;
        if buf2d.Lock2D(&mut ptr, &mut pitch).is_ok() {
            if !ptr.is_null() && pitch != 0 {
                let step = (pitch as isize).abs();
                // Lock2D liefert die erste Zeile; bei negativem Pitch liegt sie
                // am Ende des Puffers (unten zuerst).
                let base = if pitch < 0 {
                    ptr.offset(pitch as isize * (hh as isize - 1))
                } else {
                    ptr
                };
                for row in 0..hh {
                    let src = base.offset(row as isize * step);
                    std::ptr::copy_nonoverlapping(
                        src,
                        out.as_mut_ptr().add(row * row_bytes),
                        row_bytes,
                    );
                }
                let _ = buf2d.Unlock2D();
                return true;
            }
            let _ = buf2d.Unlock2D();
        }
    }
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut max_len = 0u32;
    let mut cur_len = 0u32;
    if buffer.Lock(&mut ptr, Some(&mut max_len), Some(&mut cur_len)).is_err() || ptr.is_null() {
        return false;
    }
    let avail = cur_len.min(max_len) as usize;
    let tight = row_bytes * hh;
    if avail >= tight {
        std::ptr::copy_nonoverlapping(ptr, out.as_mut_ptr(), tight);
        let _ = buffer.Unlock();
        return true;
    }
    let _ = buffer.Unlock();
    // Puffer kuerzer als erwartet: nur volle Zeilen kopieren.
    false
}

struct PcmInfo {
    bytes: Vec<u8>,
    channels: u16,
    sample_rate: u32,
    /// Chunk-Groesse in Bytes (10tel-Sekunde, Vielfaches von BlockAlign).
    chunk_bytes: usize,
}

/// Dekodiert die Audiospur einmalig nach PCM 16 Bit. Fehler ergeben `None`
/// (Wiedergabe laeuft dann ohne Ton weiter).
unsafe fn load_audio(path: &Path) -> Option<PcmInfo> {
    let url = wide(&path.to_string_lossy());
    let reader = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), None).ok()?;
    if reader.GetNativeMediaType(AUDIO_STREAM, 0).is_err() {
        return None;
    }
    let mut configured = false;
    if let Ok(mt) = MFCreateMediaType() {
        let _ = mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
        let _ = mt.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM);
        let _ = mt.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2);
        let _ = mt.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000);
        let _ = mt.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16);
        let _ = mt.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4);
        let _ = mt.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 192000);
        if reader.SetCurrentMediaType(AUDIO_STREAM, None, &mt).is_ok() {
            configured = true;
        }
    }
    if !configured {
        if let Ok(mt) = MFCreateMediaType() {
            let _ = mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
            let _ = mt.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM);
            if reader.SetCurrentMediaType(AUDIO_STREAM, None, &mt).is_ok() {
                configured = true;
            }
        }
    }
    if !configured {
        log::warn("Player: PCM-Audioformat konnte nicht gesetzt werden; Ton aus.");
        return None;
    }
    let cur = reader.GetCurrentMediaType(AUDIO_STREAM).ok()?;
    let channels = cur.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(2);
    let sample_rate = cur.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(48000);
    let bits = cur.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE).unwrap_or(16);
    if bits != 16 || (channels != 1 && channels != 2) {
        log::warn(&format!(
            "Player: Audioformat {bits} Bit, {channels} Kanaele wird nicht unterstuetzt; Ton aus."
        ));
        return None;
    }
    let mut bytes: Vec<u8> = Vec::new();
    loop {
        let mut flags = 0u32;
        let mut ts = 0i64;
        let mut sample: Option<IMFSample> = None;
        if reader
            .ReadSample(AUDIO_STREAM, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))
            .is_err()
        {
            break;
        }
        if let Some(sample) = sample {
            if let Ok(buffer) = sample.ConvertToContiguousBuffer() {
                let mut ptr: *mut u8 = std::ptr::null_mut();
                let mut cur_len = 0u32;
                if buffer.Lock(&mut ptr, None, Some(&mut cur_len)).is_ok() && !ptr.is_null() {
                    let slice = std::slice::from_raw_parts(ptr, cur_len as usize);
                    bytes.extend_from_slice(slice);
                    let _ = buffer.Unlock();
                }
            }
        } else if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
            break;
        }
    }
    let block_align = channels as usize * 2;
    let usable = bytes.len() - (bytes.len() % block_align);
    bytes.truncate(usable);
    if bytes.is_empty() {
        return None;
    }
    let chunk_bytes = ((sample_rate as usize * block_align) / 10).max(block_align);
    let chunk_bytes = chunk_bytes - (chunk_bytes % block_align);
    Some(PcmInfo {
        bytes,
        channels: channels as u16,
        sample_rate,
        chunk_bytes,
    })
}

// ----------------------------------------------------------------------
// winmm waveOut
// ----------------------------------------------------------------------

struct WaveOut {
    handle: HWAVEOUT,
    headers: Vec<Box<WAVEHDR>>,
    chunk_bytes: usize,
    channels: u16,
    sample_rate: u32,
}

impl WaveOut {
    unsafe fn new(pcm: &PcmInfo) -> Result<Self> {
        let block_align = pcm.channels * 2;
        let fmt = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: pcm.channels,
            nSamplesPerSec: pcm.sample_rate,
            nAvgBytesPerSec: pcm.sample_rate * block_align as u32,
            nBlockAlign: block_align,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut handle = HWAVEOUT::default();
        let res = waveOutOpen(
            Some(&mut handle),
            WAVE_MAPPER,
            &fmt as *const WAVEFORMATEX,
            0,
            0,
            CALLBACK_NULL,
        );
        if res != 0 {
            return Err(anyhow!("waveOutOpen fehlgeschlagen: {res}"));
        }
        let chunk = pcm.chunk_bytes.max(block_align as usize);
        let total = pcm.bytes.len();
        let n = (total + chunk - 1) / chunk;
        let mut headers: Vec<Box<WAVEHDR>> = Vec::with_capacity(n);
        let base = pcm.bytes.as_ptr();
        for i in 0..n {
            let off = i * chunk;
            let len = chunk.min(total - off);
            let ptr = base.add(off) as *mut u8;
            let mut hdr = Box::new(WAVEHDR {
                lpData: windows::core::PSTR(ptr),
                dwBufferLength: len as u32,
                dwBytesRecorded: 0,
                dwUser: 0,
                dwFlags: 0,
                dwLoops: 0,
                lpNext: std::ptr::null_mut(),
                reserved: 0,
            });
            let r = waveOutPrepareHeader(handle, &mut *hdr, size_of::<WAVEHDR>() as u32);
            if r != 0 {
                let _ = waveOutClose(handle);
                return Err(anyhow!("waveOutPrepareHeader fehlgeschlagen: {r}"));
            }
            headers.push(hdr);
        }
        Ok(Self {
            handle,
            headers,
            chunk_bytes: chunk,
            channels: pcm.channels,
            sample_rate: pcm.sample_rate,
        })
    }

    /// Setzt die Wiedergabe an `pos_secs` zurueck und reiht alle restlichen
    /// Chunks ein. `pcm` bleibt dabei im Besitz des Workers (nur Zeiger).
    unsafe fn play_from(&mut self, pcm: &[u8], pos_secs: f64) {
        let _ = waveOutReset(self.handle);
        let block = self.channels as usize * 2;
        let byte_pos = (pos_secs.max(0.0) * self.sample_rate as f64 * block as f64) as usize;
        let byte_pos = byte_pos - (byte_pos % block);
        let start_chunk = (byte_pos / self.chunk_bytes.max(1)).min(self.headers.len());
        for h in self.headers.iter_mut().skip(start_chunk) {
            let len = h.dwBufferLength;
            if len == 0 {
                continue;
            }
            let _ = waveOutWrite(self.handle, &mut **h, size_of::<WAVEHDR>() as u32);
        }
        let _ = pcm;
    }

    unsafe fn pause(&self) {
        let _ = waveOutPause(self.handle);
    }

    unsafe fn stop(&self) {
        let _ = waveOutReset(self.handle);
    }
}

impl Drop for WaveOut {
    fn drop(&mut self) {
        unsafe {
            let _ = waveOutReset(self.handle);
            for h in self.headers.iter_mut() {
                let _ = waveOutUnprepareHeader(self.handle, &mut **h, size_of::<WAVEHDR>() as u32);
            }
            let _ = waveOutClose(self.handle);
        }
    }
}

// ----------------------------------------------------------------------
// Worker-Thread
// ----------------------------------------------------------------------

enum Flow {
    Continue,
    Quit,
    /// Wiedergabe wurde neu gestartet/gesucht: aktuellen Lesevorgang verwerfen.
    Restart,
}

struct Worker {
    reader: IMFSourceReader,
    _keep: ReaderKeep,
    vw: u32,
    vh: u32,
    notify: HWND,
    shared: Arc<Mutex<Shared>>,
    pcm: Option<PcmInfo>,
    wave: Option<WaveOut>,
    duration: f64,
    playing: bool,
    muted: bool,
    finished: bool,
    pos_at_clock: f64,
    clock_start: Option<Instant>,
    origin_pts: i64,
    hw_decode: bool,
}

impl Worker {
    fn current_pos(&self) -> f64 {
        if self.playing && !self.finished {
            match self.clock_start {
                Some(t) => (self.pos_at_clock + t.elapsed().as_secs_f64()).min(self.duration),
                None => self.pos_at_clock,
            }
        } else {
            self.pos_at_clock
        }
        .clamp(0.0, self.duration.max(0.0))
    }

    fn sync_shared(&self) {
        if let Ok(mut s) = self.shared.lock() {
            s.duration = self.duration;
            s.pos_at_clock = self.pos_at_clock;
            s.clock_start = self.clock_start;
            s.playing = self.playing;
            s.muted = self.muted;
            s.finished = self.finished;
            s.hw_decode = self.hw_decode;
            s.has_audio = self.pcm.is_some();
        }
    }

    fn set_error(&self, msg: String) {
        log::error(&format!("Player: {msg}"));
        if let Ok(mut s) = self.shared.lock() {
            s.error = Some(msg);
            s.playing = false;
            s.clock_start = None;
        }
    }

    fn publish(&self, mut frame: PlayerFrame) {
        if let Ok(mut s) = self.shared.lock() {
            frame.seq = s.next_seq;
            s.next_seq = s.next_seq.wrapping_add(1);
            s.frame = Some(frame);
        }
        unsafe {
            let _ = PostMessageW(self.notify, WM_PLAYER_FRAME, WPARAM(0), LPARAM(0));
        }
    }

    /// Startet Wiedergabe an `pos` (seek + flush + Audiospur ab Position).
    /// Bei `want_play == false` wird nur das Bild an dieser Stelle gezeigt.
    fn start_at(&mut self, pos: f64, want_play: bool) -> Result<()> {
        let pos = pos.clamp(0.0, self.duration.max(0.0));
        let pts = (pos * 10_000_000.0).round() as i64;
        unsafe {
            let _ = self.reader.Flush(VIDEO_STREAM);
            let pv = PROPVARIANT::from(pts.max(0) as u64);
            self.reader
                .SetCurrentPosition(&GUID::from_u128(0), &pv)
                .context("Springen im Video fehlgeschlagen")?;
        }
        self.pos_at_clock = pos;
        self.origin_pts = pts;
        self.finished = false;
        self.playing = false;
        self.clock_start = None;

        // Erstes Bild an der Zielstelle holen und anzeigen (auch bei Pause).
        let slot = (10_000_000 / 60).max(1); // etwa ein Frame Toleranz
        for _ in 0..600 {
            match unsafe { read_video_frame(&self.reader, self.vw, self.vh) }? {
                Some((ts, bgra)) => {
                    if ts + slot < pts {
                        continue; // liegt noch vor der Zielstelle (Keyframe davor)
                    }
                    self.origin_pts = pts.min(ts);
                    self.publish(PlayerFrame {
                        seq: 0,
                        width: self.vw,
                        height: self.vh,
                        bgra,
                    });
                    break;
                }
                None => {
                    // Ende direkt nach dem Sprung: letztes Bild bleibt stehen.
                    break;
                }
            }
        }

        if let Some(w) = self.wave.as_mut() {
            unsafe {
                if self.muted {
                    w.stop();
                } else if let Some(pcm) = &self.pcm {
                    w.play_from(&pcm.bytes, pos);
                    if !want_play {
                        w.pause();
                    }
                }
            }
        }
        if want_play {
            if self.pos_at_clock >= self.duration - 0.01 && self.duration > 0.0 {
                // Am Ende: von vorn beginnen.
                return self.start_at(0.0, true);
            }
            self.playing = true;
            self.clock_start = Some(Instant::now());
        }
        self.sync_shared();
        Ok(())
    }

    fn pause(&mut self) {
        if !self.playing {
            return;
        }
        let pos = self.current_pos();
        self.pos_at_clock = pos;
        self.clock_start = None;
        self.playing = false;
        if let Some(w) = self.wave.as_ref() {
            unsafe { w.pause() };
        }
        self.sync_shared();
    }

    fn finish(&mut self) {
        self.playing = false;
        self.finished = true;
        self.clock_start = None;
        self.pos_at_clock = self.duration;
        if let Some(w) = self.wave.as_ref() {
            unsafe { w.stop() };
        }
        self.sync_shared();
    }

    fn handle_cmd(&mut self, cmd: Cmd) -> Flow {
        match cmd {
            Cmd::Shutdown => return Flow::Quit,
            Cmd::Play => {
                if self.playing {
                    return Flow::Continue;
                }
                let pos = if self.finished { 0.0 } else { self.current_pos() };
                match self.start_at(pos, true) {
                    Ok(()) => return Flow::Restart,
                    Err(e) => self.set_error(format!("{e:#}")),
                }
                return Flow::Continue;
            }
            Cmd::Pause => {
                self.pause();
                return Flow::Continue;
            }
            Cmd::Toggle => {
                if self.playing {
                    self.pause();
                    return Flow::Continue;
                }
                let pos = if self.finished { 0.0 } else { self.current_pos() };
                match self.start_at(pos, true) {
                    Ok(()) => return Flow::Restart,
                    Err(e) => self.set_error(format!("{e:#}")),
                }
                return Flow::Continue;
            }
            Cmd::Seek(frac) => {
                let target = frac as f64 * self.duration;
                let want_play = self.playing;
                match self.start_at(target, want_play) {
                    Ok(()) => return Flow::Restart,
                    Err(e) => self.set_error(format!("{e:#}")),
                }
                return Flow::Continue;
            }
            Cmd::SetMuted(muted) => {
                if self.muted == muted {
                    return Flow::Continue;
                }
                self.muted = muted;
                let pos_now = self.current_pos();
                let was_playing = self.playing && !self.finished;
                if let Some(w) = self.wave.as_mut() {
                    unsafe {
                        if muted {
                            w.stop();
                        } else if was_playing {
                            if let Some(pcm) = &self.pcm {
                                w.play_from(&pcm.bytes, pos_now);
                            }
                        }
                    }
                }
                self.sync_shared();
            }
        }
        Flow::Continue
    }

    fn run(&mut self, rx: Receiver<Cmd>) {
        loop {
            if !self.playing || self.finished {
                // Pause: blockierend auf den naechsten Befehl warten (kein Polling).
                match rx.recv() {
                    Ok(cmd) => match self.handle_cmd(cmd) {
                        Flow::Quit => break,
                        Flow::Continue | Flow::Restart => continue,
                    },
                    Err(_) => break,
                }
            }
            // Laufende Wiedergabe: zuerst anstehende Befehle abarbeiten.
            let mut restart = false;
            loop {
                match rx.try_recv() {
                    Ok(cmd) => match self.handle_cmd(cmd) {
                        Flow::Quit => return,
                        Flow::Restart => {
                            restart = true;
                            break;
                        }
                        Flow::Continue => {}
                    },
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                }
            }
            if restart {
                continue;
            }
            if !self.playing || self.finished {
                continue;
            }

            // Naechstes Videobild dekodieren.
            let next = match unsafe { read_video_frame(&self.reader, self.vw, self.vh) } {
                Ok(v) => v,
                Err(e) => {
                    self.set_error(format!("{e:#}"));
                    continue;
                }
            };
            let Some((ts, bgra)) = next else {
                self.finish();
                continue;
            };
            let rel_secs = ((ts - self.origin_pts).max(0) as f64) / 10_000_000.0;
            let clock = self.clock_start.unwrap_or_else(Instant::now);
            let due = clock + Duration::from_secs_f64(rel_secs);

            // Bis zum Anzeigezeitpunkt warten, dabei Befehle annehmen.
            let mut skip_frame = false;
            loop {
                let now = Instant::now();
                if now >= due {
                    break;
                }
                let remaining = due - now;
                let wait = remaining.min(Duration::from_millis(25));
                match rx.recv_timeout(wait) {
                    Ok(cmd) => match self.handle_cmd(cmd) {
                        Flow::Quit => return,
                        Flow::Restart => {
                            skip_frame = true;
                            break;
                        }
                        Flow::Continue => {
                            if !self.playing || self.finished {
                                skip_frame = true;
                                break;
                            }
                        }
                    },
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
            if skip_frame {
                continue;
            }
            if self.current_pos() >= self.duration && self.duration > 0.0 {
                self.finish();
                continue;
            }
            self.publish(PlayerFrame {
                seq: 0,
                width: self.vw,
                height: self.vh,
                bgra,
            });
            if let Ok(mut s) = self.shared.lock() {
                s.pos_at_clock = self.pos_at_clock;
                s.clock_start = self.clock_start;
            }
        }
    }
}

/// Eine geoeffnete Datei: Videoreader, Groesse, Dauer, Ton und erstes Bild.
struct Session {
    reader: IMFSourceReader,
    keep: ReaderKeep,
    vw: u32,
    vh: u32,
    duration: f64,
    pcm: Option<PcmInfo>,
    hw: bool,
    first: Option<PlayerFrame>,
}

/// Oeffnet die Datei komplett (Video, Dauer, Ton, erstes Bild). Jeder Fehler
/// hier fuehrt im Aufrufer zum Software-Fallback.
unsafe fn open_session(path: &Path, with_d3d: bool) -> Result<Session> {
    let (reader, hw, keep) = create_video_reader(path, with_d3d)?;
    let (vw, vh) = video_dimensions(&reader)?;
    let duration = match reader.GetPresentationAttribute(u32::MAX, &MF_PD_DURATION) {
        Ok(pv) => {
            let raw = *pv.as_raw();
            let v = raw.Anonymous.Anonymous.Anonymous.uhVal;
            v as f64 / 10_000_000.0
        }
        Err(_) => 0.0,
    };
    let pcm = load_audio(path);
    let first = match read_video_frame(&reader, vw, vh)? {
        Some((_, bgra)) => Some(PlayerFrame {
            seq: 0,
            width: vw,
            height: vh,
            bgra,
        }),
        None => None,
    };
    Ok(Session {
        reader,
        keep,
        vw,
        vh,
        duration,
        pcm,
        hw,
        first,
    })
}

fn worker_main(
    path: PathBuf,
    notify: HWND,
    muted: bool,
    shared: Arc<Mutex<Shared>>,
    rx: Receiver<Cmd>,
    init_tx: Sender<Result<(f64, bool, bool, u32, u32, Option<PlayerFrame>)>>,
) {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
    }
    if let Err(e) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) } {
        let _ = init_tx.send(Err(anyhow!("Media Foundation konnte nicht gestartet werden: {e}")));
        return;
    }

    // Erst Hardware-Decode versuchen; jeder Fehler (Reader, Media-Type, erstes
    // Bild) faellt sauber auf Software-Decode zurueck statt abzubrechen.
    let opened = match unsafe { open_session(&path, true) } {
        Ok(s) => Ok(s),
        Err(e) => {
            log::warn(&format!(
                "Player: Hardware-Decode nicht verfuegbar ({e:#}); Fallback Software."
            ));
            unsafe { open_session(&path, false) }
        }
    };

    let Session {
        reader,
        keep,
        vw,
        vh,
        duration,
        pcm,
        hw,
        first,
    } = match opened {
        Ok(v) => v,
        Err(e) => {
            let _ = init_tx.send(Err(e));
            unsafe {
                let _ = MFShutdown();
                windows::Win32::System::Com::CoUninitialize();
            }
            return;
        }
    };

    let wave = match &pcm {
        Some(p) => match unsafe { WaveOut::new(p) } {
            Ok(w) => Some(w),
            Err(e) => {
                log::warn(&format!("Player: Ton nicht verfuegbar ({e:#})."));
                None
            }
        },
        None => None,
    };
    let has_audio = pcm.is_some() && wave.is_some();

    let mut worker = Worker {
        reader,
        _keep: keep,
        vw,
        vh,
        notify,
        shared,
        pcm: if has_audio { pcm } else { None },
        wave: if has_audio { wave } else { None },
        duration,
        playing: false,
        muted,
        finished: false,
        pos_at_clock: 0.0,
        clock_start: None,
        origin_pts: 0,
        hw_decode: hw,
    };
    worker.sync_shared();
    if init_tx
        .send(Ok((duration, has_audio, hw, vw, vh, first)))
        .is_err()
    {
        unsafe {
            let _ = MFShutdown();
            windows::Win32::System::Com::CoUninitialize();
        }
        return;
    }

    worker.run(rx);

    // Alles freigeben: Wellenausgabe, Decoder, Pipeline.
    drop(worker);
    log::info("Player: Wiedergabe geschlossen, Decoder und Ressourcen freigegeben.");
    unsafe {
        let _ = MFShutdown();
        windows::Win32::System::Com::CoUninitialize();
    }
}

// Wird nur fuer die Groessenpruefung importiert; haelt den Import stabil.
#[allow(dead_code)]
fn _unused(_: Option<IMFMediaBuffer>) {}
