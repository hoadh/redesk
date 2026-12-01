# ADR 0005: License policy and clean-room rule

**Status:** Accepted (2026-11-27). Gate evidence recorded below.

## Decision

1. Project license: `MIT OR Apache-2.0`.
2. Dependencies: permissive only. Allowed expressions are listed in `core/deny.toml` (`[licenses] allow`). Copyleft (GPL, LGPL, AGPL, SSPL, EUPL, CDDL, MPL) is denied by omission.
3. MPL-2.0 may be added only through a new ADR and explicit user approval. Granted once: uniffi crates ([ADR 0008](0008-mpl-exception-uniffi.md)).
4. **Clean room.** No code read, copied, translated, or paraphrased from GPL/LGPL/AGPL projects (Remmina, FreeRDP, TigerVNC, xrdp, x11vnc). Protocol work uses public specs (MS-RDP*, RFC 6143, RFC 4251-4254) and permissive libraries.
5. GPL servers (xrdp, x11vnc) are **dockerized test fixtures only**. Never linked, vendored, or shipped (`tests/servers/`).
6. **Telemetry guard** = crate-scoped HTTP allowlist, not a blanket ban. `deny.toml` `[bans]` denies `reqwest`, `hyper`, `hyper-util`, and other HTTP clients, with `wrappers` for `ironrdp-mstsgu` and `sspi` only. A new HTTP path fails CI. The updater gets its own ADR in Phase 12.
7. `openssl-sys` is denied. Use rustls.
8. OS HTTP stacks are guarded too (review M8, 2026-11-30): `[[bans.features]]` denies the `windows`/`windows-sys` WinHttp, WinInet and `Web_Http*` features; C# bans `HttpClient`, `HttpClientHandler`, `SocketsHttpHandler`, `HttpMessageInvoker`, `WebClient`, `WebRequest`, `HttpWebRequest` and `Windows.Web.Http.HttpClient` with BannedApiAnalyzers (`apps/windows/BannedSymbols.txt`, RS0030 = build error). Both verified to fail on a probe. Residual risk: a crate depending on `sspi` or `ironrdp-mstsgu` reaches HTTP transitively; new dependents of those two need a security CODEOWNERS review.

## Aws-lc-rs exception

`ironrdp-mstsgu` forces `ironrdp-tls/rustls`, which uses aws-lc-rs. Accepted expression: `OpenSSL` (plus ISC and Apache-2.0 for aws-lc-sys components), recorded in `deny.toml`.

## Pending (P06): G2a dependency changes

**Not applied.** The G2a spike report (2026-12-01) proposes the changes below. They land when IronRDP enters `core/` in Phase 06. Checked on 2026-12-01: `core/deny.toml` still has `advisories.ignore = []` and no `portpicker` exception and no `hyper-rustls` wrapper. `core/.cargo/audit.toml` has no RUSTSEC-2023-0071 entry.

| # | Change | Needed for | Why |
|---|---|---|---|
| 1 | Advisory ignore `RUSTSEC-2023-0071` (Marvin, `rsa`), in `deny.toml` and `audit.toml`, with a reason and a re-check on each IronRDP or sspi bump | The must-have set (no gateway) | `rsa =0.10.0-rc.18` is pinned by `sspi`, `picky`, and `winscard`. Only `sspi` PKU2U validation uses it, not the password NLA path. The 0.10 series has the constant-time fix. |
| 2 | Add `hyper-rustls` to the `wrappers` of `hyper` and `hyper-util` | `ironrdp-mstsgu` (RD Gateway) | `hyper-rustls` is reqwest's TLS connector. It is reachable only through `reqwest`. |
| 3 | Crate-scoped license exception: `portpicker` allowed as `Unlicense` | `ironrdp-mstsgu` | `sspi`'s `network_client` (forced by mstsgu) pulls it. Unlicense is a public-domain dedication. |
| 4 | Single crypto provider, aws-lc-rs. Do not enable `ironrdp-tls/rustls-ring` alongside mstsgu. | `ironrdp-mstsgu` | With both providers, rustls cannot pick one at run time. |

Measured in the spike: the must-have set has no HTTP crate and passes `bans`, `licenses`, and `sources`. It still fails `advisories` (change 1). The gateway set adds the HTTP crates and needs changes 2 and 3 as well. Gateway support is an open question (threat model Q3). Proposal: keep `ironrdp-mstsgu` out of `core/` until that question is decided, so the HTTP-free tree stays in place.

Also: the product `NetworkClient` must be redesk-owned (raw TCP or UDP for KDC traffic). Do not use the `reqwest`-based client.

## Evidence (2026-11-27)

### Negative gate proof (scratch copy of `core/`)

| Change | Command | Result |
|---|---|---|
| Add `reqwest = "0.12"` to `redesk-core` | `cargo deny check bans` | exit 2: `hyper`, `hyper-util`, `reqwest` banned, no allowed wrapper |
| Add GPL-3.0 crate `alass-core 2.0.0` | `cargo deny check licenses` | exit 4: rejected |
| Real workspace | `cargo deny check` | `advisories ok, bans ok, licenses ok, sources ok` |

### aws-lc-rs 1.19 (aws-lc-sys 0.47) build proof

| Target | Result | Notes |
|---|---|---|
| `x86_64-pc-windows-msvc` release | builds, 23 s | cmake + NASM present |
| `aarch64-pc-windows-msvc` cross-build | builds, 19 s, **needs clang on PATH** | without LLVM it fails with `cl D9024` on `.S` files; with LLVM 23 on PATH it builds a valid ARM64 PE |

CI job `awslc-proof` (`.github/workflows/ci.yml`) runs this proof using `tools/ci/awslc-proof`.

### NuGet licenses

- `Microsoft.WindowsAppSDK` 2.7.0 family, `Microsoft.Windows.SDK.BuildTools`, `Microsoft.Windows.AI.MachineLearning`, and `Microsoft.Web.WebView2` ship non-SPDX Microsoft license files. Listed in `tools/ci/nuget-ignored-packages.json` as reviewed platform redistributables.
- Test project only: `Microsoft.Testing.Extensions.Telemetry` and `Microsoft.ApplicationInsights` (via MTP). Never shipped. CI sets `TESTINGPLATFORM_TELEMETRY_OPTOUT=1`.
- The app's own transitive set has no telemetry package.
- Open item (Phase 12): the WindowsAppSDK metapackage pulls AI, ML, and Widgets subpackages. Trim to Foundation and WinUI subpackages for size.

## Related

[ADR 0001](./0001-rdp-engine-ironrdp.md), [ADR 0002](./0002-ffi-uniffi-0-32.md), [CONTRIBUTING](../../../CONTRIBUTING.md)
