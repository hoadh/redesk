//! Observational decode throughput for full-screen 1080p ZRLE and Tight (not a gate).
//! Run: `cargo bench -p redesk-vnc --bench decode_throughput`.
//!
//! Content is synthetic (see `tests/support/encoders.rs`): "desktop-like" is large flat areas and
//! a few-colour text-like stripes, "photo-like" is a smooth gradient with noise. Each iteration
//! decodes one full-screen rectangle with decoder state kept across iterations, like a session.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::print_stdout)]

#[path = "../tests/support/encoders.rs"]
mod encoders;

use std::time::{Duration, Instant};

use encoders::*;
use redesk_vnc::Limits;
use redesk_vnc::encodings::{Decoders, RectHeader, ids};
use redesk_vnc::framebuffer::Framebuffer;
use redesk_vnc::wire::WireReader;

const W: usize = 1920;
const H: usize = 1080;
const BUDGET: Duration = Duration::from_secs(3);

/// Desktop-like frame: flat background, text-like two/three colour stripes, some noise blocks.
fn desktop_like(rng: &mut Rng) -> Vec<u8> {
    let mut img = image(rng, W, H, Content::Palette(6));
    for y in (0..H).step_by(97) {
        for x in 0..W {
            let i = (y * W + x) * 4;
            img[i..i + 3].copy_from_slice(&[(x % 251) as u8, 40, (y % 200) as u8]);
        }
    }
    img
}

fn bench(name: &str, payloads: &[Vec<u8>], encoding: i32) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let limits = Limits::default();
    let mut fb = Framebuffer::new(W as u32, H as u32, &limits).unwrap();
    let header = RectHeader {
        x: 0,
        y: 0,
        width: W as u16,
        height: H as u16,
        encoding,
    };
    let bytes: usize = payloads.iter().map(Vec::len).sum::<usize>() / payloads.len();
    let mut frames = 0u32;
    let mut busy = Duration::ZERO;
    let wall = Instant::now();
    // Payloads are a persistent-stream sequence: they must be decoded in order, so the loop
    // replays the whole sequence only once per decoder; extra rounds use a new decoder.
    'outer: loop {
        let mut dec = Decoders::new(limits);
        for p in payloads {
            let start = Instant::now();
            rt.block_on(async {
                let mut r = WireReader::new(&p[..]);
                dec.decode(&mut r, header, &mut fb).await.unwrap();
            });
            busy += start.elapsed();
            frames += 1;
            let _ = fb.take_dirty();
            if wall.elapsed() > BUDGET {
                break 'outer;
            }
        }
    }
    let per = busy.as_secs_f64() / f64::from(frames);
    println!(
        "{name:<28} {:>7.2} ms/frame  {:>6.1} fps  {:>7.1} MB/s out  (avg {} KiB on wire, {frames} frames)",
        per * 1e3,
        1.0 / per,
        (W * H * 4) as f64 / per / 1e6,
        bytes / 1024,
    );
}

fn main() {
    let mut rng = Rng(42);
    let frames = 8;
    let desktop = desktop_like(&mut rng);
    let photo = image(&mut rng, W, H, Content::Smooth);
    let noise = image(&mut rng, W, H, Content::Noise);

    for (label, img) in [("desktop", &desktop), ("smooth", &photo), ("noise", &noise)] {
        let mut z = Zenc::new();
        let zrle: Vec<Vec<u8>> = (0..frames)
            .map(|_| encode_zrle(&mut z, &mut rng, img, W, H))
            .collect();
        bench(&format!("zrle {label}"), &zrle, ids::ZRLE);
    }
    // Tight basic: copy filter (lossless RGB) and gradient; palette on the few-colour frame.
    for (label, img, filter) in [
        (
            "copy desktop",
            &desktop,
            TightFilter::Copy { explicit: false },
        ),
        ("gradient smooth", &photo, TightFilter::Gradient),
    ] {
        let mut enc = TightEnc::new();
        let payloads: Vec<Vec<u8>> = (0..frames)
            .map(|_| enc.basic(0, 0, filter, img, W, H))
            .collect();
        bench(&format!("tight {label}"), &payloads, ids::TIGHT);
    }
    let palette_img = image(&mut rng, W, H, Content::Palette(8));
    let mut enc = TightEnc::new();
    let payloads: Vec<Vec<u8>> = (0..frames)
        .map(|_| enc.basic(0, 1, TightFilter::Palette, &palette_img, W, H))
        .collect();
    bench("tight palette(8)", &payloads, ids::TIGHT);
    let mut enc = TightEnc::new();
    let fill = vec![enc.fill(0, [10, 20, 30])];
    bench("tight fill", &fill, ids::TIGHT);

    // JPEG: one frame at quality 80 (zune-jpeg), full screen.
    {
        use jpeg_encoder::{ColorType, Encoder};
        let rgb: Vec<u8> = photo.chunks(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
        let mut jpeg = Vec::new();
        Encoder::new(&mut jpeg, 80)
            .encode(&rgb, W as u16, H as u16, ColorType::Rgb)
            .unwrap();
        bench("tight jpeg q80 smooth", &[tight_jpeg(0, &jpeg)], ids::TIGHT);
    }
}
