//! saintclip – leichtgewichtige Clipping-Software fuer Windows.
//!
//! Einzelne Exe, Tray-Icon + minimales Fenster. Nimmt den Bildschirm ueber
//! Windows Graphics Capture auf, kodiert laufend per Media Foundation (H.264,
//! Hardware wenn verfuegbar, sonst Software) und haelt die letzten Sekunden in
//! einem Ringpuffer. F9 schreibt sie ohne Nachkodieren als MP4 heraus.

#![windows_subsystem = "windows"]

mod audio;
mod autostart;
mod autotune;
mod buffer;
mod capture;
mod clip;
mod config;
mod encoder;
mod engine;
mod favorites;
mod gallery;
mod game;
mod log;
mod mp4;
mod player;
mod screenshot;
mod theme;
mod toast;
mod tray;
mod ui;
mod util;

use config::Config;
use std::fs;
use std::time::Duration;

/// Mutex-Name der Einzelinstanz (nur in der aktuellen Sitzung).
const INSTANCE_MUTEX: windows::core::PCWSTR = windows::core::w!("Local\\saintclip-single-instance");

/// Einzelinstanz: liefert true, wenn schon eine Instanz laeuft.
/// Ein zweiter Start holt das bestehende Fenster nach vorn (ausser bei `--tray`)
/// und beendet sich sofort, statt ein zweites Tray-Icon oder eine zweite
/// Capture-Session zu erzeugen. Die Mutex-Referenz bleibt bis Prozessende offen.
fn another_instance_running(tray_only: bool) -> bool {
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};
    unsafe {
        let _ = windows::Win32::System::Console::AttachConsole(
            windows::Win32::System::Console::ATTACH_PARENT_PROCESS,
        );
    }
    log::init();
    let mutex = unsafe { CreateMutexW(None, true, INSTANCE_MUTEX) };
    match mutex {
        Ok(_handle) => {
            // Handle bleibt bis Prozessende offen und haelt die Einzelinstanz.
            let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            if already && !tray_only {
                // Bestehendes Fenster suchen (es kann noch im Aufbau sein) und
                // zum Anzeigen auffordern.
                for _ in 0..40 {
                    match unsafe { FindWindowW(windows::core::w!("SaintclipMainWindow"), windows::core::PCWSTR::null()) } {
                        Ok(hwnd) if !hwnd.0.is_null() => {
                            let _ = unsafe {
                                PostMessageW(
                                    hwnd,
                                    ui::WM_SHOW_FROM_SECOND,
                                    windows::Win32::Foundation::WPARAM(0),
                                    windows::Win32::Foundation::LPARAM(0),
                                )
                            };
                            break;
                        }
                        _ => std::thread::sleep(Duration::from_millis(50)),
                    }
                }
            }
            already
        }
        Err(_) => false,
    }
}

fn main() {
    // Autostart startet mit `--tray`: kein Fenster zeigen, nur Tray + Hotkey.
    let tray_only = std::env::args().any(|a| a.eq_ignore_ascii_case("--tray"));

    if another_instance_running(tray_only) {
        log::info(if tray_only {
            "saintclip laeuft bereits; Autostart-Start im Tray wird beendet."
        } else {
            "saintclip laeuft bereits; bestehendes Fenster wird nach vorn geholt."
        });
        return;
    }

    log::info(&format!(
        "saintclip {} startet (Windows{}). Konfiguration: {}",
        env!("CARGO_PKG_VERSION"),
        if tray_only { ", Autostart --tray" } else { "" },
        Config::config_path().display()
    ));

    // Fuer WGC (Monitor-/Fenstergroessen in echten Pixeln) und scharfe UI.
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }
    // Das Log-Verzeichnis sicherstellen, bevor die Konfiguration geladen wird.
    let _ = fs::create_dir_all(Config::app_data_dir());

    let (config, warning) = Config::load_or_create();
    if let Some(w) = &warning {
        log::warn(w);
    }
    log::info(&format!(
        "Konfiguration: Clip {} s, Encoder {}, Qualitaet {}, Aufloesung {}, max. {} fps, Hotkey {}, Mikrofon '{}', Ziel {}",
        config.clip_seconds,
        config.encoder,
        config.quality,
        config.resolution,
        config.fps,
        config.hotkey,
        config.microphone.as_str(),
        config.resolved_save_dir().display()
    ));
    log::info(&format!(
        "Hotkeys: Clip {} ({} s), weitere {:?}, Screenshot {}, Lange Aufnahme {}, Bookmark {}, Spiel-Modus '{}', App-Lautstaerken {}",
        config.hotkey,
        config.clip_seconds,
        config.extra_hotkeys.iter().map(|e| format!("{}={}s", e.key, e.seconds)).collect::<Vec<_>>(),
        config.screenshot_hotkey,
        config.long_hotkey,
        config.bookmark_hotkey,
        config.game_mode,
        config.app_volumes.len()
    ));
    log::info(&format!(
        "Weitere Einstellungen: Puffer {} MB, Audio {} kbit/s, Monitor {}, Toast {}, Mauszeiger {}",
        config.buffer_mb,
        config.audio_bitrate_kbps,
        match config.monitor {
            -1 => "alle".to_string(),
            -2 => "Hauptmonitor".to_string(),
            n => format!("Index {n}"),
        },
        if config.toast { "an" } else { "aus" },
        if config.capture_cursor { "an" } else { "aus" }
    ));

    if let Err(e) = ui::run_ui(config, warning, tray_only) {
        log::error(&format!("Schwerer Fehler: {e:#}"));
        // Fehler dialogisch anzeigen, falls die UI gar nicht erst startet.
        unsafe {
            let text = format!("saintclip konnte nicht gestartet werden:\n{e:#}\n\nDetails: {}", Config::log_path().display());
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let _ = windows::Win32::UI::WindowsAndMessaging::MessageBoxW(
                None,
                windows::core::PCWSTR(wide.as_ptr()),
                windows::core::w!("saintclip – Fehler"),
                windows::Win32::UI::WindowsAndMessaging::MB_OK | windows::Win32::UI::WindowsAndMessaging::MB_ICONERROR,
            );
        }
        std::process::exit(1);
    }
}
