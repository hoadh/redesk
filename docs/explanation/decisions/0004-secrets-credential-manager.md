# ADR 0004: Secrets = Windows Credential Manager, local machine

**Status:** Proposed. Implemented in `redesk-secrets` (Phase 04).

## Context

Connection profiles need passwords and tokens. Nothing secret may sit on disk in plain text or appear in logs.

## Decision

- Store secrets in Windows Credential Manager with `CRED_PERSIST_LOCAL_MACHINE`.
- Credentials **never roam** with the user profile (local machine persistence only).
- Profiles on disk hold references (target names), not secret values.
- Logs use redaction helpers in `redesk-core`. No secret values in logs.

## Consequences

- Secrets do not sync to other machines. Users re-enter them on a new PC (documented in the user guide when it exists).
- Credential Manager is Windows-only. Its calls live in `platform-windows` or a `cfg(windows)` module. A macOS port needs its own store (Keychain) behind the same trait.
- Unbound secrets (not tied to a profile or host key) are out of scope (red-team finding 9).

## Related

[ADR 0005](./0005-license-policy-clean-room.md), [code standards](../../reference/code-standards.md)
