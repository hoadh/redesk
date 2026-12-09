//! Everything a connector receives for one connect attempt.

use std::fmt;
use std::sync::Arc;

use tokio::sync::broadcast;

use super::cancel::CancelToken;
use super::credentials::CredentialSource;
use super::platform_services::Clipboard;
use super::session_core::SessionCore;
use super::state::{SessionError, SessionState};
use super::system_events::SystemEvent;
use super::traits::FrameSink;
use super::transport::{ConnectTarget, Transport, TransportOpener};
use super::trust_hook::TrustHook;
use crate::ids::SessionId;
use crate::profile::Profile;
use crate::prompt::{Prompt, PromptBroker, PromptResponse, ServerText};

/// Prompt access scoped to one session: answers are routed to this session only and the
/// prompts are cancelled when the session closes.
#[derive(Clone)]
pub struct SessionPrompts {
    broker: PromptBroker,
    session: SessionId,
}

impl fmt::Debug for SessionPrompts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionPrompts")
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

impl SessionPrompts {
    pub fn new(broker: PromptBroker, session: SessionId) -> Self {
        Self { broker, session }
    }

    pub fn session(&self) -> SessionId {
        self.session
    }

    /// Raises `prompt` and waits for the user. Fails when the session is cancelled.
    pub async fn ask(&self, prompt: Prompt) -> Result<PromptResponse, SessionError> {
        Ok(self.broker.ask(self.session, prompt).await?)
    }
}

/// State, title and size reporting for connectors. Frames and input do not pass through here.
#[derive(Debug, Clone)]
pub struct SessionEvents {
    core: Arc<SessionCore>,
}

impl SessionEvents {
    pub(crate) fn new(core: Arc<SessionCore>) -> Self {
        Self { core }
    }

    /// Credentials are about to be sent. Call after the trust check. Idempotent: a connector
    /// that authenticates in several rounds (NLA retry, SSH multi-method) may call it again.
    pub fn authenticating(&self) {
        if self.core.state() != SessionState::Authenticating {
            self.core.transition(SessionState::Authenticating);
        }
    }

    /// Remote window or desktop title (sanitized here: it is server text).
    pub fn set_title(&self, raw: &str) {
        self.core.set_title(ServerText::sanitize(raw));
    }

    /// Remote desktop size in pixels.
    pub fn set_size(&self, width: u32, height: u32) {
        self.core.set_size(width, height);
    }
}

pub struct ConnectContext {
    pub session: SessionId,
    /// Snapshot of the profile for this attempt.
    pub profile: Profile,
    /// Real target; `target.server_name` is the TLS / SPN name.
    pub target: ConnectTarget,
    /// Lazy: call `resolve` only after the trust check and only when the negotiated security
    /// sends a secret (VNC `None` and SSH agent auth never resolve).
    pub credentials: CredentialSource,
    pub transport: Box<dyn Transport>,
    /// Another connection to the same target, for a negotiation that must start over.
    pub reopen: TransportOpener,
    /// The async trust check: call after TLS, before CredSSP / credentials.
    pub trust: TrustHook,
    pub prompts: SessionPrompts,
    pub frames: Arc<dyn FrameSink>,
    pub clipboard: Arc<dyn Clipboard>,
    pub events: SessionEvents,
    /// Power / network / display notifications, subscribed for this attempt. The driver already
    /// reconnects on `Resume` / `NetworkChanged`; this receiver is for protocol-level reactions
    /// (for example RDP sending a new monitor layout on `DisplayChanged`). VNC does not need it.
    pub system_events: broadcast::Receiver<SystemEvent>,
    /// Cancelled when the session is closed. The driver drops the connect future at once (nothing
    /// is established yet, so nothing needs a graceful goodbye); this token is for helper tasks
    /// the connector spawned itself. An established session gets `SessionControl::disconnect`
    /// and a grace period instead.
    pub cancel: CancelToken,
}

impl fmt::Debug for ConnectContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectContext")
            .field("session", &self.session)
            .field("target", &self.target)
            .field("credentials", &self.credentials)
            .finish_non_exhaustive()
    }
}
