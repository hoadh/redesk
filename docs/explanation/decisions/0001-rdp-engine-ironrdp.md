# ADR 0001: RDP engine = IronRDP

**Status:** Proposed. Confirmed or reversed at Gate G2a (Phase 03). G2a state 2026-12-01: PENDING-LAB (see "G2a evidence").

## Context

v1 needs RDP with NLA, gateway (RD Gateway), reconnect, clipboard, drive, and H.264. Two engines were compared: IronRDP (pure Rust) and FreeRDP (C).

## Decision

Use **IronRDP** (Devolutions) as the RDP engine. Keep one protocol-agnostic `Session` trait in `redesk-core`. No separate `RdpEngine` abstraction (YAGNI).

## Evidence (verified 2026-11-27, shallow clone of the IronRDP repo)

- Workspace license `MIT OR Apache-2.0`; no GPL in crate manifests.
- Meta crate `ironrdp` v0.17.0. Present crates include connector, session, tls, cliprdr (file contents), rdpdr, rdpsnd, displaycontrol, egfx (AVC420/AVC444), egfx-native (Media Foundation H.264 on Windows), mstsgu (RD Gateway), rail, rdpei, rdpemt/rdpeudp, rdpfile.
- `egfx-native` MSRV = Rust 1.94.
- Not verified: completeness and quality of each crate. RAIL UX, gateway WebSocket, and Entra token flow are open. `ironrdp-connector` states token acquisition belongs to the caller.

## G2a evidence (2026-12-01, dev-01 against xrdp; lab pending)

Full report: `plans/261127-1912-redesk-windows-client/reports/g2a-ironrdp-capability-results.md`. Harness: `spikes/ironrdp-capability/`.

Pinned exact: `ironrdp-connector =0.12.0`, `-session =0.13.0`, `-async =0.12.0`, `-tokio =0.12.0`, `-tls =0.3.0`, `-cliprdr =0.9.0`, `-displaycontrol =0.10.0`, `-dvc =0.10.0`, `-egfx =0.5.0`, `-egfx-native =0.2.0`, `-rdpfile =0.1.1`, `-mstsgu =0.1.0` (and graphics/input/pdu/core/svc, see report).

| Row | Status | Note |
|---|---|---|
| 1 trust hook, pin before chain | PASS (xrdp, TLS-only path) | Hook between `ironrdp_tls::upgrade*` and `mark_as_upgraded`/`connect_finalize`; zero client bytes after a reject (relay counters). NLA packet proof in lab. |
| 2 NLA only, downgrade refused | BLOCKED-LAB | Request bits `0x0a` verified; mock and real server downgrade refused before TLS. Live NTLM in lab. |
| 3 graphics | PARTIAL | Bitmap and RemoteFX proven on xrdp; GFX non-AVC needs a Windows server. |
| 4 input, 6 cliprdr text, 7 pointer, 8 licensing | BLOCKED-LAB | All PASS on xrdp (input incl. X1/X2/wheel/hwheel, Unicode text both ways, pointer bitmaps, licensing shortcut). |
| 5 dynres | BLOCKED-LAB | Caps and request work; xrdp never sends Deactivate-All, inconclusive. |
| 9 rdpfile | PASS | Crate takes `&str`: caller must decode UTF-16LE/BOM. |
| 10 server name != socket | PASS | SNI and CredSSP SPN taken from the configured name, socket is caller-owned. |
| 11 SW H.264 | BLOCKED-LAB | dev-01 micro-benchmark: 16-19 ms/frame p50, ~75% of one core at 30 fps (not the gating number). |
| 12 dependencies | PARTIAL | Must-have set has no HTTP crates; +mstsgu needs two `deny.toml` edits and an advisory ignore. |
| 13 Kerberos | BLOCKED-LAB | API present; needs a redesk `NetworkClient`. |

Findings that change the plan:

- `ironrdp-mstsgu` forces `sspi/network_client`: `reqwest`, `hyper`, `hyper-util`, `hyper-rustls`, `tokio-tungstenite` and a `portpicker` (Unlicense) dependency enter the whole graph, including `ironrdp-connector`'s sspi. Current `core/deny.toml` fails for that set; fix proposed in the report (ADR 0005 follow-up). The must-have set alone has no HTTP crate.
- Single crypto provider aws-lc-rs for the workspace; mixing `ironrdp-tls/rustls-ring` with mstsgu compiles two providers.
- `rsa 0.10.0-rc.18` (exact pin in `sspi`/`picky`/`winscard`) trips RUSTSEC-2023-0071 in the must-have set; ignore with reason (sspi uses rsa only in PKU2U validation).
- `H264Decoder::decode` blocks the caller; the session pump runs on a dedicated thread, not a shared Tokio worker.
- The X.224 cookie sends the user name before any trust decision; empty username suppresses it.
- No IronRDP defect found so far; no upstream PR needed yet. Candidate issues (mstsgu features, rdpfile UTF-16, tls chain API) are listed in the report and not filed.

Status stays **Proposed**. Rows 2, 4, 5, 6, 7, 8, 11, and 13 need the Windows lab before the "all M rows PASS" rule can accept it. Row 3 is PARTIAL (GFX non-AVC needs a Windows server).

## Consequences

- Pure Rust: no C toolchain, no bundled LGPL/OFL/HPND files to audit.
- `ironrdp-mstsgu` pulls `hyper`, `hyper-util`, and `sspi` (reqwest edge). It is allowed only through crate-scoped `deny.toml` wrappers (ADR 0005). Those wrapper changes are pending P06 and not applied.
- `ironrdp-mstsgu` forces `ironrdp-tls` with the aws-lc-rs provider (ADR 0005).
- H.264 decode is software in v1. Hardware decode is redesk-owned work (Phase 09).
- Gaps found at G2a are listed as candidate upstream issues in the report. None is filed. If a gap blocks P06, file an upstream PR first (org-owned, SHA-pinned fork). If it stays open over 4 weeks, go to the cut list or a user decision.

## Alternatives

| Option | Why not (v1) |
|---|---|
| FreeRDP | C toolchain; bundled LGPL/OFL/HPND files to audit (verification addendum) |

## Related

[ADR 0005](./0005-license-policy-clean-room.md), [ADR 0003](./0003-rendering-rust-d3d11-presenter.md), [architecture](../architecture.md)
