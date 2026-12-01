//! Routes prompt lifecycle notifications of the shared `PromptBroker` to the critical lane of the
//! session that owns the prompt.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::session_core::BusPublisher;
use crate::events::Critical;
use crate::ids::{PromptId, SessionId};
use crate::prompt::{PromptRequest, PromptSink};

#[derive(Default)]
pub(crate) struct PromptRouter {
    sessions: Mutex<HashMap<SessionId, BusPublisher>>,
}

impl PromptRouter {
    fn map(&self) -> MutexGuard<'_, HashMap<SessionId, BusPublisher>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn insert(&self, session: SessionId, publisher: BusPublisher) {
        self.map().insert(session, publisher);
    }

    pub(crate) fn remove(&self, session: SessionId) {
        self.map().remove(&session);
    }

    fn send(&self, session: SessionId, event: Critical) {
        let publisher = self.map().get(&session).cloned();
        if let Some(publisher) = publisher
            && publisher.send_critical(event).is_err()
        {
            tracing::debug!(%session, "prompt event skipped: bus closed");
        }
    }
}

impl PromptSink for PromptRouter {
    fn prompt_raised(&self, request: PromptRequest) {
        self.send(request.session, Critical::PromptRaised(request));
    }

    fn prompt_closed(&self, session: SessionId, id: PromptId) {
        self.send(session, Critical::PromptClosed(id));
    }
}
