//! Windows-only code: D3D11 presenter, Credential Manager, clipboard, input.
//!
//! Every `unsafe` block carries a `// SAFETY:` comment. Every thread entry, `extern "system"`
//! callback and COM method implemented here runs inside [`panic_guard`] (ADR 0002).
#![cfg(windows)]

mod adapter_watch;
pub mod clipboard;
pub mod file_replacer;
pub mod input;
pub mod keyboard_layout;
pub mod minidump;
pub mod monitors;
pub mod owned_handle;
pub mod panic_guard;
pub mod presenter;
pub mod services;
pub mod system_events;

/// Crate version, used for diagnostics and the FFI contract check.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
