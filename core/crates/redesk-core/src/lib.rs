//! Protocol-agnostic domain: profiles, sessions, trust, events.
#![forbid(unsafe_code)]

pub mod atomic_file;
pub mod error;
pub mod events;
pub mod ids;
pub mod local_state;
pub mod logging;
pub mod paths;
pub mod profile;
pub mod prompt;
pub mod session;
pub mod settings;
pub mod trust;

pub use error::{ErrorCode, RedeskError, Result};

/// Crate version, used for diagnostics and the FFI contract check.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
