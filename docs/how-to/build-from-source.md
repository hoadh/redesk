# Build from source

**Goal:** build the Rust core and the Windows app on Windows 11.
**Who:** a developer with Windows 11 (x64 or arm64). Win10 is not supported.

## Prerequisites

| Tool | Version | Check |
|---|---|---|
| Rust | `1.99.0` (pinned by `rust-toolchain.toml`; installed by rustup) | `rustup show` |
| Visual Studio Build Tools (MSVC, Windows SDK) | current | `cl` in a Developer prompt |
| CMake and NASM | current | needed by aws-lc-rs on x64 |
| LLVM (clang) | current | **arm64 only:** `aarch64-pc-windows-msvc` build fails without clang on PATH |
| .NET SDK | `10.0.404` (`apps/windows/global.json`, `rollForward: latestFeature`) | `dotnet --version` |
| uniffi-bindgen-cs | `0.12.0+v0.32.0` exactly | `pwsh tools/install-uniffi-bindgen-cs.ps1` installs/verifies it |
| Docker | any recent | only for [integration tests](./run-integration-tests.md) |

The arm64 aws-lc-rs build finished in 19 s with LLVM 23 on PATH; the x64 build finished in 23 s (ADR 0005 evidence).

## Steps

1. Clone and enter the repo.
2. Build and test the Rust core (run from `core/`):

   ```powershell
   cd core
   cargo build --workspace
   cargo test --workspace --all-features
   ```

   `--all-features` is the standard command: without it the feature-gated session, reconnect,
   canary and FFI flow suites (loopback test connector) are skipped. CI runs it on Windows and
   Linux.

3. Build the Windows app (run from the repo root):

   ```powershell
   dotnet build apps/windows/Redesk.slnx -c Debug -p:Platform=x64
   ```

   For arm64: `-p:Platform=ARM64` (also for `Redesk.slnx`; the solution maps every project to the
   solution platform). Check the output: `bin/diag-<flag>/ARM64/<Config>/.../win-arm64/`.

   The `Redesk.Core.Bindings` project runs `cargo build -p redesk-ffi` for the platform, generates
   the C# bindings from that dll (`Generated/`, never committed), and embeds the dll's SHA-256.
   Diagnostics (`redesk-ffi` feature `diagnostics`, hidden page, G1 self-tests) are on in Debug and
   off in Release. Turn them on in Release with `-p:RedeskDiagnostics=true`.

4. Run the C# tests:

   ```powershell
   cd apps/windows
   dotnet test --solution Redesk.slnx -c Debug -p:Platform=x64
   ```

   The `--solution` form matches CI (`ci.yml`, `dotnet` job). Release without diagnostics runs only
   the always-on tests. CI adds `-p:RedeskDiagnostics=true`.

5. Optional: the G1 self-tests (diagnostics build). They write JSON and exit:

   ```powershell
   # Outputs are split per diagnostics flag: bin/diag-true/... vs bin/diag-false/...
   dotnet build apps/windows/src/Redesk.App -c Release -p:Platform=x64 -p:RedeskDiagnostics=true
   $exe = "apps/windows/src/Redesk.App/bin/diag-true/x64/Release/net10.0-windows10.0.26100.0/win-x64/Redesk.exe"
   $env:REDESK_LOG_FILE = "$PWD/redesk.log"     # optional: file log incl. unhandled exceptions
   & $exe --g1-storm=60 --out=g1-storm.json      # window minimized for the whole run
   & $exe --g1-present=300 --out=g1-present.json # full screen; takes over the display for 5 min
   & $exe --diagnostics                          # interactive diagnostics page
   ```

## Verify

- Step 2 ends with `test result: ok` for each crate.
- Step 3 ends with `Build succeeded`.

## Linux (portable subset)

`platform-windows` is Windows-only. On Linux, build and test the rest:

```bash
cd core
cargo build --workspace --exclude platform-windows
cargo test --workspace --exclude platform-windows --all-features
```

## Troubleshooting

| Symptom | Fix |
|---|---|
| `cl D9024` on `.S` files (arm64) | Install LLVM and put clang on PATH |
| Rust version mismatch | Run `rustup show` in `core/`; rustup installs the pinned toolchain |
| SDK not found | Install .NET SDK 10.0.404 or a later 10.0 feature band |
| `uniffi-bindgen-cs` not found / wrong version | `pwsh tools/install-uniffi-bindgen-cs.ps1 -Force` |
| App shows "installation is corrupted" | The dll next to the exe does not match the bindings. Rebuild; never copy `redesk_ffi.dll` by hand |

## Related

[Integration tests](./run-integration-tests.md), [code standards](../reference/code-standards.md), [ADR 0005](../explanation/decisions/0005-license-policy-clean-room.md)
