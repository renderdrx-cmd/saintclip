//! Layout (logische Pixel * DPI-Faktor) fuer Haupt- und Erweitert-Ansicht.
//! Wird sowohl zum Zeichnen als auch fuer die Trefferpruefung der Maus genutzt.

use super::App;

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

#[derive(Debug, Clone)]
pub struct Segment {
    pub rect: Rect,
    pub value: &'static str,
    pub label: &'static str,
}

#[derive(Debug, Clone)]
pub struct ClipRowLayout {
    pub index: usize,
    pub rect: Rect,
    pub thumb: Rect,
    pub play: Rect,
    pub explorer: Rect,
    pub delete: Rect,
    pub confirm_yes: Rect,
    pub confirm_no: Rect,
    pub star: Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    Microphone,
    Monitor,
    SaveDir,
    Toast,
    Hotkeys,
    ClipLengths,
    GameMode,
    AudioApps,
    Sort,
    Quality,
    Advanced,
}

#[derive(Debug, Clone)]
pub struct MenuEntry {
    pub rect: Rect,
    pub action: MenuAction,
    pub label: &'static str,
    pub value: String,
}

/// Aufgeklapptes Settings-Menue rechts oben.
pub struct MenuLayout {
    pub panel: Rect,
    pub items: Vec<MenuEntry>,
    pub separator_y: f32,
}

/// Grosse Abspielansicht eines Clips.
pub struct PlayerLayout {
    pub back: Rect,
    pub title: Rect,
    pub video: Rect,
    pub play: Rect,
    pub timeline: Rect,
    pub time: Rect,
    pub mute: Rect,
}

pub struct MainLayout {
    pub logo: Rect,
    pub gear: Rect,
    pub status: Rect,
    pub subline: Rect,
    pub clip_button: Rect,
    pub message: Rect,
    pub clip_label: Rect,
    pub clip_value: Rect,
    pub clip_slider: Rect,
    pub save_label: Rect,
    pub change_dir: Rect,
    pub open_folder: Rect,
    pub path: Rect,
    pub sys_label: Rect,
    pub sys_value: Rect,
    pub sys_slider: Rect,
    pub mic_label: Rect,
    pub mic_dropdown: Rect,
    pub micvol_label: Rect,
    pub micvol_value: Rect,
    pub mic_slider: Rect,
    pub auto_button: Rect,
    pub auto_summary: Rect,
    pub gallery_title: Rect,
    pub gallery_count: Rect,
    pub gallery_area: Rect,
    /// (Schiene, Daumen)
    pub scrollbar: Option<(Rect, Rect)>,
    pub rows: Vec<ClipRowLayout>,
    pub max_scroll: f32,
}

pub struct AdvLayout {
    pub back: Rect,
    pub resolution: Vec<Segment>,
    pub fps: Vec<Segment>,
    pub bitrate_mode: Vec<Segment>,
    pub bitrate_slider: Rect,
    pub quality: Vec<Segment>,
    pub encoder: Vec<Segment>,
    pub hotkey: Rect,
    pub monitor: Rect,
    pub audio_slider: Rect,
    pub buffer_slider: Rect,
    pub toast_mode: Vec<Segment>,
    pub cursor_mode: Vec<Segment>,
    pub autostart_mode: Vec<Segment>,
    pub message: Rect,
}

pub struct Layout {
    pub scale: f32,
    pub main: MainLayout,
    pub adv: AdvLayout,
    pub menu: Option<MenuLayout>,
    pub player: PlayerLayout,
    pub version: Rect,
    pub quit: Rect,
}

const CLIP_MIN: u32 = crate::config::MIN_CLIP_SECONDS;
const CLIP_MAX: u32 = crate::config::MAX_CLIP_SECONDS;

fn segments(
    s: f32,
    x: f32,
    y: f32,
    h: f32,
    item_w: f32,
    gap: f32,
    items: &[(&'static str, &'static str)],
) -> Vec<Segment> {
    items
        .iter()
        .enumerate()
        .map(|(i, (value, label))| Segment {
            rect: Rect::new(x + (i as f32) * (item_w + gap) * s, y, item_w * s, h * s),
            value,
            label,
        })
        .collect()
}

pub fn compute(app: &App) -> Layout {
    let s = app.scale.max(1.0);
    let w = app.client_w.max(1.0);
    let h = app.client_h.max(1.0);
    let px = |v: f32| v * s;
    let right = w - px(28.0);

    // ---------------- Hauptansicht ----------------
    let clip_slider_hit = |y: f32| Rect::new(px(28.0), px(y), px(504.0), px(26.0));

    let auto_bottom = px(440.0);
    let footer_y = h - px(28.0);
    let gallery_top = px(478.0);
    let gallery_bottom = (footer_y - px(10.0)).max(gallery_top + px(40.0));
    let gallery_area = Rect::new(px(28.0), gallery_top, px(504.0), (gallery_bottom - gallery_top).max(1.0));

    let row_h = px(70.0);
    let row_step = px(76.0);
    let n = app.clips.len();
    let content_h = if n == 0 { 0.0 } else { n as f32 * row_step - px(6.0) };
    let max_scroll = (content_h - gallery_area.h).max(0.0);
    let scroll = app.gallery_scroll.clamp(0.0, max_scroll);

    let mut rows = Vec::with_capacity(n);
    for i in 0..n {
        let y = gallery_top - scroll + i as f32 * row_step;
        let rect = Rect::new(px(28.0), y, px(504.0), row_h);
        let thumb = Rect::new(rect.x + px(8.0), rect.y + px(8.0), px(96.0), px(54.0));
        let btn_y = rect.y + px(45.0);
        rows.push(ClipRowLayout {
            index: i,
            rect,
            thumb,
            play: Rect::new(px(144.0), btn_y, px(40.0), px(20.0)),
            explorer: Rect::new(px(190.0), btn_y, px(120.0), px(20.0)),
            delete: Rect::new(px(316.0), btn_y, px(70.0), px(20.0)),
            confirm_yes: Rect::new(px(144.0), btn_y, px(118.0), px(20.0)),
            confirm_no: Rect::new(px(270.0), btn_y, px(78.0), px(20.0)),
            star: Rect::new(rect.right() - px(40.0), rect.y + px(7.0), px(30.0), px(26.0)),
        });
    }

    let scrollbar = if max_scroll > 0.5 {
        let track = Rect::new(w - px(22.0), gallery_top, px(3.0), gallery_area.h);
        let thumb_h = ((gallery_area.h / content_h) * track.h).max(px(22.0)).min(track.h);
        let thumb_y = track.y + (scroll / max_scroll) * (track.h - thumb_h);
        Some((track, Rect::new(track.x, thumb_y, track.w, thumb_h)))
    } else {
        None
    };

    let main = MainLayout {
        logo: Rect::new(px(28.0), px(15.0), px(120.0), px(28.0)),
        gear: Rect::new(px(500.0), px(13.0), px(34.0), px(30.0)),
        status: Rect::new(px(226.0), px(15.0), px(264.0), px(28.0)),
        subline: Rect::new(px(28.0), px(42.0), px(504.0), px(18.0)),
        clip_button: Rect::new(px(28.0), px(68.0), px(504.0), px(54.0)),
        message: Rect::new(px(28.0), px(130.0), px(504.0), px(18.0)),
        clip_label: Rect::new(px(28.0), px(160.0), px(300.0), px(18.0)),
        clip_value: Rect::new(right - px(90.0), px(160.0), px(90.0), px(18.0)),
        clip_slider: clip_slider_hit(178.0),
        save_label: Rect::new(px(28.0), px(214.0), px(220.0), px(18.0)),
        change_dir: Rect::new(right - px(140.0), px(211.0), px(48.0), px(24.0)),
        open_folder: Rect::new(right - px(86.0), px(211.0), px(86.0), px(24.0)),
        path: Rect::new(px(28.0), px(233.0), px(504.0), px(18.0)),
        sys_label: Rect::new(px(28.0), px(260.0), px(300.0), px(18.0)),
        sys_value: Rect::new(right - px(90.0), px(260.0), px(90.0), px(18.0)),
        sys_slider: clip_slider_hit(278.0),
        mic_label: Rect::new(px(28.0), px(308.0), px(120.0), px(28.0)),
        mic_dropdown: Rect::new(right - px(212.0), px(308.0), px(212.0), px(28.0)),
        micvol_label: Rect::new(px(28.0), px(346.0), px(300.0), px(18.0)),
        micvol_value: Rect::new(right - px(90.0), px(346.0), px(90.0), px(18.0)),
        mic_slider: clip_slider_hit(364.0),
        auto_button: Rect::new(px(28.0), px(398.0), px(118.0), px(30.0)),
        auto_summary: Rect::new(px(158.0), px(394.0), (w - px(28.0)) - px(158.0), px(38.0)),
        gallery_title: Rect::new(px(28.0), px(449.0), px(300.0), px(20.0)),
        gallery_count: Rect::new(right - px(100.0), px(449.0), px(100.0), px(20.0)),
        gallery_area,
        scrollbar,
        rows,
        max_scroll,
    };
    let _ = auto_bottom;

    // ---------------- Erweitert ----------------
    let cx = px(214.0);
    let cy = |y: f32| y * s;

    let adv = AdvLayout {
        back: Rect::new(right - px(72.0), px(15.0), px(72.0), px(26.0)),
        resolution: segments(
            s,
            cx,
            cy(64.0),
            28.0,
            61.0,
            2.0,
            &[
                ("source", "Quelle"),
                ("1440p", "1440p"),
                ("1080p", "1080p"),
                ("720p", "720p"),
                ("480p", "480p"),
            ],
        ),
        fps: segments(
            s,
            cx,
            cy(102.0),
            28.0,
            70.0,
            4.0,
            &[("30", "30 fps"), ("60", "60 fps")],
        ),
        bitrate_mode: segments(
            s,
            cx,
            cy(138.0),
            26.0,
            84.0,
            4.0,
            &[("auto", "Automatisch"), ("manual", "Manuell")],
        ),
        bitrate_slider: Rect::new(px(28.0), cy(170.0), px(504.0), px(26.0)),
        quality: segments(
            s,
            cx,
            cy(206.0),
            28.0,
            76.0,
            4.0,
            &[
                ("low", "Niedrig"),
                ("medium", "Mittel"),
                ("high", "Hoch"),
                ("ultra", "Ultra"),
            ],
        ),
        encoder: segments(
            s,
            cx,
            cy(242.0),
            28.0,
            102.0,
            4.0,
            &[
                ("auto", "Auto"),
                ("hardware", "Hardware"),
                ("software", "Software"),
            ],
        ),
        hotkey: Rect::new(px(214.0), cy(278.0), px(318.0), px(30.0)),
        monitor: Rect::new(px(214.0), cy(318.0), px(318.0), px(28.0)),
        audio_slider: Rect::new(px(28.0), cy(366.0), px(504.0), px(26.0)),
        buffer_slider: Rect::new(px(28.0), cy(422.0), px(504.0), px(26.0)),
        toast_mode: segments(
            s,
            cx,
            cy(462.0),
            28.0,
            60.0,
            4.0,
            &[("on", "Ein"), ("off", "Aus")],
        ),
        cursor_mode: segments(
            s,
            cx,
            cy(498.0),
            28.0,
            60.0,
            4.0,
            &[("on", "Ein"), ("off", "Aus")],
        ),
        autostart_mode: segments(
            s,
            cx,
            cy(534.0),
            28.0,
            60.0,
            4.0,
            &[("on", "Ein"), ("off", "Aus")],
        ),
        message: Rect::new(px(28.0), cy(576.0), px(504.0), px(38.0)),
    };

    // ---------------- Settings-Menue ----------------
    let menu = if app.settings_open {
        let item_h = px(32.0);
        let panel_w = px(296.0);
        let panel_x = w - px(24.0) - panel_w;
        let panel_y = px(48.0);
        let pad = px(6.0);
        let rows: [(&'static str, MenuAction, String); 11] = [
            ("Mikrofon", MenuAction::Microphone, app.microphone_label()),
            ("Monitor", MenuAction::Monitor, app.selected_monitor_short()),
            ("Speicherort", MenuAction::SaveDir, String::new()),
            ("Toast", MenuAction::Toast, toast_position_label(&app.config).to_string()),
            ("Hotkeys", MenuAction::Hotkeys, app.hotkeys_short()),
            ("Clip-Längen", MenuAction::ClipLengths, app.clip_lengths_short()),
            ("Spiel-Erkennung", MenuAction::GameMode, game_mode_label(&app.config.game_mode).to_string()),
            ("Audio-Apps", MenuAction::AudioApps, app.audio_apps_short()),
            ("Qualität", MenuAction::Quality, quality_label(&app.config.quality).to_string()),
            ("Sortierung", MenuAction::Sort, sort_label(app.sort_order).to_string()),
            ("Advanced Mode", MenuAction::Advanced, String::new()),
        ];
        let sep_gap = px(9.0);
        let n = rows.len();
        let panel_h = pad * 2.0 + n as f32 * item_h + px(32.0) + sep_gap;
        let panel = Rect::new(panel_x, panel_y, panel_w, panel_h);
        let mut items = Vec::with_capacity(n);
        let mut y = panel_y + pad;
        let mut separator_y = 0.0;
        for (label, action, value) in rows.into_iter() {
            if action == MenuAction::Advanced {
                separator_y = y + sep_gap * 0.5;
                y += sep_gap;
            }
            items.push(MenuEntry {
                rect: Rect::new(panel_x + pad, y, panel_w - pad * 2.0, item_h),
                action,
                label,
                value,
            });
            y += item_h;
        }
        Some(MenuLayout {
            panel,
            items,
            separator_y,
        })
    } else {
        None
    };

    // ---------------- Abspielansicht ----------------
    let pm = px(20.0);
    let ctrl_y = h - px(68.0);
    let ctrl_h = px(36.0);
    let mute = Rect::new(w - pm - px(92.0), ctrl_y, px(92.0), ctrl_h);
    let time = Rect::new(mute.x - px(8.0) - px(116.0), ctrl_y, px(116.0), ctrl_h);
    let play = Rect::new(pm, ctrl_y, ctrl_h, ctrl_h);
    let timeline = Rect::new(
        play.right() + px(8.0),
        ctrl_y,
        (time.x - px(8.0) - (play.right() + px(8.0))).max(10.0),
        ctrl_h,
    );
    let player = PlayerLayout {
        back: Rect::new(pm, px(14.0), px(86.0), px(28.0)),
        title: Rect::new(px(112.0), px(14.0), (w - px(112.0) - pm).max(10.0), px(28.0)),
        video: Rect::new(
            pm,
            px(52.0),
            (w - 2.0 * pm).max(10.0),
            (ctrl_y - px(12.0) - px(52.0)).max(10.0),
        ),
        play,
        timeline,
        time,
        mute,
    };

    let version = Rect::new(px(28.0), footer_y, px(60.0), px(22.0));
    let quit = Rect::new(right - px(66.0), footer_y, px(66.0), px(22.0));

    Layout {
        scale: s,
        main,
        adv,
        menu,
        player,
        version,
        quit,
    }
}

/// Hilfsfunktion: Slider-Wert 0..1 aus der Mausposition (mit Knopf-Einstand).
pub fn slider_fraction(rect: Rect, scale: f32, mx: f32) -> f32 {
    let inset = 8.0 * scale;
    let usable = (rect.w - 2.0 * inset).max(1.0);
    ((mx - (rect.x + inset)) / usable).clamp(0.0, 1.0)
}

/// Position des Slider-Knopfs fuer einen Wert 0..1.
pub fn slider_knob_x(rect: Rect, scale: f32, frac: f32) -> f32 {
    let inset = 8.0 * scale;
    rect.x + inset + frac.clamp(0.0, 1.0) * (rect.w - 2.0 * inset).max(1.0)
}

pub fn frac_u32(v: u32, min: u32, max: u32) -> f32 {
    if max <= min {
        0.0
    } else {
        ((v.clamp(min, max) - min) as f32) / ((max - min) as f32)
    }
}

pub fn clip_frac(v: u32) -> f32 {
    frac_u32(v, CLIP_MIN, CLIP_MAX)
}

/// Kurzer Text fuer die Toast-Einstellung (Menue und Untermenue).
pub fn toast_position_label(cfg: &crate::config::Config) -> &'static str {
    if !cfg.toast {
        return "Aus";
    }
    match cfg.toast_position.as_str() {
        "top_right" => "Rechts oben",
        "top_left" => "Links oben",
        "bottom_left" => "Links unten",
        _ => "Rechts unten",
    }
}

pub fn game_mode_label(m: &str) -> &'static str {
    match m {
        "games" => "Nur in Spielen",
        "toggle" => "Hotkey",
        _ => "Immer",
    }
}

pub fn sort_label(o: crate::gallery::SortOrder) -> &'static str {
    match o {
        crate::gallery::SortOrder::Newest => "Neueste",
        crate::gallery::SortOrder::Oldest => "Älteste",
        crate::gallery::SortOrder::Largest => "Größte",
        crate::gallery::SortOrder::Name => "Name",
    }
}

pub fn quality_label(q: &str) -> &'static str {
    match q {
        "low" => "Niedrig",
        "medium" => "Mittel",
        "ultra" => "Ultra",
        _ => "Hoch",
    }
}
