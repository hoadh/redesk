//! Per-session state holder: validates transitions and publishes to the event bus.
//!
//! Every change goes through [`SessionCore`], so the bus sees one consistent order. Publishing
//! is a non-blocking mutex flip (see `events::bus`); a closed bus is ignored, the session keeps
//! running (the owner is shutting down).

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::events::{Critical, SessionPublisher, StateSnapshot};
use crate::ids::SessionId;
use crate::prompt::ServerText;
use crate::session::state::SessionState;

pub type BusPublisher = SessionPublisher<StateSnapshot, Critical>;

/// Called with every applied state, under the core's lock (so in transition order).
/// Diagnostics and test tap; must be quick and must not call back into the core.
pub type StateObserver = Arc<dyn Fn(&SessionState) + Send + Sync>;

pub struct SessionCore {
    id: SessionId,
    publisher: BusPublisher,
    snapshot: Mutex<StateSnapshot>,
    observer: Option<StateObserver>,
}

impl fmt::Debug for SessionCore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionCore")
            .field("id", &self.id)
            .field("state", &self.state().name())
            .finish_non_exhaustive()
    }
}

impl SessionCore {
    /// Starts in `Idle` and publishes it.
    pub fn new(id: SessionId, publisher: BusPublisher, observer: Option<StateObserver>) -> Self {
        let core = Self {
            id,
            publisher,
            snapshot: Mutex::new(StateSnapshot {
                state: SessionState::Idle,
                title: None,
                size: None,
            }),
            observer,
        };
        core.publish(&core.snap());
        core
    }

    pub fn id(&self) -> SessionId {
        self.id
    }

    fn snap(&self) -> MutexGuard<'_, StateSnapshot> {
        self.snapshot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn publish(&self, snapshot: &StateSnapshot) {
        if self.publisher.publish_state(snapshot.clone()).is_err() {
            tracing::debug!(session = %self.id, "state publish skipped: bus closed");
        }
    }

    pub fn state(&self) -> SessionState {
        self.snap().state.clone()
    }

    /// Applies `next` if the state machine allows it. An illegal transition is a driver bug:
    /// it trips a `debug_assert` in debug builds and is logged and refused in release builds.
    pub fn transition(&self, next: SessionState) -> bool {
        let to = next.name();
        let mut snap = self.snap();
        let legal = snap.state.can_transition_to(&next);
        if legal {
            snap.state = next;
            if let Some(observer) = &self.observer {
                observer(&snap.state);
            }
            self.publish(&snap);
        }
        let from = snap.state.name();
        drop(snap);
        if !legal {
            tracing::error!(session = %self.id, from, to, "illegal session state transition");
            debug_assert!(legal, "illegal session transition {from} -> {to}");
        }
        legal
    }

    pub fn set_title(&self, title: ServerText) {
        let mut snap = self.snap();
        if snap.title.as_ref() != Some(&title) {
            snap.title = Some(title);
            self.publish(&snap);
        }
    }

    pub fn set_size(&self, width: u32, height: u32) {
        let mut snap = self.snap();
        if snap.size != Some((width, height)) {
            snap.size = Some((width, height));
            self.publish(&snap);
        }
    }

    pub fn critical(&self, event: Critical) {
        if self.publisher.send_critical(event).is_err() {
            tracing::debug!(session = %self.id, "critical event skipped: bus closed");
        }
    }
}
