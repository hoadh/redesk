# Run integration tests

**Goal:** run protocol integration tests against real test servers.
**Status:** test servers and CI jobs exist. VNC live tests exist (see [run VNC integration tests](./run-vnc-integration-tests.md)). RDP and SSH tests are not written yet. The commands below are the contract CI uses.

## Linux: test servers (Docker)

Test servers run on Linux only. GitHub Windows runners cannot run Linux containers.

1. Start the servers from the repo root:

   ```bash
   docker compose -f tests/servers/compose.yml up -d --build --wait
   ```

   Must be healthy in under 3 minutes (CI timeout).

2. Run the tests (from `core/`):

   ```bash
   REDESK_TEST_SERVERS=1 cargo test --workspace --exclude platform-windows -- --include-ignored
   ```

3. Stop the servers:

   ```bash
   docker compose -f tests/servers/compose.yml down
   ```

### Endpoints (loopback only)

| Service | Host endpoint | Source |
|---|---|---|
| RDP (xrdp) | `127.0.0.1:13389` | `tests/servers/rdp/compose.yml` |
| SSH | `127.0.0.1:12222` | `tests/servers/ssh/compose.yml` |
| VNC | `127.0.0.1:15900`-`15908` (nine variants) | `tests/servers/vnc/compose.yml` |

Credentials in these servers are **test-only**. GPL servers (xrdp, x11vnc) are fixtures only, never linked or shipped (ADR 0005).

## Windows 11: client e2e and UI

Runs on the self-hosted Win11 lab runner only (`self-hosted, win11-lab`), and only when the repository variable `WIN11_LAB_READY` is `true`. See [lab setup](./set-up-windows-test-lab.md).

```powershell
$env:REDESK_TEST_WIN = "1"
cd core
cargo test --workspace --all-features -- --include-ignored
```

Required machine environment variables (set once by the lab admin, never in the repo):

| Variable | Used by |
|---|---|
| `REDESK_LAB_RDP_HOST` | `tools/ci/setup.d/10-enable-rdp-nla-test-user.ps1` |
| `REDESK_LAB_RDP_USER` | same |
| `REDESK_LAB_RDP_PASSWORD` | same |

The setup script checks the OS build (>= 22000), the three variables, and TCP 3389 on the lab host. It does not create the test user. Lab setup does that.

## Run the CI jobs locally

Not supported. Use the commands above. CI jobs are defined in `.github/workflows/ci.yml`.

## Troubleshooting

| Symptom | Fix |
|---|---|
| `--wait` times out | `docker compose ... logs --no-color` and fix the failing service |
| Ports 13389, 12222, 15900-15908 in use | Stop the conflicting process; ports are fixed in compose files |
| `REDESK_LAB_*` missing | Lab admin sets machine env vars; see the lab how-to |

## Related

[Build from source](./build-from-source.md), [set up the Windows test lab](./set-up-windows-test-lab.md)
