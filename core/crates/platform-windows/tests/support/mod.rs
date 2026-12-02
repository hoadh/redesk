//! Shared helpers for the presenter integration tests: fake UI thread, RNG, data builders.
#![allow(dead_code)] // each test binary uses a subset
#![cfg(windows)]

use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

#[cfg(feature = "test-hooks")]
use platform_windows::presenter::FakePanel;
use platform_windows::presenter::{PresenterConfig, PresenterView, UiDispatcher};
use redesk_core::session::{FrameSource, Rect};

pub fn cfg(width: u32, height: u32) -> PresenterConfig {
    PresenterConfig {
        width,
        height,
        scale_x: 1.0,
        scale_y: 1.0,
    }
}

pub fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

pub fn pattern_bytes(w: u32, h: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            v.extend_from_slice(&[
                ((x * 37 + y * 11) & 255) as u8,
                ((x * 5 + y * 53) & 255) as u8,
                ((x * y) & 255) as u8,
                255,
            ]);
        }
    }
    v
}

pub fn bgra_source(width: u32, height: u32, data: &[u8]) -> FrameSource<'_> {
    FrameSource::Bgra {
        width,
        height,
        stride: width as usize * 4,
        data,
    }
}

pub fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    cond()
}

/// xorshift64*: deterministic, no dependency.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) % n
    }
}

type Job = Box<dyn FnOnce() + Send>;

/// A dedicated thread standing in for the WinUI UI thread: runs posted jobs in order.
pub struct FakeUi {
    tx: Mutex<Sender<Job>>,
    pub thread: ThreadId,
}

impl FakeUi {
    pub fn start() -> Arc<Self> {
        let (tx, rx) = channel::<Job>();
        let (id_tx, id_rx) = channel();
        std::thread::Builder::new()
            .name("fake-ui".into())
            .spawn(move || {
                id_tx.send(std::thread::current().id()).unwrap();
                while let Ok(job) = rx.recv() {
                    job();
                }
            })
            .unwrap();
        Arc::new(Self {
            tx: Mutex::new(tx),
            thread: id_rx.recv().unwrap(),
        })
    }

    /// Runs `f` on the UI thread and returns its result.
    pub fn run<R: Send + 'static>(&self, f: impl FnOnce() -> R + Send + 'static) -> R {
        let (tx, rx) = channel();
        assert!(self.post(Box::new(move || {
            let _ = tx.send(f());
        })));
        rx.recv_timeout(Duration::from_secs(20))
            .expect("UI job did not finish (deadlock?)")
    }
}

impl UiDispatcher for FakeUi {
    fn post(&self, job: Job) -> bool {
        self.tx.lock().unwrap().send(job).is_ok()
    }
}

#[cfg(feature = "test-hooks")]
impl FakeUi {
    pub fn attach(&self, view: &Arc<PresenterView>, panel: &FakePanel, config: PresenterConfig) {
        let (view, ptr) = (view.clone(), panel.raw());
        // 4 ms vsync wait: the fake panel has no compositor to signal the latency object.
        self.run(move || {
            // SAFETY: `ptr` is the live fake panel owned by the calling test.
            unsafe { view.attach_panel_for_tests(ptr, config, 4) }.unwrap();
        });
    }

    pub fn detach(&self, view: &Arc<PresenterView>) {
        let view = view.clone();
        self.run(move || view.detach_on_ui_thread().unwrap());
    }

    pub fn assert_only_ui_thread_touched(&self, panel: &FakePanel) {
        let threads = panel.state.threads.lock().unwrap();
        assert!(
            threads.iter().all(|t| *t == self.thread),
            "SetSwapChain ran off the UI thread: {threads:?}"
        );
    }
}
