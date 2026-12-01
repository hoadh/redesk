//! Row 8: Licensing PDUs on an RDSH: no crash. Lab only (needs a WS2025 RDSH with a license server).

use std::time::Duration;

use super::open;
use crate::conn::Channels;
use crate::types::{CheckResult, Ctx, Status};

pub async fn run(ctx: &Ctx) -> CheckResult {
    let mut r = CheckResult::new(8, "Licensing PDUs on RDSH: no crash");
    let observed = match open(ctx, Channels::default(), &[]).await {
        Err(e) => {
            r.ev(format!("connect failed: {e:#}"));
            Status::Fail
        }
        Ok(mut s) => {
            let res = s
                .pump_until(Duration::from_secs(5), |s| s.stats.graphics_updates > 0)
                .await;
            r.ev(format!(
                "licensing exchange completed inside connect_finalize (LicenseExchangeSequence); pump after: {res:?}, terminated={:?}",
                s.stats.terminated
            ));
            if res.is_ok() && s.stats.terminated.is_none() {
                Status::Pass
            } else {
                Status::Fail
            }
        }
    };
    r.note("xrdp only exercises the minimal STATUS_VALID_CLIENT shortcut. Real client-license request/response needs a WS2025 RDSH (Config.license_cache can persist issued client licenses). Re-run with --lab against the RDSH.");
    r.lab_gated(ctx, observed)
}
