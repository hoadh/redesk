# Performance reference hardware

**Type:** Reference. Gating numbers are measured on the team's own laptops, listed below. Complete this page before Phase 02 starts.

## Recorded machines

| Id | Role | CPU | Arch | GPU + driver | RAM | Display | OS build | Power plan | Form factor |
|---|---|---|---|---|---|---|---|---|---|
| dev-01 | gating (x64) | AMD Ryzen 9 8945HS (8C/16T) | x64 | AMD Radeon 780M iGPU, driver 32.0.32015.7029 | 45.8 GB | 1920x1080 @ 59/60 Hz | Windows 11 Pro 26H2, build 26300 | Balanced | unconfirmed |
| _(team to fill)_ | | | | | | | | | |
| _(team to fill)_ | | | | | | | | | |

Rules:

- Gating runs on **every x64 team laptop** listed above. Add a row before a machine is used for gating.
- **Arm64:** gating applies only if a team laptop is arm64. Otherwise arm64 is build + smoke only (`windows-11-arm` CI runner).
- Record any change to power plan, driver, or display mode in the table and re-run the affected gate.

## Gating numbers

| # | Metric | Definition | Threshold | Gate and phase |
|---|---|---|---|---|
| 1 | 1080p60 present on time | At 1920x1080 and 60 Hz, share of frames displayed on time over 5 min. Measured with DXGI frame statistics / PresentMon displayed time. | >= 99 % | G1 (Phase 02); re-checked after hardening (Phase 05) |
| 2 | Idle CPU | CPU of the redesk process (CPU time / wall time / logical CPUs) with one idle, connected session (static desktop, no input, window visible), 5-min average (`tools/perf/measure-idle-cpu.ps1`). The system total is recorded too but does not gate: it includes other processes and a local test server. Changed from system total by user decision 2026-12-10. | <= 1 % | Phase 06 (RDP); shared with VNC idle (Phase 07) |
| 3 | H.264 1080p60 CPU | Total system CPU for 1080p60 H.264 on the hardware decode path. | <= 15 % (HW path) | Phase 09 (G2b, HW H.264). SW-decode baseline: TBD at G2a (Phase 03) |
| 4 | Terminal throughput | `cat` of a 100 MB file: sustained bytes per second from channel receive to terminal processing. | >= 30 MB/s | Phase 08 (SSH terminal) |

Observational metrics (recorded, not gating): frame latency, input latency, working set, VNC decode fps, cold start. See the phase files.

## Re-baseline

If a threshold fails on the team's hardware, change it only with the user's decision. Record the old value, the new value, and the reason in [roadmap](../project/roadmap.md).

## Idle CPU (gate 2) measurement

Script: `tools/perf/measure-idle-cpu.ps1`. Connect one session to a static desktop, leave the window visible and untouched, then run `powershell -File tools/perf/measure-idle-cpu.ps1 -DurationSec 300`. It prints the redesk process CPU (CPU time / wall time / logical CPUs) and the system total. The gate uses the process number. The system total includes every other process, and a local Docker test server too; it is recorded for information only.

| Date | Machine | Session | Process CPU (5 min avg) | System total |
|---|---|---|---|---|
| 2026-12-10 | dev laptop, 16 logical CPUs (not team hardware) | VNC, Release + diagnostics, `vnc-none` static pattern on local Docker | 0.001 % (max 30 s step 0.003 %) | 5.26 % (includes Docker and other apps) |

RDP idle is measured in Phase 06.

## VNC decode throughput (observational)

Release build, one 1920x1080 full frame, one thread, synthetic content (`core/crates/redesk-vnc/benches/decode_throughput.rs`). Measured on the dev laptop 2026-12-02, not on the team reference hardware. Not a gate.

| Content | Encoding | ms/frame | fps |
|---|---|---|---|
| Desktop-like | ZRLE | 5.5-5.8 | 174-183 |
| Desktop-like | Tight copy | 6.8 | 148 |
| Smooth gradient | Tight | 19.8-21.1 | 47-50 |
| Smooth (6 MB inflate) | ZRLE | 27.5-28.4 | 35-36 |
| Noise (worst case) | ZRLE | 27.7 | 36 |
| Palette (8 colours) | Tight | 9.1 | 110 |
| Solid fill | Tight | 1.4 | 699 |
| JPEG q80 | Tight | 9.5 | 106 |

Typical desktop content clears 60 fps. Full-frame noise does not; inflate speed sets that limit. Context: [VNC session](../explanation/vnc-session.md).

## Related

[Roadmap](../project/roadmap.md), [ADR 0003](../explanation/decisions/0003-rendering-rust-d3d11-presenter.md)
