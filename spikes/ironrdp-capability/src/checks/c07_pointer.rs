//! Row 7: pointer shapes (server-sent cursor bitmaps / default / hidden).

use std::time::Duration;

use ironrdp_input::{MousePosition, Operation};

use super::open_with;
use crate::conn::Channels;
use crate::types::{CheckResult, Ctx, Status};

pub async fn run(ctx: &Ctx) -> CheckResult {
    let mut r = CheckResult::new(7, "Pointer shapes");
    match inner(ctx, &mut r).await {
        Ok(ok) => r.lab_gated(ctx, if ok { Status::Pass } else { Status::Fail }),
        Err(e) => {
            r.ev(format!("harness error: {e:#}"));
            r.lab_gated(ctx, Status::Fail)
        }
    }
}

async fn inner(ctx: &Ctx, r: &mut CheckResult) -> anyhow::Result<bool> {
    let mut s = open_with(ctx, Channels::default(), &[], false).await?;
    s.pump_until(Duration::from_secs(6), |s| s.stats.graphics_updates >= 3)
        .await?;
    // Sweep the pointer over the desktop so the server can change the shape (resize edges etc.).
    let (w, h) = s.desktop();
    for (x, y) in [
        (5, 5),
        (w / 2, h / 2),
        (w - 3, h / 2),
        (w / 2, h - 3),
        (3, 3),
    ] {
        s.input([Operation::MouseMove(MousePosition { x, y })])
            .await?;
        s.pump_until(Duration::from_millis(500), |_| false).await?;
    }
    s.pump_until(Duration::from_secs(2), |_| false).await?;
    let st = &s.stats;
    r.ev(format!(
        "pointer events: default={}, hidden={}, bitmaps={} sizes={:?}",
        st.pointer_default,
        st.pointer_hidden,
        st.pointer_bitmaps.len(),
        st.pointer_bitmaps.iter().take(6).collect::<Vec<_>>()
    ));
    r.note("This run: pointer_software_rendering=false so IronRDP emits PointerBitmap/PointerDefault/PointerHidden outputs for a presenter-drawn cursor (true = cursor composited into the framebuffer, as rows 3-5 do).");
    let total = st.pointer_default
        + st.pointer_hidden
        + u32::try_from(st.pointer_bitmaps.len()).unwrap_or(0);
    Ok(total > 0)
}
