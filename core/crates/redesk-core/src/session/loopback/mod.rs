//! Test-only loopback connector and harness (feature `test-connector`).
//!
//! The loopback connector scripts connect outcomes (succeed, fail auth, present a certificate,
//! panic, drop after N ms) while everything around it is the real manager: profile loading,
//! vault lookup, prompts, the trust hook, the state machine, reconnect and the event bus.
//! It never replaces a protocol; it exists so the manager and the FFI can be tested
//! deterministically, and so C# tests can build one from TOML.

mod config;
mod connector;
mod harness;
mod pattern;
mod support;

pub use config::{AskStep, Behavior, LoopbackConfig, TrustScript};
pub use connector::{AttemptRecord, LoopbackConnector, LoopbackProbe};
pub use harness::{Event, Harness, HarnessOptions};
pub use support::{
    LoopbackTransportFactory, RecordingFrameSink, RecordingFrameSinks, TextClipboard,
};
