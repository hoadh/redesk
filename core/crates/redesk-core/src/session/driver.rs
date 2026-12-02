//! The per-session task: credentials -> transport -> connect (trust inside) -> run -> reconnect.
//!
//! Every await that can wait on the outside world (prompt, tunnel, connect, run, backoff) is
//! raced against the session's [`CancelToken`]; losing the race drops the future, which tears the
//! work down. The driver never publishes terminal events: it returns an [`Outcome`] and the
//! supervisor in `manager.rs` finishes the session (also when the driver panics).
//!
//! Only a session that was connected at least once retries automatically; a first attempt that
//! fails is reported at once so the user sees the error instead of a silent retry loop.
//!
//! Reconnect triggers: `Resume` / `NetworkChanged` events that piled up while the session was
//! connected (or between attempts) collapse into ONE "retry now" at the start of a backoff, so a
//! `Resume` that preceded the detection of a dead connection still makes the first retry
//! immediate, but a burst of stale events cannot burn the retry budget. Events that arrive while
//! a backoff is running cut that wait short.
//!
//! The retry budget starts over only after a connection stayed up for
//! `SessionManagerConfig::stable_connection`; a server that accepts and drops at once keeps
//! consuming attempts until the policy gives up.
//!
//! Closing: an established session first gets `SessionControl::disconnect` and
//! `SessionManagerConfig::close_grace` to finish `run`; only then is it dropped.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::broadcast;
use tokio::time::Instant;

use super::cancel::CancelToken;
use super::connect_context::{ConnectContext, SessionEvents, SessionPrompts};
use super::credentials::ResolvedCredentials;
use super::input::{ControlMsg, ControlQueue};
use super::manager::Inner;
use super::reconnect_policy::{ReconnectDecision, ReconnectPolicy};
use super::session_core::SessionCore;
use super::state::{DisconnectCode, DisconnectReason, SessionError, SessionState};
use super::system_events::SystemEvent;
use super::traits::{ActiveSession, FrameSink, ProtocolConnector, SessionControl};
use super::transport::{ConnectTarget, Via};
use super::trust_hook::TrustHook;
use crate::events::Critical;
use crate::ids::{ProfileId, SessionId};
use crate::profile::Profile;
use crate::profile::validation::validate_profile;
use crate::trust::TrustEndpoint;

pub(super) enum Outcome {
    Cancelled,
    Disconnected(DisconnectReason),
}

enum Attempt {
    Cancelled,
    Ended {
        reason: DisconnectReason,
        /// How long the attempt stayed `Connected`; `None` when it never got there.
        connected_for: Option<Duration>,
    },
}

pub(super) struct SessionDriver {
    pub inner: Arc<Inner>,
    pub id: SessionId,
    pub profile_id: ProfileId,
    pub first_profile: Profile,
    pub connector: Arc<dyn ProtocolConnector>,
    pub core: Arc<SessionCore>,
    pub cancel: CancelToken,
    pub queue: Arc<ControlQueue>,
    pub frames: Arc<dyn FrameSink>,
}

/// Awaits `fut` unless `cancel` fires first (then `None`, and `fut` is dropped).
async fn until_cancelled<T>(cancel: &CancelToken, fut: impl Future<Output = T>) -> Option<T> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => None,
        value = fut => Some(value),
    }
}

/// Drains everything buffered in `rx` and reports whether any of it asks for a reconnect.
/// A lagged receiver lost events, one of which may have been a trigger: counts as one.
fn take_buffered_trigger(
    rx: &mut broadcast::Receiver<SystemEvent>,
    policy: &ReconnectPolicy,
) -> bool {
    let mut trigger = false;
    loop {
        match rx.try_recv() {
            Ok(e) => trigger |= policy.on_system_event(e),
            Err(broadcast::error::TryRecvError::Lagged(_)) => trigger = true,
            Err(_) => return trigger,
        }
    }
}

fn ended(reason: DisconnectReason, connected_for: Option<Duration>) -> Attempt {
    Attempt::Ended {
        reason,
        connected_for,
    }
}

impl SessionDriver {
    pub(super) async fn run(self) -> Outcome {
        let cfg = self.inner.config.reconnect;
        let mut policy = match self.inner.config.reconnect_seed {
            Some(seed) => ReconnectPolicy::new(cfg, seed),
            None => ReconnectPolicy::from_entropy(cfg),
        };
        let mut sys_rx = self.inner.deps.platform.system_events.subscribe();
        let mut cached: Option<(Profile, ResolvedCredentials)> = None;
        let mut first = Some(self.first_profile.clone());
        let mut ever_connected = false;

        loop {
            let profile = match first.take() {
                Some(p) => p,
                None => match self.reload_profile() {
                    Ok(p) => p,
                    Err(reason) => return Outcome::Disconnected(reason),
                },
            };
            match self.attempt(profile, &mut cached).await {
                Attempt::Cancelled => return Outcome::Cancelled,
                Attempt::Ended {
                    reason,
                    connected_for,
                } => {
                    if let Some(up) = connected_for {
                        ever_connected = true;
                        if up >= self.inner.config.stable_connection {
                            policy.reset();
                        }
                    }
                    if !ever_connected {
                        return Outcome::Disconnected(reason);
                    }
                    match policy.decide(&reason) {
                        ReconnectDecision::GiveUp(_) => return Outcome::Disconnected(reason),
                        ReconnectDecision::Retry { attempt, delay } => {
                            self.core
                                .transition(SessionState::Reconnecting { attempt, delay });
                            self.core.critical(Critical::Reconnecting {
                                attempt,
                                max_attempts: policy.max_attempts(),
                                delay,
                            });
                            if !self.backoff(delay, &mut sys_rx, &policy).await {
                                return Outcome::Cancelled;
                            }
                        }
                    }
                }
            }
        }
    }

    fn reload_profile(&self) -> Result<Profile, DisconnectReason> {
        let profiles = &self.inner.deps.profiles;
        let invalid = |detail: &str| {
            tracing::warn!(session = %self.id, detail, "profile unusable for reconnect");
            DisconnectReason::new(DisconnectCode::InvalidProfile).with_retryable(false)
        };
        let profile = profiles
            .get(self.profile_id)
            .ok_or_else(|| invalid("deleted"))?;
        validate_profile(&profile, &|id| profiles.get(id).map(|p| p.protocol))
            .map_err(|_| invalid("invalid"))?;
        Ok(profile)
    }

    /// Waits out `delay`; a reconnect-worthy system event ends the wait early.
    /// Returns false when the session was cancelled meanwhile.
    ///
    /// Events buffered before the wait started are collapsed into one immediate retry (see the
    /// module docs); only events arriving during the wait shorten it afterwards.
    async fn backoff(
        &self,
        delay: Duration,
        sys_rx: &mut broadcast::Receiver<SystemEvent>,
        policy: &ReconnectPolicy,
    ) -> bool {
        if self.cancel.is_cancelled() {
            return false;
        }
        if take_buffered_trigger(sys_rx, policy) {
            return true;
        }
        let sleep = tokio::time::sleep(delay);
        tokio::pin!(sleep);
        let mut listening = true;
        loop {
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => return false,
                () = &mut sleep => return true,
                event = sys_rx.recv(), if listening => match event {
                    Ok(e) if policy.on_system_event(e) => return true,
                    Err(broadcast::error::RecvError::Closed) => listening = false,
                    _ => {}
                },
            }
        }
    }

    async fn credentials(
        &self,
        prompts: &SessionPrompts,
        profile: &Profile,
        cached: &mut Option<(Profile, ResolvedCredentials)>,
    ) -> Result<ResolvedCredentials, SessionError> {
        // Prompted credentials are reused for reconnects of the same endpoint and user.
        if let Some((p, creds)) = cached
            && (p.host.as_str(), p.port, p.username.as_str())
                == (
                    profile.host.as_str(),
                    profile.port,
                    profile.username.as_str(),
                )
        {
            return Ok(creds.duplicate());
        }
        let creds = self.inner.resolver.resolve(prompts, profile).await?;
        *cached = Some((profile.clone(), creds.duplicate()));
        Ok(creds)
    }

    async fn attempt(
        &self,
        profile: Profile,
        cached: &mut Option<(Profile, ResolvedCredentials)>,
    ) -> Attempt {
        let inner = &self.inner;
        let prompts = SessionPrompts::new(inner.broker.clone(), self.id);
        let target = ConnectTarget::from_profile(&profile);

        let creds =
            match until_cancelled(&self.cancel, self.credentials(&prompts, &profile, cached)).await
            {
                None => return Attempt::Cancelled,
                Some(Err(e)) => return ended(e.reason, None),
                Some(Ok(c)) => c,
            };

        let tunnelled = matches!(target.via, Via::Tunnel(_));
        self.core.transition(if tunnelled {
            SessionState::OpeningTunnel
        } else {
            SessionState::Connecting
        });
        let opened =
            until_cancelled(&self.cancel, inner.deps.transports.open(&target, &prompts)).await;
        let transport = match opened {
            None => return Attempt::Cancelled,
            Some(Err(e)) => return ended(e.reason, None),
            Some(Ok(t)) => t,
        };
        if tunnelled {
            self.core.transition(SessionState::Connecting);
        }

        let endpoint = TrustEndpoint::new(profile.protocol, &target.server_name, target.port);
        let trust = TrustHook::new(
            endpoint,
            Arc::clone(&inner.deps.trust),
            prompts.clone(),
            Arc::clone(&self.core),
            inner.config.inline_blocking,
        );
        let ctx = ConnectContext {
            session: self.id,
            profile,
            target,
            credentials: creds,
            transport,
            trust: trust.clone(),
            prompts,
            frames: Arc::clone(&self.frames),
            clipboard: inner
                .deps
                .platform
                .clipboard
                .for_session(self.id)
                .unwrap_or_else(|| Arc::clone(&inner.deps.platform.clipboard)),
            events: SessionEvents::new(Arc::clone(&self.core)),
            system_events: inner.deps.platform.system_events.subscribe(),
            cancel: self.cancel.clone(),
        };
        let active = match until_cancelled(&self.cancel, self.connector.connect(ctx)).await {
            None => return Attempt::Cancelled,
            Some(Err(e)) => return ended(e.reason, None),
            Some(Ok(a)) => a,
        };

        // Bounded (one pool hop, one small write): not raced against cancel.
        trust.commit_security().await;
        self.core.transition(SessionState::Connected);
        self.queue.discard_stale();
        self.drive(active).await
    }

    /// Runs the established session while forwarding queued control messages to it.
    async fn drive(&self, active: Box<dyn ActiveSession>) -> Attempt {
        let control: Arc<dyn SessionControl> = active.control();
        let run = active.run();
        tokio::pin!(run);
        let connected_at = Instant::now();
        loop {
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => {
                    // Ask for a graceful goodbye and let `run` finish; drop it when it does not.
                    control.disconnect();
                    let grace = self.inner.config.close_grace;
                    if tokio::time::timeout(grace, &mut run).await.is_err() {
                        tracing::warn!(session = %self.id, "session ignored the disconnect request");
                    }
                    return Attempt::Cancelled;
                }
                reason = &mut run => return ended(reason, Some(connected_at.elapsed())),
                msg = self.queue.next() => match msg {
                    ControlMsg::Input(event) => control.input(event),
                    ControlMsg::Resize(geometry) => control.resize(geometry),
                    ControlMsg::Action(action) => control.action(action),
                },
            }
        }
    }
}
