# Profile schema registry

**Type:** Reference. **Snapshot:** 2026-12-02 (`[vnc]` keys of P07). **Source:** serde structs in `core/crates/redesk-core/src/` (`profile/model.rs`, `profile/rdp_settings.rs`, `profile/vnc_settings.rs`, `profile/ssh_settings.rs`, `profile/groups.rs`, `settings/app_settings.rs`, `local_state.rs`, `trust/tls_pins.rs`, `trust/fingerprint.rs`, `trust/security_memory.rs`). Rules: `profile/schema.rs`, `profile/store.rs`, `profile/validation.rs`.

Every field here belongs to the **`redesk-win`** fork (`schema_origin`). A macOS fork (`redesk-mac`) adds its own fields under its own origin. For the design, see [threat model](../explanation/threat-model.md) and [architecture](../explanation/architecture.md).

## Files

| File | Directory | Owner | Roams | Written by |
|---|---|---|---|---|
| `profiles\{uuid}.toml` | `%APPDATA%\redesk` | redesk-win | Yes | `ProfileStore::save` |
| `profiles\quarantine\` | `%APPDATA%\redesk` | redesk-win | Yes | Load (bad profile files) |
| `groups.toml` | `%APPDATA%\redesk` | redesk-win | Yes | `GroupStore` |
| `trusted-certs.toml` | `%APPDATA%\redesk` | redesk-win | Yes | `TrustStore` |
| `settings.toml` | `%APPDATA%\redesk` | redesk-win | Yes | `AppSettings::save` |
| `state.toml` | `%LOCALAPPDATA%\redesk` | redesk-win | No | `LocalState::save` and `SetWindowPlacement` |
| `known_hosts` | `%APPDATA%\redesk` | redesk-win | Yes | **Reserved (P08).** Path exists; nothing writes it. |

Paths come from `AppPaths` (`paths.rs`). `CoreConfig` can override both base directories.

## Rules

| Rule | Detail |
|---|---|
| Additive only | New fields are optional or have a serde default. Existing fields are never renamed, retyped, or removed. Enum variants are not added to an existing field; add a new field instead. |
| Breaking change | A new file kind, plus a batch migration (see [Migration](#migration)). |
| Version field | Every file has `schema_version`. The current value is `1` for every file. Every field below has **since = 1**. |
| Unknown keys | Kept in an `extra` table (`#[serde(flatten)]`) at file level, and in each table. Written back unchanged. Typed fields always win. |
| Older build, newer file | Reads and writes it. Unknown keys survive. `schema_version` and `schema_origin` are kept as read. |
| Newer profile (`schema_version` > 1) | Skipped on load. Left in place. **Never quarantined.** |
| Validation | Runs on `ProfileStore::save` and on the settings descriptors. **Load does not validate values.** A bad value loads, and the next save fails with `InvalidInput`. |
| Wrong type | A wrong TOML type or an unknown enum value fails the whole file. Rules in [Quarantine](#quarantine). |

## `profiles\{uuid}.toml`

File name stem must equal `id`. A mismatch is treated as corrupt.

| Key | Type | Required | Default | Rules | Since |
|---|---|---|---|---|---|
| `schema_version` | integer | No | `1` | See Rules | 1 |
| `schema_origin` | string | No | `"redesk-win"` | Not checked on load | 1 |
| `id` | UUID string | **Yes** | - | Hyphenated UUID | 1 |
| `name` | string | **Yes** | - | Trimmed on save. 1-128 chars. No control, bidi, or invisible characters. | 1 |
| `group` | UUID string | No | absent (root) | Unknown group id = root | 1 |
| `protocol` | `"rdp"` \| `"vnc"` \| `"ssh"` | **Yes** | - | | 1 |
| `host` | string | **Yes** | - | Trimmed on save. 1-253 chars. No whitespace, control, bidi, or invisible characters. | 1 |
| `port` | integer | **Yes** | - | 1-65535 on save (`0` rejected). No serde default: must be written. | 1 |
| `username` | string | No | `""` | Max 256 chars. No control, bidi, or invisible characters. | 1 |
| `tunnel` | UUID string | No | absent | SSH profile that exists. Not self. Not allowed on an SSH profile. | 1 |
| `tags` | array of string | No | `[]` | Max 32 tags, each 1-64 chars, not blank | 1 |
| `created` | integer (Unix s) | No | `0` | Set by the store on first save | 1 |
| `modified` | integer (Unix s) | No | `0` | Set by the store on every save | 1 |
| `rdp` | table | No | filled with defaults | See `[rdp]` | 1 |
| `vnc` | table | No | filled with defaults | See `[vnc]` | 1 |
| `ssh` | table | No | filled with defaults | See `[ssh]` | 1 |

No secret is a key of this file. Passwords and passphrases live in Credential Manager. See [ADR 0004](../explanation/decisions/0004-secrets-credential-manager.md).

On load, a missing settings table for the active protocol is filled with defaults in memory. The file on disk changes only on the next save.

### `[rdp]` (active when `protocol = "rdp"`)

| Key | Type | Default | Values / range (validated on save) | Descriptor section | Since |
|---|---|---|---|---|---|
| `resolution_mode` | enum | `"fit_window"` | `fit_window`, `fixed` | display | 1 |
| `width` | integer (u32) | `1920` | 640-7680 | display | 1 |
| `height` | integer (u32) | `1080` | 480-4320 | display | 1 |
| `color_depth` | integer (u8) | `32` | `15`, `16`, `24`, `32` | display | 1 |
| `multimon` | bool | `false` | | display | 1 |
| `nla_required` | bool | `true` | Turning it off is an explicit choice | security | 1 |
| `gateway_enabled` | bool | `false` | Placeholder. RD Gateway is not implemented. | security | 1 |
| `clipboard` | bool | `true` | | input | 1 |
| `audio` | enum | `"local"` | `local`, `remote`, `off` | audio | 1 |

### `[vnc]` (active when `protocol = "vnc"`)

| Key | Type | Default | Values / range | Descriptor section | Since |
|---|---|---|---|---|---|
| `preset` | enum | `"balanced"` | `best`, `balanced`, `low_bandwidth`, `custom` | display | 1 |
| `encoding` | enum | `"auto"` | `auto`, `zrle`, `tight`, `raw`. Not `auto`: requested first. | display | 1 |
| `quality` | integer (u8) | `6` | 0-9 (higher = better picture). Used by `preset = "custom"` only. | display | 1 |
| `compression` | integer (u8) | `6` | 0-9 (higher = smaller, slower). Used by `preset = "custom"` only. | display | 1 |
| `dynamic_resize` | bool | `true` | Send `SetDesktopSize` on window resize. Needs server ExtendedDesktopSize. | display | 1 |
| `show_remote_cursor` | bool | `true` | | display | 1 |
| `auth` | enum | `"password"` | `password`, `none`. `none` accepts security type None. `password` refuses it. | security | 1 |
| `allow_unencrypted` | bool | `false` | Send a VNC password without TLS (not through an SSH tunnel). The UI shows a warning. | security | 1 |
| `view_only` | bool | `false` | | input | 1 |
| `clipboard` | bool | `true` | | input | 1 |
| `shared` | bool | `true` | RFB ClientInit shared flag: other viewers stay connected | connection | 1 |

Preset values and the encoding lists they request: [VNC session, quality presets](../explanation/vnc-session.md#quality-presets).

The new keys have serde defaults, so a file written before P07 loads with these defaults and no schema bump.

### `[ssh]` (active when `protocol = "ssh"`)

| Key | Type | Default | Values / range | Descriptor section | Since |
|---|---|---|---|---|---|
| `auth_method` | enum | `"password"` | `password`, `key`, `agent` | authentication | 1 |
| `key_path` | string | `""` | Max 1024 chars, no control or bidi characters. A file path only; the passphrase is in the vault. | authentication | 1 |
| `keepalive_secs` | integer (u32) | `30` | 0-3600 (0 = off) | connection | 1 |
| `font_family` | string | `"Cascadia Mono"` | Max 64 chars | terminal | 1 |
| `font_size` | integer (u8) | `12` | 6-72 | terminal | 1 |
| `scrollback_lines` | integer (u32) | `10000` | 0-1000000 | terminal | 1 |

Only the **active** protocol table is range-checked on save. Inactive tables are kept as written, but a type error in any table still fails the file load.

Descriptors (`profile/settings_descriptor.rs`) drive the editor and the range checks. Defaults in the descriptor table match the struct defaults. A unit test checks both directions.

## `groups.toml`

```toml
schema_version = 1

[[group]]
id = "9f0c...-uuid"
name = "Lab"
parent = "4a1e...-uuid"   # optional; omit for a top-level group
```

| Key | Type | Required | Default | Rules | Since |
|---|---|---|---|---|---|
| `schema_version` | integer | No | `1` | Kept as read | 1 |
| `group` | array of tables | No | `[]` | | 1 |
| `group[].id` | UUID string | **Yes** | - | | 1 |
| `group[].name` | string | **Yes** | - | 1-128 chars, no control characters, trimmed | 1 |
| `group[].parent` | UUID string | No | root | Must exist. No cycles. | 1 |

Deleting a group moves its profiles to the root and re-parents its child groups to the deleted group's parent.

## `settings.toml`

| Key | Type | Default | Values | Notes | Since |
|---|---|---|---|---|---|
| `schema_version` | integer | `1` | | Kept as read | 1 |
| `theme` | enum | `"system"` | `system`, `light`, `dark` | | 1 |
| `default_protocol` | enum | `"rdp"` | `rdp`, `vnc`, `ssh` | | 1 |
| `log_level` | enum | `"info"` | `error`, `warn`, `info`, `debug`, `trace` | Release builds clamp to `info` at runtime. Applies at next start. | 1 |
| `update_check_enabled` | bool | `false` | | Off = no network call of the app | 1 |
| `minidump_opt_in` | bool | `false` | | Local-only dumps | 1 |

Unknown keys (including unknown tables) survive a save. `SettingsApi.Update` applies typed values onto the stored file, so keys the UI does not know are kept.

## `state.toml` (machine-local)

| Key | Type | Default | Notes | Since |
|---|---|---|---|---|
| `schema_version` | integer | `1` | Kept as read | 1 |
| `last_connected` | table: profile UUID to Unix seconds | `{}` | **Defined; no production writer yet.** | 1 |
| `window_placement` | string | absent | Opaque to the core. Max 4096 chars through the FFI. Written by `SetWindowPlacement`. | 1 |

## `trusted-certs.toml`

One file for every protocol. Keys are endpoint strings. Public data only: fingerprints, times, and security labels.

```toml
schema_version = 1
schema_origin = "redesk-win"

[endpoints."rdp://server.example.com:3389"]
first_connect_confirmed = 1733000000

[endpoints."rdp://server.example.com:3389".pin]
fingerprint = "sha256:ba7816bf...ad"   # 64 lowercase hex chars
first_seen = 1733000000
confirmed = 1733000000

[endpoints."rdp://server.example.com:3389".strongest]
protocol = "rdp"
rank = 3
label = "hybrid-ex"
```

| Key | Type | Required | Default | Notes | Since |
|---|---|---|---|---|---|
| `schema_version` | integer | No | `1` | Kept as read | 1 |
| `schema_origin` | string | No | `"redesk-win"` | Kept as read | 1 |
| `endpoints` | table: key to endpoint record | No | `{}` | Key is `protocol://host:port`. IPv6 host in brackets: `ssh://[::1]:22`. | 1 |
| `endpoints.*.pin` | table | No | absent | At most one active pin per endpoint | 1 |
| `pin.fingerprint` | string | **Yes** | - | `sha256:` + 64 hex. Serialized form is lowercase. | 1 |
| `pin.first_seen` | integer (Unix s) | **Yes** | - | When the fingerprint was first pinned | 1 |
| `pin.confirmed` | integer (Unix s) | **Yes** | - | When the user confirmed the pin or a replace | 1 |
| `endpoints.*.first_connect_confirmed` | integer (Unix s) | No | absent | One-time confirmation for a never-seen host | 1 |
| `endpoints.*.strongest` | table | No | absent | Highest security level ever connected | 1 |
| `strongest.protocol` | `"rdp"` \| `"vnc"` \| `"ssh"` | **Yes** | - | | 1 |
| `strongest.rank` | integer (u8) | **Yes** | - | Higher = stronger, within one protocol | 1 |
| `strongest.label` | string | **Yes** | - | Stable label, for example `hybrid-ex`, `vencrypt-x509` | 1 |

Rank values in code: RDP `standard=0`, `tls=1`, `hybrid=2`, `hybrid-ex=3`. VNC `none=0`, `vnc-auth=1`, `vencrypt-tls=2`, `vencrypt-x509=3`. SSH ranks come with P08.

Canonical endpoint key: host trimmed, lowercase, trailing dot removed. The host is stored without IPv6 brackets; the key adds them back. See [threat model R2](../explanation/threat-model.md#5-residual-risks-and-open-questions) for the difference from the vault key.

## Migration

Profiles are the only file with a batch migration. Other files are rewritten in place with their own `schema_version` and `extra` handling.

`migrate_profiles` (in `profile/schema.rs`) uses a directory swap:

1. Write each transformed profile into `profiles.new\`. Unparsable files are copied as they are.
2. Copy `quarantine\` into `profiles.new\`.
3. Write the `.complete` marker into `profiles.new\`.
4. Write the journal `profiles.migrating`. Its content is the backup directory name.
5. Rename `profiles\` to `profiles.bak-{unix-ts}\`.
6. Rename `profiles.new\` to `profiles\`.
7. Remove the marker and the journal.

The backup is kept. No step overwrites data in place.

**Status:** `ProfileStore::open` runs `recover()` before it reads. The migration itself has **no production caller yet**. Tests exercise it, including a crash at every step.

### Recovery (`recover`)

| Disk state | Action |
|---|---|
| `profiles.new\` without `.complete` | Discard `profiles.new\`. `profiles\` is untouched. |
| `.complete` present, `profiles\` has data, no backup yet | Discard `profiles.new\`. The swap never started. |
| `.complete` present, and `profiles\` is missing or empty, or the backup exists | Promote `profiles.new\` to `profiles\`. A non-empty `profiles\` that appeared after the backup is moved to a new `profiles.bak-*` directory first. |

Recovery is idempotent. It also removes the marker and the journal.

## Quarantine

| Failure | Profiles (`profiles\`) | Other files |
|---|---|---|
| Not UTF-8, or not TOML | Moved to `profiles\quarantine\{name}.{ts}.bad`. Reported as `Corrupt`. | Moved next to the file as `{name}.{ts}.bad`. Defaults used. |
| TOML, but not a profile, and `schema_version` is 1 | Quarantined. | Defaults used. |
| `schema_version` > 1 | **Left in place.** Reported as `UnsupportedNewer`. | No version gate. Read with known keys. |
| Known profile id (name matches) but a value this build does not support | **Left in place.** Reported as `UnsupportedNewer`. | Not applicable |
| I/O error reading the file | Left in place. Reported as `Unreadable`. | Error returned. Startup can fail. Related: threat model R4. |
| Stale temp file (`.{name}.{uuid}.tmp`) | Removed on load. | Removed on write error. |

Trust store: a corrupt `trusted-certs.toml` is moved aside and the store starts empty. Every host asks again. This is the fail-safe choice.

## Example profile

```toml
schema_version = 1
schema_origin = "redesk-win"
id = "3c1e8a52-6f0b-4d1e-9a7b-2f5c9e0d4b11"
name = "Build server"
group = "9f0c2d7e-1a2b-4c3d-8e4f-5a6b7c8d9e0f"
protocol = "rdp"
host = "build01.lab.example"
port = 3389
username = "ci"
tags = ["lab", "build"]
created = 1733000000
modified = 1733000500

[rdp]
resolution_mode = "fit_window"
width = 1920
height = 1080
color_depth = 32
nla_required = true
gateway_enabled = false
clipboard = true
audio = "local"
multimon = false
```

## Related

- [Threat model](../explanation/threat-model.md)
- [FFI API](./ffi-api.md): profile records (`FfiProfile`) map these fields to C# names.
- [Architecture](../explanation/architecture.md): where each store lives.
