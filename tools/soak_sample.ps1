<#
.SYNOPSIS
  Shima 24 h soak sampler. Read-only: every -EveryMin minutes it appends one CSV row with the
  resident island's resource counters, its pipe `state` numbers (diagnostic counters included),
  the island's 3 threads that used the most CPU since the last row (by their thread name: Shima's
  own names only, `other` for any other name, `unnamed` for pool threads; empty on the first row of
  each island process) and, for each id in -Plugins, the plugin's state and restarts from `plugins`
  plus its own process counters when it has a pid (built-ins run in the island and have none). No
  titles, no window names, nothing from other processes. Stops after -Hours or when the stop file
  exists. -Exe samples another shima.exe than the installed one (a dev copy; any file name). An
  existing -Out must have this sampler's header (the columns change between versions): it refuses
  to append to another one.
#>
param([double]$Hours = 24, [double]$EveryMin = 5, [string]$Out = $(Join-Path $PSScriptRoot 'soak.csv'), [string[]]$Plugins = @('clock', 'music'), [string]$Exe = '')
$ErrorActionPreference = 'Continue'
# `-File` hands a comma list over as one string.
$Plugins = @($Plugins -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
$stop = Join-Path $PSScriptRoot 'soak.stop'
$pipe = 'shima-control-' + (-join ([Security.Cryptography.SHA256]::Create().ComputeHash([Text.Encoding]::UTF8.GetBytes([Security.Principal.WindowsIdentity]::GetCurrent().User.Value)) | Select-Object -First 8 | ForEach-Object { $_.ToString('x2') }))
Add-Type @'
using System; using System.Runtime.InteropServices; using System.Text.RegularExpressions;
public static class SoakGui { [DllImport("user32.dll")] public static extern uint GetGuiResources(IntPtr h, uint flags); }
public static class SoakThreads {
  [DllImport("kernel32.dll")] static extern IntPtr OpenThread(uint access, bool inherit, uint id);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  [DllImport("kernel32.dll")] static extern bool GetThreadTimes(IntPtr h, out long created, out long exited, out long kernel, out long user);
  [DllImport("kernel32.dll")] static extern int GetThreadDescription(IntPtr h, out IntPtr desc);
  [DllImport("kernel32.dll")] static extern IntPtr LocalFree(IntPtr p);
  [DllImport("kernel32.dll")] static extern uint GetProcessIdOfThread(IntPtr h);
  const uint THREAD_QUERY_LIMITED_INFORMATION = 0x0800;
  // Shima's own thread names; any other (a DLL injected into the island) is reported as "other".
  static readonly Regex Own = new Regex(@"^(ui|shima-[a-z-]+|builtin-[a-z0-9-]+|plugin-[a-z-]+)$");
  // One "tid<TAB>name<TAB>created<TAB>cpu_100ns" per thread of `pid` (kernel + user time).
  public static string[] Sample(int pid) {
    var rows = new System.Collections.Generic.List<string>();
    using (var p = System.Diagnostics.Process.GetProcessById(pid)) {
      foreach (System.Diagnostics.ProcessThread t in p.Threads) {
        IntPtr h = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, false, (uint)t.Id);
        if (h == IntPtr.Zero) continue;
        try {
          // The thread may have exited since the snapshot and its id gone to another process.
          if (GetProcessIdOfThread(h) != (uint)pid) continue;
          long c, e, k, u; if (!GetThreadTimes(h, out c, out e, out k, out u)) continue;
          string name = null; IntPtr d;
          if (GetThreadDescription(h, out d) >= 0 && d != IntPtr.Zero) { name = Marshal.PtrToStringUni(d); LocalFree(d); }
          name = string.IsNullOrEmpty(name) ? "unnamed" : (Own.IsMatch(name) ? name : "other");
          rows.Add(t.Id + "\t" + name + "\t" + c + "\t" + (k + u));
        } finally { CloseHandle(h); }
      }
    }
    return rows.ToArray();
  }
}
'@
function Q($c) {
  $p = New-Object IO.Pipes.NamedPipeClientStream('.', $pipe, [IO.Pipes.PipeDirection]::InOut)
  try { $p.Connect(3000); $w = New-Object IO.StreamWriter($p); $w.AutoFlush = $true; $w.WriteLine($c); (New-Object IO.StreamReader($p, [Text.Encoding]::UTF8)).ReadLine() }
  catch { $null } finally { $p.Dispose() }
}
$col = @{}; foreach ($id in $Plugins) { $col[$id] = $id -replace '[^A-Za-z0-9]', '_' }
$pcols = ($Plugins | ForEach-Object { $c = $col[$_]; "${c}_state,${c}_restarts,${c}_pid,${c}_private_mb,${c}_cpu_ms,${c}_handles" }) -join ','
# The island's diagnostic counters (docs/development.md, "Diagnostic counters in state"), copied as they are.
$diag = 'smtc_events_media,smtc_events_playback,smtc_events_timeline,smtc_events_sessions,smtc_wakes,smtc_syncs,smtc_readings,smtc_sessions_created,smtc_sessions_live,art_reads,art_bytes,art_decodes,music_views,music_epochs,music_sessions,host_views_applied,host_views_coalesced,surface_timer_fires,composes,music_shown_app'
$cols = 'ts,pid,private_mb,ws_mb,paged_mb,handles,threads,gdi,user,cpu_ms,children,frames,timer_frames,animations,system_events,fs_events,fs_hook_calls,hidden,presence,owner,tray,tray_dot,dpi,lyrics_requests,' + $diag + ',top_threads,logs_kb,' + $pcols
# Rows under another sampler version's header would land in the wrong columns.
$head = if (Test-Path -LiteralPath $Out) { Get-Content -LiteralPath $Out -TotalCount 1 }
if ($null -eq $head) { $cols | Set-Content -Encoding ASCII -LiteralPath $Out }
elseif ($head -ne $cols) { throw "the header of $Out differs from this sampler's columns: use a new -Out" }
$prog = if ($Exe) { (Resolve-Path -LiteralPath $Exe -ErrorAction Stop).Path } else { Join-Path $env:LOCALAPPDATA 'Programs\Shima\shima.exe' }
$progName = [IO.Path]::GetFileName($prog) -replace "'", "\'"
# "pid/tid/creation time" -> CPU (100 ns) at the last row, for the per-thread deltas; reset when the island's pid changes.
$lastThreads = @{}; $lastPid = $null
$logs = Join-Path $env:LOCALAPPDATA 'Shima\logs'
$end = (Get-Date).AddHours($Hours)
while ((Get-Date) -lt $end -and -not (Test-Path $stop)) {
  $row = [ordered]@{ ts = (Get-Date).ToString('s') }
  $cim = Get-CimInstance Win32_Process -Filter "Name='$progName'" | Where-Object { $_.ExecutablePath -eq $prog } | Select-Object -First 1
  if ($cim) {
    $p = Get-Process -Id $cim.ProcessId -ErrorAction SilentlyContinue
    $row.pid = $cim.ProcessId
    $row.private_mb = [math]::Round($p.PrivateMemorySize64 / 1MB, 2); $row.ws_mb = [math]::Round($p.WorkingSet64 / 1MB, 2)
    $row.paged_mb = [math]::Round($p.PagedMemorySize64 / 1MB, 2); $row.handles = $p.HandleCount; $row.threads = $p.Threads.Count
    $row.gdi = [SoakGui]::GetGuiResources($p.Handle, 0); $row.user = [SoakGui]::GetGuiResources($p.Handle, 1)
    $row.cpu_ms = [math]::Round($p.TotalProcessorTime.TotalMilliseconds, 1)
    $row.children = @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$($cim.ProcessId)").Count
    # The first row of each island process has no previous row: its threads' whole lives are not "since the last row".
    $first = $cim.ProcessId -ne $lastPid
    if ($first) { $lastThreads = @{}; $lastPid = $cim.ProcessId }
    $now = @{}; $deltas = @()
    foreach ($line in [SoakThreads]::Sample($cim.ProcessId)) {
      $tid, $name, $born, $cpu = $line.Split("`t"); $cpu = [int64]$cpu
      $key = "$($cim.ProcessId)/$tid/$born"; $now[$key] = $cpu
      # A thread born since the last row used all its time in this interval.
      $prev = if ($lastThreads.ContainsKey($key)) { $lastThreads[$key] } else { 0 }
      $deltas += [pscustomobject]@{ name = $name; ms = ($cpu - $prev) / 10000 }
    }
    $lastThreads = $now
    # String expansion formats numbers with the invariant culture ('-f' would write "93,8" in es-ES).
    $row.top_threads = if ($first) { '' } else { ($deltas | Sort-Object ms -Descending | Select-Object -First 3 | ForEach-Object { "$($_.name)=$([math]::Round($_.ms, 1))" }) -join ';' }
  }
  $st = (Q 'state'); if ($st) { $st = $st | ConvertFrom-Json }
  if ($st) {
    foreach ($k in @('frames_rendered_total','timer_frames','animations_started','system_events','fs_events','fs_hook_calls','hidden','presence','owner','tray','tray_dot','dpi','lyrics_requests') + $diag.Split(',')) {
      $v = $st.$k; if ($v -is [array]) { $v = $v.Count } elseif ($v -is [psobject] -and $v -isnot [string]) { $v = ($v.PSObject.Properties | Measure-Object).Count }
      $name = @{ frames_rendered_total = 'frames'; animations_started = 'animations' }[$k]; if (-not $name) { $name = $k }
      $row[$name] = $v
    }
  }
  $pl = (Q 'plugins')
  if ($pl) {
    foreach ($x in ($pl | ConvertFrom-Json)) {
      if (-not $col.ContainsKey($x.id)) { continue }
      $c = $col[$x.id]; $row["${c}_state"] = $x.state; $row["${c}_restarts"] = $x.restarts; $row["${c}_pid"] = $x.pid
      $pp = if ($x.pid) { Get-Process -Id $x.pid -ErrorAction SilentlyContinue }
      if ($pp) {
        $row["${c}_private_mb"] = [math]::Round($pp.PrivateMemorySize64 / 1MB, 2); $row["${c}_handles"] = $pp.HandleCount
        $row["${c}_cpu_ms"] = [math]::Round($pp.TotalProcessorTime.TotalMilliseconds, 1)
      }
    }
  }
  $row.logs_kb = [math]::Round(((Get-ChildItem $logs -Recurse -File -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum) / 1KB, 1)
  ($cols.Split(',') | ForEach-Object { $v = $row[$_]; if ($null -eq $v) { '' } else { ([string]$v) -replace ',', ';' } }) -join ',' | Add-Content -Encoding ASCII $Out
  Start-Sleep -Seconds ($EveryMin * 60)
}
