# Phase 08: SSH Terminal + Tunnels (+ SFTP stretch)

## Context Links
- [plan.md](./plan.md)
- [researcher-01 §4 SSH, §5 terminal](./research/researcher-01-protocol-libraries.md)
- [Remmina RE §5.5](../reports/rea-261127-1858-remmina-reverse-engineering.md) (MD5 fingerprints + one-click changed-key overwrite = anti-patterns; reconnect disabled with tunnel = gap)
- ADR `C:\Users\dev\workspace\redesk\docs\explanation\decisions\0003-rendering-rust-d3d11-presenter.md` (terminal rendering section)
- [red-team adjudication](./reports/red-team-261127-1953-adjudication.md) rows 3, 9, 11, 14, 15

## Overview
- Priority: P1
- Status: Pending
- Effort: ~6 eng-wk: E1 W7-W9 (redesk-term + renderer), E3 W9-W11 (redesk-ssh, tunnels, tunnel e2e). Sized by the **2-day russh spike in W2** (E3): auth chain, agent pipe, direct-tcpip-as-stream, jump over channel; re-size if the spike finds gaps. SFTP stretch ~1.5 wk (cut-list item 6): **second** stretch priority, only after RAIL (P09) and only from unused buffer. Blocked by 04, 05. Part of v0.1 preview. <!-- RT#3 RT#2 RT#4 --> <!-- Updated: Validation Session 1 - SFTP after RAIL, cut item 6 -->
- `redesk-ssh` (russh): auth (agent, key, kbd-interactive, password), strict known_hosts with SHA-256, ProxyJump, in-process `TunnelProvider` for RDP/VNC, user-defined local forwards, interactive shell. `redesk-term`: alacritty_terminal headless model. `platform-windows\terminal\`: DirectWrite/Direct2D renderer on the session's composition swapchain.

## Key Insights
- Terminal rendering decision: **Rust Direct2D + DirectWrite in platform-windows**, drawing into the same D3D11 composition swapchain/SwapChainPanel as remote desktops. Not Win2D in C#. Why:
  1. One session-host path for all protocols: SessionView, attach/detach, fullscreen, tabs, input all reused. No second C# rendering stack.
  2. The grid (alacritty `Term`) stays in Rust. No per-frame cell marshaling across FFI (`cat` of a big file = 100k+ cell updates/s).
  3. Win2D is a wrapper over the same D2D/DWrite, so nothing is lost. DWrite gives font fallback, color emoji, ClearType/grayscale AA.
  4. The macOS fork implements the same `TerminalRenderer` trait with CoreText/Metal in `platform-macos`. The model, damage and input encoding in `redesk-term` are reused.
  Cost: Narrator needs a text snapshot API (`terminal_api`) for a C# UIA TextPattern peer (phase 10).
- SSH rejects SHA-1 `ssh-rsa` signatures by default. Allowed: ed25519, ecdsa, rsa-sha2-256/512. Modern KEX/ciphers only (russh defaults, reviewed).
- known_hosts: redesk keeps its own `%APPDATA%\redesk\known_hosts` (OpenSSH format, written by us) and READS `%USERPROFILE%\.ssh\known_hosts` (hashed entries supported, never written). A mismatch in either = Changed = blocked.
- Changed host key flow (user decision): connection aborted, dialog shows old + new `SHA256:` fingerprints + key types, no accept button. Resolution = Settings > Trust > Known hosts > remove entry (redesk file only; for ~/.ssh entries show instructions), reconnect, normal Unknown prompt. Key-type downgrade (ed25519 -> rsa) also counts as Changed.
- Tunnels in-process: `TunnelProvider.open_stream` returns a direct-tcpip channel as `Transport`. No local listener. One SSH connection per tunnel profile, ref-counted across sessions. Each RDP/VNC (re)connect opens a fresh channel. Auto-reconnect re-dials SSH if it dropped (fixes the Remmina gap).
- Tunnel connect is **single-flight** per tunnel profile: concurrent sessions needing the same tunnel await one dial. Reconnect uses jittered backoff (core policy) and also reacts to SystemEvents (resume, network change). <!-- RT#15 -->
- A tunnel reconnect is classified **"may prompt"**: if agent/key is gone or a passphrase isn't cached, it raises a prompt instead of failing silently. RDP/VNC overlays show "Reconnecting tunnel: input needed". <!-- RT#11 -->
- ProxyJump: hop N connection -> direct-tcpip to hop N+1 -> russh client over channel stream. Every hop does its own host-key check + auth. Max 5 hops.
- Windows agent: `\\.\pipe\openssh-ssh-agent` (OpenSSH for Windows) and Pageant, via russh agent client under `cfg(windows)`. That code lives in `platform-windows\ssh_agent.rs` behind an `AgentConnector` trait, so redesk-ssh stays portable (macOS: SSH_AUTH_SOCK). Before use, check the **named-pipe server owner SID** (`GetNamedPipeServerProcessId` -> process token) is the current user or SYSTEM (OpenSSH agent service). Otherwise refuse, so a pipe squatter can't impersonate the agent. Pageant calls (blocking WM_COPYDATA) run on a blocking thread, never on Tokio workers. <!-- RT#9 RT#11 -->
- Host keys also feed the per-host strongest-security memory (P04): key-type downgrade = blocked like Changed. kbd-interactive instructions are shown as "Message from server". <!-- RT#9 -->
- OSC 52 (remote writes local clipboard) is a data-exfil/injection vector. Default OFF, per-profile opt-in.
- Paste safety: strip ESC, C0 (except TAB/CR/LF) and C1 controls from pasted text, so a clipboard payload can't contain `ESC[201~` and break out of bracketed paste. **Always** confirm multi-line paste, even with bracketed paste active. <!-- RT#11 -->
- Report/answerback injection: disable title reporting (CSI 21 t), color queries (OSC 4/10/11 `?`), DECRQSS-style echo-backs, and answerback. Any report that echoes server-controlled data back into the input stream is off. <!-- RT#11 -->
- OSC 8 hyperlinks: only `http`/`https` schemes, shown with the real URL, opened only after a confirm. Everything else rendered as plain text. <!-- RT#11 -->
- Wire alacritty `Event::PtyWrite` (terminal-generated replies like DA/cursor-position reports) to `channel.data`. Otherwise apps that query the terminal hang. <!-- RT#11 -->
- Render without holding the model lock: on damage, lock `Term` briefly, **snapshot damaged rows** (cells + attrs) into a render buffer, unlock, then draw. The VT feed is never blocked by DWrite. <!-- RT#11 -->
- `windows 0.62` D2D: create the D2D device from the presenter's DXGI device; render target = swapchain back buffer bitmap. Redraw damaged rows only (alacritty damage tracking), Present with dirty rects.

## Requirements
Functional (SSH)
- `ssh_settings.rs`: host, port 22, username, auth methods order, key file path (+ passphrase in vault), agent (auto | OpenSSH | Pageant | off), jump hosts (refs to SSH profiles or inline user@host:port), keepalive interval (30 s), local forwards list (bind addr default 127.0.0.1, bind port, target host:port), terminal options (font, size, theme, scrollback, OSC 52 off, copy-on-select off).
- Auth order: agent -> key file -> keyboard-interactive -> password; partial-success chains; passphrase/kbd-interactive via core prompts.
- Host key: Unknown -> prompt (Accept once / Accept and save); Trusted; Changed -> TrustBlocked.
- Shell: pty-req `xterm-256color`, window-change on resize, exit-status -> DisconnectReason.
- TunnelProvider for RDP/VNC (single-flight, jittered reconnect, "may prompt"); local forwards (-L) with warning when binding non-loopback AND a warning on multi-session hosts (RDS/terminal servers), where other local users can reach a loopback port. <!-- RT#15 RT#11 RT#9 -->
- Keepalive + dead-peer detection; ReconnectPolicy (network only).
Functional (terminal)
- VT model: alacritty_terminal pinned exact; scrollback default 10k (max 100k); selection (drag, double=word, triple=line), copy Ctrl+Shift+C, paste Ctrl+Shift+V / right-click (setting), bracketed paste, mouse reporting (Shift bypass), alt screen, title (OSC 0/2) -> TitleChanged event, bell -> visual, 4 built-in themes + follow app theme, font family/size, zoom Ctrl+= / Ctrl+-, cursor styles + blink.
- Input encoding: keys -> VT sequences (app cursor/keypad modes, modifiers, F1-F24, Alt as ESC prefix), IME Text commit.
- `terminal_api` (FFI): visible text snapshot + cursor pos (for UIA), copy selection, scroll, search? (not v1).
Functional (SFTP stretch, starts only after phase 10 merges AND after RAIL stretch is done or dropped) <!-- Updated: Validation Session 1 - RAIL first -->
- russh-sftp (verify license MIT/Apache); remote browser page: list, upload/download (drag-drop), mkdir, rename, delete (confirm), transfer queue with cancel. No resume in v1.
Non-functional
- **Gating #4**: `cat` 100 MB file >= 30 MB/s sustained (bytes received on channel -> processed by Term). Observational: UI frame time p95 <= 16 ms, memory bounded by scrollback. <!-- RT#14 -->
- Keystroke -> bytes on channel p95 <= 2 ms; render of damaged rows p95 <= 4 ms 200x60 grid.
- Tunnel overhead: RDP over local SSH tunnel adds <= 3 ms p50 on LAN vs direct.

## Architecture
```
SSH session task
  Transport(TCP | jump chain) -> russh client -> host_key_policy (known_hosts + TrustPrompt) -> auth.rs (agent/key/kbd/pass)
  shell_session.rs: channel <-> redesk-term Terminal (FairMutex<Term>) ; PtyWrite events -> channel.data <!-- RT#11 --> ; damage -> TerminalRenderer.notify()
  input mpsc -> redesk-term input_encoding -> channel.data ; resize(cols,rows) <- renderer metrics
TunnelProvider (redesk-ssh::tunnel_provider): pool<ssh_profile_id, Arc<Connection>> -> open_stream -> direct-tcpip channel as Transport
platform-windows\terminal\renderer.rs (render thread): lock Term -> copy damaged rows to snapshot -> unlock <!-- RT#11 --> -> D2D FillRectangle bg + DWrite text runs (grouped by attrs) -> cursor/selection -> Present(dirty)
```

## Related Code Files
Create (`C:\Users\dev\workspace\redesk\core\crates\redesk-ssh\src\`): `connector.rs, client.rs, auth.rs, agent.rs (AgentConnector trait), key_files.rs, known_hosts.rs, host_key_policy.rs, jump.rs, tunnel_provider.rs, port_forward.rs, shell_session.rs, keepalive.rs, config_mapping.rs`
Create (`C:\Users\dev\workspace\redesk\core\crates\redesk-term\src\`): `terminal.rs, input_encoding.rs, selection.rs, theme.rs, damage.rs, snapshot.rs, paste.rs`
Create (`C:\Users\dev\workspace\redesk\core\crates\platform-windows\src\terminal\`): `renderer.rs, font.rs, text_runs.rs, cursor.rs, metrics.rs`
Create: `C:\Users\dev\workspace\redesk\core\crates\platform-windows\src\terminal\mod.rs`, `C:\Users\dev\workspace\redesk\core\crates\platform-windows\src\ssh_agent.rs` (incl. pipe owner SID check, Pageant blocking thread) <!-- RT#3 RT#9 RT#11 -->
Create: `C:\Users\dev\workspace\redesk\core\crates\redesk-term\src\{paste_sanitizer.rs, report_policy.rs, hyperlinks.rs, render_snapshot.rs}` <!-- RT#11 -->
Modify: `C:\Users\dev\workspace\redesk\core\crates\redesk-ssh\src\lib.rs`, `Cargo.toml`; `C:\Users\dev\workspace\redesk\core\crates\redesk-term\src\lib.rs`, `Cargo.toml`
Modify: `C:\Users\dev\workspace\redesk\core\crates\redesk-core\src\profile\ssh_settings.rs` (owned by this phase)
Create: `C:\Users\dev\workspace\redesk\core\crates\redesk-ffi\src\terminal_api.rs`; stretch: `sftp_api.rs` <!-- RT#3 -->
Create tests: `C:\Users\dev\workspace\redesk\core\crates\redesk-ssh\tests\{openssh_integration.rs, known_hosts_policy.rs, jump_integration.rs, windows_agent_integration.rs}`, `C:\Users\dev\workspace\redesk\core\crates\redesk-term\tests\{vt_conformance.rs, input_encoding_table.rs}`, `C:\Users\dev\workspace\redesk\core\crates\platform-windows\tests\terminal_render_warp.rs`
Create cross-crate e2e: `C:\Users\dev\workspace\redesk\core\crates\redesk-ffi\tests\tunnel_e2e.rs` (RDP+VNC over SSH; step waits 06+07 MVP)
Create fuzz: `C:\Users\dev\workspace\redesk\core\crates\redesk-ssh\fuzz\{Cargo.toml, fuzz_targets\known_hosts.rs}`, `C:\Users\dev\workspace\redesk\core\crates\redesk-term\fuzz\{Cargo.toml, fuzz_targets\term_feed.rs}`
Create: `C:\Users\dev\workspace\redesk\tools\ci\setup.d\20-windows-openssh-agent.ps1` (start ssh-agent service, add test key)
Modify: `C:\Users\dev\workspace\redesk\tests\servers\ssh\{compose.yml, Dockerfile}` (bastion+inner, kbd-interactive PAM user, key-rotation helper; adds its OWN `xrdp-inner` + `vnc-inner` services on the internal network, built from `tests\servers\rdp\Dockerfile` / `tests\servers\vnc\Dockerfile` as build contexts, so rdp/vnc compose files owned by 06/07 are never edited)
Create docs: `C:\Users\dev\workspace\redesk\docs\explanation\ssh-and-terminal.md`
Modify: `C:\Users\dev\workspace\redesk\docs\explanation\decisions\0003-rendering-rust-d3d11-presenter.md` (terminal results)
Stretch (after 10): `C:\Users\dev\workspace\redesk\core\crates\redesk-ssh\src\sftp.rs`, `C:\Users\dev\workspace\redesk\apps\windows\src\Redesk.App\Views\SftpBrowserPage.xaml(.cs)`, `ViewModels\SftpBrowserViewModel.cs`

## Implementation Steps
0. (W2, E3) 2-day russh spike: auth chain incl. agent pipe, direct-tcpip channel as `AsyncRead+AsyncWrite`, client over channel stream (jump). Output: go + revised P08 sizing. <!-- RT#3 -->
1. Pin russh (latest 0.6x patch; subscribe to RustSec/GitHub advisories), alacritty_terminal exact.
2. known_hosts parser/writer (plain + hashed `|1|`), lookup incl. `[host]:port`, markers `@revoked` (treat as blocked), `@cert-authority` (S if russh supports certs). Policy decision table tests.
3. Client + host_key_policy + prompts; fingerprints `SHA256:` base64 (no MD5 anywhere).
4. Auth chain; key files (OpenSSH format; encrypted keys -> passphrase prompt/vault); `AgentConnector` trait + Windows impl in `platform-windows\ssh_agent.rs`.
5. Jump chain; per-hop trust/auth; cycle detection in profile refs.
6. TunnelProvider pool (ref-count, idle close 30 s after last stream, single-flight dial, jittered reconnect, SystemEvents triggers, "may prompt" classification), `open_stream` errors map to session DisconnectReason ("tunnel failed: ..."). <!-- RT#15 RT#11 -->
7. Local forwards (-L) for SSH profiles: listener lifecycle bound to session; non-loopback bind requires explicit setting + warning; multi-session-host warning (`WTSEnumerateSessions` > 1 active user). <!-- RT#9 -->
8. Keepalive + reconnect policy.
9. redesk-term: Terminal wrapper, VT processor feed, PtyWrite wiring, damage extraction, selection, input encoding, paste sanitizer + always-confirm multi-line, report policy (title/color reports, answerback off), OSC 8 http(s)+confirm, OSC 52 gate, snapshot for UIA. <!-- RT#11 -->
10. Renderer: snapshot damaged rows then draw outside the lock <!-- RT#11 -->; D2D device from presenter device, DWrite text format/fallback, metrics -> cols/rows, row-damage drawing, cursor/selection, theme colors, DPI changes, color emoji option.
11. `terminal_api.rs`: snapshot/copy/scroll; C# uses generic SessionView (no new C# in core scope).
12. Tests: OpenSSH docker auth matrix (password, ed25519, rsa-sha2, encrypted key, kbd-interactive), host-key unknown/trusted/changed (container regenerates key), ProxyJump bastion->inner, forwards, keepalive drop via `docker network disconnect`; Windows agent integration on the self-hosted Win11 runner <!-- Updated: Validation Session 1 - Win11-only client tests -->; VT conformance (recorded vttest/esctest-like sequences -> grid asserts); WARP renderer golden image.
13. Tunnel e2e (after 06+07 merged): xrdp + TigerVNC reachable only on inner network; RDP/VNC sessions via tunnel profile; kill SSH -> RDP auto-reconnect re-dials tunnel.
14. Perf: cat 100 MB throughput + frame time; tunnel overhead measurement.
15. Stretch SFTP (only after phase 10 merged, cut-list items safe, and RAIL stretch finished or dropped). <!-- Updated: Validation Session 1 - RAIL before SFTP -->

## Todo List
- [ ] pins + advisory watch
- [ ] known_hosts + policy + SHA-256 prompts
- [ ] client + auth chain + agent (Windows impl)
- [ ] ProxyJump
- [ ] TunnelProvider pool + local forwards
- [ ] russh 2-day spike + re-size (W2) <!-- RT#3 -->
- [ ] keepalive + reconnect (single-flight, jitter, may-prompt) <!-- RT#15 RT#11 -->
- [ ] redesk-term model, PtyWrite, input encoding, paste sanitizer, report policy, OSC 8/52 gates, snapshot <!-- RT#11 -->
- [ ] agent pipe owner SID check; Pageant off Tokio <!-- RT#9 RT#11 -->
- [ ] D2D/DWrite renderer
- [ ] terminal_api
- [ ] tests (auth matrix, host keys, jump, agent, VT, renderer golden)
- [ ] tunnel e2e (after 06+07)
- [ ] perf numbers; docs; ADR 0003 terminal results
- [ ] (stretch) SFTP

## Success Criteria
- Auth matrix: all methods pass vs OpenSSH docker; Windows OpenSSH agent auth passes on the Win11 runner <!-- Updated: Validation Session 1 - Win11 runner -->; Pageant manual pass.
- Changed key: connection aborted, no file write (file hash unchanged), dialog lists both fingerprints, no accept command (C# test).
- SHA-1 `ssh-rsa`-only server -> refused with explicit message.
- ProxyJump 2 hops: connect + host-key prompts per hop.
- Tunnel e2e: RDP and VNC sessions succeed through bastion; reconnect after SSH kill succeeds within policy; 5 sessions opened at once on one tunnel profile -> exactly 1 SSH dial (single-flight). <!-- RT#15 -->
- Terminal: VT conformance suite >= 95% of selected cases; gating #4 `cat` 100 MB >= 30 MB/s; frame p95 recorded (observational); WARP golden matches. <!-- RT#14 -->
- Injection tests: paste containing `ESC[201~` + command -> sanitized, confirm shown; CSI 21 t / OSC 11 ? produce no input echo; OSC 8 `file:`/`javascript:` rendered as text; DA query answered via PtyWrite (app doesn't hang). <!-- RT#11 -->
- Agent pipe served by a non-user/non-SYSTEM process -> refused (test with fake pipe server under another account on CI). <!-- RT#9 -->
- Fuzz: known_hosts + term_feed nightly clean.

## Risk Assessment
| Risk | L | I | Mitigation |
|---|---|---|---|
| russh advisories / breaking minors (2026 history) | H | M | Exact pin, weekly advisory check, upgrade PR with full SSH test run |
| alacritty_terminal API breaks | M | L | Wrapper module; exact pin |
| DWrite text perf for wide/complex scripts | M | M | Cache text layouts per row; damage-only redraw |
| Agent named pipe access/permissions | L | M | Fallback chain; clear error |
| Tunnel pool lifetime bugs (leaks/early close) | M | M | Ref-count tests; idle timeout; integration kill tests |
| SFTP stretch eats schedule | M | M | Hard gate: start only after 10 merged and after RAIL; buffer-only <!-- Updated: Validation Session 1 - RAIL first --> |

## Security Considerations
- No MD5, no SHA-1 signatures, no one-click changed-key overwrite; never writes `~/.ssh/known_hosts`.
- Key passphrases/passwords as `SecretString`, zeroized; agent forwarding NOT implemented (prevents key misuse on remote).
- OSC 52 off by default; paste sanitized + multi-line always confirmed; reports/answerback off; OSC 8 http(s)+confirm only; terminal title sanitized before UI. <!-- RT#11 -->
- Local forwards loopback-only by default + multi-session-host warning; tunnels for RDP/VNC never open a local port. <!-- RT#9 -->
- Agent pipe owner verified before any signing request. <!-- RT#9 -->
- Rollback: SSH connector + tunnel provider are registry entries; RDP/VNC still work direct.

## Next Steps
- With 06/07 -> phase 10. Terminal snapshot API consumed by 10 a11y peer.

## Carry-over notes (2026-12-02, from P07)
- **Tunnel e2e (VNC over SSH)**: VNC side ready (P07). Add the VNC case to `tunnel_e2e.rs` now; RDP case waits P06.
- **VncAuth over tunnel**: accepted without `allow_unencrypted` opt-in (tunnel = encrypted transport). Apply the same rule to RDP tunnels; verify in e2e.
- **Keepalive**: tunnel sessions rely on SSH keepalive (direct-TCP keepalive does not apply).
