//! Persistent state for Pastlify.
//!
//! NOTE(AI): We deliberately use two small JSON files instead of a database:
//! `settings.json` is watched by the daemon (mtime) while the settings UI runs
//! in a separate process, and `history.json` is written by the daemon only.
//! Every write goes through `atomic_write` (temp file + rename) so a crash can
//! never leave a half-written JSON document behind.

use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

use crate::cache_manager::ImageCache;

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
    #[serde(default = "default_image_cache_limit_mb")]
    pub image_cache_limit_mb: u64,
}

fn default_long_press_ms() -> u64 {
    300
}

fn default_image_cache_limit_mb() -> u64 {
    500
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            modifier: Modifier::Command,
            long_press_ms: 300,
            autostart: false,
            language: Language::En,
            image_cache_limit_mb: default_image_cache_limit_mb(),
        }
    }
}

impl Settings {
    /// Keep values inside the ranges accepted by the UI.  Loading a hand-edited
    /// file must never make the app unusable.
    pub fn sanitize(&mut self) {
        self.long_press_ms = self.long_press_ms.clamp(150, 600);
        self.image_cache_limit_mb = self.image_cache_limit_mb.clamp(50, 10_240);
    }
}

/// A clipboard entry's typed content.  Image bytes never live here: only the
/// path to a PNG in the image cache does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContentPayload {
    Text { text: String },
    ImageCachePath { path: PathBuf },
    FileUrls { files: Vec<FileRef> },
}

/// Preview length is deliberately longer than the 36-character menu title so
/// the menu keeps full control of its own truncation.
const PREVIEW_CHARS: usize = 120;

impl ContentPayload {
    /// The full text, for text payloads only.
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text { text } => Some(text),
            _ => None,
        }
    }

    /// A display-only, shortened preview used for menu titles.
    pub fn preview(&self) -> String {
        match self {
            Self::Text { text } => text.chars().take(PREVIEW_CHARS).collect(),
            // NOTE(AI): capture supplies a language-neutral dimension string.
            // This is only the fallback for migrated or hand-edited entries.
            Self::ImageCachePath { .. } => "Image".to_string(),
            Self::FileUrls { files } => {
                let Some(first) = files.first() else {
                    return String::new();
                };
                let name = first.display_name();
                if files.len() > 1 {
                    format!("{name} +{}", files.len() - 1)
                } else {
                    name
                }
            }
        }
    }

    /// Payload equality used for de-duplication.  Different payload kinds never
    /// match, even if their previews happen to be identical.
    pub fn matches(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Text { text: left }, Self::Text { text: right }) => left == right,
            (Self::ImageCachePath { path: left }, Self::ImageCachePath { path: right }) => {
                left == right
            }
            (Self::FileUrls { files: left }, Self::FileUrls { files: right }) => {
                left.len() == right.len()
                    && left.iter().zip(right).all(|(a, b)| a.url == b.url)
            }
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRefError;

impl std::fmt::Display for FileRefError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid file reference")
    }
}

impl std::error::Error for FileRefError {}

/// A lossless reference to an absolute macOS path.
///
/// Serialized as an absolute `file://` URL so arbitrary non-UTF-8 filenames
/// survive JSON round-trips through percent encoding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRef {
    /// Canonical percent-encoded absolute file URL.
    pub url: String,
}

impl FileRef {
    #[allow(dead_code)] // NOTE(AI): used by tests and capture paths outside the poller.
    pub fn from_path(path: &Path) -> Result<Self, FileRefError> {
        let bytes = path.as_os_str().as_bytes();
        if !bytes.starts_with(b"/") {
            return Err(FileRefError);
        }
        Ok(Self {
            url: format!("file://{}", encode_path_bytes(bytes)),
        })
    }

    /// Parse and canonicalize an absolute `file://` URL.  Percent hex is
    /// normalized to uppercase and unreserved bytes are decoded so two
    /// spellings of the same path compare equal.
    pub fn from_url(url: &str) -> Result<Self, FileRefError> {
        let rest = url.strip_prefix("file://").ok_or(FileRefError)?;
        if !rest.starts_with('/') {
            return Err(FileRefError);
        }
        let bytes = percent_decode(rest.as_bytes())?;
        if !bytes.starts_with(b"/") {
            return Err(FileRefError);
        }
        Ok(Self {
            url: format!("file://{}", encode_path_bytes(&bytes)),
        })
    }

    pub fn path(&self) -> Result<PathBuf, FileRefError> {
        let rest = self.url.strip_prefix("file://").ok_or(FileRefError)?;
        if !rest.starts_with('/') {
            return Err(FileRefError);
        }
        let bytes = percent_decode(rest.as_bytes())?;
        Ok(PathBuf::from(OsString::from_vec(bytes)))
    }

    /// Lossy display name for previews only; never use this for path actions.
    pub fn display_name(&self) -> String {
        self.path()
            .ok()
            .and_then(|path| {
                path.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| self.url.clone())
    }
}

fn is_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
}

fn hex_digit(value: u8) -> char {
    if value < 10 {
        (b'0' + value) as char
    } else {
        (b'A' + (value - 10)) as char
    }
}

fn encode_path_bytes(bytes: &[u8]) -> String {
    let mut encoded = String::with_capacity(bytes.len());
    for &byte in bytes {
        // Keep `/` as the path separator; everything else that is not an
        // RFC 3986 unreserved character is percent-encoded as uppercase hex.
        if byte == b'/' || is_unreserved(byte) {
            encoded.push(byte as char);
        } else {
            encoded.push('%');
            encoded.push(hex_digit(byte >> 4));
            encoded.push(hex_digit(byte & 0x0F));
        }
    }
    encoded
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(bytes: &[u8]) -> Result<Vec<u8>, FileRefError> {
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = bytes.get(index + 1).copied().and_then(hex_value);
            let low = bytes.get(index + 2).copied().and_then(hex_value);
            let (Some(high), Some(low)) = (high, low) else {
                return Err(FileRefError);
            };
            decoded.push((high << 4) | low);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    Ok(decoded)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryItem {
    pub id: Uuid,
    #[serde(default)]
    pub created_ms: u64,
    pub payload: ContentPayload,
    #[serde(default)]
    pub preview_text: String,
}

impl HistoryItem {
    pub fn new(payload: ContentPayload) -> Self {
        let preview_text = payload.preview();
        Self {
            id: Uuid::new_v4(),
            created_ms: now_ms(),
            payload,
            preview_text,
        }
    }

    #[allow(dead_code)] // NOTE(AI): convenience constructor used by tests/menu fixtures.
    pub fn new_text(text: impl Into<String>) -> Self {
        Self::new(ContentPayload::Text { text: text.into() })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct History {
    #[serde(default)]
    pub history: Vec<HistoryItem>,
    #[serde(default)]
    pub pinned: Vec<HistoryItem>,
}

impl History {
    /// Normal history must fit the nine caret-menu digits.  Pins are untouched.
    pub fn trim(&mut self) {
        if self.history.len() > HISTORY_LIMIT {
            self.history.truncate(HISTORY_LIMIT);
        }
    }
}

/// Convert one legacy or current JSON entry.  Returns `None` only for entries
/// that cannot be repaired; a bad id or missing timestamp is repairable.
fn convert_history_entry(
    value: &serde_json::Value,
    cache: &ImageCache,
) -> Option<HistoryItem> {
    let object = value.as_object()?;

    let payload = if let Some(raw) = object.get("payload") {
        normalize_payload(
            serde_json::from_value::<ContentPayload>(raw.clone()).ok()?,
            cache,
        )?
    } else {
        // Legacy text-only entry: { "text": "...", "created_ms": 42 }
        let text = object.get("text")?.as_str()?;
        ContentPayload::Text {
            text: text.to_string(),
        }
    };

    let id = object
        .get("id")
        .and_then(serde_json::Value::as_str)
        .and_then(|raw| Uuid::parse_str(raw).ok())
        .unwrap_or_else(Uuid::new_v4);
    let created_ms = object
        .get("created_ms")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let preview_text = object
        .get("preview_text")
        .and_then(serde_json::Value::as_str)
        .filter(|preview| !preview.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| payload.preview());

    Some(HistoryItem {
        id,
        created_ms,
        payload,
        preview_text,
    })
}

/// Validate a payload that came from disk.  Image paths must stay strictly
/// inside Pastlify's cache directory, and invalid file URLs are skipped.
fn normalize_payload(payload: ContentPayload, cache: &ImageCache) -> Option<ContentPayload> {
    match payload {
        ContentPayload::Text { text } => Some(ContentPayload::Text { text }),
        ContentPayload::ImageCachePath { path } => cache
            .is_inside(&path)
            .then_some(ContentPayload::ImageCachePath { path }),
        ContentPayload::FileUrls { files } => {
            let files: Vec<FileRef> = files
                .into_iter()
                .filter_map(|file| FileRef::from_url(&file.url).ok())
                .collect();
            (!files.is_empty()).then_some(ContentPayload::FileUrls { files })
        }
    }
}

fn convert_history_entries(
    value: Option<&serde_json::Value>,
    skipped: &mut usize,
    cache: &ImageCache,
) -> Vec<HistoryItem> {
    let Some(serde_json::Value::Array(entries)) = value else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            let item = convert_history_entry(entry, cache);
            if item.is_none() {
                *skipped += 1;
            }
            item
        })
        .collect()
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

    #[allow(dead_code)] // NOTE(AI): convenience for default-root callers/tests; App uses its cache.
    pub fn load_history(&self) -> History {
        self.load_history_with_cache(&ImageCache::new(ImageCache::default_root()))
    }

    /// Load history and reject any cached-image path that is not strictly
    /// inside the supplied cache root (history may come from an older build
    /// or be edited on disk).
    pub fn load_history_with_cache(&self, cache: &ImageCache) -> History {
        let bytes = match fs::read(self.history_path()) {
            Ok(bytes) => bytes,
            Err(_) => return History::default(),
        };
        // NOTE(AI): parse the container as raw JSON so one malformed entry
        // cannot make the whole history unreadable.  Only a document that is
        // not a JSON object is treated as wholly corrupt and backed up.
        let document = match serde_json::from_slice::<serde_json::Value>(&bytes) {
            Ok(document) if document.is_object() => document,
            Ok(_) => {
                eprintln!("Pastlify: history.json is not a JSON object; starting empty");
                self.backup_corrupt_history();
                return History::default();
            }
            Err(err) => {
                eprintln!("Pastlify: history.json is corrupt ({err}); starting empty");
                self.backup_corrupt_history();
                return History::default();
            }
        };

        let mut skipped = 0;
        let mut history = History {
            history: convert_history_entries(document.get("history"), &mut skipped, cache),
            pinned: convert_history_entries(document.get("pinned"), &mut skipped, cache),
        };
        if skipped > 0 {
            eprintln!("Pastlify: skipped {skipped} malformed history entries");
        }

        // Pins are authoritative: the same payload must never also occupy a
        // numbered normal-history slot.
        let (normal, pinned) = (&mut history.history, &history.pinned);
        normal.retain(|item| !pinned.iter().any(|pin| pin.payload.matches(&item.payload)));
        history.trim();
        history
    }

    fn backup_corrupt_history(&self) {
        let _ = fs::copy(self.history_path(), self.root.join("history.corrupt.json"));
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

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Atomic write: write a sibling temp file, fsync it, then rename over the
/// destination.  On macOS `rename(2)` is atomic within the same filesystem.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))?;
    fs::create_dir_all(parent)?;
    let sequence = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(
        ".{}.tmp.{}.{}",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("pastlify"),
        std::process::id(),
        sequence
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
                .map(|index| HistoryItem::new_text(format!("entry-{index}")))
                .collect(),
            pinned: vec![HistoryItem::new_text("pinned")],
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
        assert_eq!(loaded.history[0].preview_text, "entry-0");
        assert_eq!(loaded.pinned.len(), 1);
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn history_roundtrip() {
        let store = test_store("history");
        let history = History {
            history: vec![HistoryItem::new_text("hello"), HistoryItem::new_text("world")],
            pinned: vec![HistoryItem::new_text("pinned")],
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

    #[test]
    fn migrates_text_only_history_and_pins() {
        let store = test_store("migrate-text");
        store.ensure_dir().unwrap();
        fs::write(
            store.history_path(),
            r#"{"history":[{"text":"old","created_ms":42}],"pinned":[{"text":"pin"}]}"#,
        )
        .unwrap();

        let history = store.load_history();
        assert_eq!(history.history.len(), 1);
        assert_eq!(history.history[0].created_ms, 42);
        assert!(matches!(
            &history.history[0].payload,
            ContentPayload::Text { text } if text == "old"
        ));
        assert_eq!(history.pinned.len(), 1);
    }

    #[test]
    fn migration_skips_only_the_bad_entry() {
        let store = test_store("migrate-bad");
        store.ensure_dir().unwrap();
        fs::write(
            store.history_path(),
            r#"{"history":[
                {"id":"not-a-uuid","payload":{"kind":"text","text":"keep"}},
                {"payload":{"kind":"future_payload"}}
            ],"pinned":[]}"#,
        )
        .unwrap();

        let history = store.load_history();
        assert_eq!(history.history.len(), 1);
        assert_eq!(history.history[0].preview_text, "keep");
    }

    #[test]
    fn migration_removes_pins_from_normal_history() {
        let store = test_store("migrate-pin-dup");
        store.ensure_dir().unwrap();
        fs::write(
            store.history_path(),
            r#"{"history":[{"text":"same"}],"pinned":[{"text":"same"}]}"#,
        )
        .unwrap();

        let history = store.load_history();
        assert!(history.history.is_empty());
        assert_eq!(history.pinned.len(), 1);
    }

    #[test]
    fn file_ref_round_trips_non_utf8_path() {
        use std::ffi::OsString;
        use std::os::unix::ffi::{OsStrExt, OsStringExt};

        let raw = OsString::from_vec(b"/tmp/na\xFFme".to_vec());
        let file = FileRef::from_path(Path::new(&raw)).unwrap();
        let path = file.path().unwrap();
        assert_eq!(path.as_os_str().as_bytes(), raw.as_os_str().as_bytes());
        assert!(file.url.starts_with("file:///"));
    }

    #[test]
    fn cache_limit_defaults_and_clamps() {
        let mut settings = Settings::default();
        assert_eq!(settings.image_cache_limit_mb, 500);
        settings.image_cache_limit_mb = 0;
        settings.sanitize();
        assert_eq!(settings.image_cache_limit_mb, 50);
        settings.image_cache_limit_mb = 99_999;
        settings.sanitize();
        assert_eq!(settings.image_cache_limit_mb, 10_240);
    }

    #[test]
    fn parallel_atomic_writes_use_unique_temp_files() {
        let store = test_store("parallel-atomic");
        let path = store.settings_path();
        let mut workers = Vec::new();
        for worker in 0..8 {
            let path = path.clone();
            workers.push(std::thread::spawn(move || {
                for step in 0..25 {
                    let payload = format!("worker-{worker}-step-{step}");
                    atomic_write(&path, payload.as_bytes()).unwrap();
                }
            }));
        }
        for worker in workers {
            worker.join().unwrap();
        }
        let final_bytes = fs::read(&path).unwrap();
        let final_text = String::from_utf8(final_bytes).unwrap();
        assert!(final_text.starts_with("worker-"));
        assert!(final_text.contains("-step-"));
        let leftovers: Vec<_> = fs::read_dir(store.root())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty());
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn history_load_rejects_image_paths_outside_cache_root() {
        let store = test_store("outside-cache");
        store.ensure_dir().unwrap();
        let cache_root = store.root().join("images");
        fs::create_dir_all(&cache_root).unwrap();
        let cache = ImageCache::new(&cache_root);
        let inside = cache_root.join("inside.png");
        let outside = store.root().join("outside.png");
        let traversal = cache_root.join("..").join("outside.png");
        fs::write(&inside, b"\x89PNG\r\n\x1a\ninside").unwrap();
        fs::write(&outside, b"\x89PNG\r\n\x1a\noutside").unwrap();

        let history = History {
            history: vec![
                HistoryItem::new(ContentPayload::ImageCachePath { path: inside.clone() }),
                HistoryItem::new(ContentPayload::ImageCachePath { path: outside }),
                HistoryItem::new(ContentPayload::ImageCachePath { path: traversal }),
                HistoryItem::new(ContentPayload::ImageCachePath { path: cache_root.clone() }),
            ],
            pinned: vec![HistoryItem::new(ContentPayload::ImageCachePath {
                path: PathBuf::from("/etc/passwd"),
            })],
        };
        let raw = serde_json::to_vec_pretty(&history).unwrap();
        fs::write(store.history_path(), raw).unwrap();

        let loaded = store.load_history_with_cache(&cache);
        assert_eq!(loaded.history.len(), 1);
        assert!(matches!(
            &loaded.history[0].payload,
            ContentPayload::ImageCachePath { path } if path == &inside
        ));
        assert!(loaded.pinned.is_empty());
        let _ = fs::remove_dir_all(store.root());
    }
}
