# ADR 0008: MPL-2.0 exception for uniffi

**Status:** Accepted (2026-11-28, user-approved). Amends [ADR 0005](0005-license-policy-clean-room.md) rule 3.

## Context

The FFI seam ([ADR 0002](0002-ffi-uniffi-0-32.md)) uses uniffi 0.32.2 and uniffi-bindgen-cs v0.12.1+v0.32.2. The license gate rejected six crates on first build:
`uniffi`, `uniffi_core`, `uniffi_internal_macros`, `uniffi_macros`, `uniffi_meta`, `uniffi_pipeline`. All are `MPL-2.0`.
The C# generator (uniffi-bindgen-cs) is MPL-2.0 too, and its templates end up in the generated `redesk.cs`.
The plan and the red-team review assumed uniffi was permissive. It is not.

Fallback considered: a hand-written `extern "C"` facade with csbindgen (MIT). Cost 1.5-2 weeks. It would drop the async, callback, and exception glue that G1 already validated. A later Swift client would still need uniffi or a hand-written C header.

## Decision

- Allow `MPL-2.0` **only** for the six uniffi crates listed above, through `[[licenses.exceptions]]` in `core/deny.toml`. MPL-2.0 stays denied for every other crate.
- Use uniffi **unmodified**. Any patch to uniffi goes upstream first. A local fork needs a new ADR.
- Treat the generated C# bindings (`apps/windows/src/Redesk.Core.Bindings/Generated/`) as possibly MPL-covered files. They are generated at build time from public sources, so the source is always available: the uniffi crates on crates.io, the uniffi-bindgen-cs tag, and our own Rust sources. We do not commit them.

## Obligations (MPL-2.0 is file-level copyleft)

1. Do not modify MPL-licensed files. If we ever do, publish the modified files under MPL-2.0.
2. Release artifacts list uniffi and uniffi-bindgen-cs, with MPL-2.0 and source links, in the third-party notices (P12 release pipeline).
3. Our own code stays `MIT OR Apache-2.0`. MPL-2.0 does not extend to files that only link to MPL code.

## Consequences

- Supply-chain CI is green with the exception in place. A new MPL crate still fails the gate.
- Bumping the uniffi version means rechecking the crate list. The exception names crates, not versions.
- `NOTICE` mentions the exception.
