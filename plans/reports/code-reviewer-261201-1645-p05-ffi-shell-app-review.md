# P05 review: FFI shell + WinUI app integration (uncommitted)

Adversarial review of the uncommitted Phase 05 integration code. Source was not modified.

## Scope
- Rust: `core/crates/redesk-ffi/src/{shell/**, platform_wiring.rs, composition_root.rs, session_api.rs, view_sink.rs, session_types.rs, events_api.rs, core_api.rs}` and the `redesk-core` diff (`atomic_file.rs`, `profile/store.rs`, `session/{driver,platform_services}.rs`, `session/loopback/*`).
- C#: `apps/windows/src/Redesk.App/**` (SessionView, view models, PromptDialog, InstallCorruptedDialog, DevQuickConnect, CoreHost, SessionRegistry, PromptCoordinator, DispatcherUiThread, LocalCursor, MainWindow, App) and the test projects.
- Size: about 1.2k changed lines in tracked files plus about 4.5k new lines in scope. `platform-windows` internals were read only where the shell depends on them (presenter detach/finalize, `rebind_on_ui_thread`, clipboard bridge).
- Docs checked against the code: `docs/reference/ffi-api.md`, ADR 0003 cursor section, and the phase-05 spec.

## Evidence
- `cd core && cargo test -p redesk-ffi --all-features` passed: 37 unit tests and 12 `core_flow` tests, 0 failed.
- `dotnet test Redesk.slnx -c Debug -p:Platform=x64 -p:RedeskDiagnostics=true` passed: 105/105 (Redesk.App.Tests and Redesk.Ffi.Tests).
- Not run: clippy, the `RedeskDiagnostics=false` flavour, and the live app (focus and cursor behaviour needs a live run).

## Overall: 7.5/10
The work is solid and carefully reasoned:
- UI-thread affinity is designed in. Rust never waits on the UI thread without a limit (`rebind_on_ui_thread` is bounded and can be aborted, and detach signals stop before it joins).
- `UiBridge` takes the job out of its map before running it.
- The view model's attach epochs are thought through.
- The prompt view models follow the security rules.
- Tests are meaningful.

There are two High issues, both on the input path at the session boundary:
- The keyboard grab outlives the session.
- Keys stay stuck on the remote side after window deactivation.

There are also three Medium issues.

## Critical
None.

## High

### H1. The keyboard grab outlives a disconnected session: the hook keeps swallowing keys and forwards them to a dead session
- Files: `SessionViewModel.cs:299-311` (`ApplyDisconnected`) and `:313-324` (`ApplyCancelled`) set `IsGrabbed = false` but never call `SetGrab(false)` or `ReleaseFocus`. On the Rust side, `events_api.rs:247-253` (`deliver_critical`) releases only the view slot on `Disconnected`/`Cancelled`. Only `SessionApi::close` calls `shell.session_gone`.
- Failure scenario:
  1. The user turns the grab on, and the server drops the session.
  2. The tab shows the Disconnected overlay. The overlay does not take focus, so the grab pump still has `focused = dead id` and `grabbing ∋ dead id`.
  3. The low-level hook stays installed and swallows every key while the window is in the foreground (Alt+Tab, Win, and Tab to reach the Reconnect button).
  4. The pump forwards those keys to `manager.send_input(dead)`, and the error is ignored.
  5. The UI shows "Keyboard grab: off" and the toggle is disabled. The only ways out are a mouse click elsewhere or Ctrl+Alt+Home, which the user is not told about.
- This breaks the spec rule "keys never forwarded to disconnected sessions". The hook path bypasses the C# `AcceptsInput` gate, and it does the same during `Reconnecting`.
- The test `SessionViewModelTests.cs:237 Disconnect_releases_the_grab` asserts only the UI flag, so it locks this bug in.
- Fix (Rust, single source of truth): in `FfiBusSink::deliver_critical`, call `shell.session_gone(session)` on `Disconnected | Cancelled`. Pass the `Arc<dyn PlatformShell>`, or a small "session ended" hook, into `FfiBusSink`. Then also clear `WindowsShell.focused`. Optionally, have the pump stop forwarding while the session is not `Connected`. Update the C# test to assert `setgrab … False` or `release-focus`.

### H2. Window deactivation does not release keys: Alt+Tab and the Win key leave modifiers stuck on the remote side
- Files: `SessionView.xaml.cs:238-253` sends `FocusLost` only from XAML `LostFocus`/`Unloaded`. `MainWindow.xaml.cs` has no `Activated` handler (grep: no `Activated`/`WindowActivationState` in the app).
- In WinUI 3 the focused element keeps focus, and gets no `LostFocus`, when the window is deactivated.
- Failure scenario with no grab (the default):
  1. Alt goes down; `PreviewKeyDown` forwards Alt-down.
  2. Tab switches to another app.
  3. Alt-up goes to the other app.
  4. The remote side keeps Alt held until some later key event.
  - The same happens with Win (Start menu) and with any key held while focus leaves the app (UAC, Ctrl+Esc).
- Rust's `KeyStateTracker`/`focus_lost` covers only the hook path.
- Fix: handle `MainWindow.Activated` with `Deactivated` → call `SendFocusLost` on the selected tab's view model. Add a VM-level `NotifyWindowDeactivated()` that sends `FocusLost` without giving up clipboard focus. Confirm in a live run.

## Medium

### M1. `prepare_view` can replace a bound view with an unbound one, so the picture goes black while the view model reports Attached
- File: `session_api.rs:251` reads `if slot.view().is_none() { slot.attach_view(shell.prepare_view(..)?) }`. The check runs before the slow part (`factory.prewarm()` creates the device), so it is check-then-act.
- The C# side can trigger it: `AttachAsync` #1 is in flight → Unloaded (`Detach`) → Loaded (`AttachAsync` #2) while #1 still runs (`SessionViewModel.cs:339-376` allows this on purpose, and the epoch check skips detaching).
- Failure sequence:
  1. Both calls pass the `is_none` check and block on the cold device.
  2. #2 finishes first: `attach_view(v2)`, then `BindPanel` binds v2.
  3. #1 then runs `attach_view(v1)`, which drops v2 from the slot. `PresenterView::drop` → finalize posts a panel clear.
  4. Frames now go into unbound v1. `IsAttached` stays true, so nothing re-binds until the tab is switched.
- The window is widest on the first tab, while the hardware device is created.
- Fix: in `ViewSlot`, make check-and-set atomic, for example `attach_view_if_absent(view) -> Arc<dyn ShellView>` under the `view` write lock, which drops the losing view. Keep the early `is_none` check as a fast path only.

### M2. Prompt dialogs can lose their session identity, and the credentials prompt has no host
- File: `PromptCoordinator.cs:170` resolves `SessionTitle` once, when `PromptRaised` is dispatched. `SessionRegistry` documents that events can overtake the `Open` result and buffers state events for that reason, but prompts are not buffered or re-resolved.
- `FfiPrompt.Credentials` (`prompt_types.rs:72-76`) has no endpoint. If a credentials prompt beats the `Open` continuation, the dialog shows "Sign in" with no "For:" line and no host.
- With two sessions connecting, the user cannot tell which server is asking for the password. Typing a password meant for host A into host B's prompt is the risk.
- Fix: resolve the title at show time (in `ShowOneAsync`, through `sessionTitle(vm.SessionId)` just before `_show`). Better, include the endpoint (`host:port`, protocol) in the credentials prompt and show it as app text.

### M3. Startup warnings from the platform layer are dropped
- File: `composition_root.rs:204` calls `build_platform(...)` before `init_process_logging` (`:207`).
- If `WindowsShell::new` or `WindowsPlatform::build` fails, `build_platform` silently falls back to `NullShell`: no presenter, every session draws nothing, and there is no reconnect-on-resume.
- The `warn!("Windows platform services unavailable")` and `warn!("clipboard bridge unavailable")` are emitted before any subscriber exists, so a release build leaves no trace. That is a fully degraded app with an empty log.
- Fix: start logging before `build_platform`. `set_default_replacer` only has to come before the stores open, and the settings load can use the std replacer, or it can be reordered so the replacer goes first, then logging. Alternatively, return the degrade as a start warning, like `settings_warning`.

## Low
- **L1. Reference cycle between C# and Rust:** `DispatcherUiThread` (`DispatcherUiThread.cs:62-75`) holds `ISessionApi`, which holds `Arc<CoreShared>`. `UiBridge.ui` (`ui_thread.rs:130`, a `OnceLock`, never cleared) holds the C# callback. Once `SetUiThread` is called, the documented "core finalized by the foreign GC closes sessions" no longer happens. In the app this does not matter (explicit `Shutdown`), but the exported contract is broken. Jobs posted after the queue is closed also stay in `jobs` forever. Fix: make `UiBridge.ui` a `Mutex<Option<_>>` and clear it in `CoreShared::shutdown`, or have the callback resolve the API lazily or through a weak reference.
- **L2. Stale focus field:** `WindowsShell::session_gone` (`windows_shell/mod.rs:245-250`) clears the bridge and pump focus but not `self.focused`, so the three focus states disagree. It is harmless today because the next `set_focused` overwrites it.
- **L3. Detached wheel input skips accumulation:** `translate_detached` (`windows_shell/view.rs:329`) passes raw sub-notch wheel deltas through. `ffi-api.md` says wheel input is accumulated to whole notches. Current C# never sends wheel input for a detached session, so this only affects the contract.
- **L4. Toolbar pointer input reaches the remote side:** `PointerMoved`/`PointerWheelChanged` are attached to the whole `UserControl` (`SessionView.xaml.cs:63-68`). Moves and wheel over the toolbar buttons are forwarded to the remote side (pointer under the toolbar). Attach them to `Panel`, or check `OriginalSource`.
- **L5. Unguarded focus calls:** `SetFocused`/`ReleaseFocus` in `SessionViewModel.cs:478,488` are not wrapped, unlike every other FFI call in the view model. A Rust panic would surface as `InternalException` in a `GotFocus` handler and crash the app. Wrap them like `Send`.
- **L6. Shutdown deadline not enforced for platform teardown:** `CoreShared::shutdown` (`composition_root.rs:65`) runs `platform.shutdown()` without checking the caller's deadline. It is bounded only by the per-view quiesce/join timeouts. Mention it in the doc or check the deadline.
- **L7. `SetFullscreen` is unused:** it is exported and documented, but no C# caller exists yet (no fullscreen UI in P05). This is acceptable because the spec lists it, but it is untested end to end.

## Edge cases checked and found OK
- **Deadlock risk:** `Detach` on the UI thread → `stop_render` signals stop first. A render thread waiting in `rebind_on_ui_thread` aborts within about 5 ms. The join is bounded. `UiBridge::run` drops its lock before running the job.
- **`UiThread.Post` after the window closes:** `TryEnqueue` returns false → the C# side throws → the generated catch-all maps it to `ListenerError` → Rust drops the job. A render-thread rebind waits at most 500 ms.
- **Tab close vs prepare in flight:** handled by the epoch plus `SafeDetach` on a late result. Rust `release` keeps an attached slot until `detach`. Ordering is right: `Close` calls Detach and then Close, so the slot is freed at once.
- **Detach while the session is ending:** `views.detach` frees the ended slot. `WrongThread` still releases the slot, and `PresenterView::drop` posts the clear.
- **Focus hand-off between tabs:** `release_focus` (compare-and-clear) handles Loaded-before-Unloaded ordering. The pump sends key-ups to the previous session on focus change.
- **Clipboard:** `SessionClipboard` removes its sink on drop (only if it is still the current one), and gating is by focused session. A background session gets no data.
- **Cursor:** every Hide is paired (pointer exit, phase change, render error, Unloaded), with one flag per view.
- **Prompts:** blocked trust prompts have no Accept. `Replace` needs the out-of-band checkbox, and the core checks the token. Secrets are cleared in `finally`. Only `Display` (labelled) server text is shown. `InstallCorruptedDialog` opens only the constant URL. `MessageKeys.Describe` shows only string-table text.
- **Shutdown order:** C# closes or detaches every view on the UI thread → `core.Shutdown` → `close_all_and_wait` → platform stages (adapter watch, views, hooks, clipboard). `block_in_place` runs on a multi-thread worker (`spawn_abort_on_drop`), so it is safe.
- **`atomic_file`:** the process-wide replacer is set before any store opens (`build_platform` precedes the stores). `ProfileStore::open` and `write_atomic` both use it.
- **Loopback feed:** fps is clamped to 240 and edges to 4096. `RequestRefresh` forces a full frame.

## Positive observations
- The two-step `PrepareView`/`BindPanel` split with a "read the pointer right before bind, 0 = skip" provider is a clean answer to UI-thread affinity.
- The input mapping lives in one place (Rust), and the doc table matches the code (letterbox press drop, release passthrough, `Ignored`).
- The `release_focus` compare-and-clear semantics.
- Prompt view models: there is no Accept command to bind, not just a disabled one.
- Tests cover the attach epoch races, stale tabs, reconnect re-attach, and the event-before-open replay.

## Recommended actions (priority order)
1. H1: release the grab and focus for terminal sessions in Rust (`deliver_critical` → `shell.session_gone`) and fix the test.
2. H2: on window deactivation, send `FocusLost` for the selected session, then verify live.
3. M1: atomic attach-if-absent in `ViewSlot`.
4. M2: resolve the prompt's session title at show time, and add the endpoint to the credentials prompt.
5. M3: start logging before `build_platform`, or report the degrade as a start warning.
6. L1–L5 as cleanup.

## Metrics
- Tests: Rust redesk-ffi 49/49 (`cargo test -p redesk-ffi --all-features`); C# 105/105 (`dotnet test … RedeskDiagnostics=true`). Both ran on the current working tree.
- Type coverage, test coverage, lint: not run, and no results were given.

## Unresolved questions
1. Does the core drain or drop queued `ControlMsg::Input` across an auto-reconnect? This decides whether H1's Reconnecting variant can deliver keys typed under the overlay to the new connection.
2. H2 depends on WinUI 3 not raising `LostFocus` on window deactivation. Please confirm in a live run.
3. The spec says "no accept path" for Changed/Downgrade, but the code adds a gated `Replace` (with token and out-of-band checkbox) for Downgrade too. Does the threat model approve that for Downgrade, or only for Changed?
