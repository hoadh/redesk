# Phase 05 QA report (uncommitted work, 2026-12-01)

Host: Windows 11 dev box, AMD Radeon 780M (no NVIDIA). Rust 1.99.0, .NET 10.0.404. No production code or tests modified.

## 1. Test results overview

| Check | Result |
|---|---|
| `cargo fmt --all --check` | PASS |
| `cargo clippy --workspace --all-targets --all-features -D warnings` | PASS (0 warnings) |
| `cargo test --workspace --all-features` x5 | run1 PASS 328/0/4, run2 PASS 328/0/4, run3 FAIL (1), run4 PASS 328/0/4, run5 FAIL (1) |
| `cargo test --workspace` (default features) | PASS 276 passed, 0 failed, 1 ignored (72 s incl. build) |
| `cargo test --workspace --all-features --release` | PASS 328 passed, 0 failed, 4 ignored (346 s incl. build) |
| `cargo test --workspace --exclude platform-windows -- --include-ignored` (Linux job cmd) | PASS 180 passed, 0 failed, 0 ignored (41 s) |
| `cargo deny check licenses bans advisories sources` | PASS (warning: `core/deny.toml:74` unmatched wrapper for `hyper`) |
| `cargo audit --deny warnings` | PASS (1592 advisories, 138 deps) |
| `cargo vet --locked` | PASS (20 full, 9 partial, 101 exempted) |
| `cargo check --workspace --all-features --target aarch64-apple-darwin` | PASS |
| `cargo build -p platform-windows --target aarch64-pc-windows-msvc` | PASS (65 s, no warnings) |
| C# `dotnet test Redesk.slnx -c Debug x64 diag=true` x3 | PASS 105/105 each (0 skipped) |
| C# `-c Release x64 diag=true` | PASS 105/105 |
| C# `-c Debug x64 diag=false` | PASS 86/86 |
| `dotnet build Redesk.slnx -c Release -p:Platform=ARM64` | PASS, 0 warnings, 0 errors |
| PE machine, ARM64 `Redesk.exe` and `redesk_ffi.dll` | 0xAA64 both |
| `dotnet format whitespace Redesk.slnx --verify-no-changes` | PASS |
| Test-connector symbols in release bindings (`*-release-diagfalse/redesk.cs`, arm64 and x64) | 0 (expected 0). Positive control: diag-true debug dll = 4 hits |
| Test-connector symbols in release `redesk_ffi.dll` (arm64, x64) | 0 |
| Self-tests (Release diag, `Start-Process -Wait`) | all exit 0, see section 5 |
| App smoke, Debug and Release diag=false | PASS, clean exit 0, cursor visible |

Failing tests seen in the Rust runs: see section 2 (flakes). No deterministic failures in the all-features suite.

## 2. Flakes (desktop and timing)

| Test | Runs | Result | Cause (analysis) |
|---|---|---|---|
| `redesk-core/tests/profile_store.rs::thousand_profiles_load_quickly` | all-features run3 | FAIL: load 2.39 s, budget 2.0 s (debug build) | Timing budget on a debug build; disk/AV load. Not Phase 05 code, but in tree (`profile/store.rs` modified). |
| `platform-windows/tests/keyboard_hook_sendinput.rs::hook_swallows_only_when_grabbed_and_foreground` | all-features run5 | FAIL: burst `collect(&rx,100).len()` = 102, expected 100 | `collect` counts events by quantity, not identity. 2 stray key events reached the window during burst. Likely external input on the shared desktop, or a race. Not reproduced in 20 later runs. |
| `platform-windows/tests/presenter_lifecycle_warp.rs::updates_between_presents_coalesce` | all-features loop run4 (of 10) | FAIL: "paused render must not present" left 2, right 1 | Test race: 50 ms sleep does not guarantee an in-flight present finished before `before` is sampled. Test bug, not proven prod bug. |

Desktop-sensitive loops (x10 each):
- `clipboard_focus_and_exclusion`: 10/10 PASS (1.4-3.5 s), 5 tests each.
- `clipboard_text_roundtrip`: 10/10 PASS (1.1-3.5 s), 5 tests each.
- `keyboard_hook_sendinput`: 10/10 PASS (2.1-4.7 s) in the all-features loop; 1 flake in the 5-run sequence above. No SKIP lines printed.
- `presenter_lifecycle_warp`: 9/10 PASS (2.9-6.0 s, 13 tests); 1 flake (above).
- `system_events`: 10/10 PASS (4.1-5.1 s), 6 tests each.

Note: the first x10 loop ran WITHOUT `--all-features`. `presenter_lifecycle_warp.rs` is `cfg(feature = "test-hooks")`, so it ran 0 tests and "passed". Those rows were void; the rerun above (with `--all-features`) is the valid data.

## 3. Hardware numbers (ignored tests, run once, `--ignored --test-threads=1`)

| Workload | On-time | Notes |
|---|---|---|
| 1080p dirty region, 300 frames | 100.0% | CPU avg 3.3 ms |
| Full 4K frame, 300 frames | **98.3% (295/300)** | Below the 99% hardening target. ADR 0003 records 100% for the same workload. Discrepancy, not explained. |
| 256x256 dirty rect | 100.0% | |
| Forced device loss | recovery 114.8 ms (internal rebuild 101 ms) | Target <= 1 s. Met, WARP-free real hardware path. |
| Resize/DPI, 100 cycles | **FAIL**: `wait_until(5 s, presents > p)` false (line 95) | After 100 resize/DPI changes with no new frame, no present occurred. `VIEW.resize` only updates settings (`presenter_view.rs:230`). Open question whether a resize must re-present the last frame. The test may be wrong, or it may expose a stale-picture bug. |

## 4. CI realism (hosted windows-latest / windows-11-arm)

Workflow `rust-win` runs `cargo test --workspace --all-features` (no `--include-ignored`) on both runners. Findings:

- **keyboard_hook_sendinput**: if the foreground cannot be acquired, the test prints `SKIP` and **returns Ok (passes)**. A partial skip (raw scenario) also passes. The SKIP text is hidden by cargo without `--nocapture`. On a hosted runner this can pass without exercising the hook. Risk: vacuous pass. Also the burst count race (section 2) can FAIL on a busy shared desktop.
- **presenter_lifecycle_warp / presenter_scaling_warp / presenter_warp_offscreen**: WARP software device, no GPU needed. Should work. Coalesce race (section 2) can FAIL.
- **clipboard tests**: write the real clipboard. Hosted runner is an interactive session, so should work. Risk: another process holding the clipboard can break `OpenClipboard`.
- **system_events**: hidden window and `WM_POWERBROADCAST` posting. Should work headless.
- **scancode_table (key matrix)**: layouts not loaded on the runner are silently skipped (pass). ja-JP is not enforced. "100% matrix" is only enforced for en-US/de-DE/fr-FR, 5 cases in total.
- **profile_store thousand_profiles_load_quickly**: 2 s debug budget on a shared hosted runner. Likely FAIL risk.
- **presenter_hardware_numbers**: `#[ignore]`, manual only. Not run in CI.
- **REDESK_TEST_SERVERS / REDESK_TEST_WIN** (ci.yml, `integration-linux`, `integration-win11`): no Rust test reads either variable. The Docker server job and the Win11 e2e job add no coverage beyond unit tests. Not verified on the self-hosted lab.
- Not run here: `dotnet` job's vulnerable-package and NuGet license steps; `awslc-proof`; fuzz.yml.

## 5. Self-tests (Release diag build, `Start-Process -Wait`, absolute `--out`)

| Run | Exit | Key numbers |
|---|---|---|
| `--p05-loopback-smoke=15` x3 | 0, 0, 0 (18.2-18.4 s) | presented 322 / 323 / 323; updates 319 / 321 / 320; frames sent 319 / 321 / 320; inputs received 12 (queued 11, ignored 1); pointer mapping OK; view `running`; shutdown_clean true; device_recoveries 0; render_restarts 0; quiesce_forced 0 |
| `--g1-storm=30` | 0 (33.3 s) | emitted = delivered = handled = 300000; seq_gaps 0; listener_errors 0; delivery_panics 0; complete true; minimized start and end. Private bytes +14.2 MB total, +7.3 MB after warmup. Managed growth after warmup -33.6 KB. 30 s run only, not a leak proof. |
| `--g1-present=60` | 0 (64.6 s) | 1920x1080, 3596 frames, missed 0, on_time 1.0; CPU avg 2.97 ms, max 13.0 ms |

Smoke on-time ratio is 0.36 (missed 505-588 of 788-918 intervals). The metric is presents / vsync intervals. The smoke feeds `frames_fps=30` but delivers about 21 fps (frames_sent / 15 s), and the presenter presents about 1.0 per frame sent. So the low ratio is most likely the source rate, not a presenter fault. Not confirmed. The smoke does not measure the presenter against a 30 fps target.

`local_cursor_hidden_while_captured` = false in all three smoke runs. The cursor-hiding path is not exercised by the smoke.

## 6. App smoke (normal launch, no diagnostics)

| Build | Window ready | Alive at 5 s | CloseMainWindow | Exit | Log | Cursor (visible before / running / after) |
|---|---|---|---|---|---|---|
| Debug x64 diag=false | yes | yes | true | 0 (6.9 s) | `core 0.1.0 started` ... `core shut down` | visible / visible / visible |
| Release x64 diag=false | yes | yes | true | 0 (6.5 s) | same | visible / visible / visible |

Cursor was never hidden (no session open), so this proves restore-to-visible only, not hiding.

## 7. Phase 05 Success Criteria coverage

| Criterion | Test / evidence | Status |
|---|---|---|
| WARP scaling golden, 1 LSB | `presenter_scaling_warp.rs` (7 tests, pass) | COVERED |
| Lifecycle 1,000 random ops, no crash, no present to stale epoch | `presenter_lifecycle_warp.rs::lifecycle_fuzz_1000_ops` (pass) | COVERED (stale-epoch assert present; 10x not run on fuzz alone) |
| Hardening: 4K30 >= 99% on time | Hardware run: full 4K 98.3%, dirty 100% | **PARTIAL / MISS** (full 4K below 99%) |
| Hardening: recovery <= 1 s | WARP `device_loss_recovers_within_a_second`; hardware 114.8 ms | COVERED (WARP + one hardware run). Real TDR NOT covered. |
| Panic injection in render thread: process survives, supervisor restarts once | `render_panic_restarts_once_then_the_view_fails_but_the_sink_survives` (pass) | COVERED (render thread only) |
| Panic injection in hook proc | none | **NOT COVERED** |
| Panic injection in WndProc | none (`services.rs` test covers a shutdown action panic only) | **NOT COVERED** |
| Clipboard: background session gets zero local announcements | `clipboard_focus_and_exclusion::only_the_focused_session_receives_announcements_and_data` (pass) | COVERED |
| Clipboard: excluded content never forwarded | `excluded_content_is_never_forwarded` (pass) | COVERED |
| Clipboard: no redesk-owned delayed formats after exit | `shutdown_leaves_no_redesk_owned_clipboard_state` (pass; checks immediate-render text only, no delayed-format assertion) | PARTIAL |
| `keyboard_hook_sendinput` green | Passes locally (1 flake in 15 runs); SKIPs silently in CI when no foreground | COVERED locally, CI risk |
| Key coverage matrix 100% | `scancode_table.rs::key_coverage_matrix`: en-US, de-DE, fr-FR strict; ja-JP not enforced; unloaded layouts skipped | PARTIAL (no real IME; limited cases) |
| Changed/Downgrade prompt has no accept command | `PromptViewModelTests` `Changed_and_downgrade_*` (C# VM tests, pass) | COVERED |
| Gating #1: 1080p60 >= 99% on time | `--g1-present=60`: 100% on this dev box | PARTIAL (60 s not 5 min; not on team laptops per `perf-reference-hardware.md`) |

## Critical issues

1. **User clipboard changed.** Start: `https://www.youtube.com/@laco-app`. End: `\Users\dev\workspace\laco-projects\laco-driver\build\app\outputs\flutter-apk\app-production-release.apk`. Not restored. The clipboard tests restore only text saved at each test start, so the change most likely came from an external copy during the session. Not verified. I did not overwrite the current clipboard. **Confirm with the user.**
2. **Clipboard restore hygiene.** `clipboard_support/mod.rs` `Drop`: when the clipboard had no text at start, the test empties it. Non-text data (image, file list) present before the run would be lost. Prefer saving all formats.
3. **Hardening miss.** Full 4K frame on-time 98.3% < 99% target. Contradicts ADR 0003's 100% figure. Re-measure.
4. **Resize/DPI hardware test failure** (section 3). Possible stale-picture bug after resize. Investigate before claiming resize works.

## Recommendations

1. Fix keyboard test: count events by identity (scancode/extended), drop the total-count race, and make SKIP a visible outcome (not a silent pass) when foreground is unavailable.
2. Fix coalesce test: wait until the render thread is idle before sampling `before`.
3. Relax or make the profile load budget release-only, or raise it for debug.
4. Gate or document that default-feature `cargo test --workspace` silently skips the `test-hooks` suites.
5. Add a delayed-format assertion to the shutdown clipboard test.
6. Add panic injection tests for the keyboard hook proc and the WndProc.
7. Clipboard restore: save and restore all formats, or refuse to run when non-text data is present.
8. Fix or drop the `deny.toml:74` stale wrapper.
9. Either make the server integration tests read `REDESK_TEST_SERVERS` or remove the job's false sense of coverage.
10. Run the 5-minute G1 on a team laptop and a 4K30 full-frame re-measure.

## Unresolved questions

- Who changed the clipboard, and is the APK path the user's current content?
- Is the 98.3% full-4K result a regression, or a difference in this GPU vs the ADR 0003 machine?
- Should a resize alone re-present the last frame? If yes, the resize/DPI hardware test found a real bug.
- Does `windows-latest` run the keyboard test with foreground access, or does it skip?
- Smoke on-time 0.36: is it the source rate (~21 fps vs 30 target) or the presenter?

**Status:** DONE_WITH_CONCERNS

**Summary:** Build, lint, format, supply-chain, cross-target, C# and self-test runs pass. Failures are flakes in three tests (one each in profile load, keyboard burst, coalesce race), plus one hardware-only failure (resize/DPI) and a 98.3% full-4K result below target. Clipboard text changed during the session. Phase 05 criteria: 6 covered, 4 partial, 2 not covered (hook-proc and WndProc panic injection).

**Concerns/Blockers:** user clipboard not restored (needs confirmation); hardening 4K miss; resize/DPI test failure; hook/WndProc panic coverage missing; CI risk of vacuous keyboard pass.
