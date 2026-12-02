//! Render thread supervision: loop, panic containment, one restart, then `Failed`.
//!
//! A panic in the render loop is caught (`panic_guard`), the GPU resources are rebuilt from the
//! CPU canvas and rendering resumes once. A second panic marks the view `Failed` (queryable +
//! status callback). The session itself is unaffected: protocol threads only write the CPU canvas.

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{WAIT_EVENT, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Threading::WaitForMultipleObjectsEx;

use super::PresenterError;
use super::device_lost::{is_device_lost, recover};
use super::frame_stats::RenderState;
use super::render_loop::{Gpu, Pass, RenderEnv, render_pass};
use super::view_shared::ViewStatus;
use crate::owned_handle::OwnedHandle;
use crate::panic_guard::{guard, spawn_guarded};

/// Render-thread restarts allowed per attachment.
pub const MAX_RENDER_RESTARTS: u32 = 1;

enum LoopExit {
    Stopped,
    Failed(String),
    Panicked,
}

#[derive(Debug)]
pub(crate) struct RenderSupervisor {
    stop: Arc<OwnedHandle>,
    join: Option<JoinHandle<()>>,
}

impl RenderSupervisor {
    pub fn spawn(env: RenderEnv, gpu: Gpu) -> Result<Self, PresenterError> {
        let stop = env.stop.clone();
        let shared = env.shared.clone();
        let join = spawn_guarded(
            "redesk-render",
            move || supervise(env, gpu),
            move |msg| {
                shared.stats.fault(msg.clone());
                shared.set_status(ViewStatus::Failed(format!("render thread died: {msg}")));
            },
        )
        .map_err(|e| PresenterError::Thread(e.to_string()))?;
        Ok(Self {
            stop,
            join: Some(join),
        })
    }

    pub fn signal_stop(&self) {
        if let Err(e) = self.stop.signal() {
            tracing::error!(error = %e, "failed to signal render stop event");
        }
    }

    /// Joins the thread if it ends within `timeout`; otherwise detaches it (it holds only `Arc`s
    /// and exits on its own at the next stale-epoch check). Returns whether it was joined.
    pub fn join_within(&mut self, timeout: Duration) -> bool {
        let Some(handle) = self.join.take() else {
            return true;
        };
        let deadline = Instant::now() + timeout;
        while !handle.is_finished() {
            if Instant::now() >= deadline {
                tracing::error!("render thread did not stop in time; detaching it");
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let _ = handle.join(); // body is panic-guarded; join cannot carry a panic
        true
    }
}

fn supervise(env: RenderEnv, mut gpu: Gpu) {
    let shared = env.shared.clone();
    let mut scratch = Vec::new();
    let mut restarts = 0;
    shared.stats.set_state(RenderState::Running);
    shared.set_status(ViewStatus::Running);
    loop {
        let exit = guard("render loop", LoopExit::Panicked, || {
            run_loop(&env, &mut gpu, &mut scratch)
        });
        let failure = match exit {
            LoopExit::Stopped => {
                shared.stats.set_state(RenderState::Stopped);
                return;
            }
            LoopExit::Failed(msg) => msg,
            LoopExit::Panicked => {
                shared.counters.render_restarts.fetch_add(1, Relaxed);
                if restarts >= MAX_RENDER_RESTARTS {
                    "render thread panicked repeatedly".to_owned()
                } else {
                    restarts += 1;
                    shared.set_status(ViewStatus::Recovering);
                    match gpu.reset_resources() {
                        Ok(()) => {
                            shared.frame.mark_all_dirty();
                            shared.wake.notify();
                            shared.set_status(ViewStatus::Running);
                            continue;
                        }
                        Err(e) => format!("render restart failed: {e}"),
                    }
                }
            }
        };
        tracing::error!(error = %failure, "view rendering failed");
        shared.stats.fault(failure.clone());
        shared.set_status(ViewStatus::Failed(failure));
        return;
    }
}

fn wait2(a: &OwnedHandle, b: windows::Win32::Foundation::HANDLE, ms: u32) -> WAIT_EVENT {
    // SAFETY: both handles outlive the call (owned by the caller's env / GPU state).
    unsafe { WaitForMultipleObjectsEx(&[a.raw(), b], false, ms, false) }
}

fn run_loop(env: &RenderEnv, gpu: &mut Gpu, scratch: &mut Vec<u8>) -> LoopExit {
    let shared = &env.shared;
    let wake_idx = WAIT_EVENT(WAIT_OBJECT_0.0 + 1);
    loop {
        #[cfg(feature = "test-hooks")]
        shared.hooks.park_while_paused(|| env.stop_requested());
        // 1. Wait for something to show (or stop). Idle views sleep here.
        let woke = wait2(&env.stop, shared.wake.raw(), 1000);
        if woke == WAIT_OBJECT_0 || env.stop_requested() {
            return LoopExit::Stopped;
        }
        if woke == WAIT_FAILED {
            return LoopExit::Failed(windows_core::Error::from_thread().to_string());
        }
        // Pause point after the wake: nothing is rendered while paused, even if the loop was
        // idle in the wait above when the test paused it.
        #[cfg(feature = "test-hooks")]
        shared.hooks.park_while_paused(|| env.stop_requested());
        #[cfg(feature = "test-hooks")]
        shared.hooks.maybe_panic();
        // 2. Adapter change / device replaced by another view.
        if gpu.pool_generation != env.pool.generation() {
            if let Err(e) = recover(env, gpu) {
                return LoopExit::Failed(e.to_string());
            }
            continue;
        }
        if woke != wake_idx {
            continue; // timeout: re-check the generation only
        }
        // 3. Pace to vsync: everything written until the latency object fires is one frame.
        let paced = wait2(&env.stop, gpu.latency.raw(), env.vsync_wait_ms);
        if paced == WAIT_OBJECT_0 {
            return LoopExit::Stopped;
        }
        if paced == WAIT_TIMEOUT && env.vsync_wait_ms > 100 {
            continue; // panel hidden/occluded: no frame wanted
        }
        shared.wake.consume();
        match render_pass(env, gpu, scratch) {
            Ok(Pass::Presented) => {}
            Ok(Pass::Stale) => return LoopExit::Stopped,
            Err(e) if is_device_lost(&e) => {
                tracing::warn!(error = %e, "graphics device lost");
                if let Err(e) = recover(env, gpu) {
                    return LoopExit::Failed(e.to_string());
                }
                shared.wake.notify(); // draw the recovered canvas
            }
            Err(e) => return LoopExit::Failed(e.to_string()),
        }
    }
}
