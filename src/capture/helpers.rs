//! Hilfsfunktionen: Has-Bild-Pruefung, QPC, Screenshot, Monitore.

use super::prelude::*;
use super::Capturer;
use super::*;

/// Prueft (nur fuer den Fullscreen-Fallback), ob eine WGC-Quelle innerhalb von
/// etwa 0,6 s ein echtes, nicht schwarzes Bild liefert.
pub(super) fn capturer_has_picture(c: &mut Capturer) -> bool {
    for _ in 0..30 {
        thread::sleep(Duration::from_millis(20));
        match c.take_latest_frame() {
            Ok(Some((_, _, true, false))) => return true,
            Ok(_) => {}
            Err(_) => break,
        }
    }
    false
}

/// QPC-Zeit in 100-ns-Einheiten (gleiche Basis fuer Video- und Audio-Zeitstempel).
pub(super) fn qpc_now_100ns() -> i64 {
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    unsafe {
        let mut counter = 0i64;
        let mut freq = 0i64;
        if QueryPerformanceCounter(&mut counter).is_err()
            || QueryPerformanceFrequency(&mut freq).is_err()
            || freq <= 0
        {
            return 0;
        }
        ((counter as i128) * 10_000_000 / (freq as i128)) as i64
    }
}
/// Liest den NV12-Frame aus dem Media-Foundation-Puffer und schreibt ihn
/// einmal als PNG. Laeuft im Capture-Thread, kein eigener Thread.
pub(super) fn save_shot(buffer: &IMFMediaBuffer, width: u32, height: u32, path: &std::path::Path) -> Result<()> {
    let mut data: *mut u8 = std::ptr::null_mut();
    let mut len: u32 = 0;
    unsafe { buffer.Lock(&mut data, Some(&mut len), None) }?;
    let res = (|| -> Result<()> {
        let need = (width as usize) * (height as usize) * 3 / 2;
        if data.is_null() || (len as usize) < need {
            bail!("frame buffer too small ({} < {})", len, need);
        }
        let nv12 = unsafe { std::slice::from_raw_parts(data, need) };
        let bgra = crate::screenshot::nv12_to_bgra(width, height, nv12);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        crate::screenshot::save_png(path, width, height, &bgra)
    })();
    unsafe {
        let _ = buffer.Unlock();
    }
    res
}

/// Prueft stichprobenartig, ob die Y-Ebene (NV12) komplett schwarz ist.
/// Begrenzter Aufwand: hoechstens ~512 Bytes werden gelesen.
pub(super) fn luma_is_black(y_plane: *const u8, y_len: usize) -> bool {
    if y_len == 0 {
        return false;
    }
    unsafe {
        let samples = 512usize;
        let step = (y_len / samples).max(1);
        let mut max_y: u8 = 0;
        let mut i = 0usize;
        while i < y_len {
            let v = *y_plane.add(i);
            if v > max_y {
                max_y = v;
            }
            if max_y > 20 {
                return false;
            }
            i += step;
        }
        max_y <= 20
    }
}

unsafe extern "system" fn enum_monitor_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _rc: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let list = &mut *(lparam.0 as *mut Vec<(HMONITOR, MonitorInfo)>);
    let mut mi: MONITORINFOEXW = std::mem::zeroed();
    mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if GetMonitorInfoW(hmon, &mut mi.monitorInfo as *mut _).as_bool() {
        let end = mi.szDevice.iter().position(|c| *c == 0).unwrap_or(32);
        let device = String::from_utf16_lossy(&mi.szDevice[..end]);
        let r = mi.monitorInfo.rcMonitor;
        list.push((
            hmon,
            MonitorInfo {
                device,
                width: (r.right - r.left).max(2) as u32,
                height: (r.bottom - r.top).max(2) as u32,
                primary: (mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
            },
        ));
    }
    BOOL(1)
}

pub(super) fn monitors_with_handles() -> Vec<(HMONITOR, MonitorInfo)> {
    let mut list: Vec<(HMONITOR, MonitorInfo)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitor_proc),
            LPARAM(&mut list as *mut _ as isize),
        );
    }
    list
}

/// Alle Monitore in der Reihenfolge, in der Windows sie liefert.
pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    monitors_with_handles().into_iter().map(|(_, m)| m).collect()
}

/// Groesse des Monitors `index` (ungerade Kanten werden auf gerade gerundet).
/// Ein ungueltiger Index faellt auf den ersten Monitor zurueck.
pub fn monitor_size(index: i32) -> Result<(u32, u32)> {
    let mut cfg = Config::default();
    cfg.monitor = index;
    let layout = capture_layout(&cfg)?;
    Ok((layout.source_width, layout.source_height))
}
