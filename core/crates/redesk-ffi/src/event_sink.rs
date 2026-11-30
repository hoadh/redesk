//! Non-blocking event delivery to the foreign side.
//!
//! Producers (Tokio tasks, session loops) call [`EventSink::emit`], which only pushes onto an
//! unbounded channel and never waits. One dedicated thread drains the channel and invokes the
//! foreign listener. A slow, blocked or throwing listener therefore never stalls session I/O
//! (red-team RT#8). Each delivery is panic-contained so one bad callback cannot kill the thread.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

/// Delivery counters (all monotonic).
#[derive(Debug, Default)]
pub struct SinkCounters {
    pub enqueued: AtomicU64,
    pub delivered: AtomicU64,
    /// Listener returned an error (e.g. the C# handler threw and the error was mapped).
    pub listener_errors: AtomicU64,
    /// Delivery panicked (unexpected foreign exception surfaced as a Rust panic).
    pub delivery_panics: AtomicU64,
}

/// Outcome of one delivery as reported by the deliver closure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    Ok,
    ListenerError,
}

/// Owner of the delivery thread. Dropping it closes the channel and **detaches** the thread,
/// which exits after draining the queue. Drop never blocks: it may run on a Tokio worker, the UI
/// thread or the .NET finalizer thread. Use [`EventSink::close_and_join`] to wait explicitly.
#[derive(Debug)]
pub struct EventSink<E: Send + 'static> {
    tx: Option<Sender<E>>,
    counters: Arc<SinkCounters>,
    thread: Option<JoinHandle<()>>,
}

impl<E: Send + 'static> EventSink<E> {
    /// Spawns the delivery thread `name`, calling `deliver` once per event in order.
    pub fn spawn<F>(name: &str, mut deliver: F) -> std::io::Result<Self>
    where
        F: FnMut(E) -> Delivery + Send + 'static,
    {
        let (tx, rx): (Sender<E>, Receiver<E>) = channel();
        let counters = Arc::new(SinkCounters::default());
        let c = counters.clone();
        let thread = std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                for event in rx {
                    match catch_unwind(AssertUnwindSafe(|| deliver(event))) {
                        Ok(Delivery::Ok) => {
                            c.delivered.fetch_add(1, Ordering::Relaxed);
                        }
                        Ok(Delivery::ListenerError) => {
                            c.listener_errors.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(_) => {
                            c.delivery_panics.fetch_add(1, Ordering::Relaxed);
                            tracing::error!("event delivery panicked; continuing with next event");
                        }
                    }
                }
            })?;
        Ok(Self {
            tx: Some(tx),
            counters,
            thread: Some(thread),
        })
    }

    /// Enqueues without blocking. Returns false only if the sink is shutting down.
    pub fn emit(&self, event: E) -> bool {
        let sent = self.tx.as_ref().is_some_and(|tx| tx.send(event).is_ok());
        if sent {
            self.counters.enqueued.fetch_add(1, Ordering::Relaxed);
        }
        sent
    }

    pub fn counters(&self) -> &Arc<SinkCounters> {
        &self.counters
    }
}

impl<E: Send + 'static> EventSink<E> {
    /// Closes the channel and waits until every queued event was delivered.
    /// Never call this on a thread the listener may be waiting on (UI thread, Tokio worker).
    pub fn close_and_join(mut self) {
        drop(self.tx.take());
        if let Some(t) = self.thread.take()
            && t.thread().id() != std::thread::current().id()
        {
            let _ = t.join();
        }
    }
}

impl<E: Send + 'static> Drop for EventSink<E> {
    fn drop(&mut self) {
        drop(self.tx.take()); // closes the channel; the detached thread drains and exits
        drop(self.thread.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    #[test]
    fn delivers_in_order_and_survives_errors_and_panics() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        let sink = EventSink::spawn("sink-test", move |n: u32| {
            assert!(n != 3, "listener exploded"); // panic path
            s.lock().unwrap().push(n);
            if n == 5 {
                Delivery::ListenerError
            } else {
                Delivery::Ok
            }
        })
        .unwrap();
        for n in 0..10 {
            assert!(sink.emit(n));
        }
        let counters = sink.counters().clone();
        sink.close_and_join(); // drains + joins
        assert_eq!(*seen.lock().unwrap(), vec![0, 1, 2, 4, 5, 6, 7, 8, 9]);
        assert_eq!(counters.delivered.load(Ordering::Relaxed), 8);
        assert_eq!(counters.listener_errors.load(Ordering::Relaxed), 1);
        assert_eq!(counters.delivery_panics.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn emit_never_blocks_on_a_stuck_listener() {
        let sink = EventSink::spawn("sink-stuck", |_: u32| {
            std::thread::sleep(Duration::from_millis(200));
            Delivery::Ok
        })
        .unwrap();
        let t0 = Instant::now();
        for n in 0..50_000 {
            sink.emit(n);
        }
        assert!(
            t0.elapsed() < Duration::from_millis(150),
            "emit blocked: {:?}",
            t0.elapsed()
        );
        let t1 = Instant::now();
        drop(sink); // must not wait for the stuck listener either
        assert!(
            t1.elapsed() < Duration::from_millis(50),
            "drop blocked: {:?}",
            t1.elapsed()
        );
    }
}
