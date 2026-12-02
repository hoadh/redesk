//! LL keyboard hook against real injected keys (`SendInput`).
//!
//! Safety / isolation:
//! * Keys are only injected while our own top-level test window is verified to be the foreground
//!   window. Injected keys are harmless (letters, arrows, modifiers, Home); the Win key is only
//!   injected while the grab swallows it. A guard releases every key still down at the end.
//! * Every injected event carries `dwExtraInfo = MAGIC`. The hook runs in a test-only filter mode
//!   (`set_test_extra_info_filter`): only tagged events are ever swallowed or forwarded, so the
//!   developer's real typing during the run is never eaten and never counted. The test windows
//!   count only tagged key messages (`GetMessageExtraInfo`).
//!
//! Skip policy (`REDESK_INTERACTIVE_TESTS`):
//! * unset: skipped when `CI` is set (hosted runners have no usable foreground), otherwise runs;
//! * `1`: always runs and a missing foreground FAILS (use on the interactive lab job);
//! * `0`: always skipped.
//!
//! A skip is never silent: it is written straight to stderr (not captured by libtest), so it is
//! visible in CI logs without `--nocapture`.
#![cfg(all(windows, feature = "test-hooks"))]

use std::collections::BTreeSet;
use std::io::Write;
use std::mem::size_of;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use platform_windows::input::grab_policy::{GrabController, GrabPolicy, ReleaseHotkey};
use platform_windows::input::keyboard_hook::{
    HookEvent, KeyboardHook, callback_latencies_ns, inject_hook_panics, set_test_extra_info_filter,
};
use redesk_core::session::InputEvent;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetForegroundWindow, GetMessageExtraInfo, GetWindowThreadProcessId, MSG, PM_REMOVE,
    PeekMessageW, RegisterClassW, SW_SHOW, SetForegroundWindow, ShowWindow, TranslateMessage,
    WINDOW_EX_STYLE, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW,
    WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::w;

/// Tag on every injected event (`dwExtraInfo`); the hook's test filter keys on it.
const MAGIC: usize = 0x5245_4445_534B; // "REDESK"

/// Tagged local key messages our windows received (= injected keys that were *not* swallowed).
static LOCAL_KEYS: AtomicUsize = AtomicUsize::new(0);
/// Keys currently held by injection, released by [`ReleaseAll`].
static HELD: Mutex<BTreeSet<(u16, bool)>> = Mutex::new(BTreeSet::new());

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if matches!(msg, WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP)
        // SAFETY: no arguments; the value belongs to the message being dispatched right now.
        && unsafe { GetMessageExtraInfo() }.0 as usize == MAGIC
    {
        LOCAL_KEYS.fetch_add(1, Ordering::SeqCst);
    }
    // SAFETY: forwards the OS-provided arguments unchanged.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn pump(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        let mut msg = MSG::default();
        // SAFETY: valid out pointer; messages of this thread only.
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            // SAFETY: `msg` was filled by PeekMessageW.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn is_fg(hwnd: HWND) -> bool {
    // SAFETY: no arguments.
    let fg = unsafe { GetForegroundWindow() };
    fg == hwnd
}

fn make_foreground(hwnd: HWND) -> bool {
    for _ in 0..10 {
        if is_fg(hwnd) {
            return true;
        }
        // SAFETY: plain handle/thread-id arguments; attaching input lets SetForegroundWindow
        // pass the foreground lock, and is undone right after.
        unsafe {
            let fg_tid = GetWindowThreadProcessId(GetForegroundWindow(), None);
            let me = GetCurrentThreadId();
            let attached = fg_tid != 0
                && fg_tid != me
                && windows::Win32::System::Threading::AttachThreadInput(me, fg_tid, true).as_bool();
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            if attached {
                let _ = windows::Win32::System::Threading::AttachThreadInput(me, fg_tid, false);
            }
        }
        pump(100);
    }
    is_fg(hwnd)
}

fn create_window() -> HWND {
    // SAFETY: standard window class registration and creation on this thread; the class name is
    // a static wide string and the wndproc has the right signature.
    unsafe {
        let hinst = GetModuleHandleW(None).expect("module").into();
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: w!("RedeskHookTestWindow"),
            ..Default::default()
        };
        RegisterClassW(&class);
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("RedeskHookTestWindow"),
            w!("redesk keyboard hook test (injected keys are harmless)"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            100,
            100,
            420,
            120,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("create test window")
    }
}

fn send_key(sc: u16, ext: bool, down: bool) {
    let mut flags: KEYBD_EVENT_FLAGS = KEYEVENTF_SCANCODE;
    if ext {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: sc,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: MAGIC,
            },
        },
    };
    let mut held = HELD.lock().unwrap();
    if down {
        held.insert((sc, ext));
    } else {
        held.remove(&(sc, ext));
    }
    drop(held);
    // SAFETY: one fully initialised INPUT and its exact size.
    let sent = unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
    assert_eq!(sent, 1, "SendInput blocked (UIPI?)");
}

/// Releases every injected key still down, also when the test panics.
struct ReleaseAll;
impl Drop for ReleaseAll {
    fn drop(&mut self) {
        let keys: Vec<_> = HELD
            .lock()
            .map(|h| h.iter().copied().collect())
            .unwrap_or_default();
        for (sc, ext) in keys {
            send_key(sc, ext, false);
        }
    }
}

/// Foreground check before every injection batch; `Err` = skip, never inject elsewhere.
fn guard_fg(hwnd: HWND) -> Result<(), String> {
    if is_fg(hwnd) {
        Ok(())
    } else {
        Err("test window lost the foreground".into())
    }
}

fn tap(sc: u16, ext: bool) {
    send_key(sc, ext, true);
    send_key(sc, ext, false);
}

/// Waits up to 2 s for `n` events and returns at most `n` (never more, so a stray extra shows
/// up as a leftover in the channel instead of being absorbed into the count).
fn collect(rx: &Receiver<HookEvent>, n: usize) -> Vec<HookEvent> {
    let mut out = Vec::new();
    let end = Instant::now() + Duration::from_secs(2);
    while out.len() < n && Instant::now() < end {
        pump(5);
        while out.len() < n {
            let Ok(e) = rx.try_recv() else { break };
            out.push(e);
        }
    }
    out
}

fn wire(e: &HookEvent) -> (u16, bool, bool) {
    match e.to_input_event() {
        Some(InputEvent::Key {
            scancode,
            extended,
            down,
            ..
        }) => (scancode, extended, down),
        other => panic!("not a key: {other:?}"),
    }
}

fn print_latency() {
    let mut lat = callback_latencies_ns();
    lat.sort_unstable();
    let Some(&max) = lat.last() else { return };
    let pct = |p: usize| lat[(lat.len() * p / 100).min(lat.len() - 1)];
    eprintln!(
        "hook callback latency over {} calls: p50 {} ns, p99 {} ns, max {} ns (target p99 <= 50000 ns)",
        lat.len(),
        pct(50),
        pct(99),
        max
    );
}

fn raw_hook_scenario(hwnd: HWND) -> Result<(), String> {
    let (hook, rx) = KeyboardHook::install(hwnd.0 as isize, 256).map_err(|e| e.to_string())?;

    // Grab on, but the "target" is another window: keys must pass through to us.
    hook.set_target(1);
    hook.set_grab(true).map_err(|e| e.to_string())?;
    guard_fg(hwnd)?;
    let before = LOCAL_KEYS.load(Ordering::SeqCst);
    tap(0x64, false); // F13
    pump(150);
    assert!(
        LOCAL_KEYS.load(Ordering::SeqCst) >= before + 2,
        "F13 passed to the window"
    );
    assert!(
        collect(&rx, 0).is_empty() && rx.try_recv().is_err(),
        "nothing forwarded"
    );

    // Target = our window: swallowed and forwarded.
    hook.set_target(hwnd.0 as isize);
    guard_fg(hwnd)?;
    let before = LOCAL_KEYS.load(Ordering::SeqCst);
    let cases: [(u16, bool, u16); 6] = [
        (0x64, false, 0x7C), // F13 (IMEs never transform it, unlike letters)
        (0x4B, true, 0x25),  // Left arrow
        (0x38, true, 0xA5),  // RAlt / AltGr
        (0x1D, true, 0xA3),  // RCtrl
        (0x5B, true, 0x5B),  // LWin (must never reach the shell)
        (0x1C, true, 0x0D),  // Numpad Enter
    ];
    for (sc, ext, _) in cases {
        guard_fg(hwnd)?;
        tap(sc, ext);
    }
    let got = collect(&rx, cases.len() * 2);
    assert_eq!(got.len(), cases.len() * 2, "all events forwarded: {got:?}");
    for (i, (sc, ext, vk)) in cases.into_iter().enumerate() {
        assert_eq!(wire(&got[2 * i]), (sc, ext, true));
        assert_eq!(wire(&got[2 * i + 1]), (sc, ext, false));
        assert_eq!(got[2 * i].vk, vk, "vk for scancode {sc:#x}");
        assert!(got[2 * i].injected());
    }
    pump(150);
    assert_eq!(
        LOCAL_KEYS.load(Ordering::SeqCst),
        before,
        "grabbed keys never reach the window"
    );

    // Panic inside the hook procedure: contained, the key passes, the hook keeps working.
    guard_fg(hwnd)?;
    let before = LOCAL_KEYS.load(Ordering::SeqCst);
    inject_hook_panics(1);
    tap(0x64, false);
    pump(150);
    assert_eq!(
        LOCAL_KEYS.load(Ordering::SeqCst),
        before + 2,
        "a panicking callback passes the key on"
    );
    assert!(
        rx.try_recv().is_err(),
        "nothing forwarded for the panicked key"
    );
    tap(0x64, false);
    assert_eq!(
        collect(&rx, 2).len(),
        2,
        "hook still swallows after the panic"
    );

    // Burst for the latency statistics (observational): 10 x 50 taps while swallowing.
    for _ in 0..10 {
        guard_fg(hwnd)?;
        for _ in 0..50 {
            tap(0x64, false);
        }
        assert_eq!(collect(&rx, 100).len(), 100);
        pump(20);
        assert!(rx.try_recv().is_err(), "no event beyond the 100 injected");
    }
    print_latency();

    // A key pressed before grab ends stays local on release (no stuck key locally).
    hook.set_grab(false).map_err(|e| e.to_string())?;
    guard_fg(hwnd)?;
    send_key(0x64, false, true);
    hook.set_grab(true).map_err(|e| e.to_string())?;
    send_key(0x64, false, false);
    pump(150);
    // SAFETY: plain key code.
    let a_down = unsafe { GetKeyState(0x7C) } < 0;
    assert!(!a_down, "F13 must not stay down locally");
    assert!(
        rx.try_recv().is_err(),
        "release of a locally pressed key not forwarded"
    );

    // Hook removed again: passes.
    hook.set_grab(false).map_err(|e| e.to_string())?;
    assert!(!hook.is_active());
    guard_fg(hwnd)?;
    let before = LOCAL_KEYS.load(Ordering::SeqCst);
    tap(0x65, false); // F14
    pump(150);
    assert!(LOCAL_KEYS.load(Ordering::SeqCst) >= before + 2);
    assert_eq!(hook.dropped_events(), 0);

    // Forced re-install keeps working.
    hook.set_grab(true).map_err(|e| e.to_string())?;
    hook.reinstall().map_err(|e| e.to_string())?;
    guard_fg(hwnd)?;
    tap(0x65, false);
    assert_eq!(collect(&rx, 2).len(), 2, "events after reinstall");
    Ok(())
}

fn controller_scenario(hwnd: HWND) -> Result<(), String> {
    let mut c = GrabController::new(
        hwnd.0 as isize,
        GrabPolicy::default(),
        ReleaseHotkey::default(),
        false,
    )
    .map_err(|e| e.to_string())?;
    assert!(
        c.set_explicit_grab(true)
            .map_err(|e| e.to_string())?
            .is_empty()
    );
    guard_fg(hwnd)?;
    send_key(0x1D, false, true); // Ctrl
    send_key(0x38, false, true); // Alt
    send_key(0x64, false, true); // F13 (stays down: must be released with the grab)
    let mut events = Vec::new();
    let end = Instant::now() + Duration::from_secs(2);
    while events.len() < 3 && Instant::now() < end {
        pump(5);
        events.extend(c.poll().events);
    }
    assert_eq!(events.len(), 3, "three downs forwarded: {events:?}");

    guard_fg(hwnd)?;
    send_key(0x47, true, true); // Home with Ctrl+Alt = release hotkey
    let mut released = false;
    let mut ups = Vec::new();
    let end = Instant::now() + Duration::from_secs(2);
    while !released && Instant::now() < end {
        pump(5);
        let p = c.poll();
        released = p.grab_released;
        ups.extend(p.events);
    }
    assert!(released, "release hotkey detected");
    let up_keys: BTreeSet<_> = ups
        .iter()
        .filter_map(|e| match e {
            InputEvent::Key {
                scancode,
                extended,
                down: false,
                ..
            } => Some((*scancode, *extended)),
            _ => None,
        })
        .collect();
    assert_eq!(
        up_keys,
        BTreeSet::from([(0x1D, false), (0x38, false), (0x64, false)])
    );
    assert!(!c.is_grabbing(), "hook removed after release");
    // The hook is gone, so physical releases of the grabbed keys reach the local window
    // (harmless: it never saw their presses); nothing is forwarded to the remote again.
    for (sc, ext) in [(0x47, true), (0x38, false), (0x1D, false), (0x64, false)] {
        send_key(sc, ext, false);
    }
    pump(200);
    assert!(c.poll().events.is_empty());

    // H2: grab comes back while another window is foreground. Ctrl was swallowed on press
    // earlier and its release passed locally (hook gone); that must leave no stale state that
    // swallows this press/release pair, which belongs to the other application.
    let other = create_window();
    pump(100);
    if !make_foreground(other) {
        // SAFETY: window created above on this thread.
        unsafe {
            let _ = DestroyWindow(other);
        }
        return Err("could not move the foreground to the second test window".into());
    }
    assert!(
        c.set_explicit_grab(true)
            .map_err(|e| e.to_string())?
            .is_empty()
    );
    guard_fg(other)?;
    let before = LOCAL_KEYS.load(Ordering::SeqCst);
    tap(0x1D, false); // Ctrl
    pump(200);
    let local = LOCAL_KEYS.load(Ordering::SeqCst) - before;
    // SAFETY: plain key code.
    let ctrl_down = unsafe { GetKeyState(0x11) } < 0;
    // SAFETY: window created above on this thread.
    unsafe {
        let _ = DestroyWindow(other);
    }
    assert_eq!(local, 2, "other window sees both Ctrl transitions");
    assert!(!ctrl_down, "Ctrl not stuck");
    assert!(c.poll().events.is_empty(), "nothing forwarded");
    Ok(())
}

/// Writes straight to stderr: libtest captures `eprintln!` of passing tests, this stays visible.
fn visible(msg: &str) {
    let _ = writeln!(std::io::stderr(), "{msg}");
    if std::env::var_os("GITHUB_ACTIONS").is_some() {
        let _ = writeln!(std::io::stdout(), "::warning::{msg}");
    }
}

/// A skip is visible and, with `REDESK_INTERACTIVE_TESTS=1`, a failure.
fn skip(reason: &str) {
    assert!(
        std::env::var("REDESK_INTERACTIVE_TESTS").as_deref() != Ok("1"),
        "keyboard_hook_sendinput cannot run but REDESK_INTERACTIVE_TESTS=1: {reason}"
    );
    visible(&format!("SKIP keyboard_hook_sendinput: {reason}"));
}

/// Clears the hook's test filter even when the test panics.
struct FilterGuard;
impl Drop for FilterGuard {
    fn drop(&mut self) {
        set_test_extra_info_filter(0);
    }
}

#[test]
fn hook_swallows_only_when_grabbed_and_foreground() {
    match std::env::var("REDESK_INTERACTIVE_TESTS").as_deref() {
        Ok("0") => return skip("REDESK_INTERACTIVE_TESTS=0"),
        Ok("1") => {}
        _ if std::env::var_os("CI").is_some() => {
            return skip("CI without REDESK_INTERACTIVE_TESTS=1 (no interactive desktop)");
        }
        _ => {}
    }
    set_test_extra_info_filter(MAGIC);
    let _filter = FilterGuard;
    let _release = ReleaseAll;
    let hwnd = create_window();
    pump(200);
    if !make_foreground(hwnd) {
        // SAFETY: window created above on this thread.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return skip("could not bring the test window to the foreground");
    }
    let raw = raw_hook_scenario(hwnd);
    drop(_release); // release held keys before the next scenario
    let _release = ReleaseAll;
    let ctl = if raw.is_ok() {
        controller_scenario(hwnd)
    } else {
        Ok(())
    };

    drop(_release);
    // SAFETY: window created above on this thread.
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
    for r in [raw, ctl] {
        if let Err(e) = r {
            if e.contains("foreground") {
                skip(&format!("partial, {e}"));
            } else {
                panic!("{e}");
            }
        }
    }
}
