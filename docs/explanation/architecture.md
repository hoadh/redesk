# System architecture

**Type:** Explanation. **Snapshot:** 2026-12-01 (end of Phase 04 core and FFI; Phase 03 spike done). Built today: the domain core, secrets, FFI, and the C# glue with tests. Not built: protocol connectors (RDP P06, VNC P07, SSH P08), the D3D11 presenter (P05), and the real clipboard and file dialogs (P09, P10). Those parts appear below as **planned**.

## Shape

redesk is a Rust core behind one FFI seam. A WinUI 3 (C#) shell calls the core.

```
apps/windows (WinUI 3, C#)                 Redesk.Core.Bindings (generated C#, never committed)
      |  calls / EventListener.OnEvent          ^ generated from redesk_ffi.dll (ADR 0002)
      v                                          |
core/crates/redesk-ffi   (the only exported seam: CoreApi, ProfileApi, SessionApi, PromptApi,
      |                   TrustApi, SettingsApi, EventsApi, diagnostics in diag builds)
      v
core/crates/redesk-core  (domain: profiles, trust, prompts, session manager, event bus,
      |                   settings, logging)
      +--> redesk-secrets   (Credential Manager, host-bound keys, Secret<T>)
      +--> protocol crates  (redesk-rdp, redesk-vnc, redesk-ssh: stubs until P06-P08)
      +--> platform-windows (Win32 presenter spike; D3D11 presenter lands in P05)
```

Frames never cross the FFI or the event bus. A protocol pushes pixels straight into a `FrameSink` (see [data flow](#data-flow)).

## Crate dependency direction

| Crate | Depends on (verified in `Cargo.toml`) | Must not depend on |
|---|---|---|
| `redesk-ffi` | `redesk-core`, `redesk-secrets`, `redesk-rdp`, `redesk-vnc`, `redesk-ssh`, `redesk-term`, `platform-windows` | - |
| `redesk-core` | `redesk-secrets` | any protocol crate, `redesk-ffi` |
| `redesk-secrets` | none | `redesk-core` |
| `platform-windows` | `redesk-core` | `redesk-ffi`, protocol crates |
| `redesk-rdp`, `redesk-vnc`, `redesk-ssh`, `redesk-term` | `redesk-core` (planned; stubs today) | `redesk-ffi`, `platform-windows`, each other (unless an ADR says so) |

Rule: **never `core -> protocol`.** The domain crate defines traits. Protocol crates implement them. Review and CODEOWNERS enforce this. No automated edge check exists yet.

## `redesk-core` modules

| Module | Role | Main types |
|---|---|---|
| `error` | One flat error type. Each variant has a message key. | `RedeskError`, `ErrorCode` |
| `ids` | Typed ids. Profile and group ids are UUIDs; session and prompt ids are `u64`. | `ProfileId`, `GroupId`, `SessionId`, `PromptId` |
| `paths` | App directories. `AppPaths` never reads env in tests. | `AppPaths` |
| `atomic_file` | Temp file, rename with retry, quarantine. | `write_atomic`, `load_or_default`, `move_aside` |
| `profile` | Profile model, schema, store, groups, validation, setting descriptors. | `Profile`, `ProfileStore`, `GroupStore`, `ProfileService` (in `session/`) |
| `trust` | Fingerprints, pins, security memory, decision table. | `TrustStore`, `Fingerprint`, `TrustEndpoint`, `decide`, `resolve` |
| `prompt` | Typed prompts, broker, server-text sanitizer. | `PromptBroker`, `Prompt`, `ServerText` |
| `session` | Session manager, per-session driver, state, reconnect, credentials, trust hook, input queue, loopback test connector. | `SessionManager`, `ProtocolConnector`, `ActiveSession`, `FrameSink`, `TrustHook` |
| `events` | Event bus: latest-state slot and critical lane per session. | `EventBus`, `SessionPublisher`, `Critical`, `StateSnapshot` |
| `logging` | Rolling daily file, redaction, panic hook. | `LogConfig`, `install_panic_hook`, `scrub_text` |
| `settings` | `settings.toml` model. | `AppSettings` |
| `local_state` | `state.toml` model. | `LocalState` |

`session/` is the largest module. Key files: `manager.rs` (open, close, supervisor), `driver.rs` (credentials, transport, connect, run, reconnect), `trust_hook.rs`, `credentials.rs`, `prompt_router.rs`, `profile_service.rs` (vault cascade on save and delete), `blocking.rs` (`off_thread` onto the Tokio blocking pool).

## Secrets and FFI layers

- **`redesk-secrets`** holds the secret types and the `SecretStore` trait. `Secret<T>` zeroizes and redacts. Keys bind each secret to profile, field, and endpoint. Backends: Credential Manager (Windows) and an in-memory store (tests). Security rules: [ADR 0004](./decisions/0004-secrets-credential-manager.md).
- **`redesk-ffi`** exports one object per area (`CoreApi`, `ProfileApi`, `SessionApi`, `PromptApi`, `TrustApi`, `SettingsApi`, `EventsApi`). `composition_root.rs` wires the stores and services. Diagnostics exist only in diagnostics builds. Contract: [FFI API](../reference/ffi-api.md). File layout: [codebase summary](../reference/codebase-summary.md#redesk-ffi-source-layout).

## Data flow

### Opening a session

```
C# SessionApi.Open(profileId)                      (async; run on the blocking pool)
  -> SessionManager.open_with_hook
       1. load profile from ProfileStore (no secrets)
       2. allocate SessionId, register view slot and bus publisher
       3. spawn supervisor (publishes terminal events) and driver (does the work)
  -> driver.attempt
       4. credentials: vault lookup bound to host:port:user, else prompt (`CredentialResolver`)
       5. transport: TCP, or an SSH tunnel stream (planned P08)
       6. connector.connect(ctx)     ctx carries TrustHook, prompts, FrameSink, clipboard, events
            6a. protocol handshake up to the certificate or host key
            6b. TrustHook.check  (see below)  -- no credential is sent before this returns Proceed
            6c. authentication, then the protocol session is active
       7. commit_security (raise the strongest-security memory)
       8. state Connected; drive(run) until end or cancel
       9. on failure: ReconnectPolicy decides; decisive reasons stop at once
```

`open` returns the id at once. Progress arrives as events. Abandoning the C# task does not cancel the open.

### Trust check (inside step 6b)

```
presented fingerprint + chain verdict + negotiated security
  -> decide(TrustInput, stored record)          pure function, no I/O
       Trusted                      -> Proceed, no prompt
       ConfirmFirstConnect / Unknown -> prompt (critical lane) -> resolve(choice)
       Changed / Downgrade          -> TrustBlocked event, then prompt with ReplaceToken
  -> apply StoreUpdate on the blocking pool (pin, confirmation, or replace)
  -> Proceed, or Abort (fail closed; every other path aborts too)
```

The rules and their order are in [threat model](./threat-model.md#31-trust-and-server-identity) and the module docs of `trust/trust_decision.rs`.

### Prompts

`SessionPrompts.ask` (wrapping `PromptBroker`) registers a pending prompt and raises it through `PromptRouter`. The router sends a critical event to the **owning session's** lane. `respond` checks prompt id, session, and answer kind. A wrong answer keeps the prompt pending. A dropped `ask` future removes it and notifies the sink (`PromptClosed`).

### Events

```
session I/O (never awaits delivery)
  -> SessionPublisher.publish_state(S)     latest-wins slot, overwrites the last snapshot
  -> SessionPublisher.send_critical(C)     unbounded FIFO, never dropped
  -> EventBus delivery thread              one thread; swaps the slot, drains criticals
  -> FfiBusSink -> EventSink (unbounded)   Rust side of the FFI queue
  -> one Rust delivery thread              calls EventListener.OnEvent; calls never overlap
  -> C# OnEvent                            catches exceptions; the next event still arrives
  -> EventPump (DispatcherQueue)           marshals to the UI thread
```

Within one session, criticals arrive in send order. A state snapshot may skip intermediate values. A terminal state arrives after the terminal critical event. Known limit: the FFI queue is unbounded, so the "latest state only" rule holds in the bus but not after the FFI sink (threat model R5).

### Shutdown

`RedeskCore.Shutdown(timeoutMs)` refuses new sessions, asks each session to disconnect, waits for their terminal events to reach the listener, and gives up at the timeout (capped at 60 s). `Close` gives each session a 2 s grace period. A dropped core closes sessions without waiting.

## Threading and blocking rules

| Rule | Why | Where |
|---|---|---|
| No exported FFI call blocks for more than ~1 ms. | UI thread safety. | [FFI blocking classes](../reference/ffi-api.md#blocking-classes) |
| Disk, vault, and store-lock work runs on the blocking pool (`off_thread`). | One slow fsync must not stall other sessions on the shared workers. | `session/blocking.rs`, `redesk-ffi/src/blocking.rs` |
| The session I/O loop never awaits event delivery or bus space. | A minimized window must not stall protocol I/O. | `events/bus.rs` |
| A panic ends only its session (`InternalError`). | One bad protocol must not end the app. | `session/manager.rs` supervisor |
| Session tests use paused time only with `inline_blocking`. | Blocking-pool work does not advance the paused clock. | [Code standards](../reference/code-standards.md#rust-core) |
| Software H.264 decode runs on a dedicated thread, not a Tokio worker (planned P09). | The G2a spike found `H264Decoder::decode` blocks the caller. | [ADR 0001](./decisions/0001-rdp-engine-ironrdp.md) |

## On-disk files

| File | Location | Holds | Detail |
|---|---|---|---|
| `profiles\{uuid}.toml` | `%APPDATA%\redesk` | Profiles, no secrets | [Registry](../reference/profile-schema-registry.md) |
| `groups.toml` | `%APPDATA%\redesk` | Profile groups | Registry |
| `trusted-certs.toml` | `%APPDATA%\redesk` | Pins, first-connect confirmations, security memory | Registry |
| `settings.toml` | `%APPDATA%\redesk` | App preferences | Registry |
| `known_hosts` | `%APPDATA%\redesk` | SSH host keys (reserved, P08) | Registry |
| `state.toml` | `%LOCALAPPDATA%\redesk` | Last connection time, window placement | Registry |
| `logs\redesk.YYYY-MM-DD.log` | `%LOCALAPPDATA%\redesk` | Redacted logs, seven days | [Threat model T15](./threat-model.md#33-secrets) |
| `logs\redesk-panic.log` | `%LOCALAPPDATA%\redesk` | Redacted panic records | T16 |
| Credential Manager entries | Windows vault, local machine | Passwords, passphrases, tokens | [ADR 0004](./decisions/0004-secrets-credential-manager.md) |

## Spike location

`spikes/ironrdp-capability/` is the Phase 03 capability harness for [ADR 0001](./decisions/0001-rdp-engine-ironrdp.md). It is a standalone Cargo project. It is **not** a member of `core/`, has its own `Cargo.lock`, and is never shipped. Delete it after Phase 06 merges. Results: `plans/261127-1912-redesk-windows-client/reports/g2a-ironrdp-capability-results.md`.

## Design choices

- **Core stays portable.** A macOS client can reuse `redesk-core`. Windows APIs live only in `redesk-secrets/credential_manager_store.rs`, `platform-windows`, and the shell.
- **Traits are provisional until P07.** `ProtocolConnector`, `ActiveSession`, and `FrameSink` change until VNC lands. The FFI types are designed not to change when they stabilize.
- **Rule of two.** `PlatformServices` holds only what a second consumer needs: frame sinks, clipboard, and system events.
- **Additive schema.** Older builds read and write newer files without data loss. Breaking changes need a new file kind and a migration ([registry](../reference/profile-schema-registry.md#migration)).
- **`unsafe` is confined.** `redesk-core` forbids it. `redesk-secrets` denies it, except the opt-in module `credential_manager_store.rs` (Win32 calls). `redesk-ffi` and `platform-windows` may use it. See [code standards](../reference/code-standards.md).

## Not built yet

| Part | Phase | Note |
|---|---|---|
| RDP, VNC, SSH connectors and transports | P06-P08 | Test connector covers the session path today. |
| D3D11 presenter and `NullFrameSinkFactory` replacement | P05 | `Attach` binds a view but drops pixels until then. |
| Clipboard exchange | P09 | `NoClipboard` today. |
| Trusted-hosts page, file dialogs, `.rdp` import | P10 | |
| Update channel and installer | P12 | |

## Related

- [Threat model](./threat-model.md)
- [FFI API](../reference/ffi-api.md)
- [Profile schema registry](../reference/profile-schema-registry.md)
- [Codebase summary](../reference/codebase-summary.md)
- [Decisions](./decisions/): ADRs 0001-0008
