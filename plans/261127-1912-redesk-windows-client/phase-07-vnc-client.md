# Phase 07: VNC Client (own RFB crate)

## Context Links
- [plan.md](./plan.md)
- [researcher-01 §3 VNC](./research/researcher-01-protocol-libraries.md) (encodings, effort, vnc-rs reference)
- [Remmina RE §5.2](../reports/rea-261127-1858-remmina-reverse-engineering.md) (quality preset inversion bug to avoid; text-only clipboard)
- RFC 6143 (RFB 3.8); community RFB extensions doc (rfbproto) for Tight, ZRLE details, ExtendedDesktopSize, Extended Clipboard, QEMU ext key
- Phase 04 traits; phase 05 presenter/input/clipboard
- [red-team adjudication](./reports/red-team-261127-1953-adjudication.md) rows 3, 4, 9, 14

## Overview
- Priority: P1
- Status: In Progress (code, tests, review done; open items = LIVE only)
- Effort: ~4 wk, E3 W5-W8. Blocked by 04, 05. Parallel with 06, 08. Part of v0.1 preview. Its landing is the point where P04 traits get stabilized (third consumer after RDP + SSH model). <!-- RT#3 RT#2 -->
- Cut-list item 5: VeNCrypt X509 + Extended Clipboard are built last within this phase, so they can be cut without touching the rest. <!-- RT#4 --> <!-- Updated: Validation Session 1 - cut order renumbered -->
- Pure-Rust, portable, clean-room RFB client in `redesk-vnc`: handshake 3.3/3.7/3.8; security None, VNC (DES), VeNCrypt X509*; encodings Raw, CopyRect, Hextile, ZRLE, Tight (JPEG via permissive decoder); pseudo Cursor, DesktopSize, ExtendedDesktopSize, LastRect, Extended Clipboard, QEMU Extended Key (S). Heavily fuzzed.

## Key Insights
- Untrusted server input feeds every decoder. This crate is the biggest memory-safety/DoS surface we own. `#![forbid(unsafe_code)]`, bounded allocations, cargo-fuzz per decoder.
- rustls has no anonymous DH, so VeNCrypt `TLSNone/TLSVnc/TLSPlain` (anon TLS) cannot be supported. Support only `X509None/X509Vnc/X509Plain`. If the server offers only anon-TLS types plus VncAuth, show an explicit "unencrypted" warning and suggest an SSH tunnel.
- VeNCrypt `Plain` (256, cleartext password, no TLS): refuse.
- Downgrade blocking: security type `None` is chosen **only if the profile explicitly says None**. A server offering None to a profile expecting auth -> abort (stops a MITM from stripping auth). The strongest security seen per host (e.g., VeNCrypt X509) is remembered; a later weaker offer = `DowngradeBlocked`. <!-- RT#9 -->
- Server desktop name and any server text are shown as "Message from server" / sanitized title. <!-- RT#9 -->
- VNC DES: key bytes bit-reversed. Password truncated to 8 chars: warn the user. Weak crypto, so the UI shows an "unencrypted" badge unless TLS or an SSH tunnel is in use.
- Always request 32bpp true-color BGRX little-endian (presenter native). Server converts, client avoids per-pixel format conversion, and ZRLE CPIXEL = 3 bytes.
- ZRLE uses one persistent zlib stream. Tight uses 4 persistent streams with reset bits. A decode error desyncs the stream, so treat it as fatal for the session (reconnect) and never resync silently.
- Keyboard: X keysyms. Platform supplies `text` (ToUnicodeEx no-state). Map chars -> keysym (Latin-1 direct, else `0x01000000 | codepoint`), non-char keys via scancode->keysym table. AltGr on Windows = Ctrl+Alt: suppress fake Ctrl when the text came from AltGr. Prefer QEMU Extended Key Event (scancode + keysym) when the server advertises it.
- Quality presets are one ordered table, unit-tested (fixes the Remmina inverted-tooltip class of bug).
- Reference vnc-rs only after confirming its LICENSE files (MIT OR Apache-2.0) at a pinned commit. Any borrowed code gets an attribution header + NOTICE entry.

## Requirements
Functional
- `vnc_settings.rs`: host, port (5900), password (vault), username (for X509Plain), quality preset (Best | Balanced | Low bandwidth), view-only, shared session (default true), clipboard on/off, scaling mode (dynres via ExtendedDesktopSize if server supports, else Fit), ssh_tunnel ref, allow unencrypted (explicit opt-in shown as warning).
- Handshake: version negotiation (3.8, 3.7, 3.3), security type selection ordered by strength: VeNCrypt X509Plain/X509Vnc/X509None > VncAuth > None (None only if profile auth = None); respect per-host security memory. <!-- RT#9 -->
- X509 trust via core TrustStore (same pins/prompt flow as RDP).
- Messages: SetPixelFormat, SetEncodings, FramebufferUpdateRequest (one outstanding incremental), KeyEvent, PointerEvent (mask incl. wheel 4/5, hwheel 6/7), ClientCutText; server: FramebufferUpdate, SetColourMapEntries (reject: true-color only), Bell, ServerCutText.
- Decoders: Raw, CopyRect, Hextile, ZRLE, Tight (fill, JPEG, basic w/ copy/palette/gradient filters), Cursor, DesktopSize, ExtendedDesktopSize (incl. SetDesktopSize client request + status codes), LastRect.
- Clipboard: Latin-1 legacy; Extended Clipboard (caps/request/peek/notify/provide, zlib, UTF-8 text only).
- Reconnect via core ReconnectPolicy (network errors only).
Non-functional
- Bounds: fb max 8192x8192 (configurable cap), rect must lie within fb, Tight palette <= 256, zlib output bounded by rect area x 4 + overhead, clipboard <= 10 MB, message length caps.
- Observational (not gating): decode >= 60 fps 1080p full-screen ZRLE/Tight on an x64 team laptop single core (bench with recorded streams) <!-- Updated: Validation Session 1 - perf HW -->; Tight 1080p30 full-motion <= 35% total CPU. Idle CPU <= 1% shares gating #2 with RDP. <!-- RT#14 -->
- Fuzz: no crash/timeout/OOM after 10 min/target nightly; corpus checked in (small).

## Architecture
```
redesk-vnc (portable)
  connector.rs -> transport (TCP|tunnel) -> handshake.rs -> security\{none,vnc_des,vencrypt}.rs -> init.rs
  session.rs loop (tokio::select!):
    reader: server_messages.rs (parse, bounded) -> encodings\* decode into framebuffer.rs (CPU BGRX canvas)
            -> FrameSink.update(dirty rects) ; cursor -> FrameSink.pointer ; cut text -> ClipboardBridge
    writer: input mpsc -> keysym.rs / pointer -> client_messages.rs ; resize -> SetDesktopSize
    update pacing: send next incremental request after each FramebufferUpdate completes
```
Encodings: `encodings\{raw.rs, copyrect.rs, hextile.rs, zrle.rs, tight.rs, tight_filters.rs, cursor.rs, desktop_size.rs, last_rect.rs}`; `zlib_stream.rs` (flate2 + miniz_oxide, pure Rust); JPEG via `zune-jpeg` (MIT/Apache/Zlib) or `jpeg-decoder` (MIT/Apache), whichever passes deny + fuzz better.

## Related Code Files
Create (`C:\Users\dev\workspace\redesk\core\crates\redesk-vnc\src\`): `connector.rs, handshake.rs, init.rs, session.rs, server_messages.rs, client_messages.rs, framebuffer.rs, pixel_format.rs, keysym.rs, clipboard.rs, quality_presets.rs, limits.rs, zlib_stream.rs, security\{mod.rs, none.rs, vnc_des.rs, vencrypt.rs}, encodings\{mod.rs, raw.rs, copyrect.rs, hextile.rs, zrle.rs, tight.rs, tight_filters.rs, cursor.rs, desktop_size.rs, last_rect.rs}`
Create tests: `C:\Users\dev\workspace\redesk\core\crates\redesk-vnc\tests\{tigervnc_integration.rs, golden_frames.rs, recorded_streams.rs, quality_presets_table.rs, keysym_table.rs}` + `tests\fixtures\` (recorded server->client byte streams, golden hashes)
Create fuzz: `C:\Users\dev\workspace\redesk\core\crates\redesk-vnc\fuzz\{Cargo.toml, fuzz_targets\{handshake.rs, server_messages.rs, hextile.rs, zrle.rs, tight.rs, cursor.rs, ext_clipboard.rs}, corpus\...}`
Create: `C:\Users\dev\workspace\redesk\core\crates\redesk-vnc\benches\decode_throughput.rs`
Create docs: `C:\Users\dev\workspace\redesk\docs\explanation\vnc-session.md`
Modify: `C:\Users\dev\workspace\redesk\core\crates\redesk-vnc\src\lib.rs`, `Cargo.toml`
Modify: `C:\Users\dev\workspace\redesk\core\crates\redesk-core\src\profile\vnc_settings.rs` (owned by this phase)
Modify: `C:\Users\dev\workspace\redesk\tests\servers\vnc\{compose.yml, Dockerfile}` (variants: none, vncauth, x509plain; deterministic test image; x11vnc secondary container, GPL test-only)
Modify (conditional): `C:\Users\dev\workspace\redesk\NOTICE` (only if vnc-rs code borrowed; small PR) <!-- RT#3 -->

## Implementation Steps
1. License check of vnc-rs at pinned commit (LICENSE-MIT/APACHE present). Decide reference-only vs borrow. Record in vnc-session.md.
2. `limits.rs` first: every parser takes limits. Unit-test the limit violations.
3. Handshake + version negotiation + security selection policy; VNC DES (RustCrypto `des`) with bit-reversal test vector; VeNCrypt 0.2 subtype negotiation; rustls client with capture verifier + core TrustStore decision BEFORE sending VncAuth/Plain creds.
4. ClientInit/ServerInit; SetPixelFormat BGRX; SetEncodings from `quality_presets.rs` (table: preset -> ordered encodings + Tight quality/compress pseudo-encodings).
5. Framebuffer + Raw + CopyRect (overlap-safe copy) + DesktopSize/ExtendedDesktopSize (realloc, notify FrameSink.set_size, SetDesktopSize for dynres).
6. Hextile (subencoding mask, bg/fg carry-over, subrects bounds).
7. ZRLE (persistent stream, 64x64 tiles, raw/solid/packed palette/plain RLE/palette RLE, CPIXEL).
8. Tight (compact length, 4 streams + reset bits, fill, JPEG, basic + filters copy/palette/gradient, < 12 byte uncompressed rule).
9. Cursor pseudo (pixels + bitmask -> PointerUpdate), LastRect.
10. Input: keysym tables (scancode->keysym for non-char keys; char->keysym), AltGr handling, QEMU ext key when advertised; pointer mask incl. wheel press/release pairs.
11. Clipboard legacy + Extended Clipboard (UTF-8 text), focus rule from phase 05.
12. Session loop, update pacing, bell, reconnect policy, view-only enforcement (drop input when view-only).
13. Tests: unit per decoder with hand-built vectors + recorded streams from TigerVNC (recorder test util captures server->client bytes once, fixtures committed); golden frame hashes per forced encoding vs TigerVNC docker; integration auth matrix; x11vnc cursor/Tight variants.
14. Fuzz targets + seed corpus from fixtures; nightly via generic `fuzz.yml`.
15. Bench decode throughput; manual tests vs TigerVNC, x11vnc, (optional lab) RealVNC Server free tier, macOS Screen Sharing in VncAuth mode (ARD auth = macOS phase).

## Todo List
- [x] vnc-rs license decision recorded (no vnc-rs code borrowed; no NOTICE entry; decision in `docs/explanation/vnc-session.md`)
- [x] limits + handshake + security (None/VncAuth/VeNCrypt X509*) (3.3/3.7/3.8; scripted handshake tests; VeNCrypt 0.2 ack; 2 review rounds)
- [x] trust hook for X509 (capture-only verifier; chain check in `spawn_blocking` before trust decision; creds after trust; live X509 tests)
- [x] pixel format + presets table (`quality_presets_table` test)
- [x] Raw/CopyRect/DesktopSize/ExtendedDesktopSize (golden Raw hash; 20 resizes < 1 s live)
- [x] Hextile, ZRLE, Tight(+JPEG), Cursor, LastRect (golden exact; JPEG >= 35 dB; decoder round-trip; corpus smoke)
- [x] keysym + pointer input (+QEMU ext key) (keysym + input_mapper tests; de-DE/fr-FR matrix is LIVE)
- [x] clipboard legacy + extended (UTF-8 Extended Clipboard; Request/Peek only after our Notify)
- [x] session loop + reconnect + view-only (4 view-only unit tests; 20 s step deadlines; core reconnect policy)
- [x] tests: unit, recorded, golden, integration matrix (tigervnc live 17/17; golden 4/4; 4 recorded fixtures)
- [x] fuzz targets + corpus (7 targets; seeds under `fuzz/corpus/`; first real libFuzzer run green: [run 47032649407, 2026-12-03 04:05-05:18 UTC, commit 77389f9: 7 targets x 601 s, 39.3M execs total (cursor 10.6M, ext_clipboard 2.2M, handshake 6.2M, hextile 3.9M, server_messages 5.0M, tight 5.4M, zrle 6.0M), 0 crashes/timeouts/OOM](https://github.com/hoadh/redesk/actions/runs/47032649407))
- [x] bench + perf numbers; docs (bench observational; `docs/explanation/vnc-session.md`; idle CPU is LIVE)

## Success Criteria
- Golden frames: per forced encoding (Raw, CopyRect, Hextile, ZRLE, Tight JPEG/lossless) client fb hash == expected vs TigerVNC docker (lossless) or PSNR >= 35 dB (JPEG).
- Auth matrix green in CI: None, VncAuth, X509Plain (pinned test CA), refusal of anon-TLS-only and Plain(256) with clear error; server offering only None to a VncAuth profile -> abort; X509 host later offering only VncAuth -> `DowngradeBlocked`. <!-- RT#9 -->
- ExtendedDesktopSize: client resize -> server fb resize within 1 s, 20 iterations.
- Fuzz: 7 targets, nightly 10 min each, zero open crashes at phase end; every past crash has a regression fixture.
- Bench numbers recorded (observational); idle CPU <= 1% (gating #2). <!-- RT#14 -->
- Keyboard: de-DE AltGr chars (@, {, }) and fr-FR dead keys produce correct remote chars (manual matrix).

## Risk Assessment
| Risk | L | I | Mitigation |
|---|---|---|---|
| Tight spec ambiguities / server variants (TightVNC vs TigerVNC) | M | M | Test vs both via recorded streams; x11vnc secondary |
| Keysym mapping edge cases (AltGr, dead keys, IME) | H | M | QEMU ext key preferred; documented matrix; Text path for IME |
| Users expect anon-TLS (TigerVNC default TLSVnc) | H | M | Clear message + one-click "use SSH tunnel" hint in profile editor; document |
| Decoder perf below target | L | M | Profile hot loops; row-wise copies; no per-pixel bounds checks inside validated rects |
| zlib bombs / huge rects | M | H | limits.rs + fuzz |

## Security Considerations
- `forbid(unsafe_code)`; `clippy::unwrap_used`, `indexing_slicing` denied in decoder modules.
- Credentials sent only after transport trust decided (X509) or with explicit unencrypted opt-in.
- View-only: input dropped in core (not UI-only).
- Clipboard focus rule + size caps.
- Rollback: connector registry falls back to stub; no shared files with other protocols.

## Next Steps
- Tunnel e2e (VNC over SSH) runs in phase 08 once both land. Part of v0.1 preview. Triggers P04 trait stabilization. <!-- RT#2 RT#3 -->

## Carry-over notes (2026-12-01, from P04)
- **Credentials lazy**: resolve secrets only when negotiated security type needs them. VNC `None` security must never prompt. Same rule as P06.
- Trait stabilization (P04) waits for this phase to land.

## Carry-over notes (2026-12-01, from P05)
- **Input wire encoding**: P05 FFI sends OS scancodes; confirm RFB keysym mapping (NumLock/Pause parity with P06).
- **Queued input on auto-reconnect**: same open semantics as P06 (drop vs replay). Align both connectors.
- **Remote size cap**: per-axis 8192 in presenter; no total-pixel cap. Apply same policy as P06.
- **Clipboard**: `on_local_change` available now. Focus-only announce applies to VNC cut text.

## Progress — 2026-12-02
- **Delivered**: `redesk-vnc` client (handshake; None, VncAuth, VeNCrypt X509None/X509Vnc/X509Plain; Raw, CopyRect, Hextile, ZRLE, Tight+JPEG, Cursor, DesktopSize, ExtendedDesktopSize, LastRect; Extended Clipboard; QEMU ext key). `redesk-ffi` registers `VncConnector` for real cores. Docker VNC matrix (8 variants). Fuzz crate (7 targets). Docs.
- **Core changes (shared with all protocols)**: lazy `CredentialSource` (resolve only after trust, only if security sends a secret); `trust::decide_security_only` for None/VncAuth downgrade checks; `TransportOpener` + `ConnectContext.reopen` (VeNCrypt restart); TCP keepalive 30 s idle / 10 s interval on direct TCP (review M7, all protocols); `SessionError::with_message_key`; early security commit after accepted cert; `VncSettings` + FFI fields (preset, auth, allow_unencrypted, shared, dynamic_resize).
- **Platform**: monitors test accepts `WinDisc` (disconnected session).
- **Verification (lead, 2026-12-02)**: `cargo test --all-features` 529 pass / 0 fail / 26 ignored. Live `tigervnc_integration` 17/17; `golden_frames` 4/4. clippy `-D warnings`, fmt, cargo deny/audit/vet pass. dotnet build x64 0 warnings; dotnet tests 112/112.
- **Review**: code-reviewer 2026-12-02 round 2 = 9/10. All H/M and L1-L8 fixed. Fix pass also fixed N1 (UI strings for `disconnect.vnc.*`), N3 (wheel remainder clamped per axis), N4 (only clean EOF after credentials = AuthFailed; resets = network error). Open Low: N2 (deadline is per step, not per handshake), N5 (failed trust-memory write only logged; downgrade protection lost for that host). Record both as known limits in `docs/explanation/vnc-session.md`, or fix.
- **Flaky test fixed**: `wrong_vnc_password_is_auth_failed_and_not_retried` (6/10 failures). Causes: failed SecurityResult now always AuthFailed; TigerVNC login blacklist handled in fixture.
- **Bench (observational, 1080p, single thread, dev laptop)**: ZRLE desktop 174 fps; Tight copy 132 fps; Tight fill 656 fps; ZRLE noise/smooth 34-35 fps (worst case). >= 60 fps met for desktop-like content only. Team-laptop numbers still to record.
- **Fuzz**: `cargo-fuzz` cannot link on Windows MSVC (LNK1561). Local substitute `tests/corpus_smoke.rs` (about 1.2M mutated decodes, no panic/hang/OOM). Real run = nightly `.github/workflows/fuzz.yml` (cron 02:17 daily, pinned nightly, cargo-fuzz 0.13.2, 10 min/target). 2026-12-03: the job had never run a target (pinned `nightly-2026-11-27` was never published; lister script lacked the exec bit and an empty list passed green). Fixed in `6b38dac` + `77389f9`; first real run green, 0 crashes.
- **P05 carry-over resolved**: numpad -> KP digit keysyms (server applies NumLock); Pause -> XF Pause / QEMU 0xC6; X2 mouse button not sent; queued input dropped on reconnect (driver `discard_stale`, same as loopback); size cap 8192 per axis, no total-pixel cap (same as P05).
- **Scope**: no scope cut. Cut-list item 5 (VeNCrypt X509, Extended Clipboard) built, not cut.
- **Status**: In Progress, not Completed. Open LIVE items below.

## Pending Live Verification
- [x] LIVE: nightly libFuzzer, 7 targets x 10 min, zero open crashes on Linux CI (`fuzz.yml`). [run 47032649407, 2026-12-03 04:05-05:18 UTC, commit 77389f9: 7 targets x 601 s, 39.3M execs total (cursor 10.6M, ext_clipboard 2.2M, handshake 6.2M, hextile 3.9M, server_messages 5.0M, tight 5.4M, zrle 6.0M), 0 crashes/timeouts/OOM](https://github.com/hoadh/redesk/actions/runs/47032649407).
- [x] LIVE: idle CPU <= 1% against static TigerVNC (gating #2, shared with RDP). 2026-12-10, dev laptop (16 logical CPUs), Release app with diagnostics, one session to `vnc-none` (127.0.0.1:15900, static pattern), window visible, no input, 5 min: redesk process 0.001 % average (max 30 s interval 0.003 %), working set 234 MB; system total 5.26 % (includes the local Docker server and other apps, so not used for the gate). Harness: `tools/perf/measure-idle-cpu.ps1`. Team-laptop rerun still pending (perf-reference-hardware.md).
- [ ] LIVE: de-DE AltGr (`@`, `{`, `}`) and fr-FR dead-key matrix on a real remote. Owner: E3 + user (layout access). Deferred by the user 2026-12-10. Automated coverage: `scancode_table` matrix (resolver) and `windowed_path_applies_modifiers` (en-US Shift/Caps, de-DE AltGr+Q).
- [ ] LIVE: manual pass vs RealVNC Server free tier and macOS Screen Sharing (VncAuth). macOS part belongs to P11. Owner: E3.
  - macOS Screen Sharing, 2026-12-10 (user, Mac mini, "VNC viewers may control screen with password" on, profile `allow_unencrypted = true`): connect + VNC password OK; login window password OK after fix 19cc747 (before it, Shift was not applied to keysyms, so passwords with capitals or symbols failed); mouse OK; window resize OK: Fit scaling with letterbox bars, whole desktop visible (Mac keeps its resolution, no SetDesktopSize effect; checked with screenshots and a 1280x800 border pattern from a scripted server); clipboard both ways does NOT work with the Mac. Same app build against TigerVNC X509Vnc (15903, xterm) 2026-12-10: Windows -> remote OK, remote -> Windows OK. So treated as a macOS Screen Sharing limit (its built-in server syncs clipboard only with Apple clients), not a redesk bug. Grab mode not tried on the Mac.
  - macOS with Apple sign-in only (types 30, 33, 35, 36): refused with `disconnect.vnc.apple_auth_only` (f1dd1f8). ARD auth stays out of scope.
  - RealVNC Server: not run. Skipped by the user 2026-12-10 ("tạm bỏ qua"), optional per step 15.
