<#
.SYNOPSIS
  Shima F3.5c check on the PC: the tray icon, driven only through the dev pipe's `tray`.

.DESCRIPTION
  Expects shima.exe and shima-settings.exe next to this script (pushed by `./dev.sh pc-tray`).
  Starts the island with SHIMA_DEV=1, a throwaway SHIMA_DATA_DIR (music off) and a TEST install
  (SHIMA_INSTALL_ROOT / SHIMA_INSTALL_REG = HKCU\Software\Shima-Test\tray): "Iniciar con
  Windows" writes only under that key, never the user's Run key (read before and after to prove
  it). Never clicks: every menu entry runs through `tray <entry>`, the same function the menu
  calls; the menu itself (it takes the foreground) is never opened. Explorer is never restarted:
  `sim taskbar-created` posts the registered message to the icon's own window. Windows' own view
  of the icon comes from Shell_NotifyIconGetRect by the icon's GUID.
  Prints parseable lines (STARTED, ADDED, MENU, HIDE, CRIT_DOT, SHOW, AUTOSTART, TASKBAR,
  SETTINGS, IDLE, QUIT, FOREGROUND, CLEANUP). Island on screen < 1 min.
#>
param(
  [string]$Exe = $(Join-Path $PSScriptRoot 'shima.exe')
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'pc_daily.ps1')
$daily = Suspend-DailyShima
$root = Split-Path $Exe
$settings = Join-Path $root 'shima-settings.exe'
$data = Join-Path $root 'tray-run'
$regRel = 'Software\Shima-Test\tray'
$regTest = "HKCU:\$regRel"
$realRun = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
if (Test-Path $data) { Remove-Item $data -Recurse -Force }
if (Test-Path $regTest) { Remove-Item $regTest -Recurse -Force }
$env:SHIMA_DATA_DIR = $data
$env:SHIMA_DEV = '1'
$env:SHIMA_INSTALL_ROOT = Join-Path $data 'install'
$env:SHIMA_INSTALL_REG = $regRel
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class ShimaTray {
  [StructLayout(LayoutKind.Sequential)] public struct NII { public uint cbSize; public IntPtr hWnd; public uint uID; public Guid guidItem; }
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int l, t, r, b; }
  [DllImport("shell32.dll")] static extern int Shell_NotifyIconGetRect(ref NII id, out RECT r);
  [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  // HRESULT of Windows' lookup of the icon by GUID (0 = Explorer has it).
  public static int IconHr(Guid g) { var n = new NII(); n.cbSize = (uint)Marshal.SizeOf(n); n.guidItem = g; RECT r; return Shell_NotifyIconGetRect(ref n, out r); }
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
function Hr($h) { '0x{0:X8}' -f $h }
# The menu as one string: entries joined by |, a check mark as :on, greyed as :off, a separator as -.
function Menu { (((Q 'tray menu') | ConvertFrom-Json).items | ForEach-Object { if ($_.separator) { '-' } else { "$($_.label)$(if ($_.checked) { ':on' })$(if (-not $_.enabled) { ':off' })" } }) -join '|' }
function Tray($c) { ((Q "tray $c") | ConvertFrom-Json).effect }
function RunValue($key) { (Get-ItemProperty -Path $key -Name 'Shima' -ErrorAction SilentlyContinue).Shima }
$fgTaken = $false
function Fg { if ([ShimaTray]::FgPid() -eq $proc.Id) { $script:fgTaken = $true } }

New-Item -ItemType Directory -Force (Join-Path $data 'Local') | Out-Null
$prep = Run $settings '--disable music'
if (-not "$prep".StartsWith('OK')) { "PREPARE_FAILED $prep"; Resume-DailyShima $daily; exit 1 }
$realBefore = RunValue $realRun

$proc = Start-Process -FilePath $Exe -WorkingDirectory $root -PassThru
$started = $proc.StartTime
$ours = $false
$guid = $null
try {
  $sw = [Diagnostics.Stopwatch]::StartNew(); $up = $false
  while (-not $up -and $sw.ElapsedMilliseconds -lt 30000) { try { [void](Q 'ping'); $up = $true } catch { Start-Sleep -Milliseconds 100 } }
  if (-not $up) { "NO_PIPE exited=$($proc.HasExited)"; exit 1 }
  $ours = ((St).pid -eq $proc.Id)
  if (-not $ours) { 'PIPE_NOT_OURS'; exit 1 }
  "STARTED pid=$($proc.Id) pipe_ms=$($sw.ElapsedMilliseconds)"
  [void](Until { (St).tray -eq 'added' -and -not (St).animating } 10000)

  $s = St; $guid = [Guid]$s.tray_guid; Fg
  "ADDED tray=$($s.tray) adds=$($s.tray_adds) dot=$($s.tray_dot) guid_set=$([bool]$s.tray_guid) windows=$(Hr ([ShimaTray]::IconHr($guid)))"
  "MENU items=[$(Menu)]"

  # "Ocultar isla": hidden by the user, nothing drawn while so; the menu offers "Mostrar isla".
  $f0 = (St).frames_rendered_total
  $eff = Tray 'hide'
  [void](Until { (St).hidden -eq 'user' } 3000 20)
  Start-Sleep -Seconds 3
  $s = St; Fg
  "HIDE effect=$eff hidden=$($s.hidden) visible=$($s.window_visible) frames_3s=$($s.frames_rendered_total - $f0) timer_due=$($s.timer_due_ms) menu=[$(Menu)]"

  # A crit while hidden waits, and the icon gets its dot.
  [void](Q 'raise crit traydemo')
  [void](Until { (St).tray_dot } 3000 20)
  $s = St
  "CRIT_DOT dot=$($s.tray_dot) crit_waiting=$($s.crit_waiting) banner=$($s.banner) windows=$(Hr ([ShimaTray]::IconHr($guid)))"

  # "Mostrar isla": back, topmost, the crit on the banner, the dot gone.
  $eff = Tray 'show'
  [void](Until { -not (St).hidden -and (St).banner -eq '@dev/traydemo' } 3000 20)
  $s = St; Fg
  "SHOW effect=$eff hidden=$($s.hidden) visible=$($s.window_visible) topmost=$($s.topmost) banner=$($s.banner) dot=$($s.tray_dot)"
  [void](Until { $g = (St).guard_until_ms; -not (St).animating -and (-not $g -or $g -lt [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()) } 3000)
  [void](Q 'hover on'); [void](Until { (St).hovering -and -not (St).animating } 3000)
  [void](Until { $g = (St).guard_until_ms; -not $g -or $g -lt [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds() } 3000)
  [void](Q 'invoke banner:dismiss'); [void](Q 'hover off')
  [void](Until { -not (St).banner -and -not (St).hovering -and -not (St).animating } 3000)

  # "Iniciar con Windows" always starts the INSTALLED exe: refused (and greyed) without an
  # install, then on and off again with one (a copy of this exe at the test install's place).
  # The test key only; the user's Run value untouched.
  $before = RunValue "$regTest\Run"
  $none = Tray 'autostart'; $noneValue = RunValue "$regTest\Run"
  $installed = Join-Path $env:SHIMA_INSTALL_ROOT 'Local\Programs\Shima\shima.exe'
  New-Item -ItemType Directory -Force (Split-Path $installed) | Out-Null
  Copy-Item $Exe $installed
  $menuInstalled = Menu
  $on = Tray 'autostart'; $value = RunValue "$regTest\Run"; $menuOn = Menu
  $off = Tray 'autostart'; $after = RunValue "$regTest\Run"
  $quoted = "`"$installed`" --autostart"
  "AUTOSTART before=$([bool]$before) no_install=[$($none -replace ':.*', '')] no_value=$(-not $noneValue) enabled_installed=$($menuInstalled -match 'Windows\|') on=[$on] value_installed=$($value -eq $quoted) checked=$($menuOn -match 'Windows:on') off=[$off] gone=$(-not $after) real_untouched=$((RunValue $realRun) -eq $realBefore)"

  # Explorer restarted (simulated): the icon is added again, same GUID.
  $a0 = (St).tray_adds
  [void](Q 'sim taskbar-created')
  [void](Until { (St).tray_adds -gt $a0 } 3000 20)
  $s = St
  "TASKBAR adds=$a0->$($s.tray_adds) tray=$($s.tray) same_guid=$($s.tray_guid -eq $guid.ToString().ToUpper()) windows=$(Hr ([ShimaTray]::IconHr($guid)))"

  # A click on the icon / "Abrir ajustes": one shima-settings from this folder.
  $t0 = Get-Date
  $eff = Tray 'settings'
  $win = $null
  [void](Until { $script:win = Get-Process -Name 'shima-settings' -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $settings -and $_.StartTime -ge $t0 } | Select-Object -First 1; [bool]$script:win } 15000)
  Fg
  "SETTINGS effect=$eff started=$([bool]$win)"
  if ($win) { Stop-Process -Id $win.Id -Force; [void]$win.WaitForExit(5000) }

  # Idle with the icon: no frame, (next to) no CPU.
  [void](Until { -not (St).animating } 3000)
  $s0 = St; $proc.Refresh(); $c0 = $proc.TotalProcessorTime.TotalMilliseconds
  Start-Sleep -Seconds 10
  $proc.Refresh(); $c1 = $proc.TotalProcessorTime.TotalMilliseconds; $s1 = St; Fg
  "IDLE secs=10 frames=$($s1.frames_rendered_total - $s0.frames_rendered_total) cpu_ms=$([math]::Round($c1 - $c0, 1)) mode=$($s1.mode)"

  # "Salir": the island ends and Windows no longer has the icon (no ghost).
  $eff = Tray 'quit'
  $exited = $proc.WaitForExit(8000)
  Start-Sleep -Milliseconds 300
  "QUIT effect=$eff exited=$exited windows_after=$(Hr ([ShimaTray]::IconHr($guid)))"
  "FOREGROUND taken=$fgTaken"
} finally {
  if (-not $proc.HasExited) {
    if ($ours) { try { [void](Q 'quit') } catch { } }
    if (-not $proc.WaitForExit(8000)) { "KILLED pid=$($proc.Id)"; $proc.Kill() }
  }
  $leftover = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Where-Object { $_.ExecutablePath -like "$root\*" -and $_.ProcessId -ne $PID -and $_.CreationDate -ge $started })
  foreach ($c in $leftover) { "KILLED child pid=$($c.ProcessId)"; Stop-Process -Id $c.ProcessId -Force -ErrorAction SilentlyContinue }
  Remove-Item $data -Recurse -Force -ErrorAction SilentlyContinue
  Remove-Item $regTest -Recurse -Force -ErrorAction SilentlyContinue
  $base = 'HKCU:\Software\Shima-Test'
  if ((Test-Path $base) -and -not (Get-ChildItem $base)) { Remove-Item $base -Force }
  "CLEANUP data_removed=$(-not (Test-Path $data)) test_key_removed=$(-not (Test-Path $regTest))"
  Resume-DailyShima $daily
}
