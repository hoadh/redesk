# ADR 0002: FFI = uniffi 0.32 + uniffi-bindgen-cs v0.12.1+v0.32.2

**Status:** Accepted (2026-11-28). G1 criteria 1-5 passed on dev-01 (evidence below). License: uniffi is MPL-2.0, allowed crate-scoped by [ADR 0008](./0008-mpl-exception-uniffi.md).

## Context

One API definition must serve C# now and Swift later. Upstream uniffi ships a Swift generator. C# comes from a third-party generator (NordSecurity `uniffi-bindgen-cs`).

## Decision

- Workspace pin: `uniffi = "=0.32.2"` (exact patch; in `core/Cargo.toml`).
- C# generator: `uniffi-bindgen-cs` **v0.12.1+v0.32.2**. The tag suffix must match the uniffi version.
- Swift generator: from uniffi itself.
- Generated C# bindings are built from the shipped dll and never committed (`.gitignore`: `apps/windows/src/Redesk.Core.Bindings/Generated/`).

### Version correction

An earlier pin (`uniffi-bindgen-cs` v0.9.2+v0.28.3) was wrong. A `tail`-based tag lookup missed newer tags. With `sort -V`, the latest tag is `v0.12.0+v0.32.0` (verified 2026-11-27). v0.11.0 fixed async foreign-future races, suspended callback futures, and managed exceptions escaping callback interfaces.

2026-12-08: moved to `v0.12.1+v0.32.2`, the first tag whose suffix matches the `=0.32.2` pin. uniffi 0.33 stays blocked until uniffi-bindgen-cs ships a `+v0.33.x` tag (upstream issues #197, #198); Dependabot ignores uniffi `>=0.33` until then.

## Rules

1. **Panic containment.** `panic = "unwind"` in workspace profiles. Every `extern "system"` fn, COM method, and thread entry runs inside `panic_guard` (`platform-windows`). uniffi exports convert panics to foreign exceptions; no abort.
2. **Callbacks.** Callbacks fire on Tokio threads. C# writes the event to a `Channel<T>` and schedules one drain with `DispatcherQueue.TryEnqueue`. The drain is **DispatcherQueue-driven, not `CompositionTarget.Rendering`**. Red-team finding 8: an event drain that blocks when the window is minimized or locked stalls session I/O.
3. **Listener exceptions** are caught per callback in C# and never propagate into Rust.
4. **dll hash check** at startup; mismatch -> "reinstall" dialog, no FFI calls.

5. **Event delivery.** Rust producers never call the foreign listener directly. They enqueue to an `EventSink` (unbounded channel). One delivery thread calls the listener. Every delivery is panic-contained.
6. **Async.** Exported `async fn`s run their work on the shared Tokio runtime (`runtime().spawn(..).await`). Generated C# exposes `Task<T>` with **no CancellationToken**: callers abandon with `WaitAsync(ct)`. The Rust future still completes and is freed.
7. **Build integrity.** `apps/windows/build/GenerateBindings.targets` builds `redesk_ffi.dll` per RID/profile/feature set (separate cargo target dir per feature set), generates C# from that exact dll, and embeds its SHA-256 (`NativeBuildInfo`). `NativeLibraryGuard.Verify()` runs before the first FFI call. uniffi also checks its contract version and API checksums on first call.

## G1 evidence (2026-11-28, dev-01, see [perf hardware](../../reference/perf-reference-hardware.md))

| # | Criterion | Result | Where |
|---|---|---|---|
| 1 | Callback from a Rust thread reaches C#; UI updated via DispatcherQueue drain | pass | `Redesk.Ffi.Tests`, `DiagnosticsPage` storm |
| 2 | Async fn -> `Task`; abandoned call does not crash | pass | `Async_call_completes_as_task`, `Abandoned_async_call_does_not_crash` |
| 3 | C# listener throws -> no crash, counted, next callback delivered | pass (every 100th event threw; all others gap-free) | `Throwing_listener_is_contained_and_next_events_arrive` |
| 4 | Rust panic in exported fn -> `PanicException`, app continues | pass | `Rust_panic_becomes_exception_and_app_continues` |
| 5 | Storm 10k/s for 60 s, window minimized whole run | pass (re-run 2026-11-30 after review fixes): 600,000 emitted = delivered = handled on UI, 0 seq gaps, minimized at start and end, managed growth ~0, private bytes +2.7 MB after warm-up, max single emit 0.29 ms (lock-free producer; 1.84 ms before the fix) | `Redesk.exe --g1-storm=60 --out=...` (Release + diagnostics) |

Review fixes (2026-11-30, [report](../../../plans/reports/code-reviewer-261130-1944-phase-01-02-review.md)): `EventPump` lost wakeup (full fence on flag reset; multi-producer stress test), throwing scheduler and post-after-complete handled; `EventSink` drop never blocks (explicit `close_and_join`); `StormHandle` drop cancels and the task owns the sink (no mutex); dropped async futures abort their spawned task (`spawn_abort_on_drop`); bindgen installed by commit SHA.

Generated-code facts (bindgen-cs 0.12.0): callback glue catches every C# exception and returns `UNEXPECTED_ERROR`; Rust maps it to `ListenerError::Unexpected` through `From<UnexpectedUniFFICallbackError>`. Record fields are PascalCase properties.

## Surface rules (P04, 2026-12-01)

The full contract is in [FFI API](../../reference/ffi-api.md). These rules are binding for every new method or type:

1. **No secret in records.** Secrets and typed text enter only as method parameters (`RespondCredentials`, `RespondPassphrase`, `RespondKeyboardInteractive`, `SendText`). No FFI record or enum has a secret field. `NoSecretsInRecordsTests` checks the generated types by reflection.
2. **Blocking classes.** Every exported call is Pure, Enqueue, or Async. None blocks the caller for more than about 1 ms. Disk and store-lock work is Async and runs on the blocking pool.
3. **`StartCore` is async** and runs once per process. Later cores share the logging and panic hook.
4. **Shutdown.** `core.Shutdown(timeoutMs)` is the awaited exit path. It is capped at 60 s and returns `false` when work remains.
5. **Sub-API handles keep the core alive.** A held `SessionApi` (or other sub-API) is safe after the `RedeskCore` wrapper is collected. Sessions end when the last handle is released, without waiting.
6. **Event delivery** is one ordered thread. Listener exceptions are caught and counted (`EventStats().ListenerErrors`). Session I/O never waits for delivery.
7. **Additive contract.** New methods, variants, and optional fields are allowed. Removing, renaming, or retyping anything needs a new module name and an ADR note.

## Core trait stability (P04, 2026-12-10)

The session traits in `redesk-core` (`ProtocolConnector`, `ActiveSession`, `SessionControl`, `FrameSink`, `ConnectContext`, `InputEvent`, transports) were provisional until a second real connector existed. VNC (P07) is that connector. The review found no shape change needed. VNC had already brought in the lazy `CredentialSource`, `ConnectContext.reopen` and `SessionError::with_message_key`. The traits are stable from this date:

1. `InputEvent`, `ControlMsg` and `Via` became `#[non_exhaustive]`, like `SessionAction`, `SystemEvent` and `DisconnectCode`. Connectors ignore variants they do not know.
2. Additive changes need a reviewed PR: a new variant, a new `ConnectContext` field, a default trait method.
3. Removing, renaming or changing the meaning of a member, or adding a required trait method, needs a note here.
4. `ConnectContext.system_events` stays (plan RT#15) although VNC does not use it. RDP (P06) is its expected consumer. If P06 does not use it, remove it then (rule of two).

The contract for connector authors: [connector contract](../../reference/connector-contract.md).

## Fallback (if G1 fails)

- Hand C ABI (`extern "C"`) + csbindgen for C#. Swift still via uniffi (+1.5-2 wk).

## Related

[ADR 0003](./0003-rendering-rust-d3d11-presenter.md), [architecture](../architecture.md), [code standards](../../reference/code-standards.md)
