//! The async trust check a connector runs after the TLS handshake (or SSH key exchange) and
//! before it sends any credential.
//!
//! Flow of [`TrustHook::check`]: `decide` against the stored pin / first-connect / security
//! memory; `Trusted` returns at once; anything else raises a prompt on the session's critical
//! lane and awaits the user (`Changed` and `Downgrade` additionally emit `TrustBlocked` first
//! and need the explicit two-step `Replace` choice); the choice goes through `resolve` and the
//! resulting store update is applied before `Proceed` is returned. Every other path, including a
//! declined or malformed answer, is `Abort`: fail closed.
//!
//! The strongest-security memory is only raised by [`TrustHook::commit_security`]: by
//! [`TrustHook::check`] as soon as a certificate passed (an accepted certificate proves the host
//! speaks that level, even if the login then fails), and by the driver once the connection is
//! established (covers certificate-less levels). Never for a rejected or unanswered decision.
//! Every store access runs on the blocking pool (the store fsyncs under a lock).

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use super::blocking::off_thread;
use super::connect_context::SessionPrompts;
use super::session_core::SessionCore;
use super::state::{DisconnectCode, SessionError, SessionState};
use crate::events::{Critical, TrustBlockKind};
use crate::prompt::{Prompt, PromptResponse};
use crate::trust::{
    ChainValidation, Fingerprint, Resolution, SecurityLevel, TrustDecision, TrustEndpoint,
    TrustInput, TrustStore, UserChoice, decide, decide_security_only, resolve,
};

/// What the connector observed on the wire.
#[derive(Debug, Clone)]
pub struct TrustCheckInput {
    /// SHA-256 of the DER certificate / SSH host key blob.
    pub presented: Fingerprint,
    pub chain: ChainValidation,
    pub negotiated: SecurityLevel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "an Abort verdict must end the connect attempt"]
pub enum TrustVerdict {
    Proceed,
    /// Stop now and return this error from `connect`.
    Abort(SessionError),
}

struct Inner {
    endpoint: TrustEndpoint,
    store: Arc<TrustStore>,
    prompts: SessionPrompts,
    core: Arc<SessionCore>,
    negotiated: Mutex<Option<SecurityLevel>>,
    /// `SessionManagerConfig::inline_blocking` (paused-clock tests only).
    inline_blocking: bool,
}

#[derive(Clone)]
pub struct TrustHook {
    inner: Arc<Inner>,
}

impl fmt::Debug for TrustHook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrustHook")
            .field("endpoint", &self.inner.endpoint)
            .finish_non_exhaustive()
    }
}

fn rejection(decision: &TrustDecision) -> SessionError {
    match decision {
        TrustDecision::Downgrade {
            stored, negotiated, ..
        } => SessionError::new(
            DisconnectCode::DowngradeBlocked,
            format!(
                "security {} is weaker than {}",
                negotiated.label, stored.label
            ),
        ),
        _ => SessionError::new(DisconnectCode::TrustRejected, "certificate not trusted"),
    }
}

impl TrustHook {
    pub(crate) fn new(
        endpoint: TrustEndpoint,
        store: Arc<TrustStore>,
        prompts: SessionPrompts,
        core: Arc<SessionCore>,
        inline_blocking: bool,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                endpoint,
                store,
                prompts,
                core,
                negotiated: Mutex::new(None),
                inline_blocking,
            }),
        }
    }

    pub fn endpoint(&self) -> &TrustEndpoint {
        &self.inner.endpoint
    }

    /// Records the negotiated level and loads the stored record (blocking pool: the store
    /// takes a lock that a writer holds across an fsync).
    async fn begin(
        &self,
        negotiated: &SecurityLevel,
    ) -> Result<Option<crate::trust::EndpointRecord>, SessionError> {
        let inner = &self.inner;
        if inner.core.state() == SessionState::Connecting {
            inner.core.transition(SessionState::TrustCheck);
        }
        *inner
            .negotiated
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(negotiated.clone());
        let (store, endpoint) = (Arc::clone(&inner.store), inner.endpoint.clone());
        off_thread(inner.inline_blocking, move || store.lookup(&endpoint)).await
    }

    pub async fn check(&self, input: TrustCheckInput) -> TrustVerdict {
        let stored = match self.begin(&input.negotiated).await {
            Ok(stored) => stored,
            Err(e) => return TrustVerdict::Abort(e),
        };
        let decision = decide(&TrustInput {
            endpoint: self.inner.endpoint.clone(),
            presented: input.presented,
            chain: input.chain,
            negotiated: input.negotiated,
            stored,
        });
        let verdict = self.settle(decision).await;
        if verdict == TrustVerdict::Proceed {
            // A certificate the user (or the pin, or the chain) accepted proves the host speaks
            // this security level: record it now, not only after a fully successful connect.
            // Otherwise a failed login (wrong password) leaves no memory and a later
            // certificate-less offer for the same host would not be seen as a downgrade.
            self.commit_security().await;
        }
        verdict
    }

    /// Trust check for a security type that presents no certificate (VNC `None` / VNC
    /// authentication): only the strongest-security memory applies, so a host that used to
    /// offer a certificate and now offers none is a blocked `Downgrade`.
    pub async fn check_security_only(&self, negotiated: SecurityLevel) -> TrustVerdict {
        let stored = match self.begin(&negotiated).await {
            Ok(stored) => stored,
            Err(e) => return TrustVerdict::Abort(e),
        };
        let decision = decide_security_only(&self.inner.endpoint, &negotiated, stored.as_ref());
        self.settle(decision).await
    }

    /// Prompts for a blocking decision and applies the user's answer.
    async fn settle(&self, decision: TrustDecision) -> TrustVerdict {
        let inner = &self.inner;
        let kind = match &decision {
            TrustDecision::Changed { .. } => Some(TrustBlockKind::Changed),
            TrustDecision::Downgrade { .. } => Some(TrustBlockKind::Downgrade),
            _ => None,
        };
        if let Some(kind) = kind {
            inner.core.critical(Critical::TrustBlocked {
                endpoint: inner.endpoint.clone(),
                kind,
            });
        }
        let Some(prompt) = Prompt::from_decision(decision.clone()) else {
            return TrustVerdict::Proceed;
        };

        let choice = match inner.prompts.ask(prompt).await {
            Ok(PromptResponse::Trust(choice)) => choice,
            Ok(_) => UserChoice::Reject,
            Err(e) => return TrustVerdict::Abort(e),
        };
        match resolve(&decision, choice) {
            Ok(Resolution::Proceed(update)) => {
                let store = Arc::clone(&inner.store);
                match off_thread(inner.inline_blocking, move || store.apply(&update)).await {
                    Ok(Ok(())) => TrustVerdict::Proceed,
                    Ok(Err(e)) => TrustVerdict::Abort(SessionError::internal(e)),
                    Err(e) => TrustVerdict::Abort(e),
                }
            }
            Ok(Resolution::Abort) => TrustVerdict::Abort(rejection(&decision)),
            Err(e) => {
                tracing::warn!(error = %e, "trust answer refused");
                TrustVerdict::Abort(rejection(&decision))
            }
        }
    }

    /// Raises the strongest-security memory with the level seen by [`Self::check`].
    pub(crate) async fn commit_security(&self) {
        let level = self
            .inner
            .negotiated
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some(level) = level else {
            return;
        };
        let (store, endpoint) = (Arc::clone(&self.inner.store), self.inner.endpoint.clone());
        match off_thread(self.inner.inline_blocking, move || {
            store.record_security(&endpoint, &level)
        })
        .await
        {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => tracing::warn!(error = %e, "could not record negotiated security"),
            Err(e) => tracing::warn!(error = %e.detail, "could not record negotiated security"),
        }
    }
}
