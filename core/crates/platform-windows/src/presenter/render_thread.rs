//! Render thread: waits on the swapchain's frame-latency object, uploads a full frame, presents,
//! samples DXGI frame statistics. Runs under `panic_guard::spawn_guarded`; any panic or device
//! error marks the presenter `Faulted` instead of crashing the process.

use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Graphics::Direct3D11::{D3D11_TEXTURE2D_DESC, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN;
use windows::Win32::Graphics::Dxgi::{
    DXGI_FRAME_STATISTICS, DXGI_MATRIX_3X2_F, DXGI_PRESENT, DXGI_SWAP_CHAIN_FLAG, IDXGISwapChain2,
};
use windows::Win32::System::Threading::WaitForMultipleObjectsEx;

use super::d3d11_device::SharedDevice;
use super::frame_stats::{FrameStats, RenderState};
use super::test_pattern::TestPattern;
use super::{PresenterConfig, PresenterError, SWAPCHAIN_BUFFERS, SWAPCHAIN_FLAGS};
use crate::owned_handle::OwnedHandle;
use crate::panic_guard::spawn_guarded;

/// Upper bound for [`RenderThread::stop`] (UI-thread callers).
const STOP_TIMEOUT: Duration = Duration::from_secs(2);

/// Everything the render loop needs; moved onto the thread.
pub(crate) struct RenderContext {
    pub dev: Arc<SharedDevice>,
    pub swapchain: IDXGISwapChain2,
    pub stats: Arc<FrameStats>,
    pub pending_resize: Arc<Mutex<Option<PresenterConfig>>>,
    /// Manual-reset event: signaled once to stop. Waited on together with the latency object,
    /// so stop is immediate even while the panel is hidden (no frames requested).
    pub stop: Arc<OwnedHandle>,
    pub config: PresenterConfig,
    /// Offscreen swapchains (no visual) never signal the latency object; don't wait long.
    pub wait_timeout_ms: u32,
}

#[derive(Debug)]
pub(crate) struct RenderThread {
    stop: Arc<OwnedHandle>,
    handle: Option<JoinHandle<()>>,
}

impl RenderThread {
    pub fn spawn(ctx: RenderContext) -> Result<Self, PresenterError> {
        let stop = ctx.stop.clone();
        let fault_stats = ctx.stats.clone();
        let handle = spawn_guarded(
            "redesk-render",
            move || run(ctx),
            move |msg| fault_stats.fault(msg),
        )
        .map_err(|e| PresenterError::Thread(e.to_string()))?;
        Ok(Self {
            stop,
            handle: Some(handle),
        })
    }

    /// Signals stop and joins for at most [`STOP_TIMEOUT`]. Idempotent. A thread stuck in a
    /// hung `Present` (driver reset) is detached instead of freezing the UI thread that called
    /// us; it holds only `Arc`s and ends on its own once the call returns (the stop event is
    /// already signaled).
    pub fn stop(&mut self) {
        if let Err(e) = self.stop.signal() {
            tracing::error!(error = %e, "failed to signal render stop event");
        }
        let Some(h) = self.handle.take() else { return };
        let deadline = Instant::now() + STOP_TIMEOUT;
        while !h.is_finished() {
            if Instant::now() >= deadline {
                tracing::error!("diagnostics render thread did not stop in time; detaching it");
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let _ = h.join(); // body is panic-guarded; join cannot carry a panic
    }
}

impl Drop for RenderThread {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run(ctx: RenderContext) {
    // SAFETY: valid swapchain created with FRAME_LATENCY_WAITABLE_OBJECT; the caller owns the
    // returned handle. `OwnedHandle` closes it exactly once, also if this thread unwinds.
    let waitable = unsafe { OwnedHandle::from_raw(ctx.swapchain.GetFrameLatencyWaitableObject()) };
    ctx.stats.set_state(RenderState::Running);
    let mut pattern = TestPattern::new(ctx.config.width, ctx.config.height);
    let mut frame: u64 = 0;
    let handles = [ctx.stop.raw(), waitable.raw()];
    let result = (|| -> Result<(), PresenterError> {
        loop {
            // SAFETY: both handles stay alive for this whole loop (owned above / by `ctx`).
            let woke =
                unsafe { WaitForMultipleObjectsEx(&handles, false, ctx.wait_timeout_ms, true) };
            if woke == WAIT_OBJECT_0 {
                return Ok(()); // stop requested
            }
            if woke == WAIT_FAILED {
                return Err(windows_core::Error::from_thread().into());
            }
            if woke == WAIT_TIMEOUT && ctx.wait_timeout_ms > 100 {
                continue; // panel hidden/occluded: no frame wanted
            }
            let pending = ctx
                .pending_resize
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .take();
            if let Some(cfg) = pending {
                apply_resize(&ctx.swapchain, &cfg)?;
                ctx.stats.set_size(cfg.width, cfg.height);
            }
            let t0 = Instant::now();
            draw_frame(&ctx.dev, &ctx.swapchain, &mut pattern, frame)?;
            // SAFETY: valid swapchain; sync interval 1 = vsync.
            unsafe { ctx.swapchain.Present(1, DXGI_PRESENT(0)) }.ok()?;
            ctx.stats.record_frame(t0.elapsed());
            ctx.stats
                .record_dxgi(sample_frame_statistics(&ctx.swapchain));
            frame += 1;
        }
    })();
    drop(waitable);
    match result {
        Ok(()) => ctx.stats.set_state(RenderState::Stopped),
        Err(e) => {
            tracing::error!(error = %e, "render thread faulted");
            ctx.stats.fault(e.to_string());
        }
    }
}

/// Uploads test-pattern frame `index` into the current back buffer (no Present).
pub(crate) fn draw_frame(
    dev: &SharedDevice,
    swapchain: &IDXGISwapChain2,
    pattern: &mut TestPattern,
    index: u64,
) -> Result<(), PresenterError> {
    // SAFETY: buffer 0 is the current back buffer; `desc` is a valid out-pointer.
    let (back, desc) = unsafe {
        let back: ID3D11Texture2D = swapchain.GetBuffer(0)?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        back.GetDesc(&mut desc);
        (back, desc)
    };
    // The upload size must come from the texture itself, never from a requested config: a
    // queued resize may not be applied yet (reading past `pixels` otherwise).
    if pattern.size() != (desc.Width, desc.Height) {
        *pattern = TestPattern::new(desc.Width, desc.Height);
    }
    let pixels = pattern.render(index);
    debug_assert_eq!(pixels.len(), (desc.Width * desc.Height) as usize);
    let _ctx = dev.lock_context();
    // SAFETY: `pixels` holds exactly desc.Height rows of desc.Width * 4 bytes (checked above).
    unsafe {
        dev.context
            .UpdateSubresource(&back, 0, None, pixels.as_ptr().cast(), desc.Width * 4, 0);
    }
    Ok(())
}

/// Resizes buffers and sets the inverse DPI transform so one buffer pixel = one physical pixel.
pub(crate) fn apply_resize(
    swapchain: &IDXGISwapChain2,
    cfg: &PresenterConfig,
) -> Result<(), PresenterError> {
    cfg.validate()?;
    // SAFETY: no outstanding back-buffer references exist here (draw_frame drops its texture).
    unsafe {
        swapchain.ResizeBuffers(
            SWAPCHAIN_BUFFERS,
            cfg.width,
            cfg.height,
            DXGI_FORMAT_UNKNOWN,
            DXGI_SWAP_CHAIN_FLAG(SWAPCHAIN_FLAGS.0),
        )?;
    }
    set_dpi_transform(swapchain, cfg)
}

pub(crate) fn set_dpi_transform(
    swapchain: &IDXGISwapChain2,
    cfg: &PresenterConfig,
) -> Result<(), PresenterError> {
    let m = DXGI_MATRIX_3X2_F {
        _11: 1.0 / cfg.scale_x,
        _22: 1.0 / cfg.scale_y,
        ..Default::default()
    };
    // SAFETY: valid swapchain created for composition; matrix is a valid scale transform.
    unsafe { swapchain.SetMatrixTransform(&m)? };
    Ok(())
}

fn sample_frame_statistics(swapchain: &IDXGISwapChain2) -> Option<(u32, u32)> {
    let mut fs = DXGI_FRAME_STATISTICS::default();
    // SAFETY: `fs` is a valid out-pointer. Errors (e.g. DISJOINT) map to `None`.
    unsafe { swapchain.GetFrameStatistics(&mut fs) }.ok()?;
    Some((fs.PresentCount, fs.PresentRefreshCount))
}
