# ironrdp-capability (G2a spike)

Phase 03 capability harness for [ADR 0001](../../docs/explanation/decisions/0001-rdp-engine-ironrdp.md).
Standalone cargo project (own `Cargo.lock`, own `target/`, NOT a member of `core/`). Never shipped.
Delete after Phase 06 merges.

IronRDP crates are pinned exact (`=x.y.z`, see `Cargo.toml`). Results: `plans/261127-1912-redesk-windows-client/reports/g2a-ironrdp-capability-results.md`.
Raw evidence from the dev run: `evidence/xrdp-dev-01/` (report, PNG framebuffer dumps, run log). Dependency dumps: `deps/`.

## Layout

| Path | What |
|---|---|
| `src/main.rs` | CLI, tracing to `run-<check>.log`, dispatch |
| `src/checks/c01..c13_*.rs` | one file per matrix row, each returns `CheckResult{status, evidence, notes, artifacts}` |
| `src/conn.rs` | connector driver with the async trust hook (state-machine position documented in the module docs) |
| `src/trust.rs` | pin-before-chain decision (unit tested) |
| `src/relay.rs` | in-process TCP relay: tunnel simulation, byte counters, X.224 / ClientHello parsers |
| `src/session.rs` | active-stage pump, fast-path input, deactivation-reactivation |
| `src/gfx.rs`, `src/clip_backend.rs`, `src/h264_bench.rs`, `src/wiretap.rs` | EGFX wiring, text-only cliprdr backend, SW H.264 micro-benchmark (Windows), decode-path counters |
| `src/report.rs` | markdown matrix + PNG dumps |
| `fixtures/` | synthetic `.rdp` files (no real hosts) |
| `deps/` | `cargo tree -e features` and `cargo deny` outputs, proposed deny config |

## Credentials

The password is read from env `REDESK_LAB_RDP_PASSWORD` or `--password-file <path>` (keep the file outside the repo).
`--password` on argv is refused. The password is redacted in `Debug` and never logged.

## Status vocabulary

`PASS`, `PARTIAL`, `FAIL`, `BLOCKED-LAB`, `SKIPPED`. Rows that need a Windows server (2, 4, 5, 6, 7, 8, 11, 13)
report `BLOCKED-LAB` unless `--lab` is given; the xrdp observation is kept as evidence in the row.
With `--lab` the same code runs against the Windows server with the NLA-only profile and the row gets the real status.

## Against the xrdp test server (dev machine)

```powershell
# from the repo root; xrdp container, test-only credentials from tests/servers
docker compose -f tests/servers/compose.yml up -d --wait rdp-xrdp
# optional, clipboard + visible desktop content (container-only, lost on container recreate):
docker exec -u root redesk-test-servers-rdp-xrdp-1 sh -c "apt-get update && apt-get install -y xclip"

cd spikes/ironrdp-capability
$env:REDESK_LAB_RDP_PASSWORD = "<test-only password from tests/servers/rdp/Dockerfile>"
$env:REDESK_XRDP_CONTAINER   = "redesk-test-servers-rdp-xrdp-1"   # enables xclip/xterm helpers (rows 3, 6)
cargo run --release -- --server 127.0.0.1:13389 --user redesk --check all --out evidence/xrdp-dev-01
cargo run --release -- --server 127.0.0.1:13389 --user redesk --check 1        # a single row
```

| Row | Command notes |
|---|---|
| 1 trust hook | `--check 1`: three relay runs (reject-unknown, pin-mismatch, pin-match) + cookie suppression |
| 2 downgrade | `--check 2`: mock server selects TLS-only; real xrdp selects standard security; both refused pre-TLS |
| 3 graphics | `--check 3`: RFX and bitmap-only sessions + GFX session without H.264 decoder; PNGs in `--out` |
| 4 input | `--check 4`: fast-path scancode, unicode, mouse, X1/X2, wheel, hwheel |
| 5 dynres | `--check 5`: DISPLAYCONTROL caps, resize request, reactivation (xrdp does not reactivate, see report) |
| 6 clipboard | `--check 6` with `REDESK_XRDP_CONTAINER` set: text both ways via `xclip` in the session |
| 7 pointer | `--check 7`: `pointer_software_rendering=false` so shapes arrive as `PointerBitmap` |
| 9 rdpfile | `--check 9`: fixtures in `fixtures/` |
| 10 server name | `--check 10`: relay + different TLS/SPN name, SNI read off the wire |
| 11 SW H.264 | `--check 11`: decoder micro-benchmark (needs `ffmpeg` on PATH or `REDESK_H264_STREAM=<annexb file>`) |
| 12 deps | `--check 12`: re-derives the `cargo tree` / `cargo deny` verdict (takes ~1 min) |

Unit tests: `cargo test`. Quality gates: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`.

## Against the Windows lab (Win11 / WS2025 / RDSH / domain)

Lab build-out: [docs/how-to/set-up-windows-test-lab.md](../../docs/how-to/set-up-windows-test-lab.md).
Run from a Windows client (team laptop or the self-hosted Win11 runner). Use a password file outside the repo.

```powershell
$env:REDESK_LAB_RDP_PASSWORD = (Get-Content C:\secure\lab-rdp.pw -Raw).Trim()   # or --password-file
cd spikes\ironrdp-capability
cargo build --release
$exe = ".\target\release\ironrdp-capability.exe"

# Rows 1-10, 12 against Win11 and again against WS2025 (NLA-only profile, trust hook accepts the lab cert on first use)
& $exe --lab --server win11-lab.example:3389 --user labuser --domain LAB --check all --out evidence\win11
& $exe --lab --server ws2025-lab.example:3389 --user labuser --domain LAB --check all --out evidence\ws2025

# Row 2 identity forms: run row 2 three times (separate user/domain, DOMAIN\user, UPN)
& $exe --lab --server ws2025-lab.example:3389 --user labuser --domain LAB --check 2 --out evidence\r2-split
& $exe --lab --server ws2025-lab.example:3389 --user "LAB\labuser"        --check 2 --out evidence\r2-down-level
& $exe --lab --server ws2025-lab.example:3389 --user "labuser@lab.example" --check 2 --out evidence\r2-upn

# Row 8: RDSH with a licensing server (per-user/per-device CAL), check no crash and that the session is usable
& $exe --lab --server rdsh-lab.example:3389 --user labuser --domain LAB --check 8 --out evidence\rdsh

# Row 11 (gating number): run ON the team laptop (see docs/reference/perf-reference-hardware.md),
# play a 1080p video full-screen on the lab host for the 40 s run; also run the standalone decoder benchmark:
& $exe --lab --server win11-lab.example:3389 --user labuser --domain LAB --check 11 --out evidence\h264-laptop01
```

Row 6 on Windows has no `xclip` helper: after the harness reports the channel ready, copy text on the lab host
and paste on the client by hand, or extend `c06_clipboard.rs` with a PowerShell `Set-Clipboard` driver over WinRM.
Row 13 (Kerberos) needs a `NetworkClient` that dials the KDC (TCP/UDP 88 or a KDC proxy); `c13_kerberos.rs` records the API only.
Row 5 on Windows: the resize must trigger `DeactivateAll`; confirm `reactivated=true` and the PNG shows the new size.

## Trust hook proof (rows 1 and 10)

`checks/c01_tls_trust.rs` connects through the relay and prints, per run, the wire chunks (`ms dir bytes`)
and the relay byte counters. A rejected decision shows `c2s at decision == c2s final` (zero client bytes after the
decision); an accepted pin shows client bytes only after it. TLS-only is used against xrdp (no NLA); on a lab host the same
code runs `NlaOnly`, where the first post-decision client bytes are the CredSSP token.
