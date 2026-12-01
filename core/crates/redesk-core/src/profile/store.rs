//! Thread-safe profile store over `profiles\{id}.toml`.
//!
//! * Loading never fails on a bad file: unparsable files are moved to `quarantine\` and reported.
//! * Saves validate, bump `modified`, and write atomically (disk first, then memory).
//! * Secrets are not handled here. [`ProfileStore::delete`] returns the removed profile; the
//!   composition layer (ProfileService) is responsible for deleting the matching vault entries.
//! * Change listeners run on the calling thread after the lock is released, so a listener may
//!   call back into the store.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use super::model::{Profile, Protocol, unix_now};
use super::schema::{CURRENT_SCHEMA_VERSION, recover};
use super::validation::validate_profile;
use crate::atomic_file::{
    FileReplacer, StdFileReplacer, display_name, is_temp_file_name, move_aside, retry_io,
    write_atomic_with,
};
use crate::error::{RedeskError, Result};
use crate::ids::{GroupId, ProfileId};

const QUARANTINE_DIR: &str = "quarantine";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileChange {
    Saved(ProfileId),
    Deleted(ProfileId),
    /// Bulk change (reload from disk); re-query everything.
    Reloaded,
}

/// Why a file was not loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadIssueKind {
    /// Not valid TOML / not a profile: moved to `quarantine\`.
    Corrupt,
    /// I/O failure: left in place.
    Unreadable,
    /// Valid TOML written by a newer build (higher `schema_version`, or values this build does
    /// not know): skipped but left untouched in the (roaming) directory, never quarantined.
    UnsupportedNewer,
}

/// A file that was not loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadIssue {
    pub file_name: String,
    pub reason: String,
    pub kind: LoadIssueKind,
    /// Where the file was moved; `None` when it was left in place (unreadable or newer format).
    pub quarantined_to: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadReport {
    pub loaded: usize,
    pub issues: Vec<LoadIssue>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GroupFilter {
    #[default]
    Any,
    Root,
    Group(GroupId),
}

/// Search criteria; all set criteria must match. `text` is split on whitespace and every word
/// must occur (case-insensitive) in the name, host, username or a tag.
#[derive(Debug, Clone, Default)]
pub struct ProfileQuery {
    pub text: Option<String>,
    pub group: GroupFilter,
    pub protocol: Option<Protocol>,
    pub tag: Option<String>,
}

impl ProfileQuery {
    fn matches(&self, p: &Profile) -> bool {
        let group_ok = match self.group {
            GroupFilter::Any => true,
            GroupFilter::Root => p.group.is_none(),
            GroupFilter::Group(id) => p.group == Some(id),
        };
        group_ok
            && self.protocol.is_none_or(|x| x == p.protocol)
            && self
                .tag
                .as_ref()
                .is_none_or(|t| p.tags.iter().any(|x| x.eq_ignore_ascii_case(t)))
            && self.text.as_ref().is_none_or(|text| {
                let hay = format!(
                    "{}\n{}\n{}\n{}",
                    p.name,
                    p.host,
                    p.username,
                    p.tags.join("\n")
                )
                .to_lowercase();
                text.to_lowercase()
                    .split_whitespace()
                    .all(|w| hay.contains(w))
            })
    }
}

type Listener = Arc<dyn Fn(&ProfileChange) + Send + Sync>;

pub struct ProfileStore {
    dir: PathBuf,
    replacer: Arc<dyn FileReplacer>,
    profiles: RwLock<HashMap<ProfileId, Profile>>,
    listeners: Mutex<Vec<Listener>>,
}

impl fmt::Debug for ProfileStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProfileStore")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

impl ProfileStore {
    /// Recovers an interrupted migration, creates the directory and loads every profile.
    pub fn open(dir: impl Into<PathBuf>) -> Result<(Self, LoadReport)> {
        Self::open_with(dir, Arc::new(StdFileReplacer))
    }

    pub fn open_with(
        dir: impl Into<PathBuf>,
        replacer: Arc<dyn FileReplacer>,
    ) -> Result<(Self, LoadReport)> {
        let dir = dir.into();
        recover(&dir)?;
        fs::create_dir_all(&dir).map_err(|e| RedeskError::io("create profiles directory", &e))?;
        let store = Self {
            dir,
            replacer,
            profiles: RwLock::new(HashMap::new()),
            listeners: Mutex::new(Vec::new()),
        };
        let report = store.load_all()?;
        Ok((store, report))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Rescans the directory, replacing the in-memory set. Stale temp files are removed (the
    /// app runs as a single instance, see P10).
    pub fn load_all(&self) -> Result<LoadReport> {
        let entries = fs::read_dir(&self.dir).map_err(|e| RedeskError::io("list profiles", &e))?;
        let mut loaded = HashMap::new();
        let mut report = LoadReport::default();
        for entry in entries.flatten() {
            let path = entry.path();
            let name = display_name(&path);
            if !path.is_file() {
                continue;
            }
            if is_temp_file_name(&name) {
                let _ = fs::remove_file(&path);
                continue;
            }
            if path.extension().is_none_or(|x| x != "toml") {
                continue;
            }
            match read_profile(&path) {
                Ok(profile) => {
                    loaded.insert(profile.id, profile);
                }
                Err(Rejected::Unreadable(reason)) => {
                    report.issues.push(LoadIssue {
                        file_name: name,
                        reason,
                        kind: LoadIssueKind::Unreadable,
                        quarantined_to: None,
                    });
                }
                Err(Rejected::Newer(reason)) => {
                    report.issues.push(LoadIssue {
                        file_name: name,
                        reason,
                        kind: LoadIssueKind::UnsupportedNewer,
                        quarantined_to: None,
                    });
                }
                Err(Rejected::Corrupt(reason)) => {
                    let to = move_aside(&path, &self.dir.join(QUARANTINE_DIR)).ok();
                    report.issues.push(LoadIssue {
                        file_name: name,
                        reason,
                        kind: LoadIssueKind::Corrupt,
                        quarantined_to: to,
                    });
                }
            }
        }
        report.loaded = loaded.len();
        *self
            .profiles
            .write()
            .unwrap_or_else(PoisonError::into_inner) = loaded;
        self.notify(&ProfileChange::Reloaded);
        Ok(report)
    }

    pub fn get(&self, id: ProfileId) -> Option<Profile> {
        self.read().get(&id).cloned()
    }

    pub fn len(&self) -> usize {
        self.read().len()
    }

    pub fn is_empty(&self) -> bool {
        self.read().is_empty()
    }

    /// All profiles sorted by name (case-insensitive).
    pub fn list(&self) -> Vec<Profile> {
        self.search(&ProfileQuery::default())
    }

    pub fn search(&self, query: &ProfileQuery) -> Vec<Profile> {
        let mut found: Vec<Profile> = self
            .read()
            .values()
            .filter(|p| query.matches(p))
            .cloned()
            .collect();
        found.sort_by_cached_key(|p| (p.name.to_lowercase(), p.id));
        found
    }

    /// Validates and persists `profile`, returning the stored version (trimmed name/host,
    /// `created` kept from the stored copy, `modified` bumped).
    pub fn save(&self, mut profile: Profile) -> Result<Profile> {
        profile.name = profile.name.trim().to_owned();
        profile.host = profile.host.trim().to_owned();
        profile.fill_default_settings();
        let now = unix_now();

        let mut map = self.write();
        let existing = map.get(&profile.id);
        match existing {
            Some(old) => profile.created = old.created,
            None if profile.created <= 0 => profile.created = now,
            None => {}
        }
        profile.modified = now;

        validate_profile(&profile, &|id| map.get(&id).map(|p| p.protocol))?;
        if profile.protocol != Protocol::Ssh {
            let users = tunnel_users(&map, profile.id);
            if existing.is_some_and(|old| old.protocol == Protocol::Ssh) && users > 0 {
                return Err(RedeskError::Conflict {
                    detail: format!("profile is the tunnel of {users} other profile(s)"),
                });
            }
        }

        let text = profile.to_toml_string()?;
        write_atomic_with(
            self.replacer.as_ref(),
            &self.path_of(profile.id),
            text.as_bytes(),
        )?;
        map.insert(profile.id, profile.clone());
        drop(map);
        self.notify(&ProfileChange::Saved(profile.id));
        Ok(profile)
    }

    /// Removes the profile and returns it. The caller must delete its vault secrets.
    /// Fails with `Conflict` while another profile uses it as a tunnel.
    pub fn delete(&self, id: ProfileId) -> Result<Profile> {
        let mut map = self.write();
        if !map.contains_key(&id) {
            return Err(RedeskError::not_found(format!("profile {id}")));
        }
        let users = tunnel_users(&map, id);
        if users > 0 {
            return Err(RedeskError::Conflict {
                detail: format!("profile is the tunnel of {users} other profile(s)"),
            });
        }
        match fs::remove_file(self.path_of(id)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(RedeskError::io("delete profile", &e)),
        }
        let removed = map
            .remove(&id)
            .ok_or_else(|| RedeskError::internal("profile vanished"))?;
        drop(map);
        self.notify(&ProfileChange::Deleted(id));
        Ok(removed)
    }

    /// Saves a copy with a new id, named `"{name} (copy)"`.
    pub fn duplicate(&self, id: ProfileId) -> Result<Profile> {
        let mut copy = self
            .get(id)
            .ok_or_else(|| RedeskError::not_found(format!("profile {id}")))?;
        copy.id = ProfileId::new();
        copy.created = 0;
        let suffix = " (copy)";
        let keep = super::validation::MAX_NAME_LEN - suffix.len();
        copy.name = format!(
            "{}{suffix}",
            copy.name.chars().take(keep).collect::<String>()
        );
        self.save(copy)
    }

    /// Moves every profile of `group` to the root (used when a group is deleted).
    pub(crate) fn clear_group(&self, group: GroupId) -> Result<usize> {
        let members: Vec<Profile> = self
            .read()
            .values()
            .filter(|p| p.group == Some(group))
            .cloned()
            .collect();
        let count = members.len();
        for mut p in members {
            p.group = None;
            self.save(p)?;
        }
        Ok(count)
    }

    /// Registers a change listener (never removed; stores live for the process).
    pub fn subscribe(&self, listener: impl Fn(&ProfileChange) + Send + Sync + 'static) {
        self.listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Arc::new(listener));
    }

    fn notify(&self, change: &ProfileChange) {
        let listeners = self
            .listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for l in listeners {
            l(change);
        }
    }

    fn path_of(&self, id: ProfileId) -> PathBuf {
        self.dir.join(format!("{id}.toml"))
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, HashMap<ProfileId, Profile>> {
        self.profiles.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<ProfileId, Profile>> {
        self.profiles
            .write()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

fn tunnel_users(map: &HashMap<ProfileId, Profile>, id: ProfileId) -> usize {
    map.values().filter(|p| p.tunnel == Some(id)).count()
}

enum Rejected {
    /// I/O failure: leave the file alone.
    Unreadable(String),
    /// Parsed badly or inconsistent: quarantine.
    Corrupt(String),
    /// Valid TOML this build cannot type: skip, leave in place.
    Newer(String),
}

/// Decides between quarantine and "leave it alone" for a file that failed typed parsing.
/// Only files that are not TOML, or are not recognisably *this* profile, are quarantined.
fn classify_parse_failure(text: &str, stem: &str, detail: String) -> Rejected {
    let Ok(table) = text.parse::<toml::Table>() else {
        return Rejected::Corrupt(detail);
    };
    let version = table
        .get("schema_version")
        .and_then(toml::Value::as_integer)
        .unwrap_or(0);
    if version > i64::from(CURRENT_SCHEMA_VERSION) {
        return Rejected::Newer(format!(
            "written by a newer format (schema_version {version})"
        ));
    }
    let own_id = table.get("id").and_then(toml::Value::as_str) == Some(stem)
        && stem.parse::<ProfileId>().is_ok();
    if own_id {
        return Rejected::Newer(format!(
            "contains values this version does not support: {detail}"
        ));
    }
    Rejected::Corrupt(detail)
}

fn read_profile(path: &Path) -> std::result::Result<Profile, Rejected> {
    // AV/indexer locks are transient: retry like the write path does.
    let text = retry_io(|| fs::read_to_string(path)).map_err(|e| match e.kind() {
        std::io::ErrorKind::InvalidData => Rejected::Corrupt("not valid UTF-8".to_owned()),
        _ => Rejected::Unreadable(e.to_string()),
    })?;
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let profile = Profile::from_toml_str(&text).map_err(|e| {
        let detail = match e {
            RedeskError::Corrupt { detail, .. } => detail,
            other => other.to_string(),
        };
        classify_parse_failure(&text, &stem, detail)
    })?;
    if stem != profile.id.to_string() {
        return Err(Rejected::Corrupt(
            "profile id does not match file name".to_owned(),
        ));
    }
    Ok(profile)
}
