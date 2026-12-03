//! Handshake / security against a scripted in-memory server (tokio duplex), no network.
//!
//! The scripted server speaks raw bytes; the host records which session-layer services the
//! handshake used and in what order, which is what the credential / trust rules are about.

use std::sync::Mutex;

use async_trait::async_trait;
use redesk_core::profile::VncAuthMode;
use redesk_core::session::{DisconnectCode, SessionError, Transport};
use redesk_core::trust::{ChainValidation, VncSecurity};
use redesk_secrets::SecretString;
use redesk_vnc::VncError;
use redesk_vnc::error_map::{ConnectError, Refusal};
use redesk_vnc::handshake::{self, HandshakeEnv, Version};
use redesk_vnc::limits::Limits;
use redesk_vnc::security::tls::TlsOptions;
use redesk_vnc::security::vnc_des;
use redesk_vnc::security::{Credentials, Policy, SecurityHost};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};

#[derive(Default)]
struct ScriptedHost {
    calls: Mutex<Vec<String>>,
    password: Option<String>,
    abort_trust: bool,
}

impl ScriptedHost {
    fn with_password(pw: &str) -> Self {
        Self {
            password: Some(pw.to_owned()),
            ..Self::default()
        }
    }
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
    fn log(&self, s: impl Into<String>) {
        self.calls.lock().unwrap().push(s.into());
    }
}

#[async_trait]
impl SecurityHost for ScriptedHost {
    fn server_name(&self) -> &str {
        "127.0.0.1"
    }
    async fn trust_security(&self, level: VncSecurity) -> Result<(), SessionError> {
        self.log(format!("trust:{level:?}"));
        if self.abort_trust {
            return Err(SessionError::new(
                DisconnectCode::DowngradeBlocked,
                "scripted",
            ));
        }
        Ok(())
    }
    async fn trust_certificate(
        &self,
        _leaf: &[u8],
        _chain: ChainValidation,
        level: VncSecurity,
    ) -> Result<(), SessionError> {
        self.log(format!("cert:{level:?}"));
        Ok(())
    }
    async fn credentials(&self) -> Result<Credentials, SessionError> {
        self.log("credentials");
        Ok(Credentials {
            username: "alice".into(),
            password: self.password.clone().map(SecretString::new),
        })
    }
    fn authenticating(&self) {
        self.log("authenticating");
    }
}

fn policy(auth: VncAuthMode, allow_unencrypted: bool) -> Policy {
    Policy {
        auth,
        allow_unencrypted,
        via_tunnel: false,
        has_username: true,
    }
}

type Script = Box<
    dyn FnOnce(DuplexStream) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
        + Send,
>;

/// Runs the handshake against `script`. Returns the result and the host (to assert what the
/// handshake asked of the session layer).
async fn run(
    host: ScriptedHost,
    p: Policy,
    script: Script,
) -> (Result<handshake::Handshake, ConnectError>, ScriptedHost) {
    let (client, server) = duplex(64 * 1024);
    let server_task = tokio::spawn(script(server));
    let limits = Limits::default();
    let tls = TlsOptions::default();
    let stream: Box<dyn Transport> = Box::new(client);
    let env = HandshakeEnv {
        policy: &p,
        host: &host,
        limits: &limits,
        tls: &tls,
    };
    let result = handshake::run(stream, &env).await;
    let _ = server_task.await;
    (result, host)
}

macro_rules! script {
    (|$s:ident| $body:block) => {
        Box::new(move |mut $s: DuplexStream| Box::pin(async move { $body }))
    };
}

async fn read_n(s: &mut DuplexStream, n: usize) -> Vec<u8> {
    let mut buf = vec![0; n];
    s.read_exact(&mut buf).await.unwrap();
    buf
}

#[tokio::test]
async fn none_3_8_never_touches_credentials() {
    let (r, host) = run(
        ScriptedHost::default(),
        policy(VncAuthMode::None, false),
        script!(|s| {
            s.write_all(b"RFB 003.008\n\x01\x01").await.unwrap();
            assert_eq!(read_n(&mut s, 12).await, b"RFB 003.008\n");
            assert_eq!(read_n(&mut s, 1).await, [1]);
            s.write_all(&[0, 0, 0, 0]).await.unwrap();
        }),
    )
    .await;
    let hs = r.expect("handshake");
    assert_eq!(hs.security, VncSecurity::None);
    assert_eq!(hs.version, Version::V3_8);
    assert_eq!(
        host.calls(),
        ["trust:None"],
        "no credentials, no authenticating"
    );
}

#[tokio::test]
async fn none_only_server_vs_password_profile_aborts_before_selecting() {
    let (r, host) = run(
        ScriptedHost::with_password("x"),
        policy(VncAuthMode::Password, true),
        script!(|s| {
            s.write_all(b"RFB 003.008\n\x01\x01").await.unwrap();
            assert_eq!(read_n(&mut s, 12).await, b"RFB 003.008\n");
            // The client must close without selecting a type.
            let mut rest = Vec::new();
            s.read_to_end(&mut rest).await.unwrap();
            assert!(rest.is_empty(), "client sent {rest:?}");
        }),
    )
    .await;
    assert!(matches!(
        r,
        Err(ConnectError::Refused(Refusal::AuthStripped))
    ));
    assert!(host.calls().is_empty());
}

#[tokio::test]
async fn vnc_auth_3_8_trust_then_credentials_then_response() {
    let challenge: [u8; 16] = *b"0123456789abcdef";
    let expect = vnc_des::response(b"secret", &challenge);
    let (r, host) = run(
        ScriptedHost::with_password("secret"),
        policy(VncAuthMode::Password, true),
        script!(|s| {
            s.write_all(b"RFB 003.008\n\x01\x02").await.unwrap();
            assert_eq!(read_n(&mut s, 12).await, b"RFB 003.008\n");
            assert_eq!(read_n(&mut s, 1).await, [2]);
            s.write_all(&challenge).await.unwrap();
            assert_eq!(read_n(&mut s, 16).await, expect);
            s.write_all(&[0, 0, 0, 0]).await.unwrap();
        }),
    )
    .await;
    assert_eq!(r.expect("handshake").security, VncSecurity::VncAuth);
    assert_eq!(
        host.calls(),
        ["trust:VncAuth", "credentials", "authenticating"],
        "trust check before credentials, authenticating right before sending"
    );
}

#[tokio::test]
async fn vnc_auth_failure_carries_the_server_reason() {
    let (r, _) = run(
        ScriptedHost::with_password("wrong"),
        policy(VncAuthMode::Password, true),
        script!(|s| {
            s.write_all(b"RFB 003.008\n\x01\x02").await.unwrap();
            let _ = read_n(&mut s, 13).await;
            s.write_all(&[0u8; 16]).await.unwrap();
            let _ = read_n(&mut s, 16).await;
            let reason = b"Authentication failed";
            s.write_all(&[0, 0, 0, 1]).await.unwrap();
            s.write_all(&(reason.len() as u32).to_be_bytes())
                .await
                .unwrap();
            s.write_all(reason).await.unwrap();
        }),
    )
    .await;
    let Err(ConnectError::Vnc(VncError::AuthFailed(reason))) = r else {
        panic!("expected AuthFailed");
    };
    assert_eq!(reason, "Authentication failed");
}

#[tokio::test]
async fn unencrypted_vnc_auth_is_refused_without_opt_in_and_asks_nothing() {
    let (r, host) = run(
        ScriptedHost::with_password("secret"),
        policy(VncAuthMode::Password, false),
        script!(|s| {
            s.write_all(b"RFB 003.008\n\x01\x02").await.unwrap();
            let _ = read_n(&mut s, 12).await;
        }),
    )
    .await;
    let Err(err) = r else {
        panic!("expected refusal");
    };
    assert!(matches!(
        err,
        ConnectError::Refused(Refusal::UnencryptedVncAuth)
    ));
    let se = err.into_session_error();
    assert_eq!(se.code(), DisconnectCode::TrustRejected);
    assert_eq!(se.reason.message_key, "disconnect.vnc.unencrypted_refused");
    assert!(host.calls().is_empty(), "no trust check, no credentials");
}

#[tokio::test]
async fn trust_abort_stops_before_any_credential() {
    let host = ScriptedHost {
        abort_trust: true,
        password: Some("secret".into()),
        ..ScriptedHost::default()
    };
    let (r, host) = run(
        host,
        policy(VncAuthMode::Password, true),
        script!(|s| {
            s.write_all(b"RFB 003.008\n\x01\x02").await.unwrap();
            let _ = read_n(&mut s, 12).await;
        }),
    )
    .await;
    let Err(ConnectError::Session(e)) = r else {
        panic!("expected the trust error");
    };
    assert_eq!(e.code(), DisconnectCode::DowngradeBlocked);
    assert_eq!(host.calls(), ["trust:VncAuth"]);
}

#[tokio::test]
async fn version_3_3_server_chooses_and_none_has_no_result() {
    // 3.3 + None: the server picked, nothing to select, no SecurityResult.
    let (r, host) = run(
        ScriptedHost::default(),
        policy(VncAuthMode::None, false),
        script!(|s| {
            s.write_all(b"RFB 003.003\n\x00\x00\x00\x01").await.unwrap();
            assert_eq!(read_n(&mut s, 12).await, b"RFB 003.003\n");
        }),
    )
    .await;
    let hs = r.expect("handshake");
    assert_eq!(hs.version, Version::V3_3);
    assert_eq!(hs.security, VncSecurity::None);
    assert_eq!(host.calls(), ["trust:None"]);
}

#[tokio::test]
async fn version_3_3_vnc_auth_failure_has_no_reason_string() {
    let (r, _) = run(
        ScriptedHost::with_password("pw"),
        policy(VncAuthMode::Password, true),
        script!(|s| {
            s.write_all(b"RFB 003.003\n\x00\x00\x00\x02").await.unwrap();
            let _ = read_n(&mut s, 12).await;
            s.write_all(&[0u8; 16]).await.unwrap();
            let _ = read_n(&mut s, 16).await;
            s.write_all(&[0, 0, 0, 2]).await.unwrap();
        }),
    )
    .await;
    let Err(ConnectError::Vnc(VncError::AuthFailed(reason))) = r else {
        panic!("expected AuthFailed");
    };
    assert!(reason.contains("too many"));
}

#[tokio::test]
async fn version_3_7_none_skips_the_security_result() {
    let (r, _) = run(
        ScriptedHost::default(),
        policy(VncAuthMode::None, false),
        script!(|s| {
            s.write_all(b"RFB 003.007\n\x01\x01").await.unwrap();
            let _ = read_n(&mut s, 13).await;
        }),
    )
    .await;
    assert_eq!(r.expect("handshake").version, Version::V3_7);
}

#[tokio::test]
async fn server_refusal_reason_is_sanitized_server_text() {
    let (r, _) = run(
        ScriptedHost::default(),
        policy(VncAuthMode::None, false),
        script!(|s| {
            s.write_all(b"RFB 003.008\n\x00").await.unwrap();
            let reason = "too many\u{202E} connections";
            s.write_all(&(reason.len() as u32).to_be_bytes())
                .await
                .unwrap();
            s.write_all(reason.as_bytes()).await.unwrap();
            let _ = read_n(&mut s, 12).await; // keep the pipe until the client answered
        }),
    )
    .await;
    let Err(ConnectError::Session(e)) = r else {
        panic!("expected a session error");
    };
    assert_eq!(e.code(), DisconnectCode::ConnectFailed);
    let text = e.reason.server_text.expect("server text");
    assert!(!format!("{text:?}").contains('\u{202E}'));
}

#[tokio::test]
async fn hostile_reason_length_is_capped() {
    let (r, _) = run(
        ScriptedHost::default(),
        policy(VncAuthMode::None, false),
        script!(|s| {
            s.write_all(b"RFB 003.008\n\x00").await.unwrap();
            s.write_all(&u32::MAX.to_be_bytes()).await.unwrap();
            let _ = read_n(&mut s, 12).await;
        }),
    )
    .await;
    assert!(matches!(r, Err(ConnectError::Vnc(VncError::Limit(_)))));
}

#[tokio::test]
async fn vencrypt_anon_tls_only_and_plain_only_are_refused_clearly() {
    for (subtypes, want_unsupported) in [
        (vec![258u32, 257], true), // TLSVnc, TLSNone
        (vec![256u32], false),     // Plain
    ] {
        let list = subtypes.clone();
        let (r, host) = run(
            ScriptedHost::with_password("pw"),
            policy(VncAuthMode::Password, true),
            Box::new(move |mut s: DuplexStream| {
                Box::pin(async move {
                    s.write_all(b"RFB 003.008\n\x01\x13").await.unwrap();
                    let _ = read_n(&mut s, 13).await; // version + selection (19)
                    s.write_all(&[0, 2]).await.unwrap(); // VeNCrypt 0.2
                    assert_eq!(read_n(&mut s, 2).await, [0, 2]);
                    s.write_all(&[0]).await.unwrap(); // ack
                    s.write_all(&[list.len() as u8]).await.unwrap();
                    for t in list {
                        s.write_all(&t.to_be_bytes()).await.unwrap();
                    }
                    // No subtype selection must follow.
                    let mut rest = Vec::new();
                    s.read_to_end(&mut rest).await.unwrap();
                    assert!(rest.is_empty());
                })
            }),
        )
        .await;
        match r {
            Err(ConnectError::Refused(Refusal::AnonTlsOnly)) if want_unsupported => {}
            Err(ConnectError::Refused(Refusal::PlainRefused)) if !want_unsupported => {}
            other => panic!("unexpected {other:?}"),
        }
        assert!(host.calls().is_empty());
    }
}

#[tokio::test]
async fn failed_login_then_close_without_reason_is_still_auth_failed() {
    // 3.8 promises a reason string, but the server drops the connection right after the result.
    let (r, _) = run(
        ScriptedHost::with_password("bad"),
        policy(VncAuthMode::Password, true),
        script!(|s| {
            s.write_all(b"RFB 003.008\n\x01\x02").await.unwrap();
            let _ = read_n(&mut s, 13).await;
            s.write_all(&[0u8; 16]).await.unwrap();
            let _ = read_n(&mut s, 16).await;
            s.write_all(&[0, 0, 0, 1]).await.unwrap();
            // Dropped here: EOF where the reason length would be.
        }),
    )
    .await;
    assert!(matches!(
        r,
        Err(ConnectError::Vnc(VncError::AuthFailed(ref reason))) if reason.is_empty()
    ));
}

#[tokio::test]
async fn connection_closed_right_after_the_credentials_is_a_refused_login() {
    let (r, _) = run(
        ScriptedHost::with_password("bad"),
        policy(VncAuthMode::Password, true),
        script!(|s| {
            s.write_all(b"RFB 003.008\n\x01\x02").await.unwrap();
            let _ = read_n(&mut s, 13).await;
            s.write_all(&[0u8; 16]).await.unwrap();
            let _ = read_n(&mut s, 16).await;
            // Closed without any SecurityResult.
        }),
    )
    .await;
    assert!(matches!(r, Err(ConnectError::Vnc(VncError::AuthFailed(_)))));
}

#[tokio::test(start_paused = true)]
async fn a_server_that_never_speaks_times_out_with_a_retryable_timeout() {
    // The peer accepts and stays silent. Paused time auto-advances once everything is idle.
    let (client, _server_keeps_pipe_open) = duplex(1024);
    let host = ScriptedHost::default();
    let p = policy(VncAuthMode::None, false);
    let limits = Limits::default();
    let tls = TlsOptions::default();
    let env = HandshakeEnv {
        policy: &p,
        host: &host,
        limits: &limits,
        tls: &tls,
    };
    let stream: Box<dyn Transport> = Box::new(client);
    let err = handshake::run(stream, &env)
        .await
        .expect_err("must time out");
    let se = err.into_session_error();
    assert_eq!(se.code(), DisconnectCode::Timeout);
    assert!(se.reason.retryable);
    assert!(host.calls().is_empty());
}

#[tokio::test(start_paused = true)]
async fn silence_after_the_credentials_times_out_too() {
    let (client, mut server) = duplex(4096);
    tokio::spawn(async move {
        server.write_all(b"RFB 003.008\n\x01\x02").await.unwrap();
        let _ = read_n(&mut server, 13).await;
        server.write_all(&[0u8; 16]).await.unwrap();
        let _ = read_n(&mut server, 16).await;
        std::future::pending::<()>().await; // never answers
    });
    let host = ScriptedHost::with_password("pw");
    let p = policy(VncAuthMode::Password, true);
    let limits = Limits::default();
    let tls = TlsOptions::default();
    let env = HandshakeEnv {
        policy: &p,
        host: &host,
        limits: &limits,
        tls: &tls,
    };
    let stream: Box<dyn Transport> = Box::new(client);
    let err = handshake::run(stream, &env)
        .await
        .expect_err("must time out");
    assert_eq!(err.into_session_error().code(), DisconnectCode::Timeout);
}

struct Reopener(Mutex<Option<DuplexStream>>);

#[async_trait]
impl handshake::Reopen for Reopener {
    async fn reopen(&self) -> Result<Box<dyn Transport>, SessionError> {
        let s = self.0.lock().unwrap().take().expect("only one restart");
        Ok(Box::new(s))
    }
}

#[tokio::test]
async fn anonymous_tls_only_vencrypt_restarts_once_without_vencrypt() {
    let (client1, mut first) = duplex(8192);
    let (client2, mut second) = duplex(8192);
    // First connection: [VeNCrypt, VncAuth]; VeNCrypt only has TLSVnc. The client must hang up.
    let t1 = tokio::spawn(async move {
        first.write_all(b"RFB 003.008\n\x02\x13\x02").await.unwrap();
        let _ = read_n(&mut first, 13).await;
        first.write_all(&[0, 2]).await.unwrap();
        assert_eq!(read_n(&mut first, 2).await, [0, 2]);
        first.write_all(&[0, 1, 0, 0, 1, 2]).await.unwrap(); // ack, 1 subtype: 258 TLSVnc
        let mut rest = Vec::new();
        first.read_to_end(&mut rest).await.unwrap();
        assert!(rest.is_empty(), "no subtype selection, just a close");
    });
    // Second connection: same offer again, VeNCrypt must now be skipped: VncAuth (2) selected.
    let challenge = [3u8; 16];
    let expect = vnc_des::response(b"pw", &challenge);
    let t2 = tokio::spawn(async move {
        second
            .write_all(b"RFB 003.008\n\x02\x13\x02")
            .await
            .unwrap();
        assert_eq!(read_n(&mut second, 12).await, b"RFB 003.008\n");
        assert_eq!(read_n(&mut second, 1).await, [2], "VncAuth, not VeNCrypt");
        second.write_all(&challenge).await.unwrap();
        assert_eq!(read_n(&mut second, 16).await, expect);
        second.write_all(&[0, 0, 0, 0]).await.unwrap();
    });
    let host = ScriptedHost::with_password("pw");
    let p = policy(VncAuthMode::Password, true); // allow_unencrypted
    let limits = Limits::default();
    let tls = TlsOptions::default();
    let env = HandshakeEnv {
        policy: &p,
        host: &host,
        limits: &limits,
        tls: &tls,
    };
    let reopen = Reopener(Mutex::new(Some(client2_side(client2))));
    let hs = handshake::run_with_restart(Box::new(client1), &reopen, &env)
        .await
        .expect("restart then VncAuth");
    assert_eq!(hs.security, VncSecurity::VncAuth);
    t1.await.unwrap();
    t2.await.unwrap();
}

// The reopener hands out the client end of the second pipe.
fn client2_side(c: DuplexStream) -> DuplexStream {
    c
}

#[tokio::test]
async fn anonymous_tls_only_without_an_allowed_fallback_is_refused_not_restarted() {
    // [VeNCrypt, VncAuth] but unencrypted VncAuth is not allowed: no restart, specific refusal.
    let (client, mut server) = duplex(8192);
    tokio::spawn(async move {
        server
            .write_all(b"RFB 003.008\n\x02\x13\x02")
            .await
            .unwrap();
        let _ = read_n(&mut server, 13).await;
        server.write_all(&[0, 2]).await.unwrap();
        let _ = read_n(&mut server, 2).await;
        server.write_all(&[0, 1, 0, 0, 1, 2]).await.unwrap();
        let mut rest = Vec::new();
        let _ = server.read_to_end(&mut rest).await;
    });
    let host = ScriptedHost::with_password("pw");
    let p = policy(VncAuthMode::Password, false);
    let limits = Limits::default();
    let tls = TlsOptions::default();
    let env = HandshakeEnv {
        policy: &p,
        host: &host,
        limits: &limits,
        tls: &tls,
    };
    let reopen = Reopener(Mutex::new(None)); // would panic if used
    let err = handshake::run_with_restart(Box::new(client), &reopen, &env)
        .await
        .expect_err("refused");
    let se = err.into_session_error();
    assert_eq!(se.code(), DisconnectCode::TrustRejected);
    assert_eq!(se.reason.message_key, "disconnect.vnc.anon_tls_unsupported");
    assert!(!se.reason.retryable);
}
