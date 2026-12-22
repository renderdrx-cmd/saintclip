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
            None => Err(anyhow!("no frame available yet")),
        };
        match saved {
            Ok(()) => {
                // Logged once by the engine when it handles ScreenshotSaved.
                let _ = events.send(EngineEvent::ScreenshotSaved { path });
            }
            Err(e) => {
                // Logged once by the engine when it handles ScreenshotFailed.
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
    last_black: &mut bool,
) -> Option<(IMFSample, bool, bool)> {
    match fresh {
        Some((sample, buffer, fresh_flag, black)) => {
            *last_buffer = Some(buffer);
            *last_black = black;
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
                // Repeated frame keeps the black state of the frame it repeats.
                Some((sample, false, *last_black))
            }
            None => None,
        },
    }
}

/// Writes one small JPEG thumbnail from the latest NV12 frame. Called only
/// once after a clip was saved; does nothing otherwise.
pub(super) fn handle_thumb(
    shot: &ShotControl,
    last_buffer: &Option<IMFMediaBuffer>,
    out_w: u32,
    out_h: u32,
) {
    let Some(path) = shot.take_thumb_request() else {
        return;
    };
    let Some(buffer) = last_buffer else {
        return;
    };
    let mut data: *mut u8 = std::ptr::null_mut();
    let mut len: u32 = 0;
    if unsafe { buffer.Lock(&mut data, Some(&mut len), None) }.is_err() {
        return;
    }
    let res = (|| -> Result<()> {
        let need = (out_w as usize) * (out_h as usize) * 3 / 2;
        if data.is_null() || (len as usize) < need {
            bail!("frame buffer too small for a thumbnail");
        }
        let nv12 = unsafe { std::slice::from_raw_parts(data, need) };
        crate::thumbs::save_nv12_thumb(&path, out_w, out_h, nv12)
    })();
    unsafe {
        let _ = buffer.Unlock();
    }
    if let Err(e) = res {
        log::warn(&format!("Thumbnail could not be written: {e:#}"));
    }
}

/// Writes the per-second capture statistics to the log.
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
        "Capture: {:.1} fps sent ({} fresh, {} repeated, {} black, {} dropped because the buffer was full)",
        sent as f64 * 10_000_000.0 / elapsed,
        fresh,
        repeat,
        black,
        dropped
    ));
}

