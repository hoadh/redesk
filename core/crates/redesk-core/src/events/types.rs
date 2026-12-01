//! Generic wiring types for the event bus.
//!
//! The bus is generic over `S` (state snapshot) and `C` (critical event) because the
//! concrete types depend on session/prompt/trust modules. The intended instantiation:
//!
//! - `S = StateSnapshot { state, title, size }`: level-triggered, latest wins, may be
//!   overwritten before the consumer reads it (e.g. frame-size or title changes).
//! - `C = Critical { Prompt, TrustBlocked, Disconnected, Reconnecting }`: edge-triggered,
//!   must be seen exactly once and in order, never dropped.

use std::time::Duration;

use crate::ids::{PromptId, SessionId};
use crate::prompt::{PromptRequest, ServerText};
use crate::session::{DisconnectReason, SessionState};
use crate::trust::TrustEndpoint;

/// Receives events on the bus's single delivery thread. Calls never overlap, so
/// implementations need no internal ordering logic. A panic inside a call is contained,
/// counted in [`BusMetrics::sink_panics`] and the event is considered delivered.
///
/// **Implementations must not block** (enqueue and return, like the FFI sink does): dropping or
/// shutting down the [`EventBus`](super::EventBus) joins the delivery thread, and the last
/// reference can be released on a UI or finalizer thread. A sink that blocks delays events of
/// every session and that join.
pub trait Sink<S, C>: Send + Sync + 'static {
    fn deliver_state(&self, session: SessionId, state: S);
    fn deliver_critical(&self, session: SessionId, event: C);
}

/// Producer-side failures. Never something an I/O loop has to wait on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BusError {
    /// The session was closed/unregistered or the bus was shut down.
    #[error("session is closed")]
    Closed,
    /// `register` was called for a session that is still registered (or still flushing).
    #[error("session is already registered")]
    AlreadyRegistered,
    /// The delivery thread could not be started.
    #[error("cannot start event delivery thread")]
    SpawnFailed,
}

/// Point-in-time counters, cheap to read from any thread.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BusMetrics {
    /// State snapshots + critical events handed to the sink.
    pub delivered: u64,
    /// State snapshots overwritten before the consumer read them (by design, not a loss).
    pub dropped_state: u64,
    /// Critical events queued and not yet delivered.
    pub critical_pending: u64,
    /// Sink calls that panicked (contained).
    pub sink_panics: u64,
}

/// Latest-state slot payload (`S` of the session bus): level-triggered, newest wins.
#[derive(Debug, Clone, PartialEq)]
pub struct StateSnapshot {
    pub state: SessionState,
    /// Remote window / desktop title. Server-provided, so sanitized; render with its label.
    pub title: Option<ServerText>,
    /// Remote desktop size in pixels, once known.
    pub size: Option<(u32, u32)>,
}

/// What kind of trust change blocked the connection (details are in the prompt).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustBlockKind {
    /// The pinned certificate / host key differs.
    Changed,
    /// Weaker security than previously negotiated.
    Downgrade,
}

/// Critical-lane payload (`C` of the session bus): edge-triggered, delivered once, in order.
#[derive(Debug, Clone)]
pub enum Critical {
    PromptRaised(PromptRequest),
    /// The prompt ended without an answer (session cancelled / ended): dismiss its dialog.
    PromptClosed(PromptId),
    /// A changed key or downgrade stops the connection until the user resolves it.
    TrustBlocked {
        endpoint: TrustEndpoint,
        kind: TrustBlockKind,
    },
    Reconnecting {
        attempt: u32,
        max_attempts: u32,
        delay: Duration,
    },
    /// Terminal. Sent before the final `Disconnected` state snapshot.
    Disconnected(DisconnectReason),
    /// Terminal: the session was closed by the user / owner.
    Cancelled,
}
