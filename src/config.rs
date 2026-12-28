//! Configuration (`%APPDATA%\saintclip\config.json`).
//!
//! Every field has a default. Unknown fields are ignored and missing fields
//! are filled with their default.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const APP_NAME: &str = "saintclip";

/// Default clip length in seconds (main hotkey F9 = 30 s).
pub const DEFAULT_CLIP_SECONDS: u32 = 30;
pub const MIN_CLIP_SECONDS: u32 = 5;
pub const MAX_CLIP_SECONDS: u32 = 120;

pub const DEFAULT_AUDIO_BITRATE_KBPS: u32 = 192;
pub const MIN_AUDIO_BITRATE_KBPS: u32 = 64;
pub const MAX_AUDIO_BITRATE_KBPS: u32 = 320;

pub const DEFAULT_BUFFER_MB: u32 = 256;
pub const MIN_BUFFER_MB: u32 = 64;
pub const MAX_BUFFER_MB: u32 = 1024;

pub const DEFAULT_BITRATE_KBPS: u32 = 8000;
pub const MIN_BITRATE_KBPS: u32 = 500;
pub const MAX_BITRATE_KBPS: u32 = 50_000;

pub const MIN_FPS: u32 = 15;
pub const MAX_FPS: u32 = 144;

/// Gewuenschte Zielhoehe einer Aufloesungseinstellung. `src_h` ist die
/// native Monitorhoehe fuer "Native"/"source". "4K" wird als 2160 behandelt
/// und spaeter auf die Monitorhoehe begrenzt (nie hochskalieren).
pub fn resolution_cap_height(resolution: &str, src_h: u32) -> u32 {
    let res = resolution.trim().to_ascii_lowercase();
    if matches!(res.as_str(), "source" | "native" | "original") {
        return src_h.max(2);
    }
    if matches!(res.as_str(), "4k" | "2160p" | "uhd") {
        return 2160;
    }
    let digits: String = res.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits
        .parse::<u32>()
        .ok()
        .filter(|h| *h >= 120)
        .unwrap_or(src_h.max(2))
}

/// One tuning profile: every value that affects recording load and quality.
/// `profile` in the config is one of "quality" | "balanced" | "potato" | "custom".
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TuningProfile {
    /// "source" | "1080p" | "720p" | "480p" | "360p" ...
    pub resolution: String,
    pub fps: u32,
    /// Video bitrate in kbit/s.
    pub bitrate_kbps: u32,
    /// "auto" | "hardware" | "nvidia" | "amd" | "intel" | "software"
    pub encoder: String,
    /// "low" | "medium" | "high" | "ultra"
    pub quality: String,
    /// Ring buffer limit in MB.
    pub buffer_mb: u32,
}

impl Default for TuningProfile {
    fn default() -> Self {
        Self {
            resolution: "1080p".to_string(),
            fps: 60,
            bitrate_kbps: DEFAULT_BITRATE_KBPS,
            encoder: "auto".to_string(),
            quality: "medium".to_string(),
            buffer_mb: DEFAULT_BUFFER_MB,
        }
    }
}

impl TuningProfile {
    pub fn sanitize(&mut self) {
        self.resolution = self.resolution.trim().to_ascii_lowercase();
        if self.resolution.is_empty() {
            self.resolution = "1080p".to_string();
        }
        self.fps = self.fps.clamp(MIN_FPS, MAX_FPS);
        self.bitrate_kbps = self.bitrate_kbps.clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS);
        self.encoder = self.encoder.trim().to_ascii_lowercase();
        if !matches!(
            self.encoder.as_str(),
            "auto" | "hardware" | "nvidia" | "amd" | "intel" | "software"
        ) {
            self.encoder = "auto".to_string();
        }
        self.quality = self.quality.trim().to_ascii_lowercase();
        if !matches!(self.quality.as_str(), "low" | "medium" | "high" | "ultra") {
            self.quality = "medium".to_string();
        }
        self.buffer_mb = self.buffer_mb.clamp(MIN_BUFFER_MB, MAX_BUFFER_MB);
    }
}

/// Three ready-made profiles that fit the current PC.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Profiles {
    pub quality: TuningProfile,
    pub balanced: TuningProfile,
    pub potato: TuningProfile,
}

impl Default for Profiles {
    fn default() -> Self {
        Self {
            quality: TuningProfile {
                resolution: "source".to_string(),
                fps: 120,
                bitrate_kbps: 24_000,
                encoder: "auto".to_string(),
                quality: "high".to_string(),
                buffer_mb: DEFAULT_BUFFER_MB,
            },
            balanced: TuningProfile {
                resolution: "1080p".to_string(),
                fps: 60,
                bitrate_kbps: 8000,
                encoder: "auto".to_string(),
                quality: "medium".to_string(),
                buffer_mb: DEFAULT_BUFFER_MB,
            },
            potato: TuningProfile {
                resolution: "720p".to_string(),
                fps: 30,
                bitrate_kbps: 1500,
                encoder: "auto".to_string(),
                quality: "low".to_string(),
                buffer_mb: DEFAULT_BUFFER_MB,
            },
        }
    }
}

impl Profiles {
    pub fn get(&self, name: &str) -> Option<&TuningProfile> {
        match name {
            "quality" => Some(&self.quality),
            "balanced" | "performance" => Some(&self.balanced),
            "potato" => Some(&self.potato),
            _ => None,
        }
    }

    pub fn all_mut(&mut self) -> [&mut TuningProfile; 3] {
        [
            &mut self.quality,
            &mut self.balanced,
            &mut self.potato,
        ]
    }
}

/// Zusaetzlicher Clip-Hotkey mit eigener Laenge.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExtraHotkey {
    pub key: String,
    pub seconds: u32,
}

/// Volume for one app (process name, e.g. "Discord.exe") scaled in the clip
/// without changing the Windows volume.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppVolume {
    pub name: String,
    pub volume: f32,
}

/// Per-game override for the recorder. `mode`: "clips" | "session" | "off".
/// `quality`: "default" | "low" | "standard" | "high" | "ultra".
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GameSetting {
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_game_mode")]
    pub mode: String,
    #[serde(default = "default_game_quality")]
    pub quality: String,
    /// Full path of the game executable that was picked (empty for old entries).
    #[serde(default)]
    pub path: String,
}

pub fn default_game_mode() -> String {
    "clips".to_string()
}

pub fn default_game_quality() -> String {
    "default".to_string()
}

/// Storage limit presets in GB (0 = no limit).
pub const STORAGE_LIMIT_PRESETS: &[u32] = &[0, 1, 5, 10, 25, 50, 100, 200];
pub const MAX_STORAGE_LIMIT_GB: u32 = 10_000;

/// Modifikator-Bits fuer Hotkeys (identisch zu den Win32-MOD_*-Werten).
pub const HK_MOD_ALT: u32 = 0x0001;
pub const HK_MOD_CONTROL: u32 = 0x0002;
pub const HK_MOD_SHIFT: u32 = 0x0004;
pub const HK_MOD_WIN: u32 = 0x0008;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Clip length in seconds (5..120).
    pub clip_seconds: u32,
    /// Zielordner. Leer = `%USERPROFILE%\Videos\saintclip`.
    pub save_dir: String,
    /// Overwatched library folders (one level, default `Videos\saintclip`).
    pub watch_dirs: Vec<String>,
    /// Mikrofon: "off" = aus, "default" = Windows-Standardgeraet (Standard),
    /// sonst der Anzeigename des Aufnahmegeraets. Leer wird beim Laden zu "default".
    pub microphone: String,
    /// "auto" | "hardware" | "nvidia" | "amd" | "intel" | "software"
    pub encoder: String,
    /// "low" | "medium" | "high" | "ultra"
    pub quality: String,
    /// "quality" | "balanced" | "potato" | "custom"
    pub active_profile: String,
    /// Profiles that fit this PC (generated from the detected specs).
    pub profiles: Profiles,
    /// "source" | "1080p" | "720p" | "480p" | "360p" (oder jede andere Hoehe in p)
    pub resolution: String,
    /// Target frame rate (15..144). Frames that arrive faster are dropped.
    pub fps: u32,
    /// Globaler Hotkey, z. B. "F9" oder "Ctrl+Shift+F9".
    pub hotkey: String,
    /// Video bitrate in kbit/s (500..50000).
    pub bitrate_kbps: u32,
    /// Mauszeiger mit aufnehmen.
    pub capture_cursor: bool,
    /// Lautstaerke Systemton (0.0..2.0).
    pub system_volume: f32,
    /// Lautstaerke Mikrofon (0.0..2.0).
    pub microphone_volume: f32,
    /// Include PC/game audio in the clip (checkbox in Recording Audio).
    pub system_audio_enabled: bool,
    /// Include the microphone in the clip.
    pub microphone_audio_enabled: bool,
    /// Include saintclip's own sound alerts in the clip.
    pub clip_sound_enabled: bool,
    /// Volume of saintclip's own sound alerts (0.0..1.0).
    pub clip_sound_volume: f32,
    /// AAC-Bitrate in kbit/s (64..320).
    pub audio_bitrate_kbps: u32,
    /// Write the clip audio as one mono channel (default off).
    pub audio_mono: bool,
    /// Write PC sound and microphone as two separate AAC tracks (default off).
    pub separate_audio_tracks: bool,
    /// Mix the microphone only while the push-to-talk key is held (default off).
    pub ptt_enabled: bool,
    /// Single key for push to talk (default "V").
    pub ptt_hotkey: String,
    /// Soft gate and high-pass filter on the microphone (default off).
    pub noise_suppression: bool,
    /// RAM-Limit fuer die Ringpuffer (Video + Audio) in MB (64..1024).
    pub buffer_mb: u32,
    /// Monitor: -2 = Hauptmonitor (Standard), -1 = alle Monitore nebeneinander,
    /// 0.. = einzelner Monitor (Index aus der Monitorliste).
    pub monitor: i32,
    /// Kleiner Hinweis, wenn ein Clip gespeichert wurde.
    pub toast: bool,
    /// Position des Hinweises: "top_right" | "top_left" | "bottom_left" | "bottom_right".
    pub toast_position: String,
    /// Sortierung der Library: "newest" | "oldest" | "largest" | "name".
    pub sort_order: String,
    /// Weitere Clip-Hotkeys mit eigener Laenge (max. 3).
    pub extra_hotkeys: Vec<ExtraHotkey>,
    /// Hotkey fuer Screenshot (PNG).
    pub screenshot_hotkey: String,
    /// Hotkey fuer Start/Stop der langen Aufnahme.
    pub long_hotkey: String,
    /// Hotkey fuer Bookmark waehrend einer langen Aufnahme.
    pub bookmark_hotkey: String,
    /// Hotkey fuer Spiel-Modus "An/Aus per Hotkey".
    pub game_toggle_hotkey: String,
    /// Spiel-Erkennung: "always" | "games" | "toggle".
    pub game_mode: String,
    /// Volume per app in the mix (0.0..2.0).
    pub app_volumes: Vec<AppVolume>,
    /// Clip capture on/off. When off, clip hotkeys and the clip button do nothing.
    pub clips_enabled: bool,
    /// Game detection on/off (used for "Only in games" and the status line).
    pub game_detection: bool,
    /// "all" = all PC audio, "apps" = specific apps only (app_volumes).
    pub audio_mode: String,
    /// Storage limit in GB. 0 = no limit.
    pub storage_limit_gb: u32,
    /// When the storage limit is exceeded, only delete long recordings.
    pub only_delete_long: bool,
    /// Delete clips to the Windows recycle bin instead of removing them.
    pub use_recycle_bin: bool,
    /// Quiet sound alerts for clip, bookmark and screenshot (default off).
    pub sound_alerts: bool,
    /// Start minimized to the tray.
    pub start_minimized: bool,
    /// Download newer releases from GitHub automatically (default on).
    pub auto_download_updates: bool,
    /// Install downloaded updates automatically when idle (default on).
    pub auto_install_updates: bool,
    /// Show the activity in Discord via the local Discord IPC pipe.
    pub discord_presence: bool,
    /// Start a clip with a spoken command (offline Windows speech recognition).
    pub voice_clip: bool,
    /// Webcam picture composited into the recorded video (default off).
    pub webcam_overlay: bool,
    /// Camera friendly name; empty = first available camera.
    pub webcam_device: String,
    /// "small" | "medium" | "large"
    pub webcam_size: String,
    /// "top_left" | "top_right" | "bottom_left" | "bottom_right"
    pub webcam_corner: String,
    pub webcam_mirror: bool,
    /// Keyboard and mouse click overlay in the recorded video (default off).
    pub input_overlay: bool,
    /// "top_left" | "top_right" | "bottom_left" | "bottom_right"
    pub input_position: String,
    /// "small" | "medium" | "large"
    pub input_size: String,
    /// Show key presses in the overlay (default on when overlay is on).
    pub input_keys: bool,
    /// Show mouse clicks in the overlay (default on when overlay is on).
    pub input_mouse: bool,
    /// "monitor" (full monitor), "16:9", "16:10" or "4:3".
    pub aspect_ratio: String,
    /// Per-game recorder overrides (empty by default).
    pub custom_games: Vec<GameSetting>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            clip_seconds: DEFAULT_CLIP_SECONDS,
            save_dir: String::new(),
            watch_dirs: vec![Self::default_save_dir().to_string_lossy().into_owned()],
            microphone: "default".to_string(),
            encoder: "auto".to_string(),
            quality: "medium".to_string(),
            active_profile: "custom".to_string(),
            profiles: Profiles::default(),
            resolution: "1080p".to_string(),
            fps: 60,
            hotkey: "F9".to_string(),
            bitrate_kbps: DEFAULT_BITRATE_KBPS,
            capture_cursor: true,
            system_volume: 1.0,
            microphone_volume: 1.0,
            system_audio_enabled: true,
            microphone_audio_enabled: true,
            clip_sound_enabled: true,
            clip_sound_volume: 1.0,
            audio_bitrate_kbps: DEFAULT_AUDIO_BITRATE_KBPS,
            audio_mono: false,
            separate_audio_tracks: false,
            ptt_enabled: false,
            ptt_hotkey: "V".to_string(),
            noise_suppression: false,
            buffer_mb: DEFAULT_BUFFER_MB,
            monitor: -2,
            toast: true,
            toast_position: "bottom_right".to_string(),
            sort_order: "newest".to_string(),
            extra_hotkeys: vec![ExtraHotkey {
                key: "F10".to_string(),
                seconds: 60,
            }],
            screenshot_hotkey: "F11".to_string(),
            long_hotkey: "F12".to_string(),
            bookmark_hotkey: "F8".to_string(),
            game_toggle_hotkey: "F7".to_string(),
            game_mode: "always".to_string(),
            app_volumes: Vec::new(),
            clips_enabled: true,
            game_detection: true,
            audio_mode: "all".to_string(),
            storage_limit_gb: 0,
            only_delete_long: false,
            use_recycle_bin: true,
            sound_alerts: false,
            start_minimized: false,
            auto_download_updates: true,
            auto_install_updates: true,
            discord_presence: true,
            voice_clip: false,
            webcam_overlay: false,
            webcam_device: String::new(),
            webcam_size: "medium".to_string(),
            webcam_corner: "bottom_left".to_string(),
            webcam_mirror: true,
            input_overlay: false,
            input_position: "bottom_right".to_string(),
            input_size: "medium".to_string(),
            input_keys: true,
            input_mouse: true,
            aspect_ratio: "monitor".to_string(),
            custom_games: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct TargetDimensions {
    pub width: u32,
    pub height: u32,
}

impl Config {
    /// PC sound volume for the mixer: 0 when the source is unchecked.
    pub fn effective_system_volume(&self) -> f32 {
        if self.system_audio_enabled {
            self.system_volume.clamp(0.0, 2.0)
        } else {
            0.0
        }
    }

    /// Microphone volume for the mixer: 0 when the source is unchecked.
    pub fn effective_microphone_volume(&self) -> f32 {
        if self.microphone_audio_enabled {
            self.microphone_volume.clamp(0.0, 2.0)
        } else {
            0.0
        }
    }

    /// True when the microphone device is switched on (not "off").
    pub fn microphone_requested(&self) -> bool {
        let req = self.microphone.trim();
        !(req.is_empty()
            || req.eq_ignore_ascii_case("off")
            || req.eq_ignore_ascii_case("aus")
            || req == "-")
    }
    /// Ordner mit Konfiguration und Log: `%APPDATA%\saintclip`.
    pub fn app_data_dir() -> PathBuf {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir());
        base.join(APP_NAME)
    }

    pub fn config_path() -> PathBuf {
        Self::app_data_dir().join("config.json")
    }

    pub fn log_path() -> PathBuf {
        Self::app_data_dir().join("saintclip.log")
    }

    /// Laedt die Konfiguration. Fehlt die Datei, wird sie mit Standardwerten angelegt.
    /// Ist die Datei ungueltig, werden Standardwerte benutzt (Datei bleibt unangetastet).
    pub fn load_or_create() -> (Self, Option<String>) {
        Self::load_or_create_at(&Self::config_path())
    }

    fn load_or_create_at(path: &Path) -> (Self, Option<String>) {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if !path.exists() {
            let cfg = Self::default();
            let mut warning = None;
            if let Err(e) = cfg.save_to(path) {
                warning = Some(format!("Could not create the configuration: {e}"));
            }
            return (cfg, warning);
        }
        match fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))
            .and_then(|text| {
                // Tolerate a UTF-8 BOM at the start of the file.
                let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
                serde_json::from_str::<Config>(text).context("invalid JSON")
            })
        {
            Ok(mut cfg) => {
                cfg.sanitize();
                cfg.save_to(path).ok();
                (cfg, None)
            }
            Err(e) => {
                // Keep the unreadable file before the next save can overwrite
                // it with defaults, so the user's settings are not lost.
                let broken = path.with_extension("json.broken");
                let kept = fs::copy(path, &broken).is_ok();
                crate::log::warn(&format!(
                    "config.json could not be read ({e}); kept as {}",
                    broken.display()
                ));
                (
                    Self::default(),
                    Some(format!(
                        "Could not read config.json ({e}). Defaults are active.{}",
                        if kept {
                            " The old file was kept as config.json.broken."
                        } else {
                            ""
                        }
                    )),
                )
            }
        }
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self)? + "\n";
        // Write next to the target and rename it into place, so a crash or
        // power loss mid-write cannot leave a half-written config.json.
        let tmp = path.with_extension("json.tmp");
        if let Err(e) = fs::write(&tmp, &text) {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
        if let Err(e) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
        Ok(())
    }

    /// Setzt Werte in gueltige Bereiche und normalisiert Textfelder.
    pub fn sanitize(&mut self) {
        self.clip_seconds = self.clip_seconds.clamp(MIN_CLIP_SECONDS, MAX_CLIP_SECONDS);
        self.save_dir = self.save_dir.trim().to_string();
        let default_dir = Self::default_save_dir().to_string_lossy().into_owned();
        // Old configs had only `save_dir`: use it as the watched folder list.
        if self.watch_dirs.is_empty() && !self.save_dir.is_empty() {
            self.watch_dirs.push(self.save_dir.clone());
        }
        self.watch_dirs = normalize_watch_dirs(&self.watch_dirs, &default_dir);
        if !self.save_dir.is_empty() && !self.watch_dirs.iter().any(|d| same_dir(d, &self.save_dir)) {
            self.watch_dirs.push(self.save_dir.clone());
        }
        self.fps = self.fps.clamp(MIN_FPS, MAX_FPS);
        for p in self.profiles.all_mut() {
            p.sanitize();
        }
        self.active_profile = self.active_profile.trim().to_ascii_lowercase();
        // Old configs used "performance"; it is now called "balanced".
        if self.active_profile == "performance" {
            self.active_profile = "balanced".to_string();
        }
        if !matches!(
            self.active_profile.as_str(),
            "quality" | "balanced" | "potato" | "custom"
        ) {
            self.active_profile = "custom".to_string();
        }
        self.encoder = self.encoder.trim().to_ascii_lowercase();
        if !matches!(
            self.encoder.as_str(),
            "auto" | "hardware" | "nvidia" | "amd" | "intel" | "software"
        ) {
            self.encoder = "auto".to_string();
        }
        self.quality = self.quality.trim().to_ascii_lowercase();
        if !matches!(self.quality.as_str(), "low" | "medium" | "high" | "ultra") {
            self.quality = "medium".to_string();
        }
        self.resolution = self.resolution.trim().to_ascii_lowercase();
        if self.resolution.is_empty() {
            self.resolution = "1080p".to_string();
        }
        self.bitrate_kbps = self.bitrate_kbps.clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS);
        normalize_hotkey(&mut self.hotkey, "F9");
        self.system_volume = self.system_volume.clamp(0.0, 2.0);
        self.microphone_volume = self.microphone_volume.clamp(0.0, 2.0);
        self.clip_sound_volume = self.clip_sound_volume.clamp(0.0, 1.0);
        self.webcam_device = self.webcam_device.trim().to_string();
        self.webcam_size = self.webcam_size.trim().to_ascii_lowercase();
        if !matches!(self.webcam_size.as_str(), "small" | "medium" | "large") {
            self.webcam_size = "medium".to_string();
        }
        self.webcam_corner = self.webcam_corner.trim().to_ascii_lowercase();
        if !matches!(
            self.webcam_corner.as_str(),
            "top_left" | "top_right" | "bottom_left" | "bottom_right"
        ) {
            self.webcam_corner = "bottom_left".to_string();
        }
        self.input_position = self.input_position.trim().to_ascii_lowercase();
        if !matches!(
            self.input_position.as_str(),
            "top_left" | "top_right" | "bottom_left" | "bottom_right"
        ) {
            self.input_position = "bottom_right".to_string();
        }
        self.input_size = self.input_size.trim().to_ascii_lowercase();
        if !matches!(self.input_size.as_str(), "small" | "medium" | "large") {
            self.input_size = "medium".to_string();
        }
        self.microphone = self.microphone.trim().to_string();
        if self.microphone.is_empty() {
            // Alte Standardwerte (leer) bedeuten jetzt: Windows-Standardgeraet an.
            self.microphone = "default".to_string();
        }
        self.audio_bitrate_kbps = self
            .audio_bitrate_kbps
            .clamp(MIN_AUDIO_BITRATE_KBPS, MAX_AUDIO_BITRATE_KBPS);
        self.ptt_hotkey = normalize_ptt_key(&self.ptt_hotkey);
        self.buffer_mb = self.buffer_mb.clamp(MIN_BUFFER_MB, MAX_BUFFER_MB);
        if self.monitor > 15 || self.monitor < -2 {
            self.monitor = -2;
        }
        self.toast_position = self.toast_position.trim().to_ascii_lowercase();
        if !matches!(
            self.toast_position.as_str(),
            "top_right" | "top_left" | "bottom_left" | "bottom_right"
        ) {
            self.toast_position = "bottom_right".to_string();
        }
        self.sort_order = self.sort_order.trim().to_ascii_lowercase();
        if !matches!(
            self.sort_order.as_str(),
            "newest" | "oldest" | "largest" | "name"
        ) {
            self.sort_order = "newest".to_string();
        }
        // Zusaetzliche Clip-Hotkeys: max. 3, gueltige Tasten, Laenge 5..120.
        let mut extras: Vec<ExtraHotkey> = Vec::new();
        for e in self.extra_hotkeys.drain(..) {
            if extras.len() >= 3 {
                break;
            }
            let seconds = e.seconds.clamp(MIN_CLIP_SECONDS, MAX_CLIP_SECONDS);
            // An empty extra hotkey is kept as "not set".
            if e.key.trim().is_empty() {
                extras.push(ExtraHotkey {
                    key: String::new(),
                    seconds,
                });
                continue;
            }
            let Some(hk) = parse_hotkey_combo(&e.key) else {
                continue;
            };
            let key = hk.display();
            if key == self.hotkey || extras.iter().any(|x| x.key == key) {
                continue;
            }
            extras.push(ExtraHotkey {
                key,
                seconds,
            });
        }
        self.extra_hotkeys = extras;
        normalize_hotkey(&mut self.screenshot_hotkey, "F11");
        normalize_hotkey(&mut self.long_hotkey, "F12");
        normalize_hotkey(&mut self.bookmark_hotkey, "F8");
        normalize_hotkey(&mut self.game_toggle_hotkey, "F7");
        self.game_mode = self.game_mode.trim().to_ascii_lowercase();
        if !matches!(self.game_mode.as_str(), "always" | "games" | "toggle") {
            self.game_mode = "always".to_string();
        }
        let mut apps: Vec<AppVolume> = Vec::new();
        for a in self.app_volumes.drain(..) {
            if apps.len() >= 16 {
                break;
            }
            let name = a.name.trim().to_string();
            if name.is_empty() {
                continue;
            }
            apps.push(AppVolume {
                name,
                volume: a.volume.clamp(0.0, 2.0),
            });
        }
        self.app_volumes = apps;
        self.audio_mode = self.audio_mode.trim().to_ascii_lowercase();
        if !matches!(self.audio_mode.as_str(), "all" | "apps") {
            self.audio_mode = "all".to_string();
        }
        self.storage_limit_gb = self.storage_limit_gb.min(MAX_STORAGE_LIMIT_GB);
        self.aspect_ratio = self.aspect_ratio.trim().to_ascii_lowercase();
        if !matches!(self.aspect_ratio.as_str(), "monitor" | "16:9" | "16:10" | "4:3") {
            self.aspect_ratio = "monitor".to_string();
        }
        let mut games: Vec<GameSetting> = Vec::new();
        for g in self.custom_games.drain(..) {
            if games.len() >= 32 {
                break;
            }
            let name = g.name.trim().to_string();
            let key = game_name_key(&name);
            if name.is_empty() || games.iter().any(|x| game_name_key(&x.name) == key) {
                continue;
            }
            let mode = g.mode.trim().to_ascii_lowercase();
            let mode = if matches!(mode.as_str(), "clips" | "session" | "off") {
                mode
            } else {
                "clips".to_string()
            };
            let quality = g.quality.trim().to_ascii_lowercase();
            let quality = if matches!(quality.as_str(), "low" | "standard" | "high" | "ultra") {
                quality
            } else {
                "default".to_string()
            };
            games.push(GameSetting {
                name,
                mode,
                quality,
                path: g.path.trim().to_string(),
            });
        }
        self.custom_games = games;
    }

    /// Escapes a process name for matching (`foo.exe` and `foo` are equal).
    pub fn game_rule(&self, exe: &str) -> Option<&GameSetting> {
        let want = game_name_key(exe);
        self.custom_games
            .iter()
            .find(|g| game_name_key(&g.name) == want)
    }

    /// Copies this config and applies the quality preset of a game rule.
    pub fn for_game(&self, rule: &GameSetting) -> Config {
        let mut cfg = self.clone();
        if rule.quality != "default" {
            cfg.apply_quality_preset(&rule.quality);
        }
        cfg
    }

    /// Active quality preset for per-game rules: "low" | "standard" | "high" |
    /// "ultra" | "custom".
    #[allow(dead_code)]
    pub fn quality_preset(&self) -> &'static str {
        match (self.quality.as_str(), self.resolution.as_str()) {
            ("low", "360p") => "low",
            ("medium", "1080p") => "standard",
            ("high", "1080p") => "high",
            ("ultra", "1440p") => "ultra",
            _ => "custom",
        }
    }

    /// Applies one of the per-game quality presets ("low" | "standard" |
    /// "high" | "ultra").
    pub fn apply_quality_preset(&mut self, preset: &str) {
        match preset {
            "low" => {
                self.quality = "low".to_string();
                self.resolution = "360p".to_string();
            }
            "standard" => {
                self.quality = "medium".to_string();
                self.resolution = "1080p".to_string();
            }
            "high" => {
                self.quality = "high".to_string();
                self.resolution = "1080p".to_string();
            }
            "ultra" => {
                self.quality = "ultra".to_string();
                self.resolution = "1440p".to_string();
            }
            _ => {}
        }
    }

    /// Applies a full tuning profile and marks it as the active profile.
    pub fn apply_profile(&mut self, profile: &TuningProfile, name: &str) {
        self.resolution = profile.resolution.clone();
        self.fps = profile.fps;
        self.bitrate_kbps = profile.bitrate_kbps;
        self.encoder = profile.encoder.clone();
        self.quality = profile.quality.clone();
        self.buffer_mb = profile.buffer_mb;
        self.active_profile = name.to_string();
    }

    /// Loads a settings file saved by "Save settings".
    pub fn load_from(path: &Path) -> Result<Config> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let mut cfg: Config = serde_json::from_str(text).context("invalid JSON")?;
        cfg.sanitize();
        Ok(cfg)
    }

    /// Aspect ratio as (width, height) when not "monitor".
    pub fn aspect_ratio_pair(&self) -> Option<(u32, u32)> {
        match self.aspect_ratio.as_str() {
            "16:9" => Some((16, 9)),
            "16:10" => Some((16, 10)),
            "4:3" => Some((4, 3)),
            _ => None,
        }
    }

    /// Standard folder `%USERPROFILE%\Videos\saintclip`.
    pub fn default_save_dir() -> PathBuf {
        let home = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        home.join("Videos").join(APP_NAME)
    }

    /// Capture folder with environment variables resolved.
    pub fn resolved_save_dir(&self) -> PathBuf {
        if self.save_dir.trim().is_empty() {
            Self::default_save_dir()
        } else {
            PathBuf::from(expand_env_vars(self.save_dir.trim()))
        }
    }

    /// Watched folder list with environment variables resolved.
    pub fn resolved_watch_dirs(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = self
            .watch_dirs
            .iter()
            .map(|d| PathBuf::from(expand_env_vars(d.trim())))
            .filter(|d| !d.as_os_str().is_empty())
            .collect();
        if out.is_empty() {
            out.push(self.resolved_save_dir());
        }
        out
    }

    /// Resolves the save folder. A missing or unwritable target falls back to
    /// the default folder; the returned message explains the fallback.
    pub fn resolve_target_dir(&self) -> (PathBuf, Option<String>) {
        let desired = self.resolved_save_dir();
        let default = Self::default_save_dir();
        if let Err(e) = ensure_writable_dir(&desired, false) {
            if same_dir_path(&desired, &default) {
                return (default, Some(format!("Cannot write to {}: {e}", desired.display())));
            }
            let note = format!(
                "Cannot save to {}: {e}. Using the default folder {}.",
                desired.display(),
                default.display()
            );
            if let Err(e2) = ensure_writable_dir(&default, true) {
                return (
                    default,
                    Some(format!("{note} Default folder is not writable either: {e2}")),
                );
            }
            return (default, Some(note));
        }
        (desired, None)
    }

    /// Resolves the save folder for one new recording: the normal target
    /// folder (with fallback) plus one subfolder named after the detected
    /// game, or `Other Games` when no game was detected.
    pub fn resolve_target_dir_for(&self, game: Option<&str>) -> (PathBuf, Option<String>) {
        let (base, first_note) = self.resolve_target_dir();
        let (dir, own_note) = prepare_game_dir(&base, game);
        let note = match (first_note, own_note) {
            (Some(a), Some(b)) => Some(format!("{a} {b}")),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        (dir, note)
    }

    pub fn frame_duration_100ns(&self) -> i64 {
        10_000_000 / self.fps.max(1) as i64
    }

    /// Longest clip length in seconds: the main clip or any extra hotkey clip.
    pub fn max_clip_seconds(&self) -> u32 {
        let mut max = self.clip_seconds;
        for e in &self.extra_hotkeys {
            max = max.max(e.seconds.clamp(MIN_CLIP_SECONDS, MAX_CLIP_SECONDS));
        }
        max
    }

    /// Aufbewahrungsdauer des Videorings: Clip + 2 GOPs + 2 s Reserve.
    pub fn video_retention_100ns(&self) -> i64 {
        self.max_clip_seconds() as i64 * 10_000_000
            + 2 * self.fps.max(1) as i64 * self.frame_duration_100ns()
            + 20_000_000
    }

    /// Aufbewahrungsdauer des Audiorings: Clip + 5 s Reserve.
    pub fn audio_retention_100ns(&self) -> i64 {
        self.max_clip_seconds() as i64 * 10_000_000 + 50_000_000
    }

    /// RAM-Limit des Ringpuffers in Bytes (settings/diagnostics; the engine
    /// derives the real ring size from bitrate, resolution and FPS).
    #[allow(dead_code)]
    pub fn buffer_limit_bytes(&self) -> usize {
        self.buffer_mb as usize * 1024 * 1024
    }

    /// Video ring size that holds the full longest clip at the configured
    /// bitrate, resolution and FPS, including keyframe and encoder headroom.
    /// The fixed `buffer_mb` value is not used for the real allocation, so a
    /// high bitrate can never squeeze the ring below the clip length.
    pub fn video_ring_bytes(&self) -> usize {
        // Exact payload for the retention window: configured bitrate x speed,
        // no reserve. The engine still grows the limit when the encoder writes
        // more than configured, so a clip is never shortened.
        let retention_s = self.video_retention_100ns() as f64 / 10_000_000.0;
        let bytes_per_s = self.bitrate_bps(0, 0) as f64 / 8.0;
        let need = (bytes_per_s * retention_s).ceil() as usize;
        need.max(4 * 1024 * 1024)
    }

    /// Audio ring size for the full retention window (one track or per track).
    pub fn audio_ring_bytes(&self) -> usize {
        let retention_s = self.audio_retention_100ns() as f64 / 10_000_000.0;
        let bytes_per_s = self.audio_bitrate_bps() as f64 / 8.0;
        ((bytes_per_s * retention_s).ceil() as usize).max(512 * 1024)
    }

    pub fn audio_bitrate_bps(&self) -> u32 {
        self.audio_bitrate_kbps * 1000
    }

    /// Number of audio channels written to clips: 1 for mono, 2 for stereo.
    pub fn audio_channels(&self) -> u16 {
        if self.audio_mono { 1 } else { 2 }
    }


    pub fn hotkey_combo(&self) -> Hotkey {
        parse_hotkey_combo(&self.hotkey).unwrap_or(Hotkey {
            modifiers: 0,
            vk: 0x78,
        })
    }

    pub fn screenshot_combo(&self) -> Hotkey {
        parse_hotkey_combo(&self.screenshot_hotkey).unwrap_or(Hotkey {
            modifiers: 0,
            vk: 0x7A,
        })
    }

    /// Haupt-Hotkey (clip_seconds) plus zusaetzliche Hotkeys, ohne Doppelungen.
    #[allow(dead_code)]
    pub fn clip_hotkey_list(&self) -> Vec<(Hotkey, u32)> {
        let mut out = vec![(self.hotkey_combo(), self.clip_seconds)];
        for e in &self.extra_hotkeys {
            let Some(hk) = parse_hotkey_combo(&e.key) else {
                continue;
            };
            if out.iter().any(|(h, _)| *h == hk) {
                continue;
            }
            out.push((hk, e.seconds.clamp(MIN_CLIP_SECONDS, MAX_CLIP_SECONDS)));
        }
        out
    }

    /// Anzeigename der konfigurierten Aufloesung (z. B. "4K", "Native").
    pub fn resolution_label(&self, target_h: u32) -> String {
        match self.resolution.as_str() {
            "source" | "native" | "original" => format!("Native ({target_h}p)"),
            "4k" | "2160p" => "4K".to_string(),
            other => {
                let digits: String = other.chars().take_while(|c| c.is_ascii_digit()).collect();
                if digits.is_empty() {
                    "Native".to_string()
                } else {
                    format!("{digits}p")
                }
            }
        }
    }

    /// Video bitrate in bit/s from the configured kbit/s value.
    pub fn bitrate_bps(&self, _width: u32, _height: u32) -> u32 {
        (self.bitrate_kbps.clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS) as u64 * 1000) as u32
    }

    /// Rechnet die Quellgroesse auf die gewuenschte Aufnahmeaufloesung um.
    /// Es wird nie hochskaliert; Breite und Hoehe sind immer gerade (NV12).
    pub fn target_dimensions(&self, src_w: u32, src_h: u32) -> TargetDimensions {
        let src_w = (src_w & !1).max(2);
        let src_h = (src_h & !1).max(2);
        let cap_h = resolution_cap_height(&self.resolution, src_h).min(src_h);
        let mut h = cap_h & !1;
        let mut w = ((src_w as u64 * h as u64) / src_h as u64) as u32;
        if let Some((aw, ah)) = self.aspect_ratio_pair() {
            // Fit the output into the requested aspect ratio (center crop).
            if (w as u64) * (ah as u64) > (h as u64) * (aw as u64) {
                w = ((h as u64 * aw as u64) / ah as u64) as u32;
            } else {
                h = ((w as u64 * ah as u64) / aw as u64) as u32;
            }
        }
        w &= !1;
        h &= !1;
        if w < 2 {
            w = 2;
        }
        if h < 2 {
            h = 2;
        }
        TargetDimensions {
            width: w,
            height: h,
        }
    }
}

/// Matching key for a game rule: trimmed, lower case, without ".exe".
fn game_name_key(name: &str) -> String {
    let lower = name.trim().to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

/// Normalisiert einen gespeicherten Hotkey. Leer bedeutet "nicht belegt" und
/// bleibt leer; gueltige Kombis werden vereinheitlicht, Unbekanntes faellt auf
/// den Standard zurueck.
fn normalize_hotkey(value: &mut String, default: &str) {
    if value.trim().is_empty() {
        value.clear();
        return;
    }
    match parse_hotkey_combo(value) {
        Some(hk) => *value = hk.display(),
        None => *value = default.to_string(),
    }
}

/// Anzeigename fuer einen konfigurierten Hotkey; leer wird als "Not set" gezeigt.
pub fn hotkey_label(key: &str) -> String {
    if key.trim().is_empty() {
        "Not set".to_string()
    } else {
        key.to_string()
    }
}

fn same_dir(a: &str, b: &str) -> bool {
    let clean = |s: &str| {
        expand_env_vars(s.trim())
            .trim_end_matches(['\\', '/'])
            .to_lowercase()
    };
    clean(a) == clean(b)
}

fn same_dir_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().trim_end_matches(['\\', '/']).eq_ignore_ascii_case(
        b.to_string_lossy().trim_end_matches(['\\', '/']),
    )
}

/// Trims, expands `%VAR%`, removes duplicates (case-insensitive) and makes
/// sure the list is never empty. Pure helper, unit-tested.
pub fn normalize_watch_dirs(raw: &[String], default_dir: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in raw {
        let expanded = expand_env_vars(item.trim());
        let trimmed = expanded.trim().trim_end_matches(['\\', '/']);
        if trimmed.is_empty() {
            continue;
        }
        let clean = if trimmed.len() == 2 && trimmed.ends_with(':') {
            format!("{trimmed}\\ ")
                .trim_end()
                .to_string()
        } else {
            trimmed.to_string()
        };
        if !out.iter().any(|d| d.eq_ignore_ascii_case(&clean)) {
            out.push(clean);
        }
    }
    if out.is_empty() {
        let d = default_dir.trim().trim_end_matches(['\\', '/']);
        if !d.is_empty() {
            out.push(d.to_string());
        }
    }
    out
}

/// Folder name for clips with no detected game.
pub const OTHER_GAMES_FOLDER: &str = "Other Games";
const MAX_GAME_FOLDER_CHARS: usize = 100;

/// Makes a safe Windows folder name from a detected game name (the same name
/// that is added as tag). Forbidden characters and control characters are
/// replaced by spaces, runs of spaces are collapsed, trailing spaces and dots
/// are removed. Empty or unusable names become `Other Games`.
pub fn game_folder_name(game: Option<&str>) -> String {
    let Some(raw) = game else {
        return OTHER_GAMES_FOLDER.to_string();
    };
    let mut out = String::with_capacity(raw.len());
    for c in raw.trim().chars() {
        let bad = c.is_control()
            || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|');
        if bad || c.is_whitespace() {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
    let mut clean = out.trim_end_matches([' ', '.']).trim().to_string();
    if clean.chars().count() > MAX_GAME_FOLDER_CHARS {
        clean = clean
            .chars()
            .take(MAX_GAME_FOLDER_CHARS)
            .collect::<String>()
            .trim_end_matches([' ', '.'])
            .trim()
            .to_string();
    }
    if clean.is_empty() || clean.chars().all(|c| c == '.') {
        return OTHER_GAMES_FOLDER.to_string();
    }
    // Reserved Windows device names cannot be used as folder names.
    let stem = clean
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        return OTHER_GAMES_FOLDER.to_string();
    }
    clean
}

/// Creates the game subfolder inside `base` for one recording (one mkdir when
/// needed). If that fails, the file stays in `base` and the message explains
/// it in plain English.
pub fn prepare_game_dir(base: &Path, game: Option<&str>) -> (PathBuf, Option<String>) {
    let folder = game_folder_name(game);
    let dir = base.join(&folder);
    if dir.is_dir() {
        return (dir, None);
    }
    match fs::create_dir(&dir) {
        Ok(()) => (dir, None),
        // Already there (created by another save in the meantime): use it.
        Err(_) if dir.is_dir() => (dir, None),
        Err(e) => (
            base.to_path_buf(),
            Some(format!(
                "Could not create the folder {}: {e}. Saving in {} instead.",
                dir.display(),
                base.display()
            )),
        ),
    }
}

/// Checks that `dir` is an existing folder and writable (with a tiny probe
/// file when `create` is false, creating it when `create` is true).
fn ensure_writable_dir(dir: &Path, create: bool) -> std::result::Result<(), String> {
    if create {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    } else if !dir.is_dir() {
        return Err("folder does not exist".to_string());
    }
    let probe = dir.join(format!(".saintclip_write_test_{}.tmp", std::process::id()));
    match fs::write(&probe, b"x") {
        Ok(()) => {
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(e) => Err(e.to_string()),
    }
}

/// Ersetzt `%VAR%` durch Umgebungsvariablen. Unbekannte Variablen bleiben stehen.
pub fn expand_env_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' {
            if let Some(end) = chars[i + 1..].iter().position(|c| *c == '%') {
                let name: String = chars[i + 1..i + 1 + end].iter().collect();
                if !name.is_empty() {
                    if let Some(val) = std::env::var_os(&name) {
                        out.push_str(&val.to_string_lossy());
                        i += end + 2;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Virtueller Tasten-Code fuer "F1".."F12".
pub fn parse_hotkey(name: &str) -> Option<u32> {
    let upper = name.trim().to_ascii_uppercase();
    let n: u32 = upper.strip_prefix('F')?.parse().ok()?;
    if (1..=12).contains(&n) {
        Some(0x70 + n - 1) // VK_F1 = 0x70
    } else {
        None
    }
}

/// Hotkey mit Modifikatoren und virtueller Taste.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: u32,
    pub vk: u32,
}

impl Hotkey {
    /// Normalisierte Schreibweise, z. B. "F9" oder "Ctrl+Shift+F9".
    pub fn display(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.modifiers & HK_MOD_CONTROL != 0 {
            parts.push("Ctrl");
        }
        if self.modifiers & HK_MOD_ALT != 0 {
            parts.push("Alt");
        }
        if self.modifiers & HK_MOD_SHIFT != 0 {
            parts.push("Shift");
        }
        if self.modifiers & HK_MOD_WIN != 0 {
            parts.push("Win");
        }
        let key = key_name(self.vk);
        if parts.is_empty() {
            key
        } else {
            format!("{}+{}", parts.join("+"), key)
        }
    }
}

/// Anzeigename einer unterstuetzten Hotkey-Taste.
pub fn key_name(vk: u32) -> String {
    if (0x70..=0x7B).contains(&vk) {
        return format!("F{}", vk - 0x70 + 1);
    }
    if vk == 0x14 {
        return "CapsLock".to_string();
    }
    if (0x41..=0x5A).contains(&vk) {
        return ((vk as u8) as char).to_string();
    }
    if (0x30..=0x39).contains(&vk) {
        return ((vk as u8) as char).to_string();
    }
    match vk {
        0x20 => "Space".to_string(),
        0x2C => "Print".to_string(),
        0x13 => "Pause".to_string(),
        0x91 => "Scroll".to_string(),
        0x2D => "Insert".to_string(),
        0x2E => "Delete".to_string(),
        0x24 => "Home".to_string(),
        0x23 => "End".to_string(),
        0x21 => "PageUp".to_string(),
        0x22 => "PageDown".to_string(),
        _ => format!("0x{vk:02X}"),
    }
}

fn key_vk(token: &str) -> Option<u32> {
    let up = token.trim().to_ascii_uppercase();
    if let Some(n) = parse_hotkey(&up) {
        return Some(n);
    }
    if up.len() == 1 {
        let c = up.as_bytes()[0];
        if c.is_ascii_uppercase() || c.is_ascii_digit() {
            return Some(c as u32);
        }
    }
    match up.as_str() {
        "SPACE" | "LEERTASTE" => Some(0x20),
        "PRINT" | "PRINTSCREEN" | "DRUCK" => Some(0x2C),
        "PAUSE" => Some(0x13),
        "SCROLL" | "SCROLLLOCK" => Some(0x91),
        "INSERT" | "EINFG" => Some(0x2D),
        "DELETE" | "ENTF" => Some(0x2E),
        "HOME" | "POS1" => Some(0x24),
        "END" | "ENDE" => Some(0x23),
        "PAGEUP" | "BILD" => Some(0x21),
        "PAGEDOWN" | "BILDUNTEN" => Some(0x22),
        "CAPSLOCK" | "CAPS" | "FESTSTELLTASTE" => Some(0x14),
        _ => None,
    }
}

/// Parses the push-to-talk key: a single key without modifiers (letters,
/// digits, F1..F12, special keys, CapsLock). Returns None for anything else.
pub fn parse_ptt_key(name: &str) -> Option<u32> {
    let token = name.trim();
    if token.is_empty() || token.contains('+') {
        return None;
    }
    key_vk(token)
}

/// Canonical display name for a push-to-talk key, or the default "V".
pub fn normalize_ptt_key(value: &str) -> String {
    match parse_ptt_key(value) {
        Some(vk) => key_name(vk),
        None => "V".to_string(),
    }
}

/// Maps a captured virtual key code to a push-to-talk key. Modifiers are not
/// allowed as push-to-talk keys.
pub fn ptt_key_from_vk(vk: u32) -> Option<u32> {
    let supported = (0x70..=0x7B).contains(&vk)
        || (0x41..=0x5A).contains(&vk)
        || (0x30..=0x39).contains(&vk)
        || matches!(
            vk,
            0x14 | 0x20 | 0x2C | 0x13 | 0x91 | 0x2D | 0x2E | 0x24 | 0x23 | 0x21 | 0x22
        );
    supported.then_some(vk)
}

/// Baut einen Hotkey aus Modifikator-Bits und virtuellem Tastencode (fuer die
/// Tastenerkennung in der UI). Nicht unterstuetzte Tasten ergeben None.
pub fn hotkey_from_parts(modifiers: u32, vk: u32) -> Option<Hotkey> {
    let supported = (0x70..=0x7B).contains(&vk)
        || (0x41..=0x5A).contains(&vk)
        || (0x30..=0x39).contains(&vk)
        || matches!(
            vk,
            0x20 | 0x2C | 0x13 | 0x91 | 0x2D | 0x2E | 0x24 | 0x23 | 0x21 | 0x22
        );
    if !supported {
        return None;
    }
    let modifiers = modifiers & (HK_MOD_ALT | HK_MOD_CONTROL | HK_MOD_SHIFT | HK_MOD_WIN);
    let is_fkey = (0x70..=0x7B).contains(&vk);
    if !is_fkey && modifiers == 0 {
        return None;
    }
    Some(Hotkey { modifiers, vk })
}

/// Parst "F9", "Ctrl+Shift+F9", "Alt+A" usw. Einzelne Buchstaben/Ziffern sind
/// nur mit Modifikator erlaubt, damit sie nicht weltweit Tippen abfangen.
pub fn parse_hotkey_combo(name: &str) -> Option<Hotkey> {
    let tokens: Vec<&str> = name
        .split('+')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return None;
    }
    let mut modifiers = 0u32;
    for token in &tokens[..tokens.len() - 1] {
        match token.to_ascii_uppercase().as_str() {
            "CTRL" | "CONTROL" | "STRG" => modifiers |= HK_MOD_CONTROL,
            "ALT" => modifiers |= HK_MOD_ALT,
            "SHIFT" | "UMSCHALT" => modifiers |= HK_MOD_SHIFT,
            "WIN" | "WINDOWS" | "SUPER" => modifiers |= HK_MOD_WIN,
            _ => return None,
        }
    }
    let vk = key_vk(tokens[tokens.len() - 1])?;
    let is_fkey = (0x70..=0x7B).contains(&vk);
    if !is_fkey && modifiers == 0 {
        return None;
    }
    Some(Hotkey { modifiers, vk })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sort_order_defaults_and_is_sanitized() {
        let c = Config::default();
        assert_eq!(c.sort_order, "newest");
        // Old config files without the field load with the default.
        let mut old: Config = serde_json::from_str("{}").unwrap();
        old.sanitize();
        assert_eq!(old.sort_order, "newest");
        let mut name: Config = serde_json::from_str("{\"sort_order\":\" Name \"}").unwrap();
        name.sanitize();
        assert_eq!(name.sort_order, "name");
        let mut bad: Config = serde_json::from_str("{\"sort_order\":\"bogus\"}").unwrap();
        bad.sanitize();
        assert_eq!(bad.sort_order, "newest");
        let mut largest = Config::default();
        largest.sort_order = "largest".to_string();
        let text = serde_json::to_string(&largest).unwrap();
        let back: Config = serde_json::from_str(&text).unwrap();
        assert_eq!(back.sort_order, "largest");
    }

    #[test]
    fn broken_config_is_kept_and_save_is_atomic() {
        let dir = std::env::temp_dir().join(format!("sc_cfg_broken_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        fs::write(&path, "{ \"fps\": -1, broken").unwrap();
        let (cfg, warning) = Config::load_or_create_at(&path);
        assert!(warning.is_some());
        assert_eq!(cfg.fps, Config::default().fps);
        let broken = dir.join("config.json.broken");
        assert!(broken.is_file(), "broken config was not preserved");
        assert_eq!(fs::read_to_string(&broken).unwrap(), "{ \"fps\": -1, broken");
        // The next save must not leave a temp file behind and writes valid JSON.
        cfg.save_to(&path).unwrap();
        assert!(!dir.join("config.json.tmp").exists());
        let text = fs::read_to_string(&path).unwrap();
        assert!(serde_json::from_str::<Config>(&text).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn defaults_are_sane() {
        let c = Config::default();
        assert_eq!(c.clip_seconds, 30);
        assert_eq!(c.fps, 60);
        assert_eq!(c.resolution, "1080p");
        assert_eq!(c.bitrate_kbps, DEFAULT_BITRATE_KBPS);
        assert_eq!(c.quality, "medium");
        assert_eq!(c.quality_preset(), "standard");
        assert_eq!(c.active_profile, "custom");
        assert_eq!(c.encoder, "auto");
        assert_eq!(c.audio_bitrate_kbps, 192);
        assert!(!c.audio_mono);
        assert!(!c.separate_audio_tracks);
        assert!(!c.ptt_enabled);
        assert_eq!(c.ptt_hotkey, "V");
        assert!(!c.noise_suppression);
        assert_eq!(c.audio_channels(), 2);
        assert_eq!(parse_ptt_key(&c.ptt_hotkey), Some(0x56));
        assert_eq!(c.buffer_mb, 256);
        assert_eq!(c.monitor, -2);
        assert_eq!(c.microphone, "default");
        assert_eq!(c.toast_position, "bottom_right");
        assert!(c.toast);
        assert_eq!(c.extra_hotkeys.len(), 1);
        assert_eq!(c.extra_hotkeys[0].key, "F10");
        assert_eq!(c.screenshot_hotkey, "F11");
        assert_eq!(c.long_hotkey, "F12");
        assert_eq!(c.bookmark_hotkey, "F8");
        assert_eq!(c.game_mode, "always");
        assert!(c.app_volumes.is_empty());
        assert!(c.clips_enabled);
        assert!(c.game_detection);
        assert_eq!(c.audio_mode, "all");
        assert_eq!(c.storage_limit_gb, 0);
        assert!(!c.only_delete_long);
        assert!(c.use_recycle_bin);
        assert!(!c.sound_alerts);
        assert!(!c.start_minimized);
        assert!(c.auto_download_updates);
        assert!(c.auto_install_updates);
        assert!(c.discord_presence);
        assert!(!c.voice_clip);
        assert!(!c.webcam_overlay);
        assert_eq!(c.webcam_device, "");
        assert_eq!(c.webcam_size, "medium");
        assert_eq!(c.webcam_corner, "bottom_left");
        assert!(c.webcam_mirror);
        assert!(!c.input_overlay);
        assert_eq!(c.input_position, "bottom_right");
        assert_eq!(c.input_size, "medium");
        assert!(c.input_keys);
        assert!(c.input_mouse);
        assert_eq!(c.aspect_ratio, "monitor");
        assert!(c.custom_games.is_empty());
        assert_eq!(parse_hotkey("F9"), Some(0x78));
        assert_eq!(parse_hotkey("f1"), Some(0x70));
        assert!(parse_hotkey("F13").is_none());
    }

    #[test]
    fn dimensions_never_upscale_and_stay_even() {
        let c = Config::default(); // 1080p
        let d = c.target_dimensions(1920, 1080);
        assert_eq!((d.width, d.height), (1920, 1080));
        let d = c.target_dimensions(1024, 768);
        assert_eq!((d.width, d.height), (1024, 768));
        let d = c.target_dimensions(1280, 720);
        assert_eq!((d.width, d.height), (1280, 720));
        let d = c.target_dimensions(3840, 2160);
        assert_eq!((d.width, d.height), (1920, 1080));
        let mut src = Config::default();
        src.resolution = "source".into();
        let d = src.target_dimensions(1366, 768);
        assert_eq!((d.width, d.height), (1366, 768));
        src.aspect_ratio = "4:3".into();
        src.resolution = "1080p".into();
        let d = src.target_dimensions(1920, 1080);
        assert_eq!((d.width, d.height), (1440, 1080));
        src.aspect_ratio = "monitor".into();
        src.resolution = "4k".into();
        let d = src.target_dimensions(3840, 2160);
        assert_eq!((d.width, d.height), (3840, 2160));
        let d = src.target_dimensions(1920, 1080);
        assert_eq!((d.width, d.height), (1920, 1080));
        src.resolution = "native".into();
        let d = src.target_dimensions(3440, 1440);
        assert_eq!((d.width, d.height), (3440, 1440));
        src.resolution = "1440p".into();
        let d = src.target_dimensions(3840, 2160);
        assert_eq!((d.width, d.height), (2560, 1440));
        assert_eq!(resolution_cap_height("4K", 1080), 2160);
        assert_eq!(resolution_cap_height("native", 1440), 1440);
        assert_eq!(MAX_FPS, 144);
    }

    #[test]
    fn quality_presets_and_game_rules() {
        let mut c = Config::default();
        for (preset, res, q) in [
            ("low", "360p", "low"),
            ("standard", "1080p", "medium"),
            ("high", "1080p", "high"),
            ("ultra", "1440p", "ultra"),
        ] {
            c.apply_quality_preset(preset);
            assert_eq!(c.resolution, res);
            assert_eq!(c.quality, q);
            assert_eq!(c.quality_preset(), preset);
        }
        c.resolution = "480p".into();
        assert_eq!(c.quality_preset(), "custom");
        c.apply_quality_preset("high");
        assert_eq!(c.quality_preset(), "high");
        c.custom_games = vec![
            GameSetting { name: " cs2.exe ".into(), mode: "session".into(), quality: "low".into(), path: " C:\\Games\\cs2.exe ".into() },
            GameSetting { name: "".into(), mode: "clips".into(), quality: "default".into(), path: String::new() },
            GameSetting { name: "CS2".into(), mode: "off".into(), quality: "bogus".into(), path: String::new() },
            GameSetting { name: "Valorant".into(), mode: "weird".into(), quality: "ultra".into(), path: String::new() },
        ];
        c.audio_mode = "Nope".into();
        c.aspect_ratio = "21:9".into();
        c.storage_limit_gb = 999_999;
        c.sanitize();
        assert_eq!(c.audio_mode, "all");
        assert_eq!(c.aspect_ratio, "monitor");
        assert_eq!(c.storage_limit_gb, MAX_STORAGE_LIMIT_GB);
        assert_eq!(c.custom_games.len(), 2);
        assert_eq!(c.custom_games[0].name, "cs2.exe");
        assert_eq!(c.custom_games[0].mode, "session");
        assert_eq!(c.custom_games[0].path, "C:\\Games\\cs2.exe");
        assert_eq!(c.custom_games[1].mode, "clips");
        assert_eq!(c.custom_games[1].quality, "ultra");
        let rule = c.game_rule("CS2.exe").unwrap();
        assert_eq!(rule.mode, "session");
        assert!(c.game_rule("other.exe").is_none());
        let low = c.for_game(rule);
        assert_eq!(low.resolution, "360p");
        assert_eq!(low.quality, "low");
    }

    #[test]
    fn bitrate_uses_kbps_and_clamps() {
        let mut c = Config::default();
        c.bitrate_kbps = 12_000;
        assert_eq!(c.bitrate_bps(1920, 1080), 12_000_000);
        c.bitrate_kbps = 1;
        c.sanitize();
        assert_eq!(c.bitrate_kbps, MIN_BITRATE_KBPS);
        c.bitrate_kbps = 999_999;
        c.sanitize();
        assert_eq!(c.bitrate_kbps, MAX_BITRATE_KBPS);
    }

    #[test]
    fn profiles_apply_and_save_load_roundtrip() {
        let mut c = Config::default();
        c.profiles.quality.resolution = "1440p".into();
        c.profiles.quality.fps = 60;
        c.profiles.quality.bitrate_kbps = 20_000;
        c.profiles.quality.encoder = "hardware".into();
        c.profiles.quality.quality = "high".into();
        c.profiles.quality.buffer_mb = 192;
        c.apply_profile(&c.profiles.quality.clone(), "quality");
        assert_eq!(c.active_profile, "quality");
        assert_eq!(c.resolution, "1440p");
        assert_eq!(c.fps, 60);
        assert_eq!(c.bitrate_kbps, 20_000);
        assert_eq!(c.encoder, "hardware");
        assert_eq!(c.quality, "high");
        assert_eq!(c.buffer_mb, 192);
        c.custom_games.push(GameSetting {
            name: "game.exe".into(),
            mode: "session".into(),
            quality: "high".into(),
            path: "C:\\Games\\game.exe".into(),
        });
        c.hotkey = "Ctrl+Shift+F9".into();
        let path = std::env::temp_dir().join(format!(
            "saintclip-test-settings-{}.json",
            std::process::id()
        ));
        c.save_to(&path).unwrap();
        let loaded = Config::load_from(&path).unwrap();
        assert_eq!(loaded, c);
        assert_eq!(loaded.profiles.quality.bitrate_kbps, 20_000);
        assert_eq!(loaded.custom_games[0].path, "C:\\Games\\game.exe");
        std::fs::write(&path, "{ not json").unwrap();
        assert!(Config::load_from(&path).is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn env_expansion() {
        std::env::set_var("SAINTCLIP_TEST_VAR", "C:\\Temp");
        assert_eq!(expand_env_vars("%SAINTCLIP_TEST_VAR%\\clips"), "C:\\Temp\\clips");
        assert_eq!(expand_env_vars("%UNKNOWN_XYZ%\\a"), "%UNKNOWN_XYZ%\\a");
    }

    #[test]
    fn hotkey_combos() {
        let f9 = parse_hotkey_combo("f9").unwrap();
        assert_eq!(f9, Hotkey { modifiers: 0, vk: 0x78 });
        assert_eq!(f9.display(), "F9");
        let combo = parse_hotkey_combo("shift + ctrl + s").unwrap();
        assert_eq!(combo.modifiers, HK_MOD_CONTROL | HK_MOD_SHIFT);
        assert_eq!(combo.vk, 0x53);
        assert_eq!(combo.display(), "Ctrl+Shift+S");
        assert!(parse_hotkey_combo("S").is_none());
        assert!(parse_hotkey_combo("Ctrl+S").is_some());
        assert!(parse_hotkey_combo("Hyper+F9").is_none());
    }

    #[test]
    fn sanitize_hotkey_lists_and_app_volumes() {
        let mut c = Config::default();
        c.extra_hotkeys = vec![
            ExtraHotkey { key: "f10".into(), seconds: 999 },
            ExtraHotkey { key: "F10".into(), seconds: 10 },
            ExtraHotkey { key: "Quatsch".into(), seconds: 10 },
            ExtraHotkey { key: "F9".into(), seconds: 10 },
            ExtraHotkey { key: "ctrl+f7".into(), seconds: 1 },
            ExtraHotkey { key: "F6".into(), seconds: 5 },
        ];
        c.screenshot_hotkey = "Quatsch".into();
        c.long_hotkey = "ctrl+f12".into();
        c.bookmark_hotkey = " ".into();
        c.hotkey = "Quatsch".into();
        c.game_mode = "NurSpiele".into();
        c.app_volumes = vec![
            AppVolume { name: "  ".into(), volume: 1.0 },
            AppVolume { name: " Discord.exe ".into(), volume: 5.0 },
        ];
        c.sanitize();
        assert_eq!(c.extra_hotkeys.len(), 3);
        assert_eq!(c.extra_hotkeys[0], ExtraHotkey { key: "F10".into(), seconds: 120 });
        assert_eq!(c.extra_hotkeys[1], ExtraHotkey { key: "Ctrl+F7".into(), seconds: 5 });
        assert_eq!(c.extra_hotkeys[2], ExtraHotkey { key: "F6".into(), seconds: 5 });
        assert_eq!(c.screenshot_hotkey, "F11");
        assert_eq!(c.long_hotkey, "Ctrl+F12");
        assert_eq!(c.bookmark_hotkey, "");
        assert_eq!(c.hotkey, "F9");
        assert_eq!(c.game_mode, "always");
        assert_eq!(c.app_volumes, vec![AppVolume { name: "Discord.exe".into(), volume: 2.0 }]);
        let list = c.clip_hotkey_list();
        assert_eq!(list[0], (c.hotkey_combo(), 30));
        assert_eq!(list.len(), 4);
    }

    #[test]
    fn sanitize_clamps_new_fields_and_normalizes_hotkey() {
        let mut c = Config::default();
        c.audio_bitrate_kbps = 9999;
        c.buffer_mb = 1;
        c.monitor = 99;
        c.microphone = "  ".into();
        c.toast_position = "Mitte".into();
        c.hotkey = "ctrl+shift+f8".into();
        c.ptt_hotkey = "  v ".into();
        c.sanitize();
        assert_eq!(c.ptt_hotkey, "V");
        assert_eq!(c.audio_bitrate_kbps, MAX_AUDIO_BITRATE_KBPS);
        assert_eq!(c.buffer_mb, MIN_BUFFER_MB);
        assert_eq!(c.monitor, -2);
        assert_eq!(c.microphone, "default");
        assert_eq!(c.toast_position, "bottom_right");
        assert_eq!(c.hotkey, "Ctrl+Shift+F8");
        assert_eq!(normalize_ptt_key("capslock"), "CapsLock");
        assert_eq!(normalize_ptt_key("f5"), "F5");
        assert_eq!(normalize_ptt_key("ctrl+v"), "V");
        assert_eq!(normalize_ptt_key(""), "V");
        assert_eq!(normalize_ptt_key("Mouse1"), "V");
        assert_eq!(parse_ptt_key("CapsLock"), Some(0x14));
        assert_eq!(ptt_key_from_vk(0x56), Some(0x56));
        assert_eq!(ptt_key_from_vk(0x14), Some(0x14));
        assert_eq!(ptt_key_from_vk(0x10), None);
        let mut mono = Config::default();
        mono.audio_mono = true;
        assert_eq!(mono.audio_channels(), 1);
    }

    #[test]
    fn empty_hotkeys_stay_empty_and_roundtrip() {
        let mut c = Config::default();
        c.hotkey.clear();
        c.extra_hotkeys = vec![
            ExtraHotkey { key: " ".into(), seconds: 30 },
            ExtraHotkey { key: "F10".into(), seconds: 60 },
        ];
        c.screenshot_hotkey = "".into();
        c.long_hotkey.clear();
        c.bookmark_hotkey = "  ".into();
        c.game_toggle_hotkey.clear();
        c.sanitize();
        assert_eq!(c.hotkey, "");
        assert_eq!(c.screenshot_hotkey, "");
        assert_eq!(c.long_hotkey, "");
        assert_eq!(c.bookmark_hotkey, "");
        assert_eq!(c.game_toggle_hotkey, "");
        assert_eq!(c.extra_hotkeys.len(), 2);
        assert_eq!(c.extra_hotkeys[0], ExtraHotkey { key: "".into(), seconds: 30 });
        assert_eq!(c.extra_hotkeys[1], ExtraHotkey { key: "F10".into(), seconds: 60 });
        assert_eq!(hotkey_label(&c.hotkey), "Not set");
        assert_eq!(hotkey_label("F9"), "F9");
        let path = std::env::temp_dir().join(format!(
            "saintclip-test-empty-hotkeys-{}.json",
            std::process::id()
        ));
        c.save_to(&path).unwrap();
        let loaded = Config::load_from(&path).unwrap();
        assert_eq!(loaded, c);
        assert_eq!(loaded.hotkey, "");
        assert_eq!(loaded.extra_hotkeys[0].key, "");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn retention_and_buffer_limits() {
        let c = Config::default();
        // Default F10 = 60 s: 60 s + 2 GOPs (2 s) + 2 s Reserve.
        assert_eq!(c.max_clip_seconds(), 60);
        let expected = 64 * 10_000_000i64;
        assert!((c.video_retention_100ns() - expected).abs() <= 100);
        assert_eq!(c.audio_retention_100ns(), 65 * 10_000_000);
        assert_eq!(c.buffer_limit_bytes(), 256 * 1024 * 1024);

        let mut long = Config::default();
        long.clip_seconds = 100;
        assert_eq!(long.max_clip_seconds(), 100);
        assert!((long.video_retention_100ns() - 104 * 10_000_000i64).abs() <= 100);
        assert_eq!(long.audio_retention_100ns(), 105 * 10_000_000);

        let mut short = Config::default();
        short.clip_seconds = 30;
        short.extra_hotkeys = vec![ExtraHotkey { key: "F10".into(), seconds: 999 }];
        assert_eq!(short.max_clip_seconds(), 120);
    }

    #[test]
    fn ring_bytes_follow_bitrate_resolution_and_fps() {
        let low = Config::default();
        // Default 1080p60 at 8 Mbit/s: about 61 MB, well below the old fixed 256 MB.
        let low_bytes = low.video_ring_bytes();
        assert!(low_bytes > 60 * 1024 * 1024);
        assert!(low_bytes < 256 * 1024 * 1024);
        // 4K120 at 24 Mbit/s needs more memory for the same clip length.
        let mut high = Config::default();
        high.resolution = "4k".into();
        high.fps = 120;
        high.bitrate_kbps = 24_000;
        assert!(high.video_ring_bytes() > low_bytes);
        // The ring is exactly bitrate x retention time, without reserve.
        let retention_s = low.video_retention_100ns() as f64 / 10_000_000.0;
        let exact = ((low.bitrate_kbps as f64 * 1000.0 / 8.0) * retention_s).ceil() as usize;
        assert_eq!(low_bytes, exact.max(4 * 1024 * 1024));
        // Audio ring scales with audio bitrate/retention, not the video buffer.
        assert!(low.audio_ring_bytes() >= 512 * 1024);
        assert!(low.audio_ring_bytes() < 4 * 1024 * 1024);
    }
}

#[cfg(test)]
mod folder_tests {
    use super::*;

    #[test]
    fn watch_dirs_normalize_dedupe_and_default() {
        let default = "C:\\Users\\me\\Videos\\saintclip";
        let raw = vec![
            "  C:\\Clips  ".to_string(),
            "c:\\clips\\".to_string(),
            "   ".to_string(),
            "D:\\More\\".to_string(),
        ];
        let out = normalize_watch_dirs(&raw, default);
        assert_eq!(out, vec!["C:\\Clips", "D:\\More"]);
        let empty = normalize_watch_dirs(&[], default);
        assert_eq!(empty, vec![default]);
    }

    #[test]
    fn old_config_with_single_folder_loads() {
        let path = std::env::temp_dir().join(format!("saintclip_old_cfg_{}.json", std::process::id()));
        fs::write(&path, r#"{"save_dir":"C:\\OldClips"}"#).unwrap();
        let cfg = Config::load_from(&path).unwrap();
        assert_eq!(cfg.save_dir, "C:\\OldClips");
        assert!(cfg.watch_dirs.iter().any(|d| d.eq_ignore_ascii_case("C:\\OldClips")));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn game_folder_names_are_safe() {
        assert_eq!(game_folder_name(Some("Valorant")), "Valorant");
        assert_eq!(game_folder_name(Some("Minecraft")), "Minecraft");
        assert_eq!(game_folder_name(Some("Counter-Strike 2")), "Counter-Strike 2");
        assert_eq!(game_folder_name(None), OTHER_GAMES_FOLDER);
        assert_eq!(game_folder_name(Some("   ")), OTHER_GAMES_FOLDER);
        assert_eq!(game_folder_name(Some("...")), OTHER_GAMES_FOLDER);
        assert_eq!(game_folder_name(Some("a/b\\c:d*e?f\"g<h>i|j")), "a b c d e f g h i j");
        assert_eq!(game_folder_name(Some("  Game.  ")), "Game");
        assert_eq!(game_folder_name(Some("Game\u{0007}Name")), "Game Name");
        assert_eq!(game_folder_name(Some("CON")), OTHER_GAMES_FOLDER);
        let long = "x".repeat(150);
        assert_eq!(game_folder_name(Some(&long)).len(), 100);
    }

    #[test]
    fn target_folder_uses_game_subfolder() {
        let base = std::env::temp_dir().join(format!("saintclip_game_dir_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let (dir, note) = prepare_game_dir(&base, Some("Valorant"));
        assert_eq!(dir, base.join("Valorant"));
        assert!(dir.is_dir());
        assert!(note.is_none());
        let (dir, note) = prepare_game_dir(&base, None);
        assert_eq!(dir, base.join(OTHER_GAMES_FOLDER));
        assert!(dir.is_dir());
        assert!(note.is_none());
        let (dir, note) = prepare_game_dir(&base, Some("../.."));
        assert_eq!(dir, base.join(OTHER_GAMES_FOLDER));
        assert!(note.is_none());
        // A missing base folder: the game folder cannot be created; save to
        // the base folder and report the reason instead of failing.
        let missing = base.join("missing").join("nested");
        let (dir, note) = prepare_game_dir(&missing, Some("Valorant"));
        assert_eq!(dir, missing);
        assert!(note.unwrap().contains("Could not create the folder"));
        let _ = fs::remove_dir_all(&base);
    }
}
