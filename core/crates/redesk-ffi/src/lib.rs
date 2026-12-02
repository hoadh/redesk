//! The single uniffi seam exposed to the C# (and later Swift) shells.
//!
//! Rules (ADR 0002):
//! - Exported functions never block the caller's thread on network I/O; work runs on the shared
//!   Tokio runtime ([`runtime`]).
//! - Events to the foreign side go through an [`event_sink::EventSink`]: producers only enqueue,
//!   a dedicated delivery thread calls the foreign listener. Session I/O never waits on C#.
//! - Every exported call returns in well under 1 ms: disk work is `async` on the blocking pool,
//!   everything else is an in-memory enqueue (see docs/reference/ffi-api.md).
//! - Panics in exported functions become foreign exceptions (uniffi); panics on our own threads
//!   (event delivery, bus) are contained by their own `catch_unwind`.
//! - No secret or typed text is ever a field of an FFI record or enum (generated C# prints every
//!   field in `ToString`); secrets travel as plain method parameters.

uniffi::setup_scaffolding!("redesk");

pub mod blocking;
pub mod common_types;
pub mod composition_root;
pub mod core_api;
pub mod descriptor_types;
pub mod errors;
pub mod event_sink;
pub mod events_api;
pub mod platform_wiring;
pub mod profile_api;
pub mod profile_types;
pub mod prompt_api;
pub mod prompt_types;
pub mod runtime;
pub mod session_api;
pub mod session_types;
pub mod settings_api;
pub mod shell;
pub mod trust_api;
pub mod view_sink;

#[cfg(feature = "diagnostics")]
pub mod diagnostics_api;

/// Crate version, used for diagnostics and the FFI contract check.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Version of the native core library (matches the app version at release).
#[uniffi::export]
pub fn core_version() -> String {
    VERSION.to_owned()
}
