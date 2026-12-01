# Code Review: P04 domain, secrets, trust, prompt, logging (uncommitted)

## Scope
- Files: `core/crates/redesk-secrets/**`; `core/crates/redesk-core/src/{error,ids,paths,atomic_file,local_state}.rs`, `settings/**`, `profile/**`, `trust/**`, `prompt/**`, `logging/**`; tests `profile_store.rs`, `schema_roundtrip.rs`, `trust_decision.rs`, `prompt_broker.rs`, `redaction_canary.rs`, `credential_manager_integration.rs`
- LOC: ~5.2k in-scope src (largest: `profile/store.rs` 379, `settings_descriptor.rs` 316)
- Focus: security, data safety, concurrency, spec compliance (P04 Key Insights, RT#7/9/15, ADR 0004)
- Out of scope (other reviewer): session/events/FFI. Call sites touched only to check how in-scope APIs are used.

## Evidence
- `cargo test -p redesk-core -p redesk-secrets --lib` + the 6 in-scope integration tests: **all pass** (62 + 15 + 11 + 1 + 2 + 14 + 11 + 5), working tree as of 2026-12-01.
- `cargo clippy -p redesk-core -p redesk-secrets --all-targets`: **0 warnings**.
- Scratch probe (outside repo, `%TEMP%\...\scratchpad\probe`, links redesk-core by path) confirmed findings H1, M2 and M4 with real output (quoted below).
- `cargo test --test redaction_canary -- --nocapture` confirmed M3 (the canary shows up on stderr).

## Overall Assessment
Strong, careful code. The unsafe Win32 wrapper is small and correct. The secret type is minimal and right. The trust decision table matches the spec order (pin -> chain -> first-connect -> downgrade), covers all 7 rows and fails closed. The token for the two-step replace never crosses FFI: FFI `Replace` reuses the token of the pending prompt (`redesk-ffi/src/prompt_types.rs:309-313`). The prompt broker never holds its lock across an await or a sink call. Unknown fields round-trip at the top level and in nested tables. The weak spots are the edges: crash recovery when startup runs in the real order, heuristic redaction, the sanitizer's newline cap, and blocking I/O on the async path.

**Score: 7.5 / 10**

---

## Critical Issues
None.

## High Priority

### H1. A migration crash plus the real startup order deletes the complete migrated set; the user sees 0 profiles
- `profile/schema.rs:86-93` (`recover`, `dir_exists` branch), `paths.rs:87-93` (`ensure_dirs` creates `profiles\`), `redesk-ffi/src/composition_root.rs:113` (`ensure_dirs`) runs **before** `:124` (`ProfileStore::open` -> `recover`).
- Scenario: the app crashes after `BackupOld` and before `PromoteNew`. On disk: `profiles\` is gone, `profiles.new\` holds the complete set plus `.complete`, and `profiles.bak-{ts}\` exists. Next start: `ensure_dirs` creates an empty `profiles\`. `recover` sees `dir_exists` and **`remove_dir_all(profiles.new)`**, ignoring the completeness marker. It never restores the backup, because `dir` exists. The user starts with 0 profiles. Data survives only in `profiles.bak-*`, which nothing ever restores, and new saves go into the empty dir.
- Probe output: `migration result err: true` / `profiles after restart: 0` / `profiles.new exists: false`.
- The crash test (`tests/profile_store.rs:459`) passes only because it calls `open()` without `ensure_dirs` first. It does not model the production order, so the success criterion "batch migration survives kill at every step" is not met in practice. It is latent today: `migrate_profiles` has no production caller yet.
- Fix (do both):
  1. `recover`: never delete a `profiles.new` that carries `.complete`. Write the intended backup path into the marker. If `.complete` exists, that backup exists, and `dir` exists, then `dir` is a recreation: move it aside (or merge it if it is non-empty) and promote `profiles.new`.
  2. Remove `profiles_dir()` from `ensure_dirs` (the store creates it after `recover`), or call `ensure_dirs` after `ProfileStore::open`.
  3. Add a test that runs `AppPaths::ensure_dirs()` before `open()` for every crash point.

## Medium Priority

### M1. Trust store disk writes (fsync plus up to 310 ms `thread::sleep` retries) run on tokio worker threads
- `session/trust_hook.rs:117` (`lookup`), `:140` (`store.apply`); `session/driver.rs:248` (`commit_security` -> `record_security`); `trust/tls_pins.rs:115-124` (`mutate` holds the `Mutex` while `write_toml`, i.e. create, write, `sync_all`, rename); `atomic_file.rs:54-65` (`thread::sleep` backoff).
- Impact: each trust write blocks a runtime worker for the fsync, and for up to 310 ms more when AV/indexer locks the file. Every other session's `lookup` also waits on the mutex during that time. Several sessions connecting at once (reconnect storm after Resume) all write `trusted-certs.toml` serially on worker threads. This conflicts with "session I/O loop never awaits..." and the < 1 ms philosophy.
- Fix: wrap `apply`/`record_security` in `spawn_blocking` (or give `TrustHook` an async facade). In `mutate`, take the snapshot under the lock and write outside it with a generation check, or keep a dedicated writer thread.

### M2. Redaction leaks the tail of Debug-escaped quoted values
- `logging/redaction.rs:69-92` (`value_end`), `:151-152` (`format!("{value:?}")` then `scrub_text`).
- Debug formatting of a `String` field escapes inner quotes, so `password="a b"` becomes `password=\"a b\"`. `value_end` sees `\` rather than a quote, stops at the first space, and the rest of the secret is logged.
- Probe: `scrub_text(format!("{:?}", "password=\"hunter2 SECRETTAIL\""))` -> `"password=[REDACTED] SECRETTAIL\""`. Also `password\t=x` is not matched, because only `' '` is skipped before the separator.
- The panic payload goes through the same scrubber, and the canary test (`tests/redaction_canary.rs`) covers neither case.
- Fix: in `value_end`, treat `\"` / `\'` as an opening quote. Skip any ASCII whitespace around the separator. Add `pwd` and `otp` to `DENY_LIST`. Add canary cases with a space-containing secret passed as `?field` and a tab separator.

### M3. The chained std panic hook prints the unredacted payload to stderr (verified)
- `logging/panic_hook.rs:75-79` (`previous(info)` after `handle`). The module docs (`:8-9`) acknowledge this.
- `cargo test --test redaction_canary -- --nocapture` prints `login failed password=CANARY-570110fd-...` on stderr. stderr is captured by `dotnet test`/CI logs (C# Ffi.Tests load the core in-process), by a console-attached debug launch, and by any future stderr redirect. The RT#7 canary requirement ("absent from logs incl. panic log") only holds while nobody keeps stderr.
- Fix: do not chain the std default hook. Write your own one-line scrubbed message to stderr in debug builds only, or chain `previous` only when it is not the default (keep a flag set at install time). Extend the canary test to capture stderr, e.g. by running a child process and asserting the canary is absent.

### M4. Server-text sanitizer: the newline-flood cap is bypassable and combining-mark floods are not limited
- `prompt/server_text.rs:67-74`: the `newlines` counter resets on any non-newline character, so `"\n\t\n\t..."` keeps every newline. Probe: 50 x `"\n\t"` -> `newlines kept: 50`. Up to ~1000 lines fit within `MAX_CHARS`, which defeats the stated goal ("stops a server from pushing text out of view").
- `:75` caps Unicode scalar values, not graphemes. Unlimited combining marks (Zalgo) on a single base character draw far above and below the line and can overlap the "Message from server:" label or nearby dialog chrome, the exact anti-spoofing concern of RT#9. Invisible fillers that are not stripped: U+034F, U+115F/U+1160, U+3164, U+FFA0, variation selectors U+FE00-FE0F / U+E0100-E01EF, U+180B-180D.
- Fix: count "blank lines" as lines containing only whitespace (`c.is_whitespace()` must not reset the counter), and also cap total line count (e.g. 30). Cap combining marks per base character (e.g. at most 4 chars of General Category Mn/Me after a base). Add the fillers listed above to `is_stripped`. Ask the UI to render with an LTR isolate (FSI ... PDI) around the text.

### M5. Profile validation accepts Unicode format characters (bidi overrides, zero-width) in name/host/username/tags
- `profile/validation.rs:39-44` (host) and `:68-81` (`check_text`) use `char::is_control`, which is only General Category Cc. U+202E RLO, U+2066-2069 and U+200B-200F are Cf and pass.
- Scenario (RT#5 phishing via imported .rdp): an imported profile named `"Payroll \u{202E}nimda"`, or a host with an RLO or zero-width character, renders reversed or hidden in the profile list, the editor and the trust dialog (`TrustEndpoint` keeps the raw host, `fingerprint.rs:122-128`). A host carrying bidi characters usually fails to resolve, but name, username and tags are pure UI-spoofing vectors.
- Fix: reject (host, username) or strip (name, tags) the same set as `server_text::is_stripped`. Make that a shared `pub(crate) fn is_invisible_or_bidi(char)`.

### M6. Forward-incompatible files are quarantined, i.e. moved out of the roaming directory
- `profile/store.rs:171-178` moves any parse failure to `quarantine\`. `model.rs:141-146` fails on unknown enum variants (`protocol`, `audio`, `auth_method`, `encoding`, ...) or out-of-range integers (`font_size: u8`, `color_depth: u8`).
- `%APPDATA%\redesk\profiles` roams. If a newer build or the macOS fork writes `protocol = "spice"` or a new enum value (the additive rule in `schema.rs:4-5` forbids this, but nothing enforces it), an older build on another machine moves the file away, and the newer machine loses the profile after the next roaming sync. That is the "read-only trap" RT#15 meant to avoid, but worse.
- Fix: quarantine only files that are not valid TOML or have no parseable `id`. For TOML-valid files that fail typed deserialization, or whose `schema_version > CURRENT_SCHEMA_VERSION`, leave the file in place and report a `LoadIssue` (`quarantined_to: None`, reason "newer format"). Alternatively give the settings enums an `#[serde(other)]` fallback plus raw-string preservation. Add a test that an unknown `protocol` value is never moved.

## Low Priority

- **L1. Plaintext copies escape zeroization through reallocations.** `credential_manager_store.rs:132-133`: `encode_utf16().collect()` grows the Vec, so freed buffers keep UTF-16 plaintext. `:127`: `String::from_utf16` reallocates for non-ASCII text. `memory_store.rs:10,29,34`: the map holds plain `String`s that are never zeroized on overwrite or remove. Fix: `Vec::with_capacity(s.len())` before extending; decode into `String::with_capacity(units.len() * 3)`; store `Zeroizing<String>` in the memory store.
- **L2. `save_bound` is not atomic across callers.** `redesk-secrets/src/store.rs:33-41`: two concurrent `save_bound` calls for the same profile and field with different bindings (credential-prompt save during connect racing a profile edit) can each delete the other's entry, leaving no secret. Also, when `set` succeeds but the stale delete fails, `Err` is returned and `credentials.rs:151-153` logs "could not save" even though it was saved. Fix: give the store implementation a per-profile mutex; return a distinct `StaleCleanupFailed`.
- **L3. The panic-hook `catch_unwind` protects nothing.** `panic_hook.rs:77,113`: a panic inside a panic hook aborts the process (std `MustAbort::PanicInHook`) before any `catch_unwind` can catch it. The `CrashDumper` doc ("may be skipped if it panics (contained)", `:26`) is wrong. Fix: correct the docs and keep `handle`/`write_dump` panic-free (no `unwrap`, no formatting of foreign `Debug`).
- **L4. A failed quarantine blocks startup.** `atomic_file.rs:138`: if `move_aside` fails (file locked longer than the retries), `load_or_default` returns `Err` and `TrustStore::load`/`AppSettings`/`GroupStore` abort `build_shared`, contradicting "one bad preference file never blocks startup". Fix: on rename failure, return defaults plus a warning and leave the file in place, but then never save over it (keep a "read-only" flag), or copy it aside before overwriting.
- **L5. Inconsistent host canonicalization.** `secret_key.rs:55` (trim + ASCII lowercase) vs `fingerprint.rs:122-128` (trim, strip `[]`, strip trailing `.`, Unicode `to_lowercase`). Both directions are safe for secrets (a mismatch only re-prompts), but `TrustEndpoint` merges `intranet.` with `intranet`, which DNS suffix search can resolve to different hosts, and Unicode lowercasing merges e.g. U+212A KELVIN SIGN with `k`. Fix: one shared canonicalizer documented in the schema registry (lowercase ASCII, strip brackets; keep the trailing dot significant or document it). IPv6 textual variants (`::1` vs `0:0::1`) are separate keys; that is safe (re-prompt) but could be normalized via `Ipv6Addr::from_str`.
- **L6. Spec deviation: `ReplaceFileW` is not wired.** `atomic_file.rs:28-36`: the only `FileReplacer` in use is `StdFileReplacer` (`composition_root.rs:124` uses `ProfileStore::open`). Trust/settings/groups/state writes bypass the replacer seam entirely (`write_toml` -> `write_atomic`). Either update the plan or ADR to "std rename (POSIX-semantics rename on current Windows)" or thread the replacer through `write_toml`.
- **L7. Spec deviation: "debug/trace compiled out" in release.** `logging/mod.rs:6-9` uses a runtime clamp only, by design and documented. Record the decision in the plan or threat model, or enable `tracing/release_max_level_info` in the shipping cdylib crate.
- **L8. A pin never yields back to chain validation.** `trust_decision.rs:141-157`: once a self-signed host is pinned and the admin later deploys a CA-valid certificate, every renewal (60-90 days) produces `Changed`. That trains users to click Replace. Consider: when replacing a pin and the new chain is `Valid`, drop the pin and keep `first_connect_confirmed`. Product decision; flagging only.
- **L9. Overstated token guarantee.** `trust_decision.rs:57-59` says "Only `decide` can create one". But `TrustInput.stored` is caller-supplied and fully public, so any in-process caller can mint a token for any old/new pair. The real protection is the stale check in `TrustStore::replace_pin`/`accept_downgrade`, which is correct. Fix: reword the doc, or make `decide` take `&TrustStore`.
- **L10. Profile reads are not retried.** `profile/store.rs:360-364`: `read_profile` does not use `retry_io`, so a profile file briefly locked by AV/indexer at startup becomes `Unreadable` and stays invisible until the next reload.
- **L11. `ProfileStore::save` holds the write lock across disk I/O** (`store.rs:226-251`), so readers (`list`/`get`/`search`) stall for the fsync plus retries. FFI wraps these calls in `run_blocking`, so this is contention only.
- **L12. Size and YAGNI.** `profile/store.rs` (379) and `settings_descriptor.rs` (316) are above the requested ~300 lines. `store.rs` could split out `ProfileQuery` and the load/quarantine logic. `CredentialManagerStore::persist_value` and `migrate_profiles_hooked` are test seams in the public API; consider `#[doc(hidden)]`.
- **L13. Test gaps.**
  - `schema_roundtrip.rs` never generates arrays of tables, datetimes in nested tables, unknown keys inside the *inactive* protocol table, or unknown enum variants.
  - `redaction_canary.rs` does not cover kbd-interactive answers as `Vec<SecretString>`, Debug-escaped values (M2) or stderr (M3).
  - No test for an empty `username` binding or IPv6 hosts in `HostBinding`.

## Edge Cases Found During Exploration
- Startup order `ensure_dirs` -> `ProfileStore::open` breaks `recover` (H1).
- `CredEnumerateW` filter injection is not possible: `profile_id` is restricted to `[A-Za-z0-9_-]{1,64}` (`secret_key.rs:92-103`), and the `p1` vs `p10` prefix test exists. Credential Manager target names are case-insensitive while `MemorySecretStore` is case-sensitive. That is harmless because `ProfileId` always displays lowercase (`ids.rs:42-46`), but the two stores diverge for hand-built ids.
- Unsafe blocks checked: NUL-terminated buffers outlive each call; `ReadGuard` frees exactly once and wipes the blob first; the enumeration buffer is wiped per entry and freed once; the `bytes` slice from `from_raw_parts` does not outlive `g`; odd blob length is treated as `Corrupt`; the 2560-byte limit is checked before writing; `Persist = CRED_PERSIST_LOCAL_MACHINE` is hard-coded and read back in integration tests. No issues found.
- Prompt broker races (respond vs cancel vs drop): all resolve under one lock; `prompt_closed` is never doubled; the late `respond` after the drop is `NotFound`. A secret in a failed `send` is dropped and zeroized. No issues found.
- Trust: stale tokens give `Conflict`; a cross-kind token gives `InvalidInput`; a pin race in `record_pin` gives `Conflict` and the session aborts (fail closed); the security memory is raised only after a successful connect.

## Positive Observations
- A clean decision-table doc with precedence rationale; `Changed` outranks `Downgrade` without letting one click approve both.
- The FFI never receives `ReplaceToken`; `Replace` binds to the pending prompt server-side.
- Length-prefixed binding hash (no separator ambiguity) with frozen golden vectors.
- The write-through trust store rolls memory back when the write fails (tested).
- Thorough crash-injection harness for migration (it needs one more scenario, H1).
- `ServerText` can only be built through `sanitize`, and `Display` is always labeled.
- Clippy clean; `undocumented_unsafe_blocks = deny` is honored.

## Recommended Actions
1. H1: make `recover` respect `.complete` plus the recorded backup path; move `ensure_dirs` profile creation after `open`; add a test.
2. M3 + M2: stop chaining the std hook (or scrub it); fix `value_end` for escaped quotes and whitespace; extend the canary test, including stderr.
3. M1: run trust store writes in `spawn_blocking`; write outside the mutex.
4. M5 + M4: share one invisible/bidi character set; reject or strip it in profile validation; fix the newline counter; cap combining marks.
5. M6: quarantine only non-TOML or id-less files; leave newer-format files in place.
6. L1-L13 as time allows; update the plan/ADR for L6 and L7.

## Metrics
- Tests: in-scope 121 passed / 121 (`cargo test -p redesk-core -p redesk-secrets --lib` + 6 integration targets), working tree 2026-12-01
- Type coverage: n/a (Rust)
- Test coverage: not measured
- Linting issues: 0 (clippy `--all-targets`, both crates)

## Unresolved Questions
- Will `migrate_profiles` ever run while a `ProfileStore` is open (runtime migration)? If so, a save between `toml_files()` and the swap lands only in the backup.
- Is the roaming `%APPDATA%` placement of `profiles\`/`trusted-certs.toml` final? It raises the impact of M6 (cross-machine quarantine).
- Does Windows `GetAddrInfoW` resolve hosts containing Cf characters after IDNA mapping? This decides whether M5 also affects connection targets, or only display.

---
**Status:** DONE_WITH_CONCERNS
**Summary:** Score 7.5/10. Critical 0, High 1, Medium 6, Low 13. Top 5:
1. H1: a migration crash plus `ensure_dirs` before `open` makes `recover` delete the complete `profiles.new`; the user gets 0 profiles (verified).
2. M3: the chained std panic hook prints unredacted payloads (canary) to stderr (verified).
3. M2: redaction leaks the tail of Debug-escaped quoted secrets (verified).
4. M1: trust store fsync and `thread::sleep` retries run on tokio workers under a mutex.
5. M5/M4: bidi/zero-width characters pass profile validation; the server-text newline cap is bypassable (verified).

**Concerns/Blockers:** H1 is latent (no production caller of `migrate_profiles` yet) but must be fixed before any migration ships. M6 depends on roaming-dir semantics (see Unresolved Questions).
