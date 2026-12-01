//! Answering prompts. Non-blocking: answers are handed to the waiting session task in memory.

use std::sync::Arc;

use redesk_core::RedeskError;
use redesk_core::ids::{PromptId, SessionId};
use redesk_core::prompt::{Prompt, PromptResponse};

use crate::composition_root::CoreShared;
use crate::errors::CoreError;
use crate::prompt_types::{
    FfiPromptResponse, credentials_response, keyboard_interactive_response, passphrase_response,
};

/// Answers for `PromptRaised` events.
#[derive(Debug, uniffi::Object)]
pub struct PromptApi {
    shared: Arc<CoreShared>,
}

impl PromptApi {
    pub(crate) fn new(shared: Arc<CoreShared>) -> Arc<Self> {
        Arc::new(Self { shared })
    }
}

/// Secrets are method parameters here, never fields of an FFI record: generated C# records print
/// every field in `ToString` (logs, exception messages, debugger tooltips).
#[uniffi::export]
impl PromptApi {
    /// Non-blocking. Answers prompt `prompt_id` of `session` with a secret-free answer (trust
    /// decision, message acknowledgement, or declined).
    ///
    /// Errors (the prompt stays pending unless it no longer exists): `NotFound` for an unknown or
    /// already answered/closed prompt, `InvalidInput` for a prompt of another session or an
    /// answer of the wrong kind.
    pub fn respond(
        &self,
        session: u64,
        prompt_id: u64,
        response: FfiPromptResponse,
    ) -> Result<(), CoreError> {
        self.answer(session, prompt_id, |pending| response.into_domain(pending))
    }

    /// Non-blocking. Answers a credentials prompt. `password` and `domain` are optional (the
    /// prompt says which fields it asked for); `save` stores the password in the vault, bound to
    /// the profile's host/port/user. The password moves into a zeroizing buffer at once and is
    /// never logged. Errors as for `respond`, plus `InvalidInput` for oversized values.
    pub fn respond_credentials(
        &self,
        session: u64,
        prompt_id: u64,
        username: String,
        password: Option<String>,
        domain: Option<String>,
        save: bool,
    ) -> Result<(), CoreError> {
        self.answer(session, prompt_id, |_| {
            credentials_response(username, password, domain, save)
        })
    }

    /// Non-blocking. Answers a key-passphrase prompt. Errors as for `respond_credentials`.
    pub fn respond_passphrase(
        &self,
        session: u64,
        prompt_id: u64,
        passphrase: String,
    ) -> Result<(), CoreError> {
        self.answer(session, prompt_id, |_| passphrase_response(passphrase))
    }

    /// Non-blocking. Answers a keyboard-interactive prompt: one answer per item, in order (the
    /// wrong count is `InvalidInput`). Errors as for `respond_credentials`.
    pub fn respond_keyboard_interactive(
        &self,
        session: u64,
        prompt_id: u64,
        answers: Vec<String>,
    ) -> Result<(), CoreError> {
        self.answer(session, prompt_id, |_| {
            keyboard_interactive_response(answers)
        })
    }

    /// Prompts waiting for an answer.
    pub fn pending_count(&self) -> u64 {
        self.shared.manager.prompts().pending_count() as u64
    }
}

impl PromptApi {
    /// Looks up the pending prompt, converts the answer and hands it to the waiting session.
    fn answer(
        &self,
        session: u64,
        prompt_id: u64,
        convert: impl FnOnce(&Prompt) -> Result<PromptResponse, RedeskError>,
    ) -> Result<(), CoreError> {
        let prompt_id = PromptId::from_raw(prompt_id);
        let pending = self
            .shared
            .stash
            .get(prompt_id)
            .ok_or_else(|| RedeskError::not_found(format!("prompt {prompt_id}")))?;
        let domain = convert(&pending)?;
        self.shared
            .manager
            .prompts()
            .respond(prompt_id, SessionId::from_raw(session), domain)?;
        self.shared.stash.remove(prompt_id);
        Ok(())
    }
}
