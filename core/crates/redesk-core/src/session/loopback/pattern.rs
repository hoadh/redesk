//! Moving test pattern for the loopback connector (`frames_fps` in the script).
//!
//! A gradient with a bright vertical bar that advances every frame. Each update reports two
//! dirty strips (where the bar was and where it is), so the receiving presenter sees the same
//! partial-update traffic a real protocol produces. No protocol, no network: smoke tests only.

use std::sync::Arc;

use crate::session::{FrameSink, FrameSource, PointerUpdate, Rect};

const BAR_WIDTH: u32 = 48;
const BAR_STEP: u32 = 8;
/// Largest edge the generator allocates for (a misconfigured script must not eat memory).
const MAX_EDGE: u32 = 4096;

pub(super) struct PatternSource {
    width: u32,
    height: u32,
    data: Vec<u8>,
    bar_x: u32,
    sent_first: bool,
}

impl PatternSource {
    pub(super) fn new(width: u32, height: u32) -> Self {
        let (width, height) = (width.clamp(1, MAX_EDGE), height.clamp(1, MAX_EDGE));
        let mut data = vec![0u8; (width as usize) * (height as usize) * 4];
        for y in 0..height {
            for x in 0..width {
                let i = ((y * width + x) as usize) * 4;
                data[i] = (x * 255 / width) as u8; // B
                data[i + 1] = (y * 255 / height) as u8; // G
                data[i + 2] = 40; // R
                data[i + 3] = 255;
            }
        }
        Self {
            width,
            height,
            data,
            bar_x: 0,
            sent_first: false,
        }
    }

    fn paint_bar(&mut self, x0: u32, white: bool) {
        let x1 = (x0 + BAR_WIDTH).min(self.width);
        for y in 0..self.height {
            for x in x0..x1 {
                let i = ((y * self.width + x) as usize) * 4;
                if white {
                    self.data[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
                } else {
                    self.data[i] = (x * 255 / self.width) as u8;
                    self.data[i + 1] = (y * 255 / self.height) as u8;
                    self.data[i + 2] = 40;
                }
            }
        }
    }

    /// Advances the bar one step and pushes the update into `sink`. The first call sends the
    /// whole surface.
    pub(super) fn push(&mut self, sink: &Arc<dyn FrameSink>) {
        let full = Rect {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        };
        let rects = if self.sent_first {
            let old = self.bar_x;
            self.paint_bar(old, false);
            self.bar_x = (old + BAR_STEP) % self.width;
            self.paint_bar(self.bar_x, true);
            let strip = |x: u32| Rect {
                x,
                y: 0,
                width: BAR_WIDTH.min(self.width - x),
                height: self.height,
            };
            vec![strip(old), strip(self.bar_x)]
        } else {
            self.sent_first = true;
            self.paint_bar(self.bar_x, true);
            vec![full]
        };
        sink.update(
            &rects,
            FrameSource::Bgra {
                width: self.width,
                height: self.height,
                stride: (self.width as usize) * 4,
                data: &self.data,
            },
        );
    }

    /// The next push sends the whole surface again (a refresh request after a view attach).
    pub(super) fn force_full(&mut self) {
        self.sent_first = false;
    }

    pub(super) fn announce(&self, sink: &Arc<dyn FrameSink>) {
        sink.set_size(self.width, self.height);
        sink.pointer(PointerUpdate::Default);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct Rec(Mutex<Vec<Vec<Rect>>>);

    impl FrameSink for Rec {
        fn set_size(&self, _w: u32, _h: u32) {}
        fn update(&self, rects: &[Rect], _source: FrameSource<'_>) {
            self.0.lock().unwrap().push(rects.to_vec());
        }
        fn pointer(&self, _u: PointerUpdate) {}
    }

    #[test]
    fn first_update_is_full_then_two_strips_inside_the_surface() {
        let rec = Arc::new(Rec::default());
        let sink: Arc<dyn FrameSink> = rec.clone();
        let mut p = PatternSource::new(100, 40);
        for _ in 0..30 {
            p.push(&sink);
        }
        let all = rec.0.lock().unwrap();
        assert_eq!(all[0].len(), 1);
        assert_eq!((all[0][0].width, all[0][0].height), (100, 40));
        for rects in &all[1..] {
            assert_eq!(rects.len(), 2);
            for r in rects {
                assert!(r.x + r.width <= 100 && r.y + r.height <= 40);
            }
        }
        drop(all);
        p.force_full();
        p.push(&sink);
        let last = rec.0.lock().unwrap().pop().unwrap();
        assert_eq!(
            last.len(),
            1,
            "a refresh request re-sends the whole surface"
        );
        assert_eq!((last[0].width, last[0].height), (100, 40));
    }
}
