//! State shared between a view's protocol-facing side, the UI-thread side and its render thread.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use super::PresenterConfig;
use super::canvas::FrameBuffer;
use super::cursor_overlay::{CursorMode, CursorState};
use super::frame_stats::FrameStats;
use super::frame_wake::WakeSignal;
use super::scaling::ScaleMode;
use super::view_epoch::EpochGate;
use crate::panic_guard::guard;

/// Health of a view's rendering. The session keeps running in every state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ViewStatus {
    /// No panel / swapchain attached.
    #[default]
    Detached,
    Running,
    /// Rebuilding after device loss, adapter change or a render-thread panic.
    Recovering,
    /// Rendering stopped for good (restart budget used up, or recovery impossible). A new
    /// `attach` starts over. The message never contains remote content.
    Failed(String),
}

pub type StatusCallback = Arc<dyn Fn(ViewStatus) + Send + Sync>;

/// Monotonic counters (lock-free); also the evidence the lifecycle tests assert on.
#[derive(Debug, Default)]
pub(crate) struct Counters {
    pub presents: AtomicU64,
    pub updates_accepted: AtomicU64,
    pub rects_clamped: AtomicU64,
    pub rects_rejected: AtomicU64,
    pub uploads: AtomicU64,
    pub uploaded_bytes: AtomicU64,
    pub quiesce_forced: AtomicU64,
    pub device_recoveries: AtomicU64,
    pub last_recovery_ms: AtomicU64,
    pub render_restarts: AtomicU64,
    pub attaches: AtomicU64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CounterSnapshot {
    pub presents: u64,
    pub updates_accepted: u64,
    pub rects_clamped: u64,
    pub rects_rejected: u64,
    pub uploads: u64,
    pub uploaded_bytes: u64,
    /// Detaches that gave up waiting for an in-flight present after 500 ms.
    pub quiesce_forced: u64,
    /// Present permits refused because the epoch was stale or quiesced (the gate working).
    pub stale_rejected: u64,
    pub device_recoveries: u64,
    pub last_recovery_ms: u64,
    pub render_restarts: u64,
    pub attaches: u64,
    pub epoch: u64,
}

/// Settings the render thread re-reads when `generation` changes.
#[derive(Debug, Clone)]
pub(crate) struct ViewSettings {
    pub mode: ScaleMode,
    pub letterbox: [f32; 4],
    pub cursor_mode: CursorMode,
    /// Requested swapchain size (physical pixels) and DPI scale.
    pub config: PresenterConfig,
    pub generation: u64,
}

pub(crate) struct ViewShared {
    pub frame: FrameBuffer,
    pub cursor: CursorState,
    pub wake: Arc<WakeSignal>,
    pub gate: EpochGate,
    pub counters: Counters,
    pub stats: Arc<FrameStats>,
    settings: Mutex<ViewSettings>,
    status: Mutex<ViewStatus>,
    callback: Mutex<Option<StatusCallback>>,
    #[cfg(feature = "test-hooks")]
    pub hooks: super::test_hooks::Hooks,
}

impl std::fmt::Debug for ViewShared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ViewShared").finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl ViewShared {
    pub fn new() -> windows_core::Result<Self> {
        let config = PresenterConfig {
            width: 1,
            height: 1,
            scale_x: 1.0,
            scale_y: 1.0,
        };
        Ok(Self {
            frame: FrameBuffer::default(),
            cursor: CursorState::default(),
            wake: Arc::new(WakeSignal::new()?),
            gate: EpochGate::default(),
            counters: Counters::default(),
            stats: Arc::new(FrameStats::new(String::new(), 0, 0)),
            settings: Mutex::new(ViewSettings {
                mode: ScaleMode::Fit,
                letterbox: [0.07, 0.07, 0.07, 1.0],
                cursor_mode: CursorMode::Overlay,
                config,
                generation: 1,
            }),
            status: Mutex::new(ViewStatus::Detached),
            callback: Mutex::new(None),
            #[cfg(feature = "test-hooks")]
            hooks: Default::default(),
        })
    }

    pub fn settings(&self) -> ViewSettings {
        lock(&self.settings).clone()
    }

    /// Edits the settings, bumps the generation and wakes the render thread.
    pub fn update_settings(&self, edit: impl FnOnce(&mut ViewSettings)) {
        let mut s = lock(&self.settings);
        edit(&mut s);
        s.generation += 1;
        drop(s);
        self.wake.notify();
    }

    pub fn status(&self) -> ViewStatus {
        lock(&self.status).clone()
    }

    pub fn set_callback(&self, cb: Option<StatusCallback>) {
        *lock(&self.callback) = cb;
    }

    /// Stores the status and calls the callback (outside every lock, panic-contained) on change.
    pub fn set_status(&self, status: ViewStatus) {
        {
            let mut s = lock(&self.status);
            if *s == status {
                return;
            }
            *s = status.clone();
        }
        let cb = lock(&self.callback).clone();
        if let Some(cb) = cb {
            guard("view status callback", (), move || cb(status));
        }
    }

    pub fn snapshot_counters(&self) -> CounterSnapshot {
        let c = &self.counters;
        let get = |a: &AtomicU64| a.load(Ordering::Relaxed);
        CounterSnapshot {
            presents: get(&c.presents),
            updates_accepted: get(&c.updates_accepted),
            rects_clamped: get(&c.rects_clamped),
            rects_rejected: get(&c.rects_rejected),
            uploads: get(&c.uploads),
            uploaded_bytes: get(&c.uploaded_bytes),
            quiesce_forced: get(&c.quiesce_forced),
            stale_rejected: self.gate.rejected(),
            device_recoveries: get(&c.device_recoveries),
            last_recovery_ms: get(&c.last_recovery_ms),
            render_restarts: get(&c.render_restarts),
            attaches: get(&c.attaches),
            epoch: self.gate.epoch(),
        }
    }
}
