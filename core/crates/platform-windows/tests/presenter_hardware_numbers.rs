//! Observational hardening numbers on the real GPU (ADR 0003). Ignored by default; run with
//! `cargo test -p platform-windows --all-features --release --test presenter_hardware_numbers
//! -- --ignored --nocapture --test-threads=1`.
//!
//! Method (honest limits): a real `SwapChainPanel` needs a WinUI app, so these use the
//! production render path on an *unbound* composition swapchain of the hardware device. Present
//! cadence is therefore not vsync-paced by a compositor; "on time" below means: at each 33.3 ms
//! tick of a synthetic 30 fps producer, did the render thread complete a present before the next
//! tick. Compositor-side pacing is covered by the G1 run in the app (DXGI frame statistics).
#![cfg(all(windows, feature = "test-hooks"))]

mod support;

use std::time::{Duration, Instant};

use platform_windows::presenter::{DevicePool, PresenterConfig, PresenterView};
use redesk_core::session::FrameSink;
use support::{bgra_source, cfg, rect, wait_until};

fn view(config: PresenterConfig) -> std::sync::Arc<PresenterView> {
    let v = PresenterView::new(DevicePool::global_hardware(), None).unwrap();
    v.attach_offscreen(config).unwrap();
    v
}

#[test]
#[ignore = "hardware numbers; run manually"]
fn numbers_4k30_dirty_updates() {
    let (w, h) = (3840u32, 2160u32);
    for (label, r) in [
        ("1080p-region", rect(0, 0, 1920, 1080)),
        ("full 4K frame", rect(0, 0, w, h)),
        ("small 256x256", rect(100, 100, 256, 256)),
    ] {
        let v = view(cfg(w, h));
        v.set_size(w, h);
        let mut data = vec![0u8; (w * h * 4) as usize];
        assert!(wait_until(Duration::from_secs(10), || v
            .counters()
            .presents
            >= 1));
        let tick = Duration::from_micros(33_333);
        let start = Instant::now();
        let (mut on_time, mut ticks, mut last) = (0u32, 0u32, v.counters().presents);
        while start.elapsed() < Duration::from_secs(10) {
            let t0 = Instant::now();
            data[(ticks as usize % 4096) * 4] = ticks as u8; // change something
            v.update(&[r], bgra_source(w, h, &data));
            let produce = t0.elapsed();
            let next = start + tick * (ticks + 1);
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
            let now = v.counters().presents;
            on_time += u32::from(now > last);
            last = now;
            ticks += 1;
            if ticks == 1 {
                eprintln!("[{label}] first produce (CPU copy) {produce:?}");
            }
        }
        let c = v.counters();
        let s = v.stats();
        eprintln!(
            "[{label}] on-time {on_time}/{ticks} = {:.1}%  presents {}  uploaded {:.1} MB  cpu/frame avg {} us max {} us  adapter {}",
            f64::from(on_time) * 100.0 / f64::from(ticks),
            c.presents,
            c.uploaded_bytes as f64 / 1e6,
            s.cpu_frame_avg_us,
            s.cpu_frame_max_us,
            s.adapter_name
        );
    }
}

#[test]
#[ignore = "hardware numbers; run manually"]
fn numbers_resize_dpi_and_attach_cycles() {
    let v = view(cfg(1280, 720));
    v.set_size(1280, 720);
    let data = vec![0x80u8; 1280 * 720 * 4];
    v.update(&[rect(0, 0, 1280, 720)], bgra_source(1280, 720, &data));
    let t0 = Instant::now();
    let scales = [1.0f32, 1.25, 1.5, 1.75, 2.0, 2.5];
    for i in 0..100u32 {
        let s = scales[i as usize % scales.len()];
        let c = PresenterConfig {
            width: 400 + (i * 37) % 1600,
            height: 300 + (i * 53) % 900,
            scale_x: s,
            scale_y: s,
        };
        v.resize(c).unwrap();
        std::thread::sleep(Duration::from_millis(5));
    }
    // A resize alone re-presents the last canvas. Sample the counter *before* the last resize:
    // sampling after it races with the present that resize triggers.
    let p = v.counters().presents;
    v.resize(PresenterConfig {
        width: 1000,
        height: 700,
        scale_x: 1.0,
        scale_y: 1.0,
    })
    .unwrap();
    assert!(
        wait_until(Duration::from_secs(5), || v.counters().presents > p),
        "no present after the last resize: {:?} {:?}",
        v.status(),
        v.counters()
    );
    eprintln!(
        "100 resizes+DPI changes in {:?}, status {:?}, presents {}",
        t0.elapsed(),
        v.status(),
        v.counters().presents
    );

    let mut times = Vec::new();
    for _ in 0..100 {
        let t = Instant::now();
        v.detach_on_ui_thread().unwrap();
        v.attach_offscreen(cfg(1280, 720)).unwrap();
        times.push(t.elapsed());
    }
    let total: Duration = times.iter().sum();
    eprintln!(
        "100x detach+attach: avg {:?} max {:?}; quiesce forced {}",
        total / 100,
        times.iter().max().unwrap(),
        v.counters().quiesce_forced
    );
}

#[test]
#[ignore = "hardware numbers; run manually"]
fn numbers_forced_device_loss_recovery() {
    let v = view(cfg(1920, 1080));
    v.set_size(1920, 1080);
    let data = vec![0x40u8; 1920 * 1080 * 4];
    v.update(&[rect(0, 0, 1920, 1080)], bgra_source(1920, 1080, &data));
    assert!(wait_until(Duration::from_secs(10), || v
        .counters()
        .presents
        >= 1));
    for round in 1..=5u64 {
        let p = v.counters().presents;
        let t0 = Instant::now();
        v.hooks().inject_device_loss();
        v.set_pointer_position(round as i32, 1);
        assert!(wait_until(Duration::from_secs(5), || v.counters().presents
            > p
            && v.counters().device_recoveries == round));
        eprintln!(
            "device-loss round {round}: back on screen after {:?} (internal rebuild {} ms)",
            t0.elapsed(),
            v.counters().last_recovery_ms
        );
    }
}
