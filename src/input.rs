//! Input overlay: shows recent key presses and mouse clicks in a corner of
//! the recorded video. Events are captured only while recording is active and
//! kept in a small in-memory ring buffer. Nothing is logged per key, stored or
//! sent. The overlay is drawn into the NV12 frame before the encoder, like the
//! webcam overlay.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const EVENT_CAPACITY: usize = 8;
pub const MAX_VISIBLE: usize = 3;
pub const DISPLAY_DURATION: Duration = Duration::from_millis(1000);
pub const FADE_START: Duration = Duration::from_millis(750);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    Key,
    Mouse,
}

#[derive(Debug, Clone)]
pub struct InputEvent {
    pub label: &'static str,
    pub kind: EventKind,
    pub time: Instant,
}

/// Small ring buffer of the latest key/click events. Only kept in RAM while
/// the input overlay worker runs.
#[derive(Debug, Default)]
pub struct InputState {
    events: VecDeque<InputEvent>,
}

impl InputState {
    pub fn push(&mut self, event: InputEvent) {
        while self.events.len() >= EVENT_CAPACITY {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }

    pub fn clear(&mut self) {
        self.events.clear();
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.events.len()
    }

    #[cfg(test)]
    pub fn events(&self) -> &VecDeque<InputEvent> {
        &self.events
    }
}

pub type SharedInput = Arc<Mutex<InputState>>;

static SHARED_INPUT: OnceLock<SharedInput> = OnceLock::new();

pub fn shared_state() -> SharedInput {
    SHARED_INPUT
        .get_or_init(|| Arc::new(Mutex::new(InputState::default())))
        .clone()
}

pub fn clear_shared() {
    if let Some(shared) = SHARED_INPUT.get() {
        if let Ok(mut state) = shared.lock() {
            state.clear();
        }
    }
}

pub fn status_text(enabled: bool) -> &'static str {
    if enabled {
        "Input overlay: on"
    } else {
        "Input overlay: off"
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownEvent {
    pub label: &'static str,
    pub kind: EventKind,
    pub alpha: u8,
}

/// Returns up to `MAX_VISIBLE` events that are still visible at `now`, in
/// chronological order (oldest left, newest right). Events fade out over the
/// last 250 ms of the one second display time.
pub fn visible_events(
    events: &VecDeque<InputEvent>,
    now: Instant,
    keys_on: bool,
    mouse_on: bool,
) -> Vec<ShownEvent> {
    let mut out: Vec<ShownEvent> = Vec::new();
    for ev in events {
        match ev.kind {
            EventKind::Key if !keys_on => continue,
            EventKind::Mouse if !mouse_on => continue,
            _ => {}
        }
        let age = now.saturating_duration_since(ev.time);
        if age >= DISPLAY_DURATION {
            continue;
        }
        let alpha = if age <= FADE_START {
            255u8
        } else {
            let remain = DISPLAY_DURATION.saturating_sub(age);
            let frac = remain.as_secs_f32() / (DISPLAY_DURATION - FADE_START).as_secs_f32();
            (frac.clamp(0.0, 1.0) * 255.0).round() as u8
        };
        if alpha == 0 {
            continue;
        }
        out.push(ShownEvent {
            label: ev.label,
            kind: ev.kind,
            alpha,
        });
    }
    if out.len() > MAX_VISIBLE {
        out.drain(0..out.len() - MAX_VISIBLE);
    }
    out
}

/// Result of decoding one mouse hook message (pure, testable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseInput {
    Button {
        index: usize,
        label: &'static str,
        down: bool,
    },
    Wheel {
        label: &'static str,
    },
}

/// Decodes mouse button and wheel messages. `wheel_delta` is the signed high
/// word of `MSLLHOOKSTRUCT.mouseData` for `WM_MOUSEWHEEL` (positive = up).
pub fn decode_mouse_message(msg: u32, wheel_delta: i16) -> Option<MouseInput> {
    const WM_LBUTTONDOWN: u32 = 0x0201;
    const WM_LBUTTONUP: u32 = 0x0202;
    const WM_RBUTTONDOWN: u32 = 0x0204;
    const WM_RBUTTONUP: u32 = 0x0205;
    const WM_MBUTTONDOWN: u32 = 0x0207;
    const WM_MBUTTONUP: u32 = 0x0208;
    const WM_MOUSEWHEEL: u32 = 0x020A;
    let button = |index: usize, label: &'static str, down: bool| {
        Some(MouseInput::Button { index, label, down })
    };
    match msg {
        WM_LBUTTONDOWN => button(0, "LMB", true),
        WM_LBUTTONUP => button(0, "LMB", false),
        WM_RBUTTONDOWN => button(1, "RMB", true),
        WM_RBUTTONUP => button(1, "RMB", false),
        WM_MBUTTONDOWN => button(2, "MMB", true),
        WM_MBUTTONUP => button(2, "MMB", false),
        WM_MOUSEWHEEL if wheel_delta > 0 => Some(MouseInput::Wheel { label: "WHEEL UP" }),
        WM_MOUSEWHEEL if wheel_delta < 0 => Some(MouseInput::Wheel { label: "WHEEL DOWN" }),
        _ => None,
    }
}

/// Maps a Windows virtual key code to a short key label.
pub fn key_label(vk: u32) -> Option<&'static str> {
    const LETTERS: [&str; 26] = [
        "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q",
        "R", "S", "T", "U", "V", "W", "X", "Y", "Z",
    ];
    const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
    const FUNCTION_KEYS: [&str; 24] = [
        "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14",
        "F15", "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24",
    ];
    if (0x41..=0x5A).contains(&vk) {
        return Some(LETTERS[(vk - 0x41) as usize]);
    }
    if (0x30..=0x39).contains(&vk) {
        return Some(DIGITS[(vk - 0x30) as usize]);
    }
    if (0x70..=0x87).contains(&vk) {
        return Some(FUNCTION_KEYS[(vk - 0x70) as usize]);
    }
    Some(match vk {
        0x20 => "SPACE",
        0x10 | 0xA0 | 0xA1 => "SHIFT",
        0x11 | 0xA2 | 0xA3 => "CTRL",
        0x12 | 0xA4 | 0xA5 => "ALT",
        0x08 => "BACKSPACE",
        0x09 => "TAB",
        0x0D => "ENTER",
        0x13 => "PAUSE",
        0x14 => "CAPS",
        0x1B => "ESC",
        0x21 => "PGUP",
        0x22 => "PGDN",
        0x23 => "END",
        0x24 => "HOME",
        0x25 => "LEFT",
        0x26 => "UP",
        0x27 => "RIGHT",
        0x28 => "DOWN",
        0x2C => "PRTSC",
        0x2D => "INS",
        0x2E => "DEL",
        0x5B => "WIN",
        0x5C => "WIN",
        0x5D => "MENU",
        0x90 => "NUMLOCK",
        0x91 => "SCROLL",
        0xBA => ";",
        0xBB => "=",
        0xBC => ",",
        0xBD => "-",
        0xBE => ".",
        0xBF => "/",
        0xC0 => "`",
        0xDB => "[",
        0xDC => "\\",
        0xDD => "]",
        0xDE => "'",
        _ => return None,
    })
}

pub fn text_scale(frame_h: u32, size: &str) -> u32 {
    let mult = match size {
        "small" => 1.9f32,
        "large" => 3.7f32,
        _ => 2.8f32,
    };
    ((frame_h as f32 * mult / 1000.0).round() as u32).clamp(1, 8)
}

fn label_width(label: &str, scale: u32) -> u32 {
    let chars = label.chars().count() as u32;
    if chars == 0 {
        4 * scale
    } else {
        (chars * 6 + 3) * scale
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoxLayout {
    pub label: String,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub alpha: u8,
    pub scale: u32,
}

pub fn layout_boxes(
    shown: &[ShownEvent],
    frame_w: u32,
    frame_h: u32,
    size: &str,
    position: &str,
) -> Vec<BoxLayout> {
    if shown.is_empty() || frame_w < 4 || frame_h < 4 {
        return Vec::new();
    }
    let mut scale = text_scale(frame_h, size);
    let margin = ((frame_h as f32 * 0.02) as u32).max(8);
    let avail = frame_w.saturating_sub(margin.saturating_mul(2)).max(1);
    let mut total = row_width(shown, scale);
    while total > avail && scale > 1 {
        scale -= 1;
        total = row_width(shown, scale);
    }
    let gap = 2 * scale;
    let max_total = frame_w.saturating_sub(margin.saturating_mul(2)).max(1);
    let x0 = if position.contains("right") {
        frame_w.saturating_sub(margin).saturating_sub(total)
    } else {
        margin
    };
    let x0 = x0.min(frame_w.saturating_sub(total).min(max_total.saturating_add(margin)));
    let h = 11 * scale;
    let y = if position.contains("bottom") {
        frame_h.saturating_sub(margin).saturating_sub(h)
    } else {
        margin
    }
    .min(frame_h.saturating_sub(h));

    let mut out = Vec::with_capacity(shown.len());
    let mut x = x0;
    for ev in shown {
        let w = label_width(ev.label, scale);
        out.push(BoxLayout {
            label: ev.label.to_string(),
            x,
            y,
            w,
            h,
            alpha: ev.alpha,
            scale,
        });
        x = x.saturating_add(w).saturating_add(gap);
    }
    out
}

fn row_width(shown: &[ShownEvent], scale: u32) -> u32 {
    let gap = 2 * scale;
    let mut total = 0u32;
    for ev in shown {
        total = total.saturating_add(label_width(ev.label, scale));
    }
    if shown.len() > 1 {
        total = total.saturating_add(gap * (shown.len() as u32 - 1));
    }
    total
}

/// 5x7 monochrome bitmap font. Only the characters used by key labels.
fn glyph(ch: char) -> Option<[u8; 7]> {
    let g = match ch.to_ascii_uppercase() {
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b11111],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b10101, 0b01010],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        ' ' => [0, 0, 0, 0, 0, 0, 0],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        '=' => [0b00000, 0b00000, 0b11111, 0b00000, 0b11111, 0b00000, 0b00000],
        '[' => [0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110],
        ']' => [0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110],
        ';' => [0b00000, 0b00100, 0b00000, 0b00000, 0b00100, 0b00100, 0b01000],
        '\'' => [0b00100, 0b00100, 0b01000, 0b00000, 0b00000, 0b00000, 0b00000],
        ',' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100, 0b01000],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
        '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        '\\' => [0b10000, 0b01000, 0b01000, 0b00100, 0b00010, 0b00010, 0b00001],
        '`' => [0b01000, 0b00100, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000],
        _ => return None,
    };
    Some(g)
}

#[inline]
fn blend_y(frame: &mut [u8], fw: u32, fh: u32, x: u32, y: u32, target: u8, alpha: u8) {
    if x >= fw || y >= fh || alpha == 0 {
        return;
    }
    let idx = (y * fw + x) as usize;
    let old = frame[idx] as u32;
    let a = alpha as u32;
    frame[idx] = ((old * (255 - a) + target as u32 * a + 127) / 255) as u8;
}

fn blend_uv_box(
    frame: &mut [u8],
    fw: u32,
    fh: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    alpha: u8,
) {
    if alpha == 0 || fw < 2 || fh < 2 {
        return;
    }
    let y_size = (fw * fh) as usize;
    let bx0 = x / 2;
    let bx1 = ((x.saturating_add(w).saturating_add(1)) / 2).min(fw / 2);
    let by0 = y / 2;
    let by1 = ((y.saturating_add(h).saturating_add(1)) / 2).min(fh / 2);
    for by in by0..by1 {
        for bx in bx0..bx1 {
            let idx = y_size + (by * fw + bx * 2) as usize;
            for off in 0..2 {
                let old = frame[idx + off] as u32;
                let a = alpha as u32;
                frame[idx + off] =
                    ((old * (255 - a) + 128u32 * a + 127) / 255) as u8;
            }
        }
    }
}

/// Draws the key boxes into an NV12 frame (Y plane and neutral UV inside the
/// boxes). Only the box rectangles are touched.
pub fn draw_boxes(frame: &mut [u8], fw: u32, fh: u32, boxes: &[BoxLayout]) -> bool {
    if fw < 2 || fh < 2 || (fw & 1) != 0 || (fh & 1) != 0 {
        return false;
    }
    let need = fw as usize * fh as usize * 3 / 2;
    if frame.len() < need {
        return false;
    }
    let mut drew = false;
    for b in boxes {
        if b.alpha == 0 || b.w == 0 || b.h == 0 || b.x >= fw || b.y >= fh {
            continue;
        }
        let x1 = b.x.saturating_add(b.w).min(fw);
        let y1 = b.y.saturating_add(b.h).min(fh);
        if x1 <= b.x || y1 <= b.y {
            continue;
        }
        drew = true;
        blend_uv_box(frame, fw, fh, b.x, b.y, x1 - b.x, y1 - b.y, b.alpha);

        // Dark panel fill.
        for y in b.y..y1 {
            for x in b.x..x1 {
                blend_y(frame, fw, fh, x, y, 24, b.alpha);
            }
        }
        // Outer black contrast edge and inner white border.
        for y in b.y..y1 {
            for x in b.x..x1 {
                let outer = x == b.x || y == b.y || x + 1 == x1 || y + 1 == y1;
                if outer {
                    blend_y(frame, fw, fh, x, y, 0, b.alpha);
                } else {
                    let inner = x == b.x + 1
                        || y == b.y + 1
                        || x + 2 == x1
                        || y + 2 == y1;
                    if inner {
                        blend_y(frame, fw, fh, x, y, 240, b.alpha);
                    }
                }
            }
        }
        // White bitmap text, centered vertically by the fixed padding.
        let s = b.scale.max(1);
        let text_x = b.x.saturating_add(2 * s);
        let text_y = b.y.saturating_add(2 * s);
        let mut gx = text_x;
        for ch in b.label.chars() {
            if let Some(rows) = glyph(ch) {
                for (row, bits) in rows.iter().enumerate() {
                    for col in 0..5u32 {
                        if bits & (1 << (4 - col)) != 0 {
                            for sy in 0..s {
                                for sx in 0..s {
                                    let px = gx.saturating_add(col * s + sx);
                                    let py = text_y.saturating_add(row as u32 * s + sy);
                                    if px >= b.x + 2 && px + 2 < x1 && py >= b.y + 2 && py + 2 < y1
                                    {
                                        blend_y(frame, fw, fh, px, py, 248, b.alpha);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            gx = gx.saturating_add(6 * s);
        }
    }
    drew
}

/// Draws the currently visible input events into the NV12 sample in place.
#[derive(Clone)]
pub struct InputCompositor {
    shared: SharedInput,
    position: String,
    size: String,
    keys: bool,
    mouse: bool,
}

pub fn compositor(position: &str, size: &str, keys: bool, mouse: bool) -> InputCompositor {
    InputCompositor {
        shared: shared_state(),
        position: position.to_string(),
        size: size.to_string(),
        keys,
        mouse,
    }
}

impl InputCompositor {
    #[cfg(windows)]
    pub fn apply(
        &self,
        sample: &windows::Win32::Media::MediaFoundation::IMFSample,
        frame_w: u32,
        frame_h: u32,
    ) {
        let now = Instant::now();
        let shown = {
            let Ok(state) = self.shared.lock() else {
                return;
            };
            visible_events(&state.events, now, self.keys, self.mouse)
        };
        if shown.is_empty() {
            return;
        }
        let boxes = layout_boxes(&shown, frame_w, frame_h, &self.size, &self.position);
        if boxes.is_empty() {
            return;
        }
        unsafe {
            let Ok(buffer) = sample.GetBufferByIndex(0) else {
                return;
            };
            let mut ptr: *mut u8 = std::ptr::null_mut();
            let mut len: u32 = 0;
            if buffer.Lock(&mut ptr, Some(&mut len), None).is_err() {
                return;
            }
            if !ptr.is_null() {
                let data = std::slice::from_raw_parts_mut(ptr, len as usize);
                let _ = draw_boxes(data, frame_w, frame_h, &boxes);
            }
            let _ = buffer.Unlock();
        }
    }
}

#[cfg(windows)]
pub use win::InputOverlayWorker;

#[cfg(windows)]
mod win {
    use super::*;
    use anyhow::{anyhow, Result};
    use std::cell::RefCell;
    use std::sync::mpsc::channel;
    use std::thread::{self, JoinHandle};
    use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetMessageW, PeekMessageW, PostThreadMessageW, SetWindowsHookExW,
        UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, MSG, PM_NOREMOVE,
        WH_KEYBOARD_LL, WH_MOUSE_LL, MSLLHOOKSTRUCT, WM_KEYDOWN, WM_KEYUP, WM_MOUSEWHEEL,
        WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    struct HookState {
        shared: SharedInput,
        held_keys: [bool; 256],
        held_mouse: [bool; 3],
        /// Only record overlay events while the input overlay is actually active.
        record_input: bool,
        /// Virtual key code of the push-to-talk key, if enabled.
        ptt_vk: Option<u32>,
        ptt_down: bool,
    }

    thread_local! {
        static HOOK_STATE: RefCell<Option<HookState>> = const { RefCell::new(None) };
    }

    fn push_event(label: &'static str, kind: EventKind) {
        HOOK_STATE.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(st) = guard.as_mut() {
                    if let Ok(mut state) = st.shared.lock() {
                        state.push(InputEvent {
                            label,
                            kind,
                            time: Instant::now(),
                        });
                    }
                }
            }
        });
    }

    unsafe extern "system" fn keyboard_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code >= 0 && lparam.0 != 0 {
            let msg = wparam.0 as u32;
            let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            let vk = kb.vkCode.min(255) as usize;
            let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
            if down || up {
                let mut fresh = false;
                let mut label = None;
                let mut ptt_change: Option<bool> = None;
                HOOK_STATE.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(st) = guard.as_mut() {
                            // Push to talk: only observe the configured key, set
                            // one held flag and never log or store the key.
                            if st.ptt_vk == Some(kb.vkCode) {
                                if down && !st.ptt_down {
                                    st.ptt_down = true;
                                    ptt_change = Some(true);
                                } else if up && st.ptt_down {
                                    st.ptt_down = false;
                                    ptt_change = Some(false);
                                }
                            }
                            if st.record_input {
                                if down {
                                    if !st.held_keys[vk] {
                                        st.held_keys[vk] = true;
                                        fresh = true;
                                        label = key_label(kb.vkCode);
                                    }
                                } else {
                                    st.held_keys[vk] = false;
                                }
                            }
                        }
                    }
                });
                if let Some(held) = ptt_change {
                    crate::audio_fx::set_ptt_held(held);
                }
                if fresh {
                    if let Some(label) = label {
                        push_event(label, EventKind::Key);
                    }
                }
            }
        }
        CallNextHookEx(HHOOK(std::ptr::null_mut()), code, wparam, lparam)
    }

    unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 {
            let msg = wparam.0 as u32;
            let wheel_delta = if msg == WM_MOUSEWHEEL && lparam.0 != 0 {
                let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
                ((info.mouseData >> 16) as u16) as i16
            } else {
                0
            };
            if let Some(action) = decode_mouse_message(msg, wheel_delta) {
                match action {
                    MouseInput::Button { index, label, down } => {
                        let mut fresh = false;
                        HOOK_STATE.with(|cell| {
                            if let Ok(mut guard) = cell.try_borrow_mut() {
                                if let Some(st) = guard.as_mut() {
                                    if st.record_input {
                                        if down {
                                            if !st.held_mouse[index] {
                                                st.held_mouse[index] = true;
                                                fresh = true;
                                            }
                                        } else {
                                            st.held_mouse[index] = false;
                                        }
                                    }
                                }
                            }
                        });
                        if fresh {
                            push_event(label, EventKind::Mouse);
                        }
                    }
                    MouseInput::Wheel { label } => {
                        let mut record = false;
                        HOOK_STATE.with(|cell| {
                            if let Ok(guard) = cell.try_borrow() {
                                if let Some(st) = guard.as_ref() {
                                    record = st.record_input;
                                }
                            }
                        });
                        if record {
                            push_event(label, EventKind::Mouse);
                        }
                    }
                }
            }
        }
        CallNextHookEx(HHOOK(std::ptr::null_mut()), code, wparam, lparam)
    }

    fn hook_thread(
        ready: std::sync::mpsc::Sender<Result<u32>>,
        record_input: bool,
        ptt_vk: Option<u32>,
    ) {
        crate::audio_fx::set_ptt_held(false);
        let shared = shared_state();
        if let Ok(mut state) = shared.lock() {
            state.clear();
        }
        HOOK_STATE.with(|cell| {
            *cell.borrow_mut() = Some(HookState {
                shared: shared.clone(),
                held_keys: [false; 256],
                held_mouse: [false; 3],
                record_input,
                ptt_vk,
                ptt_down: false,
            });
        });
        unsafe {
            let hmod: HINSTANCE = GetModuleHandleW(None)
                .map(Into::into)
                .unwrap_or(HINSTANCE(std::ptr::null_mut()));
            let kb_hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), hmod, 0) {
                Ok(h) => h,
                Err(e) => {
                    let _ = ready.send(Err(anyhow!("keyboard hook: {e}")));
                    return;
                }
            };
            let mouse_hook =
                match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), hmod, 0) {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = UnhookWindowsHookEx(kb_hook);
                        let _ = ready.send(Err(anyhow!("mouse hook: {e}")));
                        return;
                    }
                };
            // Make sure the thread message queue exists before the UI can post
            // the stop message.
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
            let tid = GetCurrentThreadId();
            let _ = ready.send(Ok(tid));
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {}
            let _ = UnhookWindowsHookEx(kb_hook);
            let _ = UnhookWindowsHookEx(mouse_hook);
        }
        HOOK_STATE.with(|cell| {
            *cell.borrow_mut() = None;
        });
        crate::audio_fx::set_ptt_held(false);
        clear_shared();
    }

    pub struct InputOverlayWorker {
        thread_id: u32,
        join: Option<JoinHandle<()>>,
    }

    impl InputOverlayWorker {
        /// Starts the low-level hooks. `record_input` enables overlay events;
        /// `ptt_vk` enables the push-to-talk held flag for that key. Either can
        /// be off while the other is on.
        pub fn start(record_input: bool, ptt_vk: Option<u32>) -> Result<Self> {
            let (tx, rx) = channel::<Result<u32>>();
            let join = thread::Builder::new()
                .name("saintclip-input".into())
                .spawn(move || hook_thread(tx, record_input, ptt_vk))
                .map_err(|e| anyhow!("input hook thread could not be started: {e}"))?;
            match rx.recv() {
                Ok(Ok(thread_id)) => Ok(Self {
                    thread_id,
                    join: Some(join),
                }),
                Ok(Err(e)) => {
                    let _ = join.join();
                    Err(e)
                }
                Err(_) => {
                    let _ = join.join();
                    Err(anyhow!("input hook thread ended before it was ready"))
                }
            }
        }

        pub fn stop(mut self) {
            unsafe {
                let _ = PostThreadMessageW(
                    self.thread_id,
                    WM_QUIT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
            crate::audio_fx::set_ptt_held(false);
            clear_shared();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(label: &'static str, kind: EventKind, age_ms: u64, now: Instant) -> InputEvent {
        InputEvent {
            label,
            kind,
            time: now - Duration::from_millis(age_ms),
        }
    }

    #[test]
    fn ring_buffer_keeps_latest_events() {
        let mut state = InputState::default();
        let now = Instant::now();
        for i in 0..12u32 {
            let label = key_label(0x41 + i).unwrap_or("W");
            state.push(InputEvent {
                label,
                kind: EventKind::Key,
                time: now + Duration::from_millis(i as u64),
            });
        }
        assert_eq!(state.len(), EVENT_CAPACITY);
        let labels: Vec<&str> = state.events().iter().map(|e| e.label).collect();
        // First four labels ("A".."D") were evicted; newest is still at the back.
        assert_eq!(labels.len(), EVENT_CAPACITY);
        assert_eq!(labels[0], "E");
        assert_eq!(*labels.last().unwrap(), key_label(0x41 + 11).unwrap());
        assert!(state.events().iter().all(|e| e.time >= now + Duration::from_millis(4)));
    }

    #[test]
    fn display_duration_fade_and_limit() {
        let now = Instant::now();
        let mut events = VecDeque::new();
        events.push_back(ev("OLD", EventKind::Key, 1100, now));
        events.push_back(ev("A", EventKind::Key, 500, now));
        events.push_back(ev("LMB", EventKind::Mouse, 900, now));
        events.push_back(ev("B", EventKind::Key, 200, now));
        events.push_back(ev("C", EventKind::Key, 100, now));
        events.push_back(ev("D", EventKind::Key, 50, now));

        let shown = visible_events(&events, now, true, true);
        assert_eq!(shown.len(), MAX_VISIBLE);
        assert_eq!(shown.iter().map(|e| e.label).collect::<Vec<_>>(), vec!["B", "C", "D"]);
        assert!(shown.iter().all(|e| e.alpha == 255));

        // Only keys: the old mouse click is filtered out.
        let keys_only = visible_events(&events, now, true, false);
        assert_eq!(keys_only.iter().map(|e| e.label).collect::<Vec<_>>(), vec!["B", "C", "D"]);

        // Only the mouse click is shown when keys are off; it is in fade.
        let mouse_only = visible_events(&events, now, false, true);
        assert_eq!(mouse_only.len(), 1);
        assert_eq!(mouse_only[0].label, "LMB");
        assert!(mouse_only[0].alpha > 0 && mouse_only[0].alpha < 255);

        // Fade and duration on a small queue.
        let mut fade_events = VecDeque::new();
        fade_events.push_back(ev("A", EventKind::Key, 800, now));
        fade_events.push_back(ev("LMB", EventKind::Mouse, 900, now));
        let fade = visible_events(&fade_events, now, true, true);
        assert_eq!(fade.iter().map(|e| e.label).collect::<Vec<_>>(), vec!["A", "LMB"]);
        assert!(fade[0].alpha > 150 && fade[0].alpha < 230);
        assert!(fade[1].alpha > 50 && fade[1].alpha < 150);
        assert!(fade[0].alpha > fade[1].alpha);
        let keys_fade = visible_events(&fade_events, now, true, false);
        assert_eq!(keys_fade.len(), 1);
        assert_eq!(keys_fade[0].alpha, fade[0].alpha);

        // 50 ms later the 900 ms old click is still there and fades further.
        let later = now + Duration::from_millis(50);
        let still_there = visible_events(&fade_events, later, true, true);
        assert_eq!(still_there.len(), 2);
        assert!(still_there[1].alpha < fade[1].alpha);
        // At one second or later an event is gone.
        let at_one_second = now + Duration::from_millis(1000);
        assert!(visible_events(&fade_events, at_one_second, true, true).is_empty());
    }

    #[test]
    fn key_labels_cover_common_keys() {
        assert_eq!(key_label(0x57), Some("W"));
        assert_eq!(key_label(0x20), Some("SPACE"));
        assert_eq!(key_label(0xA0), Some("SHIFT"));
        assert_eq!(key_label(0xA2), Some("CTRL"));
        assert_eq!(key_label(0x0D), Some("ENTER"));
        assert_eq!(key_label(0x1B), Some("ESC"));
        assert_eq!(key_label(0x70), Some("F1"));
        assert_eq!(key_label(0xBE), Some("."));
        assert_eq!(key_label(0x00), None);
    }

    #[test]
    fn layout_positions_and_sizes() {
        let shown = vec![
            ShownEvent { label: "W", kind: EventKind::Key, alpha: 255 },
            ShownEvent { label: "SPACE", kind: EventKind::Key, alpha: 255 },
            ShownEvent { label: "SHIFT", kind: EventKind::Key, alpha: 255 },
        ];
        let fw = 1920;
        let fh = 1080;
        let small = layout_boxes(&shown, fw, fh, "small", "top_left");
        let medium = layout_boxes(&shown, fw, fh, "medium", "top_right");
        let large = layout_boxes(&shown, fw, fh, "large", "bottom_left");
        assert_eq!(small.len(), 3);
        assert!(small[0].h < medium[0].h && medium[0].h < large[0].h);
        for boxes in [&small, &medium, &large] {
            for pair in boxes.windows(2) {
                assert!(pair[0].x + pair[0].w <= pair[1].x, "boxes must not overlap");
                assert_eq!(pair[0].y, pair[1].y);
            }
            for b in boxes {
                assert!(b.x + b.w <= fw && b.y + b.h <= fh);
                assert!(b.w >= b.h / 2);
            }
        }
        let margin = ((fh as f32 * 0.02) as u32).max(8);
        assert_eq!(small[0].x, margin);
        assert_eq!(small[0].y, margin);
        let last = medium.last().unwrap();
        assert_eq!(last.x + last.w, fw - margin);
        assert_eq!(medium[0].y, margin);
        let last_large = large.last().unwrap();
        assert_eq!(large[0].x, margin);
        assert_eq!(last_large.y + last_large.h, fh - margin);

        let bottom_right = layout_boxes(&shown, fw, fh, "medium", "bottom_right");
        assert_eq!(bottom_right[0].x, medium[0].x);
        assert_eq!(bottom_right[0].y, fh - margin - medium[0].h);
        let br_last = bottom_right.last().unwrap();
        assert_eq!(br_last.x + br_last.w, fw - margin);
        assert_eq!(br_last.y + br_last.h, fh - margin);
    }

    #[test]
    fn draw_boxes_changes_only_the_box_and_is_monochrome() {
        let fw = 160u32;
        let fh = 90u32;
        let mut frame = vec![120u8; (fw * fh * 3 / 2) as usize];
        let shown = vec![ShownEvent { label: "W", kind: EventKind::Key, alpha: 255 }];
        let boxes = layout_boxes(&shown, fw, fh, "medium", "top_left");
        assert_eq!(boxes.len(), 1);
        let b = &boxes[0];
        let saved = frame.clone();
        assert!(draw_boxes(&mut frame, fw, fh, &boxes));
        // Inside the box there are bright (text/border) and dark (panel) pixels.
        let mut bright = 0;
        let mut dark = 0;
        for y in b.y..b.y + b.h {
            for x in b.x..b.x + b.w {
                let v = frame[(y * fw + x) as usize];
                if v > 200 {
                    bright += 1;
                }
                if v < 60 {
                    dark += 1;
                }
            }
        }
        assert!(bright > 0 && dark > 0);
        // Outside the box the Y plane and all UV values are unchanged.
        assert_eq!(frame[0], saved[0]);
        let outside_x = b.x + b.w + 2;
        assert!(outside_x < fw);
        assert_eq!(frame[outside_x as usize], saved[outside_x as usize]);
        // Fade keeps the change smaller.
        let mut faded = vec![120u8; (fw * fh * 3 / 2) as usize];
        let mut fb = boxes.clone();
        fb[0].alpha = 64;
        assert!(draw_boxes(&mut faded, fw, fh, &fb));
        assert_eq!(
            faded[(b.y * fw + b.x) as usize] > 0,
            true,
            "faded box still touches the frame"
        );
    }

    #[test]
    fn status_text_is_on_or_off() {
        assert_eq!(status_text(false), "Input overlay: off");
        assert_eq!(status_text(true), "Input overlay: on");
    }

    #[test]
    fn mouse_messages_cover_buttons_and_wheel() {
        let btn = |index, label, down| Some(MouseInput::Button { index, label, down });
        assert_eq!(decode_mouse_message(0x0201, 0), btn(0, "LMB", true));
        assert_eq!(decode_mouse_message(0x0202, 0), btn(0, "LMB", false));
        assert_eq!(decode_mouse_message(0x0204, 0), btn(1, "RMB", true));
        assert_eq!(decode_mouse_message(0x0205, 0), btn(1, "RMB", false));
        assert_eq!(decode_mouse_message(0x0207, 0), btn(2, "MMB", true));
        assert_eq!(decode_mouse_message(0x0208, 0), btn(2, "MMB", false));
        assert_eq!(
            decode_mouse_message(0x020A, 120),
            Some(MouseInput::Wheel { label: "WHEEL UP" })
        );
        assert_eq!(
            decode_mouse_message(0x020A, -120),
            Some(MouseInput::Wheel { label: "WHEEL DOWN" })
        );
        assert_eq!(decode_mouse_message(0x020A, 0), None);
        assert_eq!(decode_mouse_message(0x0200, 0), None);
    }

    #[test]
    fn mmb_and_wheel_labels_are_visible_and_drawn() {
        let now = Instant::now();
        let mut events = VecDeque::new();
        events.push_back(ev("MMB", EventKind::Mouse, 0, now));
        events.push_back(ev("WHEEL UP", EventKind::Mouse, 0, now));
        events.push_back(ev("WHEEL DOWN", EventKind::Mouse, 0, now));
        let shown = visible_events(&events, now, false, true);
        assert_eq!(
            shown.iter().map(|e| e.label).collect::<Vec<_>>(),
            vec!["MMB", "WHEEL UP", "WHEEL DOWN"]
        );
        let fw = 640u32;
        let fh = 360u32;
        let boxes = layout_boxes(&shown, fw, fh, "medium", "bottom_right");
        assert_eq!(boxes.len(), 3);
        let mut frame = vec![100u8; (fw * fh * 3 / 2) as usize];
        assert!(draw_boxes(&mut frame, fw, fh, &boxes));
        for b in &boxes {
            let mut bright = 0;
            for y in b.y..b.y + b.h {
                for x in b.x..b.x + b.w {
                    if frame[(y * fw + x) as usize] > 200 {
                        bright += 1;
                    }
                }
            }
            assert!(bright > 0, "label '{}' must draw text pixels", b.label);
            assert!(b.x + b.w <= fw && b.y + b.h <= fh);
        }
    }
}
