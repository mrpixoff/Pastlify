//! Shared daemon state.
//!
//! NOTE(AI): `App` is shared between the AppKit main thread, the clipboard
//! poller and the CGEventTap thread.  All mutable fields are behind a `Mutex`
//! or atomics.  Never hold the `data` lock while calling AppKit or posting
//! events: a menu action can re-enter this code.

use std::collections::HashSet;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use uuid::Uuid;

use crate::cache_manager::ImageCache;
use crate::clipboard::{self, ClipboardContent, ClipboardError, PngImage};
use crate::hotkey;
use crate::storage::{
    now_ms, ContentPayload, FileRef, History, HistoryItem, Settings, Store,
};

const MAX_CLIP_CHARS: usize = 200_000;
const SELF_WRITE_TTL_MS: u64 = 3_000;

pub struct AppData {
    pub settings: Settings,
    pub history: History,
}

/// Self-write acknowledgement now keys on the pasteboard change count, so
/// pasting a value the user later copies again is not suppressed by text.
struct SelfWrite {
    change_count: isize,
    at_ms: u64,
}

pub struct App {
    pub store: Store,
    pub cache: ImageCache,
    pub data: Mutex<AppData>,
    /// Serializes "mutate history -> persist snapshot" so an older snapshot
    /// can never be written over a newer one by a concurrent thread.
    history_lock: Mutex<()>,
    ignore: Mutex<Option<SelfWrite>>,
    pub settings_mtime: Mutex<Option<SystemTime>>,
    cleanup_due: AtomicBool,
}

static GLOBAL: OnceLock<Arc<App>> = OnceLock::new();

/// Standalone state constructor; `init` additionally publishes it globally.
pub fn new(store: Store) -> App {
    with_cache(store, ImageCache::new(ImageCache::default_root()))
}

pub fn with_cache(store: Store, cache: ImageCache) -> App {
    let settings = store.load_settings();
    let history = store.load_history_with_cache(&cache);
    App {
        settings_mtime: Mutex::new(store.settings_modified()),
        store,
        cache,
        data: Mutex::new(AppData {
            settings: settings.clone(),
            history,
        }),
        history_lock: Mutex::new(()),
        ignore: Mutex::new(None),
        // Startup is a cleanup point; the poller consumes this flag.
        cleanup_due: AtomicBool::new(true),
    }
}

pub fn init(store: Store) -> Arc<App> {
    let app = Arc::new(new(store));
    let settings = app.data.lock().unwrap().settings.clone();
    let _ = GLOBAL.set(app.clone());
    hotkey::apply_settings(&settings);
    app
}

pub fn global() -> Arc<App> {
    GLOBAL
        .get()
        .expect("Pastlify app state must be initialized before use")
        .clone()
}

#[derive(Debug)]
pub enum RecordError {
    Cache(io::Error),
    Save(io::Error),
}

impl std::fmt::Display for RecordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cache(error) => write!(f, "could not cache image: {error}"),
            Self::Save(error) => write!(f, "could not save history: {error}"),
        }
    }
}

impl std::error::Error for RecordError {}

#[allow(dead_code)] // NOTE(AI): rich menu actions construct these in a later task.
#[derive(Debug)]
pub enum PasteError {
    ItemMissing,
    Clipboard(ClipboardError),
    Cache(io::Error),
}

impl std::fmt::Display for PasteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ItemMissing => f.write_str("item no longer available"),
            Self::Clipboard(error) => write!(f, "{error}"),
            Self::Cache(error) => write!(f, "could not read image: {error}"),
        }
    }
}

impl std::error::Error for PasteError {}

impl App {
    pub fn history_snapshot(&self) -> History {
        self.data.lock().unwrap().history.clone()
    }

    /// Used by the menu delegate to retitle items with the current language.
    pub fn settings_snapshot(&self) -> Settings {
        self.data.lock().unwrap().settings.clone()
    }

    pub fn maybe_reload_settings(&self) {
        let Some(mtime) = self.store.settings_modified() else {
            return;
        };
        let previous_limit = {
            let mut known = self.settings_mtime.lock().unwrap();
            if *known == Some(mtime) {
                return;
            }
            *known = Some(mtime);
            self.data.lock().unwrap().settings.image_cache_limit_mb
        };
        let settings = self.store.load_settings();
        let changed = {
            let mut data = self.data.lock().unwrap();
            if data.settings == settings {
                false
            } else {
                data.settings = settings.clone();
                true
            }
        };
        if changed {
            hotkey::apply_settings(&settings);
            if settings.image_cache_limit_mb != previous_limit {
                self.schedule_cleanup();
            }
        }
    }

    pub fn is_self_write(&self, change_count: isize) -> bool {
        let mut guard = self.ignore.lock().unwrap();
        if let Some(entry) = guard.as_ref() {
            let fresh = now_ms().saturating_sub(entry.at_ms) < SELF_WRITE_TTL_MS;
            if !fresh {
                *guard = None;
                return false;
            }
            if entry.change_count == change_count {
                return true;
            }
        }
        false
    }

    pub fn note_self_write(&self, change_count: isize) {
        *self.ignore.lock().unwrap() = Some(SelfWrite {
            change_count,
            at_ms: now_ms(),
        });
    }

    /// Record any typed payload, applying text limits and de-duplication.
    pub fn record_payload(&self, payload: ContentPayload) -> Result<(), RecordError> {
        self.insert_payload(payload, None)
    }

    pub fn record_text(&self, text: String) {
        if let Err(error) = self.record_payload(ContentPayload::Text { text }) {
            eprintln!("Pastlify: {error}");
        }
    }

    /// Cache PNG bytes first, then commit a path-only history entry.
    pub fn record_image(&self, image: PngImage) -> Result<(), RecordError> {
        let stored = self
            .cache
            .store_png(&image.bytes, image.width, image.height)
            .map_err(RecordError::Cache)?;
        let preview = format!("{} × {}", image.width, image.height);
        self.insert_payload(
            ContentPayload::ImageCachePath { path: stored.path },
            Some(preview),
        )
    }

    pub fn record_files(&self, files: Vec<FileRef>) {
        if files.is_empty() {
            return;
        }
        if let Err(error) = self.record_payload(ContentPayload::FileUrls { files }) {
            eprintln!("Pastlify: {error}");
        }
    }

    fn insert_payload(
        &self,
        payload: ContentPayload,
        preview: Option<String>,
    ) -> Result<(), RecordError> {
        let payload = match payload {
            ContentPayload::Text { text } => {
                if text.trim().is_empty() {
                    return Ok(());
                }
                ContentPayload::Text {
                    text: truncate_text(text),
                }
            }
            other => other,
        };

        let _history_guard = self
            .history_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let history = {
            let mut data = self.data.lock().unwrap();
            if data
                .history
                .pinned
                .iter()
                .any(|entry| entry.payload.matches(&payload))
            {
                return Ok(());
            }
            if data
                .history
                .history
                .first()
                .map(|entry| entry.payload.matches(&payload))
                .unwrap_or(false)
            {
                return Ok(());
            }
            data.history
                .history
                .retain(|entry| !entry.payload.matches(&payload));
            let mut item = HistoryItem::new(payload);
            if let Some(preview) = preview {
                item.preview_text = preview;
            }
            data.history.history.insert(0, item);
            data.history.trim();
            data.history.clone()
        };
        self.store.save_history(&history).map_err(RecordError::Save)?;
        self.schedule_cleanup();
        Ok(())
    }

    pub fn clear_history(&self) {
        let _history_guard = self
            .history_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let history = {
            let mut data = self.data.lock().unwrap();
            data.history.history.clear();
            data.history.clone()
        };
        if let Err(err) = self.store.save_history(&history) {
            eprintln!("Pastlify: failed to save history: {err}");
        }
        self.schedule_cleanup();
    }

    /// Pin any payload, removing a matching normal-history row so pins and
    /// digits stay unambiguous.
    pub fn pin_payload(&self, payload: ContentPayload) {
        if let Err(error) = self.pin_payload_inner(payload, None) {
            eprintln!("Pastlify: {error}");
        }
    }

    fn pin_payload_inner(
        &self,
        payload: ContentPayload,
        preview: Option<String>,
    ) -> Result<(), RecordError> {
        let payload = match payload {
            ContentPayload::Text { text } => {
                if text.trim().is_empty() {
                    return Ok(());
                }
                ContentPayload::Text {
                    text: truncate_text(text),
                }
            }
            other => other,
        };

        let _history_guard = self
            .history_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let history = {
            let mut data = self.data.lock().unwrap();
            data.history
                .history
                .retain(|entry| !entry.payload.matches(&payload));
            if !data
                .history
                .pinned
                .iter()
                .any(|entry| entry.payload.matches(&payload))
            {
                let mut item = HistoryItem::new(payload);
                if let Some(preview) = preview {
                    item.preview_text = preview;
                }
                data.history.pinned.insert(0, item);
            }
            data.history.clone()
        };
        self.store.save_history(&history).map_err(RecordError::Save)?;
        self.schedule_cleanup();
        Ok(())
    }

    pub fn pin_text(&self, text: String) {
        self.pin_payload(ContentPayload::Text { text });
    }

    /// Pin whatever non-private content is currently on the pasteboard.
    pub fn pin_current(&self) -> Result<(), ClipboardError> {
        let Some(probe) = clipboard::probe() else {
            return Err(ClipboardError::Unavailable);
        };
        if probe.is_private {
            return Ok(());
        }
        match clipboard::read_content(&probe) {
            Some(ClipboardContent::Text(text)) => self.pin_text(text),
            Some(ClipboardContent::Image(image)) => {
                let stored = self
                    .cache
                    .store_png(&image.bytes, image.width, image.height)
                    .map_err(ClipboardError::ReadImage)?;
                let preview = format!("{} × {}", image.width, image.height);
                if let Err(error) = self.pin_payload_inner(
                    ContentPayload::ImageCachePath { path: stored.path },
                    Some(preview),
                ) {
                    eprintln!("Pastlify: {error}");
                }
            }
            Some(ClipboardContent::Files(files)) => {
                self.pin_payload(ContentPayload::FileUrls { files });
            }
            None => {}
        }
        Ok(())
    }

    pub fn unpin_all(&self) {
        let _history_guard = self
            .history_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let history = {
            let mut data = self.data.lock().unwrap();
            data.history.pinned.clear();
            data.history.clone()
        };
        let _ = self.store.save_history(&history);
        self.schedule_cleanup();
    }

    pub fn protected_image_paths(&self) -> HashSet<PathBuf> {
        let data = self.data.lock().unwrap();
        data.history
            .history
            .iter()
            .chain(data.history.pinned.iter())
            .filter_map(|entry| match &entry.payload {
                ContentPayload::ImageCachePath { path } => Some(path.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn schedule_cleanup(&self) {
        self.cleanup_due.store(true, Ordering::SeqCst);
    }

    /// Consume the cleanup flag; called by the poller, never the main thread.
    pub fn cleanup_if_due(&self) {
        if self.cleanup_due.swap(false, Ordering::SeqCst) {
            self.cleanup_image_cache();
        }
    }

    pub fn cleanup_image_cache(&self) {
        let limit_bytes = self
            .data
            .lock()
            .unwrap()
            .settings
            .image_cache_limit_mb
            .saturating_mul(1024 * 1024);
        let protected = self.protected_image_paths();
        match self.cache.cleanup(limit_bytes, &protected) {
            Ok(report) if report.deleted_files > 0 => {
                eprintln!(
                    "Pastlify: image cache cleanup deleted {} file(s), freed {} bytes",
                    report.deleted_files, report.freed_bytes
                );
            }
            Ok(_) => {}
            Err(error) => eprintln!("Pastlify: image cache cleanup failed: {error}"),
        }
    }

    #[allow(dead_code)] // NOTE(AI): rich menu actions land later.
    pub fn paste_item(&self, id: Uuid) -> Result<(), PasteError> {
        let payload = {
            let data = self.data.lock().unwrap();
            data.history
                .history
                .iter()
                .chain(data.history.pinned.iter())
                .find(|entry| entry.id == id)
                .map(|entry| entry.payload.clone())
                .ok_or(PasteError::ItemMissing)?
        };
        self.paste_payload(&payload)
    }

    /// Put typed content into the pasteboard and synthesize Cmd+V in the front
    /// app.  Must be called on the main thread after menu tracking has ended.
    pub fn paste_payload(&self, payload: &ContentPayload) -> Result<(), PasteError> {
        let writer = clipboard::begin_write();
        let change_count = match payload {
            ContentPayload::Text { text } => writer.set_text(text),
            ContentPayload::ImageCachePath { path } => writer
                .set_image_png(&self.cache, path)
                .map_err(PasteError::Clipboard)?,
            ContentPayload::FileUrls { files } => writer
                .set_file_urls(files)
                .map_err(PasteError::Clipboard)?,
        };
        self.note_self_write(change_count);
        // Give the pasteboard server a beat before the synthetic keystroke.
        std::thread::sleep(Duration::from_millis(12));
        hotkey::synth_paste();
        Ok(())
    }

    pub fn copy_text(&self, text: &str) -> Result<(), ClipboardError> {
        let writer = clipboard::begin_write();
        let change_count = writer.set_text(text);
        self.note_self_write(change_count);
        Ok(())
    }

    pub fn copy_concealed_text(&self, text: &str) -> Result<(), ClipboardError> {
        let writer = clipboard::begin_write();
        let change_count = writer.set_concealed_text(text);
        self.note_self_write(change_count);
        Ok(())
    }
}

fn truncate_text(mut text: String) -> String {
    if text.chars().count() > MAX_CLIP_CHARS {
        text = text.chars().take(MAX_CLIP_CHARS).collect();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{Language, HISTORY_LIMIT};
    use std::fs;
    use std::path::Path;

    fn test_app(name: &str, settings: Settings) -> (App, Store) {
        let dir = std::env::temp_dir().join(format!(
            "pastlify-app-test-{}-{}-{}",
            name,
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        let store = Store::new(&dir);
        store.save_settings(&settings).unwrap();
        (new(store.clone()), store)
    }

    fn test_app_with_cache(name: &str, settings: Settings) -> (App, Store, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "pastlify-app-cache-{}-{}-{}",
            name,
            std::process::id(),
            now_ms()
        ));
        let cache_dir = dir.join("images");
        let _ = fs::remove_dir_all(&dir);
        let store = Store::new(&dir);
        store.save_settings(&settings).unwrap();
        let cache = ImageCache::new(&cache_dir);
        (with_cache(store.clone(), cache), store, cache_dir)
    }

    fn touch_settings_future(store: &Store) {
        let future = SystemTime::now() + Duration::from_secs(2);
        fs::File::open(store.settings_path())
            .unwrap()
            .set_modified(future)
            .unwrap();
    }

    #[test]
    fn cold_start_exposes_saved_history_before_any_clipboard_event() {
        let dir = std::env::temp_dir().join(format!(
            "pastlify-app-cold-start-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        let store = Store::new(&dir);
        store.save_settings(&Settings::default()).unwrap();
        let mut saved = History::default();
        saved.history.push(HistoryItem::new_text("saved before launch"));
        store.save_history(&saved).unwrap();

        // `new` is what the daemon runs at startup, before the poller sees any
        // clipboard change.  The first menu must already contain this entry.
        let app = new(store.clone());
        let history = app.history_snapshot();
        assert_eq!(history.history.len(), 1);
        assert_eq!(history.history[0].preview_text, "saved before launch");
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn record_text_dedups_and_moves_to_top() {
        let (app, store) = test_app("dedup", Settings::default());
        app.record_text("a".into());
        app.record_text("b".into());
        app.record_text("a".into());
        let history = app.history_snapshot();
        assert_eq!(history.history.len(), 2);
        assert_eq!(history.history[0].preview_text, "a");
        assert_eq!(store.load_history().history[0].preview_text, "a");
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn record_text_keeps_only_nine_entries() {
        let (app, store) = test_app("limit", Settings::default());
        for index in 0..12 {
            app.record_text(format!("entry-{index}"));
        }
        let history = app.history_snapshot();
        assert_eq!(history.history.len(), HISTORY_LIMIT);
        assert_eq!(history.history[0].preview_text, "entry-11");
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn record_text_ignores_empty_and_whitespace() {
        let (app, store) = test_app("whitespace", Settings::default());
        app.record_text(String::new());
        app.record_text("   ".into());
        app.record_text("\t\n".into());
        assert!(app.history_snapshot().history.is_empty());
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn copying_pinned_text_does_not_duplicate_it() {
        let (app, store) = test_app("pin-dedup", Settings::default());
        app.pin_text("pinned".into());
        app.record_text("pinned".into());
        let history = app.history_snapshot();
        assert_eq!(history.pinned.len(), 1);
        assert!(history.history.is_empty());
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn pin_unpin_and_clear_keep_pins_until_unpinned() {
        let (app, store) = test_app("pins", Settings::default());
        app.record_text("history".into());
        app.pin_text("pinned".into());
        app.pin_text("pinned".into());
        assert_eq!(app.history_snapshot().pinned.len(), 1);
        app.clear_history();
        let history = app.history_snapshot();
        assert!(history.history.is_empty());
        assert_eq!(history.pinned.len(), 1);
        app.unpin_all();
        assert!(app.history_snapshot().pinned.is_empty());
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn settings_are_reloaded_when_mtime_changes() {
        let (app, store) = test_app("mtime", Settings::default());
        assert_eq!(app.settings_snapshot().language, Language::En);
        let mut changed = Settings::default();
        changed.language = Language::Ru;
        store.save_settings(&changed).unwrap();
        touch_settings_future(&store);
        app.maybe_reload_settings();
        let settings = app.settings_snapshot();
        assert_eq!(settings.language, Language::Ru);
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn oversized_history_is_trimmed_when_app_loads() {
        let dir = std::env::temp_dir().join(format!(
            "pastlify-app-oversized-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        let store = Store::new(&dir);
        store.save_settings(&Settings::default()).unwrap();
        store.ensure_dir().unwrap();
        let oversized = History {
            history: (0..12)
                .map(|index| HistoryItem::new_text(format!("entry-{index}")))
                .collect(),
            pinned: vec![],
        };
        // NOTE(AI): bypass save_history() so the fixture really contains the
        // 10–100 entries written by an older build.
        let raw = serde_json::to_vec_pretty(&oversized).unwrap();
        fs::write(store.history_path(), &raw).unwrap();
        assert_eq!(
            serde_json::from_slice::<History>(&raw).unwrap().history.len(),
            12
        );

        let app = new(store.clone());
        assert_eq!(app.history_snapshot().history.len(), HISTORY_LIMIT);
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn self_write_uses_change_count_not_text() {
        let (app, store) = test_app("self-count", Settings::default());
        app.note_self_write(7);
        assert!(app.is_self_write(7));
        assert!(!app.is_self_write(8));
        {
            let mut guard = app.ignore.lock().unwrap();
            guard.as_mut().unwrap().at_ms = now_ms() - SELF_WRITE_TTL_MS - 1;
        }
        assert!(!app.is_self_write(7));
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn records_and_deduplicates_images_by_cache_path() {
        let (app, store, cache_dir) = test_app_with_cache("images", Settings::default());
        let image = PngImage {
            bytes: b"\x89PNG\r\n\x1a\nimage".to_vec(),
            width: 10,
            height: 20,
        };
        app.record_image(image.clone()).unwrap();
        app.record_image(image).unwrap();
        let history = app.history_snapshot();
        assert_eq!(history.history.len(), 1);
        assert!(matches!(
            history.history[0].payload,
            ContentPayload::ImageCachePath { .. }
        ));
        assert_eq!(history.history[0].preview_text, "10 × 20");
        let raw = fs::read_to_string(store.history_path()).unwrap();
        assert!(raw.contains("image_cache_path"));
        assert!(!raw.contains("\"bytes\""));
        assert!(raw.len() < 4096);
        let _ = fs::remove_dir_all(store.root());
        let _ = fs::remove_dir_all(cache_dir);
    }

    #[test]
    fn pinned_image_is_never_removed_by_cleanup() {
        let (app, store, cache_dir) = test_app_with_cache("pinned-image", Settings::default());
        app.record_image(PngImage {
            bytes: b"\x89PNG\r\n\x1a\nkeep".to_vec(),
            width: 1,
            height: 1,
        })
        .unwrap();
        let payload = app.history_snapshot().history[0].payload.clone();
        app.pin_payload(payload);
        let protected = app.protected_image_paths();
        assert_eq!(protected.len(), 1);
        // Explicit zero limit: without protection this would delete the file.
        let report = app.cache.cleanup(0, &protected).unwrap();
        assert_eq!(report.deleted_files, 0);
        if let ContentPayload::ImageCachePath { path } = &app.history_snapshot().pinned[0].payload {
            assert!(path.exists());
        }
        let _ = fs::remove_dir_all(store.root());
        let _ = fs::remove_dir_all(cache_dir);
    }

    #[test]
    fn records_files_and_dedups_by_url_list() {
        let (app, store) = test_app("files", Settings::default());
        let files = vec![
            FileRef::from_path(Path::new("/tmp/a")).unwrap(),
            FileRef::from_path(Path::new("/tmp/b")).unwrap(),
        ];
        app.record_files(files.clone());
        app.record_files(files);
        assert_eq!(app.history_snapshot().history.len(), 1);
        assert!(matches!(
            app.history_snapshot().history[0].payload,
            ContentPayload::FileUrls { .. }
        ));
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn text_is_truncated_before_storage() {
        let (app, store) = test_app("truncate", Settings::default());
        let long = "x".repeat(MAX_CLIP_CHARS + 50);
        app.record_text(long);
        let payload = &app.history_snapshot().history[0].payload;
        assert_eq!(payload.text().unwrap().chars().count(), MAX_CLIP_CHARS);
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn concurrent_history_writes_and_clear_never_persist_a_stale_snapshot() {
        let (app, store) = test_app("concurrent-history", Settings::default());
        let app = Arc::new(app);
        let mut workers = Vec::new();
        for worker in 0..4 {
            let app = app.clone();
            workers.push(std::thread::spawn(move || {
                for step in 0..30 {
                    app.record_text(format!("worker-{worker}-entry-{step}"));
                    if step % 7 == 0 {
                        app.clear_history();
                    }
                }
            }));
        }
        for worker in workers {
            worker.join().unwrap();
        }

        // The last serialized mutation must be the state on disk as well.
        assert_eq!(store.load_history(), app.history_snapshot());
        let raw = fs::read_to_string(store.history_path()).unwrap();
        assert!(serde_json::from_str::<History>(&raw).is_ok());
        let leftovers: Vec<_> = fs::read_dir(store.root())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty());
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn history_load_rejects_image_paths_outside_the_cache() {
        let (app, store, cache_dir) = test_app_with_cache("load-outside", Settings::default());
        let inside = cache_dir.join("inside.png");
        let outside = store.root().join("outside.png");
        let traversal = cache_dir.join("..").join("outside.png");
        fs::create_dir_all(&cache_dir).unwrap();
        fs::write(&inside, b"\x89PNG\r\n\x1a\ninside").unwrap();
        fs::write(&outside, b"\x89PNG\r\n\x1a\noutside").unwrap();

        let history = History {
            history: vec![
                HistoryItem::new(ContentPayload::ImageCachePath { path: inside.clone() }),
                HistoryItem::new(ContentPayload::ImageCachePath { path: outside }),
                HistoryItem::new(ContentPayload::ImageCachePath { path: traversal }),
                HistoryItem::new(ContentPayload::ImageCachePath {
                    path: cache_dir.clone(),
                }),
            ],
            pinned: vec![],
        };
        store.save_history(&history).unwrap();

        let loaded = with_cache(store.clone(), ImageCache::new(&cache_dir)).history_snapshot();
        assert_eq!(loaded.history.len(), 1);
        assert!(matches!(
            &loaded.history[0].payload,
            ContentPayload::ImageCachePath { path } if path == &inside
        ));
        drop(app);
        let _ = fs::remove_dir_all(store.root());
        let _ = fs::remove_dir_all(cache_dir);
    }
}
