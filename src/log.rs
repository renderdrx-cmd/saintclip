//! Sehr einfaches Logging in Datei und (falls vorhanden) Konsole.
//!
//! Die GUI-Exe haengt sich beim Start an die Konsole des Aufrufers
//! (`AttachConsole`). Dadurch erscheinen Meldungen wie "gespeichert" auch in
//! cmd/PowerShell. Zusaetzlich wird immer `%APPDATA%\saintclip\saintclip.log`
//! geschrieben.

use crate::util::log_timestamp;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

struct Logger {
    file: Mutex<Option<File>>,
    console: Mutex<Option<File>>,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

fn logger() -> Option<&'static Logger> {
    LOGGER.get()
}

/// Initialisiert das Logging. Vorhandene Logdateien ueber 1 MB werden rotiert.
pub fn init() {
    let path: PathBuf = crate::config::Config::log_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(meta) = fs::metadata(&path) {
        if meta.len() > 1_000_000 {
            let old = path.with_extension("log.old");
            let _ = fs::remove_file(&old);
            let _ = fs::rename(&path, &old);
        }
    }
    let file = OpenOptions::new().create(true).append(true).open(&path).ok();
    let console = OpenOptions::new().write(true).open("CONOUT$").ok();
    let _ = LOGGER.set(Logger {
        file: Mutex::new(file),
        console: Mutex::new(console),
    });
}

fn write_line(level: &str, msg: &str) {
    let line = format!("[{}] [{}] {}", log_timestamp(SystemTime::now()), level, msg);
    // Ohne init (z. B. ganz frueh) trotzdem nicht verlieren: eprintln reicht.
    let Some(l) = logger() else {
        let _ = writeln!(std::io::stderr(), "{line}");
        return;
    };
    if let Ok(mut guard) = l.file.lock() {
        if let Some(f) = guard.as_mut() {
            let _ = writeln!(f, "{line}");
            let _ = f.flush();
        }
    }
    if let Ok(mut guard) = l.console.lock() {
        if let Some(c) = guard.as_mut() {
            let _ = writeln!(c, "{line}");
            let _ = c.flush();
        }
    }
}

pub fn info(msg: &str) {
    write_line("INFO", msg);
}

pub fn warn(msg: &str) {
    write_line("WARN", msg);
}

pub fn error(msg: &str) {
    write_line("ERROR", msg);
}
