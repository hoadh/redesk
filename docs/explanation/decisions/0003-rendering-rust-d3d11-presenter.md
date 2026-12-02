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
- **Review M4 (fixed in P05):** `PresenterView::detach_on_ui_thread()` is the explicit path. Dropping an attached view quiesces rendering on any thread, then clears the panel directly on the UI thread, or posts the clear to the `UiDispatcher` supplied at view creation. Panels are claimed by COM identity, so a late posted clear after a newer attach of the same panel is a no-op. Only without a dispatcher (or once it is gone) does the panel keep the last frame; that is logged at error level and the panel reference is leaked, never released off-thread.
- WARP offscreen tests check upload pixel-exactly (`core/crates/platform-windows/tests/presenter_warp_offscreen.rs`), plus the FFI-level `Warp_presenter_renders_offscreen_through_ffi`.

## Production presenter (Phase 05)

Module map (`platform-windows/src/presenter/`): `device_pool` (refcounted device per pool kind, replaced on loss or `on_adapter_changed`), `view_epoch` (epoch gate + quiesce), `view_binding` (UI dispatcher, panel ownership, swapchain creation), `presenter_view` (lifecycle), `canvas` (CPU framebuffer, dirty rects), `canvas_texture`, `renderer` + `shaders` + `shaders/quad.hlsl` (fxc at build time, `include_bytes!`), `scaling`, `cursor_overlay`, `render_loop`, `render_supervisor`, `device_lost`, `frame_sink_impl`.

- **Epochs and quiesce:** every attach starts a new epoch. A render pass needs a present permit (gate open and epoch current). Detach closes the gate, waits up to **500 ms** for an in-flight present, then forces on (counter `quiesce_forced`) and advances the epoch; only then does `SetSwapChain(null)` run on the UI thread.
- **Shutdown order:** sessions close, then `detach_on_ui_thread` per view (UI thread), drop views, drop the factory and device pool last.
- **Sink never blocks on the GPU:** `update` memcpys the rects into the CPU canvas under a short lock (worst case one full-frame copy, 4K about 8 ms measured) and signals one event. The render thread waits for the swapchain latency object, then takes all dirty rects (any number of updates per vsync coalesce into one upload and one present), copies them to a scratch buffer under the lock and uploads after releasing it. More than 16 rects collapse to their bounding box; at >= 60% coverage the upload becomes full. Every rect is clamped or rejected against the canvas; malformed sources (short data, bad stride, size mismatch) are rejected and counted.
- **Scaling:** Fit (letterbox, theme color), ActualSize with clamped pan, RemoteResize 1:1 from the top-left. Point sampling for 1:1 and integer upscales; linear (no mips) for fractional scales and downscales.
- **Render supervisor:** a render-thread panic rebuilds the GPU resources from the CPU canvas and restarts **once**; the second panic sets the view `Failed` (queryable status + callback). The session keeps running because protocol threads only write the CPU canvas. A new attach resets it.
- **One immediate context, one lock (review H1, 2026-12-01):** all views of a pool share one device and therefore one immediate context. `SetMultithreadProtected(TRUE)` only makes each single call atomic; the pipeline state (render target, shaders, constant buffer, SRV) lives in the context, so two views rendering at once could draw one session into the other view's back buffer. `SharedDevice::lock_context()` is a device-scoped mutex held for a whole pass (bind, draw, unbind), for canvas uploads, readbacks and `Flush`, and released **before** `Present` (a vsync-blocked present never stalls another view). The legacy diagnostics `Presenter` goes through the same lock. WARP test `concurrent_views_on_one_device_never_bleed_into_each_other` (two 256x256 views, distinct colours, 150+ checked frames each) fails immediately without the lock.
- **Recovery wakes siblings (review M1):** `DevicePool::invalidate` wakes every subscribed view, and every successful recovery wakes its own render loop, so an idle view rebinds a new swapchain *and presents the canvas* at once instead of staying blank until the remote desktop changes (test `an_idle_view_repaints_after_a_siblings_device_loss`). A resize or DPI change alone re-presents the last canvas at the new size (test `resize_and_dpi_change_re_present_the_last_canvas`, pixel-exact).
- **Device lost:** `GetDeviceRemovedReason` per pass and DXGI removal HRESULTs from present/draw trigger recovery: pooled device replaced, new swapchain, panel re-bound on the UI thread through the dispatcher, full re-upload. Adapter changes bump the pool generation and wake every view. Limits: panel views need a dispatcher (else `Failed`); tests force the loss with the `test-hooks` feature, which runs the real recovery path but on a healthy old device (no real TDR was triggered); adapter selection is the default adapter per pool kind (no per-monitor pick yet).

### Integration into the session host (Phase 05, 2026-12-01)

**Panel binding thread.** `SetSwapChain` and every other XAML touch must run on the UI thread, while device creation (50-200 ms) must not. The FFI therefore splits showing a session in two: `await PrepareView(session)` (blocking pool: creates the `PresenterView` and, once, the device; the session's frames start filling the view's canvas) and `BindPanel(session, panelPtr, w, h, scale)` (synchronous on the UI thread: validates the pointer with `QueryInterface(ISwapChainPanelNative)`, creates the swap chain on the warm device, binds, requests a full refresh). `Detach` is the UI-thread counterpart (quiesce, `SetSwapChain(null)`, release). The old async `Attach` could not bind on the UI thread and was removed (pre-release, recorded in `ffi-api.md`). The shell reads the panel pointer right before `BindPanel` and skips it if the panel unloaded while `PrepareView` ran, so a stale pointer never reaches Rust.

**UiDispatcher design.** The presenter needs the UI thread from other threads (device-loss re-bind from the render thread, deferred panel clear of a dropped view). Closures cannot cross uniffi, so the FFI exposes a callback interface `UiThread { post(token) }` implemented in C# (enqueue on the `DispatcherQueue`, throw when the queue is gone) and the call back `SessionApi.RunUiJob(token)` on the UI thread. Rust keeps the pending closures keyed by token (`UiBridge`) and implements the presenter's `UiDispatcher` on top, so the presenter code did not change. Registered once after `StartCore`; without it the two cases degrade as documented above.

**Shutdown without double detach.** The shell detaches (and thereby destroys) every view on the UI thread before `Shutdown`. The platform's `DetachViews` stage then only stops views still in the factory (`PresenterFrameSinkFactory::shutdown_views`): quiesce, join, panel release through the UI bridge. A view that was destroyed is gone from the factory, so nothing is detached twice, and no step waits on the UI thread (the C# shutdown is `await`ed). Stage order: adapter watch + OS events stop, views, (device pool dropped with them), keyboard hook, clipboard revoke.

**Input mapping (single source of truth).** The shell sends raw input: OS scancodes, view-local DIPs, 120-per-notch wheel deltas. Rust maps it per view with the layout the presenter is drawing (`PresenterView::map_dip`, using the DPI scale of the swap chain): picture/letterbox rules of `input::pointer` (clamp moves, drop presses in the letterbox, never drop releases), `os_to_wire` for keys, wheel accumulation. The mapped position also drives the software cursor.

**Cursor (decision update).** The software overlay stays the default. Hiding the local cursor from C#: WinUI 3 `ProtectedCursor` has no hidden shape (`InputSystemCursorShape` has no blank entry and there is no HCURSOR factory), so the view hides it with the Win32 `ShowCursor` display counter while the pointer is over a connected, attached view (balanced per view, restored on exit, unload and render failure). Not verified visually in the automated smoke (the screenshot API does not capture the cursor); the counter state is reported in the smoke JSON.

**Loopback frames.** The test connector can push a moving pattern at N fps (`frames_fps`), which makes the whole path testable without a protocol: `--p05-loopback-smoke` in the Release + diagnostics app (numbers below).

### Phase 05 end-to-end evidence (2026-12-01, dev box AMD Radeon 780M, Release + diagnostics, observational)

`Start-Process -Wait ... --p05-loopback-smoke=15` (`plans/reports/p05-loopback-smoke.json`): a real `SessionView` in a tab, 1424x674 px panel, 1280x720 loopback desktop (about 21 fps pattern: the loopback timer ticks at the Windows timer granularity), hardware device.

| Measure | Result |
|---|---|
| Frames sent by the loopback connector / frames presented | 320 / 321 (ratio 1.003) |
| Presenter CPU per frame avg / max | 0.69 ms / 14.2 ms |
| Device recoveries, render restarts, forced quiesce | 0, 0, 0 |
| Input: results of 12 synthetic events | 11 queued, 1 ignored (unmappable scancode 0); a press in the letterbox: ignored |
| Pointer: DIP centre of the view -> loopback probe | (640.0, 360.0) remote px, expected (640, 360) |
| Focus gain/loss, tab close | no error; presenter released after close; `Shutdown` clean |
| Vsync intervals / missed | 898 / 577 (about 36 % "on time"): by definition, 21 fps content on a 60 Hz display; the G1 metric only applies to per-vsync content |

G1 re-check after the integration: `--g1-present=20` 1920x1080, 1197 frames, 99.83 % on time (2 missed of 1199); `--g1-storm=10` 100000 emitted = delivered = handled, 0 gaps.

### Cursor decision

(b) **Software overlay in the presenter** is implemented and is the default (`CursorMode::Overlay`). The shape (BGRA premultiplied, hotspot) comes from `FrameSink::pointer`, the position from `PresenterView::set_pointer_position` (remote pixels; `view_to_remote` maps view pixels), and it is drawn as an alpha-blended quad clipped to the canvas and scaled with it. `PointerUpdate::Default` draws a built-in arrow. (a) WinUI `ProtectedCursor` from an HCURSOR is not implemented: it needs C#, and to my knowledge WinUI 3 has no public InputCursor-from-HCURSOR factory (system shapes, or a `.cur` file via `InputDesktopResourceCursor`; unverified here). `CursorMode::Hidden` lets the shell show a native cursor instead. With the overlay the shell must hide the local cursor over the panel, otherwise two cursors show.

### Hardening numbers (2026-12-01, dev box AMD Radeon 780M, release build, observational)

Method: a real `SwapChainPanel` cannot be created from Rust tests, so these drive the production render path on an unbound composition swapchain of the hardware device (`tests/presenter_hardware_numbers.rs`, `--ignored`). "On time" = a present completed within each 33.3 ms tick of a synthetic 30 fps producer. Compositor pacing is only covered by the G1 run in the app.

| Scenario | Result |
|---|---|
| 4K30, 1080p dirty region per frame | 299-301 of 300-301 ticks on time (99.7-100%), CPU copy 3.9 ms, render CPU avg 3.0-4.4 ms |
| 4K30, full 4K frame per frame (~33 MB) | **bimodal, see below**: 100% (3 of 7 runs), 94.7%, 96.0%, 98.3%, 85.0% |
| 4K30, 256x256 dirty rect | 100% in every run, render CPU avg 0.8-1.4 ms |
| 100 resizes + DPI changes (1.0-2.5x), 5 ms apart | about 0.55-0.6 s total, view stays Running. A resize or DPI change bumps the settings generation and wakes the render loop, which re-presents the last canvas (pixel-exact WARP test `resize_and_dpi_change_re_present_the_last_canvas`). The earlier QA failure was a racy hardware test (it sampled the present counter after the last re-present); fixed. |
| 100x detach + attach | avg 2.0-8.5 ms, max 3.6-31 ms, 0 forced quiesce |
| Forced device loss, 5 rounds | back on screen in 168-267 ms (rebuild 134-220 ms; was 85-136 ms with the desktop idle); target <= 1 s |

**Correction (2026-12-01).** The earlier line "full 4K frame: 300/300 (100%)" was one lucky run, not a reproducible figure. Seven later runs on the same box (one of them the QA report) gave 100% three times (render CPU avg 8.3-10.7 ms, max 31-55 ms) and 94.7 / 96.0 / 98.3 / 85.0% otherwise (render CPU avg 14-29 ms, max 85-135 ms). The misses coincide with other desktop activity (the dev box was in interactive use): a Radeon 780M shares DDR with the CPU, and a full 4K frame at 30 fps moves about 1 GB/s through four copies (producer into the CPU canvas, canvas into the scratch buffer, driver staging copy inside `UpdateSubresource`, GPU copy). So **the >= 99% hardening target for full-frame 4K30 is met on an idle desktop and not met under load on this iGPU**; it is not met reproducibly and must not be quoted as 100%. 4K with dirty regions (the real remote-desktop case) meets it every time.

Profile of one full 4K frame (idle desktop, averages): `take_changes` (copy into scratch, under the canvas lock) 4.2 ms, `UpdateSubresource` 3.0 ms, draw 0.07 ms, `Present` 3.4 ms; about 10.7 ms of the 33 ms budget. Change made: a full-width dirty rect is now copied with one `memcpy` instead of one per row (the per-row loop was cheap, so the gain is small). Not done, with reasons: uploading straight from the canvas under its lock would remove a 33 MB copy but blocks the protocol thread for the whole upload; a dynamic staging texture with `Map(WRITE_DISCARD)` would save the driver's temporary copy but needs an extra GPU copy and a second code path, and cannot be judged on this noisy machine. Both are worth trying on the team laptops before G1.

WARP CI: scaling goldens (<= 1 LSB; pixel-exact for point sampling), a 1,000-op seeded lifecycle fuzz with a fake panel and fake UI thread (no present after a completed detach, no forced quiesce, panel touched only on the UI thread), device-loss recovery <= 1 s, panic restart/fail, coalescing counts.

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
