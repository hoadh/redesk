//! The Windows [`PlatformShell`]: presenter views on the hardware device pool, the keyboard-grab
//! pump, the clipboard focus and the UI-thread bridge.
//!
//! Threads: `prepare_view` runs off the UI thread (it may create the D3D device); `bind_panel`
//! and `unbind` run on the UI thread; the presenter's render threads and the clipboard / grab
//! threads are internal. The UI dispatcher handed to the presenter posts through [`UiBridge`]
//! (token round trip through the shell, see `ui_thread.rs`).

mod grab_pump;
mod view;

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use platform_windows::clipboard::{ClipboardBridge, ClipboardConfig};
use platform_windows::presenter::{DevicePool, PresenterFrameSinkFactory, UiDispatcher};
use redesk_core::RedeskError;
use redesk_core::error::Result;
use redesk_core::ids::SessionId;
use redesk_core::session::{Clipboard, FrameSinkFactory, InputEvent, SystemEvent, SystemEvents};
use tokio::task::JoinHandle;

use self::grab_pump::GrabPump;
use self::view::{WindowsView, map_presenter_error, status_to_ffi, translate_detached};
use super::{PlatformShell, ShellOutput, ShellView, UiBridge, UiThread};
use crate::runtime::runtime;
use crate::session_types::FfiInputEvent;

/// Hands presenter UI jobs to the shell through the token bridge.
struct BridgeDispatcher(Arc<UiBridge>);

impl UiDispatcher for BridgeDispatcher {
    fn post(&self, job: Box<dyn FnOnce() + Send>) -> bool {
        self.0.post_job(job)
    }
}

pub struct WindowsShell {
    factory: Arc<PresenterFrameSinkFactory>,
    ui: Arc<UiBridge>,
    output: Arc<OnceLock<Arc<dyn ShellOutput>>>,
    grab: GrabPump,
    clipboard: Option<Arc<ClipboardBridge>>,
    adapter_watch: Mutex<Option<JoinHandle<()>>>,
    /// The session that owns focus (clipboard and grab follow it).
    focused: Mutex<Option<SessionId>>,
}

impl std::fmt::Debug for WindowsShell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowsShell")
            .field("factory", &self.factory)
            .field("clipboard", &self.clipboard.is_some())
            .finish_non_exhaustive()
    }
}

impl WindowsShell {
    /// `native`: real core: hardware device pool and the clipboard bridge. Loopback test cores
    /// use the WARP pool unless `REDESK_PRESENTER_HARDWARE` is set (smoke tests on a GPU). The presenter, the UI bridge and
    /// the grab pump (which installs a hook only on demand) are always there.
    pub fn new(native: bool) -> Result<Arc<Self>> {
        let ui = Arc::new(UiBridge::default());
        let dispatcher: Arc<dyn UiDispatcher> = Arc::new(BridgeDispatcher(Arc::clone(&ui)));
        let pool = if native || std::env::var_os("REDESK_PRESENTER_HARDWARE").is_some() {
            DevicePool::global_hardware()
        } else {
            // Loopback test cores (CI, FFI tests) render on WARP: deterministic and GPU-less.
            DevicePool::global_warp()
        };
        let factory = Arc::new(PresenterFrameSinkFactory::new(pool, Some(dispatcher)));
        let output: Arc<OnceLock<Arc<dyn ShellOutput>>> = Arc::new(OnceLock::new());
        let grab = GrabPump::start(Arc::clone(&output))
            .map_err(|e| RedeskError::io("start keyboard grab pump", &e))?;
        let clipboard = if native {
            match ClipboardBridge::start(ClipboardConfig::default()) {
                Ok(bridge) => Some(Arc::new(bridge)),
                // Degrade: no clipboard sync rather than no core.
                Err(e) => {
                    tracing::warn!(error = %e, "clipboard bridge unavailable");
                    None
                }
            }
        } else {
            None
        };
        Ok(Arc::new(Self {
            factory,
            ui,
            output,
            grab,
            clipboard,
            adapter_watch: Mutex::new(None),
            focused: Mutex::new(None),
        }))
    }

    /// The factory for `PlatformServices::frame_sinks` (`SessionManager::open_in_view`).
    pub fn frame_sinks(&self) -> Arc<dyn FrameSinkFactory> {
        self.factory.clone()
    }

    /// The clipboard for `PlatformServices::clipboard` (`None` without a bridge).
    pub fn clipboard_service(&self) -> Option<Arc<dyn Clipboard>> {
        self.clipboard.as_ref().map(|c| c.platform_clipboard())
    }

    /// Creates the hardware device on a blocking thread now, so the first tab does not pay for it.
    pub fn prewarm_in_background(&self) {
        let factory = Arc::clone(&self.factory);
        runtime().spawn_blocking(move || match factory.prewarm() {
            Ok(adapter) => tracing::info!(%adapter, "presenter device ready"),
            Err(e) => tracing::warn!(error = %e, "presenter device prewarm failed"),
        });
    }

    /// Rebuilds the views' device when the OS reports an adapter change (`SystemEvents`).
    pub fn watch_adapter_changes(&self, events: &Arc<dyn SystemEvents>) {
        let mut rx = events.subscribe();
        let factory = Arc::clone(&self.factory);
        let task = runtime().spawn(async move {
            use tokio::sync::broadcast::error::RecvError;
            loop {
                match rx.recv().await {
                    Ok(SystemEvent::AdapterChanged) => factory.on_adapter_changed(),
                    Ok(_) => {}
                    // Missed events: assume the worst, rebuilding is cheap and idempotent.
                    Err(RecvError::Lagged(_)) => factory.on_adapter_changed(),
                    Err(RecvError::Closed) => break,
                }
            }
        });
        *self
            .adapter_watch
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(task);
    }

    /// Shutdown stage `CancelSessions`: stop reacting to adapter changes before the device goes.
    pub fn stop_adapter_watch(&self) {
        if let Some(task) = self
            .adapter_watch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            task.abort();
        }
    }

    /// Shutdown stage `DetachViews`: render threads stop and panels are released (through the UI
    /// dispatcher when called off the UI thread) before the device is released. Views the shell
    /// already unbound are gone from the factory, so nothing is detached twice.
    pub fn shutdown_views(&self) {
        self.factory.shutdown_views();
    }

    fn apply_focus(&self, session: Option<SessionId>) {
        if let Some(bridge) = &self.clipboard {
            bridge.set_focused(session);
        }
        self.grab.set_focused(session);
    }

    /// Shutdown stage `UninstallHooks`.
    pub fn stop_grab(&self) {
        self.grab.stop();
    }

    /// Shutdown stage `RevokeClipboard`.
    pub fn stop_clipboard(&self) {
        if let Some(bridge) = &self.clipboard {
            bridge.shutdown();
        }
    }
}

impl PlatformShell for WindowsShell {
    fn bind_output(&self, output: Arc<dyn ShellOutput>) {
        let _ = self.output.set(output);
    }

    fn set_ui_thread(&self, ui: Box<dyn UiThread>) -> bool {
        self.ui.set(ui)
    }

    fn release_ui_thread(&self) {
        self.ui.release();
    }

    fn run_ui_job(&self, token: u64) -> bool {
        self.ui.run(token)
    }

    fn prepare_view(&self, session: SessionId) -> Result<Arc<dyn ShellView>> {
        self.factory
            .prewarm()
            .map_err(|e| map_presenter_error(&e))?;
        let handle = self
            .factory
            .create_view()
            .map_err(|e| map_presenter_error(&e))?;
        let view = self
            .factory
            .view(handle)
            .ok_or_else(|| RedeskError::internal("view vanished after creation"))?;
        let output = Arc::clone(&self.output);
        view.set_status_callback(Some(Arc::new(move |status| {
            if let Some(output) = output.get() {
                output.view_status(session, status_to_ffi(status));
            }
        })));
        Ok(Arc::new(WindowsView::new(
            Arc::clone(&self.factory),
            handle,
            view,
        )))
    }

    fn set_main_window(&self, hwnd: u64) -> Result<()> {
        let hwnd = isize::try_from(hwnd)
            .ok()
            .filter(|h| *h != 0)
            .ok_or_else(|| RedeskError::invalid("hwnd", "must be a non-zero window handle"))?;
        self.grab.set_main_window(hwnd);
        Ok(())
    }

    fn set_focused(&self, session: Option<SessionId>) {
        *self.focused.lock().unwrap_or_else(PoisonError::into_inner) = session;
        self.apply_focus(session);
    }

    fn release_focus(&self, session: SessionId) {
        let mut focused = self.focused.lock().unwrap_or_else(PoisonError::into_inner);
        if *focused == Some(session) {
            *focused = None;
            self.apply_focus(None);
        }
    }

    fn set_grab(&self, session: SessionId, on: bool) {
        self.grab.set_grab(session, on);
    }

    fn set_fullscreen(&self, session: SessionId, on: bool) {
        self.grab.set_fullscreen(session, on);
    }

    fn session_gone(&self, session: SessionId) {
        {
            let mut focused = self.focused.lock().unwrap_or_else(PoisonError::into_inner);
            if *focused == Some(session) {
                *focused = None;
            }
        }
        if let Some(bridge) = &self.clipboard {
            bridge.detach_session(session);
        }
        self.grab.session_gone(session);
    }

    fn translate_detached(&self, event: &FfiInputEvent) -> Option<InputEvent> {
        translate_detached(event)
    }
}

impl Drop for WindowsShell {
    fn drop(&mut self) {
        self.stop_adapter_watch();
        self.grab.stop();
    }
}
