//! Clipboard "do not process" markers set by password managers and similar apps.
//!
//! Content carrying any of them is never forwarded to a remote session. We also tag the text we
//! write for a remote session so Windows clipboard history and cloud sync do not keep it.

use windows::Win32::System::DataExchange::{
    GetClipboardData, IsClipboardFormatAvailable, RegisterClipboardFormatW,
};
use windows::core::{PCWSTR, w};

use super::ClipboardError;
use super::text_clipboard::{OpenClipboardGuard, set_format};
use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

/// Registered clipboard format ids for the exclusion markers.
#[derive(Debug, Clone, Copy)]
pub(super) struct ExclusionFormats {
    exclude_from_monitor: u32,
    can_include_in_history: u32,
    can_upload_to_cloud: u32,
    viewer_ignore: u32,
}

impl ExclusionFormats {
    pub(super) fn register() -> Result<Self, ClipboardError> {
        Ok(Self {
            exclude_from_monitor: register(w!("ExcludeClipboardContentFromMonitorProcessing"))?,
            can_include_in_history: register(w!("CanIncludeInClipboardHistory"))?,
            can_upload_to_cloud: register(w!("CanUploadToCloudClipboard"))?,
            viewer_ignore: register(w!("Clipboard Viewer Ignore"))?,
        })
    }

    /// `true` when the open clipboard content must never leave this machine.
    /// Fails closed: a history marker that cannot be read counts as excluded.
    pub(super) fn is_excluded(&self, _open: &OpenClipboardGuard) -> bool {
        present(self.exclude_from_monitor)
            || present(self.viewer_ignore)
            || (present(self.can_include_in_history)
                && dword(self.can_include_in_history) != Some(1))
    }

    /// Marks the content we just wrote as not for history or cloud sync.
    pub(super) fn mark_private(&self, open: &OpenClipboardGuard) -> Result<(), ClipboardError> {
        let zero = 0u32.to_le_bytes();
        set_format(open, self.can_include_in_history, &zero)?;
        set_format(open, self.can_upload_to_cloud, &zero)
    }
}

fn register(name: PCWSTR) -> Result<u32, ClipboardError> {
    // SAFETY: `name` is a static NUL-terminated wide string from `w!`.
    match unsafe { RegisterClipboardFormatW(name) } {
        0 => Err(windows::core::Error::from_thread().into()),
        id => Ok(id),
    }
}

fn present(format: u32) -> bool {
    // SAFETY: clipboard is open (callers hold the guard); query only.
    unsafe { IsClipboardFormatAvailable(format) }.is_ok()
}

/// Reads a DWORD-valued format; `None` when unreadable.
fn dword(format: u32) -> Option<u32> {
    // SAFETY: clipboard is open (callers hold the guard); the handle stays owned by it.
    let handle = unsafe { GetClipboardData(format) }.ok()?;
    let hglobal = HGLOBAL(handle.0);
    // SAFETY: `hglobal` is the clipboard's own handle for this format.
    if unsafe { GlobalSize(hglobal) } < 4 {
        return None;
    }
    // SAFETY: as above; unlocked below.
    let ptr = unsafe { GlobalLock(hglobal) }.cast::<u8>();
    if ptr.is_null() {
        return None;
    }
    let mut raw = [0u8; 4];
    // SAFETY: the block holds at least 4 readable bytes (checked above).
    unsafe { std::ptr::copy_nonoverlapping(ptr, raw.as_mut_ptr(), 4) };
    // SAFETY: matches the GlobalLock above.
    let _ = unsafe { GlobalUnlock(hglobal) };
    Some(u32::from_le_bytes(raw))
}
