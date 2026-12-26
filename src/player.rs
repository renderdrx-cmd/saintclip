//! In-App-Wiedergabe von MP4-Clips ueber Media Foundation.
//!
//! Ein einzelner Worker-Thread (nur waehrend die Abspielansicht offen ist)
//! dekodiert das Video per IMFSourceReader (Hardware-Decode ueber einen
//! D3D11-Geraetemanager, Ausgabe RGB32 in den Speicher), dekodiert die
//! Audiospur einmalig in PCM und spielt sie ueber winmm `waveOut` ab.
//! Pro neuem Videobild wird `WM_PLAYER_FRAME` an das Hauptfenster geschickt;
//! im Pausen-Zustand wartet der Thread blockierend auf Befehle (kein Polling).
//! Beim Schliessen (`Drop`) wird alles freigegeben, auch Decoder und Geraet.

pub(crate) mod prelude;

pub(crate) mod audio;
mod cmd_run;
mod frame;
mod mf_reader;
mod pcm;
mod seek;
mod session;
mod types;
mod volume;
mod wave;
mod worker;

use prelude::*;
use types::{Cmd, Shared};
pub use types::{audio_track_label, next_audio_track, PlayerFrame, PlayerSnapshot};
pub(crate) use volume::{level_from_y, y_from_level, WHEEL_STEP};
use volume::VolumeState;
pub use session::worker_main;

/// Nachricht an das Hauptfenster: neues Videobild liegt in `Player::take_frame`.
pub const WM_PLAYER_FRAME: u32 = WM_APP + 3;

const VIDEO_STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const AUDIO_STREAM: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;

pub struct Player {
    tx: Sender<Cmd>,
    shared: Arc<Mutex<Shared>>,
    join: Option<JoinHandle<()>>,
}

impl Player {
    /// Opens one clip or all parts of a session as one continuous video.
    pub fn open_parts(paths: &[PathBuf], notify_hwnd: HWND, muted: bool) -> Result<Player> {
        let t_open = Instant::now();
        let (tx, rx) = channel::<Cmd>();
        let (init_tx, init_rx) =
            channel::<Result<(f64, bool, bool, u32, u32, Option<PlayerFrame>, u8)>>();
        let shared = Arc::new(Mutex::new(Shared {
            duration: 0.0,
            pos_at_clock: 0.0,
            clock_start: None,
            playing: false,
            volume: VolumeState::from_muted(muted),
            has_audio: false,
            audio_tracks: 0,
            audio_track: 0,
            hw_decode: false,
            finished: false,
            error: None,
            frame: None,
            next_seq: 1,
        }));
        let shared_thread = shared.clone();
        let path_bufs: Vec<PathBuf> = paths.to_vec();
        let first_path = path_bufs.first().cloned().unwrap_or_default();
        let notify_raw = notify_hwnd.0 as isize;
        let join = thread::Builder::new()
            .name("saintclip-player".into())
            .spawn(move || {
                let shared_panic = shared_thread.clone();
                log::guard_worker(
                    "saintclip-player",
                    |msg| {
                        if let Ok(mut s) = shared_panic.lock() {
                            s.error = Some(format!("Player stopped after a panic: {msg}"));
                            s.playing = false;
                            s.clock_start = None;
                        }
                    },
                    || {
                        let notify_hwnd = HWND(notify_raw as *mut core::ffi::c_void);
                        worker_main(path_bufs, notify_hwnd, muted, shared_thread, rx, init_tx);
                    },
                );
            })
            .context("Player thread could not be started")?;
        let waited = init_rx.recv();
        log::info(&format!(
            "Player: open total {:.0} ms (call to first frame ready)",
            t_open.elapsed().as_secs_f64() * 1000.0
        ));
        match waited {
            Ok(Ok((duration, has_audio, hw_decode, w, h, first, audio_tracks))) => {
                if let Ok(mut s) = shared.lock() {
                    s.duration = duration;
                    s.has_audio = has_audio;
                    s.audio_tracks = audio_tracks;
                    s.hw_decode = hw_decode;
                    if let Some(f) = first {
                        s.frame = Some(f);
                    }
                }
                let file = first_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                log::info(&format!(
                    "Player: '{}' {}x{}, {:.1} s, Hardware-Decode {}, Audio {} ({} track(s))",
                    file,
                    w,
                    h,
                    duration,
                    if hw_decode { "yes" } else { "no" },
                    if audio_tracks > 0 { "yes" } else { "no" },
                    audio_tracks
                ));
                Ok(Player {
                    tx,
                    shared,
                    join: Some(join),
                })
            }
            Ok(Err(e)) => {
                let _ = join.join();
                Err(e)
            }
            Err(_) => {
                let _ = join.join();
                Err(anyhow!("Player thread does not respond"))
            }
        }
    }

    pub fn play(&self) {
        let _ = self.tx.send(Cmd::Play);
    }

    pub fn pause(&self) {
        let _ = self.tx.send(Cmd::Pause);
    }

    pub fn toggle(&self) {
        let _ = self.tx.send(Cmd::Toggle);
    }

    pub fn seek(&self, frac: f32) {
        let _ = self.tx.send(Cmd::Seek(frac.clamp(0.0, 1.0)));
    }

    /// Sets the playback level (0..=1); a value above 0 unmutes.
    pub fn set_volume(&self, level: f32) {
        let _ = self.tx.send(Cmd::SetVolume(level));
    }

    /// Mute click: toggles mute and remembers/restores the old level.
    pub fn toggle_mute(&self) {
        let _ = self.tx.send(Cmd::ToggleMute);
    }

    /// Switches the active audio track (0 = game sound, 1 = microphone).
    pub fn set_audio_track(&self, track: u8) {
        let _ = self.tx.send(Cmd::SetAudioTrack(track as usize));
    }

    pub fn snapshot(&self) -> PlayerSnapshot {
        let s = match self.shared.lock() {
            Ok(s) => s,
            Err(_) => {
                return PlayerSnapshot {
                    duration_secs: 0.0,
                    position_secs: 0.0,
                    playing: false,
                    muted: false,
                    volume: 1.0,
                    has_audio: false,
                    audio_tracks: 0,
                    audio_track: 0,
                    hw_decode: false,
                    finished: true,
                    error: Some("Player state could not be read".into()),
                }
            }
        };
        PlayerSnapshot {
            duration_secs: s.duration,
            position_secs: s.position(),
            playing: s.playing,
            muted: s.volume.is_muted(),
            volume: s.volume.shown_level(),
            has_audio: s.has_audio,
            audio_tracks: s.audio_tracks,
            audio_track: s.audio_track,
            hw_decode: s.hw_decode,
            finished: s.finished,
            error: s.error.clone(),
        }
    }

    /// Liefert das neueste noch nicht abgeholte Bild.
    pub fn take_frame(&self) -> Option<PlayerFrame> {
        self.shared.lock().ok().and_then(|mut s| s.frame.take())
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Shutdown);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_track_switch_defaults_to_game_and_cycles() {
        // Default track is game sound (0); label describes both tracks.
        assert_eq!(audio_track_label(0), "Audio: Game");
        assert_eq!(audio_track_label(1), "Audio: Microphone");
        // One track: no switch (stays 0).
        assert_eq!(next_audio_track(0, 1), 0);
        // Two tracks: game -> microphone -> game.
        assert_eq!(next_audio_track(0, 2), 1);
        assert_eq!(next_audio_track(1, 2), 0);
    }
}

/// Returns width, height and frame rate of the video stream. The frame rate
/// comes from the source media type; 30 fps is the fallback when it is missing.
pub(crate) fn video_stream_info(path: &Path) -> Result<(u32, u32, u32)> {
    unsafe {
        let (reader, _hw, _keep) = mf_reader::create_video_reader(path, false)?;
        let (w, h) = mf_reader::video_dimensions(&reader)?;
        let parse_rate = |mt: &windows::Win32::Media::MediaFoundation::IMFMediaType| -> Option<u32> {
            let v = mt.GetUINT64(&windows::Win32::Media::MediaFoundation::MF_MT_FRAME_RATE).ok()?;
            let num = (v >> 32) as u32;
            let den = (v & 0xffff_ffff) as u32;
            if num == 0 || den == 0 {
                return None;
            }
            let fps = (num as f64 / den as f64).round() as u32;
            (fps > 0).then_some(fps)
        };
        let fps = reader
            .GetNativeMediaType(VIDEO_STREAM, 0)
            .ok()
            .and_then(|mt| parse_rate(&mt))
            .or_else(|| reader.GetCurrentMediaType(VIDEO_STREAM).ok().and_then(|mt| parse_rate(&mt)))
            .unwrap_or(30)
            .clamp(15, 120);
        Ok((w, h, fps))
    }
}

/// Streams decoded video frames to `on_frame`. Returning `Ok(false)` from the
/// callback stops decoding early. This keeps the editor export at one frame
/// in memory instead of decoding the whole clip into a large buffer.
pub(crate) fn stream_video_frames<F>(path: &Path, mut on_frame: F) -> Result<()>
where
    F: FnMut(i64, u32, u32, &[u8]) -> Result<bool>,
{
    unsafe {
        let (reader, _hw, _keep) = mf_reader::create_video_reader(path, false)?;
        let (w, h) = mf_reader::video_dimensions(&reader)?;
        while let Some((ts, bgra)) = frame::read_video_frame(&reader, w, h)? {
            if !on_frame(ts, w, h, &bgra)? {
                break;
            }
        }
        Ok(())
    }
}
