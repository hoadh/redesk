//! Trust: certificate pins, first-connect confirmations, strongest-security memory and the
//! pure decision table (pin -> chain -> first-connect -> downgrade). See [`trust_decision`].

pub mod fingerprint;
pub mod security_memory;
pub mod tls_pins;
pub mod trust_decision;

pub use fingerprint::{Fingerprint, TrustEndpoint};
pub use security_memory::{RdpSecurity, SecurityLevel, VncSecurity};
pub use tls_pins::{EndpointRecord, PinEntry, TrustStore};
pub use trust_decision::{
    ChainValidation, ReplaceToken, Resolution, StoreUpdate, TrustDecision, TrustInput, UserChoice,
    decide, decide_security_only, resolve,
};
