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
mod seek;
mod session;
mod types;
mod wave;
mod worker;

use prelude::*;
use types::{Cmd, Shared};
pub use types::{PlayerFrame, PlayerSnapshot};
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
        let (tx, rx) = channel::<Cmd>();
        let (init_tx, init_rx) =
            channel::<Result<(f64, bool, bool, u32, u32, Option<PlayerFrame>)>>();
        let shared = Arc::new(Mutex::new(Shared {
            duration: 0.0,
            pos_at_clock: 0.0,
            clock_start: None,
            playing: false,
            muted,
            has_audio: false,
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
        match init_rx.recv() {
            Ok(Ok((duration, has_audio, hw_decode, w, h, first))) => {
                if let Ok(mut s) = shared.lock() {
                    s.duration = duration;
                    s.has_audio = has_audio;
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
                    "Player: '{}' {}x{}, {:.1} s, Hardware-Decode {}, Audio {}",
                    file,
                    w,
                    h,
                    duration,
                    if hw_decode { "yes" } else { "no" },
                    if has_audio { "yes" } else { "no" }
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
                Err(anyhow!("Player-Thread antwortet nicht"))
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

    pub fn set_muted(&self, muted: bool) {
        let _ = self.tx.send(Cmd::SetMuted(muted));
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
                    has_audio: false,
                    hw_decode: false,
                    finished: true,
                    error: Some("Player-Zustand nicht lesbar".into()),
                }
            }
        };
        PlayerSnapshot {
            duration_secs: s.duration,
            position_secs: s.position(),
            playing: s.playing,
            muted: s.muted,
            has_audio: s.has_audio,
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

/// Decoded video frames for the clip editor.
pub(crate) struct DecodedVideo {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) frames: Vec<(i64, Vec<u8>)>,
}

/// Decodes all video frames of a file to BGRA (upper first) for the clip
/// editor. Runs synchronously on the calling thread and starts/stops Media
/// Foundation for the duration of the call.
pub(crate) fn decode_video_all(path: &Path) -> Result<DecodedVideo> {
    unsafe {
        use windows::Win32::Media::MediaFoundation::{
            MFShutdown, MFStartup, MFSTARTUP_FULL, MF_VERSION,
        };
        MFStartup(MF_VERSION, MFSTARTUP_FULL)
            .map_err(|e| anyhow!("Media Foundation could not be started: {e}"))?;
        let res = (|| -> Result<DecodedVideo> {
            let (reader, _hw, _keep) = mf_reader::create_video_reader(path, false)?;
            let (w, h) = mf_reader::video_dimensions(&reader)?;
            let mut frames = Vec::new();
            while let Some((ts, bgra)) = frame::read_video_frame(&reader, w, h)? {
                frames.push((ts, bgra));
            }
            Ok(DecodedVideo {
                width: w,
                height: h,
                frames,
            })
        })();
        let _ = MFShutdown();
        res
    }
}
