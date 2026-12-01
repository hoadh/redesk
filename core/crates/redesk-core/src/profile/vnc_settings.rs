//! VNC settings (`[vnc]` table). Unknown keys round-trip through `extra`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VncEncoding {
    /// Let the client pick from what the server offers.
    #[default]
    Auto,
    Zrle,
    Tight,
    Raw,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VncSettings {
    pub encoding: VncEncoding,
    /// JPEG quality hint, 0 (lowest) to 9 (best).
    pub quality: u8,
    /// Compression level hint, 0 to 9.
    pub compression: u8,
    pub view_only: bool,
    pub clipboard: bool,
    pub show_remote_cursor: bool,
    #[serde(flatten)]
    pub extra: toml::Table,
}

impl Default for VncSettings {
    fn default() -> Self {
        Self {
            encoding: VncEncoding::Auto,
            quality: 6,
            compression: 6,
            view_only: false,
            clipboard: true,
            show_remote_cursor: true,
            extra: toml::Table::new(),
        }
    }
}
