<#
.SYNOPSIS
  Shima F3c check of synced lyrics on the PC with the SILENT fixture session, driven only through
  the control pipe and the settings CLI, in a throwaway data folder.

.DESCRIPTION
  Expects shima.exe, shima-settings.exe, shima-smtc-fixture.exe and fixture-lyrics.lrc (made-up
  lines) next to this script, plus an optional lyrics-control.txt (`title|artist|album|seconds` of
  a well-known track for ONE live lookup; read, then deleted). Pushed by `./dev.sh pc-lyrics`.

  Steps: online lyrics OFF -> the music page offers them and 0 requests leave the PC; a local
  .lrc for the fixture's track -> the pill shows the line being sung, one frame per line, none
  while paused; after 8 s of steady playback (no reading) the +0.5 s click's republish keeps the
  position where the host was showing it; +0.5 s and "Letra equivocada" through `invoke` of the page's buttons, saved per
  song; the offer's button turns online lyrics on through the host's settings and one LRCLIB
  lookup finds the control track's lyrics (WinHTTP + matching end to end); online off again, the
  same track a second time comes from the cache (no request).

  The user's media sessions get no command and are never printed or captured: captures only
  while the fixture is the shown session; if another session takes the island (the user's music
  playing), the run is SKIPPED. Lyrics text never leaves this script except in the masked
  captures. Prints parseable lines: STARTED, FIXTURE, SHOWN, OFFER, LOCAL, LINES, PAUSED,
  ANCHOR, OFFSET, WRONG, ONLINE, CACHE, QUIT, LEFT, FOREGROUND, CLEANUP and CAP|... per capture.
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
$data = Join-Path $root 'lyrics-run'
if (Test-Path $data) { Remove-Item $data -Recurse -Force }
New-Item -ItemType Directory -Path (Join-Path $data 'lrc') | Out-Null
$env:SHIMA_DATA_DIR = $data
$env:SHIMA_DEV = '1'
$env:WNL_NO_ACTIVATE = '1'
$controlFile = Join-Path $root 'lyrics-control.txt'
$control = $null
if (Test-Path $controlFile) { $control = (Get-Content $controlFile -Raw -Encoding UTF8).Trim().Split('|'); Remove-Item $controlFile -Force }
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System; using System.Collections.Concurrent; using System.IO; using System.Runtime.InteropServices; using System.Threading;
public static class ShimaLyr {
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  public static uint FgPid() { uint p; GetWindowThreadProcessId(GetForegroundWindow(), out p); return p; }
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
  $r = New-Object IO.StreamReader($p, [Text.Encoding]::UTF8); $x = $r.ReadLine(); $p.Dispose(); $x
}
function St { (Q 'state') | ConvertFrom-Json }
function Plugin($id) { (Q 'plugins') | ConvertFrom-Json | ForEach-Object { $_ } | Where-Object { $_.id -eq $id } }
function Until([scriptblock]$cond, [int]$ms = 10000) {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($sw.ElapsedMilliseconds -lt $ms) { if (& $cond) { return $true }; Start-Sleep -Milliseconds 100 }
  return $false
}
function Settled { [void](Until { -not (St).animating } 3000) }
function Requests { [int64](St).lyrics_requests }
# The music view's now_playing and its node ids (stack children too).
function View { (Q 'view music') | ConvertFrom-Json }
function Np($v) { @($v.pages | ForEach-Object { $_.body } | ForEach-Object { $_ } | Where-Object { $_.type -eq 'now_playing' }) | Select-Object -First 1 }
function Walk($n) { if ($n.id) { $n.id }; if ($n.type -eq 'stack') { $n.children | ForEach-Object { Walk $_ } } }
function Ids($v) { @($v.pages | ForEach-Object { $_.body } | ForEach-Object { $_ } | ForEach-Object { Walk $_ }) }
# The fixture is the shown session, with this title (booleans only for anything else).
$title = 'Shima Test 1'
function Ours { $np = Np (View); [bool]($np -and $np.title -eq $script:title) }
function Lines { $np = Np (View); if ($np -and $np.title -eq $script:title -and $np.lyrics) { @($np.lyrics.lines).Count } else { 0 } }
function Center { ((Q 'boxes') | ConvertFrom-Json).boxes | Where-Object { $_.id -eq 'pill/center' } | ForEach-Object { $_.label } | Select-Object -First 1 }
$fgTaken = $false
function Fg { if ([ShimaLyr]::FgPid() -in @($proc.Id, $fx.Id)) { $script:fgTaken = $true } }
function Cap($tag) {
  Settled; Fg
  if (-not (Ours)) { "SKIPPED capture=$tag fixture_not_shown"; return }
  $st = St; $r = $st.shape_rect; $cw = [int]($r.right - $r.left); $ch = [int]($r.bottom - $r.top)
  $bmp = [Drawing.Bitmap]::new($cw, $ch)
  $g = [Drawing.Graphics]::FromImage($bmp); $g.CopyFromScreen([int]$r.left, [int]$r.top, 0, 0, [Drawing.Size]::new($cw, $ch)); $g.Dispose()
  if (-not (Ours)) { $bmp.Dispose(); "SKIPPED capture=$tag changed"; return }
  $ms = New-Object IO.MemoryStream; $bmp.Save($ms, [Drawing.Imaging.ImageFormat]::Png); $bmp.Dispose()
  "CAP|$tag|$($st.mode)|$($st.dpi)|$($r.left),$($r.top),$($r.right),$($r.bottom)|" + [Convert]::ToBase64String($ms.ToArray())
}
function Fx($cmd) { $fx.StandardInput.WriteLine($cmd); $l = $null; [void]$lines.TryTake([ref]$l, 3000); while ($l -and $l.StartsWith('BUTTON')) { $l = $null; [void]$lines.TryTake([ref]$l, 3000) }; $l }
function Page { [void](Q 'expand'); Settled; if ((St).tab -ne 'music') { [void](Q 'invoke tab:music'); Settled } }
function Press($id) { if (-not (Ours)) { return 'skipped: the fixture is not shown' }; $r = (Q "invoke $id") | ConvertFrom-Json; if ($r.ok) { 'ok' } else { "refused: $($r.error)" } }
$settings = Join-Path $root 'shima-settings.exe'
function SettingsCli($a) {
  $pp = New-Object Diagnostics.ProcessStartInfo $settings; $pp.Arguments = $a; $pp.UseShellExecute = $false; $pp.CreateNoWindow = $true; $pp.RedirectStandardOutput = $true
  $c = [Diagnostics.Process]::Start($pp); $o = $c.StandardOutput.ReadToEndAsync()
  if (-not $c.WaitForExit(30000)) { $c.Kill(); return 'TIMEOUT' }
  $o.Result.Trim()
}
$musicSettings = Join-Path $data 'Roaming\plugins\music\settings.json'
$overrides = Join-Path $data 'Roaming\plugins\music\data\lyrics.json'

$proc = $null; $fx = $null; $ours = $false
$started = Get-Date
try {
  $proc = Start-Process -FilePath $Exe -ArgumentList @('--dev-presence', 'free') -WorkingDirectory $root -PassThru
  $sw = [Diagnostics.Stopwatch]::StartNew(); $up = $false
  while (-not $up -and $sw.ElapsedMilliseconds -lt 30000) { try { [void](Q 'ping'); $up = $true } catch { Start-Sleep -Milliseconds 100 } }
  if (-not $up) { "NO_PIPE exited=$($proc.HasExited)"; exit 1 }
  $ours = ((St).pid -eq $proc.Id)
  if (-not $ours) { 'PIPE_NOT_OURS'; exit 1 }
  [void](Until { (Plugin 'music').state -eq 'Running' } 10000)
  "STARTED pid=$($proc.Id) pipe_ms=$($sw.ElapsedMilliseconds) music=$((Plugin 'music').state) requests=$(Requests)"

  $psi = New-Object Diagnostics.ProcessStartInfo (Join-Path $root 'shima-smtc-fixture.exe')
  $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true; $psi.RedirectStandardInput = $true; $psi.RedirectStandardOutput = $true
  $fx = [Diagnostics.Process]::Start($psi)
  $lines = [ShimaLyr]::Lines($fx.StandardOutput)
  $ready = $null; [void]$lines.TryTake([ref]$ready, 20000)
  $setup = @('track 1', 'art on', 'buttons 1 1', 'timeline 10 180', 'play') | ForEach-Object { Fx $_ }
  "FIXTURE ready=[$ready] setup=[$($setup -join ';')]"
  # Another session that changes track meanwhile is the newest playing one (M1): the fixture takes
  # the island back with a track change of its own, a few times at most.
  $shown = Until { Ours } 8000
  for ($try = 1; -not $shown -and $try -le 3; $try++) { [void](Fx 'transition 1 300'); $shown = Until { Ours } 4000 }
  "SHOWN fixture=$shown owner=$((St).owner)"
  if (-not $shown) { 'SKIPPED_ALL other_session_shown' } else {

  # 1. Online lyrics off, nothing local or cached: the page offers them; nothing left the PC.
  $offer = Until { 'lyrics-enable' -in (Ids (View)) } 8000
  Page; Cap 'page-offer'
  "OFFER button=$offer requests=$(Requests) online=$([bool]((Get-Content $musicSettings -ErrorAction SilentlyContinue) -match '\"lyricsOnline\": true'))"

  # 2. A local .lrc for the fixture's track (made-up lines every 2 s, Japanese).
  Copy-Item (Join-Path $root 'fixture-lyrics.lrc') (Join-Path $data 'lrc\Fixture - Shima Test 1.lrc')
  $set = SettingsCli "--set music lyricsFolder `"$(Join-Path $data 'lrc')`""
  $local = Until { (Lines) -gt 0 } 8000
  if (-not $local) { [void](Fx 'transition 1 300'); $local = Until { (Lines) -gt 0 } 5000 }
  "LOCAL set=[$set] found=$local lines=$(Lines) requests=$(Requests)"
  # The user's music may take the island meanwhile (M1: a session that changes track is the newest
  # playing one): the fixture takes it back with a track change (Changing, then playing), up to 3 tries.
  $linesOk = $false
  for ($try = 1; $try -le 3 -and -not $linesOk; $try++) {
    [void](Fx 'transition 1 300'); [void](Until { Ours } 3000)
    Page; Cap "page-lyrics-$try"
    [void](Q 'collapse'); Settled
    if (-not (Ours)) { continue }
    $f0 = St; $seen = @{}
    $sw = [Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt 6000) { $c = Center; if ($c) { $seen[$c] = 1 }; Start-Sleep -Milliseconds 200 }
    $f1 = St; Fg
    if (-not (Ours)) { continue }
    $linesOk = $true
    $kana = @($seen.Keys | Where-Object { $_ -match '[\u3040-\u30ff]' }).Count
    "LINES try=$try frames_6s=$($f1.frames_rendered_total - $f0.frames_rendered_total) animations=$($f1.animations_started - $f0.animations_started) distinct=$($seen.Count) kana=$kana mode=$($f1.mode)"
    Cap 'pill-lyrics'
  }
  if (-not $linesOk) { 'LINES skipped=other_session_shown tries=3' }
  # Paused, the pill shows the title and draws nothing; with another session playing that one is
  # shown instead (M1), so this can only be watched when nothing else plays.
  $r = Fx 'pause'
  [void](Until { $np = Np (View); -not ($np -and $np.title -eq $title -and $np.playing) } 3000); Settled
  if (-not (Ours)) {
    "PAUSED skipped=other_session_shown fx=[$r]"
  } else {
    $p0 = St; Start-Sleep -Seconds 3; $p1 = St
    "PAUSED fx=[$r] frames_3s=$($p1.frames_rendered_total - $p0.frames_rendered_total) center_is_title=$((Center) -eq $title)"
  }
  [void](Fx 'play'); [void](Until { $np = Np (View); $np -and $np.title -eq $script:title -and $np.playing } 5000)
  $v0 = View; $t0 = $script.Elapsed.TotalSeconds

  # +0.5 s after 8 s of steady playback (the fixture sends no reading meanwhile): the host anchors
  # the position at every view it receives, so the click's republish must carry the position of
  # that moment, not the one of the last reading (the bar and the lyrics would jump back ~8 s).
  # back_s = how far the new position lags the time the host advanced; ahead_s = how far it runs past.
  Page
  Start-Sleep -Seconds 8
  $v = View; if ($v.rev -ne $v0.rev) { $v0 = $v; $t0 = $script.Elapsed.TotalSeconds; Start-Sleep -Seconds 8 }
  $tp = $script.Elapsed.TotalSeconds
  $mine = Ours
  $press = Press 'lyrics-earlier'
  [void](Until { (Np (View)).lyrics.offset_ms -eq 500 } 3000)
  $v1 = View; $t1 = $script.Elapsed.TotalSeconds
  # Only the fixture's own position, and only if it stayed the shown session (same node id) throughout.
  $same = $mine -and (Ours) -and (Np $v0).title -eq $title -and (Np $v0).playing -and (Np $v0).id -eq (Np $v1).id
  if (-not $same) {
    'ANCHOR skipped=other_session_shown'
  } else {
    $rate = (Np $v1).rate; if (-not $rate) { $rate = 1.0 }
    $moved = (Np $v1).position_s - (Np $v0).position_s
    $back = [math]::Round(($tp - $t0) * $rate - $moved, 2); $ahead = [math]::Round($moved - ($t1 - $t0) * $rate, 2)
    "ANCHOR press=[$press] back_ok=$($back -le 1.0) ahead_ok=$($ahead -le 1.0) waited_s=$([math]::Round($tp - $t0, 1)) back_s=$back ahead_s=$ahead"
  }
  # Then wrong lyrics: both saved per song in the plugin's own data.
  "OFFSET press=[$press] offset_ms=$((Np (View)).lyrics.offset_ms) saved=$([bool]((Get-Content $overrides -Raw -ErrorAction SilentlyContinue) -match '\"offset_ms\":\s*500'))"
  $press = Press 'lyrics-wrong'
  [void](Until { -not (Np (View)).lyrics } 3000)
  "WRONG press=[$press] lyrics=$([bool](Np (View)).lyrics) buttons=$([bool]('lyrics-wrong' -in (Ids (View)))) saved=$([bool]((Get-Content $overrides -Raw -ErrorAction SilentlyContinue) -match '\"hidden\":\s*true'))"
  [void](Q 'collapse'); Settled

  # 3. One live lookup: the offer's button turns online lyrics on (the host stores the setting).
  if (-not $control -or $control.Count -ne 4) {
    'ONLINE skipped=no_control_track'
  } else {
    $title = $control[0]
    $before = Requests
    $meta = (Fx "meta $($control[0])|$($control[1])|$($control[2])") -like 'OK *'
    $tl = (Fx "timeline 20 $($control[3])") -like 'OK *'
    $shown = Until { Ours } 8000
    $offer = Until { 'lyrics-enable' -in (Ids (View)) } 8000
    $quiet = (Requests) -eq $before
    Page
    $press = Press 'lyrics-enable'
    $found = Until { (Lines) -gt 0 } 25000
    $setting = [bool]((Get-Content $musicSettings -Raw -ErrorAction SilentlyContinue) -match '\"lyricsOnline\": true')
    "ONLINE meta=$meta timeline=$tl shown=$shown offer=$offer quiet_before_click=$quiet press=[$press] found=$found lines=$(Lines) requests=$((Requests) - $before) setting=$setting"
    Cap 'page-online'
    [void](Q 'collapse'); Settled; Cap 'pill-online'

    # 4. Online off again, another track, then this one again: the cache answers, nothing is sent.
    $off = SettingsCli '--set music lyricsOnline false'
    $title = 'Shima Test 2'
    [void](Fx 'track 2'); [void](Until { Ours } 5000)
    $title = $control[0]
    $mid = Requests
    [void](Fx "meta $($control[0])|$($control[1])|$($control[2])")
    $back = Until { (Lines) -gt 0 } 8000
    "CACHE off=[$off] found=$back lines=$(Lines) requests_delta=$((Requests) - $mid)"
  }
  }
  [void](Fx 'quit'); [void]$fx.WaitForExit(5000)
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
