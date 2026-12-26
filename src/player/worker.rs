//! Worker-Zustand und Basis-Helfer des Player-Threads.

use super::audio::PcmInfo;
use super::mf_reader::ReaderKeep;
use super::prelude::*;
use super::types::Shared;
use super::volume::VolumeState;
use super::WM_PLAYER_FRAME;
use super::wave::WaveOut;
use super::PlayerFrame;

pub(crate) enum Flow {
    Continue,
    Quit,
    /// Wiedergabe wurde neu gestartet/gesucht: aktuellen Lesevorgang verwerfen.
    Restart,
}

pub(crate) struct Worker {
    /// All parts of the current clip/session in playback order.
    pub(crate) paths: Vec<PathBuf>,
    /// Index of the currently open part.
    pub(crate) part_index: usize,
    /// Global start time of every part on the session timeline.
    pub(crate) part_offsets: Vec<f64>,
    /// Global timeline offset of the current part.
    pub(crate) session_offset: f64,
    /// Length of the current part in seconds.
    pub(crate) current_part_duration: f64,
    pub(crate) reader: IMFSourceReader,
    pub(crate) _keep: ReaderKeep,
    pub(crate) vw: u32,
    pub(crate) vh: u32,
    pub(crate) notify: HWND,
    pub(crate) shared: Arc<Mutex<Shared>>,
    /// All decoded audio tracks in file order (0 = game sound, 1 = mic).
    pub(crate) pcms: Vec<PcmInfo>,
    /// Active audio track index.
    pub(crate) audio_track: usize,
    pub(crate) wave: Option<WaveOut>,
    /// Total duration of all parts in seconds.
    pub(crate) duration: f64,
    pub(crate) playing: bool,
    /// Playback level and mute state (applies live to the running output).
    pub(crate) volume: VolumeState,
    pub(crate) finished: bool,
    pub(crate) pos_at_clock: f64,
    pub(crate) clock_start: Option<Instant>,
    pub(crate) origin_pts: i64,
    pub(crate) hw_decode: bool,
}

impl Worker {
    pub(crate) fn current_pos(&self) -> f64 {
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

    /// Active track index, clamped to the available tracks.
    pub(crate) fn active_track(&self) -> usize {
        if self.pcms.is_empty() {
            0
        } else {
            self.audio_track.min(self.pcms.len() - 1)
        }
    }

    /// True when the active track has audible signal and a wave output.
    pub(crate) fn has_audio(&self) -> bool {
        self.pcms
            .get(self.active_track())
            .is_some_and(|p| p.has_signal)
            && self.wave.is_some()
    }

    pub(crate) fn sync_shared(&self) {
        let has_audio = self.has_audio();
        let tracks = self.pcms.len().min(u8::MAX as usize) as u8;
        let track = self.active_track().min(u8::MAX as usize) as u8;
        if let Ok(mut s) = self.shared.lock() {
            s.duration = self.duration;
            s.pos_at_clock = self.pos_at_clock;
            s.clock_start = self.clock_start;
            s.playing = self.playing;
            s.volume = self.volume;
            s.finished = self.finished;
            s.hw_decode = self.hw_decode;
            s.has_audio = has_audio;
            s.audio_tracks = tracks;
            s.audio_track = track;
            s.error = None;
        }
    }

    /// Queues the next audio chunks with the current gain while playing.
    /// Cheap when nothing is due (only checks the time and header flags).
    pub(crate) fn pump_audio(&mut self) {
        if !self.playing || self.finished {
            return;
        }
        let track = self.active_track();
        let gain = self.volume.gain();
        let Some(w) = self.wave.as_mut() else {
            return;
        };
        let Some(pcm) = self.pcms.get(track).filter(|p| p.has_signal) else {
            return;
        };
        unsafe {
            w.pump(&pcm.bytes, gain);
        }
    }

    pub(crate) fn set_error(&self, msg: String) {
        log::error(&format!("Player: {msg}"));
        if let Ok(mut s) = self.shared.lock() {
            s.error = Some(msg);
            s.playing = false;
            s.clock_start = None;
        }
    }

    pub(crate) fn publish(&self, mut frame: PlayerFrame) {
        if let Ok(mut s) = self.shared.lock() {
            frame.seq = s.next_seq;
            s.next_seq = s.next_seq.wrapping_add(1);
            s.frame = Some(frame);
        }
        unsafe {
            let _ = PostMessageW(self.notify, WM_PLAYER_FRAME, WPARAM(0), LPARAM(0));
        }
    }
}
