//! Error plumbing between the protocol layer ([`VncError`]) and the session layer
//! ([`SessionError`] / [`DisconnectReason`]).
//!
//! Mapping (stable, tested):
//!
//! | `VncError`        | `DisconnectCode`   | retryable |
//! |-------------------|--------------------|-----------|
//! | `Io`              | `NetworkLost`      | yes       |
//! | `Io` (timed out)  | `Timeout`          | yes       |
//! | `AuthFailed`      | `AuthFailed`       | no        |
//! | `SecurityRefused` | `TrustRejected`    | no        |
//! | `Protocol`/`Limit`/`Unsupported` | `ProtocolError` | no |
//!
//! A server-supplied reason string travels as sanitized `ServerText`, never as app text.

use redesk_core::session::{DisconnectCode, DisconnectReason, SessionError};

use crate::error::VncError;

/// Why the security policy refused to continue. Each reason has its own UI message key
/// (the UI shows the hint that belongs to it). None is retryable. All are `TrustRejected`
/// except [`Refusal::AppleAuthOnly`], which is `ProtocolError` (nothing to trust, just no
/// common security type).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// VNC password authentication without TLS or an SSH tunnel, and no `allow_unencrypted`.
    /// UI hint: use an SSH tunnel or allow unencrypted.
    UnencryptedVncAuth,
    /// The server offers only anonymous TLS (TLSNone / TLSVnc / TLSPlain / SASL).
    AnonTlsOnly,
    /// A password profile met a server that offers no authentication.
    AuthStripped,
    /// VeNCrypt Plain (256): password without encryption.
    PlainRefused,
    /// Only Apple security types (macOS Screen Sharing without its VNC password option).
    /// UI hint: turn on "VNC viewers may control screen with password" on the Mac.
    AppleAuthOnly,
}

impl Refusal {
    pub fn message_key(self) -> &'static str {
        match self {
            Self::UnencryptedVncAuth => "disconnect.vnc.unencrypted_refused",
            Self::AnonTlsOnly => "disconnect.vnc.anon_tls_unsupported",
            Self::AuthStripped => "disconnect.vnc.auth_stripped",
            Self::PlainRefused => "disconnect.vnc.plain_refused",
            Self::AppleAuthOnly => "disconnect.vnc.apple_auth_only",
        }
    }

    pub fn code(self) -> DisconnectCode {
        match self {
            Self::AppleAuthOnly => DisconnectCode::ProtocolError,
            _ => DisconnectCode::TrustRejected,
        }
    }

    /// Developer-facing detail (logs).
    pub fn detail(self) -> &'static str {
        match self {
            Self::UnencryptedVncAuth => {
                "the server only offers VNC password authentication without TLS; use an SSH \
                 tunnel or enable allow-unencrypted in the profile"
            }
            Self::AnonTlsOnly => {
                "the server only offers anonymous-TLS VeNCrypt (TLSNone/TLSVnc/TLSPlain), which \
                 this client cannot do; use an X509 security type or an SSH tunnel"
            }
            Self::AuthStripped => {
                "the server offers no authentication but the profile expects a password; \
                 authentication may have been stripped"
            }
            Self::PlainRefused => {
                "VeNCrypt Plain sends the password without encryption; use an X509 security type \
                 or an SSH tunnel"
            }
            Self::AppleAuthOnly => {
                "the server only offers Apple security types (macOS Screen Sharing); enable                  'VNC viewers may control screen with password' on the Mac"
            }
        }
    }
}

/// Failure while connecting: a protocol problem or an error the session layer already decided
/// (trust abort, credential prompt declined).
#[derive(Debug)]
pub enum ConnectError {
    Vnc(VncError),
    Session(SessionError),
    /// Policy refusal with a dedicated UI message.
    Refused(Refusal),
    /// VeNCrypt turned out unusable but another allowed security type was offered: start over
    /// on a fresh connection without VeNCrypt (internal; never reaches the driver).
    RestartWithoutVeNCrypt,
}

impl From<VncError> for ConnectError {
    fn from(e: VncError) -> Self {
        Self::Vnc(e)
    }
}

impl From<SessionError> for ConnectError {
    fn from(e: SessionError) -> Self {
        Self::Session(e)
    }
}

impl From<std::io::Error> for ConnectError {
    fn from(e: std::io::Error) -> Self {
        Self::Vnc(VncError::Io(e))
    }
}

impl ConnectError {
    pub fn into_session_error(self) -> SessionError {
        match self {
            Self::Vnc(e) => vnc_to_session_error(&e),
            Self::Session(e) => e,
            Self::Refused(r) => SessionError::new(r.code(), r.detail())
                .non_retryable()
                .with_message_key(r.message_key()),
            Self::RestartWithoutVeNCrypt => SessionError::new(
                DisconnectCode::ProtocolError,
                "VeNCrypt restart was not handled",
            )
            .non_retryable(),
        }
    }
}

pub type ConnectResult<T> = Result<T, ConnectError>;

/// Reason of a running session that ended with `err`. A clean close by the server (EOF) is
/// `ServerClosed`, any other I/O failure `NetworkLost`.
pub fn vnc_to_reason(err: &VncError) -> DisconnectReason {
    match err {
        VncError::Io(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
            DisconnectReason::new(DisconnectCode::ServerClosed)
        }
        _ => vnc_to_session_error(err).reason,
    }
}

pub fn vnc_to_session_error(err: &VncError) -> SessionError {
    match err {
        VncError::Io(e) if e.kind() == std::io::ErrorKind::TimedOut => {
            SessionError::new(DisconnectCode::Timeout, e)
        }
        VncError::Io(e) => SessionError::new(DisconnectCode::NetworkLost, e),
        VncError::AuthFailed(reason) => {
            let mut e = SessionError::new(DisconnectCode::AuthFailed, err);
            if !reason.is_empty() {
                e.reason = e.reason.with_server_text(reason);
            }
            e.non_retryable()
        }
        VncError::SecurityRefused(_) => {
            SessionError::new(DisconnectCode::TrustRejected, err).non_retryable()
        }
        _ => SessionError::new(DisconnectCode::ProtocolError, err).non_retryable(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapping_table() {
        let io = VncError::Io(std::io::Error::other("reset"));
        let e = vnc_to_session_error(&io);
        assert_eq!(e.code(), DisconnectCode::NetworkLost);
        assert!(e.reason.retryable);

        let e = vnc_to_session_error(&VncError::AuthFailed("bad \u{202E}password".into()));
        assert_eq!(e.code(), DisconnectCode::AuthFailed);
        assert!(!e.reason.retryable);
        let text = e.reason.server_text.expect("server text kept");
        assert!(!format!("{text:?}").contains('\u{202E}'), "sanitized");

        let e = vnc_to_session_error(&VncError::SecurityRefused("x".into()));
        assert_eq!(e.code(), DisconnectCode::TrustRejected);
        assert!(!e.reason.retryable);
        for err in [
            VncError::protocol("p"),
            VncError::limit("l"),
            VncError::unsupported("u"),
        ] {
            let e = vnc_to_session_error(&err);
            assert_eq!(e.code(), DisconnectCode::ProtocolError);
            assert!(!e.reason.retryable);
        }
    }
}
