//! Binding of a view's swapchain to its `SwapChainPanel`, and everything that must run on the UI
//! thread to do so.
//!
//! * [`UiDispatcher`]: supplied by the shell at view creation. The presenter uses it to run
//!   UI-thread work from other threads: re-binding a new swapchain after device loss, and the
//!   deferred panel clear when a view is dropped off the UI thread (ADR 0003 gap M4).
//! * [`PanelSlot`]: the thread-pinned [`PanelBinding`] plus an ownership token. Panels are
//!   claimed by identity: when a view is dropped late (posted clear) after a newer attach took
//!   the same panel over, the stale clear is a no-op instead of blanking the new view.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGISwapChain1, IDXGISwapChain2,
};
use windows_core::Interface;

use super::d3d11_device::SharedDevice;
use super::swapchain_panel_binding::PanelBinding;
use super::{PresenterConfig, PresenterError, SWAPCHAIN_BUFFERS, SWAPCHAIN_FLAGS, render_thread};
use crate::panic_guard::guard;

/// Runs a closure on the UI thread (a `DispatcherQueue.TryEnqueue` in the shell). Returns
/// `false` when the queue is gone (app shutting down); the job is then dropped unrun.
pub trait UiDispatcher: Send + Sync {
    fn post(&self, job: Box<dyn FnOnce() + Send>) -> bool;
}

/// How long a render thread waits for the UI thread to re-bind a swapchain.
const UI_REBIND_TIMEOUT: Duration = Duration::from_millis(500);

/// panel identity -> token of the attachment that currently owns the panel's swapchain.
static OWNERS: Mutex<Option<HashMap<usize, u64>>> = Mutex::new(None);
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

fn with_owners<R>(f: impl FnOnce(&mut HashMap<usize, u64>) -> R) -> R {
    let mut g = OWNERS.lock().unwrap_or_else(|p| p.into_inner());
    f(g.get_or_insert_with(HashMap::new))
}

/// A bound panel. All methods that touch XAML run on the thread that created the binding.
#[derive(Debug)]
pub(crate) struct PanelSlot {
    binding: Mutex<Option<PanelBinding>>,
    identity: usize,
    token: u64,
}

impl PanelSlot {
    /// Claims the panel for a new attachment (a previous owner's later clear becomes a no-op).
    pub fn new(binding: PanelBinding) -> Self {
        let identity = binding.identity();
        let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
        with_owners(|m| m.insert(identity, token));
        Self {
            binding: Mutex::new(Some(binding)),
            identity,
            token,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<PanelBinding>> {
        self.binding.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn is_owner(&self) -> bool {
        with_owners(|m| m.get(&self.identity) == Some(&self.token))
    }

    /// True when it is safe to touch the panel from the calling thread.
    pub fn on_ui_thread(&self) -> bool {
        self.lock()
            .as_ref()
            .is_none_or(PanelBinding::is_current_thread)
    }

    /// UI thread: shows `sc` in the panel. Refused once another attachment took the panel over.
    pub fn set_swapchain(&self, sc: &IDXGISwapChain1) -> Result<(), PresenterError> {
        if !self.is_owner() {
            return Err(PresenterError::Thread(
                "panel taken over by a newer attach".into(),
            ));
        }
        match self.lock().as_ref() {
            Some(b) => b.set_swapchain(Some(sc)),
            None => Err(PresenterError::InvalidPanel),
        }
    }

    /// UI thread: clears the panel (only if still the owner) and releases the binding.
    /// Idempotent.
    pub fn clear_on_ui_thread(&self) {
        let Some(binding) = self.lock().take() else {
            return;
        };
        if self.is_owner() {
            if let Err(e) = binding.set_swapchain(None) {
                tracing::error!(error = %e, "failed to clear the panel swapchain");
            }
            with_owners(|m| m.remove(&self.identity));
        }
        drop(binding); // released here, on the UI thread
    }
}

/// Creates the composition swapchain of a view (flip model, 2 buffers, waitable, latency 1,
/// inverse-DPI transform so one buffer pixel = one physical pixel).
pub(crate) fn create_swapchain(
    dev: &SharedDevice,
    config: &PresenterConfig,
) -> Result<IDXGISwapChain2, PresenterError> {
    config.validate()?;
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: config.width,
        Height: config.height,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        Stereo: false.into(),
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: SWAPCHAIN_BUFFERS,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
        Flags: SWAPCHAIN_FLAGS.0 as u32,
    };
    // SAFETY: valid device + descriptor; composition swapchains need no window.
    let swapchain: IDXGISwapChain2 = unsafe {
        let sc1: IDXGISwapChain1 =
            dev.factory
                .CreateSwapChainForComposition(&dev.device, &desc, None)?;
        let sc2: IDXGISwapChain2 = sc1.cast()?;
        sc2.SetMaximumFrameLatency(1)?;
        sc2
    };
    render_thread::set_dpi_transform(&swapchain, config)?;
    Ok(swapchain)
}

/// Render thread: asks the UI thread to show `sc` in `panel` and waits (bounded, abortable).
pub(crate) fn rebind_on_ui_thread(
    ui: &dyn UiDispatcher,
    panel: &Arc<PanelSlot>,
    sc: IDXGISwapChain1,
    abort: &dyn Fn() -> bool,
) -> Result<(), PresenterError> {
    let (tx, rx) = channel();
    let slot = panel.clone();
    let posted = ui.post(Box::new(move || {
        let r = guard(
            "panel rebind",
            Err(PresenterError::Thread(
                "panic while re-binding the panel".into(),
            )),
            || slot.set_swapchain(&sc),
        );
        let _ = tx.send(r);
    }));
    if !posted {
        return Err(PresenterError::Thread("UI dispatcher is gone".into()));
    }
    let start = Instant::now();
    loop {
        match rx.recv_timeout(Duration::from_millis(5)) {
            Ok(r) => return r,
            Err(RecvTimeoutError::Disconnected) => {
                return Err(PresenterError::Thread("UI rebind job was dropped".into()));
            }
            Err(RecvTimeoutError::Timeout) => {
                if abort() || start.elapsed() > UI_REBIND_TIMEOUT {
                    return Err(PresenterError::Thread(
                        "UI thread did not re-bind in time".into(),
                    ));
                }
            }
        }
    }
}
