# ADR 0004: Secrets = Windows Credential Manager, local machine

**Status:** Accepted (2026-12-01). Implemented in `redesk-secrets` (Phase 04). Evidence in [Evidence](#evidence).

## Context

Connection profiles need passwords, passphrases, and tokens. Nothing secret may sit on disk in plain text or appear in logs. Roaming profiles copy `%APPDATA%` to other PCs, so a secret stored there would travel with the user.

## Decision

- Store secrets in Windows Credential Manager, type `CRED_TYPE_GENERIC`, persistence **`CRED_PERSIST_LOCAL_MACHINE`**. The value is fixed, not configurable.
- Credentials **never roam** with the user profile.
- Profiles on disk hold no secret. The vault key is derived from the profile and the endpoint.
- Logs use the redaction helpers in `redesk-core`. No secret value is logged.

## Implementation

| Topic | Choice | Reason |
|---|---|---|
| Backend | Own thin wrapper over `CredWriteW`, `CredReadW`, `CredEnumerateW`, `CredDeleteW` (`credential_manager_store.rs`). No `keyring` crate. | Phase 04 plan, step 5 fallback. Fewer dependencies to audit (ADR 0005). |
| Target name | `redesk:{profile_id}:{field}:{binding}` | One entry per profile, field, and endpoint. |
| `UserName` | Constant `redesk` | Not secret. Lets the entry be identified in the vault UI. |
| Blob | UTF-16LE text, no terminator | What the Windows credential UI expects. |
| Size limit | 2560 bytes (1280 UTF-16 units). Larger values are rejected with `TooLarge` before any write. | `CRED_MAX_CREDENTIAL_BLOB_SIZE` (5 x 512). |
| Buffers | Temporary plaintext is zeroized, including OS read buffers (wiped before `CredFree`). Buffers are sized up front so growth does not leave freed copies. | Keep plaintext out of freed heap memory. |
| Host binding | First 16 lowercase hex chars of SHA-256 over `host`, `port`, `user`. Each field is framed with a `u32` big-endian length. Host is trimmed and ASCII-lowercased. | A field value that contains `:` or `|` cannot shift bytes into another field. Golden vectors are frozen in tests. |
| Stale entries | `save_bound` writes the new entry, then deletes other bindings of the same profile and field. Both steps run under one lock. | A changed endpoint never gets the old secret. |
| Process lock | Every credential call runs under one process-wide lock (`VAULT_LOCK`). | Concurrent `CredWriteW` and `CredDeleteW` in one process lost writes: `set` returned `Ok`, and a later read found nothing. Found by the integration tests. |

Cross-process races are out of scope. The app runs as a single instance (single-instance mutex, Phase 10).

## Consequences

- Secrets do not sync. Users re-enter them on a new PC.
- Credential Manager is Windows-only. The calls live in `redesk-secrets`, behind the `SecretStore` trait. A macOS port needs a Keychain store behind the same trait.
- Unbound secrets (not tied to a profile and endpoint) are out of scope (red-team finding 9).
- A same-user process can read these entries. This is the Windows vault model (threat model R8).
- Editing a profile's host, port, or user drops the saved secret for the old endpoint. The user is asked again.

## Evidence

| Check | Result | Where |
|---|---|---|
| Round trip with Unicode, persist value is `CRED_PERSIST_LOCAL_MACHINE` | Pass | `tests/credential_manager_integration.rs` `roundtrip_unicode_and_persist_is_local_machine` |
| Every entry written is local machine | Pass | `every_written_entry_is_local_machine` |
| Host change never replays; stale entry deleted | Pass | `host_change_never_replays_and_deletes_stale_entry` |
| Delete cascades; other profiles untouched | Pass | `delete_profile_cascades_and_spares_other_profiles` |
| Oversized value rejected, nothing written | Pass | `oversized_secret_is_rejected_without_writing` |
| Concurrent writers keep every entry | Pass, 10 of 10 parallel runs after the lock | `concurrent_writers_never_lose_or_hide_entries` |
| Concurrent `save_bound` of one profile keeps one entry | Pass | `concurrent_save_bound_of_one_profile_keeps_exactly_one_entry` |
| Host-binding golden vectors | Pass (frozen) | `redesk-secrets/src/secret_key.rs` tests |

The integration tests use a random profile id per test and delete their entries on drop.

## Related

[ADR 0005](./0005-license-policy-clean-room.md), [threat model](../threat-model.md) (T15-T22), [profile schema registry](../../reference/profile-schema-registry.md), [code standards](../../reference/code-standards.md)
