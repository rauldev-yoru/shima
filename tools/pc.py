#!/usr/bin/env python3
"""pc — dev-loop helper: talk to Raul's Windows PC through enishi.

Commands (all print a final `[pc] ...` line with timings):
  pc.py exec  '<powershell>'                 run PowerShell on the PC, stream output
  pc.py push  <file|dir>... --to <subdir>    copy files into <PC_ROOT>\\\\<subdir> (one tar over enishi)
  pc.py fetch <subdir\\\\path> --out <dir> [--remove]
                                             copy a file/folder under PC_ROOT back (tar.exe over
                                             enishi); --remove deletes it on the PC afterwards
                                             (only <app>\\\\<folder> or deeper)
  pc.py run   <subdir>\\\\<exe> [args...]       run an exe in the PC's user session, wait, show output
  pc.py launch <subdir>\\\\<exe> [args...] [--replace] [--wait-window S] [--activate]
                                             start a GUI app detached from the exec session, visible
                                             on Raul's desktop WITHOUT taking the foreground;
                                             prints `PID=<n> HWND=<n>`
  pc.py relaunch <local exe> [files...] --to <subdir> [--capture x.png] [--activate] [--args ...]
                                             fast edit loop in 2 enishi round trips: push to a
                                             staging dir, then ONE PowerShell exec that stops the
                                             running copy (exact image path), swaps the files in,
                                             launches (no-activate), waits for the window and
                                             returns a PrintWindow PNG
  pc.py stop  <pid|subdir\\\\exe> [--force]     close (WM_CLOSE, then kill after 5 s) by exact PID or by
                                             exact image path under PC_ROOT; never by fuzzy filters
  pc.py capture <pid> | --hwnd N --out x.png  PrintWindow PNG of the app's main window -> local file
  pc.py ps                                   list processes whose image lives under PC_ROOT

PC_ROOT and PEER come from WNL_PC_ROOT / WNL_PEER (environment or the untracked `.pc.env` at the
repo root, `KEY=value` lines). Measured 2026-12-15 with PC_ROOT = %USERPROFILE%\\\\Projects\\\\wnl-dev:
a freshly pushed unsigned exe starts in ~30 ms there, but is held ~11 s by the antivirus on D:\\\\dev.
Builds never run on the PC: cross-compile on the server (cargo xwin) and push the artifact.

`launch` uses WMI `Win32_Process.Create`: the new process is a child of WmiPrvSE, so it is
outside enishi's exec job object (whatever its breakaway flags) and survives the exec. Measured
2026-12-15 on the dev PC: it lands in the interactive session (SessionId 1, same as the user) with a
visible top-level window. A plain `Start-Process` child also survived with enishi 0.1.x (the job
allows breakaway; the child reported IsProcessInJob=False), but that depends on enishi's job
flags, so WMI is the default. `stop` and `launch --replace` only match exact PIDs or the exact
full image path, and refuse paths outside PC_ROOT.

Focus safety (F5): `launch`/`relaunch` start the process with STARTUPINFO.wShowWindow =
SW_SHOWNOACTIVATE (`Win32_ProcessStartup.ShowWindow=4`) and report `foreground=kept|changed|TAKEN`
(GetForegroundWindow before/after; `TAKEN` = the new app owns the foreground). winit/tao ignore
the show flag, so the apps opt out of activation themselves (egui template: `with_active(false)`
when started with a no-activate show flag; Tauri remote-dev overlay: `"focus": false`).
`--activate` restores the old behaviour (SW_SHOWNORMAL).

The Win32 helper (EnumWindows / PrintWindow / GetForegroundWindow) is C# compiled once per source
version into <PC_ROOT>\\\\.wnl\\\\WnlWin-<sha>.dll and loaded from there afterwards (4 ms instead of
~0.3 s per exec). The very first load of a new DLL is held ~11 s by the antivirus (once).
"""
import argparse
import base64
import hashlib
import io
import ntpath
import os
import subprocess
import sys
import tarfile
import time

def _load_local_env():
    """Machine-specific values (peer name, PC root) stay out of the public repo: `.pc.env`."""
    f = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".pc.env")
    if os.path.exists(f):
        with open(f, encoding="utf-8") as fh:
            for line in fh:
                k, sep, v = line.strip().partition("=")
                if sep and not k.startswith("#"):
                    os.environ.setdefault(k.strip(), v.strip())


_load_local_env()
PEER = os.environ.get("WNL_PEER", "")
PC_ROOT = os.environ.get("WNL_PC_ROOT", "")
TAR = r"C:\Windows\System32\tar.exe"


def enishi(args, data=None, timeout=None, capture=False):
    """Run `enishi -d PEER exec ...`, retrying when the PC did not acknowledge the spawn."""
    cmd = ["enishi", "-d", PEER, "exec", *args]
    for attempt in range(5):
        r = subprocess.run(cmd, input=data, capture_output=True, timeout=timeout)
        if r.returncode == 255 and b"did not acknowledge" in r.stderr and attempt < 4:
            time.sleep(2)
            continue
        if not capture:
            sys.stdout.buffer.write(r.stdout)
            sys.stderr.buffer.write(r.stderr)
            sys.stdout.flush()
        return r
    return r


def win_join(*parts):
    return "\\".join(p.strip("\\") for p in parts if p)


def cmd_exec(a):
    t = time.time()
    r = enishi(["--timeout", str(a.timeout), "--", a.script], timeout=a.timeout + 30)
    print(f"[pc] exec exit={r.returncode} {time.time() - t:.2f}s")
    return r.returncode


def make_tar(paths, prefix):
    """Uncompressed tar of `paths`, every member under `prefix/` (tar.exe creates the dirs, so no
    separate mkdir round trip). Uncompressed is faster here: 13.7 MB raw 0.14 s vs gzip -6
    0.43 s + 0.09 s transfer (measured over the tailnet to the dev PC)."""
    buf = io.BytesIO()
    prefix = prefix.replace("\\", "/").strip("/")
    with tarfile.open(fileobj=buf, mode="w", format=tarfile.GNU_FORMAT) as tf:
        for p in paths:
            p = os.path.abspath(p)
            tf.add(p, arcname=f"{prefix}/{os.path.basename(p)}" if prefix else os.path.basename(p))
    return buf.getvalue()


def tar_to_pc(data):
    """Extract a tar stream relative to PC_ROOT (one raw enishi exec)."""
    return enishi(["--raw", "--cwd", PC_ROOT, "--", TAR, "-xf", "-"], data=data, timeout=300,
                  capture=True)


def cmd_push(a):
    dest = pc_path(a.to)
    t = time.time()
    data = make_tar(a.paths, a.to)
    r = tar_to_pc(data)
    sys.stdout.buffer.write(r.stdout)
    sys.stderr.buffer.write(r.stderr)
    print(f"[pc] push {len(data) / 1e6:.1f} MB -> {dest} exit={r.returncode} {time.time() - t:.2f}s")
    return r.returncode


def cmd_run(a):
    exe = pc_path(a.exe)
    cwd = exe.rsplit("\\", 1)[0]
    t = time.time()
    r = enishi(["--raw", "--timeout", str(a.timeout), "--cwd", cwd, "--", exe, *a.args],
               timeout=a.timeout + 30)
    print(f"[pc] run {a.exe} exit={r.returncode} {time.time() - t:.2f}s")
    return r.returncode


def ps_quote(s):
    """Single-quoted PowerShell literal."""
    return "'" + s.replace("'", "''") + "'"


def pc_path(rel):
    """Absolute, normalized PC path strictly under PC_ROOT (relative paths are joined to it).
    Windows resolves `.`/`..` and trims trailing dots/spaces of a segment before any API sees the
    path, so the check runs on the normalized form and refuses segments it would rewrite."""
    raw = rel if (len(rel) > 1 and rel[1] == ":") else win_join(PC_ROOT, rel)
    p, root = ntpath.normpath(raw.replace("/", "\\")), ntpath.normpath(PC_ROOT)
    inside = ntpath.normcase(p).startswith(ntpath.normcase(root) + "\\")
    segs = p[len(root) + 1:].split("\\") if inside else []
    if not inside or any(not s or s[-1] in ". " or any(c in ':*?"<>|' for c in s) for s in segs):
        sys.exit(f"[pc] refusing path (outside PC_ROOT or not normalized): {raw}")
    return p


def removable(p):
    """`fetch --remove` only deletes `<app>\\<folder>` or deeper, never an app dir or PC_ROOT."""
    return len(ntpath.relpath(p, ntpath.normpath(PC_ROOT)).split("\\")) >= 2


def ps_capture(script, timeout=120):
    r = enishi(["--timeout", str(timeout), "--", script], capture=True, timeout=timeout + 30)
    return r.returncode, r.stdout.decode("utf-8", "replace"), r.stderr.decode("utf-8", "replace")


# C# helper: finds the visible, titled top-level window of a PID (Process.MainWindowHandle can
# briefly point at a transient window while winit/eframe is starting), captures a window with
# PrintWindow(PW_RENDERFULLCONTENT) (also works for DX/Vulkan windows behind other windows) and
# reads the foreground window's owner PID (focus-safety check). Only P/Invoke: pwsh 7 builds
# the Bitmap itself (System.Drawing types are forwarded and fail to compile in Add-Type).
CS_WIN32 = r"""
using System; using System.Runtime.InteropServices;
namespace Wnl { public static class Win {
  delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] static extern int GetWindowTextLength(IntPtr h);
  [DllImport("user32.dll")] static extern IntPtr GetWindow(IntPtr h, uint cmd);
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint flags);
  [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  public static long FindMain(int pid) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p);
      if (p == (uint)pid && IsWindowVisible(h) && GetWindow(h, 4) == IntPtr.Zero && GetWindowTextLength(h) > 0) { found = h; return false; }
      return true; }, IntPtr.Zero);
    return found.ToInt64();
  }
  public static int[] Rect(long hwnd) { RECT r; GetWindowRect(new IntPtr(hwnd), out r); return new int[] { r.L, r.T, r.R - r.L, r.B - r.T }; }
  public static bool Print(long hwnd, IntPtr hdc) { return PrintWindow(new IntPtr(hwnd), hdc, 2); }
  public static long Foreground() { return GetForegroundWindow().ToInt64(); }
  public static int ForegroundPid() { uint p = 0; IntPtr h = GetForegroundWindow(); if (h != IntPtr.Zero) GetWindowThreadProcessId(h, out p); return (int)p; }
} }
"""
_CS_SHA = hashlib.sha256(CS_WIN32.encode()).hexdigest()[:12]

# Loads the helper: cached DLL (fast) -> compile it once into the cache -> in-memory fallback.
PS_WIN32 = r"""
if (-not ('Wnl.Win' -as [type])) {
  $wnlDll = __DLL__
  if (-not (Test-Path -LiteralPath $wnlDll)) {
    try {
      New-Item -ItemType Directory -Force (Split-Path $wnlDll) | Out-Null
      $wnlTmp = "$wnlDll.$PID.tmp"
      Add-Type -TypeDefinition @'
__CS__
'@ -OutputAssembly $wnlTmp -OutputType Library
      Move-Item -LiteralPath $wnlTmp -Destination $wnlDll -Force -ErrorAction SilentlyContinue
    } catch { }
  }
  if (Test-Path -LiteralPath $wnlDll) { Add-Type -LiteralPath $wnlDll }
  else { Add-Type -TypeDefinition @'
__CS__
'@ }
}
""".replace("__DLL__", ps_quote(win_join(PC_ROOT, ".wnl", f"WnlWin-{_CS_SHA}.dll"))).replace(
    "__CS__", CS_WIN32.strip())


# Stops every process whose image is exactly $exe (gracefully first). Sets $stopped.
# Get-Process by image name + exact Path match (Get-CimInstance Win32_Process costs ~0.5 s).
PS_STOP_BY_PATH = r"""
$stopped = @()
foreach ($proc in @(Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension($exe)) -ErrorAction SilentlyContinue)) {
  if ($proc.Path -eq $exe) { [void]$proc.CloseMainWindow(); $stopped += $proc }
}
foreach ($proc in $stopped) {
  if (-not $proc.WaitForExit(__GRACE__)) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue; [void]$proc.WaitForExit(3000) }
}
"""


# STARTUPINFO.wShowWindow passed to the new process (winuser.h). SW_SHOWNOACTIVATE shows the
# window at its normal size without activating it; apps built from our templates also read it
# (egui: `with_active(false)`), so test launches never take the user's foreground.
SW_SHOWNORMAL, SW_SHOWNOACTIVATE = 1, 4


def show_cmd(a):
    return SW_SHOWNORMAL if getattr(a, "activate", False) else SW_SHOWNOACTIVATE


def ps_launch(exe, args, show, wait_window):
    """PowerShell fragment: WMI-create `exe`, wait for its main window, check the foreground.
    Needs PS_WIN32 loaded. Emits `PID= HWND= SESSION= WINDOW_MS= FOREGROUND=`; sets $id/$hwnd."""
    cwd = exe.rsplit("\\", 1)[0]
    cmdline = '"' + exe + '"' + "".join(" " + (f'"{x}"' if " " in x else x) for x in args)
    return f"""
$fg0 = [Wnl.Win]::Foreground()
$sw = [Diagnostics.Stopwatch]::StartNew()
$si = New-CimInstance -ClassName Win32_ProcessStartup -ClientOnly -Property @{{ShowWindow=[uint16]{show}}}
$r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{{CommandLine={ps_quote(cmdline)}; CurrentDirectory={ps_quote(cwd)}; ProcessStartupInformation=$si}}
if ($r.ReturnValue -ne 0) {{ "ERROR=Win32_Process.Create returned $($r.ReturnValue)"; exit 3 }}
$id = [int]$r.ProcessId
$hwnd = 0; $session = -1
while ($sw.Elapsed.TotalSeconds -lt {wait_window}) {{
  $p = Get-Process -Id $id -ErrorAction SilentlyContinue
  if (-not $p) {{ "ERROR=process $id exited after $([int]$sw.Elapsed.TotalMilliseconds) ms"; exit 4 }}
  $session = $p.SessionId
  $hwnd = [Wnl.Win]::FindMain($id)
  if ($hwnd -ne 0) {{ break }}
  Start-Sleep -Milliseconds 25
}}
$wms = [int]$sw.Elapsed.TotalMilliseconds
function Get-WnlForeground {{
  if ([Wnl.Win]::ForegroundPid() -eq $id) {{ 'TAKEN' }} elseif ([Wnl.Win]::Foreground() -ne $fg0) {{ 'changed' }} else {{ 'kept' }}
}}
"PID=$id HWND=$hwnd SESSION=$session WINDOW_MS=$wms FOREGROUND=$(Get-WnlForeground)"
"""


PS_CAPTURE = r"""
Add-Type -AssemblyName System.Drawing
$csw = [Diagnostics.Stopwatch]::StartNew()
$r = [Wnl.Win]::Rect($hwnd)
$bmp = New-Object System.Drawing.Bitmap $r[2], $r[3]
$g = [System.Drawing.Graphics]::FromImage($bmp); $hdc = $g.GetHdc()
$ok = [Wnl.Win]::Print($hwnd, $hdc); $g.ReleaseHdc($hdc); $g.Dispose()
if (-not $ok) { "ERROR=PrintWindow failed"; exit 7 }
$ms = New-Object IO.MemoryStream
$bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png); $bmp.Dispose()
"SIZE=$($r[2])x$($r[3]) ORIGIN=$($r[0]),$($r[1]) HWND=$hwnd CAPTURE_MS=$($csw.ElapsedMilliseconds)"
'PNG=' + [Convert]::ToBase64String($ms.ToArray())
"""


def parse_kv(out):
    return dict(tok.split("=", 1) for line in out.splitlines() if not line.startswith("PNG=")
                for tok in line.split() if "=" in tok)


def save_png(out, path):
    png = next((ln[4:].strip() for ln in out.splitlines() if ln.startswith("PNG=")), None)
    if png:
        os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
        with open(path, "wb") as fh:
            fh.write(base64.b64decode(png))
    return png is not None


def cmd_launch(a):
    exe = pc_path(a.exe)
    replace = PS_STOP_BY_PATH.replace("__GRACE__", "3000") if a.replace else "$stopped=@()"
    script = f"""
$ErrorActionPreference = 'Stop'
$exe = {ps_quote(exe)}
if (-not (Test-Path -LiteralPath $exe)) {{ "ERROR=not found: $exe"; exit 2 }}
{replace}
"REPLACED=$(@($stopped | ForEach-Object {{ $_.Id }}) -join ',')"
{PS_WIN32}
{ps_launch(exe, a.args, show_cmd(a), a.wait_window)}
"""
    t = time.time()
    rc, out, err = ps_capture(script, timeout=a.wait_window + 60)
    sys.stdout.write(out)
    sys.stderr.write(err)
    kv = parse_kv(out)
    ok = rc == 0 and kv.get("HWND", "0") != "0"
    print(f"[pc] launch {a.exe} {'ok' if ok else 'FAIL'} pid={kv.get('PID', '?')} "
          f"hwnd={kv.get('HWND', '?')} session={kv.get('SESSION', '?')} "
          f"window_ms={kv.get('WINDOW_MS', '?')} foreground={kv.get('FOREGROUND', '?')} "
          f"replaced=[{kv.get('REPLACED', '')}] exit={rc} {time.time() - t:.2f}s")
    return 0 if ok else (rc or 1)


def cmd_relaunch(a):
    """push (staging) + stop + swap + launch + capture in two enishi round trips."""
    exe_name = os.path.basename(a.exe)
    subdir = a.to.strip("\\")
    exe = pc_path(win_join(subdir, exe_name))
    stage_rel = win_join(subdir, ".wnl-staging")
    stage = pc_path(stage_rel)
    t = time.time()
    data = make_tar([a.exe, *a.files], stage_rel)
    r = tar_to_pc(data)
    t_push = time.time() - t
    if r.returncode != 0:
        sys.stderr.buffer.write(r.stderr)
        print(f"[pc] relaunch {subdir}\\{exe_name} FAIL step=push exit={r.returncode} {time.time() - t:.2f}s")
        return r.returncode or 1
    names = [os.path.basename(os.path.abspath(p)) for p in [a.exe, *a.files]]
    capture = PS_CAPTURE if a.capture else ""
    script = f"""
$ErrorActionPreference = 'Stop'
$t0 = [Diagnostics.Stopwatch]::StartNew()
$exe = {ps_quote(exe)}
{PS_WIN32}
{PS_STOP_BY_PATH.replace("__GRACE__", "3000")}
"REPLACED=$(@($stopped | ForEach-Object {{ $_.Id }}) -join ',') STOP_MS=$($t0.ElapsedMilliseconds)"
foreach ($n in @({", ".join(ps_quote(n) for n in names)})) {{
  Move-Item -LiteralPath (Join-Path {ps_quote(stage)} $n) -Destination (Join-Path {ps_quote(exe.rsplit(chr(92), 1)[0])} $n) -Force
}}
{ps_launch(exe, a.args, show_cmd(a), a.wait_window)}
if ($hwnd -eq 0) {{ "ERROR=no visible window after {a.wait_window} s"; exit 6 }}
{capture}
"FOREGROUND_END=$(Get-WnlForeground) PS_MS=$($t0.ElapsedMilliseconds)"
"""
    t1 = time.time()
    rc, out, err = ps_capture(script, timeout=a.wait_window + 60)
    t_exec = time.time() - t1
    sys.stderr.write(err)
    for line in out.splitlines():
        if not line.startswith("PNG=") and line.strip():
            print(line.rstrip())
    kv = parse_kv(out)
    ok = rc == 0 and kv.get("HWND", "0") != "0"
    png_ok = save_png(out, a.capture) if a.capture else True
    ok = ok and png_ok
    fg = kv.get("FOREGROUND", "?")
    if kv.get("FOREGROUND_END", fg) == "TAKEN":
        fg = "TAKEN"
    print(f"[pc] relaunch {subdir}\\{exe_name} {'ok' if ok else 'FAIL'} pid={kv.get('PID', '?')} "
          f"hwnd={kv.get('HWND', '?')} window_ms={kv.get('WINDOW_MS', '?')} foreground={fg} "
          f"replaced=[{kv.get('REPLACED', '')}] size={kv.get('SIZE', '-')} "
          f"png={os.path.abspath(a.capture) if (a.capture and png_ok) else '-'} "
          f"push={len(data) / 1e6:.1f}MB/{t_push:.2f}s exec={t_exec:.2f}s stop_ms={kv.get('STOP_MS', '?')} "
          f"exit={rc} {time.time() - t:.2f}s")
    return 0 if ok else (rc or 1)


def cmd_fetch(a):
    """tar.exe on the PC streams `<path>` (relative to PC_ROOT) back; extracted into `--out`."""
    src = pc_path(a.path)
    if a.remove and not removable(src):
        sys.exit("[pc] --remove needs <app>\\<folder>")
    parent, name = src.rsplit("\\", 1)
    t = time.time()
    r = enishi(["--raw", "--timeout", "300", "--cwd", parent, "--", TAR, "-cf", "-", name], timeout=330,
               capture=True)
    if r.returncode != 0:
        sys.stderr.buffer.write(r.stderr)
        print(f"[pc] fetch {a.path} FAIL exit={r.returncode} {time.time() - t:.2f}s")
        return r.returncode
    os.makedirs(a.out, exist_ok=True)
    with tarfile.open(fileobj=io.BytesIO(r.stdout)) as tf:
        tf.extractall(a.out, filter="data")
    removed = ""
    if a.remove:
        rc, _, err = ps_capture(f"Remove-Item -LiteralPath {ps_quote(src)} -Recurse -Force")
        sys.stderr.write(err)
        removed = f" removed={'yes' if rc == 0 else 'FAIL'}"
    print(f"[pc] fetch {a.path} -> {os.path.join(os.path.abspath(a.out), name)} "
          f"{len(r.stdout) / 1e6:.1f} MB{removed} exit=0 {time.time() - t:.2f}s")
    return 0


def cmd_stop(a):
    grace = "0" if a.force else "5000"
    if a.target.isdigit():
        script = f"""
$proc = Get-Process -Id {int(a.target)} -ErrorAction SilentlyContinue
if (-not $proc) {{ "STOPPED= (no such pid)"; exit 0 }}
$img = $proc.Path
if (-not $img -or -not $img.ToLower().StartsWith({ps_quote(PC_ROOT.lower() + chr(92))})) {{
  "ERROR=pid {int(a.target)} is $img, not under PC_ROOT; refusing"; exit 5 }}
[void]$proc.CloseMainWindow()
if (-not $proc.WaitForExit({grace})) {{ Stop-Process -Id $proc.Id -Force }}
"STOPPED=$($proc.Id)"
"""
    else:
        script = (f"$exe = {ps_quote(pc_path(a.target))}\n"
                  + PS_STOP_BY_PATH.replace("__GRACE__", grace)
                  + "\n\"STOPPED=$(@($stopped | ForEach-Object { $_.Id }) -join ',')\"\n")
    t = time.time()
    rc, out, err = ps_capture(script)
    sys.stdout.write(out)
    sys.stderr.write(err)
    stopped = next((ln.split("=", 1)[1].strip() for ln in out.splitlines() if ln.startswith("STOPPED=")), "?")
    print(f"[pc] stop {a.target} stopped=[{stopped}] exit={rc} {time.time() - t:.2f}s")
    return rc


def cmd_capture(a):
    """PrintWindow capture of the main window of <pid> (or of `--hwnd`), saved locally as PNG."""
    target = f"$hwnd = [int64]{int(a.hwnd)}" if a.hwnd else f"$hwnd = [Wnl.Win]::FindMain({int(a.pid)})"
    script = f"""
$ErrorActionPreference = 'Stop'
{PS_WIN32}
{target}
if ($hwnd -eq 0) {{ "ERROR=no visible window"; exit 6 }}
{PS_CAPTURE}
"""
    t = time.time()
    rc, out, err = ps_capture(script)
    sys.stderr.write(err)
    info = " ".join(ln.strip() for ln in out.splitlines() if not ln.startswith("PNG=") and ln.strip())
    png = save_png(out, a.out)
    ok = rc == 0 and png
    print(f"[pc] capture {'ok' if ok else 'FAIL'} {info} out={os.path.abspath(a.out) if png else '-'} "
          f"exit={rc} {time.time() - t:.2f}s")
    return 0 if ok else (rc or 1)


def cmd_ps(a):
    script = f"""
$root = {ps_quote(PC_ROOT.lower() + chr(92))}
Get-CimInstance Win32_Process | Where-Object {{ $_.ExecutablePath -and $_.ExecutablePath.ToLower().StartsWith($root) }} |
  ForEach-Object {{ $p = Get-Process -Id $_.ProcessId -ErrorAction SilentlyContinue
    "PID=$($_.ProcessId) SESSION=$($_.SessionId) HWND=$([int64]$p.MainWindowHandle) TITLE=$($p.MainWindowTitle) PATH=$($_.ExecutablePath)" }}
"""
    t = time.time()
    rc, out, err = ps_capture(script)
    sys.stdout.write(out)
    sys.stderr.write(err)
    n = sum(1 for ln in out.splitlines() if ln.startswith("PID="))
    print(f"[pc] ps {n} process(es) under {PC_ROOT} exit={rc} {time.time() - t:.2f}s")
    return rc


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    e = sub.add_parser("exec")
    e.add_argument("script")
    e.add_argument("--timeout", type=int, default=300)
    e.set_defaults(fn=cmd_exec)
    s = sub.add_parser("push")
    s.add_argument("paths", nargs="+")
    s.add_argument("--to", required=True, help="subdir under PC_ROOT")
    s.set_defaults(fn=cmd_push)
    f = sub.add_parser("fetch", help="copy a file or folder under PC_ROOT back to the server")
    f.add_argument("path", help="path relative to PC_ROOT, e.g. shima\\selftest")
    f.add_argument("--out", required=True, help="local dir to extract into")
    f.add_argument("--remove", action="store_true", help="delete it on the PC after fetching")
    f.set_defaults(fn=cmd_fetch)
    r = sub.add_parser("run")
    r.add_argument("exe", help="path relative to PC_ROOT, e.g. cli-native\\wnl-cli.exe")
    r.add_argument("args", nargs=argparse.REMAINDER)
    r.add_argument("--timeout", type=int, default=120)
    r.set_defaults(fn=cmd_run)
    activate_help = "let the window take the foreground (default: SW_SHOWNOACTIVATE, focus-safe)"
    la = sub.add_parser("launch", help="start a GUI app detached (WMI), print PID/HWND")
    la.add_argument("exe", help="path relative to PC_ROOT, e.g. gui-egui\\wnl-gui.exe")
    la.add_argument("args", nargs="*")
    la.add_argument("--replace", action="store_true", help="first stop processes with this exact image path")
    la.add_argument("--wait-window", type=int, default=20, help="seconds to wait for a main window")
    la.add_argument("--activate", action="store_true", help=activate_help)
    la.set_defaults(fn=cmd_launch)
    rl = sub.add_parser("relaunch", help="push + stop + swap + launch (+ capture) in 2 round trips")
    rl.add_argument("exe", help="LOCAL exe to deploy as <PC_ROOT>\\<to>\\<basename>")
    rl.add_argument("files", nargs="*", help="extra local files deployed next to the exe")
    rl.add_argument("--to", required=True, help="subdir under PC_ROOT")
    rl.add_argument("--capture", default=None, help="save a PrintWindow PNG of the new window here")
    rl.add_argument("--wait-window", type=int, default=20, help="seconds to wait for a main window")
    rl.add_argument("--activate", action="store_true", help=activate_help)
    rl.add_argument("--args", dest="args", nargs=argparse.REMAINDER, default=[],
                    help="arguments for the app (must be last)")
    rl.set_defaults(fn=cmd_relaunch)
    st = sub.add_parser("stop", help="close by exact PID or exact image path under PC_ROOT")
    st.add_argument("target")
    st.add_argument("--force", action="store_true", help="kill without WM_CLOSE grace period")
    st.set_defaults(fn=cmd_stop)
    ca = sub.add_parser("capture", help="PrintWindow PNG of a PID's main window, saved locally")
    ca.add_argument("pid", nargs="?", default=0)
    ca.add_argument("--hwnd", type=int, default=0)
    ca.add_argument("--out", required=True, help="local PNG path")
    ca.set_defaults(fn=cmd_capture)
    pp = sub.add_parser("ps", help="list processes running from PC_ROOT")
    pp.set_defaults(fn=cmd_ps)
    a = p.parse_args()
    if not PEER or not PC_ROOT:
        sys.exit("[pc] set WNL_PEER and WNL_PC_ROOT (environment or .pc.env at the repo root)")
    sys.exit(a.fn(a))


if __name__ == "__main__":
    main()
