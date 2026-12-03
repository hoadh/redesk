//! Resolves the secret a session sends: vault lookup bound to the CURRENT profile endpoint,
//! then a prompt, optionally saving what the user typed.
//!
//! The vault key carries `HostBinding(host, port, user)` of the profile as it is now. After the
//! host, port or user was edited the old entry has a different binding, is not found, and is
//! never sent to the new endpoint; the user is asked again (`BindingChanged`).
//!
//! Resolution is **lazy**: a connector gets a [`CredentialSource`] and calls
//! [`CredentialSource::resolve`] only once the negotiated security actually needs a secret, and
//! only after the trust check. A VNC server with security type `None` or an SSH agent login
//! never touches the vault or raises a prompt, and the user is never asked for a password before
//! the server identity was accepted.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use redesk_secrets::{HostBinding, SecretField, SecretKey, SecretStore, SecretString};

use super::blocking::off_thread;
use super::connect_context::SessionPrompts;
use super::state::{DisconnectCode, SessionError};
use crate::profile::{Profile, Protocol, SshAuthMethod};
use crate::prompt::{
    CredentialField, CredentialsPrompt, CredentialsReason, Prompt, PromptResponse,
};

/// What a connector may send. `Debug` never shows the secret.
#[derive(Debug)]
pub struct ResolvedCredentials {
    pub username: String,
    pub domain: Option<String>,
    /// The password or, for SSH key authentication, the key passphrase.
    pub password: Option<SecretString>,
}

impl ResolvedCredentials {
    /// Explicit copy (the secret type is deliberately not `Clone`). Used to reuse prompted
    /// credentials on reconnect; every copy is zeroized on drop.
    pub fn duplicate(&self) -> Self {
        Self {
            username: self.username.clone(),
            domain: self.domain.clone(),
            password: self
                .password
                .as_ref()
                .map(|p| SecretString::new(p.expose().clone())),
        }
    }
}

/// Whether a password the user typed at a prompt is written to the vault.
/// (A per-prompt "remember" choice needs a flag on `PromptResponse::Credentials`: FFI phase.)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SavePolicy {
    #[default]
    Never,
    WhenPrompted,
}

/// Lazy, per-attempt access to the credentials of one session. Cheap to clone.
///
/// What a prompt returned is cached for the whole session (across reconnect attempts) as long as
/// the profile's host, port and user stay the same; [`Self::forget`] drops the cache after the
/// server rejected the credentials.
#[derive(Clone)]
pub struct CredentialSource {
    resolver: Arc<CredentialResolver>,
    prompts: SessionPrompts,
    profile: Profile,
    cache: Arc<Mutex<Option<(Profile, ResolvedCredentials)>>>,
}

impl fmt::Debug for CredentialSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialSource")
            .field("username", &self.profile.username)
            .finish_non_exhaustive()
    }
}

/// Per-session cache shared by the [`CredentialSource`]s of successive attempts.
pub(crate) type CredentialCache = Arc<Mutex<Option<(Profile, ResolvedCredentials)>>>;

impl CredentialSource {
    pub(crate) fn new(
        resolver: Arc<CredentialResolver>,
        prompts: SessionPrompts,
        profile: Profile,
        cache: CredentialCache,
    ) -> Self {
        Self {
            resolver,
            prompts,
            profile,
            cache,
        }
    }

    /// The user name configured in the profile (no vault access, no prompt).
    pub fn username(&self) -> &str {
        &self.profile.username
    }

    fn cached(&self) -> Option<ResolvedCredentials> {
        let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        let (p, creds) = cache.as_ref()?;
        let same = (p.host.as_str(), p.port, p.username.as_str())
            == (
                self.profile.host.as_str(),
                self.profile.port,
                self.profile.username.as_str(),
            );
        same.then(|| creds.duplicate())
    }

    /// Vault entry bound to the profile's current endpoint, else a prompt. Call only after the
    /// trust check, and only when the negotiated security sends a secret.
    pub async fn resolve(&self) -> Result<ResolvedCredentials, SessionError> {
        if let Some(creds) = self.cached() {
            return Ok(creds);
        }
        let creds = self.resolver.resolve(&self.prompts, &self.profile).await?;
        *self.cache.lock().unwrap_or_else(PoisonError::into_inner) =
            Some((self.profile.clone(), creds.duplicate()));
        Ok(creds)
    }

    /// Drops the cached credentials (the server rejected them): the next attempt resolves again.
    pub fn forget(&self) {
        *self.cache.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

pub struct CredentialResolver {
    secrets: Arc<dyn SecretStore>,
    save: SavePolicy,
    /// `SessionManagerConfig::inline_blocking` (paused-clock tests only).
    inline_blocking: bool,
}

impl fmt::Debug for CredentialResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialResolver")
            .field("save", &self.save)
            .finish_non_exhaustive()
    }
}

/// Which vault field the profile uses and whether a missing secret is worth a prompt.
fn secret_plan(profile: &Profile) -> (Option<SecretField>, bool) {
    if profile.protocol != Protocol::Ssh {
        return (Some(SecretField::Password), true);
    }
    match profile
        .ssh
        .as_ref()
        .map(|s| s.auth_method)
        .unwrap_or_default()
    {
        SshAuthMethod::Password => (Some(SecretField::Password), true),
        // An unencrypted key needs no passphrase: the connector asks if the key is encrypted.
        SshAuthMethod::Key => (Some(SecretField::Passphrase), false),
        SshAuthMethod::Agent => (None, false),
    }
}

impl CredentialResolver {
    pub fn new(secrets: Arc<dyn SecretStore>, save: SavePolicy) -> Self {
        Self {
            secrets,
            save,
            inline_blocking: false,
        }
    }

    /// Runs vault calls inline (paused-clock tests only; see `session::blocking`).
    pub(crate) fn with_inline_blocking(mut self, inline: bool) -> Self {
        self.inline_blocking = inline;
        self
    }

    pub async fn resolve(
        &self,
        prompts: &SessionPrompts,
        profile: &Profile,
    ) -> Result<ResolvedCredentials, SessionError> {
        let (field, prompt_if_missing) = secret_plan(profile);
        let mut resolved = ResolvedCredentials {
            username: profile.username.clone(),
            domain: None,
            password: None,
        };
        let Some(field) = field else {
            return Ok(resolved);
        };
        let binding = HostBinding::new(&profile.host, profile.port, &profile.username);
        let key = SecretKey::new(&profile.id.to_string(), field, &binding)
            .map_err(SessionError::internal)?;

        // Vault calls (Credential Manager) run on the blocking pool, never on a runtime worker.
        let (found, stale) = {
            let (secrets, key) = (Arc::clone(&self.secrets), key.clone());
            off_thread(self.inline_blocking, move || {
                let found = secrets.get(&key).map_err(SessionError::internal)?;
                if found.is_some() || !prompt_if_missing {
                    return Ok((found, false));
                }
                let stale = secrets
                    .list_for_profile(key.profile_id())
                    .map_err(SessionError::internal)?
                    .iter()
                    .any(|k| k.field() == field);
                Ok::<_, SessionError>((found, stale))
            })
            .await??
        };
        resolved.password = found;
        if resolved.password.is_some() || !prompt_if_missing {
            return Ok(resolved);
        }

        let reason = if stale {
            CredentialsReason::BindingChanged
        } else {
            CredentialsReason::Missing
        };
        let mut fields = vec![CredentialField::Password];
        if profile.protocol == Protocol::Rdp {
            fields.push(CredentialField::Domain);
        }
        let answer = prompts
            .ask(Prompt::Credentials(CredentialsPrompt {
                username: profile.username.clone(),
                fields,
                reason,
            }))
            .await?;
        let PromptResponse::Credentials {
            username,
            password,
            domain,
            save,
        } = answer
        else {
            return Err(SessionError::new(
                DisconnectCode::UserRequested,
                "credentials prompt declined",
            ));
        };

        // Saved only under the profile's own user: the binding must match the next lookup.
        if (save || self.save == SavePolicy::WhenPrompted)
            && username == profile.username
            && let Some(secret) = &password
        {
            let (secrets, key, secret) = (
                Arc::clone(&self.secrets),
                key.clone(),
                SecretString::new(secret.expose().clone()),
            );
            match off_thread(self.inline_blocking, move || {
                secrets.save_bound(&key, &secret)
            })
            .await
            {
                Ok(Ok(())) => {}
                // The new secret is stored; only removing an old binding failed (retried later).
                Ok(Err(redesk_secrets::SecretError::StaleCleanupFailed)) => {
                    tracing::warn!(
                        "credential saved, but a stale vault entry could not be removed"
                    );
                }
                Ok(Err(e)) => tracing::warn!(error = %e, "could not save the entered credential"),
                Err(e) => {
                    tracing::warn!(error = %e.detail, "could not save the entered credential")
                }
            }
        }
        Ok(ResolvedCredentials {
            username,
            domain,
            password,
        })
    }
}
