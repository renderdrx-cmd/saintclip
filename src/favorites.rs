//! Favoriten der Galerie: kleine JSON-Liste der Dateinamen in
//! `%APPDATA%\saintclip\favorites.json` (nicht in config.json).

use crate::config::Config;
use anyhow::{Context, Result};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct Favorites {
    names: HashSet<String>,
}

impl Favorites {
    pub fn load() -> Self {
        Self::load_from(&Self::path())
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(text) = fs::read_to_string(path) else {
            return Self::default();
        };
        let list: Vec<String> = serde_json::from_str(&text).unwrap_or_default();
        Self {
            names: list.into_iter().map(|n| n.to_lowercase()).collect(),
        }
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::path())
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut list: Vec<&String> = self.names.iter().collect();
        list.sort();
        let text = serde_json::to_string_pretty(&list)? + "\n";
        fs::write(path, text).with_context(|| format!("writing {}", path.display()))?;
        Ok(())
    }

    pub fn contains(&self, file_name: &str) -> bool {
        self.names.contains(&file_name.to_lowercase())
    }

    fn clip_key(path: &Path) -> String {
        path.to_string_lossy().to_lowercase()
    }

    /// True when the clip path is a favourite. Old favorites.json entries
    /// store only the file name and still match as fallback.
    pub fn contains_clip(&self, path: &Path, file_name: &str) -> bool {
        self.names.contains(&Self::clip_key(path)) || self.contains(file_name)
    }

    /// Sets a favourite on/off for the full path; also clears an old
    /// file-name entry when switching off.
    pub fn set_clip(&mut self, path: &Path, file_name: &str, on: bool) -> bool {
        let key = Self::clip_key(path);
        let changed = if on {
            self.names.insert(key)
        } else {
            self.names.remove(&key)
        };
        let old_removed = if !on {
            self.names.remove(&file_name.to_lowercase())
        } else {
            false
        };
        changed || old_removed
    }


    /// Drops all favourites whose name is not kept. Returns true on change.
    pub fn retain_names<F: Fn(&str) -> bool>(&mut self, keep: F) -> bool {
        let before = self.names.len();
        self.names.retain(|n| keep(n));
        self.names.len() != before
    }

    /// Sets a favourite on or off and returns true when it changed.
    pub fn set(&mut self, file_name: &str, on: bool) -> bool {
        let key = file_name.to_lowercase();
        if on {
            self.names.insert(key)
        } else {
            self.names.remove(&key)
        }
    }

    /// Schaltet den Favorit um und liefert den neuen Zustand.
    #[allow(dead_code)]
    pub fn toggle(&mut self, file_name: &str) -> bool {
        let key = file_name.to_lowercase();
        if self.names.remove(&key) {
            false
        } else {
            self.names.insert(key);
            true
        }
    }

    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.names.len()
    }

    fn path() -> PathBuf {
        Config::app_data_dir().join("favorites.json")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_and_persist() {
        let path = std::env::temp_dir().join(format!("saintclip_fav_test_{}.json", std::process::id()));
        let _ = fs::remove_file(&path);
        let mut f = Favorites::default();
        assert!(f.toggle("Clip_One.mp4"));
        assert!(f.contains("clip_one.MP4"));
        assert!(f.toggle("clip_one.mp4") == false);
        assert!(!f.contains("clip_one.mp4"));
        assert!(f.toggle("saintclip_shot.png"));
        f.save_to(&path).unwrap();
        let loaded = Favorites::load_from(&path);
        assert!(loaded.contains("saintclip_shot.png"));
        assert_eq!(loaded.len(), 1);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn set_favourite_is_idempotent() {
        let mut f = Favorites::default();
        assert!(f.set("Clip.MP4", true));
        assert!(!f.set("clip.mp4", true));
        assert!(f.contains("clip.mp4"));
        assert!(!f.set("missing.mp4", false));
        assert!(f.set("clip.mp4", false));
        assert!(!f.contains("clip.mp4"));
    }

    #[test]
    fn retain_names_drops_missing_favourites() {
        let mut f = Favorites::default();
        f.set("one.mp4", true);
        f.set("two.png", true);
        assert!(f.retain_names(|n| n == "one.mp4"));
        assert!(f.contains("one.mp4"));
        assert!(!f.contains("two.png"));
        assert!(!f.retain_names(|_| true));
    }
}
