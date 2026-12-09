//! Byte transports under a protocol: direct TCP or a stream opened through an SSH tunnel.
//!
//! The socket address is never the identity of the target. [`ConnectTarget::server_name`] is the
//! real host the user asked for; TLS (SNI, certificate name) and CredSSP (SPN) use it, also when
//! the bytes travel through a tunnel stream that has no meaningful address at all.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

use super::connect_context::SessionPrompts;
use super::state::{DisconnectCode, SessionError};
use crate::ids::ProfileId;
use crate::profile::Profile;

/// Full-duplex byte stream handed to a connector.
pub trait Transport: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Transport for T {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Via {
    Direct,
    /// Through the SSH profile with this id (P08 provides the [`TunnelProvider`]).
    Tunnel(ProfileId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectTarget {
    /// Name to verify and authenticate: TLS server name, SPN host. Always the profile host.
    pub server_name: String,
    pub port: u16,
    pub via: Via,
}

impl ConnectTarget {
    pub fn from_profile(profile: &Profile) -> Self {
        Self {
            server_name: profile.host.trim().to_owned(),
            port: profile.port,
            via: profile.tunnel.map_or(Via::Direct, Via::Tunnel),
        }
    }
}

/// Opens a stream to `host:port` from inside an SSH session (implemented in P08).
#[async_trait]
pub trait TunnelProvider: Send + Sync {
    async fn open_stream(
        &self,
        ssh: ProfileId,
        host: &str,
        port: u16,
        prompts: &SessionPrompts,
    ) -> Result<Box<dyn Transport>, SessionError>;
}

#[async_trait]
pub trait TransportFactory: Send + Sync {
    async fn open(
        &self,
        target: &ConnectTarget,
        prompts: &SessionPrompts,
    ) -> Result<Box<dyn Transport>, SessionError>;
}

/// Opens another transport to the same target within one connect attempt. For protocols whose
/// negotiation cannot back out of a choice once made (VNC: after picking VeNCrypt the server
/// may turn out to offer only anonymous TLS) and must start over on a fresh connection with a
/// different choice. Cheap to clone.
#[derive(Clone)]
pub struct TransportOpener {
    factory: Arc<dyn TransportFactory>,
    target: ConnectTarget,
    prompts: SessionPrompts,
}

impl fmt::Debug for TransportOpener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransportOpener")
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

impl TransportOpener {
    pub(crate) fn new(
        factory: Arc<dyn TransportFactory>,
        target: ConnectTarget,
        prompts: SessionPrompts,
    ) -> Self {
        Self {
            factory,
            target,
            prompts,
        }
    }

    pub async fn open(&self) -> Result<Box<dyn Transport>, SessionError> {
        self.factory.open(&self.target, &self.prompts).await
    }
}

/// TCP keepalive on direct connections: an idle remote desktop legitimately sends nothing, so
/// without it a half-open connection (Wi-Fi switch, NAT timeout) is never noticed and reconnect
/// never starts. About 60 s from the last traffic to the error.
const KEEPALIVE_IDLE: Duration = Duration::from_secs(30);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(10);

fn set_keepalive(stream: &TcpStream) {
    let keepalive = socket2::TcpKeepalive::new()
        .with_time(KEEPALIVE_IDLE)
        .with_interval(KEEPALIVE_INTERVAL);
    if let Err(e) = socket2::SockRef::from(stream).set_tcp_keepalive(&keepalive) {
        tracing::debug!(error = %e, "tcp keepalive not set");
    }
}

/// Default factory: TCP with a connect timeout, or the tunnel provider for `Via::Tunnel`.
pub struct DirectTransportFactory {
    connect_timeout: Duration,
    tunnels: Option<Arc<dyn TunnelProvider>>,
}

impl fmt::Debug for DirectTransportFactory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectTransportFactory")
            .field("connect_timeout", &self.connect_timeout)
            .field("tunnels", &self.tunnels.is_some())
            .finish()
    }
}

impl DirectTransportFactory {
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);

    pub fn new(connect_timeout: Duration, tunnels: Option<Arc<dyn TunnelProvider>>) -> Self {
        Self {
            connect_timeout,
            tunnels,
        }
    }
}

#[async_trait]
impl TransportFactory for DirectTransportFactory {
    async fn open(
        &self,
        target: &ConnectTarget,
        prompts: &SessionPrompts,
    ) -> Result<Box<dyn Transport>, SessionError> {
        match target.via {
            Via::Tunnel(ssh) => {
                let provider = self.tunnels.as_ref().ok_or_else(|| {
                    SessionError::new(
                        DisconnectCode::ConnectFailed,
                        "no tunnel provider installed",
                    )
                    .non_retryable()
                })?;
                provider
                    .open_stream(ssh, &target.server_name, target.port, prompts)
                    .await
            }
            Via::Direct => {
                let connect = TcpStream::connect((target.server_name.as_str(), target.port));
                let stream = tokio::time::timeout(self.connect_timeout, connect)
                    .await
                    .map_err(|_| {
                        SessionError::new(DisconnectCode::Timeout, "tcp connect timed out")
                    })?
                    .map_err(|e| SessionError::new(DisconnectCode::ConnectFailed, e))?;
                // Interactive protocols: small writes must not wait for Nagle.
                let _ = stream.set_nodelay(true);
                set_keepalive(&stream);
                Ok(Box::new(stream))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::SessionId;
    use crate::profile::Protocol;
    use crate::prompt::{PromptBroker, PromptRequest};
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    fn prompts() -> SessionPrompts {
        let broker = PromptBroker::new(Arc::new(|_: PromptRequest| {}));
        SessionPrompts::new(broker, SessionId::next())
    }

    fn target(port: u16, via: Via) -> ConnectTarget {
        ConnectTarget {
            server_name: "127.0.0.1".into(),
            port,
            via,
        }
    }

    #[test]
    fn target_uses_profile_host_not_an_address() {
        let mut p = Profile::new("n", Protocol::Rdp, " server.corp.example ");
        let ssh = ProfileId::new();
        p.tunnel = Some(ssh);
        let t = ConnectTarget::from_profile(&p);
        assert_eq!(t.server_name, "server.corp.example");
        assert_eq!((t.port, t.via), (3389, Via::Tunnel(ssh)));
    }

    #[tokio::test]
    async fn direct_connects_and_reports_refusal() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let factory = DirectTransportFactory::new(Duration::from_secs(5), None);
        let accept = tokio::spawn(async move { listener.accept().await.map(|_| ()) });
        let mut stream = factory
            .open(&target(port, Via::Direct), &prompts())
            .await
            .unwrap();
        stream.write_all(b"x").await.unwrap();
        accept.await.unwrap().unwrap();

        // The listener is gone now: connection refused, retryable.
        let err = factory
            .open(&target(port, Via::Direct), &prompts())
            .await
            .err()
            .expect("must fail");
        assert_eq!(err.code(), DisconnectCode::ConnectFailed);
        assert!(err.reason.retryable);
    }

    #[tokio::test]
    async fn tunnel_without_provider_is_a_permanent_error() {
        let factory = DirectTransportFactory::new(Duration::from_secs(1), None);
        let err = factory
            .open(&target(1, Via::Tunnel(ProfileId::new())), &prompts())
            .await
            .err()
            .expect("must fail");
        assert_eq!(err.code(), DisconnectCode::ConnectFailed);
        assert!(!err.reason.retryable);
    }
}
