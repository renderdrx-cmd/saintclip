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
use crate::capture::{monitor_size, spawn_capture_worker};
use crate::clip::{assemble_clip, write_clip, ClipInput};
use crate::config::Config;
use crate::encoder::{
    spawn_audio_worker, spawn_video_worker, AvcConfig, RawAudioBlock, RawVideoFrame, VideoParams,
};
use crate::log;
use anyhow::{anyhow, Context, Result};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::SystemTime;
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
    Save,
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
    /// Fordert das Speichern eines Clips an (Hotkey/Button).
    pub fn request_save(&self) {
        let _ = self.tx.send(EngineEvent::Save);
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
    raw_tx: Option<SyncSender<RawVideoFrame>>,
    width: u32,
    height: u32,
    source_width: u32,
    source_height: u32,
}

impl VideoPipeline {
    fn start(config: &Config, events: Sender<EngineEvent>, generation: u32) -> Result<Self> {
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
        );
        Ok(Self {
            worker,
            capture_worker,
            capture_stop,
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

    let mut video = Some(
        VideoPipeline::start(&config, tx.clone(), video_gen)
            .context("Video-Pipeline konnte nicht gestartet werden")?,
    );
    if let Some(v) = video.as_ref() {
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
    }
    let mut audio = Some(start_audio_state(
        &config,
        tx.clone(),
        volumes.clone(),
        audio_gen,
        status,
    ));

    let mut avc: Option<AvcConfig> = None;
    let mut shutting_down = false;

    // --- Event-Schleife ---
    loop {
        let event = match rx.recv() {
            Ok(ev) => ev,
            Err(_) => break,
        };
        match event {
            EngineEvent::VideoReady {
                generation,
                label,
                config: cfg,
                reset,
            } => {
                if generation != video_gen {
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
                    continue;
                }
                video_ring.push(sample);
                update_buffer_status(status, &video_ring, &audio_ring);
            }
            EngineEvent::AudioPacket { generation, sample } => {
                if generation != audio_gen {
                    continue;
                }
                audio_ring.push(sample);
                update_buffer_status(status, &video_ring, &audio_ring);
            }
            EngineEvent::VideoFatal { generation, message } => {
                if generation != video_gen {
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
            EngineEvent::Save => {
                if let Some(v) = video.as_ref() {
                    handle_save(
                        &config,
                        &video_ring,
                        &audio_ring,
                        avc.as_ref(),
                        v.width,
                        v.height,
                        audio.as_ref(),
                        status,
                    );
                } else {
                    set_status(status, |s| {
                        s.message = "Speichern nicht moeglich: Aufnahme startet noch.".to_string();
                    });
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
                if video_changed
                    || audio_changed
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
                config = new;
                volumes.set(config.system_volume, config.microphone_volume);
                video_ring.set_retention(config.video_retention_100ns());
                audio_ring.set_retention(config.audio_retention_100ns());
                apply_buffer_limits(&mut video_ring, &mut audio_ring, &config);
                update_buffer_status(status, &video_ring, &audio_ring);

                if video_changed {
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
                    match VideoPipeline::start(&config, tx.clone(), video_gen) {
                        Ok(v) => {
                            set_status(status, |s| {
                                s.capture = format!(
                                    "{}x{} -> {}x{} @ max. {} fps",
                                    v.source_width,
                                    v.source_height,
                                    v.width,
                                    v.height,
                                    config.fps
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
                if audio_changed {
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
) {
    set_status(status, |s| s.message = "Speichere Clip ...".to_string());

    let result = (|| -> Result<(PathBuf, f64, usize, usize, usize, f64)> {
        let avc = avc.ok_or_else(|| anyhow!("noch keine Videodaten (SPS/PPS fehlen)"))?;
        let (video_samples, range) = video_ring
            .samples_for_clip(config.clip_seconds_100ns())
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
