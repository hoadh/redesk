# P04 review: session layer, EventBus, redesk-ffi, C# FFI tests

Adversarial review of uncommitted Phase 04 code (session/**, events/**, redesk-ffi/**, bindings targets, Redesk.Ffi.Tests). Source was not modified. The probes below ran in a scratch crate outside the repo, with path deps on redesk-core and redesk-ffi.

## Scope
- Rust: `core/crates/redesk-core/src/session/**`, `src/events/**`, tests `session_manager.rs`, `reconnect_schedule.rs`, `canary_files.rs`, `event_bus_backpressure.rs`. `core/crates/redesk-ffi/**` (all new files plus changed lib.rs, diagnostics_api.rs, Cargo.toml) and `tests/core_flow.rs`.
- Build/C#: `apps/windows/build/GenerateBindings.targets`, `Directory.Build.props`, `tests/Redesk.Ffi.Tests/{CoreTestRig,ProfileApiTests,SessionApiTests,EventDeliveryMinimizedTests}.cs`.
- About 7.5k LOC in scope.
- Exploration: lock order (router -> bus, snap -> bus, sessions -> snap) has no cycles. No lock is held across an await or a sink or foreign call. EventBus is never dropped on its own delivery thread, because the sink does not own the bus. Panics in the driver are contained by the supervisor's JoinError. The test connector is cfg-gated.

## Overall assessment
The design and code are disciplined: one writer per session state, biased cancel races, a supervisor that owns the terminal events, non-blocking producers, panic containment on every thread, and redacted Debug on Rust secrets. The tests are strong and deterministic (virtual time, seeded jitter). The real defects are in the reconnect policy's interaction with system events and successful connects, and in one FFI registry race. I confirmed all three with failing probes.

**Score: 7/10**

## Critical
None.

## High

### H1. Stale system events collapse the reconnect backoff (verified)
- **Where:** `session/driver.rs:83` (one `sys_rx` for the whole session), `:142-163` (`backoff`), `:255-271` (`drive` never drains `sys_rx`).
- **Failure:** events arriving while the session is Connected stay buffered (up to 32, the broadcast capacity). After a drop, each backoff pops one stale `NetworkChanged`/`Resume` and returns at once. Windows fires `NetworkChanged` often (VPN, Hyper-V vEthernet, Wi-Fi roam).
- **Probe:** base and cap 60 s, 8 `NetworkChanged` emitted while connected, then the connection drops. Result: **9 connect attempts in 3 s**. That uses up most of the 20-attempt budget in a burst against a server that is down, so the backoff and jitter do nothing.
- **Spec:** P04 step 8 says "Resume/NetworkChanged -> immediate retry **for Reconnecting sessions**".
- **Fix:** coalesce. At the start of `backoff`, drain with `try_recv()` into one `pending_trigger: bool`, honour it at most once, then listen live. Or keep the "Resume before detection" case but only for events newer than some window (for example, received in the last N seconds before the drop). Add a regression test: N stale events must give at most 1 immediate retry.

### H2. Concurrent `SessionApi.open` loses the view slots of live sessions (verified)
- **Where:** `redesk-ffi/src/session_api.rs:51-57` with `view_sink.rs:158` (`retain_live`).
- **Failure:** each `open` takes `list()`, then `retain_live(list)`, then `insert(id)`, all on parallel blocking-pool threads. Open A snapshots `[a]`. Open B inserts slot `b`. Then A's `retain_live([a])` deletes `b`. Session `b` keeps running, but `Attach(b)` and `Detach(b)` return `NotFound`, so the tab stays blank forever.
- **Probe:** 100 rounds of 4 parallel opens left **15 of 400 live sessions without a slot**.
- **Trigger in practice:** P06 restore-tabs, "open group", or a fast double-click.
- **Fix:** do the insert and the pruning under one registry lock, and prune with a list computed after the insert. Better: prune in `FfiBusSink::deliver_critical` on `Disconnected`/`Cancelled`, which also fixes L9. Alternatively, have `manager.open` take a hook so the slot is registered before the task spawns.

## Medium

### M1. A flapping server is retried forever (verified)
- **Where:** `driver.rs:99-101`. `policy.reset()` runs on every successful connect.
- **Failure:** a server or VPN that accepts the connection and then drops it within a second resets the budget every cycle.
- **Probe:** `max_attempts = 3`, connect then drop after 10 ms. Result: **1776 attempts in one virtual hour**, and the session is still alive. Every cycle re-sends credentials and emits a `Reconnecting` critical, which also grows the unbounded FFI queue (L5).
- **Fix:** reset only after the connection has been stable for some time (for example 30-60 s, or `cap`). Or keep a separate "flaps per window" limit that gives up with the last reason.

### M2. Cancel drops futures at once: no graceful disconnect and no shutdown barrier
- **Where:** `driver.rs:262` and `:242` (`until_cancelled`), `core_api.rs:82-87`.
- **Failure:** `close` makes the biased select drop `run()` and `connect()` immediately. Connectors get `ctx.cancel`, but they can never act on it, because their future is already gone. So no RDP Shutdown/Disconnect PDU, no SSH disconnect, and no VNC close.
- **Shutdown gap:** `RedeskCore` drop is fire-and-forget. The shell cannot wait for sessions to end and events to flush before process exit. RT#15 asks for a defined shutdown order with presenter quiesce.
- **Fix (decide before P07 freezes the traits):**
  - On cancel, signal first, then await `run` (or `connect`) with a grace timeout (for example 2 s), then drop.
  - Add `async fn shutdown(timeout_ms)` on `RedeskCore`. It should close everything, await the supervisors, and flush the bus.

### M3. Blocking I/O on the 4 shared Tokio workers
- **Credential Manager:** `credentials.rs:107` (`get`), `:114` (`list_for_profile`, which is CredEnumerate) and `:151` (`save_bound`) are synchronous calls on the driver task.
- **Trust store:** `trust_hook.rs:117` (`lookup`), `:140` (`apply`) and `:164` (`record_security`) go through `TrustStore::mutate` (`tls_pins.rs:115-124`). It holds a **std Mutex across `write_toml` plus `sync_all`** and clones the whole file on every call, including no-op calls.
- **Contention:** `TrustApi.Forget` on the blocking pool holds that mutex during the fsync. Meanwhile every connecting session's `lookup` blocks a runtime worker.
- **Effect:** with 10 restored tabs, frame and input I/O of the other sessions stalls behind fsync and vault calls. This breaks ADR 0002 ("disk work on the blocking pool").
- **Fix:** wrap the vault and trust-store calls in `spawn_blocking` (the store is `Arc`, so this is easy). Make `mutate` skip the clone and write when nothing changes, for example by checking `raise` before mutating.

### M4. Finalizing `RedeskCore` closes every session while sub-APIs are still in use
- **Where:** `core_api.rs:82-87`, plus the generated `~RedeskCore()` finalizer in `redesk.cs`.
- **Failure:** `SessionApi` holds `Arc<CoreShared>`, not the `RedeskCore`. If the shell keeps only `core.Sessions()` (a typical ViewModel field), the GC finalizes the `RedeskCore` wrapper, `close_all()` runs, and every session drops with `Cancelled` at a random moment.
- **Fix:**
  - Move `close_all` into `Drop for CoreShared` (it runs when the last API handle goes).
  - Or make sub-APIs hold `Arc<RedeskCore>`.
  - Or remove the Drop side effect and rely on the explicit `shutdown()` from M2.

### M5. Secrets in C# records are printed by `ToString()`
- **Where:** `prompt_types.rs:207-232`. The generated `FfiPromptResponse.Credentials(Username, Password, ...)`, `Passphrase(Secret)` and `KeyboardInteractive(Answers)` are C# `record`s, whose synthesized `ToString`/`PrintMembers` print every value.
- **Risk:** one `logger.LogDebug("{r}", response)`, an exception message, or a debugger tooltip leaks the password. The Rust doc comment "never printed" only holds on the Rust side. `ffi-api.md:146` documents the C# risk, but nothing enforces it. `FfiInputEvent.Key.Text`/`TextInput` (typed text, possibly a password typed into the remote session) have the same issue.
- **Fix:**
  - Pass secrets as an opaque `#[uniffi::Object] SecretInput` (constructor takes the string, no getter), so the C# value prints as a handle.
  - At minimum, add a Roslyn banned-API or analyzer rule against formatting these types, plus a C# unit test.

### M6. `Attach` is sync, but P05 puts device and swap-chain creation behind it
- **Where:** `session_api.rs:137-158`. It calls `frame_sinks.create(view)` synchronously.
- **Conflict:** the docs class it as "Enqueue (+ creating a sink)". RT#15 requires device creation off the UI thread, so the P05 presenter factory cannot stay under 1 ms. Making `Attach` async later is a breaking change under the "additive only" rule.
- **Fix:** decide now. Either make `attach` `async` (run on the blocking pool), or define `create` as O(1) with deferred device creation on the render thread.

## Low

- **L1** (`driver.rs:196-202`, `state.rs:76`): Reconnecting -> Reconnecting is illegal. If the credentials step fails with a retryable reason during a reconnect, `transition` hits `debug_assert` (the session dies as InternalError in debug builds; release builds refuse it silently). This is unreachable today because resolve errors are UserRequested or InternalError, but it is latent for P08 tunnel credentials. Fix: allow `Reconnecting -> Reconnecting`, or move the credentials step after `transition(Connecting)`.
- **L2** (`connect_context.rs:64`): `SessionEvents::authenticating()` is not idempotent. A connector that calls it twice (NLA retry, SSH multi-method auth) panics in debug builds. Make it a no-op when the state is already `Authenticating`.
- **L3** (`core_api.rs:138`): `register_test_connector` does not check `enable_test_connector`, although `ffi-api.md:52` says it is required. In a diagnostics build it can replace the real connector on **real TCP** transports. The probe then keeps plaintext passwords (`loopback/connector.rs:163-167`, `AttemptRecord.password: Option<String>`). This is diagnostics-only, but it should be enforced (store the flag in `CoreShared`).
- **L4** (`session_api.rs:93-122`): inconsistent race semantics. `Resize`/`SetGrab`/`Action`/`Close` throw `NotFound` for a session that just ended, while `SendInput` returns `SessionGone`. SizeChanged and keyboard handlers in P05/P06 will throw sporadically. Return a status or swallow `NotFound` for these enqueue calls.
- **L5** (`events_api.rs:226-236`): the bus's latest-wins coalescing ends at the FFI layer, because `FfiBusSink` forwards every snapshot into the unbounded `EventSink` channel. The `bus.rs:10` claim "memory O(sessions)" does not hold end-to-end. This is documented in `ffi-api.md:139` and acceptable while state churn is rare, but M1 makes it unbounded. Consider coalescing `StateChanged` per session in the FFI queue.
- **L6** (`event_bus_backpressure.rs:14`): `MAX_PUBLISH = 5 ms`, checked as the single worst case over 101k publishes in a debug build. One preemption on Windows (about 15.6 ms quantum) on a loaded CI runner fails it. Use p99, or a 50 ms bound plus a mean bound.
- **L7** (`bus.rs:142-159`): `EventBus` Drop joins the delivery thread. That is fine with `FfiBusSink`, which never blocks. But the generic doc says it "blocks for as long as the sink does", and the last Arc can drop on the UI or finalizer thread. Document that `Sink` impls must not block, or detach as `EventSink` does.
- **L8** (docs drift):
  - `redesk-ffi/src/lib.rs:11` mentions `panic_guard`, but redesk-ffi threads use their own `catch_unwind`.
  - `ffi-api.md:80` `Rejected` omits the "Key.text > 16 chars" rule.
  - `ffi-api.md:52` states a precondition that the code does not enforce (L3).
- **L9** (`view_sink.rs:140-160`): `ViewRegistry` is pruned only on `open`. The slots, and in P05 the attached presenter and swap-chain sinks, of ended sessions stay alive until the next open. Prune on the terminal critical event (see H2).
- **L10** (`GenerateBindings.targets:18`): Release + `RedeskDiagnostics=true` (CI, G1 perf builds) contains the test connector. This is documented, but add a packaging guard for P12, for example failing MSIX packaging if `RedeskDiagnostics` is true or the dll exports `register_test_connector`.

## Edge cases checked during exploration (no defect found)
- **close vs. open:** the token is set before the driver starts, the biased select hits cancel first, and the terminal event is `Cancelled`. OK.
- **close vs. prompt:** dropping the ask future gives `PromptClosed` through the router before router removal. The stash is cleaned in the same delivery batch. OK.
- **Session panic:** the supervisor maps it to `InternalError` with `retryable = false`. The prompts are cancelled, then the critical event, then the final state. OK.
- **Critical/state order:** the supervisor publishes the critical event before the terminal state, and `take_batch` delivers criticals before state. "Terminal state after terminal critical" holds.
- **EventBus `close_session`:** pending events are flushed, then the entry is removed in the same pass. Shutdown takes the final batch and joins. Sink panics are contained and counted.
- **Listener throwing:** the generated C# glue catches the exception and maps it to `ListenerError`. Counted, and the next event is still delivered.
- **ControlQueue:** bounded at 4096. Pointer coalescing applies only to the tail entry with the same mask. `discard_stale` on Connected keeps the last resize.
- **Feature gating:** the release flavour has no `register_test_connector`. `enable_test_connector = true` gives `Unsupported`.
- **`Directory.Build.props` `bin\**` exclude:** correct for per-flavour BaseOutputPath.

## Positive observations
- The supervisor/driver split is clean, and only the supervisor publishes terminal events.
- Every await on the outside world is raced against cancel.
- Producer paths never block (the bus and EventSink are both non-blocking). The C# stall test proves sessions survive a blocked listener.
- Rust secret types use explicit `duplicate()` instead of Clone, and `Debug` redacts. Responses move into `SecretString` at the seam.
- The tests are deterministic (paused clock, seeded jitter), assert the exact schedule, and cover trust replace as a two-step and the canary scan.

## Recommended actions (priority order)
1. H1: coalesce the system-event trigger; add a regression test for stale events.
2. H2: make the view-registry update atomic, or prune on the terminal event.
3. M1: reset the policy only after a stable-connection period.
4. M2 and M4: decide the graceful-cancel and shutdown API before P07 freezes the traits, and move the close side effect off `RedeskCore` Drop.
5. M3: move vault and trust-store I/O to `spawn_blocking`.
6. M5 and M6: make the secret-input and async-attach API decisions now (additive-only contract).
7. The Low items as cleanup.

## Metrics
- **Rust:** `cargo test -p redesk-core -p redesk-ffi --all-features` passed on the working tree, 2026-12-01.
  - redesk-core: unit 63; canary 1; backpressure 4; profile_store 15; prompt_broker 11; reconnect 5; redaction 1; schema 2; session_manager 11; trust 14.
  - redesk-ffi: unit 24; core_flow 6.
- **C#:** `dotnet test Redesk.slnx -c Debug -p:Platform=x64 -p:RedeskDiagnostics=true`: 33/33 passed. The `=false` flavour was not run.
- **Probes** (scratch crate, all fail as described): stale-events 9 attempts in 3 s; open race 15/400 slots lost; flapping 1776 attempts/h with max 3.
- **Lint/clippy:** not run, no results given.

## Unresolved questions
- Is the "Resume before detection makes the first retry immediate" behaviour (driver.rs doc) a product requirement? If so, H1's fix should keep exactly one buffered trigger, not drop all of them.
- Should a session that ended (`Disconnected`) keep its view slot for a "reconnect manually" UI (P06)? This affects where to prune (H2 and L9).

**Status:** DONE_WITH_CONCERNS
**Summary:** Score 7/10. Critical 0, High 2, Medium 6, Low 10. Top 5: (1) stale NetworkChanged/Resume events buffered while connected turn N retries into immediate retries (verified 9 attempts in 3 s with a 60 s backoff); (2) concurrent `SessionApi.open` deletes other sessions' view slots (verified 15/400); (3) `policy.reset()` on every connect makes a flapping server retry forever (verified 1776 attempts/h with max 3); (4) cancel drops `run`/`connect` at once, so there is no graceful protocol disconnect and no shutdown barrier (API shape for P07/P05); (5) Credential Manager and trust-store fsync under a std Mutex run on the shared Tokio workers.
**Concerns/Blockers:** H1 and H2 should be fixed before P05/P06 build on these paths. M2, M4, M5 and M6 are API-shape decisions that become breaking changes later under the additive-only rule.
