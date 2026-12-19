//! Tray-Icon (Infobereich) und Kontextmenue ueber Win32 (Shell_NotifyIconW).
//! Das Icon wird zur Laufzeit als 32x32-Bitmap erzeugt (kein Ressourcen-Compiler
//! noetig); die Exe-Datei bekommt ihr Icon unter Windows ueber build.rs.

use anyhow::{anyhow, Result};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    HBITMAP,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    NOTIFY_ICON_DATA_FLAGS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyMenu, GetCursorPos, GetSystemMetrics, PostMessageW,
    SetForegroundWindow, TrackPopupMenu, HICON, ICONINFO, MF_SEPARATOR, MF_STRING, SM_CXSMICON,
    TPM_BOTTOMALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_NULL,
};

pub const WM_TRAYICON: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 1;

pub const CMD_SAVE: u32 = 1001;
pub const CMD_OPEN_FOLDER: u32 = 1002;
pub const CMD_OPEN_CONFIG: u32 = 1003;
pub const CMD_SHOW: u32 = 1004;
pub const CMD_EXIT: u32 = 1005;

const TRAY_ID: u32 = 1;

/// Erzeugt ein monochromes Icon: dunkles, abgerundetes Quadrat mit hellem
/// Ring und Punkt (Aufnahme-Symbol).
pub fn create_app_icon(size: i32) -> Result<HICON> {
    let size = size.clamp(16, 64) as u32;
    let s = size as f32;
    let mut pixels = vec![0u32; (size * size) as usize]; // 0xAARRGGBB
    let radius = s * 0.20;
    let cx = (s - 1.0) / 2.0;
    let cy = (s - 1.0) / 2.0;
    let r_outer = s * 0.31;
    let r_inner = s * 0.16;
    let r_dot = s * 0.065;
    for y in 0..size {
        for x in 0..size {
            let fx = x as f32;
            let fy = y as f32;
            // Abstand zur abgerundeten Ecke
            let dx = (fx - (radius - 0.5)).max(0.0).powi(2) + (fy - (radius - 0.5)).max(0.0).powi(2);
            let dx2 = (fx - (s - radius - 0.5)).max(0.0).powi(2) + (fy - (radius - 0.5)).max(0.0).powi(2);
            let dx3 = (fx - (radius - 0.5)).max(0.0).powi(2) + (fy - (s - radius - 0.5)).max(0.0).powi(2);
            let dx4 = (fx - (s - radius - 0.5)).max(0.0).powi(2) + (fy - (s - radius - 0.5)).max(0.0).powi(2);
            let dcorner = dx.min(dx2).min(dx3).min(dx4).sqrt();
            if dcorner > radius {
                continue; // transparent
            }
            let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            let color: u32 = if d <= r_dot {
                0xFFE9_E9E9 // heller Punkt
            } else if d <= r_inner {
                0xFF14_1414 // dunkler Kern
            } else if d <= r_outer {
                0xFFE9_E9E9 // heller Ring
            } else {
                0xFF14_1414 // dunkler Hintergrund
            };
            pixels[(y * size + x) as usize] = color;
        }
    }
    // Windows-Bitmaps erwarten BGRA in little-endian = 0xAARRGGBB als u32.
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size as i32,
            biHeight: -(size as i32), // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [windows::Win32::Graphics::Gdi::RGBQUAD::default(); 1],
    };
    unsafe {
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let color_bmp = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            .map_err(|e| anyhow!("CreateDIBSection: {e}"))?;
        if bits.is_null() {
            let _ = DeleteObject(color_bmp);
            return Err(anyhow!("CreateDIBSection lieferte keinen Speicher"));
        }
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u32, pixels.len());
        // Maske: 1 Bit, alles 0 (deckend); bei 32-Bit-Alpha nicht kritisch.
        let mask_bytes = vec![0u8; ((size as usize + 15) / 16) * 2 * size as usize];
        let mask_bmp: HBITMAP = CreateBitmap(size as i32, size as i32, 1, 1, Some(mask_bytes.as_ptr() as *const _));
        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = CreateIconIndirect(&info);
        let _ = DeleteObject(color_bmp);
        let _ = DeleteObject(mask_bmp);
        icon.map_err(|e| anyhow!("CreateIconIndirect: {e}"))
    }
}

pub struct Tray {
    hwnd: HWND,
    icon: HICON,
    icon_size: i32,
    added: bool,
}

impl Tray {
    pub fn new(hwnd: HWND) -> Result<Self> {
        let icon_size = unsafe { GetSystemMetrics(SM_CXSMICON).max(16) };
        let icon = create_app_icon(icon_size)?;
        Ok(Self {
            hwnd,
            icon,
            icon_size,
            added: false,
        })
    }

    fn make_nid(&self, flags: NOTIFY_ICON_DATA_FLAGS, tip: &str) -> NOTIFYICONDATAW {
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = TRAY_ID;
        nid.uFlags = flags;
        nid.uCallbackMessage = WM_TRAYICON;
        nid.hIcon = self.icon;
        let wide: Vec<u16> = tip.encode_utf16().take(127).collect();
        for (i, c) in wide.iter().enumerate() {
            nid.szTip[i] = *c;
        }
        nid.szTip[wide.len()] = 0;
        nid
    }

    /// Fuegt das Icon hinzu (auch erneut nach Explorer-Neustart).
    pub fn add(&mut self, tip: &str) -> Result<()> {
        let flags = NOTIFY_ICON_DATA_FLAGS(NIF_MESSAGE.0 | NIF_ICON.0 | NIF_TIP.0);
        let nid = self.make_nid(flags, tip);
        let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
        if !ok.as_bool() {
            return Err(anyhow!("Shell_NotifyIconW(NIM_ADD) fehlgeschlagen"));
        }
        self.added = true;
        Ok(())
    }

    pub fn update_tip(&mut self, tip: &str) {
        if !self.added {
            return;
        }
        let nid = self.make_nid(NIF_TIP, tip);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn remove(&mut self) {
        if self.added {
            let nid = self.make_nid(NOTIFY_ICON_DATA_FLAGS(0), "");
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            self.added = false;
        }
    }

    /// Zeigt das Kontextmenue am Mauszeiger und liefert die gewaehlte Kommando-ID.
    pub fn show_menu(&self, hotkey: &str) -> Option<u32> {
        unsafe {
            let menu = CreatePopupMenu().ok()?;
            let save_label: Vec<u16> = format!("Clip speichern ({hotkey})")
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let _ = AppendMenuW(menu, MF_STRING, CMD_SAVE as usize, PCWSTR(save_label.as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, CMD_SHOW as usize, w!("Fenster anzeigen"));
            let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_FOLDER as usize, w!("Clip-Ordner oeffnen"));
            let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_CONFIG as usize, w!("Einstellungen (config.json)"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, CMD_EXIT as usize, w!("Beenden"));
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            // Wichtig: Fenster in den Vordergrund holen, sonst schliesst das Menue
            // bei einem Klick ausserhalb nicht zuverlaessig.
            let _ = SetForegroundWindow(self.hwnd);
            let cmd = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                None,
            );
            let _ = PostMessageW(self.hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            let id = cmd.0 as u32 & 0xFFFF;
            if id == 0 {
                None
            } else {
                Some(id)
            }
        }
    }

    #[allow(dead_code)]
    pub fn icon_size(&self) -> i32 {
        self.icon_size
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.remove();
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyIcon(self.icon);
        }
    }
}

// HINSTANCE wird nur fuer die Vollstaendigkeit der Windows-Typen importiert.
#[allow(dead_code)]
fn _unused(_: HINSTANCE) {}
