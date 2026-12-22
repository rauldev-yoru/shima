<#
.SYNOPSIS
  Shima F2b plugin-host check on the PC: runs the island with six plugins and reports what the
  control pipe says about them, then quits it and checks that no plugin process is left.

.DESCRIPTION
  Expects shima.exe and plugins\{hello,hello-crashy,hello-hang,hello-py,hello-flood,hello-spam}
  next to this script (pushed by `./dev.sh pc-plugins`). Starts the island (SHIMA_DEV=1) with `--plugin` for each and
  `--dev-ping-idle-ms 1000` (so a hung plugin is detected in ~16 s instead of ~75 s), polls
  `plugins` once per second (timing each pipe answer and reading the island's private memory
  while hello-flood fills its stdin and hello-spam floods `log`) until the crash-looping one is
  Failed and the hung, flooding and spamming ones were restarted (or -MaxSeconds), runs
  `--plugin-check plugins\hello` with the Windows exe (killed with its tree after 30 s), quits the island
  through the pipe and lists any recorded plugin pid still alive. SHIMA_DATA_DIR points at a
  throwaway <script dir>\plugins-run (removed in the finally), so the user's real Shima data
  (installed plugins, consent, settings, secrets, logs) is never touched. Prints parseable lines:
  STARTED, POLL t_ms=<n> pipe_ms=<n> private_kb=<n> <json>, CHECK <line>, QUIT, LEFT, FOREGROUND. Whatever happens, the island
  it started and the plugin processes it saw are gone at the end (quit, then killed).
#>
param(
  [string]$Exe = $(Join-Path $PSScriptRoot 'shima.exe'),
  [int]$MaxSeconds = 60
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'pc_daily.ps1')
# The user's daily Shima holds the pipe's name: paused for this run, resumed in the finally.
$daily = Suspend-DailyShima
$script = [Diagnostics.Stopwatch]::StartNew()
$root = Split-Path $Exe
$names = @('hello', 'hello-crashy', 'hello-hang', 'hello-py', 'hello-flood', 'hello-spam')
$data = Join-Path $root 'plugins-run'
if (Test-Path $data) { Remove-Item $data -Recurse -Force }
$env:SHIMA_DATA_DIR = $data
# --plugin loads folders without consent: shima.exe refuses it outside dev runs.
$env:SHIMA_DEV = '1'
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
  $p.Connect(3000); $w = New-Object IO.StreamWriter($p); $w.AutoFlush = $true; $w.WriteLine($c)
  $r = New-Object IO.StreamReader($p); $x = $r.ReadLine(); $p.Dispose(); $x
}

# A plugin pid counts as ours only while its parent is the island we started (pids get reused).
function Ours($id) {
  $c = Get-CimInstance Win32_Process -Filter "ProcessId=$id" -ErrorAction SilentlyContinue
  $c -and ($c.ParentProcessId -eq $proc.Id)
}

$plugArgs = @(); foreach ($n in $names) { $plugArgs += @('--plugin', ('"' + (Join-Path $root "plugins\$n") + '"')) }
$plugArgs += @('--dev-ping-idle-ms', '1000')
$seen = @{}
$fgTaken = $false
$proc = Start-Process -FilePath $Exe -ArgumentList $plugArgs -WorkingDirectory $root -PassThru
$ours = $false
try {
  $sw = [Diagnostics.Stopwatch]::StartNew(); $up = $false
  while (-not $up -and $sw.ElapsedMilliseconds -lt 15000) { try { [void](Q 'ping'); $up = $true } catch { Start-Sleep -Milliseconds 100 } }
  if (-not $up) { "NO_PIPE exited=$($proc.HasExited)"; exit 1 }
  $ours = (((Q 'state') | ConvertFrom-Json).pid -eq $proc.Id)
  if (-not $ours) { 'PIPE_NOT_OURS'; exit 1 }
  "STARTED pid=$($proc.Id) pipe_ms=$($sw.ElapsedMilliseconds) script_ms=$($script.ElapsedMilliseconds)"
  $proc.Refresh(); $cpu0 = $proc.TotalProcessorTime.TotalMilliseconds; $w0 = $sw.ElapsedMilliseconds
  while ($sw.Elapsed.TotalSeconds -lt $MaxSeconds) {
    Start-Sleep -Milliseconds 1000
    $q = [Diagnostics.Stopwatch]::StartNew(); $json = Q 'plugins'; $q.Stop()
    $proc.Refresh()
    "POLL t_ms=$($sw.ElapsedMilliseconds) pipe_ms=$($q.ElapsedMilliseconds) private_kb=$([math]::Round($proc.PrivateMemorySize64 / 1KB)) $json"
    if ([ShimaFg]::Pid() -eq $proc.Id) { $fgTaken = $true }
    $list = $json | ConvertFrom-Json
    foreach ($pl in $list) { if ($pl.pid) { $seen[[int]$pl.pid] = $pl.id } }
    $by = @{}; foreach ($pl in $list) { $by[$pl.id] = $pl }
    $done = ($by['hello-crashy'].state -eq 'Failed') -and ($by['hello-hang'].restarts -ge 1) -and ($by['hello'].view_rev -ge 1) -and ($by['hello-py'].view_rev -ge 2) -and ($by['hello-flood'].restarts -ge 1) -and ($by['hello-spam'].restarts -ge 1)
    if ($done) { break }
  }
  # The island's own cost while hosting the six plugins (two publish every 2 s, one crash-loops,
  # one hangs, one fills its stdin, one floods `log`).
  $proc.Refresh()
  "ISLAND cpu_ms=$([math]::Round($proc.TotalProcessorTime.TotalMilliseconds - $cpu0)) over_ms=$($sw.ElapsedMilliseconds - $w0) private_mb=$([math]::Round($proc.PrivateMemorySize64 / 1MB, 1)) ws_mb=$([math]::Round($proc.WorkingSet64 / 1MB, 1)) threads=$($proc.Threads.Count)"
  foreach ($pl in $list) {
    if ($pl.pid) { $pp = Get-Process -Id $pl.pid -ErrorAction SilentlyContinue; if ($pp) { "PLUGIN_MEM id=$($pl.id) private_mb=$([math]::Round($pp.PrivateMemorySize64 / 1MB, 1))" } }
  }

  # Conformance run of the Rust example with the Windows exe (its own hello process, no island).
  $psi = New-Object Diagnostics.ProcessStartInfo $Exe
  $psi.Arguments = '--plugin-check "' + (Join-Path $root 'plugins\hello') + '"'
  $psi.WorkingDirectory = $root; $psi.UseShellExecute = $false; $psi.RedirectStandardOutput = $true; $psi.CreateNoWindow = $true
  $chk = [Diagnostics.Process]::Start($psi)
  # Read asynchronously so the timeout can act; PowerShell 5.1 has no Kill($true), so taskkill /T
  # takes the plugin it started too.
  $read = $chk.StandardOutput.ReadToEndAsync()
  if (-not $chk.WaitForExit(30000)) { & taskkill.exe /T /F /PID $chk.Id | Out-Null; 'CHECK TIMEOUT' }
  $out = $read.Result
  foreach ($l in ($out -split "`r?`n")) { if ($l) { "CHECK $l" } }
  "CHECK_DONE script_ms=$($script.ElapsedMilliseconds)"

  $sw2 = [Diagnostics.Stopwatch]::StartNew()
  [void](Q 'quit')
  $exited = $proc.WaitForExit(10000)
  "QUIT exited=$exited quit_ms=$($sw2.ElapsedMilliseconds)"
  Start-Sleep -Milliseconds 300
  $left = @($seen.Keys | Where-Object { Ours $_ })
  "LEFT pids=[$($left -join ',')] seen=$($seen.Count) script_ms=$($script.ElapsedMilliseconds)"
  "FOREGROUND taken=$fgTaken"
} finally {
  # Never leave the island or a plugin of this run behind.
  if (-not $proc.HasExited) {
    if ($ours) { try { [void](Q 'quit') } catch { } }
    if (-not $proc.WaitForExit(8000)) { "KILLED pid=$($proc.Id)"; $proc.Kill() }
  }
  foreach ($id in $seen.Keys) {
    if (Ours $id) { "KILLED plugin pid=$id"; Stop-Process -Id $id -Force -ErrorAction SilentlyContinue }
  }
  Remove-Item $data -Recurse -Force -ErrorAction SilentlyContinue
  Resume-DailyShima $daily
}
