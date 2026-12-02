//! `ReplaceFileReplacer`: replace semantics, attribute preservation, lock behaviour, and use
//! through the core's retrying `write_atomic_with`.
#![cfg(windows)]

use std::fs::{self, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use platform_windows::file_replacer::ReplaceFileReplacer;
use redesk_core::atomic_file::{FileReplacer, write_atomic_with};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_HIDDEN, FILE_SHARE_READ, FILE_SHARE_WRITE, SetFileAttributesW,
};
use windows_core::HSTRING;

const ERROR_SHARING_VIOLATION: i32 = 32;

fn set_hidden(path: &Path) {
    let name = HSTRING::from(path.as_os_str());
    // SAFETY: valid NUL-terminated HSTRING for the call duration.
    unsafe { SetFileAttributesW(&name, FILE_ATTRIBUTE_HIDDEN) }.expect("set hidden");
}

#[test]
fn replaces_existing_target_and_removes_the_temp_file() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("new.tmp"), dir.path().join("a.toml"));
    fs::write(&to, "old").unwrap();
    fs::write(&from, "new").unwrap();
    ReplaceFileReplacer.replace(&from, &to).unwrap();
    assert_eq!(fs::read_to_string(&to).unwrap(), "new");
    assert!(!from.exists());
}

#[test]
fn moves_into_place_when_the_target_does_not_exist() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("new.tmp"), dir.path().join("fresh.toml"));
    fs::write(&from, "first").unwrap();
    ReplaceFileReplacer.replace(&from, &to).unwrap();
    assert_eq!(fs::read_to_string(&to).unwrap(), "first");
    assert!(!from.exists());
}

#[test]
fn target_attributes_survive_the_replace() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("new.tmp"), dir.path().join("a.toml"));
    fs::write(&to, "old").unwrap();
    set_hidden(&to);
    fs::write(&from, "new").unwrap();
    ReplaceFileReplacer.replace(&from, &to).unwrap();
    let attrs = fs::metadata(&to).unwrap().file_attributes();
    assert_ne!(attrs & FILE_ATTRIBUTE_HIDDEN.0, 0, "hidden attribute lost");
    assert_eq!(fs::read_to_string(&to).unwrap(), "new");
}

#[test]
fn fs_rename_would_not_keep_the_attribute_but_replace_does() {
    // Documents why this type exists: std rename takes the temp file's attributes.
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("n1.tmp"), dir.path().join("a.toml"));
    fs::write(&to, "old").unwrap();
    set_hidden(&to);
    fs::write(&from, "new").unwrap();
    fs::rename(&from, &to).unwrap();
    assert_eq!(
        fs::metadata(&to).unwrap().file_attributes() & FILE_ATTRIBUTE_HIDDEN.0,
        0
    );
}

#[test]
fn target_held_without_delete_sharing_fails_with_a_retryable_error() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("new.tmp"), dir.path().join("a.toml"));
    fs::write(&to, "old").unwrap();
    fs::write(&from, "new").unwrap();
    // Open without FILE_SHARE_DELETE: replacing (which deletes/renames the target) must fail.
    let _held = OpenOptions::new()
        .read(true)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
        .open(&to)
        .unwrap();
    let err = ReplaceFileReplacer.replace(&from, &to).unwrap_err();
    assert!(
        err.kind() == io::ErrorKind::PermissionDenied
            || err.raw_os_error() == Some(ERROR_SHARING_VIOLATION),
        "unexpected error: {err:?}"
    );
    assert_eq!(fs::read_to_string(&to).unwrap(), "old", "target untouched");
    assert!(from.exists(), "temp file kept for the caller's retry");
}

#[test]
fn write_atomic_with_uses_it_end_to_end_and_leaves_no_temp_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.toml");
    write_atomic_with(&ReplaceFileReplacer, &path, b"one").unwrap();
    write_atomic_with(&ReplaceFileReplacer, &path, b"two").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "two");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn a_locked_target_makes_write_atomic_with_retry_then_fail_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.toml");
    fs::write(&path, "old").unwrap();
    let _held = OpenOptions::new()
        .read(true)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
        .open(&path)
        .unwrap();
    let started = std::time::Instant::now();
    let err = write_atomic_with(&ReplaceFileReplacer, &path, b"new").unwrap_err();
    assert_eq!(err.code(), redesk_core::ErrorCode::Io);
    // 5 retries with 10..160 ms backoff = 310 ms minimum: proves the core retried.
    assert!(started.elapsed() >= std::time::Duration::from_millis(300));
    assert_eq!(fs::read_to_string(&path).unwrap(), "old");
    assert_eq!(
        fs::read_dir(dir.path()).unwrap().count(),
        1,
        "temp file cleaned up"
    );
}
