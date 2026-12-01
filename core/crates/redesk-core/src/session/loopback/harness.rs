//! Ready-made composition of the real stores, event bus and `SessionManager` over a temp
//! directory, with a channel on the receiving end of the bus. Used by the integration tests;
//! the future FFI tests can reuse it.

use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use redesk_secrets::MemorySecretStore;
use tokio::sync::mpsc;

use super::support::{
    LoopbackTransportFactory, RecordingFrameSink, RecordingFrameSinks, TextClipboard,
};
use crate::events::{Critical, EventBus, Sink, StateSnapshot};
use crate::ids::SessionId;
use crate::paths::AppPaths;
use crate::profile::{Profile, ProfileStore, Protocol};
use crate::prompt::{PromptRequest, PromptResponse};
use crate::session::{
    DEFAULT_CLOSE_GRACE, DEFAULT_STABLE_CONNECTION, ManualSystemEvents, PlatformServices,
    ProfileService, ReconnectConfig, SavePolicy, SessionManager, SessionManagerConfig,
    SessionManagerDeps, SessionState,
};
use crate::trust::TrustStore;

/// One bus delivery.
#[derive(Debug, Clone)]
pub enum Event {
    State(SessionId, StateSnapshot),
    Critical(SessionId, Critical),
}

struct ChannelSink(mpsc::UnboundedSender<Event>);

impl Sink<StateSnapshot, Critical> for ChannelSink {
    fn deliver_state(&self, session: SessionId, state: StateSnapshot) {
        let _ = self.0.send(Event::State(session, state));
    }
    fn deliver_critical(&self, session: SessionId, event: Critical) {
        let _ = self.0.send(Event::Critical(session, event));
    }
}

#[derive(Debug, Clone)]
pub struct HarnessOptions {
    pub reconnect: ReconnectConfig,
    pub reconnect_seed: u64,
    pub save_policy: SavePolicy,
    /// See `SessionManagerConfig::stable_connection`.
    pub stable_connection: Duration,
    /// See `SessionManagerConfig::close_grace`.
    pub close_grace: Duration,
    /// Longest wait for one event; `None` waits forever. Must be `None` under paused tokio
    /// time: the bus delivers from a real thread, and a virtual timeout would fire at once.
    pub event_timeout: Option<Duration>,
    /// See `SessionManagerConfig::inline_blocking`; set it together with a paused clock.
    pub inline_blocking: bool,
}

impl Default for HarnessOptions {
    fn default() -> Self {
        Self {
            reconnect: ReconnectConfig::default(),
            reconnect_seed: 1,
            save_policy: SavePolicy::Never,
            stable_connection: DEFAULT_STABLE_CONNECTION,
            close_grace: DEFAULT_CLOSE_GRACE,
            event_timeout: Some(Duration::from_secs(30)),
            inline_blocking: false,
        }
    }
}

pub struct Harness {
    pub manager: SessionManager,
    pub paths: AppPaths,
    pub profiles: Arc<ProfileStore>,
    pub profile_service: ProfileService,
    pub secrets: Arc<MemorySecretStore>,
    pub trust: Arc<TrustStore>,
    pub system_events: ManualSystemEvents,
    pub transports: Arc<LoopbackTransportFactory>,
    pub frames: Arc<RecordingFrameSink>,
    pub clipboard: Arc<TextClipboard>,
    /// Every state applied by any session, in order (tap on the state machine).
    pub transitions: Arc<Mutex<Vec<SessionState>>>,
    /// Receives what the bus delivers; `None` when a custom sink was supplied.
    pub events: Option<mpsc::UnboundedReceiver<Event>>,
    event_timeout: Option<Duration>,
    _bus: Arc<EventBus<StateSnapshot, Critical>>,
}

impl fmt::Debug for Harness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Harness").finish_non_exhaustive()
    }
}

impl Harness {
    /// Stores live under `root`. Must be called inside a tokio runtime.
    pub fn new(root: &Path, options: HarnessOptions) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut harness = Self::with_sink(root, options, Arc::new(ChannelSink(tx)));
        harness.events = Some(rx);
        harness
    }

    /// Same, delivering bus events to `sink` (for example one that blocks).
    pub fn with_sink(
        root: &Path,
        options: HarnessOptions,
        sink: Arc<dyn Sink<StateSnapshot, Critical>>,
    ) -> Self {
        let paths = AppPaths::with_app_dirs(root.join("roaming"), root.join("local"));
        paths.ensure_dirs().expect("create app dirs");
        let (profiles, _) = ProfileStore::open(paths.profiles_dir()).expect("open profiles");
        let profiles = Arc::new(profiles);
        let (trust, _) = TrustStore::load(paths.trusted_certs_file()).expect("load trust");
        let trust = Arc::new(trust);
        let secrets = Arc::new(MemorySecretStore::new());
        let system_events = ManualSystemEvents::new();
        let transports = Arc::new(LoopbackTransportFactory::default());
        let sinks = RecordingFrameSinks::default();
        let frames = Arc::clone(&sinks.0);
        let clipboard = Arc::new(TextClipboard::default());
        let bus = Arc::new(EventBus::start(sink).expect("start event bus"));

        let transitions = Arc::new(Mutex::new(Vec::new()));
        let tap = Arc::clone(&transitions);
        let manager = SessionManager::new(
            SessionManagerDeps {
                profiles: Arc::clone(&profiles),
                secrets: secrets.clone(),
                trust: Arc::clone(&trust),
                transports: transports.clone(),
                platform: PlatformServices {
                    frame_sinks: Arc::new(sinks),
                    clipboard: clipboard.clone(),
                    system_events: Arc::new(system_events.clone()),
                },
                bus: Arc::clone(&bus),
                runtime: tokio::runtime::Handle::current(),
            },
            SessionManagerConfig {
                reconnect: options.reconnect,
                save_policy: options.save_policy,
                reconnect_seed: Some(options.reconnect_seed),
                stable_connection: options.stable_connection,
                close_grace: options.close_grace,
                inline_blocking: options.inline_blocking,
                state_observer: Some(Arc::new(move |s: &SessionState| {
                    tap.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(s.clone());
                })),
            },
        );
        Self {
            profile_service: ProfileService::new(Arc::clone(&profiles), secrets.clone()),
            manager,
            paths,
            profiles,
            secrets,
            trust,
            system_events,
            transports,
            frames,
            clipboard,
            transitions,
            events: None,
            event_timeout: options.event_timeout,
            _bus: bus,
        }
    }

    /// Saves a new profile (default port) with `username`.
    pub fn add_profile(&self, protocol: Protocol, host: &str, username: &str) -> Profile {
        let mut profile = Profile::new(format!("{host} test"), protocol, host);
        profile.username = username.to_owned();
        self.profile_service.save(profile).expect("save profile")
    }

    /// Names of the states applied so far, e.g. `["idle", "connecting", ...]`.
    pub fn transition_names(&self) -> Vec<&'static str> {
        self.transitions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(SessionState::name)
            .collect()
    }

    pub async fn next_event(&mut self) -> Event {
        let timeout = self.event_timeout;
        let rx = self
            .events
            .as_mut()
            .expect("harness built with a custom sink");
        let next = match timeout {
            Some(limit) => tokio::time::timeout(limit, rx.recv())
                .await
                .expect("timed out waiting for an event"),
            None => rx.recv().await,
        };
        next.expect("event channel closed")
    }

    /// Skips events until `pick` returns a value. Skipped events are discarded.
    pub async fn wait_for<T>(&mut self, mut pick: impl FnMut(&Event) -> Option<T>) -> T {
        loop {
            let event = self.next_event().await;
            if let Some(found) = pick(&event) {
                return found;
            }
        }
    }

    /// Next critical event of `id` (state snapshots are skipped).
    pub async fn next_critical(&mut self, id: SessionId) -> Critical {
        self.wait_for(|e| match e {
            Event::Critical(s, c) if *s == id => Some(c.clone()),
            _ => None,
        })
        .await
    }

    /// Waits for the next prompt of `id` and answers it.
    pub async fn answer_prompt(
        &mut self,
        id: SessionId,
        response: PromptResponse,
    ) -> PromptRequest {
        let request = self
            .wait_for(|e| match e {
                Event::Critical(s, Critical::PromptRaised(r)) if *s == id => Some(r.clone()),
                _ => None,
            })
            .await;
        self.manager
            .prompts()
            .respond(request.id, id, response)
            .expect("respond to prompt");
        request
    }

    /// Waits for the terminal critical event (`Disconnected` or `Cancelled`) of `id`.
    pub async fn finish(&mut self, id: SessionId) -> Critical {
        self.wait_for(|e| match e {
            Event::Critical(s, c @ (Critical::Disconnected(_) | Critical::Cancelled))
                if *s == id =>
            {
                Some(c.clone())
            }
            _ => None,
        })
        .await
    }

    /// Waits until a snapshot with `state` was delivered for `id`.
    pub async fn wait_state(&mut self, id: SessionId, state: &SessionState) -> StateSnapshot {
        self.wait_for(|e| match e {
            Event::State(s, snap) if *s == id && snap.state.name() == state.name() => {
                Some(snap.clone())
            }
            _ => None,
        })
        .await
    }
}
