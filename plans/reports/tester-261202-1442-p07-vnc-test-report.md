# P07 VNC: test report (tester, 2026-12-02)

Saved by lead from the tester's final message (the agent does not write files).

## Results
- `cargo test --workspace --all-features --no-fail-fast` (target on D:): 509 pass, 1 fail, 23 ignored.
  - FAIL `redesk-ffi core_flow::trust_pin_then_changed_key_needs_replace` (3/3). Stale expectation: test wanted the credentials prompt first, lazy credentials now ask after trust. **Fixed by lead** (test updated, plus the same order in C# `SessionApiTests.Changed_certificate_blocks_until_the_user_explicitly_replaces_it`).
- `redesk-vnc` non-live: 157 pass, 19 ignored (3/3 identical).
- `redesk-vnc` live (Docker, `REDESK_TEST_SERVERS=1 --ignored`): run1 18/18, run2 17/18, run3 18/18.
  - FLAKY `tigervnc_integration::wrong_vnc_password_is_auth_failed_and_not_retried`: ConnectFailed instead of AuthFailed, 6/10 in isolation. Hypothesis: I/O error/EOF while reading the failure reason after SecurityResult != 0 propagates as ConnectFailed. Sent to WP-A for fix.
- New tests: 4 view-only unit tests (`redesk-vnc/src/session.rs`, `view_only_tests`).
- check/clippy (`-D warnings`)/fmt: clean.

## Bench (release, 1080p, one frame, `benches/decode_throughput.rs`)
| case | ms/frame | fps |
|---|---|---|
| zrle desktop | 5.74 | 174 |
| zrle smooth | 28.65 | 35 |
| zrle noise | 29.29 | 34 |
| tight fill | 1.52 | 656 |
| tight copy desktop | 7.55 | 132 |
| tight gradient smooth | 20.96 | 48 |
| tight jpeg q80 smooth | 8.86 | 113 |
| tight palette(8) | 9.10 | 110 |

Observational only (no threshold). Plan target ">= 60 fps 1080p ZRLE/Tight" met for desktop-like content, not for noise/smooth worst cases.

## Not done
- Idle CPU (gating #2): no harness, not measured.
- Coverage numbers (no llvm-cov run).
- Environment: C: ran out of disk mid-run; lead ran `cargo clean` (46.6 GB). Docker `down` done.

## Unresolved questions
- Idle-CPU measurement: needs a harness (connect to static TigerVNC ~60 s, sample process CPU).
