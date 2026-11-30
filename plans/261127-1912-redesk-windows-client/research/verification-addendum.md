# Verification addendum (lead, 2026-11-27)

Direct source checks overriding researcher [K]/stale claims.

## IronRDP — verified from shallow clone of github.com/Devolutions/IronRDP (HEAD 2026-11-26 "fix(rdpdr): never create a missing drive root (#2537)")
- Workspace license: `MIT OR Apache-2.0`. Meta crate `ironrdp` v0.17.0. No GPL in crate manifests.
- Present crates (selection): connector, session, tokio, tls, cliprdr (+ `cliprdr-native` w/ `windows/`, `macos.rs`), rdpdr (+ `rdpdr-native` w/ `windows/`), rdpsnd (+ `rdpsnd-native`: cpal, capture/MS-RDPEAI), displaycontrol, egfx (AVC420/AVC444 PDUs + decode), **egfx-native = Media Foundation H.264 decoder on Windows** (`windows` 0.62, `Win32_Media_MediaFoundation`), mstsgu (RD Gateway / MS-TSGU), rail (RemoteApp wire protocol), rdpei (touch), rdpemt + rdpeudp (multitransport/UDP), rdpfile (.rdp parsing), rdpeusb, rdpecam, rdpewa (webauthn), w365, rdcleanpath, input, graphics.
- Connector: `entra.rs` (Entra ID/AAD assertion flow), `auto_reconnect_cookie`, `monitor_layout: Option<gcc::ClientMonitorData>` (multimon).
- cliprdr: `pdu/file_contents.rs`, `chunked_fetch.rs` ⇒ file clipboard at protocol level.
- Rust MSRV in egfx-native: 1.94.
- NOT verified: completeness/quality of each crate (RAIL client UX, gateway websocket, Entra interactive token acquisition — likely needs host-provided token/WAM), Kerberos via sspi-rs.

⇒ **Decision change**: RDP engine = IronRDP (pure Rust, permissive). FreeRDP dropped from v1 (C toolchain, bundled LGPL/OFL/HPND files to audit). Keep protocol-agnostic `Session` trait only; no separate RdpEngine abstraction (YAGNI).

## uniffi — verified via `git ls-remote`
- mozilla/uniffi-rs latest tag v0.33.0.
- ~~NordSecurity/uniffi-bindgen-cs latest `v0.9.2+v0.28.3`~~ **CORRECTED 2026-11-27 (red team)**: earlier check used lexicographic `tail`; with `sort -V` the latest tag is **`v0.12.0+v0.32.0`** (also v0.11.x+v0.31.0, v0.10.0+v0.29.4). v0.11.0 fixed async foreign-future races, suspended callback futures, and managed exceptions escaping callback interfaces. ⇒ Pin workspace **uniffi = 0.32.x** + uniffi-bindgen-cs **v0.12.0+v0.32.0**. Swift generator ships in uniffi itself.

## Additional IronRDP facts (verified 2026-11-27, red team follow-up)
- `ironrdp-mstsgu` (RD Gateway) hard-depends on `hyper` (client, http1) + `hyper-util` + `sspi` (`network_client` ⇒ reqwest edge). Its `rustls` feature = `ironrdp-tls/rustls` = aws-lc-rs provider (`ironrdp-tls` offers `rustls-ring`, but mstsgu does not expose it).
- `ironrdp-egfx-native` Media Foundation decoder = `CoCreateInstance(CLSID_MSH264DecoderMFT)`, no D3D manager ⇒ **software decode**, NV12→RGBA on CPU. HW decode = redesk-owned work.
- `ironrdp-connector/src/entra.rs`: "Token acquisition and proof-of-possession signing belong to the caller."
- Fallback if cs generator blocks: hand C ABI (`extern "C"`) + csbindgen/P-Invoke for Windows only; Swift still via uniffi.

## Remmina source facts used
- See plans/reports/rea-261127-1858-remmina-reverse-engineering.md (feature bar + weaknesses to avoid).
