# shima (島)

Native notch / Dynamic Island for Windows 11. Rust, no webview. License: MIT OR Apache-2.0.

> **Status: early (F2b).** Not usable yet: the island runs, the component renderer is tested
> offscreen and the plugin host runs plugins (protocol, Job Objects, supervision), but the island
> does not paint plugin views yet and plugins load only from `--plugin` folders (no consent UI).
> Design and progress live outside this repo for now.

## Workspace

| Crate | What |
|---|---|
| `crates/shima-core` | Portable core, no Windows code: view schema `view/1` (13 components + 4 layout primitives), strict validation with caps, layout in DIPs behind a `TextMeasure` trait, diff by node id, rate limits, alert queue, pill arbitration, host-advanced time. Selftest fixtures (`fixtures/*.json`). All unit-tested on Linux. |
| `crates/shima` | `shima.exe`, the resident island: DirectComposition + Direct2D/DirectWrite, debug pipe, `--selftest`, `--identity-check`. Does not link egui. |
| `crates/shima-settings` | `shima-settings.exe`, the on-demand settings window (egui/eframe; still the template app, kittest snapshots). |
| `crates/shima-plugin` | Rust SDK for plugins: stdio loop of protocol v1 (handshake, ping, cancel, shutdown), typed views/alerts from `shima-core`, no async runtime. |
| `examples/hello`, `examples/hello-py` | Example plugins: Rust on the SDK (`--crash-after` / `--hang-after` exercise supervision) and about 90 lines of stdlib Python without SDK (both take `--crash-after` / `--hang-after`; hello-py also `--flood` and `--spam`). |

Plugins: spec in [`docs/plugin-protocol.md`](docs/plugin-protocol.md) (JSON-RPC 2.0 over stdio, one
message per line), JSON Schemas in `schemas/`.

## Modes

| Command | What |
|---|---|
| `shima.exe [--d3d warp\|hw] [--plugin <dir>]... [--dev-ping-idle-ms <ms>]` | Resident island (topmost no-activate popup, Direct2D into DirectComposition on a WARP D3D11 device unless `--d3d hw` / `SHIMA_D3D=hw`, idle draws nothing) that hosts each `--plugin` folder as a supervised process: see [`docs/plugin-protocol.md`](docs/plugin-protocol.md) § What the host does. |
| `shima.exe --plugin-check <dir>` | Protocol conformance run of one plugin (handshake, view, alert, ping, cancel, unknown method, shutdown, version mismatch): `PASS/FAIL` lines + `RESULT`. Any OS. |
| `shima.exe --selftest <dir>` | Offscreen PNGs via a WIC bitmap (no window): the F0 island states plus every `shima-core` fixture (one per component and per surface: pill with owner / `+N` / clock / minimal, expanded pages incl. stale and "plugin stopped", warn/crit banners) at 96 and 144 DPI. `selftest.json` records per case: painted pixels outside the shape, content outside its layout slots (unclipped second pass), texts that overflow the height the layout gave them, minimum text contrast (>= 4.5:1) and characters no installed UI font has. Exit 0 = PASS. |
| `shima.exe --identity-check <out.json>` | Package identity, notification access and toast count (no notification text). |
| `shima.exe --settings` | Starts `shima-settings.exe` from the same folder. |

Debug pipe `\\.\pipe\shima-debug` (DACL: current user only, remote clients rejected, first
instance = single-instance guard, 2 s I/O timeout per client). One line per connection: `plugins` → JSON array (`id`, `state` Starting/Running/Restarting/Stopping/Stopped/Failed,
`pid`, `restarts`, `last_backoff_ms`, `last_error`, `view_rev`, `alerts`); `state` → JSON (`mode`,
`window_rect`, `shape_rect`, `dpi`, `frames_rendered_total`, `frames_since_idle`, `clock_frames`,
`last_anim_ms`, `last_anim_frames`, `pid`, `renderer` = `d2d-dcomp-warp|hw`, …); `expand` / `collapse` /
`alert` / `quit` / `ping` → ack.

Core rules worth knowing before F2b/F2d consume them:

- `parse_view` / `parse_alert` take the plugin manifest's `open_uri` schemes (`None` until
  manifests exist = any scheme outside a shell/browser denylist). URIs and URLs with control
  characters, whitespace, `"`, `\`, `<`, `>`, `^`, a backtick, `{`, `|` or `}` are rejected
  (ShellExecute passes them to the handler as `"%1"`).
- Plugin ids, alert keys and explicit node/page ids never contain `/` (positional ids and the
  queue's `<plugin>/<key>` use it). F2b must take the plugin identity from the transport, not from
  `View.plugin`.
- `AlertQueue` runs on Unix ms (plugin `since`, mutes and quiet hours are wall time); its banner and
  cooldown timers move back with a backwards clock step. Feed `UpdateLimiter` a monotonic clock.
  `next_deadline` includes the end of quiet hours while an alert waits. An escalation (same key,
  higher severity) skips both the cooldown and the per-plugin rate bucket. With
  `crit_bypasses_quiet = false`, crit also waits out Windows' Focus / quiet time (intentional).
- `ViewSlot::reset()` on every plugin (re)start: a restarted plugin counts `rev` from 1 again.
- `clock` nodes with an explicit instant use today's UTC offset (no DST in Lima).

```
crates/shima-core/src/view.rs       view/1 + alert/1 types (serde), unknown types -> fallback or dropped
crates/shima-core/src/validate.rs   caps: 32 KiB, 200 nodes, depth 4, 3 pages, 12 rows/page, labels, actions, images
crates/shima-core/src/layout.rs     pill / expanded page / banner -> display list in DIPs (TextMeasure trait)
crates/shima-core/src/diff.rs       snapshot store (rev) + dirty set by node id
crates/shima-core/src/alerts.rs     dedupe, severity, ttl/sticky, cooldown, mutes, quiet hours, order, caps
crates/shima-core/src/protocol.rs   protocol v1: NDJSON framing (256 KiB cap), JSON-RPC decode/encode, initialize types, error codes
crates/shima-core/src/session.rs    host side of one connection: handshake, ping after silence, timeouts, cancel, shutdown (injected clock)
crates/shima-core/src/manifest.rs   shima-plugin.json parse + validation (entry, interpreters, permissions, schemes, limits)
crates/shima-core/src/supervise.rs  restart backoff 1 s -> 60 s, Failed after 5 crashes in 180 s
crates/shima-core/src/{pill,rate,time,theme,icons,fixtures}.rs
crates/shima-core/fixtures/        one JSON per component/surface + scenes/ shared by scene-cases.json
crates/shima/src/model.rs           island modes (shapes from shima-core layout), spring, hover state machine, pipe protocol, D3D driver choice
crates/shima/src/island/mod.rs      window, message/frame loop, hit region, DPI, clock (cfg(windows))
crates/shima/src/island/render.rs   D3D11 (WARP default, hw on request) + D2D device context + composition swap chain; F0 draw()
crates/shima/src/island/paint.rs    component painter (Direct2D/DirectWrite, Segoe Fluent Icons, WIC images) + DirectWrite TextMeasure
crates/shima/src/island/selftest.rs --selftest (F0 states + fixture matrix, checks, PNG)
crates/shima/src/island/pipe.rs     debug pipe
crates/shima/src/host/mod.rs        plugin host: slots, session events -> views/alerts, supervision, shutdown, `plugins` JSON
crates/shima/src/host/spawn_win.rs  CreateProcessW + STARTUPINFOEX (JOB_LIST, HANDLE_LIST), Job limits, one IOCP thread
crates/shima/src/host/spawn_std.rs  std::process stand-in (Linux tests with real child processes)
crates/shima/src/host/log.rs        rotating plugin log (1 MiB x 3)
crates/shima/src/check.rs           --plugin-check conformance runner
crates/shima-plugin/src/lib.rs      Rust SDK
tools/pc_plugins.ps1                PC check of the host (run by ./dev.sh pc-plugins)
tools/measure_island.ps1            PC measurement: idle and animation RAM/CPU, WARP (default) vs hardware
tools/test_pc.py                    path guard tests of tools/pc.py (run by ./dev.sh test)
```

Build (server only, never on the PC): `./dev.sh test`, `./dev.sh clippy`, `./dev.sh build-win`,
`./dev.sh plugin-check` (conformance of both examples)
(wrap heavy builds: `systemd-run --user --scope -p MemoryMax=4G -p MemorySwapMax=512M nice -n 19 env CARGO_BUILD_JOBS=4 ./dev.sh ...`).
On the PC: `./dev.sh pc-selftest` (offscreen PNG matrix, fetched into `.pc-captures/selftest-<ts>/`)
`./dev.sh pc-plugins` (island with hello, a crash-looping hello, a hanging hello and hello-py
for ~30 s: asserts Running / Failed after backoff / hang killed / clean quit from the pipe's
`plugins`) and `./dev.sh pc-measure [warp|hw|both]` (island RAM/CPU per D3D driver; default `warp`, started
without flags to prove the default; the island is always closed afterwards, killed if `quit`
fails). Every command ends with
`RESULT PASS|FAIL`. `./dev.sh pc-show` launches the settings window (egui), not the island.

Package identity (needed to read Windows notifications): `package/content/AppxManifest.xml` is
packed on Linux by `tools/make-identity.py` (same zip layout as `makeappx`) and signed with
`osslsigncode`; `package/shima-identity.cer` is the public certificate.

Third-party attribution: `THIRD-PARTY-NOTICES.md`.

---

Generated on 2026-12-17 from the win-native-lab `gui-egui` template (`tools/new-app.py`). The sections below are the template's dev-loop guide; they now apply to `crates/shima-settings`. Windows deploy dir on the PC: `%USERPROFILE%\Projects\wnl-dev\shima`.

---

A small 100 % Rust GUI (eframe/egui 0.38, wgpu renderer, AccessKit on) built for an agent that
works on the Linux server and validates on Raul's Windows PC.

The app has a counter (`-` / `+`), a `Name` field with a `Greet` button, a `Dark mode` checkbox,
and a `System` panel. On Windows the panel shows the logical CPU count and monitor count from
Win32 (`windows` crate). On Linux it shows a stand-in.

```
crates/shima-settings/src/lib.rs      AppState (all state + pure logic) and AppState::ui (whole UI), WnlApp (eframe::App)
crates/shima-settings/src/sysinfo.rs  SystemInfo::query(): cfg(windows) Win32 / Linux stand-in; SystemInfo::fixed() for tests
crates/shima-settings/src/main.rs     eframe::run_native (420x300 logical, same as the test harness), with_active(!no_activate())
crates/shima-settings/src/launch.rs   focus-safe start-up: no-activate when started with SW_SHOWNOACTIVATE or WNL_NO_ACTIVATE=1
crates/shima-settings/tests/ui.rs     egui_kittest tests: find by accessible label, click/type, assert, PNG snapshots
crates/shima-settings/tests/snapshots/ reviewed snapshots (*.diff.png / *.new.png / *.old.png are gitignored)
tools/compare_capture.py   diff a Windows window capture against a kittest snapshot
dev.sh            the agent loop (below)
evidence/         captures / diffs / UIA tree that back REPORT.md
```

### Rules the code follows

- Give every input widget an accessible name. kittest's accessibility check panics otherwise.
  The same names become UIA `Name`s on Windows. `labels::*` holds the strings: tests use them, and
  so do sosa `ui_snapshot` lookups. Text fields get their name through `.labelled_by(label.id)`.
- Keep the system info injected. Tests use `SystemInfo::fixed()`, so snapshots don't depend on the
  machine. `windows_parity` uses the reference test PC's real values (24 CPUs, 3 monitors) so its
  snapshots can be compared pixel by pixel with the Windows capture.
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
   `compare_capture.py` against `crates/shima-settings/tests/snapshots/<snapshot>.png`. Output:
   ```
   PASS pc-build shima.exe=… shima-settings.exe=13671424 0.78s
   PASS pc-relaunch pid=<pid> hwnd=<hwnd> window_ms=1340 foreground=kept replaced=[<old pid>] push=13.7MB/0.17s exec=2.05s 2.28s
   PASS pc-capture png=/…/.pc-captures/<ts>.png size=436x339 0.00s
   COMPARE PASS size=420x300 differing=0 (0.00%) max_delta=1 diff=…
   PASS pc-compare snapshot=parity_initial_dark 0.14s
   CAPTURE /…/templates/shima/.pc-captures/<ts>.png
   WINDOW pid=<pid> hwnd=<hwnd>
   PASS pc-show 3.21s
   RESULT PASS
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
     crates/shima-settings/tests/snapshots/parity_light.png` after replaying the parity steps.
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

`pc.py` needs the enishi peer and the deploy root on the PC: set `WNL_PEER` and `WNL_PC_ROOT` in the
environment or in an untracked `.pc.env` at the repo root (`KEY=value` lines, e.g.
`WNL_PC_ROOT=C:\Users\<you>\Projects\wnl-dev`).

| Command | What it does |
|---|---|
| `pc.py launch 'shima\shima.exe' [--replace] [--activate]` | `Win32_Process.Create` puts the app outside enishi's exec job, in the user's session 1, with `ShowWindow=SW_SHOWNOACTIVATE` (focus-safe; `--activate` = old `SW_SHOWNORMAL`). Waits for a visible, titled, unowned top-level window and prints `PID= HWND= SESSION= WINDOW_MS= FOREGROUND=kept\|changed\|TAKEN`. |
| `pc.py relaunch <local exe> [files…] --to shima [--capture x.png] [--activate] [--args …]` | Fast loop: tar to `<to>\.wnl-staging` (1 raw exec), then 1 PowerShell exec: stop the running copy by exact path, move the files in, launch (no-activate), wait for the window, PrintWindow → PNG. |
| `pc.py stop <pid \| subdir\exe> [--force]` | Sends WM_CLOSE (`CloseMainWindow`), waits 5 s, then kills. Matches only an exact PID or the exact image path. Refuses anything outside `PC_ROOT`. |
| `pc.py fetch <subdir\path> --out <dir> [--remove]` | `tar.exe` on the PC streams a file or folder under `PC_ROOT` back (1 raw exec); `--remove` deletes it on the PC afterwards. |
| `pc.py capture <pid> \| --hwnd N --out x.png` | `PrintWindow(PW_RENDERFULLCONTENT)` on the PC; the PNG is returned as base64 and written locally. |
| `pc.py ps` | Lists processes whose image lives under `PC_ROOT`. |

### Windows frame geometry (for compare_capture.py)

At 96 DPI on Windows 11, the window rect is 436×339 for a 420×300 client area: 8 px invisible
border left, right and bottom, plus 31 px for the title bar. Other DPI scales need snapshots
rendered at the matching `pixels_per_point` and different offsets (`--left/--top`).
