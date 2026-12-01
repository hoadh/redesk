# G2a capability run

| # | Capability | Status |
|---|---|---|
| 1 | TCP+TLS, cert capture, trust hook before CredSSP, pin-before-chain | PASS |
| 2 | NLA/CredSSP NTLM; HYBRID/HYBRID_EX only; downgrade rejected | BLOCKED-LAB |
| 3 | Graphics: bitmap, RFX, GFX non-AVC -> framebuffer + dirty rects | PARTIAL |
| 4 | Fast-path input: scancode, unicode, mouse incl. X1/X2/wheel/hwheel | BLOCKED-LAB |
| 5 | Display Control dynres | BLOCKED-LAB |
| 6 | cliprdr text both ways | BLOCKED-LAB |
| 7 | Pointer shapes | BLOCKED-LAB |
| 8 | Licensing PDUs on RDSH: no crash | BLOCKED-LAB |
| 9 | ironrdp-rdpfile parses mstsc UTF-16LE BOM .rdp | PASS |
| 10 | Server name != socket addr (tunnel via TCP relay) | PASS |
| 11 | SW H.264 baseline: egfx-native AVC420 1080p, CPU% + ms/frame, dedicated thread | BLOCKED-LAB |
| 12 | cargo tree -e features: must-have set + mstsgu; allowlist + crypto provider | PARTIAL |
| 13 | Kerberos via sspi-rs (record only) | BLOCKED-LAB |

## Row 1 - TCP+TLS, cert capture, trust hook before CredSSP, pin-before-chain (PASS)

- A reject-unknown: tls=Some("TLSv1_3")/Some("TLS13_AES_256_GCM_SHA384") fp=d06058f54f52187abf5ef018e6a5b8afb38c0ed3b46e6c4fe4a6b20cf51e79ee chain_error=Some("invalid peer certificate: UnknownIssuer") decision='reject: user rejected unknown cert' hook_at=295ms
- A reject-unknown: wire chunks (time dir bytes) = ["0ms c>s 44", "3ms s>c 19", "30ms c>s 248", "32ms s>c 1320", "32ms c>s 80", "33ms s>c 255", "33ms s>c 255", "296ms s>c 24"]
- A reject-unknown: relay c2s at decision=Some(372), c2s final=372, s2c final=1873
- A: aborted_by_hook=true, zero client bytes after decision=true
- A: pre-TLS X.224 request parsed = Some(X224Request { tpkt_len: 44, cookie: Some("redesk"), requested_protocols: Some(1) })
- B pin-mismatch: tls=Some("TLSv1_3")/Some("TLS13_AES_256_GCM_SHA384") fp=d06058f54f52187abf5ef018e6a5b8afb38c0ed3b46e6c4fe4a6b20cf51e79ee chain_error=Some("invalid peer certificate: UnknownIssuer") decision='reject: pin mismatch (chain not consulted)' hook_at=267ms
- B pin-mismatch: wire chunks (time dir bytes) = ["0ms c>s 44", "4ms s>c 19", "4ms c>s 248", "7ms s>c 1320", "7ms c>s 80", "7ms s>c 255", "8ms s>c 255", "267ms s>c 24"]
- B pin-mismatch: relay c2s at decision=Some(372), c2s final=372, s2c final=1873
- B: mismatched pin rejected without fall-through, silent after decision=true
- B2: empty username => cookie suppressed=true (Some(X224Request { tpkt_len: 19, cookie: None, requested_protocols: Some(1) }))
- C pin-match: tls=Some("TLSv1_3")/Some("TLS13_AES_256_GCM_SHA384") fp=d06058f54f52187abf5ef018e6a5b8afb38c0ed3b46e6c4fe4a6b20cf51e79ee chain_error=Some("invalid peer certificate: UnknownIssuer") decision='accept: pin match' hook_at=268ms
- C pin-match: wire chunks (time dir bytes) = ["0ms c>s 44", "4ms s>c 19", "4ms c>s 248", "6ms s>c 1320", "6ms c>s 80", "7ms s>c 255", "7ms s>c 255", "268ms c>s 413", "270ms s>c 123", "270ms c>s 34", "270ms c>s 30", "270ms s>c 33", "271ms c>s 46", "271ms s>c 74", "271ms c>s 383", "272ms s>c 359", "272ms c>s 192", "273ms s>c 503", "273ms c>s 534", "273ms c>s 58", "273ms c>s 124", "273ms c>s 62", "276ms s>c 272", "282ms s>c 6490", "434ms s>c 16384", "434ms s>c 10050"]
- C pin-match: relay c2s at decision=Some(372), c2s final=2248, s2c final=36137
- C: connected=true, client bytes sent after decision=1876
- pin-before-chain order proven by unit tests in trust.rs: decide(pin_match,chain_bad)=AcceptPinned, decide(pin_mismatch,chain_ok)=RejectPinMismatch
- NOTE: Username is disclosed in plaintext (mstshash cookie) BEFORE the trust decision; password/CredSSP are not. Config.request_data / empty username suppresses the cookie (see B2).
- NOTE: Hook position: between ironrdp_tls::upgrade_with_certificate_validation(...) and ironrdp_tokio::mark_as_upgraded(...)/connect_finalize(...). See conn.rs module docs.
- NOTE: Handshake uses DangerouslyAcceptInvalidCertificate ONLY to capture the cert; no secret is written until the hook accepts. Chain is verified post-handshake via rustls WebPkiServerVerifier (sync, no I/O).
- NOTE: xrdp has no NLA: NLA ordering is by construction (connect_finalize performs CredSSP first) and re-run with --lab for packet-level proof on WS2025/Win11.

## Row 2 - NLA/CredSSP NTLM; HYBRID/HYBRID_EX only; downgrade rejected (BLOCKED-LAB)

- NlaOnly request: requestedProtocols = 0x0a (expect 0x0a = HYBRID|HYBRID_EX, no SSL 0x1)
- mock server selected PROTOCOL_SSL: client result = negotiation: Error { context: "Initiation", kind: Reason("client advertised HYBRID | HYBRID_EX, but server selected SSL"), source: None }; client bytes after downgrade answer = 0
- server run: requestedProtocols = 0x0a
- server refused/selected-weaker, client aborted pre-TLS: Error { context: "Initiation", kind: Reason("client advertised HYBRID | HYBRID_EX, but server selected STANDARD_RDP_SECURITY"), source: None }
- client bytes total = 44 (X.224 only), TLS fingerprint captured = false
- stand-in server (xrdp) observation: PASS
- NOTE: Offline-verifiable part (request bits + downgrade rejection) is complete; live NTLM NLA (user, DOMAIN\user, UPN) needs --lab against WS2025/Win11.

## Row 3 - Graphics: bitmap, RFX, GFX non-AVC -> framebuffer + dirty rects (PARTIAL)

- rfx: framebuffer 1280x800, graphics updates=5, dirty union=Some((0, 0, 1279, 799)), max rect area=1024000px, non-black=23.2%, pdus=8
- rfx: decode-path counters (ironrdp_session trace) = {"surface-bits:CodecId(RemoteFx)": 1}
- bitmap-only: framebuffer 1280x800, graphics updates=16, dirty union=Some((0, 0, 1279, 799)), max rect area=175360px, non-black=19.9%, pdus=17
- bitmap-only: decode-path counters (ironrdp_session trace) = {"bitmap:rdp6-compressed": 324}
- gfx-non-avc: caps=None, surfaces=0, frames=0, updates by codec={}
- bitmap/RFX path on xrdp: OK; GFX non-AVC untested here
- NOTE: GFX (RDPEGFX non-AVC) was not negotiated: xrdp 0.9.24 has no RDPEGFX. Needs --lab (Win11/WS2025).
- artifact: `evidence/xrdp-dev-01\row03-rfx.png`
- artifact: `evidence/xrdp-dev-01\row03-bitmap-only.png`
- artifact: `evidence/xrdp-dev-01\row03-gfx-non-avc.png`

## Row 4 - Fast-path input: scancode, unicode, mouse incl. X1/X2/wheel/hwheel (BLOCKED-LAB)

- server input flags: InputFlags(SCANCODES | MOUSEX | FASTPATH_INPUT | UNICODE | FASTPATH_INPUT_2 | TS_MOUSE_HWHEEL)
- server advertises fast-path input: true
- encoded fast-path event kinds: [("KeyboardEvent", 2), ("MouseEvent", 5), ("MouseEventEx", 4), ("UnicodeKeyboardEvent", 2)]
- server-driven graphics updates after right click: +1
- session alive after input burst: true
- stand-in server (xrdp) observation: PASS
- NOTE: X1/X2 use TS_FP_POINTERX_EVENT (MouseEventEx); wheel/hwheel use PTRFLAGS_WHEEL/HWHEEL. Win11 acceptance (apps actually react) needs --lab.
- artifact: `evidence/xrdp-dev-01\row04-after-input.png`

## Row 5 - Display Control dynres (BLOCKED-LAB)

- start (1280, 800); DISPLAYCONTROL ready=true; server caps=Some(DisplayControlCapabilities { max_num_monitors: 16, max_monitor_area_factor_a: 4096, max_monitor_area_factor_b: 2048, max_monitor_area: 134217728 })
- resize request (scale=None, physical=None): server PDUs in 10s=13, reactivated=false, framebuffer (1280, 800), other outputs={}, dirty union=Some((0, 0, 1023, 767))
- resize request (scale=Some(100), physical=Some((270, 203))): server PDUs in 10s=5, reactivated=false, framebuffer (1280, 800), other outputs={}, dirty union=Some((0, 0, 1023, 767))
- stand-in server (xrdp) observation: FAIL
- NOTE: xrdp 0.9.24 + xorgxrdp 0.9.19 accepted the DISPLAYCONTROL channel and caps but never answered a MONITOR_LAYOUT with Deactivate-All; no server log line. Treat as server-side limitation until reproduced on Windows (lab).
- NOTE: API: ActiveStage::{display_control_ready, display_control_capabilities, encode_resize}; reactivation via ConnectionResult.activation_factory (session.rs). A second resize while one is in flight must be queued by the caller.
- artifact: `evidence/xrdp-dev-01\row05-after-resize.png`

## Row 6 - cliprdr text both ways (BLOCKED-LAB)

- server Monitor Ready seen (backend asked for initial format list) = true
- cliprdr ready=true, negotiated caps=Some(ClipboardGeneralCapabilityFlags(USE_LONG_FORMAT_NAMES))
- client->server format list acknowledged = Some(true)
- client->server text: server xclip read "redesk-g2a client->server é中" (matches=Some(true)), requests seen=1
- server->client format list received=true: [13, 16, 1, 7]
- server->client text received=Some("redesk-g2a server->client") (matches=Some(true))
- backend callbacks ran on thread Some("ThreadId(1)") (the session pump thread; a Windows backend must be created on the GUI STA thread and marshalled to)
- stand-in server (xrdp) observation: PASS
- NOTE: Windows backend threading (per ironrdp-cliprdr-native docs): WinClipboard owns a hidden window, must live on the GUI/STA thread with a message loop; only its backend factory is usable from other threads. redesk wiring is P09 work.

## Row 7 - Pointer shapes (BLOCKED-LAB)

- pointer events: default=0, hidden=0, bitmaps=2 sizes=[(32, 32), (32, 32)]
- stand-in server (xrdp) observation: PASS
- NOTE: This run: pointer_software_rendering=false so IronRDP emits PointerBitmap/PointerDefault/PointerHidden outputs for a presenter-drawn cursor (true = cursor composited into the framebuffer, as rows 3-5 do).

## Row 8 - Licensing PDUs on RDSH: no crash (BLOCKED-LAB)

- licensing exchange completed inside connect_finalize (LicenseExchangeSequence); pump after: Ok(true), terminated=None
- stand-in server (xrdp) observation: PASS
- NOTE: xrdp only exercises the minimal STATUS_VALID_CLIENT shortcut. Real client-license request/response needs a WS2025 RDSH (Config.license_cache can persist issued client licenses). Re-run with --lab against the RDSH.

## Row 9 - ironrdp-rdpfile parses mstsc UTF-16LE BOM .rdp (PASS)

- fixture bytes start with [ff, fe] (UTF-16LE BOM)
- naive parse without decoding: 0 properties, 19 errors
- decoded parse: errors=0, full address=Some("rdp-fixture.test:3390"), username=Some("CONTOSO\\jdoe"), desktopwidth=Some(1920), gateway=Some("gw.fixture.test")
- unicode value remoteapplicationname=Some("Café 中文")
- write()+parse() roundtrip: 18 properties (orig 18)
- quirks fixture: errors reported (no panic) = ["malformed line at line 2", "unknown type at line 3 for key 'unknown key' (x)", "invalid value at line 4 for key 'bad int' (type i)"]
- quirks fixture: value with colons username=Some("a:b:c")
- NOTE: ironrdp-rdpfile is #![no_std] + alloc; it is a flat key:type:value store (PropertySet). Mapping keys to a connector::Config (gateway, multimon, redirects) is redesk code.

## Row 10 - Server name != socket addr (tunnel via TCP relay) (PASS)

- socket peer = relay 127.0.0.1:59355 (upstream 127.0.0.1:13389), configured server name = rdp-target.test
- ClientHello SNI observed on the wire = Some("rdp-target.test")
- CredSSP target (connect_finalize server_name arg) = rdp-target.test => SPN TERMSRV/rdp-target.test
- connect result: connected; hook decision 'accept: user accepted unknown cert'
- NOTE: API: connect target is independent of ironrdp_tls::upgrade*(stream, server_name) and ironrdp_connector::ServerName passed to connect_finalize; the socket is caller-owned.
- NOTE: Real tunnel (SSH/gateway) wiring: dial the tunnel socket, pass the REAL host name for SNI + SPN.

## Row 11 - SW H.264 baseline: egfx-native AVC420 1080p, CPU% + ms/frame, dedicated thread (BLOCKED-LAB)

- [dev machine, synthetic ffmpeg testsrc2 main-profile stream, NOT the gating number] stream = evidence/xrdp-dev-01\synthetic-1080p30.h264 (300 AUs, 7668 KiB)
- decode (MF software MFT + CPU NV12->RGBA): 300 AUs, 300 pictures out, picture 1920x1088
- ms/frame p50=19.30 p95=22.44 max=26.20; max throughput 52 fps
- paced 30 fps CPU: 76.3% of one core = 4.8% of this machine (16 logical CPUs; process-wide incl. MF worker)
- NOTE: Threading finding: MediaFoundationH264Decoder owns its own `h264-decoder` std::thread, but H264Decoder::decode() BLOCKS the caller (mpsc recv_timeout) while ActiveStage::process() runs. The session pump must therefore not run on a shared Tokio worker; run it on a dedicated thread (or block_in_place).
- NOTE: xrdp 0.9.24 (container) has no RDPEGFX/H.264; live AVC420 session is lab-only (--lab).

## Row 12 - cargo tree -e features: must-have set + mstsgu; allowlist + crypto provider (PARTIAL)

- (a) must-have set: 359 unique lines; watched crates present = ["aws-lc-rs", "aws-lc-sys"]
- (b) + mstsgu: 419 unique lines; watched crates present = ["reqwest", "hyper", "hyper-util", "hyper-rustls", "aws-lc-rs", "aws-lc-sys", "tokio-tungstenite", "portpicker"]
- cargo deny with core/deny.toml (all-features, includes mstsgu): FAILED ["error[rejected]: failed to satisfy license requirements", "error[banned]: crate 'hyper = 1.13.0' is explicitly banned", "error[banned]: crate 'hyper-util = 0.1.21' is explicitly banned"]
- cargo deny with deps/deny-b-proposed.toml (hyper-rustls wrapper + portpicker Unlicense exception): ok
- NOTE: See report for crypto provider analysis (aws-lc-rs vs ring) and the proposed core/deny.toml + ADR 0005 diff.

## Row 13 - Kerberos via sspi-rs (record only) (BLOCKED-LAB)

- API present: ironrdp_connector::credssp::KerberosConfig { kdc_proxy_url, hostname } constructible = true
- connect_finalize(.., kerberos_config: Option<KerberosConfig>) accepts it; KDC traffic goes through the NetworkClient trait (ironrdp_async::NetworkClient).
- In this spike NetworkClient = NoNetwork (errors), so KDC-over-TCP/HTTP is intentionally disabled and reqwest is absent from the must-have set.
- NOTE: Live proof needs: domain-joined/unjoined client + WS2025 DC + KDC reachability (TCP 88 or KDC proxy). Implement a NetworkClient that dials TCP/UDP for NetworkRequest.protocol and run --lab with a UPN user.
- NOTE: Product consequence: Kerberos requires a NetworkClient implementation owned by redesk; the stock ironrdp-tokio `reqwest` NetworkClient would pull reqwest into the default set.
