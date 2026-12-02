//! View lifecycle on WARP: attach / detach / resize / update / device loss / render panics, with
//! a fake `SwapChainPanel` and a fake UI thread. Needs the `test-hooks` feature.
#![cfg(all(windows, feature = "test-hooks"))]

mod support;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use platform_windows::presenter::{
    DeviceKind, DevicePool, FakePanel, PresenterConfig, PresenterView, ViewStatus,
};
use redesk_core::session::{FrameSink, PointerUpdate, Rect};
use support::{FakeUi, bgra_source, cfg, pattern_bytes, rect, wait_until};

fn warp_pool() -> Arc<DevicePool> {
    DevicePool::new(DeviceKind::Warp)
}

fn offscreen_view(config: PresenterConfig) -> Arc<PresenterView> {
    let view = PresenterView::new(warp_pool(), None).unwrap();
    view.attach_offscreen(config).unwrap();
    view
}

#[test]
fn frames_flow_from_the_sink_to_the_back_buffer() {
    let view = offscreen_view(cfg(64, 48));
    view.hooks().capture_frames(true);
    view.set_size(32, 24);
    let data = pattern_bytes(32, 24);
    view.update(&[rect(0, 0, 32, 24)], bgra_source(32, 24, &data));
    // Fit 32x24 into 64x48 is an exact 2x point-sampled upscale.
    let ok = wait_until(Duration::from_secs(10), || {
        view.hooks().last_frame().is_some_and(|f| {
            (f.width, f.height) == (64, 48)
                && (0..48).all(|y| {
                    (0..64).all(|x| {
                        let i = ((y / 2) * 32 + x / 2) * 4;
                        f.pixels[y * 64 + x]
                            == u32::from_le_bytes(data[i..i + 4].try_into().unwrap())
                    })
                })
        })
    });
    assert!(ok, "frame never matched: {:?}", view.counters());
}

#[test]
fn updates_between_presents_coalesce() {
    let view = offscreen_view(cfg(64, 48));
    view.set_size(64, 48);
    let data = pattern_bytes(64, 48);
    assert!(wait_until(Duration::from_secs(10), || view
        .counters()
        .presents
        >= 1));
    // Deterministic pause: pause, wake the loop once so it reaches the pause point, and wait
    // until it reports standing still. From then on no pass can start or be in flight.
    view.hooks().pause_render(true);
    view.set_pointer_position(0, 0);
    assert!(
        view.hooks().wait_parked(Duration::from_secs(10)),
        "render loop never parked"
    );
    let before = view.counters();
    for k in 0..100 {
        view.update(&[rect(k % 60, k % 40, 4, 4)], bgra_source(64, 48, &data));
    }
    let mid = view.counters();
    assert_eq!(mid.updates_accepted - before.updates_accepted, 100);
    assert_eq!(
        mid.presents, before.presents,
        "paused render must not present"
    );
    view.hooks().pause_render(false);
    assert!(wait_until(Duration::from_secs(10), || view
        .counters()
        .presents
        > before.presents));
    // The first pass after the resume takes everything accumulated while paused: exactly one
    // present and one coalesced upload batch (nothing else wakes the loop, so no second pass).
    let after = view.counters();
    assert_eq!(
        after.presents - before.presents,
        1,
        "100 updates must coalesce into one present"
    );
    assert!(
        after.uploads - before.uploads <= 16,
        "uploads are coalesced per present: {}",
        after.uploads - before.uploads
    );
}

#[test]
fn malformed_input_is_rejected_and_never_fatal() {
    let view = offscreen_view(cfg(64, 48));
    view.set_size(16, 16);
    let data = pattern_bytes(16, 16);
    view.update(
        &[
            rect(u32::MAX, u32::MAX, u32::MAX, u32::MAX),
            rect(0, 0, 0, 0),
            rect(100, 100, 5, 5),
        ],
        bgra_source(16, 16, &data),
    );
    view.update(&[rect(0, 0, 16, 16)], bgra_source(16, 16, &data[..10]));
    view.update(&[rect(0, 0, 16, 16)], bgra_source(9999, 9999, &data));
    view.set_size(0, 0);
    view.set_size(u32::MAX, 5);
    view.pointer(PointerUpdate::Bitmap {
        width: 4,
        height: 4,
        hot_x: 0,
        hot_y: 0,
        bgra: vec![0u8; 3].into(),
    });
    let c = view.counters();
    assert_eq!(c.rects_rejected, 3 + 1 + 1);
    assert_eq!(c.updates_accepted, 0);
    view.update(&[rect(0, 0, 16, 16)], bgra_source(16, 16, &data));
    assert!(wait_until(Duration::from_secs(10), || view
        .counters()
        .presents
        >= 1));
    assert_eq!(view.status(), ViewStatus::Running);
}

#[test]
fn render_panic_restarts_once_then_the_view_fails_but_the_sink_survives() {
    let view = offscreen_view(cfg(64, 48));
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    view.set_status_callback(Some(Arc::new(move |s| seen2.lock().unwrap().push(s))));
    view.set_size(8, 8);
    let data = pattern_bytes(8, 8);
    let touch = |v: &PresenterView| v.update(&[rect(0, 0, 8, 8)], bgra_source(8, 8, &data));
    assert!(wait_until(Duration::from_secs(10), || view
        .counters()
        .presents
        >= 1));

    // One panic: restart, keep rendering.
    view.hooks().inject_render_panics(1);
    touch(&view);
    assert!(wait_until(Duration::from_secs(10), || view
        .counters()
        .render_restarts
        == 1));
    let p = view.counters().presents;
    touch(&view);
    assert!(wait_until(Duration::from_secs(10), || view
        .counters()
        .presents
        > p));
    assert_eq!(view.status(), ViewStatus::Running);

    // Panics again: restart budget is spent, the view fails.
    view.hooks().inject_render_panics(10);
    touch(&view);
    assert!(wait_until(Duration::from_secs(10), || matches!(
        view.status(),
        ViewStatus::Failed(_)
    )));
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .any(|s| matches!(s, ViewStatus::Failed(_)))
    );
    assert!(seen.lock().unwrap().contains(&ViewStatus::Recovering));

    // The session side keeps working against the failed view; a new attach recovers it.
    for _ in 0..50 {
        touch(&view);
    }
    view.hooks().inject_render_panics(0);
    view.attach_offscreen(cfg(64, 48)).unwrap();
    assert!(wait_until(Duration::from_secs(10), || view.status()
        == ViewStatus::Running));
    let p = view.counters().presents;
    touch(&view);
    assert!(wait_until(Duration::from_secs(10), || view
        .counters()
        .presents
        > p));
}

#[test]
fn device_loss_recovers_within_a_second_and_restores_the_picture() {
    let view = offscreen_view(cfg(64, 48));
    view.hooks().capture_frames(true);
    view.set_size(32, 24);
    let data = pattern_bytes(32, 24);
    view.update(&[rect(0, 0, 32, 24)], bgra_source(32, 24, &data));
    assert!(wait_until(Duration::from_secs(10), || view
        .counters()
        .presents
        >= 1));
    for round in 1..=3u64 {
        let p = view.counters().presents;
        let t0 = Instant::now();
        view.hooks().inject_device_loss();
        view.pointer(PointerUpdate::Default); // wake the render thread
        assert!(wait_until(Duration::from_secs(5), || view
            .counters()
            .device_recoveries
            == round));
        assert!(wait_until(Duration::from_secs(5), || view
            .counters()
            .presents
            > p));
        let total = t0.elapsed();
        assert!(
            total < Duration::from_secs(1),
            "round {round}: back after {total:?}"
        );
        assert_eq!(view.status(), ViewStatus::Running);
    }
    let f = view.hooks().last_frame().unwrap();
    assert_eq!(
        f.pixels[0],
        u32::from_le_bytes(data[0..4].try_into().unwrap()),
        "canvas re-uploaded"
    );
}

#[test]
fn adapter_change_rebuilds_every_view_on_a_new_device() {
    let pool = warp_pool();
    let a = PresenterView::new(pool.clone(), None).unwrap();
    let b = PresenterView::new(pool.clone(), None).unwrap();
    a.attach_offscreen(cfg(32, 32)).unwrap();
    b.attach_offscreen(cfg(32, 32)).unwrap();
    let old = pool.current().unwrap();
    pool.on_adapter_changed();
    assert!(wait_until(Duration::from_secs(5), || {
        a.counters().device_recoveries == 1 && b.counters().device_recoveries == 1
    }));
    assert!(!Arc::ptr_eq(&old, &pool.current().unwrap()));
    assert_eq!(a.status(), ViewStatus::Running);
}

#[test]
fn detach_clears_the_panel_on_the_ui_thread_after_quiesce() {
    let ui = FakeUi::start();
    let panel = FakePanel::new();
    let view = PresenterView::new(warp_pool(), Some(ui.clone())).unwrap();
    ui.attach(&view, &panel, cfg(64, 48));
    assert!(panel.state.shown.load(Ordering::SeqCst));
    view.set_size(8, 8);
    let data = pattern_bytes(8, 8);
    view.update(&[rect(0, 0, 8, 8)], bgra_source(8, 8, &data));
    assert!(wait_until(Duration::from_secs(10), || view
        .counters()
        .presents
        >= 1));
    // Wrong thread: refused, nothing changes.
    assert!(view.detach_on_ui_thread().is_err());
    assert!(panel.state.shown.load(Ordering::SeqCst));
    ui.detach(&view);
    assert!(!panel.state.shown.load(Ordering::SeqCst));
    let presents = view.counters().presents;
    view.update(&[rect(0, 0, 8, 8)], bgra_source(8, 8, &data));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        view.counters().presents,
        presents,
        "no present after detach"
    );
    assert_eq!(view.status(), ViewStatus::Detached);
    ui.assert_only_ui_thread_touched(&panel);
    // Re-attach (tab moved back): new epoch, renders again.
    let epoch = view.counters().epoch;
    ui.attach(&view, &panel, cfg(64, 48));
    assert!(view.counters().epoch > epoch);
    assert!(wait_until(Duration::from_secs(10), || view
        .counters()
        .presents
        > presents));
    ui.detach(&view);
}

#[test]
fn dropping_an_attached_view_off_the_ui_thread_still_clears_the_panel() {
    // ADR 0003 gap M4.
    let ui = FakeUi::start();
    let panel = FakePanel::new();
    let view = PresenterView::new(warp_pool(), Some(ui.clone())).unwrap();
    ui.attach(&view, &panel, cfg(32, 32));
    assert!(panel.state.shown.load(Ordering::SeqCst));
    drop(view); // this test thread is not the UI thread
    assert!(wait_until(Duration::from_secs(5), || !panel
        .state
        .shown
        .load(Ordering::SeqCst)));
    assert_eq!(panel.state.clear_calls.load(Ordering::SeqCst), 1);
    ui.assert_only_ui_thread_touched(&panel);
}

#[test]
fn dropping_without_a_dispatcher_does_not_hang_or_touch_the_panel_off_thread() {
    let ui = FakeUi::start();
    let panel = FakePanel::new();
    let view = PresenterView::new(warp_pool(), None).unwrap();
    ui.attach(&view, &panel, cfg(32, 32));
    drop(view); // documented limit: the panel keeps the frame, but nothing blocks or crashes
    assert!(panel.state.shown.load(Ordering::SeqCst));
    ui.assert_only_ui_thread_touched(&panel);
}

#[test]
fn a_late_clear_cannot_blank_a_newer_attachment_of_the_same_panel() {
    let ui = FakeUi::start();
    let panel = FakePanel::new();
    let old = PresenterView::new(warp_pool(), Some(ui.clone())).unwrap();
    let newer = PresenterView::new(warp_pool(), Some(ui.clone())).unwrap();
    ui.attach(&old, &panel, cfg(32, 32));
    ui.attach(&newer, &panel, cfg(32, 32)); // takes the panel over
    drop(old); // posts a clear that must now be a no-op
    ui.run(|| {}); // flush the queue
    assert!(
        panel.state.shown.load(Ordering::SeqCst),
        "newer view was blanked"
    );
    ui.detach(&newer);
    assert!(!panel.state.shown.load(Ordering::SeqCst));
}

#[test]
fn device_loss_rebinds_the_panel_through_the_ui_thread() {
    let ui = FakeUi::start();
    let panel = FakePanel::new();
    let view = PresenterView::new(warp_pool(), Some(ui.clone())).unwrap();
    ui.attach(&view, &panel, cfg(32, 32));
    view.set_size(8, 8);
    let calls = panel.state.set_calls.load(Ordering::SeqCst);
    view.hooks().inject_device_loss();
    view.pointer(PointerUpdate::Default);
    assert!(wait_until(Duration::from_secs(5), || view
        .counters()
        .device_recoveries
        == 1));
    assert!(
        panel.state.set_calls.load(Ordering::SeqCst) > calls,
        "new swapchain was not bound"
    );
    assert!(panel.state.shown.load(Ordering::SeqCst));
    ui.assert_only_ui_thread_touched(&panel);
    ui.detach(&view);
}

#[test]
fn panel_device_loss_without_dispatcher_fails_the_view_cleanly() {
    let ui = FakeUi::start();
    let panel = FakePanel::new();
    let view = PresenterView::new(warp_pool(), None).unwrap();
    ui.attach(&view, &panel, cfg(32, 32));
    view.hooks().inject_device_loss();
    view.pointer(PointerUpdate::Default);
    assert!(wait_until(Duration::from_secs(5), || matches!(
        view.status(),
        ViewStatus::Failed(_)
    )));
    ui.detach(&view);
}

/// 1,000 seeded random operations: no crash, no deadlock, no present after a completed detach,
/// no forced quiesce, the panel only ever touched on the UI thread, and the view ends healthy.
#[test]
fn lifecycle_fuzz_1000_ops() {
    let ui = FakeUi::start();
    let panel = FakePanel::new();
    let view = PresenterView::new(warp_pool(), Some(ui.clone())).unwrap();
    let data = pattern_bytes(48, 32);
    let mut rng = support::Rng::new(0x5EED_1234_ABCD_0001);
    let mut attached = false;
    let mut frozen_presents: Option<u64> = None;
    let mut counts = [0u32; 8];
    for step in 0..1000 {
        let op = rng.below(8) as usize;
        counts[op] += 1;
        match op {
            0 => {
                ui.attach(
                    &view,
                    &panel,
                    cfg(32 + rng.below(64) as u32, 24 + rng.below(48) as u32),
                );
                attached = true;
                frozen_presents = None;
            }
            1 => {
                ui.detach(&view);
                attached = false;
                assert!(
                    !panel.state.shown.load(Ordering::SeqCst),
                    "step {step}: panel still shows a swapchain"
                );
                frozen_presents = Some(view.counters().presents);
            }
            2 => {
                let _ = view.resize(cfg(1 + rng.below(200) as u32, 1 + rng.below(150) as u32));
            }
            3 => view.set_size(1 + rng.below(64) as u32, 1 + rng.below(48) as u32),
            4 => {
                let (x, y, w, h) = (
                    rng.below(70) as u32,
                    rng.below(50) as u32,
                    rng.below(60) as u32,
                    rng.below(40) as u32,
                );
                let (sw, sh) = (48, 32);
                view.update(
                    &[Rect {
                        x,
                        y,
                        width: w,
                        height: h,
                    }],
                    bgra_source(sw, sh, &data),
                );
            }
            5 => view.set_pointer_position(rng.below(100) as i32 - 20, rng.below(80) as i32 - 20),
            6 if attached => {
                view.hooks().inject_device_loss();
                view.set_pointer_position(1, 1);
            }
            _ => std::thread::sleep(Duration::from_millis(rng.below(6))),
        }
        if let Some(p) = frozen_presents {
            assert_eq!(
                view.counters().presents,
                p,
                "step {step}: present after detach"
            );
        }
    }
    if !attached {
        ui.attach(&view, &panel, cfg(64, 48));
    }
    // A fuzzed device loss may have raced a detach or a recovery; the view must still be usable.
    view.set_size(48, 32);
    view.update(&[rect(0, 0, 48, 32)], bgra_source(48, 32, &data));
    let p = view.counters().presents;
    assert!(
        wait_until(Duration::from_secs(10), || view.counters().presents > p),
        "view stalled after fuzz: {:?} {:?} {counts:?}",
        view.status(),
        view.counters()
    );
    let c = view.counters();
    assert_eq!(c.quiesce_forced, 0, "{c:?}");
    assert!(
        !matches!(view.status(), ViewStatus::Failed(_)),
        "{:?}",
        view.status()
    );
    ui.detach(&view);
    assert!(!panel.state.shown.load(Ordering::SeqCst));
    ui.assert_only_ui_thread_touched(&panel);
    eprintln!("fuzz ops {counts:?}; counters {c:?}");
}
