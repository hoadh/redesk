//! Test-only server-side encoders (Hextile, ZRLE, Tight) used to round-trip random rectangles
//! through the real decoders, and to build synthetic streams for the throughput bench. Included
//! with `#[path]` by `tests/decoder_roundtrip.rs` and `benches/decode_throughput.rs`.
//!
//! Images are BGRX, 4 bytes per pixel, X = 0xFF (what the framebuffer holds after decoding).
//! Encoders only follow the wire format; they are deliberately simple, not efficient.
#![allow(dead_code, clippy::unwrap_used, clippy::indexing_slicing)]

use flate2::{Compress, Compression, FlushCompress};

/// xorshift64*: small deterministic PRNG, no extra dependency.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() >> 11) as usize % n.max(1)
    }

    pub fn byte(&mut self) -> u8 {
        (self.next() >> 24) as u8
    }
}

/// Persistent sync-flushing deflater, like the per-session zlib stream of a server.
pub struct Zenc(Compress);

impl Zenc {
    pub fn new() -> Self {
        Self(Compress::new(Compression::fast(), true))
    }

    pub fn reset(&mut self) {
        self.0.reset();
    }

    pub fn chunk(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() / 2 + 64);
        let start = self.0.total_in();
        loop {
            let done = (self.0.total_in() - start) as usize;
            self.0
                .compress_vec(&data[done..], &mut out, FlushCompress::Sync)
                .unwrap();
            if (self.0.total_in() - start) as usize == data.len() && out.len() < out.capacity() {
                return out;
            }
            out.reserve(4096);
        }
    }
}

// ---------------------------------------------------------------- image generators

#[derive(Clone, Copy, Debug)]
pub enum Content {
    Noise,
    /// Blocks and stripes from a small palette (n colours).
    Palette(usize),
    Smooth,
    TwoColour,
    Flat,
}

pub fn image(rng: &mut Rng, w: usize, h: usize, content: Content) -> Vec<u8> {
    let mut img = Vec::with_capacity(w * h * 4);
    let colours: Vec<[u8; 3]> = (0..match content {
        Content::Palette(n) => n.max(1),
        Content::TwoColour => 2,
        _ => 1,
    })
        .map(|_| [rng.byte(), rng.byte(), rng.byte()])
        .collect();
    let mut run_left = 0usize;
    let mut cur = colours[0];
    for y in 0..h {
        for x in 0..w {
            let px = match content {
                Content::Noise => [rng.byte(), rng.byte(), rng.byte()],
                Content::Flat => colours[0],
                Content::Smooth => [
                    ((x * 3 + y) % 256) as u8,
                    ((x + y * 2) % 256) as u8,
                    ((x / 2 + y / 2) % 256) as u8,
                ],
                Content::Palette(_) | Content::TwoColour => {
                    if run_left == 0 {
                        cur = colours[rng.below(colours.len())];
                        run_left = 1 + rng.below(40);
                    }
                    run_left -= 1;
                    cur
                }
            };
            img.extend_from_slice(&[px[0], px[1], px[2], 0xFF]);
        }
    }
    img
}

pub fn px(img: &[u8], w: usize, x: usize, y: usize) -> [u8; 3] {
    let i = (y * w + x) * 4;
    [img[i], img[i + 1], img[i + 2]]
}

fn sub_image(img: &[u8], w: usize, x0: usize, y0: usize, tw: usize, th: usize) -> Vec<[u8; 3]> {
    let mut v = Vec::with_capacity(tw * th);
    for y in 0..th {
        for x in 0..tw {
            v.push(px(img, w, x0 + x, y0 + y));
        }
    }
    v
}

fn distinct(pixels: &[[u8; 3]]) -> Vec<[u8; 3]> {
    let mut out: Vec<[u8; 3]> = Vec::new();
    for p in pixels {
        if !out.contains(p) {
            out.push(*p);
        }
    }
    out
}

fn most_common(pixels: &[[u8; 3]]) -> [u8; 3] {
    let d = distinct(pixels);
    *d.iter()
        .max_by_key(|c| pixels.iter().filter(|p| p == c).count())
        .unwrap()
}

// ---------------------------------------------------------------- raw

/// Server-side Raw payload; the X byte is random to prove the decoder forces it opaque.
pub fn encode_raw(rng: &mut Rng, img: &[u8]) -> Vec<u8> {
    img.chunks(4)
        .flat_map(|p| [p[0], p[1], p[2], rng.byte()])
        .collect()
}

// ---------------------------------------------------------------- hextile

pub fn encode_hextile(rng: &mut Rng, img: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let (mut bg, mut fg): (Option<[u8; 3]>, Option<[u8; 3]>) = (None, None);
    let px4 = |c: [u8; 3]| [c[0], c[1], c[2], 0];
    for y0 in (0..h).step_by(16) {
        for x0 in (0..w).step_by(16) {
            let (tw, th) = (16.min(w - x0), 16.min(h - y0));
            let tile = sub_image(img, w, x0, y0, tw, th);
            let colours = distinct(&tile);
            let mode = rng.below(4);
            if mode == 0 || colours.len() > 40 {
                // Raw tile; bg/fg state is untouched.
                out.push(1);
                for c in &tile {
                    out.extend_from_slice(&px4(*c));
                }
                continue;
            }
            let tile_bg = most_common(&tile);
            let mut mask = 0u8;
            let mut head = Vec::new();
            if bg != Some(tile_bg) {
                mask |= 2;
                head.extend_from_slice(&px4(tile_bg));
                bg = Some(tile_bg);
            }
            let others: Vec<[u8; 3]> = colours.iter().copied().filter(|c| *c != tile_bg).collect();
            let monochrome_fg = others.len() == 1 && mode != 3;
            let mut subrects: Vec<(usize, usize, usize, [u8; 3])> = Vec::new();
            for ty in 0..th {
                let mut tx = 0;
                while tx < tw {
                    let c = tile[ty * tw + tx];
                    if c == tile_bg {
                        tx += 1;
                        continue;
                    }
                    let mut run = 1;
                    while tx + run < tw && tile[ty * tw + tx + run] == c {
                        run += 1;
                    }
                    subrects.push((tx, ty, run, c));
                    tx += run;
                }
            }
            let mut body = Vec::new();
            if !subrects.is_empty() {
                mask |= 8;
                if monochrome_fg {
                    let c = others[0];
                    if fg != Some(c) {
                        mask |= 4;
                        head.extend_from_slice(&px4(c));
                        fg = Some(c);
                    }
                } else {
                    mask |= 16;
                }
                body.push(subrects.len() as u8);
                for (sx, sy, run, c) in &subrects {
                    if mask & 16 != 0 {
                        body.extend_from_slice(&px4(*c));
                    }
                    body.push(((*sx as u8) << 4) | *sy as u8);
                    body.push(((*run - 1) as u8) << 4); // height 1 (low nibble 0)
                }
            }
            assert!(
                subrects.len() < 256,
                "hextile test encoder: too many subrects"
            );
            out.push(mask);
            out.extend(head);
            out.extend(body);
        }
    }
    out
}

// ---------------------------------------------------------------- zrle

fn cpixel(c: [u8; 3]) -> [u8; 3] {
    c
}

fn push_run_len(out: &mut Vec<u8>, run: usize) {
    let mut left = run - 1;
    while left >= 255 {
        out.push(255);
        left -= 255;
    }
    out.push(left as u8);
}

fn runs(tile: &[[u8; 3]]) -> Vec<([u8; 3], usize)> {
    let mut out: Vec<([u8; 3], usize)> = Vec::new();
    for p in tile {
        match out.last_mut() {
            Some((c, n)) if c == p => *n += 1,
            _ => out.push((*p, 1)),
        }
    }
    out
}

/// Inflated ZRLE tile data for a rect.
pub fn zrle_tiles(rng: &mut Rng, img: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for y0 in (0..h).step_by(64) {
        for x0 in (0..w).step_by(64) {
            let (tw, th) = (64.min(w - x0), 64.min(h - y0));
            let tile = sub_image(img, w, x0, y0, tw, th);
            let pal = distinct(&tile);
            let choice = rng.below(4);
            if pal.len() == 1 && choice != 0 {
                out.push(1);
                out.extend_from_slice(&cpixel(pal[0]));
            } else if (2..=16).contains(&pal.len()) && choice == 1 {
                out.push(pal.len() as u8);
                for c in &pal {
                    out.extend_from_slice(&cpixel(*c));
                }
                let bits = match pal.len() {
                    2 => 1,
                    3..=4 => 2,
                    _ => 4,
                };
                for row in tile.chunks(tw) {
                    let mut acc = 0u8;
                    let mut used = 0;
                    for c in row {
                        let idx = pal.iter().position(|p| p == c).unwrap() as u8;
                        acc = (acc << bits) | idx;
                        used += bits;
                        if used == 8 {
                            out.push(acc);
                            acc = 0;
                            used = 0;
                        }
                    }
                    if used > 0 {
                        out.push(acc << (8 - used));
                    }
                }
            } else if (2..=127).contains(&pal.len()) && choice == 2 {
                out.push(128 + pal.len() as u8);
                for c in &pal {
                    out.extend_from_slice(&cpixel(*c));
                }
                for (c, n) in runs(&tile) {
                    let idx = pal.iter().position(|p| *p == c).unwrap() as u8;
                    if n == 1 {
                        out.push(idx);
                    } else {
                        out.push(idx | 0x80);
                        push_run_len(&mut out, n);
                    }
                }
            } else if choice == 3 {
                out.push(128);
                for (c, n) in runs(&tile) {
                    out.extend_from_slice(&cpixel(c));
                    push_run_len(&mut out, n);
                }
            } else {
                out.push(0);
                for c in &tile {
                    out.extend_from_slice(&cpixel(*c));
                }
            }
        }
    }
    out
}

/// Full ZRLE payload: u32 length + zlib chunk from the persistent stream.
pub fn encode_zrle(z: &mut Zenc, rng: &mut Rng, img: &[u8], w: usize, h: usize) -> Vec<u8> {
    let tiles = zrle_tiles(rng, img, w, h);
    let chunk = z.chunk(&tiles);
    let mut out = (chunk.len() as u32).to_be_bytes().to_vec();
    out.extend(chunk);
    out
}

// ---------------------------------------------------------------- tight

pub fn compact_len(len: usize) -> Vec<u8> {
    assert!(len < 1 << 22, "tight compact length is at most 22 bits");
    if len < 128 {
        vec![len as u8]
    } else if len < 16384 {
        vec![(len & 0x7F) as u8 | 0x80, (len >> 7) as u8]
    } else {
        vec![
            (len & 0x7F) as u8 | 0x80,
            ((len >> 7) & 0x7F) as u8 | 0x80,
            (len >> 14) as u8,
        ]
    }
}

#[derive(Clone, Copy, Debug)]
pub enum TightFilter {
    /// `explicit` writes the filter-id byte (0) instead of relying on the default.
    Copy {
        explicit: bool,
    },
    Palette,
    Gradient,
}

pub struct TightEnc {
    pub streams: [Zenc; 4],
}

impl TightEnc {
    pub fn new() -> Self {
        Self {
            streams: [Zenc::new(), Zenc::new(), Zenc::new(), Zenc::new()],
        }
    }

    pub fn fill(&mut self, resets: u8, rgb: [u8; 3]) -> Vec<u8> {
        self.apply_resets(resets);
        vec![0x80 | resets, rgb[0], rgb[1], rgb[2]]
    }

    fn apply_resets(&mut self, resets: u8) {
        for (i, s) in self.streams.iter_mut().enumerate() {
            if resets & (1 << i) != 0 {
                s.reset();
            }
        }
    }

    /// Basic compression. Palette needs at most 256 distinct colours in `img`.
    pub fn basic(
        &mut self,
        resets: u8,
        stream: usize,
        filter: TightFilter,
        img: &[u8],
        w: usize,
        h: usize,
    ) -> Vec<u8> {
        self.apply_resets(resets);
        let mut head = Vec::new();
        let rgb: Vec<[u8; 3]> = sub_image(img, w, 0, 0, w, h)
            .into_iter()
            .map(|[b, g, r]| [r, g, b])
            .collect();
        let data: Vec<u8> = match filter {
            TightFilter::Copy { explicit } => {
                if explicit {
                    head.push(0);
                }
                rgb.iter().flatten().copied().collect()
            }
            TightFilter::Palette => {
                head.push(1);
                let pal = distinct(&rgb);
                assert!(pal.len() <= 256 && !pal.is_empty());
                head.push((pal.len() - 1) as u8);
                for c in &pal {
                    head.extend_from_slice(c);
                }
                let mut data = Vec::new();
                for row in rgb.chunks(w) {
                    if pal.len() <= 2 {
                        let mut acc = 0u8;
                        let mut used = 0;
                        for c in row {
                            acc = (acc << 1) | pal.iter().position(|p| p == c).unwrap() as u8;
                            used += 1;
                            if used == 8 {
                                data.push(acc);
                                acc = 0;
                                used = 0;
                            }
                        }
                        if used > 0 {
                            data.push(acc << (8 - used));
                        }
                    } else {
                        data.extend(
                            row.iter()
                                .map(|c| pal.iter().position(|p| p == c).unwrap() as u8),
                        );
                    }
                }
                data
            }
            TightFilter::Gradient => {
                head.push(2);
                let at = |x: isize, y: isize, c: usize| -> i16 {
                    if x < 0 || y < 0 {
                        0
                    } else {
                        i16::from(rgb[y as usize * w + x as usize][c])
                    }
                };
                let mut data = Vec::with_capacity(w * h * 3);
                for y in 0..h as isize {
                    for x in 0..w as isize {
                        for c in 0..3 {
                            let p = (at(x - 1, y, c) + at(x, y - 1, c) - at(x - 1, y - 1, c))
                                .clamp(0, 255);
                            data.push((at(x, y, c) - p) as u8);
                        }
                    }
                }
                data
            }
        };
        let mut out = vec![resets | ((stream as u8) << 4) | if head.is_empty() { 0 } else { 0x40 }];
        out.extend(head);
        if data.len() < 12 {
            out.extend(data);
        } else {
            let z = self.streams[stream].chunk(&data);
            out.extend(compact_len(z.len()));
            out.extend(z);
        }
        out
    }
}

/// Wraps JPEG bytes as a Tight JPEG rect.
pub fn tight_jpeg(resets: u8, jpeg: &[u8]) -> Vec<u8> {
    let mut out = vec![0x90 | resets];
    out.extend(compact_len(jpeg.len()));
    out.extend_from_slice(jpeg);
    out
}
