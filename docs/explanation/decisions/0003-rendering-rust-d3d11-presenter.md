# ADR 0003: Rendering = Rust-side D3D11 presenter

**Status:** Proposed. G1 #6 passed a 20 s smoke run on dev-01. Accept after the 5-min run on every x64 team laptop.

## Context

Remote frames arrive as Rust-decoded buffers. They must reach a XAML surface at 1080p60 with low CPU. Frame data should not cross the FFI boundary every frame.

## Decision

The Rust side owns the presenter in `platform-windows`:

- Shared D3D11 device, created off the UI thread.
- Composition swapchain bound to a `SwapChainPanel` (`SetSwapChain` on the UI thread).
- Render thread under `panic_guard` draws dirty rects and calls `Present`.
- Software cursor overlay as fallback if `ProtectedCursor` cannot be used.
- CI has no GPU: presenter tests run on WARP (offscreen).

## Gating

- Gate G1 number 1: 1080p60 frames presented on time >= 99% over 5 min on each x64 team laptop (`docs/reference/perf-reference-hardware.md`).
- Metric: DXGI frame statistics / PresentMon displayed time.

## Implementation (Phase 02)

- `platform-windows::presenter`: composition swapchain `B8G8R8A8`, `FLIP_SEQUENTIAL`, 2 buffers, `FRAME_LATENCY_WAITABLE_OBJECT`, max latency 1, inverse-DPI `SetMatrixTransform`.
- Full-frame CPU test pattern uploaded with `UpdateSubresource` each frame (worst-case remote update).
- `PanelBinding` validates the foreign `IInspectable*` by QueryInterface(`ISwapChainPanelNative`), is UI-thread pinned, and is leaked (not Released) if dropped off the UI thread.
- Review fixes (2026-11-30): upload size always taken from the back buffer (a queued resize can no longer cause an over-read); stop event waited together with the latency object (detach no longer stalls up to 1 s); kernel handles owned by `OwnedHandle` (closed on unwind too); `WAIT_FAILED` faults instead of spinning; `PanelBinding` enforces its UI-thread release rule in its own `Drop`.
- **Known gap (review M4, P05):** a presenter finalized without `detach()` cannot clear the panel off the UI thread; the panel keeps the last frame. The P05 presenter API marshals detach to the UI thread.
- WARP offscreen tests check upload pixel-exactly (`core/crates/platform-windows/tests/presenter_warp_offscreen.rs`), plus the FFI-level `Warp_presenter_renders_offscreen_through_ffi`.

## G1 #6 evidence

| Run | Machine | Size | Frames / vsyncs | Missed | On time | CPU/frame avg / max |
|---|---|---|---|---|---|---|
| 2026-11-28, 20 s smoke, full screen | dev-01 (Radeon 780M, 60 Hz) | 1920x1079 | 1199 / 1199 | 0 | 100% | 3.6 ms / 14.1 ms |

Command: `bin/diag-true/x64/Release/.../Redesk.exe --g1-present=300 --out=g1-present.json` (Release build with `-p:RedeskDiagnostics=true`). **Pending:** the 5-min run on every x64 team laptop. Known issue: the panel came out 1 px short (1079), probably DIP-to-pixel rounding. Fix it in P05 resize/DPI hardening.

## Fallbacks

| Failure | Fallback | Cost |
|---|---|---|
| Presenter misses G1 | Rust renders to a shared NT-handle texture; C# (Vortice) owns the swapchain | +1 wk |
| Hybrid-GPU pacing jitter | Create the device on the adapter driving the window's monitor | within G1 |

## Rejected alternative

C# renders (SharpDX/Vortice). Frame data crosses FFI each frame and the logic splits across two languages.

## Related

[ADR 0002](./0002-ffi-uniffi-0-32.md), [ADR 0001](./0001-rdp-engine-ironrdp.md), [architecture](../architecture.md)
