//! Pointer mapping: view-local DIP coordinates -> remote pixels, button mask, wheel accumulation.
//!
//! Pure functions and small state machines; no OS calls, so the presenter can share
//! [`ViewTransform`] (or mirror its three formulas) and the tests run anywhere.
//!
//! Letterbox policy: coordinates are always **clamped** into the remote desktop so a drag that
//! leaves the picture keeps tracking at the edge. A button *press* that lands in the letterbox
//! (outside the picture) is **dropped** ([`PointerMapper::pointer`] returns `None`); releases are
//! never dropped (no stuck buttons).

use redesk_core::session::InputEvent;

/// `buttons` bitmask of [`InputEvent::Pointer`].
pub mod buttons {
    pub const LEFT: u8 = 1;
    pub const RIGHT: u8 = 2;
    pub const MIDDLE: u8 = 4;
    pub const X1: u8 = 8;
    pub const X2: u8 = 16;
}

/// Builds the button mask from the WinUI `PointerPointProperties` flags.
pub fn buttons_from_flags(left: bool, right: bool, middle: bool, x1: bool, x2: bool) -> u8 {
    [
        (left, buttons::LEFT),
        (right, buttons::RIGHT),
        (middle, buttons::MIDDLE),
        (x1, buttons::X1),
        (x2, buttons::X2),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .fold(0, |mask, (_, bit)| mask | bit)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScaleMode {
    /// Uniform scale to fit, centered, letterboxed.
    Fit,
    /// 1 remote pixel = 1 view pixel; centered when smaller than the view, panned when larger.
    ActualSize,
    /// The remote desktop was resized to the view: 1:1 with no offset.
    RemoteResize,
}

/// Geometry of the presented picture inside the view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewTransform {
    pub mode: ScaleMode,
    /// View size in DIPs (what pointer events are reported in).
    pub view_width: f32,
    pub view_height: f32,
    /// Physical pixels per DIP (1.25 at 125 %).
    pub dpi_scale: f32,
    pub remote_width: u32,
    pub remote_height: u32,
    /// `ActualSize` only: remote pixel shown at the view's top-left corner. Clamped to the
    /// valid pan range; ignored on an axis where the remote is smaller than the view.
    pub pan_x: f32,
    pub pan_y: f32,
}

/// Result of mapping a view position.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mapped {
    /// Remote pixel position, clamped to `0..=remote_size - 1`.
    pub x: f32,
    pub y: f32,
    /// `false` when the view position was in the letterbox (outside the picture).
    pub inside: bool,
}

impl ViewTransform {
    fn valid(&self) -> bool {
        self.remote_width > 0
            && self.remote_height > 0
            && self.view_width > 0.0
            && self.view_height > 0.0
            && self.dpi_scale > 0.0
            && self.dpi_scale.is_finite()
    }

    /// `(scale, offset_x, offset_y)` in view *physical pixels*: `view_px = remote_px * scale +
    /// offset`. The picture occupies `remote_size * scale` starting at the offset.
    pub fn layout(&self) -> Option<(f32, f32, f32)> {
        if !self.valid() {
            return None;
        }
        let (vw, vh) = (
            self.view_width * self.dpi_scale,
            self.view_height * self.dpi_scale,
        );
        let (rw, rh) = (self.remote_width as f32, self.remote_height as f32);
        Some(match self.mode {
            ScaleMode::Fit => {
                let scale = (vw / rw).min(vh / rh);
                (scale, (vw - rw * scale) / 2.0, (vh - rh * scale) / 2.0)
            }
            ScaleMode::RemoteResize => (1.0, 0.0, 0.0),
            ScaleMode::ActualSize => {
                let axis = |view: f32, remote: f32, pan: f32| {
                    if remote <= view {
                        (view - remote) / 2.0
                    } else {
                        -pan.clamp(0.0, remote - view)
                    }
                };
                (1.0, axis(vw, rw, self.pan_x), axis(vh, rh, self.pan_y))
            }
        })
    }

    /// Maps a DIP position in the view to remote pixels. `None` for degenerate geometry or
    /// non-finite input.
    pub fn to_remote(&self, x_dip: f32, y_dip: f32) -> Option<Mapped> {
        if !x_dip.is_finite() || !y_dip.is_finite() {
            return None;
        }
        let (scale, ox, oy) = self.layout()?;
        let rx = (x_dip * self.dpi_scale - ox) / scale;
        let ry = (y_dip * self.dpi_scale - oy) / scale;
        let (rw, rh) = (self.remote_width as f32, self.remote_height as f32);
        let inside = rx >= 0.0 && ry >= 0.0 && rx < rw && ry < rh;
        Some(Mapped {
            x: rx.clamp(0.0, rw - 1.0),
            y: ry.clamp(0.0, rh - 1.0),
            inside,
        })
    }
}

/// Wheel units per notch (`WHEEL_DELTA`).
pub const WHEEL_DELTA: i32 = 120;

/// Pointer-side state: pressed buttons and sub-notch wheel remainders.
#[derive(Debug, Default)]
pub struct PointerMapper {
    held: u8,
    acc_x: i32,
    acc_y: i32,
}

impl PointerMapper {
    pub fn new() -> Self {
        Self::default()
    }

    /// Maps a pointer sample with the full button mask. Returns `None` when the position is
    /// invalid or a button press landed in the letterbox (see module docs).
    pub fn pointer(
        &mut self,
        t: &ViewTransform,
        x_dip: f32,
        y_dip: f32,
        mask: u8,
    ) -> Option<InputEvent> {
        let m = t.to_remote(x_dip, y_dip)?;
        self.pointer_mapped(m, mask)
    }

    /// Same as [`Self::pointer`] for a position the caller already mapped (the presenter maps with
    /// the layout it draws). Applies the letterbox press rule and tracks the held buttons.
    pub fn pointer_mapped(&mut self, m: Mapped, mask: u8) -> Option<InputEvent> {
        let pressed = mask & !self.held;
        if pressed != 0 && !m.inside {
            // Ignore the press; keep `held` so the matching release is still reported.
            return None;
        }
        self.held = mask;
        Some(InputEvent::Pointer {
            x: m.x,
            y: m.y,
            buttons: mask,
        })
    }

    pub fn held_buttons(&self) -> u8 {
        self.held
    }

    /// Focus lost / session switch: forget buttons and wheel remainders. The core releases the
    /// remote buttons on `FocusLost`.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Accumulates raw wheel deltas (Windows convention: 120 per notch, positive = up/right;
    /// hi-res devices report fractions) and returns an event once at least one whole notch is
    /// available. Emitted values are multiples of 120. A direction change drops the remainder.
    pub fn wheel(&mut self, delta_x: i32, delta_y: i32) -> Option<InputEvent> {
        let (dx, dy) = (
            take_notches(&mut self.acc_x, delta_x),
            take_notches(&mut self.acc_y, delta_y),
        );
        (dx != 0 || dy != 0).then_some(InputEvent::Wheel { dx, dy })
    }
}

fn take_notches(acc: &mut i32, delta: i32) -> i16 {
    if delta != 0 && (*acc != 0) && (*acc < 0) != (delta < 0) {
        *acc = 0;
    }
    *acc = acc.saturating_add(delta);
    let notches = *acc / WHEEL_DELTA;
    *acc -= notches * WHEEL_DELTA;
    (notches.saturating_mul(WHEEL_DELTA)).clamp(i16::MIN.into(), i16::MAX.into()) as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(mode: ScaleMode) -> ViewTransform {
        ViewTransform {
            mode,
            view_width: 800.0,
            view_height: 600.0,
            dpi_scale: 1.0,
            remote_width: 1920,
            remote_height: 1080,
            pan_x: 0.0,
            pan_y: 0.0,
        }
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    #[test]
    fn fit_letterboxes_top_and_bottom() {
        // scale 800/1920, picture 800x450 centered: bars of 75 px.
        let tr = t(ScaleMode::Fit);
        let m = tr.to_remote(400.0, 300.0).unwrap();
        assert!(m.inside && near(m.x, 960.0) && near(m.y, 540.0));
        let top = tr.to_remote(0.0, 75.0).unwrap();
        assert!(top.inside && near(top.x, 0.0) && near(top.y, 0.0));
        let bar = tr.to_remote(400.0, 10.0).unwrap();
        assert!(!bar.inside && near(bar.y, 0.0), "clamped to the top edge");
        let bottom = tr.to_remote(799.9, 525.0).unwrap();
        assert!(!bottom.inside, "first row past the picture");
        assert!(near(bottom.x, 1919.0) && near(bottom.y, 1079.0));
    }

    #[test]
    fn fit_honors_dpi() {
        let mut tr = t(ScaleMode::Fit);
        tr.dpi_scale = 2.0; // view is 1600x1200 physical
        let m = tr.to_remote(400.0, 300.0).unwrap();
        assert!(near(m.x, 960.0) && near(m.y, 540.0), "{m:?}");
    }

    #[test]
    fn remote_resize_is_one_to_one() {
        let mut tr = t(ScaleMode::RemoteResize);
        tr.dpi_scale = 1.5;
        tr.remote_width = 1200;
        tr.remote_height = 900;
        let m = tr.to_remote(400.0, 300.0).unwrap();
        assert!(m.inside && near(m.x, 600.0) && near(m.y, 450.0));
    }

    #[test]
    fn actual_size_pans_large_and_centers_small() {
        let mut tr = t(ScaleMode::ActualSize);
        tr.pan_x = 100.0;
        tr.pan_y = 5000.0; // clamped to remote - view = 480
        let m = tr.to_remote(10.0, 20.0).unwrap();
        assert!(near(m.x, 110.0) && near(m.y, 500.0), "{m:?}");
        tr.remote_width = 400;
        tr.remote_height = 300;
        let c = tr.to_remote(400.0, 300.0).unwrap();
        assert!(c.inside && near(c.x, 200.0) && near(c.y, 150.0), "{c:?}");
        assert!(!tr.to_remote(10.0, 300.0).unwrap().inside);
    }

    #[test]
    fn degenerate_input_is_rejected() {
        let mut tr = t(ScaleMode::Fit);
        assert!(tr.to_remote(f32::NAN, 0.0).is_none());
        tr.remote_width = 0;
        assert!(tr.to_remote(1.0, 1.0).is_none());
    }

    #[test]
    fn press_in_letterbox_dropped_release_kept() {
        let tr = t(ScaleMode::Fit);
        let mut p = PointerMapper::new();
        assert!(p.pointer(&tr, 400.0, 10.0, buttons::LEFT).is_none());
        assert_eq!(p.held_buttons(), 0);
        // Press inside, drag out of the picture: still forwarded (clamped), release forwarded.
        assert!(p.pointer(&tr, 400.0, 300.0, buttons::LEFT).is_some());
        let drag = p.pointer(&tr, 400.0, 10.0, buttons::LEFT).unwrap();
        assert!(matches!(drag, InputEvent::Pointer { y, .. } if near(y, 0.0)));
        let up = p.pointer(&tr, 400.0, 10.0, 0).unwrap();
        assert!(matches!(up, InputEvent::Pointer { buttons: 0, .. }));
    }

    #[test]
    fn button_mask_mapping() {
        assert_eq!(
            buttons_from_flags(true, false, true, false, true),
            1 | 4 | 16
        );
        assert_eq!(buttons_from_flags(false, true, false, true, false), 2 | 8);
    }

    #[test]
    fn wheel_accumulates_hi_res_and_resets_on_reversal() {
        let mut p = PointerMapper::new();
        assert!(p.wheel(0, 40).is_none());
        assert!(p.wheel(0, 40).is_none());
        assert_eq!(
            p.wheel(0, 45),
            Some(InputEvent::Wheel { dx: 0, dy: 120 }),
            "125 total: one notch, 5 left over"
        );
        assert!(p.wheel(0, -60).is_none(), "reversal drops the remainder");
        assert_eq!(p.wheel(0, -60), Some(InputEvent::Wheel { dx: 0, dy: -120 }));
        assert_eq!(
            p.wheel(-240, 0),
            Some(InputEvent::Wheel { dx: -240, dy: 0 }),
            "horizontal wheel"
        );
    }
}
