# Run the self-tests

**Goal:** run the G1 storm and present self-tests and the P05 loopback smoke on a Windows 11 machine, and read their JSON output.
**Who:** a developer with a built diagnostics app. See [build from source](./build-from-source.md) first.
**Not for:** CI. Self-tests need a real desktop session and a GPU. CI runs the `cargo test` and `dotnet test` suites instead.

## Prerequisites

- Diagnostics build: `redesk-ffi` feature `diagnostics` is on. It is on in Debug. For Release, pass `-p:RedeskDiagnostics=true`.
- An interactive desktop session. Do not run over a remote desktop session that has no GPU.
- No other full-screen app running. `--g1-present` takes over the display.

## Steps

1. Build the Release diagnostics app (run from the repo root):

   ```powershell
   dotnet build apps/windows/src/Redesk.App -c Release -p:Platform=x64 -p:RedeskDiagnostics=true
   ```

   Output path: `apps/windows/src/Redesk.App/bin/diag-true/x64/Release/net10.0-windows10.0.26100.0/win-x64/`. For arm64, use `-p:Platform=ARM64` and the `ARM64` and `win-arm64` folders.

2. Set the executable path. Use an absolute path for every output file.

   ```powershell
   $exe = Resolve-Path "apps/windows/src/Redesk.App/bin/diag-true/x64/Release/net10.0-windows10.0.26100.0/win-x64/Redesk.exe"
   $out = (Get-Location).Path
   ```

3. Start each test with `Start-Process -Wait`. Run one test at a time.

   ```powershell
   Start-Process -Wait -FilePath $exe -ArgumentList "--g1-storm=30","--out=$out\g1-storm.json"
   Start-Process -Wait -FilePath $exe -ArgumentList "--g1-present=60","--out=$out\g1-present.json"
   Start-Process -Wait -FilePath $exe -ArgumentList "--p05-loopback-smoke=15","--out=$out\p05-smoke.json"
   ```

4. Check the exit code. `$LASTEXITCODE` is not set by `Start-Process`. Use the `-PassThru` switch:

   ```powershell
   $p = Start-Process -Wait -PassThru -FilePath $exe -ArgumentList "--p05-loopback-smoke=15","--out=$out\p05-smoke.json"
   $p.ExitCode   # 0 = clean run
   ```

5. Read the JSON file that the test wrote.

**Warning:** Do not start `Redesk.exe` with `&`. It is a GUI-subsystem program. `&` returns at once, so a script reads the JSON before the test writes it. This was the "silent exit" of the phase 2 self-tests. Use `Start-Process -Wait` every time.

**Warning:** Pass `--out` as an absolute path. A started process does not use the script's working directory.

**Optional:** Set `REDESK_LOG_FILE` to a path to get a file log with unhandled exceptions.

## Test modes

| Flag | Duration | Window | What it measures |
|---|---|---|---|
| `--g1-storm=SECONDS` | Set by value | Minimized | Event flood (about 10k events/s). Checks event delivery and memory. |
| `--g1-present=SECONDS` | Set by value. The spec gate uses 300 s. | Full screen, 1080p test pattern | Presenter on-time ratio and CPU frame cost. |
| `--p05-loopback-smoke=SECONDS` | Set by value | Loopback session in a tab | Presenter, input, pointer mapping, shutdown. The test core runs on the GPU. |
| `--diagnostics` | Interactive | Diagnostics page | Not a self-test. Writes no JSON. |

## JSON fields

### `g1-storm.json`

| Field | Meaning | Healthy value in the P05 run |
|---|---|---|
| `emitted` | Events the test source created | Equal to `delivered_rust` and `handled_ui` |
| `delivered_rust` | Events the Rust delivery thread passed to `OnEvent` | Equal to `emitted` |
| `handled_ui` | Events the C# listener handled | Equal to `emitted` |
| `seq_gaps` | Sequence numbers missing from the stream | `0` |
| `listener_errors` | Exceptions thrown by `OnEvent` | `0` |
| `delivery_panics` | Panics in the Rust delivery thread | `0` |
| `complete` | Run reached the end | `true` |
| `minimized_at_start`, `minimized_at_end` | Window state | Both `true` |
| `private_bytes_growth` | Process private-memory growth over the run | Reported, not a pass/fail gate |
| `private_bytes_growth_after_warmup` | Same, after the warm-up period | Reported |
| `managed_growth_bytes`, `managed_growth_after_warmup_bytes` | Managed heap growth | Reported. After warm-up, the P05 30 s run showed about -34 KB. |
| `max_emit_us` | Slowest emit call | Reported |

A 30 s run does not prove the absence of a leak. Use a longer run for that.

### `g1-present.json`

| Field | Meaning |
|---|---|
| `adapter`, `width`, `height` | GPU and output size. The P05 run used 1920x1080. |
| `frames` | Frames presented |
| `refresh_intervals` | Vsync intervals counted |
| `missed_intervals` | Intervals with no new present |
| `on_time_ratio` | `(refresh_intervals - missed_intervals) / refresh_intervals`. Gate 1 needs at least 0.99 at 1080p60. |
| `cpu_frame_avg_us`, `cpu_frame_max_us` | CPU time per frame |
| `stats_unavailable` | DXGI statistics not returned. Non-zero makes the ratio unreliable. |

### `p05-smoke.json`

| Field | Meaning |
|---|---|
| `connected_and_attached` | Loopback session opened and the view attached |
| `presenter.frames_presented`, `presenter.updates_accepted`, `presenter.uploads` | Presenter counters |
| `presenter.on_time_ratio_vs_vsync` | Same formula as `on_time_ratio` above |
| `presenter.missed_intervals`, `presenter.refresh_intervals` | Vsync counters |
| `presenter.frames_presented_per_frame_sent` | Presents divided by frames the test core sent |
| `presenter.device_recoveries`, `presenter.render_restarts`, `presenter.quiesce_forced` | Lifecycle counters. Healthy run: `0`. |
| `loopback.frames_sent`, `loopback.inputs_received` | Frames sent by the test core; input events it received |
| `loopback.pointer_mapping_ok` | Last pointer position matched the expected remote pixel |
| `input_results` | Count per result, such as `Queued` and `Ignored` |
| `view_status` | `running` at the end of the run |
| `shutdown_clean` | Shutdown finished without a forced stage |
| `presenter_released_after_close` | Device released after the view closed |
| `local_cursor_hidden_while_captured` | Local cursor hidden during capture. The smoke does not hide it. Expect `false`. |

## Reading the on-time ratio

The smoke test feeds a source at `frames_fps = 30` in its script. The P05 run delivered about 21 fps (`frames_sent` / 15 s). The presenter presented about once per frame sent.

At 60 Hz, a 21 fps source fills about 35% of vsync intervals. So `on_time_ratio_vs_vsync` near 0.36 is expected. It shows the source rate, not a presenter miss.

For a real on-time check, use `--g1-present`. That test drives the presenter at full frame rate.

## Verify

- `ExitCode` is `0`.
- The JSON file exists and `complete` or `shutdown_clean` is `true`.
- Smoke: `device_recoveries`, `render_restarts`, and `quiesce_forced` are `0`.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| No JSON file, no error | Launched with `&` or without `-Wait` | Use `Start-Process -Wait` |
| JSON file written to another folder | Relative `--out` path | Pass an absolute path |
| `--g1-present` stalls or is slow | Another full-screen app or a remote session | Close other apps; run on the local console |
| `stats_unavailable` is not `0` | DXGI statistics not returned | Ratio is not valid. Re-run on a local session. |
| Smoke `view_status` is not `running` | Presenter failed to attach | Check `redesk.log` (set `REDESK_LOG_FILE`) |

## Related

- [Build from source](./build-from-source.md): build steps and flags
- [Run desktop interactive tests](./run-desktop-interactive-tests.md): tests that inject real input and touch the clipboard
- [Architecture](../explanation/architecture.md#windows-platform-layer-p05): what the smoke exercises
