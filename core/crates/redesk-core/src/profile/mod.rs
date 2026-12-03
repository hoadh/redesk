//! Connection profiles: model, per-protocol settings, validation, groups, persistence.

pub mod groups;
pub mod model;
pub mod rdp_settings;
pub mod schema;
pub mod settings_descriptor;
pub mod ssh_settings;
pub mod store;
pub mod validation;
pub mod vnc_settings;

pub use groups::{Group, GroupStore};
pub use model::{Profile, Protocol, unix_now};
pub use rdp_settings::{AudioMode, RdpSettings, ResolutionMode};
pub use schema::{CURRENT_SCHEMA_VERSION, SCHEMA_ORIGIN};
pub use settings_descriptor::{SettingDescriptor, SettingKind, SettingValue, descriptors};
pub use ssh_settings::{SshAuthMethod, SshSettings};
pub use store::{
    GroupFilter, LoadIssue, LoadIssueKind, LoadReport, ProfileChange, ProfileQuery, ProfileStore,
};
pub use vnc_settings::{VncAuthMode, VncEncoding, VncQualityPreset, VncSettings};
