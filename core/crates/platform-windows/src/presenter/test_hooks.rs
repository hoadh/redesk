//! Fault-injection hooks (cargo feature `test-hooks`, never in shipping builds).
//!
//! * `inject_render_panics(n)`: the next `n` render-loop wakes panic (supervisor restart test).
//! * `inject_device_loss()`: the next pass fails as if `Present` returned DXGI_ERROR_DEVICE_REMOVED.
//!   The recovery path that runs is the real one (new device from the pool, new swapchain, panel
//!   re-bind, full re-upload). Limit: the old device is still healthy, so this does not prove the
//!   driver-side behavior of a real TDR.
//! * `pause_render(bool)`: freezes the render loop right after it wakes and before it renders
//!   (deterministic coalescing tests); `wait_parked` tells when it really stands still.
//! * `capture_frames(bool)`: keeps the last drawn back buffer for content assertions.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;

use super::PresenterError;
use super::d3d11_device::{SharedDevice, read_back_bgra};

/// A drawn frame: BGRA pixels, row-major, tightly packed.
#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

#[derive(Debug, Default)]
pub struct Hooks {
    panics: AtomicU32,
    lose_device: AtomicBool,
    pause: AtomicBool,
    capture: AtomicBool,
    parked: AtomicBool,
    last_frame: Mutex<Option<CapturedFrame>>,
}

impl Hooks {
    pub fn inject_render_panics(&self, n: u32) {
        self.panics.store(n, Ordering::SeqCst);
    }

    pub fn inject_device_loss(&self) {
        self.lose_device.store(true, Ordering::SeqCst);
    }

    pub fn pause_render(&self, paused: bool) {
        self.pause.store(paused, Ordering::SeqCst);
    }

    pub fn capture_frames(&self, on: bool) {
        self.capture.store(on, Ordering::SeqCst);
    }

    /// Forgets the captured frame, so a later `last_frame()` proves a *new* present happened.
    pub fn clear_last_frame(&self) {
        *self.last_frame.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    pub fn last_frame(&self) -> Option<CapturedFrame> {
        self.last_frame
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Waits until the render loop stands still because of [`Self::pause_render`]. The loop only
    /// reaches that point after a wake (an idle loop sleeps on its wake event), so poke the view
    /// (e.g. `set_pointer_position`) after pausing. `false` on timeout.
    pub fn wait_parked(&self, timeout: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        while !self.parked.load(Ordering::SeqCst) {
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        true
    }

    /// Render loop: stand still while paused (or until `stop`).
    pub(crate) fn park_while_paused(&self, stop: impl Fn() -> bool) {
        if !self.pause.load(Ordering::SeqCst) {
            return;
        }
        self.parked.store(true, Ordering::SeqCst);
        while self.pause.load(Ordering::SeqCst) && !stop() {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        self.parked.store(false, Ordering::SeqCst);
    }

    pub(crate) fn maybe_panic(&self) {
        // Manual CAS loop: `fetch_update` is deprecated on 1.99 and `try_update` needs 1.95 (MSRV 1.94).
        let mut cur = self.panics.load(Ordering::SeqCst);
        while cur > 0 {
            match self
                .panics
                .compare_exchange(cur, cur - 1, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => panic!("injected render panic"),
                Err(actual) => cur = actual,
            }
        }
    }

    pub(crate) fn before_pass(&self) -> Result<(), PresenterError> {
        if self.lose_device.swap(false, Ordering::SeqCst) {
            return Err(PresenterError::DeviceLost);
        }
        Ok(())
    }

    pub(crate) fn capture_frame(&self, dev: &SharedDevice, back: &ID3D11Texture2D) {
        if !self.capture.load(Ordering::SeqCst) {
            return;
        }
        let mut desc = windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE2D_DESC::default();
        // SAFETY: valid texture; `desc` is a valid out-pointer.
        unsafe { back.GetDesc(&mut desc) };
        if let Ok(pixels) = read_back_bgra(dev, back) {
            *self.last_frame.lock().unwrap_or_else(|p| p.into_inner()) = Some(CapturedFrame {
                width: desc.Width,
                height: desc.Height,
                pixels,
            });
        }
    }
}
