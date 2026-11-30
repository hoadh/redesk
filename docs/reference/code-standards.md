# Code standards

**Type:** Reference. Rules are enforced by CI unless marked "review".

## Repo layout

See [codebase summary](./codebase-summary.md).

## Rust (`core/`)

| Rule | Source | Enforced by |
|---|---|---|
| Edition 2024, MSRV 1.94, toolchain `1.99.0` | `core/Cargo.toml`, `rust-toolchain.toml` | build |
| `rustfmt`: `max_width = 100`, field init shorthand | `core/rustfmt.toml` | `cargo fmt --all --check` |
| `unsafe_op_in_unsafe_fn = "deny"`, `undocumented_unsafe_blocks = "deny"` | `[workspace.lints]` | clippy `-D warnings` |
| `dbg_macro = "deny"`; `print_stdout = "warn"` | `[workspace.lints.clippy]` | clippy |
| `#![forbid(unsafe_code)]` in every crate except `redesk-ffi`, `platform-windows` | CONTRIBUTING | review |
| Every `unsafe` block has a `// SAFETY:` comment | CONTRIBUTING | clippy lint + review |
| `extern "system"`, COM methods, thread entries run in `panic_guard` | CONTRIBUTING, ADR 0002 | review |
| `panic = "unwind"` (never abort) | `[profile.*]` | build |
| Errors: `thiserror` in library crates | `[workspace.dependencies]` | review |
| Logs: redact secrets via `redesk-core` helpers; no secret values | CONTRIBUTING | review |

Crate names: kebab-case. Module files: snake_case (e.g. `render_thread.rs`).

## C# (`apps/windows/`)

| Rule | Source |
|---|---|
| Target `net10.0-windows10.0.26100.0`; `TargetPlatformMinVersion` 10.0.22000.0 (Win11 only) | `Directory.Build.props` |
| Platforms x64 and ARM64; solution is `Redesk.slnx` (not `.sln`) | `Redesk.slnx` |
| Central package versions | `Directory.Packages.props` |
| Format check: `dotnet format --verify-no-changes` | CI `dotnet` job |
| Test runner: Microsoft Testing Platform | `global.json` |
| XAML and UI work only on the UI thread; callbacks from Rust go through the DispatcherQueue drain | CONTRIBUTING, ADR 0002 |

## Files and PRs

| Rule | Source |
|---|---|
| Split a file that mixes concerns or passes ~500 lines (tests, data, generated exempt) | CONTRIBUTING |
| PR guideline <= ~400 changed lines (generated excluded) | CONTRIBUTING |
| One concern per PR; risky features behind a per-profile toggle | CONTRIBUTING |
| Conventional commits (`feat:`, `fix:`, `refactor:`, `test:`, `perf:`, `build:`, `ci:`, `docs:`) | CONTRIBUTING |
| DCO sign-off on every commit (`git commit -s`) | CONTRIBUTING |
| `deny.toml` and `.github/workflows/` need two CODEOWNERS reviewers | CONTRIBUTING, CODEOWNERS |
| Dependencies: `cargo deny`, `cargo vet`, NuGet license check must pass | CONTRIBUTING, ADR 0005 |
| Actions pinned by full commit SHA; workflow `permissions: contents: read` | `ci.yml` |

## Tests

| Rule | Source |
|---|---|
| Real servers, no protocol mocks (Docker test servers on Linux CI) | CONTRIBUTING, [integration tests](../how-to/run-integration-tests.md) |
| Hosted Windows runners: build + unit only. Client e2e/UI on Win11 lab runner | `ci.yml`, plan |
| GPL servers are test fixtures only | ADR 0005 |
| Fuzz targets under `core/crates/*/fuzz` (excluded from workspace) | `core/Cargo.toml`, `fuzz.yml` |

## Security

- No secrets on disk or in logs. Credentials go to Credential Manager (ADR 0004).
- Zero telemetry. HTTP clients only where `deny.toml` allows (ADR 0005).
- Test credentials in `tests/servers/` are test-only and labeled.
- Disclosure policy: [SECURITY.md](../../SECURITY.md).

## Related

[Build from source](../how-to/build-from-source.md), [architecture](../explanation/architecture.md), [CONTRIBUTING](../../CONTRIBUTING.md)
