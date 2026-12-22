<#
.SYNOPSIS
  Shima F3.5d check on the PC: --install / update / --uninstall into a THROWAWAY profile.

.DESCRIPTION
  Expects shima.exe and shima-settings.exe next to this script (pushed by `./dev.sh pc-install`).
  Everything goes under install-run\ next to it: SHIMA_INSTALL_ROOT = install-run (programs in
  Local\Programs\Shima, the shortcut in Roaming\...\Start Menu, the uninstall copy in Temp),
  SHIMA_INSTALL_REG = HKCU\Software\Shima-Test\install (Run and Uninstall values), and the
  islands' data in install-run\Local\Shima / Roaming\Shima (LOCALAPPDATA / APPDATA pointed there).
  The user's real Run value, Uninstall entry and Start-menu shortcut are only READ, before and
  after, to prove they are untouched. The installed island runs without SHIMA_DEV, like a real
  one. Steps:
    INSTALL     first install from this folder: files, Run (quoted + --autostart), shortcut
                (target), Installed-apps entry (all values), relaunched without focus
    SECOND      the installed exe started again: the running island opens shima-settings; with
                --autostart it just ends
    UPDATE      new bytes (a copy with 4 KiB appended: the antivirus holds it) installed over the
                running island while the installed shima-settings.exe is in use (a windowless CLI
                waiting on stdin): island quit and relaunched, the busy exe moved aside to .old
                (the "moved to .old" line of the output; whether the holder was still alive after
                the run and the folder listing are printed too), the user's "start with Windows:
                off" kept
    OLD_CLEANUP the .old is removed by the next start of the installed island
    ROLLBACK    an update that can't swap the settings exe in (opened without delete sharing):
                exit 1, the installed file unchanged, no .new left, the island it closed started
                again
    USAGE       a wrong install command line is reported (exit 2)
    FINISH_GUARD the uninstall copy's step refuses a folder that is not the install folder
    FINISH_TOKEN ... and the install folder without the token an uninstall left in its entry
                (and the old two-argument form): nothing removed, still registered
    UNINSTALL   the installed exe's own --uninstall (what Installed apps runs): island quit,
                registrations gone, files removed by its temp copy, user data kept
    TEMP_CLEANUP the next island start deletes that temp copy (its process ended), never a copy
                whose pid still runs nor another file
  Prints parseable lines; island on screen < 2 min.
#>
param(
  [string]$Exe = $(Join-Path $PSScriptRoot 'shima.exe')
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'pc_daily.ps1')
$daily = Suspend-DailyShima
$root = Split-Path $Exe
$run = Join-Path $root 'install-run'
$src2 = Join-Path $run 'src2'
$prog = Join-Path $run 'Local\Programs\Shima'
$inst = Join-Path $prog 'shima.exe'
$instSettings = Join-Path $prog 'shima-settings.exe'
$lnk = Join-Path $run 'Roaming\Microsoft\Windows\Start Menu\Programs\Shima.lnk'
$regRel = 'Software\Shima-Test\install'
$reg = "HKCU:\$regRel"
$realRun = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$realUninstall = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Shima'
$realLnk = Join-Path ([Environment]::GetFolderPath('Programs')) 'Shima.lnk'
foreach ($p in @($run)) { if (Test-Path $p) { Remove-Item $p -Recurse -Force } }
if (Test-Path $reg) { Remove-Item $reg -Recurse -Force }
Remove-Item Env:SHIMA_DATA_DIR, Env:SHIMA_DEV -ErrorAction SilentlyContinue
$env:SHIMA_INSTALL_ROOT = $run
$env:SHIMA_INSTALL_REG = $regRel
$env:LOCALAPPDATA = Join-Path $run 'Local'
$env:APPDATA = Join-Path $run 'Roaming'
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class ShimaInst {
  [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  public static uint FgPid() { uint p; GetWindowThreadProcessId(GetForegroundWindow(), out p); return p; }
}
'@

function St { $s = Send-ShimaPipe 'state' 500; if ($s) { $s | ConvertFrom-Json } }
function Until([scriptblock]$cond, [int]$ms = 10000, [int]$step = 100) {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($sw.ElapsedMilliseconds -lt $ms) { if (& $cond) { return $true }; Start-Sleep -Milliseconds $step }
  return $false
}
# Run an exe to its end (and every process that kept its stdout, like the uninstall copy): exit code + output.
function Run($file, $arguments, [int]$ms = 90000) {
  $psi = New-Object Diagnostics.ProcessStartInfo $file
  $psi.Arguments = $arguments; $psi.WorkingDirectory = (Split-Path $file); $psi.UseShellExecute = $false
  $psi.CreateNoWindow = $true; $psi.RedirectStandardOutput = $true; $psi.RedirectStandardInput = $true
  $psi.StandardOutputEncoding = [Text.Encoding]::UTF8
  $p = [Diagnostics.Process]::Start($psi); $p.StandardInput.Close(); $o = $p.StandardOutput.ReadToEndAsync()
  if (-not $p.WaitForExit($ms)) { taskkill /T /F /PID $p.Id | Out-Null; return [pscustomobject]@{ code = 'TIMEOUT'; out = '' } }
  [void]$o.Wait(15000)
  [pscustomobject]@{ code = $p.ExitCode; out = $o.Result }
}
function Val($key, $name) { (Get-ItemProperty -Path $key -Name $name -ErrorAction SilentlyContinue).$name }
function Real { "run=$([bool](Val $realRun 'Shima'))/uninstall=$(Test-Path $realUninstall)/lnk=$(Test-Path $realLnk)" }
function IslandPid { $s = St; if ($s) { $p = Get-Process -Id $s.pid -ErrorAction SilentlyContinue; if ($p -and $p.Path -eq $inst) { [int]$s.pid } } }
# Output lines as one, without the user-profile part of the paths.
function Flat($o) { (($o -split "`r?`n") | Where-Object { $_ }) -join ' / ' -replace [regex]::Escape($run), '<run>' }
$fgTaken = $false
function Fg { $id = IslandPid; if ($id -and [ShimaInst]::FgPid() -eq $id) { $script:fgTaken = $true } }

$realBefore = Real
# User data the install must never touch.
New-Item -ItemType Directory -Force (Join-Path $run 'Local\Shima'), (Join-Path $run 'Roaming\Shima') | Out-Null
Set-Content -Path (Join-Path $run 'Local\Shima\keep.txt') -Value 'local' -Encoding ASCII
Set-Content -Path (Join-Path $run 'Roaming\Shima\settings.json') -Value '{}' -Encoding ASCII
$holder = $null
$t0 = Get-Date
try {
  # First install, from this folder.
  $r = Run $Exe '--install --yes'
  $pid1 = IslandPid; Fg
  $runOk = (Val "$reg\Run" 'Shima') -eq "`"$inst`" --autostart"
  $u = "$reg\Uninstall\Shima"
  $entry = (Val $u 'DisplayName') -eq 'Shima' -and (Val $u 'UninstallString') -eq "`"$inst`" --uninstall" -and (Val $u 'QuietUninstallString') -eq "`"$inst`" --uninstall --yes" -and (Val $u 'DisplayIcon') -eq "$inst,0" -and (Val $u 'NoModify') -eq 1 -and (Val $u 'NoRepair') -eq 1 -and (Val $u 'EstimatedSize') -gt 0 -and (Val $u 'Publisher') -and -not ((Val $u 'Publisher') -match '[@<:]') -and (Val $u 'DisplayVersion') -and (Val $u 'InstallLocation') -eq $prog
  $target = if (Test-Path $lnk) { (New-Object -ComObject WScript.Shell).CreateShortcut($lnk).TargetPath } else { '' }
  $ready = if ($r.out -match '(?:lista en|ready in) (\d+) ms') { $Matches[1] } else { '' }
  $s1 = St
  "INSTALL exit=$($r.code) files=$((Test-Path $inst) -and (Test-Path $instSettings)) run_ok=$runOk entry_ok=$entry lnk_ok=$($target -eq $inst) island=$([bool]$pid1) ready_ms=$ready visible=$($s1.window_visible) hidden=$($s1.hidden) fs_reason=$($s1.fs_reason) locked=$($s1.locked) out=[$(Flat $r.out)]"

  # Started again by the user: the running island opens the settings; started by Run: nothing.
  $t1 = Get-Date
  $second = Start-Process -FilePath $inst -WorkingDirectory $prog -PassThru
  $win = $null
  [void](Until { $script:win = Get-Process -Name 'shima-settings' -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $instSettings -and $_.StartTime -ge $t1 } | Select-Object -First 1; [bool]$script:win } 20000)
  $secondExited = $second.WaitForExit(5000)
  if ($win) { Stop-Process -Id $win.Id -Force; [void]$win.WaitForExit(5000) }
  $t2 = Get-Date
  $auto = Start-Process -FilePath $inst -ArgumentList '--autostart' -WorkingDirectory $prog -PassThru
  $autoExited = $auto.WaitForExit(10000)
  Start-Sleep -Milliseconds 1500
  $autoSettings = @(Get-Process -Name 'shima-settings' -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $instSettings -and $_.StartTime -ge $t2 }).Count
  "SECOND settings_opened=$([bool]$win) second_exited=$secondExited autostart_exited=$autoExited autostart_settings=$autoSettings same_island=$((IslandPid) -eq $pid1)"

  # The user turned "start with Windows" off; then an update over the running island while the
  # installed settings exe is in use (a windowless CLI waiting on stdin keeps it mapped).
  Remove-ItemProperty -Path "$reg\Run" -Name 'Shima'
  New-Item -ItemType Directory -Force $src2 | Out-Null
  foreach ($f in 'shima.exe', 'shima-settings.exe') {
    $bytes = [IO.File]::ReadAllBytes((Join-Path $root $f)) + (New-Object byte[] 4096)
    [IO.File]::WriteAllBytes((Join-Path $src2 $f), $bytes)
  }
  $psi = New-Object Diagnostics.ProcessStartInfo $instSettings
  $psi.Arguments = "--data-dir `"$(Join-Path $run 'holder-data')`" --set-secret none key"
  $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true; $psi.RedirectStandardInput = $true; $psi.RedirectStandardOutput = $true
  $holder = [Diagnostics.Process]::Start($psi)
  # Alive and mapped (the antivirus may hold a first start a moment).
  [void](Until { $holder.Refresh(); -not $holder.HasExited -and $holder.Modules.Count -gt 3 } 15000 200)
  $holderAlive = -not $holder.HasExited
  $r = Run (Join-Path $src2 'shima.exe') '--install --yes'
  # What held the settings exe and what the update did with it, read before anything else can
  # change it (the relaunched island removes a released .old at its start).
  $holderExitedAfter = $holder.HasExited
  $asideFile = @(Get-ChildItem $prog -Filter 'shima-settings.exe*.old' -ErrorAction SilentlyContinue).Count -gt 0
  $files = (Get-ChildItem $prog -ErrorAction SilentlyContinue | ForEach-Object { $_.Name }) -join ','
  $asideLine = $r.out -match 'shima-settings\.exe (?:estaba en uso: movido a|was in use: moved to) shima-settings\.exe(?:\.\d+)?\.old'
  $pid2 = IslandPid; Fg
  $hash = { param($p) (Get-FileHash $p -Algorithm SHA256).Hash }
  $newBytes = ((& $hash $inst) -eq (& $hash (Join-Path $src2 'shima.exe'))) -and ((& $hash $instSettings) -eq (& $hash (Join-Path $src2 'shima-settings.exe')))
  $ready = if ($r.out -match '(?:lista en|ready in) (\d+) ms') { $Matches[1] } else { '' }
  "UPDATE exit=$($r.code) old_quit=$(-not (Get-Process -Id $pid1 -ErrorAction SilentlyContinue)) new_island=$($pid2 -and $pid2 -ne $pid1) ready_ms=$ready new_bytes=$newBytes holder_alive=$holderAlive holder_exited_after=$holderExitedAfter aside=$asideLine aside_file=$asideFile files=[$files] run_kept_off=$(-not (Val "$reg\Run" 'Shima')) out=[$(Flat $r.out)]"

  # The next start removes what the update moved aside (once nothing holds it).
  $holder.StandardInput.Close(); [void]$holder.WaitForExit(5000)
  [void](Send-ShimaPipe 'quit'); [void](Until { -not (IslandPid) } 10000)
  $p3 = Start-Process -FilePath $inst -WorkingDirectory $prog -PassThru
  [void](Until { (IslandPid) -eq $p3.Id } 20000)
  "OLD_CLEANUP holder_exited=$($holder.HasExited) island=$((IslandPid) -eq $p3.Id) old_gone=$(-not (Test-Path "$instSettings.old"))"

  # An update that can't swap a file in: the installed settings exe opened without delete sharing
  # (neither replaced nor renamed). The install fails, leaves the files as they were and starts
  # again the island it closed.
  $settingsHash = & $hash $instSettings
  $lock = [IO.File]::Open($instSettings, 'Open', 'Read', 'Read')
  try { $r = Run (Join-Path $src2 'shima.exe') '--install --yes' } finally { $lock.Dispose() }
  [void](Until { $id = IslandPid; $id -and $id -ne $p3.Id } 20000)
  $p4id = IslandPid
  "ROLLBACK exit=$($r.code) reopened=$($r.out -match '(?:vuelve a abrirse|was started again)') island=$($p4id -and $p4id -ne $p3.Id) settings_unchanged=$((& $hash $instSettings) -eq $settingsHash) no_new_left=$(-not (Test-Path "$instSettings.new")) out=[$(Flat $r.out)]"

  # Command-line mistakes are reported (on the console here; a message box without one).
  $r = Run $inst '--install --force'
  "USAGE exit=$($r.code) said=$($r.out -match '(?:uso|usage): shima')"

  # The uninstall copy only ever empties the install folder, and only for the uninstall that
  # left its token in the entry.
  $decoy = Join-Path $run 'decoy'
  New-Item -ItemType Directory -Force $decoy | Out-Null; Set-Content (Join-Path $decoy 'shima.exe') 'x' -Encoding ASCII
  $noToken = '0' * 32
  $r = Run $Exe "--uninstall-finish `"$decoy`" 4 $noToken"
  "FINISH_GUARD exit=$($r.code) decoy_kept=$(Test-Path (Join-Path $decoy 'shima.exe')) out=[$(Flat $r.out)]"
  $r = Run $Exe "--uninstall-finish `"$prog`" 4 $noToken"
  $r2 = Run $Exe "--uninstall-finish `"$prog`" 4"
  "FINISH_TOKEN exit=$($r.code) two_args_exit=$($r2.code) files_kept=$((Test-Path $inst) -and (Test-Path $instSettings)) entry_kept=$(Test-Path "$reg\Uninstall\Shima") out=[$(Flat $r.out)]"

  # Installed apps' uninstall: the installed exe itself, finished by its temp copy.
  $r = Run $inst '--uninstall --yes'
  $gone = Until { -not (Test-Path $prog) } 15000
  $left = if ($gone) { '' } else { (Get-ChildItem $prog -Force -ErrorAction SilentlyContinue | ForEach-Object { $_.Name }) -join ',' }
  $temp = @(Get-ChildItem (Join-Path $run 'Temp') -Filter 'shima-uninstall-*.exe' -ErrorAction SilentlyContinue).Count
  "UNINSTALL exit=$($r.code) island_quit=$(-not (Get-Process -Id $p4id -ErrorAction SilentlyContinue)) files_gone=$gone left=[$left] run_gone=$(-not (Val "$reg\Run" 'Shima')) entry_gone=$(-not (Test-Path "$reg\Uninstall\Shima")) lnk_gone=$(-not (Test-Path $lnk)) data_kept=$((Test-Path (Join-Path $run 'Local\Shima\keep.txt')) -and (Test-Path (Join-Path $run 'Roaming\Shima\settings.json'))) temp_copy=$temp out=[$(Flat $r.out)]"
  # The next island start removes uninstall copies whose process ended; a name whose pid still
  # runs (this script's) and any other file stay.
  $tempDir = Join-Path $run 'Temp'
  [void](Until { -not @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Where-Object { $_.ExecutablePath -like "$tempDir\*" }).Count } 10000 200)
  $stale = @(Get-ChildItem $tempDir -Filter 'shima-uninstall-*.exe' | ForEach-Object { $_.FullName })
  $live = Join-Path $tempDir "shima-uninstall-$PID.exe"; Set-Content $live 'x' -Encoding ASCII
  $other = Join-Path $tempDir 'shima-uninstall-notes.txt'; Set-Content $other 'x' -Encoding ASCII
  $p4 = Start-Process -FilePath $Exe -WorkingDirectory $root -PassThru
  $up4 = Until { $s = St; $s -and $s.pid -eq $p4.Id } 20000
  [void](Send-ShimaPipe 'quit'); $p4exit = $p4.WaitForExit(10000)
  "TEMP_CLEANUP stale=$($stale.Count) island=$up4 stale_gone=$(-not ($stale | Where-Object { Test-Path $_ })) live_kept=$(Test-Path $live) other_kept=$(Test-Path $other) exited=$p4exit"
  "REAL before=$realBefore after=$(Real) untouched=$($realBefore -eq (Real))"
  "FOREGROUND taken=$fgTaken"
} finally {
  if ($holder -and -not $holder.HasExited) { try { $holder.StandardInput.Close() } catch { }; if (-not $holder.WaitForExit(3000)) { $holder.Kill() } }
  $id = IslandPid
  if ($id) { [void](Send-ShimaPipe 'quit'); if (-not (Until { -not (Get-Process -Id $id -ErrorAction SilentlyContinue) } 8000)) { "KILLED pid=$id"; Stop-Process -Id $id -Force } }
  $leftover = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Where-Object { ($_.ExecutablePath -like "$run\*" -or $_.ExecutablePath -like "$root\shima*.exe") -and $_.ProcessId -ne $PID -and $_.CreationDate -ge $t0 })
  foreach ($c in $leftover) { "KILLED leftover pid=$($c.ProcessId)"; Stop-Process -Id $c.ProcessId -Force -ErrorAction SilentlyContinue }
  Start-Sleep -Milliseconds 300
  Remove-Item $run -Recurse -Force -ErrorAction SilentlyContinue
  Remove-Item $reg -Recurse -Force -ErrorAction SilentlyContinue
  $base = 'HKCU:\Software\Shima-Test'
  if ((Test-Path $base) -and -not (Get-ChildItem $base)) { Remove-Item $base -Force }
  "CLEANUP data_removed=$(-not (Test-Path $run)) test_key_removed=$(-not (Test-Path $reg))"
  Resume-DailyShima $daily
}
