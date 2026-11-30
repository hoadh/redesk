//! Clean-room RFB 3.8 (RFC 6143) client.
#![forbid(unsafe_code)]

/// Crate version, used for diagnostics and the FFI contract check.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
