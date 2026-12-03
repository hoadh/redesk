# Threat model

**Type:** Explanation. **Snapshot:** 2026-12-02 (Phase 05 code, Phase 07 VNC code; hardware and live checks pending). **Scope:** `redesk-core`, `redesk-secrets`, `redesk-ffi`, `platform-windows`, and the C# glue that calls them.

This page explains why the code is built the way it is. It does not list steps. Use it to judge a change: if a change weakens a control below, it needs a decision record.

## How to read the status column

| Status | Meaning |
|---|---|
| **Implemented** | Code exists in the repo and has tests or a CI gate. |
| **Partial** | Core side exists. The protocol or UI side is not built. |
| **Planned (Pxx)** | Decided in the plan. Phase Pxx builds it. No code yet. |
| **Open** | No decision yet. Needs a user or product call. |

The VNC connector is built (P07). RDP and SSH connectors are still stubs. For RDP and SSH, every control that needs a live server is **Partial** or **Planned**. VNC controls are in section 3.9.

Source for decisions: red-team adjudication (2026-11-27, finding numbers `#n`), the P04 code review (2026-12-01), and the G2a spike report.

---

## 1. Assets

| Asset | Where it lives | Why it matters | Notes |
|---|---|---|---|
| Passwords, passphrases, tokens | Windows Credential Manager (`CRED_PERSIST_LOCAL_MACHINE`) | Log in to remote hosts | Never in profile, trust, settings, state, or log files. See [ADR 0004](./decisions/0004-secrets-credential-manager.md). |
| Host pins (certificate SHA-256) | `trusted-certs.toml`, roaming | Decide whether a host is the same host | Public data. Integrity matters, not secrecy. |
| Strongest-security memory | `trusted-certs.toml`, roaming | Blocks a silent downgrade | Public data. Integrity matters. |
| Profiles (host, port, user, tags) | `profiles\*.toml`, roaming | Reveal internal host names and user names | Not secret. Sensitive. |
| Session content (screen, keys, typed text) | Process memory only | Data the user sees and types | Frames never cross the FFI or the event bus. |
| Clipboard contents | Process memory during a session | Often hold passwords | Clipboard exchange is not wired yet (planned P09). |
| Logs and crash records | `%LOCALAPPDATA%\redesk\logs\` | Debugging evidence | Redacted. Local only. |
| Native library (`redesk_ffi.dll`) | App folder | Runs in-process with the shell | Hash check at startup. Signing is planned (P12). |

---

## 2. Trust boundaries

| # | Boundary | Crosses | Trust assumption |
|---|---|---|---|
| B1 | C# shell to Rust core | FFI (uniffi) | Same process. The threat is a bug or a log leak, not an attacker. Secrets cross as method parameters only. |
| B2 | Core to remote server | TCP or TLS to RDP, VNC, or SSH | Untrusted. Certificates, host keys, and all server text are hostile input. |
| B3 | Network path or SSH tunnel | Any hop between the client and the server | Hostile network. A tunnel adds one more hop that must be pinned (SSH host key, P08). |
| B4 | Imported `.rdp` files | Import dialog (planned P10) | Untrusted. An import can name any host and any gateway. |
| B5 | Other local processes and users | Files, Credential Manager, named pipes | Other local accounts are outside the model. A process running as the same user can read the same vault entries (Windows design). |
| B6 | Roaming profile | `%APPDATA%\redesk` may follow the user to other PCs | Files written on one PC may be read on another. Pins and profiles travel with them. |
| B7 | Update channel | Installer and updater (planned P12) | Not built. Must not be a second path for code execution. |

---

## 3. Threats and controls

### 3.1 Trust and server identity

| ID | Threat | Control | Status | Where |
|---|---|---|---|---|
| T1 | **Phishing via imported `.rdp`.** An attacker host with a CA-valid certificate gets credentials without a prompt. | Never-seen endpoints with a valid chain still need a one-time first-connect confirmation (`ConfirmFirstConnect`). Imported gateway, alternate shell, RemoteApp, and redirections are off by default. | Partial. Confirmation logic: **Implemented**. Import UI and "imports default off": **Planned (P06, P10)**. | `trust/trust_decision.rs` row 5; `session/trust_hook.rs` |
| T2 | **MITM on first contact** with a rogue CA. | The dialog shows the full SHA-256 fingerprint. Accept pins only what the user saw. | Implemented (core). VNC connector wiring: Implemented (P07). RDP connector wiring: Planned (P06). | `trust_decision.rs`; `prompt/types.rs` |
| T3 | **MITM after pinning.** A new certificate or host key appears. | Pinned fingerprint wins over the chain. A different fingerprint gives `Changed`, which blocks. Only a `Replace` token (second step) continues. Plain `Accept` cannot replace a pin. | Implemented | `decide` rows 1-3; `resolve`; `TrustStore::replace_pin` (stale check) |
| T4 | **Chain check before pin check.** A valid chain hides a changed key, or a self-signed pin is rejected. | Pin is checked first. A matching pin trusts even an invalid chain (self-signed RDP). A differing pin blocks even with a valid chain. | Implemented in the decision table. Spike proved the hook order on the wire (P03 row 1). | `trust_decision.rs` precedence notes |
| T5 | **Downgrade.** An attacker strips NLA or TLS so the client connects with weaker security. | Per-endpoint strongest-security memory. A weaker level than the stored one gives `Downgrade`, which blocks and needs `Replace`. Levels of different protocols fail closed. The level is recorded when a certificate passes trust, and again after a successful connection. | Implemented (core). VNC: both paths (P07). NLA-only request bits and refusal of weak modes for RDP: **Partial** (spike verified offline; live NLA in lab). | `security_memory.rs`; `TrustHook::check`, `TrustHook::commit_security`; spike row 2 |
| T6 | **Downgrade on first contact.** No stored level exists yet, so nothing to compare. | None. The first successful connection sets the baseline. | **Residual** (see section 5) | `decide` rule 4-7 |
| T7 | **Changed-key or downgrade approved in one click.** | The two blocking reasons never share a dialog step. `Changed` outranks `Downgrade`. After a pin replace, the next attempt shows the downgrade, if any. | Implemented | `trust_decision.rs` precedence notes |
| T8 | **Stale approval applied later.** A user approves an old decision after the store changed. | `ReplaceToken` binds endpoint and both sides of the change. The store re-checks the stored value and returns `Conflict` when it moved. | Implemented | `TrustStore::replace_pin`, `accept_downgrade` |
| T9 | **Host name tricks.** `Example.com.` and `example.com` look like two hosts. | Trust keys use one canonical form: trim, lowercase, no trailing dot, no IPv6 brackets. | Partial. Vault keys use a different form (see section 5, R2). | `trust/fingerprint.rs` `TrustEndpoint::new` |

### 3.2 Server-controlled text and input

| ID | Threat | Control | Status | Where |
|---|---|---|---|---|
| T10 | **Spoofed application dialog.** A server text looks like an app prompt or a system message. | `ServerText` can only be built by `sanitize`. It strips C0/C1 controls, bidi and invisible characters, and variation selectors. It caps length at 2000 characters, two consecutive newlines, 30 lines, and four combining marks in a row. CR, LS, PS, and NEL become newlines. The UI must add the label "Message from server:". | Core: **Implemented**. Label rendering in the shell: **Planned (P10)**. | `prompt/server_text.rs` |
| T11 | **Server text in FFI events.** A raw string reaches the UI with no label. | FFI type `FfiServerText` carries `Text`, `Display` (labelled), and `LabelKey`. The shell binds only `Display` (`PromptViewModel`). | Implemented (API and shell) | `common_types.rs`; [FFI reference](../reference/ffi-api.md#events) |
| T12 | **Hostile prompt answers.** Another session or a confused caller answers a prompt. | Broker checks prompt id, owning session, and answer kind. A wrong answer keeps the prompt pending. Answers to a closed prompt return `NotFound`. | Implemented | `prompt/broker.rs`; `prompt_api.rs` |
| T13 | **Hostile server flooding the UI.** Many state events or critical events. | State is latest-wins per session. Critical events are never dropped. A stuck listener does not block session I/O. | Partial. The FFI queue behind the bus is unbounded (section 5, R5). | `events/bus.rs`; [ffi-api Events](../reference/ffi-api.md#events) |
| T14 | **Reconnect loop burns resources or hides a failure.** | Only sessions connected at least once retry. The retry budget resets only after 30 s of stable connection. Auth, trust, and downgrade stop the policy. | Implemented | `session/driver.rs`; `reconnect_policy.rs` |

### 3.3 Secrets

| ID | Threat | Control | Status | Where |
|---|---|---|---|---|
| T15 | **Secret in a log line.** | Three layers: (1) `Secret<T>` prints `[REDACTED]` and zeroizes on drop. (2) Tracing field names with a deny-listed word are replaced. (3) `key=value` pairs in free text with a deny-listed key are scrubbed, including panic payloads. | Implemented | `redesk-secrets/src/secret.rs`; `logging/redaction.rs` |
| T16 | **Secret in a panic message.** | The panic hook scrubs the payload, writes it to stderr itself, and logs it at ERROR. It writes `redesk-panic.log` to the logs folder. The previous hook is **not** chained, because the default hook prints the raw payload. | Implemented. Minidumps: opt-in, local only, **Planned (P05)**. | `logging/panic_hook.rs` |
| T17 | **Release build logs debug output.** | Release clamps the log level to `info` at runtime (`effective_log_level` and in `build`). | Implemented (runtime clamp). Compile-time strip: not enabled (deliberate). | `settings/app_settings.rs`; `logging/mod.rs` |
| T18 | **Secret in a file.** | Profiles have no secret field (type level). Canary tests write each secret kind and check no file contains it: saved password, typed password, passphrase, keyboard-interactive answer, token, clipboard. | Implemented. ARC cookie canary: **Planned (P09)**. | `profile/model.rs`; `redesk-core/tests/canary_files.rs` |
| T19 | **Secret at rest is readable by another account or PC.** | Credential Manager, `CRED_PERSIST_LOCAL_MACHINE`. Entries do not roam with the profile. Blob is UTF-16LE, limit 2560 bytes. Temporary buffers are zeroized. | Implemented. Same-user processes can read entries (section 5, R8). | [ADR 0004](./decisions/0004-secrets-credential-manager.md); `credential_manager_store.rs` |
| T20 | **Saved password replayed to a changed endpoint.** A user edits the host, port, or user. | Vault key = profile id + field + host binding (SHA-256 of host, port, and user, length-framed, 16 hex chars). Editing any of the three drops secrets saved for the old endpoint. A new endpoint prompts again (`BindingChanged`). Delete cascades. | Implemented | `redesk-secrets/src/secret_key.rs`; `session/profile_service.rs` |
| T21 | **Stale vault entries pile up.** | `save_bound` writes first, then deletes other bindings for the same profile and field, under one lock. A failed cleanup returns `StaleCleanupFailed`, and the save still counts. | Implemented | `credential_manager_store.rs` `save_bound` |
| T22 | **Lost writes in the vault.** Concurrent `CredWriteW` and `CredDeleteW` in one process lose data. | Every credential call runs under one process-wide lock. Cross-process races are out of scope. A single-instance mutex is planned (P10). | Implemented | `credential_manager_store.rs` `VAULT_LOCK` |
| T23 | **Password typed before the host is trusted.** The user types a password for an unknown host, then sees the trust prompt. | Credentials are resolved lazily: only after the trust decision, and only when the negotiated type sends a secret. VNC uses this since P07. Credentials are **sent** only after trust. RDP and SSH connectors must use the same rule. | **Implemented** for VNC (P07). **Open** for RDP and SSH (section 5, Q2). | `session/credentials.rs` `CredentialSource`; `session/connect_context.rs`; `redesk-vnc/src/security/mod.rs` |

### 3.4 Username and metadata before trust

| ID | Threat | Control | Status | Where |
|---|---|---|---|---|
| T24 | **Username leaks before trust.** RDP sends the user name in the X.224 cookie in plaintext, before TLS and before the trust decision. No password is sent. | Spike option: an empty user name suppresses the cookie. Product default not chosen. | **Open** (Q1). Proposed default: suppress for tunneled or untrusted hosts. | G2a report, section "Trust hook"; `spikes/ironrdp-capability` |

### 3.5 Clipboard and background sessions

| ID | Threat | Control | Status | Where |
|---|---|---|---|---|
| T25 | **Background session reads the local clipboard or files.** | Text clipboard: announce and answer only for the focused session. Exclusion formats honored. Remote text is never sent to clipboard history or cloud. Ownership revoked on exit. File clipboard and name sanitizing: **Planned (P09)**. | Implemented (text only). File clipboard: **Planned (P09)** | [red-team #10](../../plans/261127-1912-redesk-windows-client/reports/red-team-261127-1953-adjudication.md) |
| T26 | **Clipboard payload in memory or logs.** | Clipboard text is never logged. Clipboard key name is on the deny list. Typed-text payloads use `Secret<T>` where the wire type allows it. | Partial (clipboard payload is not `Secret<T>` yet) | `logging/redaction.rs`; `clipboard/text_clipboard.rs` |

### 3.5a Native desktop paths (P05)

| ID | Threat | Control | Status | Where |
|---|---|---|---|---|
| T41 | **Keyboard hook captures keys outside the session.** A global hook sees typing in other apps. | Hook thread runs only while grab is wanted. The callback only posts and returns. Keys are swallowed only while grab is on **and** the target window is foreground. Other keys pass through. | Implemented. **Residual:** the hook is installed whenever grab is wanted, not only while foreground (R12). | `input/keyboard_hook.rs` `decide()`; `input/grab_policy.rs` |
| T42 | **Key contents in a log line.** Keystrokes or text reach the log. | Hook and input code log only errors and counts. No key code or text is logged. | Implemented (code review). Not covered by a canary test. | `input/*.rs` |
| T43 | **Minidump leaks session data or leaves files.** | Opt-in only (`minidump_opt_in`, default off). Local only; nothing is uploaded. Dump type is normal + thread info: thread stacks and modules, no heap, no full memory. Newest files kept (default count). One dump writer at a time. | Implemented. **Residual:** stack frames can hold short-lived locals (R13). | `minidump.rs` |
| T44 | **Panic in a native callback crashes the app or unwinds across the OS.** | `panic_guard` on the hook proc, every WndProc, the clipboard window, and every thread entry. Render supervisor restarts the render thread once. | Implemented. Panic-injection tests: render thread, LL hook proc (`keyboard_hook` unit + SendInput case), system-events and clipboard WndProcs (`tests/panic_injection.rs`). | `panic_guard.rs`; `presenter/render_supervisor.rs` |
| T45 | **Stale clipboard formats after exit.** Delayed-render data stays readable by other apps. | All clipboard formats rendered immediately. Ownership revoked at shutdown stage `RevokeClipboard`. | Implemented. Test checks immediate text only, not delayed formats (R15). | `clipboard/mod.rs`; `services.rs` |

### 3.6 FFI and native code

| ID | Threat | Control | Status | Where |
|---|---|---|---|---|
| T27 | **Secret in a generated C# record.** Generated `ToString()` prints every field. | Rule: no secret and no typed text is a field of any FFI record or enum. Secrets come in as method parameters only. A reflection test checks the generated types. | Implemented | `NoSecretsInRecordsTests.cs`; [ffi-api Secrets](../reference/ffi-api.md#secrets) |
| T28 | **Secret stays in a .NET string.** | Strings cannot be wiped. Keep them short-lived. | **Residual** (R7) | ffi-api |
| T29 | **Panic crosses FFI.** | uniffi turns exported-function panics into `PanicException`. Session panics end only that session as `InternalError`. Event-thread panics are caught by their own `catch_unwind`. | Implemented. `panic_guard.rs` exists in `platform-windows` (P02). Wrapping every COM method and window procedure: **Planned (P05)**. | `redesk-ffi/src/lib.rs`; `session/manager.rs`; `platform-windows/src/panic_guard.rs` |
| T30 | **Tampered or mismatched native dll.** | Bindings are generated from the exact dll. Its SHA-256 is embedded. `NativeLibraryGuard.Verify()` runs before the first call. On mismatch, `InstallCorruptedDialog` shows and the core is not started (fail safe). A test connector symbol is absent from release bindings. | Implemented (hash check and dialog). Authenticode signing: **Planned (P12)**. | [ADR 0002](./decisions/0002-ffi-uniffi-0-32.md) rule 7; `NativeLibraryGuard.cs` |
| T31 | **Test connector in a shipped build.** A loopback connector could fake a server. | Feature `test-connector` is off in release. `StartTestCore` and `Diag*` exist only in diagnostics builds. `RegisterTestConnector` refuses a core from `StartCore`. | Implemented. A packaging guard that fails MSIX builds with diagnostics on: **Planned (P12)**. | `redesk-ffi/Cargo.toml`; `GenerateBindings.targets` |

### 3.7 Storage and profiles

| ID | Threat | Control | Status | Where |
|---|---|---|---|---|
| T32 | **Hostile or damaged profile file.** | Bad TOML or a file that is not a profile is moved to `profiles\quarantine\`. A file that is a newer format is left in place. The file name must match the profile id. | Implemented | [Profile schema registry](../reference/profile-schema-registry.md#quarantine) |
| T33 | **Trust file damaged.** Pins are lost. | Trust store moves the bad file aside and starts empty. Every host asks again (fail safe). | Implemented | `atomic_file.rs` `load_or_default` |
| T34 | **Half-written migration loses profiles.** | Directory swap with a journal and a `.complete` marker. Recovery runs before the store reads. The old set is kept as `profiles.bak-*`. | Implemented (migration has no production caller yet) | `profile/schema.rs` |
| T35 | **Roaming file carries a pin to another PC.** | None. The pin is public data and stays valid on the other PC only if that host has the same certificate. | **Open** (Q4) | Plan: `%APPDATA%` placement |

### 3.8 Network and supply chain

| ID | Threat | Control | Status | Where |
|---|---|---|---|---|
| T36 | **Silent telemetry or phone-home.** | App makes no network call of its own. Update check defaults to off. Minidumps default to off. | Implemented (defaults). Crate bans in CI: Implemented. | `settings/app_settings.rs`; `core/deny.toml` `[bans]` |
| T37 | **HTTP client added by accident.** | `deny.toml` bans `reqwest`, `hyper`, `hyper-util`. C# bans `HttpClient` and similar (`BannedSymbols.txt`, RS0030). Windows HTTP features are denied. | Implemented. Exceptions for `ironrdp-mstsgu` and `sspi` need [ADR 0005](./decisions/0005-license-policy-clean-room.md) changes (Pending, P06). | `core/deny.toml`; `apps/windows/BannedSymbols.txt` |
| T38 | **Dependency brings HTTP through the RDP gateway stack.** | Must-have set (no gateway) has zero HTTP crates (spike). The gateway crate adds them. | **Open** (Q3): gateway in v1? | [G2a report](../../plans/261127-1912-redesk-windows-client/reports/g2a-ironrdp-capability-results.md) row 12 |
| T39 | **Update tampered on the way to the user.** | Planned: Authenticode with a pinned publisher, minisign-signed manifest with the key off GitHub, apply on exit. | **Planned (P12)** | red-team #6 |
| T40 | **Vulnerable or unmaintained dependency.** | `cargo deny`, `cargo audit`, `cargo vet` in CI. The G2a spike found RUSTSEC-2023-0071 in the must-have set. | Partial. The ignore and license exception are **Pending (P06)**, see ADR 0005. | `core/deny.toml`; `core/.cargo/audit.toml` |

### 3.9 VNC protocol (P07)

Details of the policy and the order of checks: [VNC session](./vnc-session.md).

| ID | Threat | Control | Status | Where |
|---|---|---|---|---|
| T46 | **Downgrade from VeNCrypt X509 to VNC auth or None**, also through the VeNCrypt restart. | Security memory is raised once a certificate passes trust. Types without a certificate go through `decide_security_only`: a weaker level is a `Downgrade`. The restart runs before any trust call, so this check still applies. | Implemented. First contact: R1. | `trust/trust_decision.rs`; `session/trust_hook.rs`; `redesk-vnc/src/handshake.rs` |
| T47 | **Anonymous TLS** (TLSNone, TLSVnc, TLSPlain). The server is not authenticated. | Refused. rustls has no anonymous key exchange, so the client does not complete these. Key `disconnect.vnc.anon_tls_unsupported`. | Implemented | `redesk-vnc/src/security/vencrypt.rs` |
| T48 | **Password without TLS** (VNC auth). The DES response can be attacked offline. | Refused unless the path is an SSH tunnel or the profile sets `allow_unencrypted`. The password is sent only after the trust check. | Implemented. DES: R17. | `redesk-vnc/src/security/mod.rs`; `security/vnc_des.rs` |
| T49 | **Authentication stripped.** Server offers None (or X509None) to a password profile. | Abort, unless `auth = "none"`. Key `disconnect.vnc.auth_stripped`. | Implemented | `security/mod.rs`; `security/vencrypt.rs` |
| T50 | **Cleartext password** (VeNCrypt Plain, 256). | Refused. Key `disconnect.vnc.plain_refused`. | Implemented | `security/vencrypt.rs` |
| T51 | **Credentials before trust** (VNC). | Lazy credentials: resolved after the trust decision, and only for types that send a secret. None never resolves them. | Implemented | `session/credentials.rs`; `security/mod.rs` |
| T52 | **Hostile server frames.** Bad lengths, zip bombs, oversized rectangles, decoder panics. | Each length is checked before allocation. Size caps in `Limits`. zlib output is bounded and trimmed. Decoders deny `unwrap` and indexing. JPEG panics are caught. Every decode error ends the session. | Implemented (unit tests; corpus mutation smoke test, 60,000 mutations per seed in release, no crash). Coverage-guided fuzzing: nightly job, first run pending: R21. | `redesk-vnc/src/encodings/`; `zlib_stream.rs`; `framebuffer.rs`; `redesk-vnc/fuzz/` |
| T53 | **Server stalls the handshake** (tarpit, half-dead server). | 20 s deadline per network step. Trust and credential prompts are outside it. Chain validation runs on `spawn_blocking`. | Implemented. A slow drip can extend the total time: R18. | `redesk-vnc/src/stream.rs`; `security/tls.rs` |
| T54 | **Clipboard moves without the user.** | Local text is announced only on the platform change signal (focus rule). The server may read it only after our `Notify`. Clipboard off: extension not negotiated. View-only: no push. Size caps. | Implemented | `redesk-vnc/src/clipboard.rs`; `session.rs` |
| T55 | **Input or resize from a view-only session.** | Dropped in the connector: input, actions, `SetDesktopSize`, clipboard push. | Implemented | `redesk-vnc/src/session.rs` |
| T56 | **Secret kept in memory after use** (VNC). | Zeroized: X509Plain message, DES key, clipboard text. | Implemented. .NET copies: R7. | `security/vencrypt.rs`; `security/vnc_des.rs`; `session.rs` |
| T57 | **Dead link goes unnoticed** (no traffic from an idle server). | TCP keepalive, 30 s idle, 10 s interval, on direct TCP. | Implemented. SSH tunnels use SSH keepalive. | `redesk-core/src/session/transport.rs` |

---

## 4. Planned controls not yet built

| Control | Phase | Threat |
|---|---|---|
| Connector wiring: pin before CredSSP, NLA-only request bits, refusal of weak modes | P06 (RDP), P08 (SSH). VNC done in P07 (section 3.9). | T2, T4, T5 |
| Imported `.rdp` files: gateway, alternate shell, RemoteApp, redirections default off | P06, P10 | T1, B4 |
| Gateway: two-pass TLS probe, async decision, pinned-only reconnect; default `connect` banned | P09 | T1, T5 |
| File clipboard off, remote file name sanitizing | P09 | T25 |
| Trusted-hosts page (list and forget) | P10 | T9, T35 |
| Single-instance mutex and activation redirect | P10 | T22 |
| Update channel, Authenticode, apply on exit | P12 | T39 |
| SSH host-key pins and `known_hosts` | P08 | B3 |
| ARC cookie canary | P09 | T18 |

---

## 5. Residual risks and open questions

### 5.1 Residual risks

| # | Risk | Why it stays | Source |
|---|---|---|---|
| R1 | First contact has no downgrade baseline. | No stored level means nothing to compare. | Design |
| R2 | Two host canonical forms. Vault keys use trim plus ASCII lowercase. Trust keys strip brackets and a trailing dot and use Unicode lowercase. | Secrets only re-prompt on a mismatch. Trust could merge `intranet.` with `intranet`. | P04 review L5 (deferred) |
| R3 | A pin never returns to chain validation. A later CA-valid renewal gives `Changed` each time. | Product decision. Users may learn to click Replace. | P04 review L8 (deferred) |
| R4 | Failed quarantine of a non-profile file can block startup. | Deferred Low. | P04 review L4 (deferred) |
| R5 | Bus coalescing ends at the FFI layer. The FFI queue is unbounded while the listener is stalled. | Frames never use this path. State changes are rare. | P04 session review L5, M1 |
| R6 | Free-text secret with no deny-listed key is not caught by redaction. | Heuristic limit. Best defence: do not log it. | `redaction.rs` header |
| R7 | Secrets enter the core as .NET `string` values from the shell. The shell's copy lives until GC. | .NET cannot wipe strings. The core moves the value into a zeroizing type at once. | ffi-api Secrets |
| R8 | A process running as the same user can read vault entries. | Windows vault design. | B5 |
| R9 | Native dll check is a hash, not a signature, until P12. | Hash only proves the match with bindings. | T30 |
| R10 | The profile store holds its write lock during fsync (deferred Low L11). | Contention only, no data risk. | P04 review |
| R11 | Deferred Lows: profile read not retried on a locked file (L10); token guarantee wording in `trust_decision.rs` (L9). | Low severity. | P04 reviews |
| R12 | Hook installed while grab is wanted but the window is not foreground. Keys still pass through; no key is forwarded to a background session. | Swallow check needs foreground. Review H-level finding; fix tracked in P05 review. | P05 native review |
| R13 | Minidump stacks can hold short-lived locals. `MiniDumpWriteDump` runs in the crashing process, has no timeout, and can hang (not measured). | Opt-in and local. A hang blocks the crash path only. | P05 design, `minidump.rs` |
| R15 | Clipboard shutdown test checks immediate text only. Delayed formats are not asserted. | All formats are rendered now, so none should exist. Test gap. | P05 tester report |
| R16 | Stuck modifiers on the remote side after window deactivation (Alt+Tab, Win) or a stale LL swallow bit. | Fixed in code (window deactivation releases focus and held keys; swallow bits cleared on pass-through and grab off). Not yet verified by hand on a live session. | P05 reviews |
| R17 | VNC auth uses DES with a 56-bit key, and the protocol cuts passwords to 8 bytes. | Legacy protocol. Sent only through an SSH tunnel or with `allow_unencrypted`. | P07 (RFC 6143) |
| R18 | A server that sends slowly can extend the handshake, because the 20 s deadline applies per step. | A silent server times out. A hostile drip needs a hostile server. Fix: one budget for the network part. | P07 review N2 |
| R19 | A clean close (EOF) right after the VNC password, before any SecurityResult, is treated as `AuthFailed` (not retried). Resets and aborts stay network errors (retryable). | A server that closes cleanly for another reason at that moment is reported as a failed login. | P07 review N4 (narrowed in the fix pass) |
| R20 | If writing the security memory fails, only a log line is written. | Downgrade protection for that host is off until a later write succeeds. Failing the connect on a store error was judged worse. | P07 review N5 |
| R21 | Fuzzing: the nightly libFuzzer job (10 min per target, 7 targets) has no result yet. | Seed corpora and the mutation smoke test pass. Zero open crashes is an open exit criterion of P07. | P07 test report |

### 5.2 Open questions

| # | Question | Who decides | Affects |
|---|---|---|---|
| Q1 | Default for the X.224 user-name cookie: suppress for tunneled or untrusted hosts? | Product | T24 |
| Q2 | Ask for a password before or after the trust check? VNC asks for trust first, then credentials. RDP and SSH: open. | Product and P06 and P08 design | T23 |
| Q3 | Is RD Gateway a v1 requirement? If not, keep it behind a feature and the HTTP stack out of the tree. | Product | T38 |
| Q4 | Final roaming placement of `profiles\` and `trusted-certs.toml`. Roaming raises the cost of R4 and T35. | Product | T35, T32 |
| Q5 | Does Windows `GetAddrInfoW` map Unicode format characters after IDNA mapping? Decides whether the profile validation also affects connection targets. | P06 test | Profile validation |
| Q6 | Pin renewal policy (R3): drop the pin when the new chain is valid and keep the first-connect confirmation? | Product | R3, T3 |
| Q7 | Will `migrate_profiles` run while a store is open? A save in that window lands only in the backup. | Core design | T34 |

---

## Related

- [Architecture](./architecture.md): where each control lives.
- [Profile schema registry](../reference/profile-schema-registry.md): on-disk fields and recovery.
- [FFI API](../reference/ffi-api.md): what crosses the seam.
- ADRs: [0002](./decisions/0002-ffi-uniffi-0-32.md), [0004](./decisions/0004-secrets-credential-manager.md), [0005](./decisions/0005-license-policy-clean-room.md).
