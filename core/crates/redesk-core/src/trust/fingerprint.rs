//! Certificate / host-key fingerprints and the endpoint key they are pinned to.
//!
//! **What is pinned: the SHA-256 of the whole DER certificate**, not the SPKI. Reasons:
//! RDP servers present self-signed certificates and Windows regenerates the key pair together
//! with the certificate, so SPKI pinning would not survive renewal any better; and the
//! whole-certificate hash is exactly what `mstsc` and `openssl x509 -fingerprint -sha256` show,
//! so users can compare it out of band. SSH reuses the type for the SHA-256 of the host key blob
//! (the `SHA256:` value OpenSSH prints), which is why the on-disk form is `sha256:<hex>`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

use crate::error::RedeskError;
use crate::profile::model::Protocol;

/// SHA-256 digest (32 bytes) of a certificate or host key.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Fingerprint([u8; 32]);

impl Fingerprint {
    pub fn of_der(der: &[u8]) -> Self {
        Self(Sha256::digest(der).into())
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Lowercase hex without separators (64 chars).
    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Full display form: uppercase colon-separated pairs, `AB:CD:...` (95 chars).
    pub fn display_colon(&self) -> String {
        self.0
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":")
    }

    /// Short form for tight UI and logs: first and last 4 bytes, `AB:CD:EF:01…23:45:67:89`.
    /// Not for comparison by the user; the full form is shown in the trust dialog.
    pub fn compact(&self) -> String {
        let full = self.display_colon();
        format!("{}…{}", &full[..11], &full[full.len() - 11..])
    }
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "sha256:{}", self.to_hex())
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display_colon())
    }
}

impl FromStr for Fingerprint {
    type Err = RedeskError;

    /// Accepts `sha256:<hex>`, bare hex, or colon-separated hex (any case).
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let body = s.trim();
        let body = body
            .strip_prefix("sha256:")
            .or_else(|| body.strip_prefix("SHA256:"))
            .unwrap_or(body);
        let nibbles: Option<Vec<u8>> = body
            .chars()
            .filter(|c| *c != ':')
            .map(|c| c.to_digit(16).map(|d| d as u8))
            .collect();
        let nibbles = nibbles
            .filter(|n| n.len() == 64)
            .ok_or_else(|| RedeskError::invalid("fingerprint", "expected 32 hex-encoded bytes"))?;
        let mut out = [0u8; 32];
        for (slot, pair) in out
            .iter_mut()
            .zip(nibbles.iter().as_slice().windows(2).step_by(2))
        {
            *slot = (pair[0] << 4) | pair[1];
        }
        Ok(Self(out))
    }
}

impl Serialize for Fingerprint {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("sha256:{}", self.to_hex()))
    }
}

impl<'de> Deserialize<'de> for Fingerprint {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// What a pin, confirmation and security level belong to. Shared by RDP/VNC (TLS) and SSH.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TrustEndpoint {
    pub protocol: Protocol,
    /// Canonical: trimmed, lowercase, no trailing dot, no IPv6 brackets.
    host: String,
    pub port: u16,
}

impl TrustEndpoint {
    pub fn new(protocol: Protocol, host: &str, port: u16) -> Self {
        let host = host
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .trim_end_matches('.')
            .to_lowercase();
        Self {
            protocol,
            host,
            port,
        }
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// Stable map key, e.g. `rdp://server.example.com:3389` or `ssh://[::1]:22`.
    pub fn key(&self) -> String {
        if self.host.contains(':') {
            format!("{}://[{}]:{}", self.protocol.as_str(), self.host, self.port)
        } else {
            format!("{}://{}:{}", self.protocol.as_str(), self.host, self.port)
        }
    }
}

impl fmt::Display for TrustEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.key())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_der_and_round_trips_all_forms() {
        // SHA-256("abc")
        let fp = Fingerprint::of_der(b"abc");
        assert_eq!(
            fp.to_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(fp.display_colon().starts_with("BA:78:16:BF:"));
        assert_eq!(fp.display_colon().len(), 95);
        assert_eq!(fp.compact(), "BA:78:16:BF…F2:00:15:AD");
        for text in [
            fp.to_hex(),
            fp.display_colon(),
            format!("sha256:{}", fp.to_hex()),
        ] {
            assert_eq!(text.parse::<Fingerprint>().unwrap(), fp);
        }
    }

    #[test]
    fn rejects_malformed_fingerprints() {
        for bad in ["", "abc", &"zz".repeat(32), &"ab".repeat(31)] {
            assert!(bad.parse::<Fingerprint>().is_err(), "{bad}");
        }
    }

    #[test]
    fn endpoint_is_canonical() {
        let a = TrustEndpoint::new(Protocol::Rdp, " Server.Example.COM. ", 3389);
        let b = TrustEndpoint::new(Protocol::Rdp, "server.example.com", 3389);
        assert_eq!(a, b);
        assert_eq!(a.key(), "rdp://server.example.com:3389");
        assert_eq!(
            TrustEndpoint::new(Protocol::Ssh, "[::1]", 22).key(),
            "ssh://[::1]:22"
        );
        assert_ne!(
            a,
            TrustEndpoint::new(Protocol::Rdp, "server.example.com", 3390)
        );
    }
}
