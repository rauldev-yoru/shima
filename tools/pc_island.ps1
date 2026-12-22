<#
.SYNOPSIS
  Shima F2d check of the live island on the PC, driven only through the control pipe: plugin
  views painted (pill owner + "+N", tabs, banner, scheme question), clicks through the dev-only
  `invoke <box id>`, hover intent, idle frames, focus, spawn off the UI thread, one settings
  window shared by the gear and the "Falta configurar" alert, cleanup.

.DESCRIPTION
  Expects shima.exe, shima-settings.exe and plugins\{hello,hello-py,hello-fresh,hello-crashy,
  hello-lazy} next to this script (pushed by `./dev.sh pc-island`; hello-fresh is hello.exe with
  fresh bytes appended, so the antivirus holds its first start; hello-lazy is installed into the
  data folder and approved with the settings CLI: onDemand, a required secret). Starts the island
  with SHIMA_DEV=1 (dev pipe commands, `--plugin`), `--dev-presence free` (banners pop even while
  the user is in a full-screen app), `--dev-dry-effects` (open_url / open_uri /
  copy are reported, never performed: no app opens, the clipboard is untouched),
  WNL_NO_ACTIVATE=1 (inherited by shima-settings, which then never takes the foreground) and a
  throwaway SHIMA_DATA_DIR. Never moves the mouse or types: hover and clicks are pipe commands;
  `hover on|off` goes through the same hover intent as the mouse (system hover time, leave
  grace). Reads the settings window's UIA names (our own process only) to see which plugin it
  shows. Prints parseable lines (STARTED, SPAWN, FAILED_ALERT, OWNER, IDLE, HOVER_PASS,
  HOVER_REST, HOVER_LEAVE, SETTINGS, VISIBLE, INVOKE, CLICK_POS, SCHEME, COPY, BANNER,
  BANNER_SWAP, HOLD, QUIT, LEFT, FOREGROUND) and one
  `CAP|<tag>|<mode>|<dpi>|<l,t,r,b>|<base64 png>` per capture: CopyFromScreen of the island's
  shape rect only (the server masks the rounded corners). Whatever happens, the island, its
  plugins and the settings window it opened are gone at the end and the data folder is removed.
#>
param(
  [string]$Exe = $(Join-Path $PSScriptRoot 'shima.exe')
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'pc_daily.ps1')
# The user's daily Shima holds the pipe's name: paused for this run, resumed in the finally.
$daily = Suspend-DailyShima
$script = [Diagnostics.Stopwatch]::StartNew()
$root = Split-Path $Exe
$data = Join-Path $root 'island-run'
if (Test-Path $data) { Remove-Item $data -Recurse -Force }
$env:SHIMA_DATA_DIR = $data
$env:SHIMA_DEV = '1'
$env:WNL_NO_ACTIVATE = '1'
Add-Type -AssemblyName System.Drawing, UIAutomationClient, UIAutomationTypes
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class ShimaIsl {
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
function Invoke-Box($id) { $r = (Q "invoke $id") | ConvertFrom-Json; Settled; $r }
# The pipe's hover waits the system hover time to open and the leave grace to close.
function Hover-On { [void](Q 'hover on'); [void](Until { (St).hovering } 3000); Settled }
function Hover-Off { [void](Q 'hover off'); [void](Until { -not (St).hovering } 3000); Settled }
function Boxes { ((Q 'boxes') | ConvertFrom-Json).boxes | ForEach-Object { $_.id } }
# Centre of box $id in frame DIPs, as whole numbers (the PC's locale writes decimals with a comma).
function Centre($id) {
  $b = ((Q 'boxes') | ConvertFrom-Json).boxes | Where-Object { $_.id -eq $id } | Select-Object -First 1
  if ($b) { '{0} {1}' -f [int][math]::Round($b.rect[0] + $b.rect[2] / 2), [int][math]::Round($b.rect[1] + $b.rect[3] / 2) }
}
# Press and release at a point, by position, like the mouse (dev pipe `tap`).
function Tap($xy) { ((Q "tap $xy") | ConvertFrom-Json).effect }
# Does the window of process $id show an element named $name (UIA, our settings window only)?
function Shows($id, $name) {
  $A = [Windows.Automation.AutomationElement]
  $win = $A::RootElement.FindFirst([Windows.Automation.TreeScope]::Children, (New-Object Windows.Automation.PropertyCondition($A::ProcessIdProperty, [int]$id)))
  if (-not $win) { return $false }
  [bool]$win.FindFirst([Windows.Automation.TreeScope]::Descendants, (New-Object Windows.Automation.PropertyCondition($A::NameProperty, $name)))
}
$fgTaken = $false
function Fg {
  $fp = [ShimaIsl]::FgPid()
  if ($fp -eq $proc.Id -or @(Children | Where-Object { $_.ProcessId -eq $fp }).Count -gt 0) { $script:fgTaken = $true }
}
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
# A process counts as ours only while its parent is the island we started (pids get reused).
function Children { @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$($proc.Id)" -ErrorAction SilentlyContinue) }

$names = @('hello', 'hello-py', 'hello-fresh', 'hello-crashy')
$plugArgs = @(); foreach ($n in $names) { $plugArgs += @('--plugin', ('"' + (Join-Path $root "plugins\$n") + '"')) }
$plugArgs += '--dev-dry-effects'
# The user may be in a full-screen app (Windows says busy: no banner pops): banners are pinned on.
$plugArgs += @('--dev-presence', 'free')
# hello-lazy is installed and approved like a user would (the settings window only lists
# installed plugins). This first start of the new shima-settings bytes also takes the antivirus
# hold, so the window opens quickly later.
New-Item -ItemType Directory -Force (Join-Path $data 'Local\plugins') | Out-Null
Copy-Item (Join-Path $root 'plugins\hello-lazy') (Join-Path $data 'Local\plugins\hello-lazy') -Recurse
$psi = New-Object Diagnostics.ProcessStartInfo (Join-Path $root 'shima-settings.exe')
$psi.Arguments = '--approve hello-lazy'; $psi.WorkingDirectory = $root; $psi.UseShellExecute = $false
$psi.CreateNoWindow = $true; $psi.RedirectStandardOutput = $true
$ap = [Diagnostics.Process]::Start($psi); $apOut = $ap.StandardOutput.ReadToEndAsync()
if (-not $ap.WaitForExit(30000)) { $ap.Kill(); 'APPROVE_TIMEOUT'; exit 1 }
if (-not $apOut.Result.StartsWith('OK approve hello-lazy')) { "APPROVE_FAILED $($apOut.Result.Trim())"; exit 1 }
# The music built-in would show the user's own music on the pill (and in the captures): off here,
# and the run stops unless that was confirmed (Cap checks it again before every capture).
$psi.Arguments = '--disable music'
$off = [Diagnostics.Process]::Start($psi); $offOut = $off.StandardOutput.ReadToEndAsync()
if (-not $off.WaitForExit(30000)) { $off.Kill(); 'DISABLE_MUSIC_FAILED timeout'; exit 1 }
if (-not $offOut.Result.StartsWith('OK')) { "DISABLE_MUSIC_FAILED $($offOut.Result.Trim())"; exit 1 }
$proc = Start-Process -FilePath $Exe -ArgumentList $plugArgs -WorkingDirectory $root -PassThru
$started = $proc.StartTime
$ours = $false
$seen = @{}
try {
  $sw = [Diagnostics.Stopwatch]::StartNew(); $up = $false
  while (-not $up -and $sw.ElapsedMilliseconds -lt 30000) { try { [void](Q 'ping'); $up = $true } catch { Start-Sleep -Milliseconds 100 } }
  if (-not $up) { "NO_PIPE exited=$($proc.HasExited)"; exit 1 }
  $ours = ((St).pid -eq $proc.Id)
  if (-not $ours) { 'PIPE_NOT_OURS'; exit 1 }
  "STARTED pid=$($proc.Id) pipe_ms=$($sw.ElapsedMilliseconds)"

  # The antivirus holds hello-fresh's new bytes inside CreateProcessW: the pipe (answered by the
  # UI thread for `boxes`) must keep answering meanwhile.
  $pingMax = 0; $pings = 0; $sw2 = [Diagnostics.Stopwatch]::StartNew()
  while ($sw2.ElapsedMilliseconds -lt 40000) {
    $q = [Diagnostics.Stopwatch]::StartNew(); [void](Q 'boxes'); $q.Stop(); $pings++
    $pingMax = [math]::Max($pingMax, $q.ElapsedMilliseconds)
    $fresh = Plugin 'hello-fresh'
    if ($fresh.state -eq 'Running') { break }
    Start-Sleep -Milliseconds 100
  }
  $log = Get-Content (Join-Path $data 'Local\logs\plugins\hello-fresh.log')
  # [string]: no such line (the antivirus held the start past the wait) reads as 0, not as a crash.
  $t0 = [string]($log | Where-Object { $_ -match '^\d+ host spawning' } | Select-Object -First 1) -replace ' .*', ''
  $t1 = [string]($log | Where-Object { $_ -match '^\d+ host started pid' } | Select-Object -First 1) -replace ' .*', ''
  "SPAWN fresh_state=$($fresh.state) spawn_ms=$([int64]$t1 - [int64]$t0) ui_pipe_max_ms=$pingMax pings=$pings"
  foreach ($n in $names) { $pl = Plugin $n; if ($pl.pid) { $seen[[int]$pl.pid] = $n } }

  # hello-crashy fails (5 crashes): one host alert says so, its own alerts are gone.
  $failed = Until { (St).banner -eq '@shima/failed.hello-crashy' } 40000
  $crashy = Plugin 'hello-crashy'
  if ($failed) { Cap 'banner-host-failed' }
  # Hovered, the host's alert offers snooze and dismiss but no mute: the host keeps no rules.
  Hover-On; $hb = Boxes
  if ($failed) { Cap 'banner-host-failed-hover' }
  Hover-Off
  "FAILED_ALERT shown=$failed state=$($crashy.state) alerts=$(@($crashy.alerts).Count) mute_control=$($hb -contains 'banner:mute') dismiss_control=$($hb -contains 'banner:dismiss')"
  [void](Until { -not (St).banner } 15000)

  $st = St
  Cap 'pill-owner'
  "OWNER owner=$($st.owner) mode=$($st.mode)"
  # Idle with plugins loaded and the island collapsed: hello-py publishes every 2 s (not the
  # owner, so nothing to draw), hello doesn't tick while hidden.
  $i0 = St; Start-Sleep -Seconds 15; $i1 = St; Fg
  "IDLE frames=$($i1.frames_rendered_total - $i0.frames_rendered_total) animations=$($i1.animations_started - $i0.animations_started) mode=$($i1.mode) seconds=15 hovering=$($i1.hovering)"

  # Hover intent. A pointer passing over the island (shorter than the hover time) opens nothing
  # and starts no onDemand plugin.
  $a0 = St
  [void](Q 'hover on'); Start-Sleep -Milliseconds 120; [void](Q 'hover off'); Start-Sleep -Milliseconds 900
  $a1 = St
  "HOVER_PASS mode=$($a1.mode) animations=$($a1.animations_started - $a0.animations_started) lazy=$((Plugin 'hello-lazy').state)"
  # A resting one opens after the hover time; the expand starts hello-lazy, which waits for its
  # secret and raises the host's "Falta configurar" alert.
  $sw4 = [Diagnostics.Stopwatch]::StartNew(); [void](Q 'hover on')
  [void](Until { (St).mode -eq 'page' } 3000); $restMs = $sw4.ElapsedMilliseconds
  [void](Until { (Plugin 'hello-lazy').state -eq 'NeedsSettings' } 5000)
  "HOVER_REST mode=$((St).mode) rest_ms=$restMs lazy=$((Plugin 'hello-lazy').state)"
  Settled
  # The gear opens the settings window (nothing selected yet).
  $g = Invoke-Box 'host:settings'
  [void](Until { @(Children | Where-Object { $_.Name -eq 'shima-settings.exe' }).Count -ge 1 } 15000)
  $first = @(Children | Where-Object { $_.Name -eq 'shima-settings.exe' }) | Select-Object -First 1
  # Leaving keeps the page for the grace, then the banner with the host alert shows.
  [void](Q 'hover off'); $inGrace = (St).mode
  $closed = Until { (St).mode -ne 'page' } 2000; Settled
  "HOVER_LEAVE in_grace=$inGrace closed=$closed now=$((St).mode)/$((St).banner)"
  Cap 'banner-needs-settings'
  # Its click hands hello-lazy to the window already open: still one window, showing it.
  $o = Invoke-Box 'banner:open'
  Start-Sleep -Seconds 2
  $sets = @(Children | Where-Object { $_.Name -eq 'shima-settings.exe' })
  $selected = $false; if ($first) { $selected = Until { Shows $first.ProcessId 'Hello Lazy' } 8000 }
  Fg
  "SETTINGS gear=[$($g.effect)] alert=[$($o.effect)] running=$($sets.Count) same_window=$($sets.Count -eq 1 -and $first -and $sets[0].ProcessId -eq $first.ProcessId) selected=$selected"
  foreach ($x in $sets) { Stop-Process -Id $x.ProcessId -Force -ErrorAction SilentlyContinue }

  [void](Q 'expand'); Settled
  $rev0 = (Plugin 'hello').view_rev
  Start-Sleep -Seconds 5
  $h = Plugin 'hello'
  "VISIBLE tab=$((St).tab) hello_visible=$($h.visible) rev=$rev0->$($h.view_rev)"
  Cap 'page-tabs'
  $r = Invoke-Box 'tab:hello-crashy'
  Cap 'page-failed'
  [void](Invoke-Box 'tab:hello')

  $r = Invoke-Box 'reset'
    # serde_json sorts a node's keys: k, tone, v.
  $reset = Until { (Q 'view hello') -match '"k":"Contador"[^}]*"v":"0"' } 5000
  "INVOKE effect=$($r.effect) counter_reset=$reset"

  # Clicks go by position: hello-py swaps its two buttons when "Cambiar orden" is clicked, so a
  # second click on the same spot lands on "Reiniciar", whatever was hovered before.
  [void](Invoke-Box 'tab:hello-py')
  $spot = Centre 'swap'; $rev1 = (Plugin 'hello-py').view_rev
  $first = Tap $spot
  $moved = Until { (Plugin 'hello-py').view_rev -gt $rev1 -and (@(Boxes | Where-Object { $_ -in 'reset', 'swap' }) -join ',') -eq 'swap,reset' } 5000; Settled
  $second = Tap $spot
  "CLICK_POS first=[$first] moved=$moved second=[$second]"
  [void](Invoke-Box 'tab:hello')

  $a = Invoke-Box 'demo'; $mode1 = (St).mode
  Cap 'confirm-scheme'
  $b = Invoke-Box 'confirm:cancel'; $mode2 = (St).mode
  [void](Invoke-Box 'demo'); $c = Invoke-Box 'confirm:open'
  $d = Invoke-Box 'demo'
  "SCHEME first=$($a.effect)/$mode1 cancel=$($b.effect)/$mode2 open=[$($c.effect)] again=[$($d.effect)] mode=$((St).mode)"
  $e = Invoke-Box 'copy'
  "COPY effect=[$($e.effect)]"

  [void](Q 'collapse'); Settled
  [void](Q 'raise warn demo'); Settled
  Cap 'banner-warn'
  Hover-On
  Cap 'banner-warn-hover'
  [void](Q 'raise crit demo'); Settled
  $crit = St; $cb = Boxes
  Cap 'banner-crit'
  $x = Invoke-Box 'banner:dismiss'
  Hover-Off
  $after = St
  Cap 'banner-dismissed'
  # On behalf of hello: a plugin's alert offers mute, kept in hello's settings.
  [void](Q 'raise warn demo2 hello'); Hover-On
  [void](Invoke-Box 'banner:mute')
  Cap 'banner-mute-menu'
  $m = Invoke-Box 'banner:mute-1h'
  Hover-Off
  "BANNER crit=$($crit.banner)/$($crit.mode) mute_control=$($cb -contains 'banner:mute') dismiss=[$($x.effect)] after=$($after.mode)/$($after.banner) mute=[$($m.effect)] end=$((St).mode)"
  Fg

  # A's mute menu is open when B (crit) takes the banner: the menu goes with A, and a click right
  # where "Siempre" was mutes nothing (input guard), so B is neither muted nor dismissed.
  [void](Q 'raise warn swapa hello'); Hover-On
  [void](Invoke-Box 'banner:mute')
  $forever = Centre 'banner:mute-forever'
  $swT = [Diagnostics.Stopwatch]::StartNew()
  [void](Q 'raise crit swapb hello')
  $tap = Tap $forever; $tapMs = $swT.ElapsedMilliseconds
  Start-Sleep -Milliseconds 600
  $sb = St; $menu = (Boxes) -contains 'banner:mute-forever'
  $helloSettings = Join-Path $data 'Roaming\plugins\hello\settings.json'
  $mutedB = (Test-Path $helloSettings) -and ((Get-Content $helloSettings -Raw) -match 'swapb')
  "BANNER_SWAP banner=$($sb.banner) tap=[$tap] menu_open=$menu muted_b=$mutedB alive=$((Plugin 'hello').alerts -contains 'swapb') raise_to_tap_ms=$tapMs"
  # B dismissed, A (warn, 6 s on the banner) comes back under the resting pointer: its time stops
  # while hovered and runs out a few seconds after the pointer leaves. The dismiss waits until B's
  # frame is the one on screen and its input guard has run out (both reported by `state`), so
  # it can't land on the frame B replaced.
  $ready = Until { $s = St; $s.banner -eq 'hello/swapb' -and -not $s.animating -and (-not $s.guard_until_ms -or $s.guard_until_ms -lt [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()) } 3000
  $dismiss = (Invoke-Box 'banner:dismiss').effect
  $back = (St).banner
  [void](Until { $false } 7000); $kept = (St).banner
  Hover-Off
  $sw5 = [Diagnostics.Stopwatch]::StartNew(); $gone = Until { -not (St).banner } 8000
  "HOLD back=$back hovered_7s=$kept gone_after_leave=$gone leave_ms=$($sw5.ElapsedMilliseconds) ready=$ready dismiss=[$dismiss]"

  foreach ($n in $names) { $pl = Plugin $n; if ($pl.pid) { $seen[[int]$pl.pid] = $n } }
  $sw3 = [Diagnostics.Stopwatch]::StartNew()
  [void](Q 'quit')
  $exited = $proc.WaitForExit(10000)
  "QUIT exited=$exited quit_ms=$($sw3.ElapsedMilliseconds)"
  Start-Sleep -Milliseconds 300
  $left = @($seen.Keys | Where-Object { Get-Process -Id $_ -ErrorAction SilentlyContinue })
  "LEFT pids=[$($left -join ',')] seen=$($seen.Count) script_ms=$($script.ElapsedMilliseconds)"
  "FOREGROUND taken=$fgTaken"
} finally {
  # Never leave the island, a plugin or a settings window of this run behind, even when the island
  # died first: anything running from this folder that started after it (pids get reused).
  if (-not $proc.HasExited) {
    if ($ours) { try { [void](Q 'quit') } catch { } }
    if (-not $proc.WaitForExit(8000)) { "KILLED pid=$($proc.Id)"; $proc.Kill() }
  }
  $leftover = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Where-Object { $_.ExecutablePath -like "$root\*" -and $_.ProcessId -ne $PID -and $_.CreationDate -ge $started })
  foreach ($c in $leftover) { "KILLED child pid=$($c.ProcessId)"; Stop-Process -Id $c.ProcessId -Force -ErrorAction SilentlyContinue }
  Remove-Item $data -Recurse -Force -ErrorAction SilentlyContinue
  Resume-DailyShima $daily
}
