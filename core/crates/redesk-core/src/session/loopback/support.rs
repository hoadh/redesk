//! In-memory stand-ins for the platform pieces a session needs when no network or UI exists:
//! a transport factory that hands out pipe ends and a frame sink that counts calls.
//! They carry no protocol logic; real protocols are tested against real servers.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use redesk_secrets::SecretString;

use crate::error::Result;
use crate::session::{
    Clipboard, ConnectTarget, FrameSink, FrameSinkFactory, FrameSource, PointerUpdate, Rect,
    SessionError, SessionPrompts, Transport, TransportFactory, ViewHandle,
};

/// Opens an in-memory pipe instead of a socket and remembers the targets it was asked for
/// (tests assert that TLS/SPN would use the real host name).
#[derive(Debug, Default)]
pub struct LoopbackTransportFactory {
    targets: Mutex<Vec<ConnectTarget>>,
}

impl LoopbackTransportFactory {
    pub fn targets(&self) -> Vec<ConnectTarget> {
        self.targets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[async_trait]
impl TransportFactory for LoopbackTransportFactory {
    async fn open(
        &self,
        target: &ConnectTarget,
        _prompts: &SessionPrompts,
    ) -> std::result::Result<Box<dyn Transport>, SessionError> {
        self.targets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(target.clone());
        let (near, _far) = tokio::io::duplex(4096);
        Ok(Box::new(near))
    }
}

/// Counts what a presenter would receive.
#[derive(Debug, Default)]
pub struct RecordingFrameSink {
    sizes: Mutex<Vec<(u32, u32)>>,
    updates: AtomicUsize,
    pointers: AtomicU32,
}

impl RecordingFrameSink {
    pub fn sizes(&self) -> Vec<(u32, u32)> {
        self.sizes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn updates(&self) -> usize {
        self.updates.load(Ordering::SeqCst)
    }

    pub fn pointer_updates(&self) -> u32 {
        self.pointers.load(Ordering::SeqCst)
    }
}

impl FrameSink for RecordingFrameSink {
    fn set_size(&self, width: u32, height: u32) {
        self.sizes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((width, height));
    }

    fn update(&self, _rects: &[Rect], _source: FrameSource<'_>) {
        self.updates.fetch_add(1, Ordering::SeqCst);
    }

    fn pointer(&self, _update: PointerUpdate) {
        self.pointers.fetch_add(1, Ordering::SeqCst);
    }
}

/// Factory that returns one shared [`RecordingFrameSink`] for every view.
#[derive(Debug, Default)]
pub struct RecordingFrameSinks(pub Arc<RecordingFrameSink>);

impl FrameSinkFactory for RecordingFrameSinks {
    fn create(&self, _view: ViewHandle) -> Result<Arc<dyn FrameSink>> {
        Ok(self.0.clone())
    }
}

/// In-memory text clipboard (the platform clipboard is a P05 concern).
#[derive(Debug, Default)]
pub struct TextClipboard(Mutex<Option<String>>);

impl Clipboard for TextClipboard {
    fn get_text(&self) -> Option<SecretString> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .map(SecretString::from)
    }

    fn set_text(&self, text: SecretString) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(text.expose().clone());
    }
}
