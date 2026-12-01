//! Small value types shared by several exported APIs.

use redesk_core::profile::Protocol;
use redesk_core::prompt::ServerText;
use redesk_core::trust::{Fingerprint, SecurityLevel, TrustEndpoint};

use redesk_core::RedeskError;

/// Parses an id string from the foreign side; the error names the argument.
pub fn parse_id<T: std::str::FromStr>(field: &str, text: &str) -> Result<T, RedeskError> {
    text.trim()
        .parse()
        .map_err(|_| RedeskError::invalid(field, "not a valid id"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiProtocol {
    Rdp,
    Vnc,
    Ssh,
}

impl From<Protocol> for FfiProtocol {
    fn from(p: Protocol) -> Self {
        match p {
            Protocol::Rdp => Self::Rdp,
            Protocol::Vnc => Self::Vnc,
            Protocol::Ssh => Self::Ssh,
        }
    }
}

impl From<FfiProtocol> for Protocol {
    fn from(p: FfiProtocol) -> Self {
        match p {
            FfiProtocol::Rdp => Self::Rdp,
            FfiProtocol::Vnc => Self::Vnc,
            FfiProtocol::Ssh => Self::Ssh,
        }
    }
}

/// Text that came from a remote server (logon message, disconnect text, desktop name,
/// kbd-interactive instructions). Already sanitized (control and bidi characters removed,
/// length capped). **Always render with the label**: use `display` (English) or
/// `label_key` + `text` when localizing. It must never look like app UI.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiServerText {
    pub text: String,
    /// Label + text, e.g. `Message from server: ...`.
    pub display: String,
    /// String-table key of the label.
    pub label_key: String,
}

impl From<&ServerText> for FfiServerText {
    fn from(t: &ServerText) -> Self {
        Self {
            text: t.text().to_owned(),
            display: t.display(),
            label_key: ServerText::LABEL_KEY.to_owned(),
        }
    }
}

/// SHA-256 certificate / host key fingerprint.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiFingerprint {
    /// 64 lowercase hex characters.
    pub sha256_hex: String,
    /// `AB:CD:...` form for the dialog.
    pub display: String,
}

impl From<&Fingerprint> for FfiFingerprint {
    fn from(f: &Fingerprint) -> Self {
        Self {
            sha256_hex: f.to_hex(),
            display: f.display_colon(),
        }
    }
}

/// Host a pin / confirmation / security level belongs to. `host` is canonical (lowercase, no
/// trailing dot, no IPv6 brackets).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiTrustEndpoint {
    pub protocol: FfiProtocol,
    pub host: String,
    pub port: u16,
}

impl From<&TrustEndpoint> for FfiTrustEndpoint {
    fn from(e: &TrustEndpoint) -> Self {
        Self {
            protocol: e.protocol.into(),
            host: e.host().to_owned(),
            port: e.port,
        }
    }
}

impl FfiTrustEndpoint {
    pub fn to_domain(&self) -> Result<TrustEndpoint, RedeskError> {
        if self.host.trim().is_empty() {
            return Err(RedeskError::invalid("host", "must not be empty"));
        }
        if self.port == 0 {
            return Err(RedeskError::invalid("port", "must be between 1 and 65535"));
        }
        Ok(TrustEndpoint::new(
            self.protocol.into(),
            &self.host,
            self.port,
        ))
    }
}

/// Negotiated security level; higher `rank` is stronger within a protocol.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiSecurityLevel {
    pub protocol: FfiProtocol,
    pub rank: u8,
    /// Stable machine label such as `hybrid-ex`.
    pub label: String,
}

impl From<&SecurityLevel> for FfiSecurityLevel {
    fn from(l: &SecurityLevel) -> Self {
        Self {
            protocol: l.protocol.into(),
            rank: l.rank,
            label: l.label.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_round_trips() {
        for p in Protocol::ALL {
            assert_eq!(Protocol::from(FfiProtocol::from(p)), p);
        }
    }

    #[test]
    fn server_text_is_labelled() {
        let t = FfiServerText::from(&ServerText::sanitize("hello\u{7}"));
        assert_eq!(t.text, "hello");
        assert!(t.display.ends_with("hello") && t.display.len() > t.text.len());
        assert_eq!(t.label_key, "server_text.label");
    }

    #[test]
    fn endpoint_is_validated_and_canonicalized() {
        let ep = FfiTrustEndpoint {
            protocol: FfiProtocol::Rdp,
            host: " Host.Example.COM. ".into(),
            port: 3389,
        };
        assert_eq!(ep.to_domain().unwrap().host(), "host.example.com");
        let bad = FfiTrustEndpoint {
            port: 0,
            ..ep.clone()
        };
        assert!(bad.to_domain().is_err());
        let empty = FfiTrustEndpoint {
            host: " ".into(),
            ..ep
        };
        assert!(empty.to_domain().is_err());
    }
}
