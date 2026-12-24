//! Kleines, klick-durchlaessiges Overlay unten rechts: "Clip gespeichert".
//! Erscheint ca. 2 s, stiehlt keinen Fokus, laeuft auf dem UI-Thread.

use anyhow::{anyhow, Context, Result};
use std::mem::size_of;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateRoundRectRgn, CreateSolidBrush, DeleteObject, DrawTextW,
    EndPaint, FillRect, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, SelectObject, SetBkMode,
    SetTextColor, SetWindowRgn, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_PITCH, DT_CENTER, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HFONT,
    HGDIOBJ, MONITOR_DEFAULTTONEAREST, MONITORINFO, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowTextW, KillTimer,
    LoadCursorW, RegisterClassExW, SetLayeredWindowAttributes, SetTimer, SetWindowPos, SetWindowTextW,
    ShowWindow, GWLP_USERDATA, HWND_TOPMOST, IDC_ARROW, LWA_ALPHA,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, WM_DESTROY, WM_PAINT, WM_TIMER,
    WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};

const CLASS_NAME: PCWSTR = w!("SaintclipToast");
const TOAST_TIMER: usize = 1;
const TOAST_MS: u32 = 2000;
/// Short fade-in so the toast appears instead of popping.
const FADE_TIMER: usize = 2;
const FADE_STEP_MS: u32 = 25;
const FADE_START: u8 = 96;
const FADE_END: u8 = 242;

static TOAST_ALPHA: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(FADE_END as u32);
static TOAST_BG: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x181818);
static TOAST_BORDER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x2e2e2e);
static TOAST_TEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0xe9e9e9);

fn mix_hex(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |shift: u32| -> u32 {
        let av = ((a >> shift) & 0xff) as f32;
        let bv = ((b >> shift) & 0xff) as f32;
        ((av + (bv - av) * t).round() as u32).min(255)
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

pub struct Toast {
    hwnd: HWND,
}

impl Toast {
    pub fn new() -> Result<Self> {
        unsafe {
            let hinstance: HINSTANCE = GetModuleHandleW(None)?.into();
            let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: windows::Win32::UI::WindowsAndMessaging::WNDCLASS_STYLES(0),
                lpfnWndProc: Some(toast_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: Default::default(),
                hCursor: cursor,
                hbrBackground: Default::default(),
                lpszMenuName: PCWSTR::null(),
                lpszClassName: CLASS_NAME,
                hIconSm: Default::default(),
            };
            let _ = RegisterClassExW(&wc); // beim zweitenAufruf bereits vorhanden
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                CLASS_NAME,
                w!(""),
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                hinstance,
                None,
            )
            .context("toast window could not be created")?;
            SetLayeredWindowAttributes(hwnd, COLORREF(0), FADE_END, LWA_ALPHA)?;
            Ok(Self { hwnd })
        }
    }

    /// Folgt dem Windows-Theme: dunkle Pill im dunklen Thema, helle im hellen.
    pub fn set_theme(&mut self, theme: crate::theme::Theme) {
        let bg = mix_hex(theme.bg, theme.text, if theme.dark { 0.05 } else { 0.04 });
        let border = if theme.dark {
            mix_hex(theme.bg, theme.text, 0.14)
        } else {
            theme.line
        };
        TOAST_BG.store(bg, std::sync::atomic::Ordering::Relaxed);
        TOAST_BORDER.store(border, std::sync::atomic::Ordering::Relaxed);
        TOAST_TEXT.store(theme.text, std::sync::atomic::Ordering::Relaxed);
        if !self.hwnd.is_invalid() {
            unsafe {
                let _ = InvalidateRect(self.hwnd, None, true);
            }
        }
    }

    /// Zeigt den Hinweis fuer ca. 2 s an der gewaehlten Ecke des Arbeitsbereichs
    /// ("top_right", "top_left", "bottom_left", "bottom_right"). Fokus bleibt, wo er ist.
    pub fn show(&mut self, text: &str, position: &str) {
        if self.hwnd.is_invalid() {
            return;
        }
        unsafe {
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let _ = SetWindowTextW(self.hwnd, PCWSTR(wide.as_ptr()));
            let scale = (GetDpiForWindow(self.hwnd) as f32 / 96.0).max(1.0);
            // Long messages (e.g. "No picture: ...") get a wider two-line toast.
            let long = text.chars().count() > 30;
            let w = ((if long { 420.0 } else { 216.0 }) * scale).round() as i32;
            let h = ((if long { 64.0 } else { 44.0 }) * scale).round() as i32;
            let mut work = RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            };
            let monitor = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut mi).as_bool() {
                work = mi.rcWork;
            }
            let margin = (24.0 * scale) as i32;
            let (x, y) = match position {
                "top_right" => (work.right - w - margin, work.top + margin),
                "top_left" => (work.left + margin, work.top + margin),
                "bottom_left" => (work.left + margin, work.bottom - h - margin),
                _ => (work.right - w - margin, work.bottom - h - margin),
            };
            let radius = (8.0 * scale) as i32;
            let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, radius, radius);
            let _ = SetWindowRgn(self.hwnd, rgn, true);
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(self.hwnd, None, true);
            let _ = KillTimer(self.hwnd, TOAST_TIMER);
            SetTimer(self.hwnd, TOAST_TIMER, TOAST_MS, None);
            TOAST_ALPHA.store(FADE_START as u32, std::sync::atomic::Ordering::Relaxed);
            let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), FADE_START, LWA_ALPHA);
            let _ = KillTimer(self.hwnd, FADE_TIMER);
            SetTimer(self.hwnd, FADE_TIMER, FADE_STEP_MS, None);
        }
    }

    pub fn hide(&mut self) {
        if !self.hwnd.is_invalid() {
            unsafe {
                let _ = KillTimer(self.hwnd, TOAST_TIMER);
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }
}

impl Drop for Toast {
    fn drop(&mut self) {
        if !self.hwnd.is_invalid() {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
                self.hwnd = HWND::default();
            }
        }
    }
}

fn rgb(hex: u32) -> COLORREF {
    let r = (hex >> 16) & 0xff;
    let g = (hex >> 8) & 0xff;
    let b = hex & 0xff;
    COLORREF((b << 16) | (g << 8) | r)
}

unsafe extern "system" fn toast_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TIMER if wparam.0 == TOAST_TIMER => {
            let _ = KillTimer(hwnd, TOAST_TIMER);
            let _ = KillTimer(hwnd, FADE_TIMER);
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == FADE_TIMER => {
            let now = TOAST_ALPHA.load(std::sync::atomic::Ordering::Relaxed);
            let next = (now + 26).min(FADE_END as u32);
            TOAST_ALPHA.store(next, std::sync::atomic::Ordering::Relaxed);
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), next as u8, LWA_ALPHA);
            if next >= FADE_END as u32 {
                let _ = KillTimer(hwnd, FADE_TIMER);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let scale = (GetDpiForWindow(hwnd) as f32 / 96.0).max(1.0);
            let bg_hex = TOAST_BG.load(std::sync::atomic::Ordering::Relaxed);
            let border_hex = TOAST_BORDER.load(std::sync::atomic::Ordering::Relaxed);
            let text_hex = TOAST_TEXT.load(std::sync::atomic::Ordering::Relaxed);
            let bg = CreateSolidBrush(rgb(bg_hex));
            FillRect(hdc, &rc, bg);
            let _ = DeleteObject(bg);

            // Dezente Kontur innerhalb der abgerundeten Fensterform.
            let inset = (0.5 * scale).round() as i32;
            let pen = CreatePen(PS_SOLID, 1, rgb(border_hex));
            let old_pen = SelectObject(hdc, pen);
            let null_brush = windows::Win32::Graphics::Gdi::GetStockObject(
                windows::Win32::Graphics::Gdi::NULL_BRUSH,
            );
            let old_brush = SelectObject(hdc, null_brush);
            let _ = windows::Win32::Graphics::Gdi::RoundRect(
                hdc,
                rc.left + inset,
                rc.top + inset,
                rc.right - inset,
                rc.bottom - inset,
                (8.0 * scale) as i32,
                (8.0 * scale) as i32,
            );
            SelectObject(hdc, old_brush);
            SelectObject(hdc, old_pen);
            let _ = DeleteObject(pen);

            let mut buf = [0u16; 256];
            let len = GetWindowTextW(hwnd, &mut buf).max(0) as usize;
            let text = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            let font: HFONT = CreateFontW(
                -((12.5 * scale).round() as i32),
                0,
                0,
                0,
                600,
                0,
                0,
                0,
                DEFAULT_CHARSET.0 as u32,
                OUT_DEFAULT_PRECIS.0 as u32,
                CLIP_DEFAULT_PRECIS.0 as u32,
                CLEARTYPE_QUALITY.0 as u32,
                DEFAULT_PITCH.0 as u32,
                w!("Segoe UI"),
            );
            let old_font: HGDIOBJ = SelectObject(hdc, font);
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, rgb(text_hex));
            let pad = (16.0 * scale) as i32;
            let mut text_rc = RECT {
                left: rc.left + pad,
                top: rc.top,
                right: rc.right - pad,
                bottom: rc.bottom,
            };
            if !wide.is_empty() {
                let flags = if text.chars().count() > 30 {
                    DT_CENTER | DT_VCENTER | DT_NOPREFIX | windows::Win32::Graphics::Gdi::DT_WORDBREAK
                } else {
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS
                };
                DrawTextW(hdc, &mut wide, &mut text_rc, flags);
            }
            SelectObject(hdc, old_font);
            let _ = DeleteObject(font);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn _assert_used(_: HINSTANCE, _: isize) {
    let _ = GWLP_USERDATA;
    let _ = anyhow!("");
}
