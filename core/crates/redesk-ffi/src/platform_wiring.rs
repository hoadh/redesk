//! Builds the platform seams of the core: [`PlatformServices`], the [`PlatformShell`] and the
//! panic-hook configuration (opt-in minidump).
//!
//! On Windows the services come from `platform_windows::services::WindowsPlatform`: the
//! presenter-backed frame sinks, the native clipboard (real cores), real power / network /
//! display / adapter events (real cores), the `ReplaceFileW` atomic-file replacer and the
//! `MiniDumpWriteDump` dumper. Loopback test cores keep the presenter (so a diagnostics build can
//! show pixels) but stay free of OS hooks: no system-events window, no clipboard bridge, no
//! replacer change. Everywhere else the portable stand-ins are used: `ManualSystemEvents`,
//! `NoClipboard`, `fs::rename`, [`NullShell`].

use std::sync::Arc;

use redesk_core::logging::PanicHookConfig;
use redesk_core::paths::AppPaths;
use redesk_core::session::{ManualSystemEvents, NoClipboard, PlatformServices};
use redesk_core::settings::AppSettings;

use crate::shell::{NullFrameSink, NullShell, PlatformShell};

/// Everything the composition root needs from the platform.
pub struct PlatformWiring {
    pub services: PlatformServices,
    pub shell: Arc<dyn PlatformShell>,
    /// Set when a native platform was asked for but could not start (the wiring is portable).
    pub degraded: Option<String>,
    native: NativePlatform,
}

impl std::fmt::Debug for PlatformWiring {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlatformWiring").finish_non_exhaustive()
    }
}

impl PlatformWiring {
    /// Tears the platform down in the documented order (`WindowsPlatform::shutdown`).
    /// Idempotent; also runs when the wiring is dropped.
    pub fn shutdown(&self) {
        self.native.shutdown();
    }
}

#[cfg(windows)]
struct NativePlatform(Option<platform_windows::services::WindowsPlatform>);

#[cfg(not(windows))]
struct NativePlatform;

impl NativePlatform {
    fn none() -> Self {
        #[cfg(windows)]
        {
            Self(None)
        }
        #[cfg(not(windows))]
        {
            Self
        }
    }

    fn shutdown(&self) {
        #[cfg(windows)]
        if let Some(platform) = &self.0 {
            platform.shutdown();
        }
    }
}

/// Builds the platform seams. `native` is false for loopback test cores (no OS hooks).
///
/// Runs before logging exists, so it logs nothing: a platform that could not start is returned
/// in [`PlatformWiring::degraded`] and the composition root reports it once logging is up.
pub fn build_platform(native: bool) -> PlatformWiring {
    #[cfg(windows)]
    {
        match build_windows(native) {
            Ok(wiring) => wiring,
            // Degrade (no presenter, no reconnect-on-resume) rather than refuse to start.
            Err(e) => {
                let mut wiring = portable_wiring();
                wiring.degraded = Some(e.to_string());
                wiring
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = native;
        portable_wiring()
    }
}

fn portable_wiring() -> PlatformWiring {
    PlatformWiring {
        services: PlatformServices {
            frame_sinks: Arc::new(NullFrames),
            clipboard: Arc::new(NoClipboard),
            system_events: Arc::new(ManualSystemEvents::new()),
        },
        shell: Arc::new(NullShell::default()),
        degraded: None,
        native: NativePlatform::none(),
    }
}

/// Frame-sink factory of the portable wiring: sinks that discard pixels.
#[derive(Debug, Default)]
struct NullFrames;

impl redesk_core::session::FrameSinkFactory for NullFrames {
    fn create(
        &self,
        _view: redesk_core::session::ViewHandle,
    ) -> redesk_core::error::Result<Arc<dyn redesk_core::session::FrameSink>> {
        Ok(Arc::new(NullFrameSink))
    }
}

#[cfg(windows)]
fn build_windows(native: bool) -> redesk_core::error::Result<PlatformWiring> {
    use platform_windows::services::{ShutdownStage, WindowsPlatform};

    use crate::shell::windows_shell::WindowsShell;

    let shell = WindowsShell::new(native)?;
    if native {
        // First start wins: every store (profiles, groups, trust, settings, local state) writes
        // through `ReplaceFileW` from here on.
        redesk_core::atomic_file::set_default_replacer(Arc::new(
            platform_windows::file_replacer::ReplaceFileReplacer,
        ));
    }
    let mut builder = WindowsPlatform::builder().frame_sinks(shell.frame_sinks());
    if !native {
        builder = builder.without_os_events();
    }
    if let Some(clipboard) = shell.clipboard_service() {
        builder = builder.clipboard(clipboard);
    }
    let stage = |shell: &Arc<WindowsShell>, f: fn(&WindowsShell)| {
        let shell = Arc::clone(shell);
        move || f(&shell)
    };
    let platform = builder
        .on_shutdown(
            ShutdownStage::CancelSessions,
            stage(&shell, WindowsShell::stop_adapter_watch),
        )
        .on_shutdown(
            ShutdownStage::DetachViews,
            stage(&shell, WindowsShell::shutdown_views),
        )
        .on_shutdown(
            ShutdownStage::UninstallHooks,
            stage(&shell, WindowsShell::stop_grab),
        )
        .on_shutdown(
            ShutdownStage::RevokeClipboard,
            stage(&shell, WindowsShell::stop_clipboard),
        )
        .build()?;
    let services = platform.services();
    shell.watch_adapter_changes(&services.system_events);
    if native {
        shell.prewarm_in_background();
    }
    Ok(PlatformWiring {
        services,
        shell,
        degraded: None,
        native: NativePlatform(Some(platform)),
    })
}

/// Panic-hook configuration. The dumper is registered on Windows but only runs when the user
/// opted in (`settings.minidump_opt_in`, read at process start: a change needs a restart).
pub fn panic_hook_config(paths: &AppPaths, settings: &AppSettings) -> PanicHookConfig {
    let config = PanicHookConfig::new(paths.logs_dir(), paths.dumps_dir());
    #[cfg(windows)]
    let config = config.with_minidump(
        settings.minidump_opt_in,
        Arc::new(platform_windows::minidump::MiniDumpCrashDumper::new()),
    );
    #[cfg(not(windows))]
    let _ = settings;
    config
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_cores_get_portable_services() {
        let wiring = build_platform(false);
        let _rx = wiring.services.system_events.subscribe();
        wiring.shutdown();
        wiring.shutdown();
    }

    #[cfg(windows)]
    #[test]
    fn native_cores_get_real_system_events_and_shut_down_cleanly() {
        let wiring = build_platform(true);
        assert!(wiring.native.0.is_some(), "Windows platform must start");
        assert!(wiring.degraded.is_none());
        let _rx = wiring.services.system_events.subscribe();
        wiring.shutdown();
        wiring.shutdown();
    }

    #[test]
    fn minidump_is_only_enabled_by_the_setting() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_app_dirs(tmp.path().join("r"), tmp.path().join("l"));
        let off = panic_hook_config(&paths, &AppSettings::default());
        assert!(!off.minidump_opt_in);
        let on = panic_hook_config(
            &paths,
            &AppSettings {
                minidump_opt_in: true,
                ..AppSettings::default()
            },
        );
        assert_eq!(on.minidump_opt_in, cfg!(windows));
    }
}
