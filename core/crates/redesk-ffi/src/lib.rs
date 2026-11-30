//! The single uniffi seam exposed to the C# (and later Swift) shells.
//!
//! Rules (ADR 0002):
//! - Exported functions never block the caller's thread on network I/O; work runs on the shared
//!   Tokio runtime ([`runtime`]).
//! - Events to the foreign side go through an [`event_sink::EventSink`]: producers only enqueue,
//!   a dedicated delivery thread calls the foreign listener. Session I/O never waits on C#.
//! - Panics in exported functions become foreign exceptions (uniffi); panics on our own threads
//!   are contained by `panic_guard`.

uniffi::setup_scaffolding!("redesk");

pub mod event_sink;
pub mod runtime;

#[cfg(feature = "diagnostics")]
pub mod diagnostics_api;

/// Crate version, used for diagnostics and the FFI contract check.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Version of the native core library (matches the app version at release).
#[uniffi::export]
pub fn core_version() -> String {
    VERSION.to_owned()
}
