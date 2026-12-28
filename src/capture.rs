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

pub(crate) mod prelude;

mod capturer;
mod capturer_dev;
mod capturer_frame;
mod capturer_init;
mod capturer_rebuild;
mod fallback;
mod frame_helper;
mod capturer_ops;
mod helpers;
mod loop_main;
mod readback;
mod source;

use prelude::*;
use std::collections::VecDeque;
pub use helpers::{enumerate_monitors, monitor_refresh_hz, monitor_size};
pub(crate) use loop_main::capture_main;
use capturer::Capturer;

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
/// Anforderungen stehen in einer kleinen Warteschlange, damit schnelle
/// Doppel-Drücke (F10/F9) sich nicht gegenseitig das Ziel ueberschreiben.
pub struct ShotControl {
    pending: AtomicBool,
    targets: Mutex<VecDeque<PathBuf>>,
    thumb_pending: AtomicBool,
    thumb_targets: Mutex<VecDeque<PathBuf>>,
}

/// Mehr als so viele offene Anfragen werden verworfen (Speichergrenze).
const MAX_SHOT_REQUESTS: usize = 16;

impl ShotControl {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            pending: AtomicBool::new(false),
            targets: Mutex::new(VecDeque::new()),
            thumb_pending: AtomicBool::new(false),
            thumb_targets: Mutex::new(VecDeque::new()),
        })
    }

    /// Asks the capture thread to write one small JPEG thumbnail of the next
    /// frame (called once after a clip was saved).
    pub fn request_thumb(&self, path: PathBuf) {
        if let Ok(mut q) = self.thumb_targets.lock() {
            if q.len() < MAX_SHOT_REQUESTS {
                q.push_back(path);
            }
            self.thumb_pending.store(!q.is_empty(), Ordering::Release);
        }
    }

    fn take_thumb_request(&self) -> Option<PathBuf> {
        if !self.thumb_pending.load(Ordering::Acquire) {
            return None;
        }
        let mut q = self.thumb_targets.lock().ok()?;
        let path = q.pop_front();
        self.thumb_pending.store(!q.is_empty(), Ordering::Release);
        path
    }

    /// Zielpfad setzen und den Capture-Thread bitten, den naechsten Frame zu schreiben.
    pub fn request(&self, path: PathBuf) {
        if let Ok(mut q) = self.targets.lock() {
            if q.len() < MAX_SHOT_REQUESTS {
                q.push_back(path);
            }
            self.pending.store(!q.is_empty(), Ordering::Release);
        }
    }

    fn take_request(&self) -> Option<PathBuf> {
        if !self.pending.load(Ordering::Acquire) {
            return None;
        }
        let mut q = self.targets.lock().ok()?;
        let path = q.pop_front();
        self.pending.store(!q.is_empty(), Ordering::Release);
        path
    }
}

/// Ein angeschlossener Monitor (fuer die Auswahl in der UI).
#[derive(Debug, Clone)]
pub struct MonitorInfo {
    pub device: String,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
    /// Aktuelle Bildwiederholrate des Monitors in Hz (Quellenlimit fuer FPS).
    pub refresh_hz: u32,
}

/// Vom Encoder bestaetigte Zielgroesse und Bildrate fuer den Capture-Thread.
/// Engine und Capture nutzen exakt dieselben Werte, damit Datei, Encoder und
/// Statuszeile nie auseinanderlaufen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureTarget {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

/// Startet den Capture-Thread. Frames gehen an `tx` (begrenzt, damit der
/// Speicher nicht unbegrenzt waechst).
pub fn spawn_capture_worker(
    config: Config,
    target: CaptureTarget,
    tx: SyncSender<RawVideoFrame>,
    events: Sender<EngineEvent>,
    stop: Arc<AtomicBool>,
    generation: u32,
    shot: Arc<ShotControl>,
    force_render: bool,
    mem: Arc<crate::mem::MemCounters>,
    flow: Arc<crate::encoder::VideoFlow>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("saintclip-capture".into())
        .spawn(move || {
            let events_panic = events.clone();
            log::guard_worker(
                "saintclip-capture",
                |msg| {
                    let _ = events_panic.send(EngineEvent::CaptureError {
                        generation,
                        message: format!("Capture thread panicked: {msg}"),
                    });
                },
                || {
                    // Jeder Thread braucht eine eigene COM-Initialisierung (MTA).
                    unsafe {
                        let _ = windows::Win32::System::Com::CoInitializeEx(
                            None,
                            windows::Win32::System::Com::COINIT_MULTITHREADED,
                        );
                    }
                    if let Err(e) = capture_main(
                        config,
                        target,
                        tx,
                        &events,
                        &stop,
                        generation,
                        shot,
                        force_render,
                        mem,
                        flow,
                    ) {
                        log::error(&format!("Capture error: {e:#}"));
                        let _ = events.send(EngineEvent::CaptureError {
                            generation,
                            message: format!("{e:#}"),
                        });
                    }
                    log::info("Capture thread stopped.");
                    unsafe { windows::Win32::System::Com::CoUninitialize() };
                },
            );
        })
        .expect("capture thread could not be started")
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
        bail!("No monitor found for capture");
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
            label: format!("All monitors ({}) · {}x{}", list.len(), w, primary_h),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shot_requests_queue_instead_of_overwriting() {
        let shot = ShotControl::new();
        shot.request(PathBuf::from("C:/a/one.png"));
        shot.request(PathBuf::from("C:/a/two.png"));
        assert_eq!(shot.take_request(), Some(PathBuf::from("C:/a/one.png")));
        assert_eq!(shot.take_request(), Some(PathBuf::from("C:/a/two.png")));
        assert_eq!(shot.take_request(), None);
    }

    #[test]
    fn thumb_requests_queue_instead_of_overwriting() {
        let shot = ShotControl::new();
        shot.request_thumb(PathBuf::from("C:/t/one.jpg"));
        shot.request_thumb(PathBuf::from("C:/t/two.jpg"));
        assert_eq!(shot.take_thumb_request(), Some(PathBuf::from("C:/t/one.jpg")));
        assert_eq!(shot.take_thumb_request(), Some(PathBuf::from("C:/t/two.jpg")));
        assert_eq!(shot.take_thumb_request(), None);
    }
}
