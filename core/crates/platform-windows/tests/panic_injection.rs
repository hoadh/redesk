//! Panic injection into window procedures: the process survives, the guard returns the default
//! result and the window keeps working afterwards. (Hook procedure: unit test
//! `keyboard_hook::tests::panic_in_the_hook_proc_*` and the SendInput scenario; render thread:
//! `presenter_lifecycle_warp`.)
#![cfg(all(windows, feature = "test-hooks"))]

use std::ffi::c_void;
use std::sync::mpsc::channel;
use std::time::Duration;

use platform_windows::clipboard::{ClipboardBridge, ClipboardConfig, WM_TEST_PANIC as CLIP_PANIC};
use platform_windows::system_events::{WM_TEST_PANIC as EVENTS_PANIC, WindowsSystemEvents};
use redesk_core::session::{SystemEvent, SystemEvents};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PBT_APMSUSPEND, SendMessageW, WM_POWERBROADCAST};

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

#[test]
fn a_panic_in_the_system_events_wndproc_is_contained() {
    let events = WindowsSystemEvents::start().expect("start");
    let mut rx = events.subscribe();
    let h = hwnd(events.window_handle());
    // SAFETY: the window belongs to `events`, alive here; the message carries no pointers.
    let r = unsafe { SendMessageW(h, EVENTS_PANIC, Some(WPARAM(0)), Some(LPARAM(0))) };
    assert_eq!(r.0, 0, "guard falls back to DefWindowProc, which returns 0");
    for _ in 0..3 {
        // Repeated panics must not wear anything out either.
        // SAFETY: as above.
        unsafe { SendMessageW(h, EVENTS_PANIC, Some(WPARAM(0)), Some(LPARAM(0))) };
    }
    // The window still dispatches real messages.
    // SAFETY: as above.
    unsafe {
        SendMessageW(
            h,
            WM_POWERBROADCAST,
            Some(WPARAM(PBT_APMSUSPEND as usize)),
            Some(LPARAM(0)),
        )
    };
    assert_eq!(rx.try_recv().ok(), Some(SystemEvent::Suspend));
    events.stop(); // joins: the thread is alive and its loop intact
}

#[test]
fn a_panic_in_the_clipboard_wndproc_is_contained() {
    // Only starts the bridge (reads, never writes, the clipboard).
    let bridge = ClipboardBridge::start(ClipboardConfig::default()).expect("bridge starts");
    let h = hwnd(bridge.window_handle());
    // SAFETY: the window belongs to `bridge`, alive here; the message carries no pointers.
    let r = unsafe { SendMessageW(h, CLIP_PANIC, Some(WPARAM(0)), Some(LPARAM(0))) };
    assert_eq!(r.0, 0, "guard falls back to DefWindowProc, which returns 0");
    // The pump still handles its command message: shutdown posts one and joins the thread.
    let (tx, done) = channel();
    std::thread::spawn(move || {
        bridge.shutdown();
        let _ = tx.send(());
    });
    done.recv_timeout(Duration::from_secs(5))
        .expect("clipboard thread still pumps messages after the panic");
}
