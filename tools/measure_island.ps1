$ErrorActionPreference = 'Stop'
$exe = 'C:\Users\raulr\Projects\wnl-dev\shima\shima.exe'
$proc = Get-Process | Where-Object { $_.Path -eq $exe } | Select-Object -First 1
if (-not $proc) { 'NO_PROCESS'; exit 1 }
$shimaPid = $proc.Id
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class ShimaProbe {
  [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X; public int Y; }
  [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(POINT p);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  public static uint PidAt(int x, int y) { var p = new POINT(); p.X = x; p.Y = y; uint pid; GetWindowThreadProcessId(WindowFromPoint(p), out pid); return pid; }
  public static uint FgPid() { uint pid; GetWindowThreadProcessId(GetForegroundWindow(), out pid); return pid; }
}
'@
function Q($c) {
  $p = New-Object IO.Pipes.NamedPipeClientStream('.', 'shima-debug', [IO.Pipes.PipeDirection]::InOut)
  $p.Connect(3000); $w = New-Object IO.StreamWriter($p); $w.AutoFlush = $true; $w.WriteLine($c)
  $r = New-Object IO.StreamReader($p); $x = $r.ReadLine(); $p.Dispose(); $x
}
function S($tag) {
  $p = Get-Process -Id $shimaPid
  [pscustomobject]@{ tag = $tag; t = (Get-Date).ToString('HH:mm:ss.fff'); cpu_ms = [math]::Round($p.TotalProcessorTime.TotalMilliseconds, 1);
    private_mb = [math]::Round($p.PrivateMemorySize64 / 1MB, 2); ws_mb = [math]::Round($p.WorkingSet64 / 1MB, 2);
    handles = $p.HandleCount; threads = $p.Threads.Count; state = (Q 'state') } | ConvertTo-Json -Compress
}
function Cap($tag) {
  $st = (Q 'state') | ConvertFrom-Json
  $r = $st.shape_rect; $cw = [int]($r.right - $r.left); $ch = [int]($r.bottom - $r.top)
  $bmp = [Drawing.Bitmap]::new($cw, $ch)
  $g = [Drawing.Graphics]::FromImage($bmp); $g.CopyFromScreen([int]$r.left, [int]$r.top, 0, 0, [Drawing.Size]::new($cw, $ch)); $g.Dispose()
  $ms = New-Object IO.MemoryStream; $bmp.Save($ms, [Drawing.Imaging.ImageFormat]::Png); $bmp.Dispose()
  "CAP|$tag|$($st.mode)|$($r.left),$($r.top),$($r.right),$($r.bottom)|" + [Convert]::ToBase64String($ms.ToArray())
}
$fg0 = [ShimaProbe]::FgPid()
$age = ((Get-Date) - $proc.StartTime).TotalSeconds
"AGE_S=$([math]::Round($age,1))"
if ($age -lt 10) { Start-Sleep -Milliseconds ([int]((10 - $age) * 1000)) }
if (-not $env:SHIMA_SKIP_IDLE) {
  "SAMPLE " + (S 'idle_start')
  Start-Sleep -Seconds 60
  "SAMPLE " + (S 'idle_end_60s')
}
# click-through probe (read-only WindowFromPoint, no input): inside window rect but outside the
# shape vs. shape centre
$st = (Q 'state') | ConvertFrom-Json
$wr = $st.window_rect; $sr = $st.shape_rect
$outside = [ShimaProbe]::PidAt($wr.left + 5, $wr.bottom - 5)
$inside = [ShimaProbe]::PidAt([int](($sr.left + $sr.right) / 2), [int](($sr.top + $sr.bottom) / 2))
"HITTEST outside_is_shima=$($outside -eq $shimaPid) inside_is_shima=$($inside -eq $shimaPid)"
Cap 'collapsed'
foreach ($cmd in 'expand', 'alert', 'collapse') {
  $a = S "before_$cmd"
  "SAMPLE " + $a
  "CMD " + (Q $cmd)
  Start-Sleep -Milliseconds 1500
  "SAMPLE " + (S "after_$cmd")
  if ($cmd -eq 'expand') {
    $st = (Q 'state') | ConvertFrom-Json; $wr = $st.window_rect; $sr = $st.shape_rect
    $inside2 = [ShimaProbe]::PidAt($sr.left + 40, $sr.bottom - 20)
    "HITTEST expanded_lower_left_is_shima=$($inside2 -eq $shimaPid)"
  }
  Cap $cmd
}
Start-Sleep -Seconds 10
"SAMPLE " + (S 'idle_after_anim_10s')
$fg1 = [ShimaProbe]::FgPid()
"FOREGROUND shima_ever_foreground=$(($fg0 -eq $shimaPid) -or ($fg1 -eq $shimaPid))"
"REFRESH_HZ " + ((Get-CimInstance Win32_VideoController | ForEach-Object { $_.CurrentRefreshRate }) -join ',')
$sw = [Diagnostics.Stopwatch]::StartNew()
"CMD " + (Q 'quit')
while ((Get-Process -Id $shimaPid -ErrorAction SilentlyContinue) -and $sw.ElapsedMilliseconds -lt 10000) { Start-Sleep -Milliseconds 20 }
"QUIT exit_ms=$($sw.ElapsedMilliseconds) still_running=$([bool](Get-Process -Id $shimaPid -ErrorAction SilentlyContinue))"
