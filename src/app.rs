//! Shared daemon state.
//!
//! NOTE(AI): `App` is shared between the AppKit main thread, the clipboard
//! poller and the CGEventTap thread.  All mutable fields are behind a `Mutex`
//! or atomics.  Never hold the `data` lock while calling AppKit or posting
//! events: a menu action can re-enter this code.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use crate::hotkey;
use crate::storage::{now_ms, History, HistoryItem, Settings, Store};

const MAX_CLIP_CHARS: usize = 200_000;
const SELF_WRITE_TTL_MS: u64 = 3_000;

pub struct AppData {
    pub settings: Settings,
    pub history: History,
}

struct SelfWrite {
    text: String,
    at_ms: u64,
}

pub struct App {
    pub store: Store,
    pub data: Mutex<AppData>,
    ignore: Mutex<Option<SelfWrite>>,
    pub settings_mtime: Mutex<Option<SystemTime>>,
}

static GLOBAL: OnceLock<Arc<App>> = OnceLock::new();

/// Standalone state constructor; `init` additionally publishes it globally.
pub fn new(store: Store) -> App {
    let settings = store.load_settings();
    let history = store.load_history();
    App {
        settings_mtime: Mutex::new(store.settings_modified()),
        store,
        data: Mutex::new(AppData {
            settings: settings.clone(),
            history,
        }),
        ignore: Mutex::new(None),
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
        {
            let mut known = self.settings_mtime.lock().unwrap();
            if *known == Some(mtime) {
                return;
            }
            *known = Some(mtime);
        }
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
        }
    }

    pub fn is_self_write(&self, text: &str) -> bool {
        let mut guard = self.ignore.lock().unwrap();
        if let Some(entry) = guard.as_ref() {
            let fresh = now_ms().saturating_sub(entry.at_ms) < SELF_WRITE_TTL_MS;
            let same = entry.text == text;
            if same && fresh {
                return true;
            }
            if !fresh {
                *guard = None;
            }
        }
        false
    }

    pub fn note_self_write(&self, text: &str) {
        *self.ignore.lock().unwrap() = Some(SelfWrite {
            text: text.to_string(),
            at_ms: now_ms(),
        });
    }

    pub fn record_text(&self, text: String) {
        if text.trim().is_empty() {
            return;
        }
        let mut text = text;
        if text.chars().count() > MAX_CLIP_CHARS {
            text = text.chars().take(MAX_CLIP_CHARS).collect();
        }

        let history = {
            let mut data = self.data.lock().unwrap();
            if data
                .history
                .history
                .first()
                .and_then(|entry| entry.payload.text())
                .map(|entry_text| entry_text == text)
                .unwrap_or(false)
            {
                return;
            }
            // A pinned snippet must never appear as a duplicate history row.
            if data
                .history
                .pinned
                .iter()
                .any(|entry| entry.payload.text() == Some(text.as_str()))
            {
                return;
            }
            // De-duplicate, moving an existing item to the top.
            data.history
                .history
                .retain(|entry| entry.payload.text() != Some(text.as_str()));
            data.history.history.insert(0, HistoryItem::new_text(text));
            data.history.trim();
            data.history.clone()
        };
        if let Err(err) = self.store.save_history(&history) {
            eprintln!("Pastlify: failed to save history: {err}");
        }
    }

    pub fn clear_history(&self) {
        let history = {
            let mut data = self.data.lock().unwrap();
            data.history.history.clear();
            data.history.clone()
        };
        if let Err(err) = self.store.save_history(&history) {
            eprintln!("Pastlify: failed to save history: {err}");
        }
    }

    pub fn pin_text(&self, text: String) {
        if text.trim().is_empty() {
            return;
        }
        let history = {
            let mut data = self.data.lock().unwrap();
            if !data
                .history
                .pinned
                .iter()
                .any(|entry| entry.payload.text() == Some(text.as_str()))
            {
                data.history.pinned.insert(0, HistoryItem::new_text(text));
            }
            data.history.clone()
        };
        if let Err(err) = self.store.save_history(&history) {
            eprintln!("Pastlify: failed to save history: {err}");
        }
    }

    pub fn unpin_all(&self) {
        let history = {
            let mut data = self.data.lock().unwrap();
            data.history.pinned.clear();
            data.history.clone()
        };
        let _ = self.store.save_history(&history);
    }

    /// Put text into the pasteboard and synthesize Cmd+V in the front app.
    /// Must be called on the main thread (AppKit menu tracking has ended).
    pub fn paste_text(&self, text: &str) {
        crate::clipboard::set_clipboard(text);
        self.note_self_write(text);
        // Give the pasteboard server a beat before the synthetic keystroke.
        std::thread::sleep(Duration::from_millis(12));
        hotkey::synth_paste();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{Language, HISTORY_LIMIT};
    use std::fs;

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

    fn touch_settings_future(store: &Store) {
        let future = SystemTime::now() + Duration::from_secs(2);
        fs::File::open(store.settings_path())
            .unwrap()
            .set_modified(future)
            .unwrap();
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
    fn self_write_is_ignored_only_until_ttl_expires() {
        let (app, store) = test_app("self-write", Settings::default());
        app.note_self_write("copied");
        assert!(app.is_self_write("copied"));
        assert!(!app.is_self_write("different"));
        {
            let mut guard = app.ignore.lock().unwrap();
            guard.as_mut().unwrap().at_ms = now_ms() - SELF_WRITE_TTL_MS - 1;
        }
        assert!(!app.is_self_write("copied"));
        let _ = fs::remove_dir_all(store.root());
    }
}
