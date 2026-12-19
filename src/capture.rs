//! Bildschirmaufnahme ueber Windows Graphics Capture (WGC) + D3D11.
//!
//! Aufgenommen wird der primaere Monitor (Desktop, Fullscreen, Borderless und
//! Fenster gleichermassen). Die WGC-Frames kommen als BGRA-Texturen. Ein
//! D3D11-Videoprozessor skaliert auf die Zielaufloesung und wandelt nach NV12;
//! danach wird das Bild in den Systemspeicher kopiert und an den Encoder
//! geschickt. Der Capture-Thread ist getrennt vom Encoder, damit ein voller
//! Encoder-Puffer die Aufnahme nicht blockiert.

use crate::config::Config;
use crate::encoder::{RawVideoFrame, VideoSample};
use crate::engine::EngineEvent;
use crate::log;
use anyhow::{anyhow, bail, Context, Result};
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use windows::core::{factory, Interface, IInspectable};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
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
use windows::Win32::Media::MediaFoundation::{IMFMediaBuffer, IMFSample, MFCreateMemoryBuffer, MFCreateSample};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;

/// Startet den Capture-Thread. Frames gehen an `tx` (begrenzt, damit der
/// Speicher nicht unbegrenzt waechst).
pub fn spawn_capture_worker(
    config: Config,
    tx: SyncSender<RawVideoFrame>,
    events: Sender<EngineEvent>,
    stop: Arc<AtomicBool>,
    generation: u32,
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
            if let Err(e) = capture_main(config, tx, &events, &stop, generation) {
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

fn capture_main(
    config: Config,
    tx: SyncSender<RawVideoFrame>,
    events: &Sender<EngineEvent>,
    stop: &AtomicBool,
    generation: u32,
) -> Result<()> {
    let mut capturer = Capturer::new(config.capture_cursor, config.monitor)?;
    let target = config.target_dimensions(capturer.source_width, capturer.source_height);
    capturer.configure_output(target.width, target.height)?;
    let out_w = target.width;
    let out_h = target.height;
    log::info(&format!(
        "Capture gestartet: Monitor {} (Index {}) {}x{} -> NV12 {}x{} @ max. {} fps, Mauszeiger {}",
        capturer.monitor_device,
        config.monitor,
        capturer.source_width,
        capturer.source_height,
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
    let mut next_stats = start + 50_000_000;

    while !stop.load(Ordering::Relaxed) {
        let now = qpc_now_100ns();
        if now < next_due {
            // In kurzen Scheiben warten (max. halbe Framedauer), damit Stop und
            // WGC-Frames zeitnah ankommen. Frueher wurde hier die Einheit
            // verwechselt (100 ns als Mikrosekunden) und die Bildrate auf ~20 fps
            // begrenzt.
            let wait_100ns = (next_due - now).min(frame_dur / 2).max(1);
            thread::sleep(Duration::from_micros(((wait_100ns / 10).max(100)) as u64));
            continue;
        }

        // Faellig: neuesten WGC-Frame holen (nur einmal auslesen), sonst letzten wiederholen.
        let fresh = capturer.take_latest_frame()?;
        let (sample, is_fresh) = match fresh {
            Some((sample, buffer)) => {
                last_buffer = Some(buffer);
                (sample, true)
            }
            None => match &last_buffer {
                Some(buffer) => {
                    let sample = unsafe {
                        let s = MFCreateSample()?;
                        s.AddBuffer(buffer)?;
                        s
                    };
                    (sample, false)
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
                "Capture: {:.1} fps gesendet ({} frisch, {} wiederholt, {} verworfen wegen vollem Puffer)",
                sent as f64 * 10_000_000.0 / elapsed,
                fresh_count,
                repeat_count,
                dropped_full
            ));
        }
    }
    capturer.close();
    log::info(&format!(
        "Capture beendet: {} Frames gesendet ({} frisch, {} wiederholt, {} verworfen).",
        sent, fresh_count, repeat_count, dropped_full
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
    pool: Direct3D11CaptureFramePool,
    session: windows::Graphics::Capture::GraphicsCaptureSession,
    _item: GraphicsCaptureItem,
    _winrt_device: IDirect3DDevice,
    _wake_rx: Receiver<()>,
    monitor_device: String,
}

impl Capturer {
    fn new(include_cursor: bool, monitor_index: u32) -> Result<Self> {
        unsafe { Self::new_inner(include_cursor, monitor_index) }.map_err(|e| anyhow!("{e:#}"))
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

    unsafe fn new_inner(include_cursor: bool, monitor_index: u32) -> Result<Self> {
        let (device, context) = Self::create_d3d_device()?;

        let dxgi_device: IDXGIDevice = device.cast()?;
        let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device)?;
        let winrt_device: IDirect3DDevice = inspectable.cast()?;

        // Aufnahmeobjekt fuer den gewaehlten Monitor (Fallback: erster Monitor).
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .context("Windows Graphics Capture nicht verfuegbar (Windows 10 1903+ noetig)")?;
        let monitors = monitors_with_handles();
        let (monitor, monitor_info) = monitors
            .get((monitor_index as usize).min(monitors.len().saturating_sub(1)))
            .context("Kein Monitor fuer die Aufnahme gefunden")?;
        let item: GraphicsCaptureItem = interop
            .CreateForMonitor(*monitor)
            .with_context(|| format!("Monitor {} konnte nicht fuer die Aufnahme geoeffnet werden", monitor_info.device))?;
        let size = item.Size()?;
        let source_width = (size.Width.max(2) as u32) & !1;
        let source_height = (size.Height.max(2) as u32) & !1;

        let (wake_tx, wake_rx) = std::sync::mpsc::channel::<()>();
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &winrt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            3,
            size,
        )
        .context("WGC-Framepool konnte nicht erstellt werden")?;
        let handler = TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |_, _| {
            let _ = wake_tx.send(());
            Ok(())
        });
        let _token = pool.FrameArrived(&handler)?;
        let session = pool.CreateCaptureSession(&item)?;
        // Gelber Rahmen (Windows 11) und optional der Mauszeiger.
        let _ = session.SetIsBorderRequired(false);
        let _ = session.SetIsCursorCaptureEnabled(include_cursor);
        session.StartCapture()?;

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

        // Videoprozessor mit 1:1-Groesse anlegen; configure_output setzt ihn neu.
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL { Numerator: 30, Denominator: 1 },
            InputWidth: source_width,
            InputHeight: source_height,
            OutputFrameRate: DXGI_RATIONAL { Numerator: 30, Denominator: 1 },
            OutputWidth: source_width,
            OutputHeight: source_height,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        let processor_enum = video_device.CreateVideoProcessorEnumerator(&content)?;
        let processor = video_device.CreateVideoProcessor(&processor_enum, 0)?;
        let full = RECT { left: 0, top: 0, right: source_width as i32, bottom: source_height as i32 };
        video_context.VideoProcessorSetStreamFrameFormat(&processor, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
        video_context.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&full));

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
            width: source_width,
            height: source_height,
            source_width,
            source_height,
            pool,
            session,
            _item: item,
            _winrt_device: winrt_device,
            _wake_rx: wake_rx,
            monitor_device: monitor_info.device.clone(),
        })
    }

    /// Legt Videoprozessor und NV12-Texturen auf die Zielgroesse aus.
    fn configure_output(&mut self, width: u32, height: u32) -> Result<()> {
        let width = width & !1;
        let height = height & !1;
        if width < 2 || height < 2 {
            bail!("Zielaufloesung ungueltig: {width}x{height}");
        }
        unsafe {
            let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL { Numerator: 30, Denominator: 1 },
                InputWidth: self.source_width,
                InputHeight: self.source_height,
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

            let src = RECT {
                left: 0,
                top: 0,
                right: self.source_width as i32,
                bottom: self.source_height as i32,
            };
            let dst = RECT {
                left: 0,
                top: 0,
                right: width as i32,
                bottom: height as i32,
            };
            self.video_context
                .VideoProcessorSetStreamFrameFormat(&processor, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            self.video_context
                .VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&src));
            self.video_context
                .VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&dst));
            self.video_context
                .VideoProcessorSetOutputTargetRect(&processor, true, Some(&dst));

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

    /// Holt den neuesten fertigen WGC-Frame. Skalierung und BGRA->NV12 laufen
    /// vollstaendig auf der GPU (Videoprozessor). Gelesen wird genau einmal in
    /// den RAM, weil der Media-Foundation-Encoder Systemspeicher-Eingang nutzt.
    fn take_latest_frame(&mut self) -> Result<Option<(IMFSample, IMFMediaBuffer)>> {
        // Alle anstehenden Pool-Frames einsammeln; nur der neueste wird gebraucht.
        // Aeltere Frames werden sofort geschlossen, damit der Pool frei bleibt.
        let mut newest: Option<windows::Graphics::Capture::Direct3D11CaptureFrame> = None;
        while let Ok(f) = self.pool.TryGetNextFrame() {
            if let Some(old) = newest.take() {
                let _ = old.Close();
            }
            newest = Some(f);
        }
        let Some(frame) = newest else {
            return Ok(None);
        };
        let content = frame.ContentSize().unwrap_or(SizeInt32 {
            Width: self.source_width as i32,
            Height: self.source_height as i32,
        });
        let fw = (content.Width.max(2) as u32) & !1;
        let fh = (content.Height.max(2) as u32) & !1;

        let result = (|| -> Result<Option<(IMFSample, IMFMediaBuffer)>> {
            if fw != self.source_width || fh != self.source_height {
                // Aufloesung des Monitors hat sich geaendert: Frame ueberspringen.
                return Ok(None);
            }
            let out_view = self
                .out_view
                .as_ref()
                .ok_or_else(|| anyhow!("Ausgabe-View fuer Videoprozessor fehlt"))?;
            unsafe {
                let surface = frame.Surface()?;
                let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
                let src_tex: ID3D11Texture2D = access.GetInterface()?;

                // Eingabe-View fuer den Videoprozessor (BGRA-Textur aus dem WGC-Pool).
                let iv_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 },
                    },
                };
                let mut in_view: Option<ID3D11VideoProcessorInputView> = None;
                self.video_device
                    .CreateVideoProcessorInputView(&src_tex, &self.processor_enum, &iv_desc, Some(&mut in_view))
                    .context("Eingabe-View fuer Videoprozessor fehlgeschlagen")?;
                let in_view = in_view.ok_or_else(|| anyhow!("Eingabe-View fehlt"))?;

                let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                    Enable: BOOL(1),
                    OutputIndex: 0,
                    InputFrameOrField: 0,
                    PastFrames: 0,
                    FutureFrames: 0,
                    ppPastSurfaces: std::ptr::null_mut(),
                    pInputSurface: ManuallyDrop::new(Some(in_view)),
                    ppFutureSurfaces: std::ptr::null_mut(),
                    ppPastSurfacesRight: std::ptr::null_mut(),
                    pInputSurfaceRight: ManuallyDrop::new(None),
                    ppFutureSurfacesRight: std::ptr::null_mut(),
                };
                let blt = self.video_context.VideoProcessorBlt(
                    &self.processor,
                    out_view,
                    0,
                    std::slice::from_ref(&stream),
                );
                // COM-Referenzen aus ManuallyDrop freigeben.
                let _ = ManuallyDrop::take(&mut stream.pInputSurface);
                let _ = ManuallyDrop::take(&mut stream.pInputSurfaceRight);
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
                // Der Encoder-Thread muss nichts mehr kopieren.
                let buffer = MFCreateMemoryBuffer(len as u32)?;
                let mut dst_ptr: *mut u8 = std::ptr::null_mut();
                let mut dst_len: u32 = 0;
                buffer.Lock(&mut dst_ptr, Some(&mut dst_len), None)?;
                if !mapped.pData.is_null() && !dst_ptr.is_null() {
                    let base = mapped.pData as *const u8;
                    if row_pitch == w {
                        // Ohne Zeilen-Padding: Y- und UV-Ebene jeweils zusammenhaengend.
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
                let sample = MFCreateSample()?;
                sample.AddBuffer(&buffer)?;
                Ok(Some((sample, buffer)))
            }
        })();

        let _ = frame.Close();
        result
    }

    fn close(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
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
pub fn monitor_size(index: u32) -> Result<(u32, u32)> {
    let list = enumerate_monitors();
    let m = list
        .get((index as usize).min(list.len().saturating_sub(1)))
        .context("Kein Monitor gefunden")?;
    Ok(((m.width & !1).max(2), (m.height & !1).max(2)))
}
