# Phase 06: RDP MVP

## Context Links
- [plan.md](./plan.md)
- G2a results: `C:\Users\dev\workspace\redesk\plans\261127-1912-redesk-windows-client\reports\g2a-ironrdp-capability-results.md` <!-- RT#3 -->
- [red-team adjudication](./reports/red-team-261127-1953-adjudication.md) rows 3, 5, 9, 14
- [Remmina RE §5.1 RDP](../reports/rea-261127-1858-remmina-reverse-engineering.md) (dynres debounce/min sizes, pressed-key tracking, reconnect gaps)
- Phase 04 traits (provisional) / FFI API; phase 05 presenter + input <!-- RT#3 -->

## Overview
- Priority: P1
- Status: Pending
- Effort: ~5 wk, E2 W4-W8. Blocked by 03 (G2a GO); codes against provisional P04 traits + P05 presenter as they land. Parallel with 07, 08. Part of v0.1 preview. <!-- RT#3 RT#2 -->
- Production RDP session on IronRDP: TCP/tunnel transport, TLS with SHA-256 pinning, NLA (NTLM; Kerberos if G2a PASS), bitmap/RFX/GFX (non-AVC) rendering, keyboard/mouse, dynres, text clipboard, pointer shapes, disconnect reasons, Ctrl+Alt+Del. redesk-rdp stays portable: Windows pieces come in via `PlatformServices`.

## Key Insights
- Trust hook (proven in G2a): capture cert in TLS, run async `TrustStore` decision + prompt BEFORE CredSSP. No credential leaves the client before trust is established. pubKeyAuth binds creds to the key.
- Downgrade blocking: NLA profiles request **only HYBRID/HYBRID_EX**. A server answer with TLS-only/standard security aborts the connection. Strongest negotiated security is remembered per host; a later weaker one = `DowngradeBlocked`. <!-- RT#9 -->
- Saved credentials are host-bound (P04). A profile whose host:port:user changed never sends the old password. <!-- RT#9 -->
- Server name for TLS SNI/verification + CredSSP SPN = `profile.host` even when transport is an SSH tunnel stream.
- Decision order (P04): **pin first** (match -> trusted; mismatch -> `TrustBlocked` even if CA-valid), then chain. A never-seen host with a CA-valid cert gets a one-time **first-connect confirm** ("First connection to HOST, certificate issued by CA X"). That stops imported/phished profiles from delegating creds silently to an attacker host with a valid public cert. Invalid chain + no pin -> Unknown prompt (Accept once / Accept and remember / Cancel). <!-- RT#5 RT#9 -->
- Server-supplied text (logon notices, disconnect messages) is shown only as "Message from server: ..." (sanitized). <!-- RT#9 -->
- Windows RDP self-signed certs auto-renew (~6 months), so "Changed" will happen to real users. The blocked dialog must explain it plainly and link to trust settings. It must still not offer overwrite (user decision).
- xrdp has no NLA. CI coverage: xrdp (TLS path, rendering, input, clipboard) on Linux + **self-hosted Win11 lab runner** (client) doing NLA against lab WS2025/Win11 servers on maintainer-approved PRs + lab nightly. <!-- RT#3 --> <!-- Updated: Validation Session 1 - Win11-only client -->
- Untrusted server data: redesk-side `limits.rs` (max desktop size, rect bounds, pointer size, clipboard size, PDU length) applied to everything we consume from IronRDP outputs, plus redesk fuzz targets for our mapping code (graphics rect mapping, pointer conversion, disconnect text). <!-- RT#14 -->
- Decoding (bitmap/RFX/GFX) runs on a dedicated decode thread / `spawn_blocking`, never on Tokio workers, so input and network I/O never stall behind a heavy frame. <!-- RT#14 -->
- Dynres: debounce 300-500 ms; width even, 200 <= w,h <= 8192 (MS-RDPEDISP); Remmina rounds width /4 and uses AVC min 644x480, so apply those only when AVC is active (09). No displaycontrol channel -> fall back to Fit scaling.
- Save credentials to vault only after a successful logon. Never store a wrong password.
- Mouse-move coalescing: at most one move per render tick, plus every button transition flushed in order.

## Requirements
Functional
- `rdp_settings.rs`: host, port (3389), username, domain, save_password, security (NLA default = HYBRID/HYBRID_EX only; TLS-only must be chosen explicitly per profile, shown with warning; legacy RDP security not selectable) <!-- RT#9 -->, resolution mode (dynres | fixed WxH | fit), color depth 32 (16 optional), clipboard on/off, ssh_tunnel ref, performance flags (wallpaper, font smoothing, desktop composition), gateway (placeholder fields, implemented 09).
- Connect via `Transport` (direct TCP 20 s connect timeout | tunnel stream).
- TLS via rustls + platform verifier + pin fallback; trust prompt.
- NLA/CredSSP NTLM; Kerberos (S, per G2); username parsing `user`, `DOMAIN\user`, `user@upn`.
- Credentials: vault -> prompt -> optional save-on-success.
- Graphics: bitmap (interleaved/planar), RFX, GFX non-AVC codecs supported by IronRDP -> `FrameSink.update` with dirty rects.
- Pointer: color/large/cached/position/hidden -> `FrameSink.pointer`.
- Input: scancode fast-path; Unicode events for `InputEvent::Text` (IME); mouse buttons L/R/M/X1/X2, wheel, hwheel; FocusLost -> key-ups; SAS action.
- Dynres via displaycontrol; fixed-size; fit fallback.
- Clipboard text both directions (+ image if cliprdr-native gives it cheaply, else 09).
- Disconnect reasons: map ErrorInfo codes (idle timeout, logoff by admin, another session, license errors, server shutdown) to message keys; `retryable` flag.
- Keyboard layout KLID + client name (hostname, <= 15 chars).
Non-functional <!-- RT#14 -->
- **Gating #2**: idle connected session <= 1% total CPU (x64 team laptops per `perf-reference-hardware.md`, 5-min average, ETW/perf counters). <!-- Updated: Validation Session 1 - perf HW -->
- Observational: frame bytes received -> PresentMon displayed time <= 1 vsync + 4 ms p95 (<= 25% dirty 1080p); input OS timestamp -> PDU written p95 <= 2 ms; working set per 1080p session (target <= 200 MB). Click-to-pixel harness dropped.

## Architecture
```
SessionManager -> redesk_rdp::connector().connect(ctx)
  transport (TCP | tunnel) -> X.224 -> TLS (capture cert) -> TrustStore decide (+Prompt) -> CredSSP (creds from vault/prompt)
  -> capability exchange -> ActiveStage loop (tokio::select!):
       socket PDUs  -> ironrdp-session -> {GraphicsUpdate -> FrameSink.update, Pointer -> FrameSink.pointer,
                                            Terminate -> DisconnectReason}
       input mpsc   -> input_mapping -> fast-path PDUs
       resize mpsc  -> debounce -> displaycontrol MonitorLayout
       clipboard    <-> platform rdp::cliprdr_backend (STA thread, phase 05) <-> cliprdr channel
       cancel       -> graceful disconnect PDU
```
redesk-rdp modules: `connector.rs`, `config_mapping.rs`, `trust.rs`, `credentials.rs`, `active_session.rs`, `graphics.rs`, `pointer.rs`, `input_mapping.rs`, `dynres.rs`, `clipboard.rs`, `disconnect_reason.rs`, `transport_adapter.rs`. Each < 500 lines.

## Related Code Files
Create (`C:\Users\dev\workspace\redesk\core\crates\redesk-rdp\src\`): `connector.rs, config_mapping.rs, trust.rs, credentials.rs, active_session.rs, graphics.rs, pointer.rs, input_mapping.rs, dynres.rs, clipboard.rs, disconnect_reason.rs, transport_adapter.rs`
Create: `C:\Users\dev\workspace\redesk\core\crates\redesk-rdp\src\{limits.rs, downgrade_guard.rs, decode_thread.rs}` <!-- RT#14 RT#9 -->
Create tests: `C:\Users\dev\workspace\redesk\core\crates\redesk-rdp\tests\{xrdp_integration.rs, nla_selfhosted_integration.rs, lab_integration.rs, input_mapping_table.rs, disconnect_reason_table.rs, downgrade_rejection.rs}` <!-- RT#3 RT#9 -->
Create fuzz: `C:\Users\dev\workspace\redesk\core\crates\redesk-rdp\fuzz\{Cargo.toml, fuzz_targets\{graphics_mapping.rs, pointer_conversion.rs, server_text.rs}}` <!-- RT#14 -->
Create: `C:\Users\dev\workspace\redesk\core\crates\platform-windows\src\rdp\{mod.rs, cliprdr_backend.rs}` <!-- RT#3 -->
Create docs: `C:\Users\dev\workspace\redesk\docs\explanation\rdp-session.md`
Modify: `C:\Users\dev\workspace\redesk\core\crates\redesk-rdp\src\lib.rs`, `Cargo.toml` (IronRDP crates exact pins)
Modify: `C:\Users\dev\workspace\redesk\core\crates\redesk-core\src\profile\rdp_settings.rs` (owned by RDP phases)
Modify: `C:\Users\dev\workspace\redesk\tests\servers\rdp\{compose.yml, Dockerfile}` (test user, clipboard-capable xfce session)
Modify: `C:\Users\dev\workspace\redesk\tools\ci\setup.d\10-enable-rdp-nla-test-user.ps1` (from P01, self-hosted runner) <!-- RT#3 -->
Delete: `C:\Users\dev\workspace\redesk\spikes\ironrdp-capability\` (after merge)

## Implementation Steps
1. IronRDP crates pinned `=x.y.z` (versions from G2); `transport_adapter.rs` wraps `Box<dyn Transport>` into what ironrdp-tokio expects.
2. `config_mapping.rs`: profile -> connector config (desktop size from `ViewGeometry` x scale, clamped/even; KLID; client name; perf flags; GFX on; AVC off in MVP).
3. `trust.rs`: capture cert -> `TrustStore::decide(host, port, der, chain_valid)` (pin first, then chain, then first-connect confirm) -> prompt if Unknown/FirstConnect -> abort on Cancel/Changed/Downgrade. Separate pins per host:port. `downgrade_guard.rs`: request HYBRID/HYBRID_EX only for NLA profiles; compare negotiated vs remembered strongest. <!-- RT#5 RT#9 -->
4. `credentials.rs`: vault lookup, prompt (username/domain/password, "remember"), save-on-success, wipe from memory after CredSSP.
5. `active_session.rs`: select loop, cancellation, graceful disconnect, panic-free (no unwrap on server data; clippy `unwrap_used` deny in this crate).
6. `graphics.rs` + `pointer.rs`: map IronRDP outputs to FrameSink; batch rects per PDU.
7. `input_mapping.rs`: scancode + extended -> fast-path; unicode for Text; mouse mapping; table tests.
8. `dynres.rs`: debounce, constraints, fallback when channel absent; DPI scale factor in monitor layout (desktopScaleFactor/deviceScaleFactor).
9. `clipboard.rs` + `platform-windows\src\rdp\cliprdr_backend.rs`: wrap ironrdp-cliprdr-native Windows backend on the phase-05 STA thread; text formats (CF_UNICODETEXT); per-profile toggle; focus rule (remote->local only when focused).
10. `disconnect_reason.rs`: ErrorInfo/ disconnect provider codes -> message keys + retryable.
11. Integration tests (gated by env): xrdp TLS connect, frame received (non-blank hash), type text into xfce terminal -> clipboard round-trip verifies; Win11 runner -> lab WS2025 NLA connect + clipboard round-trip <!-- Updated: Validation Session 1 - Win11 client -->; trust: first connect Unknown/FirstConnect prompt, second silent, replace server cert -> TrustBlocked; server forced to TLS-only -> DowngradeBlocked. <!-- RT#3 RT#5 RT#9 -->
12. Measurements on lab Win11 per defined events (gating #2 idle CPU = redesk process CPU via `tools/perf/measure-idle-cpu.ps1`, decided 2026-12-10; rest observational), recorded in rdp-session.md. No click-to-pixel harness. `limits.rs` tests + fuzz targets. <!-- RT#14 -->
13. Dev quick-connect manual acceptance from a Win11 client to Win11 + WS2025 + xrdp servers. <!-- Updated: Validation Session 1 - Win11 client -->

## Todo List
- [ ] crate pins + transport adapter
- [ ] config mapping
- [ ] trust hook + pins + prompt
- [ ] credentials lazy: requested by connector after trust check (none before trust)
- [ ] NLA creds flow + save-on-success
- [ ] active session loop
- [ ] graphics + pointer
- [ ] input mapping + tests
- [ ] dynres + fallback
- [ ] text clipboard via native backend
- [ ] disconnect reasons
- [ ] downgrade guard + first-connect confirm <!-- RT#9 RT#5 -->
- [ ] limits.rs + fuzz targets + decode thread <!-- RT#14 -->
- [ ] integration tests (xrdp, self-hosted NLA, lab)
- [ ] idle CPU gate + observational metrics
- [ ] apply G2a deny.toml + audit.toml (RUSTSEC-2023-0071) + ADR 0005 diff; validate vs real tree
- [ ] docs rdp-session.md; spike dir deleted

## Success Criteria
- CI: xrdp integration green on ubuntu; NLA integration green on the self-hosted Win11 runner for every approved PR touching redesk-rdp. <!-- RT#3 --> <!-- Updated: Validation Session 1 - Win11 runner -->
- Trust tests: Unknown -> prompt; CA-valid never-seen -> FirstConnect confirm; pinned -> silent; changed (even CA-valid) -> `TrustBlocked`, no pin-store write; TLS-only answer to NLA profile -> `DowngradeBlocked`. <!-- RT#5 RT#9 -->
- Credential canary: password absent from logs/files after connect + failed-password + reconnect runs.
- Wrong password -> clear error, nothing saved to vault (asserted).
- Dynres: 50 window resizes in 10 s -> remote converges to final size, <= 1 resize PDU per debounce window, no disconnect.
- Gating #2 idle CPU <= 1% met on x64 team laptops (arm64 gated only if a team laptop is arm64); observational numbers recorded. <!-- Updated: Validation Session 1 - perf HW --> Fuzz targets clean nightly. <!-- RT#14 -->
- Manual: Win11 25H2, WS2025, xrdp sessions usable 1 h without disconnect/leak (working set drift < 10%).

## Risk Assessment
| Risk | L | I | Mitigation |
|---|---|---|---|
| IronRDP API change mid-phase | M | M | Exact pins; upgrade PRs only with full RDP test run |
| cliprdr-native threading needs != our STA thread design | M | M | G2a notes; adapt in platform-windows only |
| GFX codec decode bugs on certain servers | M | H | Profile toggle to disable GFX (fallback bitmap/RFX); upstream fix |
| Loopback RDP on CI flaky | M | M | Retry once; fallback lab nightly; never mark flaky test as skipped |
| Server sends malformed PDUs -> panic | L | H | No unwraps; session task isolation; fuzz upstream decoders (report findings) |

## Security Considerations
- No legacy RDP security (RC4) path offered. TLS 1.2+ only. NLA profiles reject protocol downgrade. <!-- RT#9 -->
- No "ignore certificate" option anywhere (Remmina `trust_all` anti-pattern).
- Credentials zeroized after CredSSP; never logged; prompt has no "show password" persistence.
- Clipboard focus rule; size caps; formats allowlisted.
- Rollback: RDP connector behind protocol registry; revert PRs leaves stub `Unsupported`.

## Next Steps
- With 07/08 + thin P10 slice -> **v0.1 preview** (portable zip). Unblocks 09 (advanced, G2b per feature). <!-- RT#2 -->

## Carry-over notes (2026-12-01, from P03 G2a)
- **Credentials lazy**: P04 resolves credentials before connect. Connector must request them after trust check. No prompt before trust.
- **X.224 `mstshash` cookie** sends username in clear before trust. Default empty for untrusted/tunneled hosts; keep only for brokers that need it. Product call pending (plan Q8).
- **H.264 decode** blocks caller (`H264Decoder::decode` recv_timeout). Run session pump on dedicated thread, not a Tokio worker.
- **`ironrdp-rdpfile`** takes `&str`. Caller decodes UTF-16LE + strips BOM (shim `decode_rdp_bytes` in spike). Needed in P10 importer.
- **`ironrdp-mstsgu`** forces sspi `network_client` (reqwest/hyper) on whole graph. Gateway behind cargo feature unless plan Q9 says hard v1 requirement.
- **Single crypto provider**: aws-lc-rs everywhere. Do not enable `ironrdp-tls/rustls-ring` next to mstsgu.
- **Downgrade error** is `Reason(String)`. Match `Negotiation(_)` plus string; upstream typed-variant candidate.
- **cliprdr init**: nothing starts until `initiate_copy` on format list. `WinClipboard` must live on STA/GUI thread (P09 note).
- **Pinned**: connector =0.12.0, session =0.13.0, async/tokio =0.12.0, tls =0.3.0, cliprdr 0.9.0, displaycontrol 0.10.0, dvc 0.10.0, egfx 0.5.0, egfx-native 0.2.0, graphics 0.11.0, input 0.9.0, pdu 0.11.0, core 0.3.1, svc 0.10.0, rdpfile 0.1.1, mstsgu 0.1.0.
- Source: `plans/261127-1912-redesk-windows-client/reports/g2a-ironrdp-capability-results.md`.

## Carry-over notes (2026-12-01, from P05)
- **Input wire encoding**: NumLock `(0x45,false)` / Pause `(0x45,true)` encoding in P05 FFI. P06 owner confirms against RDP wire before MVP.
- **Queued input on auto-reconnect**: semantics undecided. Decide: drop vs replay. Input never sent to disconnected sessions (P05 rule).
- **Remote size cap**: presenter caps each axis at 8192 (`MAX_DIMENSION`). No total-pixel cap. Set policy for hostile servers (e.g. max total pixels).
- **Clipboard**: `Clipboard::on_local_change` + `for_session` now available for connectors. Use for text clipboard.

## Carry-over notes (2026-12-02, from P07)
- **Credentials lazy**: resolved. Core `CredentialSource` (P07). Call `resolve()` only after trust and only when CredSSP needs a secret. Reuse, do not re-implement.
- **Reopen for negotiation fallback**: `TransportOpener` / `ConnectContext.reopen` exists (VeNCrypt restart). Use if RDP needs reconnect-on-fallback.
- **Message-key overrides**: `SessionError::with_message_key` available for `disconnect.rdp.*` keys.
- **TCP keepalive**: already set on direct TCP in core (30 s idle / 10 s interval). No RDP work needed. Tunnels rely on SSH keepalive.
- **Queued input on reconnect**: P07 chose drop (`discard_stale`). Align RDP.
