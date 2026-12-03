//! Wires the domain together: paths, stores, vault, event bus, listener queue and the session
//! manager. The only place that knows every concrete type; the exported APIs only see
//! [`CoreShared`].

use std::fmt;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use redesk_core::RedeskError;
use redesk_core::events::EventBus;
use redesk_core::ids::SessionId;
use redesk_core::logging::{self, LogConfig, LogGuard};
use redesk_core::paths::AppPaths;
use redesk_core::profile::{GroupStore, ProfileStore};
use redesk_core::session::{
    DirectTransportFactory, InputEvent, ProfileService, SessionAction, SessionManager,
    SessionManagerConfig, SessionManagerDeps, TransportFactory,
};
use redesk_core::settings::AppSettings;
use redesk_core::trust::TrustStore;
use redesk_secrets::SecretStore;

use crate::core_api::CoreConfig;
use crate::events_api::{
    CoreBus, EventListener, FfiBusSink, FfiEvent, FfiEventQueue, profile_change_event,
    spawn_event_queue,
};
use crate::platform_wiring::{PlatformWiring, build_platform, panic_hook_config};
use crate::prompt_types::PromptStash;
use crate::runtime::runtime;
use crate::shell::{FfiViewStatus, PlatformShell, ShellOutput};
use crate::view_sink::ViewRegistry;

/// Everything the exported APIs share. Cheap to clone behind an `Arc`.
pub struct CoreShared {
    pub paths: AppPaths,
    pub profiles: Arc<ProfileStore>,
    pub groups: Arc<GroupStore>,
    pub profile_service: Arc<ProfileService>,
    pub trust: Arc<TrustStore>,
    pub manager: SessionManager,
    /// OS-facing session host: presenter views, keyboard grab, clipboard focus, UI thread.
    pub shell: Arc<dyn PlatformShell>,
    pub queue: Arc<FfiEventQueue>,
    pub bus: Arc<CoreBus>,
    pub stash: Arc<PromptStash>,
    pub views: Arc<ViewRegistry>,
    /// Built by `start_test_core`: loopback transports; `register_test_connector` needs it.
    pub test_connector: bool,
    /// Why the native platform layer is missing (no presenter, no clipboard sync, no
    /// reconnect-on-resume); `None` when it started or when a portable core was asked for.
    pub platform_degraded: Option<String>,
    /// OS-facing services; torn down in order after the sessions ended (see `shutdown`).
    platform: PlatformWiring,
}

impl CoreShared {
    /// Closes every session gracefully, waits for them to end and for their events to reach the
    /// listener queue, all within `timeout`. Returns whether everything finished in time. After
    /// this no session can be opened.
    ///
    /// The platform teardown (render threads, hooks, clipboard) cannot be interrupted: it is
    /// bounded by its own per-view timeouts, not by `timeout`. When it overruns the deadline the
    /// result is `false` and the listener-queue flush is skipped.
    pub async fn shutdown(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let sessions_ended = self.manager.close_all_and_wait(timeout).await;
        // Sessions are gone: run the platform teardown in its documented order (adapter watch,
        // OS events, views detach, device, hooks, clipboard); the listener-queue flush below needs
        // none of it. It may wait on render threads, so it must not hold a runtime worker hostage.
        tokio::task::block_in_place(|| self.platform.shutdown());
        // Nothing posts to the UI thread anymore: let go of the foreign object (reference cycle).
        self.shell.release_ui_thread();
        if Instant::now() >= deadline {
            tracing::warn!("platform teardown overran the shutdown deadline");
            return false;
        }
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

/// What the platform shell may do to the core: native input into a session, grab and presenter
/// notifications.
struct CoreOutput {
    manager: SessionManager,
    queue: Arc<FfiEventQueue>,
}

impl ShellOutput for CoreOutput {
    fn send_input(&self, session: SessionId, event: InputEvent) {
        // A session that ended meanwhile is a normal race.
        let _ = self.manager.send_input(session, event);
    }

    fn grab_released(&self, session: SessionId) {
        let _ = self.manager.action(session, SessionAction::SetGrab(false));
        self.queue.emit(FfiEvent::GrabReleased {
            session: session.get(),
        });
    }

    fn view_status(&self, session: SessionId, status: FfiViewStatus) {
        self.queue.emit(FfiEvent::ViewStatusChanged {
            session: session.get(),
            status,
        });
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
    logging::install_panic_hook(panic_hook_config(paths, settings));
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
    // Before any store opens: the native platform installs the `ReplaceFileW` replacer that every
    // store writes through. Loopback test cores stay free of OS hooks.
    let platform = build_platform(!test_connector);
    let (settings, settings_warning) = AppSettings::load_or_default(&paths.settings_file())?;
    if config.init_logging {
        init_process_logging(&paths, &settings);
    }
    // Logging is up: what the platform layer could not do is recorded (and reported to the
    // host through `RedeskCore::platform_degraded`).
    let platform_degraded = platform.degraded.clone();
    if let Some(reason) = &platform_degraded {
        tracing::warn!(error = %reason, "Windows platform services unavailable; running without presenter and OS integration");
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
            Arc::clone(&platform.shell),
        )))
        .map_err(RedeskError::internal)?,
    );
    let change_queue = Arc::clone(&queue);
    profiles.subscribe(move |change| {
        change_queue.emit(profile_change_event(change));
    });

    let manager = SessionManager::new(
        SessionManagerDeps {
            profiles: Arc::clone(&profiles),
            secrets: Arc::clone(&secrets),
            trust: Arc::clone(&trust),
            transports,
            platform: platform.services.clone(),
            bus: Arc::clone(&bus),
            runtime: runtime().handle().clone(),
        },
        SessionManagerConfig::default(),
    );
    // Real cores speak VNC natively; test cores (loopback transports) get their connector from
    // `register_test_connector` instead.
    if !test_connector {
        manager.register_connector(Arc::new(redesk_vnc::VncConnector::new()));
    }
    platform.shell.bind_output(Arc::new(CoreOutput {
        manager: manager.clone(),
        queue: Arc::clone(&queue),
    }));
    Ok(Arc::new(CoreShared {
        profile_service: Arc::new(ProfileService::new(Arc::clone(&profiles), secrets)),
        paths,
        profiles,
        groups: Arc::new(groups),
        trust,
        manager,
        shell: Arc::clone(&platform.shell),
        queue,
        bus,
        stash,
        views,
        test_connector,
        platform_degraded,
        platform,
    }))
}
