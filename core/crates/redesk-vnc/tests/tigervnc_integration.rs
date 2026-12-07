//! Auth matrix, trust and resize against the docker servers (`tests/servers/vnc`).
//! Run: `docker compose -f tests/servers/compose.yml up -d --build --wait`, then
//! `REDESK_TEST_SERVERS=1 cargo test -p redesk-vnc --test tigervnc_integration -- --include-ignored`.

mod live;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use live::*;
use redesk_core::profile::VncAuthMode;
use redesk_core::session::{DisconnectCode, InputEvent, SessionAction, ViewGeometry};
use redesk_vnc::VncConnector;

fn connector_with_ca() -> VncConnector {
    VncConnector::with_extra_roots(vec![test_ca()])
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn none_security_connects_and_streams_frames() {
    require_servers!();
    let _geometry = lock_shared_desktop_geometry().await;
    let mut lab = Lab::new(VncConnector::new());
    let p = lab.profile(PORT_NONE, VncAuthMode::None, "", |_| {});
    let (id, outcome) = lab.open(&p, &Answers::none()).await;
    let Outcome::Connected(snap) = outcome else {
        panic!("expected a connection");
    };
    assert_eq!(snap.size, Some((1280, 800)));
    lab.wait_frame().await;
    assert!(
        lab.prompts_seen.is_empty(),
        "None security must never prompt"
    );
    lab.manager.close(id).unwrap();
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn vnc_auth_with_opt_in_prompts_for_the_password() {
    require_servers!();
    let mut lab = Lab::new(VncConnector::new());
    let p = lab.profile(PORT_VNCAUTH, VncAuthMode::Password, "", |s| {
        s.allow_unencrypted = true
    });
    let (id, outcome) = lab.open(&p, &Answers::password(PASSWORD)).await;
    assert!(matches!(outcome, Outcome::Connected(_)));
    assert_eq!(lab.prompts_seen, ["credentials"]);
    lab.wait_frame().await;
    lab.manager.close(id).unwrap();
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn wrong_vnc_password_is_auth_failed_and_not_retried() {
    require_servers!();
    let mut lab = Lab::new(VncConnector::new());
    let p = lab.profile(PORT_VNCAUTH, VncAuthMode::Password, "", |s| {
        s.allow_unencrypted = true
    });
    let (_, outcome) = lab.open(&p, &Answers::password("nope-nop")).await;
    let Outcome::Failed(r) = outcome else {
        panic!("expected failure");
    };
    assert_eq!(r.code, DisconnectCode::AuthFailed);
    assert!(!r.retryable);
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn vnc_auth_without_tls_or_opt_in_is_refused_before_any_prompt() {
    require_servers!();
    let mut lab = Lab::new(VncConnector::new());
    let p = lab.profile(PORT_VNCAUTH, VncAuthMode::Password, "", |_| {});
    let (_, outcome) = lab.open(&p, &Answers::none()).await;
    let Outcome::Failed(r) = outcome else {
        panic!("expected refusal");
    };
    assert_eq!(r.code, DisconnectCode::TrustRejected);
    assert_eq!(r.message_key, "disconnect.vnc.unencrypted_refused");
    assert!(lab.prompts_seen.is_empty());
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn none_only_server_vs_password_profile_aborts() {
    require_servers!();
    let mut lab = Lab::new(VncConnector::new());
    let p = lab.profile(PORT_NONE, VncAuthMode::Password, "", |s| {
        s.allow_unencrypted = true
    });
    let (_, outcome) = lab.open(&p, &Answers::none()).await;
    let Outcome::Failed(r) = outcome else {
        panic!("a server without authentication must be refused");
    };
    assert_eq!(r.code, DisconnectCode::TrustRejected);
    assert_eq!(r.message_key, "disconnect.vnc.auth_stripped");
    assert!(lab.prompts_seen.is_empty());
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn x509_plain_with_pinned_ca_then_second_connect_needs_no_trust_prompt() {
    require_servers!();
    let mut lab = Lab::new(connector_with_ca());
    let p = lab.profile(PORT_X509PLAIN, VncAuthMode::Password, USER, |_| {});
    let (id, outcome) = lab.open(&p, &Answers::password(PASSWORD)).await;
    assert!(matches!(outcome, Outcome::Connected(_)), "x509plain");
    // CA-valid certificate: one first-connect confirmation, then the credentials.
    assert_eq!(lab.prompts_seen, ["trust", "credentials"]);
    lab.wait_frame().await;
    lab.manager.close(id).unwrap();
    lab.finish(id).await;

    lab.prompts_seen.clear();
    let (id, outcome) = lab.open(&p, &Answers::password(PASSWORD)).await;
    assert!(matches!(outcome, Outcome::Connected(_)));
    assert_eq!(
        lab.prompts_seen,
        ["credentials"],
        "confirmed host is trusted silently"
    );
    lab.manager.close(id).unwrap();
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn x509_vnc_and_x509_none_connect() {
    require_servers!();
    let mut lab = Lab::new(connector_with_ca());
    let p = lab.profile(PORT_X509VNC, VncAuthMode::Password, "", |_| {});
    let (id, outcome) = lab.open(&p, &Answers::password(PASSWORD)).await;
    assert!(matches!(outcome, Outcome::Connected(_)), "x509vnc");
    lab.manager.close(id).unwrap();

    let p = lab.profile(PORT_X509NONE, VncAuthMode::None, "", |_| {});
    lab.prompts_seen.clear();
    let (id, outcome) = lab.open(&p, &Answers::none()).await;
    assert!(matches!(outcome, Outcome::Connected(_)), "x509none");
    assert_eq!(
        lab.prompts_seen,
        ["trust"],
        "no credentials prompt for X509None"
    );
    lab.manager.close(id).unwrap();
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn x509_with_unknown_ca_still_asks_the_user_and_rejects_cleanly() {
    require_servers!();
    let mut lab = Lab::new(VncConnector::new()); // CA not trusted
    let p = lab.profile(PORT_X509VNC, VncAuthMode::Password, "", |_| {});
    let answers = Answers {
        password: None,
        accept_trust: false,
    };
    let (_, outcome) = lab.open(&p, &answers).await;
    let Outcome::Failed(r) = outcome else {
        panic!("rejected certificate must end the attempt");
    };
    assert_eq!(r.code, DisconnectCode::TrustRejected);
    assert_eq!(
        lab.prompts_seen,
        ["trust"],
        "no credential prompt before trust"
    );
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn anonymous_tls_only_server_is_refused_with_a_clear_error() {
    require_servers!();
    let mut lab = Lab::new(VncConnector::new());
    let p = lab.profile(PORT_TLSVNC, VncAuthMode::Password, "", |s| {
        s.allow_unencrypted = true
    });
    let (_, outcome) = lab.open(&p, &Answers::none()).await;
    let Outcome::Failed(r) = outcome else {
        panic!("anonymous TLS must be refused");
    };
    assert_eq!(r.code, DisconnectCode::TrustRejected);
    assert_eq!(r.message_key, "disconnect.vnc.anon_tls_unsupported");
    assert!(!r.retryable);
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn vencrypt_plain_256_is_refused() {
    require_servers!();
    let mut lab = Lab::new(VncConnector::new());
    let p = lab.profile(PORT_PLAIN, VncAuthMode::Password, USER, |s| {
        s.allow_unencrypted = true
    });
    let (_, outcome) = lab.open(&p, &Answers::none()).await;
    let Outcome::Failed(r) = outcome else {
        panic!("VeNCrypt Plain must be refused");
    };
    assert_eq!(r.code, DisconnectCode::TrustRejected);
    assert_eq!(r.message_key, "disconnect.vnc.plain_refused");
    assert!(lab.prompts_seen.is_empty());
}

/// TCP forwarder whose target can be switched: the same `host:port` endpoint first fronts an
/// X509 server and later a VNC-auth-only server.
async fn switchable_proxy(target: Arc<Mutex<u16>>) -> u16 {
    let listener = tokio::net::TcpListener::bind((HOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut inbound, _)) = listener.accept().await else {
                return;
            };
            let to = *target.lock().unwrap();
            tokio::spawn(async move {
                if let Ok(mut outbound) = tokio::net::TcpStream::connect((HOST, to)).await {
                    let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                }
            });
        }
    });
    port
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn x509_host_later_offering_only_vnc_auth_is_a_blocked_downgrade() {
    require_servers!();
    let target = Arc::new(Mutex::new(PORT_X509VNC));
    let port = switchable_proxy(target.clone()).await;
    let mut lab = Lab::new(connector_with_ca());
    let p = lab.profile(port, VncAuthMode::Password, "", |s| {
        s.allow_unencrypted = true
    });

    let (id, outcome) = lab.open(&p, &Answers::password(PASSWORD)).await;
    assert!(
        matches!(outcome, Outcome::Connected(_)),
        "first connect over X509"
    );
    lab.manager.close(id).unwrap();
    lab.finish(id).await;

    *target.lock().unwrap() = PORT_VNCAUTH; // a man in the middle strips the certificate
    lab.prompts_seen.clear();
    let answers = Answers {
        password: Some(PASSWORD.into()),
        accept_trust: false,
    };
    let (_, outcome) = lab.open(&p, &answers).await;
    let Outcome::Failed(r) = outcome else {
        panic!("downgrade must not connect");
    };
    assert_eq!(r.code, DisconnectCode::DowngradeBlocked);
    assert_eq!(
        lab.prompts_seen,
        ["trust"],
        "blocked before the password prompt"
    );
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn extended_desktop_size_resize_20_iterations_under_one_second() {
    require_servers!();
    let _geometry = lock_shared_desktop_geometry().await;
    let mut lab = Lab::new(VncConnector::new());
    let p = lab.profile(PORT_NONE, VncAuthMode::None, "", |_| {});
    let (id, outcome) = lab.open(&p, &Answers::none()).await;
    assert!(matches!(outcome, Outcome::Connected(_)));
    lab.wait_frame().await;
    for i in 0..20u32 {
        let (w, h) = if i % 2 == 0 {
            (1024, 640)
        } else {
            (1100 + i * 4, 700 + i * 2)
        };
        let before = Instant::now();
        lab.manager
            .resize(
                id,
                ViewGeometry {
                    width: w,
                    height: h,
                    scale_percent: 100,
                },
            )
            .unwrap();
        wait_until(
            || lab.frames.sizes().last() == Some(&(w, h)),
            Duration::from_secs(1),
            &format!("resize {i} to {w}x{h}"),
        )
        .await;
        assert!(before.elapsed() < Duration::from_secs(1));
    }
    // Leave the shared server at its original size for the other tests.
    lab.manager
        .resize(
            id,
            ViewGeometry {
                width: 1280,
                height: 800,
                scale_percent: 100,
            },
        )
        .unwrap();
    wait_until(
        || lab.frames.sizes().last() == Some(&(1280, 800)),
        Duration::from_secs(2),
        "restore size",
    )
    .await;
    lab.manager.close(id).unwrap();
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn input_clipboard_and_refresh_do_not_break_the_session() {
    require_servers!();
    let mut lab = Lab::new(VncConnector::new());
    let p = lab.profile(PORT_NONE, VncAuthMode::None, "", |_| {});
    let (id, outcome) = lab.open(&p, &Answers::none()).await;
    assert!(matches!(outcome, Outcome::Connected(_)));
    lab.wait_frame().await;
    let m = &lab.manager;
    m.send_input(
        id,
        InputEvent::Pointer {
            x: 100.0,
            y: 100.0,
            buttons: 1,
        },
    )
    .unwrap();
    m.send_input(
        id,
        InputEvent::Pointer {
            x: 100.0,
            y: 100.0,
            buttons: 0,
        },
    )
    .unwrap();
    m.send_input(
        id,
        InputEvent::Key {
            scancode: 0x1E,
            extended: false,
            down: true,
            text: Some("a".into()),
        },
    )
    .unwrap();
    m.send_input(
        id,
        InputEvent::Key {
            scancode: 0x1E,
            extended: false,
            down: false,
            text: None,
        },
    )
    .unwrap();
    m.send_input(id, InputEvent::Wheel { dx: 0, dy: 120 })
        .unwrap();
    m.send_input(id, InputEvent::Text("hi".into())).unwrap();
    m.action(id, SessionAction::SendCtrlAltDel).unwrap();
    m.action(id, SessionAction::RequestRefresh).unwrap();
    m.send_input(id, InputEvent::FocusLost).unwrap();
    let updates = lab.frames.updates();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(lab.frames.updates() >= updates);
    lab.manager.close(id).unwrap();
    assert!(lab.finish(id).await.is_none(), "closed by the user");
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn x11vnc_sends_cursor_shapes() {
    require_servers!();
    let mut lab = Lab::new(VncConnector::new());
    let p = lab.profile(PORT_X11VNC, VncAuthMode::None, "", |_| {});
    let (id, outcome) = lab.open(&p, &Answers::none()).await;
    assert!(matches!(outcome, Outcome::Connected(_)));
    lab.wait_frame().await;
    lab.manager
        .send_input(
            id,
            InputEvent::Pointer {
                x: 300.0,
                y: 300.0,
                buttons: 0,
            },
        )
        .unwrap();
    wait_until(
        || lab.frames.pointer_updates() > 0,
        Duration::from_secs(10),
        "cursor shape",
    )
    .await;
    lab.manager.close(id).unwrap();
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn anon_tls_plus_vnc_auth_restarts_without_vencrypt_when_vnc_auth_is_allowed() {
    require_servers!();
    let mut lab = Lab::new(VncConnector::new());
    let p = lab.profile(PORT_TLSVNC_VNCAUTH, VncAuthMode::Password, "", |s| {
        s.allow_unencrypted = true
    });
    let (id, outcome) = lab.open(&p, &Answers::password(PASSWORD)).await;
    assert!(
        matches!(outcome, Outcome::Connected(_)),
        "TigerVNC default offer must be reachable"
    );
    assert_eq!(lab.prompts_seen, ["credentials"]);
    lab.wait_frame().await;
    lab.manager.close(id).unwrap();
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn anon_tls_plus_vnc_auth_without_opt_in_is_refused_with_the_anon_tls_key() {
    require_servers!();
    let mut lab = Lab::new(VncConnector::new());
    let p = lab.profile(PORT_TLSVNC_VNCAUTH, VncAuthMode::Password, "", |_| {});
    let (_, outcome) = lab.open(&p, &Answers::none()).await;
    let Outcome::Failed(r) = outcome else {
        panic!("must be refused");
    };
    assert_eq!(r.code, DisconnectCode::TrustRejected);
    assert_eq!(r.message_key, "disconnect.vnc.anon_tls_unsupported");
    assert!(lab.prompts_seen.is_empty());
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn x509_accepted_with_wrong_password_still_blocks_a_later_vnc_auth_only_offer() {
    require_servers!();
    let target = Arc::new(Mutex::new(PORT_X509VNC));
    let port = switchable_proxy(target.clone()).await;
    let mut lab = Lab::new(connector_with_ca());
    let p = lab.profile(port, VncAuthMode::Password, "", |s| {
        s.allow_unencrypted = true
    });

    // The certificate is accepted, then the login fails: no connection was ever established.
    let (_, outcome) = lab.open(&p, &Answers::password("wrong-pw")).await;
    let Outcome::Failed(r) = outcome else {
        panic!("wrong password must fail");
    };
    assert_eq!(r.code, DisconnectCode::AuthFailed);

    *target.lock().unwrap() = PORT_VNCAUTH; // an attacker offers only VNC auth
    lab.prompts_seen.clear();
    let answers = Answers {
        password: Some(PASSWORD.into()),
        accept_trust: false,
    };
    let (_, outcome) = lab.open(&p, &answers).await;
    let Outcome::Failed(r) = outcome else {
        panic!("downgrade must not connect");
    };
    assert_eq!(r.code, DisconnectCode::DowngradeBlocked);
    assert_eq!(
        lab.prompts_seen,
        ["trust"],
        "no password prompt before the downgrade verdict"
    );
}
