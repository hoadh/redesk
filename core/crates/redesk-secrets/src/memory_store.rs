//! In-memory [`SecretStore`] for tests and non-Windows hosts. Not persistent.

use crate::{SecretError, SecretKey, SecretStore, SecretString};
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use zeroize::Zeroizing;

/// `Mutex<HashMap>` store keyed by the vault target name.
#[derive(Debug, Default)]
pub struct MemorySecretStore {
    map: Mutex<HashMap<String, Zeroizing<String>>>,
}

impl MemorySecretStore {
    /// Empty store.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> Result<MutexGuard<'_, HashMap<String, Zeroizing<String>>>, SecretError> {
        self.map.lock().map_err(|_| SecretError::Poisoned)
    }
}

impl SecretStore for MemorySecretStore {
    fn get(&self, key: &SecretKey) -> Result<Option<SecretString>, SecretError> {
        Ok(self
            .lock()?
            .get(&key.target_name())
            .map(|v| SecretString::from(String::clone(v))))
    }

    fn set(&self, key: &SecretKey, secret: &SecretString) -> Result<(), SecretError> {
        self.lock()?
            .insert(key.target_name(), Zeroizing::new(secret.expose().clone()));
        Ok(())
    }

    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        self.lock()?.remove(&key.target_name());
        Ok(())
    }

    fn list_for_profile(&self, profile_id: &str) -> Result<Vec<SecretKey>, SecretError> {
        let prefix = SecretKey::profile_prefix(profile_id)?;
        let mut keys: Vec<SecretKey> = self
            .lock()?
            .keys()
            .filter(|t| t.starts_with(&prefix))
            .filter_map(|t| SecretKey::parse_target_name(t).ok())
            .collect();
        keys.sort_by_key(SecretKey::target_name);
        Ok(keys)
    }

    /// Atomic: write and stale cleanup happen under one lock acquisition.
    fn save_bound(&self, key: &SecretKey, secret: &SecretString) -> Result<(), SecretError> {
        let prefix = SecretKey::profile_prefix(key.profile_id())?;
        let mut map = self.lock()?;
        map.insert(key.target_name(), Zeroizing::new(secret.expose().clone()));
        let stale: Vec<String> = map
            .keys()
            .filter(|t| t.starts_with(&prefix))
            .filter_map(|t| SecretKey::parse_target_name(t).ok())
            .filter(|o| o.field() == key.field() && o.binding() != key.binding())
            .map(|o| o.target_name())
            .collect();
        for target in stale {
            map.remove(&target);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HostBinding, SecretField};

    fn key(profile: &str, field: SecretField, host: &str) -> SecretKey {
        SecretKey::new(profile, field, &HostBinding::new(host, 3389, "alice")).unwrap()
    }
    fn secret(s: &str) -> SecretString {
        SecretString::from(s.to_owned())
    }

    #[test]
    fn set_get_delete_roundtrip() {
        let st = MemorySecretStore::new();
        let k = key("p1", SecretField::Password, "h");
        assert!(st.get(&k).unwrap().is_none());
        st.set(&k, &secret("pw")).unwrap();
        assert_eq!(st.get(&k).unwrap().unwrap().expose(), "pw");
        st.delete(&k).unwrap();
        st.delete(&k).unwrap(); // idempotent
        assert!(st.get(&k).unwrap().is_none());
    }

    #[test]
    fn list_is_scoped_to_profile_not_prefix_lookalike() {
        let st = MemorySecretStore::new();
        st.set(&key("p1", SecretField::Password, "h"), &secret("a"))
            .unwrap();
        st.set(&key("p1", SecretField::Token, "h"), &secret("b"))
            .unwrap();
        st.set(&key("p10", SecretField::Password, "h"), &secret("c"))
            .unwrap();
        assert_eq!(st.list_for_profile("p1").unwrap().len(), 2);
        assert_eq!(st.list_for_profile("p10").unwrap().len(), 1);
    }

    #[test]
    fn delete_profile_cascades_only_that_profile() {
        let st = MemorySecretStore::new();
        st.set(&key("p1", SecretField::Password, "h"), &secret("a"))
            .unwrap();
        st.set(&key("p2", SecretField::Password, "h"), &secret("b"))
            .unwrap();
        st.delete_profile("p1").unwrap();
        assert!(st.list_for_profile("p1").unwrap().is_empty());
        assert_eq!(st.list_for_profile("p2").unwrap().len(), 1);
    }

    #[test]
    fn save_bound_deletes_stale_binding_for_same_field_only() {
        let st = MemorySecretStore::new();
        let old = key("p1", SecretField::Password, "old-host");
        let tok = key("p1", SecretField::Token, "old-host");
        st.set(&old, &secret("old-pw")).unwrap();
        st.set(&tok, &secret("tok")).unwrap();
        let new = key("p1", SecretField::Password, "new-host");
        st.save_bound(&new, &secret("new-pw")).unwrap();
        assert!(
            st.get(&old).unwrap().is_none(),
            "old password must not replay"
        );
        assert_eq!(st.get(&new).unwrap().unwrap().expose(), "new-pw");
        assert!(st.get(&tok).unwrap().is_some(), "other field untouched");
    }
}
