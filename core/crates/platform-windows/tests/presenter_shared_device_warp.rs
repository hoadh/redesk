//! Several views on one shared device (WARP): no pixel bleed between concurrently rendering
//! views (shared immediate context), idle siblings repaint after another view losing the device,
//! and a resize / DPI change alone re-presents the last canvas. Needs the `test-hooks` feature.
#![cfg(all(windows, feature = "test-hooks"))]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use platform_windows::presenter::{DeviceKind, DevicePool, PresenterConfig, PresenterView};
use redesk_core::session::{FrameSink, PointerUpdate};
use support::{bgra_source, cfg, pattern_bytes, rect, wait_until};

fn solid(w: u32, h: u32, bgra: [u8; 4]) -> Vec<u8> {
    bgra.iter()
        .copied()
        .cycle()
        .take((w * h * 4) as usize)
        .collect()
}

fn capturing_view(pool: &Arc<DevicePool>, config: PresenterConfig) -> Arc<PresenterView> {
    let v = PresenterView::new(pool.clone(), None).unwrap();
    v.hooks().capture_frames(true);
    v.attach_offscreen(config).unwrap();
    v
}

/// H1: every frame of each view contains only that view's own colour, while both views render
/// concurrently on the same device and the same immediate context.
#[test]
fn concurrent_views_on_one_device_never_bleed_into_each_other() {
    const SIZE: u32 = 256;
    let pool = DevicePool::new(DeviceKind::Warp);
    let colours = [[0x20u8, 0x30, 0xE0, 0xFF], [0xE0, 0x90, 0x10, 0xFF]];
    let views = [
        capturing_view(&pool, cfg(SIZE, SIZE)),
        capturing_view(&pool, cfg(SIZE, SIZE)),
    ];
    let data = [solid(SIZE, SIZE, colours[0]), solid(SIZE, SIZE, colours[1])];
    for (v, d) in views.iter().zip(&data) {
        v.set_size(SIZE, SIZE);
        v.update(&[rect(0, 0, SIZE, SIZE)], bgra_source(SIZE, SIZE, d));
    }
    assert!(
        Arc::ptr_eq(&pool.current().unwrap(), &pool.current().unwrap()),
        "both views share one device"
    );

    // Keep both render threads busy: tiny dirty rects change nothing visible but force a pass
    // per vsync tick on each view.
    let stop = Arc::new(AtomicBool::new(false));
    let feeders: Vec<_> = views
        .iter()
        .zip(data.iter().cloned())
        .map(|(v, d)| {
            let (v, stop) = (v.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut k = 0u32;
                while !stop.load(Ordering::Relaxed) {
                    v.update(&[rect(k % 200, k % 200, 8, 8)], bgra_source(SIZE, SIZE, &d));
                    k += 1;
                    std::thread::sleep(Duration::from_millis(1));
                }
            })
        })
        .collect();

    let expect = colours.map(u32::from_le_bytes);
    // Warm-up: frames presented before the canvas arrived are letterbox only; start checking
    // once each view shows its picture.
    assert!(
        wait_until(Duration::from_secs(10), || {
            (0..2).all(|i| {
                views[i]
                    .hooks()
                    .last_frame()
                    .is_some_and(|f| f.pixels.iter().all(|&p| p == expect[i]))
            })
        }),
        "views never showed their canvas"
    );
    let mut last_presents = [0u64; 2];
    let mut checked = [0u32; 2];
    let deadline = Instant::now() + Duration::from_secs(20);
    while checked.iter().any(|&c| c < 150) && Instant::now() < deadline {
        for i in 0..2 {
            let presents = views[i].counters().presents;
            if presents == last_presents[i] {
                continue;
            }
            last_presents[i] = presents;
            let Some(f) = views[i].hooks().last_frame() else {
                continue;
            };
            if let Some(at) = f.pixels.iter().position(|&p| p != expect[i]) {
                stop.store(true, Ordering::Relaxed);
                panic!(
                    "view {i} frame has foreign pixel {:#010x} at index {at} (expected {:#010x}) \
                     after {} checked frames",
                    f.pixels[at], expect[i], checked[i]
                );
            }
            checked[i] += 1;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    stop.store(true, Ordering::Relaxed);
    for f in feeders {
        f.join().unwrap();
    }
    assert!(
        checked.iter().all(|&c| c >= 150),
        "not enough frames were checked: {checked:?}"
    );
}

/// M1: view A loses the device; the idle sibling B is rebuilt on the new device right away and
/// shows its picture again (no wait for the next remote update).
#[test]
fn an_idle_view_repaints_after_a_siblings_device_loss() {
    let pool = DevicePool::new(DeviceKind::Warp);
    let a = capturing_view(&pool, cfg(64, 48));
    let b = capturing_view(&pool, cfg(64, 48));
    let data = pattern_bytes(32, 24);
    for v in [&a, &b] {
        v.set_size(32, 24);
        v.update(&[rect(0, 0, 32, 24)], bgra_source(32, 24, &data));
    }
    assert!(wait_until(Duration::from_secs(10), || {
        a.counters().presents >= 1 && b.hooks().last_frame().is_some()
    }));
    // Let B go fully idle, then forget its picture so a later one must be a fresh present.
    std::thread::sleep(Duration::from_millis(100));
    b.hooks().clear_last_frame();
    let t0 = Instant::now();
    a.hooks().inject_device_loss();
    a.pointer(PointerUpdate::Default);
    let first = u32::from_le_bytes(data[0..4].try_into().unwrap());
    assert!(
        wait_until(Duration::from_secs(5), || {
            b.hooks().last_frame().is_some_and(|f| f.pixels[0] == first)
        }),
        "idle view stayed blank after the sibling lost the device: {:?}",
        b.counters()
    );
    assert!(
        t0.elapsed() < Duration::from_secs(1),
        "back on screen after {:?}",
        t0.elapsed()
    );
    assert_eq!(b.counters().device_recoveries, 1);
}

/// A resize or DPI change alone (no new remote frame) must re-present the last canvas at the new
/// size, otherwise the view shows a stale / cleared picture.
#[test]
fn resize_and_dpi_change_re_present_the_last_canvas() {
    let pool = DevicePool::new(DeviceKind::Warp);
    let v = capturing_view(&pool, cfg(64, 48));
    v.set_size(32, 24);
    let data = pattern_bytes(32, 24);
    v.update(&[rect(0, 0, 32, 24)], bgra_source(32, 24, &data));
    assert!(wait_until(Duration::from_secs(10), || v
        .hooks()
        .last_frame()
        .is_some_and(|f| (f.width, f.height) == (64, 48))));

    // Exact integer upscales so every pixel is predictable (point sampling).
    for (scale, (w, h), dpi) in [
        (3usize, (96u32, 72u32), 1.0f32),
        (2, (64, 48), 1.0),
        (2, (64, 48), 1.5),
    ] {
        v.hooks().clear_last_frame();
        v.resize(PresenterConfig {
            width: w,
            height: h,
            scale_x: dpi,
            scale_y: dpi,
        })
        .unwrap();
        let ok = wait_until(Duration::from_secs(5), || {
            v.hooks().last_frame().is_some_and(|f| {
                (f.width, f.height) == (w, h)
                    && (0..h as usize).all(|y| {
                        (0..w as usize).all(|x| {
                            let i = ((y / scale) * 32 + x / scale) * 4;
                            f.pixels[y * w as usize + x]
                                == u32::from_le_bytes(data[i..i + 4].try_into().unwrap())
                        })
                    })
            })
        });
        assert!(
            ok,
            "no re-present with the canvas after resize to {w}x{h} @ {dpi}: {:?}",
            v.counters()
        );
    }
}
