# redesk

Native multi-protocol remote desktop client for **Windows 11** (RDP, VNC, SSH).
Rust core (`core/`) behind a single uniffi seam, WinUI 3 shell (`apps/windows/`).
The core stays portable so a later macOS client can reuse it.

> Status: pre-alpha (v0.1 preview in progress). Not usable yet.

## Layout

| Path | What |
|---|---|
| `core/` | Cargo workspace: `redesk-core`, `redesk-secrets`, `redesk-rdp`, `redesk-vnc`, `redesk-ssh`, `redesk-term`, `redesk-ffi`, `platform-windows` |
| `apps/windows/` | WinUI 3 (.NET 10) app + tests |
| `apps/macos/` | Placeholder for the later macOS fork |
| `tests/servers/` | Docker test servers (RDP/VNC/SSH), test fixtures only |
| `tools/` | Build and CI helper scripts |
| `docs/` | Diataxis docs: tutorials, how-to, reference, explanation (ADRs), project |
| `plans/` | Implementation plans and reports |

## Build

See [docs/how-to/build-from-source.md](docs/how-to/build-from-source.md).

```powershell
cd core; cargo build --workspace; cargo test --workspace --all-features
dotnet build apps/windows/Redesk.slnx -c Debug -p:Platform=x64
```

## Principles

- Clean room: no code from Remmina, FreeRDP or any GPL project. See [CONTRIBUTING.md](CONTRIBUTING.md).
- Zero telemetry. No secrets on disk or in logs.
- Windows 11 only (10.0.22000+).

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
