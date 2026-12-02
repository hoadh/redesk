//! Opt-in local minidump writer (`MiniDumpWriteDump` of the current process).
//!
//! * Registered through `PanicHookConfig::with_minidump`; the hook only calls it when the user
//!   enabled `minidump_opt_in`. This module never uploads anything and never reads settings.
//! * Dump type is `MiniDumpNormal | MiniDumpWithThreadInfo`: module list, thread contexts, thread
//!   info and the **stack memory** needed for stack traces. No heap, no globals, no mapped files
//!   (`MiniDumpWithFullMemory` and friends are deliberately not used), which keeps vault/session
//!   data that lives on the heap out of the file. Stack frames can still hold short-lived locals,
//!   which is why the feature is opt-in and the file stays on the user's disk for them to share.
//! * Files: `redesk-{unix-ms}.dmp` in the dumps directory, newest [`DEFAULT_KEEP`] kept.
//! * DbgHelp is single-threaded (calls from several threads may corrupt memory), so every
//!   `MiniDumpWriteDump` runs under one process-wide lock. The panic-hook entry only `try_lock`s:
//!   a second concurrent panic skips its dump instead of waiting, and a panic raised while this
//!   thread already writes a dump cannot deadlock on itself. The hook thread of the keyboard grab
//!   never dumps either (suspending the process there would blow the LL-hook time limit).

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{SystemTime, UNIX_EPOCH};

use redesk_core::logging::CrashDumper;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Diagnostics::Debug::{
    MiniDumpNormal, MiniDumpWithThreadInfo, MiniDumpWriteDump,
};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId};

use crate::panic_guard::guard;

/// Number of newest dumps kept.
pub const DEFAULT_KEEP: usize = 5;
const PREFIX: &str = "redesk-";
const SUFFIX: &str = ".dmp";

/// Serializes `MiniDumpWriteDump` (DbgHelp is not thread-safe).
static DUMP_LOCK: Mutex<()> = Mutex::new(());

fn lock_blocking() -> MutexGuard<'static, ()> {
    DUMP_LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

fn lock_or_skip() -> io::Result<MutexGuard<'static, ()>> {
    match DUMP_LOCK.try_lock() {
        Ok(g) => Ok(g),
        Err(TryLockError::Poisoned(p)) => Ok(p.into_inner()),
        Err(TryLockError::WouldBlock) => Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "another minidump is being written; skipped",
        )),
    }
}

#[derive(Debug, Clone, Copy)]
pub struct MiniDumpCrashDumper {
    keep: usize,
}

impl Default for MiniDumpCrashDumper {
    fn default() -> Self {
        Self { keep: DEFAULT_KEEP }
    }
}

impl MiniDumpCrashDumper {
    pub fn new() -> Self {
        Self::default()
    }

    /// Keeps the newest `keep` dumps (at least one: the one just written).
    pub fn with_keep(keep: usize) -> Self {
        Self { keep: keep.max(1) }
    }

    /// Writes one dump into `dir` and prunes old ones; returns the new file's path.
    /// Waits for a concurrent dump to finish.
    pub fn write_to(&self, dir: &Path) -> io::Result<PathBuf> {
        let guard = lock_blocking();
        self.write_locked(dir, guard)
    }

    fn write_locked(&self, dir: &Path, _guard: MutexGuard<'static, ()>) -> io::Result<PathBuf> {
        fs::create_dir_all(dir)?;
        let (file, path) = create_unique(dir)?;
        let result = write_process_dump(&file);
        drop(file);
        if let Err(e) = result {
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        prune(dir, self.keep);
        Ok(path)
    }
}

impl CrashDumper for MiniDumpCrashDumper {
    fn write_dump(&self, dumps_dir: &Path) -> io::Result<()> {
        // Contract: called inside the panic hook, must not panic.
        if std::thread::current().name() == Some(crate::input::keyboard_hook::HOOK_THREAD_NAME) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "no dump on the keyboard hook thread",
            ));
        }
        guard(
            "minidump",
            Err(io::Error::other("minidump writer panicked")),
            || {
                let lock = lock_or_skip()?;
                self.write_locked(dumps_dir, lock).map(|_| ())
            },
        )
    }
}

fn create_unique(dir: &Path) -> io::Result<(File, PathBuf)> {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    for n in 0..100u32 {
        let name = if n == 0 {
            format!("{PREFIX}{ms:013}{SUFFIX}")
        } else {
            format!("{PREFIX}{ms:013}-{n}{SUFFIX}")
        };
        let path = dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((file, path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "dump name space exhausted",
    ))
}

fn write_process_dump(file: &File) -> io::Result<()> {
    let handle = HANDLE(file.as_raw_handle());
    // SAFETY: the current-process pseudo handle and id are valid; `handle` is an open, writable
    // file handle owned by `file` for the duration of the call; no exception/callback params.
    unsafe {
        MiniDumpWriteDump(
            GetCurrentProcess(),
            GetCurrentProcessId(),
            handle,
            MiniDumpNormal | MiniDumpWithThreadInfo,
            None,
            None,
            None,
        )
    }
    .map_err(|e| io::Error::other(e.to_string()))
}

/// `(ms, collision counter)` parsed from `redesk-{ms}[-{n}].dmp`. A plain string sort would put
/// `-1.dmp` before `.dmp` ('-' < '.') and `-10` before `-2`.
fn sort_key(path: &Path) -> (u128, u32) {
    let stem = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_prefix(PREFIX))
        .and_then(|n| n.strip_suffix(SUFFIX))
        .unwrap_or_default();
    let (ms, n) = stem.split_once('-').unwrap_or((stem, "0"));
    (ms.parse().unwrap_or(0), n.parse().unwrap_or(0))
}

/// Removes all but the newest `keep` dumps.
fn prune(dir: &Path, keep: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut dumps: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(PREFIX) && n.ends_with(SUFFIX))
        })
        .collect();
    dumps.sort_by_key(|p| sort_key(p));
    let excess = dumps.len().saturating_sub(keep);
    for old in dumps.into_iter().take(excess) {
        let _ = fs::remove_file(old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_keeps_only_the_newest_and_ignores_other_files() {
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..8 {
            fs::write(tmp.path().join(format!("{PREFIX}{i:013}{SUFFIX}")), b"x").unwrap();
        }
        fs::write(tmp.path().join("notes.txt"), b"keep me").unwrap();
        prune(tmp.path(), 5);
        let mut left: Vec<String> = fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left.len(), 6);
        assert!(left.contains(&"notes.txt".to_owned()));
        assert!(!left.iter().any(|n| n.contains("0000000000000.")));
    }

    #[test]
    fn prune_orders_collision_suffixes_numerically() {
        let tmp = tempfile::tempdir().unwrap();
        let names = [
            "redesk-0000000000005.dmp",
            "redesk-0000000000005-1.dmp",
            "redesk-0000000000005-2.dmp",
            "redesk-0000000000005-10.dmp",
        ];
        for n in names {
            fs::write(tmp.path().join(n), b"x").unwrap();
        }
        prune(tmp.path(), 2);
        let mut left: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            ["redesk-0000000000005-10.dmp", "redesk-0000000000005-2.dmp"]
        );
    }

    #[test]
    fn the_panic_hook_entry_skips_instead_of_waiting_or_deadlocking() {
        let tmp = tempfile::tempdir().unwrap();
        let held = lock_blocking(); // a dump is being written elsewhere
        let err = MiniDumpCrashDumper::new()
            .write_dump(tmp.path())
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
        drop(held);
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
    }
}
