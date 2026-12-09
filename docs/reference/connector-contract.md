# Connector contract

**Type:** Reference. The rules a protocol connector (RDP, SSH, VNC) follows when it plugs into the session layer of `redesk-core`. Source: `core/crates/redesk-core/src/session/`.

**Status:** Stable since 2026-12-10 (Phase 04). Two real connectors use it: VNC (`redesk-vnc`) and the loopback test connector. Change rules are at the end of this page.

## Types

| Type | File | Role |
|---|---|---|
| `ProtocolConnector` | `traits.rs` | Opens sessions of one protocol. One instance per protocol, registered with the manager. |
| `ActiveSession` | `traits.rs` | An established session. `run` drives it until it ends. |
| `SessionControl` | `traits.rs` | Non-blocking handle for input, resize, actions and disconnect while `run` runs. |
| `FrameSink` | `traits.rs` | Receives pixels and pointer shapes. Frames never use the event bus or the FFI. |
| `ConnectContext` | `connect_context.rs` | Everything one connect attempt gets. |
| `InputEvent`, `ControlMsg`, `SessionAction`, `ViewGeometry` | `input.rs` | Input from the view and session commands. |
| `Transport`, `ConnectTarget`, `Via`, `TransportOpener`, `TunnelProvider` | `transport.rs` | Byte streams and where they go. |
| `SessionError`, `DisconnectReason`, `DisconnectCode` | `state.rs` | How a connect or a session ends. |

## Connect: the order of steps

`ProtocolConnector::connect(ctx)` runs from a fresh transport to an established session.

1. Use `ctx.transport`. It is already open (direct TCP with keepalive, or a tunnel stream).
2. Use `ctx.target.server_name` for TLS SNI, certificate name checks and SPNs. Never use the socket address: a tunnel stream has none that means anything.
3. Run the trust check **after** TLS or the key exchange and **before** any secret is sent:
   - with a certificate or host key: `ctx.trust.check(TrustCheckInput { presented, chain, negotiated })`;
   - without one (VNC None or VNC auth): `ctx.trust.check_security_only(level)`.

   On `TrustVerdict::Abort(err)`, return `err` at once.
4. Call `ctx.events.authenticating()` just before credentials go out. It is idempotent, so call it again for each round of a multi-round login.
5. Call `ctx.credentials.resolve()` only if the negotiated method sends a secret. VNC None and SSH agent auth never call it. The first call reads the vault entry bound to the current host, port and user, or prompts. Later calls return the cached value. If the server rejects the secret, call `ctx.credentials.forget()`, so the next attempt asks again.
6. If the negotiation cannot back out of a choice, open a fresh connection to the same target with `ctx.reopen.open()`. The VNC VeNCrypt restart does this.
7. Report the remote title with `ctx.events.set_title(raw)` (sanitized there, it is server text) and the remote size with `ctx.events.set_size(w, h)`.
8. Return a `Box<dyn ActiveSession>`.

The driver drops the connect future when the user closes the session. Nothing is established yet, so no goodbye is needed. `ctx.cancel` is only for helper tasks the connector spawned itself.

Prompts the connector raises itself (keyboard-interactive, passphrase) go through `ctx.prompts.ask(prompt)`. They are scoped to the session and cancelled when it closes.

## Running session

- `ActiveSession::control()` returns an `Arc<dyn SessionControl>`. Its methods **only enqueue**: the driver calls them on its own task. Pointer moves are coalesced in the core's `ControlQueue` before they reach the session.
- `SessionControl::disconnect()` asks for a graceful end: RDP disconnect PDU, SSH `disconnect`, or VNC close. It is idempotent. `run` then ends promptly with a reason. The driver waits `SessionManagerConfig::close_grace`, then drops `run`.
- Dropping the `run` future must tear the session down. Do not rely on code after an `await` in `run`.
- `run` returns a `DisconnectReason`. A clean close by the server is `ServerClosed`. A transport error is `NetworkLost`, or `Timeout` if it timed out.

## Frames

- `FrameSink` methods are called on the protocol's I/O task and must not block. The sink copies what it needs before it returns.
- Call `set_size(w, h)` before the first `update` and on every remote resize.
- `update(rects, FrameSource::Bgra { width, height, stride, data })` passes the whole surface plus the dirty rectangles.
- `pointer(PointerUpdate::Bitmap { .. })` takes premultiplied BGRA. `Default` is the platform arrow, `Hidden` hides the pointer.

## Input

- `InputEvent::Key { scancode, extended, down, text }` sends set-1 scancodes in the wire convention. `text` holds the character the key-down produced, using the local layout and modifiers (Shift, Caps Lock, AltGr, a composed dead key). Both keyboard paths fill it.
  - Scancode protocols (RDP) ignore `text`.
  - Keysym protocols (VNC) send `text`. Sending the scancode's US keysym instead breaks servers that map keysyms only. Passwords with capitals or symbols then fail on macOS.
- `InputEvent::Pointer` positions are in remote pixels. `Wheel` deltas are platform notches (120 per notch). `Text` is typed text with no key. `FocusLost` means: release every held key and button.
- `SessionAction`: `SendCtrlAltDel`, `SetGrab(bool)` (the shell owns the grab; a protocol may ignore it), `RequestRefresh` (full frame after a view re-attach).
- `InputEvent`, `ControlMsg`, `SessionAction`, `Via`, `SystemEvent` and `DisconnectCode` are `#[non_exhaustive]`. A connector's `match` needs a `_` arm that ignores unknown variants.

## Errors

- `SessionError::new(code, detail)`: `detail` goes to the log only, never to the UI.
- `.non_retryable()` is for anything a retry cannot fix: policy refusals and protocol errors.
- `.with_message_key("disconnect.<protocol>.<reason>")` sets a more specific UI text than the code's default. The key must exist in the UI string table (`apps/windows/src/Redesk.App/Services/MessageKeys.cs`) and in the protocol's explanation page.
- Text that comes from the server travels as `ServerText` (`DisconnectReason::with_server_text`). It is sanitized and shown with a "Message from server" label.
- Decisive codes (`UserRequested`, `AuthFailed`, `TrustRejected`, `DowngradeBlocked`) are never retried, whatever the retry flag says. Only `NetworkLost`, `ConnectFailed` and `Timeout` are retryable by default.

## Platform services

- `ctx.frames`: the sink of the view the session was opened in.
- `ctx.clipboard`: already scoped to this session. Only the focused session sees local changes (`on_local_change`). Clipboard text is a `SecretString`; never log it.
- `ctx.system_events`: a receiver for power, network, display and adapter events. The driver already reconnects on `Resume` and `NetworkChanged`. Use the receiver only for protocol-level reactions, for example a new RDP monitor layout on `DisplayChanged`.

## Change rules

The contract is additive (see [ADR 0002, core trait stability](../explanation/decisions/0002-ffi-uniffi-0-32.md#core-trait-stability-p04-2026-12-10)):

- Allowed in a reviewed PR: a new `#[non_exhaustive]` variant, a new `ConnectContext` field, a new trait method with a default body, a new helper on `SessionEvents`.
- Needs an ADR 0002 note: removing, renaming or changing the meaning of a member, or a new required trait method.
- Rule of two: a member exists only while a connector or the driver uses it.

## Related

- [Architecture](../explanation/architecture.md)
- [VNC session](../explanation/vnc-session.md): the first full connector
- [FFI API](./ffi-api.md)
- [Threat model](../explanation/threat-model.md)
