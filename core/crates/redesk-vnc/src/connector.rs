//! `VncConnector`: opens VNC sessions (`Protocol::Vnc`).
//!
//! `connect` = handshake (version, security with trust check, credentials only when the negotiated
//! security sends a secret) -> ServerInit -> encodings -> reader task. Policy lives in
//! [`crate::security`]; this file adapts the session layer (`TrustHook`, `CredentialSource`,
//! `SessionEvents`) to the [`SecurityHost`] the handshake is written against.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use redesk_core::profile::{Protocol, VncSettings};
use redesk_core::session::{
    ActiveSession, ConnectContext, CredentialSource, SessionError, SessionEvents, TransportOpener,
    TrustCheckInput, TrustHook, TrustVerdict, Via,
};
use redesk_core::trust::{ChainValidation, Fingerprint, VncSecurity};
use rustls::pki_types::CertificateDer;
use tokio::sync::Notify;

use crate::error::VncError;
use crate::error_map::{ConnectError, vnc_to_session_error};
use crate::framebuffer::Framebuffer;
use crate::handshake::{self, HandshakeEnv, Reopen};
use crate::init;
use crate::limits::Limits;
use crate::security::tls::TlsOptions;
use crate::security::{Credentials, Policy, SecurityHost};
use crate::session::{SessionParts, SessionServices, VncControl, VncSession};
use crate::stream::{Io, Stream};

/// Bound for the part of the connect that involves no user prompt (ServerInit and the setup
/// messages). A server that accepted authentication and then goes silent must not hang forever.
const INIT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Default)]
pub struct VncConnector {
    tls: TlsOptions,
    limits: Limits,
}

impl VncConnector {
    pub fn new() -> Self {
        Self::default()
    }

    /// Trusts additional CA certificates on top of the platform roots (tests with a private CA).
    pub fn with_extra_roots(roots: Vec<CertificateDer<'static>>) -> Self {
        Self {
            tls: TlsOptions { extra_roots: roots },
            limits: Limits::default(),
        }
    }

    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }
}

/// Fresh transports for the VeNCrypt restart come from the core's opener.
struct ReopenAdapter(TransportOpener);

#[async_trait]
impl Reopen for ReopenAdapter {
    async fn reopen(&self) -> Result<Stream, SessionError> {
        self.0.open().await
    }
}

/// [`SecurityHost`] over the pieces of a `ConnectContext`.
struct ContextHost {
    trust: TrustHook,
    credentials: CredentialSource,
    events: SessionEvents,
    server_name: String,
}

fn verdict(v: TrustVerdict) -> Result<(), SessionError> {
    match v {
        TrustVerdict::Proceed => Ok(()),
        TrustVerdict::Abort(e) => Err(e),
    }
}

#[async_trait]
impl SecurityHost for ContextHost {
    fn server_name(&self) -> &str {
        &self.server_name
    }

    async fn trust_security(&self, level: VncSecurity) -> Result<(), SessionError> {
        verdict(self.trust.check_security_only(level.level()).await)
    }

    async fn trust_certificate(
        &self,
        leaf_der: &[u8],
        chain: ChainValidation,
        level: VncSecurity,
    ) -> Result<(), SessionError> {
        verdict(
            self.trust
                .check(TrustCheckInput {
                    presented: Fingerprint::of_der(leaf_der),
                    chain,
                    negotiated: level.level(),
                })
                .await,
        )
    }

    async fn credentials(&self) -> Result<Credentials, SessionError> {
        let c = self.credentials.resolve().await?;
        Ok(Credentials {
            username: c.username,
            password: c.password,
        })
    }

    fn authenticating(&self) {
        self.events.authenticating();
    }
}

#[async_trait]
impl redesk_core::session::ProtocolConnector for VncConnector {
    fn protocol(&self) -> Protocol {
        Protocol::Vnc
    }

    async fn connect(&self, ctx: ConnectContext) -> Result<Box<dyn ActiveSession>, SessionError> {
        let ConnectContext {
            profile,
            target,
            credentials,
            transport,
            reopen,
            trust,
            frames,
            clipboard,
            events,
            ..
        } = ctx;
        let settings: VncSettings = profile.vnc.clone().unwrap_or_default();
        let policy = Policy {
            auth: settings.auth,
            allow_unencrypted: settings.allow_unencrypted,
            via_tunnel: matches!(target.via, Via::Tunnel(_)),
            has_username: !credentials.username().is_empty(),
        };
        let host = ContextHost {
            trust,
            credentials: credentials.clone(),
            events: events.clone(),
            server_name: target.server_name.clone(),
        };
        let env = HandshakeEnv {
            policy: &policy,
            host: &host,
            limits: &self.limits,
            tls: &self.tls,
        };
        let hs = handshake::run_with_restart(transport, &ReopenAdapter(reopen), &env)
            .await
            .map_err(|e| {
                if matches!(&e, ConnectError::Vnc(VncError::AuthFailed(_))) {
                    // The cached secret was refused: the next attempt asks again.
                    credentials.forget();
                }
                e.into_session_error()
            })?;
        tracing::debug!(security = ?hs.security, version = ?hs.version, "vnc security established");

        let mut io = hs.io;
        let (server_init, encodings) =
            tokio::time::timeout(INIT_TIMEOUT, init::run(&mut io, &settings, &self.limits))
                .await
                .map_err(|_| {
                    SessionError::new(
                        redesk_core::session::DisconnectCode::Timeout,
                        "server did not complete initialization",
                    )
                })?
                .map_err(|e| vnc_to_session_error(&e))?;
        tracing::debug!(?encodings, "vnc encodings requested");

        let fb = Framebuffer::new(
            u32::from(server_init.width),
            u32::from(server_init.height),
            &self.limits,
        )
        .map_err(|e| vnc_to_session_error(&e))?;
        events.set_title(&server_init.name);
        events.set_size(fb.width(), fb.height());
        frames.set_size(fb.width(), fb.height());

        let clipboard_changed = Arc::new(Notify::new());
        if settings.clipboard {
            let notify = Arc::clone(&clipboard_changed);
            clipboard.on_local_change(Arc::new(move || notify.notify_one()));
        }
        let control = Arc::new(VncControl::new(settings.view_only));
        let Io { r, w, .. } = io;
        Ok(Box::new(VncSession::start(SessionParts {
            reader: r,
            writer: w,
            fb,
            settings,
            limits: self.limits,
            services: SessionServices {
                frames,
                clipboard,
                events,
                clipboard_changed,
            },
            control,
        })))
    }
}
