//! Profile validation, run by `ProfileStore::save` and available to the UI for live feedback.
//!
//! Tunnel rule (v1): a tunnel must reference an existing **SSH** profile, and an SSH profile may
//! not itself use a tunnel. Chains therefore have length 1 and cycles are impossible. Jump-host
//! chains can be added later without a schema change (the `tunnel` field already exists).

use super::model::{Profile, Protocol};
use super::settings_descriptor::{SettingKind, descriptors};
use crate::error::{RedeskError, Result};
use crate::ids::ProfileId;
use crate::prompt::server_text::is_invisible_or_bidi;

pub const MAX_NAME_LEN: usize = 128;
pub const MAX_HOST_LEN: usize = 253;
pub const MAX_USERNAME_LEN: usize = 256;
pub const MAX_TAGS: usize = 32;
pub const MAX_TAG_LEN: usize = 64;

/// Validates `profile`. `protocol_of` resolves other profiles (for tunnel references).
pub fn validate_profile(
    profile: &Profile,
    protocol_of: &dyn Fn(ProfileId) -> Option<Protocol>,
) -> Result<()> {
    let name = profile.name.trim();
    if name.is_empty() {
        return Err(RedeskError::invalid("name", "must not be empty"));
    }
    check_text("name", name, MAX_NAME_LEN)?;

    let host = &profile.host;
    if host.is_empty() {
        return Err(RedeskError::invalid("host", "must not be empty"));
    }
    if host.chars().count() > MAX_HOST_LEN {
        return Err(RedeskError::invalid(
            "host",
            format!("longer than {MAX_HOST_LEN} characters"),
        ));
    }
    if host
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || is_invisible_or_bidi(c))
    {
        return Err(RedeskError::invalid(
            "host",
            "must not contain whitespace, control, bidi or invisible characters",
        ));
    }

    if profile.port == 0 {
        return Err(RedeskError::invalid("port", "must be between 1 and 65535"));
    }
    check_text("username", &profile.username, MAX_USERNAME_LEN)?;

    if profile.tags.len() > MAX_TAGS {
        return Err(RedeskError::invalid(
            "tags",
            format!("more than {MAX_TAGS} tags"),
        ));
    }
    for tag in &profile.tags {
        if tag.trim().is_empty() {
            return Err(RedeskError::invalid("tags", "tag must not be empty"));
        }
        check_text("tags", tag, MAX_TAG_LEN)?;
    }

    validate_tunnel(profile, protocol_of)?;
    validate_settings(profile)
}

fn check_text(field: &str, value: &str, max_chars: usize) -> Result<()> {
    if value.chars().count() > max_chars {
        return Err(RedeskError::invalid(
            field,
            format!("longer than {max_chars} characters"),
        ));
    }
    // Bidi overrides / zero-width characters let an imported profile spoof what the list, the
    // editor and the trust dialog show (RT#5). Ordinary Unicode letters stay allowed.
    if value
        .chars()
        .any(|c| c.is_control() || is_invisible_or_bidi(c))
    {
        return Err(RedeskError::invalid(
            field,
            "must not contain control, bidi or invisible characters",
        ));
    }
    Ok(())
}

fn validate_tunnel(
    profile: &Profile,
    protocol_of: &dyn Fn(ProfileId) -> Option<Protocol>,
) -> Result<()> {
    let Some(tunnel) = profile.tunnel else {
        return Ok(());
    };
    if profile.protocol == Protocol::Ssh {
        return Err(RedeskError::invalid(
            "tunnel",
            "an SSH profile cannot use a tunnel",
        ));
    }
    if tunnel == profile.id {
        return Err(RedeskError::invalid(
            "tunnel",
            "a profile cannot tunnel through itself",
        ));
    }
    match protocol_of(tunnel) {
        Some(Protocol::Ssh) => Ok(()),
        Some(_) => Err(RedeskError::invalid(
            "tunnel",
            "tunnel profile must be an SSH profile",
        )),
        None => Err(RedeskError::invalid(
            "tunnel",
            "tunnel profile does not exist",
        )),
    }
}

/// Checks the active protocol's settings against their descriptors.
fn validate_settings(profile: &Profile) -> Result<()> {
    let Some(table) = profile.settings_table() else {
        return Err(RedeskError::invalid(
            profile.protocol.as_str(),
            "settings are missing",
        ));
    };
    for desc in descriptors(profile.protocol) {
        let Some(value) = table.get(desc.key) else {
            continue;
        };
        let field = format!("{}.{}", profile.protocol.as_str(), desc.key);
        let ok = match desc.kind {
            SettingKind::Bool => true,
            SettingKind::Int { min, max } => {
                value.as_integer().is_some_and(|v| (min..=max).contains(&v))
            }
            SettingKind::IntChoice { options } => {
                value.as_integer().is_some_and(|v| options.contains(&v))
            }
            SettingKind::Enum { options } => value.as_str().is_some_and(|v| options.contains(&v)),
            SettingKind::Text { max_len } => value.as_str().is_some_and(|v| {
                v.chars().count() <= max_len
                    && !v.chars().any(|c| c.is_control() || is_invisible_or_bidi(c))
            }),
        };
        if !ok {
            return Err(RedeskError::invalid(field, "value out of range"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    type Mutation = Box<dyn Fn(&mut Profile)>;

    fn none(_: ProfileId) -> Option<Protocol> {
        None
    }

    fn valid() -> Profile {
        Profile::new("Office", Protocol::Rdp, "host.example")
    }

    fn field_of(err: RedeskError) -> String {
        match err {
            RedeskError::InvalidInput { field, .. } => field,
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn accepts_valid_and_rejects_bad_fields() {
        assert!(validate_profile(&valid(), &none).is_ok());
        let cases: Vec<(&str, Mutation)> = vec![
            ("name", Box::new(|p| p.name = "  ".into())),
            ("name", Box::new(|p| p.name = "x".repeat(MAX_NAME_LEN + 1))),
            ("host", Box::new(|p| p.host.clear())),
            ("host", Box::new(|p| p.host = "a b".into())),
            ("host", Box::new(|p| p.host = "a\u{7}b".into())),
            ("port", Box::new(|p| p.port = 0)),
            ("tags", Box::new(|p| p.tags = vec![String::new()])),
            (
                "rdp.color_depth",
                Box::new(|p| p.rdp.as_mut().unwrap().color_depth = 8),
            ),
            (
                "rdp.width",
                Box::new(|p| p.rdp.as_mut().unwrap().width = 10),
            ),
        ];
        for (field, mutate) in cases {
            let mut p = valid();
            mutate(&mut p);
            assert_eq!(field_of(validate_profile(&p, &none).unwrap_err()), field);
        }
    }

    #[test]
    fn bidi_and_invisible_characters_are_rejected_but_unicode_letters_pass() {
        for bad in [
            "\u{202E}",
            "\u{2066}",
            "\u{200B}",
            "\u{200D}",
            "\u{FEFF}",
            "\u{3164}",
            "\u{E0041}",
        ] {
            let cases: Vec<(&str, Mutation)> = vec![
                ("name", Box::new(move |p| p.name = format!("Pay{bad}roll"))),
                ("host", Box::new(move |p| p.host = format!("ho{bad}st"))),
                (
                    "username",
                    Box::new(move |p| p.username = format!("ad{bad}min")),
                ),
                ("tags", Box::new(move |p| p.tags = vec![format!("t{bad}g")])),
            ];
            for (field, mutate) in cases {
                let mut p = valid();
                mutate(&mut p);
                assert_eq!(
                    field_of(validate_profile(&p, &none).unwrap_err()),
                    field,
                    "{bad:?}"
                );
            }
        }
        let mut p = valid();
        p.name = "Büro Zürich \u{2014} 東京 مرحبا Ñandú".into();
        p.username = "José".into();
        p.tags = vec!["café".into()];
        assert!(validate_profile(&p, &none).is_ok());
    }

    #[test]
    fn tunnel_rules() {
        let ssh = ProfileId::new();
        let lookup = |id: ProfileId| (id == ssh).then_some(Protocol::Ssh);
        let mut p = valid();
        p.tunnel = Some(ssh);
        assert!(validate_profile(&p, &lookup).is_ok());
        p.tunnel = Some(ProfileId::new());
        assert_eq!(
            field_of(validate_profile(&p, &lookup).unwrap_err()),
            "tunnel"
        );
        p.tunnel = Some(p.id);
        assert_eq!(
            field_of(validate_profile(&p, &lookup).unwrap_err()),
            "tunnel"
        );
        let mut s = Profile::new("jump", Protocol::Ssh, "h");
        s.tunnel = Some(ssh);
        assert_eq!(
            field_of(validate_profile(&s, &lookup).unwrap_err()),
            "tunnel"
        );
    }
}
