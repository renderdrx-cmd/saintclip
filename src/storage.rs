//! Storage helpers: folder size, drive space, storage limit and recycle bin.
//!
//! The limit is checked only after a clip has been saved (no timer, no
//! background thread). Deleting uses the Windows recycle bin by default.

use crate::config::Config;
use crate::gallery;
use crate::log;
use crate::thumbs;
use std::fs;
use std::path::Path;

/// Sum of all clip files (MP4, PNG) inside `dir` and its subfolders (up to
/// three levels, where the game folders live).
pub fn dir_size(dir: &Path) -> u64 {
    dir_size_at(dir, 0)
}

fn dir_size_at(dir: &Path, depth: u32) -> u64 {
    let Ok(rd) = fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if depth < 3 {
                total = total.saturating_add(dir_size_at(&path, depth + 1));
            }
            continue;
        }
        if !path.is_file() {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        if !matches!(ext.as_deref(), Some("mp4") | Some("png")) {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

/// Free and total bytes of the drive that holds `dir` (or its nearest
/// existing parent). Returns `None` if the drive cannot be queried.
pub fn drive_space(dir: &Path) -> Option<(u64, u64)> {
    let mut probe = dir.to_path_buf();
    while !probe.exists() {
        if !probe.pop() {
            return None;
        }
    }
    let wide: Vec<u16> = probe
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let mut free: u64 = 0;
        let mut total: u64 = 0;
        let mut total_free: u64 = 0;
        if GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            Some(&mut free),
            Some(&mut total),
            Some(&mut total_free),
        )
        .is_err()
        {
            return None;
        }
        Some((free, total))
    }
}

/// Human readable size: "512 MB", "1.4 GB".
pub fn format_bytes(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * MB;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.0} MB", b / MB)
    } else {
        format!("{:.0} KB", b / 1024.0)
    }
}

/// Deletes one file: to the recycle bin when `recycle` is true, otherwise
/// permanently. The cached thumbnail is removed as well.
pub fn delete_file(path: &Path, recycle: bool) -> std::io::Result<()> {
    if fs::metadata(path).is_err() {
        thumbs::remove_thumb(path);
        return Ok(());
    }
    let res = if recycle {
        recycle_file(path)
    } else {
        fs::remove_file(path).map_err(|e| std::io::Error::new(e.kind(), e.to_string()))
    };
    if res.is_ok() {
        thumbs::remove_thumb(path);
    }
    res
}

/// Moves one file to the Windows recycle bin.
fn recycle_file(path: &Path) -> std::io::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::{
        SHFileOperationW, SHFILEOPSTRUCTW, FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION,
        FOF_NOERRORUI, FOF_SILENT,
    };
    let mut from: Vec<u16> = path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .collect();
    from.push(0);
    from.push(0);
    let mut op = SHFILEOPSTRUCTW {
        hwnd: windows::Win32::Foundation::HWND::default(),
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_mut_ptr()),
        pTo: PCWSTR::null(),
        fFlags: (FOF_ALLOWUNDO.0 | FOF_NOCONFIRMATION.0 | FOF_SILENT.0 | FOF_NOERRORUI.0) as u16,
        fAnyOperationsAborted: windows::Win32::Foundation::BOOL(0),
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: PCWSTR::null(),
    };
    let code = unsafe { SHFileOperationW(&mut op) };
    if code == 0 && !op.fAnyOperationsAborted.as_bool() {
        Ok(())
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            format!("could not move the file to the recycle bin (code {code})"),
        ))
    }
}

/// Checks the storage limit after a clip was saved and deletes the oldest
/// files until the folder is under the limit again. Does nothing when the
/// limit is 0 (No limit).
pub fn enforce_limit(config: &Config) {
    let limit_gb = config.storage_limit_gb;
    if limit_gb == 0 {
        return;
    }
    let limit = limit_gb as u64 * 1024 * 1024 * 1024;
    let dir = config.resolved_save_dir();
    let mut clips = gallery::list_clips(&dir);
    let mut total: u64 = clips.iter().map(|c| c.size_bytes).sum();
    if total <= limit {
        return;
    }
    // Oldest first, regardless of the gallery sort order.
    gallery::sort_clips(&mut clips, gallery::SortOrder::Oldest);
    for clip in clips {
        if total <= limit {
            break;
        }
        if config.only_delete_long && !gallery::is_long_recording(&clip.file_name) {
            continue;
        }
        match delete_file(&clip.path, config.use_recycle_bin) {
            Ok(()) => {
                total = total.saturating_sub(clip.size_bytes);
                log::info(&format!(
                    "Storage limit: deleted {} (limit {} GB)",
                    clip.file_name, limit_gb
                ));
            }
            Err(e) => {
                log::warn(&format!(
                    "Storage limit: could not delete {}: {e}",
                    clip.file_name
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_sizes() {
        assert_eq!(format_bytes(1024), "1 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024 / 2), "1.5 GB");
    }

    #[test]
    fn dir_size_counts_media_only() {
        let dir = std::env::temp_dir().join(format!("saintclip_storage_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.mp4"), vec![0u8; 1000]).unwrap();
        fs::write(dir.join("b.png"), vec![0u8; 24]).unwrap();
        fs::write(dir.join("c.txt"), vec![0u8; 5000]).unwrap();
        assert_eq!(dir_size(&dir), 1024);
        let _ = fs::remove_dir_all(&dir);
    }
}
