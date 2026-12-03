//! CPU-side remote desktop canvas: BGRX, 4 bytes per pixel, rows `stride` bytes apart. The X byte
//! is always written as 0xFF so the presenter can treat it as opaque BGRA.
//!
//! OWNER: decoders work package. The public signatures below are the contract the session code
//! is written against; do not change them without updating both sides.
//!
//! Drawing helpers validate the rectangle once (cheap, per call) and then work on whole row
//! slices, so there are no per-pixel bounds checks and no panics on hostile geometry.
#![deny(clippy::unwrap_used, clippy::indexing_slicing)]

use redesk_core::session::Rect;

use crate::error::{Result, VncError};
use crate::limits::Limits;

#[derive(Debug)]
pub struct Framebuffer {
    width: u32,
    height: u32,
    data: Vec<u8>,
    dirty: Vec<Rect>,
}

fn checked_len(width: u32, height: u32, limits: &Limits) -> Result<usize> {
    if width == 0 || height == 0 {
        return Err(VncError::limit(format!(
            "framebuffer {width}x{height} has a zero side"
        )));
    }
    if width > limits.max_fb_width || height > limits.max_fb_height {
        return Err(VncError::limit(format!(
            "framebuffer {width}x{height} above cap {}x{}",
            limits.max_fb_width, limits.max_fb_height
        )));
    }
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| VncError::limit("framebuffer byte size overflows usize"))
}

/// Black opaque canvas bytes.
fn black(len: usize) -> Vec<u8> {
    let mut data = vec![0u8; len];
    for px in data.as_chunks_mut::<4>().0 {
        px[3] = 0xFF;
    }
    data
}

impl Framebuffer {
    /// Black canvas. `Limit` when a side is 0 or above the caps.
    pub fn new(width: u32, height: u32, limits: &Limits) -> Result<Self> {
        let len = checked_len(width, height, limits)?;
        Ok(Self {
            width,
            height,
            data: black(len),
            dirty: Vec::new(),
        })
    }

    /// Reallocates for a new desktop size (content cleared, whole area marked dirty).
    pub fn resize(&mut self, width: u32, height: u32, limits: &Limits) -> Result<()> {
        let len = checked_len(width, height, limits)?;
        self.data = black(len);
        self.width = width;
        self.height = height;
        self.dirty.clear();
        self.dirty.push(Rect {
            x: 0,
            y: 0,
            width,
            height,
        });
        Ok(())
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn stride(&self) -> usize {
        self.width as usize * 4
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Fails with `Protocol` unless the rectangle lies fully inside the canvas. Zero-area
    /// rectangles inside the canvas are accepted (some servers send them) and draw nothing.
    pub fn check_rect(&self, x: u32, y: u32, width: u32, height: u32) -> Result<Rect> {
        let inside = x.checked_add(width).is_some_and(|r| r <= self.width)
            && y.checked_add(height).is_some_and(|b| b <= self.height);
        if !inside {
            return Err(VncError::protocol(format!(
                "rect {x},{y} {width}x{height} outside framebuffer {}x{}",
                self.width, self.height
            )));
        }
        Ok(Rect {
            x,
            y,
            width,
            height,
        })
    }

    /// Records a changed area (already validated).
    pub fn mark_dirty(&mut self, rect: Rect) {
        self.dirty.push(rect);
    }

    /// Changed areas since the last call, in the order they were written.
    pub fn take_dirty(&mut self) -> Vec<Rect> {
        std::mem::take(&mut self.dirty)
    }

    /// The BGRX pixel at (x, y), `None` outside the canvas. Mostly for tests.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        let start = (y as usize)
            .checked_mul(self.stride())?
            .checked_add(x as usize * 4)?;
        let px = self.data.get(start..start.checked_add(4)?)?;
        px.try_into().ok()
    }

    /// Mutable bytes of row `y` from column `x` for `width` pixels. `None` if outside.
    fn row_span(&mut self, x: u32, y: u32, width: u32) -> Option<&mut [u8]> {
        let stride = self.width as usize * 4;
        let start = (y as usize)
            .checked_mul(stride)?
            .checked_add(x as usize * 4)?;
        let end = start.checked_add(width as usize * 4)?;
        self.data.get_mut(start..end)
    }

    fn ensure_inside(&self, r: Rect) -> Result<()> {
        self.check_rect(r.x, r.y, r.width, r.height).map(|_| ())
    }

    fn rows(r: Rect) -> impl Iterator<Item = u32> {
        r.y..r.y + r.height
    }

    /// Fills `r` with one opaque colour given as `[b, g, r]`.
    pub fn fill_rect(&mut self, r: Rect, bgr: [u8; 3]) -> Result<()> {
        self.ensure_inside(r)?;
        let px = [bgr[0], bgr[1], bgr[2], 0xFF];
        for y in Self::rows(r) {
            let row = self.row_span(r.x, y, r.width).ok_or_else(row_error)?;
            for dst in row.as_chunks_mut::<4>().0 {
                *dst = px;
            }
        }
        Ok(())
    }

    /// Copies a `width x height` block of server pixels (BGRX, 4 bytes, X ignored) into `r`.
    /// `src` must hold exactly `r.width * r.height * 4` bytes.
    pub fn put_pixels_bgrx(&mut self, r: Rect, src: &[u8]) -> Result<()> {
        self.put_rows(r, src, 4, |dst, s| {
            for (d, p) in dst
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(s.as_chunks::<4>().0)
            {
                *d = [p[0], p[1], p[2], 0xFF];
            }
        })
    }

    /// Like [`Self::put_pixels_bgrx`] for 3-byte `[b, g, r]` pixels (ZRLE CPIXEL).
    pub fn put_pixels_bgr3(&mut self, r: Rect, src: &[u8]) -> Result<()> {
        self.put_rows(r, src, 3, |dst, s| {
            for (d, p) in dst
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(s.as_chunks::<3>().0)
            {
                *d = [p[0], p[1], p[2], 0xFF];
            }
        })
    }

    /// Like [`Self::put_pixels_bgrx`] for 3-byte `[r, g, b]` pixels (Tight TPIXEL, JPEG).
    pub fn put_pixels_rgb3(&mut self, r: Rect, src: &[u8]) -> Result<()> {
        self.put_rows(r, src, 3, |dst, s| {
            for (d, p) in dst
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(s.as_chunks::<3>().0)
            {
                *d = [p[2], p[1], p[0], 0xFF];
            }
        })
    }

    fn put_rows(
        &mut self,
        r: Rect,
        src: &[u8],
        src_bpp: usize,
        convert: impl Fn(&mut [u8], &[u8]),
    ) -> Result<()> {
        self.ensure_inside(r)?;
        let src_row = r.width as usize * src_bpp;
        let expected = src_row.checked_mul(r.height as usize);
        if expected != Some(src.len()) {
            return Err(VncError::protocol(format!(
                "pixel block of {} bytes for rect {}x{} ({src_bpp} bytes/px)",
                src.len(),
                r.width,
                r.height
            )));
        }
        if src_row == 0 {
            return Ok(());
        }
        for (y, s) in Self::rows(r).zip(src.chunks_exact(src_row)) {
            let dst = self.row_span(r.x, y, r.width).ok_or_else(row_error)?;
            convert(dst, s);
        }
        Ok(())
    }

    /// Copies the `r.width x r.height` block at (`src_x`, `src_y`) to `r`. Overlap-safe: rows are
    /// visited in the direction that never reads an already overwritten row, and each row uses
    /// `copy_within` (memmove).
    pub fn copy_rect(&mut self, src_x: u32, src_y: u32, r: Rect) -> Result<()> {
        self.ensure_inside(r)?;
        self.check_rect(src_x, src_y, r.width, r.height)?;
        if r.width == 0 || r.height == 0 || (src_x == r.x && src_y == r.y) {
            return Ok(());
        }
        let stride = self.stride();
        let row_bytes = r.width as usize * 4;
        let offset = |x: u32, y: u32| y as usize * stride + x as usize * 4;
        let mut copy_row = |i: u32| -> Result<()> {
            let from = offset(src_x, src_y + i);
            let to = offset(r.x, r.y + i);
            let end = from + row_bytes;
            if end > self.data.len() || to + row_bytes > self.data.len() {
                return Err(row_error());
            }
            self.data.copy_within(from..end, to);
            Ok(())
        };
        if src_y < r.y {
            for i in (0..r.height).rev() {
                copy_row(i)?;
            }
        } else {
            for i in 0..r.height {
                copy_row(i)?;
            }
        }
        Ok(())
    }
}

fn row_error() -> VncError {
    VncError::protocol("row span outside framebuffer")
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn fb(w: u32, h: u32) -> Framebuffer {
        Framebuffer::new(w, h, &Limits::default()).unwrap()
    }

    fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn new_is_black_opaque_and_checks_caps() {
        let f = fb(3, 2);
        assert_eq!(f.data().len(), 24);
        assert_eq!(f.pixel(2, 1), Some([0, 0, 0, 0xFF]));
        assert!(Framebuffer::new(0, 5, &Limits::default()).is_err());
        assert!(Framebuffer::new(5, 0, &Limits::default()).is_err());
        assert!(matches!(
            Framebuffer::new(8193, 1, &Limits::default()),
            Err(VncError::Limit(_))
        ));
        assert!(Framebuffer::new(8192, 8192, &Limits::default()).is_ok());
    }

    #[test]
    fn resize_clears_and_marks_all_dirty() {
        let mut f = fb(2, 2);
        f.fill_rect(rect(0, 0, 2, 2), [1, 2, 3]).unwrap();
        f.mark_dirty(rect(0, 0, 1, 1));
        f.resize(4, 1, &Limits::default()).unwrap();
        assert_eq!((f.width(), f.height(), f.stride()), (4, 1, 16));
        assert_eq!(f.pixel(0, 0), Some([0, 0, 0, 0xFF]));
        assert_eq!(f.take_dirty(), vec![rect(0, 0, 4, 1)]);
        assert!(f.resize(0, 1, &Limits::default()).is_err());
        assert_eq!(f.width(), 4, "failed resize keeps the old canvas");
    }

    #[test]
    fn check_rect_bounds() {
        let f = fb(10, 10);
        assert!(f.check_rect(0, 0, 10, 10).is_ok());
        assert!(f.check_rect(9, 9, 1, 1).is_ok());
        assert!(f.check_rect(10, 10, 0, 0).is_ok());
        assert!(f.check_rect(9, 9, 2, 1).is_err());
        assert!(f.check_rect(0, 0, 10, 11).is_err());
        assert!(f.check_rect(u32::MAX, 0, 2, 1).is_err());
        assert!(f.check_rect(0, u32::MAX, 1, 2).is_err());
    }

    #[test]
    fn fill_and_put_variants_write_bgrx() {
        let mut f = fb(4, 3);
        f.fill_rect(rect(1, 1, 2, 2), [10, 20, 30]).unwrap();
        assert_eq!(f.pixel(1, 1), Some([10, 20, 30, 0xFF]));
        assert_eq!(f.pixel(2, 2), Some([10, 20, 30, 0xFF]));
        assert_eq!(f.pixel(0, 0), Some([0, 0, 0, 0xFF]));
        assert_eq!(f.pixel(3, 2), Some([0, 0, 0, 0xFF]));

        f.put_pixels_bgrx(rect(0, 0, 2, 1), &[1, 2, 3, 0, 4, 5, 6, 0])
            .unwrap();
        assert_eq!(f.pixel(0, 0), Some([1, 2, 3, 0xFF]));
        assert_eq!(f.pixel(1, 0), Some([4, 5, 6, 0xFF]));

        f.put_pixels_bgr3(rect(0, 2, 2, 1), &[7, 8, 9, 10, 11, 12])
            .unwrap();
        assert_eq!(f.pixel(1, 2), Some([10, 11, 12, 0xFF]));

        f.put_pixels_rgb3(rect(2, 0, 1, 2), &[1, 2, 3, 4, 5, 6])
            .unwrap();
        assert_eq!(f.pixel(2, 0), Some([3, 2, 1, 0xFF]));
        assert_eq!(f.pixel(2, 1), Some([6, 5, 4, 0xFF]));
    }

    #[test]
    fn put_rejects_wrong_length_and_outside() {
        let mut f = fb(2, 2);
        assert!(f.put_pixels_bgrx(rect(0, 0, 2, 2), &[0; 15]).is_err());
        assert!(f.put_pixels_bgrx(rect(0, 0, 2, 2), &[0; 17]).is_err());
        assert!(f.put_pixels_bgr3(rect(1, 1, 2, 1), &[0; 6]).is_err());
        assert!(f.fill_rect(rect(2, 0, 1, 1), [0; 3]).is_err());
        assert!(f.put_pixels_rgb3(rect(0, 0, 0, 0), &[]).is_ok());
    }

    fn numbered(w: u32, h: u32) -> Framebuffer {
        let mut f = fb(w, h);
        let mut px = Vec::new();
        for i in 0..w * h {
            px.extend_from_slice(&[(i % 251) as u8, (i / 251) as u8, 7, 0]);
        }
        f.put_pixels_bgrx(rect(0, 0, w, h), &px).unwrap();
        f
    }

    /// Reference copy through a temporary, to compare with the in-place version.
    fn reference_copy(f: &Framebuffer, sx: u32, sy: u32, r: Rect) -> Vec<u8> {
        let mut out = f.data().to_vec();
        let stride = f.stride();
        for j in 0..r.height as usize {
            for i in 0..r.width as usize * 4 {
                out[(r.y as usize + j) * stride + r.x as usize * 4 + i] =
                    f.data()[(sy as usize + j) * stride + sx as usize * 4 + i];
            }
        }
        out
    }

    #[test]
    fn copy_rect_matches_reference_for_all_overlap_directions() {
        for (sx, sy, dx, dy) in [
            (0, 0, 2, 1),
            (2, 1, 0, 0),
            (0, 2, 1, 0),
            (1, 0, 0, 2),
            (1, 1, 1, 2),
            (1, 2, 1, 1),
            (0, 1, 2, 1),
            (2, 1, 0, 1),
        ] {
            let mut f = numbered(8, 8);
            let r = rect(dx, dy, 5, 5);
            let expected = reference_copy(&f, sx, sy, r);
            f.copy_rect(sx, sy, r).unwrap();
            assert_eq!(f.data(), &expected[..], "src {sx},{sy} dst {dx},{dy}");
        }
    }

    #[test]
    fn copy_rect_rejects_outside_and_allows_noop() {
        let mut f = numbered(4, 4);
        assert!(f.copy_rect(3, 0, rect(0, 0, 2, 1)).is_err());
        assert!(f.copy_rect(0, 0, rect(3, 3, 2, 2)).is_err());
        let before = f.data().to_vec();
        f.copy_rect(1, 1, rect(1, 1, 2, 2)).unwrap();
        f.copy_rect(0, 0, rect(1, 1, 0, 0)).unwrap();
        assert_eq!(f.data(), &before[..]);
    }

    #[test]
    fn dirty_rects_keep_order() {
        let mut f = fb(4, 4);
        f.mark_dirty(rect(0, 0, 1, 1));
        f.mark_dirty(rect(1, 1, 1, 1));
        assert_eq!(f.take_dirty(), vec![rect(0, 0, 1, 1), rect(1, 1, 1, 1)]);
        assert!(f.take_dirty().is_empty());
    }
}
