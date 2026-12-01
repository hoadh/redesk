//! Profile operations that must keep the vault consistent: delete cascades the secrets, and an
//! edit that changes host, port or user drops secrets saved for the old endpoint.

use std::fmt;
use std::sync::Arc;

use redesk_secrets::{HostBinding, SecretError, SecretStore};

use crate::error::{RedeskError, Result};
use crate::ids::ProfileId;
use crate::profile::{Profile, ProfileStore};

pub struct ProfileService {
    profiles: Arc<ProfileStore>,
    secrets: Arc<dyn SecretStore>,
}

impl fmt::Debug for ProfileService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProfileService").finish_non_exhaustive()
    }
}

fn secret_err(e: SecretError) -> RedeskError {
    RedeskError::Secret {
        detail: e.to_string(),
    }
}

impl ProfileService {
    pub fn new(profiles: Arc<ProfileStore>, secrets: Arc<dyn SecretStore>) -> Self {
        Self { profiles, secrets }
    }

    pub fn profiles(&self) -> &Arc<ProfileStore> {
        &self.profiles
    }

    /// Saves the profile; when its endpoint binding (host, port, user) changed, every secret
    /// stored under the old binding is deleted (it must never be replayed to the new endpoint).
    pub fn save(&self, profile: Profile) -> Result<Profile> {
        let old = self.profiles.get(profile.id);
        let saved = self.profiles.save(profile)?;
        if let Some(old) = old {
            let binding = |p: &Profile| HostBinding::new(&p.host, p.port, &p.username);
            if binding(&old) != binding(&saved) {
                self.drop_stale_secrets(&saved)?;
            }
        }
        Ok(saved)
    }

    fn drop_stale_secrets(&self, current: &Profile) -> Result<()> {
        let now = HostBinding::new(&current.host, current.port, &current.username);
        let id = current.id.to_string();
        for key in self.secrets.list_for_profile(&id).map_err(secret_err)? {
            if key.binding() != &now {
                self.secrets.delete(&key).map_err(secret_err)?;
            }
        }
        Ok(())
    }

    /// Deletes the profile, then every vault secret of it. The profile is gone even if the
    /// vault call fails (the error is returned so the caller can report it).
    pub fn delete(&self, id: ProfileId) -> Result<Profile> {
        let removed = self.profiles.delete(id)?;
        self.secrets
            .delete_profile(&id.to_string())
            .map_err(secret_err)?;
        Ok(removed)
    }
}
