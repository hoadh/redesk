//! Scaling goldens on WARP: renders known patterns through the real shaders into an offscreen
//! texture, reads them back and compares with a CPU reference (<= 1 LSB per channel).
//! Goldens are computed programmatically; there are no binary blobs.
#![cfg(windows)]

use std::sync::Arc;

use platform_windows::presenter::{
    CanvasTexture, CursorDraw, DrawInput, Layout, Renderer, Sampling, ScaleMode, SharedDevice,
    compute_layout, create_warp_device, immutable_texture, read_back_bgra,
};
use redesk_core::session::Rect;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

const LETTERBOX: [f32; 4] = [0.2, 0.4, 0.6, 1.0]; // 51, 102, 153 exactly

fn pack(a: u32, r: u32, g: u32, b: u32) -> u32 {
    (a << 24) | (r << 16) | (g << 8) | b
}

fn pattern(w: u32, h: u32) -> Vec<u32> {
    let mut v = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            v.push(pack(
                255,
                (x * y) & 255,
                (x * 5 + y * 53) & 255,
                (x * 37 + y * 11) & 255,
            ));
        }
    }
    v
}

fn bytes(p: &[u32]) -> Vec<u8> {
    p.iter().flat_map(|px| px.to_le_bytes()).collect()
}

fn render_target(dev: &SharedDevice, w: u32, h: u32) -> ID3D11Texture2D {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut tex = None;
    // SAFETY: valid descriptor and out-pointer.
    unsafe {
        dev.device
            .CreateTexture2D(&desc, None, Some(&mut tex))
            .unwrap()
    };
    tex.unwrap()
}

struct Fixture {
    dev: Arc<SharedDevice>,
    renderer: Renderer,
}

impl Fixture {
    fn new() -> Self {
        let dev = create_warp_device().unwrap();
        Self {
            renderer: Renderer::new(dev.clone()).unwrap(),
            dev,
        }
    }

    fn canvas(&self, w: u32, h: u32, px: &[u32]) -> CanvasTexture {
        let c = CanvasTexture::new(&self.dev, w, h).unwrap();
        let full = Rect {
            x: 0,
            y: 0,
            width: w,
            height: h,
        };
        c.upload(&self.dev, &full, &bytes(px)).unwrap();
        c
    }

    fn render(
        &self,
        canvas: &CanvasTexture,
        layout: Option<Layout>,
        view: (u32, u32),
        cursor: Option<CursorDraw<'_>>,
    ) -> Vec<u32> {
        let rt = render_target(&self.dev, view.0, view.1);
        self.renderer
            .draw(
                &rt,
                &DrawInput {
                    canvas: Some(canvas),
                    layout,
                    letterbox: LETTERBOX,
                    cursor,
                },
            )
            .unwrap();
        read_back_bgra(&self.dev, &rt).unwrap()
    }
}

fn channels(p: u32) -> [i32; 4] {
    [
        (p >> 24) as i32 & 255,
        (p >> 16) as i32 & 255,
        (p >> 8) as i32 & 255,
        p as i32 & 255,
    ]
}

fn assert_close(actual: &[u32], expected: &[u32], view: (u32, u32), tol: i32, what: &str) {
    assert_eq!(actual.len(), expected.len(), "{what}: size");
    for (i, (a, e)) in actual.iter().zip(expected).enumerate() {
        let (ca, ce) = (channels(*a), channels(*e));
        let worst = (0..4).map(|k| (ca[k] - ce[k]).abs()).max().unwrap();
        assert!(
            worst <= tol,
            "{what}: pixel ({}, {}) is {a:#010x}, expected {e:#010x} (tolerance {tol})",
            i as u32 % view.0,
            i as u32 / view.0
        );
    }
}

fn letterbox_px() -> u32 {
    pack(255, 51, 102, 153)
}

/// CPU model of the shader path (point = floor, linear = bilinear around texel centers).
fn reference(layout: &Layout, src: &[u32], view: (u32, u32)) -> Vec<u32> {
    let (rw, rh) = layout.remote;
    let [l, t, r, b] = layout.dest;
    let texel = |x: i64, y: i64| {
        let (x, y) = (x.clamp(0, rw as i64 - 1), y.clamp(0, rh as i64 - 1));
        channels(src[y as usize * rw as usize + x as usize])
    };
    let mut out = Vec::new();
    for y in 0..view.1 {
        for x in 0..view.0 {
            let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
            if !(cx >= l && cx < r && cy >= t && cy < b) {
                out.push(letterbox_px());
                continue;
            }
            let u = layout.uv[0] + (cx - l) / (r - l) * (layout.uv[2] - layout.uv[0]);
            let v = layout.uv[1] + (cy - t) / (b - t) * (layout.uv[3] - layout.uv[1]);
            let (tx, ty) = (f64::from(u) * f64::from(rw), f64::from(v) * f64::from(rh));
            let px = match layout.sampling {
                Sampling::Point => texel(tx.floor() as i64, ty.floor() as i64),
                Sampling::Linear => {
                    let (fx, fy) = (tx - 0.5, ty - 0.5);
                    let (x0, y0) = (fx.floor(), fy.floor());
                    let (wx, wy) = (fx - x0, fy - y0);
                    let (x0, y0) = (x0 as i64, y0 as i64);
                    let mut c = [0i32; 4];
                    for (k, slot) in c.iter_mut().enumerate() {
                        let f = |dx, dy| f64::from(texel(x0 + dx, y0 + dy)[k]);
                        let top = f(0, 0) * (1.0 - wx) + f(1, 0) * wx;
                        let bot = f(0, 1) * (1.0 - wx) + f(1, 1) * wx;
                        *slot = (top * (1.0 - wy) + bot * wy).round() as i32;
                    }
                    c
                }
            };
            out.push(pack(px[0] as u32, px[1] as u32, px[2] as u32, px[3] as u32));
        }
    }
    out
}

fn check(mode: ScaleMode, remote: (u32, u32), view: (u32, u32), tol: i32, what: &str) -> Layout {
    let fx = Fixture::new();
    let src = pattern(remote.0, remote.1);
    let canvas = fx.canvas(remote.0, remote.1, &src);
    let layout = compute_layout(mode, remote, view).unwrap();
    let actual = fx.render(&canvas, Some(layout), view, None);
    assert_close(&actual, &reference(&layout, &src, view), view, tol, what);
    layout
}

#[test]
fn fit_integer_upscale_is_pixel_exact_with_letterbox() {
    let l = check(ScaleMode::Fit, (40, 30), (80, 80), 0, "fit 2x");
    assert_eq!(l.sampling, Sampling::Point);
    assert_eq!(l.dest, [0.0, 10.0, 80.0, 70.0]);
}

#[test]
fn fit_exact_half_downscale_matches_bilinear_within_one_lsb() {
    let l = check(ScaleMode::Fit, (64, 64), (32, 32), 1, "fit 0.5x");
    assert_eq!(l.sampling, Sampling::Linear);
}

#[test]
fn fit_fractional_scale_stays_close_to_reference() {
    // Fractional scale: geometry is exact, the interior is bilinear (fixed-point weights).
    check(ScaleMode::Fit, (40, 30), (100, 50), 2, "fit fractional");
}

#[test]
fn actual_size_pan_and_centering_are_pixel_exact() {
    let m = |pan_x, pan_y| ScaleMode::ActualSize { pan_x, pan_y };
    check(m(30, 20), (200, 100), (64, 48), 0, "pan");
    check(m(9999, -9), (200, 100), (64, 48), 0, "pan clamped");
    check(m(0, 0), (20, 10), (64, 48), 0, "centered");
}

#[test]
fn remote_resize_is_one_to_one() {
    check(ScaleMode::RemoteResize, (64, 48), (64, 48), 0, "identity");
    check(ScaleMode::RemoteResize, (64, 48), (32, 40), 0, "cropped");
    check(
        ScaleMode::RemoteResize,
        (32, 24),
        (64, 48),
        0,
        "smaller remote",
    );
}

#[test]
fn software_cursor_blends_premultiplied_and_is_clipped_to_the_canvas() {
    let fx = Fixture::new();
    let (remote, view) = ((64, 48), (80, 48)); // letterbox column on the right
    let src = pattern(remote.0, remote.1);
    let canvas = fx.canvas(remote.0, remote.1, &src);
    let mode = ScaleMode::ActualSize { pan_x: 0, pan_y: 0 };
    let layout = compute_layout(mode, remote, view).unwrap();
    // 4x4 half-transparent premultiplied red (BGRA bytes: B=0 G=0 R=100 A=128).
    let cur: Vec<u8> = (0..16).flat_map(|_| [0u8, 0, 100, 128]).collect();
    let srv = immutable_texture(&fx.dev, 4, 4, &cur).unwrap();
    // Half over the canvas edge, half over the letterbox column.
    let edge = layout.dest[2];
    let rect = [edge - 2.0, 9.0, edge + 2.0, 13.0];
    let actual = fx.render(
        &canvas,
        Some(layout),
        view,
        Some(CursorDraw { srv: &srv, rect }),
    );
    let mut expected = reference(&layout, &src, view);
    for y in 9..13u32 {
        for x in (edge as u32 - 2)..edge as u32 {
            let i = (y * view.0 + x) as usize;
            let d = channels(expected[i]);
            let blend = |s: i32, d: i32| (s as f32 + d as f32 * 127.0 / 255.0).round() as u32;
            expected[i] = pack(
                blend(128, d[0]),
                blend(100, d[1]),
                blend(0, d[2]),
                blend(0, d[3]),
            );
        }
    }
    assert_close(&actual, &expected, view, 1, "cursor");
    let outside = actual[(10 * view.0 + edge as u32 + 1) as usize];
    assert_eq!(
        outside,
        letterbox_px(),
        "cursor must be clipped to the canvas"
    );
}

#[test]
fn missing_layout_draws_only_the_letterbox() {
    let fx = Fixture::new();
    let canvas = fx.canvas(4, 4, &pattern(4, 4));
    let out = fx.render(&canvas, None, (8, 8), None);
    assert!(out.iter().all(|p| *p == letterbox_px()));
}
