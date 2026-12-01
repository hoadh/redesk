//! Reconnect behavior of the real manager: backoff schedule (virtual time, seeded jitter),
//! stop conditions and system-event triggers. Needs `test-connector`.

use std::sync::Arc;
use std::time::Duration;

use redesk_core::events::Critical;
use redesk_core::ids::SessionId;
use redesk_core::profile::Protocol;
use redesk_core::session::loopback::{
    Behavior, Event, Harness, HarnessOptions, LoopbackConfig, LoopbackConnector, LoopbackProbe,
};
use redesk_core::session::{
    DisconnectCode, DisconnectReason, Jitter, ReconnectConfig, ReconnectDecision, ReconnectPolicy,
    SessionState, SystemEvent,
};
use redesk_secrets::{HostBinding, SecretField, SecretKey, SecretStore, SecretString};
use tempfile::TempDir;

struct Rig {
    _dir: TempDir,
    h: Harness,
    probe: LoopbackProbe,
    id: SessionId,
}

/// Opens one session with `attempts` scripted and a saved password (no prompts).
fn start(options: HarnessOptions, attempts: Vec<Behavior>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new(dir.path(), options);
    let mut cfg = LoopbackConfig::new(Protocol::Rdp);
    cfg.attempts = attempts;
    let connector = Arc::new(LoopbackConnector::new(cfg));
    let probe = connector.probe();
    h.manager.register_connector(connector);
    let profile = h.add_profile(Protocol::Rdp, "rdp.test", "alice");
    let binding = HostBinding::new(&profile.host, profile.port, &profile.username);
    let key = SecretKey::new(&profile.id.to_string(), SecretField::Password, &binding).unwrap();
    h.secrets
        .save_bound(&key, &SecretString::from("pw".to_owned()))
        .unwrap();
    let id = h.manager.open(profile.id, h.frames.clone()).unwrap();
    Rig {
        _dir: dir,
        h,
        probe,
        id,
    }
}

fn paused(cfg: ReconnectConfig) -> HarnessOptions {
    HarnessOptions {
        reconnect: cfg,
        reconnect_seed: 7,
        // The bus delivers from a real thread: a virtual timeout would fire immediately.
        event_timeout: None,
        // Vault / trust calls inline: pending `spawn_blocking` work does not stop the paused
        // clock from auto-advancing, which made backoff timers fire mid-attempt under load.
        inline_blocking: true,
        ..HarnessOptions::default()
    }
}

/// Waits for `cond` without letting the paused clock move: the task never goes idle, so Tokio
/// cannot auto-advance virtual time (unlike awaiting an event the bus delivers from a real
/// thread). Panics instead of hanging if `cond` never holds.
async fn spin_until(what: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..1_000_000 {
        if cond() {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("condition never held: {what}");
}

/// Every critical of the session up to and including the terminal one.
async fn criticals_to_end(r: &mut Rig) -> Vec<Critical> {
    let mut all = Vec::new();
    loop {
        let c = r.h.next_critical(r.id).await;
        let end = matches!(c, Critical::Disconnected(_) | Critical::Cancelled);
        all.push(c);
        if end {
            return all;
        }
    }
}

fn expected_delays(cfg: ReconnectConfig, seed: u64, n: usize) -> Vec<Duration> {
    let mut policy = ReconnectPolicy::new(cfg, seed);
    let lost = DisconnectReason::new(DisconnectCode::NetworkLost);
    (0..n)
        .map(|_| match policy.decide(&lost) {
            ReconnectDecision::Retry { delay, .. } => delay,
            other => panic!("unexpected {other:?}"),
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn backoff_follows_the_seeded_schedule_then_gives_up() {
    let cfg = ReconnectConfig {
        base: Duration::from_secs(1),
        cap: Duration::from_secs(30),
        max_attempts: 3,
        jitter: Jitter::Decorrelated,
    };
    let mut r = start(
        paused(cfg),
        vec![
            Behavior::drop_after(100, DisconnectCode::NetworkLost),
            Behavior::FailConnect {
                code: DisconnectCode::ConnectFailed,
                retryable: true,
            },
        ],
    );
    let criticals = criticals_to_end(&mut r).await;

    let delays = expected_delays(cfg, 7, 3);
    let announced: Vec<_> = criticals
        .iter()
        .filter_map(|c| match c {
            Critical::Reconnecting {
                attempt,
                max_attempts,
                delay,
            } => Some((*attempt, *max_attempts, *delay)),
            _ => None,
        })
        .collect();
    let expected: Vec<_> = delays.iter().zip(1..).map(|(d, n)| (n, 3, *d)).collect();
    assert_eq!(announced, expected);
    let Some(Critical::Disconnected(last)) = criticals.last() else {
        panic!("expected final disconnect: {criticals:?}");
    };
    assert_eq!(last.code, DisconnectCode::ConnectFailed);

    // The connect attempts happened exactly when the schedule says (virtual clock).
    let times: Vec<_> = r.probe.attempts().iter().map(|a| a.at).collect();
    assert_eq!(times.len(), 4, "1 connect + 3 retries");
    assert_eq!(times[1] - times[0], Duration::from_millis(100) + delays[0]);
    assert_eq!(times[2] - times[1], delays[1]);
    assert_eq!(times[3] - times[2], delays[2]);
    assert_eq!(
        r.h.transition_names()
            .iter()
            .filter(|n| **n == "reconnecting")
            .count(),
        3
    );
}

#[tokio::test(start_paused = true)]
async fn auth_failure_while_reconnecting_stops_the_retries() {
    let mut r = start(
        paused(ReconnectConfig::default()),
        vec![
            Behavior::drop_after(10, DisconnectCode::NetworkLost),
            Behavior::FailAuth,
        ],
    );
    let criticals = criticals_to_end(&mut r).await;
    let retries = criticals
        .iter()
        .filter(|c| matches!(c, Critical::Reconnecting { .. }))
        .count();
    assert_eq!(retries, 1);
    let Some(Critical::Disconnected(reason)) = criticals.last() else {
        panic!("expected final disconnect");
    };
    assert_eq!(reason.code, DisconnectCode::AuthFailed);
    assert_eq!(r.probe.attempts().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn non_retryable_server_close_does_not_reconnect() {
    let mut r = start(
        paused(ReconnectConfig::default()),
        vec![Behavior::drop_after(10, DisconnectCode::ServerClosed)],
    );
    let criticals = criticals_to_end(&mut r).await;
    assert_eq!(criticals.len(), 1, "{criticals:?}");
    assert!(
        matches!(&criticals[0], Critical::Disconnected(d) if d.code == DisconnectCode::ServerClosed)
    );
    assert_eq!(r.probe.attempts().len(), 1);
}

/// Real time: the backoff is 60 s, so a retry within seconds can only come from the event.
async fn immediate_retry_after(trigger: SystemEvent) {
    let cfg = ReconnectConfig {
        base: Duration::from_secs(60),
        cap: Duration::from_secs(60),
        ..ReconnectConfig::default()
    };
    let mut r = start(
        HarnessOptions {
            reconnect: cfg,
            ..HarnessOptions::default()
        },
        vec![
            Behavior::drop_after(30, DisconnectCode::NetworkLost),
            Behavior::stay_connected(),
        ],
    );
    let delay =
        r.h.wait_for(|e| match e {
            Event::Critical(s, Critical::Reconnecting { delay, .. }) if *s == r.id => Some(*delay),
            _ => None,
        })
        .await;
    assert!(delay >= Duration::from_secs(60));

    // Events that say nothing about connectivity leave the backoff alone.
    r.h.system_events.emit(SystemEvent::DisplayChanged);
    r.h.system_events.emit(SystemEvent::Suspend);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(r.probe.attempts().len(), 1);

    assert!(r.h.system_events.emit(trigger) >= 1);
    tokio::time::timeout(Duration::from_secs(10), async {
        while r.probe.attempts().len() < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("retry did not start after the system event");
    r.h.wait_state(r.id, &SessionState::Connected).await;
    r.h.manager.close(r.id).unwrap();
}

#[tokio::test]
async fn resume_triggers_an_immediate_retry() {
    immediate_retry_after(SystemEvent::Resume).await;
}

#[tokio::test]
async fn network_change_triggers_an_immediate_retry() {
    immediate_retry_after(SystemEvent::NetworkChanged).await;
}

fn attempt_numbers(criticals: &[Critical]) -> Vec<u32> {
    criticals
        .iter()
        .filter_map(|c| match c {
            Critical::Reconnecting { attempt, .. } => Some(*attempt),
            _ => None,
        })
        .collect()
}

/// Stale `NetworkChanged` / `Resume` events that piled up while connected must collapse into at
/// most one immediate retry; they must not burn the budget against a server that is down.
#[tokio::test(start_paused = true)]
async fn stale_system_events_collapse_into_one_immediate_retry() {
    let cfg = ReconnectConfig {
        base: Duration::from_secs(60),
        cap: Duration::from_secs(60),
        ..ReconnectConfig::default()
    };
    let r = start(
        paused(cfg),
        vec![
            Behavior::drop_after(1_000, DisconnectCode::NetworkLost),
            Behavior::FailConnect {
                code: DisconnectCode::ConnectFailed,
                retryable: true,
            },
        ],
    );
    // Not `wait_state`: awaiting the real-thread event delivery lets the paused clock jump to
    // the 1 s drop timer, so the events below would arrive while already reconnecting.
    let (manager, id) = (&r.h.manager, r.id);
    spin_until("session connected", || {
        manager
            .list()
            .iter()
            .any(|s| s.id == id && s.state == SessionState::Connected)
    })
    .await;
    // Windows fires these in bursts (VPN, vEthernet, Wi-Fi roaming).
    for i in 0..8 {
        let event = if i % 2 == 0 {
            SystemEvent::NetworkChanged
        } else {
            SystemEvent::Resume
        };
        r.h.system_events.emit(event);
    }

    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(
        r.probe.attempts().len(),
        2,
        "1 connect + at most 1 immediate retry, not one retry per stale event"
    );
    // The next retry waits the full backoff.
    tokio::time::sleep(Duration::from_secs(54)).await;
    assert_eq!(r.probe.attempts().len(), 2);
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(r.probe.attempts().len(), 3);
    r.h.manager.close(r.id).unwrap();
}

/// A flapping server (accepts, then drops at once) must run out of retries.
#[tokio::test(start_paused = true)]
async fn flapping_connections_do_not_reset_the_retry_budget() {
    let cfg = ReconnectConfig {
        max_attempts: 3,
        ..ReconnectConfig::default()
    };
    let mut r = start(
        paused(cfg),
        vec![Behavior::drop_after(10, DisconnectCode::NetworkLost)],
    );
    let criticals = criticals_to_end(&mut r).await;
    assert_eq!(attempt_numbers(&criticals), vec![1, 2, 3]);
    assert!(matches!(criticals.last(), Some(Critical::Disconnected(_))));
    assert_eq!(r.probe.attempts().len(), 4, "1 connect + 3 retries");
}

/// A connection that stayed up for the stable period gets a fresh budget.
#[tokio::test(start_paused = true)]
async fn a_stable_connection_resets_the_retry_budget() {
    let cfg = ReconnectConfig {
        max_attempts: 3,
        ..ReconnectConfig::default()
    };
    let mut r = start(
        paused(cfg),
        vec![
            Behavior::drop_after(10, DisconnectCode::NetworkLost),
            Behavior::drop_after(10, DisconnectCode::NetworkLost),
            // Stays up longer than the 30 s stable period.
            Behavior::drop_after(31_000, DisconnectCode::NetworkLost),
            Behavior::FailConnect {
                code: DisconnectCode::ConnectFailed,
                retryable: true,
            },
        ],
    );
    let criticals = criticals_to_end(&mut r).await;
    assert_eq!(attempt_numbers(&criticals), vec![1, 2, 1, 2, 3]);
}
