//! Frame-Auswahl, Screenshot und Statistik der Capture-Schleife.

use super::prelude::*;
use super::ShotControl;

/// Screenshot nur auf Anforderung: den zuletzt aufgebauten NV12-Frame einmal
/// aus dem Puffer lesen und als PNG schreiben.
pub(super) fn handle_shot(
    shot: &ShotControl,
    events: &Sender<EngineEvent>,
    last_buffer: &Option<IMFMediaBuffer>,
    out_w: u32,
    out_h: u32,
) {
    if let Some(path) = shot.take_request() {
        let saved = match last_buffer {
            Some(buffer) => super::helpers::save_shot(buffer, out_w, out_h, &path),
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
}

/// Neuesten Frame nehmen oder bei statischem Desktop den letzten Puffer mit
/// neuem Zeitstempel wiederholen. `None`, solange noch kein Frame da ist.
pub(super) fn pick_frame(
    fresh: Option<(IMFSample, IMFMediaBuffer, bool, bool)>,
    last_buffer: &mut Option<IMFMediaBuffer>,
) -> Option<(IMFSample, bool, bool)> {
    match fresh {
        Some((sample, buffer, fresh_flag, black)) => {
            *last_buffer = Some(buffer);
            Some((sample, fresh_flag, black))
        }
        None => match last_buffer {
            Some(buffer) => {
                let sample = unsafe {
                    let s = MFCreateSample().ok()?;
                    let b: &IMFMediaBuffer = buffer;
                    s.AddBuffer(b).ok()?;
                    s
                };
                Some((sample, false, false))
            }
            None => None,
        },
    }
}

/// Sekunden-Statistik der Aufnahme ins Log schreiben.
#[allow(clippy::too_many_arguments)]
pub(super) fn log_stats(
    now: i64,
    start: i64,
    sent: u64,
    fresh: u64,
    repeat: u64,
    black: u64,
    dropped: u64,
) {
    let elapsed = (now - start).max(1) as f64;
    log::info(&format!(
        "Capture: {:.1} fps gesendet ({} frisch, {} wiederholt, {} schwarz, {} verworfen wegen vollem Puffer)",
        sent as f64 * 10_000_000.0 / elapsed,
        fresh,
        repeat,
        black,
        dropped
    ));
}

