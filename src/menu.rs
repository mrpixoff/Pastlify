//! Native NSMenu construction and menu actions.
//!
//! NOTE(AI): NSMenuItem's `target` is a *weak* property.  For the caret menu we
//! keep the target alive in a local until `popUpMenuPositioningItem` returns;
//! for the long-lived status-bar menu we deliberately leak one tiny target
//! object (`std::mem::forget`).  Menu actions only store the chosen text in
//! `PENDING`; the actual paste happens after menu tracking has ended, otherwise
//! Cmd+V would be delivered to the menu window instead of the user's editor.
//!
//! NOTE(AI): The caret menu is intentionally minimal: only pinned snippets and
//! the newest nine history entries.  Digits `1`–`9` belong to history rows;
//! pinned rows stay unnumbered so `1` always means "newest clipboard".  All
//! administrative actions live in the status-bar menu.
//!
//! NOTE(AI): The settings window runs in a separate process.  Before AppKit
//! opens the status menu we re-read `settings.json` by mtime and use
//! `NSMenuDelegate::menuNeedsUpdate:` to retitle existing items via stable
//! `representedObject` keys, so choosing RU in settings applies immediately.

use std::process::Command;
use std::sync::Mutex;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, sel, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSMenu, NSMenuDelegate, NSMenuItem,
    NSEventModifierFlags, NSStatusItem, NSWorkspace,
};
use objc2_foundation::{MainThreadMarker, NSString};

use crate::app;
use crate::clipboard;
use crate::storage::{HistoryItem, Language, HISTORY_LIMIT};

static PENDING: Mutex<Option<String>> = Mutex::new(None);
const MENU_TITLE_CHARS: usize = 36;

/// Keys are stored on `NSMenuItem.representedObject` so the status-menu
/// delegate can retitle items without rebuilding the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuTextKey {
    ShowHistory,
    PinCurrent,
    ClearHistory,
    UnpinAll,
    Settings,
    Quit,
    EmptyHistory,
}

impl MenuTextKey {
    pub const ALL: [Self; 7] = [
        Self::ShowHistory,
        Self::PinCurrent,
        Self::ClearHistory,
        Self::UnpinAll,
        Self::Settings,
        Self::Quit,
        Self::EmptyHistory,
    ];

    pub const fn key(self) -> &'static str {
        match self {
            Self::ShowHistory => "status.show_history",
            Self::PinCurrent => "status.pin_current",
            Self::ClearHistory => "status.clear_history",
            Self::UnpinAll => "status.unpin_all",
            Self::Settings => "status.settings",
            Self::Quit => "status.quit",
            Self::EmptyHistory => "caret.empty_history",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.key() == key)
    }
}

/// Complete localization matrix: every row is non-empty and differs by language.
pub fn menu_title(lang: Language, key: MenuTextKey) -> &'static str {
    match (lang, key) {
        (Language::En, MenuTextKey::ShowHistory) => "Show clipboard history...",
        (Language::Ru, MenuTextKey::ShowHistory) => "Показать историю буфера...",
        (Language::En, MenuTextKey::PinCurrent) => "Pin current clipboard",
        (Language::Ru, MenuTextKey::PinCurrent) => "Закрепить текущий буфер",
        (Language::En, MenuTextKey::ClearHistory) => "Clear history",
        (Language::Ru, MenuTextKey::ClearHistory) => "Очистить историю",
        (Language::En, MenuTextKey::UnpinAll) => "Unpin all",
        (Language::Ru, MenuTextKey::UnpinAll) => "Открепить всё",
        (Language::En, MenuTextKey::Settings) => "Settings...",
        (Language::Ru, MenuTextKey::Settings) => "Настройки...",
        (Language::En, MenuTextKey::Quit) => "Quit Pastlify",
        (Language::Ru, MenuTextKey::Quit) => "Выйти из Pastlify",
        (Language::En, MenuTextKey::EmptyHistory) => "History is empty",
        (Language::Ru, MenuTextKey::EmptyHistory) => "История пуста",
    }
}

#[derive(Default)]
struct MenuTargetIvars;

define_class!(
    // SAFETY: NSObject has no subclassing requirements and this class has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = MenuTargetIvars]
    struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(selectEntry:))]
        fn select_entry(&self, sender: &NSMenuItem) {
            let Some(object) = sender.representedObject() else {
                return;
            };
            if let Some(text) = object.downcast_ref::<NSString>() {
                *PENDING.lock().unwrap() = Some(text.to_string());
            }
        }

        #[unsafe(method(clearHistory:))]
        fn clear_history(&self, _sender: &NSMenuItem) {
            app::global().clear_history();
        }

        #[unsafe(method(pinCurrent:))]
        fn pin_current(&self, _sender: &NSMenuItem) {
            if let Some(text) = clipboard::read_current_text() {
                app::global().pin_text(text);
            }
        }

        #[unsafe(method(unpinAll:))]
        fn unpin_all(&self, _sender: &NSMenuItem) {
            app::global().unpin_all();
        }

        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _sender: &NSMenuItem) {
            spawn_settings();
        }

        #[unsafe(method(showHistory:))]
        fn show_history(&self, _sender: &NSMenuItem) {
            // Let the current menu finish tracking before opening another one.
            dispatch::Queue::main().exec_async(show_history_menu);
        }

        #[unsafe(method(quitApp:))]
        fn quit_app(&self, _sender: &NSMenuItem) {
            let mtm = MainThreadMarker::new().expect("menu actions run on the main thread");
            NSApplication::sharedApplication(mtm).terminate(None);
        }

        /// The localized "empty" row is disabled; it still needs a valid action.
        #[unsafe(method(noAction:))]
        fn no_action(&self, _sender: &NSMenuItem) {}
    }
);

impl MenuTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(MenuTargetIvars);
        // SAFETY: NSObject's init has the standard signature.
        unsafe { msg_send![super(this), init] }
    }
}

#[derive(Default)]
struct StatusMenuDelegateIvars;

define_class!(
    // SAFETY: NSObject has no subclassing requirements and this class has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = StatusMenuDelegateIvars]
    struct StatusMenuDelegate;

    // SAFETY: NSObjectProtocol has no safety requirements.
    unsafe impl NSObjectProtocol for StatusMenuDelegate {}

    // SAFETY: `menuNeedsUpdate:` matches the NSMenuDelegate signature.
    unsafe impl NSMenuDelegate for StatusMenuDelegate {
        // NOTE(AI): the selector name is fixed by AppKit, so keep the
        // Objective-C spelling instead of Rust's snake_case.
        #[allow(non_snake_case)]
        #[unsafe(method(menuNeedsUpdate:))]
        fn menuNeedsUpdate(&self, menu: &NSMenu) {
            refresh_status_menu_titles(menu);
        }
    }
);

impl StatusMenuDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(StatusMenuDelegateIvars);
        // SAFETY: NSObject's init has the standard signature.
        unsafe { msg_send![super(this), init] }
    }
}

/// Safe-ish helper: every Objective-C object starts with an `AnyObject`.
fn as_any<T>(object: &T) -> &AnyObject {
    // SAFETY: `T` is an Objective-C class instance; `AnyObject` is a
    // zero-sized opaque reference to the same object pointer.
    unsafe { &*(object as *const T as *const AnyObject) }
}

pub fn spawn_settings() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = Command::new(exe).arg("--settings").spawn();
    }
}

/// Replace newlines with the standard return glyph and trim the *whole* title
/// (including any prefix such as 📌) to 36 characters with a trailing ellipsis.
pub fn truncate_menu_title(text: &str) -> String {
    truncate_with_prefix("", text)
}

fn truncate_with_prefix(prefix: &str, text: &str) -> String {
    // Trim the raw text first: otherwise a whitespace-only string becomes a
    // single `↵` after newline replacement and looks like a real menu row.
    let one_line = text
        .trim()
        .replace("\r\n", "↵")
        .replace(['\n', '\r'], "↵")
        .replace('\t', " ")
        .trim()
        .to_string();
    let combined = format!("{prefix}{one_line}");
    if combined.chars().count() > MENU_TITLE_CHARS {
        let mut out: String = combined
            .chars()
            .take(MENU_TITLE_CHARS - 1)
            .collect();
        out.push('…');
        out
    } else {
        combined
    }
}

/// Newest-first history entries shown in the caret menu (at most nine).
fn caret_history(history: &[HistoryItem]) -> &[HistoryItem] {
    &history[..history.len().min(HISTORY_LIMIT)]
}

/// Digit shown on a normal history row.  Kept pure so the 1–9 mapping is testable.
fn quick_slot_key(index: usize) -> String {
    (index + 1).to_string()
}

fn item(
    mtm: MainThreadMarker,
    target: &MenuTarget,
    title: &str,
    action: objc2::runtime::Sel,
    key: &str,
    payload: Option<&str>,
    key_mask: NSEventModifierFlags,
    tooltip: Option<&str>,
) -> Retained<NSMenuItem> {
    let title = NSString::from_str(title);
    let key = NSString::from_str(key);
    // SAFETY: action is one of the selectors implemented above.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &title,
            Some(action),
            &key,
        )
    };
    item.setKeyEquivalentModifierMask(key_mask);
    // SAFETY: target is a valid MenuTarget and represented object is an NSString.
    unsafe { item.setTarget(Some(as_any(target))) };
    if let Some(payload) = payload {
        let value = NSString::from_str(payload);
        // SAFETY: representedObject is a strong NSString.
        unsafe { item.setRepresentedObject(Some(as_any(&*value))) };
    }
    if let Some(tooltip) = tooltip {
        item.setToolTip(Some(&NSString::from_str(tooltip)));
    }
    item
}

/// Mark a status item with a stable localization key.
fn set_menu_key(menu_item: &NSMenuItem, key: &str) {
    let value = NSString::from_str(key);
    // SAFETY: representedObject is retained by the item and value is a valid
    // NSString (same pattern used for caret payloads above).
    unsafe { menu_item.setRepresentedObject(Some(as_any(&*value))) };
}

fn separator(mtm: MainThreadMarker) -> Retained<NSMenuItem> {
    NSMenuItem::separatorItem(mtm)
}

fn build_history_menu(
    mtm: MainThreadMarker,
    target: &MenuTarget,
    pinned: &[HistoryItem],
    history: &[HistoryItem],
) -> Retained<NSMenu> {
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Pastlify"));
    menu.setAutoenablesItems(false);

    let visible_history = caret_history(history);
    let add_entry = |entry: &HistoryItem, prefix: &str, key: &str| {
        let title = if prefix.is_empty() {
            truncate_menu_title(&entry.preview_text)
        } else {
            truncate_with_prefix(prefix, &entry.preview_text)
        };
        // NOTE(AI): this task still only records text.  Typed menu actions are
        // added in a later task; non-text payloads are not captured yet.
        let payload = entry.payload.text().unwrap_or_default();
        let menu_item = item(
            mtm,
            target,
            &title,
            sel!(selectEntry:),
            key,
            Some(payload),
            NSEventModifierFlags::empty(),
            Some(payload),
        );
        menu.addItem(&menu_item);
    };

    for entry in pinned {
        add_entry(entry, "📌 ", "");
    }
    if !pinned.is_empty() && !visible_history.is_empty() {
        menu.addItem(&separator(mtm));
    }

    if pinned.is_empty() && visible_history.is_empty() {
        // NOTE(AI): a localized, disabled placeholder is friendlier than a
        // completely empty popup (and is one of the strings we must translate).
        let lang = app::global().settings_snapshot().language;
        let placeholder = item(
            mtm,
            target,
            menu_title(lang, MenuTextKey::EmptyHistory),
            sel!(noAction:),
            "",
            None,
            NSEventModifierFlags::empty(),
            None,
        );
        placeholder.setEnabled(false);
        menu.addItem(&placeholder);
    }
    for (index, entry) in visible_history.iter().enumerate() {
        add_entry(entry, "", &quick_slot_key(index));
    }

    menu
}

/// Open the history menu at the text caret (fallback: mouse pointer).
pub fn show_history_menu() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = app::global();
    // The settings window is a different process; pick up language/hotkey
    // changes saved since the last clipboard poll before building the menu.
    app.maybe_reload_settings();
    let snapshot = app.history_snapshot();
    let target = MenuTarget::new(mtm);
    let menu = build_history_menu(mtm, &target, &snapshot.pinned, &snapshot.history);

    // NOTE(AI): Do NOT activate our accessory app here.  If we did, the
    // user's editor would lose key focus and the synthetic Cmd+V would be
    // delivered to Pastlify (which has no window) instead of the editor.
    // NSMenu tracking itself receives arrows/Return/digits without activation.
    let previous_app = NSWorkspace::sharedWorkspace().frontmostApplication();
    let point = crate::accessibility::caret_screen_point();
    menu.popUpMenuPositioningItem_atLocation_inView(None, point, None);

    // Keep the target alive until menu tracking is over (see note above).
    drop(target);

    if let Some(text) = PENDING.lock().unwrap().take() {
        if let Some(previous) = previous_app {
            // Make sure the app that owned the caret is frontmost again before
            // synthesizing Cmd+V.
            #[allow(deprecated)]
            let _ = previous.activateWithOptions(
                NSApplicationActivationOptions::ActivateAllWindows
                    | NSApplicationActivationOptions::ActivateIgnoringOtherApps,
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        app.paste_text(&text);
    }
}

/// Retitle existing status items from the current on-disk settings.  Invoked
/// by `NSMenuDelegate::menuNeedsUpdate:` just before AppKit opens the menu.
fn refresh_status_menu_titles(menu: &NSMenu) {
    let app = app::global();
    app.maybe_reload_settings();
    let lang = app.settings_snapshot().language;
    for menu_item in menu.itemArray().iter() {
        let Some(object) = menu_item.representedObject() else {
            continue;
        };
        let Some(key) = object.downcast_ref::<NSString>() else {
            continue;
        };
        if let Some(text_key) = MenuTextKey::from_key(&key.to_string()) {
            menu_item.setTitle(&NSString::from_str(menu_title(lang, text_key)));
        }
    }
}

fn add_status_item(
    mtm: MainThreadMarker,
    target: &MenuTarget,
    menu: &NSMenu,
    lang: Language,
    key: MenuTextKey,
    action: objc2::runtime::Sel,
    key_equivalent: &str,
    mask: NSEventModifierFlags,
) {
    let item = item(
        mtm,
        target,
        menu_title(lang, key),
        action,
        key_equivalent,
        None,
        mask,
        None,
    );
    set_menu_key(&item, key.key());
    menu.addItem(&item);
}

/// Build the persistent status-bar menu.  The returned menu is retained by the
/// NSStatusItem; the target and the delegate are leaked because their AppKit
/// properties are weak/assign.
pub fn build_status_menu(mtm: MainThreadMarker) -> Retained<NSMenu> {
    let target = MenuTarget::new(mtm);
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Pastlify"));
    menu.setAutoenablesItems(false);

    let lang = app::global().settings_snapshot().language;
    add_status_item(
        mtm, &target, &menu, lang, MenuTextKey::ShowHistory, sel!(showHistory:), "",
        NSEventModifierFlags::empty(),
    );
    add_status_item(
        mtm, &target, &menu, lang, MenuTextKey::PinCurrent, sel!(pinCurrent:), "",
        NSEventModifierFlags::empty(),
    );
    add_status_item(
        mtm, &target, &menu, lang, MenuTextKey::ClearHistory, sel!(clearHistory:), "",
        NSEventModifierFlags::empty(),
    );
    add_status_item(
        mtm, &target, &menu, lang, MenuTextKey::UnpinAll, sel!(unpinAll:), "",
        NSEventModifierFlags::empty(),
    );
    menu.addItem(&separator(mtm));
    add_status_item(
        mtm, &target, &menu, lang, MenuTextKey::Settings, sel!(openSettings:), ",",
        NSEventModifierFlags::Command,
    );
    add_status_item(
        mtm, &target, &menu, lang, MenuTextKey::Quit, sel!(quitApp:), "q",
        NSEventModifierFlags::Command,
    );

    // NOTE(AI): NSMenu.delegate is a weak/assign property, so the delegate
    // must outlive the menu.  One tiny leaked object per daemon launch.
    let delegate = StatusMenuDelegate::new(mtm);
    menu.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    std::mem::forget(delegate);
    std::mem::forget(target);
    menu
}

/// Create the menu-bar item.  The caller must keep the returned item alive.
pub fn install_status_item(mtm: MainThreadMarker) -> Retained<NSStatusItem> {
    use objc2_app_kit::{NSImage, NSStatusBar, NSVariableStatusItemLength};

    let status_bar = NSStatusBar::systemStatusBar();
    let item = status_bar.statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = item.button(mtm) {
        if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("list.clipboard"),
            Some(&NSString::from_str("Pastlify")),
        ) {
            image.setTemplate(true);
            button.setImage(Some(&image));
        } else {
            button.setTitle(&NSString::from_str("P"));
        }
        button.setToolTip(Some(&NSString::from_str("Pastlify — hold ⌘V for history")));
    }
    let menu = build_status_menu(mtm);
    item.setMenu(Some(&menu));
    item
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_at_36_characters_including_ellipsis() {
        let input = "a".repeat(100);
        let out = truncate_menu_title(&input);
        assert_eq!(out.chars().count(), MENU_TITLE_CHARS);
        assert!(out.ends_with('…'));
    }

    #[test]
    fn truncation_counts_prefix_too() {
        let out = truncate_with_prefix("📌 ", &"a".repeat(100));
        assert_eq!(out.chars().count(), MENU_TITLE_CHARS);
        assert!(out.starts_with("📌 "));
        assert!(out.ends_with('…'));
    }

    #[test]
    fn keeps_short_text_unchanged() {
        assert_eq!(truncate_menu_title("hello"), "hello");
    }

    #[test]
    fn newlines_become_return_glyph() {
        assert_eq!(truncate_menu_title("a\nb\r\nc"), "a↵b↵c");
    }

    #[test]
    fn exactly_36_chars_gets_no_ellipsis() {
        let input = "b".repeat(MENU_TITLE_CHARS);
        let out = truncate_menu_title(&input);
        assert_eq!(out, input);
    }

    #[test]
    fn caret_menu_shows_only_newest_nine_history_entries() {
        let history: Vec<HistoryItem> = (0..12)
            .map(|index| HistoryItem::new_text(format!("entry-{index}")))
            .collect();
        let visible = caret_history(&history);
        assert_eq!(visible.len(), HISTORY_LIMIT);
        assert_eq!(visible.first().unwrap().preview_text, "entry-0");
        assert_eq!(visible.last().unwrap().preview_text, "entry-8");
    }

    #[test]
    fn all_normal_entries_are_reachable_with_digits_one_to_nine() {
        let history: Vec<HistoryItem> = (0..HISTORY_LIMIT + 3)
            .map(|index| HistoryItem::new_text(format!("entry-{index}")))
            .collect();
        let visible = caret_history(&history);
        let keys: Vec<String> = (0..visible.len()).map(quick_slot_key).collect();
        assert_eq!(keys, ["1", "2", "3", "4", "5", "6", "7", "8", "9"]);
    }

    #[test]
    fn localization_matrix_is_complete_for_both_languages() {
        for lang in [Language::En, Language::Ru] {
            for key in MenuTextKey::ALL {
                let title = menu_title(lang, key);
                assert!(!title.is_empty(), "{lang:?} / {key:?} is empty");
                assert!(!title.trim().is_empty(), "{lang:?} / {key:?} is whitespace");
                assert_ne!(title, key.key(), "{lang:?} / {key:?} is still a key");
            }
        }
    }

    #[test]
    fn russian_menu_has_no_untranslated_rows() {
        let untranslated = [
            "Show", "Pin", "Clear", "Unpin", "Settings", "Quit", "History", "empty",
        ];
        for key in MenuTextKey::ALL {
            let en = menu_title(Language::En, key);
            let ru = menu_title(Language::Ru, key);
            assert_ne!(en, ru, "{key:?} was not translated");
            for token in untranslated {
                assert!(!ru.contains(token), "RU {key:?} still contains '{token}'");
            }
        }
    }

    #[test]
    fn russian_titles_match_the_spec() {
        let expected = [
            (MenuTextKey::ShowHistory, "Показать историю буфера..."),
            (MenuTextKey::PinCurrent, "Закрепить текущий буфер"),
            (MenuTextKey::ClearHistory, "Очистить историю"),
            (MenuTextKey::UnpinAll, "Открепить всё"),
            (MenuTextKey::Settings, "Настройки..."),
            (MenuTextKey::Quit, "Выйти из Pastlify"),
            (MenuTextKey::EmptyHistory, "История пуста"),
        ];
        for (key, title) in expected {
            assert_eq!(menu_title(Language::Ru, key), title, "{key:?}");
        }
    }

    #[test]
    fn english_titles_match_the_spec() {
        let expected = [
            (MenuTextKey::ShowHistory, "Show clipboard history..."),
            (MenuTextKey::PinCurrent, "Pin current clipboard"),
            (MenuTextKey::ClearHistory, "Clear history"),
            (MenuTextKey::UnpinAll, "Unpin all"),
            (MenuTextKey::Settings, "Settings..."),
            (MenuTextKey::Quit, "Quit Pastlify"),
            (MenuTextKey::EmptyHistory, "History is empty"),
        ];
        for (key, title) in expected {
            assert_eq!(menu_title(Language::En, key), title, "{key:?}");
        }
    }

    #[test]
    fn represented_object_keys_are_stable_and_unique() {
        let mut keys = std::collections::HashSet::new();
        for key in MenuTextKey::ALL {
            assert!(!key.key().is_empty());
            assert!(keys.insert(key.key()), "duplicate key {}", key.key());
            assert_eq!(MenuTextKey::from_key(key.key()), Some(key));
        }
        assert_eq!(MenuTextKey::from_key("unknown"), None);
    }

    #[test]
    fn caret_placeholder_is_localized_for_both_languages() {
        let en = menu_title(Language::En, MenuTextKey::EmptyHistory);
        let ru = menu_title(Language::Ru, MenuTextKey::EmptyHistory);
        assert_eq!(en, "History is empty");
        assert_eq!(ru, "История пуста");
        assert_ne!(en, ru);
    }

    #[test]
    fn emoji_titles_are_truncated_by_chars_not_bytes() {
        let out = truncate_menu_title(&"😀".repeat(40));
        assert_eq!(out.chars().count(), MENU_TITLE_CHARS);
        assert!(out.ends_with('…'));
    }

    #[test]
    fn multibyte_title_at_36_char_boundary_does_not_panic() {
        let exactly = "ж".repeat(MENU_TITLE_CHARS);
        assert_eq!(truncate_menu_title(&exactly), exactly);
        let longer = "ж".repeat(MENU_TITLE_CHARS + 1);
        let out = truncate_menu_title(&longer);
        assert_eq!(out.chars().count(), MENU_TITLE_CHARS);
        assert!(out.ends_with('…'));
    }

    #[test]
    fn tabs_become_spaces_and_prefix_is_trimmed() {
        assert_eq!(truncate_with_prefix("📌 ", "a\tb"), "📌 a b");
        assert_eq!(truncate_menu_title("  hello  "), "hello");
    }

    #[test]
    fn empty_and_whitespace_only_titles_stay_empty() {
        assert_eq!(truncate_menu_title(""), "");
        assert_eq!(truncate_menu_title("   \t\n "), "");
    }
}
