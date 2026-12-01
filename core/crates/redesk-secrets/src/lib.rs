//! Secret handling: zeroizing secret types, host-bound keys and the credential store trait.
//!
//! * [`Secret`] / [`SecretString`]: zeroize-on-drop wrapper that never prints its content.
//! * [`SecretKey`]: vault key bound to `host:port:user` (red-team finding 9).
//! * [`SecretStore`]: sync store trait. Credential Manager calls are sub-millisecond local
//!   calls, so the API is deliberately synchronous; async callers use `spawn_blocking`.
//! * [`MemorySecretStore`]: in-memory store for tests and non-Windows hosts.
//! * `CredentialManagerStore` (Windows only): `CRED_PERSIST_LOCAL_MACHINE` backed store.
#![deny(unsafe_code)] // only `credential_manager_store` opts in, with SAFETY comments

#[cfg(windows)]
mod credential_manager_store;
mod error;
mod memory_store;
mod secret;
mod secret_key;
mod store;

#[cfg(windows)]
pub use credential_manager_store::CredentialManagerStore;
pub use error::SecretError;
pub use memory_store::MemorySecretStore;
pub use secret::{Secret, SecretString};
pub use secret_key::{HostBinding, SecretField, SecretKey};
pub use store::SecretStore;

/// Crate version, used for diagnostics and the FFI contract check.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
