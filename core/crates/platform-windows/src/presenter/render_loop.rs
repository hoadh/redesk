//! One render pass of a view: upload dirty rects, draw canvas + cursor, present. Plus the GPU
//! resources a pass needs ([`Gpu`]) and the environment of one attachment ([`RenderEnv`]).
//!
//! Everything here runs on the view's render thread, under `panic_guard`.

use std::sync::Arc;
use std::time::Instant;

use windows::Win32::Graphics::Direct3D11::{ID3D11ShaderResourceView, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::{DXGI_FRAME_STATISTICS, DXGI_PRESENT, IDXGISwapChain2};

use super::canvas_texture::{CanvasTexture, immutable_texture};
use super::cursor_overlay::CursorMode;
use super::d3d11_device::SharedDevice;
use super::device_pool::DevicePool;
use super::renderer::{CursorDraw, DrawInput, Renderer};
use super::scaling::compute_layout;
use super::view_binding::{PanelSlot, UiDispatcher};
use super::view_shared::ViewShared;
use super::{PresenterConfig, PresenterError, render_thread};
use crate::owned_handle::OwnedHandle;

use std::sync::atomic::Ordering::Relaxed;

/// Everything one attachment's render thread needs besides its GPU resources.
pub(crate) struct RenderEnv {
    pub shared: Arc<ViewShared>,
    pub pool: Arc<DevicePool>,
    pub epoch: u64,
    /// Manual-reset event signaled to stop this render thread.
    pub stop: Arc<OwnedHandle>,
    pub panel: Option<Arc<PanelSlot>>,
    pub ui: Option<Arc<dyn UiDispatcher>>,
    /// Upper bound for waiting on the frame-latency object. Offscreen swapchains never signal
    /// it, so they use a short wait that doubles as the pacing interval.
    pub vsync_wait_ms: u32,
}

impl RenderEnv {
    pub fn stop_requested(&self) -> bool {
        !self.shared.gate.is_live(self.epoch)
    }
}

pub(crate) struct Gpu {
    pub dev: Arc<SharedDevice>,
    pub swapchain: IDXGISwapChain2,
    pub latency: OwnedHandle,
    renderer: Renderer,
    canvas: Option<CanvasTexture>,
    canvas_gen: u64,
    cursor_tex: Option<CursorTex>,
    pub config: PresenterConfig,
    /// `DevicePool::generation` this GPU state was built against.
    pub pool_generation: u64,
}

struct CursorTex {
    /// Keeps the bitmap alive so its address identifies it (no ABA on the cache key).
    key: Arc<[u8]>,
    srv: ID3D11ShaderResourceView,
}

pub(crate) enum Pass {
    Presented,
    /// The epoch is stale or quiesced: stop rendering.
    Stale,
}

impl Gpu {
    pub fn new(
        dev: Arc<SharedDevice>,
        swapchain: IDXGISwapChain2,
        config: PresenterConfig,
        pool_generation: u64,
    ) -> Result<Self, PresenterError> {
        // SAFETY: swapchain created with FRAME_LATENCY_WAITABLE_OBJECT; the returned handle is
        // owned by the caller and closed exactly once by `OwnedHandle`.
        let latency = unsafe { OwnedHandle::from_raw(swapchain.GetFrameLatencyWaitableObject()) };
        Ok(Self {
            renderer: Renderer::new(dev.clone())?,
            dev,
            swapchain,
            latency,
            canvas: None,
            canvas_gen: 0,
            cursor_tex: None,
            config,
            pool_generation,
        })
    }

    /// Drops and recreates everything except the swapchain (after a render-thread panic).
    pub fn reset_resources(&mut self) -> Result<(), PresenterError> {
        self.renderer = Renderer::new(self.dev.clone())?;
        self.canvas = None;
        self.cursor_tex = None;
        Ok(())
    }

    fn flush(&self) {
        let _ctx = self.dev.lock_context();
        // SAFETY: plain call on a live context.
        unsafe { self.dev.context.Flush() };
    }

    fn apply_config(&mut self, cfg: &PresenterConfig) -> Result<(), PresenterError> {
        if (cfg.width, cfg.height) != (self.config.width, self.config.height) {
            // Flush before (pending work referencing the old back buffer; passes always unbind
            // their targets) and after (so the old buffers are really released).
            self.flush();
            render_thread::apply_resize(&self.swapchain, cfg)?;
            self.flush();
        } else if (cfg.scale_x, cfg.scale_y) != (self.config.scale_x, self.config.scale_y) {
            render_thread::set_dpi_transform(&self.swapchain, cfg)?;
        }
        self.config = *cfg;
        Ok(())
    }

    fn upload(&mut self, shared: &ViewShared, scratch: &mut Vec<u8>) -> Result<(), PresenterError> {
        let changes = shared.frame.take_changes(scratch);
        let result = (|| {
            if changes.width == 0 {
                self.canvas = None;
                return Ok(());
            }
            let stale = self.canvas.as_ref().is_none_or(|c| {
                c.size() != (changes.width, changes.height) || self.canvas_gen != changes.size_gen
            });
            if stale {
                self.canvas = Some(CanvasTexture::new(
                    &self.dev,
                    changes.width,
                    changes.height,
                )?);
                self.canvas_gen = changes.size_gen;
            }
            let canvas = self.canvas.as_ref().ok_or(PresenterError::NoDevice)?;
            for u in &changes.uploads {
                canvas.upload(&self.dev, &u.rect, &scratch[u.offset..])?;
                shared.counters.uploads.fetch_add(1, Relaxed);
                shared.counters.uploaded_bytes.fetch_add(
                    u64::from(u.rect.width) * u64::from(u.rect.height) * 4,
                    Relaxed,
                );
            }
            Ok(())
        })();
        // A 4K/8K full-frame upload grows the scratch to the frame size; give the memory back
        // once ordinary (small) updates resume instead of pinning it for the view's lifetime.
        const SCRATCH_KEEP: usize = 16 << 20;
        if scratch.capacity() > SCRATCH_KEEP && scratch.len() < scratch.capacity() / 4 {
            scratch.shrink_to(scratch.len().max(SCRATCH_KEEP / 4));
        }
        if result.is_err() {
            shared.frame.mark_all_dirty(); // retry everything after recovery
        }
        result
    }
}

/// Draws and presents one frame. Errors are classified by the caller (device lost vs fatal).
pub(crate) fn render_pass(
    env: &RenderEnv,
    gpu: &mut Gpu,
    scratch: &mut Vec<u8>,
) -> Result<Pass, PresenterError> {
    let shared = &*env.shared;
    // SAFETY: plain COM query on a live device.
    unsafe { gpu.dev.device.GetDeviceRemovedReason() }.map_err(|_| PresenterError::DeviceLost)?;
    #[cfg(feature = "test-hooks")]
    shared.hooks.before_pass()?;
    let Some(_permit) = shared.gate.try_begin_present(env.epoch) else {
        return Ok(Pass::Stale);
    };
    let t0 = Instant::now();
    let settings = shared.settings();
    if settings.config != gpu.config {
        gpu.apply_config(&settings.config)?;
        shared.stats.set_size(gpu.config.width, gpu.config.height);
    }
    gpu.upload(shared, scratch)?;

    let view = (gpu.config.width, gpu.config.height);
    let layout = gpu
        .canvas
        .as_ref()
        .and_then(|c| compute_layout(settings.mode, c.size(), view));
    let mut cursor_rect = None;
    if let (CursorMode::Overlay, Some(layout)) = (settings.cursor_mode, layout.as_ref()) {
        let snap = shared.cursor.snapshot();
        if let (true, Some((x, y))) = (snap.visible, snap.position) {
            let s = &snap.shape;
            let stale = gpu
                .cursor_tex
                .as_ref()
                .is_none_or(|t| !Arc::ptr_eq(&t.key, &s.bgra));
            if stale {
                gpu.cursor_tex = Some(CursorTex {
                    srv: immutable_texture(&gpu.dev, s.width, s.height, &s.bgra)?,
                    key: s.bgra.clone(),
                });
            }
            cursor_rect = Some(layout.remote_rect_to_view(
                x as f32 - s.hot_x as f32,
                y as f32 - s.hot_y as f32,
                s.width as f32,
                s.height as f32,
            ));
        }
    }
    let cursor = match (&gpu.cursor_tex, cursor_rect) {
        (Some(t), Some(rect)) => Some(CursorDraw { srv: &t.srv, rect }),
        _ => None,
    };
    // SAFETY: buffer 0 is the current back buffer of a flip-model swapchain.
    let back: ID3D11Texture2D = unsafe { gpu.swapchain.GetBuffer(0)? };
    gpu.renderer.draw(
        &back,
        &DrawInput {
            canvas: gpu.canvas.as_ref(),
            layout,
            letterbox: settings.letterbox,
            cursor,
        },
    )?;
    #[cfg(feature = "test-hooks")]
    shared.hooks.capture_frame(&gpu.dev, &back);
    drop(back);
    // SAFETY: valid swapchain; sync interval 1 = vsync.
    unsafe { gpu.swapchain.Present(1, DXGI_PRESENT(0)) }.ok()?;
    shared.counters.presents.fetch_add(1, Relaxed);
    shared.stats.record_frame(t0.elapsed());
    shared.stats.record_dxgi(frame_statistics(&gpu.swapchain));
    Ok(Pass::Presented)
}

fn frame_statistics(swapchain: &IDXGISwapChain2) -> Option<(u32, u32)> {
    let mut fs = DXGI_FRAME_STATISTICS::default();
    // SAFETY: `fs` is a valid out-pointer. Errors (e.g. DISJOINT) map to `None`.
    unsafe { swapchain.GetFrameStatistics(&mut fs) }.ok()?;
    Some((fs.PresentCount, fs.PresentRefreshCount))
}
