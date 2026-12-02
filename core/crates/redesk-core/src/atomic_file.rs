//! Crash-safe file writes and tolerant TOML loading.
//!
//! Write path: temp file in the *same directory* (so the replace never crosses volumes),
//! `fsync`, then an atomic replace through a [`FileReplacer`]. The default replacer uses
//! `std::fs::rename`, which on Windows is `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`. The platform
//! crate can plug in `ReplaceFileW` (keeps ACLs/attributes) through the same trait.
//! AV scanners and the search indexer briefly lock freshly written files, so transient
//! sharing violations are retried with exponential backoff.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::error::{RedeskError, Result};
use crate::profile::model::unix_now;

/// Atomically moves `from` over `to` (replacing it when present).
pub trait FileReplacer: Send + Sync + std::fmt::Debug {
    fn replace(&self, from: &Path, to: &Path) -> io::Result<()>;
}

/// `std::fs::rename` fallback. Used when the platform crate registers nothing better.
#[derive(Debug, Default, Clone, Copy)]
pub struct StdFileReplacer;

impl FileReplacer for StdFileReplacer {
    fn replace(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }
}

static DEFAULT_REPLACER: OnceLock<Arc<dyn FileReplacer>> = OnceLock::new();

/// Installs the process-wide replacer used by [`write_atomic`] (and so by every store: profiles,
/// groups, trust, settings, local state). The platform layer calls it once at core start
/// (`ReplaceFileW` on Windows). First call wins; returns `false` when one was already set.
pub fn set_default_replacer(replacer: Arc<dyn FileReplacer>) -> bool {
    DEFAULT_REPLACER.set(replacer).is_ok()
}

/// The process-wide replacer ([`StdFileReplacer`] until [`set_default_replacer`] ran).
pub fn default_replacer() -> Arc<dyn FileReplacer> {
    DEFAULT_REPLACER
        .get()
        .cloned()
        .unwrap_or_else(|| Arc::new(StdFileReplacer))
}

/// Retries after the first failure (so up to 6 attempts), backoff 10, 20, 40, 80, 160 ms.
pub const MAX_RETRIES: u32 = 5;
const BASE_BACKOFF_MS: u64 = 10;

/// `ERROR_SHARING_VIOLATION` / `ERROR_LOCK_VIOLATION`.
const WIN_TRANSIENT_CODES: [i32; 2] = [32, 33];

fn is_transient(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::PermissionDenied
        || (cfg!(windows)
            && err
                .raw_os_error()
                .is_some_and(|c| WIN_TRANSIENT_CODES.contains(&c)))
}

/// Runs `op`, retrying transient lock errors with backoff. Non-transient errors return at once.
pub(crate) fn retry_io<T>(mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut retries = 0;
    loop {
        match op() {
            Err(e) if is_transient(&e) && retries < MAX_RETRIES => {
                thread::sleep(Duration::from_millis(BASE_BACKOFF_MS << retries));
                retries += 1;
            }
            other => return other,
        }
    }
}

/// True for the temp files this module creates (`.{name}.{uuid}.tmp`).
pub(crate) fn is_temp_file_name(name: &str) -> bool {
    name.starts_with('.') && name.ends_with(".tmp")
}

pub(crate) fn display_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned())
}

/// Writes `bytes` to `path` atomically using the process-wide replacer ([`default_replacer`]).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    match DEFAULT_REPLACER.get() {
        Some(replacer) => write_atomic_with(replacer.as_ref(), path, bytes),
        None => write_atomic_with(&StdFileReplacer, path, bytes),
    }
}

/// Writes `bytes` to `path` atomically. Readers see the old or the new content, never a mix.
/// The temp file is removed on failure, except when the replace step lost the target (some
/// `ReplaceFileW` failures leave no file at `path`): then the temp holds the only copy, so it is
/// moved into place with a plain rename, or kept and logged if even that fails.
pub fn write_atomic_with(replacer: &dyn FileReplacer, path: &Path, bytes: &[u8]) -> Result<()> {
    let name = display_name(path);
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let tmp = dir.join(format!(".{name}.{}.tmp", Uuid::new_v4().simple()));
    let existed_before = path.exists();

    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        retry_io(|| replacer.replace(&tmp, path))
    })();

    result.or_else(|e| {
        let target_lost = existed_before && !path.exists() && tmp.exists();
        if target_lost {
            if fs::rename(&tmp, path).is_ok() {
                tracing::warn!(file = %name, error = %e, "replace failed; new content moved into place");
                return Ok(());
            }
            tracing::error!(file = %name, temp = %tmp.display(), error = %e, "replace lost the target; new content kept in the temp file");
        } else {
            let _ = fs::remove_file(&tmp);
        }
        Err(RedeskError::io(format!("write {name}"), &e))
    })
}

/// Reads and parses a TOML file. `Ok(None)` when it does not exist; a parse failure is
/// `Corrupt` (message only, never the file content).
pub fn read_toml<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let name = display_name(path);
    match fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text)
            .map(Some)
            .map_err(|e| RedeskError::corrupt(name, e.message())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(RedeskError::io(format!("read {name}"), &e)),
    }
}

pub fn write_toml<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let text = toml::to_string_pretty(value)
        .map_err(|e| RedeskError::internal(format!("serialize {}: {e}", display_name(path))))?;
    write_atomic(path, text.as_bytes())
}

/// Loads a TOML file, falling back to `T::default()` when it is missing or corrupt. A corrupt
/// file is moved aside (`{name}.{ts}.bad`) and reported as the second tuple element, so one bad
/// preference file never blocks startup and the user's bytes are not overwritten.
pub fn load_or_default<T: DeserializeOwned + Default>(
    path: &Path,
) -> Result<(T, Option<RedeskError>)> {
    match read_toml::<T>(path) {
        Ok(value) => Ok((value.unwrap_or_default(), None)),
        Err(err @ RedeskError::Corrupt { .. }) => {
            let dir = path.parent().unwrap_or(Path::new("."));
            move_aside(path, dir).map_err(|e| RedeskError::io("quarantine file", &e))?;
            Ok((T::default(), Some(err)))
        }
        Err(other) => Err(other),
    }
}

/// Moves `path` into `dest_dir` as `{name}.{unix-ts}.bad` (a counter is added on collision).
pub(crate) fn move_aside(path: &Path, dest_dir: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(dest_dir)?;
    let base = format!("{}.{}", display_name(path), unix_now());
    let mut dest = dest_dir.join(format!("{base}.bad"));
    let mut n = 1;
    while dest.exists() {
        dest = dest_dir.join(format!("{base}-{n}.bad"));
        n += 1;
    }
    retry_io(|| fs::rename(path, &dest))?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    #[derive(Debug)]
    struct Flaky {
        failures: AtomicU32,
    }

    impl FileReplacer for Flaky {
        fn replace(&self, from: &Path, to: &Path) -> io::Result<()> {
            if self.failures.load(Ordering::SeqCst) > 0 {
                self.failures.fetch_sub(1, Ordering::SeqCst);
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            fs::rename(from, to)
        }
    }

    fn entries(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .map(|e| display_name(&e.unwrap().path()))
            .collect()
    }

    #[test]
    fn replaces_existing_content_and_leaves_no_temp_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.toml");
        write_atomic(&path, b"one").unwrap();
        write_atomic(&path, b"two").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "two");
        assert_eq!(entries(tmp.path()), vec!["a.toml"]);
    }

    #[test]
    fn retries_transient_failures_then_succeeds() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.toml");
        let flaky = Flaky {
            failures: AtomicU32::new(MAX_RETRIES),
        };
        write_atomic_with(&flaky, &path, b"ok").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "ok");
    }

    #[test]
    fn gives_up_after_max_retries_and_cleans_temp_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.toml");
        let flaky = Flaky {
            failures: AtomicU32::new(MAX_RETRIES + 1),
        };
        let err = write_atomic_with(&flaky, &path, b"ok").unwrap_err();
        assert_eq!(err.code(), crate::ErrorCode::Io);
        assert!(entries(tmp.path()).is_empty());
    }

    /// Mimics `ReplaceFileW` error 1176/1177: the old target is gone, the replace still fails.
    #[derive(Debug)]
    struct LosesTarget;

    impl FileReplacer for LosesTarget {
        fn replace(&self, _from: &Path, to: &Path) -> io::Result<()> {
            let _ = fs::remove_file(to);
            Err(io::Error::other("replace failed after removing the target"))
        }
    }

    #[test]
    fn a_replace_that_loses_the_target_still_lands_the_new_content() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.toml");
        fs::write(&path, b"old").unwrap();
        write_atomic_with(&LosesTarget, &path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(entries(tmp.path()).len(), 1, "no temp file left");
    }

    #[test]
    fn corrupt_toml_is_moved_aside_and_default_returned() {
        #[derive(Debug, Default, serde::Deserialize)]
        struct Doc {
            #[allow(dead_code, reason = "only parsed")]
            n: u32,
        }
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("s.toml");
        fs::write(&path, "n = [[[").unwrap();
        let (_doc, warning): (Doc, _) = load_or_default(&path).unwrap();
        assert_eq!(warning.unwrap().code(), crate::ErrorCode::Corrupt);
        assert!(!path.exists());
        assert!(
            entries(tmp.path())
                .iter()
                .any(|n| n.starts_with("s.toml.") && n.ends_with(".bad"))
        );
    }
}
