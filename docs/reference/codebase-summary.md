# Codebase summary

**Type:** Reference. **Snapshot:** 2026-12-02 (Phase 03 spike, Phase 04 core and FFI, Phase 05 platform code, Phase 07 VNC). Line counts: `.rs` files under `src/` (recursive) and `tests/`, measured 2026-12-02. Generated code, `bin/`, and `obj/` excluded.

## Top level

| Path | Contents |
|---|---|
| `core/` | Rust workspace: 8 crates (`crates/*`), `deny.toml`, `supply-chain/`, `.cargo/audit.toml` |
| `apps/windows/` | WinUI 3 app (`src/Redesk.App`), bindings project (`src/Redesk.Core.Bindings`), tests, `Redesk.slnx`, `BannedSymbols.txt`, `build/GenerateBindings.targets` |
| `apps/macos/` | Placeholder README (later fork) |
| `spikes/ironrdp-capability/` | Phase 03 IronRDP capability harness. Throwaway; standalone Cargo project. See [architecture](../explanation/architecture.md#spike-location). |
| `tests/servers/` | Docker test servers: RDP (xrdp), VNC (TigerVNC, x11vnc, test CA), SSH. Test-only credentials. |
| `tools/` | `install-uniffi-bindgen-cs.ps1`; `ci/` helpers (`awslc-proof/`, `setup.d/`, `list-fuzz-targets.sh`, NuGet license lists) |
| `.github/workflows/` | `ci.yml`, `fuzz.yml` |
| `docs/` | This documentation (Diataxis) |
| `plans/` | Planning files (not documentation; not under `docs/`) |

## Rust crates (`core/crates/`)

| Crate | State | Lines | Depends on |
|---|---|---|---|
| `redesk-core` | Built: domain, profiles, trust, prompts, session manager, event bus, logging, settings | 9,711 (src) + 3,545 (tests) | `redesk-secrets` |
| `redesk-secrets` | Built: `Secret<T>`, host-bound keys, Credential Manager store, memory store | 825 (src) + 168 (tests) | none |
| `redesk-ffi` | Built: uniffi 0.32 API (`CoreApi` through `EventsApi`), native shell (`shell/`, P05), diagnostics feature, VNC connector registered for real cores (P07) | 5,950 (src) + 641 (tests) | all crates below |
| `platform-windows` | Built (P05): presenter, input, clipboard, system events, services, minidump, panic containment | 9,061 (src) + 3,229 (tests) + 123 (`build.rs`, shader) | `redesk-core` |
| `redesk-rdp` | Stub (P06) | 5 | `redesk-core` |
| `redesk-vnc` | Built (P07): RFB 3.3/3.7/3.8 client, VNC auth, VeNCrypt X509, 7 decoders, input, clipboard, session loop. Fuzz crate under `fuzz/` (own lockfile, excluded from the workspace). | 7,137 (src) + 3,607 (`tests/`; benches and fuzz harness not counted) | `redesk-core`, `redesk-secrets` |
| `redesk-ssh` | Stub (P08) | 5 | `redesk-core` |
| `redesk-term` | Stub (P08) | 5 | `redesk-core` |

Dependency direction: see [architecture](../explanation/architecture.md#crate-dependency-direction).

### `redesk-vnc` source layout (P07)

Path: `core/crates/redesk-vnc/`. Line counts are `src/` unless noted. Layers: [VNC session](../explanation/vnc-session.md#layers).

| Path | Lines | Purpose |
|---|---|---|
| `src/session.rs` | 546 | Reader task, main loop, view-only rules, pacing |
| `src/clipboard.rs` | 546 | Legacy cut text, Extended Clipboard |
| `src/encodings/` (12 files) | 2,205 | Raw, CopyRect, Hextile, ZRLE, Tight (+ filters, JPEG), Cursor, DesktopSize, LastRect, byte reader |
| `src/input_mapper.rs`, `src/keysym.rs` | 512, 145 | Input to keysyms, pointer masks, QEMU extended key |
| `src/security/` (`mod`, `vencrypt`, `tls`, `vnc_des`) | 783 | Policy, VeNCrypt, capturing TLS verifier, VNC DES |
| `src/handshake.rs`, `src/connector.rs`, `src/stream.rs` | 254, 220, 106 | Version and restart, `VncConnector`, per-step deadlines |
| `src/framebuffer.rs`, `src/zlib_stream.rs`, `src/limits.rs` | 427, 273, 39 | Canvas, bounded inflate, caps |
| `src/quality_presets.rs`, `src/init.rs`, `src/error_map.rs`, `src/wire.rs` | 191, 51, 179, 103 | Presets table, ClientInit and ServerInit, error mapping, wire helpers |
| `fuzz/fuzz_targets/` (7), `fuzz/corpus/` | | Targets and checked-in seed corpora |
| `tests/` (9 files plus `live/`, `support/`, `fixtures/`) | 3,607 | Scripted, recorded, golden, live and table tests |

`session.rs`, `clipboard.rs`, `input_mapper.rs` and `encodings/tight.rs` are above the 500-line guideline in [code standards](./code-standards.md#files-and-prs) (546, 546, 512, 520). Split them in a later change.

### `platform-windows` source layout (P05)

Path: `core/crates/platform-windows/`. Line counts are `src/` unless noted.

| Path | Lines | Purpose |
|---|---|---|
| `src/presenter/` (23 files, 4,329 total) | | D3D11 presenter (see table below) |
| `src/input/` (`keyboard_hook` 600, `grab_policy` 437, `pointer` 326, `text_resolution` 228, `scancode` 200, `key_state_tracker` 118, `mod` 16) | 1,925 | LL hook thread, grab policy, scancode table, pointer mapping, text, pressed keys |
| `src/clipboard/` (`sta_thread` 313, `text_clipboard` 255, `mod` 279, `ownership` 124, `exclusion_formats` 85) | 1,056 | STA clipboard thread, text bridge, focus routing, exclusion markers, ownership |
| `src/system_events.rs` | 449 | Power, display, network, adapter-change window thread |
| `src/adapter_watch.rs` (63), `src/monitors.rs` (158), `src/keyboard_layout.rs` (77) | 298 | DXGI adapter watch, monitor enumeration, KLID |
| `src/services.rs` | 248 | `WindowsPlatformBuilder`, `ShutdownStage`, teardown |
| `src/minidump.rs` (250) | 250 | Opt-in local minidump writer |
| `src/file_replacer.rs` | 313 | `ReplaceFileW` replacer with sharing-violation backoff |
| `src/panic_guard.rs` (117) | 117 | `guard`, `guard_wndproc`, `spawn_guarded` |
| `src/owned_handle.rs` (50), `src/lib.rs` (21) | 71 | Handle wrapper, crate root |
| `build.rs` (90), `shaders/quad.hlsl` (33) | 123 | `fxc` precompile of the scaling shader |

`presenter/` key files:

| File | Lines | Purpose |
|---|---|---|
| `mod.rs` | 262 | `Presenter`, `PresenterConfig`, `PresenterError` |
| `frame_sink_impl.rs` | 184 | `PresenterFrameSinkFactory`: protocol-facing sink, view create/resize/detach |
| `presenter_view.rs` | 370 | `PresenterView`: attach, detach, quiesce, dispose |
| `view_binding.rs` (188), `swapchain_panel_binding.rs` (186) | 374 | `UiDispatcher`, panel slots, UI-thread `SetSwapChain` |
| `view_epoch.rs` (169), `view_shared.rs` (185) | 354 | Epoch gate, quiesce, shared view state |
| `device_pool.rs` (166), `d3d11_device.rs` (161) | 327 | Per-adapter shared device, generation counter, `lock_context` |
| `render_thread.rs` (209), `render_loop.rs` (244), `render_supervisor.rs` (181) | 634 | Render thread, frame loop, one-restart supervisor |
| `device_lost.rs` (99), `frame_wake.rs` (50) | 149 | Device-lost recovery, per-vsync wake |
| `canvas.rs` (438), `canvas_texture.rs` (154) | 592 | CPU canvas (dirty rects), GPU texture upload |
| `renderer.rs` (141), `scaling.rs` (251), `shaders.rs` (111) | 503 | Draw path, scaling math, embedded DXBC |
| `cursor_overlay.rs` | 221 | Software pointer overlay |
| `frame_stats.rs` (153), `test_pattern.rs` (77), `test_hooks.rs` (129) | 359 | DXGI stats, test pattern, `test-hooks` feature only |

Tests (`core/crates/platform-windows/tests/`, 15 files): `presenter_*` (WARP offscreen, scaling golden, lifecycle fuzz, shared device, hardware numbers `#[ignore]`), `keyboard_hook_sendinput` (desktop, tagged input), `scancode_table`, `clipboard_text_roundtrip`, `clipboard_focus_and_exclusion`, `system_events`, `minidump`, `panic_injection`, `file_replacer`.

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
| `platform_wiring.rs` (228) | Builds `PlatformServices` and the shell on Windows; opt-in minidump hook config |
| `shell/mod.rs` (106) | `PlatformShell` and `ShellView` traits |
| `shell/windows_shell/` | `mod.rs` (272), `view.rs` (317; key/pointer translation, `os_to_wire`), `grab_pump.rs` (255; LL grab pump) |
| `shell/ui_thread.rs` (196) | `UiThread` bridge: token post and `RunUiJob` |
| `shell/null_shell.rs` (95), `shell/presenter_types.rs` (48) | Non-Windows shell; presenter-facing types |
| `lib.rs` | uniffi scaffolding, `core_version()` |

Contract: [FFI API](./ffi-api.md). Test: `tests/core_flow.rs` (needs `--features test-connector`).

## C# app (`apps/windows/`)

| File | Role |
|---|---|
| `src/Redesk.App/App.xaml(.cs)`, `MainWindow.xaml(.cs)` | Shell |
| `src/Redesk.App/Services/CoreHost.cs` | Starts the core, owns `RedeskCore` |
| `src/Redesk.App/Services/LaunchOptions.cs` | `--g1-storm=`, `--g1-present=`, `--p05-loopback-smoke=`, `--out=`, `--diagnostics` |
| `src/Redesk.App/Controls/SessionView.xaml(.cs)` (79 + 375) | `SwapChainPanel` host: Loaded/Unloaded, `PrepareView` then `BindPanel`, key and pointer forwarding |
| `src/Redesk.App/ViewModels/SessionViewModel.cs` (694) | Session tab state, attach/detach, geometry |
| `src/Redesk.App/ViewModels/PromptViewModel.cs` (373), `TrustPromptViewModels.cs` (110) | Typed prompts; Changed and Downgrade have no plain accept |
| `src/Redesk.App/Views/PromptDialog.xaml(.cs)` (108 + 89) | Prompt dialog; server text shown as labeled `Display` |
| `src/Redesk.App/Views/InstallCorruptedDialog.xaml(.cs)` (47 + 33) | Fail-safe dialog when the native dll hash check fails |
| `src/Redesk.App/Views/DevQuickConnectPage.xaml(.cs)` (73 + 62) | Dev-only quick connect page |
| `src/Redesk.App/Services/SessionRegistry.cs` (145), `PromptCoordinator.cs` (127) | Opens sessions and routes events by session id; shows prompt dialogs one at a time |
| `src/Redesk.App/Services/DispatcherUiThread.cs` (42) | `UiThread` implementation: `DispatcherQueue.TryEnqueue` then `RunUiJob(token)` |
| `src/Redesk.App/Services/LoopbackSmoke.cs` (209) | P05 loopback smoke self-test (`--p05-loopback-smoke=`) |
| `src/Redesk.App/Interop/LocalCursor.cs` (45), `SwapChainPanelInterop.cs` (19) | Hides the local cursor over a session picture; `ISwapChainPanelNative` interop |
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

Test server host ports (loopback only): RDP `13389`, SSH `12222`, VNC `15900`-`15908` (nine variants, see [run VNC integration tests](../how-to/run-vnc-integration-tests.md#servers-and-ports)).

Commands used by CI and the how-tos: `cargo test --workspace --all-features` (from `core/`) and `dotnet test --solution Redesk.slnx -c Debug -p:Platform=x64` (from `apps/windows/`). See [build from source](../how-to/build-from-source.md).

## Not yet present

| Item | Phase |
|---|---|
| RDP and SSH connectors and transports, terminal (VNC is built in P07) | P06, P08 |
| Protocol clipboard exchange, file clipboard, file dialogs, `.rdp` import, trusted-hosts page | P09, P10 |
| Win11 lab build-out | P01 (see [lab how-to](../how-to/set-up-windows-test-lab.md)) |
| Installer, updater, signing | P12 |

## Related

[Code standards](./code-standards.md), [FFI API](./ffi-api.md), [profile schema registry](./profile-schema-registry.md), [architecture](../explanation/architecture.md), [roadmap](../project/roadmap.md)
