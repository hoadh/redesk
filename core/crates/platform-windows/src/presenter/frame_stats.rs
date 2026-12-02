//! Present timing statistics.
//!
//! "On time" (gating number #1) = DXGI frame statistics: between two samples, the number of
//! vsyncs elapsed (`PresentRefreshCount` delta) versus presents displayed (`PresentCount` delta).
//! Every vsync without a new frame is a missed frame. Cross-check externally with PresentMon
//! ("displayed time"). CPU frame time is measured with QPC around draw + upload + Present.

use std::sync::Mutex;
use std::time::Duration;

/// Lifecycle of the render thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RenderState {
    #[default]
    Starting,
    Running,
    Stopped,
    /// Render thread hit a panic or device error; the message is in `FrameStatsSnapshot::last_error`.
    Faulted,
}

/// Point-in-time copy of the counters, cheap to hand across FFI.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrameStatsSnapshot {
    pub state: RenderState,
    pub frames_rendered: u64,
    /// Vsync intervals observed through DXGI frame statistics.
    pub refresh_intervals: u64,
    /// Vsync intervals in which no new frame was displayed.
    pub missed_intervals: u64,
    /// Samples where DXGI reported disjoint/unavailable statistics.
    pub stats_unavailable: u64,
    pub cpu_frame_avg_us: u64,
    pub cpu_frame_max_us: u64,
    pub width: u32,
    pub height: u32,
    pub adapter_name: String,
    pub last_error: Option<String>,
}

impl FrameStatsSnapshot {
    /// Fraction of vsync intervals that showed a new frame (1.0 = perfect). None before data.
    pub fn on_time_ratio(&self) -> Option<f64> {
        (self.refresh_intervals > 0).then(|| {
            (self.refresh_intervals - self.missed_intervals.min(self.refresh_intervals)) as f64
                / self.refresh_intervals as f64
        })
    }
}

/// Shared, lock-protected counters (updated once per frame; contention is negligible).
#[derive(Debug, Default)]
pub struct FrameStats {
    inner: Mutex<Accum>,
}

#[derive(Debug, Default)]
struct Accum {
    snap: FrameStatsSnapshot,
    cpu_total_us: u128,
    last_present_count: Option<u32>,
    last_refresh_count: Option<u32>,
}

impl FrameStats {
    pub fn new(adapter_name: String, width: u32, height: u32) -> Self {
        let stats = Self::default();
        {
            let mut a = stats.lock();
            a.snap.adapter_name = adapter_name;
            a.snap.width = width;
            a.snap.height = height;
        }
        stats
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Accum> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn snapshot(&self) -> FrameStatsSnapshot {
        self.lock().snap.clone()
    }

    pub fn set_state(&self, state: RenderState) {
        self.lock().snap.state = state;
    }

    pub fn set_size(&self, width: u32, height: u32) {
        let mut a = self.lock();
        a.snap.width = width;
        a.snap.height = height;
    }

    pub fn set_adapter(&self, name: String) {
        self.lock().snap.adapter_name = name;
    }

    pub fn fault(&self, message: String) {
        let mut a = self.lock();
        a.snap.state = RenderState::Faulted;
        a.snap.last_error = Some(message);
    }

    pub fn record_frame(&self, cpu: Duration) {
        let mut a = self.lock();
        let us = cpu.as_micros();
        a.cpu_total_us += us;
        a.snap.frames_rendered += 1;
        a.snap.cpu_frame_avg_us = (a.cpu_total_us / u128::from(a.snap.frames_rendered)) as u64;
        a.snap.cpu_frame_max_us = a.snap.cpu_frame_max_us.max(us as u64);
    }

    /// Feeds one DXGI frame-statistics sample (`None` = unavailable/disjoint: resets baseline).
    pub fn record_dxgi(&self, sample: Option<(u32, u32)>) {
        let mut a = self.lock();
        let Some((present_count, refresh_count)) = sample else {
            a.snap.stats_unavailable += 1;
            a.last_present_count = None;
            a.last_refresh_count = None;
            return;
        };
        if let (Some(p0), Some(r0)) = (a.last_present_count, a.last_refresh_count) {
            let presents = present_count.wrapping_sub(p0) as u64;
            let refreshes = refresh_count.wrapping_sub(r0) as u64;
            a.snap.refresh_intervals += refreshes;
            a.snap.missed_intervals += refreshes.saturating_sub(presents);
        }
        a.last_present_count = Some(present_count);
        a.last_refresh_count = Some(refresh_count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_missed_vsyncs() {
        let s = FrameStats::new("t".into(), 1, 1);
        s.record_dxgi(Some((10, 100)));
        s.record_dxgi(Some((11, 101))); // on time
        s.record_dxgi(Some((12, 103))); // one vsync without a new frame
        s.record_dxgi(None); // disjoint: baseline reset
        s.record_dxgi(Some((20, 200)));
        s.record_dxgi(Some((21, 201)));
        let snap = s.snapshot();
        assert_eq!(snap.refresh_intervals, 4);
        assert_eq!(snap.missed_intervals, 1);
        assert_eq!(snap.stats_unavailable, 1);
        assert_eq!(snap.on_time_ratio(), Some(0.75));
    }
}
