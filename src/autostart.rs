//! Autostart ueber `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
//!
//! Der Eintrag heisst `saintclip` und startet die Exe mit `--tray`, damit beim
//! Windows-Start nur das Tray-Icon erscheint. Kein Dienst, keine Admin-Rechte.

use crate::log;
use anyhow::{anyhow, Result};
use std::path::Path;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE,
    REG_OPTION_NON_VOLATILE, REG_SZ,
};

pub const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_VALUE: &str = "saintclip";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Liest den gespeicherten Autostart-Befehl (None = kein Eintrag).
pub fn read_command() -> Option<String> {
    let subkey = wide(RUN_SUBKEY);
    let name = wide(RUN_VALUE);
    unsafe {
        let mut key = HKEY::default();
        let res = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        );
        if res != ERROR_SUCCESS {
            return None;
        }
        let mut ty = REG_SZ;
        let mut cb: u32 = 0;
        let res = RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut ty),
            None,
            Some(&mut cb),
        );
        if res != ERROR_SUCCESS || cb == 0 {
            let _ = RegCloseKey(key);
            return None;
        }
        let mut buf = vec![0u16; (cb as usize + 1) / 2];
        let res = RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut cb),
        );
        let _ = RegCloseKey(key);
        if res != ERROR_SUCCESS {
            return None;
        }
        let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }
}

/// Ist der Autostart-Eintrag gesetzt?
pub fn is_enabled() -> bool {
    read_command().is_some_and(|s| !s.trim().is_empty())
}

/// Befehl, der in der Registry steht: `"C:\...\saintclip.exe" --tray`.
pub fn command_for(exe: &Path) -> String {
    format!("\"{}\" --tray", exe.display())
}

/// Setzt oder loescht den Autostart-Eintrag (nur HKCU, keine Admin-Rechte).
pub fn set_enabled(enabled: bool) -> Result<()> {
    let subkey = wide(RUN_SUBKEY);
    let name = wide(RUN_VALUE);
    if enabled {
        let exe = std::env::current_exe().map_err(|e| anyhow!("eigener Pfad nicht lesbar: {e}"))?;
        let command = command_for(&exe);
        let data = wide(&command);
        let bytes =
            unsafe { std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 2) };
        unsafe {
            let mut key = HKEY::default();
            let res = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                0,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut key,
                None,
            );
            if res != ERROR_SUCCESS {
                return Err(anyhow!("Autostart-Schluessel konnte nicht geoeffnet werden: {res:?}"));
            }
            let res = RegSetValueExW(key, PCWSTR(name.as_ptr()), 0, REG_SZ, Some(bytes));
            let _ = RegCloseKey(key);
            if res != ERROR_SUCCESS {
                return Err(anyhow!("Autostart-Eintrag konnte nicht geschrieben werden: {res:?}"));
            }
        }
        log::info(&format!("Autostart aktiviert: {command}"));
    } else {
        unsafe {
            let mut key = HKEY::default();
            let res = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                0,
                KEY_SET_VALUE,
                &mut key,
            );
            if res == ERROR_FILE_NOT_FOUND {
                log::info("Autostart deaktiviert (Eintrag war nicht vorhanden).");
                return Ok(());
            }
            if res != ERROR_SUCCESS {
                return Err(anyhow!("Autostart-Schluessel konnte nicht geoeffnet werden: {res:?}"));
            }
            let res = RegDeleteValueW(key, PCWSTR(name.as_ptr()));
            let _ = RegCloseKey(key);
            if res != ERROR_SUCCESS && res != ERROR_FILE_NOT_FOUND {
                return Err(anyhow!("Autostart-Eintrag konnte nicht geloescht werden: {res:?}"));
            }
        }
        log::info("Autostart deaktiviert.");
    }
    Ok(())
}

#[allow(dead_code)]
fn _keep_w(_: PCWSTR) -> PCWSTR {
    w!("")
}
