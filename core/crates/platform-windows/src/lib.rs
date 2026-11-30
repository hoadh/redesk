//! Windows-only code: D3D11 presenter, Credential Manager, clipboard, input.
//!
//! Every `unsafe` block carries a `// SAFETY:` comment. Every thread entry, `extern "system"`
//! callback and COM method implemented here runs inside [`panic_guard`] (ADR 0002).
#![cfg(windows)]

pub mod owned_handle;
pub mod panic_guard;
pub mod presenter;

/// Crate version, used for diagnostics and the FFI contract check.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
