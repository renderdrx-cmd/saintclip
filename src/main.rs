//! saintclip – leichtgewichtige Clipping-Software fuer Windows.
//!
//! Einzelne Exe, Tray-Icon + minimales Fenster. Nimmt den Bildschirm ueber
//! Windows Graphics Capture auf, kodiert laufend per Media Foundation (H.264,
//! Hardware wenn verfuegbar, sonst Software) und haelt die letzten Sekunden in
//! einem Ringpuffer. F9 schreibt sie ohne Nachkodieren als MP4 heraus.

#![windows_subsystem = "windows"]

mod audio;
mod autotune;
mod buffer;
mod capture;
mod clip;
mod config;
mod encoder;
mod engine;
mod gallery;
mod log;
mod mp4;
mod theme;
mod toast;
mod tray;
mod ui;
mod util;

use config::Config;
use std::fs;

fn main() {
    // GUI-Exe: an die Konsole des Aufrufers haengen (falls vorhanden), damit
    // Meldungen wie "gespeichert" in cmd/PowerShell erscheinen.
    unsafe {
        let _ = windows::Win32::System::Console::AttachConsole(
            windows::Win32::System::Console::ATTACH_PARENT_PROCESS,
        );
    }

    log::init();
    log::info(&format!(
        "saintclip {} startet (Windows). Konfiguration: {}",
        env!("CARGO_PKG_VERSION"),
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
        if config.microphone.is_empty() { "aus" } else { &config.microphone },
        config.resolved_save_dir().display()
    ));
    log::info(&format!(
        "Weitere Einstellungen: Puffer {} MB, Audio {} kbit/s, Monitor {}, Toast {}, Mauszeiger {}",
        config.buffer_mb,
        config.audio_bitrate_kbps,
        config.monitor,
        if config.toast { "an" } else { "aus" },
        if config.capture_cursor { "an" } else { "aus" }
    ));

    if let Err(e) = ui::run_ui(config, warning) {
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
