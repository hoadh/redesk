//! Row 1: TCP+TLS, cert capture, async trust hook before CredSSP, pin-before-chain order.

use super::{run_via_relay, RelayRun};
use crate::conn::{ConnectError, Profile, TrustCfg};
use crate::relay::parse_x224_request;
use crate::trust::{self, UserAnswer};
use crate::types::{CheckResult, Ctx, Status};

const NAME: &str = "TCP+TLS, cert capture, trust hook before CredSSP, pin-before-chain";

fn describe(run: &RelayRun, r: &mut CheckResult, label: &str) {
    r.ev(format!(
        "{label}: tls={:?}/{:?} fp={} chain_error={:?} decision='{}' hook_at={}ms",
        run.hook.tls_version,
        run.hook.cipher,
        run.hook.fingerprint.as_deref().unwrap_or("-"),
        run.hook.chain_error,
        run.hook.decision,
        run.hook.hook_ms
    ));
    let log: Vec<String> = run
        .stats
        .chunk_log()
        .iter()
        .map(|(ms, d, n)| {
            format!(
                "{ms}ms {}{n}",
                if *d == crate::relay::Dir::ClientToServer {
                    "c>s "
                } else {
                    "s>c "
                }
            )
        })
        .collect();
    r.ev(format!("{label}: wire chunks (time dir bytes) = {log:?}"));
    r.ev(format!(
        "{label}: relay c2s at decision={:?}, c2s final={}, s2c final={}",
        run.hook.c2s_at_decision,
        run.stats.c2s_bytes(),
        run.stats.s2c_bytes()
    ));
}

pub async fn run(ctx: &Ctx) -> CheckResult {
    let mut r = CheckResult::new(1, NAME);
    match inner(ctx, &mut r).await {
        Ok(ok) => r.with(if ok { Status::Pass } else { Status::Fail }),
        Err(e) => {
            r.ev(format!("harness error: {e:#}"));
            r.with(Status::Fail)
        }
    }
}

async fn inner(ctx: &Ctx, r: &mut CheckResult) -> anyhow::Result<bool> {
    let name = "rdp-target.test";
    // The TLS-only profile is the xrdp stand-in for the NLA path: the hook position is identical
    // (after TLS, before connect_finalize, whose first step is CredSSP for NLA / ClientInfo for TLS).
    let profile = if ctx.lab {
        Profile::NlaOnly
    } else {
        Profile::TlsOnly
    };
    let mut ok = true;

    // A. Unknown (self-signed) cert, user rejects: connection must abort with no bytes after the decision.
    let a = run_via_relay(
        ctx,
        name,
        profile,
        TrustCfg {
            stored_pin: None,
            on_unknown: UserAnswer::Reject,
        },
        false,
    )
    .await?;
    describe(&a, r, "A reject-unknown");
    let rejected = matches!(a.result, Err(ConnectError::TrustRejected(_)));
    let silent = a.hook.c2s_at_decision == Some(a.stats.c2s_bytes());
    r.ev(format!(
        "A: aborted_by_hook={rejected}, zero client bytes after decision={silent}"
    ));
    ok &= rejected && silent;
    let fp = a.hook.fingerprint.clone().unwrap_or_default();

    // Pre-trust plaintext leak check (X.224 cookie carries the user NAME, not the password).
    let first = a.stats.first_c2s();
    let x224 = parse_x224_request(&first);
    r.ev(format!("A: pre-TLS X.224 request parsed = {x224:?}"));
    r.note("Username is disclosed in plaintext (mstshash cookie) BEFORE the trust decision; password/CredSSP are not. Config.request_data / empty username suppresses the cookie (see B2).");

    // B. Pin mismatch: reject even though the user would accept unknown certs (no fall-through).
    let bogus = [0xAB; 32];
    let b = run_via_relay(
        ctx,
        name,
        profile,
        TrustCfg {
            stored_pin: Some(bogus),
            on_unknown: UserAnswer::Accept,
        },
        false,
    )
    .await?;
    describe(&b, r, "B pin-mismatch");
    let b_ok = matches!(b.result, Err(ConnectError::TrustRejected(_)))
        && b.hook.c2s_at_decision == Some(b.stats.c2s_bytes());
    r.ev(format!(
        "B: mismatched pin rejected without fall-through, silent after decision={b_ok}"
    ));
    ok &= b_ok;

    // B2. Cookie suppression evidence.
    let b2 = run_via_relay(
        ctx,
        name,
        profile,
        TrustCfg {
            stored_pin: None,
            on_unknown: UserAnswer::Reject,
        },
        true,
    )
    .await?;
    let x2 = parse_x224_request(&b2.stats.first_c2s());
    let no_cookie = x2.as_ref().is_some_and(|x| x.cookie.is_none());
    r.ev(format!(
        "B2: empty username => cookie suppressed={no_cookie} ({x2:?})"
    ));
    ok &= no_cookie;

    // C. Correct pin: accepted, session proceeds (client bytes flow only AFTER the decision).
    if let Ok(pin) = trust::parse_hex_pin(&fp) {
        let c = run_via_relay(
            ctx,
            name,
            profile,
            TrustCfg {
                stored_pin: Some(pin),
                on_unknown: UserAnswer::Reject,
            },
            false,
        )
        .await?;
        describe(&c, r, "C pin-match");
        let after = c
            .stats
            .c2s_bytes()
            .saturating_sub(c.hook.c2s_at_decision.unwrap_or(0));
        let connected = c.result.is_ok();
        r.ev(format!(
            "C: connected={connected}, client bytes sent after decision={after}"
        ));
        if let Err(e) = &c.result {
            r.ev(format!(
                "C: connect error (expected only when server refuses test creds): {e}"
            ));
        }
        ok &= after > 0 && c.hook.decision.starts_with("accept");
    } else {
        r.ev("C: no fingerprint captured, cannot test pin-match");
        ok = false;
    }

    r.ev("pin-before-chain order proven by unit tests in trust.rs: decide(pin_match,chain_bad)=AcceptPinned, decide(pin_mismatch,chain_ok)=RejectPinMismatch");
    r.note("Hook position: between ironrdp_tls::upgrade_with_certificate_validation(...) and ironrdp_tokio::mark_as_upgraded(...)/connect_finalize(...). See conn.rs module docs.");
    r.note("Handshake uses DangerouslyAcceptInvalidCertificate ONLY to capture the cert; no secret is written until the hook accepts. Chain is verified post-handshake via rustls WebPkiServerVerifier (sync, no I/O).");
    if ctx.lab {
        r.note("Lab run: profile NlaOnly, hook precedes the CredSSP token exchange in connect_finalize.");
    } else {
        r.note("xrdp has no NLA: NLA ordering is by construction (connect_finalize performs CredSSP first) and re-run with --lab for packet-level proof on WS2025/Win11.");
    }
    Ok(ok)
}
