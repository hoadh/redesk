//! Host-bound vault keys (RT#9).
//!
//! Target name: `redesk:{profile_id}:{field}:{binding}`.
//! `binding` = first 16 lowercase hex chars of SHA-256 over the canonical form of
//! `(host, port, user)`:
//!
//! * host: trimmed, ASCII-lowercased (IDN/unicode left as-is, no punycode conversion);
//! * port: decimal;
//! * user: exact bytes;
//! * each field is framed as `u32 big-endian byte length || bytes`, so no field value
//!   (including one containing `|` or `:`) can shift bytes into a neighbour field.

use crate::SecretError;
use sha2::{Digest, Sha256};
use std::fmt::Write;

const PREFIX: &str = "redesk";

/// Which credential of a profile a secret is. Names are stable on-disk identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretField {
    /// Login password.
    Password,
    /// Private key passphrase.
    Passphrase,
    /// API / bearer token.
    Token,
}

impl SecretField {
    /// Stable string name used inside target names. Never rename.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::Passphrase => "passphrase",
            Self::Token => "token",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        [Self::Password, Self::Passphrase, Self::Token]
            .into_iter()
            .find(|f| f.as_str() == s)
    }
}

/// 16-hex-char digest of the endpoint a secret is valid for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HostBinding(String);

impl HostBinding {
    /// Derives the binding from the endpoint triple (canonicalization in module docs).
    pub fn new(host: &str, port: u16, user: &str) -> Self {
        let mut h = Sha256::new();
        let host = host.trim().to_ascii_lowercase();
        let port = port.to_string();
        for field in [host.as_str(), port.as_str(), user] {
            h.update((field.len() as u32).to_be_bytes());
            h.update(field.as_bytes());
        }
        let digest = h.finalize();
        let mut hex = String::with_capacity(16);
        for b in &digest[..8] {
            let _ = write!(hex, "{b:02x}");
        }
        Self(hex)
    }

    /// The 16 lowercase hex characters.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn parse(s: &str) -> Result<Self, SecretError> {
        let ok = s.len() == 16 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if ok {
            Ok(Self(s.to_owned()))
        } else {
            Err(SecretError::InvalidKey("bad binding"))
        }
    }
}

/// Fully qualified vault key: profile + field + host binding.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SecretKey {
    profile_id: String,
    field: SecretField,
    binding: HostBinding,
}

fn validate_profile_id(id: &str) -> Result<(), SecretError> {
    if id.is_empty() || id.len() > 64 {
        return Err(SecretError::InvalidKey("profile id length"));
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(SecretError::InvalidKey("profile id charset"));
    }
    Ok(())
}

impl SecretKey {
    /// Builds a key. `profile_id` must be 1-64 chars of `[A-Za-z0-9_-]` (uuids qualify),
    /// which keeps `:` and wildcard characters out of target names.
    pub fn new(
        profile_id: &str,
        field: SecretField,
        binding: &HostBinding,
    ) -> Result<Self, SecretError> {
        validate_profile_id(profile_id)?;
        Ok(Self {
            profile_id: profile_id.to_owned(),
            field,
            binding: binding.clone(),
        })
    }

    /// Profile this secret belongs to.
    pub fn profile_id(&self) -> &str {
        &self.profile_id
    }

    /// Credential kind.
    pub fn field(&self) -> SecretField {
        self.field
    }

    /// Host binding.
    pub fn binding(&self) -> &HostBinding {
        &self.binding
    }

    /// Vault target name `redesk:{profile_id}:{field}:{binding}`.
    pub fn target_name(&self) -> String {
        format!(
            "{PREFIX}:{}:{}:{}",
            self.profile_id,
            self.field.as_str(),
            self.binding.0
        )
    }

    /// `redesk:{profile_id}:` prefix shared by all keys of a profile (validated).
    pub fn profile_prefix(profile_id: &str) -> Result<String, SecretError> {
        validate_profile_id(profile_id)?;
        Ok(format!("{PREFIX}:{profile_id}:"))
    }

    /// Inverse of [`Self::target_name`], for listing and cleanup.
    pub fn parse_target_name(target: &str) -> Result<Self, SecretError> {
        let mut parts = target.split(':');
        let (Some(PREFIX), Some(profile), Some(field), Some(binding), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return Err(SecretError::InvalidKey("malformed target name"));
        };
        let field = SecretField::parse(field).ok_or(SecretError::InvalidKey("unknown field"))?;
        Self::new(profile, field, &HostBinding::parse(binding)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Frozen: changing these invalidates every stored secret.
    const GOLDEN_A: &str = "49dd41fce3c32eee";
    const GOLDEN_B: &str = "8fb4155409b355e3";

    #[test]
    fn golden_vectors() {
        assert_eq!(
            HostBinding::new("example.com", 3389, "alice").as_str(),
            GOLDEN_A
        );
        assert_eq!(HostBinding::new("10.0.0.1", 22, "root").as_str(), GOLDEN_B);
    }

    #[test]
    fn canonicalization() {
        let base = HostBinding::new("example.com", 3389, "alice");
        assert_eq!(base, HostBinding::new("  EXAMPLE.Com ", 3389, "alice"));
        assert_ne!(base, HostBinding::new("example.com", 3390, "alice"));
        assert_ne!(
            base,
            HostBinding::new("example.com", 3389, "Alice"),
            "user is case-exact"
        );
        assert_ne!(base, HostBinding::new("example.org", 3389, "alice"));
    }

    #[test]
    fn separators_cannot_collide() {
        assert_ne!(
            HostBinding::new("a|1", 2, "u"),
            HostBinding::new("a", 1, "2|u")
        );
        assert_ne!(
            HostBinding::new("a", 22, "b"),
            HostBinding::new("a2", 2, "b")
        );
        assert_ne!(
            HostBinding::new("h", 1, "a:b"),
            HostBinding::new("h:a", 1, "b")
        );
    }

    #[test]
    fn target_name_roundtrip() {
        let b = HostBinding::new("h", 1, "u");
        let k = SecretKey::new("1b4e-28ba_X", SecretField::Passphrase, &b).unwrap();
        let t = k.target_name();
        assert_eq!(t, format!("redesk:1b4e-28ba_X:passphrase:{}", b.as_str()));
        assert_eq!(SecretKey::parse_target_name(&t).unwrap(), k);
    }

    #[test]
    fn rejects_bad_input() {
        let b = HostBinding::new("h", 1, "u");
        for id in ["", "a:b", "a*", "a b", &"x".repeat(65)] {
            assert!(SecretKey::new(id, SecretField::Token, &b).is_err(), "{id}");
        }
        for t in [
            "other:p:token:0123456789abcdef",
            "redesk:p:nope:0123456789abcdef",
            "redesk:p:token:0123456789ABCDEF",
            "redesk:p:token:0123",
            "redesk:p:token:0123456789abcdef:x",
            "redesk:p:token",
        ] {
            assert!(SecretKey::parse_target_name(t).is_err(), "{t}");
        }
    }
}
