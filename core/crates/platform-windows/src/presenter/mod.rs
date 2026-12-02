//! Rust-owned D3D11 presenter on a DXGI composition swapchain (ADR 0003).
//!
//! Threads: device creation happens off the UI thread (`prewarm`); `attach`/`detach` run on the
//! UI thread (they call `ISwapChainPanelNative::SetSwapChain`); drawing + Present run on the
//! render thread. The immediate context is multithread-protected.

mod canvas;
mod canvas_texture;
mod cursor_overlay;
mod d3d11_device;
mod device_lost;
mod device_pool;
mod frame_sink_impl;
mod frame_stats;
mod frame_wake;
mod presenter_view;
mod render_loop;
mod render_supervisor;
mod render_thread;
mod renderer;
mod scaling;
mod shaders;
mod swapchain_panel_binding;
#[cfg(feature = "test-hooks")]
mod test_hooks;
mod test_pattern;
mod view_binding;
mod view_epoch;
mod view_shared;

use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dxgi::{
    DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT, IDXGISwapChain1,
    IDXGISwapChain2,
};
use windows_core::Interface;

pub use canvas::{CanvasError, FrameBuffer, MAX_DIRTY_RECTS, UpdateOutcome};
pub use canvas_texture::{CanvasTexture, immutable_texture};
pub use cursor_overlay::{CursorMode, CursorShape, CursorState, default_arrow};
pub use d3d11_device::{SharedDevice, create_warp_device, read_back_bgra, shared_hardware_device};
pub use device_lost::{is_device_lost, is_device_lost_hresult};
pub use device_pool::{DeviceKind, DevicePool};
pub use frame_sink_impl::PresenterFrameSinkFactory;
pub use frame_stats::{FrameStats, FrameStatsSnapshot, RenderState};
pub use presenter_view::PresenterView;
pub use render_supervisor::MAX_RENDER_RESTARTS;
pub use renderer::{CursorDraw, DrawInput, Renderer};
pub use scaling::{Layout, Sampling, ScaleMode, compute_layout, pan_limits};
pub use swapchain_panel_binding::PanelBinding;
#[cfg(feature = "test-hooks")]
pub use swapchain_panel_binding::fake::{FakePanel, FakePanelState};
#[cfg(feature = "test-hooks")]
pub use test_hooks::{CapturedFrame, Hooks};
pub use test_pattern::{BAR_COLOR, BAR_WIDTH, TestPattern};
pub use view_binding::UiDispatcher;
pub use view_epoch::{EpochGate, QUIESCE_TIMEOUT, Quiesce};
pub use view_shared::{CounterSnapshot, StatusCallback, ViewStatus};

use crate::owned_handle::OwnedHandle;
use render_thread::{RenderContext, RenderThread};

pub(crate) const SWAPCHAIN_BUFFERS: u32 = 2;
pub(crate) const SWAPCHAIN_FLAGS: DXGI_SWAP_CHAIN_FLAG =
    DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;
/// Largest accepted dimension (8K) to reject garbage sizes from the foreign side.
pub const MAX_DIMENSION: u32 = 8192;

#[derive(Debug, thiserror::Error)]
pub enum PresenterError {
    #[error("graphics call failed: {0}")]
    Graphics(#[from] windows_core::Error),
    #[error("no D3D11 device available")]
    NoDevice,
    #[error("panel pointer is null or not a SwapChainPanel")]
    InvalidPanel,
    #[error("must be called on the UI thread that attached the panel")]
    WrongThread,
    #[error("invalid presenter size {width}x{height} @ {scale_x}x{scale_y}")]
    InvalidSize {
        width: u32,
        height: u32,
        scale_x: f32,
        scale_y: f32,
    },
    #[error("render thread error: {0}")]
    Thread(String),
    #[error("graphics device lost")]
    DeviceLost,
    #[error("unknown view {0}")]
    UnknownView(u64),
}

/// Swapchain size in physical pixels plus the panel's composition scale (DPI).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PresenterConfig {
    pub width: u32,
    pub height: u32,
    pub scale_x: f32,
    pub scale_y: f32,
}

impl PresenterConfig {
    pub fn validate(&self) -> Result<(), PresenterError> {
        let ok_dim = |d: u32| (1..=MAX_DIMENSION).contains(&d);
        let ok_scale = |s: f32| s.is_finite() && (0.25..=8.0).contains(&s);
        if ok_dim(self.width)
            && ok_dim(self.height)
            && ok_scale(self.scale_x)
            && ok_scale(self.scale_y)
        {
            Ok(())
        } else {
            Err(PresenterError::InvalidSize {
                width: self.width,
                height: self.height,
                scale_x: self.scale_x,
                scale_y: self.scale_y,
            })
        }
    }
}

/// A swapchain plus its render thread, optionally bound to a `SwapChainPanel`.
#[derive(Debug)]
pub struct Presenter {
    dev: Arc<SharedDevice>,
    swapchain: IDXGISwapChain2,
    panel: Mutex<Option<PanelBinding>>,
    render: Mutex<Option<RenderThread>>,
    pending_resize: Arc<Mutex<Option<PresenterConfig>>>,
    stats: Arc<FrameStats>,
    config: Mutex<PresenterConfig>,
}

impl Presenter {
    /// Creates an unbound presenter (offscreen). Used by WARP tests and by `attach_to_panel`.
    pub fn create(dev: Arc<SharedDevice>, config: PresenterConfig) -> Result<Self, PresenterError> {
        config.validate()?;
        let swapchain = view_binding::create_swapchain(&dev, &config)?;
        let stats = Arc::new(FrameStats::new(
            dev.adapter_name.clone(),
            config.width,
            config.height,
        ));
        Ok(Self {
            dev,
            swapchain,
            panel: Mutex::new(None),
            render: Mutex::new(None),
            pending_resize: Arc::new(Mutex::new(None)),
            stats,
            config: Mutex::new(config),
        })
    }

    /// UI thread: binds a new presenter to the panel behind `panel_ptr` and starts rendering.
    ///
    /// # Safety
    /// `panel_ptr` must be null or a live `IInspectable*` of a WinUI `SwapChainPanel` for the
    /// duration of this call; the caller keeps the panel alive until [`Presenter::detach`].
    pub unsafe fn attach_to_panel(
        panel_ptr: u64,
        config: PresenterConfig,
    ) -> Result<Self, PresenterError> {
        // SAFETY: forwarded caller contract.
        let binding = unsafe { PanelBinding::from_raw(panel_ptr) }?;
        let presenter = Self::create(shared_hardware_device()?, config)?;
        let sc1: IDXGISwapChain1 = presenter.swapchain.cast()?;
        binding.set_swapchain(Some(&sc1))?;
        *lock(&presenter.panel) = Some(binding);
        presenter.start(1000)?;
        Ok(presenter)
    }

    /// Starts the render thread (no-op when running). `wait_timeout_ms` bounds the vsync wait.
    pub fn start(&self, wait_timeout_ms: u32) -> Result<(), PresenterError> {
        let mut render = lock(&self.render);
        if render.is_some() {
            return Ok(());
        }
        let ctx = RenderContext {
            dev: self.dev.clone(),
            swapchain: self.swapchain.clone(),
            stats: self.stats.clone(),
            pending_resize: self.pending_resize.clone(),
            stop: Arc::new(OwnedHandle::new_manual_reset_event()?),
            config: *lock(&self.config),
            wait_timeout_ms,
        };
        *render = Some(RenderThread::spawn(ctx)?);
        Ok(())
    }

    /// Queues a resize; the render thread applies it before the next frame.
    pub fn resize(&self, config: PresenterConfig) -> Result<(), PresenterError> {
        config.validate()?;
        *lock(&self.config) = config;
        *lock(&self.pending_resize) = Some(config);
        Ok(())
    }

    pub fn stats(&self) -> FrameStatsSnapshot {
        self.stats.snapshot()
    }

    /// Stops and joins the render thread. Idempotent.
    pub fn stop(&self) {
        if let Some(mut r) = lock(&self.render).take() {
            r.stop();
        }
    }

    /// UI thread: stops rendering and unbinds the swapchain from the panel. Idempotent.
    pub fn detach(&self) -> Result<(), PresenterError> {
        let mut panel = lock(&self.panel);
        if let Some(binding) = panel.as_ref() {
            if !binding.is_current_thread() {
                return Err(PresenterError::WrongThread);
            }
            self.stop();
            binding.set_swapchain(None)?;
            *panel = None; // released on the UI thread
        } else {
            self.stop();
        }
        Ok(())
    }

    /// Test hook: renders frame `index` into the back buffer (no Present) and reads it back.
    /// Only valid while the render thread is stopped.
    pub fn render_and_read_back(&self, index: u64) -> Result<Vec<u32>, PresenterError> {
        let cfg = *lock(&self.config);
        let mut pattern = TestPattern::new(cfg.width, cfg.height);
        render_thread::draw_frame(&self.dev, &self.swapchain, &mut pattern, index)?;
        // SAFETY: buffer 0 is the back buffer just written.
        let back: ID3D11Texture2D = unsafe { self.swapchain.GetBuffer(0)? };
        read_back_bgra(&self.dev, &back)
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        self.stop();
        if let Some(binding) = lock(&self.panel).take() {
            if binding.is_current_thread() {
                let _ = binding.set_swapchain(None);
            } else {
                // Known gap (review M4): the panel keeps showing this swapchain. Callers must
                // detach() on the UI thread; the P05 presenter API marshals this to the UI thread.
                tracing::error!("presenter dropped off the UI thread without detach()");
            }
            drop(binding); // PanelBinding::drop releases or leaks according to the thread
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}
