# P07 WP-B decoders: implementation report (2026-12-02)

## Result
All WP-B items done. `cargo build -p redesk-vnc` OK; decoder tests: 106 lib + 15 roundtrip + 5 corpus-smoke pass.
`cargo clippy -p redesk-vnc --all-targets -- -D warnings`: my files clean; 2 errors remain in WP-A files
(`security/vnc_des.rs:38` chunks_exact_to_as_chunks, `error_map.rs:101` single-element for loop). Told agent A.

## Files (all under core/crates/redesk-vnc)
- src: `framebuffer.rs` (new/resize/check_rect/pixel + fill_rect, put_pixels_bgrx/bgr3/rgb3, copy_rect overlap-safe; row slices, validated once per call, errors not panics), `zlib_stream.rs`, `encodings/{mod,byte_reader,raw,copyrect,hextile,zrle,tight,tight_filters,tight_jpeg,cursor,desktop_size,last_rect}.rs`
- `limits.rs`, `wire.rs`: unchanged (no extra fields needed; ExtendedDesktopSize screens bounded by u8 count = 255)
- lib.rs: added only `mod zlib_stream;`. Cargo.toml: deps + `[[bench]]`.
- tests: `tests/decoder_roundtrip.rs`, `tests/corpus_smoke.rs`, `tests/support/encoders.rs` (test encoders: hextile, zrle all 5 tile kinds, tight fill/copy/palette 1bit+8bit/gradient + reset bits, jpeg wrapper; shared with the bench via `#[path]`)
- fuzz: `fuzz/{Cargo.toml,fuzz_common.rs,.gitignore}`, targets hextile/zrle/tight/cursor (mine), handshake/server_messages/ext_clipboard (placeholders "owned by WP-A"), corpus 21 small seeds (incl. a real JPEG rect)
- `benches/decode_throughput.rs`

## Contract
No signature changes. Additions only: `Framebuffer::{fill_rect, put_pixels_bgrx, put_pixels_bgr3, put_pixels_rgb3, copy_rect, pixel}`. `check_rect` accepts zero-area rects inside the canvas (draws nothing, no dirty mark).
Decoders::decode behaviour for A:
- pixel encodings: rect checked against fb first (Protocol error), dirty rect marked once on success.
- DesktopSize/ExtendedDesktopSize: validates non-zero + `max_fb_*` (Limit) before returning; ExtDesktopSize with status != 0 skips size validation.
- Cursor: width/height 0 -> Hidden; > max_cursor_side -> Limit; hotspot clamped into the image.
- Pseudo-rects with no payload that servers send to advertise features (QEMU ext key -258, ExtendedClipboard 0xC0A1E5CE) are NOT handled in `decode` (unknown encoding => Protocol error). WP-A must intercept them before calling decode (adding a RectOutcome variant would break A's exhaustive matches).

## Design notes
- ZRLE inflate bound = 4*area + 391*tiles; Tight inflate exact = filtered size. Excess = `Limit`, short = `Protocol`. Whole chunk input must be consumed (sync marker consumed so next rect stays aligned). Retained scratch released above 32 MiB.
- Tight: TPIXEL R,G,B (verified against rfbproto text); control types 0x8 fill, 0x9 JPEG, 0xA/0xE basic without zlib (per spec text), 0..7 basic with stream id; 1-colour palette accepted (1 bpp); palette > `max_tight_palette` -> Limit; reset bits applied before decode for all types; compact length 22 bits capped by `max_compressed`.
- JPEG: zune-jpeg 0.5.15, default safe options (no intrinsics), header dims must equal rect, `catch_unwind` around the third-party decode (panic => Protocol error).
- Every decode error fatal; no resync. `#![deny(unwrap_used, indexing_slicing)]` in framebuffer, zlib_stream and all decoder modules (tests allowed).

## New crates and licenses (lead: deny.toml / supply-chain)
| crate | version | license | use |
|---|---|---|---|
| flate2 (rust_backend) | 1.1.11 | MIT OR Apache-2.0 | zlib inflate |
| miniz_oxide | 0.9.1 | MIT OR Zlib OR Apache-2.0 | flate2 backend |
| adler2 | 2.0.1 | 0BSD OR MIT OR Apache-2.0 | miniz_oxide |
| crc32fast | 1.5.6 | MIT OR Apache-2.0 | flate2 |
| simd-adler32 | 0.3.10 | MIT | miniz_oxide |
| zune-jpeg | 0.5.15 | MIT OR Apache-2.0 OR Zlib | Tight JPEG |
| zune-core | 0.5.4 | MIT OR Apache-2.0 OR Zlib | zune-jpeg |
| jpeg-encoder (dev only) | 0.7.1 | (MIT OR Apache-2.0) AND IJG | tests/bench JPEG vectors; IJG needs a deny.toml allowance or replace by a checked-in JPEG blob |
Fuzz crate only (own lockfile, not in workspace): libfuzzer-sys 0.4, arbitrary.
No code borrowed from vnc-rs or any GPL project: no NOTICE entry from WP-B.

## Fuzz
- Side effect to flag: `cargo +nightly --version` made rustup auto-install the nightly toolchain (rustup auto-install is on). `cargo-fuzz` is NOT installed; I did not install it.
- fuzz crate compiles: `cargo +nightly check --bins` in `fuzz/` OK (all 7 bins).
- Manual libFuzzer build on Windows MSVC (sancov RUSTFLAGS) fails at link (LNK1561, no entry point), so no libFuzzer runs were possible here. Nightly 10 min/target must run on Linux CI (generic fuzz.yml).
- Substitute: `tests/corpus_smoke.rs` replays the corpus and mutates it (bit flip, overwrite, truncate, splice, boundary values) through the same driver as the targets. One run of 60,000 mutations per seed in release (about 1.2M decodes over hextile/zrle/tight/cursor) + 20,000 JPEG mutations: no panic, hang or OOM. No crashes found, so no crash regression tests yet. Default test run uses 1500 rounds/seed (<1 s); `SMOKE_ROUNDS=N` for longer.
- Not covered by that substitute: ASAN-class bugs (irrelevant, safe Rust except inside zune-jpeg's own code) and coverage-guided exploration of zlib-compressed tight/zrle payloads (ZRLE target wraps raw tile data in stored deflate blocks to reach the tile parser).

## Bench (release, observational, single thread, 1920x1080 full frame, synthetic content, this laptop)
| case | ms/frame | fps | wire/frame |
|---|---|---|---|
| zrle desktop-like | 5.5-5.8 | 174-183 | 321 KiB |
| zrle smooth (6 MB inflate) | 27.5-28.4 | 35-36 | 6.1 MiB |
| zrle noise (worst case) | 27.7 | 36 | 6.4 MiB |
| tight copy desktop-like | 6.8 | 148 | 283 KiB |
| tight gradient smooth | 19.8-21.1 | 47-50 | 107 KiB |
| tight palette(8) | 9.1 | 110 | 235 KiB |
| tight fill | 1.4 | 699 | - |
| tight jpeg q80 (zune-jpeg) | 9.5 | 106 | 289 KiB |
Typical content clears 60 fps; incompressible full-frame ZRLE is inflate-bound (~300 MB/s miniz_oxide) at ~36 fps. Tight rect payloads above 4 MiB cannot be represented (22-bit compact length), so the noise-with-Tight case was dropped from the bench.

## Open questions
- jpeg-encoder's IJG license in dev-deps: allow in deny.toml or swap for a static JPEG fixture?
- Should WP-A handle QEMU/ExtendedClipboard advertise pseudo-rects before `decode`, or do you want a `RectOutcome::Ignored` variant (needs A's match arms updated)?
- Gradient filter implemented per spec for 24-bit TPIXEL only (our fixed format); fine unless the pixel format contract changes.

**Status:** DONE_WITH_CONCERNS
**Summary:** Framebuffer helpers, zlib stream, all decoders (raw, copyrect, hextile, zrle, tight+filters+JPEG, cursor, desktop sizes, last rect), test encoders and round-trip/limit tests, fuzz crate with 4 targets and corpus, and the throughput bench are done. 126 decoder tests pass; my files are clippy-clean.
**Concerns/Blockers:** (1) no real libFuzzer run possible here (cargo-fuzz missing, Windows link fails), replaced by a mutation smoke test; Linux CI must run the 10 min nightly. (2) The nightly toolchain was auto-installed by rustup when I probed it. (3) Two clippy errors in WP-A files block the crate-wide clippy gate. (4) jpeg-encoder dev-dep carries an IJG license term. (5) WP-A must intercept QEMU/ExtendedClipboard advertise pseudo-rects before `decode`.

## Review fixes (2026-12-02)
- M3: `ZlibStream::trim()` (releases output scratch above 32 MiB) now called by ZRLE and Tight right after each rect; Tight also drops its `scratch`/`pixels` Vecs above 32 MiB. Tests: `zlib_stream::trim_releases_oversized_scratch`, `tight::large_rect_does_not_pin_scratch_memory` (3600x3000 rect).
- L6: zero-area Tight JPEG rect consumes the compact-length payload and returns Ok (no draw). Test: `tight::zero_area_jpeg_consumes_payload_and_draws_nothing` (checks the next message stays aligned).
- Verified (CARGO_TARGET_DIR=D:\redesk-target): `cargo test -p redesk-vnc` all green (114 lib, 15 roundtrip, 5 smoke, A's suites), `clippy --all-targets -D warnings` clean, rustfmt applied to my files only.
