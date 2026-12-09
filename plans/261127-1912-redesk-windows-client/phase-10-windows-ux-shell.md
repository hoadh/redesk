# Phase 10: Windows UX Shell

## Context Links
- [plan.md](./plan.md)
- [researcher-02 §8 UX/a11y, §5 importers](./research/researcher-02-windows-ui-ffi-packaging.md)
- [Remmina RE §3, §9](../reports/rea-261127-1858-remmina-reverse-engineering.md) (tabs, fullscreen toolbar, kbd grab, declarative editor; keep/improve list)
- FFI API `C:\Users\dev\workspace\redesk\docs\reference\ffi-api.md`; phase 05 SessionView/PromptDialog; phase 09 MonitorViews API
- [red-team adjudication](./reports/red-team-261127-1953-adjudication.md) rows 2, 3, 4, 5, 15

## Overview
- Priority: P1
- Status: Pending
- Effort: ~7 wk, E1. **Thin slice W10-W11** (for v0.1 preview): manager list + search, quick connect, basic descriptor editor, tabs (no tear-off), reconnect/disconnect overlays, single-instance, prompt queue, .rdp import with review. **Rest W12-W15 (E1)**: fullscreen + toolbar, multimon fullscreen (waits 09 MonitorViews), settings, a11y completion, theme/local state, then tear-off. Offloaded: trust page (E2, W12-W13), .remmina import (E3, W14-W15). Parallel with 09. <!-- RT#2 RT#3 --> <!-- Updated: Validation Session 1 - rebalanced schedule (rest W12-W15) -->
- Cut-list items here: 3 tab tear-off, 4 .remmina import (built last, cut early), 7 multimon fullscreen (**protected**: built first in the rest window, cut last). <!-- RT#4 --> <!-- Updated: Validation Session 1 - new cut order -->
- RemoteApp (RAIL) stretch: profile field "RemoteApp program" comes from descriptors (no extra C#). Seamless windowing lives in P09's RAIL stretch track. <!-- Updated: Validation Session 1 - RAIL stretch coverage -->
- The product UI: connection manager, quick connect, descriptor-driven profile editor, tabs + tear-off, fullscreen + floating toolbar, multimon fullscreen windows, settings, trust store management, .rdp/.remmina importers, accessibility (UIA/Narrator/keyboard/high contrast), dark mode/Mica, keyboard-grab UX.

## Key Insights
- Editor renders `SettingDescriptor`s from core (Basic/Advanced groups). A new protocol field needs zero C# changes. DRY. A per-protocol XAML **escape hatch** (custom section control keyed by protocol) is allowed where generic controls hurt UX (e.g., RDP monitor picker). <!-- RT#3 (SC-7 partial) -->
- **Single instance**: named mutex `Local\redesk-{user-sid}` + activation redirect (2nd launch forwards args to primary via named pipe/AppInstance redirect, then exits). Prevents two processes clobbering profiles/trust files and double LL hooks. <!-- RT#15 -->
- **Global prompt queue** in C#: at most one modal ContentDialog at a time (WinUI throws on concurrent dialogs). Prompts for the focused tab go to a modal queue. Prompts for background tabs render **inline** in that tab (badge on the tab header) and never steal focus. <!-- RT#15 -->
- Session window moves (tab tear-off, fullscreen, multimon) = new SwapChainPanel + presenter detach/attach (phase 02/05). XAML elements are never reparented across windows.
- Trust management page is the only path to resolve a Changed cert/host key (user decision). It must be easy to find: the blocked dialog deep-links to it.
- .rdp files saved by mstsc are often UTF-16LE with BOM. Detect BOM/encoding before `ironrdp-rdpfile`. `password 51:b:` (DPAPI blob tied to another user/machine) is never imported.
- Imports are **untrusted until reviewed** (phishing vector: attacker .rdp pointing at a CA-valid attacker host/gateway). Imported as OFF regardless of file values: gateway, alternate shell, RemoteApp program, all redirections (drives, clipboard, printers, devices). Each is shown in the review with the file's value and can be enabled explicitly. Imported gateways never get "same-as-session" credentials. Imported profiles carry an `imported_unreviewed` flag until the user opens and saves them in the editor, and the first connection triggers the first-connect confirm (P04/P06). <!-- RT#5 -->
- .remmina: INI `[remmina]`. Import RDP/VNC/SSH only; others listed as skipped. Password values (encrypted or `.` keyring marker) are skipped (user decision). Interop is from the file format only. No Remmina code.
- Accessibility of a pixel canvas: SessionView exposes name/state + live-region announcements. Terminal gets a TextPattern-subset peer fed by `terminal_api` snapshot (on demand, not per frame).
- Keyboard grab policy: default "fullscreen only" (mstsc-like); options always/never; release hotkey shown in toolbar tooltip + first-fullscreen teaching tip.
- Startup budget: no core work on the UI thread. Profile list loads async; first paint <= 2 s cold.

## Requirements
Functional
- Connection manager: grouped tree (group path), search (name/host/user/tag), recent list, double-click/Enter connect, context menu (connect, edit, duplicate, delete w/ secret cascade confirm, connect via...); quick connect bar (`[proto://]host[:port]`, protocol dropdown).
- Profile editor: descriptor-driven controls (Text, Int, Bool, Enum, Path picker, Secret w/ "remember" toggle), validation messages from core, SSH tunnel selector (SSH profiles), unsaved-changes guard.
- Single-instance + activation redirect; global prompt queue (modal for focused tab, inline for background tabs). <!-- RT#15 -->
- Tabs: TabView, per-tab status icon + pending-prompt badge, close = disconnect confirm (setting), tear-off to new window (cut-list 3), Ctrl+Tab nav; <!-- RT#15 RT#4 --> <!-- Updated: Validation Session 1 - cut order --> tab context: reconnect, fullscreen, send Ctrl+Alt+Del, scaling mode, grab toggle, clipboard toggle (session-only).
- Fullscreen: AppWindow FullScreen on current monitor; floating toolbar (auto-hide, pin; title, minimize, exit fullscreen, disconnect, Ctrl+Alt+Del, scaling, grab), release hotkey; multimon fullscreen: one borderless window per selected monitor bound to MonitorViews.
- Settings: appearance (system/light/dark), input (grab policy, release hotkey), sessions (default scaling, reconnect attempts, confirm on close), terminal defaults, security (Trust page, "remove all saved passwords"), privacy (update check toggle, wired in 12), logs (level, open folder), about (version, licenses page reads THIRD-PARTY-NOTICES from 12).
- Trust page: TLS pins + redesk known_hosts list (host, port, type, SHA-256, first seen), remove with confirm; read-only view of `~/.ssh/known_hosts` matches.
- Import wizard: pick files -> parse in core -> review table (name, protocol, host, warnings, risky settings forced OFF with per-item enable) -> select -> import as `imported_unreviewed` -> report. .remmina import = cut-list 4. <!-- RT#5 RT#4 --> <!-- Updated: Validation Session 1 - cut order -->
- Reconnecting/Disconnected overlays (reason text, Reconnect button when retryable).
- A11y: AutomationPeers (SessionView, Terminal), full keyboard operation, access keys, visible focus, high contrast, 200% text scale, Narrator announcements for state changes.
- Window/tab state persisted in `state.toml` (local).
- Strings in `.resw` (en-US only v1, localization-ready).
Non-functional
- Observational (not gating): cold start -> interactive manager <= 2 s reference x64; 1,000 profiles list scroll 60 fps. <!-- RT#14 -->
- App idle (no sessions) working set <= 180 MB.
- Accessibility Insights FastPass: 0 failures on all pages/dialogs.

## Architecture
```
Program/App startup: SingleInstanceService (mutex + redirect) -> CoreHost <!-- RT#15 -->
PromptQueueService: modal queue (focused tab) | inline host per SessionTab (background) <!-- RT#15 -->
MainWindow (TabView host)
  ConnectionManagerPage (VM: ConnectionManagerViewModel <- ProfileApi events)
  SessionTab -> SessionView (phase 05) [+ overlays]
FullscreenWindow (AppWindow FullScreen) -> SessionView + FullscreenToolbar
MultiMonitorFullscreenHost -> N x FullscreenWindow(view = MonitorViews[i])
ProfileEditorPage -> SettingFieldTemplateSelector (descriptor kind -> DataTemplate)
SettingsPage, TrustStorePage, ImportWizardDialog
WindowingService (tear-off, fullscreen, monitor placement), ThemeService, NavigationService
Rust: redesk-core import\ (rdp_file.rs, remmina_file.rs, import_report.rs) -> redesk-ffi import_api.rs
```
MVVM via CommunityToolkit.Mvvm (source generators). ViewModels unit-tested without UI.

## Related Code Files
Create (C#, `C:\Users\dev\workspace\redesk\apps\windows\src\Redesk.App\`):
- `Views\{ConnectionManagerPage, ProfileEditorPage, SettingsPage, TrustStorePage, ImportWizardDialog, FullscreenWindow, AboutPage}.xaml(.cs)`
- `ViewModels\{ConnectionManagerViewModel, ProfileEditorViewModel, SettingFieldViewModel, SettingsViewModel, TrustStoreViewModel, ImportWizardViewModel, SessionTabViewModel}.cs`
- `Controls\{FullscreenToolbar.xaml(.cs), SessionOverlay.xaml(.cs), SettingFieldTemplateSelector.cs, SessionAutomationPeer.cs, TerminalAutomationPeer.cs}`
- `Services\{WindowingService, MultiMonitorFullscreenHost, ThemeService, NavigationService, LocalStateService, SingleInstanceService, PromptQueueService}.cs` <!-- RT#15 -->
- `Controls\{InlinePromptHost.xaml(.cs), ProtocolSectionHost.cs}` (inline background prompts; per-protocol escape hatch) <!-- RT#15 RT#3 -->
- `Strings\en-US\Resources.resw`
Modify: `C:\Users\dev\workspace\redesk\apps\windows\src\Redesk.App\{MainWindow.xaml(.cs), App.xaml(.cs)}`, `Controls\SessionView.xaml(.cs)` (05 complete; overlays/peer hookup)
Delete: `C:\Users\dev\workspace\redesk\apps\windows\src\Redesk.App\Views\DevQuickConnectPage.xaml(.cs)` (replaced by quick connect bar)
Create (Rust): `C:\Users\dev\workspace\redesk\core\crates\redesk-core\src\import\{mod.rs, rdp_file.rs, remmina_file.rs, text_encoding.rs, import_report.rs}`, `C:\Users\dev\workspace\redesk\core\crates\redesk-core\tests\importers.rs` + `tests\fixtures\import\*.rdp|*.remmina`
Create fuzz: `C:\Users\dev\workspace\redesk\core\crates\redesk-core\fuzz\{Cargo.toml, fuzz_targets\{rdp_file.rs, remmina_file.rs, profile_toml.rs}}`
Create: `C:\Users\dev\workspace\redesk\core\crates\redesk-ffi\src\import_api.rs`; Modify: `C:\Users\dev\workspace\redesk\core\crates\redesk-core\src\lib.rs` (`mod import`) <!-- RT#3 -->
Create tests: `C:\Users\dev\workspace\redesk\apps\windows\tests\Redesk.App.Tests\{ConnectionManagerViewModelTests, ProfileEditorViewModelTests, ImportWizardViewModelTests, TrustStoreViewModelTests}.cs`, `C:\Users\dev\workspace\redesk\apps\windows\tests\Redesk.UiTests\{Redesk.UiTests.csproj, ManagerFlowsTests.cs, AccessibilityScanTests.cs, SshE2eTests.cs}`
Create: `C:\Users\dev\workspace\redesk\tools\ci\setup.d\30-windows-openssh-server.ps1` (Windows OpenSSH server for UI e2e)
Create docs: `C:\Users\dev\workspace\redesk\docs\reference\design-guidelines.md`, `C:\Users\dev\workspace\redesk\docs\how-to\import-connections.md`, `C:\Users\dev\workspace\redesk\docs\how-to\accessibility-test-script.md`

## Implementation Steps
1. Importers (Rust): encoding detection (UTF-16LE/BE BOM, UTF-8), .rdp mapping (full address, username, domain, screen mode, desktop size, use multimon, gateway*, redirect* -> flagged), .remmina mapping (protocol, name, server, username, domain, group, resolution, ssh_tunnel_* -> creates/links SSH profile, sharefolder -> flagged); skip passwords; gateway/alternate shell/RemoteApp/redirections forced OFF + listed; `imported_unreviewed` flag; ImportReport with warnings; fuzz targets. (.rdp in thin slice; .remmina in rest.) <!-- RT#5 RT#2 -->
2. NavigationService + MainWindow shell (Mica, title bar, TabView).
3. ConnectionManager + quick connect + search + groups + recent.
4. ProfileEditor descriptor-driven + validation + secret handling + tunnel selector.
5. Session tabs + overlays + tab context actions (thin slice); SingleInstanceService + PromptQueueService + InlinePromptHost (thin slice); tear-off (rest, last, cut-list 3). <!-- RT#2 RT#15 RT#4 --> <!-- Updated: Validation Session 1 - cut order -->
6. Fullscreen window + toolbar + grab UX + release hotkey teaching tip.
7. Multimon fullscreen host (after 09 MonitorViews API).
8. Settings + Trust page + About/licenses.
9. Import wizard UI + review/flags.
10. A11y: peers, live regions, keyboard map, high contrast audit, text scaling, Narrator script.
11. Theme service (system/light/dark), letterbox color sync to presenter.
12. Local state persistence (window/tab layout).
13. Tests: VM unit tests; FlaUI UI tests (create/edit/delete/import, keyboard-only navigation); axe-windows scan per page; SSH e2e on the self-hosted Win11 runner (Windows OpenSSH server, terminal snapshot contains echoed text); RDP e2e via UI from the Win11 runner to lab servers. All UI/e2e tests run on Win11 only. <!-- Updated: Validation Session 1 - Win11-only test matrix -->
14. Perf: cold start + list perf + idle working set measurement.

## Todo List
- [ ] THIN SLICE (W10-W11): manager + quick connect + basic editor + tabs + overlays + single-instance + prompt queue + .rdp import w/ review -> v0.1 <!-- RT#2 -->
- [ ] importers + fixtures + fuzz (risky settings forced OFF, unreviewed flag) <!-- RT#5 -->
- [ ] shell/navigation/Mica/TabView
- [ ] connection manager + quick connect
- [ ] descriptor-driven profile editor
- [ ] tabs, overlays, tear-off
- [ ] fullscreen + toolbar + grab UX
- [ ] multimon fullscreen (after 09 API)
- [ ] settings + trust page + about
- [ ] import wizard
- [ ] accessibility (peers, keyboard, HC, Narrator)
- [ ] theme + local state
- [ ] VM tests, FlaUI tests, axe scan, SSH e2e
- [ ] perf numbers; docs

## Success Criteria
- FlaUI suite green on the self-hosted Win11 runner <!-- Updated: Validation Session 1 - Win11 runner -->: profile CRUD, import 20 fixture files with expected report, keyboard-only connect flow.
- axe-windows: 0 violations all pages/dialogs; manual Narrator script pass (connect, state announcements, terminal reading).
- Changed-trust flow e2e: blocked dialog -> deep link -> remove entry -> reconnect -> Unknown prompt (UI test with SSH key rotation).
- Import: `password 51` never imported (test); fixture with `gatewayhostname`, `alternate shell`, `remoteapplicationprogram`, `drivestoredirect:s:*`, `redirectclipboard:i:1` -> all OFF after import, profile flagged unreviewed, first connect shows first-connect confirm (test). <!-- RT#5 -->
- Second app launch -> args forwarded to primary, second process exits; no double hook (test). Two sessions raising prompts simultaneously -> one modal + one inline badge, no ContentDialog exception (test). <!-- RT#15 -->
- v0.1 thin slice usable end-to-end for RDP/VNC/SSH by preview testers (manual script). <!-- RT#2 -->
- Cold start, idle working set, 1,000-profile list smoothness measured and recorded (observational). <!-- RT#14 -->
- Fuzz: importer targets nightly clean.

## Risk Assessment
| Risk | L | I | Mitigation |
|---|---|---|---|
| TabView content unload/reload churn with swapchains | M | M | Presenter detach/attach proven; keep session alive off-tree |
| Fullscreen focus/grab edge cases (Alt+Tab out, UAC prompts, lock screen) | H | M | FocusLost key release; grab only when foreground; test matrix |
| WinUI 3 a11y gaps for custom peers | M | M | Minimal TextPattern subset; Accessibility Insights early |
| Descriptor-driven editor too generic for UX polish | M | L | Allow per-field hints (placeholder, group, order) in descriptors, still no per-protocol C# |
| UI test flakiness on CI | M | M | FlaUI waits on UIA conditions, no sleeps; retries forbidden for assertions |

## Security Considerations
- Delete profile cascades vault secrets (test asserts CredMan entries removed).
- Import never imports passwords; gateway/alternate shell/RemoteApp/all redirections forced OFF until reviewed; imported gateways never reuse session creds; import files size-capped (1 MB) + fuzzed. <!-- RT#5 -->
- Single instance prevents concurrent writers to trust/profile files. <!-- RT#15 -->
- Trust removal requires confirm dialog showing fingerprint; no bulk "trust all".
- Terminal/session titles from remote sanitized before display.
- Rollback: UI pages are additive; DevQuickConnect removal last (after manager parity).

## Next Steps
- Thin slice + P12A -> **v0.1 preview**. Rest feeds P12B (update consent/toggle in Settings/privacy). Stretch from unused buffer only: RAIL first (P09), then SFTP (08, cut-list 6). <!-- RT#2 RT#4 --> <!-- Updated: Validation Session 1 - stretch order -->

## Carry-over notes (2026-12-01, from P04)
- **ZWJ/ZWNJ** rejected in profile text (`profile/validation.rs`). Needs allow-list for Persian/Indic names.
- **TrustStore has no `list()`**. Trusted-hosts page needs an additive change.
- **.rdp import**: `ironrdp-rdpfile` takes `&str`. Decode UTF-16LE + strip BOM first (see P06 notes).

## Carry-over notes (2026-12-01, from P05)
- **Fullscreen toggle UI**: `SetFullscreen` exists in core, no UI caller. Build toggle here.
- **Remote cursor**: WinUI `ProtectedCursor` cannot hide cursor. Use software overlay + `ShowCursor` (`Interop/LocalCursor.cs`). Keep.
- **Multimon fullscreen**: waits P09 multimon API (cut list item 7, protected).

## Carry-over notes (2026-12-02, from P07)
- **VNC profile editor**: fields for preset, auth, allow_unencrypted, shared, dynamic_resize (FFI already carries them) + warning badge when unencrypted.
- **Scale mode UI** (from P07 macOS pass, 2026-12-10): users read Fit letterbox bars as a bug when the server cannot resize (macOS). Expose Fit / Actual size (pan) in the session toolbar or profile; consider a fill (stretch) option.
- **Session toolbar overlap** (same pass): the Ctrl+Alt+Del and grab buttons float over the remote desktop and hide the macOS menu-bar clock. Auto-hide them or move them out of the canvas.
- **Disconnect text**: `disconnect.vnc.*` keys (unencrypted_refused, anon_tls_unsupported, auth_stripped, plain_refused) already have UI text in `MessageKeys.cs`. Keep them in any localization pass.
- **Tunnel hint**: policy messages suggest an SSH tunnel; one-click "use SSH tunnel" action still open.
