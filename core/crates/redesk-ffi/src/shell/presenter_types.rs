//! Presenter health and counters as FFI records.

/// Health of a session's presenter. The session keeps running in every state.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiViewStatus {
    /// No panel bound.
    Detached,
    Running,
    /// Rebuilding after device loss, adapter change or a render-thread panic.
    Recovering,
    /// Rendering stopped for good (restart budget used up): bind the panel again. The message
    /// never contains remote content.
    Failed {
        message: String,
    },
}

/// What the presenter of a session did so far. Counters are monotonic.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct FfiPresenterStats {
    pub status: FfiViewStatus,
    /// Frames the render thread presented.
    pub frames_presented: u64,
    /// Frame updates the canvas accepted from the protocol.
    pub updates_accepted: u64,
    /// Canvas uploads to the GPU (coalesced per vsync, so <= `updates_accepted`).
    pub uploads: u64,
    /// Vsync intervals observed through DXGI frame statistics.
    pub refresh_intervals: u64,
    /// Vsync intervals in which no new frame was displayed. Content slower than the display
    /// refresh counts here by definition.
    pub missed_intervals: u64,
    /// Samples in which DXGI reported no usable frame statistics (disjoint or not yet available).
    pub stats_unavailable: u64,
    /// Fraction of vsync intervals that showed a new frame; `None` before data.
    pub on_time_ratio: Option<f64>,
    pub cpu_frame_avg_us: u64,
    pub cpu_frame_max_us: u64,
    /// Swap chain size in physical pixels.
    pub width: u32,
    pub height: u32,
    pub adapter_name: String,
    pub device_recoveries: u64,
    pub render_restarts: u64,
    pub attaches: u64,
    /// Detaches that gave up waiting for an in-flight present.
    pub quiesce_forced: u64,
}
