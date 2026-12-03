//! Loopback scripts as plain data, so tests (and later C# FFI tests) can build them from TOML.
//!
//! ```toml
//! protocol = "rdp"
//! [trust]
//! cert = "server-a"          # hashed to the presented fingerprint
//! chain_valid = false
//! security_rank = 3
//! security_label = "hybrid-ex"
//! [[attempts]]
//! kind = "connect"
//! end_after_ms = 500
//! end_code = "network_lost"
//! ```

use serde::{Deserialize, Serialize};

use crate::error::{RedeskError, Result};
use crate::profile::Protocol;
use crate::session::DisconnectCode;

/// What the scripted server "presents" for the trust check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustScript {
    /// Bytes standing in for the DER certificate; their SHA-256 is the presented fingerprint.
    pub cert: String,
    #[serde(default)]
    pub chain_valid: bool,
    pub security_rank: u8,
    pub security_label: String,
}

/// Extra questions asked through the prompt broker during connect (answers are recorded).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AskStep {
    Passphrase,
    KeyboardInteractive { items: u8 },
}

/// Scripted outcome of one connect attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Behavior {
    /// Connect; stay up until closed, or end after `end_after_ms` with `end_code`.
    Connect {
        #[serde(default)]
        end_after_ms: Option<u64>,
        #[serde(default = "default_end_code")]
        end_code: DisconnectCode,
        /// `None` = the code's default.
        #[serde(default)]
        end_retryable: Option<bool>,
        /// Never react to a graceful disconnect request (tests the close grace period).
        #[serde(default)]
        ignore_disconnect: bool,
    },
    FailAuth,
    FailConnect {
        code: DisconnectCode,
        retryable: bool,
    },
    /// Panic inside `connect` (tests the manager's panic containment).
    Panic,
}

fn default_end_code() -> DisconnectCode {
    DisconnectCode::NetworkLost
}

impl Behavior {
    /// Connect and stay connected.
    pub fn stay_connected() -> Self {
        Self::Connect {
            end_after_ms: None,
            end_code: default_end_code(),
            end_retryable: None,
            ignore_disconnect: false,
        }
    }

    /// Connect, then end with `code` after `ms`.
    pub fn drop_after(ms: u64, code: DisconnectCode) -> Self {
        Self::Connect {
            end_after_ms: Some(ms),
            end_code: code,
            end_retryable: None,
            ignore_disconnect: false,
        }
    }

    /// Connect and stay up, deaf to graceful disconnect requests.
    pub fn stubborn() -> Self {
        Self::Connect {
            end_after_ms: None,
            end_code: default_end_code(),
            end_retryable: None,
            ignore_disconnect: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopbackConfig {
    pub protocol: Protocol,
    #[serde(default)]
    pub trust: Option<TrustScript>,
    #[serde(default)]
    pub ask: Vec<AskStep>,
    /// Attempt `n` uses `attempts[n]`; the last entry repeats. Empty = stay connected.
    #[serde(default)]
    pub attempts: Vec<Behavior>,
    #[serde(default = "default_width")]
    pub width: u32,
    #[serde(default = "default_height")]
    pub height: u32,
    /// Push a moving test pattern into the frame sink at this rate (0 = no frames). Smoke tests
    /// only: it lets a UI show pixels end to end without a protocol.
    #[serde(default)]
    pub frames_fps: u32,
    /// Resolve credentials after the trust check (like a password login). `false` models a
    /// login that needs no secret (VNC `None`, SSH agent): the source is never touched.
    #[serde(default = "default_true")]
    pub needs_credentials: bool,
}

fn default_true() -> bool {
    true
}

fn default_width() -> u32 {
    1024
}

fn default_height() -> u32 {
    768
}

impl LoopbackConfig {
    pub fn new(protocol: Protocol) -> Self {
        Self {
            protocol,
            trust: None,
            ask: Vec::new(),
            attempts: Vec::new(),
            width: default_width(),
            height: default_height(),
            frames_fps: 0,
            needs_credentials: true,
        }
    }

    pub fn from_toml(text: &str) -> Result<Self> {
        toml::from_str(text).map_err(|e| RedeskError::invalid("loopback config", e.message()))
    }

    pub(super) fn behavior(&self, attempt: usize) -> Behavior {
        self.attempts
            .get(attempt)
            .or(self.attempts.last())
            .cloned()
            .unwrap_or_else(Behavior::stay_connected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_documented_toml() {
        let cfg = LoopbackConfig::from_toml(
            r#"
            protocol = "rdp"
            [trust]
            cert = "server-a"
            security_rank = 3
            security_label = "hybrid-ex"
            [[attempts]]
            kind = "connect"
            end_after_ms = 500
            end_code = "network_lost"
            [[attempts]]
            kind = "fail_auth"
            "#,
        )
        .unwrap();
        assert_eq!(cfg.protocol, Protocol::Rdp);
        assert_eq!(
            cfg.behavior(0),
            Behavior::drop_after(500, DisconnectCode::NetworkLost)
        );
        assert_eq!(cfg.behavior(7), Behavior::FailAuth, "last entry repeats");
        assert!(LoopbackConfig::from_toml("protocol = \"gopher\"").is_err());
    }
}
