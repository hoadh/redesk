//! Backpressure contract: a stuck consumer never slows producers or grows state memory.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use redesk_core::events::{BusError, EventBus, Sink};
use redesk_core::ids::SessionId;

/// How long the sink stays blocked while producers run (the production scenario is 60 s).
const BLOCK_FOR: Duration = Duration::from_secs(2);
const STATE_UPDATES: u32 = 100_000;
const CRITICALS: u32 = 1_000;
/// A publish is a mutex flip: p99 stays far below this even in a debug build.
const P99_PUBLISH: Duration = Duration::from_millis(1);
/// Worst single publish. Generous on purpose: one scheduler preemption on a loaded CI runner
/// (quantum ~15.6 ms on Windows) must not fail the test, while a producer that really waits on
/// the stuck sink would take `BLOCK_FOR` (2 s) and still fail it.
const MAX_PUBLISH: Duration = Duration::from_millis(250);

#[derive(Default)]
struct Recorded {
    states: Vec<(SessionId, u32)>,
    criticals: Vec<(SessionId, u32)>,
}

/// Sink that blocks on `gate` before recording anything.
struct GatedSink {
    gate: Arc<Mutex<()>>,
    rec: Mutex<Recorded>,
}

impl GatedSink {
    fn new(gate: Arc<Mutex<()>>) -> Arc<Self> {
        Arc::new(Self {
            gate,
            rec: Mutex::default(),
        })
    }
    fn recorded<R>(&self, f: impl FnOnce(&Recorded) -> R) -> R {
        f(&self.rec.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Sink<u32, u32> for GatedSink {
    fn deliver_state(&self, session: SessionId, state: u32) {
        let _g = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
        self.rec.lock().unwrap().states.push((session, state));
    }
    fn deliver_critical(&self, session: SessionId, event: u32) {
        let _g = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
        self.rec.lock().unwrap().criticals.push((session, event));
    }
}

#[test]
fn blocked_sink_never_blocks_producer_and_memory_stays_bounded() {
    let gate = Arc::new(Mutex::new(()));
    let sink = GatedSink::new(Arc::clone(&gate));
    let bus = EventBus::<u32, u32>::start(sink.clone()).unwrap();
    let session = SessionId::next();
    let publisher = bus.register(session).unwrap();

    let held = gate.lock().unwrap(); // sink is now stuck on its first delivery
    let producer = std::thread::spawn(move || {
        let mut latencies = Vec::with_capacity((STATE_UPDATES + CRITICALS) as usize + 1);
        let mut timed = |f: &dyn Fn() -> Result<(), BusError>| {
            let t = Instant::now();
            f().unwrap();
            latencies.push(t.elapsed());
        };
        let per_critical = STATE_UPDATES / CRITICALS;
        for i in 0..STATE_UPDATES {
            timed(&|| publisher.publish_state(i));
            if i % per_critical == 0 {
                timed(&|| publisher.send_critical(i / per_critical));
            }
        }
        latencies
    });

    std::thread::sleep(BLOCK_FOR);
    assert!(
        producer.is_finished(),
        "producer must finish while sink is stuck"
    );
    let mut latencies = producer.join().unwrap();
    latencies.sort_unstable();
    let p99 = latencies[latencies.len() * 99 / 100];
    let max_publish = *latencies.last().unwrap();
    eprintln!("publish latency: p99 {p99:?}, max {max_publish:?}");
    assert!(p99 < P99_PUBLISH, "p99 publish took {p99:?}");
    assert!(max_publish < MAX_PUBLISH, "publish took {max_publish:?}");

    let m = bus.metrics();
    assert!(m.critical_pending >= u64::from(CRITICALS) - 1, "{m:?}");
    // State is overwritten in place: nothing but the slot (plus at most the one in flight).
    assert!(m.dropped_state >= u64::from(STATE_UPDATES) - 2, "{m:?}");

    drop(held);
    bus.shutdown();

    sink.recorded(|r| {
        let order: Vec<u32> = r.criticals.iter().map(|(_, c)| *c).collect();
        assert_eq!(
            order,
            (0..CRITICALS).collect::<Vec<_>>(),
            "criticals in order, none lost"
        );
        assert!(
            r.states.len() <= 2,
            "state must not queue: {}",
            r.states.len()
        );
        assert_eq!(
            r.states.last().map(|(_, s)| *s),
            Some(STATE_UPDATES - 1),
            "latest wins"
        );
    });
}

#[test]
fn sessions_are_independent() {
    let sink = GatedSink::new(Arc::default());
    let bus = EventBus::<u32, u32>::start(sink.clone()).unwrap();
    let (a, b) = (SessionId::next(), SessionId::next());
    let (pa, pb) = (bus.register(a).unwrap(), bus.register(b).unwrap());
    for i in 0..100 {
        pa.send_critical(i).unwrap();
        pb.send_critical(1000 + i).unwrap();
    }
    pa.publish_state(7).unwrap();
    pb.publish_state(8).unwrap();
    assert_eq!(bus.register(a).unwrap_err(), BusError::AlreadyRegistered);
    bus.shutdown();

    sink.recorded(|r| {
        let of = |id| {
            r.criticals
                .iter()
                .filter(|(s, _)| *s == id)
                .map(|(_, c)| *c)
                .collect::<Vec<_>>()
        };
        assert_eq!(of(a), (0..100).collect::<Vec<_>>());
        assert_eq!(of(b), (1000..1100).collect::<Vec<_>>());
        let st = |id| r.states.iter().find(|(s, _)| *s == id).map(|(_, v)| *v);
        assert_eq!((st(a), st(b)), (Some(7), Some(8)));
    });
}

#[test]
fn close_session_flushes_pending_criticals_and_rejects_producers() {
    let gate = Arc::new(Mutex::new(()));
    let sink = GatedSink::new(Arc::clone(&gate));
    let bus = EventBus::<u32, u32>::start(sink.clone()).unwrap();
    let (id, other) = (SessionId::next(), SessionId::next());
    let (p, other_p) = (bus.register(id).unwrap(), bus.register(other).unwrap());

    let held = gate.lock().unwrap();
    for i in 0..50 {
        p.send_critical(i).unwrap();
    }
    p.publish_state(99).unwrap();
    bus.close_session(id);
    assert_eq!(p.send_critical(50), Err(BusError::Closed));
    assert_eq!(p.publish_state(100), Err(BusError::Closed));
    other_p.send_critical(1).unwrap(); // other sessions unaffected
    drop(held);

    // Wait for the flush without shutting the bus down.
    let deadline = Instant::now() + Duration::from_secs(10);
    while bus.metrics().critical_pending > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    sink.recorded(|r| {
        let mine: Vec<u32> = r
            .criticals
            .iter()
            .filter(|(s, _)| *s == id)
            .map(|(_, c)| *c)
            .collect();
        assert_eq!(mine, (0..50).collect::<Vec<_>>());
    });
    bus.shutdown();
    sink.recorded(|r| {
        assert!(r.states.contains(&(id, 99)), "last state flushed too");
        assert!(r.criticals.contains(&(other, 1)));
    });
}

#[test]
fn sink_panic_is_contained() {
    struct Panicky;
    impl Sink<u32, u32> for Panicky {
        fn deliver_state(&self, _: SessionId, _: u32) {}
        fn deliver_critical(&self, _: SessionId, event: u32) {
            assert_ne!(event, 1, "boom");
        }
    }
    let bus = EventBus::<u32, u32>::start(Arc::new(Panicky)).unwrap();
    let p = bus.register(SessionId::next()).unwrap();
    for i in 0..3 {
        p.send_critical(i).unwrap();
    }
    let handle = bus;
    let deadline = Instant::now() + Duration::from_secs(10);
    while handle.metrics().delivered < 3 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let m = handle.metrics();
    assert_eq!((m.delivered, m.sink_panics, m.critical_pending), (3, 1, 0));
}
