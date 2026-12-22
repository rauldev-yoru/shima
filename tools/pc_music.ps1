<#
.SYNOPSIS
  Shima F3b check of the music built-in on the PC with a SILENT fixture session, driven only
  through the control pipe.

.DESCRIPTION
  Expects shima.exe, shima-settings.exe and shima-smtc-fixture.exe next to this script (pushed by
  `./dev.sh pc-music`). Starts the island (SHIMA_DEV=1, `--dev-presence free`, a throwaway
  SHIMA_DATA_DIR, the paused-track hold shortened to SHIMA_DEV_MUSIC_HOLD_MS) and then the
  fixture: a media session that plays nothing, with fake metadata ("Shima Test <n>" / "Fixture"),
  a generated thumbnail and a timeline. While it runs it may be Windows' current media session
  (at most ~30 s).

  The user's own sessions are never touched: controls are only sent through the island's
  `invoke` of the box of the fixture's own now_playing node (`np<epoch>/<control>`, named after
  the session it shows: another session's view has other box ids, so the invoke finds nothing),
  after checking that the shown title is the fixture's; their titles are never printed (only
  booleans), and the island is only captured while the fixture is the shown session (checked
  before and after the capture; otherwise the capture is dropped and SKIPPED is printed).

  Prints parseable lines: STARTED, FIXTURE, SHOWN, OWNER, PILL, IDLE_PLAYING, TRANSITION, PAGE, INVOKE (one
  per control), PAUSED, HOLD, RESUMED, RATE, MEDIA_CHECK, GONE, STOP_TOKEN, QUIT, LEFT,
  FOREGROUND, CLEANUP and `CAP|<tag>|<mode>|<dpi>|<l,t,r,b>|<base64 png>` per capture (shape rect
  only; the server masks the corners). Whatever happens, the fixture and the island are gone at
  the end and the data folder is removed.
#>
param(
  [string]$Exe = $(Join-Path $PSScriptRoot 'shima.exe'),
  [int]$HoldMs = 6000
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'pc_daily.ps1')
# The user's daily Shima holds the pipe's name: paused for this run, resumed in the finally.
$daily = Suspend-DailyShima
$script = [Diagnostics.Stopwatch]::StartNew()
$root = Split-Path $Exe
$data = Join-Path $root 'music-run'
if (Test-Path $data) { Remove-Item $data -Recurse -Force }
$env:SHIMA_DATA_DIR = $data
$env:SHIMA_DEV = '1'
$env:SHIMA_DEV_MUSIC_HOLD_MS = "$HoldMs"
$env:WNL_NO_ACTIVATE = '1'
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System; using System.Collections.Concurrent; using System.Diagnostics; using System.IO; using System.Runtime.InteropServices; using System.Threading;
public static class ShimaMus {
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  public static uint FgPid() { uint p; GetWindowThreadProcessId(GetForegroundWindow(), out p); return p; }
  [DllImport("kernel32.dll")] static extern IntPtr OpenThread(uint access, bool inherit, uint id);
  [DllImport("kernel32.dll")] static extern int GetThreadDescription(IntPtr h, out IntPtr desc);
  [DllImport("kernel32.dll")] static extern IntPtr LocalFree(IntPtr p);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  // Threads of process `pid` whose name (Rust's Builder::name = SetThreadDescription) is `name`, or
  // starts with it when `prefix`: our own threads only, not the system's pools.
  public static int Named(int pid, string name, bool prefix) {
    int n = 0;
    foreach (ProcessThread t in Process.GetProcessById(pid).Threads) {
      IntPtr h = OpenThread(0x0800, false, (uint)t.Id); // THREAD_QUERY_LIMITED_INFORMATION
      if (h == IntPtr.Zero) continue;
      IntPtr d;
      if (GetThreadDescription(h, out d) >= 0 && d != IntPtr.Zero) {
        string s = Marshal.PtrToStringUni(d); LocalFree(d);
        if (s != null && (prefix ? s.StartsWith(name) : s == name)) n++;
      }
      CloseHandle(h);
    }
    return n;
  }
  // The fixture's stdout, line by line, read on a thread of its own.
  public static BlockingCollection<string> Lines(StreamReader r) {
    var q = new BlockingCollection<string>();
    var t = new Thread(() => { string l; while ((l = r.ReadLine()) != null) q.Add(l); q.CompleteAdding(); });
    t.IsBackground = true; t.Start(); return q;
  }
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
function Flat($o, $path, $acc) {
  if ($null -eq $o) { $acc[$path] = 'null'; return }
  if ($o -is [System.Management.Automation.PSCustomObject]) { foreach ($p in $o.PSObject.Properties) { Flat $p.Value "$path.$($p.Name)" $acc } }
  elseif ($o -is [System.Collections.IEnumerable] -and $o -isnot [string]) { $i = 0; foreach ($e in $o) { Flat $e "$path[$i]" $acc; $i++ } }
  else { $acc[$path] = [string]$o }
}
function Boxes { ((Q 'boxes') | ConvertFrom-Json).boxes | ForEach-Object { $_.id } }
# What the music built-in shows, as booleans and ids only (never the user's titles).
function Shown {
  $v = (Q 'view music') | ConvertFrom-Json
  $np = @($v.pages | ForEach-Object { $_.body } | ForEach-Object { $_ } | Where-Object { $_.type -eq 'now_playing' }) | Select-Object -First 1
  $fixture = $np -and $np.title -like 'Shima Test*' -and $np.artist -eq 'Fixture'
  [pscustomobject]@{
    fixture = [bool]$fixture; id = $(if ($fixture) { $np.id } else { $null }); title = $(if ($fixture) { $np.title } else { $null })
    playing = [bool]($fixture -and $np.playing); art = [bool]($fixture -and $np.art); rate = $(if ($fixture) { $np.rate } else { $null })
    pill = [bool]$v.pill; pill_art = [bool]($v.pill -and $v.pill.leading.type -eq 'image'); empty = [bool](-not $np)
    pause_glyph = [bool]($fixture -and $v.pill -and $v.pill.trailing.type -eq 'icon' -and $v.pill.trailing.glyph -eq 'Pause')
    app = $(if ($fixture) { @($v.pages[0].body | ForEach-Object { $_ } | Where-Object { $_.type -eq 'text' } | ForEach-Object { $_.text }) | Select-Object -First 1 } else { $null })
    position = $(if ($fixture) { $np.position_s } else { $null }); duration = $(if ($fixture) { $np.duration_s } else { $null })
    controls = $(if ($fixture) { "$([bool]$np.prev),$([bool]$np.toggle),$([bool]$np.next)" } else { '' })
  }
}
$fgTaken = $false
function Fg { if ([ShimaMus]::FgPid() -in @($proc.Id, $fx.Id)) { $script:fgTaken = $true } }
# The shape rect only, and only while the fixture is the session on screen.
function Cap($tag) {
  Settled; Fg
  if (-not (Shown).fixture) { "SKIPPED capture=$tag fixture_not_shown"; return }
  $st = St; $r = $st.shape_rect; $cw = [int]($r.right - $r.left); $ch = [int]($r.bottom - $r.top)
  $bmp = [Drawing.Bitmap]::new($cw, $ch)
  $g = [Drawing.Graphics]::FromImage($bmp); $g.CopyFromScreen([int]$r.left, [int]$r.top, 0, 0, [Drawing.Size]::new($cw, $ch)); $g.Dispose()
  if (-not (Shown).fixture) { $bmp.Dispose(); "SKIPPED capture=$tag changed"; return }
  $ms = New-Object IO.MemoryStream; $bmp.Save($ms, [Drawing.Imaging.ImageFormat]::Png); $bmp.Dispose()
  "CAP|$tag|$($st.mode)|$($st.dpi)|$($r.left),$($r.top),$($r.right),$($r.bottom)|" + [Convert]::ToBase64String($ms.ToArray())
}
function Fx($cmd) {
  $fx.StandardInput.WriteLine($cmd)
  $l = $null; [void]$lines.TryTake([ref]$l, 3000)
  while ($l -and $l.StartsWith('BUTTON')) { $script:buttons += $l; $l = $null; [void]$lines.TryTake([ref]$l, 3000) }
  $l
}
# The next BUTTON line from the fixture (or none within 3 s).
function Button {
  if ($script:buttons.Count) { $b = $script:buttons[0]; $script:buttons = @($script:buttons | Select-Object -Skip 1); return $b }
  $l = $null; [void]$lines.TryTake([ref]$l, 3000); $l
}
# A control of the fixture's own node, never anything else.
function Press($glyph) {
  $s = Shown
  if (-not $s.fixture) { return 'skipped: the fixture is not shown' }
  $r = (Q "invoke $($s.id)/$glyph") | ConvertFrom-Json
  if (-not $r.ok) { return "refused: $($r.error)" }
  "$($r.effect) -> $(Button)"
}

$proc = $null; $fx = $null; $ours = $false; $buttons = @()
$started = Get-Date
try {
  $proc = Start-Process -FilePath $Exe -ArgumentList @('--dev-presence', 'free') -WorkingDirectory $root -PassThru
  $sw = [Diagnostics.Stopwatch]::StartNew(); $up = $false
  while (-not $up -and $sw.ElapsedMilliseconds -lt 30000) { try { [void](Q 'ping'); $up = $true } catch { Start-Sleep -Milliseconds 100 } }
  if (-not $up) { "NO_PIPE exited=$($proc.HasExited)"; exit 1 }
  $ours = ((St).pid -eq $proc.Id)
  if (-not $ours) { 'PIPE_NOT_OURS'; exit 1 }
  [void](Until { (Plugin 'music').state -eq 'Running' } 10000)
  "STARTED pid=$($proc.Id) pipe_ms=$($sw.ElapsedMilliseconds) music=$((Plugin 'music').state)"

  $psi = New-Object Diagnostics.ProcessStartInfo (Join-Path $root 'shima-smtc-fixture.exe')
  $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true; $psi.RedirectStandardInput = $true; $psi.RedirectStandardOutput = $true
  $fx = [Diagnostics.Process]::Start($psi)
  $lines = [ShimaMus]::Lines($fx.StandardOutput)
  $ready = $null; [void]$lines.TryTake([ref]$ready, 20000)
  $fxClock = [Diagnostics.Stopwatch]::StartNew()
  $setup = @('track 1', 'art on', 'buttons 1 1', 'timeline 10 180', 'play') | ForEach-Object { Fx $_ }
  "FIXTURE ready=[$ready] setup=[$($setup -join ';')]"

  $shown = Until { (Shown).fixture } 8000
  $s = Shown
  "SHOWN fixture=$shown id=$($s.id) playing=$($s.playing) art=$($s.art) pill=$($s.pill) pill_art=$($s.pill_art) pause_glyph=$($s.pause_glyph) app=$($s.app) controls=$($s.controls) position=$($s.position) duration=$($s.duration)"
  Settled
  $st = St
  "OWNER owner=$($st.owner) mode=$($st.mode)"
  Cap 'pill-playing'
  # Collapsed while playing: nothing on the pill ticks.
  $i0 = St; Start-Sleep -Seconds 5; $i1 = St; Fg
  "IDLE_PLAYING frames=$($i1.frames_rendered_total - $i0.frames_rendered_total) animations=$($i1.animations_started - $i0.animations_started) mode=$($i1.mode) seconds=5"

  # A track change as players make it (Changing with the next title, playing 300 ms later): the
  # pill goes straight to the new track and the pause glyph never reaches the screen. The boxes of
  # the frame on screen are sampled every 50 ms; only booleans leave this block. Another session
  # playing takes the pill while the fixture is Changing (M1): then it can't be watched (SKIP).
  $s = Shown
  if (-not ($s.fixture -and $s.playing -and (St).owner -eq 'music')) {
    "TRANSITION skipped=fixture_not_shown"
  } else {
    $tr0 = St; $v0 = (Q 'view music') | ConvertFrom-Json; $rev0 = $v0.rev
    # Which view fields each republish changed (fixture data only): names, never values.
    $prev = @{}; Flat $v0 '' $prev; $changes = @()
    $fx.StandardInput.WriteLine('transition 2 300')
    $sw = [Diagnostics.Stopwatch]::StartNew(); $samples = 0; $pauseSeen = $false; $otherSeen = $false
    while ($sw.ElapsedMilliseconds -lt 2000) {
      $labels = @(((Q 'boxes') | ConvertFrom-Json).boxes | ForEach-Object { $_.label })
      if ($labels -contains 'En pausa' -or $labels -contains 'Paused') { $pauseSeen = $true }
      if (-not @($labels | Where-Object { $_ -like 'Shima Test*' }).Count) { $otherSeen = $true }
      $v = (Q 'view music') | ConvertFrom-Json
      if ($v.rev -ne $prev['.rev']) {
        $cur = @{}; Flat $v '' $cur
        $diff = @($cur.Keys | Where-Object { $_ -ne '.rev' -and $prev[$_] -ne $cur[$_] }) + @($prev.Keys | Where-Object { -not $cur.ContainsKey($_) })
        $changes += "r$($v.rev)@$($sw.ElapsedMilliseconds)ms:" + (($diff | ForEach-Object { $_ -replace '\[\d+\]', '[]' } | Sort-Object -Unique) -join '+')
        $prev = $cur
      }
      $samples++; Start-Sleep -Milliseconds 50
    }
    "TRANSITION_REVS $($changes -join ' | ')"
    $r = $null; [void]$lines.TryTake([ref]$r, 3000)
    Settled; $tr1 = St; $s = Shown; $rev1 = ((Q 'view music') | ConvertFrom-Json).rev
    $tag = $(if ($otherSeen) { 'TRANSITION skipped=other_session_shown' } else { 'TRANSITION' })
    "$tag fx=[$r] samples=$samples frames=$($tr1.frames_rendered_total - $tr0.frames_rendered_total) revs=$($rev1 - $rev0) pause_seen=$pauseSeen title2=$($s.title -eq 'Shima Test 2') playing=$($s.playing) art=$($s.art) pill_art=$($s.pill_art) mode=$($tr1.mode)"
  }

  [void](Q 'expand'); Settled
  if ((St).tab -ne 'music') { [void](Q 'invoke tab:music'); Settled }
  $p0 = St; Start-Sleep -Seconds 3; $p1 = St
  $b = Boxes; $id = (Shown).id
  "PAGE tab=$($p1.tab) frames_3s=$($p1.frames_rendered_total - $p0.frames_rendered_total) controls=$(@('Previous', 'Pause', 'Next' | Where-Object { "$id/$_" -in $b }) -join ',')"
  Cap 'page-playing'
  foreach ($c in 'Next', 'Pause', 'Previous') { "INVOKE_$($c.ToUpper()) result=[$(Press $c)]" }
  [void](Q 'collapse'); Settled

  $p2 = New-Object Diagnostics.ProcessStartInfo $Exe
  $p2.Arguments = '--media-check'; $p2.UseShellExecute = $false; $p2.CreateNoWindow = $true; $p2.RedirectStandardOutput = $true
  $mc = [Diagnostics.Process]::Start($p2); $mt = $mc.StandardOutput.ReadToEndAsync()
  if (-not $mc.WaitForExit(30000)) { $mc.Kill() }
  $mcLines = @($mt.Result -split "`n" | Where-Object { $_.Trim() } | ForEach-Object { $_.Trim() })
  foreach ($l in $mcLines) { "MC $l" }
  $fxLine = $mcLines | Where-Object { $_ -match '"pass":1,"aumid":"Shima.SmtcFixture"' } | Select-Object -First 1
  # Another session playing (the user's music) is shown as soon as the fixture pauses (M1): the
  # hold can only be watched with the fixture when nothing else plays.
  $others = @($mcLines | Where-Object { $_ -match '"pass":1,' -and $_ -notmatch '"aumid":"Shima.SmtcFixture"' -and $_ -match '"playing":true' }).Count
  # The friendly names --media-check resolved (app names only, never what they play).
  $apps = @($mcLines | Where-Object { $_ -match '"pass":1,' } | ForEach-Object { [regex]::Match($_, '"app":"([^"]*)","name_ms":(\d+)') } | Where-Object { $_.Success } | ForEach-Object { "$($_.Groups[1].Value):$($_.Groups[2].Value)ms" }) -join ','
  "MEDIA_CHECK exit=$($mc.ExitCode) lines=$($mcLines.Count) fixture_decoded=$([bool]($fxLine -match '"decoded":true')) fixture_playing=$([bool]($fxLine -match '"playing":true')) fixture_app=$([bool]($fxLine -match '"app":"Shima.SmtcFixture"')) other_playing=$others apps=[$apps]"

  # Paused: the pill stays (no ticking), until the hold runs out and the clock owns it again.
  $pausedAt = [Diagnostics.Stopwatch]::StartNew()
  $r = Fx 'pause'
  if ($others -eq 0) {
    [void](Until { $x = Shown; $x.fixture -and -not $x.playing } 3000); Settled
    $q0 = St; Start-Sleep -Seconds 2; $q1 = St
    "PAUSED fx=[$r] owner=$($q1.owner) pill=$((Shown).pill) pause_glyph=$((Shown).pause_glyph) frames=$($q1.frames_rendered_total - $q0.frames_rendered_total)"
    Cap 'pill-paused'
    $released = Until { (St).owner -eq 'clock' } ($HoldMs + 4000)
    $s = Shown
    "HOLD owner=$((St).owner) released=$released after_ms=$($pausedAt.ElapsedMilliseconds) hold_ms=$HoldMs pill_claim=$($s.pill) still_shown=$($s.fixture)"
    Cap 'pill-clock'
  } else {
    # The other session takes over at once; nothing of it is captured or printed.
    [void](Until { -not (Shown).fixture } 3000); Settled; $q0 = St; Start-Sleep -Seconds 2; $q1 = St
    "PAUSED fx=[$r] owner=$($q1.owner) fixture_shown=$((Shown).fixture) frames=$($q1.frames_rendered_total - $q0.frames_rendered_total) other_playing=$others"
    "HOLD skipped=other_session_playing other_playing=$others"
  }
  $r = Fx 'play'
  $back = Until { (St).owner -eq 'music' -and (Shown).fixture } 4000
  "RESUMED fx=[$r] owner=$((St).owner) back=$back"
  $r = Fx 'rate 1.5'
  [void](Until { (Shown).rate -eq 1.5 } 3000)
  "RATE fx=[$r] view_rate=$((Shown).rate)"

  $r = Fx 'quit'
  $fxExited = $fx.WaitForExit(5000); $fxSecs = [int]$fxClock.Elapsed.TotalSeconds
  $gone = Until { $x = Shown; -not $x.fixture } 5000
  "GONE fx=[$r] exited=$fxExited fixture_secs=$fxSecs gone=$gone"

  # The built-in off and on again: its SMTC thread ends with each run (Stop token), so none of the
  # built-in's named threads outlives it (system pool threads are not counted).
  $settings = Join-Path $root 'shima-settings.exe'
  function SettingsCli($a) {
    $pp = New-Object Diagnostics.ProcessStartInfo $settings; $pp.Arguments = $a; $pp.UseShellExecute = $false; $pp.CreateNoWindow = $true; $pp.RedirectStandardOutput = $true
    $c = [Diagnostics.Process]::Start($pp); $o = $c.StandardOutput.ReadToEndAsync()
    if (-not $c.WaitForExit(30000)) { $c.Kill(); return 'TIMEOUT' }
    $o.Result.Trim()
  }
  function Smtc { [ShimaMus]::Named($proc.Id, 'builtin-music-smtc', $false) }
  function Music { [ShimaMus]::Named($proc.Id, 'builtin-music', $true) }
  $s0 = Smtc; $m0 = Music; $off = ''; $on = ''; $sOff = -1; $mOff = -1
  foreach ($i in 1..3) {
    $off = SettingsCli '--disable music'; [void](Until { (Plugin 'music').state -eq 'Disabled' } 5000)
    [void](Until { (Music) -eq 0 } 3000); $sOff = Smtc; $mOff = Music
    $on = SettingsCli '--enable music'; [void](Until { (Plugin 'music').state -eq 'Running' } 5000)
    [void](Until { (Smtc) -eq 1 } 3000)
  }
  $s1 = Smtc; $m1 = Music; $ai = [ShimaMus]::Named($proc.Id, 'builtin-music-appinfo', $false)
  "STOP_TOKEN smtc_before=$s0 smtc_disabled=$sOff smtc_after_3_cycles=$s1 music_before=$m0 music_disabled=$mOff music_after_3_cycles=$m1 appinfo_live=$ai threads_total=$((Get-Process -Id $proc.Id).Threads.Count) off=[$off] on=[$on] state=$((Plugin 'music').state)"
  Fg

  $sw3 = [Diagnostics.Stopwatch]::StartNew()
  [void](Q 'quit')
  $exited = $proc.WaitForExit(10000)
  "QUIT exited=$exited quit_ms=$($sw3.ElapsedMilliseconds)"
  $left = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Where-Object { $_.ExecutablePath -like "$root\*" -and $_.ProcessId -ne $PID -and $_.CreationDate -ge $started })
  "LEFT pids=[$(($left | ForEach-Object { $_.ProcessId }) -join ',')] script_ms=$($script.ElapsedMilliseconds)"
  "FOREGROUND taken=$fgTaken"
} finally {
  if ($fx -and -not $fx.HasExited) { "KILLED fixture pid=$($fx.Id)"; $fx.Kill() }
  if ($proc -and -not $proc.HasExited) {
    if ($ours) { try { [void](Q 'quit') } catch { } }
    if (-not $proc.WaitForExit(8000)) { "KILLED pid=$($proc.Id)"; $proc.Kill() }
  }
  $leftover = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Where-Object { $_.ExecutablePath -like "$root\*" -and $_.ProcessId -ne $PID -and $_.CreationDate -ge $started })
  foreach ($c in $leftover) { "KILLED child pid=$($c.ProcessId)"; Stop-Process -Id $c.ProcessId -Force -ErrorAction SilentlyContinue }
  Remove-Item $data -Recurse -Force -ErrorAction SilentlyContinue
  "CLEANUP data_removed=$(-not (Test-Path $data))"
  Resume-DailyShima $daily
}
