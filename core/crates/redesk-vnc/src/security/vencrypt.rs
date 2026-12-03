//! VeNCrypt 0.2 (security type 19): version exchange, subtype list + ack byte, TLS upgrade, then the
//! sub-authentication inside TLS. Public rfbproto description; no code taken from any viewer.
//!
//! Only the X509 subtypes are supported (X509None 260, X509Vnc 261, X509Plain 262): rustls has no
//! anonymous DH, so TLSNone/TLSVnc/TLSPlain (257..259) fail with a clear message, and Plain (256,
//! cleartext password, no TLS) is refused outright.
//!
//! Trust order: TLS handshake -> `trust_certificate` (pin / first connect / downgrade memory) ->
//! credentials resolved -> `authenticating` -> credentials sent.

use redesk_core::profile::VncAuthMode;
use redesk_core::trust::VncSecurity;

use super::tls;
use super::{AuthContext, Policy, SecurityHost, read_security_result, vnc_auth_exchange};
use crate::error::VncError;
use crate::error_map::{ConnectError, ConnectResult, Refusal};

use crate::stream::{Io, within};
use zeroize::Zeroizing;

pub const SUB_PLAIN: u32 = 256;
pub const SUB_TLS_NONE: u32 = 257;
pub const SUB_TLS_VNC: u32 = 258;
pub const SUB_TLS_PLAIN: u32 = 259;
pub const SUB_X509_NONE: u32 = 260;
pub const SUB_X509_VNC: u32 = 261;
pub const SUB_X509_PLAIN: u32 = 262;
pub const SUB_X509_SASL: u32 = 263;
pub const SUB_TLS_SASL: u32 = 264;

/// Highest VeNCrypt version this client speaks.
const VERSION: (u8, u8) = (0, 2);

/// Picks the subtype. Pure: unit-tested table.
pub fn choose_subtype(offered: &[u32], p: &Policy) -> Result<u32, ConnectError> {
    let has = |t: u32| offered.contains(&t);
    if p.auth == VncAuthMode::None && has(SUB_X509_NONE) {
        return Ok(SUB_X509_NONE);
    }
    // Plain carries a user name; without one in the profile the VNC password flavour is the
    // better fit.
    let order = if p.has_username {
        [SUB_X509_PLAIN, SUB_X509_VNC]
    } else {
        [SUB_X509_VNC, SUB_X509_PLAIN]
    };
    if let Some(t) = order.into_iter().find(|&t| has(t)) {
        return Ok(t);
    }
    if has(SUB_X509_NONE) {
        return Err(ConnectError::Refused(Refusal::AuthStripped));
    }
    if offered
        .iter()
        .any(|t| matches!(*t, SUB_TLS_NONE | SUB_TLS_VNC | SUB_TLS_PLAIN))
    {
        return Err(ConnectError::Refused(Refusal::AnonTlsOnly));
    }
    if has(SUB_PLAIN) {
        return Err(ConnectError::Refused(Refusal::PlainRefused));
    }
    // SASL types and anything unknown: treated like anonymous TLS (nothing this client can do).
    let _ = (SUB_X509_SASL, SUB_TLS_SASL);
    Err(ConnectError::Refused(Refusal::AnonTlsOnly))
}

pub async fn run<H: SecurityHost>(
    mut io: Io,
    cx: &AuthContext<'_, H>,
) -> ConnectResult<(Io, VncSecurity)> {
    let AuthContext {
        version,
        policy,
        host,
        limits,
        tls: tls_options,
        ..
    } = *cx;
    let io_timeout = io.step_timeout;

    // Version.
    let major = io.u8().await?;
    let minor = io.u8().await?;
    if (major, minor) < VERSION {
        return Err(VncError::unsupported(format!("VeNCrypt version {major}.{minor}")).into());
    }
    io.send(&[VERSION.0, VERSION.1]).await?;
    if io.u8().await? != 0 {
        return Err(VncError::protocol("server rejected VeNCrypt version 0.2").into());
    }

    // Subtypes.
    let count = usize::from(io.u8().await?);
    if count == 0 {
        return Err(VncError::protocol("VeNCrypt: empty subtype list").into());
    }
    let mut offered = Vec::with_capacity(count);
    for _ in 0..count {
        offered.push(io.u32().await?);
    }
    let subtype = match choose_subtype(&offered, policy) {
        Ok(s) => s,
        Err(e) => {
            let any_x509 = offered
                .iter()
                .any(|t| matches!(*t, SUB_X509_NONE | SUB_X509_VNC | SUB_X509_PLAIN));
            // Nothing usable in VeNCrypt, but the server also offered an allowed type: RFB
            // cannot back out of type 19, so the caller reconnects without it.
            if !any_x509 && cx.vencrypt_fallback {
                return Err(ConnectError::RestartWithoutVeNCrypt);
            }
            return Err(e);
        }
    };
    io.send(&subtype.to_be_bytes()).await?;
    // The server confirms the subtype with a single byte: 1 = accepted.
    if io.u8().await? != 1 {
        return Err(VncError::protocol("server refused the VeNCrypt subtype").into());
    }

    // TLS, then the trust decision before any credential.
    let stream = io.into_stream()?;
    let (stream, captured) = within(
        io_timeout,
        tls::upgrade(stream, host.server_name(), tls_options),
    )
    .await?;
    let mut io = Io::with_timeout(stream, io_timeout);
    host.trust_certificate(
        &captured.leaf_der,
        captured.chain,
        VncSecurity::VeNCryptX509,
    )
    .await?;

    match subtype {
        SUB_X509_NONE => {
            if version.has_none_result() {
                read_security_result(&mut io, version, limits, false).await?;
            }
        }
        SUB_X509_VNC => {
            let creds = host.credentials().await?;
            vnc_auth_exchange(&mut io, version, host, creds, limits).await?;
        }
        _ => {
            // X509Plain: user and password, cleartext inside TLS.
            let creds = host.credentials().await?;
            let password = creds
                .password
                .ok_or_else(|| VncError::AuthFailed("no password available".into()))?;
            host.authenticating();
            let (user, pass) = (creds.username.as_bytes(), password.expose().as_bytes());
            let mut msg = Zeroizing::new(Vec::with_capacity(8 + user.len() + pass.len()));
            msg.extend_from_slice(&u32::try_from(user.len()).unwrap_or(u32::MAX).to_be_bytes());
            msg.extend_from_slice(&u32::try_from(pass.len()).unwrap_or(u32::MAX).to_be_bytes());
            msg.extend_from_slice(user);
            msg.extend_from_slice(pass);
            io.send(&msg).await?;
            read_security_result(&mut io, version, limits, true).await?;
        }
    }
    Ok((io, VncSecurity::VeNCryptX509))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(auth: VncAuthMode, username: bool) -> Policy {
        Policy {
            auth,
            allow_unencrypted: false,
            via_tunnel: false,
            has_username: username,
        }
    }
    const PW: VncAuthMode = VncAuthMode::Password;

    #[test]
    fn strongest_x509_subtype_wins() {
        let all = [SUB_X509_NONE, SUB_X509_VNC, SUB_X509_PLAIN];
        assert_eq!(
            choose_subtype(&all, &policy(PW, true)).unwrap(),
            SUB_X509_PLAIN
        );
        assert_eq!(
            choose_subtype(&all, &policy(PW, false)).unwrap(),
            SUB_X509_VNC
        );
        assert_eq!(
            choose_subtype(&[SUB_X509_PLAIN], &policy(PW, false)).unwrap(),
            SUB_X509_PLAIN
        );
        assert_eq!(
            choose_subtype(&all, &policy(VncAuthMode::None, false)).unwrap(),
            SUB_X509_NONE
        );
    }

    #[test]
    fn x509_none_alone_is_refused_for_a_password_profile() {
        let err = choose_subtype(&[SUB_X509_NONE], &policy(PW, true)).unwrap_err();
        assert!(matches!(err, ConnectError::Refused(Refusal::AuthStripped)));
    }

    #[test]
    fn anonymous_tls_is_unsupported_and_says_so() {
        let err = choose_subtype(&[SUB_TLS_VNC, SUB_TLS_NONE], &policy(PW, false)).unwrap_err();
        assert!(matches!(err, ConnectError::Refused(Refusal::AnonTlsOnly)));
    }

    #[test]
    fn plain_without_tls_is_refused() {
        let err = choose_subtype(&[SUB_PLAIN], &policy(PW, true)).unwrap_err();
        assert!(matches!(err, ConnectError::Refused(Refusal::PlainRefused)));
        // Mixed: an anonymous-TLS offer is reported before the Plain refusal.
        let err = choose_subtype(&[SUB_PLAIN, SUB_TLS_PLAIN], &policy(PW, true)).unwrap_err();
        assert!(matches!(err, ConnectError::Refused(Refusal::AnonTlsOnly)));
        assert!(choose_subtype(&[SUB_X509_SASL, SUB_TLS_SASL], &policy(PW, true)).is_err());
    }
}
