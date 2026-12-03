# P07 VNC client: adversarial review (uncommitted working tree)

Scope: `core/crates/redesk-vnc/**` (new, ~5.4k LOC src), redesk-core session/trust/profile changes, ffi composition root, `tests/servers/vnc/**`. Spec: `phase-07-vnc-client.md`. Tests/lint: not run here (tester runs concurrently); none of the findings depends on a run.

**Score: 7/10.** Parsing and decoding are solid: every length is checked before allocation, zlib output is bounded, rectangles are validated once and no decoder can panic. The trust order is correct on every path. The findings are mostly about reachability and availability (servers you cannot connect to, waits with no timeout), plus one gap in downgrade detection.

## Critical
None.

## High

**H1. A server that offers VeNCrypt with only anonymous TLS (TigerVNC's default) cannot be reached at all, not even through an SSH tunnel or with `allow_unencrypted`.**
- Where: `security/mod.rs:87-89` (`choose_security` returns VeNCrypt whenever type 19 is offered) and `vencrypt.rs:56-65` (an anonymous-TLS-only subtype list gives `Unsupported`).
- Failure: TigerVNC built with GnuTLS defaults to `SecurityTypes=TLSVnc,VncAuth`, so the top-level list is `[19, 2]`. The client picks 19, sees `[TLSVnc]`, and fails with `ProtocolError`. RFB cannot back out once type 19 is chosen, so the VncAuth fallback is never tried. The mitigation in the spec's risk table ("suggest SSH tunnel") does not work either, because `via_tunnel` does not change the choice. The same happens with `[19(TLSNone), 1]` and `auth=None`. No test covers a mixed offer: the fixtures run one SecurityTypes value per container.
- Fix (pick one):
  - (a) When `via_tunnel` and 2 (VncAuth) is offered, prefer VncAuth over 19. The SSH host key already authenticates the path.
  - (b) Remember per endpoint (trust store `extra`, or a session-scoped flag) that VeNCrypt there is anonymous-only. Return a retryable error, and on the next attempt skip 19 when an allowed fallback (VncAuth with opt-in or tunnel, or None with `auth=None`) was in the list.
  - Add a fixture `SECURITY: TLSVnc,VncAuth` and a test for it.

**H2. The handshake has no timeout. A server (or tarpit) that accepts TCP and never speaks leaves the session in Connecting forever.**
- Where: `handshake.rs:106-151` (banner, type list), `vencrypt.rs:92-116`, `tls.rs:120-122` (TLS handshake), `security/mod.rs:194,207` (challenge and SecurityResult after the credentials were sent). Only `init` is bounded (`connector.rs:164`).
- Failure: there is no failure, so the reconnect policy never moves on. During auto-reconnect nobody is watching to press Cancel. A half-dead server that stalls after receiving the password also hangs.
- Fix: put a deadline (about 15-30 s) on each step that waits on the network, and keep prompts outside it. For example, wrap `io.r.*` reads and `tls::upgrade` in `tokio::time::timeout`, but not `host.trust_*` / `host.credentials()`. Map expiry to `DisconnectCode::Timeout` (retryable).

## Medium

**M1. The clear policy messages never reach the user or the log.**
- `driver.rs:266-268` turns a connect `Err(e)` into `ended(e.reason, None)`, which throws away `e.detail` and does not log it.
- So the SSH-tunnel hint, the anonymous-TLS explanation and the "auth stripped" warning (`security/mod.rs:97-113`, `vencrypt.rs:50-72`) all show up as a generic `disconnect.trust_rejected` / `disconnect.protocol_error`.
- The success criterion "refusal ... with clear error" is not met where the user sees it. The implementer report (open point 1) says the detail goes to the log; it does not.
- Anonymous TLS maps to `ProtocolError` while Plain(256) maps to `TrustRejected`, which is inconsistent.
- Fix: at minimum, `tracing::warn!(detail = %e.detail)` in the driver. Better: add distinct DisconnectCodes / message_keys (`vnc_unencrypted_refused`, `vnc_anon_tls_unsupported`, `vnc_auth_stripped`).

**M2. Downgrade detection misses hosts whose strongest security was never recorded.**
- `trust_decision.rs:181-190` only looks at `stored.strongest`. `strongest` is written by `commit_security` only after a connect that fully succeeded (`driver.rs:273`).
- Failure:
  1. First X509 connect: the user accepts the certificate, and the pin or `first_connect_confirmed` is stored by `settle`.
  2. The password is wrong, so `strongest` stays `None`.
  3. Later a MITM offers only VncAuth (user has `allow_unencrypted`). `decide_security_only` returns `Trusted` and the DES response goes to the attacker, ready for an offline crack.
- Fix: treat `record.pin.is_some() || record.first_connect_confirmed.is_some()` as evidence of at least `VeNCryptX509` for a VNC endpoint. Add a test.

**M3. Up to about 1 GB of zlib output buffers can stay allocated.**
- `zlib_stream.rs:47-49` releases a buffer larger than 32 MB only when the *next* `inflate` on the *same* stream runs. Tight has 4 streams (`tight.rs:30`) and ZRLE has 1.
- Failure: a server sends one 8192x8192 Tight basic rectangle per stream id (about 190 KB compressed each, since zlib compresses about 1000:1). That leaves 4 x 192 MB, plus ZRLE about 270 MB, plus the 256 MB framebuffer, all held for the rest of the session.
- Fix: shrink after use (copy out or `shrink_to(RETAIN_MAX)` at the end of decode), or let the four Tight streams share one output buffer.

**M4. Certificate validation can block a tokio worker thread.**
- `tls.rs:54-60` calls `rustls_platform_verifier::Verifier::verify_server_cert` inside the TLS poll. On Windows that is `CertGetCertificateChain` with revocation checks, which can fetch AIA/CRL over the network and block for seconds.
- Fix: in `verify_server_cert`, only capture `end_entity` + `intermediates` + `now`. Then run `inner.verify_server_cert` after the handshake inside `spawn_blocking` (or `off_thread`). Signature checks stay inline, as they are now.

**M5. The fuzz corpus is gitignored.** The root `.gitignore:4` has `**/fuzz/corpus/`, so the 21 seed files under `redesk-vnc/fuzz/corpus/` will not be committed. The spec says "corpus checked in (small)". Fix: un-ignore `!core/crates/redesk-vnc/fuzz/corpus/` (or move the seeds to `fuzz/seeds/`), and add seeds for the handshake, server_messages and ext_clipboard targets (open point 6 in the WP-A report).

**M6. The new VNC settings cannot be set from the product.** `FfiVncSettings` (`redesk-ffi/src/profile_types.rs:59`, `:242-249`) has no `auth`, `allow_unencrypted`, `preset`, `shared` or `dynamic_resize`, even though their descriptors are published. With `VncConnector` now registered in the real core (`composition_root.rs:278-282`), the app cannot connect to a `None` server, or to VncAuth without a tunnel. Fix: add the fields to the FFI type, or confirm this is deferred to P10 and say so in the phase file.

**M7. A dead connection is never detected while the session is running.** There is no TCP keepalive anywhere (`session/transport.rs:118`) and no liveness check in `session.rs`. An idle VNC server legitimately sends nothing, so a half-open connection (Wi-Fi switch, NAT timeout) leaves the session Connected with a frozen picture. `NetworkLost` never fires, so reconnect never starts. Fix: set SO_KEEPALIVE (for example 30 s idle / 10 s interval) on direct TCP in the core transport. That is a core carry-over and also applies to RDP.

## Low
- **L1. View-only still changes the remote machine.**
  - `VncControl::resize` (`session.rs:90-92`) lets `SetDesktopSize` through.
  - `on_local_clipboard` (`session.rs:323`) still pushes the local clipboard.
  - Suggest gating both on `view_only` (or document why they are allowed).
- **L2. Secrets left in memory.** These copies are not zeroized:
  - the X509Plain `msg` Vec holding the password (`vencrypt.rs:147-152`);
  - the DES key array (`vnc_des.rs:16-22`);
  - clipboard text as a plain `String` (`session.rs:254,328`).
  - Use `zeroize::Zeroizing` (zeroize is already in the workspace).
- **L3. Scrolling is too fast on high-resolution input.** `input_mapper.rs:138` treats every delta between 1 and 119 as a full notch, so precision touchpads (many small deltas) scroll about 10x too fast. Keep the remainder per axis.
- **L4. A key can stay stuck down on the remote.** `input_mapper.rs:183,194-203`: a repeated key-down at the same position with a different keysym (text changed while the key was held) overwrites `held` without releasing the old keysym. Emit a release for the old keysym when it differs.
- **L5. RequestRefresh breaks "one outstanding request".** `session.rs:305` adds a non-incremental request, and every update then re-arms (`:248`), so N refreshes leave N+1 requests in flight for the rest of the session. TigerVNC and x11vnc merge requests, so this is harmless there, but it breaks the stated invariant.
- **L6. A zero-area Tight JPEG rectangle ends the session.** `tight_jpeg.rs:17` errors on it, although `check_rect` accepts zero-area rectangles for every other encoding. Return early when `w*h == 0`.
- **L7. The server can pull the clipboard without being told about it.** `clipboard.rs:317-323`: an Extended Clipboard `Request` or `Peek` is answered from the current local clipboard even if we never sent a `Notify`. Only the platform's focus gate (`text_for_session`) limits this. Consider answering only after our own `Notify`.
- **L8. Clipboard support is advertised when the clipboard is off.** `EXTENDED_CLIPBOARD` is requested (`quality_presets.rs:78`) and the Caps reply is sent (`clipboard.rs:308`) even with `clipboard=false`.

## Checked, no issue found
- **Bounds:**
  - Rectangle inside the framebuffer, with checked u32 adds (`framebuffer.rs:97-112`).
  - usize multiplications are checked: framebuffer, Tight size, ZRLE bound.
  - Tight palette is at most 256, compact length at most 4 MB, compressed data capped at 64 MB.
  - Cursor at most 256x256.
  - ExtendedDesktopSize screen count is a u8.
  - Desktop name and reason strings use `max_name`.
  - Legacy and extended clipboard are capped and skipped without allocating; the Provide decompression is bounded with `take`.
  - JPEG dimensions are checked against the rectangle before allocating, and panics are caught (`panic = "unwind"` confirmed in the workspace).
  - Hextile subrectangles are bounds-checked; CopyRect is safe when source and destination overlap.
  - zlib reaching StreamEnd, or trailing garbage, is fatal.
- **Policy:**
  - None is accepted only when `auth=None`.
  - VncAuth needs a tunnel or the opt-in.
  - Anonymous TLS and Plain(256) are refused.
  - No credential is resolved before `trust_*` on any path (VncAuth, X509Vnc, X509Plain); None never resolves credentials.
  - `check_security_only` fails closed.
  - The capture verifier really verifies handshake signatures, and the trust hook runs before any byte after TLS.
  - SNI comes from `target.server_name`.
  - The DES bit reversal has a known-answer test.
  - Debug impls hide secrets; server text goes through `ServerText`.
- **Concurrency:**
  - The reader task is isolated, so a half-read message is never cancelled.
  - The `select!` branches are cancel-safe (`Notify` permits, `ControlQueue::next`).
  - `AbortOnDrop` closes the connection.
- **Core refactor:**
  - The `begin`/`settle` split keeps the old `check` behaviour.
  - `CredentialSource` cache semantics match the removed `driver.credentials`.
  - Only the loopback and VNC connectors use `ctx.credentials`.
- **Code rules:**
  - `forbid(unsafe_code)` is in place.
  - `deny(unwrap_used, indexing_slicing)` is set in all decoders, the framebuffer and zlib_stream.
  - No src file is over 500 lines (largest: clipboard.rs at 498).
  - The test PKI is allowed by `.gitignore:23`, and fixture ports are bound to loopback only.

## Recommended order
H1, H2, M2, M1, M3, M5, M4, M6, M7 (core carry-over), then the Low items.

## Unresolved questions
1. M6: are the FFI fields deliberately deferred to P10, or should they have landed in P07?
2. H1: which fallback do you prefer, (a) prefer VncAuth when tunnelled or (b) remembered "VeNCrypt is anonymous-only here" plus a retry? (b) touches core.
3. M7: should keepalive be a core transport change in P07, or a carry-over to P08?

---

# Re-review (2026-12-02, fix pass)

Scope: only the fixes and the code they touched (core transport/driver/state/trust_hook, FFI VNC settings, redesk-vnc handshake/security/stream/connector/error_map, zlib trim, Tight/ZRLE, session view-only/refresh, clipboard, input_mapper, .gitignore). Decoder code that did not change was not audited again. Tests: not re-run here. The implementer reports list green runs (vnc lib and suites, live 17/17, golden 4/4, core all-features, clippy, fmt, fuzz check). C# bindings under `Generated/` are untracked build output; their regeneration with the new `FfiVncSettings` fields was not verified.

**Score: 9/10** (was 7/10). Every High and Medium finding is fixed. What remains is one small UI gap and a few Low items.

## Status of the earlier findings
| # | Status | Evidence |
|---|---|---|
| H1 | Fixed | `handshake.rs:115-128` restarts at most once. The second run excludes type 19 (`:176-177`), so a server that offers only 19 again fails in `choose_security(&[])`: no loop. Restart only happens when VeNCrypt has no X509 subtype and the other offered types are allowed by policy (`vencrypt.rs:105-112`, `handshake.rs:179`). It happens before TLS, before any trust call and before any credential. |
| H2 | Fixed | All `Io` reads and writes go through `within(20 s)` (`stream.rs:65-98`). The TLS upgrade, including the deferred chain validation, is wrapped too (`vencrypt.rs:124-128`). `trust_*` and `credentials()` are never wrapped. VncAuth resolves credentials before sending its selection (`security/mod.rs:159-160`), so a prompt cannot run into the challenge deadline. Expiry gives `Timeout`, which is retryable (`error_map.rs:131`). |
| M1 | Mostly fixed | The driver now logs `detail` and `key` (`driver.rs:274-284`). There are four specific keys, each TrustRejected and non-retryable. Remaining gap: N1. |
| M2 | Fixed | `trust_hook.rs:138-145` commits only on `Proceed`. |
| M3 | Fixed | `trim()` runs after every ZRLE and Tight rect. The four Tight streams and the scratch/pixels buffers are capped at 32 MB each. Error paths skip the trim, but every error ends the session. |
| M4 | Fixed | The verifier only captures; handshake signatures are still verified inline. Chain validation runs in `spawn_blocking` before `trust_certificate`. A `JoinError` aborts the handshake. Without a captured certificate the connect fails. A fresh `ClientConfig` per upgrade means there is no session resumption that would skip the capture. |
| M5 | Fixed | `.gitignore` re-includes `core/crates/redesk-vnc/fuzz/corpus/`; seeds were added for the 3 targets that had none. |
| M6 | Fixed | `FfiVncSettings` has `preset`, `auth`, `allow_unencrypted`, `shared` and `dynamic_resize` in both directions. |
| M7 | Fixed | `transport.rs:106-120`: socket2 keepalive (30 s idle, 10 s interval) on direct TCP. A failure to set it is only logged at debug level. Tunnels rely on SSH keepalive. |
| L1 | Fixed | Resize and the local-clipboard push are gated by view-only. |
| L2 | Fixed | X509Plain `msg` is `Zeroizing`; clipboard text is `Zeroizing` (`session.rs:350`). |
| L3 | Fixed, see N3 | Remainder is kept per axis. |
| L4 | Fixed | `hold()` releases the old keysym when it changes. |
| L5 | Fixed | `refresh_in_flight` is cleared on `Updated`, so at most 2 requests are outstanding. |
| L6 | Fixed | The zero-area JPEG payload is consumed and the stream stays aligned. |
| L7 | Fixed | `announced` gates Request and Peek. |
| L8 | Fixed | No Extended Clipboard encoding is requested and no Caps reply is sent when the clipboard is off. |

## The coordinator's specific questions
1. **Can the restart loop or downgrade?**
   - It cannot loop (see H1).
   - It cannot downgrade. Suppose an attacker sends `[19(TLSVnc), 2]` on the first connection to a host that used X509 before. The second run picks VncAuth, which calls `trust_security`, then `check_security_only`, then `decide_security_only`. `is_downgrade_from(VeNCryptX509)` gives `Downgrade`, which blocks and needs the explicit Replace token.
   - The restart adds no attack surface: an attacker could already offer `[2]` directly, and that takes the same path.
   - Policy still applies on the second run, since `choose_security` runs again with the same `Policy`.
   - One caveat: the check catches the downgrade only when the memory exists. That is now true after any accepted certificate (M2 fix). It is not true for trust records written by builds before this fix (pre-release, acceptable).
2. **Do deadlines ever cover prompts?** No. `within` is used only inside `Io` methods and around `tls::upgrade`. The trust check, credential resolution and the tunnel open in `reopen` (factory, with its own connect timeout) all run outside it.
3. **Does chain validation in `spawn_blocking` still run before any credential?** Yes. In `vencrypt.rs:124-145`, `upgrade` awaits the blocking validation, then `trust_certificate` runs, and only then `credentials()`. For X509None no credential is ever resolved.
4. **Can the early `commit_security` raise memory from an unaccepted certificate?** No.
   - `Proceed` comes only from three decisions:
     - `Trusted`: the pin matches, or the chain is valid and the first connect was confirmed.
     - A prompt answered Accept or Replace that was applied to the store.
     - `Prompt::from_decision == None`, which means `Trusted`.
   - `Unknown`, `ConfirmFirstConnect`, `Changed` and `Downgrade` all prompt, and Reject means Abort, so nothing is committed.
   - `record_security` only raises the stored level. After an accepted downgrade it ignores the weaker level, so the lowered memory stays.
   - `.take()` of `negotiated` makes the driver's later commit after a successful connect a no-op.
   - So raising memory needs the server's key or a CA-valid certificate for the name plus a prior confirmation, or an explicit user accept.

## New findings
**N1 (Medium). The new message keys have no UI text.**
- `disconnect.vnc.{unencrypted_refused,anon_tls_unsupported,auth_stripped,plain_refused}` are missing from `apps/windows/src/Redesk.App/Services/MessageKeys.cs:12-35`.
- That table renders unknown keys as the raw key, so the user now sees `disconnect.vnc.unencrypted_refused`. That is worse than the earlier generic "identity was not trusted".
- The `with_message_key` doc comment (`state.rs:207-209`) itself requires that the key be in the UI table.
- Fix: add 4 English entries, including the SSH-tunnel hint for the first two.

**N2 (Low). The deadline is per step, not per handshake.**
- A server that drips data can stretch the handshake. For example, it can send 255 VeNCrypt subtypes, each `io.u32()` with its own 20 s (`vencrypt.rs:98-101`), which is about 85 min.
- This needs a hostile server; a silent server is caught.
- Fix: read the subtype list with one `bytes(count*4)`, and/or add one overall budget around the network-only part.

**N3 (Low). A runaway wheel delta is replayed instead of dropped.**
- `input_mapper.rs:149-150` caps the notches at 16 but keeps the excess in `rest`.
- One `dy = i16::MAX` (273 notches) is replayed in 16-notch bursts over the next wheel events in the same direction.
- Fix: after emitting, clamp `*rest` to `(-NOTCH, NOTCH)`.

**N4 (Low). A connection reset right after the password ends the session for good.**
- `security/mod.rs:210-211` maps any close or reset after sending the secret to `AuthFailed`, which is decisive and never retried.
- During auto-reconnect, a network blip at exactly that moment ends the session with "Authentication failed". `forget()` only drops the cache, so nothing is lost from the vault.
- The trade-off is reasonable given TigerVNC's behaviour. Suggest a comment, or treat a reset as `AuthFailed` only on a 3.8 server that also sent nothing.

**N5 (Low). A failed memory write is only logged.**
- `trust_hook.rs:219-220`: if `record_security` fails (disk or lock), the M2 protection is silently lost for that host.
- Acceptable (failing the connect on a store write error would be worse). Raise the log level to warn with the endpoint, or emit a Critical.

## Recommended actions
1. N1: add the 4 strings (5 min).
2. N3: clamp the wheel remainder (one line).
3. N2, N4, N5: optional, or record them as known limits in `docs/explanation/vnc-session.md`.

## Unresolved questions
1. N4: is ending the session with AuthFailed on a reset during auto-reconnect acceptable, or should a reset count as AuthFailed only on the first connect?

**Status:** DONE_WITH_CONCERNS
**Summary:** Fix pass re-reviewed, score 9/10. All of H1, H2, M1-M7 and L1-L8 are fixed. The restart cannot loop or strip X509 (downgrade memory catches it), deadlines never cover prompts, chain validation still runs before any credential, and the early commit only happens after an accepted certificate.
**Concerns/Blockers:** N1 (Medium): the new `disconnect.vnc.*` keys have no UI text, so users see raw keys. N2-N5 are Low.
