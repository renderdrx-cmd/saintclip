//! Oeffentliche Datentypen und gemeinsamer Zustand des Players.

use super::prelude::*;

/// Ein dekodiertes Videobild, von oben nach unten, BGRA, dicht gepackt.
pub struct PlayerFrame {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct PlayerSnapshot {
    pub duration_secs: f64,
    pub position_secs: f64,
    pub playing: bool,
    pub muted: bool,
    pub has_audio: bool,
    #[allow(dead_code)]
    pub hw_decode: bool,
    pub finished: bool,
    pub error: Option<String>,
}

pub(crate) enum Cmd {
    Play,
    Pause,
    Toggle,
    Seek(f32),
    SetMuted(bool),
    Shutdown,
}

pub(crate) struct Shared {
    pub(crate) duration: f64,
    pub(crate) pos_at_clock: f64,
    pub(crate) clock_start: Option<Instant>,
    pub(crate) playing: bool,
    pub(crate) muted: bool,
    pub(crate) has_audio: bool,
    pub(crate) hw_decode: bool,
    pub(crate) finished: bool,
    pub(crate) error: Option<String>,
    pub(crate) frame: Option<PlayerFrame>,
    pub(crate) next_seq: u64,
}

impl Shared {
    pub(crate) fn position(&self) -> f64 {
        let base = if self.playing && !self.finished {
            match self.clock_start {
                Some(t) => (self.pos_at_clock + t.elapsed().as_secs_f64()).min(self.duration),
                None => self.pos_at_clock,
            }
        } else {
            self.pos_at_clock
        };
        base.clamp(0.0, self.duration.max(0.0))
    }
}

