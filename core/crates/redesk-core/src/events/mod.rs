//! Core-side event bus: per-session latest-state slot plus an unbounded critical lane.
//!
//! The FFI layer (`redesk-ffi::event_sink`) owns the foreign-listener delivery thread; this
//! module is the producer-facing layer in front of it. Protocol I/O loops publish through
//! [`SessionPublisher`] with plain synchronous calls: they never `.await`, never wait for
//! the consumer and never grow memory with the number of state updates.

mod bus;
mod types;

pub use bus::{EventBus, SessionPublisher};
pub use types::{BusError, BusMetrics, Critical, Sink, StateSnapshot, TrustBlockKind};
