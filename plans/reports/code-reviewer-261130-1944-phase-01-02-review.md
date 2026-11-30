# Code review: Phase 01 + Phase 02 (FFI + render spike, G1)

Date: 2026-11-30. Scope: working tree (no commits). Static review plus a targeted check of windows-rs 0.62.2 Send/Sync impls. No builds or tests run; evidence from the caller: fmt/clippy/test/deny pass, dotnet x64+ARM64 build pass, Ffi.Tests 14/14.

Score: 7/10. Critical: 0. High: 1. Medium: 8. Low: about 12.

## High

H1. EventPump lost wakeup (store-load reorder). `apps/windows/src/Redesk.Core.Bindings/EventPump.cs:87-91`.
`Drain` does `Volatile.Write(ref _scheduled, 0)` (a release store) and then reads `_channel.Reader.Count`. For the unbounded channel, Count is a lock-free `ConcurrentQueue.Count`. The producer path is `TryWrite` (enqueue), then `Interlocked.CompareExchange(_scheduled)`. This is the store-buffer (Dekker) pattern: the drain's store can stay in the store buffer while its Count load reads 0. At the same moment the producer's CAS can still see `_scheduled == 1`. Then neither side schedules, and the item waits until some later `Post`. If it was the last event of a burst (for example a future "session closed"), it waits indefinitely. This is allowed on x64 (TSO allows store-to-load reordering) and is more likely on ARM64. The CI storm test would only show it as a flaky `pump.Handled == Emitted` failure.
Fix: `Interlocked.Exchange(ref _scheduled, 0);` (full fence) in place of `Volatile.Write`. Add a stress test: N producers, a ThreadPool scheduler, and a check that every item is handled with no further Post.

## Medium

M1. Safe `pub fn` can do a heap out-of-bounds read. `core/crates/platform-windows/src/presenter/mod.rs:224-231`, `render_thread.rs:121-136`.
`draw_frame` passes `pixels` (sized from `TestPattern`) to `UpdateSubresource(back, 0, None, …, w*4, 0)`. With a `None` box, D3D copies the whole back buffer, so it reads `bb_h` rows of `bb_w*4` bytes. `render_and_read_back` builds the pattern from `self.config`. `resize()` updates `self.config` right away, but the swapchain is only resized by the render thread. Scenario: `create(1920x1080)` → `resize(640x360)` while stopped → `render_and_read_back` → D3D reads about 8 MB past a 0.9 MB Vec. That is UB from safe Rust. The same happens if `start` and `resize` race (config is written before pending_resize, under two separate locks), or if `render_and_read_back` runs while the render thread is active. The doc says "only valid while stopped", but nothing enforces it.
Fix: in `draw_frame`, call `back.GetDesc` and return an error unless `pattern.size() == (desc.Width, desc.Height)`. Or pass `Some(&D3D11_BOX{..pattern size..})`. Make `render_and_read_back` `#[doc(hidden)]`/`cfg(test)`-only or fail with `Err` when the render thread is running.

M2. `StormHandle` clone kept by the task, and a blocking join in async/finalizer context. `core/crates/redesk-ffi/src/diagnostics_api.rs:128-161`, `event_sink.rs:89-97`.
- The task holds `h: Arc<StormHandle>`, so a C# `Dispose()` (or the finalizer) never stops the storm. It runs for the full `duration_ms` (up to 3600 s × rate) and keeps calling a listener whose owner is gone.
- Whichever drop of the last Arc comes last runs `EventSink::drop`, which `join()`s the delivery thread after the whole queue drains. That drop runs either on a tokio worker (task ends last), which blocks 1 of 4 workers, or on the .NET finalizer thread / UI thread (C# Dispose last). This is the pattern that will be copied for session event sinks. A slow listener with a large backlog stalls the runtime or the UI.
Fix: the task should own only the inner Arcs (counters, sink), not the handle. `impl Drop for StormHandle` should set `cancel`. `EventSink::drop` should not join when called from a runtime worker (`tokio::runtime::Handle::try_current().is_ok()`), or should hand the join to a detached thread.

M3. Detach / Drop block the calling thread for up to 1 s. `render_thread.rs:80-85`, `mod.rs:164,207-219`.
The stop flag is only checked between `WaitForSingleObjectEx(waitable, 1000)` calls. When the panel is minimized, occluded or hidden, the latency object is not signaled, so `detach()` on the UI thread (and `Unloaded`/`Shutdown`) freezes the UI for up to 1 s. A finalizer-thread drop also blocks for 1 s.
Fix: add a manual-reset stop event and use `WaitForMultipleObjectsEx([waitable, stop_event])`. `stop()` signals the event.

M4. A dropped presenter leaves the swapchain bound to the panel. `mod.rs:234-250`, generated `~TestPatternPresenter()` (redesk.cs:2277).
The C# objects have finalizers that call `free`. If `Detach()` was skipped (an exception path, or a page that never raises `Unloaded`), `Presenter::drop` runs on the finalizer thread. It stops rendering and leaks the panel ref, but `SetSwapChain(null)` is never called. The panel keeps its own ref to the swapchain, so the swapchain and back buffers (about 16 MB at 1080p) leak and the panel shows a frozen frame. The leak path is correct for COM safety, but it should be loud: log at `error`, and make the C# wrapper (`DiagnosticsPage`) use try/finally so Detach always runs. For P05, consider a `SafeHandle`-style wrapper that marshals Detach to the DispatcherQueue.

M5. PanelBinding's thread-affinity invariant is enforced outside the type. `swapchain_panel_binding.rs:41-52`.
`PanelBinding` is `pub` and `Send`, with a `pub unsafe fn from_raw`. Its implicit Drop releases `ISwapChainPanelNative` on whatever thread drops it. Only `Presenter::drop` prevents an off-thread Release. Any other owner (a future refactor, or a test) can send the binding to another thread and drop it there. `unsafe impl Sync` is also unnecessary: `Mutex<Option<PanelBinding>>` only needs `Send`.
Fix: store `ManuallyDrop<ISwapChainPanelNative>` and add `impl Drop for PanelBinding` that releases on the UI thread and forgets the ref otherwise. Remove the `Sync` impl. Also fix the comment "same IID as system XAML": system XAML's `ISwapChainPanelNative` is `F92F19D2-…`. 63aad0b8 is the WinUI 3 IID (G1 passing shows the QI works).

M6. GenerateBindings incremental logic. `apps/windows/build/GenerateBindings.targets:31-32,56`.
a) `Outputs` does not include `$(RedeskNativeDll)`. After `cargo clean` (or deleting `core/target`), the Generated/ outputs are still newer than the inputs, so the target is skipped. `None Include=<missing dll>` then fails with MSB3030, and the build stays broken until someone deletes Generated/ by hand. Add the dll to Outputs, or add `Condition="!Exists(dll)"` to force the run.
b) `WriteLinesToFile WriteOnlyWhenDifferent="true"` on NativeBuildInfo.g.cs. If an input changes without changing the dll (an edit to a `.rs` in a crate the ffi doesn't depend on, a test file, or a comment at end of file), the hash file keeps its old mtime. From then on the oldest output is always older than the inputs, so every build re-runs cargo, re-runs bindgen and rewrites redesk.cs. That recompiles Bindings, App and the tests on every incremental build. Fix: `<Touch Files="$(RedeskBuildInfoFile)" />` after the write, or use a separate stamp file as the Output.
c) Inputs do not include `rust-toolchain.toml` (repo root) or env-driven `RUSTFLAGS`. A toolchain bump keeps a stale (but hash-consistent) dll. Low impact; add the toml.
Stale dll vs bindings is otherwise sound: cargo and bindgen always run together, and the hash is taken from the same file that `IfDifferent` copies. Feature and target dirs are per-diag, and Generated dirs are per triple/profile/diag.

M7. uniffi-bindgen-cs is installed from a mutable git tag. `tools/install-uniffi-bindgen-cs.ps1:19`.
`cargo install --git … --tag v0.12.0+v0.32.0`. Upstream can move a tag. The tool generates C# that is compiled into the app and runs on CI and dev machines, and the `--version` string check cannot detect a retargeted tag. Fix: `--rev <full sha>`, keep the tag in a comment, and cache the binary in CI.

M8. Telemetry/HTTP guard has holes that the crate denylist cannot see. `core/deny.toml:68-83`.
- `windows` is already an allowed dependency. Adding the feature `Win32_Networking_WinHttp`, `Win32_Networking_WinInet` or `Web_Http` gives a full HTTP client with no new crate, so cargo-deny stays green. The same applies to raw `tokio::net` + rustls.
- On the C# side, `System.Net.Http.HttpClient` is in-box, so neither nuget-license nor any check sees it.
- Unlisted client crates: `minreq`, `awc`, `http_req`, `isahc` (listed), `reqwless`, `nyquest`, `xitca-client`, `async-h1`/`http-client`.
- Wrapper chain: any workspace crate can depend on `sspi` (with `network_client`) or `ironrdp-mstsgu` and reach HTTP through them. The `wrappers` check only covers direct dependents of the banned crate. `h2` is listed as a wrapper of `hyper`, but h2 does not depend on hyper, which suggests the chain was not derived from `cargo tree -i`.
Fix: add a CI grep or `cargo metadata` check for the windows-crate networking features, and a Roslyn banned-API analyzer (`Microsoft.CodeAnalysis.BannedApiAnalyzers`, BannedSymbols.txt with `T:System.Net.Http.HttpClient`, `T:System.Net.WebClient`, `T:System.Net.Sockets.*`). Extend the denylist. Document that `sspi`/`ironrdp-mstsgu` may only be depended on by `redesk-rdp` (enforce with `cargo tree -i sspi` in CI).
The MPL exception is correctly scoped to exactly 6 crate names, with no global allow.

## Low

L1. `unsafe impl Sync for SharedDevice` (`d3d11_device.rs:32-34`) is redundant. windows-rs 0.62.2 already implements Send+Sync for `ID3D11Device`, `ID3D11DeviceContext`, `IDXGIFactory2` and `IDXGISwapChain2` (checked in the registry source). The blanket unsafe impl would silently make any future non-Sync field Sync. Remove it and keep the SetMultithreadProtected comment. Note: the immediate context is shared by every presenter. MT-protect serializes calls but not state, so once real renderers bind pipeline state (OMSetRenderTargets etc.), concurrent render threads will interleave. P05 needs one render thread per device or per-presenter deferred contexts.
L2. Device-lost (deferred to P05 by the plan, but record it): `HARDWARE` caches the device forever (`d3d11_device.rs:36-48`). After a DEVICE_REMOVED fault, every later `attach_to_panel` reuses the dead device. A faulted presenter also cannot be restarted: `start()` is a no-op while `render` is `Some`.
L3. If `run` panics, the waitable handle leaks: the CloseHandle at `render_thread.rs:108` is skipped. Use a small RAII `OwnedHandle` guard.
L4. If `GetFrameLatencyWaitableObject` returned null or the wait fails, `WAIT_FAILED` together with timeout>100 makes `continue` spin hot. Treat `WAIT_FAILED` as an error.
L5. The `wait_timeout_ms > 100` "offscreen" heuristic is implicit. Pass an explicit `Mode::Offscreen` instead.
L6. Frame stats are not reset after hidden periods. Timeouts `continue` without resetting the DXGI baseline, so the first sample after un-hiding counts the whole hidden period as missed intervals. Reset `last_*` on timeout. This does not affect G1, which runs full screen.
L7. TestPattern memory: at MAX_DIMENSION 8192², `background` + `frame` = 512 MB, and a resize briefly holds both patterns (about 1 GB). Allocation failure aborts the process (not a panic, so panic_guard cannot contain it). Diagnostics only. Cap the test pattern at 4K or drop the old pattern before allocating the new one.
L8. `diag_echo_async`: the inner `runtime().spawn` task is detached when the outer future is dropped, so cancellation does not cancel the work. Use an abort-on-drop wrapper (`tokio_util::task::AbortOnDropHandle`) so session code does not copy this pattern. The generated C# async API has no CancellationToken at all (redesk.cs:3136).
L9. `diag_prewarm_device` is never called by the app. The first `Attach` (inside `SizeChanged` on the UI thread) creates the D3D11 device on the UI thread, which contradicts the mod.rs doc and the plan. Call it from `Task.Run` in DiagnosticsPage or CoreHost.
L10. `EventPump.Post` after `Complete()`: TryWrite returns false, but `_posted` is still incremented. If `_schedule` throws, `_scheduled` stays 1 forever and the pump is wedged. Wrap the schedule call in try/catch and reset the flag.
L11. `StormRun` never disposes `StormHandle`. Replaced storms are freed by the finalizer, and the final join (M2) then runs on the finalizer thread. Add Dispose to `StormRun`, `Shutdown` and the tests.
L12. `TestPatternPresenter::attach(panel: u64)` is a safe FFI entry. The claim "non-panel pointers are rejected" only holds for null and valid COM objects; a garbage non-null pointer is UB in the QI. Fix the doc comment. Acceptable for diagnostics, but it needs a handle-based design before a non-diagnostics API exists.

## CI (item 4)
- `windows-11-arm`: this is the Arm partner image. Confirm that rustup/cargo are preinstalled (they were missing in early versions of the image). If not, add `dtolnay/rust-toolchain` or a rustup install step. This needs one real CI run to confirm.
- dotnet job: no rust-cache, and `cargo install --git` bindgen runs on every run (several minutes). It builds the dll 3× (x64, ARM64, x64-diag). Cache `~/.cargo/bin/uniffi-bindgen-cs` and `core/target/ffi-*`. ARM64 is build-only; no ARM64 .NET test job (deferred to P05).
- `integration-win11`: gating is correct for forks (head repo check, label, and an environment with reviewers). Gaps: the `pull_request` trigger has default types, so adding the label later does not trigger a run until the next push (add `types: [opened, synchronize, reopened, labeled]`). Also, a persistent self-hosted runner lets approved PR code persist state that later main runs inherit. Use ephemeral/JIT runners. The lab password is a machine env var readable by any approved job, which is accepted by design.
- `concurrency: ci-${{ github.ref }}` with cancel-in-progress also cancels runs for intermediate main pushes. Use `cancel-in-progress: ${{ github.event_name == 'pull_request' }}`.
- cargo-deny-action: `command: check licenses bans advisories sources` plus `arguments: --all-features` is valid for v2. Not verified: whether nuget-license 4.0.19 accepts `.slnx` input.
- fuzz.yml: `nightly` and `cargo-fuzz` are unpinned. The `--locked` flag only pins cargo-fuzz's dependencies, not its version. Pin both.
- Vulnerable-package step: matches on output text. A NuGet source/network error prints no match and passes. Also fail when the output contains `error`.

## Plan-conformance gaps (P02)
1. Criterion 2 "async cancellation does not crash": the test only abandons the Task (`WaitAsync`). No Rust-side future cancel is exercised, and the bindings expose no CancellationToken.
2. Device prewarm off the UI thread is not wired (L9).
3. `SetDefaultDllDirectories` first thing in Main is absent. The plan marks it as finalized in P12, so this is only a reminder.
4. There is no direct EventPump unit test (batch limit, schedule=false, concurrency) and no init/teardown test (plan step 5 lists "init/teardown").
5. The plan says "Rust AddRefs immediately". QI does AddRef, so this is met. "C# keeps panel alive until detach()" is met through the XAML tree; no explicit `GC.KeepAlive` is needed.
6. All phase-02 todo checkboxes are still `[ ]`. Update the plan after G1 is recorded.

## Verified OK
- `IUnknown::from_raw_borrowed(&ptr)` + `cast` (the QI AddRefs) is correct borrow semantics, and the null case is rejected. ThreadId is never reused, so the UI-thread check is reliable even for CLR-created threads.
- No back-buffer refs are outstanding at ResizeBuffers: `draw_frame` drops `back` at the end of scope, and UpdateSubresource binds nothing. The flags passed to ResizeBuffers match creation (the waitable flag is required).
- The waitable handle is closed exactly once on the normal and error paths.
- Lock order `panel → render` in detach. The render thread takes neither lock, so there is no deadlock.
- uniffi exports catch panics. The callback maps an unexpected C# exception to `ListenerError::Unexpected` via the `From` impl, and the generated callback catches all managed exceptions. The delivery thread uses catch_unwind per event.
- The storm task holds the std Mutex with no `.await` inside the critical section.
- `panic = "unwind"` in both profiles. The MPL exception lists exactly 6 crates.
