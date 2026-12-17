#!/usr/bin/env python3
"""focus_probe.py — prove that test launches do not take Raul's foreground (F5).

Runs launch trials on the PC and watches the foreground window through an independent sosa MCP
session (`enishi mcp windows-home/sosa`, `windows_list_windows.foreground` = GetForegroundWindow),
polled every ~0.1 s from launch until 3 s after the window appeared. Prints one JSON line per
trial (booleans and our own pid only; never titles of other windows) and stops every launched
process by exact PID.

Windows only lets a new process activate itself while the foreground lock is open (user input
idle > ForegroundLockTimeout, 200 s on RAUL-PC). With Raul active every method keeps the
foreground, so the meaningful run is `--min-idle-ms 205000`, which waits for that state.

Trials: E1-E4 egui (shima\\shima.exe), T1-T4 Tauri remote-dev debug exes deployed to
tauri-app\\f5-old (built without `focus:false`) and tauri-app\\f5-focus (with it).
Usage: focus_probe.py [--min-idle-ms 205000] [--only E1,E3]
"""

import argparse
import json
import os
import re
import subprocess
import time

MIN_IDLE, MAX_WAIT, ONLY = 0, 3600, None


class Sosa:
    def __init__(self):
        self.p = subprocess.Popen(
            ["enishi", "mcp", "windows-home/sosa"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            bufsize=1,
        )
        self.i = 0
        self.req(
            "initialize",
            {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "wnl-probe", "version": "0"},
            },
        )
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
        self.p.stdin.flush()

    def req(self, method, params):
        self.i += 1
        self.p.stdin.write(
            json.dumps({"jsonrpc": "2.0", "id": self.i, "method": method, "params": params}) + "\n"
        )
        self.p.stdin.flush()
        while True:
            m = json.loads(self.p.stdout.readline())
            if m.get("id") == self.i:
                return m

    def call(self, name, args):
        r = self.req("tools/call", {"name": name, "arguments": args})["result"]
        sc = r.get("structuredContent")
        if sc:
            return sc
        return json.loads(r["content"][0]["text"])

    def fg(self):
        d = self.call("windows_list_windows", {"limit": 1, "process": "__none__"})
        f = d["data"]["foreground"] or {}
        return f.get("hwnd"), f.get("process")

    def close(self):
        self.p.stdin.close()
        self.p.wait(5)


PC = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "tools", "pc.py")
ROOT = os.environ.get("WNL_PC_ROOT", r"C:\Users\raulr\Projects\wnl-dev")
EGUI = ROOT + r"\shima\shima.exe"
T_OLD = ROOT + r"\tauri-app\f5-old\tauri-app.exe"
T_NEW = ROOT + r"\tauri-app\f5-focus\tauri-app.exe"


def wmi(exe, show=None, env_override=None):
    si = ""
    props = []
    if show is not None:
        props.append(f"ShowWindow=[uint16]{show}")
    if env_override:
        props.append("EnvironmentVariables=[string[]]$envs")
    script = ""
    if env_override:
        script += (
            '$envs = @(Get-ChildItem env: | ForEach-Object { "$($_.Name)=$($_.Value)" }) + @(\''
            + env_override
            + "')\n"
        )
    if props:
        script += (
            "$si = New-CimInstance -ClassName Win32_ProcessStartup -ClientOnly -Property @{"
            + "; ".join(props)
            + "}\n"
        )
        si = "; ProcessStartupInformation=$si"
    cwd = exe.rsplit("\\", 1)[0]
    script += f"$r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{{CommandLine='\"{exe}\"'; CurrentDirectory='{cwd}'{si}}}\n\"PID=$($r.ProcessId)\""
    out = subprocess.run(
        ["enishi", "-d", "windows-home", "exec", "--timeout", "60", "--", script],
        capture_output=True,
        text=True,
    ).stdout
    return int(re.search(r"PID=(\d+)", out).group(1)), out


def pclaunch(exe_rel, *extra):
    out = subprocess.run(
        ["python3", PC, "launch", exe_rel, "--wait-window", "60", *extra], capture_output=True, text=True
    ).stdout
    m = re.search(r"pid=(\d+)", out)
    last = [ln for ln in out.splitlines() if ln.startswith("[pc] launch")][-1]
    return int(m.group(1)), re.sub(r"hwnd=\d+ ", "", last)


def wait_idle(s):
    t = time.time()
    while True:
        d = s.call("windows_list_windows", {"limit": 1, "process": "__none__"})["data"]
        if d["user_idle_ms"] >= MIN_IDLE or MIN_IDLE == 0:
            return d["user_idle_ms"]
        if time.time() - t > MAX_WAIT:
            return None
        time.sleep(5)


TRIALS = {
    "E1": ("egui", "WMI create, no startup info (pc.py before F5)", lambda: wmi(EGUI)),
    "E2": (
        "egui",
        "WMI SW_SHOWNOACTIVATE only, app opt-out off (WNL_NO_ACTIVATE=0)",
        lambda: wmi(EGUI, 4, "WNL_NO_ACTIVATE=0"),
    ),
    "E3": (
        "egui",
        "pc.py launch (F5 default: SW_SHOWNOACTIVATE + with_active(false))",
        lambda: pclaunch(r"shima\shima.exe"),
    ),
    "E4": ("egui", "pc.py launch --activate", lambda: pclaunch(r"shima\shima.exe", "--activate")),
    "T1": ("tauri", "WMI create, no startup info, exe without focus:false (before F5)", lambda: wmi(T_OLD)),
    "T2": ("tauri", "WMI SW_SHOWNOACTIVATE only, exe without focus:false", lambda: wmi(T_OLD, 4)),
    "T3": (
        "tauri",
        "pc.py launch (F5 default) + remote overlay focus:false",
        lambda: pclaunch(r"tauri-app\f5-focus\tauri-app.exe"),
    ),
    "T4": (
        "tauri",
        "pc.py launch --activate + focus:false",
        lambda: pclaunch(r"tauri-app\f5-focus\tauri-app.exe", "--activate"),
    ),
}


def main():
    global MIN_IDLE, MAX_WAIT, ONLY
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument(
        "--min-idle-ms",
        type=int,
        default=0,
        help="run each trial only when Raul's input idle >= this (205000 = foreground lock open)",
    )
    ap.add_argument("--max-wait", type=int, default=3600, help="seconds to wait for that idle state")
    ap.add_argument("--only", default=None, help="comma list of trials, e.g. E1,E3")
    a = ap.parse_args()
    MIN_IDLE, MAX_WAIT, ONLY = a.min_idle_ms, a.max_wait, a.only.split(",") if a.only else None
    run()


def run():
    s = Sosa()
    for key, (app, method, fn) in TRIALS.items():
        if ONLY and key not in ONLY:
            continue
        idle = wait_idle(s)
        if idle is None:
            print(json.dumps({"trial": key, "skipped": f"user not idle for {MAX_WAIT} s"}))
            continue
        fg0 = s.call("windows_list_windows", {"limit": 1, "process": "__none__"})["data"]["foreground"] or {}
        t0 = time.time()
        pid, info = fn()
        proc = "shima" if app == "egui" else "tauri-app"
        hwnd = None
        ours_fg = False
        fg_changed = False
        t_found = None
        while time.time() - t0 < 60:
            d = s.call("windows_list_windows", {"process": proc, "limit": 10})["data"]
            f = d["foreground"] or {}
            mine = [w for w in d["windows"] if w["pid"] == pid]
            if f.get("hwnd") != fg0.get("hwnd"):
                fg_changed = True
            if mine and f.get("hwnd") in [w["hwnd"] for w in mine]:
                ours_fg = True
            if mine and hwnd is None:
                hwnd = mine[0]["hwnd"]
                t_found = time.time()
            if t_found and time.time() - t_found > 3.0:
                break
            time.sleep(0.1)
        d = s.call("windows_list_windows", {"process": proc, "limit": 10})["data"]
        mine = [w for w in d["windows"] if w["pid"] == pid]
        res = {
            "trial": key,
            "app": app,
            "method": method,
            "user_idle_ms_at_launch": idle,
            "foreground_taken_by_app": ours_fg,
            "foreground_changed": fg_changed,
            "window_visible": bool(mine),
            "state": mine[0]["state"] if mine else None,
            "pc_py": info if isinstance(info, str) and info.startswith("[pc]") else None,
        }
        if key in ("E3",) and hwnd:
            snap = s.call("windows_ui_snapshot", {"window": {"hwnd": hwnd}})["data"]
            txt = snap.get("text") or snap.get("tree") or json.dumps(snap)
            ref = re.search(r'\[Button\] "\+".*?\[ref=(e\d+)\]', txt).group(1)
            act = s.call(
                "windows_ui_action",
                {
                    "snapshot_id": snap["snapshot_id"],
                    "ref": ref,
                    "element": "+ button of shima test app",
                    "action": "invoke",
                },
            )
            snap2 = s.call("windows_ui_snapshot", {"window": {"hwnd": hwnd}})["data"]
            txt2 = snap2.get("text") or snap2.get("tree") or json.dumps(snap2)
            fg2 = (
                s.call("windows_list_windows", {"limit": 1, "process": "__none__"})["data"]["foreground"]
                or {}
            ).get("hwnd")
            res["uia_invoke"] = {
                "status": act.get("status"),
                "foreground_changed_reported": (act.get("data") or {}).get("foreground_changed"),
                "count_after": re.search(r'"Count: (-?\d+)"', txt2).group(1)
                if re.search(r'"Count: (-?\d+)"', txt2)
                else None,
                "foreground_is_app_after": fg2 == hwnd,
            }
        print(json.dumps(res), flush=True)
        print(
            subprocess.run(["python3", PC, "stop", str(pid)], capture_output=True, text=True)
            .stdout.strip()
            .splitlines()[-1],
            flush=True,
        )
        time.sleep(1)
    s.close()


if __name__ == "__main__":
    main()
