# Project overview and PDR

**Type:** Project (PDR). **Status:** Pre-alpha. G1 passed; G2a pending the Windows lab; Phase 04 core and FFI done. See [roadmap status](./roadmap.md#status-2026-12-01). Detailed plan: `plans/261127-1912-redesk-windows-client/plan.md` (repo-local).

## Product

redesk is a native Windows 11 remote-desktop client for **RDP, VNC, and SSH**. Rust core (`core/`) behind one uniffi seam; WinUI 3 shell (`apps/windows/`). The core stays portable for a later macOS client.

## Goals (v1)

| Goal | Measure |
|---|---|
| Connect to RDP targets, including RD Gateway, with NLA | Phase 06 acceptance; lab e2e |
| Connect to VNC servers (RFB) | Phase 07 acceptance |
| SSH terminal with tunnels | Phase 08 acceptance; terminal throughput gate #4 |
| Smooth 1080p60 remote display | Gate #1: >= 99 % frames on time (see [perf reference](../reference/perf-reference-hardware.md)) |
| Low idle cost | Gate #2: idle CPU <= 1 % |
| Zero telemetry, no secrets on disk | ADR 0004, ADR 0005 |

## Non-goals (v1)

SPICE, X2Go, WWW, EXEC, NX/XDMCP, plugins, server or listen mode, VNC repeater, mobile, Linux, macOS (later fork), Windows 10, MSIX/Store/winget, smartcard/printer/USB/serial redirection, SSH X11 and remote (-R) forwarding, ssh_config import, PPK, session recording, kiosk, tray, cloud sync, chat, .rdp export, URI/file handlers, Apple ARD/RA2, out-of-process decoder. **Entra ID and AVD: v1.1.** Audio input: v1.1.

Stretch (only if buffer remains): RAIL first, then SFTP.

## Functional requirements (summary)

| ID | Requirement | Phase |
|---|---|---|
| FR-1 | RDP session: NLA, gateway, reconnect, clipboard, drive (cut-listed) | 06, 09 |
| FR-2 | VNC session: RFB auth, ZRLE/Tight decode | 07 |
| FR-3 | SSH terminal, local/remote tunnels | 08 |
| FR-4 | Profiles; secrets in Credential Manager | 04 |
| FR-5 | Windows shell: profile manager, session tabs, prompts | 10 |
| FR-6 | Imported profiles (.remmina) are untrusted until reviewed | 10 (cut-listed) |

## Non-functional requirements

| ID | Requirement |
|---|---|
| NFR-1 | Windows 11 only (min build 10.0.22000) |
| NFR-2 | Zero telemetry; HTTP clients only where ADR 0005 allows |
| NFR-3 | Clean-room, permissive-only dependencies (ADR 0005) |
| NFR-4 | No secrets on disk or in logs |
| NFR-5 | Fuzzed parsers; nightly fuzz workflow |
| NFR-6 | Signed releases from v1.0; previews are unsigned with a minisign-signed SHA256SUMS (see [roadmap](./roadmap.md), [ADR 0007](../explanation/decisions/0007-code-signing-route.md)) |
| NFR-7 | PR CI wall time <= 15 min |

## Constraints

- Team of 3 engineers (E1 Windows/UI, E2 RDP, E3 VNC/SSH/infra). Never more than 3 concurrent work streams.
- Protocol stack: IronRDP (ADR 0001); own RFB crate; russh; alacritty_terminal.
- Perf targets measured on team laptops only.

## Success

- v0.1 preview (W11 raw / W14 buffered): RDP + VNC + SSH MVP, unsigned zip.
- v1.0 (W17 raw / W22 buffered): P09 + P10 + signed release.

## Related

[Roadmap](./roadmap.md), [architecture](../explanation/architecture.md), [changelog](./changelog.md)
