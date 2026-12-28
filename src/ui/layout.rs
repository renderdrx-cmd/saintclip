//! Layout for all views (logical pixels * DPI scale). Used for drawing and
//! hit testing, so both always agree.

use super::{Act, CtxAct, Filter, HotkeyTarget, PopupKind, Section, ShareAct, SliderId};
use crate::gallery::SortOrder;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
}

/// Spacing scale in logical pixels: 4, 8, 12, 16, 24, 32.
pub const SPACE_1: f32 = 4.0;
pub const SPACE_2: f32 = 8.0;
pub const SPACE_3: f32 = 12.0;
pub const SPACE_4: f32 = 16.0;
pub const SPACE_5: f32 = 24.0;
pub const SPACE_6: f32 = 32.0;

/// One gallery card.
#[derive(Debug, Clone)]
pub struct Card {
    /// Index into `app.clips`.
    pub index: usize,
    pub rect: Rect,
    pub thumb: Rect,
    pub star: Rect,
    /// Selection checkbox hit area in the top left corner of the thumbnail.
    pub select: Rect,
    /// Three-dot button in the name/meta row (same menu as right click).
    pub more: Rect,
    /// Share button next to the three-dot button.
    pub share: Rect,
}

#[derive(Debug, Clone)]
pub struct AlbumRow {
    pub name: String,
    pub rect: Rect,
    pub count: usize,
    pub is_all: bool,
}

#[derive(Debug, Clone)]
pub struct TagEditLayout {
    pub panel: Rect,
    pub input: Rect,
    pub ok: Rect,
    pub cancel: Rect,
    pub chips: Vec<(String, Rect)>,
    pub suggestions: Vec<(String, Rect)>,
}

pub struct CtxLayout {
    pub panel: Rect,
    pub items: Vec<(&'static str, CtxAct, Rect)>,
}

pub struct ShareLayout {
    pub panel: Rect,
    pub items: Vec<(&'static str, ShareAct, Rect)>,
    /// Short warning under the rows when the file is too large for Discord.
    pub warn: Option<(&'static str, Rect)>,
}

/// Discord rejects uploads above 20 MB without Nitro.
pub const DISCORD_LIMIT_BYTES: u64 = 20 * 1024 * 1024;

/// Short, honest hint for the share menu when the file is over the Discord
/// limit; `None` when the file fits or its size is unknown.
pub fn discord_size_hint(size: u64) -> Option<&'static str> {
    if size > DISCORD_LIMIT_BYTES {
        Some("Over 20 MB: Discord rejects this file without Nitro.")
    } else {
        None
    }
}

pub struct ModalLayout {
    pub panel: Rect,
    pub input: Rect,
    pub ok: Rect,
    pub cancel: Rect,
}

pub struct MainLayout {
    pub sidebar: Rect,
    pub logo: Rect,
    pub nav_library: Rect,
    pub nav_favorites: Rect,
    pub albums_title: Rect,
    pub albums_area: Rect,
    pub max_album_scroll: f32,
    pub new_album: Rect,
    pub album_rows: Vec<AlbumRow>,
    pub import_clips: Rect,
    pub import_medal: Rect,
    pub album_select_all: Rect,
    pub album_assign: Rect,
    pub album_rename: Rect,
    pub album_delete: Rect,
    pub tag_filters: Vec<(String, Rect)>,
    pub import_row: Option<Rect>,
    pub import_cancel: Option<Rect>,
    pub storage: Rect,
    pub version: Rect,
    pub gear: Rect,
    pub content: Rect,
    pub status: Rect,
    pub message: Rect,
    pub mic_label: Rect,
    pub mic_bar: Rect,
    pub quick_long: Rect,
    pub quick_shot: Rect,
    pub search: Rect,
    pub filters: Vec<(Filter, Rect)>,
    pub sort: Rect,
    /// Selection bar shown above the cards while clips are selected.
    pub sel_bar: Rect,
    pub sel_select_all: Rect,
    pub sel_album: Rect,
    pub sel_fav: Rect,
    pub sel_delete: Rect,
    pub sel_clear: Rect,
    pub cards_area: Rect,
    /// Action button of the empty library state (zero when the list is not empty).
    pub empty_action: Rect,
    pub cards: Vec<Card>,
    pub max_scroll: f32,
    pub scrollbar: Option<(Rect, Rect)>,
    pub ctx: Option<CtxLayout>,
    pub rename: Option<ModalLayout>,
    pub tag_edit: Option<TagEditLayout>,
    pub album_modal: Option<ModalLayout>,
    pub confirm_remove: Option<ModalLayout>,
    pub confirm_delete: Option<ModalLayout>,
}

pub struct EditorLayout {
    pub back: Rect,
    pub title: Rect,
    pub save: Rect,
    pub video: Rect,
    pub timeline: Rect,
    pub text_field: Rect,
    pub text_clear: Rect,
    pub size_btns: Vec<(crate::editor::TextSize, Rect)>,
    pub color_btns: Vec<(crate::editor::TextColor, Rect)>,
    pub sticker_btns: Vec<(crate::editor::Sticker, Rect)>,
    pub play: Rect,
    pub speed_btns: Vec<(crate::editor::Speed, Rect)>,
    pub info: Rect,
    pub status: Rect,
    pub hint: Rect,
}

pub struct PlayerLayout {
    pub back: Rect,
    pub edit: Rect,
    pub title: Rect,
    pub tags: Rect,
    pub star: Rect,
    pub share: Rect,
    pub folder: Rect,
    pub fullscreen: Rect,
    pub delete: Rect,
    pub video: Rect,
    pub play: Rect,
    pub minus5: Rect,
    pub plus5: Rect,
    pub timeline: Rect,
    pub time: Rect,
    pub mute: Rect,
    /// Vertical volume bar that opens above the mute icon on hover.
    pub volume: Rect,
    /// Audio track switch (game / microphone) when the file has two tracks.
    pub audio_track: Rect,
    /// Previous/next image buttons in the photo view.
    pub prev: Rect,
    pub next: Rect,
    pub photo_info: Rect,
}

#[derive(Debug, Clone)]
pub enum WKind {
    Sub,
    Text,
    /// Small dimmed second line (e.g. game path under the game name).
    DimText,
    Divider,
    Toggle,
    /// Toggle drawn dimmed/off and without an action (feature not configured).
    ToggleDisabled,
    Segs(Vec<SegOption>),
    Dropdown,
    Slider { frac: f32, enabled: bool },
    Hotkey { key: String, capturing: bool },
    Button { primary: bool },
    Meter { level: f32 },
    AudioRow { checked: bool, frac: f32, enabled: bool, icon: AudioIcon },
}

#[derive(Debug, Clone)]
pub enum AudioIcon {
    Game,
    Microphone,
    ClipSound,
    App(String),
}

/// Click area of the checkbox in a Recording Audio row.
pub fn audio_check_rect(r: Rect, s: f32) -> Rect {
    let size = 20.0 * s;
    Rect::new(r.x + 14.0 * s, r.y + (r.h - size) * 0.5, size, size)
}

/// Slider area in a Recording Audio row (before the percent text).
pub fn audio_slider_rect(r: Rect, s: f32) -> Rect {
    let w = 190.0 * s;
    let h = 28.0 * s;
    Rect::new(r.right() - 64.0 * s - w, r.y + (r.h - h) * 0.5, w, h)
}

/// One option inside a segmented control.
#[derive(Debug, Clone)]
pub struct SegOption {
    pub value: &'static str,
    pub label: &'static str,
    pub enabled: bool,
}

/// One generic settings widget (drawn and clicked via its action).
#[derive(Debug, Clone)]
pub struct Widget {
    pub rect: Rect,
    pub kind: WKind,
    pub label: String,
    pub value: String,
    pub active: String,
    pub act: Option<Act>,
    /// Row index for per-row controls (e.g. custom game list).
    pub row: usize,
}

pub struct SettingsLayout {
    pub sidebar: Rect,
    pub logo: Rect,
    pub back: Rect,
    pub search: Rect,
    /// Visible area for the page list in the sidebar (clips scrolled rows).
    pub nav_area: Rect,
    /// Group title, header rect, and the visible page rows of the group.
    pub nav_groups: Vec<(String, Rect, Vec<(Section, Rect)>)>,
    pub version: Rect,
    pub content: Rect,
    pub widgets: Vec<Widget>,
    pub max_scroll: f32,
    pub scrollbar: Option<(Rect, Rect)>,
    pub max_nav_scroll: f32,
    pub nav_scrollbar: Option<(Rect, Rect)>,
}

pub struct Layout {
    pub scale: f32,
    pub main: MainLayout,
    pub player: PlayerLayout,
    pub editor: EditorLayout,
    pub settings: SettingsLayout,
    /// Share menu overlay (gallery and player).
    pub share: Option<ShareLayout>,
}

pub fn sort_label(o: SortOrder) -> &'static str {
    match o {
        SortOrder::Newest => "Newest",
        SortOrder::Oldest => "Oldest",
        SortOrder::Largest => "Largest",
        SortOrder::Name => "Name",
    }
}

pub fn filter_label(f: Filter) -> &'static str {
    match f {
        Filter::All => "All",
        Filter::Favorites => "Favorites",
        Filter::Clips => "Clips",
        Filter::Screenshots => "Screenshots",
        Filter::Long => "Long Recordings",
    }
}

pub const SETTINGS_GROUPS: &[(&str, &[Section])] = &[
    (
        "RECORDING",
        &[
            Section::CaptureHotkeys,
            Section::RecorderSettings,
            Section::Quality,
            Section::Audio,
            Section::VideoOverlays,
            Section::ScreenRecording,
            Section::CustomGames,
        ],
    ),
    ("STORAGE", &[Section::PcStorage, Section::Library]),
    (
        "APP SETTINGS",
        &[
            Section::VideoEditor,
            Section::SoundAlerts,
            Section::Overlay,
            Section::General,
            Section::Advanced,
            Section::Updates,
            Section::HelpFeedback,
        ],
    ),
];

/// Name of the page in the sidebar.
pub fn section_nav_title(sec: Section) -> &'static str {
    match sec {
        Section::CaptureHotkeys => "Capture Hotkeys",
        Section::RecorderSettings => "Recorder Settings",
        Section::Quality => "Quality",
        Section::Audio => "Audio",
        Section::VideoOverlays => "Video Overlays",
        Section::ScreenRecording => "Screen Recording",
        Section::CustomGames => "Custom Game Settings",
        Section::PcStorage => "PC Storage",
        Section::Library => "Library",
        Section::VideoEditor => "Video Editor",
        Section::SoundAlerts => "Sound Alerts",
        Section::Overlay => "Overlay",
        Section::General => "General",
        Section::Advanced => "Advanced",
        Section::Updates => "Updates",
        Section::HelpFeedback => "Help / Feedback",
    }
}

/// Heading of the opened settings page.
pub fn section_title(sec: Section) -> &'static str {
    match sec {
        Section::Audio => "Recording Audio",
        _ => section_nav_title(sec),
    }
}

fn px(v: f32, s: f32) -> f32 {
    v * s
}

/// Hit rects of the segments of a segmented control. Used by drawing and
/// hit testing so both always agree. Up to four options sit in one row next
/// to the label on the right; longer lists stack below the label.
pub fn segs_geometry(r: Rect, has_label: bool, n: usize, s: f32) -> (bool, Vec<Rect>, Rect) {
    let n = n.max(1);
    let row = has_label && n <= 4;
    if row {
        let label_r = Rect::new(r.x, r.y, r.w * 0.42 - px(SPACE_2, s), r.h);
        let x0 = r.x + r.w * 0.42;
        let w = r.w - r.w * 0.42;
        let h = px(30.0, s).min(r.h);
        let y = r.y + (r.h - h) * 0.5;
        let gap = px(2.0, s);
        let seg_w = ((w - gap * (n as f32 - 1.0)) / n as f32).max(1.0);
        let rects = (0..n)
            .map(|i| Rect::new(x0 + i as f32 * (seg_w + gap), y, seg_w, h))
            .collect();
        (true, rects, label_r)
    } else {
        let seg_y = if has_label { r.y + px(24.0, s) } else { r.y };
        let h = (r.bottom() - seg_y).min(px(32.0, s)).max(px(20.0, s));
        let gap = px(2.0, s);
        let seg_w = ((r.w - gap * (n as f32 - 1.0)) / n as f32).max(1.0);
        let rects = (0..n)
            .map(|i| Rect::new(r.x + i as f32 * (seg_w + gap), seg_y, seg_w, h))
            .collect();
        let label_r = if has_label {
            Rect::new(r.x, r.y, r.w, px(20.0, s))
        } else {
            Rect::default()
        };
        (false, rects, label_r)
    }
}

pub fn compute(app: &super::App) -> Layout {
    let s = app.scale.max(1.0);
    let w = app.client_w.max(1.0);
    let h = app.client_h.max(1.0);
    let main = compute_main(app, s, w, h);
    let player = compute_player(app, s, w, h);
    let editor = compute_editor(s, w, h);
    let settings = compute_settings(app, s, w, h);
    let share = app.share_menu.as_ref().map(|m| {
        let item_h = px(32.0, s);
        let hint = std::fs::metadata(&m.path)
            .ok()
            .map(|meta| meta.len())
            .and_then(discord_size_hint);
        let panel_w = px(if hint.is_some() { 196.0 } else { 136.0 }, s);
        let entries: [(&'static str, ShareAct); 3] = [
            ("Discord", ShareAct::Discord),
            ("WhatsApp", ShareAct::WhatsApp),
            ("Copy", ShareAct::Copy),
        ];
        let hint_h = if hint.is_some() { px(32.0, s) } else { 0.0 };
        let panel_h = entries.len() as f32 * item_h + px(SPACE_2, s) + hint_h;
        let x = m
            .anchor
            .right()
            .mul_add(1.0, -panel_w)
            .clamp(px(6.0, s), (w - panel_w - px(6.0, s)).max(px(6.0, s)));
        let mut y = m.anchor.bottom() + px(4.0, s);
        if y + panel_h > h - px(6.0, s) {
            y = (m.anchor.y - px(4.0, s) - panel_h).max(px(6.0, s));
        }
        let panel = Rect::new(x, y, panel_w, panel_h);
        let items = entries
            .iter()
            .enumerate()
            .map(|(i, (label, act))| {
                (
                    *label,
                    *act,
                    Rect::new(
                        panel.x + px(SPACE_1, s),
                        panel.y + px(SPACE_1, s) + i as f32 * item_h,
                        panel.w - px(SPACE_2, s),
                        item_h - px(SPACE_1, s),
                    ),
                )
            })
            .collect();
        let warn = hint.map(|text| {
            (
                text,
                Rect::new(
                    panel.x + px(SPACE_2, s),
                    panel.y + px(SPACE_1, s) + entries.len() as f32 * item_h,
                    panel.w - px(SPACE_2, s) * 2.0,
                    hint_h,
                ),
            )
        });
        ShareLayout {
            panel,
            items,
            warn,
        }
    });
    Layout {
        scale: s,
        main,
        player,
        editor,
        settings,
        share,
    }
}

fn compute_main(app: &super::App, s: f32, w: f32, h: f32) -> MainLayout {
    let side_w = px(192.0, s);
    let sidebar = Rect::new(0.0, 0.0, side_w, h);
    let logo = Rect::new(px(SPACE_4, s), px(SPACE_3, s), side_w - px(32.0, s), px(32.0, s));
    let nav_library = Rect::new(px(SPACE_2, s), px(56.0, s), side_w - px(16.0, s), px(34.0, s));
    let nav_favorites = Rect::new(px(SPACE_2, s), px(94.0, s), side_w - px(16.0, s), px(34.0, s));
    let gear = Rect::new(px(SPACE_2, s), h - px(44.0, s), px(112.0, s), px(32.0, s));
    let version = Rect::new(side_w - px(SPACE_4 + 44.0, s), h - px(44.0, s), px(44.0, s), px(32.0, s));
    let storage = Rect::new(px(SPACE_4, s), h - px(112.0, s), side_w - px(32.0, s), px(48.0, s));

    let cx = side_w + px(SPACE_5, s);
    let cw = (w - cx - px(SPACE_5, s)).max(px(200.0, s));
    let content = Rect::new(cx, px(SPACE_4, s), cw, h - px(SPACE_6, s));

    // Albums in the sidebar: "All clips" plus all named albums.
    let albums_title = Rect::new(px(SPACE_4, s), px(144.0, s), side_w - px(32.0, s), px(18.0, s));
    let new_album = Rect::new(px(SPACE_2, s), px(164.0, s), side_w - px(16.0, s), px(28.0, s));
    let albums_area = Rect::new(
        px(SPACE_2, s),
        px(200.0, s),
        side_w - px(16.0, s),
        (storage.y - px(SPACE_2, s) - px(200.0, s)).max(px(24.0, s)),
    );
    let row_h = px(28.0, s);
    let row_gap = px(SPACE_1, s);
    let row_step = row_h + row_gap;
    // No pseudo album for "all clips": the Library entry is that view.
    let mut album_names: Vec<(String, bool)> = Vec::new();
    for name in app.library.album_names() {
        album_names.push((name.clone(), false));
    }
    let visible_rows = (((albums_area.h + row_gap) / row_step).floor() as usize).max(1);
    let max_album_scroll =
        (album_names.len().saturating_sub(visible_rows)) as f32 * row_step;
    let album_scroll = app.album_scroll.clamp(0.0, max_album_scroll);
    let first_row = (album_scroll / row_step).floor() as usize;
    let mut album_rows = Vec::new();
    for (i, (name, is_all)) in album_names.iter().enumerate().skip(first_row).take(visible_rows + 1) {
        let y = albums_area.y + i as f32 * row_step - album_scroll;
        if y + row_h <= albums_area.y || y >= albums_area.bottom() {
            continue;
        }
        let count = if *is_all {
            app.clips.len()
        } else {
            app.clips
                .iter()
                .filter(|c| app.library.clip_in_album(&c.path, name))
                .count()
        };
        album_rows.push(AlbumRow {
            name: name.clone(),
            rect: Rect::new(albums_area.x, y, albums_area.w, row_h),
            count,
            is_all: *is_all,
        });
    }

    // Recorder panel
    // Recorder header: no box, just aligned rows. Hotkey hints are small key
    // tags next to the quiet buttons.
    let panel = Rect::new(content.x, content.y, content.w, px(112.0, s));
    let left_w = panel.w;
    let status = Rect::new(panel.x, panel.y + px(8.0, s), left_w, px(26.0, s));
    let message = Rect::new(panel.x, panel.y + px(34.0, s), left_w, px(18.0, s));
    let mic_label = Rect::new(panel.x, panel.y + px(58.0, s), px(30.0, s), px(16.0, s));
    let mic_bar = Rect::new(panel.x + px(36.0, s), panel.y + px(63.0, s), px(120.0, s), px(4.0, s));
    let qy = panel.y + px(76.0, s);
    let qh = px(30.0, s);
    let quick_long = Rect::new(panel.x, qy, px(196.0, s), qh);
    let quick_shot = Rect::new(quick_long.right() + px(12.0, s), qy, px(140.0, s), qh);

    // Gallery header
    let hy = panel.bottom() + px(SPACE_4 + 4.0, s);
    let hh = px(34.0, s);
    let search = Rect::new(content.x, hy, px(226.0, s), hh);
    let sort = Rect::new(content.right() - px(108.0, s), hy, px(108.0, s), hh);
    let mut filters: Vec<(Filter, Rect)> = Vec::new();
    let mut fx = search.right() + px(SPACE_3, s);
    for f in [
        Filter::All,
        Filter::Favorites,
        Filter::Clips,
        Filter::Screenshots,
        Filter::Long,
    ] {
        let label = filter_label(f);
        let fw = px(22.0, s) + label.chars().count() as f32 * px(6.3, s);
        let r = Rect::new(fx, hy, fw, hh);
        if r.right() > sort.x - px(SPACE_2, s) && !filters.is_empty() {
            // Not enough room: stop adding pills (min window width prevents this).
            break;
        }
        filters.push((f, r));
        fx += fw + px(SPACE_2, s);
    }

    // Library toolbar: import buttons and album actions.
    let tool_y = hy + hh + px(SPACE_2, s);
    let tool_h = px(30.0, s);
    let import_clips = Rect::new(content.x, tool_y, px(104.0, s), tool_h);
    let import_medal = Rect::new(import_clips.right() + px(SPACE_2, s), tool_y, px(142.0, s), tool_h);
    let mut album_select_all = Rect::default();
    let mut album_assign = Rect::default();
    let mut album_rename = Rect::default();
    let mut album_delete = Rect::default();
    if app.active_album.is_some() {
        let mut ax = import_medal.right() + px(SPACE_4, s);
        album_select_all = Rect::new(ax, tool_y, px(84.0, s), tool_h);
        ax = album_select_all.right() + px(SPACE_2, s);
        album_assign = Rect::new(ax, tool_y, px(132.0, s), tool_h);
        ax = album_assign.right() + px(SPACE_2, s);
        album_rename = Rect::new(ax, tool_y, px(70.0, s), tool_h);
        ax = album_rename.right() + px(SPACE_2, s);
        album_delete = Rect::new(ax, tool_y, px(64.0, s), tool_h);
    }
    let mut body_y = tool_y + tool_h + px(SPACE_4, s);

    // Tag filter row (only tags that occur in the library).
    let mut tag_filters: Vec<(String, Rect)> = Vec::new();
    let all_tags = app.library.all_tags();
    if !all_tags.is_empty() {
        let tag_h = px(24.0, s);
        let mut tx = content.x;
        for tag in all_tags {
            let tw = px(18.0, s) + (tag.chars().count() + 1) as f32 * px(6.0, s);
            if tx + tw > content.right() {
                break;
            }
            tag_filters.push((tag.clone(), Rect::new(tx, body_y, tw, tag_h)));
            tx += tw + px(SPACE_2, s);
        }
        body_y += tag_h + px(SPACE_2, s);
    }

    // Import progress row.
    let (import_row, import_cancel) = if app.import.is_some() {
        let r = Rect::new(content.x, body_y, content.w, px(26.0, s));
        let c = Rect::new(r.right() - px(72.0, s), body_y + px(1.0, s), px(72.0, s), px(24.0, s));
        body_y += px(26.0, s) + px(8.0, s);
        (Some(r), Some(c))
    } else {
        (None, None)
    };

    // Selection bar (visible while at least one clip is selected).
    let mut sel_bar = Rect::default();
    let mut sel_select_all = Rect::default();
    let mut sel_album = Rect::default();
    let mut sel_fav = Rect::default();
    let mut sel_delete = Rect::default();
    let mut sel_clear = Rect::default();
    if !app.selected_clips.is_empty() {
        let h = px(32.0, s);
        sel_bar = Rect::new(content.x, body_y, content.w, h);
        let gap_b = px(SPACE_2, s);
        let count_w = px(92.0, s);
        let mut bx = sel_bar.x + count_w;
        sel_select_all = Rect::new(bx, sel_bar.y, px(86.0, s), h);
        bx = sel_select_all.right() + gap_b;
        sel_album = Rect::new(bx, sel_bar.y, px(122.0, s), h);
        bx = sel_album.right() + gap_b;
        sel_fav = Rect::new(bx, sel_bar.y, px(104.0, s), h);
        bx = sel_fav.right() + gap_b;
        sel_delete = Rect::new(bx, sel_bar.y, px(68.0, s), h);
        sel_clear = Rect::new(sel_bar.right() - px(66.0, s), sel_bar.y, px(66.0, s), h);
        // At the minimum window width the row must still fit without overlap.
        if sel_delete.right() + gap_b > sel_clear.x {
            let scale_w = ((sel_clear.x - gap_b - sel_select_all.x) / 3.0).max(px(48.0, s));
            sel_album.w = scale_w;
            sel_fav.x = sel_album.right() + gap_b;
            sel_fav.w = scale_w;
            sel_delete.x = sel_fav.right() + gap_b;
            sel_delete.w = scale_w;
        }
        body_y += h + px(SPACE_3, s);
    }

    // Cards grid
    let gap = px(SPACE_4, s);
    let cards_area = Rect::new(
        content.x,
        body_y,
        content.w,
        (h - px(SPACE_4, s) - body_y).max(px(60.0, s)),
    );
    let min_card = px(226.0, s);
    let cols = (((cards_area.w + gap) / (min_card + gap)).floor() as usize).max(1);
    let card_w = ((cards_area.w - gap * (cols as f32 - 1.0)) / cols as f32).max(px(80.0, s));
    let thumb_h = card_w * 9.0 / 16.0;
    let card_h = thumb_h + px(48.0, s);
    let n = app.shown.len();
    let rows = n.div_ceil(cols.max(1));
    let content_h = if n == 0 {
        0.0
    } else {
        rows as f32 * (card_h + gap) - gap
    };
    let empty_action = if n == 0 {
        Rect::new(
            cards_area.x + (cards_area.w - px(176.0, s)) * 0.5,
            cards_area.y + cards_area.h * 0.5 + px(20.0, s),
            px(176.0, s),
            px(32.0, s),
        )
    } else {
        Rect::default()
    };
    let max_scroll = (content_h - cards_area.h).max(0.0);
    let scroll = app.gallery_scroll.clamp(0.0, max_scroll);
    let mut cards = Vec::with_capacity(n);
    for (pos, &index) in app.shown.iter().enumerate() {
        let col = pos % cols;
        let row = pos / cols;
        let x = cards_area.x + col as f32 * (card_w + gap);
        let y = cards_area.y - scroll + row as f32 * (card_h + gap);
        let rect = Rect::new(x, y, card_w, card_h);
        let thumb = Rect::new(x, y, card_w, thumb_h);
        let star = Rect::new(thumb.right() - px(36.0, s), thumb.y + px(SPACE_2, s), px(28.0, s), px(24.0, s));
        let select = Rect::new(thumb.x + px(SPACE_2, s), thumb.y + px(SPACE_2, s), px(26.0, s), px(26.0, s));
        let more = Rect::new(rect.right() - px(SPACE_4, s) - px(24.0, s), thumb.bottom() + px(SPACE_4, s), px(24.0, s), px(24.0, s));
        let share = Rect::new(more.x - px(2.0, s) - px(24.0, s), more.y, px(24.0, s), px(24.0, s));
        cards.push(Card {
            index,
            rect,
            thumb,
            star,
            select,
            more,
            share,
        });
    }
    let scrollbar = if max_scroll > 0.5 {
        let track = Rect::new(w - px(12.0, s), cards_area.y, px(4.0, s), cards_area.h);
        let thumb_h = ((cards_area.h / content_h) * track.h).max(px(24.0, s)).min(track.h);
        let thumb_y = track.y + (scroll / max_scroll) * (track.h - thumb_h);
        Some((track, Rect::new(track.x, thumb_y, track.w, thumb_h)))
    } else {
        None
    };

    // Context menu (right click on a card)
    let ctx = app.ctx_menu.as_ref().map(|m| {
        let item_h = px(32.0, s);
        let panel_w = px(176.0, s);
        let mut entries: Vec<(&'static str, CtxAct)> = Vec::new();
        if let Some(clip) = app.clips.get(m.index) {
            entries.push(("Open", CtxAct::Play));
            if clip.kind != crate::gallery::MediaKind::Photo {
                if clip.parts.len() >= 2 {
                    entries.push(("Edit", CtxAct::EditDisabled));
                    entries.push(("Trim is not available for sessions.", CtxAct::Disabled));
                } else {
                    entries.push(("Edit", CtxAct::Edit));
                }
            }
            entries.push(("Open folder", CtxAct::Folder));
            entries.push(("Copy path", CtxAct::CopyPath));
            entries.push(("Rename", CtxAct::Rename));
            entries.push(("Add to album", CtxAct::AddToAlbum));
            if app
                .active_album
                .as_ref()
                .is_some_and(|a| app.clip_in_album(clip, a))
            {
                entries.push(("Remove from album", CtxAct::RemoveFromAlbum));
            }
            entries.push(("Edit tags…", CtxAct::EditTags));
            entries.push(("Delete", CtxAct::Delete));
        }
        // Long hint rows (e.g. "Trim is not available for sessions.") need a
        // wider panel so the text is not cut off.
        let has_note = entries
            .iter()
            .any(|(label, _)| label.chars().count() > 24);
        let panel_w = if has_note { px(244.0, s) } else { panel_w };
        let panel_h = entries.len() as f32 * item_h + px(SPACE_2, s);
        let mx = m.x;
        let my = m.y;
        let px0 = mx.clamp(px(6.0, s), (w - panel_w - px(6.0, s)).max(px(6.0, s)));
        let py0 = my.clamp(px(6.0, s), (h - panel_h - px(6.0, s)).max(px(6.0, s)));
        let panel = Rect::new(px0, py0, panel_w, panel_h);
        let items = entries
            .iter()
            .enumerate()
            .map(|(i, (label, act))| {
                (
                    *label,
                    *act,
                    Rect::new(
                        panel.x + px(SPACE_1, s),
                        panel.y + px(SPACE_1, s) + i as f32 * item_h,
                        panel.w - px(SPACE_2, s),
                        item_h - px(SPACE_1, s),
                    ),
                )
            })
            .collect();
        CtxLayout { panel, items }
    });

    let modal_frame = |pw: f32, ph: f32| -> Rect {
        let pw = px(pw, s).min(w - px(48.0, s));
        let ph = px(ph, s).min(h - px(24.0, s));
        Rect::new(((w - pw) * 0.5).max(0.0), ((h - ph) * 0.5).max(0.0), pw, ph)
    };
    let modal_input = |panel: Rect, y: f32| {
        Rect::new(
            panel.x + px(24.0, s),
            panel.y + px(y, s),
            panel.w - px(48.0, s),
            px(32.0, s),
        )
    };
    // Confirm on the right, cancel on the left, same size and spacing in
    // every dialog.
    let modal_buttons = |panel: Rect| -> (Rect, Rect) {
        let y = panel.bottom() - px(24.0 + 32.0, s);
        let ok = Rect::new(
            panel.right() - px(24.0 + 88.0, s),
            y,
            px(88.0, s),
            px(32.0, s),
        );
        let cancel = Rect::new(ok.x - px(8.0, s) - px(88.0, s), y, px(88.0, s), px(32.0, s));
        (ok, cancel)
    };

    let rename = app.rename.as_ref().map(|_| {
        let panel = modal_frame(440.0, 152.0);
        let input = modal_input(panel, 56.0);
        let (ok, cancel) = modal_buttons(panel);
        ModalLayout { panel, input, ok, cancel }
    });

    let album_modal = app.album_modal.as_ref().map(|_| {
        let panel = modal_frame(440.0, 152.0);
        let input = modal_input(panel, 56.0);
        let (ok, cancel) = modal_buttons(panel);
        ModalLayout { panel, input, ok, cancel }
    });

    let confirm_remove = app.confirm_remove.as_ref().map(|_| {
        let panel = modal_frame(440.0, 164.0);
        let input = Rect::new(
            panel.x + px(24.0, s),
            panel.y + px(56.0, s),
            panel.w - px(48.0, s),
            px(56.0, s),
        );
        let (ok, cancel) = modal_buttons(panel);
        ModalLayout { panel, input, ok, cancel }
    });

    let confirm_delete = app.confirm_delete.as_ref().map(|_| {
        let panel = modal_frame(440.0, 164.0);
        let input = Rect::new(
            panel.x + px(24.0, s),
            panel.y + px(56.0, s),
            panel.w - px(48.0, s),
            px(56.0, s),
        );
        let (ok, cancel) = modal_buttons(panel);
        ModalLayout { panel, input, ok, cancel }
    });

    let tag_edit = app.tag_edit.as_ref().map(|state| {
        let panel = modal_frame(480.0, 404.0);
        let mut chips = Vec::new();
        let tags = app.clip_tags(&state.path);
        let mut chip_x = panel.x + px(24.0, s);
        let mut chip_y = panel.y + px(56.0, s);
        for tag in &tags {
            let cw = px(18.0, s) + tag.chars().count() as f32 * px(6.2, s);
            if chip_x + cw > panel.right() - px(24.0, s) {
                chip_x = panel.x + px(24.0, s);
                chip_y += px(28.0, s);
            }
            if chip_y + px(22.0, s) > panel.y + px(106.0, s) {
                break;
            }
            chips.push((tag.clone(), Rect::new(chip_x, chip_y, cw, px(22.0, s))));
            chip_x += cw + px(SPACE_2, s);
        }
        let input = modal_input(panel, 116.0);
        let existing = app.library.all_tags();
        let suggestions = crate::library::suggest_tags(&state.buffer, &existing, &tags);
        let mut sug_rects = Vec::new();
        let mut sy = panel.y + px(186.0, s);
        for tag in suggestions.into_iter().take(5) {
            if sy + px(24.0, s) > panel.y + px(328.0, s) {
                break;
            }
            sug_rects.push((
                tag,
                Rect::new(
                    panel.x + px(24.0, s),
                    sy,
                    panel.w - px(48.0, s),
                    px(24.0, s),
                ),
            ));
            sy += px(28.0, s);
        }
        let (ok, cancel) = modal_buttons(panel);
        TagEditLayout {
            panel,
            input,
            ok,
            cancel,
            chips,
            suggestions: sug_rects,
        }
    });

    MainLayout {
        sidebar,
        logo,
        nav_library,
        nav_favorites,
        albums_title,
        albums_area,
        max_album_scroll,
        new_album,
        album_rows,
        import_clips,
        import_medal,
        album_select_all,
        album_assign,
        album_rename,
        album_delete,
        tag_filters,
        import_row,
        import_cancel,
        storage,
        version,
        gear,
        content,
        status,
        message,
        mic_label,
        mic_bar,
        quick_long,
        quick_shot,
        search,
        filters,
        sort,
        sel_bar,
        sel_select_all,
        sel_album,
        sel_fav,
        sel_delete,
        sel_clear,
        cards_area,
        empty_action,
        cards,
        max_scroll,
        scrollbar,
        ctx,
        rename,
        tag_edit,
        album_modal,
        confirm_remove,
        confirm_delete,
    }
}

fn compute_player(app: &super::App, s: f32, w: f32, h: f32) -> PlayerLayout {
    let pad = px(SPACE_5, s);
    let top = px(SPACE_4, s);
    let top_h = px(32.0, s);
    let back = Rect::new(pad, top, px(40.0, s), top_h);
    let icon_btn = px(32.0, s);
    let icon_gap = px(SPACE_2, s);
    let delete = Rect::new(w - pad - icon_btn, top, icon_btn, top_h);
    let fullscreen = Rect::new(delete.x - icon_gap - icon_btn, top, icon_btn, top_h);
    let folder = Rect::new(fullscreen.x - icon_gap - icon_btn, top, icon_btn, top_h);
    let share = Rect::new(folder.x - icon_gap - icon_btn, top, icon_btn, top_h);
    let star = Rect::new(share.x - icon_gap - icon_btn, top, icon_btn, top_h);
    let edit = Rect::new(star.x - icon_gap - icon_btn, top, icon_btn, top_h);
    let title = Rect::new(
        back.right() + px(SPACE_3, s),
        top,
        (edit.x - px(SPACE_3, s) - (back.right() + px(SPACE_3, s))).max(10.0),
        top_h,
    );

    let ctrl_h = px(40.0, s);
    let ctrl_y = h - pad - ctrl_h;
    let play = Rect::new(pad, ctrl_y, px(56.0, s), ctrl_h);
    let minus5 = Rect::new(play.right() + px(SPACE_2, s), ctrl_y, px(52.0, s), ctrl_h);
    let plus5 = Rect::new(minus5.right() + px(SPACE_2, s), ctrl_y, px(52.0, s), ctrl_h);
    let mute = Rect::new(w - pad - px(56.0, s), ctrl_y, px(56.0, s), ctrl_h);
    // Compact volume bar centered above the mute icon; it sits over the
    // video area and never overlaps the control row.
    let vol_w = px(28.0, s);
    let vol_h = px(116.0, s);
    let volume = Rect::new(
        mute.x + (mute.w - vol_w) * 0.5,
        (mute.y - px(SPACE_2, s) - vol_h).max(px(SPACE_2, s)),
        vol_w,
        vol_h,
    );
    let time = Rect::new(mute.x - px(SPACE_2, s) - px(112.0, s), ctrl_y, px(112.0, s), ctrl_h);
    let show_track = app.photo.is_none()
        && app
            .player
            .as_ref()
            .map(|p| p.snapshot().audio_tracks > 1)
            .unwrap_or(false);
    let track_w = px(150.0, s);
    let audio_track = if show_track {
        Rect::new(time.x - px(SPACE_2, s) - track_w, ctrl_y, track_w, ctrl_h)
    } else {
        Rect::new(time.x, ctrl_y, 0.0, 0.0)
    };
    let tl_right = if show_track { audio_track.x } else { time.x };
    let timeline = Rect::new(
        plus5.right() + px(SPACE_3, s),
        ctrl_y,
        (tl_right - px(SPACE_3, s) - (plus5.right() + px(SPACE_3, s))).max(px(20.0, s)),
        ctrl_h,
    );
    let tags = Rect::new(pad, top + px(40.0, s), (w - 2.0 * pad).max(10.0), px(22.0, s));
    let video = Rect::new(
        pad,
        tags.bottom() + px(SPACE_2, s),
        (w - 2.0 * pad).max(10.0),
        (ctrl_y - px(SPACE_4, s) - (tags.bottom() + px(SPACE_2, s))).max(10.0),
    );
    let nav_w = px(64.0, s);
    let nav_gap = px(SPACE_2, s);
    let prev = Rect::new((w * 0.5 - nav_gap - nav_w).max(pad), ctrl_y, nav_w, ctrl_h);
    let next = Rect::new(
        (w * 0.5 + nav_gap).min(w - pad - nav_w).max(prev.right() + nav_gap),
        ctrl_y,
        nav_w,
        ctrl_h,
    );
    let photo_info = Rect::new(pad, ctrl_y, px(180.0, s), ctrl_h);
    PlayerLayout {
        back,
        edit,
        title,
        tags,
        star,
        share,
        folder,
        fullscreen,
        delete,
        video,
        play,
        minus5,
        plus5,
        timeline,
        time,
        mute,
        volume,
        audio_track,
        prev,
        next,
        photo_info,
    }
}

fn compute_editor(s: f32, w: f32, h: f32) -> EditorLayout {
    let pad = px(SPACE_5, s);
    let top = px(SPACE_4, s);
    let top_h = px(32.0, s);
    let row_h = px(32.0, s);
    let back = Rect::new(pad, top, px(40.0, s), top_h);
    let save = Rect::new(w - pad - px(112.0, s), top, px(112.0, s), top_h);
    let title = Rect::new(
        back.right() + px(SPACE_3, s),
        top,
        (save.x - px(SPACE_3, s) - (back.right() + px(SPACE_3, s))).max(10.0),
        top_h,
    );
    let hint = Rect::new(pad, top + top_h + px(SPACE_2, s), w - 2.0 * pad, px(22.0, s));

    // Bottom rows, aligned to one 8 px rhythm from the bottom edge.
    let status = Rect::new(pad, h - pad - px(20.0, s), w - 2.0 * pad, px(20.0, s));
    let info = Rect::new(pad, status.y - px(SPACE_1 + 20.0, s), w - 2.0 * pad, px(20.0, s));
    let row_play_y = info.y - px(SPACE_3 + 32.0, s);
    let play = Rect::new(pad, row_play_y, px(44.0, s), row_h);
    let mut speed_btns = Vec::new();
    let mut sx = play.right() + px(SPACE_3, s);
    for sp in [crate::editor::Speed::Normal, crate::editor::Speed::Half, crate::editor::Speed::Quarter] {
        let r = Rect::new(sx, row_play_y, px(62.0, s), row_h);
        speed_btns.push((sp, r));
        sx += px(68.0, s);
    }
    let row_stick_y = row_play_y - px(SPACE_2 + 32.0, s);
    let mut sticker_btns = Vec::new();
    let mut sx = pad + px(64.0, s);
    for st in [
        crate::editor::Sticker::None,
        crate::editor::Sticker::Circle,
        crate::editor::Sticker::Square,
        crate::editor::Sticker::Cross,
        crate::editor::Sticker::Star,
    ] {
        let r = Rect::new(sx, row_stick_y, px(64.0, s), row_h);
        sticker_btns.push((st, r));
        sx += px(68.0, s);
    }
    let row_text_y = row_stick_y - px(SPACE_2 + 32.0, s);
    let text_field = Rect::new(pad + px(48.0, s), row_text_y, px(180.0, s), row_h);
    let text_clear = Rect::new(text_field.right() + px(SPACE_2, s), row_text_y, px(52.0, s), row_h);
    let mut size_btns = Vec::new();
    let mut bx = text_clear.right() + px(SPACE_3, s);
    for sz in [
        crate::editor::TextSize::Small,
        crate::editor::TextSize::Medium,
        crate::editor::TextSize::Large,
    ] {
        let r = Rect::new(bx, row_text_y, px(62.0, s), row_h);
        size_btns.push((sz, r));
        bx += px(68.0, s);
    }
    let mut color_btns = Vec::new();
    bx += px(SPACE_1, s);
    for c in [crate::editor::TextColor::White, crate::editor::TextColor::Black] {
        let r = Rect::new(bx, row_text_y, px(62.0, s), row_h);
        color_btns.push((c, r));
        bx += px(68.0, s);
    }
    let timeline = Rect::new(pad, row_text_y - px(20.0 + 30.0, s), w - 2.0 * pad, px(30.0, s));
    let video = Rect::new(
        pad,
        hint.bottom() + px(SPACE_2, s),
        (w - 2.0 * pad).max(10.0),
        (timeline.y - px(SPACE_4, s) - (hint.bottom() + px(SPACE_2, s))).max(10.0),
    );
    EditorLayout {
        back,
        title,
        save,
        video,
        timeline,
        text_field,
        text_clear,
        size_btns,
        color_btns,
        sticker_btns,
        play,
        speed_btns,
        info,
        status,
        hint,
    }
}

fn compute_settings(app: &super::App, s: f32, w: f32, h: f32) -> SettingsLayout {
    let side_w = px(192.0, s);
    let sidebar = Rect::new(0.0, 0.0, side_w, h);
    let logo = Rect::new(px(SPACE_4, s), px(SPACE_3, s), side_w - px(32.0, s), px(32.0, s));
    let back = Rect::new(px(SPACE_2, s), px(48.0, s), side_w - px(16.0, s), px(32.0, s));
    let search = Rect::new(px(SPACE_2, s), px(88.0, s), side_w - px(16.0, s), px(32.0, s));
    let version = Rect::new(px(SPACE_4, s), h - px(32.0, s), side_w - px(32.0, s), px(22.0, s));
    let query = app.settings_search.trim().to_lowercase();
    let mut nav_groups: Vec<(String, Rect, Vec<(Section, Rect)>)> = Vec::new();
    let nav_top = px(128.0, s);
    let nav_bottom = (version.y - px(4.0, s)).max(nav_top + px(24.0, s));
    let mut nav_y = nav_top;
    for (group, sections) in SETTINGS_GROUPS {
        let visible: Vec<Section> = sections
            .iter()
            .copied()
            .filter(|sec| {
                query.is_empty() || section_nav_title(*sec).to_lowercase().contains(&query)
            })
            .collect();
        if visible.is_empty() {
            continue;
        }
        // Compact rows so more pages fit at 150% DPI; if it still does not
        // fit, the sidebar scrolls instead of cutting off pages.
        let header = Rect::new(px(SPACE_4, s), nav_y, side_w - px(32.0, s), px(15.0, s));
        nav_y += px(18.0, s);
        let mut rows = Vec::new();
        for sec in visible {
            rows.push((
                sec,
                Rect::new(px(SPACE_2, s), nav_y, side_w - px(16.0, s), px(25.0, s)),
            ));
            nav_y += px(27.0, s);
        }
        nav_groups.push((group.to_string(), header, rows));
        nav_y += px(4.0, s);
    }
    let max_nav_scroll = (nav_y - nav_bottom).max(0.0);
    let nav_scroll = app.settings_nav_scroll.clamp(0.0, max_nav_scroll);
    if nav_scroll > 0.0 {
        for (_, header, rows) in &mut nav_groups {
            header.y -= nav_scroll;
            for (_, rect) in rows {
                rect.y -= nav_scroll;
            }
        }
    }
    let nav_area = Rect::new(px(SPACE_2, s), nav_top, side_w - px(16.0, s), (nav_bottom - nav_top).max(1.0));
    let nav_scrollbar = if max_nav_scroll > 0.5 {
        let track = Rect::new(side_w - px(8.0, s), nav_top, px(3.0, s), nav_area.h);
        let thumb_h = ((nav_area.h / (nav_area.h + max_nav_scroll)) * track.h)
            .max(px(20.0, s))
            .min(track.h);
        let thumb_y = track.y + (nav_scroll / max_nav_scroll) * (track.h - thumb_h);
        Some((track, Rect::new(track.x, thumb_y, track.w, thumb_h)))
    } else {
        None
    };
    let cx = side_w + px(SPACE_5, s);
    let cw = (w - cx - px(SPACE_5, s)).max(px(240.0, s));
    let content = Rect::new(cx, px(SPACE_4, s), cw, h - px(SPACE_6, s));
    let top = content.y + px(48.0, s); // below the page heading
    let mut b = Builder::new(app, s, content.x, content.w, top);
    build_section(&mut b, app);
    let total_h = b.y - top;
    let view_h = (h - px(SPACE_5, s) - top).max(px(40.0, s));
    let max_scroll = (total_h - view_h + px(SPACE_4, s)).max(0.0);
    let idx = app.settings_section.index();
    let scroll = app.settings_scroll[idx].clamp(0.0, max_scroll);
    let mut widgets = b.widgets;
    for wd in &mut widgets {
        wd.rect.y -= scroll;
    }
    let area = Rect::new(cx, top, cw, view_h);
    let scrollbar = if max_scroll > 0.5 {
        let track = Rect::new(w - px(12.0, s), area.y, px(4.0, s), area.h);
        let thumb_h = ((area.h / (total_h + px(SPACE_4, s))) * track.h)
            .max(px(24.0, s))
            .min(track.h);
        let thumb_y = track.y + (scroll / max_scroll) * (track.h - thumb_h);
        Some((track, Rect::new(track.x, thumb_y, track.w, thumb_h)))
    } else {
        None
    };
    SettingsLayout {
        sidebar,
        logo,
        back,
        search,
        nav_groups,
        nav_area,
        version,
        content: Rect::new(cx, top, cw, view_h),
        widgets,
        max_scroll,
        scrollbar,
        max_nav_scroll,
        nav_scrollbar,
    }
}

// ----------------------------------------------------------------------
// Settings widget builder
// ----------------------------------------------------------------------

struct Builder<'a> {
    app: &'a super::App,
    s: f32,
    x: f32,
    w: f32,
    y: f32,
    widgets: Vec<Widget>,
}

impl<'a> Builder<'a> {
    fn new(app: &'a super::App, s: f32, x: f32, w: f32, top: f32) -> Self {
        Self {
            app,
            s,
            x,
            w,
            y: top,
            widgets: Vec::new(),
        }
    }

    fn push(&mut self, kind: WKind, label: &str, value: &str, active: &str, act: Option<Act>, h: f32) {
        let rect = Rect::new(self.x, self.y, self.w, px(h, self.s));
        self.y += px(h, self.s);
        self.widgets.push(Widget {
            rect,
            kind,
            label: label.to_string(),
            value: value.to_string(),
            active: active.to_string(),
            act,
            row: 0,
        });
    }

    fn push_row(&mut self, mut w: Widget, row: usize) {
        w.row = row;
        self.widgets.push(w);
    }

    fn gap(&mut self, h: f32) {
        self.y += px(h, self.s);
    }

    /// Estimated line count for a wrapped text block at a given font size.
    fn line_count(&self, text: &str, size: f32) -> f32 {
        let cpl = (self.w / (size * 0.52 * self.s)).max(8.0);
        text.split('\n')
            .map(|p| ((p.chars().count() as f32) / cpl).ceil().max(1.0))
            .sum()
    }

    fn wrapped_height(&self, text: &str, size: f32, line: f32) -> f32 {
        (self.line_count(text, size) * line + 4.0).max(line + 2.0)
    }

    fn sub(&mut self, t: &str, hint: &str) {
        // Groups are separated by air and one hairline, never by boxes.
        if let Some(last) = self.widgets.last() {
            if !matches!(last.kind, WKind::Divider) {
                self.gap(20.0);
                self.push(WKind::Divider, "", "", "", None, 1.0);
            }
            self.gap(10.0);
        }
        self.push(WKind::Sub, t, "", "", None, 26.0);
        if !hint.is_empty() {
            let h = self.wrapped_height(hint, 12.0, 16.0);
            self.push(WKind::Text, hint, "", "", None, h);
        }
    }

    fn text(&mut self, t: &str) {
        let h = self.wrapped_height(t, 12.0, 17.0);
        self.push(WKind::Text, t, "", "", None, h);
    }

    fn dim_text(&mut self, t: &str) {
        let h = self.wrapped_height(t, 12.0, 16.0);
        self.push(WKind::DimText, t, "", "", None, h);
    }

    fn divider(&mut self) {
        self.gap(20.0);
        self.push(WKind::Divider, "", "", "", None, 1.0);
        self.gap(10.0);
    }

    fn toggle(&mut self, label: &str, on: bool, act: Act) {
        self.push(
            WKind::Toggle,
            label,
            if on { "on" } else { "off" },
            if on { "on" } else { "off" },
            Some(act),
            38.0,
        );
    }

    fn toggle_disabled(&mut self, label: &str) {
        self.push(WKind::ToggleDisabled, label, "off", "off", None, 38.0);
    }

    fn seg_height(label: &str, n: usize) -> f32 {
        if label.is_empty() {
            36.0
        } else if n <= 4 {
            40.0
        } else {
            56.0
        }
    }

    fn segs(&mut self, label: &str, options: Vec<(&'static str, &'static str)>, active: &str, key: &'static str) {
        let h = Self::seg_height(label, options.len());
        let opts: Vec<SegOption> = options
            .into_iter()
            .map(|(value, label)| SegOption {
                value,
                label,
                enabled: true,
            })
            .collect();
        self.push(WKind::Segs(opts), label, "", active, Some(Act::SetKey(key, None)), h);
    }

    /// Segmented control where single options can be greyed out (e.g. FPS
    /// above monitor refresh rate or not supported by the encoder).
    fn segs_choices(&mut self, label: &str, options: Vec<(&'static str, &'static str, bool)>, active: &str, key: &'static str) {
        let h = Self::seg_height(label, options.len());
        let opts: Vec<SegOption> = options
            .into_iter()
            .map(|(value, label, enabled)| SegOption {
                value,
                label,
                enabled,
            })
            .collect();
        self.push(WKind::Segs(opts), label, "", active, Some(Act::SetKey(key, None)), h);
    }

    fn segs_row(&mut self, label: &str, options: Vec<(&'static str, &'static str)>, active: &str, key: &'static str, row: usize) {
        let h = Self::seg_height(label, options.len());
        let opts: Vec<SegOption> = options
            .into_iter()
            .map(|(value, label)| SegOption {
                value,
                label,
                enabled: true,
            })
            .collect();
        let rect = Rect::new(self.x, self.y, self.w, px(h, self.s));
        self.y += px(h, self.s);
        self.push_row(
            Widget {
                rect,
                kind: WKind::Segs(opts),
                label: label.to_string(),
                value: String::new(),
                active: active.to_string(),
                act: Some(Act::SetRow(key, row)),
                row,
            },
            row,
        );
    }

    fn dropdown(&mut self, label: &str, value: &str, act: Act) {
        self.push(WKind::Dropdown, label, value, "", Some(act), 40.0);
    }

    fn slider(&mut self, label: &str, value: &str, frac: f32, enabled: bool, id: SliderId) {
        self.push(
            WKind::Slider { frac, enabled },
            label,
            value,
            "",
            Some(Act::Slider(id)),
            48.0,
        );
    }

    fn hotkey(&mut self, label: &str, key: &str, capturing: bool, target: HotkeyTarget) {
        let text = if capturing {
            "Press a key… (Esc clears)".to_string()
        } else {
            crate::config::hotkey_label(key)
        };
        self.push(
            WKind::Hotkey { key: text, capturing },
            label,
            "",
            "",
            Some(Act::Hotkey(target)),
            40.0,
        );
    }

    fn button(&mut self, label: &str, primary: bool, act: Act) {
        self.push(WKind::Button { primary }, label, "", "", Some(act), 40.0);
    }

    fn meter(&mut self, label: &str, level: f32) {
        self.push(WKind::Meter { level }, label, "", "", None, 32.0);
    }

    fn audio_row(&mut self, label: &str, key: &str, checked: bool, frac: f32, icon: AudioIcon) {
        let frac = frac.clamp(0.0, 1.0);
        let pct = format!("{} %", (frac * 100.0).round() as u32);
        let rect = Rect::new(self.x, self.y, self.w, px(44.0, self.s));
        self.y += px(44.0, self.s);
        self.widgets.push(Widget {
            rect,
            kind: WKind::AudioRow { checked, frac, enabled: true, icon },
            label: label.to_string(),
            value: pct,
            active: key.to_string(),
            act: Some(Act::AudioToggle(key.to_string())),
            row: 0,
        });
    }

}

/// Shortens a long path for the game list, keeping the end of the path.
/// Example: `…\\Steam\\steamapps\\common\\Geometry Dash\\GeometryDash.exe`.
pub fn short_path(path: &str, max_chars: usize) -> String {
    if path.chars().count() <= max_chars {
        return path.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let skip = path.chars().count().saturating_sub(keep);
    let tail: String = path.chars().skip(skip).collect();
    // Start at a folder boundary when possible, so no file name is cut.
    if let Some(pos) = tail.find(|c| c == '\\' || c == '/') {
        if pos + 1 < tail.len() {
            return format!("…\\{}", &tail[pos + 1..]);
        }
    }
    format!("…{tail}")
}

fn build_section(b: &mut Builder, app: &super::App) {
    match b.app.settings_section {
        Section::CaptureHotkeys => build_capture_hotkeys(b, app),
        Section::RecorderSettings => build_recorder_settings(b, app),
        Section::Quality => build_quality(b, app),
        Section::Audio => build_audio(b, app),
        Section::VideoOverlays => build_video_overlays(b, app),
        Section::ScreenRecording => build_screen_recording(b, app),
        Section::CustomGames => build_custom_games(b, app),
        Section::PcStorage => build_storage(b, app),
        Section::Library => build_library(b, app),
        Section::VideoEditor => build_video_editor(b, app),
        Section::SoundAlerts => build_sound_alerts(b, app),
        Section::Overlay => build_overlay(b, app),
        Section::General => build_general(b, app),
        Section::Advanced => build_advanced(b, app),
        Section::Updates => build_updates(b, app),
        Section::HelpFeedback => build_help_feedback(b, app),
    }
}

fn audio_app_key(name: &str) -> String {
    let trimmed = name.trim();
    let base = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    let stem = base
        .strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".EXE"))
        .unwrap_or(base);
    stem.trim().to_lowercase()
}

fn audio_app_display(name: &str) -> String {
    let trimmed = name.trim();
    let base = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    let stem = base
        .strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".EXE"))
        .unwrap_or(base);
    stem.trim().to_string()
}

fn build_library(b: &mut Builder, app: &super::App) {
    let c = &app.config;
    b.sub("Watched folders", "Folders shown in the library");
    let dirs = c.resolved_watch_dirs();
    for (i, dir) in dirs.iter().enumerate() {
        b.text(&dir.to_string_lossy());
        b.button("Remove", false, Act::RemoveWatchDir(i));
    }
    b.button("Add folder…", false, Act::Button("add_watch_dir"));
    b.dim_text("Scans up to 3 levels, 2000 files per folder. Files stay on disk.");
    b.gap(8.0);
    let target = c.resolved_save_dir().to_string_lossy().into_owned();
    b.dropdown("Save to", &target, Act::Popup(PopupKind::SaveDir));
    b.dim_text("Falls back to the default folder if this one is missing.");
    if let Some(note) = &app.folder_notice {
        b.text(note);
    }
    if let Some(msg) = &app.notice {
        b.text(msg);
    }
    b.gap(24.0);
}

fn build_capture_hotkeys(b: &mut Builder, app: &super::App) {
    let c = &app.config;

    // ---------------- Capture hotkeys ----------------
    b.hotkey(
        "Clip 1 hotkey",
        &c.hotkey,
        app.hotkey_target == Some(HotkeyTarget::Main),
        HotkeyTarget::Main,
    );
    b.slider(
        "Clip 1 length",
        &format!("{} s", c.clip_seconds),
        frac_u32(c.clip_seconds, crate::config::MIN_CLIP_SECONDS, crate::config::MAX_CLIP_SECONDS),
        true,
        SliderId::MainClip,
    );
    for (i, e) in c.extra_hotkeys.iter().enumerate() {
        b.hotkey(
            &format!("Clip {} hotkey", i + 2),
            &e.key,
            app.hotkey_target == Some(HotkeyTarget::Extra(i)),
            HotkeyTarget::Extra(i),
        );
        b.slider(
            &format!("Clip {} length", i + 2),
            &format!("{} s", e.seconds),
            frac_u32(e.seconds, crate::config::MIN_CLIP_SECONDS, crate::config::MAX_CLIP_SECONDS),
            true,
            SliderId::ExtraClip(i),
        );
        b.button("Remove this clip hotkey", false, Act::RemoveExtraHotkey(i));
    }
    if c.extra_hotkeys.len() < 3 {
        b.button("Add clip hotkey", false, Act::AddExtraHotkey);
    }
    b.divider();
    b.hotkey(
        "Long recording hotkey",
        &c.long_hotkey,
        app.hotkey_target == Some(HotkeyTarget::Long),
        HotkeyTarget::Long,
    );
    b.hotkey(
        "Bookmark hotkey",
        &c.bookmark_hotkey,
        app.hotkey_target == Some(HotkeyTarget::Bookmark),
        HotkeyTarget::Bookmark,
    );
    b.hotkey(
        "Screenshot hotkey",
        &c.screenshot_hotkey,
        app.hotkey_target == Some(HotkeyTarget::Screenshot),
        HotkeyTarget::Screenshot,
    );
    b.gap(24.0);
}

fn build_recorder_settings(b: &mut Builder, app: &super::App) {
    let c = &app.config;
    b.toggle(
        "Capture clips",
        c.clips_enabled,
        Act::SetKey("clips_enabled", None),
    );
    b.toggle(
        "Game detection",
        c.game_detection,
        Act::SetKey("game_detection", None),
    );
    b.segs(
        "Recording mode",
        vec![
            ("always", "Always"),
            ("games", "Only in games"),
            ("toggle", "Hotkey on/off"),
        ],
        &c.game_mode,
        "game_mode",
    );
    if c.game_mode == "toggle" {
        b.hotkey(
            "Toggle recording hotkey",
            &c.game_toggle_hotkey,
            app.hotkey_target == Some(HotkeyTarget::GameToggle),
            HotkeyTarget::GameToggle,
        );
    }

    b.gap(24.0);
}

fn build_quality(b: &mut Builder, app: &super::App) {
    let c = &app.config;
    b.segs(
        "Profile",
        vec![
            ("quality", "Quality"),
            ("balanced", "Balanced"),
            ("potato", "Potato"),
            ("custom", "Custom"),
        ],
        &c.active_profile,
        "active_profile",
    );
    if let Some(profile) = c.profiles.get(&c.active_profile) {
        let (mw, mh) = app.selected_monitor_size();
        b.text(&format!(
            "{} profile: {}",
            crate::autotune::profile_label(&c.active_profile),
            crate::autotune::profile_summary(profile, mw, mh)
        ));
    }
    let (mw, mh) = app.selected_monitor_size();
    let target = c.target_dimensions(mw.max(2), mh.max(2));
    let arena = app.last_status.mem_video_arena;
    b.text(&format!(
        "Current: {}×{} at {} fps, {} kbit/s",
        target.width, target.height, c.fps, c.bitrate_kbps
    ));
    let est = crate::video_caps::estimate_ring_ram(arena, target.width, target.height, c.fps);
    b.text(&crate::video_caps::buffer_status_text(est, arena));
    if est.over_limit {
        b.dim_text("Estimated RAM use is above 1 GB. Lower clip length, resolution or frame rate.");
    }
    if let Some(note) = &app.last_status.video_note {
        b.dim_text(note);
    }
    let requested_h = crate::config::resolution_cap_height(&c.resolution, mh.max(2));
    let res_base = c.resolution_label(target.height);
    let res_label = if matches!(c.resolution.as_str(), "source" | "native" | "original") {
        format!("Native ({}×{})", target.width, target.height)
    } else if requested_h > mh.max(2) || target.height < requested_h {
        format!("{} ({}×{} on this monitor)", res_base, target.width, target.height)
    } else {
        res_base
    };
    b.dropdown("Resolution", &res_label, Act::Popup(PopupKind::Resolution));
    let monitor_hz = app.selected_monitor_refresh_hz();
    let mut fps_opts: Vec<(&'static str, &'static str, bool)> = Vec::new();
    let mut unavailable: Vec<String> = Vec::new();
    for fps in crate::video_caps::FPS_PRESETS {
        let value = match fps {
            30 => "30",
            60 => "60",
            120 => "120",
            _ => "144",
        };
        let reason = if fps > monitor_hz {
            Some(format!("{} fps: monitor supports {} Hz", fps, monitor_hz))
        } else if !app.encoder_supports(target.width, target.height, fps) {
            Some(format!(
                "{} fps: encoder cannot encode {}×{}",
                fps, target.width, target.height
            ))
        } else {
            None
        };
        let enabled = reason.is_none();
        if let Some(r) = reason {
            unavailable.push(r);
        }
        fps_opts.push((value, value, enabled));
    }
    let active_fps = c.fps.to_string();
    b.segs_choices("Frame rate", fps_opts, &active_fps, "fps");
    if !unavailable.is_empty() {
        b.dim_text(&format!("Unavailable: {}", unavailable.join(", ")));
    }
    b.slider(
        "Bitrate",
        &format!("{} kbit/s", c.bitrate_kbps),
        frac_u32(c.bitrate_kbps, crate::config::MIN_BITRATE_KBPS, crate::config::MAX_BITRATE_KBPS),
        true,
        SliderId::Bitrate,
    );
    let enc = if c.encoder == "software" { "cpu" } else { "gpu" };
    b.segs(
        "Encoder",
        vec![("gpu", "GPU"), ("cpu", "CPU")],
        enc,
        "encoder",
    );
    b.button("Auto-tune for this PC", true, Act::Button("auto_tune"));
    if let Some(status) = &app.auto_status {
        b.text(status);
    } else {
        b.text("Detects your PC and applies the profile that fits best (Quality, Balanced or Potato).");
    }

    b.slider(
        "Audio bitrate",
        &format!("{} kbit/s", c.audio_bitrate_kbps),
        frac_u32(
            c.audio_bitrate_kbps,
            crate::config::MIN_AUDIO_BITRATE_KBPS,
            crate::config::MAX_AUDIO_BITRATE_KBPS,
        ),
        true,
        SliderId::AudioBitrate,
    );
    b.gap(24.0);
}

fn build_audio(b: &mut Builder, app: &super::App) {
    let c = &app.config;
    let mode_label = if c.audio_mode == "apps" {
        "Specific apps"
    } else {
        "All apps"
    };
    b.dropdown("Audio Processes", mode_label, Act::Popup(PopupKind::AudioMode));
    b.gap(4.0);
    b.audio_row(
        "Game Audio",
        "__system",
        c.system_audio_enabled,
        c.system_volume,
        AudioIcon::Game,
    );
    b.audio_row(
        "Microphone",
        "__mic",
        c.microphone_audio_enabled,
        c.microphone_volume,
        AudioIcon::Microphone,
    );
    b.audio_row(
        "saintclip Sound",
        "__clip_sound",
        c.clip_sound_enabled,
        c.clip_sound_volume,
        AudioIcon::ClipSound,
    );
    let mut names: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for n in app
        .audio_apps
        .iter()
        .chain(c.app_volumes.iter().map(|a| &a.name))
    {
        let key = audio_app_key(n);
        if key.is_empty() || seen.iter().any(|k| k == &key) {
            continue;
        }
        seen.push(key);
        names.push(n.clone());
    }
    for name in names {
        let vol = c
            .app_volumes
            .iter()
            .find(|a| audio_app_key(&a.name) == audio_app_key(&name))
            .map(|a| a.volume)
            .unwrap_or(1.0);
        let display = audio_app_display(&name);
        b.audio_row(
            &display,
            &format!("app:{name}"),
            vol > 0.001,
            vol,
            AudioIcon::App(display.clone()),
        );
    }
    b.dim_text("More apps appear when they play audio.");
    b.sub("Tracks", "");
    b.toggle(
        "Separate audio tracks",
        c.separate_audio_tracks,
        Act::SetKey("separate_audio_tracks", None),
    );
    b.dim_text("PC sound and microphone as two tracks. Off mixes both into one.");
    b.sub("Microphone", "");
    b.dropdown("Device", &app.microphone_label(), Act::Popup(PopupKind::Microphone));
    if app.microphone_label() == "No microphone found" {
        b.dim_text("Connect a microphone in Windows, then reopen Settings.");
    }
    let test_on = app.mic_test;
    b.toggle("Live level", test_on, Act::SetKey("mic_test", None));
    if test_on {
        b.meter("Input", app.mic_level());
    }

    // ---------------- Audio extras ----------------
    b.sub("Processing", "");
    b.toggle("Mono", c.audio_mono, Act::SetKey("audio_mono", None));
    b.dim_text("Mixes both sources to one centered channel.");
    b.toggle(
        "Push to talk",
        c.ptt_enabled,
        Act::SetKey("ptt_enabled", None),
    );
    b.hotkey(
        "Push to talk key",
        &c.ptt_hotkey,
        app.hotkey_target == Some(HotkeyTarget::Ptt),
        HotkeyTarget::Ptt,
    );
    b.dim_text("Microphone only while the key is held, during a recording.");
    b.toggle(
        "Noise suppression",
        c.noise_suppression,
        Act::SetKey("noise_suppression", None),
    );
    b.dim_text("Soft gate and high-pass filter, no model.");

    // ---------------- Voice clipping ----------------
    b.sub("Voice commands", "Say a phrase to save a clip. Works offline.");
    if app.voice_lang.is_some() {
        b.toggle(
            "Voice clipping",
            c.voice_clip,
            Act::SetKey("voice_clip", None),
        );
    } else {
        b.toggle_disabled("Voice clipping");
    }
    b.text(&app.voice_status());
    if let Some(lang) = &app.voice_lang {
        b.text(&format!("Recognizer language: {lang}"));
        b.text(&format!(
            "Phrases: {}",
            crate::voice::phrases_hint(lang)
        ));
        b.dim_text("Pauses while the player or editor is open.");
    } else {
        b.dim_text("Install a speech pack in Windows Settings → Language → Speech.");
    }

    b.gap(24.0);
}

fn build_video_overlays(b: &mut Builder, app: &super::App) {
    let c = &app.config;
    b.sub("Webcam", "Camera picture in a corner of the clip");
    let has_camera = !app.cameras.is_empty();
    if has_camera {
        b.toggle(
            "Webcam overlay",
            c.webcam_overlay,
            Act::SetKey("webcam_overlay", None),
        );
    } else {
        b.toggle_disabled("Webcam overlay");
    }
    b.text(&app.webcam_status());
    if has_camera {
        b.dropdown(
            "Camera",
            &app.webcam_device_label(),
            Act::Popup(PopupKind::WebcamDevice),
        );
        b.segs(
            "Size",
            vec![("small", "Small"), ("medium", "Medium"), ("large", "Large")],
            &c.webcam_size,
            "webcam_size",
        );
        b.segs(
            "Corner",
            vec![
                ("top_left", "Top left"),
                ("top_right", "Top right"),
                ("bottom_left", "Bottom left"),
                ("bottom_right", "Bottom right"),
            ],
            &c.webcam_corner,
            "webcam_corner",
        );
        b.toggle("Mirror", c.webcam_mirror, Act::SetKey("webcam_mirror", None));
        b.dim_text("Runs only while the buffer or a recording is active.");
    } else {
        b.dim_text("Connect a camera to use the overlay.");
    }

    // ---------------- Input overlay ----------------
    b.sub("Input overlay", "Recent keys and clicks in a corner");
    b.toggle(
        "Input overlay",
        c.input_overlay,
        Act::SetKey("input_overlay", None),
    );
    b.text(&app.input_overlay_status());
    b.segs(
        "Position",
        vec![
            ("top_left", "Top left"),
            ("top_right", "Top right"),
            ("bottom_left", "Bottom left"),
            ("bottom_right", "Bottom right"),
        ],
        &c.input_position,
        "input_position",
    );
    b.segs(
        "Size",
        vec![("small", "Small"), ("medium", "Medium"), ("large", "Large")],
        &c.input_size,
        "input_size",
    );
    b.toggle("Keys", c.input_keys, Act::SetKey("input_keys", None));
    b.toggle("Mouse clicks", c.input_mouse, Act::SetKey("input_mouse", None));
    b.dim_text("Shows up to 3 recent keys for about 1 s. Local only.");

    b.gap(24.0);
}

fn build_screen_recording(b: &mut Builder, app: &super::App) {
    let c = &app.config;
    b.dropdown(
        "Monitor",
        &app.selected_monitor_label(),
        Act::Popup(PopupKind::Monitor),
    );
    b.toggle(
        "Capture mouse cursor",
        c.capture_cursor,
        Act::SetKey("capture_cursor", None),
    );
    b.segs(
        "Aspect ratio",
        vec![
            ("monitor", "Monitor"),
            ("16:9", "16:9"),
            ("16:10", "16:10"),
            ("4:3", "4:3"),
        ],
        &c.aspect_ratio,
        "aspect_ratio",
    );
    b.gap(24.0);
}

fn build_custom_games(b: &mut Builder, app: &super::App) {
    let c = &app.config;
    if c.custom_games.is_empty() {
        b.text("No custom game settings. All games use the settings above.");
    }
    for (i, g) in c.custom_games.iter().enumerate() {
        if !g.path.is_empty() {
            b.dim_text(&short_path(&g.path, 64));
        }
        b.segs_row(
            &format!("{}: recording mode", g.name),
            vec![("clips", "Clips"), ("session", "Session"), ("off", "Off")],
            &g.mode,
            "game_mode_row",
            i,
        );
        b.segs_row(
            &format!("{}: quality", g.name),
            vec![
                ("default", "Default"),
                ("low", "Low"),
                ("standard", "Standard"),
                ("high", "High"),
                ("ultra", "Ultra"),
            ],
            &g.quality,
            "game_quality_row",
            i,
        );
        b.button("Remove game", false, Act::RemoveGame(i));
    }
    b.button("Add game…", false, Act::Button("add_game"));
    b.dim_text("Pick the game's .exe file. The name comes from the file.");
    if let Some(msg) = &app.notice {
        b.text(msg);
    }
    b.gap(24.0);
}

fn build_storage(b: &mut Builder, app: &super::App) {
    let c = &app.config;
    b.sub("Capture folder", "Where clips and screenshots go");
    b.text(&c.resolved_save_dir().to_string_lossy());
    let used = app.used_bytes();
    let drive = app.drive_label();
    b.text(&format!("Clips: {}, Drive: {}", crate::storage::format_bytes(used), drive));
    b.button("Change folder", false, Act::Button("change_folder"));
    b.button("Open folder", false, Act::Button("open_folder"));

    b.sub("Storage limit", "Oldest files go first when the limit is reached");
    let lim = c.storage_limit_gb;
    let is_preset = crate::config::STORAGE_LIMIT_PRESETS.contains(&lim);
    b.segs(
        "Limit",
        vec![
            ("0", "No limit"),
            ("1", "1 GB"),
            ("5", "5 GB"),
            ("10", "10 GB"),
            ("25", "25 GB"),
            ("50", "50 GB"),
            ("100", "100 GB"),
            ("200", "200 GB"),
        ],
        &if is_preset { lim.to_string() } else { String::new() },
        "storage_limit",
    );
    b.segs(
        "Custom limit",
        vec![("custom", "Custom")],
        if is_preset { "" } else { "custom" },
        "storage_limit_custom",
    );
    if !is_preset || lim > 200 {
        b.slider(
            "Custom limit",
            &format!("{lim} GB"),
            (lim.min(500) as f32) / 500.0,
            true,
            SliderId::StorageLimit,
        );
    }
    b.toggle(
        "Only delete long recordings",
        c.only_delete_long,
        Act::SetKey("only_delete_long", None),
    );
    b.toggle(
        "Use recycle bin",
        c.use_recycle_bin,
        Act::SetKey("use_recycle_bin", None),
    );
    b.dim_text("Delete moves files to the Windows recycle bin.");
    b.gap(24.0);
}

fn build_video_editor(b: &mut Builder, _app: &super::App) {
    b.dim_text("No settings here. Trim, text, stickers and speed are in the clip editor.");
    b.gap(24.0);
}

fn build_sound_alerts(b: &mut Builder, app: &super::App) {
    let c = &app.config;
    b.toggle("Sound alerts", c.sound_alerts, Act::SetKey("sound_alerts", None));
    b.dim_text("Short quiet sound on clip, bookmark and screenshot.");
    b.gap(24.0);
}

fn build_overlay(b: &mut Builder, app: &super::App) {
    let c = &app.config;
    b.toggle("Toast", c.toast, Act::SetKey("toast", None));
    let pos = if c.toast { c.toast_position.as_str() } else { "" };
    b.segs(
        "Toast corner",
        vec![
            ("top_left", "Top left"),
            ("top_right", "Top right"),
            ("bottom_left", "Bottom left"),
            ("bottom_right", "Bottom right"),
        ],
        pos,
        "toast_pos",
    );
    b.gap(24.0);
}

fn build_general(b: &mut Builder, app: &super::App) {
    let c = &app.config;
    b.sub("Discord", "Shows your game in Discord, local only");
    if crate::discord::app_id_configured() {
        b.toggle(
            "Show what I'm doing on Discord",
            c.discord_presence,
            Act::SetKey("discord_presence", None),
        );
    } else {
        b.toggle_disabled("Show what I'm doing on Discord");
    }
    let discord_status = app.discord_status();
    b.text(&discord_status);
    if !crate::discord::app_id_configured() {
        b.dim_text("Discord presence is not set up in this build.");
    } else if !c.discord_presence {
        b.dim_text("Discord presence is off. Turn it on to show your game in Discord.");
    } else if discord_status != "Discord: connected" {
        b.dim_text("Discord is not connected. Start Discord to show your activity.");
    }

    b.sub("Settings backup", "One file with every setting");
    b.button("Save settings…", false, Act::Button("save_settings"));
    b.button("Load settings…", false, Act::Button("load_settings"));
    if let Some(msg) = &app.notice {
        b.text(msg);
    }

    b.sub("Windows", "");
    b.toggle(
        "Start with Windows",
        app.autostart,
        Act::SetKey("autostart", None),
    );
    b.toggle(
        "Start minimized to tray",
        c.start_minimized,
        Act::SetKey("start_minimized", None),
    );
    b.gap(24.0);
}

fn build_advanced(b: &mut Builder, app: &super::App) {
    let c = &app.config;
    let arena = app.last_status.mem_video_arena;
    b.slider(
        "Buffer size (RAM)",
        &format!("{:.1} MB allocated", arena as f64 / (1024.0 * 1024.0)),
        frac_u32(c.buffer_mb, crate::config::MIN_BUFFER_MB, crate::config::MAX_BUFFER_MB),
        true,
        SliderId::Buffer,
    );
    let (emw, emh) = app.selected_monitor_size();
    let etarget = c.target_dimensions(emw.max(2), emh.max(2));
    let eest = crate::video_caps::estimate_ring_ram(arena, etarget.width, etarget.height, c.fps);
    b.text(&crate::video_caps::buffer_status_text(eest, arena));
    if eest.over_limit {
        b.dim_text("Estimated RAM use is above 1 GB. Lower clip length, resolution or frame rate.");
    }
    b.button("Open logs folder", false, Act::Button("open_logs"));
    b.button("Copy log", false, Act::Button("copy_log"));
    b.gap(24.0);
}

fn build_updates(b: &mut Builder, app: &super::App) {
    let c = &app.config;
    b.dim_text("Checks GitHub Releases. No telemetry, no account.");
    b.toggle(
        "Download updates automatically",
        c.auto_download_updates,
        Act::SetKey("auto_download_updates", None),
    );
    b.toggle(
        "Install updates automatically",
        c.auto_install_updates,
        Act::SetKey("auto_install_updates", None),
    );
    b.button("Check for updates", false, Act::Button("check_updates"));
    b.text(&app.update_status());
    if app.update_show_download() {
        b.button("Download update", false, Act::Button("download_update"));
    }
    if app.update_show_install() {
        b.button("Install update", true, Act::Button("install_update"));
    }
    b.dim_text("Installs only when idle.");
    b.gap(24.0);
}

fn build_help_feedback(b: &mut Builder, _app: &super::App) {
    b.button("Report a bug", false, Act::Button("report_bug"));
    b.button("Open logs", false, Act::Button("open_logs"));
    b.dim_text("Report a bug opens an email to renderdrx@gmail.com.");
    b.gap(24.0);
}

pub fn frac_u32(v: u32, min: u32, max: u32) -> f32 {
    if max <= min {
        0.0
    } else {
        ((v.clamp(min, max) - min) as f32) / ((max - min) as f32)
    }
}

/// Slider value 0..1 from the mouse x position.
pub fn slider_fraction(rect: Rect, scale: f32, mx: f32) -> f32 {
    let inset = 8.0 * scale;
    let usable = (rect.w - 2.0 * inset).max(1.0);
    ((mx - (rect.x + inset)) / usable).clamp(0.0, 1.0)
}

/// Knob x position for a slider value 0..1.
pub fn slider_knob_x(rect: Rect, scale: f32, frac: f32) -> f32 {
    let inset = 8.0 * scale;
    rect.x + inset + frac.clamp(0.0, 1.0) * (rect.w - 2.0 * inset).max(1.0)
}

/// Vertical track bounds (top = 100 %, bottom = 0 %) inside the player
/// volume bar.
pub fn volume_track_bounds(rect: Rect, scale: f32) -> (f32, f32) {
    let inset = 12.0 * scale;
    (rect.y + inset, rect.bottom() - inset)
}

/// Volume level 0..1 from the mouse y position inside the volume bar.
pub fn volume_level_from_y(rect: Rect, scale: f32, my: f32) -> f32 {
    let (top, bottom) = volume_track_bounds(rect, scale);
    crate::player::level_from_y(my, top, bottom)
}

/// Knob y position for a volume level 0..1 inside the volume bar.
pub fn volume_knob_y(rect: Rect, scale: f32, level: f32) -> f32 {
    let (top, bottom) = volume_track_bounds(rect, scale);
    crate::player::y_from_level(level, top, bottom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discord_hint_starts_above_20_mb() {
        assert_eq!(discord_size_hint(0), None);
        assert_eq!(discord_size_hint(DISCORD_LIMIT_BYTES), None);
        let hint = discord_size_hint(DISCORD_LIMIT_BYTES + 1).unwrap();
        assert!(hint.contains("20 MB"));
        assert!(hint.contains("Discord"));
        assert!(discord_size_hint(23_000_000).is_some());
    }
}
