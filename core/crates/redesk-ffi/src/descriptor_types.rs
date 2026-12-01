//! Declarative setting descriptors: the profile editor renders its fields from these.

use redesk_core::profile::{SettingDescriptor, SettingKind, SettingValue, descriptors};

use crate::common_types::FfiProtocol;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiSettingKind {
    Bool,
    Int {
        min: i64,
        max: i64,
    },
    IntChoice {
        options: Vec<i64>,
    },
    /// String enum; options are the serialized (snake_case) names.
    Enum {
        options: Vec<String>,
    },
    Text {
        max_len: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiSettingValue {
    Bool { value: bool },
    Int { value: i64 },
    Text { value: String },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiSettingDescriptor {
    /// Field name inside the protocol's settings table (`[rdp]`, `[vnc]`, `[ssh]`).
    pub key: String,
    /// UI string-table key for the label.
    pub label_key: String,
    pub kind: FfiSettingKind,
    pub default_value: FfiSettingValue,
    pub protocol: FfiProtocol,
    /// Editor section key: `display`, `security`, `input`, `audio`, `terminal`, ...
    pub section: String,
}

impl From<&SettingDescriptor> for FfiSettingDescriptor {
    fn from(d: &SettingDescriptor) -> Self {
        let kind = match d.kind {
            SettingKind::Bool => FfiSettingKind::Bool,
            SettingKind::Int { min, max } => FfiSettingKind::Int { min, max },
            SettingKind::IntChoice { options } => FfiSettingKind::IntChoice {
                options: options.to_vec(),
            },
            SettingKind::Enum { options } => FfiSettingKind::Enum {
                options: options.iter().map(|o| (*o).to_owned()).collect(),
            },
            SettingKind::Text { max_len } => FfiSettingKind::Text {
                max_len: u32::try_from(max_len).unwrap_or(u32::MAX),
            },
        };
        let default_value = match d.default {
            SettingValue::Bool(value) => FfiSettingValue::Bool { value },
            SettingValue::Int(value) => FfiSettingValue::Int { value },
            SettingValue::Text(value) => FfiSettingValue::Text {
                value: value.to_owned(),
            },
        };
        Self {
            key: d.key.to_owned(),
            label_key: d.label_key.to_owned(),
            kind,
            default_value,
            protocol: d.protocol.into(),
            section: d.section.to_owned(),
        }
    }
}

/// Descriptors of `protocol`, in editor order.
pub fn descriptors_for(protocol: FfiProtocol) -> Vec<FfiSettingDescriptor> {
    descriptors(protocol.into())
        .iter()
        .map(FfiSettingDescriptor::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use redesk_core::profile::Protocol;

    #[test]
    fn every_protocol_has_descriptors_with_matching_protocol() {
        for p in Protocol::ALL {
            let list = descriptors_for(p.into());
            assert!(!list.is_empty());
            assert!(list.iter().all(|d| d.protocol == FfiProtocol::from(p)));
        }
    }

    #[test]
    fn kinds_and_defaults_convert() {
        let rdp = descriptors_for(FfiProtocol::Rdp);
        let res = rdp.iter().find(|d| d.key == "resolution_mode").unwrap();
        assert!(matches!(&res.kind, FfiSettingKind::Enum { options } if options.len() == 2));
        assert_eq!(
            res.default_value,
            FfiSettingValue::Text {
                value: "fit_window".into()
            }
        );
        assert!(
            rdp.iter()
                .any(|d| matches!(d.kind, FfiSettingKind::Int { .. }))
        );
        assert!(rdp.iter().any(|d| matches!(d.kind, FfiSettingKind::Bool)));
    }
}
