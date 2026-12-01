//! The [`SecretStore`] trait: host-bound secret persistence.

use crate::{SecretError, SecretKey, SecretString};

/// Persistent secret storage. Synchronous by design: Credential Manager calls are fast
/// local calls; async callers wrap in `spawn_blocking`. Implementations must be
/// thread-safe and must never put secret content in errors or logs.
pub trait SecretStore: Send + Sync {
    /// Reads the secret for exactly this key (including binding). `None` if absent.
    fn get(&self, key: &SecretKey) -> Result<Option<SecretString>, SecretError>;

    /// Writes (or overwrites) the secret for `key`.
    fn set(&self, key: &SecretKey, secret: &SecretString) -> Result<(), SecretError>;

    /// Deletes `key`. Deleting a missing key succeeds (idempotent).
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError>;

    /// Lists every stored key of one profile (all fields, all bindings).
    fn list_for_profile(&self, profile_id: &str) -> Result<Vec<SecretKey>, SecretError>;

    /// Cascade: deletes every secret of `profile_id`.
    fn delete_profile(&self, profile_id: &str) -> Result<(), SecretError> {
        for key in self.list_for_profile(profile_id)? {
            self.delete(&key)?;
        }
        Ok(())
    }

    /// Saves `secret` under `key`, then deletes STALE entries of the same profile and
    /// field that carry a different binding (RT#9): editing the host/port/user can never
    /// replay the old secret to the new endpoint. Write happens first so a failure
    /// cannot lose the only copy. A failed stale delete is reported as
    /// [`SecretError::StaleCleanupFailed`] (the new secret *was* saved). Implementations that can
    /// make the sequence atomic (single lock) should override this.
    fn save_bound(&self, key: &SecretKey, secret: &SecretString) -> Result<(), SecretError> {
        self.set(key, secret)?;
        let cleanup = || -> Result<(), SecretError> {
            for other in self.list_for_profile(key.profile_id())? {
                if other.field() == key.field() && other.binding() != key.binding() {
                    self.delete(&other)?;
                }
            }
            Ok(())
        };
        cleanup().map_err(|_| SecretError::StaleCleanupFailed)
    }
}
