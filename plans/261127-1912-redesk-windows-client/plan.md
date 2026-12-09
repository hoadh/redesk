---
title: "redesk v1: native Windows remote client (RDP/VNC/SSH)"
description: "Clean-room MIT OR Apache-2.0 multi-protocol remote client: Rust core + WinUI 3 shell, core reusable for later macOS fork."
status: in-progress
priority: P1
branch: main
tags: [feature, infra, rdp, vnc, ssh, windows, rust, winui3, security, critical]
blockedBy: []
blocks: []
created: 2026-11-27
---

# redesk v1: Windows 11 client

## Overview
Rust cargo workspace `core/` (IronRDP, own RFB crate, russh, alacritty_terminal) behind one uniffi seam (uniffi 0.32.x + uniffi-bindgen-cs v0.12.0+v0.32.0) <!-- RT#1 -->. WinUI 3 C# shell in `apps/windows/`. **Windows 11 only.** <!-- Updated: Validation Session 1 - Win11 only --> Windows-only code lives in `platform-windows`. Scope mode HOLD. Inputs: [Remmina RE](../reports/rea-261127-1858-remmina-reverse-engineering.md), [protocol libs](./research/researcher-01-protocol-libraries.md), [UI/FFI/packaging](./research/researcher-02-windows-ui-ffi-packaging.md), [verification addendum (authoritative, corrected)](./research/verification-addendum.md), [red-team adjudication](./reports/red-team-261127-1953-adjudication.md).

## Phases
| Phase | Name | Status |
|-------|------|--------|
| 01 | [Repo, Toolchain, CI, License Gate, Docs, Lab](./phase-01-repo-toolchain-ci-license-docs.md) | In Progress (local proof done; CI runs, lab, perf-HW pending) |
| 02 | [FFI + Render Spike (Gate G1)](./phase-02-ffi-render-spike-gate-g1.md) | In Progress (G1 crit 1-5 pass dev-01; 5-min laptop runs pending) |
| 03 | [IronRDP MVP Capability Spike (Gate G2a)](./phase-03-ironrdp-capability-spike-gate-g2.md) | In Progress (PENDING-LAB; leaning GO-with-fixes; 7/13 rows BLOCKED-LAB) |
| 04 | [Core Domain + FFI API](./phase-04-core-domain-ffi-contract.md) | Completed 2026-12-10 (traits stable; contract in docs/reference/connector-contract.md) |
| 05 | [Windows Platform Foundations + Session Host](./phase-05-windows-platform-session-host.md) | In Progress (implementation done; hardware/lab verification pending) |
| 06 | [RDP MVP](./phase-06-rdp-mvp.md) | Pending |
| 07 | [VNC Client](./phase-07-vnc-client.md) | In Progress (code, tests, review done; LIVE: de-DE/fr-FR matrix (deferred), RealVNC (skipped); fuzz done 2026-12-03; macOS pass + idle CPU 0.001 % + TigerVNC clipboard 2026-12-10; Mac clipboard = server limit) |
| 08 | [SSH Terminal + Tunnels](./phase-08-ssh-terminal-tunnels.md) | Pending |
| 09 | [RDP Advanced (G2b per track)](./phase-09-rdp-advanced.md) | Pending |
| 10 | [Windows UX Shell](./phase-10-windows-ux-shell.md) | Pending |
| 11 | [macOS-Readiness Check](./phase-11-macos-readiness-gate.md) | Pending |
| 12 | [Packaging, Signing, Update, Release](./phase-12-packaging-signing-release.md) | Pending |

_Progress 2026-11-30: P01 + P02 In Progress. P01 local proof done; CI never run (no remote), lab + runner NOT DONE, perf-HW partial. P02 G1 crit 1-5 PASS on dev-01; crit 6 5-min runs on each x64 laptop pending, gate G1 not closed. Review: [reports/code-reviewer-261130-1944-phase-01-02-review.md](./reports/code-reviewer-261130-1944-phase-01-02-review.md)._

_Progress 2026-12-01: CI green on main (repo public; Q4/Q5 resolved). P03 In Progress: G2a PENDING-LAB, xrdp evidence only (PASS 1, 9, 10; PARTIAL 3, 12; BLOCKED-LAB 2, 4-8, 11, 13). Row-12 deny/audit/ADR 0005 fixes deferred to P06. P04 In Progress: core + FFI + C# tests done, Rust 214 x8 green, 2 review rounds 0 critical; threat-model + schema-registry docs not on disk, trait stabilization after P07. Reports: [G2a](./reports/g2a-ironrdp-capability-results.md), [P04 domain review](../reports/code-reviewer-261201-1030-p04-domain-secrets-trust-review.md), [P04 session/FFI review](../reports/code-reviewer-261201-1030-p04-session-events-ffi-review.md), [tester P03+P04](../reports/tester-261201-1030-p03-p04-test-report.md)._

_Progress 2026-12-02 (P07): code, tests, review done. Lead verification: `cargo test --all-features` 529 pass / 0 fail / 26 ignored; live tigervnc 17/17, golden 4/4; clippy/fmt/deny/audit/vet pass; dotnet 112/112. Core carry-over: lazy credentials (resolves credentials-after-trust), TCP keepalive (all protocols), reopen, message-key overrides. Status In Progress, not Completed: LIVE = fuzz nightly, idle CPU, de-DE/fr-FR matrix, RealVNC/macOS. P04 trait stabilization now unblocked. Report: [P07 phase](./phase-07-vnc-client.md#progress--2026-12-02)._

_Progress 2026-12-01 (P05): implementation done (presenter, input, clipboard, monitors, SystemEvents, panic containment, C# SessionView/PromptDialog/DevQuickConnect). Status In Progress, not Completed: open LIVE items = 4K30 on team laptops, 5-min 1080p60, real TDR, arm64 hardware, grab-by-eye, JP/IME key matrix, KLID hardware, input p95. Q6 resolved. Reviews 0 critical, High/Medium fixed. Report: [P05 phase](./phase-05-windows-platform-session-host.md#progress--2026-12-01)._

## Milestones <!-- RT#2 -->
- **v0.1 preview**: 06 + 07 + 08 MVP + thin 10 slice + P12 part A. Portable zip, **unsigned** (SmartScreen warning documented in release notes), minisign-signed SHA256SUMS, no updater. W11 raw / **W14 buffered**. <!-- Updated: Validation Session 1 - unsigned previews -->
- **0.x increments**: each merged P09 feature ships as an unsigned preview zip. **v1.0**: 09 + 10 + 12 part B, signed. W17 raw / **W22 buffered**. <!-- Updated: Validation Session 1 - Entra/AVD removed, schedule rebalanced -->

## Dependencies
- 01 (lab + perf-HW specs) -> {02 || 03, 04}; 02 -> 05; russh 2-day spike in W2; traits provisional until 07 lands
- {03 G2a GO, 04, 05} -> 06 -> 09 (each 09 feature starts with its own G2b check)
- {04, 05} -> {07 || 08}; 08 tunnel e2e waits 06 + 07 (07 landed 2026-12-02)
- {06, 07, 08, 10-thin, 12A} -> **v0.1 preview**; **signing gate G-SIGN due at v0.1**
- v0.1 -> {09, 10-rest}; 10 multimon fullscreen waits 09 multimon API
- {09, 10, G-SIGN} -> 12B -> **v1.0**; 04 -> 11 portability check (required CI, not a v1.0 dependency); Swift smoke non-blocking
- Stretch (only from unused buffer, after cut-list items safe): **RAIL first**, then SFTP <!-- Updated: Validation Session 1 - stretch priority RAIL > SFTP -->

## Staffed schedule (3 engineers, raw weeks; never > 3 concurrent) <!-- RT#3 --> <!-- Updated: Validation Session 1 - rebalanced after Entra/AVD removal -->
| Weeks | E1 (Windows/UI) | E2 (RDP) | E3 (VNC/SSH/infra) |
|---|---|---|---|
| W1 | P01 repo/CI, perf-HW specs | P01 deny/ADRs/docs | P01 lab + self-hosted Win11 runner |
| W2 | P02 G1 | P03 G2a | russh spike (2 d), P04 |
| W3-W4 | P05 | P04 (W3), P06 (W4) | P04, P11 check (W4) |
| W5-W6 | P05 | P06 | P07 |
| W7-W8 | P08 terminal | P06 | P07 |
| W9 | P08 terminal | P12A preview pipeline | P08 SSH/tunnels |
| W10-W11 | P10 thin slice | P09-A G2b + gateway | P08 SSH/tunnels + tunnel e2e |
| W12-W13 | P10 rest | P09-A reconnect, audio; P10 trust page | P09-B HW H.264, multimon |
| W14-W15 | P10 rest | P09-B file clipboard, drive | P09-B multimon; P10 .remmina import; P11 audit |
| W16-W17 | P12B update/installer | P12B signing/release | release matrix + hardening |
Raw 17 wk = 51 eng-wk (~11.8 eng-mo). +25% buffer -> **W22 (21.25 wk, ~5.1 months, ~14.7 eng-mo)**. Freed Entra/AVD capacity (~3.5 eng-wk) removed from the timeline, not padded.

## Gates
- G1 (02, W2): C# callbacks + async + listener exception + Rust panic -> no crash; 1080p60 present. Fail -> C ABI + csbindgen and/or C# swapchain over Rust shared texture.
- G2a (03, W2): RDP MVP must-haves + dependency tree + SW H.264 baseline. G2b: 1-2 d check at the start of each P09 feature. Gap -> upstream PR first (org-owned SHA-pinned fork); > 4 wk -> cut list or user. No FreeRDP.
- **G-SIGN (due v0.1, W11 raw / W14 buffered)**: signing route chosen (SignPath / Azure Artifact Signing / OV), legal entity named, application submitted. Missing -> escalate (v1.0 at risk). <!-- Updated: Validation Session 1 - signing decision gate -->

## Cut list (cut from top first; reviewed at G2a, v0.1, W14) <!-- RT#4 --> <!-- Updated: Validation Session 1 - new order, multimon protected -->
1 drive redirection, 2 file clipboard, 3 tab tear-off, 4 .remmina import, 5 VNC X509 + Extended Clipboard, 6 SFTP, 7 multimon fullscreen (**protected, cut last**).

## Cross-cutting rules
- Process: small PRs + CODEOWNERS; traits grow by rule of two, stabilize after VNC lands. <!-- RT#3 -->
- Compat: Win11 only (min 10.0.22000). Additive schema w/ unknown-field round-trip; batch migration via temp-dir swap; importers untrusted until reviewed; dll hash checked at startup. <!-- RT#15 RT#5 RT#6 -->
- Security: no secrets on disk/logs; Credential Manager `CRED_PERSIST_LOCAL_MACHINE` (never roams) <!-- Updated: Validation Session 1 - CredMan local machine -->; zero telemetry (crate-scoped HTTP allowlist: ironrdp-mstsgu, sspi, updater); update check OFF by default + consent; previews: minisign = integrity anchor; Authenticode pinned-publisher enforced from v1.0; strict pin/host-key + downgrade blocking; fuzzed parsers. <!-- RT#6 RT#9 RT#13 -->
- Perf: 4 gating numbers (1080p60 present, idle CPU, H.264 CPU, terminal throughput) measured on the team laptops in `docs/reference/perf-reference-hardware.md`. Arm64 gating only if a team laptop is arm64, else arm64 = build + smoke. <!-- RT#14 --> <!-- Updated: Validation Session 1 - perf HW = team laptops -->
- Tests: real servers, no protocol mocks. Docker servers on Linux CI. Hosted Windows Server runners = build + unit only. Client e2e/UI on Win11 (self-hosted Win11 lab runner, windows-11-arm). GPL servers = test fixtures only.
- Rollback: revert per PR; risky features behind per-profile toggles.

## NOT in scope v1
SPICE, X2Go, WWW, EXEC, NX/XDMCP, plugins, server/listen mode, VNC repeater, mobile, Linux, macOS (later fork), Windows 10, MSIX/Store/winget (later), smartcard/printer/USB/serial redirection, SSH X11 + remote (-R) fwd, ssh_config import, PPK, session recording, kiosk, tray, cloud sync, chat, .rdp export, URI/file handlers, Apple ARD/RA2, out-of-process decoder, telemetry (never). **Entra ID + AVD -> v1.1** (no seam designed now, YAGNI). Stretch: RAIL, then SFTP; audio-in -> v1.1. <!-- Updated: Validation Session 1 - Entra/AVD v1.1, Win10 out -->

## Red Team Review
### Session — 2026-11-27
**Findings:** 15 (15 accepted, 0 rejected; sub-items rejected: SC-7 partial, SC-8, SEC-8 out-of-process decoder)
**Severity breakdown:** 8 Critical, 7 High
| # | Finding | Severity | Disposition | Applied To |
|---|---|---|---|---|
| 1 | uniffi pin wrong (0.28.3 -> 0.32.x / cs v0.12.0+v0.32.0) | Critical | Accepted | plan, P01, P02, P04, P11 |
| 2 | No user-testable build until ~month 5 | Critical | Accepted (v0.1 preview) | plan, P10, P12 |
| 3 | Effort/staffing inconsistent; gates oversized; process overhead | Critical | Accepted | plan, P01-P05, P08, P11 |
| 4 | P09 overloaded; Entra/AVD not workable now | High | Accepted (cut list; later deferred in Validation 1) | plan, P03, P09, P10 |
| 5 | Phishing via imported .rdp / AVD feed | Critical | Accepted | P06, P09, P10 |
| 6 | Update integrity, live-session updates, dll/bindings drift | Critical | Accepted | P02, P12 |
| 7 | Panic/exception containment gaps; logging hygiene | Critical | Accepted | P02, P04, P05 |
| 8 | Event drain blocks session I/O when minimized/locked | Critical | Accepted | P02, P04 |
| 9 | Downgrade, trust ordering, gateway pre-consent, unbound secrets | High | Accepted | P03, P04, P06, P07, P08, P09 |
| 10 | Clipboard leaks to background sessions; filenames; IStream lifetime | High | Accepted | P05, P09 |
| 11 | Terminal injection vectors; PtyWrite; render lock; reconnect prompts | High | Accepted | P08 |
| 12 | Build+sign same job; caches; forks; SignPath unverified | High | Accepted | P01, P12 |
| 13 | mstsgu needs hyper/aws-lc-rs/sspi(reqwest) vs HTTP ban + ring | High | Accepted | P01, P03 |
| 14 | H.264 is SW decode; perf targets unmeasurable; decoder surface | High | Accepted (partial; OOP decoder rejected) | P02, P03, P05, P06, P09 |
| 15 | Lifecycle/concurrency races, multi-instance, prompts, schema trap | High | Accepted | P02, P04, P05, P08, P10, P12 |

## Validation Log
### Session 1 — 2026-11-27
| # | Question | Decision | Impact |
|---|---|---|---|
| 1 | Team size | 3 engineers, E1/E2/E3 kept | Schedule structure unchanged |
| 2 | Entra/AVD | Defer to v1.1 now | Removed from P03/P09/FFI; v1.0 W23 -> W22 buffered |
| 3 | Min OS | Windows 11 only | CI/test matrix Win11; self-hosted runner = Win11 VM |
| 4 | CredMan persistence | `CRED_PERSIST_LOCAL_MACHINE` | P04 secrets + ADR 0004 |
| 5 | Cut order | drive, file clip, tear-off, .remmina, VNC X509+ExtClip, SFTP, multimon (protected) | plan, P07-P10 |
| 6 | Stretch priority | RAIL first (own G2b, seamless windows + taskbar), then SFTP | P09 stretch track, P08 |
| 7 | Signing | Unsigned previews; route decided by G-SIGN at v0.1; minisign anchor for previews, Authenticode from v1.0 | P01, P12 |
| 8 | Perf hardware | Team laptops, specs recorded in P01 | P01, P02, gating numbers |
Propagated to: plan.md, P01, P02, P03, P04, P05, P06, P07, P08, P09, P10, P11 (audit week), P12.

## Unresolved questions
1. Signing route + legal entity (+ GitHub org): decide at **G-SIGN, by v0.1** (W11 raw / W14 buffered). <!-- Updated: Validation Session 1 -->
2. minisign release-key custody (holder, backups). Needed by **W9** (preview SHA256SUMS signed). <!-- RT#6 -->
3. Self-hosted Win11 runner: host location + PR policy (maintainer-approved only). <!-- RT#3 -->
4. ~~GitHub remote not created~~ RESOLVED 2026-12-01: repo https://github.com/hoadh/redesk (public); CI green on main.
5. ~~First commit: awaiting user approval~~ RESOLVED 2026-12-01: committed, CI green on main.
6. ~~P02 self-test silent exit~~ RESOLVED 2026-12-01: cause = GUI-subsystem exe returns immediately under PowerShell `&`. Fix = docs use `Start-Process -Wait`. Not an app bug. (2026-11-30)
12. Who re-measures 4K30 >= 99% on team laptops? dev-01 bimodal 85-100% (shared iGPU). Proposed owner E1; needs user assignment. (2026-12-01)
13. Is any team laptop arm64? Decides arm64 hardening run on hardware vs `windows-11-arm` smoke only (P05 LIVE). Owner: E3 + user. (2026-12-01)
14. Hostile-server remote size: per-axis 8192 only. Add total-pixel cap? Policy decision for P06/P07. Owner: user. (2026-12-01)
15. Out-of-process crash dumper: adopt before v0.1 or keep opt-in? Owner: E1, decide by P12. (2026-12-01)
7. G2a decision: on xrdp evidence alone, or only after the Win11/WS2025 lab run? Rule says all 12 M rows PASS, so lab run is needed for GO. Owner: E2 + user. (2026-12-01)
8. Default for X.224 `mstshash` cookie (username sent in clear before trust): recommend empty for untrusted/tunneled hosts. Owner: user (product). (2026-12-01)
9. Is RD Gateway (`ironrdp-mstsgu`) a hard v1 requirement? If not, feature-gate it (drops ~43 HTTP crates from must-have tree). Owner: user. (2026-12-01)
10. Who runs the row-11 H.264 laptop baseline and the 10-min minimized storm (P04)? Owner unassigned. (2026-12-01)
11. Win11 lab CI job on every push to main blocks runs until a self-hosted runner exists. Gate it behind a repo variable? Owner: E3. (2026-12-01)
16. ~~Credentials after trust (P06/P07)~~ RESOLVED 2026-12-02: core `CredentialSource` is lazy; `resolve()` runs only after the trust check and only when the security type sends a secret. Trust prompt precedes credentials prompt.
17. ~~First green nightly `fuzz.yml` run not recorded.~~ **Resolved 2026-12-03:** [run 47032649407](https://github.com/hoadh/redesk/actions/runs/47032649407), 7 targets x 10 min, 39.3M execs, 0 crashes. The job had never run a target before (unpublished nightly pin; non-executable lister passed green on an empty list); fixed in `6b38dac`, `77389f9`.
18. ~~VNC idle-CPU harness (gating #2) does not exist.~~ **Resolved 2026-12-10:** `tools/perf/measure-idle-cpu.ps1` (process CPU / wall / logical CPUs, plus system total). VNC idle on the dev laptop: 0.001 %. Gate 2 says "total system CPU"; with a local test server that number includes the server. **Decided 2026-12-10 (user):** gate 2 uses redesk process CPU; system total recorded for information only. Definition updated in `docs/reference/perf-reference-hardware.md`.
19. VNC known limits N2 (per-step deadline) and N5 (trust-memory write failure only logged): accept and document, or fix? Owner: E3, decide before v0.1. (2026-12-02)
20. ~~`jpeg-encoder` (dev-dep) IJG term.~~ **Resolved 2026-12-02:** `cargo deny` does not see it (dev-dependencies are outside its graph; `cargo deny list` has no `jpeg-encoder`). Test-only JPEG generator, never built into the app. IJG is a permissive attribution license. No `deny.toml` change. Revisit only if dev-deps are ever added to the deny graph.
