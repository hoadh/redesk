//! The UI thread as seen from Rust: closures cannot cross the FFI seam, so the shell implements
//! [`UiThread`] (enqueue a token on its `DispatcherQueue`) and calls back `run_ui_job(token)` on
//! the UI thread. [`UiBridge`] keeps the pending closures keyed by token.
//!
//! The presenter needs the UI thread for two jobs from other threads: re-binding a new swap
//! chain to the panel after device loss, and the deferred panel clear of a view dropped off the
//! UI thread (ADR 0003).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::errors::ListenerError;

/// Implemented by the shell. `post` runs on any thread, must return quickly, and must make
/// `SessionApi.run_ui_job(token)` run on the UI thread later (`DispatcherQueue.TryEnqueue`).
/// Throw (or return an error) when the queue is gone: the job is then dropped unrun.
#[uniffi::export(callback_interface)]
pub trait UiThread: Send + Sync {
    fn post(&self, token: u64) -> Result<(), ListenerError>;
}

/// A closure waiting for its turn on the UI thread.
pub type UiJob = Box<dyn FnOnce() + Send>;

/// The registered UI thread. `release` ends it for good (see [`UiBridge::release`]).
#[derive(Default)]
struct UiSlot {
    ui: Option<Arc<dyn UiThread>>,
    /// Set by `release`: no UI thread can be registered anymore.
    released: bool,
}

/// Token bridge to the foreign UI thread.
///
/// Reference cycle: the foreign `UiThread` usually holds the exported API objects, which keep the
/// core (and so this bridge) alive. The cycle is cut by [`Self::release`] (called from the core's
/// `shutdown`); a host that never calls `shutdown` keeps the core alive until process exit, so
/// GC finalization of the core wrapper no longer closes the sessions once a UI thread is set.
#[derive(Default)]
pub struct UiBridge {
    ui: Mutex<UiSlot>,
    next: AtomicU64,
    jobs: Mutex<HashMap<u64, UiJob>>,
}

impl std::fmt::Debug for UiBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UiBridge")
            .field("ready", &self.slot().ui.is_some())
            .finish_non_exhaustive()
    }
}

impl UiBridge {
    /// Registers the shell's UI thread. First call wins; `false` when one was already set.
    pub fn set(&self, ui: Box<dyn UiThread>) -> bool {
        let mut slot = self.slot();
        if slot.ui.is_some() || slot.released {
            return false;
        }
        slot.ui = Some(Arc::from(ui));
        true
    }

    /// Drops the foreign UI thread and every job still waiting for it (they can never run: the
    /// host is shutting down). Breaks the reference cycle with the foreign side. Idempotent;
    /// later `set` calls fail and later posts are refused.
    pub fn release(&self) {
        let ui = {
            let mut slot = self.slot();
            slot.released = true;
            slot.ui.take()
        };
        // Outside every lock: dropping the foreign object may run foreign code.
        drop(ui);
        let jobs = std::mem::take(&mut *self.jobs());
        drop(jobs);
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, UiSlot> {
        self.ui.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues `job` for the UI thread. `false` (job dropped) when no UI thread is registered or
    /// the shell refused it.
    pub fn post_job(&self, job: UiJob) -> bool {
        // The slot lock is not held across the foreign call.
        let Some(ui) = self.slot().ui.clone() else {
            return false;
        };
        let token = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        self.jobs().insert(token, job);
        match ui.post(token) {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!(error = %e, "UI thread refused a job");
                self.jobs().remove(&token);
                false
            }
        }
    }

    /// UI thread: runs the job behind `token`. `false` for an unknown or already-run token.
    pub fn run(&self, token: u64) -> bool {
        // Take the job out first: it may post new jobs.
        let job = self.jobs().remove(&token);
        match job {
            Some(job) => {
                job();
                true
            }
            None => false,
        }
    }

    fn jobs(&self) -> std::sync::MutexGuard<'_, HashMap<u64, UiJob>> {
        self.jobs.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use super::*;

    struct Recorder(Arc<Mutex<Vec<u64>>>, bool);

    impl UiThread for Recorder {
        fn post(&self, token: u64) -> Result<(), ListenerError> {
            if self.1 {
                return Err(ListenerError::Failed {
                    message: "queue gone".into(),
                });
            }
            self.0.lock().unwrap().push(token);
            Ok(())
        }
    }

    #[test]
    fn jobs_run_once_on_their_token() {
        let bridge = UiBridge::default();
        let ran = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&ran);
        assert!(
            !bridge.post_job(Box::new(|| {})),
            "no UI thread registered yet"
        );

        let seen = Arc::new(Mutex::new(Vec::new()));
        assert!(bridge.set(Box::new(Recorder(Arc::clone(&seen), false))));
        assert!(!bridge.set(Box::new(Recorder(Arc::clone(&seen), true))));
        assert!(bridge.post_job(Box::new(move || flag.store(true, Ordering::SeqCst))));
        let token = seen.lock().unwrap()[0];
        assert!(!ran.load(Ordering::SeqCst));
        assert!(bridge.run(token));
        assert!(ran.load(Ordering::SeqCst));
        assert!(!bridge.run(token), "a job runs once");
        assert!(!bridge.run(9999));
    }

    #[test]
    fn release_drops_the_ui_thread_and_pending_jobs_for_good() {
        let bridge = UiBridge::default();
        let seen = Arc::new(Mutex::new(Vec::new()));
        assert!(bridge.set(Box::new(Recorder(Arc::clone(&seen), false))));
        assert!(bridge.post_job(Box::new(|| panic!("must not run"))));
        let token = seen.lock().unwrap()[0];
        assert_eq!(Arc::strong_count(&seen), 2);
        bridge.release();
        bridge.release();
        assert_eq!(
            Arc::strong_count(&seen),
            1,
            "the foreign object was dropped"
        );
        assert!(!bridge.run(token), "pending jobs are gone");
        assert!(!bridge.post_job(Box::new(|| {})));
        assert!(
            !bridge.set(Box::new(Recorder(seen, false))),
            "no new UI thread"
        );
    }

    #[test]
    fn a_refused_post_drops_the_job() {
        let bridge = UiBridge::default();
        let seen = Arc::new(Mutex::new(Vec::new()));
        bridge.set(Box::new(Recorder(seen, true)));
        assert!(!bridge.post_job(Box::new(|| panic!("must not run"))));
        assert!(bridge.jobs().is_empty());
    }
}
