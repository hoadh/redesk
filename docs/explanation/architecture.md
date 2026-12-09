# System architecture

**Type:** Explanation. **Snapshot:** 2026-12-02 (Phase 07 VNC code done; hardware and live checks pending). Built today: the domain core, secrets, FFI, the C# glue with tests, the Windows platform layer (D3D11 presenter, input, clipboard text bridge, system events), and the VNC connector (P07). Not built: RDP connector (P06), SSH connector (P08), protocol clipboard exchange and file dialogs (P09, P10). Those parts appear below as **planned**.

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
      +--> protocol crates  (redesk-vnc: built in P07; redesk-rdp, redesk-ssh: stubs until P06, P08)
      +--> platform-windows (D3D11 presenter, input, clipboard, system events; P05)
```

Frames never cross the FFI or the event bus. A protocol pushes pixels straight into a `FrameSink` (see [data flow](#data-flow)).

## Crate dependency direction

| Crate | Depends on (verified in `Cargo.toml`) | Must not depend on |
|---|---|---|
| `redesk-ffi` | `redesk-core`, `redesk-secrets`, `redesk-rdp`, `redesk-vnc`, `redesk-ssh`, `redesk-term`, `platform-windows` | - |
| `redesk-core` | `redesk-secrets` | any protocol crate, `redesk-ffi` |
| `redesk-secrets` | none | `redesk-core` |
| `platform-windows` | `redesk-core` | `redesk-ffi`, protocol crates |
| `redesk-vnc` | `redesk-core`, `redesk-secrets` (verified in `Cargo.toml`) | `redesk-ffi`, `platform-windows`, other protocol crates |
| `redesk-rdp`, `redesk-ssh`, `redesk-term` | `redesk-core` (planned; stubs today) | `redesk-ffi`, `platform-windows`, each other (unless an ADR says so) |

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
       4. credentials: not resolved yet. `ctx` gets a lazy `CredentialSource`
       5. transport: TCP (keepalive 30 s idle, 10 s interval), or an SSH tunnel stream (planned P08)
       6. connector.connect(ctx)     ctx carries TrustHook, prompts, FrameSink, clipboard, events
            6a. protocol handshake up to the certificate or host key
            6b. TrustHook.check  (see below)  -- no credential is resolved or sent before this returns Proceed
            6c. if the security type sends a secret: `CredentialSource::resolve` (vault lookup bound
                to host:port:user, else prompt via `CredentialResolver`), then authentication
            6d. protocol session is active
       7. commit_security (raise the strongest-security memory after a successful connect)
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
  -> on Proceed: raise the strongest-security memory for this endpoint (P07: done here, so a
     wrong password later cannot skip it)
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

## Windows platform layer (P05)

`core/crates/platform-windows` holds the native Windows code. `redesk-ffi/src/shell/windows_shell/` wires it to the WinUI shell. Non-Windows hosts use `NullShell`, which accepts every call and draws nothing.

### Presenter pipeline

```
protocol thread
  -> FrameSink::update(dirty rects)         bounds-checked copy into the CPU canvas (short lock)
  -> render thread (one wake per vsync)
       take_changes -> copy to scratch -> upload dirty region to canvas texture
       -> quad.hlsl (scaling, letterbox) -> cursor overlay -> Present
  -> DXGI composition swapchain
  -> SwapChainPanel (bound on the UI thread)
```

| Part | Source | Role |
|---|---|---|
| Canvas | `presenter/canvas.rs` | CPU source of truth. Updates between two presents coalesce into one upload. |
| Scaling | `presenter/scaling.rs`, `shaders/quad.hlsl` | Fit (letterbox), actual size with pan, remote-resize 1:1. |
| Shaders | `build.rs` | `fxc.exe` compiles `quad.hlsl` to DXBC at build time. No runtime `d3dcompiler` dependency. |
| Device pool | `presenter/device_pool.rs` | One refcounted `SharedDevice` per adapter kind (hardware, WARP for tests). Created off the UI thread (`prewarm`). A generation counter signals adapter change. |
| Immediate context | `presenter/d3d11_device.rs` | Used only under `SharedDevice::lock_context()`. Never held across `Present`. |
| View epochs | `presenter/view_epoch.rs` | Each attach starts a new epoch. The render thread presents only for a live epoch (`try_begin_present`). Stale work is rejected. |
| Render thread | `presenter/render_thread.rs` | Waits on the frame-latency object, uploads, presents, samples DXGI stats. |
| Render supervisor | `presenter/render_supervisor.rs` | Catches a panic, rebuilds GPU state from the CPU canvas, restarts once. A second panic marks the view `Failed`. The session keeps running. |
| Device lost | `presenter/device_lost.rs` | Detects removal HRESULTs, a failed `GetDeviceRemovedReason`, or a pool generation change. Target: back on screen within 1 s. |
| Cursor overlay | `presenter/cursor_overlay.rs` | Software pointer (ADR 0003, option b), drawn as an alpha-blended quad after the canvas. |

### Panel binding and the UI thread

`SwapChainPanel` calls must run on the UI thread. A session view attaches in two steps.

| Step | Thread | Call | Effect |
|---|---|---|---|
| 1 | Async, off the UI thread | `PrepareView` | Creates the presenter view and its device. |
| 2 | UI thread (`Loaded`) | `BindPanel` | Binds the swapchain (`SetSwapChain`) and starts the render thread. |

Detach (`Unloaded`) runs on the UI thread. It stops the render thread, quiesces the view (up to 500 ms, then forces), and calls `SetSwapChain(null)`.

When a render thread needs UI work (re-bind after device loss, or clear a panel of a view dropped off the UI thread), it calls `UiDispatcher::post`. The shell enqueues a token on the `DispatcherQueue`. The UI thread calls back `RunUiJob(token)`. Closures do not cross the FFI; only tokens do.

### Input path

```
Windowed:  XAML PreviewKeyDown/Up (Handled)
             -> OS scancode + extended flag
             -> os_to_wire()                    (shell/windows_shell/view.rs)
             -> InputEvent::Key { scancode, extended, down, text }
             -> session input queue

Grab (fullscreen or explicit):
  WH_KEYBOARD_LL thread                         (input/keyboard_hook.rs)
    callback: copy the event into a bounded channel, decide swallow, return
    consumer: grab policy (release hotkey, pressed-key tracker) -> session input queue
```

| Rule | Detail | Source |
|---|---|---|
| Hook callback does little work | It posts the event. The release hotkey is detected on the consumer side. | `input/keyboard_hook.rs`, `input/grab_policy.rs` |
| Swallow only while grab is on and the target is foreground | Other keys pass through. | `keyboard_hook.rs`, `decide()` |
| Full channel drops events | Count kept in `dropped_events()`. | `keyboard_hook.rs` |
| Release hotkey | Default Ctrl+Alt+Home. Ends the grab. | `grab_policy.rs` |
| Text | `ToUnicodeEx` with flag `0x4`, so keyboard state does not change. | `input/text_resolution.rs` |
| Pointer | View DIP coordinates map to remote pixels and clamp to the desktop. A press in the letterbox is dropped. Releases are never dropped. | `input/pointer.rs` |
| Stuck keys | Pressed-key tracker releases held keys on focus loss, grab release, or session switch. | `input/key_state_tracker.rs` |

SAS (Ctrl+Alt+Del) and Win+L cannot be hooked. They reach the remote side only through a toolbar action.

### Clipboard focus routing

The clipboard bridge (`clipboard/mod.rs`) runs one STA thread with a message-only window.

- A local clipboard change is announced **only to the focused session**. Background sessions never see it or read it.
- On focus change, the last eligible local text is offered to the newly focused session.
- Remote text is written locally only when the focused session sends it. It is written as `CF_UNICODETEXT`.
- Content with an exclusion marker is never forwarded. Markers: `ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory = 0`, and `Clipboard Viewer Ignore`. An unreadable history marker counts as excluded.
- Writes from redesk set `CanIncludeInClipboardHistory = 0` and `CanUploadToCloudClipboard = 0`.
- All formats are rendered immediately. No delayed-render format survives exit.
- An echo guard (sequence number and ownership flag) keeps redesk's own writes from returning as changes.

### System events

`system_events.rs` runs a thread with a hidden **top-level** window. A message-only window does not receive the broadcasts.

| Source | Event |
|---|---|
| `WM_POWERBROADCAST` | `Suspend`, `Resume` |
| `WM_DISPLAYCHANGE` | `DisplayChanged` |
| `NotifyNetworkConnectivityHintChange` | `NetworkChanged` (debounced) |
| DXGI adapters-changed event (`adapter_watch.rs`) | `AdapterChanged`: device pool rebuilds, views rebind |

`monitors.rs` reports bounds, work area, and effective DPI. `keyboard_layout.rs` gives the KLID for RDP client info.

### Panic containment

Every native entry point runs under `panic_guard`: the LL hook proc, every WndProc (`guard_wndproc`), the clipboard window, and every thread entry (`spawn_guarded`). A panic is logged and contained. It does not unwind across an OS or FFI boundary.

### Shutdown order

`WindowsPlatform::shutdown()` runs these stages in order. It is idempotent.

| # | Stage | Action |
|---|---|---|
| 1 | `CancelSessions` | Sessions cancel. System events stop right after this stage. |
| 2 | `JoinRenderThreads` | Render threads join. |
| 3 | `DetachViews` | Views detach on the UI thread. |
| 4 | `ReleaseDevice` | Device pool releases the D3D device. |
| 5 | `RuntimeShutdown` | Runtime shuts down. |
| 6 | `UninstallHooks` | LL hook uninstalls. |
| 7 | `RevokeClipboard` | Clipboard ownership is revoked. |

A panicking stage is logged. The remaining stages still run.

### Minidumps (opt-in)

`minidump.rs` writes a local dump only when `minidump_opt_in` is set. Nothing is uploaded. Dumps hold thread stacks, not heap. See the [threat model](./threat-model.md) for residual risk.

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
- **Traits are stable since 2026-12-10.** They were provisional until a second real connector existed. VNC (P07) was that connector. Its needs changed `ConnectContext` (lazy `CredentialSource`, `reopen`) and added a security-only trust check. The FFI types did not change except for the new VNC settings fields. Rules for connector authors and for changing the traits: [connector contract](../reference/connector-contract.md), [ADR 0002](./decisions/0002-ffi-uniffi-0-32.md#core-trait-stability-p04-2026-12-10).
- **Rule of two.** `PlatformServices` holds only what a second consumer needs: frame sinks, clipboard, and system events.
- **Additive schema.** Older builds read and write newer files without data loss. Breaking changes need a new file kind and a migration ([registry](../reference/profile-schema-registry.md#migration)).
- **`unsafe` is confined.** `redesk-core` forbids it. `redesk-secrets` denies it, except the opt-in module `credential_manager_store.rs` (Win32 calls). `redesk-ffi` and `platform-windows` may use it. See [code standards](../reference/code-standards.md).

## Not built yet

| Part | Phase | Note |
|---|---|---|
| RDP and SSH connectors and transports | P06, P08 | Test connector covers the session path today. VNC is built (P07): [VNC session](./vnc-session.md). |
| Protocol clipboard exchange (connector side) | P09 | Native text bridge is built; see [clipboard focus routing](#clipboard-focus-routing). |
| Trusted-hosts page, file dialogs, `.rdp` import | P10 | |
| Update channel and installer | P12 | |

## Related

- [Threat model](./threat-model.md)
- [FFI API](../reference/ffi-api.md)
- [Profile schema registry](../reference/profile-schema-registry.md)
- [Codebase summary](../reference/codebase-summary.md)
- [Decisions](./decisions/): ADRs 0001-0008
