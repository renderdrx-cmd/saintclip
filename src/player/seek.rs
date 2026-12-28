//! Springen, Starten, Pause und Ende der Wiedergabe.

use super::frame::read_video_frame;
use super::mf_reader::{create_video_reader, video_dimensions};
use super::prelude::*;
use super::session::{open_best, Session};
use super::wave::WaveOut;
use super::worker::Worker;
use super::PlayerFrame;

impl Worker {
    /// Index of the part that contains global timeline position `pos`.
    pub(crate) fn part_index_at(&self, pos: f64) -> usize {
        if self.paths.len() <= 1 {
            return 0;
        }
        for i in 0..self.paths.len() {
            let start = self.part_offsets[i];
            let next = self
                .part_offsets
                .get(i + 1)
                .copied()
                .unwrap_or(self.duration);
            if pos < next || i + 1 == self.paths.len() {
                let _ = start;
                return i;
            }
        }
        0
    }

    /// Opens part `idx` and installs its reader/audio into the worker. The
    /// caller sets the local position (`origin_pts`, `clock_start`).
    pub(crate) unsafe fn switch_to_part(&mut self, idx: usize, _want_play: bool) -> Result<()> {
        let path = self
            .paths
            .get(idx)
            .cloned()
            .ok_or_else(|| anyhow!("part not found"))?;
        let session = open_best(&path, self.hw_decode)?;
        let Session {
            reader,
            keep,
            vw,
            vh,
            duration,
            tracks,
            hw,
            first: _,
            ..
        } = session;
        // Drop the old wave output and its streaming audio reader first.
        self.wave = None;
        self.pcm = None;
        self.reader = reader;
        self._keep = keep;
        self.vw = vw;
        self.vh = vh;
        self.hw_decode = hw;
        self.part_index = idx;
        self.path = path;
        self.tracks = tracks;
        self.session_offset = self.part_offsets.get(idx).copied().unwrap_or(0.0);
        self.current_part_duration = duration.max(0.0);
        let track = self.active_track();
        self.load_track(track);
        let wave = if self.has_signal {
            match self.pcm.as_ref() {
                Some(p) => match WaveOut::new(p.channels, p.sample_rate) {
                    Ok(w) => Some(w),
                    Err(e) => {
                        log::warn(&format!("Player: audio not available ({e:#})."));
                        None
                    }
                },
                None => None,
            }
        } else {
            None
        };
        if let Some(p) = self.pcm.as_ref() {
            log::info(&format!(
                "Player: audio stream: {} Hz, {} ch, 16 bit",
                p.sample_rate, p.channels
            ));
        }
        self.audio_track = track;
        self.wave = wave;
        self.origin_pts = 0;
        self.finished = false;
        self.playing = false;
        self.clock_start = None;
        Ok(())
    }

    /// Moves from the current part to the next one at the same playback
    /// clock. Returns false when the session ended.
    pub(crate) fn advance_part(&mut self) -> Result<bool> {
        let next = self.part_index + 1;
        if next >= self.paths.len() {
            return Ok(false);
        }
        let was_playing = self.playing;
        unsafe {
            self.switch_to_part(next, was_playing)?;
        }
        self.pos_at_clock = self.session_offset;
        if was_playing {
            self.playing = true;
            self.clock_start = Some(Instant::now());
            if self.volume.gain() > 0.0 {
                unsafe { self.audio_start(0.0) };
            }
        }
        self.sync_shared();
        Ok(true)
    }

    /// Baut den Reader neu auf (Fallback, wenn der Source Reader nicht
    /// springen kann). Der Aufrufer liest danach bis zur Zielzeit vor.
    pub(crate) unsafe fn rebuild_reader(&mut self) -> Result<()> {
        let path = self
            .paths
            .get(self.part_index)
            .cloned()
            .unwrap_or_else(|| PathBuf::from("clip.mp4"));
        let (reader, _hw, keep) = create_video_reader(&path, self.hw_decode)?;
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
        let global = pos.clamp(0.0, self.duration.max(0.0));
        if want_play && self.duration > 0.0 && global >= self.duration - 0.01 {
            // Am Ende: von vorn beginnen.
            return self.start_at(0.0, true);
        }
        let idx = self.part_index_at(global);
        if idx != self.part_index {
            unsafe { self.switch_to_part(idx, want_play)? }
        }
        let offset = self.part_offsets.get(idx).copied().unwrap_or(0.0);
        let local = (global - offset).clamp(0.0, self.current_part_duration.max(0.0));
        let pts = (local * 10_000_000.0).round().max(0.0) as i64;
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
                        .with_context(|| format!("seeking in the video failed ({e})"))?;
                    log::warn(
                        "Player: SetCurrentPosition not available; reader rebuilt and read up to the target position.",
                    );
                }
            }
        }
        self.session_offset = offset;
        self.pos_at_clock = offset + local;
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
                    // The timeline origin of this part: the seek target maps to
                    // `pts`, so a frame with timestamp `ts` sits at `pts` on the
                    // playback clock. (Using `pts` itself as origin made
                    // `global_secs` restart at 0 after every resume/seek, so
                    // the remaining part played too fast: playback rate
                    // = remaining / (remaining - position), 2x from the middle.)
                    self.origin_pts = ts - pts;
                    log::info(&format!(
                        "Player: timeline origin at {:.2} s (seek {:.2} s, first frame ts {:.2} s)",
                        self.origin_pts as f64 / 10_000_000.0,
                        local,
                        ts as f64 / 10_000_000.0
                    ));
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

        if want_play {
            if self.volume.gain() <= 0.0 || !self.has_signal || self.wave.is_none() {
                self.audio_stop();
            } else {
                unsafe { self.audio_start(local) };
            }
            self.playing = true;
            self.clock_start = Some(Instant::now());
            self.play_wall_start = Some(Instant::now());
            self.play_wall_pos = global;
            log::info(&format!(
                "Player: playback started at {global:.2} s (clip {:.2} s, audio {})",
                self.duration,
                if self.has_audio() { "on" } else { "off" }
            ));
        } else {
            self.audio_stop();
            self.play_wall_start = None;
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
        self.play_wall_start = None;
        if let Some(w) = self.wave.as_mut() {
            unsafe { w.pause() }
        }
        log::info(&format!("Player: paused at {pos:.2} s."));
        self.sync_shared();
    }

    pub(crate) fn finish(&mut self) {
        if let Some(t0) = self.play_wall_start {
            let wall = t0.elapsed().as_secs_f64();
            let clip = (self.duration - self.play_wall_pos).max(0.0);
            log::info(&format!(
                "Player: playback ended at {:.2} s (played {clip:.2} s of clip in {wall:.2} s wall time, {:.2}x)",
                self.duration,
                if wall > 0.05 { clip / wall } else { 0.0 }
            ));
        }
        self.playing = false;
        self.finished = true;
        self.clock_start = None;
        self.play_wall_start = None;
        self.pos_at_clock = self.duration;
        self.audio_stop();
        self.sync_shared();
    }

    /// Switches the active audio track without restarting the video. When
    /// playing, the new track starts at the current playback position.
    pub(crate) fn switch_audio_track(&mut self, track: usize) {
        if self.tracks.is_empty() {
            return;
        }
        let track = track.min(self.tracks.len() - 1);
        if track == self.active_track() {
            self.audio_track = track;
            self.sync_shared();
            return;
        }
        let pos_now = self.current_pos();
        let was_playing = self.playing && !self.finished;
        self.wave = None;
        self.pcm = None;
        self.audio_track = track;
        unsafe { self.load_track(track) };
        let wave = if self.has_signal {
            match self.pcm.as_ref() {
                Some(p) => match unsafe { WaveOut::new(p.channels, p.sample_rate) } {
                    Ok(w) => Some(w),
                    Err(e) => {
                        log::warn(&format!("Player: audio not available ({e:#})."));
                        None
                    }
                },
                None => None,
            }
        } else {
            None
        };
        self.wave = wave;
        log::info(&format!(
            "Player: audio track {track} selected (signal {})",
            self.has_signal
        ));
        if was_playing && self.volume.gain() > 0.0 {
            let local = (pos_now - self.session_offset).max(0.0);
            unsafe { self.audio_start(local) };
        }
        self.sync_shared();
    }
}
