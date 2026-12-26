//! Springen, Starten, Pause und Ende der Wiedergabe.

use super::audio::PcmInfo;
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
            pcms,
            hw,
            first: _,
        } = session;
        // Drop the old wave output before replacing the PCM buffer: its
        // prepared headers point into the old buffer.
        self.wave = None;
        self.reader = reader;
        self._keep = keep;
        self.vw = vw;
        self.vh = vh;
        self.hw_decode = hw;
        self.part_index = idx;
        self.session_offset = self.part_offsets.get(idx).copied().unwrap_or(0.0);
        self.current_part_duration = duration.max(0.0);
        let track = if pcms.is_empty() {
            0
        } else {
            self.audio_track.min(pcms.len() - 1)
        };
        let has_audio = pcms.get(track).is_some_and(|p| p.has_signal);
        let wave = if has_audio {
            let p: &PcmInfo = &pcms[track];
            match WaveOut::new(p) {
                Ok(w) => Some(w),
                Err(e) => {
                    log::warn(&format!("Player: audio not available ({e:#})."));
                    None
                }
            }
        } else {
            None
        };
        self.pcms = pcms;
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
            let track = self.active_track();
            let gain = self.volume.gain();
            let bytes = self
                .pcms
                .get(track)
                .filter(|p| p.has_signal)
                .map(|p| p.bytes.as_slice());
            if let (Some(w), Some(bytes)) = (self.wave.as_mut(), bytes) {
                unsafe { w.play_from(bytes, 0.0, gain) };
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
            unsafe { self.switch_to_part(idx, want_play)? };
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

        let track = self.active_track();
        let gain = self.volume.gain();
        let bytes = self
            .pcms
            .get(track)
            .filter(|p| p.has_signal)
            .map(|p| p.bytes.as_slice());
        if let Some(w) = self.wave.as_mut() {
            unsafe {
                if want_play {
                    if let Some(pcm) = bytes {
                        w.play_from(pcm, local, gain);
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
        if let Some(w) = self.wave.as_mut() {
            unsafe { w.pause() };
        }
        self.sync_shared();
    }

    pub(crate) fn finish(&mut self) {
        self.playing = false;
        self.finished = true;
        self.clock_start = None;
        self.pos_at_clock = self.duration;
        if let Some(w) = self.wave.as_mut() {
            unsafe { w.stop() };
        }
        self.sync_shared();
    }

    /// Switches the active audio track without restarting the video. When
    /// playing, the new track starts at the current playback position.
    pub(crate) fn switch_audio_track(&mut self, track: usize) {
        if self.pcms.is_empty() {
            return;
        }
        let track = track.min(self.pcms.len() - 1);
        if track == self.active_track() && self.wave.is_some() == self.pcms[track].has_signal {
            self.audio_track = track;
            self.sync_shared();
            return;
        }
        let pos_now = self.current_pos();
        let was_playing = self.playing && !self.finished;
        self.wave = None;
        self.audio_track = track;
        let wave = if self.pcms[track].has_signal {
            match unsafe { WaveOut::new(&self.pcms[track]) } {
                Ok(w) => Some(w),
                Err(e) => {
                    log::warn(&format!("Player: audio not available ({e:#})."));
                    None
                }
            }
        } else {
            None
        };
        self.wave = wave;
        if was_playing {
            let local = (pos_now - self.session_offset).max(0.0);
            let gain = self.volume.gain();
            let bytes = self.pcms.get(track).filter(|p| p.has_signal).map(|p| p.bytes.as_slice());
            if let (Some(w), Some(bytes)) = (self.wave.as_mut(), bytes) {
                unsafe { w.play_from(bytes, local, gain) };
            }
        }
        self.sync_shared();
    }
}
