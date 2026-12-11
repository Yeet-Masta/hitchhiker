//! Thumbnails and channel pictures kept on disk between runs, so a page
//! seen before draws without downloading its pictures again.
//!
//! One file per picture in the cache folder (`%LOCALAPPDATA%\hitchhiker\cache`
//! on Windows, `$XDG_CACHE_HOME/hitchhiker` or `~/.cache/hitchhiker`
//! elsewhere), named after a hash of its URL. A file's modified time is when
//! it was last used: reading one touches it, and trimming drops the least
//! recently used first. How big the folder may grow and how long a picture
//! is kept are settings (`Limits`).

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// Pictures written between trims.
const TRIM_EVERY: usize = 300;

/// How much the cache keeps; from the settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Most the folder may hold, in megabytes; 0 turns the disk cache off.
    pub megabytes: u32,
    /// Pictures unused for this many days are dropped; 0 keeps them until
    /// the size limit needs the room.
    pub days: u32,
}

impl Limits {
    pub fn enabled(self) -> bool {
        self.megabytes > 0
    }

    fn bytes(self) -> u64 {
        u64::from(self.megabytes) * 1024 * 1024
    }

    fn max_age(self) -> Option<Duration> {
        (self.days > 0).then(|| Duration::from_secs(u64::from(self.days) * 24 * 60 * 60))
    }
}

/// What the cache holds, for the settings page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub files: usize,
    pub bytes: u64,
}

/// A handle on the picture cache. Cheap to clone.
#[derive(Debug, Clone)]
pub struct DiskCache {
    dir: Arc<PathBuf>,
    limits: Limits,
    written: Arc<AtomicUsize>,
}

impl DiskCache {
    pub fn new(limits: Limits) -> Option<Self> {
        Some(Self {
            dir: Arc::new(folder()?.join("images")),
            limits,
            written: Arc::new(AtomicUsize::new(0)),
        })
    }

    /// The same folder with other limits (the settings changed).
    pub fn with_limits(&self, limits: Limits) -> Self {
        Self {
            limits,
            ..self.clone()
        }
    }

    fn file(&self, url: &str) -> PathBuf {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        url.hash(&mut hasher);
        // Two hashes of different seeds: 128 bits, so two URLs never share
        // a file in practice.
        let first = hasher.finish();
        "hitchhiker".hash(&mut hasher);
        self.dir.join(format!("{first:016x}{:016x}", hasher.finish()))
    }

    /// The picture at `url`, from disk if it is there and the cache is on.
    pub async fn get(&self, url: &str) -> Option<Vec<u8>> {
        if !self.limits.enabled() {
            return None;
        }
        let path = self.file(url);
        blocking(move || {
            let bytes = std::fs::read(&path).ok()?;
            // Used now: the last to go when the folder is trimmed.
            if let Ok(file) = std::fs::File::options().write(true).open(&path) {
                let _ = file.set_modified(SystemTime::now());
            }
            Some(bytes)
        })
        .await
        .flatten()
    }

    /// Keeps the picture at `url`; every `TRIM_EVERY` pictures the folder
    /// is trimmed back within its limits.
    pub async fn put(&self, url: &str, bytes: Vec<u8>) {
        if !self.limits.enabled() {
            return;
        }
        let path = self.file(url);
        let dir = self.dir.clone();
        blocking(move || {
            let _ = std::fs::create_dir_all(dir.as_path());
            // Written aside and renamed, so a half-written file is never read.
            let partial = path.with_extension("part");
            if std::fs::write(&partial, bytes).is_ok() {
                let _ = std::fs::rename(&partial, &path);
            }
        })
        .await;
        if self.written.fetch_add(1, Ordering::Relaxed) % TRIM_EVERY == TRIM_EVERY - 1 {
            self.trim().await;
        }
    }

    /// Drops pictures past the age limit, then the least recently used
    /// until the folder fits its size limit. Returns what is left.
    pub async fn trim(&self) -> Usage {
        let (dir, limits) = (self.dir.clone(), self.limits);
        blocking(move || trim(&dir, limits)).await.unwrap_or_default()
    }

    /// Empties the folder.
    pub async fn clear(&self) -> Usage {
        let dir = self.dir.clone();
        blocking(move || {
            let _ = std::fs::remove_dir_all(dir.as_path());
            Usage::default()
        })
        .await
        .unwrap_or_default()
    }

    /// Empties the folder now, on this thread: for quitting.
    pub fn clear_now(&self) {
        let _ = std::fs::remove_dir_all(self.dir.as_path());
    }

    pub async fn usage(&self) -> Usage {
        let dir = self.dir.clone();
        blocking(move || {
            entries(&dir).iter().fold(Usage::default(), |usage, (_, size, _)| Usage {
                files: usage.files + 1,
                bytes: usage.bytes + size,
            })
        })
        .await
        .unwrap_or_default()
    }
}

/// The app's cache folder.
pub fn folder() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())?
        .join("hitchhiker")
        .join("cache");
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache")))?
        .join("hitchhiker");
    Some(base)
}

/// Runs file work off the UI's threads.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(work).await.ok()
}

/// Every file in `dir`: path, size and when it was last used.
fn entries(dir: &Path) -> Vec<(PathBuf, u64, SystemTime)> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    read.filter_map(Result::ok)
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            meta.is_file()
                .then(|| (entry.path(), meta.len(), meta.modified().unwrap_or(SystemTime::UNIX_EPOCH)))
        })
        .collect()
}

fn trim(dir: &Path, limits: Limits) -> Usage {
    if !limits.enabled() {
        let _ = std::fs::remove_dir_all(dir);
        return Usage::default();
    }
    let mut files = entries(dir);
    let now = SystemTime::now();
    let too_old = |when: SystemTime| {
        limits
            .max_age()
            .is_some_and(|age| now.duration_since(when).unwrap_or_default() > age)
    };
    files.retain(|(path, _, when)| {
        let keep = !too_old(*when);
        if !keep {
            let _ = std::fs::remove_file(path);
        }
        keep
    });
    // Least recently used first.
    files.sort_by_key(|(_, _, when)| *when);
    let mut total: u64 = files.iter().map(|(_, size, _)| size).sum();
    let mut kept = files.len();
    for (path, size, _) in &files {
        if total <= limits.bytes() {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            total -= size;
            kept -= 1;
        }
    }
    Usage {
        files: kept,
        bytes: total,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hh-cache-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn file(dir: &Path, name: &str, size: usize, age_days: u64) {
        let path = dir.join(name);
        std::fs::write(&path, vec![0u8; size]).unwrap();
        let when = SystemTime::now() - Duration::from_secs(age_days * 24 * 60 * 60);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    #[test]
    fn drops_old_files_then_least_recently_used() {
        let dir = scratch("trim");
        let mb = 1024 * 1024;
        file(&dir, "ancient", 10, 40);
        file(&dir, "older", mb, 3);
        file(&dir, "newer", mb, 1);
        file(&dir, "newest", mb, 0);
        let usage = trim(&dir, Limits { megabytes: 2, days: 30 });
        let mut left: Vec<_> = entries(&dir)
            .into_iter()
            .map(|(p, _, _)| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["newer", "newest"]);
        assert_eq!(usage, Usage { files: 2, bytes: 2 * mb as u64 });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_age_limit_keeps_old_files() {
        let dir = scratch("age");
        file(&dir, "ancient", 10, 400);
        let usage = trim(&dir, Limits { megabytes: 1, days: 0 });
        assert_eq!(usage.files, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
