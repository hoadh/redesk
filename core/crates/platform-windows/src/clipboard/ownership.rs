//! Shared bridge state: focus routing, last eligible local text, echo-loop guard.
//!
//! Ownership policy: every format we write is rendered immediately (no delayed rendering), so
//! destroying the clipboard window leaves plain data with no owner and nothing can dangle after
//! exit. Remote-origin text is never offered to other sessions (`last_text` is cleared on our
//! own writes).

use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use redesk_core::ids::SessionId;
use redesk_secrets::SecretString;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::DataExchange::GetClipboardOwner;

use super::{ClipboardConfig, SessionClipboardSink};

/// Distinguishes our own clipboard writes from foreign ones (sequence number + owner flag).
#[derive(Debug, Default)]
pub(super) struct EchoGuard {
    own_seq: Option<u32>,
    last_seen: Option<u32>,
}

impl EchoGuard {
    /// Records the sequence number produced by our own write.
    pub(super) fn note_own_write(&mut self, seq: u32) {
        self.own_seq = Some(seq);
    }

    /// `true` when a change notification is a new foreign change worth reading.
    pub(super) fn should_process(&mut self, seq: u32, owner_is_us: bool) -> bool {
        if owner_is_us || self.own_seq == Some(seq) || self.last_seen == Some(seq) {
            self.last_seen = Some(seq);
            return false;
        }
        self.last_seen = Some(seq);
        true
    }
}

#[derive(Default)]
pub(super) struct State {
    pub(super) focused: Option<SessionId>,
    pub(super) sinks: HashMap<SessionId, Arc<dyn SessionClipboardSink>>,
    /// Last local text that passed every eligibility check (never an excluded or oversized one).
    pub(super) last_text: Option<SecretString>,
    pub(super) echo: EchoGuard,
}

impl State {
    /// The one sink that may be told about local text: the focused session, if text exists.
    pub(super) fn announce_target(&self) -> Option<Arc<dyn SessionClipboardSink>> {
        self.last_text.as_ref()?;
        self.sinks.get(&self.focused?).cloned()
    }
}

pub(super) struct Shared {
    state: Mutex<State>,
    pub(super) config: ClipboardConfig,
    /// Number of local change notifications fully processed (diagnostics and tests).
    pub(super) updates: AtomicU64,
}

impl Shared {
    pub(super) fn new(config: ClipboardConfig) -> Self {
        Self {
            state: Mutex::default(),
            config,
            updates: AtomicU64::new(0),
        }
    }

    pub(super) fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `true` when the clipboard is currently owned by `hwnd`.
pub(super) fn owned_by(hwnd: HWND) -> bool {
    // SAFETY: plain query with no pointer arguments; failure means "no owner".
    unsafe { GetClipboardOwner() }.is_ok_and(|owner| owner == hwnd)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Nop;
    impl SessionClipboardSink for Nop {
        fn local_clipboard_changed(&self) {}
    }

    #[test]
    fn echo_guard_skips_own_owner_and_repeats() {
        let mut g = EchoGuard::default();
        assert!(g.should_process(5, false));
        assert!(!g.should_process(5, false), "same sequence twice");
        g.note_own_write(9);
        assert!(!g.should_process(9, false), "own sequence");
        assert!(!g.should_process(10, true), "owned by our window");
        assert!(
            g.should_process(11, false),
            "foreign change after our write"
        );
    }

    #[test]
    fn announce_target_requires_focus_text_and_sink() {
        let (a, b) = (SessionId::next(), SessionId::next());
        let mut s = State::default();
        s.sinks.insert(a, Arc::new(Nop));
        s.sinks.insert(b, Arc::new(Nop));
        assert!(s.announce_target().is_none(), "no focus, no text");
        s.focused = Some(a);
        assert!(s.announce_target().is_none(), "no text");
        s.last_text = Some(SecretString::from("x".to_owned()));
        assert!(s.announce_target().is_some());
        s.focused = Some(SessionId::next());
        assert!(s.announce_target().is_none(), "focused session has no sink");
    }
}
