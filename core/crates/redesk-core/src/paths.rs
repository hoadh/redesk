//! Resolved on-disk locations (see the "Files on disk" table in the phase 04 plan).
//!
//! Roaming data (profiles, trust, settings) lives in `%APPDATA%\redesk`; machine-local data
//! (state, logs, dumps) in `%LOCALAPPDATA%\redesk`. Tests and the macOS port build
//! [`AppPaths`] from explicit directories instead of environment variables.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::error::{RedeskError, Result};

const APP_DIR: &str = "redesk";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    roaming: PathBuf,
    local: PathBuf,
}

impl AppPaths {
    /// Uses the two app directories verbatim (no `redesk` suffix appended).
    pub fn with_app_dirs(roaming: impl Into<PathBuf>, local: impl Into<PathBuf>) -> Self {
        Self {
            roaming: roaming.into(),
            local: local.into(),
        }
    }

    /// Appends `redesk` to the given base directories (`%APPDATA%`, `%LOCALAPPDATA%`).
    pub fn from_base_dirs(appdata: impl AsRef<Path>, local_appdata: impl AsRef<Path>) -> Self {
        Self::with_app_dirs(
            appdata.as_ref().join(APP_DIR),
            local_appdata.as_ref().join(APP_DIR),
        )
    }

    /// Resolves from `%APPDATA%` / `%LOCALAPPDATA%`. Fails when either is unset or empty.
    pub fn from_env() -> Result<Self> {
        Ok(Self::from_base_dirs(
            require_dir("APPDATA", std::env::var_os("APPDATA"))?,
            require_dir("LOCALAPPDATA", std::env::var_os("LOCALAPPDATA"))?,
        ))
    }

    pub fn roaming_dir(&self) -> &Path {
        &self.roaming
    }

    pub fn local_dir(&self) -> &Path {
        &self.local
    }

    pub fn profiles_dir(&self) -> PathBuf {
        self.roaming.join("profiles")
    }

    pub fn groups_file(&self) -> PathBuf {
        self.roaming.join("groups.toml")
    }

    pub fn trusted_certs_file(&self) -> PathBuf {
        self.roaming.join("trusted-certs.toml")
    }

    pub fn known_hosts_file(&self) -> PathBuf {
        self.roaming.join("known_hosts")
    }

    pub fn settings_file(&self) -> PathBuf {
        self.roaming.join("settings.toml")
    }

    pub fn state_file(&self) -> PathBuf {
        self.local.join("state.toml")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.local.join("logs")
    }

    /// Opt-in local minidumps. Created on demand by the writer, not by [`Self::ensure_dirs`].
    pub fn dumps_dir(&self) -> PathBuf {
        self.local.join("dumps")
    }

    /// Creates the directories every run needs (idempotent). `profiles\` itself is *not*
    /// created: `ProfileStore::open` creates it after migration recovery, and an empty
    /// `profiles\` made earlier would mask an interrupted directory swap.
    pub fn ensure_dirs(&self) -> Result<()> {
        let roaming_root = self
            .profiles_dir()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        for dir in [roaming_root, self.logs_dir()] {
            std::fs::create_dir_all(&dir)
                .map_err(|e| RedeskError::io("create app directory", &e))?;
        }
        Ok(())
    }
}

fn require_dir(var: &str, value: Option<OsString>) -> Result<PathBuf> {
    match value {
        Some(v) if !v.is_empty() => Ok(PathBuf::from(v)),
        _ => Err(RedeskError::invalid(var, "environment variable is not set")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_matches_files_on_disk_table() {
        let p = AppPaths::from_base_dirs("R", "L");
        assert_eq!(
            p.profiles_dir(),
            Path::new("R").join("redesk").join("profiles")
        );
        assert_eq!(
            p.settings_file(),
            Path::new("R").join("redesk").join("settings.toml")
        );
        assert_eq!(
            p.state_file(),
            Path::new("L").join("redesk").join("state.toml")
        );
        assert_eq!(p.logs_dir(), Path::new("L").join("redesk").join("logs"));
        assert_eq!(p.dumps_dir(), Path::new("L").join("redesk").join("dumps"));
    }

    #[test]
    fn missing_env_is_invalid_input() {
        assert!(require_dir("APPDATA", None).is_err());
        assert!(require_dir("APPDATA", Some(OsString::new())).is_err());
    }

    #[test]
    fn ensure_dirs_creates_roaming_root_and_logs_but_not_profiles() {
        let tmp = tempfile::tempdir().unwrap();
        let p = AppPaths::from_base_dirs(tmp.path().join("r"), tmp.path().join("l"));
        p.ensure_dirs().unwrap();
        assert!(p.profiles_dir().parent().unwrap().is_dir() && p.logs_dir().is_dir());
        assert!(!p.profiles_dir().exists());
        p.ensure_dirs().unwrap();
    }
}
