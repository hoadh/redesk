//! `PresenterView`: one UI view (a `SwapChainPanel`) that renders one remote canvas.
//!
//! Lifecycle (ADR 0003 / phase 05):
//!
//! ```text
//! Loaded   -> attach_panel(ptr)  [UI thread]  epoch++, swapchain bound, render thread started
//! Unloaded -> detach_on_ui_thread() [UI]      stop render, quiesce (<= 500 ms, then force),
//!                                             SetSwapChain(null), release the panel reference
//! dropped  -> same, without a UI-thread caller: the panel clear is posted to the UI dispatcher
//! ```
//!
//! Shutdown order (app exit): sessions close -> `detach_on_ui_thread` for every view (UI thread)
//! -> drop views -> drop the factory / device pool last (D3D device released after its views).
//! Protocol threads only ever write the CPU canvas ([`super::frame_sink_impl`]); a view without
//! an attachment keeps absorbing frames, so a session survives tab moves and render failures.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use windows::Win32::Graphics::Dxgi::IDXGISwapChain1;
use windows_core::Interface;

use super::cursor_overlay::CursorMode;
use super::device_pool::DevicePool;
use super::frame_stats::FrameStatsSnapshot;
use super::render_loop::{Gpu, RenderEnv};
use super::render_supervisor::RenderSupervisor;
use super::scaling::{ScaleMode, compute_layout};
use super::swapchain_panel_binding::PanelBinding;
use super::view_binding::{PanelSlot, UiDispatcher, create_swapchain};
use super::view_epoch::{QUIESCE_TIMEOUT, Quiesce};
use super::view_shared::{CounterSnapshot, StatusCallback, ViewShared, ViewStatus};
use super::{PresenterConfig, PresenterError};
use crate::input::pointer::Mapped;
use crate::owned_handle::OwnedHandle;
use crate::panic_guard::guard;

const PANEL_VSYNC_WAIT_MS: u32 = 1000;
const OFFSCREEN_VSYNC_WAIT_MS: u32 = 8;

#[derive(Debug)]
struct Attachment {
    panel: Option<Arc<PanelSlot>>,
    supervisor: RenderSupervisor,
}

pub struct PresenterView {
    pub(super) shared: Arc<ViewShared>,
    pool: Arc<DevicePool>,
    ui: Option<Arc<dyn UiDispatcher>>,
    attachment: Mutex<Option<Attachment>>,
}

impl std::fmt::Debug for PresenterView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PresenterView")
            .field("status", &self.status())
            .field("attached", &self.is_attached())
            .finish_non_exhaustive()
    }
}

impl PresenterView {
    /// `ui` lets the presenter run UI-thread work from other threads (panel re-bind after device
    /// loss, deferred panel clear on drop). Without it those two cases degrade as documented.
    pub fn new(
        pool: Arc<DevicePool>,
        ui: Option<Arc<dyn UiDispatcher>>,
    ) -> Result<Arc<Self>, PresenterError> {
        let shared = Arc::new(ViewShared::new()?);
        pool.subscribe(&shared.wake);
        Ok(Arc::new(Self {
            shared,
            pool,
            ui,
            attachment: Mutex::new(None),
        }))
    }

    fn attachment(&self) -> MutexGuard<'_, Option<Attachment>> {
        self.attachment.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// UI thread. Binds a new swapchain to the panel behind `panel_ptr` and starts rendering.
    /// Replaces a previous attachment of this view (new epoch).
    ///
    /// # Safety
    /// `panel_ptr` must be null or a live `IInspectable*` of a WinUI `SwapChainPanel` for the
    /// duration of this call; the caller keeps the panel alive until detach.
    pub unsafe fn attach_panel(
        &self,
        panel_ptr: u64,
        config: PresenterConfig,
    ) -> Result<(), PresenterError> {
        // SAFETY: forwarded caller contract.
        let binding = unsafe { PanelBinding::from_raw(panel_ptr) }?;
        self.detach_on_ui_thread()?;
        self.attach_inner(Some(binding), config, PANEL_VSYNC_WAIT_MS)
    }

    /// Test variant of [`Self::attach_panel`] with a short vsync wait: a fake panel has no
    /// compositor, so the frame-latency object never signals and the production 1 s wait would
    /// starve the render loop.
    ///
    /// # Safety
    /// Same contract as [`Self::attach_panel`].
    #[cfg(feature = "test-hooks")]
    pub unsafe fn attach_panel_for_tests(
        &self,
        panel_ptr: u64,
        config: PresenterConfig,
        vsync_wait_ms: u32,
    ) -> Result<(), PresenterError> {
        // SAFETY: forwarded caller contract.
        let binding = unsafe { PanelBinding::from_raw(panel_ptr) }?;
        self.detach_on_ui_thread()?;
        self.attach_inner(Some(binding), config, vsync_wait_ms)
    }

    /// Any thread. Renders into an unbound composition swapchain (tests, headless).
    pub fn attach_offscreen(&self, config: PresenterConfig) -> Result<(), PresenterError> {
        if matches!(
            self.attachment().as_ref(),
            Some(Attachment { panel: Some(_), .. })
        ) {
            // Dropping it here would leave the panel showing a dead swapchain and leak its slot.
            return Err(PresenterError::Thread(
                "view is bound to a panel: detach_on_ui_thread first".into(),
            ));
        }
        self.stop_attachment();
        self.attach_inner(None, config, OFFSCREEN_VSYNC_WAIT_MS)
    }

    fn attach_inner(
        &self,
        binding: Option<PanelBinding>,
        config: PresenterConfig,
        vsync_wait_ms: u32,
    ) -> Result<(), PresenterError> {
        config.validate()?;
        let dev = self.pool.current()?;
        let generation = self.pool.generation();
        let swapchain = create_swapchain(&dev, &config)?;
        let panel = binding.map(|b| Arc::new(PanelSlot::new(b)));
        let rollback = |panel: &Option<Arc<PanelSlot>>| {
            if let Some(p) = panel {
                p.clear_on_ui_thread();
            }
        };
        if let Some(p) = &panel {
            let sc1: IDXGISwapChain1 = swapchain.cast()?;
            if let Err(e) = p.set_swapchain(&sc1) {
                rollback(&panel);
                return Err(e);
            }
        }
        let started = (|| {
            let gpu = Gpu::new(dev.clone(), swapchain, config, generation)?;
            let shared = &self.shared;
            shared.update_settings(|s| s.config = config);
            shared.frame.mark_all_dirty();
            shared.stats.set_adapter(dev.adapter_name.clone());
            shared.stats.set_size(config.width, config.height);
            let env = RenderEnv {
                shared: shared.clone(),
                pool: self.pool.clone(),
                epoch: shared.gate.begin_epoch(),
                stop: Arc::new(OwnedHandle::new_manual_reset_event()?),
                panel: panel.clone(),
                ui: self.ui.clone(),
                vsync_wait_ms,
            };
            RenderSupervisor::spawn(env, gpu)
        })();
        match started {
            Ok(supervisor) => {
                self.shared.counters.attaches.fetch_add(1, Relaxed);
                *self.attachment() = Some(Attachment { panel, supervisor });
                self.shared.wake.notify();
                Ok(())
            }
            Err(e) => {
                self.shared.gate.quiesce(Duration::ZERO);
                rollback(&panel);
                Err(e)
            }
        }
    }

    /// Stops rendering of `a`: signal, quiesce (bounded), join (bounded).
    fn stop_render(&self, a: &mut Attachment) {
        a.supervisor.signal_stop();
        let forced = self.shared.gate.quiesce(QUIESCE_TIMEOUT) == Quiesce::Forced;
        if forced {
            self.shared.counters.quiesce_forced.fetch_add(1, Relaxed);
            tracing::warn!("quiesce timed out; forcing detach with a present in flight");
        }
        a.supervisor.join_within(if forced {
            Duration::from_millis(50)
        } else {
            QUIESCE_TIMEOUT
        });
    }

    /// Stops an attachment that has no panel (offscreen) or leaves the panel to the caller.
    fn stop_attachment(&self) -> Option<Attachment> {
        let mut a = self.attachment().take()?;
        self.stop_render(&mut a);
        self.shared.set_status(ViewStatus::Detached);
        Some(a)
    }

    /// UI thread. Stops rendering, quiesces, then clears the panel and releases it. Idempotent.
    /// Errors with `WrongThread` (and changes nothing) when called off the panel's UI thread.
    pub fn detach_on_ui_thread(&self) -> Result<(), PresenterError> {
        {
            let guard = self.attachment();
            if let Some(Attachment { panel: Some(p), .. }) = guard.as_ref()
                && !p.on_ui_thread()
            {
                return Err(PresenterError::WrongThread);
            }
        }
        if let Some(a) = self.stop_attachment()
            && let Some(p) = a.panel
        {
            p.clear_on_ui_thread();
        }
        Ok(())
    }

    pub fn is_attached(&self) -> bool {
        self.attachment().is_some()
    }

    /// Requests a new swapchain size / DPI scale (physical pixels); applied before the next frame.
    pub fn resize(&self, config: PresenterConfig) -> Result<(), PresenterError> {
        config.validate()?;
        self.shared.update_settings(|s| s.config = config);
        Ok(())
    }

    pub fn set_scale_mode(&self, mode: ScaleMode) {
        self.shared.update_settings(|s| s.mode = mode);
    }

    /// Letterbox color (the app theme background), components 0..=1.
    pub fn set_letterbox_color(&self, r: f32, g: f32, b: f32) {
        let c = |v: f32| {
            if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                0.0
            }
        };
        self.shared
            .update_settings(|s| s.letterbox = [c(r), c(g), c(b), 1.0]);
    }

    pub fn set_cursor_mode(&self, mode: CursorMode) {
        self.shared.update_settings(|s| s.cursor_mode = mode);
    }

    /// Remote pointer position (hotspot, remote pixels) for the software cursor.
    pub fn set_pointer_position(&self, x: i32, y: i32) {
        self.shared.cursor.set_position(x, y);
        self.shared.wake.notify();
    }

    /// Maps a view pixel (swapchain pixels) to the remote pixel under it, `None` in the letterbox.
    pub fn view_to_remote(&self, x: f32, y: f32) -> Option<(i32, i32)> {
        let s = self.shared.settings();
        let layout = compute_layout(
            s.mode,
            self.shared.frame.size(),
            (s.config.width, s.config.height),
        )?;
        layout.view_to_remote(x, y)
    }

    /// Maps a pointer position in view-local DIPs (what WinUI reports) to the remote pixel under
    /// it with the layout the presenter is drawing right now, so what the user sees is what is
    /// clicked. The position is clamped into the desktop; `Mapped::inside` is `false` over the
    /// letterbox. `None` while the geometry is unknown (nothing drawn yet) or the input is not
    /// finite.
    pub fn map_dip(&self, x_dip: f32, y_dip: f32) -> Option<Mapped> {
        if !x_dip.is_finite() || !y_dip.is_finite() {
            return None;
        }
        let s = self.shared.settings();
        let layout = compute_layout(
            s.mode,
            self.shared.frame.size(),
            (s.config.width, s.config.height),
        )?;
        let (x, y, inside) =
            layout.view_to_remote_clamped(x_dip * s.config.scale_x, y_dip * s.config.scale_y);
        Some(Mapped { x, y, inside })
    }

    pub fn status(&self) -> ViewStatus {
        self.shared.status()
    }

    /// Called from the render thread on every status change (panic-contained). Keep it short.
    pub fn set_status_callback(&self, cb: Option<StatusCallback>) {
        self.shared.set_callback(cb);
    }

    pub fn counters(&self) -> CounterSnapshot {
        self.shared.snapshot_counters()
    }

    pub fn stats(&self) -> FrameStatsSnapshot {
        self.shared.stats.snapshot()
    }

    #[cfg(feature = "test-hooks")]
    pub fn hooks(&self) -> &super::test_hooks::Hooks {
        &self.shared.hooks
    }
}

impl PresenterView {
    /// Any thread. Stops rendering and releases the panel as a dropped view would: directly on
    /// the UI thread, otherwise through the UI dispatcher. For app shutdown, when views that the
    /// shell never detached must stop before the device goes. Idempotent.
    pub fn shutdown(&self) {
        self.finalize();
    }

    fn finalize(&self) {
        let Some(a) = self.stop_attachment() else {
            return;
        };
        let Some(panel) = a.panel else {
            return;
        };
        if panel.on_ui_thread() {
            panel.clear_on_ui_thread();
        } else if let Some(ui) = &self.ui {
            let job_panel = panel.clone();
            let posted = ui.post(Box::new(move || {
                guard("deferred panel clear", (), || {
                    job_panel.clear_on_ui_thread()
                });
            }));
            if !posted {
                tracing::error!(
                    "UI dispatcher is gone: the panel keeps the last frame of a dropped view"
                );
            }
        } else {
            tracing::error!(
                "presenter view dropped off the UI thread without detach and without a UI dispatcher: \
                 the panel keeps the last frame"
            );
        }
    }
}

impl Drop for PresenterView {
    /// Finalizes a view that was never detached (ADR 0003 gap M4): rendering is quiesced here;
    /// the panel clear runs directly on the UI thread, or is posted to the dispatcher otherwise.
    fn drop(&mut self) {
        self.finalize();
    }
}
