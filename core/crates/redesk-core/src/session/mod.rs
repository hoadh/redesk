//! Session layer: state machine, per-session task, reconnect, trust hook, credentials.
//!
//! Flow of one session (all on a task spawned by [`SessionManager::open`]):
//!
//! 1. load and validate the profile;
//! 2. open the transport (direct TCP or SSH tunnel);
//! 3. `ProtocolConnector::connect`, which runs the trust check through [`TrustHook`] after TLS
//!    and only then resolves credentials through the lazy [`CredentialSource`] (vault entry
//!    bound to the profile's current host/port/user, else a prompt), if the negotiated security
//!    needs any;
//! 4. `ActiveSession::run` until it reports a [`DisconnectReason`]; then the
//!    [`ReconnectPolicy`] decides.
//!
//! **Stable since 2026-12-10** (P04, after VNC became the second real connector): the traits
//! and types in `traits.rs`, `input.rs`, `transport.rs` and `connect_context.rs` are the connector
//! contract (`docs/reference/connector-contract.md`). Additive changes (a new
//! `#[non_exhaustive]` variant, a new `ConnectContext` field, a new default trait method) need a
//! reviewed PR. Removing, renaming or changing the meaning of a member needs an ADR 0002 note.
//! Frames never travel through the event bus: a session writes into its [`FrameSink`].
//!
//! The `test-connector` feature adds [`loopback`]: a scripted connector that drives this real
//! manager flow for tests. It exercises the manager and the FFI; it is **not** a stand-in for a
//! protocol (protocol behavior is only ever tested against real servers).

mod blocking;
mod cancel;
mod connect_context;
mod credentials;
mod driver;
mod input;
#[cfg(feature = "test-connector")]
pub mod loopback;
mod manager;
mod platform_services;
mod profile_service;
mod prompt_router;
mod reconnect_policy;
mod session_core;
mod state;
mod system_events;
mod traits;
mod transport;
mod trust_hook;

pub use cancel::CancelToken;
pub use connect_context::{ConnectContext, SessionEvents, SessionPrompts};
pub use credentials::{CredentialResolver, CredentialSource, ResolvedCredentials, SavePolicy};
pub use input::{
    ControlMsg, ControlQueue, InputEvent, MAX_QUEUED, PushOutcome, SessionAction, ViewGeometry,
};
pub use manager::{
    DEFAULT_CLOSE_GRACE, DEFAULT_STABLE_CONNECTION, SessionInfo, SessionManager,
    SessionManagerConfig, SessionManagerDeps,
};
pub use platform_services::{
    Clipboard, FrameSinkFactory, NoClipboard, PlatformServices, ViewHandle,
};
pub use profile_service::ProfileService;
pub use reconnect_policy::{GiveUp, Jitter, ReconnectConfig, ReconnectDecision, ReconnectPolicy};
pub use session_core::{SessionCore, StateObserver};
pub use state::{DisconnectCode, DisconnectReason, SessionError, SessionState};
pub use system_events::{ManualSystemEvents, SystemEvent, SystemEvents};
pub use traits::{
    ActiveSession, FrameSink, FrameSource, PointerUpdate, ProtocolConnector, Rect, SessionControl,
};
pub use transport::{
    ConnectTarget, DirectTransportFactory, Transport, TransportFactory, TransportOpener,
    TunnelProvider, Via,
};
pub use trust_hook::{TrustCheckInput, TrustHook, TrustVerdict};
