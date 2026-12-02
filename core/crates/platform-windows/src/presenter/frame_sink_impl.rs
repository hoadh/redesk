//! `FrameSink` for [`PresenterView`] and the factory the shell wires into `PlatformServices`.
//!
//! The sink side never blocks on the GPU: `update` copies the dirty rects into the CPU canvas
//! under a short lock and pokes the render thread with one event; uploading and presenting
//! happen on the render thread, coalesced per vsync.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use redesk_core::error::{RedeskError, Result as CoreResult};
use redesk_core::session::{
    FrameSink, FrameSinkFactory, FrameSource, PointerUpdate, Rect, ViewHandle,
};

use super::device_pool::DevicePool;
use super::presenter_view::PresenterView;
use super::view_binding::UiDispatcher;
use super::{PresenterConfig, PresenterError};

impl FrameSink for PresenterView {
    fn set_size(&self, width: u32, height: u32) {
        match self.shared.frame.set_size(width, height) {
            Ok(true) => self.shared.wake.notify(),
            Ok(false) => {}
            Err(e) => tracing::warn!(error = %e, "remote size rejected by the presenter"),
        }
    }

    fn update(&self, rects: &[Rect], source: FrameSource<'_>) {
        let out = self.shared.frame.update(rects, source);
        let c = &self.shared.counters;
        if out.accepted > 0 {
            c.updates_accepted.fetch_add(1, Ordering::Relaxed);
            self.shared.wake.notify();
        }
        c.rects_clamped
            .fetch_add(u64::from(out.clamped), Ordering::Relaxed);
        c.rects_rejected
            .fetch_add(u64::from(out.rejected), Ordering::Relaxed);
    }

    fn pointer(&self, update: PointerUpdate) {
        match self.shared.cursor.apply(update) {
            Ok(true) => self.shared.wake.notify(),
            Ok(false) => {}
            Err(e) => tracing::warn!(error = %e, "pointer shape rejected by the presenter"),
        }
    }
}

/// Owns the views of one app and the device pool they share.
///
/// Wiring (see the module docs of `presenter_view` for the lifecycle):
/// * any thread at startup: [`Self::prewarm`] (creates the D3D device off the UI thread);
/// * UI thread, tab shown: `create_view` once, then `attach(view, panel_ptr, config)`;
/// * session open: `SessionManager::open_in_view(.., view)` -> [`FrameSinkFactory::create`]
///   returns the view as the session's sink;
/// * UI thread, tab hidden/closed: `detach(view)`; tab destroyed: `destroy_view(view)`.
pub struct PresenterFrameSinkFactory {
    pool: Arc<DevicePool>,
    ui: Option<Arc<dyn UiDispatcher>>,
    views: Mutex<HashMap<u64, Arc<PresenterView>>>,
    next: AtomicU64,
}

impl std::fmt::Debug for PresenterFrameSinkFactory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PresenterFrameSinkFactory")
            .field("views", &self.views().len())
            .finish_non_exhaustive()
    }
}

impl PresenterFrameSinkFactory {
    pub fn new(pool: Arc<DevicePool>, ui: Option<Arc<dyn UiDispatcher>>) -> Self {
        Self {
            pool,
            ui,
            views: Mutex::new(HashMap::new()),
            next: AtomicU64::new(1),
        }
    }

    fn views(&self) -> MutexGuard<'_, HashMap<u64, Arc<PresenterView>>> {
        self.views.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn pool(&self) -> &Arc<DevicePool> {
        &self.pool
    }

    /// Creates the D3D device now. Call from a background thread at startup.
    pub fn prewarm(&self) -> Result<String, PresenterError> {
        self.pool.prewarm()
    }

    /// `SystemEvents` hook: display/GPU adapter set changed. Views rebuild on the new device.
    pub fn on_adapter_changed(&self) {
        self.pool.on_adapter_changed();
    }

    /// Registers a new, unattached view and returns its opaque handle (never 0).
    pub fn create_view(&self) -> Result<ViewHandle, PresenterError> {
        let view = PresenterView::new(self.pool.clone(), self.ui.clone())?;
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.views().insert(id, view);
        Ok(ViewHandle(id))
    }

    pub fn view(&self, handle: ViewHandle) -> Option<Arc<PresenterView>> {
        self.views().get(&handle.0).cloned()
    }

    fn require(&self, handle: ViewHandle) -> Result<Arc<PresenterView>, PresenterError> {
        self.view(handle)
            .ok_or(PresenterError::UnknownView(handle.0))
    }

    /// UI thread. Binds the view to the panel (`IInspectable*` of a `SwapChainPanel`).
    ///
    /// # Safety
    /// `panel_ptr` must be null or a live `SwapChainPanel` `IInspectable*` for the duration of
    /// this call; keep the panel alive until `detach`/`destroy_view`.
    pub unsafe fn attach(
        &self,
        handle: ViewHandle,
        panel_ptr: u64,
        config: PresenterConfig,
    ) -> Result<(), PresenterError> {
        // SAFETY: forwarded caller contract.
        unsafe { self.require(handle)?.attach_panel(panel_ptr, config) }
    }

    /// Any thread: new swapchain size in physical pixels + composition scale.
    pub fn resize(
        &self,
        handle: ViewHandle,
        config: PresenterConfig,
    ) -> Result<(), PresenterError> {
        self.require(handle)?.resize(config)
    }

    /// UI thread. Stops rendering and clears the panel; the view stays registered for re-attach.
    pub fn detach(&self, handle: ViewHandle) -> Result<(), PresenterError> {
        self.require(handle)?.detach_on_ui_thread()
    }

    /// App shutdown, any thread: stops every remaining view (render threads join, panels are
    /// released through the UI dispatcher) and forgets them, so the device pool can go next.
    /// Views the shell already detached and destroyed are not in the list: no double detach.
    pub fn shutdown_views(&self) {
        let views: Vec<_> = self.views().drain().map(|(_, v)| v).collect();
        for view in views {
            view.shutdown();
        }
    }

    /// Forgets a view without touching its panel (the owner detached it on the UI thread
    /// already, or never bound one). Any thread; unknown handles are a no-op.
    pub fn forget_view(&self, handle: ViewHandle) {
        self.views().remove(&handle.0);
    }

    /// UI thread. Detaches and forgets the view (sessions still holding its sink keep working
    /// against the detached canvas).
    pub fn destroy_view(&self, handle: ViewHandle) -> Result<(), PresenterError> {
        let Some(view) = self.view(handle) else {
            return Ok(());
        };
        view.detach_on_ui_thread()?;
        self.views().remove(&handle.0);
        Ok(())
    }
}

impl FrameSinkFactory for PresenterFrameSinkFactory {
    fn create(&self, view: ViewHandle) -> CoreResult<Arc<dyn FrameSink>> {
        let v = self.view(view).ok_or_else(|| RedeskError::NotFound {
            what: format!("view {}", view.0),
        })?;
        Ok(v)
    }
}
