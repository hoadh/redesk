//! Schema rules and batch migration.
//!
//! # Additive-only rules
//! * New fields are optional (or `#[serde(default)]`); existing fields are never renamed, retyped
//!   or removed, and enum variants are never added to an existing enum field (add a new field).
//! * Older builds read **and write** newer files: unknown keys live in `extra` tables and are
//!   written back unchanged; `schema_version`/`schema_origin` are kept as read.
//! * A breaking change is a new file kind plus [`migrate_profiles`].
//!
//! # Batch migration (directory swap)
//! 1. write every transformed profile into `profiles.new\` and drop a `.complete` marker,
//! 2. write the journal `profiles.migrating` (names the backup directory),
//! 3. rename `profiles\` to `profiles.bak-{ts}\`,
//! 4. rename `profiles.new\` to `profiles\`, remove the marker and the journal.
//!
//! The backup is kept. [`recover`] repairs whatever state a crash left behind, using the marker to
//! tell a finished `profiles.new` from a half-written one. No step overwrites data in place.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::model::unix_now;
use crate::atomic_file::{display_name, retry_io};
use crate::error::{RedeskError, Result};

pub const CURRENT_SCHEMA_VERSION: u32 = 1;
/// Fork identifier written into every profile (`redesk-mac` for the macOS port).
pub const SCHEMA_ORIGIN: &str = "redesk-win";

const MARKER: &str = ".complete";
const QUARANTINE_DIR: &str = "quarantine";

/// Points where [`migrate_profiles_hooked`] calls its hook, *before* performing the action.
/// A hook returning `Err` simulates a crash at that point (the function stops without cleanup).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationStep {
    WriteFile(usize),
    MarkComplete,
    BackupOld,
    PromoteNew,
    RemoveMarker,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    pub migrated: usize,
    pub backup: PathBuf,
}

fn sibling(dir: &Path, suffix: &str) -> PathBuf {
    let mut name = dir
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(suffix);
    dir.with_file_name(name)
}

fn io_err(op: &str, e: &io::Error) -> RedeskError {
    RedeskError::io(op, e)
}

fn backups(dir: &Path) -> Vec<PathBuf> {
    let Some(parent) = dir.parent() else {
        return Vec::new();
    };
    let prefix = format!("{}.bak-", display_name(dir));
    let mut found: Vec<PathBuf> = fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && display_name(p).starts_with(&prefix))
        .collect();
    found.sort();
    found
}

/// True when `dir` holds anything besides the migration marker.
fn has_entries(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|rd| {
        rd.flatten()
            .any(|e| e.file_name().to_string_lossy() != MARKER)
    })
}

/// Backup directory named by the journal (written before the first rename of a swap).
fn journal_backup(dir: &Path, journal: &Path) -> Option<PathBuf> {
    let name = fs::read_to_string(journal).ok()?;
    let name = name.trim();
    // The journal holds a bare directory name; anything else is not ours.
    if name.is_empty() || name.contains(['/', '\\']) {
        return None;
    }
    Some(dir.with_file_name(name))
}

/// Repairs a profiles directory after an interrupted migration. Idempotent; a no-op on a
/// healthy or brand-new install.
///
/// Robust against the caller creating an empty `profiles\` before recovery runs: an empty
/// directory is treated like a missing one, and a complete `profiles.new` is never deleted
/// unless the original directory provably still holds the data (no journal, or the journal's
/// backup was never taken).
///
/// States (journal = `profiles.migrating`, written after the `.complete` marker and before the
/// first rename):
/// * no marker in `profiles.new`: half-written, discarded (`profiles` is untouched),
/// * marker, `profiles` has data, no backup taken: swap never started, `profiles.new` discarded,
/// * marker and (`profiles` missing/empty, or backup taken): roll forward. A non-empty
///   `profiles` that appeared after the backup is moved aside to another `.bak-` directory.
pub fn recover(dir: &Path) -> Result<()> {
    let new_dir = sibling(dir, ".new");
    let journal = sibling(dir, ".migrating");
    let new_exists = new_dir.is_dir();
    let new_complete = new_exists && new_dir.join(MARKER).is_file();
    let journaled = journal.is_file();
    let backup = journal_backup(dir, &journal);
    let backup_taken = backup.as_ref().is_some_and(|b| b.is_dir());
    let dir_has_data = dir.is_dir() && has_entries(dir);

    if new_complete && (!dir_has_data || backup_taken) {
        if dir.is_dir() {
            if dir_has_data {
                let aside = backup_path(dir);
                retry_io(|| fs::rename(dir, &aside))
                    .map_err(|e| io_err("move recreated profiles aside", &e))?;
            } else {
                fs::remove_dir_all(dir).map_err(|e| io_err("remove empty profiles", &e))?;
            }
        }
        retry_io(|| fs::rename(&new_dir, dir)).map_err(|e| io_err("promote profiles.new", &e))?;
    } else {
        if new_exists {
            fs::remove_dir_all(&new_dir).map_err(|e| io_err("remove stale profiles.new", &e))?;
        }
        if !dir_has_data && (!dir.exists() || journaled) {
            // profiles\ vanished (or was recreated empty mid-migration) and the new set is not
            // usable: roll back to the journal's backup, else the newest one.
            let source = backup.filter(|b| b.is_dir()).or_else(|| backups(dir).pop());
            if let Some(source) = source {
                if dir.is_dir() {
                    fs::remove_dir_all(dir).map_err(|e| io_err("remove empty profiles", &e))?;
                }
                retry_io(|| fs::rename(&source, dir))
                    .map_err(|e| io_err("restore profiles backup", &e))?;
            }
        }
    }
    let _ = fs::remove_file(dir.join(MARKER));
    let _ = fs::remove_file(&journal);
    Ok(())
}

/// Rewrites every profile through `transform` using the directory-swap protocol.
/// Files that fail to parse are copied unchanged (never dropped); a transform error aborts
/// before anything is swapped.
pub fn migrate_profiles(
    dir: &Path,
    transform: &dyn Fn(toml::Table) -> Result<toml::Table>,
) -> Result<MigrationReport> {
    migrate_profiles_hooked(dir, transform, &mut |_| Ok(()))
}

/// As [`migrate_profiles`], with a failure-injection hook (crash simulation in tests).
pub fn migrate_profiles_hooked(
    dir: &Path,
    transform: &dyn Fn(toml::Table) -> Result<toml::Table>,
    hook: &mut dyn FnMut(MigrationStep) -> io::Result<()>,
) -> Result<MigrationReport> {
    recover(dir)?;
    let new_dir = sibling(dir, ".new");
    let journal = sibling(dir, ".migrating");
    if new_dir.exists() {
        fs::remove_dir_all(&new_dir).map_err(|e| io_err("clear profiles.new", &e))?;
    }
    fs::create_dir_all(&new_dir).map_err(|e| io_err("create profiles.new", &e))?;

    let files = toml_files(dir)?;
    for (i, path) in files.iter().enumerate() {
        step(hook, MigrationStep::WriteFile(i))?;
        let target = new_dir.join(path.file_name().unwrap_or_default());
        if let Err(e) = write_migrated(path, &target, transform) {
            let _ = fs::remove_dir_all(&new_dir);
            return Err(e);
        }
    }
    copy_quarantine(dir, &new_dir)?;

    step(hook, MigrationStep::MarkComplete)?;
    fs::write(new_dir.join(MARKER), b"").map_err(|e| io_err("write marker", &e))?;

    // Journal before the first rename: recovery then knows a backup may exist and that an
    // empty/recreated `profiles\` must not win over the complete `profiles.new`.
    let backup = backup_path(dir);
    fs::write(&journal, display_name(&backup)).map_err(|e| io_err("write journal", &e))?;

    step(hook, MigrationStep::BackupOld)?;
    retry_io(|| fs::rename(dir, &backup)).map_err(|e| io_err("back up profiles", &e))?;

    step(hook, MigrationStep::PromoteNew)?;
    retry_io(|| fs::rename(&new_dir, dir)).map_err(|e| io_err("promote profiles.new", &e))?;

    step(hook, MigrationStep::RemoveMarker)?;
    let _ = fs::remove_file(dir.join(MARKER));
    let _ = fs::remove_file(&journal);
    Ok(MigrationReport {
        migrated: files.len(),
        backup,
    })
}

fn step(hook: &mut dyn FnMut(MigrationStep) -> io::Result<()>, s: MigrationStep) -> Result<()> {
    hook(s).map_err(|e| RedeskError::io(format!("migration step {s:?}"), &e))
}

fn backup_path(dir: &Path) -> PathBuf {
    let base = format!("{}.bak-{}", display_name(dir), unix_now());
    let mut candidate = dir.with_file_name(&base);
    let mut n = 1;
    while candidate.exists() {
        candidate = dir.with_file_name(format!("{base}-{n}"));
        n += 1;
    }
    candidate
}

fn toml_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| io_err("list profiles", &e))? {
        let path = entry.map_err(|e| io_err("list profiles", &e))?.path();
        if path.is_file() && path.extension().is_some_and(|x| x == "toml") {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn write_migrated(
    src: &Path,
    dest: &Path,
    transform: &dyn Fn(toml::Table) -> Result<toml::Table>,
) -> Result<()> {
    let bytes = fs::read(src).map_err(|e| io_err("read profile", &e))?;
    let parsed = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|t| toml::from_str::<toml::Table>(t).ok());
    let out = match parsed {
        Some(table) => toml::to_string_pretty(&transform(table)?)
            .map_err(|e| RedeskError::internal(format!("serialize migrated profile: {e}")))?
            .into_bytes(),
        None => bytes, // unparsable: keep as-is, the store will quarantine it on load
    };
    let mut file = fs::File::create(dest).map_err(|e| io_err("write profile", &e))?;
    io::Write::write_all(&mut file, &out).map_err(|e| io_err("write profile", &e))?;
    file.sync_all().map_err(|e| io_err("sync profile", &e))
}

fn copy_quarantine(dir: &Path, new_dir: &Path) -> Result<()> {
    let src = dir.join(QUARANTINE_DIR);
    let Ok(entries) = fs::read_dir(&src) else {
        return Ok(());
    };
    let dest = new_dir.join(QUARANTINE_DIR);
    fs::create_dir_all(&dest).map_err(|e| io_err("create quarantine", &e))?;
    for entry in entries.flatten() {
        if entry.path().is_file() {
            fs::copy(entry.path(), dest.join(entry.file_name()))
                .map_err(|e| io_err("copy quarantine", &e))?;
        }
    }
    Ok(())
}
