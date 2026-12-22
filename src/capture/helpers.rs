//! Hilfsfunktionen: Has-Bild-Pruefung, QPC, Screenshot, Monitore.

use super::prelude::*;
use super::Capturer;
use super::*;

/// Prueft (nur fuer den Fullscreen-Fallback), ob eine WGC-Quelle innerhalb von
/// etwa 0,5 s ein echtes Bild liefert. Zwei aufeinanderfolgende frische,
/// nicht schwarze Frames sind noetig (ein einzelner Cursor-Frame zaehlt nicht).
pub(super) fn capturer_has_picture(c: &mut Capturer) -> bool {
    let mut content_streak = 0u32;
    for _ in 0..25 {
        thread::sleep(Duration::from_millis(20));
        match c.take_latest_frame() {
            Ok(Some((_, _, true, false))) => {
                content_streak += 1;
                if content_streak >= 2 {
                    return true;
                }
            }
            Ok(Some((_, _, true, true))) => content_streak = 0,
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
        let refresh_hz = monitor_refresh_for_device(&device);
        list.push((
            hmon,
            MonitorInfo {
                device,
                width: (r.right - r.left).max(2) as u32,
                height: (r.bottom - r.top).max(2) as u32,
                primary: (mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
                refresh_hz,
            },
        ));
    }
    BOOL(1)
}

/// Aktuelle Bildwiederholrate eines Monitors (EnumDisplaySettingsW,
/// ENUM_CURRENT_SETTINGS). 60 Hz als sicherer Fallback, falls Windows keinen
/// gueltigen Wert liefert (z. B. bei virtuellen Displays).
fn monitor_refresh_for_device(device: &str) -> u32 {
    use windows::core::PCWSTR;
    let mut dm: DEVMODEW = unsafe { std::mem::zeroed() };
    dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    let wide: Vec<u16> = device.encode_utf16().chain(std::iter::once(0)).collect();
    let ok = unsafe { EnumDisplaySettingsW(PCWSTR(wide.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm) }
        .as_bool();
    let hz = if ok && dm.dmDisplayFrequency > 1 {
        dm.dmDisplayFrequency
    } else {
        60
    };
    // 59/143 Hz sind meist gerundete 59.94/143.98-Modi: auf die naechste
    // uebliche Bildrate (60/144) anheben, damit 60 fps nicht faelschlich als
    // "zu schnell" gilt.
    for preset in [30u32, 60, 120, 144] {
        if preset >= hz && preset - hz <= 1 {
            return preset;
        }
    }
    hz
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

/// Bildwiederholrate der aktuell gewaehlten Quelle. Bei "alle Monitore" gilt
/// der langsamste Monitor. Fallback 60 Hz, wenn kein Wert verfuegbar ist.
pub fn monitor_refresh_hz(config: &Config) -> u32 {
    let list = enumerate_monitors();
    if list.is_empty() {
        return 60;
    }
    let hz = |m: &MonitorInfo| if m.refresh_hz > 1 { m.refresh_hz } else { 60 };
    if config.monitor == crate::capture::MONITOR_ALL {
        list.iter().map(hz).min().unwrap_or(60)
    } else {
        let idx = single_index(config.monitor, &list);
        hz(&list[idx.min(list.len() - 1)])
    }
}
