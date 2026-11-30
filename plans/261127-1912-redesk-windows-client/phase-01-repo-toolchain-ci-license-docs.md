# Phase 01: Repo, Toolchain, CI, License Gate, Docs Skeleton, Lab

## Context Links
- [plan.md](./plan.md)
- [verification-addendum.md](./research/verification-addendum.md) (MSRV 1.94; uniffi 0.32.x; mstsgu deps)
- [researcher-02 §7 CI/repo](./research/researcher-02-windows-ui-ffi-packaging.md)
- [Remmina RE §6 telemetry](../reports/rea-261127-1858-remmina-reverse-engineering.md) (anti-pattern to block from day 1)
- [red-team adjudication](./reports/red-team-261127-1953-adjudication.md) rows 1, 3, 12, 13

## Overview
- Priority: P1 (blocks everything)
- Status: In Progress (local proof done; CI runs, lab, perf-HW pending)
- Effort: W1, all three engineers (E1 repo/CI + perf-HW specs, E2 deny/ADRs/docs, E3 lab + self-hosted runner) <!-- RT#3 --> <!-- Updated: Validation Session 1 - perf HW specs step -->
- Greenfield bootstrap: git init, cargo workspace + crate skeletons, .NET solution skeleton, CI on 3 runner types, license/advisory gate, test-server compose, Diataxis docs + ADRs (Proposed), **pre-built Windows lab + self-hosted Win11 runner** so G2a takes ~1 wk. <!-- RT#3 --> <!-- Updated: Validation Session 1 - runner = Win11 client VM -->

## Key Insights
- Not a git repo yet. Init on `main`, conventional commits, branch protection + CODEOWNERS after first push. <!-- RT#3 -->
- IronRDP `egfx-native` MSRV = Rust 1.94 -> pin `rust-toolchain.toml` to one exact stable >= 1.94.
- uniffi pin = **0.32.x** workspace-wide; C# generator uniffi-bindgen-cs **v0.12.0+v0.32.0** (0.28.3 pin was a lead error; v0.11+ fixed async/callback/exception bugs). <!-- RT#1 -->
- Align `windows` crate on 0.62 (same as IronRDP egfx-native).
- MSVC targets: `+crt-static` so `redesk_ffi.dll` needs no VC++ redist.
- Crypto provider: `ironrdp-mstsgu` forces `ironrdp-tls/rustls` = **aws-lc-rs** (verified). So either adopt aws-lc-rs deliberately (prove x64 + arm64 MSVC build with cmake/NASM in CI this phase) or upstream a `rustls-ring` feature to mstsgu. Default: adopt aws-lc-rs and allow its license expression (ISC/Apache-2.0/OpenSSL) via ADR 0005. Final call after P03 dependency tree. <!-- RT#13 -->
- Telemetry guard = **crate-scoped allowlist**, not a blanket ban: cargo-deny `bans` `wrappers` permit HTTP client crates (hyper client, hyper-util, reqwest) only under `ironrdp-mstsgu`, `sspi` (network_client), and later the updater (added by ADR). <!-- Updated: Validation Session 1 - AVD module removed (v1.1) --> A new HTTP client path fails CI. <!-- RT#13 -->
- Lab pre-built now (moved from P03): Win11 Pro 25H2 VMs, WS2025 DC + RDSH + RD Gateway (WS2025 = RDP *server* targets only), snapshots. A **Win11 Pro VM** is the **self-hosted GitHub runner** (client side runs on the only supported OS) for NLA + e2e/UI PR checks, targeting the lab servers (labels `self-hosted, win11-lab`; jobs only on maintainer-approved PRs, never fork PRs). <!-- RT#3 --> <!-- Updated: Validation Session 1 - Win11-only client test matrix -->
- **Windows 11 only**: `app.manifest` supportedOS = Win11, `TargetPlatformMinVersion` 10.0.22000.0. GitHub-hosted `windows-latest` (Server SKU) = build + unit tests only. Client e2e/UI tests run on Win11 (self-hosted lab runner; `windows-11-arm` hosted for arm64 build + smoke). No Win10 anywhere in CI or test matrices. <!-- Updated: Validation Session 1 - Win11 only -->
- Perf reference hardware = the team's existing laptops. Record exact specs (CPU, GPU, RAM, display resolution/refresh, OS build, power plan) in `docs/reference/perf-reference-hardware.md`. The 4 gating numbers are measured on these. Arm64 gating applies only if one team laptop is arm64, otherwise arm64 = build + smoke. <!-- Updated: Validation Session 1 - perf HW = team laptops -->
- Supply chain: SHA-pinned actions; new-crate review via **cargo-vet** (import Mozilla/Google audits); any git fork is org-owned, SHA-pinned, reviewed. <!-- RT#12 -->
- Signing route NOT decided now. This phase only collects facts: official terms of SignPath Foundation (eligibility, batch signing, origin verification), Azure Artifact Signing (entity/region eligibility) and OV certificate (cost, HSM). Written to `docs/explanation/decisions/0007-code-signing-route.md` (Proposed). Decision + application submission = gate **G-SIGN by v0.1 (W11 raw / W14 buffered)**. Previews ship unsigned. <!-- RT#12 --> <!-- Updated: Validation Session 1 - signing route deferred to G-SIGN -->
- GitHub Windows runners cannot run Linux containers -> docker test servers run on `ubuntu-latest`.
- xrdp/x11vnc are GPL: dockerized test servers only, never linked, vendored or shipped (ADR 0005).
- Changelog generated from conventional commits in P12 (git-cliff); no hand edits.

## Requirements
Functional
- Workspace `core/` builds with 8 empty crates; `apps/windows` WinUI 3 blank app builds x64 + arm64.
- CI on PR + push to main: Rust fmt/clippy/test (windows x64, windows arm64, ubuntu portable subset), cargo-deny, cargo-audit, cargo-vet, dotnet build/test/format, NuGet vuln + license check, compose health, aws-lc-rs build proof x64 + arm64. <!-- RT#12 RT#13 -->
- License gate blocks GPL/LGPL/AGPL/SSPL/EUPL/CDDL/MPL (MPL exception only via ADR + user approval).
- CODEOWNERS per area (`core/crates/redesk-rdp/` E2, `redesk-vnc`/`redesk-ssh` E3, `platform-windows`/`apps/windows` E1, `deny.toml`/workflows: two reviewers). <!-- RT#3 -->
- Lab + self-hosted Win11 runner operational with a smoke job. <!-- Updated: Validation Session 1 - Win11 runner -->
- `perf-reference-hardware.md` lists every team laptop used for gating numbers. <!-- Updated: Validation Session 1 - perf HW -->
- Docs skeleton per user CLAUDE.md Diataxis layout.
Non-functional
- PR CI wall time <= 15 min (rust-cache on CI only, never in release workflow, see P12). <!-- RT#12 -->
- Actions pinned by SHA; workflow `permissions: contents: read`.

## Architecture
```
redesk/
  rust-toolchain.toml  README.md  LICENSE-MIT  LICENSE-APACHE  NOTICE
  CONTRIBUTING.md (clean-room rule)  SECURITY.md  .editorconfig  .gitignore  .gitattributes
  .github/ CODEOWNERS  workflows/{ci.yml,fuzz.yml}  pull_request_template.md  dependabot.yml
  core/ Cargo.toml (workspace)  deny.toml  supply-chain/ (cargo-vet)  rustfmt.toml  clippy.toml  .cargo/config.toml
        crates/{redesk-core,redesk-secrets,redesk-rdp,redesk-vnc,redesk-ssh,redesk-term,redesk-ffi,platform-windows}
  apps/windows/ Redesk.sln global.json Directory.Build.props Directory.Packages.props
        src/Redesk.App/  tests/Redesk.App.Tests/
  apps/macos/README.md (placeholder)
  tests/servers/ compose.yml (include:) rdp/ vnc/ ssh/
  tools/ci/ setup.d/ (Windows CI setup scripts)  list-fuzz-targets.sh
  docs/ (Diataxis)
```
Crate dependency direction: `redesk-ffi -> {redesk-core, protocol crates, redesk-secrets, platform-windows (cfg windows)}`; protocol crates -> redesk-core; redesk-core -> redesk-secrets; platform-windows -> redesk-core (+ IronRDP native crates). Never core -> protocol.

CI jobs (`ci.yml`)
| Job | Runner | Steps |
|---|---|---|
| rust-win | windows-latest (Server SKU: build + unit only), windows-11-arm | fmt --check, clippy -D warnings, test --workspace <!-- Updated: Validation Session 1 - hosted Server = build/unit only --> |
| rust-portable | ubuntu-latest | build/test --workspace --exclude platform-windows |
| integration-linux | ubuntu-latest | `docker compose ... up --wait`; `cargo test` with `REDESK_TEST_SERVERS=1` |
| integration-win11 | self-hosted win11-lab (approved PRs) | `tools/ci/setup.d/*.ps1`; RDP NLA (vs lab WS2025/Win11), e2e + UI tests with `REDESK_TEST_WIN=1` <!-- RT#3 --> <!-- Updated: Validation Session 1 - Win11 client runner --> |
| supply-chain | ubuntu-latest | cargo-deny (licenses, bans/wrappers, advisories, sources), cargo-audit, cargo-vet |
| dotnet | windows-latest (x64, arm64 build) | build, test, format, vulnerable pkgs, nuget-license |
`fuzz.yml` (nightly, ubuntu): discovers `core/crates/*/fuzz` targets, 10 min each, uploads crashes.

## Related Code Files
Create (under `C:\Users\dev\workspace\redesk\`):
- `rust-toolchain.toml`, `README.md`, `LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE`, `CONTRIBUTING.md`, `SECURITY.md`, `.editorconfig`, `.gitignore`, `.gitattributes`
- `C:\Users\dev\workspace\redesk\.github\CODEOWNERS` <!-- RT#3 -->, `.github\workflows\ci.yml`, `.github\workflows\fuzz.yml`, `.github\pull_request_template.md`, `.github\dependabot.yml`
- `C:\Users\dev\workspace\redesk\core\Cargo.toml`, `core\deny.toml`, `core\supply-chain\{config.toml, audits.toml}` <!-- RT#12 -->, `core\rustfmt.toml`, `core\clippy.toml`, `core\.cargo\config.toml`
- `C:\Users\dev\workspace\redesk\core\crates\<each of 8 crates>\Cargo.toml` + `src\lib.rs`
- `C:\Users\dev\workspace\redesk\apps\windows\Redesk.sln`, `global.json`, `Directory.Build.props`, `Directory.Packages.props`
- `C:\Users\dev\workspace\redesk\apps\windows\src\Redesk.App\Redesk.App.csproj`, `App.xaml(.cs)`, `MainWindow.xaml(.cs)`, `app.manifest` (PerMonitorV2, supportedOS Win11 only) <!-- Updated: Validation Session 1 - Win11 only -->
- `C:\Users\dev\workspace\redesk\apps\windows\tests\Redesk.App.Tests\Redesk.App.Tests.csproj`
- `C:\Users\dev\workspace\redesk\apps\macos\README.md`
- `C:\Users\dev\workspace\redesk\tests\servers\compose.yml`, `tests\servers\{rdp,vnc,ssh}\{compose.yml,Dockerfile}`
- `C:\Users\dev\workspace\redesk\tools\ci\list-fuzz-targets.sh`, `C:\Users\dev\workspace\redesk\tools\ci\setup.d\10-enable-rdp-nla-test-user.ps1` (self-hosted runner) <!-- RT#3 -->
- `C:\Users\dev\workspace\redesk\docs\how-to\set-up-windows-test-lab.md` (moved from P03) <!-- RT#3 -->
- `C:\Users\dev\workspace\redesk\docs\reference\perf-reference-hardware.md` <!-- Updated: Validation Session 1 - perf HW specs -->
- `C:\Users\dev\workspace\redesk\docs\explanation\decisions\0007-code-signing-route.md` (Proposed; options + facts only) <!-- Updated: Validation Session 1 - signing route deferred -->
- `C:\Users\dev\workspace\redesk\docs\README.md`, `docs\reference\code-standards.md`, `docs\reference\codebase-summary.md`, `docs\explanation\architecture.md`, `docs\explanation\decisions\0001-rdp-engine-ironrdp.md`, `0002-ffi-uniffi-0-32.md` <!-- RT#1 -->, `0003-rendering-rust-d3d11-presenter.md`, `0004-secrets-credential-manager.md`, `0005-license-policy-clean-room.md`, `docs\how-to\build-from-source.md`, `docs\how-to\run-integration-tests.md`, `docs\project\overview-pdr.md`, `docs\project\roadmap.md`, `docs\project\changelog.md` (stub)

## Implementation Steps
1. `git init -b main`; `.gitignore`, `.gitattributes` (LF for .rs/.toml/.md, CRLF .sln, `*.rdp binary`).
2. Licenses: MIT + Apache-2.0; README dual-license clause; NOTICE.
3. CONTRIBUTING: clean-room rule, DCO, conventional commits, small PRs (<= ~400 changed lines guideline), file-size rule; PR template checklist. CODEOWNERS. <!-- RT#3 -->
4. `rust-toolchain.toml` exact stable >= 1.94; targets x86_64/aarch64-pc-windows-msvc, aarch64-apple-darwin.
5. `core/Cargo.toml`: members `crates/*`, `exclude = ["crates/*/fuzz"]`, shared `[workspace.dependencies]` (tokio, tracing, thiserror, serde, toml, uuid, **uniffi = "0.32"** exact patch pinned, windows 0.62, secrecy, zeroize); `[profile.release]` lto thin, codegen-units 1, panic unwind. <!-- RT#1 -->
6. `.cargo/config.toml`: `+crt-static` for windows-msvc.
7. `deny.toml`: licenses allowlist (+ aws-lc-rs expression via ADR 0005); copyleft denied; `bans.deny` HTTP clients with **wrappers = [ironrdp-mstsgu, sspi]** (crate-scoped); `sources.unknown-git = "deny"`, allow-git = org-owned forks only. <!-- RT#13 RT#12 -->
8. aws-lc-rs build proof job (x64 + arm64), records build time. <!-- RT#13 -->
9. cargo-vet init + imports; policy: unaudited new crate = review required by 2 CODEOWNERS. <!-- RT#12 -->
10. Crate skeletons (`#![forbid(unsafe_code)]` except redesk-ffi, platform-windows).
11. .NET skeleton (.NET 10 LTS; `WindowsPackageType=None`, `WindowsAppSDKSelfContained=true`, RIDs win-x64/win-arm64).
12. Test servers compose (RDP xrdp; VNC TigerVNC variants; SSH bastion + inner).
13. Lab: build VMs, certs (self-signed + internal CA), snapshots; register self-hosted runner on a dedicated Win11 Pro VM (ephemeral test user, least privilege, snapshot revert weekly); WS2025 VMs serve as RDP/RDG targets. <!-- RT#3 --> <!-- Updated: Validation Session 1 - Win11 runner -->
13b. Record team-laptop specs (CPU, GPU + driver, RAM, display res/refresh, OS build, power plan; mark which are x64/arm64) in `perf-reference-hardware.md`; state the arm64 gating rule. <!-- Updated: Validation Session 1 - perf HW -->
14. CI workflows; docs skeleton; ADRs 0001-0004 Proposed, 0005 Accepted.
15. Negative gate proof: throwaway branch adds a GPL crate (fails), adds `reqwest` in redesk-core (fails bans). Evidence in ADR 0005.
16. Collect official terms for SignPath Foundation, Azure Artifact Signing, OV cert into ADR 0007 (Proposed); put G-SIGN (due v0.1) on the roadmap. No application yet. <!-- RT#12 --> <!-- Updated: Validation Session 1 - signing deferred to G-SIGN -->

## Todo List
- [x] git init + base files + licenses + CODEOWNERS — no commit yet (first commit pending user approval); CODEOWNERS teams are `@redesk/*` placeholders
- [x] toolchain pin + workspace (uniffi 0.32.x) + 8 crate skeletons
- [x] deny.toml (crate-scoped HTTP wrappers) + cargo-audit + cargo-vet
- [ ] aws-lc-rs x64 + arm64 build proof — local proof done (x64 23 s, arm64 19 s, needs clang); CI job written, CI run pending (no remote)
- [x] .NET skeleton (x64+arm64 build) — solution is `Redesk.slnx` (deviation from `.sln`)
- [x] docker test servers — healthy locally in 67 s; ubuntu CI run pending (no remote)
- [ ] lab VMs + self-hosted Win11 runner smoke job — NOT DONE (human/infra task); setup script + how-to written <!-- Updated: Validation Session 1 - Win11 runner -->
- [ ] perf-reference-hardware.md (team laptops) — dev-01 recorded; other team laptops pending <!-- Updated: Validation Session 1 - perf HW -->
- [ ] ci.yml + fuzz.yml green — written, YAML-valid, NEVER RUN (no GitHub remote)
- [x] docs skeleton + ADR 0001-0005 — also ADR 0007 and ADR 0008 (MPL exception, user-approved 2026-11-28)
- [x] negative gate proof — reqwest-in-core (bans exit 2), GPL crate (licenses exit 4), WinHttp feature (bans fail), C# HttpClient (RS0030 build error)
- [x] signing options facts in ADR 0007 (decision at G-SIGN) <!-- Updated: Validation Session 1 - signing deferred -->

## Success Criteria
- CI green on windows-latest (x64 build/unit), windows-11-arm (or cross-compile fallback), ubuntu-latest; self-hosted Win11 runner smoke job green. <!-- Updated: Validation Session 1 - Win11 runner -->
- Negative tests: GPL crate PR and `reqwest`-in-core PR both fail CI.
- aws-lc-rs builds on x64 + arm64 MSVC (or documented ring-upstream path).
- `docker compose ... up --wait` healthy < 3 min on ubuntu CI.
- Lab doc lists VMs, snapshots, cert setup; G2a can start W2 with zero lab work.
- ADR 0007 lists the 3 signing options with verified terms; G-SIGN on roadmap. <!-- Updated: Validation Session 1 - signing deferred -->
- `perf-reference-hardware.md` complete before P02 starts. <!-- Updated: Validation Session 1 - perf HW -->

## Risk Assessment
| Risk | L | I | Mitigation |
|---|---|---|---|
| windows-11-arm runner unavailable/flaky | M | M | Cross-compile aarch64; arm64 tests on device weekly |
| aws-lc-rs arm64 build friction (cmake/NASM) | M | M | Prove now; fallback upstream `rustls-ring` for mstsgu <!-- RT#13 --> |
| Self-hosted runner abuse via PRs | M | H | Approved-PR-only, no secrets on runner, snapshot revert <!-- RT#3 --> |
| Lab build overruns W1 | M | M | Win11 + WS2025 RDSH first; RDG can finish in W2 (only needed for G2b) |
| Signing approval lead time blocks v1.0 | M | H | G-SIGN gate at v0.1 (~W14) leaves >= 8 wk lead time; 3 options kept open <!-- RT#12 --> <!-- Updated: Validation Session 1 - G-SIGN --> |

## Security Considerations
- Actions pinned by SHA; dependabot; no secrets exposed to fork PRs (`pull_request`, not `pull_request_target`).
- SECURITY.md: private disclosure address, 90-day policy.
- Test keys/passwords in `tests/servers` are test-only and clearly labeled.
- License gate + cargo-vet = clean-room and supply-chain enforcement for Rust; NuGet license check for C#.

## Next Steps
- P02 (E1) and P03 (E2) in W2; P04 (E3) starts W2.

## Progress — 2026-11-30
- Done: git init on `main` (no commits yet); base files, MIT + Apache-2.0, NOTICE, CONTRIBUTING (clean room, DCO), SECURITY, CODEOWNERS (placeholder `@redesk/*`), PR template, dependabot.
- Done: `rust-toolchain.toml` pins 1.99.0; workspace with 8 crates; uniffi `=0.32.2` pinned; `deny.toml` crate-scoped HTTP wrappers; cargo-audit + cargo-vet pass locally.
- Done: .NET 10 skeleton (WinUI 3, WindowsAppSDK 2.7.0, unpackaged self-contained) builds x64 + ARM64; Microsoft Testing Platform runner.
- Done: negative gate proof (reqwest-in-core, GPL crate, WinHttp feature, C# HttpClient) all fail as intended; ADRs 0001-0005, 0007, 0008 written.
- Partial: aws-lc-rs x64/arm64 build proof local only; ci.yml + fuzz.yml never run (no GitHub remote); docker servers healthy locally only.
- Partial: perf-reference-hardware.md has dev-01 only.
- Not done (human/infra): lab VMs + self-hosted Win11 runner (setup script + how-to written). Owner: E3. Unblock: provision Win11 Pro VM, register runner, run smoke job.
- Deviations: `Redesk.slnx` instead of `.sln`; ADR 0008 (MPL exception for 6 uniffi crates) added, user-approved 2026-11-28.
- Pending: first commit (user approval); GitHub remote + branch protection; CI first run to convert partials to done.
- Review: [code review 261130-1944](../reports/code-reviewer-261130-1944-phase-01-02-review.md).
