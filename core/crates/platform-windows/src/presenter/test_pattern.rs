//! CPU-generated full-frame test pattern. Every frame is uploaded whole, like a full-screen
//! remote update, so the present path is measured under the realistic worst case.

/// Static gradient plus a moving vertical bar whose position encodes the frame index.
#[derive(Debug)]
pub struct TestPattern {
    width: u32,
    height: u32,
    background: Vec<u32>,
    frame: Vec<u32>,
}

/// Bar width in pixels.
pub const BAR_WIDTH: u32 = 32;
/// Bar color (BGRA little-endian: opaque white).
pub const BAR_COLOR: u32 = 0xFFFF_FFFF;

impl TestPattern {
    pub fn new(width: u32, height: u32) -> Self {
        let (w, h) = (width.max(1), height.max(1));
        let mut background = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                background.push(Self::background_pixel(x, y, w, h));
            }
        }
        Self {
            width: w,
            height: h,
            frame: background.clone(),
            background,
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Gradient color at (x, y) as BGRA (blue = x, green = y, red constant, alpha opaque).
    pub fn background_pixel(x: u32, y: u32, w: u32, h: u32) -> u32 {
        let b = (x * 255 / w.max(1)) & 0xFF;
        let g = (y * 255 / h.max(1)) & 0xFF;
        0xFF00_0000 | (0x40 << 16) | (g << 8) | b
    }

    /// Left edge of the bar for `frame_index`.
    pub fn bar_x(&self, frame_index: u64) -> u32 {
        ((frame_index * 8) % u64::from(self.width)) as u32
    }

    /// Renders frame `frame_index` and returns the packed BGRA pixels (row pitch = width * 4).
    pub fn render(&mut self, frame_index: u64) -> &[u32] {
        self.frame.copy_from_slice(&self.background);
        let x0 = self.bar_x(frame_index);
        let x1 = (x0 + BAR_WIDTH).min(self.width);
        for row in self.frame.chunks_exact_mut(self.width as usize) {
            row[x0 as usize..x1 as usize].fill(BAR_COLOR);
        }
        &self.frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_moves_and_background_is_gradient() {
        let mut p = TestPattern::new(64, 4);
        let f0 = p.render(0).to_vec();
        assert_eq!(f0[0], BAR_COLOR);
        assert_eq!(f0[40], TestPattern::background_pixel(40, 0, 64, 4));
        let f1 = p.render(1).to_vec();
        assert_eq!(f1[0], TestPattern::background_pixel(0, 0, 64, 4));
        assert_eq!(f1[8], BAR_COLOR);
    }
}
