//! Software cursor overlay (ADR 0003 cursor decision (b)).
//!
//! The protocol thread stores the pointer shape (BGRA, premultiplied alpha) and the UI/input side
//! stores the pointer position in remote pixels; the render thread draws the shape as an
//! alpha-blended quad after the canvas. `PointerUpdate::Default` draws a built-in arrow.

use std::sync::{Arc, Mutex, MutexGuard};

use redesk_core::session::PointerUpdate;

/// Largest accepted cursor bitmap edge (Windows cursors are at most 256, RDP allows 384).
pub const MAX_CURSOR_DIM: u32 = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CursorMode {
    /// The presenter draws the remote cursor.
    #[default]
    Overlay,
    /// The presenter draws nothing: the UI shows a native cursor (or none).
    Hidden,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorShape {
    pub width: u32,
    pub height: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    /// BGRA8, premultiplied, tight rows.
    pub bgra: Arc<[u8]>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CursorError {
    #[error("invalid cursor bitmap {width}x{height} with {len} bytes")]
    InvalidBitmap { width: u32, height: u32, len: usize },
}

/// Copy of the cursor state for one frame.
#[derive(Debug, Clone)]
pub struct CursorSnapshot {
    pub generation: u64,
    pub visible: bool,
    pub shape: CursorShape,
    /// Remote position of the hotspot; `None` until the first `set_position`.
    pub position: Option<(i32, i32)>,
}

#[derive(Debug)]
struct Inner {
    generation: u64,
    visible: bool,
    custom: Option<CursorShape>,
    position: Option<(i32, i32)>,
}

#[derive(Debug)]
pub struct CursorState {
    inner: Mutex<Inner>,
    arrow: CursorShape,
}

impl Default for CursorState {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner {
                generation: 1,
                visible: true,
                custom: None,
                position: None,
            }),
            arrow: default_arrow(),
        }
    }
}

impl CursorState {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Applies a protocol pointer update. Returns whether anything visible changed.
    pub fn apply(&self, update: PointerUpdate) -> Result<bool, CursorError> {
        let mut i = self.lock();
        match update {
            PointerUpdate::Default => {
                i.custom = None;
                i.visible = true;
            }
            PointerUpdate::Hidden => i.visible = false,
            PointerUpdate::Bitmap {
                width,
                height,
                hot_x,
                hot_y,
                bgra,
            } => {
                let ok_dim = |d: u32| (1..=MAX_CURSOR_DIM).contains(&d);
                if !ok_dim(width)
                    || !ok_dim(height)
                    || bgra.len() as u64 != u64::from(width) * u64::from(height) * 4
                {
                    return Err(CursorError::InvalidBitmap {
                        width,
                        height,
                        len: bgra.len(),
                    });
                }
                i.custom = Some(CursorShape {
                    width,
                    height,
                    hot_x: hot_x.min(width - 1),
                    hot_y: hot_y.min(height - 1),
                    bgra,
                });
                i.visible = true;
            }
            _ => return Ok(false), // future variants: keep the current cursor
        }
        i.generation += 1;
        Ok(true)
    }

    pub fn set_position(&self, x: i32, y: i32) {
        let mut i = self.lock();
        if i.position != Some((x, y)) {
            i.position = Some((x, y));
            i.generation += 1;
        }
    }

    pub fn snapshot(&self) -> CursorSnapshot {
        let i = self.lock();
        CursorSnapshot {
            generation: i.generation,
            visible: i.visible,
            shape: i.custom.clone().unwrap_or_else(|| self.arrow.clone()),
            position: i.position,
        }
    }
}

/// 12x19 classic arrow (black outline, white fill), premultiplied BGRA, hotspot at the tip.
pub fn default_arrow() -> CursorShape {
    const W: u32 = 12;
    const H: u32 = 19;
    let mut bgra = vec![0u8; (W * H * 4) as usize];
    // Row y spans x in 0..=edge(y): a triangle for the head, a narrow stem for the tail.
    let edge = |y: u32| if y < 14 { (y * 11 / 13).min(11) } else { 3 };
    for y in 0..H {
        for x in 0..=edge(y) {
            let outline = x == 0 || x == edge(y) || y == 0 || y == H - 1 || (y == 13 && x > 3);
            let v = if outline { 0x00 } else { 0xFF };
            let o = ((y * W + x) * 4) as usize;
            bgra[o..o + 4].copy_from_slice(&[v, v, v, 0xFF]);
        }
    }
    CursorShape {
        width: W,
        height: H,
        hot_x: 0,
        hot_y: 0,
        bgra: bgra.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bitmap(w: u32, h: u32, len: usize) -> PointerUpdate {
        PointerUpdate::Bitmap {
            width: w,
            height: h,
            hot_x: 99,
            hot_y: 99,
            bgra: vec![0u8; len].into(),
        }
    }

    #[test]
    fn validates_bitmaps_and_clamps_hotspot() {
        let c = CursorState::default();
        assert!(c.apply(bitmap(0, 4, 0)).is_err());
        assert!(c.apply(bitmap(4, 4, 63)).is_err());
        assert!(
            c.apply(bitmap(
                MAX_CURSOR_DIM + 1,
                1,
                4 * (MAX_CURSOR_DIM as usize + 1)
            ))
            .is_err()
        );
        assert!(c.apply(bitmap(4, 2, 32)).unwrap());
        let s = c.snapshot();
        assert_eq!((s.shape.hot_x, s.shape.hot_y), (3, 1));
        assert!(c.apply(PointerUpdate::Hidden).unwrap());
        assert!(!c.snapshot().visible);
        assert!(c.apply(PointerUpdate::Default).unwrap());
        assert_eq!(c.snapshot().shape.width, 12);
    }

    #[test]
    fn position_changes_bump_generation_only_when_different() {
        let c = CursorState::default();
        let g0 = c.snapshot().generation;
        c.set_position(5, 6);
        let g1 = c.snapshot().generation;
        assert!(g1 > g0);
        c.set_position(5, 6);
        assert_eq!(c.snapshot().generation, g1);
    }

    #[test]
    fn default_arrow_has_opaque_tip_and_transparent_corner() {
        let a = default_arrow();
        assert_eq!(&a.bgra[0..4], &[0, 0, 0, 0xFF]);
        let last_col_top = (11 * 4) as usize;
        assert_eq!(a.bgra[last_col_top + 3], 0);
    }
}
