//! ProfileStore, GroupStore and batch-migration behavior against real directories.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use redesk_core::atomic_file::FileReplacer;
use redesk_core::paths::AppPaths;
use redesk_core::profile::schema::{
    MigrationStep, migrate_profiles, migrate_profiles_hooked, recover,
};
use redesk_core::profile::{
    GroupFilter, GroupStore, Profile, ProfileChange, ProfileQuery, ProfileStore, Protocol,
};
use redesk_core::{ErrorCode, ids::GroupId};

fn open(dir: &Path) -> ProfileStore {
    let (store, report) = ProfileStore::open(dir).unwrap();
    assert!(report.issues.is_empty(), "{:?}", report.issues);
    store
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn crud_duplicate_and_persistence() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    let store = open(&dir);

    let mut p = Profile::new("  Office  ", Protocol::Rdp, " 10.0.0.5 ");
    p.created = 0;
    let saved = store.save(p).unwrap();
    assert_eq!(
        (saved.name.as_str(), saved.host.as_str()),
        ("Office", "10.0.0.5")
    );
    assert!(saved.created > 0 && saved.modified >= saved.created);
    assert_eq!(store.get(saved.id).unwrap(), saved);

    // Edit: created is kept from the stored copy even if the caller tampers with it.
    let mut edit = saved.clone();
    edit.created = 5;
    edit.port = 3390;
    let edited = store.save(edit).unwrap();
    assert_eq!(edited.created, saved.created);

    let copy = store.duplicate(saved.id).unwrap();
    assert_ne!(copy.id, saved.id);
    assert_eq!(copy.name, "Office (copy)");
    assert_eq!(copy.port, 3390);
    assert_eq!(store.len(), 2);

    // Survives a restart.
    let reopened = open(&dir);
    assert_eq!(reopened.list(), store.list());

    let removed = store.delete(saved.id).unwrap();
    assert_eq!(removed.id, saved.id);
    assert!(store.get(saved.id).is_none());
    assert!(!dir.join(format!("{}.toml", saved.id)).exists());
    assert_eq!(
        store.delete(saved.id).unwrap_err().code(),
        ErrorCode::NotFound
    );
}

#[test]
fn invalid_profile_is_rejected_and_nothing_is_written() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    let store = open(&dir);
    let mut p = Profile::new("x", Protocol::Vnc, "bad host");
    assert_eq!(
        store.save(p.clone()).unwrap_err().code(),
        ErrorCode::InvalidInput
    );
    p.host = "ok".into();
    p.port = 0;
    assert_eq!(store.save(p).unwrap_err().code(), ErrorCode::InvalidInput);
    assert!(store.is_empty());
    assert!(names(&dir).is_empty());
}

#[test]
fn search_by_text_group_protocol_and_tag() {
    let tmp = tempfile::tempdir().unwrap();
    let store = open(&tmp.path().join("profiles"));
    let group = GroupId::new();
    let mut a = Profile::new("Web server", Protocol::Ssh, "web01.corp.example");
    a.tags = vec!["prod".into(), "Linux".into()];
    a.group = Some(group);
    let mut b = Profile::new("Desktop", Protocol::Rdp, "pc-17");
    b.username = "alice".into();
    let c = Profile::new("alpha", Protocol::Vnc, "10.1.1.1");
    for p in [a, b, c] {
        store.save(p).unwrap();
    }

    let q = |text: &str| ProfileQuery {
        text: Some(text.into()),
        ..Default::default()
    };
    assert_eq!(store.search(&q("WEB corp")).len(), 1);
    assert_eq!(store.search(&q("alice")).len(), 1);
    assert_eq!(store.search(&q("linux")).len(), 1);
    assert_eq!(store.search(&q("nomatch")).len(), 0);
    let in_group = ProfileQuery {
        group: GroupFilter::Group(group),
        ..Default::default()
    };
    assert_eq!(store.search(&in_group)[0].name, "Web server");
    let root = ProfileQuery {
        group: GroupFilter::Root,
        ..Default::default()
    };
    assert_eq!(store.search(&root).len(), 2);
    let rdp = ProfileQuery {
        protocol: Some(Protocol::Rdp),
        ..Default::default()
    };
    assert_eq!(store.search(&rdp)[0].name, "Desktop");
    let tag = ProfileQuery {
        tag: Some("PROD".into()),
        ..Default::default()
    };
    assert_eq!(store.search(&tag).len(), 1);
    // Sorted case-insensitively by name.
    let order: Vec<_> = store.list().into_iter().map(|p| p.name).collect();
    assert_eq!(order, ["alpha", "Desktop", "Web server"]);
}

#[test]
fn corrupt_files_are_quarantined_and_reported_never_fatal() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    let store = open(&dir);
    let good = store
        .save(Profile::new("good", Protocol::Rdp, "h"))
        .unwrap();
    drop(store);

    let other = Profile::new("misnamed", Protocol::Rdp, "h");
    fs::write(dir.join("broken.toml"), "id = [[[ not toml").unwrap();
    fs::write(dir.join("binary.toml"), [0xff, 0xfe, 0x00, 0x01]).unwrap();
    fs::write(
        dir.join(format!("{}.toml", ProfileIdLike::fresh())),
        other.to_toml_string().unwrap(),
    )
    .unwrap();
    fs::write(dir.join("notes.txt"), "ignored").unwrap();

    let (store, report) = ProfileStore::open(&dir).unwrap();
    assert_eq!(report.loaded, 1);
    assert_eq!(report.issues.len(), 3, "{:?}", report.issues);
    assert!(
        report
            .issues
            .iter()
            .all(|i| i.quarantined_to.as_ref().is_some_and(|p| p.exists()))
    );
    assert!(store.get(good.id).is_some());
    let left = names(&dir);
    assert!(left.contains(&"notes.txt".to_owned()) && left.contains(&"quarantine".to_owned()));
    assert!(!left.contains(&"broken.toml".to_owned()));
    assert_eq!(names(&dir.join("quarantine")).len(), 3);

    // Second open is clean: the bad files are gone from the scan path.
    let (_, again) = ProfileStore::open(&dir).unwrap();
    assert!(again.issues.is_empty() && again.loaded == 1);
}

/// Random lowercase uuid string for file names that do not match their content.
struct ProfileIdLike;
impl ProfileIdLike {
    fn fresh() -> String {
        redesk_core::ids::ProfileId::new().to_string()
    }
}

#[test]
fn atomic_write_leaves_no_temp_files_and_stale_ones_are_swept() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    let store = open(&dir);
    let mut p = store.save(Profile::new("a", Protocol::Ssh, "h")).unwrap();
    for i in 0..20 {
        p.port = 100 + i;
        p = store.save(p).unwrap();
    }
    assert_eq!(names(&dir), vec![format!("{}.toml", p.id)]);

    fs::write(dir.join(".dead.toml.1234.tmp"), "half").unwrap();
    let (_, report) = ProfileStore::open(&dir).unwrap();
    assert_eq!(report.loaded, 1);
    assert_eq!(names(&dir), vec![format!("{}.toml", p.id)]);
}

#[derive(Debug)]
struct FailingReplacer;
impl FileReplacer for FailingReplacer {
    fn replace(&self, _: &Path, _: &Path) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::NotFound))
    }
}

#[test]
fn failed_write_changes_neither_disk_nor_memory() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    let (store, _) = ProfileStore::open_with(&dir, Arc::new(FailingReplacer)).unwrap();
    let err = store
        .save(Profile::new("a", Protocol::Rdp, "h"))
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::Io);
    assert!(store.is_empty());
    assert!(names(&dir).is_empty());
}

#[test]
fn unknown_fields_survive_store_save_on_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    let store = open(&dir);
    let p = store.save(Profile::new("a", Protocol::Vnc, "h")).unwrap();
    drop(store);

    let path = dir.join(format!("{}.toml", p.id));
    let mut text = fs::read_to_string(&path).unwrap();
    text = format!("future_top = \"keep\"\n{text}\n[future_table]\nk = 1\n");
    text = text.replace("[vnc]", "[vnc]\nfuture_nested = 42");
    fs::write(&path, text).unwrap();

    let store = open(&dir);
    let mut loaded = store.get(p.id).unwrap();
    loaded.name = "renamed".into();
    store.save(loaded).unwrap();

    let table: toml::Table = fs::read_to_string(&path).unwrap().parse().unwrap();
    assert_eq!(table["future_top"].as_str(), Some("keep"));
    assert_eq!(table["future_table"]["k"].as_integer(), Some(1));
    assert_eq!(table["vnc"]["future_nested"].as_integer(), Some(42));
    assert_eq!(table["name"].as_str(), Some("renamed"));
}

#[test]
fn tunnel_references_are_protected() {
    let tmp = tempfile::tempdir().unwrap();
    let store = open(&tmp.path().join("profiles"));
    let jump = store
        .save(Profile::new("jump", Protocol::Ssh, "bastion"))
        .unwrap();
    let mut rdp = Profile::new("db", Protocol::Rdp, "10.0.0.9");
    rdp.tunnel = Some(jump.id);
    let rdp = store.save(rdp).unwrap();

    assert_eq!(
        store.delete(jump.id).unwrap_err().code(),
        ErrorCode::Conflict
    );
    let mut retyped = jump.clone();
    retyped.protocol = Protocol::Rdp;
    assert_eq!(store.save(retyped).unwrap_err().code(), ErrorCode::Conflict);

    let mut free = rdp.clone();
    free.tunnel = None;
    store.save(free).unwrap();
    store.delete(jump.id).unwrap();
}

#[test]
fn listeners_hear_about_changes_outside_the_lock() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(open(&tmp.path().join("profiles")));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (s2, seen2) = (store.clone(), seen.clone());
    store.subscribe(move |c| {
        // Re-entrant read must not deadlock.
        let _ = s2.len();
        seen2.lock().unwrap().push(*c);
    });
    let p = store.save(Profile::new("a", Protocol::Rdp, "h")).unwrap();
    store.delete(p.id).unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        [ProfileChange::Saved(p.id), ProfileChange::Deleted(p.id)]
    );
}

#[test]
fn concurrent_saves_are_all_persisted() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    let store = Arc::new(open(&dir));
    let handles: Vec<_> = (0..8)
        .map(|t| {
            let store = store.clone();
            std::thread::spawn(move || {
                for i in 0..10 {
                    store
                        .save(Profile::new(format!("t{t}-{i}"), Protocol::Rdp, "h"))
                        .unwrap();
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(store.len(), 80);
    assert_eq!(open(&dir).len(), 80);
}

#[test]
fn groups_nest_reject_cycles_and_delete_moves_profiles_to_root() {
    let tmp = tempfile::tempdir().unwrap();
    let store = open(&tmp.path().join("profiles"));
    let groups_path = tmp.path().join("groups.toml");
    let (groups, warn) = GroupStore::open(&groups_path).unwrap();
    assert!(warn.is_none() && groups.list().is_empty());

    let lab = groups.create("Lab", None).unwrap();
    let rack = groups.create("Rack 1", Some(lab.id)).unwrap();
    assert_eq!(
        groups.create("", None).unwrap_err().code(),
        ErrorCode::InvalidInput
    );
    assert_eq!(
        groups.set_parent(lab.id, Some(rack.id)).unwrap_err().code(),
        ErrorCode::InvalidInput
    );
    assert_eq!(
        groups.create("x", Some(GroupId::new())).unwrap_err().code(),
        ErrorCode::InvalidInput
    );
    groups.rename(rack.id, "Rack A").unwrap();

    let mut p = Profile::new("srv", Protocol::Ssh, "h");
    p.group = Some(lab.id);
    let p = store.save(p).unwrap();

    groups.delete(lab.id, &store).unwrap();
    assert_eq!(store.get(p.id).unwrap().group, None);
    let remaining = groups.list();
    assert_eq!(remaining.len(), 1);
    assert_eq!(
        (remaining[0].name.as_str(), remaining[0].parent),
        ("Rack A", None)
    );

    let (reloaded, _) = GroupStore::open(&groups_path).unwrap();
    assert_eq!(reloaded.list(), remaining);
    assert_eq!(
        groups.delete(lab.id, &store).unwrap_err().code(),
        ErrorCode::NotFound
    );
}

#[test]
fn thousand_profiles_load_quickly() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    fs::create_dir_all(&dir).unwrap();
    for i in 0..1000 {
        let mut p = Profile::new(
            format!("host-{i}"),
            Protocol::Rdp,
            format!("10.0.{}.{}", i / 256, i % 256),
        );
        p.tags = vec!["bulk".into()];
        fs::write(
            dir.join(format!("{}.toml", p.id)),
            p.to_toml_string().unwrap(),
        )
        .unwrap();
    }
    let start = Instant::now();
    let (store, report) = ProfileStore::open(&dir).unwrap();
    let elapsed = start.elapsed();
    eprintln!("loaded 1000 profiles in {elapsed:?} (target < 200 ms in release)");
    assert_eq!((report.loaded, store.len()), (1000, 1000));
    // Debug builds on a loaded or shared machine (hosted CI, antivirus) took 2.4 s once; the
    // product target (< 200 ms) is a release-build number, so release keeps a tight budget.
    let budget = if cfg!(debug_assertions) { 10.0 } else { 1.0 };
    assert!(elapsed.as_secs_f64() < budget, "load took {elapsed:?}");
}

// ---- batch migration (directory swap) ----

const OLD_COUNT: usize = 5;

fn seed(root: &Path) -> PathBuf {
    seed_at(&root.join("profiles"))
}

fn seed_at(dir: &Path) -> PathBuf {
    let dir = dir.to_path_buf();
    let (store, _) = ProfileStore::open(&dir).unwrap();
    for i in 0..OLD_COUNT {
        store
            .save(Profile::new(format!("p{i}"), Protocol::Rdp, "h"))
            .unwrap();
    }
    // A quarantined file must travel with the swap.
    fs::create_dir_all(dir.join("quarantine")).unwrap();
    fs::write(dir.join("quarantine").join("old.bad"), "kept").unwrap();
    dir
}

fn transform(mut t: toml::Table) -> redesk_core::Result<toml::Table> {
    t.insert("migrated".into(), toml::Value::Boolean(true));
    Ok(t)
}

/// `Some(true)` = every profile migrated, `Some(false)` = none, `None` = mixed (a bug).
fn migration_state(store: &ProfileStore) -> Option<bool> {
    let migrated = store
        .list()
        .iter()
        .filter(|p| p.extra.contains_key("migrated"))
        .count();
    match migrated {
        0 => Some(false),
        n if n == store.len() => Some(true),
        _ => None,
    }
}

#[test]
fn migration_happy_path_keeps_backup_and_quarantine() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = seed(tmp.path());
    let report = migrate_profiles(&dir, &transform).unwrap();
    assert_eq!(report.migrated, OLD_COUNT);
    assert!(report.backup.join("quarantine").join("old.bad").exists());

    let store = open(&dir);
    assert_eq!(store.len(), OLD_COUNT);
    assert_eq!(migration_state(&store), Some(true));
    assert!(dir.join("quarantine").join("old.bad").exists());
    let siblings = names(tmp.path());
    assert_eq!(siblings.len(), 2, "{siblings:?}"); // profiles + one backup, no leftovers
}

#[test]
fn migration_transform_error_changes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = seed(tmp.path());
    let before = open(&dir).list();
    let err = migrate_profiles(&dir, &|_| Err(redesk_core::RedeskError::internal("boom")));
    assert!(err.is_err());
    assert_eq!(open(&dir).list(), before);
    assert_eq!(names(tmp.path()), vec!["profiles"]);
}

#[test]
fn migration_survives_a_crash_at_every_step() {
    // Dry run to learn how many hook points there are.
    let calls = AtomicUsize::new(0);
    {
        let tmp = tempfile::tempdir().unwrap();
        let dir = seed(tmp.path());
        migrate_profiles_hooked(&dir, &transform, &mut |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap();
    }
    let total = calls.load(Ordering::SeqCst);
    assert_eq!(total, OLD_COUNT + 4); // N writes + mark, backup, promote, remove marker

    for crash_at in 0..total {
        let tmp = tempfile::tempdir().unwrap();
        let dir = seed(tmp.path());
        let originals = open(&dir).list();

        let mut seen = Vec::new();
        let mut n = 0;
        let result = migrate_profiles_hooked(&dir, &transform, &mut |step| {
            seen.push(step);
            n += 1;
            if n - 1 == crash_at {
                Err(io::Error::other("simulated crash"))
            } else {
                Ok(())
            }
        });
        assert!(result.is_err(), "crash {crash_at} must surface as an error");
        let crashed_at = *seen.last().unwrap();

        // "Restart": open() runs recovery. No data loss, never a mixed state.
        let store = open(&dir);
        assert_eq!(
            store.len(),
            OLD_COUNT,
            "crash at {crash_at} ({crashed_at:?}): lost profiles"
        );
        let state = migration_state(&store);
        assert!(
            state.is_some(),
            "crash at {crash_at} ({crashed_at:?}): mixed old/new profiles"
        );
        // Before the swap starts, the old set must be intact; after promotion, the new set.
        match crashed_at {
            MigrationStep::WriteFile(_)
            | MigrationStep::MarkComplete
            | MigrationStep::BackupOld => {
                assert_eq!(state, Some(false), "crash at {crashed_at:?}");
                assert_eq!(store.list(), originals);
            }
            MigrationStep::PromoteNew | MigrationStep::RemoveMarker => {
                assert_eq!(state, Some(true), "crash at {crashed_at:?}");
            }
        }
        assert!(
            dir.join("quarantine").join("old.bad").exists(),
            "crash at {crashed_at:?}"
        );
        assert!(!dir.join(".complete").exists());
        assert!(!tmp.path().join("profiles.new").exists());

        // Recovery is idempotent and the migration can simply be run again.
        recover(&dir).unwrap();
        migrate_profiles(&dir, &transform).unwrap();
        let store = open(&dir);
        assert_eq!(store.len(), OLD_COUNT);
        assert_eq!(
            migration_state(&store),
            Some(true),
            "rerun after crash {crash_at}"
        );
    }
}

/// H1 regression: the real startup order is `AppPaths::ensure_dirs()` and then
/// `ProfileStore::open()`. A crash at any step must lose nothing, whichever way the caller
/// prepares the directory (ensure_dirs, or a stray empty `profiles\` created before recovery).
#[test]
fn migration_crash_survives_real_startup_order() {
    #[derive(Clone, Copy, Debug)]
    enum Startup {
        EnsureDirs,
        EmptyProfilesDirFirst,
    }
    let total = OLD_COUNT + 4;
    for startup in [Startup::EnsureDirs, Startup::EmptyProfilesDirFirst] {
        for crash_at in 0..total {
            let tmp = tempfile::tempdir().unwrap();
            let paths = AppPaths::from_base_dirs(tmp.path().join("r"), tmp.path().join("l"));
            let dir = paths.profiles_dir();
            fs::create_dir_all(dir.parent().unwrap()).unwrap();
            seed_at(&dir);
            let originals = open(&dir).list();

            let mut n = 0;
            let mut crashed_at = None;
            let result = migrate_profiles_hooked(&dir, &transform, &mut |step| {
                n += 1;
                if n - 1 == crash_at {
                    crashed_at = Some(step);
                    Err(io::Error::other("simulated crash"))
                } else {
                    Ok(())
                }
            });
            assert!(result.is_err());
            let crashed_at = crashed_at.unwrap();

            // Restart in the production order.
            match startup {
                Startup::EnsureDirs => paths.ensure_dirs().unwrap(),
                Startup::EmptyProfilesDirFirst => fs::create_dir_all(&dir).unwrap(),
            }
            let store = open(&dir);
            let ctx = format!("{startup:?} crash at {crash_at} ({crashed_at:?})");
            assert_eq!(store.len(), OLD_COUNT, "{ctx}: lost profiles");
            let state = migration_state(&store);
            assert!(state.is_some(), "{ctx}: mixed old/new profiles");
            match crashed_at {
                MigrationStep::WriteFile(_)
                | MigrationStep::MarkComplete
                | MigrationStep::BackupOld => {
                    assert_eq!(state, Some(false), "{ctx}");
                    assert_eq!(store.list(), originals, "{ctx}");
                }
                MigrationStep::PromoteNew | MigrationStep::RemoveMarker => {
                    assert_eq!(state, Some(true), "{ctx}");
                }
            }
            let parent = dir.parent().unwrap();
            assert!(!parent.join("profiles.new").exists(), "{ctx}");
            assert!(!parent.join("profiles.migrating").exists(), "{ctx}");
            assert!(!dir.join(".complete").exists(), "{ctx}");
        }
    }
}

/// A `profiles\` recreated with new content after the backup rename is kept (moved aside),
/// never deleted, while the complete new set is promoted.
#[test]
fn recreated_non_empty_profiles_is_preserved_when_promoting() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = seed(tmp.path());
    let result = migrate_profiles_hooked(&dir, &transform, &mut |step| {
        if step == MigrationStep::PromoteNew {
            Err(io::Error::other("crash"))
        } else {
            Ok(())
        }
    });
    assert!(result.is_err());
    // Something wrote a profile into a fresh profiles\ before recovery.
    fs::create_dir_all(&dir).unwrap();
    let stray = Profile::new("stray", Protocol::Vnc, "h");
    fs::write(
        dir.join(format!("{}.toml", stray.id)),
        stray.to_toml_string().unwrap(),
    )
    .unwrap();

    let store = open(&dir);
    assert_eq!(store.len(), OLD_COUNT);
    assert_eq!(migration_state(&store), Some(true));
    let kept = names(tmp.path())
        .into_iter()
        .filter(|n| n.starts_with("profiles.bak-"))
        .map(|n| tmp.path().join(n))
        .any(|b| b.join(format!("{}.toml", stray.id)).is_file());
    assert!(kept, "stray profile must survive in a backup directory");
}

/// M6: files written by a newer build must stay in the roaming directory untouched.
#[test]
fn newer_format_files_are_skipped_but_never_moved_or_rewritten() {
    use redesk_core::profile::LoadIssueKind;

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    fs::create_dir_all(&dir).unwrap();

    let write = |name: &str, body: String| {
        let path = dir.join(name);
        fs::write(&path, &body).unwrap();
        (path, body)
    };
    let id_a = redesk_core::ids::ProfileId::new();
    let id_b = redesk_core::ids::ProfileId::new();
    let id_c = redesk_core::ids::ProfileId::new();
    // Newer schema_version with a field type this build cannot read.
    let newer = write(
        &format!("{id_a}.toml"),
        format!(
            "id = \"{id_a}\"\nschema_version = 99\nname = 7\nprotocol = [1]\nhost = \"h\"\nport = 1\n"
        ),
    );
    // Same schema version, unknown enum value (e.g. a new protocol).
    let unknown_enum = write(
        &format!("{id_b}.toml"),
        format!("id = \"{id_b}\"\nname = \"n\"\nprotocol = \"spice\"\nhost = \"h\"\nport = 1\n"),
    );
    // Truly broken: quarantined as before.
    let broken = write(&format!("{id_c}.toml"), "id = [[[".to_owned());

    let (store, report) = ProfileStore::open(&dir).unwrap();
    assert_eq!(store.len(), 0);
    let kind_of = |file: &str| {
        report
            .issues
            .iter()
            .find(|i| i.file_name == file)
            .unwrap_or_else(|| panic!("no issue for {file}: {:?}", report.issues))
    };
    for (path, body) in [&newer, &unknown_enum] {
        let issue = kind_of(path.file_name().unwrap().to_str().unwrap());
        assert_eq!(issue.kind, LoadIssueKind::UnsupportedNewer);
        assert!(issue.quarantined_to.is_none());
        assert_eq!(&fs::read_to_string(path).unwrap(), body, "left untouched");
    }
    let issue = kind_of(broken.0.file_name().unwrap().to_str().unwrap());
    assert_eq!(issue.kind, LoadIssueKind::Corrupt);
    assert!(issue.quarantined_to.as_ref().is_some_and(|p| p.exists()));
    assert!(!broken.0.exists());

    // A second start behaves the same and the newer files are still there.
    let (_again, report2) = ProfileStore::open(&dir).unwrap();
    assert_eq!(report2.issues.len(), 2);
    assert!(newer.0.exists() && unknown_enum.0.exists());
}
