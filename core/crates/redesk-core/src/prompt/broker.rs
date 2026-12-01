//! Prompt broker: sessions `ask`, the UI `respond`s, both sides validated.
//!
//! * A prompt is announced through a [`PromptSink`] (the FFI layer forwards it to the UI through
//!   the event bus' critical lane; the broker does not know the bus).
//! * `respond` must match prompt id, owning session and answer kind. A wrong session, kind or
//!   answer shape is rejected and the prompt stays pending, so a confused or hostile caller cannot
//!   answer (or cancel) another session's prompt.
//! * Cancellation: `cancel_session` fails all of its prompts with `Cancelled`; dropping the `ask`
//!   future (task abort, `select!`, timeout) removes the pending entry. Both notify
//!   [`PromptSink::prompt_closed`] so the UI can dismiss the dialog.
//!
//! Each pending prompt is a `tokio::sync::oneshot`; the map lock is never held across an await
//! or a sink call.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::oneshot;

use super::types::{Prompt, PromptResponse, ResponseKind};
use crate::error::{RedeskError, Result};
use crate::ids::{PromptId, SessionId};

/// A prompt as announced to the UI.
#[derive(Debug, Clone)]
pub struct PromptRequest {
    pub id: PromptId,
    pub session: SessionId,
    pub prompt: Prompt,
}

/// Receives prompt lifecycle notifications. Must not block (called from session tasks).
pub trait PromptSink: Send + Sync {
    fn prompt_raised(&self, request: PromptRequest);
    /// The prompt ended without an answer (cancelled, timed out, ask future dropped).
    fn prompt_closed(&self, _session: SessionId, _id: PromptId) {}
}

impl<F: Fn(PromptRequest) + Send + Sync> PromptSink for F {
    fn prompt_raised(&self, request: PromptRequest) {
        self(request);
    }
}

struct Pending {
    session: SessionId,
    expect: ResponseKind,
    /// Required answer count for keyboard-interactive prompts.
    answer_count: Option<usize>,
    tx: oneshot::Sender<Result<PromptResponse>>,
}

struct Inner {
    pending: Mutex<HashMap<PromptId, Pending>>,
    sink: Arc<dyn PromptSink>,
}

impl Inner {
    fn map(&self) -> MutexGuard<'_, HashMap<PromptId, Pending>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Clone)]
pub struct PromptBroker {
    inner: Arc<Inner>,
}

impl fmt::Debug for PromptBroker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PromptBroker")
            .field("pending", &self.pending_count())
            .finish_non_exhaustive()
    }
}

/// Removes the pending entry when the `ask` future ends or is dropped.
struct PendingGuard {
    inner: Arc<Inner>,
    id: PromptId,
    session: SessionId,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        let removed = self.inner.map().remove(&self.id).is_some();
        if removed {
            self.inner.sink.prompt_closed(self.session, self.id);
        }
    }
}

impl PromptBroker {
    pub fn new(sink: Arc<dyn PromptSink>) -> Self {
        Self {
            inner: Arc::new(Inner {
                pending: Mutex::new(HashMap::new()),
                sink,
            }),
        }
    }

    pub fn pending_count(&self) -> usize {
        self.inner.map().len()
    }

    /// Raises `prompt` for `session` and waits for the answer. Fails with `Cancelled` when the
    /// session is cancelled. Dropping the returned future withdraws the prompt.
    pub async fn ask(&self, session: SessionId, prompt: Prompt) -> Result<PromptResponse> {
        let id = PromptId::next();
        let (tx, rx) = oneshot::channel();
        let answer_count = match &prompt {
            Prompt::KeyboardInteractive(k) => Some(k.prompts.len()),
            _ => None,
        };
        self.inner.map().insert(
            id,
            Pending {
                session,
                expect: prompt.expected_response(),
                answer_count,
                tx,
            },
        );
        let _guard = PendingGuard {
            inner: Arc::clone(&self.inner),
            id,
            session,
        };
        self.inner.sink.prompt_raised(PromptRequest {
            id,
            session,
            prompt,
        });
        rx.await.unwrap_or(Err(RedeskError::Cancelled))
    }

    /// Like [`Self::ask`], but gives up after `timeout` with `Timeout`.
    pub async fn ask_timeout(
        &self,
        session: SessionId,
        prompt: Prompt,
        timeout: Duration,
    ) -> Result<PromptResponse> {
        tokio::time::timeout(timeout, self.ask(session, prompt))
            .await
            .unwrap_or(Err(RedeskError::Timeout))
    }

    /// Delivers the user's answer. Unknown id: `NotFound`. Wrong session, wrong kind or wrong
    /// answer count: `InvalidInput`, and the prompt stays pending.
    pub fn respond(
        &self,
        id: PromptId,
        session: SessionId,
        response: PromptResponse,
    ) -> Result<()> {
        let pending = {
            let mut map = self.inner.map();
            let entry = map
                .get(&id)
                .ok_or_else(|| RedeskError::not_found(format!("prompt {id}")))?;
            if entry.session != session {
                return Err(RedeskError::invalid(
                    "session",
                    "prompt belongs to another session",
                ));
            }
            if response.kind().is_some_and(|k| k != entry.expect) {
                return Err(RedeskError::invalid(
                    "response",
                    "wrong answer type for this prompt",
                ));
            }
            if let (PromptResponse::KeyboardInteractive(answers), Some(n)) =
                (&response, entry.answer_count)
                && answers.len() != n
            {
                return Err(RedeskError::invalid("response", "wrong number of answers"));
            }
            map.remove(&id)
        };
        // `ask` may have been dropped between validation and here; then nobody is waiting.
        pending
            .ok_or_else(|| RedeskError::not_found(format!("prompt {id}")))?
            .tx
            .send(Ok(response))
            .map_err(|_| RedeskError::not_found(format!("prompt {id}")))
    }

    /// Cancels every pending prompt of `session`; returns how many were cancelled.
    pub fn cancel_session(&self, session: SessionId) -> usize {
        let cancelled: Vec<(PromptId, Pending)> = {
            let mut map = self.inner.map();
            let ids: Vec<PromptId> = map
                .iter()
                .filter(|(_, p)| p.session == session)
                .map(|(id, _)| *id)
                .collect();
            ids.into_iter()
                .filter_map(|id| map.remove(&id).map(|p| (id, p)))
                .collect()
        };
        let count = cancelled.len();
        for (id, pending) in cancelled {
            // A failed send means the ask future is already gone.
            let _ = pending.tx.send(Err(RedeskError::Cancelled));
            self.inner.sink.prompt_closed(session, id);
        }
        count
    }
}
