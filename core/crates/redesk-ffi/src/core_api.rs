//! The entry point: [`start_core`] builds a [`RedeskCore`], which hands out the sub-APIs.

use std::sync::Arc;

use std::time::Duration;

use crate::blocking::run_blocking;
use crate::composition_root::{CoreShared, build_shared};
use crate::errors::CoreError;
use crate::events_api::{EventListener, FfiEventStats, event_stats};
use crate::profile_api::ProfileApi;
use crate::prompt_api::PromptApi;
use crate::runtime::spawn_abort_on_drop;
use crate::session_api::SessionApi;
use crate::settings_api::SettingsApi;
use crate::trust_api::TrustApi;

/// How to start the core.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CoreConfig {
    /// Roaming app directory (profiles, trust, settings). `None` with `local_dir` `None`: use
    /// `%APPDATA%\redesk` and `%LOCALAPPDATA%\redesk`. Both must be set or both unset.
    pub roaming_dir: Option<String>,
    /// Machine-local app directory (state, logs, dumps).
    pub local_dir: Option<String>,
    /// Keep secrets in memory instead of Windows Credential Manager (tests, portable runs).
    pub use_memory_secret_store: bool,
    /// Start file logging and the panic hook (once per process; later cores share them).
    pub init_logging: bool,
}

/// Starts the core: opens the stores and the event delivery thread. `async` because it reads
/// the app directories.
///
/// `listener` is called on one Rust thread, in order; see [`EventListener`].
#[uniffi::export]
pub async fn start_core(
    config: CoreConfig,
    listener: Box<dyn EventListener>,
) -> Result<Arc<RedeskCore>, CoreError> {
    run_blocking(move || {
        let shared = build_shared(&config, listener, false)?;
        Ok(Arc::new(RedeskCore::from_shared(shared)))
    })
    .await
}

/// Test builds only (feature `test-connector`, never in a release flavour): like [`start_core`],
/// but sessions run on in-memory transports against the loopback connector registered with
/// [`RedeskCore::register_test_connector`]. The symbol does not exist without the feature, so a
/// release binding has no trace of the test connector.
#[cfg(feature = "test-connector")]
#[uniffi::export]
pub async fn start_test_core(
    config: CoreConfig,
    listener: Box<dyn EventListener>,
) -> Result<Arc<RedeskCore>, CoreError> {
    run_blocking(move || {
        let shared = build_shared(&config, listener, true)?;
        Ok(Arc::new(RedeskCore::from_shared(shared)))
    })
    .await
}

/// Longest `shutdown` wait the core honours (a typo in the caller must not hang the app exit).
const MAX_SHUTDOWN_MS: u64 = 60_000;

/// Closes every session gracefully and waits (up to `timeout_ms`) until they ended and their
/// events reached the listener queue. Runs on the core runtime; abandoning the returned task
/// stops only the waiting, not the closing.
pub(crate) async fn shutdown_core(shared: Arc<CoreShared>, timeout_ms: u64) -> bool {
    let timeout = Duration::from_millis(timeout_ms.min(MAX_SHUTDOWN_MS));
    match spawn_abort_on_drop(async move { shared.shutdown(timeout).await }).await {
        Ok(clean) => clean,
        Err(e) => {
            tracing::error!(error = %e, "core shutdown task failed");
            false
        }
    }
}

/// Root object. The core lives as long as any handle to it does: this wrapper and every
/// sub-API (`sessions()`, `profiles()`, ...) keep it alive, so a shell that holds only
/// `Sessions()` is safe even when the GC finalizes the wrapper. Sessions are closed when the last
/// handle is released; call [`RedeskCore::shutdown`] on app exit for an orderly, awaited close.
#[derive(Debug, uniffi::Object)]
pub struct RedeskCore {
    shared: Arc<CoreShared>,
    profiles: Arc<ProfileApi>,
    sessions: Arc<SessionApi>,
    prompts: Arc<PromptApi>,
    trust: Arc<TrustApi>,
    settings: Arc<SettingsApi>,
    #[cfg(feature = "test-connector")]
    probes: std::sync::Mutex<
        std::collections::HashMap<
            redesk_core::profile::Protocol,
            redesk_core::session::loopback::LoopbackProbe,
        >,
    >,
}

impl RedeskCore {
    fn from_shared(shared: Arc<CoreShared>) -> Self {
        Self {
            profiles: ProfileApi::new(Arc::clone(&shared)),
            sessions: SessionApi::new(Arc::clone(&shared)),
            prompts: PromptApi::new(Arc::clone(&shared)),
            trust: TrustApi::new(Arc::clone(&shared)),
            settings: SettingsApi::new(Arc::clone(&shared)),
            shared,
            #[cfg(feature = "test-connector")]
            probes: std::sync::Mutex::default(),
        }
    }
}

#[uniffi::export]
impl RedeskCore {
    pub fn profiles(&self) -> Arc<ProfileApi> {
        Arc::clone(&self.profiles)
    }

    pub fn sessions(&self) -> Arc<SessionApi> {
        Arc::clone(&self.sessions)
    }

    pub fn prompts(&self) -> Arc<PromptApi> {
        Arc::clone(&self.prompts)
    }

    pub fn trust(&self) -> Arc<TrustApi> {
        Arc::clone(&self.trust)
    }

    pub fn settings(&self) -> Arc<SettingsApi> {
        Arc::clone(&self.settings)
    }

    /// Version of the native library (same as the free function `core_version`).
    pub fn version(&self) -> String {
        crate::VERSION.to_owned()
    }

    /// App-exit barrier: asks every session to disconnect gracefully, waits until they ended and
    /// their terminal events were handed to the listener, at most `timeout_ms` (capped at
    /// 60 s). Returns `false` when something was still running at the deadline. No session can
    /// be opened afterwards. Same as `sessions().shutdown(timeout_ms)`.
    pub async fn shutdown(&self, timeout_ms: u64) -> bool {
        shutdown_core(Arc::clone(&self.shared), timeout_ms).await
    }

    /// Why the native platform layer did not start (the app still runs, but draws nothing and has
    /// no clipboard sync or reconnect-on-resume): show a banner. `None` when it is healthy.
    /// The text is for logs and diagnostics, not a string-table key.
    pub fn platform_degraded(&self) -> Option<String> {
        self.shared.platform_degraded.clone()
    }

    /// Event delivery counters (diagnostics and tests). Cheap, lock-free reads.
    pub fn event_stats(&self) -> FfiEventStats {
        event_stats(&self.shared.queue, self.shared.bus.metrics())
    }
}

/// Counts the loopback connector of one protocol has seen (test builds only).
#[cfg(feature = "test-connector")]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct FfiLoopbackCounts {
    pub attempts: u64,
    pub inputs: u64,
    pub resizes: u64,
    pub actions: u64,
    /// Graceful disconnect requests (`close`, shutdown) the sessions received.
    pub disconnects: u64,
    /// Test-pattern frames the connector pushed (`frames_fps` in its script).
    pub frames: u64,
    /// Local-clipboard change notifications the sessions received.
    pub clipboard_changes: u64,
    /// The latest pointer event the sessions received, in remote pixels.
    pub last_pointer: Option<FfiLoopbackPointer>,
}

/// A pointer event as the loopback connector saw it (remote pixels).
#[cfg(feature = "test-connector")]
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct FfiLoopbackPointer {
    pub x: f32,
    pub y: f32,
    pub buttons: u8,
}

#[cfg(feature = "test-connector")]
#[uniffi::export]
impl RedeskCore {
    /// Registers a loopback connector for the protocol named in `config_toml` (see
    /// `redesk_core::session::loopback::LoopbackConfig`), replacing a previous one. Only on a
    /// core started with `start_test_core` (a core on real transports refuses with
    /// `Unsupported`, so the recording probe can never see a real connection). Only exists in
    /// builds with the `test-connector` feature.
    pub fn register_test_connector(&self, config_toml: String) -> Result<(), CoreError> {
        use redesk_core::session::loopback::LoopbackConnector;
        if !self.shared.test_connector {
            return Err(CoreError::from(redesk_core::RedeskError::Unsupported {
                detail: "register_test_connector needs a core from start_test_core".into(),
            }));
        }
        let connector = LoopbackConnector::from_toml(&config_toml)?;
        let probe = connector.probe();
        let connector = Arc::new(connector);
        let protocol = redesk_core::session::ProtocolConnector::protocol(connector.as_ref());
        self.shared.manager.register_connector(connector);
        self.probes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(protocol, probe);
        Ok(())
    }

    /// What the loopback connector of `protocol` received so far.
    pub fn test_connector_counts(
        &self,
        protocol: crate::common_types::FfiProtocol,
    ) -> Option<FfiLoopbackCounts> {
        let probes = self
            .probes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        probes.get(&protocol.into()).map(|p| FfiLoopbackCounts {
            attempts: p.attempts().len() as u64,
            inputs: p.inputs().len() as u64,
            resizes: p.resizes().len() as u64,
            actions: p.actions().len() as u64,
            disconnects: p.disconnects() as u64,
            frames: p.frames(),
            clipboard_changes: p.clipboard_changes(),
            last_pointer: p.last_pointer().map(|(x, y, buttons)| FfiLoopbackPointer {
                x,
                y,
                buttons,
            }),
        })
    }
}
