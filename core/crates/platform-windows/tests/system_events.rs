//! `WindowsSystemEvents`: synthetic messages reach subscribers, bursts are debounced, and
//! start/stop cycles neither hang nor leak.
#![cfg(windows)]

use std::ffi::c_void;
use std::time::{Duration, Instant};

use platform_windows::system_events::{NETWORK_DEBOUNCE_MS, WM_NETWORK_HINT, WindowsSystemEvents};
use redesk_core::session::{SystemEvent, SystemEvents};
use tokio::sync::broadcast::{Receiver, error::TryRecvError};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::{
    GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetGuiResources, GetProcessHandleCount,
};
use windows::Win32::UI::WindowsAndMessaging::{
    PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, SendMessageW, WM_DISPLAYCHANGE,
    WM_POWERBROADCAST,
};

fn hwnd(events: &WindowsSystemEvents) -> HWND {
    HWND(events.window_handle() as *mut c_void)
}

fn send(events: &WindowsSystemEvents, msg: u32, wparam: usize) {
    // SAFETY: the window belongs to `events`, which is alive; SendMessageW is synchronous and
    // the message carries no pointers.
    unsafe { SendMessageW(hwnd(events), msg, Some(WPARAM(wparam)), Some(LPARAM(0))) };
}

fn drain(rx: &mut Receiver<SystemEvent>, wait: Duration) -> Vec<SystemEvent> {
    let deadline = Instant::now() + wait;
    let mut got = Vec::new();
    while Instant::now() < deadline {
        match rx.try_recv() {
            Ok(e) => got.push(e),
            Err(TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(5)),
            Err(e) => panic!("receiver failed: {e}"),
        }
    }
    got
}

#[test]
fn power_messages_map_to_suspend_resume_without_duplicates() {
    let events = WindowsSystemEvents::start().expect("start");
    let mut rx = events.subscribe();
    send(&events, WM_POWERBROADCAST, PBT_APMSUSPEND as usize);
    send(&events, WM_POWERBROADCAST, PBT_APMSUSPEND as usize);
    send(&events, WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC as usize);
    send(&events, WM_POWERBROADCAST, PBT_APMRESUMESUSPEND as usize);
    send(&events, WM_POWERBROADCAST, 0x7FFF); // unknown subtype: ignored
    assert_eq!(
        drain(&mut rx, Duration::from_millis(100)),
        vec![SystemEvent::Suspend, SystemEvent::Resume]
    );
}

#[test]
fn display_change_is_forwarded() {
    let events = WindowsSystemEvents::start().expect("start");
    let mut rx = events.subscribe();
    send(&events, WM_DISPLAYCHANGE, 32);
    let got = drain(&mut rx, Duration::from_millis(200));
    assert_eq!(got.first(), Some(&SystemEvent::DisplayChanged), "{got:?}");
    // A stale DXGI factory may add AdapterChanged; nothing else is allowed.
    assert!(
        got.iter()
            .skip(1)
            .all(|e| *e == SystemEvent::AdapterChanged),
        "{got:?}"
    );
}

#[test]
fn network_bursts_are_coalesced_into_one_event() {
    let events = WindowsSystemEvents::start().expect("network registration must succeed");
    let mut rx = events.subscribe();
    for _ in 0..10 {
        send(&events, WM_NETWORK_HINT, 0);
    }
    let wait = Duration::from_millis(u64::from(NETWORK_DEBOUNCE_MS) * 3);
    assert_eq!(drain(&mut rx, wait), vec![SystemEvent::NetworkChanged]);
    // A later burst is a new event.
    send(&events, WM_NETWORK_HINT, 0);
    assert_eq!(drain(&mut rx, wait), vec![SystemEvent::NetworkChanged]);
}

#[test]
fn adapter_watch_registers_on_a_normal_desktop() {
    let events = WindowsSystemEvents::start().expect("start");
    // DXGI is present on every supported Windows 11; warn-only fallback exists for odd hosts.
    assert!(events.adapter_watch_active());
}

#[test]
fn stop_is_idempotent_and_ends_events() {
    let events = WindowsSystemEvents::start().expect("start");
    let mut rx = events.subscribe();
    events.stop();
    events.stop();
    assert!(matches!(
        rx.try_recv(),
        Err(TryRecvError::Empty | TryRecvError::Closed)
    ));
}

fn counts() -> (u32, u32, u32) {
    let mut handles = 0u32;
    // SAFETY: current-process pseudo handle and a valid out pointer.
    unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut handles) }.expect("handle count");
    // SAFETY: as above, no pointers.
    let user = unsafe { GetGuiResources(GetCurrentProcess(), GR_USEROBJECTS) };
    // SAFETY: as above.
    let gdi = unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
    (handles, user, gdi)
}

#[test]
fn fifty_start_stop_cycles_do_not_leak() {
    // Warm-up: first start registers the window class and loads DXGI.
    drop(WindowsSystemEvents::start().expect("warm-up"));
    let before = counts();
    let started = Instant::now();
    for i in 0..50 {
        let events = WindowsSystemEvents::start().unwrap_or_else(|e| panic!("start #{i}: {e}"));
        let _rx = events.subscribe();
        drop(events);
    }
    let after = counts();
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "50 cycles took {:?}",
        started.elapsed()
    );
    // Other tests run in parallel threads of this process; allow a little noise.
    assert!(
        after.0 <= before.0 + 8,
        "kernel handles {before:?} -> {after:?}"
    );
    assert!(
        after.1 <= before.1 + 4,
        "user objects {before:?} -> {after:?}"
    );
    assert!(
        after.2 <= before.2 + 4,
        "gdi objects {before:?} -> {after:?}"
    );
}
