# Phase 02: FFI + Render Spike (Gate G1)

## Context Links
- [plan.md](./plan.md)
- [verification-addendum.md](./research/verification-addendum.md) (CORRECTED: uniffi 0.32.x + uniffi-bindgen-cs v0.12.0+v0.32.0)
- [researcher-02 §2.2 FFI, §3 rendering](./research/researcher-02-windows-ui-ffi-packaging.md)
- [red-team adjudication](./reports/red-team-261127-1953-adjudication.md) rows 1, 3, 6, 7, 8, 14, 15
- ADRs: `C:\Users\dev\workspace\redesk\docs\explanation\decisions\0002-ffi-uniffi-0-32.md` <!-- RT#1 -->, `0003-rendering-rust-d3d11-presenter.md`

## Overview
- Priority: P1 (gate)
- Status: In Progress (G1 criteria 1-5 pass on dev-01; criterion 6 5-min laptop runs and gate close pending)
- Effort: ~1 wk (W2), E1. Parallel with P03. <!-- RT#3 -->
- Evolutionary spike in real locations. Proves only the riskiest seams: (a) uniffi -> C# callbacks, async, exceptions, panics; (b) Rust D3D11 composition swapchain on a WinUI `SwapChainPanel` at 1080p60. Hardening (4K, resize/DPI, detach/attach, device lost, arm64) moved to P05. <!-- RT#3 -->
- 1080p60 measured on the x64 team laptop(s) recorded in `docs/reference/perf-reference-hardware.md` (P01). No hardware decision pending. <!-- RT#14 --> <!-- Updated: Validation Session 1 - perf HW = team laptops -->

## Key Insights
- Pin uniffi 0.32.x + uniffi-bindgen-cs v0.12.0+v0.32.0. v0.11.0 fixed async foreign-future races, suspended callback futures, and managed exceptions escaping callback interfaces, so async is now in-gate. API style stays callback-first anyway. <!-- RT#1 -->
- Callbacks fire on Tokio threads. C# must never touch XAML there. Drain is **DispatcherQueue-driven**: listener writes to a `Channel<T>` and schedules one `DispatcherQueue.TryEnqueue` drain when the queue goes non-empty. NOT `CompositionTarget.Rendering`, which stops firing when the window is minimized or the screen locked. <!-- RT#8 -->
- C# listener implementations wrap every callback body in try/catch -> log. An exception must never escape into Rust (fail-fast otherwise). <!-- RT#7 -->
- `ISwapChainPanelNative::SetSwapChain` on the UI thread; device creation OFF the UI thread (pre-created, shared per adapter); D3D work on render thread with `SetMultithreadProtected(TRUE)`. <!-- RT#15 -->
- Raw COM pointer across FFI as `u64`: Rust AddRefs immediately; C# keeps panel alive until `detach()`.
- Panics: `panic=unwind`. Exported uniffi fns convert panics. Every `extern "system"` / COM method / render-thread entry uses a `catch_unwind` wrapper (rule recorded in ADR 0002, enforced in P05). <!-- RT#7 -->
- Bindings/dll drift: bindings generated from the exact dll that ships; MSBuild target inputs include `core/**/*.rs`, all `Cargo.toml`, `Cargo.lock`, `uniffi.toml`; uniffi contract checksum + a dll SHA-256 embedded in the C# assembly, verified at startup -> fail-safe dialog instead of UB. <!-- RT#6 -->
- Metrics defined precisely: present on-time = DXGI frame statistics / PresentMon "displayed time". <!-- RT#14 -->
- WARP device enables GPU code tests on CI without GPU.

## Requirements
Functional
- `redesk-ffi` permanent `diagnostics_api` (feature `diagnostics`): version, echo sync + async, event storm via callback interface, panic trigger, listener-throw probe, presenter test-pattern object.
- C# bindings generated at build (MSBuild target), not committed; generator pinned via script.
- Hidden `DiagnosticsPage` (`--diagnostics`) with SwapChainPanel + test pattern + stats overlay.
G1 criteria (all required) <!-- RT#3 -->
1. Callback interface from Tokio thread reaches C#; UI updated via DispatcherQueue-driven drain.
2. Async Rust fn -> C# `Task` completes; cancellation does not crash. <!-- RT#1 -->
3. C# listener throws -> no crash, error logged, next callback delivered. <!-- RT#1 RT#7 -->
4. Rust panic in exported fn -> C# exception, app continues.
5. Storm 10k events/s for 60 s incl. **window minimized for the whole run**: no lost events (seq), memory growth <= 5 MB, Rust side never blocks. <!-- RT#8 -->
6. 1920x1080 full-frame test pattern, 60 Hz: >= 99% frames displayed on time over 5 min on each x64 team laptop in perf-reference-hardware.md (gating number #1; arm64 laptop gated too only if the team has one). <!-- RT#14 --> <!-- Updated: Validation Session 1 - perf HW -->
Moved to P05 (not gating G1): 4K30, resize/DPI, detach/attach, device lost, arm64 measurements, dll-hash check UX. <!-- RT#3 -->

## Architecture
```
C# DiagnosticsPage (UI thread)
  ptr = panel.As<ISwapChainPanelNative>() -> IntPtr
  presenter = TestPatternPresenter.Attach((ulong)ptr, w, h, sx, sy)      // FFI, UI thread; device pre-created off-thread
redesk-ffi::diagnostics_api -> platform-windows::presenter
  shared D3D11 device per adapter (BGRA, multithread-protected) -> CreateSwapChainForComposition(FLIP_SEQUENTIAL, 2 bufs, waitable)
  SetSwapChain on UI thread ; render thread (catch_unwind supervisor) draws -> Present
C# listener (Tokio thread, try/catch) -> Channel<Event> -> on first item: DispatcherQueue.TryEnqueue(drain all)
```
Fallbacks: FFI fail -> hand `extern "C"` facade + csbindgen (Swift still uniffi), +1.5-2 wk. Presenter fail -> Rust renders to shared NT-handle texture, C# (Vortice) owns swapchain, +1 wk.

## Related Code Files
Create:
- `C:\Users\dev\workspace\redesk\core\crates\redesk-ffi\src\diagnostics_api.rs`
- `C:\Users\dev\workspace\redesk\core\crates\redesk-ffi\uniffi.toml`
- `C:\Users\dev\workspace\redesk\core\crates\platform-windows\src\presenter\{mod.rs, d3d11_device.rs, swapchain_panel_binding.rs, render_thread.rs, frame_stats.rs, test_pattern.rs}` (Rust files snake_case)
- `C:\Users\dev\workspace\redesk\core\crates\platform-windows\src\panic_guard.rs` (catch_unwind wrapper for extern/COM/thread entry) <!-- RT#7 -->
- `C:\Users\dev\workspace\redesk\core\crates\platform-windows\tests\presenter_warp_offscreen.rs`
- `C:\Users\dev\workspace\redesk\apps\windows\build\GenerateBindings.targets` (inputs: rs + Cargo.toml + Cargo.lock + uniffi.toml; emits dll hash constant) <!-- RT#6 -->
- `C:\Users\dev\workspace\redesk\tools\install-uniffi-bindgen-cs.ps1` (`--tag v0.12.0+v0.32.0`) <!-- RT#1 -->
- `C:\Users\dev\workspace\redesk\apps\windows\src\Redesk.App\Interop\SwapChainPanelInterop.cs`
- `C:\Users\dev\workspace\redesk\apps\windows\src\Redesk.App\Services\CoreHost.cs` (FFI init, dll hash check, listener, DispatcherQueue drain) <!-- RT#6 RT#8 -->
- `C:\Users\dev\workspace\redesk\apps\windows\src\Redesk.App\Views\DiagnosticsPage.xaml(.cs)`
- `C:\Users\dev\workspace\redesk\apps\windows\tests\Redesk.Ffi.Tests\Redesk.Ffi.Tests.csproj` + `DiagnosticsApiTests.cs`
Modify:
- `C:\Users\dev\workspace\redesk\core\crates\redesk-ffi\Cargo.toml`, `src\lib.rs`
- `C:\Users\dev\workspace\redesk\core\crates\platform-windows\Cargo.toml`, `src\lib.rs`
- `C:\Users\dev\workspace\redesk\apps\windows\src\Redesk.App\Redesk.App.csproj`
- `C:\Users\dev\workspace\redesk\.github\workflows\ci.yml`
- ADR 0002 (renamed `0002-ffi-uniffi-0-32.md`) + ADR 0003 <!-- RT#1 -->

## Implementation Steps
1. Install script for pinned bindgen-cs v0.12.0+v0.32.0; CI caches binary (CI only). <!-- RT#1 -->
2. `diagnostics_api.rs` + global Tokio runtime (`OnceLock`).
3. MSBuild target: cargo build per RID -> bindgen-cs on that exact dll -> embed dll SHA-256 + uniffi checksum -> copy dll. <!-- RT#6 -->
4. `CoreHost`: static listener root, try/catch per callback, Channel + DispatcherQueue drain, dll hash verify at startup (mismatch -> dialog "installation corrupted, reinstall", no FFI calls). <!-- RT#6 RT#7 RT#8 -->
5. xUnit: storm seq (incl. minimized via window state), async/cancel, listener throw, panic, init/teardown.
6. Presenter minimal: shared device (created off UI thread), composition swapchain, render thread under `panic_guard`, canvas updates, Present, stats.
7. `swapchain_panel_binding.rs`: QI from raw ptr (null/QI-failure -> error), SetSwapChain.
8. WARP offscreen CI test.
9. G1 measurement on the team laptops (perf-reference-hardware.md); record; go/no-go with lead. <!-- Updated: Validation Session 1 - perf HW -->

## Todo List
- [x] bindgen-cs v0.12.0+v0.32.0 pinned + MSBuild generation w/ full inputs + dll hash
- [x] diagnostics_api + Ffi.Tests (storm minimized, async, listener throw, panic) — 18 tests
- [x] DispatcherQueue-driven drain
- [x] presenter minimal + panic_guard
- [ ] WARP offscreen CI test — 5 tests pass locally on dev-01; CI run pending (no remote)
- [ ] G1 1080p60 measurement; ADR 0002/0003 updated; go/no-go recorded — criteria 1-5 PASS on dev-01; criterion 6 only 20 s smoke (1199/1199); 5-min run per x64 laptop PENDING; ADR 0002 Accepted, ADR 0003 Proposed; gate NOT closed

## Success Criteria
- G1 criteria 1-6 pass with numbers in ADR 0002/0003 (Accepted), or fallback chosen + ADR amended with estimate.
- CI: Ffi.Tests + WARP test green on x64.

## Risk Assessment
| Risk | L | I | Mitigation |
|---|---|---|---|
| bindgen-cs 0.12 regressions on edge types | L | M | Flat FFI DTOs; contract tests per type |
| SetSwapChain thread-affinity surprises | M | H | UI-thread call only; debug assert thread id |
| Present pacing jitter on hybrid-GPU laptops | M | M | Device on adapter of window's monitor |
| Team laptops vary (iGPU vs dGPU, panel refresh) | M | M | Gate must pass on every x64 laptop listed; record GPU/driver per run <!-- RT#14 --> <!-- Updated: Validation Session 1 - perf HW --> |

## Security Considerations
- Raw pointer intake validated; `unsafe` confined, each with `// SAFETY:`.
- `diagnostics` feature off in release builds.
- Native dll loaded from app dir only; `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_APPLICATION_DIR | SYSTEM32)` first thing in Main (finalized P12). <!-- RT#14 -->
- Dll hash check prevents mismatched/replaced native lib being called. <!-- RT#6 -->

## Next Steps
- G1 go -> P05 (E1, W3). Diagnostics page kept as perf regression tool.

## Progress — 2026-11-30
- Done: bindgen-cs v0.12.0+v0.32.0 pinned (install by commit SHA); MSBuild generation with full inputs, per-feature cargo target dirs, dll SHA-256 embedded, NativeLibraryGuard verified before first FFI call.
- Done: `diagnostics_api` + Redesk.Ffi.Tests (18 tests: echo, async, abandoned async, panic, listener throw, 5 s storm, WARP presenter via FFI, EventPump stress); DispatcherQueue-driven EventPump; presenter minimal + panic_guard.
- G1 on dev-01 (local): criteria 1-5 PASS. Storm 60 s minimized: 600,000 events, 0 gaps, private bytes +2.7 MB after warm-up, max emit 0.29 ms.
- Partial: criterion 6 — 20 s full-screen smoke 1199/1199 vsyncs on time (100%) at 1920x1079 on dev-01. Not a 5-min run.
- Pending: WARP offscreen tests pass locally; CI run pending (no remote). ADR 0003 stays Proposed until 5-min runs.
- Deviation: review M4 (presenter finalized without detach leaves swapchain on panel) DEFERRED to P05. Known issue for P05: panel 1 px short (1079) in full screen.
- ~~Open bug: self-test silent exit~~ RESOLVED 2026-12-01 (plan Q6): not an app bug. GUI-subsystem exe returns immediately when launched from PowerShell `&`. Docs now use `Start-Process -Wait`. Evidence: [P05 integration status](./phase-05-windows-platform-session-host.md).
- Side effect: global uniffi-bindgen-cs replaced 0.10 -> 0.12 on dev-01.
- Awaiting live evidence: criterion 6 5-min run (>= 99% on time) on EACH x64 team laptop in perf-reference-hardware.md. Record host, log path, UTC time, on-time count. Owner: E1 + each laptop owner. Gate G1 stays open until done.
- Review: [code review 261130-1944](../reports/code-reviewer-261130-1944-phase-01-02-review.md) (7/10, 0 critical; H1 + M1-M3, M5-M8 fixed).
