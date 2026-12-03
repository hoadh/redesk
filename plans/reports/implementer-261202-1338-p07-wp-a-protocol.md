# P07 WP-A (vnc-protocol): report

Status: done. Not committed.

## Delivered
- redesk-vnc: pixel_format, quality_presets, client_messages, server_messages, keysym, input_mapper,
  clipboard (legacy + Extended), handshake (3.3/3.7/3.8), security/{mod,vnc_des,vencrypt,tls}, stream, init,
  session (reader task + main loop), connector (`VncConnector`), error_map, fuzz_entry (doc(hidden)).
- redesk-ffi: `VncConnector` registered in `build_shared` for real cores only (not test core).
- Fuzz targets handshake / server_messages / ext_clipboard (`cargo +nightly check --bins` in fuzz/ passes).
- tests/servers/vnc: Dockerfile, entrypoint.sh, compose.yml (8 variants, ports 15900-15907), pki/ (test CA + server cert/key, CA key discarded; `.gitignore` already allows `test-*.key`).
- docs/explanation/vnc-session.md (architecture, policy table, keysyms, clipboard, limits, vnc-rs decision).

## Core changes (minimal, tested)
- `trust::decide_security_only` + `TrustHook::check_security_only(level)`: downgrade-only decision for types without
  certificate (None / VncAuth). Needed so X509 host later offering only VncAuth = `DowngradeBlocked`
  (a dummy fingerprint would have produced `Changed`). `TrustHook::check` refactored into begin/settle (behaviour unchanged).
  Test: `redesk-core/tests/trust_decision.rs::security_only_decision_blocks_only_downgrades`.

## New crates (licenses)
des 0.9 (MIT/Apache), rustls 0.23 + tokio-rustls 0.26 (aws-lc-rs only; `cargo tree -i ring` empty),
rustls-platform-verifier 0.7.1 (MIT/Apache), redesk-secrets (internal). Dev: rcgen 0.14 (aws_lc_rs, MIT/Apache),
sha2, tempfile, serde_json (workspace, unused serde_json can be dropped). `cargo deny check licenses bans`: ok.
Lead: supply-chain/ entries still needed (cargo vet) for the new crates; rcgen is dev-only.

## Test matrix (real results, Docker Desktop, TigerVNC 1.13.1 + x11vnc)
- `cargo test -p redesk-vnc`: 107 lib + 12 handshake_scripted + 5 vencrypt_tls_scripted (in-process rustls) + 2/1 recorded replay + 7 keysym + 4 presets + B's: all green.
- `REDESK_TEST_SERVERS=1 ... tigervnc_integration -- --include-ignored`: 14/14 pass: None, VncAuth(+opt-in, wrong pw -> AuthFailed),
  refusal w/o opt-in, None-only vs password profile abort, X509Plain (CA as extra root; 2nd connect no trust prompt), X509Vnc, X509None,
  unknown CA reject, anon-TLS refusal, Plain(256) refusal, X509->VncAuth downgrade via switching proxy = DowngradeBlocked, 20 resizes < 1 s, input smoke, x11vnc cursor.
- golden_frames 4/4: Raw hash fixture, ZRLE/Hextile/Tight(2 levels) exact, JPEG q9/q6 >= 35 dB, x11vnc raw/zrle/tight/hextile equal to TigerVNC reference.
- recorded_streams: 4 fixtures (1.5-5.5 KB each), replay green, truncated stream fails fast.
- `cargo clippy -p redesk-vnc -p redesk-ffi -p redesk-core --all-targets -D warnings`, `cargo fmt --all --check`, `cargo build --workspace`,
  `cargo test -p redesk-core --all-features`: clean. (`cargo fmt --all` reformatted a few of WP-B's files too.)

## Protocol facts learned (vs spec text)
- VeNCrypt 0.2: after the client's subtype there is a 1-byte ack (1 = ok) before TLS. Implemented, covered by tests.
- QEMU key / Extended Clipboard rects are advertisements without payload: handled before `Decoders::decode`.
- `display -window root` in the test image does not exit: run in background in entrypoint.sh.

## Decisions / open points
1. Policy messages (SSH tunnel hint, anon TLS) are only in `SessionError.detail` (log). User-facing text = message_key
   (`TrustRejected`/`ProtocolError`). A UI hint needs a new DisconnectReason field or Prompt kind: P10 question.
2. `SecurityRefused` maps to `TrustRejected` (non-retryable); server EOF of a running session = `ServerClosed` (not retried), other I/O = `NetworkLost`.
3. Queued input on reconnect: dropped (driver `discard_stale`), same as loopback; view-only enforced in `VncControl`.
4. Numpad scancodes -> KP digit keysyms (server applies NumLock); Pause = (0x45, ext) -> XF Pause / QEMU 0xC6; X2 mouse button not sent (8-bit mask).
5. Init (post-auth) has a 30 s timeout; handshake has none (prompts can take long, driver cancel drops it).
6. Not done: bench (WP-B), manual matrix (de-DE/fr-FR on real remote), idle-CPU measure, seed corpus for my 3 fuzz targets (corpus dir is gitignored).
7. `Frames` sink copies the whole fb per update in tests only.

## Files (new unless noted)
core/crates/redesk-vnc/src/{pixel_format,quality_presets,client_messages,server_messages,keysym,input_mapper,clipboard,handshake,init,session,connector,error_map,stream,fuzz_entry}.rs, src/security/*, lib.rs + Cargo.toml (own lines);
tests/{handshake_scripted,vencrypt_tls_scripted,tigervnc_integration,golden_frames,recorded_streams,quality_presets_table,keysym_table}.rs, tests/live/mod.rs, tests/fixtures/{golden,recorded}/;
fuzz/fuzz_targets/{handshake,server_messages,ext_clipboard}.rs; redesk-core: trust/{trust_decision,mod}.rs, session/trust_hook.rs (modified), tests/trust_decision.rs (modified);
redesk-ffi/src/composition_root.rs (modified); tests/servers/vnc/*; docs/explanation/vnc-session.md.

## Review fixes (second pass)
- H1: VeNCrypt restart. `handshake::run_with_restart` + `Reopen` trait (core `TransportOpener` adapter in connector.rs); restart only when no X509 subtype and an allowed fallback was offered; max one restart. Fixture `TLSVnc,VncAuth` (port 15908); live tests (connects after restart / refused with anon-TLS key without opt-in); scripted duplex restart test. Small core touch: exported `TransportOpener` from `redesk_core::session`.
- H2: 20 s per-step deadlines (`stream::Io` methods, TLS wrapped); expiry -> `Timeout` retryable; paused-time tests (silent server, silence after credentials).
- M1: `ConnectError::Refused(Refusal)` with keys `disconnect.vnc.{unencrypted_refused,anon_tls_unsupported,auth_stripped,plain_refused}`, all TrustRejected non-retryable (listed in docs).
- M2 test: `x509_accepted_with_wrong_password_still_blocks_a_later_vnc_auth_only_offer` (live, passes with the core change).
- M4: verifier only captures; chain validation in `spawn_blocking` before the trust check.
- L1 resize + clipboard push gated by view-only (tester's resize test adapted); L2 zeroize (X509Plain msg, DES key, clipboard text, provide buffer); L3 wheel remainder per axis; L4 old keysym released; L5 refresh coalesced (a strict count is unsafe: servers merge requests, which would stall re-arming); L7 Request/Peek answered only after our Notify; L8 no Extended Clipboard request/caps when clipboard off.
- Flaky `wrong_vnc_password...`: two causes. (a) code: a failed SecurityResult now always yields AuthFailed (missing reason = empty; close right after credentials = refused login), with scripted tests. (b) root cause of the 6/10 failures: TigerVNC's login blacklist ("Too many security failures" -> empty type list -> ConnectFailed) after a few failed logins from one IP. Fixed in the fixture with `-BlacklistThreshold 1000000`; 12/12 isolated runs pass.
- M5: seed corpus for handshake (5), server_messages (6), ext_clipboard (5) under fuzz/corpus/ (not ignored).
- Results: cargo build --workspace, cargo test -p redesk-vnc (119 lib + all test files), live tigervnc_integration 17/17 and golden 4/4, cargo test -p redesk-core --all-features, clippy -D warnings (vnc/core/ffi), fmt check, fuzz `cargo +nightly check --bins`: all green. Built with CARGO_TARGET_DIR=D:\redesk-target.
