//! Raw CF_UNICODETEXT read/write on an open clipboard, plus the per-session `Clipboard` adapter.
//!
//! Clipboard text is secret-grade: never logged, only lengths. Buffers that held it are wiped.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use redesk_core::ids::SessionId;
use redesk_core::session::Clipboard;
use redesk_secrets::SecretString;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};

use super::{ClipboardError, Inner, SessionClipboardSink};

pub(super) const CF_UNICODETEXT: u32 = 13;
const OPEN_ATTEMPTS: u32 = 10;

/// RAII "clipboard is open" token. Other apps hold the clipboard briefly, so opening retries
/// with a small backoff (worst case about 220 ms) and never blocks longer.
pub(super) struct OpenClipboardGuard(());

impl OpenClipboardGuard {
    pub(super) fn open(owner: Option<HWND>) -> Result<Self, ClipboardError> {
        let mut delay = Duration::from_millis(2);
        for attempt in 0..OPEN_ATTEMPTS {
            // SAFETY: `owner` is null or a window of this process; the call has no other inputs.
            if unsafe { OpenClipboard(owner) }.is_ok() {
                return Ok(Self(()));
            }
            if attempt + 1 < OPEN_ATTEMPTS {
                std::thread::sleep(delay);
                delay = (delay * 2).min(Duration::from_millis(40));
            }
        }
        Err(ClipboardError::Busy)
    }
}

impl Drop for OpenClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: this guard exists only while this thread holds the clipboard open.
        let _ = unsafe { CloseClipboard() };
    }
}

pub(super) enum ReadText {
    Absent,
    TooLarge,
    Text(SecretString),
}

/// Reads CF_UNICODETEXT. Text longer than `max_chars` UTF-16 units is rejected, not truncated
/// (a truncated password would be worse than none).
pub(super) fn read_unicode_text(_open: &OpenClipboardGuard, max_chars: usize) -> ReadText {
    // SAFETY: clipboard is open (guard); format query has no pointer arguments.
    if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) }.is_err() {
        return ReadText::Absent;
    }
    // SAFETY: clipboard is open; the returned handle stays owned by the clipboard.
    let Ok(handle) = (unsafe { GetClipboardData(CF_UNICODETEXT) }) else {
        return ReadText::Absent;
    };
    let hglobal = HGLOBAL(handle.0);
    // SAFETY: `hglobal` is the clipboard's own memory handle for this format.
    let size = unsafe { GlobalSize(hglobal) };
    if size > (max_chars.saturating_add(1)).saturating_mul(2) {
        return ReadText::TooLarge;
    }
    // SAFETY: as above; the lock is released below on every path.
    let ptr = unsafe { GlobalLock(hglobal) }.cast::<u16>();
    if ptr.is_null() {
        return ReadText::Absent;
    }
    // SAFETY: GlobalLock yields at least `size` readable bytes; movable global memory is
    // at least 8-byte aligned, so reading `size / 2` u16 units is in bounds and aligned.
    let units = unsafe { std::slice::from_raw_parts(ptr, size / 2) };
    let len = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    let result = if len == 0 {
        ReadText::Absent
    } else if len > max_chars {
        ReadText::TooLarge
    } else {
        ReadText::Text(SecretString::from(String::from_utf16_lossy(&units[..len])))
    };
    // SAFETY: matches the successful GlobalLock above.
    let _ = unsafe { GlobalUnlock(hglobal) };
    result
}

/// Copies `bytes` into a new movable global block (ownership passes to the clipboard on success).
pub(super) fn alloc_global(bytes: &[u8]) -> Result<HGLOBAL, ClipboardError> {
    // SAFETY: plain allocation; freed below on failure or taken over by the clipboard.
    let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) }?;
    // SAFETY: `hglobal` was just allocated and is movable.
    let ptr = unsafe { GlobalLock(hglobal) }.cast::<u8>();
    if ptr.is_null() {
        // SAFETY: allocated above and not shared.
        let _ = unsafe { GlobalFree(Some(hglobal)) };
        return Err(ClipboardError::Os(0));
    }
    // SAFETY: the block holds `bytes.len()` writable bytes and cannot overlap `bytes`.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len()) };
    // SAFETY: matches the GlobalLock above.
    let _ = unsafe { GlobalUnlock(hglobal) };
    Ok(hglobal)
}

/// Hands `bytes` to the clipboard under `format` (immediate rendering).
pub(super) fn set_format(
    _open: &OpenClipboardGuard,
    format: u32,
    bytes: &[u8],
) -> Result<(), ClipboardError> {
    let hglobal = alloc_global(bytes)?;
    // SAFETY: clipboard is open; on success the system owns `hglobal`.
    match unsafe { SetClipboardData(format, Some(HANDLE(hglobal.0))) } {
        Ok(_) => Ok(()),
        Err(e) => {
            // SAFETY: SetClipboardData failed, so we still own the block.
            let _ = unsafe { GlobalFree(Some(hglobal)) };
            Err(e.into())
        }
    }
}

/// Replaces the clipboard content with `text` (the clipboard must be opened with our window).
pub(super) fn write_unicode_text(
    open: &OpenClipboardGuard,
    text: &str,
) -> Result<(), ClipboardError> {
    let mut bytes: Vec<u8> = text
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    // SAFETY: clipboard is open with our window as owner.
    let emptied = unsafe { EmptyClipboard() };
    let result = emptied
        .map_err(ClipboardError::from)
        .and_then(|()| set_format(open, CF_UNICODETEXT, &bytes));
    bytes.fill(0);
    std::hint::black_box(&bytes);
    result
}

/// The `on_local_change` subscription of one session's clipboard, shared with the bridge as the
/// session's announcement sink.
#[derive(Default)]
pub(super) struct NotifySlot(Mutex<Option<Arc<dyn Fn() + Send + Sync>>>);

impl NotifySlot {
    fn set(&self, notify: Arc<dyn Fn() + Send + Sync>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(notify);
    }
}

impl SessionClipboardSink for NotifySlot {
    fn local_clipboard_changed(&self) {
        // Clone out of the lock: the callback must not run while it is held.
        let notify = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(notify) = notify {
            notify();
        }
    }
}

/// `Clipboard` view of the bridge for one session: reads answer only while the session is
/// focused, writes are accepted only while it is focused, and `on_local_change` notifies only
/// while it is focused. Created per connection attempt by [`PlatformClipboard::for_session`];
/// registers itself as the session's announcement sink and removes that registration when
/// dropped (unless a newer clipboard of the same session replaced it, e.g. after a reconnect).
pub struct SessionClipboard {
    pub(super) inner: Arc<Inner>,
    pub(super) session: SessionId,
    pub(super) slot: Arc<NotifySlot>,
}

impl SessionClipboard {
    pub(super) fn new(inner: Arc<Inner>, session: SessionId) -> Self {
        let slot = Arc::new(NotifySlot::default());
        inner.attach_session(session, slot.clone());
        Self {
            inner,
            session,
            slot,
        }
    }
}

impl Drop for SessionClipboard {
    fn drop(&mut self) {
        let mine: Arc<dyn SessionClipboardSink> = self.slot.clone();
        self.inner.detach_sink_if_current(self.session, &mine);
    }
}

impl std::fmt::Debug for SessionClipboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionClipboard")
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

impl Clipboard for SessionClipboard {
    fn get_text(&self) -> Option<SecretString> {
        self.inner.text_for_session(self.session)
    }

    fn set_text(&self, text: SecretString) {
        if let Err(error) = self.inner.set_text_from_session(self.session, &text) {
            tracing::debug!(session = %self.session, %error, "remote clipboard text not applied");
        }
    }

    fn on_local_change(&self, notify: Arc<dyn Fn() + Send + Sync>) {
        self.slot.set(notify);
    }
}

/// The clipboard handed to the session manager (`PlatformServices::clipboard`). It holds and
/// accepts nothing itself; every session gets its own focus-gated [`SessionClipboard`] through
/// `for_session`, so a background session can never read or announce local clipboard content.
pub struct PlatformClipboard {
    pub(super) inner: Arc<Inner>,
}

impl std::fmt::Debug for PlatformClipboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlatformClipboard").finish_non_exhaustive()
    }
}

impl Clipboard for PlatformClipboard {
    fn get_text(&self) -> Option<SecretString> {
        None
    }

    fn set_text(&self, _text: SecretString) {}

    fn for_session(&self, session: SessionId) -> Option<Arc<dyn Clipboard>> {
        Some(Arc::new(SessionClipboard::new(self.inner.clone(), session)))
    }
}
