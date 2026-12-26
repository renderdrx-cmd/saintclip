//! Capture-Schleife: Takt, Frame-Versand, Schwarz-Erkennung/Fallback.

use super::fallback::{Fallback, Switch};
use super::frame_helper::{handle_shot, handle_thumb, log_stats, pick_frame};
use super::helpers::qpc_now_100ns;
use super::prelude::*;
use super::*;
use super::Capturer;

pub(crate) fn capture_main(
    config: Config,
    target: CaptureTarget,
    tx: SyncSender<RawVideoFrame>,
    events: &Sender<EngineEvent>,
    stop: &AtomicBool,
    generation: u32,
    shot: Arc<ShotControl>,
    force_render: bool,
    mem: Arc<crate::mem::MemCounters>,
    flow: Arc<crate::encoder::VideoFlow>,
) -> Result<()> {
    let mut capturer = Capturer::new(config.capture_cursor, config.monitor, mem.clone())?;
    capturer.aspect = config.aspect_ratio_pair();
    capturer.force_render = force_render;
    let out_w = (target.width & !1).max(2);
    let out_h = (target.height & !1).max(2);
    let fps = target.fps.max(1);
    capturer.configure_output(out_w, out_h)?;
    let frame_bytes = out_w as usize * out_h as usize * 3 / 2;
    crate::mem::MemCounters::set(&mem.capture_last_frame, 0);
    log::info(&format!(
        "Capture started: {} -> NV12 {}x{} @ max. {} fps, mouse cursor {}",
        capturer.label,
        out_w,
        out_h,
        fps,
        if config.capture_cursor { "on" } else { "off" }
    ));
    let _ = events.send(EngineEvent::CaptureStarted {
        generation,
        source_width: capturer.source_width,
        source_height: capturer.source_height,
        width: out_w,
        height: out_h,
        fps,
    });

    let fps = fps as i64;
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
    // Black state of the last frame, kept for repeated frames.
    let mut last_black = false;
    let mut sent = 0u64;
    let mut fresh_count = 0u64;
    let mut repeat_count = 0u64;
    let mut dropped_full = 0u64;
    let mut next_stats = start + 50_000_000;
    // Fallback bei schwarzen Frames (exklusiver Fullscreen): WGC-Fensteraufnahme
    // des Vordergrund-Spiel-Fensters. Kostet nichts, solange WGC normal liefert.
    let mut fallback = Fallback::new();

    while !stop.load(Ordering::Relaxed) {
        let now = qpc_now_100ns();
        if now < next_due {
            // In kurzen Scheiben warten (max. halbe Framedauer), damit Stop und
            // WGC-Frames zeitnah ankommen.
            let wait_100ns = (next_due - now).min(frame_dur / 2).max(1);
            thread::sleep(Duration::from_micros(((wait_100ns / 10).max(100)) as u64));
            continue;
        }

        // Rueckwechsel vom Fenster-Fallback auf Monitor-WGC testen (nur im
        // Fallback, alle 10 s). Kein Aufwand im normalen Betrieb.
        if fallback.maybe_restore(
            qpc_now_100ns(),
            &mut capturer,
            config.capture_cursor,
            config.monitor,
            out_w,
            out_h,
        ) {
            last_buffer = None;
            next_due = qpc_now_100ns() + frame_dur;
            continue;
        }

        // Faellig: neuesten WGC-Frame holen (nur einmal auslesen), sonst letzten wiederholen.
        let fresh = capturer.take_latest_frame()?;
        if fresh.is_some() {
            fallback.note_frames();
        } else if fallback.maybe_reacquire_no_frames(
            qpc_now_100ns(),
            &mut capturer,
            config.capture_cursor,
            out_w,
            out_h,
        ) {
            last_buffer = None;
            next_due = qpc_now_100ns() + frame_dur;
            continue;
        }
        let Some((sample, is_fresh, is_black)) =
            pick_frame(fresh, &mut last_buffer, &mut last_black)
        else {
            next_due = qpc_now_100ns() + frame_dur / 4;
            continue;
        };
        if is_fresh {
            crate::mem::MemCounters::set(&mem.capture_last_frame, frame_bytes);
        }

        // Einheitliche QPC-Zeitbasis fuer echte und wiederholte Frames sowie Audio.
        // Zeitstempel und Dauer kommen aus der echten Uhr, nicht aus einem Zaehler.
        let pts = qpc_now_100ns();
        let duration = last_pts
            .map(|lp| (pts - lp).clamp(frame_dur / 2, frame_dur * 2))
            .unwrap_or(frame_dur);

        // Schwarze/leere Frames protokollieren und ggf. auf die
        // WGC-Fensteraufnahme des Spiel-Fensters umschalten.
        if matches!(
            fallback.on_frame(
                is_fresh,
                is_black,
                pts,
                &mut capturer,
                config.capture_cursor,
                out_w,
                out_h,
            ),
            Switch::ToWindow
        ) {
            last_buffer = None;
        }

        handle_shot(&shot, events, &last_buffer, out_w, out_h);
        handle_thumb(&shot, &last_buffer, out_w, out_h);

        // Identity of the picture buffer: repeated frames reuse the last buffer
        // object, a fresh capture always gets a new buffer.
        let buffer_id = last_buffer
            .as_ref()
            .map(|b| b.as_raw() as usize)
            .unwrap_or(0);
        match tx.try_send(RawVideoFrame {
            pts,
            duration,
            sample: VideoSample(sample),
            black: is_black,
            buffer_id,
        }) {
            Ok(()) => {
                flow.count_sent();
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
            log_stats(
                now2,
                start,
                sent,
                fresh_count,
                repeat_count,
                fallback.black_frames(),
                dropped_full,
            );
        }
    }
    capturer.close();
    capturer.clear_mem();
    log::info(&format!(
        "Capture stopped: {} frames sent ({} fresh, {} repeated, {} black, {} dropped).",
        sent,
        fresh_count,
        repeat_count,
        fallback.black_frames(),
        dropped_full
    ));
    Ok(())
}
