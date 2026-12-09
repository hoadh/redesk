# Roadmap

**Type:** Project. **Snapshot:** 2026-12-02 (P07 status added; dates unchanged). Week numbers are raw weeks; buffered weeks add 25 % (W22 for v1.0).

## Status (2026-12-02)

| Phase | Status | Evidence |
|---|---|---|
| P01 repo, toolchain, CI, license gate, docs | Partly done. Repo, CI, license gate, and ADRs exist. Win11 lab not built. | [Lab how-to](../how-to/set-up-windows-test-lab.md) (marked not built) |
| P02 FFI and render spike, **G1** | **Passed** (2026-11-28, criteria 1-5). Storm re-run 2026-11-30. | [ADR 0002](../explanation/decisions/0002-ffi-uniffi-0-32.md) |
| P03 IronRDP spike, **G2a** | **PENDING-LAB.** No FAIL on xrdp. 7 rows wait for a Windows lab. | [ADR 0001](../explanation/decisions/0001-rdp-engine-ironrdp.md), G2a report |
| P04 core domain and FFI | **Completed 2026-12-10.** Core and FFI done, tests green, docs done 2026-12-01. Session traits stable after P07. | [Threat model](../explanation/threat-model.md), [FFI API](../reference/ffi-api.md), [connector contract](../reference/connector-contract.md) |
| P05 Windows platform and session host | **Implemented (code, 2026-12-01). Hardware verification pending.** Self-tests and WARP tests green. Review High/Medium items fixed. Open: full-frame 4K30 on-time not reproducible >= 99 % on the busy dev iGPU (re-measure on laptops), LL hook foreground rule (R12), live checks (grab, Alt+Tab, cursor hiding, real TDR, IME). See [threat model](../explanation/threat-model.md#5-residual-risks-and-open-questions). | [Architecture](../explanation/architecture.md#windows-platform-layer-p05), [self-tests](../how-to/run-self-tests.md), `plans/reports/*-261201-1645-p05-*.md` |
| P07 VNC client | **Implemented (code and tests, 2026-12-02).** Golden frames, live auth matrix against TigerVNC, resize, fuzz harness and corpora, and bench are done (green in the implementer and tester reports, 2026-12-02). Idle CPU (gate 2) measured 2026-12-10 on the dev laptop: 0.001 % process CPU. Open: de-DE and fr-FR keyboard matrix on a real remote (deferred), gate 2 on team laptops. See [VNC session, known limits](../explanation/vnc-session.md#known-limits). | [VNC session](../explanation/vnc-session.md), [run VNC integration tests](../how-to/run-vnc-integration-tests.md), [threat model 3.9](../explanation/threat-model.md#39-vnc-protocol-p07) |
| P06, P08 to P12 | Not started. | - |

Gate status: G1 passed. G2a pending lab. G2b and G-SIGN not started.

## Milestones

| Milestone | Scope | Date (raw / buffered) | Signing |
|---|---|---|---|
| v0.1 preview | Phases 06, 07, 08 MVP; thin Phase 10 slice; Phase 12 part A | W11 / W14 | Unsigned; SmartScreen warning in notes; minisign SHA256SUMS; no updater |
| 0.x increments | Each merged Phase 09 feature | per feature | Unsigned preview zips |
| v1.0 | Phases 09, 10 (rest), 12 part B | W17 / W22 | Signed (route from G-SIGN) |

## Phase plan

| Weeks (raw) | E1 Windows/UI | E2 RDP | E3 VNC/SSH/infra |
|---|---|---|---|
| W1 | 01 repo/CI, perf-HW specs | 01 deny, ADRs, docs | 01 lab, self-hosted Win11 runner |
| W2 | 02 G1 | 03 G2a | russh spike (2 d), 04 |
| W3-W4 | 05 | 04 (W3), 06 (W4) | 04, 11 check (W4) |
| W5-W6 | 05 | 06 | 07 |
| W7-W8 | 08 terminal | 06 | 07 |
| W9 | 08 terminal | 12A preview pipeline | 08 SSH/tunnels |
| W10-W11 | 10 thin slice | 09-A G2b + gateway | 08 tunnels + e2e |
| W12-W13 | 10 rest | 09-A reconnect, audio; 10 trust page | 09-B HW H.264, multimon |
| W14-W15 | 10 rest | 09-B file clipboard, drive | 09-B multimon; 10 .remmina import; 11 audit |
| W16-W17 | 12B update/installer | 12B signing/release | release matrix + hardening |

Source: [plan.md](../../plans/261127-1912-redesk-windows-client/plan.md). Phase files hold the detail.

## Gates

| Gate | When | Pass condition | Fail action |
|---|---|---|---|
| G1 | W2 (Phase 02) | C# callbacks, async, exception, Rust panic contained; 1080p60 present >= 99 % | C ABI + csbindgen and/or C# swapchain (+1.5-2 wk / +1 wk) |
| G2a | W2 (Phase 03) | RDP MVP must-haves, dependency tree, SW H.264 baseline | Upstream PR first; > 4 wk -> cut list or user |
| G2b | Start of each Phase 09 feature | 1-2 d check per feature | Same as G2a |
| G-SIGN | By v0.1 (W11 / W14) | Signing route chosen, legal entity named, application submitted | Escalate; v1.0 at risk |
| Perf gates 1-4 | Per phase | See [perf reference](../reference/perf-reference-hardware.md) | Re-baseline only with user decision. 2026-12-10: gate 2 measures redesk process CPU instead of system total (threshold unchanged, 1 %); reason: the system total includes other processes and a local test server. |

## Cut list

Cut from the top first. Reviewed at G2a, v0.1, and W14.

1. Drive redirection
2. File clipboard
3. Tab tear-off
4. `.remmina` import
5. VNC X509 and Extended Clipboard (both built in P07; the cut stays available if the v0.1 review needs it)
6. SFTP
7. Multi-monitor fullscreen (protected; cut last)

## Open items

| # | Item | Due |
|---|---|---|
| 1 | Signing route, legal entity, GitHub org | G-SIGN (by v0.1) |
| 2 | minisign release-key custody (holder, backups) | W9 |
| 3 | Self-hosted Win11 runner host location and PR policy | Phase 01 (W1) |
| 4 | Lab build (see [lab how-to](../how-to/set-up-windows-test-lab.md)) | Phase 01 |

## Related

[Overview and PDR](./overview-pdr.md), [ADR 0007](../explanation/decisions/0007-code-signing-route.md), [changelog](./changelog.md)
