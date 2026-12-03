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

/// Picture quality vs. bandwidth. Each preset maps to one ordered encoding list plus Tight
/// quality / compression levels (one table in `redesk-vnc`, unit-tested).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VncQualityPreset {
    /// Lossless, low compression (fast LAN).
    Best,
    #[default]
    Balanced,
    /// JPEG at low quality, high compression (slow links).
    LowBandwidth,
    /// Use `encoding`, `quality` and `compression` as given.
    Custom,
}

/// What the profile expects the server to ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VncAuthMode {
    /// A password (VNC auth or VeNCrypt). A server offering only security type `None` is
    /// refused: that is how a man in the middle strips authentication.
    #[default]
    Password,
    /// The server needs no authentication. Only then is security type `None` accepted.
    None,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VncSettings {
    /// Preferred encoding. `Auto` follows the preset; anything else is requested first.
    pub encoding: VncEncoding,
    /// JPEG quality hint, 0 (lowest) to 9 (best). Used by the `custom` preset.
    pub quality: u8,
    /// Compression level hint, 0 to 9. Used by the `custom` preset.
    pub compression: u8,
    pub view_only: bool,
    pub clipboard: bool,
    pub show_remote_cursor: bool,
    pub preset: VncQualityPreset,
    pub auth: VncAuthMode,
    /// Explicit opt-in to send a VNC password without TLS (VNC auth over plain TCP, not
    /// through an SSH tunnel). Shown as a warning in the UI.
    pub allow_unencrypted: bool,
    /// Leave other viewers connected (RFB ClientInit shared flag).
    pub shared: bool,
    /// Resize the remote desktop to the view (ExtendedDesktopSize) when the server supports it;
    /// otherwise the view scales to fit.
    pub dynamic_resize: bool,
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
            preset: VncQualityPreset::Balanced,
            auth: VncAuthMode::Password,
            allow_unencrypted: false,
            shared: true,
            dynamic_resize: true,
            extra: toml::Table::new(),
        }
    }
}
