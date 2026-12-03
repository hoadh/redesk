# P07 VNC: work packages (2026-12-02)

Spec: `../phase-07-vnc-client.md`. Interfaces pre-written by lead (compile, `todo!()` bodies):
`core/crates/redesk-vnc/src/{error.rs, limits.rs, wire.rs, framebuffer.rs, encodings/mod.rs}`.

Core changes already landed by lead (do not redo):
- Lazy credentials: `ConnectContext.credentials: CredentialSource` (`username()`, `async resolve()`, `forget()`).
  Call `resolve()` ONLY after the trust check and ONLY when the negotiated security sends a secret.
- `VncSettings` (redesk-core `profile/vnc_settings.rs`): `encoding, quality, compression, view_only, clipboard,
  show_remote_cursor, preset (best|balanced|low_bandwidth|custom), auth (password|none), allow_unencrypted,
  shared, dynamic_resize`. FFI record not extended yet (P10 UI).

## WP-A protocol + session (agent A)
Owns: `connector.rs, handshake.rs, init.rs, session.rs, server_messages.rs, client_messages.rs, pixel_format.rs,
keysym.rs, clipboard.rs, quality_presets.rs, security/{mod,none,vnc_des,vencrypt}.rs`, error mapping to
SessionError, `redesk-ffi` connector registration, `tests/servers/vnc/*`, `tests/{tigervnc_integration,
golden_frames, recorded_streams, quality_presets_table, keysym_table}.rs` + fixtures (recorder util),
fuzz targets `fuzz/fuzz_targets/{handshake,server_messages,ext_clipboard}.rs`, `docs/explanation/vnc-session.md`.

## WP-B decoders (agent B)
Owns: `limits.rs, wire.rs, framebuffer.rs, zlib_stream.rs, encodings/*` (raw, copyrect, hextile, zrle, tight,
tight_filters, cursor, desktop_size, last_rect), decoder unit tests (hand-built vectors, test encoders),
`fuzz/Cargo.toml` (registers all 7 bins) + decoder targets `{hextile,zrle,tight,cursor}.rs` + seed corpus,
`benches/decode_throughput.rs`.

## Shared rules
- `redesk-vnc/Cargo.toml` and `src/lib.rs`: both edit; re-read before each edit, only touch your own lines.
- Contract files (`framebuffer.rs`, `encodings/mod.rs` public items, `wire.rs`, `error.rs`): signature changes
  need a SendMessage to the other agent first.
- Supply chain (`deny.toml`, `supply-chain/`) is done by lead at the end; just report new crates + licenses.
