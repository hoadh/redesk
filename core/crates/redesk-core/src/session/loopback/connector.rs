//! `LoopbackConnector`: a scripted connector that runs the real manager flow (credentials,
//! trust hook, prompts, state machine, reconnect) without a network peer.
//!
//! It records what it received in a [`LoopbackProbe`] (including the plain password: this is a
//! test double, enabled only through the `test-connector` feature). It deliberately speaks no
//! protocol: it exists to exercise the manager and the FFI, never to stand in for RDP/VNC/SSH.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::Notify;
use tokio::time::Instant;

use super::config::{AskStep, Behavior, LoopbackConfig};
use crate::profile::Protocol;
use crate::prompt::{
    KeyboardInteractiveItem, KeyboardInteractivePrompt, Prompt, PromptResponse, ServerText,
};
use crate::session::{
    ActiveSession, ConnectContext, DisconnectReason, InputEvent, ProtocolConnector, SessionAction,
    SessionControl, SessionError, SessionPrompts, TrustCheckInput, TrustVerdict, ViewGeometry,
};
use crate::trust::{ChainValidation, Fingerprint, SecurityLevel};

/// What one connect attempt saw.
#[derive(Debug, Clone)]
pub struct AttemptRecord {
    /// Tokio clock reading (virtual under paused time).
    pub at: Instant,
    pub username: String,
    /// The password the connector would have sent (`None` = nothing was offered).
    pub password: Option<String>,
    pub domain: Option<String>,
    pub clipboard: Option<String>,
    /// Answers given to [`AskStep`] prompts, in order.
    pub answers: Vec<String>,
    pub server_name: String,
}

#[derive(Debug, Default)]
struct ProbeData {
    attempts: Vec<AttemptRecord>,
    inputs: Vec<InputEvent>,
    resizes: Vec<ViewGeometry>,
    actions: Vec<SessionAction>,
    disconnects: usize,
}

/// Shared, cloneable view on everything the connector observed.
#[derive(Debug, Clone, Default)]
pub struct LoopbackProbe(Arc<Mutex<ProbeData>>);

impl LoopbackProbe {
    fn data(&self) -> MutexGuard<'_, ProbeData> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn attempts(&self) -> Vec<AttemptRecord> {
        self.data().attempts.clone()
    }

    pub fn inputs(&self) -> Vec<InputEvent> {
        self.data().inputs.clone()
    }

    pub fn resizes(&self) -> Vec<ViewGeometry> {
        self.data().resizes.clone()
    }

    pub fn actions(&self) -> Vec<SessionAction> {
        self.data().actions.clone()
    }

    /// Graceful disconnect requests received.
    pub fn disconnects(&self) -> usize {
        self.data().disconnects
    }
}

struct ProbeControl {
    probe: LoopbackProbe,
    /// Wakes `run` when a graceful disconnect was requested (a stored permit, so a request that
    /// arrives before `run` is polled is not lost).
    stop: Arc<Notify>,
}

impl SessionControl for ProbeControl {
    fn input(&self, event: InputEvent) {
        self.probe.data().inputs.push(event);
    }
    fn resize(&self, geometry: ViewGeometry) {
        self.probe.data().resizes.push(geometry);
    }
    fn action(&self, action: SessionAction) {
        self.probe.data().actions.push(action);
    }
    fn disconnect(&self) {
        self.probe.data().disconnects += 1;
        self.stop.notify_one();
    }
}

#[derive(Debug)]
pub struct LoopbackConnector {
    config: LoopbackConfig,
    probe: LoopbackProbe,
    attempts: AtomicUsize,
}

impl LoopbackConnector {
    pub fn new(config: LoopbackConfig) -> Self {
        Self {
            config,
            probe: LoopbackProbe::default(),
            attempts: AtomicUsize::new(0),
        }
    }

    pub fn from_toml(text: &str) -> crate::error::Result<Self> {
        Ok(Self::new(LoopbackConfig::from_toml(text)?))
    }

    pub fn probe(&self) -> LoopbackProbe {
        self.probe.clone()
    }

    async fn ask(
        &self,
        prompts: &SessionPrompts,
        step: &AskStep,
    ) -> Result<Vec<String>, SessionError> {
        let prompt = match step {
            AskStep::Passphrase => Prompt::Passphrase {
                key_label: "loopback key".into(),
            },
            AskStep::KeyboardInteractive { items } => {
                Prompt::KeyboardInteractive(KeyboardInteractivePrompt {
                    instructions: ServerText::sanitize("loopback instructions"),
                    prompts: (0..*items)
                        .map(|i| KeyboardInteractiveItem {
                            text: ServerText::sanitize(&format!("answer {i}")),
                            echo: false,
                        })
                        .collect(),
                })
            }
        };
        match prompts.ask(prompt).await? {
            PromptResponse::Passphrase(secret) => Ok(vec![secret.expose().clone()]),
            PromptResponse::KeyboardInteractive(all) => {
                Ok(all.iter().map(|s| s.expose().clone()).collect())
            }
            _ => Err(SessionError::new(
                crate::session::DisconnectCode::UserRequested,
                "prompt declined",
            )),
        }
    }
}

#[async_trait]
impl ProtocolConnector for LoopbackConnector {
    fn protocol(&self) -> Protocol {
        self.config.protocol
    }

    async fn connect(&self, ctx: ConnectContext) -> Result<Box<dyn ActiveSession>, SessionError> {
        let n = self.attempts.fetch_add(1, Ordering::SeqCst);
        let behavior = self.config.behavior(n);
        // Logged on purpose: a leak through Debug formatting must show up in the canary test.
        tracing::info!(session = %ctx.session, attempt = n, credentials = ?ctx.credentials, "loopback connect");
        let clipboard = ctx.clipboard.get_text();
        tracing::info!(clipboard = ?clipboard, "loopback clipboard");
        let mut record = AttemptRecord {
            at: Instant::now(),
            username: ctx.credentials.username.clone(),
            password: ctx
                .credentials
                .password
                .as_ref()
                .map(|p| p.expose().clone()),
            domain: ctx.credentials.domain.clone(),
            clipboard: clipboard.map(|t| t.expose().clone()),
            answers: Vec::new(),
            server_name: ctx.target.server_name.clone(),
        };

        if matches!(behavior, Behavior::Panic) {
            self.probe.data().attempts.push(record);
            panic!("loopback scripted panic");
        }
        if let Some(t) = &self.config.trust {
            let verdict = ctx
                .trust
                .check(TrustCheckInput {
                    presented: Fingerprint::of_der(t.cert.as_bytes()),
                    chain: if t.chain_valid {
                        ChainValidation::Valid
                    } else {
                        ChainValidation::Invalid("loopback chain".into())
                    },
                    negotiated: SecurityLevel::new(
                        self.config.protocol,
                        t.security_rank,
                        t.security_label.clone(),
                    ),
                })
                .await;
            if let TrustVerdict::Abort(e) = verdict {
                self.probe.data().attempts.push(record);
                return Err(e);
            }
        }
        ctx.events.authenticating();
        for step in &self.config.ask {
            match self.ask(&ctx.prompts, step).await {
                Ok(answers) => record.answers.extend(answers),
                Err(e) => {
                    self.probe.data().attempts.push(record);
                    return Err(e);
                }
            }
        }
        self.probe.data().attempts.push(record);

        match behavior {
            Behavior::FailAuth => Err(SessionError::new(
                crate::session::DisconnectCode::AuthFailed,
                "loopback: authentication failed",
            )),
            Behavior::FailConnect { code, retryable } => {
                Err(SessionError::new(code, "loopback: scripted failure").with_retryable(retryable))
            }
            Behavior::Panic => unreachable!("handled above"),
            Behavior::Connect {
                end_after_ms,
                end_code,
                end_retryable,
                ignore_disconnect,
            } => {
                ctx.frames.set_size(self.config.width, self.config.height);
                ctx.events.set_size(self.config.width, self.config.height);
                ctx.events.set_title("Loopback Desktop");
                let mut reason = DisconnectReason::new(end_code);
                if let Some(r) = end_retryable {
                    reason = reason.with_retryable(r);
                }
                let stop = Arc::new(Notify::new());
                Ok(Box::new(LoopbackSession {
                    control: Arc::new(ProbeControl {
                        probe: self.probe.clone(),
                        stop: Arc::clone(&stop),
                    }),
                    stop,
                    ignore_disconnect,
                    end: end_after_ms.map(|ms| (Duration::from_millis(ms), reason)),
                    _transport: ctx.transport,
                }))
            }
        }
    }
}

struct LoopbackSession {
    control: Arc<ProbeControl>,
    stop: Arc<Notify>,
    ignore_disconnect: bool,
    end: Option<(Duration, DisconnectReason)>,
    /// Held so the stream lives as long as the session, like a real connector's.
    _transport: Box<dyn crate::session::Transport>,
}

#[async_trait]
impl ActiveSession for LoopbackSession {
    fn control(&self) -> Arc<dyn SessionControl> {
        self.control.clone()
    }

    async fn run(self: Box<Self>) -> DisconnectReason {
        let ended = async {
            match self.end.clone() {
                Some((after, reason)) => {
                    tokio::time::sleep(after).await;
                    reason
                }
                None => std::future::pending().await,
            }
        };
        let stopped = async {
            if self.ignore_disconnect {
                std::future::pending::<()>().await;
            } else {
                self.stop.notified().await;
            }
        };
        tokio::select! {
            reason = ended => reason,
            () = stopped => DisconnectReason::new(crate::session::DisconnectCode::UserRequested),
        }
    }
}
