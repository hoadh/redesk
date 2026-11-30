# Codebase summary

**Type:** Reference. **Snapshot:** 2026-11-27, no commits yet on `main`. Source: `repomix-output.xml` (77 files, repo root, untracked; excludes `plans/`, `.claude/`, build output).

## Top-level

| Path | Contents |
|---|---|
| `core/` | Rust workspace (8 crates), supply-chain config |
| `apps/windows/` | WinUI 3 app, tests, solution, central props |
| `apps/macos/` | Placeholder README (later fork) |
| `tests/servers/` | Docker test servers: RDP (xrdp), VNC (TigerVNC variants), SSH |
| `tools/ci/` | CI helpers: `awslc-proof/`, `setup.d/`, NuGet license lists, fuzz target lister |
| `.github/` | CI, fuzz workflow, CODEOWNERS, PR template, Dependabot |
| `docs/` | This documentation (Diataxis) |

## Rust crates (`core/crates/`)

| Crate | State | Depends on |
|---|---|---|
| `redesk-core` | stub `lib.rs` | `redesk-secrets` |
| `redesk-secrets` | stub | none |
| `redesk-rdp` | stub | `redesk-core` |
| `redesk-vnc` | stub | `redesk-core` |
| `redesk-ssh` | stub | `redesk-core` |
| `redesk-term` | stub | `redesk-core` |
| `redesk-ffi` | `VERSION` constant only; **no uniffi scaffolding yet** (`uniffi` is pinned in workspace deps only) | all crates; `platform-windows` under `cfg(windows)` |
| `platform-windows` | Phase 02 spike code: `panic_guard.rs` (`guard`, `spawn_guarded`), `presenter/` (`d3d11_device`, `frame_stats`, `render_thread`, `swapchain_panel_binding`, `test_pattern`) | `redesk-core` |

Dependency direction: see [architecture](../explanation/architecture.md).

## C# app (`apps/windows/`)

| File | Role |
|---|---|
| `src/Redesk.App/App.xaml(.cs)`, `MainWindow.xaml(.cs)` | WinUI 3 shell (starter) |
| `src/Redesk.App/OsSupport.cs` | Win11 build gate (`MinimumBuild = 22000`) |
| `src/Redesk.App/app.manifest` | PerMonitorV2, Win11-only supportedOS |
| `src/Redesk.App/Redesk.App.csproj` | Unpackaged, self-contained WinAppSDK (`WindowsPackageType=None`) |
| `tests/Redesk.App.Tests/OsSupportTests.cs` | Unit tests for the OS gate and manifest |
| `Directory.Build.props`, `Directory.Packages.props`, `global.json` | Shared TFM, platforms, central versions, SDK 10.0.404 pin |

Not yet present: `CoreHost` service and generated bindings (`Redesk.Core.Bindings/Generated/`, git-ignored).

## CI and tooling

| Path | Role |
|---|---|
| `.github/workflows/ci.yml` | Jobs: `rust-win`, `rust-portable`, `integration-linux`, `integration-win11`, `supply-chain`, `awslc-proof`, `dotnet` |
| `.github/workflows/fuzz.yml` | Nightly fuzz (see workflow for schedule) |
| `core/deny.toml` | License allowlist, crate-scoped HTTP wrappers, source rules |
| `core/supply-chain/` | cargo-vet config, audits, imports lock |
| `tools/ci/setup.d/10-enable-rdp-nla-test-user.ps1` | Win11 runner prerequisite check; reads lab env vars |
| `tools/ci/nuget-*.json` | NuGet license allow and ignore lists |
| `tests/servers/compose.yml` | Includes rdp, vnc, ssh compose files |

Test server host ports (loopback only): RDP `13389`, SSH `12222`, VNC `15900`-`15902`.

## Not yet present

`docs/` tree (this one), `supply-chain/` audits beyond imports, fuzz targets, protocol implementations, `tests/` Rust integration tests, the Win11 lab.

## Related

[Code standards](./code-standards.md), [build from source](../how-to/build-from-source.md), [roadmap](../project/roadmap.md)
