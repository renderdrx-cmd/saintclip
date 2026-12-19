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
    /// Mikrofon: "off" = aus, "default" = Windows-Standardgeraet (Standard),
    /// sonst der Anzeigename des Aufnahmegeraets. Leer wird beim Laden zu "default".
    pub microphone: String,
    /// "auto" | "hardware" | "nvidia" | "amd" | "intel" | "software"
    pub encoder: String,
    /// "low" | "medium" | "high" | "ultra"
    pub quality: String,
    /// True when the user picked the "Custom" quality preset. The custom
    /// resolution, frame rate, bitrate and encoder are kept in the fields below.
    pub quality_custom: bool,
    /// "source" | "1080p" | "720p" | "480p" | "360p" (oder jede andere Hoehe in p)
    pub resolution: String,
    /// Target frame rate (15..120). Frames that arrive faster are dropped.
    pub fps: u32,
    /// Globaler Hotkey, z. B. "F9" oder "Ctrl+Shift+F9".
    pub hotkey: String,
    /// Optionale feste Bitrate in Mbit/s. None = aus Qualitaet/Aufloesung berechnen.
    pub bitrate_mbps: Option<u32>,
    /// Mauszeiger mit aufnehmen.
    pub capture_cursor: bool,
    /// Lautstaerke Systemton (0.0..2.0).
    pub system_volume: f32,
    /// Lautstaerke Mikrofon (0.0..2.0).
    pub microphone_volume: f32,
    /// AAC-Bitrate in kbit/s (64..320).
    pub audio_bitrate_kbps: u32,
    /// RAM-Limit fuer die Ringpuffer (Video + Audio) in MB (64..1024).
    pub buffer_mb: u32,
    /// Monitor: -2 = Hauptmonitor (Standard), -1 = alle Monitore nebeneinander,
    /// 0.. = einzelner Monitor (Index aus der Monitorliste).
    pub monitor: i32,
    /// Kleiner Hinweis, wenn ein Clip gespeichert wurde.
    pub toast: bool,
    /// Position des Hinweises: "top_right" | "top_left" | "bottom_left" | "bottom_right".
    pub toast_position: String,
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
            microphone: "default".to_string(),
            encoder: "auto".to_string(),
            quality: "medium".to_string(),
            quality_custom: false,
            resolution: "720p".to_string(),
            fps: 30,
            hotkey: "F9".to_string(),
            bitrate_mbps: None,
            capture_cursor: true,
            system_volume: 1.0,
            microphone_volume: 1.0,
            audio_bitrate_kbps: DEFAULT_AUDIO_BITRATE_KBPS,
            buffer_mb: DEFAULT_BUFFER_MB,
            monitor: -2,
            toast: true,
            toast_position: "bottom_right".to_string(),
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
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if !path.exists() {
            let cfg = Self::default();
            let mut warning = None;
            if let Err(e) = cfg.save_to(&path) {
                warning = Some(format!("Could not create the configuration: {e}"));
            }
            return (cfg, warning);
        }
        match fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))
            .and_then(|text| {
                // Tolerate a UTF-8 BOM at the start of the file.
                let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
                serde_json::from_str::<Config>(text).context("invalid JSON")
            })
        {
            Ok(mut cfg) => {
                cfg.sanitize();
                cfg.save_to(&path).ok();
                (cfg, None)
            }
            Err(e) => (
                Self::default(),
                Some(format!(
                    "Could not read config.json ({e}). Defaults are active."
                )),
            ),
        }
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self)? + "\n";
        fs::write(path, text)?;
        Ok(())
    }

    /// Setzt Werte in gueltige Bereiche und normalisiert Textfelder.
    pub fn sanitize(&mut self) {
        self.clip_seconds = self.clip_seconds.clamp(MIN_CLIP_SECONDS, MAX_CLIP_SECONDS);
        self.fps = self.fps.clamp(15, 120);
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
            self.resolution = "720p".to_string();
        }
        match parse_hotkey_combo(&self.hotkey) {
            Some(hk) => self.hotkey = hk.display(),
            None => self.hotkey = "F9".to_string(),
        }
        self.system_volume = self.system_volume.clamp(0.0, 2.0);
        self.microphone_volume = self.microphone_volume.clamp(0.0, 2.0);
        self.microphone = self.microphone.trim().to_string();
        if self.microphone.is_empty() {
            // Alte Standardwerte (leer) bedeuten jetzt: Windows-Standardgeraet an.
            self.microphone = "default".to_string();
        }
        self.audio_bitrate_kbps = self
            .audio_bitrate_kbps
            .clamp(MIN_AUDIO_BITRATE_KBPS, MAX_AUDIO_BITRATE_KBPS);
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
        if let Some(mbps) = self.bitrate_mbps {
            if !(1..=100).contains(&mbps) {
                self.bitrate_mbps = Some(mbps.clamp(1, 100));
            }
        }
        // Zusaetzliche Clip-Hotkeys: max. 3, gueltige Tasten, Laenge 5..120.
        let mut extras: Vec<ExtraHotkey> = Vec::new();
        for e in self.extra_hotkeys.drain(..) {
            if extras.len() >= 3 {
                break;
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
                seconds: e.seconds.clamp(MIN_CLIP_SECONDS, MAX_CLIP_SECONDS),
            });
        }
        self.extra_hotkeys = extras;
        match parse_hotkey_combo(&self.screenshot_hotkey) {
            Some(hk) => self.screenshot_hotkey = hk.display(),
            None => self.screenshot_hotkey = "F11".to_string(),
        }
        match parse_hotkey_combo(&self.long_hotkey) {
            Some(hk) => self.long_hotkey = hk.display(),
            None => self.long_hotkey = "F12".to_string(),
        }
        match parse_hotkey_combo(&self.bookmark_hotkey) {
            Some(hk) => self.bookmark_hotkey = hk.display(),
            None => self.bookmark_hotkey = "F8".to_string(),
        }
        match parse_hotkey_combo(&self.game_toggle_hotkey) {
            Some(hk) => self.game_toggle_hotkey = hk.display(),
            None => self.game_toggle_hotkey = "F7".to_string(),
        }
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
            if name.is_empty() || games.iter().any(|x| x.name.eq_ignore_ascii_case(&name)) {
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
            });
        }
        self.custom_games = games;
    }

    /// Escapes a process name for matching (`foo.exe` and `foo` are equal).
    pub fn game_rule(&self, exe: &str) -> Option<&GameSetting> {
        let stem = |s: &str| {
            let l = s.trim().to_ascii_lowercase();
            l.strip_suffix(".exe").unwrap_or(&l).to_string()
        };
        let want = stem(exe);
        self.custom_games
            .iter()
            .find(|g| stem(&g.name) == want || g.name.trim().eq_ignore_ascii_case(exe.trim()))
    }

    /// Copies this config and applies the quality preset of a game rule.
    pub fn for_game(&self, rule: &GameSetting) -> Config {
        let mut cfg = self.clone();
        if rule.quality != "default" {
            cfg.apply_quality_preset(&rule.quality);
        }
        cfg
    }

    /// Active quality preset: "low" | "standard" | "high" | "ultra" | "custom".
    pub fn quality_preset(&self) -> &'static str {
        if self.quality_custom {
            return "custom";
        }
        match (self.quality.as_str(), self.resolution.as_str()) {
            ("low", "360p") => "low",
            ("medium", "720p") => "standard",
            ("high", "1080p") => "high",
            ("ultra", "1440p") => "ultra",
            _ => "custom",
        }
    }

    /// Applies one of the quality presets ("low" | "standard" | "high" | "ultra").
    pub fn apply_quality_preset(&mut self, preset: &str) {
        if matches!(preset, "low" | "standard" | "high" | "ultra") {
            self.quality_custom = false;
        }
        match preset {
            "low" => {
                self.quality = "low".to_string();
                self.resolution = "360p".to_string();
            }
            "standard" => {
                self.quality = "medium".to_string();
                self.resolution = "720p".to_string();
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

    /// Aspect ratio as (width, height) when not "monitor".
    pub fn aspect_ratio_pair(&self) -> Option<(u32, u32)> {
        match self.aspect_ratio.as_str() {
            "16:9" => Some((16, 9)),
            "16:10" => Some((16, 10)),
            "4:3" => Some((4, 3)),
            _ => None,
        }
    }

    /// Capture folder with environment variables resolved.
    pub fn resolved_save_dir(&self) -> PathBuf {
        if self.save_dir.trim().is_empty() {
            let home = std::env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            home.join("Videos").join(APP_NAME)
        } else {
            PathBuf::from(expand_env_vars(self.save_dir.trim()))
        }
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

    /// RAM-Limit des Ringpuffers in Bytes.
    pub fn buffer_limit_bytes(&self) -> usize {
        self.buffer_mb as usize * 1024 * 1024
    }

    pub fn audio_bitrate_bps(&self) -> u32 {
        self.audio_bitrate_kbps * 1000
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

    pub fn long_combo(&self) -> Hotkey {
        parse_hotkey_combo(&self.long_hotkey).unwrap_or(Hotkey {
            modifiers: 0,
            vk: 0x7B,
        })
    }

    pub fn bookmark_combo(&self) -> Hotkey {
        parse_hotkey_combo(&self.bookmark_hotkey).unwrap_or(Hotkey {
            modifiers: 0,
            vk: 0x77,
        })
    }

    pub fn game_toggle_combo(&self) -> Hotkey {
        parse_hotkey_combo(&self.game_toggle_hotkey).unwrap_or(Hotkey {
            modifiers: 0,
            vk: 0x76,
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

    /// Bitrate in Bit/s aus Qualitaet, Aufloesung, Bildrate oder fester Vorgabe.
    pub fn bitrate_bps(&self, width: u32, height: u32) -> u32 {
        if let Some(mbps) = self.bitrate_mbps {
            return (mbps.clamp(1, 100) as u64 * 1_000_000) as u32;
        }
        let bpp = match self.quality.as_str() {
            "low" => 0.055,
            "medium" => 0.085,
            "high" => 0.125,
            "ultra" => 0.180,
            _ => 0.125,
        };
        let raw = width as f64 * height as f64 * self.fps as f64 * bpp;
        raw.clamp(600_000.0, 50_000_000.0) as u32
    }

    /// Rechnet die Quellgroesse auf die gewuenschte Aufnahmeaufloesung um.
    /// Es wird nie hochskaliert; Breite und Hoehe sind immer gerade (NV12).
    pub fn target_dimensions(&self, src_w: u32, src_h: u32) -> TargetDimensions {
        let src_w = (src_w & !1).max(2);
        let src_h = (src_h & !1).max(2);
        let cap_h = if matches!(self.resolution.as_str(), "source" | "native" | "original") {
            src_h
        } else {
            let digits: String = self
                .resolution
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            digits
                .parse::<u32>()
                .ok()
                .filter(|h| *h >= 120)
                .unwrap_or(src_h)
                .min(src_h)
        };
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
        _ => None,
    }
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
    fn defaults_are_sane() {
        let c = Config::default();
        assert_eq!(c.clip_seconds, 30);
        assert_eq!(c.fps, 30);
        assert_eq!(c.quality, "medium");
        assert_eq!(c.quality_preset(), "standard");
        assert_eq!(c.encoder, "auto");
        assert_eq!(c.audio_bitrate_kbps, 192);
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
        assert_eq!(c.aspect_ratio, "monitor");
        assert!(c.custom_games.is_empty());
        assert_eq!(parse_hotkey("F9"), Some(0x78));
        assert_eq!(parse_hotkey("f1"), Some(0x70));
        assert!(parse_hotkey("F13").is_none());
    }

    #[test]
    fn dimensions_never_upscale_and_stay_even() {
        let c = Config::default(); // 720p
        let d = c.target_dimensions(1920, 1080);
        assert_eq!((d.width, d.height), (1280, 720));
        let d = c.target_dimensions(1024, 768);
        assert_eq!((d.width, d.height), (960, 720));
        let d = c.target_dimensions(1280, 720);
        assert_eq!((d.width, d.height), (1280, 720));
        let d = c.target_dimensions(3840, 2160);
        assert_eq!((d.width, d.height), (1280, 720));
        let mut src = Config::default();
        src.resolution = "source".into();
        let d = src.target_dimensions(1366, 768);
        assert_eq!((d.width, d.height), (1366, 768));
        src.aspect_ratio = "4:3".into();
        src.resolution = "1080p".into();
        let d = src.target_dimensions(1920, 1080);
        assert_eq!((d.width, d.height), (1440, 1080));
    }

    #[test]
    fn quality_presets_and_game_rules() {
        let mut c = Config::default();
        for (preset, res, q) in [
            ("low", "360p", "low"),
            ("standard", "720p", "medium"),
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
        // Picking "Custom" keeps the current values but stays on custom.
        c.apply_quality_preset("ultra");
        c.quality_custom = true;
        assert_eq!(c.quality_preset(), "custom");
        assert_eq!(c.resolution, "1440p");
        c.apply_quality_preset("high");
        assert_eq!(c.quality_preset(), "high");
        c.custom_games = vec![
            GameSetting { name: " cs2.exe ".into(), mode: "session".into(), quality: "low".into() },
            GameSetting { name: "".into(), mode: "clips".into(), quality: "default".into() },
            GameSetting { name: "CS2".into(), mode: "off".into(), quality: "bogus".into() },
            GameSetting { name: "Valorant".into(), mode: "weird".into(), quality: "ultra".into() },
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
    fn bitrate_scales_with_quality() {
        let mut c = Config::default();
        c.fps = 30;
        c.quality = "low".into();
        let low = c.bitrate_bps(1280, 720);
        c.quality = "ultra".into();
        let ultra = c.bitrate_bps(1280, 720);
        assert!(ultra > low * 2);
        c.bitrate_mbps = Some(12);
        assert_eq!(c.bitrate_bps(1280, 720), 12_000_000);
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
        assert_eq!(c.bookmark_hotkey, "F8");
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
        c.sanitize();
        assert_eq!(c.audio_bitrate_kbps, MAX_AUDIO_BITRATE_KBPS);
        assert_eq!(c.buffer_mb, MIN_BUFFER_MB);
        assert_eq!(c.monitor, -2);
        assert_eq!(c.microphone, "default");
        assert_eq!(c.toast_position, "bottom_right");
        assert_eq!(c.hotkey, "Ctrl+Shift+F8");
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
}
