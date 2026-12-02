//! CPU side of the remote canvas: the buffer protocol threads write into.
//!
//! Protocol threads call [`FrameBuffer::update`] (a bounds-checked memcpy of the dirty rects under
//! a short lock) and never touch the GPU. The render thread calls [`FrameBuffer::take_changes`]
//! once per vsync: it copies the accumulated dirty rects into its own scratch buffer under the
//! same lock (memcpy only) and uploads from the scratch after releasing it. Any number of
//! updates between two presents therefore coalesce into one upload and one present.
//!
//! Worst case the lock is held for one full-frame memcpy (4K: ~33 MB, a few ms).

use std::sync::{Mutex, MutexGuard};

use redesk_core::session::{FrameSource, Rect};

use super::MAX_DIMENSION;

/// More dirty rects than this collapse into their bounding box.
pub const MAX_DIRTY_RECTS: usize = 16;
/// A dirty region covering at least this share (percent) of the canvas becomes a full upload.
const FULL_UPLOAD_PERCENT: u64 = 60;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CanvasError {
    #[error("invalid remote size {0}x{1}")]
    InvalidSize(u32, u32),
}

/// What happened to the rects of one `update` call.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct UpdateOutcome {
    pub accepted: u32,
    /// Accepted after being cut down to the canvas.
    pub clamped: u32,
    /// Empty, fully outside the canvas, or the whole source was malformed / the wrong size.
    pub rejected: u32,
}

/// Pending upload: `rect` of the canvas, `offset` into the scratch buffer (tight rows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Upload {
    pub rect: Rect,
    pub offset: usize,
}

/// Everything the render thread needs to bring the GPU canvas up to date.
#[derive(Debug, Default)]
pub struct Changes {
    pub width: u32,
    pub height: u32,
    /// Changes whenever the canvas size changes: the GPU texture must be recreated.
    pub size_gen: u64,
    pub uploads: Vec<Upload>,
}

#[derive(Debug, Default)]
struct Dirty {
    full: bool,
    rects: Vec<Rect>,
}

#[derive(Debug, Default)]
struct Inner {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    dirty: Dirty,
    size_gen: u64,
}

#[derive(Debug, Default)]
pub struct FrameBuffer {
    inner: Mutex<Inner>,
}

fn area(r: &Rect) -> u64 {
    u64::from(r.width) * u64::from(r.height)
}

fn bounding(a: &Rect, b: &Rect) -> Rect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (u64::from(a.x) + u64::from(a.width)).max(u64::from(b.x) + u64::from(b.width));
    let y1 = (u64::from(a.y) + u64::from(a.height)).max(u64::from(b.y) + u64::from(b.height));
    Rect {
        x: x0,
        y: y0,
        width: (x1 - u64::from(x0)) as u32,
        height: (y1 - u64::from(y0)) as u32,
    }
}

impl Dirty {
    fn add(&mut self, r: Rect, canvas_area: u64) {
        if self.full {
            return;
        }
        if area(&r) * 100 >= canvas_area * FULL_UPLOAD_PERCENT {
            self.full = true;
            self.rects.clear();
        } else if self.rects.len() >= MAX_DIRTY_RECTS {
            let merged = self.rects.iter().fold(r, |acc, x| bounding(&acc, x));
            self.rects.clear();
            if area(&merged) * 100 >= canvas_area * FULL_UPLOAD_PERCENT {
                self.full = true;
            } else {
                self.rects.push(merged);
            }
        } else {
            self.rects.push(r);
        }
    }
}

/// Cuts `r` down to a `w` x `h` canvas. `None` = empty or entirely outside.
pub fn clamp_rect(r: &Rect, w: u32, h: u32) -> Option<(Rect, bool)> {
    if r.width == 0 || r.height == 0 || r.x >= w || r.y >= h {
        return None;
    }
    let x1 = (u64::from(r.x) + u64::from(r.width)).min(u64::from(w)) as u32;
    let y1 = (u64::from(r.y) + u64::from(r.height)).min(u64::from(h)) as u32;
    let out = Rect {
        x: r.x,
        y: r.y,
        width: x1 - r.x,
        height: y1 - r.y,
    };
    Some((out, out != *r))
}

pub fn validate_size(width: u32, height: u32) -> Result<(), CanvasError> {
    if (1..=MAX_DIMENSION).contains(&width) && (1..=MAX_DIMENSION).contains(&height) {
        Ok(())
    } else {
        Err(CanvasError::InvalidSize(width, height))
    }
}

impl Inner {
    fn resize(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
        self.pixels.clear();
        self.pixels.resize(width as usize * height as usize * 4, 0);
        self.dirty = Dirty {
            full: true,
            rects: Vec::new(),
        };
        self.size_gen += 1;
    }
}

impl FrameBuffer {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn size(&self) -> (u32, u32) {
        let i = self.lock();
        (i.width, i.height)
    }

    /// Sets the remote size (black canvas, full upload pending). No-op when unchanged.
    pub fn set_size(&self, width: u32, height: u32) -> Result<bool, CanvasError> {
        validate_size(width, height)?;
        let mut i = self.lock();
        if (i.width, i.height) == (width, height) {
            return Ok(false);
        }
        i.resize(width, height);
        Ok(true)
    }

    /// Forces a full re-upload (after the GPU side was rebuilt).
    pub fn mark_all_dirty(&self) {
        let mut i = self.lock();
        i.dirty.full = i.width > 0;
        i.dirty.rects.clear();
    }

    /// Copies `rects` out of `source` into the canvas. Never panics on malformed input:
    /// rects are clamped or rejected, and a source that does not match the canvas is dropped.
    pub fn update(&self, rects: &[Rect], source: FrameSource<'_>) -> UpdateOutcome {
        let all_rejected = UpdateOutcome {
            rejected: rects.len().min(u32::MAX as usize) as u32,
            ..UpdateOutcome::default()
        };
        let FrameSource::Bgra {
            width,
            height,
            stride,
            data,
        } = source
        else {
            return all_rejected;
        };
        if validate_size(width, height).is_err() {
            return all_rejected;
        }
        let row_bytes = width as usize * 4;
        let needed = stride
            .checked_mul(height as usize - 1)
            .and_then(|n| n.checked_add(row_bytes));
        if stride < row_bytes || needed.is_none_or(|n| n > data.len()) {
            return all_rejected;
        }
        let mut i = self.lock();
        if i.width == 0 {
            i.resize(width, height); // update before set_size: adopt the source size
        }
        if (i.width, i.height) != (width, height) {
            return all_rejected;
        }
        let canvas_area = u64::from(width) * u64::from(height);
        let mut out = UpdateOutcome::default();
        for r in rects {
            let Some((r, clamped)) = clamp_rect(r, width, height) else {
                out.rejected += 1;
                continue;
            };
            let n = r.width as usize * 4;
            for row in r.y as usize..(r.y + r.height) as usize {
                let src = row * stride + r.x as usize * 4;
                let dst = (row * width as usize + r.x as usize) * 4;
                i.pixels[dst..dst + n].copy_from_slice(&data[src..src + n]);
            }
            i.dirty.add(r, canvas_area);
            out.accepted += 1;
            out.clamped += u32::from(clamped);
        }
        out
    }

    /// Moves the pending dirty rects into `scratch` (tight rows, appended in `uploads` order).
    pub fn take_changes(&self, scratch: &mut Vec<u8>) -> Changes {
        scratch.clear();
        let mut i = self.lock();
        let mut changes = Changes {
            width: i.width,
            height: i.height,
            size_gen: i.size_gen,
            uploads: Vec::new(),
        };
        let dirty = std::mem::take(&mut i.dirty);
        if i.width == 0 {
            return changes;
        }
        let rects = if dirty.full {
            vec![Rect {
                x: 0,
                y: 0,
                width: i.width,
                height: i.height,
            }]
        } else {
            dirty.rects
        };
        let stride = i.width as usize * 4;
        for r in rects {
            changes.uploads.push(Upload {
                rect: r,
                offset: scratch.len(),
            });
            let n = r.width as usize * 4;
            if r.x == 0 && n == stride {
                // Full-width rect (every full-frame upload): the rows are contiguous, one memcpy.
                let src = r.y as usize * stride;
                scratch.extend_from_slice(&i.pixels[src..src + n * r.height as usize]);
                continue;
            }
            for row in r.y as usize..(r.y + r.height) as usize {
                let src = row * stride + r.x as usize * 4;
                scratch.extend_from_slice(&i.pixels[src..src + n]);
            }
        }
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(w: u32, h: u32, fill: u8) -> Vec<u8> {
        vec![fill; (w * h * 4) as usize]
    }

    fn bgra(w: u32, h: u32, data: &[u8]) -> FrameSource<'_> {
        FrameSource::Bgra {
            width: w,
            height: h,
            stride: w as usize * 4,
            data,
        }
    }

    fn r(x: u32, y: u32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn clamps_partially_outside_and_rejects_the_rest() {
        let fb = FrameBuffer::default();
        fb.set_size(10, 10).unwrap();
        let data = source(10, 10, 7);
        let rects = [
            r(8, 8, 100, 100),    // clamped
            r(10, 0, 5, 5),       // outside
            r(0, 0, 0, 5),        // empty
            r(u32::MAX, 0, 5, 5), // overflow bait
            r(0, 0, u32::MAX, 2), // overflow bait, clamped
        ];
        let out = fb.update(&rects, bgra(10, 10, &data));
        assert_eq!(
            out,
            UpdateOutcome {
                accepted: 2,
                clamped: 2,
                rejected: 3
            }
        );
        let mut scratch = Vec::new();
        let c = fb.take_changes(&mut scratch);
        for u in &c.uploads {
            assert!(u.rect.x + u.rect.width <= 10 && u.rect.y + u.rect.height <= 10);
        }
    }

    #[test]
    fn malformed_sources_are_rejected_without_panicking() {
        let fb = FrameBuffer::default();
        fb.set_size(4, 4).unwrap();
        let short = vec![0u8; 10];
        let full = [r(0, 0, 4, 4)];
        assert_eq!(fb.update(&full, bgra(4, 4, &short)).rejected, 1);
        let ok = source(4, 4, 1);
        let small_stride = FrameSource::Bgra {
            width: 4,
            height: 4,
            stride: 8,
            data: &ok,
        };
        assert_eq!(fb.update(&full, small_stride).rejected, 1);
        let huge = FrameSource::Bgra {
            width: 4,
            height: 4,
            stride: usize::MAX,
            data: &ok,
        };
        assert_eq!(fb.update(&full, huge).rejected, 1);
        assert_eq!(fb.update(&full, bgra(5, 4, &source(5, 4, 1))).rejected, 1); // size mismatch
        assert_eq!(fb.update(&full, bgra(0, 4, &[])).rejected, 1);
        assert!(fb.set_size(0, 5).is_err());
        assert!(fb.set_size(MAX_DIMENSION + 1, 5).is_err());
    }

    #[test]
    fn many_updates_coalesce_into_one_take() {
        let fb = FrameBuffer::default();
        fb.set_size(200, 100).unwrap();
        let mut scratch = Vec::new();
        fb.take_changes(&mut scratch); // consume the initial full upload
        let data = source(200, 100, 9);
        for k in 0..50 {
            fb.update(&[r(k, 0, 4, 4)], bgra(200, 100, &data));
        }
        let c = fb.take_changes(&mut scratch);
        assert!(!c.uploads.is_empty() && c.uploads.len() <= MAX_DIRTY_RECTS);
        assert_eq!(
            scratch.len(),
            c.uploads
                .iter()
                .map(|u| (area(&u.rect) * 4) as usize)
                .sum::<usize>()
        );
        assert!(fb.take_changes(&mut scratch).uploads.is_empty());
    }

    #[test]
    fn large_dirty_area_becomes_one_full_upload() {
        let fb = FrameBuffer::default();
        fb.set_size(100, 100).unwrap();
        let mut scratch = Vec::new();
        fb.take_changes(&mut scratch);
        let data = source(100, 100, 3);
        fb.update(&[r(0, 0, 100, 70)], bgra(100, 100, &data));
        let c = fb.take_changes(&mut scratch);
        assert_eq!(c.uploads.len(), 1);
        assert_eq!(c.uploads[0].rect, r(0, 0, 100, 100));
    }

    #[test]
    fn set_size_reallocates_and_bumps_generation() {
        let fb = FrameBuffer::default();
        assert!(fb.set_size(8, 8).unwrap());
        assert!(!fb.set_size(8, 8).unwrap());
        let mut s = Vec::new();
        let g1 = fb.take_changes(&mut s).size_gen;
        fb.set_size(16, 8).unwrap();
        let c = fb.take_changes(&mut s);
        assert_ne!(c.size_gen, g1);
        assert_eq!((c.width, c.height, s.len()), (16, 8, 16 * 8 * 4));
    }

    #[test]
    fn random_rects_never_escape_the_canvas() {
        let fb = FrameBuffer::default();
        fb.set_size(64, 48).unwrap();
        let data = source(64, 48, 5);
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 16) as u32
        };
        let mut scratch = Vec::new();
        for _ in 0..2000 {
            let rects: Vec<Rect> = (0..(next() % 5))
                .map(|_| match next() % 4 {
                    0 => r(next(), next(), next(), next()),
                    _ => r(next() % 80, next() % 60, next() % 40, next() % 40),
                })
                .collect();
            fb.update(&rects, bgra(64, 48, &data));
            let c = fb.take_changes(&mut scratch);
            for u in c.uploads {
                assert!(u.rect.width > 0 && u.rect.height > 0);
                assert!(u.rect.x + u.rect.width <= 64 && u.rect.y + u.rect.height <= 48);
                assert!(u.offset + area(&u.rect) as usize * 4 <= scratch.len());
            }
        }
    }
}
