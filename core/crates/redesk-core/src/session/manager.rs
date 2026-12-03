//! `SessionManager`: opens, closes and feeds sessions. Every method returns immediately; the
//! work happens on a per-session task spawned on the injected tokio runtime.
//!
//! Per session two tasks run: the *driver* (`driver.rs`) does the work, the *supervisor* here
//! awaits it. A panic anywhere in a connector or session ends only that session as
//! `Disconnected{InternalError}` (the supervisor sees `JoinError::is_panic`); the manager and
//! every other session keep working. The supervisor alone publishes the terminal events, in the
//! order the bus documents: critical first, then the final state.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::Duration;

use redesk_secrets::SecretStore;
use tokio::runtime::Handle;
use tokio::sync::Notify;

use super::cancel::CancelToken;
use super::credentials::{CredentialResolver, SavePolicy};
use super::driver::{Outcome, SessionDriver};
use super::input::{
    ControlMsg, ControlQueue, InputEvent, PushOutcome, SessionAction, ViewGeometry,
};
use super::platform_services::{PlatformServices, ViewHandle};
use super::prompt_router::PromptRouter;
use super::reconnect_policy::ReconnectConfig;
use super::session_core::{SessionCore, StateObserver};
use super::state::{DisconnectCode, DisconnectReason, SessionState};
use super::traits::{FrameSink, ProtocolConnector};
use super::transport::TransportFactory;
use crate::error::{RedeskError, Result};
use crate::events::{Critical, EventBus, StateSnapshot};
use crate::ids::{ProfileId, SessionId};
use crate::profile::validation::validate_profile;
use crate::profile::{ProfileStore, Protocol};
use crate::prompt::PromptBroker;
use crate::trust::TrustStore;

/// Collaborators, built once by the composition root.
pub struct SessionManagerDeps {
    pub profiles: Arc<ProfileStore>,
    pub secrets: Arc<dyn SecretStore>,
    pub trust: Arc<TrustStore>,
    pub transports: Arc<dyn TransportFactory>,
    pub platform: PlatformServices,
    pub bus: Arc<EventBus<StateSnapshot, Critical>>,
    /// Runtime the session tasks run on.
    pub runtime: Handle,
}

impl fmt::Debug for SessionManagerDeps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionManagerDeps").finish_non_exhaustive()
    }
}

/// A connection must stay up this long before the retry budget starts over.
pub const DEFAULT_STABLE_CONNECTION: Duration = Duration::from_secs(30);

/// How long a closing session may take to finish `run` after `SessionControl::disconnect`.
pub const DEFAULT_CLOSE_GRACE: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub struct SessionManagerConfig {
    pub reconnect: ReconnectConfig,
    pub save_policy: SavePolicy,
    /// Fixed jitter seed (tests); `None` = random.
    pub reconnect_seed: Option<u64>,
    /// Tap on every applied state transition (diagnostics, tests).
    pub state_observer: Option<StateObserver>,
    /// Connected for at least this long = the connection was healthy and the reconnect attempt
    /// counter resets. A shorter stay (flapping server) keeps consuming the budget.
    pub stable_connection: Duration,
    /// Grace period between the graceful disconnect request and dropping the session.
    pub close_grace: Duration,
    /// Tests with a paused Tokio clock only: run vault / trust-store calls inline instead of on
    /// the blocking pool (see `session::blocking::off_thread`). Never set in production.
    pub inline_blocking: bool,
}

impl Default for SessionManagerConfig {
    fn default() -> Self {
        Self {
            reconnect: ReconnectConfig::default(),
            save_policy: SavePolicy::default(),
            reconnect_seed: None,
            state_observer: None,
            stable_connection: DEFAULT_STABLE_CONNECTION,
            close_grace: DEFAULT_CLOSE_GRACE,
            inline_blocking: false,
        }
    }
}

impl fmt::Debug for SessionManagerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionManagerConfig")
            .field("reconnect", &self.reconnect)
            .field("save_policy", &self.save_policy)
            .field("stable_connection", &self.stable_connection)
            .field("close_grace", &self.close_grace)
            .field("inline_blocking", &self.inline_blocking)
            .finish_non_exhaustive()
    }
}

struct Live {
    profile: ProfileId,
    cancel: CancelToken,
    queue: Arc<ControlQueue>,
    core: Arc<SessionCore>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfo {
    pub id: SessionId,
    pub profile: ProfileId,
    pub state: SessionState,
}

pub(super) struct Inner {
    pub deps: SessionManagerDeps,
    pub config: SessionManagerConfig,
    pub broker: PromptBroker,
    pub resolver: Arc<CredentialResolver>,
    router: Arc<PromptRouter>,
    connectors: RwLock<HashMap<Protocol, Arc<dyn ProtocolConnector>>>,
    sessions: Mutex<HashMap<SessionId, Live>>,
    /// Set by `close_all_and_wait`: no new session may start afterwards.
    closed: AtomicBool,
    /// Pinged whenever a session left `sessions` (shutdown waits on it).
    drained: Notify,
}

impl Inner {
    fn sessions(&self) -> MutexGuard<'_, HashMap<SessionId, Live>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Clone)]
pub struct SessionManager {
    inner: Arc<Inner>,
}

impl fmt::Debug for SessionManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionManager")
            .field("sessions", &self.inner.sessions().len())
            .finish_non_exhaustive()
    }
}

impl SessionManager {
    pub fn new(deps: SessionManagerDeps, config: SessionManagerConfig) -> Self {
        let router = Arc::new(PromptRouter::default());
        let broker = PromptBroker::new(router.clone());
        let resolver = Arc::new(
            CredentialResolver::new(Arc::clone(&deps.secrets), config.save_policy)
                .with_inline_blocking(config.inline_blocking),
        );
        Self {
            inner: Arc::new(Inner {
                deps,
                config,
                broker,
                resolver,
                router,
                connectors: RwLock::default(),
                sessions: Mutex::default(),
                closed: AtomicBool::new(false),
                drained: Notify::new(),
            }),
        }
    }

    /// Registers (or replaces) the connector for its protocol.
    pub fn register_connector(&self, connector: Arc<dyn ProtocolConnector>) {
        self.inner
            .connectors
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(connector.protocol(), connector);
    }

    /// The broker the UI answers prompts through (`respond`).
    pub fn prompts(&self) -> &PromptBroker {
        &self.inner.broker
    }

    /// Starts a session for `profile` presenting into `frames`. Fails fast (not found, invalid
    /// profile, no connector); everything slow happens on the session task and is reported
    /// through events.
    pub fn open(&self, profile: ProfileId, frames: Arc<dyn FrameSink>) -> Result<SessionId> {
        self.open_with_hook(profile, frames, |_| {})
    }

    /// Like [`Self::open`], calling `on_id` with the new id before the session task starts, so
    /// the caller can register per-session state that terminal events will look up (no event of
    /// this session can precede the hook). `on_id` must be quick and must not call the manager.
    pub fn open_with_hook(
        &self,
        profile: ProfileId,
        frames: Arc<dyn FrameSink>,
        on_id: impl FnOnce(SessionId),
    ) -> Result<SessionId> {
        let inner = &self.inner;
        if inner.closed.load(Ordering::Acquire) {
            return Err(RedeskError::Cancelled);
        }
        let loaded = inner
            .deps
            .profiles
            .get(profile)
            .ok_or_else(|| RedeskError::not_found(format!("profile {profile}")))?;
        validate_profile(&loaded, &|id| {
            inner.deps.profiles.get(id).map(|p| p.protocol)
        })?;
        let connector = inner
            .connectors
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&loaded.protocol)
            .cloned()
            .ok_or_else(|| RedeskError::Unsupported {
                detail: format!("no connector for {}", loaded.protocol.as_str()),
            })?;

        let id = SessionId::next();
        let publisher = inner.deps.bus.register(id).map_err(RedeskError::internal)?;
        inner.router.insert(id, publisher.clone());
        let core = Arc::new(SessionCore::new(
            id,
            publisher,
            inner.config.state_observer.clone(),
        ));
        let live = Live {
            profile,
            cancel: CancelToken::new(),
            queue: Arc::new(ControlQueue::new()),
            core: Arc::clone(&core),
        };
        let driver = SessionDriver {
            inner: Arc::clone(inner),
            id,
            profile_id: profile,
            first_profile: loaded,
            connector,
            core,
            cancel: live.cancel.clone(),
            queue: Arc::clone(&live.queue),
            frames,
        };
        {
            // Checked under the sessions lock: `close_all_and_wait` sets `closed` before it takes
            // the lock, so a session is either refused here or seen (and closed) by it.
            let mut sessions = inner.sessions();
            if inner.closed.load(Ordering::Acquire) {
                drop(sessions);
                inner.router.remove(id);
                inner.deps.bus.close_session(id);
                return Err(RedeskError::Cancelled);
            }
            sessions.insert(id, live);
        }
        on_id(id);
        inner
            .deps
            .runtime
            .spawn(supervise(Arc::clone(inner), driver));
        Ok(id)
    }

    /// Like [`Self::open`], creating the sink from a UI view through the platform factory.
    pub fn open_in_view(&self, profile: ProfileId, view: ViewHandle) -> Result<SessionId> {
        let frames = self.inner.deps.platform.frame_sinks.create(view)?;
        self.open(profile, frames)
    }

    /// Cancels the session (any state). The final `Cancelled` arrives as an event.
    pub fn close(&self, id: SessionId) -> Result<()> {
        self.with_live(id, |live| live.cancel.cancel())
    }

    /// Cancels every session. Non-blocking; the terminal events arrive as events.
    pub fn close_all(&self) {
        for live in self.inner.sessions().values() {
            live.cancel.cancel();
        }
    }

    /// Shutdown barrier: refuses new sessions, closes every session gracefully and waits until
    /// each one finished and published its terminal events to the bus (or `timeout` passed).
    /// Returns whether every session ended in time. Events still queued in the bus are the
    /// caller's to flush (the bus is owned by the composition root).
    pub async fn close_all_and_wait(&self, timeout: Duration) -> bool {
        self.inner.closed.store(true, Ordering::Release);
        self.close_all();
        let drained = async {
            loop {
                let notified = self.inner.drained.notified();
                tokio::pin!(notified);
                // Register before checking, so a session finishing in between is not missed.
                notified.as_mut().enable();
                if self.inner.sessions().is_empty() {
                    return;
                }
                notified.await;
            }
        };
        tokio::time::timeout(timeout, drained).await.is_ok()
    }

    /// Queues input; pointer moves coalesce. Never blocks.
    pub fn send_input(&self, id: SessionId, event: InputEvent) -> Result<PushOutcome> {
        self.with_live(id, |live| live.queue.push(ControlMsg::Input(event)))
    }

    pub fn resize(&self, id: SessionId, geometry: ViewGeometry) -> Result<()> {
        self.with_live(id, |live| {
            live.queue.push(ControlMsg::Resize(geometry));
        })
    }

    pub fn action(&self, id: SessionId, action: SessionAction) -> Result<()> {
        self.with_live(id, |live| {
            live.queue.push(ControlMsg::Action(action));
        })
    }

    /// Live sessions, oldest first.
    pub fn list(&self) -> Vec<SessionInfo> {
        let mut all: Vec<SessionInfo> = self
            .inner
            .sessions()
            .iter()
            .map(|(id, live)| SessionInfo {
                id: *id,
                profile: live.profile,
                state: live.core.state(),
            })
            .collect();
        all.sort_by_key(|s| s.id);
        all
    }

    fn with_live<R>(&self, id: SessionId, f: impl FnOnce(&Live) -> R) -> Result<R> {
        self.inner
            .sessions()
            .get(&id)
            .map(f)
            .ok_or_else(|| RedeskError::not_found(format!("session {id}")))
    }
}

/// Awaits the driver and publishes the terminal events.
async fn supervise(inner: Arc<Inner>, driver: SessionDriver) {
    let id = driver.id;
    let core = Arc::clone(&driver.core);
    let outcome = match inner.deps.runtime.spawn(driver.run()).await {
        Ok(outcome) => outcome,
        Err(e) if e.is_panic() => {
            // The payload is not logged: it may echo input. The panic hook already logged it.
            tracing::error!(session = %id, "session task panicked");
            Outcome::Disconnected(
                DisconnectReason::new(DisconnectCode::InternalError).with_retryable(false),
            )
        }
        Err(_) => Outcome::Cancelled,
    };
    // Fails every prompt still pending (they dismiss their dialogs through the critical lane).
    inner.broker.cancel_session(id);
    match outcome {
        Outcome::Cancelled => {
            core.critical(Critical::Cancelled);
            core.transition(SessionState::Cancelled);
        }
        Outcome::Disconnected(reason) => {
            core.critical(Critical::Disconnected(reason.clone()));
            core.transition(SessionState::Disconnected(reason));
        }
    }
    inner.router.remove(id);
    inner.deps.bus.close_session(id);
    inner.sessions().remove(&id);
    inner.drained.notify_waiters();
}
