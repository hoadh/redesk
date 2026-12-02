# Run desktop interactive tests

**Goal:** run the `platform-windows` tests that use the real keyboard and clipboard, safely on a developer machine.
**Who:** a developer on Windows 11 who builds the core. Read the warnings first.
**Scope:** `keyboard_hook_sendinput`, `clipboard_text_roundtrip`, `clipboard_focus_and_exclusion`, `system_events`. These tests use the real desktop. The `presenter_*` WARP tests do not.

## Warnings

**Warning:** The clipboard tests write to the system clipboard. They save and restore **text only**. Image, file-list, and other non-text data is lost. Copy nothing you need before a run, or close the clipboard source.

**Warning:** The clipboard test restores the text that was there before. If the clipboard had no text, the test clears it. Check the clipboard after the run.

**Warning:** The keyboard test sends real key events to a test window that it makes the foreground window. Keep hands off the keyboard for the duration of the test.

## Prerequisites

- Windows 11, interactive session, unlocked.
- Rust toolchain pinned by `rust-toolchain.toml` at the repo root.
- The `test-hooks` feature enables the keyboard test. Use `--all-features`.

## Steps

1. Run the desktop tests from `core/`:

   ```powershell
   cd core
   cargo test -p platform-windows --all-features --test keyboard_hook_sendinput --test clipboard_text_roundtrip --test clipboard_focus_and_exclusion --test system_events -- --test-threads=1
   ```

   `--test-threads=1` keeps the clipboard and foreground-window tests from running at the same time.

2. To run the keyboard test alone:

   ```powershell
   $env:REDESK_INTERACTIVE_TESTS = "1"
   cargo test -p platform-windows --all-features --test keyboard_hook_sendinput -- --nocapture
   ```

3. Clear the variable when done:

   ```powershell
   Remove-Item Env:REDESK_INTERACTIVE_TESTS
   ```

## Keyboard test: how it isolates input

`keyboard_hook_sendinput` uses the real low-level hook against injected keys. Its safety rules come from the test code:

| Rule | Effect |
|---|---|
| Keys are sent only while the test window is the foreground window | Other windows do not get the test keys. |
| Every injected event carries the tag `dwExtraInfo = MAGIC` | The test can tell its keys apart. |
| The hook runs in a test filter mode (`set_test_extra_info_filter`) | Only tagged events are swallowed or forwarded. Real keys are not swallowed or counted. |
| Test windows count only tagged messages (`GetMessageExtraInfo`) | Real typing does not change the counts. |
| A guard releases every key still down at the end | No key stays stuck after a failure. |

Real typing is not swallowed or counted. The test still sends keys to the foreground window. Keep hands off for a clean run.

Injected keys: letters, arrows, modifiers, and Home. The Win key is injected only while the grab swallows it.

## Skip policy (`REDESK_INTERACTIVE_TESTS`)

| Value | Result |
|---|---|
| Unset, and `CI` is not set | Test runs. |
| Unset, and `CI` is set | Test skips. Hosted runners have no usable foreground window. |
| `1` | Test always runs. If no foreground window is available, the test **fails**. Use this on an interactive lab job. |
| `0` | Test always skips. |

A skip is never silent. The skip message goes to stderr, so it shows in CI logs without `--nocapture`.

**Risk:** A hosted CI run can skip the keyboard test and still pass. Check the log for `SKIP keyboard_hook_sendinput`. Set `REDESK_INTERACTIVE_TESTS=1` on a lab runner to make a skip fail.

## Clipboard tests

| Test file | Covers |
|---|---|
| `clipboard_text_roundtrip` | Local text to the clipboard and back |
| `clipboard_focus_and_exclusion` | Only the focused session receives local announcements; excluded content is never forwarded; no redesk-owned state after shutdown |

Both files use the `clipboard_support` helpers and a global lock (`ClipboardSession`). The lock serializes clipboard use inside one test process. Other processes that use the clipboard can still interfere.

## Verify

- Output has `test result: ok` for each test binary.
- No line starts with `SKIP` unless you set `REDESK_INTERACTIVE_TESTS=0`.
- Your clipboard holds the content you had before the run (text only).

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| Keyboard test fails with "foreground" | Another window took focus during the run | Re-run; keep the desktop idle |
| `OpenClipboard` error | Another process holds the clipboard | Close clipboard managers and re-run |
| Keyboard test flakes (burst count off by a few) | Keys from outside the test reached the window (P05 run) | Re-run with hands off the keyboard |
| Non-text clipboard item lost | Clipboard test restores text only | Copy the item again |

## Related

- [Run self-tests](./run-self-tests.md): app-level self-tests
- [Build from source](./build-from-source.md): build and test commands
- [Code standards](../reference/code-standards.md#tests): test tagging and clipboard rules
