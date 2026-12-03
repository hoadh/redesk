//! Session state machine, disconnect reasons and session errors.
//!
//! ```text
//! Idle -> OpeningTunnel? -> Connecting -> TrustCheck -> Authenticating -> Connected
//!      -> (Reconnecting -> OpeningTunnel? -> Connecting -> ...)* -> Disconnected(reason)
//! Cancelled: reachable from every non-terminal state.
//! ```
//!
//! `TrustCheck` and `Authenticating` are optional steps (plain VNC has no certificate, a
//! connector without authentication goes straight to `Connected`). Any failure ends in
//! `Disconnected` or, for a retryable drop of an established session, in `Reconnecting`.
//! `Disconnected` and `Cancelled` are terminal. An illegal transition is a bug in the driver:
//! [`SessionState::can_transition_to`] lets the owner `debug_assert` and log it.

use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::RedeskError;
use crate::prompt::ServerText;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionState {
    Idle,
    OpeningTunnel,
    Connecting,
    TrustCheck,
    Authenticating,
    Connected,
    Reconnecting {
        /// 1-based retry number.
        attempt: u32,
        /// Delay before the retry starts (a system event can shorten it).
        delay: Duration,
    },
    Disconnected(DisconnectReason),
    Cancelled,
}

impl SessionState {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Disconnected(_) | Self::Cancelled)
    }

    /// Stable name for logs and metrics.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::OpeningTunnel => "opening-tunnel",
            Self::Connecting => "connecting",
            Self::TrustCheck => "trust-check",
            Self::Authenticating => "authenticating",
            Self::Connected => "connected",
            Self::Reconnecting { .. } => "reconnecting",
            Self::Disconnected(_) => "disconnected",
            Self::Cancelled => "cancelled",
        }
    }

    /// The transition table. Self-transitions are illegal (callers publish state, not repeats).
    pub fn can_transition_to(&self, next: &SessionState) -> bool {
        use SessionState as S;
        if self.is_terminal() {
            return false;
        }
        match next {
            S::Cancelled | S::Disconnected(_) => true,
            S::Idle => false,
            S::OpeningTunnel => matches!(self, S::Idle | S::Reconnecting { .. }),
            S::Connecting => matches!(self, S::Idle | S::OpeningTunnel | S::Reconnecting { .. }),
            S::TrustCheck => matches!(self, S::Connecting),
            S::Authenticating => matches!(self, S::Connecting | S::TrustCheck),
            S::Connected => matches!(self, S::Connecting | S::TrustCheck | S::Authenticating),
            // A failed attempt (any pre-connected step, or a dropped session) schedules a retry;
            // a retry that fails before `Connecting` (credentials, tunnel) schedules the next
            // one straight from `Reconnecting`.
            S::Reconnecting { .. } => !matches!(self, S::Idle),
        }
    }
}

/// Why a session ended (or why one attempt ended). Stable codes: the UI maps them to strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DisconnectCode {
    UserRequested,
    ServerClosed,
    NetworkLost,
    /// The target could not be reached (refused, unresolved, tunnel failed).
    ConnectFailed,
    AuthFailed,
    TrustRejected,
    DowngradeBlocked,
    Timeout,
    ProtocolError,
    InvalidProfile,
    InternalError,
}

impl DisconnectCode {
    pub fn message_key(self) -> &'static str {
        match self {
            Self::UserRequested => "disconnect.user_requested",
            Self::ServerClosed => "disconnect.server_closed",
            Self::NetworkLost => "disconnect.network_lost",
            Self::ConnectFailed => "disconnect.connect_failed",
            Self::AuthFailed => "disconnect.auth_failed",
            Self::TrustRejected => "disconnect.trust_rejected",
            Self::DowngradeBlocked => "disconnect.downgrade_blocked",
            Self::Timeout => "disconnect.timeout",
            Self::ProtocolError => "disconnect.protocol_error",
            Self::InvalidProfile => "disconnect.invalid_profile",
            Self::InternalError => "disconnect.internal_error",
        }
    }

    /// Whether an established session that ended this way may be retried automatically.
    pub fn default_retryable(self) -> bool {
        matches!(
            self,
            Self::NetworkLost | Self::ConnectFailed | Self::Timeout
        )
    }

    /// Codes the user (or security policy) decided: never retried, whatever the flag says.
    pub fn is_decisive(self) -> bool {
        matches!(
            self,
            Self::UserRequested | Self::AuthFailed | Self::TrustRejected | Self::DowngradeBlocked
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisconnectReason {
    pub code: DisconnectCode,
    pub retryable: bool,
    /// Text the server sent with the disconnect; render with its "from server" label.
    pub server_text: Option<ServerText>,
    pub message_key: &'static str,
}

impl DisconnectReason {
    pub fn new(code: DisconnectCode) -> Self {
        Self {
            code,
            retryable: code.default_retryable(),
            server_text: None,
            message_key: code.message_key(),
        }
    }

    pub fn with_server_text(mut self, raw: &str) -> Self {
        self.server_text = Some(ServerText::sanitize(raw));
        self
    }

    pub fn with_retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }
}

/// Failure of one connect attempt. `detail` is for logs only and never holds secrets.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{}: {detail}", .reason.message_key)]
pub struct SessionError {
    pub reason: DisconnectReason,
    pub detail: String,
}

impl SessionError {
    pub fn new(code: DisconnectCode, detail: impl fmt::Display) -> Self {
        Self {
            reason: DisconnectReason::new(code),
            detail: detail.to_string(),
        }
    }

    pub fn from_reason(reason: DisconnectReason, detail: impl fmt::Display) -> Self {
        Self {
            reason,
            detail: detail.to_string(),
        }
    }

    pub fn internal(detail: impl fmt::Display) -> Self {
        Self::new(DisconnectCode::InternalError, detail)
    }

    pub fn code(&self) -> DisconnectCode {
        self.reason.code
    }

    /// Marks the failure as permanent (configuration problems, missing providers).
    pub fn non_retryable(self) -> Self {
        self.with_retryable(false)
    }

    pub fn with_retryable(mut self, retryable: bool) -> Self {
        self.reason.retryable = retryable;
        self
    }

    /// A more specific UI string key than the code's default (for example
    /// `disconnect.vnc.unencrypted_refused`). Must be a key in the UI string table; the code still
    /// decides retry behavior.
    pub fn with_message_key(mut self, key: &'static str) -> Self {
        self.reason.message_key = key;
        self
    }
}

impl From<RedeskError> for SessionError {
    fn from(err: RedeskError) -> Self {
        let code = match &err {
            RedeskError::Cancelled => DisconnectCode::UserRequested,
            RedeskError::Timeout => DisconnectCode::Timeout,
            RedeskError::InvalidInput { .. } | RedeskError::NotFound { .. } => {
                DisconnectCode::InvalidProfile
            }
            _ => DisconnectCode::InternalError,
        };
        Self::new(code, err)
    }
}

impl From<SessionError> for DisconnectReason {
    fn from(err: SessionError) -> Self {
        err.reason
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SessionState as S;

    fn reconnecting() -> S {
        S::Reconnecting {
            attempt: 1,
            delay: Duration::from_secs(1),
        }
    }

    #[test]
    fn happy_path_and_reconnect_loop_are_legal() {
        let path = [
            S::Idle,
            S::OpeningTunnel,
            S::Connecting,
            S::TrustCheck,
            S::Authenticating,
            S::Connected,
            reconnecting(),
            S::OpeningTunnel,
            S::Connecting,
            S::Connected,
            S::Disconnected(DisconnectReason::new(DisconnectCode::ServerClosed)),
        ];
        for pair in path.windows(2) {
            assert!(pair[0].can_transition_to(&pair[1]), "{pair:?}");
        }
    }

    #[test]
    fn illegal_transitions_are_rejected() {
        let dead = S::Disconnected(DisconnectReason::new(DisconnectCode::NetworkLost));
        assert!(!S::Idle.can_transition_to(&S::Connected));
        assert!(!S::Connected.can_transition_to(&S::Connecting));
        assert!(!S::Connected.can_transition_to(&S::Connected));
        assert!(!S::Authenticating.can_transition_to(&S::TrustCheck));
        assert!(!S::Idle.can_transition_to(&reconnecting()));
        assert!(
            reconnecting().can_transition_to(&reconnecting()),
            "a retry that fails early schedules the next one"
        );
        assert!(!S::Connected.can_transition_to(&S::Idle));
        for terminal in [dead.clone(), S::Cancelled] {
            for next in [S::Connecting, S::Cancelled, dead.clone(), reconnecting()] {
                assert!(!terminal.can_transition_to(&next), "{terminal:?}->{next:?}");
            }
        }
    }

    #[test]
    fn cancelled_is_reachable_from_every_live_state() {
        let live = [
            S::Idle,
            S::OpeningTunnel,
            S::Connecting,
            S::TrustCheck,
            S::Authenticating,
            S::Connected,
            reconnecting(),
        ];
        for state in live {
            assert!(state.can_transition_to(&S::Cancelled), "{state:?}");
        }
    }

    #[test]
    fn reasons_carry_defaults_and_sanitized_server_text() {
        assert!(DisconnectReason::new(DisconnectCode::NetworkLost).retryable);
        assert!(!DisconnectReason::new(DisconnectCode::AuthFailed).retryable);
        let r = DisconnectReason::new(DisconnectCode::ServerClosed).with_server_text("bye\u{202E}");
        assert_eq!(r.message_key, "disconnect.server_closed");
        assert!(!format!("{r:?}").contains('\u{202E}'));
        let e: SessionError = RedeskError::Timeout.into();
        assert_eq!(e.code(), DisconnectCode::Timeout);
    }
}
