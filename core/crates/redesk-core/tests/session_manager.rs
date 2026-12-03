//! SessionManager end to end over the loopback connector: the real manager flow (stores, vault,
//! prompts, trust hook, state machine, event bus) with a scripted peer. Needs `test-connector`.

use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use redesk_core::events::{Critical, Sink, StateSnapshot, TrustBlockKind};
use redesk_core::ids::{ProfileId, SessionId};
use redesk_core::profile::{Profile, Protocol};
use redesk_core::prompt::{
    CredentialsPrompt, CredentialsReason, Prompt, PromptRequest, PromptResponse,
};
use redesk_core::session::loopback::{
    Behavior, Event, Harness, HarnessOptions, LoopbackConfig, LoopbackConnector, LoopbackProbe,
    TrustScript,
};
use redesk_core::session::{DisconnectCode, InputEvent, SessionAction, SessionState, ViewGeometry};
use redesk_core::trust::{Fingerprint, RdpSecurity, TrustDecision, TrustEndpoint, UserChoice};
use redesk_secrets::{HostBinding, SecretField, SecretKey, SecretStore, SecretString};
use tempfile::TempDir;

const HOST: &str = "rdp.test";

struct Rig {
    _dir: TempDir,
    h: Harness,
    probe: LoopbackProbe,
    profile: Profile,
}

fn rig(config: LoopbackConfig) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new(dir.path(), HarnessOptions::default());
    let connector = Arc::new(LoopbackConnector::new(config));
    let probe = connector.probe();
    h.manager.register_connector(connector);
    let profile = h.add_profile(Protocol::Rdp, HOST, "alice");
    Rig {
        _dir: dir,
        h,
        probe,
        profile,
    }
}

fn rdp() -> LoopbackConfig {
    LoopbackConfig::new(Protocol::Rdp)
}

fn trust_script(cert: &str, level: RdpSecurity, chain_valid: bool) -> Option<TrustScript> {
    let level = level.level();
    Some(TrustScript {
        cert: cert.into(),
        chain_valid,
        security_rank: level.rank,
        security_label: level.label,
    })
}

fn save_password(h: &Harness, profile: &Profile, password: &str) {
    let binding = HostBinding::new(&profile.host, profile.port, &profile.username);
    let key = SecretKey::new(&profile.id.to_string(), SecretField::Password, &binding).unwrap();
    h.secrets
        .save_bound(&key, &SecretString::from(password.to_owned()))
        .unwrap();
}

fn endpoint() -> TrustEndpoint {
    TrustEndpoint::new(Protocol::Rdp, HOST, 3389)
}

fn creds_response(user: &str, password: &str) -> PromptResponse {
    PromptResponse::Credentials {
        username: user.into(),
        password: Some(SecretString::from(password.to_owned())),
        domain: None,
        save: false,
    }
}

impl Rig {
    fn open(&self) -> SessionId {
        self.h
            .manager
            .open(self.profile.id, self.h.frames.clone())
            .unwrap()
    }

    /// Criticals of `id` up to the first `Connected` snapshot (criticals sent before a state are
    /// delivered no later than it).
    async fn criticals_until_connected(&mut self, id: SessionId) -> Vec<Critical> {
        let mut seen = Vec::new();
        loop {
            match self.h.next_event().await {
                Event::Critical(s, c) if s == id => seen.push(c),
                Event::State(s, snap) if s == id && snap.state == SessionState::Connected => {
                    return seen;
                }
                _ => {}
            }
        }
    }
}

async fn wait_until(mut cond: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !cond() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("condition not reached");
}

#[tokio::test]
async fn happy_path_states_title_size_input_and_close() {
    let mut r = rig(rdp());
    save_password(&r.h, &r.profile, "hunter2");
    let id = r.open();
    assert_eq!(r.h.manager.list().len(), 1);

    let snap = r.h.wait_state(id, &SessionState::Connected).await;
    assert_eq!(snap.size, Some((1024, 768)));
    assert_eq!(snap.title.as_ref().unwrap().text(), "Loopback Desktop");
    assert_eq!(
        r.h.transition_names(),
        ["connecting", "authenticating", "connected"]
    );
    let attempt = &r.probe.attempts()[0];
    assert_eq!(attempt.username, "alice");
    assert_eq!(attempt.password.as_deref(), Some("hunter2"));
    assert_eq!(
        attempt.server_name, HOST,
        "TLS/SPN name is the profile host"
    );
    assert_eq!(r.h.transports.targets()[0].server_name, HOST);
    assert_eq!(r.h.frames.sizes(), [(1024, 768)]);

    // Pointer moves coalesce, the key keeps its place; resize and action pass through.
    for x in 0..100 {
        r.h.manager
            .send_input(
                id,
                InputEvent::Pointer {
                    x: x as f32,
                    y: 1.0,
                    buttons: 0,
                },
            )
            .unwrap();
    }
    let key = InputEvent::Key {
        scancode: 0x1E,
        extended: false,
        down: true,
        text: None,
    };
    r.h.manager.send_input(id, key.clone()).unwrap();
    let geometry = ViewGeometry {
        width: 800,
        height: 600,
        scale_percent: 125,
    };
    r.h.manager.resize(id, geometry).unwrap();
    r.h.manager
        .action(id, SessionAction::SendCtrlAltDel)
        .unwrap();
    wait_until(|| !r.probe.actions().is_empty()).await;
    assert_eq!(
        r.probe.inputs(),
        [
            InputEvent::Pointer {
                x: 99.0,
                y: 1.0,
                buttons: 0
            },
            key
        ]
    );
    assert_eq!(r.probe.resizes(), [geometry]);
    assert_eq!(r.probe.actions(), [SessionAction::SendCtrlAltDel]);

    r.h.manager.close(id).unwrap();
    assert!(matches!(r.h.finish(id).await, Critical::Cancelled));
    assert_eq!(r.h.transition_names().last(), Some(&"cancelled"));
    wait_until(|| r.h.manager.list().is_empty()).await;
    assert!(r.h.manager.send_input(id, InputEvent::FocusLost).is_err());
}

#[tokio::test]
async fn open_fails_fast_for_unknown_profile_and_missing_connector() {
    let r = rig(rdp());
    let frames = r.h.frames.clone();
    assert!(r.h.manager.open(ProfileId::new(), frames.clone()).is_err());
    let vnc = r.h.add_profile(Protocol::Vnc, "vnc.test", "");
    let err = r.h.manager.open(vnc.id, frames).unwrap_err();
    assert_eq!(err.code(), redesk_core::ErrorCode::Unsupported);
    assert!(r.h.manager.list().is_empty());
}

#[tokio::test]
async fn unknown_cert_prompts_then_pins_and_second_connect_is_silent() {
    let mut cfg = rdp();
    cfg.trust = trust_script("server-a", RdpSecurity::HybridEx, false);
    let mut r = rig(cfg);
    save_password(&r.h, &r.profile, "pw");

    let id = r.open();
    let request =
        r.h.answer_prompt(id, PromptResponse::Trust(UserChoice::Accept))
            .await;
    assert!(matches!(
        request.prompt,
        Prompt::Trust(TrustDecision::Unknown { .. })
    ));
    r.h.wait_state(id, &SessionState::Connected).await;
    let record = r.h.trust.lookup(&endpoint()).unwrap();
    assert_eq!(
        record.pin.unwrap().fingerprint,
        Fingerprint::of_der(b"server-a")
    );
    assert_eq!(record.strongest, Some(RdpSecurity::HybridEx.level()));
    assert!(r.h.transition_names().contains(&"trust-check"));

    r.h.manager.close(id).unwrap();
    r.h.finish(id).await;
    let second = r.open();
    let criticals = r.criticals_until_connected(second).await;
    assert!(
        criticals.is_empty(),
        "pinned host must be silent: {criticals:?}"
    );
}

#[tokio::test]
async fn changed_certificate_blocks_until_deliberate_replace() {
    let mut cfg = rdp();
    cfg.trust = trust_script("new-cert", RdpSecurity::Hybrid, false);
    let mut r = rig(cfg);
    save_password(&r.h, &r.profile, "pw");
    let old = Fingerprint::of_der(b"old-cert");
    r.h.trust.record_pin(&endpoint(), old).unwrap();

    // A plain Accept must not replace the pin.
    let id = r.open();
    assert!(matches!(
        r.h.next_critical(id).await,
        Critical::TrustBlocked {
            kind: TrustBlockKind::Changed,
            ..
        }
    ));
    r.h.answer_prompt(id, PromptResponse::Trust(UserChoice::Accept))
        .await;
    let Critical::Disconnected(reason) = r.h.finish(id).await else {
        panic!("expected disconnect");
    };
    assert_eq!(reason.code, DisconnectCode::TrustRejected);
    assert!(!reason.retryable);
    assert_eq!(
        r.h.trust
            .lookup(&endpoint())
            .unwrap()
            .pin
            .unwrap()
            .fingerprint,
        old
    );

    // The second step (Replace with the decision's token) goes through.
    let id = r.open();
    let request =
        r.h.wait_for(|e| match e {
            Event::Critical(s, Critical::PromptRaised(req)) if *s == id => Some(req.clone()),
            _ => None,
        })
        .await;
    let Prompt::Trust(TrustDecision::Changed { token, .. }) = &request.prompt else {
        panic!("expected Changed prompt");
    };
    let replace = PromptResponse::Trust(UserChoice::Replace(token.clone()));
    r.h.manager
        .prompts()
        .respond(request.id, id, replace)
        .unwrap();
    r.h.wait_state(id, &SessionState::Connected).await;
    let pin = r.h.trust.lookup(&endpoint()).unwrap().pin.unwrap();
    assert_eq!(pin.fingerprint, Fingerprint::of_der(b"new-cert"));
}

#[tokio::test]
async fn weaker_security_is_blocked_as_downgrade() {
    let mut cfg = rdp();
    cfg.trust = trust_script("srv", RdpSecurity::Tls, false);
    let mut r = rig(cfg);
    save_password(&r.h, &r.profile, "pw");
    r.h.trust
        .record_pin(&endpoint(), Fingerprint::of_der(b"srv"))
        .unwrap();
    r.h.trust
        .record_security(&endpoint(), &RdpSecurity::HybridEx.level())
        .unwrap();

    let id = r.open();
    assert!(matches!(
        r.h.next_critical(id).await,
        Critical::TrustBlocked {
            kind: TrustBlockKind::Downgrade,
            ..
        }
    ));
    r.h.answer_prompt(id, PromptResponse::Trust(UserChoice::Reject))
        .await;
    let Critical::Disconnected(reason) = r.h.finish(id).await else {
        panic!("expected disconnect");
    };
    assert_eq!(reason.code, DisconnectCode::DowngradeBlocked);
    assert!(!reason.retryable);
    // Credentials never reached the "server" past the trust check.
    assert_eq!(
        r.h.trust.lookup(&endpoint()).unwrap().strongest,
        Some(RdpSecurity::HybridEx.level()),
        "memory is not lowered"
    );
    assert!(!r.h.transition_names().contains(&"authenticating"));
}

#[tokio::test]
async fn failed_auth_on_first_connect_ends_without_retry() {
    let mut cfg = rdp();
    cfg.attempts = vec![Behavior::FailAuth];
    let mut r = rig(cfg);
    save_password(&r.h, &r.profile, "wrong");
    let id = r.open();
    let Critical::Disconnected(reason) = r.h.finish(id).await else {
        panic!("expected disconnect");
    };
    assert_eq!(reason.code, DisconnectCode::AuthFailed);
    assert_eq!(r.probe.attempts().len(), 1);
    assert!(!r.h.transition_names().contains(&"reconnecting"));
}

#[tokio::test]
async fn an_accepted_certificate_is_remembered_even_when_the_login_fails() {
    // Review M2: the strongest-security memory must not wait for a fully successful connect,
    // or a later certificate-less offer for this host would not count as a downgrade.
    let mut cfg = rdp();
    cfg.trust = trust_script("server-a", RdpSecurity::HybridEx, false);
    cfg.attempts = vec![Behavior::FailAuth];
    let mut r = rig(cfg);
    save_password(&r.h, &r.profile, "wrong");
    let id = r.open();
    r.h.answer_prompt(id, PromptResponse::Trust(UserChoice::Accept))
        .await;
    let Critical::Disconnected(reason) = r.h.finish(id).await else {
        panic!("expected disconnect");
    };
    assert_eq!(reason.code, DisconnectCode::AuthFailed);
    assert_eq!(
        r.h.trust.lookup(&endpoint()).unwrap().strongest,
        Some(RdpSecurity::HybridEx.level())
    );
}

#[tokio::test]
async fn panic_in_connector_ends_only_that_session() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::new(dir.path(), HarnessOptions::default());
    let mut bad = LoopbackConfig::new(Protocol::Rdp);
    bad.attempts = vec![Behavior::Panic];
    h.manager
        .register_connector(Arc::new(LoopbackConnector::new(bad)));
    h.manager
        .register_connector(Arc::new(LoopbackConnector::new(LoopbackConfig::new(
            Protocol::Vnc,
        ))));
    let rdp_profile = h.add_profile(Protocol::Rdp, "boom.test", "u");
    let vnc_profile = h.add_profile(Protocol::Vnc, "ok.test", "");
    save_password(&h, &rdp_profile, "pw");
    save_password(&h, &vnc_profile, "pw");

    let id = h.manager.open(rdp_profile.id, h.frames.clone()).unwrap();
    let Critical::Disconnected(reason) = h.finish(id).await else {
        panic!("expected disconnect");
    };
    assert_eq!(reason.code, DisconnectCode::InternalError);
    assert!(!reason.retryable);

    let other = h.manager.open(vnc_profile.id, h.frames.clone()).unwrap();
    h.wait_state(other, &SessionState::Connected).await;
}

#[tokio::test]
async fn close_during_prompt_cancels_the_session_and_its_prompt() {
    let mut r = rig(rdp()); // no saved password: the session asks
    let id = r.open();
    let request =
        r.h.wait_for(|e| match e {
            Event::Critical(s, Critical::PromptRaised(req)) if *s == id => Some(req.clone()),
            _ => None,
        })
        .await;
    assert!(matches!(request.prompt, Prompt::Credentials(_)));
    assert_eq!(r.h.manager.prompts().pending_count(), 1);

    r.h.manager.close(id).unwrap();
    assert!(matches!(r.h.next_critical(id).await, Critical::PromptClosed(p) if p == request.id));
    assert!(matches!(r.h.next_critical(id).await, Critical::Cancelled));
    assert_eq!(r.h.manager.prompts().pending_count(), 0);
    assert!(
        r.h.manager
            .prompts()
            .respond(request.id, id, PromptResponse::Declined)
            .is_err()
    );
    assert_eq!(r.h.transition_names().last(), Some(&"cancelled"));
    assert!(r.probe.attempts().is_empty(), "no attempt completed");
}

#[tokio::test]
async fn trust_is_decided_before_the_password_is_asked_for() {
    let mut cfg = rdp();
    cfg.trust = trust_script("server-a", RdpSecurity::HybridEx, false);
    let mut r = rig(cfg); // no saved password
    let id = r.open();
    let first =
        r.h.answer_prompt(id, PromptResponse::Trust(UserChoice::Accept))
            .await;
    assert!(
        matches!(first.prompt, Prompt::Trust(_)),
        "{:?}",
        first.prompt
    );
    let second = r.h.answer_prompt(id, creds_response("alice", "pw")).await;
    assert!(matches!(second.prompt, Prompt::Credentials(_)));
    r.h.wait_state(id, &SessionState::Connected).await;
    assert_eq!(r.probe.attempts()[0].password.as_deref(), Some("pw"));
}

#[tokio::test]
async fn a_login_without_a_secret_never_touches_the_vault_or_prompts() {
    let mut cfg = rdp();
    cfg.needs_credentials = false;
    let mut r = rig(cfg); // no saved password, and none is needed
    let id = r.open();
    let criticals = r.criticals_until_connected(id).await;
    assert!(criticals.is_empty(), "no prompt expected: {criticals:?}");
    let attempt = &r.probe.attempts()[0];
    assert_eq!(
        (attempt.username.as_str(), attempt.password.as_deref()),
        ("alice", None)
    );
}

fn credentials_prompt(request: &PromptRequest) -> &CredentialsPrompt {
    let Prompt::Credentials(c) = &request.prompt else {
        panic!("expected credentials prompt, got {:?}", request.prompt);
    };
    c
}

#[tokio::test]
async fn host_change_never_offers_the_saved_password_to_the_new_host() {
    let mut r = rig(rdp());
    save_password(&r.h, &r.profile, "OLD-SECRET");

    let id = r.open();
    r.h.wait_state(id, &SessionState::Connected).await;
    assert_eq!(
        r.probe.attempts()[0].password.as_deref(),
        Some("OLD-SECRET")
    );
    r.h.manager.close(id).unwrap();
    r.h.finish(id).await;

    // Edit the host behind the vault's back (plain store save: the stale entry stays).
    let mut edited = r.profile.clone();
    edited.host = "evil.test".into();
    r.h.profiles.save(edited).unwrap();

    let id = r.open();
    let request =
        r.h.answer_prompt(id, creds_response("alice", "NEW-SECRET"))
            .await;
    assert_eq!(
        credentials_prompt(&request).reason,
        CredentialsReason::BindingChanged
    );
    r.h.wait_state(id, &SessionState::Connected).await;
    let attempt = &r.probe.attempts()[1];
    assert_eq!(attempt.password.as_deref(), Some("NEW-SECRET"));
    assert_eq!(attempt.server_name, "evil.test");
    assert!(
        r.probe
            .attempts()
            .iter()
            .skip(1)
            .all(|a| a.password.as_deref() != Some("OLD-SECRET"))
    );
}

#[tokio::test]
async fn profile_service_drops_stale_secrets_on_edit_and_cascades_on_delete() {
    let mut r = rig(rdp());
    save_password(&r.h, &r.profile, "OLD-SECRET");
    let id_text = r.profile.id.to_string();
    assert_eq!(r.h.secrets.list_for_profile(&id_text).unwrap().len(), 1);

    let mut edited = r.profile.clone();
    edited.host = "other.test".into();
    r.h.profile_service.save(edited).unwrap();
    assert!(r.h.secrets.list_for_profile(&id_text).unwrap().is_empty());
    let id = r.open();
    let request = r.h.answer_prompt(id, PromptResponse::Declined).await;
    assert_eq!(
        credentials_prompt(&request).reason,
        CredentialsReason::Missing
    );

    // Unrelated edits keep the secret; delete removes it.
    save_password(&r.h, &r.profile, "KEPT"); // binding of the original host: stale again
    let mut renamed = r.h.profiles.get(r.profile.id).unwrap();
    renamed.host = HOST.into();
    r.h.profile_service.save(renamed).unwrap();
    assert_eq!(r.h.secrets.list_for_profile(&id_text).unwrap().len(), 1);
    let mut renamed = r.h.profiles.get(r.profile.id).unwrap();
    renamed.name = "Renamed".into();
    r.h.profile_service.save(renamed).unwrap();
    assert_eq!(r.h.secrets.list_for_profile(&id_text).unwrap().len(), 1);
    r.h.profile_service.delete(r.profile.id).unwrap();
    assert!(r.h.secrets.list_for_profile(&id_text).unwrap().is_empty());
    assert!(r.h.profiles.get(r.profile.id).is_none());
}

/// Sink that blocks every delivery until the gate is opened.
struct GatedSink {
    open: Mutex<bool>,
    cv: Condvar,
    criticals: Mutex<Vec<Critical>>,
}

impl GatedSink {
    fn wait_open(&self) {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        while !*open {
            open = self.cv.wait(open).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

struct Gate(Arc<GatedSink>);

impl Sink<StateSnapshot, Critical> for Gate {
    fn deliver_state(&self, _: SessionId, _: StateSnapshot) {
        self.0.wait_open();
    }
    fn deliver_critical(&self, _: SessionId, event: Critical) {
        self.0.wait_open();
        self.0
            .criticals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }
}

#[tokio::test]
async fn blocked_event_sink_never_stalls_the_session() {
    let gate = Arc::new(GatedSink {
        open: Mutex::new(false),
        cv: Condvar::new(),
        criticals: Mutex::default(),
    });
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::with_sink(
        dir.path(),
        HarnessOptions::default(),
        Arc::new(Gate(gate.clone())),
    );
    let connector = Arc::new(LoopbackConnector::new(LoopbackConfig::new(Protocol::Rdp)));
    let probe = connector.probe();
    h.manager.register_connector(connector);
    let profile = h.add_profile(Protocol::Rdp, HOST, "alice");
    save_password(&h, &profile, "pw");

    let id = h.manager.open(profile.id, h.frames.clone()).unwrap();
    wait_until(|| {
        h.manager
            .list()
            .first()
            .is_some_and(|s| s.state == SessionState::Connected)
    })
    .await;
    let started = std::time::Instant::now();
    for i in 0..20_000 {
        h.manager
            .send_input(
                id,
                InputEvent::Wheel {
                    dx: 0,
                    dy: (i % 100) as i16,
                },
            )
            .unwrap();
    }
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "send_input must not block"
    );
    assert!(!probe.attempts().is_empty());

    h.manager.close(id).unwrap();
    wait_until(|| h.manager.list().is_empty()).await; // terminal events were published meanwhile
    assert!(
        gate.criticals.lock().unwrap().is_empty(),
        "sink is still blocked"
    );

    *gate.open.lock().unwrap() = true;
    gate.cv.notify_all();
    wait_until(|| {
        gate.criticals
            .lock()
            .unwrap()
            .iter()
            .any(|c| matches!(c, Critical::Cancelled))
    })
    .await;
}

fn graceful_rig(grace: Duration, attempts: Vec<Behavior>) -> (TempDir, Harness, LoopbackProbe) {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new(
        dir.path(),
        HarnessOptions {
            close_grace: grace,
            ..HarnessOptions::default()
        },
    );
    let mut cfg = rdp();
    cfg.attempts = attempts;
    let connector = Arc::new(LoopbackConnector::new(cfg));
    let probe = connector.probe();
    h.manager.register_connector(connector);
    (dir, h, probe)
}

async fn open_connected(h: &Harness) -> SessionId {
    let profile = h.add_profile(Protocol::Rdp, HOST, "alice");
    save_password(h, &profile, "pw");
    let id = h.manager.open(profile.id, h.frames.clone()).unwrap();
    wait_until(|| {
        h.manager
            .list()
            .iter()
            .any(|s| s.id == id && s.state == SessionState::Connected)
    })
    .await;
    id
}

#[tokio::test]
async fn close_asks_the_session_to_disconnect_gracefully_first() {
    let (_dir, mut h, probe) = graceful_rig(Duration::from_secs(5), vec![]);
    let id = open_connected(&h).await;
    let started = std::time::Instant::now();
    h.manager.close(id).unwrap();
    assert!(matches!(h.finish(id).await, Critical::Cancelled));
    assert_eq!(probe.disconnects(), 1, "the session saw a graceful request");
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "a cooperative session ends right away, not after the grace period"
    );
}

#[tokio::test]
async fn close_drops_a_session_that_ignores_the_disconnect_after_the_grace_period() {
    let grace = Duration::from_millis(300);
    let (_dir, mut h, probe) = graceful_rig(grace, vec![Behavior::stubborn()]);
    let id = open_connected(&h).await;
    let started = std::time::Instant::now();
    h.manager.close(id).unwrap();
    assert!(matches!(h.finish(id).await, Critical::Cancelled));
    assert_eq!(probe.disconnects(), 1);
    assert!(started.elapsed() >= grace, "waited for the grace period");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn close_all_and_wait_is_a_shutdown_barrier() {
    let (_dir, h, probe) = graceful_rig(Duration::from_secs(5), vec![]);
    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(open_connected(&h).await);
    }
    assert!(h.manager.close_all_and_wait(Duration::from_secs(10)).await);
    assert!(h.manager.list().is_empty(), "every session has finished");
    assert_eq!(probe.disconnects(), 3);

    // After the barrier nothing new starts.
    let profile = h.add_profile(Protocol::Rdp, "other.test", "bob");
    let refused = h.manager.open(profile.id, h.frames.clone());
    assert!(refused.is_err(), "no session may start after shutdown");
}

#[tokio::test]
async fn close_all_and_wait_reports_sessions_that_outlast_the_timeout() {
    let (_dir, h, _probe) = graceful_rig(Duration::from_secs(1), vec![Behavior::stubborn()]);
    open_connected(&h).await;
    assert!(
        !h.manager
            .close_all_and_wait(Duration::from_millis(100))
            .await
    );
    // The grace period still ends it; wait so the runtime shuts down cleanly.
    wait_until(|| h.manager.list().is_empty()).await;
}

#[tokio::test]
async fn open_hook_runs_before_the_session_can_publish_anything() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::new(dir.path(), HarnessOptions::default());
    let mut cfg = rdp();
    cfg.attempts = vec![Behavior::FailAuth];
    h.manager
        .register_connector(Arc::new(LoopbackConnector::new(cfg)));
    let profile = h.add_profile(Protocol::Rdp, HOST, "alice");
    save_password(&h, &profile, "pw");

    let hooked = Arc::new(Mutex::new(None));
    let slot = Arc::clone(&hooked);
    let id = h
        .manager
        .open_with_hook(profile.id, h.frames.clone(), move |id| {
            *slot.lock().unwrap() = Some(id);
        })
        .unwrap();
    assert_eq!(*hooked.lock().unwrap(), Some(id));
    assert!(matches!(h.finish(id).await, Critical::Disconnected(_)));
}
