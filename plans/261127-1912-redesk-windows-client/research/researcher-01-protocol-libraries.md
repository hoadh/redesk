# Research: Protocol & Support Libraries for redesk (Windows v1)

Date: 2026-11-27 | Scope: RDP, VNC, SSH, terminal, support crates | Feature bar: Remmina report §5 (`C:\Users\dev\workspace\redesk\plans\reports\rea-261127-1858-remmina-reverse-engineering.md`)

**Evidence tags:** [S] = seen in source this session (fetch/search snippet). [K] = prior knowledge, NOT re-verified in 2026. Verify [K] items before committing.

**Budget note:** 5 web research calls used (cap). Gaps are flagged as unresolved below, not filled by guess.

## TOC
1. Recommendation summary (ranked)
2. RDP: IronRDP vs FreeRDP 3
3. VNC/RFB
4. SSH
5. Terminal emulation
6. Support crates
7. License table
8. Risk list
9. Unresolved questions

---

## 1. Recommendation summary (ranked)

| Area | Rank 1 (pick) | Rank 2 | Reject / defer |
|---|---|---|---|
| RDP engine | **FreeRDP 3 via C FFI** (Apache-2.0), behind a Rust trait | IronRDP (MIT/Apache) — pilot, swap later | Own RDP impl (far too large) |
| VNC | **Own thin RFB client** (~2-3k LOC), vnc-rs as reference/borrow | vnc-rs 0.5.x as base if interop tests pass | libvncclient (LGPL), Remmina code (GPL) |
| SSH | **russh** (Apache-2.0, pure Rust, async) | ssh2 crate (libssh2, BSD-3 C dep) | libssh (LGPL-2.1) |
| Terminal emu | **alacritty_terminal** (Apache-2.0, headless) + own renderer | wezterm-term (MIT, git dep) | Microsoft Terminal control (XAML islands, C++/WinRT, not embeddable cheaply) |
| TLS | **rustls** (Apache/MIT/ISC) + Windows cert store via platform verifier | native-tls/schannel | — |
| Credentials | **keyring v3** (Windows Credential Manager, macOS Keychain) | DPAPI direct | — |
| H.264 decode | **Windows Media Foundation** H.264 MFT (OS-provided, HW via D3D11) | openh264 (runtime-downloaded Cisco binary only) | Bundling Cisco binary; FFmpeg (LGPL build) |
| Kerberos/NTLM | **Windows SSPI** via `windows` crate on Windows | sspi-rs (for macOS later) | — |

Rationale in one line: FreeRDP is the only option that already covers the Remmina feature bar; IronRDP is strategically better but misses several v1 items (see §2.3).

---

## 2. RDP

### 2.1 Candidates

| | IronRDP (Devolutions) | FreeRDP 3 |
|---|---|---|
| Lang | Rust | C (CMake) |
| License | MIT OR Apache-2.0 [S] | Apache-2.0 [S], with bundled exceptions (see §7) |
| Repo | https://github.com/Devolutions/IronRDP | https://github.com/FreeRDP/FreeRDP |
| Version seen | `ironrdp` 0.17 (pre-1.0 semver) [S] | 3.22 → 3.33 in 2026 [S] |
| Activity | ~2.3k commits, 81 open issues, 95 open PRs, 3.4k stars [S]; last release date not visible | Releases roughly every 3–6 weeks in 2026 (3.22 Jan 28, 3.23 Feb 25, 3.24 Mar 13, 3.25 Apr 23, 3.26 May, 3.28, 3.29 ~Jul, 3.33 latest seen) [S] |
| Security churn | Not stated | 3.23 fixed 11 CVEs; 3.26 CVE fixes; 3.28 "security focus" [S] — high patch cadence |
| Used by | Devolutions products (RDM, Gateway) [K] | Remmina, Remina-class clients, many distros [K] |
| Windows build | Pure Rust, no OpenSSL [K] | CMake + MSVC; needs OpenSSL (vcpkg or prebuilt). **No official vcpkg port found** [S] |
| Maturity | Pre-1.0 APIs; crates versioned separately | Mature 3.x ABI; C callback-heavy API |

Sources: [FreeRDP 3.22](https://freerdp.com/2026/01/28/3_22_0-release), [3.23](https://freerdp.com/2026/02/25/3_23_0-release), [3.24](https://freerdp.com/2026/03/13/3_24_0-release), [3.25](https://www.freerdp.com/2026/04/23/3_25_0-release), [3.23 CVEs (Phoronix)](https://phoronix.com/news/freerdp-3.23), [3.33 (Phoronix)](https://phoronix.com/news/FreeRDP-3.33), [3.29 Fedora bug](https://bugzilla.redhat.com/show_bug.cgi?id=2499994), [IronRDP repo](https://github.com/Devolutions/IronRDP).

### 2.2 Feature matrix

Legend: Y = supported per source; P = partial / unverified; N = not found; **Gap** = redesk must build or wait.

| Feature (redesk v1 need) | IronRDP | FreeRDP 3 (via FFI) | Note |
|---|---|---|---|
| NLA / CredSSP (NTLM) | Y [S] | Y [K] | |
| Kerberos | Y (via sspi) [S] | Y [K] | Windows: use OS SSPI either way |
| TLS + cert validation hook | P [K] | Y (VerifyCertificateEx callback) [K] | Hook required for TOFU/pinning UI |
| RD Gateway (HTTP/WS, MS-TSGU) | Y (RDCleanPath + TSGU) [S] | Y (http/rpc/websocket) [K] | Remmina §5.1 confirms FreeRDP gateway modes |
| AAD / Entra / AVD auth | N [S] (not listed) | P: GetAccessToken callback; Remmina uses sso-mib broker + WebKit fallback [S] | redesk: Windows WAM (`windows` crate) for token [K] |
| Auto-reconnect | N [S] | Y (app-level in Remmina; lib-level possible) [K] | Build in redesk; disable when SSH tunnel used is a choice (Remmina disables, redesk should not) |
| Clipboard text | P [S] | Y [K] | |
| Clipboard image (PNG/DIB) | P [S] | Y [K] | |
| Clipboard FILE both directions | **Gap** [S] (not listed) | Y on FreeRDP3 [S via Remmina §5.1] | Major gap in IronRDP |
| GFX progressive / RFX | P (PDUs provided) [S] | Y [K] | |
| H.264 AVC420/444 | **Gap** (not mentioned) [S] | Y; decoder plug-in (OpenH264 / FFmpeg / MF — verify Windows MF) [K] | Decode must be done by client |
| Display Control (dyn resize) | Y [S] | Y (disp DVC) [S via Remmina] | |
| Multi-monitor | **Gap** (not mentioned) [S] | Y [S via Remmina] | |
| Audio out (rdpsnd) | Y [S] | Y [S] | |
| Audio in (audin) | N/P | Y [S] | Defer (YAGNI for v1 unless required) |
| Drive redirection (rdpdr) | **P/Gap** (device redirection listed, drive not confirmed) [S] | Y [S] | |
| Printer | N | Y [S] | Defer |
| Smartcard | Y [S] | Y [S] | Defer to v1.1 |
| USB (urbdrc) | N | Y [S] | Defer |
| RAIL (RemoteApp) | **Gap** [S] | N in Remmina; FreeRDP has RAIL lib [K] | Defer; Remmina lacks it too |
| RDPEI touch | **Gap** [S] (alt. input listed only) | Stub in Remmina [S] | Defer; Windows-only touch later |
| Unicode keyboard | **Gap / P** [S] | Y (unicode mode) [S] | Needed for non-US layouts |
| Pointer / cursor | P [K] | Y [K] | |

**Verdict:** IronRDP has 6+ gaps on the v1 list (multimon, file clipboard, H.264 decode path, drive redirect, auto-reconnect, unicode input) plus no AAD path. FreeRDP covers all of them.

### 2.3 Gap effort (estimates, my judgement, not measured)

If IronRDP chosen as core:

| Gap | Est. effort | Risk |
|---|---|---|
| Multi-monitor (GFX + monitor layout PDUs) | 2–3 wk | Medium |
| Clipboard image + FILE (CLIPRDR file streams) | 3–4 wk | High (delayed rendering, file streams) |
| H.264 decode integration (MF + GFX surface mapping) | 2–3 wk | Medium |
| Drive redirection (rdpdr fs) | 3–4 wk | High |
| AAD/AVD auth | 2–3 wk | High (token broker, Microsoft-side changes) |
| Auto-reconnect + session resume | 1–2 wk | Medium |
| Unicode input, pointer, misc | 1–2 wk | Low |
| **Total** | **~3–4 months** single engineer | Upstream may accept PRs (Devolutions is responsive [K]) |

If FreeRDP 3 chosen: FFI wrapper + build integration **~3–5 wk**, then the same gaps are mostly plumbing (callbacks → Rust channels). Remaining work: H.264 decode path, AAD broker, reconnect policy.

### 2.4 FreeRDP as engine: build & license notes

- **Build:** CMake + MSVC. Disable: FFmpeg (LGPL), SDL/X11/Cairo/Wayland clients, server, Kerberos (use SSPI), WebKit. Keep: client core, GFX, cliprdr, rdpsnd, rdpdr, disp, MF/OpenH264 decode (verify MF support flag in `CMakeLists`). Produce a static `freerdp.lib` + `winpr.lib` or DLL set [K].
- **OpenSSL:** OpenSSL 3.x is Apache-2.0 — compatible. Build from vcpkg `openssl` port (static triplet `x64-windows-static-md` or similar) [K]. Alternatively `schannel` on Windows (FreeRDP supports SChannel builds? verify [K]).
- **Static vs dynamic:** Static linking is fine license-wise (Apache-2.0 requires NOTICE + license text). Static simplifies distribution (single exe + MSIX). Prefer static for v1.
- **Apache-2.0 compat:** Apache-2.0 compatible with MIT, Apache, BSD, ISC. Incompatible with GPL-2.0-only; GPL-3 combination is not allowed by policy anyway. Watch: bundled files under LGPL-2.1+, OFL-1.1, HPND [S] — **run license scan (cargo-about + a C-scan such as ScanCode) on the FreeRDP tree before adoption.**
- **FFI risk:** FreeRDP callbacks run on its own threads; Rust side must marshal to a tokio channel. Keep the unsafe surface in one crate (`redesk-rdp-sys` + `redesk-rdp`). Consider a thin C shim that exposes a poll/event API to avoid raw callback soup.
- **FreeRDP-as-fallback:** Not needed if FreeRDP is the primary. If IronRDP becomes primary later, keep FreeRDP only as a fallback behind the same trait for rare server quirks. Maintaining two engines doubles CVE patching — **YAGNI: do not run both in v1**.

### 2.5 Recommended architecture

```
redesk-core (Rust)  -- sessions, profiles, reconnect policy, UI-agnostic
  └─ trait RdpEngine
       ├─ redesk-rdp-freerdp   (v1: FreeRDP 3 FFI, C shim)
       └─ redesk-rdp-ironrdp   (later: swap after parity)
```

Engine trait keeps the swap cheap. Do not design the trait around FreeRDP callbacks; design around events (frame, clipboard, resize, auth-request, cert-verify).

---

## 3. VNC / RFB in Rust

### 3.1 Crates

| Crate | License | Role | Status |
|---|---|---|---|
| **vnc-rs** (HsuJv) | MIT OR Apache-2.0 [S] | Async client (tokio) | 0.5.3 latest seen [S]; no 2026 news found; likely single maintainer [K] |
| rustvncserver | Apache-2.0 [S] | Server lib (1.x–2.x) | Not needed for client |
| rfb-encodings | Apache-2.0 [S] | Encoders (server-side mostly) | Not a client |
| libvncclient | LGPL-2.1 [K] | — | **Forbidden** by policy |

Sources: [vnc-rs repo](https://github.com/HsuJv/vnc-rs), [vnc-rs docs](https://docs.rs/crate/vnc-rs/latest), [rustvncserver](https://docs.rs/crate/rustvncserver/latest/source/src/lib.rs).

### 3.2 Encoding & auth coverage

| Item | vnc-rs | Own impl effort |
|---|---|---|
| Raw | Y [S] | trivial |
| CopyRect | Y [S] | trivial |
| Hextile | P [K] | 0.5 wk |
| ZRLE (zlib, tiles) | Y [S] | 1 wk (flate2 MIT/Apache) |
| Tight (zlib + JPEG) | Y [S] | 1.5 wk (JPEG via `jpeg-decoder`/`zune-jpeg`) |
| Cursor pseudo-encoding | P [K] | 0.5 wk |
| ExtendedDesktopSize (resize) | P [K] | 0.5 wk |
| VNC auth (DES challenge) | P [K] | 0.5 wk (DES: `des` crate, MIT/Apache) |
| VeNCrypt / TLS | P [K] | 1 wk (rustls) |
| RA2 / RealVNC | N [K] | Defer (proprietary-ish, low ROI) |
| Apple ARD (macOS Screen Sharing) | N [K] | 1–2 wk (DH + AES) — **macOS phase** |
| Clipboard (ext.) | P | 0.5 wk |

Own RFB core estimate: **~3–4 wk** including tests against TigerVNC/x11vnc/TightVNC servers (real servers, no mocks, per policy).

### 3.3 Recommendation

Rank:
1. **Own thin RFB client, borrowing from vnc-rs (dual-licensed, can copy with attribution).** Reason: RFB is stable and small; vnc-rs is single-maintainer with thin auth/encoding breadth; owning the state machine removes abandonment risk and fits redesk's event model.
2. vnc-rs as base if a 1-week interop spike passes (ZRLE/Tight against TigerVNC + RealVNC + macOS). Lower initial effort (~1–2 wk) but a forked dependency.
3. Reject: libvncclient (LGPL), any Remmina code (GPL).

---

## 4. SSH

### 4.1 Candidates

| Lib | License | Stack | Verdict |
|---|---|---|---|
| **russh** (Eugeny / warp-tech fork line) | Apache-2.0 [K] | Pure Rust, tokio, no OpenSSL | **Rank 1** |
| russh-sftp | MIT/Apache [K] | SFTP on russh | Rank 1 for SFTP (v1.1) |
| ssh2 crate | MIT OR Apache-2.0 [K] | Rust binding to libssh2 | Rank 2; sync-ish, C dep |
| libssh2 | BSD-3-Clause [K] | C | Acceptable license; not needed if russh |
| libssh | **LGPL-2.1** [K] | C | Reject for policy/static-link friction |

Sources: [russh repo](https://github.com/Eugeny/russh), [russh releases (warp-tech)](https://github.com/warp-tech/russh/releases), [russh 0.65.0 docs](https://docs.rs/crate/russh/0.65.0), [Debian tracker rust-russh](https://tracker.debian.org/pkg/src:rust-russh).

**Activity [S]:** russh 0.6x line active through 2026; Debian packaging shows 0.65.1 with 0.65.2 available (Nov 2026). Multiple 2026 security advisories fixed in 0.60.x–0.65.x (pre-auth DoS in kbd-interactive, CryptoVec capacity growth, agent-related). **Pin a version; subscribe to advisories; expect frequent minor bumps.**

### 4.2 Feature check

| Need | russh | Note |
|---|---|---|
| Password, kbd-interactive | Y [K] | |
| Pubkey ed25519 / RSA-SHA2 | Y [K] | Reject SHA-1 ssh-rsa by default |
| OpenSSH certificates | P [K] | Not confirmed in 2026 sources — verify |
| Agent: Windows OpenSSH named pipe | Y [S] | `connect_named_pipe` in agent client (0.57.1+ docs) |
| Agent: Pageant | Y [S] | `connect_pageant` (0.57.1+ docs); separate `pageant` crate 0.2.1 also exists [S] |
| known_hosts, SHA-256 fingerprints | P [K] | Build redesk UI on SHA-256 regardless (Remmina shows MD5 — do not copy) |
| Local port forward | Y [K] | `channel_open_direct_tcpip` |
| Remote port forward | Y [K] | `tcpip_forward` |
| ProxyJump | Build [K] | Chain via direct-tcpip channel; no native helper assumed |
| ssh_config parse | Crate needed [K] | e.g. `ssh2-config` (verify maintenance) — defer if YAGNI |
| SFTP | russh-sftp [K] | v1.1 per Remmina parity; optional for v1 |

Sources for agent: [russh agent client docs](https://docs.rs/crate/russh/0.57.1/source/src/keys/agent/client.rs), [pageant crate namedpipes](https://docs.rs/crate/pageant/0.2.1/source/src/namedpipes.rs).

**Effort:** SSH session + auth + known_hosts + local/remote forward + ProxyJump: **~2–3 wk.** SSH tunnel for RDP/VNC reuses the same stack (direct-tcpip to target) — this is the key reuse point.

---

## 5. Terminal emulation (SSH shell)

| Option | License | Headless? | Verdict |
|---|---|---|---|
| **alacritty_terminal** | Apache-2.0 [K] | Yes (grid + VT via `vte`) | **Rank 1.** No semver guarantees on crate API [K] — pin version |
| vte (parser only) | Apache-2.0 OR MIT [K] | Yes | Use if building own grid (more work) |
| wezterm-term | MIT [K] | Yes | Rank 2; often git-dep, not stable on crates.io [K] |
| termwiz | MIT [K] | Yes | Broader; heavier |
| Microsoft Terminal control | MIT [K] | Embedding = XAML islands + C++/WinRT | **Reject for v1** — integration cost far above value; ConPTY is for local shells, not SSH VT streams |

**Architecture:** VT bytes from russh channel → alacritty_terminal grid → native renderer (DirectWrite/Direct2D on Windows, CoreText on macOS later). Renderer is custom: no open terminal widget to reuse cheaply [K].

Effort: emulator integration + renderer MVP **~3–4 wk**.

---

## 6. Support crates

| Concern | Pick | License | Notes |
|---|---|---|---|
| Async runtime | **tokio** | MIT [K] | Standard |
| TLS | **rustls** | Apache-2.0/MIT/ISC [K] | Used by VNC VeNCrypt, gateway TLS, WSS |
| Crypto provider | **aws-lc-rs** (default in rustls ≥0.23) | ISC OR Apache-2.0 [K] | Needs C build (cmake/NASM on Windows) — check build time; `ring` is simpler build but maintenance-lighter [K] |
| Windows cert trust | rustls-platform-verifier | MIT/Apache [K] | Uses Windows cert store; needed for corp CAs |
| schannel / native-tls | — | MIT/Apache [K] | Only if FreeRDP built on SChannel. Avoid for SSH/VNC |
| Credentials | **keyring** v3 | MIT OR Apache-2.0 [K] | Windows Credential Manager, macOS Keychain. Verify v3 feature flags |
| Win APIs | **windows** (microsoft/windows-rs) | MIT OR Apache-2.0 [K] | SSPI, Media Foundation, WAM, D3D11, DPAPI |
| H.264 decode (Windows v1) | **Media Foundation H.264 MFT** | OS-provided [K] | HW via D3D11 DXVA; no extra license; aligns with FreeRDP GFX output |
| H.264 decode (fallback) | openh264 | Source BSD-2 [S]; Cisco **binary** has separate terms [S] | See below |
| H.264 decode (macOS) | VideoToolbox | OS-provided [K] | Macos phase |

**openh264 / Cisco licensing [S]:**
- Source: Simplified BSD. Cisco binary: patent coverage only when the Cisco-built binary is downloaded separately by the end user, not bundled or combined with third-party software [S].
- Building from source does **not** inherit Cisco's royalty coverage — redesk would carry AVC patent exposure [S].
- If used: runtime-download Cisco's binary on demand, show required attribution ("OpenH264 Video Codec provided by Cisco Systems, Inc."), never bundle it [S].
- **Conclusion:** Media Foundation as primary on Windows; openh264 only as optional runtime-download fallback (YAGNI: probably skip in v1).

Sources: [OpenH264 (Wikipedia)](https://en.wikipedia.org/wiki/OpenH264), [Debian copyright for Cisco binary](https://metadata.ftp-master.debian.org/changelogs/main/o/openh264/stable_libopenh264-cisco7.copyright), [Cisco AVC patent license text (ScanCode)](https://scancode-licensedb.aboutcode.org/cisco-avch264-patent.LICENSE), [webrtcHacks on Cisco OpenH264](https://webrtchacks.com/cisco-openh264/).

---

## 7. License table

| Component | License | Compatible with Apache-2.0 redesk? | Notes |
|---|---|---|---|
| IronRDP | MIT OR Apache-2.0 [S] | Yes | |
| FreeRDP 3 | Apache-2.0 [S] | Yes | Bundled LGPL-2.1+ / OFL / HPND files [S] — audit; exclude LGPL pieces |
| FreeRDP 2 | Apache-2.0 relicense not applicable | — | Do not use; old GPL history [S: Red Hat bug 917016] |
| vnc-rs | MIT OR Apache-2.0 [S] | Yes | |
| libvncclient / gtk-vnc | LGPL-2.1 [K] | **No (policy)** | Reject |
| russh | Apache-2.0 [K] | Yes | |
| russh-sftp | MIT/Apache [K] | Yes | |
| ssh2 / libssh2 | MIT-OR-Apache / BSD-3 [K] | Yes | |
| libssh | LGPL-2.1 [K] | **No (policy)** | Reject |
| alacritty_terminal / vte | Apache-2.0 / Apache-MIT [K] | Yes | |
| wezterm-term / termwiz | MIT [K] | Yes | |
| Microsoft Terminal | MIT [K] | Yes (but not used) | |
| tokio, rustls, keyring, windows-rs | MIT/Apache/ISC [K] | Yes | |
| aws-lc-rs | ISC OR Apache [K] | Yes | |
| OpenSSL 3 | Apache-2.0 [K] | Yes | |
| openh264 source | BSD-2 [S] | Yes | Cisco binary: separate terms [S] |
| FFmpeg | LGPL/GPL [K] | **Avoid** (LGPL build flags) | Do not link |
| Remmina | GPL-3 [K] | **No** | Reference only, no code |

---

## 8. Risk list

| # | Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|---|
| R1 | FreeRDP CVE churn (multiple/month in 2026) forces emergency bumps | High | High | Pin + monthly patch cycle; automated release watch |
| R2 | FreeRDP bundled LGPL files slip into a "permissive-only" build | Medium | High | Build-time license scan in CI; allow-list |
| R3 | IronRDP pre-1.0 API churn if adopted early | High | Medium | Trait boundary (§2.5) |
| R4 | IronRDP gaps (file clipboard, multimon, drive, H.264) larger than estimated | Medium | High | Do not pick as v1 core |
| R5 | vnc-rs single-maintainer abandonment | Medium | Medium | Own RFB core |
| R6 | russh security advisories (2026, multiple) | High | Medium | Pin; advisory watch; fuzz pre-auth paths |
| R7 | Cisco OpenH264 patent exposure if bundled/source-built | Medium | High | Do not bundle; MF first |
| R8 | FreeRDP FFI memory/thread-safety bugs (callbacks from C threads) | Medium | High | One unsafe crate; channel marshalling; fuzz via real servers |
| R9 | No official FreeRDP vcpkg port; OpenSSL build friction on Windows | High | Medium | Own CMake build script; pin OpenSSL build |
| R10 | Microsoft AAD/AVD auth path changes (WAM, SSO broker) | Medium | Medium | Isolate behind auth trait; ship password/NLA first |
| R11 | aws-lc-rs C build time on Windows CI | Medium | Low | Cache; or `ring` |
| R12 | alacritty_terminal API breaks between versions | Medium | Low | Pin; wrapper module |

---

## 9. Unresolved questions

1. **FreeRDP Windows H.264 decode:** does FreeRDP 3.33 ship a Media Foundation decoder on Windows? Not verified. Affects §2.2 and §6. Need to read FreeRDP `CMakeLists.txt` / `winpr` MF sources.
2. **FreeRDP vcpkg:** no official port found — confirm against current vcpkg registry before deciding on build approach.
3. **IronRDP 2026 status:** last release date, whether clipboard FILE and multimon are on roadmap, and whether Devolutions accepts external PRs. Need repo issues/releases check.
4. **russh OpenSSH certificate support and known_hosts API:** not confirmed in 2026 sources.
5. **vnc-rs 2026 activity:** commit/release dates not checked; maintainer count unknown.
6. **Apple ARD and VeNCrypt coverage in vnc-rs:** not verified.
7. **AAD/AVD on Windows:** WAM vs Devolutions-style broker feasibility not researched; needs separate spike.
8. **ssh_config parser crate choice and maintenance:** not searched.
9. **Microsoft Terminal embedding:** verdict based on architecture reasoning, not a prototype.
10. **Per-file FreeRDP license audit:** not done; the "LGPL-2.1+ files" finding is a snippet, not a full scan.
11. **Effort estimates (§2.3, §3.2, §4.2, §5):** my judgement, not measured. Validate with a 1–2 day spike per area before planning sprints.

---

## Concerns/Blockers

- Web research capped at 5 calls; many items are [K] (prior knowledge). Verify before committing to a dependency.
- Snippet-level evidence only for IronRDP feature list (fetched README, not source code). Gap list may be incomplete in both directions.
- Path note: report written to the plan's `research/` subfolder per task instruction; the hook-provided default reports path was not used.

**Status:** DONE_WITH_CONCERNS

**Summary:** Pick FreeRDP 3 via FFI as RDP engine behind a Rust trait (Apache-2.0, covers full Remmina feature bar; IronRDP lacks multimon, file clipboard, H.264 path, drive redirect, AAD). Own thin RFB client (vnc-rs as reference). russh for SSH (pure Rust, Apache-2.0, Windows agent named pipe + Pageant). alacritty_terminal for emulation. Media Foundation for H.264 decode; no bundled Cisco openh264. Reject libssh, libvncclient, Microsoft Terminal embedding. Full verification of [K] items needed before dependency lock-in.

**Concerns/Blockers:** See Concerns section above and §9 unresolved questions (notably FreeRDP Windows MF decode, IronRDP 2026 activity, russh cert support).
