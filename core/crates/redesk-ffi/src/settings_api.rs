//! App settings (`settings.toml`, roaming) and the window placement in `state.toml` (local).
//! All calls are `async` (file I/O). Updates are applied onto the stored file, so unknown keys
//! written by a newer build survive.

use std::sync::{Arc, Mutex, PoisonError};

use redesk_core::local_state::LocalState;
use redesk_core::settings::{AppSettings, LogLevel, Theme};

use crate::blocking::run_blocking;
use crate::common_types::FfiProtocol;
use crate::composition_root::CoreShared;
use crate::errors::CoreError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiTheme {
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiLogLevel {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

/// User preferences. Defaults are privacy preserving (no update check, no minidumps). Release
/// builds log at `Info` at most, whatever is stored here. A new `log_level` applies at the next
/// start.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiAppSettings {
    pub theme: FfiTheme,
    pub default_protocol: FfiProtocol,
    pub log_level: FfiLogLevel,
    pub update_check_enabled: bool,
    pub minidump_opt_in: bool,
}

impl From<&AppSettings> for FfiAppSettings {
    fn from(s: &AppSettings) -> Self {
        Self {
            theme: match s.theme {
                Theme::System => FfiTheme::System,
                Theme::Light => FfiTheme::Light,
                Theme::Dark => FfiTheme::Dark,
            },
            default_protocol: s.default_protocol.into(),
            log_level: match s.log_level {
                LogLevel::Error => FfiLogLevel::Error,
                LogLevel::Warn => FfiLogLevel::Warn,
                LogLevel::Info => FfiLogLevel::Info,
                LogLevel::Debug => FfiLogLevel::Debug,
                LogLevel::Trace => FfiLogLevel::Trace,
            },
            update_check_enabled: s.update_check_enabled,
            minidump_opt_in: s.minidump_opt_in,
        }
    }
}

impl FfiAppSettings {
    fn apply_to(&self, s: &mut AppSettings) {
        s.theme = match self.theme {
            FfiTheme::System => Theme::System,
            FfiTheme::Light => Theme::Light,
            FfiTheme::Dark => Theme::Dark,
        };
        s.default_protocol = self.default_protocol.into();
        s.log_level = match self.log_level {
            FfiLogLevel::Error => LogLevel::Error,
            FfiLogLevel::Warn => LogLevel::Warn,
            FfiLogLevel::Info => LogLevel::Info,
            FfiLogLevel::Debug => LogLevel::Debug,
            FfiLogLevel::Trace => LogLevel::Trace,
        };
        s.update_check_enabled = self.update_check_enabled;
        s.minidump_opt_in = self.minidump_opt_in;
    }
}

/// Longest accepted window placement string (opaque to the core).
const MAX_PLACEMENT_CHARS: usize = 4096;

/// Settings and local UI state.
#[derive(Debug, uniffi::Object)]
pub struct SettingsApi {
    shared: Arc<CoreShared>,
    /// Serializes read-modify-write cycles of the two files.
    write_lock: Arc<Mutex<()>>,
}

impl SettingsApi {
    pub(crate) fn new(shared: Arc<CoreShared>) -> Arc<Self> {
        Arc::new(Self {
            shared,
            write_lock: Arc::default(),
        })
    }
}

#[uniffi::export]
impl SettingsApi {
    /// Stored settings, or defaults when there is no file. A corrupt file is moved aside.
    pub async fn get(&self) -> Result<FfiAppSettings, CoreError> {
        let path = self.shared.paths.settings_file();
        run_blocking(move || {
            let (s, _) = AppSettings::load_or_default(&path)?;
            Ok(FfiAppSettings::from(&s))
        })
        .await
    }

    /// Saves `settings` and returns what is stored now.
    pub async fn update(&self, settings: FfiAppSettings) -> Result<FfiAppSettings, CoreError> {
        let path = self.shared.paths.settings_file();
        let lock = Arc::clone(&self.write_lock);
        run_blocking(move || {
            let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
            let (mut stored, _) = AppSettings::load_or_default(&path)?;
            settings.apply_to(&mut stored);
            stored.save(&path)?;
            Ok(FfiAppSettings::from(&stored))
        })
        .await
    }

    /// Opaque window placement saved by the shell (machine-local), if any.
    pub async fn window_placement(&self) -> Result<Option<String>, CoreError> {
        let path = self.shared.paths.state_file();
        run_blocking(move || Ok(LocalState::load_or_default(&path)?.0.window_placement)).await
    }

    pub async fn set_window_placement(&self, placement: Option<String>) -> Result<(), CoreError> {
        if placement
            .as_ref()
            .is_some_and(|p| p.chars().count() > MAX_PLACEMENT_CHARS)
        {
            return Err(CoreError::invalid("placement", "too long"));
        }
        let path = self.shared.paths.state_file();
        let lock = Arc::clone(&self.write_lock);
        run_blocking(move || {
            let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
            let (mut state, _) = LocalState::load_or_default(&path)?;
            state.window_placement = placement;
            state.save(&path)
        })
        .await
    }
}
