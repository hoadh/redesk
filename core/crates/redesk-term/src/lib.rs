//! Terminal emulation state on top of alacritty_terminal.
#![forbid(unsafe_code)]

/// Crate version, used for diagnostics and the FFI contract check.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
