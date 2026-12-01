//! Error type for secret operations. Messages never contain secret material.

use thiserror::Error;

/// Failure of a secret operation. No variant carries a secret value.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SecretError {
    /// Key component rejected (empty, forbidden character, bad binding).
    #[error("invalid secret key: {0}")]
    InvalidKey(&'static str),
    /// Secret does not fit the backend limit (Credential Manager: 2560 bytes).
    #[error("secret too large for the store")]
    TooLarge,
    /// Stored bytes are not a valid secret encoding.
    #[error("stored secret is corrupt")]
    Corrupt,
    /// Internal lock poisoned by a panic in another thread.
    #[error("secret store lock poisoned")]
    Poisoned,
    /// `save_bound` stored the new secret but could not delete a stale entry of an older
    /// binding. The save itself succeeded; the stale entry is unreachable from the new endpoint
    /// (lookups are binding-exact) and is retried by the next `save_bound`/`delete_profile`.
    #[error("secret saved, but removing a stale entry failed")]
    StaleCleanupFailed,
    /// Backend call failed; `code` is the OS error (HRESULT) for diagnostics.
    #[error("secret store backend failed in {op} (code {code:#010x})")]
    Backend {
        /// Name of the failing operation.
        op: &'static str,
        /// Raw OS error code.
        code: u32,
    },
}
