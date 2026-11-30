# Research: Windows UI Shell, Rust FFI, Rendering, Input, Secrets, Packaging, CI

Date: 2026-11-27. Scope: items 1-7 of brief. Protocol libs excluded (other researcher).

Legend: **[V]** verified via search this session. **[K]** from prior knowledge, NOT verified in 2026 — treat as hypothesis, check in spike.
Search budget: 5 web searches. Items 3, 4, 6, 7 mostly [K].

## TOC
1. Executive summary / ranked stack
2. UI shell + FFI (item 1)
3. Rendering (item 2)
4. Input + clipboard (item 3)
5. Secrets + profiles + import (item 4)
6. Packaging, signing, updates (item 5)
7. CI / repo layout (item 6)
8. UX / accessibility (item 7)
9. Risk list
10. Unresolved questions

---

## 1. Executive summary

- **Shell:** WinUI 3 (Windows App SDK) in C#, Rust core as cdylib. Only mature Fluent-native path. Rust has no official XAML projection; C++/WinRT is viable but slower to iterate.
- **FFI seam:** uniffi-rs as the single API definition. Swift is first-class upstream (macOS reuse wins). C# comes from third-party `uniffi-bindgen-cs` (NordSecurity, pre-1.0) — gate with a spike. Fallback: csbindgen over a thin C shim, same Rust API.
- **Rendering:** Rust core decodes and composes into dirty-rect buffers. Windows presenter = D3D11 composition swapchain on a `SwapChainPanel`, written in Rust via windows-rs. Defer wgpu (extra abstraction, weak fit for D3D11 shared-texture decode path today). Put a `FrameSink` trait in core; Metal presenter later.
- **Input/clipboard:** Win32 from Rust (windows-rs). Low-level hooks and delayed-render file clipboard are not practical from WinUI/C#.
- **Secrets:** Windows Credential Manager (thin windows-rs wrapper). Profiles = TOML in `%APPDATA%\redesk\`, no secrets in file.
- **Packaging v1:** unpackaged self-contained WinUI 3 + Velopack (Rust-native, MIT). Add MSIX + winget later. Signing: SignPath Foundation (OSS) first; Azure Artifact Signing only if eligible (restricted, see §5).
- **CI:** cargo workspace + .NET solution, `windows-latest` + `windows-11-arm` (verify GA), cargo-deny blocks GPL.

### Ranked stack

| Rank | Layer | Choice | Why | Main risk |
|---|---|---|---|---|
| 1 | Shell | WinUI 3 / Windows App SDK, C# | Native Fluent, Microsoft-maintained, huge docs | Two languages in repo |
| 2 | Shell alt | WinUI 3, C++/WinRT | Official, no marshaling tax | Slower velocity, verbose |
| 3 | Shell alt | Pure Rust (windows-rs) | One language | No official XAML projection; immature |
| 1 | FFI | uniffi-rs (Swift native) + uniffi-bindgen-cs (C#) | One UDL/proc-macro API; Swift later for free | C# generator pre-1.0 |
| 2 | FFI | Hand C ABI + csbindgen (C#), C header (Swift) | Zero generator dependency; max control | We own marshalling, callbacks, async |
| 3 | FFI | csbindgen only | Simple for C# | Swift still needs C header; two seams drift |
| 1 | Render | Rust D3D11 composition swapchain on SwapChainPanel | Lowest latency, shares D3D11 device with HW decode | Rust-to-XAML interop code (COM pointer handoff) |
| 2 | Render | C# side renders (SharpDX/Vortice + D3D11) | Simpler XAML interop | Frame data crosses FFI each frame; split logic |
| 3 | Render | wgpu everywhere | One renderer for Win+mac | DComp/shared-texture interop still fiddly; extra layer |
| 1 | Secrets | Credential Manager | OS-managed, per-user, no key management | ~2.5 KB blob limit (fine for passwords) |
| 2 | Secrets | DPAPI file (CryptProtectData) | For large blobs (SSH keys) | We manage file format & corruption |
| 1 | Update | Velopack | Setup.exe, Rust crate, works unpackaged | Not Store-compatible |
| 2 | Update | MSIX + App Installer | Platform-managed, Store path | Packaging friction; some features Win11-only |

---

## 2. UI shell + FFI (item 1)

### 2.1 Shell options

- **WinUI 3 / Windows App SDK (C#) [V partly].** Stable since 1.0. Unpackaged support added in 1.0 (x86/x64 first; ARM64 came later — verify current ARM64 status). Self-contained deploy from 1.1; `PublishSingleFile` for unpackaged self-contained apps supported from 1.5 per Microsoft distribution page. Source: [Unpackage a WinUI app](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/unpackage-winui-app), [WASDK 1.0 stable notes](https://learn.microsoft.com/en-us/windows/apps/windows-app-sdk/release-notes-archive/stable-channel-1.0). **Latest 2026 stable version NOT confirmed** — search returned only archive notes. [K]: 1.8.x was current in 2025.
  - Conflict: one older Microsoft page says unpackaged WinUI 3 cannot be single-file. Newer statement (1.5+) supersedes; verify in spike.
- **WinUI 3 / C++/WinRT [K].** Same runtime, first-party projection, no marshaling layer. Cost: build times, verbosity, slower UI iteration.
- **windows-rs pure Rust + XAML islands [K].** windows-rs is Microsoft-maintained and generates WinRT bindings, but there is no official XAML/WinUI Rust projection. XAML islands from Rust = hand-written COM/WinRT glue. High risk, low community. Only viable for a Win32 shell.
- **Win32 / Direct2D shell [K].** Full control, no Fluent look without manual work. Rejected: brief requires native Fluent.
- **Others [K]:** Tauri/WebView2 (web UI, not native; rejected by brief intent), Slint/egui (not Fluent; rejected), Avalonia (cross-platform XAML, not native Win look; Windows-only shell doesn't justify it).

**Recommendation:** WinUI 3 in C#. Matches brief, best docs and Fluent fidelity, and C# async/`DispatcherQueue` fits callback marshaling. Keep C# thin: views, view models, no protocol logic.

### 2.2 FFI options

- **uniffi-rs (Mozilla) [K, strong prior].** Proc-macro or UDL API definition. Swift and Kotlin generators are upstream and production-proven (Firefox mobile lineage). Supports callback interfaces (foreign traits) for events. Swift generator is the strongest reason to pick it given the macOS fork.
- **uniffi-bindgen-cs (NordSecurity) [V].** Separate project, not Mozilla. Tags follow `X.Y.Z+vA.B.C` (generator version + uniffi-rs version). Latest seen: v0.8.x targeting uniffi-rs 0.25 [V — older than current uniffi-rs; verify whether newer uniffi-rs versions are supported]. Self-declared major version 0; minor bumps may break generated code. Known limit: strings/byte arrays/lists capped at 2^31. Source: [NordSecurity/uniffi-bindgen-cs](https://github.com/NordSecurity/uniffi-bindgen-cs). **Risk:** generator lags uniffi-rs; async and callback behavior in C# unverified.
- **csbindgen (Cysharp) [V].** Generates C# P/Invoke from Rust `extern "C"`. Latest NuGet seen: 1.9.8. Source: [csbindgen on NuGet](https://www.nuget.org/packages/csbindgen). Mature, MIT, used in production Unity work [K]. Does not solve Swift — needs C header (cbindgen) consumed by Swift via module map.
- **Hand C ABI + P/Invoke [K].** Opaque handles, POD structs, function-pointer vtable for events. Most control, zero dependency, most code to maintain.

**Comparison (scored 1 best to 3 worst):**

| Criterion | uniffi + bindgen-cs | csbindgen + C shim | Hand C ABI |
|---|---|---|---|
| Swift reuse (macOS) | 1 (native) | 2 (C header, manual) | 2 (C header, manual) |
| C# ergonomics | 2 (generated, pre-1.0) | 2 (raw P/Invoke wrapped by hand) | 3 |
| Callback/async to UI | 1 if supported [verify] | 2 | 2 |
| Dependency/maintenance risk | 2 (3rd-party pre-1.0) | 1 | 1 |
| Code we write | 1 (least) | 2 | 3 (most) |
| DRY (one API definition) | 1 | 3 (two seams) unless shim is only seam | 2 |

**Decision:** Rank 1 = uniffi-rs as the one seam. C# generated by uniffi-bindgen-cs, pinned to a commit. **Gate:** 1-week spike must prove (a) async Rust fn → C# `Task`, (b) callback interface fired from Tokio thread → `DispatcherQueue.TryEnqueue`, (c) 10k events/s without leak, (d) generated code builds in CI for x64 and arm64. If gate fails → Rank 2: csbindgen over a single `extern "C"` shim generated from the same Rust core functions; Swift consumes the same C header.

**Async callbacks rule (any option):** Rust emits on its own threads. C# delegate must be held in a static field (GC pin) for the session lifetime. UI updates only via `DispatcherQueue.TryEnqueue`. Never block the UI thread on FFI calls.

---

## 3. Rendering (item 2)

### 3.1 Pipeline

```mermaid
flowchart LR
  NET[Protocol session, Rust] --> DEC[Decoder: RDP bitmap / VNC rect / H.264 HW]
  DEC --> FB[Framebuffer, dirty rects]
  FB -->|FrameSink trait| PRES[Presenter: D3D11 composition swapchain]
  PRES --> PANEL[WinUI SwapChainPanel]
  DEC -. NV12 D3D11 texture .-> PRES
```

### 3.2 Choices

- **Rust presenter (windows-rs) on SwapChainPanel [K for API details].** Create swapchain with `CreateSwapChainForComposition` on a D3D11 device owned by Rust. Hand the panel to Rust as a raw COM pointer (IUnknown) over FFI, cast to `ISwapChainPanelNative`, call `SetSwapChain`. Keeps decode, GPU upload and present in one language. Cost: COM handoff code and thread affinity (present from a dedicated thread, panel access via dispatcher only for setup).
- **C# presenter [K].** Vortice.Windows (MIT) or SharpDX-successor bindings. Simpler XAML interop, but every frame's pixels or texture handle must cross FFI; splits decode logic and rendering across languages. Worse for H.264 HW path.
- **wgpu [V partly].** Has DX12 DirectComposition support (`Dx12SwapchainKind::DxgiFromVisual`) from v27; source: [Slint docs on wgpu 28 Dx12SwapchainKind](https://docs.slint.dev/latest/docs/rust/slint/wgpu_28/wgpu/enum.Dx12SwapchainKind) (secondary). Caveats: that mode is behind an unstable feature and lacks RenderDoc support (per same source); importing a D3D11 decoder texture into wgpu needs shared-handle interop anyway. wgpu is the right answer for a future shared Win/mac renderer, not for v1. Revisit at v1 + 6 months.

**Recommendation (ranked):**
1. Core: `trait FrameSink { fn present(&self, rects: &[DirtyRect], src: FrameSource); }` where `FrameSource` = CPU BGRA slice or D3D11 NV12 texture. Core never touches GPU APIs.
2. Windows: Rust `redesk-presenter-d3d11` crate, D3D11 composition swapchain, `UpdateSubresource`/`CopySubresourceRegion` for dirty rects, NV12→BGRA pixel shader for HW-decoded frames.
3. macOS later: Metal `CAMetalLayer` presenter behind same trait.
4. wgpu: deferred. Not core dependency now.

### 3.3 Specifics (mostly [K], verify in spike)

- **60 fps budget:** 1080p BGRA full frame = ~8 MB; at 60 fps ≈ 500 MB/s. Dirty-rect upload keeps this far below for typical desktop use. Use double-buffered textures, no CPU readback.
- **H.264 HW decode:** Media Foundation H.264 decoder MFT with DXGI device manager (`MFCreateDXGIDeviceManager`) and same D3D11 device as presenter. Output NV12 D3D11 textures → shader to BGRA. Avoids CPU copy. Fallback to software MFT if HW fails.
- **HiDPI:** Per-monitor v2 DPI awareness declared in app manifest (WinUI 3 default for packaged/unpackaged apps — verify). Render at physical pixels; RDP/VNC resolution negotiated to panel size × scale. Recompute on `DpiChanged`.
- **Multi-monitor fullscreen:** Use `MonitorFromWindow`/`GetMonitorInfo` for placement; borderless fullscreen across monitors = span window to virtual desktop rect, or pick one monitor (mstsc-style "use multimon" maps to protocol setting, not the presenter). Requires shell window to be `AppWindow` with `SetPresenter(FullScreen)` or raw Win32 `SetWindowPos`.
- **Latency:** Present with `Present(0, 0)` in flip-model; avoid waitable-object wait unless tearing observed.

---

## 4. Input + clipboard (item 3)

- **Win key / Alt+Tab capture in fullscreen [K].** Mechanism used by mstsc: `WH_KEYBOARD_LL` low-level hook installed on a thread with message loop. Constraints: callback must return within `LowLevelHooksTimeout` (~300 ms, registry-tunable) or Windows removes hook; Ctrl+Alt+Del (SAS) cannot be hooked — must be sent through protocol's own SAS path; Win+L cannot be intercepted. Implement in Rust (windows-rs `SetWindowsHookExW`) — hook callback must stay tiny and forward to channel. Do not use `RegisterHotKey` (cannot cover all combos).
- **Scancode capture [K].** WinUI `KeyRoutedEventArgs` gives `VirtualKey` and key status (scan code, extended flag) — usable but misses keys consumed by shell and does not see Win key when shell not focused. Raw path: low-level hook (above) gives exact scancode + extended flag, required for RDP scancode mode. Recommend: hook in fullscreen, `KeyRoutedEventArgs` in windowed mode; both normalized to `(scancode, extended, down)` in core.
- **IME / Unicode [K].** Remote text entry: send Unicode via `SendInput` with `KEYEVENTF_UNICODE` for non-keyboard text, scancodes for keyboard. Local IME composition: TSF (Text Services Framework). WinUI 3 text inputs handle IME natively; custom canvas needs `CoreTextEditContext` [verify WinUI 3 availability]. Simplest v1: hidden TextBox proxy for composition, forward committed string.
- **Relative mouse / raw input [K].** `RegisterRawInputDevices` for `WM_INPUT` deltas (games/CAD use). Pointer lock: `ClipCursor` to window rect during capture. Normal mode: WinUI `PointerRoutedEventArgs` absolute coords, translated by DPI scale.
- **Touch / pen [K].** `PointerRoutedEventArgs` (`PointerDeviceType`) covers touch and pen; map to mouse with button state; pen pressure ignored for RDP/VNC v1.
- **Clipboard text/image [K].** Win32 `AddClipboardFormatListener` needs a window (shell hidden window or Rust-owned HWND). `OpenClipboard`/`SetClipboardData` in Rust. WinUI `Windows.ApplicationModel.DataTransfer` works for text/bitmap but is async and limited for delayed rendering.
- **Clipboard files (CFSTR_FILEDESCRIPTORW / CFSTR_FILECONTENTS) [K].** Requires implementing `IDataObject` with lazy `IStream` for file contents (delayed rendering). Feasible only with COM implemented in Rust (windows-rs `#[implement]`) or C++. WinUI DataPackage does not expose virtual file streams adequately. **Verdict: Rust (Win32) owns clipboard, including files. Not WinUI/C#.** High complexity; defer file clipboard past v1 unless required.

---

## 5. Secrets + profiles + import (item 4)

- **Credential Manager (recommended) [K].** `CredWriteW`/`CredReadW`/`CredDeleteW` (advapi32), type `CRED_TYPE_GENERIC`, persist `CRED_PERSIST_LOCAL_MACHINE` (per-user, no roaming; decide if roaming is wanted). Target name `redesk:<profile-uuid>`. Blob limit ~2560 bytes (`CRED_MAX_CREDENTIAL_BLOB_SIZE`) — enough for passwords/tokens. OS encrypts via DPAPI, no key management. Thin wrapper ~100 lines in Rust, or `keyring` crate (MIT/Apache, cross-platform: Windows + macOS Keychain — reuse for macOS). `keyring` current 2026 maintenance state **not verified**.
- **DPAPI file [K].** `CryptProtectData` with user scope; file in `%LOCALAPPDATA%\redesk\secrets.bin`. Needed only for large blobs (SSH private keys could exceed 2.5 KB — store path reference + DPAPI file instead). Cost: format + corruption handling.
- **Rule:** profiles never contain secret values. Profile holds `secret_ref`. Secrets = Credential Manager by default.
- **Profile format (recommended) [K].** TOML at `%APPDATA%\redesk\profiles.toml` (roaming is wrong for host lists with local paths; `%LOCALAPPDATA%` preferred — decide). Include `schema_version`. TOML: human-editable, comments, serde-native, no extra dependency beyond `toml`/`serde`. JSON is fallback if machine-written only. Per-protocol tables (RDP/VNC/SSH) in one file, typed via serde tagged enum.
- **.rdp import [K].** Text, line format `key:type:value` (`s` string, `i` int, `b` binary hex). Useful keys: `full address:s:`, `username:s:`, `domain:s:`, `desktopwidth:i:`, `desktopheight:i:`, `screen mode id:i:` (2 = fullscreen), `use multimon:i:`, `gatewayhostname:s:`. Password field `password 51:b:` is DPAPI-encrypted to the originating user → **do not import**; prompt or leave to Credential Manager. Parse in Rust core; unknown keys preserved or dropped (decide). Verify key list against Microsoft's RDP file settings reference.
- **Remmina .remmina import [K].** INI-like `[remmina]` section, keys `protocol` (RDP/VNC/SSH), `name`, `server` (host[:port]), `username`, `domain`, `resolution`, `ssh_privatekey`. Saved passwords are encrypted by Remmina with a key tied to its keyring/secret store — **do not import**. Remmina is GPL-2.0+: use its file format for interop only; no code reuse.

---

## 6. Packaging, signing, updates (item 5)

### 6.1 Packaging

- **Unpackaged self-contained WinUI 3 [V partly].** Supported; `PublishSingleFile` from WASDK 1.5 per Microsoft [see §2.1 conflict]. Pros: no MSIX identity, simplest for OSS, works with Velopack. Cons: no Store, no auto-update built in, some WinUI features need package identity (verify notifications, certain app-model APIs).
- **MSIX [V].** Microsoft: MSIX gives clean install/uninstall, automatic updates, Store distribution, package identity; App Installer file support since 1709. Win11-only features (shared package containers, mutable directories, persistent identity) not backported. Win10 mainstream support ended 2025-10-14. Source: [Packaging overview](https://learn.microsoft.com/windows/apps/package-and-deploy/packaging). Needed for Store and for App Installer updates.
- **winget [K].** Manifest-based; accepts MSI/EXE/MSIX installer URLs with SHA256. Works with signed or unsigned installers, but a Velopack Setup.exe fits as an EXE installer. Submit to `microsoft/winget-pkgs` after v1.

**Recommendation:** v1 = unpackaged self-contained WinUI 3 + Velopack Setup.exe + winget manifest. Add MSIX + Store when Store distribution is wanted (dual pipeline cost, so defer).

### 6.2 Auto-update

- **Velopack [V partly].** Cross-platform installer + update framework; Windows Setup.exe per-user install; `Update.exe` handles updates; optional MSI output; Rust crate exists (`velopack` 1.1.1 on crates.io, per docs.rs). Source: [Velopack Windows installer docs](https://docs.velopack.io/packaging/installer), [velopack crate](https://docs.rs/crate/velopack/1.1.1/source/README.md). Fit: Rust-native build step, macOS later (same tool supports macOS [V per "cross-platform" description]). Risk: smaller community than Squirrel; verify 2026 release cadence and maintainer count.
- **MSIX App Installer [V].** Platform-managed, no third-party updater. Requires packaging and hosted `.appinstaller` file. Fine for Store/enterprise; heavier for OSS sideload.

**Ranked:** 1 Velopack (v1, unpackaged). 2 MSIX App Installer (when MSIX adopted). Not both at once.

### 6.3 Code signing

- **SignPath Foundation (OSS) [V secondary].** Free for OSI-licensed open-source projects with public repo; source is a secondary article (zenn.dev) — **verify official terms and eligibility**. Source: [SignPath OSS code signing (secondary)](https://zenn.dev/shm_7ec/articles/signpath-oss-code-signing?locale=en). MIT/Apache-2.0 satisfies OSI requirement.
- **Azure Artifact Signing (formerly Trusted Signing) [V].** GA announced January 2026 (per search summary). Public-trust eligibility per community Q&A (June 2026, not official): organizations in US, Canada, EU, UK; individual developers US and Canada only. Source: [Azure Artifact Signing](https://azure.microsoft.com/en-us/products/artifact-signing). **Eligibility is the blocker** — contributors outside these regions cannot sign with it. No OSS-specific exception found.
- **OV/EV certificate purchase [K].** Traditional option; cost hundreds USD/year; EV hardware token/cloud HSM requirements. Last resort.
- **Unsigned [K].** Works but SmartScreen warnings; reputation builds slowly per file hash/publisher. Acceptable for alpha only.

**Ranked:** 1 SignPath Foundation (if approved). 2 Azure Artifact Signing (if maintainer is eligible). 3 OV certificate. Plan CI to sign via a pluggable step so the signer is swappable.

### 6.4 Architectures

- **x64 + arm64 [V partly].** Windows App SDK ARM64 support landed after 1.0 (1.0 stable x86/x64 only per release notes). Verify current ARM64 unpackaged support. Rust target: `x86_64-pc-windows-msvc`, `aarch64-pc-windows-msvc`. Release both; Velopack supports per-arch feeds [K].

---

## 7. CI / repo (item 6)

### 7.1 Layout (proposed, KISS)

```
redesk/
├── Cargo.toml                    # workspace
├── crates/
│   ├── redesk-core/              # protocols adapters, sessions, profiles, secrets trait, FrameSink trait
│   ├── redesk-ffi/               # uniffi API (single seam); UDL or proc-macro
│   ├── redesk-win-platform/      # windows-rs: presenter, hooks, clipboard, credential manager
│   └── redesk-import/            # .rdp, .remmina parsers (pure Rust, testable)
├── apps/
│   ├── windows/Redesk.sln        # WinUI 3 (C#), references generated bindings
│   └── macos/                    # later: SwiftUI/AppKit, uses Swift bindings
├── tests/                        # cross-language: C# xUnit against FFI, Rust integration
├── deny.toml                     # cargo-deny license policy
├── .github/workflows/
└── docs/  plans/
```

Note: `redesk-win-platform` is Windows-only; keep `cfg(windows)` out of core. Keep `redesk-core` free of OS APIs (only traits).

### 7.2 CI

- **Runners [K for arm64].** `windows-latest` (x64) standard. `windows-11-arm` (arm64): GitHub public preview in 2025; GA status in 2026 **not verified**. Fallback: cross-compile arm64 from x64 for Rust, run tests only on x64.
- **Jobs:** `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test --workspace`, `cargo deny check` (licenses: allow MIT, Apache-2.0, BSD-2/3, ISC, Unicode-3.0, Zlib; deny GPL/AGPL/LGPL-without-review/SSPL), `dotnet format --verify-no-changes`, `dotnet test`, FFI smoke test, `dotnet list package --vulnerable`.
- **Actions [K]:** `dtolnay/rust-toolchain`, `Swatinem/rust-cache`, `actions/setup-dotnet`. Pin by SHA.
- **Cross-language tests:** Rust unit tests for protocol adapters with real servers (no mocks standing in for behavior, per team rule); C# tests load the built cdylib and call FFI.
- **macOS later [K]:** `macos-latest` (arm64) runner; same workspace.
- **Note on GPL:** Remmina and FreeRDP-derived code (FreeRDP is Apache-2.0, but some deps are GPL/OpenSSL-licensed) — cargo-deny catches Rust side only. NuGet license scan needed for C# side (`nuget-license` or `dotnet-project-licenses` [K]).

---

## 8. UX / accessibility (item 7)

- **Narrator / UIA [K].** WinUI 3 controls expose UIA automatically. Custom-drawn remote canvas must set `AutomationProperties.Name` and expose a UIA provider for session state; otherwise the session is opaque to Narrator. Verify with Accessibility Insights for Windows.
- **Fluent / theming [K].** Use WinUI Mica/Acrylic backdrop, `ThemeMode` for dark/light, `ActualTheme` for remote canvas letterboxing. High contrast via system `ColorScheme` resources. Test with Windows high-contrast themes.
- **Connection manager references [K]:**
  - **Windows App** (Microsoft, formerly Remote Desktop app): modern tiles, multi-protocol direction. Closed source, reference UX only.
  - **mstsc:** minimal, dense options dialogs. Anti-reference for density.
  - **Devolutions RDM:** rich folders, tags, credential vault. Commercial; reference for profile organization.
  - **Remmina:** GPL-2.0+, reference UX only, no code.
- **UX baseline v1:** sidebar/tile list of profiles, search, double-click connect, tabs or windows per session, per-session fullscreen toggle, keyboard shortcut to release input capture (e.g., Ctrl+Alt+Break, configurable — avoid stealing Ctrl+Alt+Del which cannot be intercepted anyway).

---

## 9. Risk list

| # | Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|---|
| R1 | uniffi-bindgen-cs pre-1.0, lags uniffi-rs; C# callbacks/async unverified | High | High | Week-1 spike with gate; csbindgen fallback |
| R2 | Rust↔WinUI COM handoff for SwapChainPanel brittle | Medium | High | Spike early; keep presenter behind FrameSink; C# fallback |
| R3 | Signing eligibility excludes maintainer (Artifact Signing) | Medium | Medium | SignPath first; pluggable signing step |
| R4 | SmartScreen warnings for unsigned v1 | High (if unsigned) | Medium | Sign via SignPath; document in install guide |
| R5 | Low-level keyboard hook removed for slowness (300 ms timeout) | Medium | High (fullscreen input broken) | Hook callback only forwards; heavy work off-thread |
| R6 | Windows App SDK breaking changes / unknown 2026 latest version | Medium | Medium | Pin version; test upgrade in CI |
| R7 | Win11-only MSIX features; Win10 support ended 2025-10-14 | Certain for MSIX | Low for v1 | Unpackaged v1 avoids |
| R8 | GPL contamination via protocol deps or Remmina import code | Medium | High (license) | cargo-deny + NuGet license scan; format-only import |
| R9 | Swift reuse breaks if C ABI diverges from uniffi API | Low (if uniffi kept) | High | One seam: uniffi; Swift is first consumer test |
| R10 | Velopack smaller community; abandonment risk | Medium | Medium | Velopack is MIT; Update.exe logic small; fallback to MSIX or manual |
| R11 | Clipboard files (CFSTR_FILEDESCRIPTOR) too costly for v1 | High | Medium | Defer; scope text+image first |
| R12 | arm64 runner availability / WASDK ARM64 gaps | Medium | Medium | Cross-compile; arm64 smoke tests when available |

---

## 10. Unresolved questions

1. Latest stable Windows App SDK version and release date in 2026 — not confirmed by search. Check release notes page.
2. Does uniffi-bindgen-cs support current uniffi-rs (0.29+?) or only 0.25-era? Async and callback-interface behavior in C# unverified.
3. Official Microsoft/SignPath terms for OSS eligibility — only secondary sources found. Does maintainer's location block Artifact Signing?
4. Windows App SDK ARM64 unpackaged status in 2026 and `windows-11-arm` GA status.
5. Does WinUI 3 expose `CoreTextEditContext` for custom IME on a canvas?
6. Current maintenance state of `keyring` crate and `velopack` Rust crate (release cadence, maintainers).
7. Exact RDP `.rdp` key list currently documented by Microsoft (verify before importer).
8. Store developer account fees and Store policy on protocol clients (RDP/VNC clients may need review notes).
9. Which per-monitor fullscreen semantics to ship in v1 (span vs single monitor).
10. Whether file clipboard is required for v1 (drives Rust COM `IDataObject` work).

---

## Sources (verified this session)

- [Unpackage a WinUI app — Microsoft Learn](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/unpackage-winui-app)
- [Windows App SDK 1.0 stable channel notes](https://learn.microsoft.com/en-us/windows/apps/windows-app-sdk/release-notes-archive/stable-channel-1.0)
- [NordSecurity/uniffi-bindgen-cs](https://github.com/NordSecurity/uniffi-bindgen-cs)
- [csbindgen on NuGet](https://www.nuget.org/packages/csbindgen)
- [Azure Artifact Signing product page](https://azure.microsoft.com/en-us/products/artifact-signing)
- [SignPath OSS code signing (secondary, Zenn)](https://zenn.dev/shm_7ec/articles/signpath-oss-code-signing?locale=en)
- [Velopack installer docs](https://docs.velopack.io/packaging/installer)
- [velopack crate 1.1.1](https://docs.rs/crate/velopack/1.1.1/source/README.md)
- [Windows packaging overview — Microsoft Learn](https://learn.microsoft.com/windows/apps/package-and-deploy/packaging)
- [Slint docs: wgpu 28 Dx12SwapchainKind (secondary)](https://docs.slint.dev/latest/docs/rust/slint/wgpu_28/wgpu/enum.Dx12SwapchainKind)
- [wgpu releases](https://github.com/gfx-rs/wgpu/releases)

Limitations: 5-search budget; items 3, 4, 6, 7 and most of 2's API details rely on prior knowledge, not 2026 sources. Spike items in §2.2 and §3 must confirm before commit. No code tested.

**Status:** DONE_WITH_CONCERNS

**Summary:** Recommend WinUI 3 (C#) shell + Rust core behind uniffi-rs seam (Swift native; C# via uniffi-bindgen-cs gated by 1-week spike, csbindgen fallback). Rust-owned D3D11 composition presenter behind `FrameSink` trait; Win32 input/clipboard in Rust; Credential Manager secrets; TOML profiles; unpackaged self-contained WinUI 3 + Velopack v1; SignPath Foundation signing first.

**Concerns/Blockers:** Latest 2026 Windows App SDK version unconfirmed. uniffi-bindgen-cs (pre-1.0) support for current uniffi-rs unverified. Azure Artifact Signing eligibility excludes many regions; SignPath terms from secondary source only. Items 3, 4, 6, 7 are prior-knowledge, not verified in 2026.
