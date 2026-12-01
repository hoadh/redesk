//! Row 2: NLA/CredSSP only; requested protocols HYBRID|HYBRID_EX; server downgrade rejected.
//!
//! API: `connector::Config { enable_credssp: true, enable_tls: false, enable_standard_rdp_security: false }`
//! => X.224 requestedProtocols = PROTOCOL_HYBRID(0x2) | PROTOCOL_HYBRID_EX(0x8) = 0x0A, no SSL bit.
//! `ClientConnector` rejects a server that selects anything outside the requested set
//! (`connection.rs`, state `ConnectionInitiationWaitConfirm`: "client advertised X, but server selected Y").

use std::sync::{Arc, Mutex};

use ironrdp_core::encode_vec;
use ironrdp_pdu::nego::{ConnectionConfirm, ResponseFlags, SecurityProtocol};
use ironrdp_pdu::x224::X224;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::{base_opts, run_via_relay};
use crate::conn::{self, Channels, ConnectError, HookRecord, Profile, SharedHook, TrustCfg};
use crate::relay::parse_x224_request;
use crate::types::{CheckResult, Ctx, Status};

const NAME: &str = "NLA/CredSSP NTLM; HYBRID/HYBRID_EX only; downgrade rejected";

pub async fn run(ctx: &Ctx) -> CheckResult {
    let mut r = CheckResult::new(2, NAME);
    let mut observed_ok = true;
    match mock_downgrade(ctx, &mut r).await {
        Ok(ok) => observed_ok &= ok,
        Err(e) => {
            r.ev(format!("mock downgrade harness error: {e:#}"));
            observed_ok = false;
        }
    }
    match against_server(ctx, &mut r).await {
        Ok(ok) => observed_ok &= ok,
        Err(e) => {
            r.ev(format!("server negotiation harness error: {e:#}"));
            observed_ok = false;
        }
    }
    let observed = if observed_ok {
        Status::Pass
    } else {
        Status::Fail
    };
    if ctx.lab {
        live_nla(ctx, &mut r, observed).await
    } else {
        r.note("Offline-verifiable part (request bits + downgrade rejection) is complete; live NTLM NLA (user, DOMAIN\\user, UPN) needs --lab against WS2025/Win11.");
        r.lab_gated(ctx, observed)
    }
}

/// In-process server that answers the X.224 request by selecting TLS-only (a downgrade).
async fn mock_downgrade(ctx: &Ctx, r: &mut CheckResult) -> anyhow::Result<bool> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let seen = Arc::new(Mutex::new(Vec::<u8>::new()));
    let seen2 = seen.clone();
    let server = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await?;
        let mut buf = vec![0u8; 1024];
        let n = s.read(&mut buf).await?;
        if let Ok(mut g) = seen2.lock() {
            g.extend_from_slice(&buf[..n]);
        }
        let cc = encode_vec(&X224(ConnectionConfirm::Response {
            flags: ResponseFlags::empty(),
            protocol: SecurityProtocol::SSL,
        }))?;
        s.write_all(&cc).await?;
        // Anything the client sends after the downgrade answer is a violation.
        let mut after = vec![0u8; 1024];
        let extra =
            tokio::time::timeout(std::time::Duration::from_millis(600), s.read(&mut after)).await;
        anyhow::Ok(matches!(extra, Ok(Ok(n)) if n > 0))
    });
    let mut o = base_opts(ctx, Channels::default());
    o.socket_addr = addr.to_string();
    o.server_name = "mock.test".into();
    o.profile = Profile::NlaOnly;
    let hook: SharedHook = Arc::new(Mutex::new(HookRecord::default()));
    let res = conn::connect(o, hook.clone()).await;
    let sent_after = server.await??;
    let req = parse_x224_request(&seen.lock().map(|g| g.clone()).unwrap_or_default());
    let bits = req.as_ref().and_then(|x| x.requested_protocols);
    r.ev(format!(
        "NlaOnly request: requestedProtocols = {} (expect 0x0a = HYBRID|HYBRID_EX, no SSL 0x1)",
        bits_hex(bits)
    ));
    let rejected =
        matches!(&res, Err(ConnectError::Negotiation(m)) if m.contains("server selected"));
    r.ev(format!(
        "mock server selected PROTOCOL_SSL: client result = {}; client bytes after downgrade answer = {}",
        res.as_ref().map_or_else(|e| e.to_string(), |_| "CONNECTED (BAD)".into()),
        if sent_after { "SOME (BAD)" } else { "0" }
    ));
    Ok(bits == Some(0x0A)
        && rejected
        && !sent_after
        && hook
            .lock()
            .map(|h| h.fingerprint.is_none())
            .unwrap_or(false))
}

/// Real server (xrdp offers TLS, no NLA): an NLA-only client must refuse before TLS.
async fn against_server(ctx: &Ctx, r: &mut CheckResult) -> anyhow::Result<bool> {
    let run = run_via_relay(
        ctx,
        "rdp-target.test",
        Profile::NlaOnly,
        TrustCfg::accept_unknown(),
        false,
    )
    .await?;
    let req = parse_x224_request(&run.stats.first_c2s());
    let bits = req.as_ref().and_then(|x| x.requested_protocols);
    r.ev(format!(
        "server run: requestedProtocols = {}",
        bits_hex(bits)
    ));
    match &run.result {
        Err(ConnectError::Negotiation(m)) => {
            r.ev(format!(
                "server refused/selected-weaker, client aborted pre-TLS: {m}"
            ));
            r.ev(format!(
                "client bytes total = {} (X.224 only), TLS fingerprint captured = {}",
                run.stats.c2s_bytes(),
                run.hook.fingerprint.is_some()
            ));
            Ok(bits == Some(0x0A) && run.hook.fingerprint.is_none())
        }
        Err(e) => {
            r.ev(format!("unexpected error class: {e}"));
            Ok(false)
        }
        Ok(_) => {
            // A server that really does NLA: acceptable only for lab servers.
            r.ev("connected with NlaOnly profile (server supports NLA)");
            Ok(ctx.lab && bits == Some(0x0A))
        }
    }
}

/// Lab only: full NLA login with the credentials passed on the CLI (NTLM; user, DOMAIN\\user or UPN).
async fn live_nla(ctx: &Ctx, r: &mut CheckResult, offline: Status) -> CheckResult {
    let res = super::connect_plain(ctx, Channels::default()).await;
    let mut out = std::mem::replace(r, CheckResult::new(2, NAME));
    match res {
        Ok(_) => out.ev(format!(
            "live NLA login OK as '{}' domain={:?}",
            ctx.user, ctx.domain
        )),
        Err(e) => out.ev(format!("live NLA login FAILED: {e}")),
    }
    let ok = out.evidence.last().is_some_and(|l| l.contains("OK"));
    out.with(if ok && offline == Status::Pass {
        Status::Pass
    } else {
        Status::Fail
    })
}

fn bits_hex(bits: Option<u32>) -> String {
    bits.map_or_else(|| "<none>".to_owned(), |b| format!("{b:#04x}"))
}
