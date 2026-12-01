# Pastlify Rich Media + Transformers Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add typed text/image/file clipboard history, table transformers, file path/Base64 actions, Vision OCR, and an image cache to Pastlify without changing its native AppKit architecture.

**Architecture:** Replace text-only history entries with `ContentPayload`/`HistoryItem`, migrate old JSON leniently, cache PNGs by content-addressed UUID, poll the pasteboard in two phases behind a write gate, and expose rich actions through sibling menu rows so digits `1`–`9` still paste directly.

**Tech Stack:** Rust 1.85, AppKit/Foundation via `objc2`, Vision via `objc2-vision`, `serde_json`, `uuid`, `base64`, existing egui settings process.

**Spec:** `docs/superpowers/specs/2026-12-01-rich-media-design.md`

## Global Constraints

- `HISTORY_LIMIT = 9`; normal history rows only. Pinned rows are unnumbered and separate.
- Image cache root: `~/Library/Caches/Pastlify/images`; filenames are `<uuid-v5>.png`.
- Image cache default limit: `500` MB; setting `image_cache_limit_mb`; sanitize to `50..=10240`.
- Base64: absolute attempt, no size cap, warn above exactly `104_857_600` bytes.
- Never store image bytes or file contents in `history.json`.
- Text entries remain capped at `200_000` characters.
- One clipboard event captures at most `1_000` file references.
- Privacy filtering runs before decoding: concealed/transient/auto-generated/password-manager types are never persisted.
- History writes stay atomic: temp file + fsync + rename.
- All new user-facing strings must be localized EN/RU.
- Keep the daemon’s typical RSS below 20 MB; image/Base64 spikes are allowed.
- No Electron, no helper daemon, no new database.
- Release profile keeps `panic = "abort"`; no new panic paths.

## Review Focus

These are the input classes most likely to break despite passing happy-path tests. Each line has an owning task test below.

1. **Poller sees Pastlify’s own write** — after any paste/transform/OCR/Base64 copy, the change must not enter history. Task 6.
2. **Malformed or prose-like table text** — ragged rows, stray quotes, prose commas, and multiline cells must not panic or show false submenus. Task 2.
3. **Non-UTF-8 file paths** — JSON must stay valid and path actions must error, not silently corrupt names. Tasks 1 and 3.
4. **Cache cleanup with pinned/current images** — protected images must never be deleted; a just-stored image must not be reaped before its history entry exists. Tasks 4 and 6.
5. **Privacy types combined with rich media** — a pasteboard exposing both image/file and concealed types must remain ignored. Task 5.
6. **Base64 failure paths** — missing files, directories, and allocation failure must return typed errors rather than panic. Task 3.

## File Structure

- `Cargo.toml` — add `uuid`, `objc2-vision`, `objc2-core-foundation`, `base64`; extend AppKit features.
- `src/storage.rs` — typed payload model, `FileRef`, lenient migration, cache-limit setting.
- `src/transformers.rs` — table detection and CSV/Markdown/JSON output; path/Base64 helpers.
- `src/cache_manager.rs` — PNG storage, content addressing, LRU cleanup.
- `src/clipboard.rs` — probe/decode split, write gate, typed pasteboard writes, TIFF→PNG.
- `src/app.rs` — typed history mutation, cache integration, self-write counts, typed paste.
- `src/ocr.rs` — Vision request and pure line assembly.
- `src/menu.rs` — typed rows, sibling action submenus, pending actions, localization.
- `src/settings_ui.rs` — image cache limit row and adjusted window height.
- `src/main.rs` — module wiring.
- `README.md`, `HANDOFF.md` — user docs and verification record.

---

### Task 1: Typed History, `FileRef`, and Migration

**Files:**
- Modify: `Cargo.toml`
- Modify: `src/storage.rs`
- Modify: `src/app.rs`
- Modify: `src/menu.rs`
- Modify: `src/settings_ui.rs` (compile-only settings field)

**Interfaces:**
- Consumes: none.
- Produces:
  - `ContentPayload::{Text{text}, ImageCachePath{path}, FileUrls{files}}`
  - `HistoryItem { id: Uuid, created_ms: u64, payload: ContentPayload, preview_text: String }`
  - `History { history: Vec<HistoryItem>, pinned: Vec<HistoryItem> }`
  - `FileRef { url: String }`, `FileRef::from_path`, `from_url`, `path`, `display_name`
  - `HistoryItem::new(payload)`, `HistoryItem::new_text(text)`
  - `ContentPayload::text()`, `ContentPayload::preview()`, `ContentPayload::matches(&self, other)`
  - `Settings.image_cache_limit_mb: u64`

- [ ] **Step 1: Add failing storage tests**

In `src/storage.rs` tests, add:

```rust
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
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test storage::tests::migrates_text_only_history_and_pins`

Expected: compile failure because `ContentPayload`, `FileRef`, and `image_cache_limit_mb` do not exist.

- [ ] **Step 3: Implement the typed model and migration**

Add dependencies in `Cargo.toml`:

```toml
uuid = { version = "1", features = ["v4", "v5", "serde"] }
base64 = "0.22"
objc2-core-foundation = "0.3"
objc2-vision = { version = "0.3", features = [
    "VNRequestHandler",
    "VNRecognizeTextRequest",
    "VNRequest",
    "VNObservation",
    "objc2-core-foundation",
] }
```

Extend `objc2-app-kit` features with `NSPasteboardItem`, `NSBitmapImageRep`, and `NSImageRep`.

In `src/storage.rs`:

- Define `ContentPayload` with `#[serde(tag = "kind", rename_all = "snake_case")]`.
- Define `HistoryItem` and `FileRef`.
- Implement `FileRef` using raw Unix path bytes and uppercase percent hex. Reject non-absolute/non-file URLs.
- Replace `ClipEntry` with `HistoryItem`; keep the `HISTORY_LIMIT` trim.
- Implement `ContentPayload::text`, `preview`, and `matches`.
- Add `image_cache_limit_mb` to `Settings` with default `500` and clamp `50..=10_240`.
- Replace `load_history` parsing with per-entry `serde_json::Value` conversion using the migration rules in the spec.
- Copy a wholly unreadable document to `history.corrupt.json` before returning empty.

Update `src/app.rs` and `src/menu.rs` only enough to compile against `HistoryItem`:

- Text operations create `HistoryItem::new_text`.
- Equality uses `ContentPayload::matches`.
- Menu titles use `preview_text`.

- [ ] **Step 4: Run the storage tests and the full suite**

Run: `cargo test`

Expected: all existing tests pass; the new migration/FileRef/settings tests pass.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock src/storage.rs src/app.rs src/menu.rs src/settings_ui.rs
git commit -m "feat: add typed clipboard history with migration"
```

---

### Task 2: Table Detection and Transformers

**Files:**
- Create: `src/transformers.rs`
- Modify: `src/main.rs`

**Interfaces:**
- Consumes: none.
- Produces:
  - `TableFormat::{Csv, Markdown, Json}`
  - `Table { headers: Vec<String>, rows: Vec<Vec<String>> }`
  - `TransformError::{NotATable, Malformed(&'static str), Serialization(String), Encoding(String)}`
  - `detect_table(&str) -> Option<Table>`
  - `to_csv`, `to_markdown`, `to_json`

- [ ] **Step 1: Write failing table tests**

Add tests in `src/transformers.rs`:

```rust
#[test]
fn detects_tsv_with_empty_cells() {
    let table = detect_table("name\tnote\nalice\t\nbob\tx").unwrap();
    assert_eq!(table.headers, ["name", "note"]);
    assert_eq!(table.rows, vec![vec!["alice", ""], vec!["bob", "x"]]);
}

#[test]
fn csv_parses_quotes_and_newlines() {
    let table = detect_table("a,b\n\"x,y\",\"line1\nline2\"\n\"q\"\"q\",z").unwrap();
    assert_eq!(table.rows[0], ["x,y", "line1\nline2"]);
    assert_eq!(table.rows[1], ["q\"q", "z"]);
}

#[test]
fn markdown_requires_separator_and_keeps_escaped_pipes() {
    let table = detect_table("| a | b |\n| --- | --- |\n| x\\|y | z |").unwrap();
    assert_eq!(table.headers, ["a", "b"]);
    assert_eq!(table.rows[0], ["x|y", "z"]);
}

#[test]
fn prose_with_commas_is_not_a_table() {
    assert!(detect_table("Hello, world.\nGoodbye, moon.\nSee you, soon.").is_none());
}

#[test]
fn csv_output_uses_crlf_and_rfc4180_quoting() {
    let table = detect_table("a,b\n\"x,y\",z").unwrap();
    assert_eq!(to_csv(&table).unwrap(), "a,b\r\n\"x,y\",z");
}

#[test]
fn markdown_flattens_multiline_cells() {
    let table = detect_table("a,b\n\"x\ny\",z").unwrap();
    let out = to_markdown(&table).unwrap();
    assert!(out.contains("x y"));
    assert!(!out.contains("x\ny"));
}

#[test]
fn json_normalizes_duplicate_and_empty_headers() {
    let table = detect_table(",a,a\n1,2,3").unwrap();
    let value: serde_json::Value = serde_json::from_str(&to_json(&table).unwrap()).unwrap();
    assert_eq!(value[0]["column_1"], "1");
    assert_eq!(value[0]["a"], "2");
    assert_eq!(value[0]["a_2"], "3");
}

#[test]
fn header_only_markdown_is_a_table() {
    let table = detect_table("| a | b |\n| --- | --- |").unwrap();
    assert!(table.rows.is_empty());
    assert_eq!(to_json(&table).unwrap().trim(), "[]");
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test transformers::tests::detects_tsv_with_empty_cells`

Expected: compile failure because the module and types do not exist.

- [ ] **Step 3: Implement `src/transformers.rs` and wire `mod transformers;`**

Implement:

- A quote-aware parser shared by TSV/CSV where delimiters differ.
- Tab detection based on consistent tab counts and at least two rows.
- Markdown detection requiring a valid `---`/`:---` separator.
- Conservative CSV detection with the sentence-punctuation guard from the spec.
- CSV output with CRLF and RFC 4180 quoting.
- Markdown output with `\|` escaping and newline flattening.
- JSON output using normalized headers and string values.
- Header-only table behavior from the tests.

- [ ] **Step 4: Run transformer tests and the full suite**

Run: `cargo test transformers`

Expected: all transformer tests pass.

Run: `cargo test`

Expected: all tests pass.

- [ ] **Step 5: Commit**

```bash
git add src/transformers.rs src/main.rs
git commit -m "feat: add table transformer algorithms"
```

---

### Task 3: File Path and Base64 Helpers

**Files:**
- Modify: `src/transformers.rs`

**Interfaces:**
- Consumes: none.
- Produces:
  - `FileAction::{RelativePath, Filename, Base64}`
  - `PathActionError::{NotUtf8, Missing, NotAFile}`
  - `EncodeError::{Open, Read, TooLarge, Allocation}`
  - `relative_path(&Path, Option<&Path>, &Path) -> Result<String, PathActionError>`
  - `filename(&Path) -> Result<String, PathActionError>`
  - `encode_file_base64(&Path) -> Result<String, EncodeError>`
  - `base64_warning_threshold() -> u64`

- [ ] **Step 1: Write failing file helper tests**

Add tests:

```rust
#[test]
fn relative_path_prefers_valid_pwd() {
    let root = std::env::temp_dir().join(format!("pastlify-path-{}", std::process::id()));
    let pwd = root.join("project");
    let path = pwd.join("src/main.rs");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    assert_eq!(
        relative_path(&path, Some(&pwd), Path::new("/home/alice")).unwrap(),
        "src/main.rs"
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn invalid_or_root_pwd_falls_back_to_home() {
    let root = std::env::temp_dir().join(format!("pastlify-home-{}", std::process::id()));
    let home = root.join("alice");
    let path = home.join("docs/a.txt");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    assert_eq!(relative_path(&path, None, &home).unwrap(), "docs/a.txt");
    assert_eq!(
        relative_path(&path, Some(Path::new("/")), &home).unwrap(),
        "docs/a.txt"
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn path_outside_base_is_absolute() {
    let path = Path::new("/opt/other/a.txt");
    assert_eq!(
        relative_path(path, Some(Path::new("/work")), Path::new("/home/alice")).unwrap(),
        "/opt/other/a.txt"
    );
}

#[test]
fn filename_rejects_non_utf8() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let raw = OsString::from_vec(b"/tmp/na\xFFme".to_vec());
    assert!(matches!(
        filename(Path::new(&raw)),
        Err(PathActionError::NotUtf8)
    ));
}

#[test]
fn base64_round_trips_small_file() {
    let path = std::env::temp_dir().join(format!("pastlify-b64-{}", std::process::id()));
    fs::write(&path, b"hello").unwrap();
    assert_eq!(encode_file_base64(&path).unwrap(), "aGVsbG8=");
    let _ = fs::remove_file(path);
}

#[test]
fn base64_missing_file_is_typed_error() {
    let path = std::env::temp_dir().join("pastlify-missing-file");
    assert!(matches!(encode_file_base64(&path), Err(EncodeError::Open(_))));
}

#[test]
fn warning_threshold_is_100_mib() {
    assert_eq!(base64_warning_threshold(), 104_857_600);
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test transformers::tests::filename_rejects_non_utf8`

Expected: compile failure because the helpers do not exist.

- [ ] **Step 3: Implement the helpers**

- Validate `$PWD` as absolute, existing, a directory, and not `/`.
- Use `strip_prefix` under the selected base; otherwise return absolute.
- Reject non-UTF-8 path/filename output with `NotUtf8`.
- Base64: stat first, `try_reserve` the exact input size, read the whole file, compute encoded length with checked arithmetic, allocate the output with `try_reserve`, and use `base64::engine::general_purpose::STANDARD.encode_slice`.
- Do not impose a size cap.
- Return `TooLarge` only for arithmetic overflow, not policy.

- [ ] **Step 4: Run tests and full suite**

Run: `cargo test transformers`

Expected: all transformer/file-helper tests pass.

- [ ] **Step 5: Commit**

```bash
git add src/transformers.rs
git commit -m "feat: add file path and base64 helpers"
```

---

### Task 4: Image Cache Manager

**Files:**
- Create: `src/cache_manager.rs`
- Modify: `src/main.rs`
- Modify: `Cargo.toml` if `uuid` was not already added in Task 1

**Interfaces:**
- Consumes: `uuid::Uuid`.
- Produces:
  - `ImageCache::default_root() -> PathBuf`
  - `ImageCache::new(root) -> Self`
  - `ImageCache::store_png(&self, png: &[u8], width: u32, height: u32) -> io::Result<StoredImage>`
  - `ImageCache::load(&self, path: &Path) -> io::Result<Vec<u8>>`
  - `ImageCache::touch(&self, path: &Path) -> io::Result<()>`
  - `ImageCache::cleanup(&self, limit_bytes: u64, protected: &HashSet<PathBuf>) -> io::Result<CleanupReport>`
  - `StoredImage { path, width, height }`
  - `CleanupReport { deleted_files, freed_bytes, remaining_bytes, protected_bytes }`

- [ ] **Step 1: Write failing cache tests**

Add tests:

```rust
#[test]
fn stores_png_by_content_hash_and_reuses_path() {
    let dir = temp_dir("store");
    let cache = ImageCache::new(&dir);
    let png = b"\x89PNG\r\n\x1a\nsame";
    let first = cache.store_png(png, 10, 20).unwrap();
    let second = cache.store_png(png, 10, 20).unwrap();
    assert_eq!(first.path, second.path);
    assert_eq!(cache.load(&first.path).unwrap(), png);
    assert!(first.path.ends_with(".png"));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn rejects_invalid_png_signature() {
    let dir = temp_dir("bad-png");
    let cache = ImageCache::new(&dir);
    assert!(cache.store_png(b"not png", 1, 1).is_err());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn cleanup_deletes_oldest_unprotected_file() {
    let dir = temp_dir("lru");
    let cache = ImageCache::new(&dir);
    let old = cache.store_png(b"\x89PNG\r\n\x1a\nold", 1, 1).unwrap();
    let new = cache.store_png(b"\x89PNG\r\n\x1a\nnew", 1, 1).unwrap();
    set_age(&old.path, Duration::from_secs(3600));
    let new_size = fs::metadata(&new.path).unwrap().len();
    let report = cache.cleanup(new_size, &HashSet::new()).unwrap();
    assert_eq!(report.deleted_files, 1);
    assert!(!old.path.exists());
    assert!(new.path.exists());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn cleanup_never_deletes_protected_files() {
    let dir = temp_dir("protected");
    let cache = ImageCache::new(&dir);
    let kept = cache.store_png(b"\x89PNG\r\n\x1a\nkeep", 1, 1).unwrap();
    let protected: HashSet<PathBuf> = [kept.path.clone()].into_iter().collect();
    let report = cache.cleanup(1, &protected).unwrap();
    assert_eq!(report.deleted_files, 0);
    assert!(kept.path.exists());
    let _ = fs::remove_dir_all(dir);
}
```

Add the small test helpers `temp_dir`, `set_age` in the test module.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test cache_manager::tests::stores_png_by_content_hash_and_reuses_path`

Expected: compile failure because the module does not exist.

- [ ] **Step 3: Implement `src/cache_manager.rs`**

- Validate the PNG signature before writing.
- Derive the filename with `Uuid::new_v5(&IMAGE_NAMESPACE, png)` where `const IMAGE_NAMESPACE: Uuid = Uuid::from_u128(0x9f3f1b3a4c5d4e6f8a9b0c1d2e3f4a5b);`.
- Reject `load`/`touch` paths outside the cache root.
- Write atomically; reuse an existing target.
- Serialize store/touch/cleanup with a private `Mutex<()>`.
- Cleanup scans `.png`, sums bytes, deletes oldest unprotected files, and stops when only protected files remain.
- Reap orphaned temp files older than 24 hours.
- Do not call cleanup from `store_png`.
- Set/touch mtime only on store/use, not on thumbnail reads.

- [ ] **Step 4: Run cache tests and full suite**

Run: `cargo test cache_manager`

Expected: all cache tests pass.

- [ ] **Step 5: Commit**

```bash
git add src/cache_manager.rs src/main.rs Cargo.toml Cargo.lock
git commit -m "feat: add image cache manager"
```

---

### Task 5: Clipboard Probe, Decode, and Write Gate

**Files:**
- Modify: `src/clipboard.rs`
- Modify: `src/main.rs` if a module import is needed

**Interfaces:**
- Consumes: `FileRef`, `PathBuf`, AppKit pasteboard APIs.
- Produces:
  - `PasteboardProbe { change_count: isize, types: Vec<String>, is_private: bool }`
  - `ClipboardContent::{Text(String), Image(PngImage), Files(Vec<FileRef>)}`
  - `PngImage { bytes: Vec<u8>, width: u32, height: u32 }`
  - `probe() -> Option<PasteboardProbe>`
  - `read_content(&PasteboardProbe) -> Option<ClipboardContent>`
  - `current_change_count() -> isize`
  - `begin_write() -> ClipboardWriter`
  - `ClipboardWriter::set_text`, `set_concealed_text`, `set_image_png`, `set_file_urls`
  - `ClipboardError::{Unavailable, WriteFailed, ReadImage(io::Error), InvalidFile}`
  - `content_intent(&[String]) -> ContentIntent`

- [ ] **Step 1: Write failing pure tests**

Add:

```rust
#[test]
fn files_win_over_images_and_text() {
    assert_eq!(
        content_intent(&[
            "public.utf8-plain-text".into(),
            "public.tiff".into(),
            "public.file-url".into(),
        ]),
        ContentIntent::Files
    );
}

#[test]
fn images_win_over_text() {
    assert_eq!(
        content_intent(&[
            "public.utf8-plain-text".into(),
            "public.tiff".into(),
        ]),
        ContentIntent::Image
    );
}

#[test]
fn concealed_types_are_private_even_with_files() {
    assert!(is_private_types(&[
        "public.file-url".into(),
        "org.nspasteboard.ConcealedType".into(),
    ]));
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test clipboard::tests::files_win_over_images_and_text`

Expected: compile failure because the probe/intent API does not exist.

- [ ] **Step 3: Implement the two-phase clipboard API**

- Preserve existing privacy matching exactly.
- Add `ContentIntent` and `content_intent`.
- `probe()` reads only change count and types.
- `read_content()` reads files first, then PNG/TIFF, then text.
- Keep only the first image item.
- Convert TIFF with `NSBitmapImageRep` and PNG encoding; no `NSImage` UI object off-main.
- File URLs become `FileRef::from_url`.
- `current_change_count()` is a cheap recheck.
- Add a static clipboard gate and `ClipboardWriter` RAII wrapper. Writers hold the gate through `clearContents`, mutation, and reading the final change count.
- `set_text` uses `setString_forType`.
- `set_concealed_text` also writes `org.nspasteboard.ConcealedType`.
- `set_image_png` writes `public.png` and best-effort `public.tiff`.
- `set_file_urls` writes `NSURL` objects through `writeObjects`.
- Keep the old `read_snapshot`/`read_current_text`/`set_clipboard` wrappers temporarily so the current app compiles; they will be removed or rewired in Task 6.

- [ ] **Step 4: Run clipboard tests and full suite**

Run: `cargo test clipboard`

Expected: old privacy tests plus the new intent tests pass.

Run: `cargo test`

Expected: all tests pass.

- [ ] **Step 5: Commit**

```bash
git add src/clipboard.rs src/main.rs
git commit -m "feat: add typed clipboard probe and write gate"
```

---

### Task 6: Typed App State, Poller, and Cache Integration

**Files:**
- Modify: `src/app.rs`
- Modify: `src/clipboard.rs` (remove obsolete wrappers)
- Modify: `src/menu.rs` only for compile compatibility

**Interfaces:**
- Consumes: Task 1 storage, Task 4 `ImageCache`, Task 5 clipboard API.
- Produces:
  - `App::with_cache(store, image_cache) -> App`
  - `App::record_payload(payload) -> Result<(), RecordError>`
  - `App::record_image(image: PngImage) -> Result<(), RecordError>`
  - `App::record_files(files: Vec<FileRef>)`
  - `App::pin_payload(payload)`
  - `App::pin_current() -> Result<(), ClipboardError>`
  - `App::paste_item(id: Uuid) -> Result<(), PasteError>`
  - `App::paste_payload(&ContentPayload) -> Result<(), PasteError>`
  - `App::copy_text(text) -> Result<(), ClipboardError>` (normal clipboard content)
  - `App::copy_concealed_text(text) -> Result<(), ClipboardError>` (Base64/OCR)
  - `App::cleanup_image_cache()`
  - `App::protected_image_paths() -> HashSet<PathBuf>`
  - `App::is_self_write(change_count)`, `App::note_self_write(change_count)`
  - `RecordError::{Cache(io::Error), Save(io::Error)}`
  - `PasteError::{ItemMissing, Clipboard(ClipboardError), Cache(io::Error)}`

- [ ] **Step 1: Write failing app tests**

Add tests:

```rust
#[test]
fn self_write_uses_change_count_not_text() {
    let (app, store) = test_app("self-count", Settings::default());
    app.note_self_write(7);
    assert!(app.is_self_write(7));
    assert!(!app.is_self_write(8));
    let _ = fs::remove_dir_all(store.root());
}

#[test]
fn records_and_deduplicates_images_by_cache_path() {
    let (app, store, cache_dir) = test_app_with_cache("images", Settings::default());
    let image = crate::clipboard::PngImage {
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
    app.record_image(crate::clipboard::PngImage {
        bytes: b"\x89PNG\r\n\x1a\nkeep".to_vec(),
        width: 1,
        height: 1,
    })
    .unwrap();
    let payload = app.history_snapshot().history[0].payload.clone();
    app.pin_payload(payload);
    let protected = app.protected_image_paths();
    assert_eq!(protected.len(), 1);
    app.cleanup_image_cache();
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
    let _ = fs::remove_dir_all(store.root());
}
```

Add `test_app_with_cache` returning `(App, Store, PathBuf)` and injecting `ImageCache::new`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test app::tests::self_write_uses_change_count_not_text`

Expected: compile failure because `with_cache`, `record_image`, etc. do not exist.

- [ ] **Step 3: Implement typed app state and poller**

- Add `cache: ImageCache` to `App`.
- `App::new` delegates to `with_cache(store, ImageCache::new(ImageCache::default_root()))`.
- Replace `SelfWrite { text }` with `SelfWrite { change_count, at_ms }`.
- `record_payload` enforces text trim, dedup, pinned suppression, top insertion, nine-row trim, then saves, then schedules cleanup.
- `record_image` stores the PNG first, then records `ImageCachePath`; run cleanup only after the item is committed.
- `record_files` records `FileUrls`.
- `pin_payload` removes a matching normal item, inserts once into `pinned`, saves, and schedules cleanup.
- Every history mutation that can orphan an image schedules cleanup after the atomic save.
- `pin_current` uses the probe/content API, bypasses self-write suppression, and applies privacy filtering.
- `paste_payload` uses `clipboard::begin_write`, writes typed content, notes the returned change count, sleeps 12 ms, and synthesizes paste.
- `copy_text` writes normal clipboard text and notes the count.
- `copy_concealed_text` writes concealed text for Base64/OCR and notes the count.
- Rewire the clipboard poller to probe → suppress/watermark → decode → recheck change count → record.
- Add an `AtomicBool` cache-cleanup-due flag; set it when `image_cache_limit_mb` changes and consume it on the poller thread.
- Update `clear_history`, `unpin_all`, and startup to schedule cache cleanup without holding `App::data` across disk I/O.
- Remove the obsolete text-only clipboard wrappers.

- [ ] **Step 4: Run app tests and full suite**

Run: `cargo test app`

Expected: all app tests pass.

Run: `cargo test`

Expected: all tests pass, including existing text behavior.

- [ ] **Step 5: Commit**

```bash
git add src/app.rs src/clipboard.rs src/menu.rs
git commit -m "feat: record typed clipboard payloads with cache cleanup"
```

---

### Task 7: Vision OCR

**Files:**
- Create: `src/ocr.rs`
- Modify: `src/main.rs`

**Interfaces:**
- Consumes: `objc2-vision`, `objc2-foundation`, `objc2-core-foundation`, `Language`.
- Produces:
  - `OcrLine { x: f64, y: f64, text: String }`
  - `OcrError::{Read, Vision, Empty}`
  - `assemble_lines(&[OcrLine]) -> String`
  - `extract_text(path: &Path, language: Language) -> Result<String, OcrError>`

- [ ] **Step 1: Write failing OCR assembly tests**

Add:

```rust
#[test]
fn sorts_top_to_bottom_then_left_to_right() {
    let lines = vec![
        OcrLine { x: 0.5, y: 0.4, text: "lower".into() },
        OcrLine { x: 0.8, y: 0.9, text: "top-right".into() },
        OcrLine { x: 0.1, y: 0.9, text: "top-left".into() },
    ];
    assert_eq!(assemble_lines(&lines), "top-left\ntop-right\nlower");
}

#[test]
fn empty_lines_are_not_emitted() {
    let lines = vec![
        OcrLine { x: 0.0, y: 1.0, text: "  a  ".into() },
        OcrLine { x: 0.0, y: 0.5, text: "   ".into() },
    ];
    assert_eq!(assemble_lines(&lines), "a");
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test ocr::tests::sorts_top_to_bottom_then_left_to_right`

Expected: compile failure because `src/ocr.rs` does not exist.

- [ ] **Step 3: Implement `src/ocr.rs`**

- Read the PNG into `NSData`.
- Build `VNImageRequestHandler::initWithData_options` with an empty options dictionary.
- Build `VNRecognizeTextRequest`, set accurate level and language correction.
- Set `automaticallyDetectsLanguage(true)`; seed `en-US` and, for RU settings, `ru-RU`, with auto-detect retry.
- Run `performRequests_error`.
- Extract `topCandidates(1)` strings and normalized bounding boxes.
- Use the pure `assemble_lines` helper for ordering.
- Use an `NSAutoreleasePool` on the worker thread.
- `extract_text` is synchronous; menu wiring handles the background dispatch and alerts.

- [ ] **Step 4: Run OCR tests and full suite**

Run: `cargo test ocr`

Expected: assembly tests pass; Vision functions compile.

- [ ] **Step 5: Commit**

```bash
git add src/ocr.rs src/main.rs
git commit -m "feat: add Vision OCR extraction"
```

---

### Task 8: Rich Menu Rows, Submenus, and Actions

**Files:**
- Modify: `src/menu.rs`
- Modify: `src/app.rs` only if a menu-facing helper is missing
- Modify: `src/storage.rs` only for localization keys if needed

**Interfaces:**
- Consumes: Tasks 1–7.
- Produces:
  - `MenuAction::{Paste(Uuid), Transform{id, format}, Ocr{id}, FileAction{id, action}}`
  - `MenuActionKey` equivalent encoded form with `encode() -> String` and `decode(&str) -> Option<Self>`
  - `ActionKind::{Table, Image, File}`
  - pure `action_kind_for_item(&HistoryItem) -> Option<ActionKind>`
  - rich direct rows and sibling action rows
  - localized menu keys for all new labels and alerts

- [ ] **Step 1: Write failing menu tests**

Add:

```rust
#[test]
fn action_key_round_trips_for_transform_and_file_actions() {
    let id = Uuid::new_v4();
    let key = MenuActionKey::Transform { id, format: TableFormat::Csv };
    assert_eq!(MenuActionKey::decode(&key.encode()), Some(key));

    let key = MenuActionKey::FileAction {
        id,
        action: FileAction::Base64,
    };
    assert_eq!(MenuActionKey::decode(&key.encode()), Some(key));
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
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test menu::tests::action_key_round_trips_for_transform_and_file_actions`

Expected: compile failure because the typed menu actions do not exist.

- [ ] **Step 3: Implement typed menu construction and actions**

- Replace `PENDING: Mutex<Option<String>>` with `Mutex<Option<MenuAction>>`.
- Encode the single `representedObject` as `uuid|action|format`; decode in `selectEntry:`.
- Rebuild direct rows from `preview_text`:
  - text: existing title,
  - image: `🖼 ` prefix and lazy thumbnail/fallback,
  - files: `📄 ` prefix, filename, `+N`, file icon/fallback.
- Add adjacent action rows with `setIndentationLevel(1)` and native submenus; no key equivalents.
- Table submenu only when `detect_table(text)` succeeds.
- Image submenu: Paste Original, Extract Text (OCR).
- File submenu: Paste File Reference, Copy Relative Path, Copy Filename, Copy Base64 only for one file.
- After menu tracking:
  - paste actions call `App::paste_item`,
  - transforms detect/convert then paste `ContentPayload::Text { text: converted }`,
  - OCR runs `extract_text(path, language)` off-main, records text, copies concealed, and alerts on failure/empty,
  - path actions copy text and alert on path errors,
  - Base64 warns above 100 MiB, encodes off-main, copies concealed, alerts on error.
- Status “Pin current clipboard” calls `pin_current`.
- Add these exact EN/RU strings to `MenuTextKey`/`menu_title` (format rows with `%@` use a localized formatter helper):

| Key | EN | RU |
|---|---|---|
| TableActions | `Table actions` | `Действия с таблицей` |
| ConvertCsv | `Convert to CSV` | `Преобразовать в CSV` |
| ConvertMarkdown | `Convert to Markdown` | `Преобразовать в Markdown` |
| ConvertJson | `Convert to JSON` | `Преобразовать в JSON` |
| ImageActions | `Image actions` | `Действия с изображением` |
| PasteOriginal | `Paste Original` | `Вставить оригинал` |
| ExtractText | `Extract Text (OCR)` | `Извлечь текст (OCR)` |
| FileActions | `File actions` | `Действия с файлом` |
| PasteFileReference | `Paste File Reference` | `Вставить ссылку на файл` |
| CopyRelativePath | `Copy Relative Path` | `Копировать относительный путь` |
| CopyFilename | `Copy Filename` | `Копировать имя файла` |
| CopyBase64 | `Copy Base64` | `Копировать Base64` |
| ImageUnavailable | `Image unavailable` | `Изображение недоступно` |
| ItemUnavailable | `Item no longer available` | `Элемент больше недоступен` |
| NoTextFound | `No text found` | `Текст не найден` |
| OcrFailed | `Could not extract text` | `Не удалось извлечь текст` |
| EncodeFailed | `Failed to encode: %@` | `Не удалось закодировать: %@` |
| FileMissing | `File no longer exists` | `Файл больше не существует` |
| ImagePasteFailed | `Could not paste image` | `Не удалось вставить изображение` |
| PathNotUtf8 | `Path is not valid UTF-8` | `Путь не является корректным UTF-8` |
| LargeFileTitle | `Large file` | `Большой файл` |
| Base64Warning | `This file is %@. Base64 encoding may use a lot of memory. Continue?` | `Размер файла: %@. Кодирование Base64 может потребовать много памяти. Продолжить?` |

- Keep the target alive for nested submenu tracking.

- [ ] **Step 4: Run menu tests and full suite**

Run: `cargo test menu`

Expected: all menu tests pass.

Run: `cargo test`

Expected: all tests pass.

- [ ] **Step 5: Commit**

```bash
git add src/menu.rs src/app.rs src/storage.rs
git commit -m "feat: add rich clipboard menu actions"
```

---

### Task 9: Settings UI and Cache Limit

**Files:**
- Modify: `src/settings_ui.rs`

**Interfaces:**
- Consumes: `Settings.image_cache_limit_mb`.
- Produces: editable cache limit UI and adjusted window height.

- [ ] **Step 1: Write the failing UI test**

Update the existing height test:

```rust
#[test]
fn settings_window_uses_compact_height() {
    assert_eq!(WINDOW_HEIGHT, 447.0);
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test settings_ui::tests::settings_window_uses_compact_height`

Expected: FAIL because `WINDOW_HEIGHT` is still `385.0`.

- [ ] **Step 3: Implement the cache-limit row**

- Set `WINDOW_HEIGHT = 447.0`.
- Add an `Image cache` row in the HISTORY card:
  - slider `50..=10_240`, step `50`,
  - badge width at least `96` for `10240 MB`,
  - localized `Image cache` / `Кэш изображений` label.
- Keep the existing Save & Close flow.

- [ ] **Step 4: Run settings tests and full suite**

Run: `cargo test settings_ui`

Expected: all settings tests pass.

Run: `cargo test`

Expected: all tests pass.

- [ ] **Step 5: Commit**

```bash
git add src/settings_ui.rs
git commit -m "feat: add image cache limit setting"
```

---

### Task 10: Documentation and Final Verification

**Files:**
- Modify: `README.md`
- Modify: `HANDOFF.md`

**Interfaces:**
- Consumes: implemented behavior.
- Produces: user-facing docs and a recorded verification pass.

- [ ] **Step 1: Update README**

Document:

- text/image/file clipboard support,
- image cache location and 500 MB default,
- Base64 warning above 100 MiB and sensitivity behavior,
- OCR behavior,
- file URL vs path-copy behavior,
- privacy filtering and cache purge caveat.

- [ ] **Step 2: Update HANDOFF**

Record the new test count, release build status, cache behavior, OCR manual checks, and remaining accepted risks.

- [ ] **Step 3: Run formatting and full verification**

```bash
cargo fmt --check
cargo test
cargo build --release
bash -n build_app.sh
python3 -m py_compile scripts/make_assets.py
plutil -lint build/Pastlify.app/Contents/Info.plist
```

Expected: all pass with no warnings. If `build/Pastlify.app` is not present, run the project’s existing build script first and record the command used.

- [ ] **Step 4: Run manual macOS checks**

- Copy PNG and TIFF images; confirm history rows and thumbnails.
- Copy one and multiple files from Finder; confirm file rows and paste references.
- Paste an image into Preview/Notes.
- Convert a tab table to CSV, Markdown, and JSON.
- OCR an EN screenshot and an RU screenshot.
- Trigger a >100 MB Base64 warning; test Cancel and Continue.
- Evict an image from history; confirm cache cleanup deletes it.
- Pin an image; confirm cleanup never deletes it.
- Confirm concealed password copies never appear.

- [ ] **Step 5: Commit**

```bash
git add README.md HANDOFF.md
git commit -m "docs: document rich clipboard support"
```

---

## Self-Review

- Spec coverage: typed model and migration (Task 1), table transformers (Task 2), file/Base64 helpers (Task 3), cache manager (Task 4), clipboard capture/write (Task 5), app/poller/cache (Task 6), OCR (Task 7), menu (Task 8), settings (Task 9), docs/verification (Task 10).
- Type consistency: `ContentPayload`, `FileRef`, `PngImage`, `ImageCache`, `ClipboardWriter`, `MenuAction`, and `TableFormat` are defined before use.
- Review Focus coverage: self-write (Task 6), malformed tables (Task 2), non-UTF-8 paths (Tasks 1 and 3), cache protection (Tasks 4 and 6), privacy with rich media (Task 5), Base64 failures (Task 3).
- Deliberate omissions: no modifier-key transform chords, no OCR mocking, no multi-GB test fixtures, no success modal for Base64.
