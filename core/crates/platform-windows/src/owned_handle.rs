//! RAII wrapper for kernel handles: closed exactly once, also on unwind.

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{CreateEventW, SetEvent};

/// Owns a kernel handle and closes it on drop.
#[derive(Debug)]
pub struct OwnedHandle(HANDLE);

// SAFETY: kernel object handles are process-wide values; waiting on, signaling and closing
// them is thread-safe. The wrapper closes the handle exactly once (in Drop).
unsafe impl Send for OwnedHandle {}
// SAFETY: as above; `&OwnedHandle` only exposes the raw value for wait/signal calls.
unsafe impl Sync for OwnedHandle {}

impl OwnedHandle {
    /// Takes ownership of `handle`.
    ///
    /// # Safety
    /// `handle` must be a valid handle that nothing else will close.
    pub unsafe fn from_raw(handle: HANDLE) -> Self {
        Self(handle)
    }

    /// Creates an unnamed manual-reset event, initially unsignaled.
    pub fn new_manual_reset_event() -> windows_core::Result<Self> {
        // SAFETY: no name, default security; the returned handle is owned by us.
        let handle = unsafe { CreateEventW(None, true, false, None)? };
        Ok(Self(handle))
    }

    pub fn raw(&self) -> HANDLE {
        self.0
    }

    /// Signals the event (only meaningful for event handles).
    pub fn signal(&self) -> windows_core::Result<()> {
        // SAFETY: valid event handle owned by `self`.
        unsafe { SetEvent(self.0) }
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: owned, valid, closed exactly once.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}
