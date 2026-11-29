//! Persistent state for Pastlify.
//!
//! NOTE(AI): We deliberately use two small JSON files instead of a database:
//! `settings.json` is watched by the daemon (mtime) while the settings UI runs
//! in a separate process, and `history.json` is written by the daemon only.
//! Every write goes through `atomic_write` (temp file + rename) so a crash can
//! never leave a half-written JSON document behind.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const APP_SUPPORT_DIR: &str = "Pastlify";
pub const SETTINGS_FILE: &str = "settings.json";
pub const HISTORY_FILE: &str = "history.json";

/// NOTE(AI): exactly nine normal entries fit the caret menu digits `1`–`9`.
/// Pinned snippets are stored separately and never consume a digit.  This is a
/// storage invariant, not a preference, so old hand-edited limits are ignored.
pub const HISTORY_LIMIT: usize = 9;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Modifier {
    Command,
    Control,
}

impl Default for Modifier {
    fn default() -> Self {
        Self::Command
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    En,
    Ru,
}

impl Default for Language {
    fn default() -> Self {
        Self::En
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    // NOTE(AI): serde ignores unknown fields by default.  A `history_limit`
    // left in an older settings.json is therefore accepted and dropped on the
    // next save instead of making the file unreadable.
    #[serde(default)]
    pub modifier: Modifier,
    #[serde(default = "default_long_press_ms")]
    pub long_press_ms: u64,
    #[serde(default)]
    pub autostart: bool,
    #[serde(default)]
    pub language: Language,
}

fn default_long_press_ms() -> u64 {
    300
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            modifier: Modifier::Command,
            long_press_ms: 300,
            autostart: false,
            language: Language::En,
        }
    }
}

impl Settings {
    /// Keep values inside the ranges accepted by the UI.  Loading a hand-edited
    /// file must never make the app unusable.
    pub fn sanitize(&mut self) {
        self.long_press_ms = self.long_press_ms.clamp(150, 600);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipEntry {
    pub text: String,
    #[serde(default)]
    pub created_ms: u64,
}

impl ClipEntry {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            created_ms: now_ms(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct History {
    #[serde(default)]
    pub history: Vec<ClipEntry>,
    #[serde(default)]
    pub pinned: Vec<ClipEntry>,
}

impl History {
    /// Normal history must fit the nine caret-menu digits.  Pins are untouched.
    pub fn trim(&mut self) {
        if self.history.len() > HISTORY_LIMIT {
            self.history.truncate(HISTORY_LIMIT);
        }
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Default state directory: `~/Library/Application Support/Pastlify`.
pub fn default_data_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("Library")
        .join("Application Support")
        .join(APP_SUPPORT_DIR)
}

#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
}

impl Default for Store {
    fn default() -> Self {
        Self::new(default_data_dir())
    }
}

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn settings_path(&self) -> PathBuf {
        self.root.join(SETTINGS_FILE)
    }

    pub fn history_path(&self) -> PathBuf {
        self.root.join(HISTORY_FILE)
    }

    pub fn ensure_dir(&self) -> io::Result<()> {
        fs::create_dir_all(&self.root)
    }

    pub fn load_settings(&self) -> Settings {
        match fs::read(self.settings_path()) {
            Ok(bytes) => match serde_json::from_slice::<Settings>(&bytes) {
                Ok(mut s) => {
                    s.sanitize();
                    s
                }
                Err(err) => {
                    // NOTE(AI): Never destroy user data silently.  Keep a copy
                    // of unreadable files for post-mortem debugging.
                    eprintln!("Pastlify: settings.json is corrupt ({err}); using defaults");
                    let _ = fs::copy(self.settings_path(), self.root.join("settings.corrupt.json"));
                    Settings::default()
                }
            },
            Err(_) => Settings::default(),
        }
    }

    pub fn save_settings(&self, settings: &Settings) -> io::Result<()> {
        self.ensure_dir()?;
        let mut settings = settings.clone();
        settings.sanitize();
        let bytes = serde_json::to_vec_pretty(&settings)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        atomic_write(&self.settings_path(), &bytes)
    }

    pub fn load_history(&self) -> History {
        let mut history = match fs::read(self.history_path()) {
            Ok(bytes) => serde_json::from_slice::<History>(&bytes).unwrap_or_else(|err| {
                eprintln!("Pastlify: history.json is corrupt ({err}); starting empty");
                History::default()
            }),
            Err(_) => History::default(),
        };
        history.trim();
        history
    }

    pub fn save_history(&self, history: &History) -> io::Result<()> {
        self.ensure_dir()?;
        let mut history = history.clone();
        history.trim();
        let bytes = serde_json::to_vec_pretty(&history)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        atomic_write(&self.history_path(), &bytes)
    }

    pub fn settings_modified(&self) -> Option<SystemTime> {
        fs::metadata(self.settings_path())
            .and_then(|m| m.modified())
            .ok()
    }

    pub fn autostart_plist_path() -> PathBuf {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        home.join("Library/LaunchAgents/com.mrpixoff.pastlify.plist")
    }
}

/// Atomic write: write a sibling temp file, fsync it, then rename over the
/// destination.  On macOS `rename(2)` is atomic within the same filesystem.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))?;
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(
        ".{}.tmp.{}",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("pastlify"),
        std::process::id()
    ));
    {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_store(name: &str) -> Store {
        let dir = std::env::temp_dir().join(format!(
            "pastlify-test-{}-{}-{}",
            name,
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        Store::new(dir)
    }

    #[test]
    fn atomic_settings_roundtrip() {
        let store = test_store("settings");
        let mut settings = Settings::default();
        settings.modifier = Modifier::Control;
        settings.long_press_ms = 450;
        store.save_settings(&settings).unwrap();
        assert_eq!(store.load_settings(), settings);
        assert!(store.settings_path().exists());
        // No temp files must remain after the rename.
        let leftovers: Vec<_> = fs::read_dir(store.root())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty());
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn settings_are_sanitized() {
        let store = test_store("sanitize");
        let settings = Settings {
            long_press_ms: 1,
            ..Settings::default()
        };
        store.save_settings(&settings).unwrap();
        let loaded = store.load_settings();
        assert_eq!(loaded.long_press_ms, 150);
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn legacy_history_limit_is_ignored_and_not_rewritten() {
        assert_eq!(HISTORY_LIMIT, 9);
        let store = test_store("legacy-limit");
        store.ensure_dir().unwrap();
        let legacy = r#"{
            "modifier": "command",
            "long_press_ms": 240,
            "history_limit": 10,
            "autostart": false,
            "language": "ru"
        }"#;
        fs::write(store.settings_path(), legacy).unwrap();
        let loaded = store.load_settings();
        assert_eq!(loaded.long_press_ms, 240);
        assert_eq!(loaded.language, Language::Ru);
        assert!(!store.root().join("settings.corrupt.json").exists());

        store.save_settings(&loaded).unwrap();
        let saved = fs::read_to_string(store.settings_path()).unwrap();
        assert!(!saved.contains("history_limit"));
        assert_eq!(store.load_settings(), loaded);
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn oversized_history_file_is_trimmed_to_nine_on_load() {
        assert_eq!(HISTORY_LIMIT, 9);
        let store = test_store("oversized-history");
        store.ensure_dir().unwrap();
        let oversized = History {
            history: (0..12)
                .map(|index| ClipEntry::new(format!("entry-{index}")))
                .collect(),
            pinned: vec![ClipEntry::new("pinned")],
        };
        // NOTE(AI): write the legacy document directly. save_history() already
        // trims, so using it here would make this test vacuously pass.
        let raw = serde_json::to_vec_pretty(&oversized).unwrap();
        fs::write(store.history_path(), &raw).unwrap();
        assert_eq!(
            serde_json::from_slice::<History>(&raw).unwrap().history.len(),
            12
        );

        let loaded = store.load_history();
        assert_eq!(loaded.history.len(), HISTORY_LIMIT);
        assert_eq!(loaded.history[0].text, "entry-0");
        assert_eq!(loaded.pinned.len(), 1);
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn history_roundtrip() {
        let store = test_store("history");
        let history = History {
            history: vec![ClipEntry::new("hello"), ClipEntry::new("world")],
            pinned: vec![ClipEntry::new("pinned")],
        };
        store.save_history(&history).unwrap();
        assert_eq!(store.load_history(), history);
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn corrupt_history_json_falls_back_to_empty() {
        let store = test_store("corrupt-history");
        store.ensure_dir().unwrap();
        fs::write(store.history_path(), b"{oops").unwrap();
        assert_eq!(store.load_history(), History::default());
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn autostart_plist_path_uses_stable_bundle_id() {
        let path = Store::autostart_plist_path();
        assert!(path
            .to_string_lossy()
            .ends_with("Library/LaunchAgents/com.mrpixoff.pastlify.plist"));
    }

    #[test]
    fn corrupt_json_falls_back_to_defaults() {
        let store = test_store("corrupt");
        store.ensure_dir().unwrap();
        fs::write(store.settings_path(), b"{not json").unwrap();
        assert_eq!(store.load_settings(), Settings::default());
        assert!(store.root().join("settings.corrupt.json").exists());
        let _ = fs::remove_dir_all(store.root());
    }
}
