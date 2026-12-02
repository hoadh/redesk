//! [`FileReplacer`] on `ReplaceFileW`: the new file takes over the target's attributes, ACL and
//! alternate streams, unlike `fs::rename`.
//!
//! * Target exists: `ReplaceFileW(target, temp, no backup, IGNORE_MERGE_ERRORS)`.
//! * Target missing (first write): `MoveFileExW(temp, target, REPLACE_EXISTING | WRITE_THROUGH)`.
//! * `ERROR_UNABLE_TO_MOVE_REPLACEMENT` (1176, "the replaced file no longer exists and the
//!   replacement still has its original name") and `_2` (1177, "the replaced file exists under a
//!   different name"): `ReplaceFileW` already removed / renamed the target, so reporting the error
//!   would make the caller delete the temp file and lose the data. Fall back to the move path; if
//!   that fails as well, keep a recovery copy next to the target before reporting the error.
//!
//! No retry here: `write_atomic_with` already retries sharing / lock violations (and
//! `PermissionDenied`) five times with backoff, so a second loop would only multiply waits.
//! Win32 errors are mapped to `io::Error::from_raw_os_error` so that classification works.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use redesk_core::atomic_file::FileReplacer;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    REPLACEFILE_IGNORE_MERGE_ERRORS, ReplaceFileW,
};
use windows_core::PCWSTR;

#[derive(Debug, Default, Clone, Copy)]
pub struct ReplaceFileReplacer;

/// `ReplaceFileW` partial-failure codes (winerror.h).
const ERROR_UNABLE_TO_MOVE_REPLACEMENT: i32 = 1176;
const ERROR_UNABLE_TO_MOVE_REPLACEMENT_2: i32 = 1177;

/// NUL-terminated UTF-16 for a Win32 path argument.
fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let mut v: Vec<u16> = path.as_os_str().encode_wide().collect();
    if v.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains a NUL character",
        ));
    }
    v.push(0);
    Ok(v)
}

fn to_io(e: &windows_core::Error) -> io::Error {
    // HRESULT_FROM_WIN32 keeps the code in the low 16 bits for Win32 facility errors.
    let code = e.code().0;
    if (code as u32 >> 16) == 0x8007 {
        io::Error::from_raw_os_error((code as u32 & 0xFFFF) as i32)
    } else {
        io::Error::other(e.to_string())
    }
}

fn is_missing_io(e: &io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(c) if c == ERROR_FILE_NOT_FOUND.0 as i32 || c == ERROR_PATH_NOT_FOUND.0 as i32
    )
}

/// The target was already removed or renamed away by a failed `ReplaceFileW`.
fn is_target_displaced(e: &io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(ERROR_UNABLE_TO_MOVE_REPLACEMENT | ERROR_UNABLE_TO_MOVE_REPLACEMENT_2)
    )
}

/// The Win32 primitives, injectable so the error branches are testable (the OS cannot be made
/// to fail in exactly that manner on demand).
trait Primitives {
    fn target_exists(&self, to: &Path) -> bool;
    fn replace_file(&self, from: &[u16], to: &[u16]) -> io::Result<()>;
    fn move_file(&self, from: &[u16], to: &[u16]) -> io::Result<()>;
    /// Last-resort copy of the new content (see [`recovery_path`]).
    fn copy(&self, from: &Path, to: &Path) -> io::Result<u64>;
}

struct Win32;

impl Primitives for Win32 {
    fn target_exists(&self, to: &Path) -> bool {
        to.exists()
    }

    fn replace_file(&self, from: &[u16], to: &[u16]) -> io::Result<()> {
        // SAFETY: both buffers are NUL-terminated (`wide`) and outlive the call; no backup file,
        // no reserved/exclude pointers.
        unsafe {
            ReplaceFileW(
                PCWSTR(to.as_ptr()),
                PCWSTR(from.as_ptr()),
                PCWSTR::null(),
                REPLACEFILE_IGNORE_MERGE_ERRORS,
                None,
                None,
            )
        }
        .map_err(|e| to_io(&e))
    }

    fn move_file(&self, from: &[u16], to: &[u16]) -> io::Result<()> {
        // SAFETY: both buffers are NUL-terminated (`wide`) and outlive the call.
        unsafe {
            MoveFileExW(
                PCWSTR(from.as_ptr()),
                PCWSTR(to.as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        }
        .map_err(|e| to_io(&e))
    }

    fn copy(&self, from: &Path, to: &Path) -> io::Result<u64> {
        std::fs::copy(from, to)
    }
}

/// `{target}.recovered`: where the new content is parked if both replace paths failed after the
/// target was already displaced.
fn recovery_path(to: &Path) -> PathBuf {
    let mut name = to.as_os_str().to_owned();
    name.push(".recovered");
    PathBuf::from(name)
}

fn replace_with(ops: &dyn Primitives, from: &Path, to: &Path) -> io::Result<()> {
    let (from_w, to_w) = (wide(from)?, wide(to)?);
    let mut displaced = false;
    if ops.target_exists(to) {
        match ops.replace_file(&from_w, &to_w) {
            Ok(()) => return Ok(()),
            // The target vanished between the check and the call: take the move path.
            Err(e) if is_missing_io(&e) => {}
            Err(e) if is_target_displaced(&e) => {
                tracing::warn!(
                    error = %e,
                    "ReplaceFileW left the target displaced; moving the new file into place"
                );
                displaced = true;
            }
            Err(e) => return Err(e),
        }
    }
    match ops.move_file(&from_w, &to_w) {
        Ok(()) => Ok(()),
        Err(e) if displaced => {
            // The caller deletes `from` on error and the target is gone: park the new content.
            let recovery = recovery_path(to);
            match ops.copy(from, &recovery) {
                Ok(_) => tracing::error!(
                    path = %recovery.display(),
                    "move after a displaced ReplaceFileW failed; new content kept in a recovery file"
                ),
                Err(copy_err) => tracing::error!(error = %copy_err, "recovery copy failed as well"),
            }
            Err(e)
        }
        Err(e) => Err(e),
    }
}

impl FileReplacer for ReplaceFileReplacer {
    fn replace(&self, from: &Path, to: &Path) -> io::Result<()> {
        replace_with(&Win32, from, to)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::fs;

    use super::*;

    /// Simulates `ReplaceFileW` failing mid-way with `code`, in the state the docs describe.
    struct Displacing {
        code: i32,
        move_fails: bool,
        copies: RefCell<Vec<PathBuf>>,
        moved: Cell<bool>,
    }

    impl Displacing {
        fn new(code: i32, move_fails: bool) -> Self {
            Self {
                code,
                move_fails,
                copies: RefCell::default(),
                moved: Cell::new(false),
            }
        }
    }

    impl Primitives for Displacing {
        fn target_exists(&self, _: &Path) -> bool {
            true
        }

        fn replace_file(&self, from: &[u16], to: &[u16]) -> io::Result<()> {
            let (from, to) = (unwide(from), unwide(to));
            if self.code == ERROR_UNABLE_TO_MOVE_REPLACEMENT {
                fs::remove_file(&to).unwrap(); // replaced file no longer exists
            } else {
                // replaced file still exists under a different name
                fs::rename(&to, to.with_extension("displaced")).unwrap();
            }
            assert!(from.exists(), "replacement keeps its original name");
            Err(io::Error::from_raw_os_error(self.code))
        }

        fn move_file(&self, from: &[u16], to: &[u16]) -> io::Result<()> {
            if self.move_fails {
                return Err(io::Error::from_raw_os_error(5));
            }
            self.moved.set(true);
            Win32.move_file(from, to)
        }

        fn copy(&self, from: &Path, to: &Path) -> io::Result<u64> {
            self.copies.borrow_mut().push(to.to_path_buf());
            fs::copy(from, to)
        }
    }

    fn unwide(w: &[u16]) -> PathBuf {
        PathBuf::from(String::from_utf16(&w[..w.len() - 1]).unwrap())
    }

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("new.tmp"), dir.path().join("a.toml"));
        fs::write(&to, "old").unwrap();
        fs::write(&from, "new").unwrap();
        (dir, from, to)
    }

    #[test]
    fn codes_1176_and_1177_fall_back_to_the_move_and_the_target_is_never_lost() {
        for code in [
            ERROR_UNABLE_TO_MOVE_REPLACEMENT,
            ERROR_UNABLE_TO_MOVE_REPLACEMENT_2,
        ] {
            let (_dir, from, to) = fixture();
            let ops = Displacing::new(code, false);
            replace_with(&ops, &from, &to).unwrap_or_else(|e| panic!("code {code}: {e}"));
            assert!(ops.moved.get());
            assert_eq!(fs::read_to_string(&to).unwrap(), "new", "code {code}");
            assert!(!from.exists());
            assert!(ops.copies.borrow().is_empty(), "no recovery copy needed");
        }
    }

    #[test]
    fn when_the_fallback_fails_too_the_new_content_is_parked_in_a_recovery_file() {
        for code in [
            ERROR_UNABLE_TO_MOVE_REPLACEMENT,
            ERROR_UNABLE_TO_MOVE_REPLACEMENT_2,
        ] {
            let (_dir, from, to) = fixture();
            let ops = Displacing::new(code, true);
            let err = replace_with(&ops, &from, &to).unwrap_err();
            assert_eq!(err.raw_os_error(), Some(5), "the move error is reported");
            let recovery = recovery_path(&to);
            assert_eq!(
                ops.copies.borrow().as_slice(),
                std::slice::from_ref(&recovery)
            );
            assert_eq!(fs::read_to_string(recovery).unwrap(), "new");
        }
    }

    #[test]
    fn other_replace_errors_are_reported_untouched_and_never_trigger_the_fallback() {
        struct Sharing(Cell<bool>);
        impl Primitives for Sharing {
            fn target_exists(&self, _: &Path) -> bool {
                true
            }
            fn replace_file(&self, _: &[u16], _: &[u16]) -> io::Result<()> {
                Err(io::Error::from_raw_os_error(32))
            }
            fn move_file(&self, _: &[u16], _: &[u16]) -> io::Result<()> {
                self.0.set(true);
                Ok(())
            }
            fn copy(&self, _: &Path, _: &Path) -> io::Result<u64> {
                Ok(0)
            }
        }
        let ops = Sharing(Cell::new(false));
        let err = replace_with(&ops, Path::new("x.tmp"), Path::new("x")).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(32));
        assert!(
            !ops.0.get(),
            "a sharing violation must leave the target alone"
        );
    }

    #[test]
    fn io_error_classification() {
        assert!(is_target_displaced(&io::Error::from_raw_os_error(1176)));
        assert!(is_target_displaced(&io::Error::from_raw_os_error(1177)));
        assert!(!is_target_displaced(&io::Error::from_raw_os_error(1175)));
        assert!(is_missing_io(&io::Error::from_raw_os_error(2)));
        assert!(is_missing_io(&io::Error::from_raw_os_error(3)));
        assert!(!is_missing_io(&io::Error::from_raw_os_error(32)));
    }
}
