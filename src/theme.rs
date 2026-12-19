//! Monochromes Farbschema (Dark/Light) nach Windows-Theme.
//!
//! Kein Toggle in der App: `detect()` liest `AppsUseLightTheme` aus der
//! Registry. Die UI fragt das Theme periodisch und bei WM_SETTINGCHANGE neu ab.

use windows::core::w;
use windows::Win32::Foundation::{BOOL, HWND, WIN32_ERROR};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE,
};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub dark: bool,
    /// Fensterhintergrund.
    pub bg: u32,
    /// Haupttext.
    pub text: u32,
    /// Sekundaerer Text.
    pub secondary: u32,
    /// Gedimmter Text (Hinweise, deaktiviert).
    pub dimmed: u32,
    /// Linien und gefuellte Flaechen (z. B. Popup, Slider-Schiene).
    pub line: u32,
    /// Etwas hellere/dunklere Stufe des Haupttexts fuer Hover auf dem Clip-Button.
    pub accent_hover: u32,
}

impl Theme {
    pub fn dark() -> Self {
        Self {
            dark: true,
            bg: 0x0e0e0e,
            text: 0xe9e9e9,
            secondary: 0x8a8a8a,
            dimmed: 0x6f6f6f,
            line: 0x2c2c2c,
            accent_hover: 0xcfcfcf,
        }
    }

    pub fn light() -> Self {
        Self {
            dark: false,
            bg: 0xf4f4f2,
            text: 0x141414,
            secondary: 0x5f5f5f,
            dimmed: 0x8c8c88,
            line: 0xdcdcda,
            accent_hover: 0x2e2e2e,
        }
    }

    pub fn detect() -> Self {
        if is_light_theme() {
            Self::light()
        } else {
            Self::dark()
        }
    }

    /// Setzt die Titelleiste passend zum Theme (Win10 20H1+ / Win11).
    /// Aeltere Windows-10-Builds ignorieren die dunkle Titelleiste einfach.
    pub fn apply_titlebar(&self, hwnd: HWND) {
        unsafe {
            let dark: BOOL = BOOL(self.dark as i32);
            let r = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark as *const BOOL as *const core::ffi::c_void,
                std::mem::size_of::<BOOL>() as u32,
            );
            if r.is_err() {
                // Build 18362..18985 nutzte Attribut 19.
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWINDOWATTRIBUTE(19),
                    &dark as *const BOOL as *const core::ffi::c_void,
                    std::mem::size_of::<BOOL>() as u32,
                );
            }
            let caption = colorref(self.bg);
            let text = colorref(self.text);
            let border = colorref(self.line);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_CAPTION_COLOR,
                &caption as *const u32 as *const core::ffi::c_void,
                4,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_TEXT_COLOR,
                &text as *const u32 as *const core::ffi::c_void,
                4,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                &border as *const u32 as *const core::ffi::c_void,
                4,
            );
        }
    }
}

pub fn is_light_theme() -> bool {
    let mut value: u32 = 1;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    status == WIN32_ERROR(0) && value != 0
}

/// 0xRRGGBB -> COLORREF (0x00BBGGRR).
pub fn colorref(hex: u32) -> u32 {
    let r = (hex >> 16) & 0xff;
    let g = (hex >> 8) & 0xff;
    let b = hex & 0xff;
    (b << 16) | (g << 8) | r
}
