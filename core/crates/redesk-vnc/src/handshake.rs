//! RFB handshake (RFC 6143 §7.1): ProtocolVersion, security type negotiation, authentication.
//! ClientInit / ServerInit live in [`crate::init`].
//!
//! The client speaks 3.8 when the server does (3.7 and 3.3 are supported, versions in between
//! round down: 3.4 to 3.6 are 3.3 in practice). Differences that matter:
//!
//! | | 3.3 | 3.7 | 3.8 |
//! |---|---|---|---|
//! | security types | server picks one (u32) | list, client picks (u8) | same as 3.7 |
//! | SecurityResult after `None` | no | no | yes |
//! | failure reason string | no | no | yes |

use async_trait::async_trait;
use redesk_core::session::{DisconnectCode, DisconnectReason, SessionError};
use redesk_core::trust::VncSecurity;

use crate::error::{Result, VncError};
use crate::error_map::{ConnectError, ConnectResult};
use crate::limits::Limits;
use crate::security::{
    self, AuthContext, Policy, SEC_INVALID, SEC_VENCRYPT, SecurityHost, choose_security,
    read_reason, tls::TlsOptions,
};
use crate::stream::{Io, Stream};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Version {
    V3_3,
    V3_7,
    V3_8,
}

impl Version {
    /// The 12-byte ProtocolVersion message for this version.
    pub fn banner(self) -> &'static [u8; 12] {
        match self {
            Self::V3_3 => b"RFB 003.003\n",
            Self::V3_7 => b"RFB 003.007\n",
            Self::V3_8 => b"RFB 003.008\n",
        }
    }

    /// SecurityResult follows security type `None`.
    pub fn has_none_result(self) -> bool {
        self >= Self::V3_8
    }

    /// A failed SecurityResult is followed by a reason string.
    pub fn has_failure_reason(self) -> bool {
        self >= Self::V3_8
    }
}

/// Parses the server's ProtocolVersion into the version this client will speak.
pub fn parse_server_version(banner: &[u8; 12]) -> Result<Version> {
    let ok_shape = banner.starts_with(b"RFB ")
        && banner[7] == b'.'
        && banner[11] == b'\n'
        && banner[4..7].iter().all(u8::is_ascii_digit)
        && banner[8..11].iter().all(u8::is_ascii_digit);
    if !ok_shape {
        return Err(VncError::protocol(
            "not an RFB server (bad ProtocolVersion)",
        ));
    }
    let num = |s: &[u8]| s.iter().fold(0u32, |a, d| a * 10 + u32::from(d - b'0'));
    let (major, minor) = (num(&banner[4..7]), num(&banner[8..11]));
    if major != 3 {
        return Err(VncError::unsupported(format!(
            "RFB protocol version {major}.{minor}"
        )));
    }
    Ok(match minor {
        8.. => Version::V3_8,
        7 => Version::V3_7,
        _ => Version::V3_3,
    })
}

/// Outcome of a completed handshake.
#[derive(Debug)]
pub struct Handshake {
    pub io: Io,
    pub version: Version,
    /// Negotiated security, for the strongest-security memory.
    pub security: VncSecurity,
}

/// Server refused the connection and said why (empty type list / type 0 + reason string).
fn refused(reason: &str) -> SessionError {
    SessionError::from_reason(
        DisconnectReason::new(DisconnectCode::ConnectFailed).with_server_text(reason),
        "the server refused the connection",
    )
}

/// Everything the handshake needs from the profile and the session layer.
#[derive(Debug)]
pub struct HandshakeEnv<'a, H> {
    pub policy: &'a Policy,
    pub host: &'a H,
    pub limits: &'a Limits,
    pub tls: &'a TlsOptions,
}

/// Opens a fresh connection to the same target (used for the VeNCrypt restart).
#[async_trait]
pub trait Reopen: Send + Sync {
    async fn reopen(&self) -> Result<Stream, SessionError>;
}

/// Handshake with one possible restart: when VeNCrypt turns out unusable (anonymous TLS only)
/// while the server also offered an allowed type, the connection is closed, `reopen` provides
/// a new one and the handshake runs again without VeNCrypt. At most one restart.
pub async fn run_with_restart<H: SecurityHost>(
    stream: Stream,
    reopen: &dyn Reopen,
    env: &HandshakeEnv<'_, H>,
) -> ConnectResult<Handshake> {
    match run_once(stream, env, false).await {
        Err(ConnectError::RestartWithoutVeNCrypt) => {
            tracing::info!("VeNCrypt offers no usable subtype; reconnecting without it");
            let fresh = reopen.reopen().await?;
            run_once(fresh, env, true).await
        }
        other => other,
    }
}

/// Version, security selection and authentication (no restart).
pub async fn run<H: SecurityHost>(
    stream: Stream,
    env: &HandshakeEnv<'_, H>,
) -> ConnectResult<Handshake> {
    run_once(stream, env, false).await
}

async fn run_once<H: SecurityHost>(
    stream: Stream,
    env: &HandshakeEnv<'_, H>,
    exclude_vencrypt: bool,
) -> ConnectResult<Handshake> {
    let mut io = Io::new(stream);

    let mut banner = [0u8; 12];
    io.read_exact(&mut banner).await?;
    let version = parse_server_version(&banner)?;
    io.send(version.banner()).await?;

    let (offered, send_selection) = if version == Version::V3_3 {
        let t = io.u32().await?;
        if t == u32::from(SEC_INVALID) {
            let reason = read_reason(&mut io, env.limits).await?;
            return Err(refused(&reason).into());
        }
        // Types above 255 cannot be ours; map to a value no policy accepts.
        (vec![u8::try_from(t).unwrap_or(u8::MAX)], false)
    } else {
        let n = io.u8().await?;
        if n == 0 {
            let reason = read_reason(&mut io, env.limits).await?;
            return Err(refused(&reason).into());
        }
        let mut types = vec![0u8; usize::from(n)];
        io.read_exact(&mut types).await?;
        (types, true)
    };

    let mut vencrypt_fallback = false;
    let offered = if offered.contains(&SEC_VENCRYPT) {
        let others: Vec<u8> = offered
            .iter()
            .copied()
            .filter(|t| *t != SEC_VENCRYPT)
            .collect();
        if exclude_vencrypt {
            others
        } else {
            vencrypt_fallback = choose_security(&others, env.policy).is_ok();
            offered
        }
    } else {
        offered
    };
    let chosen = choose_security(&offered, env.policy)?;
    let cx = AuthContext {
        version,
        send_selection,
        policy: env.policy,
        host: env.host,
        limits: env.limits,
        tls: env.tls,
        vencrypt_fallback,
    };
    let (io, security) = security::authenticate(io, chosen, &cx).await?;
    Ok(Handshake {
        io,
        version,
        security,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn banner(s: &str) -> [u8; 12] {
        s.as_bytes().try_into().unwrap()
    }

    #[test]
    fn versions_round_down() {
        assert_eq!(
            parse_server_version(&banner("RFB 003.008\n")).unwrap(),
            Version::V3_8
        );
        assert_eq!(
            parse_server_version(&banner("RFB 003.889\n")).unwrap(),
            Version::V3_8
        );
        assert_eq!(
            parse_server_version(&banner("RFB 003.007\n")).unwrap(),
            Version::V3_7
        );
        assert_eq!(
            parse_server_version(&banner("RFB 003.006\n")).unwrap(),
            Version::V3_3
        );
        assert_eq!(
            parse_server_version(&banner("RFB 003.003\n")).unwrap(),
            Version::V3_3
        );
    }

    #[test]
    fn garbage_and_other_majors_are_rejected() {
        assert!(matches!(
            parse_server_version(&banner("SSH-2.0-open")),
            Err(VncError::Protocol(_))
        ));
        assert!(matches!(
            parse_server_version(&banner("RFB 004.000\n")),
            Err(VncError::Unsupported(_))
        ));
        assert!(parse_server_version(&banner("RFB 003.00x\n")).is_err());
    }

    #[test]
    fn banners_round_trip() {
        for v in [Version::V3_3, Version::V3_7, Version::V3_8] {
            assert_eq!(parse_server_version(v.banner()).unwrap(), v);
        }
    }
}
