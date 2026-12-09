# Changelog

**Type:** Project. Entries below `Unreleased` are written by hand until git-cliff takes over (Phase 12). After that, generate them from conventional commits and do not hand-edit.

No releases yet. Pre-alpha.

## Unreleased

### Added

- **Phase 07, VNC client** (`redesk-vnc`, clean-room RFB 3.3/3.7/3.8):
  - Security: VNC auth (only through an SSH tunnel or `allow_unencrypted`), VeNCrypt X509 (X509None, X509Vnc, X509Plain), None (only with `auth = "none"`). Anonymous TLS, Plain and password-less servers for password profiles are refused with `disconnect.vnc.*` messages.
  - VeNCrypt restart: one fallback to VNC auth or None when the server offers no X509 subtype.
  - Decoders: Raw, CopyRect, Hextile, ZRLE, Tight (fill, JPEG, basic with copy, palette and gradient filters), Cursor, DesktopSize, ExtendedDesktopSize, LastRect. Bounded zlib.
  - Input (keysyms, AltGr handling, QEMU extended key), view-only, Extended Clipboard (text) and legacy cut text.
  - Quality presets `best`, `balanced`, `low_bandwidth`, `custom`.
  - Fuzz: 7 targets with checked-in seed corpora (nightly libFuzzer job, 10 min per target). Live test servers: nine TigerVNC and x11vnc variants (`tests/servers/vnc`).
  - Core: lazy credentials, connector reopen, TCP keepalive on direct TCP, `SessionError::with_message_key`, security-only trust check (`decide_security_only`).
  - Profile `[vnc]`: `preset`, `auth`, `allow_unencrypted`, `shared`, `dynamic_resize`.
  - FFI: `FfiVncSettings` gains the five fields; `FfiVncQualityPreset`, `FfiVncAuthMode`. VNC connector registered for real cores.
  - Docs: VNC session explanation, run VNC integration tests how-to.
- **Phase 05, Windows platform and session host** (`platform-windows`, `redesk-ffi` shell, C# app):
  - D3D11 presenter: shared device pool, view epochs, quiesce before detach, canvas with dirty-rect upload, scaling and letterbox shaders precompiled by `build.rs`, software cursor overlay, device-lost recovery, one-restart render supervisor.
  - Input: scancode table, `WH_KEYBOARD_LL` grab path with release hotkey (Ctrl+Alt+Home), pressed-key tracker, text resolution, pointer mapping, wheel accumulation.
  - Clipboard text bridge: focus-only routing, exclusion formats, no redesk-owned delayed formats after exit.
  - System events: power, display, network, DXGI adapter change. Monitors and KLID.
  - Shutdown in fixed stages. `panic_guard` on native entry points. Opt-in local minidump.
  - C#: `SessionView`, `PromptDialog` (Changed and Downgrade have no plain accept; server text labeled; credentials prompt shows host:port), `InstallCorruptedDialog`, `DevQuickConnectPage`, `--p05-loopback-smoke` self-test.
  - Docs: self-tests and desktop interactive test how-tos; Phase 05 code-standards rules.
- **Phase 03, IronRDP capability spike** (`spikes/ironrdp-capability/`, throwaway, not in `core/`). Result: PENDING-LAB. xrdp dev run: 3 rows PASS, 2 PARTIAL, 7 BLOCKED-LAB. Windows lab still needed. ADR 0001 stays Proposed. Report: `plans/261127-1912-redesk-windows-client/reports/g2a-ironrdp-capability-results.md`.
- **Phase 04, core domain** (`redesk-core`):
  - Profiles, groups, settings descriptors, additive schema with unknown-field round trip, batch migration with crash recovery.
  - Trust: pins, first-connect confirmation, strongest-security memory, decision table, two-step replace.
  - Prompt broker and server-text sanitizer.
  - Session manager with reconnect policy, trust hook, and panic containment.
  - Event bus: latest-state slot and critical lane.
  - Logging with redaction, release level clamp, and panic hook.
- **Phase 04, secrets** (`redesk-secrets`): Credential Manager store with `CRED_PERSIST_LOCAL_MACHINE`, host-bound keys, `Secret<T>`.
- **Phase 04, FFI** (`redesk-ffi`, uniffi 0.32): `CoreApi`, `ProfileApi`, `SessionApi`, `PromptApi`, `TrustApi`, `SettingsApi`, `EventsApi`. Diagnostics and test connector only in diagnostics builds.
- **Phase 04, C# tests** (`apps/windows/tests/Redesk.Ffi.Tests`): profile, session, no-secrets-in-records, event delivery under a stalled listener.
- **Docs:** threat model, profile schema registry, FFI reference, architecture, codebase summary.

### Known issues (P07, checks pending)

- Idle CPU (gate 2) is measured on the dev laptop only (VNC: 0.001 % process CPU). Team laptops pending.
- Keyboard matrix (de-DE AltGr, fr-FR dead keys) is not run on a real remote.
- Clipboard does not sync with macOS Screen Sharing (its built-in server syncs only with Apple clients). It works with TigerVNC.
- Handshake deadline is per step, not per handshake; a slow server can stretch it. Other VNC limits: [VNC session, known limits](../explanation/vnc-session.md#known-limits).

### Known issues (P05, hardware verification pending)

- Full-frame 4K30 on-time is bimodal on the dev box (85-100 %, target 99 %) while the desktop is in use; 4K with dirty regions meets it. Re-measure on team laptops.
- LL hook is installed while grab is wanted, not only while the window is foreground (it swallows nothing unless the target is foreground). Spec says foreground + grab; decision pending.
- Fixed in the P05 review round: shared immediate context lock across views, stale LL swallow bits, stuck modifiers on window deactivation, `ReplaceFileW` error 1176/1177 (plus a core rescue when the target is lost), idle-view repaint after device loss, resize re-present, bounded legacy render-thread stop, panic-injection tests for the hook proc and WndProcs.
- Desktop tests can skip without a visible failure on hosted runners. See [desktop interactive tests](../how-to/run-desktop-interactive-tests.md).

### Changed

- Core session traits are stable (Phase 04 complete). `InputEvent`, `ControlMsg` and `Via` are `#[non_exhaustive]`. Rules for connector authors: [connector contract](../reference/connector-contract.md).
- Trust: a new or changed certificate is checked before credentials are asked for. The security level is recorded as soon as a certificate passes trust, so a failed login no longer leaves downgrade memory empty.
- Credentials are resolved lazily and only for security types that send a secret.
- ADR 0004 (secrets): Proposed to Accepted.
- ADR 0002 (FFI): added the P04 surface rules.
- ADR 0005 (license): added the pending P06 dependency changes from the G2a report. Not applied.
- ADR 0001 (RDP engine): G2a evidence added. Status stays Proposed.
- Dependencies: sha2 0.11 (drops the duplicate `crypto-common` 0.1 and `generic-array`), rustls 0.23.48, uniffi-bindgen-cs v0.12.1+v0.32.2 (suffix now matches the uniffi pin), xunit.v3 4.0.4, Windows SDK BuildTools 10.0.28000.3231, taiki-e/install-action 2.90.13. `windows` stays on 0.62 (IronRDP egfx-native) and uniffi on 0.32.2 (no generator for 0.33 yet); Dependabot ignores both.

### Fixed

- VNC keyboard: typed text was never resolved, on the windowed path or the grab path. Keys went out as the US-layout keysym of the scancode without Shift, so Shift+a arrived as `a` and `@` as `2` on servers that map keysyms only (macOS Screen Sharing). Passwords with capitals or symbols failed there. TigerVNC hid the bug because it maps by scancode (QEMU extended keys).
- Session view: overlay text and toolbar buttons were black on the black canvas in the light app theme. The session view is now always dark.
- VNC: a Mac that offers only Apple sign-in (security types 30 and up) now gets `disconnect.vnc.apple_auth_only`, which says to turn on "VNC viewers may control screen with password". Before, it was a generic protocol error.
- CI supply-chain job: replaced the yanked `pin-project-lite` 0.2.18 and `serde_json` 1.0.154 (RUSTSEC-2026-0649, RUSTSEC-2026-0650).
- CI `main` runs no longer queue behind the `integration-win11` job: it runs only when the repository variable `WIN11_LAB_READY` is `true`, and each push to `main` has its own concurrency group.
- Flaky tests: the handle-leak check of `WindowsSystemEvents` runs in its own test binary, and the VNC size and resize tests no longer share the server desktop at the same time.
- `*.lock` files are checked out with LF. With CRLF, `cargo vet --locked` failed on Windows clones.
- CI fuzz job: it had never run a target. The pinned nightly did not exist, and the target lister had no exec bit, so an empty target list passed green. The job now fails on an empty list.
- All High and Medium findings from the two P04 review rounds are fixed. Deferred Lows are listed in the [threat model](../explanation/threat-model.md#5-residual-risks-and-open-questions). Reports: `plans/reports/code-reviewer-261201-1030-p04-*.md`.
- Credential Manager calls run under one process-wide lock. Concurrent writes to the vault had lost entries.
- The FFI rejects `RegisterTestConnector` on a core started with `StartCore`.
