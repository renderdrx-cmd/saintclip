//! Worker-Zustand und Basis-Helfer des Player-Threads.

use super::audio::PcmInfo;
use super::mf_reader::ReaderKeep;
use super::prelude::*;
use super::types::Shared;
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
    pub(crate) pcm: Option<PcmInfo>,
    pub(crate) wave: Option<WaveOut>,
    /// Total duration of all parts in seconds.
    pub(crate) duration: f64,
    pub(crate) playing: bool,
    pub(crate) muted: bool,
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

    pub(crate) fn sync_shared(&self) {
        if let Ok(mut s) = self.shared.lock() {
            s.duration = self.duration;
            s.pos_at_clock = self.pos_at_clock;
            s.clock_start = self.clock_start;
            s.playing = self.playing;
            s.muted = self.muted;
            s.finished = self.finished;
            s.hw_decode = self.hw_decode;
            s.has_audio = self.pcm.is_some();
            s.error = None;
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
