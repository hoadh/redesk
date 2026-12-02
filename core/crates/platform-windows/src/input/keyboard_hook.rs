//! `WH_KEYBOARD_LL` manager for the grab (fullscreen / explicit grab) keyboard path.
//!
//! * The hook lives on its own thread with its own message loop (an LL hook is called on the
//!   thread that installed it, so a busy UI thread can never trip the ~300 ms OS timeout).
//! * The callback does no work beyond copying `(vk, scancode, flags, time)` into a bounded
//!   channel and deciding swallow vs pass: swallow only while grab is on **and** the target
//!   window is foreground. It runs under `panic_guard` and never logs key contents.
//! * The hook is installed only while grab is on ([`KeyboardHook::set_grab`]), so every grab
//!   toggle is also a fresh install (the OS silently removes a hook that timed out).
//!   [`KeyboardHook::reinstall`] forces one when the consumer suspects removal.
//! * Not interceptable by any hook: Ctrl+Alt+Del (SAS) and Win+L. They pass through; use the
//!   `SendCtrlAltDel` session action. Keys swallowed on press are swallowed on release and the
//!   other way round (a key pressed before grab stays local), so neither side sticks.
//! * Only one hook per process; [`KeyboardHook::install`] fails if one exists.

use std::sync::RwLock;
use std::sync::atomic::{
    AtomicBool, AtomicI64, AtomicIsize, AtomicU32, AtomicU64, AtomicUsize, Ordering,
};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use redesk_core::session::InputEvent;
use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetForegroundWindow, GetMessageW, HHOOK, KBDLLHOOKSTRUCT, MSG, PM_NOREMOVE,
    PeekMessageW, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WM_APP, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use super::scancode::os_to_wire;
use crate::panic_guard::{guard, spawn_guarded};

/// Name of the hook thread (the panic hook must not write a dump on it).
pub(crate) const HOOK_THREAD_NAME: &str = "redesk-kbd-hook";
const WM_SET_GRAB: u32 = WM_APP + 1;
const WM_REINSTALL: u32 = WM_APP + 2;
const LLKHF_EXTENDED: u32 = 0x01;
const LLKHF_INJECTED: u32 = 0x10;
const LATENCY_SLOTS: usize = 4096;
const INSTALL_TIMEOUT: Duration = Duration::from_secs(2);

// Process-wide state read by the hook callback (it has no user-data pointer). Atomics only,
// except the sender slot, which is read with `try_read` so the callback never blocks.
static CREATED: AtomicBool = AtomicBool::new(false);
static HOOK_ACTIVE: AtomicBool = AtomicBool::new(false);
static GRAB: AtomicBool = AtomicBool::new(false);
static TARGET_HWND: AtomicIsize = AtomicIsize::new(0);
static SENDER: RwLock<Option<SyncSender<HookEvent>>> = RwLock::new(None);
/// Per-VK bitmaps (256 bits): key-down swallowed / key-down passed locally.
static SWALLOWED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static PASSED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static FULL_DROPS: AtomicU64 = AtomicU64::new(0);
/// Test-only: when non-zero, only events whose `dwExtraInfo` equals it are considered at all
/// (swallowed / forwarded / tracked); every other key, e.g. the developer's real typing during an
/// interactive test, passes through untouched.
#[cfg(any(test, feature = "test-hooks"))]
static TEST_ONLY_EXTRA_INFO: AtomicUsize = AtomicUsize::new(0);
/// Test-only: the next N callbacks panic inside the guarded body (panic-containment proof).
#[cfg(any(test, feature = "test-hooks"))]
static TEST_PANICS: AtomicU32 = AtomicU32::new(0);
/// Test-only: replaces `GetForegroundWindow` while not `isize::MIN`.
#[cfg(any(test, feature = "test-hooks"))]
static TEST_FOREGROUND: AtomicIsize = AtomicIsize::new(isize::MIN);
static QPC_FREQ: AtomicI64 = AtomicI64::new(0);
static LAT_NS: [AtomicU32; LATENCY_SLOTS] = [const { AtomicU32::new(0) }; LATENCY_SLOTS];
static LAT_COUNT: AtomicUsize = AtomicUsize::new(0);

/// One raw key transition copied out of the hook callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookEvent {
    pub vk: u16,
    /// Scancode as Windows reports it (see `scancode::os_to_wire`).
    pub scancode: u16,
    pub flags: u32,
    /// OS event time in ms (`GetTickCount` base): start of the input-latency measurement.
    pub time: u32,
    pub down: bool,
    /// `dwExtraInfo` of the event (injectors tag their events with it; real keys carry 0).
    pub extra_info: usize,
}

impl HookEvent {
    pub fn extended(&self) -> bool {
        self.flags & LLKHF_EXTENDED != 0
    }

    pub fn injected(&self) -> bool {
        self.flags & LLKHF_INJECTED != 0
    }

    /// Core input event (`text` is resolved separately). `None` for fake shifts / unknown keys.
    pub fn to_input_event(&self) -> Option<InputEvent> {
        let (scancode, extended) = os_to_wire(self.scancode, self.extended())?;
        Some(InputEvent::Key {
            scancode,
            extended,
            down: self.down,
            text: None,
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum HookError {
    #[error("a keyboard hook already exists in this process")]
    AlreadyInstalled,
    #[error("hook thread failed: {0}")]
    Thread(String),
    #[error("SetWindowsHookEx failed: {0}")]
    Install(windows::core::Error),
    #[error("hook thread did not confirm in time")]
    Timeout,
}

/// Handle to the hook thread. Dropping it uninstalls the hook and joins the thread.
#[derive(Debug)]
pub struct KeyboardHook {
    thread_id: u32,
    join: Option<JoinHandle<()>>,
}

impl KeyboardHook {
    /// Starts the hook thread (no hook yet; see [`Self::set_grab`]). `target_hwnd` is the
    /// top-level window that must be foreground for keys to be swallowed. Returns the receiver
    /// for forwarded events; `capacity` bounds the channel.
    pub fn install(
        target_hwnd: isize,
        capacity: usize,
    ) -> Result<(Self, Receiver<HookEvent>), HookError> {
        if CREATED.swap(true, Ordering::SeqCst) {
            return Err(HookError::AlreadyInstalled);
        }
        let (tx, rx) = sync_channel(capacity.max(16));
        reset_shared_state(target_hwnd, tx);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let spawned = spawn_guarded(
            HOOK_THREAD_NAME,
            move || thread_main(ready_tx),
            |m| tracing::error!(panic = %m, "keyboard hook thread died"),
        );
        let join = match spawned {
            Ok(j) => j,
            Err(e) => {
                release_shared_state();
                return Err(HookError::Thread(e.to_string()));
            }
        };
        match ready_rx.recv_timeout(INSTALL_TIMEOUT) {
            Ok(thread_id) => Ok((
                Self {
                    thread_id,
                    join: Some(join),
                },
                rx,
            )),
            Err(_) => {
                release_shared_state();
                Err(HookError::Timeout)
            }
        }
    }

    /// Changes which window must be foreground for swallowing (0 = never swallow).
    pub fn set_target(&self, hwnd: isize) {
        TARGET_HWND.store(hwnd, Ordering::SeqCst);
    }

    /// Grab on = install the LL hook (fresh); off = uninstall it. Returns once the thread
    /// confirmed. Turning grab off stops swallowing immediately.
    pub fn set_grab(&self, on: bool) -> Result<(), HookError> {
        GRAB.store(on, Ordering::SeqCst);
        self.post(WM_SET_GRAB, usize::from(on))?;
        self.wait_active(on)
    }

    /// Re-creates the hook if grab is on (the OS drops hooks whose callback timed out).
    pub fn reinstall(&self) -> Result<(), HookError> {
        if !GRAB.load(Ordering::SeqCst) {
            return Ok(());
        }
        HOOK_ACTIVE.store(false, Ordering::SeqCst);
        self.post(WM_REINSTALL, 0)?;
        self.wait_active(true)
    }

    pub fn is_active(&self) -> bool {
        HOOK_ACTIVE.load(Ordering::SeqCst)
    }

    /// Events dropped because the channel was full (consumer too slow).
    pub fn dropped_events(&self) -> u64 {
        FULL_DROPS.load(Ordering::Relaxed)
    }

    fn post(&self, msg: u32, wparam: usize) -> Result<(), HookError> {
        // SAFETY: plain thread-message post to our own hook thread; no pointers involved.
        unsafe { PostThreadMessageW(self.thread_id, msg, WPARAM(wparam), LPARAM(0)) }
            .map_err(|e| HookError::Thread(e.to_string()))
    }

    fn wait_active(&self, want: bool) -> Result<(), HookError> {
        let start = Instant::now();
        while HOOK_ACTIVE.load(Ordering::SeqCst) != want {
            if start.elapsed() > INSTALL_TIMEOUT {
                return Err(HookError::Timeout);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }
}

impl Drop for KeyboardHook {
    fn drop(&mut self) {
        GRAB.store(false, Ordering::SeqCst);
        // SAFETY: plain thread-message post; a failure means the thread already exited.
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        release_shared_state();
    }
}

/// Test hook: from now on only events whose `dwExtraInfo` equals `tag` are swallowed/forwarded
/// (0 = off). Lets an interactive test inject keys without ever touching real typing.
#[cfg(feature = "test-hooks")]
pub fn set_test_extra_info_filter(tag: usize) {
    TEST_ONLY_EXTRA_INFO.store(tag, Ordering::SeqCst);
}

/// Test hook: the next `n` hook callbacks panic (contained by the guard, the key passes).
#[cfg(feature = "test-hooks")]
pub fn inject_hook_panics(n: u32) {
    TEST_PANICS.store(n, Ordering::SeqCst);
}

/// Drains forwarded events without blocking.
pub fn drain(rx: &Receiver<HookEvent>, out: &mut Vec<HookEvent>) {
    while let Ok(e) = rx.try_recv() {
        out.push(e);
    }
}

/// `true` when the channel is disconnected (hook manager gone).
pub fn is_disconnected(rx: &Receiver<HookEvent>) -> bool {
    matches!(rx.try_recv(), Err(TryRecvError::Disconnected))
}

fn reset_shared_state(target: isize, tx: SyncSender<HookEvent>) {
    for w in SWALLOWED.iter().chain(PASSED.iter()) {
        w.store(0, Ordering::SeqCst);
    }
    GRAB.store(false, Ordering::SeqCst);
    HOOK_ACTIVE.store(false, Ordering::SeqCst);
    FULL_DROPS.store(0, Ordering::SeqCst);
    LAT_COUNT.store(0, Ordering::SeqCst);
    TARGET_HWND.store(target, Ordering::SeqCst);
    let mut freq = 0i64;
    // SAFETY: valid out pointer to a local.
    let _ = unsafe { QueryPerformanceFrequency(&mut freq) };
    QPC_FREQ.store(freq.max(1), Ordering::SeqCst);
    *SENDER.write().unwrap_or_else(|p| p.into_inner()) = Some(tx);
}

/// Forgets which keys were swallowed / passed. Called when the hook is uninstalled: a key whose
/// down was swallowed and whose up then passes locally (the hook was gone) must not leave a
/// stale bit that swallows a later, unrelated key-up.
fn clear_key_state() {
    for w in SWALLOWED.iter().chain(PASSED.iter()) {
        w.store(0, Ordering::SeqCst);
    }
}

fn release_shared_state() {
    *SENDER.write().unwrap_or_else(|p| p.into_inner()) = None;
    HOOK_ACTIVE.store(false, Ordering::SeqCst);
    CREATED.store(false, Ordering::SeqCst);
}

fn thread_main(ready: std::sync::mpsc::Sender<u32>) {
    // SAFETY: adjusts the priority of the current thread only.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
    let mut msg = MSG::default();
    // SAFETY: forces creation of this thread's message queue so PostThreadMessage works.
    let _ = unsafe { PeekMessageW(&mut msg, None, WM_APP, WM_APP, PM_NOREMOVE) };
    // SAFETY: no arguments.
    let _ = ready.send(unsafe { GetCurrentThreadId() });
    let mut hook: Option<HHOOK> = None;
    loop {
        // SAFETY: `msg` is a valid out pointer; null HWND = any message of this thread.
        let got = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if got.0 <= 0 {
            break; // WM_QUIT or error
        }
        match msg.message {
            WM_SET_GRAB | WM_REINSTALL => {
                unhook(&mut hook);
                if msg.message == WM_SET_GRAB && msg.wParam.0 == 0 {
                    // Grab off. (Not on reinstall-while-grabbed: the remote still waits for the
                    // releases of keys swallowed so far.)
                    clear_key_state();
                }
                if msg.message == WM_REINSTALL || msg.wParam.0 == 1 {
                    hook = install_hook();
                }
                HOOK_ACTIVE.store(hook.is_some(), Ordering::SeqCst);
                if hook.is_none() && GRAB.load(Ordering::SeqCst) {
                    GRAB.store(false, Ordering::SeqCst);
                }
            }
            _ => {}
        }
    }
    unhook(&mut hook);
    HOOK_ACTIVE.store(false, Ordering::SeqCst);
}

fn install_hook() -> Option<HHOOK> {
    // SAFETY: `hook_proc` has the HOOKPROC signature and lives for the whole process; the hmod
    // is this module (an LL hook with thread id 0 needs a module handle).
    let result = unsafe {
        let hmod = GetModuleHandleW(None).map(|m| HINSTANCE(m.0)).ok();
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), hmod, 0)
    };
    match result {
        Ok(h) => Some(h),
        Err(e) => {
            tracing::error!(error = %e, "SetWindowsHookEx(WH_KEYBOARD_LL) failed");
            None
        }
    }
}

fn unhook(hook: &mut Option<HHOOK>) {
    if let Some(h) = hook.take() {
        // SAFETY: `h` was returned by SetWindowsHookEx on this thread and is unhooked once.
        if let Err(e) = unsafe { UnhookWindowsHookEx(h) } {
            tracing::warn!(error = %e, "UnhookWindowsHookEx failed");
        }
    }
}

fn bit(map: &[AtomicU64; 4], vk: u8) -> (&AtomicU64, u64) {
    (&map[usize::from(vk >> 6)], 1u64 << (vk & 63))
}

fn now_ticks() -> i64 {
    let mut t = 0i64;
    // SAFETY: valid out pointer to a local.
    let _ = unsafe { QueryPerformanceCounter(&mut t) };
    t
}

/// Consumes one injected panic, if any. (Manual CAS: `fetch_update` is deprecated on 1.99.)
#[cfg(any(test, feature = "test-hooks"))]
fn take_test_panic() -> bool {
    let mut cur = TEST_PANICS.load(Ordering::SeqCst);
    while cur > 0 {
        match TEST_PANICS.compare_exchange(cur, cur - 1, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return true,
            Err(actual) => cur = actual,
        }
    }
    false
}

fn foreground_hwnd() -> isize {
    #[cfg(any(test, feature = "test-hooks"))]
    {
        let fake = TEST_FOREGROUND.load(Ordering::Relaxed);
        if fake != isize::MIN {
            return fake;
        }
    }
    // SAFETY: no arguments; returns null when there is no foreground window.
    unsafe { GetForegroundWindow() }.0 as isize
}

/// The callback body: swallow (`true`) or pass (`false`). Zero allocation, no locks.
fn decide(code: i32, wparam: WPARAM, lparam: LPARAM) -> bool {
    const HC_ACTION: i32 = 0;
    if code != HC_ACTION || lparam.0 == 0 {
        return false;
    }
    let down = match wparam.0 as u32 {
        WM_KEYDOWN | WM_SYSKEYDOWN => true,
        WM_KEYUP | WM_SYSKEYUP => false,
        _ => return false,
    };
    // SAFETY: for HC_ACTION the OS passes a valid KBDLLHOOKSTRUCT in `lparam`, alive for the call.
    let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
    #[cfg(any(test, feature = "test-hooks"))]
    {
        let only = TEST_ONLY_EXTRA_INFO.load(Ordering::Relaxed);
        if only != 0 && kb.dwExtraInfo != only {
            return false;
        }
        if take_test_panic() {
            panic!("injected keyboard hook panic");
        }
    }
    let vk = (kb.vkCode & 0xFF) as u8;
    let (swallowed_word, mask) = bit(&SWALLOWED, vk);
    let (passed_word, _) = bit(&PASSED, vk);
    let swallow = if down {
        let active = GRAB.load(Ordering::Relaxed) && {
            let target = TARGET_HWND.load(Ordering::Relaxed);
            target != 0 && foreground_hwnd() == target
        };
        if active {
            swallowed_word.fetch_or(mask, Ordering::Relaxed);
            passed_word.fetch_and(!mask, Ordering::Relaxed);
        } else {
            passed_word.fetch_or(mask, Ordering::Relaxed);
            // This press stays local, so its release must too: drop a stale swallowed bit left
            // by an earlier grab (otherwise the other app sees a down without its up).
            swallowed_word.fetch_and(!mask, Ordering::Relaxed);
        }
        active
    } else {
        passed_word.fetch_and(!mask, Ordering::Relaxed);
        swallowed_word.fetch_and(!mask, Ordering::Relaxed) & mask != 0
    };
    if swallow {
        forward(HookEvent {
            vk: u16::from(vk),
            scancode: kb.scanCode as u16,
            flags: kb.flags.0,
            time: kb.time,
            down,
            extra_info: kb.dwExtraInfo,
        });
    }
    swallow
}

fn forward(event: HookEvent) {
    let sent = match SENDER.try_read() {
        Ok(slot) => slot.as_ref().map(|tx| tx.try_send(event).is_ok()),
        Err(_) => None,
    };
    if sent != Some(true) {
        FULL_DROPS.fetch_add(1, Ordering::Relaxed);
    }
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let start = now_ticks();
    let swallow = guard("ll_keyboard_hook", false, || decide(code, wparam, lparam));
    let elapsed = now_ticks() - start;
    let ns = (elapsed.saturating_mul(1_000_000_000) / QPC_FREQ.load(Ordering::Relaxed).max(1))
        .clamp(0, i64::from(u32::MAX));
    let slot = LAT_COUNT.fetch_add(1, Ordering::Relaxed) % LATENCY_SLOTS;
    LAT_NS[slot].store(ns as u32, Ordering::Relaxed);
    if swallow {
        LRESULT(1)
    } else {
        // SAFETY: forwards the OS-provided arguments unchanged; the hook handle is ignored.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }
}

/// Callback durations in ns for the last (up to 4096) invocations, unsorted. Observational
/// metric: target p99 <= 50 us.
pub fn callback_latencies_ns() -> Vec<u32> {
    let n = LAT_COUNT.load(Ordering::Relaxed).min(LATENCY_SLOTS);
    LAT_NS[..n]
        .iter()
        .map(|v| v.load(Ordering::Relaxed))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// The hook state is process-wide: serialize the tests that drive it.
    static SERIAL: Mutex<()> = Mutex::new(());
    const TARGET: isize = 0x1000;
    const OTHER: isize = 0x2000;
    const VK_CTRL: u32 = 0xA2;

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        let g = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        TEST_ONLY_EXTRA_INFO.store(0, Ordering::SeqCst);
        TEST_PANICS.store(0, Ordering::SeqCst);
        TEST_FOREGROUND.store(isize::MIN, Ordering::SeqCst);
        GRAB.store(false, Ordering::SeqCst);
        TARGET_HWND.store(TARGET, Ordering::SeqCst);
        clear_key_state();
        g
    }

    /// Feeds one key transition through the real callback body; `true` = swallowed.
    fn key(vk: u32, down: bool) -> bool {
        let kb = KBDLLHOOKSTRUCT {
            vkCode: vk,
            scanCode: 0x1D,
            flags: Default::default(),
            time: 0,
            dwExtraInfo: 0,
        };
        let msg = if down { WM_KEYDOWN } else { WM_KEYUP };
        decide(0, WPARAM(msg as usize), LPARAM((&raw const kb) as isize))
    }

    fn set_fg(hwnd: isize) {
        TEST_FOREGROUND.store(hwnd, Ordering::SeqCst);
    }

    #[test]
    fn swallows_only_when_grabbed_and_foreground() {
        let _s = serial();
        set_fg(TARGET);
        assert!(!key(0x41, true), "grab off: pass");
        assert!(!key(0x41, false));
        GRAB.store(true, Ordering::SeqCst);
        assert!(key(0x41, true), "grab on + foreground: swallow");
        assert!(key(0x41, false), "release of a swallowed key is swallowed");
        set_fg(OTHER);
        assert!(!key(0x41, true), "not foreground: pass");
        assert!(!key(0x41, false));
    }

    #[test]
    fn stale_swallowed_bit_does_not_swallow_a_later_release() {
        // H2: Ctrl was swallowed, the grab ended while it was held (the up passed locally with
        // the hook gone), then grab came back while another window is foreground.
        let _s = serial();
        GRAB.store(true, Ordering::SeqCst);
        set_fg(TARGET);
        assert!(key(VK_CTRL, true));
        // Grab off (no hook): the up passes without ever reaching `decide`. The bit is stale.
        GRAB.store(false, Ordering::SeqCst);
        GRAB.store(true, Ordering::SeqCst);
        set_fg(OTHER);
        assert!(!key(VK_CTRL, true), "press in another window passes");
        assert!(!key(VK_CTRL, false), "and its release must pass too");
    }

    #[test]
    fn uninstall_clears_both_bitmaps() {
        let _s = serial();
        GRAB.store(true, Ordering::SeqCst);
        set_fg(TARGET);
        assert!(key(VK_CTRL, true));
        assert!(key(0x41, true));
        clear_key_state(); // what the hook thread does on grab off
        for w in SWALLOWED.iter().chain(PASSED.iter()) {
            assert_eq!(w.load(Ordering::SeqCst), 0);
        }
        // A release that arrives after the clear (grab on again, other window) passes.
        set_fg(OTHER);
        assert!(!key(VK_CTRL, false));
    }

    #[test]
    fn extra_info_filter_ignores_untagged_keys() {
        let _s = serial();
        GRAB.store(true, Ordering::SeqCst);
        set_fg(TARGET);
        TEST_ONLY_EXTRA_INFO.store(0xABCD, Ordering::SeqCst);
        assert!(!key(0x41, true), "untagged real key is never swallowed");
        assert!(!key(0x41, false));
        TEST_ONLY_EXTRA_INFO.store(0, Ordering::SeqCst);
    }

    #[test]
    fn panic_in_the_hook_proc_is_contained_and_the_key_passes() {
        let _s = serial();
        GRAB.store(true, Ordering::SeqCst);
        set_fg(TARGET);
        TEST_PANICS.store(1, Ordering::SeqCst);
        let kb = KBDLLHOOKSTRUCT {
            vkCode: 0x41,
            scanCode: 0x1E,
            flags: Default::default(),
            time: 0,
            dwExtraInfo: 0,
        };
        let lp = LPARAM((&raw const kb) as isize);
        // SAFETY: calls the real extern "system" hook procedure with a valid struct; no hook is
        // installed, so CallNextHookEx(None, ..) just returns 0.
        let r = unsafe { hook_proc(0, WPARAM(WM_KEYDOWN as usize), lp) };
        assert_eq!(r, LRESULT(0), "panicking callback must pass the key on");
        // The process survived; the next callback works normally (swallows).
        // SAFETY: as above.
        let r = unsafe { hook_proc(0, WPARAM(WM_KEYDOWN as usize), lp) };
        assert_eq!(r, LRESULT(1));
    }
}
