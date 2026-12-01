# FFI API reference (redesk-ffi, uniffi 0.32)

**Type:** Reference. Source of truth is `core/crates/redesk-ffi/src/*.rs`; C# names below are what `uniffi-bindgen-cs` generates (records and properties PascalCase, methods PascalCase). Rules and rationale: [ADR 0002](../explanation/decisions/0002-ffi-uniffi-0-32.md). Built in Phase 04.

## Shape

```
RedeskMethods.StartCore(CoreConfig, EventListener) : Task<RedeskCore>      // once per process/app
RedeskCore ── Profiles() ProfileApi   Sessions() SessionApi   Prompts() PromptApi
           └─ Trust() TrustApi        Settings() SettingsApi  Version()  EventStats()
```

Free functions: `RedeskMethods.CoreVersion()` (sync). Diagnostics builds add `Diag*` (see ADR 0002) and, together with the test connector, `RedeskMethods.StartTestCore`, `RedeskCore.RegisterTestConnector` / `TestConnectorCounts`. None of these exist in a release binding.

The sub-API objects are cheap handles that **keep the core alive**: holding only `Sessions()` is safe even when the GC finalizes the `RedeskCore` wrapper. Sessions are closed when the **last** handle (wrapper and every sub-API) is released, without waiting. On app exit call `await core.Shutdown(timeoutMs)` (or `sessions.Shutdown`) for an orderly, awaited close (see [Shutdown](#shutdown)).

## Blocking classes

Rule: **no exported call blocks the caller for more than ~1 ms.** Three classes:

| Class | Meaning | C# shape |
|---|---|---|
| **Pure** | In-memory, no lock held across I/O, no allocation of note | sync |
| **Enqueue** | Pushes onto a lock-protected queue (held for nanoseconds) | sync, never waits for the session |
| **Async** | Touches disk, or a store lock that is held across a disk write; runs on Tokio's blocking pool | `Task<T>` (no `CancellationToken`; abandon with `WaitAsync(ct)`; the Rust work still completes) |

| Method | Class |
|---|---|
| `StartCore` (`StartTestCore`: diagnostics builds) | Async (creates directories, loads stores) |
| `RedeskCore.Profiles/Sessions/Prompts/Trust/Settings/Version/EventStats` | Pure |
| `ProfileApi.NewProfile`, `Descriptors` | Pure |
| `ProfileApi.List/Search/Get/Save/Delete/Duplicate`, group CRUD (`ListGroups`, `CreateGroup`, `RenameGroup`, `SetGroupParent`, `DeleteGroup`) | Async (`Get` too: a save holds the store lock while it writes) |
| `SessionApi.Open` | Async (reads the profile store) |
| `SessionApi.Close/CloseAll/SendInput/SendText/Resize/SetGrab/Action/Detach` | Enqueue |
| `SessionApi.Attach` | Async (creates the frame sink: device and swap chain from P05; see [View attach](#view-attach)) |
| `RedeskCore.Shutdown`, `SessionApi.Shutdown` | Async (waits up to the timeout; see [Shutdown](#shutdown)) |
| `SessionApi.List/ViewStats` | Pure (in-memory snapshot) |
| `PromptApi.Respond/RespondCredentials/RespondPassphrase/RespondKeyboardInteractive/PendingCount` | Enqueue (hands the answer to the waiting session task) |
| `TrustApi.Lookup/Forget` | Async (write-through store) |
| `SettingsApi.Get/Update/WindowPlacement/SetWindowPlacement` | Async |

Session I/O never waits for event delivery or for the UI (RT#8): see [Events](#events).

## Types

### Start

`CoreConfig { RoamingDir?, LocalDir?, UseMemorySecretStore, InitLogging }`

- Both directories `null`: `%APPDATA%\redesk` and `%LOCALAPPDATA%\redesk`. Set both or none (`InvalidInput` otherwise). The directories are the app directories verbatim (no `redesk` suffix added).
- `UseMemorySecretStore`: secrets only in memory (tests). Default for the app: `false` = Windows Credential Manager, `CRED_PERSIST_LOCAL_MACHINE`, host-bound keys.
- `InitLogging`: rolling daily file log under `LocalDir\logs` (info max in release, redacted) plus the panic hook. Once per process; later cores reuse it. Tests pass `false`.
- Test connector: diagnostics builds (Cargo feature `test-connector`, see [Build flavours](#build-flavours)) add `RedeskMethods.StartTestCore(config, listener)`: same as `StartCore`, but sessions run on in-memory transports against the connector registered with `RegisterTestConnector(toml)`. `RegisterTestConnector` on a core from `StartCore` throws `Unsupported`. Neither symbol exists in a release binding.

### Profiles (`ProfileApi`)

| Type | Fields / notes |
|---|---|
| `FfiProfile` | `Id` (UUID string), `Name`, `Group?`, `Protocol`, `Host`, `Port`, `Username`, `Tunnel?` (SSH profile id), `Tags[]`, `Created`, `Modified` (Unix s, owned by the store), `Rdp?`, `Vnc?`, `Ssh?`. **No secret fields.** |
| `FfiRdpSettings` | `ResolutionMode`, `Width`, `Height`, `ColorDepth`, `NlaRequired`, `GatewayEnabled`, `Clipboard`, `Audio`, `Multimon` |
| `FfiVncSettings` | `Encoding`, `Quality`, `Compression`, `ViewOnly`, `Clipboard`, `ShowRemoteCursor` |
| `FfiSshSettings` | `AuthMethod`, `KeyPath`, `KeepaliveSecs`, `FontFamily`, `FontSize`, `ScrollbackLines` |
| `FfiGroup` | `Id`, `Name`, `Parent?` |
| `FfiProfileQuery` | `Text?`, `Group` (`FfiGroupFilter.Any` / `.Root` / `.Group(Id)`), `Protocol?`, `Tag?` |
| `FfiSettingDescriptor` | `Key`, `LabelKey`, `Kind`, `DefaultValue`, `Protocol`, `Section`; `FfiSettingKind` = `Bool`, `Int(Min,Max)`, `IntChoice(Options)`, `Enum(Options)`, `Text(MaxLen)`; `FfiSettingValue` = `Bool`/`Int`/`Text(Value)` |

Methods:

- `NewProfile(name, protocol, host) : FfiProfile`: unsaved, fresh id, default port and settings.
- `Save(FfiProfile) : Task<FfiProfile>`: create or update; returns the stored version. The typed fields are **applied onto the stored profile**, so unknown fields (newer build or fork) and `schema_version` survive the edit. Changing host, port or user drops vault secrets saved for the old endpoint.
- `Get`, `List` (sorted by name), `Search(query)`, `Duplicate` (name + " (copy)", secrets not copied), `Delete` (cascades vault secrets; `Conflict` while it is another profile's tunnel).
- `Descriptors(protocol)`: declarative editor fields (single source of truth for ranges).
- Groups: `ListGroups`, `CreateGroup(name, parent?)`, `RenameGroup`, `SetGroupParent`, `DeleteGroup` (its profiles move to the root).

### Sessions (`SessionApi`)

Session ids are `ulong`, process-unique, never 0.

- `Open(profileId) : Task<ulong>`: validates, starts connecting; everything else is reported as events. No connector for the profile's protocol (before the protocol phases land) = `Unsupported`. Abandoning the task does not cancel the open: find the session with `List()`.
- `Close(session)`: request to end; the session is asked to disconnect gracefully (protocol goodbye) and dropped after a 2 s grace period if it does not finish; a `Cancelled` event follows. A no-op if it already ended. `CloseAll()`.
- **Racing the end of a session is normal**: `Close`, `Resize`, `SetGrab`, `Action`, `Detach` are no-ops (no exception) for a session that ended; `SendInput`/`SendText` return `SessionGone`. Only `Attach` throws `NotFound` (the tab is stale).
- `SendInput(session, FfiInputEvent) : FfiInputResult`: never throws for a closing session. `FfiInputEvent` = `Key(Scancode, Extended, Down)`, `Pointer(X, Y, Buttons)`, `Wheel(Dx, Dy)`, `FocusLost`. Pointer moves coalesce (call on every move); other events keep order. `FfiInputResult` = `Queued`, `Coalesced`, `Dropped` (queue full: protocol stalled), `SessionGone`, `Rejected` (non-finite coordinates; `SendText` over 4096 chars).
- `SendText(session, text) : FfiInputResult`: typed Unicode text. A method parameter, not a record field: it may be a password typed into the remote session.
- `Resize(session, width, height, scale_percent)`: physical pixels (1..16384) and display scale (50..500). Consecutive resizes coalesce. `InvalidInput` otherwise.
- `SetGrab(session, bool)`: forwards the keyboard-grab flag to the protocol. The shell owns the actual hook (P05/P10).
- `Action(session, FfiSessionAction)`: `SendCtrlAltDel`, `RequestRefresh`.
- `List() : FfiSessionInfo[]` (`Id`, `ProfileId`, `State`), oldest first.

<a id="view-attach"></a>
**View attach.** A session always writes frames into a per-session view slot that discards them while no view is attached. `await Attach(session, viewHandle, width, height, scalePercent)` (async: P05 creates the D3D device and swap chain here, on the blocking pool, never on the UI thread) binds a native view (the `SwapChainPanel` pointer, ADR 0003), applies the geometry and requests a full refresh; `Detach(session)` unbinds (frames are dropped, the session keeps running; it only drops a reference, so it stays synchronous). `viewHandle` 0 is rejected. **Until P05** the sink created behind `Attach` discards pixels; P05 replaces `NullFrameSinkFactory` in `composition_root.rs` with the presenter-backed factory without changing this API. `ViewStats(session) : FfiViewStats?` (`Attached`, `Frames`, `PointerUpdates`, `Width`, `Height`) counts what reached an attached view; `null` once the slot is gone.

**View slot lifetime.** The slot is registered atomically with the session. It is freed when the session ends or `Close` is called, unless a view is still attached: then it stays until `Detach` (always detach when a tab goes away). After that `Attach` throws `NotFound`.

<a id="shutdown"></a>
**Shutdown.** `await core.Shutdown(timeoutMs) : Task<bool>` (also `sessions.Shutdown`): refuses new sessions (`Open` throws `Cancelled`), asks every session to disconnect gracefully, waits until they ended and their terminal events reached the listener, at most `timeoutMs` (capped at 60 s). `false` = something was still running at the deadline. Call it from the app's exit path before the process ends.

`FfiSessionState` = `Idle`, `OpeningTunnel`, `Connecting`, `TrustCheck`, `Authenticating`, `Connected`, `Reconnecting(Attempt, DelayMs)`, `Disconnected(Reason)`, `Cancelled`.

`FfiDisconnectReason { Code, Retryable, ServerText?, MessageKey }`; `FfiDisconnectCode` = `UserRequested`, `ServerClosed`, `NetworkLost`, `ConnectFailed`, `AuthFailed`, `TrustRejected`, `DowngradeBlocked`, `Timeout`, `ProtocolError`, `InvalidProfile`, `InternalError`. A panic in a session task ends only that session as `InternalError`.

### Prompts (`PromptApi`)

`Respond(session, promptId, FfiPromptResponse)` for secret-free answers; `RespondCredentials(session, promptId, username, password?, domain?, save)`, `RespondPassphrase(session, promptId, passphrase)`, `RespondKeyboardInteractive(session, promptId, answers[])` for secrets; `PendingCount()`.

`FfiPrompt` (in `PromptRaised`):

| Variant | Fields |
|---|---|
| `Credentials` | `Username`, `Fields[]` (`Password`, `Domain`), `Reason` (`Missing`, `Rejected`, `BindingChanged`) |
| `Trust` | `Decision: FfiTrustDecisionInfo` { `Kind` (`Unknown`, `Changed`, `Downgrade`), `Endpoint`, `Fingerprint?`, `OldFingerprint?`, `ChainValid?`, `StoredSecurity?`, `NegotiatedSecurity?` } |
| `ConfirmFirstConnect` | `Endpoint`, `Fingerprint` (never-seen host with a valid chain; one-time) |
| `KeyboardInteractive` | `Instructions: FfiServerText`, `Items[]` { `Text: FfiServerText`, `Echo` } |
| `Passphrase` | `KeyLabel` (a local file label) |
| `Message` | `Text: FfiServerText` |

`FfiPromptResponse`: `Trust(Choice)` with `FfiTrustChoice` = `Accept`, `Replace`, `Reject`; `Ack`; `Declined` (valid for every prompt; ends the attempt). It holds no secret.

Validation (errors keep the prompt pending unless it no longer exists): `NotFound` unknown/already answered/closed prompt; `InvalidInput` for another session's prompt, a wrong answer kind, a wrong number of answers, oversized values (username/domain 256, secrets 4096 chars), `Accept` on a `Changed`/`Downgrade` prompt (they need `Replace`, a deliberate second step; the Rust-side token never crosses the seam), `Replace` where there is nothing to replace.

`Save = true` stores the password in the vault bound to the profile's host/port/user (only when the username was not changed in the dialog). A later session with the same endpoint connects without a prompt; editing the host, port or user never replays it.

### Trust (`TrustApi`)

Pinning and replacing go through trust prompts. `Lookup(FfiTrustEndpoint) : Task<FfiTrustRecord?>` (`Endpoint`, `PinnedFingerprint?`, `PinnedFirstSeen?`, `PinConfirmed?`, `FirstConnectConfirmed?`, `StrongestSecurity?`; fingerprints are `FfiFingerprint` records with a `Display` string), `Forget(endpoint) : Task<bool>` (next connection asks again). `FfiTrustEndpoint { Protocol, Host, Port }`; the host is canonicalized (lowercase, no trailing dot or IPv6 brackets). Listing all trusted hosts is not exposed yet (the trusted-hosts page is P10).

### Settings (`SettingsApi`)

`Get() : FfiAppSettings`, `Update(FfiAppSettings) : FfiAppSettings` (applied onto the stored file; unknown keys survive), `WindowPlacement() : string?`, `SetWindowPlacement(string?)` (machine-local `state.toml`, opaque to the core, max 4096 chars). `FfiAppSettings { Theme, DefaultProtocol, LogLevel, UpdateCheckEnabled, MinidumpOptIn }`. Defaults are privacy preserving (no update check, no minidumps). A new log level applies at the next start; release builds log at `Info` at most.

## Events

`EventListener.OnEvent(FfiEvent)` is implemented by the shell and passed to `StartCore`.

Path: session I/O -> per-session latest-state slot + unbounded critical lane (the I/O loop never awaits) -> bus delivery thread -> unbounded queue -> **one** Rust delivery thread -> `OnEvent`. Calls never overlap and arrive in order. Marshal to the UI thread with `EventPump` (DispatcherQueue-driven). Exceptions thrown by `OnEvent` are caught, counted (`EventStats().ListenerErrors`) and never reach the core; the next event is still delivered.

| `FfiEvent` | Lane | Notes |
|---|---|---|
| `StateChanged(Session, State, Title?, Size?)` | state (latest wins) | Intermediate states may be skipped. `Title` is server text. A terminal state arrives after the terminal critical event. |
| `PromptRaised(Session, PromptId, Prompt)` | critical | Answer with `PromptApi.Respond`. |
| `PromptClosed(Session, PromptId)` | critical | Dismiss the dialog (session closed). |
| `TrustBlocked(Session, Endpoint, Kind)` | critical | Changed key / downgrade; details come as a `PromptRaised`. |
| `Reconnecting(Session, Attempt, MaxAttempts, DelayMs)` | critical | |
| `Disconnected(Session, Reason)` | critical, terminal | |
| `Cancelled(Session)` | critical, terminal | The user closed it. |
| `ProfilesChanged(Kind, ProfileId?)` | queue | `Saved`/`Deleted` with the id; `Reloaded`: re-query. Not tied to a session. |

Critical events are delivered exactly once, in order, never dropped, even when the listener is slow or blocked. While the listener is blocked, every event the bus forwards waits in one unbounded queue: the per-session latest-state slot collapses snapshots only until the bus thread forwards them (immediately, it never waits), so the queue grows with state changes (connect steps, title, size) and critical events. Both are rare by nature, not per-frame; frames never use this path. `EventStats()` = `Enqueued`, `Delivered`, `ListenerErrors`, `DeliveryPanics`, `DroppedState`, `CriticalPending`.

**Server text.** `FfiServerText { Text, Display, LabelKey }` is sanitized (control and bidi characters removed, length capped). Always render it with the label (`Display`, or `LabelKey` + `Text` when localizing) so it never looks like app UI.

## Secrets

- Secrets cross the seam **inbound only** and **only as plain method parameters**: `PromptApi.RespondCredentials(.. password ..)`, `RespondPassphrase`, `RespondKeyboardInteractive`, and typed text in `SessionApi.SendText`. They are moved into zeroizing `SecretString`s immediately. Nothing secret is ever returned, logged or put in an error.
- **Rule: no secret and no typed text is a field of any FFI record or enum.** Generated C# records print every field in `ToString()`, so such a field would leak through one log call. `NoSecretsInRecordsTests` enforces it by reflection over the generated types; keep it that way when adding types.
- A .NET `string` cannot be wiped; keep it as short-lived as possible.
- Passwords are never in profile files, state, trust or logs (canary tests in `redesk-core`).

## Errors

All exported calls that can fail throw `CoreException`, a flat set mirroring `redesk_core::ErrorCode` one to one. Every variant has `messageKey` (string-table key, e.g. `error.invalid_input`) and `detail`; `InvalidInput` also has `field` (`name`, `host`, `port`, `id`, `response`, ...). `detail` never contains secrets.

| Variant | `messageKey` | Typical cause |
|---|---|---|
| `NotFound` | `error.not_found` | unknown profile/session/prompt |
| `InvalidInput` | `error.invalid_input` | validation, malformed id, bad answer |
| `Io` | `error.io` | file write/read failed |
| `Corrupt` | `error.corrupt` | unreadable store file (moved aside) |
| `Secret` | `error.secret` | vault failure |
| `Conflict` | `error.conflict` | profile is another's tunnel; stale replace token |
| `Cancelled` | `error.cancelled` | work cancelled |
| `Unsupported` | `error.unsupported` | no connector for the protocol; test connector in a release build |
| `Internal` | `error.internal` | bug; a background task panicked |
| `Timeout` | `error.timeout` | |

Rust panics inside an exported function become `PanicException` (the app continues). Listener failures use `ListenerError` (`Failed`, `Unexpected`), which the generated glue produces for any managed exception.

## Build flavours

| Flavour | How | Contains |
|---|---|---|
| Release | default | the API above; **no** `Diag*`, **no** test connector |
| Diagnostics | `-p:RedeskDiagnostics=true` (default in Debug) | adds `Diag*`, the presenter probe, and the `test-connector` feature: `RegisterTestConnector(toml)`, `TestConnectorCounts(protocol)` |

`GenerateBindings.targets` builds each flavour into its own cargo target directory and generates bindings from that exact dll, so a release dll can never expose the loopback connector (release bindings contain no `TestConnector` symbol at all; verify with a grep on `Generated/*-release-diagfalse/redesk.cs`). Loopback scripts are TOML (`redesk_core::session::loopback::LoopbackConfig`): `protocol`, optional `[trust]`, `[[attempts]]` with `kind = "connect" | "fail_auth" | "fail_connect" | "panic"` (`connect` takes `end_after_ms`, `end_code`, `end_retryable`, `ignore_disconnect`).

## Versioning rule

- The contract is **additive only**: new methods, new records/variants appended, new optional fields are fine; removing, renaming or re-typing anything is a breaking change that needs a new module name and an ADR note.
- `CoreVersion()` / `RedeskCore.Version()` return the crate version (the app version at release). uniffi also verifies its contract version and per-function API checksums on first call; `NativeLibraryGuard` verifies the dll hash before that.
- Generated-code constraints to remember when adding variants: C# nests enum variants in the enum class, so a variant must not share a name with a field of a sibling variant and a field must not be named like its own variant.
- The session traits behind this API are provisional until P07 (VNC); the FFI types are designed not to change when they are stabilized.

## Tests

- Rust: unit tests for every conversion (`cargo test -p redesk-ffi`); `tests/core_flow.rs` drives `RedeskCore` through the loopback connector with a recording listener (needs `--features test-connector`). Standard command: `cargo test --workspace --all-features`.
- C# (`apps/windows/tests/Redesk.Ffi.Tests`): `ProfileApiTests` and `NoSecretsInRecordsTests` (both flavours), `SessionApiTests` (parallel opens, GC of the core wrapper, shutdown) and `EventDeliveryMinimizedTests` (diagnostics flavour). Run from `apps/windows`: `dotnet test --solution Redesk.slnx -c Debug -p:Platform=x64 -p:RedeskDiagnostics=true` (the form CI uses), and once with `-p:RedeskDiagnostics=false`.

### Opt-in self-tests (not in CI)

- **Stalled listener, CI-sized:** `EventDeliveryMinimizedTests` blocks the delivery thread for ~3 s while sessions open, run, take 20,000 inputs and close; it checks sessions stay connected, `SendInput` never blocks, and every terminal event arrives once after the unblock.
- **Minimized storm, 10 minutes (RT#8 success criterion):** on a perf machine run the Release + diagnostics app with the window minimized: `Redesk.exe --g1-storm=600 --out=storm-600.json` (10k events/s through the same `EventSink` and `EventPump`), while a loopback session stays open from the diagnostics page. Pass when emitted = delivered = handled, no sequence gaps, the session is still `Connected` at the end and private bytes grow by less than 20 MB after warm-up. Record the result next to the G1 evidence in ADR 0002.
