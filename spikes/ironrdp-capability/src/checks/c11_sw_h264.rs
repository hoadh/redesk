//! Row 11: SW H.264 baseline (egfx-native AVC420), decode OFF the Tokio workers.
//!
//! Gating number = team laptop vs a Win11/WS2025 server sending AVC420 1080p video (`--lab`).
//! xrdp 0.9.24 has no RDPEGFX, so on the dev machine this row records a decoder micro-benchmark
//! only, labelled "dev machine, synthetic, NOT the gating number", and stays BLOCKED-LAB.

use crate::types::{CheckResult, Ctx, Status};

pub async fn run(ctx: &Ctx) -> CheckResult {
    let mut r = CheckResult::new(
        11,
        "SW H.264 baseline: egfx-native AVC420 1080p, CPU% + ms/frame, dedicated thread",
    );
    #[cfg(windows)]
    {
        let out = ctx.out.clone();
        match tokio::task::spawn_blocking(move || crate::h264_bench::run(&out)).await {
            Ok(Ok(b)) => {
                r.ev(format!("[dev machine, synthetic ffmpeg testsrc2 main-profile stream, NOT the gating number] stream = {}", b.stream));
                r.ev(format!(
                    "decode (MF software MFT + CPU NV12->RGBA): {} AUs, {} pictures out, picture {}x{}",
                    b.frames, b.produced, b.width, b.height
                ));
                r.ev(format!(
                    "ms/frame p50={:.2} p95={:.2} max={:.2}; max throughput {:.0} fps",
                    b.ms_p50, b.ms_p95, b.ms_max, b.throughput_fps
                ));
                r.ev(format!(
                    "paced 30 fps CPU: {:.1}% of one core = {:.1}% of this machine ({} logical CPUs; process-wide incl. MF worker)",
                    b.paced_cpu_pct_one_core, b.paced_cpu_pct_machine, b.logical_cpus
                ));
            }
            Ok(Err(e)) => r.ev(format!("dev-machine benchmark not run: {e:#}")),
            Err(e) => r.ev(format!("benchmark task failed: {e}")),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = ctx;
        r.ev("egfx-native is Windows-only; benchmark skipped");
    }
    r.note("Threading finding: MediaFoundationH264Decoder owns its own `h264-decoder` std::thread, but H264Decoder::decode() BLOCKS the caller (mpsc recv_timeout) while ActiveStage::process() runs. The session pump must therefore not run on a shared Tokio worker; run it on a dedicated thread (or block_in_place).");
    r.note(
        "xrdp 0.9.24 (container) has no RDPEGFX/H.264; live AVC420 session is lab-only (--lab).",
    );
    if ctx.lab {
        return live(ctx, r).await;
    }
    r.with(Status::BlockedLab)
}

/// Lab path: real EGFX session with the MF decoder; whole session pumped on a dedicated thread.
#[cfg(windows)]
async fn live(ctx: &Ctx, mut r: CheckResult) -> CheckResult {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use crate::gfx::{gfx_channels, summarize, GfxStats};

    let stats: crate::gfx::SharedGfx = Arc::new(Mutex::new(GfxStats::default()));
    let (ctx2, stats2) = (
        crate::types::Ctx::new(
            ctx.server.clone(),
            ctx.user.clone(),
            ctx.domain.clone(),
            ctx.password(),
            ctx.out.clone(),
            true,
        ),
        stats.clone(),
    );
    let handle = std::thread::Builder::new()
        .name("g2a-session".into())
        .spawn(move || -> anyhow::Result<f64> {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            rt.block_on(async {
                let dec = ironrdp_egfx_native::MediaFoundationH264Decoder::new(
                    ironrdp_egfx_native::YuvMatrix::Bt709Full,
                )
                .map_err(|e| anyhow::anyhow!("decoder: {e}"))?;
                let mut s =
                    super::open(&ctx2, gfx_channels(Some(Box::new(dec)), stats2), &[]).await?;
                let t0 = Instant::now();
                s.pump_until(Duration::from_secs(40), |_| false).await?;
                Ok(t0.elapsed().as_secs_f64())
            })
        });
    match handle {
        Ok(h) => match h.join() {
            Ok(Ok(secs)) => r.ev(format!(
                "lab live {secs:.0}s on dedicated thread: {}",
                summarize(&stats)
            )),
            Ok(Err(e)) => r.ev(format!("lab live error: {e:#}")),
            Err(_) => r.ev("lab live thread panicked"),
        },
        Err(e) => r.ev(format!("cannot spawn thread: {e}")),
    }
    let avc = stats
        .lock()
        .map(|s| s.updates_by_codec.get("Avc420").copied().unwrap_or(0))
        .unwrap_or(0);
    r.note("Play a 1080p video on the lab host during the run; CPU% for the gating number comes from Task Manager/perf counters on the team laptop.");
    r.with(if avc > 0 {
        Status::Pass
    } else {
        Status::Partial
    })
}

#[cfg(not(windows))]
async fn live(_ctx: &Ctx, r: CheckResult) -> CheckResult {
    r.with(Status::Skipped)
}
