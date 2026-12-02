//! The OS-facing half of the session host, behind two small portable traits.
//!
//! * [`PlatformShell`]: one per core. Creates the presenter views, owns the keyboard-grab pump,
//!   the clipboard focus and the UI-thread bridge. [`NullShell`] (non-Windows hosts) accepts
//!   everything and draws nothing; `windows_shell::WindowsShell` is the real one.
//! * [`ShellView`]: one per attached session tab. Its frame sink is what the session writes
//!   into; it binds to a `SwapChainPanel` on the UI thread, and it translates the shell's raw
//!   input (view-local DIPs, OS scancodes) into protocol input with the layout it is drawing.
//!
//! Why a trait pair and not the core's `FrameSinkFactory`: binding a panel must happen on the UI
//! thread and translating pointer input needs the view's live layout, neither of which the
//! portable factory trait can express.

mod null_shell;
mod presenter_types;
mod ui_thread;
#[cfg(windows)]
pub mod windows_shell;

use std::sync::Arc;

use redesk_core::error::Result;
use redesk_core::ids::SessionId;
use redesk_core::session::{FrameSink, InputEvent, ViewGeometry};

use crate::session_types::FfiInputEvent;

pub use null_shell::{NullFrameSink, NullShell, NullView};
pub use presenter_types::{FfiPresenterStats, FfiViewStatus};
pub use ui_thread::{UiBridge, UiJob, UiThread};

/// What the shell may do to the core, supplied once after the core is built.
pub trait ShellOutput: Send + Sync {
    /// Input produced natively (the keyboard-grab hook): goes to the session's control queue.
    fn send_input(&self, session: SessionId, event: InputEvent);
    /// The release hotkey ended the grab of `session`: tell the protocol and the UI.
    fn grab_released(&self, session: SessionId);
    /// The presenter of `session` changed its health.
    fn view_status(&self, session: SessionId, status: FfiViewStatus);
}

pub trait ShellView: Send + Sync {
    /// The sink the session writes frames into. Valid until the view is dropped.
    fn sink(&self) -> Arc<dyn FrameSink>;

    /// UI thread only. Binds the swap chain to the panel and starts rendering.
    ///
    /// # Safety
    /// `panel_ptr` must be a live `IInspectable*` of a `SwapChainPanel` for the duration of the
    /// call (the foreign caller keeps the panel alive until [`ShellView::unbind`]). The
    /// implementation validates what a pointer can be validated for (QueryInterface); any other
    /// value is undefined behavior.
    unsafe fn bind_panel(&self, panel_ptr: u64, geometry: ViewGeometry) -> Result<()>;

    /// Any thread. New view size (physical pixels) and display scale.
    fn resize(&self, geometry: ViewGeometry) -> Result<()>;

    /// UI thread only. Stops rendering, clears the panel and releases the view. Idempotent.
    fn unbind(&self) -> Result<()>;

    /// Windowed-path input of the foreign shell -> protocol input. `None` = drop the event (a
    /// key the wire has no code for, a press in the letterbox). Pointer positions arrive in
    /// view-local DIPs and leave in remote pixels.
    fn translate(&self, event: &FfiInputEvent) -> Option<InputEvent>;

    /// Presenter counters; `None` when this view has no presenter.
    fn stats(&self) -> Option<FfiPresenterStats>;
}

pub trait PlatformShell: Send + Sync {
    fn bind_output(&self, output: Arc<dyn ShellOutput>);

    /// Registers the UI thread (once). Returns `false` when one was already registered.
    fn set_ui_thread(&self, ui: Box<dyn UiThread>) -> bool;

    /// Drops the UI thread and its pending jobs (core shutdown, after the platform teardown that
    /// may still post to it). Breaks the reference cycle with the foreign UI-thread object.
    fn release_ui_thread(&self);

    /// UI thread: runs the job behind `token`.
    fn run_ui_job(&self, token: u64) -> bool;

    /// Creates the view of `session`. Blocking (device creation): call off the UI thread.
    fn prepare_view(&self, session: SessionId) -> Result<Arc<dyn ShellView>>;

    /// Registers the app's top-level window for the keyboard grab (`HWND` as integer).
    fn set_main_window(&self, hwnd: u64) -> Result<()>;

    /// The session that owns keyboard focus and the clipboard (`None`: nothing focused).
    fn set_focused(&self, session: Option<SessionId>);

    /// Clears the focus only if `session` still owns it (a late focus-lost of an old tab must not
    /// clobber the focus of the tab that was shown meanwhile).
    fn release_focus(&self, session: SessionId);

    fn set_grab(&self, session: SessionId, on: bool);

    fn set_fullscreen(&self, session: SessionId, on: bool);

    /// The session was closed or its tab went away: forget its focus, grab and clipboard state.
    fn session_gone(&self, session: SessionId);

    /// Input of a session that has no view (tab not shown): same rules as
    /// [`ShellView::translate`], minus everything that needs the layout.
    fn translate_detached(&self, event: &FfiInputEvent) -> Option<InputEvent>;
}
