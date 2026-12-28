//! Library metadata: albums, tags and imported clip paths in
//! `%APPDATA%\saintclip\library.json` (v1). Favorites stay in favorites.json.
//! The module also holds the pure helpers for the sequential clip import
//! (supported extensions, recursive scan, name conflicts, duplicates and
//! Medal game tags).

use crate::config::Config;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const LIBRARY_VERSION: u32 = 1;
/// Standard album shown in the sidebar. It is the normal library and cannot
/// be renamed or deleted.
pub const ALL_CLIPS: &str = "All clips";
/// Video extensions the player supports.
pub const VIDEO_EXTENSIONS: &[&str] = &["mp4", "mkv", "mov", "webm", "avi", "m4v"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ClipMeta {
    pub path: String,
    pub imported: bool,
    pub albums: Vec<String>,
    pub tags: Vec<String>,
    /// File size in bytes at import time, used as extra duplicate hint.
    pub size_bytes: u64,
    /// True when the saved clip has no audible signal (silent AAC track).
    pub no_audio: bool,
    /// Shared id of multi-part long recording segments (empty for old entries).
    pub session_id: String,
}

impl Default for ClipMeta {
    fn default() -> Self {
        Self {
            path: String::new(),
            imported: false,
            albums: Vec::new(),
            tags: Vec::new(),
            size_bytes: 0,
            no_audio: false,
            session_id: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Library {
    pub version: u32,
    pub albums: Vec<String>,
    pub clips: Vec<ClipMeta>,
}

impl Default for Library {
    fn default() -> Self {
        Self {
            version: LIBRARY_VERSION,
            albums: Vec::new(),
            clips: Vec::new(),
        }
    }
}

/// Groups indices that share a non-empty session id. Only groups with at
/// least two parts are returned; single entries and old clips without an id
/// stay separate cards.
pub fn session_group_indices(session_ids: &[String]) -> Vec<Vec<usize>> {
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for (i, raw) in session_ids.iter().enumerate() {
        let id = raw.trim();
        if id.is_empty() {
            continue;
        }
        let key = id.to_lowercase();
        if let Some((_, list)) = groups.iter_mut().find(|(k, _)| *k == key) {
            list.push(i);
        } else {
            groups.push((key, vec![i]));
        }
    }
    groups
        .into_iter()
        .filter(|(_, list)| list.len() >= 2)
        .map(|(_, list)| list)
        .collect()
}

/// Key for matching file paths on Windows (case-insensitive).
pub fn path_key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

fn path_key_str(path: &str) -> String {
    path.trim().to_lowercase()
}

/// Creates the default Medal clips folder: `%USERPROFILE%\Videos\Medal`.
pub fn medal_dir() -> PathBuf {
    let profile = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    medal_dir_for(&profile)
}

pub fn medal_dir_for(userprofile: &Path) -> PathBuf {
    userprofile.join("Videos").join("Medal")
}

/// True when the extension is one of the video formats the player supports.
pub fn is_supported_video(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            let e = e.to_ascii_lowercase();
            VIDEO_EXTENSIONS.iter().any(|x| *x == e)
        })
        .unwrap_or(false)
}

/// Lowercase, trim and collapse whitespace of one free tag. Returns None for
/// empty input.
pub fn normalize_tag(raw: &str) -> Option<String> {
    let cleaned = raw.trim().trim_start_matches('#').replace(',', " ");
    let joined = cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    if joined.is_empty() {
        return None;
    }
    let tag: String = joined.chars().take(40).collect();
    Some(tag.trim().to_string()).filter(|t| !t.is_empty())
}

/// Splits free text on comma or line breaks (Enter) into clean tag names.
pub fn parse_tags(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in input.split([',', '\n', '\r']) {
        if let Some(tag) = normalize_tag(part) {
            if !out.contains(&tag) {
                out.push(tag);
            }
        }
    }
    out
}

fn clean_tag_list(tags: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in tags {
        for tag in parse_tags(raw) {
            if !out.contains(&tag) {
                out.push(tag);
            }
        }
    }
    out.sort();
    out
}

/// True when every selected tag is present on the clip (AND filter).
pub fn matches_tag_filter(tags: &[String], selected: &[String]) -> bool {
    selected.iter().all(|want| {
        let want = want.to_lowercase();
        tags.iter().any(|have| have.to_lowercase() == want)
    })
}

/// Suggestions for the tag input: existing library tags that are not already
/// on the clip. Empty input offers existing tags, otherwise prefix/contains
/// matches for the current comma-separated token.
pub fn suggest_tags(input: &str, existing: &[String], current: &[String]) -> Vec<String> {
    let token = input
        .rsplit(',')
        .next()
        .unwrap_or("")
        .trim()
        .trim_start_matches('#')
        .to_lowercase();
    let mut prefix = Vec::new();
    let mut contains = Vec::new();
    for tag in existing {
        let t = tag.to_lowercase();
        if current.iter().any(|c| c.to_lowercase() == t) {
            continue;
        }
        if token.is_empty() {
            prefix.push(tag.clone());
        } else if t.starts_with(&token) {
            prefix.push(tag.clone());
        } else if t.contains(&token) {
            contains.push(tag.clone());
        }
    }
    prefix.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    contains.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    prefix.extend(contains);
    prefix.truncate(8);
    prefix
}

fn clean_album_name(raw: &str) -> Option<String> {
    let name = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() || name.eq_ignore_ascii_case(ALL_CLIPS) {
        return None;
    }
    Some(name.chars().take(60).collect())
}

fn same_name(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// Last path component as display name.
fn file_name_of(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "clip".to_string())
}

impl Library {
    pub fn path() -> PathBuf {
        Config::app_data_dir().join("library.json")
    }

    /// Loads the library. A missing or broken file never stops the app: it
    /// logs a WARN and returns an empty library.
    pub fn load() -> Self {
        let path = Self::path();
        let (lib, warning) = Self::load_from(&path);
        if let Some(w) = warning {
            crate::log::warn(&w);
        }
        lib
    }

    /// Returns `(library, warning)`. The caller decides where to log/display
    /// the warning. Missing and unreadable files both give an empty library.
    pub fn load_from(path: &Path) -> (Self, Option<String>) {
        match fs::read_to_string(path) {
            Ok(text) => {
                let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
                match serde_json::from_str::<Library>(text) {
                    Ok(mut lib) => {
                        lib.sanitize();
                        (lib, None)
                    }
                    Err(e) => (
                        Self::default(),
                        Some(format!(
                            "Could not read library.json ({}): {e}. Using an empty library.",
                            path.display()
                        )),
                    ),
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (
                Self::default(),
                Some(format!(
                    "Library file not found ({}). Using an empty library.",
                    path.display()
                )),
            ),
            Err(e) => (
                Self::default(),
                Some(format!(
                    "Could not read library.json ({}): {e}. Using an empty library.",
                    path.display()
                )),
            ),
        }
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::path())
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self)? + "\n";
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
        fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
        Ok(())
    }

    /// Normalizes names/tags, merges duplicate clip paths and drops empty meta.
    pub fn sanitize(&mut self) {
        self.version = LIBRARY_VERSION;
        let mut albums: Vec<String> = Vec::new();
        for a in self.albums.drain(..) {
            if let Some(name) = clean_album_name(&a) {
                if !albums.iter().any(|x| same_name(x, &name)) {
                    albums.push(name);
                }
            }
        }
        let mut clips: Vec<ClipMeta> = Vec::new();
        for mut c in self.clips.drain(..) {
            c.path = c.path.trim().to_string();
            if c.path.is_empty() {
                continue;
            }
            let mut c_albums: Vec<String> = Vec::new();
            for a in c.albums.drain(..) {
                if let Some(name) = clean_album_name(&a) {
                    if !c_albums.iter().any(|x| same_name(x, &name)) {
                        c_albums.push(name);
                    }
                }
            }
            c.albums = c_albums;
            c.tags = clean_tag_list(&c.tags);
            c.session_id = c.session_id.trim().to_string();
            // Album assignments also define the album (after manual edits).
            for a in &c.albums {
                if !albums.iter().any(|x| same_name(x, a)) {
                    albums.push(a.clone());
                }
            }
            if let Some(existing) = clips.iter_mut().find(|x| path_key_str(&x.path) == path_key_str(&c.path)) {
                existing.imported |= c.imported;
                existing.size_bytes = existing.size_bytes.max(c.size_bytes);
                if existing.session_id.is_empty() {
                    existing.session_id = c.session_id;
                }
                for a in c.albums {
                    if !existing.albums.iter().any(|x| same_name(x, &a)) {
                        existing.albums.push(a);
                    }
                }
                let mut tags = existing.tags.clone();
                tags.extend(c.tags);
                existing.tags = clean_tag_list(&tags);
            } else {
                clips.push(c);
            }
        }
        self.albums = albums;
        self.clips = clips;
    }

    pub fn album_names(&self) -> &[String] {
        &self.albums
    }

    pub fn album_exists(&self, name: &str) -> bool {
        self.albums.iter().any(|a| same_name(a, name))
    }

    /// Creates an album. Returns the stored name, or None for an empty or
    /// reserved name. Existing names are returned as stored.
    pub fn add_album(&mut self, name: &str) -> Option<String> {
        let name = clean_album_name(name)?;
        if let Some(existing) = self.albums.iter().find(|a| same_name(a, &name)) {
            return Some(existing.clone());
        }
        self.albums.push(name.clone());
        Some(name)
    }

    /// Renames an album and all of its clip assignments.
    pub fn rename_album(&mut self, old: &str, new: &str) -> std::result::Result<(), String> {
        let Some(new_name) = clean_album_name(new) else {
            return Err("Enter a valid album name.".to_string());
        };
        let Some(old_name) = self.albums.iter().find(|a| same_name(a, old)).cloned() else {
            return Err("Album not found.".to_string());
        };
        if !same_name(&old_name, &new_name)
            && self.albums.iter().any(|a| same_name(a, &new_name))
        {
            return Err("An album with this name already exists.".to_string());
        }
        if same_name(&old_name, &new_name) {
            // Only case/space changes: update stored spelling.
            for a in &mut self.albums {
                if same_name(a, &old_name) {
                    *a = new_name.clone();
                }
            }
            for c in &mut self.clips {
                for a in &mut c.albums {
                    if same_name(a, &old_name) {
                        *a = new_name.clone();
                    }
                }
            }
            return Ok(());
        }
        for a in &mut self.albums {
            if same_name(a, &old_name) {
                *a = new_name.clone();
            }
        }
        for c in &mut self.clips {
            for a in &mut c.albums {
                if same_name(a, &old_name) {
                    *a = new_name.clone();
                }
            }
        }
        Ok(())
    }

    /// Deletes an album and removes only its assignments; clips stay.
    pub fn delete_album(&mut self, name: &str) -> bool {
        if name.trim().eq_ignore_ascii_case(ALL_CLIPS) {
            return false;
        }
        let before = self.albums.len();
        self.albums.retain(|a| !same_name(a, name));
        let mut changed = self.albums.len() != before;
        for c in &mut self.clips {
            let n = c.albums.len();
            c.albums.retain(|a| !same_name(a, name));
            changed |= c.albums.len() != n;
        }
        changed
    }

    fn clip_mut(&mut self, path: &Path) -> Option<&mut ClipMeta> {
        let key = path_key(path);
        self.clips.iter_mut().find(|c| path_key_str(&c.path) == key)
    }

    pub fn clip(&self, path: &Path) -> Option<&ClipMeta> {
        let key = path_key(path);
        self.clips.iter().find(|c| path_key_str(&c.path) == key)
    }

    /// Adds or updates metadata for one clip.
    pub fn add_clip(
        &mut self,
        path: &Path,
        imported: bool,
        albums: &[String],
        tags: &[String],
        size_bytes: u64,
    ) {
        let raw_path = path.to_string_lossy().into_owned();
        let clean_albums: Vec<String> = albums
            .iter()
            .filter_map(|a| clean_album_name(a))
            .collect();
        let clean_tags = clean_tag_list(tags);
        for a in &clean_albums {
            if !self.album_exists(a) {
                self.albums.push(a.clone());
            }
        }
        if let Some(existing) = self.clip_mut(path) {
            existing.imported |= imported;
            existing.size_bytes = existing.size_bytes.max(size_bytes);
            for a in clean_albums {
                if !existing.albums.iter().any(|x| same_name(x, &a)) {
                    existing.albums.push(a);
                }
            }
            let mut tags = existing.tags.clone();
            tags.extend(clean_tags);
            existing.tags = clean_tag_list(&tags);
            return;
        }
        self.clips.push(ClipMeta {
            path: raw_path,
            imported,
            albums: clean_albums,
            tags: clean_tags,
            size_bytes,
            no_audio: false,
            session_id: String::new(),
        });
    }

    /// Shared session id of a clip, or empty when it is a normal single clip.
    pub fn session_id(&self, path: &Path) -> String {
        self.clip(path).map(|c| c.session_id.clone()).unwrap_or_default()
    }

    /// Stores a session id for a saved long recording segment.
    pub fn set_session_id(&mut self, path: &Path, session_id: &str) {
        let id = session_id.trim();
        if id.is_empty() {
            return;
        }
        if let Some(existing) = self.clip_mut(path) {
            if existing.session_id.is_empty() {
                existing.session_id = id.to_string();
            }
            return;
        }
        self.clips.push(ClipMeta {
            path: path.to_string_lossy().into_owned(),
            session_id: id.to_string(),
            ..ClipMeta::default()
        });
    }

    /// True when the clip was saved without audible signal.
    pub fn has_no_audio(&self, path: &Path) -> bool {
        self.clip(path).map(|c| c.no_audio).unwrap_or(false)
    }

    /// Marks a saved clip as "no audio" (or clears the mark). Creates a
    /// metadata entry only when the mark is set.
    pub fn set_no_audio(&mut self, path: &Path, no_audio: bool) {
        if let Some(existing) = self.clip_mut(path) {
            existing.no_audio = no_audio;
            return;
        }
        if !no_audio {
            return;
        }
        self.add_clip(path, false, &[], &[], 0);
        if let Some(existing) = self.clip_mut(path) {
            existing.no_audio = true;
        }
    }

    pub fn tags_for(&self, path: &Path) -> &[String] {
        self.clip(path).map(|c| c.tags.as_slice()).unwrap_or(&[])
    }

    /// Adds one cleaned tag when it is not already present (no duplicates).
    pub fn add_tag(&mut self, path: &Path, raw: &str) -> bool {
        let Some(tag) = normalize_tag(raw) else {
            return false;
        };
        let mut tags = self.tags_for(path).to_vec();
        if tags.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
            return false;
        }
        tags.push(tag);
        self.set_tags(path, &tags);
        true
    }

    #[allow(dead_code)]
    pub fn albums_for(&self, path: &Path) -> &[String] {
        self.clip(path).map(|c| c.albums.as_slice()).unwrap_or(&[])
    }

    #[allow(dead_code)]
    pub fn is_imported(&self, path: &Path) -> bool {
        self.clip(path).map(|c| c.imported).unwrap_or(false)
    }

    /// Lists one existing clip in the library with file name, date and size
    /// (the file list itself is scanned from disk). Clips without any metadata
    /// stay listed with an empty tag and album list, so nothing on disk is
    /// missing from library.json. Returns true when the entry was added or its
    /// stored size was filled in.
    pub fn ensure_listed(&mut self, path: &Path, size_bytes: u64) -> bool {
        if let Some(existing) = self.clip_mut(path) {
            if existing.size_bytes == 0 && size_bytes > 0 {
                existing.size_bytes = size_bytes;
                return true;
            }
            return false;
        }
        self.clips.push(ClipMeta {
            path: path.to_string_lossy().into_owned(),
            size_bytes,
            ..ClipMeta::default()
        });
        true
    }

    /// Replaces the tag list of a clip. The entry stays listed even when the
    /// last tag is removed (the clip itself is still on disk).
    pub fn set_tags(&mut self, path: &Path, tags: &[String]) {
        let clean = clean_tag_list(tags);
        if let Some(existing) = self.clip_mut(path) {
            existing.tags = clean;
            return;
        }
        if clean.is_empty() {
            return;
        }
        self.add_clip(path, false, &[], &clean, 0);
    }

    pub fn add_clip_to_album(&mut self, path: &Path, album: &str) -> bool {
        let Some(album) = self.add_album(album) else {
            return false;
        };
        if let Some(existing) = self.clip_mut(path) {
            if !existing.albums.iter().any(|a| same_name(a, &album)) {
                existing.albums.push(album);
            }
            return true;
        }
        self.add_clip(path, false, &[album], &[], 0);
        true
    }

    /// Removes one album assignment. The clip entry stays listed.
    pub fn remove_clip_from_album(&mut self, path: &Path, album: &str) {
        if let Some(existing) = self.clip_mut(path) {
            existing.albums.retain(|a| !same_name(a, album));
        }
    }

    pub fn clip_in_album(&self, path: &Path, album: &str) -> bool {
        self.clip(path)
            .map(|c| c.albums.iter().any(|a| same_name(a, album)))
            .unwrap_or(false)
    }

    /// Removes a clip entry from the library. Never touches the file.
    pub fn remove_clip(&mut self, path: &Path) -> bool {
        let key = path_key(path);
        let before = self.clips.len();
        self.clips.retain(|c| path_key_str(&c.path) != key);
        self.clips.len() != before
    }

    /// Follows a file rename so album assignments and tags stay attached.
    pub fn rename_clip(&mut self, old: &Path, new: &Path) {
        let old_key = path_key(old);
        let new_key = path_key(new);
        let new_raw = new.to_string_lossy().into_owned();
        // A rename that only changes the letter case keeps the same key (Windows
        // paths are case-insensitive). Still store the new spelling so the
        // gallery shows it after a restart.
        if old_key == new_key {
            for c in &mut self.clips {
                if path_key_str(&c.path) == old_key {
                    c.path = new_raw.clone();
                }
            }
            return;
        }
        let new_meta = self
            .clips
            .iter()
            .find(|c| path_key_str(&c.path) == old_key)
            .cloned();
        // Remove a stale entry at the destination, then move the old meta.
        self.clips.retain(|c| {
            let key = path_key_str(&c.path);
            key != old_key && key != new_key
        });
        if let Some(mut meta) = new_meta {
            meta.path = new_raw;
            self.clips.push(meta);
        }
    }

    /// All tags that occur on any clip, sorted alphabetically.
    pub fn all_tags(&self) -> Vec<String> {
        let mut set: BTreeSet<String> = BTreeSet::new();
        for c in &self.clips {
            for tag in &c.tags {
                set.insert(tag.clone());
            }
        }
        set.into_iter().collect()
    }
}

// ----------------------------------------------------------------------
// Import helpers
// ----------------------------------------------------------------------

#[derive(Debug, Default, Clone)]
pub struct ScanResult {
    pub files: Vec<PathBuf>,
    pub unsupported: Vec<PathBuf>,
}

/// Reads the given files/folders. Folders are read recursively. Supported
/// video files go to `files`, other files go to `unsupported`.
pub fn collect_import_files(paths: &[PathBuf]) -> ScanResult {
    let mut out = ScanResult::default();
    for path in paths {
        collect_one(path, &mut out);
    }
    out
}

fn collect_one(path: &Path, out: &mut ScanResult) {
    let Ok(meta) = fs::metadata(path) else {
        out.unsupported.push(path.to_path_buf());
        return;
    };
    if meta.is_file() {
        if is_supported_video(path) {
            out.files.push(path.to_path_buf());
        } else {
            out.unsupported.push(path.to_path_buf());
        }
        return;
    }
    if !meta.is_dir() {
        return;
    }
    let Ok(rd) = fs::read_dir(path) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort_by(|a, b| {
        a.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase()
            .cmp(&b.file_name().unwrap_or_default().to_string_lossy().to_lowercase())
    });
    for p in entries {
        let Ok(ft) = fs::symlink_metadata(&p) else {
            continue;
        };
        if ft.file_type().is_symlink() {
            continue;
        }
        if ft.is_dir() {
            collect_one(&p, out);
        } else if ft.is_file() {
            if is_supported_video(&p) {
                out.files.push(p);
            } else {
                out.unsupported.push(p);
            }
        }
    }
}

/// True when `dir` already holds `file_name` with exactly `size` bytes.
/// This is the duplicate rule for import: same file name and same size.
pub fn is_duplicate_in_dir(dir: &Path, file_name: &str, size: u64) -> bool {
    let Ok(rd) = fs::read_dir(dir) else {
        return false;
    };
    for entry in rd.flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .eq_ignore_ascii_case(file_name)
        {
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() && meta.len() == size {
                    return true;
                }
            }
        }
    }
    false
}

fn name_exists(dir: &Path, file_name: &str) -> bool {
    let direct = dir.join(file_name);
    if direct.exists() {
        return true;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return false;
    };
    rd.flatten()
        .any(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(file_name))
}

/// Conflict-free destination: `name.mp4`, `name (2).mp4`, `name (3).mp4`, ...
pub fn unique_dest_path(dir: &Path, file_name: &str) -> PathBuf {
    if !name_exists(dir, file_name) {
        return dir.join(file_name);
    }
    let p = Path::new(file_name);
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| file_name.to_string());
    let ext = p
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_default();
    for n in 2u32.. {
        let candidate = if ext.is_empty() {
            format!("{stem} ({n})")
        } else {
            format!("{stem} ({n}).{ext}")
        };
        if !name_exists(dir, &candidate) {
            return dir.join(candidate);
        }
    }
    dir.join(file_name)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportCopy {
    Imported(PathBuf),
    Duplicate,
}

/// Copies one supported video into the library folder. A duplicate (same
/// file name and size already in the folder) is skipped. Name conflicts get
/// `name (2).ext`.
pub fn import_one(source: &Path, library_dir: &Path) -> Result<ImportCopy> {
    import_one_with(source, library_dir, |s, d| fs::copy(s, d))
}

fn import_one_with<F: Fn(&Path, &Path) -> std::io::Result<u64>>(
    source: &Path,
    library_dir: &Path,
    copy: F,
) -> Result<ImportCopy> {
    let meta = fs::metadata(source).with_context(|| format!("reading {}", source.display()))?;
    let file_name = file_name_of(source);
    fs::create_dir_all(library_dir)
        .with_context(|| format!("creating {}", library_dir.display()))?;
    if is_duplicate_in_dir(library_dir, &file_name, meta.len()) {
        return Ok(ImportCopy::Duplicate);
    }
    let dest = unique_dest_path(library_dir, &file_name);
    // Source and destination must not be the same file (for example when a
    // file already inside the library is picked with another size entry).
    if path_key(source) == path_key(&dest) {
        return Ok(ImportCopy::Duplicate);
    }
    if let Err(e) = copy(source, &dest) {
        // Never leave a half-copied file (disk full, source removed) in the library.
        let _ = fs::remove_file(&dest);
        return Err(e).with_context(|| {
            format!("copying {} to {}", source.display(), dest.display())
        });
    }
    Ok(ImportCopy::Imported(dest))
}

fn is_generic_folder(name: &str) -> bool {
    let n = name.trim().to_lowercase();
    matches!(
        n.as_str(),
        "medal" | "videos" | "video" | "clips" | "clip" | "captures" | "capture"
            | "highlights" | "screenshots" | "desktop" | "documents" | "downloads"
    ) || n.is_empty()
}

fn folder_game_tag(name: &str) -> Option<String> {
    if is_generic_folder(name) {
        return None;
    }
    let lower = name.trim().to_lowercase();
    // Skip pure date/time folders such as 2024-12-19 or 20241219.
    let has_alpha = lower.chars().any(|c| c.is_alphabetic());
    if !has_alpha {
        return None;
    }
    normalize_tag(name)
}

fn filename_game_tag(stem: &str) -> Option<String> {
    let stem = stem.trim();
    if stem.is_empty() {
        return None;
    }
    // Medal-like names often start with the game, followed by a date/time:
    // "Valorant 2024-12-19 18-30-00" or "CS2_20241219_...".
    let bytes: Vec<char> = stem.chars().collect();
    let mut date_start = None;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j - i >= 4 {
                date_start = Some(i);
                break;
            }
            i = j;
        } else {
            i += 1;
        }
    }
    if let Some(idx) = date_start {
        let mut prefix: String = bytes[..idx].iter().collect();
        loop {
            let trimmed = prefix.trim_end_matches(|c: char| {
                c.is_whitespace() || matches!(c, '_' | '-' | '.' | '(' | ')' | '[' | ']')
            });
            if trimmed.len() != prefix.len() {
                prefix = trimmed.to_string();
            }
            if let Some(pos) = prefix.rfind(char::is_whitespace) {
                let last = &prefix[pos + 1..];
                if !last.is_empty() && !last.chars().any(|c| c.is_alphabetic()) {
                    prefix = prefix[..pos].trim_end().to_string();
                    continue;
                }
            }
            break;
        }
        if let Some(tag) = normalize_tag(&prefix) {
            if !is_generic_folder(&tag) && tag.chars().count() >= 2 {
                return Some(tag);
            }
        }
    }
    // Otherwise accept a short "Game - rest" prefix only when it is not a
    // generic word and consists of letters/digits/spaces.
    let first = stem
        .split(['_', '-', ' '])
        .next()
        .unwrap_or("")
        .trim();
    if first.chars().all(|c| c.is_alphanumeric()) {
        if let Some(tag) = normalize_tag(first) {
            if !is_generic_folder(&tag)
                && tag.chars().any(|c| c.is_alphabetic())
                && tag.chars().count() >= 3
                && stem.len() > first.len()
            {
                return Some(tag);
            }
        }
    }
    None
}

/// Tries to take a game name as tag from a Medal clip path: a non-generic
/// folder below `medal_root` wins, otherwise a game prefix in the file name.
pub fn game_tag_from_path(path: &Path, medal_root: &Path) -> Option<String> {
    if let Ok(rel) = path.strip_prefix(medal_root) {
        let dirs: Vec<String> = rel
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect();
        if dirs.len() > 1 {
            for dir in &dirs[..dirs.len() - 1] {
                if let Some(tag) = folder_game_tag(dir) {
                    return Some(tag);
                }
            }
        }
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    filename_game_tag(&stem)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "saintclip_library_test_{}_{}",
            tag,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn tags_are_lowercase_split_and_filtered() {
        assert_eq!(parse_tags(" Valorant, CLUTCH , valorant\nAce "), vec!["valorant", "clutch", "ace"]);
        assert_eq!(normalize_tag("  #Best   Moment "), Some("best moment".to_string()));
        assert_eq!(normalize_tag(" , "), None);
        let tags = vec!["valorant".to_string(), "clutch".to_string()];
        assert!(matches_tag_filter(
            &tags,
            &["VALORANT".to_string(), "clutch".to_string()]
        ));
        assert!(!matches_tag_filter(&tags, &["ace".to_string()]));
        let existing = vec!["ace".to_string(), "clutch".to_string(), "valorant".to_string()];
        assert_eq!(
            suggest_tags("va", &existing, &[]),
            vec!["valorant".to_string()]
        );
        assert_eq!(
            suggest_tags("", &existing, &["ace".to_string()]),
            vec!["clutch".to_string(), "valorant".to_string()]
        );
    }

    #[test]
    fn albums_assign_multiple_clips_and_keep_clips() {
        let mut lib = Library::default();
        assert_eq!(lib.add_album("Best moments").as_deref(), Some("Best moments"));
        assert_eq!(lib.add_album("best moments").as_deref(), Some("Best moments"));
        assert!(lib.add_album(ALL_CLIPS).is_none());
        assert!(lib.add_album("   ").is_none());
        let p1 = Path::new(r"C:\Videos\a.mp4");
        let p2 = Path::new(r"C:\Videos\b.mp4");
        assert!(lib.add_clip_to_album(p1, "Best moments"));
        assert!(lib.add_clip_to_album(p2, "Best moments"));
        assert!(lib.add_clip_to_album(p1, "Valorant"));
        assert!(lib.clip_in_album(p1, "Best moments"));
        assert!(lib.clip_in_album(p1, "Valorant"));
        lib.rename_album("Best moments", "Favorites 2").unwrap();
        assert!(lib.clip_in_album(p1, "Favorites 2"));
        assert!(lib.clip_in_album(p2, "Favorites 2"));
        assert!(!lib.clip_in_album(p1, "Best moments"));
        assert!(lib.album_names().iter().any(|a| a == "Favorites 2"));
        assert!(!lib.delete_album(ALL_CLIPS));
        assert!(lib.delete_album("Favorites 2"));
        assert!(!lib.clip_in_album(p1, "Favorites 2"));
        // Other assignments and clips stay after deleting one album.
        assert!(lib.clip_in_album(p1, "Valorant"));
        assert!(lib.clip_in_album(p2, "Valorant") == false);
        // The clip remains in the library metadata because it has another album.
        assert!(lib.clip(p1).is_some());
    }

    #[test]
    fn tags_and_albums_save_and_load_roundtrip() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("library.json");
        let mut lib = Library::default();
        lib.add_album("A").unwrap();
        lib.add_clip(Path::new(r"C:\Videos\a.mp4"), true, &["A".to_string()], &["Valorant".to_string(), "ace".to_string()], 123);
        lib.set_tags(Path::new(r"C:\Videos\a.mp4"), &["CLUTCH".to_string(), "val".to_string()]);
        lib.save_to(&path).unwrap();
        let (loaded, warn) = Library::load_from(&path);
        assert!(warn.is_none());
        assert_eq!(loaded.version, LIBRARY_VERSION);
        assert_eq!(loaded.tags_for(Path::new(r"C:\Videos\a.mp4")), &["clutch".to_string(), "val".to_string()]);
        assert!(loaded.is_imported(Path::new(r"C:\Videos\a.mp4")));
        assert_eq!(loaded.all_tags(), vec!["clutch".to_string(), "val".to_string()]);
        // Path matching is case-insensitive.
        assert_eq!(loaded.tags_for(Path::new(r"c:\videos\A.MP4")).len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn broken_or_missing_library_is_empty_with_warning() {
        let dir = temp_dir("broken");
        let missing = dir.join("missing.json");
        let (lib, warn) = Library::load_from(&missing);
        assert!(lib.clips.is_empty() && lib.albums.is_empty());
        assert!(warn.unwrap().contains("empty library"));
        let broken = dir.join("library.json");
        fs::write(&broken, "{ not json").unwrap();
        let (lib, warn) = Library::load_from(&broken);
        assert!(lib.clips.is_empty() && lib.albums.is_empty());
        assert!(warn.unwrap().contains("Could not read library.json"));
        // Invalid entries are cleaned, album references are kept valid.
        fs::write(
            &broken,
            r#"{"version":9,"albums":["All clips",""],"clips":[{"path":"C:\\x.mp4","albums":["Clips"],"tags":["A","a",""]},{"path":"C:\\x.mp4","imported":true,"tags":["B"]}]}"#,
        )
        .unwrap();
        let (lib, warn) = Library::load_from(&broken);
        assert!(warn.is_none());
        assert_eq!(lib.clips.len(), 1);
        assert!(lib.is_imported(Path::new(r"C:\x.mp4")));
        assert_eq!(lib.tags_for(Path::new(r"C:\x.mp4")), &["a".to_string(), "b".to_string()]);
        assert!(lib.album_names().iter().any(|a| a == "Clips"));
        assert!(!lib.album_names().iter().any(|a| a == ALL_CLIPS));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rename_clip_moves_metadata() {
        let mut lib = Library::default();
        let old = Path::new(r"C:\Videos\old.mp4");
        let new = Path::new(r"C:\Videos\new.mp4");
        lib.add_clip(old, false, &["A".to_string()], &["tag".to_string()], 0);
        lib.rename_clip(old, new);
        assert!(lib.clip(old).is_none());
        assert_eq!(lib.tags_for(new), &["tag".to_string()]);
        assert_eq!(lib.albums_for(new), &["A".to_string()]);
    }

    #[test]
    fn rename_clip_updates_case_only_rename() {
        let mut lib = Library::default();
        let old = Path::new(r"C:\Videos\clip.mp4");
        let new = Path::new(r"C:\Videos\Clip.mp4");
        lib.add_clip(old, false, &["A".to_string()], &["tag".to_string()], 0);
        lib.rename_clip(old, new);
        let stored = &lib.clips[0].path;
        assert_eq!(stored, r"C:\Videos\Clip.mp4");
        assert!(!stored.contains("\\clip.mp4"));
        assert_eq!(lib.tags_for(new), &["tag".to_string()]);
    }

    #[test]
    fn failed_import_removes_partial_copy() {
        let src_dir = std::env::temp_dir().join(format!("sc_import_src_{}", std::process::id()));
        let dst_dir = std::env::temp_dir().join(format!("sc_import_dst_{}", std::process::id()));
        let _ = fs::remove_dir_all(&src_dir);
        let _ = fs::remove_dir_all(&dst_dir);
        fs::create_dir_all(&src_dir).unwrap();
        let source = src_dir.join("clip.mp4");
        fs::write(&source, b"0123456789").unwrap();
        // Simulate a copy that dies halfway (disk full): the destination file
        // is created and then the copy reports an error.
        let res = import_one_with(&source, &dst_dir, |_s, d| {
            fs::write(d, b"0123")?;
            Err(std::io::Error::new(std::io::ErrorKind::WriteZero, "disk full"))
        });
        assert!(res.is_err());
        let left: Vec<_> = fs::read_dir(&dst_dir).unwrap().collect();
        assert!(left.is_empty(), "partial copy was left behind");
        let _ = fs::remove_dir_all(&src_dir);
        let _ = fs::remove_dir_all(&dst_dir);
    }

    #[test]
    fn add_tag_skips_duplicates_and_empty_tags() {
        let mut lib = Library::default();
        let p = Path::new(r"C:\Videos\clip.mp4");
        assert!(lib.add_tag(p, "cs2"));
        assert!(!lib.add_tag(p, "CS2"));
        assert!(!lib.add_tag(p, "   "));
        assert!(lib.add_tag(p, "Valorant"));
        assert_eq!(lib.tags_for(p), &["cs2".to_string(), "valorant".to_string()]);
    }

    #[test]
    fn supported_video_extensions() {
        for ext in ["mp4", "MKV", "mov", "WebM", "avi", "M4V"] {
            assert!(is_supported_video(Path::new(&format!("C:\\clip.{ext}"))));
        }
        assert!(!is_supported_video(Path::new(r"C:\clip.txt")));
        assert!(!is_supported_video(Path::new(r"C:\clip")));
        assert!(!is_supported_video(Path::new(r"C:\clip.png")));
    }

    #[test]
    fn recursive_scan_finds_supported_files_and_skips_others() {
        let dir = temp_dir("scan");
        fs::create_dir_all(dir.join("game").join("sub")).unwrap();
        fs::write(dir.join("game").join("a.mp4"), b"a").unwrap();
        fs::write(dir.join("game").join("sub").join("b.mkv"), b"bb").unwrap();
        fs::write(dir.join("game").join("note.txt"), b"x").unwrap();
        fs::write(dir.join("game").join("sub").join("image.png"), b"x").unwrap();
        let result = collect_import_files(&[dir.join("game")]);
        assert_eq!(result.files.len(), 2);
        assert_eq!(result.unsupported.len(), 2);
        assert!(result.files.iter().any(|p| p.ends_with("a.mp4")));
        assert!(result.files.iter().any(|p| p.ends_with("b.mkv")));
        // A directly passed unsupported file is reported.
        let direct = collect_import_files(&[dir.join("game").join("note.txt")]);
        assert!(direct.files.is_empty());
        assert_eq!(direct.unsupported.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_copies_renames_conflicts_and_skips_duplicates() {
        let dir = temp_dir("import");
        let src = dir.join("src");
        let lib = dir.join("lib");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&lib).unwrap();
        let src_file = src.join("clip.mp4");
        fs::write(&src_file, b"video one").unwrap();
        let first = import_one(&src_file, &lib).unwrap();
        let ImportCopy::Imported(dest1) = first else {
            panic!("first import must copy");
        };
        assert_eq!(dest1.file_name().unwrap(), "clip.mp4");
        // Same name + same size is a duplicate.
        let again = import_one(&src_file, &lib).unwrap();
        assert_eq!(again, ImportCopy::Duplicate);
        // Same name, different size gets "clip (2).mp4".
        fs::write(&src_file, b"video two, longer").unwrap();
        let second = import_one(&src_file, &lib).unwrap();
        let ImportCopy::Imported(dest2) = second else {
            panic!("changed file must import with a new name");
        };
        assert_eq!(dest2.file_name().unwrap(), "clip (2).mp4");
        // Existing file with another extension keeps its extension.
        fs::write(src.join("clip.mkv"), b"mkv data").unwrap();
        let third = import_one(&src.join("clip.mkv"), &lib).unwrap();
        let ImportCopy::Imported(dest3) = third else {
            panic!("mkv must import");
        };
        assert_eq!(dest3.file_name().unwrap(), "clip.mkv");
        assert_eq!(fs::read(&dest1).unwrap(), b"video one");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clips_without_metadata_stay_listed() {
        let mut lib = Library::default();
        // A video without tags, album or import flag (for example an old
        // recording such as 134509.mp4) is still listed with its size.
        let p = Path::new(r"C:\Videos\134509.mp4");
        assert!(lib.ensure_listed(p, 1234));
        assert!(!lib.ensure_listed(p, 1234));
        assert_eq!(lib.clip(p).unwrap().size_bytes, 1234);
        assert!(lib.tags_for(p).is_empty());
        assert!(lib.albums_for(p).is_empty());
        // Setting and clearing tags or albums must not remove the listed clip.
        assert!(lib.add_tag(p, "test"));
        lib.set_tags(p, &[]);
        assert!(lib.clip(p).is_some());
        assert!(lib.clip_mut(p).is_some());
        lib.add_clip_to_album(p, "A");
        lib.remove_clip_from_album(p, "A");
        assert!(lib.clip(p).is_some());
        // A zero size is filled in later; remove_clip still removes entries.
        let q = Path::new(r"C:\Videos\new.mp4");
        assert!(lib.ensure_listed(q, 0));
        assert!(lib.ensure_listed(q, 99));
        assert_eq!(lib.clip(q).unwrap().size_bytes, 99);
        assert!(lib.remove_clip(q));
        assert!(lib.clip(q).is_none());
    }

    #[test]
    fn medal_tags_come_from_folder_or_filename() {
        let root = Path::new(r"C:\Users\u\Videos\Medal");
        assert_eq!(
            game_tag_from_path(Path::new(r"C:\Users\u\Videos\Medal\Valorant\clip.mp4"), root),
            Some("valorant".to_string())
        );
        assert_eq!(
            game_tag_from_path(Path::new(r"C:\Users\u\Videos\Medal\Fortnite\2024\clip.mp4"), root),
            Some("fortnite".to_string())
        );
        assert_eq!(
            game_tag_from_path(Path::new(r"C:\Users\u\Videos\Medal\CS2_20241219_181500.mp4"), root),
            Some("cs2".to_string())
        );
        assert_eq!(
            game_tag_from_path(Path::new(r"C:\Users\u\Videos\Medal\20241219_181500.mp4"), root),
            None
        );
        assert_eq!(
            medal_dir_for(Path::new(r"C:\Users\u")),
            PathBuf::from(r"C:\Users\u\Videos\Medal")
        );
    }
}

#[cfg(test)]
mod session_tests {
    use super::*;

    #[test]
    fn session_groups_only_shared_nonempty_ids() {
        let ids = vec![
            "s1".to_string(),
            "".to_string(),
            "S1".to_string(),
            "s2".to_string(),
            "s3".to_string(),
            "s3".to_string(),
        ];
        let groups = session_group_indices(&ids);
        assert_eq!(groups, vec![vec![0, 2], vec![4, 5]]);
    }
}
