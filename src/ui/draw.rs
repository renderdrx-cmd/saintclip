//! Direct2D-/DirectWrite-Zeichnung der Oberflaeche (monochrom, Theme-Farben).

use super::layout::{
    clip_frac, compute, frac_u32, slider_knob_x, ClipRowLayout, Layout, MenuLayout, Rect, Segment,
};
use super::{App, View};
use crate::config::{
    MAX_AUDIO_BITRATE_KBPS, MAX_BUFFER_MB, MIN_AUDIO_BITRATE_KBPS, MIN_BUFFER_MB,
};
use crate::gallery::{format_date_time, format_duration, MediaKind};
use crate::theme::Theme;
use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{HWND, RECT, SIZE, D2DERR_RECREATE_TARGET};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1RenderTarget,
    ID2D1SolidColorBrush, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_DRAW_TEXT_OPTIONS_NONE,
    D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE,
    D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{DeleteObject, HBITMAP};
use windows::Win32::Graphics::Imaging::{IWICImagingFactory, CLSID_WICImagingFactory, WICBitmapUseAlpha};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF, SIIGBF_BIGGERSIZEOK,
    SIIGBF_THUMBNAILONLY,
};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

struct ThumbCache {
    stamp: u64,
    bitmap: Option<ID2D1Bitmap>,
    attempts: u8,
}

pub struct Renderer {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    wic: Option<IWICImagingFactory>,
    hwnd_target: Option<ID2D1HwndRenderTarget>,
    target: Option<ID2D1RenderTarget>,
    thumbs: HashMap<PathBuf, ThumbCache>,
    /// Zuletzt gerenderter Video-Frame der Abspielansicht (nur einer).
    player_bitmap: Option<(u64, ID2D1Bitmap)>,
}

impl Renderer {
    pub fn new() -> Result<Self> {
        unsafe {
            let d2d: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let wic: Option<IWICImagingFactory> =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok();
            Ok(Self {
                d2d,
                dwrite,
                wic,
                hwnd_target: None,
                target: None,
                thumbs: HashMap::new(),
                player_bitmap: None,
            })
        }
    }

    fn rt(&self) -> &ID2D1RenderTarget {
        self.target.as_ref().expect("RenderTarget fehlt")
    }

    fn ensure_target(&mut self, hwnd: HWND) -> Result<()> {
        if self.hwnd_target.is_some() {
            return Ok(());
        }
        unsafe {
            let mut rc = RECT::default();
            GetClientRect(hwnd, &mut rc)?;
            let w = (rc.right - rc.left).max(1) as u32;
            let h = (rc.bottom - rc.top).max(1) as u32;
            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U { width: w, height: h },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let hwnd_target = self.d2d.CreateHwndRenderTarget(&rt_props, &hwnd_props)?;
            hwnd_target.SetDpi(96.0, 96.0);
            let target: ID2D1RenderTarget = hwnd_target.cast()?;
            self.hwnd_target = Some(hwnd_target);
            self.target = Some(target);
            self.thumbs.clear();
        }
        Ok(())
    }

    pub fn resize(&mut self, hwnd: HWND) {
        if let Some(ht) = &self.hwnd_target {
            unsafe {
                let mut rc = RECT::default();
                if GetClientRect(hwnd, &mut rc).is_ok() {
                    let size = D2D_SIZE_U {
                        width: (rc.right - rc.left).max(1) as u32,
                        height: (rc.bottom - rc.top).max(1) as u32,
                    };
                    let _ = ht.Resize(&size);
                }
            }
        }
    }

    fn drop_target(&mut self) {
        self.hwnd_target = None;
        self.target = None;
        self.thumbs.clear();
        self.player_bitmap = None;
    }

    /// Kopiert einen neuen Video-Frame einmal in eine D2D-Bitmap (nur bei neuer seq).
    fn prepare_player_bitmap(&mut self, app: &App) {
        let Some(frame) = &app.player_frame else {
            self.player_bitmap = None;
            return;
        };
        if let Some((seq, _)) = &self.player_bitmap {
            if *seq == frame.seq {
                return;
            }
        }
        let w = frame.width;
        let h = frame.height;
        if w < 2 || h < 2 || frame.bgra.len() < (w as usize * h as usize * 4) {
            return;
        }
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let size = D2D_SIZE_U { width: w, height: h };
        let created = unsafe {
            self.rt().CreateBitmap(
                size,
                Some(frame.bgra.as_ptr() as *const c_void),
                w * 4,
                &props,
            )
        };
        if let Ok(bmp) = created {
            self.player_bitmap = Some((frame.seq, bmp));
        }
    }

    pub fn paint(&mut self, hwnd: HWND, app: &App) -> Result<()> {
        self.ensure_target(hwnd)?;
        let l = compute(app);
        if app.view == View::Player {
            self.prepare_player_bitmap(app);
        } else if self.player_bitmap.is_some() {
            self.player_bitmap = None;
        }
        if app.view == View::Main {
            self.prepare_thumbs(app, &l);
        }
        let body = {
            let rt = self.rt();
            unsafe {
                rt.BeginDraw();
            }
            let res = self.draw_body(app, &l);
            let end = unsafe { rt.EndDraw(None, None) };
            (res, end)
        };
        if let Err(e) = body.0 {
            log::draw_error(&e);
        }
        match body.1 {
            Ok(()) => Ok(()),
            Err(e) if e.code() == D2DERR_RECREATE_TARGET => {
                self.drop_target();
                Ok(())
            }
            Err(e) => Err(e.into()),
        }
    }

    fn prepare_thumbs(&mut self, app: &App, l: &Layout) {
        let live: HashSet<PathBuf> = app.clips.iter().map(|c| c.path.clone()).collect();
        self.thumbs.retain(|p, _| live.contains(p));
        for row in &l.main.rows {
            if row.index >= app.clips.len() {
                continue;
            }
            if row.rect.bottom() < l.main.gallery_area.y || row.rect.y > l.main.gallery_area.bottom() {
                continue;
            }
            let clip = &app.clips[row.index];
            let stamp = entry_stamp(clip);
            if let Some(t) = self.thumbs.get(&clip.path) {
                if t.stamp == stamp && (t.bitmap.is_some() || t.attempts >= 3) {
                    continue;
                }
            }
            let attempts = self
                .thumbs
                .get(&clip.path)
                .filter(|t| t.stamp == stamp)
                .map(|t| t.attempts.saturating_add(1))
                .unwrap_or(1);
            let bitmap = self.load_thumbnail(&clip.path);
            self.thumbs.insert(
                clip.path.clone(),
                ThumbCache {
                    stamp,
                    bitmap,
                    attempts,
                },
            );
        }
    }

    fn load_thumbnail(&self, path: &Path) -> Option<ID2D1Bitmap> {
        let wic = self.wic.as_ref()?;
        let rt = self.target.as_ref()?;
        unsafe {
            let wide: Vec<u16> = path
                .as_os_str()
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let factory = SHCreateItemFromParsingName::<_, _, IShellItemImageFactory>(
                PCWSTR(wide.as_ptr()),
                None,
            )
            .ok()?;
            let hbm: HBITMAP = factory
                .GetImage(
                    SIZE { cx: 320, cy: 180 },
                    SIIGBF(SIIGBF_THUMBNAILONLY.0 | SIIGBF_BIGGERSIZEOK.0),
                )
                .ok()?;
            let wic_bitmap = wic.CreateBitmapFromHBITMAP(hbm, None, WICBitmapUseAlpha);
            let _ = DeleteObject(hbm);
            let wic_bitmap = wic_bitmap.ok()?;
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            rt.CreateBitmapFromWicBitmap(&wic_bitmap, Some(&props)).ok()
        }
    }

    // ------------------------------------------------------------------
    // Primitiven
    // ------------------------------------------------------------------

    fn brush(&self, hex: u32, alpha: f32) -> Result<ID2D1SolidColorBrush> {
        let c = D2D1_COLOR_F {
            r: ((hex >> 16) & 0xff) as f32 / 255.0,
            g: ((hex >> 8) & 0xff) as f32 / 255.0,
            b: (hex & 0xff) as f32 / 255.0,
            a: alpha.clamp(0.0, 1.0),
        };
        unsafe { Ok(self.rt().CreateSolidColorBrush(&c, None)?) }
    }

    fn fill_rect(&self, r: Rect, hex: u32, alpha: f32) -> Result<()> {
        let b = self.brush(hex, alpha)?;
        let d = d2d_rect(r);
        unsafe { self.rt().FillRectangle(&d, &b) };
        Ok(())
    }

    fn fill_round(&self, r: Rect, radius: f32, hex: u32, alpha: f32) -> Result<()> {
        let b = self.brush(hex, alpha)?;
        let rr = round_rect(r, radius);
        unsafe { self.rt().FillRoundedRectangle(&rr, &b) };
        Ok(())
    }

    fn stroke_round(&self, r: Rect, radius: f32, hex: u32, alpha: f32, width: f32) -> Result<()> {
        let b = self.brush(hex, alpha)?;
        let rr = round_rect(r, radius);
        unsafe { self.rt().DrawRoundedRectangle(&rr, &b, width.max(1.0), None) };
        Ok(())
    }

    fn fill_circle(&self, cx: f32, cy: f32, radius: f32, hex: u32, alpha: f32) -> Result<()> {
        let b = self.brush(hex, alpha)?;
        let e = D2D1_ELLIPSE {
            point: D2D_POINT_2F { x: cx, y: cy },
            radiusX: radius,
            radiusY: radius,
        };
        unsafe { self.rt().FillEllipse(&e, &b) };
        Ok(())
    }

    fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, hex: u32, alpha: f32, width: f32) -> Result<()> {
        let b = self.brush(hex, alpha)?;
        unsafe {
            self.rt().DrawLine(
                D2D_POINT_2F { x: x0, y: y0 },
                D2D_POINT_2F { x: x1, y: y1 },
                &b,
                width.max(1.0),
                None,
            )
        };
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn text(
        &self,
        s: &str,
        r: Rect,
        size_logical: f32,
        weight: DWRITE_FONT_WEIGHT,
        hex: u32,
        alpha: f32,
        align: DWRITE_TEXT_ALIGNMENT,
        wrap: bool,
        ellipsis: bool,
        scale: f32,
    ) -> Result<()> {
        if s.is_empty() || r.w <= 1.0 || r.h <= 1.0 {
            return Ok(());
        }
        let fmt = unsafe {
            self.dwrite.CreateTextFormat(
                w!("Segoe UI"),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size_logical * scale,
                w!("de-DE"),
            )?
        };
        unsafe {
            fmt.SetTextAlignment(align)?;
            fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            fmt.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            })?;
            if ellipsis && !wrap {
                let sign = self.dwrite.CreateEllipsisTrimmingSign(&fmt)?;
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                fmt.SetTrimming(&trimming, &sign)?;
            }
        }
        let wide: Vec<u16> = s.encode_utf16().collect();
        let brush = self.brush(hex, alpha)?;
        let rect = d2d_rect(r);
        let options = if wrap {
            D2D1_DRAW_TEXT_OPTIONS_NONE
        } else {
            D2D1_DRAW_TEXT_OPTIONS_CLIP
        };
        unsafe {
            self.rt().DrawText(
                &wide,
                &fmt,
                &rect,
                &brush,
                options,
                DWRITE_MEASURING_MODE_NATURAL,
            )
        };
        Ok(())
    }

    // ------------------------------------------------------------------
    // Gesamte Zeichnung
    // ------------------------------------------------------------------

    fn draw_body(&self, app: &App, l: &Layout) -> Result<()> {
        let t = &app.theme;
        let s = l.scale;
        let bg = D2D1_COLOR_F {
            r: ((t.bg >> 16) & 0xff) as f32 / 255.0,
            g: ((t.bg >> 8) & 0xff) as f32 / 255.0,
            b: (t.bg & 0xff) as f32 / 255.0,
            a: 1.0,
        };
        unsafe {
            self.rt().Clear(Some(&bg));
        }
        match app.view {
            View::Main => {
                self.draw_main(app, l, t, s)?;
                if let Some(menu) = &l.menu {
                    if app.settings_open {
                        self.draw_menu(menu, t, s, app)?;
                    }
                }
            }
            View::Advanced => self.draw_advanced(app, l, t, s)?,
            View::Player => {
                self.draw_player(app, l, t, s)?;
                return Ok(());
            }
        }
        self.draw_footer(app, l, t, s)?;
        if let Some(popup) = &app.popup {
            self.draw_popup(popup, t, s, app)?;
        }
        Ok(())
    }

    fn draw_footer(&self, app: &App, l: &Layout, t: &Theme, s: f32) -> Result<()> {
        let m = app.mouse;
        let ver_hover = l.version.contains(m.0, m.1);
        self.text(
            "v0.1",
            l.version,
            11.0,
            DWRITE_FONT_WEIGHT_NORMAL,
            if ver_hover { t.secondary } else { t.dimmed },
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;
        let quit_hover = l.quit.contains(m.0, m.1);
        self.text(
            "Beenden",
            l.quit,
            11.5,
            DWRITE_FONT_WEIGHT_NORMAL,
            if quit_hover { t.text } else { t.dimmed },
            1.0,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            false,
            false,
            s,
        )?;
        Ok(())
    }

    fn draw_main(&self, app: &App, l: &Layout, t: &Theme, s: f32) -> Result<()> {
        let m = &l.main;
        let mouse = app.mouse;
        let st = &app.last_status;
        let px = move |v: f32| v * s;

        // Header
        self.text(
            "saintclip",
            m.logo,
            19.0,
            DWRITE_FONT_WEIGHT_BOLD,
            t.text,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;
        let (status_label, status_color, status_alpha) = if st.long_recording {
            ("●  Lange Aufnahme".to_string(), t.text, 1.0)
        } else if st.state == "Laeuft" {
            ("●  Läuft".to_string(), t.text, 1.0)
        } else if st.state.starts_with("Startet") {
            ("○  Startet …".to_string(), t.secondary, 1.0)
        } else if st.state == "Pausiert" {
            ("○  Pausiert".to_string(), t.secondary, 1.0)
        } else {
            ("○  Aufnahme aus".to_string(), t.secondary, 1.0)
        };
        self.text(
            &status_label,
            m.status,
            12.5,
            DWRITE_FONT_WEIGHT_MEDIUM,
            status_color,
            status_alpha,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            false,
            false,
            s,
        )?;

        // Settings-Menue: drei Punkte rechts oben.
        let gear_hover = m.gear.contains(mouse.0, mouse.1) || app.settings_open;
        if gear_hover {
            self.fill_round(m.gear, 7.0 * s, t.text, 0.08)?;
        }
        let gx = m.gear.x + m.gear.w * 0.5;
        let gy = m.gear.y + m.gear.h * 0.5;
        for dx in [-7.0f32, 0.0, 7.0] {
            self.fill_circle(
                gx + dx * s,
                gy,
                2.0 * s,
                if gear_hover { t.text } else { t.secondary },
                1.0,
            )?;
        }

        let enc_kind = if st.encoder.contains("(Hardware)") {
            "Hardware"
        } else if st.encoder.contains("(Software)") {
            "Software"
        } else {
            "…"
        };
        let res_label = if app.config.resolution == "source" {
            "Quelle"
        } else {
            app.config.resolution.as_str()
        };
        let sub = format!("{}  ·  {} fps  ·  {}", res_label, app.config.fps, enc_kind);
        self.text(
            &sub,
            m.subline,
            12.0,
            DWRITE_FONT_WEIGHT_NORMAL,
            t.secondary,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;

        // Grosser Clip-Button
        let clip_hover = m.clip_button.contains(mouse.0, mouse.1) && app.popup.is_none();
        let clip_bg = if clip_hover { t.accent_hover } else { t.text };
        self.fill_round(m.clip_button, 10.0 * s, clip_bg, 1.0)?;
        self.text(
            "Clip speichern",
            m.clip_button,
            16.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            t.bg,
            1.0,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            false,
            false,
            s,
        )?;
        let hint_rect = Rect::new(
            m.clip_button.right() - px(170.0),
            m.clip_button.y,
            px(152.0),
            m.clip_button.h,
        );
        self.text(
            &app.config.hotkey,
            hint_rect,
            12.5,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.bg,
            0.68,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            false,
            false,
            s,
        )?;

        // Meldung / Fehler
        let msg = if let Some(target) = app.hotkey_target {
            format!("{}: Taste drücken … (Esc bricht ab)", target.label())
        } else if let Some(n) = &app.notice {
            n.clone()
        } else if let Some(e) = &st.error {
            e.clone()
        } else {
            st.message.clone()
        };
        let msg_color = if app.notice.is_none() && st.error.is_some() {
            t.text
        } else {
            t.secondary
        };
        self.text(
            &msg,
            m.message,
            12.0,
            DWRITE_FONT_WEIGHT_NORMAL,
            msg_color,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            true,
            s,
        )?;

        // Cliplaenge
        self.text(
            "Cliplänge",
            m.clip_label,
            13.5,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.text,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;
        self.text(
            &format!("{} s", app.config.clip_seconds),
            m.clip_value,
            13.5,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.text,
            1.0,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            false,
            false,
            s,
        )?;
        self.draw_slider(m.clip_slider, clip_frac(app.config.clip_seconds), true, t, s)?;

        // Speicherort
        self.text(
            "Speicherort",
            m.save_label,
            13.5,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.text,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;
        self.draw_text_button("Ändern", m.change_dir, 12.0, true, mouse, t, s, DWRITE_TEXT_ALIGNMENT_TRAILING)?;
        self.draw_text_button(
            "Ordner öffnen",
            m.open_folder,
            12.0,
            true,
            mouse,
            t,
            s,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
        )?;
        let dir = app.config.resolved_save_dir().to_string_lossy().into_owned();
        self.text(
            &dir,
            m.path,
            12.0,
            DWRITE_FONT_WEIGHT_NORMAL,
            t.secondary,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            true,
            s,
        )?;

        // Systemton
        self.text(
            "Systemton",
            m.sys_label,
            13.5,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.text,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;
        self.text(
            &format!("{} %", (app.config.system_volume * 100.0).round() as u32),
            m.sys_value,
            13.5,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.text,
            1.0,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            false,
            false,
            s,
        )?;
        self.draw_slider(m.sys_slider, app.config.system_volume / 2.0, true, t, s)?;

        // Mikrofon
        self.text(
            "Mikrofon",
            m.mic_label,
            13.5,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.text,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;
        self.draw_dropdown_button(
            &app.microphone_label(),
            m.mic_dropdown,
            app.popup.is_none() && m.mic_dropdown.contains(mouse.0, mouse.1),
            t,
            s,
            mouse,
        )?;
        let mic_on = !app.microphone_is_off();
        self.text(
            "Mikrofonlautstärke",
            m.micvol_label,
            13.5,
            DWRITE_FONT_WEIGHT_MEDIUM,
            if mic_on { t.text } else { t.dimmed },
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;
        self.text(
            &format!("{} %", (app.config.microphone_volume * 100.0).round() as u32),
            m.micvol_value,
            13.5,
            DWRITE_FONT_WEIGHT_MEDIUM,
            if mic_on { t.text } else { t.dimmed },
            1.0,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            false,
            false,
            s,
        )?;
        self.draw_slider(
            m.mic_slider,
            app.config.microphone_volume / 2.0,
            mic_on,
            t,
            s,
        )?;

        // PC einrichten
        let auto_hover = m.auto_button.contains(mouse.0, mouse.1) && app.popup.is_none();
        self.stroke_round(m.auto_button, 7.0 * s, if auto_hover { t.text } else { t.line }, 1.0, s)?;
        if auto_hover {
            self.fill_round(m.auto_button, 7.0 * s, t.text, 0.06)?;
        }
        self.text(
            "PC einrichten",
            m.auto_button,
            13.0,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.text,
            1.0,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            false,
            false,
            s,
        )?;
        match &app.auto_summary {
            Some(summary) => {
                self.text(
                    &format!("Eingerichtet: {summary}"),
                    m.auto_summary,
                    12.0,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    t.secondary,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    true,
                    false,
                    s,
                )?;
            }
            None => {
                self.text(
                    "Beste Einstellungen für diesen PC.",
                    m.auto_summary,
                    12.0,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    t.dimmed,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    false,
                    true,
                    s,
                )?;
            }
        }

        // Trennlinie + Galerie
        let divider_y = px(441.0);
        self.fill_rect(
            Rect::new(px(28.0), divider_y, px(504.0), (1.0 * s).max(1.0)),
            t.line,
            1.0,
        )?;
        self.text(
            "Letzte Clips",
            m.gallery_title,
            14.0,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            t.text,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;
        self.text(
            &app.clips.len().to_string(),
            m.gallery_count,
            12.0,
            DWRITE_FONT_WEIGHT_NORMAL,
            t.secondary,
            1.0,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            false,
            false,
            s,
        )?;

        let clip_rect = d2d_rect(m.gallery_area);
        unsafe {
            self.rt()
                .PushAxisAlignedClip(&clip_rect, windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED);
        }
        if app.clips.is_empty() {
            let area = m.gallery_area;
            let line1 = Rect::new(area.x, area.y + area.h * 0.5 - px(26.0), area.w, px(22.0));
            let line2 = Rect::new(area.x, area.y + area.h * 0.5, area.w, px(20.0));
            self.text(
                "Noch keine Clips.",
                line1,
                13.0,
                DWRITE_FONT_WEIGHT_MEDIUM,
                t.secondary,
                1.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
                false,
                s,
            )?;
            self.text(
                &format!(
                    "{} speichert die letzten {} s.",
                    app.config.hotkey, app.config.clip_seconds
                ),
                line2,
                12.0,
                DWRITE_FONT_WEIGHT_NORMAL,
                t.dimmed,
                1.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
                false,
                s,
            )?;
        } else {
            for row in &m.rows {
                if row.rect.bottom() < m.gallery_area.y || row.rect.y > m.gallery_area.bottom() {
                    continue;
                }
                self.draw_clip_row(app, row, row.index, t, s)?;
            }
        }
        unsafe {
            self.rt().PopAxisAlignedClip();
        }
        if let Some((track, thumb)) = m.scrollbar {
            self.fill_round(track, track.w * 0.5, t.line, 1.0)?;
            self.fill_round(thumb, thumb.w * 0.5, t.text, 0.35)?;
        }
        Ok(())
    }

    fn draw_clip_row(
        &self,
        app: &App,
        row: &ClipRowLayout,
        index: usize,
        t: &Theme,
        s: f32,
    ) -> Result<()> {
        let Some(clip) = app.clips.get(index) else {
            return Ok(());
        };
        let mouse = app.mouse;
        let hovered = row.rect.contains(mouse.0, mouse.1);
        if hovered {
            self.fill_round(row.rect, 8.0 * s, t.text, 0.045)?;
        }

        // Thumbnail (oder Platzhalter)
        if let Some(bmp) = self
            .thumbs
            .get(&clip.path)
            .and_then(|c| c.bitmap.as_ref())
        {
            let dest = d2d_rect(row.thumb);
            let size = unsafe { bmp.GetPixelSize() };
            let (bw, bh) = (size.width.max(1) as f32, size.height.max(1) as f32);
            let b_aspect = bw / bh;
            let d_aspect = row.thumb.w / row.thumb.h;
            let (sw, sh) = if b_aspect > d_aspect {
                (bh * d_aspect, bh)
            } else {
                (bw, bw / d_aspect)
            };
            let src = D2D_RECT_F {
                left: (bw - sw) * 0.5,
                top: (bh - sh) * 0.5,
                right: (bw + sw) * 0.5,
                bottom: (bh + sh) * 0.5,
            };
            unsafe {
                let _ = self.rt().DrawBitmap(
                    bmp,
                    Some(&dest),
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    Some(&src),
                );
            }
            self.stroke_round(row.thumb, 4.0 * s, t.line, 1.0, s)?;
        } else {
            self.fill_round(row.thumb, 4.0 * s, t.line, 1.0)?;
            self.text(
                if clip.kind == MediaKind::Photo { "PNG" } else { "MP4" },
                row.thumb,
                11.0,
                DWRITE_FONT_WEIGHT_MEDIUM,
                t.dimmed,
                1.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
                false,
                s,
            )?;
        }

        let text_x = row.thumb.right() + 12.0 * s;
        let text_w = (row.rect.right() - 8.0 * s - text_x).max(10.0);
        self.text(
            &clip.file_name,
            Rect::new(text_x, row.rect.y + 7.0 * s, text_w, 20.0 * s),
            13.0,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.text,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            true,
            s,
        )?;
        let dur = clip
            .duration_secs
            .map(format_duration)
            .unwrap_or_else(|| "–".to_string());
        let meta = format!("{}  ·  {}", dur, format_date_time(clip.modified));
        self.text(
            &meta,
            Rect::new(text_x, row.rect.y + 27.0 * s, text_w, 17.0 * s),
            11.5,
            DWRITE_FONT_WEIGHT_NORMAL,
            t.secondary,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            true,
            s,
        )?;

        // Favorit-Stern rechts oben in der Zeile.
        let fav = app.favorites.contains(&clip.file_name);
        let star_hover = row.star.contains(mouse.0, mouse.1);
        if star_hover {
            self.fill_round(row.star, 5.0 * s, t.text, 0.08)?;
        }
        self.text(
            if fav { "★" } else { "☆" },
            row.star,
            16.0,
            DWRITE_FONT_WEIGHT_NORMAL,
            if fav {
                t.text
            } else if star_hover {
                t.text
            } else {
                t.secondary
            },
            1.0,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            false,
            false,
            s,
        )?;

        let confirming = app
            .pending_delete
            .as_ref()
            .is_some_and(|(p, _)| p == &clip.path);
        if confirming {
            self.draw_text_button(
                "Wirklich löschen?",
                row.confirm_yes,
                12.0,
                true,
                mouse,
                t,
                s,
                DWRITE_TEXT_ALIGNMENT_LEADING,
            )?;
            self.draw_text_button(
                "Abbrechen",
                row.confirm_no,
                12.0,
                true,
                mouse,
                t,
                s,
                DWRITE_TEXT_ALIGNMENT_LEADING,
            )?;
        } else {
            self.draw_text_button(
                if clip.kind == MediaKind::Photo { "Öffnen" } else { "Play" },
                row.play,
                12.0,
                true,
                mouse,
                t,
                s,
                DWRITE_TEXT_ALIGNMENT_LEADING,
            )?;
            self.draw_text_button(
                "Im Explorer zeigen",
                row.explorer,
                12.0,
                true,
                mouse,
                t,
                s,
                DWRITE_TEXT_ALIGNMENT_LEADING,
            )?;
            self.draw_text_button(
                "Löschen",
                row.delete,
                12.0,
                true,
                mouse,
                t,
                s,
                DWRITE_TEXT_ALIGNMENT_LEADING,
            )?;
        }
        Ok(())
    }

    fn draw_advanced(&self, app: &App, l: &Layout, t: &Theme, s: f32) -> Result<()> {
        let a = &l.adv;
        let mouse = app.mouse;
        let cfg = &app.config;

        // Header
        self.text(
            "Erweitert",
            Rect::new(28.0 * s, 15.0 * s, 300.0 * s, 28.0 * s),
            19.0,
            DWRITE_FONT_WEIGHT_BOLD,
            t.text,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;
        let back_hover = a.back.contains(mouse.0, mouse.1);
        if back_hover {
            self.fill_round(a.back, 6.0 * s, t.text, 0.07)?;
        }
        self.text(
            "Zurück",
            a.back,
            13.0,
            DWRITE_FONT_WEIGHT_MEDIUM,
            if back_hover { t.text } else { t.secondary },
            1.0,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            false,
            false,
            s,
        )?;
        self.text(
            "Alle Änderungen wirken sofort.",
            Rect::new(28.0 * s, 44.0 * s, 504.0 * s, 18.0 * s),
            12.0,
            DWRITE_FONT_WEIGHT_NORMAL,
            t.secondary,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;

        let label_rect = |y: f32| Rect::new(28.0 * s, y * s, 180.0 * s, 28.0 * s);
        let label = |y: f32, text: &str| -> Result<()> {
            self.text(
                text,
                label_rect(y),
                13.5,
                DWRITE_FONT_WEIGHT_MEDIUM,
                t.text,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                false,
                s,
            )
        };

        label(64.0, "Auflösung")?;
        self.draw_segments(&a.resolution, &cfg.resolution, t, mouse, s)?;

        label(102.0, "Bildrate")?;
        let fps_value = cfg.fps.to_string();
        self.draw_segments(&a.fps, &fps_value, t, mouse, s)?;

        // Bitrate
        label(138.0, "Bitrate")?;
        let mode = if cfg.bitrate_mbps.is_some() { "manual" } else { "auto" };
        self.draw_segments(&a.bitrate_mode, mode, t, mouse, s)?;
        let auto_bps = {
            let (mw, mh) = app.selected_monitor_size();
            let target = cfg.target_dimensions(mw, mh);
            let mut tmp = cfg.clone();
            tmp.bitrate_mbps = None;
            tmp.bitrate_bps(target.width, target.height)
        };
        let bitrate_text = match cfg.bitrate_mbps {
            Some(m) => format!("{m} Mbit/s"),
            None => format!("{:.1} Mbit/s", auto_bps as f64 / 1_000_000.0),
        };
        self.text(
            &bitrate_text,
            Rect::new(396.0 * s, 136.0 * s, 136.0 * s, 28.0 * s),
            12.5,
            DWRITE_FONT_WEIGHT_MEDIUM,
            if cfg.bitrate_mbps.is_some() { t.text } else { t.secondary },
            1.0,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            false,
            false,
            s,
        )?;
        match cfg.bitrate_mbps {
            Some(m) => self.draw_slider(a.bitrate_slider, frac_u32(m, 1, 40), true, t, s)?,
            None => {
                let f = ((auto_bps as f64 / 1_000_000.0) - 1.0) / 39.0;
                self.draw_slider(a.bitrate_slider, f as f32, false, t, s)?;
            }
        }

        label(206.0, "Qualität")?;
        self.draw_segments(&a.quality, &cfg.quality, t, mouse, s)?;

        label(242.0, "Encoder")?;
        self.draw_segments(&a.encoder, &cfg.encoder, t, mouse, s)?;

        // Hotkey
        label(278.0, "Hotkey Clip")?;
        let hk_hover = a.hotkey.contains(mouse.0, mouse.1);
        let capturing = app.hotkey_capture();
        let hk_fill = if capturing {
            mix(t.line, t.text, 0.10)
        } else if hk_hover {
            mix(t.line, t.text, 0.12)
        } else {
            t.line
        };
        self.fill_round(a.hotkey, 6.0 * s, hk_fill, 1.0)?;
        self.stroke_round(
            a.hotkey,
            6.0 * s,
            if capturing { t.text } else { t.line },
            1.0,
            s,
        )?;
        let hk_rect = Rect::new(a.hotkey.x + 12.0 * s, a.hotkey.y, a.hotkey.w - 24.0 * s, a.hotkey.h);
        if capturing {
            self.text(
                "Taste drücken … (Esc)",
                hk_rect,
                13.0,
                DWRITE_FONT_WEIGHT_MEDIUM,
                t.text,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                false,
                s,
            )?;
        } else {
            self.text(
                &cfg.hotkey,
                hk_rect,
                13.0,
                DWRITE_FONT_WEIGHT_MEDIUM,
                t.text,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                false,
                s,
            )?;
            self.text(
                "klicken & Taste drücken",
                hk_rect,
                11.5,
                DWRITE_FONT_WEIGHT_NORMAL,
                t.dimmed,
                1.0,
                DWRITE_TEXT_ALIGNMENT_TRAILING,
                false,
                false,
                s,
            )?;
        }

        // Monitor
        label(318.0, "Monitor")?;
        self.draw_dropdown_button(
            &app.selected_monitor_label(),
            a.monitor,
            app.popup.is_none() && a.monitor.contains(mouse.0, mouse.1),
            t,
            s,
            mouse,
        )?;

        // Audio-Bitrate
        self.text(
            "Audio-Bitrate",
            Rect::new(28.0 * s, 348.0 * s, 300.0 * s, 18.0 * s),
            13.5,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.text,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;
        self.text(
            &format!("{} kbit/s", cfg.audio_bitrate_kbps),
            Rect::new(432.0 * s, 348.0 * s, 100.0 * s, 18.0 * s),
            13.5,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.text,
            1.0,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            false,
            false,
            s,
        )?;
        self.draw_slider(
            a.audio_slider,
            frac_u32(
                cfg.audio_bitrate_kbps,
                MIN_AUDIO_BITRATE_KBPS,
                MAX_AUDIO_BITRATE_KBPS,
            ),
            true,
            t,
            s,
        )?;

        // Puffergroesse
        self.text(
            "Puffergröße (RAM)",
            Rect::new(28.0 * s, 402.0 * s, 300.0 * s, 18.0 * s),
            13.5,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.text,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;
        self.text(
            &format!("{} MB", cfg.buffer_mb),
            Rect::new(432.0 * s, 402.0 * s, 100.0 * s, 18.0 * s),
            13.5,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.text,
            1.0,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            false,
            false,
            s,
        )?;
        self.draw_slider(
            a.buffer_slider,
            frac_u32(cfg.buffer_mb, MIN_BUFFER_MB, MAX_BUFFER_MB),
            true,
            t,
            s,
        )?;

        label(462.0, "Hinweis beim Speichern")?;
        self.draw_segments(
            &a.toast_mode,
            if cfg.toast { "on" } else { "off" },
            t,
            mouse,
            s,
        )?;

        label(498.0, "Mauszeiger aufnehmen")?;
        self.draw_segments(
            &a.cursor_mode,
            if cfg.capture_cursor { "on" } else { "off" },
            t,
            mouse,
            s,
        )?;

        label(534.0, "Start with Windows")?;
        self.draw_segments(
            &a.autostart_mode,
            if app.autostart { "on" } else { "off" },
            t,
            mouse,
            s,
        )?;

        // Meldung / Hinweis
        let (msg, color) = if app.hotkey_capture() {
            (
                "Drücke jetzt die gewünschte Taste (F1–F12 oder mit Ctrl/Alt/Shift).".to_string(),
                t.secondary,
            )
        } else if let Some(n) = &app.notice {
            (n.clone(), t.text)
        } else if let Some(e) = &app.last_status.error {
            (e.clone(), t.text)
        } else {
            ("Änderungen werden gespeichert und sofort übernommen.".to_string(), t.dimmed)
        };
        self.text(
            &msg,
            a.message,
            12.0,
            DWRITE_FONT_WEIGHT_NORMAL,
            color,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            true,
            false,
            s,
        )?;
        Ok(())
    }

    fn draw_segments(
        &self,
        segs: &[Segment],
        active: &str,
        t: &Theme,
        mouse: (f32, f32),
        s: f32,
    ) -> Result<()> {
        for seg in segs {
            let is_active = seg.value == active;
            let hovered = seg.rect.contains(mouse.0, mouse.1);
            if is_active {
                self.fill_round(seg.rect, 6.0 * s, t.text, 1.0)?;
                self.text(
                    seg.label,
                    Rect::new(seg.rect.x + 4.0 * s, seg.rect.y, seg.rect.w - 8.0 * s, seg.rect.h),
                    12.5,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    t.bg,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                    false,
                    false,
                    s,
                )?;
            } else {
                let bg = if hovered { mix(t.line, t.text, 0.14) } else { t.line };
                self.fill_round(seg.rect, 6.0 * s, bg, 1.0)?;
                self.text(
                    seg.label,
                    Rect::new(seg.rect.x + 4.0 * s, seg.rect.y, seg.rect.w - 8.0 * s, seg.rect.h),
                    12.5,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    if hovered { t.text } else { t.secondary },
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                    false,
                    false,
                    s,
                )?;
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text_button(
        &self,
        label: &str,
        r: Rect,
        size_logical: f32,
        enabled: bool,
        mouse: (f32, f32),
        t: &Theme,
        s: f32,
        align: DWRITE_TEXT_ALIGNMENT,
    ) -> Result<()> {
        let hovered = enabled && r.contains(mouse.0, mouse.1);
        if hovered {
            self.fill_round(r, 5.0 * s, t.text, 0.08)?;
        }
        let color = if !enabled {
            t.dimmed
        } else if hovered {
            t.text
        } else {
            t.secondary
        };
        self.text(
            label,
            r,
            size_logical,
            DWRITE_FONT_WEIGHT_MEDIUM,
            color,
            1.0,
            align,
            false,
            false,
            s,
        )
    }

    fn draw_dropdown_button(
        &self,
        label: &str,
        r: Rect,
        hovered: bool,
        t: &Theme,
        s: f32,
        _mouse: (f32, f32),
    ) -> Result<()> {
        let bg = if hovered { mix(t.line, t.text, 0.10) } else { t.line };
        self.fill_round(r, 6.0 * s, bg, 1.0)?;
        let pad_l = 11.0 * s;
        let pad_r = 28.0 * s;
        let text_rect = Rect::new(r.x + pad_l, r.y, (r.w - pad_l - pad_r).max(10.0), r.h);
        self.text(
            label,
            text_rect,
            12.5,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.text,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            true,
            s,
        )?;
        let cx = r.right() - 15.0 * s;
        let cy = r.y + r.h * 0.5;
        let dx = 4.5 * s;
        let dy = 2.5 * s;
        self.line(cx - dx, cy - dy, cx, cy + dy, t.secondary, 1.0, 1.4 * s)?;
        self.line(cx, cy + dy, cx + dx, cy - dy, t.secondary, 1.0, 1.4 * s)?;
        Ok(())
    }

    fn draw_slider(&self, r: Rect, frac: f32, enabled: bool, t: &Theme, s: f32) -> Result<()> {
        let cy = r.y + r.h * 0.5;
        let inset = 8.0 * s;
        let x0 = r.x + inset;
        let x1 = r.right() - inset;
        let th = 4.0 * s;
        let track_color = if enabled {
            t.line
        } else {
            mix(t.line, t.bg, 0.45)
        };
        self.fill_round(
            Rect::new(x0, cy - th * 0.5, (x1 - x0).max(1.0), th),
            th * 0.5,
            track_color,
            1.0,
        )?;
        let kx = slider_knob_x(r, s, frac);
        if enabled {
            self.fill_round(
                Rect::new(x0, cy - th * 0.5, (kx - x0).max(0.0), th),
                th * 0.5,
                t.text,
                1.0,
            )?;
        }
        let kr = 6.0 * s;
        self.fill_circle(kx, cy, kr + 2.5 * s, t.bg, 1.0)?;
        self.fill_circle(
            kx,
            cy,
            kr,
            if enabled { t.text } else { t.dimmed },
            1.0,
        )?;
        Ok(())
    }

    fn draw_menu(&self, menu: &MenuLayout, t: &Theme, s: f32, app: &App) -> Result<()> {
        self.fill_round(menu.panel, 10.0 * s, t.line, 1.0)?;
        self.stroke_round(menu.panel, 10.0 * s, t.text, 0.10, s)?;
        let mouse = app.mouse;
        for item in &menu.items {
            let hovered = item.rect.contains(mouse.0, mouse.1);
            if hovered {
                self.fill_round(item.rect, 6.0 * s, t.text, 0.10)?;
            }
            let val_w = if item.value.is_empty() { 0.0 } else { 112.0 * s };
            self.text(
                item.label,
                Rect::new(item.rect.x + 12.0 * s, item.rect.y, item.rect.w - 24.0 * s - val_w, item.rect.h),
                13.0,
                DWRITE_FONT_WEIGHT_MEDIUM,
                if hovered { t.text } else { t.secondary },
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                false,
                s,
            )?;
            if !item.value.is_empty() {
                self.text(
                    &item.value,
                    Rect::new(item.rect.x + item.rect.w - 12.0 * s - val_w, item.rect.y, val_w, item.rect.h),
                    12.0,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    t.secondary,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_TRAILING,
                    false,
                    true,
                    s,
                )?;
            }
        }
        self.line(
            menu.panel.x + 10.0 * s,
            menu.separator_y,
            menu.panel.right() - 10.0 * s,
            menu.separator_y,
            t.text,
            0.14,
            s,
        )?;
        Ok(())
    }

    fn draw_player(&self, app: &App, l: &Layout, t: &Theme, s: f32) -> Result<()> {
        let p = &l.player;
        let mouse = app.mouse;
        let snap = match &app.player {
            Some(player) => player.snapshot(),
            None => crate::player::PlayerSnapshot {
                duration_secs: 0.0,
                position_secs: 0.0,
                playing: false,
                muted: app.player_muted,
                has_audio: false,
                hw_decode: false,
                finished: false,
                error: Some("Kein Clip geöffnet".to_string()),
            },
        };

        // Kopf: Zurueck-Pfeil + Dateiname
        let back_hover = p.back.contains(mouse.0, mouse.1);
        if back_hover {
            self.fill_round(p.back, 6.0 * s, t.text, 0.07)?;
        }
        self.text(
            "‹  Zurück",
            p.back,
            13.0,
            DWRITE_FONT_WEIGHT_MEDIUM,
            if back_hover { t.text } else { t.secondary },
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;
        let title = app
            .clips
            .iter()
            .find(|c| Some(&c.path) == app.current_player_path().as_ref())
            .map(|c| c.file_name.clone())
            .unwrap_or_else(|| "Clip".to_string());
        self.text(
            &title,
            p.title,
            12.5,
            DWRITE_FONT_WEIGHT_NORMAL,
            t.secondary,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            true,
            s,
        )?;

        // Video gross, schwarzer Hintergrund, Seitenverhaeltnis erhalten
        self.fill_round(p.video, 8.0 * s, 0x000000, 1.0)?;
        if let Some((seq, bmp)) = &self.player_bitmap {
            let _ = seq;
            let size = unsafe { bmp.GetPixelSize() };
            let (bw, bh) = (size.width.max(1) as f32, size.height.max(1) as f32);
            let v = p.video;
            let scale = (v.w / bw).min(v.h / bh);
            let dw = bw * scale;
            let dh = bh * scale;
            let dest = Rect::new(v.x + (v.w - dw) * 0.5, v.y + (v.h - dh) * 0.5, dw, dh);
            let d = d2d_rect(dest);
            unsafe {
                self.rt().DrawBitmap(
                    bmp,
                    Some(&d),
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
        } else {
            let msg = match &snap.error {
                Some(e) => format!("Kein Bild: {e}"),
                None => "Lädt …".to_string(),
            };
            self.text(
                &msg,
                p.video,
                13.0,
                DWRITE_FONT_WEIGHT_NORMAL,
                t.secondary,
                1.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
                true,
                s,
            )?;
        }

        // Steuerleiste: Play/Pause, Zeitleiste, Zeit, Ton an/aus
        let play_hover = p.play.contains(mouse.0, mouse.1);
        if play_hover {
            self.fill_round(p.play, 8.0 * s, t.text, 0.10)?;
        }
        self.stroke_round(p.play, 8.0 * s, if play_hover { t.text } else { t.line }, 1.0, s)?;
        let play_label = if snap.playing {
            "Pause"
        } else if snap.finished {
            "Nochmal"
        } else {
            "Play"
        };
        self.text(
            play_label,
            p.play,
            11.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            t.text,
            1.0,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            false,
            false,
            s,
        )?;

        let frac = if snap.duration_secs > 0.0 {
            (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let tl = p.timeline;
        let cy = tl.y + tl.h * 0.5;
        let x0 = tl.x + 4.0 * s;
        let x1 = tl.right() - 4.0 * s;
        let th = 4.0 * s;
        self.fill_round(Rect::new(x0, cy - th * 0.5, (x1 - x0).max(1.0), th), th * 0.5, t.line, 1.0)?;
        let kx = x0 + frac * (x1 - x0).max(1.0);
        self.fill_round(Rect::new(x0, cy - th * 0.5, (kx - x0).max(0.0), th), th * 0.5, t.text, 1.0)?;
        self.fill_circle(kx, cy, 5.5 * s, t.text, 1.0)?;

        let time_text = format!(
            "{} / {}",
            format_duration(snap.position_secs),
            format_duration(snap.duration_secs)
        );
        self.text(
            &time_text,
            p.time,
            11.5,
            DWRITE_FONT_WEIGHT_NORMAL,
            t.secondary,
            1.0,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            false,
            false,
            s,
        )?;

        let mute_hover = p.mute.contains(mouse.0, mouse.1);
        if mute_hover {
            self.fill_round(p.mute, 8.0 * s, t.text, 0.10)?;
        }
        self.stroke_round(p.mute, 8.0 * s, if mute_hover { t.text } else { t.line }, 1.0, s)?;
        let mute_label = if !snap.has_audio {
            "Kein Ton"
        } else if snap.muted {
            "Ton aus"
        } else {
            "Ton an"
        };
        self.text(
            mute_label,
            p.mute,
            11.5,
            DWRITE_FONT_WEIGHT_MEDIUM,
            if snap.has_audio { t.text } else { t.dimmed },
            1.0,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            false,
            false,
            s,
        )?;
        Ok(())
    }

    fn draw_popup(&self, popup: &super::Popup, t: &Theme, s: f32, app: &App) -> Result<()> {
        self.fill_round(popup.panel, 8.0 * s, t.line, 1.0)?;
        let mouse = app.mouse;
        for item in &popup.items {
            let hovered = item.rect.contains(mouse.0, mouse.1);
            if hovered {
                self.fill_round(item.rect, 5.0 * s, t.text, 0.08)?;
            }
            self.text(
                &item.label,
                Rect::new(item.rect.x + 11.0 * s, item.rect.y, item.rect.w - 22.0 * s, item.rect.h),
                12.5,
                if item.selected {
                    DWRITE_FONT_WEIGHT_SEMI_BOLD
                } else {
                    DWRITE_FONT_WEIGHT_NORMAL
                },
                if item.selected { t.text } else { t.secondary },
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                true,
                s,
            )?;
        }
        Ok(())
    }
}

// ----------------------------------------------------------------------
// kleine Helfer
// ----------------------------------------------------------------------

fn d2d_rect(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.x,
        top: r.y,
        right: r.right(),
        bottom: r.bottom(),
    }
}

fn round_rect(r: Rect, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: d2d_rect(r),
        radiusX: radius,
        radiusY: radius,
    }
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |shift: u32| -> u32 {
        let av = ((a >> shift) & 0xff) as f32;
        let bv = ((b >> shift) & 0xff) as f32;
        ((av + (bv - av) * t).round() as u32).min(255)
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

fn entry_stamp(e: &crate::gallery::ClipEntry) -> u64 {
    let secs = crate::util::unix_secs(e.modified) as u64;
    secs.rotate_left(20) ^ e.size_bytes.rotate_left(7) ^ 0x9e37
}

// Wird nur fuer Fehler-Logging in paint() genutzt; haelt draw.rs unabhaengig
// von einem Logger-Import.
mod log {
    pub fn draw_error(e: &anyhow::Error) {
        crate::log::warn(&format!("Zeichnen fehlgeschlagen: {e:#}"));
    }
}
