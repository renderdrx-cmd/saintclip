//! Very simple logging to file and (if available) console.
//!
//! The GUI exe attaches to the console of the caller at startup
//! (`AttachConsole`). Messages like "saved" therefore also appear in
//! cmd/PowerShell. In addition `%APPDATA%\saintclip\saintclip.log` is always
//! written. Every line is flushed right away, so the last line before a hard
//! end stays in the file.

use crate::util::log_timestamp;
use std::any::Any;
use std::backtrace::Backtrace;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

struct Logger {
    file: Mutex<Option<File>>,
    console: Mutex<Option<File>>,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

fn logger() -> Option<&'static Logger> {
    LOGGER.get()
}

/// Initializes the logging. Existing log files over 1 MB are rotated.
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
    // Without init (for example very early) do not lose it: stderr still works.
    let Some(l) = logger() else {
        let _ = writeln!(std::io::stderr(), "{line}");
        return;
    };
    // A poisoned lock must not stop the log: take the inner guard anyway.
    let mut guard = l.file.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(f) = guard.as_mut() {
        let _ = writeln!(f, "{line}");
        let _ = f.flush();
    }
    drop(guard);
    let mut guard = l.console.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(c) = guard.as_mut() {
        let _ = writeln!(c, "{line}");
        let _ = c.flush();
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

/// Text of a panic payload (the message given to `panic!`).
pub fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic payload".to_string()
    }
}

/// Complete panic report: thread, source location, message and backtrace.
pub fn format_panic_report(info: &std::panic::PanicHookInfo<'_>) -> String {
    let thread = std::thread::current()
        .name()
        .unwrap_or("<unnamed>")
        .to_string();
    let location = info
        .location()
        .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
        .unwrap_or_else(|| "unknown location".to_string());
    let message = panic_message(info.payload());
    let backtrace = Backtrace::force_capture();
    format!("Panic in thread '{thread}' at {location}: {message}\nBacktrace:\n{backtrace}")
}

/// Installs the panic hook: every panic (with backtrace) is written to the
/// log file at once, before the process can end.
pub fn install_panic_hook() {
    install_panic_hook_with(|report| {
        error(report);
        // Also write the complete report (message + backtrace) as its own
        // file under crashes, so a panic is easy to find after a restart.
        match crate::crash::write_panic_log(report) {
            Some(path) => error(&format!("Crash report written: {}", path.display())),
            None => error("Crash report file could not be written."),
        }
    });
}

/// Installs a panic hook that sends the report to `sink`. Used by the app with
/// the log writer and by the unit test with a memory sink.
pub fn install_panic_hook_with<F>(sink: F)
where
    F: Fn(&str) + Send + Sync + 'static,
{
    let sink = Arc::new(sink);
    std::panic::set_hook(Box::new(move |info| {
        let report = format_panic_report(info);
        sink(&report);
    }));
}

/// Runs a worker body and catches its panic, so a worker cannot end the app
/// silently. The panic hook already logged message and backtrace; `on_panic`
/// lets the caller report the failure to the engine or UI.
pub fn guard_worker(name: &str, on_panic: impl FnOnce(&str), f: impl FnOnce()) {
    if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        let message = panic_message(payload.as_ref());
        error(&format!(
            "Worker thread '{name}' stopped after a panic: {message}"
        ));
        on_panic(&message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panic_hook_writes_message_location_and_backtrace() {
        let reports: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = reports.clone();
        let old = std::panic::take_hook();
        install_panic_hook_with(move |report| {
            sink.lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(report.to_string());
        });
        let handle = std::thread::Builder::new()
            .name("panic-hook-test".into())
            .spawn(|| {
                let _ = std::panic::catch_unwind(|| panic!("panic-hook-marker"));
            })
            .expect("test thread");
        let _ = handle.join();
        std::panic::set_hook(old);
        let text = reports
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .join("\n");
        assert!(
            text.contains("panic-hook-marker"),
            "report missing message: {text}"
        );
        assert!(
            text.contains("panic-hook-test"),
            "report missing thread: {text}"
        );
        assert!(text.contains("log.rs"), "report missing location: {text}");
        assert!(text.contains("Backtrace:"), "report missing backtrace: {text}");
    }
}
