# shima (島)

Native notch / Dynamic Island for Windows 11. Rust, no webview. License: MIT OR Apache-2.0.

> **Status: early spike (F0).** Not usable yet. It shows the status of the author's own agents
> and homelab (read-only) and mirrors Windows notifications; design and progress live outside
> this repo for now.

## F0 spike (V1 + V5)

| Mode | What |
|---|---|
| `shima.exe` | Resident island: topmost `WS_EX_NOACTIVATE \| WS_EX_TOOLWINDOW` popup, Direct2D/DirectWrite into a DirectComposition swap chain, top-centre of the primary monitor, per-monitor-v2 DPI. Hover expands (TrackMouseEvent on our own window, no global hooks); a window region follows the shape so the rest is click-through. Idle draws nothing (frame loop only while a spring animates; the clock redraws once a minute). egui is never initialised here. |
| `shima.exe --selftest <dir>` | Renders collapsed / expanded / alert / mid-animation at 96 and 144 DPI to PNG via a WIC bitmap (no window) + `selftest.json` with pixel checks. Exit 0 = PASS. |
| `shima.exe --settings` | Placeholder egui window (the template app) for the future settings process. |

Debug pipe `\\.\pipe\shima-debug` (DACL: current user only, remote clients rejected, first
instance = single-instance guard). One line per connection: `state` → JSON (`mode`,
`window_rect`, `shape_rect`, `dpi`, `frames_rendered_total`, `frames_since_idle`, `clock_frames`,
`last_anim_ms`, `last_anim_frames`, …); `expand` / `collapse` / `alert` / `quit` / `ping` → ack.

```
src/model.rs            portable core: modes, shapes, spring, hover state machine, pipe protocol (unit tests)
src/island/mod.rs       window, message/frame loop, hit region, DPI, clock (cfg(windows))
src/island/render.rs    D3D11 + D2D device context + composition swap chain + DComp visual; shared draw()
src/island/selftest.rs  --selftest (WIC + PNG)
src/island/pipe.rs      debug pipe
tools/measure_island.ps1  PC measurement (Get-Process + pipe + screen-region capture of the shape only)
```

Build (server only, never on the PC):
`systemd-run --user --scope -p MemoryMax=4G -p MemorySwapMax=512M nice -n 19 env CARGO_BUILD_JOBS=4 CARGO_TARGET_DIR=/mnt/fast-disk-2/dev/cargo-target/shima cargo xwin build --release --target x86_64-pc-windows-msvc`.
Note: `./dev.sh pc-show` now launches the island (default mode), not the egui window.

Package identity (needed to read Windows notifications): `package/content/AppxManifest.xml` is
packed on Linux by `tools/make-identity.py` (same zip layout as `makeappx`) and signed with
`osslsigncode`; `package/shima-identity.cer` is the public certificate. `shima.exe
--identity-check <out.json>` reports package identity, notification access and the toast count.

Third-party attribution: `THIRD-PARTY-NOTICES.md`.

---

Generated on 2026-12-17 from the win-native-lab `gui-egui` template (`tools/new-app.py`). The sections below are the template's dev-loop guide, renamed for this project. Windows deploy dir on the PC: `C:\Users\raulr\Projects\wnl-dev\shima`.

---

A small 100 % Rust GUI (eframe/egui 0.38, wgpu renderer, AccessKit on) built for an agent that
works on the Linux server and validates on Raul's Windows PC.

The app has a counter (`-` / `+`), a `Name` field with a `Greet` button, a `Dark mode` checkbox,
and a `System` panel. On Windows the panel shows the logical CPU count and monitor count from
Win32 (`windows` crate). On Linux it shows a stand-in.

```
src/lib.rs        AppState (all state + pure logic) and AppState::ui (whole UI), WnlApp (eframe::App)
src/sysinfo.rs    SystemInfo::query(): cfg(windows) Win32 / Linux stand-in; SystemInfo::fixed() for tests
src/main.rs       eframe::run_native (420x300 logical, same as the test harness), with_active(!no_activate())
src/launch.rs     focus-safe start-up: no-activate when started with SW_SHOWNOACTIVATE or WNL_NO_ACTIVATE=1
tests/ui.rs       egui_kittest tests: find by accessible label, click/type, assert, PNG snapshots
tests/snapshots/  reviewed snapshots (*.diff.png / *.new.png / *.old.png are gitignored)
tools/compare_capture.py   diff a Windows window capture against a kittest snapshot
dev.sh            the agent loop (below)
evidence/         captures / diffs / UIA tree that back REPORT.md
```

### Rules the code follows

- Give every input widget an accessible name. kittest's accessibility check panics otherwise.
  The same names become UIA `Name`s on Windows. `labels::*` holds the strings: tests use them, and
  so do sosa `ui_snapshot` lookups. Text fields get their name through `.labelled_by(label.id)`.
- Keep the system info injected. Tests use `SystemInfo::fixed()`, so snapshots don't depend on the
  machine. `windows_parity` uses RAUL-PC's real values (24 CPUs, 3 monitors) so its snapshots can
  be compared pixel by pixel with the Windows capture.
- `system_fonts` is off. The app always uses egui's embedded fonts, so Linux and Windows render
  the same glyphs.
- The Windows dependency tree has no `cc`/C code (`cargo tree --target x86_64-pc-windows-msvc -i cc`
  prints nothing). Linking uses cargo-xwin's `lld-link` → `rust-lld`.

### Agent workflow

Toolchain: `export PATH=$HOME/.cargo/bin:$PATH`. Every `dev.sh` step prints one line,
`PASS|FAIL <step> key=value… <secs>s`, and exits non-zero on failure.

1. **Edit, then run `./dev.sh test`** (headless, about 2–8 s incremental). On failure it prints the
   failing assertions plus `DIFF <abs path>.diff.png` for each snapshot mismatch. Open those with
   `vision_analyze`.
   - Adapter: no env vars needed. egui_kittest picks a CPU adapter first (Mesa llvmpipe/lavapipe
     via Vulkan), which gives reproducible pixels. `WNL_KITTEST_GPU=1 ./dev.sh test` renders on the
     RTX 5070 (Vulkan) instead. The same snapshots pass there too.
2. **Intended visual change?** Run `./dev.sh snap-update` (`UPDATE_SNAPSHOTS=1`). It lists
   `SNAPSHOT <path>` for each PNG; look at the changed ones before committing.
3. **`./dev.sh clippy`** runs native clippy plus `cargo xwin clippy --target x86_64-pc-windows-msvc`.
   Only the second one sees `cfg(windows)` code.
4. **`./dev.sh pc-show [snapshot]`** does the Windows check. It runs the release xwin build, then
   one `pc.py relaunch` = **two enishi round trips**: a tar into `shima\.wnl-staging`, then one
   PowerShell exec that stops the running copy (exact image path; the exe is locked while it
   runs), moves the new exe in, launches it **without taking the foreground**, waits for the
   window and returns a PrintWindow PNG (base64 on stdout). Optionally it then runs
   `compare_capture.py` against `tests/snapshots/<snapshot>.png`. Output:
   ```
   PASS pc-build exe=… size=13671424 0.78s
   PASS pc-relaunch pid=<pid> hwnd=<hwnd> window_ms=1340 foreground=kept replaced=[<old pid>] push=13.7MB/0.17s exec=2.05s 2.28s
   PASS pc-capture png=/…/.pc-captures/<ts>.png size=436x339 0.00s
   COMPARE PASS size=420x300 differing=0 (0.00%) max_delta=1 diff=…
   PASS pc-compare snapshot=parity_initial_dark 0.14s
   CAPTURE /…/templates/shima/.pc-captures/<ts>.png
   WINDOW pid=<pid> hwnd=<hwnd>
   PASS pc-show 3.21s
   ```
   `./dev.sh pc-show parity_initial_dark` takes ~3.1–3.6 s from edit to a captured, compared
   window (median 3.16 s, was 6.9 s). `foreground=TAKEN` (the app activated itself) turns into
   `FAIL pc-focus`; `WNL_ACTIVATE=1 ./dev.sh pc-show` opts into a focused window.
5. **Interact on Windows** (background mode, no mouse or keyboard) with the windows-sosa MCP tools.
   Call them one at a time:
   - `windows_ui_snapshot {window:{hwnd}}` shows the AccessKit tree as UIA, e.g.
     `[Button] "+" {invoke}`, `[Edit] "Name" {value=""}` and `[CheckBox] "Dark mode" {toggle=on}`.
   - `windows_ui_action invoke` (`+`, `-`, `Greet`), `set_value` (`Name`) and `toggle` (`Dark mode`)
     work without taking the foreground. Then take a new snapshot to read `Count: N` /
     `Hello, X!`.
   - `windows_capture_window` → `vision_analyze`. Or run `compare_capture.py <capture>
     tests/snapshots/parity_light.png` after replaying the parity steps.
6. **Close:** `./dev.sh pc-stop` (exact image path), or `windows_ui_action close_window` on `e1`.

### Focus-safe launches

Test windows never take Raul's foreground. Two layers, both needed:

- **Launcher**: `pc.py launch`/`relaunch` pass `STARTUPINFO.wShowWindow = SW_SHOWNOACTIVATE`
  (WMI `Win32_ProcessStartup.ShowWindow=4`) and report `foreground=` from
  `GetForegroundWindow()` before/after.
- **App**: winit ignores the show flag (`ShowWindow(SW_SHOW)` + activation whenever Windows'
  foreground lock allows it, e.g. when the user has been idle longer than
  `ForegroundLockTimeout` = 200 s), so `src/launch.rs` reads `GetStartupInfoW` and builds the
  viewport with `with_active(false)` for `SW_SHOWNOACTIVATE`/`SW_SHOWNA`/`SW_SHOWMINNOACTIVE`.
  Explorer, the Start menu and shortcuts start apps with `SW_SHOWNORMAL`, so real users still get
  a focused window. `WNL_NO_ACTIVATE=1|0` forces either behaviour.

UIA patterns (`invoke`, `set_value`, `toggle`) work on the non-activated window.

### pc.py GUI commands (repo `tools/pc.py`)

| Command | What it does |
|---|---|
| `pc.py launch 'shima\shima.exe' [--replace] [--activate]` | `Win32_Process.Create` puts the app outside enishi's exec job, in the user's session 1, with `ShowWindow=SW_SHOWNOACTIVATE` (focus-safe; `--activate` = old `SW_SHOWNORMAL`). Waits for a visible, titled, unowned top-level window and prints `PID= HWND= SESSION= WINDOW_MS= FOREGROUND=kept\|changed\|TAKEN`. |
| `pc.py relaunch <local exe> [files…] --to shima [--capture x.png] [--activate] [--args …]` | Fast loop: tar to `<to>\.wnl-staging` (1 raw exec), then 1 PowerShell exec: stop the running copy by exact path, move the files in, launch (no-activate), wait for the window, PrintWindow → PNG. |
| `pc.py stop <pid \| subdir\exe> [--force]` | Sends WM_CLOSE (`CloseMainWindow`), waits 5 s, then kills. Matches only an exact PID or the exact image path. Refuses anything outside `PC_ROOT`. |
| `pc.py capture <pid> \| --hwnd N --out x.png` | `PrintWindow(PW_RENDERFULLCONTENT)` on the PC; the PNG is returned as base64 and written locally. |
| `pc.py ps` | Lists processes whose image lives under `PC_ROOT`. |

### Windows frame geometry (for compare_capture.py)

At 96 DPI on Windows 11, the window rect is 436×339 for a 420×300 client area: 8 px invisible
border left, right and bottom, plus 31 px for the title bar. Other DPI scales need snapshots
rendered at the matching `pixels_per_point` and different offsets (`--left/--top`).
