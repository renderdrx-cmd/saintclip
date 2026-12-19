//! Eigene, gezeichnete Oberflaeche (Direct2D/DirectWrite, monochrom):
//! Hauptansicht mit Clip-Button, Reglern und Galerie sowie versteckter
//! Erweitert-Ansicht (Shift+Klick auf das Logo oder Klick auf "v0.1").

mod draw;
mod layout;

use crate::audio::{list_audio_apps, list_microphones};
use crate::autostart;
use crate::autotune;
use crate::capture::{self, MonitorInfo};
use crate::config::{
    hotkey_from_parts, key_name, parse_hotkey_combo, AppVolume, Config, Hotkey, HK_MOD_ALT,
    HK_MOD_CONTROL, HK_MOD_SHIFT, HK_MOD_WIN, MAX_AUDIO_BITRATE_KBPS, MAX_BUFFER_MB,
    MIN_AUDIO_BITRATE_KBPS, MIN_BUFFER_MB,
};
use crate::engine::{start_engine, EngineHandle, SharedStatus, Status};
use crate::favorites::Favorites;
use crate::gallery::{self, ClipEntry, MediaKind, SortOrder};
use crate::log;
use crate::player::{Player, PlayerFrame, WM_PLAYER_FRAME};
use crate::theme::Theme;
use crate::toast::Toast;
use crate::tray::{
    create_app_icon, Tray, CMD_EXIT, CMD_OPEN_CONFIG, CMD_OPEN_FOLDER, CMD_SAVE, CMD_SHOW, WM_TRAYICON,
};
use anyhow::{anyhow, Context, Result};
use draw::Renderer;
use layout::{compute, slider_fraction, Layout, MenuAction, Rect};
use std::ffi::c_void;
use std::fs;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, InvalidateRect, UpdateWindow, PAINTSTRUCT,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, RegisterHotKey, ReleaseCapture, SetCapture, UnregisterHotKey, HOT_KEY_MODIFIERS,
    MOD_NOREPEAT, VK_CONTROL, VK_ESCAPE, VK_LWIN, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, IShellItem, ShellExecuteW, FOS_FORCEFILESYSTEM,
    FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::*;

const HOTKEY_ID: i32 = 1;
const HKID_EXTRA_BASE: i32 = 2;
const HKID_SCREENSHOT: i32 = 10;
const HKID_LONG: i32 = 11;
const HKID_BOOKMARK: i32 = 12;
const HKID_GAME_TOGGLE: i32 = 13;
const TIMER_ID: usize = 1;
/// Nachricht an die laufende Instanz: Fenster nach vorn holen.
pub const WM_SHOW_FROM_SECOND: u32 = WM_APP + 2;
const WINDOW_CLASS_NAME: PCWSTR = w!("SaintclipMainWindow");
const WINDOW_TITLE: PCWSTR = w!("saintclip");
const LOGICAL_WIDTH: f32 = 560.0;
const LOGICAL_HEIGHT: f32 = 676.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Main,
    Advanced,
    Player,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupKind {
    Microphone,
    Monitor,
    Toast,
    Quality,
    Hotkeys,
    ClipLengths,
    GameMode,
    AudioApps,
    Sort,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyTarget {
    Main,
    Extra(usize),
    Screenshot,
    Long,
    Bookmark,
    GameToggle,
}

impl HotkeyTarget {
    fn label(&self) -> String {
        match self {
            HotkeyTarget::Main => "Clip 1".to_string(),
            HotkeyTarget::Extra(i) => format!("Clip {}", i + 2),
            HotkeyTarget::Screenshot => "Screenshot".to_string(),
            HotkeyTarget::Long => "Lange Aufnahme".to_string(),
            HotkeyTarget::Bookmark => "Bookmark".to_string(),
            HotkeyTarget::GameToggle => "Spiel an/aus".to_string(),
        }
    }
}

pub struct PopupItem {
    pub rect: Rect,
    pub label: String,
    pub value: String,
    pub selected: bool,
}

pub struct Popup {
    pub kind: PopupKind,
    pub panel: Rect,
    pub items: Vec<PopupItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SliderKind {
    Clip,
    SystemVolume,
    MicrophoneVolume,
    Bitrate,
    AudioBitrate,
    Buffer,
}

impl SliderKind {
    /// Regler, die waehrend des Ziehens live an die Engine gehen (billig).
    fn live(self) -> bool {
        matches!(
            self,
            SliderKind::Clip | SliderKind::SystemVolume | SliderKind::MicrophoneVolume
        )
    }
}

pub struct App {
    hwnd: HWND,
    engine: Option<EngineHandle>,
    status: SharedStatus,
    tray: Option<Tray>,
    toast: Option<Toast>,
    config: Config,
    theme: Theme,
    renderer: Option<Renderer>,
    scale: f32,
    client_w: f32,
    client_h: f32,
    view: View,
    clips: Vec<ClipEntry>,
    monitors: Vec<MonitorInfo>,
    mic_devices: Vec<String>,
    gallery_scroll: f32,
    last_clip_count: u32,
    last_status: Status,
    mouse: (f32, f32),
    drag: Option<SliderKind>,
    popup: Option<Popup>,
    pending_delete: Option<(PathBuf, Instant)>,
    auto_summary: Option<String>,
    notice: Option<String>,
    hotkeys: Vec<(i32, Hotkey)>,
    hotkey_target: Option<HotkeyTarget>,
    favorites: Favorites,
    sort_order: SortOrder,
    autostart: bool,
    settings_open: bool,
    player: Option<Player>,
    player_path: Option<PathBuf>,
    player_frame: Option<PlayerFrame>,
    player_muted: bool,
    taskbar_created_msg: u32,
    icon: HICON,
    tick: u32,
    last_tip: String,
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn is_modifier_vk(vk: u32) -> bool {
    matches!(vk, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

fn key_down(vk: u16) -> bool {
    (unsafe { GetKeyState(vk as i32) } as u16 & 0x8000) != 0
}

/// Gewuenschte globale Hotkeys laut Konfiguration: (ID, Kombination).
fn desired_hotkeys(cfg: &Config) -> Vec<(i32, Hotkey)> {
    let mut out = vec![(HOTKEY_ID, cfg.hotkey_combo())];
    for (i, e) in cfg.extra_hotkeys.iter().enumerate().take(3) {
        if let Some(hk) = parse_hotkey_combo(&e.key) {
            out.push((HKID_EXTRA_BASE + i as i32, hk));
        }
    }
    out.push((HKID_SCREENSHOT, cfg.screenshot_combo()));
    out.push((HKID_LONG, cfg.long_combo()));
    out.push((HKID_BOOKMARK, cfg.bookmark_combo()));
    out.push((HKID_GAME_TOGGLE, cfg.game_toggle_combo()));
    out
}

fn next_clip_preset(cur: u32) -> u32 {
    const PRESETS: [u32; 5] = [15, 30, 60, 90, 120];
    PRESETS
        .iter()
        .copied()
        .find(|p| *p > cur)
        .unwrap_or(PRESETS[0])
}

fn next_volume_preset(cur: f32) -> f32 {
    const PRESETS: [f32; 6] = [1.0, 0.70, 0.50, 0.35, 0.0, 1.50];
    let idx = PRESETS
        .iter()
        .position(|p| (p - cur).abs() < 0.01)
        .map(|i| (i + 1) % PRESETS.len())
        .unwrap_or(0);
    PRESETS[idx]
}

impl App {
    fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    fn read_client_size(&mut self) {
        let mut rc = RECT::default();
        if unsafe { GetClientRect(self.hwnd, &mut rc) }.is_ok() {
            self.client_w = (rc.right - rc.left).max(1) as f32;
            self.client_h = (rc.bottom - rc.top).max(1) as f32;
        }
    }

    fn set_notice(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        log::warn(&msg);
        self.notice = Some(msg);
        self.invalidate();
    }

    pub(crate) fn hotkey_capture(&self) -> bool {
        self.hotkey_target.is_some()
    }

    pub(crate) fn hotkeys_short(&self) -> String {
        let mut keys = vec![self.config.hotkey.clone()];
        for e in &self.config.extra_hotkeys {
            keys.push(e.key.clone());
        }
        keys.join(" · ")
    }

    pub(crate) fn clip_lengths_short(&self) -> String {
        let mut parts = vec![format!("{} s", self.config.clip_seconds)];
        for e in &self.config.extra_hotkeys {
            parts.push(format!("{} s", e.seconds));
        }
        parts.join("/")
    }

    pub(crate) fn audio_apps_short(&self) -> String {
        let n = self.config.app_volumes.iter().filter(|a| (a.volume - 1.0).abs() > 0.001).count();
        if n == 0 {
            "Standard".to_string()
        } else {
            format!("{n} Apps")
        }
    }

    // ------------------------------------------------------------------
    // Konfiguration
    // ------------------------------------------------------------------

    fn save_config(&mut self) {
        if let Err(e) = self.config.save_to(&Config::config_path()) {
            let msg = format!("Konfiguration konnte nicht gespeichert werden: {e}");
            log::error(&msg);
            self.notice = Some(msg);
        }
    }

    fn sync_engine_config(&mut self) {
        if let Some(engine) = &self.engine {
            engine.update_config(self.config.clone());
        }
    }

    fn update_tray_tip(&mut self) {
        let tip = if self.last_status.long_recording {
            "saintclip – Lange Aufnahme läuft".to_string()
        } else {
            let state = if self.last_status.state == "Laeuft" {
                "Läuft"
            } else if self.last_status.state == "Pausiert" {
                "Pausiert"
            } else {
                "Aufnahme aus"
            };
            format!(
                "saintclip – {} – {} speichert die letzten {} s",
                state, self.config.hotkey, self.config.clip_seconds
            )
        };
        if tip != self.last_tip {
            if let Some(tray) = self.tray.as_mut() {
                tray.update_tip(&tip);
            }
            self.last_tip = tip;
        }
    }

    /// Aendert die Konfiguration dauerhaft: speichern + live an die Engine.
    fn apply_full<F: FnOnce(&mut Config)>(&mut self, f: F) {
        let mut cfg = self.config.clone();
        f(&mut cfg);
        cfg.sanitize();
        if cfg == self.config {
            return;
        }
        let old_dir = self.config.resolved_save_dir();
        self.config = cfg;
        self.save_config();
        self.sync_engine_config();
        if self.config.resolved_save_dir() != old_dir {
            self.popup = None;
            self.reload_gallery();
        }
        self.update_tray_tip();
        self.invalidate();
    }

    /// Aendert nur die lokale Anzeige/Konfiguration (fuer Regler waehrend des Ziehens).
    fn apply_local<F: FnOnce(&mut Config)>(&mut self, live_to_engine: bool, f: F) {
        let mut cfg = self.config.clone();
        f(&mut cfg);
        cfg.sanitize();
        if cfg == self.config {
            return;
        }
        self.config = cfg;
        if live_to_engine {
            self.sync_engine_config();
        }
        self.invalidate();
    }

    fn finish_drag(&mut self) {
        if self.drag.take().is_none() {
            return;
        }
        unsafe {
            let _ = ReleaseCapture();
        }
        self.save_config();
        self.sync_engine_config();
        self.update_tray_tip();
        self.invalidate();
    }

    fn begin_drag(&mut self, kind: SliderKind, x: f32) {
        self.drag = Some(kind);
        unsafe {
            SetCapture(self.hwnd);
        }
        self.drag_slider_to(kind, x);
    }

    fn reload_gallery(&mut self) {
        self.clips = gallery::list_clips(&self.config.resolved_save_dir());
        gallery::sort_clips(&mut self.clips, self.sort_order);
        self.pending_delete = None;
        let max = compute(self).main.max_scroll;
        self.gallery_scroll = self.gallery_scroll.clamp(0.0, max);
        self.invalidate();
    }

    // ------------------------------------------------------------------
    // Aktionen
    // ------------------------------------------------------------------

    fn request_save(&mut self) {
        if let Some(engine) = &self.engine {
            engine.request_save();
        }
    }

    fn request_save_seconds(&mut self, seconds: u32) {
        if let Some(engine) = &self.engine {
            engine.request_save_seconds(seconds);
        }
    }

    fn request_screenshot(&mut self) {
        if let Some(engine) = &self.engine {
            engine.request_screenshot();
        }
    }

    fn request_long_toggle(&mut self) {
        if let Some(engine) = &self.engine {
            engine.request_long_toggle();
        }
    }

    fn request_bookmark(&mut self) {
        if let Some(engine) = &self.engine {
            engine.request_bookmark();
        }
    }

    fn request_game_toggle(&mut self) {
        if let Some(engine) = &self.engine {
            engine.request_game_toggle();
        }
    }

    fn handle_hotkey(&mut self, id: i32) {
        if self.hotkey_target.is_some() {
            return;
        }
        match id {
            HOTKEY_ID => self.request_save(),
            HKID_SCREENSHOT => self.request_screenshot(),
            HKID_LONG => self.request_long_toggle(),
            HKID_BOOKMARK => self.request_bookmark(),
            HKID_GAME_TOGGLE => self.request_game_toggle(),
            i if (HKID_EXTRA_BASE..HKID_EXTRA_BASE + 3).contains(&i) => {
                let idx = (i - HKID_EXTRA_BASE) as usize;
                if let Some(e) = self.config.extra_hotkeys.get(idx) {
                    let secs = e.seconds;
                    self.request_save_seconds(secs);
                }
            }
            _ => {}
        }
    }

    fn open_folder(&mut self) {
        let dir = self.config.resolved_save_dir();
        if let Err(e) = fs::create_dir_all(&dir) {
            self.set_notice(format!("Ordner konnte nicht angelegt werden: {e}"));
            return;
        }
        self.shell_open(&dir);
    }

    fn shell_open(&mut self, path: &Path) {
        let wide = to_wide(&path.to_string_lossy());
        let res = unsafe {
            ShellExecuteW(
                self.hwnd,
                w!("open"),
                PCWSTR(wide.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if res.0 as isize <= 32 {
            self.set_notice(format!("Konnte nicht geöffnet werden: {}", path.display()));
        }
    }

    fn reveal_in_explorer(&mut self, path: &Path) {
        let exe = to_wide("explorer.exe");
        let params = to_wide(&format!("/select,\"{}\"", path.display()));
        let res = unsafe {
            ShellExecuteW(
                self.hwnd,
                w!("open"),
                PCWSTR(exe.as_ptr()),
                PCWSTR(params.as_ptr()),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if res.0 as isize <= 32 {
            self.set_notice(format!("Explorer konnte nicht geöffnet werden: {}", path.display()));
        }
    }

    fn open_config(&mut self) {
        let path = Config::config_path();
        if !path.exists() {
            let _ = fs::create_dir_all(Config::app_data_dir());
            let _ = self.config.save_to(&path);
        }
        let exe = to_wide("notepad.exe");
        let params = to_wide(&format!("\"{}\"", path.display()));
        let res = unsafe {
            ShellExecuteW(
                self.hwnd,
                w!("open"),
                PCWSTR(exe.as_ptr()),
                PCWSTR(params.as_ptr()),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if res.0 as isize <= 32 {
            self.set_notice(format!("Editor konnte nicht geöffnet werden: {}", path.display()));
        }
    }

    fn show_window(&mut self) {
        unsafe {
            if IsIconic(self.hwnd).as_bool() {
                let _ = ShowWindow(self.hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
            }
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    fn choose_folder(&mut self) -> Option<PathBuf> {
        let result = (|| -> Result<PathBuf> {
            unsafe {
                let dialog: IFileOpenDialog =
                    CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)?;
                let opts = dialog.GetOptions()?;
                dialog.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)?;
                dialog.SetTitle(w!("Speicherort für Clips wählen"))?;
                if dialog.Show(self.hwnd).is_err() {
                    return Err(anyhow!("Auswahl abgebrochen"));
                }
                let item: IShellItem = dialog.GetResult()?;
                let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
                let text = name.to_string()?;
                CoTaskMemFree(Some(name.0 as *const c_void));
                Ok(PathBuf::from(text))
            }
        })();
        match result {
            Ok(p) => Some(p),
            Err(_) => None,
        }
    }

    fn run_auto_setup(&mut self) {
        self.notice = None;
        let sys = autotune::detect();
        let (mw, mh) = self.selected_monitor_size();
        let (cfg, sentence) = autotune::recommend(&sys, mw, mh, &self.config);
        log::info(&format!(
            "PC einrichten: {} Kerne, {:.1} GB RAM, GPU '{}' ({:.1} GB VRAM), Hardware-Encoder: {}, Software-Encoder: {} -> {}",
            sys.cores,
            sys.ram_gb,
            sys.gpu_name,
            sys.gpu_vram_gb,
            if sys.hw_encoders.is_empty() { "nein".to_string() } else { sys.hw_encoders.join(", ") },
            if sys.sw_encoder { "ja" } else { "nein" },
            sentence
        ));
        self.auto_summary = Some(sentence);
        let old = self.config.clone();
        let mut new_cfg = cfg;
        new_cfg.sanitize();
        let old_dir = old.resolved_save_dir();
        self.config = new_cfg;
        self.save_config();
        self.sync_engine_config();
        if self.config.resolved_save_dir() != old_dir {
            self.reload_gallery();
        }
        self.update_tray_tip();
        self.invalidate();
    }

    // ------------------------------------------------------------------
    // Popups (Mikrofon, Monitor)
    // ------------------------------------------------------------------

    fn microphone_is_off(&self) -> bool {
        let m = self.config.microphone.trim();
        m.is_empty()
            || m.eq_ignore_ascii_case("off")
            || m.eq_ignore_ascii_case("aus")
            || m == "-"
    }

    fn current_mic_value(&self) -> String {
        let m = self.config.microphone.trim();
        if self.microphone_is_off() {
            "off".to_string()
        } else if m.eq_ignore_ascii_case("default") || m.eq_ignore_ascii_case("standard") {
            "default".to_string()
        } else if let Some(n) = self.mic_devices.iter().find(|n| n.eq_ignore_ascii_case(m)) {
            n.clone()
        } else if let Some(n) = self
            .mic_devices
            .iter()
            .find(|n| n.to_lowercase().contains(&m.to_lowercase()))
        {
            n.clone()
        } else {
            m.to_string()
        }
    }

    pub(crate) fn microphone_label(&self) -> String {
        let m = self.config.microphone.trim();
        if self.microphone_is_off() {
            "Aus".to_string()
        } else if m.eq_ignore_ascii_case("default") || m.eq_ignore_ascii_case("standard") {
            "Standardgerät".to_string()
        } else if let Some(n) = self.mic_devices.iter().find(|n| n.eq_ignore_ascii_case(m)) {
            n.clone()
        } else if let Some(n) = self
            .mic_devices
            .iter()
            .find(|n| n.to_lowercase().contains(&m.to_lowercase()))
        {
            n.clone()
        } else {
            format!("{m} (nicht gefunden)")
        }
    }

    /// Aufnahmegroesse der aktuellen Monitorwahl (alle Monitore: Hauptmonitor-
    /// Hoehe, Breiten skaliert und aufsummiert).
    pub(crate) fn selected_monitor_size(&self) -> (u32, u32) {
        if self.monitors.is_empty() {
            return (1920, 1080);
        }
        let even = |v: u32| (v & !1).max(2);
        let primary_idx = self.monitors.iter().position(|m| m.primary).unwrap_or(0);
        if self.config.monitor == capture::MONITOR_ALL {
            let h = even(self.monitors[primary_idx].height);
            let mut total: u64 = 0;
            for m in &self.monitors {
                let w = even(m.width);
                let mh = even(m.height);
                total += even(((w as u64 * h as u64 + (mh as u64) / 2) / mh as u64) as u32) as u64;
            }
            return (even(total.min(u32::MAX as u64) as u32), h);
        }
        let i = self.effective_monitor_index();
        let m = &self.monitors[i];
        (even(m.width), even(m.height))
    }

    fn effective_monitor_index(&self) -> usize {
        if self.monitors.is_empty() {
            return 0;
        }
        if self.config.monitor >= 0 {
            (self.config.monitor as usize).min(self.monitors.len() - 1)
        } else if self.config.monitor == capture::MONITOR_ALL {
            0
        } else {
            self.monitors.iter().position(|m| m.primary).unwrap_or(0)
        }
    }

    pub(crate) fn selected_monitor_label(&self) -> String {
        if self.monitors.is_empty() {
            return "Kein Monitor gefunden".to_string();
        }
        let (w, h) = self.selected_monitor_size();
        if self.config.monitor == capture::MONITOR_ALL {
            return format!("Alle Monitore ({}) · {}×{}", self.monitors.len(), w, h);
        }
        if self.config.monitor < 0 {
            return format!("Hauptmonitor · {}×{}", w, h);
        }
        let i = self.effective_monitor_index();
        let m = &self.monitors[i];
        format!(
            "Monitor {} · {}×{}{}",
            i + 1,
            m.width,
            m.height,
            if m.primary { " · Primär" } else { "" }
        )
    }

    /// Kurzer Text fuer das Settings-Menue.
    pub(crate) fn selected_monitor_short(&self) -> String {
        if self.config.monitor == capture::MONITOR_ALL {
            "Alle".to_string()
        } else if self.config.monitor < 0 || self.monitors.is_empty() {
            "Haupt".to_string()
        } else {
            format!("Monitor {}", self.effective_monitor_index() + 1)
        }
    }

    fn build_popup(&mut self, kind: PopupKind, anchor: Rect, options: Vec<(String, String, bool)>) {
        let s = self.scale;
        let item_h = 30.0 * s;
        let panel_y = anchor.bottom() + 4.0 * s;
        let available = (self.client_h - panel_y - 8.0 * s).max(item_h * 2.0);
        let max_items = (((available - 8.0 * s) / item_h).floor() as usize).max(1);
        let shown = options.len().min(max_items);
        let panel_w = anchor.w.max(236.0 * s).min(self.client_w - 16.0 * s).max(120.0 * s);
        let panel_h = shown as f32 * item_h + 8.0 * s;
        let panel_x = (anchor.right() - panel_w)
            .clamp(8.0 * s, (self.client_w - panel_w - 8.0 * s).max(8.0 * s));
        let panel = Rect::new(panel_x, panel_y, panel_w, panel_h);
        let items = options
            .into_iter()
            .take(shown)
            .enumerate()
            .map(|(i, (label, value, selected))| PopupItem {
                rect: Rect::new(
                    panel.x + 4.0 * s,
                    panel.y + 4.0 * s + i as f32 * item_h,
                    panel.w - 8.0 * s,
                    item_h - 2.0 * s,
                ),
                label,
                value,
                selected,
            })
            .collect();
        self.popup = Some(Popup {
            kind,
            panel,
            items,
        });
        self.invalidate();
    }

    fn open_mic_popup(&mut self, anchor: Rect) {
        self.mic_devices = list_microphones();
        let current = self.current_mic_value();
        let mut options = vec![
            ("Aus".to_string(), "off".to_string(), current == "off"),
            (
                "Standardgerät".to_string(),
                "default".to_string(),
                current == "default",
            ),
        ];
        for d in &self.mic_devices {
            options.push((d.clone(), d.clone(), current == *d));
        }
        self.build_popup(PopupKind::Microphone, anchor, options);
    }

    fn open_monitor_popup(&mut self, anchor: Rect) {
        self.monitors = capture::enumerate_monitors();
        if self.monitors.is_empty() {
            self.set_notice("Keine Monitore gefunden.");
            return;
        }
        let current = self.config.monitor;
        let mut options = vec![
            (
                "Hauptmonitor".to_string(),
                capture::MONITOR_PRIMARY.to_string(),
                current == capture::MONITOR_PRIMARY,
            ),
            (
                "Alle Monitore nebeneinander".to_string(),
                capture::MONITOR_ALL.to_string(),
                current == capture::MONITOR_ALL,
            ),
        ];
        for (i, m) in self.monitors.iter().enumerate() {
            let label = format!(
                "Monitor {} · {}×{}{}",
                i + 1,
                m.width,
                m.height,
                if m.primary { " · Primär" } else { "" }
            );
            options.push((label, i.to_string(), current == i as i32));
        }
        self.build_popup(PopupKind::Monitor, anchor, options);
    }

    fn handle_popup_click(&mut self, x: f32, y: f32) {
        let Some(popup) = self.popup.take() else {
            return;
        };
        let chosen = popup
            .items
            .iter()
            .find(|it| it.rect.contains(x, y))
            .map(|it| it.value.clone());
        if let Some(value) = chosen {
            match popup.kind {
                PopupKind::Microphone => self.apply_full(|c| c.microphone = value),
                PopupKind::Monitor => {
                    if let Ok(idx) = value.parse::<i32>() {
                        self.apply_full(|c| c.monitor = idx);
                    }
                }
                PopupKind::Toast => {
                    if value == "off" {
                        self.apply_full(|c| c.toast = false);
                    } else {
                        self.apply_full(|c| {
                            c.toast = true;
                            c.toast_position = value;
                        });
                    }
                }
                PopupKind::Quality => self.apply_full(|c| c.quality = value),
                PopupKind::GameMode => self.apply_full(|c| c.game_mode = value),
                PopupKind::Sort => {
                    self.sort_order = match value.as_str() {
                        "oldest" => SortOrder::Oldest,
                        "largest" => SortOrder::Largest,
                        "name" => SortOrder::Name,
                        _ => SortOrder::Newest,
                    };
                    self.reload_gallery();
                }
                PopupKind::Hotkeys => {
                    let target = if value == "main" {
                        Some(HotkeyTarget::Main)
                    } else if let Some(i) = value.strip_prefix("extra:") {
                        i.parse::<usize>().ok().map(HotkeyTarget::Extra)
                    } else {
                        match value.as_str() {
                            "screenshot" => Some(HotkeyTarget::Screenshot),
                            "long" => Some(HotkeyTarget::Long),
                            "bookmark" => Some(HotkeyTarget::Bookmark),
                            "gametoggle" => Some(HotkeyTarget::GameToggle),
                            _ => None,
                        }
                    };
                    if let Some(t) = target {
                        self.start_hotkey_capture(t);
                    }
                }
                PopupKind::ClipLengths => {
                    if value == "main" {
                        let cur = self.config.clip_seconds;
                        let next = next_clip_preset(cur);
                        self.apply_full(|c| c.clip_seconds = next);
                    } else if let Some(i) = value.strip_prefix("extra:") {
                        if let Ok(i) = i.parse::<usize>() {
                            let cur = self
                                .config
                                .extra_hotkeys
                                .get(i)
                                .map(|e| e.seconds)
                                .unwrap_or(30);
                            let next = next_clip_preset(cur);
                            self.apply_full(|c| {
                                if let Some(e) = c.extra_hotkeys.get_mut(i) {
                                    e.seconds = next;
                                }
                            });
                        }
                    }
                }
                PopupKind::AudioApps => {
                    let name = value;
                    let cur = self
                        .config
                        .app_volumes
                        .iter()
                        .find(|a| a.name.eq_ignore_ascii_case(&name))
                        .map(|a| a.volume)
                        .unwrap_or(1.0);
                    let next = next_volume_preset(cur);
                    self.apply_full(|c| {
                        c.app_volumes
                            .retain(|a| !a.name.eq_ignore_ascii_case(&name));
                        if (next - 1.0).abs() > 0.001 {
                            c.app_volumes.push(AppVolume {
                                name: name.clone(),
                                volume: next,
                            });
                        }
                    });
                }
            }
        }
        self.invalidate();
    }

    fn open_hotkeys_popup(&mut self, anchor: Rect) {
        let cfg = &self.config;
        let mut options = vec![(
            "Clip 1".to_string(),
            "main".to_string(),
            false,
        )];
        for (i, e) in cfg.extra_hotkeys.iter().enumerate().take(3) {
            options.push((format!("Clip {}", i + 2), format!("extra:{i}"), false));
            let _ = e;
        }
        options.push(("Screenshot".to_string(), "screenshot".to_string(), false));
        options.push(("Lange Aufnahme".to_string(), "long".to_string(), false));
        options.push(("Bookmark".to_string(), "bookmark".to_string(), false));
        options.push(("Spiel an/aus".to_string(), "gametoggle".to_string(), false));
        // Werte sind die aktuellen Tasten.
        let keys: Vec<String> = {
            let mut k = vec![cfg.hotkey.clone()];
            for e in cfg.extra_hotkeys.iter().take(3) {
                k.push(e.key.clone());
            }
            k.push(cfg.screenshot_hotkey.clone());
            k.push(cfg.long_hotkey.clone());
            k.push(cfg.bookmark_hotkey.clone());
            k.push(cfg.game_toggle_hotkey.clone());
            k
        };
        for (opt, key) in options.iter_mut().zip(keys) {
            opt.0 = format!("{}  ·  {}", opt.0, key);
        }
        self.build_popup(PopupKind::Hotkeys, anchor, options);
    }

    fn open_clip_lengths_popup(&mut self, anchor: Rect) {
        let cfg = &self.config;
        let mut options = vec![(
            format!("Clip 1  ·  {} s", cfg.clip_seconds),
            "main".to_string(),
            false,
        )];
        for (i, e) in cfg.extra_hotkeys.iter().enumerate().take(3) {
            options.push((
                format!("Clip {}  ·  {} s", i + 2, e.seconds),
                format!("extra:{i}"),
                false,
            ));
        }
        self.build_popup(PopupKind::ClipLengths, anchor, options);
    }

    fn open_game_mode_popup(&mut self, anchor: Rect) {
        let m = self.config.game_mode.as_str();
        let options = vec![
            ("Immer".to_string(), "always".to_string(), m == "always"),
            ("Nur in Spielen".to_string(), "games".to_string(), m == "games"),
            ("Hotkey an/aus".to_string(), "toggle".to_string(), m == "toggle"),
        ];
        self.build_popup(PopupKind::GameMode, anchor, options);
    }

    fn open_sort_popup(&mut self, anchor: Rect) {
        let o = self.sort_order;
        let options = vec![
            ("Neueste zuerst".to_string(), "newest".to_string(), o == SortOrder::Newest),
            ("Älteste zuerst".to_string(), "oldest".to_string(), o == SortOrder::Oldest),
            ("Größte zuerst".to_string(), "largest".to_string(), o == SortOrder::Largest),
            ("Name (A–Z)".to_string(), "name".to_string(), o == SortOrder::Name),
        ];
        self.build_popup(PopupKind::Sort, anchor, options);
    }

    fn open_audio_apps_popup(&mut self, anchor: Rect) {
        let apps = list_audio_apps();
        if apps.is_empty() {
            self.set_notice("Keine aktiven Audio-Apps gefunden.");
            return;
        }
        let options = apps
            .iter()
            .map(|name| {
                let v = self
                    .config
                    .app_volumes
                    .iter()
                    .find(|a| a.name.eq_ignore_ascii_case(name))
                    .map(|a| a.volume)
                    .unwrap_or(1.0);
                (
                    format!("{}  ·  {} %", name, (v * 100.0).round() as i32),
                    name.clone(),
                    (v - 1.0).abs() > 0.001,
                )
            })
            .collect();
        self.build_popup(PopupKind::AudioApps, anchor, options);
    }

    // ------------------------------------------------------------------
    // Hotkey
    // ------------------------------------------------------------------

    fn unregister_all(&mut self) {
        for (id, _) in self.hotkeys.drain(..) {
            unsafe {
                let _ = UnregisterHotKey(self.hwnd, id);
            }
        }
    }

    fn register_startup(&mut self) {
        let desired = desired_hotkeys(&self.config);
        for (id, hk) in desired {
            match unsafe {
                RegisterHotKey(
                    self.hwnd,
                    id,
                    HOT_KEY_MODIFIERS(hk.modifiers | MOD_NOREPEAT.0),
                    hk.vk,
                )
            } {
                Ok(()) => {
                    self.hotkeys.push((id, hk));
                    log::info(&format!("Globaler Hotkey {} registriert.", hk.display()));
                }
                Err(e) => {
                    let msg = format!(
                        "Hotkey {} konnte nicht registriert werden (schon belegt?): {e}",
                        hk.display()
                    );
                    log::warn(&msg);
                    self.notice = Some(match self.notice.take() {
                        Some(prev) => format!("{prev} {msg}"),
                        None => msg,
                    });
                }
            }
        }
    }

    /// Meldet alle alten Hotkeys ab und registriert den neuen Satz. Bei einem
    /// Konflikt wird der alte Satz wiederhergestellt.
    fn register_set(&mut self, new_set: &[(i32, Hotkey)]) -> Result<()> {
        let old = std::mem::take(&mut self.hotkeys);
        for (id, _) in &old {
            unsafe {
                let _ = UnregisterHotKey(self.hwnd, *id);
            }
        }
        let mut registered: Vec<(i32, Hotkey)> = Vec::new();
        let mut failure: Option<(Hotkey, windows::core::Error)> = None;
        for (id, hk) in new_set {
            match unsafe {
                RegisterHotKey(
                    self.hwnd,
                    *id,
                    HOT_KEY_MODIFIERS(hk.modifiers | MOD_NOREPEAT.0),
                    hk.vk,
                )
            } {
                Ok(()) => registered.push((*id, *hk)),
                Err(e) => {
                    failure = Some((*hk, e));
                    break;
                }
            }
        }
        if let Some((hk, e)) = failure {
            for (id, _) in registered {
                unsafe {
                    let _ = UnregisterHotKey(self.hwnd, id);
                }
            }
            for (id, hk_old) in old {
                if unsafe {
                    RegisterHotKey(
                        self.hwnd,
                        id,
                        HOT_KEY_MODIFIERS(hk_old.modifiers | MOD_NOREPEAT.0),
                        hk_old.vk,
                    )
                }
                .is_ok()
                {
                    self.hotkeys.push((id, hk_old));
                }
            }
            return Err(anyhow!(
                "Hotkey {} konnte nicht registriert werden (schon belegt?): {e}",
                hk.display()
            ));
        }
        self.hotkeys = registered;
        Ok(())
    }

    fn start_hotkey_capture(&mut self, target: HotkeyTarget) {
        if self.hotkey_target.is_some() {
            return;
        }
        self.unregister_all();
        self.hotkey_target = Some(target);
        self.notice = None;
        self.invalidate();
    }

    fn cancel_hotkey_capture(&mut self) {
        if self.hotkey_target.take().is_none() {
            return;
        }
        let old = desired_hotkeys(&self.config);
        if let Err(e) = self.register_set(&old) {
            self.set_notice(format!("{e}"));
        }
        self.invalidate();
    }

    fn commit_hotkey(&mut self, combo: Hotkey) {
        let Some(target) = self.hotkey_target else {
            return;
        };
        let display = combo.display();
        let mut cfg = self.config.clone();
        match target {
            HotkeyTarget::Main => cfg.hotkey = display.clone(),
            HotkeyTarget::Extra(i) => {
                if let Some(e) = cfg.extra_hotkeys.get_mut(i) {
                    e.key = display.clone();
                } else {
                    self.cancel_hotkey_capture();
                    return;
                }
            }
            HotkeyTarget::Screenshot => cfg.screenshot_hotkey = display.clone(),
            HotkeyTarget::Long => cfg.long_hotkey = display.clone(),
            HotkeyTarget::Bookmark => cfg.bookmark_hotkey = display.clone(),
            HotkeyTarget::GameToggle => cfg.game_toggle_hotkey = display.clone(),
        }
        cfg.sanitize();
        let desired = desired_hotkeys(&cfg);
        if desired.iter().filter(|(_, h)| *h == combo).count() > 1 {
            self.cancel_hotkey_capture();
            self.set_notice(format!("Hotkey {} ist schon belegt.", display));
            return;
        }
        match self.register_set(&desired) {
            Ok(()) => {
                self.hotkey_target = None;
                let old_dir = self.config.resolved_save_dir();
                self.config = cfg;
                self.save_config();
                self.sync_engine_config();
                if self.config.resolved_save_dir() != old_dir {
                    self.popup = None;
                    self.reload_gallery();
                }
                self.notice = None;
                self.update_tray_tip();
                log::info(&format!(
                    "Hotkey {} für {} registriert.",
                    display,
                    target.label()
                ));
                self.invalidate();
            }
            Err(e) => {
                self.hotkey_target = None;
                self.set_notice(format!("{e}"));
            }
        }
    }

    fn on_keydown(&mut self, vk: u32) {
        if self.hotkey_target.is_none() {
            if self.view == View::Player {
                match vk {
                    0x1B => self.close_player(), // Esc: zurueck zur Galerie
                    0x20 => {
                        // Leertaste: Play/Pause
                        if let Some(p) = &self.player {
                            p.toggle();
                        }
                        self.invalidate();
                    }
                    _ => {}
                }
            }
            return;
        }
        if vk == VK_ESCAPE.0 as u32 {
            self.cancel_hotkey_capture();
            return;
        }
        if is_modifier_vk(vk) {
            return;
        }
        let mut modifiers = 0u32;
        if key_down(VK_CONTROL.0) {
            modifiers |= HK_MOD_CONTROL;
        }
        if key_down(VK_MENU.0) {
            modifiers |= HK_MOD_ALT;
        }
        if key_down(VK_SHIFT.0) {
            modifiers |= HK_MOD_SHIFT;
        }
        if key_down(VK_LWIN.0) {
            modifiers |= HK_MOD_WIN;
        }
        let Some(combo) = hotkey_from_parts(modifiers, vk) else {
            self.cancel_hotkey_capture();
            self.set_notice(format!(
                "Taste {} wird nicht unterstützt (F1–F12 oder Buchstabe/Ziffer mit Ctrl/Alt/Shift).",
                key_name(vk)
            ));
            return;
        };
        self.commit_hotkey(combo);
    }

    // ------------------------------------------------------------------
    // Maus / Regler / Galerie
    // ------------------------------------------------------------------

    fn slider_rect(&self, kind: SliderKind) -> Rect {
        let l = compute(self);
        match kind {
            SliderKind::Clip => l.main.clip_slider,
            SliderKind::SystemVolume => l.main.sys_slider,
            SliderKind::MicrophoneVolume => l.main.mic_slider,
            SliderKind::Bitrate => l.adv.bitrate_slider,
            SliderKind::AudioBitrate => l.adv.audio_slider,
            SliderKind::Buffer => l.adv.buffer_slider,
        }
    }

    fn drag_slider_to(&mut self, kind: SliderKind, mx: f32) {
        let rect = self.slider_rect(kind);
        let frac = slider_fraction(rect, self.scale, mx);
        let live = kind.live();
        match kind {
            SliderKind::Clip => {
                let v = (crate::config::MIN_CLIP_SECONDS as f32
                    + frac
                        * (crate::config::MAX_CLIP_SECONDS - crate::config::MIN_CLIP_SECONDS) as f32)
                    .round() as u32;
                self.apply_local(live, |c| c.clip_seconds = v);
            }
            SliderKind::SystemVolume => {
                let v = ((frac * 2.0 * 20.0).round() / 20.0).clamp(0.0, 2.0);
                self.apply_local(live, |c| c.system_volume = v);
            }
            SliderKind::MicrophoneVolume => {
                let v = ((frac * 2.0 * 20.0).round() / 20.0).clamp(0.0, 2.0);
                self.apply_local(live, |c| c.microphone_volume = v);
            }
            SliderKind::Bitrate => {
                let v = (1.0 + frac * 39.0).round().clamp(1.0, 40.0) as u32;
                self.apply_local(false, |c| c.bitrate_mbps = Some(v));
            }
            SliderKind::AudioBitrate => {
                let v = (MIN_AUDIO_BITRATE_KBPS as f32
                    + frac * (MAX_AUDIO_BITRATE_KBPS - MIN_AUDIO_BITRATE_KBPS) as f32)
                    .round() as u32;
                self.apply_local(false, |c| c.audio_bitrate_kbps = v);
            }
            SliderKind::Buffer => {
                let raw = MIN_BUFFER_MB as f32 + frac * (MAX_BUFFER_MB - MIN_BUFFER_MB) as f32;
                let v = (((raw / 16.0).round() * 16.0) as u32).clamp(MIN_BUFFER_MB, MAX_BUFFER_MB);
                self.apply_local(false, |c| c.buffer_mb = v);
            }
        }
    }

    fn handle_gallery_click(&mut self, l: &Layout, x: f32, y: f32, _dbl: bool) {
        let m = &l.main;
        if !m.gallery_area.contains(x, y) {
            return;
        }
        let Some(row) = m
            .rows
            .iter()
            .find(|r| r.rect.contains(x, y) && r.rect.bottom() > m.gallery_area.y && r.rect.y < m.gallery_area.bottom())
        else {
            return;
        };
        let Some(clip) = self.clips.get(row.index).cloned() else {
            return;
        };

        // Stern: Favorit umschalten, Player bleibt zu.
        if row.star.contains(x, y) {
            let fav = self.favorites.toggle(&clip.file_name);
            if let Err(e) = self.favorites.save() {
                self.set_notice(format!("Favoriten konnten nicht gespeichert werden: {e}"));
            } else {
                log::info(&format!(
                    "Favorit {}: {}",
                    if fav { "+" } else { "-" },
                    clip.file_name
                ));
            }
            self.invalidate();
            return;
        }

        if let Some((pending, _)) = &self.pending_delete {
            if pending == &clip.path {
                if row.confirm_yes.contains(x, y) {
                    self.pending_delete = None;
                    match fs::remove_file(&clip.path) {
                        Ok(()) => {
                            log::info(&format!("geloescht: {}", clip.path.display()));
                            self.notice = None;
                            self.reload_gallery();
                        }
                        Err(e) => self.set_notice(format!("Löschen fehlgeschlagen: {e}")),
                    }
                    self.invalidate();
                    return;
                }
                if row.confirm_no.contains(x, y) {
                    self.pending_delete = None;
                    self.invalidate();
                    return;
                }
                if row.play.contains(x, y) || row.explorer.contains(x, y) || row.delete.contains(x, y) {
                    self.pending_delete = None;
                } else {
                    return;
                }
            }
        }

        if row.explorer.contains(x, y) {
            self.reveal_in_explorer(&clip.path);
            return;
        }
        if row.delete.contains(x, y) {
            self.pending_delete = Some((clip.path.clone(), Instant::now()));
            self.invalidate();
            return;
        }
        // Bilder oeffnen den Standard-Viewer, Videos die grosse Abspielansicht.
        if clip.kind == MediaKind::Photo {
            self.shell_open(&clip.path);
            return;
        }
        self.open_player(&clip.path);
    }

    // ------------------------------------------------------------------
    // Abspielansicht
    // ------------------------------------------------------------------

    fn open_player(&mut self, path: &Path) {
        self.settings_open = false;
        self.popup = None;
        // Immer nur ein Decoder: eine offene Ansicht wird zuerst freigegeben.
        self.player = None;
        self.player_frame = None;
        self.player_path = None;
        match Player::open(path, self.hwnd, self.player_muted) {
            Ok(player) => {
                log::info(&format!("Abspielansicht geöffnet: {}", path.display()));
                self.player_frame = player.take_frame();
                self.player = Some(player);
                self.player_path = Some(path.to_path_buf());
                self.view = View::Player;
                self.invalidate();
            }
            Err(e) => {
                self.set_notice(format!("Abspielen nicht möglich: {e:#}"));
            }
        }
    }

    fn close_player(&mut self) {
        if self.player.take().is_some() {
            log::info("Abspielansicht geschlossen; Decoder und Ton freigegeben.");
        }
        self.player_frame = None;
        self.player_path = None;
        if self.view == View::Player {
            self.view = View::Main;
        }
        self.invalidate();
    }

    pub(crate) fn current_player_path(&self) -> &Option<PathBuf> {
        &self.player_path
    }

    fn player_seek_to(&mut self, x: f32) {
        let l = compute(self);
        let frac = slider_fraction(l.player.timeline, self.scale, x);
        if let Some(p) = &self.player {
            p.seek(frac);
        }
        self.invalidate();
    }

    fn player_toggle_mute(&mut self) {
        self.player_muted = !self.player_muted;
        if let Some(p) = &self.player {
            p.set_muted(self.player_muted);
        }
        self.invalidate();
    }

    fn player_toggle(&mut self) {
        if let Some(p) = &self.player {
            if p.snapshot().playing {
                p.pause();
            } else {
                p.play();
            }
        }
        self.invalidate();
    }

    // ------------------------------------------------------------------
    // Settings-Menue
    // ------------------------------------------------------------------

    fn toggle_settings(&mut self) {
        self.settings_open = !self.settings_open;
        self.popup = None;
        self.invalidate();
    }

    fn run_menu_action(&mut self, action: MenuAction, l: &Layout) {
        let anchor = l.main.gear;
        match action {
            MenuAction::Microphone => self.open_mic_popup(anchor),
            MenuAction::Monitor => self.open_monitor_popup(anchor),
            MenuAction::SaveDir => {
                if let Some(path) = self.choose_folder() {
                    let text = path.to_string_lossy().into_owned();
                    self.apply_full(|c| c.save_dir = text);
                }
            }
            MenuAction::Toast => {
                let cfg = &self.config;
                let off = !cfg.toast;
                let pos = cfg.toast_position.as_str();
                let options = vec![
                    ("Aus".to_string(), "off".to_string(), off),
                    ("Rechts oben".to_string(), "top_right".to_string(), !off && pos == "top_right"),
                    ("Links oben".to_string(), "top_left".to_string(), !off && pos == "top_left"),
                    ("Links unten".to_string(), "bottom_left".to_string(), !off && pos == "bottom_left"),
                    ("Rechts unten".to_string(), "bottom_right".to_string(), !off && pos == "bottom_right"),
                ];
                self.build_popup(PopupKind::Toast, anchor, options);
            }
            MenuAction::Hotkeys => self.open_hotkeys_popup(anchor),
            MenuAction::ClipLengths => self.open_clip_lengths_popup(anchor),
            MenuAction::GameMode => self.open_game_mode_popup(anchor),
            MenuAction::AudioApps => self.open_audio_apps_popup(anchor),
            MenuAction::Sort => self.open_sort_popup(anchor),
            MenuAction::Quality => {
                let q = self.config.quality.as_str();
                let options = vec![
                    ("Niedrig".to_string(), "low".to_string(), q == "low"),
                    ("Mittel".to_string(), "medium".to_string(), q == "medium"),
                    ("Hoch".to_string(), "high".to_string(), q == "high"),
                    ("Ultra".to_string(), "ultra".to_string(), q == "ultra"),
                ];
                self.build_popup(PopupKind::Quality, anchor, options);
            }
            MenuAction::Advanced => {
                self.view = View::Advanced;
                if self.hotkey_target.is_some() {
                    self.cancel_hotkey_capture();
                }
                self.pending_delete = None;
                self.invalidate();
            }
        }
    }

    fn on_mouse_down(&mut self, x: f32, y: f32, shift: bool) {
        self.mouse = (x, y);
        if self.popup.is_some() {
            self.handle_popup_click(x, y);
            return;
        }
        let l = compute(self);

        // Abspielansicht: eigene Bedienung, kein Rest der Hauptansicht.
        if self.view == View::Player {
            let p = &l.player;
            if p.back.contains(x, y) {
                self.close_player();
            } else if p.play.contains(x, y) {
                self.player_toggle();
            } else if p.timeline.contains(x, y) {
                self.player_seek_to(x);
            } else if p.mute.contains(x, y) {
                self.player_toggle_mute();
            }
            return;
        }

        // Settings-Menue
        if self.settings_open {
            if let Some(menu) = &l.menu {
                if let Some(item) = menu.items.iter().find(|it| it.rect.contains(x, y)) {
                    let action = item.action;
                    self.settings_open = false;
                    self.run_menu_action(action, &l);
                    self.invalidate();
                    return;
                }
                if menu.panel.contains(x, y) {
                    return;
                }
            }
            self.settings_open = false;
            if l.main.gear.contains(x, y) {
                self.invalidate();
                return;
            }
            self.invalidate();
            return;
        }
        if self.view == View::Main && l.main.gear.contains(x, y) {
            self.toggle_settings();
            return;
        }

        // Shift+Klick auf das Logo oeffnet/schliesst den erweiterten Modus.
        if shift && self.view == View::Main && l.main.logo.contains(x, y) {
            self.view = View::Advanced;
            if self.hotkey_target.is_some() {
                self.cancel_hotkey_capture();
            }
            self.invalidate();
            return;
        }

        if self.hotkey_target.is_some() {
            let hotkey_rect = if self.view == View::Advanced {
                Some(l.adv.hotkey)
            } else {
                None
            };
            if !hotkey_rect.is_some_and(|r| r.contains(x, y)) {
                self.cancel_hotkey_capture();
            }
            return;
        }

        // Fusszeile
        if l.version.contains(x, y) {
            self.view = match self.view {
                View::Main => View::Advanced,
                View::Advanced => View::Main,
                View::Player => View::Main,
            };
            self.pending_delete = None;
            self.invalidate();
            return;
        }
        if l.quit.contains(x, y) {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
            return;
        }

        match self.view {
            View::Main => self.mouse_down_main(&l, x, y),
            View::Advanced => self.mouse_down_advanced(&l, x, y),
            View::Player => {}
        }
    }

    fn mouse_down_main(&mut self, l: &Layout, x: f32, y: f32) {
        let m = &l.main;
        if m.clip_button.contains(x, y) {
            self.request_save();
            return;
        }
        if m.clip_slider.contains(x, y) {
            self.begin_drag(SliderKind::Clip, x);
            return;
        }
        if m.change_dir.contains(x, y) {
            if let Some(path) = self.choose_folder() {
                let text = path.to_string_lossy().into_owned();
                self.apply_full(|c| c.save_dir = text);
            }
            return;
        }
        if m.open_folder.contains(x, y) {
            self.open_folder();
            return;
        }
        if m.sys_slider.contains(x, y) {
            self.begin_drag(SliderKind::SystemVolume, x);
            return;
        }
        if m.mic_dropdown.contains(x, y) {
            self.open_mic_popup(m.mic_dropdown);
            return;
        }
        if m.mic_slider.contains(x, y) {
            if self.microphone_is_off() {
                return;
            }
            self.begin_drag(SliderKind::MicrophoneVolume, x);
            return;
        }
        if m.auto_button.contains(x, y) {
            self.run_auto_setup();
            return;
        }
        // Galerie (auch Doppelklick wird hierueber geregelt; dbl kommt separat)
        self.handle_gallery_click(l, x, y, false);
    }

    fn mouse_down_advanced(&mut self, l: &Layout, x: f32, y: f32) {
        let a = &l.adv;
        if a.back.contains(x, y) {
            self.view = View::Main;
            self.pending_delete = None;
            self.invalidate();
            return;
        }
        for seg in &a.resolution {
            if seg.rect.contains(x, y) {
                self.apply_full(|c| c.resolution = seg.value.to_string());
                return;
            }
        }
        for seg in &a.fps {
            if seg.rect.contains(x, y) {
                if let Ok(v) = seg.value.parse::<u32>() {
                    self.apply_full(|c| c.fps = v);
                }
                return;
            }
        }
        for seg in &a.bitrate_mode {
            if seg.rect.contains(x, y) {
                if seg.value == "auto" {
                    self.apply_full(|c| c.bitrate_mbps = None);
                } else if self.config.bitrate_mbps.is_none() {
                    let (mw, mh) = self.selected_monitor_size();
                    let target = self.config.target_dimensions(mw, mh);
                    let auto = self.config.bitrate_bps(target.width, target.height);
                    let mbps = ((auto as f64 / 1_000_000.0).round() as u32).clamp(1, 40);
                    self.apply_full(|c| c.bitrate_mbps = Some(mbps));
                }
                return;
            }
        }
        if a.bitrate_slider.contains(x, y) {
            self.begin_drag(SliderKind::Bitrate, x);
            return;
        }
        for seg in &a.quality {
            if seg.rect.contains(x, y) {
                self.apply_full(|c| c.quality = seg.value.to_string());
                return;
            }
        }
        for seg in &a.encoder {
            if seg.rect.contains(x, y) {
                self.apply_full(|c| c.encoder = seg.value.to_string());
                return;
            }
        }
        if a.hotkey.contains(x, y) {
            self.start_hotkey_capture(HotkeyTarget::Main);
            return;
        }
        if a.monitor.contains(x, y) {
            self.open_monitor_popup(a.monitor);
            return;
        }
        if a.audio_slider.contains(x, y) {
            self.begin_drag(SliderKind::AudioBitrate, x);
            return;
        }
        if a.buffer_slider.contains(x, y) {
            self.begin_drag(SliderKind::Buffer, x);
            return;
        }
        for seg in &a.toast_mode {
            if seg.rect.contains(x, y) {
                let on = seg.value == "on";
                self.apply_full(|c| c.toast = on);
                if !on {
                    if let Some(t) = self.toast.as_mut() {
                        t.hide();
                    }
                }
                return;
            }
        }
        for seg in &a.cursor_mode {
            if seg.rect.contains(x, y) {
                let on = seg.value == "on";
                self.apply_full(|c| c.capture_cursor = on);
                return;
            }
        }
        for seg in &a.autostart_mode {
            if seg.rect.contains(x, y) {
                let on = seg.value == "on";
                if on == self.autostart {
                    return;
                }
                match autostart::set_enabled(on) {
                    Ok(()) => {
                        self.autostart = autostart::is_enabled();
                        self.notice = None;
                        self.invalidate();
                    }
                    Err(e) => {
                        self.autostart = autostart::is_enabled();
                        self.set_notice(format!("Autostart konnte nicht geändert werden: {e}"));
                    }
                }
                return;
            }
        }
    }

    fn on_mouse_move(&mut self, x: f32, y: f32) {
        self.mouse = (x, y);
        if let Some(kind) = self.drag {
            self.drag_slider_to(kind, x);
        }
        self.invalidate();
    }

    fn on_mouse_up(&mut self) {
        if self.drag.is_some() {
            self.finish_drag();
        }
    }

    fn on_double_click(&mut self, x: f32, y: f32) {
        self.mouse = (x, y);
        if self.view == View::Main && self.popup.is_none() && !self.settings_open {
            let l = compute(self);
            self.handle_gallery_click(&l, x, y, true);
        }
    }

    fn on_mouse_wheel(&mut self, delta: i16) {
        if self.view != View::Main || self.popup.is_some() || self.settings_open {
            return;
        }
        let l = compute(self);
        if !l.main.gallery_area.contains(self.mouse.0, self.mouse.1) {
            return;
        }
        let step = 56.0 * self.scale;
        self.gallery_scroll =
            (self.gallery_scroll - (delta as f32 / 120.0) * step).clamp(0.0, l.main.max_scroll);
        self.invalidate();
    }

    // ------------------------------------------------------------------
    // Tray / Timer / Zeichnen
    // ------------------------------------------------------------------

    fn handle_tray_command(&mut self, cmd: u32) {
        match cmd {
            CMD_SAVE => self.request_save(),
            CMD_OPEN_FOLDER => self.open_folder(),
            CMD_OPEN_CONFIG => self.open_config(),
            CMD_SHOW => self.show_window(),
            CMD_EXIT => unsafe {
                let _ = DestroyWindow(self.hwnd);
            },
            _ => {}
        }
    }

    fn tick(&mut self) {
        let st = match self.status.lock() {
            Ok(s) => s.clone(),
            Err(_) => return,
        };
        let long_changed = st.long_recording != self.last_status.long_recording;
        let mut changed = st.state != self.last_status.state
            || st.encoder != self.last_status.encoder
            || st.message != self.last_status.message
            || st.error != self.last_status.error
            || st.last_clip != self.last_status.last_clip
            || long_changed;
        if st.clip_count > self.last_clip_count {
            self.last_clip_count = st.clip_count;
            changed = true;
            self.notice = None;
            self.reload_gallery();
            if self.config.toast {
                if let Some(t) = self.toast.as_mut() {
                    t.show("Clip gespeichert", &self.config.toast_position);
                }
            }
        }
        self.last_status = st;

        if let Some((_, t)) = &self.pending_delete {
            if t.elapsed() > Duration::from_secs(4) {
                self.pending_delete = None;
                changed = true;
            }
        }

        self.tick = self.tick.wrapping_add(1);
        if self.tick % 5 == 0 {
            let th = Theme::detect();
            if th != self.theme {
                self.theme = th;
                th.apply_titlebar(self.hwnd);
                changed = true;
            }
        }
        if self.tick % 7 == 0 || long_changed {
            self.update_tray_tip();
        }
        if self.view == View::Player && self.player.is_some() {
            // Zeitanzeige/Play-Zustand aktualisieren (bestehender UI-Timer).
            changed = true;
        }
        if changed {
            self.invalidate();
        }
    }

    fn paint(&mut self) {
        let Some(mut renderer) = self.renderer.take() else {
            return;
        };
        let res = renderer.paint(self.hwnd, self);
        self.renderer = Some(renderer);
        if let Err(e) = res {
            log::warn(&format!("Zeichnen fehlgeschlagen: {e:#}"));
        }
    }

    fn resize_renderer(&mut self) {
        self.read_client_size();
        if let Some(mut renderer) = self.renderer.take() {
            renderer.resize(self.hwnd);
            self.renderer = Some(renderer);
        }
        let l = compute(self);
        self.gallery_scroll = self.gallery_scroll.clamp(0.0, l.main.max_scroll);
        self.popup = None;
        self.invalidate();
    }

    fn cleanup(&mut self) {
        self.unregister_all();
        self.popup = None;
        if let Some(tray) = self.tray.as_mut() {
            tray.remove();
        }
        // Decoder der Abspielansicht und Toast zuerst schliessen, dann die Engine beenden.
        self.player.take();
        self.player_frame = None;
        self.player_path = None;
        self.toast.take();
        if let Some(engine) = self.engine.take() {
            log::info("Beenden angefordert; warte auf Aufnahme-Threads ...");
            engine.shutdown();
        }
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_ID);
            if !self.icon.is_invalid() {
                let _ = DestroyIcon(self.icon);
                self.icon = HICON::default();
            }
        }
    }
}

// ----------------------------------------------------------------------
// Fensterklasse und Nachrichtenschleife
// ----------------------------------------------------------------------

fn register_window_class(hinstance: HINSTANCE, icon: HICON) -> Result<()> {
    unsafe {
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: icon,
            hCursor: cursor,
            hbrBackground: Default::default(),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: WINDOW_CLASS_NAME,
            hIconSm: icon,
        };
        let atom = RegisterClassExW(&wc);
        if atom == 0 {
            return Err(anyhow!("Fensterklasse konnte nicht registriert werden"));
        }
    }
    Ok(())
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = lparam.0 as *const CREATESTRUCTW;
        if !cs.is_null() {
            let app_ptr = (*cs).lpCreateParams as *mut App;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if app_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let app = &mut *app_ptr;

    if app.taskbar_created_msg != 0 && msg == app.taskbar_created_msg {
        if let Some(tray) = app.tray.as_mut() {
            let tip = format!(
                "saintclip – {} speichert die letzten {} s",
                app.config.hotkey, app.config.clip_seconds
            );
            if let Err(e) = tray.add(&tip) {
                log::warn(&format!("Tray-Icon konnte nicht gesetzt werden: {e:#}"));
            }
        }
        return LRESULT(0);
    }

    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            app.paint();
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            app.resize_renderer();
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if new_dpi > 0 {
                app.scale = (new_dpi as f32 / 96.0).max(1.0);
            }
            let suggested = lparam.0 as *const RECT;
            if !suggested.is_null() {
                let r = *suggested;
                let _ = SetWindowPos(
                    hwnd,
                    HWND::default(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            app.resize_renderer();
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_ID {
                app.tick();
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            app.handle_hotkey(wparam.0 as i32);
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            app.on_keydown(wparam.0 as u32);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            app.on_mouse_move(x, y);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let shift = key_down(VK_SHIFT.0);
            app.on_mouse_down(x, y, shift);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            app.on_mouse_up();
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            app.on_double_click(x, y);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            app.on_mouse_wheel(delta);
            LRESULT(0)
        }
        WM_SHOW_FROM_SECOND => {
            app.show_window();
            LRESULT(0)
        }
        WM_PLAYER_FRAME => {
            if let Some(p) = &app.player {
                if let Some(frame) = p.take_frame() {
                    app.player_frame = Some(frame);
                }
            }
            app.invalidate();
            LRESULT(0)
        }
        WM_TRAYICON => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            match ev {
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    let hotkey = app.config.hotkey.clone();
                    if let Some(cmd) = app.tray.as_ref().and_then(|t| t.show_menu(&hotkey)) {
                        app.handle_tray_command(cmd);
                    }
                }
                WM_LBUTTONDBLCLK => app.show_window(),
                _ => {}
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            let th = Theme::detect();
            if th != app.theme {
                app.theme = th;
                th.apply_titlebar(hwnd);
                app.invalidate();
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if app.drag.is_some() {
                app.drag = None;
                app.save_config();
                app.sync_engine_config();
                app.update_tray_tip();
                app.invalidate();
            }
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            if app.hotkey_target.is_some() {
                app.cancel_hotkey_capture();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // Nicht beenden: nur in den Tray ausblenden.
            if app.hotkey_target.is_some() {
                app.cancel_hotkey_capture();
            }
            app.popup = None;
            app.settings_open = false;
            if app.player.take().is_some() {
                app.player_frame = None;
                app.player_path = None;
                app.view = View::Main;
                log::info("Fenster in den Tray; Abspielansicht geschlossen, Decoder freigegeben.");
            }
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_DESTROY => {
            app.cleanup();
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Startet Engine und UI und laeuft bis zum Beenden. `tray_only` (Autostart
/// mit `--tray`) laesst das Fenster verborgen; Tray und Hotkey sind aktiv.
pub fn run_ui(config: Config, startup_warning: Option<String>, tray_only: bool) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let (engine, status) = start_engine(config.clone());
    let taskbar_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    let hinstance: HINSTANCE = unsafe { GetModuleHandleW(None)?.into() };
    let window_icon = create_app_icon(32)?;
    register_window_class(hinstance, window_icon)?;

    let renderer = Renderer::new().context("Direct2D/DirectWrite konnte nicht initialisiert werden")?;
    let theme = Theme::detect();
    let monitors = capture::enumerate_monitors();
    let mic_devices = list_microphones();
    let mut clips = gallery::list_clips(&config.resolved_save_dir());
    gallery::sort_clips(&mut clips, SortOrder::Newest);

    let mut app = Box::new(App {
        hwnd: HWND::default(),
        engine: Some(engine),
        status,
        tray: None,
        toast: None,
        config: config.clone(),
        theme,
        renderer: Some(renderer),
        scale: 1.0,
        client_w: LOGICAL_WIDTH,
        client_h: LOGICAL_HEIGHT,
        view: View::Main,
        clips,
        monitors,
        mic_devices,
        gallery_scroll: 0.0,
        last_clip_count: 0,
        last_status: Status::default(),
        mouse: (-1000.0, -1000.0),
        drag: None,
        popup: None,
        pending_delete: None,
        auto_summary: None,
        notice: startup_warning.clone(),
        hotkeys: Vec::new(),
        hotkey_target: None,
        favorites: Favorites::load(),
        sort_order: SortOrder::Newest,
        autostart: autostart::is_enabled(),
        settings_open: false,
        player: None,
        player_path: None,
        player_frame: None,
        player_muted: false,
        taskbar_created_msg: taskbar_msg,
        icon: window_icon,
        tick: 0,
        last_tip: String::new(),
    });

    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            WINDOW_CLASS_NAME,
            WINDOW_TITLE,
            style,
            0,
            0,
            200,
            200,
            None,
            None,
            hinstance,
            Some(&*app as *const App as *const c_void),
        )
    }
    .context("Hauptfenster konnte nicht erstellt werden")?;
    app.hwnd = hwnd;

    // Groesse: 560 x 650 logische Pixel, skaliert mit der Fenster-DPI und an
    // den Arbeitsbereich angepasst (kleine Bildschirme skalieren die Hoehe herunter).
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    app.scale = (dpi as f32 / 96.0).max(1.0);
    let mut work = RECT {
        left: 0,
        top: 0,
        right: unsafe { GetSystemMetrics(SM_CXSCREEN) },
        bottom: unsafe { GetSystemMetrics(SM_CYSCREEN) },
    };
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut RECT as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    let work_w = (work.right - work.left).max(320);
    let work_h = (work.bottom - work.top).max(320);
    let desired_client_w = (LOGICAL_WIDTH * app.scale).round() as i32;
    let desired_client_h = (LOGICAL_HEIGHT * app.scale).round() as i32;
    let mut outer = RECT {
        left: 0,
        top: 0,
        right: desired_client_w,
        bottom: desired_client_h,
    };
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut outer, style, false, WINDOW_EX_STYLE(0), dpi);
    }
    let mut outer_w = outer.right - outer.left;
    let mut outer_h = outer.bottom - outer.top;
    if outer_w > work_w {
        let extra_w = outer_w - desired_client_w;
        outer_w = work_w;
        let _ = extra_w;
    }
    if outer_h > work_h {
        outer_h = work_h;
    }
    let x = work.left + (work_w - outer_w) / 2;
    let y = work.top + (work_h - outer_h) / 2;
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND::default(),
            x,
            y,
            outer_w,
            outer_h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    app.read_client_size();
    theme.apply_titlebar(hwnd);
    if let Some(mut renderer) = app.renderer.take() {
        renderer.resize(hwnd);
        app.renderer = Some(renderer);
    }

    // Tray
    match Tray::new(hwnd) {
        Ok(mut tray) => {
            let tip = format!(
                "saintclip – {} speichert die letzten {} s",
                config.hotkey, config.clip_seconds
            );
            if let Err(e) = tray.add(&tip) {
                log::warn(&format!("Tray-Icon konnte nicht gesetzt werden: {e:#}"));
            }
            app.tray = Some(tray);
            app.last_tip = tip;
        }
        Err(e) => log::warn(&format!("Tray-Icon konnte nicht erzeugt werden: {e:#}")),
    }

    // Toast (versteckt, bis ein Clip gespeichert wurde)
    match Toast::new() {
        Ok(t) => app.toast = Some(t),
        Err(e) => log::warn(&format!("Toast konnte nicht erstellt werden: {e:#}")),
    }

    // Hotkeys (Clip, Extra, Screenshot, Lange Aufnahme, Bookmark, Spiel an/aus)
    app.register_startup();

    unsafe {
        if tray_only {
            log::info("Autostart im Tray: Fenster bleibt verborgen, Tray-Icon und Hotkey sind aktiv.");
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = UpdateWindow(hwnd);
        }
        let _ = SetTimer(hwnd, TIMER_ID, 200, None);
    }
    app.tick();

    // Nachrichten-Schleife.
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    drop(app);
    log::info("saintclip beendet.");
    Ok(())
}
