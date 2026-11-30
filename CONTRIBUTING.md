# Contributing to redesk

## Clean-room rule (mandatory)

- Do **not** read, copy, translate or paraphrase source code from GPL/LGPL/AGPL
  projects (Remmina, FreeRDP, TigerVNC, xrdp, x11vnc, ...) while working on redesk.
- Protocol work is based on public specifications (MS-RDP*, RFC 6143, RFC 4251-4254)
  and permissively licensed libraries only.
- GPL servers may be used **only** as dockerized test fixtures. Never link, vendor or ship them.
- New dependencies must pass `cargo deny`, `cargo vet` and the NuGet license check.

## Developer Certificate of Origin

Every commit must be signed off (`git commit -s`). By signing off you certify the
[DCO 1.1](https://developercertificate.org/).

## Commits and pull requests

- Conventional commits: `feat:`, `fix:`, `refactor:`, `test:`, `perf:`, `build:`, `ci:`, `docs:`.
- Small PRs: guideline <= ~400 changed lines (generated files excluded).
- One concern per PR. Risky features land behind a per-profile toggle.
- File size: split a file when it mixes concerns or passes ~500 lines (tests, data, generated exempt).
- CODEOWNERS review is required. `deny.toml` and `.github/workflows/` need two reviewers.

## Code rules

- Rust crates use `#![forbid(unsafe_code)]`, except `redesk-ffi` and `platform-windows`.
  Every `unsafe` block carries a `// SAFETY:` comment.
- Every `extern "system"` fn, COM method and thread entry runs inside `panic_guard`.
- C# callbacks from Rust never touch XAML directly; they go through the DispatcherQueue drain.
- No secrets in logs. Use the redaction helpers in `redesk-core`.

## Tests

- Real servers, no protocol mocks. See [docs/how-to/run-integration-tests.md](docs/how-to/run-integration-tests.md).
