<#
.SYNOPSIS
  Shima F5c check of the expanded page on the PC, driven only through the control pipe: the page
  a banner clicked before the hover time ran out opens closes on leave, the pipe's `expand` stays
  until the mouse has been on it, and what a plugin's republish costs with the page open (an
  identical view, a view whose height flips, a same-size change).

.DESCRIPTION
  Expects shima.exe, shima-settings.exe and plugins\{hello,hello-steady,hello-flap} next to this
  script (pushed by `./dev.sh pc-page`; hello-steady / hello-flap are hello-py with --steady /
  --flap). Starts the island with SHIMA_DEV=1, `--dev-dry-effects` (nothing opens),
  `--dev-presence free`, WNL_NO_ACTIVATE=1 and a throwaway SHIMA_DATA_DIR; the music built-in is
  turned off there first. Never moves the mouse or types: `hover on|off` and `tap` are pipe
  commands through the same hover intent and click path as the mouse. The island still reads the
  real cursor after each shape change, so with the user's pointer resting over the island's window
  (b) and (c) print `SKIP cursor_over_island` instead of a result. Prints parseable lines
  (STARTED, LEAVE_BANNER, PINNED, PINNED_LEAVE, STEADY, FLAP, TICK, QUIT, LEFT, FOREGROUND). The
  island and its plugins are gone at the end, the data folder is removed and the daily Shima is
  resumed.
#>
param(
  [string]$Exe = $(Join-Path $PSScriptRoot 'shima.exe'),
  [ValidateSet('', 'notch', 'island')][string]$Style = ''
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'pc_daily.ps1')
$daily = Suspend-DailyShima
$script = [Diagnostics.Stopwatch]::StartNew()
$root = Split-Path $Exe
$data = Join-Path $root 'page-run'
if (Test-Path $data) { Remove-Item $data -Recurse -Force }
$env:SHIMA_DATA_DIR = $data
$env:SHIMA_DEV = '1'
$env:WNL_NO_ACTIVATE = '1'
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class ShimaPage {
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  public static uint FgPid() { uint p; GetWindowThreadProcessId(GetForegroundWindow(), out p); return p; }
  [StructLayout(LayoutKind.Sequential)] public struct P { public int X; public int Y; }
  // Physical pixels, like the island's window_rect, whatever this process's DPI awareness.
  [DllImport("user32.dll")] public static extern bool GetPhysicalCursorPos(out P p);
}
'@
# The user's real pointer resting on the island's window counts as the mouse being on it.
function Cursor-Over {
  $p = New-Object ShimaPage+P; if (-not [ShimaPage]::GetPhysicalCursorPos([ref]$p)) { return $false }
  $w = (St).window_rect; $p.X -ge $w.left -and $p.X -lt $w.right -and $p.Y -ge $w.top -and $p.Y -lt $w.bottom
}

# The leave grace and the banner's input guard are a few hundred ms: poll finer than the default.
$ShimaStepMs = 50
function Hover-On { [void](Q 'hover on'); [void](Until { (St).hovering -and (St).mode -eq 'page' } 3000); Settled }
function Closed { $c = Until { (St).mode -ne 'page' } 2000; Settled; $c }
# The leave: the grace runs out, then whatever the mouse opened closes.
function Leave { [void](Q 'hover off'); Closed }
# Clicks resolve by position on the frame on screen; the banner and the question ignore them for
# 400 ms after they appear (input guard, reported by `state`).
function Unguarded { [void](Until { $s = St; -not $s.animating -and (-not $s.guard_until_ms -or $s.guard_until_ms -lt [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()) } 3000) }
function Tap-Box($id) { $xy = Centre $id; if (-not $xy) { return "no box $id" }; Tap $xy }
function Tab($id) { if ((St).tab -ne $id) { [void](Tap-Box "tab:$id"); Settled } }
$fgTaken = $false
function Fg {
  $fp = [ShimaPage]::FgPid()
  if ($fp -eq $proc.Id -or @(Children | Where-Object { $_.ProcessId -eq $fp }).Count -gt 0) { $script:fgTaken = $true }
}
function Children { @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$($proc.Id)" -ErrorAction SilentlyContinue) }
# Frames, animations, plugin revisions and the shape heights seen while $id's page stays open.
function Cost($id, [int]$ms) {
  $s0 = St; $r0 = (Plugin $id).view_rev; $hs = @{}
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($sw.ElapsedMilliseconds -lt $ms) { $s = St; $hs[[int]($s.shape_rect.bottom - $s.shape_rect.top)] = 1; Start-Sleep -Milliseconds 100 }
  $s1 = St
  "revs=$((Plugin $id).view_rev - $r0) frames=$($s1.frames_rendered_total - $s0.frames_rendered_total) animations=$($s1.animations_started - $s0.animations_started) heights=$((@($hs.Keys) | Sort-Object) -join ',') tab=$($s1.tab) mode=$($s1.mode)"
}

$psi = New-Object Diagnostics.ProcessStartInfo (Join-Path $root 'shima-settings.exe')
$psi.Arguments = '--disable music'; $psi.WorkingDirectory = $root; $psi.UseShellExecute = $false
$psi.CreateNoWindow = $true; $psi.RedirectStandardOutput = $true
$off = [Diagnostics.Process]::Start($psi); $offOut = $off.StandardOutput.ReadToEndAsync()
if (-not $off.WaitForExit(30000)) { $off.Kill(); 'DISABLE_MUSIC_FAILED timeout'; Resume-DailyShima $daily; exit 1 }
if (-not $offOut.Result.StartsWith('OK')) { "DISABLE_MUSIC_FAILED $($offOut.Result.Trim())"; Resume-DailyShima $daily; exit 1 }
if (-not (Set-TestStyle $Style)) { Resume-DailyShima $daily; exit 1 }
$names = @('hello', 'hello-steady', 'hello-flap')
$plugArgs = @(); foreach ($n in $names) { $plugArgs += @('--plugin', ('"' + (Join-Path $root "plugins\$n") + '"')) }
$plugArgs += @('--dev-dry-effects', '--dev-presence', 'free')
$proc = Start-Process -FilePath $Exe -ArgumentList $plugArgs -WorkingDirectory $root -PassThru
$started = $proc.StartTime
$ours = $false
try {
  $sw = [Diagnostics.Stopwatch]::StartNew(); $up = $false
  while (-not $up -and $sw.ElapsedMilliseconds -lt 30000) { try { [void](Q 'ping'); $up = $true } catch { Start-Sleep -Milliseconds 100 } }
  if (-not $up) { "NO_PIPE exited=$($proc.HasExited)"; exit 1 }
  $ours = ((St).pid -eq $proc.Id)
  if (-not $ours) { 'PIPE_NOT_OURS'; exit 1 }
  $running = Until { @($names | Where-Object { (Plugin $_).state -ne 'Running' }).Count -eq 0 } 30000
  "STARTED pid=$($proc.Id) pipe_ms=$($sw.ElapsedMilliseconds) plugins_running=$running"
  Style-Line (St)
  # hello's start alert would take the surface: dismissed (its controls show while hovered).
  foreach ($i in 1..4) {
    if (-not (St).banner) { break }
    Unguarded; [void](Q 'hover on'); [void](Until { (St).hovering } 3000); Unguarded
    [void](Q 'invoke banner:dismiss'); [void](Q 'hover off'); [void](Until { -not (St).hovering } 3000); Settled
  }
  "BANNERS_CLEARED banner=$((St).banner) mode=$((St).mode)"

  # (a) A banner clicked right away: the click lands before the hover time (F5c's page that stayed).
  [void](Q 'raise warn f5c hello'); [void](Until { (St).banner -eq 'hello/f5c' } 3000); Unguarded
  [void](Q 'hover on'); $b = Tap-Box 'banner:open'; $bm = (St).mode; Settled
  $c = Leave; "LEAVE_BANNER click=[$b]/$bm closed=$c mode=$((St).mode)"
  [void](Until { -not (St).banner } 10000)

  if (Cursor-Over) {
    'SKIP cursor_over_island'
  } else {
    # (b) The pipe's expand stays, also after a tap on it, until the mouse has been on it.
    [void](Q 'expand'); Settled; [void](Tap-Box 'tab:hello-steady'); [void](Q 'hover off'); Start-Sleep -Milliseconds 900
    "PINNED mode=$((St).mode) tab=$((St).tab)"
    Hover-On; $c = Leave; "PINNED_LEAVE closed=$c mode=$((St).mode)"

    # (c) What republishing costs with the page open (pinned, so nothing closes it meanwhile).
    [void](Q 'expand'); Settled; Tab 'hello-steady'; Start-Sleep -Milliseconds 500
    "STEADY $(Cost 'hello-steady' 6500)"
    Tab 'hello-flap'; Start-Sleep -Milliseconds 500
    "FLAP $(Cost 'hello-flap' 6500)"
    Tab 'hello'; Start-Sleep -Milliseconds 500
    "TICK $(Cost 'hello' 6500)"
    Fg
    [void](Q 'collapse'); Settled
  }

  $sw3 = [Diagnostics.Stopwatch]::StartNew()
  [void](Q 'quit')
  $exited = $proc.WaitForExit(10000)
  "QUIT exited=$exited quit_ms=$($sw3.ElapsedMilliseconds)"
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
  Resume-DailyShima $daily
}
