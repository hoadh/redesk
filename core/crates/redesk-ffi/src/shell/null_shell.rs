//! Shell for hosts without a native platform layer (non-Windows builds): frames are discarded,
//! input passes through unchanged (pointer positions are taken as remote pixels), nothing is
//! grabbed.

use std::sync::Arc;

use redesk_core::error::Result;
use redesk_core::ids::SessionId;
use redesk_core::session::{FrameSink, FrameSource, InputEvent, PointerUpdate, Rect, ViewGeometry};

use super::{FfiPresenterStats, PlatformShell, ShellOutput, ShellView, UiBridge, UiThread};
use crate::session_types::FfiInputEvent;

/// Sink that discards everything.
#[derive(Debug, Default)]
pub struct NullFrameSink;

impl FrameSink for NullFrameSink {
    fn set_size(&self, _width: u32, _height: u32) {}
    fn update(&self, _rects: &[Rect], _source: FrameSource<'_>) {}
    fn pointer(&self, _update: PointerUpdate) {}
}

/// View that accepts a bind and draws nothing.
#[derive(Debug, Default)]
pub struct NullView;

impl ShellView for NullView {
    fn sink(&self) -> Arc<dyn FrameSink> {
        Arc::new(NullFrameSink)
    }

    unsafe fn bind_panel(&self, _panel_ptr: u64, _geometry: ViewGeometry) -> Result<()> {
        Ok(())
    }

    fn resize(&self, _geometry: ViewGeometry) -> Result<()> {
        Ok(())
    }

    fn unbind(&self) -> Result<()> {
        Ok(())
    }

    fn translate(&self, event: &FfiInputEvent) -> Option<InputEvent> {
        event.clone().to_domain()
    }

    fn stats(&self) -> Option<FfiPresenterStats> {
        None
    }
}

#[derive(Debug, Default)]
pub struct NullShell {
    ui: UiBridge,
}

impl PlatformShell for NullShell {
    fn bind_output(&self, _output: Arc<dyn ShellOutput>) {}

    fn set_ui_thread(&self, ui: Box<dyn UiThread>) -> bool {
        self.ui.set(ui)
    }

    fn release_ui_thread(&self) {
        self.ui.release();
    }

    fn run_ui_job(&self, token: u64) -> bool {
        self.ui.run(token)
    }

    fn prepare_view(&self, _session: SessionId) -> Result<Arc<dyn ShellView>> {
        Ok(Arc::new(NullView))
    }

    fn set_main_window(&self, _hwnd: u64) -> Result<()> {
        Ok(())
    }

    fn set_focused(&self, _session: Option<SessionId>) {}

    fn release_focus(&self, _session: SessionId) {}

    fn set_grab(&self, _session: SessionId, _on: bool) {}

    fn set_fullscreen(&self, _session: SessionId, _on: bool) {}

    fn session_gone(&self, _session: SessionId) {}

    fn translate_detached(&self, event: &FfiInputEvent) -> Option<InputEvent> {
        event.clone().to_domain()
    }
}
