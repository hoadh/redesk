//! Flat domain error model shared by every `redesk-core` module.
//!
//! One enum with stable codes keeps the FFI surface small (ADR 0002): the FFI layer maps
//! `RedeskError` 1:1 to a uniffi error enum, and the UI localizes by [`ErrorCode`].
//! Session-level failures (`SessionError`, `DisconnectReason`) live in the session module
//! and carry the extra fields they need (retryable, server text).

use std::fmt;

/// Stable, machine-readable error code. The UI maps it to a localized message key.
/// Never reuse or renumber a code; add new variants at the end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorCode {
    NotFound,
    InvalidInput,
    Io,
    Corrupt,
    Secret,
    Conflict,
    Cancelled,
    Unsupported,
    Internal,
    Timeout,
}

impl ErrorCode {
    /// Message key used by the UI string tables, e.g. `error.not_found`.
    pub fn message_key(self) -> &'static str {
        match self {
            Self::NotFound => "error.not_found",
            Self::InvalidInput => "error.invalid_input",
            Self::Io => "error.io",
            Self::Corrupt => "error.corrupt",
            Self::Secret => "error.secret",
            Self::Conflict => "error.conflict",
            Self::Cancelled => "error.cancelled",
            Self::Unsupported => "error.unsupported",
            Self::Internal => "error.internal",
            Self::Timeout => "error.timeout",
        }
    }
}

/// Domain error. `detail` strings are for logs and developers: they must never contain
/// secret values (passwords, tokens, clipboard data). Use [`crate::ids`] values or field
/// names, never user-entered secret content.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RedeskError {
    #[error("{what} not found")]
    NotFound { what: String },
    #[error("invalid {field}: {reason}")]
    InvalidInput { field: String, reason: String },
    #[error("i/o error during {op}: {detail}")]
    Io { op: String, detail: String },
    #[error("corrupt data in {source_name}: {detail}")]
    Corrupt { source_name: String, detail: String },
    #[error("secret store error: {detail}")]
    Secret { detail: String },
    #[error("conflict: {detail}")]
    Conflict { detail: String },
    #[error("cancelled")]
    Cancelled,
    #[error("unsupported: {detail}")]
    Unsupported { detail: String },
    #[error("internal error: {detail}")]
    Internal { detail: String },
    #[error("timed out")]
    Timeout,
}

impl RedeskError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NotFound { .. } => ErrorCode::NotFound,
            Self::InvalidInput { .. } => ErrorCode::InvalidInput,
            Self::Io { .. } => ErrorCode::Io,
            Self::Corrupt { .. } => ErrorCode::Corrupt,
            Self::Secret { .. } => ErrorCode::Secret,
            Self::Conflict { .. } => ErrorCode::Conflict,
            Self::Cancelled => ErrorCode::Cancelled,
            Self::Unsupported { .. } => ErrorCode::Unsupported,
            Self::Internal { .. } => ErrorCode::Internal,
            Self::Timeout => ErrorCode::Timeout,
        }
    }

    pub fn not_found(what: impl fmt::Display) -> Self {
        Self::NotFound {
            what: what.to_string(),
        }
    }

    pub fn invalid(field: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::InvalidInput {
            field: field.into(),
            reason: reason.into(),
        }
    }

    /// Wraps an I/O error. `op` names the operation ("write profile"), not file contents.
    pub fn io(op: impl Into<String>, err: &std::io::Error) -> Self {
        Self::Io {
            op: op.into(),
            detail: err.to_string(),
        }
    }

    pub fn corrupt(source_name: impl Into<String>, detail: impl fmt::Display) -> Self {
        Self::Corrupt {
            source_name: source_name.into(),
            detail: detail.to_string(),
        }
    }

    pub fn internal(detail: impl fmt::Display) -> Self {
        Self::Internal {
            detail: detail.to_string(),
        }
    }
}

/// Crate-wide result alias.
pub type Result<T, E = RedeskError> = std::result::Result<T, E>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_and_message_keys_are_stable() {
        let err = RedeskError::invalid("host", "empty");
        assert_eq!(err.code(), ErrorCode::InvalidInput);
        assert_eq!(err.code().message_key(), "error.invalid_input");
        assert_eq!(err.to_string(), "invalid host: empty");
        assert_eq!(
            RedeskError::Cancelled.code().message_key(),
            "error.cancelled"
        );
    }
}
