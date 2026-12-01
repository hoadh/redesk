//! Row 10: TLS/CredSSP server name != socket address (tunnel simulation via TCP relay).

use super::run_via_relay;
use crate::conn::{Profile, TrustCfg};
use crate::relay::{parse_client_hello_sni, parse_x224_request};
use crate::types::{CheckResult, Ctx, Status};

pub async fn run(ctx: &Ctx) -> CheckResult {
    let mut r = CheckResult::new(10, "Server name != socket addr (tunnel via TCP relay)");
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
    let profile = if ctx.lab {
        Profile::NlaOnly
    } else {
        Profile::TlsOnly
    };
    let run = run_via_relay(ctx, name, profile, TrustCfg::accept_unknown(), false).await?;
    r.ev(format!(
        "socket peer = relay {} (upstream {}), configured server name = {name}",
        run.socket_addr, ctx.server
    ));

    let first = run.stats.first_c2s();
    let x = parse_x224_request(&first);
    let off = x.as_ref().map_or(0, |x| x.tpkt_len);
    let sni = first.get(off..).and_then(parse_client_hello_sni);
    r.ev(format!("ClientHello SNI observed on the wire = {sni:?}"));
    let sni_ok = sni.as_deref() == Some(name);

    let spn = ironrdp_connector::ServerName::new(name);
    r.ev(format!(
        "CredSSP target (connect_finalize server_name arg) = {} => SPN TERMSRV/{}",
        spn.as_str(),
        spn.as_str()
    ));
    r.ev(format!(
        "connect result: {}; hook decision '{}'",
        run.result
            .as_ref()
            .map_or_else(|e| format!("error: {e}"), |_| "connected".to_owned()),
        run.hook.decision
    ));
    // Authentication/session success is not required to prove name separation; reaching the
    // hook with the cert captured proves TLS used the separate name against the relay socket.
    let reached_hook = run.hook.fingerprint.is_some();
    r.note("API: connect target is independent of ironrdp_tls::upgrade*(stream, server_name) and ironrdp_connector::ServerName passed to connect_finalize; the socket is caller-owned.");
    r.note("Real tunnel (SSH/gateway) wiring: dial the tunnel socket, pass the REAL host name for SNI + SPN.");
    Ok(sni_ok && reached_hook)
}
