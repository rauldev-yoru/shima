<#
.SYNOPSIS
  Pause the user's daily Shima for a PC test run and bring it back afterwards.

.DESCRIPTION
  Dot-sourced by every pc_*.ps1 and measure_island.ps1 (Suspend-DailyShima before the dev island
  starts, Resume-DailyShima as the last step of the script's finally; also the shared pipe
  helpers Q, St, Until, Plugin, Settled, Centre and Tap), or run by dev.sh:
  -DailyAction suspend before a run without a script of its own (pc-show-settings), and
  -DailyAction resume after every run (a no-op unless a pause is still recorded).

  The daily island is the Shima answering the control pipe from an exe OUTSIDE this script's
  folder (the dev folder): an installed copy, or any other. It is never killed or started here:
  `suspend <ms>` asks it to hide and give up the pipe's name, so the dev build can start, and
  Resume-DailyShima sets the resume event it named and waits until it answers again (it retries
  while a dev island still holds the name). If the harness dies first, the island comes back on
  its own after <ms>; the pause is also recorded in daily-paused.txt (pid and event name only) so
  dev.sh can resume it after a timed-out exec. A Shima from the dev folder is left to the calling
  script (it handles its own leftovers). Prints DAILY lines, never the daily exe's path.
#>
param(
  [ValidateSet('', 'suspend', 'resume')][string]$DailyAction = ''
)

$ShimaDailyMarker = Join-Path $PSScriptRoot 'daily-paused.txt'
# This user's control pipe, named like shima-store's pipe_name_for: SHA-256 of the SID text, the
# first 16 hex digits (pipe names are machine-wide; every Windows user gets their own).
$ShimaPipeName = 'shima-control-' + (-join ([Security.Cryptography.SHA256]::Create().ComputeHash([Text.Encoding]::UTF8.GetBytes([Security.Principal.WindowsIdentity]::GetCurrent().User.Value)) | Select-Object -First 8 | ForEach-Object { $_.ToString('x2') }))

# One request line to whatever island owns the pipe; $null when none answers in time.
function Send-ShimaPipe([string]$Line, [int]$ConnectMs = 1500) {
  $p = New-Object IO.Pipes.NamedPipeClientStream('.', $ShimaPipeName, [IO.Pipes.PipeDirection]::InOut)
  try {
    $p.Connect($ConnectMs)
    $w = New-Object IO.StreamWriter($p); $w.AutoFlush = $true; $w.WriteLine($Line)
    (New-Object IO.StreamReader($p)).ReadLine()
  } catch { $null } finally { $p.Dispose() }
}

# The test scripts' pipe client: one request line, its answer; THROWS when no island answers in
# 3 s (a script step must fail loudly, unlike Send-ShimaPipe's $null for "none running").
function Q($c) {
  $p = New-Object IO.Pipes.NamedPipeClientStream('.', $ShimaPipeName, [IO.Pipes.PipeDirection]::InOut)
  try {
    $p.Connect(3000); $w = New-Object IO.StreamWriter($p); $w.AutoFlush = $true; $w.WriteLine($c)
    (New-Object IO.StreamReader($p, [Text.Encoding]::UTF8)).ReadLine()
  } finally { $p.Dispose() }
}
function St { (Q 'state') | ConvertFrom-Json }
# A script that reads timings of a few hundred ms (hover, leave grace) sets this lower once, and
# every Until without an explicit step, Settled's included, polls at that rate.
$ShimaStepMs = 100
# Poll $cond every $step ms for at most $ms; whether it became true.
function Until([scriptblock]$cond, [int]$ms = 10000, [int]$step = $ShimaStepMs) {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($sw.ElapsedMilliseconds -lt $ms) { if (& $cond) { return $true }; Start-Sleep -Milliseconds $step }
  return $false
}
function Plugin($id) { (Q 'plugins') | ConvertFrom-Json | ForEach-Object { $_ } | Where-Object { $_.id -eq $id } }
function Settled { [void](Until { -not (St).animating } 3000) }
# Centre of box $id in frame DIPs, as whole numbers (the PC's locale writes decimals with a comma).
function Centre($id) {
  $b = ((Q 'boxes') | ConvertFrom-Json).boxes | Where-Object { $_.id -eq $id } | Select-Object -First 1
  if ($b) { '{0} {1}' -f [int][math]::Round($b.rect[0] + $b.rect[2] / 2), [int][math]::Round($b.rect[1] + $b.rect[3] / 2) }
}
# Press and release at a point, by position, like the mouse (dev pipe `tap`).
function Tap($xy) { ((Q "tap $xy") | ConvertFrom-Json).effect }

# The style a run tests (`notch`/`island`, empty = the default), saved into the run's throwaway
# SHIMA_DATA_DIR through the settings CLI before the island starts; whether it was saved.
function Set-TestStyle([string]$Style) {
  if (-not $Style) { return $true }
  $psi = New-Object Diagnostics.ProcessStartInfo (Join-Path $PSScriptRoot 'shima-settings.exe')
  $psi.Arguments = "--style $Style"; $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true; $psi.RedirectStandardOutput = $true
  $p = [Diagnostics.Process]::Start($psi); $o = $p.StandardOutput.ReadToEndAsync()
  if (-not $p.WaitForExit(30000)) { $p.Kill(); Write-Host 'STYLE_FAILED timeout'; return $false }
  if ($o.Result.StartsWith("OK style $Style")) { return $true }
  Write-Host "STYLE_FAILED $($o.Result.Trim())"; $false
}
# The island's style as drawn: its name and the body's distance from the window's top (px).
function Style-Line($s) { "STYLE got=$($s.style) top=$($s.shape_rect.top - $s.window_rect.top)" }

function Suspend-DailyShima([int]$Ms = 600000) {
  $st = Send-ShimaPipe 'state'
  if (-not $st) { Write-Host 'DAILY none'; return $null }
  $id = [int]($st | ConvertFrom-Json).pid
  $proc = Get-Process -Id $id -ErrorAction SilentlyContinue
  if (-not $proc -or -not $proc.Path) { Write-Host "DAILY unknown pid=$id"; return $null }
  $dev = (Resolve-Path $PSScriptRoot).Path.TrimEnd('\') + '\'
  if ($proc.Path.StartsWith($dev, [StringComparison]::OrdinalIgnoreCase)) { Write-Host "DAILY none dev_instance pid=$id"; return $null }
  $sw = [Diagnostics.Stopwatch]::StartNew()
  $reply = Send-ShimaPipe "suspend $Ms"
  $j = if ($reply) { $reply | ConvertFrom-Json } else { $null }
  if (-not $j -or -not $j.ok) { Write-Host "DAILY suspend_failed pid=$id"; throw 'the daily Shima did not pause: no dev island can start' }
  Set-Content -Path $ShimaDailyMarker -Value "$id|$($j.resume_event)" -Encoding ASCII
  # The name is free once the island closed its end.
  $free = $false
  while (-not $free -and $sw.ElapsedMilliseconds -lt 3000) { $free = -not (Send-ShimaPipe 'ping' 100) }
  Write-Host "DAILY paused pid=$id ms=$Ms pipe_free=$free pause_ms=$($sw.ElapsedMilliseconds)"
  [pscustomobject]@{ pid = $id; event = $j.resume_event }
}

# $Daily: what Suspend-DailyShima returned; $null reads the recorded pause (if any).
function Resume-DailyShima($Daily) {
  if (-not $Daily) {
    if (-not (Test-Path $ShimaDailyMarker)) { return }
    $f = (Get-Content $ShimaDailyMarker -Raw).Trim().Split('|')
    $Daily = [pscustomobject]@{ pid = [int]$f[0]; event = $f[1] }
  }
  Remove-Item $ShimaDailyMarker -Force -ErrorAction SilentlyContinue
  if (-not (Get-Process -Id $Daily.pid -ErrorAction SilentlyContinue)) { Write-Host "DAILY gone pid=$($Daily.pid)"; return }
  $set = $false
  try { $e = [Threading.EventWaitHandle]::OpenExisting($Daily.event); $set = $e.Set(); $e.Dispose() } catch { }
  $sw = [Diagnostics.Stopwatch]::StartNew(); $back = $false
  while (-not $back -and $sw.ElapsedMilliseconds -lt 15000) {
    $s = Send-ShimaPipe 'state' 300
    # Back = its own pipe again and no longer suspended (the user may have hidden it, or a game holds its monitor).
    if ($s) { $j = $s | ConvertFrom-Json; $back = ([int]$j.pid -eq $Daily.pid) -and ($j.hidden -ne 'suspended') }
    if (-not $back) { Start-Sleep -Milliseconds 100 }
  }
  Write-Host "DAILY resumed pid=$($Daily.pid) event_set=$set back=$back resume_ms=$($sw.ElapsedMilliseconds)"
}

if ($DailyAction -eq 'suspend') { [void](Suspend-DailyShima) }
if ($DailyAction -eq 'resume') { Resume-DailyShima $null }
