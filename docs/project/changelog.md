# Changelog

**Type:** Project. Entries below `Unreleased` are written by hand until git-cliff takes over (Phase 12). After that, generate them from conventional commits and do not hand-edit.

No releases yet. Pre-alpha.

## Unreleased

### Added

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

### Changed

- ADR 0004 (secrets): Proposed to Accepted.
- ADR 0002 (FFI): added the P04 surface rules.
- ADR 0005 (license): added the pending P06 dependency changes from the G2a report. Not applied.
- ADR 0001 (RDP engine): G2a evidence added. Status stays Proposed.

### Fixed

- All High and Medium findings from the two P04 review rounds are fixed. Deferred Lows are listed in the [threat model](../explanation/threat-model.md#5-residual-risks-and-open-questions). Reports: `plans/reports/code-reviewer-261201-1030-p04-*.md`.
- Credential Manager calls run under one process-wide lock. Concurrent writes to the vault had lost entries.
- The FFI rejects `RegisterTestConnector` on a core started with `StartCore`.
