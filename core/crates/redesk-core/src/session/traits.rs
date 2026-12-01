//! Protocol-facing traits. **Provisional until P07 (VNC) lands**, then stabilized (ADR 0002).
//!
//! Why `async-trait`: connectors and sessions are used as `dyn` objects (registry keyed by
//! protocol), and native `async fn` in traits is not dyn-compatible. `async-trait` boxes the
//! returned future, one allocation per connect/run (not per frame or per input event), which is
//! irrelevant next to a network handshake. It is a small, widely audited proc macro.
//!
//! Frames never cross the event bus or FFI: a session pushes pixels straight into its
//! [`FrameSink`].

use std::sync::Arc;

use async_trait::async_trait;

use super::connect_context::ConnectContext;
use super::input::{InputEvent, SessionAction, ViewGeometry};
use super::state::{DisconnectReason, SessionError};
use crate::profile::Protocol;

/// Dirty rectangle in remote-desktop pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Pixels a frame update reads from. The sink must copy what it needs before returning.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum FrameSource<'a> {
    /// The whole remote surface, BGRA8, `stride` bytes per row; `rects` say what changed.
    Bgra {
        width: u32,
        height: u32,
        stride: usize,
        data: &'a [u8],
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PointerUpdate {
    /// The platform default arrow.
    Default,
    Hidden,
    Bitmap {
        width: u32,
        height: u32,
        hot_x: u32,
        hot_y: u32,
        /// BGRA8, premultiplied alpha.
        bgra: Arc<[u8]>,
    },
}

/// Receives decoded frames. Called on the protocol's I/O task: it must not block.
pub trait FrameSink: Send + Sync {
    fn set_size(&self, width: u32, height: u32);
    fn update(&self, rects: &[Rect], source: FrameSource<'_>);
    fn pointer(&self, update: PointerUpdate);
}

/// Opens sessions of one protocol.
#[async_trait]
pub trait ProtocolConnector: Send + Sync {
    fn protocol(&self) -> Protocol;

    /// Handshake up to an established session. The connector must run
    /// [`ConnectContext::trust`] after the TLS / key exchange and **before** sending any
    /// credential, and must stop with the returned error when the verdict is `Abort`.
    async fn connect(&self, ctx: ConnectContext) -> Result<Box<dyn ActiveSession>, SessionError>;
}

/// Non-blocking control surface of a running session. `ActiveSession::run` consumes the session,
/// so input, resize and actions reach it through this handle instead; implementations only
/// enqueue (they are called from the session driver's task).
pub trait SessionControl: Send + Sync {
    fn input(&self, event: InputEvent);
    fn resize(&self, geometry: ViewGeometry);
    fn action(&self, action: SessionAction);

    /// Asks the session to end gracefully (RDP disconnect PDU, SSH `disconnect`, VNC close),
    /// then finish [`ActiveSession::run`] with a reason. Only enqueues. Called when the user
    /// closes the session or the app shuts down; the driver then gives `run` a grace period
    /// (`SessionManagerConfig::close_grace`) before dropping it. Idempotent.
    fn disconnect(&self);
}

#[async_trait]
pub trait ActiveSession: Send {
    /// Handle used to feed input while [`Self::run`] is running.
    fn control(&self) -> Arc<dyn SessionControl>;

    /// Drives the session until it ends. After [`SessionControl::disconnect`] it should end
    /// promptly; dropping the future must still tear the session down (the driver drops it when
    /// the grace period runs out).
    async fn run(self: Box<Self>) -> DisconnectReason;
}
