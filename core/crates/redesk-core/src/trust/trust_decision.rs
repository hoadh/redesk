//! Pure trust decision table and the two-step resolution of blocking decisions.
//!
//! Runs after the TLS handshake (or SSH key exchange) and before credentials are sent
//! (P03: CredSSP/auth starts only after a `Trusted` outcome or an accepted prompt).
//!
//! Decision order, first match wins:
//!
//! | # | pinned fingerprint | presented | chain | confirmed | negotiated vs strongest | decision |
//! |---|--------------------|-----------|-------|-----------|-------------------------|----------|
//! | 1 | yes | differs | any | any | any | `Changed` |
//! | 2 | yes | matches | any | any | weaker | `Downgrade` |
//! | 3 | yes | matches | any | any | not weaker | `Trusted` |
//! | 4 | no | - | invalid / not checked | any | any | `Unknown` |
//! | 5 | no | - | valid | no | any | `ConfirmFirstConnect` |
//! | 6 | no | - | valid | yes | weaker | `Downgrade` |
//! | 7 | no | - | valid | yes | not weaker | `Trusted` |
//!
//! Precedence notes:
//! * A pin beats the chain in both directions: a matching pin is trusted even when the chain is
//!   invalid (self-signed RDP), a differing pin blocks even when the chain is valid (a rogue CA).
//! * `Changed` outranks `Downgrade` (a different certificate is the stronger MITM signal).
//!   After the user replaces the pin, the next attempt reports the downgrade, if any. Slower but
//!   fail-safe; a combined variant would let one click approve two unrelated risks.
//! * `Unknown` / `ConfirmFirstConnect` come before the downgrade check: first the user must
//!   establish trust in the endpoint; a downgrade is judged against a trusted baseline.
//! * `ConfirmFirstConnect` does **not** auto-pin. A CA-valid certificate is renewed routinely
//!   (e.g. every 60-90 days); pinning it would raise `Changed` on every renewal. The confirmation
//!   is remembered per host:port and the chain keeps being validated. If that chain later
//!   becomes invalid the host is `Unknown` and only an explicit accept pins it.

use super::fingerprint::{Fingerprint, TrustEndpoint};
use super::security_memory::SecurityLevel;
use super::tls_pins::EndpointRecord;
use crate::error::{RedeskError, Result};

/// Outcome of validating the presented chain against the Windows root store (done by the
/// protocol crate; SSH has no chain and passes `NotChecked`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChainValidation {
    Valid,
    /// Diagnostic reason for logs; not shown verbatim to the user (may echo server data).
    Invalid(String),
    NotChecked,
}

/// Everything `decide` looks at.
#[derive(Debug, Clone)]
pub struct TrustInput {
    pub endpoint: TrustEndpoint,
    pub presented: Fingerprint,
    pub chain: ChainValidation,
    pub negotiated: SecurityLevel,
    /// Store lookup result; `None` = never seen.
    pub stored: Option<EndpointRecord>,
}

/// Proof that a blocking decision was shown, required to replace a pin / accept a downgrade.
/// Only `decide` can create one; it binds the endpoint and both sides of the change, so it is
/// useless for any other host and goes stale when the stored state moves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplaceToken {
    pub(super) endpoint: TrustEndpoint,
    pub(super) kind: TokenKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TokenKind {
    Pin {
        old: Fingerprint,
        new: Fingerprint,
    },
    Security {
        stored: SecurityLevel,
        negotiated: SecurityLevel,
    },
}

impl ReplaceToken {
    pub fn endpoint(&self) -> &TrustEndpoint {
        &self.endpoint
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustDecision {
    /// Proceed silently.
    Trusted,
    /// Never-seen host with a valid chain: ask once.
    ConfirmFirstConnect {
        endpoint: TrustEndpoint,
        fingerprint: Fingerprint,
    },
    /// Chain not valid and no pin: user must accept to pin.
    Unknown {
        endpoint: TrustEndpoint,
        fingerprint: Fingerprint,
        chain: ChainValidation,
    },
    /// Pinned fingerprint differs. Blocks.
    Changed {
        endpoint: TrustEndpoint,
        old: Fingerprint,
        new: Fingerprint,
        token: ReplaceToken,
    },
    /// Weaker security than previously negotiated. Blocks.
    Downgrade {
        endpoint: TrustEndpoint,
        stored: SecurityLevel,
        negotiated: SecurityLevel,
        token: ReplaceToken,
    },
}

impl TrustDecision {
    /// True when the connection must not continue without a user choice.
    pub fn blocks(&self) -> bool {
        !matches!(self, Self::Trusted)
    }
}

pub fn decide(input: &TrustInput) -> TrustDecision {
    let stored = input.stored.as_ref();
    let downgrade = stored
        .and_then(|r| r.strongest.as_ref())
        .filter(|s| input.negotiated.is_downgrade_from(s));
    let make_downgrade = |stored: &SecurityLevel| TrustDecision::Downgrade {
        endpoint: input.endpoint.clone(),
        stored: stored.clone(),
        negotiated: input.negotiated.clone(),
        token: ReplaceToken {
            endpoint: input.endpoint.clone(),
            kind: TokenKind::Security {
                stored: stored.clone(),
                negotiated: input.negotiated.clone(),
            },
        },
    };

    // 1-3: pin first.
    if let Some(pin) = stored.and_then(|r| r.pin.as_ref()) {
        if pin.fingerprint != input.presented {
            return TrustDecision::Changed {
                endpoint: input.endpoint.clone(),
                old: pin.fingerprint,
                new: input.presented,
                token: ReplaceToken {
                    endpoint: input.endpoint.clone(),
                    kind: TokenKind::Pin {
                        old: pin.fingerprint,
                        new: input.presented,
                    },
                },
            };
        }
        return downgrade.map_or(TrustDecision::Trusted, make_downgrade);
    }

    // 4-7: not pinned, chain decides.
    if input.chain != ChainValidation::Valid {
        return TrustDecision::Unknown {
            endpoint: input.endpoint.clone(),
            fingerprint: input.presented,
            chain: input.chain.clone(),
        };
    }
    if stored.is_none_or(|r| r.first_connect_confirmed.is_none()) {
        return TrustDecision::ConfirmFirstConnect {
            endpoint: input.endpoint.clone(),
            fingerprint: input.presented,
        };
    }
    downgrade.map_or(TrustDecision::Trusted, make_downgrade)
}

/// Decision for a security type that presents no certificate at all (VNC `None` / VNC
/// authentication). There is nothing to pin and no chain to validate, so only the
/// strongest-security memory applies: weaker than stored is a `Downgrade`, anything else is
/// `Trusted`. A host that once offered a certificate and now offers none is exactly the
/// downgrade an attacker would force.
pub fn decide_security_only(
    endpoint: &TrustEndpoint,
    negotiated: &SecurityLevel,
    stored: Option<&EndpointRecord>,
) -> TrustDecision {
    let Some(strongest) = stored
        .and_then(|r| r.strongest.as_ref())
        .filter(|s| negotiated.is_downgrade_from(s))
    else {
        return TrustDecision::Trusted;
    };
    TrustDecision::Downgrade {
        endpoint: endpoint.clone(),
        stored: strongest.clone(),
        negotiated: negotiated.clone(),
        token: ReplaceToken {
            endpoint: endpoint.clone(),
            kind: TokenKind::Security {
                stored: strongest.clone(),
                negotiated: negotiated.clone(),
            },
        },
    }
}

/// What the user chose in the dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserChoice {
    /// Confirm first connect / accept an unknown certificate (pins it). Cannot replace.
    Accept,
    /// Deliberate second step for `Changed` / `Downgrade`; carries the decision's token.
    Replace(ReplaceToken),
    Reject,
}

/// Change to apply to the trust store (`TrustStore::apply`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreUpdate {
    None,
    ConfirmFirstConnect {
        endpoint: TrustEndpoint,
    },
    Pin {
        endpoint: TrustEndpoint,
        fingerprint: Fingerprint,
    },
    ReplacePin(ReplaceToken),
    AcceptDowngrade(ReplaceToken),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// Continue connecting after applying the update.
    Proceed(StoreUpdate),
    /// User declined; abort the connection, change nothing.
    Abort,
}

/// Turns a decision plus the user's choice into a store update. Plain `Accept` can never
/// replace a pin or lower the security memory; `Replace` must carry this decision's token.
pub fn resolve(decision: &TrustDecision, choice: UserChoice) -> Result<Resolution> {
    use TrustDecision as D;
    if choice == UserChoice::Reject && decision.blocks() {
        return Ok(Resolution::Abort);
    }
    match (decision, choice) {
        (D::Trusted, _) => Ok(Resolution::Proceed(StoreUpdate::None)),
        (D::ConfirmFirstConnect { endpoint, .. }, UserChoice::Accept) => {
            Ok(Resolution::Proceed(StoreUpdate::ConfirmFirstConnect {
                endpoint: endpoint.clone(),
            }))
        }
        (
            D::Unknown {
                endpoint,
                fingerprint,
                ..
            },
            UserChoice::Accept,
        ) => Ok(Resolution::Proceed(StoreUpdate::Pin {
            endpoint: endpoint.clone(),
            fingerprint: *fingerprint,
        })),
        (D::Changed { token, .. }, UserChoice::Replace(given)) if &given == token => {
            Ok(Resolution::Proceed(StoreUpdate::ReplacePin(given)))
        }
        (D::Downgrade { token, .. }, UserChoice::Replace(given)) if &given == token => {
            Ok(Resolution::Proceed(StoreUpdate::AcceptDowngrade(given)))
        }
        (D::Changed { .. } | D::Downgrade { .. }, UserChoice::Replace(_)) => {
            Err(RedeskError::Conflict {
                detail: "replace token does not belong to this decision".into(),
            })
        }
        (D::Changed { .. } | D::Downgrade { .. }, UserChoice::Accept) => Err(RedeskError::invalid(
            "choice",
            "a changed key or downgrade needs an explicit replace",
        )),
        (_, UserChoice::Replace(_)) => Err(RedeskError::invalid(
            "choice",
            "nothing to replace for this decision",
        )),
        // Reject on a blocking decision returned above.
        (_, UserChoice::Reject) => Ok(Resolution::Abort),
    }
}
