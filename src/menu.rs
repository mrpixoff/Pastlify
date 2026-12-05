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

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, sel, AnyThread, MainThreadOnly};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSApplication, NSApplicationActivationOptions, NSImage,
    NSMenu, NSMenuDelegate, NSMenuItem, NSEventModifierFlags, NSStatusItem, NSWorkspace,
};
use objc2_foundation::{MainThreadMarker, NSSize, NSString};
use uuid::Uuid;

use crate::app::{self, App, PasteError};
use crate::storage::{ContentPayload, HistoryItem, Language, HISTORY_LIMIT};
use crate::transformers::{
    self, detect_table, to_csv, to_json, to_markdown, FileAction, TableFormat, TransformError,
};

static PENDING: Mutex<Option<MenuAction>> = Mutex::new(None);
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
    TableActions,
    ConvertCsv,
    ConvertTsv,
    ConvertMarkdown,
    ConvertJson,
    ImageActions,
    PasteOriginal,
    ExtractText,
    FileActions,
    PasteFileReference,
    CopyRelativePath,
    CopyFilename,
    CopyBase64,
    ImageUnavailable,
    ItemUnavailable,
    NoTextFound,
    OcrFailed,
    OcrSuccess,
    EncodeFailed,
    FileMissing,
    ImagePasteFailed,
    PathNotUtf8,
    LargeFileTitle,
    Base64Warning,
}

impl MenuTextKey {
    pub const ALL: [Self; 31] = [
        Self::ShowHistory,
        Self::PinCurrent,
        Self::ClearHistory,
        Self::UnpinAll,
        Self::Settings,
        Self::Quit,
        Self::EmptyHistory,
        Self::TableActions,
        Self::ConvertCsv,
        Self::ConvertTsv,
        Self::ConvertMarkdown,
        Self::ConvertJson,
        Self::ImageActions,
        Self::PasteOriginal,
        Self::ExtractText,
        Self::FileActions,
        Self::PasteFileReference,
        Self::CopyRelativePath,
        Self::CopyFilename,
        Self::CopyBase64,
        Self::ImageUnavailable,
        Self::ItemUnavailable,
        Self::NoTextFound,
        Self::OcrFailed,
        Self::OcrSuccess,
        Self::EncodeFailed,
        Self::FileMissing,
        Self::ImagePasteFailed,
        Self::PathNotUtf8,
        Self::LargeFileTitle,
        Self::Base64Warning,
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
            Self::TableActions => "caret.table_actions",
            Self::ConvertCsv => "caret.convert_csv",
            Self::ConvertTsv => "caret.convert_tsv",
            Self::ConvertMarkdown => "caret.convert_markdown",
            Self::ConvertJson => "caret.convert_json",
            Self::ImageActions => "caret.image_actions",
            Self::PasteOriginal => "caret.paste_original",
            Self::ExtractText => "caret.extract_text",
            Self::FileActions => "caret.file_actions",
            Self::PasteFileReference => "caret.paste_file_reference",
            Self::CopyRelativePath => "caret.copy_relative_path",
            Self::CopyFilename => "caret.copy_filename",
            Self::CopyBase64 => "caret.copy_base64",
            Self::ImageUnavailable => "alert.image_unavailable",
            Self::ItemUnavailable => "alert.item_unavailable",
            Self::NoTextFound => "alert.no_text_found",
            Self::OcrFailed => "alert.ocr_failed",
            Self::OcrSuccess => "alert.ocr_success",
            Self::EncodeFailed => "alert.encode_failed",
            Self::FileMissing => "alert.file_missing",
            Self::ImagePasteFailed => "alert.image_paste_failed",
            Self::PathNotUtf8 => "alert.path_not_utf8",
            Self::LargeFileTitle => "alert.large_file_title",
            Self::Base64Warning => "alert.base64_warning",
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
        (Language::En, MenuTextKey::TableActions) => "Table actions",
        (Language::Ru, MenuTextKey::TableActions) => "Действия с таблицей",
        (Language::En, MenuTextKey::ConvertCsv) => "Convert to CSV",
        (Language::Ru, MenuTextKey::ConvertCsv) => "Преобразовать в CSV",
        (Language::En, MenuTextKey::ConvertTsv) => "Paste as TSV",
        (Language::Ru, MenuTextKey::ConvertTsv) => "Вставить как TSV",
        (Language::En, MenuTextKey::ConvertMarkdown) => "Convert to Markdown",
        (Language::Ru, MenuTextKey::ConvertMarkdown) => "Преобразовать в Markdown",
        (Language::En, MenuTextKey::ConvertJson) => "Convert to JSON",
        (Language::Ru, MenuTextKey::ConvertJson) => "Преобразовать в JSON",
        (Language::En, MenuTextKey::ImageActions) => "Image actions",
        (Language::Ru, MenuTextKey::ImageActions) => "Действия с изображением",
        (Language::En, MenuTextKey::PasteOriginal) => "Paste Original",
        (Language::Ru, MenuTextKey::PasteOriginal) => "Вставить оригинал",
        (Language::En, MenuTextKey::ExtractText) => "Extract Text (OCR)",
        (Language::Ru, MenuTextKey::ExtractText) => "Извлечь текст (OCR)",
        (Language::En, MenuTextKey::FileActions) => "File actions",
        (Language::Ru, MenuTextKey::FileActions) => "Действия с файлом",
        (Language::En, MenuTextKey::PasteFileReference) => "Paste File Reference",
        (Language::Ru, MenuTextKey::PasteFileReference) => "Вставить ссылку на файл",
        (Language::En, MenuTextKey::CopyRelativePath) => "Copy Relative Path",
        (Language::Ru, MenuTextKey::CopyRelativePath) => "Копировать относительный путь",
        (Language::En, MenuTextKey::CopyFilename) => "Copy Filename",
        (Language::Ru, MenuTextKey::CopyFilename) => "Копировать имя файла",
        (Language::En, MenuTextKey::CopyBase64) => "Copy Base64",
        (Language::Ru, MenuTextKey::CopyBase64) => "Копировать Base64",
        (Language::En, MenuTextKey::ImageUnavailable) => "Image unavailable",
        (Language::Ru, MenuTextKey::ImageUnavailable) => "Изображение недоступно",
        (Language::En, MenuTextKey::ItemUnavailable) => "Item no longer available",
        (Language::Ru, MenuTextKey::ItemUnavailable) => "Элемент больше недоступен",
        (Language::En, MenuTextKey::NoTextFound) => "No text found",
        (Language::Ru, MenuTextKey::NoTextFound) => "Текст не найден",
        (Language::En, MenuTextKey::OcrFailed) => "Could not extract text",
        (Language::Ru, MenuTextKey::OcrFailed) => "Не удалось извлечь текст",
        (Language::En, MenuTextKey::OcrSuccess) => "Text recognized & copied (press ⌘V)",
        (Language::Ru, MenuTextKey::OcrSuccess) => {
            "Текст распознан и скопирован в буфер (нажмите ⌘V)"
        }
        (Language::En, MenuTextKey::EncodeFailed) => "Failed to encode: %@",
        (Language::Ru, MenuTextKey::EncodeFailed) => "Не удалось закодировать: %@",
        (Language::En, MenuTextKey::FileMissing) => "File no longer exists",
        (Language::Ru, MenuTextKey::FileMissing) => "Файл больше не существует",
        (Language::En, MenuTextKey::ImagePasteFailed) => "Could not paste image",
        (Language::Ru, MenuTextKey::ImagePasteFailed) => "Не удалось вставить изображение",
        (Language::En, MenuTextKey::PathNotUtf8) => "Path is not valid UTF-8",
        (Language::Ru, MenuTextKey::PathNotUtf8) => "Путь не является корректным UTF-8",
        (Language::En, MenuTextKey::LargeFileTitle) => "Large file",
        (Language::Ru, MenuTextKey::LargeFileTitle) => "Большой файл",
        (Language::En, MenuTextKey::Base64Warning) => {
            "This file is %@. Base64 encoding may use a lot of memory. Continue?"
        }
        (Language::Ru, MenuTextKey::Base64Warning) => {
            "Размер файла: %@. Кодирование Base64 может потребовать много памяти. Продолжить?"
        }
    }
}

/// Fill a localized `%@` placeholder (used by the two formatted alert strings).
fn format_menu_title(lang: Language, key: MenuTextKey, argument: &str) -> String {
    menu_title(lang, key).replace("%@", argument)
}

/// A fully typed caret-menu choice.  Only this value crosses from AppKit menu
/// tracking back to the paste step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
    Paste(Uuid),
    Transform { id: Uuid, format: TableFormat },
    Ocr { id: Uuid },
    FileAction { id: Uuid, action: FileAction },
}

/// The serialized form stored in `representedObject`; kept as an alias so the
/// encoding is testable without any AppKit objects.
#[allow(dead_code)] // NOTE(AI): tests address the encoded form by this name.
pub type MenuActionKey = MenuAction;

impl MenuAction {
    pub fn encode(&self) -> String {
        match self {
            Self::Paste(id) => format!("{id}|paste"),
            Self::Transform { id, format } => format!("{id}|transform|{}", table_format_key(*format)),
            Self::Ocr { id } => format!("{id}|ocr"),
            Self::FileAction { id, action } => {
                format!("{id}|file|{}", file_action_key(*action))
            }
        }
    }

    pub fn decode(encoded: &str) -> Option<Self> {
        let mut parts = encoded.split('|');
        let id = Uuid::parse_str(parts.next()?).ok()?;
        match parts.next()? {
            "paste" if parts.next().is_none() => Some(Self::Paste(id)),
            "ocr" if parts.next().is_none() => Some(Self::Ocr { id }),
            "transform" => {
                let format = table_format_from_key(parts.next()?)?;
                if parts.next().is_some() {
                    return None;
                }
                Some(Self::Transform { id, format })
            }
            "file" => {
                let action = file_action_from_key(parts.next()?)?;
                if parts.next().is_some() {
                    return None;
                }
                Some(Self::FileAction { id, action })
            }
            _ => None,
        }
    }
}

fn table_format_key(format: TableFormat) -> &'static str {
    match format {
        TableFormat::Csv => "csv",
        TableFormat::Tsv => "tsv",
        TableFormat::Markdown => "markdown",
        TableFormat::Json => "json",
    }
}

fn table_format_from_key(key: &str) -> Option<TableFormat> {
    match key {
        "csv" => Some(TableFormat::Csv),
        "tsv" => Some(TableFormat::Tsv),
        "markdown" => Some(TableFormat::Markdown),
        "json" => Some(TableFormat::Json),
        _ => None,
    }
}

fn file_action_key(action: FileAction) -> &'static str {
    match action {
        FileAction::RelativePath => "relative",
        FileAction::Filename => "filename",
        FileAction::Base64 => "base64",
    }
}

fn file_action_from_key(key: &str) -> Option<FileAction> {
    match key {
        "relative" => Some(FileAction::RelativePath),
        "filename" => Some(FileAction::Filename),
        "base64" => Some(FileAction::Base64),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionKind {
    Table,
    Image,
    File,
}

/// Pure classification used by both menu construction and tests.
pub fn action_kind_for_item(entry: &HistoryItem) -> Option<ActionKind> {
    match &entry.payload {
        ContentPayload::Text { text } => detect_table(text).map(|_| ActionKind::Table),
        ContentPayload::ImageCachePath { .. } => Some(ActionKind::Image),
        ContentPayload::FileUrls { .. } => Some(ActionKind::File),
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
                if let Some(action) = MenuAction::decode(&text.to_string()) {
                    *PENDING.lock().unwrap() = Some(action);
                }
            }
        }

        #[unsafe(method(clearHistory:))]
        fn clear_history(&self, _sender: &NSMenuItem) {
            app::global().clear_history();
        }

        #[unsafe(method(pinCurrent:))]
        fn pin_current(&self, _sender: &NSMenuItem) {
            let _ = app::global().pin_current();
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
#[allow(dead_code)] // NOTE(AI): public title helper exercised by the menu tests.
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
    lang: Language,
    pinned: &[HistoryItem],
    history: &[HistoryItem],
) -> Retained<NSMenu> {
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Pastlify"));
    menu.setAutoenablesItems(false);

    let visible_history = caret_history(history);
    let add_entry = |entry: &HistoryItem, pinned_prefix: &str, key: &str| {
        let media_prefix = match entry.payload {
            ContentPayload::ImageCachePath { .. } => "🖼 ",
            ContentPayload::FileUrls { .. } => "📄 ",
            ContentPayload::Text { .. } => "",
        };
        let prefix = format!("{pinned_prefix}{media_prefix}");
        let title = truncate_with_prefix(&prefix, &entry.preview_text);
        // SAFETY: `item` stores a strong NSString represented object, and the
        // encoded action is pure ASCII that never collides with status keys.
        let payload = MenuAction::Paste(entry.id).encode();
        // Text rows keep the full text in the tooltip; rich rows show their
        // dimension/filename preview.
        let tooltip = entry.payload.text().unwrap_or(&entry.preview_text);
        let menu_item = item(
            mtm,
            target,
            &title,
            sel!(selectEntry:),
            key,
            Some(&payload),
            NSEventModifierFlags::empty(),
            Some(tooltip),
        );
        apply_row_image(mtm, &menu_item, entry);
        menu.addItem(&menu_item);

        if let Some(kind) = action_kind_for_item(entry) {
            add_action_row(mtm, target, &menu, lang, entry, kind);
        }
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
        // Digits belong only to the direct rows, never to their action rows.
        add_entry(entry, "", &quick_slot_key(index));
    }

    menu
}

/// Native icons are loaded only while a menu is being built.  A missing cache
/// file simply leaves the localized emoji prefix in place.
fn apply_row_image(mtm: MainThreadMarker, menu_item: &NSMenuItem, entry: &HistoryItem) {
    let path = match &entry.payload {
        ContentPayload::ImageCachePath { path } => path.clone(),
        ContentPayload::FileUrls { files } => match files.first().and_then(|file| file.path().ok()) {
            Some(path) => path,
            None => return,
        },
        ContentPayload::Text { .. } => return,
    };
    let ns_path = NSString::from_str(&path.to_string_lossy());
    let image = match &entry.payload {
        ContentPayload::ImageCachePath { .. } => {
            NSImage::initWithContentsOfFile(NSImage::alloc(), &ns_path)
        }
        _ => Some(NSWorkspace::sharedWorkspace().iconForFile(&ns_path)),
    };
    let Some(image) = image else {
        return;
    };
    image.setSize(NSSize {
        width: 16.0,
        height: 16.0,
    });
    let _ = mtm;
    menu_item.setImage(Some(&image));
}

fn add_action_item(
    mtm: MainThreadMarker,
    target: &MenuTarget,
    submenu: &NSMenu,
    title: &str,
    action: MenuAction,
) {
    let encoded = action.encode();
    let menu_item = item(
        mtm,
        target,
        title,
        sel!(selectEntry:),
        "",
        Some(&encoded),
        NSEventModifierFlags::empty(),
        None,
    );
    submenu.addItem(&menu_item);
}

fn add_action_row(
    mtm: MainThreadMarker,
    target: &MenuTarget,
    menu: &NSMenu,
    lang: Language,
    entry: &HistoryItem,
    kind: ActionKind,
) {
    let title_key = match kind {
        ActionKind::Table => MenuTextKey::TableActions,
        ActionKind::Image => MenuTextKey::ImageActions,
        ActionKind::File => MenuTextKey::FileActions,
    };
    let title = menu_title(lang, title_key);
    let row = item(
        mtm,
        target,
        title,
        sel!(noAction:),
        "",
        None,
        NSEventModifierFlags::empty(),
        None,
    );
    row.setIndentationLevel(1);

    let submenu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title));
    submenu.setAutoenablesItems(false);
    match kind {
        ActionKind::Table => {
            for (key, format) in [
                (MenuTextKey::ConvertCsv, TableFormat::Csv),
                (MenuTextKey::ConvertTsv, TableFormat::Tsv),
                (MenuTextKey::ConvertMarkdown, TableFormat::Markdown),
                (MenuTextKey::ConvertJson, TableFormat::Json),
            ] {
                add_action_item(
                    mtm,
                    target,
                    &submenu,
                    menu_title(lang, key),
                    MenuAction::Transform {
                        id: entry.id,
                        format,
                    },
                );
            }
        }
        ActionKind::Image => {
            add_action_item(
                mtm,
                target,
                &submenu,
                menu_title(lang, MenuTextKey::PasteOriginal),
                MenuAction::Paste(entry.id),
            );
            add_action_item(
                mtm,
                target,
                &submenu,
                menu_title(lang, MenuTextKey::ExtractText),
                MenuAction::Ocr { id: entry.id },
            );
        }
        ActionKind::File => {
            let file_count = match &entry.payload {
                ContentPayload::FileUrls { files } => files.len(),
                _ => 0,
            };
            add_action_item(
                mtm,
                target,
                &submenu,
                menu_title(lang, MenuTextKey::PasteFileReference),
                MenuAction::Paste(entry.id),
            );
            for (key, action) in [
                (MenuTextKey::CopyRelativePath, FileAction::RelativePath),
                (MenuTextKey::CopyFilename, FileAction::Filename),
            ] {
                add_action_item(
                    mtm,
                    target,
                    &submenu,
                    menu_title(lang, key),
                    MenuAction::FileAction { id: entry.id, action },
                );
            }
            // Concatenating Base64 blobs is never useful.
            if file_count == 1 {
                add_action_item(
                    mtm,
                    target,
                    &submenu,
                    menu_title(lang, MenuTextKey::CopyBase64),
                    MenuAction::FileAction {
                        id: entry.id,
                        action: FileAction::Base64,
                    },
                );
            }
        }
    }
    // NOTE(AI): NSMenuItem.submenu is a strong property, and `row` owns it.
    row.setSubmenu(Some(&submenu));
    menu.addItem(&row);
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
    let lang = app.settings_snapshot().language;
    let snapshot = app.history_snapshot();
    let target = MenuTarget::new(mtm);
    // A stale selection must never fire after a previous cancelled menu.
    *PENDING.lock().unwrap() = None;
    let menu = build_history_menu(mtm, &target, lang, &snapshot.pinned, &snapshot.history);

    // NOTE(AI): Do NOT activate our accessory app here.  If we did, the
    // user's editor would lose key focus and the synthetic Cmd+V would be
    // delivered to Pastlify (which has no window) instead of the editor.
    // NSMenu tracking itself receives arrows/Return/digits without activation.
    let previous_app = NSWorkspace::sharedWorkspace().frontmostApplication();
    let point = crate::accessibility::caret_screen_point();
    menu.popUpMenuPositioningItem_atLocation_inView(None, point, None);

    // Keep the target alive until menu tracking is over (see note above).
    drop(target);

    if let Some(action) = PENDING.lock().unwrap().take() {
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
        execute_menu_action(&app, action);
    }
}

fn execute_menu_action(app: &std::sync::Arc<App>, action: MenuAction) {
    let lang = app.settings_snapshot().language;
    match action {
        MenuAction::Paste(id) => paste_entry(app, id, lang),
        MenuAction::Transform { id, format } => transform_entry(app, id, format, lang),
        MenuAction::Ocr { id } => run_ocr(app.clone(), id, lang),
        MenuAction::FileAction { id, action } => run_file_action(app, id, action, lang),
    }
}

fn payload_for(app: &App, id: Uuid) -> Option<ContentPayload> {
    let history = app.history_snapshot();
    history
        .history
        .iter()
        .chain(history.pinned.iter())
        .find(|entry| entry.id == id)
        .map(|entry| entry.payload.clone())
}

fn paste_entry(app: &App, id: Uuid, lang: Language) {
    let Some(payload) = payload_for(app, id) else {
        show_alert(lang, MenuTextKey::ItemUnavailable);
        return;
    };
    if let ContentPayload::ImageCachePath { path } = &payload {
        if !path.exists() {
            show_alert(lang, MenuTextKey::ImageUnavailable);
            return;
        }
    }
    if let Err(error) = app.paste_payload(&payload) {
        let key = match (&payload, &error) {
            (ContentPayload::ImageCachePath { .. }, _)
            | (_, PasteError::Clipboard(_)) => MenuTextKey::ImagePasteFailed,
            _ => MenuTextKey::ItemUnavailable,
        };
        show_alert(lang, key);
    }
}

fn transform_entry(app: &App, id: Uuid, format: TableFormat, lang: Language) {
    let Some(payload) = payload_for(app, id) else {
        show_alert(lang, MenuTextKey::ItemUnavailable);
        return;
    };
    let Some(table) = payload.text().and_then(detect_table) else {
        show_alert(lang, MenuTextKey::ItemUnavailable);
        return;
    };
    let result: Result<String, TransformError> = match format {
        TableFormat::Csv => to_csv(&table),
        TableFormat::Tsv => transformers::to_tsv(&table),
        TableFormat::Markdown => to_markdown(&table),
        TableFormat::Json => to_json(&table),
    };
    match result {
        Ok(text) => {
            if app
                .paste_payload(&ContentPayload::Text { text })
                .is_err()
            {
                show_alert(lang, MenuTextKey::ItemUnavailable);
            }
        }
        Err(_) => show_alert(lang, MenuTextKey::ItemUnavailable),
    }
}

fn run_ocr(app: std::sync::Arc<App>, id: Uuid, lang: Language) {
    let path = match payload_for(&app, id) {
        Some(ContentPayload::ImageCachePath { path }) => path,
        _ => {
            show_alert(lang, MenuTextKey::ItemUnavailable);
            return;
        }
    };
    if !path.exists() {
        show_alert(lang, MenuTextKey::ImageUnavailable);
        return;
    }
    // Vision is synchronous and can take seconds; never block menu handling.
    std::thread::spawn(move || match crate::ocr::extract_text(&path, lang) {
        Ok(text) => {
            let line_count = text.lines().count();
            app.record_text(text.clone());
            match app.copy_concealed_text(&text) {
                Ok(()) => {
                    eprintln!(
                        "Pastlify: OCR copied {line_count} line(s) from {}",
                        path.display()
                    );
                    notify_ocr_success(lang);
                }
                Err(error) => {
                    eprintln!("Pastlify: OCR could not copy text: {error}");
                    show_alert_async(lang, MenuTextKey::ItemUnavailable);
                }
            }
        }
        Err(crate::ocr::OcrError::Empty) => {
            eprintln!("Pastlify: OCR found no text in {}", path.display());
            show_alert_async(lang, MenuTextKey::NoTextFound)
        }
        Err(error) => {
            eprintln!("Pastlify: OCR failed for {}: {error}", path.display());
            show_alert_async(lang, MenuTextKey::OcrFailed)
        }
    });
}

fn run_file_action(app: &App, id: Uuid, action: FileAction, lang: Language) {
    let files = match payload_for(app, id) {
        Some(ContentPayload::FileUrls { files }) if !files.is_empty() => files,
        _ => {
            show_alert(lang, MenuTextKey::ItemUnavailable);
            return;
        }
    };

    match action {
        FileAction::RelativePath => {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/"));
            let pwd = std::env::var_os("PWD").map(PathBuf::from);
            let mut rendered = Vec::with_capacity(files.len());
            for file in &files {
                let Ok(path) = file.path() else {
                    show_alert(lang, MenuTextKey::PathNotUtf8);
                    return;
                };
                if !path.exists() {
                    show_alert(lang, MenuTextKey::FileMissing);
                    return;
                }
                match transformers::relative_path(&path, pwd.as_deref(), &home) {
                    Ok(relative) => rendered.push(relative),
                    Err(_) => {
                        show_alert(lang, MenuTextKey::PathNotUtf8);
                        return;
                    }
                }
            }
            copy_joined(app, &rendered, lang);
        }
        FileAction::Filename => {
            let mut rendered = Vec::with_capacity(files.len());
            for file in &files {
                let Ok(path) = file.path() else {
                    show_alert(lang, MenuTextKey::PathNotUtf8);
                    return;
                };
                if !path.exists() {
                    show_alert(lang, MenuTextKey::FileMissing);
                    return;
                }
                match transformers::filename(Path::new(&path)) {
                    Ok(name) => rendered.push(name),
                    Err(_) => {
                        show_alert(lang, MenuTextKey::PathNotUtf8);
                        return;
                    }
                }
            }
            copy_joined(app, &rendered, lang);
        }
        FileAction::Base64 => {
            if files.len() != 1 {
                show_alert(lang, MenuTextKey::ItemUnavailable);
                return;
            }
            let Ok(path) = files[0].path() else {
                show_alert(lang, MenuTextKey::PathNotUtf8);
                return;
            };
            let Ok(metadata) = std::fs::metadata(&path) else {
                show_alert(lang, MenuTextKey::FileMissing);
                return;
            };
            if metadata.len() > transformers::base64_warning_threshold()
                && !confirm_large_file(lang, &human_size(metadata.len()))
            {
                return;
            }
            let app = app::global();
            let path = path.clone();
            // Encoding can take a long time and a lot of memory; keep the UI
            // responsive and copy the concealed result when it finishes.
            std::thread::spawn(move || match transformers::encode_file_base64(&path) {
                Ok(encoded) => {
                    if app.copy_concealed_text(&encoded).is_err() {
                        show_alert_async(lang, MenuTextKey::EncodeFailed);
                    }
                }
                Err(error) => show_alert_async_with(
                    lang,
                    MenuTextKey::EncodeFailed,
                    error.to_string(),
                ),
            });
        }
    }
}

fn copy_joined(app: &App, values: &[String], lang: Language) {
    if app.copy_text(&values.join("\n")).is_err() {
        show_alert(lang, MenuTextKey::ItemUnavailable);
    }
}

fn human_size(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= MIB {
        format!("{:.1} MB", bytes as f64 / MIB)
    } else {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    }
}

fn show_alert(lang: Language, key: MenuTextKey) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(menu_title(lang, key)));
    alert.addButtonWithTitle(&NSString::from_str("OK"));
    alert.runModal();
}

fn show_alert_async(lang: Language, key: MenuTextKey) {
    dispatch::Queue::main().exec_async(move || show_alert(lang, key));
}

/// Post a native Notification Center banner.  `NSUserNotification` is the
/// pre-UserNotifications API but it needs no entitlement/authorization prompt,
/// which keeps the ad-hoc signed menu-bar app simple.
fn notify_ocr_success(lang: Language) {
    dispatch::Queue::main().exec_async(move || {
        #[allow(deprecated)]
        {
            use objc2_foundation::{NSUserNotification, NSUserNotificationCenter};

            let notification = NSUserNotification::init(NSUserNotification::alloc());
            notification.setTitle(Some(&NSString::from_str("Pastlify")));
            notification.setInformativeText(Some(&NSString::from_str(menu_title(
                lang,
                MenuTextKey::OcrSuccess,
            ))));
            NSUserNotificationCenter::defaultUserNotificationCenter()
                .deliverNotification(&notification);
        }
    });
}

fn show_alert_async_with(lang: Language, key: MenuTextKey, argument: String) {
    dispatch::Queue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let message = format_menu_title(lang, key, &argument);
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(&message));
        alert.addButtonWithTitle(&NSString::from_str("OK"));
        alert.runModal();
    });
}

fn confirm_large_file(lang: Language, size: &str) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(menu_title(lang, MenuTextKey::LargeFileTitle)));
    alert.setInformativeText(&NSString::from_str(&format_menu_title(
        lang,
        MenuTextKey::Base64Warning,
        size,
    )));
    alert.addButtonWithTitle(&NSString::from_str("Continue"));
    alert.addButtonWithTitle(&NSString::from_str("Cancel"));
    alert.runModal() == NSAlertFirstButtonReturn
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
    use crate::storage::FileRef;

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
    fn ocr_success_message_mentions_paste_shortcut() {
        assert_eq!(
            menu_title(Language::En, MenuTextKey::OcrSuccess),
            "Text recognized & copied (press ⌘V)"
        );
        assert_eq!(
            menu_title(Language::Ru, MenuTextKey::OcrSuccess),
            "Текст распознан и скопирован в буфер (нажмите ⌘V)"
        );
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

    #[test]
    fn action_key_round_trips_for_transform_and_file_actions() {
        let id = Uuid::new_v4();
        let key = MenuActionKey::Transform {
            id,
            format: TableFormat::Csv,
        };
        assert_eq!(MenuActionKey::decode(&key.encode()), Some(key));

        let key = MenuActionKey::Transform {
            id,
            format: TableFormat::Tsv,
        };
        assert_eq!(MenuActionKey::decode(&key.encode()), Some(key));

        let key = MenuActionKey::FileAction {
            id,
            action: FileAction::Base64,
        };
        assert_eq!(MenuActionKey::decode(&key.encode()), Some(key));
    }

    #[test]
    fn tsv_menu_string_is_localized() {
        assert_eq!(menu_title(Language::En, MenuTextKey::ConvertTsv), "Paste as TSV");
        assert_eq!(menu_title(Language::Ru, MenuTextKey::ConvertTsv), "Вставить как TSV");
    }

    #[test]
    fn table_action_requires_detected_table() {
        let plain = HistoryItem::new_text("hello, world");
        let table = HistoryItem::new_text("a\tb\n1\t2");
        assert_eq!(action_kind_for_item(&plain), None);
        assert_eq!(action_kind_for_item(&table), Some(ActionKind::Table));
    }

    #[test]
    fn image_and_file_rows_have_actions() {
        let image = HistoryItem::new(ContentPayload::ImageCachePath {
            path: PathBuf::from("/tmp/a.png"),
        });
        let file = HistoryItem::new(ContentPayload::FileUrls {
            files: vec![FileRef::from_path(Path::new("/tmp/a.txt")).unwrap()],
        });
        assert_eq!(action_kind_for_item(&image), Some(ActionKind::Image));
        assert_eq!(action_kind_for_item(&file), Some(ActionKind::File));
    }

    #[test]
    fn new_menu_strings_are_localized_in_both_languages() {
        for key in MenuTextKey::ALL {
            let en = menu_title(Language::En, key);
            let ru = menu_title(Language::Ru, key);
            assert!(!en.trim().is_empty());
            assert!(!ru.trim().is_empty());
            assert_ne!(en, ru, "{key:?}");
        }
    }
}
