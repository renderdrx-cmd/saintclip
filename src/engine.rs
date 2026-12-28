//! Ablaufsteuerung: startet Capture-, Audio- und Encoder-Threads, haelt die
//! Ringpuffer und schreibt auf Anforderung (Hotkey/Button) einen Clip.
//!
//! Fadenstruktur:
//!   Capture-Thread --(NV12-Frames)--> Video-Encoder-Thread --(H.264-Pakete)--> Engine
//!   Loopback/Mikrofon --> Mixer --(PCM)--> AAC-Encoder-Thread --(AAC-Pakete)--> Engine
//!   Engine: Ringpuffer + Speichern (Save-Event von UI/Hotkey)
//!
//! Einstellungen wirken ohne Neustart: Clip-Laenge, Puffergroesse und
//! Lautstaerken werden live uebernommen; fuer Aufloesung/FPS/Bitrate/Encoder/
//! Monitor bzw. Mikrofon/Audio-Bitrate werden nur die betroffenen Pipelines
//! (Video bzw. Audio) neu gestartet.

use crate::audio::{start_audio, AudioPipeline, AudioSourceState, AudioStats, VolumeControl};
use crate::buffer::{should_release_fallback, BridgeRings, EncodedSample, SampleRing};
use crate::capture::{monitor_size, spawn_capture_worker, CaptureTarget, ShotControl};
use crate::clip::{assemble_clip, write_clip, write_long_streaming, ClipInput};
use crate::config::Config;
use crate::mp4::{SamplePayload, StreamAudioTrack, StreamVideoTrack};
use crate::encoder::{
    spawn_audio_worker, spawn_video_worker, AvcConfig, RawAudioBlock, RawVideoFrame, VideoParams,
};
use crate::log;
use crate::state::LongControl;
use crate::storage;
use crate::thumbs;
use anyhow::{anyhow, bail, Context, Result};
use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};
use windows::Win32::Media::MediaFoundation::{MFStartup, MFSTARTUP_FULL, MF_VERSION};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

/// Shared state for the UI.
#[derive(Clone)]
pub struct Status {
    /// "Starting ...", "Recording", "Paused", "Error"
    pub state: String,
    /// Aktiver Video-Encoder inkl. Hardware/Software.
    pub encoder: String,
    /// Aufnahmegroesse (Monitor -> NV12).
    pub capture: String,
    /// Aktive Audioquellen.
    pub audio: String,
    /// Last message (e.g. "Saved · 20.3 s").
    pub message: String,
    /// Hinweis, wenn Encoder oder Monitor auf eine niedrigere Stufe zurueckfallen.
    pub video_note: Option<String>,
    pub last_clip: Option<PathBuf>,
    pub clip_count: u32,
    /// Aktuelle Groesse der Ringpuffer (Video + Audio) in Bytes.
    pub buffer_bytes: usize,
    /// Memory counters of capture and encoder (diagnostics log line).
    pub mem: Arc<crate::mem::MemCounters>,
    /// Ring buffer breakdown for the memory log line.
    pub mem_video_slots: usize,
    pub mem_video_bytes: usize,
    pub mem_video_limit: usize,
    pub mem_video_arena: usize,
    pub mem_audio_bytes: usize,
    pub mem_audio_limit: usize,
    pub mem_mic_bytes: usize,
    pub mem_mic_limit: usize,
    pub mem_bridge_bytes: usize,
    /// True while a long recording is running.
    pub long_recording: bool,
    pub error: Option<String>,
    /// Name of the detected game (None when no game is active).
    pub game: Option<String>,
    /// Last saved item: "clip" | "long" | "screenshot" | "bookmark" | "error".
    pub last_kind: String,
    /// Counter that increases on every bookmark (for sound alerts / UI).
    pub last_event: u32,
    /// True when the last saved clip has no usable audio signal.
    pub last_no_audio: bool,
    /// Name of the game detected when the last item was saved (auto tag).
    pub last_game: Option<String>,
    /// Session id of the last saved long recording segment.
    pub last_session_id: Option<String>,
    /// Live audio statistics of the running audio pipeline (mic test meter).
    pub mic_stats: Option<Arc<AudioStats>>,
    /// Webcam overlay state of the active video pipeline.
    pub webcam: crate::webcam::WebcamStatus,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            state: "Starting ...".to_string(),
            encoder: "-".to_string(),
            capture: "-".to_string(),
            audio: "waiting".to_string(),
            message: "Ready.".to_string(),
            video_note: None,
            last_clip: None,
            clip_count: 0,
            buffer_bytes: 0,
            mem: Arc::new(crate::mem::MemCounters::new()),
            mem_video_slots: 0,
            mem_video_bytes: 0,
            mem_video_limit: 0,
            mem_video_arena: 0,
            mem_audio_bytes: 0,
            mem_audio_limit: 0,
            mem_mic_bytes: 0,
            mem_mic_limit: 0,
            mem_bridge_bytes: 0,
            long_recording: false,
            error: None,
            game: None,
            last_kind: String::new(),
            last_event: 0,
            last_no_audio: false,
            last_game: None,
            last_session_id: None,
            mic_stats: None,
            webcam: crate::webcam::WebcamStatus::Off,
        }
    }
}

pub type SharedStatus = Arc<Mutex<Status>>;

/// Events, die an den Engine-Thread gehen. `Save`/`Shutdown`/`UpdateConfig`
/// kommen von der UI, der Rest von den Worker-Threads. `generation`
/// kennzeichnet die jeweilige Pipeline, damit verspaetete Events einer alten
/// (neu gestarteten) Pipeline ignoriert werden.
pub enum EngineEvent {
    Save {
        seconds: Option<u32>,
    },
    Screenshot,
    LongToggle,
    Bookmark,
    GameToggle,
    ScreenshotSaved {
        path: PathBuf,
    },
    ScreenshotFailed {
        message: String,
    },
    Shutdown,
    UpdateConfig(Box<Config>),
    VideoReady {
        generation: u32,
        label: String,
        config: Option<AvcConfig>,
        reset: bool,
    },
    VideoPacket {
        generation: u32,
        sample: EncodedSample,
    },
    VideoFatal {
        generation: u32,
        message: String,
    },
    AudioPacket {
        generation: u32,
        sample: EncodedSample,
        /// 0 = PC/game (or mixed), 1 = microphone.
        track: u8,
    },
    AudioUnavailable {
        generation: u32,
        message: String,
    },
    CaptureStarted {
        generation: u32,
        source_width: u32,
        source_height: u32,
        width: u32,
        height: u32,
        fps: u32,
    },
    CaptureError {
        generation: u32,
        message: String,
    },
}

/// Handle fuer die UI. Klont man nur den Sender, geht `shutdown` verloren.
pub struct EngineHandle {
    tx: Sender<EngineEvent>,
    join: Option<JoinHandle<()>>,
}

impl EngineHandle {
    /// Fordert das Speichern eines Clips mit der Standard-Laenge an (Tray/Button).
    pub fn request_save(&self) {
        let _ = self.tx.send(EngineEvent::Save { seconds: None });
    }

    /// Speichert einen Clip mit eigener Laenge (zusaetzlicher Clip-Hotkey).
    pub fn request_save_seconds(&self, seconds: u32) {
        let _ = self.tx.send(EngineEvent::Save {
            seconds: Some(seconds),
        });
    }

    /// Speichert den aktuellen Frame als PNG.
    pub fn request_screenshot(&self) {
        let _ = self.tx.send(EngineEvent::Screenshot);
    }

    /// Startet oder beendet die lange Aufnahme.
    pub fn request_long_toggle(&self) {
        let _ = self.tx.send(EngineEvent::LongToggle);
    }

    /// Setzt eine Marke waehrend der langen Aufnahme.
    pub fn request_bookmark(&self) {
        let _ = self.tx.send(EngineEvent::Bookmark);
    }

    /// Schaltet die Aufnahme im Modus "An/Aus per Hotkey" um.
    pub fn request_game_toggle(&self) {
        let _ = self.tx.send(EngineEvent::GameToggle);
    }

    /// Uebernimmt eine geaenderte Konfiguration live.
    pub fn update_config(&self, config: Config) {
        let _ = self.tx.send(EngineEvent::UpdateConfig(Box::new(config)));
    }

    /// Beendet alle Threads und wartet auf sie.
    pub fn shutdown(mut self) {
        let _ = self.tx.send(EngineEvent::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// Startet die Engine-Threads.
pub fn start_engine(config: Config) -> (EngineHandle, SharedStatus) {
    let status: SharedStatus = Arc::new(Mutex::new(Status::default()));
    let (tx, rx) = channel::<EngineEvent>();
    let status_for_thread = status.clone();
    let tx_for_thread = tx.clone();
    let join = thread::Builder::new()
        .name("saintclip-engine".into())
        .spawn(move || {
            let status_panic = status_for_thread.clone();
            log::guard_worker(
                "saintclip-engine",
                |msg| {
                    let detail = format!("Engine stopped after a panic: {msg}");
                    log::error(&detail);
                    let msg = "Capture engine stopped. Restart saintclip.".to_string();
                    set_status(&status_panic, |s| {
                        s.state = "Error".to_string();
                        s.error = Some(msg.clone());
                        s.message = msg;
                    });
                },
                || engine_thread_main(config, status_for_thread, rx, tx_for_thread),
            );
        })
        .expect("engine thread could not be started");
    (
        EngineHandle {
            tx,
            join: Some(join),
        },
        status,
    )
}

fn set_status(status: &SharedStatus, f: impl FnOnce(&mut Status)) {
    if let Ok(mut s) = status.lock() {
        f(&mut s);
    }
}

/// Recording hint in the recorder panel, for example
/// `Recording. F9 saves the last 30 s.`
pub(crate) fn recording_hint(hotkey: &str, clip: u32) -> String {
    format!(
        "Recording. {} saves the last {clip} s.",
        crate::config::hotkey_label(hotkey)
    )
}

fn engine_thread_main(
    config: Config,
    status: SharedStatus,
    rx: Receiver<EngineEvent>,
    tx: Sender<EngineEvent>,
) {
    if let Err(e) = run_engine(config, &status, rx, tx) {
        log::error(&format!("Engine error: {e:#}"));
        let msg = "Capture engine stopped. Restart saintclip.".to_string();
        set_status(&status, |s| {
            s.state = "Error".to_string();
            s.error = Some(msg.clone());
            s.message = msg;
        });
    }
}

/// Laufende Videopipeline (Capture + Encoder). `stop()` beendet beide Threads.
struct VideoPipeline {
    worker: JoinHandle<()>,
    capture_worker: JoinHandle<()>,
    capture_stop: Arc<AtomicBool>,
    shot: Arc<ShotControl>,
    webcam: Option<crate::webcam::WebcamOverlay>,
    raw_tx: Option<SyncSender<RawVideoFrame>>,
    width: u32,
    height: u32,
    fps: u32,
    source_width: u32,
    source_height: u32,
    /// Frame flow counters of this pipeline (capture -> encoder -> packets).
    flow: Arc<crate::encoder::VideoFlow>,
}

impl VideoPipeline {
    fn start(
        config: &Config,
        events: Sender<EngineEvent>,
        generation: u32,
        shot: Arc<ShotControl>,
        status: SharedStatus,
    ) -> Result<Self> {
        let (src_w, src_h) =
            monitor_size(config.monitor).context("monitor size could not be determined")?;
        let target = config.target_dimensions(src_w, src_h);
        // Erst die Quelle (Monitor-Wiederholrate), dann der Encoder per
        // Media-Foundation-Capability-Abfrage. Fallback: FPS zuerst, dann
        // Aufloesung. Die gewaehlte Stufe gilt fuer Capture, Encoder, Status
        // und MP4-Metadaten gleichermassen.
        let requested = crate::video_caps::LadderStep {
            width: target.width,
            height: target.height,
            fps: config.fps.max(1),
        };
        let source_hz = crate::capture::monitor_refresh_hz(config).max(1);
        let source_fps = requested.fps.min(source_hz).max(1);
        let source_request = crate::video_caps::LadderStep {
            width: requested.width,
            height: requested.height,
            fps: source_fps,
        };
        let ladder = crate::video_caps::fallback_ladder(
            requested.width,
            requested.height,
            source_fps,
        );
        let mut chosen = source_request;
        let mut encoder_ok = false;
        for step in &ladder {
            if crate::encoder::video_supported(&config.encoder, step.width, step.height, step.fps) {
                chosen = *step;
                encoder_ok = true;
                break;
            }
        }
        if !encoder_ok {
            // Keine Stufe bestaetigt: Encoder-Worker meldet wie bisher einen
            // klaren Fehler, statt eine falsche Groesse zu versprechen.
            chosen = source_request;
        }
        let mut notes: Vec<String> = Vec::new();
        if source_fps < requested.fps {
            notes.push(format!("Monitor supports up to {source_hz} Hz."));
        }
        if encoder_ok && chosen != source_request {
            if let Some(n) = crate::video_caps::fallback_notice(requested, chosen) {
                notes.push(n);
            }
        }
        let note = if notes.is_empty() {
            None
        } else {
            Some(notes.join(" "))
        };
        if let Some(n) = &note {
            log::info(&format!("Video fallback: {n}"));
        }
        set_status(&status, |s| s.video_note = note.clone());
        let bitrate = config.bitrate_bps(chosen.width, chosen.height);
        let gop = chosen.fps.max(1);
        log::info(&format!(
            "Video pipeline starting: monitor {} {}x{} -> {}x{}, {} fps, {} kbit/s, encoder '{}', quality '{}'",
            config.monitor,
            src_w,
            src_h,
            chosen.width,
            chosen.height,
            chosen.fps,
            bitrate / 1000,
            config.encoder,
            config.quality
        ));
        // Kleiner Puffer: haelt den Speicherbedarf niedrig; bei langsamen Encodern
        // werden lieber Frames verworfen als unbegrenzt gepuffert.
        let (raw_tx, raw_rx) = sync_channel::<RawVideoFrame>(2);
        let params = VideoParams {
            width: chosen.width,
            height: chosen.height,
            fps: chosen.fps,
            bitrate_bps: bitrate,
            gop_frames: gop,
            encoder: config.encoder.clone(),
        };
        let webcam = crate::webcam::start_overlay(config, chosen.width, chosen.height, status.clone());
        let composite = webcam.as_ref().map(|w| w.composite());
        let input_overlay = if config.input_overlay {
            Some(crate::input::compositor(
                &config.input_position,
                &config.input_size,
                config.input_keys,
                config.input_mouse,
            ))
        } else {
            None
        };
        let overlays_active = webcam.is_some() || input_overlay.is_some();
        let mem = status
            .lock()
            .map(|s| s.mem.clone())
            .unwrap_or_else(|_| Arc::new(crate::mem::MemCounters::new()));
        let flow = Arc::new(crate::encoder::VideoFlow::default());
        let worker = spawn_video_worker(
            params,
            raw_rx,
            events.clone(),
            generation,
            composite,
            input_overlay,
            mem.clone(),
            flow.clone(),
        );
        let capture_stop = Arc::new(AtomicBool::new(false));
        let capture_worker = spawn_capture_worker(
            config.clone(),
            CaptureTarget {
                width: chosen.width,
                height: chosen.height,
                fps: chosen.fps,
            },
            raw_tx.clone(),
            events,
            capture_stop.clone(),
            generation,
            shot.clone(),
            overlays_active,
            mem,
            flow.clone(),
        );
        Ok(Self {
            worker,
            capture_worker,
            capture_stop,
            shot,
            webcam,
            raw_tx: Some(raw_tx),
            width: chosen.width,
            height: chosen.height,
            fps: chosen.fps,
            source_width: src_w,
            source_height: src_h,
            flow,
        })
    }

    fn stop(mut self) {
        if let Some(mut w) = self.webcam.take() {
            w.stop();
        }
        self.capture_stop.store(true, Ordering::Relaxed);
        let _ = self.capture_worker.join();
        self.raw_tx.take();
        let _ = self.worker.join();
    }
}

/// Laufende Audiopipeline (Mixer + Capture-Threads + AAC-Encoder).
struct AudioState {
    pipeline: Option<AudioPipeline>,
    worker: Option<JoinHandle<()>>,
    system: Arc<AudioSourceState>,
    microphone: Arc<AudioSourceState>,
    microphone_enabled: bool,
}

impl AudioState {
    fn stop(mut self) {
        if let Some(p) = self.pipeline.take() {
            p.stop();
        }
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

fn start_audio_state(
    config: &Config,
    events: Sender<EngineEvent>,
    volumes: Arc<VolumeControl>,
    generation: u32,
    status: &SharedStatus,
) -> AudioState {
    let stats = Arc::new(AudioStats::default());
    let (pcm_tx, pcm_rx) = sync_channel::<RawAudioBlock>(64);
    let worker = spawn_audio_worker(
        pcm_rx,
        events,
        generation,
        config.audio_bitrate_bps(),
        config.audio_channels(),
        config.separate_audio_tracks,
    );
    let system_state;
    let microphone_state;
    let microphone_enabled;
    let pipeline = match start_audio(config, pcm_tx.clone(), volumes, stats.clone()) {
        Ok(p) => {
            microphone_enabled = p.microphone_enabled;
            let pc_text = if p.system.is_online() {
                format!("available [{}]", p.system.label())
            } else {
                "unavailable (retrying)".to_string()
            };
            let mic_text = if !p.microphone_enabled {
                "off".to_string()
            } else if p.microphone.is_online() {
                format!("available [{}]", p.microphone.label())
            } else {
                "unavailable (retrying)".to_string()
            };
            let label = format!("PC audio {pc_text} + microphone {mic_text}");
            let prefix = if generation >= 100_000 {
                "Long recording: audio ready"
            } else {
                "Audio ready"
            };
            log::info(&format!("{prefix}: {label}"));
            set_status(status, |s| {
                s.audio = label;
                s.mic_stats = Some(stats.clone());
            });
            system_state = p.system.clone();
            microphone_state = p.microphone.clone();
            Some(p)
        }
        Err(e) => {
            let msg = format!("Audio not available: {e:#}");
            let user_msg = "Audio is not available. Check the microphone and audio settings.".to_string();
            microphone_enabled = config.microphone_requested()
                && config.microphone_audio_enabled;
            system_state = AudioSourceState::new("System sound");
            microphone_state = AudioSourceState::new("Microphone");
            let prefix = if generation >= 100_000 {
                "Long recording: audio ready"
            } else {
                "Audio ready"
            };
            log::warn(&format!(
                "{prefix}: PC audio unavailable + microphone unavailable ({msg})"
            ));
            set_status(status, |s| {
                s.audio = user_msg;
                s.mic_stats = Some(stats.clone());
            });
            None
        }
    };
    drop(pcm_tx);
    AudioState {
        pipeline,
        worker: Some(worker),
        system: system_state,
        microphone: microphone_state,
        microphone_enabled,
    }
}

/// Hard ceiling for the video ring when the encoder writes much more data
/// than configured. Only reached in extreme cases; clips stay honest.
const MAX_VIDEO_RING_BYTES: usize = 1536 * 1024 * 1024;

/// Applies ring sizes derived from clip length, bitrate, resolution and FPS.
/// The fixed `buffer_mb` value is no longer split into a video cap that can
/// cut a 30 s or 60 s clip down to a few seconds at high bitrates.
fn apply_buffer_limits(
    video: &mut SampleRing,
    audio: &mut SampleRing,
    audio_mic: &mut SampleRing,
    config: &Config,
) {
    video.set_max_bytes(Some(config.video_ring_bytes().min(MAX_VIDEO_RING_BYTES)));
    let audio_limit = config.audio_ring_bytes();
    if config.separate_audio_tracks {
        audio.set_max_bytes(Some(audio_limit));
        audio_mic.set_max_bytes(Some(audio_limit));
    } else {
        audio.set_max_bytes(Some(audio_limit));
        audio_mic.set_max_bytes(None);
    }
}

/// What a recording-mode change means for the engine scene state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModeAction {
    /// Only in games: check the game at the top of the loop.
    CheckGame,
    /// Start capture again and enter the clip scene.
    Resume,
    /// Hotkey pause in toggle mode: stay paused and keep the scene.
    KeepHotkeyPause,
    /// Capture runs: make sure the scene is "clips".
    Active,
    /// A per-game session recording keeps its "session" scene.
    KeepSession,
    /// Unknown mode key: do nothing.
    NoChange,
}

/// What the game toggle hotkey (F7) does to the clip scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HotkeyAction {
    Pause,
    Resume,
}

/// Decides what the toggle hotkey does. Only the clip pipelines and the clip
/// pause state matter. A running long recording (F12) is an independent
/// session and must never keep the toggle in pause mode after the clip
/// capture was paused once.
fn hotkey_action(clip_running: bool, paused: bool) -> HotkeyAction {
    if clip_running && !paused {
        HotkeyAction::Pause
    } else {
        HotkeyAction::Resume
    }
}

/// Decides what a game-mode change must do from the current pause/scene state.
/// In toggle mode a pause with a non-off scene came from the toggle hotkey and
/// stays paused. Every other pause came from the game scene and resumes.
fn mode_action(mode_key: &str, paused: bool, scene: &str, rule_session: bool) -> ModeAction {
    match mode_key {
        "games" => ModeAction::CheckGame,
        "always" | "toggle" => {
            let keep_hotkey_pause = mode_key == "toggle" && paused && scene != "off";
            if paused && !keep_hotkey_pause {
                ModeAction::Resume
            } else if keep_hotkey_pause {
                ModeAction::KeepHotkeyPause
            } else if rule_session {
                ModeAction::KeepSession
            } else {
                ModeAction::Active
            }
        }
        _ => ModeAction::NoChange,
    }
}

/// Minimum per-block peaks that count as audible signal (same thresholds as
/// the live diagnostics in the mixer).
const SYSTEM_SIGNAL_PEAK: f32 = 0.001;
const MIC_SIGNAL_PEAK: f32 = 0.0005;

/// Cheap per-clip audio measurement: counts blocks with signal and the peak of
/// both sources inside the saved clip window. No extra buffer or thread.
#[derive(Debug, Clone, Copy, Default)]
struct ClipAudioMeasure {
    blocks: u64,
    system_hits: u64,
    microphone_hits: u64,
    system_peak: f32,
    microphone_peak: f32,
}

impl ClipAudioMeasure {
    fn from_samples(samples: &[EncodedSample]) -> Self {
        let mut m = Self::default();
        for s in samples {
            m.blocks += 1;
            if s.audio_system_peak > SYSTEM_SIGNAL_PEAK {
                m.system_hits += 1;
            }
            if s.audio_mic_peak > MIC_SIGNAL_PEAK {
                m.microphone_hits += 1;
            }
            if s.audio_system_peak > m.system_peak {
                m.system_peak = s.audio_system_peak;
            }
            if s.audio_mic_peak > m.microphone_peak {
                m.microphone_peak = s.audio_mic_peak;
            }
        }
        m
    }

    fn has_signal(&self) -> bool {
        self.system_peak > SYSTEM_SIGNAL_PEAK || self.microphone_peak > MIC_SIGNAL_PEAK
    }
}

/// Video ring kept from before an encoder restart. It bridges the first
/// seconds after a profile switch so a clip saved right away has the full
/// length instead of the few frames of the new encoder.
struct ClipFallback {
    /// Old video and audio ring, owned together as one pair.
    rings: BridgeRings,
    avc: AvcConfig,
    width: u32,
    height: u32,
    fps: u32,
}

impl ClipFallback {
    fn covers(&self, seconds: u32) -> bool {
        self.rings
            .pair()
            .is_some_and(|(video, _)| video.covers_clip(seconds as i64 * 10_000_000))
    }
}

/// Why the bridge rings are released. The log line is written by
/// `release_bridge`, the only place that takes the fallback out.
#[derive(Clone, Copy)]
enum BridgeRelease {
    /// The new ring covers the longest clip again.
    NewRingFull,
    /// A clip was saved from the old ring.
    AfterBridgeSave,
    /// A newer bridge ring replaces the old one.
    Replaced,
    /// Capture, encoder or settings reset the bridge.
    Reset(&'static str),
}

impl BridgeRelease {
    fn log_line(self) -> String {
        match self {
            BridgeRelease::NewRingFull => {
                "Previous ring buffer released; the new ring is full.".to_string()
            }
            BridgeRelease::AfterBridgeSave => {
                "Previous ring buffer released after bridge save. The next clip has full length again once the new ring is full.".to_string()
            }
            BridgeRelease::Replaced => {
                "Previous ring buffer released: replaced by a newer bridge ring.".to_string()
            }
            BridgeRelease::Reset(what) => {
                format!("Previous ring buffer released: {what}.")
            }
        }
    }
}

/// The single owner action for the bridge rings: takes the fallback out,
/// drops the old video and audio ring (no copy, no third buffer) and logs the
/// release exactly once. A second call does nothing and logs nothing.
fn release_bridge(fallback: &mut Option<ClipFallback>, reason: BridgeRelease) {
    if let Some(old) = fallback.take() {
        drop(old);
        log::info(&reason.log_line());
    }
}

/// Keeps the current video/audio rings as a bridge before the encoder restarts
/// and installs fresh rings for the new encoder. The old ring pair is moved,
/// never copied, and stays usable for a clip saved during the first seconds
/// after the restart.
fn install_bridge_from_rings(
    config: &Config,
    video_ring: &mut SampleRing,
    audio_ring: &mut SampleRing,
    audio_mic_ring: &mut SampleRing,
    avc: &mut Option<AvcConfig>,
    video_dims: Option<(u32, u32, u32)>,
    fallback: &mut Option<ClipFallback>,
) {
    let Some(old_avc) = avc.take() else {
        video_ring.clear();
        release_bridge(fallback, BridgeRelease::Reset("encoder not ready for a bridge ring"));
        return;
    };
    let Some((w, h, fps)) = video_dims else {
        video_ring.clear();
        release_bridge(fallback, BridgeRelease::Reset("capture restarted"));
        return;
    };
    let fresh_video = SampleRing::new(config.video_retention_100ns());
    let old_video = std::mem::replace(video_ring, fresh_video);
    let old_full =
        old_video.covers_clip(config.max_clip_seconds() as i64 * 10_000_000);
    // A reset (for example the hardware encoder falling back at startup) must
    // never throw away a full older bridge ring just because the current ring
    // is still filling. Keep the old bridge and drop only the fresh ring.
    if fallback.is_some() && !old_full {
        drop(old_video);
        let fresh_audio = SampleRing::new(config.audio_retention_100ns());
        drop(std::mem::replace(audio_ring, fresh_audio));
        let fresh_mic = SampleRing::new(config.audio_retention_100ns());
        drop(std::mem::replace(audio_mic_ring, fresh_mic));
    } else {
        if fallback.is_some() {
            release_bridge(fallback, BridgeRelease::Replaced);
        }
        let fresh_audio = SampleRing::new(config.audio_retention_100ns());
        let old_audio = std::mem::replace(audio_ring, fresh_audio);
        let fresh_mic = SampleRing::new(config.audio_retention_100ns());
        let old_mic = std::mem::replace(audio_mic_ring, fresh_mic);
        let mut rings = BridgeRings::new();
        let _ = rings.install_tracks(
            old_video,
            old_audio,
            config.separate_audio_tracks.then_some(old_mic),
        );
        *fallback = Some(ClipFallback {
            rings,
            avc: old_avc,
            width: w,
            height: h,
            fps,
        });
    }
    apply_buffer_limits(video_ring, audio_ring, audio_mic_ring, config);
}

/// Two clip-save hotkey presses inside this window are treated as one
/// (a double tap would otherwise save the same ring content twice).
const SAVE_DEBOUNCE_MS: u64 = 1000;

fn run_engine(
    mut config: Config,
    status: &SharedStatus,
    rx: Receiver<EngineEvent>,
    tx: Sender<EngineEvent>,
) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL)
            .context("Media Foundation could not be started")?;
    }
    config.sanitize();
    // Spool files of a crashed or killed earlier run must not stay in %TEMP%.
    cleanup_stale_spools();
    // Leftover `.part` files of a hard stop during a save must not stay in the
    // clip folders either.
    cleanup_stale_parts(&config);

    let volumes = VolumeControl::new(
        config.effective_system_volume(),
        config.effective_microphone_volume(),
    );
    let mut video_ring = SampleRing::new(config.video_retention_100ns());
    let mut audio_ring = SampleRing::new(config.audio_retention_100ns());
    let mut audio_mic_ring = SampleRing::new(config.audio_retention_100ns());
    apply_buffer_limits(&mut video_ring, &mut audio_ring, &mut audio_mic_ring, &config);
    update_buffer_status(&status, &video_ring, &audio_ring, &audio_mic_ring, 0);

    let mut video_gen: u32 = 1;
    let mut audio_gen: u32 = 1;

    log::info(&format!(
        "Engine starting: clip {} s, ring video {:.0} MB + audio {:.1} MB (adaptive to bitrate/resolution/FPS), audio {} kbit/s",
        config.clip_seconds,
        config.video_ring_bytes().min(MAX_VIDEO_RING_BYTES) as f64 / (1024.0 * 1024.0),
        config.audio_ring_bytes() as f64 / (1024.0 * 1024.0),
        config.audio_bitrate_kbps
    ));
    set_status(status, |s| {
                                                    s.state = "Starting ...".to_string();
        s.capture = "starting ...".to_string();
    });

    let shot = ShotControl::new();
    let mut paused = false;
    let mut video: Option<VideoPipeline> = None;
    let mut audio: Option<AudioState> = None;
    let mut long: Option<LongRec> = None;
    let mut long_control = LongControl::default();
    let mut pending_bookmark = false;
    let mut long_gen: u32 = 100_000;
    let mut last_game: Option<String> = None;
    let mut next_game_check = Instant::now() + Duration::from_secs(5);
    let mut avc: Option<AvcConfig> = None;
    // SPS/PPS of the frames already in the ring while the encoder restarts
    // for an overlay/cursor change (the ring is kept across that restart).
    let mut kept_avc: Option<AvcConfig> = None;
    let mut fallback: Option<ClipFallback> = None;
    let mut pending_saves: VecDeque<(Option<u32>, Instant)> = VecDeque::new();
    // Time of the last accepted Save event: a second press inside the debounce
    // window is a double tap, not a wish for a second copy of the same clip.
    let mut last_save_event: Option<Instant> = None;
    let mut last_video_byte_pruned: u64 = 0;
    // One growing episode of the video ring limit: last growth time, steps,
    // top MB, encoder Mbit/s, retention s. One WARN at the first step, one
    // INFO when it settles (no growth for 700 ms) instead of a WARN per step.
    let mut ring_grow_episode: Option<(Instant, u64, f64, f64, f64)> = None;
    let mut shutting_down = false;
    // State of the per-game override scene: "off" | "session" | "clips".
    let mut scene: String;
    let mut rule_session = false;
    let mut rule_session_key: Option<(Option<String>, String)> = None;
    let mut screenshot_note: Option<String> = None;
    let mut screenshot_game: Option<String> = None;
    let mut scene_quality: Option<(String, String, u32, u32)>;
    let needs_game_check = |cfg: &Config| {
        cfg.game_detection && (cfg.game_mode == "games" || !cfg.custom_games.is_empty())
    };
    if needs_game_check(&config) && !config.custom_games.is_empty() {
        next_game_check = Instant::now();
    }

    if config.game_mode == "games" && config.game_detection {
        match crate::game::detect() {
            Some(g) => {
                log::info(&format!("Game detected: {} ({})", g.name, g.exe));
                last_game = Some(g.name);
                let v = VideoPipeline::start(&config, tx.clone(), video_gen, shot.clone(), status.clone())
                    .context("video pipeline could not be started")?;
                set_status(status, |s| {
                    s.capture = format!(
                        "{}x{} -> {}x{} @ max. {} fps",
                        v.source_width, v.source_height, v.width, v.height, v.fps
                    );
                    s.encoder = format!(
                        "waiting ({} kbit/s)",
                        config.bitrate_bps(v.width, v.height) / 1000
                    );
                });
                video = Some(v);
                audio = Some(start_audio_state(
                    &config,
                    tx.clone(),
                    volumes.clone(),
                    audio_gen,
                    status,
                ));
            }
            None => {
                log::info("Game detection: no game active, capture waits (encoder idle).");
                paused = true;
                set_status(status, |s| {
                    s.state = "Paused".to_string();
                    s.capture = "paused".to_string();
                    s.encoder = "-".to_string();
                    s.audio = "paused".to_string();
                    s.message = "No game active. Capture is paused.".to_string();
                });
            }
        }
    } else {
        let v = VideoPipeline::start(&config, tx.clone(), video_gen, shot.clone(), status.clone())
            .context("video pipeline could not be started")?;
        set_status(status, |s| {
            s.capture = format!(
                "{}x{} -> {}x{} @ max. {} fps",
                v.source_width, v.source_height, v.width, v.height, v.fps
            );
            s.encoder = format!(
                "waiting ({} kbit/s)",
                config.bitrate_bps(v.width, v.height) / 1000
            );
        });
        video = Some(v);
        audio = Some(start_audio_state(
            &config,
            tx.clone(),
            volumes.clone(),
            audio_gen,
            status,
        ));
    }

    // Scene state matches the pipelines that are already running.
    scene = if long.is_some() {
        "session".to_string()
    } else if video.is_some() {
        "clips".to_string()
    } else {
        "off".to_string()
    };
    scene_quality = Some((
        config.quality.clone(),
        config.resolution.clone(),
        config.fps,
        config.bitrate_kbps,
    ));

    // --- Event loop ---
    loop {
        // The bridge rings are only needed until the new ring holds a full
        // clip. This is the only place that releases them when the new ring
        // is full; the fallback slot is freed right away, no copy stays.
        if fallback.is_some()
            && video.is_some()
            && avc.is_some()
            && should_release_fallback(
                false,
                video_ring.covers_clip(config.max_clip_seconds() as i64 * 10_000_000),
            )
        {
            release_bridge(&mut fallback, BridgeRelease::NewRingFull);
        }
        // Game detection: at most every 5 s, inside the existing engine thread
        // (no extra timer or thread). Used for "Only in games" and per-game rules.
        if needs_game_check(&config) && Instant::now() >= next_game_check {
            next_game_check = Instant::now() + Duration::from_secs(5);
            let found = crate::game::detect();
            let game_name = found.as_ref().map(|g| g.name.clone());
            let game_exe = found.as_ref().map(|g| g.exe.clone());
            if last_game != game_name {
                match &found {
                    Some(g) => log::info(&format!("Game detected: {} ({})", g.name, g.exe)),
                    None => {
                        if last_game.is_some() {
                            log::info("Game ended.");
                        }
                    }
                }
                set_status(status, |s| s.game = game_name.clone());
                last_game = game_name.clone();
            }
            let rule = game_exe
                .as_deref()
                .and_then(|e| config.game_rule(e))
                .cloned();
            let desired = match &rule {
                Some(r) => r.mode.clone(),
                None => {
                    if config.game_mode == "games" && found.is_none() {
                        "off".to_string()
                    } else {
                        "clips".to_string()
                    }
                }
            };
            let eff = match &rule {
                Some(r) => config.for_game(r),
                None => config.clone(),
            };
            let eff_key = (
                eff.quality.clone(),
                eff.resolution.clone(),
                eff.fps,
                eff.bitrate_kbps,
            );
            let quality_changed = scene_quality.as_ref() != Some(&eff_key);
            let scene_changed = desired != scene;
            if scene_changed || quality_changed {
                match desired.as_str() {
                    "off" => {
                        if rule_session {
                            if let Some(l) = long.take() {
                                long_control.reset();
                                finalize_long(l, &config, status);
                            }
                            rule_session = false;
                            rule_session_key = None;
                        }
                        if video.is_some() || audio.is_some() {
                            log::info("Scene: capture paused.");
                            if let Some(v) = video.take() {
                                v.stop();
                            }
                            if let Some(a) = audio.take() {
                                a.stop();
                            }
                            video_ring.clear();
                            audio_ring.clear();
                            audio_mic_ring.clear();
                            avc = None;
                            kept_avc = None;
                            release_bridge(
                                &mut fallback,
                                BridgeRelease::Reset("capture paused"),
                            );
                            update_buffer_status(
                                status,
                                &video_ring,
                                &audio_ring,
                                &audio_mic_ring,
                                fallback.as_ref().map(|f| f.rings.bytes()).unwrap_or(0),
                            );
                            paused = true;
                            set_status(status, |s| {
                                s.state = "Paused".to_string();
                                s.capture = "paused".to_string();
                                s.encoder = "-".to_string();
                                s.audio = "paused".to_string();
                                s.mic_stats = None;
                                s.message = "No game active. Capture is paused.".to_string();
                            });
                        }
                    }
                    "session" => {
                        if long.is_none() && long_control.begin() {
                            // State first: the recording counts as running
                            // before the pipelines start, so a Bookmark right
                            // after the start is accepted.
                            set_status(status, |s| {
                                s.state = "Starting ...".to_string();
                                s.long_recording = true;
                                s.message = "Game session recording ...".to_string();
                                s.error = None;
                            });
                            if let Some(v) = video.take() {
                                v.stop();
                            }
                            if let Some(a) = audio.take() {
                                a.stop();
                            }
                            video_ring.clear();
                            audio_ring.clear();
                            audio_mic_ring.clear();
                            avc = None;
                            kept_avc = None;
                            release_bridge(
                                &mut fallback,
                                BridgeRelease::Reset("long recording started"),
                            );
                            update_buffer_status(
                                status,
                                &video_ring,
                                &audio_ring,
                                &audio_mic_ring,
                                fallback.as_ref().map(|f| f.rings.bytes()).unwrap_or(0),
                            );
                            long_gen = long_gen.wrapping_add(2).max(1);
                            let l_vg = long_gen;
                            let l_ag = long_gen.wrapping_add(1).max(1);
                            match VideoPipeline::start(&eff, tx.clone(), l_vg, shot.clone(), status.clone()) {
                                Ok(v) => {
                                    let width = v.width;
                                    let height = v.height;
                                    let fps = v.fps;
                                    let audio_state = start_audio_state(
                                        &eff,
                                        tx.clone(),
                                        volumes.clone(),
                                        l_ag,
                                        status,
                                    );
                                    log::info(&format!(
                                        "Game session recording started: {}x{} @ max. {} fps",
                                        width, height, fps
                                    ));
                                    let session_id = match &rule_session_key {
                                        Some((g, id)) if g == &game_name => id.clone(),
                                        _ => {
                                            let id = new_long_session_id();
                                            rule_session_key = Some((game_name.clone(), id.clone()));
                                            id
                                        }
                                    };
                                    match LongSpool::create() {
                                        Ok(spool) => {
                                            long = Some(LongRec::new(
                                                v,
                                                audio_state,
                                                spool,
                                                l_vg,
                                                l_ag,
                                                game_name.clone(),
                                                session_id,
                                            ));
                                            long_control.activate();
                                            if let Some(l) = long.as_mut() {
                                                if pending_bookmark {
                                                    pending_bookmark = false;
                                                    add_bookmark(l, status);
                                                }
                                            }
                                            rule_session = true;
                                            paused = false;
                                        }
                                        Err(e) => {
                                            log::error(&format!(
                                                "Long recording spool could not be created: {e:#}"
                                            ));
                                            audio_state.stop();
                                            v.stop();
                                            long_control.reset();
                                            let msg = "Long recording could not start: the temp folder is not writable. Nothing was saved.".to_string();
                                            set_status(status, |s| {
                                                s.long_recording = false;
                                                s.message = msg.clone();
                                                s.error = Some(msg);
                                            });
                                        }
                                    }
                                }
                                Err(e) => {
                                    long_control.reset();
                                    log::error(&format!("Session recording could not start: {e:#}"));
                                    let msg = "Long recording could not start. Try again.".to_string();
                                    set_status(status, |s| {
                                        s.long_recording = false;
                                        s.last_kind = "error".to_string();
                                        s.error = Some(msg.clone());
                                        s.message = msg;
                                    });
                                }
                            }
                        }
                    }
                    _ => {
                        if rule_session {
                            if let Some(l) = long.take() {
                                long_control.reset();
                                finalize_long(l, &config, status);
                            }
                            rule_session = false;
                            rule_session_key = None;
                        }
                        if video.is_none() || paused || quality_changed {
                            if let Some(v) = video.take() {
                                v.stop();
                            }
                            if let Some(a) = audio.take() {
                                a.stop();
                            }
                            video_ring.clear();
                            audio_ring.clear();
                            audio_mic_ring.clear();
                            avc = None;
                            kept_avc = None;
                            release_bridge(
                                &mut fallback,
                                BridgeRelease::Reset("capture restarted"),
                            );
                            update_buffer_status(
                                status,
                                &video_ring,
                                &audio_ring,
                                &audio_mic_ring,
                                fallback.as_ref().map(|f| f.rings.bytes()).unwrap_or(0),
                            );
                            video_gen = video_gen.wrapping_add(1).max(1);
                            match VideoPipeline::start(&eff, tx.clone(), video_gen, shot.clone(), status.clone()) {
                                Ok(v) => {
                                    log::info("Capture started (game scene).");
                                    paused = false;
                                    set_status(status, |s| {
                                        s.state = "Starting ...".to_string();
                                        s.error = None;
                                        s.capture = format!(
                                            "{}x{} -> {}x{} @ max. {} fps",
                                            v.source_width, v.source_height, v.width, v.height, eff.fps
                                        );
                                        s.encoder = format!(
                                            "waiting ({} kbit/s)",
                                            eff.bitrate_bps(v.width, v.height) / 1000
                                        );
                                        s.message = "Applying settings ...".to_string();
                                    });
                                    video = Some(v);
                                    audio_gen = audio_gen.wrapping_add(1).max(1);
                                    audio = Some(start_audio_state(
                                        &eff,
                                        tx.clone(),
                                        volumes.clone(),
                                        audio_gen,
                                        status,
                                    ));
                                }
                                Err(e) => {
                                    log::error(&format!("Video start failed: {e:#}"));
                                    let msg = "Recording could not start. Check Settings → Recorder Settings.".to_string();
                                    set_status(status, |s| {
                                        s.state = "Error".to_string();
                                        s.error = Some(msg.clone());
                                        s.message = msg;
                                    });
                                }
                            }
                        }
                    }
                }
                scene = desired;
                scene_quality = Some(eff_key);
            }
        }

        // A save requested while the encoder restarts waits briefly for the
        // new pipeline and its first keyframe instead of failing silently.
        if let Some((seconds, deadline)) = pending_saves.front().copied() {
            if !config.clips_enabled {
                pending_saves.pop_front();
                set_status(status, |s| {
                    s.message = "Clip capture is turned off.".to_string();
                });
            } else {
                let secs = seconds.unwrap_or(config.clip_seconds);
                let want = secs as i64 * 10_000_000;
                let fallback_ready = fallback.as_ref().is_some_and(|f| f.covers(secs));
                let primary_ready = video.is_some()
                    && avc.is_some()
                    && video_ring.covers_clip(want);
                if fallback_ready {
                    pending_saves.pop_front();
                    if let Some(f) = fallback.as_ref() {
                        if let Some((ring, audio_ring)) = f.rings.pair() {
                            handle_save(
                                &config,
                                ring,
                                audio_ring,
                                f.rings.audio_mic(),
                                Some(&f.avc),
                                f.width,
                                f.height,
                                f.fps,
                                audio.as_ref(),
                                status,
                                secs,
                                &shot,
                                video.as_ref().map(|v| v.flow.as_ref()),
                            );
                        }
                    }
                    if should_release_fallback(true, false) {
                        release_bridge(&mut fallback, BridgeRelease::AfterBridgeSave);
                    }
                } else if primary_ready {
                    pending_saves.pop_front();
                    if let Some(v) = video.as_ref() {
                        handle_save(
                            &config,
                            &video_ring,
                            &audio_ring,
                            Some(&audio_mic_ring),
                            avc.as_ref(),
                            v.width,
                            v.height,
                            v.fps,
                            audio.as_ref(),
                            status,
                            secs,
                            &shot,
                            video.as_ref().map(|v| v.flow.as_ref()),
                        );
                    }
                } else if video.is_none() && paused {
                    pending_saves.pop_front();
                    set_status(status, |s| {
                        s.message = "Cannot save: capture is paused.".to_string();
                    });
                } else if Instant::now() >= deadline {
                    pending_saves.pop_front();
                    if let Some(v) = video.as_ref() {
                        handle_save(
                            &config,
                            &video_ring,
                            &audio_ring,
                            Some(&audio_mic_ring),
                            avc.as_ref(),
                            v.width,
                            v.height,
                            v.fps,
                            audio.as_ref(),
                            status,
                            secs,
                            &shot,
                            video.as_ref().map(|v| v.flow.as_ref()),
                        );
                    } else {
                        set_status(status, |s| {
                            s.message = "Cannot save: capture is paused.".to_string();
                        });
                    }
                }
            }
        }

        let wait = if !pending_saves.is_empty() {
            Some(Duration::from_millis(25))
        } else if needs_game_check(&config) {
            Some(
                next_game_check
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(20)),
            )
        } else {
            None
        };
        let event = match wait {
            Some(wait) => match rx.recv_timeout(wait) {
                Ok(ev) => ev,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(ev) => ev,
                Err(_) => break,
            },
        };
        match event {
            EngineEvent::VideoReady {
                generation,
                label,
                config: cfg,
                reset,
            } => {
                if generation != video_gen {
                    if let Some(l) = long.as_mut() {
                        if generation == l.video_gen {
                            let first = l.avc.is_none();
                            if let Some(c) = cfg {
                                l.avc = Some(c);
                            }
                            if first && l.avc.is_some() {
                                log::info(&format!("Long recording: encoder ready ({label})."));
                            }
                        }
                    }
                    continue;
                }
                if reset {
                    kept_avc = None;
                    // Keep the old rings as a bridge, so a clip saved right
                    // after an encoder restart still has the full length.
                    let dims = video.as_ref().map(|v| (v.width, v.height, v.fps));
                    install_bridge_from_rings(
                        &config,
                        &mut video_ring,
                        &mut audio_ring,
                        &mut audio_mic_ring,
                        &mut avc,
                        dims,
                        &mut fallback,
                    );
                } else if let Some(new_cfg) = &cfg {
                    if let Some(old_kept) = kept_avc.take() {
                        if old_kept != *new_cfg {
                            // The restarted encoder reports different SPS/PPS:
                            // kept frames must not mix with the new stream.
                            log::warn("Encoder reports different SPS/PPS after the restart; the kept ring is dropped");
                            video_ring.clear();
                        }
                    }
                    if avc.as_ref().is_some_and(|old| old != new_cfg) {
                        // SPS/PPS changed: old packets must not mix with new
                        // video, but the old ring stays usable as a bridge.
                        let dims = video.as_ref().map(|v| (v.width, v.height, v.fps));
                        install_bridge_from_rings(
                            &config,
                            &mut video_ring,
                            &mut audio_ring,
                            &mut audio_mic_ring,
                            &mut avc,
                            dims,
                            &mut fallback,
                        );
                    }
                }
                if let Some(c) = cfg {
                    avc = Some(c);
                }
                set_status(status, |s| {
                    s.encoder = label;
                    if s.error.is_some() && s.state == "Error" {
                        s.error = None;
                    }
                });
            }
            EngineEvent::VideoPacket { generation, sample } => {
                if generation != video_gen {
                    if let Some(l) = long.as_mut() {
                        if generation == l.video_gen {
                            if l.start_pts.is_none() {
                                l.start_pts = Some(sample.pts);
                            }
                            l.end_pts = sample.pts.saturating_add(sample.duration);
                            l.store_video(&sample);
                        }
                    }
                    // Spool write failed (for example disk full): stop the long
                    // recording now and discard it with an honest message.
                    if long.as_ref().is_some_and(|l| l.spool_error.is_some()) {
                        if let Some(l) = long.take() {
                            log::info("Stopping long recording ...");
                            long_control.reset();
                            finalize_long(l, &config, status);
                        }
                    }
                    continue;
                }
                video_ring.push(sample);
                // Hardware encoders can write far more data than the configured
                // bitrate. If the RAM limit starts to cut the ring below the
                // clip length, grow it to the measured data rate so a clip is
                // never silently shortened by memory.
                let pruned = video_ring.byte_pruned();
                if pruned != last_video_byte_pruned {
                    last_video_byte_pruned = pruned;
                    if let (Some(limit), Some(oldest), Some(newest)) = (
                        video_ring.max_bytes(),
                        video_ring.oldest_pts(),
                        video_ring.newest_pts(),
                    ) {
                        let span = newest.saturating_sub(oldest);
                        if span > 0 {
                            let bytes_per_s =
                                video_ring.bytes() as f64 / (span as f64 / 10_000_000.0);
                            let retention_s = config.video_retention_100ns() as f64 / 10_000_000.0;
                            // Exact measured bitrate x retention, no extra reserve.
                            let need = (bytes_per_s * retention_s).ceil() as usize;
                            let target = need.max(limit.saturating_add(1));
                            let new_limit = target.min(MAX_VIDEO_RING_BYTES);
                            let mbps = bytes_per_s * 8.0 / 1_000_000.0;
                            if new_limit > limit {
                                video_ring.set_max_bytes(Some(new_limit));
                                let first = ring_grow_episode.is_none();
                                let steps = ring_grow_episode.map_or(1, |e| e.1 + 1);
                                ring_grow_episode = Some((
                                                                        Instant::now(),
                                    steps,
                                    new_limit as f64 / (1024.0 * 1024.0),
                                    mbps,
                                    retention_s,
                                ));
                                if first {
                                    log::warn(&format!(
                                        "Ring buffer memory limit increased to {:.0} MB: encoder writes {:.1} Mbit/s, needed for {:.0} s at this resolution/FPS. This keeps the full clip length.",
                                        new_limit as f64 / (1024.0 * 1024.0),
                                        mbps,
                                        retention_s
                                    ));
                                }
                            }
                        }
                    }
                }
                // Close a finished growth episode with one summary line: no
                // growth step for 700 ms. Checked on every event, not only when
                // the ring prunes again, so the line also appears when the new
                // limit simply holds.
                if let Some((last_grow, steps, top_mb, wsp_mbps, wsp_ret)) = ring_grow_episode {
                    if last_grow.elapsed() >= Duration::from_millis(700) {
                        ring_grow_episode = None;
                        log::info(&format!(
                            "Ring buffer memory limit settled at {:.0} MB after {} growth step(s): encoder writes {:.1} Mbit/s, needed for {:.0} s at this resolution/FPS. The full clip length stays covered.",
                            top_mb, steps, wsp_mbps, wsp_ret
                        ));
                    }
                }
                // The bridge rings are released at the top of the event loop
                // by the one owner action (release_bridge), never here.
                update_buffer_status(
                    status,
                    &video_ring,
                    &audio_ring,
                    &audio_mic_ring,
                    fallback.as_ref().map(|f| f.rings.bytes()).unwrap_or(0),
                );
            }
            EngineEvent::AudioPacket {
                generation,
                sample,
                track,
            } => {
                if generation != audio_gen {
                    if let Some(l) = long.as_mut() {
                        if generation == l.audio_gen_id {
                            l.store_audio(track, &sample);
                        }
                    }
                    if long.as_ref().is_some_and(|l| l.spool_error.is_some()) {
                        if let Some(l) = long.take() {
                            log::info("Stopping long recording ...");
                            long_control.reset();
                            finalize_long(l, &config, status);
                        }
                    }
                    continue;
                }
                if track == crate::encoder::AUDIO_TRACK_MIC {
                    audio_mic_ring.push(sample);
                } else {
                    audio_ring.push(sample);
                }
                update_buffer_status(
                    status,
                    &video_ring,
                    &audio_ring,
                    &audio_mic_ring,
                    fallback.as_ref().map(|f| f.rings.bytes()).unwrap_or(0),
                );
            }
            EngineEvent::VideoFatal { generation, message } => {
                if generation != video_gen {
                    let is_long = long.as_ref().is_some_and(|l| l.video_gen == generation);
                    if is_long {
                        log::error(&format!("Long recording: encoder error: {message}"));
                        if let Some(l) = long.take() {
                            long_control.reset();
                            finalize_long(l, &config, status);
                        }
                    }
                    continue;
                }
                log::error(&format!("Video encoder: {message}"));
                let msg = "Recording stopped because the encoder failed. Try again or choose CPU in Settings → Quality.".to_string();
                set_status(status, |s| {
                    s.encoder = "Error".to_string();
                    s.state = "Error".to_string();
                    s.error = Some(msg.clone());
                    s.message = msg;
                });
            }
            EngineEvent::AudioUnavailable { generation, message } => {
                if generation != audio_gen {
                    continue;
                }
                log::warn(&format!(
                    "Audio: {message} -> audio track missing in the clip (no PC audio and no microphone)."
                ));
                audio_ring.clear();
                audio_mic_ring.clear();
                set_status(status, |s| {
                    s.audio = "Audio unavailable. Check the microphone and audio settings.".to_string();
                });
                if let Some(a) = audio.as_mut() {
                    if let Some(p) = a.pipeline.take() {
                        p.stop();
                    }
                    if let Some(w) = a.worker.take() {
                        let _ = w.join();
                    }
                }
            }
            EngineEvent::CaptureStarted {
                generation,
                source_width,
                source_height,
                width,
                height,
                fps,
            } => {
                if generation != video_gen {
                    continue;
                }
                let fps = fps.max(1);
                let hint = recording_hint(&config.hotkey, config.clip_seconds);
                set_status(status, |s| {
                    s.capture =
                        format!("{source_width}x{source_height} -> {width}x{height} @ max. {fps} fps");
                    if s.state == "Starting ..." {
                        s.state = "Recording".to_string();
                        s.error = None;
                    }
                    s.message = match &s.video_note {
                        Some(note) => format!("{note} {hint}"),
                        None => hint,
                    };
                });
            }
            EngineEvent::CaptureError { generation, message } => {
                if generation != video_gen {
                    continue;
                }
                log::error(&format!("Capture: {message}"));
                let msg = "Capture stopped. Try again or restart saintclip.".to_string();
                set_status(status, |s| {
                    s.state = "Error".to_string();
                    s.error = Some(msg.clone());
                    s.message = msg;
                });
            }
            EngineEvent::Save { seconds } => {
                if seconds.is_none()
                    && last_save_event.is_some_and(|t| {
                        t.elapsed() < Duration::from_millis(SAVE_DEBOUNCE_MS)
                    })
                {
                    log::info(&format!(
                        "Clip save ignored: previous save was less than {} ms ago (hotkey double tap)",
                        SAVE_DEBOUNCE_MS
                    ));
                } else if !config.clips_enabled {
                    set_status(status, |s| {
                        s.message = "Clip capture is turned off.".to_string();
                    });
                } else {
                    last_save_event = Some(Instant::now());
                    let secs = seconds.unwrap_or(config.clip_seconds);
                    let want = secs as i64 * 10_000_000;
                    let fallback_ready = fallback.as_ref().is_some_and(|f| f.covers(secs));
                    let primary_full = video.is_some()
                        && avc.is_some()
                        && video_ring.covers_clip(want);
                    if primary_full {
                        if let Some(v) = video.as_ref() {
                            handle_save(
                                &config,
                                &video_ring,
                                &audio_ring,
                                Some(&audio_mic_ring),
                                avc.as_ref(),
                                v.width,
                                v.height,
                                v.fps,
                                audio.as_ref(),
                                status,
                                secs,
                                &shot,
                                video.as_ref().map(|v| v.flow.as_ref()),
                            );
                        }
                    } else if fallback_ready {
                        if let Some(f) = fallback.as_ref() {
                            if let Some((ring, audio_ring)) = f.rings.pair() {
                                log::info("Using the previous ring buffer to keep the full clip length");
                                handle_save(
                                    &config,
                                    ring,
                                    audio_ring,
                                    f.rings.audio_mic(),
                                    Some(&f.avc),
                                    f.width,
                                    f.height,
                                    f.fps,
                                    audio.as_ref(),
                                    status,
                                    secs,
                                    &shot,
                                    video.as_ref().map(|v| v.flow.as_ref()),
                                );
                            }
                        }
                        if should_release_fallback(true, false) {
                            release_bridge(&mut fallback, BridgeRelease::AfterBridgeSave);
                        }
                    } else if let Some(v) = video.as_ref() {
                        let ready = avc.is_some()
                            && video_ring.find_clip(want).is_some();
                        if ready {
                            handle_save(
                                &config,
                                &video_ring,
                                &audio_ring,
                                Some(&audio_mic_ring),
                                avc.as_ref(),
                                v.width,
                                v.height,
                                v.fps,
                                audio.as_ref(),
                                status,
                                secs,
                                &shot,
                                video.as_ref().map(|v| v.flow.as_ref()),
                            );
                        } else {
                            if pending_saves.is_empty() {
                                log::info("Waiting for encoder restart before recording");
                                set_status(status, |s| {
                                    s.message =
                                        "Waiting for encoder restart before recording ...".to_string();
                                });
                            }
                            pending_saves.push_back((
                                seconds,
                                Instant::now() + Duration::from_millis(2000),
                            ));
                        }
                    } else {
                        set_status(status, |s| {
                            s.message = "Cannot save: capture is paused.".to_string();
                        });
                    }
                }
            }
            EngineEvent::Screenshot => {
                if let Some(v) = video.as_ref() {
                    let game_at_shot = detect_auto_tag();
                    let (dir, note) = config.resolve_target_dir_for(game_at_shot.as_deref());
                    if let Some(note) = &note {
                        log::warn(&format!("Screenshot folder fallback: {note}"));
                    }
                    let _ = std::fs::create_dir_all(&dir);
                    screenshot_note = note;
                    screenshot_game = game_at_shot;
                    let path = crate::screenshot::unique_png_path(&dir, SystemTime::now());
                    log::info(&format!("Screenshot requested: {}", path.display()));
                    v.shot.request(path);
                    set_status(status, |s| s.message = "Screenshot ...".to_string());
                } else {
                    set_status(status, |s| {
                        s.message = "Cannot take a screenshot: capture is paused.".to_string();
                    });
                }
            }
            EngineEvent::ScreenshotSaved { path } => {
                log::info(&format!("Screenshot saved: {}", path.display()));
                storage::enforce_limit(&config);
                let game_at_save = screenshot_game.take();
                set_status(status, |s| {
                    s.last_clip = Some(path.clone());
                    s.clip_count = s.clip_count.saturating_add(1);
                    s.last_kind = "screenshot".to_string();
                    s.last_game = game_at_save;
                    s.last_session_id = None;
                    s.message = match &screenshot_note {
                        Some(note) => format!("Screenshot saved: {note}"),
                        None => "Screenshot saved".to_string(),
                    };
                    s.error = None;
                });
            }
            EngineEvent::ScreenshotFailed { message } => {
                log::error(&format!("Screenshot failed: {message}"));
                let msg = "Could not save the screenshot. Try again.".to_string();
                set_status(status, |s| {
                    s.last_kind = "error".to_string();
                    s.message = msg.clone();
                    s.error = Some(msg);
                });
            }
            EngineEvent::LongToggle => {
                if let Some(l) = long.take() {
                    long_control.reset();
                    log::info("Stopping long recording ...");
                    finalize_long(l, &config, status);
                } else if long_control.begin() {
                    // State first: the long recording counts as running before
                    // the pipelines start, so a fast Bookmark is accepted.
                    set_status(status, |s| {
                        s.long_recording = true;
                        s.message = "Long recording starting ...".to_string();
                        s.error = None;
                    });
                    long_gen = long_gen.wrapping_add(2).max(1);
                    let l_vg = long_gen;
                    let l_ag = long_gen.wrapping_add(1).max(1);
                    match VideoPipeline::start(&config, tx.clone(), l_vg, shot.clone(), status.clone()) {
                        Ok(v) => {
                            let width = v.width;
                            let height = v.height;
                            let fps = v.fps;
                            let audio_state = start_audio_state(
                                &config,
                                tx.clone(),
                                volumes.clone(),
                                l_ag,
                                status,
                            );
                            log::info(&format!(
                                "Long recording started (normal file, no ring buffer): {}x{} @ max. {} fps",
                                width, height, fps
                            ));
                            match LongSpool::create() {
                                Ok(spool) => {
                                    long = Some(LongRec::new(
                                        v,
                                        audio_state,
                                        spool,
                                        l_vg,
                                        l_ag,
                                        detect_auto_tag(),
                                        new_long_session_id(),
                                    ));
                                    long_control.activate();
                                    if let Some(l) = long.as_mut() {
                                        if pending_bookmark {
                                            pending_bookmark = false;
                                            add_bookmark(l, status);
                                        }
                                    }
                                    set_status(status, |s| {
                                        s.long_recording = true;
                                        s.message = "Long recording running ...".to_string();
                                        s.error = None;
                                    });
                                }
                                Err(e) => {
                                    log::error(&format!(
                                        "Long recording spool could not be created: {e:#}"
                                    ));
                                    audio_state.stop();
                                    v.stop();
                                    long_control.reset();
                                    let msg = "Long recording could not start: the temp folder is not writable. Nothing was saved.".to_string();
                                    set_status(status, |s| {
                                        s.long_recording = false;
                                        s.message = msg.clone();
                                        s.error = Some(msg);
                                    });
                                }
                            }
                        }
                        Err(e) => {
                            long_control.reset();
                            log::error(&format!("Long recording could not start: {e:#}"));
                            let msg = "Long recording could not start. Try again.".to_string();
                            set_status(status, |s| {
                                s.long_recording = false;
                                s.message = msg.clone();
                                s.error = Some(msg);
                            });
                        }
                    }
                }
            }
            EngineEvent::Bookmark => {
                if long_control.accepts_bookmark() {
                    if let Some(l) = long.as_mut() {
                        add_bookmark(l, status);
                    } else {
                        // State says "starting" (pipelines are being created).
                        // Keep the mark and set it once the recording runs.
                        pending_bookmark = true;
                        set_status(status, |s| {
                            s.message = "Bookmark noted; long recording is starting.".to_string();
                        });
                    }
                } else {
                    set_status(status, |s| {
                        s.message = "Bookmark works only during a long recording".to_string();
                    });
                }
            }
            EngineEvent::GameToggle => {
                if config.game_mode != "toggle" {
                    set_status(status, |s| {
                        s.message = "The toggle hotkey works only in \"Hotkey on/off\" mode.".to_string();
                    });
                } else if hotkey_action(video.is_some(), paused) == HotkeyAction::Pause {
                    log::info("Recording paused by hotkey.");
                    if let Some(v) = video.take() {
                        v.stop();
                    }
                    if let Some(a) = audio.take() {
                        a.stop();
                    }
                    video_ring.clear();
                    audio_ring.clear();
                    audio_mic_ring.clear();
                    avc = None;
                    kept_avc = None;
                    release_bridge(
                        &mut fallback,
                        BridgeRelease::Reset("recording paused by hotkey"),
                    );
                    update_buffer_status(
                        status,
                        &video_ring,
                        &audio_ring,
                        &audio_mic_ring,
                        fallback.as_ref().map(|f| f.rings.bytes()).unwrap_or(0),
                    );
                    paused = true;
                    set_status(status, |s| {
                        s.state = "Paused".to_string();
                        s.capture = "paused".to_string();
                        s.encoder = "-".to_string();
                        s.audio = "paused".to_string();
                        s.message = "Recording paused (hotkey).".to_string();
                    });
                } else {
                    log::info("Recording resumed by hotkey.");
                    video_ring.clear();
                    audio_ring.clear();
                    audio_mic_ring.clear();
                    avc = None;
                    kept_avc = None;
                    release_bridge(
                        &mut fallback,
                        BridgeRelease::Reset("recording resumed by hotkey"),
                    );
                    update_buffer_status(
                        status,
                        &video_ring,
                        &audio_ring,
                        &audio_mic_ring,
                        fallback.as_ref().map(|f| f.rings.bytes()).unwrap_or(0),
                    );
                    video_gen = video_gen.wrapping_add(1).max(1);
                    match VideoPipeline::start(&config, tx.clone(), video_gen, shot.clone(), status.clone()) {
                        Ok(v) => {
                            paused = false;
                            set_status(status, |s| {
                                s.state = "Starting ...".to_string();
                                s.error = None;
                                s.capture = format!(
                                    "{}x{} -> {}x{} @ max. {} fps",
                                    v.source_width, v.source_height, v.width, v.height, v.fps
                                );
                                s.encoder = format!(
                                    "waiting ({} kbit/s)",
                                    config.bitrate_bps(v.width, v.height) / 1000
                                );
                                s.message = "Recording resumed.".to_string();
                            });
                            video = Some(v);
                            audio_gen = audio_gen.wrapping_add(1).max(1);
                            audio = Some(start_audio_state(
                                &config,
                                tx.clone(),
                                volumes.clone(),
                                audio_gen,
                                status,
                            ));
                        }
                        Err(e) => {
                            log::error(&format!("Video start failed: {e:#}"));
                            let msg = "Recording could not start. Check Settings → Recorder Settings.".to_string();
                            set_status(status, |s| {
                                s.state = "Error".to_string();
                                s.error = Some(msg.clone());
                                s.message = msg;
                            });
                        }
                    }
                }
            }
            EngineEvent::UpdateConfig(new_cfg) => {
                let mut new = *new_cfg;
                new.sanitize();
                if new == config {
                    continue;
                }
                let video_changed = new.monitor != config.monitor
                    || new.resolution != config.resolution
                    || new.aspect_ratio != config.aspect_ratio
                    || new.fps != config.fps
                    || new.encoder != config.encoder
                    || new.quality != config.quality
                    || new.bitrate_kbps != config.bitrate_kbps
                    || new.capture_cursor != config.capture_cursor
                    || new.webcam_overlay != config.webcam_overlay
                    || new.webcam_device != config.webcam_device
                    || new.webcam_size != config.webcam_size
                    || new.webcam_corner != config.webcam_corner
                    || new.webcam_mirror != config.webcam_mirror
                    || new.input_overlay != config.input_overlay
                    || new.input_position != config.input_position
                    || new.input_size != config.input_size
                    || new.input_keys != config.input_keys
                    || new.input_mouse != config.input_mouse;
                let wants_app_mode = |cfg: &Config| {
                    cfg.audio_mode == "apps"
                        || cfg.app_volumes.iter().any(|a| {
                            (a.volume - 1.0).abs() > 0.001 && !a.name.trim().is_empty()
                        })
                };
                let audio_changed = new.microphone != config.microphone
                    || new.microphone_audio_enabled != config.microphone_audio_enabled
                    || new.audio_mode != config.audio_mode
                    || wants_app_mode(&new) != wants_app_mode(&config)
                    || new.audio_bitrate_kbps != config.audio_bitrate_kbps
                    || new.audio_mono != config.audio_mono
                    || new.separate_audio_tracks != config.separate_audio_tracks
                    || new.ptt_enabled != config.ptt_enabled
                    || new.noise_suppression != config.noise_suppression;
                // Only a mono/stereo change makes old audio frames unusable.
                // Enabling separate tracks keeps the old audio ring as a
                // bridge for the game track, so the first clip is not silent
                // or short while the new audio pipeline starts.
                let channels_changed = new.audio_mono != config.audio_mono;
                let only_separate_changed = new.separate_audio_tracks
                    != config.separate_audio_tracks
                    && !channels_changed
                    && new.microphone == config.microphone
                    && new.microphone_audio_enabled == config.microphone_audio_enabled
                    && new.audio_mode == config.audio_mode
                    && wants_app_mode(&new) == wants_app_mode(&config)
                    && new.audio_bitrate_kbps == config.audio_bitrate_kbps
                    && new.ptt_enabled == config.ptt_enabled
                    && new.noise_suppression == config.noise_suppression;
                let mode_changed = new.game_mode != config.game_mode
                    || new.game_detection != config.game_detection
                    || new.custom_games != config.custom_games;
                // Same encoder format, only the capture overlay or cursor
                // changed: the encoder restarts with the same parameters, so
                // the ring can keep its packets.
                let format_same = new.monitor == config.monitor
                    && new.resolution == config.resolution
                    && new.aspect_ratio == config.aspect_ratio
                    && new.fps == config.fps
                    && new.encoder == config.encoder
                    && new.quality == config.quality
                    && new.bitrate_kbps == config.bitrate_kbps;
                if video_changed
                    || audio_changed
                    || mode_changed
                    || new.hotkey != config.hotkey
                    || new.save_dir != config.save_dir
                    || new.toast != config.toast
                {
                    log::info(&format!(
                        "Configuration applied: clip {} s, {} fps, resolution '{}', aspect '{}', encoder '{}', bitrate {} kbit/s, buffer {} MB, audio {} kbit/s, hotkey {}",
                        new.clip_seconds,
                        new.fps,
                        new.resolution,
                        new.aspect_ratio,
                        new.encoder,
                        new.bitrate_kbps,
                        new.buffer_mb,
                        new.audio_bitrate_kbps,
                        new.hotkey
                    ));
                }
                if long.is_some() && (video_changed || audio_changed) {
                    log::info("Long recording is stopped and saved because settings changed ...");
                    if let Some(l) = long.take() {
                        long_control.reset();
                        finalize_long(l, &config, status);
                    }
                }
                let old_hint = recording_hint(&config.hotkey, config.clip_seconds);
                config = new;
                // Keep the recorder hint correct when the clip length or the
                // main hotkey changes live (no capture restart in that case).
                let new_hint = recording_hint(&config.hotkey, config.clip_seconds);
                if new_hint != old_hint {
                    set_status(status, |s| {
                        if let Some(prefix) = s.message.strip_suffix(&old_hint) {
                            s.message = format!("{prefix}{new_hint}");
                        }
                    });
                }
                volumes.set(
                    config.effective_system_volume(),
                    config.effective_microphone_volume(),
                );
                volumes.set_app_volumes(&config.app_volumes);
                if video_changed && !paused {
                    // Keep the old rings as a short bridge: a clip saved right
                    // after a profile switch uses the old video and the old
                    // audio that matches its timestamps, so it has full length
                    // and sound while the new encoder fills its own rings. The
                    // rings are moved, not copied: no extra buffer and no extra
                    // audio copy.
                    // Overlay or cursor only: keep the ring (and the audio
                    // rings) across the 0.3 s encoder restart, so a clip
                    // saved right after the toggle still has full length.
                    // The restart gap becomes a short held frame in the
                    // timeline. Only a new encoder format needs the bridge.
                    let keep_ring = format_same && avc.is_some() && video.is_some();
                    if keep_ring {
                        kept_avc = avc.take();
                        log::info(
                            "Ring kept across the encoder restart (overlay/cursor change, same encoder format)",
                        );
                    } else if let Some(old_avc) = avc.take() {
                        if let Some((w, h, fps)) =
                            video.as_ref().map(|v| (v.width, v.height, v.fps))
                        {
                            let fresh_video = SampleRing::new(config.video_retention_100ns());
                            let old_video = std::mem::replace(&mut video_ring, fresh_video);
                            // Keep a full earlier buffer if this one is only
                            // partly filled (rapid profile switches). At most
                            // one old ring pair is alive at any time.
                            let old_full = old_video.covers_clip(
                                config.max_clip_seconds() as i64 * 10_000_000,
                            );
                            if fallback.is_some() && !old_full {
                                // The current ring is still filling and a good
                                // older bridge already exists: keep that older
                                // bridge, drop only the fresh ring.
                                drop(old_video);
                                let fresh_audio =
                                    SampleRing::new(config.audio_retention_100ns());
                                drop(std::mem::replace(&mut audio_ring, fresh_audio));
                                let fresh_mic =
                                    SampleRing::new(config.audio_retention_100ns());
                                drop(std::mem::replace(&mut audio_mic_ring, fresh_mic));
                            } else {
                                if fallback.is_some() {
                                    release_bridge(&mut fallback, BridgeRelease::Replaced);
                                }
                                let fresh_audio =
                                    SampleRing::new(config.audio_retention_100ns());
                                let old_audio =
                                    std::mem::replace(&mut audio_ring, fresh_audio);
                                let fresh_mic =
                                    SampleRing::new(config.audio_retention_100ns());
                                let old_mic =
                                    std::mem::replace(&mut audio_mic_ring, fresh_mic);
                                let mut rings = BridgeRings::new();
                                let _ = rings.install_tracks(
                                    old_video,
                                    old_audio,
                                    config.separate_audio_tracks.then_some(old_mic),
                                );
                                fallback = Some(ClipFallback {
                                    rings,
                                    avc: old_avc,
                                    width: w,
                                    height: h,
                                    fps,
                                });
                            }
                            apply_buffer_limits(
                                &mut video_ring,
                                &mut audio_ring,
                                &mut audio_mic_ring,
                                &config,
                            );
                        } else {
                            video_ring.clear();
                            release_bridge(
                                &mut fallback,
                                BridgeRelease::Reset("capture restarted"),
                            );
                        }
                    } else {
                        video_ring.clear();
                        release_bridge(
                            &mut fallback,
                            BridgeRelease::Reset("encoder not ready for a bridge ring"),
                        );
                    }
                    if let Some(v) = video.take() {
                        v.stop();
                    }
                    avc = None;
                    video_gen = video_gen.wrapping_add(1).max(1);
                    set_status(status, |s| {
                        s.state = "Starting ...".to_string();
                        s.error = None;
                        s.encoder = "waiting".to_string();
                        s.capture = "starting ...".to_string();
                        s.message = "Applying settings ...".to_string();
                    });
                                        match VideoPipeline::start(&config, tx.clone(), video_gen, shot.clone(), status.clone()) {
                        Ok(v) => {
                            set_status(status, |s| {
                                s.capture = format!(
                                    "{}x{} -> {}x{} @ max. {} fps",
                                    v.source_width, v.source_height, v.width, v.height, v.fps
                                );
                                s.encoder = format!(
                                    "waiting ({} kbit/s)",
                                    config.bitrate_bps(v.width, v.height) / 1000
                                );
                            });
                            video = Some(v);
                        }
                        Err(e) => {
                            let detail = format!("{e:#}");
                            log::error(&format!("Video restart failed: {detail}"));
                            let msg = "Recording could not restart after the settings change. Try again.".to_string();
                            set_status(status, |s| {
                                s.state = "Error".to_string();
                                s.encoder = "-".to_string();
                                s.capture = "-".to_string();
                                s.error = Some(msg.clone());
                                s.message = msg;
                            });
                        }
                    }
                }
                // Limits apply after the bridge move: old rings keep their
                // previous size, fresh rings get the new clip-length limit.
                video_ring.set_retention(config.video_retention_100ns());
                audio_ring.set_retention(config.audio_retention_100ns());
                audio_mic_ring.set_retention(config.audio_retention_100ns());
                apply_buffer_limits(&mut video_ring, &mut audio_ring, &mut audio_mic_ring, &config);
                update_buffer_status(
                    status,
                    &video_ring,
                    &audio_ring,
                    &audio_mic_ring,
                    fallback.as_ref().map(|f| f.rings.bytes()).unwrap_or(0),
                );
                if channels_changed {
                    // Old bridge audio has the previous channel layout; drop it
                    // so no clip mixes old stereo frames with a mono header.
                    release_bridge(&mut fallback, BridgeRelease::Reset("audio channels changed"));
                }
                if audio_changed && !paused {
                    if let Some(a) = audio.take() {
                        a.stop();
                    }
                    // When only "Separate audio tracks" changes, keep the old
                    // audio ring as a bridge and let the new worker append to
                    // it. Clearing it would leave the first clip with only a
                    // few seconds of sound.
                    if !only_separate_changed {
                        audio_ring.clear();
                        audio_mic_ring.clear();
                    } else if config.separate_audio_tracks {
                        // Separate tracks switched on: the old mixed track is the
                        // only history before the switch. Start the microphone
                        // track with the same history so a clip saved right after
                        // the switch has two full-length tracks.
                        audio_mic_ring = audio_ring.clone();
                    }
                    audio_gen = audio_gen.wrapping_add(1).max(1);
                    audio = Some(start_audio_state(
                        &config,
                        tx.clone(),
                        volumes.clone(),
                        audio_gen,
                        status,
                    ));
                }
                if mode_changed {
                    next_game_check = Instant::now();
                    let effective_games =
                        config.game_mode == "games" && config.game_detection;
                    let mode_key = if effective_games {
                        "games"
                    } else if config.game_mode == "games" {
                        "always"
                    } else {
                        config.game_mode.as_str()
                    };
                    match mode_action(mode_key, paused, &scene, rule_session) {
                        ModeAction::CheckGame => {
                            next_game_check = Instant::now();
                            log::info("Scene: mode Only in games, checking game now.");
                        }
                        ModeAction::Resume => {
                            let mode_label = if mode_key == "always" {
                                "Always"
                            } else {
                                "Hotkey on/off"
                            };
                            paused = false;
                            last_game = None;
                            video_ring.clear();
                            audio_ring.clear();
                            audio_mic_ring.clear();
                            avc = None;
                            kept_avc = None;
                            release_bridge(
                                &mut fallback,
                                BridgeRelease::Reset("capture resumed"),
                            );
                            update_buffer_status(
                                status,
                                &video_ring,
                                &audio_ring,
                                &audio_mic_ring,
                                fallback.as_ref().map(|f| f.rings.bytes()).unwrap_or(0),
                            );
                            // The mode change starts the clip scene. Without
                            // this, the scene would stay "off" after a game
                            // pause and switching back to "Only in games"
                            // would not pause again (desired == scene).
                            scene = "clips".to_string();
                            video_gen = video_gen.wrapping_add(1).max(1);
                            match VideoPipeline::start(&config, tx.clone(), video_gen, shot.clone(), status.clone()) {
                                Ok(v) => {
                                    set_status(status, |s| {
                                        s.state = "Starting ...".to_string();
                                        s.error = None;
                                        s.capture = format!(
                                            "{}x{} -> {}x{} @ max. {} fps",
                                            v.source_width, v.source_height, v.width, v.height, v.fps
                                        );
                                        s.encoder = format!(
                                            "waiting ({} kbit/s)",
                                            config.bitrate_bps(v.width, v.height) / 1000
                                        );
                                    });
                                    video = Some(v);
                                    audio_gen = audio_gen.wrapping_add(1).max(1);
                                    audio = Some(start_audio_state(
                                        &config,
                                        tx.clone(),
                                        volumes.clone(),
                                        audio_gen,
                                        status,
                                    ));
                                    log::info(&format!(
                                        "Scene: capture active (mode: {mode_label})."
                                    ));
                                }
                                Err(e) => {
                                    log::error(&format!("Video start failed: {e:#}"));
                                    let msg = "Recording could not start. Check Settings → Recorder Settings.".to_string();
                                    set_status(status, |s| {
                                        s.state = "Error".to_string();
                                        s.error = Some(msg.clone());
                                        s.message = msg;
                                    });
                                }
                            }
                        }
                        ModeAction::KeepHotkeyPause => {
                            log::info("Scene: hotkey pause kept (mode: Hotkey on/off).");
                        }
                        ModeAction::Active => {
                            // Capture is already running: sync the scene so
                            // game-scene checks compare against the truth.
                            let mode_label = if mode_key == "always" {
                                "Always"
                            } else {
                                "Hotkey on/off"
                            };
                            scene = "clips".to_string();
                            log::info(&format!(
                                "Scene: capture active (mode: {mode_label})."
                            ));
                        }
                        ModeAction::KeepSession | ModeAction::NoChange => {}
                    }
                }
            }
            EngineEvent::Shutdown => {
                shutting_down = true;
                break;
            }
        }
    }

    // --- Aufraeumen ---
    if !shutting_down {
        log::warn("Event channel closed; engine is stopping.");
    }
    log::info("Engine stopping ...");
    if let Some(l) = long.take() {
        log::info("Long recording is saved on exit ...");
        finalize_long(l, &config, status);
    }
    if let Some(v) = video.take() {
        v.stop();
    }
    if let Some(a) = audio.take() {
        a.stop();
    }
    drop(tx);
    log::info("Engine stopped.");
    unsafe {
        let _ = windows::Win32::Media::MediaFoundation::MFShutdown();
        windows::Win32::System::Com::CoUninitialize();
    }
    Ok(())
}

/// Spool file of the long recording: encoded packets go straight to disk while
/// recording; RAM keeps only small per-sample metadata.
struct LongSpool {
    path: PathBuf,
    file: Option<std::fs::File>,
    written: u64,
    /// First write error (for example a full disk). The recording stops on it.
    error: Option<String>,
}

impl LongSpool {
    fn create() -> Result<Self> {
        static SPOOL_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir();
        let stamp = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let counter = SPOOL_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = dir.join(format!(
            "saintclip_long_spool_{}_{}_{}.tmp",
            std::process::id(),
            stamp,
            counter
        ));
        let file = std::fs::OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)
            .with_context(|| format!("cannot create spool file {}", path.display()))?;
        log::info(&format!("Long recording spool file: {}", path.display()));
        Ok(Self {
            path,
            file: Some(file),
            written: 0,
            error: None,
        })
    }

    /// Appends one packet and returns its offset in the spool file.
    fn append(&mut self, data: &[u8]) -> std::result::Result<u64, String> {
        let offset = self.written;
        let Some(f) = self.file.as_mut() else {
            let msg = "the spool file is already closed".to_string();
            self.error = Some(msg.clone());
            return Err(msg);
        };
        if let Err(e) = f.write_all(data) {
            let msg = spool_write_error(&e);
            self.error = Some(msg.clone());
            return Err(msg);
        }
        self.written += data.len() as u64;
        Ok(offset)
    }

    fn take_file(&mut self) -> Option<std::fs::File> {
        self.file.take()
    }

    /// Closes and deletes the spool file. Safe to call more than once.
    fn cleanup(&mut self) {
        self.file.take();
        if self.path.as_os_str().is_empty() {
            return;
        }
        match std::fs::remove_file(&self.path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => log::warn(&format!(
                "Long recording spool file could not be removed: {} ({e})",
                self.path.display()
            )),
        }
        self.path = PathBuf::new();
    }
}

/// Human readable reason for a failed spool write.
fn spool_write_error(e: &std::io::Error) -> String {
    // 112 = ERROR_DISK_FULL, 39 = ERROR_HANDLE_DISK_FULL
    if matches!(e.raw_os_error(), Some(112) | Some(39)) {
        "the disk is full".to_string()
    } else {
        format!("writing to the disk failed ({e})")
    }
}

/// Name a long recording spool file gets: `saintclip_long_spool_<pid>_<millis>_<n>.tmp`.
/// Only files with exactly this pattern are ever touched by the cleanup.
fn is_long_spool_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("saintclip_long_spool_") else {
        return false;
    };
    let Some(stem) = rest.strip_suffix(".tmp") else {
        return false;
    };
    let parts: Vec<&str> = stem.split('_').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// True when `pid` is this process or another running saintclip process. A
/// PID in a spool or `.part` name can belong to an instance that is still
/// writing: such files are never treated as stale.
fn pid_is_live_saintclip(pid: u32) -> bool {
    if pid == 0 || pid == std::process::id() {
        return true;
    }
    crate::audio::process_exe_name(pid)
        .map(|n| n.eq_ignore_ascii_case("saintclip"))
        .unwrap_or(false)
}

/// Recognises `.part` files of saintclip's own clip exports.
/// `Some(Some(pid))` = current name with the writer PID (`….mp4.p1234.part`),
/// `Some(None)` = older name without PID (`….mp4.part`), `None` = foreign file.
fn part_file_owner(name: &str) -> Option<Option<u32>> {
    let lower = name.to_ascii_lowercase();
    let body = lower.strip_suffix(".part")?;
    let (body, pid) = match body.rsplit_once(".p") {
        Some((rest, digits))
            if rest.ends_with(".mp4")
                && !digits.is_empty()
                && digits.len() <= 10
                && digits.bytes().all(|b| b.is_ascii_digit()) =>
        {
            (rest, Some(digits.parse::<u32>().ok()?))
        }
        _ => (body, None),
    };
    let stem = body.strip_suffix(".mp4")?;
    if !is_saintclip_mp4_stem(stem) {
        return None;
    }
    Some(pid)
}

/// File stems saintclip itself writes:
/// `saintclip_<JJJJMMTT>_<HHMMSS>[_<n>][_trim][_<n>]` and
/// `saintclip_long_<JJJJMMTT>_<HHMMSS>[_<n>]`.
fn is_saintclip_mp4_stem(stem: &str) -> bool {
    let stamp_part = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
    let count = |s: &str| {
        !s.is_empty()
            && s.len() <= 4
            && s.bytes().all(|b| b.is_ascii_digit())
            && !s.starts_with('0')
    };
    let Some(rest) = stem.strip_prefix("saintclip_") else {
        return false;
    };
    let parts: Vec<&str> = rest.split('_').collect();
    let (parts, long) = if parts.first() == Some(&"long") {
        (&parts[1..], true)
    } else {
        (&parts[..], false)
    };
    if parts.len() < 2 || !stamp_part(parts[0], 8) || !stamp_part(parts[1], 6) {
        return false;
    }
    let tail = &parts[2..];
    if long {
        tail.is_empty() || (tail.len() == 1 && count(tail[0]))
    } else {
        tail.is_empty()
            || (tail.len() == 1 && (tail[0] == "trim" || count(tail[0])))
            || (tail.len() == 2 && tail[0] == "trim" && count(tail[1]))
    }
}

/// Removes `.part` files that a hard stop left in the clip folders. Only
/// saintclip's own clip names are touched. A `.part` whose name carries the PID
/// of a running saintclip process is kept (an export may be in progress), and
/// old-style names without a PID are kept until their last write is two
/// minutes old. Each removed file is logged with path, size and age.
fn cleanup_stale_parts(config: &Config) {
    let now = SystemTime::now();
    let mut roots: Vec<PathBuf> = vec![
        config.resolved_save_dir(),
        Config::default_save_dir(),
    ];
    roots.extend(config.resolved_watch_dirs());
    roots.sort();
    roots.dedup();
    let mut removed_total = 0usize;
    let mut bytes_total = 0u64;
    for root in roots {
        let (n, b) = cleanup_stale_parts_in(&root, now, 0, &pid_is_live_saintclip);
        removed_total += n;
        bytes_total += b;
    }
    if removed_total > 0 {
        log::info(&format!(
            "Removed {removed_total} stale part file(s) ({:.1} MB) from the clip folders",
            bytes_total as f64 / (1024.0 * 1024.0)
        ));
    } else {
        log::info("No stale part files in the clip folders");
    }
}

/// Walks one folder tree (base folder plus game subfolders) and removes stale
/// `.part` files. `live` tells whether a PID still belongs to a running
/// saintclip process (injectable for tests). A mux never takes two minutes, so
/// old-style names without a PID are only removed after that age.
fn cleanup_stale_parts_in(
    dir: &std::path::Path,
    now: SystemTime,
    depth: u8,
    live: &dyn Fn(u32) -> bool,
) -> (usize, u64) {
    let mut removed = 0usize;
    let mut removed_bytes = 0u64;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (0, 0);
    };
    for e in entries.flatten() {
        let path = e.path();
        let name = e.file_name();
        let name = name.to_string_lossy().into_owned();
        let meta = std::fs::metadata(&path);
        if meta.as_ref().is_ok_and(|m| m.is_dir()) {
            if depth < 3 && !name.starts_with('.') {
                let (n, b) = cleanup_stale_parts_in(&path, now, depth + 1, live);
                removed += n;
                removed_bytes += b;
            }
            continue;
        }
        let Some(pid) = part_file_owner(&name) else {
            continue;
        };
        let Ok(meta) = meta else { continue };
        let age_secs = meta
            .modified()
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let reason = match pid {
            Some(pid) => {
                if live(pid) {
                    continue; // a running instance is still writing this file
                }
                format!("left behind by a hard stop of pid {pid}")
            }
            None => {
                if age_secs < 120 {
                    continue; // may still be written by an older saintclip run
                }
                "old name without PID".to_string()
            }
        };
        let size_mb = meta.len() as f64 / (1024.0 * 1024.0);
        let age = if age_secs >= 3600 {
            format!("{} h {} min", age_secs / 3600, (age_secs % 3600) / 60)
        } else if age_secs >= 60 {
            format!("{} min {} s", age_secs / 60, age_secs % 60)
        } else {
            format!("{age_secs} s")
        };
        match std::fs::remove_file(&path) {
            Ok(()) => {
                removed += 1;
                removed_bytes += meta.len();
                log::info(&format!(
                    "Stale part file removed: {} ({:.1} MB, age {age}, {reason})",
                    path.display(),
                    size_mb
                ));
            }
            Err(err) => log::warn(&format!(
                "Stale part file could not be removed: {} ({err})",
                path.display()
            )),
        }
    }
    (removed, removed_bytes)
}

/// Removes spool files left behind by a crashed or killed run (temp folder).
/// Each file is logged with its size and age before it is deleted. Files of
/// other programs are never touched; spool files of this very process are
/// skipped (they could belong to a running recording).
fn cleanup_stale_spools() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    let mut removed = 0usize;
    let mut removed_bytes = 0u64;
    for e in entries.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if !is_long_spool_name(&name) {
            continue;
        }
        let rest = &name["saintclip_long_spool_".len()..];
        let pid: u32 = rest.split('_').next().unwrap_or("").parse().unwrap_or(0);
        // Own files and files of another running saintclip instance may belong
        // to a live recording: never touch them.
        if pid_is_live_saintclip(pid) {
            continue;
        }
        let path = e.path();
        let meta = std::fs::metadata(&path);
        let size_mb = meta
            .as_ref()
            .map(|m| m.len() as f64 / (1024.0 * 1024.0))
            .unwrap_or(0.0);
        let age_secs = meta
            .as_ref()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let age = if age_secs >= 3600 {
            format!("{} h {} min", age_secs / 3600, (age_secs % 3600) / 60)
        } else if age_secs >= 60 {
            format!("{} min {} s", age_secs / 60, age_secs % 60)
        } else {
            format!("{age_secs} s")
        };
        match std::fs::remove_file(&path) {
            Ok(()) => {
                removed += 1;
                removed_bytes += meta.as_ref().map(|m| m.len()).unwrap_or(0);
                log::info(&format!(
                    "Stale long recording spool removed: {} ({:.1} MB, age {age}, left behind by a hard stop of pid {pid})",
                    path.display(),
                    size_mb
                ));
            }
            Err(err) => log::warn(&format!(
                "Stale long recording spool could not be removed: {} ({err})",
                path.display()
            )),
        }
    }
    if removed > 0 {
        log::info(&format!(
            "Removed {removed} stale long recording spool file(s) ({:.1} MB) from the temp folder",
            removed_bytes as f64 / (1024.0 * 1024.0)
        ));
    } else {
        log::info("No stale long recording spool files in the temp folder");
    }
}

/// Per-sample metadata kept in RAM for the spooled long recording.
struct VideoMeta {
    pts: i64,
    offset: u64,
    size: u32,
    keyframe: bool,
}

struct AudioMeta {
    offset: u64,
    size: u32,
    system_peak: f32,
    mic_peak: f32,
}

/// Laufende lange Aufnahme (Spool-Datei auf der Platte, kein Ringpuffer).
struct LongRec {
    video: VideoPipeline,
    audio: AudioState,
    spool: LongSpool,
    video_meta: Vec<VideoMeta>,
    audio_meta: Vec<AudioMeta>,
    audio_mic_meta: Vec<AudioMeta>,
    black_frames: usize,
    avc: Option<AvcConfig>,
    start_pts: Option<i64>,
    end_pts: i64,
    width: u32,
    height: u32,
    fps: u32,
    marks: Vec<f64>,
    video_gen: u32,
    audio_gen_id: u32,
    /// Game detected when the recording started (fallback for the auto tag).
    game: Option<String>,
    /// Shared id of all segments that belong to this long recording session.
    session_id: String,
    /// Set when a spool write failed: the recording stops and is discarded.
    spool_error: Option<String>,
}


fn new_long_session_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("long-{nanos:x}-{n:x}")
}

/// One cheap automatic tag detection at save time: a detected game wins
/// (same names as the game detection); only when no game is detected and the
/// foreground window is a browser with chess.com in the title, the tag is
/// `chess.com`.
fn detect_auto_tag() -> Option<String> {
    // A browser in fullscreen is not a game: skip browser processes here so
    // the chess.com rule below applies.
    let game = crate::game::detect()
        .filter(|g| !crate::autotag::is_browser_exe(&g.exe))
        .map(|g| g.name);
    if game.is_some() {
        return crate::autotag::choose_tag(game.as_deref(), None, None);
    }
    match crate::game::foreground_browser_window() {
        Some((exe, title)) => crate::autotag::choose_tag(None, Some(&exe), Some(&title)),
        None => None,
    }
}

impl LongRec {
    fn new(
        video: VideoPipeline,
        audio: AudioState,
        spool: LongSpool,
        video_gen: u32,
        audio_gen_id: u32,
        game: Option<String>,
        session_id: String,
    ) -> Self {
        let width = video.width;
        let height = video.height;
        let fps = video.fps;
        Self {
            video,
            audio,
            spool,
            video_meta: Vec::new(),
            audio_meta: Vec::new(),
            audio_mic_meta: Vec::new(),
            black_frames: 0,
            avc: None,
            start_pts: None,
            end_pts: 0,
            width,
            height,
            fps,
            marks: Vec::new(),
            video_gen,
            audio_gen_id,
            game,
            session_id,
            spool_error: None,
        }
    }

    /// Writes one video packet into the spool and keeps only its metadata.
    fn store_video(&mut self, sample: &EncodedSample) {
        if self.spool_error.is_some() {
            return;
        }
        match self.spool.append(&sample.data) {
            Ok(offset) => {
                if sample.black {
                    self.black_frames += 1;
                }
                self.video_meta.push(VideoMeta {
                    pts: sample.pts,
                    offset,
                    size: sample.data.len() as u32,
                    keyframe: sample.keyframe,
                });
            }
            Err(e) => self.spool_error = Some(e),
        }
    }

    /// Writes one audio packet into the spool and keeps only its metadata.
    fn store_audio(&mut self, track: u8, sample: &EncodedSample) {
        if self.spool_error.is_some() {
            return;
        }
        match self.spool.append(&sample.data) {
            Ok(offset) => {
                let meta = AudioMeta {
                    offset,
                    size: sample.data.len() as u32,
                    system_peak: sample.audio_system_peak,
                    mic_peak: sample.audio_mic_peak,
                };
                if track == crate::encoder::AUDIO_TRACK_MIC {
                    self.audio_mic_meta.push(meta);
                } else {
                    self.audio_meta.push(meta);
                }
            }
            Err(e) => self.spool_error = Some(e),
        }
    }

    fn elapsed_secs(&self) -> f64 {
        match self.start_pts {
            Some(sp) => ((self.end_pts - sp).max(0)) as f64 / 10_000_000.0,
            None => 0.0,
        }
    }
}


fn fmt_mark(secs: f64) -> String {
    let t = secs.max(0.0);
    let h = (t / 3600.0) as u64;
    let m = ((t % 3600.0) / 60.0) as u64;
    let s = t % 60.0;
    format!("{h:02}:{m:02}:{s:04.1}")
}

/// Adds one bookmark to the running long recording.
fn add_bookmark(l: &mut LongRec, status: &SharedStatus) {
    let secs = l.elapsed_secs();
    l.marks.push(secs);
    let n = l.marks.len();
    log::info(&format!("Bookmark set: {} (mark {n})", fmt_mark(secs)));
    set_status(status, |s| {
        s.message = format!("Bookmark {n} set at {}", fmt_mark(secs));
        s.last_kind = "bookmark".to_string();
        s.last_event = s.last_event.wrapping_add(1);
    });
}

/// Packs the spooled audio samples for the streaming writer: real payloads
/// plus silent AAC frames up to the video length (same rules as
/// `build_audio_track` in clip.rs).
fn spooled_audio_payloads<'a>(
    meta: &[AudioMeta],
    force: bool,
    video_duration_100ns: i64,
    silent_aac: Option<&'a [u8]>,
) -> Option<Vec<SamplePayload<'a>>> {
    if meta.is_empty() && (!force || silent_aac.is_none()) {
        return None;
    }
    let target = (((video_duration_100ns.max(1) as f64 / 10_000_000.0) * 48_000.0 / 1024.0)
        .round()
        .max(1.0)) as usize;
    let mut out: Vec<SamplePayload> = meta
        .iter()
        .map(|m| SamplePayload::Spool {
            offset: m.offset,
            len: m.size,
        })
        .collect();
    // Never longer than the video: more encoded audio frames than the video
    // length needs are cut, fewer are padded with silence frames.
    out.truncate(target);
    if let Some(silent) = silent_aac {
        while out.len() < target {
            out.push(SamplePayload::Bytes(silent));
        }
    }
    Some(out)
}

/// Audio measurement from spooled audio metadata (same thresholds as
/// `ClipAudioMeasure::from_samples`).
fn audio_measure_from_meta(meta: &[AudioMeta]) -> ClipAudioMeasure {
    let mut m = ClipAudioMeasure::default();
    for s in meta {
        m.blocks += 1;
        if s.system_peak > SYSTEM_SIGNAL_PEAK {
            m.system_hits += 1;
        }
        if s.mic_peak > MIC_SIGNAL_PEAK {
            m.microphone_hits += 1;
        }
        if s.system_peak > m.system_peak {
            m.system_peak = s.system_peak;
        }
        if s.mic_peak > m.microphone_peak {
            m.microphone_peak = s.mic_peak;
        }
    }
    m
}

/// Beendet die lange Aufnahme, streamt die MP4 aus der Spool-Datei direkt auf
/// die Platte und schreibt die Marken-Datei daneben. Die Spool-Datei wird
/// danach immer gelöscht; bei einem Fehler bleibt keine halbe Datei liegen.
fn finalize_long(long: LongRec, config: &Config, status: &SharedStatus) {
    let LongRec {
        video,
        audio,
        mut spool,
        video_meta,
        audio_meta,
        audio_mic_meta,
        black_frames,
        avc,
        start_pts,
        end_pts,
        width,
        height,
        fps,
        marks,
        game,
        session_id,
        spool_error,
        ..
    } = long;
    let game_at_save = detect_auto_tag().or(game);
    let shot = video.shot.clone();
    let flow = video.flow.clone();
    video.stop();
    audio.stop();
    flow.log_since_last("long recording");
    let spool_error = spool_error.or_else(|| spool.error.clone());
    let separate = config.separate_audio_tracks;
    let game_measure = audio_measure_from_meta(&audio_meta);
    let mic_measure = audio_measure_from_meta(&audio_mic_meta);
    let audio_measure = if separate {
        ClipAudioMeasure {
            blocks: game_measure.blocks.max(mic_measure.blocks),
            system_hits: game_measure.system_hits,
            microphone_hits: mic_measure.microphone_hits,
            system_peak: game_measure.system_peak,
            microphone_peak: mic_measure.microphone_peak,
        }
    } else {
        game_measure
    };
    let mic_silent = separate && mic_measure.microphone_peak <= MIC_SIGNAL_PEAK;
    let no_audio = (audio_meta.is_empty() && audio_mic_meta.is_empty())
        || !audio_measure.has_signal();
    let result = if let Some(err) = spool_error {
        Err(anyhow!("{err}"))
    } else {
        (|| -> Result<Option<(PathBuf, f64, Option<String>)>> {
            let avc = avc.ok_or_else(|| anyhow!("no video data yet (SPS/PPS missing)"))?;
            if video_meta.is_empty() {
                bail!("no video data recorded");
            }
            // No silent black long recording either.
            if black_frames * 2 > video_meta.len() {
                return Ok(None);
            }
            let pts: Vec<i64> = video_meta.iter().map(|m| m.pts).collect();
            let keyframes: Vec<bool> = video_meta.iter().map(|m| m.keyframe).collect();
            let v_payloads: Vec<SamplePayload> = video_meta
                .iter()
                .map(|m| SamplePayload::Spool {
                    offset: m.offset,
                    len: m.size,
                })
                .collect();
            let frame_dur = (10_000_000 / fps.max(1) as i64).max(1);
            let video_duration = match (pts.first(), pts.last()) {
                (Some(first), Some(last)) => (last - first).max(0).saturating_add(frame_dur),
                _ => 0,
            };
            let video = StreamVideoTrack {
                width,
                height,
                fps,
                sps: &avc.sps,
                pps: &avc.pps,
                pts: &pts,
                keyframes: &keyframes,
                payloads: &v_payloads,
            };
            let silent_aac = crate::encoder::silence_aac_frame(
                config.audio_bitrate_bps(),
                config.audio_channels(),
            );
            let main_p = spooled_audio_payloads(
                &audio_meta,
                separate,
                video_duration,
                silent_aac.as_deref(),
            );
            let mic_p = if separate {
                spooled_audio_payloads(&audio_mic_meta, true, video_duration, silent_aac.as_deref())
            } else {
                None
            };
            let mut storage: Vec<Vec<SamplePayload>> = Vec::new();
            if let Some(p) = main_p {
                storage.push(p);
            }
            if let Some(p) = mic_p {
                storage.push(p);
            }
            let audios: Vec<StreamAudioTrack> = storage
                .iter()
                .map(|p| StreamAudioTrack {
                    sample_rate: 48_000,
                    channels: config.audio_channels(),
                    bitrate_bps: config.audio_bitrate_bps(),
                    payloads: p.as_slice(),
                })
                .collect();
            let (save_dir, dir_note) = config.resolve_target_dir_for(game_at_save.as_deref());
            if let Some(note) = &dir_note {
                log::warn(&format!("Long recording folder fallback: {note}"));
            }
            let mut file = spool
                .take_file()
                .ok_or_else(|| anyhow!("the spool file is already closed"))?;
            let path =
                write_long_streaming(&save_dir, SystemTime::now(), &mut file, &video, &audios)?;
            drop(file);
            // A successful export also clears leftovers of earlier hard stops.
            cleanup_stale_parts(config);
            shot.request_thumb(thumbs::thumb_path_for(&path));
            storage::enforce_limit(config);
            if !marks.is_empty() {
                let sidecar = path.with_extension("bookmarks.txt");
                let mut text = String::new();
                for (i, m) in marks.iter().enumerate() {
                    text.push_str(&format!("{}  Bookmark {}\r\n", fmt_mark(*m), i + 1));
                }
                if let Err(e) = std::fs::write(&sidecar, text) {
                    log::warn(&format!("Bookmark file could not be written: {e}"));
                } else {
                    log::info(&format!(
                        "Bookmarks saved: {} ({} bookmarks)",
                        sidecar.display(),
                        marks.len()
                    ));
                }
            }
            let secs = match start_pts {
                Some(sp) => ((end_pts - sp).max(0)) as f64 / 10_000_000.0,
                None => 0.0,
            };
            Ok(Some((path, secs, dir_note)))
        })()
    };
    // The spool file never stays behind: saved, empty, failed or aborted.
    spool.cleanup();
    match result {
        Ok(None) => {
            log::warn(NO_PICTURE_LOG);
            set_status(status, |s| {
                s.last_clip = None;
                s.clip_count = s.clip_count.saturating_add(1);
                s.long_recording = false;
                s.last_kind = "nopicture".to_string();
                s.last_no_audio = false;
                s.last_game = None;
                s.message = NO_PICTURE_MSG.to_string();
                s.error = None;
            });
        }
        Ok(Some((path, secs, dir_note))) => {
            log::info(&format!(
                "Long recording saved: {} ({:.1} s, {:.2} MB)",
                path.display(),
                secs,
                std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) as f64 / (1024.0 * 1024.0)
            ));
            if no_audio {
                if separate {
                    log::warn(&format!(
                        "Long recording saved with silent audio tracks (2 tracks present, no signal in either): {}",
                        path.display()
                    ));
                } else {
                    log::warn(&format!(
                        "Long recording saved with no audio: {} (result: no audio)",
                        path.display()
                    ));
                }
            }
            if mic_silent {
                log::warn(&format!(
                    "Long recording saved with a silent microphone track: {}",
                    path.display()
                ));
            }
            let mut saved_msg = format!("Long recording saved: {:.1} s", secs);
            if let Some(note) = &dir_note {
                saved_msg.push_str(&format!(", {note}"));
            }
            set_status(status, |s| {
                s.last_clip = Some(path.clone());
                s.clip_count = s.clip_count.saturating_add(1);
                s.long_recording = false;
                s.last_kind = "long".to_string();
                s.last_no_audio = no_audio;
                s.last_game = game_at_save;
                s.last_session_id = Some(session_id.clone());
                s.message = saved_msg;
                s.error = None;
            });
        }
        Err(e) => {
            let text = format!("{e:#}");
            let msg = format!("Long recording stopped: {text}. Nothing was saved.");
            log::error(&format!(
                "Long recording failed: {text}. Spool file removed, no file was saved."
            ));
            set_status(status, |s| {
                s.long_recording = false;
                s.message = msg.clone();
                s.error = Some(msg);
            });
        }
    }
}


fn update_buffer_status(
    status: &SharedStatus,
    video: &SampleRing,
    audio: &SampleRing,
    audio_mic: &SampleRing,
    bridge_bytes: usize,
) {
    let bytes = video.bytes() + audio.bytes() + audio_mic.bytes();
    if let Ok(mut s) = status.lock() {
        s.buffer_bytes = bytes;
        s.mem_video_slots = video.slot_count();
        s.mem_video_bytes = video.bytes();
        s.mem_video_limit = video.max_bytes().unwrap_or(0);
        s.mem_video_arena = video.arena_capacity();
        s.mem_audio_bytes = audio.bytes();
        s.mem_audio_limit = audio.max_bytes().unwrap_or(0);
        s.mem_mic_bytes = audio_mic.bytes();
        s.mem_mic_limit = audio_mic.max_bytes().unwrap_or(0);
        s.mem_bridge_bytes = bridge_bytes;
    }
}

/// Duration of one AAC frame at 48 kHz / 1024 samples (100 ns units).
const AUDIO_FRAME_100NS: i64 = 213_333;
/// How long a clip save waits for late audio packets (the audio pipeline can
/// lag right after an audio setting change).
const AUDIO_WAIT_MAX_MS: u64 = 1000;
const AUDIO_WAIT_STEP_MS: u64 = 100;

/// Message when a clip has only black frames (exclusive fullscreen).
pub const NO_PICTURE_MSG: &str = "No picture: the game runs in exclusive fullscreen. Switch it to borderless or windowed and clip again.";
const NO_PICTURE_LOG: &str = "Clip skipped: no picture (exclusive fullscreen).";

/// Why a saved clip is shorter than the requested clip length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipShortReason {
    /// The ring has not collected enough material yet (start, restart, switch).
    BufferFilling,
    /// The ring lost old packets because of its memory limit.
    MemoryLimit,
    /// The ring has enough time, but no keyframe early enough for the clip.
    KeyframeGap,
}

impl ClipShortReason {
    pub fn message_fragment(self) -> &'static str {
        match self {
            ClipShortReason::BufferFilling => "buffer was still filling",
            ClipShortReason::MemoryLimit => "ring buffer memory limit reached",
            ClipShortReason::KeyframeGap => "no keyframe for the full length yet",
        }
    }
}

/// Classifies a short clip from measured values. Returns `None` when the clip
/// has the requested length (within half a second).
pub fn clip_short_reason(
    actual_secs: f64,
    requested_secs: u32,
    ring_span_secs: f64,
    keyframe_late: bool,
    byte_limited: bool,
) -> Option<ClipShortReason> {
    let wanted = requested_secs as f64;
    if actual_secs + 0.5 >= wanted {
        return None;
    }
    let ring_short = ring_span_secs + 0.5 < wanted;
    if ring_short && byte_limited {
        return Some(ClipShortReason::MemoryLimit);
    }
    if ring_short {
        return Some(ClipShortReason::BufferFilling);
    }
    if keyframe_late {
        return Some(ClipShortReason::KeyframeGap);
    }
    Some(ClipShortReason::BufferFilling)
}

/// Status message for a saved clip. A short clip always says why it is short.
pub fn clip_length_message(
    actual_secs: f64,
    requested_secs: u32,
    reason: Option<ClipShortReason>,
) -> String {
    let secs = if (actual_secs - actual_secs.round()).abs() < 0.05 {
        format!("{:.0} s", actual_secs)
    } else {
        format!("{:.1} s", actual_secs)
    };
    match reason {
        None => format!("Clip saved: {secs}"),
        Some(r) => format!(
            "Clip saved: {secs} ({}; {} s requested)",
            r.message_fragment(),
            requested_secs
        ),
    }
}

fn handle_save(
    config: &Config,
    video_ring: &SampleRing,
    audio_ring: &SampleRing,
    audio_mic_ring: Option<&SampleRing>,
    avc: Option<&AvcConfig>,
    width: u32,
    height: u32,
    fps: u32,
    audio: Option<&AudioState>,
    status: &SharedStatus,
    seconds: u32,
    shot: &Arc<ShotControl>,
    flow: Option<&crate::encoder::VideoFlow>,
) {
    if let Some(f) = flow {
        f.log_since_last("clip save");
    }
    set_status(status, |s| s.message = "Saving clip ...".to_string());
    let game_at_save = detect_auto_tag();
    let requested_secs = seconds;

    let result = (|| -> Result<Option<(
        PathBuf,
        f64,
        usize,
        usize,
        usize,
        f64,
        ClipAudioMeasure,
        bool,
        String,
        bool,
        Option<String>,
        bool,
    )>> {
        let avc = avc.ok_or_else(|| anyhow!("no video data yet (SPS/PPS missing)"))?;
        let (video_samples, range) = video_ring
            .samples_for_clip(seconds as i64 * 10_000_000)
            .ok_or_else(|| anyhow!("no keyframe in the buffer yet"))?;
        let keyframe_late = range.start_pts > range.wanted_start_pts;
        // No silent black clip: skip the save when most frames have no picture.
        let black_frames = video_samples.iter().filter(|s| s.black).count();
        if !video_samples.is_empty() && black_frames * 2 > video_samples.len() {
            return Ok(None);
        }
        let separate = config.separate_audio_tracks;
        // Audio coverage check: after an audio setting change the audio
        // pipeline restarts and its ring fills up again. Wait up to one second
        // for late packets, then pad the missing tail with silent AAC frames so
        // the audio track always reaches the video length. Both steps are
        // logged with real numbers.
        let window_100ns = range.end_pts.saturating_sub(range.start_pts).max(0);
        let target_frames = (((window_100ns.max(1) as f64 / 10_000_000.0) * 48_000.0 / 1024.0)
            .round()
            .max(1.0)) as usize;
        let tolerance = crate::buffer::AAC_JITTER_TOLERANCE_FRAMES as usize;
        let mut audio_wait_ms: u64 = 0;
        let mut audio_wait_start_frames = 0usize;
        let (audio_samples, partial_audio, mic_samples) = {
            let mut have_before = audio_ring.slot_count();
            let mut stale = 0u32;
            loop {
                let (a, p) = audio_ring.audio_for_clip_window(
                    range.start_pts,
                    range.end_pts,
                    AUDIO_FRAME_100NS,
                );
                let m = match audio_mic_ring {
                    Some(ring) if separate => ring
                        .audio_for_clip_window(range.start_pts, range.end_pts, AUDIO_FRAME_100NS)
                        .0,
                    _ => Vec::new(),
                };
                let have = a.len().max(m.len());
                if have + tolerance >= target_frames || audio_wait_ms >= AUDIO_WAIT_MAX_MS {
                    break (a, p, m);
                }
                let filled = audio_ring.slot_count();
                if filled == have_before {
                    stale += 1;
                    if stale >= 4 {
                        // No new audio packets arrive: waiting will not help.
                        break (a, p, m);
                    }
                } else {
                    stale = 0;
                }
                have_before = filled;
                if audio_wait_start_frames == 0 && have > 0 {
                    audio_wait_start_frames = have;
                }
                thread::sleep(Duration::from_millis(AUDIO_WAIT_STEP_MS));
                audio_wait_ms += AUDIO_WAIT_STEP_MS;
            }
        };
        let game_measure = ClipAudioMeasure::from_samples(&audio_samples);
        let mic_measure = ClipAudioMeasure::from_samples(&mic_samples);
        let audio_measure = if separate {
            ClipAudioMeasure {
                blocks: game_measure.blocks.max(mic_measure.blocks),
                system_hits: game_measure.system_hits,
                microphone_hits: mic_measure.microphone_hits,
                system_peak: game_measure.system_peak,
                microphone_peak: mic_measure.microphone_peak,
            }
        } else {
            game_measure
        };
        let mic_silent = separate && mic_measure.microphone_peak <= MIC_SIGNAL_PEAK;
        // Always prepare one raw silent AAC frame: it pads the tail of a short
        // audio track (and builds a fully silent extra track when separate
        // tracks are on).
        let silent_aac =
            crate::encoder::silence_aac_frame(config.audio_bitrate_bps(), config.audio_channels());
        // When the PC audio source is online, the clip always gets an audio
        // track, also when the restarted pipeline has not delivered a packet
        // yet: the track is then built from silent AAC frames to video length.
        let force_audio_track = audio.map(|a| a.system.is_online()).unwrap_or(false);
        let audio_pad_frames = if silent_aac.is_some() {
            let main_have = audio_samples.len();
            let main_missing = target_frames.saturating_sub(main_have);
            let mic_missing = if separate {
                target_frames.saturating_sub(mic_samples.len())
            } else {
                0
            };
            let main_pad = if force_audio_track || audio_ring.slot_count() > 0 {
                main_missing
            } else {
                0
            };
            main_pad.max(mic_missing)
        } else {
            0
        };
        let audio_opt = if audio_samples.is_empty() {
            None
        } else {
            Some(audio_samples.as_slice())
        };
        let mic_opt = if separate {
            Some(mic_samples.as_slice())
        } else {
            None
        };
        let bytes = assemble_clip(&ClipInput {
            width,
            height,
            fps,
            sps: &avc.sps,
            pps: &avc.pps,
            video_samples: &video_samples,
            audio_samples: audio_opt,
            audio_samples_mic: mic_opt,
            audio_bitrate_bps: config.audio_bitrate_bps(),
            audio_channels: config.audio_channels(),
            silent_aac: silent_aac.as_deref(),
            force_audio_track,
        })?;
        let size = bytes.len();
        let video_count = video_samples.len();
        let audio_count = audio_samples.len();
        let audio_seconds = audio_count as f64 * 1024.0 / 48_000.0;
        let audio_wait_note = format!(
            "{}|{}|{}|{}|{}|{}|{}",
            audio_wait_ms,
            audio_wait_start_frames,
            audio_count,
            audio_pad_frames,
            target_frames,
            if force_audio_track { 1 } else { 0 },
            if silent_aac.is_some() { 1 } else { 0 }
        );
        let (save_dir, dir_note) = config.resolve_target_dir_for(game_at_save.as_deref());
        if let Some(note) = &dir_note {
            log::warn(&format!("Clip folder fallback: {note}"));
        }
        let path = write_clip(&save_dir, &bytes, SystemTime::now())?;
        shot.request_thumb(thumbs::thumb_path_for(&path));
        storage::enforce_limit(config);
        let seconds = (range.end_pts - range.start_pts) as f64 / 10_000_000.0;
        Ok(Some((
            path,
            seconds,
            size,
            video_count,
            audio_count,
            audio_seconds,
            audio_measure,
            partial_audio,
            audio_wait_note,
            mic_silent,
            dir_note,
            keyframe_late,
        )))
    })();

    match result {
        Ok(None) => {
            log::warn(NO_PICTURE_LOG);
            set_status(status, |s| {
                s.last_clip = None;
                // Bump the event counter so the UI shows the message/toast.
                s.clip_count = s.clip_count.saturating_add(1);
                s.last_kind = "nopicture".to_string();
                s.last_no_audio = false;
                s.last_game = None;
                s.message = NO_PICTURE_MSG.to_string();
                s.error = None;
            });
        }
        Ok(Some((
            path,
            seconds,
            size,
            video_count,
            audio_count,
            audio_seconds,
            audio_measure,
            partial_audio,
            audio_wait_note,
            _mic_silent,
            dir_note,
            keyframe_late,
        ))) => {
            let ring_span_secs = match (video_ring.newest_pts(), video_ring.oldest_pts()) {
                (Some(newest), Some(oldest)) => {
                    newest.saturating_sub(oldest) as f64 / 10_000_000.0
                }
                _ => 0.0,
            };
            let byte_limited = video_ring.byte_pruned() > 0;
            let short_reason = clip_short_reason(
                seconds,
                requested_secs,
                ring_span_secs,
                keyframe_late,
                byte_limited,
            );
            let limit_mb = video_ring
                .max_bytes()
                .map(|b| b as f64 / (1024.0 * 1024.0))
                .unwrap_or(0.0);
            if let Some(reason) = short_reason {
                log::warn(&format!(
                    "Clip shorter than requested: saved {:.1} s of {} s; reason: {}; ring span {:.1} s, video bytes {:.2} MB (limit {:.0} MB), byte-limited {} times, dropped packets {}, keyframe late {}",
                    seconds,
                    requested_secs,
                    reason.message_fragment(),
                    ring_span_secs,
                    video_ring.bytes() as f64 / (1024.0 * 1024.0),
                    limit_mb,
                    video_ring.byte_pruned(),
                    video_ring.dropped(),
                    keyframe_late
                ));
            } else {
                log::info(&format!(
                    "Clip length check: saved {:.1} s of {} s requested; ring span {:.1} s, video bytes {:.2} MB (limit {:.0} MB)",
                    seconds,
                    requested_secs,
                    ring_span_secs,
                    video_ring.bytes() as f64 / (1024.0 * 1024.0),
                    limit_mb
                ));
            }
            // Genau diese Zeile steht auch in Konsole und Logdatei.
            log::info(&format!(
                "saved: {} ({:.1} s, {:.2} MB, without re-encoding)",
                path.display(),
                seconds,
                size as f64 / (1024.0 * 1024.0)
            ));
            let achieved_fps = if seconds > 0.0 {
                video_count as f64 / seconds
            } else {
                0.0
            };
            log::info(&format!(
                "Video track in the clip: {video_count} frames in {:.2} s ({:.1} fps), timestamps from QPC.",
                seconds, achieved_fps
            ));
            // One audio summary per clip: real source state, signal in the
            // saved clip window and the result.
            let (sys_state, mic_state) = match audio {
                Some(a) => {
                    let sys = if a.system.is_online() {
                        format!("available [{}]", a.system.label())
                    } else {
                        "unavailable (retrying)".to_string()
                    };
                    let mic = if !a.microphone_enabled {
                        "off".to_string()
                    } else if a.microphone.is_online() {
                        format!("available [{}]", a.microphone.label())
                    } else {
                        "unavailable (retrying)".to_string()
                    };
                    (sys, mic)
                }
                None => ("unavailable".to_string(), "unavailable".to_string()),
            };
            // Honest audio coverage line: waited time, real audio and padding.
            let wait_parts: Vec<&str> = audio_wait_note.split('|').collect();
            let waited_ms: u64 = wait_parts.first().and_then(|v| v.parse().ok()).unwrap_or(0);
            let first_frames: usize = wait_parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
            let pad_frames: usize = wait_parts.get(3).and_then(|v| v.parse().ok()).unwrap_or(0);
            let target_frames: usize = wait_parts.get(4).and_then(|v| v.parse().ok()).unwrap_or(0);
            let forced_track = wait_parts.get(5).copied() == Some("1");
            let silent_ready = wait_parts.get(6).copied() == Some("1");
            let pad_secs = pad_frames as f64 * 1024.0 / 48_000.0;
            let has_audio = audio_count > 0 && audio_measure.has_signal();
            let track_text = if audio_count == 0 && forced_track && silent_ready {
                format!(
                    "YES, silent (0 real AAC frames, {pad_frames} silent frames padded to the video length)"
                )
            } else if audio_count == 0 {
                "NO".to_string()
            } else {
                format!("YES, {audio_count} AAC frames ({audio_seconds:.2} s)")
            };
            let partial_text = if partial_audio {
                format!("partial audio ({audio_seconds:.2} of {seconds:.2} s); ")
            } else {
                String::new()
            };
            let mut fix_bits: Vec<String> = Vec::new();
            if waited_ms > 0 {
                fix_bits.push(format!(
                    "waited {waited_ms} ms for late audio packets ({first_frames} -> {audio_count} frames)"
                ));
            }
            if pad_frames > 0 {
                fix_bits.push(format!(
                    "padded {pad_frames} silent AAC frames ({pad_secs:.2} s) to match the video length"
                ));
            }
            let audio_fix_text = if fix_bits.is_empty() {
                String::new()
            } else {
                format!("audio coverage: {}; ", fix_bits.join("; "))
            };
            if waited_ms > 0 {
                log::info(&format!(
                    "Audio coverage: waited {waited_ms} ms for late audio packets ({} -> {} frames of {} needed).",
                    first_frames, audio_count, target_frames
                ));
            }
            if pad_frames > 0 {
                log::warn(&format!(
                    "Audio track was short: {} real frames ({audio_seconds:.2} s of {seconds:.2} s video); padded {pad_frames} silent AAC frames ({pad_secs:.2} s) so the track matches the video length.",
                    audio_count
                ));
            }
            // A clip without signal while the PC audio source is online: say
            // how long the loopback has been silent and what that means.
            let silence_note = if has_audio {
                String::new()
            } else {
                match audio {
                    Some(a) if a.system.is_online() => format!(
                        "; loopback silent for {:.0} s (if sound played elsewhere: that app bypasses the Windows mix, e.g. ASIO or exclusive mode)",
                        a.system.silent_ms() as f64 / 1000.0
                    ),
                    _ => String::new(),
                }
            };
            let details = format!(
                "{partial_text}{audio_fix_text}audio track: {track_text}; PC audio: {sys_state} (signal in {}/{} blocks, peak {:.3}); microphone: {mic_state} (signal in {}/{} blocks, peak {:.3}){silence_note}; result: {}",
                audio_measure.system_hits,
                audio_measure.blocks,
                audio_measure.system_peak,
                audio_measure.microphone_hits,
                audio_measure.blocks,
                audio_measure.microphone_peak,
                if has_audio { "has audio" } else { "no audio" }
            );
            if has_audio {
                log::info(&format!("Clip saved with audio: {} ({details})", path.display()));
            } else if config.separate_audio_tracks {
                log::warn(&format!(
                    "Clip saved with silent audio tracks (2 tracks present, no signal in either): {} ({details})",
                    path.display()
                ));
            } else {
                log::warn(&format!("Clip saved with no audio: {} ({details})", path.display()));
            }
            set_status(status, |s| {
                s.last_clip = Some(path.clone());
                s.clip_count = s.clip_count.saturating_add(1);
                s.last_kind = "clip".to_string();
                s.last_no_audio = !has_audio;
                s.last_game = game_at_save;
                s.last_session_id = None;
                let base = clip_length_message(seconds, requested_secs, short_reason);
                s.message = match &dir_note {
                    Some(note) => format!("{base}, {note}"),
                    None => base,
                };
                s.error = None;
            });
        }
        Err(e) => {
            log::error(&format!("Saving failed: {e:#}"));
            let msg = "Could not save the clip. Check free disk space and try again.".to_string();
            set_status(status, |s| {
                s.last_kind = "error".to_string();
                s.message = msg.clone();
                s.error = Some(msg);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_clip_message_states_reason_and_target() {
        assert_eq!(
            clip_length_message(9.0, 30, Some(ClipShortReason::BufferFilling)),
            "Clip saved: 9 s (buffer was still filling; 30 s requested)"
        );
        assert_eq!(
            clip_length_message(9.0, 30, Some(ClipShortReason::MemoryLimit)),
            "Clip saved: 9 s (ring buffer memory limit reached; 30 s requested)"
        );
        assert_eq!(
            clip_length_message(12.5, 60, Some(ClipShortReason::KeyframeGap)),
            "Clip saved: 12.5 s (no keyframe for the full length yet; 60 s requested)"
        );
    }

    #[test]
    fn full_length_clip_message_has_no_warning() {
        assert_eq!(clip_length_message(30.0, 30, None), "Clip saved: 30 s");
        assert_eq!(clip_length_message(29.8, 30, None), "Clip saved: 29.8 s");
    }

    #[test]
    fn short_clip_reason_uses_measured_values() {
        // Ring was still filling: short ring span, no byte drops.
        assert_eq!(
            clip_short_reason(9.0, 30, 9.0, false, false),
            Some(ClipShortReason::BufferFilling)
        );
        // Memory limit dropped old packets although time retention would fit.
        assert_eq!(
            clip_short_reason(9.0, 30, 9.0, false, true),
            Some(ClipShortReason::MemoryLimit)
        );
        // Full time span exists, but the first keyframe is too late.
        assert_eq!(
            clip_short_reason(20.0, 30, 30.0, true, false),
            Some(ClipShortReason::KeyframeGap)
        );
        // A short ring is "still filling" even though the wanted start is
        // before the oldest packet (so the keyframe flag is also late).
        assert_eq!(
            clip_short_reason(9.0, 30, 9.0, true, false),
            Some(ClipShortReason::BufferFilling)
        );
        assert_eq!(clip_short_reason(30.0, 30, 30.0, false, false), None);
        assert_eq!(clip_short_reason(29.6, 30, 30.0, false, false), None);
    }

    #[test]
    fn game_mode_switches_pause_and_resume_in_every_direction() {
        use ModeAction::*;
        // Only in games without a game: paused with scene "off".
        assert_eq!(mode_action("games", true, "off", false), CheckGame);
        // Switching to Always resumes and enters the clip scene. This was the
        // bug: the scene stayed "off", so the next game check saw no change.
        assert_eq!(mode_action("always", true, "off", false), Resume);
        // Running capture inside Always -> Only in games checks the game; the
        // scene is "clips", so a missing game gives desired "off" != scene.
        assert_eq!(mode_action("games", false, "clips", false), CheckGame);
        // Only in games (paused, scene off) -> Hotkey resumes.
        assert_eq!(mode_action("toggle", true, "off", false), Resume);
        // Hotkey pause in toggle mode stays paused.
        assert_eq!(mode_action("toggle", true, "clips", false), KeepHotkeyPause);
        // Hotkey pause -> Always resumes.
        assert_eq!(mode_action("always", true, "clips", false), Resume);
        // Running sessions keep their scene; plain running syncs to clips.
        assert_eq!(mode_action("always", false, "session", true), KeepSession);
        assert_eq!(mode_action("always", false, "off", false), Active);
        assert_eq!(mode_action("toggle", false, "clips", false), Active);
        assert_eq!(mode_action("other", false, "clips", false), NoChange);
    }

    #[test]
    fn hotkey_toggle_cycles_pause_and_resume_with_long_session() {
        use HotkeyAction::*;
        // Clip capture runs while a long recording (F12) runs in parallel.
        let mut clip_running = true;
        let mut paused = false;
        // pause -> resume -> pause -> resume, arbitrary many times.
        for _ in 0..3 {
            assert_eq!(hotkey_action(clip_running, paused), Pause);
            clip_running = false;
            paused = true;
            // The long session is still running here. It does not affect the
            // clip toggle, so the next F7 press resumes.
            assert_eq!(hotkey_action(clip_running, paused), Resume);
            clip_running = true;
            paused = false;
        }
        // A hotkey pause kept when switching to Hotkey on/off does not block
        // the next F7 resume.
        assert_eq!(
            mode_action("toggle", true, "clips", false),
            ModeAction::KeepHotkeyPause
        );
        assert_eq!(hotkey_action(false, true), Resume);
        // Game-scene pause in toggle mode resumes on mode change, not kept.
        assert_eq!(mode_action("toggle", true, "off", false), ModeAction::Resume);
    }

    #[test]
    fn long_spool_writes_reads_back_and_cleans_up() {
        use std::io::{Read, Seek, SeekFrom};
        let mut spool = LongSpool::create().unwrap();
        let path = spool.path.clone();
        assert!(path.exists());
        let a = spool.append(b"hello ").unwrap();
        let b = spool.append(b"world").unwrap();
        assert_eq!(a, 0);
        assert_eq!(b, 6);
        assert_eq!(spool.written, 11);
        let mut f = spool.take_file().unwrap();
        f.seek(SeekFrom::Start(b)).unwrap();
        let mut buf = [0u8; 5];
        f.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"world");
        drop(f);
        spool.cleanup();
        assert!(!path.exists(), "spool file must be gone after cleanup");
        // Second cleanup is harmless.
        spool.cleanup();
    }

    #[test]
    fn long_spool_append_failure_sets_an_honest_error_and_cleanup_removes_the_file() {
        let mut spool = LongSpool::create().unwrap();
        let path = spool.path.clone();
        assert!(spool.append(b"ok").is_ok());
        // Simulate a closed/broken spool file (as after a write failure).
        spool.file = None;
        let err = spool.append(b"more").unwrap_err();
        assert!(err.contains("spool file"), "unexpected text: {err}");
        assert!(spool.error.is_some());
        spool.cleanup();
        assert!(!path.exists());
    }

    #[test]
    fn part_file_pattern_is_strict() {
        assert_eq!(part_file_owner("saintclip_long_20261226_071700.mp4.p1234.part"), Some(Some(1234)));
        assert_eq!(part_file_owner("saintclip_20261226_072044.mp4.p1234.part"), Some(Some(1234)));
        assert_eq!(part_file_owner("saintclip_20261226_072044_2.mp4.p77.part"), Some(Some(77)));
        assert_eq!(part_file_owner("saintclip_20261226_072149_trim.mp4.p1234.part"), Some(Some(1234)));
        assert_eq!(part_file_owner("saintclip_20261226_072149_trim_2.mp4.p5.part"), Some(Some(5)));
        assert_eq!(part_file_owner("saintclip_long_20261226_071700.mp4.p1.part"), Some(Some(1)));
        assert_eq!(part_file_owner("saintclip_long_20261226_071700.mp4.part"), Some(None));
        assert_eq!(part_file_owner("saintclip_20261226_071700_2.mp4.part"), Some(None));
        assert_eq!(part_file_owner("saintclip_20261226_072149_trim.mp4.part"), Some(None));
        for foreign in [
            "other_20261226_071700.mp4.part",
            "saintclip_20261226_071700.mkv.p1234.part",
            "saintclip_20261226_071700.mp4.p1234.part.bak",
            "saintclip_20261226_071700.mp4.part.tmp",
            "saintclip_abc_071700.mp4.p1.part",
            "saintclip_long_20261226.mp4.p1.part",
            "saintclip_20261226_071700.mp4.px.part",
            "saintclip_20261226_071700.mp4.p.part",
            "foo.part",
            "saintclip_20261226_071700.mp4",
        ] {
            assert_eq!(part_file_owner(foreign), None, "must not match: {foreign}");
        }
    }

    #[test]
    fn cleanup_stale_parts_removes_dead_pids_and_keeps_live_and_foreign() {
        let root = std::env::temp_dir().join(format!("saintclip_test_parts_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let game = root.join("Other Games");
        let valorant = root.join("Valorant");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::create_dir_all(&valorant).unwrap();
        let dead = game.join("saintclip_long_20261226_071700.mp4.p4294967290.part");
        let dead_clip = valorant.join("saintclip_20261226_072044.mp4.p4294967290.part");
        let live = game.join("saintclip_20261226_072044.mp4.p4321.part");
        let nopid = game.join("saintclip_long_20261226_071700.mp4.part");
        let foreign1 = game.join("other_20261226_071700.mp4.part");
        let foreign2 = game.join("saintclip_long_20261226_071700.mp4.part.bak");
        let foreign3 = game.join("saintclip_20261226_071700.mp4");
        for p in [&dead, &dead_clip, &live, &nopid, &foreign1, &foreign2, &foreign3] {
            std::fs::write(p, b"x").unwrap();
        }
        let live_check = |pid: u32| pid == 4321;
        // Fresh files: a dead PID's leftover is removed, a running instance's
        // file, a young PID-less name and foreign files stay.
        let (n, _) = cleanup_stale_parts_in(&root, SystemTime::now(), 0, &live_check);
        assert_eq!(n, 2);
        assert!(!dead.exists(), "dead pid leftover must be removed");
        assert!(!dead_clip.exists(), "dead pid leftover in a game folder must be removed");
        assert!(live.exists(), "file of a running instance must stay");
        assert!(nopid.exists(), "young pid-less name must stay");
        assert!(foreign1.exists() && foreign2.exists() && foreign3.exists(), "foreign files must stay");
        // Ten minutes later the PID-less name is stale and goes too.
        let now = SystemTime::now() + std::time::Duration::from_secs(600);
        let (n2, _) = cleanup_stale_parts_in(&root, now, 0, &live_check);
        assert_eq!(n2, 1);
        assert!(!nopid.exists(), "old pid-less leftover must be removed");
        assert!(live.exists() && foreign1.exists() && foreign2.exists() && foreign3.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn spooled_audio_payloads_are_cut_to_the_video_length() {
        let silent = [0x21u8, 0x10, 0x04];
        let meta: Vec<AudioMeta> = (0..60)
            .map(|i| AudioMeta { offset: i * 3, size: 3, system_peak: 0.0, mic_peak: 0.0 })
            .collect();
        // 60 real frames (1.28 s) for a 1.0 s video: cut to 47 frames.
        let p = spooled_audio_payloads(&meta, false, 10_000_000, Some(&silent)).unwrap();
        assert_eq!(p.len(), 47);
        assert!(p.iter().all(|x| matches!(x, SamplePayload::Spool { .. })));
    }

    #[test]
    fn spool_write_error_names_a_full_disk() {
        let full = std::io::Error::from_raw_os_error(112);
        assert_eq!(spool_write_error(&full), "the disk is full");
        let other = std::io::Error::from_raw_os_error(5);
        assert!(spool_write_error(&other).contains("writing to the disk failed"));
    }

    #[test]
    fn cleanup_stale_spools_removes_old_files_only() {
        let dir = std::env::temp_dir();
        let stale = dir.join(format!(
            "saintclip_long_spool_4294967290_{}_0.tmp",
            std::process::id()
        ));
        let keep = dir.join(format!("other_test_{}.tmp", std::process::id()));
        // Foreign-looking names must stay too: wrong prefix, wrong suffix,
        // non-numeric parts, too many parts.
        let keep2 = dir.join(format!("sc33_{}.tmp", std::process::id()));
        let keep3 = dir.join("saintclip_long_spool_abc_1_0.tmp");
        let keep4 = dir.join("saintclip_long_spool_4294967290_1_0.dat");
        std::fs::write(&stale, b"x").unwrap();
        for k in [&keep, &keep2, &keep3, &keep4] {
            std::fs::write(k, b"x").unwrap();
        }
        cleanup_stale_spools();
        assert!(!stale.exists(), "stale spool must be removed");
        for k in [&keep, &keep2, &keep3, &keep4] {
            assert!(k.exists(), "unrelated temp file must stay: {}", k.display());
            let _ = std::fs::remove_file(k);
        }
    }

    #[test]
    fn long_spool_name_pattern_is_strict() {
        assert!(is_long_spool_name("saintclip_long_spool_1234_1798256788526_0.tmp"));
        assert!(!is_long_spool_name("saintclip_long_spool_1234_0.tmp"));
        assert!(!is_long_spool_name("saintclip_long_spool_1234_x_0.tmp"));
        assert!(!is_long_spool_name("saintclip_long_spool_1234_0_0_0.tmp"));
        assert!(!is_long_spool_name("sc32_perf.ps1"));
        assert!(!is_long_spool_name("saintclip_long_spool_1234__0.tmp"));
        assert!(!is_long_spool_name("other_long_spool_1234_0_0.tmp"));
    }

    #[test]
    fn spooled_audio_payloads_follow_the_clip_audio_rules() {
        let meta = vec![
            AudioMeta { offset: 0, size: 3, system_peak: 0.0, mic_peak: 0.0 },
            AudioMeta { offset: 3, size: 4, system_peak: 0.0, mic_peak: 0.0 },
        ];
        let silent = [0x21u8, 0x10, 0x04];
        // 1.0 s video = 47 AAC frames at 48 kHz / 1024.
        let p = spooled_audio_payloads(&meta, false, 10_000_000, Some(&silent)).unwrap();
        assert_eq!(p.len(), 47);
        assert!(matches!(p[0], SamplePayload::Spool { offset: 0, len: 3 }));
        assert!(matches!(p[1], SamplePayload::Spool { offset: 3, len: 4 }));
        assert!(matches!(p[2], SamplePayload::Bytes(b) if b == &silent));
        // Empty track without force stays absent; with force it becomes silence.
        assert!(spooled_audio_payloads(&[], false, 10_000_000, Some(&silent)).is_none());
        let forced = spooled_audio_payloads(&[], true, 10_000_000, Some(&silent)).unwrap();
        assert_eq!(forced.len(), 47);
        assert!(forced.iter().all(|p| matches!(p, SamplePayload::Bytes(_))));
        // Empty track with force but no silent frame cannot be built.
        assert!(spooled_audio_payloads(&[], true, 10_000_000, None).is_none());
    }

    #[test]
    fn audio_measure_from_meta_matches_the_sample_based_measure() {
        let meta = vec![
            AudioMeta { offset: 0, size: 3, system_peak: 0.0, mic_peak: 0.0 },
            AudioMeta { offset: 3, size: 3, system_peak: 0.5, mic_peak: 0.0 },
            AudioMeta { offset: 6, size: 3, system_peak: 0.2, mic_peak: 0.01 },
        ];
        let samples: Vec<EncodedSample> = meta
            .iter()
            .map(|m| EncodedSample {
                pts: 0,
                duration: 1,
                data: Vec::new(),
                keyframe: true,
                audio_system_peak: m.system_peak,
                audio_mic_peak: m.mic_peak,
                black: false,
            })
            .collect();
        let a = audio_measure_from_meta(&meta);
        let b = ClipAudioMeasure::from_samples(&samples);
        assert_eq!(a.blocks, b.blocks);
        assert_eq!(a.system_hits, b.system_hits);
        assert_eq!(a.microphone_hits, b.microphone_hits);
        assert_eq!(a.system_peak, b.system_peak);
        assert_eq!(a.microphone_peak, b.microphone_peak);
    }
}
