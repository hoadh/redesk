//! Opening, closing and driving sessions.
//!
//! Blocking classes: `open` is `async` (it reads the profile store, whose lock can be held by an
//! in-flight save), `attach` is `async` (creating the frame sink allocates GPU resources from
//! P05 on) and `shutdown` is `async` (it waits); every other method is a non-blocking enqueue or
//! an in-memory read. `detach` only drops the sink reference, so it stays synchronous.
//!
//! Racing a session that just ended is normal for the enqueue calls (`close`, `resize`,
//! `set_grab`, `action`, `detach`): they are no-ops then instead of throwing.

use std::sync::Arc;

use redesk_core::RedeskError;
use redesk_core::ids::{ProfileId, SessionId};
use redesk_core::session::{InputEvent, PushOutcome, SessionAction, ViewHandle};

use crate::blocking::run_blocking;
use crate::common_types::parse_id;
use crate::composition_root::CoreShared;
use crate::core_api::shutdown_core;
use crate::errors::CoreError;
use crate::session_types::{
    FfiInputEvent, FfiInputResult, FfiSessionAction, FfiSessionInfo, MAX_INPUT_TEXT_CHARS,
    view_geometry,
};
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
        match event.to_domain() {
            Some(event) => self.push_input(session, event),
            None => FfiInputResult::Rejected,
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
        ignore_gone(
            self.shared
                .manager
                .resize(SessionId::from_raw(session), geometry),
        )
    }

    /// Non-blocking. Keyboard grab on/off (system shortcuts go to the remote side). The core only
    /// forwards it to the protocol; the shell owns the actual keyboard hook (P05/P10).
    pub fn set_grab(&self, session: u64, grab: bool) -> Result<(), CoreError> {
        ignore_gone(
            self.shared
                .manager
                .action(SessionId::from_raw(session), SessionAction::SetGrab(grab)),
        )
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

    /// Binds a native view (`SwapChainPanel` pointer, see ADR 0003) to the session and asks for a
    /// full refresh. `async` because the P05 presenter creates its device and swap chain here:
    /// the work runs on the blocking pool, never on the UI thread. Until P05 the sink behind it
    /// only counts frames. `view_handle` 0 is rejected; the caller keeps the view alive until
    /// `detach`. `NotFound` when the session ended (its slot is gone): the tab is stale.
    pub async fn attach(
        &self,
        session: u64,
        view_handle: u64,
        width: u32,
        height: u32,
        scale_percent: u16,
    ) -> Result<(), CoreError> {
        if view_handle == 0 {
            return Err(CoreError::invalid("view_handle", "must not be 0"));
        }
        let geometry = view_geometry(width, height, scale_percent)?;
        let shared = Arc::clone(&self.shared);
        let slot = self.slot(session)?;
        run_blocking(move || {
            let id = SessionId::from_raw(session);
            let sink = shared.frame_sinks.create(ViewHandle(view_handle))?;
            slot.attach(sink);
            shared.manager.resize(id, geometry)?;
            shared.manager.action(id, SessionAction::RequestRefresh)?;
            Ok(())
        })
        .await
    }

    /// Non-blocking. Unbinds the view; frames are discarded until the next `attach`. Also frees
    /// the slot of a session that already ended. A no-op for an unknown session.
    pub fn detach(&self, session: u64) -> Result<(), CoreError> {
        self.shared.views.detach(SessionId::from_raw(session));
        Ok(())
    }

    /// Counters of what reached the attached view; `None` for an unknown session.
    pub fn view_stats(&self, session: u64) -> Option<FfiViewStats> {
        self.slot(session).ok().map(|s| s.stats())
    }
}
