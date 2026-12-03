//! Profile records and their conversions.
//!
//! The foreign side edits the typed fields only. Unknown fields (`extra` tables written by a
//! newer build or another fork) never cross the seam: [`FfiProfile::into_domain`] applies the
//! typed fields onto the stored profile, so they are written back unchanged. There are no secret
//! fields: passwords live in the vault and only travel inbound through prompts.

use redesk_core::ids::{GroupId, ProfileId};
use redesk_core::profile::{
    AudioMode, Group, Profile, RdpSettings, ResolutionMode, SshAuthMethod, SshSettings,
    VncAuthMode, VncEncoding, VncQualityPreset, VncSettings,
};

use crate::common_types::{FfiProtocol, parse_id};
use redesk_core::RedeskError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiResolutionMode {
    FitWindow,
    Fixed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiAudioMode {
    Local,
    Remote,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiVncEncoding {
    Auto,
    Zrle,
    Tight,
    Raw,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiVncQualityPreset {
    Best,
    Balanced,
    LowBandwidth,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiVncAuthMode {
    Password,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiSshAuthMethod {
    Password,
    Key,
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiRdpSettings {
    pub resolution_mode: FfiResolutionMode,
    pub width: u32,
    pub height: u32,
    pub color_depth: u8,
    pub nla_required: bool,
    pub gateway_enabled: bool,
    pub clipboard: bool,
    pub audio: FfiAudioMode,
    pub multimon: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiVncSettings {
    pub encoding: FfiVncEncoding,
    pub quality: u8,
    pub compression: u8,
    pub view_only: bool,
    pub clipboard: bool,
    pub show_remote_cursor: bool,
    pub preset: FfiVncQualityPreset,
    pub auth: FfiVncAuthMode,
    /// Send a VNC password without TLS (not through an SSH tunnel). Show as a warning.
    pub allow_unencrypted: bool,
    pub shared: bool,
    pub dynamic_resize: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiSshSettings {
    pub auth_method: FfiSshAuthMethod,
    pub key_path: String,
    pub keepalive_secs: u32,
    pub font_family: String,
    pub font_size: u8,
    pub scrollback_lines: u32,
}

/// A connection profile. Timestamps are Unix seconds; the store sets `created` / `modified`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiProfile {
    /// UUID, hyphenated. Create new ones with `ProfileApi::new_profile`.
    pub id: String,
    pub name: String,
    pub group: Option<String>,
    pub protocol: FfiProtocol,
    pub host: String,
    pub port: u16,
    pub username: String,
    /// SSH profile to tunnel through.
    pub tunnel: Option<String>,
    pub tags: Vec<String>,
    pub created: i64,
    pub modified: i64,
    pub rdp: Option<FfiRdpSettings>,
    pub vnc: Option<FfiVncSettings>,
    pub ssh: Option<FfiSshSettings>,
}

/// Folder a profile can live in.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiGroup {
    pub id: String,
    pub name: String,
    pub parent: Option<String>,
}

macro_rules! enum_pair {
    ($domain:ident, $ffi:ident, [$($variant:ident),+]) => {
        impl From<$domain> for $ffi {
            fn from(v: $domain) -> Self {
                match v { $($domain::$variant => Self::$variant),+ }
            }
        }
        impl From<$ffi> for $domain {
            fn from(v: $ffi) -> Self {
                match v { $($ffi::$variant => Self::$variant),+ }
            }
        }
    };
}

enum_pair!(ResolutionMode, FfiResolutionMode, [FitWindow, Fixed]);
enum_pair!(AudioMode, FfiAudioMode, [Local, Remote, Off]);
enum_pair!(VncEncoding, FfiVncEncoding, [Auto, Zrle, Tight, Raw]);
enum_pair!(
    VncQualityPreset,
    FfiVncQualityPreset,
    [Best, Balanced, LowBandwidth, Custom]
);
enum_pair!(VncAuthMode, FfiVncAuthMode, [Password, None]);
enum_pair!(SshAuthMethod, FfiSshAuthMethod, [Password, Key, Agent]);

impl From<&RdpSettings> for FfiRdpSettings {
    fn from(s: &RdpSettings) -> Self {
        Self {
            resolution_mode: s.resolution_mode.into(),
            width: s.width,
            height: s.height,
            color_depth: s.color_depth,
            nla_required: s.nla_required,
            gateway_enabled: s.gateway_enabled,
            clipboard: s.clipboard,
            audio: s.audio.into(),
            multimon: s.multimon,
        }
    }
}

impl From<&VncSettings> for FfiVncSettings {
    fn from(s: &VncSettings) -> Self {
        Self {
            encoding: s.encoding.into(),
            quality: s.quality,
            compression: s.compression,
            view_only: s.view_only,
            clipboard: s.clipboard,
            show_remote_cursor: s.show_remote_cursor,
            preset: s.preset.into(),
            auth: s.auth.into(),
            allow_unencrypted: s.allow_unencrypted,
            shared: s.shared,
            dynamic_resize: s.dynamic_resize,
        }
    }
}

impl From<&SshSettings> for FfiSshSettings {
    fn from(s: &SshSettings) -> Self {
        Self {
            auth_method: s.auth_method.into(),
            key_path: s.key_path.clone(),
            keepalive_secs: s.keepalive_secs,
            font_family: s.font_family.clone(),
            font_size: s.font_size,
            scrollback_lines: s.scrollback_lines,
        }
    }
}

impl From<&Profile> for FfiProfile {
    fn from(p: &Profile) -> Self {
        Self {
            id: p.id.to_string(),
            name: p.name.clone(),
            group: p.group.map(|g| g.to_string()),
            protocol: p.protocol.into(),
            host: p.host.clone(),
            port: p.port,
            username: p.username.clone(),
            tunnel: p.tunnel.map(|t| t.to_string()),
            tags: p.tags.clone(),
            created: p.created,
            modified: p.modified,
            rdp: p.rdp.as_ref().map(Into::into),
            vnc: p.vnc.as_ref().map(Into::into),
            ssh: p.ssh.as_ref().map(Into::into),
        }
    }
}

impl From<&Group> for FfiGroup {
    fn from(g: &Group) -> Self {
        Self {
            id: g.id.to_string(),
            name: g.name.clone(),
            parent: g.parent.map(|p| p.to_string()),
        }
    }
}

impl FfiProfile {
    /// Applies the typed fields onto `existing` (the stored profile, if any) so unknown fields,
    /// `schema_version` and `schema_origin` survive. Validation is the store's job.
    pub fn into_domain(self, existing: Option<Profile>) -> Result<Profile, RedeskError> {
        let id: ProfileId = parse_id("id", &self.id)?;
        let group = self
            .group
            .as_deref()
            .map(|g| parse_id::<GroupId>("group", g))
            .transpose()?;
        let tunnel = self
            .tunnel
            .as_deref()
            .map(|t| parse_id::<ProfileId>("tunnel", t))
            .transpose()?;

        let mut p = existing.unwrap_or_else(|| {
            let mut fresh = Profile::new(&self.name, self.protocol.into(), &self.host);
            fresh.id = id;
            fresh
        });
        p.id = id;
        p.name = self.name;
        p.group = group;
        p.protocol = self.protocol.into();
        p.host = self.host;
        p.port = self.port;
        p.username = self.username;
        p.tunnel = tunnel;
        p.tags = self.tags;
        if let Some(s) = self.rdp {
            let rdp = p.rdp.get_or_insert_with(RdpSettings::default);
            rdp.resolution_mode = s.resolution_mode.into();
            rdp.width = s.width;
            rdp.height = s.height;
            rdp.color_depth = s.color_depth;
            rdp.nla_required = s.nla_required;
            rdp.gateway_enabled = s.gateway_enabled;
            rdp.clipboard = s.clipboard;
            rdp.audio = s.audio.into();
            rdp.multimon = s.multimon;
        }
        if let Some(s) = self.vnc {
            let vnc = p.vnc.get_or_insert_with(VncSettings::default);
            vnc.encoding = s.encoding.into();
            vnc.quality = s.quality;
            vnc.compression = s.compression;
            vnc.view_only = s.view_only;
            vnc.clipboard = s.clipboard;
            vnc.show_remote_cursor = s.show_remote_cursor;
            vnc.preset = s.preset.into();
            vnc.auth = s.auth.into();
            vnc.allow_unencrypted = s.allow_unencrypted;
            vnc.shared = s.shared;
            vnc.dynamic_resize = s.dynamic_resize;
        }
        if let Some(s) = self.ssh {
            let ssh = p.ssh.get_or_insert_with(SshSettings::default);
            ssh.auth_method = s.auth_method.into();
            ssh.key_path = s.key_path;
            ssh.keepalive_secs = s.keepalive_secs;
            ssh.font_family = s.font_family;
            ssh.font_size = s.font_size;
            ssh.scrollback_lines = s.scrollback_lines;
        }
        // `created` and `modified` are owned by the store; `extra` etc. stay from `existing`.
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use redesk_core::profile::Protocol;

    #[test]
    fn round_trip_preserves_unknown_fields_and_schema() {
        let mut stored = Profile::new("Office", Protocol::Rdp, "10.0.0.5");
        stored.schema_version = 7;
        stored
            .extra
            .insert("future".into(), toml::Value::Integer(42));
        stored
            .rdp
            .as_mut()
            .unwrap()
            .extra
            .insert("future_rdp".into(), toml::Value::Boolean(true));

        let mut edited = FfiProfile::from(&stored);
        edited.name = "Office 2".into();
        edited.rdp.as_mut().unwrap().color_depth = 16;
        let merged = edited.into_domain(Some(stored.clone())).unwrap();

        assert_eq!(merged.name, "Office 2");
        assert_eq!(merged.rdp.as_ref().unwrap().color_depth, 16);
        assert_eq!(merged.schema_version, 7);
        assert_eq!(merged.extra["future"].as_integer(), Some(42));
        assert_eq!(
            merged.rdp.as_ref().unwrap().extra["future_rdp"].as_bool(),
            Some(true)
        );
    }

    #[test]
    fn new_profile_keeps_the_given_id_and_bad_ids_are_rejected() {
        let template = Profile::new("n", Protocol::Ssh, "h");
        let ffi = FfiProfile::from(&template);
        let p = ffi.clone().into_domain(None).unwrap();
        assert_eq!(p.id, template.id);
        assert!(p.ssh.is_some());

        let bad = FfiProfile {
            id: "nope".into(),
            ..ffi.clone()
        };
        assert!(matches!(
            bad.into_domain(None),
            Err(RedeskError::InvalidInput { .. })
        ));
        let bad_group = FfiProfile {
            group: Some("x".into()),
            ..ffi
        };
        assert!(bad_group.into_domain(None).is_err());
    }

    #[test]
    fn conversion_covers_every_protocol_settings_table() {
        for protocol in Protocol::ALL {
            let p = Profile::new("n", protocol, "h");
            let ffi = FfiProfile::from(&p);
            assert_eq!(ffi.rdp.is_some(), protocol == Protocol::Rdp);
            assert_eq!(ffi.vnc.is_some(), protocol == Protocol::Vnc);
            assert_eq!(ffi.ssh.is_some(), protocol == Protocol::Ssh);
            assert_eq!(ffi.clone().into_domain(Some(p.clone())).unwrap(), p);
        }
    }
}
