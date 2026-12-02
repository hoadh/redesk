//! Remote-canvas to view layout. Pure math (no GPU), so it is unit-tested exhaustively.
//!
//! Coordinates: view pixels = swapchain pixels (the inverse-DPI transform makes one buffer pixel
//! one physical pixel). `dest` is where the canvas quad lands; `uv` is the visible canvas window.
//!
//! Sampling choice: **point** whenever the scale is exactly 1:1 or an integer upscale (pixel
//! exact, no blur on text), **linear** for fractional scales and every downscale (bilinear
//! without mips: slightly aliased on big reductions, but cheap and stable; mips are not worth a
//! per-frame `GenerateMips` for a remote desktop).

/// How the remote desktop is mapped onto the view.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum ScaleMode {
    /// Whole desktop visible, aspect preserved, letterboxed with the theme color.
    #[default]
    Fit,
    /// 1:1. When the desktop is larger than the view, `pan_*` is the remote pixel shown at the
    /// view's top-left corner (clamped); when smaller it is centered.
    ActualSize { pan_x: i32, pan_y: i32 },
    /// The remote desktop is resized to the view, so it is drawn 1:1 from the top-left corner.
    RemoteResize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sampling {
    Point,
    Linear,
}

/// Result of [`compute_layout`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    /// Canvas quad in view pixels: left, top, right, bottom.
    pub dest: [f32; 4],
    /// Visible canvas window in 0..1 texture space: u0, v0, u1, v1.
    pub uv: [f32; 4],
    pub sampling: Sampling,
    /// Canvas size the layout was computed for.
    pub remote: (u32, u32),
}

/// Layout for `remote` (canvas) shown in `view`; `None` while either side has no size.
pub fn compute_layout(mode: ScaleMode, remote: (u32, u32), view: (u32, u32)) -> Option<Layout> {
    let ((rw, rh), (vw, vh)) = (remote, view);
    if rw == 0 || rh == 0 || vw == 0 || vh == 0 {
        return None;
    }
    let layout = match mode {
        ScaleMode::Fit => {
            let s = (f64::from(vw) / f64::from(rw)).min(f64::from(vh) / f64::from(rh));
            let dw = ((f64::from(rw) * s).round() as u32).clamp(1, vw);
            let dh = ((f64::from(rh) * s).round() as u32).clamp(1, vh);
            let (l, t) = ((vw - dw) / 2, (vh - dh) / 2);
            let exact = (s - s.round()).abs() < 1e-9 && s >= 1.0;
            Layout {
                dest: [l as f32, t as f32, (l + dw) as f32, (t + dh) as f32],
                uv: [0.0, 0.0, 1.0, 1.0],
                sampling: if exact {
                    Sampling::Point
                } else {
                    Sampling::Linear
                },
                remote,
            }
        }
        ScaleMode::ActualSize { pan_x, pan_y } => {
            let (dx0, dx1, u0, u1) = actual_axis(rw, vw, pan_x);
            let (dy0, dy1, v0, v1) = actual_axis(rh, vh, pan_y);
            Layout {
                dest: [dx0, dy0, dx1, dy1],
                uv: [u0, v0, u1, v1],
                sampling: Sampling::Point,
                remote,
            }
        }
        ScaleMode::RemoteResize => {
            let (w, h) = (rw.min(vw), rh.min(vh));
            Layout {
                dest: [0.0, 0.0, w as f32, h as f32],
                uv: [0.0, 0.0, w as f32 / rw as f32, h as f32 / rh as f32],
                sampling: Sampling::Point,
                remote,
            }
        }
    };
    Some(layout)
}

/// One axis of ActualSize: (dest0, dest1, uv0, uv1).
fn actual_axis(remote: u32, view: u32, pan: i32) -> (f32, f32, f32, f32) {
    if remote <= view {
        let off = (view - remote) / 2;
        (off as f32, (off + remote) as f32, 0.0, 1.0)
    } else {
        let origin = i64::from(pan).clamp(0, i64::from(remote - view)) as f32;
        (
            0.0,
            view as f32,
            origin / remote as f32,
            (origin + view as f32) / remote as f32,
        )
    }
}

/// Largest valid pan per axis (0 when the desktop fits the view).
pub fn pan_limits(remote: (u32, u32), view: (u32, u32)) -> (u32, u32) {
    (
        remote.0.saturating_sub(view.0),
        remote.1.saturating_sub(view.1),
    )
}

impl Layout {
    fn scale(&self) -> (f32, f32) {
        let sx = (self.dest[2] - self.dest[0]) / ((self.uv[2] - self.uv[0]) * self.remote.0 as f32);
        let sy = (self.dest[3] - self.dest[1]) / ((self.uv[3] - self.uv[1]) * self.remote.1 as f32);
        (sx, sy)
    }

    /// Maps a rectangle in remote pixels (x, y, w, h) to view pixels (l, t, r, b).
    pub fn remote_rect_to_view(&self, x: f32, y: f32, w: f32, h: f32) -> [f32; 4] {
        let (sx, sy) = self.scale();
        let ox = self.uv[0] * self.remote.0 as f32;
        let oy = self.uv[1] * self.remote.1 as f32;
        let l = self.dest[0] + (x - ox) * sx;
        let t = self.dest[1] + (y - oy) * sy;
        [l, t, l + w * sx, t + h * sy]
    }

    /// Maps a view pixel to the remote pixel under it; `None` in the letterbox area.
    pub fn view_to_remote(&self, vx: f32, vy: f32) -> Option<(i32, i32)> {
        let [l, t, r, b] = self.dest;
        if !(vx >= l && vx < r && vy >= t && vy < b) {
            return None;
        }
        let (sx, sy) = self.scale();
        let x = self.uv[0] * self.remote.0 as f32 + (vx - l) / sx;
        let y = self.uv[1] * self.remote.1 as f32 + (vy - t) / sy;
        Some((x.floor() as i32, y.floor() as i32))
    }

    /// Like [`Self::view_to_remote`] but keeps tracking outside the picture: the position is
    /// clamped to the canvas (`0..=size-1`, fractional) and `inside` says whether the view pixel
    /// was over the picture (`false` in the letterbox).
    pub fn view_to_remote_clamped(&self, vx: f32, vy: f32) -> (f32, f32, bool) {
        let [l, t, r, b] = self.dest;
        let inside = vx >= l && vx < r && vy >= t && vy < b;
        let (sx, sy) = self.scale();
        let x = self.uv[0] * self.remote.0 as f32 + (vx - l) / sx;
        let y = self.uv[1] * self.remote.1 as f32 + (vy - t) / sy;
        (
            x.clamp(0.0, (self.remote.0 - 1) as f32),
            y.clamp(0.0, (self.remote.1 - 1) as f32),
            inside,
        )
    }

    /// Quad corners in NDC for a view of `view` pixels: left, top, right, bottom.
    pub fn dest_ndc(&self, view: (u32, u32)) -> [f32; 4] {
        rect_to_ndc(self.dest, view)
    }
}

pub(crate) fn rect_to_ndc(r: [f32; 4], view: (u32, u32)) -> [f32; 4] {
    let (vw, vh) = (view.0 as f32, view.1 as f32);
    [
        r[0] / vw * 2.0 - 1.0,
        1.0 - r[1] / vh * 2.0,
        r[2] / vw * 2.0 - 1.0,
        1.0 - r[3] / vh * 2.0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamped_mapping_tracks_outside_the_picture_and_reports_the_letterbox() {
        let l = compute_layout(ScaleMode::Fit, (1600, 900), (800, 800)).unwrap();
        assert_eq!(l.view_to_remote_clamped(400.0, 400.0), (800.0, 450.0, true));
        let (x, y, inside) = l.view_to_remote_clamped(-50.0, 10.0);
        assert_eq!((x, y, inside), (0.0, 0.0, false));
        let (x, y, inside) = l.view_to_remote_clamped(5000.0, 5000.0);
        assert_eq!((x, y, inside), (1599.0, 899.0, false));
    }

    #[test]
    fn fit_letterboxes_and_centers() {
        // 16:9 into a square: full width, bars top and bottom.
        let l = compute_layout(ScaleMode::Fit, (1600, 900), (800, 800)).unwrap();
        assert_eq!(l.dest, [0.0, 175.0, 800.0, 625.0]);
        assert_eq!(l.sampling, Sampling::Linear);
        // Integer upscale is point sampled and centered.
        let l = compute_layout(ScaleMode::Fit, (4, 3), (10, 10)).unwrap();
        assert_eq!(l.dest, [0.0, 1.0, 10.0, 9.0]); // 7.5 rows round up
        assert_eq!(l.sampling, Sampling::Linear); // 2.5x is not an integer
        let l = compute_layout(ScaleMode::Fit, (4, 3), (8, 8)).unwrap();
        assert_eq!(l.dest, [0.0, 1.0, 8.0, 7.0]);
        assert_eq!(l.sampling, Sampling::Point);
    }

    #[test]
    fn actual_size_pans_and_clamps() {
        let m = |px, py| ScaleMode::ActualSize {
            pan_x: px,
            pan_y: py,
        };
        let l = compute_layout(m(100, 0), (1000, 500), (400, 600)).unwrap();
        assert_eq!(l.dest, [0.0, 50.0, 400.0, 550.0]); // height fits: centered
        assert_eq!(l.uv[0], 0.1);
        assert_eq!(l.uv[2], 0.5);
        let l = compute_layout(m(99_999, -5), (1000, 1000), (400, 300)).unwrap();
        assert_eq!((l.uv[0], l.uv[1]), (0.6, 0.0)); // clamped to max / min
        assert_eq!(pan_limits((1000, 1000), (400, 300)), (600, 700));
        assert_eq!(pan_limits((10, 10), (400, 300)), (0, 0));
    }

    #[test]
    fn remote_resize_is_top_left_1_to_1() {
        let l = compute_layout(ScaleMode::RemoteResize, (800, 600), (800, 600)).unwrap();
        assert_eq!(l.dest, [0.0, 0.0, 800.0, 600.0]);
        assert_eq!(l.uv, [0.0, 0.0, 1.0, 1.0]);
        let l = compute_layout(ScaleMode::RemoteResize, (800, 600), (400, 600)).unwrap();
        assert_eq!(l.dest, [0.0, 0.0, 400.0, 600.0]);
        assert_eq!(l.uv, [0.0, 0.0, 0.5, 1.0]);
    }

    #[test]
    fn zero_sizes_have_no_layout() {
        assert!(compute_layout(ScaleMode::Fit, (0, 10), (10, 10)).is_none());
        assert!(compute_layout(ScaleMode::Fit, (10, 10), (10, 0)).is_none());
    }

    #[test]
    fn view_remote_mapping_round_trips() {
        let l = compute_layout(ScaleMode::Fit, (1600, 900), (800, 800)).unwrap();
        assert_eq!(l.view_to_remote(10.0, 10.0), None); // letterbox
        assert_eq!(l.view_to_remote(400.0, 400.0), Some((800, 450)));
        let r = l.remote_rect_to_view(800.0, 450.0, 16.0, 16.0);
        assert_eq!(r, [400.0, 400.0, 408.0, 408.0]);
    }

    #[test]
    fn ndc_maps_corners() {
        assert_eq!(
            rect_to_ndc([0.0, 0.0, 10.0, 10.0], (10, 10)),
            [-1.0, 1.0, 1.0, -1.0]
        );
    }
}
