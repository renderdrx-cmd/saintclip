//! Spiel-Erkennung ohne Polling-Thread: ein billiger Prozess-Snapshot
//! (Toolhelp32) und ein Blick auf das Vordergrundfenster. Wird nur vom
//! bestehenden 1-Hz-Timer der Engine/UI aufgerufen, wenn der Modus es braucht.

use windows::Win32::Foundation::{HWND, MAX_PATH, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::Foundation::{CloseHandle, BOOL, HANDLE};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible,
};

/// Toolhelp32 direkt aus kernel32 (spart eine zusaetzliche windows-Feature).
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
    /// Anzeigename (Prozessname ohne .exe).
    pub name: String,
    /// Prozessname mit Endung, z. B. "VALORANT-Win64-Shipping.exe".
    pub exe: String,
}

/// Bekannte Spiele-Prozesse (klein geschrieben, ohne ".exe").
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

/// Prueft einen Prozessnamen gegen die bekannte Spieleliste (ohne Gross/Klein,
/// mit oder ohne ".exe"). Reine Funktion, ohne Windows-API.
pub fn is_known_game(exe: &str) -> bool {
    let lower = exe.trim().to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    KNOWN_GAMES.iter().any(|g| *g == stem)
}

/// Anzeigename aus einem Prozessnamen: "foo.exe" -> "foo".
fn pretty_name(exe: &str) -> String {
    let stem = exe
        .trim()
        .strip_suffix(".exe")
        .or_else(|| exe.trim().strip_suffix(".EXE"))
        .unwrap_or(exe.trim());
    stem.to_string()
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

/// Vordergrundfenster im Vollbild, das nicht dem Explorer/Desktop gehoert.
/// Wird auch fuer den Fenster-Capture-Fallback bei exklusivem Fullscreen genutzt.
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
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let exe = exe_of_pid(pid)?;
        if exe.eq_ignore_ascii_case("explorer.exe") {
            return None;
        }
        Some(hwnd)
    }
}

fn foreground_fullscreen() -> Option<String> {
    let hwnd = foreground_fullscreen_window()?;
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        exe_of_pid(pid)
    }
}

/// Erkennt ein laufendes Spiel: bekannter Spiel-Prozess oder Vollbild-Fenster
/// eines eigenen Prozesses. Ein Prozess-Snapshot pro Aufruf, kein Thread.
pub fn detect() -> Option<GameInfo> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.0.is_null() {
            return None;
        }
        let mut entry: ProcessEntry32W = std::mem::zeroed();
        entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
        let mut found_known: Option<String> = None;
        if Process32FirstW(snap, &mut entry).as_bool() {
            loop {
                let name = &entry.sz_exe_file[..entry
                    .sz_exe_file
                    .iter()
                    .position(|c| *c == 0)
                    .unwrap_or(entry.sz_exe_file.len())];
                let exe = String::from_utf16_lossy(name);
                if is_known_game(&exe) {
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
    }

    #[test]
    fn pretty_names() {
        assert_eq!(pretty_name("cs2.exe"), "cs2");
        assert_eq!(pretty_name("Game.EXE"), "Game");
        assert_eq!(pretty_name("game"), "game");
    }
}
