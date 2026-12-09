<#
.SYNOPSIS
  Measures the CPU use of an idle, connected redesk session (gate 2, idle CPU <= 1 %).

.DESCRIPTION
  Connect one session to a static desktop first (for VNC: tests/servers/vnc, vnc-none on
  127.0.0.1:15900), leave the window alone (no input, no resize), then run this script.

  Reports two numbers per interval and on average:
  - process: CPU time of the redesk process / wall time / logical CPUs. This is the number
    attributable to redesk.
  - system: busy share of all CPUs (GetSystemTimes). This is the gate definition in
    docs/reference/perf-reference-hardware.md, but it includes every other process. With a local
    Docker test server it also includes the server, so use it only on a quiet machine with a
    remote server.

  Exit code 0 when the average process CPU is <= the threshold, 1 otherwise.

.EXAMPLE
  powershell -File tools/perf/measure-idle-cpu.ps1 -DurationSec 300
#>
param(
    [string]$ProcessName = 'Redesk',
    [int]$DurationSec = 300,
    [int]$WarmupSec = 10,
    [int]$IntervalSec = 10,
    [double]$ThresholdPercent = 1.0
)

$ErrorActionPreference = 'Stop'

Add-Type -Namespace RedeskPerf -Name Native -MemberDefinition @'
[DllImport("kernel32.dll", SetLastError = true)]
public static extern bool GetSystemTimes(out long idle, out long kernel, out long user);
'@

function Get-SystemTimes {
    $idle = 0L; $kernel = 0L; $user = 0L
    if (-not [RedeskPerf.Native]::GetSystemTimes([ref]$idle, [ref]$kernel, [ref]$user)) {
        throw 'GetSystemTimes failed'
    }
    # Kernel time includes idle time.
    [pscustomobject]@{ Idle = $idle; Total = $kernel + $user }
}

$procs = @(Get-Process -Name $ProcessName -ErrorAction SilentlyContinue)
if ($procs.Count -ne 1) {
    Write-Error "Expected exactly one '$ProcessName' process, found $($procs.Count)."
}
$proc = $procs[0]
$cpus = [Environment]::ProcessorCount

Write-Host "Process $ProcessName (pid $($proc.Id)), $cpus logical CPUs."
Write-Host "Warm-up $WarmupSec s, then $DurationSec s in $IntervalSec s steps. Do not touch the session."
Start-Sleep -Seconds $WarmupSec

$proc.Refresh()
$startProc = $proc.TotalProcessorTime
$startSys = Get-SystemTimes
$startWall = [Diagnostics.Stopwatch]::StartNew()
$prevProc = $startProc; $prevSys = $startSys; $prevWall = 0.0
$maxProc = 0.0

while ($startWall.Elapsed.TotalSeconds -lt $DurationSec) {
    Start-Sleep -Seconds $IntervalSec
    $proc.Refresh()
    if ($proc.HasExited) { Write-Error 'The process exited during the measurement.' }
    $wall = $startWall.Elapsed.TotalSeconds
    $nowProc = $proc.TotalProcessorTime
    $nowSys = Get-SystemTimes
    $p = 100.0 * ($nowProc - $prevProc).TotalSeconds / (($wall - $prevWall) * $cpus)
    $busy = ($nowSys.Total - $prevSys.Total) - ($nowSys.Idle - $prevSys.Idle)
    $s = 100.0 * $busy / [math]::Max([long]1, $nowSys.Total - $prevSys.Total)
    if ($p -gt $maxProc) { $maxProc = $p }
    Write-Host ('{0,6:N0} s  process {1,6:N3} %  system {2,6:N2} %' -f $wall, $p, $s)
    $prevProc = $nowProc; $prevSys = $nowSys; $prevWall = $wall
}

$wall = $startWall.Elapsed.TotalSeconds
$avgProc = 100.0 * ($prevProc - $startProc).TotalSeconds / ($prevWall * $cpus)
$sysBusy = ($prevSys.Total - $startSys.Total) - ($prevSys.Idle - $startSys.Idle)
$avgSys = 100.0 * $sysBusy / [math]::Max([long]1, $prevSys.Total - $startSys.Total)
$proc.Refresh()
$ws = [math]::Round($proc.WorkingSet64 / 1MB)

Write-Host ''
Write-Host ('average over {0:N0} s: process {1:N3} % (max interval {2:N3} %), system {3:N2} %, working set {4} MB' -f $prevWall, $avgProc, $maxProc, $avgSys, $ws)
if ($avgProc -le $ThresholdPercent) {
    Write-Host "PASS: process CPU <= $ThresholdPercent %"
    exit 0
}
Write-Host "FAIL: process CPU > $ThresholdPercent %"
exit 1
