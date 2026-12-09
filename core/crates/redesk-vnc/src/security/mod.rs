//! Security negotiation and authentication.
//!
//! Selection policy, strongest first:
//!
//! | offered by the server | chosen | notes |
//! |---|---|---|
//! | VeNCrypt (19) | VeNCrypt, subtype X509Plain > X509Vnc > X509None | TLS with certificate trust check first |
//! | VNC auth (2) | VNC auth | needs TLS-less opt-in: SSH tunnel or `allow_unencrypted` |
//! | None (1) | None | **only** when the profile says `auth = none`, else abort (a man in the middle strips authentication that way) |
//!
//! Everything else (Tight security 16, RA2, ARD, anonymous TLS subtypes, SASL) is unsupported.
//! No credential is sent before the trust check ([`SecurityHost::trust_security`] or
//! [`SecurityHost::trust_certificate`]) returned, and secrets are resolved lazily through
//! [`SecurityHost::credentials`]: security `None` never touches them.

pub mod tls;
pub mod vencrypt;
pub mod vnc_des;

use async_trait::async_trait;
use redesk_core::profile::VncAuthMode;
use redesk_core::session::SessionError;
use redesk_core::trust::{ChainValidation, VncSecurity};
use redesk_secrets::SecretString;

use crate::error::VncError;
use crate::error_map::{ConnectError, ConnectResult, Refusal};
use crate::handshake::Version;
use crate::limits::Limits;
use crate::stream::Io;

pub const SEC_INVALID: u8 = 0;
pub const SEC_NONE: u8 = 1;
pub const SEC_VNC_AUTH: u8 = 2;
pub const SEC_VENCRYPT: u8 = 19;
/// Apple Diffie-Hellman (ARD sign-in). Not implemented; only used to pick a better hint.
pub const SEC_APPLE_DH: u8 = 30;

/// What the profile and transport allow.
#[derive(Debug, Clone, Copy)]
pub struct Policy {
    pub auth: VncAuthMode,
    pub allow_unencrypted: bool,
    /// The bytes travel through an SSH tunnel (encrypted without TLS).
    pub via_tunnel: bool,
    /// The profile has a user name (decides X509Plain vs X509Vnc).
    pub has_username: bool,
}

/// Credentials as the connector may send them.
pub struct Credentials {
    pub username: String,
    pub password: Option<SecretString>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

/// The session-layer services the handshake needs. Implemented over `ConnectContext` by the
/// connector, and by scripted hosts in tests.
#[async_trait]
pub trait SecurityHost: Send + Sync {
    /// TLS server name (the profile host, also for tunnels).
    fn server_name(&self) -> &str;
    /// Trust check for a security type without a certificate (None / VNC auth): downgrade
    /// memory only. `Err` = abort the attempt.
    async fn trust_security(&self, level: VncSecurity) -> Result<(), SessionError>;
    /// Trust check for the VeNCrypt X509 leaf certificate (DER) and how its chain validated.
    async fn trust_certificate(
        &self,
        leaf_der: &[u8],
        chain: ChainValidation,
        level: VncSecurity,
    ) -> Result<(), SessionError>;
    /// Lazy secret resolution; only called after the trust check, only when a secret is sent.
    async fn credentials(&self) -> Result<Credentials, SessionError>;
    /// Credentials are about to be sent.
    fn authenticating(&self);
}

/// Picks the top-level security type from the server's list. Pure: unit-tested table.
pub fn choose_security(offered: &[u8], p: &Policy) -> Result<u8, ConnectError> {
    let has = |t: u8| offered.contains(&t);
    if has(SEC_VENCRYPT) {
        return Ok(SEC_VENCRYPT);
    }
    if p.auth == VncAuthMode::None && has(SEC_NONE) {
        return Ok(SEC_NONE);
    }
    if has(SEC_VNC_AUTH) {
        if p.via_tunnel || p.allow_unencrypted {
            return Ok(SEC_VNC_AUTH);
        }
        return Err(ConnectError::Refused(Refusal::UnencryptedVncAuth));
    }
    if has(SEC_NONE) {
        return Err(ConnectError::Refused(Refusal::AuthStripped));
    }
    if has(SEC_APPLE_DH) {
        return Err(ConnectError::Refused(Refusal::AppleAuthOnly));
    }
    Err(VncError::unsupported(format!(
        "no supported security type (server offered {offered:?}; supported: VeNCrypt X509, \
         VNC authentication, None)"
    ))
    .into())
}

/// Everything [`authenticate`] needs besides the stream.
#[derive(Debug)]
pub struct AuthContext<'a, H> {
    pub version: Version,
    /// 3.7 / 3.8: the client sends its choice (3.3: the server already decided).
    pub send_selection: bool,
    pub policy: &'a Policy,
    pub host: &'a H,
    pub limits: &'a Limits,
    pub tls: &'a tls::TlsOptions,
    /// Another allowed security type was offered besides VeNCrypt: if VeNCrypt has no usable
    /// subtype, start over without it instead of failing.
    pub vencrypt_fallback: bool,
}

async fn send_selection(io: &mut Io, sec_type: u8, send: bool) -> crate::error::Result<()> {
    if send {
        io.send(&[sec_type]).await?;
    }
    Ok(())
}

/// Runs the chosen security type to completion. Returns the stream (re-wrapped after TLS) and
/// the level that was negotiated, for the trust memory.
pub async fn authenticate<H: SecurityHost>(
    mut io: Io,
    sec_type: u8,
    cx: &AuthContext<'_, H>,
) -> ConnectResult<(Io, VncSecurity)> {
    let AuthContext {
        version,
        send_selection: send,
        host,
        limits,
        ..
    } = *cx;
    match sec_type {
        SEC_NONE => {
            host.trust_security(VncSecurity::None).await?;
            send_selection(&mut io, sec_type, send).await?;
            // Security None has a SecurityResult only from 3.8 on.
            if version.has_none_result() {
                read_security_result(&mut io, version, limits, false).await?;
            }
            Ok((io, VncSecurity::None))
        }
        SEC_VNC_AUTH => {
            host.trust_security(VncSecurity::VncAuth).await?;
            // Credentials first: the server sends its challenge right after the selection and
            // may time out while a prompt is open.
            let creds = host.credentials().await?;
            send_selection(&mut io, sec_type, send).await?;
            vnc_auth_exchange(&mut io, version, host, creds, limits).await?;
            Ok((io, VncSecurity::VncAuth))
        }
        SEC_VENCRYPT => {
            send_selection(&mut io, sec_type, send).await?;
            vencrypt::run(io, cx).await
        }
        other => Err(VncError::unsupported(format!("security type {other}")).into()),
    }
}

/// VNC authentication round trip: challenge, DES response, SecurityResult. `creds` were resolved by
/// the caller after its trust check.
pub async fn vnc_auth_exchange<H: SecurityHost>(
    io: &mut Io,
    version: Version,
    host: &H,
    creds: Credentials,
    limits: &Limits,
) -> ConnectResult<()> {
    let password = creds
        .password
        .ok_or_else(|| VncError::AuthFailed("no password available".into()))?;
    let bytes = password.expose().as_bytes();
    if vnc_des::is_truncated(bytes) {
        tracing::warn!("VNC authentication uses only the first 8 password characters");
    }
    let mut challenge = [0u8; 16];
    io.read_exact(&mut challenge).await?;
    host.authenticating();
    let response = vnc_des::response(bytes, &challenge);
    io.send(&response).await?;
    read_security_result(io, version, limits, true).await
}

/// SecurityResult: 0 = OK. Otherwise `AuthFailed` with the reason string (3.8 sends one).
///
/// Once a non-zero result was read the outcome is `AuthFailed` whatever follows: servers close
/// right after a failed login, so a missing or truncated reason is an empty reason, not an I/O
/// error. With `sent_secret`, a connection the server closed cleanly (EOF) before the result
/// arrived counts as a refused login too (some servers just hang up on a bad password). A reset
/// or abort stays a network error: it is ambiguous, and a blip during auto-reconnect must stay
/// retryable instead of ending the session as a failed login.
pub async fn read_security_result(
    io: &mut Io,
    version: Version,
    limits: &Limits,
    sent_secret: bool,
) -> ConnectResult<()> {
    let code = match io.u32().await {
        Ok(code) => code,
        Err(VncError::Io(e)) if sent_secret && e.kind() == std::io::ErrorKind::UnexpectedEof => {
            return Err(VncError::AuthFailed(String::new()).into());
        }
        Err(e) => return Err(e.into()),
    };
    match code {
        0 => Ok(()),
        code => {
            let reason = if version.has_failure_reason() {
                read_reason(io, limits).await.unwrap_or_default()
            } else if code == 2 {
                "too many authentication failures".to_owned()
            } else {
                String::new()
            };
            Err(VncError::AuthFailed(reason).into())
        }
    }
}

/// Reads a u32-length-prefixed server string (reasons, names), capped by `limits.max_name`.
pub async fn read_reason(io: &mut Io, limits: &Limits) -> crate::error::Result<String> {
    let len = io.u32().await? as usize;
    let bytes = io.bytes(len, limits.max_name, "server string").await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(auth: VncAuthMode, allow: bool, tunnel: bool) -> Policy {
        Policy {
            auth,
            allow_unencrypted: allow,
            via_tunnel: tunnel,
            has_username: false,
        }
    }
    const PW: VncAuthMode = VncAuthMode::Password;

    #[test]
    fn strongest_wins_and_vencrypt_beats_vnc_auth() {
        let p = policy(PW, false, false);
        assert_eq!(choose_security(&[1, 2, 19], &p).unwrap(), SEC_VENCRYPT);
        assert_eq!(
            choose_security(&[2, 19], &policy(PW, true, false)).unwrap(),
            SEC_VENCRYPT
        );
    }

    #[test]
    fn none_only_when_the_profile_says_none() {
        assert_eq!(
            choose_security(&[1], &policy(VncAuthMode::None, false, false)).unwrap(),
            SEC_NONE
        );
        let err = choose_security(&[1], &policy(PW, false, false)).unwrap_err();
        assert!(matches!(err, ConnectError::Refused(Refusal::AuthStripped)));
        // A none-profile still takes a password server (more secure than it expected).
        assert_eq!(
            choose_security(&[2], &policy(VncAuthMode::None, true, false)).unwrap(),
            SEC_VNC_AUTH
        );
        // Stripped authentication: password profile, server offers [None, VncAuth] -> VncAuth.
        assert_eq!(
            choose_security(&[1, 2], &policy(PW, true, false)).unwrap(),
            SEC_VNC_AUTH
        );
    }

    #[test]
    fn vnc_auth_needs_tunnel_or_opt_in() {
        let err = choose_security(&[2], &policy(PW, false, false)).unwrap_err();
        assert!(matches!(
            err,
            ConnectError::Refused(Refusal::UnencryptedVncAuth)
        ));
        assert_eq!(choose_security(&[2], &policy(PW, true, false)).unwrap(), 2);
        assert_eq!(choose_security(&[2], &policy(PW, false, true)).unwrap(), 2);
    }

    #[test]
    fn unsupported_types_are_reported() {
        let err = choose_security(&[16, 5, 129], &policy(PW, true, true)).unwrap_err();
        assert!(matches!(err, ConnectError::Vnc(VncError::Unsupported(_))));
        assert!(choose_security(&[], &policy(PW, true, true)).is_err());
    }

    #[test]
    fn macos_without_vnc_password_gets_its_own_hint() {
        use redesk_core::session::DisconnectCode;
        // macOS Screen Sharing with only Apple sign-in enabled (observed: [30, 33, 36, 35]).
        let err = choose_security(&[30, 33, 36, 35], &policy(PW, true, true)).unwrap_err();
        assert!(matches!(err, ConnectError::Refused(Refusal::AppleAuthOnly)));
        let se = err.into_session_error();
        assert_eq!(se.code(), DisconnectCode::ProtocolError);
        assert_eq!(se.reason.message_key, "disconnect.vnc.apple_auth_only");
        // With the VNC password option on, the Mac adds type 2, which wins.
        assert_eq!(
            choose_security(&[30, 33, 36, 35, 2], &policy(PW, true, false)).unwrap(),
            SEC_VNC_AUTH
        );
    }
}
