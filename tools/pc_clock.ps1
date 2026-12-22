<#
.SYNOPSIS
  Shima F3a check of the built-in clock on the PC, driven only through the control pipe and the
  settings CLI: its text is Windows' own short time, one frame per minute on the minute and none
  in between, time/resume/format messages re-arm it, an installed plugin with a pill outranks it,
  the user's plugin order ranks alerts, and with the clock off the pill is empty.

.DESCRIPTION
  Expects shima.exe, shima-settings.exe and plugins\hello next to this script (pushed by
  `./dev.sh pc-clock`). Everything runs on a throwaway SHIMA_DATA_DIR: hello is installed there
  and approved with the settings CLI (its first start is taken before the island shows, so the
  antivirus hold doesn't count against the time on screen). SHIMA_DEV=1 enables the pipe's dev
  commands (`raise`, `hover`, `invoke`, `sim`); WNL_NO_ACTIVATE=1. Never moves the mouse, never
  changes the user's settings: Windows' format is only read (`shima.exe --clock-check` and this
  PowerShell's culture, both with the user's overrides). Prints parseable lines (CHECK, STARTED,
  OWNER, RANK, CLOCK, PAGE, FRAMES, SIM, EMPTY, QUIT, LEFT, FOREGROUND, CLEANUP) and one
  `CAP|<tag>|<mode>|<dpi>|<l,t,r,b>|<base64 png>` per capture of the island's shape rect only.
  The island is on screen for about 2.5 minutes ($FrameSeconds of collapsed idle plus the
  checks); whatever happens it is closed and the data folder removed.
#>
param(
  [string]$Exe = $(Join-Path $PSScriptRoot 'shima.exe'),
  [int]$FrameSeconds = 125
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'pc_daily.ps1')
# The user's daily Shima holds the pipe's name: paused for this run, resumed in the finally.
$daily = Suspend-DailyShima
$script = [Diagnostics.Stopwatch]::StartNew()
$root = Split-Path $Exe
$settings = Join-Path $root 'shima-settings.exe'
$data = Join-Path $root 'clock-run'
if (Test-Path $data) { Remove-Item $data -Recurse -Force }
$env:SHIMA_DATA_DIR = $data
$env:SHIMA_DEV = '1'
$env:WNL_NO_ACTIVATE = '1'
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class ShimaClk {
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  public static uint FgPid() { uint p; GetWindowThreadProcessId(GetForegroundWindow(), out p); return p; }
}
'@

function Q($c) {
  $p = New-Object IO.Pipes.NamedPipeClientStream('.', $ShimaPipeName, [IO.Pipes.PipeDirection]::InOut)
  $p.Connect(3000); $w = New-Object IO.StreamWriter($p); $w.AutoFlush = $true; $w.WriteLine($c)
  $r = New-Object IO.StreamReader($p); $x = $r.ReadLine(); $p.Dispose(); $x
}
function St { (Q 'state') | ConvertFrom-Json }
function Plugin($id) { (Q 'plugins') | ConvertFrom-Json | ForEach-Object { $_ } | Where-Object { $_.id -eq $id } }
function Until([scriptblock]$cond, [int]$ms = 10000) {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($sw.ElapsedMilliseconds -lt $ms) { if (& $cond) { return $true }; Start-Sleep -Milliseconds 100 }
  return $false
}
function Settled { [void](Until { -not (St).animating } 3000) }
function Box($id) { ((Q 'boxes') | ConvertFrom-Json).boxes | Where-Object { $_.id -eq $id } | Select-Object -First 1 }
# A run of one of our exes with output captured (async read before the wait: the timeout works).
function Run($file, $arguments) {
  $psi = New-Object Diagnostics.ProcessStartInfo $file
  $psi.Arguments = $arguments; $psi.WorkingDirectory = $root; $psi.UseShellExecute = $false
  $psi.CreateNoWindow = $true; $psi.RedirectStandardOutput = $true; $psi.RedirectStandardInput = $true
  $p = [Diagnostics.Process]::Start($psi); $p.StandardInput.Close(); $o = $p.StandardOutput.ReadToEndAsync()
  if (-not $p.WaitForExit(30000)) { $p.Kill(); return 'TIMEOUT' }
  $o.Result.Trim()
}
$fgTaken = $false
function Fg { if ([ShimaClk]::FgPid() -eq $proc.Id) { $script:fgTaken = $true } }
function Cap($tag) {
  Settled; Fg
  # Fail closed: never a capture while the music built-in could show the user's music.
  if ((Plugin 'music').state -ne 'Disabled') { "SKIPPED capture=$tag music_enabled"; return }
  $st = St; $r = $st.shape_rect; $cw = [int]($r.right - $r.left); $ch = [int]($r.bottom - $r.top)
  $bmp = [Drawing.Bitmap]::new($cw, $ch)
  $g = [Drawing.Graphics]::FromImage($bmp); $g.CopyFromScreen([int]$r.left, [int]$r.top, 0, 0, [Drawing.Size]::new($cw, $ch)); $g.Dispose()
  $ms = New-Object IO.MemoryStream; $bmp.Save($ms, [Drawing.Imaging.ImageFormat]::Png); $bmp.Dispose()
  "CAP|$tag|$($st.mode)|$($st.dpi)|$($r.left),$($r.top),$($r.right),$($r.bottom)|" + [Convert]::ToBase64String($ms.ToArray())
}
# Windows' short time now, three ways, in the same minute: the island's pill (box label),
# shima.exe --clock-check (GetTimeFormatEx) and .NET Framework's culture (NLS, user overrides).
function Reads {
  for ($i = 0; $i -lt 3; $i++) {
    $m0 = (Get-Date).Minute
    $pill = (Box 'time').label
    $chk = (Run $Exe '--clock-check') | ConvertFrom-Json
    $culture = Get-Culture
    $net = (Get-Date).ToString($culture.DateTimeFormat.ShortTimePattern, $culture)
    $netDate = (Get-Date).ToString($culture.DateTimeFormat.LongDatePattern, $culture)
    if ((Get-Date).Minute -eq $m0 -and $chk.minute -eq $m0) {
      return [pscustomobject]@{ pill = $pill; shima = $chk.short_time; net = $net; picture = $chk.short_time_picture; net_picture = $culture.DateTimeFormat.ShortTimePattern; date = $chk.long_date; net_date = $netDate }
    }
  }
}

New-Item -ItemType Directory -Force (Join-Path $data 'Local\plugins') | Out-Null
Copy-Item (Join-Path $root 'plugins\hello') (Join-Path $data 'Local\plugins\hello') -Recurse
$approved = Run $settings '--approve hello'
# The music built-in would show the user's own music on the pill (and in the captures): off here,
# and the run stops unless that was confirmed (Cap checks it again before every capture).
$musicOff = Run $settings '--disable music'
if (-not "$musicOff".StartsWith('OK')) { "DISABLE_MUSIC_FAILED $musicOff"; exit 1 }
# hello's first start on new bytes waits for the antivirus: taken now, before the island shows.
[void](Run (Join-Path $data 'Local\plugins\hello\hello.exe') '')
$pre = (Run $Exe '--clock-check') | ConvertFrom-Json
"CHECK approve=$($approved.StartsWith('OK approve hello')) clock_check_picture=$($pre.short_time_picture)"
# The user may be in a full-screen app (Windows says busy: no banner pops); the rank check needs
# banners, so this run pins the state to free.
$proc = Start-Process -FilePath $Exe -ArgumentList '--dev-presence', 'free' -WorkingDirectory $root -PassThru
$started = $proc.StartTime
$ours = $false
try {
  $sw = [Diagnostics.Stopwatch]::StartNew(); $up = $false
  while (-not $up -and $sw.ElapsedMilliseconds -lt 30000) { try { [void](Q 'ping'); $up = $true } catch { Start-Sleep -Milliseconds 100 } }
  if (-not $up) { "NO_PIPE exited=$($proc.HasExited)"; exit 1 }
  $ours = ((St).pid -eq $proc.Id)
  if (-not $ours) { 'PIPE_NOT_OURS'; exit 1 }
  "STARTED pid=$($proc.Id) pipe_ms=$($sw.ElapsedMilliseconds)"

  # An installed plugin with a pill (relevance 10) outranks the clock (relevance 0).
  [void](Until { (Plugin 'hello').state -eq 'Running' -and (Plugin 'clock').state -eq 'Running' -and (St).owner -eq 'hello' } 20000); Settled
  $c = Plugin 'clock'
  "OWNER owner=$((St).owner) clock=$($c.state)/$($c.consent)/builtin=$($c.builtin) clock_pid=$($c.pid) ranks=hello:$((Plugin 'hello').rank),clock:$($c.rank)"
  # hello's own start-up alert leaves the banner first (then it is only listed).
  [void](Until { -not (St).banner } 15000)
  Cap 'pill-hello-over-clock'

  # Same severity: the plugin higher in the user's order takes the banner; moved in settings, at once.
  $ra = Q 'raise warn ranka hello'; $rb = Q 'raise warn rankb clock'; Settled
  $before = (St).banner
  $moved = Run $settings '--move clock up'
  [void](Until { (St).banner -eq 'clock/rankb' } 3000); Settled
  $after = (St).banner
  Cap 'banner-rank-clock'
  [void](Q 'hover on'); [void](Until { (St).hovering } 3000); Settled
  for ($i = 0; $i -lt 3 -and (St).banner; $i++) { [void](Q 'invoke banner:dismiss'); Settled }
  [void](Q 'hover off'); [void](Until { -not (St).hovering } 3000); Settled
  "RANK before=$before move=[$moved] after=$after left=$((St).banner) order=clock:$((Plugin 'clock').rank),hello:$((Plugin 'hello').rank) presence=$((St).presence) raised=[$ra $rb]"

  # hello off: the clock owns the pill, in Windows' format.
  $off = Run $settings '--disable hello'
  [void](Until { (St).owner -eq 'clock' } 10000); Settled
  $r = Reads
  "CLOCK owner=$((St).owner) disable=[$off] pill=[$($r.pill)] shima=[$($r.shima)] net=[$($r.net)] picture=[$($r.picture)] net_picture=[$($r.net_picture)] same=$($r.pill -eq $r.shima -and $r.shima -eq $r.net)"
  Cap 'pill-clock'
  [void](Q 'expand'); Settled
  "PAGE tab=$((St).tab) time=[$((Box 'now').label)] date=[$((Box 'date').label)] shima_date=[$($r.date)] net_date=[$($r.net_date)]"
  Cap 'page-clock'
  [void](Q 'collapse'); Settled

  # Collapsed and idle: one frame per minute, on the minute, none in between.
  $i0 = St; $proc.Refresh(); $cpu0 = $proc.TotalProcessorTime.TotalMilliseconds
  $t0 = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
  $last = $i0.frames_rendered_total; $offsets = @(); $texts = @()
  $fw = [Diagnostics.Stopwatch]::StartNew()
  while ($fw.ElapsedMilliseconds -lt $FrameSeconds * 1000) {
    Start-Sleep -Milliseconds 1000
    $s = St
    if ($s.frames_rendered_total -ne $last) {
      $offsets += ($s.last_frame_ms % 60000)
      $texts += (Box 'time').label
      $last = $s.frames_rendered_total
    }
  }
  $i1 = St; $proc.Refresh(); Fg
  $t1 = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
  $boundaries = [math]::Floor($t1 / 60000) - [math]::Floor($t0 / 60000)
  $frames = $i1.frames_rendered_total - $i0.frames_rendered_total
  "FRAMES seconds=$FrameSeconds frames=$frames timer_frames=$($i1.timer_frames - $i0.timer_frames) boundaries=$boundaries offsets_ms=[$($offsets -join ',')] max_offset_ms=$(($offsets | Measure-Object -Maximum).Maximum) animations=$($i1.animations_started - $i0.animations_started) hovering=$($i1.hovering) cpu_ms=$([math]::Round($proc.TotalProcessorTime.TotalMilliseconds - $cpu0)) texts=[$($texts -join ',')] due_aligned=$($i1.timer_due_ms % 60000 -eq 0)"

  # The system's time-set, resume and regional-format messages (posted to the island's own window
  # by the dev pipe): handled, the minute timer re-armed on the minute, nothing redrawn.
  $s0 = St; $each = @()
  foreach ($e in 'timechange', 'resume', 'intl') {
    $n0 = (St).system_events; $reply = Q "sim $e"
    [void](Until { (St).system_events -gt $n0 } 2000)
    $each += "$e=$((St).system_events - $n0)"
    if ($reply -notmatch '"ok":true') { $each += "[$reply]" }
  }
  $s1 = St; $now = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
  "SIM events=$($s1.system_events - $s0.system_events) frames=$($s1.frames_rendered_total - $s0.frames_rendered_total) due_aligned=$($s1.timer_due_ms % 60000 -eq 0) due_in_ms=$($s1.timer_due_ms - $now) each=$($each -join ',')"

  # The clock off too: nobody owns the pill, which stays an empty capsule.
  $off2 = Run $settings '--disable clock'
  [void](Until { -not (St).owner } 10000); Settled
  $b = (Box 'pill/empty')
  "EMPTY owner=$((St).owner) mode=$((St).mode) disable=[$off2] box=$($b.id) label=$($b.label) timer_due=$((St).timer_due_ms)"
  Cap 'pill-empty'

  $sw3 = [Diagnostics.Stopwatch]::StartNew()
  [void](Q 'quit')
  $exited = $proc.WaitForExit(10000)
  "QUIT exited=$exited quit_ms=$($sw3.ElapsedMilliseconds) on_screen_s=$([math]::Round(((Get-Date) - $started).TotalSeconds))"
  Start-Sleep -Milliseconds 300
  $left = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Where-Object { $_.ExecutablePath -like "$root\*" -and $_.ProcessId -ne $PID -and $_.CreationDate -ge $started })
  "LEFT pids=[$(($left | ForEach-Object { $_.ProcessId }) -join ',')] script_ms=$($script.ElapsedMilliseconds)"
  "FOREGROUND taken=$fgTaken"
} finally {
  if (-not $proc.HasExited) {
    if ($ours) { try { [void](Q 'quit') } catch { } }
    if (-not $proc.WaitForExit(8000)) { "KILLED pid=$($proc.Id)"; $proc.Kill() }
  }
  $leftover = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Where-Object { $_.ExecutablePath -like "$root\*" -and $_.ProcessId -ne $PID -and $_.CreationDate -ge $started })
  foreach ($c in $leftover) { "KILLED child pid=$($c.ProcessId)"; Stop-Process -Id $c.ProcessId -Force -ErrorAction SilentlyContinue }
  Remove-Item $data -Recurse -Force -ErrorAction SilentlyContinue
  "CLEANUP data_removed=$(-not (Test-Path $data))"
  Resume-DailyShima $daily
}
