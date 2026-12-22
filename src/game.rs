//! Game detection without a polling thread: one cheap process snapshot
//! (Toolhelp32) and a look at the foreground window. Called only by the
//! existing 1 Hz timer of the engine/UI when the mode needs it.

use windows::Win32::Foundation::{HWND, LPARAM, MAX_PATH, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::Foundation::{CloseHandle, BOOL, HANDLE};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowW, GetClassNameW, GetForegroundWindow, GetWindowLongW, GetWindowRect,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, GWL_EXSTYLE,
    WS_EX_TOOLWINDOW,
};

/// Toolhelp32 directly from kernel32 (saves an extra windows feature).
#[repr(C)]
struct ProcessEntry32W {
    dw_size: u32,
    cnt_usage: u32,
    th32_process_id: u32,
    th32_default_heap_id: usize,
    th32_module_id: u32,
    cnt_threads: u32,
    th32_parent_process_id: u32,
    pc_pri_class_base: i32,
    dw_flags: u32,
    sz_exe_file: [u16; 260],
}

const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;

#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> HANDLE;
    fn Process32FirstW(h_snapshot: HANDLE, lppe: *mut ProcessEntry32W) -> BOOL;
    fn Process32NextW(h_snapshot: HANDLE, lppe: *mut ProcessEntry32W) -> BOOL;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameInfo {
    /// Display name (process name without .exe).
    pub name: String,
    /// Process name with extension, e.g. "VALORANT-Win64-Shipping.exe".
    pub exe: String,
}

/// Known game processes (lower case, without ".exe").
const KNOWN_GAMES: &[&str] = &[
    "valorant",
    "valorant-win64-shipping",
    "league of legends",
    "leagueclientux",
    "cs2",
    "csgo",
    "dota2",
    "overwatch",
    "rocketleague",
    "r5apex",
    "fortniteclient-win64-shipping",
    "gta5",
    "gtav",
    "witcher3",
    "cyberpunk2077",
    "eldenring",
    "pubg-win64-shipping",
    "tslgame",
    "minecraft",
    "rustclient",
    "dayz",
    "arma3",
    "bf2042",
    "forzahorizon5",
    "rainbowsix",
    "rainbowsix_dx11",
    "warframe",
    "destiny2",
    "escapefromtarkov",
    "wow",
    "worldofwarcraft",
    "robloxplayerbeta",
    "genshinimpact",
    "starrail",
    "wuthering",
    "deadlock",
    "marvel",
    "rivals",
];

/// Checks a process name against the known game list (case-insensitive,
/// with or without ".exe"). Pure function, no Windows API.
pub fn is_known_game(exe: &str) -> bool {
    let lower = exe.trim().to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    KNOWN_GAMES.iter().any(|g| *g == stem)
}

/// Display name from a process name: "foo.exe" -> "foo".
fn pretty_name(exe: &str) -> String {
    let stem = exe
        .trim()
        .strip_suffix(".exe")
        .or_else(|| exe.trim().strip_suffix(".EXE"))
        .unwrap_or(exe.trim());
    stem.to_string()
}

/// True for our own executable name (never a game).
fn is_own_exe(name: &str) -> bool {
    let name = name.trim();
    name.eq_ignore_ascii_case("saintclip.exe") || name.eq_ignore_ascii_case("saintclip")
}

/// True when `hwnd` is our main window or belongs to this process.
fn is_own_window(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        let own = FindWindowW(
            windows::core::w!("SaintclipMainWindow"),
            windows::core::PCWSTR::null(),
        )
        .unwrap_or_default();
        if !own.0.is_null() && own == hwnd {
            return true;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid != 0 && pid == std::process::id()
    }
}

fn exe_of_pid(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; MAX_PATH as usize];
        let mut len = buf.len() as u32;
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_FORMAT(0),
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .ok()?;
        let _ = CloseHandle(process);
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        let file = full.rsplit(['\\', '/']).next()?.to_string();
        if file.is_empty() {
            None
        } else {
            Some(file)
        }
    }
}

/// Fullscreen foreground window that does not belong to Explorer/desktop.
/// Also used for the window capture fallback on exclusive fullscreen.
pub fn foreground_fullscreen_window() -> Option<HWND> {
    unsafe {
        let hwnd: HWND = GetForegroundWindow();
        if hwnd.0.is_null() || !IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        let mut class = [0u16; 128];
        let n = GetClassNameW(hwnd, &mut class);
        let class = String::from_utf16_lossy(&class[..n.max(0) as usize]);
        if matches!(
            class.as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
        ) {
            return None;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return None;
        }
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let mon = info.rcMonitor;
        let covers = rect.left <= mon.left + 1
            && rect.top <= mon.top + 1
            && rect.right >= mon.right - 1
            && rect.bottom >= mon.bottom - 1;
        if !covers {
            return None;
        }
        if is_own_window(hwnd) {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        let exe = exe_of_pid(pid)?;
        if exe.eq_ignore_ascii_case("explorer.exe") || is_own_exe(&exe) {
            return None;
        }
        Some(hwnd)
    }
}

struct WindowSearch {
    pid: u32,
    my_pid: u32,
    best: Option<(HWND, u64)>,
}

unsafe extern "system" fn enum_game_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let s = &mut *(lparam.0 as *mut WindowSearch);
    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return BOOL(1);
    }
    let mut wpid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut wpid));
    if wpid != s.pid || wpid == s.my_pid {
        return BOOL(1);
    }
    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    if ex & WS_EX_TOOLWINDOW.0 != 0 {
        return BOOL(1);
    }
    let mut cloaked = 0u32;
    if DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut std::ffi::c_void,
        std::mem::size_of::<u32>() as u32,
    )
    .is_ok()
        && cloaked != 0
    {
        return BOOL(1);
    }
    let mut class = [0u16; 128];
    let n = GetClassNameW(hwnd, &mut class);
    let class = String::from_utf16_lossy(&class[..n.max(0) as usize]);
    if matches!(
        class.as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    ) {
        return BOOL(1);
    }
    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect).is_err() {
        return BOOL(1);
    }
    let w = (rect.right - rect.left).max(0) as u64;
    let h = (rect.bottom - rect.top).max(0) as u64;
    if w == 0 || h == 0 {
        return BOOL(1);
    }
    let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !GetMonitorInfoW(monitor, &mut info).as_bool() {
        return BOOL(1);
    }
    let mw = (info.rcMonitor.right - info.rcMonitor.left).max(0) as u64;
    let mh = (info.rcMonitor.bottom - info.rcMonitor.top).max(0) as u64;
    if mw == 0 || mh == 0 {
        return BOOL(1);
    }
    let area = w * h;
    // At least 60 % of the monitor area; tiny helper windows (e.g. 160x28)
    // are never picked.
    if area * 100 >= mw * mh * 60 {
        if s.best.map_or(true, |(_, best)| area > best) {
            s.best = Some((hwnd, area));
        }
    }
    BOOL(1)
}

/// True when `hwnd` is visible/normal and covers at least 60 % of its monitor.
pub fn window_is_large_enough(hwnd: HWND) -> bool {
    unsafe {
        if hwnd.0.is_null() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return false;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return false;
        }
        let w = (rect.right - rect.left).max(0) as u64;
        let h = (rect.bottom - rect.top).max(0) as u64;
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return false;
        }
        let mw = (info.rcMonitor.right - info.rcMonitor.left).max(0) as u64;
        let mh = (info.rcMonitor.bottom - info.rcMonitor.top).max(0) as u64;
        w > 0 && h > 0 && mw > 0 && mh > 0 && (w * h) * 100 >= (mw * mh) * 60
    }
}

/// Largest visible top-level window of the foreground process that covers at
/// least 60 % of its monitor. Cloaked, tool and minimized windows are ignored.
/// Used for the window capture fallback on exclusive fullscreen.
pub fn capture_window_for_foreground_process() -> Option<HWND> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        let my_pid = std::process::id();
        if pid == 0 || pid == my_pid {
            return None;
        }
        let exe = exe_of_pid(pid)?;
        if exe.eq_ignore_ascii_case("explorer.exe") {
            return None;
        }
        let mut search = WindowSearch {
            pid,
            my_pid,
            best: None,
        };
        let _ = EnumWindows(
            Some(enum_game_window),
            LPARAM(&mut search as *mut WindowSearch as isize),
        );
        search.best.map(|(hwnd, _)| hwnd)
    }
}

/// Process name and window title of the foreground window (for the browser
/// chess.com tag rule). Returns `None` when there is no foreground window.
pub fn foreground_browser_window() -> Option<(String, String)> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() || !IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        if is_own_window(hwnd) {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        let exe = exe_of_pid(pid)?;
        let mut buf = [0u16; 512];
        let n = GetWindowTextW(hwnd, &mut buf);
        if n <= 0 {
            return None;
        }
        let title = String::from_utf16_lossy(&buf[..n as usize]);
        Some((exe, title))
    }
}

fn foreground_fullscreen() -> Option<String> {
    let hwnd = foreground_fullscreen_window()?;
    if is_own_window(hwnd) {
        return None;
    }
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        let exe = exe_of_pid(pid)?;
        if is_own_exe(&exe) {
            return None;
        }
        Some(exe)
    }
}

/// Detects a running game: known game process or fullscreen window of another
/// process. One process snapshot per call, no thread.
pub fn detect() -> Option<GameInfo> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.0.is_null() {
            return None;
        }
        let mut entry: ProcessEntry32W = std::mem::zeroed();
        entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
        let mut found_known: Option<String> = None;
        let my_pid = std::process::id();
        if Process32FirstW(snap, &mut entry).as_bool() {
            loop {
                let name = &entry.sz_exe_file[..entry
                    .sz_exe_file
                    .iter()
                    .position(|c| *c == 0)
                    .unwrap_or(entry.sz_exe_file.len())];
                let exe = String::from_utf16_lossy(name);
                if entry.th32_process_id != my_pid && !is_own_exe(&exe) && is_known_game(&exe) {
                    found_known = Some(exe);
                    break;
                }
                if !Process32NextW(snap, &mut entry).as_bool() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        if let Some(exe) = found_known {
            return Some(GameInfo {
                name: pretty_name(&exe),
                exe,
            });
        }
    }
    let exe = foreground_fullscreen()?;
    Some(GameInfo {
        name: pretty_name(&exe),
        exe,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_games_case_insensitive() {
        assert!(is_known_game("VALORANT-Win64-Shipping.exe"));
        assert!(is_known_game("cs2.exe"));
        assert!(is_known_game("cs2"));
        assert!(is_known_game("  Dota2.EXE "));
        assert!(!is_known_game("explorer.exe"));
        assert!(!is_known_game("notepad.exe"));
        assert!(is_own_exe("saintclip.exe"));
        assert!(is_own_exe("SAINTCLIP.EXE"));
        assert!(!is_own_exe("cs2.exe"));
    }

    #[test]
    fn pretty_names() {
        assert_eq!(pretty_name("cs2.exe"), "cs2");
        assert_eq!(pretty_name("Game.EXE"), "Game");
        assert_eq!(pretty_name("game"), "game");
    }
}
