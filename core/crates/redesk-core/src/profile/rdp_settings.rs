//! RDP settings (`[rdp]` table). Unknown keys round-trip through `extra`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionMode {
    /// Follow the window size (dynamic resize).
    #[default]
    FitWindow,
    /// Use `width` x `height`.
    Fixed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioMode {
    /// Play on this machine.
    #[default]
    Local,
    /// Leave on the remote machine.
    Remote,
    Off,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RdpSettings {
    pub resolution_mode: ResolutionMode,
    pub width: u32,
    pub height: u32,
    pub color_depth: u8,
    /// Network Level Authentication required. Default true; turning it off is an explicit choice.
    pub nla_required: bool,
    /// Placeholder: RD Gateway support is not implemented in v1.
    pub gateway_enabled: bool,
    pub clipboard: bool,
    pub audio: AudioMode,
    pub multimon: bool,
    #[serde(flatten)]
    pub extra: toml::Table,
}

impl Default for RdpSettings {
    fn default() -> Self {
        Self {
            resolution_mode: ResolutionMode::FitWindow,
            width: 1920,
            height: 1080,
            color_depth: 32,
            nla_required: true,
            gateway_enabled: false,
            clipboard: true,
            audio: AudioMode::Local,
            multimon: false,
            extra: toml::Table::new(),
        }
    }
}
