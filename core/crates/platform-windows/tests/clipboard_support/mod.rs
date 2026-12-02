//! Shared helpers for the clipboard integration tests.
//!
//! The clipboard is global to the desktop session, so every test takes [`ClipboardSession`],
//! which serialises tests in one binary (cargo runs test binaries one after another) and saves
//! and restores the previous clipboard text on drop, also when the test panics.
#![allow(
    dead_code,
    reason = "each test binary uses a different subset of the helpers"
)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use platform_windows::clipboard::SessionClipboardSink;
use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, GetClipboardOwner,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
use windows::core::{HSTRING, PCWSTR};

const CF_UNICODETEXT: u32 = 13;
static CLIPBOARD_LOCK: Mutex<()> = Mutex::new(());

/// Exclusive use of the real clipboard; restores the previous text when dropped.
pub struct ClipboardSession {
    saved: Option<String>,
    _lock: MutexGuard<'static, ()>,
}

impl ClipboardSession {
    pub fn begin() -> Self {
        let lock = CLIPBOARD_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Self {
            saved: read_text(),
            _lock: lock,
        }
    }
}

impl Drop for ClipboardSession {
    fn drop(&mut self) {
        match &self.saved {
            Some(text) => write_other_app(text, &[]),
            None => {
                let _open = Open::new();
                // SAFETY: clipboard is open through `_open`.
                let _ = unsafe { EmptyClipboard() };
            }
        }
    }
}

/// Opens the clipboard without an owner window (like an ordinary other application).
struct Open;

impl Open {
    fn new() -> Self {
        for _ in 0..200 {
            // SAFETY: no owner window; closed in Drop.
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Self;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("test could not open the clipboard");
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: this value only exists while the clipboard is open on this thread.
        let _ = unsafe { CloseClipboard() };
    }
}

fn format_id(name: &str) -> u32 {
    let name = HSTRING::from(name);
    // SAFETY: HSTRING is NUL-terminated and outlives the call.
    unsafe { RegisterClipboardFormatW(PCWSTR(name.as_ptr())) }
}

fn put(format: u32, bytes: &[u8]) {
    // SAFETY: plain allocation; ownership passes to the clipboard on success.
    let h = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) }.expect("GlobalAlloc");
    // SAFETY: freshly allocated movable block of `bytes.len()` bytes.
    unsafe {
        let p = GlobalLock(h).cast::<u8>();
        assert!(!p.is_null());
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(h);
    }
    // SAFETY: clipboard is open (callers hold `Open`).
    unsafe { SetClipboardData(format, Some(HANDLE(h.0))) }.expect("SetClipboardData");
}

/// Marker formats a password manager would add.
pub enum Extra<'a> {
    /// Format present with a one-byte payload.
    Marker(&'a str),
    /// Format present with a DWORD payload.
    Dword(&'a str, u32),
}

/// Writes `text` plus `extras` the way another application would.
pub fn write_other_app(text: &str, extras: &[Extra<'_>]) {
    let _open = Open::new();
    // SAFETY: clipboard is open.
    unsafe { EmptyClipboard() }.expect("EmptyClipboard");
    let bytes: Vec<u8> = text
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    put(CF_UNICODETEXT, &bytes);
    for extra in extras {
        match extra {
            Extra::Marker(name) => put(format_id(name), &[1]),
            Extra::Dword(name, v) => put(format_id(name), &v.to_le_bytes()),
        }
    }
}

/// Empties the clipboard (start of a test, before the bridge exists).
pub fn clear_clipboard() {
    let _open = Open::new();
    // SAFETY: clipboard is open through `_open`.
    let _ = unsafe { EmptyClipboard() };
}

pub fn read_text() -> Option<String> {
    let _open = Open::new();
    // SAFETY: clipboard is open.
    unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) }.ok()?;
    // SAFETY: clipboard is open; handle stays owned by it.
    let h = HGLOBAL(unsafe { GetClipboardData(CF_UNICODETEXT) }.ok()?.0);
    // SAFETY: `h` is the clipboard's own block; locked while reading, then unlocked.
    unsafe {
        let size = GlobalSize(h);
        let p = GlobalLock(h).cast::<u16>();
        if p.is_null() {
            return None;
        }
        let units = std::slice::from_raw_parts(p, size / 2);
        let len = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        let text = String::from_utf16_lossy(&units[..len]);
        let _ = GlobalUnlock(h);
        Some(text)
    }
}

/// `true` when every format on the clipboard yields data right now. A delayed-render format
/// (data promised by an owner window, rendered on demand) would fail here for an owner that never
/// answers `WM_RENDERFORMAT`, which is the dangling state the bridge must never leave behind.
pub fn every_format_has_data() -> bool {
    let _open = Open::new();
    let mut format = 0u32;
    loop {
        // SAFETY: clipboard is open through `_open`.
        format = unsafe { EnumClipboardFormats(format) };
        if format == 0 {
            return true;
        }
        // SAFETY: clipboard is open; the handle stays owned by it and is only tested.
        if unsafe { GetClipboardData(format) }.is_err() {
            return false;
        }
    }
}

/// `true` when some window of THIS process owns the clipboard.
pub fn owned_by_this_process() -> bool {
    // SAFETY: plain query.
    let Ok(owner) = (unsafe { GetClipboardOwner() }) else {
        return false;
    };
    let mut pid = 0u32;
    // SAFETY: `owner` is a window handle returned by the OS; `pid` is a valid out pointer.
    unsafe { GetWindowThreadProcessId(owner, Some(&mut pid)) };
    // SAFETY: plain query.
    pid == unsafe { GetCurrentProcessId() }
}

pub fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Counts announcements delivered to one fake session.
#[derive(Default)]
pub struct CountingSink(pub AtomicUsize);

impl CountingSink {
    pub fn count(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

impl SessionClipboardSink for CountingSink {
    fn local_clipboard_changed(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}
