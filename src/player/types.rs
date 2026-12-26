//! Oeffentliche Datentypen und gemeinsamer Zustand des Players.

use super::prelude::*;
use super::volume::VolumeState;

/// Next audio track when the user clicks the track switch. With one track
/// the index stays 0; with two or more tracks it cycles.
pub fn next_audio_track(current: u8, total: u8) -> u8 {
    if total <= 1 {
        0
    } else {
        (current + 1) % total
    }
}

/// Label for the audio track switch: track 0 is the game/PC sound.
pub fn audio_track_label(index: u8) -> &'static str {
    if index == 0 {
        "Audio: Game"
    } else {
        "Audio: Microphone"
    }
}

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
    /// True when the output is silent (muted or dragged to 0).
    pub muted: bool,
    /// Shown slider level 0..1 (0 while muted).
    pub volume: f32,
    pub has_audio: bool,
    /// Number of audio tracks in the open file (1 = normal, 2 = game + mic).
    pub audio_tracks: u8,
    /// Active audio track index (0 = game sound).
    pub audio_track: u8,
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
    /// Sets the slider level (0..=1); > 0 unmutes.
    SetVolume(f32),
    /// Mute click: silent with the old level remembered, or restore it.
    ToggleMute,
    SetAudioTrack(usize),
    Shutdown,
}

pub(crate) struct Shared {
    pub(crate) duration: f64,
    pub(crate) pos_at_clock: f64,
    pub(crate) clock_start: Option<Instant>,
    pub(crate) playing: bool,
    pub(crate) volume: VolumeState,
    pub(crate) has_audio: bool,
    pub(crate) audio_tracks: u8,
    pub(crate) audio_track: u8,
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

