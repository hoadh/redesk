//! Drives `RedeskCore` through the loopback connector with a recording listener, the same way
//! the C# shell does (real manager, bus, prompt broker, stores; only the protocol is scripted).
#![cfg(feature = "test-connector")]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use redesk_ffi::common_types::{FfiProtocol, FfiTrustEndpoint};
use redesk_ffi::core_api::{CoreConfig, RedeskCore, start_test_core};
use redesk_ffi::errors::{CoreError, ListenerError};
use redesk_ffi::events_api::{EventListener, FfiEvent, FfiProfileChangeKind};
use redesk_ffi::prompt_types::{FfiPrompt, FfiPromptResponse, FfiTrustChoice, FfiTrustKind};
use redesk_ffi::runtime::runtime;
use redesk_ffi::session_api::SessionApi;
use redesk_ffi::session_types::{FfiInputEvent, FfiInputResult, FfiSessionState};

struct Recorder(Mutex<Sender<FfiEvent>>);

impl EventListener for Recorder {
    fn on_event(&self, event: FfiEvent) -> Result<(), ListenerError> {
        let _ = self.0.lock().unwrap().send(event);
        Ok(())
    }
}

struct Rig {
    core: Arc<RedeskCore>,
    events: Receiver<FfiEvent>,
    /// Events skipped by `wait` and kept for later waits: sessions run concurrently, so their
    /// events interleave in any order (dropping them made later waits time out).
    backlog: RefCell<VecDeque<FfiEvent>>,
    _dir: tempfile::TempDir,
}

fn rig(connector_toml: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let (tx, events) = channel();
    let config = CoreConfig {
        roaming_dir: Some(dir.path().join("roaming").to_string_lossy().into_owned()),
        local_dir: Some(dir.path().join("local").to_string_lossy().into_owned()),
        use_memory_secret_store: true,
        init_logging: false,
    };
    let core = runtime()
        .block_on(start_test_core(config, Box::new(Recorder(Mutex::new(tx)))))
        .unwrap();
    core.register_test_connector(connector_toml.to_owned())
        .unwrap();
    Rig {
        core,
        events,
        backlog: RefCell::new(VecDeque::new()),
        _dir: dir,
    }
}

impl Rig {
    /// Next event matching `pick` within 10 s. Earlier skipped events are checked first (in
    /// arrival order); events that do not match stay in the backlog for later waits.
    fn wait<T>(&self, mut pick: impl FnMut(&FfiEvent) -> Option<T>) -> T {
        {
            let mut backlog = self.backlog.borrow_mut();
            if let Some(pos) = backlog.iter().position(|e| pick(e).is_some()) {
                let event = backlog.remove(pos).expect("position is in range");
                return pick(&event).expect("matched above");
            }
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self
                .events
                .recv_timeout(left)
                .expect("timed out waiting for an event");
            if let Some(found) = pick(&event) {
                return found;
            }
            self.backlog.borrow_mut().push_back(event);
        }
    }

    /// Every event received so far that no `wait` consumed (backlog first, then the channel).
    fn drain(&self) -> Vec<FfiEvent> {
        let mut all: Vec<FfiEvent> = self.backlog.borrow_mut().drain(..).collect();
        all.extend(self.events.try_iter());
        all
    }

    fn wait_connected(&self, session: u64) {
        self.wait(|e| match e {
            FfiEvent::StateChanged {
                session: s,
                state: FfiSessionState::Connected,
                ..
            } if *s == session => Some(()),
            _ => None,
        });
    }

    fn wait_prompt(&self, session: u64) -> (u64, FfiPrompt) {
        self.wait(|e| match e {
            FfiEvent::PromptRaised {
                session: s,
                prompt_id,
                prompt,
            } if *s == session => Some((*prompt_id, prompt.clone())),
            _ => None,
        })
    }

    fn add_profile(&self, host: &str) -> String {
        let profiles = self.core.profiles();
        let mut p = profiles.new_profile("test".into(), FfiProtocol::Rdp, host.into());
        p.username = "alice".into();
        runtime().block_on(profiles.save(p)).unwrap().id
    }

    fn open(&self, profile: &str) -> u64 {
        runtime()
            .block_on(self.core.sessions().open(profile.to_owned()))
            .unwrap()
    }
}

/// Answers the credentials prompt of `session` with `text` as the password.
fn answer_password(
    rig: &Rig,
    session: u64,
    prompt_id: u64,
    text: &str,
    save: bool,
) -> Result<(), CoreError> {
    rig.core.prompts().respond_credentials(
        session,
        prompt_id,
        "alice".into(),
        Some(text.into()),
        None,
        save,
    )
}

#[test]
fn credentials_prompt_save_and_second_session_connects_silently() {
    let rig = rig("protocol = \"rdp\"");
    let profile = rig.add_profile("10.0.0.1");
    rig.wait(|e| match e {
        FfiEvent::ProfilesChanged {
            kind: FfiProfileChangeKind::Saved,
            profile_id,
        } if profile_id.as_deref() == Some(profile.as_str()) => Some(()),
        _ => None,
    });

    let s1 = rig.open(&profile);
    let (prompt_id, prompt) = rig.wait_prompt(s1);
    assert!(matches!(prompt, FfiPrompt::Credentials { .. }));
    answer_password(&rig, s1, prompt_id, "CANARY-pw", true).unwrap();
    rig.wait_connected(s1);
    assert_eq!(
        rig.core.sessions().send_input(s1, FfiInputEvent::FocusLost),
        FfiInputResult::Queued
    );
    rig.core.sessions().close(s1).unwrap();
    rig.wait(|e| matches!(e, FfiEvent::Cancelled { session } if *session == s1).then_some(()));

    // Saved password: the next session connects without asking.
    let s2 = rig.open(&profile);
    rig.wait_connected(s2);
    assert_eq!(rig.core.prompts().pending_count(), 0);
    rig.core.sessions().close_all();
    rig.wait(|e| matches!(e, FfiEvent::Cancelled { session } if *session == s2).then_some(()));
    let stats = rig.core.event_stats();
    assert_eq!(stats.listener_errors, 0);
    assert!(stats.delivered > 4);
}

#[test]
fn prompt_answers_are_validated() {
    let rig = rig("protocol = \"rdp\"");
    let profile = rig.add_profile("10.0.0.2");
    let s = rig.open(&profile);
    let (prompt_id, _) = rig.wait_prompt(s);
    let prompts = rig.core.prompts();

    // Another session, wrong kind, unknown prompt: rejected; the prompt stays pending.
    assert!(matches!(
        answer_password(&rig, s + 1000, prompt_id, "x", false),
        Err(CoreError::InvalidInput { .. })
    ));
    assert!(matches!(
        prompts.respond_passphrase(s, prompt_id, "x".into()),
        Err(CoreError::InvalidInput { .. })
    ));
    assert!(matches!(
        prompts.respond_keyboard_interactive(s, prompt_id, vec!["x".into()]),
        Err(CoreError::InvalidInput { .. })
    ));
    assert!(matches!(
        prompts.respond(s, prompt_id, FfiPromptResponse::Ack),
        Err(CoreError::InvalidInput { .. })
    ));
    assert!(matches!(
        answer_password(&rig, s, prompt_id + 1000, "x", false),
        Err(CoreError::NotFound { .. })
    ));
    assert!(matches!(
        answer_password(&rig, s, prompt_id, &"x".repeat(5000), false),
        Err(CoreError::InvalidInput { .. })
    ));
    assert_eq!(prompts.pending_count(), 1);

    answer_password(&rig, s, prompt_id, "pw", false).unwrap();
    rig.wait_connected(s);
    // Answered once only.
    assert!(matches!(
        answer_password(&rig, s, prompt_id, "pw", false),
        Err(CoreError::NotFound { .. })
    ));
    rig.core.sessions().close(s).unwrap();
}

#[test]
fn closing_a_session_with_a_pending_prompt_closes_the_prompt() {
    let rig = rig("protocol = \"rdp\"");
    let profile = rig.add_profile("10.0.0.3");
    let s = rig.open(&profile);
    let (prompt_id, _) = rig.wait_prompt(s);
    rig.core.sessions().close(s).unwrap();
    rig.wait(|e| match e {
        FfiEvent::PromptClosed {
            session,
            prompt_id: p,
        } if *session == s && *p == prompt_id => Some(()),
        _ => None,
    });
    rig.wait(|e| matches!(e, FfiEvent::Cancelled { session } if *session == s).then_some(()));
    assert!(matches!(
        answer_password(&rig, s, prompt_id, "x", false),
        Err(CoreError::NotFound { .. })
    ));
}

#[test]
fn trust_pin_then_changed_key_needs_replace() {
    let script = |cert: &str| {
        format!(
            "protocol = \"rdp\"\n[trust]\ncert = \"{cert}\"\nchain_valid = false\n\
             security_rank = 3\nsecurity_label = \"hybrid-ex\"\n"
        )
    };
    let rig = rig(&script("server-a"));
    let profile = rig.add_profile("trust.example.com");
    let endpoint = FfiTrustEndpoint {
        protocol: FfiProtocol::Rdp,
        host: "trust.example.com".into(),
        port: 3389,
    };
    let trust = rig.core.trust();

    // Unknown certificate: accept pins it. Trust is decided before the password is asked for
    // (credentials are resolved lazily, after the trust check).
    let s1 = rig.open(&profile);
    let (pid, prompt) = rig.wait_prompt(s1);
    let FfiPrompt::Trust { decision } = prompt else {
        panic!("expected a trust prompt, got {prompt:?}");
    };
    assert_eq!(decision.kind, FfiTrustKind::Unknown);
    rig.core
        .prompts()
        .respond(
            s1,
            pid,
            FfiPromptResponse::Trust {
                choice: FfiTrustChoice::Accept,
            },
        )
        .unwrap();
    let (pid, prompt) = rig.wait_prompt(s1);
    assert!(matches!(prompt, FfiPrompt::Credentials { .. }));
    answer_password(&rig, s1, pid, "pw", true).unwrap();
    rig.wait_connected(s1);
    rig.core.sessions().close(s1).unwrap();
    let record = runtime()
        .block_on(trust.lookup(endpoint.clone()))
        .unwrap()
        .expect("pin stored");
    assert!(record.pinned_fingerprint.is_some());

    // A different certificate: blocked; Accept is refused, Replace continues.
    rig.core
        .register_test_connector(script("server-b"))
        .unwrap();
    let s2 = rig.open(&profile);
    rig.wait(|e| {
        matches!(e, FfiEvent::TrustBlocked { session, .. } if *session == s2).then_some(())
    });
    let (pid, prompt) = rig.wait_prompt(s2);
    let FfiPrompt::Trust { decision } = prompt else {
        panic!("expected a trust prompt");
    };
    assert_eq!(decision.kind, FfiTrustKind::Changed);
    assert_ne!(decision.fingerprint, decision.old_fingerprint);
    let accept = FfiPromptResponse::Trust {
        choice: FfiTrustChoice::Accept,
    };
    assert!(rig.core.prompts().respond(s2, pid, accept).is_err());
    rig.core
        .prompts()
        .respond(
            s2,
            pid,
            FfiPromptResponse::Trust {
                choice: FfiTrustChoice::Replace,
            },
        )
        .unwrap();
    rig.wait_connected(s2);

    // Forgetting makes the next connection ask again.
    assert!(runtime().block_on(trust.forget(endpoint.clone())).unwrap());
    assert!(
        runtime()
            .block_on(trust.lookup(endpoint))
            .unwrap()
            .is_none()
    );
    rig.core.sessions().close_all();
}

#[test]
fn unknown_session_and_bad_arguments_are_errors_not_panics() {
    let rig = rig("protocol = \"rdp\"");
    let sessions = rig.core.sessions();
    // Racing the end of a session is normal: enqueue calls are no-ops, never errors.
    sessions.close(424_242).unwrap();
    sessions.resize(424_242, 800, 600, 100).unwrap();
    sessions.set_grab(424_242, true).unwrap();
    sessions.detach(424_242).unwrap();
    assert_eq!(
        sessions.send_input(424_242, FfiInputEvent::FocusLost),
        FfiInputResult::SessionGone
    );
    assert_eq!(
        sessions.send_text(424_242, "x".into()),
        FfiInputResult::SessionGone
    );
    assert_eq!(
        sessions.send_text(424_242, "x".repeat(5000)),
        FfiInputResult::Rejected
    );
    assert!(matches!(
        runtime().block_on(sessions.prepare_view(424_242)),
        Err(CoreError::NotFound { .. })
    ));
    assert!(matches!(
        sessions.bind_panel(424_242, 1, 800, 600, 100),
        Err(CoreError::NotFound { .. })
    ));
    assert!(matches!(
        sessions.resize(1, 0, 0, 100),
        Err(CoreError::InvalidInput { .. })
    ));
    assert!(matches!(
        runtime().block_on(sessions.open("not-a-uuid".into())),
        Err(CoreError::InvalidInput { .. })
    ));
    assert!(matches!(
        runtime().block_on(sessions.open(uuid_like())),
        Err(CoreError::NotFound { .. })
    ));
}

fn uuid_like() -> String {
    "00000000-0000-4000-8000-000000000001".to_owned()
}

// Needs the Windows D3D presenter (WARP); other platforms have no view backend (NullShell).
#[cfg(windows)]
#[test]
fn attach_and_detach_switch_the_view_without_disturbing_the_session() {
    let rig = rig("protocol = \"rdp\"");
    let profile = rig.add_profile("10.0.0.9");
    let s = rig.open(&profile);
    let (pid, _) = rig.wait_prompt(s);
    answer_password(&rig, s, pid, "pw", false).unwrap();
    rig.wait_connected(s);

    let sessions = rig.core.sessions();
    assert!(!sessions.view_stats(s).unwrap().attached);
    assert!(sessions.bind_panel(s, 0, 800, 600, 100).is_err());
    assert!(
        matches!(
            sessions.bind_panel(s, 1, 800, 600, 100),
            Err(CoreError::InvalidInput { .. })
        ),
        "binding before prepare_view is rejected before the pointer is used"
    );
    runtime().block_on(sessions.prepare_view(s)).unwrap();
    runtime().block_on(sessions.prepare_view(s)).unwrap(); // idempotent
    assert!(sessions.presenter_stats(s).is_some());
    assert!(sessions.view_stats(s).unwrap().attached);
    sessions.set_grab(s, true).unwrap();
    sessions.detach(s).unwrap();
    assert!(!sessions.view_stats(s).unwrap().attached);
    assert_eq!(sessions.list().len(), 1);
    sessions.close(s).unwrap();
}

/// Connects `n` sessions of one profile (saved password, so no prompts).
fn open_connected(rig: &Rig, profile: &str, n: usize) -> Vec<u64> {
    let ids: Vec<u64> = (0..n).map(|_| rig.open(profile)).collect();
    for id in &ids {
        rig.wait_connected(*id);
    }
    ids
}

fn save_password_by_session(rig: &Rig, profile: &str) {
    let s = rig.open(profile);
    let (pid, _) = rig.wait_prompt(s);
    answer_password(rig, s, pid, "pw", true).unwrap();
    rig.wait_connected(s);
    rig.core.sessions().close(s).unwrap();
    rig.wait(|e| matches!(e, FfiEvent::Cancelled { session } if *session == s).then_some(()));
}

#[test]
fn parallel_opens_never_lose_the_view_slot_of_a_live_session() {
    let rig = rig("protocol = \"rdp\"");
    let profile = rig.add_profile("10.0.0.20");
    save_password_by_session(&rig, &profile);

    let sessions = rig.core.sessions();
    let mut all = Vec::new();
    for _ in 0..100 {
        let ids: Vec<u64> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        runtime()
                            .block_on(sessions.open(profile.clone()))
                            .expect("open")
                    })
                })
                .collect();
            workers.into_iter().map(|w| w.join().unwrap()).collect()
        });
        // Every live session still has its slot (view_stats is None for a lost slot).
        for id in &ids {
            assert!(
                sessions.view_stats(*id).is_some(),
                "session {id} lost its view slot"
            );
        }
        all.extend(ids);
    }
    for id in &all {
        assert!(
            sessions.view_stats(*id).is_some(),
            "session {id} lost its slot"
        );
    }
    sessions.close_all();
}

#[test]
fn view_slot_is_freed_when_the_session_ends_and_after_detach_when_a_view_is_shown() {
    let rig = rig("protocol = \"rdp\"");
    let profile = rig.add_profile("10.0.0.21");
    save_password_by_session(&rig, &profile);
    let sessions = rig.core.sessions();

    let plain = open_connected(&rig, &profile, 1)[0];
    let shown = open_connected(&rig, &profile, 1)[0];
    runtime().block_on(sessions.prepare_view(shown)).unwrap();
    sessions.close(plain).unwrap();
    sessions.close(shown).unwrap();
    rig.wait(|e| matches!(e, FfiEvent::Cancelled { session } if *session == plain).then_some(()));
    rig.wait(|e| matches!(e, FfiEvent::Cancelled { session } if *session == shown).then_some(()));

    assert!(sessions.view_stats(plain).is_none(), "no view: slot freed");
    assert!(
        sessions.view_stats(shown).is_some(),
        "attached view keeps the slot until detach"
    );
    sessions.detach(shown).unwrap();
    assert!(sessions.view_stats(shown).is_none());
}

#[test]
fn dropping_the_core_wrapper_does_not_close_sessions_held_through_a_sub_api() {
    let rig = rig("protocol = \"rdp\"");
    let profile = rig.add_profile("10.0.0.22");
    save_password_by_session(&rig, &profile);
    let session = open_connected(&rig, &profile, 1)[0];

    // A shell that keeps only `Sessions()`; the GC finalizes the RedeskCore wrapper.
    let sessions: Arc<SessionApi> = rig.core.sessions();
    let Rig {
        core,
        events: _events,
        backlog: _backlog,
        _dir,
    } = rig;
    drop(core);

    std::thread::sleep(Duration::from_millis(300));
    let listed = sessions.list();
    assert_eq!(listed.len(), 1, "session must survive the wrapper");
    assert!(matches!(listed[0].state, FfiSessionState::Connected));
    assert_eq!(
        sessions.send_input(session, FfiInputEvent::FocusLost),
        FfiInputResult::Queued
    );
    assert!(runtime().block_on(sessions.shutdown(10_000)));
    assert!(sessions.list().is_empty());
}

#[test]
fn shutdown_closes_gracefully_flushes_events_and_refuses_new_sessions() {
    let rig = rig("protocol = \"rdp\"");
    let profile = rig.add_profile("10.0.0.23");
    save_password_by_session(&rig, &profile);
    let ids = open_connected(&rig, &profile, 3);

    assert!(runtime().block_on(rig.core.shutdown(10_000)));
    // Flushed: every Cancelled is already in the listener channel when shutdown returns.
    let mut cancelled = Vec::new();
    for event in rig.drain() {
        if let FfiEvent::Cancelled { session } = event {
            cancelled.push(session);
        }
    }
    for id in &ids {
        assert!(
            cancelled.contains(id),
            "no Cancelled for {id}: {cancelled:?}"
        );
    }
    let counts = rig
        .core
        .test_connector_counts(FfiProtocol::Rdp)
        .expect("connector registered");
    assert!(
        counts.disconnects >= 3,
        "graceful disconnect requests: {counts:?}"
    );
    assert!(
        runtime()
            .block_on(rig.core.sessions().open(profile.clone()))
            .is_err(),
        "no session after shutdown"
    );
}

#[test]
fn a_core_on_real_transports_refuses_the_test_connector() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, _events) = channel();
    let config = CoreConfig {
        roaming_dir: Some(dir.path().join("roaming").to_string_lossy().into_owned()),
        local_dir: Some(dir.path().join("local").to_string_lossy().into_owned()),
        use_memory_secret_store: true,
        init_logging: false,
    };
    let core = runtime()
        .block_on(redesk_ffi::core_api::start_core(
            config,
            Box::new(Recorder(Mutex::new(tx))),
        ))
        .unwrap();
    assert!(matches!(
        core.register_test_connector("protocol = \"rdp\"".into()),
        Err(CoreError::Unsupported { .. })
    ));
}

// Needs the Windows D3D presenter (WARP); other platforms have no view backend (NullShell).
#[cfg(windows)]
#[test]
fn loopback_test_pattern_reaches_the_presenter_and_input_is_mapped() {
    let rig = rig("protocol = \"rdp\"\nframes_fps = 60\nwidth = 640\nheight = 360");
    let profile = rig.add_profile("10.0.0.30");
    save_password_by_session(&rig, &profile);
    let sessions = rig.core.sessions();
    let s = open_connected(&rig, &profile, 1)[0];

    // Step 1 of showing the session: the presenter view exists and receives the frames. (The
    // panel itself can only be bound on a UI thread; that part is covered by the C# smoke.)
    runtime().block_on(sessions.prepare_view(s)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let stats = loop {
        let stats = sessions.presenter_stats(s).expect("view is prepared");
        if stats.updates_accepted >= 5 {
            break stats;
        }
        assert!(
            Instant::now() < deadline,
            "no frames reached the canvas: {stats:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(stats.attaches, 0, "no panel was bound");
    let counts = rig
        .core
        .test_connector_counts(FfiProtocol::Rdp)
        .expect("probe");
    assert!(counts.frames >= 5, "{counts:?}");
    assert!(sessions.view_stats(s).unwrap().frames >= 5);

    // Keys go through the wire mapping: an unmappable scancode never reaches the session.
    let key = |scancode| FfiInputEvent::Key {
        scancode,
        extended: false,
        down: true,
    };
    assert_eq!(sessions.send_input(s, key(0x1E)), FfiInputResult::Queued);
    assert_eq!(sessions.send_input(s, key(0)), FfiInputResult::Ignored);
    assert_eq!(
        sessions.send_input(
            s,
            FfiInputEvent::Pointer {
                x: f32::NAN,
                y: 0.0,
                buttons: 0
            }
        ),
        FfiInputResult::Rejected
    );
    sessions.set_focused(Some(s));
    sessions.set_focused(None);
    sessions.set_fullscreen(s, false);

    sessions.detach(s).unwrap();
    assert!(sessions.presenter_stats(s).is_none(), "view released");
    sessions.close(s).unwrap();
}
