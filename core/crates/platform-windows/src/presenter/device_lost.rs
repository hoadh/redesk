//! Device-lost detection and recovery (target: back on screen within 1 s).
//!
//! Detection: `Present`/`GetBuffer`/draw errors with a DXGI removal HRESULT, a failing
//! `GetDeviceRemovedReason` at the start of each pass, or a changed [`DevicePool`] generation
//! (adapter change). Recovery rebuilds, on the render thread: pooled device -> composition
//! swapchain -> (panel views) re-bind on the UI thread via the dispatcher -> renderer and canvas
//! texture; the CPU canvas is the source of truth, so a full upload restores the picture.
//!
//! Limit: without a [`UiDispatcher`] a panel-bound view cannot be re-bound (SetSwapChain is
//! UI-thread only) and ends `Failed`; offscreen views recover without one.

use std::time::{Duration, Instant};

use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET,
    DXGI_ERROR_DRIVER_INTERNAL_ERROR, IDXGISwapChain1,
};
use windows_core::{HRESULT, Interface};

use super::PresenterError;
use super::render_loop::{Gpu, RenderEnv};
use super::view_binding::{create_swapchain, rebind_on_ui_thread};
use super::view_shared::ViewStatus;

const RECOVERY_ATTEMPTS: u32 = 5;
const RECOVERY_RETRY_DELAY: Duration = Duration::from_millis(100);

pub fn is_device_lost_hresult(hr: HRESULT) -> bool {
    hr == DXGI_ERROR_DEVICE_REMOVED
        || hr == DXGI_ERROR_DEVICE_RESET
        || hr == DXGI_ERROR_DEVICE_HUNG
        || hr == DXGI_ERROR_DRIVER_INTERNAL_ERROR
}

pub fn is_device_lost(e: &PresenterError) -> bool {
    match e {
        PresenterError::DeviceLost => true,
        PresenterError::Graphics(g) => is_device_lost_hresult(g.code()),
        _ => false,
    }
}

/// Rebuilds the GPU side of a view. `Ok` also when the view was stopped meanwhile (the caller's
/// loop then sees the stop request). `Err` = unrecoverable: the view becomes `Failed`.
pub(crate) fn recover(env: &RenderEnv, gpu: &mut Gpu) -> Result<(), PresenterError> {
    let t0 = Instant::now();
    env.shared.set_status(ViewStatus::Recovering);
    env.pool.invalidate(&gpu.dev);
    if env.panel.is_some() && env.ui.is_none() {
        return Err(PresenterError::Thread(
            "device lost and no UI dispatcher to re-bind the panel".into(),
        ));
    }
    let mut last = PresenterError::DeviceLost;
    for attempt in 1..=RECOVERY_ATTEMPTS {
        if env.stop_requested() {
            return Ok(());
        }
        match rebuild(env, gpu) {
            Ok(()) => {
                let ms = t0.elapsed().as_millis() as u64;
                let c = &env.shared.counters;
                c.device_recoveries
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                c.last_recovery_ms
                    .store(ms, std::sync::atomic::Ordering::Relaxed);
                env.shared.stats.set_adapter(gpu.dev.adapter_name.clone());
                tracing::info!(ms, attempt, adapter = %gpu.dev.adapter_name, "graphics device recovered");
                env.shared.set_status(ViewStatus::Running);
                // The new swapchain has never been presented. Without a wake an idle view (whose
                // recovery was triggered by a sibling's device loss) would stay blank until the
                // remote desktop changes.
                env.shared.wake.notify();
                return Ok(());
            }
            Err(e) => {
                tracing::warn!(attempt, error = %e, "device recovery attempt failed");
                last = e;
                std::thread::sleep(RECOVERY_RETRY_DELAY);
            }
        }
    }
    Err(last)
}

fn rebuild(env: &RenderEnv, gpu: &mut Gpu) -> Result<(), PresenterError> {
    let config = env.shared.settings().config;
    let dev = env.pool.current()?;
    let generation = env.pool.generation();
    let swapchain = create_swapchain(&dev, &config)?;
    if let (Some(panel), Some(ui)) = (&env.panel, env.ui.as_deref()) {
        let sc1: IDXGISwapChain1 = swapchain.cast()?;
        rebind_on_ui_thread(ui, panel, sc1, &|| env.stop_requested())?;
    }
    let fresh = Gpu::new(dev, swapchain, config, generation)?;
    env.shared.frame.mark_all_dirty();
    *gpu = fresh; // the old swapchain/device resources are released here
    Ok(())
}
