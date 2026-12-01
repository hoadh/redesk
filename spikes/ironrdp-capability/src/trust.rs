//! Server-certificate trust decision (RT#9): the pin is checked FIRST, then the chain.
//!
//! A pinned host never falls through to CA trust, and a changed pin blocks even if the
//! chain is valid. The decision runs after TLS and before CredSSP/ClientInfo (see `conn.rs`).

use anyhow::{Context, Result};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::RootCertStore;
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub type Fingerprint = [u8; 32];

pub fn fingerprint(cert_der: &[u8]) -> Fingerprint {
    Sha256::digest(cert_der).into()
}

pub fn hex(fp: &Fingerprint) -> String {
    fp.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn parse_hex_pin(s: &str) -> Result<Fingerprint> {
    let s: String = s.chars().filter(|c| *c != ':').collect();
    anyhow::ensure!(
        s.len() == 64 && s.is_ascii(),
        "pin must be 64 hex chars (SHA-256)"
    );
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).context("pin is not hex")?;
    }
    Ok(out)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    AcceptPinned,
    AcceptChain,
    RejectPinMismatch,
    /// No pin and the chain is not trusted: ask the user (async UI in the product).
    AskUser,
}

/// Pure decision function. Order matters: pin before chain.
pub fn decide(
    stored_pin: Option<&Fingerprint>,
    presented: &Fingerprint,
    chain_ok: bool,
) -> Decision {
    match stored_pin {
        Some(pin) if pin == presented => Decision::AcceptPinned,
        Some(_) => Decision::RejectPinMismatch,
        None if chain_ok => Decision::AcceptChain,
        None => Decision::AskUser,
    }
}

/// Simulated answer of the (async) user prompt used when `AskUser` is returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserAnswer {
    Accept,
    Reject,
}

/// Validate the presented chain against the OS root store for `server_name` (post-handshake).
/// Sync and cheap: `verify_server_cert` does no I/O.
pub fn verify_chain(chain: &[CertificateDer<'static>], server_name: &str) -> Result<(), String> {
    let (leaf, inters) = chain.split_first().ok_or("empty chain")?;
    let mut roots = RootCertStore::empty();
    for cert in rustls_native_certs::load_native_certs().certs {
        let _ = roots.add(cert); // unparsable OS roots are skipped, not fatal
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
        .build()
        .map_err(|e| format!("verifier build: {e}"))?;
    let name =
        ServerName::try_from(server_name.to_owned()).map_err(|e| format!("server name: {e}"))?;
    rustls::client::danger::ServerCertVerifier::verify_server_cert(
        verifier.as_ref(),
        leaf,
        inters,
        &name,
        &[],
        UnixTime::now(),
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Fingerprint = [1; 32];
    const B: Fingerprint = [2; 32];

    #[test]
    fn pin_match_accepts_even_if_chain_bad() {
        assert_eq!(decide(Some(&A), &A, false), Decision::AcceptPinned);
    }

    #[test]
    fn pin_mismatch_rejects_even_if_chain_valid() {
        assert_eq!(decide(Some(&A), &B, true), Decision::RejectPinMismatch);
    }

    #[test]
    fn no_pin_valid_chain_accepts() {
        assert_eq!(decide(None, &A, true), Decision::AcceptChain);
    }

    #[test]
    fn no_pin_bad_chain_asks_user() {
        assert_eq!(decide(None, &A, false), Decision::AskUser);
    }

    #[test]
    fn pin_hex_roundtrip_and_validation() {
        let h = hex(&A);
        assert_eq!(parse_hex_pin(&h).unwrap(), A);
        assert!(parse_hex_pin("abcd").is_err());
        assert!(parse_hex_pin(&"zz".repeat(32)).is_err());
    }
}
