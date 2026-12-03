//! Declarative per-protocol setting descriptors. The profile editor renders from these and
//! validation checks saved values against them, so there is one source of truth for ranges.
//!
//! `key` is the field name inside the protocol's settings table (`[rdp]`, `[vnc]`, `[ssh]`).
//! Tests assert the descriptor list and the settings structs stay in sync (both directions).

use super::model::Protocol;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKind {
    Bool,
    Int {
        min: i64,
        max: i64,
    },
    IntChoice {
        options: &'static [i64],
    },
    /// String enum; options are the serialized (snake_case) names.
    Enum {
        options: &'static [&'static str],
    },
    Text {
        max_len: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingValue {
    Bool(bool),
    Int(i64),
    Text(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingDescriptor {
    pub key: &'static str,
    /// UI string-table key for the label, e.g. `setting.rdp.color_depth`.
    pub label_key: &'static str,
    pub kind: SettingKind,
    pub default: SettingValue,
    pub protocol: Protocol,
    /// Editor section key: `display`, `security`, `input`, `audio`, `terminal`, ...
    pub section: &'static str,
}

const fn d(
    protocol: Protocol,
    section: &'static str,
    key: &'static str,
    label_key: &'static str,
    kind: SettingKind,
    default: SettingValue,
) -> SettingDescriptor {
    SettingDescriptor {
        key,
        label_key,
        kind,
        default,
        protocol,
        section,
    }
}

use Protocol::{Rdp, Ssh, Vnc};
use SettingKind as K;
use SettingValue as V;

static RDP: &[SettingDescriptor] = &[
    d(
        Rdp,
        "display",
        "resolution_mode",
        "setting.rdp.resolution_mode",
        K::Enum {
            options: &["fit_window", "fixed"],
        },
        V::Text("fit_window"),
    ),
    d(
        Rdp,
        "display",
        "width",
        "setting.rdp.width",
        K::Int {
            min: 640,
            max: 7680,
        },
        V::Int(1920),
    ),
    d(
        Rdp,
        "display",
        "height",
        "setting.rdp.height",
        K::Int {
            min: 480,
            max: 4320,
        },
        V::Int(1080),
    ),
    d(
        Rdp,
        "display",
        "color_depth",
        "setting.rdp.color_depth",
        K::IntChoice {
            options: &[15, 16, 24, 32],
        },
        V::Int(32),
    ),
    d(
        Rdp,
        "display",
        "multimon",
        "setting.rdp.multimon",
        K::Bool,
        V::Bool(false),
    ),
    d(
        Rdp,
        "security",
        "nla_required",
        "setting.rdp.nla_required",
        K::Bool,
        V::Bool(true),
    ),
    d(
        Rdp,
        "security",
        "gateway_enabled",
        "setting.rdp.gateway_enabled",
        K::Bool,
        V::Bool(false),
    ),
    d(
        Rdp,
        "input",
        "clipboard",
        "setting.rdp.clipboard",
        K::Bool,
        V::Bool(true),
    ),
    d(
        Rdp,
        "audio",
        "audio",
        "setting.rdp.audio",
        K::Enum {
            options: &["local", "remote", "off"],
        },
        V::Text("local"),
    ),
];

static VNC: &[SettingDescriptor] = &[
    d(
        Vnc,
        "display",
        "preset",
        "setting.vnc.preset",
        K::Enum {
            options: &["best", "balanced", "low_bandwidth", "custom"],
        },
        V::Text("balanced"),
    ),
    d(
        Vnc,
        "display",
        "dynamic_resize",
        "setting.vnc.dynamic_resize",
        K::Bool,
        V::Bool(true),
    ),
    d(
        Vnc,
        "security",
        "auth",
        "setting.vnc.auth",
        K::Enum {
            options: &["password", "none"],
        },
        V::Text("password"),
    ),
    d(
        Vnc,
        "security",
        "allow_unencrypted",
        "setting.vnc.allow_unencrypted",
        K::Bool,
        V::Bool(false),
    ),
    d(
        Vnc,
        "connection",
        "shared",
        "setting.vnc.shared",
        K::Bool,
        V::Bool(true),
    ),
    d(
        Vnc,
        "display",
        "encoding",
        "setting.vnc.encoding",
        K::Enum {
            options: &["auto", "zrle", "tight", "raw"],
        },
        V::Text("auto"),
    ),
    d(
        Vnc,
        "display",
        "quality",
        "setting.vnc.quality",
        K::Int { min: 0, max: 9 },
        V::Int(6),
    ),
    d(
        Vnc,
        "display",
        "compression",
        "setting.vnc.compression",
        K::Int { min: 0, max: 9 },
        V::Int(6),
    ),
    d(
        Vnc,
        "display",
        "show_remote_cursor",
        "setting.vnc.show_remote_cursor",
        K::Bool,
        V::Bool(true),
    ),
    d(
        Vnc,
        "input",
        "view_only",
        "setting.vnc.view_only",
        K::Bool,
        V::Bool(false),
    ),
    d(
        Vnc,
        "input",
        "clipboard",
        "setting.vnc.clipboard",
        K::Bool,
        V::Bool(true),
    ),
];

static SSH: &[SettingDescriptor] = &[
    d(
        Ssh,
        "authentication",
        "auth_method",
        "setting.ssh.auth_method",
        K::Enum {
            options: &["password", "key", "agent"],
        },
        V::Text("password"),
    ),
    d(
        Ssh,
        "authentication",
        "key_path",
        "setting.ssh.key_path",
        K::Text { max_len: 1024 },
        V::Text(""),
    ),
    d(
        Ssh,
        "connection",
        "keepalive_secs",
        "setting.ssh.keepalive_secs",
        K::Int { min: 0, max: 3600 },
        V::Int(30),
    ),
    d(
        Ssh,
        "terminal",
        "font_family",
        "setting.ssh.font_family",
        K::Text { max_len: 64 },
        V::Text("Cascadia Mono"),
    ),
    d(
        Ssh,
        "terminal",
        "font_size",
        "setting.ssh.font_size",
        K::Int { min: 6, max: 72 },
        V::Int(12),
    ),
    d(
        Ssh,
        "terminal",
        "scrollback_lines",
        "setting.ssh.scrollback_lines",
        K::Int {
            min: 0,
            max: 1_000_000,
        },
        V::Int(10_000),
    ),
];

/// Descriptors of one protocol, in editor order.
pub fn descriptors(protocol: Protocol) -> &'static [SettingDescriptor] {
    match protocol {
        Protocol::Rdp => RDP,
        Protocol::Vnc => VNC,
        Protocol::Ssh => SSH,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{RdpSettings, SshSettings, VncSettings};

    fn default_table(protocol: Protocol) -> toml::Table {
        let value = match protocol {
            Protocol::Rdp => toml::Value::try_from(RdpSettings::default()),
            Protocol::Vnc => toml::Value::try_from(VncSettings::default()),
            Protocol::Ssh => toml::Value::try_from(SshSettings::default()),
        };
        value.unwrap().try_into().unwrap()
    }

    #[test]
    fn descriptors_and_default_settings_agree_both_ways() {
        for protocol in Protocol::ALL {
            let table = default_table(protocol);
            let list = descriptors(protocol);
            for desc in list {
                assert_eq!(desc.protocol, protocol);
                let value = table
                    .get(desc.key)
                    .unwrap_or_else(|| panic!("{protocol:?}: no field for key {}", desc.key));
                match desc.default {
                    SettingValue::Bool(b) => assert_eq!(value.as_bool(), Some(b), "{}", desc.key),
                    SettingValue::Int(i) => assert_eq!(value.as_integer(), Some(i), "{}", desc.key),
                    SettingValue::Text(s) => assert_eq!(value.as_str(), Some(s), "{}", desc.key),
                }
            }
            for key in table.keys() {
                assert!(
                    list.iter().any(|d| d.key == key),
                    "{protocol:?}: field {key} has no descriptor"
                );
            }
            let mut keys: Vec<_> = list.iter().map(|d| d.key).collect();
            keys.sort_unstable();
            keys.dedup();
            assert_eq!(keys.len(), list.len(), "duplicate keys");
        }
    }
}
