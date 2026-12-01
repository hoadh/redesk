//! Typed prompts raised by sessions and the typed answers coming back.
//!
//! Prompts carry no secrets (so they are `Clone` + `Debug`). Answers that may hold secrets use
//! [`SecretString`], which never prints its content. Text that originates from a server is a
//! [`ServerText`] and must be rendered with its label.

use redesk_secrets::SecretString;

use super::server_text::ServerText;
use crate::trust::{Fingerprint, TrustDecision, TrustEndpoint, UserChoice};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialField {
    Password,
    Domain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialsReason {
    /// No saved credentials.
    Missing,
    /// The server rejected the previous attempt.
    Rejected,
    /// A saved secret exists but belongs to another host/port/user binding.
    BindingChanged,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialsPrompt {
    pub username: String,
    pub fields: Vec<CredentialField>,
    pub reason: CredentialsReason,
}

/// One-time confirmation for a never-seen host with a valid certificate chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirstConnectPrompt {
    pub endpoint: TrustEndpoint,
    pub fingerprint: Fingerprint,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyboardInteractiveItem {
    pub text: ServerText,
    /// Whether the answer may be shown while typing.
    pub echo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyboardInteractivePrompt {
    pub instructions: ServerText,
    pub prompts: Vec<KeyboardInteractiveItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prompt {
    Credentials(CredentialsPrompt),
    /// `Unknown`, `Changed` or `Downgrade` decision; the UI renders the decision's fields.
    Trust(TrustDecision),
    ConfirmFirstConnect(FirstConnectPrompt),
    KeyboardInteractive(KeyboardInteractivePrompt),
    /// `key_label` is a local file label chosen by the user, not server text.
    Passphrase {
        key_label: String,
    },
    Message(ServerText),
}

/// Shape of the answer a prompt accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseKind {
    Credentials,
    Trust,
    KeyboardInteractive,
    Passphrase,
    Ack,
}

impl Prompt {
    /// Prompt for a decision; `None` for `Trusted` (nothing to ask).
    pub fn from_decision(decision: TrustDecision) -> Option<Self> {
        match decision {
            TrustDecision::Trusted => None,
            TrustDecision::ConfirmFirstConnect {
                endpoint,
                fingerprint,
            } => Some(Self::ConfirmFirstConnect(FirstConnectPrompt {
                endpoint,
                fingerprint,
            })),
            other => Some(Self::Trust(other)),
        }
    }

    pub fn expected_response(&self) -> ResponseKind {
        match self {
            Self::Credentials(_) => ResponseKind::Credentials,
            Self::Trust(_) | Self::ConfirmFirstConnect(_) => ResponseKind::Trust,
            Self::KeyboardInteractive(_) => ResponseKind::KeyboardInteractive,
            Self::Passphrase { .. } => ResponseKind::Passphrase,
            Self::Message(_) => ResponseKind::Ack,
        }
    }
}

/// Answer to a prompt. No `Clone`, no `PartialEq` (secrets).
#[derive(Debug)]
pub enum PromptResponse {
    Credentials {
        username: String,
        password: Option<SecretString>,
        domain: Option<String>,
        /// The user ticked "save password": store it, bound to the profile's host/port/user.
        save: bool,
    },
    /// Answer to `Trust` and `ConfirmFirstConnect`; feed it to `trust::resolve`.
    Trust(UserChoice),
    /// One answer per prompt item, in order.
    KeyboardInteractive(Vec<SecretString>),
    Passphrase(SecretString),
    /// Message dismissed.
    Ack,
    /// The user closed the dialog. Valid for every prompt kind.
    Declined,
}

impl PromptResponse {
    /// `None` for [`Self::Declined`], which fits every prompt.
    pub fn kind(&self) -> Option<ResponseKind> {
        match self {
            Self::Credentials { .. } => Some(ResponseKind::Credentials),
            Self::Trust(_) => Some(ResponseKind::Trust),
            Self::KeyboardInteractive(_) => Some(ResponseKind::KeyboardInteractive),
            Self::Passphrase(_) => Some(ResponseKind::Passphrase),
            Self::Ack => Some(ResponseKind::Ack),
            Self::Declined => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_debug_never_prints_secrets() {
        let r = PromptResponse::Credentials {
            username: "alice".into(),
            password: Some(SecretString::from("CANARY-pw".to_owned())),
            domain: None,
            save: false,
        };
        let k =
            PromptResponse::KeyboardInteractive(vec![SecretString::from("CANARY-otp".to_owned())]);
        assert!(!format!("{r:?} {k:?}").contains("CANARY"));
    }

    #[test]
    fn trusted_decision_raises_no_prompt() {
        assert!(Prompt::from_decision(TrustDecision::Trusted).is_none());
    }
}
