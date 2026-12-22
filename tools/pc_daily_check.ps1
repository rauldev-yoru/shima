<#
.SYNOPSIS
  Shima F3.5a check on the PC: the test harness pauses a running "daily" Shima (one started from
  another folder) for a dev build and always brings it back.

.DESCRIPTION
  -Mode check (default): starts the daily copy (..\shima-daily\shima.exe: the same build from
  another folder, its own throwaway data folder, no SHIMA_DEV) and then, with pc_daily.ps1's
  functions (the ones every pc_*.ps1 uses):
    PAUSE      Suspend-DailyShima: the daily island hides and frees the pipe; the dev build
               (this folder's shima.exe) starts and owns the pipe; the daily process lives on.
    RESUME     the dev island quits, Resume-DailyShima: the daily one answers and shows again.
    DEADLINE   paused for 5 s and never resumed (a harness that died): back on its own.
    CONTENDED  resumed while a dev island still holds the pipe: it waits, hidden, and comes
               back once the dev island quits.
    STUCK      the pipe stays taken past the pause + 60 s: shown anyway (logged once), the
               pipe taken back once free (~70 s with both islands up for the last few).
    DEV        a Shima from the dev folder is never paused (the calling script handles it).
  -Mode start / stop: leave the daily copy running across dev.sh commands (its own data folder;
  it outlives the exec), or quit it and remove its data. Islands on screen < 2.5 min in `check`. Prints parseable lines; never the paths.
#>
param(
  [ValidateSet('check', 'start', 'stop')][string]$Mode = 'check',
  [string]$Exe = $(Join-Path $PSScriptRoot 'shima.exe')
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'pc_daily.ps1')
$root = Split-Path $Exe
$dailyDir = Join-Path (Split-Path $root) 'shima-daily'
$dailyExe = Join-Path $dailyDir 'shima.exe'
$dailyData = Join-Path $dailyDir 'daily-data'
$devData = Join-Path $root 'daily-dev-run'
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class ShimaDaily {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassName(IntPtr h, System.Text.StringBuilder s, int n);
  // Is the island window of process `pid` shown?
  public static bool IslandVisible(uint pid) {
    bool seen = false;
    EnumWindows((h, l) => {
      uint p; GetWindowThreadProcessId(h, out p);
      var c = new System.Text.StringBuilder(64); GetClassName(h, c, 64);
      if (p == pid && c.ToString() == "Shima.Island") { seen = IsWindowVisible(h); return false; }
      return true;
    }, IntPtr.Zero);
    return seen;
  }
}
'@
function St { $s = Send-ShimaPipe 'state' 500; if ($s) { $s | ConvertFrom-Json } }
function Until([scriptblock]$cond, [int]$ms = 10000) {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($sw.ElapsedMilliseconds -lt $ms) { if (& $cond) { return $true }; Start-Sleep -Milliseconds 100 }
  return $false
}
# The daily copy as running: its pid, when the pipe's owner is that exe.
function DailyPid {
  $s = St; if (-not $s) { return $null }
  $p = Get-Process -Id $s.pid -ErrorAction SilentlyContinue
  if ($p -and $p.Path -eq $dailyExe) { [int]$s.pid }
}
function Start-Dev {
  $env:SHIMA_DATA_DIR = $devData; $env:SHIMA_DEV = '1'
  $p = Start-Process -FilePath $Exe -WorkingDirectory $root -PassThru
  Remove-Item Env:SHIMA_DEV
  [void](Until { (St).pid -eq $p.Id } 20000)
  $p
}
function Stop-Dev($p) {
  if ($p -and -not $p.HasExited) {
    if ((St).pid -eq $p.Id) { [void](Send-ShimaPipe 'quit') }
    if (-not $p.WaitForExit(8000)) { "KILLED dev pid=$($p.Id)"; $p.Kill() }
  }
}

if ($Mode -eq 'start') {
  if (DailyPid) { "DAILY_START already pid=$(DailyPid)"; exit 0 }
  New-Item -ItemType Directory -Force $dailyData | Out-Null
  # Start-Process, not WMI: Windows refuses WMI starts of an exe whose manifest names a package
  # (Shima's identity). It inherits this environment: the daily data folder, no dev switch.
  $env:SHIMA_DATA_DIR = $dailyData
  Remove-Item Env:SHIMA_DEV -ErrorAction SilentlyContinue
  [void](Start-Process -FilePath $dailyExe -WorkingDirectory $dailyDir -PassThru)
  $up = Until { DailyPid } 30000
  "DAILY_START up=$up pid=$(DailyPid)"
  exit $(if ($up) { 0 } else { 1 })
}
if ($Mode -eq 'stop') {
  Resume-DailyShima $null
  $id = DailyPid
  if ($id) { [void](Send-ShimaPipe 'quit'); $gone = Until { -not (Get-Process -Id $id -ErrorAction SilentlyContinue) } 10000 } else { $gone = $true }
  Start-Sleep -Milliseconds 300
  Remove-Item $dailyData -Recurse -Force -ErrorAction SilentlyContinue
  "DAILY_STOP pid=$id gone=$gone data_removed=$(-not (Test-Path $dailyData))"
  exit 0
}

if (Test-Path $dailyData) { Remove-Item $dailyData -Recurse -Force }
$env:SHIMA_DATA_DIR = $dailyData
$dp = Start-Process -FilePath $dailyExe -WorkingDirectory $dailyDir -PassThru
$dev = $null
try {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  $up = Until { (DailyPid) -eq $dp.Id } 30000
  "STARTED daily_pid=$($dp.Id) up=$up up_ms=$($sw.ElapsedMilliseconds)"
  if (-not $up) { exit 1 }

  $d = Suspend-DailyShima 60000
  $dev = Start-Dev
  $s = St
  "PAUSE paused=$([bool]$d) daily_alive=$(-not $dp.HasExited) daily_visible=$([ShimaDaily]::IslandVisible($dp.Id)) dev_owns_pipe=$($s.pid -eq $dev.Id) dev_visible=$([ShimaDaily]::IslandVisible($dev.Id))"
  # A Shima from the dev folder is never paused.
  $none = Suspend-DailyShima
  "DEV paused=$([bool]$none) dev_still_owns=$((St).pid -eq $dev.Id) dev_visible=$([ShimaDaily]::IslandVisible($dev.Id))"
  Stop-Dev $dev
  Resume-DailyShima $d
  "RESUME daily_owns_pipe=$((DailyPid) -eq $dp.Id) daily_visible=$([ShimaDaily]::IslandVisible($dp.Id)) marker_left=$(Test-Path $ShimaDailyMarker)"

  # The harness died before resuming: the island returns when its suspend time runs out.
  $sw = [Diagnostics.Stopwatch]::StartNew()
  $d = Suspend-DailyShima 5000
  $hiddenMid = -not [ShimaDaily]::IslandVisible($dp.Id)
  $back = Until { (DailyPid) -eq $dp.Id -and [ShimaDaily]::IslandVisible($dp.Id) } 15000
  Remove-Item $ShimaDailyMarker -Force -ErrorAction SilentlyContinue
  "DEADLINE hidden_meanwhile=$hiddenMid back=$back after_ms=$($sw.ElapsedMilliseconds)"

  # Resumed while a dev island still holds the pipe: the daily one waits for it, hidden.
  $d = Suspend-DailyShima 60000
  $dev = Start-Dev
  $e = [Threading.EventWaitHandle]::OpenExisting($d.event); [void]$e.Set(); $e.Dispose()
  Start-Sleep -Seconds 2
  $waited = (-not [ShimaDaily]::IslandVisible($dp.Id)) -and ((St).pid -eq $dev.Id)
  $sw = [Diagnostics.Stopwatch]::StartNew()
  Stop-Dev $dev
  $back = Until { (DailyPid) -eq $dp.Id -and [ShimaDaily]::IslandVisible($dp.Id) } 10000
  Remove-Item $ShimaDailyMarker -Force -ErrorAction SilentlyContinue
  "CONTENDED waited_hidden=$waited back=$back after_dev_quit_ms=$($sw.ElapsedMilliseconds)"

  # A pause whose pipe never comes back (here a dev island keeps the name): shown anyway once
  # its time + 60 s passed, the pipe retried in the background and taken back once free.
  $sw = [Diagnostics.Stopwatch]::StartNew()
  $d = Suspend-DailyShima 5000
  $dev = Start-Dev
  $shown = Until { [ShimaDaily]::IslandVisible($dp.Id) } 80000
  $shownMs = $sw.ElapsedMilliseconds
  $devHeld = (St).pid -eq $dev.Id
  Stop-Dev $dev
  $sw2 = [Diagnostics.Stopwatch]::StartNew()
  $reclaimed = Until { (DailyPid) -eq $dp.Id } 10000
  Remove-Item $ShimaDailyMarker -Force -ErrorAction SilentlyContinue
  $log = Get-ChildItem $dailyData -Recurse -Filter 'island.log' | Select-Object -First 1
  $logged = if ($log) { @(Select-String -Path $log.FullName -SimpleMatch 'shown without it').Count } else { -1 }
  "STUCK shown_anyway=$shown shown_ms=$shownMs dev_held=$devHeld reclaimed=$reclaimed reclaim_ms=$($sw2.ElapsedMilliseconds) logged=$logged"
} finally {
  Stop-Dev $dev
  Resume-DailyShima $null
  if (-not $dp.HasExited) {
    if ((DailyPid) -eq $dp.Id) { [void](Send-ShimaPipe 'quit') }
    if (-not $dp.WaitForExit(8000)) { "KILLED daily pid=$($dp.Id)"; $dp.Kill() }
  }
  "QUIT daily_exited=$($dp.HasExited)"
  Start-Sleep -Milliseconds 300
  Remove-Item $dailyData, $devData -Recurse -Force -ErrorAction SilentlyContinue
  "CLEANUP data_removed=$(-not (Test-Path $dailyData) -and -not (Test-Path $devData))"
}
