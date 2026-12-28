//! Own drawn user interface (Direct2D/DirectWrite, monochrome):
//! Medal-like structure with sidebar, recorder panel, gallery, player and a
//! full settings page.

mod draw;
mod layout;

use crate::audio::{list_audio_apps, list_microphones};
use crate::autostart;
use crate::autotune;
use crate::capture::{self, MonitorInfo};
use crate::discord;
use crate::editor;
use crate::voice;
use crate::webcam;
use crate::input;
use crate::config::{
    hotkey_from_parts, parse_hotkey_combo, Config, ExtraHotkey, GameSetting, Hotkey,
    HK_MOD_ALT, HK_MOD_CONTROL, HK_MOD_SHIFT, HK_MOD_WIN, MAX_AUDIO_BITRATE_KBPS,
    MAX_BITRATE_KBPS, MAX_BUFFER_MB, MIN_AUDIO_BITRATE_KBPS, MIN_BITRATE_KBPS,
    MIN_BUFFER_MB,
};
use crate::engine::{start_engine, EngineHandle, SharedStatus, Status};
use crate::favorites::Favorites;
use crate::gallery::{self, ClipEntry, MediaKind, SortOrder};
use crate::library::{self, Library};
use crate::log;
use crate::player::{Player, PlayerFrame, WM_PLAYER_FRAME};
use crate::storage;
use crate::theme::Theme;
use crate::thumbs;
use crate::toast::Toast;
use crate::update;
use crate::tray::{
    create_app_icon, Tray, CMD_EXIT, CMD_OPEN_CONFIG, CMD_OPEN_FOLDER, CMD_SAVE, CMD_SHOW, WM_TRAYICON,
};
use anyhow::{anyhow, Context, Result};
use draw::Renderer;
use layout::{compute, slider_fraction, Layout, Rect};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::fs;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, UpdateWindow,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, RegisterHotKey, ReleaseCapture, SetCapture, TrackMouseEvent, UnregisterHotKey,
    HOT_KEY_MODIFIERS, MOD_NOREPEAT, TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL, VK_ESCAPE, VK_LWIN,
    VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::Shell::{
    Common::COMDLG_FILTERSPEC, DragAcceptFiles, DragFinish, DragQueryFileW, FileOpenDialog,
    FileSaveDialog, HDROP, IFileOpenDialog, IFileSaveDialog, IShellItem, ShellExecuteW,
    FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT,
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
/// Short fade for overlays (draw.rs sets and clears this timer).
const ANIM_TIMER_ID: usize = 3;
/// Hover/open/close timer of the player volume bar.
const VOLUME_TIMER_ID: usize = 4;
/// Hover delay before the volume bar opens.
const VOLUME_OPEN_DELAY: Duration = Duration::from_millis(160);
/// Grace period after leaving the icon/bar before it closes.
const VOLUME_HIDE_DELAY: Duration = Duration::from_millis(220);
/// WM_MOUSELEAVE is not exported by the windows crate; value from WinUser.h.
const WM_MOUSELEAVE: u32 = 0x02A3;
/// Message to the running instance: bring the window to the front.
pub const WM_SHOW_FROM_SECOND: u32 = WM_APP + 2;
/// Internal message: process one import file, then post again.
const WM_IMPORT_STEP: u32 = WM_APP + 4;
/// Internal message: an update worker has news (see update_inbox).
const WM_UPDATE_EVENT: u32 = WM_APP + 5;
/// Posted by `saintclip.exe --exit` (called by the installer).
const WM_EXIT_FOR_UPDATE: u32 = WM_APP + 6;
const WINDOW_CLASS_NAME: PCWSTR = w!("SaintclipMainWindow");
const WINDOW_TITLE: PCWSTR = w!("saintclip");
/// Minimum logical client size (the layout stays clean at and above this).
const MIN_CLIENT_W: f32 = 1024.0;
const MIN_CLIENT_H: f32 = 560.0;
/// Initial logical client size.
const INITIAL_W: f32 = 1280.0;
const INITIAL_H: f32 = 800.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Main,
    Settings,
    Player,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Library,
    Favorites,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    CaptureHotkeys,
    RecorderSettings,
    Quality,
    Audio,
    VideoOverlays,
    ScreenRecording,
    CustomGames,
    PcStorage,
    Library,
    VideoEditor,
    SoundAlerts,
    Overlay,
    General,
    Advanced,
    Updates,
    HelpFeedback,
}

pub const SETTINGS_SECTION_COUNT: usize = 16;

impl Section {
    pub fn index(self) -> usize {
        match self {
            Section::CaptureHotkeys => 0,
            Section::RecorderSettings => 1,
            Section::Quality => 2,
            Section::Audio => 3,
            Section::VideoOverlays => 4,
            Section::ScreenRecording => 5,
            Section::CustomGames => 6,
            Section::PcStorage => 7,
            Section::Library => 8,
            Section::VideoEditor => 9,
            Section::SoundAlerts => 10,
            Section::Overlay => 11,
            Section::General => 12,
            Section::Advanced => 13,
            Section::Updates => 14,
            Section::HelpFeedback => 15,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    All,
    Favorites,
    Clips,
    Screenshots,
    Long,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SliderId {
    MainClip,
    ExtraClip(usize),
    Bitrate,
    AudioBitrate,
    Buffer,
    StorageLimit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyTarget {
    Main,
    Extra(usize),
    Screenshot,
    Long,
    Bookmark,
    GameToggle,
    Ptt,
}

impl HotkeyTarget {
    fn label(&self) -> String {
        match self {
            HotkeyTarget::Main => "Clip 1".to_string(),
            HotkeyTarget::Extra(i) => format!("Clip {}", i + 2),
            HotkeyTarget::Screenshot => "Screenshot".to_string(),
            HotkeyTarget::Long => "Long recording".to_string(),
            HotkeyTarget::Bookmark => "Bookmark".to_string(),
            HotkeyTarget::GameToggle => "Recording toggle".to_string(),
            HotkeyTarget::Ptt => "Push to talk".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupKind {
    Microphone,
    Monitor,
    Sort,
    Resolution,
    WebcamDevice,
    AlbumPick,
    SaveDir,
    AudioMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CtxAct {
    Play,
    Folder,
    Rename,
    Delete,
    AddToAlbum,
    RemoveFromAlbum,
    EditTags,
    Edit,
    EditDisabled,
    Disabled,
    CopyPath,
}

enum UpdateMsg {
    CheckDone(Result<Option<update::AvailableUpdate>, String>),
    DownloadDone(Result<(String, PathBuf), String>),
}

/// Returned by `run_ui` when the app exits normally.
pub struct UiExit {
    /// Installer to run after the app has exited (automatic update).
    pub installer: Option<PathBuf>,
    /// Start the app hidden in the tray after the installer.
    pub tray: bool,
}

/// Decoded photo shown in the big in-app view (pixels in memory, no open file).
pub struct PhotoView {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    pub seq: u64,
}

/// Click action of a drawn settings control (filled in by the layout).
#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    SetKey(&'static str, Option<String>),
    SetRow(&'static str, usize),
    Slider(SliderId),
    Hotkey(HotkeyTarget),
    Popup(PopupKind),
    Button(&'static str),
    AddExtraHotkey,
    RemoveExtraHotkey(usize),
    RemoveGame(usize),
    RemoveWatchDir(usize),
    AudioToggle(String),
}

pub struct Popup {
    pub kind: PopupKind,
    pub panel: Rect,
    /// (rect, label, value, selected)
    pub items: Vec<(Rect, String, String, bool)>,
}

pub struct CtxMenu {
    index: usize,
    x: f32,
    y: f32,
    /// Keyboard-focused item (None when opened by mouse).
    focus: Option<usize>,
}

/// Entries of the small share menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareAct {
    Discord,
    WhatsApp,
    Copy,
}

/// Open share menu for one clip file; `anchor` is the share button.
pub struct ShareMenu {
    path: PathBuf,
    anchor: Rect,
}

/// Bulk action of the selection bar above the library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BulkAct {
    SelectAll,
    AddToAlbum,
    Favourite,
    Delete,
    Clear,
}

/// Keyboard focus in the library view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KbFocus {
    Card(PathBuf),
    Bulk(BulkAct),
}

pub struct RenameState {
    path: PathBuf,
    buffer: String,
}

pub struct TagEditState {
    path: PathBuf,
    /// Other parts of a session: tags apply to the whole session.
    extra_paths: Vec<PathBuf>,
    buffer: String,
}

pub struct ConfirmState {
    pub(crate) text: String,
    pub(crate) dir_index: usize,
}

/// Pending delete confirmation. Clips/screenshots are deleted to disk only
/// after the user presses Delete in the dialog; albums only lose assignments.
pub enum DeleteConfirmState {
    Clips { paths: Vec<PathBuf>, count: usize },
    Album { name: String },
}

fn is_saved_notice(msg: &str) -> bool {
    msg.starts_with("Clip saved")
        || msg.starts_with("Long recording saved")
        || msg.starts_with("Screenshot saved")
        || msg
            .strip_prefix("Bookmark ")
            .is_some_and(|rest| rest.chars().next().is_some_and(|c| c.is_ascii_digit()))
}

pub struct EditorState {
    pub(crate) path: PathBuf,
    pub(crate) duration: f64,
    pub(crate) in_pos: f64,
    pub(crate) out_pos: f64,
    pub(crate) options: editor::EditOptions,
    pub(crate) keyframes: Vec<f64>,
    /// 0 = In handle, 1 = Out handle.
    pub(crate) handle: u8,
    /// 1 = dragging In, 2 = dragging Out, 3 = dragging text/sticker.
    pub(crate) dragging: Option<u8>,
    /// Arrow keys move the text/sticker instead of the trim handle.
    pub(crate) focus_text: bool,
    /// Text field receives typed characters.
    pub(crate) text_active: bool,
    pub(crate) saving: bool,
    pub(crate) notice: Option<String>,
}

pub struct AlbumModalState {
    rename_from: Option<String>,
    buffer: String,
    assign_paths: Vec<PathBuf>,
}

pub struct AlbumPickState {
    paths: Vec<PathBuf>,
}

struct ImportItem {
    source: PathBuf,
    game_tag: Option<String>,
}

struct ImportJob {
    queue: VecDeque<ImportItem>,
    total: usize,
    processed: usize,
    imported: usize,
    skipped_duplicates: usize,
    skipped_unsupported: usize,
    failed: usize,
    album: Option<String>,
    current_name: String,
    imported_paths: Vec<PathBuf>,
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
    /// Indices into `clips` that are visible after tab/filter/search.
    shown: Vec<usize>,
    monitors: Vec<MonitorInfo>,
    mic_devices: Vec<String>,
    cameras: Vec<String>,
    audio_apps: Vec<String>,
    audio_drag: Option<String>,
    gallery_scroll: f32,
    settings_scroll: [f32; SETTINGS_SECTION_COUNT],
    settings_nav_scroll: f32,
    settings_search: String,
    settings_search_focus: bool,
    last_clip_count: u32,
    last_event: u32,
    last_status: Status,
    mouse: (f32, f32),
    mouse_down: bool,
    kb_focus: Option<KbFocus>,
    drag: Option<SliderId>,
    popup: Option<Popup>,
    ctx_menu: Option<CtxMenu>,
    share_menu: Option<ShareMenu>,
    rename: Option<RenameState>,
    auto_status: Option<String>,
    sys: autotune::SystemInfo,
    /// Gecachte Media-Foundation-Capability-Abfragen: (encoder, w, h, fps) -> ok.
    /// Wird nur bei Bedarf gefuellt, nie pro Frame neu abgefragt.
    cap_cache: Mutex<HashMap<(String, u32, u32, u32), bool>>,
    notice: Option<String>,
    hotkeys: Vec<(i32, Hotkey)>,
    hotkey_target: Option<HotkeyTarget>,
    favorites: Favorites,
    library: Library,
    active_album: Option<String>,
    tag_filter: Vec<String>,
    selected_clips: HashSet<PathBuf>,
    album_scroll: f32,
    import: Option<ImportJob>,
    thumb_queue: VecDeque<PathBuf>,
    tag_edit: Option<TagEditState>,
    album_modal: Option<AlbumModalState>,
    album_pick: Option<AlbumPickState>,
    confirm_remove: Option<ConfirmState>,
    confirm_delete: Option<DeleteConfirmState>,
    saved_msg_until: u32,
    folder_notice: Option<String>,
    watch_snapshot: Vec<(String, u64, u128)>,
    sort_order: SortOrder,
    filter: Filter,
    tab: Tab,
    search: String,
    search_focus: bool,
    settings_section: Section,
    autostart: bool,
    mic_test: bool,
    /// Last painted microphone level (quantized repaint only on change).
    last_mic: f32,
    player: Option<Player>,
    photo: Option<PhotoView>,
    photo_seq: u64,
    player_path: Option<PathBuf>,
    player_frame: Option<PlayerFrame>,
    /// Volume bar above the player mute icon (hover/drag state).
    volume_open: bool,
    volume_hover_since: Option<Instant>,
    volume_close_at: Option<Instant>,
    volume_drag: bool,
    editor: Option<EditorState>,
    editor_rx: Option<std::sync::mpsc::Receiver<Result<editor::SaveDone, String>>>,
    /// Join handle of the running editor export thread, so exit can wait for it.
    editor_join: Option<std::thread::JoinHandle<()>>,
    /// Cancel flag of the running editor export, set by the cancel icon.
    editor_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Fraction of the player timeline while the user drags the handle.
    timeline_drag: Option<f32>,
    /// Last fraction actually sent to the player while dragging, and when.
    timeline_drag_sent: Option<f32>,
    timeline_seek_at: Option<Instant>,
    used_bytes: u64,
    drive: Option<(u64, u64)>,
    fullscreen: bool,
    saved_placement: Option<WINDOWPLACEMENT>,
    taskbar_created_msg: u32,
    icon: HICON,
    tick: u32,
    last_tip: String,
    window_hidden: bool,
    /// True after the working set was trimmed for the current hidden/paused
    /// state; prevents trimming in a loop.
    trimmed: bool,
    update_phase: update::UpdatePhase,
    update_available: Option<update::AvailableUpdate>,
    update_downloaded: Option<PathBuf>,
    update_inbox: Arc<Mutex<Vec<UpdateMsg>>>,
    update_job: bool,
    update_manual_download: bool,
    update_install_requested: bool,
    next_update_check: u32,
    pending_installer: Option<PathBuf>,
    install_tray: bool,
    discord: Option<discord::DiscordPresence>,
    discord_last: Option<(bool, Option<String>, bool)>,
    discord_game: Option<String>,
    discord_status_last: String,
    pub(crate) voice_lang: Option<String>,
    voice: Option<voice::VoiceClipping>,
    voice_last_active: Option<bool>,
    voice_status_last: String,
    voice_start_error: Option<String>,
    input_overlay: Option<input::InputOverlayWorker>,
    input_overlay_failed: bool,
    /// Active hook parameters: (input overlay recording, push-to-talk VK).
    input_hook_params: Option<(bool, Option<u32>)>,
}

/// Asks Windows once to trim the process working set (pages go to the
/// standby list). Only used on state changes, never in a loop.
fn trim_working_set() {
    unsafe {
        let proc = GetCurrentProcess();
        let _ = SetProcessWorkingSetSize(proc, usize::MAX, usize::MAX);
    }
}

/// Current working set and private commit of this process in bytes.
fn process_memory_bytes() -> (usize, usize) {
    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        let ok = GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        )
        .is_ok();
        if ok {
            (counters.WorkingSetSize, counters.PrivateUsage)
        } else {
            (0, 0)
        }
    }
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

/// Wanted global hotkeys from the configuration: (ID, combo).
fn desired_hotkeys(cfg: &Config) -> Vec<(i32, Hotkey)> {
    // An empty hotkey is "not set" and is not registered at all.
    let mut out = Vec::new();
    if let Some(hk) = parse_hotkey_combo(&cfg.hotkey) {
        out.push((HOTKEY_ID, hk));
    }
    for (i, e) in cfg.extra_hotkeys.iter().enumerate().take(3) {
        if let Some(hk) = parse_hotkey_combo(&e.key) {
            out.push((HKID_EXTRA_BASE + i as i32, hk));
        }
    }
    if let Some(hk) = parse_hotkey_combo(&cfg.screenshot_hotkey) {
        out.push((HKID_SCREENSHOT, hk));
    }
    if let Some(hk) = parse_hotkey_combo(&cfg.long_hotkey) {
        out.push((HKID_LONG, hk));
    }
    if let Some(hk) = parse_hotkey_combo(&cfg.bookmark_hotkey) {
        out.push((HKID_BOOKMARK, hk));
    }
    if let Some(hk) = parse_hotkey_combo(&cfg.game_toggle_hotkey) {
        out.push((HKID_GAME_TOGGLE, hk));
    }
    out
}

/// Stable Win32 hotkey ID for a settings field.
fn hotkey_target_id(target: HotkeyTarget) -> Option<i32> {
    match target {
        HotkeyTarget::Main => Some(HOTKEY_ID),
        HotkeyTarget::Extra(i) if i < 3 => Some(HKID_EXTRA_BASE + i as i32),
        HotkeyTarget::Extra(_) => None,
        HotkeyTarget::Screenshot => Some(HKID_SCREENSHOT),
        HotkeyTarget::Long => Some(HKID_LONG),
        HotkeyTarget::Bookmark => Some(HKID_BOOKMARK),
        HotkeyTarget::GameToggle => Some(HKID_GAME_TOGGLE),
        HotkeyTarget::Ptt => None,
    }
}

/// Hotkey configured for one settings field, or None when the field is empty.
fn configured_hotkey(cfg: &Config, target: HotkeyTarget) -> Option<Hotkey> {
    let key = match target {
        HotkeyTarget::Main => cfg.hotkey.as_str(),
        HotkeyTarget::Extra(i) => cfg.extra_hotkeys.get(i).map(|e| e.key.as_str()).unwrap_or(""),
        HotkeyTarget::Screenshot => cfg.screenshot_hotkey.as_str(),
        HotkeyTarget::Long => cfg.long_hotkey.as_str(),
        HotkeyTarget::Bookmark => cfg.bookmark_hotkey.as_str(),
        HotkeyTarget::GameToggle => cfg.game_toggle_hotkey.as_str(),
        HotkeyTarget::Ptt => {
            return crate::config::parse_ptt_key(cfg.ptt_hotkey.as_str())
                .map(|vk| Hotkey { modifiers: 0, vk });
        }
    };
    parse_hotkey_combo(key)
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

fn next_free_fkey(cfg: &Config) -> String {
    let used: Vec<String> = std::iter::once(cfg.hotkey.clone())
        .chain(cfg.extra_hotkeys.iter().map(|e| e.key.clone()))
        .chain([
            cfg.screenshot_hotkey.clone(),
            cfg.long_hotkey.clone(),
            cfg.bookmark_hotkey.clone(),
            cfg.game_toggle_hotkey.clone(),
        ])
        .collect();
    for n in (1..=12).rev() {
        let k = format!("F{n}");
        if !used.iter().any(|u| u.eq_ignore_ascii_case(&k)) {
            return k;
        }
    }
    "Ctrl+Shift+F6".to_string()
}

impl App {
    fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    pub(crate) fn mouse_pressed(&self) -> bool {
        self.mouse_down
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

    // ------------------------------------------------------------------
    // Derived display values
    // ------------------------------------------------------------------

    pub(crate) fn active_filter(&self) -> Filter {
        if self.tab == Tab::Favorites {
            Filter::Favorites
        } else {
            self.filter
        }
    }

    pub(crate) fn status_line(&self) -> (String, bool) {
        let st = &self.last_status;
        if st.long_recording {
            return ("Long recording".to_string(), true);
        }
        if let Some(name) = &st.game {
            if st.state == "Paused" {
                return ("Paused".to_string(), false);
            }
            return (format!("Recording: {name}"), true);
        }
        match st.state.as_str() {
            "Recording" | "Starting" => ("Recording".to_string(), true),
            "Paused" => {
                if self.config.game_mode == "games" && self.config.game_detection {
                    ("Waiting for game".to_string(), false)
                } else {
                    ("Paused".to_string(), false)
                }
            }
            "Error" => ("Error".to_string(), false),
            _ => {
                if self.config.game_mode == "games" && self.config.game_detection {
                    ("Waiting for game".to_string(), false)
                } else {
                    ("Recording".to_string(), false)
                }
            }
        }
    }

    /// Label of the action button in the empty library state.
    pub(crate) fn empty_action_label(&self) -> String {
        if !self.shown.is_empty() {
            return String::new();
        }
        if !self.search.is_empty() {
            "Clear search".to_string()
        } else if self.active_album.is_some()
            || self.tab == Tab::Favorites
            || self.active_filter() != Filter::All
        {
            "Show all clips".to_string()
        } else {
            "Open recording settings".to_string()
        }
    }

    pub(crate) fn used_bytes(&self) -> u64 {
        self.used_bytes
    }

    /// Saved notices stay in the status line for a few seconds, not forever.
    pub(crate) fn status_message_visible(&self, message: &str) -> bool {
        !is_saved_notice(message) || self.saved_msg_until != 0
    }

    /// Current recording hint shown in the recorder panel after a timed notice
    /// has expired: hotkey and clip length from the live configuration.
    pub(crate) fn recording_hint(&self) -> String {
        crate::engine::recording_hint(&self.config.hotkey, self.config.clip_seconds)
    }

    pub(crate) fn drive_space(&self) -> Option<(u64, u64)> {
        self.drive
    }

    pub(crate) fn drive_label(&self) -> String {
        match self.drive {
            Some((free, _)) => format!("{} free", storage::format_bytes(free)),
            None => "–".to_string(),
        }
    }

    pub(crate) fn mic_level(&self) -> f32 {
        let peak = self
            .last_status
            .mic_stats
            .as_ref()
            .map(|s| s.snapshot().mic_level)
            .unwrap_or(0.0);
        (peak * 2.5).clamp(0.0, 1.0)
    }

    pub(crate) fn renaming_path(&self) -> Option<&Path> {
        self.rename.as_ref().map(|r| r.path.as_path())
    }

    pub(crate) fn current_clip(&self) -> Option<&ClipEntry> {
        let path = self.player_path.as_ref()?;
        self.clips.iter().find(|c| &c.path == path)
    }

    /// Combined tags of a card: for a session the tags of all parts.
    pub(crate) fn clip_tags(&self, path: &Path) -> Vec<String> {
        if let Some(clip) = self.clips.iter().find(|c| c.path == path) {
            let mut out: Vec<String> = Vec::new();
            if clip.parts.is_empty() {
                out.extend(self.library.tags_for(&clip.path).iter().cloned());
            } else {
                for part in &clip.parts {
                    for t in self.library.tags_for(&part.path) {
                        if !out.iter().any(|x: &String| x.eq_ignore_ascii_case(t)) {
                            out.push(t.clone());
                        }
                    }
                }
            }
            out.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
            out
        } else {
            self.library.tags_for(path).to_vec()
        }
    }

    pub(crate) fn clip_is_session(&self, clip: &ClipEntry) -> bool {
        clip.parts.len() >= 2
    }

    pub(crate) fn clip_favorite(&self, clip: &ClipEntry) -> bool {
        self.favorites.contains_clip(&clip.path, &clip.file_name)
    }

    pub(crate) fn clip_in_album(&self, clip: &ClipEntry, album: &str) -> bool {
        if clip.parts.is_empty() {
            self.library.clip_in_album(&clip.path, album)
        } else {
            clip.parts
                .iter()
                .any(|p| self.library.clip_in_album(&p.path, album))
        }
    }

    fn clip_paths(clip: &ClipEntry) -> Vec<PathBuf> {
        if clip.parts.is_empty() {
            vec![clip.path.clone()]
        } else {
            clip.parts.iter().map(|p| p.path.clone()).collect()
        }
    }

    fn selected_expanded_paths(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for path in &self.selected_clips {
            if let Some(clip) = self.clips.iter().find(|c| &c.path == path) {
                for p in Self::clip_paths(clip) {
                    if seen.insert(library::path_key(&p)) {
                        out.push(p);
                    }
                }
            } else if seen.insert(library::path_key(path)) {
                out.push(path.clone());
            }
        }
        out
    }

    fn toggle_card_favorite(&mut self, index: usize) {
        let Some(clip) = self.clips.get(index).cloned() else {
            return;
        };
        let new_state = !self.clip_favorite(&clip);
        let mut changed = false;
        if clip.parts.is_empty() {
            changed |= self.favorites.set_clip(&clip.path, &clip.file_name, new_state);
        } else {
            for part in &clip.parts {
                changed |= self.favorites.set_clip(&part.path, &part.file_name, new_state);
            }
        }
        if let Err(e) = self.favorites.save() {
            log::warn(&format!("Could not save favorites: {e}"));
            self.set_notice("Could not save favorites. Try again.");
        } else if changed {
            log::info(&format!(
                "Favorite {}: {}",
                if new_state { "+" } else { "-" },
                clip.file_name
            ));
        }
        self.refresh_shown();
        self.invalidate();
    }

    fn microphone_is_off(&self) -> bool {
        let m = self.config.microphone.trim();
        m.is_empty()
            || m.eq_ignore_ascii_case("off")
            || m.eq_ignore_ascii_case("aus")
            || m == "-"
    }

    pub(crate) fn mic_selected_value(&self) -> String {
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
            "Off".to_string()
        } else if self.mic_devices.is_empty() {
            "No microphone found".to_string()
        } else if m.eq_ignore_ascii_case("default") || m.eq_ignore_ascii_case("standard") {
            "Default device".to_string()
        } else if let Some(n) = self.mic_devices.iter().find(|n| n.eq_ignore_ascii_case(m)) {
            n.clone()
        } else if let Some(n) = self
            .mic_devices
            .iter()
            .find(|n| n.to_lowercase().contains(&m.to_lowercase()))
        {
            n.clone()
        } else {
            format!("{m} (not found)")
        }
    }

    /// Recording size of the current monitor choice.
    pub(crate) fn selected_monitor_size(&self) -> (u32, u32) {
        self.monitor_size_for_config(&self.config)
    }

    fn monitor_size_for_config(&self, cfg: &Config) -> (u32, u32) {
        if self.monitors.is_empty() {
            return (1920, 1080);
        }
        let even = |v: u32| (v & !1).max(2);
        let primary_idx = self.monitors.iter().position(|m| m.primary).unwrap_or(0);
        if cfg.monitor == capture::MONITOR_ALL {
            let h = even(self.monitors[primary_idx].height);
            let mut total: u64 = 0;
            for m in &self.monitors {
                let w = even(m.width);
                let mh = even(m.height);
                total += even(((w as u64 * h as u64 + (mh as u64) / 2) / mh as u64) as u32) as u64;
            }
            return (even(total.min(u32::MAX as u64) as u32), h);
        }
        let i = if cfg.monitor >= 0 {
            (cfg.monitor as usize).min(self.monitors.len() - 1)
        } else {
            self.monitors.iter().position(|m| m.primary).unwrap_or(0)
        };
        let m = &self.monitors[i];
        (even(m.width), even(m.height))
    }

    /// Refresh rate of the selected capture source in Hz (cap for FPS options).
    pub(crate) fn selected_monitor_refresh_hz(&self) -> u32 {
        if self.monitors.is_empty() {
            return 60;
        }
        let hz = |m: &MonitorInfo| if m.refresh_hz > 1 { m.refresh_hz } else { 60 };
        if self.config.monitor == capture::MONITOR_ALL {
            self.monitors.iter().map(hz).min().unwrap_or(60)
        } else {
            let i = self.effective_monitor_index();
            hz(&self.monitors[i])
        }
    }

    /// Cached Media-Foundation capability query for the settings page.
    pub(crate) fn encoder_supports(&self, width: u32, height: u32, fps: u32) -> bool {
        let key = (self.config.encoder.clone(), width, height, fps);
        if let Ok(cache) = self.cap_cache.lock() {
            if let Some(ok) = cache.get(&key) {
                return *ok;
            }
        }
        let ok = crate::encoder::video_supported(&key.0, width, height, fps);
        if let Ok(mut cache) = self.cap_cache.lock() {
            cache.insert(key, ok);
        }
        ok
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
            return "No monitor found".to_string();
        }
        let (w, h) = self.selected_monitor_size();
        if self.config.monitor == capture::MONITOR_ALL {
            return format!("All monitors ({}), {}×{}", self.monitors.len(), w, h);
        }
        if self.config.monitor < 0 {
            return format!("Primary monitor, {}×{}", w, h);
        }
        let i = self.effective_monitor_index();
        let m = &self.monitors[i];
        format!(
            "Monitor {}, {}×{}{}",
            i + 1,
            m.width,
            m.height,
            if m.primary { ", primary" } else { "" }
        )
    }

    // ------------------------------------------------------------------
    // Configuration
    // ------------------------------------------------------------------

    fn save_config(&mut self) {
        if let Err(e) = self.config.save_to(&Config::config_path()) {
            log::error(&format!("Could not save the configuration: {e}"));
            self.notice = Some("Could not save settings. Check that the settings folder is writable.".to_string());
        }
    }

    fn save_library(&mut self) {
        if let Err(e) = self.library.save() {
            log::error(&format!("Could not save the library: {e}"));
            self.notice = Some("Could not save the library. Check that the clips folder is writable.".to_string());
        }
    }

    fn sync_engine_config(&mut self) {
        if let Some(engine) = &self.engine {
            engine.update_config(self.config.clone());
        }
    }

    fn refresh_settings_devices(&mut self, sec: Section) {
        match sec {
            Section::Audio => {
                self.mic_devices = list_microphones();
                self.audio_apps = list_audio_apps();
            }
            Section::VideoOverlays => {
                self.cameras = webcam::list_cameras();
            }
            _ => {}
        }
    }

    fn update_tray_tip(&mut self) {
        let tip = if self.last_status.long_recording {
            "saintclip: Long recording running".to_string()
        } else {
            let state = match self.last_status.state.as_str() {
                "Recording" => "Recording",
                "Paused" => "Paused",
                _ => "Capture off",
            };
            format!(
                "saintclip: {}, {} saves the last {} s",
                state,
                crate::config::hotkey_label(&self.config.hotkey),
                self.config.clip_seconds
            )
        };
        if tip != self.last_tip {
            if let Some(tray) = self.tray.as_mut() {
                tray.update_tip(&tip);
            }
            self.last_tip = tip;
        }
    }

    /// Changes the configuration permanently: save + live to the engine.
    fn apply_full<F: FnOnce(&mut Config)>(&mut self, f: F) {
        let mut cfg = self.config.clone();
        f(&mut cfg);
        cfg.sanitize();
        if cfg == self.config {
            return;
        }
        let old_cfg = self.config.clone();
        let old_dir = self.config.resolved_save_dir();
        let old_watch = self.config.resolved_watch_dirs();
        self.config = cfg;
        self.check_buffer_warning(&old_cfg);
        self.save_config();
        self.sync_engine_config();
        if self.config.resolved_save_dir() != old_dir
            || self.config.resolved_watch_dirs() != old_watch
        {
            self.reload_gallery();
        }
        self.update_tray_tip();
        self.invalidate();
    }

    fn confirm_remove_dir(&mut self) {
        let Some(state) = self.confirm_remove.take() else {
            return;
        };
        let dirs = self.config.resolved_watch_dirs();
        let Some(dir) = dirs.get(state.dir_index).cloned() else {
            return;
        };
        let dir_key = library::path_key(&dir);
        let remaining: Vec<PathBuf> = dirs
            .iter()
            .filter(|d| library::path_key(d) != dir_key)
            .cloned()
            .collect();
        self.apply_full(|c| {
            c.watch_dirs = remaining
                .iter()
                .map(|d| d.to_string_lossy().into_owned())
                .collect();
            if library::path_key(&c.resolved_save_dir()) == dir_key {
                c.save_dir = String::new();
            }
        });
        log::info(&format!("Library folder removed: {} (files kept)", dir.display()));
        self.set_notice(format!("Folder removed: {} (files are kept).", dir.display()));
        self.invalidate();
    }

    /// Changes the local display/configuration (slider during drag).
    fn apply_local<F: FnOnce(&mut Config)>(&mut self, live_to_engine: bool, f: F) {
        let mut cfg = self.config.clone();
        f(&mut cfg);
        cfg.sanitize();
        if cfg == self.config {
            return;
        }
        let old_cfg = self.config.clone();
        self.config = cfg;
        self.check_buffer_warning(&old_cfg);
        if live_to_engine {
            self.sync_engine_config();
        }
        self.invalidate();
    }

    fn buffer_estimate_for(&self, cfg: &Config) -> crate::video_caps::BufferEstimate {
        let (mw, mh) = self.monitor_size_for_config(cfg);
        let d = cfg.target_dimensions(mw.max(2), mh.max(2));
        crate::video_caps::estimate_ring_ram(cfg.video_ring_bytes(), d.width, d.height, cfg.fps)
    }

    /// Warns in the settings/main hint when a switch pushes the estimated RAM
    /// use over ~1 GB; clears the warning when it drops back below the limit.
    fn check_buffer_warning(&mut self, old: &Config) {
        let old_over = self.buffer_estimate_for(old).over_limit;
        let new_est = self.buffer_estimate_for(&self.config);
        if new_est.over_limit && !old_over {
            self.notice = Some(format!(
                "High RAM use: about {} MB estimated. Lower buffer size, resolution or frame rate.",
                new_est.ram_mb
            ));
        } else if !new_est.over_limit
            && self
                .notice
                .as_deref()
                .is_some_and(|n| n.starts_with("High RAM use:"))
        {
            self.notice = None;
        }
    }

    fn finish_drag(&mut self) {
        let had_drag = self.drag.take().is_some();
        let had_audio = self.audio_drag.take().is_some();
        if !had_drag && !had_audio {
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

    fn begin_drag(&mut self, kind: SliderId, x: f32) {
        self.drag = Some(kind);
        unsafe {
            SetCapture(self.hwnd);
        }
        self.drag_slider_to(kind, x);
    }

    fn begin_audio_drag(&mut self, key: String, x: f32) {
        self.audio_drag = Some(key.clone());
        unsafe {
            SetCapture(self.hwnd);
        }
        self.drag_audio_to(&key, x);
    }

    fn drag_audio_to(&mut self, key: &str, mx: f32) {
        let l = compute(self);
        let rect = l
            .settings
            .widgets
            .iter()
            .find(|wd| matches!(wd.kind, layout::WKind::AudioRow { .. }) && wd.active == key)
            .map(|wd| layout::audio_slider_rect(wd.rect, self.scale))
            .unwrap_or_default();
        if rect.w <= 1.0 {
            return;
        }
        let frac = slider_fraction(rect, self.scale, mx);
        let gain = ((frac * 20.0).round() / 20.0).clamp(0.0, 1.0);
        match key {
            "__system" => self.apply_local(true, |c| c.system_volume = gain),
            "__mic" => self.apply_local(true, |c| c.microphone_volume = gain),
            "__clip_sound" => self.apply_local(false, |c| c.clip_sound_volume = gain),
            other => {
                let Some(name) = other.strip_prefix("app:") else {
                    return;
                };
                let name = name.to_string();
                self.apply_local(true, |c| {
                    if let Some(a) = c
                        .app_volumes
                        .iter_mut()
                        .find(|a| app_key(&a.name) == app_key(&name))
                    {
                        a.volume = gain;
                    } else if (gain - 1.0).abs() > 0.001 && c.app_volumes.len() < 16 {
                        c.app_volumes.push(crate::config::AppVolume {
                            name: name.clone(),
                            volume: gain,
                        });
                    }
                });
            }
        }
    }

    fn toggle_audio_source(&mut self, key: &str) {
        match key {
            "__system" => self.apply_full(|c| c.system_audio_enabled = !c.system_audio_enabled),
            "__mic" => self.apply_full(|c| {
                if !c.microphone_audio_enabled && !c.microphone_requested() {
                    c.microphone = "default".to_string();
                }
                c.microphone_audio_enabled = !c.microphone_audio_enabled;
            }),
            "__clip_sound" => {
                self.apply_full(|c| c.clip_sound_enabled = !c.clip_sound_enabled)
            }
            other => {
                let Some(name) = other.strip_prefix("app:") else {
                    return;
                };
                let name = name.to_string();
                self.apply_full(|c| {
                    let key = app_key(&name);
                    if let Some(a) = c.app_volumes.iter_mut().find(|a| app_key(&a.name) == key) {
                        a.volume = if a.volume > 0.001 { 0.0 } else { 1.0 };
                    } else if c.app_volumes.len() < 16 {
                        c.app_volumes.push(crate::config::AppVolume {
                            name: name.clone(),
                            volume: 0.0,
                        });
                    }
                });
            }
        }
    }

    fn refresh_shown(&mut self) {
        let filter = self.active_filter();
        let q = self.search.trim().to_lowercase();
        let album = self.active_album.clone();
        let tag_filter = self.tag_filter.clone();
        let mut shown: Vec<usize> = self
            .clips
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                let pass_kind = match filter {
                    Filter::All => true,
                    Filter::Favorites => self.clip_favorite(c),
                    Filter::Clips => c.kind == MediaKind::Video && !gallery::is_long_recording(&c.file_name),
                    Filter::Screenshots => c.kind == MediaKind::Photo,
                    Filter::Long => c.kind == MediaKind::Video && gallery::is_long_recording(&c.file_name),
                };
                let pass_album = album
                    .as_ref()
                    .map(|a| self.clip_in_album(c, a))
                    .unwrap_or(true);
                let tags = self.clip_tags(&c.path);
                let pass_tags = library::matches_tag_filter(&tags, &tag_filter);
                let names_match = c.file_name.to_lowercase().contains(&q)
                    || c.parts.iter().any(|p| p.file_name.to_lowercase().contains(&q));
                let pass_search = q.is_empty()
                    || names_match
                    || tags.iter().any(|t| t.contains(&q));
                pass_kind && pass_album && pass_tags && pass_search
            })
            .map(|(i, _)| i)
            .collect();
        // Keep the "All clips" count meaningful even when both filters are on.
        shown.sort_by(|a, b| {
            let ca = &self.clips[*a];
            let cb = &self.clips[*b];
            match self.sort_order {
                SortOrder::Name => ca
                    .file_name
                    .to_lowercase()
                    .cmp(&cb.file_name.to_lowercase()),
                _ => std::cmp::Ordering::Equal,
            }
        });
        self.shown = shown;
    }

    fn reload_gallery(&mut self) {
        let dirs = self.config.resolved_watch_dirs();
        let target_dir = self.config.resolved_save_dir();
        let old_clips = std::mem::take(&mut self.clips);
        let (mut raw, capped) = gallery::list_from_dirs(&dirs, gallery::MAX_FOLDER_ENTRIES);
        self.folder_notice = if capped.is_empty() {
            None
        } else {
            let names: Vec<String> = capped
                .iter()
                .map(|d| d.to_string_lossy().into_owned())
                .collect();
            Some(format!(
                "Entry limit reached ({} per folder): {}",
                gallery::MAX_FOLDER_ENTRIES,
                names.join(", ")
            ))
        };
        // Merge library metadata entries: existing files outside the watched
        // folders stay visible. Entries whose file is gone disappear completely:
        // from the library file, albums, tags, favorites and the thumbnail cache.
        let mut lib_changed = false;
        let mut fav_removed = false;
        let meta_entries: Vec<(PathBuf, u64)> = self
            .library
            .clips
            .iter()
            .map(|m| (PathBuf::from(&m.path), m.size_bytes))
            .collect();
        for (path, meta_size) in meta_entries {
            let key = library::path_key(&path);
            if raw.iter().any(|c| library::path_key(&c.path) == key) {
                continue;
            }
            let meta = fs::metadata(&path).ok().filter(|m| m.is_file());
            let Some(meta) = meta else {
                self.library.remove_clip(&path);
                thumbs::remove_thumb(&path);
                if let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) {
                    let _ = self.favorites.set(&name, false);
                    let _ = self.favorites.set_clip(&path, &name, false);
                    fav_removed = true;
                }
                log::info(&format!("Removed missing file from library: {}", path.display()));
                lib_changed = true;
                continue;
            };
            let file_name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "clip.mp4".to_string());
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase());
            let kind = if ext.as_deref() == Some("png") {
                MediaKind::Photo
            } else {
                MediaKind::Video
            };
            let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            let size_bytes = meta.len().max(meta_size);
            let duration_secs = if kind == MediaKind::Video
                && matches!(ext.as_deref(), Some("mp4" | "mov" | "m4v"))
            {
                gallery::mp4_duration_secs(&path)
            } else {
                None
            };
            raw.push(ClipEntry {
                path,
                file_name,
                modified,
                duration_secs,
                size_bytes,
                kind,
                session_id: String::new(),
                parts: Vec::new(),
            });
        }
        // Library fallback: every video/photo found on disk is listed in
        // library.json, also when it has no tags, album or import flag (file
        // name, date and size come from the file itself).
        for clip in &raw {
            lib_changed |= self.library.ensure_listed(&clip.path, clip.size_bytes);
        }
        for clip in &mut raw {
            clip.session_id = self.library.session_id(&clip.path);
        }
        self.clips = gallery::group_sessions(raw);
        gallery::sort_clips(&mut self.clips, self.sort_order);
        let mut keys: HashSet<String> = HashSet::new();
        for clip in &self.clips {
            if clip.parts.is_empty() {
                keys.insert(library::path_key(&clip.path));
            } else {
                for part in &clip.parts {
                    keys.insert(library::path_key(&part.path));
                }
            }
        }
        let old_keys: HashSet<String> = old_clips
            .iter()
            .flat_map(|c| {
                if c.parts.is_empty() {
                    vec![library::path_key(&c.path)]
                } else {
                    c.parts.iter().map(|p| library::path_key(&p.path)).collect()
                }
            })
            .collect();
        // Remove thumbnails of files that disappeared since the last reload.
        for old in &old_clips {
            if old.parts.is_empty() {
                if !keys.contains(&library::path_key(&old.path)) {
                    thumbs::remove_thumb(&old.path);
                }
            } else {
                for part in &old.parts {
                    if !keys.contains(&library::path_key(&part.path)) {
                        thumbs::remove_thumb(&part.path);
                    }
                }
            }
        }
        // Convert old file-name favorites to full-path keys and keep all live
        // entries. New external videos get a shell thumbnail queued once.
        let mut fav_changed = fav_removed;
        let mut live_names: HashSet<String> = HashSet::new();
        let clips_snapshot = self.clips.clone();
        for clip in &clips_snapshot {
            if clip.parts.is_empty() {
                fav_changed |= self.migrate_favorite(clip);
                live_names.insert(clip.file_name.to_lowercase());
                if clip.kind == MediaKind::Video
                    && !old_keys.contains(&library::path_key(&clip.path))
                    && thumbs::preview_for(&clip.path, false).is_none()
                    && self.thumb_queue.len() < gallery::MAX_FOLDER_ENTRIES
                {
                    self.thumb_queue.push_back(clip.path.clone());
                }
            } else {
                for part in &clip.parts {
                    fav_changed |= self.migrate_favorite(part);
                    live_names.insert(part.file_name.to_lowercase());
                }
                if clip.kind == MediaKind::Video
                    && !old_keys.contains(&library::path_key(&clip.path))
                    && thumbs::preview_for(&clip.path, false).is_none()
                    && self.thumb_queue.len() < gallery::MAX_FOLDER_ENTRIES
                {
                    self.thumb_queue.push_back(clip.path.clone());
                }
            }
        }
        fav_changed |= self
            .favorites
            .retain_names(|n| keys.contains(n) || live_names.contains(n));
        if fav_changed {
            if let Err(e) = self.favorites.save() {
                log::warn(&format!("Could not save favorites: {e}"));
            }
        }
        if lib_changed {
            if let Err(e) = self.library.save() {
                log::warn(&format!("Could not save library: {e}"));
            }
        }
        let primary_keys: HashSet<String> = self
            .clips
            .iter()
            .map(|c| library::path_key(&c.path))
            .collect();
        self.selected_clips
            .retain(|p| primary_keys.contains(&library::path_key(p)));
        if self
            .player_path
            .as_ref()
            .is_some_and(|p| !keys.contains(&library::path_key(p)))
        {
            self.close_player();
        }
        let all_tags = self.library.all_tags();
        self.tag_filter
            .retain(|t| all_tags.iter().any(|x| x.eq_ignore_ascii_case(t)));
        let dir_set = self.config.resolved_watch_dirs();
        self.used_bytes = dir_set.iter().map(|d| storage::dir_size(d)).sum();
        let drive_dir = if target_dir.is_dir() { target_dir } else { dirs.first().cloned().unwrap_or_default() };
        self.drive = storage::drive_space(&drive_dir);
        self.watch_snapshot = gallery::watch_fingerprint(&dirs, gallery::MAX_FOLDER_ENTRIES);
        if let Some(a) = &self.active_album {
            if !self.library.album_exists(a) {
                self.active_album = None;
            }
        }
        self.refresh_shown();
        self.ctx_menu = None;
        self.share_menu = None;
        let max = compute(self).main.max_scroll;
        self.gallery_scroll = self.gallery_scroll.clamp(0.0, max);
        self.invalidate();
    }

    fn migrate_favorite(&mut self, clip: &ClipEntry) -> bool {
        if self.favorites.contains(&clip.file_name) {
            return self.favorites.set_clip(&clip.path, &clip.file_name, true);
        }
        false
    }

    // ------------------------------------------------------------------
    // Actions
    // ------------------------------------------------------------------

    fn request_save(&mut self) {
        if !self.config.clips_enabled {
            self.set_notice("Clip capture is turned off. Turn it on in Settings → Recorder Settings.");
            return;
        }
        if let Some(engine) = &self.engine {
            engine.request_save();
        }
    }

    fn request_save_seconds(&mut self, seconds: u32) {
        if !self.config.clips_enabled {
            self.set_notice("Clip capture is turned off. Turn it on in Settings → Recorder Settings.");
            return;
        }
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
        // Plain F11 means fullscreen toggle while our own window has focus;
        // it takes a screenshot only when another window/game is focused.
        if id == HKID_SCREENSHOT {
            let hk = self.config.screenshot_combo();
            let own_focus = unsafe { GetForegroundWindow() } == self.hwnd;
            if own_focus && hk.vk == 0x7A && hk.modifiers == 0 {
                self.toggle_fullscreen();
                return;
            }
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
            log::warn(&format!("Could not create the clips folder: {e}"));
            self.set_notice("Could not create the clips folder. Check the folder path in Settings.");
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
            log::warn(&format!("Could not open: {}", path.display()));
            self.set_notice("Could not open the folder in Explorer.");
        }
    }

    fn shell_open_url(&mut self, url: &str) {
        let wide = to_wide(url);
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
            self.set_notice("Could not open the mail app.");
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
            log::warn(&format!("Could not open Explorer: {}", path.display()));
            self.set_notice("Could not open Explorer for this file.");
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
            log::warn(&format!("Could not open the settings file: {}", path.display()));
            self.set_notice("Could not open the settings file.");
        }
    }

    fn open_logs_folder(&mut self) {
        let dir = Config::app_data_dir();
        let _ = fs::create_dir_all(&dir);
        self.shell_open(&dir);
    }

    fn copy_log(&mut self) {
        let path = Config::log_path();
        let text = fs::read_to_string(&path).unwrap_or_default();
        if text.is_empty() {
            self.set_notice("The log file is empty.");
            return;
        }
        // Keep the clipboard copy small: last 200 KB are enough for a report.
        let slice = if text.len() > 200_000 {
            let mut start = text.len() - 200_000;
            while !text.is_char_boundary(start) {
                start += 1;
            }
            &text[start..]
        } else {
            &text[..]
        };
        if let Err(e) = copy_to_clipboard(self.hwnd, slice) {
            log::warn(&format!("Could not copy the log: {e}"));
            self.set_notice("Could not copy the log. Open the logs folder and copy the file.");
        } else {
            self.notice = Some("Log copied to the clipboard.".to_string());
            self.invalidate();
        }
    }

    fn report_bug(&mut self) {
        let subject = format!("saintclip {} bug report", env!("CARGO_PKG_VERSION"));
        let subject_enc: String = subject
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_string()
                } else {
                    format!("%{:02X}", c as u32)
                }
            })
            .collect();
        self.shell_open_url(&format!(
            "mailto:renderdrx@gmail.com?subject={subject_enc}&body=Describe%20the%20bug%3A%0A%0ASteps%3A%0A"
        ));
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
        self.window_hidden = false;
    }

    fn choose_folder(&mut self) -> Option<PathBuf> {
        let result = (|| -> Result<PathBuf> {
            unsafe {
                let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)?;
                let opts = dialog.GetOptions()?;
                dialog.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)?;
                dialog.SetTitle(w!("Choose the folder for clips"))?;
                if dialog.Show(self.hwnd).is_err() {
                    return Err(anyhow!("selection cancelled"));
                }
                let item: IShellItem = dialog.GetResult()?;
                let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
                let text = name.to_string()?;
                CoTaskMemFree(Some(name.0 as *const c_void));
                Ok(PathBuf::from(text))
            }
        })();
        result.ok()
    }

    fn dialog_result_path(dialog: &IFileOpenDialog) -> Result<PathBuf> {
        unsafe {
            let item: IShellItem = dialog.GetResult()?;
            let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let text = name.to_string()?;
            CoTaskMemFree(Some(name.0 as *const c_void));
            Ok(PathBuf::from(text))
        }
    }

    fn choose_game_exe(&mut self) -> Option<PathBuf> {
        let result = (|| -> Result<PathBuf> {
            unsafe {
                let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)?;
                let opts = dialog.GetOptions()?;
                dialog.SetOptions(
                    opts | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_FILEMUSTEXIST,
                )?;
                dialog.SetTitle(w!("Choose the game's .exe file"))?;
                dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                    pszName: w!("Game executable (*.exe)"),
                    pszSpec: w!("*.exe"),
                }])?;
                if dialog.Show(self.hwnd).is_err() {
                    return Err(anyhow!("selection cancelled"));
                }
                Self::dialog_result_path(&dialog)
            }
        })();
        result.ok()
    }

    fn choose_settings_save_path(&mut self) -> Option<PathBuf> {
        let result = (|| -> Result<PathBuf> {
            unsafe {
                let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_ALL)?;
                let opts = dialog.GetOptions()?;
                dialog.SetOptions(
                    opts | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_OVERWRITEPROMPT,
                )?;
                dialog.SetTitle(w!("Save saintclip settings"))?;
                dialog.SetFileName(w!("saintclip-settings.json"))?;
                dialog.SetDefaultExtension(w!("json"))?;
                dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                    pszName: w!("JSON settings (*.json)"),
                    pszSpec: w!("*.json"),
                }])?;
                if dialog.Show(self.hwnd).is_err() {
                    return Err(anyhow!("selection cancelled"));
                }
                let item: IShellItem = dialog.GetResult()?;
                let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
                let text = name.to_string()?;
                CoTaskMemFree(Some(name.0 as *const c_void));
                Ok(PathBuf::from(text))
            }
        })();
        result.ok()
    }

    fn choose_settings_open_path(&mut self) -> Option<PathBuf> {
        let result = (|| -> Result<PathBuf> {
            unsafe {
                let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)?;
                let opts = dialog.GetOptions()?;
                dialog.SetOptions(
                    opts | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_FILEMUSTEXIST,
                )?;
                dialog.SetTitle(w!("Load saintclip settings"))?;
                dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                    pszName: w!("JSON settings (*.json)"),
                    pszSpec: w!("*.json"),
                }])?;
                if dialog.Show(self.hwnd).is_err() {
                    return Err(anyhow!("selection cancelled"));
                }
                Self::dialog_result_path(&dialog)
            }
        })();
        result.ok()
    }

    /// Builds the PC profiles from the specs detected once at startup.
    fn refresh_profiles(&mut self) {
        let (mw, mh) = self.selected_monitor_size();
        let profiles = autotune::profiles_for(&self.sys, mw, mh);
        if self.config.profiles != profiles {
            self.config.profiles = profiles;
            self.save_config();
        }
    }

    /// Paints right now, so status text like "Detecting…" is visible before
    /// a short blocking step starts.
    fn flush_paint(&self) {
        self.invalidate();
        unsafe {
            let _ = UpdateWindow(self.hwnd);
        }
    }

    fn run_auto_setup(&mut self) {
        self.notice = None;
        self.auto_status = Some("Detecting PC hardware…".to_string());
        self.flush_paint();
        let sys = self.sys.clone();
        self.auto_status = Some("Optimizing settings…".to_string());
        self.flush_paint();
        let (mw, mh) = self.selected_monitor_size();
        let (cfg, sentence) = autotune::recommend(&sys, mw, mh, &self.config);
        log::info(&format!(
            "Auto-tune: {} cores, {:.1} GB RAM, GPU '{}' ({:.1} GB VRAM), hardware encoder: {}, software encoder: {} -> {}",
            sys.cores,
            sys.ram_gb,
            sys.gpu_name,
            sys.gpu_vram_gb,
            if sys.hw_encoders.is_empty() { "no".to_string() } else { sys.hw_encoders.join(", ") },
            if sys.sw_encoder { "yes" } else { "no" },
            sentence
        ));
        let old = self.config.clone();
        let mut new_cfg = cfg;
        new_cfg.sanitize();
        let old_dir = old.resolved_save_dir();
        self.config = new_cfg;
        self.check_buffer_warning(&old);
        self.save_config();
        self.sync_engine_config();
        if self.config.resolved_save_dir() != old_dir {
            self.reload_gallery();
        }
        self.update_tray_tip();
        self.auto_status = Some(sentence);
        self.invalidate();
    }

    fn save_settings_file(&mut self) {
        let Some(path) = self.choose_settings_save_path() else {
            return;
        };
        match self.config.save_to(&path) {
            Ok(()) => {
                log::info(&format!("Settings saved to {}", path.display()));
                self.notice = Some(format!("Settings saved to {}.", path.display()));
                self.invalidate();
            }
            Err(e) => {
                log::warn(&format!("Could not save settings file: {e}"));
                self.set_notice("Could not save settings. Choose another folder and try again.");
            }
        }
    }

    fn load_settings_file(&mut self) {
        let Some(path) = self.choose_settings_open_path() else {
            return;
        };
        // A hotkey field still in capture mode belongs to the old settings.
        if self.hotkey_target.is_some() {
            self.cancel_hotkey_capture();
        }
        let loaded = match Config::load_from(&path) {
            Ok(cfg) => cfg,
            Err(e) => {
                log::warn(&format!("Could not load settings file: {e}"));
                self.set_notice("Could not load settings. Choose another settings file.");
                return;
            }
        };
        // Same behaviour as the app start: a hotkey held by another app is
        // only a warning. All settings are loaded; the other hotkeys register.
        let desired = desired_hotkeys(&loaded);
        let failed_hotkeys = self.register_tolerant(&desired);
        let old_dir = self.config.resolved_save_dir();
        let old_toast = self.config.toast;
        let old_cfg = self.config.clone();
        self.config = loaded;
        self.check_buffer_warning(&old_cfg);
        self.save_config();
        self.sync_engine_config();
        if self.config.resolved_save_dir() != old_dir
            || self.config.resolved_watch_dirs() != old_cfg.resolved_watch_dirs()
        {
            self.reload_gallery();
        }
        if old_toast && !self.config.toast {
            if let Some(t) = self.toast.as_mut() {
                t.hide();
            }
        }
        self.refresh_settings_devices(self.settings_section);
        self.mic_test = false;
        self.update_tray_tip();
        log::info(&format!("Settings loaded from {}", path.display()));
        self.notice = Some(if failed_hotkeys.is_empty() {
            format!("Settings loaded from {}.", path.display())
        } else {
            let names: Vec<String> = failed_hotkeys.iter().map(|hk| hk.display()).collect();
            let word = if failed_hotkeys.len() == 1 { "hotkey" } else { "hotkeys" };
            format!(
                "Settings loaded from {}, but {} {} is in use and could not be registered.",
                path.display(),
                word,
                names.join(", ")
            )
        });
        self.invalidate();
    }

    // ------------------------------------------------------------------
    // Popups (dropdown lists)
    // ------------------------------------------------------------------

    fn build_popup(&mut self, kind: PopupKind, anchor: Rect, options: Vec<(String, String, bool)>) {
        let s = self.scale;
        let item_h = 30.0 * s;
        let panel_y = anchor.bottom() + 4.0 * s;
        let available = (self.client_h - panel_y - 8.0 * s).max(item_h * 2.0);
        let max_items = (((available - 8.0 * s) / item_h).floor() as usize).max(1);
        let shown = options.len().min(max_items);
        let panel_w = anchor.w.max(236.0 * s).min(self.client_w - 16.0 * s).max(120.0 * s);
        let panel_h = shown as f32 * item_h + 8.0 * s;
        let panel_x = (anchor.x)
            .clamp(8.0 * s, (self.client_w - panel_w - 8.0 * s).max(8.0 * s));
        let panel = Rect::new(panel_x, panel_y, panel_w, panel_h);
        let items = options
            .into_iter()
            .take(shown)
            .enumerate()
            .map(|(i, (label, value, selected))| {
                (
                    Rect::new(
                        panel.x + 4.0 * s,
                        panel.y + 4.0 * s + i as f32 * item_h,
                        panel.w - 8.0 * s,
                        item_h - 2.0 * s,
                    ),
                    label,
                    value,
                    selected,
                )
            })
            .collect();
        self.popup = Some(Popup { kind, panel, items });
        self.ctx_menu = None;
        self.invalidate();
    }

    fn open_popup(&mut self, kind: PopupKind, anchor: Rect) {
        match kind {
            PopupKind::Microphone => {
                self.mic_devices = list_microphones();
                let current = self.mic_selected_value();
                let mut options = vec![
                    ("Off".to_string(), "off".to_string(), current == "off"),
                    (
                        "Default device".to_string(),
                        "default".to_string(),
                        current == "default",
                    ),
                ];
                for d in &self.mic_devices {
                    options.push((d.clone(), d.clone(), current == *d));
                }
                self.build_popup(PopupKind::Microphone, anchor, options);
            }
            PopupKind::Monitor => {
                self.monitors = capture::enumerate_monitors();
                if self.monitors.is_empty() {
                    self.set_notice("No monitors found.");
                    return;
                }
                let current = self.config.monitor;
                let mut options = vec![
                    (
                        "Primary monitor".to_string(),
                        capture::MONITOR_PRIMARY.to_string(),
                        current == capture::MONITOR_PRIMARY,
                    ),
                    (
                        "All monitors side by side".to_string(),
                        capture::MONITOR_ALL.to_string(),
                        current == capture::MONITOR_ALL,
                    ),
                ];
                for (i, m) in self.monitors.iter().enumerate() {
                    let label = format!(
                        "Monitor {}, {}×{}{}",
                        i + 1,
                        m.width,
                        m.height,
                        if m.primary { ", primary" } else { "" }
                    );
                    options.push((label, i.to_string(), current == i as i32));
                }
                self.build_popup(PopupKind::Monitor, anchor, options);
            }
            PopupKind::Sort => {
                let o = self.sort_order;
                let options = vec![
                    ("Newest first".to_string(), "newest".to_string(), o == SortOrder::Newest),
                    ("Oldest first".to_string(), "oldest".to_string(), o == SortOrder::Oldest),
                    ("Largest first".to_string(), "largest".to_string(), o == SortOrder::Largest),
                    ("Name (A–Z)".to_string(), "name".to_string(), o == SortOrder::Name),
                ];
                self.build_popup(PopupKind::Sort, anchor, options);
            }
            PopupKind::Resolution => {
                let cur = self.config.resolution.as_str();
                let mut options: Vec<(String, String, bool)> = [
                    ("native", "Native"),
                    ("4k", "4K"),
                    ("1440p", "1440p"),
                    ("1080p", "1080p"),
                    ("720p", "720p"),
                ]
                .iter()
                .map(|(v, l)| {
                    let selected = match *v {
                        "native" => matches!(cur, "source" | "native" | "original"),
                        "4k" => cur == "4k" || cur == "2160p",
                        _ => cur == *v,
                    };
                    (l.to_string(), v.to_string(), selected)
                })
                .collect();
                if !options.iter().any(|(_, _, selected)| *selected) {
                    let (mw, mh) = self.selected_monitor_size();
                    let target = self.config.target_dimensions(mw.max(2), mh.max(2));
                    let label = self.config.resolution_label(target.height);
                    options.push((label, cur.to_string(), true));
                }
                self.build_popup(PopupKind::Resolution, anchor, options);
            }
            PopupKind::WebcamDevice => {
                self.cameras = webcam::list_cameras();
                if self.cameras.is_empty() {
                    self.set_notice("No camera found.");
                    return;
                }
                let current = self.webcam_selected().unwrap_or_default();
                let options: Vec<(String, String, bool)> = self
                    .cameras
                    .iter()
                    .map(|name| (name.clone(), name.clone(), *name == current))
                    .collect();
                self.build_popup(PopupKind::WebcamDevice, anchor, options);
            }
            PopupKind::AudioMode => {
                let cur = self.config.audio_mode.as_str();
                let options = vec![
                    (
                        "Specific apps".to_string(),
                        "apps".to_string(),
                        cur == "apps",
                    ),
                    ("All apps".to_string(), "all".to_string(), cur == "all"),
                ];
                self.build_popup(PopupKind::AudioMode, anchor, options);
            }
            PopupKind::SaveDir => {
                let cur = self.config.resolved_save_dir();
                let options: Vec<(String, String, bool)> = self
                    .config
                    .resolved_watch_dirs()
                    .iter()
                    .map(|d| {
                        let text = d.to_string_lossy().into_owned();
                        let selected = library::path_key(d) == library::path_key(&cur);
                        (text.clone(), text, selected)
                    })
                    .collect();
                self.build_popup(PopupKind::SaveDir, anchor, options);
            }
            PopupKind::AlbumPick => {}
        }
    }

    fn handle_popup_click(&mut self, x: f32, y: f32) {
        let Some(popup) = self.popup.take() else {
            return;
        };
        let chosen = popup
            .items
            .iter()
            .find(|(r, _, _, _)| r.contains(x, y))
            .map(|(_, _, v, _)| v.clone());
        if let Some(value) = chosen {
            match popup.kind {
                PopupKind::Microphone => self.apply_full(|c| c.microphone = value),
                PopupKind::Monitor => {
                    if let Ok(idx) = value.parse::<i32>() {
                        self.apply_full(|c| c.monitor = idx);
                    }
                }
                PopupKind::Sort => {
                    self.sort_order = match value.as_str() {
                        "oldest" => SortOrder::Oldest,
                        "largest" => SortOrder::Largest,
                        "name" => SortOrder::Name,
                        _ => SortOrder::Newest,
                    };
                    self.selected_clips.clear();
                    self.kb_focus = None;
                    let key = value.clone();
                    self.apply_full(|c| c.sort_order = key);
                    self.reload_gallery();
                }
                PopupKind::Resolution => self.apply_full(|c| {
                    c.resolution = value;
                    c.active_profile = "custom".to_string();
                }),
                PopupKind::WebcamDevice => self.apply_full(|c| c.webcam_device = value),
                PopupKind::SaveDir => self.apply_full(|c| c.save_dir = value),
                PopupKind::AudioMode => self.apply_full(|c| c.audio_mode = value),
                PopupKind::AlbumPick => {
                    if let Some(state) = self.album_pick.take() {
                        if value == "__new__" {
                            self.open_new_album(state.paths);
                        } else {
                            self.assign_paths_to_album(&state.paths, &value);
                        }
                    }
                }
            }
        } else if popup.kind == PopupKind::AlbumPick {
            self.album_pick = None;
        }
        self.invalidate();
    }

    // ------------------------------------------------------------------
    // Hotkeys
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
                    log::info(&format!("Global hotkey {} registered.", hk.display()));
                }
                Err(e) => {
                    let msg = format!(
                        "Hotkey {} could not be registered (already in use?): {e}",
                        hk.display()
                    );
                    // A key already held by another process is only logged;
                    // it must not hide the real capture/encoder status.
                    log::warn(&msg);
                }
            }
        }
    }

    /// Unregisters all old hotkeys and registers each wanted hotkey on its
    /// own. A hotkey that is already in use is skipped with a warning; the
    /// other hotkeys and the settings still apply. Returns the failed hotkeys.
    fn register_tolerant(&mut self, new_set: &[(i32, Hotkey)]) -> Vec<Hotkey> {
        for (id, _) in self.hotkeys.drain(..) {
            unsafe {
                let _ = UnregisterHotKey(self.hwnd, id);
            }
        }
        let mut failed = Vec::new();
        for (id, hk) in new_set {
            match unsafe {
                RegisterHotKey(
                    self.hwnd,
                    *id,
                    HOT_KEY_MODIFIERS(hk.modifiers | MOD_NOREPEAT.0),
                    hk.vk,
                )
            } {
                Ok(()) => {
                    self.hotkeys.push((*id, *hk));
                    log::info(&format!("Global hotkey {} registered.", hk.display()));
                }
                Err(e) => {
                    log::warn(&format!(
                        "Hotkey {} could not be registered (already in use?): {e}",
                        hk.display()
                    ));
                    failed.push(*hk);
                }
            }
        }
        failed
    }

    /// Unregisters one hotkey ID, leaving all other hotkeys registered.
    fn unregister_one(&mut self, id: i32) {
        if self.hotkeys.iter().any(|(i, _)| *i == id) {
            unsafe {
                let _ = UnregisterHotKey(self.hwnd, id);
            }
            self.hotkeys.retain(|(i, _)| *i != id);
        }
    }

    /// Registers one hotkey ID, leaving all other hotkeys registered.
    fn register_one(&mut self, id: i32, hk: Hotkey) -> Result<()> {
        unsafe {
            RegisterHotKey(
                self.hwnd,
                id,
                HOT_KEY_MODIFIERS(hk.modifiers | MOD_NOREPEAT.0),
                hk.vk,
            )
        }
        .map_err(|e| {
            log::warn(&format!(
                "Hotkey {} could not be registered: {e}",
                hk.display()
            ));
            anyhow!(
                "Hotkey {} is already in use by another app.",
                hk.display()
            )
        })?;
        self.hotkeys.retain(|(i, _)| *i != id);
        self.hotkeys.push((id, hk));
        Ok(())
    }

    fn start_hotkey_capture(&mut self, target: HotkeyTarget) {
        if self.hotkey_target.is_some() {
            return;
        }
        // Only this field's old hotkey is released. Other hotkeys stay active.
        if let Some(id) = hotkey_target_id(target) {
            self.unregister_one(id);
        }
        self.hotkey_target = Some(target);
        self.notice = None;
        self.invalidate();
    }

    fn cancel_hotkey_capture(&mut self) {
        let Some(target) = self.hotkey_target.take() else {
            return;
        };
        if let Some(id) = hotkey_target_id(target) {
            if let Some(old) = configured_hotkey(&self.config, target) {
                if let Err(e) = self.register_one(id, old) {
                    self.set_notice(format!("{e}"));
                }
            }
        }
        self.invalidate();
    }

    /// Esc during capture: clears only this field's hotkey ("not set"). The
    /// field's old hotkey was released on capture start; all other hotkeys are
    /// left untouched and are not registered again.
    fn clear_hotkey_capture(&mut self) {
        let Some(target) = self.hotkey_target else {
            return;
        };
        let mut cfg = self.config.clone();
        match target {
            HotkeyTarget::Main => cfg.hotkey.clear(),
            HotkeyTarget::Extra(i) => {
                if let Some(e) = cfg.extra_hotkeys.get_mut(i) {
                    e.key.clear();
                } else {
                    self.cancel_hotkey_capture();
                    return;
                }
            }
            HotkeyTarget::Screenshot => cfg.screenshot_hotkey.clear(),
            HotkeyTarget::Long => cfg.long_hotkey.clear(),
            HotkeyTarget::Bookmark => cfg.bookmark_hotkey.clear(),
            HotkeyTarget::GameToggle => cfg.game_toggle_hotkey.clear(),
            HotkeyTarget::Ptt => cfg.ptt_hotkey.clear(),
        }
        cfg.sanitize();
        if let Some(id) = hotkey_target_id(target) {
            self.unregister_one(id);
        }
        self.hotkey_target = None;
        self.config = cfg;
        self.save_config();
        self.sync_engine_config();
        self.notice = None;
        self.update_tray_tip();
        if matches!(target, HotkeyTarget::Ptt) {
            log::info("Push to talk key reset to default (V).");
        } else {
            log::info(&format!("Hotkey cleared for {}.", target.label()));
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
            HotkeyTarget::Ptt => cfg.ptt_hotkey = display.clone(),
        }
        cfg.sanitize();
        if matches!(target, HotkeyTarget::Ptt) {
            // Push to talk is a single key and must not collide with a clip,
            // screenshot, bookmark or recording hotkey.
            let conflict = desired_hotkeys(&cfg).iter().any(|(_, h)| {
                h.vk == combo.vk && (h.modifiers == 0 || combo.modifiers == 0)
            });
            if conflict {
                self.cancel_hotkey_capture();
                self.set_notice(format!("Hotkey {} is already in use.", display));
                return;
            }
            self.hotkey_target = None;
            self.config = cfg;
            self.save_config();
            self.sync_engine_config();
            self.notice = None;
            self.update_tray_tip();
            log::info(&format!("Push to talk key set to {}.", display));
            self.invalidate();
            return;
        }
        let desired = desired_hotkeys(&cfg);
        if desired.iter().filter(|(_, h)| *h == combo).count() > 1 {
            self.cancel_hotkey_capture();
            self.set_notice(format!("Hotkey {} is already in use.", display));
            return;
        }
        let Some(id) = hotkey_target_id(target) else {
            self.cancel_hotkey_capture();
            return;
        };
        match self.register_one(id, combo) {
            Ok(()) => {
                self.hotkey_target = None;
                self.config = cfg;
                self.save_config();
                self.sync_engine_config();
                self.notice = None;
                self.update_tray_tip();
                log::info(&format!(
                    "Hotkey {} registered for {}.",
                    display,
                    target.label()
                ));
                self.invalidate();
            }
            Err(e) => {
                self.hotkey_target = None;
                // Only this field keeps its old value; other hotkeys were
                // never changed or released.
                if let Some(old) = configured_hotkey(&self.config, target) {
                    if let Err(re) = self.register_one(id, old) {
                        log::warn(&format!("Could not restore old hotkey: {re}"));
                    }
                }
                self.set_notice(format!("{e}"));
                self.invalidate();
            }
        }
    }

    // ------------------------------------------------------------------
    // Keyboard
    // ------------------------------------------------------------------

    fn on_keydown(&mut self, vk: u32) {
        if self.hotkey_target.is_some() {
            if vk == VK_ESCAPE.0 as u32 {
                self.clear_hotkey_capture();
                return;
            }
            if is_modifier_vk(vk) {
                return;
            }
            if self.hotkey_target == Some(HotkeyTarget::Ptt) {
                if let Some(key_vk) = crate::config::ptt_key_from_vk(vk) {
                    self.commit_hotkey(Hotkey { modifiers: 0, vk: key_vk });
                }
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
                // Ignore unknown/invalid keys (e.g. VK_PACKET 0xE7) silently;
                // keep waiting for a supported key, Esc clears.
                return;
            };
            self.commit_hotkey(combo);
            return;
        }

        // F11: fullscreen on/off (works in every view).
        if vk == 0x7A {
            self.toggle_fullscreen();
            return;
        }
        // Esc: leave fullscreen, cancel inputs, close popups, leave player.
        if vk == 0x1B {
            if self.confirm_delete.is_some() {
                self.confirm_delete = None;
                self.invalidate();
                return;
            }
            if self.confirm_remove.is_some() {
                self.confirm_remove = None;
                self.invalidate();
                return;
            }
            if self.tag_edit.is_some() {
                self.close_tag_edit();
                return;
            }
            if self.album_modal.is_some() {
                self.album_modal = None;
                self.invalidate();
                return;
            }
            if self.rename.is_some() {
                self.rename = None;
                self.invalidate();
                return;
            }
            if self.popup.is_some() {
                self.popup = None;
                self.invalidate();
                return;
            }
            if self.ctx_menu.is_some() {
                self.ctx_menu = None;
                self.invalidate();
                return;
            }
            if self.share_menu.is_some() {
                self.share_menu = None;
                self.invalidate();
                return;
            }
            if self.fullscreen {
                self.toggle_fullscreen();
                return;
            }
            if self.settings_search_focus {
                self.settings_search_focus = false;
                self.invalidate();
                return;
            }
            if self.search_focus {
                self.search_focus = false;
                self.invalidate();
                return;
            }
            if self.view == View::Settings {
                // Same as the back arrow. Hotkey capture, popups and the
                // settings search field were already handled above.
                self.view = View::Main;
                self.invalidate();
                return;
            }
            if self.view == View::Main && !self.selected_clips.is_empty() {
                self.clear_selection();
                return;
            }
            if self.view == View::Player {
                if let Some(ed) = self.editor.as_mut() {
                    if ed.text_active {
                        ed.text_active = false;
                        self.invalidate();
                        return;
                    }
                    self.close_editor();
                    return;
                }
                self.close_player();
            }
            return;
        }
        // Delete confirmation: Enter/Space choose the default Cancel.
        if self.confirm_delete.is_some() {
            if vk == 0x0D || vk == 0x20 {
                self.confirm_delete = None;
                self.invalidate();
            }
            return;
        }
        // Confirm dialog: Enter or Space confirms (Esc cancels above).
        if self.confirm_remove.is_some() {
            if vk == 0x0D || vk == 0x20 {
                self.confirm_remove_dir();
            }
            return;
        }
        // Context menu: Up/Down moves the highlight, Enter/Space runs it.
        if self.ctx_menu.is_some() && self.view == View::Main {
            let n = compute(self)
                .main
                .ctx
                .as_ref()
                .map(|c| c.items.len())
                .unwrap_or(0);
            if n == 0 {
                self.ctx_menu = None;
                self.invalidate();
                return;
            }
            match vk {
                0x26 => {
                    if let Some(m) = self.ctx_menu.as_mut() {
                        let f = m.focus.unwrap_or(0);
                        m.focus = Some(if f == 0 { n - 1 } else { f - 1 });
                    }
                    self.invalidate();
                    return;
                }
                0x28 => {
                    if let Some(m) = self.ctx_menu.as_mut() {
                        let f = m.focus.unwrap_or(0);
                        m.focus = Some((f + 1) % n);
                    }
                    self.invalidate();
                    return;
                }
                0x0D | 0x20 => {
                    let Some(m) = self.ctx_menu.take() else { return; };
                    let fi = m.focus.unwrap_or(0).min(n.saturating_sub(1));
                    let l = compute(self);
                    let act = l
                        .main
                        .ctx
                        .as_ref()
                        .and_then(|c| c.items.get(fi))
                        .map(|(_, a, _)| *a);
                    let (ax, ay) = l
                        .main
                        .ctx
                        .as_ref()
                        .map(|c| (c.panel.x + 8.0, c.panel.y + 8.0))
                        .unwrap_or((m.x, m.y));
                    self.run_ctx_action(m.index, act, ax, ay);
                    self.invalidate();
                    return;
                }
                _ => {}
            }
        }
        // Text inputs
        if self.rename.is_some()
            || self.tag_edit.is_some()
            || self.album_modal.is_some()
            || self.search_focus
            || self.settings_search_focus
        {
            match vk {
                0x08 => {
                    // Backspace
                    if let Some(r) = self.rename.as_mut() {
                        r.buffer.pop();
                    } else if let Some(t) = self.tag_edit.as_mut() {
                        t.buffer.pop();
                    } else if let Some(a) = self.album_modal.as_mut() {
                        a.buffer.pop();
                    } else if self.settings_search_focus {
                        self.settings_search.pop();
                    } else if self.search_focus {
                        self.search.pop();
                        self.selected_clips.clear();
                        self.refresh_shown();
                    }
                    self.invalidate();
                    return;
                }
                0x0D => {
                    // Enter
                    if self.rename.is_some() {
                        self.commit_rename();
                    } else if self.tag_edit.is_some() {
                        self.commit_tag_buffer();
                    } else if self.album_modal.is_some() {
                        self.commit_album_modal();
                    }
                    return;
                }
                _ => {}
            }
        }
        // Library keyboard control: Tab moves the focus (cards, then the
        // selection bar), arrows move between cards, Space toggles the
        // checkbox, Enter opens, Ctrl+A selects all visible clips, Delete
        // deletes the selection and the menu key opens the card menu.
        if self.view == View::Main
            && self.rename.is_none()
            && self.tag_edit.is_none()
            && self.album_modal.is_none()
            && !self.search_focus
            && self.popup.is_none()
            && self.ctx_menu.is_none()
            && self.share_menu.is_none()
        {
            let ctrl = key_down(VK_CONTROL.0);
            let shift = key_down(VK_SHIFT.0);
            if ctrl && vk == 0x41 {
                self.select_all_shown();
                return;
            }
            match vk {
                0x09 => {
                    self.cycle_focus(!shift);
                    return;
                }
                0x26 => {
                    self.move_card_focus(0, -1);
                    return;
                }
                0x28 => {
                    self.move_card_focus(0, 1);
                    return;
                }
                0x25 => {
                    self.move_card_focus(-1, 0);
                    return;
                }
                0x27 => {
                    self.move_card_focus(1, 0);
                    return;
                }
                0x20 | 0x0D => {
                    match self.kb_focus.clone() {
                        Some(KbFocus::Card(path)) => {
                            if vk == 0x20 {
                                if self.selected_clips.contains(&path) {
                                    self.selected_clips.remove(&path);
                                } else {
                                    self.selected_clips.insert(path);
                                }
                                self.invalidate();
                            } else if let Some(index) = self
                                .clips
                                .iter()
                                .position(|c| c.path == path)
                            {
                                self.open_clip(index);
                            }
                        }
                        Some(KbFocus::Bulk(act)) => self.perform_bulk(act),
                        None => {}
                    }
                    return;
                }
                0x2E => {
                    if !self.selected_clips.is_empty() {
                        self.perform_bulk(BulkAct::Delete);
                        return;
                    }
                }
                0x5D => {
                    self.open_ctx_from_keyboard();
                    return;
                }
                0x79 if shift => {
                    self.open_ctx_from_keyboard();
                    return;
                }
                _ => {}
            }
        }
        if self.view == View::Player && self.editor.is_some() {
            let shift = key_down(VK_SHIFT.0);
            if vk == 0x20 && self.editor.as_ref().is_some_and(|e| e.text_active) {
                // Space types a space in the text field.
                return;
            }
            match vk {
                0x20 => self.editor_toggle_play(),
                0x25 => self.editor_arrow(-1.0, 0.0, shift),
                0x27 => self.editor_arrow(1.0, 0.0, shift),
                0x26 => self.editor_arrow(0.0, -1.0, shift),
                0x28 => self.editor_arrow(0.0, 1.0, shift),
                0x08 => {
                    if let Some(ed) = self.editor.as_mut() {
                        if ed.text_active {
                            ed.options.text.pop();
                            self.invalidate();
                        }
                    }
                    return;
                }
                0x0D => {
                    if let Some(ed) = self.editor.as_mut() {
                        ed.text_active = false;
                        self.invalidate();
                    }
                    return;
                }
                _ => {}
            }
            return;
        }
        if self.view == View::Player && self.share_menu.is_none() {
            if self.photo.is_some() {
                match vk {
                    0x25 => self.photo_step(-1),
                    0x27 => self.photo_step(1),
                    _ => {}
                }
            } else {
                match vk {
                    0x20 => {
                        // Space: play/pause
                        if let Some(p) = &self.player {
                            p.toggle();
                        }
                        self.invalidate();
                    }
                    0x25 => self.player_step(-5.0),
                    0x27 => self.player_step(5.0),
                    _ => {}
                }
            }
        }
    }

    fn on_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        if let Some(ed) = self.editor.as_mut() {
            if ed.text_active && ch.is_ascii() {
                if ed.options.text.chars().count() < 40 {
                    ed.options.text.push(ch);
                }
                self.invalidate();
            }
            return;
        }
        if self.tag_edit.is_some() {
            if ch == ',' {
                self.commit_tag_buffer();
            } else if let Some(t) = self.tag_edit.as_mut() {
                if t.buffer.chars().count() < 60 {
                    t.buffer.push(ch);
                }
                self.invalidate();
            }
            return;
        }
        if let Some(a) = self.album_modal.as_mut() {
            if a.buffer.chars().count() < 60 {
                a.buffer.push(ch);
            }
            self.invalidate();
            return;
        }
        if let Some(r) = self.rename.as_mut() {
            if r.buffer.chars().count() < 120 {
                r.buffer.push(ch);
            }
            self.invalidate();
            return;
        }
        if self.settings_search_focus {
            if self.settings_search.chars().count() < 60 {
                self.settings_search.push(ch);
            }
            self.invalidate();
            return;
        }
        if self.search_focus && self.search.chars().count() < 80 {
            self.search.push(ch);
            self.selected_clips.clear();
            self.refresh_shown();
            self.gallery_scroll = 0.0;
            self.invalidate();
        }
    }

    fn focus_list(&self) -> Vec<KbFocus> {
        let mut out = Vec::new();
        for &i in &self.shown {
            if let Some(c) = self.clips.get(i) {
                out.push(KbFocus::Card(c.path.clone()));
            }
        }
        if !self.selected_clips.is_empty() {
            for act in [
                BulkAct::SelectAll,
                BulkAct::AddToAlbum,
                BulkAct::Favourite,
                BulkAct::Delete,
                BulkAct::Clear,
            ] {
                out.push(KbFocus::Bulk(act));
            }
        }
        out
    }

    fn ensure_focus_visible(&mut self) {
        let Some(KbFocus::Card(path)) = self.kb_focus.clone() else {
            return;
        };
        let l = compute(self);
        let area = l.main.cards_area;
        let Some(card) = l
            .main
            .cards
            .iter()
            .find(|c| self.clips.get(c.index).is_some_and(|cl| cl.path == path))
        else {
            return;
        };
        if card.rect.y < area.y {
            self.gallery_scroll = (self.gallery_scroll - (area.y - card.rect.y)).max(0.0);
        } else if card.rect.bottom() > area.bottom() {
            self.gallery_scroll =
                (self.gallery_scroll + (card.rect.bottom() - area.bottom())).min(l.main.max_scroll);
        }
        self.invalidate();
    }

    fn cycle_focus(&mut self, forward: bool) {
        let list = self.focus_list();
        if list.is_empty() {
            self.kb_focus = None;
            return;
        }
        let cur = self
            .kb_focus
            .as_ref()
            .and_then(|f| list.iter().position(|x| x == f));
        let idx = match (cur, forward) {
            (Some(i), true) => (i + 1) % list.len(),
            (Some(i), false) => (i + list.len() - 1) % list.len(),
            (None, true) => 0,
            (None, false) => list.len() - 1,
        };
        self.kb_focus = Some(list[idx].clone());
        self.ensure_focus_visible();
        self.invalidate();
    }

    fn move_card_focus(&mut self, dx: isize, dy: isize) {
        let Some(KbFocus::Card(path)) = self.kb_focus.clone() else {
            return;
        };
        let l = compute(self);
        let n = l.main.cards.len();
        if n == 0 {
            return;
        }
        let Some(pos) = l
            .main
            .cards
            .iter()
            .position(|c| self.clips.get(c.index).is_some_and(|cl| cl.path == path))
        else {
            return;
        };
        let cols = if n <= 1 {
            1
        } else {
            l.main
                .cards
                .iter()
                .position(|c| (c.rect.y - l.main.cards[0].rect.y).abs() > 1.0)
                .unwrap_or(n)
        };
        let row = (pos / cols) as isize;
        let col = (pos % cols) as isize;
        let nrow = (row + dy).max(0);
        let ncol = (col + dx).max(0);
        let mut target = nrow as usize * cols + ncol as usize;
        if target >= n {
            if dx != 0 || dy <= 0 {
                return;
            }
            target = n - 1;
        }
        if let Some(idx) = l.main.cards.get(target).map(|c| c.index) {
            if let Some(c) = self.clips.get(idx) {
                self.kb_focus = Some(KbFocus::Card(c.path.clone()));
                self.ensure_focus_visible();
                self.invalidate();
            }
        }
    }

    fn open_ctx_from_keyboard(&mut self) {
        let Some(KbFocus::Card(path)) = self.kb_focus.clone() else {
            return;
        };
        let l = compute(self);
        if let Some(card) = l
            .main
            .cards
            .iter()
            .find(|c| self.clips.get(c.index).is_some_and(|cl| cl.path == path))
        {
            self.ctx_menu = Some(CtxMenu {
                index: card.index,
                x: card.more.x,
                y: card.more.bottom() + 2.0 * self.scale,
                focus: Some(0),
            });
            self.invalidate();
        }
    }

    // ------------------------------------------------------------------
    // Fullscreen
    // ------------------------------------------------------------------

    fn toggle_fullscreen(&mut self) {
        unsafe {
            if !self.fullscreen {
                let mut wp = WINDOWPLACEMENT {
                    length: size_of::<WINDOWPLACEMENT>() as u32,
                    ..Default::default()
                };
                if GetWindowPlacement(self.hwnd, &mut wp).is_ok() {
                    self.saved_placement = Some(wp);
                }
                let monitor = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
                let mut mi = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(monitor, &mut mi).as_bool() {
                    // A maximized window keeps its work-area size even with
                    // WS_POPUP; un-maximize first (placement is already saved).
                    if IsZoomed(self.hwnd).as_bool() {
                        let _ = ShowWindow(self.hwnd, SW_RESTORE);
                    }
                    let style = GetWindowLongPtrW(self.hwnd, GWL_STYLE);
                    let new_style = (style & !(WS_OVERLAPPEDWINDOW.0 as isize))
                        | WS_POPUP.0 as isize
                        | WS_VISIBLE.0 as isize;
                    SetWindowLongPtrW(self.hwnd, GWL_STYLE, new_style);
                    let r = mi.rcMonitor;
                    let _ = SetWindowPos(
                        self.hwnd,
                        HWND_TOP,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_FRAMECHANGED | SWP_NOOWNERZORDER,
                    );
                    self.fullscreen = true;
                }
            } else {
                let style = GetWindowLongPtrW(self.hwnd, GWL_STYLE);
                let new_style = (style & !(WS_POPUP.0 as isize))
                    | WS_OVERLAPPEDWINDOW.0 as isize;
                SetWindowLongPtrW(self.hwnd, GWL_STYLE, new_style);
                if let Some(wp) = self.saved_placement.take() {
                    let _ = SetWindowPlacement(self.hwnd, &wp);
                } else {
                    let _ = ShowWindow(self.hwnd, SW_RESTORE);
                }
                let _ = SetWindowPos(
                    self.hwnd,
                    HWND::default(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
                self.fullscreen = false;
            }
        }
        self.resize_renderer();
    }

    // ------------------------------------------------------------------
    // Mouse
    // ------------------------------------------------------------------

    fn drag_slider_to(&mut self, kind: SliderId, mx: f32) {
        let l = compute(self);
        let mut rect = Rect::default();
        for wd in &l.settings.widgets {
            if wd.act == Some(Act::Slider(kind)) {
                let r = wd.rect;
                rect = Rect::new(r.x, r.y + 22.0 * self.scale, r.w, 24.0 * self.scale);
            }
        }
        if rect.w <= 1.0 {
            return;
        }
        let frac = slider_fraction(rect, self.scale, mx);
        let live = false;
        match kind {
            SliderId::MainClip => {
                let v = (crate::config::MIN_CLIP_SECONDS as f32
                    + frac
                        * (crate::config::MAX_CLIP_SECONDS - crate::config::MIN_CLIP_SECONDS) as f32)
                    .round() as u32;
                self.apply_local(live, |c| c.clip_seconds = v);
            }
            SliderId::ExtraClip(i) => {
                let v = (crate::config::MIN_CLIP_SECONDS as f32
                    + frac
                        * (crate::config::MAX_CLIP_SECONDS - crate::config::MIN_CLIP_SECONDS) as f32)
                    .round() as u32;
                self.apply_local(live, |c| {
                    if let Some(e) = c.extra_hotkeys.get_mut(i) {
                        e.seconds = v;
                    }
                });
            }
            SliderId::Bitrate => {
                let raw = MIN_BITRATE_KBPS as f32
                    + frac * (MAX_BITRATE_KBPS - MIN_BITRATE_KBPS) as f32;
                let v = (((raw / 100.0).round() * 100.0) as u32)
                    .clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS);
                self.apply_local(false, |c| {
                    c.bitrate_kbps = v;
                    c.active_profile = "custom".to_string();
                });
            }
            SliderId::AudioBitrate => {
                let v = (MIN_AUDIO_BITRATE_KBPS as f32
                    + frac * (MAX_AUDIO_BITRATE_KBPS - MIN_AUDIO_BITRATE_KBPS) as f32)
                    .round() as u32;
                self.apply_local(false, |c| c.audio_bitrate_kbps = v);
            }
            SliderId::Buffer => {
                let raw = MIN_BUFFER_MB as f32 + frac * (MAX_BUFFER_MB - MIN_BUFFER_MB) as f32;
                let v = (((raw / 16.0).round() * 16.0) as u32).clamp(MIN_BUFFER_MB, MAX_BUFFER_MB);
                self.apply_local(false, |c| c.buffer_mb = v);
            }
            SliderId::StorageLimit => {
                let v = (1.0 + frac * 499.0).round().clamp(1.0, 500.0) as u32;
                self.apply_local(false, |c| c.storage_limit_gb = v);
            }
        }
    }

    fn open_clip(&mut self, index: usize) {
        let Some(clip) = self.clips.get(index).cloned() else {
            return;
        };
        if !clip.path.is_file() {
            // The file is gone: clean the library and cards right away.
            self.reload_gallery();
            return;
        }
        if clip.kind == MediaKind::Photo {
            self.open_photo(&clip.path);
            return;
        }
        let paths = Self::clip_paths(&clip);
        self.open_player_parts(&paths, &clip.path);
    }

    /// Opens the small share menu at the share button of a clip.
    fn open_share_menu(&mut self, path: PathBuf, anchor: Rect) {
        self.ctx_menu = None;
        self.search_focus = false;
        self.share_menu = Some(ShareMenu { path, anchor });
        self.invalidate();
    }

    fn handle_share_click(&mut self, x: f32, y: f32) {
        let l = compute(self);
        let mut action = None;
        if let Some(sh) = &l.share {
            for (_, act, rect) in &sh.items {
                if rect.contains(x, y) {
                    action = Some(*act);
                    break;
                }
            }
        }
        let Some(menu) = self.share_menu.take() else { return };
        if let Some(act) = action {
            self.run_share_action(&menu.path, act);
        }
        self.invalidate();
    }

    /// Copies the clip file (CF_HDROP, a file, not a path text) to the
    /// clipboard and then opens the chosen target or confirms the copy.
    fn run_share_action(&mut self, path: &Path, act: ShareAct) {
        if let Err(e) = copy_file_to_clipboard(self.hwnd, path) {
            log::warn(&format!(
                "Share: could not copy {} to the clipboard: {e:#}",
                path.display()
            ));
            self.set_notice("Could not copy the clip file to the clipboard.");
            return;
        }
        log::info(&format!(
            "Share: clip file copied to the clipboard: {}",
            path.display()
        ));
        let msg = match act {
            ShareAct::Copy => "Clip file copied to the clipboard.".to_string(),
            ShareAct::Discord => {
                if self.open_discord() {
                    "Clip file copied. Paste it in Discord (Ctrl+V).".to_string()
                } else {
                    "Clip file copied. Discord was not found.".to_string()
                }
            }
            ShareAct::WhatsApp => match whatsapp_target() {
                ShareTarget::App(exe) => {
                    if self.shell_execute(&exe, "") {
                        "Clip file copied. WhatsApp opened: paste it in a chat (Ctrl+V).".to_string()
                    } else {
                        "Clip file copied. WhatsApp could not be opened.".to_string()
                    }
                }
                ShareTarget::Web => {
                    self.shell_open_url("https://web.whatsapp.com/");
                    "Clip file copied. WhatsApp Web opened: send the file with the attach button."
                        .to_string()
                }
            },
        };
        log::info(&format!("Share: {msg}"));
        self.notice = Some(msg.clone());
        if self.config.toast {
            if let Some(t) = self.toast.as_mut() {
                t.show(&msg, &self.config.toast_position);
            }
        }
    }

    fn shell_execute(&mut self, exe: &Path, params: &str) -> bool {
        let exe_w = to_wide(&exe.to_string_lossy());
        let params_w = to_wide(params);
        let res = unsafe {
            ShellExecuteW(
                self.hwnd,
                w!("open"),
                PCWSTR(exe_w.as_ptr()),
                PCWSTR(params_w.as_ptr()),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        res.0 as isize > 32
    }

    /// Starts the Discord desktop app when it is installed. Update.exe starts
    /// Discord even when it already runs. Returns false when not installed.
    fn open_discord(&mut self) -> bool {
        let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) else {
            return false;
        };
        for (dir, exe) in [
            ("Discord", "Discord.exe"),
            ("DiscordPTB", "DiscordPTB.exe"),
            ("DiscordCanary", "DiscordCanary.exe"),
        ] {
            let update = local.join(dir).join("Update.exe");
            if update.exists() {
                let params = format!("--processStart {exe}");
                if self.shell_execute(&update, &params) {
                    log::info(&format!("Share: Discord started via {}", update.display()));
                    return true;
                }
            }
        }
        false
    }

    fn handle_ctx_click(&mut self, x: f32, y: f32) {
        let l = compute(self);
        let Some(ctx) = &l.main.ctx else {
            self.ctx_menu = None;
            return;
        };
        let mut action = None;
        for (_, act, rect) in &ctx.items {
            if rect.contains(x, y) {
                action = Some(*act);
                break;
            }
        }
        let Some(index) = self.ctx_menu.as_ref().map(|m| m.index) else {
            return;
        };
        self.ctx_menu = None;
        self.run_ctx_action(index, action, x, y);
        self.invalidate();
    }

    /// Runs one context menu action for the card at `index`. Used by mouse
    /// clicks in the menu and by keyboard activation (Enter/Space).
    fn run_ctx_action(&mut self, index: usize, action: Option<CtxAct>, x: f32, y: f32) {
        let Some(clip) = self.clips.get(index).cloned() else {
            return;
        };
        let action_paths = |this: &Self| -> Vec<PathBuf> {
            if this.selected_clips.contains(&clip.path) {
                this.selected_expanded_paths()
            } else {
                Self::clip_paths(&clip)
            }
        };
        match action {
            Some(CtxAct::Play) => self.open_clip(index),
            Some(CtxAct::Folder) => self.reveal_in_explorer(&clip.path),
            Some(CtxAct::CopyPath) => {
                let paths = action_paths(self);
                let text = paths
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("\r\n");
                match copy_to_clipboard(self.hwnd, &text) {
                    Ok(()) => self.notice = Some("Path copied.".to_string()),
                    Err(e) => {
                        log::warn(&format!("Could not copy the path: {e}"));
                        self.set_notice("Could not copy the path.");
                    }
                }
            }
            Some(CtxAct::Rename) => {
                self.rename = Some(RenameState {
                    path: clip.path.clone(),
                    buffer: clip
                        .path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or(&clip.file_name)
                        .to_string(),
                });
            }
            Some(CtxAct::Delete) => self.ask_delete_clip(index),
            Some(CtxAct::AddToAlbum) => {
                let paths = action_paths(self);
                self.open_album_picker(Rect::new(x, y, 1.0, 1.0), paths);
            }
            Some(CtxAct::RemoveFromAlbum) => {
                let paths = action_paths(self);
                self.remove_paths_from_active_album(&paths);
            }
            Some(CtxAct::Edit) => {
                if clip.kind == MediaKind::Photo {
                    return;
                }
                if clip.parts.len() >= 2 {
                    self.set_notice("Trim is not available for sessions.");
                    return;
                }
                self.open_player(&clip.path);
                if self.player.is_some() {
                    self.open_editor(&clip.path);
                }
            }
            Some(CtxAct::EditDisabled | CtxAct::Disabled) => {
                self.set_notice("Trim is not available for sessions.");
            }
            Some(CtxAct::EditTags) => self.open_tag_edit(index),
            None => {}
        }
    }

    // ------------------------------------------------------------------
    // Selection bar and bulk actions
    // ------------------------------------------------------------------

    fn all_selected_favorite(&self) -> bool {
        !self.selected_clips.is_empty()
            && self.selected_clips.iter().all(|p| {
                self.clips
                    .iter()
                    .find(|c| &c.path == p)
                    .is_some_and(|c| self.clip_favorite(c))
            })
    }

    fn clear_selection(&mut self) {
        self.selected_clips.clear();
        if matches!(self.kb_focus, Some(KbFocus::Bulk(_))) {
            self.kb_focus = None;
        }
        self.invalidate();
    }

    fn select_all_shown(&mut self) {
        let paths: Vec<PathBuf> = self
            .shown
            .iter()
            .filter_map(|i| self.clips.get(*i))
            .map(|c| c.path.clone())
            .collect();
        self.selected_clips = paths.into_iter().collect();
        self.invalidate();
    }

    fn perform_bulk(&mut self, act: BulkAct) {
        match act {
            BulkAct::SelectAll => self.select_all_shown(),
            BulkAct::AddToAlbum => {
                let paths = self.selected_expanded_paths();
                if paths.is_empty() {
                    return;
                }
                self.kb_focus = Some(KbFocus::Bulk(BulkAct::AddToAlbum));
                let l = compute(self);
                self.open_album_picker(l.main.sel_album, paths);
            }
            BulkAct::Favourite => {
                let target = !self.all_selected_favorite();
                let clips: Vec<ClipEntry> = self
                    .selected_clips
                    .iter()
                    .filter_map(|p| self.clips.iter().find(|c| &c.path == p).cloned())
                    .collect();
                let mut changed = 0usize;
                for clip in &clips {
                    let mut any = false;
                    if clip.parts.is_empty() {
                        any |= self.favorites.set_clip(&clip.path, &clip.file_name, target);
                    } else {
                        for part in &clip.parts {
                            any |= self.favorites.set_clip(&part.path, &part.file_name, target);
                        }
                    }
                    if any {
                        changed += 1;
                    }
                }
                if let Err(e) = self.favorites.save() {
                    log::warn(&format!("Could not save favorites: {e}"));
                    self.set_notice("Could not save favorites. Try again.");
                } else if changed > 0 {
                    log::info(&format!(
                        "{}: {} clip(s)",
                        if target { "Favorite" } else { "Unfavorite" },
                        changed
                    ));
                }
                self.selected_clips.clear();
                if matches!(self.kb_focus, Some(KbFocus::Bulk(_))) {
                    self.kb_focus = None;
                }
                self.refresh_shown();
                self.invalidate();
            }
            BulkAct::Delete => self.ask_bulk_delete(),
            BulkAct::Clear => self.clear_selection(),
        }
    }

    fn open_delete_confirm(&mut self, state: DeleteConfirmState) {
        self.popup = None;
        self.ctx_menu = None;
        self.confirm_delete = Some(state);
        self.invalidate();
    }

    fn ask_delete_clip(&mut self, index: usize) {
        let Some(clip) = self.clips.get(index).cloned() else {
            return;
        };
        let paths = Self::clip_paths(&clip);
        if paths.is_empty() {
            return;
        }
        self.open_delete_confirm(DeleteConfirmState::Clips { paths, count: 1 });
    }

    fn ask_bulk_delete(&mut self) {
        let selected_primary: Vec<PathBuf> = self.selected_clips.iter().cloned().collect();
        if selected_primary.is_empty() {
            return;
        }
        let mut all_paths: Vec<PathBuf> = Vec::new();
        let mut seen = HashSet::new();
        for path in &selected_primary {
            if let Some(clip) = self.clips.iter().find(|c| &c.path == path).cloned() {
                for p in Self::clip_paths(&clip) {
                    if seen.insert(library::path_key(&p)) {
                        all_paths.push(p);
                    }
                }
            } else if seen.insert(library::path_key(path)) {
                all_paths.push(path.clone());
            }
        }
        if all_paths.is_empty() {
            return;
        }
        self.open_delete_confirm(DeleteConfirmState::Clips {
            paths: all_paths,
            count: selected_primary.len(),
        });
    }

    fn ask_delete_album(&mut self) {
        let Some(name) = self.active_album.clone() else {
            return;
        };
        self.open_delete_confirm(DeleteConfirmState::Album { name });
    }

    fn confirm_delete_now(&mut self) {
        let Some(state) = self.confirm_delete.take() else {
            return;
        };
        match state {
            DeleteConfirmState::Clips { paths, count } => self.delete_paths(&paths, count),
            DeleteConfirmState::Album { name } => self.delete_album_now(&name),
        }
        self.invalidate();
    }

    fn delete_paths(&mut self, all_paths: &[PathBuf], count: usize) {
        let mut failed = 0usize;
        let mut current_gone = false;
        for path in all_paths {
            let file_name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            match storage::delete_file(path, self.config.use_recycle_bin) {
                Ok(()) => {
                    log::info(&format!("Deleted: {}", path.display()));
                    self.library.remove_clip(path);
                    self.favorites.set_clip(path, &file_name, false);
                    thumbs::remove_thumb(path);
                    if self.player_path.as_ref() == Some(path) {
                        current_gone = true;
                    } else if self.player_path.as_ref().is_some_and(|pp| {
                        self.clips
                            .iter()
                            .find(|c| &c.path == pp)
                            .is_some_and(|c| c.parts.iter().any(|p| &p.path == path))
                    }) {
                        current_gone = true;
                    }
                }
                Err(e) => {
                    failed += 1;
                    log::error(&format!("Delete failed: {}: {e}", path.display()));
                }
            }
        }
        self.save_library();
        let _ = self.favorites.save();
        if current_gone {
            self.close_player();
        }
        self.selected_clips.clear();
        if matches!(self.kb_focus, Some(KbFocus::Bulk(_)))
            || matches!(&self.kb_focus, Some(KbFocus::Card(p)) if all_paths.iter().any(|d| d == p))
        {
            self.kb_focus = None;
        }
        self.reload_gallery();
        if count > 0 {
            log::info(&format!("Deleted {count} selected card(s)"));
        }
        self.notice = if failed > 0 {
            if failed == 1 {
                Some("Could not delete this file. It may be open in another app.".to_string())
            } else {
                Some(format!("Could not delete {failed} files. Close any app that uses them and try again."))
            }
        } else if count > 0 {
            Some(format!("Deleted {count} item(s)."))
        } else {
            None
        };
    }

    fn commit_rename(&mut self) {
        let Some(state) = self.rename.take() else {
            return;
        };
        // The dialog shows and edits only the name without the extension.
        let raw = state.buffer.trim().to_string();
        // Do not silently drop characters Windows forbids: say what is wrong
        // and keep the dialog open with the typed text.
        let bad = invalid_name_chars(&raw);
        if !bad.is_empty() {
            log::info(&format!(
                "Rename rejected: not allowed characters in '{raw}'"
            ));
            self.rename = Some(state);
            self.set_notice(&invalid_name_notice(&bad));
            return;
        }
        let mut name: String = raw.chars().collect();
        name = name.trim_matches(['.', ' ']).to_string();
        let old_ext = state
            .path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_string();
        // If the user typed the extension again, strip it so it is not added twice.
        if !old_ext.is_empty() {
            let suffix = format!(".{old_ext}");
            if name.len() > suffix.len() && name.to_ascii_lowercase().ends_with(&suffix.to_ascii_lowercase()) {
                name = name[..name.len() - suffix.len()].trim_end_matches(['.', ' ']).to_string();
            }
        }
        if name.is_empty() {
            self.rename = Some(state);
            self.set_notice("The name must not be empty.");
            return;
        }
        let file_name = if old_ext.is_empty() {
            name
        } else {
            format!("{name}.{old_ext}")
        };
        let Some(parent) = state.path.parent() else {
            return;
        };
        let target = parent.join(&file_name);
        if target == state.path {
            self.invalidate();
            return;
        }
        // Windows paths are case-insensitive: renaming clip.mp4 to Clip.mp4
        // finds the same file with exists(), so only another file conflicts.
        let same_file = library::path_key(&target) == library::path_key(&state.path);
        if !same_file && target.exists() {
            self.set_notice("A file with this name already exists.");
            self.invalidate();
            return;
        }
        let old_name = state
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let new_name = target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let was_fav = !old_name.is_empty() && self.favorites.contains_clip(&state.path, &old_name);
        match fs::rename(&state.path, &target) {
            Ok(()) => {
                let old_thumb = thumbs::thumb_path_for(&state.path);
                let new_thumb = thumbs::thumb_path_for(&target);
                if old_thumb.is_file() {
                    let _ = fs::rename(&old_thumb, &new_thumb);
                }
                log::info(&format!(
                    "Renamed: {} -> {}",
                    state.path.display(),
                    target.display()
                ));
                self.library.rename_clip(&state.path, &target);
                self.save_library();
                // Favorites are keyed by the full path: move the entry along.
                if was_fav && !new_name.is_empty() {
                    self.favorites.set_clip(&state.path, &old_name, false);
                    self.favorites.set_clip(&target, &new_name, true);
                    if let Err(e) = self.favorites.save() {
                        log::warn(&format!("Could not save favorites: {e}"));
                    }
                }
                self.selected_clips.remove(&state.path);
                if matches!(&self.kb_focus, Some(KbFocus::Card(p)) if p == &state.path) {
                    self.kb_focus = Some(KbFocus::Card(target.clone()));
                }
                if self.player_path.as_ref() == Some(&state.path) {
                    self.player_path = Some(target.clone());
                    self.close_player();
                }
                self.notice = None;
                self.reload_gallery();
            }
            Err(e) => {
                log::warn(&format!("Rename failed: {e}"));
                self.set_notice("Could not rename the file. Close any app that uses it and try again.");
            }
        }
        self.invalidate();
    }

    fn on_right_click(&mut self, x: f32, y: f32) {
        self.share_menu = None;
        if self.popup.is_some()
            || self.rename.is_some()
            || self.tag_edit.is_some()
            || self.album_modal.is_some()
        {
            return;
        }
        if self.view == View::Main {
            let l = compute(self);
            if let Some(card) = l
                .main
                .cards
                .iter()
                .find(|c| c.rect.contains(x, y) && c.rect.bottom() > l.main.cards_area.y && c.rect.y < l.main.cards_area.bottom())
            {
                if l.main.cards_area.contains(x, y) {
                    self.ctx_menu = Some(CtxMenu {
                        index: card.index,
                        x,
                        y,
                        focus: None,
                    });
                    self.search_focus = false;
                    self.invalidate();
                    return;
                }
            }
        }
        self.ctx_menu = None;
        self.invalidate();
    }

    fn on_mouse_down(&mut self, x: f32, y: f32, shift: bool) {
        self.mouse = (x, y);
        self.mouse_down = true;
        let l = compute(self);

        // Delete confirmation is modal.
        if self.confirm_delete.is_some() {
            if let Some(dm) = l.main.confirm_delete {
                if dm.ok.contains(x, y) {
                    self.confirm_delete_now();
                } else if dm.cancel.contains(x, y) {
                    self.confirm_delete = None;
                    self.invalidate();
                }
            }
            return;
        }
        // Remove-folder confirmation is modal.
        if self.confirm_remove.is_some() {
            if let Some(cm) = l.main.confirm_remove {
                if cm.ok.contains(x, y) {
                    self.confirm_remove_dir();
                } else if cm.cancel.contains(x, y) {
                    self.confirm_remove = None;
                    self.invalidate();
                }
            }
            return;
        }
        // Edit tags dialog is modal.
        if self.tag_edit.is_some() {
            if let Some(te) = l.main.tag_edit.clone() {
                if te.ok.contains(x, y) {
                    self.close_tag_edit();
                } else if te.cancel.contains(x, y) {
                    self.tag_edit = None;
                    self.invalidate();
                } else if let Some((tag, _)) = te.chips.iter().find(|(_, r)| r.contains(x, y)) {
                    let tag = tag.clone();
                    self.remove_tag_in_edit(&tag);
                } else if let Some((tag, _)) = te.suggestions.iter().find(|(_, r)| r.contains(x, y)) {
                    let tag = tag.clone();
                    self.add_tag_to_edit(&tag);
                }
            }
            return;
        }
        // Album name dialog is modal.
        if self.album_modal.is_some() {
            if let Some(am) = l.main.album_modal {
                if am.ok.contains(x, y) {
                    self.commit_album_modal();
                } else if am.cancel.contains(x, y) {
                    self.album_modal = None;
                    self.invalidate();
                }
            }
            return;
        }
        // Rename dialog is modal.
        if self.rename.is_some() {
            if let Some(rm) = &l.main.rename {
                if rm.ok.contains(x, y) {
                    self.commit_rename();
                } else if rm.cancel.contains(x, y) {
                    self.rename = None;
                    self.invalidate();
                }
            }
            return;
        }
        if self.popup.is_some() {
            self.handle_popup_click(x, y);
            return;
        }
        if self.ctx_menu.is_some() {
            self.handle_ctx_click(x, y);
            return;
        }
        if self.share_menu.is_some() {
            self.handle_share_click(x, y);
            return;
        }
        match self.view {
            View::Settings => self.mouse_down_settings(&l, x, y),
            View::Player => self.mouse_down_player(&l, x, y),
            View::Main => self.mouse_down_main(&l, x, y, shift),
        }
    }

    fn mouse_down_main(&mut self, l: &Layout, x: f32, y: f32, shift: bool) {
        let m = &l.main;
        // Sidebar
        if m.logo.contains(x, y) {
            if shift {
                self.open_settings(Section::Updates);
            }
            return;
        }
        if m.nav_library.contains(x, y) {
            self.tab = Tab::Library;
            self.active_album = None;
            self.selected_clips.clear();
            self.kb_focus = None;
            self.gallery_scroll = 0.0;
            self.refresh_shown();
            self.invalidate();
            return;
        }
        if m.nav_favorites.contains(x, y) {
            self.tab = Tab::Favorites;
            self.selected_clips.clear();
            self.kb_focus = None;
            self.gallery_scroll = 0.0;
            self.refresh_shown();
            self.invalidate();
            return;
        }
        if m.new_album.contains(x, y) {
            self.open_new_album(Vec::new());
            return;
        }
        if let Some(row) = m.album_rows.iter().find(|r| r.rect.contains(x, y)).cloned() {
            self.tab = Tab::Library;
            self.filter = Filter::All;
            self.active_album = if row.is_all {
                None
            } else {
                Some(row.name.clone())
            };
            self.selected_clips.clear();
            self.kb_focus = None;
            self.gallery_scroll = 0.0;
            self.refresh_shown();
            self.invalidate();
            return;
        }
        if m.version.contains(x, y) {
            self.open_settings(Section::Updates);
            return;
        }
        if m.gear.contains(x, y) {
            self.open_settings(Section::RecorderSettings);
            return;
        }
        if !m.content.contains(x, y) {
            return;
        }
        // Recorder panel
        if m.quick_long.contains(x, y) {
            self.request_long_toggle();
            return;
        }
        if m.quick_shot.contains(x, y) {
            self.request_screenshot();
            return;
        }
        // Gallery header
        if m.search.contains(x, y) {
            self.search_focus = true;
            self.invalidate();
            return;
        }
        self.search_focus = false;
        for (f, rect) in &m.filters {
            if rect.contains(x, y) {
                self.tab = Tab::Library;
                self.filter = *f;
                self.selected_clips.clear();
                self.kb_focus = None;
                self.gallery_scroll = 0.0;
                self.refresh_shown();
                self.invalidate();
                return;
            }
        }
        if m.sort.contains(x, y) {
            self.open_popup(PopupKind::Sort, m.sort);
            return;
        }
        // Library toolbar
        if m.import_clips.contains(x, y) {
            self.start_import_dialog();
            return;
        }
        if m.import_medal.contains(x, y) {
            self.start_medal_import();
            return;
        }
        if let Some(cancel) = m.import_cancel {
            if cancel.contains(x, y) {
                self.cancel_import();
                return;
            }
        }
        // Selection bar above the cards.
        if m.sel_bar.h > 0.0 && m.sel_bar.contains(x, y) {
            let act = if m.sel_select_all.contains(x, y) {
                Some(BulkAct::SelectAll)
            } else if m.sel_album.contains(x, y) {
                Some(BulkAct::AddToAlbum)
            } else if m.sel_fav.contains(x, y) {
                Some(BulkAct::Favourite)
            } else if m.sel_delete.contains(x, y) {
                Some(BulkAct::Delete)
            } else if m.sel_clear.contains(x, y) {
                Some(BulkAct::Clear)
            } else {
                None
            };
            if let Some(act) = act {
                self.kb_focus = Some(KbFocus::Bulk(act));
                self.perform_bulk(act);
            }
            return;
        }
        if self.active_album.is_some() {
            if m.album_select_all.contains(x, y) {
                let paths: Vec<PathBuf> = self
                    .shown
                    .iter()
                    .filter_map(|i| self.clips.get(*i))
                    .map(|c| c.path.clone())
                    .collect();
                if self.selected_clips.len() == paths.len() && !paths.is_empty() {
                    self.selected_clips.clear();
                } else {
                    self.selected_clips = paths.into_iter().collect();
                }
                self.invalidate();
                return;
            }
            if m.album_assign.contains(x, y) {
                let paths = self.selected_expanded_paths();
                if paths.is_empty() {
                    self.set_notice("Select clips first.");
                } else {
                    self.open_album_picker(m.album_assign, paths);
                }
                return;
            }
            if m.album_rename.contains(x, y) {
                self.open_rename_album();
                return;
            }
            if m.album_delete.contains(x, y) {
                self.ask_delete_album();
                return;
            }
        }
        for (tag, rect) in &m.tag_filters {
            if rect.contains(x, y) {
                let tag = tag.clone();
                if let Some(pos) = self
                    .tag_filter
                    .iter()
                    .position(|t| t.eq_ignore_ascii_case(&tag))
                {
                    self.tag_filter.remove(pos);
                } else {
                    self.tag_filter.push(tag);
                }
                self.selected_clips.clear();
                self.kb_focus = None;
                self.gallery_scroll = 0.0;
                self.refresh_shown();
                self.invalidate();
                return;
            }
        }
        // Empty library: the action button under the hint.
        if m.empty_action.w > 0.0 && m.empty_action.contains(x, y) {
            if !self.search.is_empty() {
                self.search.clear();
                self.search_focus = false;
            } else if self.active_album.is_some() {
                self.active_album = None;
            } else if self.tab == Tab::Favorites || self.active_filter() != Filter::All {
                self.tab = Tab::Library;
                self.filter = Filter::All;
            } else {
                self.open_settings(Section::RecorderSettings);
                return;
            }
            self.selected_clips.clear();
            self.gallery_scroll = 0.0;
            self.refresh_shown();
            self.invalidate();
            return;
        }
        // Cards
        if m.cards_area.contains(x, y) {
            if let Some(card) = m
                .cards
                .iter()
                .find(|c| c.rect.contains(x, y))
            {
                let index = card.index;
                if card.select.contains(x, y) {
                    if let Some(clip) = self.clips.get(index) {
                        if self.selected_clips.contains(&clip.path) {
                            self.selected_clips.remove(&clip.path);
                        } else {
                            self.selected_clips.insert(clip.path.clone());
                        }
                        self.invalidate();
                    }
                    return;
                }
                if card.more.contains(x, y) {
                    self.ctx_menu = Some(CtxMenu {
                        index,
                        x: card.more.x,
                        y: card.more.bottom() + 2.0 * self.scale,
                        focus: None,
                    });
                    self.search_focus = false;
                    self.invalidate();
                    return;
                }
                if card.share.contains(x, y) {
                    if let Some(clip) = self.clips.get(index).cloned() {
                        self.open_share_menu(clip.path, card.share);
                    }
                    return;
                }
                if card.star.contains(x, y) {
                    self.toggle_card_favorite(index);
                    return;
                }
                if key_down(VK_CONTROL.0) {
                    if let Some(clip) = self.clips.get(index) {
                        if self.selected_clips.contains(&clip.path) {
                            self.selected_clips.remove(&clip.path);
                        } else {
                            self.selected_clips.insert(clip.path.clone());
                        }
                        self.invalidate();
                    }
                    return;
                }
                self.open_clip(index);
                return;
            }
        }
    }

    fn open_settings(&mut self, section: Section) {
        if self.hotkey_target.is_some() {
            self.cancel_hotkey_capture();
        }
        self.view = View::Settings;
        self.settings_section = section;
        self.selected_clips.clear();
        self.kb_focus = None;
        self.popup = None;
        self.ctx_menu = None;
        self.tag_edit = None;
        self.album_modal = None;
        self.album_pick = None;
        self.search_focus = false;
        self.settings_search_focus = false;
        self.refresh_settings_devices(section);
        self.invalidate();
    }

    fn mouse_down_settings(&mut self, l: &Layout, x: f32, y: f32) {
        let sl = &l.settings;
        if sl.back.contains(x, y) {
            self.view = View::Main;
            self.invalidate();
            return;
        }
        if sl.search.contains(x, y) {
            self.settings_search_focus = true;
            self.search_focus = false;
            self.invalidate();
            return;
        }
        if sl.version.contains(x, y) {
            self.settings_section = Section::Updates;
            self.settings_search_focus = false;
            self.invalidate();
            return;
        }
        let clicked_nav = sl
            .nav_groups
            .iter()
            .flat_map(|(_, _, rows)| rows.iter())
            .find(|(_, rect)| {
                rect.contains(x, y)
                    && rect.bottom() > sl.nav_area.y
                    && rect.y < sl.nav_area.bottom()
            })
            .map(|(sec, _)| *sec);
        if let Some(sec) = clicked_nav {
            self.settings_section = sec;
            self.settings_search_focus = false;
            self.refresh_settings_devices(sec);
            self.invalidate();
            return;
        }
        if !sl.content.contains(x, y) {
            if !sl.sidebar.contains(x, y) {
                self.settings_search_focus = false;
            }
            return;
        }
        self.settings_search_focus = false;
        let Some(wd) = sl.widgets.iter().find(|wd| wd.rect.contains(x, y)) else {
            return;
        };
        if let layout::WKind::AudioRow { .. } = &wd.kind {
            let slider = layout::audio_slider_rect(wd.rect, self.scale);
            let check = layout::audio_check_rect(wd.rect, self.scale);
            let key = wd.active.clone();
            if slider.contains(x, y) || (x >= slider.x && x <= slider.right()) {
                self.begin_audio_drag(key, x);
            } else if check.contains(x, y) {
                self.toggle_audio_source(&key);
            }
            self.invalidate();
            return;
        }
        let Some(act) = wd.act.clone() else {
            return;
        };
        let seg_pick = |wd: &layout::Widget| -> Option<String> {
            if let layout::WKind::Segs(options) = &wd.kind {
                let (_, rects, _) = layout::segs_geometry(
                    wd.rect,
                    !wd.label.is_empty(),
                    options.len(),
                    self.scale,
                );
                for (i, r) in rects.iter().enumerate() {
                    if r.contains(x, y) {
                        if let Some(opt) = options.get(i) {
                            if opt.enabled {
                                return Some(opt.value.to_string());
                            }
                        }
                    }
                }
            }
            None
        };
        match act {
            Act::Slider(id) => self.begin_drag(id, x),
            Act::Hotkey(target) => self.start_hotkey_capture(target),
            Act::Popup(kind) => self.open_popup(kind, wd.rect),
            Act::AddExtraHotkey => {
                let key = next_free_fkey(&self.config);
                self.apply_full(|c| {
                    if c.extra_hotkeys.len() < 3 {
                        c.extra_hotkeys.push(ExtraHotkey {
                            key: key.clone(),
                            seconds: c.clip_seconds,
                        });
                    }
                });
            }
            Act::RemoveExtraHotkey(i) => {
                self.apply_full(|c| {
                    if i < c.extra_hotkeys.len() {
                        c.extra_hotkeys.remove(i);
                    }
                });
            }
            Act::RemoveGame(i) => {
                self.apply_full(|c| {
                    if i < c.custom_games.len() {
                        c.custom_games.remove(i);
                    }
                });
            }
            Act::RemoveWatchDir(i) => {
                let dirs = self.config.resolved_watch_dirs();
                if let Some(dir) = dirs.get(i) {
                    self.confirm_remove = Some(ConfirmState {
                        text: format!(
                            "Remove this folder from the library?\n{}\nFiles stay on disk.",
                            dir.display()
                        ),
                        dir_index: i,
                    });
                    self.invalidate();
                }
            }
            Act::Button(name) => self.run_button(name),
            Act::AudioToggle(key) => self.toggle_audio_source(&key),
            Act::SetKey(key, value) => match &wd.kind {
                layout::WKind::Dropdown if key == "app_volume" => {
                    if let Some(name) = value {
                        let cur = self
                            .config
                            .app_volumes
                            .iter()
                            .find(|a| a.name.eq_ignore_ascii_case(&name))
                            .map(|a| a.volume)
                            .unwrap_or(1.0);
                        let next = next_volume_preset(cur);
                        self.apply_full(|c| {
                            c.app_volumes.retain(|a| !a.name.eq_ignore_ascii_case(&name));
                            if (next - 1.0).abs() > 0.001 {
                                c.app_volumes.push(crate::config::AppVolume {
                                    name: name.clone(),
                                    volume: next,
                                });
                            }
                        });
                    }
                }
                layout::WKind::Toggle => {
                    let on = wd.value != "on";
                    self.set_toggle(key, on);
                }
                layout::WKind::Segs(_) => {
                    if let Some(pick) = seg_pick(wd) {
                        self.set_segment(key, &pick);
                    }
                }
                _ => {
                    if let Some(v) = value {
                        self.set_segment(key, &v);
                    }
                }
            },
            Act::SetRow(key, row) => {
                if let Some(pick) = seg_pick(wd) {
                    self.set_row(key, row, &pick);
                }
            }
        }
        self.invalidate();
    }

    fn run_button(&mut self, name: &str) {
        match name {
            "change_folder" => {
                if let Some(path) = self.choose_folder() {
                    let text = path.to_string_lossy().into_owned();
                    self.apply_full(|c| {
                        if !c.watch_dirs.iter().any(|d| library::path_key(Path::new(d)) == library::path_key(&path)) {
                            c.watch_dirs.push(text.clone());
                        }
                        c.save_dir = text;
                    });
                }
            }
            "add_watch_dir" => {
                if let Some(path) = self.choose_folder() {
                    let text = path.to_string_lossy().into_owned();
                    let key = library::path_key(&path);
                    if self
                        .config
                        .resolved_watch_dirs()
                        .iter()
                        .any(|d| library::path_key(d) == key)
                    {
                        self.set_notice("This folder is already in the library.");
                    } else {
                        self.apply_full(|c| {
                            // Adding a watched folder does not change the save target.
                            c.watch_dirs.push(text);
                        });
                        log::info(&format!("Library folder added: {}", path.display()));
                        self.set_notice(format!("Folder added: {}", path.display()));
                    }
                }
            }
            "open_folder" => self.open_folder(),
            "open_logs" => self.open_logs_folder(),
            "copy_log" => self.copy_log(),
            "report_bug" => self.report_bug(),
            "auto_tune" => self.run_auto_setup(),
            "save_settings" => self.save_settings_file(),
            "load_settings" => self.load_settings_file(),
            "check_updates" => self.start_update_check(),
            "download_update" => {
                if matches!(self.update_phase, update::UpdatePhase::Available { .. }) {
                    self.update_manual_download = true;
                    self.run_update_actions();
                    self.invalidate();
                }
            }
            "install_update" => {
                if self.update_downloaded.is_some() {
                    self.update_install_requested = true;
                    self.run_update_actions();
                    self.invalidate();
                }
            }
            "add_game" => {
                if let Some(path) = self.choose_game_exe() {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.display().to_string());
                    if self.config.game_rule(&name).is_some() {
                        self.notice = Some(format!("Game already added: {name}"));
                        self.invalidate();
                    } else {
                        let full = path.to_string_lossy().into_owned();
                        let added = name.clone();
                        self.apply_full(|c| {
                            c.custom_games.push(GameSetting {
                                name: name.clone(),
                                mode: "clips".to_string(),
                                quality: "default".to_string(),
                                path: full.clone(),
                            });
                        });
                        self.notice = Some(format!("Game added: {added}"));
                        log::info(&format!("Game added: {added} ({})", path.display()));
                        self.invalidate();
                    }
                }
            }
            _ => {}
        }
    }

    fn set_toggle(&mut self, key: &str, on: bool) {
        match key {
            "clips_enabled" => self.apply_full(|c| c.clips_enabled = on),
            "game_detection" => self.apply_full(|c| c.game_detection = on),
            "only_delete_long" => self.apply_full(|c| c.only_delete_long = on),
            "use_recycle_bin" => self.apply_full(|c| c.use_recycle_bin = on),
            "sound_alerts" => self.apply_full(|c| c.sound_alerts = on),
            "toast" => {
                self.apply_full(|c| c.toast = on);
                if !on {
                    if let Some(t) = self.toast.as_mut() {
                        t.hide();
                    }
                }
            }
            "start_minimized" => self.apply_full(|c| c.start_minimized = on),
            "auto_download_updates" => {
                self.apply_full(|c| c.auto_download_updates = on);
                self.run_update_actions();
            }
            "auto_install_updates" => {
                self.apply_full(|c| c.auto_install_updates = on);
                self.run_update_actions();
            }
            "discord_presence" => {
                self.apply_full(|c| c.discord_presence = on);
                self.sync_discord();
            }
            "voice_clip" => {
                self.apply_full(|c| c.voice_clip = on);
                self.sync_voice();
            }
            "webcam_overlay" => {
                if on && self.cameras.is_empty() {
                    self.cameras = webcam::list_cameras();
                    if self.cameras.is_empty() {
                        self.set_notice("No webcam found.");
                        return;
                    }
                }
                self.apply_full(|c| c.webcam_overlay = on);
            }
            "webcam_mirror" => self.apply_full(|c| c.webcam_mirror = on),
            "audio_mono" => self.apply_full(|c| c.audio_mono = on),
            "separate_audio_tracks" => {
                self.apply_full(|c| c.separate_audio_tracks = on)
            }
            "ptt_enabled" => self.apply_full(|c| c.ptt_enabled = on),
            "noise_suppression" => self.apply_full(|c| c.noise_suppression = on),
            "input_overlay" => self.apply_full(|c| c.input_overlay = on),
            "input_keys" => self.apply_full(|c| c.input_keys = on),
            "input_mouse" => self.apply_full(|c| c.input_mouse = on),
            "capture_cursor" => self.apply_full(|c| c.capture_cursor = on),
            "mic_test" => self.mic_test = on,
            "autostart" => {
                if on == self.autostart {
                    return;
                }
                match autostart::set_enabled(on) {
                    Ok(()) => {
                        self.autostart = autostart::is_enabled();
                        self.notice = None;
                    }
                    Err(e) => {
                        self.autostart = autostart::is_enabled();
                        log::warn(&format!("Could not change the autostart entry: {e}"));
                        self.set_notice("Could not change the start with Windows setting.");
                    }
                }
            }
            _ => {}
        }
    }

    fn set_segment(&mut self, key: &str, value: &str) {
        match key {
            "game_mode" => self.apply_full(|c| c.game_mode = value.to_string()),
            "active_profile" => {
                if value == "custom" {
                    self.apply_full(|c| c.active_profile = "custom".to_string());
                } else if let Some(profile) = self.config.profiles.get(value).cloned() {
                    self.apply_full(|c| c.apply_profile(&profile, value));
                }
            }
            "fps" => {
                if let Ok(v) = value.parse::<u32>() {
                    self.apply_full(|c| {
                        c.fps = v;
                        c.active_profile = "custom".to_string();
                    });
                }
            }
            "encoder" => {
                // "auto" is shown as GPU; clicking the already highlighted GPU
                // segment must not silently turn auto into explicit hardware.
                if value == "cpu" {
                    self.apply_full(|c| {
                        c.encoder = "software".to_string();
                        c.active_profile = "custom".to_string();
                    });
                } else if self.config.encoder != "auto" {
                    self.apply_full(|c| {
                        c.encoder = "hardware".to_string();
                        c.active_profile = "custom".to_string();
                    });
                }
            }
            "audio_mode" => self.apply_full(|c| c.audio_mode = value.to_string()),
            "toast_pos" => self.apply_full(|c| {
                c.toast = true;
                c.toast_position = value.to_string();
            }),
            "aspect_ratio" => self.apply_full(|c| c.aspect_ratio = value.to_string()),
            "webcam_size" => self.apply_full(|c| c.webcam_size = value.to_string()),
            "webcam_corner" => self.apply_full(|c| c.webcam_corner = value.to_string()),
            "input_position" => self.apply_full(|c| c.input_position = value.to_string()),
            "input_size" => self.apply_full(|c| c.input_size = value.to_string()),
            "storage_limit" => {
                if let Ok(gb) = value.parse::<u32>() {
                    self.apply_full(|c| c.storage_limit_gb = gb);
                }
            }
            "storage_limit_custom" => {
                self.apply_full(|c| {
                    if c.storage_limit_gb <= 200 {
                        c.storage_limit_gb = 300;
                    }
                });
            }
            _ => {}
        }
    }

    fn set_row(&mut self, key: &str, row: usize, value: &str) {
        match key {
            "game_mode_row" => self.apply_full(|c| {
                if let Some(g) = c.custom_games.get_mut(row) {
                    g.mode = value.to_string();
                }
            }),
            "game_quality_row" => self.apply_full(|c| {
                if let Some(g) = c.custom_games.get_mut(row) {
                    g.quality = value.to_string();
                }
            }),
            _ => {}
        }
    }

    fn mouse_down_player(&mut self, l: &Layout, x: f32, y: f32) {
        if self.editor.is_some() {
            self.mouse_down_editor(l, x, y);
            return;
        }
        let p = &l.player;
        let photo_mode = self.photo.is_some();
        if p.back.contains(x, y) {
            self.close_player();
        } else if !photo_mode && p.edit.contains(x, y) {
            if let Some(clip) = self.current_clip() {
                if self.clip_is_session(clip) {
                    self.set_notice("Trim is not available for sessions.");
                } else if let Some(path) = self.player_path.clone() {
                    self.open_editor(&path);
                }
            }
        } else if photo_mode && p.prev.contains(x, y) {
            self.photo_step(-1);
        } else if photo_mode && p.next.contains(x, y) {
            self.photo_step(1);
        } else if !photo_mode && p.play.contains(x, y) {
            self.player_toggle();
        } else if !photo_mode && p.minus5.contains(x, y) {
            self.player_step(-5.0);
        } else if !photo_mode && p.plus5.contains(x, y) {
            self.player_step(5.0);
        } else if !photo_mode && p.timeline.contains(x, y) {
            // Click seeks and starts a drag along the bar; mouse up ends it.
            self.timeline_drag = Some(0.0);
            unsafe {
                SetCapture(self.hwnd);
            }
            self.player_seek_to(x);
        } else if !photo_mode && p.audio_track.w > 0.0 && p.audio_track.contains(x, y) {
            self.player_toggle_audio_track();
        } else if !photo_mode && self.volume_bar_open() && p.volume.contains(x, y) {
            self.volume_drag = true;
            self.volume_close_at = None;
            unsafe {
                SetCapture(self.hwnd);
            }
            self.drag_volume_to(y);
        } else if !photo_mode && p.mute.contains(x, y) {
            self.player_toggle_mute();
        } else if p.fullscreen.contains(x, y) {
            self.toggle_fullscreen();
        } else if p.star.contains(x, y) {
            if let Some(index) = self
                .current_clip()
                .and_then(|c| self.clips.iter().position(|x| x.path == c.path))
            {
                self.toggle_card_favorite(index);
            }
        } else if p.share.contains(x, y) {
            if let Some(path) = self.current_clip().map(|c| c.path.clone()) {
                self.open_share_menu(path, p.share);
            }
        } else if p.folder.contains(x, y) {
            if let Some(path) = self.current_clip().map(|c| c.path.clone()) {
                self.reveal_in_explorer(&path);
            }
        } else if p.delete.contains(x, y) {
            if let Some(index) = self
                .current_clip()
                .and_then(|c| self.clips.iter().position(|x| x.path == c.path))
            {
                self.ask_delete_clip(index);
            }
        }
    }

    fn on_double_click(&mut self, x: f32, y: f32) {
        self.mouse = (x, y);
        if self.view == View::Main
            && self.popup.is_none()
            && self.ctx_menu.is_none()
            && self.share_menu.is_none()
            && self.rename.is_none()
            && self.tag_edit.is_none()
            && self.album_modal.is_none()
            && self.confirm_remove.is_none()
            && self.confirm_delete.is_none()
        {
            let l = compute(self);
            if let Some(card) = l.main.cards.iter().find(|c| c.rect.contains(x, y)) {
                if !card.star.contains(x, y)
                    && !card.select.contains(x, y)
                    && !card.more.contains(x, y)
                    && !card.share.contains(x, y)
                {
                    self.open_clip(card.index);
                }
            }
        }
    }

    fn on_mouse_move(&mut self, x: f32, y: f32) {
        self.mouse = (x, y);
        if self.editor.as_ref().is_some_and(|e| e.dragging.is_some()) {
            self.editor_drag_to(x, y);
        }
        if let Some(kind) = self.drag {
            self.drag_slider_to(kind, x);
        }
        if let Some(key) = self.audio_drag.clone() {
            self.drag_audio_to(&key, x);
        }
        if self.view == View::Player {
            self.track_mouse_leave();
            if self.volume_drag {
                self.drag_volume_to(y);
            }
            if self.timeline_drag.is_some() {
                self.player_drag_seek(x);
            }
            self.update_volume_hover(x, y);
        }
        self.invalidate();
    }

    fn on_mouse_up(&mut self) {
        self.mouse_down = false;
        self.invalidate();
        if let Some(ed) = self.editor.as_mut() {
            ed.dragging = None;
        }
        if self.volume_drag {
            self.volume_drag = false;
            unsafe {
                let _ = ReleaseCapture();
            }
            let (mx, my) = self.mouse;
            self.update_volume_hover(mx, my);
        }
        if self.timeline_drag.take().is_some() {
            // Final seek to the mouse position, then the playback speed stays
            // at 1.00x as before the drag.
            let (mx, _) = self.mouse;
            self.timeline_drag = Some(0.0);
            self.player_seek_to(mx);
            self.timeline_drag_sent = None;
            self.timeline_seek_at = None;
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        if self.drag.is_some() || self.audio_drag.is_some() {
            self.finish_drag();
        }
    }

    fn on_mouse_leave(&mut self) {
        self.mouse = (-10000.0, -10000.0);
        if self.view == View::Player && !self.volume_drag {
            self.update_volume_hover(-10000.0, -10000.0);
        }
        self.invalidate();
    }

    fn on_mouse_wheel(&mut self, delta: i16) {
        if self.confirm_delete.is_some() {
            return;
        }
        let l = compute(self);
        match self.view {
            View::Main => {
                if self.popup.is_some()
                    || self.ctx_menu.is_some()
                    || self.share_menu.is_some()
                    || self.rename.is_some()
                    || self.tag_edit.is_some()
                    || self.album_modal.is_some()
                {
                    return;
                }
                if l.main.albums_area.contains(self.mouse.0, self.mouse.1) {
                    let step = 30.0 * self.scale;
                    self.album_scroll = (self.album_scroll - (delta as f32 / 120.0) * step)
                        .clamp(0.0, l.main.max_album_scroll);
                    self.invalidate();
                    return;
                }
                if !l.main.cards_area.contains(self.mouse.0, self.mouse.1) {
                    return;
                }
                let step = 64.0 * self.scale;
                self.gallery_scroll = (self.gallery_scroll - (delta as f32 / 120.0) * step)
                    .clamp(0.0, l.main.max_scroll);
            }
            View::Settings => {
                if l.settings.nav_area.contains(self.mouse.0, self.mouse.1)
                    || (l.settings.sidebar.contains(self.mouse.0, self.mouse.1)
                        && self.mouse.1 >= l.settings.nav_area.y
                        && self.mouse.1 <= l.settings.nav_area.bottom())
                {
                    let step = 48.0 * self.scale;
                    self.settings_nav_scroll = (self.settings_nav_scroll
                        - (delta as f32 / 120.0) * step)
                        .clamp(0.0, l.settings.max_nav_scroll);
                    self.invalidate();
                    return;
                }
                if !l.settings.content.contains(self.mouse.0, self.mouse.1) {
                    return;
                }
                let idx = self.settings_section.index();
                let step = 64.0 * self.scale;
                self.settings_scroll[idx] = (self.settings_scroll[idx]
                    - (delta as f32 / 120.0) * step)
                    .clamp(0.0, l.settings.max_scroll);
            }
            View::Player => {
                if self.volume_bar_open() {
                    let l = compute(self);
                    if l.player.volume.contains(self.mouse.0, self.mouse.1) {
                        let steps = delta as f32 / 120.0;
                        if let Some(p) = &self.player {
                            let snap = p.snapshot();
                            if snap.has_audio {
                                p.set_volume(
                                    snap.volume + steps * crate::player::WHEEL_STEP,
                                );
                            }
                        }
                        self.invalidate();
                        return;
                    }
                }
            }
        }
        self.invalidate();
    }

    // ------------------------------------------------------------------
    // Player
    // ------------------------------------------------------------------

    fn open_player(&mut self, path: &Path) {
        self.open_player_parts(&[path.to_path_buf()], path);
    }

    fn open_player_parts(&mut self, paths: &[PathBuf], primary: &Path) {
        self.popup = None;
        self.ctx_menu = None;
        self.share_menu = None;
        self.selected_clips.clear();
        self.kb_focus = None;
        // Only one decoder at a time: release an open view first.
        self.player = None;
        self.photo = None;
        self.player_frame = None;
        self.player_path = None;
        self.reset_volume_ui();
        match Player::open_parts(paths, self.hwnd, false) {
            Ok(player) => {
                log::info(&format!("Player opened: {} ({} part(s))", primary.display(), paths.len()));
                self.player_frame = player.take_frame();
                self.player = Some(player);
                self.player_path = Some(primary.to_path_buf());
                self.view = View::Player;
                self.invalidate();
            }
            Err(e) => {
                log::warn(&format!("Could not play {}: {e:#}", primary.display()));
                self.set_notice("Could not play this clip. The file may be damaged or in an unsupported format.");
            }
        }
    }

    /// Opens a screenshot (PNG) in the big in-app view. The file is read once
    /// and decoded into memory; no file handle stays open.
    fn open_photo(&mut self, path: &Path) {
        self.timeline_drag = None;
        self.popup = None;
        self.ctx_menu = None;
        self.share_menu = None;
        self.selected_clips.clear();
        self.kb_focus = None;
        self.player = None;
        self.player_frame = None;
        self.photo = None;
        match crate::screenshot::load_image_bgra(path) {
            Ok((width, height, bgra)) => {
                self.photo_seq = self.photo_seq.wrapping_add(1).max(1);
                self.photo = Some(PhotoView {
                    path: path.to_path_buf(),
                    width,
                    height,
                    bgra,
                    seq: self.photo_seq,
                });
                self.player_path = Some(path.to_path_buf());
                self.view = View::Player;
                log::info(&format!("Photo opened: {}", path.display()));
                self.invalidate();
            }
            Err(e) => {
                self.player_path = None;
                log::warn(&format!("Could not open image {}: {e:#}", path.display()));
                self.set_notice("Could not open this image. The file may be damaged.");
            }
        }
    }

    /// Photos in the current view (tab, filter, album, search), in card order.
    fn photo_list(&self) -> Vec<PathBuf> {
        self.shown
            .iter()
            .filter_map(|i| self.clips.get(*i))
            .filter(|c| c.kind == MediaKind::Photo && c.path.is_file())
            .map(|c| c.path.clone())
            .collect()
    }

    fn photo_step(&mut self, delta: isize) {
        let Some(cur) = self.photo.as_ref().map(|p| p.path.clone()) else {
            return;
        };
        let list = self.photo_list();
        if list.is_empty() {
            return;
        }
        let pos = list.iter().position(|p| p == &cur).unwrap_or(0) as isize;
        let next = (pos + delta).clamp(0, list.len() as isize - 1) as usize;
        if list[next] != cur {
            let path = list[next].clone();
            self.open_photo(&path);
        }
    }

    fn close_player(&mut self) {
        self.reset_volume_ui();
        self.timeline_drag = None;
        self.detach_editor();
        if self.player.take().is_some() {
            log::info("Player closed; decoder and audio released.");
        }
        if self.photo.take().is_some() {
            log::info("Photo view closed; image memory released.");
        }
        self.player_frame = None;
        self.player_path = None;
        self.share_menu = None;
        if self.view == View::Player {
            self.view = View::Main;
        }
        self.invalidate();
    }

    fn player_seek_to(&mut self, x: f32) {
        let l = compute(self);
        let frac = slider_fraction(l.player.timeline, self.scale, x);
        if let Some(p) = &self.player {
            p.seek(frac);
        }
        if self.timeline_drag.is_some() {
            self.timeline_drag = Some(frac);
            self.timeline_drag_sent = Some(frac);
            self.timeline_seek_at = Some(Instant::now());
        }
        self.invalidate();
    }

    /// Drag on the player timeline: the preview follows every mouse move, but
    /// a seek is sent only when the target moved enough and about 350 ms have
    /// passed since the last one. One seek takes the player a moment, so this
    /// keeps it from working through a long queue after the mouse is released.
    fn player_drag_seek(&mut self, x: f32) {
        let l = compute(self);
        let frac = slider_fraction(l.player.timeline, self.scale, x);
        self.timeline_drag = Some(frac);
        let moved = self
            .timeline_drag_sent
            .map_or(true, |s| (frac - s).abs() >= 0.004);
        let due = self
            .timeline_seek_at
            .map_or(true, |t| t.elapsed() >= std::time::Duration::from_millis(350));
        if moved && due {
            self.timeline_drag_sent = Some(frac);
            self.timeline_seek_at = Some(Instant::now());
            if let Some(p) = &self.player {
                p.seek(frac);
            }
        }
        self.invalidate();
    }

    fn player_step(&mut self, seconds: f64) {
        if let Some(p) = &self.player {
            let snap = p.snapshot();
            if snap.duration_secs > 0.0 {
                let target = (snap.position_secs + seconds).clamp(0.0, snap.duration_secs);
                p.seek((target / snap.duration_secs) as f32);
            }
        }
        self.invalidate();
    }

    fn player_toggle_mute(&mut self) {
        if let Some(p) = &self.player {
            p.toggle_mute();
        }
        self.invalidate();
    }

    // ------------------------------------------------------------------
    // Player volume bar
    // ------------------------------------------------------------------

    /// True while the vertical volume bar is shown above the mute icon.
    pub(crate) fn volume_bar_open(&self) -> bool {
        self.volume_open
            && self.view == View::Player
            && self.editor.is_none()
            && self.photo.is_none()
    }

    fn volume_timer_start(&self) {
        unsafe {
            let _ = SetTimer(self.hwnd, VOLUME_TIMER_ID, 15, None);
        }
    }

    fn volume_timer_stop(&self) {
        unsafe {
            let _ = KillTimer(self.hwnd, VOLUME_TIMER_ID);
        }
    }

    fn reset_volume_ui(&mut self) {
        self.volume_open = false;
        self.volume_hover_since = None;
        self.volume_close_at = None;
        self.volume_drag = false;
        self.volume_timer_stop();
    }

    /// Hover area: mute icon, bar and the small bridge between them, so the
    /// pointer can travel from the icon to the bar without closing it.
    fn volume_hit(&self, l: &Layout, x: f32, y: f32) -> bool {
        let p = &l.player;
        if p.mute.contains(x, y) || p.volume.contains(x, y) {
            return true;
        }
        let left = p.volume.x.min(p.mute.x);
        let right = p.volume.right().max(p.mute.right());
        let top = p.volume.bottom();
        let bottom = p.mute.y;
        if bottom <= top {
            return false;
        }
        Rect::new(left, top, right - left, bottom - top).contains(x, y)
    }

    fn update_volume_hover(&mut self, x: f32, y: f32) {
        let player_view =
            self.view == View::Player && self.editor.is_none() && self.photo.is_none();
        let has_audio = player_view
            && self
                .player
                .as_ref()
                .is_some_and(|p| p.snapshot().has_audio);
        if !has_audio {
            if self.volume_open
                || self.volume_hover_since.is_some()
                || self.volume_close_at.is_some()
                || self.volume_drag
            {
                self.reset_volume_ui();
                self.invalidate();
            }
            return;
        }
        let l = compute(self);
        if self.volume_drag {
            self.volume_close_at = None;
            if !self.volume_open {
                self.volume_open = true;
                self.invalidate();
            }
            self.volume_timer_stop();
            return;
        }
        if self.volume_hit(&l, x, y) {
            self.volume_close_at = None;
            if self.volume_open {
                self.volume_timer_stop();
            } else if self.volume_hover_since.is_none() {
                self.volume_hover_since = Some(Instant::now());
                self.volume_timer_start();
            }
        } else {
            self.volume_hover_since = None;
            if self.volume_open {
                if self.volume_close_at.is_none() {
                    self.volume_close_at = Some(Instant::now() + VOLUME_HIDE_DELAY);
                    self.volume_timer_start();
                }
            } else {
                self.volume_timer_stop();
            }
        }
    }

    fn volume_hover_tick(&mut self) {
        let now = Instant::now();
        let mut changed = false;
        let mut keep = false;
        if !self.volume_open {
            if let Some(t0) = self.volume_hover_since {
                if now.duration_since(t0) >= VOLUME_OPEN_DELAY {
                    self.volume_open = true;
                    self.volume_hover_since = None;
                    self.volume_close_at = None;
                    changed = true;
                } else {
                    keep = true;
                }
            }
        }
        if self.volume_open {
            if let Some(deadline) = self.volume_close_at {
                if now >= deadline {
                    self.volume_open = false;
                    self.volume_close_at = None;
                    changed = true;
                } else {
                    keep = true;
                }
            }
        }
        if !keep {
            self.volume_timer_stop();
        }
        if changed {
            self.invalidate();
        }
    }

    fn drag_volume_to(&mut self, y: f32) {
        let l = compute(self);
        let p = &l.player;
        let level = layout::volume_level_from_y(p.volume, self.scale, y);
        if let Some(player) = &self.player {
            player.set_volume(level);
        }
        self.invalidate();
    }

    fn track_mouse_leave(&self) {
        let mut tme = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: self.hwnd,
            dwHoverTime: 0,
        };
        unsafe {
            let _ = TrackMouseEvent(&mut tme);
        }
    }

    fn player_toggle_audio_track(&mut self) {
        if let Some(p) = &self.player {
            let snap = p.snapshot();
            if snap.audio_tracks > 1 {
                let next = crate::player::next_audio_track(snap.audio_track, snap.audio_tracks);
                p.set_audio_track(next);
            }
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
    // Clip editor
    // ------------------------------------------------------------------

    fn open_editor(&mut self, path: &Path) {
        self.reset_volume_ui();
        if self.clips.iter().any(|c| {
            c.parts.len() >= 2 && (c.path == path || c.parts.iter().any(|p| p.path == path))
        }) {
            self.set_notice("Trim is not available for sessions.");
            return;
        }
        let Some(player) = &self.player else {
            return;
        };
        if self.photo.is_some() {
            return;
        }
        let snap = player.snapshot();
        let meta = editor::read_clip_meta(path);
        let duration = if snap.duration_secs > 0.0 {
            snap.duration_secs
        } else {
            meta.as_ref().map(|m| m.duration_secs).unwrap_or(0.0)
        };
        if duration <= 0.0 {
            self.set_notice("Cannot edit this clip.");
            return;
        }
        let mut keyframes = meta.map(|m| m.keyframes_secs).unwrap_or_default();
        if keyframes.first().copied().unwrap_or(1.0) > editor::KEYFRAME_TOLERANCE_US as f64 / 1e6 {
            keyframes.insert(0, 0.0);
        }
        self.editor = Some(EditorState {
            path: path.to_path_buf(),
            duration,
            in_pos: 0.0,
            out_pos: duration,
            options: editor::EditOptions::default(),
            keyframes,
            handle: 1,
            dragging: None,
            focus_text: false,
            text_active: false,
            saving: false,
            notice: None,
        });
        log::info(&format!("Editor opened: {}", path.display()));
        self.invalidate();
    }

    fn close_editor(&mut self) {
        if self.editor.as_ref().is_some_and(|e| e.saving) {
            if let Some(ed) = self.editor.as_mut() {
                ed.notice = Some("Saving…".into());
            }
            self.invalidate();
            return;
        }
        if self.editor.take().is_some() {
            log::info("Editor closed.");
        }
        self.editor_rx = None;
        self.finish_editor_join();
        self.invalidate();
    }

    /// Waits for an editor export thread that already sent its result.
    fn finish_editor_join(&mut self) {
        if let Some(j) = self.editor_join.take() {
            let _ = j.join();
        }
    }

    /// Drops the editor view. A running export is not stopped: it finishes in
    /// the background and is joined by tick or by exit.
    fn detach_editor(&mut self) {
        let exporting = self.editor.as_ref().is_some_and(|e| e.saving);
        self.editor = None;
        if exporting {
            log::info("Editor export still running in the background.");
        } else {
            self.editor_rx = None;
            self.finish_editor_join();
        }
    }

    fn editor_seek(&mut self, secs: f64) {
        let Some(ed) = self.editor.as_ref() else {
            return;
        };
        let dur = ed.duration.max(0.001);
        let target = secs.clamp(0.0, dur);
        if let Some(p) = &self.player {
            p.seek((target / dur) as f32);
        }
        self.invalidate();
    }

    fn editor_toggle_play(&mut self) {
        let Some(ed) = self.editor.as_ref() else {
            return;
        };
        let (in_pos, out_pos) = (ed.in_pos, ed.out_pos);
        if let Some(p) = &self.player {
            let snap = p.snapshot();
            if snap.playing {
                p.pause();
            } else {
                if snap.position_secs < in_pos - 0.02 || snap.position_secs >= out_pos - 0.02 {
                    let dur = ed.duration.max(0.001);
                    p.seek((in_pos / dur) as f32);
                }
                p.play();
            }
        }
        self.invalidate();
    }

    fn editor_arrow(&mut self, dx: f32, dy: f32, shift: bool) {
        let Some(ed) = self.editor.as_mut() else {
            return;
        };
        if ed.focus_text {
            let step = if shift { 0.05 } else { 0.01 };
            ed.options.pos.0 = (ed.options.pos.0 + dx * step).clamp(0.02, 0.98);
            ed.options.pos.1 = (ed.options.pos.1 + dy * step).clamp(0.02, 0.98);
            self.invalidate();
            return;
        }
        if dx == 0.0 {
            return;
        }
        let step = if shift { 1.0 } else { 0.05 };
        let dur = ed.duration;
        if ed.handle == 0 {
            let v = (ed.in_pos + dx as f64 * step).clamp(0.0, (ed.out_pos - 0.05).max(0.0));
            ed.in_pos = v;
            self.editor_seek(v);
        } else {
            let v = (ed.out_pos + dx as f64 * step).clamp((ed.in_pos + 0.05).min(dur), dur);
            ed.out_pos = v;
            self.editor_seek(v);
        }
        self.invalidate();
    }

    fn editor_snap_in(&self, value: f64) -> f64 {
        let Some(ed) = self.editor.as_ref() else {
            return value;
        };
        let mut best = value;
        let mut best_d = 0.75f64;
        for k in &ed.keyframes {
            let d = (*k - value).abs();
            if d < best_d {
                best_d = d;
                best = *k;
            }
        }
        best
    }

    fn editor_start_save(&mut self) {
        let Some(ed) = self.editor.as_mut() else {
            return;
        };
        if ed.saving {
            return;
        }
        if ed.out_pos <= ed.in_pos + 0.02 {
            ed.notice = Some("Trim range is empty.".into());
            self.invalidate();
            return;
        }
        ed.saving = true;
        ed.text_active = false;
        ed.notice = Some("Saving…".into());
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.editor_cancel = Some(cancel.clone());
        // Exports stay next to the source clip (its own game folder), not in
        // the top-level save folder.
        let source_dir = ed
            .path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| self.config.resolved_save_dir());
        let req = editor::SaveRequest {
            source: ed.path.clone(),
            save_dir: source_dir,
            in_secs: ed.in_pos,
            out_secs: ed.out_pos,
            duration_secs: ed.duration,
            options: ed.options.clone(),
            bitrate_bps: self.config.bitrate_bps(0, 0),
            audio_bitrate_bps: self.config.audio_bitrate_bps(),
            encoder: self.config.encoder.clone(),
            cancel,
        };
        let (tx, rx) = std::sync::mpsc::channel::<Result<editor::SaveDone, String>>();
        let spawned = std::thread::Builder::new()
            .name("saintclip-editor".into())
            .spawn(move || {
                // Catch a panic so the UI never waits forever for a result.
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    editor::save_edit(&req).map_err(|e| format!("{e:#}"))
                }))
                .unwrap_or_else(|p| {
                    Err(format!(
                        "Editor export stopped after a panic: {}",
                        log::panic_message(p.as_ref())
                    ))
                });
                let _ = tx.send(res);
            });
        match spawned {
            Ok(handle) => {
                self.editor_rx = Some(rx);
                self.editor_join = Some(handle);
            }
            Err(e) => {
                log::warn(&format!("Editor save thread could not start: {e}"));
                if let Some(ed) = self.editor.as_mut() {
                    ed.saving = false;
                    ed.notice = Some("Could not save the clip. Try again.".into());
                }
            }
        }
        self.invalidate();
    }

    /// Asks the running export to stop. The worker checks the flag between
    /// frames and before writing a file, so no partial file is left.
    fn editor_cancel_save(&mut self) {
        if let Some(c) = &self.editor_cancel {
            c.store(true, std::sync::atomic::Ordering::Relaxed);
            log::info("Editor: export cancel requested.");
            if let Some(ed) = self.editor.as_mut() {
                ed.notice = Some("Cancelling the export…".into());
            }
            self.invalidate();
        }
    }

    fn editor_tick(&mut self) {
        if self.editor.is_none() {
            // Finish an export that is still running after the view closed.
            if let Some(rx) = &self.editor_rx {
                match rx.try_recv() {
                    Ok(res) => {
                        self.editor_rx = None;
                        self.finish_editor_join();
                        if let Ok(done) = &res {
                            log::info(&format!(
                                "Editor: saved '{}' in the background",
                                done.path
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("clip")
                            ));
                            self.reload_gallery();
                        } else if let Err(e) = &res {
                            if e.contains(editor::EXPORT_CANCELLED) {
                                log::info("Editor: export cancelled in the background.");
                            } else {
                                log::warn(&format!("Editor save failed: {e}"));
                            }
                        }
                        self.editor_cancel = None;
                        self.invalidate();
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.editor_rx = None;
                        self.finish_editor_join();
                        self.editor_cancel = None;
                    }
                }
            } else if self.editor_join.as_ref().is_some_and(|j| j.is_finished()) {
                self.finish_editor_join();
            }
            return;
        }
        if let Some(rx) = &self.editor_rx {
            match rx.try_recv() {
                Ok(res) => {
                    self.editor_rx = None;
                    self.finish_editor_join();
                    let mut reload = false;
                    let notice = match res {
                        Ok(done) => {
                            reload = true;
                            let name = done
                                .path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("clip")
                                .to_string();
                            log::info(&format!(
                                "Editor: saved '{}' ({})",
                                name,
                                if done.method.starts_with("reencode") {
                                    "re-encoded"
                                } else {
                                    "remux"
                                }
                            ));
                            format!("Saved: {name}")
                        }
                        Err(e) => {
                            if e.contains(editor::EXPORT_CANCELLED) {
                                log::info("Editor: export cancelled; no file written.");
                                "Export cancelled. No file was saved.".to_string()
                            } else {
                                log::warn(&format!("Editor save failed: {e}"));
                                "Could not save the clip. Close any app that uses it, check free disk space and try again.".to_string()
                            }
                        }
                    };
                    self.editor_cancel = None;
                    if let Some(ed) = self.editor.as_mut() {
                        ed.saving = false;
                        ed.notice = Some(notice);
                    }
                    if reload {
                        self.reload_gallery();
                    }
                    self.invalidate();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.editor_rx = None;
                    self.finish_editor_join();
                    self.editor_cancel = None;
                    if let Some(ed) = self.editor.as_mut() {
                        if ed.saving {
                            ed.saving = false;
                            ed.notice = Some("Could not save the clip. Try again.".into());
                        }
                    }
                }
            }
        }
        // Preview plays only the trim range (loops back to In at Out).
        let Some(ed) = self.editor.as_ref() else {
            return;
        };
        let (in_pos, out_pos, dur) = (ed.in_pos, ed.out_pos, ed.duration.max(0.001));
        if let Some(p) = &self.player {
            let snap = p.snapshot();
            if snap.playing {
                if snap.position_secs >= out_pos - 0.02 {
                    p.seek((in_pos / dur) as f32);
                } else if snap.position_secs < in_pos - 0.15 {
                    p.seek((in_pos / dur) as f32);
                }
            }
        }
    }

    fn editor_timeline_secs(&self, l: &Layout, x: f32) -> f64 {
        let Some(ed) = self.editor.as_ref() else {
            return 0.0;
        };
        let tl = l.editor.timeline;
        let frac = ((x - tl.x) / tl.w.max(1.0)).clamp(0.0, 1.0) as f64;
        frac * ed.duration
    }

    fn mouse_down_editor(&mut self, l: &Layout, x: f32, y: f32) {
        let e = &l.editor;
        if e.back.contains(x, y) {
            self.close_editor();
            return;
        }
        if e.save.contains(x, y) {
            if self.editor.as_ref().is_some_and(|ed| ed.saving) {
                self.editor_cancel_save();
            } else {
                self.editor_start_save();
            }
            return;
        }
        if e.play.contains(x, y) {
            self.editor_toggle_play();
            return;
        }
        if e.text_field.contains(x, y) {
            if let Some(ed) = self.editor.as_mut() {
                ed.text_active = true;
                ed.focus_text = false;
            }
            self.invalidate();
            return;
        }
        if e.text_clear.contains(x, y) {
            if let Some(ed) = self.editor.as_mut() {
                ed.options.text.clear();
                ed.text_active = true;
            }
            self.invalidate();
            return;
        }
        for (sp, r) in &e.speed_btns {
            if r.contains(x, y) {
                if let Some(ed) = self.editor.as_mut() {
                    ed.options.speed = *sp;
                }
                self.invalidate();
                return;
            }
        }
        for (st, r) in &e.sticker_btns {
            if r.contains(x, y) {
                if let Some(ed) = self.editor.as_mut() {
                    ed.options.sticker = *st;
                    if *st != editor::Sticker::None {
                        ed.focus_text = true;
                    }
                }
                self.invalidate();
                return;
            }
        }
        for (sz, r) in &e.size_btns {
            if r.contains(x, y) {
                if let Some(ed) = self.editor.as_mut() {
                    ed.options.size = *sz;
                }
                self.invalidate();
                return;
            }
        }
        for (col, r) in &e.color_btns {
            if r.contains(x, y) {
                if let Some(ed) = self.editor.as_mut() {
                    ed.options.color = *col;
                }
                self.invalidate();
                return;
            }
        }
        if e.timeline.contains(x, y) {
            let scale = l.scale;
            let (in_pos, out_pos, dur) = match self.editor.as_ref() {
                Some(ed) => (ed.in_pos, ed.out_pos, ed.duration.max(0.001)),
                None => return,
            };
            let tl = e.timeline;
            // Handles stay inside the timeline (3 px inset), so the Out handle
            // at the clip end is never outside the clickable timeline.
            let edge = 3.0 * scale;
            let track_w = (tl.w - 2.0 * edge).max(1.0);
            let in_x = tl.x + edge + (in_pos / dur) as f32 * track_w;
            let out_x = tl.x + edge + (out_pos / dur) as f32 * track_w;
            let near_in = (x - in_x).abs() <= 12.0 * scale;
            let near_out = (x - out_x).abs() <= 12.0 * scale;
            let secs = self.editor_timeline_secs(l, x);
            if near_in || near_out {
                let kind = if near_in { 0u8 } else { 1u8 };
                if let Some(ed) = self.editor.as_mut() {
                    ed.handle = kind;
                    ed.dragging = Some(kind + 1);
                    ed.focus_text = false;
                    ed.text_active = false;
                }
                self.editor_drag_to(x, y);
            } else {
                let kind = if (secs - in_pos).abs() <= (secs - out_pos).abs() {
                    0u8
                } else {
                    1u8
                };
                if let Some(ed) = self.editor.as_mut() {
                    ed.handle = kind;
                    ed.focus_text = false;
                }
                self.editor_seek(secs);
            }
            return;
        }
        if e.video.contains(x, y) {
            if let Some(ed) = self.editor.as_mut() {
                ed.dragging = Some(3);
                ed.focus_text = true;
                ed.text_active = false;
            }
            self.editor_drag_to(x, y);
            return;
        }
        if let Some(ed) = self.editor.as_mut() {
            ed.text_active = false;
        }
        self.invalidate();
    }

    fn editor_drag_to(&mut self, x: f32, y: f32) {
        let Some(ed) = self.editor.as_ref() else {
            return;
        };
        let drag = ed.dragging;
        let dur = ed.duration.max(0.001);
        match drag {
            Some(1) | Some(2) => {
                let l = compute(self);
                let secs = self.editor_timeline_secs(&l, x);
                if drag == Some(1) {
                    let snapped = self.editor_snap_in(secs);
                    if let Some(ed) = self.editor.as_mut() {
                        ed.in_pos = snapped.clamp(0.0, (ed.out_pos - 0.05).max(0.0));
                        ed.handle = 0;
                    }
                    let pos = self.editor.as_ref().map(|e| e.in_pos).unwrap_or(0.0);
                    self.editor_seek(pos);
                } else if let Some(ed) = self.editor.as_mut() {
                    let out = secs.clamp((ed.in_pos + 0.05).min(dur), dur);
                    ed.out_pos = out;
                    ed.handle = 1;
                    self.editor_seek(out);
                }
            }
            Some(3) => {
                let l = compute(self);
                let v = l.editor.video;
                let nx = ((x - v.x) / v.w.max(1.0)).clamp(0.02, 0.98);
                let ny = ((y - v.y) / v.h.max(1.0)).clamp(0.02, 0.98);
                if let Some(ed) = self.editor.as_mut() {
                    ed.options.pos = (nx, ny);
                }
                self.invalidate();
            }
            _ => {}
        }
    }


    // ------------------------------------------------------------------
    // Tray / timer / paint
    // ------------------------------------------------------------------

    fn handle_tray_command(&mut self, cmd: u32) {
        match cmd {
            CMD_SAVE => self.request_save(),
            CMD_OPEN_FOLDER => self.open_folder(),
            CMD_OPEN_CONFIG => self.open_config(),
            CMD_SHOW => self.show_window(),
            CMD_EXIT => {
                log::info("Exit requested from the tray menu (window will be destroyed).");
                unsafe {
                    let _ = DestroyWindow(self.hwnd);
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------------
    // Albums, tags and import
    // ------------------------------------------------------------------

    fn open_new_album(&mut self, assign_paths: Vec<PathBuf>) {
        self.tag_edit = None;
        self.popup = None;
        self.ctx_menu = None;
        self.search_focus = false;
        self.album_modal = Some(AlbumModalState {
            rename_from: None,
            buffer: String::new(),
            assign_paths,
        });
        self.invalidate();
    }

    fn open_rename_album(&mut self) {
        let Some(name) = self.active_album.clone() else {
            return;
        };
        self.tag_edit = None;
        self.popup = None;
        self.ctx_menu = None;
        self.album_modal = Some(AlbumModalState {
            rename_from: Some(name.clone()),
            buffer: name,
            assign_paths: Vec::new(),
        });
        self.invalidate();
    }

    fn commit_album_modal(&mut self) {
        let Some(mut state) = self.album_modal.take() else {
            return;
        };
        let name = state.buffer.trim().to_string();
        if name.is_empty() {
            self.album_modal = Some(state);
            self.set_notice("Enter an album name.");
            return;
        }
        if let Some(old) = state.rename_from.clone() {
            match self.library.rename_album(&old, &name) {
                Ok(()) => {
                    if self
                        .active_album
                        .as_ref()
                        .is_some_and(|a| a.eq_ignore_ascii_case(&old))
                    {
                        self.active_album = self
                            .library
                            .album_names()
                            .iter()
                            .find(|a| a.eq_ignore_ascii_case(&name))
                            .cloned();
                    }
                    self.save_library();
                    log::info(&format!("Album renamed: {} -> {}", old, name));
                    self.notice = None;
                }
                Err(e) => {
                    state.buffer = name;
                    self.album_modal = Some(state);
                    self.set_notice(e);
                    return;
                }
            }
        } else {
            match self.library.add_album(&name) {
                Some(canonical) => {
                    for path in &state.assign_paths {
                        self.library.add_clip_to_album(path, &canonical);
                    }
                    self.save_library();
                    self.selected_clips.clear();
                    self.kb_focus = None;
                    log::info(&format!("Album created: {canonical}"));
                    self.notice = None;
                }
                None => {
                    state.buffer = name;
                    self.album_modal = Some(state);
                    self.set_notice("Enter a valid album name.");
                    return;
                }
            }
        }
        self.refresh_shown();
        self.invalidate();
    }

    fn delete_album_now(&mut self, name: &str) {
        if self.library.delete_album(name) {
            log::info(&format!("Album deleted: {name}"));
            if self
                .active_album
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(name))
            {
                self.active_album = None;
            }
            self.selected_clips.clear();
            self.save_library();
            self.reload_gallery();
            self.notice = Some(format!("Album deleted: {name}. Clips are kept."));
        }
    }

    fn assign_paths_to_album(&mut self, paths: &[PathBuf], album: &str) {
        let Some(canonical) = self.library.add_album(album) else {
            return;
        };
        let mut added = 0usize;
        for path in paths {
            if self.library.add_clip_to_album(path, &canonical) {
                added += 1;
            }
        }
        self.save_library();
        if added > 0 {
            log::info(&format!("Added {added} clip(s) to album {canonical}"));
        }
        self.selected_clips.clear();
        if matches!(self.kb_focus, Some(KbFocus::Bulk(_))) {
            self.kb_focus = None;
        }
        self.refresh_shown();
        self.invalidate();
    }

    fn remove_paths_from_active_album(&mut self, paths: &[PathBuf]) {
        let Some(album) = self.active_album.clone() else {
            return;
        };
        for path in paths {
            self.library.remove_clip_from_album(path, &album);
            self.selected_clips.remove(path);
        }
        self.save_library();
        log::info(&format!("Removed {} clip(s) from album {}", paths.len(), album));
        self.refresh_shown();
        self.invalidate();
    }

    fn open_album_picker(&mut self, anchor: Rect, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let options: Vec<(String, String, bool)> = self
            .library
            .album_names()
            .iter()
            .map(|name| (name.clone(), name.clone(), false))
            .chain(std::iter::once((
                "New album…".to_string(),
                "__new__".to_string(),
                false,
            )))
            .collect();
        self.album_pick = Some(AlbumPickState { paths });
        self.build_popup(PopupKind::AlbumPick, anchor, options);
    }

    fn open_tag_edit(&mut self, index: usize) {
        let Some(clip) = self.clips.get(index) else {
            return;
        };
        let extra_paths = if clip.parts.len() >= 2 {
            clip.parts
                .iter()
                .filter(|p| p.path != clip.path)
                .map(|p| p.path.clone())
                .collect()
        } else {
            Vec::new()
        };
        self.tag_edit = Some(TagEditState {
            path: clip.path.clone(),
            extra_paths,
            buffer: String::new(),
        });
        self.album_modal = None;
        self.popup = None;
        self.ctx_menu = None;
        self.search_focus = false;
        self.invalidate();
    }

    fn tag_edit_paths(&self) -> Vec<PathBuf> {
        self.tag_edit
            .as_ref()
            .map(|s| {
                let mut paths = vec![s.path.clone()];
                paths.extend(s.extra_paths.iter().cloned());
                paths
            })
            .unwrap_or_default()
    }

    fn commit_tag_buffer(&mut self) {
        let Some(buffer) = self.tag_edit.as_ref().map(|s| s.buffer.clone()) else {
            return;
        };
        let additions = library::parse_tags(&buffer);
        if let Some(state) = self.tag_edit.as_mut() {
            state.buffer.clear();
        }
        if additions.is_empty() {
            self.invalidate();
            return;
        }
        for path in self.tag_edit_paths() {
            let mut tags = self.library.tags_for(&path).to_vec();
            for tag in &additions {
                if !tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
                    tags.push(tag.clone());
                }
            }
            self.library.set_tags(&path, &tags);
        }
        self.save_library();
        self.refresh_shown();
        self.invalidate();
    }

    fn add_tag_to_edit(&mut self, tag: &str) {
        if let Some(tag) = library::normalize_tag(tag) {
            for path in self.tag_edit_paths() {
                let mut tags = self.library.tags_for(&path).to_vec();
                if !tags.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
                    tags.push(tag.clone());
                    self.library.set_tags(&path, &tags);
                }
            }
            self.save_library();
            self.refresh_shown();
        }
        self.invalidate();
    }

    fn remove_tag_in_edit(&mut self, tag: &str) {
        for path in self.tag_edit_paths() {
            let tags: Vec<String> = self
                .library
                .tags_for(&path)
                .iter()
                .filter(|t| !t.eq_ignore_ascii_case(tag))
                .cloned()
                .collect();
            self.library.set_tags(&path, &tags);
        }
        let all_tags = self.library.all_tags();
        self.tag_filter
            .retain(|t| all_tags.iter().any(|x| x.eq_ignore_ascii_case(t)));
        self.save_library();
        self.refresh_shown();
        self.invalidate();
    }

    fn close_tag_edit(&mut self) {
        // Only tags confirmed with Enter or comma are saved. Text still in the
        // input is discarded when the dialog closes with Done or Esc.
        self.tag_edit = None;
        self.invalidate();
    }

    fn choose_import_files(&mut self) -> Vec<PathBuf> {
        let result = (|| -> Result<Vec<PathBuf>> {
            unsafe {
                let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)?;
                let opts = dialog.GetOptions()?;
                dialog.SetOptions(
                    opts | FOS_ALLOWMULTISELECT
                        | FOS_FORCEFILESYSTEM
                        | FOS_PATHMUSTEXIST
                        | FOS_FILEMUSTEXIST,
                )?;
                dialog.SetTitle(w!("Import clips"))?;
                dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                    pszName: w!("Video clips"),
                    pszSpec: w!("*.mp4;*.mkv;*.mov;*.webm;*.avi;*.m4v"),
                }])?;
                if dialog.Show(self.hwnd).is_err() {
                    return Err(anyhow!("selection cancelled"));
                }
                let items = dialog.GetResults()?;
                let count = items.GetCount()?;
                let mut out = Vec::new();
                for i in 0..count {
                    if let Ok(item) = items.GetItemAt(i) {
                        if let Ok(name) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                            if let Ok(text) = name.to_string() {
                                CoTaskMemFree(Some(name.0 as *const c_void));
                                out.push(PathBuf::from(text));
                            }
                        }
                    }
                }
                Ok(out)
            }
        })();
        result.unwrap_or_default()
    }

    fn start_import_dialog(&mut self) {
        let paths = self.choose_import_files();
        if !paths.is_empty() {
            self.start_import(paths);
        }
    }

    fn start_medal_import(&mut self) {
        let dir = library::medal_dir();
        if !dir.is_dir() {
            log::warn(&format!("Medal folder not found: {}", dir.display()));
            self.set_notice("Medal folder not found. Check that Medal is installed.");
            return;
        }
        self.start_import(vec![dir]);
    }

    fn start_import(&mut self, sources: Vec<PathBuf>) {
        if self.import.is_some() {
            self.set_notice("An import is already running.");
            return;
        }
        if sources.is_empty() {
            return;
        }
        let scan = library::collect_import_files(&sources);
        let skipped_unsupported = scan.unsupported.len();
        for p in scan.unsupported.iter().take(20) {
            log::warn(&format!("Skipped unsupported file: {}", p.display()));
        }
        if skipped_unsupported > 20 {
            log::warn(&format!(
                "Skipped {} more unsupported files.",
                skipped_unsupported - 20
            ));
        }
        let medal_root = library::medal_dir();
        let medal_lower = medal_root.to_string_lossy().to_lowercase();
        let items: VecDeque<ImportItem> = scan
            .files
            .into_iter()
            .map(|source| {
                let source_lower = source.to_string_lossy().to_lowercase();
                let game_tag = if source_lower.starts_with(&medal_lower) {
                    library::game_tag_from_path(&source, &medal_root)
                } else {
                    None
                };
                ImportItem { source, game_tag }
            })
            .collect();
        let total = items.len();
        if total == 0 {
            let msg = format!("0 imported, {skipped_unsupported} skipped.");
            log::warn(&format!("Import: {msg}"));
            self.notice = Some(msg);
            self.invalidate();
            return;
        }
        log::info(&format!(
            "Import started: {total} file(s), {skipped_unsupported} unsupported skipped."
        ));
        self.import = Some(ImportJob {
            queue: items,
            total,
            processed: 0,
            imported: 0,
            skipped_duplicates: 0,
            skipped_unsupported,
            failed: 0,
            album: self.active_album.clone(),
            current_name: String::new(),
            imported_paths: Vec::new(),
        });
        self.popup = None;
        self.ctx_menu = None;
        self.search_focus = false;
        self.notice = None;
        self.invalidate();
        unsafe {
            let _ = PostMessageW(self.hwnd, WM_IMPORT_STEP, WPARAM(0), LPARAM(0));
        }
    }

    fn import_step(&mut self) {
        let dir = self.config.resolved_save_dir();
        let album = match self.import.as_ref() {
            Some(job) => job.album.clone(),
            None => return,
        };
        let Some(item) = self.import.as_mut().and_then(|job| job.queue.pop_front()) else {
            self.finish_import();
            return;
        };
        let name = item
            .source
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| item.source.display().to_string());
        if let Some(job) = self.import.as_mut() {
            job.current_name = name.clone();
        }
        // Show the progress line before a possibly large copy starts.
        self.flush_paint();
        let result = library::import_one(&item.source, &dir);
        match result {
            Ok(library::ImportCopy::Imported(dest)) => {
                let size = fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
                let albums: Vec<String> = album
                    .clone()
                    .into_iter()
                    .filter(|a| self.library.album_exists(a))
                    .collect();
                let tags: Vec<String> = item.game_tag.clone().into_iter().collect();
                self.library.add_clip(&dest, true, &albums, &tags, size);
                log::info(&format!(
                    "Imported: {} -> {}",
                    item.source.display(),
                    dest.display()
                ));
                if let Some(job) = self.import.as_mut() {
                    job.processed += 1;
                    job.imported += 1;
                    job.imported_paths.push(dest);
                    job.current_name.clear();
                }
            }
            Ok(library::ImportCopy::Duplicate) => {
                log::info(&format!("Skipped duplicate: {}", item.source.display()));
                if let Some(job) = self.import.as_mut() {
                    job.processed += 1;
                    job.skipped_duplicates += 1;
                    job.current_name.clear();
                }
            }
            Err(e) => {
                log::warn(&format!(
                    "Import failed for {}: {e:#}",
                    item.source.display()
                ));
                if let Some(job) = self.import.as_mut() {
                    job.processed += 1;
                    job.failed += 1;
                    job.current_name.clear();
                }
            }
        }
        let done = self
            .import
            .as_ref()
            .map(|j| j.queue.is_empty())
            .unwrap_or(true);
        if done {
            self.finish_import();
        } else {
            self.invalidate();
            unsafe {
                let _ = PostMessageW(self.hwnd, WM_IMPORT_STEP, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn finish_import(&mut self) {
        let Some(job) = self.import.take() else {
            return;
        };
        let skipped = job.skipped_duplicates + job.skipped_unsupported + job.failed;
        log::info(&format!(
            "Import finished: {} imported, {skipped} skipped ({} duplicate, {} unsupported, {} failed).",
            job.imported, job.skipped_duplicates, job.skipped_unsupported, job.failed
        ));
        for path in job.imported_paths {
            self.thumb_queue.push_back(path);
        }
        self.save_library();
        self.reload_gallery();
        self.notice = Some(format!("{} imported, {skipped} skipped.", job.imported));
        self.invalidate();
    }

    fn cancel_import(&mut self) {
        let Some(job) = self.import.take() else {
            return;
        };
        let skipped = job.skipped_duplicates + job.skipped_unsupported + job.failed;
        log::info(&format!(
            "Import cancelled: {} imported, {skipped} skipped.",
            job.imported
        ));
        for path in job.imported_paths {
            self.thumb_queue.push_back(path);
        }
        self.save_library();
        self.reload_gallery();
        self.notice = Some(format!("Import cancelled. {} imported, {skipped} skipped.", job.imported));
        self.invalidate();
    }

    fn handle_drop(&mut self, hdrop: HDROP) {
        let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
        let mut paths = Vec::new();
        for i in 0..count {
            let len = unsafe { DragQueryFileW(hdrop, i, None) } as usize;
            if len == 0 {
                continue;
            }
            let mut buf = vec![0u16; len + 1];
            let copied = unsafe { DragQueryFileW(hdrop, i, Some(&mut buf)) } as usize;
            if copied > 0 {
                let text = String::from_utf16_lossy(&buf[..copied]);
                paths.push(PathBuf::from(text));
            }
        }
        unsafe {
            DragFinish(hdrop);
        }
        self.start_import(paths);
    }

    // ------------------------------------------------------------------
    // Automatic updates (GitHub releases only)
    // ------------------------------------------------------------------

    pub(crate) fn update_status(&self) -> String {
        update::status_text(
            &self.update_phase,
            self.config.auto_install_updates,
            self.update_install_requested,
        )
    }

    pub(crate) fn update_show_download(&self) -> bool {
        matches!(self.update_phase, update::UpdatePhase::Available { .. })
            && !self.config.auto_download_updates
            && !self.update_manual_download
            && !self.update_job
    }

    pub(crate)     fn update_show_install(&self) -> bool {
        self.update_downloaded.is_some()
            && matches!(self.update_phase, update::UpdatePhase::Ready { .. })
            && !self.update_job
    }

    pub(crate) fn discord_status(&self) -> String {
        let st = self
            .discord
            .as_ref()
            .map(|d| d.status())
            .unwrap_or(discord::DiscordStatus::Off);
        discord::status_text(
            discord::app_id_configured(),
            self.config.discord_presence,
            st,
        )
    }

    pub(crate) fn webcam_selected(&self) -> Option<String> {
        let want = self.config.webcam_device.trim();
        if !want.is_empty() {
            if let Some(name) = self.cameras.iter().find(|n| n.eq_ignore_ascii_case(want)) {
                return Some(name.clone());
            }
        }
        self.cameras.first().cloned()
    }

    pub(crate) fn webcam_device_label(&self) -> String {
        self.webcam_selected()
            .unwrap_or_else(|| "No camera found".to_string())
    }

    pub(crate) fn webcam_status(&self) -> String {
        webcam::status_text(
            self.config.webcam_overlay,
            !self.cameras.is_empty(),
            self.last_status.webcam,
        )
    }

    pub(crate) fn input_overlay_status(&self) -> String {
        input::status_text(self.config.input_overlay).to_string()
    }

    /// Installs the low-level hooks only while capture is recording and the
    /// player/editor is closed. Otherwise no hook and no thread exist.
    fn sync_input_overlay(&mut self) {
        let recording = self.last_status.long_recording
            || self.last_status.state == "Recording";
        let overlay_active = self.config.input_overlay
            && recording
            && self.view != View::Player
            && self.editor.is_none();
        let ptt_vk = if self.config.ptt_enabled {
            crate::config::parse_ptt_key(&self.config.ptt_hotkey)
        } else {
            None
        };
        let ptt_active = recording && ptt_vk.is_some();
        let desired = if overlay_active || ptt_active {
            Some((overlay_active, if ptt_active { ptt_vk } else { None }))
        } else {
            None
        };
        if desired != self.input_hook_params {
            if let Some(w) = self.input_overlay.take() {
                w.stop();
                log::info("Input hooks: stopped.");
            }
            self.input_hook_params = desired;
            self.input_overlay_failed = false;
        }
        if self.input_overlay.is_none() && !self.input_overlay_failed {
            if let Some((record_input, ptt_key)) = self.input_hook_params {
                match input::InputOverlayWorker::start(record_input, ptt_key) {
                    Ok(w) => {
                        self.input_overlay = Some(w);
                        log::info(&format!(
                            "Input hooks: started (input overlay {}, push to talk {}).",
                            if record_input { "on" } else { "off" },
                            if ptt_key.is_some() { "on" } else { "off" }
                        ));
                    }
                    Err(e) => {
                        self.input_overlay_failed = true;
                        log::warn(&format!("Input hooks could not be installed: {e:#}"));
                    }
                }
            }
        }
    }

    pub(crate) fn voice_status(&self) -> String {
        let available = self.voice_lang.is_some();
        if available && self.config.voice_clip {
            if let Some(err) = &self.voice_start_error {
                return format!("Voice clipping: {err}");
            }
        }
        let st = self
            .voice
            .as_ref()
            .map(|v| v.status())
            .unwrap_or(voice::VoiceStatus::Off);
        voice::status_text(available, self.config.voice_clip, &st)
    }

    /// Starts/stops the voice recognizer with the setting and pauses it in
    /// the player/editor and during a long recording. Runs only while on.
    fn sync_voice(&mut self) {
        let available = self.voice_lang.is_some();
        let enabled = available && self.config.voice_clip;
        if enabled && self.voice.is_none() && self.voice_start_error.is_none() {
            if let Some(lang) = self.voice_lang.clone() {
                match voice::VoiceClipping::start(lang) {
                    Ok(v) => {
                        log::info("Voice clipping: worker started.");
                        if !self.microphone_is_off() {
                            log::info(
                                "Voice clipping: microphone capture is also enabled; Windows shares the microphone between both.",
                            );
                        }
                        self.voice = Some(v);
                        self.voice_last_active = None;
                    }
                    Err(e) => {
                        log::warn(&format!("Voice clipping could not start: {e:#}"));
                        self.voice_start_error = Some("not available".into());
                    }
                }
            }
        }
        if !enabled {
            if let Some(v) = self.voice.take() {
                log::info("Voice clipping: off.");
                v.shutdown();
                self.voice_last_active = None;
                self.voice_status_last.clear();
            }
            self.voice_start_error = None;
        }
        let active = enabled
            && self.view != View::Player
            && self.editor.is_none()
            && !self.last_status.long_recording;
        if self.voice.is_some() && self.voice_last_active != Some(active) {
            if let Some(v) = &self.voice {
                v.set_active(active);
            }
            self.voice_last_active = Some(active);
        }
        let mut triggered = false;
        if let Some(v) = &self.voice {
            triggered = v.poll_trigger();
        }
        if triggered {
            log::info("Voice clipping: command recognized; saving clip.");
            self.request_save();
        }
        let text = self.voice_status();
        if text != self.voice_status_last {
            self.voice_status_last = text;
            self.invalidate();
        }
    }

    /// Sends the current Discord presence state to the worker when it changed.
    /// Game detection runs only when Discord presence is configured (once per
    /// 5 s) and reuses the engine status game when available.
    fn sync_discord(&mut self) {
        if !discord::app_id_configured() {
            return;
        }
        if self.tick % 25 == 0 && self.config.discord_presence {
            self.discord_game = crate::game::detect().map(|g| g.name);
        }
        let game = self.last_status.game.clone().or_else(|| self.discord_game.clone());
        let recording = self.last_status.long_recording
            || matches!(
                self.last_status.state.as_str(),
                "Recording" | "Starting" | "Starting ..."
            );
        let enabled = self.config.discord_presence;
        let key = (enabled, game.clone(), recording);
        if self.discord_last.as_ref() != Some(&key) {
            self.discord_last = Some(key);
            if let Some(d) = &self.discord {
                d.update(enabled, game, recording);
            }
        }
        let text = self.discord_status();
        if text != self.discord_status_last {
            self.discord_status_last = text;
            self.invalidate();
        }
    }

    fn start_update_check(&mut self) {
        if self.update_job
            || self.update_downloaded.is_some()
            || matches!(
                self.update_phase,
                update::UpdatePhase::Checking
                    | update::UpdatePhase::Downloading
                    | update::UpdatePhase::Ready { .. }
            )
        {
            return;
        }
        self.update_phase = update::UpdatePhase::Checking;
        self.update_job = true;
        self.invalidate();
        let inbox = self.update_inbox.clone();
        let hwnd_addr = self.hwnd.0 as usize;
        let spawned = std::thread::Builder::new()
            .name("saintclip-update-check".into())
            .spawn(move || {
                let res = update::fetch_latest_release().and_then(|body| {
                    let rel = update::parse_release(&body)?;
                    if update::is_newer(&rel.version, env!("CARGO_PKG_VERSION")) {
                        match rel.asset {
                            Some(a) => Ok(Some(update::AvailableUpdate {
                                version: rel.version,
                                url: a.url,
                                size: a.size,
                                digest: a.digest,
                            })),
                            None => Err(format!(
                                "release {} has no installer asset {}",
                                rel.version,
                                update::asset_hint(&rel.version)
                            )),
                        }
                    } else {
                        Ok(None)
                    }
                });
                if let Ok(mut q) = inbox.lock() {
                    q.push(UpdateMsg::CheckDone(res));
                }
                unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd_addr as *mut c_void),
                        WM_UPDATE_EVENT,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            });
        if spawned.is_err() {
            self.update_job = false;
            self.update_phase = update::UpdatePhase::Failed;
            log::warn("Update check: could not start worker thread.");
        }
    }

    fn start_download(&mut self) {
        let Some(avail) = self.update_available.clone() else {
            return;
        };
        if self.update_job {
            return;
        }
        self.update_phase = update::UpdatePhase::Downloading;
        self.update_job = true;
        self.invalidate();
        let inbox = self.update_inbox.clone();
        let hwnd_addr = self.hwnd.0 as usize;
        let version = avail.version.clone();
        let spawned = std::thread::Builder::new()
            .name("saintclip-update-download".into())
            .spawn(move || {
                let dir = update::updates_dir();
                let res = update::download_installer(&avail, &dir).map(|p| (version, p));
                if let Ok(mut q) = inbox.lock() {
                    q.push(UpdateMsg::DownloadDone(res));
                }
                unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd_addr as *mut c_void),
                        WM_UPDATE_EVENT,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            });
        if spawned.is_err() {
            self.update_job = false;
            self.update_phase = update::UpdatePhase::Failed;
            log::warn("Update download: could not start worker thread.");
        }
    }

    fn poll_update(&mut self) {
        let msgs: Vec<UpdateMsg> = match self.update_inbox.lock() {
            Ok(mut q) => q.drain(..).collect(),
            Err(_) => return,
        };
        if msgs.is_empty() {
            return;
        }
        for msg in msgs {
            self.update_job = false;
            match msg {
                UpdateMsg::CheckDone(Ok(Some(avail))) => {
                    log::info(&format!(
                        "Update check: update {} available ({} bytes).",
                        avail.version, avail.size
                    ));
                    self.update_phase = update::UpdatePhase::Available {
                        version: avail.version.clone(),
                    };
                    self.update_available = Some(avail);
                    self.update_downloaded = None;
                    self.update_manual_download = false;
                    self.update_install_requested = false;
                }
                UpdateMsg::CheckDone(Ok(None)) => {
                    log::info(&format!(
                        "Update check: up to date (v{}).",
                        env!("CARGO_PKG_VERSION")
                    ));
                    self.update_phase = update::UpdatePhase::UpToDate;
                    self.update_available = None;
                }
                UpdateMsg::CheckDone(Err(e)) => {
                    log::warn(&format!("Update check failed: {e}"));
                    self.update_phase = update::UpdatePhase::Failed;
                }
                UpdateMsg::DownloadDone(Ok((version, path))) => {
                    let bytes = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    log::info(&format!(
                        "Update downloaded: {} ({bytes} bytes).",
                        path.display()
                    ));
                    self.update_phase = update::UpdatePhase::Ready { version };
                    self.update_downloaded = Some(path);
                    self.update_available = None;
                    self.update_manual_download = false;
                }
                UpdateMsg::DownloadDone(Err(e)) => {
                    log::warn(&format!("Update download failed: {e}"));
                    self.update_phase = update::UpdatePhase::Failed;
                    self.update_available = None;
                    self.update_manual_download = false;
                }
            }
        }
        self.invalidate();
    }

    fn run_update_actions(&mut self) {
        if self.pending_installer.is_some() {
            return;
        }
        let busy = update::update_busy(
            self.last_status.long_recording,
            self.view == View::Player || self.player.is_some() || self.photo.is_some(),
        );
        if !self.update_job {
            let available = self.update_available.is_some()
                && self.update_downloaded.is_none()
                && matches!(self.update_phase, update::UpdatePhase::Available { .. });
            if update::should_download(
                self.config.auto_download_updates,
                self.update_manual_download,
                available,
                busy,
            ) {
                self.start_download();
                return;
            }
            let ready = self.update_downloaded.is_some()
                && matches!(self.update_phase, update::UpdatePhase::Ready { .. });
            if update::should_install(
                self.config.auto_install_updates,
                self.update_install_requested,
                ready,
                busy,
            ) {
                self.begin_install();
            }
        }
    }

    fn begin_install(&mut self) {
        let Some(path) = self.update_downloaded.clone() else {
            return;
        };
        self.update_job = true;
        log::info(&format!("Starting installer … ({})", path.display()));
        let _ = self.library.save();
        if let Err(e) = self.favorites.save() {
            log::warn(&format!("Could not save favorites before update: {e}"));
        }
        self.save_config();
        self.pending_installer = Some(path);
        self.install_tray = self.window_hidden;
        // Same clean exit as the tray Exit: WM_DESTROY -> cleanup -> WM_QUIT.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }

    fn update_tick(&mut self) {
        if self.tick == self.next_update_check {
            self.next_update_check = self.tick.wrapping_add(update::CHECK_INTERVAL_TICKS);
            let can_check = !self.update_job
                && self.update_downloaded.is_none()
                && !matches!(
                    self.update_phase,
                    update::UpdatePhase::Checking
                        | update::UpdatePhase::Downloading
                        | update::UpdatePhase::Ready { .. }
                );
            if can_check {
                self.start_update_check();
            }
        }
        self.run_update_actions();
    }

    fn tick(&mut self) {
        // Thumbnails of imported clips: one per tick, sequential and cheap.
        if let Some(path) = self.thumb_queue.pop_front() {
            match thumbs::save_shell_thumb(&path) {
                Ok(true) => log::info(&format!("Thumbnail created: {}", path.display())),
                Ok(false) => {}
                Err(e) => log::warn(&format!("Thumbnail failed for {}: {e}", path.display())),
            }
            self.invalidate();
        }
        let st = match self.status.lock() {
            Ok(s) => s.clone(),
            Err(_) => return,
        };
        let long_changed = st.long_recording != self.last_status.long_recording;
        let mut changed = st.state != self.last_status.state
            || st.encoder != self.last_status.encoder
            || st.message != self.last_status.message
            || st.video_note != self.last_status.video_note
            || st.error != self.last_status.error
            || st.last_clip != self.last_status.last_clip
            || st.game != self.last_status.game
            || st.webcam != self.last_status.webcam
            || long_changed;
        if self.saved_msg_until != 0 && self.tick >= self.saved_msg_until {
            self.saved_msg_until = 0;
            changed = true;
        }
        if st.message != self.last_status.message && is_saved_notice(&st.message) {
            self.saved_msg_until = self.tick + 8;
        }
        let clip_added = st.clip_count > self.last_clip_count;
        let bookmark_added = st.last_event != self.last_event;
        if clip_added {
            self.last_clip_count = st.clip_count;
            changed = true;
            if st.last_kind == "nopicture" {
                // Clip skipped: no picture (exclusive fullscreen). Show the
                // clear message in the panel and as a toast, with no sound.
                let msg = if st.message.is_empty() {
                    crate::engine::NO_PICTURE_MSG.to_string()
                } else {
                    st.message.clone()
                };
                self.notice = Some(msg.clone());
                if self.config.toast {
                    if let Some(t) = self.toast.as_mut() {
                        t.show(&msg, &self.config.toast_position);
                    }
                }
            } else {
                self.notice = None;
                if st.last_kind != "error" && st.message.contains("default folder") {
                    self.notice = Some(st.message.clone());
                }
                // A clip saved without any audio signal: visible hint in the
                // panel and as a toast (the log has the device details).
                if st.last_no_audio && matches!(st.last_kind.as_str(), "clip" | "long") {
                    self.notice = Some(
                        "Last clip saved without sound: no audio signal reached the recorder."
                            .to_string(),
                    );
                }
                let mut lib_dirty = false;
                if matches!(st.last_kind.as_str(), "clip" | "long") {
                    if let Some(path) = &st.last_clip {
                        self.library.set_no_audio(path, st.last_no_audio);
                        lib_dirty = true;
                    }
                }
                if st.last_kind == "long" {
                    if let (Some(path), Some(sid)) = (&st.last_clip, &st.last_session_id) {
                        self.library.set_session_id(path, sid);
                        lib_dirty = true;
                    }
                }
                // Automatic game tag: the name of the game detected at save time
                // becomes a normal tag (same list and filter as Medal tags).
                if matches!(st.last_kind.as_str(), "clip" | "long" | "screenshot") {
                    if let (Some(path), Some(game)) = (&st.last_clip, &st.last_game) {
                        if self.library.add_tag(path, game) {
                            log::info(&format!(
                                "Game tag '{}' added to {}",
                                game,
                                path.display()
                            ));
                            lib_dirty = true;
                        }
                    }
                }
                if lib_dirty {
                    self.save_library();
                }
                self.reload_gallery();
                if self.config.sound_alerts && st.last_kind != "error" {
                    play_alert(&self.config);
                }
                if self.config.toast {
                    let mut label: String = match st.last_kind.as_str() {
                        "long" => "Long recording saved".to_string(),
                        "screenshot" => "Screenshot saved".to_string(),
                        _ => {
                            if st.message.starts_with("Clip saved") {
                                st.message.clone()
                            } else {
                                "Clip saved".to_string()
                            }
                        }
                    };
                    if st.last_no_audio && matches!(st.last_kind.as_str(), "clip" | "long") {
                        label = "Saved without sound".to_string();
                    }
                    if let Some(t) = self.toast.as_mut() {
                        t.show(&label, &self.config.toast_position);
                    }
                }
            }
        }
        if bookmark_added {
            self.last_event = st.last_event;
            changed = true;
            if self.config.sound_alerts {
                play_alert(&self.config);
            }
            if self.config.toast {
                if let Some(t) = self.toast.as_mut() {
                    t.show("Bookmark set", &self.config.toast_position);
                }
            }
        }
        self.last_status = st;

        self.tick = self.tick.wrapping_add(1);
        let shown = !self.window_hidden && unsafe { IsWindowVisible(self.hwnd).as_bool() };
        // Working set trim: once when the window is hidden/minimized or the
        // engine is paused, never while recording, saving or playing.
        let minimized = unsafe { IsIconic(self.hwnd).as_bool() };
        let saving = self.last_status.message.contains("Saving clip")
            || self.last_status.message.contains("saving");
        let busy = self.last_status.long_recording
            || matches!(self.last_status.state.as_str(), "Recording" | "Starting")
            || saving
            || self.player.is_some()
            || self.editor_rx.is_some();
        let trim_now =
            (self.window_hidden || !shown || minimized || self.last_status.state == "Paused") && !busy;
        if trim_now && !self.trimmed {
            self.trimmed = true;
            trim_working_set();
            // Log the state right after the trim so the line shows the real
            // working set and the real ring arena (not the old value).
            self.log_memory(&self.last_status);
        } else if !trim_now {
            self.trimmed = false;
        }
        // One memory breakdown line per minute, log only (no UI text).
        if self.tick % 120 == 0 {
            self.log_memory(&self.last_status);
        }
        // Watched folders are scanned every 5 s (not continuously), also while
        // the window is hidden to the tray, so externally deleted clips leave
        // the library. Max 2000 entries per folder.
        if self.tick % 10 == 0 {
            if shown && self.view == View::Settings && self.settings_section == Section::Audio {
                let apps = list_audio_apps();
                if apps != self.audio_apps {
                    self.audio_apps = apps;
                    changed = true;
                }
            }
            let dirs = self.config.resolved_watch_dirs();
            let snap = gallery::watch_fingerprint(&dirs, gallery::MAX_FOLDER_ENTRIES);
            if snap != self.watch_snapshot {
                self.reload_gallery();
                changed = true;
            }
            let mut any_missing = !self.clips.is_empty()
                && (self
                    .player_path
                    .as_ref()
                    .is_some_and(|p| !p.is_file())
                    || self
                        .photo
                        .as_ref()
                        .is_some_and(|p| !p.path.is_file()));
            if !any_missing && !self.clips.is_empty() {
                let l = compute(self);
                let area = l.main.cards_area;
                for card in &l.main.cards {
                    if card.rect.bottom() < area.y || card.rect.y > area.bottom() {
                        continue;
                    }
                    if let Some(clip) = self.clips.get(card.index) {
                        let exists = fs::metadata(&clip.path)
                            .map(|m| m.is_file())
                            .unwrap_or(false);
                        if !exists {
                            any_missing = true;
                            break;
                        }
                    }
                }
            }
            if any_missing {
                self.reload_gallery();
                changed = true;
            }
        }
        // Drive space every 10 s, theme every 5 s, tray tip only on change.
        if shown && self.tick % 20 == 0 {
            self.drive = storage::drive_space(&self.config.resolved_save_dir());
        }
        if shown && self.tick % 10 == 0 {
            let th = Theme::detect();
            if th != self.theme {
                self.theme = th;
                th.apply_titlebar(self.hwnd);
                if let Some(t) = self.toast.as_mut() {
                    t.set_theme(th);
                }
                changed = true;
            }
        }
        if self.tick % 10 == 0 || long_changed {
            self.update_tray_tip();
        }
        self.editor_tick();
        if self.view == View::Player && self.player.is_some() {
            changed = true;
        }
        // Automatic update checks (startup delay, then every 6 hours) and
        // pending download/install steps. No extra timer, no idle work.
        let before_update = self.update_phase.clone();
        self.update_tick();
        if self.update_phase != before_update {
            changed = true;
        }
        self.sync_discord();
        self.sync_voice();
        self.sync_input_overlay();
        // Live mic level: repaint only when the visible level actually changes.
        let mic_now = if self.microphone_is_off() {
            0.0
        } else {
            self.last_status
                .mic_stats
                .as_ref()
                .map(|s| (s.snapshot().mic_level * 2.5).clamp(0.0, 1.0))
                .unwrap_or(0.0)
        };
        let mic_changed = (mic_now - self.last_mic).abs() >= 0.02;
        self.last_mic = mic_now;
        if mic_changed && shown && (self.mic_test || self.view == View::Main) {
            changed = true;
        }
        if changed {
            self.invalidate();
        }
    }

    /// Writes the memory breakdown to the log file (never into the UI).
    fn log_memory(&self, st: &Status) {
        let (ws, private) = process_memory_bytes();
        let mb = |b: usize| b as f64 / (1024.0 * 1024.0);
        let mem = &st.mem;
        let nv12 = crate::mem::MemCounters::get(&mem.capture_nv12);
        let staging = crate::mem::MemCounters::get(&mem.capture_staging);
        let wgc_pool = crate::mem::MemCounters::get(&mem.capture_wgc_pool);
        let wgc_tex = crate::mem::MemCounters::get(&mem.capture_wgc_textures);
        let last_frame = crate::mem::MemCounters::get(&mem.capture_last_frame);
        let enc_frames = crate::mem::MemCounters::get(&mem.encoder_queue_frames);
        let enc_bytes = crate::mem::MemCounters::get(&mem.encoder_queue_bytes);
        let enc_out = crate::mem::MemCounters::get(&mem.encoder_output_buffer);
        let (thumb_count, thumb_bytes, photo_bitmap, player_bitmap) = self
            .renderer
            .as_ref()
            .map(|r| r.memory_report())
            .unwrap_or((0, 0, 0, 0));
        let photo_data = self
            .photo
            .as_ref()
            .map(|p| p.bgra.len())
            .unwrap_or(0);
        let player_data = self
            .player_frame
            .as_ref()
            .map(|f| f.bgra.len())
            .unwrap_or(0);
        let watch_dirs = self.config.resolved_watch_dirs().len();
        log::info(&format!(
            "Memory: WS {:.1} MB, private {:.1} MB | ring video: {} slots, {:.1} MB payload / {:.1} MB limit, arena {:.1} MB | audio {:.1} MB (limit {:.1} MB), mic {:.1} MB (limit {:.1} MB) | bridge {:.1} MB | capture: NV12 {:.1} MB, staging {:.1} MB, WGC pool {} textures {:.1} MB, last frame {:.1} MB | MF buffers: encoder queue {} frames {:.1} MB, output buffer {:.1} MB | library thumbnails: {} bitmaps {:.1} MB | player open {}: bitmap {:.1} MB, frame data {:.1} MB; photo bitmap {:.1} MB, photo data {:.1} MB | watch: {} dirs, {} snapshot entries, {} clips, {} library entries, {} thumb queue",
            ws as f64 / (1024.0 * 1024.0),
            private as f64 / (1024.0 * 1024.0),
            st.mem_video_slots,
            mb(st.mem_video_bytes),
            mb(st.mem_video_limit),
            mb(st.mem_video_arena),
            mb(st.mem_audio_bytes),
            mb(st.mem_audio_limit),
            mb(st.mem_mic_bytes),
            mb(st.mem_mic_limit),
            mb(st.mem_bridge_bytes),
            mb(nv12),
            mb(staging),
            wgc_tex,
            mb(wgc_pool),
            mb(last_frame),
            enc_frames,
            mb(enc_bytes),
            mb(enc_out),
            thumb_count,
            mb(thumb_bytes),
            if self.player.is_some() { "yes" } else { "no" },
            mb(player_bitmap),
            mb(player_data),
            mb(photo_bitmap),
            mb(photo_data),
            watch_dirs,
            self.watch_snapshot.len(),
            self.clips.len(),
            self.library.clips.len(),
            self.thumb_queue.len(),
        ));
    }

    fn paint(&mut self) {
        let Some(mut renderer) = self.renderer.take() else {
            return;
        };
        let res = renderer.paint(self.hwnd, self);
        self.renderer = Some(renderer);
        if let Err(e) = res {
            log::warn(&format!("Drawing failed: {e:#}"));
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
        for i in 0..SETTINGS_SECTION_COUNT {
            self.settings_scroll[i] = self.settings_scroll[i].clamp(0.0, l.settings.max_scroll);
        }
        self.popup = None;
        self.ctx_menu = None;
        self.invalidate();
    }

    fn cleanup(&mut self) {
        log::info("Shutdown: cleaning up (tray, player, editor, engine).");
        self.unregister_all();
        if self.import.is_some() || !self.thumb_queue.is_empty() {
            let _ = self.library.save();
        }
        self.popup = None;
        if let Some(tray) = self.tray.as_mut() {
            tray.remove();
        }
        // Close player decoder and toast first, then stop the engine. Wait for
        // a running editor export before the process ends.
        self.player.take();
        self.player_frame = None;
        self.player_path = None;
        self.editor = None;
        self.editor_rx = None;
        if self.editor_join.as_ref().is_some_and(|j| !j.is_finished()) {
            log::info("Shutdown: waiting for the editor export to finish ...");
        }
        self.finish_editor_join();
        self.toast.take();
        if let Some(d) = self.discord.take() {
            log::info("Discord presence stopped.");
            d.shutdown();
        }
        if let Some(v) = self.voice.take() {
            log::info("Voice clipping: stopped.");
            v.shutdown();
        }
        if let Some(w) = self.input_overlay.take() {
            w.stop();
            log::info("Input hooks: stopped.");
        }
        if let Some(engine) = self.engine.take() {
            log::info("Exit requested; waiting for capture threads ...");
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

fn app_key(name: &str) -> String {
    let trimmed = name.trim();
    let base = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    let stem = base
        .strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".EXE"))
        .unwrap_or(base);
    stem.trim().to_lowercase()
}

fn play_alert(config: &Config) {
    if !config.clip_sound_enabled {
        return;
    }
    let vol = config.clip_sound_volume.clamp(0.0, 1.0);
    if vol <= 0.001 {
        return;
    }
    // Short soft tone at the configured volume, played on its own thread so
    // the UI stays responsive.
    std::thread::spawn(move || unsafe {
        use windows::Win32::Media::Audio::{
            waveOutClose, waveOutOpen, waveOutPrepareHeader, waveOutUnprepareHeader,
            waveOutWrite, CALLBACK_NULL, HWAVEOUT, WAVEFORMATEX, WAVEHDR, WAVE_FORMAT_PCM,
            WAVE_MAPPER,
        };
        let rate = 48_000u32;
        let dur = 0.09f32;
        let n = (rate as f32 * dur) as usize;
        let mut pcm: Vec<i16> = Vec::with_capacity(n);
        for i in 0..n {
            let t = i as f32 / rate as f32;
            let env = 1.0 - i as f32 / n as f32;
            let s = (t * 880.0 * 2.0 * std::f32::consts::PI).sin() * 0.22 * vol * env;
            pcm.push((s.clamp(-1.0, 1.0) * 32767.0) as i16);
        }
        let fmt = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 1,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * 2,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut handle = HWAVEOUT::default();
        if waveOutOpen(Some(&mut handle), WAVE_MAPPER, &fmt, 0, 0, CALLBACK_NULL) != 0 {
            return;
        }
        let mut hdr = Box::new(WAVEHDR {
            lpData: windows::core::PSTR(pcm.as_mut_ptr() as *mut u8),
            dwBufferLength: (pcm.len() * 2) as u32,
            dwBytesRecorded: 0,
            dwUser: 0,
            dwFlags: 0,
            dwLoops: 0,
            lpNext: std::ptr::null_mut(),
            reserved: 0,
        });
        if waveOutPrepareHeader(handle, &mut *hdr, size_of::<WAVEHDR>() as u32) != 0 {
            let _ = waveOutClose(handle);
            return;
        }
        if waveOutWrite(handle, &mut *hdr, size_of::<WAVEHDR>() as u32) == 0 {
            std::thread::sleep(std::time::Duration::from_millis(160));
        }
        let _ = waveOutUnprepareHeader(handle, &mut *hdr, size_of::<WAVEHDR>() as u32);
        let _ = waveOutClose(handle);
    });
}

/// Where the WhatsApp entry sends the file: the desktop app when installed,
/// otherwise WhatsApp Web in the default browser.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ShareTarget {
    App(PathBuf),
    Web,
}

/// Pure choice of the WhatsApp target so it can be unit-tested.
fn whatsapp_target_in(local: Option<&Path>, exists: &dyn Fn(&Path) -> bool) -> ShareTarget {
    if let Some(local) = local {
        for rel in ["Programs\\WhatsApp\\WhatsApp.exe", "WhatsApp\\WhatsApp.exe"] {
            let p = local.join(rel);
            if exists(&p) {
                return ShareTarget::App(p);
            }
        }
    }
    ShareTarget::Web
}

fn whatsapp_target() -> ShareTarget {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    whatsapp_target_in(local.as_deref(), &|p| p.exists())
}

/// Puts the file into the Windows clipboard as CF_HDROP (a file list), like
/// Explorer's Copy: it can be pasted into Discord, chats and Explorer.
fn copy_file_to_clipboard(hwnd: HWND, path: &Path) -> Result<()> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::UI::Shell::DROPFILES;
    const CF_HDROP_FORMAT: u32 = 15;
    let wide: Vec<u16> = path.to_string_lossy().encode_utf16().collect();
    // DROPFILES header, path, double NUL terminator.
    let header = size_of::<DROPFILES>();
    let bytes = header + (wide.len() + 2) * 2;
    unsafe {
        OpenClipboard(hwnd).context("OpenClipboard")?;
        let _ = EmptyClipboard();
        let res = (|| -> Result<()> {
            let h = GlobalAlloc(GMEM_MOVEABLE, bytes).context("GlobalAlloc")?;
            let p = GlobalLock(h) as *mut u8;
            if p.is_null() {
                return Err(anyhow!("GlobalLock failed"));
            }
            std::ptr::write_bytes(p, 0, bytes);
            let df = DROPFILES {
                pFiles: header as u32,
                pt: windows::Win32::Foundation::POINT { x: 0, y: 0 },
                fNC: false.into(),
                fWide: true.into(),
            };
            std::ptr::write_unaligned(p as *mut DROPFILES, df);
            std::ptr::copy_nonoverlapping(
                wide.as_ptr() as *const u8,
                p.add(header),
                wide.len() * 2,
            );
            let _ = GlobalUnlock(h);
            SetClipboardData(CF_HDROP_FORMAT, HANDLE(h.0)).context("SetClipboardData(CF_HDROP)")?;
            // Explorer and chats should copy the file, not move it.
            let effect = RegisterClipboardFormatW(w!("Preferred DropEffect"));
            if effect != 0 {
                if let Ok(h2) = GlobalAlloc(GMEM_MOVEABLE, 4) {
                    let p2 = GlobalLock(h2) as *mut u32;
                    if !p2.is_null() {
                        *p2 = 1; // DROPEFFECT_COPY
                        let _ = GlobalUnlock(h2);
                        let _ = SetClipboardData(effect, HANDLE(h2.0));
                    }
                }
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        res
    }
}

fn copy_to_clipboard(hwnd: HWND, text: &str) -> Result<()> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    const CF_UNICODETEXT: u32 = 13;
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * 2;
    unsafe {
        OpenClipboard(hwnd).context("OpenClipboard")?;
        let _ = EmptyClipboard();
        let res = (|| -> Result<()> {
            let h = GlobalAlloc(GMEM_MOVEABLE, bytes).context("GlobalAlloc")?;
            let p = GlobalLock(h);
            if p.is_null() {
                return Err(anyhow!("GlobalLock failed"));
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, p as *mut u8, bytes);
            let _ = GlobalUnlock(h);
            SetClipboardData(CF_UNICODETEXT, HANDLE(h.0)).context("SetClipboardData")?;
            Ok(())
        })();
        let _ = CloseClipboard();
        res
    }
}

// ----------------------------------------------------------------------
// Window class and message loop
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
            return Err(anyhow!("Could not register the window class"));
        }
    }
    Ok(())
}

/// Window procedure entry: catches panics so they never unwind across the
/// Win32 callback boundary (which would abort the process). The panic hook
/// logs message and backtrace; the app keeps running.
unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wnd_proc_inner(hwnd, msg, wparam, lparam)
    })) {
        Ok(result) => result,
        Err(payload) => {
            let reason = log::panic_message(payload.as_ref());
            log::error(&format!(
                "Panic in the window procedure handled (message 0x{msg:04X}): {reason}; the app continues."
            ));
            LRESULT(0)
        }
    }
}

unsafe fn wnd_proc_inner(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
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
                "saintclip – {} saves the last {} s",
                crate::config::hotkey_label(&app.config.hotkey),
                app.config.clip_seconds
            );
            match tray.add(&tip) {
                Ok(()) => log::info("Tray icon rebuilt after Explorer restart."),
                Err(e) => log::warn(&format!("Could not set the tray icon: {e:#}")),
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
        WM_GETMINMAXINFO => {
            let mmi = lparam.0 as *mut MINMAXINFO;
            if !mmi.is_null() {
                let s = app.scale.max(1.0);
                let style = WS_OVERLAPPEDWINDOW;
                let dpi = {
                    let d = GetDpiForWindow(hwnd).max(96);
                    d
                };
                let mut rc = RECT {
                    left: 0,
                    top: 0,
                    right: (MIN_CLIENT_W * s).round() as i32,
                    bottom: (MIN_CLIENT_H * s).round() as i32,
                };
                let _ = AdjustWindowRectExForDpi(&mut rc, style, false, WINDOW_EX_STYLE(0), dpi);
                (*mmi).ptMinTrackSize.x = rc.right - rc.left;
                (*mmi).ptMinTrackSize.y = rc.bottom - rc.top;
            }
            LRESULT(0)
        }
        WM_SIZE => {
            app.resize_renderer();
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if new_dpi > 0 {
                app.scale = (new_dpi as f32 / 96.0).max(1.0);
            }
            let was_maximized = IsZoomed(hwnd).as_bool();
            let suggested = lparam.0 as *const RECT;
            if !app.fullscreen {
                if was_maximized {
                    // A maximized window must be maximized again at the new DPI.
                    // The suggested rectangle is the restored size and wrong here.
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                } else if !suggested.is_null() {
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
            }
            app.resize_renderer();
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_ID {
                app.tick();
            } else if wparam.0 == ANIM_TIMER_ID {
                let _ = InvalidateRect(hwnd, None, false);
                let active = app.renderer.as_ref().is_some_and(|r| r.anim_active());
                if !active {
                    let _ = KillTimer(hwnd, ANIM_TIMER_ID);
                }
            } else if wparam.0 == VOLUME_TIMER_ID {
                app.volume_hover_tick();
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
        WM_CHAR => {
            if let Some(ch) = char::from_u32(wparam.0 as u32) {
                app.on_char(ch);
            }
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
        WM_MOUSELEAVE => {
            app.on_mouse_leave();
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            app.on_right_click(x, y);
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
        WM_IMPORT_STEP => {
            app.import_step();
            LRESULT(0)
        }
        WM_DROPFILES => {
            app.handle_drop(HDROP(wparam.0 as *mut c_void));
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
                    let hotkey = crate::config::hotkey_label(&app.config.hotkey);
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
                if let Some(t) = app.toast.as_mut() {
                    t.set_theme(th);
                }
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
            // Do not exit: hide to the tray.
            if app.hotkey_target.is_some() {
                app.cancel_hotkey_capture();
            }
            app.popup = None;
            app.ctx_menu = None;
            app.share_menu = None;
            app.rename = None;
            app.tag_edit = None;
            app.album_modal = None;
            app.album_pick = None;
            if app.fullscreen {
                app.toggle_fullscreen();
            }
            app.detach_editor();
            if app.player.take().is_some() {
                app.reset_volume_ui();
                app.player_frame = None;
                app.player_path = None;
                app.view = View::Main;
                log::info("Window hidden to tray; player closed, decoder released.");
            }
            app.window_hidden = true;
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_UPDATE_EVENT => {
            app.poll_update();
            LRESULT(0)
        }
        WM_EXIT_FOR_UPDATE => {
            log::info("Exit requested for update (window will be destroyed).");
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_QUERYENDSESSION => {
            log::info(&format!(
                "Windows is ending the session (WM_QUERYENDSESSION, flags 0x{:X}); app allows shutdown.",
                lparam.0
            ));
            LRESULT(1)
        }
        WM_ENDSESSION => {
            let ending = wparam.0 != 0;
            log::info(&format!(
                "Windows session end notification (WM_ENDSESSION, ending={ending})."
            ));
            if ending {
                log::info("Session end: cleaning up and exiting with code 0.");
                app.cleanup();
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            log::info("Main window destroyed (WM_DESTROY); cleaning up and exiting with code 0.");
            app.cleanup();
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Starts the engine and UI and runs until exit. `tray_only` (autostart with
/// `--tray`) and the "Start minimized to tray" option keep the window hidden;
/// tray and hotkeys stay active.
pub fn run_ui(config: Config, startup_warning: Option<String>, tray_only: bool) -> Result<UiExit> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let hide_on_start = tray_only || config.start_minimized;
    let (engine, status) = start_engine(config.clone());
    let taskbar_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    let hinstance: HINSTANCE = unsafe { GetModuleHandleW(None)?.into() };
    let window_icon = create_app_icon(32)?;
    register_window_class(hinstance, window_icon)?;

    let sys = autotune::detect();
    let renderer = Renderer::new().context("Direct2D/DirectWrite could not be initialized")?;
    let theme = Theme::detect();
    let monitors = capture::enumerate_monitors();
    let mic_devices = list_microphones();
    let cameras = webcam::list_cameras();
    if cameras.is_empty() && config.webcam_overlay {
        log::info("Webcam overlay: no camera found.");
    }
    let audio_apps = list_audio_apps();
    let save_dir = config.resolved_save_dir();
    let watch_dirs = config.resolved_watch_dirs();
    let library = Library::load();
    let (mut raw_clips, capped) = gallery::list_from_dirs(&watch_dirs, gallery::MAX_FOLDER_ENTRIES);
    for clip in &mut raw_clips {
        clip.session_id = library.session_id(&clip.path);
    }
    let mut clips = gallery::group_sessions(raw_clips);
    gallery::sort_clips(&mut clips, SortOrder::Newest);
    let saved_sort = match config.sort_order.as_str() {
        "oldest" => SortOrder::Oldest,
        "largest" => SortOrder::Largest,
        "name" => SortOrder::Name,
        _ => SortOrder::Newest,
    };
    let folder_notice = if capped.is_empty() {
        None
    } else {
        Some(format!(
            "Entry limit reached ({} per folder): {}",
            gallery::MAX_FOLDER_ENTRIES,
            capped
                .iter()
                .map(|d| d.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(", ")
        ))
    };
    let watch_snapshot = gallery::watch_fingerprint(&watch_dirs, gallery::MAX_FOLDER_ENTRIES);
    let used_bytes: u64 = watch_dirs.iter().map(|d| storage::dir_size(d)).sum();

    let voice_lang = voice::detect_language();
    match &voice_lang {
        Some(lang) => log::info(&format!(
            "Voice clipping: speech language available: {lang}"
        )),
        None => log::info(
            "Voice clipping: speech recognition not available on this PC. The voice clipping switch stays visible but cannot listen.",
        ),
    }
    let discord_presence = if discord::app_id_configured() {
        Some(discord::DiscordPresence::start())
    } else {
        None
    };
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
        client_w: INITIAL_W,
        client_h: INITIAL_H,
        view: View::Main,
        clips,
        shown: Vec::new(),
        monitors,
        mic_devices,
        cameras,
        audio_apps,
        gallery_scroll: 0.0,
        settings_scroll: [0.0; SETTINGS_SECTION_COUNT],
        settings_nav_scroll: 0.0,
        last_clip_count: 0,
        last_event: 0,
        last_status: Status::default(),
        mouse: (-1000.0, -1000.0),
        mouse_down: false,
        kb_focus: None,
        drag: None,
        popup: None,
        ctx_menu: None,
        share_menu: None,
        rename: None,
        auto_status: None,
        sys,
        cap_cache: Mutex::new(HashMap::new()),
        notice: startup_warning.clone(),
        hotkeys: Vec::new(),
        hotkey_target: None,
        favorites: Favorites::load(),
        library,
        active_album: None,
        tag_filter: Vec::new(),
        selected_clips: HashSet::new(),
        album_scroll: 0.0,
        import: None,
        thumb_queue: VecDeque::new(),
        tag_edit: None,
        album_modal: None,
        album_pick: None,
        confirm_remove: None,
        confirm_delete: None,
        saved_msg_until: 0,
        folder_notice,
        watch_snapshot,
        sort_order: saved_sort,
        filter: Filter::All,
        tab: Tab::Library,
        search: String::new(),
        search_focus: false,
        settings_section: Section::RecorderSettings,
        settings_search: String::new(),
        settings_search_focus: false,
        audio_drag: None,
        autostart: autostart::is_enabled(),
        mic_test: false,
        last_mic: 0.0,
        player: None,
        photo: None,
        photo_seq: 0,
        player_path: None,
        player_frame: None,
        volume_open: false,
        volume_hover_since: None,
        volume_close_at: None,
        volume_drag: false,
        timeline_drag: None,
        timeline_drag_sent: None,
        timeline_seek_at: None,
        editor_cancel: None,
        editor: None,
        editor_rx: None,
        editor_join: None,
        used_bytes,
        drive: storage::drive_space(&save_dir),
        fullscreen: false,
        saved_placement: None,
        taskbar_created_msg: taskbar_msg,
        icon: window_icon,
        tick: 0,
        last_tip: String::new(),
        window_hidden: hide_on_start,
        trimmed: false,
        update_phase: update::UpdatePhase::Idle,
        update_available: None,
        update_downloaded: None,
        update_inbox: Arc::new(Mutex::new(Vec::new())),
        update_job: false,
        update_manual_download: false,
        update_install_requested: false,
        next_update_check: update::STARTUP_CHECK_TICKS,
        pending_installer: None,
        install_tray: false,
        discord: discord_presence,
        discord_last: None,
        discord_game: None,
        discord_status_last: "Discord: off".to_string(),
        voice_lang,
        voice: None,
        voice_last_active: None,
        voice_status_last: String::new(),
        voice_start_error: None,
        input_overlay: None,
        input_overlay_failed: false,
        input_hook_params: None,
    });
    app.refresh_shown();
    app.refresh_profiles();

    let style = WS_OVERLAPPEDWINDOW;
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
    .context("Could not create the main window")?;
    app.hwnd = hwnd;
    unsafe {
        DragAcceptFiles(hwnd, true);
    }
    app.reload_gallery();

    // Size: 1280 x 800 logical pixels, scaled with the window DPI and fitted
    // to the work area.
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
    let desired_client_w = (INITIAL_W * app.scale).round() as i32;
    let desired_client_h = (INITIAL_H * app.scale).round() as i32;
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
        outer_w = work_w;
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
                "saintclip – {} saves the last {} s",
                crate::config::hotkey_label(&config.hotkey),
                config.clip_seconds
            );
            if let Err(e) = tray.add(&tip) {
                log::warn(&format!("Could not set the tray icon: {e:#}"));
            }
            app.tray = Some(tray);
            app.last_tip = tip;
        }
        Err(e) => log::warn(&format!("Could not create the tray icon: {e:#}")),
    }

    // Toast (hidden until a clip is saved)
    match Toast::new() {
        Ok(mut t) => {
            t.set_theme(theme);
            app.toast = Some(t);
        }
        Err(e) => log::warn(&format!("Could not create the toast: {e:#}")),
    }

    // Hotkeys (clip, extra, screenshot, long recording, bookmark, game toggle)
    app.register_startup();

    unsafe {
        if hide_on_start {
            log::info("Start minimized to tray: window stays hidden, tray icon and hotkeys are active.");
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = UpdateWindow(hwnd);
        }
        // 500 ms tick: idle UI wakes only twice per second and repaints only
        // when something actually changed.
        let _ = SetTimer(hwnd, TIMER_ID, 500, None);
    }
    app.tick();

    // Message loop. Every way out is logged with reason and exit code.
    let mut msg = MSG::default();
    let (exit_reason, exit_code) = unsafe {
        loop {
            let r = GetMessageW(&mut msg, None, 0, 0);
            if r.0 == 0 {
                break ("WM_QUIT received", msg.wParam.0 as i32);
            }
            if r.0 == -1 {
                log::error(&format!(
                    "Message loop error: GetMessageW failed ({:?}); the app exits.",
                    windows::Win32::Foundation::GetLastError()
                ));
                break ("GetMessageW failed", 1);
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    };
    log::info(&format!(
        "UI message loop ended: {exit_reason} (exit code {exit_code})."
    ));

    let exit = UiExit {
        installer: app.pending_installer.take(),
        tray: app.install_tray,
    };
    drop(app);
    log::info("saintclip stopped.");
    Ok(exit)
}

/// Characters Windows does not allow in a file name.
const INVALID_NAME_CHARS: [char; 9] = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

/// Returns the not allowed characters that occur in `raw`, in check order.
fn invalid_name_chars(raw: &str) -> Vec<char> {
    INVALID_NAME_CHARS
        .iter()
        .copied()
        .filter(|c| raw.contains(*c))
        .collect()
}

/// Short notice for a rename that contains not allowed characters.
fn invalid_name_notice(bad: &[char]) -> String {
    let list: Vec<String> = bad.iter().map(|c| c.to_string()).collect();
    format!(
        "These characters are not allowed in a file name: {}",
        list.join(" ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_reports_not_allowed_characters() {
        assert!(invalid_name_chars("saint clip 2").is_empty());
        assert!(invalid_name_chars("saint übung clip").is_empty());
        assert_eq!(invalid_name_chars("a:b?c"), vec![':', '?']);
        assert_eq!(
            invalid_name_chars("x/y\\z").len(),
            2,
            "slash and backslash are both reported"
        );
        let msg = invalid_name_notice(&[':', '?']);
        assert!(msg.contains("not allowed"));
        assert!(msg.contains(":"));
        assert!(msg.contains("?"));
    }

    #[test]
    fn desired_hotkeys_skip_empty_hotkeys() {
        let mut c = Config::default();
        c.hotkey.clear();
        c.extra_hotkeys[0].key.clear();
        c.screenshot_hotkey.clear();
        c.game_toggle_hotkey.clear();
        let list = desired_hotkeys(&c);
        let ids: Vec<i32> = list.iter().map(|(id, _)| *id).collect();
        assert!(!ids.contains(&HOTKEY_ID));
        assert!(!ids.contains(&HKID_EXTRA_BASE));
        assert!(!ids.contains(&HKID_SCREENSHOT));
        assert!(!ids.contains(&HKID_GAME_TOGGLE));
        assert!(ids.contains(&HKID_LONG));
        assert!(ids.contains(&HKID_BOOKMARK));

        c.hotkey = "F9".into();
        let list = desired_hotkeys(&c);
        assert!(list.contains(&(HOTKEY_ID, Hotkey { modifiers: 0, vk: 0x78 })));
    }

    #[test]
    fn short_path_keeps_the_file_name() {
        let long = r"C:\Program Files (x86)\Steam\steamapps\common\Geometry Dash\GeometryDash.exe";
        let shown = crate::ui::layout::short_path(long, 40);
        assert!(shown.starts_with('…'));
        assert!(shown.ends_with("GeometryDash.exe"));
        assert!(shown.chars().count() <= 42);
        assert_eq!(crate::ui::layout::short_path(r"C:\Game\a.exe", 40), r"C:\Game\a.exe");
    }

    #[test]
    fn profile_summary_shows_profile_without_theoretical_buffer() {
        let c = Config::default();
        let text = crate::autotune::profile_summary(&c.profiles.balanced, 1920, 1080);
        assert!(text.contains("1920×1080"));
        assert!(text.contains("60 fps"));
        assert!(text.contains("encoder"));
        assert!(!text.contains("buffer"));
    }

    #[test]
    fn whatsapp_target_prefers_the_desktop_app() {
        let local = Path::new(r"C:\Users\x\AppData\Local");
        let app = local.join("Programs\\WhatsApp\\WhatsApp.exe");
        assert_eq!(
            whatsapp_target_in(Some(local), &|p| p == app),
            ShareTarget::App(app.clone())
        );
        let legacy = local.join("WhatsApp\\WhatsApp.exe");
        assert_eq!(
            whatsapp_target_in(Some(local), &|p| p == legacy),
            ShareTarget::App(legacy.clone())
        );
        assert_eq!(
            whatsapp_target_in(Some(local), &|_| false),
            ShareTarget::Web
        );
        assert_eq!(whatsapp_target_in(None, &|_| true), ShareTarget::Web);
    }
}
