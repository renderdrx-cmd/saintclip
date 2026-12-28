//! Worker-Zustand und Basis-Helfer des Player-Threads.

use super::mf_reader::ReaderKeep;
use super::pcm::PcmReader;
use super::prelude::*;
use super::types::Shared;
use super::volume::VolumeState;
use super::wave::{WaveOut, AUDIO_CHUNK_BYTES};
use super::WM_PLAYER_FRAME;
use super::PlayerFrame;

/// Peak level below this counts as silence when probing an audio track.
const AUDIO_SIGNAL_FLOOR: f32 = 0.0005;
/// Number of 0.25 s chunks probed at the start of a track before calling it silent.
const AUDIO_PROBE_CHUNKS: usize = 16;

/// Reads up to `AUDIO_PROBE_CHUNKS` chunks and stops at the first chunk with
/// signal. Silence at the very start of a clip does not make it "no audio".
fn probe_peak<F: FnMut() -> f32>(mut next_chunk: F) -> f32 {
    let mut peak = 0.0f32;
    for _ in 0..AUDIO_PROBE_CHUNKS {
        let p = next_chunk();
        if p > peak {
            peak = p;
        }
        if peak > AUDIO_SIGNAL_FLOOR {
            break;
        }
    }
    peak
}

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
    /// Audio output. Declared BEFORE the streaming reader so it is dropped
    /// first: its prepared headers point into the small audio buffers.
    pub(crate) wave: Option<WaveOut>,
    /// File of the current part (for opening the audio stream).
    pub(crate) path: PathBuf,
    /// Audio stream indices of the current part in file order
    /// (0 = game sound, 1 = microphone).
    pub(crate) tracks: Vec<u32>,
    /// Streaming PCM reader for the active audio track. Decodes on demand in
    /// small chunks; nothing is preloaded for the whole file.
    pub(crate) pcm: Option<PcmReader>,
    /// True when the active track has audible signal (checked on a short
    /// prefix right after the track reader was opened).
    pub(crate) has_signal: bool,
    /// End of the active audio track reached: nothing more to queue.
    pub(crate) audio_eos: bool,
    /// Reused scratch buffer for one PCM chunk (bounded).
    pub(crate) scratch: Vec<u8>,
    /// Counters for the close log: how much PCM was streamed to the device.
    pub(crate) audio_chunks: u64,
    pub(crate) audio_bytes: u64,
    /// Active audio track index.
    pub(crate) audio_track: usize,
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
    /// Wall-clock start of the running playback (for the end log line that
    /// compares the real playback time with the clip duration).
    pub(crate) play_wall_start: Option<Instant>,
    /// Clip position at which the running playback started.
    pub(crate) play_wall_pos: f64,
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
        if self.tracks.is_empty() {
            0
        } else {
            self.audio_track.min(self.tracks.len() - 1)
        }
    }

    /// True when the active track has audible signal and a wave output.
    pub(crate) fn has_audio(&self) -> bool {
        self.has_signal && self.wave.is_some()
    }

    /// Opens the streaming PCM reader for `track` and checks a bounded prefix
    /// (up to `AUDIO_PROBE_CHUNKS` audio chunks) for signal. No full decode.
    pub(crate) unsafe fn load_track(&mut self, track: usize) {
        self.pcm = None;
        self.has_signal = false;
        self.audio_eos = false;
        let Some(&stream) = self.tracks.get(track) else {
            return;
        };
        let Some(mut pcm) = PcmReader::open(&self.path, stream) else {
            return;
        };
        let mut scratch = std::mem::take(&mut self.scratch);
        // A clip often starts with a moment of silence (late microphone packets,
        // padded AAC frames), so check up to about 4 s in 0.25 s chunks instead
        // of only the first chunk before declaring the track silent.
        let chunk = scratch.len().max(4096);
        let peak = probe_peak(|| pcm.peak_prefix(chunk, &mut scratch));
        self.scratch = scratch;
        self.has_signal = peak > AUDIO_SIGNAL_FLOOR;
        self.pcm = Some(pcm);
    }

    /// Starts (or restarts) audio playback at `local_secs` inside the current
    /// part: resets the device, seeks the audio stream and fills the small
    /// buffer queue.
    pub(crate) unsafe fn audio_start(&mut self, local_secs: f64) {
        self.audio_eos = false;
        if self.wave.is_none() || self.pcm.is_none() {
            return;
        }
        if let Some(w) = self.wave.as_mut() {
            w.reset();
        }
        let mut ok = self.pcm.as_mut().map(|p| p.seek(local_secs)).unwrap_or(false);
        if !ok {
            // Reader cannot seek: open it again and try once more.
            let track = self.active_track();
            if let Some(&stream) = self.tracks.get(track) {
                self.pcm = PcmReader::open(&self.path, stream);
                ok = self
                    .pcm
                    .as_mut()
                    .map(|p| p.seek(local_secs))
                    .unwrap_or(false);
            }
            if !ok {
                // Audio cannot follow the video position: turn audio off for
                // this clip instead of leaving a silent track marked as audio.
                log::warn("Player: audio stream could not seek; audio is off for this clip.");
                self.pcm = None;
                self.audio_eos = true;
                self.has_signal = false;
                self.sync_shared();
                return;
            }
        }
        self.audio_pump();
    }

    /// Stops the device and returns its buffers (kept prepared for reuse).
    pub(crate) fn audio_stop(&mut self) {
        if let Some(w) = self.wave.as_mut() {
            unsafe { w.stop() };
        }
    }

    /// Refills all free audio buffers with freshly decoded PCM, scaled by the
    /// current volume gain. Called from the playback loop (every video frame
    /// and every wait slice), so the queue never runs empty while the CPU is
    /// busy with the video.
    pub(crate) fn audio_pump(&mut self) {
        if self.audio_eos {
            return;
        }
        if self.wave.is_none() || self.pcm.is_none() {
            return;
        }
        let gain = self.volume.gain();
        let mut scratch = std::mem::take(&mut self.scratch);
        loop {
            let (Some(wave), Some(pcm)) = (self.wave.as_mut(), self.pcm.as_mut()) else {
                break;
            };
            if wave.free_slots() == 0 {
                break;
            }
            let n = unsafe { pcm.read_into(&mut scratch[..AUDIO_CHUNK_BYTES]) };
            if n == 0 {
                self.audio_eos = true;
                break;
            }
            let queued = unsafe { wave.write_chunk(&scratch[..n], gain) };
            if !queued {
                break;
            }
            self.audio_chunks += 1;
            self.audio_bytes += n as u64;
        }
        self.scratch = scratch;
    }

    pub(crate) fn sync_shared(&self) {
        let has_audio = self.has_audio();
        let tracks = self.tracks.len().min(u8::MAX as usize) as u8;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_keeps_looking_past_a_silent_start() {
        let mut calls = 0;
        let peak = probe_peak(|| {
            calls += 1;
            if calls < 4 { 0.0 } else { 0.2 }
        });
        assert!(peak > AUDIO_SIGNAL_FLOOR);
        assert_eq!(calls, 4);
    }

    #[test]
    fn probe_is_bounded_for_silent_tracks() {
        let mut calls = 0;
        let peak = probe_peak(|| {
            calls += 1;
            0.0
        });
        assert_eq!(peak, 0.0);
        assert_eq!(calls, AUDIO_PROBE_CHUNKS);
    }
}
