//! Content-addressed PNG cache under `~/Library/Caches/Pastlify/images`.
//!
//! NOTE(AI): History stores only the cache path, never image bytes.  File names
//! are UUID v5 of the PNG bytes so copying the same image twice reuses one file.
//! Cleanup is mtime-based LRU and must never delete an image referenced by
//! normal or pinned history.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use uuid::Uuid;

/// Fixed project namespace; deliberately not `Uuid::NAMESPACE_URL`.
const IMAGE_NAMESPACE: Uuid = Uuid::from_u128(0x9f3f1b3a4c5d4e6f8a9b0c1d2e3f4a5b);
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const STALE_TEMP_AGE: Duration = Duration::from_secs(24 * 60 * 60);

pub struct ImageCache {
    root: PathBuf,
    mutation_lock: Mutex<()>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredImage {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CleanupReport {
    pub deleted_files: usize,
    pub freed_bytes: u64,
    pub remaining_bytes: u64,
    pub protected_bytes: u64,
}

impl ImageCache {
    #[allow(dead_code)] // NOTE(AI): wired into App in a later task.
    pub fn default_root() -> PathBuf {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        home.join("Library")
            .join("Caches")
            .join("Pastlify")
            .join("images")
    }

    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            mutation_lock: Mutex::new(()),
        }
    }

    #[allow(dead_code)] // NOTE(AI): used by tests and later cache wiring.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Cache a PNG under its content hash.  Identical bytes reuse the existing
    /// file rather than being rewritten.
    pub fn store_png(&self, png: &[u8], width: u32, height: u32) -> io::Result<StoredImage> {
        if !png.starts_with(PNG_SIGNATURE) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not a PNG file",
            ));
        }
        let _guard = self
            .mutation_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        fs::create_dir_all(&self.root)?;

        let id = Uuid::new_v5(&IMAGE_NAMESPACE, png);
        let path = self.root.join(format!("{id}.png"));
        if path.exists() {
            let _ = self.touch_file(&path);
            return Ok(StoredImage {
                path,
                width,
                height,
            });
        }

        let temp = self
            .root
            .join(format!(".{id}.png.tmp.{}", std::process::id()));
        let write_result = (|| -> io::Result<()> {
            let mut file = fs::File::create(&temp)?;
            use std::io::Write as _;
            file.write_all(png)?;
            file.sync_all()?;
            fs::rename(&temp, &path)
        })();
        if write_result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        write_result?;

        Ok(StoredImage {
            path,
            width,
            height,
        })
    }

    #[allow(dead_code)] // NOTE(AI): containment-checked reads are used by tests.
    pub fn load(&self, path: &Path) -> io::Result<Vec<u8>> {
        self.ensure_inside(path)?;
        fs::read(path)
    }

    #[allow(dead_code)] // NOTE(AI): LRU touch is used by tests and future previews.
    pub fn touch(&self, path: &Path) -> io::Result<()> {
        self.ensure_inside(path)?;
        let _guard = self
            .mutation_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        self.touch_file(path)
    }

    /// Delete oldest unprotected PNGs until the cache is at or under `limit`.
    ///
    /// Protected (history/pinned) images are never deleted, so the cache can
    /// legitimately exceed the limit when referenced images alone are larger.
    pub fn cleanup(&self, limit: u64, protected: &HashSet<PathBuf>) -> io::Result<CleanupReport> {
        use std::time::UNIX_EPOCH;

        let _guard = self
            .mutation_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        fs::create_dir_all(&self.root)?;

        let now = SystemTime::now();
        let protected: HashSet<PathBuf> = protected.iter().map(|path| canonical(path)).collect();

        struct Entry {
            path: PathBuf,
            size: u64,
            modified: SystemTime,
            protected: bool,
        }
        let mut entries: Vec<Entry> = Vec::new();

        for dir_entry in fs::read_dir(&self.root)? {
            let Ok(dir_entry) = dir_entry else { continue };
            let Ok(file_type) = dir_entry.file_type() else {
                continue;
            };
            if !file_type.is_file() {
                continue;
            }
            let path = dir_entry.path();
            let name = dir_entry.file_name();
            let name = name.to_string_lossy();

            if name.starts_with('.') && name.contains(".tmp.") {
                if let Ok(metadata) = dir_entry.metadata() {
                    let stale = metadata
                        .modified()
                        .ok()
                        .and_then(|modified| now.duration_since(modified).ok())
                        .map(|age| age >= STALE_TEMP_AGE)
                        .unwrap_or(false);
                    if stale {
                        let _ = fs::remove_file(&path);
                    }
                }
                continue;
            }

            if path.extension().and_then(|extension| extension.to_str()) != Some("png") {
                continue;
            }
            let Ok(metadata) = dir_entry.metadata() else {
                continue;
            };
            let is_protected = protected.contains(&canonical(&path));
            entries.push(Entry {
                path,
                size: metadata.len(),
                modified: metadata.modified().unwrap_or(UNIX_EPOCH),
                protected: is_protected,
            });
        }

        let mut total: u64 = entries.iter().map(|entry| entry.size).sum();
        let protected_bytes: u64 = entries
            .iter()
            .filter(|entry| entry.protected)
            .map(|entry| entry.size)
            .sum();

        let mut candidates: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| !entry.protected)
            .map(|(index, _)| index)
            .collect();
        candidates.sort_by_key(|index| entries[*index].modified);

        let mut deleted_files = 0usize;
        let mut freed_bytes = 0u64;
        for index in candidates {
            if total <= limit {
                break;
            }
            let entry = &entries[index];
            if fs::remove_file(&entry.path).is_ok() {
                deleted_files += 1;
                freed_bytes += entry.size;
                total = total.saturating_sub(entry.size);
            }
        }

        Ok(CleanupReport {
            deleted_files,
            freed_bytes,
            remaining_bytes: total,
            protected_bytes,
        })
    }

    fn touch_file(&self, path: &Path) -> io::Result<()> {
        let file = fs::File::open(path)?;
        file.set_modified(SystemTime::now())
    }

    /// True only when `path` is strictly inside the cache directory (the
    /// directory itself and paths that escape via `..` or symlinks are
    /// rejected).
    pub fn is_inside(&self, path: &Path) -> bool {
        self.ensure_inside(path).is_ok()
    }

    fn ensure_inside(&self, path: &Path) -> io::Result<()> {
        if !path.is_absolute() {
            return Err(outside_cache_error());
        }
        let root = self
            .root
            .canonicalize()
            .unwrap_or_else(|_| lexical_normalize(&self.root));
        let candidate = path.canonicalize().unwrap_or_else(|_| lexical_normalize(path));
        if candidate == root || !candidate.starts_with(&root) {
            return Err(outside_cache_error());
        }
        Ok(())
    }
}

#[allow(dead_code)] // NOTE(AI): paired with ensure_inside and covered by its tests.
fn outside_cache_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "path is outside the image cache",
    )
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize()
        .unwrap_or_else(|_| lexical_normalize(path))
}

/// Resolve `.` and `..` without touching the filesystem, so paths that do not
/// exist yet still compare safely against the cache root.
fn lexical_normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "pastlify-cache-{}-{}-{}",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn set_age(path: &Path, age: Duration) {
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - age).unwrap();
    }

    const PNG_A: &[u8] = b"\x89PNG\r\n\x1a\nimage-a";
    const PNG_B: &[u8] = b"\x89PNG\r\n\x1a\nimage-b";

    #[test]
    fn stores_png_by_content_hash_and_reuses_path() {
        let dir = temp_dir("store");
        let cache = ImageCache::new(&dir);
        let first = cache.store_png(PNG_A, 10, 20).unwrap();
        let second = cache.store_png(PNG_A, 10, 20).unwrap();
        assert_eq!(first.path, second.path);
        assert_eq!(cache.load(&first.path).unwrap(), PNG_A);
        assert_eq!(first.path.extension().and_then(|e| e.to_str()), Some("png"));
        assert!(first.path.starts_with(&dir));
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
    fn missing_directory_is_created() {
        let dir = temp_dir("mkdir");
        let cache = ImageCache::new(&dir);
        assert!(!dir.exists());
        cache.store_png(PNG_A, 1, 1).unwrap();
        assert!(dir.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn cleanup_deletes_oldest_unprotected_file() {
        let dir = temp_dir("lru");
        let cache = ImageCache::new(&dir);
        let old = cache.store_png(PNG_A, 1, 1).unwrap();
        let new = cache.store_png(PNG_B, 1, 1).unwrap();
        set_age(&old.path, Duration::from_secs(3600));
        let new_size = fs::metadata(&new.path).unwrap().len();
        let report = cache.cleanup(new_size, &HashSet::new()).unwrap();
        assert_eq!(report.deleted_files, 1);
        assert!(!old.path.exists());
        assert!(new.path.exists());
        assert_eq!(report.remaining_bytes, new_size);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn cleanup_never_deletes_protected_files() {
        let dir = temp_dir("protected");
        let cache = ImageCache::new(&dir);
        let kept = cache.store_png(PNG_A, 1, 1).unwrap();
        let protected: HashSet<PathBuf> = [kept.path.clone()].into_iter().collect();
        let report = cache.cleanup(0, &protected).unwrap();
        assert_eq!(report.deleted_files, 0);
        assert!(kept.path.exists());
        assert!(report.protected_bytes > 0);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn cleanup_ignores_non_png_files() {
        let dir = temp_dir("non-png");
        let cache = ImageCache::new(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("notes.txt"), b"keep me").unwrap();
        let report = cache.cleanup(0, &HashSet::new()).unwrap();
        assert_eq!(report.deleted_files, 0);
        assert!(dir.join("notes.txt").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn load_rejects_paths_outside_the_cache_root() {
        let dir = temp_dir("escape");
        let cache = ImageCache::new(&dir);
        let outside = dir.parent().unwrap().join("outside.png");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&outside, PNG_A).unwrap();
        assert!(cache.load(&outside).is_err());
        assert!(cache.touch(&outside).is_err());
        assert!(cache.load(Path::new("relative.png")).is_err());
        let _ = fs::remove_file(outside);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn cleanup_does_not_delete_a_file_still_referenced_after_normalization() {
        let dir = temp_dir("normalized");
        let cache = ImageCache::new(&dir);
        let kept = cache.store_png(PNG_A, 1, 1).unwrap();
        // Same path with a redundant `.` component must still be protected.
        let alias = kept.path.parent().unwrap().join(".").join(
            kept.path
                .file_name()
                .expect("cache file name"),
        );
        let protected: HashSet<PathBuf> = [alias].into_iter().collect();
        let report = cache.cleanup(0, &protected).unwrap();
        assert_eq!(report.deleted_files, 0);
        assert!(kept.path.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn stale_temp_files_are_reaped_but_fresh_ones_survive() {
        let dir = temp_dir("temp-reap");
        let cache = ImageCache::new(&dir);
        fs::create_dir_all(&dir).unwrap();
        let stale = dir.join(".dead.png.tmp.1");
        let fresh = dir.join(".live.png.tmp.2");
        fs::write(&stale, b"old").unwrap();
        fs::write(&fresh, b"new").unwrap();
        set_age(&stale, Duration::from_secs(48 * 60 * 60));
        cache.cleanup(u64::MAX, &HashSet::new()).unwrap();
        assert!(!stale.exists());
        assert!(fresh.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn cleanup_reports_are_consistent() {
        let dir = temp_dir("report");
        let cache = ImageCache::new(&dir);
        let first = cache.store_png(PNG_A, 1, 1).unwrap();
        let second = cache.store_png(PNG_B, 1, 1).unwrap();
        set_age(&first.path, Duration::from_secs(3600));
        let total = fs::metadata(&first.path).unwrap().len()
            + fs::metadata(&second.path).unwrap().len();
        let report = cache.cleanup(u64::MAX, &HashSet::new()).unwrap();
        assert_eq!(report.deleted_files, 0);
        assert_eq!(report.remaining_bytes, total);
        assert_eq!(report.freed_bytes, 0);
        let _ = fs::remove_dir_all(dir);
    }
}
