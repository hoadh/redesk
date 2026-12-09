//! One session tab on Windows: a [`PresenterView`] plus the pointer state needed to turn the
//! shell's input into protocol input (single source of truth for key, pointer and wheel mapping).

use std::sync::{Arc, Mutex, PoisonError};

use platform_windows::input::pointer::PointerMapper;
use platform_windows::input::scancode::os_to_wire;
use platform_windows::input::windowed_text::WindowedText;
use platform_windows::presenter::{
    PresenterConfig, PresenterError, PresenterFrameSinkFactory, PresenterView, ViewStatus,
};
use redesk_core::RedeskError;
use redesk_core::error::Result;
use redesk_core::session::{FrameSink, InputEvent, ViewGeometry, ViewHandle};

use crate::session_types::FfiInputEvent;
use crate::shell::{FfiPresenterStats, FfiViewStatus, ShellView};

pub(super) fn map_presenter_error(e: &PresenterError) -> RedeskError {
    match e {
        PresenterError::InvalidPanel => {
            RedeskError::invalid("panel", "not a SwapChainPanel pointer")
        }
        PresenterError::InvalidSize { .. } => RedeskError::invalid("size", e.to_string()),
        PresenterError::UnknownView(_) => RedeskError::not_found(e.to_string()),
        other => RedeskError::internal(other.to_string()),
    }
}

fn config(geometry: ViewGeometry) -> PresenterConfig {
    let scale = f32::from(geometry.scale_percent) / 100.0;
    PresenterConfig {
        width: geometry.width,
        height: geometry.height,
        scale_x: scale,
        scale_y: scale,
    }
}

pub(super) fn status_to_ffi(status: ViewStatus) -> FfiViewStatus {
    match status {
        ViewStatus::Detached => FfiViewStatus::Detached,
        ViewStatus::Running => FfiViewStatus::Running,
        ViewStatus::Recovering => FfiViewStatus::Recovering,
        ViewStatus::Failed(message) => FfiViewStatus::Failed { message },
    }
}

/// The wire form of a key the shell reported with OS conventions; `None` drops the event.
fn key_event(scancode: u16, extended: bool, down: bool) -> Option<InputEvent> {
    let (scancode, extended) = os_to_wire(scancode, extended)?;
    Some(InputEvent::Key {
        scancode,
        extended,
        down,
        text: None,
    })
}

/// Input of a session without a view: keys and focus only (pointer needs the layout, wheel the
/// notch accumulator).
pub(super) fn translate_detached(event: &FfiInputEvent) -> Option<InputEvent> {
    match *event {
        FfiInputEvent::Key {
            scancode,
            extended,
            down,
        } => key_event(scancode, extended, down),
        FfiInputEvent::FocusLost => Some(InputEvent::FocusLost),
        // Wheel needs the pointer state (notch accumulation), which only a view has.
        FfiInputEvent::Wheel { .. } | FfiInputEvent::Pointer { .. } => None,
    }
}

pub(super) struct WindowsView {
    factory: Arc<PresenterFrameSinkFactory>,
    handle: ViewHandle,
    view: Arc<PresenterView>,
    pointer: Mutex<PointerMapper>,
    /// Text of windowed key-downs (VNC needs the typed character, not the bare scancode).
    keys: Mutex<WindowedText>,
}

impl WindowsView {
    pub(super) fn new(
        factory: Arc<PresenterFrameSinkFactory>,
        handle: ViewHandle,
        view: Arc<PresenterView>,
    ) -> Self {
        Self {
            factory,
            handle,
            view,
            pointer: Mutex::new(PointerMapper::new()),
            keys: Mutex::new(WindowedText::new()),
        }
    }
}

impl Drop for WindowsView {
    /// A view that was never unbound is finalized by the presenter itself (`PresenterView::drop`
    /// posts the panel clear to the UI thread); here only the factory's reference goes.
    fn drop(&mut self) {
        self.factory.forget_view(self.handle);
    }
}

impl ShellView for WindowsView {
    fn sink(&self) -> Arc<dyn FrameSink> {
        self.view.clone()
    }

    unsafe fn bind_panel(&self, panel_ptr: u64, geometry: ViewGeometry) -> Result<()> {
        // SAFETY: forwarded caller contract (see `ShellView::bind_panel`).
        unsafe {
            self.factory
                .attach(self.handle, panel_ptr, config(geometry))
        }
        .map_err(|e| map_presenter_error(&e))
    }

    fn resize(&self, geometry: ViewGeometry) -> Result<()> {
        self.view
            .resize(config(geometry))
            .map_err(|e| map_presenter_error(&e))
    }

    fn unbind(&self) -> Result<()> {
        self.factory
            .destroy_view(self.handle)
            .map_err(|e| map_presenter_error(&e))
    }

    fn translate(&self, event: &FfiInputEvent) -> Option<InputEvent> {
        match *event {
            FfiInputEvent::Key {
                scancode,
                extended,
                down,
            } => {
                let mut event = key_event(scancode, extended, down)?;
                if let InputEvent::Key {
                    scancode: wire_sc,
                    extended: wire_ext,
                    text,
                    ..
                } = &mut event
                {
                    *text = self
                        .keys
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .key(scancode, extended, (*wire_sc, *wire_ext), down);
                }
                Some(event)
            }
            FfiInputEvent::Pointer { x, y, buttons } => {
                let mapped = self.view.map_dip(x, y)?;
                // The software cursor follows the mapped position even when a press in the
                // letterbox is dropped.
                self.view
                    .set_pointer_position(mapped.x as i32, mapped.y as i32);
                self.pointer
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .pointer_mapped(mapped, buttons)
            }
            FfiInputEvent::Wheel { dx, dy } => self
                .pointer
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .wheel(i32::from(dx), i32::from(dy)),
            FfiInputEvent::FocusLost => {
                self.pointer
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .reset();
                self.keys
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .reset();
                Some(InputEvent::FocusLost)
            }
        }
    }

    fn stats(&self) -> Option<FfiPresenterStats> {
        let s = self.view.stats();
        let c = self.view.counters();
        Some(FfiPresenterStats {
            status: status_to_ffi(self.view.status()),
            frames_presented: c.presents,
            updates_accepted: c.updates_accepted,
            uploads: c.uploads,
            refresh_intervals: s.refresh_intervals,
            missed_intervals: s.missed_intervals,
            stats_unavailable: s.stats_unavailable,
            on_time_ratio: s.on_time_ratio(),
            cpu_frame_avg_us: s.cpu_frame_avg_us,
            cpu_frame_max_us: s.cpu_frame_max_us,
            width: s.width,
            height: s.height,
            adapter_name: s.adapter_name,
            device_recoveries: c.device_recoveries,
            render_restarts: c.render_restarts,
            attaches: c.attaches,
            quiesce_forced: c.quiesce_forced,
        })
    }
}

#[cfg(test)]
mod tests {
    use platform_windows::input::pointer::buttons;
    use platform_windows::presenter::DevicePool;

    use super::*;

    /// A WARP-backed offscreen view: 800x600 physical pixels at 125 % (640x480 DIPs) showing a
    /// 1600x900 desktop in Fit mode: scale 0.5, picture 800x450 with 75 px bars top and bottom.
    fn view() -> WindowsView {
        let factory = Arc::new(PresenterFrameSinkFactory::new(
            DevicePool::global_warp(),
            None,
        ));
        let handle = factory.create_view().unwrap();
        let presenter = factory.view(handle).unwrap();
        presenter
            .attach_offscreen(PresenterConfig {
                width: 800,
                height: 600,
                scale_x: 1.25,
                scale_y: 1.25,
            })
            .unwrap();
        presenter.set_size(1600, 900);
        WindowsView::new(factory, handle, presenter)
    }

    fn ptr(x: f32, y: f32, buttons: u8) -> FfiInputEvent {
        FfiInputEvent::Pointer { x, y, buttons }
    }

    fn at(e: Option<InputEvent>) -> (f32, f32, u8) {
        match e {
            Some(InputEvent::Pointer { x, y, buttons }) => (x, y, buttons),
            other => panic!("expected a pointer event, got {other:?}"),
        }
    }

    #[test]
    fn pointer_dips_map_to_remote_pixels_with_the_presented_layout() {
        let v = view();
        // Centre of the view: 320x240 DIPs = 400x300 px = remote 800x450.
        let (x, y, b) = at(v.translate(&ptr(320.0, 240.0, 0)));
        assert!(
            (x - 800.0).abs() < 1.0 && (y - 450.0).abs() < 1.0,
            "{x},{y}"
        );
        assert_eq!(b, 0);
        // Left edge of the picture, DIP 0 -> remote 0.
        let (x, _, _) = at(v.translate(&ptr(0.0, 240.0, 0)));
        assert!(x.abs() < 1.0);
    }

    #[test]
    fn letterbox_moves_clamp_but_presses_are_dropped_and_releases_are_not() {
        let v = view();
        // 10 DIPs from the top is 12.5 px: inside the 75 px bar.
        let (_, y, _) = at(v.translate(&ptr(320.0, 10.0, 0)));
        assert_eq!(y, 0.0, "moves keep tracking at the edge");
        assert!(
            v.translate(&ptr(320.0, 10.0, buttons::LEFT)).is_none(),
            "a press in the letterbox is dropped"
        );
        // Press inside, drag out, release outside: both transitions are reported.
        assert!(v.translate(&ptr(320.0, 240.0, buttons::LEFT)).is_some());
        assert!(v.translate(&ptr(320.0, 10.0, buttons::LEFT)).is_some());
        let (_, _, b) = at(v.translate(&ptr(320.0, 10.0, 0)));
        assert_eq!(b, 0);
    }

    #[test]
    fn keys_use_the_wire_convention_and_unmappable_keys_are_dropped() {
        let v = view();
        let key = |scancode, extended| FfiInputEvent::Key {
            scancode,
            extended,
            down: true,
        };
        // Windows reports NumLock as 0x45 extended and Pause as 0x45 plain; the wire swaps them.
        assert_eq!(
            v.translate(&key(0x45, true)),
            Some(InputEvent::Key {
                scancode: 0x45,
                extended: false,
                down: true,
                text: None
            })
        );
        assert!(v.translate(&key(0, false)).is_none());
        assert!(v.translate(&key(0x22A, false)).is_none(), "fake shift");
        // Same wire key with and without a view; only the view resolves text.
        let wire = |e: Option<InputEvent>| match e {
            Some(InputEvent::Key {
                scancode, extended, ..
            }) => (scancode, extended),
            other => panic!("expected a key, got {other:?}"),
        };
        assert_eq!(
            wire(translate_detached(&key(0x1E, false))),
            wire(v.translate(&key(0x1E, false)))
        );
        assert!(translate_detached(&ptr(1.0, 1.0, 0)).is_none());
        assert!(translate_detached(&FfiInputEvent::Wheel { dx: 0, dy: 60 }).is_none());
    }

    #[test]
    fn wheel_accumulates_to_whole_notches_and_focus_loss_resets() {
        let v = view();
        let wheel = |dy| FfiInputEvent::Wheel { dx: 0, dy };
        assert!(v.translate(&wheel(60)).is_none());
        assert_eq!(
            v.translate(&wheel(60)),
            Some(InputEvent::Wheel { dx: 0, dy: 120 })
        );
        assert!(v.translate(&wheel(60)).is_none());
        assert_eq!(
            v.translate(&FfiInputEvent::FocusLost),
            Some(InputEvent::FocusLost)
        );
        assert!(
            v.translate(&wheel(60)).is_none(),
            "the remainder was forgotten"
        );
    }

    #[test]
    fn unbind_forgets_the_view_and_stats_report_the_presenter() {
        let v = view();
        let stats = v.stats().unwrap();
        assert_eq!((stats.width, stats.height), (800, 600));
        assert_eq!(stats.attaches, 1);
        v.unbind().unwrap();
        v.unbind().unwrap();
        assert!(v.factory.view(v.handle).is_none());
    }
}
