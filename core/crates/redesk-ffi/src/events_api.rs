//! Events from the core to the foreign listener.
//!
//! Path: session I/O -> `SessionPublisher` (latest-state slot + critical lane, never blocks) ->
//! the bus delivery thread -> [`FfiBusSink`] -> [`EventSink`] queue -> one delivery thread ->
//! `EventListener::on_event`. Nothing on the producer side waits for the listener; a stalled or
//! throwing listener only delays or drops *its own* callbacks.

use redesk_core::events::{BusMetrics, Critical, EventBus, Sink, StateSnapshot, TrustBlockKind};
use redesk_core::ids::SessionId;
use redesk_core::profile::ProfileChange;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::common_types::{FfiServerText, FfiTrustEndpoint};
use crate::errors::ListenerError;
use crate::event_sink::{Delivery, EventSink};
use crate::prompt_types::{FfiPrompt, PromptStash, prompt_to_ffi};
use crate::session_types::{FfiDisconnectReason, FfiSessionState, millis};
use crate::shell::{FfiViewStatus, PlatformShell};
use crate::view_sink::ViewRegistry;

/// Foreign listener. Called on one Rust delivery thread (never the UI thread, never twice at
/// once), in order. Marshal to the UI thread with an `EventPump`. Exceptions are contained and
/// counted; they never reach the core.
#[uniffi::export(callback_interface)]
pub trait EventListener: Send + Sync {
    fn on_event(&self, event: FfiEvent) -> Result<(), ListenerError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiTrustBlockKind {
    /// The pinned certificate / host key differs.
    Changed,
    /// Weaker security than previously negotiated.
    Downgrade,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiProfileChangeKind {
    Saved,
    Deleted,
    /// Bulk change (reload from disk): re-query everything. `profile_id` is `None`.
    Reloaded,
}

/// Remote desktop size in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct FfiSize {
    pub width: u32,
    pub height: u32,
}

/// One event. Session events carry the session id (`u64`).
///
/// * `StateChanged` is level-triggered and latest-wins: intermediate states may be skipped.
/// * Every other session event is edge-triggered: delivered exactly once, in order, never
///   dropped. A terminal `Disconnected` / `Cancelled` arrives before the final `StateChanged`.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum FfiEvent {
    StateChanged {
        session: u64,
        state: FfiSessionState,
        /// Remote title / desktop name: server text, render with its label.
        title: Option<FfiServerText>,
        size: Option<FfiSize>,
    },
    PromptRaised {
        session: u64,
        prompt_id: u64,
        prompt: FfiPrompt,
    },
    /// The prompt ended without an answer (session closed): dismiss its dialog.
    PromptClosed { session: u64, prompt_id: u64 },
    /// A changed key or downgrade stops the connection until the user resolves it (the details
    /// arrive as a `PromptRaised` of the same session).
    TrustBlocked {
        session: u64,
        endpoint: FfiTrustEndpoint,
        kind: FfiTrustBlockKind,
    },
    Reconnecting {
        session: u64,
        attempt: u32,
        max_attempts: u32,
        delay_ms: u64,
    },
    Disconnected {
        session: u64,
        reason: FfiDisconnectReason,
    },
    /// Terminal: the session was closed by the user.
    Cancelled { session: u64 },
    ProfilesChanged {
        kind: FfiProfileChangeKind,
        profile_id: Option<String>,
    },
    /// The release hotkey ended the keyboard grab of this session (the protocol was told
    /// already): update the grab toggle.
    GrabReleased { session: u64 },
    /// The session presenter changed health (`Failed`: show "rendering error, reattach").
    ViewStatusChanged { session: u64, status: FfiViewStatus },
}

/// Counters for diagnostics and tests. All monotonic except the `*_pending` gauge.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiEventStats {
    /// Events queued for the listener.
    pub enqueued: u64,
    /// Events the listener handled without error.
    pub delivered: u64,
    pub listener_errors: u64,
    pub delivery_panics: u64,
    /// State snapshots overwritten before delivery (by design, not a loss).
    pub dropped_state: u64,
    /// Critical events queued in the bus and not yet handed to the delivery queue.
    pub critical_pending: u64,
}

/// Queue between producers and the foreign listener.
pub type FfiEventQueue = EventSink<FfiEvent>;

/// Starts the delivery thread that calls `listener` for every queued event.
pub fn spawn_event_queue(listener: Box<dyn EventListener>) -> std::io::Result<Arc<FfiEventQueue>> {
    EventSink::spawn("redesk-ffi-events", move |event| {
        match listener.on_event(event) {
            Ok(()) => Delivery::Ok,
            Err(_) => Delivery::ListenerError,
        }
    })
    .map(Arc::new)
}

pub fn event_stats(queue: &FfiEventQueue, bus: BusMetrics) -> FfiEventStats {
    let c = queue.counters();
    FfiEventStats {
        enqueued: c.enqueued.load(Ordering::Relaxed),
        delivered: c.delivered.load(Ordering::Relaxed),
        listener_errors: c.listener_errors.load(Ordering::Relaxed),
        delivery_panics: c.delivery_panics.load(Ordering::Relaxed),
        dropped_state: bus.dropped_state,
        critical_pending: bus.critical_pending,
    }
}

pub fn profile_change_event(change: &ProfileChange) -> FfiEvent {
    let (kind, id) = match change {
        ProfileChange::Saved(id) => (FfiProfileChangeKind::Saved, Some(id.to_string())),
        ProfileChange::Deleted(id) => (FfiProfileChangeKind::Deleted, Some(id.to_string())),
        ProfileChange::Reloaded => (FfiProfileChangeKind::Reloaded, None),
        // `ProfileChange` may grow: treat unknown changes as "re-query everything".
        #[allow(unreachable_patterns)]
        _ => (FfiProfileChangeKind::Reloaded, None),
    };
    FfiEvent::ProfilesChanged {
        kind,
        profile_id: id,
    }
}

fn state_event(session: SessionId, snap: &StateSnapshot) -> FfiEvent {
    FfiEvent::StateChanged {
        session: session.get(),
        state: (&snap.state).into(),
        title: snap.title.as_ref().map(Into::into),
        size: snap.size.map(|(width, height)| FfiSize { width, height }),
    }
}

fn critical_event(
    session: SessionId,
    event: &Critical,
    stash: &PromptStash,
    views: &ViewRegistry,
) -> Option<FfiEvent> {
    let session_raw = session.get();
    Some(match event {
        Critical::PromptRaised(req) => {
            let endpoint = views.get(session).and_then(|slot| slot.endpoint());
            let Some(prompt) = prompt_to_ffi(&req.prompt, endpoint) else {
                tracing::error!(session = %session, "prompt without UI form was raised");
                return None;
            };
            // Stash before the event is queued: the answer can only come after delivery.
            stash.insert(req.id, req.prompt.clone());
            FfiEvent::PromptRaised {
                session: session_raw,
                prompt_id: req.id.get(),
                prompt,
            }
        }
        Critical::PromptClosed(id) => {
            stash.remove(*id);
            FfiEvent::PromptClosed {
                session: session_raw,
                prompt_id: id.get(),
            }
        }
        Critical::TrustBlocked { endpoint, kind } => FfiEvent::TrustBlocked {
            session: session_raw,
            endpoint: endpoint.into(),
            kind: match kind {
                TrustBlockKind::Changed => FfiTrustBlockKind::Changed,
                TrustBlockKind::Downgrade => FfiTrustBlockKind::Downgrade,
            },
        },
        Critical::Reconnecting {
            attempt,
            max_attempts,
            delay,
        } => FfiEvent::Reconnecting {
            session: session_raw,
            attempt: *attempt,
            max_attempts: *max_attempts,
            delay_ms: millis(*delay),
        },
        Critical::Disconnected(reason) => FfiEvent::Disconnected {
            session: session_raw,
            reason: reason.into(),
        },
        Critical::Cancelled => FfiEvent::Cancelled {
            session: session_raw,
        },
    })
}

/// Bus sink: converts domain events and queues them for the foreign listener. Never blocks.
pub struct FfiBusSink {
    queue: Arc<FfiEventQueue>,
    stash: Arc<PromptStash>,
    views: Arc<ViewRegistry>,
    /// Told when a session ends or reconnects: grab, focus and clipboard state must not outlive
    /// a live connection.
    shell: Arc<dyn PlatformShell>,
}

impl std::fmt::Debug for FfiBusSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FfiBusSink").finish_non_exhaustive()
    }
}

impl FfiBusSink {
    pub fn new(
        queue: Arc<FfiEventQueue>,
        stash: Arc<PromptStash>,
        views: Arc<ViewRegistry>,
        shell: Arc<dyn PlatformShell>,
    ) -> Self {
        Self {
            queue,
            stash,
            views,
            shell,
        }
    }
}

impl Sink<StateSnapshot, Critical> for FfiBusSink {
    fn deliver_state(&self, session: SessionId, state: StateSnapshot) {
        self.queue.emit(state_event(session, &state));
    }

    fn deliver_critical(&self, session: SessionId, event: Critical) {
        if let Some(ev) = critical_event(session, &event, &self.stash, &self.views) {
            self.queue.emit(ev);
        }
        match event {
            // The session is over: free its view slot (kept until `detach` while a view is
            // shown) and forget its grab, focus and clipboard state, so the keyboard hook stops
            // swallowing keys for a dead session.
            Critical::Disconnected(_) | Critical::Cancelled => {
                self.views.release(session);
                self.shell.session_gone(session);
            }
            // The connection is down and about to be replaced: keys must not reach it, so the
            // grab ends here and the UI toggle follows (`GrabReleased`).
            Critical::Reconnecting { .. } => {
                self.shell.set_grab(session, false);
                self.queue.emit(FfiEvent::GrabReleased {
                    session: session.get(),
                });
            }
            _ => {}
        }
    }
}

/// Convenience alias of the bus type the core uses.
pub type CoreBus = EventBus<StateSnapshot, Critical>;

#[cfg(test)]
mod tests {
    use super::*;
    use redesk_core::ids::PromptId;
    use redesk_core::prompt::{Prompt, PromptRequest, ServerText};
    use redesk_core::session::{DisconnectCode, DisconnectReason, SessionState};
    use std::time::Duration;

    /// A shell that records what the sink told it.
    #[derive(Default)]
    struct RecordingShell {
        calls: std::sync::Mutex<Vec<String>>,
    }

    impl PlatformShell for RecordingShell {
        fn bind_output(&self, _: Arc<dyn crate::shell::ShellOutput>) {}
        fn set_ui_thread(&self, _: Box<dyn crate::shell::UiThread>) -> bool {
            false
        }
        fn release_ui_thread(&self) {}
        fn run_ui_job(&self, _: u64) -> bool {
            false
        }
        fn prepare_view(
            &self,
            _: SessionId,
        ) -> redesk_core::error::Result<Arc<dyn crate::shell::ShellView>> {
            Ok(Arc::new(crate::shell::NullView))
        }
        fn set_main_window(&self, _: u64) -> redesk_core::error::Result<()> {
            Ok(())
        }
        fn set_focused(&self, _: Option<SessionId>) {}
        fn release_focus(&self, _: SessionId) {}
        fn set_grab(&self, session: SessionId, on: bool) {
            self.calls
                .lock()
                .unwrap()
                .push(format!("grab {} {on}", session.get()));
        }
        fn set_fullscreen(&self, _: SessionId, _: bool) {}
        fn session_gone(&self, session: SessionId) {
            self.calls
                .lock()
                .unwrap()
                .push(format!("gone {}", session.get()));
        }
        fn translate_detached(
            &self,
            _: &crate::session_types::FfiInputEvent,
        ) -> Option<redesk_core::session::InputEvent> {
            None
        }
    }

    fn sink() -> (FfiBusSink, std::sync::mpsc::Receiver<FfiEvent>) {
        let (sink, rx, _) = sink_with_shell();
        (sink, rx)
    }

    fn sink_with_shell() -> (
        FfiBusSink,
        std::sync::mpsc::Receiver<FfiEvent>,
        Arc<RecordingShell>,
    ) {
        let (tx, rx) = std::sync::mpsc::channel();
        struct Fwd(std::sync::Mutex<std::sync::mpsc::Sender<FfiEvent>>);
        impl EventListener for Fwd {
            fn on_event(&self, event: FfiEvent) -> Result<(), ListenerError> {
                let _ = self.0.lock().unwrap().send(event);
                Ok(())
            }
        }
        let queue = spawn_event_queue(Box::new(Fwd(std::sync::Mutex::new(tx)))).unwrap();
        let shell = Arc::new(RecordingShell::default());
        let sink = FfiBusSink::new(
            queue,
            Arc::new(PromptStash::default()),
            Arc::new(ViewRegistry::default()),
            shell.clone(),
        );
        (sink, rx, shell)
    }

    #[test]
    fn terminal_events_end_the_sessions_grab_and_focus() {
        for terminal in [
            Critical::Disconnected(DisconnectReason::new(DisconnectCode::ServerClosed)),
            Critical::Cancelled,
        ] {
            let (sink, _rx, shell) = sink_with_shell();
            sink.deliver_critical(SessionId::from_raw(5), terminal);
            assert_eq!(*shell.calls.lock().unwrap(), ["gone 5"]);
        }
    }

    #[test]
    fn reconnecting_releases_the_grab_and_tells_the_ui() {
        let (sink, rx, shell) = sink_with_shell();
        sink.deliver_critical(
            SessionId::from_raw(6),
            Critical::Reconnecting {
                attempt: 1,
                max_attempts: 3,
                delay: Duration::from_secs(1),
            },
        );
        assert_eq!(*shell.calls.lock().unwrap(), ["grab 6 false"]);
        let recv = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(recv(), FfiEvent::Reconnecting { session: 6, .. }));
        assert!(matches!(recv(), FfiEvent::GrabReleased { session: 6 }));
    }

    #[test]
    fn critical_events_convert_in_order_and_track_prompts() {
        let (sink, rx) = sink();
        let session = SessionId::from_raw(7);
        let id = PromptId::next();
        let prompt = Prompt::Message(ServerText::sanitize("hi"));
        sink.deliver_critical(
            session,
            Critical::PromptRaised(PromptRequest {
                id,
                session,
                prompt,
            }),
        );
        assert!(sink.stash.get(id).is_some());
        sink.deliver_critical(session, Critical::PromptClosed(id));
        assert!(sink.stash.get(id).is_none());
        sink.deliver_critical(
            session,
            Critical::Disconnected(DisconnectReason::new(DisconnectCode::ServerClosed)),
        );
        sink.deliver_state(
            session,
            StateSnapshot {
                state: SessionState::Connected,
                title: Some(ServerText::sanitize("desk")),
                size: Some((800, 600)),
            },
        );

        let recv = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(recv(), FfiEvent::PromptRaised { session: 7, .. }));
        assert!(matches!(recv(), FfiEvent::PromptClosed { session: 7, .. }));
        let FfiEvent::Disconnected { reason, .. } = recv() else {
            panic!("expected Disconnected");
        };
        assert_eq!(reason.message_key, "disconnect.server_closed");
        let FfiEvent::StateChanged {
            state, title, size, ..
        } = recv()
        else {
            panic!("expected StateChanged");
        };
        assert_eq!(state, FfiSessionState::Connected);
        assert_eq!(title.unwrap().text, "desk");
        assert_eq!(
            size,
            Some(FfiSize {
                width: 800,
                height: 600
            })
        );
    }

    #[test]
    fn profile_changes_convert() {
        let id = redesk_core::ids::ProfileId::new();
        assert_eq!(
            profile_change_event(&ProfileChange::Saved(id)),
            FfiEvent::ProfilesChanged {
                kind: FfiProfileChangeKind::Saved,
                profile_id: Some(id.to_string())
            }
        );
        assert_eq!(
            profile_change_event(&ProfileChange::Reloaded),
            FfiEvent::ProfilesChanged {
                kind: FfiProfileChangeKind::Reloaded,
                profile_id: None
            }
        );
    }
}
