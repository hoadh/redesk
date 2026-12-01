# Phase 05: Windows Platform Foundations + Session Host

## Context Links
- [plan.md](./plan.md)
- [researcher-02 §3 rendering, §4 input/clipboard](./research/researcher-02-windows-ui-ffi-packaging.md)
- Phase 02 presenter + ADR 0003; P04 API (`C:\Users\dev\workspace\redesk\docs\reference\ffi-api.md`)
- [red-team adjudication](./reports/red-team-261127-1953-adjudication.md) rows 3, 7, 10, 14, 15

## Overview
- Priority: P1
- Status: Pending
- Effort: ~4 wk, E1 W3-W6. Blocked by G1. Codes against P04 traits as they land (provisional, small PRs). No stubs or freeze tags. <!-- RT#3 -->
- Production presenter (incl. hardening moved from G1), input pipeline, clipboard bridge, monitors, `SystemEvents`, panic containment for all native entry points, and the generic C# session host (`SessionView`, `PromptDialog`, dev quick-connect).

## Key Insights
- Hardening moved from G1: 4K30, resize/DPI bursts, detach/attach, device-lost recovery, arm64 measurements, dll-hash fail-safe UX. <!-- RT#3 -->
- Lifecycle: <!-- RT#15 -->
  - **View epochs**: every attach increments an epoch; render thread drops work tagged with stale epochs (no present to a detached panel).
  - **Shared D3D11 device per adapter** (refcounted), created off the UI thread; adapter change (SystemEvents) -> recreate + rebind all views.
  - **Quiesce before `SetSwapChain(null)`**: stop render thread for that view, wait for its in-flight present, then detach on UI thread.
  - **Shutdown order**: sessions cancel -> render threads join -> views detach -> device release -> runtime shutdown -> hook uninstall -> clipboard ownership revoke.
- Panic containment: `panic_guard` (catch_unwind) on every `extern "system"` callback (LL hook proc, WndProc, clipboard window), every COM method (`#[implement]` IDataObject/IStream later), and every thread entry. A **render-thread supervisor** restarts a crashed render thread once, then marks the view failed (session survives, shows "rendering error, reattach"). Opt-in local minidump writer. <!-- RT#7 -->
- Two keyboard paths, one output `(scancode, extended, down, text)`: windowed `PreviewKeyDown/Up` (Handled), fullscreen/grab `WH_KEYBOARD_LL` on a dedicated thread (callback only posts to a channel; ~300 ms OS timeout).
- SAS (Ctrl+Alt+Del) and Win+L cannot be intercepted -> toolbar action via protocol.
- `ToUnicodeEx(..., 0x4)` (no keyboard state change) for `text`.
- Clipboard: <!-- RT#10 -->
  - Local clipboard is **announced and answered only to the focused session**. Background sessions never see local clipboard changes or data.
  - Honor exclusion formats: `ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory=0`, `Clipboard Viewer Ignore` (password managers). Such content is never sent.
  - Remote->local writes only from the focused session.
  - On exit/session close: revoke clipboard ownership (`OleFlushClipboard` or empty if we own delayed-render formats) so no dangling delayed formats remain.
  - Echo-loop guard via sequence number + ownership flag. STA clipboard thread.
- Shaders **precompiled** at build (fxc/dxc in build.rs from Windows SDK, bytecode embedded); no runtime d3dcompiler dependency. <!-- RT#14 -->
- Perf metrics defined: input latency = OS input timestamp (`GetMessageTime`/hook `time`) -> bytes queued; frame latency = frame bytes received -> PresentMon displayed time. Targets observational except gating #1 (1080p60 present, from G1). <!-- RT#14 -->
- `SystemEvents` impl: `WM_POWERBROADCAST`, `NotifyNetworkConnectivityHintChange`, `WM_DISPLAYCHANGE`, DXGI adapter change -> core broadcast for all protocols. <!-- RT#15 -->
- Remote cursor: spike (a) WinUI `ProtectedCursor` from HCURSOR if possible, (b) software cursor overlay in presenter.
- CI has no GPU: presenter tests on WARP offscreen.

## Requirements
Functional
- Presenter `FrameSink`: canvas texture, dirty-rect upload, scaling (Fit letterbox, Actual size w/ pan, Remote-resize 1:1), letterbox theme color, pointer overlay (if chosen), view epochs, shared device, device-lost recovery, multi-view-ready source rect. <!-- RT#15 -->
- Hardening from G1: 4K30, 100 rapid resizes + DPI moves, 100x detach/attach, forced device-lost recovery <= 1 s, arm64 run (gated only if a team laptop is arm64; else build + smoke on `windows-11-arm`). <!-- RT#3 --> <!-- Updated: Validation Session 1 - arm64 gating rule -->
- Input: scancode table, LL hook manager, release hotkey (Ctrl+Alt+Home default), pressed-key tracker, text resolution, pointer mapping, wheel accumulation.
- Clipboard text bridge with focus-only announce/answer + exclusion formats + ownership revoke. <!-- RT#10 -->
- Monitors, KLID, SystemEvents. <!-- RT#15 -->
- `panic_guard` everywhere native; render supervisor; opt-in minidump. <!-- RT#7 -->
- C#: `SessionView`, `PromptDialog` (Changed/Downgrade prompt has no accept path; server text labeled), `DevQuickConnectPage`; dll-hash fail-safe dialog UX. <!-- RT#6 RT#9 -->
Non-functional (observational unless noted) <!-- RT#14 -->
- Input: OS timestamp -> bytes queued p95 <= 2 ms.
- Frame: bytes received -> displayed <= 1 vsync + 4 ms p95 (<= 25% dirty 1080p).
- Hook callback p99 <= 50 us.
- Gating #1 retained: 1080p60 >= 99% on time (re-checked after hardening) on the team laptops in `perf-reference-hardware.md`. <!-- Updated: Validation Session 1 - perf HW -->

## Architecture
```
SessionView (C#)                        platform-windows
  Loaded -> attach(panelPtr) --------->  presenter: epoch++, shared device(adapter), bind (UI thread)
  Unloaded -> detach ----------------->  quiesce render(view) -> SetSwapChain(null)
  PreviewKeyDown -> send_input ------->  core session (lock-free)
  Fullscreen/Grab -> set_grab --------> input::keyboard_hook thread (panic_guard)
clipboard STA thread (msg-only HWND, panic_guard) <-> ClipboardBridge (focused session only)
system_events.rs -> core SystemEvents broadcast -> all sessions + tunnel pool
render supervisor -> restart once -> view failed event
```

## Related Code Files
Create (`C:\Users\dev\workspace\redesk\core\crates\platform-windows\src\`):
- `services.rs`, `keyboard_layout.rs`, `monitors.rs`, `system_events.rs` <!-- RT#15 -->, `minidump.rs` <!-- RT#7 -->
- `presenter\{view_binding.rs, view_epoch.rs, device_pool.rs, canvas.rs, scaling.rs, shaders.rs, cursor_overlay.rs, device_lost.rs, render_supervisor.rs, frame_sink_impl.rs}` <!-- RT#15 RT#7 -->
- `shaders\*.hlsl` + `C:\Users\dev\workspace\redesk\core\crates\platform-windows\build.rs` (precompile) <!-- RT#14 -->
- `input\{mod.rs, keyboard_hook.rs, scancode.rs, key_state_tracker.rs, text_resolution.rs, pointer.rs, grab_policy.rs}`
- `clipboard\{mod.rs, sta_thread.rs, text_clipboard.rs, exclusion_formats.rs, ownership.rs}` <!-- RT#10 -->
- tests: `C:\Users\dev\workspace\redesk\core\crates\platform-windows\tests\{scancode_table.rs, keyboard_hook_sendinput.rs, clipboard_text_roundtrip.rs, clipboard_focus_and_exclusion.rs, presenter_scaling_warp.rs, presenter_lifecycle_warp.rs}` <!-- RT#10 RT#15 -->
Modify: `C:\Users\dev\workspace\redesk\core\crates\platform-windows\src\presenter\{mod.rs, render_thread.rs, d3d11_device.rs}`, `src\panic_guard.rs`, `src\lib.rs`, `Cargo.toml`
Create: `C:\Users\dev\workspace\redesk\core\crates\redesk-ffi\src\platform_wiring.rs` (builds `PlatformServices` under `cfg(windows)`)
Create (C#, `C:\Users\dev\workspace\redesk\apps\windows\src\Redesk.App\`): `Controls\SessionView.xaml(.cs)`, `ViewModels\SessionViewModel.cs`, `Views\PromptDialog.xaml(.cs)`, `ViewModels\PromptViewModel.cs`, `Views\DevQuickConnectPage.xaml(.cs)`, `Views\InstallCorruptedDialog.xaml(.cs)` <!-- RT#6 -->
- `C:\Users\dev\workspace\redesk\apps\windows\tests\Redesk.App.Tests\{SessionViewModelTests.cs, PromptViewModelTests.cs}`
Modify: `C:\Users\dev\workspace\redesk\apps\windows\src\Redesk.App\Services\CoreHost.cs`, `MainWindow.xaml(.cs)` (temporary basic TabView)

## Implementation Steps
1. Device pool (per adapter, off UI thread), view epochs, quiesce/detach, shutdown order doc + code. <!-- RT#15 -->
2. Canvas + precompiled scaling shaders + letterbox. <!-- RT#14 -->
3. `FrameSink` impl (bounds-checked rect copies, per-vsync coalescing, pointer overlay).
4. Hardening suite: 4K30, resize/DPI bursts, detach/attach x100, forced device lost, adapter change via SystemEvents; arm64 run. <!-- RT#3 -->
5. `panic_guard` applied to hook proc, WndProcs, thread entries; render supervisor; minidump opt-in. <!-- RT#7 -->
6. Cursor spike -> pick; record ADR 0003.
7. Scancode table; windowed key path (C#).
8. LL hook thread + grab policy + release hotkey; text resolution; pressed-key tracker + FocusLost.
9. Pointer mapping.
10. Clipboard STA thread: text bridge, focus-only routing, exclusion formats, ownership revoke on exit, echo guard. <!-- RT#10 -->
11. Monitors, KLID, SystemEvents. <!-- RT#15 -->
12. `services.rs` + `platform_wiring.rs`.
13. C# SessionView, PromptDialog (server-text label; no accept on Changed/Downgrade), DevQuickConnect, InstallCorrupted dialog. <!-- RT#9 RT#6 -->
14. Key coverage matrix (en-US, de-DE, fr-FR, ja-JP IME).
15. Metrics instrumentation per defined events; record observational numbers. <!-- RT#14 -->

## Todo List
- [ ] device pool, epochs, quiesce, shutdown order
- [ ] canvas + precompiled shaders + scaling
- [ ] hardening suite (4K, resize/DPI, detach/attach, device lost, arm64)
- [ ] panic_guard everywhere + render supervisor + minidump opt-in
- [ ] cursor approach chosen
- [ ] keyboard (windowed + LL hook), text, pressed keys
- [ ] pointer mapping
- [ ] clipboard: focus-only, exclusion formats, ownership revoke
- [ ] monitors, KLID, SystemEvents
- [ ] services/platform_wiring
- [ ] C# SessionView, PromptDialog, DevQuickConnect, InstallCorrupted
- [ ] key coverage matrix pass
- [ ] D3D presenter-backed FrameSink (protocol frames -> presenter, never FFI)
- [ ] metrics recorded

## Success Criteria
- WARP: scaling golden compare (1 LSB); lifecycle test: 1,000 random attach/detach/resize/device-lost ops, no crash, no present to stale epoch. <!-- RT#15 -->
- Hardening numbers recorded (4K30 >= 99% on time; recovery <= 1 s).
- Panic injection (test feature) in hook proc, WndProc, render thread -> process survives; render supervisor restarts once. <!-- RT#7 -->
- Clipboard: background session receives zero local clipboard announcements (test); content with `ExcludeClipboardContentFromMonitorProcessing` never forwarded (test); after exit no redesk-owned delayed formats remain. <!-- RT#10 -->
- `keyboard_hook_sendinput` test green; key coverage matrix 100%.
- Changed/Downgrade prompt has no accept command (VM test).
- Gating #1 still met after hardening.

## Risk Assessment
| Risk | L | I | Mitigation |
|---|---|---|---|
| XAML eats keys in windowed mode | M | H | PreviewKeyDown + Handled; fallback LL hook when panel focused |
| LL hook removed by OS | M | H | Zero work in callback; re-install on grab toggle |
| No bitmap cursor API | M | M | Software overlay |
| Focus-only clipboard surprises users (copy in tab A, paste in tab B) | M | L | Announce on focus change (last local clipboard offered to newly focused session) |
| Epoch/quiesce bugs -> deadlock on detach | M | H | Timeouted quiesce (500 ms) then force-drop; lifecycle fuzz test |

## Security Considerations
- Hook active only when session window foreground + grab; key contents never logged.
- Clipboard focus-only, exclusion formats honored, size caps, ownership revoked on exit.
- Native entry points never unwind across FFI/OS boundaries (abort-free).
- Pointer/keys never forwarded to disconnected or background sessions.

## Next Steps
- With P04 -> P06 (E2), P07 (E3), P08 (E1 W7).

## Carry-over notes (2026-12-01, from P04)
- `ReplaceFileW` not wired: `redesk-core/src/atomic_file.rs` uses `StdFileReplacer` (fs::rename). Platform crate plugs `ReplaceFileW` via the `FileReplacer` hook, with 5x backoff on sharing violations.
- Release log level is a runtime clamp (`logging/mod.rs`). Compile-time `tracing/release_max_level_info` not enabled; app crate may enable it.
- Already listed: SystemEvents platform impl (monitors, KLID, SystemEvents), CrashDumper (minidump opt-in).
- Added todo: D3D presenter-backed `FrameSink`.
- P02 self-test silent exit (plan Q6) still open: track here.
