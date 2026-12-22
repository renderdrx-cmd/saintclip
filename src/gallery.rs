//! Clip-Galerie: Dateien im Speicherordner auflisten, MP4-Dauer lesen und
//! Datum/Dauer fuer die Anzeige formatieren. Nur Standardbibliothek (plus
//! Windows-API fuer die lokale Zeitzone), damit es testbar bleibt.

use crate::util::utc_parts;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Video,
    Photo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
    Newest,
    Oldest,
    Largest,
    Name,
}

#[derive(Debug, Clone)]
pub struct ClipEntry {
    pub path: PathBuf,
    pub file_name: String,
    pub modified: SystemTime,
    pub duration_secs: Option<f64>,
    pub size_bytes: u64,
    pub kind: MediaKind,
    /// Shared session id from library.json (empty for normal clips).
    pub session_id: String,
    /// All parts of a multi-part session, first segment first. Empty for a
    /// normal card or a one-part session.
    pub parts: Vec<ClipEntry>,
}

/// Maximum directory entries read per watched folder and rescan pass.
pub const MAX_FOLDER_ENTRIES: usize = 2000;

/// Watched folders are read into this many levels of subfolders (game
/// folders are one level deep).
const MAX_SUBFOLDER_DEPTH: u32 = 3;

/// Long recordings use the file prefix `saintclip_long_`.
pub fn is_long_recording(file_name: &str) -> bool {
    file_name
        .to_ascii_lowercase()
        .starts_with("saintclip_long_")
}

/// Sorts the gallery list in the requested order.
pub fn sort_clips(clips: &mut [ClipEntry], order: SortOrder) {
    match order {
        SortOrder::Newest => clips.sort_by(|a, b| {
            b.modified
                .cmp(&a.modified)
                .then_with(|| b.file_name.cmp(&a.file_name))
        }),
        SortOrder::Oldest => clips.sort_by(|a, b| {
            a.modified
                .cmp(&b.modified)
                .then_with(|| a.file_name.cmp(&b.file_name))
        }),
        SortOrder::Largest => clips.sort_by(|a, b| {
            b.size_bytes
                .cmp(&a.size_bytes)
                .then_with(|| b.modified.cmp(&a.modified))
        }),
        SortOrder::Name => {
            clips.sort_by(|a, b| a.file_name.to_lowercase().cmp(&b.file_name.to_lowercase()))
        }
    }
}

/// Listet alle MP4- und PNG-Dateien im Ordner, neueste zuerst.
pub fn list_clips(dir: &Path) -> Vec<ClipEntry> {
    list_clips_limited(dir, MAX_FOLDER_ENTRIES).0
}

/// Lists one folder and its subfolders (up to `MAX_SUBFOLDER_DEPTH` levels)
/// and stops after `limit` directory entries in total. Returns `(clips,
/// capped)` where `capped` means more entries exist.
pub fn list_clips_limited(dir: &Path, limit: usize) -> (Vec<ClipEntry>, bool) {
    let mut out = Vec::new();
    let mut seen = 0usize;
    let mut capped = false;
    collect_clips_in_dir(dir, 0, limit, &mut seen, &mut capped, &mut out);
    sort_clips(&mut out, SortOrder::Newest);
    (out, capped)
}

fn collect_clips_in_dir(
    dir: &Path,
    depth: u32,
    limit: usize,
    seen: &mut usize,
    capped: &mut bool,
    out: &mut Vec<ClipEntry>,
) {
    if *capped {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut subdirs: Vec<PathBuf> = Vec::new();
    for entry in rd.flatten() {
        *seen += 1;
        if *seen > limit {
            *capped = true;
            break;
        }
        let path = entry.path();
        if path.is_dir() {
            if depth < MAX_SUBFOLDER_DEPTH {
                subdirs.push(path);
            }
            continue;
        }
        if !path.is_file() {
            continue;
        }
        let ext = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
        let kind = match ext.as_deref() {
            Some("mp4" | "mkv" | "mov" | "webm" | "avi" | "m4v") => MediaKind::Video,
            Some("png") => MediaKind::Photo,
            _ => continue,
        };
        let meta = entry.metadata().ok();
        let modified = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .unwrap_or(UNIX_EPOCH);
        let size_bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "clip.mp4".to_string());
        let duration_secs = if kind == MediaKind::Video
            && matches!(ext.as_deref(), Some("mp4" | "mov" | "m4v"))
        {
            mp4_duration_secs(&path)
        } else {
            None
        };
        out.push(ClipEntry {
            path,
            file_name,
            modified,
            duration_secs,
            size_bytes,
            kind,
            session_id: String::new(),
            parts: Vec::new(),
        });
    }
    if *capped {
        return;
    }
    for sub in subdirs {
        collect_clips_in_dir(&sub, depth + 1, limit, seen, capped, out);
        if *capped {
            return;
        }
    }
}

/// Lists clips from all watched folders (one level each, capped per folder),
/// removes duplicate paths and returns the folders that hit the cap.
pub fn list_from_dirs(dirs: &[PathBuf], limit: usize) -> (Vec<ClipEntry>, Vec<PathBuf>) {
    let mut out = Vec::new();
    let mut capped = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for dir in dirs {
        let (mut list, hit) = list_clips_limited(dir, limit);
        if hit {
            capped.push(dir.clone());
        }
        for clip in list.drain(..) {
            if seen.insert(crate::library::path_key(&clip.path)) {
                out.push(clip);
            }
        }
    }
    (out, capped)
}

/// Cheap 1-Hz fingerprint of the watched folders (max `limit` entries each)
/// used to detect external new/removed/changed files without rescanning on
/// every tick when nothing changed.
pub fn watch_fingerprint(dirs: &[PathBuf], limit: usize) -> Vec<(String, u64, u128)> {
    let mut out = Vec::new();
    for dir in dirs {
        if !dir.is_dir() {
            out.push((format!("{}|<missing>", crate::library::path_key(dir)), 0, 0));
            continue;
        }
        let mut seen = 0usize;
        let mut capped = false;
        collect_fingerprint(dir, 0, limit, &mut seen, &mut capped, &mut out);
        if capped {
            out.push((format!("{}|<capped>", crate::library::path_key(dir)), 0, 0));
        }
    }
    out.sort();
    out
}

fn collect_fingerprint(
    dir: &Path,
    depth: u32,
    limit: usize,
    seen: &mut usize,
    capped: &mut bool,
    out: &mut Vec<(String, u64, u128)>,
) {
    if *capped {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut subdirs: Vec<PathBuf> = Vec::new();
    for entry in rd.flatten() {
        *seen += 1;
        if *seen > limit {
            *capped = true;
            break;
        }
        let path = entry.path();
        if path.is_dir() {
            if depth < MAX_SUBFOLDER_DEPTH {
                subdirs.push(path);
            }
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        if !matches!(
            ext.as_deref(),
            Some("mp4" | "mkv" | "mov" | "webm" | "avi" | "m4v" | "png")
        ) {
            continue;
        }
        let meta = entry.metadata().ok();
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let modified = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        out.push((crate::library::path_key(&path), size, modified));
    }
    if *capped {
        return;
    }
    for sub in subdirs {
        collect_fingerprint(&sub, depth + 1, limit, seen, capped, out);
        if *capped {
            return;
        }
    }
}

/// Groups clips that share a non-empty session id into one card. The first
/// segment (oldest by modification time, then name) supplies thumbnail/name;
/// duration and size are summed. Entries without an id or with only one part
/// stay single cards.
pub fn group_sessions(mut clips: Vec<ClipEntry>) -> Vec<ClipEntry> {
    let ids: Vec<String> = clips.iter().map(|c| c.session_id.clone()).collect();
    let groups = crate::library::session_group_indices(&ids);
    let mut grouped: Vec<(usize, ClipEntry)> = clips
        .drain(..)
        .enumerate()
        .map(|(i, c)| (i, c))
        .collect();
    let mut result = Vec::new();
    for group in groups {
        let mut parts: Vec<(usize, ClipEntry)> = Vec::new();
        for idx in group {
            if let Some(pos) = grouped.iter().position(|(i, _)| *i == idx) {
                let (_, clip) = grouped.remove(pos);
                parts.push((idx, clip));
            }
        }
        parts.sort_by(|(_, a), (_, b)| {
            a.modified
                .cmp(&b.modified)
                .then_with(|| a.file_name.cmp(&b.file_name))
        });
        let order = parts.first().map(|(i, _)| *i).unwrap_or(0);
        let all_parts: Vec<ClipEntry> = parts.into_iter().map(|(_, c)| c).collect();
        let first = all_parts[0].clone();
        let duration_secs = if all_parts.iter().any(|p| p.duration_secs.is_some()) {
            Some(all_parts.iter().filter_map(|p| p.duration_secs).sum())
        } else {
            None
        };
        let size_bytes = all_parts.iter().map(|p| p.size_bytes).sum();
        let mut card = first.clone();
        card.modified = all_parts
            .iter()
            .map(|p| p.modified)
            .max()
            .unwrap_or(first.modified);
        card.duration_secs = duration_secs;
        card.size_bytes = size_bytes;
        card.parts = all_parts;
        result.push((order, card));
    }
    result.extend(grouped);
    result.sort_by_key(|(i, _)| *i);
    result.into_iter().map(|(_, c)| c).collect()
}

/// Liest die Dauer aus dem `mvhd`-Box der MP4-Datei, ohne die Datei komplett
/// zu laden (`mdat` wird uebersprungen).
pub fn mp4_duration_secs(path: &Path) -> Option<f64> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let mut pos = 0u64;
    while pos + 8 <= len {
        f.seek(SeekFrom::Start(pos)).ok()?;
        let mut head = [0u8; 8];
        f.read_exact(&mut head).ok()?;
        let size32 = u32::from_be_bytes(head[0..4].try_into().ok()?) as u64;
        let tag = &head[4..8];
        let (header_size, box_size) = if size32 == 1 {
            let mut ext = [0u8; 8];
            f.read_exact(&mut ext).ok()?;
            (16u64, u64::from_be_bytes(ext))
        } else if size32 == 0 {
            (8u64, len.saturating_sub(pos))
        } else {
            (8u64, size32)
        };
        if box_size < header_size || pos.saturating_add(box_size) > len {
            break;
        }
        if tag == b"moov" {
            let payload = box_size - header_size;
            if payload > 16 * 1024 * 1024 {
                return None;
            }
            let mut buf = vec![0u8; payload as usize];
            f.read_exact(&mut buf).ok()?;
            return parse_moov_duration(&buf);
        }
        pos = pos.saturating_add(box_size);
    }
    None
}

/// Sucht `mvhd` unter den direkten Kindern einer `moov`-Box.
fn parse_moov_duration(moov: &[u8]) -> Option<f64> {
    let mut i = 0usize;
    while i + 8 <= moov.len() {
        let size = u32::from_be_bytes(moov[i..i + 4].try_into().ok()?) as usize;
        let tag = &moov[i + 4..i + 8];
        let (header, total) = if size == 1 {
            if i + 16 > moov.len() {
                return None;
            }
            let big = u64::from_be_bytes(moov[i + 8..i + 16].try_into().ok()?);
            (16usize, big as usize)
        } else if size == 0 {
            (8usize, moov.len() - i)
        } else {
            (8usize, size)
        };
        if total < header || i.checked_add(total)? > moov.len() {
            return None;
        }
        if tag == b"mvhd" {
            let p = &moov[i + header..i + total];
            if p.len() < 20 {
                return None;
            }
            let version = p[0];
            let (timescale, duration) = if version == 1 {
                if p.len() < 32 {
                    return None;
                }
                (
                    u32::from_be_bytes(p[20..24].try_into().ok()?) as u64,
                    u64::from_be_bytes(p[24..32].try_into().ok()?),
                )
            } else {
                (
                    u32::from_be_bytes(p[12..16].try_into().ok()?) as u64,
                    u32::from_be_bytes(p[16..20].try_into().ok()?) as u64,
                )
            };
            if timescale == 0 || duration == 0 || duration == u32::MAX as u64 {
                return None;
            }
            return Some(duration as f64 / timescale as f64);
        }
        i += total;
    }
    None
}

/// "0:20" oder "1:05" (ab 1 Stunde "1:02:03").
pub fn format_duration(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// "Dec 19, 2026, 6:53 PM" in local time (on Windows); UTC otherwise.
pub fn format_date_time(t: SystemTime) -> String {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::SYSTEMTIME;
        use windows::Win32::System::Time::SystemTimeToTzSpecificLocalTime;
        let (y, mo, d, h, mi, _) = utc_parts(crate::util::unix_secs(t));
        let utc = SYSTEMTIME {
            wYear: y as u16,
            wMonth: mo as u16,
            wDayOfWeek: 0,
            wDay: d as u16,
            wHour: h as u16,
            wMinute: mi as u16,
            wSecond: 0,
            wMilliseconds: 0,
        };
        let mut local = SYSTEMTIME::default();
        let ok = unsafe { SystemTimeToTzSpecificLocalTime(None, &utc, &mut local) }.is_ok();
        if ok {
            return format_english_date(
                local.wYear as i64,
                local.wMonth as u32,
                local.wDay as u32,
                local.wHour as u32,
                local.wMinute as u32,
            );
        }
    }
    let (y, mo, d, h, mi, _) = utc_parts(crate::util::unix_secs(t));
    format_english_date(y, mo, d, h, mi)
}

/// English date with 12-hour clock, e.g. "Dec 19, 2026, 6:53 PM".
fn format_english_date(y: i64, mo: u32, d: u32, h: u32, mi: u32) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = MONTHS.get((mo as usize).wrapping_sub(1)).copied().unwrap_or("");
    let hour = h % 24;
    let (h12, ampm) = match hour {
        0 => (12, "AM"),
        1..=11 => (hour, "AM"),
        12 => (12, "PM"),
        _ => (hour - 12, "PM"),
    };
    format!("{month} {d}, {y}, {h12}:{mi:02} {ampm}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::EncodedSample;
    use crate::mp4::{build_mp4, Mp4VideoInput};

    #[test]
    fn english_dates() {
        assert_eq!(format_english_date(2026, 12, 19, 18, 53), "Dec 19, 2026, 6:53 PM");
        assert_eq!(format_english_date(2026, 1, 5, 0, 7), "Jan 5, 2026, 12:07 AM");
        assert_eq!(format_english_date(2026, 7, 4, 12, 0), "Jul 4, 2026, 12:00 PM");
        assert_eq!(format_english_date(2026, 3, 9, 9, 5), "Mar 9, 2026, 9:05 AM");
    }

    #[test]
    fn duration_from_generated_mp4() {
        let dir = std::env::temp_dir().join(format!("saintclip_gallery_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // 6 s Video: 60 Frames a 0,1 s.
        let samples: Vec<EncodedSample> = (0..60)
            .map(|i| EncodedSample {
                pts: i * 1_000_000,
                duration: 1_000_000,
                data: vec![0, 0, 0, 2, 0x65, 0x01],
                keyframe: i % 10 == 0,
                audio_system_peak: 0.0,
                audio_mic_peak: 0.0,
                black: false,
            })
            .collect();
        let mp4 = build_mp4(
            &Mp4VideoInput {
                width: 640,
                height: 360,
                fps: 10,
                sps: vec![0x67, 0x42, 0x00, 0x1E],
                pps: vec![0x68, 0xCE, 0x3C, 0x80],
                samples,
            },
            None,
        )
        .unwrap();
        let path = dir.join("saintclip_test.mp4");
        fs::write(&path, &mp4).unwrap();
        fs::write(dir.join("notiz.txt"), b"x").unwrap();
        fs::write(dir.join("saintclip_shot.png"), [0x89u8, b'P', b'N', b'G']).unwrap();
        let dur = mp4_duration_secs(&path).unwrap();
        assert!((dur - 6.0).abs() < 0.05, "duration {dur}");
        let clips = list_clips(&dir);
        assert_eq!(clips.len(), 2);
        let video = clips.iter().find(|c| c.kind == MediaKind::Video).unwrap();
        assert_eq!(video.file_name, "saintclip_test.mp4");
        assert!((video.duration_secs.unwrap() - 6.0).abs() < 0.05);
        let photo = clips.iter().find(|c| c.kind == MediaKind::Photo).unwrap();
        assert_eq!(photo.file_name, "saintclip_shot.png");
        assert!(photo.duration_secs.is_none());
        let mut sorted = clips.clone();
        sort_clips(&mut sorted, SortOrder::Name);
        assert_eq!(sorted[0].file_name, "saintclip_shot.png");
        assert_eq!(sorted[1].file_name, "saintclip_test.mp4");
        sort_clips(&mut sorted, SortOrder::Oldest);
        assert_eq!(sorted.len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn duration_format() {
        assert_eq!(format_duration(0.0), "0:00");
        assert_eq!(format_duration(20.4), "0:20");
        assert_eq!(format_duration(65.0), "1:05");
        assert_eq!(format_duration(3723.0), "1:02:03");
    }

    #[test]
    fn missing_dir_is_empty() {
        let clips = list_clips(Path::new("Z:\\gibt_es_nicht_saintclip"));
        assert!(clips.is_empty());
    }

    #[test]
    fn subfolders_are_listed_and_fingerprinted() {
        let dir = std::env::temp_dir().join(format!("saintclip_gallery_subtest_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("Valorant")).unwrap();
        fs::create_dir_all(dir.join("Other Games")).unwrap();
        fs::write(dir.join("Valorant").join("saintclip_a.mp4"), b"x").unwrap();
        fs::write(dir.join("Other Games").join("saintclip_b.png"), b"x").unwrap();
        let clips = list_clips(&dir);
        assert_eq!(clips.len(), 2);
        assert!(clips.iter().any(|c| {
            c.file_name == "saintclip_a.mp4"
                && c.path.parent().and_then(|p| p.file_name()).map(|n| n == "Valorant").unwrap_or(false)
        }));
        assert!(clips.iter().any(|c| c.file_name == "saintclip_b.png"));
        let fp = watch_fingerprint(&[dir.clone()], MAX_FOLDER_ENTRIES);
        assert_eq!(fp.len(), 2);
        assert!(fp.iter().any(|(k, _, _)| k.ends_with("saintclip_a.mp4")));
        assert!(fp.iter().any(|(k, _, _)| k.ends_with("saintclip_b.png")));
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod session_group_tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    fn clip(name: &str, secs: f64, id: &str, t: u64) -> ClipEntry {
        ClipEntry {
            path: PathBuf::from(format!("C:\\Clips\\{name}")),
            file_name: name.to_string(),
            modified: UNIX_EPOCH + Duration::from_secs(t),
            duration_secs: Some(secs),
            size_bytes: 100,
            kind: MediaKind::Video,
            session_id: id.to_string(),
            parts: Vec::new(),
        }
    }

    #[test]
    fn groups_parts_and_keeps_old_entries_single() {
        let clips = vec![
            clip("saintclip_long_b.mp4", 20.0, "s1", 200),
            clip("old.mp4", 5.0, "", 50),
            clip("saintclip_long_a.mp4", 10.0, "s1", 100),
            clip("one.mp4", 7.0, "solo", 300),
        ];
        let out = group_sessions(clips);
        let session = out.iter().find(|c| c.session_id == "s1").unwrap();
        assert_eq!(session.file_name, "saintclip_long_a.mp4");
        assert_eq!(session.parts.len(), 2);
        assert_eq!(session.duration_secs, Some(30.0));
        assert_eq!(session.size_bytes, 200);
        assert!(out.iter().any(|c| c.file_name == "old.mp4" && c.parts.is_empty()));
        assert!(out.iter().any(|c| c.file_name == "one.mp4" && c.parts.is_empty()));
    }
}
