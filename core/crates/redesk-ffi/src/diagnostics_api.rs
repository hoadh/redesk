//! Permanent diagnostics API (feature `diagnostics`, off in release builds).
//!
//! Proves the risky FFI seams for gate G1: sync + async calls, callback storms from Rust
//! threads, foreign listener exceptions, Rust panics, and the test-pattern presenter.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::event_sink::{Delivery, EventSink, SinkCounters};
use crate::runtime::{runtime, spawn_abort_on_drop};

/// Generic diagnostics failure.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum DiagError {
    #[error("{message}")]
    Failed { message: String },
}

impl DiagError {
    fn from_display(e: impl std::fmt::Display) -> Self {
        Self::Failed {
            message: e.to_string(),
        }
    }
}

/// Error a foreign listener may return. `Unexpected` captures any other foreign exception.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum ListenerError {
    #[error("listener failed: {message}")]
    Failed { message: String },
    #[error("unexpected foreign error: {message}")]
    Unexpected { message: String },
}

impl From<uniffi::UnexpectedUniFFICallbackError> for ListenerError {
    fn from(e: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Unexpected { message: e.reason }
    }
}

/// One storm event. `seq` is gap-free from 0, so the receiver can detect loss.
#[derive(Debug, Clone, uniffi::Record)]
pub struct DiagEvent {
    pub seq: u64,
    pub emitted_at_us: u64,
}

/// Foreign listener. Called on the Rust delivery thread, never on the UI thread.
#[uniffi::export(callback_interface)]
pub trait DiagnosticsListener: Send + Sync {
    fn on_event(&self, event: DiagEvent) -> Result<(), ListenerError>;
}

/// Synchronous round trip.
#[uniffi::export]
pub fn diag_echo(value: String) -> String {
    value
}

/// Async round trip on the shared runtime. If the foreign side drops the future, the spawned
/// task is aborted too (no orphaned work).
#[uniffi::export]
pub async fn diag_echo_async(value: String, delay_ms: u32) -> Result<String, DiagError> {
    spawn_abort_on_drop(async move {
        tokio::time::sleep(Duration::from_millis(u64::from(delay_ms))).await;
        value
    })
    .await
    .map_err(DiagError::from_display)
}

/// Panics inside an exported function; the foreign side must receive an exception.
#[uniffi::export]
pub fn diag_panic(message: String) {
    panic!("diag_panic: {message}");
}

/// Storm progress.
#[derive(Debug, Clone, uniffi::Record)]
pub struct StormStats {
    pub emitted: u64,
    pub delivered: u64,
    pub listener_errors: u64,
    pub delivery_panics: u64,
    /// Longest time a single `emit` took on the producer (proves Rust never blocks on C#).
    pub max_emit_ns: u64,
    pub elapsed_ms: u64,
    pub done: bool,
}

/// Progress shared by the storm task and its handle (no locks: the producer never waits).
#[derive(Debug, Default)]
struct StormProgress {
    emitted: AtomicU64,
    max_emit_ns: AtomicU64,
    elapsed_ms: AtomicU64,
    done: AtomicBool,
    cancel: AtomicBool,
}

/// Handle to a running storm. Dropping it (C# `Dispose`/finalizer) cancels the storm; the task
/// owns the sink, so the last owner never blocks on draining.
#[derive(Debug, uniffi::Object)]
pub struct StormHandle {
    counters: Arc<SinkCounters>,
    progress: Arc<StormProgress>,
}

impl Drop for StormHandle {
    fn drop(&mut self) {
        self.progress.cancel.store(true, Ordering::Relaxed);
    }
}

/// Emits `events_per_sec` events for `duration_ms` from a Tokio task through an [`EventSink`].
#[uniffi::export]
pub fn diag_start_storm(
    listener: Box<dyn DiagnosticsListener>,
    events_per_sec: u32,
    duration_ms: u32,
) -> Result<Arc<StormHandle>, DiagError> {
    let sink = EventSink::spawn("redesk-diag-events", move |e: DiagEvent| {
        match listener.on_event(e) {
            Ok(()) => Delivery::Ok,
            Err(_) => Delivery::ListenerError,
        }
    })
    .map_err(DiagError::from_display)?;
    let progress = Arc::new(StormProgress::default());
    let handle = Arc::new(StormHandle {
        counters: sink.counters().clone(),
        progress: progress.clone(),
    });
    runtime().spawn(async move {
        let p = progress;
        let start = Instant::now();
        let total = Duration::from_millis(u64::from(duration_ms));
        let rate = u128::from(events_per_sec);
        let mut tick = tokio::time::interval(Duration::from_millis(1));
        let mut seq: u64 = 0;
        loop {
            tick.tick().await;
            let elapsed = start.elapsed().min(total);
            let target = (rate * elapsed.as_micros() / 1_000_000) as u64;
            while seq < target {
                let t0 = Instant::now();
                sink.emit(DiagEvent {
                    seq,
                    emitted_at_us: start.elapsed().as_micros() as u64,
                });
                p.max_emit_ns
                    .fetch_max(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
                seq += 1;
            }
            p.emitted.store(seq, Ordering::Relaxed);
            p.elapsed_ms
                .store(elapsed.as_millis() as u64, Ordering::Relaxed);
            if elapsed >= total || p.cancel.load(Ordering::Relaxed) {
                break;
            }
        }
        p.done.store(true, Ordering::Release);
        drop(sink); // non-blocking: the delivery thread drains and exits on its own
    });
    Ok(handle)
}

#[uniffi::export]
impl StormHandle {
    pub fn stats(&self) -> StormStats {
        let p = &self.progress;
        StormStats {
            emitted: p.emitted.load(Ordering::Relaxed),
            delivered: self.counters.delivered.load(Ordering::Relaxed),
            listener_errors: self.counters.listener_errors.load(Ordering::Relaxed),
            delivery_panics: self.counters.delivery_panics.load(Ordering::Relaxed),
            max_emit_ns: p.max_emit_ns.load(Ordering::Relaxed),
            elapsed_ms: p.elapsed_ms.load(Ordering::Relaxed),
            done: p.done.load(Ordering::Acquire),
        }
    }

    /// Stops emitting; already-queued events are still delivered.
    pub fn cancel(&self) {
        self.progress.cancel.store(true, Ordering::Relaxed);
    }
}

#[cfg(windows)]
pub use presenter_api::*;

#[cfg(windows)]
mod presenter_api {
    use std::sync::Arc;

    use platform_windows::presenter::{
        FrameStatsSnapshot, Presenter, PresenterConfig, RenderState, create_warp_device,
        shared_hardware_device,
    };

    use super::DiagError;

    /// Presenter counters for the stats overlay and the G1 measurement.
    #[derive(Debug, Clone, uniffi::Record)]
    pub struct PresenterStats {
        pub state: String,
        pub frames_rendered: u64,
        pub refresh_intervals: u64,
        pub missed_intervals: u64,
        pub stats_unavailable: u64,
        pub on_time_ratio: Option<f64>,
        pub cpu_frame_avg_us: u64,
        pub cpu_frame_max_us: u64,
        pub width: u32,
        pub height: u32,
        pub adapter_name: String,
        pub last_error: Option<String>,
    }

    impl From<FrameStatsSnapshot> for PresenterStats {
        fn from(s: FrameStatsSnapshot) -> Self {
            let state = match s.state {
                RenderState::Starting => "starting",
                RenderState::Running => "running",
                RenderState::Stopped => "stopped",
                RenderState::Faulted => "faulted",
            };
            Self {
                state: state.to_owned(),
                on_time_ratio: s.on_time_ratio(),
                frames_rendered: s.frames_rendered,
                refresh_intervals: s.refresh_intervals,
                missed_intervals: s.missed_intervals,
                stats_unavailable: s.stats_unavailable,
                cpu_frame_avg_us: s.cpu_frame_avg_us,
                cpu_frame_max_us: s.cpu_frame_max_us,
                width: s.width,
                height: s.height,
                adapter_name: s.adapter_name,
                last_error: s.last_error,
            }
        }
    }

    /// Creates the shared hardware device. Call from a background thread at startup.
    #[uniffi::export]
    pub fn diag_prewarm_device() -> Result<String, DiagError> {
        shared_hardware_device()
            .map(|d| d.adapter_name.clone())
            .map_err(DiagError::from_display)
    }

    /// Full-frame test-pattern presenter.
    #[derive(Debug, uniffi::Object)]
    pub struct TestPatternPresenter {
        inner: Presenter,
    }

    #[uniffi::export]
    impl TestPatternPresenter {
        /// UI thread. `panel` is the `SwapChainPanel`'s raw `IInspectable*`; the caller keeps
        /// the panel alive until `detach()`. 0 and live non-panel COM objects are rejected;
        /// any other value is undefined behavior (an FFI pointer cannot be checked).
        #[uniffi::constructor]
        pub fn attach(
            panel: u64,
            width: u32,
            height: u32,
            scale_x: f32,
            scale_y: f32,
        ) -> Result<Arc<Self>, DiagError> {
            let config = PresenterConfig {
                width,
                height,
                scale_x,
                scale_y,
            };
            // SAFETY: contract documented above; pointer validated by QueryInterface.
            let inner = unsafe { Presenter::attach_to_panel(panel, config) }
                .map_err(DiagError::from_display)?;
            Ok(Arc::new(Self { inner }))
        }

        /// Offscreen WARP presenter (no panel), already rendering. For GPU-less tests.
        #[uniffi::constructor]
        pub fn offscreen_warp(width: u32, height: u32) -> Result<Arc<Self>, DiagError> {
            let config = PresenterConfig {
                width,
                height,
                scale_x: 1.0,
                scale_y: 1.0,
            };
            let dev = create_warp_device().map_err(DiagError::from_display)?;
            let inner = Presenter::create(dev, config).map_err(DiagError::from_display)?;
            inner.start(16).map_err(DiagError::from_display)?;
            Ok(Arc::new(Self { inner }))
        }

        pub fn resize(
            &self,
            width: u32,
            height: u32,
            scale_x: f32,
            scale_y: f32,
        ) -> Result<(), DiagError> {
            self.inner
                .resize(PresenterConfig {
                    width,
                    height,
                    scale_x,
                    scale_y,
                })
                .map_err(DiagError::from_display)
        }

        pub fn stats(&self) -> PresenterStats {
            self.inner.stats().into()
        }

        /// UI thread: stops rendering and unbinds from the panel. Idempotent.
        pub fn detach(&self) -> Result<(), DiagError> {
            self.inner.detach().map_err(DiagError::from_display)
        }
    }
}
