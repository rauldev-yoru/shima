<#
.SYNOPSIS
  Shima N2 measurement: RAM/CPU of the resident island on a WARP (default) vs a hardware D3D11 device.

.DESCRIPTION
  For each driver: starts `shima.exe` (WARP: no flag, so the run also proves the default;
  hardware: `--d3d hw`; the window is WS_EX_NOACTIVATE, so it never takes the foreground), waits
  for the control pipe and checks it is this process answering, lets it settle 10 s, samples
  -IdleSeconds of idle, then runs -Cycles expand/collapse animations sampling every 50 ms (peak
  private bytes / working set), and quits it through the pipe. Whatever happens, the island it
  started is closed (quit, then killed after 5 s). Prints `SAMPLE`/`RESULT {json}` lines per
  driver and a summary table. Read-only probes only: no input injection, nothing outside the
  exe's dir. -Captures adds the F0 checks (click-through hit test + screen captures of the shape
  rect only), in a throwaway SHIMA_DATA_DIR with the music built-in disabled first (confirmed, or
  the run stops; each capture is skipped unless it is still Disabled; needs shima-settings.exe
  beside the exe).

  -Plugins <folder>... (relative to the script's folder) loads those plugins with `--plugin`
  (SHIMA_DEV=1, a throwaway SHIMA_DATA_DIR removed at the end) and waits until they run and
  their start-up alerts left the banner, so the idle window is the collapsed island WITH plugins.

  Run on the PC after pushing the exe and this script into the same folder, e.g.
    & "$env:USERPROFILE\Projects\wnl-dev\shima\measure_island.ps1" -Driver both
#>
param(
  [ValidateSet('hw', 'warp', 'both')][string]$Driver = 'warp',
  [string]$Exe = $(if ($env:SHIMA_EXE) { $env:SHIMA_EXE } else { Join-Path $PSScriptRoot 'shima.exe' }),
  [int]$IdleSeconds = 60,
  [int]$Cycles = 5,
  [string[]]$Plugins = @(),
  [switch]$Captures,
  [ValidateSet('', 'notch', 'island')][string]$Style = ''
)
$ErrorActionPreference = 'Stop'
if (-not (Test-Path $Exe)) { "NO_EXE $Exe"; exit 1 }
. (Join-Path $PSScriptRoot 'pc_daily.ps1')
# The user's daily Shima holds the pipe's name: paused for this run, resumed in the finally.
$daily = Suspend-DailyShima 900000
$data = Join-Path (Split-Path $Exe) 'measure-run'
# Captures and a chosen style run in a throwaway data folder too: there the music built-in is
# switched off first.
if ($Plugins.Count -gt 0 -or $Captures -or $Style) {
  if (Test-Path $data) { Remove-Item $data -Recurse -Force }
  $env:SHIMA_DATA_DIR = $data
}
if ($Plugins.Count -gt 0) { $env:SHIMA_DEV = '1' }
if (-not (Set-TestStyle $Style)) { Resume-DailyShima $daily; exit 1 }
if ($Captures) {
  # The music built-in would show the user's own music in the captures: off, confirmed, or no run.
  $psi = New-Object Diagnostics.ProcessStartInfo (Join-Path (Split-Path $Exe) 'shima-settings.exe')
  $psi.Arguments = '--disable music'; $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true; $psi.RedirectStandardOutput = $true
  $off = $null; try { $off = [Diagnostics.Process]::Start($psi) } catch { }
  if (-not $off) { 'DISABLE_MUSIC_FAILED no shima-settings.exe'; exit 1 }
  $offOut = $off.StandardOutput.ReadToEndAsync()
  if (-not $off.WaitForExit(30000)) { $off.Kill(); 'DISABLE_MUSIC_FAILED timeout'; exit 1 }
  if (-not $offOut.Result.StartsWith('OK')) { "DISABLE_MUSIC_FAILED $($offOut.Result.Trim())"; exit 1 }
}
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class ShimaProbe {
  [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X; public int Y; }
  [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(POINT p);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  public static uint PidAt(int x, int y) { var p = new POINT(); p.X = x; p.Y = y; uint pid; GetWindowThreadProcessId(WindowFromPoint(p), out pid); return pid; }
  public static uint FgPid() { uint pid; GetWindowThreadProcessId(GetForegroundWindow(), out pid); return pid; }
}
'@

function Q($c) {
  $p = New-Object IO.Pipes.NamedPipeClientStream('.', $ShimaPipeName, [IO.Pipes.PipeDirection]::InOut)
  $p.Connect(3000); $w = New-Object IO.StreamWriter($p); $w.AutoFlush = $true; $w.WriteLine($c)
  $r = New-Object IO.StreamReader($p); $x = $r.ReadLine(); $p.Dispose(); $x
}

function Snap($proc) {
  $proc.Refresh()
  [pscustomobject]@{
    t = (Get-Date).ToString('HH:mm:ss.fff')
    cpu_ms = [math]::Round($proc.TotalProcessorTime.TotalMilliseconds, 1)
    private_mb = [math]::Round($proc.PrivateMemorySize64 / 1MB, 2)
    ws_mb = [math]::Round($proc.WorkingSet64 / 1MB, 2)
    handles = $proc.HandleCount
    threads = $proc.Threads.Count
    state = (Q 'state') | ConvertFrom-Json
  }
}

function Cap($tag) {
  # Fail closed: never a capture while the music built-in could show the user's music.
  $music = (Q 'plugins') | ConvertFrom-Json | ForEach-Object { $_ } | Where-Object { $_.id -eq 'music' }
  if ($music.state -ne 'Disabled') { return "SKIPPED capture=$tag music_enabled" }
  $st = (Q 'state') | ConvertFrom-Json
  $r = $st.shape_rect; $cw = [int]($r.right - $r.left); $ch = [int]($r.bottom - $r.top)
  $bmp = [Drawing.Bitmap]::new($cw, $ch)
  $g = [Drawing.Graphics]::FromImage($bmp); $g.CopyFromScreen([int]$r.left, [int]$r.top, 0, 0, [Drawing.Size]::new($cw, $ch)); $g.Dispose()
  $ms = New-Object IO.MemoryStream; $bmp.Save($ms, [Drawing.Imaging.ImageFormat]::Png); $bmp.Dispose()
  "CAP|$tag|$($st.mode)|$($r.left),$($r.top),$($r.right),$($r.bottom)|" + [Convert]::ToBase64String($ms.ToArray())
}

# Peak private bytes / working set while `cmd` animates (polled every 50 ms for 1.2 s).
function Animate($proc, $cmd, $peak) {
  [void](Q $cmd)
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($sw.ElapsedMilliseconds -lt 1200) {
    $proc.Refresh()
    $peak.private_mb = [math]::Max($peak.private_mb, [math]::Round($proc.PrivateMemorySize64 / 1MB, 2))
    $peak.ws_mb = [math]::Max($peak.ws_mb, [math]::Round($proc.WorkingSet64 / 1MB, 2))
    Start-Sleep -Milliseconds 50
  }
}

function Measure-Driver($d) {
  foreach ($old in @(Get-Process | Where-Object { $_.Path -eq $Exe })) {
    Write-Host "STOP_PREVIOUS pid=$($old.Id)"
    try { if (((Q 'state') | ConvertFrom-Json).pid -eq $old.Id) { [void](Q 'quit') } } catch { }
    if (-not $old.WaitForExit(5000)) { $old.Kill(); [void]$old.WaitForExit(3000) }
  }
  $fg0 = [ShimaProbe]::FgPid()
  $start = @{ FilePath = $Exe; WorkingDirectory = (Split-Path $Exe); PassThru = $true }
  $argv = @()
  if ($d -eq 'hw') { $argv += @('--d3d', 'hw') }
  foreach ($p in $Plugins) { $argv += @('--plugin', ('"' + (Join-Path $PSScriptRoot $p) + '"')) }
  if ($argv.Count -gt 0) { $start.ArgumentList = $argv }
  $proc = Start-Process @start
  $ours = $false
  try {
    $sw = [Diagnostics.Stopwatch]::StartNew(); $up = $false
    while (-not $up -and $sw.ElapsedMilliseconds -lt 15000) {
      try { [void](Q 'ping'); $up = $true } catch { Start-Sleep -Milliseconds 100 }
    }
    if (-not $up) { Write-Host "NO_PIPE driver=$d exited=$($proc.HasExited)"; return $null }
    # Single-instance pipe: another shima may own it; never drive (or quit) that one.
    $ours = (((Q 'state') | ConvertFrom-Json).pid -eq $proc.Id)
    if (-not $ours) { Write-Host "PIPE_NOT_OURS driver=$d"; return $null }
    Write-Host "STARTED driver=$d pid=$($proc.Id) pipe_ms=$($sw.ElapsedMilliseconds)"
    # Plugins running (a new exe waits out the antivirus) and their start-up alerts off the banner.
    $w = [Diagnostics.Stopwatch]::StartNew()
    while ($w.ElapsedMilliseconds -lt 40000) {
      $list = @((Q 'plugins') | ConvertFrom-Json | ForEach-Object { $_ })
      # The --plugin ones (built-ins run too, but are not what this measures).
      $running = @($list | Where-Object { $_.state -eq 'Running' -and $_.consent -eq 'dev' }).Count
      if ($running -eq $Plugins.Count -and -not ((Q 'state') | ConvertFrom-Json).banner) { break }
      Start-Sleep -Milliseconds 250
    }
    Write-Host "PLUGINS running=$running of=$($Plugins.Count) waited_ms=$($w.ElapsedMilliseconds)"
    Start-Sleep -Seconds 10

    $i0 = Snap $proc; Write-Host ("SAMPLE idle_start " + ($i0 | ConvertTo-Json -Compress))
    Start-Sleep -Seconds $IdleSeconds
    $i1 = Snap $proc; Write-Host ("SAMPLE idle_end " + ($i1 | ConvertTo-Json -Compress))

    if ($Captures) {
      $st = (Q 'state') | ConvertFrom-Json; $wr = $st.window_rect; $sr = $st.shape_rect
      $outside = [ShimaProbe]::PidAt($wr.left + 5, $wr.bottom - 5)
      $inside = [ShimaProbe]::PidAt([int](($sr.left + $sr.right) / 2), [int](($sr.top + $sr.bottom) / 2))
      Write-Host "HITTEST outside_is_shima=$($outside -eq $proc.Id) inside_is_shima=$($inside -eq $proc.Id)"
      Write-Host (Cap "collapsed-$d")
    }

    $peak = @{ private_mb = $i1.private_mb; ws_mb = $i1.ws_mb }
    $a0 = Snap $proc
    for ($c = 0; $c -lt $Cycles; $c++) {
      Animate $proc 'expand' $peak
      if ($Captures -and $c -eq 0) { Write-Host (Cap "expanded-$d") }
      Animate $proc 'collapse' $peak
    }
    $a1 = Snap $proc; Write-Host ("SAMPLE anim_end " + ($a1 | ConvertTo-Json -Compress))
    Start-Sleep -Seconds 5
    $i2 = Snap $proc; Write-Host ("SAMPLE idle_after_anim " + ($i2 | ConvertTo-Json -Compress))
    $fg1 = [ShimaProbe]::FgPid()

    $sw = [Diagnostics.Stopwatch]::StartNew()
    [void](Q 'quit')
    $exited = $proc.WaitForExit(10000)
    $quitMs = $sw.ElapsedMilliseconds
    $frames = $a1.state.frames_rendered_total - $a0.state.frames_rendered_total
    $animCpu = [math]::Round($a1.cpu_ms - $a0.cpu_ms, 1)
    [pscustomobject]@{
      driver = $d
      renderer = $i1.state.renderer
      idle_seconds = $IdleSeconds
      idle_cpu_ms = [math]::Round($i1.cpu_ms - $i0.cpu_ms, 1)
      idle_frames = $i1.state.frames_rendered_total - $i0.state.frames_rendered_total
      idle_animations = $i1.state.animations_started - $i0.state.animations_started
      idle_mode = $i1.state.mode
      style = $i1.state.style
      plugins_running = $running
      idle_private_mb = $i1.private_mb
      idle_ws_mb = $i1.ws_mb
      anim_cycles = $Cycles
      anim_cpu_ms = $animCpu
      anim_frames = $frames
      anim_cpu_ms_per_frame = $(if ($frames -gt 0) { [math]::Round($animCpu / $frames, 3) } else { $null })
      anim_peak_private_mb = $peak.private_mb
      anim_peak_ws_mb = $peak.ws_mb
      last_anim_ms = $a1.state.last_anim_ms
      after_anim_private_mb = $i2.private_mb
      handles = $i2.handles
      threads = $i2.threads
      took_foreground = ($fg0 -eq $proc.Id) -or ($fg1 -eq $proc.Id)
      quit_ms = $quitMs
      exited = $exited
    }
  } finally {
    # Never leave the island on Raul's screen: quit it if the pipe is ours, else kill it.
    if (-not $proc.HasExited) {
      if ($ours) { try { [void](Q 'quit') } catch { } }
      if (-not $proc.WaitForExit(5000)) { Write-Host "KILLED pid=$($proc.Id)"; $proc.Kill() }
    }
  }
}

$drivers = if ($Driver -eq 'both') { @('hw', 'warp') } else { @($Driver) }
$results = @()
try {
  foreach ($d in $drivers) {
    $r = Measure-Driver $d
    if ($r) { "RESULT " + ($r | ConvertTo-Json -Compress); $results += $r }
  }
} finally {
  if ($Plugins.Count -gt 0 -or $Captures -or $Style) { Remove-Item $data -Recurse -Force -ErrorAction SilentlyContinue }
  Resume-DailyShima $daily
}
"REFRESH_HZ " + ((Get-CimInstance Win32_VideoController | ForEach-Object { $_.CurrentRefreshRate }) -join ',')
$results | Format-Table driver, renderer, idle_private_mb, idle_ws_mb, idle_cpu_ms, idle_frames, anim_peak_private_mb, anim_peak_ws_mb, anim_cpu_ms_per_frame, took_foreground -AutoSize | Out-String -Width 200
if ($results.Count -ne $drivers.Count) { exit 1 }
