//! Prompts raised by sessions and the answers coming back.
//!
//! Prompts carry no secrets. Answers that do (password, passphrase, keyboard-interactive) cross
//! the seam **inbound only and never inside a record or enum**: they are plain method parameters
//! of `PromptApi` (`respond_credentials`, ...), because generated C# records print every field in
//! `ToString`. The converters below move them into `SecretString`s (zeroized on drop).
//! [`FfiPromptResponse`] holds only the secret-free answers.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use redesk_core::RedeskError;
use redesk_core::ids::PromptId;
use redesk_core::prompt::{CredentialField, CredentialsReason, Prompt, PromptResponse};
use redesk_core::trust::{ChainValidation, TrustDecision, TrustEndpoint, UserChoice};
use redesk_secrets::SecretString;

use crate::common_types::{FfiFingerprint, FfiSecurityLevel, FfiServerText, FfiTrustEndpoint};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiCredentialField {
    Password,
    Domain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiCredentialsReason {
    /// No saved credentials.
    Missing,
    /// The server rejected the previous attempt.
    Rejected,
    /// A saved secret belongs to another host/port/user: it was not sent.
    BindingChanged,
}

/// What kind of trust problem a [`FfiTrustDecisionInfo`] describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiTrustKind {
    /// Unpinned certificate that does not chain to a trusted root: accept to pin it.
    Unknown,
    /// The pinned fingerprint changed. Blocks; only `Replace` continues.
    Changed,
    /// Weaker security than before. Blocks; only `Replace` continues.
    Downgrade,
}

/// Everything the trust dialog shows. Which optional fields are set depends on `kind`:
/// `Unknown`: `fingerprint`, `chain_valid`; `Changed`: `old_fingerprint` + `fingerprint` (the
/// new one); `Downgrade`: `stored_security` + `negotiated_security`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiTrustDecisionInfo {
    pub kind: FfiTrustKind,
    pub endpoint: FfiTrustEndpoint,
    pub fingerprint: Option<FfiFingerprint>,
    pub old_fingerprint: Option<FfiFingerprint>,
    /// `Some(false)`: the chain did not validate against the Windows root store. `None`: not
    /// checked (SSH) or not applicable.
    pub chain_valid: Option<bool>,
    pub stored_security: Option<FfiSecurityLevel>,
    pub negotiated_security: Option<FfiSecurityLevel>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiKeyboardInteractiveItem {
    pub text: FfiServerText,
    /// Whether the answer may be shown while typing.
    pub echo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiPrompt {
    Credentials {
        /// Target the answer is for (the profile's host and port, app text; empty / 0 when the
        /// session is unknown). Show it: with several sessions connecting, the user must see which
        /// server asks.
        host: String,
        port: u16,
        username: String,
        fields: Vec<FfiCredentialField>,
        reason: FfiCredentialsReason,
    },
    Trust {
        decision: FfiTrustDecisionInfo,
    },
    /// One-time confirmation for a never-seen host with a valid certificate chain.
    ConfirmFirstConnect {
        endpoint: FfiTrustEndpoint,
        fingerprint: FfiFingerprint,
    },
    KeyboardInteractive {
        instructions: FfiServerText,
        items: Vec<FfiKeyboardInteractiveItem>,
    },
    /// `key_label` is a local file label chosen by the user, not server text.
    Passphrase {
        key_label: String,
    },
    Message {
        text: FfiServerText,
    },
}

/// Converts a prompt for the UI. `None` for `Trusted` decisions (nothing to ask; never raised).
/// `endpoint`: host and port of the session's profile, for prompts that do not carry their own.
pub fn prompt_to_ffi(prompt: &Prompt, endpoint: Option<(String, u16)>) -> Option<FfiPrompt> {
    Some(match prompt {
        Prompt::Credentials(c) => FfiPrompt::Credentials {
            host: endpoint.clone().map(|(h, _)| h).unwrap_or_default(),
            port: endpoint.map_or(0, |(_, p)| p),
            username: c.username.clone(),
            fields: c
                .fields
                .iter()
                .map(|f| match f {
                    CredentialField::Password => FfiCredentialField::Password,
                    CredentialField::Domain => FfiCredentialField::Domain,
                })
                .collect(),
            reason: match c.reason {
                CredentialsReason::Missing => FfiCredentialsReason::Missing,
                CredentialsReason::Rejected => FfiCredentialsReason::Rejected,
                CredentialsReason::BindingChanged => FfiCredentialsReason::BindingChanged,
            },
        },
        Prompt::Trust(decision) => return trust_prompt(decision),
        Prompt::ConfirmFirstConnect(p) => FfiPrompt::ConfirmFirstConnect {
            endpoint: (&p.endpoint).into(),
            fingerprint: (&p.fingerprint).into(),
        },
        Prompt::KeyboardInteractive(k) => FfiPrompt::KeyboardInteractive {
            instructions: (&k.instructions).into(),
            items: k
                .prompts
                .iter()
                .map(|i| FfiKeyboardInteractiveItem {
                    text: (&i.text).into(),
                    echo: i.echo,
                })
                .collect(),
        },
        Prompt::Passphrase { key_label } => FfiPrompt::Passphrase {
            key_label: key_label.clone(),
        },
        Prompt::Message(text) => FfiPrompt::Message { text: text.into() },
    })
}

fn trust_prompt(decision: &TrustDecision) -> Option<FfiPrompt> {
    let info = |kind, endpoint: &TrustEndpoint| FfiTrustDecisionInfo {
        kind,
        endpoint: endpoint.into(),
        fingerprint: None,
        old_fingerprint: None,
        chain_valid: None,
        stored_security: None,
        negotiated_security: None,
    };
    Some(match decision {
        TrustDecision::Trusted => return None,
        TrustDecision::ConfirmFirstConnect {
            endpoint,
            fingerprint,
        } => FfiPrompt::ConfirmFirstConnect {
            endpoint: endpoint.into(),
            fingerprint: fingerprint.into(),
        },
        TrustDecision::Unknown {
            endpoint,
            fingerprint,
            chain,
        } => FfiPrompt::Trust {
            decision: FfiTrustDecisionInfo {
                fingerprint: Some(fingerprint.into()),
                chain_valid: match chain {
                    ChainValidation::Valid => Some(true),
                    ChainValidation::Invalid(_) => Some(false),
                    ChainValidation::NotChecked => None,
                },
                ..info(FfiTrustKind::Unknown, endpoint)
            },
        },
        TrustDecision::Changed {
            endpoint, old, new, ..
        } => FfiPrompt::Trust {
            decision: FfiTrustDecisionInfo {
                fingerprint: Some(new.into()),
                old_fingerprint: Some(old.into()),
                ..info(FfiTrustKind::Changed, endpoint)
            },
        },
        TrustDecision::Downgrade {
            endpoint,
            stored,
            negotiated,
            ..
        } => FfiPrompt::Trust {
            decision: FfiTrustDecisionInfo {
                stored_security: Some(stored.into()),
                negotiated_security: Some(negotiated.into()),
                ..info(FfiTrustKind::Downgrade, endpoint)
            },
        },
    })
}

/// What the user chose in a trust dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiTrustChoice {
    /// Confirm first connect / pin an unknown certificate. Cannot replace a pin.
    Accept,
    /// Deliberate second step for `Changed` / `Downgrade`.
    Replace,
    Reject,
}

/// Secret-free answer to a prompt. Answers carrying secrets have their own `PromptApi` methods
/// (no secret may be a field of an FFI record or enum).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiPromptResponse {
    Trust {
        choice: FfiTrustChoice,
    },
    /// Message dismissed.
    Ack,
    /// The user closed the dialog. Valid for every prompt kind; ends the connect attempt.
    Declined,
}

const MAX_NAME_CHARS: usize = 256;
const MAX_SECRET_CHARS: usize = 4096;

fn check_len(field: &str, value: &str, max: usize) -> Result<(), RedeskError> {
    if value.chars().count() > max {
        return Err(RedeskError::invalid(
            field,
            format!("longer than {max} characters"),
        ));
    }
    Ok(())
}

/// Credentials answer. The password moves straight into a zeroizing buffer.
pub fn credentials_response(
    username: String,
    password: Option<String>,
    domain: Option<String>,
    save: bool,
) -> Result<PromptResponse, RedeskError> {
    check_len("username", &username, MAX_NAME_CHARS)?;
    if let Some(d) = &domain {
        check_len("domain", d, MAX_NAME_CHARS)?;
    }
    if let Some(p) = &password {
        check_len("password", p, MAX_SECRET_CHARS)?;
    }
    Ok(PromptResponse::Credentials {
        username,
        password: password.map(SecretString::from),
        domain,
        save,
    })
}

/// Key passphrase answer.
pub fn passphrase_response(passphrase: String) -> Result<PromptResponse, RedeskError> {
    check_len("passphrase", &passphrase, MAX_SECRET_CHARS)?;
    Ok(PromptResponse::Passphrase(SecretString::from(passphrase)))
}

/// Keyboard-interactive answers, one per prompt item, in order.
pub fn keyboard_interactive_response(answers: Vec<String>) -> Result<PromptResponse, RedeskError> {
    for a in &answers {
        check_len("answers", a, MAX_SECRET_CHARS)?;
    }
    Ok(PromptResponse::KeyboardInteractive(
        answers.into_iter().map(SecretString::from).collect(),
    ))
}

impl FfiPromptResponse {
    /// Validates and converts the answer.
    /// `pending` is the prompt being answered (needed for the trust `Replace` token).
    pub fn into_domain(self, pending: &Prompt) -> Result<PromptResponse, RedeskError> {
        Ok(match self {
            Self::Trust { choice } => PromptResponse::Trust(match choice {
                FfiTrustChoice::Accept => {
                    // The core would end the session on this; refuse early and keep the prompt.
                    if matches!(
                        pending,
                        Prompt::Trust(
                            TrustDecision::Changed { .. } | TrustDecision::Downgrade { .. }
                        )
                    ) {
                        return Err(RedeskError::invalid(
                            "choice",
                            "a changed key or downgrade needs an explicit replace",
                        ));
                    }
                    UserChoice::Accept
                }
                FfiTrustChoice::Reject => UserChoice::Reject,
                FfiTrustChoice::Replace => match pending {
                    Prompt::Trust(
                        TrustDecision::Changed { token, .. }
                        | TrustDecision::Downgrade { token, .. },
                    ) => UserChoice::Replace(token.clone()),
                    _ => {
                        return Err(RedeskError::invalid(
                            "choice",
                            "nothing to replace for this prompt",
                        ));
                    }
                },
            }),
            Self::Ack => PromptResponse::Ack,
            Self::Declined => PromptResponse::Declined,
        })
    }
}

/// Keeps raised prompts until they are answered or closed. The `Replace` token of a trust
/// decision never crosses the seam; the answer path looks it up here by prompt id.
#[derive(Debug, Default)]
pub struct PromptStash(Mutex<HashMap<PromptId, Prompt>>);

impl PromptStash {
    fn map(&self) -> std::sync::MutexGuard<'_, HashMap<PromptId, Prompt>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn insert(&self, id: PromptId, prompt: Prompt) {
        self.map().insert(id, prompt);
    }

    pub fn get(&self, id: PromptId) -> Option<Prompt> {
        self.map().get(&id).cloned()
    }

    pub fn remove(&self, id: PromptId) {
        self.map().remove(&id);
    }

    pub fn len(&self) -> usize {
        self.map().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use redesk_core::profile::Protocol;
    use redesk_core::prompt::{CredentialsPrompt, ResponseKind};
    use redesk_core::trust::Fingerprint;

    fn message_prompt(raw: &str) -> Prompt {
        Prompt::Message(redesk_core::prompt::ServerText::sanitize(raw))
    }

    fn creds_prompt() -> Prompt {
        Prompt::Credentials(CredentialsPrompt {
            username: "alice".into(),
            fields: vec![CredentialField::Password, CredentialField::Domain],
            reason: CredentialsReason::BindingChanged,
        })
    }

    #[test]
    fn credentials_prompt_converts() {
        let FfiPrompt::Credentials {
            host,
            port,
            username,
            fields,
            reason,
        } = prompt_to_ffi(&creds_prompt(), Some(("srv.example".into(), 3389))).unwrap()
        else {
            panic!("wrong prompt");
        };
        assert_eq!((host.as_str(), port), ("srv.example", 3389));
        assert_eq!(username, "alice");
        assert_eq!(fields.len(), 2);
        assert_eq!(reason, FfiCredentialsReason::BindingChanged);
    }

    #[test]
    fn credentials_answer_converts_with_save_flag_and_checks_lengths() {
        let ok = credentials_response("alice".into(), Some("pw".into()), None, true).unwrap();
        assert_eq!(ok.kind(), Some(ResponseKind::Credentials));
        let PromptResponse::Credentials { save, password, .. } = ok else {
            panic!("wrong response");
        };
        assert!(save);
        assert_eq!(password.unwrap().expose(), "pw");

        assert!(credentials_response("u".repeat(MAX_NAME_CHARS + 1), None, None, false).is_err());
        assert!(
            credentials_response(
                "a".into(),
                Some("p".repeat(MAX_SECRET_CHARS + 1)),
                None,
                false
            )
            .is_err()
        );
    }

    #[test]
    fn secret_answers_are_zeroizing_and_redacted_in_debug() {
        let p = passphrase_response("CANARY-pp".into()).unwrap();
        let k = keyboard_interactive_response(vec!["CANARY-otp".into()]).unwrap();
        let c = credentials_response("alice".into(), Some("CANARY-pw".into()), None, true).unwrap();
        let text = format!("{p:?} {k:?} {c:?}");
        assert!(!text.contains("CANARY"), "{text}");
        assert!(keyboard_interactive_response(vec!["x".repeat(MAX_SECRET_CHARS + 1)]).is_err());
        assert!(passphrase_response("x".repeat(MAX_SECRET_CHARS + 1)).is_err());
    }

    #[test]
    fn replace_needs_a_blocking_trust_prompt() {
        let ep = TrustEndpoint::new(Protocol::Rdp, "h", 3389);
        let unknown = Prompt::Trust(TrustDecision::Unknown {
            endpoint: ep.clone(),
            fingerprint: Fingerprint::of_der(b"a"),
            chain: ChainValidation::Invalid("self signed".into()),
        });
        let info = prompt_to_ffi(&unknown, None).unwrap();
        let FfiPrompt::Trust { decision } = info else {
            panic!("wrong prompt");
        };
        assert_eq!(decision.kind, FfiTrustKind::Unknown);
        assert_eq!(decision.chain_valid, Some(false));
        let replace = FfiPromptResponse::Trust {
            choice: FfiTrustChoice::Replace,
        };
        assert!(replace.into_domain(&unknown).is_err());
        let accept = FfiPromptResponse::Trust {
            choice: FfiTrustChoice::Accept,
        };
        assert!(accept.into_domain(&unknown).is_ok());
    }

    #[test]
    fn stash_round_trip() {
        let stash = PromptStash::default();
        let id = PromptId::next();
        stash.insert(id, message_prompt("hi"));
        assert!(stash.get(id).is_some());
        stash.remove(id);
        assert!(stash.is_empty());
    }
}
