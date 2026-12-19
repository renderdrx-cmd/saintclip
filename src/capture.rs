//! Bildschirmaufnahme ueber Windows Graphics Capture (WGC) + D3D11.
//!
//! Aufgenommen wird der gewaehlte Monitor, der Hauptmonitor oder alle Monitore
//! nebeneinander (Desktop, Fullscreen, Borderless und Fenster gleichermassen).
//! Pro Monitor laeuft ein eigener WGC-Framepool. Die BGRA-Frames werden im
//! D3D11-Videoprozessor direkt in eine NV12-Textur gesetzt: bei einem Monitor
//! wird skaliert, bei "alle Monitore" werden die Bilder als mehrere Streams
//! nebeneinander in dieselbe NV12-Textur komponiert (kein CPU-Kompositing).
//! Danach wird das Bild in den Systemspeicher kopiert und an den Encoder
//! geschickt. Der Capture-Thread ist getrennt vom Encoder, damit ein voller
//! Encoder-Puffer die Aufnahme nicht blockiert.

use crate::config::Config;
use crate::encoder::{RawVideoFrame, VideoSample};
use crate::engine::EngineEvent;
use crate::log;
use anyhow::{anyhow, bail, Context, Result};
use std::mem::ManuallyDrop;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use windows::core::{factory, Interface, IInspectable};
use windows::Foundation::{EventRegistrationToken, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{BOOL, HMODULE, LPARAM, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::Media::MediaFoundation::{
    IMFMediaBuffer, IMFSample, MFCreateMemoryBuffer, MFCreateSample,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;

/// Sentinel fuer `Config.monitor`: Hauptmonitor.
pub const MONITOR_PRIMARY: i32 = -2;
/// Sentinel fuer `Config.monitor`: alle Monitore nebeneinander.
pub const MONITOR_ALL: i32 = -1;

/// Aufgeloeste Aufnahmequelle (Groesse der Komposition und kurzer Text).
#[derive(Debug, Clone)]
pub struct CaptureLayout {
    #[allow(dead_code)]
    pub monitor_count: usize,
    pub source_width: u32,
    pub source_height: u32,
    #[allow(dead_code)]
    pub label: String,
}

/// Einmalige Screenshot-Anforderung an den Capture-Thread. Kein Dauerpfad:
/// solange nichts angefordert ist, kostet es nur einen Atomic-Load pro Frame.
pub struct ShotControl {
    pending: AtomicBool,
    target: Mutex<Option<PathBuf>>,
}

impl ShotControl {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            pending: AtomicBool::new(false),
            target: Mutex::new(None),
        })
    }

    /// Zielpfad setzen und den Capture-Thread bitten, den naechsten Frame zu schreiben.
    pub fn request(&self, path: PathBuf) {
        if let Ok(mut t) = self.target.lock() {
            *t = Some(path);
            self.pending.store(true, Ordering::Release);
        }
    }

    fn take_request(&self) -> Option<PathBuf> {
        if !self.pending.swap(false, Ordering::AcqRel) {
            return None;
        }
        self.target.lock().ok().and_then(|mut t| t.take())
    }
}

/// Ein angeschlossener Monitor (fuer die Auswahl in der UI).
#[derive(Debug, Clone)]
pub struct MonitorInfo {
    pub device: String,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}

/// Startet den Capture-Thread. Frames gehen an `tx` (begrenzt, damit der
/// Speicher nicht unbegrenzt waechst).
pub fn spawn_capture_worker(
    config: Config,
    tx: SyncSender<RawVideoFrame>,
    events: Sender<EngineEvent>,
    stop: Arc<AtomicBool>,
    generation: u32,
    shot: Arc<ShotControl>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("saintclip-capture".into())
        .spawn(move || {
            // Jeder Thread braucht eine eigene COM-Initialisierung (MTA).
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                );
            }
            if let Err(e) = capture_main(config, tx, &events, &stop, generation, shot) {
                log::error(&format!("Capture-Fehler: {e:#}"));
                let _ = events.send(EngineEvent::CaptureError {
                    generation,
                    message: format!("{e:#}"),
                });
            }
            log::info("Capture-Thread beendet.");
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        })
        .expect("Capture-Thread konnte nicht gestartet werden")
}

fn even(v: u32) -> u32 {
    (v & !1).max(2)
}

/// Loest `config.monitor` in die Aufnahmegroesse auf. Fuer "alle Monitore"
/// wird die Hoehe des Hauptmonitors genommen; jeder Monitor wird auf diese
/// Hoehe skaliert und linksbuendig nebeneinander gelegt (Breiten summieren).
pub fn capture_layout(config: &Config) -> Result<CaptureLayout> {
    let list = enumerate_monitors();
    if list.is_empty() {
        bail!("Kein Monitor fuer die Aufnahme gefunden");
    }
    let primary_idx = list.iter().position(|m| m.primary).unwrap_or(0);
    if config.monitor == MONITOR_ALL {
        let primary_h = even(list[primary_idx].height);
        let mut total_w: u64 = 0;
        for m in &list {
            let w = scaled_width(even(m.width), even(m.height), primary_h);
            total_w += w as u64;
        }
        let w = even(total_w.min(u32::MAX as u64) as u32);
        Ok(CaptureLayout {
            monitor_count: list.len(),
            source_width: w,
            source_height: primary_h,
            label: format!("Alle Monitore ({}) · {}x{}", list.len(), w, primary_h),
        })
    } else {
        let idx = single_index(config.monitor, &list);
        let w = even(list[idx].width);
        let h = even(list[idx].height);
        Ok(CaptureLayout {
            monitor_count: 1,
            source_width: w,
            source_height: h,
            label: format!("Monitor {} · {}x{}", idx + 1, w, h),
        })
    }
}

/// Breite eines Monitors, wenn er auf die Zielhoehe skaliert wird (gerade).
fn scaled_width(w: u32, h: u32, target_h: u32) -> u32 {
    let w = even(w);
    let h = even(h);
    let scaled = ((w as u64 * target_h as u64 + (h as u64) / 2) / h as u64) as u32;
    even(scaled)
}

fn single_index(monitor: i32, list: &[MonitorInfo]) -> usize {
    if monitor >= 0 {
        (monitor as usize).min(list.len().saturating_sub(1))
    } else {
        list.iter().position(|m| m.primary).unwrap_or(0)
    }
}

fn capture_main(
    config: Config,
    tx: SyncSender<RawVideoFrame>,
    events: &Sender<EngineEvent>,
    stop: &AtomicBool,
    generation: u32,
    shot: Arc<ShotControl>,
) -> Result<()> {
    let mut capturer = Capturer::new(config.capture_cursor, config.monitor)?;
    let target = config.target_dimensions(capturer.source_width, capturer.source_height);
    capturer.configure_output(target.width, target.height)?;
    let out_w = target.width;
    let out_h = target.height;
    log::info(&format!(
        "Capture gestartet: {} -> NV12 {}x{} @ max. {} fps, Mauszeiger {}",
        capturer.label,
        out_w,
        out_h,
        config.fps,
        if config.capture_cursor { "an" } else { "aus" }
    ));
    let _ = events.send(EngineEvent::CaptureStarted {
        generation,
        source_width: capturer.source_width,
        source_height: capturer.source_height,
        width: out_w,
        height: out_h,
    });

    let fps = config.fps.max(1) as i64;
    let frame_dur = 10_000_000 / fps;
    let start = qpc_now_100ns();
    // Sollzeit fuer den naechsten Frame: feste Schritte ab QPC-Start, damit die
    // Bildrate nicht weglaeuft. WGC liefert nur Frames bei Bildaenderung; bei
    // statischem Desktop wird der letzte Frame mit neuem QPC-Zeitstempel wiederholt,
    // damit ein Clip immer die letzten N Sekunden deckt.
    let mut next_due = start + frame_dur;
    let mut last_pts: Option<i64> = None;
    // Letzter Frame-Puffer fuer Wiederholung bei statischem Desktop: derselbe
    // Puffer wird in neuen MF-Samples mit neuem QPC-Zeitstempel wiederverwendet.
    let mut last_buffer: Option<IMFMediaBuffer> = None;
    let mut sent = 0u64;
    let mut fresh_count = 0u64;
    let mut repeat_count = 0u64;
    let mut dropped_full = 0u64;
    let mut black_frames = 0u64;
    let mut black_since: Option<i64> = None;
    let mut black_logged = false;
    let mut next_stats = start + 50_000_000;

    while !stop.load(Ordering::Relaxed) {
        let now = qpc_now_100ns();
        if now < next_due {
            // In kurzen Scheiben warten (max. halbe Framedauer), damit Stop und
            // WGC-Frames zeitnah ankommen.
            let wait_100ns = (next_due - now).min(frame_dur / 2).max(1);
            thread::sleep(Duration::from_micros(((wait_100ns / 10).max(100)) as u64));
            continue;
        }

        // Faellig: neuesten WGC-Frame holen (nur einmal auslesen), sonst letzten wiederholen.
        let fresh = capturer.take_latest_frame()?;
        let (sample, is_fresh, is_black) = match fresh {
            Some((sample, buffer, fresh_flag, black)) => {
                last_buffer = Some(buffer);
                (sample, fresh_flag, black)
            }
            None => match &last_buffer {
                Some(buffer) => {
                    let sample = unsafe {
                        let s = MFCreateSample()?;
                        s.AddBuffer(buffer)?;
                        s
                    };
                    (sample, false, false)
                }
                None => {
                    next_due = qpc_now_100ns() + frame_dur / 4;
                    continue;
                }
            },
        };

        // Einheitliche QPC-Zeitbasis fuer echte und wiederholte Frames sowie Audio.
        // Zeitstempel und Dauer kommen aus der echten Uhr, nicht aus einem Zaehler.
        let pts = qpc_now_100ns();
        let duration = last_pts
            .map(|lp| (pts - lp).clamp(frame_dur / 2, frame_dur * 2))
            .unwrap_or(frame_dur);

        // Schwarze/leere Frames klar protokollieren (z. B. exklusiver Fullscreen).
        if is_fresh {
            if is_black {
                black_frames += 1;
                let since = *black_since.get_or_insert(pts);
                let secs = (pts - since) as f64 / 10_000_000.0;
                if !black_logged && secs >= 2.0 {
                    black_logged = true;
                    log::warn(&format!(
                        "Capture: WARNUNG Frames sind schwarz/leer seit {:.1} s ({}; Szene im exklusiven Fullscreen?)",
                        secs, capturer.label
                    ));
                }
            } else if let Some(since) = black_since.take() {
                let secs = (pts - since) as f64 / 10_000_000.0;
                log::info(&format!(
                    "Capture: wieder Bildinhalt nach {:.1} s schwarzen Frames ({}).",
                    secs, capturer.label
                ));
                black_logged = false;
            }
        }

        // Screenshot nur auf Anforderung: den zuletzt aufgebauten NV12-Frame
        // einmal aus dem Puffer lesen und als PNG schreiben.
        if let Some(path) = shot.take_request() {
            let saved = match &last_buffer {
                Some(buffer) => save_shot(buffer, out_w, out_h, &path),
                None => Err(anyhow!("noch kein Frame vorhanden")),
            };
            match saved {
                Ok(()) => {
                    log::info(&format!("Screenshot gespeichert: {}", path.display()));
                    let _ = events.send(EngineEvent::ScreenshotSaved { path });
                }
                Err(e) => {
                    log::error(&format!("Screenshot fehlgeschlagen: {e:#}"));
                    let _ = events.send(EngineEvent::ScreenshotFailed {
                        message: format!("{e:#}"),
                    });
                }
            }
        }

        match tx.try_send(RawVideoFrame {
            pts,
            duration,
            sample: VideoSample(sample),
        }) {
            Ok(()) => {
                last_pts = Some(pts);
                sent += 1;
                if is_fresh {
                    fresh_count += 1;
                } else {
                    repeat_count += 1;
                }
            }
            Err(TrySendError::Full(_)) => dropped_full += 1,
            Err(TrySendError::Disconnected(_)) => break,
        }

        // Naechsten Solltermin setzen; verpasste Slots ueberspringen statt nachholen.
        next_due += frame_dur;
        let now2 = qpc_now_100ns();
        if next_due <= now2 {
            next_due = now2 + frame_dur;
        }
        if now2 >= next_stats && sent > 0 {
            next_stats = now2 + 50_000_000;
            let elapsed = (now2 - start).max(1) as f64;
            log::info(&format!(
                "Capture: {:.1} fps gesendet ({} frisch, {} wiederholt, {} schwarz, {} verworfen wegen vollem Puffer)",
                sent as f64 * 10_000_000.0 / elapsed,
                fresh_count,
                repeat_count,
                black_frames,
                dropped_full
            ));
        }
    }
    capturer.close();
    log::info(&format!(
        "Capture beendet: {} Frames gesendet ({} frisch, {} wiederholt, {} schwarz, {} verworfen).",
        sent, fresh_count, repeat_count, black_frames, dropped_full
    ));
    Ok(())
}

/// QPC-Zeit in 100-ns-Einheiten (gleiche Basis fuer Video- und Audio-Zeitstempel).
fn qpc_now_100ns() -> i64 {
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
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

/// Ein Monitor mit eigenem WGC-Framepool und Session.
struct FrameSource {
    hmon: HMONITOR,
    device_name: String,
    item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    _token: EventRegistrationToken,
    _wake_rx: Receiver<()>,
    /// Neuester WGC-Frame; bleibt offen, damit seine Textur bei statischem
    /// Desktop fuer weitere Frames wiederverwendet werden kann.
    held: Option<Direct3D11CaptureFrame>,
    /// Groesse, mit der Pool und Session angelegt wurden (Geraetepixel).
    pool_w: i32,
    pool_h: i32,
    /// Logische Breite in der Komposition (Hoehe ist die des Hauptmonitors).
    logical_w: u32,
    logical_x: u32,
}

impl FrameSource {
    #[allow(clippy::too_many_arguments)]
    fn create(
        interop: &IGraphicsCaptureItemInterop,
        hmon: HMONITOR,
        device_name: &str,
        winrt_device: &IDirect3DDevice,
        include_cursor: bool,
    ) -> Result<Self> {
        unsafe {
            let item: GraphicsCaptureItem = interop
                .CreateForMonitor(hmon)
                .with_context(|| format!("Monitor {device_name} konnte nicht fuer die Aufnahme geoeffnet werden"))?;
            let size = item.Size()?;
            let pw = size.Width.max(2);
            let ph = size.Height.max(2);
            let (wake_tx, wake_rx) = std::sync::mpsc::channel::<()>();
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                winrt_device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                3,
                SizeInt32 {
                    Width: pw,
                    Height: ph,
                },
            )
            .context("WGC-Framepool konnte nicht erstellt werden")?;
            let handler =
                TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |_, _| {
                    let _ = wake_tx.send(());
                    Ok(())
                });
            let token = pool.FrameArrived(&handler)?;
            let session = pool.CreateCaptureSession(&item)?;
            // Gelber Rahmen (Windows 11) und optional der Mauszeiger.
            let _ = session.SetIsBorderRequired(false);
            let _ = session.SetIsCursorCaptureEnabled(include_cursor);
            session.StartCapture()?;
            Ok(Self {
                hmon,
                device_name: device_name.to_string(),
                item,
                pool,
                session,
                _token: token,
                _wake_rx: wake_rx,
                held: None,
                pool_w: pw,
                pool_h: ph,
                logical_w: 0,
                logical_x: 0,
            })
        }
    }

    fn shutdown(&mut self) {
        if let Some(f) = self.held.take() {
            let _ = f.Close();
        }
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }

    /// Holt den neuesten Frame. `Ok(true)` wenn ein neuer Frame gehalten wird,
    /// `Ok(false)` wenn nur der alte Frame weiterverwendet wird.
    fn refresh(&mut self) -> Result<bool> {
        // Seitengroesse geaendert (Aufloesung/Fullscreen-Wechsel)? Dann neu aufbauen.
        let cur = self.item.Size()?;
        if cur.Width.max(2) != self.pool_w || cur.Height.max(2) != self.pool_h {
            return Ok(false);
        }
        let mut newest: Option<Direct3D11CaptureFrame> = None;
        while let Ok(f) = self.pool.TryGetNextFrame() {
            let content = f.ContentSize().unwrap_or(SizeInt32 {
                Width: self.pool_w,
                Height: self.pool_h,
            });
            if content.Width.max(2) != self.pool_w || content.Height.max(2) != self.pool_h {
                // Groesse hat sich mitten im Frame geaendert: verwerfen.
                let _ = f.Close();
                return Ok(false);
            }
            if let Some(old) = newest.take() {
                let _ = old.Close();
            }
            newest = Some(f);
        }
        if let Some(f) = newest {
            if let Some(old) = self.held.take() {
                let _ = old.Close();
            }
            self.held = Some(f);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn texture_of_held(&self) -> Result<ID3D11Texture2D> {
        let frame = self
            .held
            .as_ref()
            .ok_or_else(|| anyhow!("kein WGC-Frame vorhanden"))?;
        unsafe {
            let surface = frame.Surface()?;
            let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
            let tex: ID3D11Texture2D = access.GetInterface()?;
            Ok(tex)
        }
    }
}

/// WGC + D3D11-Zustand des Capture-Threads.
struct Capturer {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    processor: ID3D11VideoProcessor,
    processor_enum: ID3D11VideoProcessorEnumerator,
    nv12_texture: ID3D11Texture2D,
    out_view: Option<ID3D11VideoProcessorOutputView>,
    staging: ID3D11Texture2D,
    width: u32,
    height: u32,
    source_width: u32,
    source_height: u32,
    composite_w: u32,
    composite_h: u32,
    all_monitors: bool,
    sources: Vec<FrameSource>,
    interop: IGraphicsCaptureItemInterop,
    winrt_device: IDirect3DDevice,
    include_cursor: bool,
    label: String,
}

impl Capturer {
    fn new(include_cursor: bool, monitor: i32) -> Result<Self> {
        unsafe { Self::new_inner(include_cursor, monitor) }.map_err(|e| anyhow!("{e:#}"))
    }

    unsafe fn create_d3d_device() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
        let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
        let attempts: [(D3D_DRIVER_TYPE, D3D11_CREATE_DEVICE_FLAG, &str); 2] = [
            (
                D3D_DRIVER_TYPE_HARDWARE,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                "Hardware",
            ),
            (
                D3D_DRIVER_TYPE_WARP,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                "WARP",
            ),
        ];
        let mut last_err = None;
        for (driver, flags, name) in attempts {
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            let mut level = D3D_FEATURE_LEVEL_11_0;
            let res = D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                flags,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut level),
                Some(&mut context),
            );
            match res {
                Ok(()) => {
                    let device = device.ok_or_else(|| anyhow!("D3D11Device fehlt"))?;
                    let context = context.ok_or_else(|| anyhow!("D3D11DeviceContext fehlt"))?;
                    log::info(&format!("D3D11-Geraet erstellt: {name}"));
                    return Ok((device, context));
                }
                Err(e) => {
                    last_err = Some(anyhow!("D3D11 ({name}) fehlgeschlagen: {e}"));
                }
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow!("D3D11-Geraet konnte nicht erstellt werden")))
    }

    unsafe fn new_inner(include_cursor: bool, monitor: i32) -> Result<Self> {
        let (device, context) = Self::create_d3d_device()?;

        let dxgi_device: IDXGIDevice = device.cast()?;
        let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device)?;
        let winrt_device: IDirect3DDevice = inspectable.cast()?;

        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .context("Windows Graphics Capture nicht verfuegbar (Windows 10 1903+ noetig)")?;
        let monitors = monitors_with_handles();
        if monitors.is_empty() {
            return Err(anyhow!("Kein Monitor fuer die Aufnahme gefunden"));
        }
        let primary_idx = monitors.iter().position(|(_, m)| m.primary).unwrap_or(0);
        let all_monitors = monitor == MONITOR_ALL;

        // Auswahl: alle Monitore oder genau einer (Standard: Hauptmonitor).
        let chosen: Vec<usize> = if all_monitors {
            (0..monitors.len()).collect()
        } else {
            vec![single_index(monitor, &monitors.iter().map(|(_, m)| m.clone()).collect::<Vec<_>>())]
        };

        let composite_h = if all_monitors {
            even(monitors[primary_idx].1.height)
        } else {
            even(monitors[chosen[0]].1.height)
        };
        let mut sources = Vec::with_capacity(chosen.len());
        let mut logical_x: u32 = 0;
        for &idx in &chosen {
            let (hmon, info) = &monitors[idx];
            let mut src = FrameSource::create(&interop, *hmon, &info.device, &winrt_device, include_cursor)
                .with_context(|| format!("Monitor {} konnte nicht gestartet werden", idx + 1))?;
            if all_monitors {
                src.logical_x = logical_x;
                src.logical_w = scaled_width(
                    even(src.pool_w as u32),
                    even(src.pool_h as u32),
                    composite_h,
                );
                logical_x = logical_x.saturating_add(src.logical_w);
            } else {
                src.logical_x = 0;
                src.logical_w = even(src.pool_w as u32);
            }
            sources.push(src);
        }
        let composite_w = if all_monitors {
            even(logical_x)
        } else {
            even(sources[0].pool_w as u32)
        };
        let label = if all_monitors {
            format!("Alle Monitore ({})", sources.len())
        } else {
            format!("Monitor {}", chosen[0] + 1)
        };
        log::info(&format!(
            "WGC-Quelle: {} — {} Stream(s), Komposition {}x{}",
            label,
            sources.len(),
            composite_w,
            composite_h
        ));

        let video_device: ID3D11VideoDevice = device.cast()?;
        let video_context: ID3D11VideoContext = context.cast()?;

        // Platzhalter; die eigentlichen Texturen haengen von der Zielgroesse ab
        // und werden in configure_output() erzeugt.
        let dummy = D3D11_TEXTURE2D_DESC {
            Width: 2,
            Height: 2,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: 0,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut nv12_texture: Option<ID3D11Texture2D> = None;
        device.CreateTexture2D(&dummy, None, Some(&mut nv12_texture))?;
        let mut staging_opt: Option<ID3D11Texture2D> = None;
        let mut staging_desc = dummy;
        staging_desc.Usage = D3D11_USAGE_STAGING;
        staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        device.CreateTexture2D(&staging_desc, None, Some(&mut staging_opt))?;

        let max_w = sources.iter().map(|s| s.pool_w as u32).max().unwrap_or(2).max(2);
        let max_h = sources.iter().map(|s| s.pool_h as u32).max().unwrap_or(2).max(2);
        // Videoprozessor mit Rohgroesse anlegen; configure_output setzt ihn neu.
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL { Numerator: 30, Denominator: 1 },
            InputWidth: max_w,
            InputHeight: max_h,
            OutputFrameRate: DXGI_RATIONAL { Numerator: 30, Denominator: 1 },
            OutputWidth: composite_w,
            OutputHeight: composite_h,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        let processor_enum = video_device.CreateVideoProcessorEnumerator(&content)?;
        let processor = video_device.CreateVideoProcessor(&processor_enum, 0)?;

        Ok(Self {
            device,
            context,
            video_device,
            video_context,
            processor,
            processor_enum,
            nv12_texture: nv12_texture.ok_or_else(|| anyhow!("NV12-Textur fehlt"))?,
            out_view: None,
            staging: staging_opt.ok_or_else(|| anyhow!("Staging-Textur fehlt"))?,
            width: composite_w,
            height: composite_h,
            source_width: composite_w,
            source_height: composite_h,
            composite_w,
            composite_h,
            all_monitors,
            sources,
            interop,
            winrt_device,
            include_cursor,
            label,
        })
    }

    /// Zielrechtecke (in Ausgabepixeln) und Quellrechtecke (in Quellpixeln)
    /// fuer alle Streams aus der aktuellen Komposition berechnen.
    fn stream_rects(&self, out_w: u32, out_h: u32) -> Vec<(RECT, RECT)> {
        self.sources
            .iter()
            .map(|src| {
                let sw = src.pool_w.max(2);
                let sh = src.pool_h.max(2);
                let src_rect = RECT {
                    left: 0,
                    top: 0,
                    right: sw,
                    bottom: sh,
                };
                let dst = if self.all_monitors {
                    let sx = |x: u32| -> i32 {
                        ((x as u64 * out_w as u64 + (self.composite_w as u64) / 2)
                            / self.composite_w.max(1) as u64) as i32
                    };
                    let left = sx(src.logical_x);
                    let right = sx(src.logical_x + src.logical_w).max(left + 2);
                    RECT {
                        left,
                        top: 0,
                        right,
                        bottom: out_h as i32,
                    }
                } else {
                    RECT {
                        left: 0,
                        top: 0,
                        right: out_w as i32,
                        bottom: out_h as i32,
                    }
                };
                (src_rect, dst)
            })
            .collect()
    }

    /// Legt Videoprozessor und NV12-Texturen auf die Zielgroesse aus.
    fn configure_output(&mut self, width: u32, height: u32) -> Result<()> {
        let width = width & !1;
        let height = height & !1;
        if width < 2 || height < 2 {
            bail!("Zielaufloesung ungueltig: {width}x{height}");
        }
        unsafe {
            let max_w = self.sources.iter().map(|s| s.pool_w as u32).max().unwrap_or(2).max(2);
            let max_h = self.sources.iter().map(|s| s.pool_h as u32).max().unwrap_or(2).max(2);
            let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL { Numerator: 30, Denominator: 1 },
                InputWidth: max_w,
                InputHeight: max_h,
                OutputFrameRate: DXGI_RATIONAL { Numerator: 30, Denominator: 1 },
                OutputWidth: width,
                OutputHeight: height,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            };
            let processor_enum = self
                .video_device
                .CreateVideoProcessorEnumerator(&content)
                .context("Videoprozessor-Enumerator (Skalierung) fehlgeschlagen")?;
            let processor = self
                .video_device
                .CreateVideoProcessor(&processor_enum, 0)
                .context("Videoprozessor (Skalierung) fehlgeschlagen")?;

            let dst_full = RECT {
                left: 0,
                top: 0,
                right: width as i32,
                bottom: height as i32,
            };
            for (i, (src_rect, dst_rect)) in self.stream_rects(width, height).iter().enumerate() {
                self.video_context
                    .VideoProcessorSetStreamFrameFormat(&processor, i as u32, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
                self.video_context
                    .VideoProcessorSetStreamSourceRect(&processor, i as u32, true, Some(src_rect));
                self.video_context
                    .VideoProcessorSetStreamDestRect(&processor, i as u32, true, Some(dst_rect));
            }
            self.video_context
                .VideoProcessorSetOutputTargetRect(&processor, true, Some(&dst_full));

            let out_desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut nv12: Option<ID3D11Texture2D> = None;
            self.device
                .CreateTexture2D(&out_desc, None, Some(&mut nv12))
                .context("NV12-Zieltextur konnte nicht erstellt werden")?;
            let mut staging: Option<ID3D11Texture2D> = None;
            let mut st_desc = out_desc;
            st_desc.Usage = D3D11_USAGE_STAGING;
            st_desc.BindFlags = 0;
            st_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            self.device
                .CreateTexture2D(&st_desc, None, Some(&mut staging))
                .context("NV12-Staging-Textur konnte nicht erstellt werden")?;

            let nv12 = nv12.ok_or_else(|| anyhow!("NV12-Textur fehlt"))?;
            // Ausgabe-View einmal erzeugen und fuer alle Frames wiederverwenden.
            let ov_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            };
            let mut out_view: Option<ID3D11VideoProcessorOutputView> = None;
            self.video_device
                .CreateVideoProcessorOutputView(&nv12, &processor_enum, &ov_desc, Some(&mut out_view))
                .context("Ausgabe-View fuer Videoprozessor fehlgeschlagen")?;
            self.nv12_texture = nv12;
            self.out_view = out_view;
            self.staging = staging.ok_or_else(|| anyhow!("Staging-Textur fehlt"))?;
            self.processor = processor;
            self.processor_enum = processor_enum;
            self.width = width;
            self.height = height;
        }
        Ok(())
    }

    /// Baut eine WGC-Quelle neu auf (z. B. nach Fullscreen-/Aufloesungswechsel)
    /// und aktualisiert Komposition und Stream-Rechtecke.
    fn rebuild_source(&mut self, idx: usize) -> Result<()> {
        let old_w = self.sources[idx].pool_w;
        let old_h = self.sources[idx].pool_h;
        let hmon = self.sources[idx].hmon;
        let name = self.sources[idx].device_name.clone();
        self.sources[idx].shutdown();
        let new_src = FrameSource::create(
            &self.interop,
            hmon,
            &name,
            &self.winrt_device,
            self.include_cursor,
        )?;
        let new_w = new_src.pool_w;
        let new_h = new_src.pool_h;
        self.sources[idx] = new_src;

        // Komposition neu berechnen (Hoehe bleibt die des Hauptmonitors; wenn
        // der Hauptmonitor selbst betroffen ist, neue Hoehe uebernehmen).
        let comp_h = if self.all_monitors {
            if self.sources[idx].logical_x == 0 && self.sources.len() > 1 {
                // Nicht zwingend der Hauptmonitor; bisherige Hoehe beibehalten,
                // ausser es ist der einzige Monitor.
                self.composite_h
            } else {
                even(new_h as u32)
            }
        } else {
            even(new_h as u32)
        };
        self.composite_h = comp_h;
        let mut x = 0u32;
        for src in self.sources.iter_mut() {
            src.logical_x = x;
            src.logical_w = if self.all_monitors {
                scaled_width(even(src.pool_w as u32), even(src.pool_h as u32), comp_h)
            } else {
                even(src.pool_w as u32)
            };
            x = x.saturating_add(src.logical_w);
        }
        self.composite_w = even(x.max(2));
        self.source_width = self.composite_w;
        self.source_height = self.composite_h;

        if self.out_view.is_some() {
            self.configure_output(self.width, self.height)?;
        }
        log::info(&format!(
            "Capture: {} neu aufgebaut (Groesse alt {}x{} -> neu {}x{}, Komposition {}x{}).",
            self.sources[idx].device_name, old_w, old_h, new_w, new_h, self.composite_w, self.composite_h
        ));
        Ok(())
    }

    /// Holt fuer alle Quellen die neuesten Frames, komponiert sie im
    /// Videoprozessor in die NV12-Textur und liest das Ergebnis einmal in den
    /// Systemspeicher. Liefert `None`, solange noch nicht alle Quellen einen
    /// Frame haben.
    fn take_latest_frame(&mut self) -> Result<Option<(IMFSample, IMFMediaBuffer, bool, bool)>> {
        let mut any_fresh = false;
        for i in 0..self.sources.len() {
            match self.sources[i].refresh() {
                Ok(fresh) => {
                    any_fresh |= fresh;
                    // Groessenwechsel des Monitors (z. B. Fullscreen-Spiel)? Neu aufbauen.
                    let needs_rebuild = {
                        let cur = self.sources[i].item.Size();
                        match cur {
                            Ok(sz) => {
                                sz.Width.max(2) != self.sources[i].pool_w
                                    || sz.Height.max(2) != self.sources[i].pool_h
                            }
                            Err(_) => true,
                        }
                    };
                    if needs_rebuild {
                        if let Err(e) = self.rebuild_source(i) {
                            log::warn(&format!(
                                "Capture: Neuaufbau von '{}' fehlgeschlagen: {e:#}",
                                self.sources[i].device_name
                            ));
                        }
                    }
                }
                Err(e) => {
                    log::warn(&format!(
                        "Capture: Frame von '{}' nicht lesbar ({e:#}); baue neu auf.",
                        self.sources[i].device_name
                    ));
                    if let Err(e2) = self.rebuild_source(i) {
                        log::warn(&format!(
                            "Capture: Neuaufbau von '{}' fehlgeschlagen: {e2:#}",
                            self.sources[i].device_name
                        ));
                    }
                }
            }
        }
        if self.sources.iter().any(|s| s.held.is_none()) {
            return Ok(None);
        }
        let render = (|| -> Result<(IMFSample, IMFMediaBuffer, bool, bool)> {
            let out_view = self
                .out_view
                .as_ref()
                .ok_or_else(|| anyhow!("Ausgabe-View fuer Videoprozessor fehlt"))?;
            unsafe {
                // Pro Quelle eine Eingabe-View auf die gehaltene WGC-Textur.
                let mut views: Vec<ID3D11VideoProcessorInputView> = Vec::with_capacity(self.sources.len());
                for src in &self.sources {
                    let tex = src.texture_of_held()?;
                    let iv_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                        FourCC: 0,
                        ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                        Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                            Texture2D: D3D11_TEX2D_VPIV {
                                MipSlice: 0,
                                ArraySlice: 0,
                            },
                        },
                    };
                    let mut in_view: Option<ID3D11VideoProcessorInputView> = None;
                    self.video_device
                        .CreateVideoProcessorInputView(&tex, &self.processor_enum, &iv_desc, Some(&mut in_view))
                        .context("Eingabe-View fuer Videoprozessor fehlgeschlagen")?;
                    views.push(in_view.ok_or_else(|| anyhow!("Eingabe-View fehlt"))?);
                }

                let mut streams: Vec<D3D11_VIDEO_PROCESSOR_STREAM> = views
                    .into_iter()
                    .map(|view| D3D11_VIDEO_PROCESSOR_STREAM {
                        Enable: BOOL(1),
                        OutputIndex: 0,
                        InputFrameOrField: 0,
                        PastFrames: 0,
                        FutureFrames: 0,
                        ppPastSurfaces: std::ptr::null_mut(),
                        pInputSurface: ManuallyDrop::new(Some(view)),
                        ppFutureSurfaces: std::ptr::null_mut(),
                        ppPastSurfacesRight: std::ptr::null_mut(),
                        pInputSurfaceRight: ManuallyDrop::new(None),
                        ppFutureSurfacesRight: std::ptr::null_mut(),
                    })
                    .collect();
                let blt = self.video_context.VideoProcessorBlt(
                    &self.processor,
                    out_view,
                    0,
                    &streams,
                );
                // COM-Referenzen aus ManuallyDrop freigeben.
                for stream in streams.iter_mut() {
                    let _ = ManuallyDrop::take(&mut stream.pInputSurface);
                    let _ = ManuallyDrop::take(&mut stream.pInputSurfaceRight);
                }
                blt.context("VideoProcessorBlt fehlgeschlagen")?;

                // NV12-Textur in die wiederverwendete Staging-Textur kopieren und
                // einmal in den RAM lesen (kein zusaetzliches Kopieren pro Frame).
                self.context.CopyResource(&self.staging, &self.nv12_texture);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .context("NV12-Staging-Textur konnte nicht gelesen werden")?;
                let w = self.width as usize;
                let h = self.height as usize;
                let len = w * h * 3 / 2;
                let row_pitch = mapped.RowPitch as usize;
                // Ziel ist direkt der Media-Foundation-Puffer im Systemspeicher:
                // ein einziger Copy aus dem gemappten Staging-Bereich, danach Unmap.
                let buffer = MFCreateMemoryBuffer(len as u32)?;
                let mut dst_ptr: *mut u8 = std::ptr::null_mut();
                let mut dst_len: u32 = 0;
                buffer.Lock(&mut dst_ptr, Some(&mut dst_len), None)?;
                if !mapped.pData.is_null() && !dst_ptr.is_null() {
                    let base = mapped.pData as *const u8;
                    if row_pitch == w {
                        std::ptr::copy_nonoverlapping(base, dst_ptr, w * h);
                        std::ptr::copy_nonoverlapping(
                            base.add(row_pitch * h),
                            dst_ptr.add(w * h),
                            w * h / 2,
                        );
                    } else {
                        for row in 0..h {
                            let src = base.add(row * row_pitch);
                            std::ptr::copy_nonoverlapping(src, dst_ptr.add(row * w), w);
                        }
                        let uv_base = base.add(row_pitch * h);
                        let uv_dst = dst_ptr.add(w * h);
                        for row in 0..(h / 2) {
                            let src = uv_base.add(row * row_pitch);
                            std::ptr::copy_nonoverlapping(src, uv_dst.add(row * w), w);
                        }
                    }
                }
                let _ = buffer.Unlock();
                self.context.Unmap(&self.staging, 0);
                buffer.SetCurrentLength(len as u32)?;

                // Billige Schwarz-Erkennung: nur die Y-Ebene, wenige Stichproben.
                let is_black = if !dst_ptr.is_null() {
                    luma_is_black(dst_ptr as *const u8, w * h)
                } else {
                    false
                };

                let sample = MFCreateSample()?;
                sample.AddBuffer(&buffer)?;
                Ok((sample, buffer, any_fresh, is_black))
            }
        })();
        Ok(Some(render?))
    }

    fn close(&mut self) {
        for src in self.sources.iter_mut() {
            src.shutdown();
        }
    }
}

/// Liest den NV12-Frame aus dem Media-Foundation-Puffer und schreibt ihn
/// einmal als PNG. Laeuft im Capture-Thread, kein eigener Thread.
fn save_shot(buffer: &IMFMediaBuffer, width: u32, height: u32, path: &std::path::Path) -> Result<()> {
    let mut data: *mut u8 = std::ptr::null_mut();
    let mut len: u32 = 0;
    unsafe { buffer.Lock(&mut data, Some(&mut len), None) }?;
    let res = (|| -> Result<()> {
        let need = (width as usize) * (height as usize) * 3 / 2;
        if data.is_null() || (len as usize) < need {
            bail!("Frame-Puffer zu klein ({} < {})", len, need);
        }
        let nv12 = unsafe { std::slice::from_raw_parts(data, need) };
        let bgra = crate::screenshot::nv12_to_bgra(width, height, nv12);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        crate::screenshot::save_png(path, width, height, &bgra)
    })();
    unsafe {
        let _ = buffer.Unlock();
    }
    res
}

/// Prueft stichprobenartig, ob die Y-Ebene (NV12) komplett schwarz ist.
/// Begrenzter Aufwand: hoechstens ~512 Bytes werden gelesen.
fn luma_is_black(y_plane: *const u8, y_len: usize) -> bool {
    if y_len == 0 {
        return false;
    }
    unsafe {
        let samples = 512usize;
        let step = (y_len / samples).max(1);
        let mut max_y: u8 = 0;
        let mut i = 0usize;
        while i < y_len {
            let v = *y_plane.add(i);
            if v > max_y {
                max_y = v;
            }
            if max_y > 20 {
                return false;
            }
            i += step;
        }
        max_y <= 20
    }
}

unsafe extern "system" fn enum_monitor_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _rc: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let list = &mut *(lparam.0 as *mut Vec<(HMONITOR, MonitorInfo)>);
    let mut mi: MONITORINFOEXW = std::mem::zeroed();
    mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if GetMonitorInfoW(hmon, &mut mi.monitorInfo as *mut _).as_bool() {
        let end = mi.szDevice.iter().position(|c| *c == 0).unwrap_or(32);
        let device = String::from_utf16_lossy(&mi.szDevice[..end]);
        let r = mi.monitorInfo.rcMonitor;
        list.push((
            hmon,
            MonitorInfo {
                device,
                width: (r.right - r.left).max(2) as u32,
                height: (r.bottom - r.top).max(2) as u32,
                primary: (mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
            },
        ));
    }
    BOOL(1)
}

fn monitors_with_handles() -> Vec<(HMONITOR, MonitorInfo)> {
    let mut list: Vec<(HMONITOR, MonitorInfo)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitor_proc),
            LPARAM(&mut list as *mut _ as isize),
        );
    }
    list
}

/// Alle Monitore in der Reihenfolge, in der Windows sie liefert.
pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    monitors_with_handles().into_iter().map(|(_, m)| m).collect()
}

/// Groesse des Monitors `index` (ungerade Kanten werden auf gerade gerundet).
/// Ein ungueltiger Index faellt auf den ersten Monitor zurueck.
pub fn monitor_size(index: i32) -> Result<(u32, u32)> {
    let mut cfg = Config::default();
    cfg.monitor = index;
    let layout = capture_layout(&cfg)?;
    Ok((layout.source_width, layout.source_height))
}
