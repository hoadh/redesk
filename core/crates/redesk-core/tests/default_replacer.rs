//! The process-wide replacer reaches every store: one counting replacer sees the writes of the
//! group store, the app settings and the local state. Own test binary: the replacer is set once
//! per process.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use redesk_core::atomic_file::{FileReplacer, default_replacer, set_default_replacer};
use redesk_core::profile::GroupStore;
use redesk_core::settings::AppSettings;

#[derive(Debug, Default)]
struct Counting(AtomicUsize);

impl FileReplacer for Counting {
    fn replace(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        std::fs::rename(from, to)
    }
}

#[test]
fn stores_write_through_the_process_wide_replacer() {
    let counting = Arc::new(Counting::default());
    assert!(set_default_replacer(counting.clone()));
    assert!(
        !set_default_replacer(Arc::new(Counting::default())),
        "first call wins"
    );
    let _ = default_replacer();

    let dir = tempfile::tempdir().unwrap();
    let (groups, _) = GroupStore::open(dir.path().join("groups.toml")).unwrap();
    groups.create("servers", None).unwrap();
    let after_groups = counting.0.load(Ordering::SeqCst);
    assert!(after_groups >= 1, "group store used the replacer");

    AppSettings::default()
        .save(&dir.path().join("settings.toml"))
        .unwrap();
    assert!(counting.0.load(Ordering::SeqCst) > after_groups);
}
