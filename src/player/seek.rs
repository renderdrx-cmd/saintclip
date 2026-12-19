//! Springen, Starten, Pause und Ende der Wiedergabe.

use super::frame::read_video_frame;
use super::mf_reader::{create_video_reader, video_dimensions};
use super::prelude::*;
use super::worker::Worker;
use super::PlayerFrame;

impl Worker {
    /// Baut den Reader neu auf (Fallback, wenn der Source Reader nicht
    /// springen kann). Der Aufrufer liest danach bis zur Zielzeit vor.
    pub(crate) unsafe fn rebuild_reader(&mut self) -> Result<()> {
        let (reader, _hw, keep) = create_video_reader(&self.path, self.hw_decode)?;
        let (vw, vh) = video_dimensions(&reader)?;
        self.reader = reader;
        self._keep = keep;
        self.vw = vw;
        self.vh = vh;
        Ok(())
    }

    /// Startet Wiedergabe an `pos` (seek + flush + Audiospur ab Position).
    /// Bei `want_play == false` wird nur das Bild an dieser Stelle gezeigt.
    pub(crate) fn start_at(&mut self, pos: f64, want_play: bool) -> Result<()> {
        let pos = pos.clamp(0.0, self.duration.max(0.0));
        if want_play && self.duration > 0.0 && pos >= self.duration - 0.01 {
            // Am Ende: von vorn beginnen.
            return self.start_at(0.0, true);
        }
        let pts = (pos * 10_000_000.0).round().max(0.0) as i64;
        // SetCurrentPosition verlangt VT_I8 (i64) in 100-ns-Einheiten.
        unsafe {
            let pv = PROPVARIANT::from(pts);
            match self.reader.SetCurrentPosition(&GUID::from_u128(0), &pv) {
                Ok(()) => {
                    let _ = self.reader.Flush(MF_SOURCE_READER_ALL_STREAMS.0 as u32);
                }
                Err(e) => {
                    // Fallback: Reader neu aufbauen und bis zur Zielzeit lesen.
                    self.rebuild_reader()
                        .with_context(|| format!("Springen im Video fehlgeschlagen ({e})"))?;
                    log::warn(
                        "Player: SetCurrentPosition nicht verfuegbar; Reader neu aufgebaut und bis zur Zielzeit gelesen.",
                    );
                }
            }
        }
        self.pos_at_clock = pos;
        self.origin_pts = pts;
        self.finished = false;
        self.playing = false;
        self.clock_start = None;

        // Erstes Bild an der Zielstelle holen und anzeigen (auch bei Pause).
        // Beim Neuaufbau werden die Frames davor uebersprungen.
        let slot = (10_000_000 / 60).max(1); // etwa ein Frame Toleranz
        for _ in 0..100_000 {
            match unsafe { read_video_frame(&self.reader, self.vw, self.vh) }? {
                Some((ts, bgra)) => {
                    if ts + slot < pts {
                        continue; // liegt noch vor der Zielstelle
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
                if want_play && !self.muted {
                    if let Some(pcm) = &self.pcm {
                        w.play_from(&pcm.bytes, pos);
                    }
                } else {
                    w.stop();
                }
            }
        }
        if want_play {
            self.playing = true;
            self.clock_start = Some(Instant::now());
        }
        self.sync_shared();
        Ok(())
    }

    pub(crate) fn pause(&mut self) {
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

    pub(crate) fn finish(&mut self) {
        self.playing = false;
        self.finished = true;
        self.clock_start = None;
        self.pos_at_clock = self.duration;
        if let Some(w) = self.wave.as_ref() {
            unsafe { w.stop() };
        }
        self.sync_shared();
    }
}
