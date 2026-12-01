//! Strongest-security memory: the best security level ever negotiated with an endpoint.
//!
//! A later, weaker negotiation is a downgrade (an attacker stripping NLA / TLS) and is blocked
//! until the user deliberately accepts it. The level is generic (`protocol`, `rank`, `label`) so
//! the decision table does not know protocol details; each protocol supplies its ordering here
//! (RDP, VNC) or in its own phase (SSH key types: P08).

use serde::{Deserialize, Serialize};

use crate::profile::model::Protocol;

/// One negotiated security level. Higher `rank` is stronger within the same protocol.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SecurityLevel {
    pub protocol: Protocol,
    pub rank: u8,
    /// Stable machine label for display keys and logs, e.g. `hybrid-ex`.
    pub label: String,
}

impl SecurityLevel {
    pub fn new(protocol: Protocol, rank: u8, label: impl Into<String>) -> Self {
        Self {
            protocol,
            rank,
            label: label.into(),
        }
    }

    /// True when `self` (negotiated now) is weaker than `stored`. Levels of different protocols
    /// are incomparable and fail closed (treated as a downgrade).
    pub fn is_downgrade_from(&self, stored: &SecurityLevel) -> bool {
        self.protocol != stored.protocol || self.rank < stored.rank
    }
}

/// RDP security protocols, weakest to strongest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RdpSecurity {
    /// Legacy RDP security layer (no TLS).
    Standard,
    Tls,
    /// CredSSP / NLA.
    Hybrid,
    /// CredSSP with early user authorization.
    HybridEx,
}

impl RdpSecurity {
    pub fn level(self) -> SecurityLevel {
        let (rank, label) = match self {
            Self::Standard => (0, "standard"),
            Self::Tls => (1, "tls"),
            Self::Hybrid => (2, "hybrid"),
            Self::HybridEx => (3, "hybrid-ex"),
        };
        SecurityLevel::new(Protocol::Rdp, rank, label)
    }
}

/// VNC security types, weakest to strongest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum VncSecurity {
    None,
    VncAuth,
    VeNCryptTls,
    VeNCryptX509,
}

impl VncSecurity {
    pub fn level(self) -> SecurityLevel {
        let (rank, label) = match self {
            Self::None => (0, "none"),
            Self::VncAuth => (1, "vnc-auth"),
            Self::VeNCryptTls => (2, "vencrypt-tls"),
            Self::VeNCryptX509 => (3, "vencrypt-x509"),
        };
        SecurityLevel::new(Protocol::Vnc, rank, label)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rdp_and_vnc_orderings_match_rank() {
        let rdp = [
            RdpSecurity::Standard,
            RdpSecurity::Tls,
            RdpSecurity::Hybrid,
            RdpSecurity::HybridEx,
        ];
        let vnc = [
            VncSecurity::None,
            VncSecurity::VncAuth,
            VncSecurity::VeNCryptTls,
            VncSecurity::VeNCryptX509,
        ];
        for pair in rdp.windows(2) {
            assert!(pair[0].level().is_downgrade_from(&pair[1].level()));
            assert!(!pair[1].level().is_downgrade_from(&pair[0].level()));
        }
        for pair in vnc.windows(2) {
            assert!(pair[0].level().is_downgrade_from(&pair[1].level()));
            assert!(!pair[1].level().is_downgrade_from(&pair[0].level()));
        }
        let same = RdpSecurity::Hybrid.level();
        assert!(!same.is_downgrade_from(&same));
    }

    #[test]
    fn different_protocols_fail_closed() {
        assert!(
            VncSecurity::VeNCryptX509
                .level()
                .is_downgrade_from(&RdpSecurity::Standard.level())
        );
    }
}
