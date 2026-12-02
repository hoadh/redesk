//! Opening, closing and driving sessions.
//!
//! Blocking classes: `open` is `async` (it reads the profile store, whose lock can be held by an
//! in-flight save), `prepare_view` is `async` (creating the presenter may create the GPU device)
//! and `shutdown` is `async` (it waits); every other method is a non-blocking enqueue or an
//! in-memory read. `bind_panel`, `detach` and `run_ui_job` are the UI-thread calls: they touch
//! XAML objects, so the shell must call them on the UI thread (they return in milliseconds).
//!
//! Racing a session that just ended is normal for the enqueue calls (`close`, `resize`,
//! `set_grab`, `action`, `detach`): they are no-ops then instead of throwing.

use std::sync::Arc;

use redesk_core::RedeskError;
use redesk_core::ids::{ProfileId, SessionId};
use redesk_core::session::{InputEvent, PushOutcome, SessionAction};

use crate::blocking::run_blocking;
use crate::common_types::parse_id;
use crate::composition_root::CoreShared;
use crate::core_api::shutdown_core;
use crate::errors::CoreError;
use crate::session_types::{
    FfiInputEvent, FfiInputResult, FfiSessionAction, FfiSessionInfo, MAX_INPUT_TEXT_CHARS,
    view_geometry,
};
use crate::shell::{FfiPresenterStats, UiThread};
use crate::view_sink::{FfiViewStats, ViewSlot};

/// Sessions: open/close, input, resize, grab, view attach/detach.
#[derive(Debug, uniffi::Object)]
pub struct SessionApi {
    shared: Arc<CoreShared>,
}

impl SessionApi {
    pub(crate) fn new(shared: Arc<CoreShared>) -> Arc<Self> {
        Arc::new(Self { shared })
    }

    fn slot(&self, session: u64) -> Result<Arc<ViewSlot>, CoreError> {
        self.shared
            .views
            .get(SessionId::from_raw(session))
            .ok_or_else(|| CoreError::from(RedeskError::not_found(format!("session {session}"))))
    }

    fn push_input(&self, session: u64, event: InputEvent) -> FfiInputResult {
        match self
            .shared
            .manager
            .send_input(SessionId::from_raw(session), event)
        {
            Ok(PushOutcome::Queued) => FfiInputResult::Queued,
            Ok(PushOutcome::Coalesced) => FfiInputResult::Coalesced,
            Ok(PushOutcome::Dropped) => FfiInputResult::Dropped,
            Err(_) => FfiInputResult::SessionGone,
        }
    }
}

/// An enqueue call that lost the race with the end of its session is not an error.
fn ignore_gone(result: redesk_core::error::Result<()>) -> Result<(), CoreError> {
    match result {
        Err(RedeskError::NotFound { .. }) => Ok(()),
        other => Ok(other?),
    }
}

#[uniffi::export]
impl SessionApi {
    /// Starts connecting `profile_id` and returns the session id; progress arrives as events.
    /// The session writes frames into a view slot that discards them until `attach`.
    /// Abandoning the returned task does not cancel the open: find the session with `list`.
    pub async fn open(&self, profile_id: String) -> Result<u64, CoreError> {
        let profile: ProfileId = parse_id("profile_id", &profile_id)?;
        let shared = Arc::clone(&self.shared);
        run_blocking(move || {
            let slot = Arc::new(ViewSlot::default());
            if let Some(profile) = shared.profiles.get(profile) {
                slot.set_endpoint(profile.host, profile.port);
            }
            // The slot is registered before the session task starts, in one step with the id:
            // its terminal event can only find it, and concurrent opens cannot disturb it.
            let views = Arc::clone(&shared.views);
            let hook_slot = Arc::clone(&slot);
            let id = shared
                .manager
                .open_with_hook(profile, slot, move |id| views.insert(id, hook_slot))?;
            Ok(id.get())
        })
        .await
    }

    /// Non-blocking. Requests the session to end gracefully (`Cancelled` event follows) and
    /// frees its view slot unless a view is attached (then `detach` frees it). A no-op when the
    /// session already ended.
    pub fn close(&self, session: u64) -> Result<(), CoreError> {
        let id = SessionId::from_raw(session);
        let result = ignore_gone(self.shared.manager.close(id));
        self.shared.views.release(id);
        self.shared.shell.session_gone(id);
        result
    }

    /// Non-blocking. Requests every session to end.
    pub fn close_all(&self) {
        let ids: Vec<SessionId> = self.shared.manager.list().iter().map(|s| s.id).collect();
        self.shared.manager.close_all();
        for id in ids {
            self.shared.views.release(id);
        }
    }

    /// App-exit barrier, same as `RedeskCore.shutdown`: closes every session gracefully, waits
    /// until they ended and their events were handed to the listener, at most `timeout_ms`
    /// (capped at 60 s). `false` when something was still running at the deadline. No session
    /// can be opened afterwards.
    pub async fn shutdown(&self, timeout_ms: u64) -> bool {
        shutdown_core(Arc::clone(&self.shared), timeout_ms).await
    }

    /// Non-blocking enqueue. Pointer moves are coalesced, so calling this on every mouse move is
    /// fine. Returns what happened instead of throwing: input racing a closing session is normal.
    /// Typed text is not an input event (see `send_text`).
    pub fn send_input(&self, session: u64, event: FfiInputEvent) -> FfiInputResult {
        if matches!(event, FfiInputEvent::Pointer { x, y, .. } if !(x.is_finite() && y.is_finite()))
        {
            return FfiInputResult::Rejected;
        }
        // The attached view maps with its live layout; without one only layout-free events pass.
        let translated = match self.slot(session).ok().and_then(|slot| slot.view()) {
            Some(view) => view.translate(&event),
            None => self.shared.shell.translate_detached(&event),
        };
        match translated {
            Some(event) => self.push_input(session, event),
            None => FfiInputResult::Ignored,
        }
    }

    /// Non-blocking enqueue of typed text (Unicode input for protocols that do not use
    /// scancodes). A method parameter on purpose: the text may be a password typed into the
    /// remote session, and FFI records must never carry secrets (generated `ToString` would
    /// print them). At most 4096 characters, else `Rejected`; same results as `send_input`.
    pub fn send_text(&self, session: u64, text: String) -> FfiInputResult {
        if text.chars().count() > MAX_INPUT_TEXT_CHARS {
            return FfiInputResult::Rejected;
        }
        self.push_input(session, InputEvent::Text(text))
    }

    /// Non-blocking. The view size in physical pixels and the display scale in percent
    /// (100, 125, ...). Consecutive resizes coalesce.
    pub fn resize(
        &self,
        session: u64,
        width: u32,
        height: u32,
        scale_percent: u16,
    ) -> Result<(), CoreError> {
        let geometry = view_geometry(width, height, scale_percent)?;
        let id = SessionId::from_raw(session);
        if let Some(view) = self.slot(session).ok().and_then(|slot| slot.view())
            && let Err(e) = view.resize(geometry)
        {
            tracing::warn!(session, error = %e, "presenter resize failed");
        }
        ignore_gone(self.shared.manager.resize(id, geometry))
    }

    /// Non-blocking. Keyboard grab on/off (system shortcuts go to the remote side): forwards the
    /// flag to the protocol and tells the platform layer, which installs the low-level hook for
    /// the registered main window while this session has focus (`set_focused`). The release
    /// hotkey ends the grab and raises `GrabReleased`.
    pub fn set_grab(&self, session: u64, grab: bool) -> Result<(), CoreError> {
        let id = SessionId::from_raw(session);
        self.shared.shell.set_grab(id, grab);
        ignore_gone(self.shared.manager.action(id, SessionAction::SetGrab(grab)))
    }

    /// Non-blocking. The view of `session` is shown full screen (or left it): with the default
    /// policy that grabs the keyboard like `set_grab(true)` does.
    pub fn set_fullscreen(&self, session: u64, fullscreen: bool) {
        self.shared
            .shell
            .set_fullscreen(SessionId::from_raw(session), fullscreen);
    }

    /// Non-blocking. Keyboard focus moved to `session` (`None`: the app lost focus or a
    /// non-session tab is shown). The focused session alone receives the keyboard grab and the
    /// local clipboard (announcements and data); background sessions never see either. Call it
    /// on every focus and tab change.
    pub fn set_focused(&self, session: Option<u64>) {
        let id = session.filter(|s| *s != 0).map(SessionId::from_raw);
        self.shared.shell.set_focused(id);
    }

    /// Non-blocking. Gives up focus for `session` only if it still owns it: call it from a view
    /// losing focus, so a late notification of an old tab never clears the new tab's focus.
    pub fn release_focus(&self, session: u64) {
        self.shared
            .shell
            .release_focus(SessionId::from_raw(session));
    }

    /// Non-blocking. Registers the app's top-level window (`HWND` as integer, non-zero) once,
    /// before any grab: the low-level keyboard hook only swallows keys while it is foreground.
    pub fn set_main_window(&self, hwnd: u64) -> Result<(), CoreError> {
        Ok(self.shared.shell.set_main_window(hwnd)?)
    }

    /// Registers the shell's UI thread (once, right after the core started): the presenter posts
    /// its UI-thread work (re-binding a panel after device loss, panel clear of a dropped view)
    /// through it. `false` when one was registered already.
    pub fn set_ui_thread(&self, ui: Box<dyn UiThread>) -> bool {
        self.shared.shell.set_ui_thread(ui)
    }

    /// UI thread. Runs the job the core posted with `UiThread::post(token)`. `false` for an
    /// unknown or already-run token (harmless).
    pub fn run_ui_job(&self, token: u64) -> bool {
        self.shared.shell.run_ui_job(token)
    }

    /// Non-blocking.
    pub fn action(&self, session: u64, action: FfiSessionAction) -> Result<(), CoreError> {
        ignore_gone(
            self.shared
                .manager
                .action(SessionId::from_raw(session), action.into()),
        )
    }

    /// In-memory snapshot of the open sessions, oldest first.
    pub fn list(&self) -> Vec<FfiSessionInfo> {
        self.shared
            .manager
            .list()
            .iter()
            .map(FfiSessionInfo::from)
            .collect()
    }

    /// Step 1 of showing a session (any thread, off the UI thread): creates the session's view
    /// (the D3D11 presenter on Windows, which may create the GPU device) and routes the session's
    /// frames into it. Frames received before the panel is bound are kept (the canvas lives in
    /// the view). Idempotent. `NotFound` when the session ended (its slot is gone): the tab is
    /// stale.
    pub async fn prepare_view(&self, session: u64) -> Result<(), CoreError> {
        let slot = self.slot(session)?;
        let shared = Arc::clone(&self.shared);
        run_blocking(move || {
            // Atomic check-and-store: concurrent prepares share one view.
            slot.ensure_view(|| shared.shell.prepare_view(SessionId::from_raw(session)))?;
            Ok(())
        })
        .await
    }

    /// Step 2 (**UI thread only**): binds the prepared view to the `SwapChainPanel` behind
    /// `panel_ptr` (its raw `IInspectable*`, see ADR 0003), applies the geometry (physical pixels
    /// and display scale in percent) and asks the session for a full refresh. The caller keeps
    /// the panel alive until `detach`. `panel_ptr` 0 or a COM object that is not a
    /// `SwapChainPanel` is rejected (`InvalidInput`); any other value is undefined behavior
    /// (a pointer cannot be validated). `InvalidInput` also when `prepare_view` did not run;
    /// `NotFound` when the session ended. Binding again replaces the previous binding.
    pub fn bind_panel(
        &self,
        session: u64,
        panel_ptr: u64,
        width: u32,
        height: u32,
        scale_percent: u16,
    ) -> Result<(), CoreError> {
        if panel_ptr == 0 {
            return Err(CoreError::invalid("panel_ptr", "must not be 0"));
        }
        let geometry = view_geometry(width, height, scale_percent)?;
        let view = self
            .slot(session)?
            .view()
            .ok_or_else(|| CoreError::invalid("session", "prepare_view has not completed"))?;
        // SAFETY: `panel_ptr` is the foreign shell's live SwapChainPanel pointer for the duration
        // of this call (documented contract above); the presenter validates it with
        // QueryInterface(ISwapChainPanelNative) and takes its own reference.
        unsafe { view.bind_panel(panel_ptr, geometry) }?;
        let id = SessionId::from_raw(session);
        ignore_gone(self.shared.manager.resize(id, geometry))?;
        ignore_gone(
            self.shared
                .manager
                .action(id, SessionAction::RequestRefresh),
        )
    }

    /// **UI thread only.** Stops rendering, clears the panel and releases the view; frames are
    /// discarded until the next `prepare_view` + `bind_panel`. Also frees the slot of a session
    /// that already ended. A no-op for an unknown session. Blocks for up to 500 ms in the worst
    /// case (waiting for an in-flight present), normally a few milliseconds.
    pub fn detach(&self, session: u64) -> Result<(), CoreError> {
        let id = SessionId::from_raw(session);
        let unbound = match self.slot(session).ok().and_then(|slot| slot.view()) {
            Some(view) => view.unbind(),
            None => Ok(()),
        };
        // The slot is released even when unbinding failed (wrong thread): the session must not
        // keep a dead view. A failed unbind is reported after.
        self.shared.views.detach(id);
        Ok(unbound?)
    }

    /// Counters of what reached the attached view; `None` for an unknown session.
    pub fn view_stats(&self, session: u64) -> Option<FfiViewStats> {
        self.slot(session).ok().map(|s| s.stats())
    }

    /// Presenter health and frame statistics of the session's view; `None` for an unknown
    /// session or one without a prepared view.
    pub fn presenter_stats(&self, session: u64) -> Option<FfiPresenterStats> {
        self.slot(session).ok()?.view()?.stats()
    }
}
