//! Row 5: Display Control dynamic resolution (MS-RDPEDISP) + deactivation-reactivation.

use std::time::Duration;

use ironrdp_displaycontrol::client::DisplayControlClient;
use ironrdp_dvc::DrdynvcClient;

use super::open;
use crate::conn::Channels;
use crate::types::{CheckResult, Ctx, Status};

/// Optional (scale factor, physical size in mm) sent with a resize request.
type ResizeExtras = (Option<u32>, Option<(u32, u32)>);

pub fn drdynvc_with_displaycontrol() -> DrdynvcClient {
    DrdynvcClient::new().with_dynamic_channel(DisplayControlClient::new(|_caps| Ok(Vec::new())))
}

pub async fn run(ctx: &Ctx) -> CheckResult {
    let mut r = CheckResult::new(5, "Display Control dynres");
    match inner(ctx, &mut r).await {
        Ok(ok) => r.lab_gated(ctx, if ok { Status::Pass } else { Status::Fail }),
        Err(e) => {
            r.ev(format!("harness error: {e:#}"));
            r.lab_gated(ctx, Status::Fail)
        }
    }
}

async fn inner(ctx: &Ctx, r: &mut CheckResult) -> anyhow::Result<bool> {
    let ch = Channels {
        drdynvc: Some(drdynvc_with_displaycontrol()),
        ..Channels::default()
    };
    let mut s = open(ctx, ch, &[]).await?;
    let start = s.desktop();
    let ready = s
        .pump_until(Duration::from_secs(15), |s| {
            s.stage.display_control_ready() == Some(true)
        })
        .await
        .unwrap_or(false);
    let caps = s.stage.display_control_capabilities();
    r.ev(format!(
        "start {start:?}; DISPLAYCONTROL ready={ready}; server caps={caps:?}"
    ));
    if !ready {
        r.note("server never sent DISPLAYCONTROL_CAPS (channel not offered by this build/session)");
        return Ok(false);
    }
    let target = (1024u32, 768u32);
    let want = (1024u16, 768u16);
    let mut done = false;
    // Variant 1: size only. Variant 2: explicit 100% scale and physical size (some servers need them).
    let variants: [ResizeExtras; 2] = [(None, None), (Some(100), Some((270, 203)))];
    for (scale, phys) in variants {
        let bytes = s
            .stage
            .encode_resize(target.0, target.1, scale, phys)
            .ok_or_else(|| anyhow::anyhow!("encode_resize returned None"))?
            .map_err(|e| anyhow::anyhow!("encode_resize: {e:?}"))?;
        s.send(&bytes).await?;
        let before = s.stats.pdus;
        done = s
            .pump_until(Duration::from_secs(10), |s| {
                s.stats.reactivations >= 1 && s.desktop() == want
            })
            .await?;
        r.ev(format!(
            "resize request (scale={scale:?}, physical={phys:?}): server PDUs in 10s={}, reactivated={done}, framebuffer {:?}, other outputs={:?}, dirty union={:?}",
            s.stats.pdus - before,
            s.desktop(),
            s.stats.other_outputs,
            s.stats.dirty_union
        ));
        if done {
            break;
        }
    }
    // Let some post-resize graphics arrive, then dump.
    s.pump_until(Duration::from_secs(4), |s| s.non_black_ratio() > 0.02)
        .await?;
    r.artifacts
        .push(super::dump_png(ctx, &s, "row05-after-resize")?);
    if !done {
        r.note("xrdp 0.9.24 + xorgxrdp 0.9.19 accepted the DISPLAYCONTROL channel and caps but never answered a MONITOR_LAYOUT with Deactivate-All; no server log line. Treat as server-side limitation until reproduced on Windows (lab).");
    }
    r.note("API: ActiveStage::{display_control_ready, display_control_capabilities, encode_resize}; reactivation via ConnectionResult.activation_factory (session.rs). A second resize while one is in flight must be queued by the caller.");
    Ok(done)
}
