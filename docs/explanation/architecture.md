# System architecture

**Type:** Explanation. **Status:** Skeleton (Phase 01). Crates are stubs; the runtime flow below is the design target, not built code.

## Shape

redesk is a Rust core behind one FFI seam, with a WinUI 3 (C#) shell on Windows.

```
apps/windows (WinUI 3, C#)
      |  uniffi (generated C# bindings, ADR 0002)
      v
core/crates/redesk-ffi  (the only exported seam)
      |
      +--> redesk-rdp, redesk-vnc, redesk-ssh     protocol crates
      +--> redesk-term                            terminal emulation
      +--> platform-windows (cfg windows)         Win32, D3D11 presenter (ADR 0003)
      +--> redesk-secrets                         Credential Manager (ADR 0004)
      +--> redesk-core                            domain types, traits, policy
```

## Crate dependency direction

| Crate | May depend on | Must not depend on |
|---|---|---|
| `redesk-ffi` | all workspace crates; `platform-windows` only for `cfg(windows)` | - |
| `redesk-rdp`, `redesk-vnc`, `redesk-ssh`, `redesk-term` | `redesk-core` | `redesk-ffi`, `platform-windows`, each other (unless ADR) |
| `platform-windows` | `redesk-core` (+ Windows-only native crates) | `redesk-ffi`, protocol crates |
| `redesk-core` | `redesk-secrets` | any protocol crate |
| `redesk-secrets` | none (workspace only) | - |

Rule: **never `core -> protocol`.** The domain crate defines traits; protocol crates implement them.
Enforced by review and CODEOWNERS only. No automated check exists yet (TODO: add a `cargo metadata` edge check to CI).

Current stubs match this table (verified 2026-11-27): `redesk-core -> redesk-secrets`; protocol crates -> `redesk-core`; `platform-windows -> redesk-core`; `redesk-ffi -> all`.

## Boundaries

- **Protocol I/O** runs on Tokio threads in Rust. Callbacks into C# fire on those threads.
- **UI** runs on the WinUI dispatcher. C# never touches XAML from a callback. Events go through a channel and one `DispatcherQueue` drain (ADR 0002).
- **Rendering**: Rust decodes and composes frames; a D3D11 presenter in `platform-windows` presents them (ADR 0003). H.264 decode in v1 is software (Media Foundation via IronRDP `egfx-native`; ADR 0001).
- **Secrets** live in Windows Credential Manager, `CRED_PERSIST_LOCAL_MACHINE`, never roaming (ADR 0004).
- **Panics** never cross the FFI boundary. Every `extern "system"`, COM method, and thread entry runs in `panic_guard` (ADR 0002).

## Why this split

- The core stays portable so a later macOS client can reuse it (see [overview](../project/overview-pdr.md)).
- Only `redesk-ffi` and `platform-windows` may use `unsafe` (see [code standards](../reference/code-standards.md)).
- Protocol crates can change or be replaced without touching the UI.

## Related

- Decisions: [decisions/](./decisions/) (ADRs 0001-0005, 0007)
- Layout and naming: [codebase summary](../reference/codebase-summary.md)
- Plan phases that build this: `plans/261127-1912-redesk-windows-client/` (repo-local planning files)
