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
| `#![forbid(unsafe_code)]` in `redesk-core`. `redesk-secrets` uses `#![deny(unsafe_code)]` with one opt-in module (`credential_manager_store.rs`). `redesk-ffi` and `platform-windows` may use `unsafe`. | CONTRIBUTING | review |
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

## Conventions added in Phase 04

| Rule | Why | Where |
|---|---|---|
| A paused-clock test sets `SessionManagerConfig::inline_blocking = true`. | Tokio advances a paused clock when the runtime looks idle. It does not count pending `spawn_blocking` work, so timers fire during real blocking work. | `session/blocking.rs`; `tests/reconnect_schedule.rs` |
| A paused-clock test does not await event delivery from the bus thread. Use a bounded real-time wait instead. | The bus delivers on a real thread. A paused clock never reaches the wait. | `events/bus.rs` |
| Test helpers that wait for one event keep every skipped event in a backlog. | Sessions emit events in parallel. Dropping an event hides a later failure. | `Redesk.Ffi.Tests/CoreTestRig.cs` |
| The loopback test connector (feature `test-connector`) proves session and FFI plumbing only. It is not protocol evidence. Protocol behavior needs a real server (see Tests above). | The loopback connector is a scripted double. | `session/loopback/`; [FFI API Tests](../reference/ffi-api.md#tests) |
| No secret, and no typed text, is a field of an FFI record or enum. | Generated `ToString()` prints every field. | [FFI API Secrets](./ffi-api.md#secrets) |
| Session code moves blocking work (disk, vault, store locks) to the blocking pool with `off_thread` or `spawn_blocking`. | A slow write must not stall other sessions. | `session/blocking.rs`; `redesk-ffi/src/blocking.rs` |
| A new profile field is optional or has a serde default, and is listed in the schema registry. | Older builds must read the file. | [Profile schema registry](./profile-schema-registry.md) |
| A new kind of secret is added to the canary tests. | Each secret kind needs proof that it never reaches a file or a log. | `redesk-core/tests/canary_files.rs`, `redesk-core/tests/redaction_canary.rs` |
| The host-binding golden vectors in `redesk-secrets` do not change. | A change makes every stored secret unreadable. | `redesk-secrets/src/secret_key.rs` |

## Conventions added in Phase 05

| Rule | Why | Where |
|---|---|---|
| Use the D3D11 immediate context only under `SharedDevice::lock_context()`. Never hold the guard across `Present`. | The guard serializes call sequences from different views on the shared context. Holding it across `Present` would stall the other views. | `presenter/d3d11_device.rs`; [architecture](../explanation/architecture.md#presenter-pipeline) |
| Wrap every Win32 callback in `panic_guard`: `guard` for the hook proc and thread bodies, `guard_wndproc` for WndProcs, `spawn_guarded` for threads. | A panic must not unwind across an OS boundary. | `panic_guard.rs` |
| Call `SwapChainPanel` APIs (`BindPanel`, `Detach`, `SetSwapChain`) only on the UI thread. From other threads, post a job through `UiDispatcher`. | WinUI objects are thread-affine. | `presenter/view_binding.rs`; `redesk-ffi/src/shell/ui_thread.rs` |
| Tag every injected test key with the test's `dwExtraInfo`. Make the test hook ignore untagged events. | Real typing must not be swallowed, counted, or mistaken for test input. | `tests/keyboard_hook_sendinput.rs`; [desktop interactive tests](../how-to/run-desktop-interactive-tests.md) |
| A desktop test that writes the clipboard saves the previous text and restores it. It takes the `ClipboardSession` lock. | The machine clipboard is shared with the user. | `tests/clipboard_support/`; [desktop interactive tests](../how-to/run-desktop-interactive-tests.md) |
| No unbounded wait on the UI thread. Use a timeout and a documented fallback (for example `QUIESCE_TIMEOUT`, then force). | A blocked UI thread freezes every session tab. | `presenter/view_epoch.rs`; `presenter/presenter_view.rs` |
| A silent skip is not a pass. A skipped desktop test prints to stderr and can fail on a lab runner. | Hosted runners can skip without warning. | `tests/keyboard_hook_sendinput.rs` |
| Input and pointer code logs only error and count values, never key codes or typed text. | Keystrokes are secrets. | `input/*.rs`; [threat model T42](../explanation/threat-model.md#35a-native-desktop-paths-p05) |

`RenderThread::stop` (legacy diagnostics presenter) waits at most `STOP_TIMEOUT`, then detaches the thread.

## Conventions added in Phase 07

| Rule | Why | Where |
|---|---|---|
| Every decoder module, `framebuffer.rs` and `zlib_stream.rs` start with `#![deny(clippy::unwrap_used, clippy::indexing_slicing)]`. Use checked access and return an error. | A panic or out-of-range index on server data is a remote crash. | `redesk-vnc/src/encodings/*.rs`, `framebuffer.rs`, `zlib_stream.rs` |
| Every length read from the wire is checked against `Limits` before any allocation. A violation is fatal for the session. | Zlib streams cannot resync, and a size field is the usual memory-exhaustion path. | `redesk-vnc/src/limits.rs` |
| Each fuzz target has a seed corpus under `fuzz/corpus/`, checked in. Every crash found gets a fixture. | Seeds keep coverage from restarting at zero. The root `.gitignore` ignores `**/fuzz/corpus/` and re-includes the VNC corpus. | `.gitignore`; `core/crates/redesk-vnc/fuzz/` |
| Wrap each network wait in the handshake with `stream::within`. Never wrap a trust check, a credential prompt or a tunnel open. | Prompts take user time. A deadline on them fails the connect. | `redesk-vnc/src/stream.rs` |
| No secret leaves the core before `TrustHook` returns `Proceed`. Types without a secret never resolve credentials. | Blocks a password from reaching a host the user has not trusted. | `redesk-vnc/src/security/mod.rs`; `redesk-core/src/session/credentials.rs` |
| Password, DES key and clipboard text use `zeroize::Zeroizing` (or `Zeroize` on drop). | Keeps secrets out of freed memory. | `vencrypt.rs`, `vnc_des.rs`, `session.rs` |
| Scripted in-process servers (`tokio::io::duplex`, in-process rustls) cover the state machine. Protocol evidence comes from the live TigerVNC and x11vnc containers. | Scripted servers are unit doubles. They do not prove server behaviour. | `redesk-vnc/tests/`; [run VNC integration tests](../how-to/run-vnc-integration-tests.md) |
| Live tests are `#[ignore]` and run only with `REDESK_TEST_SERVERS=1`. The VNC fixture disables TigerVNC's login blacklist, because the tests fail logins on purpose. | Keeps `cargo test` offline by default. | `redesk-vnc/tests/live/mod.rs`; `tests/servers/vnc/entrypoint.sh` |

## Security

- No secrets on disk or in logs. Credentials go to Credential Manager (ADR 0004).
- Zero telemetry. HTTP clients only where `deny.toml` allows (ADR 0005).
- Test credentials in `tests/servers/` are test-only and labeled.
- Disclosure policy: [SECURITY.md](../../SECURITY.md).

## Related

[Build from source](../how-to/build-from-source.md), [architecture](../explanation/architecture.md), [CONTRIBUTING](../../CONTRIBUTING.md)
