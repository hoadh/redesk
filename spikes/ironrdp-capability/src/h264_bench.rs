//! Windows-only SW H.264 decode micro-benchmark (row 11 evidence on the dev machine).
//!
//! Feeds a synthetic Annex-B 1080p30 stream (generated with ffmpeg when available) through
//! `ironrdp_egfx_native::MediaFoundationH264Decoder` (= CLSID_MSH264DecoderMFT, no D3D manager,
//! software decode + CPU NV12->RGBA) on a DEDICATED std::thread, never a Tokio worker.
//! Numbers from this path are labelled "dev machine, synthetic, NOT the gating number".

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use ironrdp_egfx::decode::H264Decoder;
use ironrdp_egfx_native::{MediaFoundationH264Decoder, YuvMatrix};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

#[derive(Debug)]
pub struct BenchResult {
    pub frames: usize,
    pub produced: usize,
    pub width: u32,
    pub height: u32,
    pub ms_p50: f64,
    pub ms_p95: f64,
    pub ms_max: f64,
    pub throughput_fps: f64,
    pub paced_cpu_pct_one_core: f64,
    pub paced_cpu_pct_machine: f64,
    pub logical_cpus: usize,
    pub stream: String,
}

fn cpu_time() -> Duration {
    let (mut c, mut e, mut k, mut u) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: valid pseudo-handle and out-pointers to live locals.
    let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
    if ok.is_err() {
        return Duration::ZERO;
    }
    let to100ns = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
    Duration::from_nanos((to100ns(k) + to100ns(u)) * 100)
}

/// Split an Annex-B stream into access units (one slice NAL per frame; SPS/PPS/SEI attach to the next slice).
pub fn split_access_units(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(if i > 0 && data[i - 1] == 0 { i - 1 } else { i });
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut aus = Vec::new();
    let mut au_start = 0;
    for (n, &s) in starts.iter().enumerate() {
        let hdr = data[s..]
            .iter()
            .position(|&b| b == 1)
            .map_or(s, |p| s + p + 1);
        let nal_type = data.get(hdr).map_or(0, |b| b & 0x1F);
        let end = starts.get(n + 1).copied().unwrap_or(data.len());
        if nal_type == 1 || nal_type == 5 {
            aus.push(&data[au_start..end]);
            au_start = end;
        }
    }
    aus
}

fn make_stream(out: &Path) -> Result<PathBuf> {
    if let Ok(p) = std::env::var("REDESK_H264_STREAM") {
        return Ok(PathBuf::from(p));
    }
    let path = out.join("synthetic-1080p30.h264");
    if path.exists() {
        return Ok(path);
    }
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=1920x1080:rate=30",
            "-t",
            "10",
        ])
        .args([
            "-c:v",
            "libx264",
            "-profile:v",
            "main",
            "-bf",
            "0",
            "-g",
            "30",
            "-pix_fmt",
            "yuv420p",
            "-f",
            "h264",
        ])
        .arg(&path)
        .status()
        .context("ffmpeg not runnable (set REDESK_H264_STREAM to an Annex-B file)")?;
    if !status.success() {
        bail!("ffmpeg failed");
    }
    Ok(path)
}

/// Runs on a dedicated `std::thread`.
pub fn run(out: &Path) -> Result<BenchResult> {
    let stream_path = make_stream(out)?;
    let data =
        std::fs::read(&stream_path).with_context(|| format!("read {}", stream_path.display()))?;
    let au_count = split_access_units(&data).len();
    if au_count < 30 {
        bail!("stream has only {au_count} access units");
    }
    let stream = format!(
        "{} ({au_count} AUs, {} KiB)",
        stream_path.display(),
        data.len() / 1024
    );
    let data1 = data.clone();
    let logical_cpus = std::thread::available_parallelism().map_or(1, usize::from);
    let t = std::thread::Builder::new()
        .name("g2a-h264-bench".into())
        .spawn(move || -> Result<(Vec<f64>, usize, (u32, u32))> {
            let aus = split_access_units(&data1);
            let mut dec = MediaFoundationH264Decoder::new(YuvMatrix::Bt709Full)
                .map_err(|e| anyhow::anyhow!("decoder: {e}"))?;
            let mut times = Vec::new();
            let mut produced = 0;
            let mut dims = (0, 0);
            for au in &aus {
                let t0 = Instant::now();
                if let Ok(f) = dec.decode(au) {
                    produced += 1;
                    dims = (f.width(), f.height());
                }
                times.push(t0.elapsed().as_secs_f64() * 1000.0);
            }
            Ok((times, produced, dims))
        });
    let (mut times, produced, dims) = t
        .context("spawn bench thread")?
        .join()
        .map_err(|_| anyhow::anyhow!("bench thread panicked"))??;
    let frames = times.len();
    let total_ms: f64 = times.iter().sum();
    times.sort_by(|a, b| a.total_cmp(b));
    let pct = |p: f64| times[((times.len() as f64 - 1.0) * p) as usize];

    // Paced run at 30 fps: CPU% over wall time (includes the MF worker thread: process-wide times).
    let data2 = data.clone();
    let paced = std::thread::Builder::new()
        .name("g2a-h264-paced".into())
        .spawn(move || -> Result<(f64, f64)> {
            let aus = split_access_units(&data2);
            let mut dec = MediaFoundationH264Decoder::new(YuvMatrix::Bt709Full)
                .map_err(|e| anyhow::anyhow!("decoder: {e}"))?;
            let frame = Duration::from_micros(33_333);
            let (cpu0, w0) = (cpu_time(), Instant::now());
            for (i, au) in aus.iter().enumerate() {
                let due = w0 + frame * u32::try_from(i).unwrap_or(u32::MAX);
                let _ = dec.decode(au);
                if let Some(wait) = due.checked_duration_since(Instant::now()) {
                    std::thread::sleep(wait);
                }
            }
            let wall = w0.elapsed().as_secs_f64();
            let cpu = (cpu_time() - cpu0).as_secs_f64();
            Ok((cpu / wall * 100.0, wall))
        });
    let (one_core, _wall) = paced
        .context("spawn paced thread")?
        .join()
        .map_err(|_| anyhow::anyhow!("paced thread panicked"))??;
    Ok(BenchResult {
        frames,
        produced,
        width: dims.0,
        height: dims.1,
        ms_p50: pct(0.5),
        ms_p95: pct(0.95),
        ms_max: *times.last().unwrap_or(&0.0),
        throughput_fps: frames as f64 / (total_ms / 1000.0),
        paced_cpu_pct_one_core: one_core,
        paced_cpu_pct_machine: one_core / logical_cpus as f64,
        logical_cpus,
        stream,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_two_frames() {
        // SPS, PPS, IDR slice, then a non-IDR slice (4-byte and 3-byte start codes).
        let mut d = vec![
            0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 2, 0, 0, 0, 1, 0x65, 3, 3,
        ];
        d.extend_from_slice(&[0, 0, 1, 0x41, 9, 9]);
        let aus = split_access_units(&d);
        assert_eq!(aus.len(), 2);
        assert_eq!(aus[0].len(), 19);
        assert_eq!(aus[1], &[0, 0, 1, 0x41, 9, 9]);
    }
}
