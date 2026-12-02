//! Wake-up signal from producers (protocol threads, UI) to the render thread.
//!
//! A manual-reset event the render thread can wait on together with its stop event and the
//! swapchain's frame-latency object. `notify` is a cheap atomic when a wake is already pending
//! and one `SetEvent` otherwise; it never blocks.

use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::ResetEvent;

use crate::owned_handle::OwnedHandle;

#[derive(Debug)]
pub struct WakeSignal {
    event: OwnedHandle,
    pending: AtomicBool,
}

impl WakeSignal {
    pub fn new() -> windows_core::Result<Self> {
        Ok(Self {
            event: OwnedHandle::new_manual_reset_event()?,
            pending: AtomicBool::new(false),
        })
    }

    pub fn notify(&self) {
        if !self.pending.swap(true, Ordering::AcqRel)
            && let Err(e) = self.event.signal()
        {
            tracing::error!(error = %e, "failed to signal render wake event");
        }
    }

    /// Render thread: clears the signal, then the caller reads the shared state. Order matters:
    /// reset the event first, clear `pending` second. A `notify` racing in between skips its
    /// `SetEvent`, but its data was written before and is seen by the read that follows.
    pub fn consume(&self) {
        // SAFETY: valid event handle owned by `self.event`.
        if let Err(e) = unsafe { ResetEvent(self.event.raw()) } {
            tracing::error!(error = %e, "failed to reset render wake event");
        }
        self.pending.store(false, Ordering::Release);
    }

    pub fn raw(&self) -> HANDLE {
        self.event.raw()
    }
}
