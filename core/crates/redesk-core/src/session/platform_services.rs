//! Services the platform crate supplies to the portable core.
//!
//! Rule of two: a member exists only while something in the core consumes it.
//! * `frame_sinks`: consumed by `SessionManager::open_in_view`, which turns the opaque view
//!   handle from the UI into a sink.
//! * `clipboard`: consumed by every connector's clipboard channel (via `ConnectContext`).
//! * `system_events`: consumed by every session driver (reconnect) and by connectors.
//!
//! Anything else (file dialogs, notifications, ...) is added when a second consumer appears.

use std::fmt;
use std::sync::Arc;

use redesk_secrets::SecretString;

use super::system_events::SystemEvents;
use super::traits::FrameSink;
use crate::error::Result;

/// Opaque identifier of a UI view (for example a swap-chain panel registered by the shell).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ViewHandle(pub u64);

pub trait FrameSinkFactory: Send + Sync {
    fn create(&self, view: ViewHandle) -> Result<Arc<dyn FrameSink>>;
}

/// Text clipboard. Content is secret-grade (passwords get copied): it is exchanged as
/// [`SecretString`] so it can never reach a log line through `Debug`.
pub trait Clipboard: Send + Sync {
    fn get_text(&self) -> Option<SecretString>;
    fn set_text(&self, text: SecretString);
}

/// Clipboard that holds nothing and ignores writes (headless runs, tests).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoClipboard;

impl Clipboard for NoClipboard {
    fn get_text(&self) -> Option<SecretString> {
        None
    }
    fn set_text(&self, _text: SecretString) {}
}

#[derive(Clone)]
pub struct PlatformServices {
    pub frame_sinks: Arc<dyn FrameSinkFactory>,
    pub clipboard: Arc<dyn Clipboard>,
    pub system_events: Arc<dyn SystemEvents>,
}

impl fmt::Debug for PlatformServices {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlatformServices").finish_non_exhaustive()
    }
}
