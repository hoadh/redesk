# ADR 0001: RDP engine = IronRDP

**Status:** Proposed. Confirmed or reversed at Gate G2a (Phase 03).

## Context

v1 needs RDP with NLA, gateway (RD Gateway), reconnect, clipboard, drive, and H.264. Two engines were compared: IronRDP (pure Rust) and FreeRDP (C).

## Decision

Use **IronRDP** (Devolutions) as the RDP engine. Keep one protocol-agnostic `Session` trait in `redesk-core`. No separate `RdpEngine` abstraction (YAGNI).

## Evidence (verified 2026-11-27, shallow clone of the IronRDP repo)

- Workspace license `MIT OR Apache-2.0`; no GPL in crate manifests.
- Meta crate `ironrdp` v0.17.0. Present crates include connector, session, tls, cliprdr (file contents), rdpdr, rdpsnd, displaycontrol, egfx (AVC420/AVC444), egfx-native (Media Foundation H.264 on Windows), mstsgu (RD Gateway), rail, rdpei, rdpemt/rdpeudp, rdpfile.
- `egfx-native` MSRV = Rust 1.94.
- Not verified: completeness and quality of each crate. RAIL UX, gateway WebSocket, and Entra token flow are open. `ironrdp-connector` states token acquisition belongs to the caller.

## Consequences

- Pure Rust: no C toolchain, no bundled LGPL/OFL/HPND files to audit.
- `ironrdp-mstsgu` pulls `hyper`, `hyper-util`, and `sspi` (reqwest edge). Allowed only via crate-scoped `deny.toml` wrappers (ADR 0005).
- `ironrdp-mstsgu` forces `ironrdp-tls` with the aws-lc-rs provider (ADR 0005).
- H.264 decode is software in v1. Hardware decode is redesk-owned work (Phase 09).
- Gaps found at G2a -> upstream PR first (org-owned, SHA-pinned fork). Over 4 weeks -> cut list or user decision.

## Alternatives

| Option | Why not (v1) |
|---|---|
| FreeRDP | C toolchain; bundled LGPL/OFL/HPND files to audit (verification addendum) |

## Related

[ADR 0005](./0005-license-policy-clean-room.md), [ADR 0003](./0003-rendering-rust-d3d11-presenter.md), [architecture](../architecture.md)
