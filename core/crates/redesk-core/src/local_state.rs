//! `state.toml` (machine-local): volatile per-machine state that must not roam, such as the last
//! connection time per profile and an opaque window placement string owned by the UI.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::atomic_file::{load_or_default, write_toml};
use crate::error::{RedeskError, Result};
use crate::ids::ProfileId;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalState {
    pub schema_version: u32,
    /// Unix seconds of the last successful connection per profile.
    pub last_connected: BTreeMap<ProfileId, i64>,
    /// Opaque to the core (the UI serializes its own placement format).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_placement: Option<String>,
    #[serde(flatten)]
    pub extra: toml::Table,
}

impl Default for LocalState {
    fn default() -> Self {
        Self {
            schema_version: 1,
            last_connected: BTreeMap::new(),
            window_placement: None,
            extra: toml::Table::new(),
        }
    }
}

impl LocalState {
    pub fn load_or_default(path: &Path) -> Result<(Self, Option<RedeskError>)> {
        load_or_default(path)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write_toml(path, self)
    }

    pub fn touch_connected(&mut self, id: ProfileId, unix_secs: i64) {
        self.last_connected.insert(id, unix_secs);
    }

    /// Drops state of a deleted profile.
    pub fn forget(&mut self, id: ProfileId) {
        self.last_connected.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_state() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.toml");
        let mut s = LocalState::default();
        let id = ProfileId::new();
        s.touch_connected(id, 1_700_000_000);
        s.window_placement = Some("x=1;y=2".into());
        s.extra.insert("future".into(), toml::Value::Boolean(true));
        s.save(&path).unwrap();
        let (back, warn) = LocalState::load_or_default(&path).unwrap();
        assert!(warn.is_none());
        assert_eq!(back, s);
        let mut back = back;
        back.forget(id);
        assert!(back.last_connected.is_empty());
    }
}
