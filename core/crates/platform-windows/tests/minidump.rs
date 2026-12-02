//! `MiniDumpCrashDumper` writes a real dump of this process.
//!
//! `MiniDumpWriteDump` of the current process suspends every other thread, so a dump taken while a
//! sibling test thread is inside the allocator can hang. The tests therefore run one at a time
//! (`SERIAL`): the others sit in a mutex wait, which holds no allocator lock.
#![cfg(windows)]

use std::fs;
use std::sync::{Mutex, MutexGuard};

use platform_windows::minidump::MiniDumpCrashDumper;
use redesk_core::logging::CrashDumper;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|p| p.into_inner())
}

const MARKER: &[u8] = b"REDESK-HEAP-SECRET-MARKER-0123456789";

#[test]
fn writes_a_file_with_the_mdmp_signature() {
    let _s = serial();
    let dir = tempfile::tempdir().unwrap();
    let path = MiniDumpCrashDumper::new().write_to(dir.path()).unwrap();
    let bytes = fs::read(&path).unwrap();
    assert!(
        bytes.len() > 1024,
        "dump suspiciously small: {}",
        bytes.len()
    );
    assert_eq!(&bytes[..4], b"MDMP");
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        name.starts_with("redesk-") && name.ends_with(".dmp"),
        "{name}"
    );
}

#[test]
fn trait_entry_creates_the_directory_and_keeps_only_the_newest_five() {
    let _s = serial();
    let root = tempfile::tempdir().unwrap();
    let dumps = root.path().join("nested").join("dumps");
    let dumper = MiniDumpCrashDumper::new();
    for _ in 0..7 {
        dumper.write_dump(&dumps).unwrap();
    }
    let count = fs::read_dir(&dumps).unwrap().count();
    assert_eq!(count, 5);
}

#[test]
fn a_dump_is_not_a_full_memory_dump() {
    let _s = serial();
    // The test process holds a unique marker on the heap; a MiniDumpNormal dump must not copy it.
    let heap: Vec<u8> = MARKER
        .iter()
        .copied()
        .cycle()
        .take(8 * 1024 * 1024)
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let path = MiniDumpCrashDumper::new().write_to(dir.path()).unwrap();
    let bytes = fs::read(&path).unwrap();
    assert!(
        (bytes.len() as u64) < (heap.len() as u64) / 2,
        "dump of {} bytes is too large for a minimal dump",
        bytes.len()
    );
    // The privacy claim itself: no heap content, not even one marker occurrence.
    assert!(
        !bytes.windows(MARKER.len()).any(|w| w == MARKER),
        "heap marker found in the dump"
    );
    std::hint::black_box(&heap);
}

#[test]
fn callers_on_several_threads_are_serialized_and_all_get_a_dump() {
    let _s = serial();
    let dir = tempfile::tempdir().unwrap();
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let dir = dir.path().to_path_buf();
            std::thread::spawn(move || MiniDumpCrashDumper::with_keep(10).write_to(&dir))
        })
        .collect();
    // The spawned writers contend on the dump lock; none of them may fail.
    for h in handles {
        h.join().unwrap().unwrap();
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 4);
}
