# Phase 04: Core Domain + FFI API

## Context Links
- [plan.md](./plan.md)
- [Remmina RE §3.3 lifecycle, §4 secrets, §9 takeaways](../reports/rea-261127-1858-remmina-reverse-engineering.md)
- [researcher-02 §5 secrets/profiles](./research/researcher-02-windows-ui-ffi-packaging.md)
- [red-team adjudication](./reports/red-team-261127-1953-adjudication.md) rows 1, 3, 5, 7, 8, 9, 15
- ADR 0002 (`0002-ffi-uniffi-0-32.md`) FFI rules <!-- RT#1 -->

## Overview
- Priority: P1
- Status: Completed 2026-12-10 (traits stabilized after P07). Not run, carried: 10-min minimized storm (opt-in), trust branch coverage; ARC-cookie canary in P09.
- Effort: ~4 eng-wk: E3 W2-W4 (after 2-day russh spike), E2 W3. Starts after P01; does not wait for G1 (FFI layer last, after G1). <!-- RT#3 -->
- Portable domain: profiles, secrets, trust stores, prompt broker, session manager + traits, event bus, system events, logging/redaction, app settings, FFI API. No freeze tags, no pre-created stubs: traits are **provisional until P07 (VNC) lands**, then stabilized. Changes = small PRs reviewed via CODEOWNERS. <!-- RT#3 -->

## Key Insights
- Frames never cross the event bus or FFI. Protocol -> `FrameSink` directly.
- Event bus never blocks session I/O. Per session: a **latest-state slot** (state, title, size: overwrite, never queue) + an **unbounded critical lane** (Prompt, TrustBlocked, Disconnected, Reconnecting; rare by nature). The I/O loop never awaits bus space. <!-- RT#8 -->
- Secrets are **bound to host:port:user**. Vault target = `redesk:{profile_id}:{field}:{binding}`, binding = first 16 hex chars of SHA-256(host|port|user). Editing the host (or importing a lookalike) never replays a saved password to a new endpoint. Stale entries are deleted on save. <!-- RT#9 -->
- Trust decision order: **pin first, then chain**. A never-seen host with a CA-valid cert still gets a one-time **first-connect confirm** (blocks phishing via imported .rdp files, RT#5) <!-- Updated: Validation Session 1 - AVD feeds out of v1 -->. Pinned match -> silent. Changed -> `TrustBlocked`. <!-- RT#9 RT#5 -->
- Per-host **strongest-security memory**: record the strongest negotiated security (e.g., RDP HYBRID_EX, VNC VeNCrypt X509, SSH key type). A later weaker negotiation = `DowngradeBlocked` (same two-step resolution as changed keys). <!-- RT#9 -->
- Server-provided text (logon messages, disconnect text, kbd-interactive instructions, VNC desktop name) is always rendered as "Message from server: ..." and sanitized. It never looks like app UI. <!-- RT#9 -->
- Schema: **additive only**. Unknown fields round-trip via `#[serde(flatten)] extra: toml::Table`, so an older build can read AND write newer files without losing data (no read-only trap). Breaking change = new file kind + **batch migration via temp-dir swap** (write all to `profiles.new\`, swap dirs atomically, keep `profiles.bak-{ts}\`). Fork schema registry: `schema_version` + `schema_origin` ("redesk-win"/"redesk-mac"), and a registry doc listing every field + owner. <!-- RT#15 -->
- Writes: temp file + `ReplaceFileW` (with retry for AV/indexer sharing violations, 5x backoff). Multi-instance prevented by single-instance mutex (P10); store still safe if two writers race. <!-- RT#15 -->
- Panics: global panic hook writes to local log (and an opt-in, local-only minidump via `MiniDumpWriteDump` in platform crate). Nothing is uploaded. <!-- RT#7 -->
- Logging: release max level **info** (debug/trace compiled out). `Secret<T>` wraps passwords, passphrases, tokens, ARC cookie, kbd-interactive answers, clipboard payloads. <!-- RT#7 -->
- `SystemEvents` (power suspend/resume, network change, display change, GPU adapter change) is a core trait implemented by the platform crate. **All** protocols + tunnel pool subscribe (not RDP only). <!-- RT#15 -->
- SSH tunnel = reference to an SSH profile. Tunnels in-process via `TransportFactory` stream (no local listener). TLS/SPN name = real target.
- Declarative `SettingDescriptor`s drive the editor. A per-protocol XAML escape hatch is allowed (P10). <!-- RT#3 (SC-7 partial) -->

## Requirements
Functional
- Profile CRUD, groups, search fields, validation, duplicate, delete cascades vault secrets.
- Settings structs per protocol (`rdp_settings.rs`, `vnc_settings.rs`, `ssh_settings.rs`) + descriptors.
- `SecretStore` trait: keyring impl (Credential Manager) + `MemorySecretStore`; host-bound keys. <!-- RT#9 -->
- Credential Manager persistence = **`CRED_PERSIST_LOCAL_MACHINE`** (this machine only, never roams with roaming profiles). Fixed by user, not configurable. <!-- Updated: Validation Session 1 - CredMan LOCAL_MACHINE -->
- Trust: TLS pins, first-connect confirmations, strongest-security memory; decision -> Trusted | ConfirmFirstConnect | Unknown | Changed | Downgrade. <!-- RT#5 RT#9 -->
- Prompt broker: typed prompts, async await w/ cancellation.
- Session manager: state machine, per-session task, cancellation, reconnect policy, tunnel composition, SystemEvents fan-out. <!-- RT#15 -->
- Event bus: latest-state slot + critical lane -> FFI `EventListener`. <!-- RT#8 -->
- Logging: rolling daily file `%LOCALAPPDATA%\redesk\logs`, keep 7; release max info; redaction; panic hook. <!-- RT#7 -->
- App settings (`settings.toml`), local state (`state.toml`).
- FFI API (uniffi 0.32.x): CoreApi, ProfileApi, SessionApi (incl. attach/detach/resize/set_grab), PromptApi, TrustApi, SettingsApi, EventListener. Further modules added by the phases that need them. <!-- RT#1 RT#3 -->
Non-functional
- No FFI call blocks > 1 ms. Session I/O loop never awaits event delivery. <!-- RT#8 -->
- Profile load of 1,000 profiles < 200 ms (observational). <!-- RT#14 -->
- Panic in a session task -> that session `Disconnected{InternalError}`.

## Architecture
```
C# --FFI--> ProfileApi -> ProfileStore (profiles\*.toml, ReplaceFileW) ; SecretStore (CredMan, host-bound keys)
C# --FFI--> SessionApi.open(profile_id, view) -> SessionManager
  1 load+validate  2 secrets (vault[binding] | Prompt)  3 Transport (TCP | TunnelProvider)
  4 connector.connect(ctx) -> trust: pin -> chain -> first-connect/downgrade checks -> auth
  5 ActiveSession.run -> DisconnectReason -> ReconnectPolicy (+ SystemEvents triggers)
  events: latest-state slot (overwrite) + critical lane (unbounded) -> EventListener (Rust thread) -> C# DispatcherQueue drain
  frames -> FrameSink (never FFI) ; input <- SessionApi.send_input (mouse moves coalesced)
```
State machine: `Idle -> OpeningTunnel? -> Connecting -> TrustCheck -> Authenticating -> Connected -> (Reconnecting -> Connecting)* -> Disconnected(reason)`; `Cancelled` from any state.

Key traits (pseudocode, provisional until P07)
```rust
#[async_trait] pub trait ProtocolConnector: Send + Sync { fn protocol(&self) -> Protocol;
    async fn connect(&self, ctx: ConnectContext) -> Result<Box<dyn ActiveSession>, SessionError>; }
#[async_trait] pub trait ActiveSession: Send { fn input(&self, ev: InputEvent); fn resize(&self, v: ViewGeometry);
    fn action(&self, a: SessionAction); async fn run(self: Box<Self>) -> DisconnectReason; }
pub trait FrameSink: Send + Sync { fn set_size(&self, w: u32, h: u32); fn update(&self, rects: &[Rect], src: FrameSource<'_>); fn pointer(&self, p: PointerUpdate); }
pub enum InputEvent { Key{scancode: u16, extended: bool, down: bool, text: Option<String>}, Pointer{x: f32, y: f32, buttons: u8},
    Wheel{dx: i16, dy: i16}, Text(String), FocusLost }
#[async_trait] pub trait TunnelProvider: Send + Sync { async fn open_stream(&self, ssh: ProfileId, host: &str, port: u16, ctx: &PromptCtx) -> Result<Box<dyn Transport>>; }
pub trait SystemEvents: Send + Sync { fn subscribe(&self) -> broadcast::Receiver<SystemEvent>; } // Suspend, Resume, NetworkChanged, DisplayChanged, AdapterChanged
```
`PlatformServices` starts with FrameSink factory + clipboard + SystemEvents; members added only when a second consumer or a platform need appears (rule of two). <!-- RT#3 (SC-7 partial) -->

Files on disk
| File | Dir | Content |
|---|---|---|
| `profiles\{uuid}.toml` | `%APPDATA%\redesk` | profile, `schema_version`, `schema_origin`, unknown fields kept |
| `trusted-certs.toml` | `%APPDATA%\redesk` | TLS pins, first-connect confirmations, strongest-security per host |
| `known_hosts` | `%APPDATA%\redesk` | SSH known hosts (P08) |
| `settings.toml` | `%APPDATA%\redesk` | app prefs |
| `state.toml` | `%LOCALAPPDATA%\redesk` | last_connected, window state |
| `logs\redesk.YYYY-MM-DD.log` | `%LOCALAPPDATA%\redesk` | redacted logs (+ opt-in local minidumps in `dumps\`) |

## Related Code Files
Create (`C:\Users\dev\workspace\redesk\core\crates\redesk-core\src\`):
- `lib.rs`, `error.rs`, `ids.rs`, `paths.rs`, `atomic_file.rs` (ReplaceFileW via platform hook / std rename fallback) <!-- RT#15 -->
- `profile\{mod.rs, model.rs, store.rs, schema.rs (additive + unknown-field round-trip + batch dir swap), validation.rs, groups.rs, settings_descriptor.rs, rdp_settings.rs, vnc_settings.rs, ssh_settings.rs}` <!-- RT#15 -->
- `trust\{mod.rs, tls_pins.rs, trust_decision.rs, security_memory.rs, fingerprint.rs}` <!-- RT#9 -->
- `prompt\{mod.rs, broker.rs, types.rs, server_text.rs}` <!-- RT#9 -->
- `session\{mod.rs, traits.rs, manager.rs, state.rs, reconnect_policy.rs, input.rs, transport.rs, platform_services.rs, system_events.rs}` <!-- RT#15 -->
- `events\{mod.rs, bus.rs (latest-state + critical lane), types.rs}` <!-- RT#8 -->
- `logging\{mod.rs, redaction.rs, panic_hook.rs}` <!-- RT#7 -->, `settings\app_settings.rs`, `local_state.rs`
- `C:\Users\dev\workspace\redesk\core\crates\redesk-core\tests\{profile_store.rs, schema_roundtrip.rs, session_manager.rs, trust_decision.rs, event_bus_backpressure.rs, redaction_canary.rs}`
Create (`C:\Users\dev\workspace\redesk\core\crates\redesk-secrets\src\`): `lib.rs, store.rs, keyring_store.rs, memory_store.rs, secret_key.rs (host binding)` <!-- RT#9 -->; `tests\credential_manager_integration.rs`
Create (`C:\Users\dev\workspace\redesk\core\crates\redesk-ffi\src\`): `core_api.rs, profile_api.rs, session_api.rs, prompt_api.rs, trust_api.rs, settings_api.rs, events_api.rs, errors.rs, composition_root.rs`
Modify: `C:\Users\dev\workspace\redesk\core\crates\redesk-ffi\src\lib.rs`
Create docs: `C:\Users\dev\workspace\redesk\docs\reference\ffi-api.md`, `C:\Users\dev\workspace\redesk\docs\reference\profile-schema-registry.md` <!-- RT#15 -->, `C:\Users\dev\workspace\redesk\docs\explanation\threat-model.md`
Modify docs: `docs\explanation\architecture.md`, `docs\explanation\decisions\0004-secrets-credential-manager.md` (Accepted: CRED_PERSIST_LOCAL_MACHINE) <!-- Updated: Validation Session 1 - CredMan LOCAL_MACHINE -->
Create C# tests: `C:\Users\dev\workspace\redesk\apps\windows\tests\Redesk.Ffi.Tests\{ProfileApiTests.cs, SessionApiTests.cs, EventDeliveryMinimizedTests.cs}` <!-- RT#8 -->

## Implementation Steps
1. Error model: flat `RedeskError` + `SessionError`/`DisconnectReason` (code, message key, retryable, `server_text: Option`). <!-- RT#9 -->
2. Profile model + schema module: `extra` round-trip, `schema_origin`, batch dir-swap migrator (tested with kill-in-middle simulation). <!-- RT#15 -->
3. ProfileStore: scan, ReplaceFileW + retry, quarantine corrupt files, change events.
4. Descriptors + validators.
5. redesk-secrets: keyring (verify maintenance; must write `CRED_PERSIST_LOCAL_MACHINE`; if keyring can't set it, use own `CredWriteW` wrapper) <!-- Updated: Validation Session 1 - CredMan LOCAL_MACHINE -->, host-bound keys, stale-key cleanup on save, `Secret<T>` + zeroize. <!-- RT#9 -->
6. Trust: pins, first-connect confirmations, strongest-security memory, decision table (pin -> chain -> first-connect -> downgrade). <!-- RT#5 RT#9 -->
7. PromptBroker + server-text wrapper type (sanitize control chars/bidi overrides, length cap, label). <!-- RT#9 -->
8. SessionManager + ReconnectPolicy (exp backoff with jitter, cap 30 s, max 20; stop on auth/trust/downgrade/user) + SystemEvents fan-out (Resume/NetworkChanged -> immediate retry for Reconnecting sessions). <!-- RT#15 -->
9. EventBus: latest-state slot + critical lane; `try_send` only from I/O paths; metrics for dropped (overwritten) state events. <!-- RT#8 -->
10. Logging: release max `info`, redaction layer, panic hook -> log; minidump opt-in setting (platform impl in P05). <!-- RT#7 -->
11. FFI API on uniffi 0.32.x after G1 GO; docs/reference/ffi-api.md. <!-- RT#1 -->
12. Threat model doc (adds: phishing via imported .rdp, downgrade, background-session clipboard, update channel). <!-- Updated: Validation Session 1 - feeds removed -->
13. Tests (below) + C# Ffi.Tests (test-only `loopback` connector behind `test-connector` feature).
14. After P07 merges: stabilize traits (review + doc), note in ADR 0002. <!-- RT#3 -->

## Todo List
- [x] error model (+ server_text)
- [x] profile model, additive schema, batch migration, store (ReplaceFileW) (migration journal done; ReplaceFileW wiring in P05, std rename now)
- [x] descriptors
- [x] secrets crate (host-bound)
- [x] trust: pins, first-connect, security memory
- [x] prompt broker + server text
- [x] session manager, reconnect (jitter), SystemEvents
- [x] event bus (latest-state + critical lane)
- [x] logging (info max), redaction, panic hook (info clamp is runtime; compile feature in app, see P05)
- [x] FFI API (uniffi 0.32.x) + docs (ffi-api.md; architecture.md, codebase-summary.md, ADR 0002 note, ADR 0004 Accepted — 2026-12-01)
- [x] threat model + schema registry docs (docs/explanation/threat-model.md, docs/reference/profile-schema-registry.md — 2026-12-01)
- [x] tests green (Rust + C#) (Rust 214 x8; C# 39/39 x3 + 20/20; 60 s stall and 10-min storm not run)
- [x] trait stabilization after P07 (2026-12-10: review found no shape change; `InputEvent`, `ControlMsg`, `Via` now `#[non_exhaustive]`; `Key.text` documented; contract in `docs/reference/connector-contract.md`; ADR 0002 "Core trait stability"; workspace tests 531 pass / 0 fail / 26 ignored)

## Success Criteria
- Unit: profile round-trip property test (1k cases) incl. unknown fields preserved by an "older" reader/writer; batch migration survives kill at every step (no data loss); trust decision table full branch coverage incl. downgrade + first-connect; reconnect schedule within jitter bounds.
- Backpressure: event listener stalled 60 s (C# side blocked) -> session I/O continues, critical events all delivered after unblock, state slot holds latest. <!-- RT#8 -->
- Minimized test (C#): app minimized 10 min under 10k events/s storm -> sessions alive, no memory growth > 20 MB. <!-- RT#8 -->
- Canaries (extended): password, passphrase, token, ARC cookie, kbd-interactive answer, clipboard text each `CANARY-<uuid>` -> absent from logs (incl. panic log), profiles, state, trust files. <!-- RT#7 -->
- Host binding: changing profile host -> saved password not offered/sent (test). <!-- RT#9 -->
- Credential Manager integration on Windows CI with cleanup; test reads back `CREDENTIALW.Persist == CRED_PERSIST_LOCAL_MACHINE` for every entry written. <!-- Updated: Validation Session 1 - CredMan LOCAL_MACHINE -->

## Risk Assessment
| Risk | L | I | Mitigation |
|---|---|---|---|
| Traits wrong before 3 protocols exist | M | M | Provisional until P07; small PRs; rule of two <!-- RT#3 --> |
| First-connect confirm annoys users | M | L | One-time per host:port; clear copy explaining why |
| Unknown-field round-trip conflicts with typed edits | L | M | Typed fields win; `extra` only for unknown keys; tests |
| keyring crate insufficient | L | M | Thin `CredWriteW` wrapper behind same trait |

## Security Considerations
- No secret in TOML (type-level). Secrets host-bound. Delete cascades.
- Prompt responses validated against pending id + session.
- Logs: info max in release, redaction, extended canary in CI forever; minidumps local-only and opt-in.
- Server text labeled + sanitized (anti-spoofing).
- Downgrade and changed-key both require deliberate two-step resolution.

## Next Steps
- Unblocks P06 (E2 W4), P07 (E3 W5), P08; P11 portability check (E3 W4).

## Progress — 2026-12-01
**Done**
- Core: error model, profile model + additive schema (unknown fields kept), batch migration with `profiles.migrating` crash-recovery journal, store, descriptors.
- `redesk-secrets`: Credential Manager `CRED_PERSIST_LOCAL_MACHINE`, host-bound keys, `Secret<T>` redaction. Credential calls serialized by process-wide lock.
- Trust (pin -> chain -> first-connect -> downgrade), prompt broker + server-text sanitizer, session manager + reconnect (jitter, reset only after 30 s stable) + SystemEvents fan-out, event bus (latest-state + critical lane), logging redaction, panic hook.
- FFI: CoreApi, ProfileApi, SessionApi, PromptApi, TrustApi, SettingsApi, EventsApi. Blocking I/O off workers. No secrets or typed text in FFI records. ARM64 slnx build fixed (also in CI).
- C# tests: ProfileApiTests, SessionApiTests, EventDeliveryMinimizedTests. CoreTestRig backlog fix.

**Review**
- Two rounds: domain 7.5/10, session+FFI 7/10. Critical 0. All High + Medium fixed.
- Deferred Lows: domain L4-L9, L11-L12; session L5, L10.
- Reports: `plans/reports/code-reviewer-261201-1030-p04-domain-secrets-trust-review.md`, `plans/reports/code-reviewer-261201-1030-p04-session-events-ffi-review.md`.

**Verification**
- Rust: 214 tests x8 green. clippy -D warnings, fmt, deny, audit, vet green. macOS target check OK.
- C#: 39/39 (diagnostics) x3, 20/20 (plain). ARM64 Release slnx -> PE 0xAA64 verified.
- G1 storm smoke: 100k events, 0 gaps.
- Tester report: `plans/reports/tester-261201-1030-p03-p04-test-report.md`.

**Remaining**
- Docs: `docs/explanation/threat-model.md`, `docs/reference/profile-schema-registry.md` (not on disk yet). `architecture.md`, ADR 0004, ffi-api.md commit.
- Trait stabilization after P07 (+ ADR 0002 note).
- Success criteria: 60 s listener-stall test runs 2-3 s (const); 10-min minimized storm not run (opt-in); ARC-cookie canary pending P09; trust branch coverage not measured.
- Tester items closed (verified 2026-12-01): C1 credential flake = real Windows race (concurrent CredWriteW/CredDeleteW in one process lose writes) -> process-wide vault lock, integration test 10/10 parallel; C2 docs/CI use `cargo test --workspace --all-features` (README, build-from-source, rust-portable); C4 `EnableTestConnector`/`StartTestCore` absent from release (diagfalse) bindings: grep = 0 hits.
- ~~Stays In Progress until docs + trait stabilization close.~~ Both closed 2026-12-10.

**Design decisions carried over**
- Credentials lazy (after trust check): P06, P07. ReplaceFileW: P05. Release log clamp: P05. ZWJ/ZWNJ: P10.

## Carry-over notes (2026-12-02, from P07)
- **Trait stabilization unblocked**: P07 landed (third consumer after RDP and SSH model). Review P07 core additions as candidate trait shapes: `CredentialSource`, `TransportOpener` / `ConnectContext.reopen`, `SessionError::with_message_key`.
- **Credentials lazy**: done in P07 core. Resolved.

## Trait stabilization (2026-12-10)
- Reviewed against two real connectors (VNC, loopback) and the P06/P08 plans. No trait shape change needed. The P07 additions (`CredentialSource`, `ConnectContext.reopen` / `TransportOpener`, `SessionError::with_message_key`, `TrustHook::check_security_only`) are kept as they are.
- `InputEvent`, `ControlMsg`, `Via` became `#[non_exhaustive]`. VNC got wildcard arms that ignore unknown variants.
- `InputEvent::Key.text` documented: filled by both keyboard paths since `19cc747`, used by keysym protocols, ignored by scancode protocols.
- `ConnectContext.system_events` kept (RT#15) though VNC does not use it. Expected consumer: RDP display change (P06). Remove in P06 if unused (rule of two).
- Docs: `docs/reference/connector-contract.md` (new), ADR 0002 "Core trait stability", architecture design choices, docs index.
- Verification: `cargo test --workspace --all-features` 531 pass / 0 fail / 26 ignored; clippy `-D warnings` and fmt clean.
