# VNC session (redesk-vnc)

**Type:** Explanation. **Snapshot:** 2026-12-02 (P07 code). Why the VNC client works the way it does. For settings see the [profile schema](../reference/profile-schema-registry.md#vnc-active-when-protocol--vnc), for the seam see the [FFI API](../reference/ffi-api.md). To run the live tests see [run VNC integration tests](../how-to/run-vnc-integration-tests.md).

## Clean room

`redesk-vnc` is a clean-room RFB client (ADR 0005). It follows RFC 6143 and the public rfbproto spec (VeNCrypt, ExtendedDesktopSize, Extended Clipboard, QEMU Extended Key). No TigerVNC, x11vnc, libvncserver or Remmina code was read or used.

TigerVNC and x11vnc run only as GPL **test fixtures** in Docker (`tests/servers/vnc`). They are never linked or shipped.

`vnc-rs` (MIT OR Apache-2.0) was checked as a possible base. The team did not copy code from it, so there is no attribution entry. Re-check its license at a pinned commit before any copy.

## Layers

| Module | Role |
|---|---|
| `connector.rs` | `VncConnector` (`ProtocolConnector`). Adapts `ConnectContext` to the security layer. |
| `handshake.rs` | Version (3.3, 3.7, 3.8), security list, the one VeNCrypt restart. |
| `security/` | `mod.rs` (policy, None, VNC auth), `vnc_des.rs`, `vencrypt.rs`, `tls.rs` (capturing verifier). |
| `init.rs` | ClientInit, ServerInit, SetPixelFormat (BGRX), SetEncodings. |
| `session.rs` | Reader task (decode, `FrameSink`) and main loop (input, resize, clipboard, pacing). |
| `server_messages.rs`, `client_messages.rs` | Wire codecs. |
| `encodings/` | Decoders: Raw, CopyRect, Hextile, ZRLE, Tight (+ filters, JPEG), Cursor, DesktopSize, LastRect. |
| `zlib_stream.rs`, `framebuffer.rs`, `limits.rs` | Bounded inflate, canvas with checked bounds, size caps. |
| `input_mapper.rs`, `keysym.rs` | `InputEvent` to keysyms, pointer masks, QEMU extended key. |
| `clipboard.rs` | Legacy cut text and Extended Clipboard. |
| `quality_presets.rs` | One table: preset to `SetEncodings`. |
| `error_map.rs` | `VncError` to `SessionError` and `DisconnectReason`. |

The reader runs in its own task. A half-read message is never cancelled by a `select!` branch. The main loop owns the write half.

## Connect sequence

1. Open the transport. Direct TCP gets keepalive (see [transport](#transport)).
2. Exchange the protocol version and read the security list.
3. Pick one security type (policy below).
4. Run the trust check for that type.
5. Resolve credentials, only if the type sends a secret.
6. Send the secret. Then ClientInit, ServerInit, SetPixelFormat, SetEncodings.
7. Run the session loop.

Reconnect is the driver's job, not the VNC crate's.

## Security policy

| Server offers | Result |
|---|---|
| VeNCrypt (19) | Chosen first. Subtype rules below. |
| VNC auth (2) | Used only through an SSH tunnel (`target.via` = Tunnel) or with `allow_unencrypted = true`. Otherwise refused with `disconnect.vnc.unencrypted_refused`. |
| None (1) | Used only when the profile has `auth = "none"`. Otherwise refused with `disconnect.vnc.auth_stripped` (a man in the middle can remove authentication this way). |
| X509None (260) in a password profile | Refused, same key as above. |
| TLSNone, TLSVnc, TLSPlain (257..259) only | Refused with `disconnect.vnc.anon_tls_unsupported`. rustls has no anonymous key exchange. |
| Plain (256) | Refused with `disconnect.vnc.plain_refused`. The password would travel without TLS. |
| Apple types only (30 and up, macOS Screen Sharing without its VNC password option) | `ProtocolError` with `disconnect.vnc.apple_auth_only`. |
| Tight (16), RA2, SASL | Unsupported (`ProtocolError`). |

VeNCrypt subtype order:

| Profile | Order |
|---|---|
| `auth = "none"` | X509None first if offered. |
| Profile has a user name | X509Plain, then X509Vnc. |
| No user name | X509Vnc, then X509Plain. |

### VeNCrypt restart (H1)

RFB cannot leave type 19 after it is chosen. Some servers offer `TLSVnc,VncAuth` by default (the review cites a TigerVNC build with GnuTLS). With no fallback, that list fails. The test fixture on port 15908 offers the same list.

When all of these hold, the client closes the connection and opens a new one (`ConnectContext::reopen`):

- The VeNCrypt subtype list has no X509 subtype.
- The top-level list also offers an allowed type (VncAuth with tunnel or `allow_unencrypted`, or None with `auth = "none"`).

The second run skips type 19. It happens at most once. It runs before TLS, before any trust call and before any credential. The downgrade memory still applies to the second run (see below).

Fixture: `SECURITY=TLSVnc,VncAuth` on port 15908.

## Trust and credentials order

| Path | Order |
|---|---|
| X509 (VeNCrypt) | TLS handshake with a capturing verifier. Chain validation runs on `spawn_blocking`. Then `TrustHook::check` (pin, first connect, downgrade memory). Then credentials. Then send. |
| VNC auth | `TrustHook::check_security_only(VncAuth)`. Then credentials. Then the selection byte and the challenge response. |
| None | `TrustHook::check_security_only(None)`. No credential is resolved. No secret is sent. |

Details:

* **Capturing verifier.** The rustls verifier records the leaf DER and whether the platform chain validated (`rustls-platform-verifier`: CryptoAPI on Windows, webpki elsewhere). It lets the handshake finish. Handshake signatures are still checked inline. Chain validation is deferred so that revocation checks do not block a Tokio worker.
* **Security-only decision.** Types without a certificate have nothing to pin. `trust::decide_security_only` applies only the downgrade rule: weaker than the stored strongest level gives `Downgrade`.
* **Early commit.** When a certificate passes trust, `TrustHook::check` records the negotiated level at once. This closes the gap where a wrong password left no memory of X509. The driver also commits after a full connect. Only a `Proceed` commits.
* **Lazy credentials.** `ConnectContext.credentials` is a `CredentialSource`. It resolves only after the trust decision and only for types that send a secret. The VNC auth path resolves before the selection byte is sent. The server sends its challenge right after the selection, and a prompt open at that point could time out.
* **Trust prompt first.** A session with a new certificate shows the trust prompt before the credentials prompt.

## Failure messages

Policy refusals are `TrustRejected` (`apple_auth_only`: `ProtocolError`) and not retryable. The UI shows `message_key`. The log keeps `detail` (the driver logs both on connect failure).

| Key | Meaning for the user |
|---|---|
| `disconnect.vnc.unencrypted_refused` | VNC password auth needs TLS. Use an SSH tunnel, or allow unencrypted connections in the profile. |
| `disconnect.vnc.anon_tls_unsupported` | The server offers only anonymous TLS. Use an X509 type or an SSH tunnel. |
| `disconnect.vnc.auth_stripped` | The profile expects a password, but the server asked for none. The connection stopped. |
| `disconnect.vnc.plain_refused` | The server asks for a password without encryption (VeNCrypt Plain). Not supported. |
| `disconnect.vnc.apple_auth_only` | The Mac offers only Apple sign-in. Turn on "VNC viewers may control screen with password" on the Mac. |

The English text is in `apps/windows/src/Redesk.App/Services/MessageKeys.cs`. Localized text is P10.

Server text (refusal reasons, SecurityResult reason, desktop name) always passes `ServerText::sanitize`.

## Deadlines

| Wait | Limit | Expiry |
|---|---|---|
| Each network read or write in the handshake, including the TLS handshake | 20 s per step (`stream::STEP_TIMEOUT`) | `Timeout` (retryable) |
| Init after authentication (ClientInit to ServerInit) | 30 s overall (`INIT_TIMEOUT`), each step also 20 s | `Timeout` |
| Trust prompts, credential prompts, tunnel open | Not bounded here | Prompt or driver cancel |

A slow server can stretch the handshake, because each step has its own deadline. See [known limits](#known-limits).

After a non-zero SecurityResult the outcome is `AuthFailed`. A close right after the credentials also counts as a refused login.

## Error mapping

| `VncError` | `SessionError` / reason | Retry |
|---|---|---|
| I/O error | `NetworkLost` | Yes |
| EOF of a running session | `ServerClosed` | No |
| `AuthFailed` | `AuthFailed` (cached credentials are forgotten) | No |
| `SecurityRefused` (policy) | `TrustRejected` | No |
| Protocol, limit, unsupported | `ProtocolError` | No |
| Timeout | `Timeout` | Yes |

## Keyboard and pointer

* **Text keys.** The keysym comes from the text (`char_to_keysym`: Latin-1 directly, else `0x0100_0000 | codepoint`).
* **Other keys.** Ctrl combos, Enter, arrows, F-keys and modifiers use the keysym of the scancode (US positions). Numpad keys send KP digit keysyms, and the server applies its NumLock state. Pause is the wire marker `(0x45, extended)`.
* **Release.** The keysym sent at press is remembered and used at release. If a held key changes keysym, the old one is released first.
* **AltGr.** Windows sends LCtrl + RAlt for AltGr. When such a key makes text, Ctrl and Alt are released remotely first. They are pressed again only if a non-text key follows while still held. Dead-key text with several characters is sent one character at a time.
* **QEMU Extended Key Event.** Used once the server advertises it. Each key sends (keysym, XT code). E0 keys use `0x80 | code`. Pause uses `0xC6`.
* **Focus lost.** Every held key and button is released.
* **Buttons.** Left bit 0, middle bit 1, right bit 2, X1 bit 7 (button 8). X2 (button 9) does not fit the 8-bit mask and is not sent.
* **Wheel.** 120 units per notch. Each notch is a press and release of button 4/5 (vertical) or 6/7 (horizontal). The remainder is kept per axis. A large delta is capped at 16 notches and the excess is dropped.
* **View-only.** Enforced in the connector before input is queued. Dropped: input, actions, `SetDesktopSize` and clipboard pushes. Exception: `RequestRefresh`.

## Clipboard

| Mode | Rule |
|---|---|
| Legacy cut text | ISO 8859-1. Characters outside it become `?`. |
| Extended Clipboard | Text only, UTF-8, zlib. |
| Announce | Local text is announced with `Notify` only on `Clipboard::on_local_change`. That call already follows the focus rule. |
| Server pulls | The server may `Request` or `Peek` only after our `Notify`. Otherwise the request is ignored. |
| `clipboard = false` | Extended Clipboard is not requested and no Caps reply is sent. Both directions stop. |
| View-only | Local text is not pushed. |

Incoming messages above `Limits::max_clipboard` are skipped without allocation. Decompression is bounded, so a zip bomb stops at the cap.

## Quality presets

`quality_presets.rs` is the only place that builds `SetEncodings`. `tests/quality_presets_table.rs` pins the table.

| Preset | Pixel encodings (first wins) | Tight JPEG quality | Compression |
|---|---|---|---|
| `best` | ZRLE, Tight, Hextile, CopyRect, Raw | none (lossless Tight) | 2 |
| `balanced` (default) | Tight, ZRLE, Hextile, CopyRect, Raw | 6 | 6 |
| `low_bandwidth` | Tight, ZRLE, Hextile, CopyRect, Raw | 1 | 9 |
| `custom` | Same as `balanced` | profile `quality` (0-9) | profile `compression` (0-9) |

* A higher JPEG quality number gives a better picture. A higher compression number gives smaller data and more CPU.
* A concrete `encoding` (not `auto`) goes first in the list and is not repeated.
* With `show_remote_cursor = false` the Cursor pseudo-encoding is still requested, so the server does not paint the cursor. The local default arrow is shown.

## Limits

`Limits` caps every parser. A violation ends the session, because a zlib stream cannot resync.

| Limit | Value |
|---|---|
| Framebuffer, per axis | 8192 |
| Clipboard | 10 MiB |
| Desktop name, refusal reason | 4096 bytes (sanitized server text is also capped at 2000 characters) |
| Tight palette | 256 colours |
| Cursor side | 256 |
| Rectangles per update | 65,535 |
| Compressed chunk | 64 MiB |

Other checks: rectangles must fit the framebuffer (checked arithmetic); JPEG dimensions match the rectangle before any allocation; a JPEG decode panic becomes `Protocol`; zlib must not end early or leave trailing data.

Memory: zlib output scratch above 32 MiB is released after each rectangle (`ZlibStream::trim`). Tight drops its scratch buffers above the same size.

Secrets in memory are zeroized: the X509Plain message, the DES key and the clipboard text.

## Transport

Direct TCP sets keepalive: 30 s idle, 10 s interval (`redesk-core` `transport.rs`). An idle VNC server sends nothing, so without keepalive a dead link stays "connected". A failure to set keepalive is logged at debug level only. SSH tunnels rely on SSH keepalive.

## VNC DES

Key = first 8 password bytes, zero padded, each byte bit-reversed. The challenge (16 bytes) is encrypted in ECB mode. A FIPS DES known-answer test and bit-reversal tests cover it. A password longer than 8 bytes is cut by the protocol. The client logs a warning.

DES is weak by modern standards. This is why VNC auth is refused unless the bytes travel through a tunnel or the profile opts in.

## Core changes made for VNC

| Change | Where |
|---|---|
| `CredentialSource` (lazy) replaces the eager credential cache | `session/credentials.rs`, `session/connect_context.rs` |
| `ConnectContext.reopen: TransportOpener` (used by the restart) | `session/connect_context.rs`; `TransportOpener` is exported from `redesk_core::session` |
| TCP keepalive on direct TCP | `session/transport.rs` |
| `SessionError::with_message_key` | `session/state.rs` |
| Driver logs connect-failure `detail` | `session/driver.rs` |
| Early commit of the security level after a certificate passes | `session/trust_hook.rs` |
| `trust::decide_security_only`, `TrustHook::check_security_only` | `trust/trust_decision.rs`, `session/trust_hook.rs` |

## Tests and fuzzing

Test servers, ports and commands: [run VNC integration tests](../how-to/run-vnc-integration-tests.md). Decode speed: [performance reference](../reference/perf-reference-hardware.md#vnc-decode-throughput-observational).

Decoders read untrusted server data. The crate uses these rules:

* `#![forbid(unsafe_code)]` at the crate root.
* `#![deny(clippy::unwrap_used, clippy::indexing_slicing)]` in every decoder module, `framebuffer.rs` and `zlib_stream.rs`.
* Every decode error ends the session. No resync.

Seven fuzz targets (`handshake`, `server_messages`, `ext_clipboard`, `hextile`, `zrle`, `tight`, `cursor`) call the decoders through `redesk_vnc::fuzz_entry`. Each target has a checked-in seed corpus in `fuzz/corpus/`. The nightly job runs each target for 10 minutes on Linux (`.github/workflows/fuzz.yml`). First run (2026-12-03): 39.3 million inputs across the seven targets, no crash, timeout or OOM.

## Known limits

These are known and accepted for P07. They are not fixed.

| # | Limit | Effect |
|---|---|---|
| K1 | Deadlines are per step, not per handshake. | A server that sends one byte every 19 s can keep a handshake open for a long time. A silent server times out. |
| K2 | A clean close (EOF) right after the password, before any SecurityResult, counts as `AuthFailed`. A reset or abort stays a network error (retryable). | A server that hangs up on a bad password is reported correctly. A server that closes cleanly for another reason at that exact moment is reported as a failed login. |
| K3 | If writing the security memory fails, only a log line is written. | Downgrade protection is lost for that host until the next successful write. |
| K4 | DES key is 56 bits, and the protocol truncates passwords to 8 bytes. | Only used through a tunnel or with opt-in. |
| K5 | Tight compact length is 22 bits. | A Tight payload above 4 MiB cannot be represented. Servers send smaller rectangles. |
| K6 | Supported: VeNCrypt X509 (X509None, X509Vnc, X509Plain), VNC auth (tunnel or opt-in), and None (`auth = "none"`). | No anonymous TLS, no SASL, no Tight security type, no RA2 or ARD. |
| K7 | Idle CPU (gate 2, 1 %) is not measured yet. | No harness. |
| K8 | Keyboard matrix (de-DE AltGr, fr-FR dead keys) is not run on a real remote. | Manual check. |
