//! Errors crossing the seam: the flat [`CoreError`] and the foreign listener's [`ListenerError`].
//!
//! `CoreError` mirrors `redesk_core::ErrorCode` one to one. Every variant carries the stable
//! `message_key` (UI string-table key) and a `detail` that is safe to log: core errors are built
//! from field names and reasons, never from secret values.

use redesk_core::RedeskError;

/// Failure of an exported call. Variants match `redesk_core::ErrorCode`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum CoreError {
    #[error("{message_key}: {detail}")]
    NotFound { message_key: String, detail: String },
    /// `field` names the offending input (`name`, `host`, `port`, `response`, ...); `detail` is
    /// the reason.
    #[error("{message_key}: {field}: {detail}")]
    InvalidInput {
        message_key: String,
        field: String,
        detail: String,
    },
    #[error("{message_key}: {detail}")]
    Io { message_key: String, detail: String },
    #[error("{message_key}: {detail}")]
    Corrupt { message_key: String, detail: String },
    #[error("{message_key}: {detail}")]
    Secret { message_key: String, detail: String },
    #[error("{message_key}: {detail}")]
    Conflict { message_key: String, detail: String },
    #[error("{message_key}: {detail}")]
    Cancelled { message_key: String, detail: String },
    #[error("{message_key}: {detail}")]
    Unsupported { message_key: String, detail: String },
    #[error("{message_key}: {detail}")]
    Internal { message_key: String, detail: String },
    #[error("{message_key}: {detail}")]
    Timeout { message_key: String, detail: String },
}

impl CoreError {
    /// A caller-side mistake in an FFI argument (bad id string, empty list, ...).
    pub fn invalid(field: &str, detail: impl Into<String>) -> Self {
        RedeskError::invalid(field, detail.into()).into()
    }

    pub fn internal(detail: impl std::fmt::Display) -> Self {
        RedeskError::internal(detail).into()
    }
}

impl From<RedeskError> for CoreError {
    fn from(e: RedeskError) -> Self {
        let message_key = e.code().message_key().to_owned();
        match e {
            RedeskError::NotFound { what } => Self::NotFound {
                message_key,
                detail: what,
            },
            RedeskError::InvalidInput { field, reason } => Self::InvalidInput {
                message_key,
                field,
                detail: reason,
            },
            RedeskError::Io { op, detail } => Self::Io {
                message_key,
                detail: format!("{op}: {detail}"),
            },
            RedeskError::Corrupt {
                source_name,
                detail,
            } => Self::Corrupt {
                message_key,
                detail: format!("{source_name}: {detail}"),
            },
            RedeskError::Secret { detail } => Self::Secret {
                message_key,
                detail,
            },
            RedeskError::Conflict { detail } => Self::Conflict {
                message_key,
                detail,
            },
            RedeskError::Cancelled => Self::Cancelled {
                message_key,
                detail: "cancelled".to_owned(),
            },
            RedeskError::Unsupported { detail } => Self::Unsupported {
                message_key,
                detail,
            },
            RedeskError::Timeout => Self::Timeout {
                message_key,
                detail: "timed out".to_owned(),
            },
            // `RedeskError` is non-exhaustive: anything new is reported as internal.
            other => Self::Internal {
                message_key: "error.internal".to_owned(),
                detail: other.to_string(),
            },
        }
    }
}

/// Error a foreign listener may return. `Unexpected` captures any other foreign exception.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum ListenerError {
    #[error("listener failed: {message}")]
    Failed { message: String },
    #[error("unexpected foreign error: {message}")]
    Unexpected { message: String },
}

impl From<uniffi::UnexpectedUniFFICallbackError> for ListenerError {
    fn from(e: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Unexpected { message: e.reason }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_error_code_maps_one_to_one_with_its_message_key() {
        let cases = [
            (RedeskError::not_found("profile x"), "error.not_found"),
            (RedeskError::invalid("host", "empty"), "error.invalid_input"),
            (
                RedeskError::Io {
                    op: "write".into(),
                    detail: "denied".into(),
                },
                "error.io",
            ),
            (RedeskError::corrupt("profile", "bad"), "error.corrupt"),
            (
                RedeskError::Secret {
                    detail: "locked".into(),
                },
                "error.secret",
            ),
            (
                RedeskError::Conflict {
                    detail: "in use".into(),
                },
                "error.conflict",
            ),
            (RedeskError::Cancelled, "error.cancelled"),
            (
                RedeskError::Unsupported {
                    detail: "nope".into(),
                },
                "error.unsupported",
            ),
            (RedeskError::internal("bug"), "error.internal"),
            (RedeskError::Timeout, "error.timeout"),
        ];
        for (err, key) in cases {
            assert_eq!(err.code().message_key(), key);
            let mapped = CoreError::from(err);
            assert!(mapped.to_string().starts_with(key), "{mapped}");
        }
    }

    #[test]
    fn invalid_input_keeps_the_field() {
        let CoreError::InvalidInput { field, detail, .. } =
            CoreError::from(RedeskError::invalid("port", "must be between 1 and 65535"))
        else {
            panic!("wrong variant");
        };
        assert_eq!(field, "port");
        assert_eq!(detail, "must be between 1 and 65535");
    }
}
