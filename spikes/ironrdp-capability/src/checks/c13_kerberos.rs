//! Row 13: Kerberos via sspi-rs (S row, record only). Needs a WS2025 domain; not runnable here.

use crate::types::{CheckResult, Ctx, Status};

pub async fn run(ctx: &Ctx) -> CheckResult {
    let _ = ctx;
    let mut r = CheckResult::new(13, "Kerberos via sspi-rs (record only)");
    let cfg = ironrdp_connector::credssp::KerberosConfig::new(
        Some("https://kdc-proxy.fixture.test/KdcProxy".into()),
        "rdp-target.test".into(),
    );
    r.ev(format!("API present: ironrdp_connector::credssp::KerberosConfig {{ kdc_proxy_url, hostname }} constructible = {}", cfg.is_ok()));
    r.ev("connect_finalize(.., kerberos_config: Option<KerberosConfig>) accepts it; KDC traffic goes through the NetworkClient trait (ironrdp_async::NetworkClient).");
    r.ev("In this spike NetworkClient = NoNetwork (errors), so KDC-over-TCP/HTTP is intentionally disabled and reqwest is absent from the must-have set.");
    r.note("Live proof needs: domain-joined/unjoined client + WS2025 DC + KDC reachability (TCP 88 or KDC proxy). Implement a NetworkClient that dials TCP/UDP for NetworkRequest.protocol and run --lab with a UPN user.");
    r.note("Product consequence: Kerberos requires a NetworkClient implementation owned by redesk; the stock ironrdp-tokio `reqwest` NetworkClient would pull reqwest into the default set.");
    r.with(Status::BlockedLab)
}
