//! Pastlify — a tiny native macOS clipboard manager.
//!
//! Daemon mode:
//!   * NSStatusItem in the menu bar (`LSUIElement=true`, no Dock icon)
//!   * 100 ms NSPasteboard polling with privacy filtering
//!   * CGEventTap short/long-press hotkey
//!   * AppKit NSMenu at the caret via Accessibility API
//!   * localized status/caret menus refreshed from `settings.json` by mtime
//!
#![allow(unused_crate_dependencies)]

//! Settings mode (`pastlify --settings`) runs eframe/egui in a throwaway
//! process; see `settings_ui.rs`.

mod accessibility;
mod app;
mod autostart;
mod clipboard;
mod cache_manager;
mod hotkey;
mod menu;
mod ocr;
mod settings_ui;
mod storage;
mod transformers;

use std::fs::File;
use std::os::fd::AsRawFd;

use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

// NOTE(AI): rusqlite is part of the requested stack (bundled SQLite).  The
// primary store is atomic JSON, but the dependency is kept available for a
// future database backend; this `use` also silences the unused-dep lint.
use rusqlite as _;
use objc2_foundation::MainThreadMarker;

use storage::Store;

fn acquire_single_instance_lock(store: &Store) -> Option<File> {
    store.ensure_dir().ok()?;
    let path = store.root().join("pastlify.lock");
    let file = File::create(path).ok()?;
    // SAFETY: flock is called with a valid fd; LOCK_NB makes it non-blocking.
    let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if result == 0 {
        Some(file)
    } else {
        None
    }
}

fn main() {
    if std::env::args().any(|arg| arg == "--settings") {
        settings_ui::run();
        return;
    }

    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("Pastlify: must run on the main thread");
        return;
    };

    let store = Store::default();
    let _lock = match acquire_single_instance_lock(&store) {
        Some(lock) => lock,
        None => {
            eprintln!("Pastlify: another instance is already running");
            return;
        }
    };

    if !accessibility::is_trusted() {
        // Triggers the standard macOS "grant Accessibility" dialog.
        accessibility::request_trust();
    }

    let app = app::init(store);
    let ns_app = NSApplication::sharedApplication(mtm);
    ns_app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    ns_app.finishLaunching();

    // NOTE(AI): The settings window is a separate process and may have saved a
    // new language/threshold/history limit before the status menu is built.
    // Refresh by mtime here, and again from NSMenuDelegate::menuNeedsUpdate:
    // on every later opening, so no manual daemon restart is needed.
    app.maybe_reload_settings();

    // Keep the status item and its menu alive for the whole run loop.
    let _status_item = menu::install_status_item(mtm);

    clipboard::start(app);
    hotkey::start();

    // Blocks on the main thread; background threads keep running.
    ns_app.run();
}
