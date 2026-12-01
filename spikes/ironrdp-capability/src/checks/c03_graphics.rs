//! Row 3: graphics (bitmap, RemoteFX, GFX non-AVC) -> framebuffer + dirty rects.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{dump_png, launch_xterm, open};
use crate::conn::Channels;
use crate::gfx::{gfx_channels, summarize, GfxStats, SharedGfx};
use crate::types::{CheckResult, Ctx, Status};
use crate::wiretap;

pub async fn run(ctx: &Ctx) -> CheckResult {
    let mut r = CheckResult::new(
        3,
        "Graphics: bitmap, RFX, GFX non-AVC -> framebuffer + dirty rects",
    );
    let mut all_ok = true;
    for (label, codecs) in [("rfx", &[][..]), ("bitmap-only", &["remotefx:off"][..])] {
        match one(ctx, &mut r, label, codecs).await {
            Ok(ok) => all_ok &= ok,
            Err(e) => {
                r.ev(format!("{label}: error {e:#}"));
                all_ok = false;
            }
        }
    }
    // GFX without an H.264 decoder: the pipeline stays on non-AVC codecs (ClearCodec/Planar/RFX).
    let gfx: SharedGfx = Arc::new(Mutex::new(GfxStats::default()));
    let gfx_ok = match gfx_session(ctx, &mut r, gfx.clone()).await {
        Ok(ok) => ok,
        Err(e) => {
            r.ev(format!("gfx-non-avc: not established ({e:#})"));
            false
        }
    };
    r.ev(format!("gfx-non-avc: {}", summarize(&gfx)));
    if !gfx_ok {
        r.note("GFX (RDPEGFX non-AVC) was not negotiated: xrdp 0.9.24 has no RDPEGFX. Needs --lab (Win11/WS2025).");
    }
    if ctx.lab {
        r.with(if all_ok && gfx_ok {
            Status::Pass
        } else {
            Status::Fail
        })
    } else {
        let observed = if all_ok {
            Status::Partial
        } else {
            Status::Fail
        };
        r.ev(format!(
            "bitmap/RFX path on xrdp: {}; GFX non-AVC untested here",
            if all_ok { "OK" } else { "FAILED" }
        ));
        r.with(observed)
    }
}

async fn one(
    ctx: &Ctx,
    r: &mut CheckResult,
    label: &'static str,
    codecs: &'static [&'static str],
) -> anyhow::Result<bool> {
    wiretap::reset();
    let mut s = open(ctx, Channels::default(), codecs).await?;
    launch_xterm().await;
    s.pump_settled(Duration::from_secs(40), Duration::from_secs(6), 8)
        .await?;
    let (w, h) = s.desktop();
    let ratio = s.non_black_ratio();
    let p = dump_png(ctx, &s, &format!("row03-{label}"))?;
    r.ev(format!(
        "{label}: framebuffer {w}x{h}, graphics updates={}, dirty union={:?}, max rect area={}px, non-black={:.1}%, pdus={}",
        s.stats.graphics_updates,
        s.stats.dirty_union,
        s.stats.max_rect_area,
        ratio * 100.0,
        s.stats.pdus
    ));
    r.ev(format!(
        "{label}: decode-path counters (ironrdp_session trace) = {:?}",
        wiretap::snapshot()
    ));
    r.artifacts.push(p);
    Ok(s.stats.graphics_updates > 0 && ratio > 0.0)
}

async fn gfx_session(ctx: &Ctx, r: &mut CheckResult, gfx: SharedGfx) -> anyhow::Result<bool> {
    let mut s = open(ctx, gfx_channels(None, gfx.clone()), &[]).await?;
    s.pump_settled(Duration::from_secs(20), Duration::from_secs(3), 5)
        .await?;
    let ratio = s.non_black_ratio();
    r.artifacts.push(dump_png(ctx, &s, "row03-gfx-non-avc")?);
    let frames = gfx.lock().map(|g| g.frames_completed).unwrap_or(0);
    Ok(frames > 0 && ratio > 0.0)
}
