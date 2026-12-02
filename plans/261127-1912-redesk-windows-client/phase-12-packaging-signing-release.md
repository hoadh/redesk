# Phase 12: Packaging, Signing, Update, Release

## Context Links
- [plan.md](./plan.md)
- [researcher-02 §6 packaging/signing/updates](./research/researcher-02-windows-ui-ffi-packaging.md)
- P01 ADR 0007 (signing options: SignPath / Azure Artifact Signing / OV); P02 dll-hash check; P10 Settings privacy section <!-- Updated: Validation Session 1 - signing route open until G-SIGN -->
- [red-team adjudication](./reports/red-team-261127-1953-adjudication.md) rows 2, 6, 12, 14, 15

## Overview
- Priority: P1
- Status: Pending
- Split in two parts, pipeline built in parallel instead of last: <!-- RT#2 -->
  - **Part A (v0.1 preview pipeline)**: E2, W9. Portable zip (x64 + arm64), no updater, **unsigned**, preview banner. SmartScreen "unknown publisher" warning documented in every preview's release notes (with "More info -> Run anyway" steps + SHA256SUMS/minisign verification steps). **minisign-signed SHA256SUMS = integrity anchor for previews.** Blocked by P06/P07/P08 MVP builds. Reused for 0.x increments. <!-- Updated: Validation Session 1 - unsigned previews, minisign anchor -->
  - **Gate G-SIGN (due v0.1: W11 raw / W14 buffered)**: signing route chosen among SignPath Foundation / Azure Artifact Signing / OV cert, legal entity named, application submitted. Leaves >= 8 weeks approval lead time before v1.0 (W22 buffered). Missing -> escalate. <!-- Updated: Validation Session 1 - signing decision gate -->
  - **Part B (v1.0)**: E1 + E2, W16-W17. Velopack installer + updates, Authenticode signing via the G-SIGN route, notices, SBOM, changelog, release checklist. Blocked by P09, P10, G-SIGN approval. **Not** blocked by P11. <!-- RT#3 --> <!-- Updated: Validation Session 1 - W16-W17, route-agnostic signing -->
- MSIX/winget/Store = later.

## Key Insights
- Update integrity must not equal "GitHub account integrity". <!-- RT#6 -->
  - Release manifest (per channel: version, nupkg SHA-256) **minisign-signed** with a key held off-GitHub (offline/HSM, maintainer custody, plan Q2, needed by W9) <!-- Updated: Validation Session 1 - question renumbered -->. Public key embedded in the app.
  - Before apply: verify minisign signature + nupkg hash, then extract and verify **Authenticode with pinned publisher** (subject + issuer chain of the certificate from the G-SIGN route) on `Redesk.App.exe` and `redesk_ffi.dll`. Any failure -> discard update, log, notify.
  - Phasing: previews (unsigned, no updater) rely on minisign alone. The Authenticode pinned-publisher check is **enforced from v1.0**, the first build with an updater, so no unsigned build ever goes through the update path. <!-- Updated: Validation Session 1 - minisign anchor for previews, Authenticode from v1.0 -->
- Update check **OFF by default**. First-run consent dialog ("Check for updates automatically?", default No); toggle in Settings > Privacy. Anonymous GET, no identifiers. <!-- RT#6 -->
- Updates **apply on exit**. With live sessions: "Update ready. It will install when you close redesk." "Restart now" asks for confirmation naming the N sessions that will disconnect. Single-instance (P10) means the updater restart can't race a second process. <!-- RT#6 RT#15 -->
- Bindings/dll drift: P02 embeds the dll hash. Release verifies the packaged dll matches it (CI step), so a mismatched dll can't ship. <!-- RT#6 -->
- Release pipeline is **hermetic and split**: <!-- RT#12 -->
  - build job: no secrets, `--locked`, pinned toolchains, **no cache restore** (fresh build), uploads unsigned artifact;
  - signing job: separate job/environment with manual approval, provider = G-SIGN route (SignPath batch submission / Artifact Signing / OV via cloud HSM), <!-- Updated: Validation Session 1 - route-agnostic --> signs **our own PEs only** (Redesk.App.exe, redesk_ffi.dll, our managed dlls, then Setup.exe in a second batch). Vendor PEs (.NET runtime, WinAppSDK, Velopack Update.exe) keep their vendor signatures and are verified, not re-signed.
- `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)` is the **first call in Main**, before Velopack or XAML init. <!-- RT#14 -->
- Velopack needs custom `Main` (`DISABLE_XAML_GENERATED_MAIN`).
- Schema: additive schema with unknown-field round-trip (P04) means a rollback to an older build keeps reading and writing user data. No read-only trap. <!-- RT#15 -->
- Rollback: unpublish bad release (feed reverts) + ship N+1 from last good commit. No in-place downgrade.
- Uninstall keeps user data; Settings "Remove all data" deletes files + vault entries.
- Installer size ~150-200 MB installed (self-contained); no trimming in v1.

## Requirements
Functional (Part A, preview) <!-- RT#2 -->
- `preview.yml`: on `v0.*` tags + manual dispatch; hermetic build; `dotnet publish` self-contained per RID; zip `redesk-0.x.y-win-{x64,arm64}.zip` + SHA256SUMS + notices; preview banner build flag; updater code compiled out.
- Unsigned; install = unzip anywhere. `SHA256SUMS` + `SHA256SUMS.minisig` published; release-notes template has the SmartScreen section. Win11 only (x64 + arm64). <!-- Updated: Validation Session 1 - unsigned previews, Win11 only -->
Functional (Part B, v1.0)
- `Program.cs`: `SetDefaultDllDirectories` -> Velopack bootstrap -> single-instance -> XAML. <!-- RT#14 RT#15 -->
- `UpdateService`: consent-gated check (startup + 10 s, manual "Check now"), background download, minisign + hash + Authenticode/pinned-publisher verification, apply-on-exit, live-session confirm. <!-- RT#6 -->
- `release.yml`: build job (hermetic, no secrets, no cache) -> signing job (G-SIGN provider, approval, own PEs) <!-- Updated: Validation Session 1 --> -> `vpk pack` per RID -> sign Setup.exe batch -> minisign manifest (offline key step: maintainer signs manifest locally, uploads `.minisig`) -> draft GitHub Release -> manual approval -> publish. <!-- RT#12 RT#6 -->
- THIRD-PARTY-NOTICES (cargo-about + nuget-license) shown in About; SBOM (cargo-cyclonedx + CycloneDX dotnet); SHA256SUMS; git-cliff changelog.
- Docs: install (zip + installer), update/consent, uninstall/data removal, release process, SmartScreen note, key custody.
Non-functional
- Reproducible from tag (pinned toolchains, `--locked`, `global.json`).
- Patch delta update typically <= 20 MB (observational). <!-- RT#14 -->

## Architecture
```
Part A: tag v0.x.y -> preview.yml: build (hermetic) -> zip per RID + SHA256SUMS + notices -> GitHub pre-release
Part B: tag v1.x.y (protected) -> release.yml
  job build   (no secrets, no cache, --locked): cargo build -p redesk-ffi --release ; dotnet publish -r <rid> ; dll-hash == embedded? ; notices ; SBOM -> artifact
  job sign    (env "signing", manual approval): <G-SIGN provider>(own PEs) -> signed artifact
  job pack    : vpk pack (channel per RID) -> <G-SIGN provider>(Setup.exe)
Part A also: maintainer minisign-signs SHA256SUMS (offline key) -> upload .minisig   (from W9) <!-- Updated: Validation Session 1 -->
  local step  : maintainer minisign-signs releases manifest (offline key) -> upload .minisig
  job publish : draft release -> smoke -> publish
client: consent? -> check -> download -> verify minisign + SHA-256 + Authenticode(pinned publisher) -> apply on exit
```

## Related Code Files
Create:
- `C:\Users\dev\workspace\redesk\.github\workflows\preview.yml` <!-- RT#2 -->, `C:\Users\dev\workspace\redesk\.github\workflows\release.yml`
- `C:\Users\dev\workspace\redesk\tools\release\{pack.ps1, sign-own-pes.ps1 (provider adapter chosen at G-SIGN), generate-notices.ps1, verify-signatures.ps1, verify-dll-hash.ps1, sign-manifest.md}` <!-- RT#12 RT#6 --> <!-- Updated: Validation Session 1 - route-agnostic signing script -->
- `C:\Users\dev\workspace\redesk\docs\project\release-notes-template.md` (SmartScreen section for unsigned previews) <!-- Updated: Validation Session 1 -->
- `C:\Users\dev\workspace\redesk\core\about.toml`, `C:\Users\dev\workspace\redesk\core\about.hbs`
- `C:\Users\dev\workspace\redesk\cliff.toml`
- `C:\Users\dev\workspace\redesk\apps\windows\src\Redesk.App\Program.cs`
- `C:\Users\dev\workspace\redesk\apps\windows\src\Redesk.App\Services\{UpdateService.cs, UpdateVerifier.cs (minisign + Authenticode pinned publisher)}` <!-- RT#6 -->
- `C:\Users\dev\workspace\redesk\apps\windows\src\Redesk.App\Views\UpdateConsentDialog.xaml(.cs)` <!-- RT#6 -->
- `C:\Users\dev\workspace\redesk\apps\windows\src\Redesk.App\Assets\release-pubkey.minisign.pub` <!-- RT#6 -->
- `C:\Users\dev\workspace\redesk\apps\windows\tests\Redesk.App.Tests\{UpdateServiceTests.cs, UpdateVerifierTests.cs}`
- `C:\Users\dev\workspace\redesk\tools\ci\installer-smoke.ps1`
- `C:\Users\dev\workspace\redesk\docs\how-to\{install.md, release.md, release-key-custody.md}` <!-- RT#6 -->
Modify:
- `C:\Users\dev\workspace\redesk\apps\windows\src\Redesk.App\Redesk.App.csproj` (DISABLE_XAML_GENERATED_MAIN, Velopack, publish props, `PreviewBuild` flag)
- `C:\Users\dev\workspace\redesk\apps\windows\src\Redesk.App\Views\SettingsPage.xaml(.cs)`, `ViewModels\SettingsViewModel.cs`, `Views\AboutPage.xaml(.cs)`
- `C:\Users\dev\workspace\redesk\core\deny.toml` (updater HTTP wrapper only if a Rust-side client is pulled)
- `C:\Users\dev\workspace\redesk\docs\project\{changelog.md, roadmap.md}`, `C:\Users\dev\workspace\redesk\README.md`, `C:\Users\dev\workspace\redesk\SECURITY.md`
- `C:\Users\dev\workspace\redesk\.github\workflows\ci.yml` (installer-smoke on main)

## Implementation Steps
Part A (W9)
1. `preview.yml` hermetic build + zip + SHA256SUMS + notices draft; preview banner; updater compiled out. <!-- RT#2 -->
2. Offline minisign key ceremony (generate, 2 encrypted backups, custody doc); SHA256SUMS signed for every preview. <!-- Updated: Validation Session 1 - moved to Part A -->
2b. Clean Win11 VM check (x64 + arm64): unzip, run, connect RDP/VNC/SSH. <!-- Updated: Validation Session 1 - Win11 only -->
2c. G-SIGN review at v0.1: route + entity decided, application submitted, ADR 0007 Accepted. <!-- Updated: Validation Session 1 - signing gate -->
Part B (W16-W17) <!-- Updated: Validation Session 1 - rebalanced -->
3. `Program.cs` order: SetDefaultDllDirectories -> Velopack -> single-instance -> XAML. <!-- RT#14 RT#15 -->
4. UpdateService + consent dialog + verifier (minisign, hash, Authenticode pinned publisher) + apply-on-exit/live-session confirm; tests with local feed incl. tampered manifest, wrong publisher, unsigned dll. <!-- RT#6 -->
5. Notices + SBOM + About page.
6. Release workflow split build/sign/pack/publish; no cache; G-SIGN provider + manual approval; own PEs only; vendor signature verification. <!-- RT#12 --> <!-- Updated: Validation Session 1 -->
7. Embed minisign pubkey (key from Part A) + pinned publisher of the G-SIGN certificate in UpdateVerifier. <!-- RT#6 --> <!-- Updated: Validation Session 1 -->
8. installer-smoke: install N, consent on, update to N+1 via local feed (signed test manifest), verify data intact, tampered N+2 rejected, uninstall keeps data, "remove all data" works.
9. git-cliff changelog + release notes (features, G2a/G2b deferrals, cut-list outcomes, known issues). <!-- RT#4 -->
10. Release checklist (`release.md`): test matrices, 4 gating perf numbers, cargo-deny/audit/vet clean, no open fuzz crashes, signatures valid, SmartScreen on fresh VM. macOS-readiness status recorded (informational). <!-- RT#14 RT#3 -->
11. v1.0.0-rc.1 -> testers -> v1.0.0.

## Todo List
- [ ] Part A: preview.yml + zip + minisign SHA256SUMS + clean Win11 VM check (W9) <!-- Updated: Validation Session 1 -->
- [ ] G-SIGN: route + entity + application submitted by v0.1 <!-- Updated: Validation Session 1 -->
- [ ] Program.cs order (DLL dirs first)
- [ ] UpdateService: consent OFF default, verify (minisign + hash + Authenticode pinned), apply-on-exit
- [ ] notices + SBOM + About
- [ ] release.yml split jobs, no cache, G-SIGN provider + approval, own PEs only <!-- Updated: Validation Session 1 -->
- [ ] minisign key ceremony + custody doc (Part A, W9) <!-- Updated: Validation Session 1 -->
- [ ] installer-smoke incl. tamper cases
- [ ] changelog + release notes
- [ ] release checklist; rc.1; v1.0.0

## Success Criteria
- v0.1 preview zip published for x64 + arm64 by W14 (buffered). <!-- RT#2 -->
- `verify-signatures.ps1`: every own PE Valid with pinned publisher; vendor PEs have valid vendor signatures.
- Update tamper tests: modified manifest, wrong-key signature, hash mismatch, unsigned/foreign-publisher dll -> all rejected, nothing applied. <!-- RT#6 -->
- Fresh install: update check off until consent; zero outbound connections at idle over 10 min (`Get-NetTCPConnection` sampling). <!-- RT#6 -->
- Live session + downloaded update: no restart without explicit confirm; applied on exit. <!-- RT#6 -->
- Release build job has no secrets and no cache restore (workflow lint check). <!-- RT#12 -->
- installer-smoke green; checklist 100% with evidence; v1.0.0 published.

## Risk Assessment
| Risk | L | I | Mitigation |
|---|---|---|---|
| Signing approval not back by W16 | M | H | G-SIGN at v0.1 (>= 8 wk lead); 3 routes kept open (SignPath / Artifact Signing / OV); never ship unsigned v1.0 <!-- RT#12 --> <!-- Updated: Validation Session 1 - G-SIGN --> |
| Preview users bypass SmartScreen habitually | M | L | Release notes teach SHA256SUMS + minisign verification; previews clearly labeled <!-- Updated: Validation Session 1 --> |
| Velopack lacks pre-apply hook for verification | M | H | Download via Velopack, verify ourselves before calling apply; if impossible, own small downloader for nupkg <!-- RT#6 --> |
| Offline key loss | L | H | Two encrypted backups, documented rotation (embed next pubkey in each release) <!-- RT#6 --> |
| WinAppSDK self-contained arm64 issues | M | M | Clean-VM tests per arch from Part A (W9) |
| Large installer | H | L | Record; trimming post-v1 |

## Security Considerations
- Signing keys never on runners; minisign key offline; release only from protected tags with approvals. <!-- RT#6 RT#12 -->
- Hermetic build (no cache poisoning path); dependency set reviewed via cargo-vet. <!-- RT#12 -->
- Update: consent OFF default, signed manifest, pinned publisher, apply-on-exit. <!-- RT#6 -->
- DLL search hardened first in Main. <!-- RT#14 -->
- SBOM + notices published; no telemetry.

## Next Steps
- Post-v1: MSIX + winget + Store; macOS fork (port guide from P11); v1.1 = cut-list items + G2b deferrals + stretch.

## Carry-over notes (2026-12-01, from P05)
- **Crash dumper**: in-process `MiniDumpWriteDump` can hang if another thread holds the allocator lock. Evaluate out-of-process dumper before enabling by default. Opt-in only until decided.
