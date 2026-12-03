# Run VNC integration tests

**Goal:** run the live VNC tests against the Docker servers in `tests/servers/vnc`.
**Use when:** you change `core/crates/redesk-vnc` or the trust and credential code in `redesk-core`.
**Background:** [VNC session](../explanation/vnc-session.md) (the behaviour these tests check).

## Prerequisites

- Docker with Compose v2.
- Rust toolchain from `rust-toolchain.toml`.
- Ports 15900-15908 free on `127.0.0.1`.

## Steps

1. Start the nine VNC servers from the repo root:

   ```powershell
   docker compose -f tests/servers/vnc/compose.yml up -d --build --wait
   ```

   ```bash
   docker compose -f tests/servers/vnc/compose.yml up -d --build --wait
   ```

2. Enable the live tests and run them from `core/`:

   ```powershell
   cd core
   $env:REDESK_TEST_SERVERS = "1"
   cargo test -p redesk-vnc -- --include-ignored
   ```

   ```bash
   cd core
   REDESK_TEST_SERVERS=1 cargo test -p redesk-vnc -- --include-ignored
   ```

   Without `REDESK_TEST_SERVERS=1` the live tests return early and print `skipped`. They still count as passed.

3. Run one live file only (optional):

   ```bash
   REDESK_TEST_SERVERS=1 cargo test -p redesk-vnc --test tigervnc_integration -- --include-ignored
   ```

4. Stop the servers:

   ```bash
   docker compose -f tests/servers/vnc/compose.yml down
   ```

## Servers and ports

All servers bind to `127.0.0.1`. The image is Ubuntu 24.04 with TigerVNC 1.13.1 and x11vnc (GPL, test fixtures only; ADR 0005).

| Port | `SECURITY` | Used for |
|---|---|---|
| 15900 | `None` | None with `auth = "none"` |
| 15901 | `VncAuth` | VNC auth through a tunnel or opt-in; wrong password |
| 15902 | `TLSVnc` | Anonymous TLS only: refusal test |
| 15903 | `X509Vnc` | VeNCrypt X509 with a VNC password |
| 15904 | `X509Plain` | VeNCrypt X509 with user and password (test CA as extra root) |
| 15905 | `X509None` | VeNCrypt X509 without authentication |
| 15906 | `Plain` | VeNCrypt Plain (256): refusal test |
| 15907 | `X11VNC` | x11vnc, no auth: cursor and Tight cross-check |
| 15908 | `TLSVnc,VncAuth` | TigerVNC default offer: VeNCrypt restart test |

The test X509 CA is in `tests/servers/vnc/pki/`. Its private key was discarded. The test password is set in `entrypoint.sh`.

TigerVNC blocks a client after a few failed logins. The tests fail logins on purpose, so the fixture starts TigerVNC with `-BlacklistThreshold 1000000`.

| Test file | Servers needed | Checks |
|---|---|---|
| `handshake_scripted`, `vencrypt_tls_scripted` | No | Scripted servers over in-memory streams |
| `recorded_streams` | No | Replay of recorded streams |
| `decoder_roundtrip`, `corpus_smoke`, `keysym_table`, `quality_presets_table` | No | Encoders, corpus mutations, pinned tables |
| `tigervnc_integration` | Yes (`--include-ignored`) | Auth matrix, trust, downgrade through a switching proxy, resize under 1 s |
| `golden_frames` | Yes (`--include-ignored`) | Forced encodings against fixture hashes or PSNR >= 35 dB; x11vnc cross-check |

## Tip: build output on another drive

A full build of the workspace with all features takes tens of gigabytes. If the system drive is short on space, point Cargo at another drive:

```powershell
$env:CARGO_TARGET_DIR = "D:\redesk-target"
```

## Troubleshooting

| Symptom | Fix |
|---|---|
| `--wait` times out or a port is busy | Stop the process on that port. Ports are fixed in `compose.yml`. |
| `tigervnc_integration` fails with `ConnectFailed` on a wrong password | The server image is older than the fixture. Rebuild with `--build`. The fixture disables TigerVNC's login blacklist. |
| `skipped: set REDESK_TEST_SERVERS=1` in the output | The variable is not set in this shell. |
| Golden or recording tests fail after a decoder change | Check the diff first. Re-record only if the change is intended: `REDESK_UPDATE_GOLDEN=1` (golden frames) or `REDESK_RECORD=1` (recorded streams), both with `REDESK_TEST_SERVERS=1`. |

## Related

[Run integration tests](./run-integration-tests.md) (RDP, SSH and the CI commands), [build from source](./build-from-source.md).
