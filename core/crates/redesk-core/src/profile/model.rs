//! Profile data model. There are deliberately **no secret fields**: passwords and passphrases
//! live only in the `SecretStore`, keyed by profile id + host binding.
//!
//! Unknown keys (written by a newer build or another fork) are kept in `extra` at the top level
//! and in every settings table, and are written back unchanged. Typed fields always win: `extra`
//! only ever holds keys this build does not know.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::rdp_settings::RdpSettings;
use super::schema::{CURRENT_SCHEMA_VERSION, SCHEMA_ORIGIN};
use super::ssh_settings::SshSettings;
use super::vnc_settings::VncSettings;
use crate::error::{RedeskError, Result};
use crate::ids::{GroupId, ProfileId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Rdp,
    Vnc,
    Ssh,
}

impl Protocol {
    pub const ALL: [Protocol; 3] = [Protocol::Rdp, Protocol::Vnc, Protocol::Ssh];

    pub fn default_port(self) -> u16 {
        match self {
            Self::Rdp => 3389,
            Self::Vnc => 5900,
            Self::Ssh => 22,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rdp => "rdp",
            Self::Vnc => "vnc",
            Self::Ssh => "ssh",
        }
    }
}

/// Seconds since the Unix epoch (timestamps are stored as plain integers: no date crate needed).
pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn default_schema_version() -> u32 {
    1
}

fn default_schema_origin() -> String {
    SCHEMA_ORIGIN.to_owned()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    /// Kept as read: a newer file stays newer when an older build rewrites it.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default = "default_schema_origin")]
    pub schema_origin: String,
    pub id: ProfileId,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<GroupId>,
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub username: String,
    /// SSH profile to tunnel through (see `validation` for the v1 rules).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tunnel: Option<ProfileId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Unix seconds. 0 = unknown (set by the store on first save).
    #[serde(default)]
    pub created: i64,
    #[serde(default)]
    pub modified: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rdp: Option<RdpSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vnc: Option<VncSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshSettings>,
    /// Unknown top-level keys, preserved verbatim.
    #[serde(flatten)]
    pub extra: toml::Table,
}

impl Profile {
    /// New profile with a fresh id, the protocol's default port and default settings.
    pub fn new(name: impl Into<String>, protocol: Protocol, host: impl Into<String>) -> Self {
        let now = unix_now();
        let mut profile = Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            schema_origin: SCHEMA_ORIGIN.to_owned(),
            id: ProfileId::new(),
            name: name.into(),
            group: None,
            protocol,
            host: host.into(),
            port: protocol.default_port(),
            username: String::new(),
            tunnel: None,
            tags: Vec::new(),
            created: now,
            modified: now,
            rdp: None,
            vnc: None,
            ssh: None,
            extra: toml::Table::new(),
        };
        profile.fill_default_settings();
        profile
    }

    /// Ensures the settings table for the active protocol exists.
    pub fn fill_default_settings(&mut self) {
        match self.protocol {
            Protocol::Rdp => {
                self.rdp.get_or_insert_with(RdpSettings::default);
            }
            Protocol::Vnc => {
                self.vnc.get_or_insert_with(VncSettings::default);
            }
            Protocol::Ssh => {
                self.ssh.get_or_insert_with(SshSettings::default);
            }
        }
    }

    pub fn from_toml_str(text: &str) -> Result<Self> {
        let mut profile: Self =
            toml::from_str(text).map_err(|e| RedeskError::corrupt("profile", e.message()))?;
        profile.fill_default_settings();
        Ok(profile)
    }

    pub fn to_toml_string(&self) -> Result<String> {
        toml::to_string_pretty(self)
            .map_err(|e| RedeskError::internal(format!("serialize profile: {e}")))
    }

    /// Serialized settings table of the active protocol (used by validation and descriptors).
    pub(crate) fn settings_table(&self) -> Option<toml::Table> {
        let value = match self.protocol {
            Protocol::Rdp => toml::Value::try_from(self.rdp.as_ref()?),
            Protocol::Vnc => toml::Value::try_from(self.vnc.as_ref()?),
            Protocol::Ssh => toml::Value::try_from(self.ssh.as_ref()?),
        };
        match value {
            Ok(toml::Value::Table(t)) => Some(t),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_profile_has_defaults_and_round_trips() {
        let p = Profile::new("Office", Protocol::Rdp, "10.0.0.5");
        assert_eq!(p.port, 3389);
        assert!(p.rdp.is_some() && p.vnc.is_none());
        let back = Profile::from_toml_str(&p.to_toml_string().unwrap()).unwrap();
        assert_eq!(p, back);
    }

    #[test]
    fn minimal_file_gets_defaults() {
        let id = ProfileId::new();
        let text =
            format!("id = \"{id}\"\nname = \"n\"\nprotocol = \"ssh\"\nhost = \"h\"\nport = 22\n");
        let p = Profile::from_toml_str(&text).unwrap();
        assert_eq!(p.schema_version, 1);
        assert_eq!(p.schema_origin, "redesk-win");
        assert!(p.ssh.is_some());
    }

    #[test]
    fn datetime_in_unknown_field_survives() {
        let mut p = Profile::new("n", Protocol::Vnc, "h");
        p.extra.insert(
            "future_ts".into(),
            toml::Value::Datetime("2030-01-01T00:00:00Z".parse().unwrap()),
        );
        let back = Profile::from_toml_str(&p.to_toml_string().unwrap()).unwrap();
        assert_eq!(p.extra, back.extra);
    }
}
