//! The clipboard STA thread: message-only window, format listener, command pump.
//!
//! The window procedure and the thread entry both run inside `panic_guard`. All clipboard access
//! happens on this thread; other threads talk to it through [`Cmd`] plus a posted wake-up
//! message. Sinks are invoked from this thread, so they must return quickly.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use redesk_core::ids::SessionId;
use redesk_secrets::SecretString;
use windows::Win32::Foundation::{ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, GetClipboardSequenceNumber, RemoveClipboardFormatListener,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_MESSAGE,
    MSG, PostQuitMessage, RegisterClassExW, TranslateMessage, UnregisterClassW, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_APP, WM_CLIPBOARDUPDATE, WM_DESTROY, WNDCLASSEXW,
};
use windows::core::{PCWSTR, w};

use super::ClipboardError;
use super::exclusion_formats::ExclusionFormats;
use super::ownership::{Shared, owned_by};
use super::text_clipboard::{OpenClipboardGuard, ReadText, read_unicode_text, write_unicode_text};
use crate::panic_guard::{guard, spawn_guarded};

/// Posted to wake the pump after a command was queued.
pub(super) const WM_APP_CMD: u32 = WM_APP + 1;
/// Test hook (feature `test-hooks`): makes the window procedure panic, to prove containment.
#[cfg(feature = "test-hooks")]
pub const WM_TEST_PANIC: u32 = WM_APP + 2;
const CLASS_NAME: PCWSTR = w!("RedeskClipboardSta");
const STARTUP_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) enum Cmd {
    SetText {
        session: SessionId,
        text: SecretString,
        reply: Sender<Result<(), ClipboardError>>,
        /// Set by the caller when it gave up waiting: the write must not happen any more.
        cancelled: Arc<AtomicBool>,
    },
    Shutdown,
}

struct Ctx {
    shared: Arc<Shared>,
    rx: Receiver<Cmd>,
    formats: ExclusionFormats,
}

thread_local! {
    static CTX: RefCell<Option<Ctx>> = const { RefCell::new(None) };
}

pub(super) struct StaHandle {
    pub(super) hwnd: isize,
    pub(super) join: std::thread::JoinHandle<()>,
}

pub(super) fn spawn(shared: Arc<Shared>, rx: Receiver<Cmd>) -> Result<StaHandle, ClipboardError> {
    let (ready_tx, ready_rx) = mpsc::channel();
    let panic_tx = ready_tx.clone();
    let join = spawn_guarded(
        "redesk-clipboard-sta",
        move || run(shared, rx, ready_tx),
        move |_| {
            let _ = panic_tx.send(Err(ClipboardError::Stopped));
        },
    )
    .map_err(|_| ClipboardError::Stopped)?;
    match ready_rx.recv_timeout(STARTUP_TIMEOUT) {
        Ok(Ok(hwnd)) => Ok(StaHandle { hwnd, join }),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(ClipboardError::Stopped),
    }
}

fn run(shared: Arc<Shared>, rx: Receiver<Cmd>, ready: Sender<Result<isize, ClipboardError>>) {
    // SAFETY: first COM call on this thread; balanced by CoUninitialize at the end of `run`.
    let com_initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    match setup(shared, rx) {
        Ok(hwnd) => {
            let _ = ready.send(Ok(hwnd.0 as isize));
            pump();
        }
        Err(e) => {
            let _ = ready.send(Err(e));
        }
    }
    CTX.with(|c| *c.borrow_mut() = None);
    // SAFETY: class was registered by this module; fails harmlessly while another bridge's
    // window still uses it.
    let _ = unsafe { UnregisterClassW(CLASS_NAME, None) };
    if com_initialized {
        // SAFETY: balances the successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
}

fn setup(shared: Arc<Shared>, rx: Receiver<Cmd>) -> Result<HWND, ClipboardError> {
    let formats = ExclusionFormats::register()?;
    // SAFETY: querying the current module handle has no preconditions.
    let hinstance = unsafe { GetModuleHandleW(None) }?.into();
    let class = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance,
        lpszClassName: CLASS_NAME,
        ..Default::default()
    };
    // SAFETY: `class` is fully initialised and outlives the call; the name is static.
    if unsafe { RegisterClassExW(&class) } == 0 {
        let err = windows::core::Error::from_thread();
        if err.code() != ERROR_CLASS_ALREADY_EXISTS.to_hresult() {
            return Err(err.into());
        }
    }
    // SAFETY: message-only window of the class registered above, owned by this thread.
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS_NAME,
            w!("redesk-clipboard"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(hinstance),
            None,
        )
    }?;
    CTX.with(|c| {
        *c.borrow_mut() = Some(Ctx {
            shared,
            rx,
            formats,
        })
    });
    // SAFETY: `hwnd` is the live window created above.
    if let Err(e) = unsafe { AddClipboardFormatListener(hwnd) } {
        // SAFETY: destroying our own window on its creating thread.
        let _ = unsafe { DestroyWindow(hwnd) };
        return Err(e.into());
    }
    // Seed the last eligible text from whatever is already on the clipboard (no announcement).
    refresh(hwnd, false);
    Ok(hwnd)
}

fn pump() {
    let mut msg = MSG::default();
    // SAFETY: standard message loop on the thread that owns the window; `msg` is valid.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        // SAFETY: `msg` was filled by GetMessageW.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let handled = guard("clipboard window proc", None, || match msg {
        WM_CLIPBOARDUPDATE => {
            refresh(hwnd, true);
            Some(LRESULT(0))
        }
        WM_APP_CMD => {
            drain_commands(hwnd);
            Some(LRESULT(0))
        }
        #[cfg(feature = "test-hooks")]
        WM_TEST_PANIC => panic!("injected wndproc panic"),
        WM_DESTROY => {
            // SAFETY: ends this thread's message loop.
            unsafe { PostQuitMessage(0) };
            Some(LRESULT(0))
        }
        _ => None,
    });
    match handled {
        Some(result) => result,
        // SAFETY: forwarding an unhandled message with the original arguments.
        None => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn context() -> Option<(Arc<Shared>, ExclusionFormats)> {
    CTX.with(|c| {
        c.try_borrow()
            .ok()?
            .as_ref()
            .map(|c| (c.shared.clone(), c.formats))
    })
}

/// Handles one local change: echo check, exclusion check, size cap, then (optionally) announce.
fn refresh(hwnd: HWND, announce: bool) {
    let Some((shared, formats)) = context() else {
        return;
    };
    // SAFETY: plain queries without pointer arguments.
    let seq = unsafe { GetClipboardSequenceNumber() };
    let process = shared.state().echo.should_process(seq, owned_by(hwnd));
    if process {
        let text = read_eligible(hwnd, &shared, &formats);
        let target = {
            let mut state = shared.state();
            state.last_text = text;
            if announce {
                state.announce_target()
            } else {
                None
            }
        };
        if let Some(sink) = target {
            sink.local_clipboard_changed();
        }
    }
    shared.updates.fetch_add(1, Ordering::Release);
}

/// Local text that may leave the machine, or `None` (absent, excluded, oversized, unreadable).
fn read_eligible(hwnd: HWND, shared: &Shared, formats: &ExclusionFormats) -> Option<SecretString> {
    let open = match OpenClipboardGuard::open(Some(hwnd)) {
        Ok(open) => open,
        Err(error) => {
            tracing::debug!(%error, "clipboard busy, local change skipped");
            return None;
        }
    };
    if formats.is_excluded(&open) {
        tracing::debug!("clipboard content carries an exclusion marker, not forwarded");
        return None;
    }
    match read_unicode_text(&open, shared.config.max_text_chars) {
        ReadText::Text(text) => Some(text),
        ReadText::TooLarge => {
            tracing::debug!(
                max = shared.config.max_text_chars,
                "local clipboard text over cap"
            );
            None
        }
        ReadText::Absent => None,
    }
}

fn drain_commands(hwnd: HWND) {
    loop {
        let cmd = CTX.with(|c| c.try_borrow().ok()?.as_ref()?.rx.try_recv().ok());
        match cmd {
            Some(Cmd::SetText {
                session,
                text,
                reply,
                cancelled,
            }) => {
                let result = if cancelled.load(Ordering::SeqCst) {
                    Err(ClipboardError::Stopped) // the caller already reported a timeout
                } else {
                    write_remote_text(hwnd, session, &text)
                };
                let _ = reply.send(result);
            }
            Some(Cmd::Shutdown) => {
                // SAFETY: our own live window; removing the listener first stops notifications.
                unsafe {
                    let _ = RemoveClipboardFormatListener(hwnd);
                    let _ = DestroyWindow(hwnd);
                }
                return;
            }
            None => return,
        }
    }
}

/// Remote -> local write. Focus is re-checked here, on the thread that serialises all writes.
fn write_remote_text(
    hwnd: HWND,
    session: SessionId,
    text: &SecretString,
) -> Result<(), ClipboardError> {
    let (shared, formats) = context().ok_or(ClipboardError::Stopped)?;
    if shared.state().focused != Some(session) {
        return Err(ClipboardError::NotFocused);
    }
    let open = OpenClipboardGuard::open(Some(hwnd))?;
    write_unicode_text(&open, text.expose())?;
    if let Err(error) = formats.mark_private(&open) {
        tracing::debug!(%error, "could not add history/cloud exclusion markers");
    }
    // SAFETY: plain query; read while still open so no foreign write can intervene.
    let seq = unsafe { GetClipboardSequenceNumber() };
    drop(open);
    let mut state = shared.state();
    state.echo.note_own_write(seq);
    // Remote-origin text must not be offered to other sessions later.
    state.last_text = None;
    Ok(())
}
