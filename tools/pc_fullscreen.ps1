<#
.SYNOPSIS
  Shima F3.5b check on the PC: the island hides over a full-screen window on its monitor and
  comes back, event-driven, without drawing or spending CPU while hidden; lock, display off,
  work area, resume and sign-out handling through the dev pipe's `sim`.

.DESCRIPTION
  Expects shima.exe, shima-settings.exe, shima-fs-fixture.exe and plugins\hello next to this
  script (pushed by `./dev.sh pc-fullscreen`). Starts the island with SHIMA_DEV=1 and a
  throwaway SHIMA_DATA_DIR (music off, hello installed, approved and off, so the clock owns the
  pill). The test windows are the fixture's own: nearly invisible (alpha 1), click-through,
  at the bottom of the z-order and never activated, judged through `sim foreground <hwnd>`. One
  bounded exception, approved by the user: REAL asks Windows ONCE to make the fixture's
  full-screen window the foreground (never forced, never with input; granted only when the
  user's foreground lock allows it), waits for the island to hide through the real hooks, and
  gives the foreground back at once (< 5 s); otherwise it is skipped. Never locks the session,
  turns the display off or changes a setting: those are `sim` messages to the island's window.
  Prints parseable lines (STARTED, BASE, HOOKS, COVER, HIDDEN_IDLE, CRIT, SHOW, MAXIMIZED,
  CLOAKED, OTHER, REAL, LOCK, DISPLAY, WORKAREA, RESUME, IDLE, ENDSESSION, FOREGROUND, CLEANUP).
  Whatever happens, the island, the fixture and the data folder are gone at the end.
#>
param(
  [string]$Exe = $(Join-Path $PSScriptRoot 'shima.exe'),
  [ValidateSet('', 'notch', 'island')][string]$Style = ''
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'pc_daily.ps1')
# The user's daily Shima holds the pipe's name: paused for this run, resumed in the finally.
$daily = Suspend-DailyShima
$root = Split-Path $Exe
$settings = Join-Path $root 'shima-settings.exe'
$data = Join-Path $root 'fs-run'
if (Test-Path $data) { Remove-Item $data -Recurse -Force }
$env:SHIMA_DATA_DIR = $data
$env:SHIMA_DEV = '1'
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class ShimaFs {
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  public static uint FgPid() { uint p; GetWindowThreadProcessId(GetForegroundWindow(), out p); return p; }
}
'@

function Run($file, $arguments) {
  $psi = New-Object Diagnostics.ProcessStartInfo $file
  $psi.Arguments = $arguments; $psi.WorkingDirectory = $root; $psi.UseShellExecute = $false
  $psi.CreateNoWindow = $true; $psi.RedirectStandardOutput = $true; $psi.RedirectStandardInput = $true
  $p = [Diagnostics.Process]::Start($psi); $p.StandardInput.Close(); $o = $p.StandardOutput.ReadToEndAsync()
  if (-not $p.WaitForExit(30000)) { $p.Kill(); return 'TIMEOUT' }
  $o.Result.Trim()
}
# One fixture command and its answer line (5 s at most).
function Fx($cmd) {
  $fx.StandardInput.WriteLine($cmd)
  $t = $fx.StandardOutput.ReadLineAsync()
  if ($t.Wait(5000)) { $t.Result } else { "TIMEOUT $cmd" }
}
function Hwnd($line) { if ($line -match 'hwnd=(\d+)') { $Matches[1] } }
# `sim foreground <hwnd>` and the time until the island's `hidden` reads $want ($null = shown).
function Judge($hwnd, $want) {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  [void](Q "sim foreground $hwnd")
  $ok = Until { (St).hidden -eq $want -and (St).fs_evals -gt $e0 } 3000 10
  [pscustomobject]@{ ok = $ok; ms = $sw.ElapsedMilliseconds }
}
$fgTaken = $false
function Fg { if ([ShimaFs]::FgPid() -eq $proc.Id) { $script:fgTaken = $true } }
function Cpu { $proc.Refresh(); $proc.TotalProcessorTime.TotalMilliseconds }

New-Item -ItemType Directory -Force (Join-Path $data 'Local\plugins') | Out-Null
Copy-Item (Join-Path $root 'plugins\hello') (Join-Path $data 'Local\plugins\hello') -Recurse
$prep = @((Run $settings '--approve hello'), (Run $settings '--disable hello'), (Run $settings '--disable music'))
if (@($prep | Where-Object { -not "$_".StartsWith('OK') }).Count -gt 0) { "PREPARE_FAILED $($prep -join ' / ')"; Resume-DailyShima $daily; exit 1 }
if (-not (Set-TestStyle $Style)) { Resume-DailyShima $daily; exit 1 }
# hello's first start on new bytes waits for the antivirus: taken now.
[void](Run (Join-Path $data 'Local\plugins\hello\hello.exe') '')

$proc = Start-Process -FilePath $Exe -WorkingDirectory $root -PassThru
$started = $proc.StartTime
$ours = $false
$fx = $null
try {
  $sw = [Diagnostics.Stopwatch]::StartNew(); $up = $false
  while (-not $up -and $sw.ElapsedMilliseconds -lt 30000) { try { [void](Q 'ping'); $up = $true } catch { Start-Sleep -Milliseconds 100 } }
  if (-not $up) { "NO_PIPE exited=$($proc.HasExited)"; exit 1 }
  $ours = ((St).pid -eq $proc.Id)
  if (-not $ours) { 'PIPE_NOT_OURS'; exit 1 }
  "STARTED pid=$($proc.Id) pipe_ms=$($sw.ElapsedMilliseconds)"
  Style-Line (St)
  [void](Until { (Plugin 'clock').state -eq 'Running' -and (St).owner -eq 'clock' -and -not (St).animating } 15000)

  $psi = New-Object Diagnostics.ProcessStartInfo (Join-Path $root 'shima-fs-fixture.exe')
  $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true; $psi.RedirectStandardInput = $true; $psi.RedirectStandardOutput = $true
  $fx = [Diagnostics.Process]::Start($psi)
  $ready = $fx.StandardOutput.ReadLineAsync(); [void]$ready.Wait(20000); $ready = $ready.Result
  $monitors = if ($ready -match 'monitors=(\d+)') { [int]$Matches[1] } else { 0 }
  $s = St
  "BASE hidden=$($s.hidden) visible=$($s.window_visible) topmost=$($s.topmost) evals=$($s.fs_evals) reason=$($s.fs_reason) fixture=[$ready]"

  # Real system events reach the hooks: the fixture minimises and restores its own window.
  $max = Hwnd (Fx 'show maximized')
  $s0 = St; $e0 = $s0.fs_evals
  [void](Fx 'blink')
  $hooked = Until { $s = St; $s.fs_events -gt $s0.fs_events -and $s.fs_evals -gt $s0.fs_evals } 3000 20
  $s1 = St
  "HOOKS seen=$hooked events=+$($s1.fs_events - $s0.fs_events) evals=+$($s1.fs_evals - $s0.fs_evals)"

  # A borderless window over the whole primary monitor hides the island.
  $cover = Hwnd (Fx 'show cover')
  $e0 = (St).fs_evals
  $j = Judge $cover 'fullscreen'
  $s = St; Fg
  "COVER hidden=$($s.hidden) reason=$($s.fs_reason) visible=$($s.window_visible) presence=$($s.presence) timer_due=$($s.timer_due_ms) hide_ms=$($j.ms) ok=$($j.ok)"

  # Hidden: no frame, no timer, (next to) no CPU; a crit waits instead of popping.
  $h0 = St; $f0 = $h0.frames_rendered_total; $c0 = Cpu
  Start-Sleep -Seconds 10
  # CPU first: the pipe query after it costs the island a little.
  $c1 = Cpu; $h1 = St; $f1 = $h1.frames_rendered_total
  "HIDDEN_IDLE secs=10 frames=$($f1 - $f0) cpu_ms=$([math]::Round($c1 - $c0, 1)) fs_events=+$($h1.fs_events - $h0.fs_events) hook_calls=+$($h1.fs_hook_calls - $h0.fs_hook_calls)"
  [void](Q 'raise crit fsdemo')
  Start-Sleep -Milliseconds 300
  $s = St
  "CRIT banner=$($s.banner) crit_waiting=$($s.crit_waiting) presence=$($s.presence) frames=$($s.frames_rendered_total - $f1)"

  # A maximized window (taskbar showing) brings it back: shown, topmost, the crit on the banner.
  $max = Hwnd (Fx 'show maximized')
  $e0 = (St).fs_evals
  $j = Judge $max $null
  [void](Until { (St).banner -eq '@dev/fsdemo' } 3000)
  $s = St; Fg
  "SHOW hidden=$($s.hidden) reason=$($s.fs_reason) visible=$($s.window_visible) topmost=$($s.topmost) show_ms=$($j.ms) ok=$($j.ok) banner=$($s.banner) crit_waiting=$($s.crit_waiting)"
  # Back in the run's style (the last STYLE line).
  Style-Line $s
  [void](Until { $g = (St).guard_until_ms; -not (St).animating -and (-not $g -or $g -lt [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()) } 3000)
  # The banner's controls show while the pointer rests on it (the pipe's hover, no real mouse).
  [void](Q 'hover on'); [void](Until { (St).hovering -and -not (St).animating } 3000)
  [void](Until { $g = (St).guard_until_ms; -not $g -or $g -lt [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds() } 3000)
  $raw = Q 'invoke banner:dismiss'; $dismiss = ($raw | ConvertFrom-Json).effect
  [void](Q 'hover off'); [void](Until { -not (St).hovering } 3000)
  [void](Until { -not (St).banner -and -not (St).animating } 3000)
  "DISMISS effect=[$dismiss] banner=$((St).banner) mode=$((St).mode)"

  # The rest of the rule on real windows: none of these hides it.
  $mc = Hwnd (Fx 'show maximized-cover'); $e0 = (St).fs_evals; [void](Judge $mc $null); $s = St
  "MAXIMIZED hidden=$($s.hidden) reason=$($s.fs_reason)"
  $cl = Hwnd (Fx 'show cloaked'); $e0 = (St).fs_evals; [void](Judge $cl $null); $s = St
  "CLOAKED hidden=$($s.hidden) reason=$($s.fs_reason)"
  if ($monitors -gt 1) {
    $ot = Hwnd (Fx 'show cover-other'); $e0 = (St).fs_evals; [void](Judge $ot $null); $s = St
    "OTHER hidden=$($s.hidden) reason=$($s.fs_reason) monitors=$monitors"
  } else { "OTHER skipped monitors=$monitors" }

  # The real path, bounded: the fixture asks for the foreground once; Windows decides.
  [void](Q 'sim foreground off')
  [void](Fx 'show cover')
  $fg0 = [ShimaFs]::FgPid()
  $sw = [Diagnostics.Stopwatch]::StartNew()
  $got = Fx 'foreground'
  if ($got -match 'got=True') {
    $hid = Until { (St).hidden -eq 'fullscreen' } 2000 10; $hideMs = $sw.ElapsedMilliseconds
    $back = Fx 'restore'
    $sw2 = [Diagnostics.Stopwatch]::StartNew()
    $shown = Until { -not (St).hidden } 2000 10
    "REAL got=True hidden=$hid hide_ms=$hideMs restored=[$back] shown=$shown show_ms=$($sw2.ElapsedMilliseconds) fg_back=$([ShimaFs]::FgPid() -eq $fg0) total_ms=$($sw.ElapsedMilliseconds)"
  } else { "REAL skipped foreground_lock answer=[$got]" }
  [void](Fx 'hide')
  # From here on a maximized fixture stands in for the foreground: the user's own windows leave the verdict alone.
  $max = Hwnd (Fx 'show maximized'); $e0 = (St).fs_evals; [void](Judge $max $null)

  # Locked / display off: nothing drawn, no host timer; both come back after.
  foreach ($v in @(@('LOCK', 'lock', 'unlock', 'locked'), @('DISPLAY', 'display-off', 'display-on', 'display_off'))) {
    $f0 = (St).frames_rendered_total
    [void](Q "sim $($v[1])"); $on = Until { (St).($v[3]) } 2000 20
    $due = (St).timer_due_ms; Start-Sleep -Seconds 3
    $f1 = (St).frames_rendered_total
    [void](Q "sim $($v[2])"); $off = Until { -not (St).($v[3]) } 2000 20
    $back = Until { (St).timer_due_ms } 2000 20
    "$($v[0]) on=$on timer_due=$due frames_3s=$($f1 - $f0) off=$off timer_back=$back"
  }

  # A new work area (taskbar, primary monitor) re-places the island only if it moved: no frame.
  [void](Until { -not (St).animating } 3000)
  $s0 = St; [void](Q 'sim workarea'); [void](Until { (St).system_events -gt $s0.system_events } 2000 20); Start-Sleep -Milliseconds 300; $s1 = St
  "WORKAREA events=+$($s1.system_events - $s0.system_events) frames=$($s1.frames_rendered_total - $s0.frames_rendered_total) mode=$($s1.mode) window_same=$($s1.window_rect.left -eq $s0.window_rect.left -and $s1.window_rect.top -eq $s0.window_rect.top)"
  # Back from sleep: topmost again and full screen judged again.
  $s0 = St; [void](Q 'sim resume'); [void](Until { (St).fs_evals -gt $s0.fs_evals } 2000 20); $s1 = St
  "RESUME topmost=$($s1.topmost) evals=+$($s1.fs_evals - $s0.fs_evals) hidden=$($s1.hidden)"

  # Idle with everything on: event-driven only.
  $s0 = St; $c0 = Cpu
  Start-Sleep -Seconds 20
  $c1 = Cpu; $s1 = St; Fg
  "IDLE secs=20 frames=$($s1.frames_rendered_total - $s0.frames_rendered_total) timer_frames=$($s1.timer_frames - $s0.timer_frames) animations=$($s1.animations_started - $s0.animations_started) cpu_ms=$([math]::Round($c1 - $c0, 1)) fs_events=+$($s1.fs_events - $s0.fs_events) hook_calls=+$($s1.fs_hook_calls - $s0.fs_hook_calls) mode=$($s1.mode) location_hook=$($s1.fs_location_hook)"

  # Signing out: plugins stopped at once, the log written, the process gone.
  $en = Run $settings '--enable hello'
  [void](Until { (Plugin 'hello').state -eq 'Running' } 15000)
  $hp = (Plugin 'hello').pid
  $sw = [Diagnostics.Stopwatch]::StartNew()
  [void](Q 'sim endsession')
  $exited = $proc.WaitForExit(5000); $exitMs = $sw.ElapsedMilliseconds
  Start-Sleep -Milliseconds 200
  $log = Join-Path $data 'Local\logs\island.log'
  # Where builds before F3.5 wrote their log: this run must not touch it.
  $oldLog = Join-Path $root 'shima-island.log'
  $logged = (Test-Path $log) -and ((Get-Content $log -Raw) -match 'session ending: plugins stopped')
  "ENDSESSION enable=[$en] hello_pid=$hp exited=$exited exit_ms=$exitMs plugin_gone=$(-not ($hp -and (Get-Process -Id $hp -ErrorAction SilentlyContinue))) log_in_data=$logged log_by_exe=$((Test-Path $oldLog) -and (Get-Item $oldLog).LastWriteTime -ge $started)"
  "FOREGROUND taken=$fgTaken"
} finally {
  if ($fx -and -not $fx.HasExited) { try { $fx.StandardInput.Close() } catch { }; if (-not $fx.WaitForExit(3000)) { "KILLED fixture pid=$($fx.Id)"; $fx.Kill() } }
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
