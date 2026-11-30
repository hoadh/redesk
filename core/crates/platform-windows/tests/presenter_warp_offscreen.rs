//! WARP offscreen presenter test: runs on GPU-less CI. Verifies the full-frame upload path
//! pixel-exactly and that the render thread presents frames and stops cleanly.
#![cfg(windows)]

use std::time::{Duration, Instant};

use platform_windows::presenter::{
    BAR_COLOR, BAR_WIDTH, Presenter, PresenterConfig, RenderState, TestPattern, create_warp_device,
};

fn config(width: u32, height: u32) -> PresenterConfig {
    PresenterConfig {
        width,
        height,
        scale_x: 1.0,
        scale_y: 1.0,
    }
}

#[test]
fn uploaded_frame_matches_test_pattern() {
    let presenter = Presenter::create(create_warp_device().unwrap(), config(320, 180)).unwrap();
    let mut expected = TestPattern::new(320, 180);
    for index in [0_u64, 7, 39] {
        let pixels = presenter.render_and_read_back(index).unwrap();
        assert_eq!(pixels.len(), 320 * 180);
        assert_eq!(pixels, expected.render(index), "frame {index} differs");
        let bar_x = expected.bar_x(index) as usize;
        assert_eq!(pixels[bar_x], BAR_COLOR);
        assert_eq!(
            pixels[(bar_x + BAR_WIDTH as usize) % 320],
            TestPattern::background_pixel(((bar_x + BAR_WIDTH as usize) % 320) as u32, 0, 320, 180)
        );
    }
}

#[test]
fn render_thread_presents_and_stops() {
    let presenter = Presenter::create(create_warp_device().unwrap(), config(1920, 1080)).unwrap();
    presenter.start(16).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while presenter.stats().frames_rendered < 30 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    presenter.resize(config(1280, 720)).unwrap();
    let after_resize = presenter.stats().frames_rendered + 5;
    while presenter.stats().frames_rendered < after_resize && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    presenter.stop();
    let stats = presenter.stats();
    assert_eq!(stats.state, RenderState::Stopped, "{stats:?}");
    assert!(stats.frames_rendered >= 35, "{stats:?}");
    assert_eq!((stats.width, stats.height), (1280, 720));
    assert!(stats.last_error.is_none(), "{stats:?}");
    presenter.detach().unwrap(); // unbound presenter: detach is a stop no-op
}

#[test]
fn rejects_invalid_sizes_and_null_panel() {
    let dev = create_warp_device().unwrap();
    assert!(Presenter::create(dev.clone(), config(0, 100)).is_err());
    assert!(
        Presenter::create(
            dev,
            PresenterConfig {
                scale_x: f32::NAN,
                ..config(10, 10)
            }
        )
        .is_err()
    );
    // SAFETY: null is an allowed input and must be rejected without dereferencing.
    let err = unsafe { Presenter::attach_to_panel(0, config(10, 10)) }.unwrap_err();
    assert!(err.to_string().contains("panel"), "{err}");
}

#[test]
fn queued_resize_never_changes_upload_size_before_it_is_applied() {
    // Regression (review M1): the upload size must come from the back buffer, not the config.
    let presenter = Presenter::create(create_warp_device().unwrap(), config(320, 180)).unwrap();
    presenter.resize(config(160, 90)).unwrap(); // queued; render thread not running
    let pixels = presenter.render_and_read_back(3).unwrap();
    assert_eq!(pixels.len(), 320 * 180);
    assert_eq!(pixels, TestPattern::new(320, 180).render(3));
}

#[test]
fn stop_is_immediate_even_with_long_vsync_wait() {
    // Regression (review M3): stop must not wait for the latency-object timeout.
    let presenter = Presenter::create(create_warp_device().unwrap(), config(64, 64)).unwrap();
    presenter.start(10_000).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let t0 = Instant::now();
    presenter.stop();
    assert!(
        t0.elapsed() < Duration::from_millis(500),
        "stop took {:?}",
        t0.elapsed()
    );
    assert_eq!(presenter.stats().state, RenderState::Stopped);
}
