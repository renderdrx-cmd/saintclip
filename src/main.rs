//! saintclip – lightweight clipping software for Windows.
//!
//! Single exe, tray icon + window. Captures the screen via Windows Graphics
//! Capture, encodes continuously with Media Foundation (H.264, hardware if
//! available, otherwise software) and keeps the last seconds in a ring buffer.
//! F9 writes them to an MP4 without re-encoding.

#![windows_subsystem = "windows"]

mod audio;
mod audio_fx;
mod autostart;
mod autotag;
mod autotune;
mod buffer;
mod capture;
mod clip;
mod config;
mod crash;
mod discord;
mod editor;
mod encoder;
mod engine;
mod favorites;
mod gallery;
mod game;
mod library;
mod log;
mod mem;
mod luma;
mod mp4;
mod player;
mod screenshot;
mod state;
mod storage;
mod theme;
mod thumbs;
mod toast;
mod tray;
mod ui;
mod update;
mod util;
mod video_caps;
mod input;
mod voice;
mod webcam;

use config::Config;
use std::fs;
use std::time::Duration;

/// Mutex name of the single instance (current session only).
const INSTANCE_MUTEX: windows::core::PCWSTR = windows::core::w!("saintclip-single");

/// Single instance: returns true when an instance is already running.
/// A second start brings the existing window to the front (except with
/// `--tray`) and exits immediately instead of creating a second tray icon or
/// capture session. The mutex handle stays open until the process ends.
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
            // The handle stays open until the process ends and keeps the instance.
            let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            if already && !tray_only {
                // Find the existing window (it may still be starting) and ask it
                // to show itself.
                for _ in 0..40 {
                    match unsafe {
                        FindWindowW(
                            windows::core::w!("SaintclipMainWindow"),
                            windows::core::PCWSTR::null(),
                        )
                    } {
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
    // Log and panic hook first: every panic (with backtrace) goes into the
    // log file at once, also during startup and in worker threads.
    log::init();
    log::install_panic_hook();
    crash::install();

    // Autostart starts with `--tray`: no window, only tray + hotkeys.
    let tray_only = std::env::args().any(|a| a.eq_ignore_ascii_case("--tray"));

    // The installer calls `saintclip.exe --exit` before it replaces the exe:
    // close the running instance through the normal tray exit path and wait
    // until its process has ended.
    if std::env::args().any(|a| a.eq_ignore_ascii_case("--exit")) {
        let closed = update::close_running_instance();
        log::info(&format!("Exit helper: running instance closed = {closed}."));
        return;
    }

    if another_instance_running(tray_only) {
        log::info(if tray_only {
            "saintclip is already running; the autostart tray start exits."
        } else {
            "saintclip is already running; bringing the existing window to the front."
        });
        return;
    }

    log::info(&format!(
        "saintclip {} starting (Windows{}). Configuration: {}",
        env!("CARGO_PKG_VERSION"),
        if tray_only { ", autostart --tray" } else { "" },
        Config::config_path().display()
    ));
    crash::spawn_status_monitor();

    // For WGC (monitor/window sizes in real pixels) and a crisp UI.
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }
    // Make sure the log folder exists before the configuration is loaded.
    let _ = fs::create_dir_all(Config::app_data_dir());

    let (config, warning) = Config::load_or_create();
    if let Some(w) = &warning {
        log::warn(w);
    }
    log::info(&format!(
        "Configuration: clip {} s, encoder {}, quality {}, resolution {}, max. {} fps, hotkey {}, microphone '{}', target {}",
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
        "Hotkeys: clip {} ({} s), more {:?}, screenshot {}, long recording {}, bookmark {}, game mode '{}', app volumes {}",
        config.hotkey,
        config.clip_seconds,
        config
            .extra_hotkeys
            .iter()
            .map(|e| format!("{}={}s", e.key, e.seconds))
            .collect::<Vec<_>>(),
        config.screenshot_hotkey,
        config.long_hotkey,
        config.bookmark_hotkey,
        config.game_mode,
        config.app_volumes.len()
    ));
    log::info(&format!(
        "More settings: buffer {} MB, audio {} kbit/s, monitor {}, toast {}, mouse cursor {}, storage limit {} GB, recycle bin {}, sound alerts {}, start minimized {}",
        config.buffer_mb,
        config.audio_bitrate_kbps,
        match config.monitor {
            -1 => "all".to_string(),
            -2 => "primary".to_string(),
            n => format!("index {n}"),
        },
        if config.toast { "on" } else { "off" },
        if config.capture_cursor { "on" } else { "off" },
        config.storage_limit_gb,
        if config.use_recycle_bin { "on" } else { "off" },
        if config.sound_alerts { "on" } else { "off" },
        if config.start_minimized { "on" } else { "off" }
    ));

    let result = ui::run_ui(config.clone(), warning, tray_only);
    match result {
        Ok(exit) => {
            if let Some(installer) = exit.installer {
                let mut cmd = std::process::Command::new(&installer);
                cmd.arg("/VERYSILENT")
                    .arg("/SUPPRESSMSGBOXES")
                    .arg("/NORESTART")
                    .arg("/AUTOUPDATE=1");
                if exit.tray {
                    cmd.arg("/TRAY=1");
                }
                match cmd.spawn() {
                    Ok(child) => log::info(&format!("Installer started (pid {}).", child.id())),
                    Err(e) => log::error(&format!("Could not start the installer: {e}")),
                }
            }
        }
        Err(e) => {
            log::error(&format!("Fatal error: {e:#}"));
            // Show a dialog if the UI cannot start at all.
            unsafe {
                let text = format!(
                    "saintclip could not start:\n{e:#}\n\nDetails: {}",
                    Config::log_path().display()
                );
                let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
                let _ = windows::Win32::UI::WindowsAndMessaging::MessageBoxW(
                    None,
                    windows::core::PCWSTR(wide.as_ptr()),
                    windows::core::w!("saintclip – Error"),
                    windows::Win32::UI::WindowsAndMessaging::MB_OK
                        | windows::Win32::UI::WindowsAndMessaging::MB_ICONERROR,
                );
            }
            log::error("saintclip main exits with code 1 (fatal start error).");
            std::process::exit(1);
        }
    }
    log::info("Shutdown: normal exit (shutdown complete, exit code 0).");
}
