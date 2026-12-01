# Pastlify Rich Media + Transformers — Design

- Status: Proposed, awaiting user approval
- Date: 2026-12-01
- Project: Pastlify v0.1.0-beta
- Scope: clipboard images/files, typed history, table conversion, file path/Base64 actions, OCR, image cache

## 1. Goals

Extend Pastlify from a text-only clipboard manager into a typed clipboard manager while preserving its native, no-Electron architecture and low idle footprint.

Required outcomes:

1. Capture `public.tiff`, `public.png`, `public.file-url`, and all existing plain-text clipboard content.
2. Persist only cache paths for images. Never store image bytes in `history.json`.
3. Load image thumbnails lazily in the menu, and full image data only for paste, OCR, or other image actions.
4. Add table conversion (CSV, GitHub Markdown, JSON), file path utilities, file Base64, and image OCR.
5. Keep atomic history writes, privacy filtering, nine unwrapped history rows, pinned rows, and digit shortcuts `1`–`9`.
6. Keep the target of <20 MB typical daemon RSS. Short-lived decode/encode spikes are acceptable.
7. Migrate existing text-only history without user action.

## 2. Non-goals

- No Electron, web view, or separate helper daemon.
- No cloud sync, rich preview window, or image editing.
- No arbitrary cap on Base64 input size. The user accepted possible OS/process termination under extreme memory pressure.
- No new persistence database. JSON plus the image cache remains the storage model.
- No keyboard chords for transform actions in this iteration. Actions are reached through native submenus; direct rows keep their digit shortcuts.

## 3. Key design decisions

| Decision | Choice | Reason |
|---|---|---|
| History model | Typed `ContentPayload` + backward-compatible migration | Correct model for mixed media; old JSON stays readable |
| Pinned storage | Keep `history` and `pinned` vectors; pin state is container membership | Preserves existing ordering, numbering, and migration with no duplicated state |
| Record identifier | `Uuid` v4 for history items; cache path is UUID v5 of PNG bytes | Stable IDs and content-addressed image deduplication |
| Timestamp | Keep `created_ms: u64` | Existing format and tests; avoids adding `chrono` |
| File references | Store percent-encoded absolute `file://` URLs, expose `PathBuf` at use time | JSON strings stay lossless for macOS non-UTF-8 filenames |
| Menu actions | Direct paste row plus a sibling action row with a submenu | AppKit routes activation to a submenu parent, so it cannot also be a direct paste target |
| Image cache | `~/Library/Caches/Pastlify/images/<uuid>.png` | Matches the requested location and keeps `history.json` small |
| Image LRU | mtime-based LRU, referenced images always protected | Prevents pinned/history images from breaking |
| Clipboard writes | Serialized write gate + two-phase poller probe/decode | Prevents the poller from recording Pastlify's own writes |
| Base64 | Absolute attempt, warning above 100 MB, background encode | Matches the user's explicit policy |
| Base64 output | Clipboard-only, marked concealed, never logged, no success modal | Treats file contents as sensitive without an unrequested completion alert |
| OCR result | New history text entry + copied to clipboard, no synthetic paste | Matches the agreed behavior; avoids unexpectedly replacing editor content |
| Relative path base | Valid `$PWD`, else `$HOME`; absolute fallback when outside both | Daemon cannot discover the active terminal's CWD |
| CSV detection | Conservative: tab/Markdown trusted, CSV requires stable multi-row shape | Avoids turning ordinary prose with commas into a table |
| Cache setting | `image_cache_limit_mb`, default 500, editable in Settings | Requested configurable cleanup threshold |

## 4. Data model and migration

### 4.1 Types

Add `src/storage.rs` model:

```rust
pub enum ContentPayload {
    Text { text: String },
    ImageCachePath { path: PathBuf },
    FileUrls { files: Vec<FileRef> },
}

pub struct HistoryItem {
    pub id: Uuid,
    pub created_ms: u64,
    pub payload: ContentPayload,
    pub preview_text: String,
}

pub struct History {
    pub history: Vec<HistoryItem>, // normal rows, max 9
    pub pinned: Vec<HistoryItem>,  // unnumbered pinned rows
}

/// A lossless reference to an absolute macOS path.
///
/// Serialized as an absolute `file://` URL so arbitrary non-UTF-8 filenames
/// survive JSON round-trips through percent encoding.
pub struct FileRef {
    /// Canonical percent-encoded absolute file URL.
    pub url: String,
}

impl FileRef {
    pub fn from_path(path: &Path) -> Result<Self, FileRefError>;
    pub fn path(&self) -> Result<PathBuf, FileRefError>;
    pub fn display_name(&self) -> String; // lossy, preview only
}
```

`FileRef` construction and decoding operate on raw `OsStr` bytes (`std::os::unix::ffi::{OsStrExt, OsStringExt}`), not an `NSString`, so genuinely non-UTF-8 macOS filenames survive a JSON round-trip. Percent hex is normalized to uppercase and unreserved characters are decoded consistently so dedup does not depend on URL spelling.

Serialization uses an internally tagged payload:

```json
{
  "id": "b7e5...",
  "created_ms": 1764540000000,
  "preview_text": "hello",
  "payload": { "kind": "text", "text": "hello" }
}
```

Image payload:

```json
{
  "kind": "image_cache_path",
  "path": "/Users/alice/Library/Caches/Pastlify/images/0d4f....png"
}
```

File payload:

```json
{
  "kind": "file_urls",
  "files": [
    { "url": "file:///Users/alice/Documents/report.pdf" },
    { "url": "file:///Users/alice/Pictures/%D1%84%D0%BE%D1%82%D0%BE.png" }
  ]
}
```

Notes:

- `is_pinned` is not stored on `HistoryItem`. It is represented by membership in `History::pinned`; a duplicated boolean would create two sources of truth.
- `preview_text` is a display-only, single-line, truncated preview. It is regenerated when empty or during migration.
- The full text remains only in `ContentPayload::Text`. File references are stored losslessly as absolute file URLs and converted to paths only for path/Base64 actions. Image bytes remain only on disk.
- `created_ms` keeps the current timestamp shape.
- Non-UTF-8 paths are accepted because the persisted value is a percent-encoded URL. Capture rejects relative/non-file URLs without dropping the rest of the clipboard event.

### 4.2 Migration from text-only history

Old entries have this shape:

```json
{ "text": "hello", "created_ms": 1764540000000 }
```

Migration must be lenient per entry. Do not use a strict `untagged` `HistoryItem` derive: one malformed `id` or one unknown payload kind must not make the whole file unreadable.

Load procedure:

1. Parse the file as a raw container with `serde_json::Value` entries in `history` and `pinned`.
2. Convert each value independently:
   - New text/image/file shape.
   - Old `{text, created_ms}` shape.
   - Otherwise skip that entry and log a count.
3. Repair individual fields:
   - Missing `created_ms` becomes `0`, matching the old default.
   - Missing/invalid `id` becomes `Uuid::new_v4()`.
   - Missing/empty `preview_text` is generated from the payload.
   - Invalid file URL entries are skipped individually.
4. Preserve the `history`/`pinned` split and migrate both arrays.
5. Remove any normal-history entry whose payload matches a pinned payload. New invariant: pins never appear in normal history.
6. On load, trim normal history to `HISTORY_LIMIT = 9`; pinned entries are untouched.
7. Old fields are dropped the next time history is saved atomically.
8. If the whole JSON document is unreadable, log, copy it to `history.corrupt.json` (matching the settings behavior), and start empty.
9. A missing cached image under the cache root does not drop the entry. The menu shows a fallback image icon and actions fail gracefully.
10. An image path outside the cache root or a relative path is rejected as invalid and that entry is skipped; arbitrary paths must never become readable image sources through history.

Migration is tested with fixtures containing text-only history, pinned items, missing/invalid timestamps and IDs, unknown payload kinds mixed with valid ones, duplicate pin/history entries, and oversized history.

## 5. Clipboard capture

### 5.1 Snapshot model and two-phase read

Replace text-only `Snapshot` with a probe plus a decode step:

```rust
pub struct PasteboardProbe {
    pub change_count: isize,
    pub types: Vec<String>,
    pub is_private: bool,
}

pub enum ClipboardContent {
    Text(String),
    Image(PngImage),          // bytes exist only during capture/cache write
    Files(Vec<FileRef>),      // lossless absolute file URLs
}

pub struct PngImage {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

pub fn probe() -> Option<PasteboardProbe>;
pub fn read_content(probe: &PasteboardProbe) -> Option<ClipboardContent>;
pub fn current_change_count() -> isize;
```

Required poller sequence:

1. `probe()` reads only change count, types, and privacy state.
2. If private, already seen, or self-written, advance `last_change` and do not decode.
3. `read_content()` decodes text/image/file content.
4. Recheck `current_change_count()`. If it changed during decode, discard the snapshot and retry on the next tick.
5. Commit through `App`.

This keeps suppressed counts from being decoded every 100 ms and prevents a stale decode from being recorded.

`PngImage` is temporary and is never retained by history or `AppData`.

### 5.2 Privacy filtering

Privacy filtering runs before any content is decoded:

- Existing concealed/transient/auto-generated and password-manager types remain blocked.
- Case-insensitive matching and substring heuristics remain unchanged.
- Clipboard contents and file contents are never logged.

### 5.3 Type precedence

When a pasteboard contains multiple representations, choose one logical content type:

1. `public.file-url` — any file items produce one `Files` entry containing all captured file URLs, in pasteboard order, up to the 1,000-reference cap.
2. `public.png` or `public.tiff` — one image entry. PNG is preferred; TIFF is converted to PNG.
3. Plain text — current behavior.

Rationale: Finder file copies often also expose a text path; they should become file entries. Image copies can expose text fallbacks; the image is the user's intent. Only the first image item is captured; extra images are ignored rather than expanding the history model to an image collection.

If image decoding fails, fall back to text when available; otherwise ignore the change without persisting partial data.

### 5.4 File URL handling

- Read file URLs per pasteboard item.
- Keep only absolute `file://` URLs. Preserve percent encoding in `FileRef::url`.
- Convert to a path with `NSURL::path` only for preview/path/Base64 actions.
- Preserve multiple files and directories. Cap a single clipboard event at 1,000 file references; capture the first 1,000 and log the truncation to avoid unbounded JSON growth.
- Do not canonicalize away symlinks at capture time; paste/actions act on the referenced path.
- If a path later disappears, actions fail gracefully with an alert.

### 5.5 Image ingestion

1. Read `public.png` data when present; otherwise read `public.tiff`.
2. If TIFF, decode with `NSBitmapImageRep` (not `NSImage` drawing) and encode PNG using `NSBitmapImageFileTypePNG`.
3. Read pixel dimensions from the decoded representation, not the logical point size.
4. Compute `Uuid::new_v5(&IMAGE_NAMESPACE, png_bytes)`, where `IMAGE_NAMESPACE` is a fixed project UUID constant (not `Uuid::NAMESPACE_URL`, so future namespace use stays independent).
5. Cache as `<uuid>.png`. Identical PNG bytes reuse the same path.
6. History stores only the path and a language-neutral preview such as `1440 × 900`; the menu supplies the localized fallback label when an image is missing.
7. If the cache write fails, skip the image and log a filesystem error. Never put raw bytes into JSON as a fallback.
8. Very large pasted TIFFs can demand substantial memory before PNG conversion. No artificial image size cap is added, per the requirement to let macOS manage memory pressure. The image-decode OOM risk is documented alongside the Base64 tradeoff.

### 5.6 Deduplication

- Text: existing exact-match dedup after whitespace validation and 200,000-character truncation.
- Files: dedup by ordered `FileRef::url` list. Copying the same file(s) moves the existing entry to the top.
- Images: dedup by content-addressed cache path. TIFF-to-PNG re-encoding may produce different bytes for visually identical images across OS encoder versions; dedup is therefore by generated PNG bytes, not by visual similarity.
- A payload matching any pinned item is not added to normal history.
- Pinning a payload removes it from normal history and inserts it into pinned storage once.

### 5.7 Self-write suppression and clipboard write gate

Replace text-keyed suppression with change-count-keyed suppression:

```rust
struct SelfWrite {
    change_count: isize,
    at_ms: u64,
}
```

To remove the race where the 100 ms poller sees `clearContents`/write before the self-write count is recorded:

- Add a process-wide `clipboard_gate: Mutex<()>` shared by all clipboard writers and the poller.
- Every write helper locks the gate before `clearContents`, performs all pasteboard mutations, reads the final `pasteboard.changeCount()`, records it in `SelfWrite`, then unlocks.
- The poller locks the gate for the probe, releases it for decoding, then locks again and verifies `current_change_count() == probe.change_count` before committing.
- The poller skips that exact change count. This works for text, images, files, transformed text, OCR text, and concealed Base64 output.
- A later user copy of the same content has a different change count and is recorded normally.
- The existing 3-second TTL remains as cleanup for a missed acknowledgement.
- The poller checks the change-count suppression before decoding image/file content.

The gate is not held during image decode, Base64 encoding, OCR, disk cleanup, or AppKit menu work. It is held during the final pasteboard write; a huge Base64 write can therefore block the poller for that copy, which is an accepted one-shot cost.

## 6. Persistence and cache lifecycle

### 6.1 `history.json`

- Keep atomic write: temp file, fsync, rename.
- Keep nine-entry trim for normal history.
- Keep pinned entries independent and unnumbered.
- History is still written only by the daemon.
- The settings process remains separate.

### 6.2 Image cache manager

Add `src/cache_manager.rs`:

```rust
pub struct ImageCache {
    root: PathBuf,
    mutation_lock: Mutex<()>, // store/cleanup/touch serialization
}

pub struct StoredImage {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
}

pub struct CleanupReport {
    pub deleted_files: usize,
    pub freed_bytes: u64,
    pub remaining_bytes: u64,
    pub protected_bytes: u64,
}

impl ImageCache {
    pub fn default_root() -> PathBuf;
    pub fn new(root: impl Into<PathBuf>) -> Self;
    pub fn store_png(&self, png: &[u8], width: u32, height: u32) -> io::Result<StoredImage>;
    pub fn load(&self, path: &Path) -> io::Result<Vec<u8>>;
    pub fn touch(&self, path: &Path) -> io::Result<()>;
    pub fn cleanup(&self, limit_bytes: u64, protected: &HashSet<PathBuf>) -> io::Result<CleanupReport>;
}
```

The cache root is injected into `App` (`App::with_cache(store, image_cache)`), with `App::new(store)` delegating to the default root. Tests always inject a temp cache root so they never touch the real `~/Library/Caches/Pastlify/images`.

Default root: `~/Library/Caches/Pastlify/images`.

Storage behavior:

- Content-addressed filename: `<uuid-v5>.png`.
- Atomic write per image: temp file + fsync + rename.
- If the target already exists, reuse it and do not rewrite.
- Validate PNG signature before accepting bytes.
- Set/touch mtime on store, image paste, or OCR—not on thumbnail display, to avoid disk churn.
- Store/cleanup/touch are serialized by `mutation_lock`.
- `store_png` never calls cleanup internally and never holds `mutation_lock` while touching `App::data` or writing history. This avoids deadlock and prevents a just-stored image from being reaped before its history entry exists.
- Reap crash-orphaned `.<uuid>.png.tmp.*` files older than 24 hours during cleanup.

Cleanup behavior:

1. Scan only regular `.png` files in the cache root.
2. Sum file sizes.
3. While total > limit, delete the oldest unprotected files by mtime.
4. Never delete a path referenced by `History::history` or `History::pinned`.
5. Normalize protected and scanned paths against the absolute cache root before comparison. Relative cache paths are rejected at load, so they cannot bypass protection.
6. If protected images alone exceed the limit, stop and leave them intact.
7. Run cleanup:
   - at daemon startup,
   - after an image has been stored *and* committed to history or pinned storage,
   - after history trim removes entries,
   - after clear/unpin operations,
   - after the cache limit setting decreases.
8. App orchestration order for a new image: `store_png` → insert `HistoryItem` → save atomically → build protected set → `cleanup`. Cleanup also receives the new path as protected as a defensive measure.
9. `maybe_reload_settings` must not scan/delete the cache on the main thread. A limit decrease only marks cleanup due; the poller or a background thread performs it.
10. Cleanup failures log and never fail history saves.

The setting is `image_cache_limit_mb`, default `500`. Sanitize to `50..=10240` MB. The Settings UI gets an `Image cache` slider with a `MB` badge; the badge is widened for `10240 MB`, the settings window grows as needed, and its compact-height test is updated.

## 7. Menu design

### 7.1 Direct rows

Existing menu order is preserved:

- pinned rows first (no digits),
- separator,
- newest nine normal rows with digits `1`–`9`.

Titles and icons:

| Payload | Row title | Icon |
|---|---|---|
| Text | existing 36-character text preview | none |
| Image | `🖼 ` + `preview_text` | lazy thumbnail; fallback system `photo` icon |
| Files | `📄 ` + filename (+ `+N` for multiples) | file icon via `NSWorkspace::iconForFile` using the decoded path; fallback `doc` icon |

A missing image file uses the fallback icon and a localized “Image unavailable” preview without attempting to load it.

Direct rows keep `selectEntry:` and paste the original payload.

### 7.2 Action rows

To avoid making a submenu parent non-pastable, each eligible entry gets an adjacent sibling action row:

```text
Hello table text                  1
  ↳ Table actions                 ▸
Another entry                     2
🖼 Screenshot                     3
  ↳ Image actions                 ▸
📄 report.pdf                     4
  ↳ File actions                  ▸
```

- The action row has no key equivalent and does not consume a digit.
- It is indented with `NSMenuItem.indentationLevel = 1`.
- Its submenu is native `NSMenu`.
- Only applicable actions are built:
  - Text: only when table detection succeeds.
  - Image: always.
  - Files: always.
- Menu titles are localized through the existing `MenuTextKey` matrix.

Submenus:

**Table actions**
- Convert to CSV
- Convert to Markdown table
- Convert to JSON array

All three set the transformed text on the pasteboard and synthesize Cmd+V at the original caret, matching direct paste behavior. Conversion happens after menu tracking ends. Transformed output is not added to history; the self-write gate prevents it from being captured.

**Image actions**
- Paste Original
- Extract Text (OCR)

Paste Original is an explicit alias for the direct row: it loads full-resolution PNG only after selection and synthesizes Cmd+V. It is retained because the requested menu includes “Paste Original”, but it adds no separate behavior.

**File actions**
- Paste File Reference
- Copy Relative Path
- Copy Filename
- Copy Base64 (only when exactly one file is selected)

Paste File Reference is an explicit alias for the direct row: it writes file URL objects and synthesizes Cmd+V with Finder file semantics. In text-only fields this may do nothing; the path actions are the text-field alternative.

Path actions copy to the clipboard without synthesizing a paste. Multiple files produce newline-separated relative paths or filenames.

### 7.3 Pending actions

Replace `Option<String>` with a typed pending action:

```rust
enum MenuAction {
    Paste { item_id: Uuid },
    Transform { item_id: Uuid, format: TableFormat },
    Ocr { item_id: Uuid },
    FileAction { item_id: Uuid, action: FileAction },
}
```

- Each menu item's single `representedObject` carries one compact encoded key containing both the item `Uuid` and the action/format (for example `uuid|transform|csv`). `selectEntry:` now decodes that key instead of treating the represented object as paste text.
- `PENDING` stores the chosen `MenuAction`.
- Actions resolve the item by `Uuid` after menu tracking ends.
- If the item disappeared because the clipboard changed while the menu was open, the action is a no-op or a localized “Item no longer available” alert.
- Submenu items use the same live `MenuTarget` as the parent menu. No submenu gets a different target. The caret target remains alive until `popUpMenuPositioningItem` returns; the status-menu target remains the existing leaked singleton.
- Nested submenu tracking is complete before `PENDING` is consumed.

### 7.4 Status-bar “Pin current clipboard”

- Use the same two-phase probe/content read as the poller while holding `clipboard_gate` for the probe.
- Privacy filtering applies. Self-write suppression does **not** apply, because an explicit “pin current” after a Pastlify paste must work.
- Pin text, image, or file references.
- Image pin stores the PNG in the cache first.
- Pinning removes a matching item from normal history so pins and digits stay unambiguous.
- Pinned file references dedup by ordered `FileRef::url` list.

## 8. Transformers (`src/transformers.rs`)

Pure Rust, no heavy parsing dependencies. `base64` is the only small added runtime helper.

### 8.1 Table model

```rust
pub enum TableFormat {
    Csv,
    Markdown,
    Json,
}

pub struct Table {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

pub enum TransformError {
    NotATable,
    Malformed(&'static str),
    Serialization(String),
    Encoding(String),
}

pub fn detect_table(text: &str) -> Option<Table>;
pub fn to_csv(table: &Table) -> Result<String, TransformError>;
pub fn to_markdown(table: &Table) -> Result<String, TransformError>;
pub fn to_json(table: &Table) -> Result<String, TransformError>;
```

The first row is always the header. Detection rejects ragged input, so accepted tables always match the header width. Output helpers may defensively pad shorter rows with empty strings.

A header plus a Markdown separator and zero body rows is still a table: CSV emits the header line, Markdown emits the header and separator, and JSON emits `[]`.

### 8.2 Detection

Normalize `\r\n` and `\r` to `\n`; ignore blank trailing lines.

Tab-separated:

- At least two non-empty rows.
- At least two columns.
- Every row has the same number of fields.
- Delimiter is a literal tab.
- Quoted fields are supported; an unmatched quote rejects the table.

Markdown:

- At least two rows.
- A valid separator row such as `| --- | :---: | ---: |` must follow the header.
- Optional leading/trailing pipes are stripped.
- Escaped `\|` stays inside a cell.
- Header/body row widths must match.

CSV:

- At least three non-empty rows and at least two columns.
- Parse with an RFC 4180-aware state machine, including quoted commas and escaped `""`.
- Every record must have the same field count.
- Unbalanced quotes or stray quotes inside unquoted fields reject detection.
- Reject one-column content.
- Conservatively reject prose: if two or more rows have a field ending in sentence punctuation (`.`, `!`, `?`, `…`) after trimming, return `None`. This prevents a three-line paragraph containing commas from becoming a table while still accepting normal CSV values.
- Empty trailing fields are significant and preserved.

Detection returns `None` on any malformed or ambiguous input. A text entry without a detected table never gets a submenu.

### 8.3 Output

**CSV**
- RFC 4180 line endings: CRLF.
- Quote any field containing comma, quote, CR, LF, or leading/trailing whitespace.
- Escape embedded quotes as `""`.
- Preserve embedded newlines inside quoted fields.
- Empty fields stay empty.

**Markdown**
- Emit a header row, separator row, then body rows.
- Escape `\` and `|` in cells.
- Flatten embedded newlines to a single space, because GFM table cells are single-line. This is the requested complex-multiline fallback.
- Preserve empty cells.

**JSON**
- Pretty-printed array of objects.
- Keys are headers; values are always JSON strings to avoid numeric/leading-zero corruption.
- Empty or duplicate headers are normalized to `column_N`, `column_N_2`, etc.
- Missing fields become `""`.
- Serialization errors become `TransformError`.

### 8.4 Base64 and file helpers

```rust
pub enum FileAction {
    RelativePath,
    Filename,
    Base64,
}

pub fn relative_path(path: &Path, pwd: Option<&Path>, home: &Path) -> Result<String, PathActionError>;
pub fn filename(path: &Path) -> Result<String, PathActionError>;
pub fn encode_file_base64(path: &Path) -> Result<String, EncodeError>;
pub fn base64_warning_threshold() -> u64; // 100 MiB
```

Path/filename outputs must be valid UTF-8 clipboard text. A genuinely non-UTF-8 path returns a typed `NotUtf8` error with a localized alert instead of silently lossy output. Preview text may use lossy display.

Relative path rules:

- Use `$PWD` only if it is absolute, exists, is a directory, and is not `/`.
- Else use `$HOME`.
- If the file is under the chosen base, use `strip_prefix`.
- If it is outside the base, return the absolute path rather than a misleading `../../` chain.
- Multiple paths are newline-separated.

Base64 rules:

- No artificial cap.
- Stat the file first when possible.
- Warn above 100 MiB with an `NSAlert` (Continue/Cancel) before starting.
- Encode on a background thread so the daemon stays responsive.
- Read in chunks into one input buffer with `try_reserve` where possible; use the precomputed encoded length and checked arithmetic.
- Encode the complete input buffer with `base64::engine::Engine::encode_slice` into a preallocated output buffer. Do not stream chunks directly into the encoder unless a 3-byte carry is implemented; whole-buffer encoding avoids corrupt chunk boundaries.
- On I/O or allocation failure return a typed error; show `Failed to encode: <reason>` and leave the app running.
- A Rust/OS abort under extreme OOM remains possible and is explicitly accepted by the user.
- On success, copy with `org.nspasteboard.ConcealedType`; do not add the result to history or write it to logs.
- No success alert is shown. The pre-warning is the only confirmation. Errors always alert.
- The Base64 string is written to the pasteboard from the worker under `clipboard_gate`; alerts are dispatched to the main queue. Peak memory therefore includes the input buffer, the encoded string, and the pasteboard's copy.

## 9. OCR (`src/ocr.rs`)

Use `objc2-vision` on a background thread.

Flow:

1. Resolve the image cache path and read full PNG data.
2. Create `NSData`.
3. Build `VNImageRequestHandler::initWithData_options`.
4. Build `VNRecognizeTextRequest`, set accurate recognition level and language correction.
5. Set `automaticallyDetectsLanguage(true)` for mixed-script screenshots. Also seed `recognitionLanguages` with `en-US` and, when the app language is Russian, `ru-RU`; if the OS rejects a language, retry with auto-detection only.
6. Call `performRequests_error` with the request array. The binding returns `Result<(), Retained<NSError>>`.
7. Cast results to `VNRecognizedTextObservation`.
8. For each observation, take `topCandidates(1)`, read `string`.
9. Sort observations top-to-bottom, then left-to-right using normalized bounding boxes (`origin.y` descending, `origin.x` ascending). `boundingBox` is unsafe and requires the `objc2-core-foundation` feature.
10. Join lines with `\n`.

Result handling:

- Empty result: localized “No text found” alert; no history mutation.
- Success: trim the result; add a normal text `HistoryItem` directly (bypassing the clipboard poll), then write the text to the clipboard marked concealed.
- No synthetic Cmd+V.
- Errors: localized “Could not extract text” alert.
- Cache image is touched on use.
- The image history entry remains unchanged.

## 10. Pasteboard writing

Add typed helpers in `src/clipboard.rs`:

```rust
pub fn set_text(text: &str) -> isize;
pub fn set_concealed_text(text: &str) -> isize;
pub fn set_image_png(path: &Path) -> Result<isize, ClipboardError>;
pub fn set_file_urls(files: &[FileRef]) -> Result<isize, ClipboardError>;
```

- Every helper acquires `clipboard_gate` before mutating the pasteboard and records the final `changeCount` before releasing it.
- Text uses the existing `clearContents` + `setString_forType`.
- Concealed text additionally sets `org.nspasteboard.ConcealedType`.
- Image reads full PNG only now, wraps it in `NSData`, and writes `public.png` via an `NSPasteboardItem`/`writeObjects`. It best-effort adds `public.tiff` generated from the same image for apps that only accept TIFF.
- Files are written as `NSURL` objects through `writeObjects`, not hand-built pasteboard items. `NSURL` conforms to `NSPasteboardWriting` and lets AppKit supply both `public.file-url` and legacy Finder-compatible representations. This supports single and multiple references without an `initWithTypes:` API.
- Every helper returns the resulting `changeCount`, which is already recorded for self-write suppression.
- All helpers handle `false`/missing pasteboard results as recoverable errors.

## 11. User-facing errors

All errors are localized and non-fatal:

- “Image unavailable” — missing/unreadable cache file.
- “Could not paste image” — pasteboard write failed.
- “File no longer exists” — path action on a missing file.
- “Failed to encode: <reason>” — Base64 I/O or allocation failure.
- “No text found” — OCR returned no observations.
- “Could not extract text” — Vision failure.
- “Item no longer available” — stale menu action.
- Existing settings/history filesystem errors keep logging to stderr.

No alert is shown for routine self-write suppression or cache cleanup.

## 12. Threading and lock rules

- Menu construction, `NSAlert`, menu thumbnails, file icons, and menu tracking stay on the main thread.
- Clipboard polling remains on its background thread with one `NSAutoreleasePool` per loop. Pasteboard TIFF decoding uses `NSBitmapImageRep`/image-rep decoding without drawing; no `NSImage` UI object is created off-main.
- Image cache writes and Base64 encoding may run off-main. Every new off-main thread/block that touches Foundation/AppKit/Vision gets its own `NSAutoreleasePool`.
- OCR runs off-main; completion returns to the main queue for history insertion, clipboard writes, and alerts.
- Base64 completion and failure alerts dispatch to the main queue. The pre-warning alert is already on the main thread.
- Cache cleanup never runs from `show_history_menu`; a limit change marks cleanup due for the poller/background.
- `clipboard_gate` is held only for pasteboard mutation/probe, never for decode, encode, OCR, cleanup, or AppKit work.
- Never hold `App::data` while calling AppKit, writing the pasteboard, running Vision, or posting events.
- Menu actions resolve current state after tracking, not stale menu payloads.
- The release profile keeps `panic = "abort"`; code must return errors rather than panic.

## 13. Performance and memory

Idle state retains only:

- up to 9 normal + pinned history items,
- text strings (max 200k chars each),
- file path lists,
- image cache paths and short preview strings,
- no image bytes, no decoded image, no file contents.

Lazy boundaries:

- Poller reads image bytes only after a changed, non-private, self-write-excluded change count.
- Menu thumbnails are created only while the menu is open.
- Full image bytes are read only for paste, OCR, or image actions.
- File bytes are read only for Base64.

Expected costs:

- UUID and Vision bindings add negligible idle memory.
- Full-resolution image decode and Base64 are allowed short spikes.
- Base64 peak includes source bytes, encoded bytes, and the pasteboard server's copy.
- Image paste peak includes the PNG bytes and, when TIFF is generated for compatibility, an additional TIFF encoding.
- The image path may also OOM on extremely large TIFF/PNG pasteboard data; no artificial image cap is imposed, so this is accepted with the Base64 risk.
- If protected images exceed the cache limit, disk usage may exceed the limit by design; memory remains unaffected.

## 14. Settings and documentation

### Settings

Add to `Settings`:

```rust
#[serde(default = "default_image_cache_limit_mb")]
pub image_cache_limit_mb: u64,
```

- Default: 500.
- Sanitize: `50..=10240`.
- UI: “Image cache” slider with `MB` badge in the history card.
- Update the settings window height and the compact-height test.
- Daemon reloads the limit by existing mtime polling and marks background cleanup due when it decreases.

### Documentation

Update after implementation:

- `README.md` feature list, privacy note, cache location/limit, Base64 warning, OCR behavior.
- `HANDOFF.md` verification results and new test count.
- Localization matrix for all new menu and alert strings.

## 15. Test plan

### Storage/migration

- Old text-only JSON loads as `Text` payloads with generated IDs.
- Old pinned entries remain pinned.
- New typed history round-trips, including percent-encoded non-ASCII file URLs and a genuinely invalid-UTF-8 path fixture.
- Mixed old/new fixtures load.
- Invalid IDs/payloads are repaired or skipped per entry without dropping valid siblings.
- Pinned duplicates are removed from normal history during migration.
- Missing preview/timestamp/id are repaired.
- Oversized history trims to 9; pins are untouched.
- Corrupt JSON is backed up and starts empty.
- Serialized history contains no PNG/base64 image bytes.

### App state

- Text dedup and 200k truncation still work.
- Text pinned duplicate suppression still works.
- File-list dedup, ordering, file-count cap, and pin behavior.
- Image dedup by content-addressed path.
- Self-write suppression by change count; a newer change count is not suppressed.
- Poller advances the watermark for suppressed/private counts and discards a decode whose change count changed mid-read.
- Pinning removes the item from normal history.
- Clear history leaves pins; unpin clears pins.

### Cache manager

- Store writes exact PNG bytes to `<uuid>.png`.
- Identical bytes reuse the same path.
- Invalid PNG signature is rejected.
- Load returns exact bytes.
- LRU deletes oldest unprotected files.
- Referenced files are never deleted.
- Protected bytes over limit are retained.
- Cleanup report totals are correct.
- Missing directory is created.
- Non-`.png` files and fresh temp files are ignored by cleanup; stale temp files are reaped.
- Tests use an injected temp root and never touch the real user cache.
- Concurrent store/cleanup calls are serialized.
- A newly stored image is not deleted before its history entry is committed.
- `store_png` does not nest cleanup under the mutation lock.

### Transformers

- Tab table with empty cells.
- CSV with commas, escaped quotes, quoted newlines, CRLF, Unicode.
- Markdown table with optional pipes, escaped pipes, alignment separator.
- Ragged rows reject.
- Unbalanced quotes reject.
- Ordinary prose with commas rejects, including the sentence-punctuation guard.
- One-line and one-column input reject.
- Header-plus-separator with zero body rows emits the documented CSV/Markdown/JSON outputs.
- Duplicate/empty headers normalize for JSON.
- CSV output uses CRLF and RFC 4180 quoting.
- Markdown output escapes pipes and flattens multiline cells.
- JSON values are strings and keys are unique.

### File helpers / Base64

- Relative path under `$PWD`.
- Invalid/missing/root `$PWD` falls back to `$HOME`.
- Path outside both bases returns absolute.
- Filename extraction including Unicode and no-extension files.
- Non-UTF-8 path/filename actions return `NotUtf8` instead of lossy output.
- Base64 of empty file.
- Base64 of known small file.
- Missing file, directory, and unreadable path return typed errors.
- Warning-threshold helper is accurate at 100 MiB boundaries.
- No test allocates a multi-GB fixture; allocation paths are exercised by failure injection/unit-level helpers.

### OCR

- Pure line-sorting/assembly helper orders observations top-to-bottom then left-to-right.
- Empty observations produce no history mutation.
- Vision itself is manually verified with real EN and RU screenshots; it is not mocked in unit tests.

### Menu

- Nine normal rows still receive digits `1`–`9`.
- Pinned rows remain unnumbered.
- Action rows never consume digits.
- Encoded item/action keys parse unambiguously for paste/transform/OCR/file actions.
- Text table action row appears only when detection succeeds.
- Image action row appears for images and includes OCR.
- File action row appears for files; Base64 is single-file only.
- Missing image uses fallback title/icon path.
- Localization matrix is complete for EN/RU; no untranslated rows.
- Status pin supports text/image/files.

### Verification

- `cargo test` all green.
- `cargo build --release` without warnings.
- `bash -n build_app.sh`, `plutil -lint`, signature verification per existing release flow.
- Manual macOS checks: copy PNG/TIFF, copy files from Finder, paste image, paste file reference, CSV/MD/JSON conversion, OCR, >100MB Base64 warning/cancel/continue, cache cleanup after history eviction, and pinned image survival.

## 16. Dependencies

Add:

```toml
uuid = { version = "1", features = ["v4", "v5", "serde"] }
objc2-core-foundation = "0.3"
objc2-vision = { version = "0.3", features = [
    "VNRequestHandler",
    "VNRecognizeTextRequest",
    "VNRequest",
    "VNObservation",
    "objc2-core-foundation",
] }
base64 = "0.22"
```

`objc2-vision` has no `VNImageRequestHandler` or `VNRecognizedTextObservation` features; those types live behind `VNRequestHandler` and `VNObservation`. `objc2-core-foundation` is required for `boundingBox()` on observations.

Extend `objc2-app-kit` features with:

- `NSPasteboardItem`
- `NSBitmapImageRep`
- `NSImageRep`

`NSURL` comes from the already-enabled `objc2-foundation`; `NSPasteboardTypePNG`, `NSPasteboardTypeTIFF`, `NSPasteboardTypeFileURL`, `NSMenuItem::setSubmenu`, `setImage`, and `NSMenuItem` indentation are already available in the pinned `objc2-app-kit 0.3.2`.

`chrono` is intentionally not added; `created_ms` preserves the existing timestamp format.

## 17. Risks and accepted tradeoffs

- **OOM on huge Base64 or huge images**: Rust allocation failure can abort despite `try_reserve`. The user explicitly chose absolute Base64 attempt over a hard cap and asked not to impose artificial image limits.
- **No true active-terminal CWD**: `$PWD` inheritance is imperfect for launchd-started instances. The HOME fallback and absolute-path fallback are documented.
- **Image thumbnail decoding**: AppKit may decode more than a thumbnail for large images. The current design relies on AppKit lazy drawing and does not add a thumbnail-generation pipeline; display remains bounded to visible rows, but a menu with several huge images can spike.
- **Cache can exceed limit**: protected history/pinned images are never deleted. This is intentional to avoid broken entries.
- **Cache purging by macOS**: `~/Library/Caches` may be purged. Missing image entries show a fallback and fail actions gracefully.
- **PNG dedup is byte-based**: visually identical TIFF/PNG inputs can produce different PNG bytes.
- **Vision availability**: OCR requires a macOS version with `VNRecognizeTextRequest`; failure is localized and non-fatal.
- **Clipboard integration tests**: pasteboard and Vision tests are manual/limited because system state is not deterministic; pure logic is unit tested.
- **Menu length**: action rows double the row count for eligible entries. This keeps digits and direct paste intact; only applicable actions add rows.
- **External clipboard write race**: external apps do not honor `clipboard_gate`. If another app writes between Pastlify's final pasteboard mutation and its `changeCount` read, that user copy can be treated as a self-write. This window is very small and accepted; a content/type check against the pending write can be added if it appears in practice.
- **File paste semantics**: file URL objects follow Finder semantics and may do nothing in text-only fields; the path actions are provided for those targets.

## 18. Approval checklist

Approving this design also approves these explicit product/engineering choices:

1. Typed payloads with a split `history`/`pinned` container; `is_pinned` is derived from membership.
2. File references are persisted as lossless absolute file URLs, not raw `PathBuf` JSON strings.
3. Direct paste rows keep digits `1`–`9`; rich actions live in sibling submenu rows. No transform modifier chords.
4. OCR adds a text history entry and copies the text without synthesizing paste.
5. “Paste Original” and “Paste File Reference” are explicit aliases of their direct paste rows.
6. File path actions copy only; Base64 copies a concealed clipboard string and is never persisted.
7. Base64 has no artificial cap; files above 100 MiB warn first. Extreme OOM/process termination is accepted.
8. Image decoding has no artificial size cap either; extreme image OOM is accepted under the same memory policy.
9. Image cache defaults to 500 MB, is configurable, and never deletes images referenced by normal or pinned history.
10. Relative paths use a valid non-root `$PWD`, otherwise `$HOME`; paths outside both are returned absolute.
11. CSV detection is deliberately conservative, including a sentence-punctuation guard that may skip some legitimate sentence-valued CSV files.
12. Transformed table output is pasted but not added as a new history entry.
13. The image cache lives in `~/Library/Caches/Pastlify/images` and macOS may purge it.
