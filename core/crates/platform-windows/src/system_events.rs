//! [`SystemEvents`] from the OS: power, network, display and GPU-adapter changes.
//!
//! One dedicated thread owns a hidden **top-level** window (message-only windows do not receive
//! the `WM_POWERBROADCAST` / `WM_DISPLAYCHANGE` broadcasts) and runs its message loop. Sources:
//! * `WM_POWERBROADCAST` -> `Suspend` / `Resume` (consecutive duplicates are dropped; Windows
//!   sends both `RESUMEAUTOMATIC` and `RESUMESUSPEND` after a user-initiated wake),
//! * `WM_DISPLAYCHANGE` -> `DisplayChanged`,
//! * `NotifyNetworkConnectivityHintChange` -> `NetworkChanged`. The callback runs on a pool
//!   thread and only posts a message; the window thread coalesces a burst into one event with a
//!   [`NETWORK_DEBOUNCE_MS`] timer,
//! * DXGI adapters-changed event -> `AdapterChanged` (also when `WM_DISPLAYCHANGE` finds the
//!   factory stale).
//!
//! Every window procedure, callback and the thread entry run under [`crate::panic_guard`].

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use redesk_core::error::RedeskError;
use redesk_core::session::{SystemEvent, SystemEvents};
use tokio::sync::broadcast;
use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WAIT_FAILED, WPARAM};
use windows::Win32::Foundation::{WAIT_OBJECT_0, WIN32_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    CancelMibChangeNotify2, NotifyNetworkConnectivityHintChange,
};
use windows::Win32::Networking::WinSock::NL_NETWORK_CONNECTIVITY_HINT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateEventW, INFINITE};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
    GetWindowLongPtrW, KillTimer, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx,
    PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, PM_REMOVE, PeekMessageW,
    PostMessageW, PostQuitMessage, QS_ALLINPUT, RegisterClassW, SetTimer, SetWindowLongPtrW,
    TranslateMessage, WM_APP, WM_DESTROY, WM_DISPLAYCHANGE, WM_NCCREATE, WM_NCDESTROY,
    WM_POWERBROADCAST, WM_QUIT, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_OVERLAPPED,
};
use windows_core::w;

use crate::adapter_watch::AdapterWatch;
use crate::owned_handle::OwnedHandle;
use crate::panic_guard::{guard, guard_wndproc, spawn_guarded};

/// Window message the network callback posts; tests may post it to simulate a network change.
pub const WM_NETWORK_HINT: u32 = WM_APP + 1;
/// Test hook (feature `test-hooks`): makes the window procedure panic, to prove containment.
#[cfg(feature = "test-hooks")]
pub const WM_TEST_PANIC: u32 = WM_APP + 3;
/// Window message asking the thread to shut down (not `WM_CLOSE`, which other processes send).
const WM_STOP: u32 = WM_APP + 2;
/// A burst of network notifications within this window yields one `NetworkChanged`.
pub const NETWORK_DEBOUNCE_MS: u32 = 500;
const NETWORK_TIMER_ID: usize = 1;
const START_TIMEOUT: Duration = Duration::from_secs(5);
const CHANNEL_CAPACITY: usize = 32;

/// Result of the window thread's start-up, sent back to [`WindowsSystemEvents::start`].
struct Started {
    hwnd: isize,
    adapter_watch: bool,
}

/// Per-window state; touched only by the window thread (hence `Cell`/`RefCell`).
struct WndState {
    tx: broadcast::Sender<SystemEvent>,
    last_power: Cell<Option<SystemEvent>>,
    network_pending: Cell<bool>,
    network_handle: Cell<HANDLE>,
    adapters: RefCell<Option<AdapterWatch>>,
}

impl WndState {
    fn emit(&self, event: SystemEvent) {
        tracing::debug!(?event, "system event");
        // No receiver is fine: nobody is subscribed yet.
        let _ = self.tx.send(event);
    }

    fn power(&self, event: SystemEvent) {
        if self.last_power.replace(Some(event)) != Some(event) {
            self.emit(event);
        }
    }

    fn adapters_changed(&self) {
        self.emit(SystemEvent::AdapterChanged);
        let mut watch = self.adapters.borrow_mut();
        if let Some(w) = watch.as_mut()
            && let Err(e) = w.rearm()
        {
            tracing::warn!(error = %e, "DXGI adapter watch lost");
            *watch = None;
        }
    }

    fn display_changed(&self) {
        self.emit(SystemEvent::DisplayChanged);
        let stale = self
            .adapters
            .borrow()
            .as_ref()
            .is_some_and(|w| !w.is_current());
        if stale {
            self.adapters_changed();
        }
    }
}

/// Real [`SystemEvents`] source. Dropping it (or [`Self::stop`]) unregisters everything and
/// joins the thread.
#[derive(Debug)]
pub struct WindowsSystemEvents {
    tx: broadcast::Sender<SystemEvent>,
    hwnd: isize,
    adapter_watch: bool,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl WindowsSystemEvents {
    /// Starts the window thread. Fails when the window or the network registration fails; a
    /// missing DXGI adapter watch only logs (see [`Self::adapter_watch_active`]).
    pub fn start() -> Result<Self, RedeskError> {
        let (tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        let (ready_tx, ready_rx) = mpsc::channel::<Result<Started, String>>();
        let panic_tx = ready_tx.clone();
        let thread_tx = tx.clone();
        let handle = spawn_guarded(
            "redesk-system-events",
            move || run(thread_tx, &ready_tx),
            move |message| {
                let _ = panic_tx.send(Err(format!("window thread panicked: {message}")));
            },
        )
        .map_err(|e| RedeskError::io("start system events thread", &e))?;

        match ready_rx.recv_timeout(START_TIMEOUT) {
            Ok(Ok(started)) => Ok(Self {
                tx,
                hwnd: started.hwnd,
                adapter_watch: started.adapter_watch,
                thread: Mutex::new(Some(handle)),
            }),
            Ok(Err(detail)) => {
                let _ = handle.join();
                Err(RedeskError::internal(format!("system events: {detail}")))
            }
            // The thread is wedged: detach it rather than hang the caller.
            Err(_) => Err(RedeskError::internal("system events: start timed out")),
        }
    }

    /// Raw `HWND` of the hidden window, for diagnostics and for tests that post synthetic
    /// messages. Not valid after [`Self::stop`].
    pub fn window_handle(&self) -> isize {
        self.hwnd
    }

    /// Whether the DXGI adapters-changed registration succeeded at start-up.
    pub fn adapter_watch_active(&self) -> bool {
        self.adapter_watch
    }

    /// Unregisters the sources, destroys the window and joins the thread. Idempotent.
    pub fn stop(&self) {
        let handle = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some(handle) = handle else { return };
        // SAFETY: PostMessageW is thread-safe; a dead window just makes it fail, and the join
        // below returns anyway because the thread exits when its window is gone.
        let _ = unsafe {
            PostMessageW(
                Some(HWND(self.hwnd as *mut c_void)),
                WM_STOP,
                WPARAM(0),
                LPARAM(0),
            )
        };
        let _ = handle.join();
    }
}

impl Drop for WindowsSystemEvents {
    fn drop(&mut self) {
        self.stop();
    }
}

impl SystemEvents for WindowsSystemEvents {
    fn subscribe(&self) -> broadcast::Receiver<SystemEvent> {
        self.tx.subscribe()
    }
}

fn register_class() -> Result<(), String> {
    static REGISTERED: OnceLock<Result<(), String>> = OnceLock::new();
    REGISTERED
        .get_or_init(|| {
            // SAFETY: querying the current module handle has no preconditions.
            let instance = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
            let class = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: HINSTANCE(instance.0),
                lpszClassName: w!("RedeskSystemEventsWindow"),
                ..Default::default()
            };
            // SAFETY: `class` is fully initialised and its strings are 'static.
            if unsafe { RegisterClassW(&class) } == 0 {
                return Err(windows_core::Error::from_thread().to_string());
            }
            Ok(())
        })
        .clone()
}

/// Thread body: build window + sources, report, pump messages, tear everything down.
fn run(tx: broadcast::Sender<SystemEvent>, ready: &mpsc::Sender<Result<Started, String>>) {
    let state = Box::into_raw(Box::new(WndState {
        tx,
        last_power: Cell::new(None),
        network_pending: Cell::new(false),
        network_handle: Cell::new(HANDLE::default()),
        adapters: RefCell::new(None),
    }));
    // SAFETY: `state` was just created by Box::into_raw and is freed only below, after the
    // window (the only other user) is gone.
    let outcome = unsafe { setup(state) };
    match outcome {
        Ok((hwnd, event)) => {
            // SAFETY: as above; shared access only, interior mutability inside.
            let adapter_watch = unsafe { &*state }.adapters.borrow().is_some();
            let _ = ready.send(Ok(Started {
                hwnd: hwnd.0 as isize,
                adapter_watch,
            }));
            // SAFETY: `state` outlives the loop; `event` is valid until it is dropped below.
            unsafe { pump(&*state, &event) };
            // A failed wait ends the pump with the window alive: destroy it (cancels the network
            // registration via WM_DESTROY) before `state` is freed. Harmless when already gone.
            // SAFETY: our own window, destroyed from its creating thread.
            let _ = unsafe { DestroyWindow(hwnd) };
        }
        Err(detail) => {
            let _ = ready.send(Err(detail));
        }
    }
    // SAFETY: the window is destroyed (loop ended or setup failed), so nothing else can reach
    // `state`; reclaiming the box drops the adapter watch (unregisters it).
    drop(unsafe { Box::from_raw(state) });
}

/// Creates the window and the network / adapter registrations.
///
/// # Safety
/// `state` must point to a live `WndState` that outlives the window.
unsafe fn setup(state: *mut WndState) -> Result<(HWND, OwnedHandle), String> {
    register_class()?;
    // SAFETY: no preconditions.
    let instance = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
    // SAFETY: class registered above; `state` is passed as the creation parameter and read back
    // in WM_NCCREATE. Top-level (no parent) and never shown.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("RedeskSystemEventsWindow"),
            w!("redesk system events"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(HINSTANCE(instance.0)),
            Some(state as *const c_void),
        )
    }
    .map_err(|e| format!("create window: {e}"))?;

    let fail = |detail: String| {
        // SAFETY: `hwnd` was created above on this thread.
        let _ = unsafe { DestroyWindow(hwnd) };
        detail
    };
    // SAFETY: auto-reset, unnamed, unsignaled event; ownership goes to the wrapper.
    let event = unsafe { CreateEventW(None, false, false, None) }
        .map(|h| unsafe { OwnedHandle::from_raw(h) })
        .map_err(|e| fail(format!("create event: {e}")))?;

    let mut network = HANDLE::default();
    // SAFETY: the callback is an `extern "system"` fn that stays valid; the context is the
    // window handle value (not dereferenced); `network` receives the registration handle.
    let status = unsafe {
        NotifyNetworkConnectivityHintChange(
            Some(network_hint_callback),
            Some(hwnd.0 as *const c_void),
            false,
            &mut network,
        )
    };
    if status != WIN32_ERROR(0) {
        return Err(fail(format!(
            "network notification: Win32 error {}",
            status.0
        )));
    }
    // SAFETY: `state` is live (caller contract).
    let state_ref = unsafe { &*state };
    state_ref.network_handle.set(network);
    match AdapterWatch::new(event.raw()) {
        Ok(watch) => *state_ref.adapters.borrow_mut() = Some(watch),
        Err(e) => tracing::warn!(error = %e, "DXGI adapter watch unavailable"),
    }
    Ok((hwnd, event))
}

/// Message loop; returns on `WM_QUIT` (posted when the window is destroyed).
fn pump(state: &WndState, adapter_event: &OwnedHandle) {
    loop {
        let handles = [adapter_event.raw()];
        // SAFETY: `handles` is a valid slice of an event handle that outlives the call.
        let wait = unsafe {
            MsgWaitForMultipleObjectsEx(Some(&handles), INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
        };
        if wait == WAIT_FAILED {
            tracing::error!("system events wait failed; stopping");
            return;
        }
        if wait == WAIT_OBJECT_0 {
            guard("adapter-event", (), || state.adapters_changed());
        }
        let mut msg = MSG::default();
        // SAFETY: standard message pump on the thread that owns the window.
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            if msg.message == WM_QUIT {
                return;
            }
            // SAFETY: `msg` was filled by PeekMessageW.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

unsafe extern "system" fn network_hint_callback(
    context: *const c_void,
    _hint: NL_NETWORK_CONNECTIVITY_HINT,
) {
    guard("network-hint-callback", (), || {
        let hwnd = HWND(context as *mut c_void);
        // SAFETY: PostMessageW is thread-safe; if the window is already gone it just fails.
        let _ = unsafe { PostMessageW(Some(hwnd), WM_NETWORK_HINT, WPARAM(0), LPARAM(0)) };
    });
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    guard_wndproc("system-events", hwnd, msg, wparam, lparam, || {
        if msg == WM_NCCREATE {
            // SAFETY: for WM_NCCREATE `lparam` points to the CREATESTRUCTW; its creation
            // parameter is the `WndState` pointer passed to CreateWindowExW.
            unsafe {
                let create = &*(lparam.0 as *const CREATESTRUCTW);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
            }
        } else if msg == WM_NCDESTROY {
            // SAFETY: detaches the state pointer; no message uses it afterwards.
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
        } else {
            // SAFETY: the pointer was stored by WM_NCCREATE and stays valid until WM_NCDESTROY.
            let state =
                unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const WndState).as_ref() };
            if let Some(state) = state {
                return dispatch(state, hwnd, msg, wparam, lparam);
            }
        }
        // SAFETY: forwards the OS-provided arguments unchanged.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    })
}

fn dispatch(state: &WndState, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_POWERBROADCAST => {
            match wparam.0 as u32 {
                PBT_APMSUSPEND => state.power(SystemEvent::Suspend),
                PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => state.power(SystemEvent::Resume),
                _ => {}
            }
            LRESULT(1) // TRUE: request granted / notification handled
        }
        WM_DISPLAYCHANGE => {
            state.display_changed();
            LRESULT(0)
        }
        WM_NETWORK_HINT => {
            if !state.network_pending.replace(true) {
                // SAFETY: timer on our own window; resolved in WM_TIMER.
                if unsafe { SetTimer(Some(hwnd), NETWORK_TIMER_ID, NETWORK_DEBOUNCE_MS, None) } == 0
                {
                    // No timer: emit immediately rather than lose the event.
                    state.network_pending.set(false);
                    state.emit(SystemEvent::NetworkChanged);
                }
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == NETWORK_TIMER_ID => {
            // SAFETY: kills the timer created above.
            let _ = unsafe { KillTimer(Some(hwnd), NETWORK_TIMER_ID) };
            state.network_pending.set(false);
            state.emit(SystemEvent::NetworkChanged);
            LRESULT(0)
        }
        #[cfg(feature = "test-hooks")]
        WM_TEST_PANIC => panic!("injected wndproc panic"),
        WM_STOP => {
            // SAFETY: destroying our own window from its thread.
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            let handle = state.network_handle.replace(HANDLE::default());
            if !handle.is_invalid() {
                // SAFETY: handle from NotifyNetworkConnectivityHintChange, cancelled once. The
                // callback only posts a message, so waiting for it cannot deadlock.
                let _ = unsafe { CancelMibChangeNotify2(handle) };
            }
            // SAFETY: ends this thread's message loop.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // SAFETY: forwards the OS-provided arguments unchanged.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
