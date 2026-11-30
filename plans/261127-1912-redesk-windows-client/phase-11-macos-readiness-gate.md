# Phase 11: macOS-Readiness Check

## Context Links
- [plan.md](./plan.md)
- [verification-addendum.md](./research/verification-addendum.md) (uniffi 0.32.x; Swift generator ships in uniffi)
- ADR 0002 (`0002-ffi-uniffi-0-32.md`), ADR 0003, P04 `PlatformServices`
- [red-team adjudication](./reports/red-team-261127-1953-adjudication.md) rows 1, 3

## Overview
- Priority: P2 (protects macOS-fork goal; cheap)
- Status: Pending
- Effort: ~3 days total, E3: portability check W4 (after P04 core lands), final audit W15. <!-- RT#3 --> <!-- Updated: Validation Session 1 - audit moved to W15 (rebalanced schedule) -->
- **Required**: portability check only (core crates build/test on macOS, no Windows deps outside `platform-windows`). **Non-blocking**: Swift binding smoke (informational job, failures open an issue, never block merges). P11 is **not** a dependency of P12/v1.0. <!-- RT#3 -->

## Key Insights
- Early beats late: Windows-only drift in core multiplies fork cost, so the portability job lands W4 and is a required check.
- Rule: core crates (redesk-core, redesk-secrets, redesk-rdp, redesk-vnc, redesk-ssh, redesk-term) contain no `cfg(windows)` code and no direct `windows`/`windows-sys`/`winapi` dependency. Transitive target-gated deps of portable crates (tokio, cpal, keyring) are allowed. Exempt: `platform-windows`, `redesk-ffi/src/platform_wiring.rs`.
- Swift bindings come from uniffi **0.32.x** itself (in-workspace `uniffi-bindgen` bin crate, same version as the C# path). <!-- RT#1 -->
- Swift smoke is valuable but not worth blocking Windows delivery, hence non-blocking. <!-- RT#3 -->
- IronRDP native crates (cliprdr-native, rdpdr-native, egfx-native) must only appear under platform-windows. Checked by `cargo tree`.

## Requirements
Functional
- Required job `macos-portability` (macos-latest arm64): `tools/portability-check.sh` + `cargo test` for portable crates on `aarch64-apple-darwin`.
- Informational job `macos-swift-smoke` (`continue-on-error: true`): build `redesk-ffi` dylib (test-connector, memory-secrets), generate Swift bindings, compile + run smoke (version, profile CRUD, loopback session events). <!-- RT#3 -->
- `portability-check.sh`: grep core crates for `cfg(windows)` / `target_os = "windows"` / `windows::` / `winapi`; `cargo tree --target aarch64-apple-darwin` has no `windows*` for core crates; `cargo tree -p redesk-rdp -i ironrdp-egfx-native` (windows target) empty.
- Port guide: every `PlatformServices` member -> macOS API (CAMetalLayer presenter, CoreText/Metal terminal, NSPasteboard, IronRDP `macos.rs` cliprdr backend, VideoToolbox, SSH_AUTH_SOCK agent, CGEventTap, NSScreen, SystemEvents via NSWorkspace notifications), threading (callbacks -> MainActor), paths.
Non-functional
- Required job <= 10 min; runs on PRs touching `core/**` + nightly.

## Architecture
```
.github/workflows/macos-readiness.yml
  job macos-portability (REQUIRED): rustup target add aarch64-apple-darwin ; tools/portability-check.sh ; cargo test -p <portable crates>
  job macos-swift-smoke (continue-on-error): cargo build -p redesk-ffi --features test-connector,memory-secrets
      cargo run -p uniffi-bindgen -- generate --library libredesk_ffi.dylib --language swift ; swift run SwiftSmoke
```

## Related Code Files
Create:
- `C:\Users\dev\workspace\redesk\.github\workflows\macos-readiness.yml`
- `C:\Users\dev\workspace\redesk\tools\portability-check.sh`
- `C:\Users\dev\workspace\redesk\tools\swift-smoke\Package.swift`, `C:\Users\dev\workspace\redesk\tools\swift-smoke\Sources\SwiftSmoke\main.swift`, `.gitignore`
- `C:\Users\dev\workspace\redesk\core\crates\uniffi-bindgen\Cargo.toml`, `src\main.rs` (uniffi 0.32.x `uniffi_bindgen_main`) <!-- RT#1 -->
- `C:\Users\dev\workspace\redesk\docs\explanation\macos-port-guide.md`
Modify:
- `C:\Users\dev\workspace\redesk\apps\macos\README.md`, `C:\Users\dev\workspace\redesk\docs\reference\codebase-summary.md`
- `C:\Users\dev\workspace\redesk\core\crates\redesk-ffi\Cargo.toml` (features `memory-secrets`, `test-connector` if missing)

## Implementation Steps
1. W4: portability script + required job; fix violations via small PRs to owning area (CODEOWNERS). <!-- RT#3 -->
2. W4-W5 (as time allows): uniffi-bindgen bin crate + informational Swift smoke.
3. W15: final audit <!-- Updated: Validation Session 1 - W15 -->: rerun, review `PlatformServices` members, write port guide, update apps/macos README.

## Todo List
- [ ] portability-check.sh + required macos-portability job (W4)
- [ ] uniffi-bindgen 0.32.x bin crate + informational Swift smoke
- [ ] final audit (W15) + macos-port-guide.md + README <!-- Updated: Validation Session 1 - W15 -->

## Success Criteria
- `macos-portability` required and green on main from W4 onward; 0 violations at W15. <!-- Updated: Validation Session 1 - W15 -->
- Swift smoke result recorded (pass or open issues); not a release blocker. <!-- RT#3 -->
- Port guide maps every `PlatformServices` member.

## Risk Assessment
| Risk | L | I | Mitigation |
|---|---|---|---|
| Portable dep pulls platform build reqs on macOS | M | L | Feature-gate audio in redesk-rdp; CI catches |
| Swift smoke rots unnoticed | M | L | Nightly run opens issue on failure |
| macOS runner minutes | L | L | Path filters + nightly |

## Security Considerations
- Smoke uses memory secrets + temp dirs; no keychain writes in CI.

## Next Steps
- Port guide feeds post-v1 macOS fork plan. Not a P12 dependency. <!-- RT#3 -->
