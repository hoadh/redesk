//! Native clipboard text bridge (Phase 05, RT#10).
//!
//! * Local -> remote: a change is announced ONLY to the focused session; background sessions
//!   never learn about it and cannot read it. On focus change the last eligible local text is
//!   offered to the newly focused session. Content with an exclusion marker, over the size cap,
//!   or written by us (echo guard) is never forwarded.
//! * Remote -> local: accepted only from the focused session, written as CF_UNICODETEXT.
//! * Everything runs on one STA thread with a message-only window; shutdown removes the format
//!   listener and destroys the window. All formats are rendered immediately, so no redesk-owned
//!   delayed format can dangle after exit.
//!
//! The portable `redesk_core::session::Clipboard` trait has no session or announcement
//! concept; [`ClipboardBridge::session_clipboard`] adapts it per session (see the crate report
//! for the additive trait change that lets connectors subscribe to announcements).

mod exclusion_formats;
mod ownership;
mod sta_thread;
mod text_clipboard;

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use redesk_core::ids::SessionId;
use redesk_core::session::Clipboard;
use redesk_secrets::SecretString;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use ownership::Shared;
/// Test hook: window message that makes the clipboard window procedure panic.
#[cfg(feature = "test-hooks")]
pub use sta_thread::WM_TEST_PANIC;
use sta_thread::{Cmd, WM_APP_CMD};
pub use text_clipboard::{PlatformClipboard, SessionClipboard};

const REPLY_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, thiserror::Error)]
pub enum ClipboardError {
    #[error("session is not the focused session")]
    NotFocused,
    #[error("text is {chars} UTF-16 units, over the cap of {max}")]
    TooLarge { chars: usize, max: usize },
    #[error("clipboard is held by another application")]
    Busy,
    #[error("clipboard bridge is not running")]
    Stopped,
    #[error("clipboard call failed (HRESULT {0:#010x})")]
    Os(i32),
}

impl From<windows::core::Error> for ClipboardError {
    fn from(e: windows::core::Error) -> Self {
        Self::Os(e.code().0)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ClipboardConfig {
    /// Largest text (UTF-16 units) forwarded in either direction; larger text is dropped.
    pub max_text_chars: usize,
}

impl Default for ClipboardConfig {
    fn default() -> Self {
        // 4 MiB of UTF-16 data.
        Self {
            max_text_chars: 2 * 1024 * 1024,
        }
    }
}

/// Receives "local clipboard has new eligible text" for the focused session only.
///
/// Called on the clipboard thread (and on the caller of `set_focused`): return quickly and do
/// not call `set_text_from_session` from inside it. Fetch the data with `text_for_session`.
pub trait SessionClipboardSink: Send + Sync {
    fn local_clipboard_changed(&self);
}

pub(crate) struct Inner {
    shared: Arc<Shared>,
    tx: Sender<Cmd>,
    hwnd: AtomicIsize,
}

impl Inner {
    pub(crate) fn attach_session(&self, session: SessionId, sink: Arc<dyn SessionClipboardSink>) {
        self.shared.state().sinks.insert(session, sink);
    }

    /// Removes the sink of `session` only if it is still `mine` (a reconnect may have replaced
    /// it already). Never touches focus or clipboard content.
    pub(crate) fn detach_sink_if_current(
        &self,
        session: SessionId,
        mine: &Arc<dyn SessionClipboardSink>,
    ) {
        let mut state = self.shared.state();
        let current = state
            .sinks
            .get(&session)
            .is_some_and(|s| std::ptr::addr_eq(Arc::as_ptr(s), Arc::as_ptr(mine)));
        if current {
            state.sinks.remove(&session);
        }
    }

    pub(crate) fn text_for_session(&self, session: SessionId) -> Option<SecretString> {
        let state = self.shared.state();
        if state.focused != Some(session) {
            return None;
        }
        state
            .last_text
            .as_ref()
            .map(|t| SecretString::from(t.expose().clone()))
    }

    pub(crate) fn set_text_from_session(
        &self,
        session: SessionId,
        text: &SecretString,
    ) -> Result<(), ClipboardError> {
        let max = self.shared.config.max_text_chars;
        let chars = text.expose().encode_utf16().count();
        if chars > max {
            return Err(ClipboardError::TooLarge { chars, max });
        }
        if self.shared.state().focused != Some(session) {
            return Err(ClipboardError::NotFocused);
        }
        let (reply, answer) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let text = SecretString::from(text.expose().clone());
        self.tx
            .send(Cmd::SetText {
                session,
                text,
                reply,
                cancelled: cancelled.clone(),
            })
            .map_err(|_| ClipboardError::Stopped)?;
        self.wake()?;
        answer.recv_timeout(REPLY_TIMEOUT).map_err(|_| {
            // Timed out: tell the STA thread not to write the text after we reported failure.
            cancelled.store(true, Ordering::SeqCst);
            ClipboardError::Stopped
        })?
    }

    fn wake(&self) -> Result<(), ClipboardError> {
        let hwnd = HWND(self.hwnd.load(Ordering::Acquire) as *mut _);
        // SAFETY: posting to a message-only window; a stale handle just makes the call fail.
        unsafe { PostMessageW(Some(hwnd), WM_APP_CMD, WPARAM(0), LPARAM(0)) }
            .map_err(|_| ClipboardError::Stopped)
    }
}

pub struct ClipboardBridge {
    inner: Arc<Inner>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl ClipboardBridge {
    /// Starts the STA thread and begins listening for clipboard changes.
    pub fn start(config: ClipboardConfig) -> Result<Self, ClipboardError> {
        let shared = Arc::new(Shared::new(config));
        let (tx, rx) = mpsc::channel();
        let handle = sta_thread::spawn(shared.clone(), rx)?;
        let inner = Arc::new(Inner {
            shared,
            tx,
            hwnd: AtomicIsize::new(handle.hwnd),
        });
        Ok(Self {
            inner,
            join: Mutex::new(Some(handle.join)),
        })
    }

    /// Registers a session's announcement sink. Registering does not give it focus.
    pub fn attach_session(&self, session: SessionId, sink: Arc<dyn SessionClipboardSink>) {
        self.inner.attach_session(session, sink);
    }

    /// Forgets a closed session (and drops focus if it had it). Never touches clipboard content.
    pub fn detach_session(&self, session: SessionId) {
        let mut state = self.inner.shared.state();
        state.sinks.remove(&session);
        if state.focused == Some(session) {
            state.focused = None;
        }
    }

    /// Sets the one session that may exchange clipboard data. The newly focused session is
    /// offered the last eligible local text (copy in tab A, paste in tab B).
    pub fn set_focused(&self, session: Option<SessionId>) {
        let target = {
            let mut state = self.inner.shared.state();
            if state.focused == session {
                return;
            }
            state.focused = session;
            state.announce_target()
        };
        if let Some(sink) = target {
            sink.local_clipboard_changed();
        }
    }

    /// Local text for `session`: `Some` only while it is focused and text is eligible.
    pub fn text_for_session(&self, session: SessionId) -> Option<SecretString> {
        self.inner.text_for_session(session)
    }

    /// Writes remote text to the local clipboard; rejected unless `session` is focused.
    pub fn set_text_from_session(
        &self,
        session: SessionId,
        text: &SecretString,
    ) -> Result<(), ClipboardError> {
        self.inner.set_text_from_session(session, text)
    }

    /// Adapter implementing the portable core `Clipboard` trait for one session.
    pub fn session_clipboard(&self, session: SessionId) -> Arc<dyn Clipboard> {
        Arc::new(SessionClipboard::new(self.inner.clone(), session))
    }

    /// The clipboard for `PlatformServices`: hands every session its own [`SessionClipboard`]
    /// (`Clipboard::for_session`), created and registered when the session connects.
    pub fn platform_clipboard(&self) -> Arc<dyn Clipboard> {
        Arc::new(PlatformClipboard {
            inner: self.inner.clone(),
        })
    }

    /// Test hook: the clipboard window, for posting synthetic messages.
    #[cfg(feature = "test-hooks")]
    pub fn window_handle(&self) -> isize {
        self.inner.hwnd.load(Ordering::Acquire)
    }

    /// Number of local change notifications fully processed so far (diagnostics, tests).
    pub fn updates_processed(&self) -> u64 {
        self.inner.shared.updates.load(Ordering::Acquire)
    }

    /// Stops listening, destroys the window and joins the thread. Idempotent.
    pub fn shutdown(&self) {
        let join = self
            .join
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some(join) = join else { return };
        if self.inner.tx.send(Cmd::Shutdown).is_ok() {
            let _ = self.inner.wake();
        }
        let _ = join.join();
    }
}

impl std::fmt::Debug for ClipboardBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipboardBridge").finish_non_exhaustive()
    }
}

impl Drop for ClipboardBridge {
    fn drop(&mut self) {
        self.shutdown();
    }
}
