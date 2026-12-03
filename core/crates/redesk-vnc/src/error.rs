//! Crate error. Every malformed or oversized server message is fatal for the session: decoder
//! state (zlib streams) cannot be resynchronized, so the session ends and reconnect policy decides.

use std::io;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum VncError {
    #[error("i/o: {0}")]
    Io(#[from] io::Error),
    /// The server sent something that violates RFC 6143 / the extension spec.
    #[error("protocol violation: {0}")]
    Protocol(String),
    /// A size or count went past [`crate::limits::Limits`].
    #[error("limit exceeded: {0}")]
    Limit(String),
    /// Valid but not supported by this client (colour maps, anon TLS, ...).
    #[error("unsupported: {0}")]
    Unsupported(String),
    /// The server rejected the credentials.
    #[error("authentication failed: {0}")]
    AuthFailed(String),
    /// Security policy refused to continue (None not allowed, unencrypted not allowed, Plain).
    #[error("security refused: {0}")]
    SecurityRefused(String),
}

impl VncError {
    pub fn protocol(detail: impl Into<String>) -> Self {
        Self::Protocol(detail.into())
    }

    pub fn limit(detail: impl Into<String>) -> Self {
        Self::Limit(detail.into())
    }

    pub fn unsupported(detail: impl Into<String>) -> Self {
        Self::Unsupported(detail.into())
    }
}

pub type Result<T, E = VncError> = std::result::Result<T, E>;
