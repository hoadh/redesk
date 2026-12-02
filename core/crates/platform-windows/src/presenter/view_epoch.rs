//! View epochs and the quiesce protocol.
//!
//! Every attach starts a new epoch. The render thread of an attachment carries its epoch and must
//! hold a [`PresentPermit`] around draw + `Present`; a permit is only granted while the gate is
//! open **and** the epoch is still current. Detach calls [`EpochGate::quiesce`]: it closes the
//! gate (no new permits), waits for an in-flight present to finish (bounded by `timeout`; after
//! that the caller forces on), then advances the epoch so any straggler of the old attachment is
//! stale for good. Only then may the UI thread call `SetSwapChain(null)`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// Default bound for waiting on an in-flight present (phase 05 risk table).
pub const QUIESCE_TIMEOUT: Duration = Duration::from_millis(500);

#[derive(Debug, Default)]
struct GateState {
    epoch: u64,
    open: bool,
    in_flight: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quiesce {
    /// No present was in flight (or it finished in time).
    Clean,
    /// The in-flight present did not finish within the timeout; the caller proceeded anyway.
    Forced,
}

#[derive(Debug, Default)]
pub struct EpochGate {
    state: Mutex<GateState>,
    idle: Condvar,
    rejected: AtomicU64,
}

/// Proof that a present of the permit's epoch may run. Dropping it ends the in-flight section.
#[derive(Debug)]
pub struct PresentPermit<'a> {
    gate: &'a EpochGate,
}

impl Drop for PresentPermit<'_> {
    fn drop(&mut self) {
        let mut s = self.gate.lock();
        s.in_flight = s.in_flight.saturating_sub(1);
        if s.in_flight == 0 {
            self.gate.idle.notify_all();
        }
    }
}

impl EpochGate {
    fn lock(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Starts a new attachment: advances the epoch and opens the gate.
    pub fn begin_epoch(&self) -> u64 {
        let mut s = self.lock();
        s.epoch += 1;
        s.open = true;
        s.epoch
    }

    pub fn epoch(&self) -> u64 {
        self.lock().epoch
    }

    /// True while `epoch` is current and the gate is open.
    pub fn is_live(&self, epoch: u64) -> bool {
        let s = self.lock();
        s.open && s.epoch == epoch
    }

    /// Permit to draw + present for `epoch`, or `None` if that epoch is stale or quiesced.
    pub fn try_begin_present(&self, epoch: u64) -> Option<PresentPermit<'_>> {
        let mut s = self.lock();
        if s.open && s.epoch == epoch {
            s.in_flight += 1;
            Some(PresentPermit { gate: self })
        } else {
            self.rejected.fetch_add(1, Ordering::Relaxed);
            None
        }
    }

    /// Closes the gate, waits up to `timeout` for in-flight presents, advances the epoch.
    pub fn quiesce(&self, timeout: Duration) -> Quiesce {
        let mut s = self.lock();
        s.open = false;
        let (mut s, wait) = self
            .idle
            .wait_timeout_while(s, timeout, |s| s.in_flight > 0)
            .unwrap_or_else(|p| p.into_inner());
        s.epoch += 1;
        if wait.timed_out() && s.in_flight > 0 {
            Quiesce::Forced
        } else {
            Quiesce::Clean
        }
    }

    /// Permits refused because the epoch was stale or the gate closed.
    pub fn rejected(&self) -> u64 {
        self.rejected.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn permits_follow_epochs() {
        let g = EpochGate::default();
        assert!(
            g.try_begin_present(0).is_none(),
            "closed before the first attach"
        );
        let e1 = g.begin_epoch();
        assert!(g.try_begin_present(e1).is_some());
        assert_eq!(g.quiesce(QUIESCE_TIMEOUT), Quiesce::Clean);
        assert!(g.try_begin_present(e1).is_none(), "stale after quiesce");
        let e2 = g.begin_epoch();
        assert!(e2 > e1);
        assert!(g.try_begin_present(e1).is_none());
        assert!(g.try_begin_present(e2).is_some());
        assert_eq!(g.rejected(), 3);
    }

    #[test]
    fn quiesce_waits_for_inflight_present() {
        let g = Arc::new(EpochGate::default());
        let e = g.begin_epoch();
        let g2 = g.clone();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || {
            let permit = g2.try_begin_present(e).unwrap();
            started_tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(80));
            drop(permit);
        });
        started_rx.recv().unwrap();
        let t0 = std::time::Instant::now();
        assert_eq!(g.quiesce(QUIESCE_TIMEOUT), Quiesce::Clean);
        assert!(t0.elapsed() >= Duration::from_millis(40));
        t.join().unwrap();
    }

    #[test]
    fn stuck_present_is_forced_after_the_timeout() {
        let g = EpochGate::default();
        let e = g.begin_epoch();
        let permit = g.try_begin_present(e).unwrap();
        let t0 = std::time::Instant::now();
        assert_eq!(g.quiesce(Duration::from_millis(30)), Quiesce::Forced);
        assert!(t0.elapsed() < Duration::from_millis(400));
        assert!(g.try_begin_present(e).is_none());
        drop(permit); // late release must not corrupt the next epoch
        let e2 = g.begin_epoch();
        let p2 = g.try_begin_present(e2).unwrap();
        assert_eq!(g.quiesce(Duration::from_millis(10)), Quiesce::Forced);
        drop(p2);
    }
}
