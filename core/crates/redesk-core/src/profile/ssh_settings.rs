//! SSH settings (`[ssh]` table). Unknown keys round-trip through `extra`.
//! `key_path` is a reference to a key file; the passphrase lives in the `SecretStore`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SshAuthMethod {
    #[default]
    Password,
    Key,
    Agent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SshSettings {
    pub auth_method: SshAuthMethod,
    /// Path of the private key file; empty = not set.
    pub key_path: String,
    /// Keepalive interval in seconds; 0 disables.
    pub keepalive_secs: u32,
    pub font_family: String,
    pub font_size: u8,
    pub scrollback_lines: u32,
    #[serde(flatten)]
    pub extra: toml::Table,
}

impl Default for SshSettings {
    fn default() -> Self {
        Self {
            auth_method: SshAuthMethod::Password,
            key_path: String::new(),
            keepalive_secs: 30,
            font_family: "Cascadia Mono".to_owned(),
            font_size: 12,
            scrollback_lines: 10_000,
            extra: toml::Table::new(),
        }
    }
}
