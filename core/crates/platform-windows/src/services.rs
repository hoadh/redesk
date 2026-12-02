//! Assembles the platform pieces into the core's [`PlatformServices`] and owns teardown order.
//!
//! Extension points (each one call on [`WindowsPlatformBuilder`]):
//! * [`frame_sinks`](WindowsPlatformBuilder::frame_sinks): the presenter-backed sink factory,
//! * [`clipboard`](WindowsPlatformBuilder::clipboard): the native clipboard bridge,
//! * [`on_shutdown`](WindowsPlatformBuilder::on_shutdown): a teardown action of a component
//!   (render-thread join, view detach, device release, hook uninstall, clipboard revoke...)
//!   registered under the [`ShutdownStage`] it belongs to.
//!
//! Without a frame-sink factory, opening a view fails with `Unsupported` (nothing pretends to
//! render). Without a clipboard the core's `NoClipboard` is used (clipboard sync is off).

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use redesk_core::error::{RedeskError, Result};
use redesk_core::session::{
    Clipboard, FrameSink, FrameSinkFactory, ManualSystemEvents, NoClipboard, PlatformServices,
    SystemEvents, ViewHandle,
};

use crate::panic_guard::guard;
use crate::system_events::WindowsSystemEvents;

/// Teardown stages in the order [`WindowsPlatform::shutdown`] runs them (phase 05 lifecycle):
/// sessions cancel -> render threads join -> views detach -> device release -> runtime shutdown
/// -> hook uninstall -> clipboard ownership revoke.
///
/// The system-events window is stopped right after `CancelSessions`: nothing consumes events
/// once sessions are cancelled, and a late adapter-change must not trigger a device rebuild
/// while the device is being released.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShutdownStage {
    CancelSessions,
    JoinRenderThreads,
    DetachViews,
    ReleaseDevice,
    RuntimeShutdown,
    UninstallHooks,
    RevokeClipboard,
}

type ShutdownAction = Box<dyn FnOnce() + Send>;

/// Factory used when no presenter was registered: every `create` reports `Unsupported`.
#[derive(Debug)]
struct NoPresenter;

impl FrameSinkFactory for NoPresenter {
    fn create(&self, _view: ViewHandle) -> Result<Arc<dyn FrameSink>> {
        Err(RedeskError::Unsupported {
            detail: "no presenter is registered with the platform".into(),
        })
    }
}

#[derive(Default)]
pub struct WindowsPlatformBuilder {
    os_events_disabled: bool,
    frame_sinks: Option<Arc<dyn FrameSinkFactory>>,
    clipboard: Option<Arc<dyn Clipboard>>,
    actions: Vec<(ShutdownStage, ShutdownAction)>,
}

impl fmt::Debug for WindowsPlatformBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WindowsPlatformBuilder")
            .field("frame_sinks", &self.frame_sinks.is_some())
            .field("clipboard", &self.clipboard.is_some())
            .field("shutdown_actions", &self.actions.len())
            .finish()
    }
}

impl WindowsPlatformBuilder {
    #[must_use]
    pub fn frame_sinks(mut self, factory: Arc<dyn FrameSinkFactory>) -> Self {
        self.frame_sinks = Some(factory);
        self
    }

    #[must_use]
    pub fn clipboard(mut self, clipboard: Arc<dyn Clipboard>) -> Self {
        self.clipboard = Some(clipboard);
        self
    }

    /// Skips the hidden OS-event window (power, network, display, adapter): the platform then
    /// offers a manual event source that never fires. For loopback test cores that must stay
    /// free of OS hooks.
    #[must_use]
    pub fn without_os_events(mut self) -> Self {
        self.os_events_disabled = true;
        self
    }

    /// Registers `action` to run in `stage` during [`WindowsPlatform::shutdown`] (registration
    /// order within a stage). Actions run once, each under panic containment.
    #[must_use]
    pub fn on_shutdown(
        mut self,
        stage: ShutdownStage,
        action: impl FnOnce() + Send + 'static,
    ) -> Self {
        self.actions.push((stage, Box::new(action)));
        self
    }

    /// Starts the OS event source and returns the platform.
    pub fn build(self) -> Result<WindowsPlatform> {
        let mut actions = self.actions;
        actions.sort_by_key(|(stage, _)| *stage); // stable: keeps registration order per stage
        let (system_events, windows_events): (Arc<dyn SystemEvents>, _) = if self.os_events_disabled
        {
            (Arc::new(ManualSystemEvents::new()), None)
        } else {
            let events = Arc::new(WindowsSystemEvents::start()?);
            (events.clone(), Some(events))
        };
        Ok(WindowsPlatform {
            system_events,
            windows_events,
            frame_sinks: self.frame_sinks.unwrap_or_else(|| Arc::new(NoPresenter)),
            clipboard: self.clipboard.unwrap_or_else(|| Arc::new(NoClipboard)),
            actions: Mutex::new(actions),
        })
    }
}

/// The Windows implementation of the platform seam. Keep it alive as long as the core.
pub struct WindowsPlatform {
    system_events: Arc<dyn SystemEvents>,
    windows_events: Option<Arc<WindowsSystemEvents>>,
    frame_sinks: Arc<dyn FrameSinkFactory>,
    clipboard: Arc<dyn Clipboard>,
    actions: Mutex<Vec<(ShutdownStage, ShutdownAction)>>,
}

impl fmt::Debug for WindowsPlatform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WindowsPlatform").finish_non_exhaustive()
    }
}

impl WindowsPlatform {
    pub fn builder() -> WindowsPlatformBuilder {
        WindowsPlatformBuilder::default()
    }

    /// The services handed to the session manager.
    pub fn services(&self) -> PlatformServices {
        PlatformServices {
            frame_sinks: Arc::clone(&self.frame_sinks),
            clipboard: Arc::clone(&self.clipboard),
            system_events: Arc::clone(&self.system_events),
        }
    }

    /// The event source the sessions subscribe to (`ManualSystemEvents` without OS events).
    pub fn system_events(&self) -> &Arc<dyn SystemEvents> {
        &self.system_events
    }

    fn stop_os_events(&self) {
        if let Some(events) = &self.windows_events {
            events.stop();
        }
    }

    /// Runs the registered teardown actions in [`ShutdownStage`] order, stops the OS event
    /// source after `CancelSessions`, and is idempotent (later calls do nothing). A panicking
    /// action is logged and the remaining ones still run.
    pub fn shutdown(&self) {
        let actions =
            std::mem::take(&mut *self.actions.lock().unwrap_or_else(PoisonError::into_inner));
        let mut events_stopped = false;
        for (stage, action) in actions {
            if stage > ShutdownStage::CancelSessions && !events_stopped {
                self.stop_os_events();
                events_stopped = true;
            }
            guard("platform-shutdown", (), || {
                tracing::debug!(?stage, "platform shutdown step");
                action();
            });
        }
        self.stop_os_events(); // idempotent; covers "no action after CancelSessions"
    }
}

impl Drop for WindowsPlatform {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutdown_runs_stages_in_order_once_and_survives_a_panic() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let step = |stage: ShutdownStage| {
            let log = Arc::clone(&log);
            move || log.lock().unwrap().push(stage)
        };
        let platform = WindowsPlatform::builder()
            .on_shutdown(
                ShutdownStage::RevokeClipboard,
                step(ShutdownStage::RevokeClipboard),
            )
            .on_shutdown(ShutdownStage::DetachViews, || panic!("expected test panic"))
            .on_shutdown(
                ShutdownStage::CancelSessions,
                step(ShutdownStage::CancelSessions),
            )
            .on_shutdown(
                ShutdownStage::UninstallHooks,
                step(ShutdownStage::UninstallHooks),
            )
            .build()
            .unwrap();
        let mut rx = platform.services().system_events.subscribe();
        platform.shutdown();
        platform.shutdown();
        assert_eq!(
            *log.lock().unwrap(),
            vec![
                ShutdownStage::CancelSessions,
                ShutdownStage::UninstallHooks,
                ShutdownStage::RevokeClipboard
            ]
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn defaults_are_honest_about_missing_pieces() {
        let platform = WindowsPlatform::builder().build().unwrap();
        let services = platform.services();
        assert!(matches!(
            services.frame_sinks.create(ViewHandle(1)),
            Err(RedeskError::Unsupported { .. })
        ));
        assert!(services.clipboard.get_text().is_none());
    }
}
