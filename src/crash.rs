//! Hard-crash diagnostics for the Windows build.
//!
//! A vectored exception handler and an unhandled-exception filter write the
//! exception (code, address, thread, raw backtrace) into the log at once and
//! write a small minidump (`MiniDumpNormal`, or `MiniDumpWithFullMemory` when
//! `SAINTCLIP_FULL_DUMP=1` is set) into `%APPDATA%\saintclip\crashes`.
//! Heap corruption (0xC0000374) and similar fail-fast codes get the minidump
//! already at first chance, because the process can end before the unhandled
//! exception filter runs. The unhandled filter accepts every code. A Rust
//! panic never gets here; the panic hook in `log.rs` handles panics. In addition a light thread logs working set,
//! private bytes, thread count and open handles every 10 s, so even a hard
//! end leaves a last trace in the log.
//!
//! Everything that can be tested without Windows (text formatting, exception
//! code classification, file names) is plain Rust.

use crate::config::Config;
use crate::util::file_timestamp;
use std::path::PathBuf;
use std::time::SystemTime;

/// Folder for minidumps: `%APPDATA%\saintclip\crashes`.
pub fn crash_dir() -> PathBuf {
    Config::app_data_dir().join("crashes")
}

/// Minidump file name: `crash_<UTC time>_<pid>_<hex code>.dmp`.
pub fn minidump_path(code: u32, pid: u32, now: SystemTime) -> PathBuf {
    minidump_path_attempt(code, pid, now, 0)
}

/// Minidump path for a retry; `attempt` 0 has no suffix so the common name
/// stays `crash_..._<pid>_<code>.dmp`.
pub fn minidump_path_attempt(code: u32, pid: u32, now: SystemTime, attempt: u32) -> PathBuf {
    let suffix = if attempt == 0 {
        String::new()
    } else {
        format!("_{attempt}")
    };
    crash_dir().join(format!(
        "crash_{}_{}_{:08X}{}.dmp",
        file_timestamp(now),
        pid,
        code,
        suffix
    ))
}

/// Text file for a panic report: `crash-<UTC time>.log` in the crash folder.
pub fn panic_log_path(now: SystemTime, attempt: u32) -> PathBuf {
    let suffix = if attempt == 0 {
        String::new()
    } else {
        format!("_{attempt}")
    };
    crash_dir().join(format!(
        "crash-{}{}.log",
        file_timestamp(now),
        suffix
    ))
}

/// Writes a panic report text file into the crash folder without overwriting
/// an older report. Local only, no upload. Returns the written path.
pub fn write_panic_log(report: &str) -> Option<PathBuf> {
    let dir = crash_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return None;
    }
    let now = SystemTime::now();
    for attempt in 0..100 {
        let path = panic_log_path(now, attempt);
        if path.exists() {
            continue;
        }
        let mut text = String::from("saintclip crash report\n");
        text.push_str(report);
        if !text.ends_with('\n') {
            text.push('\n');
        }
        if std::fs::write(&path, text).is_ok() {
            return Some(path);
        }
        return None;
    }
    None
}

/// Codes that can end the process with a fail-fast before the unhandled
/// exception filter runs (for example heap corruption 0xC0000374). For these
/// the minidump is written at first chance in the vectored handler.
pub fn should_dump_at_first_chance(code: u32) -> bool {
    matches!(
        code,
        0xC0000374 // Heap corruption: heap manager can terminate the process directly
            | 0xC0000409 // Stack buffer overrun (__fastfail)
            | 0xC00000FD // Stack overflow
            | 0xC000001D // Illegal instruction
            | 0xC0000094 // Integer divide by zero
            | 0xC0000096 // Privileged instruction
    )
}

/// The unhandled exception filter handles every exception code, not only the
/// known fault list.
pub fn unhandled_code_is_handled(_code: u32) -> bool {
    true
}

/// True when no minidump was written yet; prevents a second dump for the same
/// crash (first-chance + unhandled filter).
pub fn unhandled_needs_dump(dump_already_written: bool) -> bool {
    !dump_already_written
}

/// Full-memory dumps are only written on request: set
/// `SAINTCLIP_FULL_DUMP=1` in the environment. Otherwise a small
/// `MiniDumpNormal` (exception, threads, stacks) is written.
pub fn full_dump_requested(value: Option<&str>) -> bool {
    matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("1") | Some("true") | Some("yes") | Some("on")
    )
}

/// Short name of common fatal exception codes.
pub fn exception_code_name(code: u32) -> &'static str {
    match code {
        0xC0000005 => "Access violation",
        0xC0000006 => "In-page error",
        0xC0000017 => "No memory",
        0xC000001D => "Illegal instruction",
        0xC0000025 => "Non-continuable exception",
        0xC000008C => "Array bounds exceeded",
        0xC0000094 => "Integer divide by zero",
        0xC0000095 => "Integer overflow",
        0xC0000096 => "Privileged instruction",
        0xC00000FD => "Stack overflow",
        0xC0000374 => "Heap corruption",
        0xC0000409 => "Stack buffer overrun",
        0xC0000420 => "Assertion failure",
        _ => "Unknown exception",
    }
}

/// Only real fault codes are logged by the vectored handler. Codes that are
/// commonly thrown and handled (C++ exceptions, breakpoints, single step,
/// flow control) stay silent to keep the log clean.
pub fn is_fatal_code(code: u32) -> bool {
    matches!(
        code,
        0xC0000005
            | 0xC0000006
            | 0xC0000017
            | 0xC000001D
            | 0xC0000025
            | 0xC000008C
            | 0xC0000094
            | 0xC0000095
            | 0xC0000096
            | 0xC00000FD
            | 0xC0000374
            | 0xC0000409
            | 0xC0000420
    )
}

/// Text of one exception report with code, address, thread and backtrace.
pub fn format_exception_report(
    prefix: &str,
    code: u32,
    address: usize,
    thread_id: u32,
    frames: &[usize],
) -> String {
    let mut out = format!(
        "{prefix} 0x{code:08X} ({}) at 0x{address:016X} on thread {thread_id}",
        exception_code_name(code)
    );
    out.push_str(&format!("\nBacktrace ({} raw addresses):", frames.len()));
    for (i, frame) in frames.iter().enumerate() {
        out.push_str(&format!("\n  #{i} 0x{frame:016X}"));
    }
    out
}

/// One periodic status line: working set, private bytes, threads, handles.
pub fn format_status(
    working_set_bytes: usize,
    private_bytes: usize,
    threads: usize,
    handles: usize,
) -> String {
    format!(
        "Status: WS {:.1} MB, private {:.1} MB, threads {}, handles {}",
        working_set_bytes as f64 / (1024.0 * 1024.0),
        private_bytes as f64 / (1024.0 * 1024.0),
        threads,
        handles
    )
}

#[cfg(windows)]
mod win {
    use super::*;
    use crate::log;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::Win32::Foundation::{CloseHandle, BOOL, HANDLE};
    use windows::Win32::System::Diagnostics::Debug::{
        AddVectoredExceptionHandler, MiniDumpNormal, MiniDumpWithFullMemory, MiniDumpWriteDump,
        RtlCaptureStackBackTrace, SetUnhandledExceptionFilter, EXCEPTION_CONTINUE_SEARCH,
        EXCEPTION_EXECUTE_HANDLER, EXCEPTION_POINTERS, MINIDUMP_EXCEPTION_INFORMATION,
        MINIDUMP_TYPE,
    };
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, GetProcessHandleCount,
    };

    static IN_HANDLER: AtomicBool = AtomicBool::new(false);
    /// Set as soon as one minidump for this crash was written.
    static DUMP_TAKEN: AtomicBool = AtomicBool::new(false);

    fn dump_type() -> MINIDUMP_TYPE {
        if full_dump_requested(std::env::var("SAINTCLIP_FULL_DUMP").ok().as_deref()) {
            MINIDUMP_TYPE(MiniDumpNormal.0 | MiniDumpWithFullMemory.0)
        } else {
            MiniDumpNormal
        }
    }

    fn capture_frames() -> Vec<usize> {
        let mut buf: [*mut core::ffi::c_void; 32] = [std::ptr::null_mut(); 32];
        let n = unsafe { RtlCaptureStackBackTrace(0, &mut buf, None) } as usize;
        buf[..n.min(buf.len())]
            .iter()
            .map(|p| *p as usize)
            .collect()
    }

    unsafe fn write_minidump(
        info: *const EXCEPTION_POINTERS,
        code: u32,
        thread_id: u32,
    ) -> anyhow::Result<PathBuf> {
        use std::os::windows::io::AsRawHandle;
        let dir = crash_dir();
        std::fs::create_dir_all(&dir)?;
        let pid = GetCurrentProcessId();
        let now = SystemTime::now();
        let mut path = minidump_path(code, pid, now);
        for attempt in 1..100 {
            if !path.exists() {
                break;
            }
            path = minidump_path_attempt(code, pid, now, attempt);
        }
        let file = std::fs::File::create(&path)?;
        let hfile = HANDLE(file.as_raw_handle() as *mut core::ffi::c_void);
        let mei = MINIDUMP_EXCEPTION_INFORMATION {
            ThreadId: thread_id,
            ExceptionPointers: info as *mut EXCEPTION_POINTERS,
            ClientPointers: BOOL(0),
        };
        MiniDumpWriteDump(
            GetCurrentProcess(),
            pid,
            hfile,
            dump_type(),
            Some(std::ptr::addr_of!(mei)),
            None,
            None,
        )?;
        Ok(path)
    }

    unsafe extern "system" fn vectored_handler(info: *mut EXCEPTION_POINTERS) -> i32 {
        if info.is_null() || IN_HANDLER.swap(true, Ordering::SeqCst) {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let ptrs = &*info;
        if !ptrs.ExceptionRecord.is_null() {
            let rec = &*ptrs.ExceptionRecord;
            let code = rec.ExceptionCode.0 as u32;
            if is_fatal_code(code) {
                let thread_id = GetCurrentThreadId();
                let frames = capture_frames();
                log::error(&format_exception_report(
                    "First-chance exception",
                    code,
                    rec.ExceptionAddress as usize,
                    thread_id,
                    &frames,
                ));
                // Heap corruption and other fail-fast prone codes can end
                // the process before the unhandled exception filter runs.
                // Write the minidump right here, once per crash.
                if should_dump_at_first_chance(code)
                    && !DUMP_TAKEN.swap(true, Ordering::SeqCst)
                {
                    match write_minidump(info, code, thread_id) {
                        Ok(path) => log::error(&format!(
                            "Minidump written at first chance: {}",
                            path.display()
                        )),
                        Err(e) => log::error(&format!(
                            "Minidump could not be written at first chance: {e}"
                        )),
                    }
                }
            }
        }
        IN_HANDLER.store(false, Ordering::SeqCst);
        EXCEPTION_CONTINUE_SEARCH
    }

    unsafe extern "system" fn unhandled_filter(info: *const EXCEPTION_POINTERS) -> i32 {
        if info.is_null() || IN_HANDLER.swap(true, Ordering::SeqCst) {
            return EXCEPTION_EXECUTE_HANDLER;
        }
        let ptrs = &*info;
        if !ptrs.ExceptionRecord.is_null() {
            let rec = &*ptrs.ExceptionRecord;
            let code = rec.ExceptionCode.0 as u32;
            let thread_id = GetCurrentThreadId();
            let frames = capture_frames();
            log::error(&format_exception_report(
                "Unhandled exception",
                code,
                rec.ExceptionAddress as usize,
                thread_id,
                &frames,
            ));
            // Every unhandled code gets a dump unless the vectored handler
            // already wrote one for this crash.
            if unhandled_code_is_handled(code)
                && unhandled_needs_dump(DUMP_TAKEN.swap(true, Ordering::SeqCst))
            {
                match write_minidump(info, code, thread_id) {
                    Ok(path) => log::error(&format!(
                        "Minidump written: {}",
                        path.display()
                    )),
                    Err(e) => log::error(&format!("Minidump could not be written: {e}")),
                }
            } else {
                log::error("Minidump was already written at first chance.");
            }
        }
        IN_HANDLER.store(false, Ordering::SeqCst);
        EXCEPTION_EXECUTE_HANDLER
    }

    pub fn install() {
        unsafe {
            let veh = AddVectoredExceptionHandler(1, Some(vectored_handler));
            let prev = SetUnhandledExceptionFilter(Some(unhandled_filter));
            log::info(&format!(
                "Crash handler installed (vectored handler {}, previous exception filter {}). Minidumps go to {}.",
                if veh.is_null() { "failed" } else { "ok" },
                if prev.is_some() { "replaced" } else { "none" },
                crash_dir().display()
            ));
        }
    }

    unsafe fn count_threads() -> usize {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) else {
            return 0;
        };
        let pid = GetCurrentProcessId();
        let mut te = THREADENTRY32 {
            dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut count = 0usize;
        if Thread32First(snap, &mut te).is_ok() {
            loop {
                if te.th32OwnerProcessID == pid {
                    count += 1;
                }
                if Thread32Next(snap, &mut te).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        count
    }

    pub fn log_status() {
        unsafe {
            let process = GetCurrentProcess();
            let mut mem = PROCESS_MEMORY_COUNTERS_EX::default();
            mem.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
            let ok = K32GetProcessMemoryInfo(
                process,
                &mut mem as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
                mem.cb,
            );
            if !ok.as_bool() {
                return;
            }
            let mut handles = 0u32;
            let _ = GetProcessHandleCount(process, &mut handles);
            let threads = count_threads();
            log::info(&format_status(
                mem.WorkingSetSize,
                mem.PrivateUsage,
                threads,
                handles as usize,
            ));
        }
    }
}

/// Installs the crash handlers (unhandled exception filter + vectored
/// handler). Must be called right after the log and panic hook are ready.
pub fn install() {
    #[cfg(windows)]
    win::install();
}

/// Starts the light status thread (one line every 10 s).
pub fn spawn_status_monitor() {
    #[cfg(windows)]
    {
        let _ = std::thread::Builder::new()
            .name("saintclip-status".into())
            .spawn(|| loop {
                std::thread::sleep(std::time::Duration::from_secs(10));
                win::log_status();
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    #[test]
    fn exception_report_has_code_address_thread_and_backtrace() {
        let text = format_exception_report(
            "Unhandled exception",
            0xC0000005,
            0x00007FF6ABCD1234,
            4321,
            &[0x1111, 0x2222],
        );
        assert!(text.contains("Unhandled exception"), "{text}");
        assert!(text.contains("0xC0000005"), "{text}");
        assert!(text.contains("Access violation"), "{text}");
        assert!(text.contains("0x00007FF6ABCD1234"), "{text}");
        assert!(text.contains("thread 4321"), "{text}");
        assert!(text.contains("#0 0x0000000000001111"), "{text}");
        assert!(text.contains("#1 0x0000000000002222"), "{text}");
    }

    #[test]
    fn panic_report_goes_into_crashes_folder() {
        let now = UNIX_EPOCH + std::time::Duration::from_secs(1_763_000_000);
        let p = panic_log_path(now, 0);
        assert!(p.starts_with(crash_dir()), "{}", p.display());
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("crash-20251113_021320"), "{name}");
        assert!(name.ends_with(".log"), "{name}");
        let retry = panic_log_path(now, 2);
        let rname = retry.file_name().unwrap().to_string_lossy().into_owned();
        assert!(rname.ends_with("_2.log"), "{rname}");
    }

    #[test]
    fn fatal_codes_skip_handled_exceptions() {
        assert!(is_fatal_code(0xC0000005));
        assert!(is_fatal_code(0xC00000FD));
        assert!(is_fatal_code(0xC0000374));
        // Breakpoint, C++ exception and single step are normal control flow.
        assert!(!is_fatal_code(0x80000003));
        assert!(!is_fatal_code(0xE06D7363));
        assert!(!is_fatal_code(0x80000004));
        assert_eq!(exception_code_name(0xC00000FD), "Stack overflow");
    }

    #[test]
    fn minidump_goes_to_crashes_folder_for_every_fault_code() {
        let now = UNIX_EPOCH + std::time::Duration::from_secs(1_763_000_000);
        for code in [0xC0000005u32, 0xC0000374, 0xC0000409, 0xC00000FD, 0xE0000001] {
            let p = minidump_path(code, 1234, now);
            assert!(p.starts_with(crash_dir()), "{}", p.display());
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            assert!(name.starts_with("crash_"), "{name}");
            assert!(name.ends_with(&format!("_1234_{code:08X}.dmp")), "{name}");
        }
        let retry = minidump_path_attempt(0xC0000374, 1234, now, 2);
        let name = retry.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.ends_with("_1234_C0000374_2.dmp"), "{name}");
    }

    #[test]
    fn heap_corruption_gets_a_first_chance_dump_and_handler_covers_all_codes() {
        // Heap corruption must write a dump before a possible fail-fast.
        assert!(should_dump_at_first_chance(0xC0000374));
        assert!(should_dump_at_first_chance(0xC0000409));
        assert!(should_dump_at_first_chance(0xC00000FD));
        // Normal stopped codes do not need a first-chance dump here.
        assert!(!should_dump_at_first_chance(0x80000003));
        // The unhandled filter handles every code, also unknown ones.
        for code in [0xC0000374u32, 0xC0000005, 0xE06D7363, 0xDEADC0DE, 0x80000003] {
            assert!(unhandled_code_is_handled(code));
            let text = format_exception_report(
                "Unhandled exception",
                code,
                0x1000,
                7,
                &[0x2000],
            );
            assert!(text.contains(&format!("0x{code:08X}")), "{text}");
        }
        let heap = format_exception_report(
            "Unhandled exception",
            0xC0000374,
            0x1000,
            7,
            &[],
        );
        assert!(heap.contains("Heap corruption"), "{heap}");
        // Only one dump per crash, even if first-chance and unhandled run.
        assert!(unhandled_needs_dump(false));
        assert!(!unhandled_needs_dump(true));
        // Full-memory dumps only on request.
        assert!(full_dump_requested(Some("1")));
        assert!(full_dump_requested(Some(" true ")));
        assert!(!full_dump_requested(None));
        assert!(!full_dump_requested(Some("0")));
    }

    #[test]
    fn status_line_has_all_values() {
        let text = format_status(256 * 1024 * 1024, 300 * 1024 * 1024, 42, 777);
        assert!(text.contains("WS 256.0 MB"), "{text}");
        assert!(text.contains("private 300.0 MB"), "{text}");
        assert!(text.contains("threads 42"), "{text}");
        assert!(text.contains("handles 777"), "{text}");
    }
}
