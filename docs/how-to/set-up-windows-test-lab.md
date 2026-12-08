# Set up the Windows test lab

**Goal:** a Win11 lab that serves as RDP targets and as the self-hosted CI runner.
**Status: TODO for the team. The lab is not built yet.** Below is the target design. Mark each step done here as it is built.

## Target design

| VM | OS | Role |
|---|---|---|
| Runner | Windows 11 Pro 25H2 | Self-hosted GitHub runner, labels `self-hosted, win11-lab` |
| Win11 target | Windows 11 Pro 25H2 | RDP target (NLA, e2e); exact count TBD by team |
| DC | Windows Server 2025 | Domain controller |
| RDSH | Windows Server 2025 | RDP session host (RDP server target only) |
| RD Gateway | Windows Server 2025 | RD Gateway target (needed for G2b gateway checks) |

WS2025 VMs are RDP server targets only. The client runs on Win11 only.

## Certificates

- Self-signed certs for standalone targets.
- Internal CA for domain targets (DC-issued).
- Do not reuse these certs outside the lab.

## Snapshots

- Take a clean snapshot of each VM after setup.
- Runner VM: revert to the clean snapshot **weekly**. Runner state never persists between approved jobs.

## Runner

1. Register a self-hosted runner on the Runner VM with labels `self-hosted, win11-lab`.
2. Run the runner as a standard (least-privilege) user. No admin rights.
3. Jobs run only on **maintainer-approved PRs**: same-repo PRs with the `win11-lab` label, plus approval in the protected `win11-lab` environment (required reviewers). Fork PRs never run here.
4. No secrets on the runner beyond the three lab variables below.

## Machine environment variables (Runner VM)

Set once, at machine scope, by the lab admin:

| Variable | Purpose |
|---|---|
| `REDESK_LAB_RDP_HOST` | Lab RDP target host name |
| `REDESK_LAB_RDP_USER` | Lab test user name |
| `REDESK_LAB_RDP_PASSWORD` | Lab test user password (secret; never in the repo or logs) |

`tools/ci/setup.d/10-enable-rdp-nla-test-user.ps1` reads them. It fails if any is missing or if TCP 3389 on the host is unreachable.

## Checklist

- [ ] Runner VM, Win11 target, DC, RDSH, RD Gateway built (TODO)
- [ ] Certificates issued (self-signed and internal CA) (TODO)
- [ ] Clean snapshots taken (TODO)
- [ ] Runner registered with labels (TODO)
- [ ] Repository variable `WIN11_LAB_READY=true` set (Settings → Secrets and variables → Actions → Variables). Until then CI skips `integration-win11`; with no runner the job would queue and block every `main` run.
- [ ] Machine env vars set (TODO)
- [ ] `integration-win11` smoke job green (TODO)

## Related

[Run integration tests](./run-integration-tests.md), [CI design in the plan](../../plans/261127-1912-redesk-windows-client/phase-01-repo-toolchain-ci-license-docs.md)
