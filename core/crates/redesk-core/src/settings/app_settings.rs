//! `settings.toml` (roaming): user preferences. Unknown keys round-trip through `extra`.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::atomic_file::{load_or_default, write_toml};
use crate::error::{RedeskError, Result};
use crate::profile::Protocol;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

/// Ordered by verbosity: `Error` is the quietest, `Trace` the most verbose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
    Trace,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub schema_version: u32,
    pub theme: Theme,
    pub default_protocol: Protocol,
    pub log_level: LogLevel,
    /// Off by default: the app makes no network calls on its own (zero telemetry).
    pub update_check_enabled: bool,
    /// Opt-in local-only minidumps.
    pub minidump_opt_in: bool,
    #[serde(flatten)]
    pub extra: toml::Table,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            schema_version: 1,
            theme: Theme::System,
            default_protocol: Protocol::Rdp,
            log_level: LogLevel::Info,
            update_check_enabled: false,
            minidump_opt_in: false,
            extra: toml::Table::new(),
        }
    }
}

impl AppSettings {
    /// Loads settings; a missing file gives defaults, a corrupt one is moved aside and reported
    /// in the second tuple element (defaults are used).
    pub fn load_or_default(path: &Path) -> Result<(Self, Option<RedeskError>)> {
        load_or_default(path)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write_toml(path, self)
    }

    /// Level to actually use: release builds never go above `info` (debug/trace are compiled
    /// out of release logging, so the setting must not promise them).
    pub fn effective_log_level(&self) -> LogLevel {
        if cfg!(debug_assertions) {
            self.log_level
        } else {
            self.log_level.min(LogLevel::Info)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_privacy_preserving() {
        let s = AppSettings::default();
        assert!(!s.update_check_enabled && !s.minidump_opt_in);
        assert_eq!(s.log_level, LogLevel::Info);
    }

    #[test]
    fn round_trips_unknown_keys_and_missing_file_is_default() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.toml");
        let (s, warn) = AppSettings::load_or_default(&path).unwrap();
        assert!(warn.is_none() && s == AppSettings::default());

        std::fs::write(
            &path,
            "theme = \"dark\"\nfuture_flag = true\n[future]\nx = 1\n",
        )
        .unwrap();
        let (mut s, _) = AppSettings::load_or_default(&path).unwrap();
        assert_eq!(s.theme, Theme::Dark);
        s.default_protocol = Protocol::Ssh;
        s.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let table: toml::Table = text.parse().unwrap();
        assert_eq!(table["future_flag"].as_bool(), Some(true));
        assert_eq!(table["future"]["x"].as_integer(), Some(1));
        assert_eq!(table["default_protocol"].as_str(), Some("ssh"));
    }

    #[test]
    fn release_clamps_log_level_to_info() {
        let s = AppSettings {
            log_level: LogLevel::Trace,
            ..AppSettings::default()
        };
        if cfg!(debug_assertions) {
            assert_eq!(s.effective_log_level(), LogLevel::Trace);
        } else {
            assert_eq!(s.effective_log_level(), LogLevel::Info);
        }
    }
}
