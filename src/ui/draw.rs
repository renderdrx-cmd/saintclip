//! Direct2D/DirectWrite drawing of all views (monochrome, theme colors).

use super::layout::{
    compute, filter_label, segs_geometry, slider_knob_x, volume_knob_y, volume_track_bounds, Card,
    Layout, PlayerLayout, Rect, SettingsLayout, Widget, WKind, SPACE_1, SPACE_2,
};
use super::{App, Filter, Tab, View};
use crate::editor;
use crate::gallery::{format_date_time, format_duration, MediaKind};
use crate::theme::Theme;
use crate::thumbs;
use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{HWND, RECT, SIZE, D2DERR_RECREATE_TARGET};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1Layer,
    ID2D1RenderTarget, ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_LAYER_OPTIONS_NONE,
    D2D1_LAYER_PARAMETERS, D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{DeleteObject, HBITMAP};
use windows::Win32::Graphics::Imaging::{
    IWICImagingFactory, CLSID_WICImagingFactory, WICBitmapUseAlpha,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF, SIIGBF_BIGGERSIZEOK,
    SIIGBF_THUMBNAILONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, SetTimer};

/// Short fade for menus, popups and dialogs (ms).
const ANIM_TIMER_ID: usize = 3;
const ANIM_FADE_MS: f32 = 160.0;

/// Typography scale (logical px). One family (Segoe UI), three main sizes;
/// weight and colour carry the hierarchy.
const FONT_PAGE_TITLE: f32 = 20.0;
const FONT_DISPLAY: f32 = 15.0;
const FONT_SECTION: f32 = 14.0;
const FONT_ROW: f32 = 13.0;
const FONT_BODY: f32 = 12.5;
const FONT_HELP: f32 = 12.0;
const FONT_CAPTION: f32 = 11.0;
const FONT_ICON: f32 = 10.0;

/// Shared corner radii: controls 4, cards 6, surfaces 10.
const RADIUS_SM: f32 = 4.0;
const RADIUS_MD: f32 = 6.0;
const RADIUS_LG: f32 = 10.0;

/// Upper bound for cached card bitmaps. Only visible cards are kept, so this
/// is a hard ceiling for very large windows; least recently used entries go
/// first.
const MAX_THUMB_BITMAPS: usize = 64;

struct ThumbCache {
    stamp: u64,
    bitmap: Option<ID2D1Bitmap>,
    attempts: u8,
    /// Pixel bytes of the D2D bitmap (diagnostics and LRU budget).
    bytes: usize,
    /// Last paint pass in which the card was visible (LRU order).
    used: u64,
}

pub struct Renderer {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    wic: Option<IWICImagingFactory>,
    hwnd_target: Option<ID2D1HwndRenderTarget>,
    target: Option<ID2D1RenderTarget>,
    /// Loaded thumbnails; key is the thumbnail source file (cache JPEG or PNG).
    thumbs: HashMap<PathBuf, ThumbCache>,
    thumb_clock: u64,
    /// Pixel bytes of the current player/photo bitmap (diagnostics).
    player_bytes: usize,
    photo_bytes: usize,
    /// Last rendered player frame (only one).
    player_bitmap: Option<(u64, ID2D1Bitmap)>,
    /// Decoded photo of the big in-app view (copied into D2D, no file handle).
    photo_bitmap: Option<(u64, ID2D1Bitmap)>,
    /// Start time of the current overlay fade and whether an overlay was open.
    overlay_t0: Option<std::time::Instant>,
    overlay_was_open: bool,
}

impl Renderer {
    pub fn new() -> Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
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
                thumb_clock: 0,
                player_bytes: 0,
                photo_bytes: 0,
                player_bitmap: None,
                photo_bitmap: None,
                overlay_t0: None,
                overlay_was_open: false,
            })
        }
    }

    fn rt(&self) -> &ID2D1RenderTarget {
        self.target.as_ref().expect("render target missing")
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
        self.photo_bitmap = None;
        self.player_bytes = 0;
        self.photo_bytes = 0;
    }

    /// Memory use of the UI bitmaps: (thumb count, thumb bytes, photo bytes,
    /// player frame bytes) for the diagnostics log line.
    pub fn memory_report(&self) -> (usize, usize, usize, usize) {
        let thumb_bytes: usize = self.thumbs.values().map(|t| t.bytes).sum();
        (
            self.thumbs.len(),
            thumb_bytes,
            self.photo_bytes,
            self.player_bytes,
        )
    }

    /// Copies the decoded photo pixels into a D2D bitmap once per photo.
    fn prepare_photo_bitmap(&mut self, app: &App) {
        let Some(photo) = &app.photo else {
            self.photo_bitmap = None;
            self.photo_bytes = 0;
            return;
        };
        if let Some((seq, _)) = &self.photo_bitmap {
            if *seq == photo.seq {
                return;
            }
        }
        let w = photo.width;
        let h = photo.height;
        if w < 2 || h < 2 || photo.bgra.len() < (w as usize * h as usize * 4) {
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
            self.rt()
                .CreateBitmap(size, Some(photo.bgra.as_ptr() as *const c_void), w * 4, &props)
        };
        match created {
            Ok(bmp) => {
                self.photo_bitmap = Some((photo.seq, bmp));
                self.photo_bytes = (w as usize).saturating_mul(h as usize).saturating_mul(4);
            }
            Err(_) => {
                self.photo_bitmap = None;
                self.photo_bytes = 0;
            }
        }
    }

    /// Copies a new video frame into a D2D bitmap once per new frame.
    fn prepare_player_bitmap(&mut self, app: &App) {
        let Some(frame) = &app.player_frame else {
            self.player_bitmap = None;
            self.player_bytes = 0;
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
            self.player_bytes = (w as usize).saturating_mul(h as usize).saturating_mul(4);
        } else {
            self.player_bytes = 0;
        }
    }

    pub fn anim_active(&self) -> bool {
        self.overlay_t0.is_some() && self.overlay_alpha() < 1.0
    }

    fn overlay_alpha(&self) -> f32 {
        match self.overlay_t0 {
            Some(t0) => {
                let e = (t0.elapsed().as_secs_f32() * 1000.0 / ANIM_FADE_MS).clamp(0.0, 1.0);
                1.0 - (1.0 - e) * (1.0 - e)
            }
            None => 1.0,
        }
    }

    fn overlay_open(app: &App) -> bool {
        app.popup.is_some()
            || app.ctx_menu.is_some()
            || app.rename.is_some()
            || app.tag_edit.is_some()
            || app.album_modal.is_some()
            || app.confirm_remove.is_some()
            || app.confirm_delete.is_some()
            || app.album_pick.is_some()
    }

    fn push_overlay_layer(&self, app: &App) -> bool {
        let alpha = self.overlay_alpha();
        if alpha >= 0.999 {
            return false;
        }
        let params = D2D1_LAYER_PARAMETERS {
            contentBounds: d2d_rect(Rect::new(0.0, 0.0, app.client_w, app.client_h)),
            geometricMask: std::mem::ManuallyDrop::new(None),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: Matrix3x2 {
                M11: 1.0,
                M12: 0.0,
                M21: 0.0,
                M22: 1.0,
                M31: 0.0,
                M32: 0.0,
            },
            opacity: alpha,
            opacityBrush: std::mem::ManuallyDrop::new(None),
            layerOptions: D2D1_LAYER_OPTIONS_NONE,
        };
        unsafe {
            self.rt().PushLayer(&params, None::<&ID2D1Layer>);
        }
        true
    }

    fn pop_overlay_layer(&self, pushed: bool) {
        if pushed {
            unsafe {
                self.rt().PopLayer();
            }
        }
    }

    pub fn paint(&mut self, hwnd: HWND, app: &App) -> Result<()> {
        self.ensure_target(hwnd)?;
        let l = compute(app);
        let open = Self::overlay_open(app);
        if open && !self.overlay_was_open {
            self.overlay_t0 = Some(std::time::Instant::now());
            unsafe {
                let _ = SetTimer(hwnd, ANIM_TIMER_ID, 15, None);
            }
        } else if !open {
            self.overlay_t0 = None;
        }
        self.overlay_was_open = open;
        if app.view == View::Player && app.photo.is_some() {
            if self.player_bitmap.is_some() {
                self.player_bitmap = None;
            }
            self.player_bytes = 0;
            self.prepare_photo_bitmap(app);
        } else if app.view == View::Player {
            if self.photo_bitmap.is_some() {
                self.photo_bitmap = None;
            }
            self.photo_bytes = 0;
            self.prepare_player_bitmap(app);
        } else {
            if self.player_bitmap.is_some() {
                self.player_bitmap = None;
            }
            if self.photo_bitmap.is_some() {
                self.photo_bitmap = None;
            }
            self.player_bytes = 0;
            self.photo_bytes = 0;
        }
        if app.view == View::Main {
            self.prepare_thumbs(app, &l);
        } else if !self.thumbs.is_empty() {
            // Thumbnails are only used on the main library page. Free the
            // bitmaps in all other views (player, editor, settings) instead
            // of keeping them in memory.
            self.thumbs.clear();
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

    /// Loads thumbnails only for cards that are visible right now.
    fn prepare_thumbs(&mut self, app: &App, l: &Layout) {
        let m = &l.main;
        self.thumb_clock = self.thumb_clock.wrapping_add(1);
        let clock = self.thumb_clock;
        let mut live: HashSet<PathBuf> = HashSet::new();
        for card in &m.cards {
            let Some(clip) = app.clips.get(card.index) else {
                continue;
            };
            if card.rect.bottom() < m.cards_area.y || card.rect.y > m.cards_area.bottom() {
                continue;
            }
            let is_photo = clip.kind == MediaKind::Photo;
            let source = thumbs::preview_for(&clip.path, is_photo).unwrap_or_else(|| clip.path.clone());
            live.insert(source.clone());
            let stamp = entry_stamp(clip);
            if let Some(t) = self.thumbs.get_mut(&source) {
                if t.stamp == stamp && (t.bitmap.is_some() || t.attempts >= 2) {
                    t.used = clock;
                    continue;
                }
            }
            let attempts = self
                .thumbs
                .get(&source)
                .filter(|t| t.stamp == stamp)
                .map(|t| t.attempts.saturating_add(1))
                .unwrap_or(1);
            let loaded = self.load_thumbnail(&source).or_else(|| {
                if is_photo {
                    None
                } else {
                    // Video without a cached thumbnail (external, trimmed or
                    // older clip): ask the Windows shell while visible.
                    self.load_shell_thumbnail(&clip.path)
                }
            });
            let (bitmap, bytes) = match loaded {
                Some((bmp, bytes)) => (Some(bmp), bytes),
                None => (None, 0),
            };
            self.thumbs.insert(
                source,
                ThumbCache {
                    stamp,
                    bitmap,
                    attempts,
                    bytes,
                    used: clock,
                },
            );
        }
        self.thumbs.retain(|p, _| live.contains(p));
        // Hard LRU ceiling; only relevant for very large windows with many
        // visible cards, but it keeps the cache bounded in every case.
        while self.thumbs.len() > MAX_THUMB_BITMAPS {
            let oldest = self
                .thumbs
                .iter()
                .min_by_key(|(_, t)| t.used)
                .map(|(p, _)| p.clone());
            match oldest {
                Some(p) => {
                    self.thumbs.remove(&p);
                }
                None => break,
            }
        }
    }

    /// Loads one card bitmap, scaled down into the small thumbnail box so a
    /// screenshot or an old large JPEG never keeps full resolution in memory.
    fn load_thumbnail(&self, path: &Path) -> Option<(ID2D1Bitmap, usize)> {
        let rt = self.target.as_ref()?;
        // Read the file once and decode from memory. No file handle stays open
        // after this call, so screenshots and thumbnails can be deleted at any
        // time while the app runs.
        let (w, h, bgra) = crate::screenshot::load_image_bgra(path).ok()?;
        if w < 2 || h < 2 {
            return None;
        }
        let (tw, th, bgra) =
            thumbs::scale_bgra_to_box(w, h, &bgra, thumbs::THUMB_W, thumbs::THUMB_H);
        if tw < 1 || th < 1 {
            return None;
        }
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let bmp = unsafe {
            rt.CreateBitmap(
                D2D_SIZE_U { width: tw, height: th },
                Some(bgra.as_ptr() as *const c_void),
                tw * 4,
                &props,
            )
            .ok()
        }?;
        Some((bmp, tw as usize * th as usize * 4))
    }

    fn load_shell_thumbnail(&self, path: &Path) -> Option<(ID2D1Bitmap, usize)> {
        let wic = self.wic.as_ref()?;
        let rt = self.target.as_ref()?;
        let bmp = unsafe {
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
                    SIZE {
                        cx: thumbs::THUMB_W as i32,
                        cy: thumbs::THUMB_H as i32,
                    },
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
            rt.CreateBitmapFromWicBitmap(&wic_bitmap, Some(&props)).ok()?
        };
        Some((
            bmp,
            thumbs::THUMB_W as usize * thumbs::THUMB_H as usize * 4,
        ))
    }

    // ------------------------------------------------------------------
    // Primitives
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

    /// Raised surface for menus, popups and dialogs: one fill, one hairline.
    fn surface(&self, r: Rect, radius: f32, t: &Theme, s: f32) -> Result<()> {
        let fill = mix(t.bg, t.text, if t.dark { 0.06 } else { 0.03 });
        self.fill_round(r, radius * s, fill, 1.0)?;
        self.stroke_round(r, radius * s, t.text, 0.10, s)
    }

    /// Small key tag (e.g. "F9") next to a quiet action. Returns its width.
    fn keycap(&self, right_x: f32, cy: f32, label: &str, t: &Theme, s: f32) -> Result<f32> {
        if label.is_empty() || label == "Not set" {
            return Ok(0.0);
        }
        let w = (10.0 + label.chars().count() as f32 * 6.0) * s;
        let h = 18.0 * s;
        let r = Rect::new(right_x - w, cy - h * 0.5, w, h);
        self.fill_round(r, 3.0 * s, t.text, 0.08)?;
        self.text(
            label,
            r,
            FONT_CAPTION,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.secondary,
            1.0,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            false,
            true,
            s,
        )?;
        Ok(w)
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
                w!("en-US"),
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
    // Whole frame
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
            View::Main => self.draw_main(app, l, t, s)?,
            View::Settings => self.draw_settings(app, l, t, s)?,
            View::Player => {
                if app.editor.is_some() {
                    self.draw_editor(app, l, t, s)?;
                } else {
                    self.draw_player(app, l, t, s)?;
                }
            }
        }
        let faded = self.push_overlay_layer(app);
        if let Some(popup) = &app.popup {
            self.draw_popup(popup, t, s, app)?;
        }
        // Share menu: same quiet surface and rows as the context menu, shown
        // in the gallery and in the player.
        if let Some(sh) = &l.share {
            self.surface(sh.panel, RADIUS_MD, t, s)?;
            for (label, _, rect) in sh.items.iter() {
                let hover = rect.contains(app.mouse.0, app.mouse.1);
                if hover {
                    self.fill_round(*rect, RADIUS_SM * s, t.text, 0.08)?;
                }
                self.text(
                    label,
                    Rect::new(rect.x + 10.0 * s, rect.y, rect.w - 20.0 * s, rect.h),
                    FONT_ROW,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    if hover { t.text } else { t.secondary },
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    false,
                    false,
                    s,
                )?;
            }
            if let Some((hint, rect)) = sh.warn {
                // Quiet two-line note: Discord rejects files above 20 MB
                // unless the account has Nitro.
                self.text(
                    hint,
                    rect,
                    FONT_CAPTION,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    t.secondary,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    true,
                    false,
                    s,
                )?;
            }
        }
        // Dialogs are window-level overlays: draw them after the active view
        // and after popups, so they are visible in every layout.
        self.draw_modals(app, l, t, s)?;
        self.pop_overlay_layer(faded);
        Ok(())
    }

    // ------------------------------------------------------------------
    // Main window
    // ------------------------------------------------------------------

    fn draw_main(&self, app: &App, l: &Layout, t: &Theme, s: f32) -> Result<()> {
        let m = &l.main;
        let mouse = app.mouse;
        let px = move |v: f32| v * s;

        // Sidebar: same surface as the window, one hairline on the right.
        self.fill_rect(Rect::new(m.sidebar.right() - 1.0, 0.0, 1.0, m.sidebar.h), t.line, 0.8)?;
        let _logo_hover = m.logo.contains(mouse.0, mouse.1);
        self.text(
            "saintclip",
            m.logo,
            FONT_DISPLAY,
            DWRITE_FONT_WEIGHT_BOLD,
            t.text,
            0.95,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;
        // Nav items
        for (rect, label, active, count) in [
            (
                m.nav_library,
                "Library",
                app.tab == Tab::Library && app.active_album.is_none(),
                app.clips.len(),
            ),
            (
                m.nav_favorites,
                "Favorites",
                app.tab == Tab::Favorites && app.active_album.is_none(),
                app.favorites.len(),
            ),
        ] {
            let hover = rect.contains(mouse.0, mouse.1);
            if active {
                self.fill_round(rect, RADIUS_SM * s, t.text, 0.08)?;
            } else if hover {
                self.fill_round(rect, RADIUS_SM * s, t.text, 0.04)?;
            }
            self.text(
                label,
                Rect::new(rect.x + SPACE_2 * s, rect.y, rect.w - px(44.0), rect.h),
                FONT_ROW,
                if active { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_MEDIUM },
                if active { t.text } else { t.secondary },
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                false,
                s,
            )?;
            self.text(
                &count.to_string(),
                Rect::new(rect.right() - px(36.0), rect.y, px(28.0), rect.h),
                FONT_HELP,
                DWRITE_FONT_WEIGHT_NORMAL,
                t.dimmed,
                1.0,
                DWRITE_TEXT_ALIGNMENT_TRAILING,
                false,
                false,
                s,
            )?;
        }

        // Albums: quiet heading, quiet entry, no boxes.
        self.text(
            "ALBUMS",
            m.albums_title,
            FONT_CAPTION,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            t.dimmed,
            0.85,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;
        let new_hover = m.new_album.contains(mouse.0, mouse.1);
        if new_hover {
            self.fill_round(m.new_album, RADIUS_SM * s, t.text, 0.05)?;
        }
        self.text(
            "+ New album",
            Rect::new(m.new_album.x + SPACE_2 * s, m.new_album.y, m.new_album.w - px(16.0), m.new_album.h),
            FONT_BODY,
            DWRITE_FONT_WEIGHT_MEDIUM,
            if new_hover { t.text } else { t.secondary },
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;
        for row in &m.album_rows {
            if row.rect.bottom() < m.albums_area.y || row.rect.y > m.albums_area.bottom() {
                continue;
            }
            let active = app
                .active_album
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(&row.name));
            let hover = row.rect.contains(mouse.0, mouse.1);
            if active {
                self.fill_round(row.rect, RADIUS_SM * s, t.text, 0.08)?;
            } else if hover {
                self.fill_round(row.rect, RADIUS_SM * s, t.text, 0.04)?;
            }
            self.text(
                &row.name,
                Rect::new(row.rect.x + SPACE_2 * s, row.rect.y, row.rect.w - px(44.0), row.rect.h),
                FONT_BODY,
                if active { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_MEDIUM },
                if active { t.text } else { t.secondary },
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                true,
                s,
            )?;
            self.text(
                &row.count.to_string(),
                Rect::new(row.rect.right() - px(40.0), row.rect.y, px(32.0), row.rect.h),
                FONT_CAPTION,
                DWRITE_FONT_WEIGHT_NORMAL,
                t.dimmed,
                1.0,
                DWRITE_TEXT_ALIGNMENT_TRAILING,
                false,
                false,
                s,
            )?;
        }

        // Sidebar bottom: one quiet storage line, hairline, Settings entry.
        let used = app.used_bytes();
        let drive = app.drive_label();
        self.text(
            &format!("Storage: {} · {drive}", crate::storage::format_bytes(used)),
            Rect::new(m.storage.x, m.storage.y, m.storage.w, px(18.0)),
            FONT_CAPTION,
            DWRITE_FONT_WEIGHT_NORMAL,
            t.dimmed,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            true,
            s,
        )?;
        self.fill_round(
            Rect::new(m.storage.x, m.storage.y + px(24.0), m.storage.w, px(2.0)),
            s,
            t.text,
            0.12,
        )?;
        if let Some((_, total)) = app.drive_space() {
            if total > 0 {
                let frac = ((used as f64 / total as f64).clamp(0.0, 1.0)) as f32;
                let w = m.storage.w * frac;
                if w > 1.0 {
                    self.fill_round(
                        Rect::new(m.storage.x, m.storage.y + px(24.0), w, px(2.0)),
                        s,
                        t.text,
                        0.40,
                    )?;
                }
            }
        }
        let ver_hover = m.version.contains(mouse.0, mouse.1);
        self.text(
            &format!("v{}", env!("CARGO_PKG_VERSION")),
            m.version,
            FONT_CAPTION,
            DWRITE_FONT_WEIGHT_NORMAL,
            if ver_hover { t.text } else { t.dimmed },
            1.0,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            false,
            false,
            s,
        )?;
        let gear_hover = m.gear.contains(mouse.0, mouse.1);
        if gear_hover {
            self.fill_round(m.gear, RADIUS_SM * s, t.text, 0.06)?;
        }
        self.draw_icon(
            Icon::Gear,
            Rect::new(m.gear.x + px(6.0), m.gear.y, px(24.0), m.gear.h),
            if gear_hover { t.text } else { t.secondary },
            1.0,
            s,
        )?;
        self.text(
            "Settings",
            Rect::new(m.gear.x + px(30.0), m.gear.y, m.gear.w - px(36.0), m.gear.h),
            FONT_ROW,
            DWRITE_FONT_WEIGHT_MEDIUM,
            if gear_hover { t.text } else { t.secondary },
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;

        // Recorder header: no box, just air and alignment.
        let st = &app.last_status;
        let (status_text, _dot_filled) = app.status_line();
        let dot_x = m.status.x + px(4.0);
        let dot_y = m.status.y + m.status.h * 0.5;
        let active = st.long_recording || st.game.is_some() || status_text == "Recording";
        self.fill_circle(
            dot_x,
            dot_y,
            3.5 * s,
            if active { t.text } else { t.secondary },
            if active { 1.0 } else { 0.55 },
        )?;
        self.text(
            &status_text,
            Rect::new(m.status.x + px(16.0), m.status.y, m.status.w - px(16.0), m.status.h),
            FONT_DISPLAY,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            if status_text == "Paused" || status_text == "Waiting for game" { t.secondary } else { t.text },
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            true,
            s,
        )?;
        let msg = if let Some(target) = &app.hotkey_target {
            format!("{}: press a key… (Esc cancels)", target.label())
        } else if let Some(n) = &app.notice {
            n.clone()
        } else if let Some(e) = &st.error {
            e.clone()
        } else if app.status_message_visible(&st.message) {
            st.message.clone()
        } else if matches!(st.state.as_str(), "Recording" | "Starting") {
            // Timed notice (clip, screenshot, bookmark) has expired: back to
            // the current recording hint without restarting the capture.
            app.recording_hint()
        } else {
            String::new()
        };
        self.text(
            &msg,
            m.message,
            FONT_HELP,
            DWRITE_FONT_WEIGHT_NORMAL,
            t.secondary,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            true,
            s,
        )?;
        // Small mic level
        self.text(
            "Mic",
            m.mic_label,
            FONT_CAPTION,
            DWRITE_FONT_WEIGHT_NORMAL,
            t.dimmed,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;
        self.fill_round(m.mic_bar, 3.0 * s, t.line, 1.0)?;
        let level = if app.microphone_is_off() { 0.0 } else { app.mic_level() };
        if level > 0.01 {
            self.fill_round(
                Rect::new(m.mic_bar.x, m.mic_bar.y, (m.mic_bar.w * level).max(2.0), m.mic_bar.h),
                3.0 * s,
                t.text,
                0.8,
            )?;
        }

        // Two quiet actions, each with its hotkey as a small key tag.
        let long_on = st.long_recording;
        for (rect, label, key, enabled) in [
            (
                m.quick_long,
                if long_on { "Long recording on" } else { "Long recording off" },
                crate::config::hotkey_label(&app.config.long_hotkey),
                true,
            ),
            (
                m.quick_shot,
                "Screenshot",
                crate::config::hotkey_label(&app.config.screenshot_hotkey),
                true,
            ),
        ] {
            if rect.w <= 0.0 {
                continue;
            }
            let hover = enabled && rect.contains(mouse.0, mouse.1);
            let lit = hover || (label == "Long recording on");
            if hover {
                self.fill_round(rect, RADIUS_SM * s, t.text, 0.06)?;
            }
            let key_w = self.keycap(rect.right() - px(8.0), rect.y + rect.h * 0.5, &key, t, s)?;
            self.text(
                label,
                Rect::new(rect.x + px(8.0), rect.y, rect.w - px(16.0) - key_w, rect.h),
                FONT_BODY,
                if lit { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_MEDIUM },
                if !enabled { t.dimmed } else if lit { t.text } else { t.secondary },
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                true,
                s,
            )?;
        }

        // Gallery header: one quiet search line, text tabs, quiet sort.
        let search_hover = m.search.contains(mouse.0, mouse.1);
        let search_line = if app.search_focus || search_hover { t.text } else { t.line };
        self.fill_rect(
            Rect::new(m.search.x, m.search.bottom() - s, m.search.w, s),
            search_line,
            1.0,
        )?;
        let search_text = if app.search.is_empty() && !app.search_focus {
            "Search clips".to_string()
        } else if app.search.is_empty() {
            "|".to_string()
        } else if app.search_focus {
            format!("{}|", app.search)
        } else {
            app.search.clone()
        };
        self.text(
            &search_text,
            Rect::new(m.search.x + px(2.0), m.search.y, m.search.w - px(4.0), m.search.h - s),
            FONT_ROW,
            DWRITE_FONT_WEIGHT_NORMAL,
            if app.search.is_empty() && !app.search_focus { t.dimmed } else { t.text },
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            true,
            s,
        )?;
        for (f, rect) in &m.filters {
            let active = app.active_filter() == *f;
            let hover = rect.contains(mouse.0, mouse.1);
            if active {
                self.fill_round(*rect, RADIUS_SM * s, t.text, 0.09)?;
            } else if hover {
                self.fill_round(*rect, RADIUS_SM * s, t.text, 0.05)?;
            }
            self.text(
                filter_label(*f),
                *rect,
                FONT_BODY,
                if active { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_MEDIUM },
                if active { t.text } else if hover { t.text } else { t.secondary },
                1.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
                true,
                s,
            )?;
        }
        // Sort: quiet label with a chevron, no box.
        let sort_hover = m.sort.contains(mouse.0, mouse.1) || app.popup.as_ref().is_some_and(|p| p.kind == super::PopupKind::Sort);
        if sort_hover {
            self.fill_round(m.sort, RADIUS_SM * s, t.text, 0.05)?;
        }
        self.text(
            crate::ui::layout::sort_label(app.sort_order),
            Rect::new(m.sort.x, m.sort.y, m.sort.w - px(30.0), m.sort.h),
            FONT_BODY,
            DWRITE_FONT_WEIGHT_MEDIUM,
            if sort_hover { t.text } else { t.secondary },
            1.0,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            false,
            true,
            s,
        )?;
        self.chevron(m.sort, t)?;

        // Library toolbar
        self.draw_button(
            m.import_clips,
            "Import clips",
            false,
            m.import_clips.contains(mouse.0, mouse.1),
            t,
            s,
        )?;
        self.draw_button(
            m.import_medal,
            "Import from Medal",
            false,
            m.import_medal.contains(mouse.0, mouse.1),
            t,
            s,
        )?;
        if app.active_album.is_some() {
            self.draw_button(
                m.album_select_all,
                "Select all",
                false,
                m.album_select_all.contains(mouse.0, mouse.1),
                t,
                s,
            )?;
            let has_sel = !app.selected_clips.is_empty();
            self.draw_button(
                m.album_assign,
                &format!("Assign to album… ({})", app.selected_clips.len()),
                false,
                has_sel && m.album_assign.contains(mouse.0, mouse.1),
                t,
                s,
            )?;
            self.draw_button(
                m.album_rename,
                "Rename",
                false,
                m.album_rename.contains(mouse.0, mouse.1),
                t,
                s,
            )?;
            self.draw_button(
                m.album_delete,
                "Delete",
                false,
                m.album_delete.contains(mouse.0, mouse.1),
                t,
                s,
            )?;
        }

        // Tag filter row: small chips with a clear on/off state.
        for (tag, rect) in &m.tag_filters {
            let active = app.tag_filter.iter().any(|t| t.eq_ignore_ascii_case(tag));
            let hover = rect.contains(mouse.0, mouse.1);
            if active {
                self.fill_round(*rect, RADIUS_SM * s, t.text, 1.0)?;
            } else {
                self.fill_round(*rect, RADIUS_SM * s, t.text, if hover { 0.10 } else { 0.05 })?;
                self.stroke_round(
                    *rect,
                    RADIUS_SM * s,
                    t.text,
                    if hover { 0.28 } else { 0.14 },
                    s,
                )?;
            }
            self.text(
                &format!("#{tag}"),
                *rect,
                FONT_CAPTION,
                if active { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_MEDIUM },
                if active { t.bg } else if hover { t.text } else { t.secondary },
                1.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
                true,
                s,
            )?;
        }

        // Import progress row: one line, no panel.
        if let (Some(row), Some(job)) = (m.import_row, &app.import) {
            self.fill_rect(
                Rect::new(row.x, row.bottom() - s, row.w, s),
                t.line,
                0.8,
            )?;
            let current = job.processed + 1;
            let text = if job.current_name.is_empty() {
                format!("Importing {}/{} …", current.min(job.total), job.total)
            } else {
                format!(
                    "Importing {}/{}: {} …",
                    current.min(job.total),
                    job.total,
                    job.current_name
                )
            };
            self.text(
                &text,
                Rect::new(row.x + px(10.0), row.y, row.w - px(90.0), row.h),
                FONT_HELP,
                DWRITE_FONT_WEIGHT_NORMAL,
                t.secondary,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                true,
                s,
            )?;
            if let Some(cancel) = m.import_cancel {
                self.draw_button(
                    cancel,
                    "Cancel",
                    false,
                    cancel.contains(mouse.0, mouse.1),
                    t,
                    s,
                )?;
            }
        }

        // Selection bar above the cards: a quiet strip, no box.
        if m.sel_bar.h > 0.0 && !app.selected_clips.is_empty() {
            self.fill_round(m.sel_bar, RADIUS_SM * s, t.text, 0.04)?;
            self.text(
                &format!("{} selected", app.selected_clips.len()),
                Rect::new(m.sel_bar.x + px(12.0), m.sel_bar.y, m.sel_bar.w, m.sel_bar.h),
                FONT_ROW,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                t.text,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                true,
                s,
            )?;
            let fav_label = if app.all_selected_favorite() {
                "Unfavorite"
            } else {
                "Favorite"
            };
            for (act, rect, label) in [
                (super::BulkAct::SelectAll, m.sel_select_all, "Select all"),
                (super::BulkAct::AddToAlbum, m.sel_album, "Add to album…"),
                (super::BulkAct::Favourite, m.sel_fav, fav_label),
                (super::BulkAct::Delete, m.sel_delete, "Delete"),
                (super::BulkAct::Clear, m.sel_clear, "Clear"),
            ] {
                let hover = rect.contains(mouse.0, mouse.1);
                let focused = app.kb_focus == Some(super::KbFocus::Bulk(act));
                self.draw_button_rect(
                    rect,
                    label,
                    false,
                    hover || focused,
                    t,
                    s,
                )?;
                if focused {
                    self.stroke_round(rect, RADIUS_MD * s, t.text, 0.95, 2.0 * s)?;
                }
            }
        }

        // Cards
        let clip_rect = d2d_rect(m.cards_area);
        unsafe {
            self.rt().PushAxisAlignedClip(
                &clip_rect,
                windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED,
            );
        }
        if app.shown.is_empty() {
            let area = m.cards_area;
            let (title, hint) = if !app.search.is_empty() {
                ("Nothing matches your search.".to_string(), "Try a shorter word.".to_string())
            } else if app.active_album.is_some() {
                ("This album is empty.".to_string(), "Add clips with a right click.".to_string())
            } else if app.tab == Tab::Favorites || app.active_filter() == Filter::Favorites {
                ("No favorites yet.".to_string(), "Star a clip to keep it here.".to_string())
            } else if app.active_filter() != Filter::All {
                ("Nothing in this filter.".to_string(), "Show all clips instead.".to_string())
            } else {
                (
                    "No clips yet.".to_string(),
                    format!(
                        "Press {} and the last {} seconds are saved.",
                        crate::config::hotkey_label(&app.config.hotkey),
                        app.config.clip_seconds
                    ),
                )
            };
            self.empty_state(area, &title, &hint, t, s)?;
            let label = app.empty_action_label();
            if !label.is_empty() && m.empty_action.w > 0.0 {
                let hover = m.empty_action.contains(mouse.0, mouse.1);
                self.draw_button_rect(m.empty_action, &label, true, hover, t, s)?;
            }
        } else {
            for card in &m.cards {
                if card.rect.bottom() < m.cards_area.y || card.rect.y > m.cards_area.bottom() {
                    continue;
                }
                self.draw_card(app, card, t, s)?;
            }
        }
        unsafe {
            self.rt().PopAxisAlignedClip();
        }
        if let Some((track, thumb)) = m.scrollbar {
            self.fill_round(track, track.w * 0.5, t.line, 1.0)?;
            self.fill_round(thumb, thumb.w * 0.5, t.text, 0.35)?;
        }

        // Context menu: one surface, quiet rows.
        if let Some(ctx) = &m.ctx {
            let faded = self.push_overlay_layer(app);
            self.surface(ctx.panel, RADIUS_MD, t, s)?;
            let kb_item = app.ctx_menu.as_ref().and_then(|m| m.focus);
            for (i, (label, act, rect)) in ctx.items.iter().enumerate() {
                let disabled = matches!(act, super::CtxAct::EditDisabled | super::CtxAct::Disabled);
                let hover = !disabled && rect.contains(mouse.0, mouse.1);
                let active = hover || (!disabled && kb_item == Some(i));
                if active {
                    self.fill_round(*rect, RADIUS_SM * s, t.text, 0.08)?;
                }
                self.text(
                    label,
                    Rect::new(rect.x + px(10.0), rect.y, rect.w - px(20.0), rect.h),
                    FONT_ROW,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    if disabled {
                        t.dimmed
                    } else if active {
                        t.text
                    } else {
                        t.secondary
                    },
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    false,
                    false,
                    s,
                )?;
            }
            self.pop_overlay_layer(faded);
        }

        Ok(())
    }

    fn draw_modals(&self, app: &App, l: &Layout, t: &Theme, s: f32) -> Result<()> {
        let m = &l.main;
        let mouse = app.mouse;
        let px = move |v: f32| v * s;
        // Light mode gets a soft scrim and a hairline shadow so the dialog
        // stays clean without a grey veil over the whole window.
        let scrim = if t.dark { 0.5 } else { 0.16 };

        // Rename dialog
        if let (Some(rm), Some(state)) = (&m.rename, &app.rename) {
            self.fill_rect(Rect::new(0.0, 0.0, app.client_w, app.client_h), 0x000000, scrim)?;
            self.modal_panel(rm.panel, t, s)?;
            self.text(
                "Rename",
                Rect::new(rm.panel.x + px(24.0), rm.panel.y + px(16.0), rm.panel.w - px(48.0), px(28.0)),
                FONT_SECTION,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                t.text,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                false,
                s,
            )?;
            self.fill_round(rm.input, RADIUS_SM * s, mix(t.bg, t.text, 0.05), 1.0)?;
            self.stroke_round(rm.input, RADIUS_SM * s, t.text, 0.65, s)?;
            self.text(
                &format!("{}|", state.buffer),
                Rect::new(rm.input.x + px(12.0), rm.input.y, rm.input.w - px(24.0), rm.input.h),
                FONT_ROW,
                DWRITE_FONT_WEIGHT_NORMAL,
                t.text,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                true,
                s,
            )?;
            self.draw_button(rm.cancel, "Cancel", false, rm.cancel.contains(mouse.0, mouse.1), t, s)?;
            self.draw_button(rm.ok, "Rename", true, rm.ok.contains(mouse.0, mouse.1), t, s)?;
        }

        // Album name dialog
        if let (Some(am), Some(state)) = (&m.album_modal, &app.album_modal) {
            self.fill_rect(Rect::new(0.0, 0.0, app.client_w, app.client_h), 0x000000, scrim)?;
            self.modal_panel(am.panel, t, s)?;
            let title = if state.rename_from.is_some() {
                "Rename album"
            } else {
                "New album"
            };
            self.text(
                title,
                Rect::new(am.panel.x + px(24.0), am.panel.y + px(16.0), am.panel.w - px(48.0), px(28.0)),
                FONT_SECTION,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                t.text,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                false,
                s,
            )?;
            self.fill_round(am.input, RADIUS_SM * s, mix(t.bg, t.text, 0.05), 1.0)?;
            self.stroke_round(am.input, RADIUS_SM * s, t.text, 0.65, s)?;
            self.text(
                &format!("{}|", state.buffer),
                Rect::new(am.input.x + px(12.0), am.input.y, am.input.w - px(24.0), am.input.h),
                FONT_ROW,
                DWRITE_FONT_WEIGHT_NORMAL,
                t.text,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                true,
                s,
            )?;
            self.draw_button(am.cancel, "Cancel", false, am.cancel.contains(mouse.0, mouse.1), t, s)?;
            self.draw_button(am.ok, "Save", true, am.ok.contains(mouse.0, mouse.1), t, s)?;
        }

        // Remove-folder confirmation
        if let (Some(cm), Some(state)) = (&m.confirm_remove, &app.confirm_remove) {
            self.fill_rect(Rect::new(0.0, 0.0, app.client_w, app.client_h), 0x000000, scrim)?;
            self.modal_panel(cm.panel, t, s)?;
            self.text(
                "Remove folder",
                Rect::new(cm.panel.x + px(24.0), cm.panel.y + px(16.0), cm.panel.w - px(48.0), px(28.0)),
                FONT_SECTION,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                t.text,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                false,
                s,
            )?;
            self.text(
                &state.text,
                cm.input,
                FONT_HELP,
                DWRITE_FONT_WEIGHT_NORMAL,
                t.secondary,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                true,
                s,
            )?;
            self.draw_button(cm.cancel, "Cancel", false, cm.cancel.contains(mouse.0, mouse.1), t, s)?;
            self.draw_button(cm.ok, "Remove", true, cm.ok.contains(mouse.0, mouse.1), t, s)?;
        }

        // Delete confirmation (clips, screenshots, albums)
        if let (Some(dm), Some(state)) = (&m.confirm_delete, &app.confirm_delete) {
            self.fill_rect(Rect::new(0.0, 0.0, app.client_w, app.client_h), 0x000000, scrim)?;
            self.modal_panel(dm.panel, t, s)?;
            let (title, body) = match state {
                super::DeleteConfirmState::Clips { count, .. } => (
                    format!("Delete {count} item{}?", if *count == 1 { "" } else { "s" }),
                    if app.config.use_recycle_bin {
                        "Files go to the Recycle Bin.".to_string()
                    } else {
                        "Files are removed permanently.".to_string()
                    },
                ),
                super::DeleteConfirmState::Album { name } => (
                    format!("Delete album \u{201c}{name}\u{201d}?"),
                    "The album is removed. Clips are kept.".to_string(),
                ),
            };
            self.text(
                &title,
                Rect::new(dm.panel.x + px(24.0), dm.panel.y + px(16.0), dm.panel.w - px(48.0), px(28.0)),
                FONT_SECTION,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                t.text,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                true,
                s,
            )?;
            self.text(
                &body,
                dm.input,
                FONT_HELP,
                DWRITE_FONT_WEIGHT_NORMAL,
                t.secondary,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                true,
                s,
            )?;
            self.draw_button(dm.cancel, "Cancel", false, dm.cancel.contains(mouse.0, mouse.1), t, s)?;
            // Cancel is the default action (Enter/Esc): show its focus ring.
            self.stroke_round(dm.cancel, RADIUS_SM * s, t.text, 0.45, s)?;
            self.draw_danger_button(dm.ok, "Delete", dm.ok.contains(mouse.0, mouse.1), t, s)?;
        }

        // Edit tags dialog
        if let (Some(te), Some(state)) = (&m.tag_edit, &app.tag_edit) {
            self.fill_rect(Rect::new(0.0, 0.0, app.client_w, app.client_h), 0x000000, scrim)?;
            self.modal_panel(te.panel, t, s)?;
            let name = state
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Clip".to_string());
            self.text(
                &format!("Edit tags: {name}"),
                Rect::new(te.panel.x + px(24.0), te.panel.y + px(16.0), te.panel.w - px(48.0), px(28.0)),
                FONT_SECTION,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                t.text,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                true,
                s,
            )?;
            if te.chips.is_empty() {
                self.text(
                    "No tags yet. Type a tag and press Enter or comma.",
                    Rect::new(te.panel.x + px(24.0), te.panel.y + px(60.0), te.panel.w - px(48.0), px(22.0)),
                    FONT_HELP,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    t.dimmed,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    false,
                    true,
                    s,
                )?;
            }
            for (tag, rect) in &te.chips {
                let hover = rect.contains(mouse.0, mouse.1);
                self.fill_round(*rect, RADIUS_SM * s, t.text, if hover { 0.12 } else { 0.07 })?;
                self.text(
                    &format!("{tag} ×"),
                    *rect,
                    FONT_CAPTION,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    if hover { t.text } else { t.secondary },
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                    false,
                    true,
                    s,
                )?;
            }
            self.fill_round(te.input, RADIUS_SM * s, mix(t.bg, t.text, 0.05), 1.0)?;
            self.stroke_round(te.input, RADIUS_SM * s, t.text, 0.65, s)?;
            self.text(
                &format!("{}|", state.buffer),
                Rect::new(te.input.x + px(12.0), te.input.y, te.input.w - px(24.0), te.input.h),
                FONT_ROW,
                DWRITE_FONT_WEIGHT_NORMAL,
                t.text,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                true,
                s,
            )?;
            self.text(
                "Existing tags:",
                Rect::new(te.panel.x + px(24.0), te.panel.y + px(162.0), te.panel.w - px(48.0), px(18.0)),
                FONT_CAPTION,
                DWRITE_FONT_WEIGHT_NORMAL,
                t.dimmed,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                false,
                s,
            )?;
            for (tag, rect) in &te.suggestions {
                let hover = rect.contains(mouse.0, mouse.1);
                if hover {
                    self.fill_round(*rect, RADIUS_SM * s, t.text, 0.08)?;
                }
                self.text(
                    tag,
                    Rect::new(rect.x + px(8.0), rect.y, rect.w - px(16.0), rect.h),
                    FONT_HELP,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    if hover { t.text } else { t.secondary },
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    false,
                    true,
                    s,
                )?;
            }
            self.draw_button(te.cancel, "Close", false, te.cancel.contains(mouse.0, mouse.1), t, s)?;
            self.draw_button(te.ok, "Done", true, te.ok.contains(mouse.0, mouse.1), t, s)?;
        }
        Ok(())
    }

    /// One dialog surface for every modal: same radius, border and shadow.
    fn modal_panel(&self, r: Rect, t: &Theme, s: f32) -> Result<()> {
        if !t.dark {
            self.fill_round(
                Rect::new(r.x, r.y + 2.0 * s, r.w, r.h),
                RADIUS_LG * s,
                0x000000,
                0.05,
            )?;
        }
        let fill = mix(t.bg, t.text, if t.dark { 0.06 } else { 0.03 });
        self.fill_round(r, RADIUS_LG * s, fill, 1.0)?;
        self.stroke_round(r, RADIUS_LG * s, t.text, 0.10, s)?;
        Ok(())
    }

    fn draw_card(&self, app: &App, card: &Card, t: &Theme, s: f32) -> Result<()> {
        let Some(clip) = app.clips.get(card.index) else {
            return Ok(());
        };
        let mouse = app.mouse;
        let px = move |v: f32| v * s;
        let hovered = card.rect.contains(mouse.0, mouse.1) && app.ctx_menu.is_none();
        let selected = app.selected_clips.contains(&clip.path);
        let kb_focused = app.kb_focus == Some(super::KbFocus::Card(clip.path.clone()));
        if hovered {
            self.fill_round(card.rect, RADIUS_MD * s, t.text, 0.03)?;
        }
        if selected {
            self.fill_round(card.rect, RADIUS_MD * s, t.text, 0.05)?;
        }
        let is_photo = clip.kind == MediaKind::Photo;
        let source = thumbs::preview_for(&clip.path, is_photo).unwrap_or_else(|| clip.path.clone());
        if let Some(bmp) = self.thumbs.get(&source).and_then(|c| c.bitmap.as_ref()) {
            let dest = d2d_rect(card.thumb);
            let size = unsafe { bmp.GetPixelSize() };
            let (bw, bh) = (size.width.max(1) as f32, size.height.max(1) as f32);
            let b_aspect = bw / bh;
            let d_aspect = card.thumb.w / card.thumb.h.max(1.0);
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
        } else {
            self.fill_round(card.thumb, RADIUS_MD * s, t.line, 0.6)?;
            self.text(
                "No preview",
                card.thumb,
                FONT_BODY,
                DWRITE_FONT_WEIGHT_MEDIUM,
                t.dimmed,
                1.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
                false,
                s,
            )?;
        }
        // Session badge (multi-part long recording) at the top left.
        if clip.parts.len() >= 2 {
            let label = format!("Session · {} parts", clip.parts.len());
            let w = px(12.0) + label.chars().count() as f32 * px(5.6);
            let r = Rect::new(
                card.thumb.x + 40.0 * s,
                card.thumb.y + 32.0 * s,
                w,
                px(18.0),
            );
            self.fill_round(r, RADIUS_SM * s, 0x000000, 0.62)?;
            self.text(
                &label,
                r,
                FONT_CAPTION,
                DWRITE_FONT_WEIGHT_MEDIUM,
                0xe9e9e9,
                1.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
                true,
                s,
            )?;
        }

        // "no audio" chip at top left when the saved clip has no signal.
        // It sits right of the checkbox so both stay readable.
        if !is_photo && app.library.has_no_audio(&clip.path) {
            let label = "no audio";
            let w = px(12.0) + label.chars().count() as f32 * px(5.8);
            let r = Rect::new(
                card.thumb.x + 40.0 * s,
                card.thumb.y + SPACE_2 * s,
                w,
                px(18.0),
            );
            self.fill_round(r, RADIUS_SM * s, 0x000000, 0.66)?;
            self.text(
                label,
                r,
                FONT_CAPTION,
                DWRITE_FONT_WEIGHT_MEDIUM,
                0xe9e9e9,
                1.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
                true,
                s,
            )?;
        }

        // Duration chip at bottom right of video thumbnails. Photos carry no
        // redundant file type chip.
        let chip_w = if is_photo {
            0.0
        } else {
            let chip_label = clip
                .duration_secs
                .map(format_duration)
                .unwrap_or_else(|| "–".to_string());
            let w = px(14.0) + chip_label.chars().count() as f32 * px(6.6);
            let chip = Rect::new(
                card.thumb.right() - w - SPACE_2 * s,
                card.thumb.bottom() - 22.0 * s,
                w,
                18.0 * s,
            );
            self.fill_round(chip, RADIUS_SM * s, 0x000000, 0.66)?;
            self.text(
                &chip_label,
                chip,
                FONT_CAPTION,
                DWRITE_FONT_WEIGHT_MEDIUM,
                0xe9e9e9,
                1.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
                false,
                s,
            )?;
            w
        };

        // Star chip on the thumbnail.
        let fav = app.clip_favorite(clip);
        let star_hover = card.star.contains(mouse.0, mouse.1) && app.ctx_menu.is_none();
        self.fill_round(card.star, RADIUS_SM * s, 0x000000, if fav || star_hover { 0.58 } else { 0.34 })?;
        self.text(
            if fav { "★" } else { "☆" },
            card.star,
            FONT_ROW,
            DWRITE_FONT_WEIGHT_NORMAL,
            if fav || star_hover { 0xe9e9e9 } else { 0xbfbfbf },
            1.0,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            false,
            false,
            s,
        )?;

        // Small tag chips on the thumbnail (bottom left, next to duration).
        let tags = app.clip_tags(&clip.path);
        if !tags.is_empty() && !is_photo {
            let mut tx = card.thumb.x + SPACE_2 * s;
            let max_x = card.thumb.right() - chip_w - px(16.0);
            for tag in tags.iter().take(3) {
                let label = format!("#{tag}");
                let tw = px(10.0) + label.chars().count() as f32 * px(5.6);
                if tx + tw > max_x {
                    break;
                }
                let r = Rect::new(tx, card.thumb.bottom() - 24.0 * s, tw, 20.0 * s);
                self.fill_round(r, RADIUS_SM * s, 0x000000, 0.58)?;
                self.text(
                    &label,
                    r,
                    FONT_CAPTION,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    0xd0d0d0,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                    false,
                    true,
                    s,
                )?;
                tx += tw + px(4.0);
            }
        }

        // Multi-select checkbox: small quiet square on the thumbnail.
        {
            let size = px(16.0);
            let box_rect = Rect::new(
                card.select.x + (card.select.w - size) * 0.5,
                card.select.y + (card.select.h - size) * 0.5,
                size,
                size,
            );
            let hover = card.select.contains(mouse.0, mouse.1) && app.ctx_menu.is_none();
            if selected {
                self.fill_round(box_rect, RADIUS_SM * s, t.text, if hover { 1.0 } else { 0.92 })?;
                self.text(
                    "✓",
                    box_rect,
                    FONT_ROW,
                    DWRITE_FONT_WEIGHT_BOLD,
                    t.bg,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                    false,
                    false,
                    s,
                )?;
            } else {
                self.fill_round(box_rect, RADIUS_SM * s, 0x000000, if hover { 0.58 } else { 0.36 })?;
                self.stroke_round(
                    box_rect,
                    RADIUS_SM * s,
                    0xe9e9e9,
                    if hover { 0.90 } else { 0.62 },
                    s,
                )?;
            }
        }

        // Name + meta
        let tx = card.rect.x;
        let tw = (card.rect.w - px(36.0)).max(px(20.0));
        let name = if app.renaming_path().is_some_and(|p| p == clip.path) && app.rename.is_some() {
            format!("{} (renaming…)", clip.file_name)
        } else {
            clip.file_name.clone()
        };
        self.text(
            &name,
            Rect::new(tx, card.thumb.bottom() + SPACE_2 * s, tw, px(20.0)),
            FONT_ROW,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.text,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            true,
            s,
        )?;
        let meta = format!(
            "{}, {}",
            format_date_time(clip.modified),
            crate::storage::format_bytes(clip.size_bytes)
        );
        self.text(
            &meta,
            Rect::new(tx, card.thumb.bottom() + 28.0 * s, tw, 17.0 * s),
            FONT_CAPTION,
            DWRITE_FONT_WEIGHT_NORMAL,
            t.dimmed,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            true,
            s,
        )?;

        // Share button next to the three-dot button.
        {
            let share_open = app
                .share_menu
                .as_ref()
                .is_some_and(|m| m.path == clip.path);
            let share_hover = card.share.contains(mouse.0, mouse.1)
                && app.ctx_menu.is_none()
                && (app.share_menu.is_none() || share_open);
            if share_hover || share_open {
                self.fill_round(card.share, RADIUS_SM * s, t.text, 0.08)?;
            }
            self.draw_icon(
                Icon::Share,
                card.share,
                if share_hover || share_open { t.text } else { t.secondary },
                1.0,
                s,
            )?;
        }
        // Three-dot button at the bottom right (same menu as right click).
        {
            let more_hover = card.more.contains(mouse.0, mouse.1)
                && app.ctx_menu.is_none()
                && app.share_menu.is_none();
            if more_hover {
                self.fill_round(card.more, RADIUS_SM * s, t.text, 0.08)?;
            }
            self.text(
                "…",
                card.more,
                FONT_ROW,
                DWRITE_FONT_WEIGHT_BOLD,
                if more_hover { t.text } else { t.secondary },
                1.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
                false,
                s,
            )?;
        }

        // Selected tint border and keyboard focus ring.
        if selected {
            self.stroke_round(card.rect, RADIUS_MD * s, t.text, 0.28, s)?;
        }
        if kb_focused {
            self.stroke_round(card.rect, RADIUS_MD * s, t.text, 0.90, 2.0 * s)?;
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // Settings page
    // ------------------------------------------------------------------

    fn draw_settings(&self, app: &App, l: &Layout, t: &Theme, s: f32) -> Result<()> {
        let sl: &SettingsLayout = &l.settings;
        let mouse = app.mouse;
        let px = move |v: f32| v * s;

        // Sidebar: one hairline, quiet rows.
        self.fill_rect(Rect::new(sl.sidebar.right() - 1.0, 0.0, 1.0, sl.sidebar.h), t.line, 0.8)?;
        self.text(
            "saintclip",
            sl.logo,
            FONT_DISPLAY,
            DWRITE_FONT_WEIGHT_BOLD,
            t.text,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;
        let back_hover = sl.back.contains(mouse.0, mouse.1);
        if back_hover {
            self.fill_round(sl.back, RADIUS_SM * s, t.text, 0.05)?;
        }
        self.text(
            "‹  Library",
            Rect::new(sl.back.x + SPACE_2 * s, sl.back.y, sl.back.w - px(16.0), sl.back.h),
            FONT_ROW,
            DWRITE_FONT_WEIGHT_MEDIUM,
            if back_hover { t.text } else { t.secondary },
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;
        // Search settings: quiet bottom line, no box.
        let s_hover = sl.search.contains(mouse.0, mouse.1);
        self.fill_rect(
            Rect::new(sl.search.x, sl.search.bottom() - s, sl.search.w, s),
            if app.settings_search_focus || s_hover { t.text } else { t.line },
            1.0,
        )?;
        let s_text = if app.settings_search.is_empty() && !app.settings_search_focus {
            "Search settings".to_string()
        } else if app.settings_search.is_empty() {
            "|".to_string()
        } else if app.settings_search_focus {
            format!("{}|", app.settings_search)
        } else {
            app.settings_search.clone()
        };
        self.text(
            &s_text,
            Rect::new(sl.search.x + px(2.0), sl.search.y, sl.search.w - px(4.0), sl.search.h - s),
            FONT_BODY,
            DWRITE_FONT_WEIGHT_NORMAL,
            if app.settings_search.is_empty() && !app.settings_search_focus {
                t.dimmed
            } else {
                t.text
            },
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            true,
            s,
        )?;
        // Grouped page list, clipped to the scrollable sidebar area.
        let nav_clip = d2d_rect(Rect::new(
            sl.sidebar.x,
            sl.nav_area.y,
            sl.sidebar.w,
            sl.nav_area.h,
        ));
        unsafe {
            self.rt().PushAxisAlignedClip(
                &nav_clip,
                windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED,
            );
        }
        for (group, header, rows) in &sl.nav_groups {
            self.text(
                group,
                *header,
                FONT_CAPTION,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                t.dimmed,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                false,
                s,
            )?;
            for (sec, rect) in rows {
                let active = app.settings_section == *sec;
                let hover = rect.contains(mouse.0, mouse.1);
                if active {
                    self.fill_round(*rect, RADIUS_SM * s, t.text, 0.08)?;
                } else if hover {
                    self.fill_round(*rect, RADIUS_SM * s, t.text, 0.04)?;
                }
                self.text(
                    super::layout::section_nav_title(*sec),
                    Rect::new(rect.x + SPACE_2 * s, rect.y, rect.w - px(16.0), rect.h),
                    FONT_ROW,
                    if active { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_MEDIUM },
                    if active { t.text } else { t.secondary },
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    false,
                    false,
                    s,
                )?;
            }
        }
        unsafe {
            self.rt().PopAxisAlignedClip();
        }
        if let Some((track, thumb)) = sl.nav_scrollbar {
            self.fill_round(track, track.w * 0.5, t.line, 1.0)?;
            self.fill_round(thumb, thumb.w * 0.5, t.text, 0.35)?;
        }
        let ver_hover = sl.version.contains(mouse.0, mouse.1);
        self.text(
            &format!("v{}", env!("CARGO_PKG_VERSION")),
            sl.version,
            FONT_HELP,
            DWRITE_FONT_WEIGHT_NORMAL,
            if ver_hover { t.text } else { t.dimmed },
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;

        if sl.nav_groups.is_empty() {
            self.text(
                "No settings match your search.",
                Rect::new(
                    sl.sidebar.x + px(16.0),
                    sl.search.bottom() + px(12.0),
                    sl.sidebar.w - px(32.0),
                    px(20.0),
                ),
                FONT_HELP,
                DWRITE_FONT_WEIGHT_NORMAL,
                t.dimmed,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                true,
                s,
            )?;
        }

        // Page heading: one size above everything else on the page.
        self.text(
            super::layout::section_title(app.settings_section),
            Rect::new(sl.content.x, px(14.0), sl.content.w, px(34.0)),
            FONT_PAGE_TITLE,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            t.text,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;

        // Widgets, clipped to the content area.
        let clip_rect = d2d_rect(sl.content);
        unsafe {
            self.rt().PushAxisAlignedClip(
                &clip_rect,
                windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED,
            );
        }
        for wd in &sl.widgets {
            if wd.rect.bottom() < sl.content.y || wd.rect.y > sl.content.bottom() {
                continue;
            }
            self.draw_widget(wd, app, t, s)?;
        }
        unsafe {
            self.rt().PopAxisAlignedClip();
        }
        if let Some((track, thumb)) = sl.scrollbar {
            self.fill_round(track, track.w * 0.5, t.line, 1.0)?;
            self.fill_round(thumb, thumb.w * 0.5, t.text, 0.35)?;
        }
        Ok(())
    }

    fn draw_widget(&self, wd: &Widget, app: &App, t: &Theme, s: f32) -> Result<()> {
        let r = wd.rect;
        let mouse = app.mouse;
        let px = move |v: f32| v * s;
        let hover = r.contains(mouse.0, mouse.1) && !matches!(wd.kind, WKind::ToggleDisabled);
        match &wd.kind {
            WKind::Sub => {
                self.text(
                    &wd.label,
                    r,
                    FONT_SECTION,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    t.text,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    false,
                    false,
                    s,
                )?;
            }
            WKind::Text => {
                self.text(
                    &wd.label,
                    Rect::new(r.x, r.y, r.w, r.h.max(px(18.0))),
                    FONT_HELP,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    t.secondary,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    false,
                    true,
                    s,
                )?;
            }
            WKind::DimText => {
                self.text(
                    &wd.label,
                    Rect::new(r.x, r.y, r.w, r.h.max(px(14.0))),
                    FONT_CAPTION,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    t.dimmed,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    false,
                    true,
                    s,
                )?;
            }
            WKind::Divider => {
                self.fill_rect(Rect::new(r.x, r.y + r.h * 0.5, r.w, 1.0), t.line, 1.0)?;
            }
            WKind::Toggle => {
                let on = wd.value == "on";
                self.text(
                    &wd.label,
                    Rect::new(r.x, r.y, r.w - px(64.0), r.h),
                    FONT_ROW,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    t.text,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    false,
                    true,
                    s,
                )?;
                let tr = Rect::new(
                    r.right() - px(38.0),
                    r.y + (r.h - px(20.0)) * 0.5,
                    px(38.0),
                    px(20.0),
                );
                let bg = if on {
                    t.text
                } else {
                    mix(t.bg, t.text, if hover { 0.22 } else { 0.14 })
                };
                self.fill_round(tr, 10.0 * s, bg, 1.0)?;
                let kx = if on { tr.right() - px(10.0) } else { tr.x + px(10.0) };
                self.fill_circle(
                    kx,
                    tr.y + tr.h * 0.5,
                    6.5 * s,
                    if on { t.bg } else { t.secondary },
                    1.0,
                )?;
            }
            WKind::ToggleDisabled => {
                self.text(
                    &wd.label,
                    Rect::new(r.x, r.y, r.w - px(64.0), r.h),
                    FONT_ROW,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    t.dimmed,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    false,
                    true,
                    s,
                )?;
                let tr = Rect::new(
                    r.right() - px(38.0),
                    r.y + (r.h - px(20.0)) * 0.5,
                    px(38.0),
                    px(20.0),
                );
                self.fill_round(tr, 10.0 * s, mix(t.bg, t.text, 0.06), 1.0)?;
                self.fill_circle(tr.x + px(10.0), tr.y + tr.h * 0.5, 6.5 * s, t.dimmed, 0.6)?;
            }
            WKind::Segs(options) => {
                let (_, rects, label_rect) =
                    segs_geometry(r, !wd.label.is_empty(), options.len(), s);
                if !wd.label.is_empty() {
                    self.text(
                        &wd.label,
                        label_rect,
                        FONT_ROW,
                        DWRITE_FONT_WEIGHT_MEDIUM,
                        t.text,
                        1.0,
                        DWRITE_TEXT_ALIGNMENT_LEADING,
                        false,
                        true,
                        s,
                    )?;
                }
                for (i, opt) in options.iter().enumerate() {
                    let Some(sr) = rects.get(i).copied() else {
                        continue;
                    };
                    let active = opt.enabled && wd.active == opt.value;
                    let sh = opt.enabled && sr.contains(mouse.0, mouse.1);
                    if active {
                        self.fill_round(sr, RADIUS_SM * s, t.text, 1.0)?;
                    } else if sh {
                        self.fill_round(sr, RADIUS_SM * s, t.text, 0.07)?;
                    }
                    self.text(
                        opt.label,
                        sr,
                        FONT_BODY,
                        if active {
                            DWRITE_FONT_WEIGHT_SEMI_BOLD
                        } else {
                            DWRITE_FONT_WEIGHT_MEDIUM
                        },
                        if active {
                            t.bg
                        } else if !opt.enabled {
                            t.dimmed
                        } else if sh {
                            t.text
                        } else {
                            t.secondary
                        },
                        if opt.enabled { 1.0 } else { 0.7 },
                        DWRITE_TEXT_ALIGNMENT_CENTER,
                        false,
                        true,
                        s,
                    )?;
                }
            }
            WKind::Dropdown => {
                self.text(
                    &wd.label,
                    Rect::new(r.x, r.y, r.w * 0.40 - px(8.0), r.h),
                    FONT_ROW,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    t.text,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    false,
                    true,
                    s,
                )?;
                let box_r = Rect::new(r.x + r.w * 0.40, r.y + px(4.0), r.w * 0.60, r.h - px(8.0));
                let bg = mix(t.bg, t.text, if hover { 0.10 } else { 0.055 });
                self.fill_round(box_r, RADIUS_SM * s, bg, 1.0)?;
                self.text(
                    &wd.value,
                    Rect::new(box_r.x + px(10.0), box_r.y, box_r.w - px(38.0), box_r.h),
                    FONT_BODY,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    t.text,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    false,
                    true,
                    s,
                )?;
                self.chevron(box_r, t)?;
            }
            WKind::Slider { frac, enabled } => {
                self.text(
                    &wd.label,
                    Rect::new(r.x, r.y, r.w - px(160.0), px(22.0)),
                    FONT_ROW,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    if *enabled { t.text } else { t.dimmed },
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    false,
                    true,
                    s,
                )?;
                self.text(
                    &wd.value,
                    Rect::new(r.x + r.w - px(150.0), r.y, px(150.0), px(22.0)),
                    FONT_BODY,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    if *enabled { t.text } else { t.dimmed },
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_TRAILING,
                    false,
                    false,
                    s,
                )?;
                let sr = Rect::new(r.x, r.y + px(22.0), r.w, px(24.0));
                self.draw_slider(sr, *frac, *enabled, t, s)?;
            }
            WKind::Hotkey { key, capturing } => {
                self.text(
                    &wd.label,
                    Rect::new(r.x, r.y, r.w * 0.40 - px(8.0), r.h),
                    FONT_ROW,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    t.text,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    false,
                    true,
                    s,
                )?;
                let box_r = Rect::new(r.x + r.w * 0.40, r.y + px(4.0), r.w * 0.60, r.h - px(8.0));
                let fill = mix(
                    t.bg,
                    t.text,
                    if *capturing || hover { 0.10 } else { 0.055 },
                );
                self.fill_round(box_r, RADIUS_SM * s, fill, 1.0)?;
                if *capturing {
                    self.stroke_round(box_r, RADIUS_SM * s, t.text, 0.65, s)?;
                }
                self.text(
                    key,
                    Rect::new(box_r.x + px(10.0), box_r.y, box_r.w - px(20.0), box_r.h),
                    FONT_BODY,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    if key == "Not set" { t.dimmed } else { t.text },
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    false,
                    true,
                    s,
                )?;
            }
            WKind::Button { primary } => {
                let br = Rect::new(
                    r.x,
                    r.y + (r.h - px(30.0)) * 0.5,
                    r.w.min(px(240.0)),
                    px(30.0),
                );
                if *primary {
                    self.draw_button_rect(br, &wd.label, true, hover, t, s)?;
                } else {
                    // Quiet text link: left aligned like the text on the page.
                    if hover {
                        self.fill_round(br, RADIUS_SM * s, t.text, 0.07)?;
                    }
                    self.text(
                        &wd.label,
                        Rect::new(br.x + px(8.0), br.y, br.w - px(16.0), br.h),
                        FONT_ROW,
                        DWRITE_FONT_WEIGHT_MEDIUM,
                        if hover { t.text } else { t.secondary },
                        1.0,
                        DWRITE_TEXT_ALIGNMENT_LEADING,
                        false,
                        true,
                        s,
                    )?;
                }
            }
            WKind::Meter { level } => {
                self.text(
                    &wd.label,
                    Rect::new(r.x, r.y, px(120.0), r.h),
                    FONT_HELP,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    t.secondary,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    false,
                    false,
                    s,
                )?;
                let bar = Rect::new(r.x + px(124.0), r.y + r.h * 0.5 - px(4.0), r.w - px(124.0), px(8.0));
                self.fill_round(bar, 4.0 * s, t.line, 1.0)?;
                let w = bar.w * level.clamp(0.0, 1.0);
                if w > 1.0 {
                    self.fill_round(Rect::new(bar.x, bar.y, w, bar.h), 4.0 * s, t.text, 0.9)?;
                }
            }
            WKind::AudioRow { checked, frac, enabled, icon } => {
                self.fill_rect(
                    Rect::new(r.x, r.bottom() - 1.0, r.w, 1.0),
                    t.line,
                    0.55,
                )?;
                let hit = super::layout::audio_check_rect(r, s);
                let size = px(16.0);
                let cr = Rect::new(
                    hit.x + (hit.w - size) * 0.5,
                    hit.y + (hit.h - size) * 0.5,
                    size,
                    size,
                );
                if *checked {
                    self.fill_round(cr, RADIUS_SM * s, t.text, 1.0)?;
                    let cx = cr.x + cr.w * 0.5;
                    let cy = cr.y + cr.h * 0.5;
                    self.line(
                        cx - 4.5 * s,
                        cy + 0.5 * s,
                        cx - 1.2 * s,
                        cy + 3.6 * s,
                        t.bg,
                        1.0,
                        1.8 * s,
                    )?;
                    self.line(
                        cx - 1.2 * s,
                        cy + 3.6 * s,
                        cx + 4.8 * s,
                        cy - 3.4 * s,
                        t.bg,
                        1.0,
                        1.8 * s,
                    )?;
                } else {
                    self.stroke_round(
                        cr,
                        RADIUS_SM * s,
                        if hover { t.text } else { t.line },
                        1.2,
                        s,
                    )?;
                }
                // Monochrome source icon
                let ix = r.x + px(50.0);
                let iy = r.y + r.h * 0.5;
                match icon {
                    super::layout::AudioIcon::Game => {
                        self.fill_round(Rect::new(ix - px(9.0), iy - px(5.0), px(18.0), px(10.0)), 5.0 * s, t.secondary, 0.95)?;
                        self.fill_circle(ix - px(4.0), iy, px(1.6), t.bg, 1.0)?;
                        self.fill_circle(ix + px(4.0), iy, px(1.6), t.bg, 1.0)?;
                    }
                    super::layout::AudioIcon::Microphone => {
                        self.fill_round(Rect::new(ix - px(4.0), iy - px(8.0), px(8.0), px(11.0)), 4.0 * s, t.secondary, 0.95)?;
                        self.line(ix - px(6.0), iy + px(4.0), ix + px(6.0), iy + px(4.0), t.secondary, 0.95, 1.4 * s)?;
                        self.line(ix, iy + px(4.0), ix, iy + px(8.0), t.secondary, 0.95, 1.4 * s)?;
                    }
                    super::layout::AudioIcon::ClipSound => {
                        self.fill_round(Rect::new(ix - px(7.0), iy - px(4.0), px(6.0), px(8.0)), 2.0 * s, t.secondary, 0.95)?;
                        self.line(ix - px(1.0), iy - px(4.0), ix + px(5.0), iy - px(8.0), t.secondary, 0.95, 1.4 * s)?;
                        self.line(ix + px(5.0), iy - px(8.0), ix + px(5.0), iy + px(8.0), t.secondary, 0.95, 1.4 * s)?;
                        self.line(ix - px(1.0), iy + px(4.0), ix + px(5.0), iy + px(8.0), t.secondary, 0.95, 1.4 * s)?;
                    }
                    super::layout::AudioIcon::App(name) => {
                        self.fill_circle(ix, iy, px(9.0), t.line, 1.0)?;
                        let letter: String = name.chars().next().unwrap_or('?').to_uppercase().collect();
                        self.text(
                            &letter,
                            Rect::new(ix - px(9.0), iy - px(8.0), px(18.0), px(16.0)),
                            FONT_CAPTION,
                            DWRITE_FONT_WEIGHT_BOLD,
                            t.secondary,
                            1.0,
                            DWRITE_TEXT_ALIGNMENT_CENTER,
                            false,
                            false,
                            s,
                        )?;
                    }
                }
                let sr = super::layout::audio_slider_rect(r, s);
                self.text(
                    &wd.label,
                    Rect::new(r.x + px(68.0), r.y, (sr.x - r.x - px(76.0)).max(px(40.0)), r.h),
                    FONT_ROW,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    if *checked { t.text } else { t.secondary },
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    false,
                    true,
                    s,
                )?;
                self.draw_slider(sr, *frac, *enabled && *checked, t, s)?;
                self.text(
                    &wd.value,
                    Rect::new(r.right() - px(56.0), r.y, px(48.0), r.h),
                    FONT_BODY,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    if *checked { t.text } else { t.dimmed },
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_TRAILING,
                    false,
                    true,
                    s,
                )?;
            }
        }
        Ok(())
    }

    fn chevron(&self, r: Rect, t: &Theme) -> Result<()> {
        let cx = r.right() - 14.0 * (r.h / 30.0).max(0.6);
        let cy = r.y + r.h * 0.5;
        let dx = 4.5 * (r.h / 30.0).max(0.6);
        let dy = 2.5 * (r.h / 30.0).max(0.6);
        self.line(cx - dx, cy - dy, cx, cy + dy, t.secondary, 1.0, 1.4)?;
        self.line(cx, cy + dy, cx + dx, cy - dy, t.secondary, 1.0, 1.4)?;
        Ok(())
    }

    fn polyline(&self, pts: &[(f32, f32)], hex: u32, alpha: f32, width: f32) -> Result<()> {
        for pair in pts.windows(2) {
            self.line(pair[0].0, pair[0].1, pair[1].0, pair[1].1, hex, alpha, width)?;
        }
        Ok(())
    }

    /// Simple monochrome vector glyphs for icon-only controls. Same stroke
    /// width and size for every icon, no external icon set.
    fn draw_icon(&self, icon: Icon, r: Rect, hex: u32, alpha: f32, s: f32) -> Result<()> {
        let cx = r.x + r.w * 0.5;
        let cy = r.y + r.h * 0.5;
        // Same box and stroke for every glyph, independent of the button
        // size, so the controls read as one icon set.
        let z = 16.0 * s;
        let h = z * 0.5;
        let sw = 1.8 * s;
        match icon {
            Icon::Play => self.polyline(
                &[
                    (cx - h * 0.40, cy - h * 0.74),
                    (cx + h * 0.74, cy),
                    (cx - h * 0.40, cy + h * 0.74),
                    (cx - h * 0.40, cy - h * 0.74),
                ],
                hex,
                alpha,
                sw,
            ),
            Icon::Pause => {
                for x in [cx - h * 0.34, cx + h * 0.34] {
                    self.line(x, cy - h * 0.72, x, cy + h * 0.72, hex, alpha, sw * 1.4)?;
                }
                Ok(())
            }
            Icon::Replay => {
                let pts = arc_points(cx, cy, h * 0.92, 35.0, 325.0, 24);
                self.polyline(&pts, hex, alpha, sw)?;
                self.polyline(
                    &[
                        (cx - h * 0.18, cy - h * 0.42),
                        (cx + h * 0.34, cy),
                        (cx - h * 0.18, cy + h * 0.42),
                        (cx - h * 0.18, cy - h * 0.42),
                    ],
                    hex,
                    alpha,
                    sw,
                )
            }
            Icon::Back5 | Icon::Plus5 => {
                let dir = if matches!(icon, Icon::Back5) { -1.0 } else { 1.0 };
                let raw = arc_points(cx, cy, h * 0.80, -40.0, 230.0, 20);
                let pts: Vec<(f32, f32)> = raw
                    .into_iter()
                    .map(|(x, y)| (cx + (x - cx) * dir, y))
                    .collect();
                self.polyline(&pts, hex, alpha, sw)?;
                let last = pts[pts.len() - 1];
                let prev = pts[pts.len() - 2];
                let (dx, dy) = (last.0 - prev.0, last.1 - prev.1);
                let len = (dx * dx + dy * dy).sqrt().max(0.001);
                let (ux, uy) = (dx / len, dy / len);
                let wing = h * 0.42;
                for sign in [-1.0f32, 1.0] {
                    let ang = sign * 0.75;
                    let (sx, sy) = (ang.cos(), ang.sin());
                    let nx = last.0 - (ux * sx - uy * sy) * wing;
                    let ny = last.1 - (ux * sy + uy * sx) * wing;
                    self.line(last.0, last.1, nx, ny, hex, alpha, sw)?;
                }
                self.text(
                    "5",
                    Rect::new(cx - h * 0.5, cy - h * 0.5, h, h),
                    FONT_ICON,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    hex,
                    alpha,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                    false,
                    false,
                    s,
                )
            }
            Icon::VolumeOn | Icon::VolumeLow | Icon::VolumeOff => {
                let sx = cx - h * 0.22;
                let speaker = [
                    (sx - h * 0.62, cy - h * 0.20),
                    (sx - h * 0.25, cy - h * 0.20),
                    (sx + h * 0.20, cy - h * 0.55),
                    (sx + h * 0.20, cy + h * 0.55),
                    (sx - h * 0.25, cy + h * 0.20),
                    (sx - h * 0.62, cy + h * 0.20),
                    (sx - h * 0.62, cy - h * 0.20),
                ];
                self.polyline(&speaker, hex, alpha, sw)?;
                if matches!(icon, Icon::VolumeOn) {
                    let w1 = arc_points(cx + h * 0.05, cy, h * 0.42, -48.0, 48.0, 8);
                    self.polyline(&w1, hex, alpha, sw)?;
                    let w2 = arc_points(cx + h * 0.05, cy, h * 0.75, -42.0, 42.0, 10);
                    self.polyline(&w2, hex, alpha, sw)?;
                } else if matches!(icon, Icon::VolumeLow) {
                    let w1 = arc_points(cx + h * 0.05, cy, h * 0.42, -48.0, 48.0, 8);
                    self.polyline(&w1, hex, alpha, sw)?;
                } else {
                    let x0 = cx + h * 0.18;
                    self.line(x0, cy - h * 0.32, x0 + h * 0.56, cy + h * 0.32, hex, alpha, sw)?;
                    self.line(x0, cy + h * 0.32, x0 + h * 0.56, cy - h * 0.32, hex, alpha, sw)?;
                }
                Ok(())
            }
            Icon::Prev | Icon::Next => {
                let dir = if matches!(icon, Icon::Prev) { 1.0 } else { -1.0 };
                self.polyline(
                    &[
                        (cx + h * 0.35 * dir, cy - h * 0.72),
                        (cx - h * 0.35 * dir, cy),
                        (cx + h * 0.35 * dir, cy + h * 0.72),
                    ],
                    hex,
                    alpha,
                    sw,
                )
            }
            Icon::Fullscreen => {
                let o = h * 0.72;
                let arm = h * 0.42;
                for (sx, sy) in [(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                    let (px, py) = (cx + sx * o, cy + sy * o);
                    self.line(px, py, px - sx * arm, py, hex, alpha, sw)?;
                    self.line(px, py, px, py - sy * arm, hex, alpha, sw)?;
                }
                Ok(())
            }
            Icon::Back => {
                self.line(cx + h * 0.6, cy, cx - h * 0.55, cy, hex, alpha, sw)?;
                self.line(cx - h * 0.55, cy, cx - h * 0.02, cy - h * 0.55, hex, alpha, sw)?;
                self.line(cx - h * 0.55, cy, cx - h * 0.02, cy + h * 0.55, hex, alpha, sw)
            }
            Icon::Share => {
                // Three nodes and two connecting lines: the usual share glyph.
                let pts = [
                    (cx + h * 0.52, cy - h * 0.56),
                    (cx - h * 0.52, cy),
                    (cx + h * 0.52, cy + h * 0.56),
                ];
                self.line(pts[0].0, pts[0].1, pts[1].0, pts[1].1, hex, alpha, sw)?;
                self.line(pts[1].0, pts[1].1, pts[2].0, pts[2].1, hex, alpha, sw)?;
                let r = h * 0.22;
                for (x, y) in pts {
                    self.fill_round(
                        Rect::new(x - r, y - r, r * 2.0, r * 2.0),
                        r,
                        hex,
                        alpha,
                    )?;
                }
                Ok(())
            }
            Icon::Folder => self.polyline(
                &[
                    (cx - h * 0.8, cy - h * 0.42),
                    (cx - h * 0.24, cy - h * 0.42),
                    (cx - h * 0.04, cy - h * 0.22),
                    (cx + h * 0.8, cy - h * 0.22),
                    (cx + h * 0.8, cy + h * 0.58),
                    (cx - h * 0.8, cy + h * 0.58),
                    (cx - h * 0.8, cy - h * 0.42),
                ],
                hex,
                alpha,
                sw,
            ),
            Icon::Edit => self.polyline(
                &[
                    (cx - h * 0.7, cy + h * 0.7),
                    (cx - h * 0.52, cy + h * 0.16),
                    (cx + h * 0.34, cy - h * 0.7),
                    (cx + h * 0.7, cy - h * 0.34),
                    (cx - h * 0.16, cy + h * 0.52),
                    (cx - h * 0.7, cy + h * 0.7),
                ],
                hex,
                alpha,
                sw,
            ),
            Icon::Gear => {
                let r1 = h * 0.52;
                let ring = arc_points(cx, cy, r1, 0.0, 360.0, 24);
                self.polyline(&ring, hex, alpha, sw)?;
                let inner = arc_points(cx, cy, h * 0.18, 0.0, 360.0, 12);
                self.polyline(&inner, hex, alpha, sw)?;
                for i in 0..8 {
                    let a = i as f32 * std::f32::consts::TAU / 8.0;
                    self.line(
                        cx + a.cos() * r1,
                        cy + a.sin() * r1,
                        cx + a.cos() * (r1 + h * 0.26),
                        cy + a.sin() * (r1 + h * 0.26),
                        hex,
                        alpha,
                        sw,
                    )?;
                }
                Ok(())
            }
            Icon::Cancel => {
                // X: two strokes in the same weight as the other icons.
                self.line(cx - h * 0.52, cy - h * 0.52, cx + h * 0.52, cy + h * 0.52, hex, alpha, sw)?;
                self.line(cx + h * 0.52, cy - h * 0.52, cx - h * 0.52, cy + h * 0.52, hex, alpha, sw)
            }
            Icon::Delete => {
                self.line(cx - h * 0.25, cy - h * 0.72, cx + h * 0.25, cy - h * 0.72, hex, alpha, sw)?;
                self.line(cx - h * 0.70, cy - h * 0.48, cx + h * 0.70, cy - h * 0.48, hex, alpha, sw)?;
                self.polyline(
                    &[
                        (cx - h * 0.52, cy - h * 0.48),
                        (cx - h * 0.44, cy + h * 0.72),
                        (cx + h * 0.44, cy + h * 0.72),
                        (cx + h * 0.52, cy - h * 0.48),
                    ],
                    hex,
                    alpha,
                    sw,
                )?;
                self.line(cx - h * 0.18, cy - h * 0.22, cx - h * 0.16, cy + h * 0.45, hex, alpha, sw)?;
                self.line(cx + h * 0.18, cy - h * 0.22, cx + h * 0.16, cy + h * 0.45, hex, alpha, sw)
            }
        }
    }

    fn draw_icon_button(
        &self,
        r: Rect,
        icon: Icon,
        active: bool,
        t: &Theme,
        s: f32,
        mouse: (f32, f32),
    ) -> Result<()> {
        let hov = r.contains(mouse.0, mouse.1);
        if hov {
            self.fill_round(r, RADIUS_SM * s, t.text, 0.08)?;
        }
        self.draw_icon(
            icon,
            r,
            if active || hov { t.text } else { t.secondary },
            1.0,
            s,
        )
    }

    fn draw_button(&self, r: Rect, label: &str, primary: bool, hover: bool, t: &Theme, s: f32) -> Result<()> {
        self.draw_button_rect(r, label, primary, hover, t, s)
    }

    fn draw_button_rect(&self, r: Rect, label: &str, primary: bool, hover: bool, t: &Theme, s: f32) -> Result<()> {
        if primary {
            self.fill_round(r, RADIUS_SM * s, if hover { t.accent_hover } else { t.text }, 1.0)?;
            self.text(
                label,
                r,
                FONT_ROW,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                t.bg,
                1.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
                true,
                s,
            )
        } else {
            // Quiet action: text only. A soft fill marks hover; no border.
            if hover {
                self.fill_round(r, RADIUS_SM * s, t.text, 0.07)?;
            }
            self.text(
                label,
                Rect::new(r.x + 8.0 * s, r.y, r.w - 16.0 * s, r.h),
                FONT_ROW,
                DWRITE_FONT_WEIGHT_MEDIUM,
                if hover { t.text } else { t.secondary },
                1.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
                true,
                s,
            )
        }
    }

    /// Destructive action: monochrome and inverted like a primary button,
    /// with the delete glyph so it reads as a delete action.
    fn draw_danger_button(&self, r: Rect, label: &str, hover: bool, t: &Theme, s: f32) -> Result<()> {
        self.fill_round(r, RADIUS_SM * s, if hover { t.accent_hover } else { t.text }, 1.0)?;
        let glyph = 16.0 * s;
        let gap = 6.0 * s;
        let text_w = label.chars().count() as f32 * 7.3 * s;
        let x = r.x + ((r.w - (glyph + gap + text_w)) * 0.5).max(8.0 * s);
        self.draw_icon(Icon::Delete, Rect::new(x, r.y, glyph, r.h), t.bg, 1.0, s)?;
        self.text(
            label,
            Rect::new(x + glyph + gap, r.y, text_w + 4.0 * s, r.h),
            FONT_ROW,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            t.bg,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            true,
            s,
        )
    }

    fn draw_slider(&self, r: Rect, frac: f32, enabled: bool, t: &Theme, s: f32) -> Result<()> {
        let cy = r.y + r.h * 0.5;
        let inset = 8.0 * s;
        let x0 = r.x + inset;
        let x1 = r.right() - inset;
        let th = 3.0 * s;
        let track_color = if enabled {
            mix(t.bg, t.text, 0.14)
        } else {
            mix(t.bg, t.text, 0.06)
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
        let kr = 5.5 * s;
        self.fill_circle(kx, cy, kr + 2.0 * s, t.bg, 1.0)?;
        self.fill_circle(kx, cy, kr, if enabled { t.text } else { t.dimmed }, 1.0)?;
        Ok(())
    }

    // ------------------------------------------------------------------
    // Player
    // ------------------------------------------------------------------

    fn draw_editor(&self, app: &App, l: &Layout, t: &Theme, s: f32) -> Result<()> {
        let e = &l.editor;
        let mouse = app.mouse;
        let Some(ed) = app.editor.as_ref() else {
            return Ok(());
        };
        let snap = match &app.player {
            Some(player) => player.snapshot(),
            None => crate::player::PlayerSnapshot {
                duration_secs: ed.duration,
                position_secs: 0.0,
                playing: false,
                muted: false,
                volume: 1.0,
                has_audio: false,
                audio_tracks: 0,
                audio_track: 0,
                hw_decode: false,
                finished: false,
                error: None,
            },
        };
        let fmt_time = |secs: f64| -> String {
            let total = secs.max(0.0);
            let m = (total / 60.0).floor() as i64;
            let rem = total - m as f64 * 60.0;
            format!("{m}:{rem:04.1}")
        };
        // --- Header ---
        let back_hover = e.back.contains(mouse.0, mouse.1);
        if back_hover {
            self.fill_round(e.back, 6.0 * s, t.text, 0.07)?;
        }
        self.draw_icon(
            Icon::Back,
            e.back,
            if back_hover { t.text } else { t.secondary },
            1.0,
            s,
        )?;
        let fname = ed
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Clip".into());
        self.text(
            &format!("Edit clip: {fname}"),
            e.title,
            FONT_ROW,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.secondary,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            true,
            s,
        )?;
        if ed.saving {
            // While exporting, the same slot is the cancel icon (no text).
            self.draw_icon_button(e.save, Icon::Cancel, false, t, s, mouse)?;
        } else {
            let save_hover = e.save.contains(mouse.0, mouse.1);
            self.fill_round(
                e.save,
                RADIUS_SM * s,
                if save_hover && app.mouse_pressed() {
                    mix(t.text, t.bg, 0.14)
                } else if save_hover {
                    t.accent_hover
                } else {
                    t.text
                },
                1.0,
            )?;
            self.text(
                "Save clip",
                e.save,
                FONT_ROW,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                t.bg,
                1.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
                true,
                s,
            )?;
        }
        self.text(
            "Space plays. Arrows move In and Out (Shift: 1 s).",
            e.hint,
            FONT_CAPTION,
            DWRITE_FONT_WEIGHT_NORMAL,
            t.secondary,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            true,
            s,
        )?;

        // --- Video preview ---
        self.fill_round(e.video, 8.0 * s, 0x000000, 1.0)?;
        if let Some((_, bmp)) = self.player_bitmap.as_ref() {
            let size = unsafe { bmp.GetPixelSize() };
            let (bw, bh) = (size.width.max(1) as f32, size.height.max(1) as f32);
            let v = e.video;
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
            // Preview of burned-in text/sticker at its position.
            let cx = dest.x + ed.options.pos.0.clamp(0.0, 1.0) * dest.w;
            let cy = dest.y + ed.options.pos.1.clamp(0.0, 1.0) * dest.h;
            let text_upper = ed.options.text.trim().to_ascii_uppercase();
            let has_text = !text_upper.is_empty();
            let col_hex = match ed.options.color {
                editor::TextColor::White => 0xFFFFFF,
                editor::TextColor::Black => 0x000000,
            };
            let inv_hex = match ed.options.color {
                editor::TextColor::White => 0x000000,
                editor::TextColor::Black => 0xFFFFFF,
            };
            let factor = ed.options.size.factor();
            let mut text_cy = cy;
            if ed.options.sticker != editor::Sticker::None {
                let symbol = match ed.options.sticker {
                    editor::Sticker::Circle => "○",
                    editor::Sticker::Square => "□",
                    editor::Sticker::Cross => "✚",
                    editor::Sticker::Star => "★",
                    editor::Sticker::None => "",
                };
                let sy = if has_text {
                    cy - dest.h * (7.0 * factor / 180.0) * 2.0
                } else {
                    cy
                };
                let sym_px = (dest.h * 0.16).max(10.0);
                let sym_w = sym_px * 1.6;
                let sym_rect = Rect::new(cx - sym_w * 0.5, sy - sym_px * 0.5, sym_w, sym_px);
                self.text(
                    symbol,
                    sym_rect,
                    sym_px / s,
                    DWRITE_FONT_WEIGHT_BOLD,
                    col_hex,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                    false,
                    false,
                    s,
                )?;
                text_cy = sy + dest.h * 0.10 + (7.0 * factor / 180.0) * dest.h;
            }
            if has_text {
                let font_px = (dest.h * 7.0 * factor / 180.0).clamp(8.0, 120.0);
                let rect = Rect::new(cx - dest.w * 0.45, text_cy - font_px, dest.w * 0.9, font_px * 2.0);
                for (dx, dy) in [(-1.5, 0.0), (1.5, 0.0), (0.0, -1.5), (0.0, 1.5)] {
                    let r2 = Rect::new(rect.x + dx * s, rect.y + dy * s, rect.w, rect.h);
                    self.text(
                        &text_upper,
                        r2,
                        font_px / s,
                        DWRITE_FONT_WEIGHT_BOLD,
                        inv_hex,
                        1.0,
                        DWRITE_TEXT_ALIGNMENT_CENTER,
                        false,
                        true,
                        s,
                    )?;
                }
                self.text(
                    &text_upper,
                    rect,
                    font_px / s,
                    DWRITE_FONT_WEIGHT_BOLD,
                    col_hex,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                    false,
                    true,
                    s,
                )?;
            }
            // Position marker for text/sticker when focused.
            if ed.focus_text {
                let r = Rect::new(cx - RADIUS_MD * s, cy - RADIUS_MD * s, 14.0 * s, 14.0 * s);
                self.stroke_round(r, 3.0 * s, t.text, 0.85, 1.5 * s)?;
            }
        } else {
            self.empty_state(e.video, "Loading video…", "", t, s)?;
        }

        // --- Timeline with In/Out handles ---
        let tl = e.timeline;
        self.fill_round(tl, RADIUS_SM * s, mix(t.bg, t.text, 0.07), 1.0)?;
        let dur = ed.duration.max(0.001);
        let edge = 3.0 * s;
        let track_x = tl.x + edge;
        let track_w = (tl.w - 2.0 * edge).max(1.0);
        let in_x = track_x + (ed.in_pos / dur).clamp(0.0, 1.0) as f32 * track_w;
        let out_x = track_x + (ed.out_pos / dur).clamp(0.0, 1.0) as f32 * track_w;
        self.fill_round(
            Rect::new(in_x, tl.y, (out_x - in_x).max(1.0), tl.h),
            4.0 * s,
            t.text,
            0.16,
        )?;
        for k in &ed.keyframes {
            let kx = tl.x + (*k / dur).clamp(0.0, 1.0) as f32 * tl.w;
            if kx >= tl.x && kx <= tl.right() {
                self.line(kx, tl.y + 5.0 * s, kx, tl.bottom() - 5.0 * s, t.text, 0.22, 1.0 * s)?;
            }
        }
        let play_x = tl.x + (snap.position_secs / dur).clamp(0.0, 1.0) as f32 * tl.w;
        self.line(play_x, tl.y - 3.0 * s, play_x, tl.bottom() + 3.0 * s, t.text, 0.95, 2.0 * s)?;
        for (hx, label, active) in [
            (in_x, "In", ed.handle == 0),
            (out_x, "Out", ed.handle == 1),
        ] {
            let hr = Rect::new(hx - 3.0 * s, tl.y - 3.0 * s, 6.0 * s, tl.h + 6.0 * s);
            self.fill_round(hr, 3.0 * s, t.text, if active { 1.0 } else { 0.7 })?;
            let kr = 5.5 * s;
            self.fill_circle(hx, tl.y - 3.0 * s, kr, t.text, 1.0)?;
            if active {
                self.fill_circle(hx, tl.y - 3.0 * s, kr * 0.45, t.bg, 1.0)?;
            }
            let lr = Rect::new(
                if label == "In" { hx + RADIUS_MD * s } else { hx - 39.0 * s },
                tl.bottom() + 4.0 * s,
                32.0 * s,
                14.0 * s,
            );
            self.text(
                label,
                lr,
                FONT_CAPTION,
                DWRITE_FONT_WEIGHT_MEDIUM,
                t.secondary,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                false,
                s,
            )?;
        }

        // --- Text row ---
        self.text(
            "Text",
            Rect::new(tl.x, e.text_field.y, e.text_field.x - tl.x - SPACE_2 * s, e.text_field.h),
            FONT_HELP,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.secondary,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;
        let field_hover = e.text_field.contains(mouse.0, mouse.1);
        self.fill_round(
            e.text_field,
            RADIUS_SM * s,
            mix(t.bg, t.text, if field_hover { 0.07 } else { 0.05 }),
            1.0,
        )?;
        if ed.text_active {
            self.stroke_round(e.text_field, RADIUS_SM * s, t.text, 0.65, s)?;
        }
        let field_text = if ed.text_active {
            format!("{}|", ed.options.text)
        } else {
            ed.options.text.clone()
        };
        if field_text.is_empty() {
            self.text(
                "Enter text",
                Rect::new(e.text_field.x + 12.0 * s, e.text_field.y, e.text_field.w - 24.0 * s, e.text_field.h),
                FONT_HELP,
                DWRITE_FONT_WEIGHT_NORMAL,
                t.dimmed,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                true,
                s,
            )?;
        } else {
            self.text(
                &field_text,
                Rect::new(e.text_field.x + 12.0 * s, e.text_field.y, e.text_field.w - 24.0 * s, e.text_field.h),
                FONT_HELP,
                DWRITE_FONT_WEIGHT_MEDIUM,
                t.text,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                true,
                s,
            )?;
        }
        self.draw_editor_btn("Clear", e.text_clear, false, t, s, mouse)?;
        for (sz, r) in &e.size_btns {
            self.draw_editor_btn(
                sz.label(),
                *r,
                ed.options.size == *sz,
                t,
                s,
                mouse,
            )?;
        }
        for (c, r) in &e.color_btns {
            self.draw_editor_btn(
                c.label(),
                *r,
                ed.options.color == *c,
                t,
                s,
                mouse,
            )?;
        }

        // --- Sticker row ---
        self.text(
            "Sticker",
            Rect::new(tl.x, e.sticker_btns[0].1.y, e.sticker_btns[0].1.x - tl.x - SPACE_2 * s, e.sticker_btns[0].1.h),
            FONT_HELP,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.secondary,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            false,
            s,
        )?;
        for (st, r) in &e.sticker_btns {
            self.draw_editor_btn(
                st.label(),
                *r,
                ed.options.sticker == *st,
                t,
                s,
                mouse,
            )?;
        }

        // --- Play / speed row ---
        let play_hover = e.play.contains(mouse.0, mouse.1);
        if snap.playing {
            self.fill_round(e.play, RADIUS_MD * s, t.text, 1.0)?;
        } else if play_hover {
            self.fill_round(e.play, RADIUS_MD * s, t.text, 0.10)?;
        } else {
            self.fill_round(e.play, RADIUS_MD * s, t.text, 0.06)?;
        }
        self.draw_icon(
            if snap.playing { Icon::Pause } else { Icon::Play },
            e.play,
            if snap.playing { t.bg } else { t.text },
            1.0,
            s,
        )?;
        for (sp, r) in &e.speed_btns {
            self.draw_editor_btn(sp.label(), *r, ed.options.speed == *sp, t, s, mouse)?;
        }
        let trim_label = format!(
            "{}  –  {}  ({:.1} s)",
            fmt_time(ed.in_pos),
            fmt_time(ed.out_pos),
            (ed.out_pos - ed.in_pos).max(0.0)
        );
        let speed_label = if ed.options.speed == editor::Speed::Normal {
            String::new()
        } else {
            format!("  Slow motion {}", ed.options.speed.label())
        };
        self.text(
            &format!("Trim {trim_label}{speed_label}"),
            Rect::new(
                e.speed_btns.last().map(|x| x.1.right()).unwrap_or(e.play.right()) + 12.0 * s,
                e.play.y,
                (tl.right() - (e.speed_btns.last().map(|x| x.1.right()).unwrap_or(e.play.right()) + 12.0 * s)).max(10.0),
                e.play.h,
            ),
            FONT_HELP,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.secondary,
            1.0,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            false,
            true,
            s,
        )?;

        // --- Info line: what Save clip will do ---
        let plan = editor::plan_trim(
            ed.in_pos,
            ed.out_pos,
            ed.duration,
            &ed.keyframes,
            ed.options.needs_reencode(),
        );
        let method = match plan {
            editor::TrimPlan::Remux { .. } => "copy without re-encoding",
            editor::TrimPlan::Reencode { .. } => "re-encode",
        };
        self.text(
            &format!("Saves a new file with _trim ({method}). Original stays."),
            e.info,
            FONT_HELP,
            DWRITE_FONT_WEIGHT_NORMAL,
            t.secondary,
            0.95,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            true,
            s,
        )?;
        if let Some(notice) = &ed.notice {
            self.text(
                notice,
                e.status,
                FONT_HELP,
                DWRITE_FONT_WEIGHT_MEDIUM,
                if notice.starts_with("Saved") || notice == "Saving…" {
                    t.secondary
                } else {
                    t.text
                },
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                true,
                s,
            )?;
        }
        Ok(())
    }

    fn draw_editor_btn(
        &self,
        label: &str,
        r: Rect,
        active: bool,
        t: &Theme,
        s: f32,
        mouse: (f32, f32),
    ) -> Result<()> {
        let hover = r.contains(mouse.0, mouse.1);
        if active {
            self.fill_round(r, RADIUS_SM * s, t.text, 0.12)?;
        } else if hover {
            self.fill_round(r, RADIUS_SM * s, t.text, 0.06)?;
        }
        self.text(
            label,
            r,
            FONT_BODY,
            if active {
                DWRITE_FONT_WEIGHT_SEMI_BOLD
            } else {
                DWRITE_FONT_WEIGHT_MEDIUM
            },
            if active || hover { t.text } else { t.secondary },
            1.0,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            false,
            true,
            s,
        )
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
                muted: false,
                volume: 1.0,
                has_audio: false,
                audio_tracks: 0,
                audio_track: 0,
                hw_decode: false,
                finished: false,
                error: Some("No clip open".to_string()),
            },
        };
        let clip = app.current_clip();
        let fav = clip.is_some_and(|c| app.clip_favorite(c));
        let is_photo = app.photo.is_some();

        // Header
        let back_hover = p.back.contains(mouse.0, mouse.1);
        if back_hover {
            self.fill_round(p.back, 6.0 * s, t.text, 0.07)?;
        }
        self.draw_icon(
            Icon::Back,
            p.back,
            if back_hover { t.text } else { t.secondary },
            1.0,
            s,
        )?;
        let title = clip.map(|c| c.file_name.clone()).unwrap_or_else(|| "Clip".to_string());
        self.text(
            &title,
            p.title,
            FONT_ROW,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.secondary,
            1.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
            true,
            s,
        )?;
        // Small "no audio" hint, photo meta and tags as subtle gray chips.
        let px = move |v: f32| v * s;
        let mut tx = p.tags.x;
        if is_photo {
            if let Some(c) = clip {
                let meta = format!(
                    "{}, {}",
                    format_date_time(c.modified),
                    crate::storage::format_bytes(c.size_bytes)
                );
                self.text(
                    &meta,
                    Rect::new(p.tags.x, p.tags.y, px(260.0), p.tags.h),
                    FONT_HELP,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    t.secondary,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    false,
                    true,
                    s,
                )?;
            }
            tx = p.tags.x + px(268.0);
        } else if !snap.has_audio {
            let label = "no audio";
            let tw = px(16.0) + label.chars().count() as f32 * px(6.0);
            let r = Rect::new(tx, p.tags.y, tw, p.tags.h);
            self.fill_round(r, 11.0 * s, t.line, 1.0)?;
            self.text(
                label,
                r,
                FONT_CAPTION,
                DWRITE_FONT_WEIGHT_MEDIUM,
                t.secondary,
                1.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
                true,
                s,
            )?;
            tx += tw + SPACE_1 * s;
        }
        if let Some(c) = clip {
            let tags = app.clip_tags(&c.path);
            for tag in tags.iter().take(12) {
                let tw = px(16.0) + tag.chars().count() as f32 * px(6.0);
                if tx + tw > p.tags.right() {
                    break;
                }
                let r = Rect::new(tx, p.tags.y, tw, p.tags.h);
                self.fill_round(r, RADIUS_SM * s, t.text, 0.06)?;
                self.text(
                    tag,
                    r,
                    FONT_CAPTION,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    t.secondary,
                    1.0,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                    false,
                    true,
                    s,
                )?;
                tx += tw + SPACE_1 * s;
            }
        }
        if !is_photo {
            self.draw_icon_button(p.edit, Icon::Edit, false, t, s, mouse)?;
        }
        let star_hover = p.star.contains(mouse.0, mouse.1);
        if star_hover {
            self.fill_round(p.star, 6.0 * s, t.text, 0.07)?;
        }
        self.text(
            if fav { "★" } else { "☆" },
            p.star,
            FONT_ROW,
            DWRITE_FONT_WEIGHT_NORMAL,
            if fav || star_hover { t.text } else { t.secondary },
            1.0,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            false,
            false,
            s,
        )?;
        let share_open = app.share_menu.is_some();
        if share_open {
            self.fill_round(p.share, RADIUS_SM * s, t.text, 0.08)?;
        }
        self.draw_icon(
            Icon::Share,
            p.share,
            if share_open || p.share.contains(mouse.0, mouse.1) { t.text } else { t.secondary },
            1.0,
            s,
        )?;
        self.draw_icon_button(p.folder, Icon::Folder, false, t, s, mouse)?;
        self.draw_icon_button(p.fullscreen, Icon::Fullscreen, false, t, s, mouse)?;
        self.draw_icon_button(p.delete, Icon::Delete, false, t, s, mouse)?;

        // Big picture area (video frame or photo, fitted to the area).
        self.fill_round(p.video, 8.0 * s, 0x000000, 1.0)?;
        let shown_bmp = if is_photo {
            self.photo_bitmap.as_ref().map(|(_, bmp)| bmp)
        } else {
            self.player_bitmap.as_ref().map(|(_, bmp)| bmp)
        };
        if let Some(bmp) = shown_bmp {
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
        } else if snap.error.as_deref() == Some("No clip open") {
            self.empty_state(p.video, "No clip open", "Choose a clip in the library.", t, s)?;
        } else if snap.error.is_some() {
            self.empty_state(
                p.video,
                "Could not play this clip",
                "The file may be damaged or unsupported.",
                t,
                s,
            )?;
        } else {
            self.empty_state(p.video, "Loading…", "", t, s)?;
        }

        if is_photo {
            // Photo controls: previous/next image and a short key hint.
            let list = app.photo_list();
            let cur = app.photo.as_ref().map(|ph| ph.path.clone());
            let pos = cur
                .as_ref()
                .and_then(|c| list.iter().position(|p| p == c))
                .map(|i| i + 1)
                .unwrap_or(1);
            let info = format!("{} of {}", pos, list.len().max(1));
            self.text(
                &info,
                p.photo_info,
                FONT_BODY,
                DWRITE_FONT_WEIGHT_MEDIUM,
                t.secondary,
                1.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                false,
                s,
            )?;
            for (r, icon, enabled) in [
                (p.prev, Icon::Prev, pos > 1),
                (p.next, Icon::Next, pos < list.len()),
            ] {
                let hov = enabled && r.contains(mouse.0, mouse.1);
                if hov {
                    self.fill_round(r, RADIUS_MD * s, t.text, 0.07)?;
                }
                self.draw_icon(
                    icon,
                    r,
                    if !enabled { t.dimmed } else if hov { t.text } else { t.secondary },
                    1.0,
                    s,
                )?;
            }
            let photo_hint = if list.len() <= 1 {
                "Esc closes. F11 fullscreen.".to_string()
            } else if pos >= list.len() {
                "Last image. Esc closes. ← previous. F11 fullscreen.".to_string()
            } else if pos <= 1 {
                "First image. Esc closes. → next. F11 fullscreen.".to_string()
            } else {
                "Esc closes. ← / → previous / next. F11 fullscreen.".to_string()
            };
            self.text(
                &photo_hint,
                Rect::new(
                    px(20.0),
                    p.prev.y - px(26.0),
                    (app.client_w - px(40.0)).max(10.0),
                    px(18.0),
                ),
                FONT_HELP,
                DWRITE_FONT_WEIGHT_NORMAL,
                t.dimmed,
                1.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
                true,
                s,
            )?;
            return Ok(());
        }

        // Controls: play/pause, -5 s, +5 s, timeline, time, mute
        let play_hover = p.play.contains(mouse.0, mouse.1);
        self.fill_round(
            p.play,
            RADIUS_MD * s,
            if play_hover && app.mouse_pressed() {
                mix(t.text, t.bg, 0.14)
            } else if play_hover {
                t.accent_hover
            } else {
                t.text
            },
            1.0,
        )?;
        self.draw_icon(
            if snap.playing {
                Icon::Pause
            } else if snap.finished {
                Icon::Replay
            } else {
                Icon::Play
            },
            p.play,
            t.bg,
            1.0,
            s,
        )?;
        for (r, icon) in [(p.minus5, Icon::Back5), (p.plus5, Icon::Plus5)] {
            let hov = r.contains(mouse.0, mouse.1);
            if hov {
                self.fill_round(r, RADIUS_MD * s, t.text, 0.07)?;
            }
            self.draw_icon(
                icon,
                r,
                if hov { t.text } else { t.secondary },
                1.0,
                s,
            )?;
        }

        // While the user drags the timeline, the handle and the time follow
        // the mouse as a preview; the snapshot position is ignored.
        let frac = if let Some(f) = app.timeline_drag {
            f.clamp(0.0, 1.0)
        } else if snap.duration_secs > 0.0 {
            (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let shown_secs = if let Some(f) = app.timeline_drag {
            (f as f64 * snap.duration_secs).clamp(0.0, snap.duration_secs)
        } else {
            snap.position_secs
        };
        let tl = p.timeline;
        let cy = tl.y + tl.h * 0.5;
        let x0 = tl.x + 6.0 * s;
        let x1 = tl.right() - 6.0 * s;
        let th = 3.0 * s;
        self.fill_round(
            Rect::new(x0, cy - th * 0.5, (x1 - x0).max(1.0), th),
            th * 0.5,
            mix(t.bg, t.text, 0.14),
            1.0,
        )?;
        let kx = x0 + frac * (x1 - x0).max(1.0);
        self.fill_round(Rect::new(x0, cy - th * 0.5, (kx - x0).max(0.0), th), th * 0.5, t.text, 1.0)?;
        self.fill_circle(kx, cy, 5.5 * s, t.text, 1.0)?;

        if app.timeline_drag.is_some() && snap.duration_secs > 0.0 {
            // Small time bubble above the handle while dragging.
            let label = format_duration(shown_secs);
            let lw = 18.0 * s + label.chars().count() as f32 * 6.0 * s;
            let lx = (kx - lw * 0.5).clamp(tl.x, (tl.right() - lw).max(tl.x));
            let lr = Rect::new(lx, cy - 27.0 * s, lw, 18.0 * s);
            self.fill_round(lr, 6.0 * s, t.text, 1.0)?;
            self.text(
                &label,
                lr,
                FONT_CAPTION,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                t.bg,
                1.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
                true,
                s,
            )?;
        }

        let time_text = format!(
            "{} / {}",
            format_duration(shown_secs),
            format_duration(snap.duration_secs)
        );
        self.text(
            &time_text,
            p.time,
            FONT_HELP,
            DWRITE_FONT_WEIGHT_NORMAL,
            t.secondary,
            1.0,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            false,
            false,
            s,
        )?;

        if snap.audio_tracks > 1 && !is_photo {
            let trk_hover = p.audio_track.contains(mouse.0, mouse.1);
            if trk_hover {
                self.fill_round(p.audio_track, RADIUS_SM * s, t.text, 0.07)?;
            }
            let label = crate::player::audio_track_label(snap.audio_track);
            self.text(
                label,
                p.audio_track,
                FONT_HELP,
                DWRITE_FONT_WEIGHT_MEDIUM,
                if trk_hover { t.text } else { t.secondary },
                1.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
                true,
                s,
            )?;
        }

        let volume_open = app.volume_bar_open() && snap.has_audio && !is_photo;
        let mute_hover = p.mute.contains(mouse.0, mouse.1)
            || (volume_open && p.volume.contains(mouse.0, mouse.1));
        if mute_hover {
            self.fill_round(p.mute, RADIUS_SM * s, t.text, 0.07)?;
        }
        let mute_icon = if !snap.has_audio || snap.muted {
            Icon::VolumeOff
        } else if snap.volume < 0.5 {
            Icon::VolumeLow
        } else {
            Icon::VolumeOn
        };
        let mute_color = if !snap.has_audio {
            t.dimmed
        } else if mute_hover {
            t.text
        } else {
            t.secondary
        };
        self.draw_icon(mute_icon, p.mute, mute_color, 1.0, s)?;
        if volume_open {
            self.draw_volume_bar(p, snap.volume, t, s)?;
        }
        Ok(())
    }

    /// Compact vertical volume bar above the mute icon: one quiet surface,
    /// a thin track and a knob. No text, no tooltip, theme colours only.
    fn draw_volume_bar(
        &self,
        p: &PlayerLayout,
        level: f32,
        t: &Theme,
        s: f32,
    ) -> Result<()> {
        let r = p.volume;
        self.surface(r, RADIUS_MD, t, s)?;
        let (top, bottom) = volume_track_bounds(r, s);
        let cx = r.x + r.w * 0.5;
        let th = 3.0 * s;
        let track_color = mix(t.bg, t.text, 0.14);
        self.fill_round(
            Rect::new(cx - th * 0.5, top, th, (bottom - top).max(1.0)),
            th * 0.5,
            track_color,
            1.0,
        )?;
        let ky = volume_knob_y(r, s, level);
        let fill_top = ky.min(bottom);
        let fill_h = (bottom - fill_top).max(0.0);
        if fill_h > 0.0 {
            self.fill_round(
                Rect::new(cx - th * 0.5, fill_top, th, fill_h),
                th * 0.5,
                t.text,
                1.0,
            )?;
        }
        self.fill_circle(cx, ky, 5.0 * s, t.text, 1.0)?;
        Ok(())
    }

    /// Calm centered empty state: a quiet title and an optional one-line hint.
    fn empty_state(&self, area: Rect, title: &str, hint: &str, t: &Theme, s: f32) -> Result<()> {
        let title_y = area.y + area.h * 0.5 - 32.0 * s;
        self.text(
            title,
            Rect::new(area.x, title_y, area.w, 24.0 * s),
            FONT_ROW,
            DWRITE_FONT_WEIGHT_MEDIUM,
            t.secondary,
            1.0,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            false,
            true,
            s,
        )?;
        if !hint.is_empty() {
            self.text(
                hint,
                Rect::new(area.x, title_y + 28.0 * s, area.w, 20.0 * s),
                FONT_HELP,
                DWRITE_FONT_WEIGHT_NORMAL,
                t.dimmed,
                1.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
                true,
                s,
            )?;
        }
        Ok(())
    }

    fn draw_popup(&self, popup: &super::Popup, t: &Theme, s: f32, app: &App) -> Result<()> {
        self.surface(popup.panel, RADIUS_MD, t, s)?;
        let mouse = app.mouse;
        for (rect, label, _value, selected) in &popup.items {
            let hovered = rect.contains(mouse.0, mouse.1);
            if hovered {
                self.fill_round(*rect, RADIUS_SM * s, t.text, 0.08)?;
            }
            self.text(
                label,
                Rect::new(rect.x + 12.0 * s, rect.y, rect.w - 24.0 * s, rect.h),
                FONT_ROW,
                if *selected {
                    DWRITE_FONT_WEIGHT_SEMI_BOLD
                } else {
                    DWRITE_FONT_WEIGHT_NORMAL
                },
                if *selected { t.text } else { t.secondary },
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
// Small helpers
// ----------------------------------------------------------------------

    #[derive(Clone, Copy)]
enum Icon {
    Cancel,
    Play,
    Pause,
    Replay,
    Back5,
    Plus5,
    VolumeOn,
    VolumeLow,
    VolumeOff,
    Prev,
    Next,
    Fullscreen,
    Back,
    Folder,
    Edit,
    Delete,
    Gear,
    Share,
}

fn arc_points(cx: f32, cy: f32, r: f32, a0_deg: f32, a1_deg: f32, n: usize) -> Vec<(f32, f32)> {
    let mut out = Vec::with_capacity(n + 1);
    for i in 0..=n {
        let t = i as f32 / n as f32;
        let a = (a0_deg + (a1_deg - a0_deg) * t).to_radians();
        out.push((cx + r * a.cos(), cy + r * a.sin()));
    }
    out
}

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

mod log {
    pub fn draw_error(e: &anyhow::Error) {
        crate::log::warn(&format!("Drawing failed: {e:#}"));
    }
}
