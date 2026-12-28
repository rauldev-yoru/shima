<#
.SYNOPSIS
  Shima 24 h soak sampler (F3.5e). Read-only: every -EveryMin minutes it appends one CSV row with
  the resident island's resource counters and its pipe `state` / `plugins` numbers. No titles, no
  window names, nothing from other processes. Stops after -Hours or when the stop file exists.
#>
param([double]$Hours = 24, [double]$EveryMin = 5, [string]$Out = $(Join-Path $PSScriptRoot 'soak.csv'))
$ErrorActionPreference = 'Continue'
$stop = Join-Path $PSScriptRoot 'soak.stop'
$pipe = 'shima-control-' + (-join ([Security.Cryptography.SHA256]::Create().ComputeHash([Text.Encoding]::UTF8.GetBytes([Security.Principal.WindowsIdentity]::GetCurrent().User.Value)) | Select-Object -First 8 | ForEach-Object { $_.ToString('x2') }))
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class SoakGui { [DllImport("user32.dll")] public static extern uint GetGuiResources(IntPtr h, uint flags); }
'@
function Q($c) {
  $p = New-Object IO.Pipes.NamedPipeClientStream('.', $pipe, [IO.Pipes.PipeDirection]::InOut)
  try { $p.Connect(3000); $w = New-Object IO.StreamWriter($p); $w.AutoFlush = $true; $w.WriteLine($c); (New-Object IO.StreamReader($p, [Text.Encoding]::UTF8)).ReadLine() }
  catch { $null } finally { $p.Dispose() }
}
$cols = 'ts,pid,private_mb,ws_mb,paged_mb,handles,threads,gdi,user,cpu_ms,children,frames,timer_frames,animations,system_events,fs_events,fs_hook_calls,hidden,presence,owner,tray,tray_dot,dpi,clock_state,clock_restarts,music_state,music_restarts,lyrics_requests,logs_kb'
if (-not (Test-Path $Out)) { $cols | Set-Content -Encoding ASCII $Out }
$prog = Join-Path $env:LOCALAPPDATA 'Programs\Shima\shima.exe'
$logs = Join-Path $env:LOCALAPPDATA 'Shima\logs'
$end = (Get-Date).AddHours($Hours)
while ((Get-Date) -lt $end -and -not (Test-Path $stop)) {
  $row = [ordered]@{ ts = (Get-Date).ToString('s') }
  $cim = Get-CimInstance Win32_Process -Filter "Name='shima.exe'" | Where-Object { $_.ExecutablePath -eq $prog } | Select-Object -First 1
  if ($cim) {
    $p = Get-Process -Id $cim.ProcessId -ErrorAction SilentlyContinue
    $row.pid = $cim.ProcessId
    $row.private_mb = [math]::Round($p.PrivateMemorySize64 / 1MB, 2); $row.ws_mb = [math]::Round($p.WorkingSet64 / 1MB, 2)
    $row.paged_mb = [math]::Round($p.PagedMemorySize64 / 1MB, 2); $row.handles = $p.HandleCount; $row.threads = $p.Threads.Count
    $row.gdi = [SoakGui]::GetGuiResources($p.Handle, 0); $row.user = [SoakGui]::GetGuiResources($p.Handle, 1)
    $row.cpu_ms = [math]::Round($p.TotalProcessorTime.TotalMilliseconds, 1)
    $row.children = @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$($cim.ProcessId)").Count
  }
  $st = (Q 'state'); if ($st) { $st = $st | ConvertFrom-Json }
  if ($st) {
    foreach ($k in 'frames_rendered_total','timer_frames','animations_started','system_events','fs_events','fs_hook_calls','hidden','presence','owner','tray','tray_dot','dpi','lyrics_requests') {
      $v = $st.$k; if ($v -is [array]) { $v = $v.Count } elseif ($v -is [psobject] -and $v -isnot [string]) { $v = ($v.PSObject.Properties | Measure-Object).Count }
      $name = @{ frames_rendered_total = 'frames'; animations_started = 'animations' }[$k]; if (-not $name) { $name = $k }
      $row[$name] = $v
    }
  }
  $pl = (Q 'plugins'); if ($pl) { foreach ($x in ($pl | ConvertFrom-Json)) { if ($x.id -in 'clock','music') { $row["$($x.id)_state"] = $x.state; $row["$($x.id)_restarts"] = $x.restarts } } }
  $row.logs_kb = [math]::Round(((Get-ChildItem $logs -Recurse -File -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum) / 1KB, 1)
  ($cols.Split(',') | ForEach-Object { $v = $row[$_]; if ($null -eq $v) { '' } else { ([string]$v) -replace ',', ';' } }) -join ',' | Add-Content -Encoding ASCII $Out
  Start-Sleep -Seconds ($EveryMin * 60)
}
