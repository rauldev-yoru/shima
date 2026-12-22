<#
.SYNOPSIS
  Shima F2c consent / settings / secrets check on the PC, in a throwaway data folder.

.DESCRIPTION
  Expects shima.exe, shima-settings.exe, consent-src\hello\{hello.exe,shima-plugin.json} and
  consent-src\hello-probe\{main.py,shima-plugin.json} next to this script (pushed by
  `./dev.sh pc-consent`; hello's manifest marks the `token` secret required, hello-probe is
  hello-py with --probe-control-pipe). Sets SHIMA_DATA_DIR to <script dir>\consent-run (removed at
  the start and in the finally), so the user's real %LOCALAPPDATA%\Shima and %APPDATA%\Shima are
  never read or written. Before the island starts: hello is approved (CLI), then its folder is
  deleted and installed again; hello-probe is approved. Then it starts the island (no --plugin:
  discovery + consent only) and:
    0. hello is Pending although its old record is still in consent.json (a reinstalled plugin is
       never approved by a stale record, and the record is not deleted on its own);
       hello-probe, running inside its Job, sends `settings-changed hello` and `quit` to the
       control pipe and `open hello` to a settings window opened (no-activate) before the island:
       all three answered `denied`, the island lives on; then a PowerShell pipe squats the settings
       window's pipe name: a new settings launch sends it nothing and opens its own window;
    1. hello is Pending and no hello.exe runs;
    2. the dev-only paths are refused: `shima-settings --approve` without a data folder (run with
       LOCALAPPDATA/APPDATA pointing into the throwaway folder, so even a broken refusal could not
       touch the real ones) and `shima.exe --plugin` without SHIMA_DEV=1;
    3. `shima-settings --approve hello` (same model call as the dialog) -> NeedsSettings ("Falta
       configurar": the required secret is missing), no process, no restarts while it waits;
    4. `--set-secret hello token` (random value on stdin) -> it starts: Running, the view shows the
       default greeting and "si", the value appears neither in the view nor in any log, the DPAPI
       blob does not contain it;
    5. `--set hello greeting Buenas` -> the view shows it with the same pid (settings/changed,
       hot reload, no restart);
    6. the manifest gains a permission + pipe `reload hello` -> Pending again, its process gone;
       approving with the hash approved before (what a reviewer saw) is refused;
    7. approved again -> Running; quit -> no plugin process left, the island never took the
       foreground.
  Prints parseable lines: ORPHAN, STARTED, PROBE_PIPE, SQUAT, PENDING, REFUSED_APPROVE, REFUSED_PLUGIN,
  APPROVE, NEEDS, SECRET_SET, SECRET, SET, HOTRELOAD, CHANGED, TOCTOU, REAPPROVED, QUIT, LEFT,
  FOREGROUND, CLEANUP. Plain
  ASCII on purpose (PowerShell 5.1 reads scripts without a BOM as ANSI): non-ASCII characters are
  built with [char].
#>
param(
  [string]$Exe = $(Join-Path $PSScriptRoot 'shima.exe'),
  [int]$StepMs = 20000
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'pc_daily.ps1')
# The user's daily Shima holds the pipe's name: paused for this run, resumed in the finally.
$daily = Suspend-DailyShima
$root = Split-Path $Exe
$settingsExe = Join-Path $root 'shima-settings.exe'
$data = Join-Path $root 'consent-run'
$pluginDir = Join-Path $data 'Local\plugins\hello'
$manifestPath = Join-Path $pluginDir 'shima-plugin.json'
# A profile for the refused-CLI check: LOCALAPPDATA/APPDATA point here, never at the real ones.
$fakeProfile = Join-Path $data 'fake-profile'
$env:SHIMA_DATA_DIR = $data
$secret = 'tok-' + [guid]::NewGuid().ToString('N')
$si = [string][char]0xED          # i acute ("si")
$utf8 = New-Object Text.UTF8Encoding $false
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class ShimaFg {
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  public static uint Pid() { uint p; GetWindowThreadProcessId(GetForegroundWindow(), out p); return p; }
}
'@

function Q($c) {
  $p = New-Object IO.Pipes.NamedPipeClientStream('.', $ShimaPipeName, [IO.Pipes.PipeDirection]::InOut)
  $p.Connect(3000); $w = New-Object IO.StreamWriter($p, $utf8); $w.AutoFlush = $true; $w.WriteLine($c)
  $r = New-Object IO.StreamReader($p, $utf8); $x = $r.ReadLine(); $p.Dispose(); $x
}
# PowerShell 5.1's ConvertFrom-Json emits a JSON array as ONE object: unroll it before filtering.
function Hello { (Q 'plugins') | ConvertFrom-Json | ForEach-Object { $_ } | Where-Object { $_.id -eq 'hello' } | Select-Object -First 1 }
function View { Q 'view hello' }
$script:fgTaken = $false
function Until([scriptblock]$cond, [int]$ms = $StepMs) {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($sw.ElapsedMilliseconds -lt $ms) {
    if ([ShimaFg]::Pid() -eq $proc.Id) { $script:fgTaken = $true }
    if (& $cond) { return $true }
    Start-Sleep -Milliseconds 200
  }
  $false
}
# hello.exe processes started from the throwaway folder (only ours live there), and the probe.
function Ours { @(Get-CimInstance Win32_Process -Filter "Name='hello.exe'" | Where-Object { $_.ExecutablePath -like "$data\*" }) }
function Probes { @(Get-CimInstance Win32_Process -Filter "Name='python.exe'" | Where-Object { $_.CommandLine -like '*--probe-control-pipe*' }) }
# shima-settings dev CLI: same model calls as the window; the secret goes through stdin only.
# -NoDataDir: without SHIMA_DATA_DIR, the profile folders pointing into the throwaway one.
function Settings([string[]]$argv, [string]$stdin, [switch]$NoDataDir) {
  $psi = New-Object Diagnostics.ProcessStartInfo $settingsExe
  $psi.Arguments = ($argv | ForEach-Object { '"' + $_ + '"' }) -join ' '
  $psi.WorkingDirectory = $root; $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true
  $psi.RedirectStandardOutput = $true; $psi.RedirectStandardInput = $true
  $psi.StandardOutputEncoding = $utf8
  if ($NoDataDir) {
    $psi.EnvironmentVariables.Remove('SHIMA_DATA_DIR')
    $psi.EnvironmentVariables['LOCALAPPDATA'] = Join-Path $fakeProfile 'Local'
    $psi.EnvironmentVariables['APPDATA'] = Join-Path $fakeProfile 'Roaming'
  }
  $p = [Diagnostics.Process]::Start($psi)
  if ($stdin) { $p.StandardInput.WriteLine($stdin) }
  $p.StandardInput.Close()
  $read = $p.StandardOutput.ReadToEndAsync()
  if (-not $p.WaitForExit(15000)) { $p.Kill(); $script:lastExit = -1; return 'TIMEOUT' }
  $script:lastExit = $p.ExitCode
  $read.Result.Trim()
}

if (Test-Path $data) { Remove-Item $data -Recurse -Force }
New-Item -ItemType Directory -Force $pluginDir | Out-Null
Copy-Item (Join-Path $root 'consent-src\hello\*') $pluginDir
$probeDir = Join-Path $data 'Local\plugins\hello-probe'
$probeLog = Join-Path $data 'Local\logs\plugins\hello-probe.log'
$consentFile = Join-Path $data 'Local\consent.json'
$proc = $null
try {
  # Approved, then deleted and installed again under the same id: the record stays, unused.
  $first = Settings @('--approve', 'hello')
  Remove-Item $pluginDir -Recurse -Force
  New-Item -ItemType Directory -Force $pluginDir | Out-Null
  Copy-Item (Join-Path $root 'consent-src\hello\*') $pluginDir
  $kept = ([IO.File]::ReadAllText($consentFile, $utf8) | ConvertFrom-Json).plugins.hello -ne $null
  New-Item -ItemType Directory -Force $probeDir | Out-Null
  Copy-Item (Join-Path $root 'consent-src\hello-probe\*') $probeDir
  $probeApproved = Settings @('--approve', 'hello-probe')

  # A settings window of this data folder (no-activate): hello-probe will ask it to open a plugin.
  $env:WNL_NO_ACTIVATE = '1'
  $win1 = Start-Process -FilePath $settingsExe -WorkingDirectory $root -PassThru
  $pipeName = $null
  [void](Until { $script:pipeName = [IO.Directory]::GetFiles('\\.\pipe\') | Where-Object { $_ -like '*\shima-settings-*' } | Select-Object -First 1; [bool]$script:pipeName } 20000)

  $proc = Start-Process -FilePath $Exe -WorkingDirectory $root -PassThru
  $sw = [Diagnostics.Stopwatch]::StartNew(); $up = $false
  while (-not $up -and $sw.ElapsedMilliseconds -lt 15000) { try { [void](Q 'ping'); $up = $true } catch { Start-Sleep -Milliseconds 100 } }
  if (-not $up) { "NO_PIPE exited=$($proc.HasExited)"; exit 1 }
  if (((Q 'state') | ConvertFrom-Json).pid -ne $proc.Id) { 'PIPE_NOT_OURS'; $proc = $null; exit 1 }
  "STARTED pid=$($proc.Id) pipe_ms=$($sw.ElapsedMilliseconds)"

  [void](Until { $false } 2000)
  $h = Hello
  "ORPHAN first_approve=$($first.StartsWith('OK approve hello')) record_kept=$kept state=$($h.state) consent=$($h.consent)"

  # The probe plugin asked the island to quit and the settings window to open a plugin, from
  # inside its Job: both refused, the island lives on.
  $probeLines = { @(if (Test-Path $probeLog) { Get-Content $probeLog -Encoding UTF8 | Where-Object { $_ -like '* stderr PROBE *' } }) }
  $probed = Until { (& $probeLines).Count -ge 3 }
  $lines = & $probeLines
  foreach ($l in $lines) { "PROBELOG $l" }
  "PROBE_PIPE ok=$probed approved=$($probeApproved.StartsWith('OK')) lines=$($lines.Count) denied=$(@($lines | Where-Object { $_ -match 'denied' }).Count) island_alive=$(-not $proc.HasExited) hello_state=$((Hello).state) settings_pipe=$([bool]$pipeName)"

  # Something else holds the settings pipe's name: a new launch hands it nothing and opens its own
  # window.
  Stop-Process -Id $win1.Id -Force -ErrorAction SilentlyContinue; [void]$win1.WaitForExit(5000)
  $squat = New-Object IO.Pipes.NamedPipeServerStream(($pipeName -replace '^\\\\\.\\pipe\\', ''), [IO.Pipes.PipeDirection]::InOut, 1, [IO.Pipes.PipeTransmissionMode]::Byte, [IO.Pipes.PipeOptions]::Asynchronous)
  $conn = $squat.WaitForConnectionAsync()
  $win2 = Start-Process -FilePath $settingsExe -WorkingDirectory $root -PassThru
  $own = Until { $win2.Refresh(); -not $win2.HasExited -and $win2.MainWindowHandle -ne [IntPtr]::Zero } 20000
  $got = -1
  if ($conn.IsCompleted) { $buf = New-Object byte[] 64; $rd = $squat.ReadAsync($buf, 0, 64); if ($rd.Wait(1000)) { $got = $rd.Result } }
  "SQUAT connected=$($conn.IsCompleted) bytes_to_squatter=$got own_window=$own"
  Stop-Process -Id $win2.Id -Force -ErrorAction SilentlyContinue
  $squat.Dispose()
  $h = Hello
  "PENDING state=$($h.state) consent=$($h.consent) pid=$($h.pid) running_hello=$((Ours).Count)"

  $out = Settings @('--approve', 'hello') -NoDataDir
  "REFUSED_APPROVE exit=$script:lastExit data_dir_hint=$($out.Contains('--data-dir')) fake_profile_written=$(Test-Path $fakeProfile) consent=$((Hello).consent)"

  # The dev path that skips consent, without SHIMA_DEV=1. Were the refusal broken, this second
  # island would still stop at the control pipe, which ours already owns.
  $psi = New-Object Diagnostics.ProcessStartInfo $Exe
  $psi.Arguments = '--plugin "' + $pluginDir + '"'
  $psi.WorkingDirectory = $root; $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true
  $psi.RedirectStandardError = $true
  $psi.EnvironmentVariables.Remove('SHIMA_DEV')
  $p = [Diagnostics.Process]::Start($psi)
  $err = $p.StandardError.ReadToEndAsync()
  if (-not $p.WaitForExit(10000)) { "KILLED dev pid=$($p.Id)"; $p.Kill() }
  "REFUSED_PLUGIN exit=$($p.ExitCode) dev_hint=$($err.Result.Contains('SHIMA_DEV=1')) island_alive=$(-not $proc.HasExited) running_hello=$((Ours).Count)"

  $approved = Settings @('--approve', 'hello')
  "APPROVE $approved"
  $approvedHash = if ($approved -match 'hash=([0-9a-f]{64})') { $Matches[1] } else { '' }
  $ok = Until { (Hello).state -eq 'NeedsSettings' }
  # Waiting for settings is not a crash: no backoff, no restarts, no process.
  [void](Until { $false } 3000)
  $h = Hello
  "NEEDS ok=$ok state=$($h.state) consent=$($h.consent) pid=$($h.pid) restarts=$($h.restarts) running_hello=$((Ours).Count) last_error=$($h.last_error)"

  "SECRET_SET $(Settings @('--set-secret', 'hello', 'token') $secret)"
  $ok = Until { $x = Hello; $x.state -eq 'Running' -and ((View) -match ('Secreto configurado"[^}]*"v":"s' + $si + '"')) }
  $v = View
  $logs = @(Get-ChildItem (Join-Path $data 'Local\logs') -Recurse -File -ErrorAction SilentlyContinue)
  $inLogs = @($logs | Where-Object { (Get-Content $_.FullName -Raw -Encoding UTF8).Contains($secret) }).Count
  $blob = Join-Path $data 'Local\secrets\hello\token.bin'
  $blobText = [Text.Encoding]::UTF8.GetString([IO.File]::ReadAllBytes($blob))
  $h = Hello; $pid1 = $h.pid
  "SECRET ok=$ok state=$($h.state) pid=$pid1 restarts=$($h.restarts) greeting_default=$($v.Contains('"v":"Hola"')) shown_yes=$($v -match ('Secreto configurado"[^}]*"v":"s' + $si + '"')) value_in_view=$($v.Contains($secret)) logs=$($logs.Count) value_in_logs=$inLogs blob_bytes=$((Get-Item $blob).Length) plaintext_in_blob=$($blobText.Contains($secret))"

  "SET $(Settings @('--set', 'hello', 'greeting', 'Buenas'))"
  $ok = Until { (View).Contains('"v":"Buenas"') }
  $h = Hello
  "HOTRELOAD ok=$ok shown=$((View).Contains('"v":"Buenas"')) pid_same=$($h.pid -eq $pid1) restarts=$($h.restarts) hot_reload=$($h.hot_reload)"

  $m = [IO.File]::ReadAllText($manifestPath, $utf8) | ConvertFrom-Json
  $m.permissions = @($m.permissions) + 'media'
  [IO.File]::WriteAllText($manifestPath, ($m | ConvertTo-Json -Depth 10), $utf8)
  $r = Q 'reload hello'
  $ok = Until { (Hello).state -eq 'Pending' }
  [void](Until { -not (Get-Process -Id $pid1 -ErrorAction SilentlyContinue) } 5000)
  $h = Hello
  "CHANGED ok=$ok reload=$r state=$($h.state) consent=$($h.consent) pid=$($h.pid) old_pid_alive=$([bool](Get-Process -Id $pid1 -ErrorAction SilentlyContinue)) running_hello=$((Ours).Count)"

  # What a reviewer saw before the change: approving that hash now must not approve the new one.
  $out = Settings @('--approve', 'hello', '--hash', $approvedHash)
  $h = Hello
  "TOCTOU exit=$script:lastExit refused=$($out.Contains('ChangedWhileShown')) hash_known=$($approvedHash.Length -eq 64) state=$($h.state) consent=$($h.consent)"

  "REAPPROVE $(Settings @('--approve', 'hello'))"
  $ok = Until { (Hello).state -eq 'Running' }
  $h = Hello
  "REAPPROVED ok=$ok state=$($h.state) consent=$($h.consent) pid=$($h.pid)"

  # The host's own lines of the plugin log (lifecycle); known secrets are redacted there anyway.
  $log = Join-Path $data 'Local\logs\plugins\hello.log'
  foreach ($l in (Get-Content $log -Encoding UTF8 | Where-Object { $_ -match '^\d+ host ' })) { "HOSTLOG $l" }
  $sw2 = [Diagnostics.Stopwatch]::StartNew()
  [void](Q 'quit')
  $exited = $proc.WaitForExit(10000)
  "QUIT exited=$exited quit_ms=$($sw2.ElapsedMilliseconds)"
  Start-Sleep -Milliseconds 300
  "LEFT pids=[$((Ours | ForEach-Object { $_.ProcessId }) -join ',')] probes=$((Probes).Count)"
  "FOREGROUND taken=$script:fgTaken"
} finally {
  # Never leave the island, a plugin or the throwaway data behind.
  if ($proc -and -not $proc.HasExited) {
    try { [void](Q 'quit') } catch { }
    if (-not $proc.WaitForExit(8000)) { "KILLED pid=$($proc.Id)"; $proc.Kill() }
  }
  foreach ($c in @(Ours) + @(Probes)) { "KILLED plugin pid=$($c.ProcessId)"; Stop-Process -Id $c.ProcessId -Force -ErrorAction SilentlyContinue }
  # The settings windows this run opened (normally closed already).
  foreach ($c in @(Get-CimInstance Win32_Process -Filter "Name='shima-settings.exe'" | Where-Object { $_.ExecutablePath -like "$root\*" })) { Stop-Process -Id $c.ProcessId -Force -ErrorAction SilentlyContinue }
  Start-Sleep -Milliseconds 300
  Remove-Item $data -Recurse -Force -ErrorAction SilentlyContinue
  "CLEANUP data_removed=$(-not (Test-Path $data))"
  Resume-DailyShima $daily
}
