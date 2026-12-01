# Phase 03: IronRDP MVP Capability Spike (Gate G2a)

## Context Links
- [plan.md](./plan.md)
- [verification-addendum.md](./research/verification-addendum.md) (AUTHORITATIVE: crate inventory; mstsgu deps; egfx-native = SW decode)
- [researcher-01 §2](./research/researcher-01-protocol-libraries.md)
- [Remmina RE §5.1](../reports/rea-261127-1858-remmina-reverse-engineering.md)
- [red-team adjudication](./reports/red-team-261127-1953-adjudication.md) rows 3, 4, 9, 13, 14
- Lab: `C:\Users\dev\workspace\redesk\docs\how-to\set-up-windows-test-lab.md` (pre-built in P01)

## Overview
- Priority: P1 (gate)
- Status: In Progress (PENDING-LAB; leaning GO-with-fixes, not GO)
- Effort: ~1 wk (W2), E2. Lab already built in P01. Parallel with P02. <!-- RT#3 -->
- Scope = **G2a only**: RDP MVP must-haves + dependency reality + SW H.264 CPU baseline + security-ordering feasibility. Advanced capabilities (gateway, reconnect, multimon, HW H.264, file clipboard, drive, RAIL stretch) move to **G2b**, a just-in-time 1-2 day check at the start of each P09 feature. <!-- RT#3 --> <!-- Updated: Validation Session 1 - Entra/AVD removed (v1.1) -->
- Output: G2a GO/NO-GO, dependency report, ADR 0001 Accepted. <!-- Updated: Validation Session 1 - no Entra/AVD decision needed -->

## Key Insights
- Async trust check must run after TLS and before CredSSP (rustls verifiers are sync). Order inside the decision: **pin checked first, then chain** (a pinned host never falls through to CA trust; changed pin blocks even if the CA is valid). <!-- RT#9 -->
- Downgrade blocking needs connector control: NLA profiles must request only `HYBRID | HYBRID_EX` (no TLS-only/standard RDP fallback). Verify the IronRDP connector exposes requested protocols, so the server can't negotiate us down. <!-- RT#9 -->
- TLS server name + CredSSP SPN must be the real target host when tunneled. Verify a server name separate from the socket.
- `ironrdp-mstsgu` pulls hyper + hyper-util + sspi(network_client -> reqwest) and forces aws-lc-rs. Run `cargo tree -e features` on the **must-have crate set + mstsgu** before the P01 deny policy hardens, and confirm the crate-scoped wrapper allowlist. <!-- RT#13 -->
- `egfx-native` = `CLSID_MSH264DecoderMFT` without a D3D manager = **software** decode + CPU NV12->RGBA. G2a measures that baseline. HW decode is a separate budgeted P09 item. <!-- RT#14 -->
- Entra ID + AVD are deferred to v1.1 (user decision). Not tested here; no seam designed (YAGNI). <!-- Updated: Validation Session 1 - Entra/AVD v1.1 -->
- Baseline numbers (row 11) are taken on the team laptops in `docs/reference/perf-reference-hardware.md`. <!-- Updated: Validation Session 1 - perf HW -->
- xrdp has no NLA. NLA proven from a Win11 client (self-hosted Win11 lab runner) against lab WS2025/Win11 servers. <!-- RT#3 --> <!-- Updated: Validation Session 1 - Win11-only client -->

## Requirements
G2a capability matrix (all M = must for MVP)
| # | Capability | Servers |
|---|---|---|
| 1 | TCP+TLS, cert capture, async trust hook before CredSSP, pin-before-chain order <!-- RT#9 --> | Win11, WS2025, xrdp |
| 2 | NLA/CredSSP NTLM (user, DOMAIN\user, UPN); requested protocols HYBRID/HYBRID_EX only, server downgrade rejected <!-- RT#9 --> | Win11, WS2025 |
| 3 | Graphics: bitmap, RFX, GFX non-AVC -> framebuffer + dirty rects | all |
| 4 | Fast-path input: scancode, unicode, mouse incl. X1/X2/wheel/hwheel | Win11 |
| 5 | Display Control dynres | Win11, WS2025 |
| 6 | cliprdr text both ways (Windows backend threading needs noted) | Win11 |
| 7 | Pointer shapes | Win11 |
| 8 | Licensing PDUs on RDSH: no crash | WS2025 RDSH |
| 9 | ironrdp-rdpfile parses mstsc UTF-16LE BOM .rdp | fixtures |
| 10 | Server name != socket addr (tunnel simulation via TCP relay) | Win11 |
| 11 | SW H.264 baseline: egfx-native AVC420 1080p video, CPU % + ms/frame, decode on dedicated thread (not Tokio worker) <!-- RT#14 --> | Win11 |
| 12 | `cargo tree -e features` report for must-have set + mstsgu; allowlist + crypto provider confirmed <!-- RT#13 --> | n/a |
| 13 | Kerberos via sspi-rs (S, record only) | WS2025 domain |
G2b (P09, just-in-time, recorded per feature): gateway (incl. two-pass TLS probe feasibility), auto-reconnect ARC, multimon layout, HW H.264, image/file clipboard, drive redirection, rdpsnd audio; stretch RAIL (own G2b: rail channel orders, window/icon/z-order events, sysparams). <!-- RT#3 --> <!-- Updated: Validation Session 1 - Entra/AVD removed; RAIL stretch G2b -->

## Architecture
```
spikes/ironrdp-capability/ (standalone cargo project, own Cargo.lock)
  src/main.rs           CLI: --server --user --check <id|all>
  src/checks/<id>_*.rs  one file per capability -> CheckResult{status, evidence, notes}
  src/report.rs         markdown table + PNG framebuffer dumps
```
Go/no-go
- All 12 M rows PASS -> GO.
- FAIL/PARTIAL -> upstream issue in 2 days; fix <= 2 wk -> upstream PR + org-owned SHA-pinned fork via `[patch]` (reviewed, allowed in deny sources by ADR); > 4 wk -> escalate to user. No FreeRDP. <!-- RT#12 -->

## Related Code Files
Create:
- `C:\Users\dev\workspace\redesk\spikes\ironrdp-capability\{Cargo.toml, src\main.rs, src\report.rs, src\checks\*.rs, README.md}`
- `C:\Users\dev\workspace\redesk\plans\261127-1912-redesk-windows-client\reports\g2a-ironrdp-capability-results.md` (matrix, deps report, SW H.264 baseline, decisions) <!-- RT#3 -->
Modify:
- `C:\Users\dev\workspace\redesk\docs\explanation\decisions\0001-rdp-engine-ironrdp.md`
- `C:\Users\dev\workspace\redesk\core\deny.toml` (confirm/adjust HTTP wrapper allowlist + crypto provider) <!-- RT#13 -->
- `C:\Users\dev\workspace\redesk\docs\explanation\decisions\0005-license-policy-clean-room.md` (aws-lc-rs decision) <!-- RT#13 -->
Delete (after P06 merges): `C:\Users\dev\workspace\redesk\spikes\ironrdp-capability\`

## Implementation Steps
1. Harness skeleton: IronRDP crates pinned exact, tracing to file, PNG dumps.
2. Dependency report (row 12) first, day 1: feeds deny.toml before other PRs pile up. <!-- RT#13 -->
3. Rows 1-2, 10: trust ordering + downgrade rejection (force server to offer TLS-only -> client aborts); confirm no CredSSP token before decision.
4. Rows 3-7: render/input/resize/clipboard/pointer.
5. Rows 8-9, 13.
6. Row 11: SW H.264 baseline on the x64 team laptops (arm64 only if a team laptop is arm64); decoder on dedicated thread. <!-- RT#14 --> <!-- Updated: Validation Session 1 - perf HW -->
7. Results report, upstream issues, ADR 0001 update, G2a review. <!-- Updated: Validation Session 1 - Entra/AVD decision removed -->

## Todo List
- [x] harness + report generator
- [ ] dependency tree report + allowlist/crypto confirmed (report done; deny.toml fixes deferred to P06)
- [ ] trust order + downgrade rejection proven (row 1 PASS xrdp; row 2 offline only, live NLA in lab)
- [ ] rows 3-10 pass (PASS 1, 9, 10; PARTIAL 3; BLOCKED-LAB 4-8)
- [x] SW H.264 CPU baseline recorded (dev-01 synthetic; laptop gating number pending row 11 lab)
- [ ] Kerberos recorded (BLOCKED-LAB row 13; API present, NetworkClient not built)
- [ ] results report + ADR 0001; G2a decision signed off (report + ADR 0001 Proposed-updated done; sign-off pending lab) <!-- Updated: Validation Session 1 - Entra/AVD removed -->

## Success Criteria
- Report gives status + evidence for all 13 rows with exact versions.
- G2a decision recorded (GO / GO-with-fixes / ESCALATE) by end of W2.
- Packet log: no CredSSP auth token before trust decision; forced TLS-only offer -> connection refused.
- SW H.264 baseline numbers recorded (sets the P09 HW-decode target).
- deny.toml allowlist matches the real tree; CI green.

## Risk Assessment
| Risk | L | I | Mitigation |
|---|---|---|---|
| Connector cannot restrict requested protocols | L | H | Upstream PR (small); interim: abort if negotiated protocol != HYBRID* |
| mstsgu deps widen attack/licence surface | M | M | Crate-scoped allowlist; upstream `rustls-ring` option |
| SW H.264 too CPU-heavy for target | H | M | HW decode budgeted in P09; AVC toggle default per baseline |
| IronRDP API churn | H | M | Exact pins; upgrade PRs with full RDP test run |

## Security Considerations
- Lab creds never committed; harness reads env/files outside repo.
- Server-input crashes reported upstream (privately if exploitable).
- Spike is never shipped.

## Next Steps
- GO -> P06 (E2, W4). G2b checks scheduled inside P09 tracks.

## Progress — 2026-12-01
**Done**
- Harness `spikes/ironrdp-capability/` (spike tests 15/15, clippy -D warnings clean). Row 12 dep report.
- G2a results report written. ADR 0001 updated with evidence (still Proposed).
- Matrix: PASS 1, 9, 10 | PARTIAL 3 (xrdp 0.9.24 has no RDPEGFX), 12 (fixes proposed) | BLOCKED-LAB 2, 4, 5, 6, 7, 8, 11, 13.
- Trust order proven on xrdp: no secret before decision; pin mismatch rejected, no chain fall-through.
- Row 11 dev-01 micro-bench: 1080p30 SW decode ~72-76% of one core. Not the gating number.

**Not done**
- Row 12 fixes (`core/deny.toml` HTTP wrapper + portpicker license, `core/.cargo/audit.toml` RUSTSEC-2023-0071, ADR 0005) NOT applied. Deferred to P06 so they are validated against the real tree.

**Decision**
- G2a = PENDING-LAB. Not GO: rule needs all 12 M rows PASS. Tally: PASS 3, PARTIAL 2, BLOCKED-LAB 7.

**Evidence**
- `plans/261127-1912-redesk-windows-client/reports/g2a-ironrdp-capability-results.md`
- `spikes/ironrdp-capability/evidence/xrdp-dev-01/`, `spikes/ironrdp-capability/deps/`
- `plans/reports/tester-261201-1030-p03-p04-test-report.md` (spike rows 6a-6d)

**Remaining (lab, Win11 + WS2025)**
- Row 2: live NTLM for user / DOMAIN\user / UPN + NLA packet ordering (`--lab`).
- Row 5: resize with DeactivateAll. Row 3: GFX/RFX on Windows. Rows 4, 6, 7, 8 acceptance (RDSH for 8).
- Row 11: AVC420 gating number on a team laptop. Row 13: Kerberos (needs redesk `NetworkClient`).
- Then G2a sign-off and ADR 0001 Accepted.

**Blocker**
- Owner E2. Lab (Win11/WS2025) not running; P01 lab item still open. Unblock: lab VMs + self-hosted runner (P01).
- Carry-over findings for P06 in `phase-06-rdp-mvp.md` notes.
