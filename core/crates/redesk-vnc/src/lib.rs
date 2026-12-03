//! Clean-room RFB 3.8 (RFC 6143) client.
#![forbid(unsafe_code)]

pub mod encodings;
pub mod error;
pub mod framebuffer;
pub mod limits;
pub mod wire;

// Protocol, security and session layers (work package A).
pub mod client_messages;
pub mod clipboard;
pub mod connector;
pub mod error_map;
#[doc(hidden)]
pub mod fuzz_entry;
pub mod handshake;
pub mod init;
pub mod input_mapper;
pub mod keysym;
pub mod pixel_format;
pub mod quality_presets;
pub mod security;
pub mod server_messages;
pub mod session;
pub mod stream;
mod zlib_stream;

pub use connector::VncConnector;
pub use error::VncError;
pub use limits::Limits;

/// Crate version, used for diagnostics and the FFI contract check.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
