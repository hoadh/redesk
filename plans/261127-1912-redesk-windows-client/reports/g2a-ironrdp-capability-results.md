# G2a results: IronRDP MVP capability spike (Phase 03)

Date: 2026-12-01. Machine: dev-01 (AMD Ryzen 9 8945HS, 16 logical CPUs, ~46 GB, Win11 Pro 10.0.26300, Rust 1.99.0).
Spike: `spikes/ironrdp-capability/` (standalone, own `Cargo.lock`). Raw evidence: `spikes/ironrdp-capability/evidence/xrdp-dev-01/` (report, PNG dumps, run log) and `spikes/ironrdp-capability/deps/` (tree + deny outputs).
Server used: xrdp 0.9.24 / xorgxrdp 0.9.19 in the `tests/servers/rdp` container (test-only creds from `tests/servers`, GPL fixture only, never linked).
Not available this run: Win11/WS2025 lab, domain/KDC, RDSH licensing, team laptops. Docker Desktop was started (`Docker Desktop.exe`); the xrdp service ran and is stopped at the end.

## G2a recommendation: PENDING-LAB (leaning GO-with-fixes)

- No FAIL on anything testable here. No IronRDP defect found. Everything IronRDP-side that xrdp can exercise works (TLS, trust-hook ordering, downgrade refusal, RFX and bitmap, fast-path input, cliprdr Unicode text both ways, pointer bitmaps, rdpfile, server-name separation).
- 8 of 13 rows cannot be closed without Windows servers (2, 4, 5, 6, 7, 8, 11, 13); harness is ready, one command per server (README).
- Row 12 needs two small `core/deny.toml` edits and one advisory ignore before `ironrdp-mstsgu` can enter the workspace (below). Nothing blocks the must-have set.
- Not a GO yet: rule is "all 12 M rows PASS". Current M tally: PASS 3 (1, 9, 10), PARTIAL 2 (3, 12), BLOCKED-LAB 7 (2, 4, 5, 6, 7, 8, 11).

What remains for the lab (in order): row 2 live NTLM NLA (three identity forms) plus NLA packet-level ordering proof (row 1 with `--lab`); row 5 resize with `DeactivateAll`; row 3 GFX/RFX on Windows; rows 4, 6, 7 acceptance; row 8 on RDSH; row 11 gating number on a team laptop; row 13 Kerberos (needs a redesk `NetworkClient`).

## 13-row matrix

Versions pinned exact (verified on crates.io 2026-12-01; the addendum's meta crate `ironrdp 0.17.0` is not used directly):
`ironrdp-connector =0.12.0`, `-session =0.13.0`, `-async =0.12.0`, `-tokio =0.12.0`, `-tls =0.3.0` (feature `rustls` = aws-lc-rs), `-cliprdr =0.9.0`, `-displaycontrol =0.10.0`, `-dvc =0.10.0`, `-egfx =0.5.0`, `-egfx-native =0.2.0` (Windows only), `-graphics =0.11.0`, `-input =0.9.0`, `-pdu =0.11.0`, `-core =0.3.1`, `-svc =0.10.0`, `-rdpfile =0.1.1`, `-mstsgu =0.1.0` (optional spike feature `mstsgu`). Transitive of note: `sspi 0.23.0`, `picky 7.0.0-rc.26`, `rsa 0.10.0-rc.18`, `rustls 0.23.46`, `aws-lc-rs 1.19.0`/`aws-lc-sys 0.47.0`.

| # | Capability | Status | Evidence (xrdp unless noted) |
|---|---|---|---|
| 1 | TCP+TLS, cert capture, async trust hook before CredSSP, pin-before-chain | **PASS** (xrdp, TLS-only path; NLA path re-run in lab) | Hook sits between `ironrdp_tls::upgrade_with_certificate_validation` and `mark_as_upgraded`/`connect_finalize` (details below). Reject-unknown run: relay client bytes at decision = 372 = final 372, connection aborted. Pin-mismatch run: rejected although user answer was "accept" (no fall-through), 372 = 372. Pin-match run: client bytes after decision = 1875, session connected. Pin-before-chain order proven by unit tests. TLS 1.3 / `TLS13_AES_256_GCM_SHA384`; xrdp self-signed -> `UnknownIssuer`. |
| 2 | NLA/CredSSP NTLM; HYBRID/HYBRID_EX only; downgrade rejected | **BLOCKED-LAB** (offline part PASS) | `Config{enable_credssp:true, enable_tls:false, enable_standard_rdp_security:false}` puts `requestedProtocols = 0x0a` on the wire (parsed off the relay). Mock server selecting `SSL`: client errors `client advertised HYBRID \| HYBRID_EX, but server selected SSL`, 0 client bytes afterwards. Real xrdp selects `STANDARD_RDP_SECURITY`: refused the same way before any TLS (client sent 44 bytes = X.224 only). Live NTLM login for user / DOMAIN\user / UPN not run. |
| 3 | Graphics: bitmap, RFX, GFX non-AVC -> framebuffer + dirty rects | **PARTIAL** | 1280x800 framebuffers + PNGs (`row03-*.png`). RFX session: decode path `SurfaceBits RemoteFx`, full-screen dirty union (0,0)-(1279,799). Bitmap-only session: `RDP6_BITMAP_STREAM` x324 (xrdp picks RDP6 compression when RFX is off). GFX non-AVC not negotiated: xrdp 0.9.24 has no RDPEGFX. |
| 4 | Fast-path input: scancode, unicode, mouse incl. X1/X2/wheel/hwheel | **BLOCKED-LAB** (xrdp PASS) | Server flags `SCANCODES\|MOUSEX\|FASTPATH_INPUT\|UNICODE\|FASTPATH_INPUT_2\|TS_MOUSE_HWHEEL`. Encoded: 2 keyboard, 5 mouse (move/click/wheel/hwheel), 4 `MouseEventEx` (X1/X2), 2 unicode events. Session survived; a right click opened the openbox root menu (server-driven dirty rects, `row04-after-input.png`). |
| 5 | Display Control dynres | **BLOCKED-LAB** (xrdp inconclusive) | `DISPLAYCONTROL` caps received (16 monitors, area 134217728). Two `MONITOR_LAYOUT` variants sent. xrdp resized its X screen to 1024x768 (dirty union (0,0)-(1023,767), white fill beyond) but never sent Deactivate-All, so no reactivation and client framebuffer stayed 1280x800. Looks like a server limitation, not a client defect; needs Windows. Reactivation code path (`ConnectionActivationFactory`) is implemented but unexercised. |
| 6 | cliprdr text both ways (Windows backend threading noted) | **BLOCKED-LAB** (xrdp PASS) | Init sequence works only if the app calls `initiate_copy` when the backend gets `on_request_format_list` (Monitor Ready); then `ready`. Client->server `"redesk-g2a client->server é中"` read back by `xclip` in the session (match). Server->client `xclip` text received (match); formats `[13,16,1,7]`. Backend callbacks run on the session pump thread. Windows backend threading: see notes. |
| 7 | Pointer shapes | **BLOCKED-LAB** (xrdp PASS) | With `pointer_software_rendering=false`: 2 `PointerBitmap` (32x32) events. With `true` the cursor is composited into the framebuffer (rows 3-5 PNGs). |
| 8 | Licensing PDUs on RDSH: no crash | **BLOCKED-LAB** (xrdp PASS) | xrdp only does the valid-client shortcut; `connect_finalize` completes licensing, session alive. Real CAL exchange needs WS2025 RDSH. |
| 9 | `ironrdp-rdpfile` parses mstsc UTF-16LE BOM .rdp | **PASS** | Fixture `fixtures/mstsc-utf16le-bom.rdp` (UTF-16LE + BOM, `Café 中文`, `CONTOSO\jdoe`, gateway, 18 keys). `parse` needs `&str`: the crate does NOT decode UTF-16 or strip the BOM (naive parse: 0 properties, 19 errors). With the caller-side shim `decode_rdp_bytes`: 0 errors, all values correct, `write()`+`parse()` round-trips. Quirks fixture: 3 errors reported, no panic, `a:b:c` value kept. |
| 10 | Server name != socket addr | **PASS** | Socket = relay `127.0.0.1:<port>`; TLS name `rdp-target.test`. ClientHello SNI read off the wire = `rdp-target.test`; `connect_finalize(.., ServerName::new("rdp-target.test"), ..)` => SPN `TERMSRV/rdp-target.test`. Connected end to end. |
| 11 | SW H.264 baseline (egfx-native AVC420) | **BLOCKED-LAB** (dev-01 micro-benchmark recorded) | See SW H.264 section. |
| 12 | `cargo tree -e features` for must-have set + mstsgu; allowlist + crypto provider | **PARTIAL** | See dependency section. Current `core/deny.toml` fails for the +mstsgu set (2 fixes + 1 advisory ignore); verified fixed config passes. |
| 13 | Kerberos via sspi-rs (S, record only) | **BLOCKED-LAB** | API present: `ironrdp_connector::credssp::KerberosConfig{kdc_proxy_url, hostname}` passed as the last arg of `connect_finalize`; KDC traffic goes through the `NetworkClient` trait. Spike uses a `NoNetwork` client (refuses) so `reqwest` stays out of the must-have set. |

## Trust hook: exactly where it sits

IronRDP connector state machine (`ironrdp-connector 0.12.0`, driven by `ironrdp-async 0.12.0`):

1. `connect_begin(&mut framed, &mut connector)`: runs `ConnectionInitiation{SendRequest, WaitConfirm}` (X.224 CR/CC, plaintext) and stops when `connector.should_perform_security_upgrade()` (state `EnhancedSecurityUpgrade`). The downgrade check is inside this step.
2. Caller owns the socket: `framed.into_inner_no_leftover()` then `ironrdp_tls::upgrade_with_certificate_validation(tcp, server_name, DangerouslyAcceptInvalidCertificate)`. Used only to capture the certificate; it returns the leaf `x509_cert::Certificate`, the full chain is read from `tls.get_ref().1.peer_certificates()`.
3. **Trust hook**: fingerprint (SHA-256 of the leaf DER), then `decide(stored_pin, fp, chain_ok)`: pin match -> accept; pin mismatch -> reject (chain not consulted); no pin + chain valid -> accept; no pin + chain invalid -> ask user (async). Chain validity is computed post-handshake with `rustls::client::WebPkiServerVerifier::verify_server_cert` (sync, no I/O). Reject = drop `tls` and `connector`; `connect_finalize` is never called.
4. `mark_as_upgraded(should_upgrade, &mut connector)` then `connect_finalize(upgraded, connector, &mut framed, &mut network_client, ServerName, server_public_key, kerberos_config)`. Its first action is `perform_credssp_step` when `should_perform_credssp()` (NLA); in TLS-only mode the first secret-bearing PDU is ClientInfo.

Proof of "no secret before the decision" (relay counters, TLS 1.3, xrdp): wire log of a rejected run = `c>s 44` (X.224 CR), `s>c 19`, `c>s 248` (ClientHello), `s>c 1320`, `c>s 80` (client Finished), `s>c 510`, then nothing from the client; counter at decision (372) equals the final counter (372). The accepted run's first post-decision client chunk is 413 bytes (ClientInfo flight) after the hook returned. A 250 ms settle sleep before the decision lets the relay counter quiesce, so the evidence is not racy.

Caveats found:
- The X.224 Connection Request carries the user NAME as an `mstshash` cookie in plaintext before TLS, i.e. before any trust decision (password never). Empty username in `Credentials::UsernamePassword` suppresses it (tested: cookie absent, TPKT 19 bytes). Product call: suppress by default for tunneled/untrusted hosts; keep for brokers that need it.
- NLA ordering is by construction here, not by packet capture; the lab run (NlaOnly) shows the CredSSP token as the first post-decision client bytes.
- `ConnectorError::kind` is accessed through the method `kind()`; error text for downgrade is a `Reason` string, so downgrade detection by string match is brittle (we also match `Negotiation(_)`). Prefer a typed variant upstream.

## Row 12: dependency reality

Method: `cargo tree -e features --target x86_64-pc-windows-msvc` for (a) must-have set = connector, session, async, tokio, tls(`rustls`), cliprdr, displaycontrol, dvc, egfx, egfx-native, graphics, input, pdu, core, svc, rdpfile (+ the spike's own sha2/png/x509-cert/rustls); (b) = (a) + `ironrdp-mstsgu` (cargo feature `mstsgu` of the spike, which also enables `ironrdp-mstsgu/rustls`). Full dumps: `deps/tree-a-must-have.txt` (1925 lines), `deps/tree-a-must-have-ring.txt`, `deps/tree-b-with-mstsgu.txt` (2477 lines). `cargo deny --config` is a top-level option (`cargo deny --manifest-path ... --config core/deny.toml check licenses bans sources`); the command in the brief errors with the flags after `check`.

Unique crates (normal edges): (a) 262, (b) 305 (+43).

| Question | (a) must-have set | (b) + mstsgu |
|---|---|---|
| HTTP crates present | **none** (no `reqwest`, `hyper`, `hyper-util`) | `reqwest 0.12.28`, `hyper 1.13.0`, `hyper-util 0.1.21`, `hyper-rustls 0.27.10`, `tokio-tungstenite 0.29.0`, `tower`, `tower-http`, `tokio-socks`, `http-body*` |
| Via which wrappers | n/a | `reqwest` <- `sspi` (mstsgu enables `sspi/network_client`; by feature unification this also turns reqwest on for `ironrdp-connector`'s sspi). `hyper` <- `ironrdp-mstsgu`, `hyper-util`, `reqwest`, **`hyper-rustls`**. `hyper-util` <- `ironrdp-mstsgu`, `reqwest`, **`hyper-rustls`**. |
| Crypto provider | aws-lc-rs 1.19.0 / aws-lc-sys 0.47.0 only (`ironrdp-tls/rustls`; sspi default feature `aws-lc-rs`). With `ironrdp-tls/rustls-ring` instead: `ring 0.17.14` only (no aws-lc), also viable for (a) | aws-lc-rs only when the app uses `ironrdp-tls/rustls`. If the app uses `rustls-ring` AND mstsgu (which forces aws-lc via `ironrdp-tls/rustls`), BOTH providers compile into rustls: provider auto-selection then fails at runtime unless one is installed explicitly. Recommendation: single provider = aws-lc-rs everywhere (already accepted in ADR 0005). `ironrdp-mstsgu` has no ring option (upstream candidate). |
| License findings | none | `portpicker 0.1.1` = **Unlicense** (public domain dedication, via `sspi` `network_client`). Not in the allow list. aws-lc expressions pass via the existing `OpenSSL` allow. |
| `core/deny.toml` matches? | Yes: `bans ok, licenses ok, sources ok` (config copy with `all-features=false`) | **No**: 3 errors: `hyper` and `hyper-util` banned (parent `hyper-rustls` not a wrapper) and `portpicker` Unlicense rejected. With the proposed diff all four checks pass (`deps/deny-b-proposed.txt`). |
| Advisories (extra) | **FAIL**: RUSTSEC-2023-0071 (Marvin, `rsa 0.10.0-rc.18`) | same |

RUSTSEC-2023-0071: `rsa =0.10.0-rc.18` is pinned exactly by `sspi 0.23.0`, `picky 7.0.0-rc.26`, `winscard 0.4.0`, so it is in the must-have set (via `ironrdp-connector`) and cannot be bumped by us. In sspi 0.23.0 source `rsa` appears only in `pku2u/validate.rs`, `pku2u/cert_utils/validation.rs` and a `lib.rs` re-export (public-key side, PKU2U certificate validation), never on the password NLA path. The advisory text says the 0.10 series contains the constant-time rewrite. CI runs `cargo audit --deny warnings` (`core/.cargo/audit.toml`), so the ignore is needed the day IronRDP enters `core/`. Also note pre-release crates in the must-have tree (`picky 7.0.0-rc.26`, `rsa 0.10.0-rc.18`): cargo-vet exemptions grow accordingly.

Duplicate-version warnings (warn level only): `rand 0.8/0.9/0.10`, `getrandom 0.2/0.3/0.4`, `thiserror 1/2`, `der`, `digest`, `sha1`, `windows-sys`, and others; none blocking.

### Proposed changes for core/deny.toml and ADR 0005

(The orchestrator applies these; I did not touch `core/` or `docs/.../0005`.) Verified with a copy of `core/deny.toml`: `cargo deny --manifest-path spikes/ironrdp-capability/Cargo.toml --config spikes/ironrdp-capability/deps/deny-b-proposed.toml check` -> `advisories ok, bans ok, licenses ok, sources ok` (all features including `mstsgu`).

`core/deny.toml`:

```diff
 [advisories]
 version = 2
 yanked = "deny"
-ignore = []
+ignore = [
+  # sspi/picky/winscard pin rsa =0.10.0-rc.18 (IronRDP NLA stack). In sspi 0.23.0 rsa is used only in pku2u
+  # certificate validation, never on the password NLA path; the advisory says 0.10 carries the constant-time
+  # rewrite. Re-check on every IronRDP/sspi bump (ADR 0001).
+  { id = "RUSTSEC-2023-0071", reason = "rsa 0.10.0-rc.18 pinned by sspi; not on the password NLA path" },
+]

+# sspi `network_client` (forced by ironrdp-mstsgu) pulls portpicker (Unlicense = public-domain dedication).
+# Crate-scoped, same pattern as the uniffi MPL exceptions.
+[[licenses.exceptions]]
+crate = "portpicker"
+allow = ["Unlicense"]

 deny = [
   { crate = "reqwest", wrappers = ["sspi"], reason = "HTTP client: only sspi network_client (Kerberos KDC proxy)" },
-  { crate = "hyper-util", wrappers = ["ironrdp-mstsgu", "reqwest"], reason = "HTTP client: only RD Gateway" },
-  { crate = "hyper", wrappers = ["ironrdp-mstsgu", "hyper-util", "reqwest"], reason = "HTTP client: only RD Gateway" },
+  { crate = "hyper-util", wrappers = ["ironrdp-mstsgu", "reqwest", "hyper-rustls"], reason = "HTTP client: only RD Gateway" },
+  { crate = "hyper", wrappers = ["ironrdp-mstsgu", "hyper-util", "reqwest", "hyper-rustls"], reason = "HTTP client: only RD Gateway" },
```

(`hyper-rustls` is the TLS connector of `reqwest`; it is itself only reachable through `reqwest`, so the wrapper chain stays closed. Add `hyper-rustls` to the wrapper lists only; do not allow it as a free dependency.)

`core/.cargo/audit.toml`: add `"RUSTSEC-2023-0071"` with the same reason and re-check trigger.

ADR 0005 additions (section "Aws-lc-rs exception" and telemetry guard item 6):
- Wrapper allowlist now includes `hyper-rustls` (reqwest's connector) for `hyper` and `hyper-util`.
- Crate-scoped license exception: `portpicker` (Unlicense) via `sspi/network_client`. Unlicense is a public-domain dedication; no obligation.
- Provider decision: single provider aws-lc-rs for the whole workspace (`ironrdp-tls` feature `rustls`, sspi default). Do not enable `ironrdp-tls/rustls-ring` next to mstsgu (two providers => runtime provider ambiguity). The must-have set alone would also build with ring-only; the choice is driven by mstsgu.
- Consequence of the residual-risk paragraph, now measured: enabling `ironrdp-mstsgu` anywhere turns `sspi/network_client` on for the whole graph, so `reqwest`/`hyper` link into the binary even for crates that only depend on `ironrdp-connector`. The must-have set without mstsgu has zero HTTP crates. The product `NetworkClient` must be redesk-owned (raw TCP/UDP KDC transport), never the `ironrdp-tokio` `reqwest` client.
- Advisory ignore RUSTSEC-2023-0071 (reason above).

Optional hardening (not required): gate gateway behind a cargo feature in `redesk-rdp` so a build without the gateway keeps the HTTP-free tree (a).

## Row 11: SW H.264 baseline

Labelled: **dev-01 (xrdp container host), synthetic stream, NOT the gating number.** xrdp 0.9.24 has no RDPEGFX/H.264, so the live AVC420 session is lab-only (`--lab`, code written: GFX client + `MediaFoundationH264Decoder`, session pumped on a dedicated std thread; unexercised).

Micro-benchmark (`--check 11`, release build): ffmpeg `testsrc2` 1920x1080 @30, x264 `main`, no B-frames, 300 access units (~7.5 MiB), decoded by `ironrdp_egfx_native::MediaFoundationH264Decoder` (CLSID_MSH264DecoderMFT, no D3D manager = software decode, plus CPU NV12->RGBA) on a dedicated `std::thread`:

| Metric | Result (two runs) |
|---|---|
| Pictures out | 300 of 300 (1920x1088 aligned) |
| ms/frame p50 / p95 / max | 16.3-19.3 / 20.7-22.4 / 26.2-26.8 |
| Max throughput | 52-60 fps |
| Paced 30 fps, process CPU | 72.6-76.3% of one core = 4.5-4.8% of the machine (16 logical CPUs) |

Reading: SW decode of 1080p30 costs about three quarters of one fast core on dev-01. On a 4-core laptop that is a visible but tolerable share; the real number must be taken on the team laptops with a Windows-sent AVC420 stream (row 11 lab step), where server-side encode latency and bursty keyframes also matter. Sets a provisional P09 target: HW decode only if the laptop baseline exceeds roughly one core at 1080p30.

Threading finding (important for the architecture): `MediaFoundationH264Decoder` already runs the MF transform on its own `h264-decoder` thread, but `H264Decoder::decode()` **blocks the calling thread** (mpsc `recv_timeout`, with a decode timeout after which the decoder is abandoned). `ActiveStage::process` calls it synchronously for each AVC frame, so the thread that pumps the session blocks per frame. Therefore: do not run the session pump on a shared Tokio worker; run it on a dedicated thread (own current-thread runtime), or `block_in_place`. The harness' lab path does the former.

## Other findings and upstream-issue candidates (do NOT file; for orchestrator review)

1. `ironrdp-mstsgu`: unconditionally enables `sspi/network_client` (reqwest, hyper, portpicker/Unlicense) even though a gateway session does not need Kerberos KDC proxying; no `rustls-ring` feature exposed. Ask: make `network_client` optional, expose provider choice.
2. `ironrdp-rdpfile`: `parse(&str)` only; no UTF-16LE/BOM handling although mstsc writes UTF-16LE+BOM. A BOM left in the text silently becomes part of the first key (0 properties, 19 errors in our fixture). Ask: add `parse_bytes`.
3. `ironrdp-tls`: `upgrade*` returns only the leaf certificate; callers needing a chain verdict must reach into `tls.get_ref().1.peer_certificates()`. The only non-dangerous hook is a sync callback inside the handshake. Ask: return the full chain, or document the "accept to capture, then decide" pattern used here.
4. `ironrdp-cliprdr` initialization is easy to get wrong: nothing happens until the app calls `initiate_copy` in response to `on_request_format_list`; `on_ready` only fires after the server answers that first format list. Doc gap.
5. Downgrade refusal is a `Reason(String)` error rather than a typed variant.
6. `rsa =0.10.0-rc.18` exact pin in `sspi`/`picky`/`winscard` blocks fixing RUSTSEC-2023-0071 downstream.
7. xrdp (not IronRDP): resizes its X screen after MONITOR_LAYOUT but sends no Deactivate-All; RDP6 bitmap path used when RFX is off. Not for IronRDP.
8. Positive: connector logs redact the password in `Debug` output (verified: the run log contains no password); `ConnectionInitiationWaitConfirm` already enforces `selected_protocol.intersects(requested_protocol)`; `enable_tls=false` omits SSL from the NLA request.

Windows cliprdr backend threading note (from `ironrdp-cliprdr-native/src/windows/mod.rs` docs, not run here): `WinClipboard` creates a hidden window (`CreateWindowExA`) and "is not thread safe, it should be used only in the main thread with a windows event loop (GUI thread)"; file copy/paste needs it created on an STA thread. Only the backend factory is usable from other threads. Backend callbacks (`CliprdrBackend: Send`) run wherever `ActiveStage` is pumped, and messages go back through a `ClipboardMessageProxy`. redesk must create `WinClipboard` on the WinUI/GUI STA thread and marshal between it and the session pump thread (P09). Verify in the lab.

## Conformance

- Clean room: only IronRDP public API and `crates/ironrdp/examples/screenshot.rs` (MIT/Apache) as a learning source; no FreeRDP/Remmina/GPL code. xrdp is used as a black-box server only (ADR 0005 item 5).
- No credentials committed or printed; test-only creds are referenced as "test-only creds from tests/servers". Harness refuses `--password` on argv and redacts `Debug`.
- The container was modified at runtime (apt `xclip`, `xterm` launched in the session) for rows 3 and 6; the image and `tests/servers` files are unchanged. Harness helper is optional (`REDESK_XRDP_CONTAINER`).
- Root `.gitignore` got one line: `/spikes/*/target/`.

## Unresolved questions

1. Gate wording: with 7 M rows lab-blocked, does the user accept "PENDING-LAB" as the G2a state until the lab runs, or should the lab build-out (P01) be pulled forward?
2. Product default for the X.224 `mstshash` cookie (username before trust): suppress by default for tunneled/untrusted hosts?
3. Is gateway (`mstsgu`) a v1 hard requirement? If not, keeping it behind a cargo feature keeps the HTTP-free tree (a) and avoids the deny/advisory edits until needed.
4. Who owns the lab runs (row 11 gating number needs a team laptop plus a Windows host sending AVC420)?
