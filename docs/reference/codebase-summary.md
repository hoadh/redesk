# Codebase summary

**Type:** Reference. **Snapshot:** 2026-12-01 (Phase 03 spike, Phase 04 core and FFI). Line counts are source files only, excluding generated code, `bin/`, and `obj/`. Built from a repomix compaction of the working tree (kept outside the repo, not committed) and checked against the source.

## Top level

| Path | Contents |
|---|---|
| `core/` | Rust workspace: 8 crates (`crates/*`), `deny.toml`, `supply-chain/`, `.cargo/audit.toml` |
| `apps/windows/` | WinUI 3 app (`src/Redesk.App`), bindings project (`src/Redesk.Core.Bindings`), tests, `Redesk.slnx`, `BannedSymbols.txt`, `build/GenerateBindings.targets` |
| `apps/macos/` | Placeholder README (later fork) |
| `spikes/ironrdp-capability/` | Phase 03 IronRDP capability harness. Throwaway; standalone Cargo project. See [architecture](../explanation/architecture.md#spike-location). |
| `tests/servers/` | Docker test servers: RDP (xrdp), VNC, SSH. Test-only credentials. |
| `tools/` | `install-uniffi-bindgen-cs.ps1`; `ci/` helpers (`awslc-proof/`, `setup.d/`, `list-fuzz-targets.sh`, NuGet license lists) |
| `.github/workflows/` | `ci.yml`, `fuzz.yml` |
| `docs/` | This documentation (Diataxis) |
| `plans/` | Planning files (not documentation; not under `docs/`) |

## Rust crates (`core/crates/`)

| Crate | State | Lines | Depends on |
|---|---|---|---|
| `redesk-core` | Built: domain, profiles, trust, prompts, session manager, event bus, logging, settings | 9,082 (src) + 3,390 (tests) | `redesk-secrets` |
| `redesk-secrets` | Built: `Secret<T>`, host-bound keys, Credential Manager store, memory store | 825 | none |
| `redesk-ffi` | Built: uniffi 0.32 API (`CoreApi` through `EventsApi`), diagnostics feature | 3,989 (src) + 572 (tests) | all crates below |
| `platform-windows` | Phase 02 spike: `panic_guard.rs`, `owned_handle.rs`, `presenter/` (D3D11 device, frame stats, render thread, swap-chain panel binding, test pattern) | 1,056 | `redesk-core` |
| `redesk-rdp` | Stub (P06) | 5 | `redesk-core` |
| `redesk-vnc` | Stub (P07) | 5 | `redesk-core` |
| `redesk-ssh` | Stub (P08) | 5 | `redesk-core` |
| `redesk-term` | Stub (P08) | 5 | `redesk-core` |

Dependency direction: see [architecture](../explanation/architecture.md#crate-dependency-direction).

### `redesk-core` source layout

| Path | Files | Purpose |
|---|---|---|
| `src/profile/` | `model`, `store`, `schema`, `groups`, `validation`, `settings_descriptor`, `rdp_settings`, `vnc_settings`, `ssh_settings` | Profile model, store, additive schema, batch migration, groups, descriptors |
| `src/trust/` | `fingerprint`, `tls_pins`, `security_memory`, `trust_decision` | Pins, first-connect, strongest-security memory, decision table |
| `src/prompt/` | `broker`, `types`, `server_text` | Prompt broker, typed prompts, server-text sanitizer |
| `src/session/` | `manager`, `driver`, `state`, `reconnect_policy`, `trust_hook`, `credentials`, `input`, `transport`, `connect_context`, `traits`, `session_core`, `prompt_router`, `profile_service`, `platform_services`, `system_events`, `cancel`, `blocking` | Session lifecycle, trust hook, vault cascade |
| `src/session/loopback/` | `config`, `connector`, `harness`, `support` | In-memory test connector (feature `test-connector`) |
| `src/events/` | `bus`, `types` | Latest-state slot and critical lane |
| `src/logging/` | `mod`, `redaction`, `panic_hook` | Rolling log, redaction, panic hook |
| `src/settings/`, `src/local_state.rs` | `app_settings`; `LocalState` | `settings.toml`, `state.toml` |
| `src/atomic_file.rs`, `error.rs`, `ids.rs`, `paths.rs`, `lib.rs` | | Temp-file writes, errors, typed ids, app paths |

Tests (`core/crates/redesk-core/tests/`):

| File | Covers |
|---|---|
| `profile_store.rs` | Store, quarantine, newer files, migration with crash at every step |
| `schema_roundtrip.rs` | Unknown-field round trip |
| `trust_decision.rs` | Decision table, downgrade, first connect, two-step replace |
| `session_manager.rs` | Open, close, reconnect, cancel, panic containment |
| `prompt_broker.rs` | Answer validation, cancellation |
| `reconnect_schedule.rs` | Backoff bounds |
| `event_bus_backpressure.rs` | Stalled listener, criticals delivered after unblock |
| `redaction_canary.rs`, `canary_files.rs` | Canaries absent from logs and files |

### `redesk-ffi` source layout

| File | Purpose |
|---|---|
| `core_api.rs` | `RedeskCore`, `start_core`, `shutdown`, test-connector methods (diagnostics builds) |
| `profile_api.rs`, `profile_types.rs`, `descriptor_types.rs` | Profile and group API; records; settings descriptors |
| `session_api.rs`, `session_types.rs`, `view_sink.rs` | Session API; geometry validation; view slots |
| `prompt_api.rs`, `prompt_types.rs` | Prompt answers; secret-free records |
| `trust_api.rs`, `settings_api.rs`, `common_types.rs` | Trust, settings, shared records |
| `events_api.rs`, `event_sink.rs` | Event queue and bus adapter |
| `composition_root.rs` | Wiring of all stores and services |
| `runtime.rs`, `blocking.rs`, `errors.rs` | Shared runtime, blocking helper, error mapping |
| `diagnostics_api.rs` | G1 probes (feature `diagnostics`) |
| `lib.rs` | uniffi scaffolding, `core_version()` |

Contract: [FFI API](./ffi-api.md). Test: `tests/core_flow.rs` (needs `--features test-connector`).

## C# app (`apps/windows/`)

| File | Role |
|---|---|
| `src/Redesk.App/App.xaml(.cs)`, `MainWindow.xaml(.cs)` | Shell |
| `src/Redesk.App/Services/CoreHost.cs` | Starts the core, owns `RedeskCore` |
| `src/Redesk.App/Services/LaunchOptions.cs` | `--g1-storm=`, `--g1-present=`, `--out=`, `--diagnostics` |
| `src/Redesk.App/Views/DiagnosticsPage.xaml(.cs)` | Diagnostics page (Debug and diagnostics builds) |
| `src/Redesk.App/OsSupport.cs`, `app.manifest` | Windows 11 gate, PerMonitorV2 manifest |
| `src/Redesk.Core.Bindings/NativeLibraryGuard.cs` | dll hash check before the first FFI call |
| `src/Redesk.Core.Bindings/EventPump.cs` | Marshals events to the UI thread (DispatcherQueue) |
| `src/Redesk.Core.Bindings/Generated/` | uniffi C# output. Git-ignored. Built from the exact dll. |
| `build/GenerateBindings.targets` | Builds `redesk_ffi.dll` per flavour, generates bindings, embeds hash |
| `BannedSymbols.txt` | Banned HTTP APIs (analyzer RS0030) |
| `Directory.Build.props`, `Directory.Packages.props`, `global.json` | Shared TFM, platforms, versions, SDK 10.0.404 |

Tests:

| Project | Files |
|---|---|
| `tests/Redesk.App.Tests/` | `OsSupportTests.cs` |
| `tests/Redesk.Ffi.Tests/` | `ProfileApiTests.cs`, `SessionApiTests.cs`, `NoSecretsInRecordsTests.cs`, `EventDeliveryMinimizedTests.cs` (diagnostics flavour), `EventPumpTests.cs`, `DiagnosticsApiTests.cs` (diagnostics flavour), `CoreTestRig.cs` (shared fixture) |

## CI and tooling

| Path | Role |
|---|---|
| `.github/workflows/ci.yml` | Jobs: `rust-win`, `rust-portable`, `integration-linux`, `integration-win11`, `supply-chain`, `awslc-proof`, `dotnet` |
| `.github/workflows/fuzz.yml` | Nightly fuzz runs |
| `core/deny.toml` | License allow list, crate bans with wrappers, source rules |
| `core/.cargo/audit.toml` | Advisory config for `cargo audit` |
| `core/supply-chain/` | cargo-vet config, audits, imports lock |
| `tools/ci/setup.d/10-enable-rdp-nla-test-user.ps1` | Win11 runner prerequisite check |
| `tests/servers/compose.yml` | Includes the RDP, VNC, and SSH compose files |

Test server host ports (loopback only): RDP `13389`, SSH `12222`, VNC `15900`-`15902`.

Commands used by CI and the how-tos: `cargo test --workspace --all-features` (from `core/`) and `dotnet test --solution Redesk.slnx -c Debug -p:Platform=x64` (from `apps/windows/`). See [build from source](../how-to/build-from-source.md).

## Not yet present

| Item | Phase |
|---|---|
| Protocol connectors and transports (RDP, VNC, SSH, terminal) | P06-P08 |
| D3D11 presenter wired behind `Attach` | P05 |
| Clipboard, file dialogs, `.rdp` import, trusted-hosts page | P09, P10 |
| Win11 lab build-out | P01 (see [lab how-to](../how-to/set-up-windows-test-lab.md)) |
| Installer, updater, signing | P12 |

## Related

[Code standards](./code-standards.md), [FFI API](./ffi-api.md), [profile schema registry](./profile-schema-registry.md), [architecture](../explanation/architecture.md), [roadmap](../project/roadmap.md)
