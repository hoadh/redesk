//! Bus implementation: one mutex-guarded registry, one condvar, one delivery thread.
//!
//! Producers hold the mutex only to swap an `Option<S>` or push onto a `VecDeque<C>`
//! (nanoseconds); the delivery thread never holds it while calling the sink, so a stuck
//! sink cannot block a producer.
//!
//! # Guarantees
//! - Critical events of one session are delivered in send order, exactly once, never dropped
//!   (also not on `close_session`/`shutdown`, which flush first).
//! - State is latest-wins: memory is O(sessions), not O(updates).
//! - Within one delivery pass for a session, criticals are delivered first, then the state
//!   slot taken in the same critical section. So a state delivered after critical `c` is at
//!   least as new as the state when `c` was sent. It may be newer than a critical that is
//!   still queued behind it, and a state published *before* a critical may be delivered
//!   after it: treat state as level-triggered and publish the terminal state after the
//!   terminal critical if consumers must end on it.
//! - Different sessions have no ordering relation.

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use super::types::{BusError, BusMetrics, Sink};
use crate::ids::SessionId;

struct Entry<S, C> {
    state: Option<S>,
    critical: VecDeque<C>,
    /// Closed to producers; removed once drained.
    closing: bool,
}

struct Inner<S, C> {
    sessions: HashMap<SessionId, Entry<S, C>>,
    shutdown: bool,
}

#[derive(Default)]
struct Counters {
    delivered: AtomicU64,
    dropped_state: AtomicU64,
    critical_pending: AtomicU64,
    sink_panics: AtomicU64,
}

struct Shared<S, C> {
    inner: Mutex<Inner<S, C>>,
    wake: Condvar,
    counters: Counters,
}

impl<S, C> Shared<S, C> {
    fn lock(&self) -> MutexGuard<'_, Inner<S, C>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Owner of the delivery thread. Dropping it flushes and joins.
pub struct EventBus<S: Send + 'static, C: Send + 'static> {
    shared: Arc<Shared<S, C>>,
    worker: Option<JoinHandle<()>>,
}

impl<S: Send + 'static, C: Send + 'static> std::fmt::Debug for EventBus<S, C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventBus")
            .field("metrics", &self.metrics())
            .finish_non_exhaustive()
    }
}

impl<S: Send + 'static, C: Send + 'static> EventBus<S, C> {
    /// Starts the delivery thread.
    pub fn start(sink: Arc<dyn Sink<S, C>>) -> Result<Self, BusError> {
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner {
                sessions: HashMap::new(),
                shutdown: false,
            }),
            wake: Condvar::new(),
            counters: Counters::default(),
        });
        let worker_shared = Arc::clone(&shared);
        let worker = std::thread::Builder::new()
            .name("redesk-event-delivery".into())
            .spawn(move || delivery_loop(&worker_shared, sink.as_ref()))
            .map_err(|_| BusError::SpawnFailed)?;
        Ok(Self {
            shared,
            worker: Some(worker),
        })
    }

    /// Registers a session and returns its producer handle.
    pub fn register(&self, session: SessionId) -> Result<SessionPublisher<S, C>, BusError> {
        let mut inner = self.shared.lock();
        if inner.shutdown {
            return Err(BusError::Closed);
        }
        if inner.sessions.contains_key(&session) {
            return Err(BusError::AlreadyRegistered);
        }
        inner.sessions.insert(
            session,
            Entry {
                state: None,
                critical: VecDeque::new(),
                closing: false,
            },
        );
        Ok(SessionPublisher {
            shared: Arc::clone(&self.shared),
            session,
        })
    }

    /// Closes the session to producers; pending criticals and the last state are still
    /// delivered, then the session is forgotten. Non-blocking.
    pub fn close_session(&self, session: SessionId) {
        let mut inner = self.shared.lock();
        if let Some(entry) = inner.sessions.get_mut(&session) {
            entry.closing = true;
        }
        drop(inner);
        self.shared.wake.notify_one();
    }

    pub fn metrics(&self) -> BusMetrics {
        let c = &self.shared.counters;
        BusMetrics {
            delivered: c.delivered.load(Ordering::Relaxed),
            dropped_state: c.dropped_state.load(Ordering::Relaxed),
            critical_pending: c.critical_pending.load(Ordering::Relaxed),
            sink_panics: c.sink_panics.load(Ordering::Relaxed),
        }
    }

    /// Rejects further producers, flushes everything pending and joins the thread.
    /// Blocks for as long as the sink's current call does (see [`Sink`]: sinks must not block).
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        self.shared.lock().shutdown = true;
        self.shared.wake.notify_one();
        if let Some(worker) = self.worker.take() {
            // A join error means the loop itself panicked; nothing left to flush.
            let _ = worker.join();
        }
    }
}

impl<S: Send + 'static, C: Send + 'static> Drop for EventBus<S, C> {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Cloneable, thread-safe producer handle for one session. Calls are synchronous and
/// never wait for the consumer.
pub struct SessionPublisher<S, C> {
    shared: Arc<Shared<S, C>>,
    session: SessionId,
}

impl<S, C> Clone for SessionPublisher<S, C> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            session: self.session,
        }
    }
}

impl<S, C> std::fmt::Debug for SessionPublisher<S, C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionPublisher")
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

impl<S, C> SessionPublisher<S, C> {
    pub fn session(&self) -> SessionId {
        self.session
    }

    /// Overwrites the latest-state slot. Never queues; an unread previous value is dropped
    /// and counted in `dropped_state`.
    pub fn publish_state(&self, state: S) -> Result<(), BusError> {
        let mut inner = self.shared.lock();
        let entry = open_entry(&mut inner, self.session)?;
        let overwritten = entry.state.replace(state);
        drop(inner);
        if overwritten.is_some() {
            self.shared
                .counters
                .dropped_state
                .fetch_add(1, Ordering::Relaxed);
        }
        self.shared.wake.notify_one();
        Ok(())
    }

    /// Appends to the unbounded critical lane. Never blocks on the consumer, never drops.
    pub fn send_critical(&self, event: C) -> Result<(), BusError> {
        let mut inner = self.shared.lock();
        open_entry(&mut inner, self.session)?
            .critical
            .push_back(event);
        self.shared
            .counters
            .critical_pending
            .fetch_add(1, Ordering::Relaxed);
        drop(inner);
        self.shared.wake.notify_one();
        Ok(())
    }
}

fn open_entry<S, C>(
    inner: &mut Inner<S, C>,
    session: SessionId,
) -> Result<&mut Entry<S, C>, BusError> {
    let shutdown = inner.shutdown;
    match inner.sessions.get_mut(&session) {
        Some(e) if !e.closing && !shutdown => Ok(e),
        _ => Err(BusError::Closed),
    }
}

type Batch<S, C> = Vec<(SessionId, VecDeque<C>, Option<S>)>;

/// Takes everything pending in one critical section; removes drained closing sessions.
fn take_batch<S, C>(inner: &mut Inner<S, C>) -> Batch<S, C> {
    let mut batch = Vec::new();
    for (id, e) in &mut inner.sessions {
        if e.state.is_some() || !e.critical.is_empty() {
            batch.push((*id, std::mem::take(&mut e.critical), e.state.take()));
        }
    }
    inner.sessions.retain(|_, e| !e.closing);
    batch
}

fn delivery_loop<S: 'static, C: 'static>(shared: &Shared<S, C>, sink: &dyn Sink<S, C>) {
    loop {
        let (batch, last) = {
            let mut inner = shared.lock();
            loop {
                let batch = take_batch(&mut inner);
                if !batch.is_empty() || inner.shutdown {
                    break (batch, inner.shutdown);
                }
                inner = shared
                    .wake
                    .wait(inner)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        let counters = &shared.counters;
        for (session, criticals, state) in batch {
            for event in criticals {
                contained(counters, || sink.deliver_critical(session, event));
                counters.critical_pending.fetch_sub(1, Ordering::Relaxed);
            }
            if let Some(state) = state {
                contained(counters, || sink.deliver_state(session, state));
            }
        }
        // Shutdown: producers are already rejected, so the batch above was the final one.
        if last {
            return;
        }
    }
}

fn contained(counters: &Counters, call: impl FnOnce()) {
    if catch_unwind(AssertUnwindSafe(call)).is_err() {
        counters.sink_panics.fetch_add(1, Ordering::Relaxed);
    }
    counters.delivered.fetch_add(1, Ordering::Relaxed);
}
