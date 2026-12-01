# QA report: uncommitted Phase 03 + Phase 04 work

Date: 2026-12-01 | Host: Windows 11 Pro 10.0.26300 | Branch: main (HEAD 5e9b10d) | Mode: full validation, not diff-aware (user-specified steps)
No production code modified. Scratch output in `C:\Users\dev\AppData\Local\Temp\claude\4bbdd1cfef269b6b\339b8460-ad34-454b-bf35-bb8699c1e567\scratchpad`. Committed spike evidence not overwritten.

**Status:** DONE_WITH_CONCERNS

## 1. Results per step

| # | Step | Result | Detail |
|---|---|---|---|
| 1a | `cargo fmt --all --check` | PASS | exit 0 |
| 1b | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS | exit 0 (cached, no new warnings) |
| 1c | `cargo test --workspace --all-features` | PASS | 182 passed, 0 failed, 0 ignored, ~11 s (cached build) |
| 1d | `cargo test --workspace` (default) | PASS | 158 passed, 0 failed. Gated suites skipped (see C2) |
| 1e | `cargo deny check` | PASS | exit 0. 6x `unused-wrapper` + 1x duplicate `syn` warnings (see C6) |
| 1f | `cargo audit --deny warnings` | PASS | exit 0, 1591 advisories, 138 deps |
| 1g | `cargo vet --locked` | PASS | 20 full, 9 partial, 101 exempted |
| 1h | `cargo check --workspace --target aarch64-apple-darwin` | PASS | exit 0. `platform-windows` is `#![cfg(windows)]`, so it compiles empty here (C7) |
| 1i | `cargo check -p redesk-core -p redesk-secrets --target x86_64-unknown-linux-gnu` | PASS | exit 0 |
| 2 | Flakiness: full all-features suite x5 | PASS | 5/5 runs, 182 passed each |
| 2 | Flakiness: session_manager x10 | PASS | 0/10 failing (110 passed total) |
| 2 | Flakiness: reconnect_schedule x10 | PASS | 0/10 failing (50 passed) |
| 2 | Flakiness: event_bus_backpressure x10 | PASS | 0/10 failing (40 passed) |
| 2 | Flakiness: prompt_broker x10 | PASS | 0/10 failing (110 passed) |
| 2 | Flakiness: credential_manager_integration x10 (default parallel) | **FAIL** | 5/10 runs failing (44 passed, 6 failed). See C1 |
| 2 | Flakiness: credential_manager_integration x10 `--test-threads=1` | PASS | 0/10 failing |
| 3 | `cargo test --workspace --all-features --release` | PASS | 182 passed, 0 failed, ~2 min wall incl. compile |
| 4a | `dotnet test Redesk.slnx -c Debug -p:Platform=x64 -p:RedeskDiagnostics=true` x3 | PASS | 33/33 each run, 0 skipped, ~8 s |
| 4b | `dotnet test ... -c Release ... RedeskDiagnostics=true` | PASS | 33/33, 8.9 s |
| 4c | `dotnet test ... -c Debug ... RedeskDiagnostics=false` | PASS | 17/17, 2.4 s (diagnostics tests compiled out) |
| 4d | `dotnet build Redesk.slnx -c Release -p:Platform=ARM64` | **PASS (false green)** | exit 0, but built x64 projects. No ARM64 output exists. See C3 |
| 4d' | `dotnet build src/Redesk.App -c Release -p:Platform=ARM64 -p:RedeskDiagnostics=false` (probe) | PASS | `win-arm64` outputs produced, aarch64 Rust target compiled |
| 4e | `dotnet format whitespace Redesk.slnx --verify-no-changes` | PASS | exit 0 |
| 4f | Bindings symbol check, release diagfalse | **FAIL (literal)** | `RegisterTestConnector`: 0 hits (good). `EnableTestConnector`: 5 hits in x64 and arm64. See C4 |
| 4f | Bindings symbol check, diagtrue | PASS | `RegisterTestConnector`: 2 hits in release-diagtrue. 9 hits in debug-diagtrue |
| 5 | G1 storm smoke, Release diag x64, `--g1-storm=10` | PASS | exit 0, 13 s wall. Details in section 3 |
| 6a | Spike `cargo build` | PASS | exit 0 |
| 6b | Spike `cargo clippy --all-targets -- -D warnings` | PASS | exit 0 |
| 6c | Spike `cargo test` | PASS | 15 passed, 0 failed |
| 6d | Spike row 1 vs xrdp (127.0.0.1:13389) | PASS | Zero client bytes after reject decision. Pin-mismatch rejected, no chain fall-through. Pin-match connected |
| 6e | Spike row 10 vs xrdp | PASS | SNI and SPN = `rdp-target.test`, socket = relay |
| 6f | Evidence secret grep (`redesk-test-only`, `password`) | PASS | 0 hits for the literal password. `password` only as `<redacted>` and log text |
| 7 | Phase 04 success criteria mapping | PARTIAL | 4 of 6 criteria fully covered (section 4) |
| 8 | `cmdkey /list \| grep -i redesk` after all runs | PASS | empty (checked twice, last after all steps) |

Test counts: Rust 182 (all-features) / 158 (default). C# 33 (diag) / 17 (no diag). Spike 15.

## 2. Flaky tests

- **`credential_manager_integration` (redesk-secrets)**: intermittent. Parallel run 5/10 fail. Single-thread run 0/10 fail. Failure modes seen:
  - `delete_profile_cascades_and_spares_other_profiles` line 106: `list_for_profile` returns 0, expected 1.
  - `host_change_never_replays_and_deletes_stale_entry` line 88: list returns `[]`, expected 1 entry.
  - `every_written_entry_is_local_machine` line 67: `persist_value` returns `None`, expected `Some(2)` right after `set` (write not visible to read in the same thread).
  - Per-test random profile ids and per-test `Drop` cleanup are in place. Interference is therefore intra-process, between concurrent Credential Manager calls.
  - No leftovers in `cmdkey` after the failing runs.
- All other timing suites: 0 failures in 10 runs each.

## 3. G1 storm smoke (step 5)

Output: `C:\Users\dev\AppData\Local\Temp\claude\4bbdd1cfef269b6b\339b8460-ad34-454b-bf35-bb8699c1e567\scratchpad\storm.json`

```
core_version 0.1.0 | machine WASO | os Windows NT 10.0.26300.0
storm: seconds 10, rate 10000/s, emitted 100000, delivered_rust 100000, handled_ui 100000
seq_gaps 0, listener_errors 0, delivery_panics 0, max_emit_us 56.7
managed_growth_bytes 129048, private_bytes_growth 10158080
managed_growth_after_warmup_bytes 720, private_bytes_growth_after_warmup 2248704
complete true, minimized_at_start true, minimized_at_end true
```

P02 path intact on new core. Caveat: 10 s, not the 60 s default or the 10 min criterion (C5).

## 4. Phase 04 success criteria coverage

| Criterion | Covered by | Status |
|---|---|---|
| Profile round-trip property test (1k cases), unknown fields kept by older r/w | `schema_roundtrip::unknown_fields_survive_edit_and_save_1000_cases` (1000 cases) + `newer_version_and_foreign_origin_are_written_back_unchanged` | COVERED |
| Batch migration survives kill at every step, no data loss | `profile_store::migration_survives_a_crash_at_every_step`, `migration_transform_error_changes_nothing`, `migration_happy_path_keeps_backup_and_quarantine` | COVERED |
| Trust decision table full branch coverage incl. downgrade + first-connect | `trust_decision::decision_table`, `first_connect_confirmation_is_one_time_and_does_not_pin`, `full_flow_pin_change_replace_and_downgrade`, `security_memory_only_raises_and_validates_protocol` | PARTIAL: no coverage tool installed (cargo-llvm-cov/tarpaulin absent), branch coverage not measured |
| Reconnect schedule within jitter bounds | `reconnect_schedule` (5 tests, seeded virtual time, cap 30 s) | COVERED, but gated by `test-connector` (C2) |
| Backpressure: listener stalled 60 s, I/O continues, criticals delivered, state holds latest | Rust `event_bus_backpressure::blocked_sink_never_blocks_producer_and_memory_stays_bounded` (2 s block, comment says prod is 60 s). C# `EventDeliveryMinimizedTests` (3 s stall) | PARTIAL: stall is 2-3 s, not 60 s |
| Minimized: 10 min under 10k events/s, sessions alive, memory growth <20 MB | C# storm test (`Storm_10k_per_second_loses_nothing_and_never_blocks_rust`, 10 s) + manual G1 storm (10 s, section 3). Source comment says 10-min storm is manual | NOT COVERED at spec duration. 10 s smoke only |
| Canaries (password, passphrase, token, ARC cookie, kbd-interactive, clipboard) absent from logs, panic log, profiles, state, trust files | Logs and panic: `redaction_canary::canary_never_reaches_the_log_directory` (panic payload via catch_unwind). Files: `canary_files::canaries_never_reach_any_file` (password, passphrase, kbd, token, clipboard; gated) | PARTIAL: ARC cookie absent (no ARC code yet, P09). Canary_files gated (C2) |
| Host binding: changed host, saved password not offered/sent | `session_manager::host_change_never_offers_the_saved_password_to_the_new_host`, `profile_service_drops_stale_secrets_on_edit_and_cascades_on_delete`, `credential_manager_integration::host_change_never_replays_and_deletes_stale_entry` (flaky, C1), memory_store tests | COVERED (gated suite + flaky real-store leg) |
| Credential Manager on Windows CI with cleanup; Persist == LOCAL_MACHINE for every entry | `credential_manager_integration::every_written_entry_is_local_machine`, `roundtrip_unicode_and_persist_is_local_machine`. CI: `rust-win` job, `cargo test --workspace --all-features` on windows-latest and windows-11-arm | COVERED, but flaky (C1) |

Phase 04 spec items beyond success criteria, not met:
- Docs `docs/reference/profile-schema-registry.md` and `docs/explanation/threat-model.md` are missing (not in `git status`, not on disk).
- `docs/explanation/architecture.md` and ADR 0004 not modified (not in `git status`).
- C# tests `ProfileApiTests`, `SessionApiTests`, `EventDeliveryMinimizedTests` exist and pass.

Other C# gaps: `Storm_10k_per_second...` uses shorter duration than spec.

## 5. Phase 03 status (from committed evidence, not re-run beyond rows 1 and 10)

- Spike matrix (`evidence/xrdp-dev-01/report-all.md`): PASS 1, 9, 10. PARTIAL 3, 12. BLOCKED-LAB 2, 4, 5, 6, 7, 8, 11, 13.
- `g2a-ironrdp-capability-results.md`: "PENDING-LAB (leaning GO-with-fixes)". G2a GO rule (all 12 M rows PASS) not met. Needs Win11/WS2025 lab.
- This run reproduced rows 1 and 10 on xrdp. Rows 2, 4-8, 11, 13 cannot run without the lab.

## Critical issues

- **C1 (High). Flaky Credential Manager test in CI.** `credential_manager_integration` fails 5/10 in parallel. It runs in CI `rust-win` (`--all-features`) on x64 and ARM64. Intermittent red CI. Possibly a production race too: `CredentialManagerStore` `list_for_profile` and `set` are used concurrently by the app. Unconfirmed, needs a probe. Fix options: serialize these tests (single-thread or a process-wide mutex) as a quick fix, and investigate store concurrency separately.
- **C3 (High). ARM64 solution build is a silent false green.** `dotnet build Redesk.slnx -c Release -p:Platform=ARM64` returns exit 0 and 0 errors, but builds the x64 projects. Evidence: outputs under `bin\diag-false\Release\...\win-x64`. No `win-arm64` output and no `core/target/aarch64-pc-windows-msvc` target dir. Per-project `Redesk.App.csproj -p:Platform=ARM64` works (`bin\diag-false\ARM64\Release\...\win-arm64`, aarch64 cargo compile). `apps/windows/Redesk.slnx` has no per-project platform mapping. `docs/how-to/build-from-source.md` tells devs to use `-p:Platform=ARM64`. Fix the slnx mapping and add a check that the output path contains `ARM64`.

## Recommendations

- **C2 (Medium). Gated suites skipped by documented command.** `docs/how-to/build-from-source.md` and README run `cargo test --workspace` (default). That skips `session_manager` (11), `reconnect_schedule` (5), `canary_files` (1), `core_flow` (6), and one loopback unit test: 24 tests (182 vs 158). Linux CI job (`ci.yml`, `cargo test --workspace --exclude platform-windows`) also skips them. Only the Windows `--all-features` job runs them. Add a note to the docs, or add `--all-features` to the documented command.
- **C4 (Medium). Test-only symbol in release API.** `CoreConfig.enable_test_connector: bool` is unconditional. It appears as `EnableTestConnector` in release-diagfalse bindings for x64 and arm64 (5 hits each). `RegisterTestConnector` is correctly absent. The field is runtime-guarded: without the feature it returns `Unsupported` (`composition_root.rs:91-97`). Not exploitable, but fails the literal "no test-connector symbols in release" check and the phase-04 "never in releases" intent. Options: feature-gate the field (needs C# record shape change), or accept with an ADR note and update the check to `RegisterTestConnector` only.
- **C5 (Medium). Phase 04 non-functional criteria under-tested.**
  - Backpressure: 2 s (Rust) and 3 s (C#) stalls, not 60 s.
  - Minimized storm: 10 s smoke, not 10 min. Memory growth: 10 MB private, 2.2 MB after warmup, 129 KB managed. Within 20 MB, but short run.
  - Profile load: test asserts `< 2.0 s`, not the 200 ms target (the 200 ms is only printed).
  - Add a `#[ignore]`d or manual-run long variant with a documented command.
- **C6 (Low). cargo-deny noise.** 6x `unused-wrapper` for `hyper`, `hyper-util`, `reqwest`-style wrappers pre-added for `ironrdp-mstsgu` (not in the core tree), plus duplicate `syn`. Exit 0. Trim the wrappers until mstsgu lands.
- **C7 (Low). macOS portability check is shallow.** `platform-windows` compiles empty on macOS. The secrets crate has no macOS backend. The check proves only that the portable core compiles.
- **Coverage tooling.** No `cargo-llvm-cov` or tarpaulin installed. Install to measure the 80% target and trust-table branch coverage. Not run here.
- **Missing phase-04 docs.** `profile-schema-registry.md` and `threat-model.md`.
- **Not run.** Rust and .NET tests on ARM64 hardware (`windows-11-arm` CI runner). Rust release on the ARM64 target. Real Win11/WS2025 lab for spike rows 2, 4-8, 11, 13.

## Next steps (prioritized)

1. Fix or quarantine the flaky Credential Manager test (C1). Probe whether store calls race.
2. Fix the ARM64 slnx mapping (C3) and re-run the ARM64 build with a path check.
3. Decide on `EnableTestConnector` (C4), then re-run the release bindings check.
4. Document or change the default-feature test command (C2).
5. Schedule the 10-min minimized storm and the 60 s backpressure run (C5).
6. Add coverage tooling and measure trust-table branches.
7. Write the two missing phase-04 docs.
8. Run spike rows 2, 4-8, 11, 13 in the lab for G2a.

## Environment and cleanup

- xrdp container started for rows 1 and 10, then stopped (`docker compose -f tests/servers/compose.yml stop rdp-xrdp`). Other test server containers were not touched.
- Rust targets added: `aarch64-apple-darwin`, `x86_64-unknown-linux-gnu`.
- Build outputs created: `core/target`, `apps/windows/**/bin|obj`, `spikes/ironrdp-capability/target`, `Generated/*` bindings. No tracked files changed.
- `cmdkey /list | grep -i redesk`: nothing left.

## Unresolved questions

1. Is the Credential Manager flake a Windows CredEnumerate/CredWrite behavior under concurrency, or a `CredentialManagerStore` race that production hits? Needs a targeted probe. Not run.
2. Should `EnableTestConnector` stay in the release FFI record, or be removed in favour of a feature-gated type?
3. Is the 10-min minimized storm to be run before P06 merge, and who runs it?
4. Phase 03 gate: is G2a decided on the xrdp run or only on the Win11/WS2025 lab run?
5. Is the arm64 `Redesk.slnx` ARM64 mapping a known gap, or an intended x64-only fallback? The docs say otherwise.
