# Phase 09: RDP Advanced (G2b per track)

## Context Links
- [plan.md](./plan.md) (cut list, schedule)
- G2a results: `C:\Users\dev\workspace\redesk\plans\261127-1912-redesk-windows-client\reports\g2a-ironrdp-capability-results.md` (SW H.264 baseline, dependency tree) <!-- RT#3 -->
- [verification-addendum.md](./research/verification-addendum.md) (mstsgu deps; egfx-native = SW decode; rail crate present)
- [Remmina RE §5.1](../reports/rea-261127-1858-remmina-reverse-engineering.md) (Remmina has no RAIL: a differentiator if the stretch lands)
- [red-team adjudication](./reports/red-team-261127-1953-adjudication.md) rows 3, 5, 9, 10, 14, 15
- Phase 06 code (`C:\Users\dev\workspace\redesk\core\crates\redesk-rdp\src\`)

## Overview
- Priority: P1 (gateway, reconnect, H.264, audio, multimon) / P2 (file clipboard, drive) / stretch (RemoteApp/RAIL first, audio-in -> v1.1)
- Status: Pending
- **Entra ID + AVD removed from v1** (user decision, Validation Session 1): v1.1, no seam designed now (YAGNI). <!-- Updated: Validation Session 1 - Entra/AVD v1.1 -->
- Effort: ~10 eng-wk, rebalanced. <!-- RT#3 --> <!-- Updated: Validation Session 1 - rebalanced after Entra/AVD removal -->
  - **Track A** (E2): gateway W10-W11, reconnect + audio W12-W13, then file clipboard + drive W14-W15.
  - **Track B** (E3): HW H.264 + multimon W12-W15.
- **Every feature starts with its own G2b check** (1-2 days, appended to the G2a results file). PASS -> build; gap -> upstream PR or cut list. Each merged feature ships as an unsigned 0.x preview. <!-- RT#3 RT#2 -->
- Cut-list items here: **1 drive redirection, 2 file clipboard** (built last, cut first); **7 multimon fullscreen protected** (multimon protocol + MonitorViews built early in track B). <!-- RT#4 --> <!-- Updated: Validation Session 1 - new cut order -->
- **Stretch track RAIL** (first stretch priority, before SFTP): only from unused buffer and after cut-list items are safe; own G2b. <!-- Updated: Validation Session 1 - RAIL stretch track -->

## Key Insights
- H.264: IronRDP egfx-native is **software** MFT decode + CPU NV12->RGBA (verified). G2a gave the SW baseline. HW decode is redesk-owned budgeted work (~1.5 wk, track B): MF decoder with `IMFDXGIDeviceManager` on the presenter's shared device -> NV12 D3D11 texture -> `ID3D11VideoProcessor` NV12->BGRA -> canvas. SW stays as fallback. Out-of-process decoder rejected for v1 (residual risk in threat model). <!-- RT#14 -->
- Decode never runs on Tokio workers (dedicated decode thread per session). <!-- RT#14 -->
- Gating #3 = H.264 1080p60 CPU on the HW path, <= 15% total on the x64 team laptops (`perf-reference-hardware.md`). Arm64 gated only if a team laptop is arm64. <!-- RT#14 --> <!-- Updated: Validation Session 1 - perf HW -->
- Windows 11 N editions: runtime MF probe + delay-load. No MF -> AVC not advertised. <!-- Updated: Validation Session 1 - Win11 only -->
- Gateway trust is two-pass: <!-- RT#9 -->
  1. TLS probe that captures the cert, then close.
  2. Async decision (pin -> chain -> first-connect).
  3. Real connect with a pinned-only verifier.
  mstsgu's default `connect` is banned via clippy `disallowed-methods`. No gateway creds before the decision.
- Imported gateways (.rdp): never "same-as-session" credentials (separate prompt, host-bound key). <!-- RT#5 -->
- Clipboard files: default OFF; FILEDESCRIPTOR names sanitized (separators, `..`, CON/NUL/COM1, ADS `:`, trailing dots/spaces, control chars, length) + fuzzed; each `IStream` bound to a channel epoch, fails fast on reconnect/close; focus-only (P05). <!-- RT#10 -->
- Drive redirection: handle-relative opens (`NtCreateFile` + `RootDirectory`, reject reparse points), IRP/FSCTL allowlist, read-only guard. <!-- RT#10 -->
- Auto-reconnect: ARC cookie (`Secret<T>`), rebuild transport (tunnel/gateway), SystemEvents triggers, jittered backoff. <!-- RT#15 RT#7 -->
- Multimon: presenter multi-view source rects; DisplayChanged -> re-layout. <!-- RT#15 -->
- **RAIL windowing on Windows** (stretch): <!-- Updated: Validation Session 1 - RAIL stretch coverage -->
  - Each remote app window = a lightweight **Win32 top-level window** in platform-windows (no XAML per window), with its own composition swapchain showing that window's source rect from the session canvas. This reuses the multimon multi-view mechanism.
  - Taskbar: `WS_EX_APPWINDOW` for windows the server marks as taskbar-visible, `WS_EX_TOOLWINDOW` for tool/popup windows. Remote title (sanitized, labeled as remote) + remote icon via `WM_SETICON`. Per-app grouping via `SHGetPropertyStoreForWindow` + `PKEY_AppUserModel_ID` = `redesk.remoteapp.{profile}.{exe}`.
  - Sync:
    - move/size via local move-size PDUs;
    - min/max/restore/close via syscommand PDUs;
    - activation + z-order via activate PDUs;
    - visibility region via window rects (`SetWindowRgn` or DComp clip);
    - per-monitor DPI.
  - Abuse limits: window count cap (64), icon size cap, title length cap. A malicious server can't flood the taskbar.

## Requirements
Functional
- Gateway: settings {host, port 443, transport per mstsgu, credentials same-as-session (manual profiles only) | separate, bypass local}; two-pass trust; error mapping. <!-- RT#9 RT#5 -->
- Auto-reconnect: core policy; overlays; works with tunnel + gateway; no retry on logoff/admin/auth/trust/downgrade.
- Audio out: rdpsnd via cpal; local (default) | remote | off; default-device follow.
- H.264: AVC420 + AVC444; HW path with SW fallback; 3 decode failures in 60 s -> disable AVC + auto reconnect + `CodecFallback` event. <!-- RT#14 -->
- Multimon (protected): use-all | selected | single; `rdp_api.list_monitors()`, `MonitorViews` API for P10; re-layout on DisplayChanged.
- File clipboard (cut 2): both directions, default OFF, sanitized names, epoch-bound streams, 1 GB warning. <!-- RT#10 -->
- Drive redirection (cut 1): {folder, share name, read_only default true}; default none; handle-relative + allowlist. <!-- RT#10 -->
- Stretch RAIL: profile "RemoteApp program" + args + working dir; launch, seamless windows, taskbar entries/icons/grouping, window management sync, abuse caps. <!-- Updated: Validation Session 1 - RAIL stretch -->
Non-functional
- **Gating #3**: H.264 1080p60 HW path <= 15% total CPU on x64 team laptops. <!-- RT#14 -->
- Observational: decode ms/frame, reconnect-to-interactive (<= 5 s p50), file clipboard 2 GB memory delta (< 100 MB), 3-monitor mixed-DPI correctness, RAIL window create latency. <!-- RT#14 -->

## Architecture
```
Track A (E2)
  transport: TCP | SSH tunnel | Gateway: probe TLS -> decide -> pinned-only connect (mstsgu) -> RDP
  auth: NLA creds (host-bound)
  reconnect: DisconnectReason(retryable) | SystemEvents(Resume/NetworkChanged) -> ReconnectPolicy(jitter) -> rebuild -> ARC
  audio: rdpsnd -> cpal
  cliprdr files <-> platform rdp\file_clipboard.rs (STA owner, agile IStream bound to channel epoch, name sanitizer)
  rdpdr -> platform rdp\drive_backend.rs (handle-relative NtCreateFile, IRP/FSCTL allowlist, read-only)
Track B (E3)
  egfx -> decode thread -> HW: MF + DXGI device manager -> NV12 tex -> VideoProcessor -> BGRA canvas | SW fallback
  monitors -> ClientMonitorData ; presenter multi-view ; DisplayChanged -> re-layout
Stretch RAIL
  rail channel (ironrdp-rail) -> redesk-rdp rail.rs (window/icon/z-order model, caps)
    -> platform rail\window_host.rs: Win32 top-level HWND per remote window + composition swapchain (source rect of canvas)
    -> taskbar (APPWINDOW/TOOLWINDOW, WM_SETICON, AppUserModelID grouping) ; local input -> session ; local move/size/syscmd -> PDUs
```

## Related Code Files
Create (`C:\Users\dev\workspace\redesk\core\crates\redesk-rdp\src\`): `gateway.rs, gateway_trust.rs` <!-- RT#9 -->, `auto_reconnect.rs, audio.rs, h264.rs, multimon.rs, file_clipboard.rs, file_name_sanitizer.rs` <!-- RT#10 -->, `drive_redirection.rs`; stretch `rail.rs, rail_limits.rs` <!-- Updated: Validation Session 1 - Entra/AVD files removed; RAIL -->
Modify: `C:\Users\dev\workspace\redesk\core\crates\redesk-rdp\src\{connector.rs, config_mapping.rs, active_session.rs, clipboard.rs, dynres.rs, lib.rs}`, `Cargo.toml`; `C:\Users\dev\workspace\redesk\core\crates\redesk-rdp\clippy.toml` (disallowed-methods: mstsgu default connect) <!-- RT#9 -->
Modify: `C:\Users\dev\workspace\redesk\core\crates\redesk-core\src\profile\rdp_settings.rs` (+ RemoteApp fields for stretch)
Create (`C:\Users\dev\workspace\redesk\core\crates\platform-windows\src\rdp\`): `h264_hw_decoder.rs, video_processor.rs, mf_probe.rs` <!-- RT#14 -->, `drive_backend.rs, drive_irp_allowlist.rs, file_clipboard.rs, clip_stream_epoch.rs` <!-- RT#10 -->
Create stretch (`C:\Users\dev\workspace\redesk\core\crates\platform-windows\src\rail\`): `mod.rs, window_host.rs, taskbar.rs (AppUserModelID, icons), window_sync.rs, rail_input.rs` <!-- Updated: Validation Session 1 - RAIL windowing -->
Modify: `C:\Users\dev\workspace\redesk\core\crates\platform-windows\src\rdp\{mod.rs, cliprdr_backend.rs}`, `C:\Users\dev\workspace\redesk\core\crates\platform-windows\src\presenter\{view_binding.rs, frame_sink_impl.rs}` (multi-view, NV12 input; HWND views for RAIL)
Create/modify: `C:\Users\dev\workspace\redesk\core\crates\redesk-ffi\src\rdp_api.rs` (monitors; stretch: RAIL session status) <!-- Updated: Validation Session 1 - no TokenProvider/sign_rds_assertion -->
Create stretch (C#): `C:\Users\dev\workspace\redesk\apps\windows\src\Redesk.App\Views\RemoteAppSessionPanel.xaml(.cs)` (running remote apps list + disconnect, shown in manager)
Create fuzz: `C:\Users\dev\workspace\redesk\core\crates\redesk-rdp\fuzz\fuzz_targets\{file_descriptor_names.rs, rail_window_orders.rs}` <!-- RT#10 --> <!-- Updated: Validation Session 1 - AVD fuzz removed, RAIL added -->
Create tests: `C:\Users\dev\workspace\redesk\core\crates\redesk-rdp\tests\{gateway_lab.rs, gateway_trust_two_pass.rs, reconnect_integration.rs, multimon_lab.rs, h264_lab.rs, file_clipboard_lab.rs, rail_lab.rs}`, `C:\Users\dev\workspace\redesk\core\crates\platform-windows\tests\{mf_probe.rs, drive_backend_confinement.rs, clip_stream_epoch.rs, rail_window_host.rs}`
Create docs: `C:\Users\dev\workspace\redesk\docs\how-to\rdp-release-test-matrix.md` (Win11 client only)
Modify docs: `C:\Users\dev\workspace\redesk\docs\explanation\rdp-session.md`, `docs\explanation\threat-model.md` (OOP decoder residual risk), `docs\project\roadmap.md` (Entra/AVD v1.1) <!-- Updated: Validation Session 1 - roadmap note -->

## Implementation Steps
Track A (E2)
1. W10-W11: G2b gateway -> two-pass trust, pinned-only connect, clippy ban, separate/host-bound gateway creds; lab RDG test. <!-- RT#9 -->
2. W12-W13: G2b reconnect -> auto-reconnect (ARC secret, rebuild, SystemEvents, jitter); G2b audio -> rdpsnd/cpal. <!-- RT#15 -->
3. W14-W15: G2b file clipboard (cut 2) -> default OFF, sanitizer + fuzz, epoch-bound agile IStream, 2 GB test; G2b drive (cut 1) -> handle-relative, IRP/FSCTL allowlist, read-only, confinement suite. Built last so they can be cut. <!-- RT#10 --> <!-- Updated: Validation Session 1 - cut order + rebalanced -->
Track B (E3)
4. W12-W13: G2b HW H.264 -> MF probe + delay-load, HW decoder + VideoProcessor, SW fallback, decode thread, gating #3 on team laptops. <!-- RT#14 -->
5. W13-W15: G2b multimon (protected) -> selection, ClientMonitorData, multi-view, input mapping, DisplayChanged; `MonitorViews` API to P10 by W14. <!-- Updated: Validation Session 1 - multimon protected -->
Stretch (buffer only, after cut-list items safe)
6. RAIL: G2b-RAIL (exec, window/icon orders, sysparams, syscommand, local move-size on WS2025 RDSH) -> window model + caps -> Win32 window host + per-window swapchain -> taskbar (APPWINDOW, icons, AppUserModelID) -> sync (move/size/min/max/close/activate/z-order) -> input -> RemoteAppSessionPanel. ~3 wk. <!-- Updated: Validation Session 1 - RAIL stretch -->
7. Release test matrix doc (Win11 client x lab servers); full lab run; 0.x previews per merged feature. <!-- RT#2 -->

## Todo List
- [ ] G2b + gateway (two-pass trust, pinned-only, separate creds)
- [ ] G2b + auto-reconnect (SystemEvents, jitter, ARC secret)
- [ ] G2b + audio out
- [ ] G2b + HW H.264 + SW fallback + gating #3
- [ ] G2b + multimon + MonitorViews API (protected)
- [ ] G2b + file clipboard (cut 2: default OFF, sanitizer, epochs)
- [ ] G2b + drive redirection (cut 1: handle-relative, allowlist)
- [ ] (stretch 1) G2b-RAIL + seamless windows + taskbar entries
- [ ] release test matrix run; 0.x increments published
- [ ] roadmap: Entra/AVD v1.1 recorded <!-- Updated: Validation Session 1 -->

## Success Criteria
- Each feature: G2b record + PASS on lab matrix, or cut-list entry recorded with v1.1 target.
- Gating #3: HW H.264 1080p60 <= 15% CPU on x64 team laptops; Win11 N VM connects with AVC off.
- Gateway: no gateway auth before decision (packet log); swapped gateway cert -> TrustBlocked. <!-- RT#9 -->
- Reconnect: 10 forced drops (direct, tunnel, gateway) + sleep/resume -> 10 resumes without credential prompt.
- File clipboard: malicious names fixture sanitized; reconnect mid-transfer -> outstanding streams E_FAIL; fuzz clean. <!-- RT#10 -->
- Drive: 100% escape attempts denied (`..`, `\\?\`, ADS, junction, symlink, 8.3, hard link, reparse FSCTL); read-only rejects writes. <!-- RT#10 -->
- RAIL (if built): Notepad + Calculator RemoteApps from WS2025 RDSH show as separate taskbar buttons with remote icon/title, grouped per app; move/resize/minimize/maximize/close/Alt+Tab behave; 3-monitor placement correct; server creating 1,000 windows -> capped at 64, no crash. <!-- Updated: Validation Session 1 - RAIL criteria -->

## Risk Assessment
| Risk | L | I | Mitigation |
|---|---|---|---|
| HW decode integration > 1.5 wk | M | M | SW fallback ships; HW to 0.x/v1.1; gating #3 re-baselined with user <!-- RT#14 --> |
| mstsgu lacks pinned-verifier hook | M | H | Upstream PR; gateway behind toggle, release blocked until fixed <!-- RT#9 --> |
| MF HW decoder driver bugs | M | M | SW fallback; AVC toggle; fallback-on-errors rule |
| OLE/IStream threading deadlocks | M | H | STA owner; agile IStream; epoch fail-fast; 30 s chunk timeout <!-- RT#10 --> |
| Native MF decoder parses attacker H.264 in-process | M | H | Accepted residual risk v1; OS-patched MF; AVC toggle <!-- RT#14 --> |
| RAIL window sync edge cases (modal dialogs, owner chains, DPI) | H | M | Stretch only; ship if lab matrix passes, else v1.1 <!-- Updated: Validation Session 1 --> |
| Track A W14-W15 overrun (file clip + drive) | M | L | These are cut 1-2: cut instead of slipping v1.0 <!-- Updated: Validation Session 1 --> |

## Security Considerations
- ARC cookie memory-only, `Secret<T>`, redacted. <!-- RT#7 -->
- Gateway: no creds before trust decision; imported gateways never reuse session creds. <!-- RT#9 RT#5 -->
- File clipboard default OFF; names sanitized; streams epoch-bound. Drive default none, read-only, handle-relative, allowlist. <!-- RT#10 -->
- RAIL: remote titles sanitized + labeled remote, icon/window caps, WndProcs under `panic_guard`; imported `remoteapplicationprogram` stays OFF until reviewed (P10). <!-- Updated: Validation Session 1 - RAIL security -->
- HTTP client usage limited to allowlisted crates (no AVD module in v1). <!-- Updated: Validation Session 1 -->
- Rollback: per-feature profile toggles + global kill-switch defaults in `settings.toml`.

## Next Steps
- `MonitorViews` (W14) unblocks P10 multimon fullscreen. Completion -> P12B. v1.1 backlog: Entra ID, AVD, audio-in, RAIL if not landed. <!-- Updated: Validation Session 1 -->

## Carry-over notes (2026-12-01, from P05)
- **Multimon / per-monitor adapter selection on hybrid GPUs**: P05 uses one shared D3D device per adapter. Hybrid laptops need per-monitor adapter choice. Design in G2b multimon check.
- **Clipboard**: `on_local_change` ready for file-clipboard work. Keep STA thread rule (P06 note).
