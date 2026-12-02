# Code Review: Phase 05 native platform (core/crates/platform-windows)

## Scope
- Files: all of `core/crates/platform-windows/**` (src/presenter/**, src/input/**, src/clipboard/**, keyboard_layout, system_events, adapter_watch, monitors, minidump, file_replacer, services, panic_guard, owned_handle, build.rs, shaders, tests/**). Uncommitted, about 11.3k LOC.
- Focus: adversarial pass over unsafe code, thread affinity, deadlocks, races, bounds, panic containment, clipboard privacy, LL hook, minidump content, ReplaceFileW, test quality.
- Context read: phase-05 spec, ADR 0003, red-team adjudication rows 7/10/14/15 (through the spec's RT tags), and the callers in redesk-ffi (`windows_shell`, `diagnostics_api`, `platform_wiring`).
- Exploration findings:
  - All views share one `SharedDevice`, so they share one immediate context. That includes the diagnostics `Presenter`, which uses `DevicePool::global_hardware()`, the same pool the shell uses.
  - Tear-off and multimon fullscreen (phase 10, multimon is "protected") need several views rendering at once.
  - The panic hook in redesk-core (`logging/panic_hook.rs:94-117`) also runs for panics that `guard` later catches. It does stderr, tracing, a file append and an optional minidump, all on the thread that panicked.
  - `test-hooks` is not enabled by redesk-ffi. Good.

## Evidence
- `cargo clippy -p platform-windows --all-features --all-targets -- -D warnings`: clean.
- `cargo test -p platform-windows --all-features` (run 1): `keyboard_hook_sendinput` FAILED at `tests/keyboard_hook_sendinput.rs:279` (`left: 102, right: 100`). Cargo stopped at that binary.
- `cargo test ... --no-fail-fast` (run 2): all pass. 55 unit tests, 5+5 clipboard, 7 file_replacer, 1 hook, 3 minidump, 13 lifecycle, 7 scaling, 5 offscreen, 3 scancode, 6 system_events. 3 hardware tests are ignored. The hook test is therefore **flaky** (see M3).

## Overall Assessment
Careful, well-documented code. The bounds math is u64/checked throughout, and the canvas/rect fuzzing is real. The epoch gate plus quiesce is correct. `PanelBinding` leaks a reference rather than releasing a XAML object on the wrong thread. Panel owner tokens stop stale clears. Clipboard focus is re-checked on the STA thread, exclusion checks fail closed, buffers are wiped, and no content is logged. Every native entry point I found has panic containment.

The main problems are cross-cutting. All render threads share one immediate context without a lock. The LL hook keeps stale "swallowed" bits that cause local stuck keys. `ReplaceFileW` has an error path that loses data. Device-loss recovery can leave idle views blank.

## Critical Issues
None verified.

## High Priority

### H1. Render threads of different views interleave pipeline state on one shared immediate context
- `presenter/d3d11_device.rs:32-33,80-82`: the comment claims "cross-thread use of the immediate context is serialized by SetMultithreadProtected".
- `presenter/renderer.rs:95-134`: each pass is a *sequence* of state calls (`OMSetRenderTargets`, `VSSetConstantBuffers`, `PSSetShaderResources`, scissor, blend, `Draw`, unbind).
- `presenter/canvas_texture.rs:104`: `UpdateSubresource`.
- Every `PresenterView` has its own render thread (`render_supervisor.rs:42`), and all of them call through `dev.context` of the pooled device (`device_pool.rs:78-95`).
- **Problem:** `SetMultithreadProtected(TRUE)` only makes *each call* atomic. Bound state is per context and is not tied to any thread.
- **Failure scenario:** two views render concurrently (two windows, multimon fullscreen, tab tear-off, the brief Loaded/Unloaded overlap during a tab switch, or the diagnostics test-pattern presenter on the same global hardware device). Thread A binds rtvA and canvasA. Thread B binds rtvB and canvasB. Thread A's `Draw` then draws B's session into B's back buffer with A's constant buffer, or into nothing after B's unbind.
- **Impact:** frames of one session appear in another session's view (cross-session pixel leak), plus corruption and flicker.
- **Tests miss it:** each test builds its own pool. `adapter_change_rebuilds_every_view_on_a_new_device` only counts recoveries; it never checks pixels.
- **Fix:** wrap each whole pass in `ID3D11Multithread::Enter/Leave`, or a `Mutex<()>` in `SharedDevice`. Hold it around upload + draw + unbind, and release it **before** `Present`, so a blocking vsync does not serialise the views. Alternative: one deferred context per view and `ExecuteCommandList` under the lock. Add a WARP test with two views on one pool and distinct colours that asserts no colour bleed over N frames.
- **Severity:** becomes Critical once tear-off or multimon ships.

### H2. LL hook: stale SWALLOWED bits swallow a later key-up, leaving keys stuck locally
- `input/keyboard_hook.rs:336-352` (`decide`), `229-243` (bitmaps reset only in `install`), `267-276` (grab toggles never reset them).
- **Problem:** a swallowed key-down sets its SWALLOWED bit. If the grab ends while the key is held, the release passes locally (the hook is gone), so the bit is never cleared. This happens with every release-hotkey use: Ctrl, Alt and Home are all held when `apply()` uninstalls the hook. Later, while grab is on but the target is **not** foreground (for example a fullscreen session with grab-in-fullscreen and the user clicked a window on another monitor), the down branch only sets PASSED and never clears SWALLOWED. The up branch then returns `swallowed & mask != 0`, which means swallow.
- **Failure scenario:** the other application sees Ctrl down and never sees Ctrl up. Every later click becomes Ctrl+click until the user presses Ctrl again. The up is also forwarded to the remote, where the tracker drops it.
- **Fix:**
  - In the non-active down branch, also run `swallowed_word.fetch_and(!mask)`.
  - Clear both bitmaps when the hook is uninstalled (WM_SET_GRAB with wParam 0). Not on reinstall-while-grabbed: there the remote side would lose the release.
  - Extend `controller_scenario`: after the hotkey release, turn grab on again, move the foreground away, tap Ctrl, and assert the local window gets both transitions.

### H3. `ReplaceFileReplacer` can lose the target file: errors 1176/1177 are not handled
- `file_replacer.rs:65-70`, together with `redesk-core/src/atomic_file.rs:121-126`.
- **What the docs say** (learn.microsoft.com, ReplaceFileW, verified):
  - `ERROR_UNABLE_TO_MOVE_REPLACEMENT` (1176) with a NULL backup name: "the replaced file no longer exists and the replacement file exists under its original name".
  - `ERROR_UNABLE_TO_MOVE_REPLACEMENT_2` (1177): "the file to be replaced still exists with a different name".
- **Problem:** the code maps both to a non-transient `io::Error`. `write_atomic_with` then **deletes the temp file**.
- **Result:** profiles.json, settings and trust store are gone (1176), or orphaned under a random name (1177), and the new content is deleted too.
- **Fix:** for 1176 and 1177, fall through to `MoveFileExW(temp, target, REPLACE_EXISTING|WRITE_THROUGH)`, as the "target vanished" branch already does. If that also fails, keep the temp file and do not delete it. Add a unit test with a fake that returns 1176.

## Medium Priority

### M1. An idle view goes blank after another view invalidates the device
- `presenter/render_supervisor.rs:148-153` and `device_lost.rs:91-93`.
- **Problem:** on a pool-generation change, `recover()` rebuilds the swapchain and, for panel views, **re-binds the panel to a new swapchain that was never presented**. It then `continue`s without `wake.notify()`. `rebuild` only calls `frame.mark_all_dirty()`, which does not wake anything. `on_adapter_changed` happens to leave the wake signaled, but `DevicePool::invalidate` (view A hit device loss) and the removal detection in `current()` do not.
- **Failure scenario:** real TDR with two tabs. View A recovers. Idle view B notices the generation change at its 1 s timeout, rebinds a blank swapchain, and stays blank until the remote desktop changes. That misses the "back on screen within 1 s" target.
- **Fix:** call `shared.wake.notify()` after every successful `recover()`, or inside `recover` on `Ok`.

### M2. Concurrent `MiniDumpWriteDump` calls (DbgHelp is single-threaded)
- `minidump.rs:102-118`.
- The MS docs state that all DbgHelp functions are single-threaded and that calls from more than one thread can cause memory corruption.
- Two threads panicking at once (both through the panic hook) call it concurrently. The test binary already does this: the three tests in `tests/minidump.rs` run in parallel threads.
- **Fix:** serialise with a `static Mutex<()>` in `write_to`; use `try_lock` plus skip inside the panic hook to avoid self-deadlock.
- **Related:** the panic hook writes a dump for *contained* panics too, and dumping the current process suspends every other thread, including the LL-hook thread. See L6.

### M3. `keyboard_hook_sendinput` is flaky and intrusive
- `tests/keyboard_hook_sendinput.rs:185-195,274-280`.
- **Flaky:** `collect(rx, n)` drains everything available, not at most `n`. The hook is global, so any real keystroke or third-party injected key during the burst counts. Run 1 failed with 102 != 100. In practice the test eats the developer's keystrokes while it runs.
- **Skips silently:** if the window cannot become foreground (any CI agent), the test prints SKIP and passes, so it can never fail in CI.
- **Fix:**
  - Tag injected events with `dwExtraInfo` = magic and filter on `LLKHF_INJECTED` plus the marker. That needs `dwExtraInfo` in `HookEvent`, or filtering in the test via scancode sequence.
  - Assert `>= n` and exact content, not exact length.
  - Mark the test `#[ignore]` with a dedicated interactive job instead of a pass-on-skip.

### M4. The legacy `Presenter`/`RenderThread` duplicates the production path and blocks without a bound
- `presenter/mod.rs:126-258`, `render_thread.rs:44-126`.
- The redesk-ffi diagnostics path (`diagnostics_api.rs:237,268,283`) still uses a second render loop with its own resize/DPI code, no epochs, no quiesce, and no supervisor.
- `RenderThread::stop` (`render_thread.rs:61-68`) joins **without a bound** from `detach()` on the UI thread. A Present that hangs during a TDR freezes the UI.
- It also renders on the shared global hardware context, which feeds H1.
- **Fix:** run diagnostics through a `PresenterView` with a test-pattern source and delete `Presenter`, `render_thread::run` and `TestPattern`'s loop. At minimum, give `stop()` a bounded join.

## Low Priority
1. **Hook installed while not foreground** (`input/grab_policy.rs:283-295`). The hook is installed whenever grab is wanted, even if not foreground. Spec security note: "Hook active only when session window foreground + grab". Keys are not forwarded unless foreground, so the impact is limited to having a global LL hook installed in a background app. Either align the spec text or install and uninstall on activation changes.
2. **`system_events` WAIT_FAILED path** (`system_events.rs:325-328`). `pump` returns without destroying the window or cancelling `NotifyNetworkConnectivityHintChange`. `run` then frees `WndState` while the window still has the pointer in `GWLP_USERDATA`. No messages are dispatched after that, so there is no use-after-free in practice. The network registration leaks and keeps posting to a stale HWND value. Fix: call `DestroyWindow(hwnd)` before returning.
3. **Minidump prune ordering** (`minidump.rs:84-88,134`). In a name collision, `redesk-<ms>-1.dmp` sorts *before* `redesk-<ms>.dmp` ('-' < '.'), and `-10` sorts before `-2`. The newer file gets pruned. Fix: sort by `(ms, n)` parsed from the name, or by mtime.
4. **`a_dump_is_not_a_full_memory_dump` only checks size** (`tests/minidump.rs:40-56`). Also search the dump bytes for the marker; that is the actual privacy claim.
5. **Clipboard busy drops the change** (`clipboard/sta_thread.rs:229-235`). If `OpenClipboard` fails after about 220 ms, `last_text` becomes `None` and the copy is silently not forwarded. Re-post a retry once.
6. **Panic hook runs inside the LL hook callback** (`keyboard_hook.rs:375-389`). A contained panic in `decide` still runs the global panic hook synchronously in the callback: stderr, file append, optionally a full dump. That can exceed `LowLevelHooksTimeout`, after which the OS removes the hook silently while `HOOK_ACTIVE` stays `true`. (Uncertain how likely; `decide` currently has no panicking paths.) Option: panic hook skips dumps when on the hook thread.
7. **`set_text_from_session` timeout** (`clipboard/mod.rs:144-146`). After a 3 s timeout the caller gets `Stopped`, but the queued command still writes the clipboard later. Harmless but misleading. Consider a cancel flag in `Cmd::SetText`.
8. **`attach_offscreen` drops a panel attachment uncleared** (`presenter/presenter_view.rs:122-125`). It discards a panel attachment without clearing the panel, so the panel keeps its swapchain and the owner entry leaks. Tests/headless only. Refuse when a panel attachment exists.
9. **Memory DoS from a hostile server** (`presenter/canvas.rs:139-149`, `render_loop.rs` scratch). A server can force 8192x8192: 256 MB canvas, plus up to 256 MB scratch that is never shrunk, plus a 256 MB texture per view. `Vec::resize` failure aborts the process. Consider a total-pixel cap and shrinking scratch after full uploads.
10. **`klid_from_hkl` variant mapping** (`keyboard_layout.rs:22-30`). It maps `0xF00n` to KLID `000n_LLLL`. The `n` is a registry "Layout Id", not the KLID variant: US-Dvorak has KLID 00010409 with Layout Id 0002. Variant layouts may get the wrong KLID. Documented as best effort. (Uncertain; verify against `HKLM\...\Keyboard Layouts\*\Layout Id`.)
11. **`apply_config` flush order** (`render_loop.rs:101-106`). `Flush()` runs *after* `ResizeBuffers`. The documented pattern is unbind, ClearState/Flush, then ResizeBuffers. It works on WARP in the fuzz test. Hardware drivers with deferred destruction may return `DXGI_ERROR_INVALID_CALL`, which ends as a permanent `Failed`. (Uncertain.)
12. **Spec test gaps.** The spec asks for panic injection in the hook proc and WndProc; only render-thread injection exists. `scancode_table` skips layouts that are not installed and still passes.
13. **Clipboard tests touch the real clipboard.** They restore text only, so images or other formats on the developer's clipboard are lost. Test strings also land in clipboard history and cloud sync.

## Edge Cases Found During Exploration
- Two simultaneous views on one device: H1.
- Release hotkey, then grab again while not foreground: H2.
- ReplaceFileW partial failure: H3.
- Device invalidated by a sibling view while idle: M1.
- Parallel panics, and parallel tests writing dumps: M2.
- Real keystrokes during the hook test: M3.
- Checked with no problem found:
  - Quiesce vs. a render thread waiting in `rebind_on_ui_thread`: the abort closure sees the closed gate within 5 ms. No deadlock.
  - A stale rebind job runs after detach: the owner token refuses it.
  - Forced detach with a straggler thread: it is stale by epoch, exits on its stop event, and does not steal the shared wake (stop has index-0 priority).

## Positive Observations
- `FrameBuffer::update`: stride/len checks with `checked_mul`, rect clamping in u64, a fuzz test with overflow bait. No reachable panic or out-of-bounds.
- `CanvasTexture::upload` and `immutable_texture` re-validate before unsafe D3D calls (defence in depth).
- The epoch gate is minimal and correct. A late permit drop cannot corrupt the next epoch, and there is a test for it.
- `PanelBinding`: the thread is pinned, it releases only on its UI thread and leaks otherwise. `PanelSlot` owner tokens.
- Clipboard: focus is checked at announce time, read time, and again on the STA before writing. Remote text clears `last_text` and is marked history/cloud-private. Exclusion checks fail closed. Zero-wipe after write. Only lengths are logged.
- The hook callback does no allocation and takes no blocking lock (`try_read`, atomics). Key contents are never logged.
- `services.rs` shutdown staging, with panic containment per action and stop-once semantics.
- Panic containment covers the hook proc, all WndProcs, the network callback, `EnumDisplayMonitors`, thread entries, UI jobs and the status callback.

## Recommended Actions
1. H1: add a context lock around each pass (and the diagnostics presenter), plus a two-view WARP bleed test.
2. H2: fix the bitmap hygiene in `decide`, reset on uninstall, and extend the hook test.
3. H3: handle 1176/1177 in `ReplaceFileReplacer` and never delete the temp when the target is missing.
4. M1: wake after recovery. M2: serialise minidump writes.
5. M3: make the hook test deterministic, or ignore it with an explicit interactive job.
6. M4: retire the legacy `Presenter`, or bound its join.
7. Low items as convenient.

## Metrics
- Tests: run 1, 55 unit + integration up to the hook binary, then 1 failure (flaky). Run 2 (`--no-fail-fast`): all passed, 3 ignored. Command: `cargo test -p platform-windows --all-features`, working tree on 2026-12-01.
- Clippy: 0 issues (`-D warnings`, all targets, all features).
- Type/test coverage: not measured.
- File size: largest file is `system_events.rs` at 440 lines. All are under 500.

## Unresolved Questions
- Is a second simultaneously-rendering view possible before phase 10? Check the WinUI Loaded/Unloaded order during a TabView switch. This decides whether H1 is High or Critical today.
- L10 KLID mapping and L11 resize flush order need confirmation on hardware.
- Plan file not updated: the review was requested read-only on source, and the plan todos stay open pending these fixes.

---
**Status:** DONE_WITH_CONCERNS
**Summary:** Score 7/10. Critical 0, High 3, Medium 4, Low 13. Top 5:
1. H1: render threads of all views share one immediate context without a sequence lock, so one session's frames can be drawn into another view.
2. H2: stale SWALLOWED bits after a grab release swallow later key-ups, leaving keys stuck in other apps.
3. H3: ReplaceFileW 1176/1177 is not handled, and the temp file is then deleted, so the target file is lost.
4. M1: an idle view rebinds a never-presented swapchain after a sibling's device loss and stays blank.
5. M2: concurrent MiniDumpWriteDump (DbgHelp is not thread-safe); M3: the hook test is flaky (failed once 102 != 100) and passes by skipping on CI.

**Concerns/Blockers:** H1 to H3 should be fixed before landing. The keyboard_hook_sendinput test is flaky on an interactive desktop.
