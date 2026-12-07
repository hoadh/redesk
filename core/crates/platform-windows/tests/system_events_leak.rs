//! `WindowsSystemEvents`: start/stop cycles neither hang nor leak handles or GUI objects.
//! Kept in its own test binary: the counters are process-wide, and tests in the same binary run
//! in parallel threads that create windows and handles of their own.
#![cfg(windows)]

use std::time::{Duration, Instant};

use platform_windows::system_events::WindowsSystemEvents;
use redesk_core::session::SystemEvents;
use windows::Win32::System::Threading::{
    GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetGuiResources, GetProcessHandleCount,
};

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
    // Own test binary, so no parallel test shares these process-wide counters; the margin
    // covers lazy OS allocations (thread pool, DXGI) that outlive one cycle.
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
