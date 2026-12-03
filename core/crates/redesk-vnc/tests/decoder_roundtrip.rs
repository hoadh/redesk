//! Round-trips random rectangles through the real decoders using the test-only encoders in
//! `tests/support/encoders.rs`, plus decoder-level limit checks through `Decoders::decode`.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

#[path = "support/encoders.rs"]
mod encoders;

use encoders::*;
use redesk_core::session::{PointerUpdate, Rect};
use redesk_vnc::encodings::{Decoders, RectHeader, RectOutcome, ids};
use redesk_vnc::framebuffer::Framebuffer;
use redesk_vnc::wire::WireReader;
use redesk_vnc::{Limits, VncError};

const FB_W: usize = 300;
const FB_H: usize = 280;

struct Harness {
    dec: Decoders,
    fb: Framebuffer,
    /// What the framebuffer must contain, BGRX.
    model: Vec<u8>,
    rng: Rng,
}

impl Harness {
    fn new(seed: u64) -> Self {
        let limits = Limits::default();
        Self {
            dec: Decoders::new(limits),
            fb: Framebuffer::new(FB_W as u32, FB_H as u32, &limits).unwrap(),
            model: [0, 0, 0, 0xFF].repeat(FB_W * FB_H),
            rng: Rng(seed),
        }
    }

    /// Random position so that a `w x h` rect fits.
    fn place(&mut self, w: usize, h: usize) -> (usize, usize) {
        (self.rng.below(FB_W - w + 1), self.rng.below(FB_H - h + 1))
    }

    fn blit(&mut self, x: usize, y: usize, w: usize, h: usize, img: &[u8]) {
        for row in 0..h {
            let dst = ((y + row) * FB_W + x) * 4;
            self.model[dst..dst + w * 4].copy_from_slice(&img[row * w * 4..(row + 1) * w * 4]);
        }
    }

    async fn decode(
        &mut self,
        encoding: i32,
        (x, y, w, h): (usize, usize, usize, usize),
        payload: &[u8],
    ) -> Result<RectOutcome, VncError> {
        let header = RectHeader {
            x: x as u16,
            y: y as u16,
            width: w as u16,
            height: h as u16,
            encoding,
        };
        let mut r = WireReader::new(payload);
        let out = self.dec.decode(&mut r, header, &mut self.fb).await?;
        assert!(
            r.u8().await.is_err(),
            "decoder left payload bytes unread (enc {encoding})"
        );
        Ok(out)
    }

    /// Decodes and checks the whole framebuffer against the model.
    async fn decode_ok(
        &mut self,
        encoding: i32,
        geom: (usize, usize, usize, usize),
        payload: &[u8],
        img: &[u8],
    ) {
        let (x, y, w, h) = geom;
        let out = self
            .decode(encoding, geom, payload)
            .await
            .unwrap_or_else(|e| {
                panic!("enc {encoding} {geom:?}: {e}");
            });
        assert_eq!(out, RectOutcome::Drawn);
        self.blit(x, y, w, h, img);
        assert!(
            self.fb.data() == &self.model[..],
            "enc {encoding} {geom:?}: framebuffer differs"
        );
        let dirty = self.fb.take_dirty();
        assert_eq!(
            dirty,
            vec![Rect {
                x: x as u32,
                y: y as u32,
                width: w as u32,
                height: h as u32
            }]
        );
    }
}

const SIZES: &[(usize, usize)] = &[
    (1, 1),
    (2, 3),
    (15, 17),
    (16, 16),
    (17, 15),
    (31, 33),
    (63, 65),
    (64, 64),
    (65, 63),
    (130, 70),
    (200, 3),
    (3, 200),
    (300, 280),
];

const CONTENTS: &[Content] = &[
    Content::Noise,
    Content::Flat,
    Content::TwoColour,
    Content::Palette(3),
    Content::Palette(5),
    Content::Palette(16),
    Content::Palette(17),
    Content::Palette(130),
    Content::Smooth,
];

#[tokio::test]
async fn raw_roundtrip() {
    let mut hn = Harness::new(1);
    for &(w, h) in SIZES {
        let img = image(&mut hn.rng, w, h, Content::Noise);
        let payload = encode_raw(&mut hn.rng, &img);
        let (x, y) = hn.place(w, h);
        hn.decode_ok(ids::RAW, (x, y, w, h), &payload, &img).await;
    }
}

#[tokio::test]
async fn hextile_roundtrip() {
    let mut hn = Harness::new(2);
    for round in 0..3 {
        for &(w, h) in SIZES {
            for &content in CONTENTS {
                let img = image(&mut hn.rng, w, h, content);
                let payload = encode_hextile(&mut hn.rng, &img, w, h);
                let (x, y) = hn.place(w, h);
                let _ = round;
                hn.decode_ok(ids::HEXTILE, (x, y, w, h), &payload, &img)
                    .await;
            }
        }
    }
}

#[tokio::test]
async fn zrle_roundtrip_with_persistent_stream() {
    let mut hn = Harness::new(3);
    let mut z = Zenc::new();
    for _round in 0..3 {
        for &(w, h) in SIZES {
            for &content in CONTENTS {
                let img = image(&mut hn.rng, w, h, content);
                let payload = encode_zrle(&mut z, &mut hn.rng, &img, w, h);
                let (x, y) = hn.place(w, h);
                hn.decode_ok(ids::ZRLE, (x, y, w, h), &payload, &img).await;
            }
        }
    }
}

#[tokio::test]
async fn zrle_long_runs_cross_255() {
    // A 64x64 flat tile is one plain-RLE run of 4096 = 16 * 255 + 16 -> many 255 bytes.
    let mut hn = Harness::new(4);
    let mut z = Zenc::new();
    let img = [7u8, 8, 9, 0xFF].repeat(64 * 64);
    let mut tiles = vec![128, 7, 8, 9];
    let mut left = 4096 - 1;
    while left >= 255 {
        tiles.push(255);
        left -= 255;
    }
    tiles.push(left as u8);
    let chunk = z.chunk(&tiles);
    let mut payload = (chunk.len() as u32).to_be_bytes().to_vec();
    payload.extend(chunk);
    hn.decode_ok(ids::ZRLE, (10, 10, 64, 64), &payload, &img)
        .await;
}

#[tokio::test]
async fn tight_roundtrip_all_basic_filters_with_resets() {
    let mut hn = Harness::new(5);
    let mut enc = TightEnc::new();
    for _round in 0..2 {
        for &(w, h) in SIZES {
            for &content in CONTENTS {
                let img = image(&mut hn.rng, w, h, content);
                let colours = match content {
                    Content::Palette(n) => n,
                    Content::TwoColour => 2,
                    Content::Flat => 1,
                    _ => 1000,
                };
                let stream = hn.rng.below(4);
                let resets = if hn.rng.below(4) == 0 {
                    1u8 << hn.rng.below(4)
                } else {
                    0
                };
                let filter = match hn.rng.below(4) {
                    0 if colours <= 256 => TightFilter::Palette,
                    1 => TightFilter::Gradient,
                    2 => TightFilter::Copy { explicit: true },
                    _ => TightFilter::Copy { explicit: false },
                };
                let payload = enc.basic(resets, stream, filter, &img, w, h);
                let (x, y) = hn.place(w, h);
                hn.decode_ok(ids::TIGHT, (x, y, w, h), &payload, &img).await;
            }
        }
    }
}

#[tokio::test]
async fn tight_fill_and_reset_bits() {
    let mut hn = Harness::new(6);
    let mut enc = TightEnc::new();
    let img = image(&mut hn.rng, 20, 20, Content::Smooth);
    // Prime stream 3, reset it through a fill, then use stream 3 again.
    let p = enc.basic(0, 3, TightFilter::Copy { explicit: false }, &img, 20, 20);
    hn.decode_ok(ids::TIGHT, (0, 0, 20, 20), &p, &img).await;
    let p = enc.fill(0b1000, [1, 2, 3]);
    let flat = [3u8, 2, 1, 0xFF].repeat(5 * 4);
    hn.decode_ok(ids::TIGHT, (40, 40, 5, 4), &p, &flat).await;
    let p = enc.basic(0, 3, TightFilter::Gradient, &img, 20, 20);
    hn.decode_ok(ids::TIGHT, (0, 0, 20, 20), &p, &img).await;
}

#[tokio::test]
async fn tight_jpeg_close_to_source() {
    use jpeg_encoder::{ColorType, Encoder};
    let mut hn = Harness::new(7);
    let (w, h) = (40usize, 24usize);
    let img = image(&mut hn.rng, w, h, Content::Smooth);
    let rgb: Vec<u8> = img.chunks(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
    let mut jpeg = Vec::new();
    Encoder::new(&mut jpeg, 95)
        .encode(&rgb, w as u16, h as u16, ColorType::Rgb)
        .unwrap();
    let payload = tight_jpeg(0, &jpeg);
    let out = hn.decode(ids::TIGHT, (5, 6, w, h), &payload).await.unwrap();
    assert_eq!(out, RectOutcome::Drawn);
    let mut err_sum = 0u64;
    for y in 0..h {
        for x in 0..w {
            let got = hn.fb.pixel((x + 5) as u32, (y + 6) as u32).unwrap();
            let want = px(&img, w, x, y);
            for c in 0..3 {
                err_sum += u64::from(got[c].abs_diff(want[c]));
            }
            assert_eq!(got[3], 0xFF);
        }
    }
    let mean = err_sum as f64 / (w * h * 3) as f64;
    assert!(mean < 6.0, "mean abs error {mean}");
}

#[tokio::test]
async fn mixed_encodings_in_one_session_share_the_canvas() {
    let mut hn = Harness::new(8);
    let mut z = Zenc::new();
    let mut tight = TightEnc::new();
    for i in 0..30 {
        let (w, h) = SIZES[hn.rng.below(SIZES.len())];
        let content = CONTENTS[hn.rng.below(CONTENTS.len())];
        let img = image(&mut hn.rng, w, h, content);
        let (x, y) = hn.place(w, h);
        match i % 4 {
            0 => {
                let p = encode_raw(&mut hn.rng, &img);
                hn.decode_ok(ids::RAW, (x, y, w, h), &p, &img).await;
            }
            1 => {
                let p = encode_hextile(&mut hn.rng, &img, w, h);
                hn.decode_ok(ids::HEXTILE, (x, y, w, h), &p, &img).await;
            }
            2 => {
                let p = encode_zrle(&mut z, &mut hn.rng, &img, w, h);
                hn.decode_ok(ids::ZRLE, (x, y, w, h), &p, &img).await;
            }
            _ => {
                let p = tight.basic(0, i % 4, TightFilter::Gradient, &img, w, h);
                hn.decode_ok(ids::TIGHT, (x, y, w, h), &p, &img).await;
            }
        }
        if i % 7 == 6 {
            // CopyRect of a random block: model copies through a temporary.
            let (cw, ch) = (50usize, 40usize);
            let (sx, sy) = hn.place(cw, ch);
            let (dx, dy) = hn.place(cw, ch);
            let mut tmp = Vec::new();
            for row in 0..ch {
                let s = ((sy + row) * FB_W + sx) * 4;
                tmp.extend_from_slice(&hn.model[s..s + cw * 4]);
            }
            let mut payload = (sx as u16).to_be_bytes().to_vec();
            payload.extend((sy as u16).to_be_bytes());
            hn.decode_ok(ids::COPY_RECT, (dx, dy, cw, ch), &payload, &tmp)
                .await;
        }
    }
}

#[tokio::test]
async fn max_size_rects() {
    // 8192-wide raw row and a tall 1-pixel-wide rect on a maximum canvas.
    let limits = Limits::default();
    let mut dec = Decoders::new(limits);
    let mut fb = Framebuffer::new(8192, 8192, &limits).unwrap();
    let mut rng = Rng(9);
    let img = image(&mut rng, 8192, 2, Content::Noise);
    let payload = encode_raw(&mut rng, &img);
    let header = RectHeader {
        x: 0,
        y: 8190,
        width: 8192,
        height: 2,
        encoding: ids::RAW,
    };
    let mut r = WireReader::new(&payload[..]);
    dec.decode(&mut r, header, &mut fb).await.unwrap();
    assert_eq!(fb.pixel(8191, 8191).unwrap()[..3], px(&img, 8192, 8191, 1));
    let tall = image(&mut rng, 1, 8192, Content::Palette(4));
    let mut z = Zenc::new();
    let payload = encode_zrle(&mut z, &mut rng, &tall, 1, 8192);
    let header = RectHeader {
        x: 8191,
        y: 0,
        width: 1,
        height: 8192,
        encoding: ids::ZRLE,
    };
    let mut r = WireReader::new(&payload[..]);
    dec.decode(&mut r, header, &mut fb).await.unwrap();
    assert_eq!(fb.pixel(8191, 5000).unwrap()[..3], px(&tall, 1, 0, 5000));
}

// ------------------------------------------------------------------ Decoders-level rules

fn header(x: u16, y: u16, w: u16, h: u16, encoding: i32) -> RectHeader {
    RectHeader {
        x,
        y,
        width: w,
        height: h,
        encoding,
    }
}

#[tokio::test]
async fn rects_outside_the_framebuffer_are_protocol_errors_for_every_pixel_encoding() {
    let limits = Limits::default();
    let mut fb = Framebuffer::new(10, 10, &limits).unwrap();
    for encoding in [
        ids::RAW,
        ids::COPY_RECT,
        ids::HEXTILE,
        ids::ZRLE,
        ids::TIGHT,
    ] {
        for (x, y, w, h) in [
            (5, 5, 6, 1),
            (0, 0, 11, 1),
            (0, 9, 1, 2),
            (65535, 65535, 65535, 65535),
        ] {
            let mut dec = Decoders::new(limits);
            let mut r = WireReader::new(&[0u8; 64][..]);
            let err = dec
                .decode(&mut r, header(x, y, w, h, encoding), &mut fb)
                .await;
            assert!(
                matches!(err, Err(VncError::Protocol(_))),
                "enc {encoding} {x},{y} {w}x{h}: {err:?}"
            );
        }
    }
    assert!(fb.take_dirty().is_empty());
}

#[tokio::test]
async fn unknown_and_unrequested_encodings_are_protocol_errors() {
    let limits = Limits::default();
    let mut fb = Framebuffer::new(10, 10, &limits).unwrap();
    for encoding in [
        2,
        6,
        15,
        21,
        ids::TIGHT_QUALITY_0,
        ids::QEMU_EXTENDED_KEY,
        12345,
        i32::MIN,
    ] {
        let mut dec = Decoders::new(limits);
        let mut r = WireReader::new(&[0u8; 64][..]);
        let err = dec
            .decode(&mut r, header(0, 0, 1, 1, encoding), &mut fb)
            .await;
        assert!(
            matches!(err, Err(VncError::Protocol(_))),
            "enc {encoding}: {err:?}"
        );
    }
}

#[tokio::test]
async fn pseudo_encodings_through_decode() {
    let limits = Limits::default();
    let mut dec = Decoders::new(limits);
    let mut fb = Framebuffer::new(10, 10, &limits).unwrap();
    let mut r = WireReader::new(&[][..]);
    assert_eq!(
        dec.decode(&mut r, header(0, 0, 0, 0, ids::LAST_RECT), &mut fb)
            .await
            .unwrap(),
        RectOutcome::LastRect
    );
    assert_eq!(
        dec.decode(&mut r, header(0, 0, 640, 480, ids::DESKTOP_SIZE), &mut fb)
            .await
            .unwrap(),
        RectOutcome::DesktopSize {
            width: 640,
            height: 480
        }
    );
    assert_eq!(
        dec.decode(&mut r, header(0, 0, 0, 0, ids::CURSOR), &mut fb)
            .await
            .unwrap(),
        RectOutcome::Cursor(PointerUpdate::Hidden)
    );
    // A DesktopSize rect may exceed the *current* canvas: it is not a pixel rect.
    assert!(fb.take_dirty().is_empty());
    let err = dec
        .decode(&mut r, header(0, 0, 9000, 480, ids::DESKTOP_SIZE), &mut fb)
        .await;
    assert!(matches!(err, Err(VncError::Limit(_))));
}

#[tokio::test]
async fn huge_compressed_lengths_are_rejected_before_allocation() {
    let limits = Limits::default();
    let mut fb = Framebuffer::new(64, 64, &limits).unwrap();
    let mut dec = Decoders::new(limits);
    // ZRLE: length 0xFFFFFFFF.
    let mut r = WireReader::new(&[0xFFu8, 0xFF, 0xFF, 0xFF][..]);
    let err = dec
        .decode(&mut r, header(0, 0, 64, 64, ids::ZRLE), &mut fb)
        .await;
    assert!(matches!(err, Err(VncError::Limit(_))), "{err:?}");
    // Tight compact length of 4_194_303 with the cap lowered below it.
    let small = Limits {
        max_compressed: 1000,
        ..limits
    };
    let mut dec = Decoders::new(small);
    let mut r = WireReader::new(&[0x00u8, 0xFF, 0xFF, 0xFF][..]);
    let err = dec
        .decode(&mut r, header(0, 0, 64, 64, ids::TIGHT), &mut fb)
        .await;
    assert!(matches!(err, Err(VncError::Limit(_))), "{err:?}");
}

#[tokio::test]
async fn zlib_bombs_are_bounded_for_zrle_and_tight() {
    let limits = Limits::default();
    let mut fb = Framebuffer::new(64, 64, &limits).unwrap();
    let bomb = Zenc::new().chunk(&vec![0u8; 128 * 1024 * 1024]);
    let mut zrle = (bomb.len() as u32).to_be_bytes().to_vec();
    zrle.extend(&bomb);
    let mut dec = Decoders::new(limits);
    let mut r = WireReader::new(&zrle[..]);
    let err = dec
        .decode(&mut r, header(0, 0, 64, 64, ids::ZRLE), &mut fb)
        .await;
    assert!(matches!(err, Err(VncError::Limit(_))), "{err:?}");
    let mut tight = vec![0x00];
    tight.extend(compact_len(bomb.len()));
    tight.extend(&bomb);
    let mut dec = Decoders::new(limits);
    let mut r = WireReader::new(&tight[..]);
    let err = dec
        .decode(&mut r, header(0, 0, 64, 64, ids::TIGHT), &mut fb)
        .await;
    assert!(matches!(err, Err(VncError::Limit(_))), "{err:?}");
}

#[tokio::test]
async fn corrupted_streams_error_or_draw_but_never_panic() {
    // Flip bytes of valid payloads: every outcome except a panic is acceptable.
    let mut hn = Harness::new(11);
    for seed in 0..200u64 {
        let mut z = Zenc::new();
        let mut tight = TightEnc::new();
        let (w, h) = (40usize, 30usize);
        let img = image(&mut hn.rng, w, h, Content::Palette(6));
        let (encoding, mut payload) = match seed % 4 {
            0 => (ids::HEXTILE, encode_hextile(&mut hn.rng, &img, w, h)),
            1 => (ids::ZRLE, encode_zrle(&mut z, &mut hn.rng, &img, w, h)),
            2 => (
                ids::TIGHT,
                tight.basic(0, 0, TightFilter::Palette, &img, w, h),
            ),
            _ => (
                ids::TIGHT,
                tight.basic(0, 1, TightFilter::Gradient, &img, w, h),
            ),
        };
        for _ in 0..1 + seed % 3 {
            let i = hn.rng.below(payload.len());
            payload[i] ^= 1 << hn.rng.below(8);
        }
        let cut = hn.rng.below(payload.len() + 1);
        let mut dec = Decoders::new(Limits::default());
        let mut fb = Framebuffer::new(64, 64, &Limits::default()).unwrap();
        let mut r = WireReader::new(&payload[..cut]);
        let _ = dec
            .decode(&mut r, header(3, 3, w as u16, h as u16, encoding), &mut fb)
            .await;
    }
}
