//! Wires the domain together: paths, stores, vault, event bus, listener queue and the session
//! manager. The only place that knows every concrete type; the exported APIs only see
//! [`CoreShared`].

use std::fmt;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use redesk_core::RedeskError;
use redesk_core::events::EventBus;
use redesk_core::logging::{self, LogConfig, LogGuard, PanicHookConfig};
use redesk_core::paths::AppPaths;
use redesk_core::profile::{GroupStore, ProfileStore};
use redesk_core::session::{
    DirectTransportFactory, FrameSinkFactory, ManualSystemEvents, NoClipboard, PlatformServices,
    ProfileService, SessionManager, SessionManagerConfig, SessionManagerDeps, TransportFactory,
};
use redesk_core::settings::AppSettings;
use redesk_core::trust::TrustStore;
use redesk_secrets::SecretStore;

use crate::core_api::CoreConfig;
use crate::events_api::{
    CoreBus, EventListener, FfiBusSink, FfiEventQueue, profile_change_event, spawn_event_queue,
};
use crate::prompt_types::PromptStash;
use crate::runtime::runtime;
use crate::view_sink::{NullFrameSinkFactory, ViewRegistry};

/// Everything the exported APIs share. Cheap to clone behind an `Arc`.
pub struct CoreShared {
    pub paths: AppPaths,
    pub profiles: Arc<ProfileStore>,
    pub groups: Arc<GroupStore>,
    pub profile_service: Arc<ProfileService>,
    pub trust: Arc<TrustStore>,
    pub manager: SessionManager,
    /// Creates the sink of an attached view (P05 swaps in the presenter-backed factory).
    pub frame_sinks: Arc<dyn FrameSinkFactory>,
    pub queue: Arc<FfiEventQueue>,
    pub bus: Arc<CoreBus>,
    pub stash: Arc<PromptStash>,
    pub views: Arc<ViewRegistry>,
    /// Built by `start_test_core`: loopback transports; `register_test_connector` needs it.
    pub test_connector: bool,
}

impl CoreShared {
    /// Closes every session gracefully, waits for them to end and for their events to reach the
    /// listener queue, all within `timeout`. Returns whether everything finished in time. After
    /// this no session can be opened.
    pub async fn shutdown(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let sessions_ended = self.manager.close_all_and_wait(timeout).await;
        // The bus hands events to the listener queue on its own thread: poll until it is empty
        // and the queue delivered everything (two clean polls in a row, so a state snapshot that
        // was in flight behind the last critical event is not missed).
        let mut clean_polls = 0;
        while clean_polls < 2 {
            if self.events_flushed() {
                clean_polls += 1;
            } else {
                clean_polls = 0;
            }
            if Instant::now() >= deadline {
                return sessions_ended && self.events_flushed();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        sessions_ended
    }

    fn events_flushed(&self) -> bool {
        let c = self.queue.counters();
        let handled = c.delivered.load(Ordering::Relaxed)
            + c.listener_errors.load(Ordering::Relaxed)
            + c.delivery_panics.load(Ordering::Relaxed);
        self.bus.metrics().critical_pending == 0 && handled >= c.enqueued.load(Ordering::Relaxed)
    }
}

/// The core lives as long as any handle to it: the `RedeskCore` wrapper and every sub-API hold
/// an `Arc<CoreShared>`. When the last one is released (or finalized by the foreign GC) the
/// sessions are closed, without waiting. Orderly exit goes through `shutdown` instead.
impl Drop for CoreShared {
    fn drop(&mut self) {
        self.manager.close_all();
    }
}

impl fmt::Debug for CoreShared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CoreShared")
            .field("paths", &self.paths)
            .finish_non_exhaustive()
    }
}

static LOG_GUARD: OnceLock<Mutex<Option<LogGuard>>> = OnceLock::new();

/// Installs logging and the panic hook once per process (later cores share them).
fn init_process_logging(paths: &AppPaths, settings: &AppSettings) {
    let slot = LOG_GUARD.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock().unwrap_or_else(PoisonError::into_inner);
    if guard.is_some() {
        return;
    }
    match logging::init(&LogConfig::from_settings(paths, settings)) {
        Ok(g) => *guard = Some(g),
        // Another subscriber is already installed (host process); keep going without our own.
        Err(e) => tracing::warn!(error = %e, "file logging not started"),
    }
    logging::install_panic_hook(PanicHookConfig::new(paths.logs_dir(), paths.dumps_dir()));
}

fn resolve_paths(config: &CoreConfig) -> Result<AppPaths, RedeskError> {
    match (&config.roaming_dir, &config.local_dir) {
        (Some(roaming), Some(local)) => Ok(AppPaths::with_app_dirs(roaming, local)),
        (None, None) => AppPaths::from_env(),
        _ => Err(RedeskError::invalid(
            "config",
            "roaming_dir and local_dir must be set together",
        )),
    }
}

fn secret_store(config: &CoreConfig) -> Arc<dyn SecretStore> {
    #[cfg(windows)]
    if !config.use_memory_secret_store {
        return Arc::new(redesk_secrets::CredentialManagerStore::new());
    }
    let _ = config;
    Arc::new(redesk_secrets::MemorySecretStore::new())
}

fn transports(test_connector: bool) -> Result<Arc<dyn TransportFactory>, RedeskError> {
    if test_connector {
        #[cfg(feature = "test-connector")]
        return Ok(Arc::new(
            redesk_core::session::loopback::LoopbackTransportFactory::default(),
        ));
        #[cfg(not(feature = "test-connector"))]
        return Err(RedeskError::Unsupported {
            detail: "this build has no test connector".into(),
        });
    }
    Ok(Arc::new(DirectTransportFactory::new(
        DirectTransportFactory::DEFAULT_TIMEOUT,
        None,
    )))
}

/// Builds the core. Blocks on disk I/O: call it from a blocking context (`start_core` does).
/// `test_connector` selects the in-memory transports of the loopback connector (test builds).
pub fn build_shared(
    config: &CoreConfig,
    listener: Box<dyn EventListener>,
    test_connector: bool,
) -> Result<Arc<CoreShared>, RedeskError> {
    let paths = resolve_paths(config)?;
    paths.ensure_dirs()?;
    let transports = transports(test_connector)?;
    let (settings, settings_warning) = AppSettings::load_or_default(&paths.settings_file())?;
    if config.init_logging {
        init_process_logging(&paths, &settings);
    }
    if let Some(w) = settings_warning {
        tracing::warn!(error = %w, "settings file was unreadable; defaults in use");
    }

    let secrets = secret_store(config);
    let (profiles, report) = ProfileStore::open(paths.profiles_dir())?;
    if !report.issues.is_empty() {
        tracing::warn!(
            issues = report.issues.len(),
            "some profile files could not be loaded"
        );
    }
    let profiles = Arc::new(profiles);
    let (groups, group_warning) = GroupStore::open(paths.groups_file())?;
    let (trust, trust_warning) = TrustStore::load(paths.trusted_certs_file())?;
    for w in [group_warning, trust_warning].into_iter().flatten() {
        tracing::warn!(error = %w, "a store file was unreadable and was moved aside");
    }
    let trust = Arc::new(trust);

    let queue = spawn_event_queue(listener)
        .map_err(|e| RedeskError::io("start event delivery thread", &e))?;
    let stash = Arc::new(PromptStash::default());
    let views = Arc::new(ViewRegistry::default());
    let bus: Arc<CoreBus> = Arc::new(
        EventBus::start(Arc::new(FfiBusSink::new(
            Arc::clone(&queue),
            Arc::clone(&stash),
            Arc::clone(&views),
        )))
        .map_err(RedeskError::internal)?,
    );
    let change_queue = Arc::clone(&queue);
    profiles.subscribe(move |change| {
        change_queue.emit(profile_change_event(change));
    });

    let frame_sinks: Arc<dyn FrameSinkFactory> = Arc::new(NullFrameSinkFactory);
    let manager = SessionManager::new(
        SessionManagerDeps {
            profiles: Arc::clone(&profiles),
            secrets: Arc::clone(&secrets),
            trust: Arc::clone(&trust),
            transports,
            platform: PlatformServices {
                frame_sinks: Arc::clone(&frame_sinks),
                clipboard: Arc::new(NoClipboard),
                // The platform crate supplies the real source in P05.
                system_events: Arc::new(ManualSystemEvents::new()),
            },
            bus: Arc::clone(&bus),
            runtime: runtime().handle().clone(),
        },
        SessionManagerConfig::default(),
    );
    Ok(Arc::new(CoreShared {
        profile_service: Arc::new(ProfileService::new(Arc::clone(&profiles), secrets)),
        paths,
        profiles,
        groups: Arc::new(groups),
        trust,
        manager,
        frame_sinks,
        queue,
        bus,
        stash,
        views,
        test_connector,
    }))
}
