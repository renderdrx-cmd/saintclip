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

use crate::audio::{start_audio, AudioPipeline, AudioStats, VolumeControl};
use crate::buffer::{EncodedSample, SampleRing};
use crate::capture::{monitor_size, spawn_capture_worker, ShotControl};
use crate::clip::{assemble_clip, write_clip, ClipInput};
use crate::config::Config;
use crate::encoder::{
    spawn_audio_worker, spawn_video_worker, AvcConfig, RawAudioBlock, RawVideoFrame, VideoParams,
};
use crate::log;
use anyhow::{anyhow, bail, Context, Result};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};
use windows::Win32::Media::MediaFoundation::{MFStartup, MFSTARTUP_FULL, MF_VERSION};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

/// Gemeinsamer Zustand fuer die UI-Anzeige.
#[derive(Debug, Clone)]
pub struct Status {
    /// "Startet ...", "Laeuft", "Fehler"
    pub state: String,
    /// Aktiver Video-Encoder inkl. Hardware/Software.
    pub encoder: String,
    /// Aufnahmegroesse (Monitor -> NV12).
    pub capture: String,
    /// Aktive Audioquellen.
    pub audio: String,
    /// Letzte Meldung (z. B. "Gespeichert - 20,3 s").
    pub message: String,
    pub last_clip: Option<PathBuf>,
    pub clip_count: u32,
    /// Aktuelle Groesse der Ringpuffer (Video + Audio) in Bytes.
    pub buffer_bytes: usize,
    /// True, solange eine lange Aufnahme laeuft.
    pub long_recording: bool,
    pub error: Option<String>,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            state: "Startet ...".to_string(),
            encoder: "-".to_string(),
            capture: "-".to_string(),
            audio: "wartet".to_string(),
            message: "Bereit.".to_string(),
            last_clip: None,
            clip_count: 0,
            buffer_bytes: 0,
            long_recording: false,
            error: None,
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
        .spawn(move || engine_thread_main(config, status_for_thread, rx, tx_for_thread))
        .expect("Engine-Thread konnte nicht gestartet werden");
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

fn engine_thread_main(
    config: Config,
    status: SharedStatus,
    rx: Receiver<EngineEvent>,
    tx: Sender<EngineEvent>,
) {
    if let Err(e) = run_engine(config, &status, rx, tx) {
        let msg = format!("{e:#}");
        log::error(&format!("Engine-Fehler: {msg}"));
        set_status(&status, |s| {
            s.state = "Fehler".to_string();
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
    raw_tx: Option<SyncSender<RawVideoFrame>>,
    width: u32,
    height: u32,
    source_width: u32,
    source_height: u32,
}

impl VideoPipeline {
    fn start(
        config: &Config,
        events: Sender<EngineEvent>,
        generation: u32,
        shot: Arc<ShotControl>,
    ) -> Result<Self> {
        let (src_w, src_h) =
            monitor_size(config.monitor).context("Monitor konnte nicht ermittelt werden")?;
        let target = config.target_dimensions(src_w, src_h);
        let bitrate = config.bitrate_bps(target.width, target.height);
        let gop = config.fps.max(1);
        log::info(&format!(
            "Video-Pipeline startet: Monitor {} {}x{} -> {}x{}, {} fps, {} kbit/s, Encoder '{}', Qualitaet '{}'",
            config.monitor,
            src_w,
            src_h,
            target.width,
            target.height,
            config.fps,
            bitrate / 1000,
            config.encoder,
            config.quality
        ));
        // Kleiner Puffer: haelt den Speicherbedarf niedrig; bei langsamen Encodern
        // werden lieber Frames verworfen als unbegrenzt gepuffert.
        let (raw_tx, raw_rx) = sync_channel::<RawVideoFrame>(2);
        let params = VideoParams {
            width: target.width,
            height: target.height,
            fps: config.fps,
            bitrate_bps: bitrate,
            gop_frames: gop,
            encoder: config.encoder.clone(),
        };
        let worker = spawn_video_worker(params, raw_rx, events.clone(), generation);
        let capture_stop = Arc::new(AtomicBool::new(false));
        let capture_worker = spawn_capture_worker(
            config.clone(),
            raw_tx.clone(),
            events,
            capture_stop.clone(),
            generation,
            shot.clone(),
        );
        Ok(Self {
            worker,
            capture_worker,
            capture_stop,
            shot,
            raw_tx: Some(raw_tx),
            width: target.width,
            height: target.height,
            source_width: src_w,
            source_height: src_h,
        })
    }

    fn stop(mut self) {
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
    stats: Arc<AudioStats>,
    system_label: Option<String>,
    microphone_label: Option<String>,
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
    let worker = spawn_audio_worker(pcm_rx, events, generation, config.audio_bitrate_bps());
    let mut system_label = None;
    let mut microphone_label = None;
    let pipeline = match start_audio(config, pcm_tx.clone(), volumes, stats.clone()) {
        Ok(p) => {
            let label = match &p.microphone_label {
                Some(mic) => format!("Systemton ({}) + Mikrofon ({})", p.system_label, mic),
                None => format!("Systemton ({})", p.system_label),
            };
            log::info(&format!(
                "Audioquellen: Systemton=ja ({}), Mikrofon={}",
                p.system_label,
                match &p.microphone_label {
                    Some(mic) => format!("ja ({mic})"),
                    None => "nein (in Konfiguration aus oder nicht verfuegbar)".to_string(),
                }
            ));
            log::info(&format!("Audio bereit: {label}"));
            set_status(status, |s| s.audio = label);
            system_label = Some(p.system_label.clone());
            microphone_label = p.microphone_label.clone();
            Some(p)
        }
        Err(e) => {
            let msg = format!("Audio nicht verfuegbar: {e:#}");
            log::warn(&format!(
                "Audioquellen: Systemton=nein, Mikrofon=nein ({msg})"
            ));
            set_status(status, |s| s.audio = msg);
            None
        }
    };
    drop(pcm_tx);
    AudioState {
        pipeline,
        worker: Some(worker),
        stats,
        system_label,
        microphone_label,
    }
}

fn apply_buffer_limits(video: &mut SampleRing, audio: &mut SampleRing, config: &Config) {
    let total = config.buffer_limit_bytes();
    let video_limit = (total * 4 / 5).max(1);
    let audio_limit = (total - video_limit).max(1);
    video.set_max_bytes(Some(video_limit));
    audio.set_max_bytes(Some(audio_limit));
}

fn run_engine(
    mut config: Config,
    status: &SharedStatus,
    rx: Receiver<EngineEvent>,
    tx: Sender<EngineEvent>,
) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL)
            .context("Media Foundation konnte nicht gestartet werden")?;
    }
    config.sanitize();

    let volumes = VolumeControl::new(config.system_volume, config.microphone_volume);
    let mut video_ring = SampleRing::new(config.video_retention_100ns());
    let mut audio_ring = SampleRing::new(config.audio_retention_100ns());
    apply_buffer_limits(&mut video_ring, &mut audio_ring, &config);

    let mut video_gen: u32 = 1;
    let mut audio_gen: u32 = 1;

    log::info(&format!(
        "Engine startet: Clip {} s, Puffer {} MB, Audio {} kbit/s",
        config.clip_seconds,
        config.buffer_mb,
        config.audio_bitrate_kbps
    ));
    set_status(status, |s| {
        s.state = "Startet ...".to_string();
        s.capture = "startet ...".to_string();
    });

    let shot = ShotControl::new();
    let mut paused = false;
    let mut video: Option<VideoPipeline> = None;
    let mut audio: Option<AudioState> = None;
    let mut long: Option<LongRec> = None;
    let mut long_gen: u32 = 100_000;
    let mut last_game: Option<String> = None;
    let mut next_game_check = Instant::now() + Duration::from_secs(5);
    let mut avc: Option<AvcConfig> = None;
    let mut shutting_down = false;

    if config.game_mode == "games" {
        match crate::game::detect() {
            Some(g) => {
                log::info(&format!("Spiel erkannt: {} ({})", g.name, g.exe));
                last_game = Some(g.name);
                let v = VideoPipeline::start(&config, tx.clone(), video_gen, shot.clone())
                    .context("Video-Pipeline konnte nicht gestartet werden")?;
                set_status(status, |s| {
                    s.capture = format!(
                        "{}x{} -> {}x{} @ max. {} fps",
                        v.source_width, v.source_height, v.width, v.height, config.fps
                    );
                    s.encoder = format!(
                        "wartet ({} kbit/s)",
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
                log::info("Spiel-Erkennung: kein Spiel aktiv, Capture wartet (Encoder frei).");
                paused = true;
                set_status(status, |s| {
                    s.state = "Pausiert".to_string();
                    s.capture = "pausiert".to_string();
                    s.encoder = "-".to_string();
                    s.audio = "pausiert".to_string();
                    s.message = "Kein Spiel aktiv – Aufnahme pausiert.".to_string();
                });
            }
        }
    } else {
        let v = VideoPipeline::start(&config, tx.clone(), video_gen, shot.clone())
            .context("Video-Pipeline konnte nicht gestartet werden")?;
        set_status(status, |s| {
            s.capture = format!(
                "{}x{} -> {}x{} @ max. {} fps",
                v.source_width, v.source_height, v.width, v.height, config.fps
            );
            s.encoder = format!(
                "wartet ({} kbit/s)",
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

    // --- Event-Schleife ---
    loop {
        // Spiel-Erkennung: nur im Modus "games", hoechstens alle 5 s, im
        // bestehenden Engine-Thread (kein zusaetzlicher Timer oder Thread).
        if config.game_mode == "games" && Instant::now() >= next_game_check {
            next_game_check = Instant::now() + Duration::from_secs(5);
            let found = crate::game::detect();
            match &found {
                Some(g) => {
                    if last_game.as_deref() != Some(g.name.as_str()) {
                        log::info(&format!("Spiel erkannt: {} ({})", g.name, g.exe));
                        last_game = Some(g.name.clone());
                    }
                    if video.is_none() && long.is_none() {
                        video_ring.clear();
                        audio_ring.clear();
                        avc = None;
                        video_gen = video_gen.wrapping_add(1).max(1);
                        match VideoPipeline::start(&config, tx.clone(), video_gen, shot.clone()) {
                            Ok(v) => {
                                log::info("Capture wieder gestartet (Spiel laeuft).");
                                paused = false;
                                set_status(status, |s| {
                                    s.state = "Startet ...".to_string();
                                    s.error = None;
                                    s.capture = format!(
                                        "{}x{} -> {}x{} @ max. {} fps",
                                        v.source_width, v.source_height, v.width, v.height, config.fps
                                    );
                                    s.encoder = format!(
                                        "wartet ({} kbit/s)",
                                        config.bitrate_bps(v.width, v.height) / 1000
                                    );
                                    s.message = "Einstellungen werden uebernommen ...".to_string();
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
                                let msg = format!("{e:#}");
                                log::error(&format!("Video-Start fehlgeschlagen: {msg}"));
                                set_status(status, |s| {
                                    s.state = "Fehler".to_string();
                                    s.error = Some(msg.clone());
                                    s.message = format!("Video: {msg}");
                                });
                            }
                        }
                    }
                }
                None => {
                    if video.is_some() && long.is_none() {
                        log::info("Spiel beendet, Capture pausiert.");
                        if let Some(v) = video.take() {
                            v.stop();
                        }
                        if let Some(a) = audio.take() {
                            a.stop();
                        }
                        video_ring.clear();
                        audio_ring.clear();
                        avc = None;
                        paused = true;
                        set_status(status, |s| {
                            s.state = "Pausiert".to_string();
                            s.capture = "pausiert".to_string();
                            s.encoder = "-".to_string();
                            s.audio = "pausiert".to_string();
                            s.message = "Kein Spiel aktiv – Aufnahme pausiert.".to_string();
                        });
                    }
                    last_game = None;
                }
            }
        }

        let event = if config.game_mode == "games" {
            let wait = next_game_check
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(20));
            match rx.recv_timeout(wait) {
                Ok(ev) => ev,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(ev) => ev,
                Err(_) => break,
            }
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
                            if let Some(c) = cfg {
                                l.avc = Some(c);
                            }
                            log::info(&format!("Lange Aufnahme: Encoder bereit ({label})."));
                        }
                    }
                    continue;
                }
                if reset {
                    video_ring.clear();
                    avc = None;
                } else if let Some(new_cfg) = &cfg {
                    if avc.as_ref().is_some_and(|old| old != new_cfg) {
                        // SPS/PPS haben sich geaendert: alte Pakete passen nicht mehr.
                        video_ring.clear();
                        avc = None;
                    }
                }
                if let Some(c) = cfg {
                    avc = Some(c);
                }
                set_status(status, |s| {
                    s.encoder = label;
                    if s.error.is_some() && s.state == "Fehler" {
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
                            l.video_samples.push(sample);
                        }
                    }
                    continue;
                }
                video_ring.push(sample);
                update_buffer_status(status, &video_ring, &audio_ring);
            }
            EngineEvent::AudioPacket { generation, sample } => {
                if generation != audio_gen {
                    if let Some(l) = long.as_mut() {
                        if generation == l.audio_gen_id {
                            l.audio_samples.push(sample);
                        }
                    }
                    continue;
                }
                audio_ring.push(sample);
                update_buffer_status(status, &video_ring, &audio_ring);
            }
            EngineEvent::VideoFatal { generation, message } => {
                if generation != video_gen {
                    let is_long = long.as_ref().is_some_and(|l| l.video_gen == generation);
                    if is_long {
                        log::error(&format!("Lange Aufnahme: Encoder-Fehler: {message}"));
                        if let Some(l) = long.take() {
                            finalize_long(l, &config, status);
                        }
                    }
                    continue;
                }
                log::error(&format!("Video-Encoder: {message}"));
                set_status(status, |s| {
                    s.encoder = "Fehler".to_string();
                    s.state = "Fehler".to_string();
                    s.error = Some(message.clone());
                    s.message = format!("Video: {message}");
                });
            }
            EngineEvent::AudioUnavailable { generation, message } => {
                if generation != audio_gen {
                    continue;
                }
                log::warn(&format!(
                    "Audio: {message} -> Audiospur fehlt im Clip (Systemton und Mikrofon nicht enthalten)."
                ));
                audio_ring.clear();
                set_status(status, |s| s.audio = message);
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
            } => {
                if generation != video_gen {
                    continue;
                }
                let fps = config.fps;
                let hotkey = config.hotkey.clone();
                let clip = config.clip_seconds;
                set_status(status, |s| {
                    s.capture =
                        format!("{source_width}x{source_height} -> {width}x{height} @ max. {fps} fps");
                    if s.state == "Startet ..." {
                        s.state = "Laeuft".to_string();
                        s.error = None;
                    }
                    s.message =
                        format!("Aufnahme laeuft. {hotkey} speichert die letzten {clip} s.");
                });
            }
            EngineEvent::CaptureError { generation, message } => {
                if generation != video_gen {
                    continue;
                }
                log::error(&format!("Capture: {message}"));
                set_status(status, |s| {
                    s.state = "Fehler".to_string();
                    s.error = Some(message.clone());
                    s.message = format!("Capture: {message}");
                });
            }
            EngineEvent::Save { seconds } => {
                if let Some(v) = video.as_ref() {
                    let secs = seconds.unwrap_or(config.clip_seconds);
                    handle_save(
                        &config,
                        &video_ring,
                        &audio_ring,
                        avc.as_ref(),
                        v.width,
                        v.height,
                        audio.as_ref(),
                        status,
                        secs,
                    );
                } else {
                    set_status(status, |s| {
                        s.message = "Speichern nicht moeglich: Aufnahme pausiert.".to_string();
                    });
                }
            }
            EngineEvent::Screenshot => {
                if let Some(v) = video.as_ref() {
                    let dir = config.resolved_save_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    let path = crate::screenshot::unique_png_path(&dir, SystemTime::now());
                    log::info(&format!("Screenshot angefordert: {}", path.display()));
                    v.shot.request(path);
                    set_status(status, |s| s.message = "Screenshot ...".to_string());
                } else {
                    set_status(status, |s| {
                        s.message = "Screenshot nicht moeglich: Aufnahme pausiert.".to_string();
                    });
                }
            }
            EngineEvent::ScreenshotSaved { path } => {
                log::info(&format!("Screenshot gespeichert: {}", path.display()));
                set_status(status, |s| {
                    s.last_clip = Some(path.clone());
                    s.clip_count = s.clip_count.saturating_add(1);
                    s.message = "Screenshot gespeichert".to_string();
                    s.error = None;
                });
            }
            EngineEvent::ScreenshotFailed { message } => {
                let msg = format!("Screenshot fehlgeschlagen: {message}");
                log::error(&msg);
                set_status(status, |s| {
                    s.message = msg.clone();
                    s.error = Some(msg);
                });
            }
            EngineEvent::LongToggle => {
                if let Some(l) = long.take() {
                    log::info("Lange Aufnahme wird beendet ...");
                    finalize_long(l, &config, status);
                } else {
                    long_gen = long_gen.wrapping_add(2).max(1);
                    let l_vg = long_gen;
                    let l_ag = long_gen.wrapping_add(1).max(1);
                    match VideoPipeline::start(&config, tx.clone(), l_vg, shot.clone()) {
                        Ok(v) => {
                            let width = v.width;
                            let height = v.height;
                            let audio_state = start_audio_state(
                                &config,
                                tx.clone(),
                                volumes.clone(),
                                l_ag,
                                status,
                            );
                            log::info(&format!(
                                "Lange Aufnahme gestartet (normale Datei, kein Ringpuffer): {}x{} @ max. {} fps",
                                width, height, config.fps
                            ));
                            long = Some(LongRec {
                                video: v,
                                audio: audio_state,
                                video_samples: Vec::new(),
                                audio_samples: Vec::new(),
                                avc: None,
                                start_pts: None,
                                end_pts: 0,
                                width,
                                height,
                                marks: Vec::new(),
                                video_gen: l_vg,
                                audio_gen_id: l_ag,
                            });
                            set_status(status, |s| {
                                s.long_recording = true;
                                s.message = "Lange Aufnahme laeuft ...".to_string();
                                s.error = None;
                            });
                        }
                        Err(e) => {
                            let msg = format!("Lange Aufnahme konnte nicht starten: {e:#}");
                            log::error(&msg);
                            set_status(status, |s| {
                                s.message = msg.clone();
                                s.error = Some(msg);
                            });
                        }
                    }
                }
            }
            EngineEvent::Bookmark => {
                if let Some(l) = long.as_mut() {
                    let secs = l.elapsed_secs();
                    l.marks.push(secs);
                    let n = l.marks.len();
                    log::info(&format!("Bookmark gesetzt: {} (Marke {n})", fmt_mark(secs)));
                    set_status(status, |s| {
                        s.message = format!("Marke {n} bei {} gesetzt", fmt_mark(secs));
                    });
                } else {
                    set_status(status, |s| {
                        s.message = "Bookmark nur waehrend langer Aufnahme".to_string();
                    });
                }
            }
            EngineEvent::GameToggle => {
                if config.game_mode != "toggle" {
                    set_status(status, |s| {
                        s.message = "Hotkey-Schalter ist nur im Modus \"An/Aus per Hotkey\" aktiv.".to_string();
                    });
                } else if video.is_some() || long.is_some() {
                    log::info("Aufnahme per Hotkey pausiert.");
                    if let Some(v) = video.take() {
                        v.stop();
                    }
                    if let Some(a) = audio.take() {
                        a.stop();
                    }
                    video_ring.clear();
                    audio_ring.clear();
                    avc = None;
                    paused = true;
                    set_status(status, |s| {
                        s.state = "Pausiert".to_string();
                        s.capture = "pausiert".to_string();
                        s.encoder = "-".to_string();
                        s.audio = "pausiert".to_string();
                        s.message = "Aufnahme pausiert (Hotkey).".to_string();
                    });
                } else {
                    log::info("Aufnahme per Hotkey fortgesetzt.");
                    video_ring.clear();
                    audio_ring.clear();
                    avc = None;
                    video_gen = video_gen.wrapping_add(1).max(1);
                    match VideoPipeline::start(&config, tx.clone(), video_gen, shot.clone()) {
                        Ok(v) => {
                            paused = false;
                            set_status(status, |s| {
                                s.state = "Startet ...".to_string();
                                s.error = None;
                                s.capture = format!(
                                    "{}x{} -> {}x{} @ max. {} fps",
                                    v.source_width, v.source_height, v.width, v.height, config.fps
                                );
                                s.encoder = format!(
                                    "wartet ({} kbit/s)",
                                    config.bitrate_bps(v.width, v.height) / 1000
                                );
                                s.message = "Aufnahme fortgesetzt.".to_string();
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
                            let msg = format!("Video-Start fehlgeschlagen: {e:#}");
                            log::error(&msg);
                            set_status(status, |s| {
                                s.state = "Fehler".to_string();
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
                    || new.fps != config.fps
                    || new.encoder != config.encoder
                    || new.quality != config.quality
                    || new.bitrate_mbps != config.bitrate_mbps
                    || new.capture_cursor != config.capture_cursor;
                let audio_changed = new.microphone != config.microphone
                    || new.audio_bitrate_kbps != config.audio_bitrate_kbps;
                let mode_changed = new.game_mode != config.game_mode;
                if video_changed
                    || audio_changed
                    || mode_changed
                    || new.hotkey != config.hotkey
                    || new.save_dir != config.save_dir
                    || new.toast != config.toast
                {
                    log::info(&format!(
                        "Konfiguration uebernommen: Clip {} s, {} fps, Aufloesung '{}', Encoder '{}', Bitrate {:?} Mbit/s, Puffer {} MB, Audio {} kbit/s, Hotkey {}",
                        new.clip_seconds,
                        new.fps,
                        new.resolution,
                        new.encoder,
                        new.bitrate_mbps,
                        new.buffer_mb,
                        new.audio_bitrate_kbps,
                        new.hotkey
                    ));
                }
                if long.is_some() && (video_changed || audio_changed) {
                    log::info("Lange Aufnahme wird wegen Einstellungswechsel beendet und gespeichert ...");
                    if let Some(l) = long.take() {
                        finalize_long(l, &config, status);
                    }
                }
                config = new;
                volumes.set(config.system_volume, config.microphone_volume);
                volumes.set_app_volumes(&config.app_volumes);
                video_ring.set_retention(config.video_retention_100ns());
                audio_ring.set_retention(config.audio_retention_100ns());
                apply_buffer_limits(&mut video_ring, &mut audio_ring, &config);
                update_buffer_status(status, &video_ring, &audio_ring);

                if video_changed && !paused {
                    if let Some(v) = video.take() {
                        v.stop();
                    }
                    video_ring.clear();
                    avc = None;
                    video_gen = video_gen.wrapping_add(1).max(1);
                    set_status(status, |s| {
                        s.state = "Startet ...".to_string();
                        s.error = None;
                        s.encoder = "wartet".to_string();
                        s.capture = "startet ...".to_string();
                        s.message = "Einstellungen werden uebernommen ...".to_string();
                    });
                                        match VideoPipeline::start(&config, tx.clone(), video_gen, shot.clone()) {
                        Ok(v) => {
                            set_status(status, |s| {
                                s.capture = format!(
                                    "{}x{} -> {}x{} @ max. {} fps",
                                    v.source_width, v.source_height, v.width, v.height, config.fps
                                );
                                s.encoder = format!(
                                    "wartet ({} kbit/s)",
                                    config.bitrate_bps(v.width, v.height) / 1000
                                );
                            });
                            video = Some(v);
                        }
                        Err(e) => {
                            let msg = format!("{e:#}");
                            log::error(&format!("Video-Neustart fehlgeschlagen: {msg}"));
                            set_status(status, |s| {
                                s.state = "Fehler".to_string();
                                s.encoder = "-".to_string();
                                s.capture = "-".to_string();
                                s.error = Some(msg.clone());
                                s.message = format!("Video: {msg}");
                            });
                        }
                    }
                }
                if audio_changed && !paused {
                    if let Some(a) = audio.take() {
                        a.stop();
                    }
                    audio_ring.clear();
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
                    match config.game_mode.as_str() {
                        "games" => {
                            next_game_check = Instant::now();
                        }
                        "always" => {
                            if paused {
                                paused = false;
                                last_game = None;
                                video_ring.clear();
                                audio_ring.clear();
                                avc = None;
                                video_gen = video_gen.wrapping_add(1).max(1);
                                match VideoPipeline::start(&config, tx.clone(), video_gen, shot.clone()) {
                                    Ok(v) => {
                                        set_status(status, |s| {
                                            s.state = "Startet ...".to_string();
                                            s.error = None;
                                            s.capture = format!(
                                                "{}x{} -> {}x{} @ max. {} fps",
                                                v.source_width, v.source_height, v.width, v.height, config.fps
                                            );
                                            s.encoder = format!(
                                                "wartet ({} kbit/s)",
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
                                    }
                                    Err(e) => {
                                        let msg = format!("{e:#}");
                                        log::error(&format!("Video-Start fehlgeschlagen: {msg}"));
                                        set_status(status, |s| {
                                            s.state = "Fehler".to_string();
                                            s.error = Some(msg.clone());
                                            s.message = format!("Video: {msg}");
                                        });
                                    }
                                }
                            }
                        }
                        _ => {}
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
        log::warn("Event-Kanal geschlossen; Engine wird beendet.");
    }
    log::info("Engine wird beendet ...");
    if let Some(l) = long.take() {
        log::info("Lange Aufnahme wird beim Beenden gespeichert ...");
        finalize_long(l, &config, status);
    }
    if let Some(v) = video.take() {
        v.stop();
    }
    if let Some(a) = audio.take() {
        a.stop();
    }
    drop(tx);
    log::info("Engine beendet.");
    Ok(())
}

/// Laufende lange Aufnahme (normale Datei, kein Ringpuffer).
struct LongRec {
    video: VideoPipeline,
    audio: AudioState,
    video_samples: Vec<EncodedSample>,
    audio_samples: Vec<EncodedSample>,
    avc: Option<AvcConfig>,
    start_pts: Option<i64>,
    end_pts: i64,
    width: u32,
    height: u32,
    marks: Vec<f64>,
    video_gen: u32,
    audio_gen_id: u32,
}

impl LongRec {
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

/// Beendet die lange Aufnahme, schreibt die MP4 und die Marken-Datei daneben.
fn finalize_long(long: LongRec, config: &Config, status: &SharedStatus) {
    let LongRec {
        video,
        audio,
        video_samples,
        audio_samples,
        avc,
        start_pts,
        end_pts,
        width,
        height,
        marks,
        ..
    } = long;
    video.stop();
    audio.stop();
    let result = (|| -> Result<(PathBuf, f64)> {
        let avc = avc.ok_or_else(|| anyhow!("noch keine Videodaten (SPS/PPS fehlen)"))?;
        if video_samples.is_empty() {
            bail!("keine Videodaten aufgezeichnet");
        }
        let audio_opt = if audio_samples.is_empty() {
            None
        } else {
            Some(audio_samples.as_slice())
        };
        let bytes = assemble_clip(&ClipInput {
            width,
            height,
            fps: config.fps,
            sps: &avc.sps,
            pps: &avc.pps,
            video_samples: &video_samples,
            audio_samples: audio_opt,
            audio_bitrate_bps: config.audio_bitrate_bps(),
        })?;
        let save_dir = config.resolved_save_dir();
        let path = write_clip(&save_dir, &bytes, SystemTime::now())?;
        if !marks.is_empty() {
            let sidecar = path.with_extension("bookmarks.txt");
            let mut text = String::new();
            for (i, m) in marks.iter().enumerate() {
                text.push_str(&format!("{}  Marke {}\r\n", fmt_mark(*m), i + 1));
            }
            if let Err(e) = std::fs::write(&sidecar, text) {
                log::warn(&format!("Marken-Datei konnte nicht geschrieben werden: {e}"));
            } else {
                log::info(&format!(
                    "Marken gespeichert: {} ({} Marken)",
                    sidecar.display(),
                    marks.len()
                ));
            }
        }
        let secs = match start_pts {
            Some(sp) => ((end_pts - sp).max(0)) as f64 / 10_000_000.0,
            None => 0.0,
        };
        Ok((path, secs))
    })();
    match result {
        Ok((path, secs)) => {
            log::info(&format!(
                "Lange Aufnahme gespeichert: {} ({:.1} s, {:.2} MB)",
                path.display(),
                secs,
                std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) as f64 / (1024.0 * 1024.0)
            ));
            set_status(status, |s| {
                s.last_clip = Some(path.clone());
                s.clip_count = s.clip_count.saturating_add(1);
                s.long_recording = false;
                s.message = format!("Lange Aufnahme gespeichert · {:.1} s", secs);
                s.error = None;
            });
        }
        Err(e) => {
            let msg = format!("Lange Aufnahme fehlgeschlagen: {e:#}");
            log::error(&msg);
            set_status(status, |s| {
                s.long_recording = false;
                s.message = msg.clone();
                s.error = Some(msg);
            });
        }
    }
}

fn update_buffer_status(status: &SharedStatus, video: &SampleRing, audio: &SampleRing) {
    let bytes = video.bytes() + audio.bytes();
    if let Ok(mut s) = status.lock() {
        s.buffer_bytes = bytes;
    }
}

fn handle_save(
    config: &Config,
    video_ring: &SampleRing,
    audio_ring: &SampleRing,
    avc: Option<&AvcConfig>,
    width: u32,
    height: u32,
    audio: Option<&AudioState>,
    status: &SharedStatus,
    seconds: u32,
) {
    set_status(status, |s| s.message = "Speichere Clip ...".to_string());

    let result = (|| -> Result<(PathBuf, f64, usize, usize, usize, f64)> {
        let avc = avc.ok_or_else(|| anyhow!("noch keine Videodaten (SPS/PPS fehlen)"))?;
        let (video_samples, range) = video_ring
            .samples_for_clip(seconds as i64 * 10_000_000)
            .ok_or_else(|| anyhow!("noch kein Keyframe im Puffer"))?;
        let audio_samples = audio_ring.audio_for_clip(range.start_pts, range.end_pts);
        let audio_opt = if audio_samples.is_empty() {
            None
        } else {
            Some(audio_samples.as_slice())
        };
        let bytes = assemble_clip(&ClipInput {
            width,
            height,
            fps: config.fps,
            sps: &avc.sps,
            pps: &avc.pps,
            video_samples: &video_samples,
            audio_samples: audio_opt,
            audio_bitrate_bps: config.audio_bitrate_bps(),
        })?;
        let size = bytes.len();
        let video_count = video_samples.len();
        let audio_count = audio_samples.len();
        let audio_seconds = audio_count as f64 * 1024.0 / 48_000.0;
        let save_dir = config.resolved_save_dir();
        let path = write_clip(&save_dir, &bytes, SystemTime::now())?;
        let seconds = (range.end_pts - range.start_pts) as f64 / 10_000_000.0;
        Ok((path, seconds, size, video_count, audio_count, audio_seconds))
    })();

    match result {
        Ok((path, seconds, size, video_count, audio_count, audio_seconds)) => {
            // Genau diese Zeile steht auch in Konsole und Logdatei.
            log::info(&format!(
                "gespeichert: {} ({:.1} s, {:.2} MB, ohne Nachkodieren)",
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
                "Videospur im Clip: {video_count} Frames in {:.2} s ({:.1} fps), Zeitstempel aus QPC.",
                seconds, achieved_fps
            ));
            // Klar protokollieren, ob und welche Audioquellen in der Spur sind.
            let system_label = audio.and_then(|a| a.system_label.as_deref());
            let mic_label = audio.and_then(|a| a.microphone_label.as_deref());
            if audio_count == 0 {
                log::warn(&format!(
                    "Audiospur im Clip: NEIN (keine AAC-Pakete im Zeitfenster). Systemton: {}, Mikrofon: {}",
                    match system_label {
                        Some(l) => format!("ja ({l})"),
                        None => "nein".to_string(),
                    },
                    match mic_label {
                        Some(l) => format!("ja ({l})"),
                        None => "nein".to_string(),
                    }
                ));
            } else {
                let snap = audio.map(|a| a.stats.snapshot());
                let (blocks, sys_sig, mic_sig, sys_peak, mic_peak) = match snap {
                    Some(s) => (
                        s.mixed_blocks,
                        s.system_signal_blocks,
                        s.mic_signal_blocks,
                        s.system_peak,
                        s.mic_peak,
                    ),
                    None => (0, 0, 0, 0.0, 0.0),
                };
                log::info(&format!(
                    "Audiospur im Clip: JA, {audio_count} AAC-Frames ({audio_seconds:.2} s). Systemton: {} [{}] (Signal in {sys_sig}/{blocks} Bloecken, Peak {sys_peak:.3}); Mikrofon: {} [{}] (Signal in {mic_sig}/{blocks} Bloecken, Peak {mic_peak:.3}); Messwerte seit Aufnahmestart.",
                    match system_label {
                        Some(_) => "ja",
                        None => "nein",
                    },
                    system_label.unwrap_or("aus/nicht verfuegbar"),
                    match mic_label {
                        Some(_) => "ja",
                        None => "nein",
                    },
                    mic_label.unwrap_or("aus/nicht verfuegbar"),
                ));
            }
            set_status(status, |s| {
                s.last_clip = Some(path.clone());
                s.clip_count = s.clip_count.saturating_add(1);
                s.message = format!("Gespeichert · {:.1} s", seconds);
                s.error = None;
            });
        }
        Err(e) => {
            let msg = format!("Speichern fehlgeschlagen: {e:#}");
            log::error(&msg);
            set_status(status, |s| {
                s.message = msg.clone();
                s.error = Some(msg);
            });
        }
    }
}
