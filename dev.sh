#!/usr/bin/env bash
# dev.sh — agent dev loop for the shima workspace (shima-core, shima-store, shima, shima-settings, shima-plugin, examples/hello).
#
#   ./dev.sh test               cargo test --workspace (core + store + host + settings kittest)
#                               + tools/test_pc.py (pc.py path guard)
#   ./dev.sh snap-update        re-record failing settings snapshots (UPDATE_SNAPSHOTS=1)
#   ./dev.sh clippy             fmt-check, then clippy native + cargo xwin clippy (msvc), whole workspace
#   ./dev.sh fmt-check          cargo fmt --all --check (rustfmt.toml)
#   ./dev.sh build-win          xwin release build of shima.exe + shima-settings.exe + the hello
#                               example plugin (sizes)
#   ./dev.sh build-dist         the same with [profile.dist], what ships (fat LTO, 1 codegen unit,
#                               size-optimised; minutes cold, so the PC dev loop uses release)
#   ./dev.sh plugin-check       debug build of shima + hello, then `shima --plugin-check` (protocol
#                               conformance; cut at 60 s, `timeout` 120 s) on the Rust example
#                               (SDK) and the Python one (no SDK)
#   ./dev.sh pc-selftest        build-win -> pc-stop -> push both exes -> shima.exe --selftest
#                               (offscreen, no window) -> pc.py fetch of the PNG/JSON folder into
#                               .pc-captures/ -> summary of selftest.json
#   ./dev.sh pc-docs            the documentation images, offscreen like pc-selftest (no window,
#                               nothing on screen): build-win -> pc-stop -> push shima.exe and the
#                               showcase (crates/shima-core/fixtures/showcase/showcase.json, made-up
#                               content) -> shima.exe --selftest (the fixture matrix: the component
#                               gallery) and --selftest --showcase (README scenes + the frames of
#                               the island's spring between them) -> fetch both into .pc-captures/
#                               -> tools/docs_images.py (Pillow; through `uv run --with pillow`
#                               when python3 has none) writes docs/images/ (palette PNGs, hero,
#                               animated GIF) and checks their sizes. DOCS_IMAGES=0 skips that step
#   ./dev.sh pc-measure [warp|hw|both] [dist]
#                               build-win (build-dist with `dist`) -> pc-stop -> push shima.exe,
#                               tools/measure_island.ps1 and the hello plugin -> run it on the PC
#                               with hello loaded
#                               (SHIMA_DEV=1, throwaway SHIMA_DATA_DIR; shows the island for ~1.5
#                               min per driver, never takes the focus; default warp = the island's
#                               default driver, started without flags) -> MEASURE {json} per driver
#                               + table (idle = collapsed with the plugin running)
#   ./dev.sh pc-island          build-win -> pc-stop -> push both exes, tools/pc_island.ps1 and 5
#                               plugins (hello, hello-py, hello-fresh = hello.exe with new bytes so
#                               the antivirus holds its start, hello-crashy, hello-lazy = onDemand
#                               with a required secret, installed + approved in the data folder) ->
#                               run the island with SHIMA_DEV=1, --dev-dry-effects
#                               (open_url/open_uri/copy reported, not performed) and a throwaway
#                               SHIMA_DATA_DIR, driven ONLY through the control pipe (expand,
#                               `invoke <box id>`, `hover on|off`, `raise`): the pipe answers while
#                               a spawn is held, a failed plugin raises one host alert (no mute
#                               control), pill owner + "+N", 0 frames idle collapsed, a passing
#                               hover opens nothing and starts no onDemand plugin, a resting one
#                               opens after the hover time and closes after the grace, the gear and
#                               the "Falta configurar" alert share ONE shima-settings that selects
#                               the plugin, the page's plugin told it is visible, a command
#                               reaches the plugin, the first-use scheme question (cancel, open +
#                               remembered, then no question), copy, banner warn -> crit ->
#                               dismissed and a plugin alert's mute menu; no focus taken, nothing
#                               left (island visible < 2 min). Captures of the shape rect only,
#                               corners masked here, into .pc-captures/ (and SHIMA_CAPTURE_COPY_DIR
#                               from the environment or .pc.env when set)
#   ./dev.sh pc-page            build-win -> pc-stop -> push both exes, tools/pc_page.ps1 and hello,
#                               hello-steady / hello-flap (hello-py --steady / --flap) -> run the
#                               island like pc-island (dev, dry effects, throwaway data, pipe only):
#                               every page the mouse opened closes on leave (after a tab tap, the
#                               scheme question cancelled or accepted, a banner tapped before the
#                               hover time), the pipe's expand stays until hovered and left, and
#                               with the page open an identical republish costs 0 frames and a
#                               height or text change only repaints (0 animations). < 1 min
#   ./dev.sh pc-clock           build-win -> pc-stop -> push both exes, tools/pc_clock.ps1 and hello
#                               -> on the PC, in a throwaway SHIMA_DATA_DIR with hello installed and
#                               approved by the settings CLI: hello (relevance 10) owns the pill over
#                               the built-in clock (0); two warn alerts rank by the user's order and
#                               `shima-settings --move clock up` flips them live; hello off, the
#                               pill reads the user's own Windows short time (= --clock-check =
#                               .NET's culture); collapsed idle for ~2 min draws one frame per
#                               minute, on the minute, and none between; time-set / resume / format
#                               messages re-arm the minute timer without drawing; the clock off too,
#                               the pill is empty. Island on screen ~2.5 min, never focused; captures
#                               of the shape only, corners masked, into .pc-captures/
#   ./dev.sh pc-music           build-win + the dev-only shima-smtc-fixture -> pc-stop -> push
#                               shima.exe, shima-settings.exe, the fixture and tools/pc_music.ps1
#                               -> on the PC, in a throwaway SHIMA_DATA_DIR: the island, then the
#                               fixture (a SILENT media session with fake metadata; it may be
#                               Windows' current session for ~30 s): it is shown (pill art +
#                               title, page with progress and controls), 0 frames collapsed while
#                               playing, a track change through Changing (300 ms gap) goes
#                               straight to the new track: 1-2 frames, 1 view, the pause glyph
#                               never on screen (sampled every 50 ms; SKIP when another session
#                               takes the pill meanwhile), prev/toggle/next reach the fixture (only through the box
#                               of the fixture's own node), paused -> 0 frames and, after a hold
#                               shortened by SHIMA_DEV_MUSIC_HOLD_MS, the clock owns the pill
#                               (skipped when another session plays: it is shown instead), rate
#                               1.5, --media-check, the fixture quits -> gone, the built-in off/on
#                               3 times leaves no thread behind (Stop token), no focus taken,
#                               nothing left. The user's sessions get no command and are never
#                               printed or captured (captures only while the fixture is shown)
#   ./dev.sh pc-lyrics          build-win + the fixture -> push them, tools/pc_lyrics.ps1, the made-up
#                               tools/fixture-lyrics.lrc and (from SHIMA_LYRICS_CONTROL in the
#                               environment or .pc.env: `title|artist|album|seconds`) the track of
#                               the one live lookup -> in a throwaway SHIMA_DATA_DIR: online lyrics
#                               off = 0 requests and the page's offer; the .lrc in the lyrics folder
#                               (settings CLI) advances on the pill, one frame per line, none while
#                               paused; -0,5/+0,5 s and "Letra equivocada" saved per song; the
#                               offer's button turns online lyrics on, one LRCLIB lookup (1-3
#                               requests) finds the control track; online off, a second play of it
#                               comes from the cache (0 requests). SKIP when the user's music holds
#                               the island (M1); captures only of the fixture
#   ./dev.sh pc-plugins         build-win -> pc-stop -> push shima.exe, tools/pc_plugins.ps1 and 6
#                               plugin folders (hello, hello-crashy = --crash-after 0, hello-hang =
#                               --hang-after 0, hello-py, hello-flood = hello-py --flood, hello-spam
#                               = hello-py --spam) -> run the island with them (visible ~30 s, never
#                               takes the focus; pings after 1 s idle) -> assert from the pipe's
#                               `plugins`: hello Running with a growing rev, crashy Failed after 5
#                               crashes with backoff (>= 15 s), hang killed after 3 missed pings,
#                               flood killed as hung on a stdin write timeout, spam throttled and
#                               restarted as Flooding, the pipe answering all along (< 1 s) and the
#                               island's private memory under 48 MB, hello-py Running, Windows
#                               --plugin-check PASS, quit leaves no plugin process (the script sets
#                               SHIMA_DEV=1: --plugin is refused without it). If the PC exec
#                               times out, the orphaned script and the island are stopped
#   ./dev.sh pc-consent         build-win -> pc-stop -> push both exes, tools/pc_consent.ps1, the
#                               hello plugin (its `token` secret made required) and hello-probe
#                               (hello-py --probe-control-pipe) -> on the PC, in a throwaway
#                               SHIMA_DATA_DIR: hello approved, deleted and installed again stays
#                               Pending (the stale record is kept, never applied); hello-probe,
#                               inside its Job, is answered `denied` on the control pipe (quit,
#                               settings-changed) and the island lives on; hello never runs while
#                               Pending; `shima-settings --approve` without a data folder and
#                               `shima.exe --plugin` without SHIMA_DEV=1 are refused; approved
#                               (shima-settings --approve) it waits in NeedsSettings ("Falta
#                               configurar", no process, no restarts); the secret (stdin) starts it
#                               and reaches it via secrets/get (view says "si", the value is in no
#                               view, log or blob); a setting reaches it live (settings/changed,
#                               same pid); a manifest permission change puts it back to Pending,
#                               approving the hash shown before is refused (--hash), until approved
#                               again; quit leaves nothing (island visible < 1 min, never takes the
#                               focus). If the PC exec times out, the script, the island and the
#                               data are removed
#   ./dev.sh pc-show-settings   build-win -> push shima-settings.exe + a throwaway data dir with
#                               hello (with hello.exe, so the dialog shows its resolved path),
#                               hello-py and the records of a removed plugin -> launch it without
#                               focus on hello's consent dialog, PrintWindow PNG -> approve (CLI)
#                               -> launch on hello's settings (list of "Registros sin plugin" on
#                               the left) -> PNG -> stop, remove the data dir (~3 s on screen per
#                               capture). Always on that throwaway folder (--data-dir), never on
#                               the user's real data. PNGs in .pc-captures/
#   ./dev.sh pc-fullscreen      build-win + the dev-only shima-fs-fixture -> push them, hello and
#                               tools/pc_fullscreen.ps1 -> in a throwaway SHIMA_DATA_DIR (music
#                               off, the clock on the pill): real minimise/restore events of the
#                               fixture reach the island's hooks; the fixture's own windows (alpha 1,
#                               click-through, at the bottom, never activated) judged through the dev
#                               `sim foreground <hwnd>`: borderless over the primary monitor hides it
#                               (latency), 10 s hidden = 0 frames and ~0 CPU, a crit waits
#                               (crit_waiting) and pops when a maximized window brings it back
#                               (latency, topmost); maximized over an auto-hidden taskbar, cloaked and
#                               (with a second monitor, else SKIP) another monitor keep it shown; ONE
#                               bounded real-foreground try (Windows decides; given back < 5 s, else
#                               SKIP); `sim lock|display-off` = 0 frames, no timer, both back;
#                               `sim workarea` moves nothing; `sim resume` = topmost + re-judged; 20 s
#                               idle = 0 frames, ~0 CPU; `sim endsession` stops hello at once, logs to
#                               the data folder and exits. Island on screen < 2 min, never focused
#   ./dev.sh pc-tray            build-win -> push both exes and tools/pc_tray.ps1 -> the island (SHIMA_DEV=1,
#                               throwaway SHIMA_DATA_DIR, a TEST install: HKCU\Software\Shima-Test\tray)
#                               with its tray icon, driven only through the dev pipe's `tray <entry>`
#                               (the menu's own function; the menu is never opened, nothing is
#                               clicked): added (Windows finds the icon by its GUID), the menu's
#                               entries, "Ocultar isla" = hidden by the user, 0 frames; a crit while
#                               hidden = the dot; "Mostrar isla" = back with the banner; "Iniciar con
#                               Windows" on/off writes only the test key (the user's Run value read
#                               before/after); `sim taskbar-created` adds it again; "Abrir ajustes"
#                               starts shima-settings; 10 s idle 0 frames; "Salir" ends it and Windows
#                               no longer has the icon; no focus taken (< 1 min on screen)
#   ./dev.sh pc-install         build-win -> push both exes and tools/pc_install.ps1 -> --install /
#                               update / --uninstall into a THROWAWAY profile (SHIMA_INSTALL_ROOT,
#                               HKCU\Software\Shima-Test\install, LOCALAPPDATA/APPDATA pointed into it):
#                               files, Run value, shortcut and Installed-apps entry, relaunched without
#                               focus; a second start opens the settings (with --autostart: nothing);
#                               an update with new bytes over the running island while its settings
#                               exe is busy (moved aside to .old, removed by the next start; the user's
#                               autostart off kept); an update that can't swap a file in fails with the
#                               files unchanged and restarts the island it closed; a wrong command line
#                               is reported; the uninstall copy refuses another folder and a missing
#                               token; the installed exe's --uninstall removes everything but the user
#                               data; the user's real Run value, Uninstall entry and shortcut only read
#                               (< 2 min)
#   ./dev.sh pc-daily [check|start|stop]
#                               the harness vs the user's daily Shima, with the same build copied to
#                               <PC_ROOT>\shima-daily (outside the dev folder) as a fake daily one:
#                               check = it pauses (hidden, pipe free, process alive) while the dev
#                               island runs and comes back after; paused and never resumed it comes
#                               back when its suspend time runs out; resumed while a dev island holds
#                               the pipe it waits; a dev-folder Shima is never paused (< 1 min on
#                               screen). start / stop = leave the fake daily copy running (its own
#                               throwaway data) across other pc-* commands, then quit it
#   ./dev.sh pc-stop            close shima.exe and shima-settings.exe on the PC (exact image paths)
#
# Every pc-* script pauses a daily Shima running from outside the dev folder (`suspend` on its
# control pipe, tools/pc_daily.ps1) and resumes it in its finally; dev.sh resumes a pause the
# script left behind and prints `pc-daily-restored` (FAIL when it isn't back) or `pc-daily-none`.
#
# SHIMA_STYLE=notch|island runs pc-island, pc-page, pc-fullscreen and pc-measure in that style
# (unset = the default) and checks the island drew it (`<cmd>-style`, `style=` in pc-measure).
#
# Every step prints one parseable line: `PASS|FAIL <step> <key=value>... <secs>s`; every
# command ends with `RESULT PASS|FAIL` (exit code non-zero on FAIL).
set -uo pipefail
export LC_ALL=C # parseable numbers (no locale decimal comma)
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"

ROOT="$(pwd)"
PC="python3 $ROOT/tools/pc.py"
APP=shima
PC_SUBDIR=shima
PC_EXE="$PC_SUBDIR\\$APP.exe"
PC_SETTINGS_EXE="$PC_SUBDIR\\$APP-settings.exe"
TARGET=x86_64-pc-windows-msvc
if [[ -z "${CARGO_TARGET_DIR:-}" ]] && [[ -w /mnt/fast-disk-2/dev ]]; then
  export CARGO_TARGET_DIR=/mnt/fast-disk-2/dev/cargo-target/shima  # AGENTS.md fast-disk rule
fi
TARGET_DIR="${CARGO_TARGET_DIR:-target}"
# Shipped builds use [profile.dist]: `build-dist`, and `pc-measure … dist` to measure one.
PROFILE=release
if [[ "${1:-}" == build-dist || ( "${1:-}" == pc-measure && " ${*:2} " == *" dist "* ) ]]; then PROFILE=dist; fi
WIN_EXE="$TARGET_DIR/$TARGET/$PROFILE/$APP.exe"
WIN_SETTINGS_EXE="$TARGET_DIR/$TARGET/$PROFILE/$APP-settings.exe"
WIN_HELLO_EXE="$TARGET_DIR/$TARGET/$PROFILE/hello.exe"
SNAP_DIR=crates/shima-settings/tests/snapshots
CAPTURES="$ROOT/.pc-captures"
LOG_DIR="${TMPDIR:-/tmp}/shima-dev"
mkdir -p "$LOG_DIR"

now() { date +%s.%N; }
secs() { printf '%.2f' "$(echo "$(now) - $1" | bc)"; }
line() { echo "$1 $2${3:+ $3} $(secs "$4")s"; }

# SHIMA_STYLE=notch|island runs pc-island, pc-page, pc-fullscreen and pc-measure in that style
# (saved in the run's throwaway data folder before the island starts); unset = the default.
style_arg() { [ -z "${SHIMA_STYLE:-}" ] || printf ' -Style %s' "$SHIMA_STYLE"; }
# The run's last STYLE line: the style asked for, the notch flush with the window's top.
check_style() { [ -z "${SHIMA_STYLE:-}" ] || check "$1-style" STYLE "got=$SHIMA_STYLE top=$([ "$SHIMA_STYLE" = notch ] && echo 0 || echo '[1-9][0-9]*')$"; }

check() { # $1 = step, $2 = output tag, $3 = extended regex the tag's line must match in $out; sets rc=1 on FAIL
  local l; l=$(grep "^$2 " <<<"$out" | tail -1)
  if [ -n "$l" ] && grep -Eq "$3" <<<"$l"; then line PASS "$1" "${l#"$2 "}" "$(now)"; else line FAIL "$1" "${l:-no $2 line}" "$(now)"; rc=1; fi
}

# A machine value from the environment, else from the untracked .pc.env (read, never sourced: bash
# would eat the backslashes of Windows paths).
pc_env() { local v=${!1:-}; [ -n "$v" ] || v=$(sed -n "s/^$1=//p" .pc.env 2>/dev/null | tail -1); echo "$v"; }

run_tests() { # $1 = step name, rest = env assignments
  local step=$1; shift
  local t0 log; t0=$(now); log="$LOG_DIR/$step.log"
  # shima-settings' kittest harnesses run one at a time: in parallel, one test thread's wgpu
  # Vulkan calls (lavapipe) raced another's teardown of its EGL instance and the ui binary died
  # with SIGSEGV in libvulkan's loader (~1 full run in 10; core dump backtrace, F3c).
  env "$@" cargo test --workspace --exclude shima-settings --color never >"$log" 2>&1 \
    && env "$@" cargo test -p shima-settings --color never -- --test-threads=1 >>"$log" 2>&1
  local rc=$?
  local passed failed
  passed=$(grep -o '[0-9]* passed' "$log" | awk '{s+=$1} END {print s+0}')
  failed=$(grep -o '[0-9]* failed' "$log" | awk '{s+=$1} END {print s+0}')
  rm -f $SNAP_DIR/*.old.png
  if [ $rc -eq 0 ]; then
    line PASS "$step" "passed=$passed failed=0" "$t0"
  else
    # surface the important bits for the agent: failing tests, snapshot diffs, compile errors
    grep -E '^error(\[|:)|panicked at|did not match snapshot|Missing snapshot|^test .* FAILED' "$log" | head -40
    for d in $SNAP_DIR/*.diff.png; do [ -e "$d" ] && echo "DIFF $(pwd)/$d"; done
    line FAIL "$step" "passed=$passed failed=$failed log=$log" "$t0"
    return 1
  fi
}

cmd_test() {
  run_tests test || return 1
  local t0 log; t0=$(now); log="$LOG_DIR/test-pc-tool.log"
  if python3 -m unittest tools/test_pc.py >"$log" 2>&1; then
    line PASS test-pc-tool "$(grep -o 'Ran [0-9]* tests' "$log")" "$t0"
  else
    tail -20 "$log"; line FAIL test-pc-tool "log=$log" "$t0"; return 1
  fi
}

cmd_snap_update() {
  run_tests snap-update UPDATE_SNAPSHOTS=1 || return 1
  rm -f $SNAP_DIR/*.diff.png $SNAP_DIR/*.new.png
  for f in $SNAP_DIR/*.png; do echo "SNAPSHOT $(pwd)/$f"; done
}

cmd_fmt_check() { # rustfmt.toml is only enforced here (the repo has no CI)
  local t0; t0=$(now)
  if cargo fmt --all --check >"$LOG_DIR/fmt-check.log" 2>&1; then
    line PASS fmt-check "" "$t0"
  else
    grep '^Diff in' "$LOG_DIR/fmt-check.log" | head -20
    line FAIL fmt-check "files=$(grep -c '^Diff in' "$LOG_DIR/fmt-check.log") log=$LOG_DIR/fmt-check.log (cargo fmt --all fixes it)" "$t0"; return 1
  fi
}

cmd_clippy() {
  local t0 rc=0
  cmd_fmt_check || rc=1
  t0=$(now)
  if cargo clippy --workspace --all-targets --color never -- -D warnings >"$LOG_DIR/clippy-linux.log" 2>&1; then
    line PASS clippy-linux "" "$t0"
  else
    grep -E '^(error|warning)' -A6 "$LOG_DIR/clippy-linux.log" | head -40
    line FAIL clippy-linux "log=$LOG_DIR/clippy-linux.log" "$t0"; rc=1
  fi
  t0=$(now)
  if cargo xwin clippy --workspace --target $TARGET --color never -- -D warnings >"$LOG_DIR/clippy-msvc.log" 2>&1; then
    line PASS clippy-msvc "" "$t0"
  else
    grep -E '^(error|warning)' -A6 "$LOG_DIR/clippy-msvc.log" | head -40
    line FAIL clippy-msvc "log=$LOG_DIR/clippy-msvc.log" "$t0"; rc=1
  fi
  return $rc
}

build_win() { # xwin build ($PROFILE) of both exes and hello; prints their sizes
  local t0; t0=$(now)
  if cargo xwin build --profile $PROFILE --target $TARGET -p shima -p shima-settings -p shima-example-hello --color never >"$LOG_DIR/xwin-build.log" 2>&1; then
    line PASS "${1:-build-win}" "shima.exe=$(stat -c %s "$WIN_EXE") shima-settings.exe=$(stat -c %s "$WIN_SETTINGS_EXE") hello.exe=$(stat -c %s "$WIN_HELLO_EXE")" "$t0"
  else
    grep -E '^error' -A8 "$LOG_DIR/xwin-build.log" | head -40
    line FAIL "${1:-build-win}" "log=$LOG_DIR/xwin-build.log" "$t0"; return 1
  fi
}

cmd_pc_stop() { # both exes are locked while they run
  local t0 out rc=0 stopped=() exe s; t0=$(now)
  for exe in "$PC_EXE" "$PC_SETTINGS_EXE"; do
    out=$($PC stop "$exe" 2>&1) || { echo "$out"; rc=1; }
    s=$(sed -n 's/.*stopped=\[\([^]]*\)\].*/\1/p' <<<"$out" | tail -1)
    [ -n "$s" ] && stopped+=("$s")
  done
  local list; list=$(IFS=,; echo "${stopped[*]:-}")
  if [ $rc -eq 0 ]; then line PASS pc-stop "stopped=[$list]" "$t0"; else line FAIL pc-stop "" "$t0"; fi
  return $rc
}

pc_push() { # $@ = local files -> <PC_ROOT>\shima (+ the daily-island pause helper every script uses)
  local t0 out; t0=$(now)
  if out=$($PC push "$@" tools/pc_daily.ps1 --to "$PC_SUBDIR" 2>&1); then
    line PASS pc-push "$(grep -o '[0-9.]* MB' <<<"$out" | tail -1 | tr -d ' ')" "$t0"
  else
    echo "$out"; line FAIL pc-push "" "$t0"; return 1
  fi
}

# The user's daily Shima, paused by the script (tools/pc_daily.ps1) so the dev island can start,
# must be back. A run that never reached its finally (timeout, early exit) is resumed here from
# the pause it recorded on the PC. $1 = the script's output; sets rc=1 when it isn't back.
daily_after() {
  local root="${WNL_PC_ROOT:-\$env:USERPROFILE\\Projects\\wnl-dev}" res
  res=$($PC exec "powershell -NoProfile -ExecutionPolicy Bypass -File \"$root\\$PC_SUBDIR\\pc_daily.ps1\" -DailyAction resume" 2>&1 | tr -d '\r' | grep '^DAILY')
  local all; all=$(printf '%s\n%s' "$(grep '^DAILY' <<<"$1")" "$res" | sed '/^$/d')
  if ! grep -q '^DAILY paused' <<<"$all"; then line PASS pc-daily-none "$(grep -m1 '^DAILY' <<<"$all" | sed 's/^DAILY //')" "$(now)"
  elif grep -q '^DAILY resumed .*back=True' <<<"$all"; then line PASS pc-daily-restored "$(grep '^DAILY resumed' <<<"$all" | tail -1 | sed 's/^DAILY //')" "$(now)"
  else echo "$all"; line FAIL pc-daily-restored "the daily Shima is not back" "$(now)"; rc=1; fi
}

cmd_pc_selftest() {
  local T0 t0 out rc=0; T0=$(now)
  build_win pc-build || return 1
  cmd_pc_stop || return 1
  pc_push "$WIN_EXE" "$WIN_SETTINGS_EXE" || return 1

  # A fresh folder per run (removed from the PC after the fetch), so no stale PNGs mix in.
  local name; name="selftest-$(date +%Y%m%d-%H%M%S)"
  t0=$(now)
  out=$($PC run --timeout 300 "$PC_EXE" --selftest "$name" 2>&1); local run_rc=$?
  if [ $run_rc -eq 0 ]; then line PASS pc-selftest-run "exit=0" "$t0"; else echo "$out" | tail -5; line FAIL pc-selftest-run "exit=$run_rc" "$t0"; rc=1; fi

  t0=$(now)
  if ! out=$($PC fetch "$PC_SUBDIR\\$name" --out "$CAPTURES" --remove 2>&1); then
    echo "$out"; line FAIL pc-fetch "" "$t0"; return 1
  fi
  local dir="$CAPTURES/$name"
  line PASS pc-fetch "dir=$dir pngs=$(find "$dir" -name '*.png' | wc -l)" "$t0"

  t0=$(now)
  local json="$dir/selftest.json"
  if [ ! -f "$json" ]; then
    [ -f "$dir/selftest-error.txt" ] && echo "ERROR $(cat "$dir/selftest-error.txt")"
    line FAIL pc-selftest "no selftest.json" "$T0"; return 1
  fi
  local summary result
  summary=$(jq -r '"result=\(.result) cases=\(.cases | length) cases_failed=[\(.cases_failed | join(","))] matrix=\(.matrix | length) matrix_failed=[\(.matrix_failed | join(","))] styles=\(.styles | length) styles_failed=[\(.styles_failed | join(","))] icon_font_installed=\(.icon_font_installed) svg_renderer=\(.svg_renderer) hostile_svgs_refused=\([.hostile_svgs[] | select(.pass)] | length)/\(.hostile_svgs | length) severity_glyphs=\(.severity_glyphs.crit_px)/\(.severity_glyphs.warn_px):\(.severity_glyphs.pass) clock_reads=[\([.clock_reads[] | "\(.locale)=\(.text):\(.pass)"] | join(","))] time_pictures=[\([.time_pictures[] | "\(.text):\(.pass)"] | join(","))] music_reads=[\([.music_reads[] | "\(.case | ltrimstr("live-")):\(.pass)"] | join(","))] max_render_ms=\([.cases[].render_ms, .matrix[].render_ms] | max)"' "$json")
  result=$(jq -r .result "$json")
  echo "SELFTEST $json"
  [ "$result" = PASS ] || rc=1
  if [ $rc -eq 0 ]; then line PASS pc-selftest "$summary" "$T0"; else line FAIL pc-selftest "$summary" "$T0"; fi
  return $rc
}

SHOWCASE=crates/shima-core/fixtures/showcase/showcase.json

cmd_pc_docs() {
  local T0 t0 out rc=0 ts; T0=$(now); ts=$(date +%Y%m%d-%H%M%S)
  build_win pc-build || return 1
  cmd_pc_stop || return 1
  pc_push "$WIN_EXE" "$SHOWCASE" || return 1
  local matrix="selftest-$ts" scenes="showcase-$ts" name
  t0=$(now)
  out=$($PC run --timeout 300 "$PC_EXE" --selftest "$matrix" 2>&1) || { echo "$out" | tail -5; rc=1; }
  out=$($PC run --timeout 300 "$PC_EXE" --selftest "$scenes" --showcase showcase.json 2>&1) || { echo "$out" | tail -5; rc=1; }
  if [ $rc -eq 0 ]; then line PASS pc-docs-run "exit=0" "$t0"; else line FAIL pc-docs-run "" "$t0"; fi
  t0=$(now)
  for name in "$matrix" "$scenes"; do
    out=$($PC fetch "$PC_SUBDIR\\$name" --out "$CAPTURES" --remove 2>&1) || { echo "$out"; line FAIL pc-fetch "$name" "$t0"; return 1; }
  done
  line PASS pc-fetch "dirs=$CAPTURES/{$matrix,$scenes} pngs=$(find "$CAPTURES/$matrix" "$CAPTURES/$scenes" -name '*.png' | wc -l)" "$t0"
  local m="$CAPTURES/$matrix/selftest.json" s="$CAPTURES/$scenes/showcase.json"
  for f in "$m" "$s"; do [ -f "$f" ] || { cat "$(dirname "$f")/selftest-error.txt" 2>/dev/null; line FAIL pc-docs "no $(basename "$f")" "$T0"; return 1; }; done
  local summary; summary=$(jq -r '"matrix=\(.result) cases_failed=[\(.cases_failed | join(","))] matrix_failed=[\(.matrix_failed | join(","))]"' "$m")
  summary="$summary $(jq -r '"showcase=\(.result) shots=\(.cases | length) shots_failed=[\(.cases_failed | join(","))] anim_frames=\([.animations[].frames | length] | add // 0) min_contrast=\([.cases[].min_contrast] | min)"' "$s")"
  [ "$(jq -r .result "$m")" = PASS ] && [ "$(jq -r .result "$s")" = PASS ] || rc=1
  if [ $rc -eq 0 ]; then line PASS pc-docs-selftest "$summary" "$T0"; else line FAIL pc-docs-selftest "$summary" "$T0"; return 1; fi
  [ "${DOCS_IMAGES:-1}" = 0 ] && return 0
  t0=$(now)
  local py=(python3)
  python3 -c 'import PIL' 2>/dev/null || py=(uv run --quiet --with pillow python3)
  if out=$("${py[@]}" tools/docs_images.py --matrix "$CAPTURES/$matrix" --showcase "$CAPTURES/$scenes" --out docs/images 2>&1); then
    echo "$out" | grep -E '^(IMAGE|TOTAL)'; line PASS docs-images "$(grep '^TOTAL' <<<"$out" | sed 's/^TOTAL //')" "$t0"
  else
    echo "$out" | tail -20; line FAIL docs-images "" "$t0"; rc=1
  fi
  return $rc
}

cmd_pc_measure() {
  local drv=warp a
  for a in "$@"; do
    case "$a" in hw|warp|both) drv=$a ;; dist) ;; *) echo "usage: ./dev.sh pc-measure [warp|hw|both] [dist]"; return 2 ;; esac
  done
  local T0 out rc=0; T0=$(now)
  build_win pc-build || return 1
  cmd_pc_stop || return 1
  $PC stop "$PC_SUBDIR\\measure-plugins\\hello\\hello.exe" >/dev/null 2>&1
  local src="$LOG_DIR/measure-plugins"
  rm -rf "$src"; mkdir -p "$src/hello"
  cp "$WIN_HELLO_EXE" examples/hello/shima-plugin.json examples/hello/icon.svg "$src/hello/"
  pc_push "$WIN_EXE" "$WIN_SETTINGS_EXE" tools/measure_island.ps1 || return 1
  $PC push "$src" --to "$PC_SUBDIR" >/dev/null 2>&1 || { line FAIL pc-push-plugin "" "$T0"; return 1; }
  # PC_ROOT lives in pc.py; the script path is spelled for PowerShell (no user name here).
  local root="${WNL_PC_ROOT:-\$env:USERPROFILE\\Projects\\wnl-dev}"
  local t0; t0=$(now)
  out=$($PC exec "powershell -NoProfile -ExecutionPolicy Bypass -File \"$root\\$PC_SUBDIR\\measure_island.ps1\" -Driver $drv -Plugins measure-plugins\\hello$(style_arg)" --timeout 600 2>&1) || rc=1
  echo "$out" > "$LOG_DIR/pc-measure.log"
  daily_after "$out"
  local results; results=$(grep '^RESULT {' <<<"$out" | sed 's/^RESULT /MEASURE /')
  [ -n "$results" ] && echo "$results"
  sed -n '/^REFRESH_HZ/,/^\[pc\]/p' <<<"$out" | grep -v '^\[pc\]' | sed '/^\s*$/d'
  local expected=1; [ "$drv" = both ] && expected=2
  local got; got=$(grep -c '^MEASURE' <<<"$results")
  local stolen; stolen=$(grep '^MEASURE' <<<"$results" | sed 's/^MEASURE //' | jq -r 'select(.took_foreground) | .driver' | paste -sd, -)
  # The island must report the driver it was asked for (warp = started with no flag).
  local wrong; wrong=$(grep '^MEASURE' <<<"$results" | sed 's/^MEASURE //' | jq -r 'select(.renderer != "d2d-dcomp-" + .driver) | "\(.driver):\(.renderer)"' | paste -sd, -)
  local left; left=$(grep -c '^KILLED' <<<"$out")
  # Idle = collapsed with the plugin running: nothing drawn (the plugin's pill doesn't change).
  local busy; busy=$(grep '^MEASURE' <<<"$results" | sed 's/^MEASURE //' | jq -r 'select(.idle_frames != 0 or .idle_animations != 0 or .plugins_running != 1) | "\(.driver):frames=\(.idle_frames)"' | paste -sd, -)
  [ -z "$busy" ] || rc=1
  local style; style=$(grep '^MEASURE' <<<"$results" | sed 's/^MEASURE //' | jq -r '.style' | sort -u | paste -sd, -)
  [ -z "${SHIMA_STYLE:-}" ] || [ "$style" = "$SHIMA_STYLE" ] || rc=1
  [ "$got" -eq "$expected" ] || rc=1
  [ -z "$stolen" ] || rc=1
  [ -z "$wrong" ] || rc=1
  local info="profile=$PROFILE style=$style drivers=$got/$expected renderer_mismatch=[${wrong}] took_foreground=[${stolen}] idle_not_zero=[${busy}] killed_after_quit=$left log=$LOG_DIR/pc-measure.log"
  if [ $rc -eq 0 ]; then line PASS pc-measure "$info" "$t0"; else line FAIL pc-measure "$info" "$t0"; fi
  return $rc
}

# Plugin folders for the host checks: hello, its crash-looping / hanging variants (same binary,
# manifest with entry args), hello-py and its flooding variant. $1 = destination, $2 = hello
# binary (Linux or .exe).
stage_plugins() {
  local dest=$1 bin=$2 v name args
  rm -rf "$dest"; mkdir -p "$dest"
  for v in 'hello|[]' 'hello-crashy|["--crash-after","0"]' 'hello-hang|["--hang-after","0"]'; do
    name=${v%%|*}; args=${v#*|}
    mkdir -p "$dest/$name"; cp "$bin" "$dest/$name/"
    jq --arg id "$name" --argjson args "$args" \
      '.id = $id | .name = $id | if ($args | length) > 0 then .entry = {command: .entry, args: $args} else . end' \
      examples/hello/shima-plugin.json >"$dest/$name/shima-plugin.json"
  done
  cp examples/hello/icon.svg "$dest/hello/"
  mkdir -p "$dest/hello-py"; cp examples/hello-py/main.py examples/hello-py/shima-plugin.json "$dest/hello-py/"
  mkdir -p "$dest/hello-flood"; cp examples/hello-py/main.py "$dest/hello-flood/"
  jq '.id = "hello-flood" | .name = "hello-flood" | .entry.args += ["--flood"]' examples/hello-py/shima-plugin.json >"$dest/hello-flood/shima-plugin.json"
  mkdir -p "$dest/hello-spam"; cp examples/hello-py/main.py "$dest/hello-spam/"
  jq '.id = "hello-spam" | .name = "hello-spam" | .entry.args += ["--spam"]' examples/hello-py/shima-plugin.json >"$dest/hello-spam/shima-plugin.json"
}

cmd_plugin_check() {
  local t0 rc=0 dir name out; t0=$(now)
  if ! cargo build -p shima -p shima-example-hello --color never >"$LOG_DIR/plugin-build.log" 2>&1; then
    grep -E '^error' -A8 "$LOG_DIR/plugin-build.log" | head -40; line FAIL plugin-build "log=$LOG_DIR/plugin-build.log" "$t0"; return 1
  fi
  line PASS plugin-build "" "$t0"
  stage_plugins "$LOG_DIR/plugins" "$TARGET_DIR/debug/hello"
  for dir in "$LOG_DIR/plugins/hello" examples/hello-py; do
    t0=$(now); name=$(basename "$dir")
    # --plugin-check cuts itself at 60 s; `timeout` is the backstop if that ever fails.
    out=$(timeout 120 "$TARGET_DIR/debug/shima" --plugin-check "$dir" 2>&1); local crc=$?
    echo "$out" >"$LOG_DIR/plugin-check-$name.log"
    local info; info="pass=$(grep -c '^PASS' <<<"$out") skip=$(grep -c '^SKIP' <<<"$out") fail=$(grep -c '^FAIL' <<<"$out")"
    if [ $crc -eq 0 ] && grep -q '^RESULT PASS' <<<"$out"; then
      line PASS "plugin-check-$name" "$info" "$t0"
    else
      grep -E '^FAIL' <<<"$out"; line FAIL "plugin-check-$name" "$info log=$LOG_DIR/plugin-check-$name.log" "$t0"; rc=1
    fi
  done
  return $rc
}

cmd_pc_plugins() {
  local T0 t0 out rc=0 n; T0=$(now)
  build_win pc-build || return 1
  cmd_pc_stop || return 1
  # Copies of hello.exe are locked while a previous run's plugins live (the Job normally kills them).
  for n in hello hello-crashy hello-hang; do $PC stop "$PC_SUBDIR\\plugins\\$n\\hello.exe" >/dev/null 2>&1; done
  stage_plugins "$LOG_DIR/pc-plugins" "$WIN_HELLO_EXE"
  pc_push "$WIN_EXE" tools/pc_plugins.ps1 || return 1
  t0=$(now)
  if out=$($PC push "$LOG_DIR"/pc-plugins/* --to "$PC_SUBDIR\\plugins" 2>&1); then line PASS pc-push-plugins "dirs=$(ls "$LOG_DIR/pc-plugins" | wc -l)" "$t0"
  else echo "$out"; line FAIL pc-push-plugins "" "$t0"; return 1; fi

  local root="${WNL_PC_ROOT:-\$env:USERPROFILE\\Projects\\wnl-dev}"
  local script="$root\\$PC_SUBDIR\\pc_plugins.ps1"
  t0=$(now)
  out=$($PC exec "powershell -NoProfile -ExecutionPolicy Bypass -File \"$script\"" --timeout 150 2>&1 | tr -d '\r')
  echo "$out" >"$LOG_DIR/pc-plugins.log"
  if grep -q '^\[pc\] exec exit=124' <<<"$out"; then
    # enishi's timeout kills only the shell it started: the script would keep running orphaned
    # (its `finally` only at its natural end) with the island on screen. Stop both now; killing
    # shima.exe closes its Job handles, which kills every plugin (KILL_ON_JOB_CLOSE).
    $PC exec "Get-CimInstance Win32_Process -Filter \"Name='powershell.exe'\" | Where-Object { \$_.CommandLine -like \"*$script*\" } | ForEach-Object { Stop-Process -Id \$_.ProcessId -Force; \"CLEANUP script pid=\$(\$_.ProcessId)\" }" 2>&1 | tr -d '\r' | grep '^CLEANUP'
    $PC stop "$PC_EXE" --force 2>&1 | tail -1
    daily_after "$out"
    line FAIL pc-plugins-run "exec timed out; script and island stopped log=$LOG_DIR/pc-plugins.log" "$t0"; return 1
  fi
  daily_after "$out"
  local polls; polls=$(grep '^POLL ' <<<"$out")
  if [ -z "$polls" ]; then echo "$out" | tail -20; line FAIL pc-plugins-run "no POLL lines log=$LOG_DIR/pc-plugins.log" "$t0"; return 1; fi
  line PASS pc-plugins-run "$(grep -o '^STARTED.*' <<<"$out") polls=$(wc -l <<<"$polls")" "$t0"
  # One JSON object per poll: {t, q = pipe answer ms, m = island private KiB, plugins by id}.
  local js; js=$(sed -E 's/^POLL t_ms=([0-9]+) pipe_ms=([0-9]+) private_kb=([0-9]+) (.*)$/{"t":\1,"q":\2,"m":\3,"p":\4}/' <<<"$polls" | jq -s '[.[] | {t, q, m, p: (.p | map({key: .id, value: .}) | from_entries)}]')
  local last; last=$(jq '.[-1].p' <<<"$js")
  step() { # $1 = name, $2 = jq condition on $last, $3 = jq detail on $last
    local ok info; ok=$(jq -r "$2" <<<"$last"); info=$(jq -r "$3" <<<"$last")
    if [ "$ok" = true ]; then line PASS "$1" "$info" "$(now)"; else line FAIL "$1" "$info" "$(now)"; rc=1; fi
  }
  # hello ticks only while its page is on screen (hostVisibility): collapsed, it publishes once.
  step pc-plugin-hello ".hello.state == \"Running\" and .hello.view_rev >= 1 and .hello.restarts == 0 and .hello.visible == false" \
    "\"state=\(.hello.state) rev=\(.hello.view_rev) restarts=\(.hello.restarts) visible=\(.hello.visible) pid=\(.hello.pid)\""
  local failed_at; failed_at=$(jq '[.[] | select(.p["hello-crashy"].state == "Failed") | .t] | first // -1' <<<"$js")
  step pc-plugin-crashy ".[\"hello-crashy\"].state == \"Failed\" and .[\"hello-crashy\"].restarts == 4 and $failed_at >= 15000" \
    "\"state=\(.[\"hello-crashy\"].state) restarts=\(.[\"hello-crashy\"].restarts) last_backoff_ms=\(.[\"hello-crashy\"].last_backoff_ms) failed_at_ms=$failed_at last_error=\(.[\"hello-crashy\"].last_error | @json)\""
  step pc-plugin-hang ".[\"hello-hang\"].restarts >= 1 and (.[\"hello-hang\"].last_error // \"\" | startswith(\"Hung\"))" \
    "\"state=\(.[\"hello-hang\"].state) restarts=\(.[\"hello-hang\"].restarts) last_error=\(.[\"hello-hang\"].last_error | @json)\""
  # The pipe thread answers from what the UI thread publishes after each plugin event: answers
  # all along and a flood plugin that went through Hung prove the UI thread never stalled.
  local pipe_max; pipe_max=$(jq '[.[].q] | max' <<<"$js")
  step pc-plugin-flood ".[\"hello-flood\"].restarts >= 1 and (.[\"hello-flood\"].last_error // \"\" | startswith(\"Hung (stdin\")) and $pipe_max < 1000" \
    "\"state=\(.[\"hello-flood\"].state) restarts=\(.[\"hello-flood\"].restarts) last_error=\(.[\"hello-flood\"].last_error | @json) pipe_max_ms=$pipe_max polls=$(wc -l <<<"$polls")\""
  # hello-spam reads stdin but floods `log`: throttled by the input budget, then restarted as
  # Flooding, while the pipe kept answering and the island's memory stayed flat.
  local mem_max; mem_max=$(jq '[.[].m] | max' <<<"$js")
  step pc-plugin-spam ".[\"hello-spam\"].restarts >= 1 and (.[\"hello-spam\"].last_error // \"\" | startswith(\"Flooding\")) and $pipe_max < 1000 and $mem_max < 49152" \
    "\"state=\(.[\"hello-spam\"].state) restarts=\(.[\"hello-spam\"].restarts) last_error=\(.[\"hello-spam\"].last_error | @json) pipe_max_ms=$pipe_max island_private_max_kb=$mem_max\""
  local py0; py0=$(jq '[.[] | .p["hello-py"].view_rev // 0] | map(select(. > 0)) | first // 0' <<<"$js")
  step pc-plugin-py ".[\"hello-py\"].state == \"Running\" and .[\"hello-py\"].view_rev > $py0" \
    "\"state=\(.[\"hello-py\"].state) rev=$py0->\(.[\"hello-py\"].view_rev) alerts=\(.[\"hello-py\"].alerts | @json)\""
  local chk; chk=$(grep '^CHECK ' <<<"$out" | sed 's/^CHECK //')
  if grep -q '^RESULT PASS' <<<"$chk"; then line PASS pc-plugin-check-win "pass=$(grep -c '^PASS' <<<"$chk")" "$(now)"
  else echo "$chk"; line FAIL pc-plugin-check-win "" "$(now)"; rc=1; fi
  local quit left fg killed
  quit=$(grep -o '^QUIT.*' <<<"$out"); left=$(grep -o '^LEFT.*' <<<"$out"); fg=$(grep -o '^FOREGROUND.*' <<<"$out")
  killed=$(grep -c '^KILLED' <<<"$out")
  if grep -q 'exited=True' <<<"$quit" && grep -q 'pids=\[\]' <<<"$left" && grep -q 'taken=False' <<<"$fg" && [ "$killed" -eq 0 ]; then
    line PASS pc-plugins-quit "${quit#QUIT } ${left#LEFT } foreground_${fg#FOREGROUND } killed=$killed" "$(now)"
  else
    line FAIL pc-plugins-quit "${quit:-no QUIT} ${left:-no LEFT} ${fg:-no FOREGROUND} killed=$killed" "$(now)"; rc=1
  fi
  echo "PLUGINS $(jq -c '.[-1].p | map_values({state, restarts, view_rev, alerts})' <<<"$js")"
  grep -E '^(ISLAND|PLUGIN_MEM|CHECK_DONE)' <<<"$out"
  if [ $rc -eq 0 ]; then line PASS pc-plugins "log=$LOG_DIR/pc-plugins.log" "$T0"; else line FAIL pc-plugins "log=$LOG_DIR/pc-plugins.log" "$T0"; fi
  return $rc
}

cmd_pc_consent() {
  local T0 t0 out rc=0; T0=$(now)
  build_win pc-build || return 1
  cmd_pc_stop || return 1
  local src="$LOG_DIR/consent-src"
  rm -rf "$src"; mkdir -p "$src/hello" "$src/hello-probe"
  cp "$WIN_HELLO_EXE" "$src/hello/"
  # A required secret: approved, hello waits for it (NeedsSettings) instead of failing.
  jq '.settings.required = ["token"]' examples/hello/shima-plugin.json >"$src/hello/shima-plugin.json"
  # A plugin that tries to drive the island through its control pipe.
  cp examples/hello-py/main.py "$src/hello-probe/"
  jq '.id = "hello-probe" | .name = "hello-probe" | .entry.args += ["--probe-control-pipe"]' examples/hello-py/shima-plugin.json >"$src/hello-probe/shima-plugin.json"
  pc_push "$WIN_EXE" "$WIN_SETTINGS_EXE" tools/pc_consent.ps1 || return 1
  t0=$(now)
  if out=$($PC push "$src" --to "$PC_SUBDIR" 2>&1); then line PASS pc-push-plugin "hello hello-probe" "$t0"
  else echo "$out"; line FAIL pc-push-plugin "" "$t0"; return 1; fi

  local root="${WNL_PC_ROOT:-\$env:USERPROFILE\\Projects\\wnl-dev}"
  local script="$root\\$PC_SUBDIR\\pc_consent.ps1"
  t0=$(now)
  out=$($PC exec "powershell -NoProfile -ExecutionPolicy Bypass -File \"$script\"" --timeout 180 2>&1 | tr -d '\r')
  echo "$out" >"$LOG_DIR/pc-consent.log"
  if grep -q '^\[pc\] exec exit=124' <<<"$out"; then
    # The orphaned script would keep the island on screen and never reach its finally: stop it,
    # the island (its Job handles kill hello) and remove the throwaway data folder.
    $PC exec "Get-CimInstance Win32_Process -Filter \"Name='powershell.exe'\" | Where-Object { \$_.CommandLine -like \"*$script*\" } | ForEach-Object { Stop-Process -Id \$_.ProcessId -Force; \"CLEANUP script pid=\$(\$_.ProcessId)\" }" 2>&1 | tr -d '\r' | grep '^CLEANUP'
    $PC stop "$PC_EXE" --force 2>&1 | tail -1
    $PC fetch "$PC_SUBDIR\\consent-run" --out "$LOG_DIR/consent-run-leftover" --remove 2>&1 | tail -1
    daily_after "$out"
    line FAIL pc-consent-run "exec timed out; script, island and data removed log=$LOG_DIR/pc-consent.log" "$t0"; return 1
  fi
  daily_after "$out"
  grep -q '^STARTED' <<<"$out" || { echo "$out" | tail -20; line FAIL pc-consent-run "no STARTED log=$LOG_DIR/pc-consent.log" "$t0"; return 1; }
  line PASS pc-consent-run "$(grep -o '^STARTED.*' <<<"$out")" "$t0"
  check pc-consent-orphan ORPHAN 'first_approve=True record_kept=True state=Pending consent=pending'
  check pc-consent-pipe-denied PROBE_PIPE 'ok=True approved=True lines=3 denied=3 island_alive=True hello_state=Pending settings_pipe=True'
  # A pipe squatter gets nothing from a settings launch, which opens its own window.
  check pc-consent-settings-squatter SQUAT 'connected=True bytes_to_squatter=0 own_window=True'
  check pc-consent-pending PENDING 'state=Pending consent=pending pid= running_hello=0$'
  check pc-consent-refused-cli REFUSED_APPROVE 'exit=2 data_dir_hint=True fake_profile_written=False consent=pending'
  check pc-consent-refused-dev-plugin REFUSED_PLUGIN 'exit=2 dev_hint=True island_alive=True running_hello=0'
  check pc-consent-approve APPROVE '^APPROVE OK approve hello hash=[0-9a-f]{64} island=applied'
  check pc-consent-needs-settings NEEDS 'ok=True state=NeedsSettings consent=approved pid= restarts=0 running_hello=0 last_error=token: Required'
  check pc-consent-secret SECRET 'ok=True state=Running pid=[0-9]+ restarts=0 greeting_default=True shown_yes=True value_in_view=False logs=[1-9][0-9]* value_in_logs=0 blob_bytes=[0-9]+ plaintext_in_blob=False'
  check pc-consent-hotreload HOTRELOAD 'ok=True shown=True pid_same=True restarts=0 hot_reload=True'
  check pc-consent-changed CHANGED 'ok=True reload=\{"ok":true,"cmd":"reload"\} state=Pending consent=changed pid= old_pid_alive=False running_hello=0'
  check pc-consent-toctou TOCTOU 'exit=1 refused=True hash_known=True state=Pending consent=changed'
  check pc-consent-reapproved REAPPROVED 'ok=True state=Running consent=approved pid=[0-9]+'
  check pc-consent-quit QUIT 'exited=True'
  check pc-consent-left LEFT 'pids=\[\] probes=0'
  check pc-consent-focus FOREGROUND 'taken=False'
  check pc-consent-cleanup CLEANUP 'data_removed=True'
  if grep -q '^KILLED' <<<"$out"; then grep '^KILLED' <<<"$out"; line FAIL pc-consent-killed "" "$(now)"; rc=1; fi
  if [ $rc -eq 0 ]; then line PASS pc-consent "log=$LOG_DIR/pc-consent.log" "$T0"; else line FAIL pc-consent "log=$LOG_DIR/pc-consent.log" "$T0"; fi
  return $rc
}

cmd_pc_island() {
  local T0 t0 out rc=0 n; T0=$(now)
  build_win pc-build || return 1
  cmd_pc_stop || return 1
  for n in hello hello-fresh hello-crashy hello-lazy; do $PC stop "$PC_SUBDIR\\plugins\\$n\\hello.exe" >/dev/null 2>&1; done
  local src="$LOG_DIR/island-plugins"
  stage_plugins "$src" "$WIN_HELLO_EXE"
  rm -rf "$src/hello-hang" "$src/hello-flood" "$src/hello-spam"
  # hello-py swaps its two buttons on a click: the click-by-position check.
  jq '.entry.args += ["--swap-buttons"]' examples/hello-py/shima-plugin.json >"$src/hello-py/shima-plugin.json"
  # Same program, new bytes: the antivirus holds its first start inside CreateProcessW.
  mkdir -p "$src/hello-fresh"
  cp "$WIN_HELLO_EXE" examples/hello/icon.svg "$src/hello-fresh/"
  head -c 4096 /dev/urandom >>"$src/hello-fresh/hello.exe"
  jq '.id = "hello-fresh" | .name = "Hello (nuevo)"' examples/hello/shima-plugin.json >"$src/hello-fresh/shima-plugin.json"
  # Installed (not --plugin) so shima-settings lists it; started on demand, waits for its secret.
  mkdir -p "$src/hello-lazy"
  cp "$WIN_HELLO_EXE" "$src/hello-lazy/"
  jq '.id = "hello-lazy" | .name = "Hello Lazy" | .activation = "onDemand" | .settings.required = ["token"]' examples/hello/shima-plugin.json >"$src/hello-lazy/shima-plugin.json"
  pc_push "$WIN_EXE" "$WIN_SETTINGS_EXE" tools/pc_island.ps1 || return 1
  t0=$(now)
  if out=$($PC push "$src"/* --to "$PC_SUBDIR\\plugins" 2>&1); then line PASS pc-push-plugins "dirs=$(ls "$src" | wc -l)" "$t0"
  else echo "$out"; line FAIL pc-push-plugins "" "$t0"; return 1; fi

  local root="${WNL_PC_ROOT:-\$env:USERPROFILE\\Projects\\wnl-dev}"
  local script="$root\\$PC_SUBDIR\\pc_island.ps1"
  t0=$(now)
  out=$($PC exec "powershell -NoProfile -ExecutionPolicy Bypass -File \"$script\"$(style_arg)" --timeout 240 2>&1 | tr -d '\r')
  local log="$LOG_DIR/pc-island.log"
  echo "$out" >"$log"
  if grep -q '^\[pc\] exec exit=124' <<<"$out"; then
    # The orphaned script would keep the island on screen (see pc-plugins): stop both now.
    $PC exec "Get-CimInstance Win32_Process -Filter \"Name='powershell.exe'\" | Where-Object { \$_.CommandLine -like \"*$script*\" } | ForEach-Object { Stop-Process -Id \$_.ProcessId -Force; \"CLEANUP script pid=\$(\$_.ProcessId)\" }" 2>&1 | tr -d '\r' | grep '^CLEANUP'
    $PC stop "$PC_EXE" --force 2>&1 | tail -1
    $PC stop "$PC_SETTINGS_EXE" --force 2>&1 | tail -1
    $PC fetch "$PC_SUBDIR\\island-run" --out "$LOG_DIR/island-run-leftover" --remove 2>&1 | tail -1
    daily_after "$out"
    line FAIL pc-island-run "exec timed out; script, island and data removed log=$log" "$t0"; return 1
  fi
  daily_after "$out"
  grep -q '^STARTED' <<<"$out" || { grep -v '^CAP|' <<<"$out" | tail -20; line FAIL pc-island-run "no STARTED log=$log" "$t0"; return 1; }
  line PASS pc-island-run "$(grep -o '^STARTED.*' <<<"$out")" "$t0"
  check_style pc-island
  check pc-island-spawn SPAWN 'fresh_state=Running spawn_ms=[0-9]+ ui_pipe_max_ms=([0-9]{1,2}|[1-9][0-9]{2}) '
  check pc-island-failed-alert FAILED_ALERT 'shown=True state=Failed alerts=0 mute_control=False dismiss_control=True'
  check pc-island-owner OWNER 'owner=hello mode=pill'
  check pc-island-idle IDLE 'frames=0 animations=0 mode=pill'
  # Hover intent: a pass opens nothing and starts no onDemand plugin; a rest opens after the
  # system hover time; leaving keeps it open for the grace, then closes it.
  check pc-island-hover-pass HOVER_PASS 'mode=pill animations=0 lazy=Stopped'
  check pc-island-hover-rest HOVER_REST 'mode=page rest_ms=([3-9][0-9]{2}|[1-2][0-9]{3}) lazy=NeedsSettings'
  check pc-island-hover-leave HOVER_LEAVE 'in_grace=page closed=True'
  # The gear opens one settings window; the "Falta configurar" alert hands its plugin to it.
  check pc-island-settings SETTINGS 'gear=\[settings\] alert=\[settings --open hello-lazy\] running=1 same_window=True selected=True'
  check pc-island-visible VISIBLE 'tab=hello hello_visible=True rev=([0-9]+)->'
  check pc-island-invoke INVOKE 'effect=invoke hello hello.reset counter_reset=True'
  # Clicks resolve by position: the same spot clicks what moved under it.
  check pc-island-click-position CLICK_POS 'first=\[invoke hello-py swap\] moved=True second=\[invoke hello-py reset\]'
  # Not a registered protocol on the PC: reported in the dry run (refused for real).
  check pc-island-scheme SCHEME 'first=redraw/confirm cancel=redraw/page open=\[dry:open_uri shima-demo://hello remembered=true registered=false\] again=\[dry:open_uri shima-demo://hello remembered=false registered=false\] mode=page'
  check pc-island-copy COPY 'effect=\[dry:copy [0-9]+ bytes sensitive=false\]'
  check pc-island-banner BANNER 'crit=@dev/demo/banner mute_control=False dismiss=\[dismiss @dev/demo\] after=pill/ mute=\[mute hello/demo2 OneHour\] end=pill'
  # The HIGH finding: A's mute menu open, B takes the banner, a click where "Siempre" was.
  check pc-island-banner-swap BANNER_SWAP 'banner=hello/swapb tap=\[ignored: the surface just changed under the pointer\] menu_open=False muted_b=False alive=True'
  check pc-island-hold HOLD 'back=hello/swapa hovered_7s=hello/swapa gone_after_leave=True .* ready=True dismiss=\[dismiss hello/swapb\]'
  check pc-island-quit QUIT 'exited=True'
  check pc-island-left LEFT 'pids=\[\]'
  check pc-island-focus FOREGROUND 'taken=False'
  if grep -q '^KILLED' <<<"$out"; then grep '^KILLED' <<<"$out"; line FAIL pc-island-killed "" "$(now)"; rc=1; fi
  if grep -q '^SKIPPED capture=.* music_enabled' <<<"$out"; then line FAIL pc-island-music-off "$(grep -c '^SKIPPED capture=.* music_enabled' <<<"$out") captures skipped: music not disabled" "$(now)"; rc=1; fi
  # The VISIBLE line's revs: hello publishes while its page is on screen, and only then.
  local revs; revs=$(grep -o 'rev=[0-9]*->[0-9]*' <<<"$(grep '^VISIBLE' <<<"$out")")
  local r0=${revs#rev=}; r0=${r0%->*}; local r1=${revs##*->}
  if [ -n "$revs" ] && [ "$r1" -gt "$r0" ]; then line PASS pc-island-ticks-visible "$revs" "$(now)"; else line FAIL pc-island-ticks-visible "${revs:-none}" "$(now)"; rc=1; fi
  t0=$(now)
  local caps="$CAPTURES/island-$(date +%Y%m%d-%H%M%S)"
  local copy; copy=$(pc_env SHIMA_CAPTURE_COPY_DIR)
  local saved; saved=$(python3 tools/mask_capture.py "$log" "$caps" ${copy:+"$copy"} 2>&1)
  if grep -q '^CAPTURE' <<<"$saved"; then line PASS pc-island-captures "pngs=$(grep -c "^CAPTURE $caps" <<<"$saved") dir=$caps" "$t0"
  else echo "$saved"; line FAIL pc-island-captures "" "$t0"; rc=1; fi
  if [ $rc -eq 0 ]; then line PASS pc-island "log=$log" "$T0"; else line FAIL pc-island "log=$log" "$T0"; fi
  return $rc
}

cmd_pc_page() {
  local T0 t0 out rc=0 n; T0=$(now)
  build_win pc-build || return 1
  cmd_pc_stop || return 1
  $PC stop "$PC_SUBDIR\\plugins\\hello\\hello.exe" >/dev/null 2>&1
  local src="$LOG_DIR/page-plugins"
  rm -rf "$src"; mkdir -p "$src/hello"
  cp "$WIN_HELLO_EXE" examples/hello/icon.svg examples/hello/shima-plugin.json "$src/hello/"
  for n in steady flap; do
    mkdir -p "$src/hello-$n"; cp examples/hello-py/main.py "$src/hello-$n/"
    jq --arg n "$n" '.id = "hello-\($n)" | .name = "hello-\($n)" | .entry.args += ["--\($n)"]' examples/hello-py/shima-plugin.json >"$src/hello-$n/shima-plugin.json"
  done
  pc_push "$WIN_EXE" "$WIN_SETTINGS_EXE" tools/pc_page.ps1 || return 1
  t0=$(now)
  if out=$($PC push "$src"/* --to "$PC_SUBDIR\\plugins" 2>&1); then line PASS pc-push-plugins "dirs=$(ls "$src" | wc -l)" "$t0"
  else echo "$out"; line FAIL pc-push-plugins "" "$t0"; return 1; fi

  local root="${WNL_PC_ROOT:-\$env:USERPROFILE\\Projects\\wnl-dev}"
  local script="$root\\$PC_SUBDIR\\pc_page.ps1"
  t0=$(now)
  out=$($PC exec "powershell -NoProfile -ExecutionPolicy Bypass -File \"$script\"$(style_arg)" --timeout 170 2>&1 | tr -d '\r')
  local log="$LOG_DIR/pc-page.log"
  echo "$out" >"$log"
  if grep -q '^\[pc\] exec exit=124' <<<"$out"; then
    $PC exec "Get-CimInstance Win32_Process -Filter \"Name='powershell.exe'\" | Where-Object { \$_.CommandLine -like \"*$script*\" } | ForEach-Object { Stop-Process -Id \$_.ProcessId -Force; \"CLEANUP script pid=\$(\$_.ProcessId)\" }" 2>&1 | tr -d '\r' | grep '^CLEANUP'
    $PC stop "$PC_EXE" --force 2>&1 | tail -1
    $PC fetch "$PC_SUBDIR\\page-run" --out "$LOG_DIR/page-run-leftover" --remove 2>&1 | tail -1
    daily_after "$out"
    line FAIL pc-page-run "exec timed out; script, island and data removed log=$log" "$t0"; return 1
  fi
  daily_after "$out"
  grep -q '^STARTED' <<<"$out" || { echo "$out" | tail -20; line FAIL pc-page-run "no STARTED log=$log" "$t0"; return 1; }
  line PASS pc-page-run "$(grep -o '^STARTED.*' <<<"$out")" "$t0"
  check pc-page-started STARTED 'plugins_running=True'
  check_style pc-page
  check pc-page-leave-banner LEAVE_BANNER 'click=\[expand\]/page closed=True mode=(banner|pill)'
  if grep -q '^SKIP cursor_over_island' <<<"$out"; then
    # The island reads the real cursor after each shape change: the user's resting pointer would
    # take the pinned page as the mouse's.
    line SKIP pc-page-pinned "cursor_over_island: leave the mouse away from the island and rerun" "$(now)"
  else
    check pc-page-pinned PINNED 'mode=page tab=hello-steady'
    check pc-page-pinned-leave PINNED_LEAVE 'closed=True mode=pill'
    check pc-page-steady STEADY 'revs=[1-9][0-9]* frames=0 animations=0 heights=[0-9]+ tab=hello-steady mode=page'
    check pc-page-flap FLAP 'revs=[1-9][0-9]* frames=[1-9][0-9]* animations=0 heights=[0-9]+,[0-9]+ tab=hello-flap mode=page'
    check pc-page-tick TICK 'revs=[1-9][0-9]* frames=[1-9][0-9]* animations=0 heights=[0-9]+ tab=hello mode=page'
  fi
  check pc-page-quit QUIT 'exited=True'
  check pc-page-left LEFT 'pids=\[\]'
  check pc-page-focus FOREGROUND 'taken=False'
  if grep -q '^KILLED' <<<"$out"; then grep '^KILLED' <<<"$out"; line FAIL pc-page-killed "" "$(now)"; rc=1; fi
  if [ $rc -eq 0 ]; then line PASS pc-page "log=$log" "$T0"; else line FAIL pc-page "log=$log" "$T0"; fi
  return $rc
}

cmd_pc_clock() {
  local T0 t0 out rc=0; T0=$(now)
  build_win pc-build || return 1
  cmd_pc_stop || return 1
  $PC stop "$PC_SUBDIR\\plugins\\hello\\hello.exe" >/dev/null 2>&1
  local src="$LOG_DIR/clock-plugins"
  rm -rf "$src"; mkdir -p "$src/hello"
  cp "$WIN_HELLO_EXE" examples/hello/shima-plugin.json examples/hello/icon.svg "$src/hello/"
  pc_push "$WIN_EXE" "$WIN_SETTINGS_EXE" tools/pc_clock.ps1 || return 1
  t0=$(now)
  if out=$($PC push "$src"/* --to "$PC_SUBDIR\\plugins" 2>&1); then line PASS pc-push-plugins "hello" "$t0"
  else echo "$out"; line FAIL pc-push-plugins "" "$t0"; return 1; fi
  local root="${WNL_PC_ROOT:-\$env:USERPROFILE\\Projects\\wnl-dev}"
  local script="$root\\$PC_SUBDIR\\pc_clock.ps1"
  t0=$(now)
  out=$($PC exec "powershell -NoProfile -ExecutionPolicy Bypass -File \"$script\"" --timeout 300 2>&1 | tr -d '\r')
  local log="$LOG_DIR/pc-clock.log"
  echo "$out" >"$log"
  if grep -q '^\[pc\] exec exit=124' <<<"$out"; then
    # The orphaned script would keep the island on screen (see pc-plugins): stop both now.
    $PC exec "Get-CimInstance Win32_Process -Filter \"Name='powershell.exe'\" | Where-Object { \$_.CommandLine -like \"*$script*\" } | ForEach-Object { Stop-Process -Id \$_.ProcessId -Force; \"CLEANUP script pid=\$(\$_.ProcessId)\" }" 2>&1 | tr -d '\r' | grep '^CLEANUP'
    $PC stop "$PC_EXE" --force 2>&1 | tail -1
    $PC fetch "$PC_SUBDIR\\clock-run" --out "$LOG_DIR/clock-run-leftover" --remove 2>&1 | tail -1
    daily_after "$out"
    line FAIL pc-clock-run "exec timed out; script, island and data removed log=$log" "$t0"; return 1
  fi
  daily_after "$out"
  grep -q '^STARTED' <<<"$out" || { grep -v '^CAP|' <<<"$out" | tail -20; line FAIL pc-clock-run "no STARTED log=$log" "$t0"; return 1; }
  line PASS pc-clock-run "$(grep -o '^STARTED.*' <<<"$out")" "$t0"
  check pc-clock-prepare CHECK 'approve=True clock_check_picture=.+'
  check pc-clock-owner OWNER 'owner=hello clock=Running/builtin/builtin=True clock_pid= ranks=hello:1,clock:2'
  check pc-clock-rank RANK 'before=hello/ranka move=\[OK move clock up island=applied\] after=clock/rankb left= order=clock:1,hello:2'
  check pc-clock-text CLOCK 'owner=clock .* same=True'
  check pc-clock-page PAGE 'tab=clock time=\[.+\] date=\[.+\]'
  # One frame per minute boundary crossed, each a timer frame drawn within 250 ms of :00, none between.
  local f; f=$(grep '^FRAMES' <<<"$out" | tail -1)
  local frames bounds timer maxoff anims
  frames=$(sed -n 's/.* frames=\([0-9]*\) .*/\1/p' <<<"$f"); bounds=$(sed -n 's/.* boundaries=\([0-9]*\) .*/\1/p' <<<"$f")
  timer=$(sed -n 's/.* timer_frames=\([0-9]*\) .*/\1/p' <<<"$f"); maxoff=$(sed -n 's/.* max_offset_ms=\([0-9]*\) .*/\1/p' <<<"$f")
  anims=$(sed -n 's/.* animations=\([0-9]*\) .*/\1/p' <<<"$f")
  if [ -n "$frames" ] && [ "$frames" -ge 2 ] && [ "$frames" = "$bounds" ] && [ "$frames" = "$timer" ] && [ "${maxoff:-9999}" -lt 250 ] && [ "$anims" = 0 ] && grep -q 'due_aligned=True' <<<"$f"; then
    line PASS pc-clock-frames "${f#FRAMES }" "$(now)"
  else line FAIL pc-clock-frames "${f:-no FRAMES line}" "$(now)"; rc=1; fi
  check pc-clock-sim SIM 'events=3 frames=0 due_aligned=True due_in_ms=[0-9]+'
  check pc-clock-empty EMPTY 'owner= mode=pill disable=\[OK disable clock island=applied\] box=pill/empty label=Shima timer_due=$'
  check pc-clock-quit QUIT 'exited=True'
  check pc-clock-left LEFT 'pids=\[\]'
  check pc-clock-focus FOREGROUND 'taken=False'
  check pc-clock-cleanup CLEANUP 'data_removed=True'
  if grep -q '^KILLED' <<<"$out"; then grep '^KILLED' <<<"$out"; line FAIL pc-clock-killed "" "$(now)"; rc=1; fi
  if grep -q '^SKIPPED capture=.* music_enabled' <<<"$out"; then line FAIL pc-clock-music-off "$(grep -c '^SKIPPED capture=.* music_enabled' <<<"$out") captures skipped: music not disabled" "$(now)"; rc=1; fi
  t0=$(now)
  local caps="$CAPTURES/clock-$(date +%Y%m%d-%H%M%S)"
  local copy; copy=$(pc_env SHIMA_CAPTURE_COPY_DIR)
  local saved; saved=$(python3 tools/mask_capture.py "$log" "$caps" ${copy:+"$copy"} 2>&1)
  if grep -q '^CAPTURE' <<<"$saved"; then line PASS pc-clock-captures "pngs=$(grep -c "^CAPTURE $caps" <<<"$saved") dir=$caps" "$t0"
  else echo "$saved"; line FAIL pc-clock-captures "" "$t0"; rc=1; fi
  if [ $rc -eq 0 ]; then line PASS pc-clock "log=$log" "$T0"; else line FAIL pc-clock "log=$log" "$T0"; fi
  return $rc
}

cmd_pc_music() {
  local T0 t0 out rc=0; T0=$(now)
  build_win pc-build || return 1
  t0=$(now)
  if cargo xwin build --profile $PROFILE --target $TARGET -p shima-smtc-fixture --color never >"$LOG_DIR/xwin-fixture.log" 2>&1; then
    line PASS pc-build-fixture "shima-smtc-fixture.exe=$(stat -c %s "$TARGET_DIR/$TARGET/$PROFILE/shima-smtc-fixture.exe")" "$t0"
  else grep -E '^error' -A8 "$LOG_DIR/xwin-fixture.log" | head -40; line FAIL pc-build-fixture "log=$LOG_DIR/xwin-fixture.log" "$t0"; return 1; fi
  cmd_pc_stop || return 1
  $PC stop "$PC_SUBDIR\\shima-smtc-fixture.exe" >/dev/null 2>&1
  pc_push "$WIN_EXE" "$WIN_SETTINGS_EXE" "$TARGET_DIR/$TARGET/$PROFILE/shima-smtc-fixture.exe" tools/pc_music.ps1 || return 1
  local root="${WNL_PC_ROOT:-\$env:USERPROFILE\\Projects\\wnl-dev}"
  local script="$root\\$PC_SUBDIR\\pc_music.ps1"
  t0=$(now)
  out=$($PC exec "powershell -NoProfile -ExecutionPolicy Bypass -File \"$script\"" --timeout 240 2>&1 | tr -d '\r')
  local log="$LOG_DIR/pc-music.log"
  echo "$out" >"$log"
  if grep -q '^\[pc\] exec exit=124' <<<"$out"; then
    # The orphaned script would keep the island and the fixture running (see pc-plugins).
    $PC exec "Get-CimInstance Win32_Process -Filter \"Name='powershell.exe'\" | Where-Object { \$_.CommandLine -like \"*$script*\" } | ForEach-Object { Stop-Process -Id \$_.ProcessId -Force; \"CLEANUP script pid=\$(\$_.ProcessId)\" }" 2>&1 | tr -d '\r' | grep '^CLEANUP'
    $PC stop "$PC_SUBDIR\\shima-smtc-fixture.exe" --force 2>&1 | tail -1
    $PC stop "$PC_EXE" --force 2>&1 | tail -1
    $PC fetch "$PC_SUBDIR\\music-run" --out "$LOG_DIR/music-run-leftover" --remove 2>&1 | tail -1
    daily_after "$out"
    line FAIL pc-music-run "exec timed out; script, fixture, island and data removed log=$log" "$t0"; return 1
  fi
  daily_after "$out"
  grep -q '^STARTED' <<<"$out" || { grep -v '^CAP|' <<<"$out" | tail -20; line FAIL pc-music-run "no STARTED log=$log" "$t0"; return 1; }
  line PASS pc-music-run "$(grep -o '^STARTED.*' <<<"$out")" "$t0"
  check pc-music-fixture FIXTURE 'ready=\[READY pid=[0-9]+ aumid=Shima.SmtcFixture\] setup=\[OK track 1;OK art on;OK buttons 1 1;OK timeline 10 180;OK play\]'
  check pc-music-shown SHOWN 'fixture=True id=np[0-9]+ playing=True art=True pill=True pill_art=True pause_glyph=False app=Shima.SmtcFixture controls=True,True,True position=[0-9.,]+ duration=180'
  check pc-music-owner OWNER 'owner=music mode=pill'
  check pc-music-idle-playing IDLE_PLAYING 'frames=0 animations=0 mode=pill'
  # A track change through Changing: one or two frames, one view, never the pause glyph.
  if grep -q '^TRANSITION skipped' <<<"$out"; then line SKIP pc-music-transition "$(grep -o '^TRANSITION.*' <<<"$out" | sed 's/^TRANSITION //')" "$(now)"
  else check pc-music-transition TRANSITION 'fx=\[OK transition 2 300\] samples=[1-9][0-9]* frames=[12] revs=1 pause_seen=False title2=True playing=True art=True pill_art=True mode=pill'; fi
  check pc-music-page PAGE 'tab=music frames_3s=[1-9][0-9]* controls=Previous,Pause,Next'
  check pc-music-next INVOKE_NEXT 'result=\[invoke music next\.[0-9]+ -> BUTTON next\]'
  check pc-music-toggle INVOKE_PAUSE 'result=\[invoke music toggle\.[0-9]+ -> BUTTON pause\]'
  check pc-music-prev INVOKE_PREVIOUS 'result=\[invoke music prev\.[0-9]+ -> BUTTON previous\]'
  check pc-music-media-check MEDIA_CHECK 'exit=0 lines=[0-9]+ fixture_decoded=True fixture_playing=True fixture_app=True'
  if grep -q '^HOLD skipped' <<<"$out"; then
    # Another session played: shown at once when the fixture paused (M1), so the hold can't be watched.
    check pc-music-paused PAUSED 'fx=\[OK pause\] owner=music fixture_shown=False frames=0'
    line SKIP pc-music-hold "$(grep -o '^HOLD.*' <<<"$out" | sed 's/^HOLD //')" "$(now)"
  else
    check pc-music-paused PAUSED 'fx=\[OK pause\] owner=music pill=True pause_glyph=True frames=0'
    check pc-music-hold HOLD 'owner=clock released=True .* pill_claim=False still_shown=True'
  fi
  check pc-music-resumed RESUMED 'fx=\[OK play\] owner=music back=True'
  check pc-music-rate RATE 'fx=\[OK rate 1.5\] view_rate=1.5'
  check pc-music-gone GONE 'fx=\[OK quit\] exited=True fixture_secs=([0-9]|[1-3][0-9]) gone=True'
  # Each off/on of the built-in ends its SMTC thread with the run: counted by thread name (our
  # own threads only, not the system's pools), one while it runs, none while it is disabled.
  local st; st=$(grep '^STOP_TOKEN' <<<"$out" | tail -1)
  if grep -qE 'smtc_before=1 smtc_disabled=0 smtc_after_3_cycles=1 music_before=([0-9]+) music_disabled=0 music_after_3_cycles=\1 appinfo_live=[0-2] .*state=Running' <<<"$st"; then line PASS pc-music-stop-token "${st#STOP_TOKEN }" "$(now)"
  else line FAIL pc-music-stop-token "${st:-no STOP_TOKEN line}" "$(now)"; rc=1; fi
  check pc-music-quit QUIT 'exited=True'
  check pc-music-left LEFT 'pids=\[\]'
  check pc-music-focus FOREGROUND 'taken=False'
  check pc-music-cleanup CLEANUP 'data_removed=True'
  if grep -q '^KILLED' <<<"$out"; then grep '^KILLED' <<<"$out"; line FAIL pc-music-killed "" "$(now)"; rc=1; fi
  grep '^SKIPPED' <<<"$out"
  t0=$(now)
  local caps="$CAPTURES/music-$(date +%Y%m%d-%H%M%S)"
  local copy; copy=$(pc_env SHIMA_CAPTURE_COPY_DIR)
  local saved; saved=$(python3 tools/mask_capture.py "$log" "$caps" ${copy:+"$copy"} 2>&1)
  if grep -q '^CAPTURE' <<<"$saved"; then line PASS pc-music-captures "pngs=$(grep -c "^CAPTURE $caps" <<<"$saved") dir=$caps" "$t0"
  else echo "$saved"; line FAIL pc-music-captures "" "$t0"; rc=1; fi
  if [ $rc -eq 0 ]; then line PASS pc-music "log=$log" "$T0"; else line FAIL pc-music "log=$log" "$T0"; fi
  return $rc
}

cmd_pc_lyrics() {
  local T0 t0 out rc=0; T0=$(now)
  build_win pc-build || return 1
  t0=$(now)
  if cargo xwin build --profile $PROFILE --target $TARGET -p shima-smtc-fixture --color never >"$LOG_DIR/xwin-fixture.log" 2>&1; then
    line PASS pc-build-fixture "shima-smtc-fixture.exe=$(stat -c %s "$TARGET_DIR/$TARGET/$PROFILE/shima-smtc-fixture.exe")" "$t0"
  else grep -E '^error' -A8 "$LOG_DIR/xwin-fixture.log" | head -40; line FAIL pc-build-fixture "log=$LOG_DIR/xwin-fixture.log" "$t0"; return 1; fi
  cmd_pc_stop || return 1
  $PC stop "$PC_SUBDIR\\shima-smtc-fixture.exe" >/dev/null 2>&1
  # The live lookup's track (`title|artist|album|seconds`) comes from the environment or .pc.env:
  # never in the repo. Without it that step is skipped.
  local control files=("$WIN_EXE" "$WIN_SETTINGS_EXE" "$TARGET_DIR/$TARGET/$PROFILE/shima-smtc-fixture.exe" tools/pc_lyrics.ps1 tools/fixture-lyrics.lrc)
  control=$(pc_env SHIMA_LYRICS_CONTROL)
  if [ -n "$control" ]; then printf '%s' "$control" >"$LOG_DIR/lyrics-control.txt"; files+=("$LOG_DIR/lyrics-control.txt"); fi
  pc_push "${files[@]}" || return 1
  rm -f "$LOG_DIR/lyrics-control.txt"
  local root="${WNL_PC_ROOT:-\$env:USERPROFILE\\Projects\\wnl-dev}"
  local script="$root\\$PC_SUBDIR\\pc_lyrics.ps1"
  t0=$(now)
  out=$($PC exec "powershell -NoProfile -ExecutionPolicy Bypass -File \"$script\"" --timeout 300 2>&1 | tr -d '\r')
  local log="$LOG_DIR/pc-lyrics.log"
  echo "$out" >"$log"
  if grep -q '^\[pc\] exec exit=124' <<<"$out"; then
    $PC exec "Get-CimInstance Win32_Process -Filter \"Name='powershell.exe'\" | Where-Object { \$_.CommandLine -like \"*$script*\" } | ForEach-Object { Stop-Process -Id \$_.ProcessId -Force; \"CLEANUP script pid=\$(\$_.ProcessId)\" }" 2>&1 | tr -d '\r' | grep '^CLEANUP'
    $PC stop "$PC_SUBDIR\\shima-smtc-fixture.exe" --force 2>&1 | tail -1
    $PC stop "$PC_EXE" --force 2>&1 | tail -1
    $PC fetch "$PC_SUBDIR\\lyrics-run" --out "$LOG_DIR/lyrics-run-leftover" --remove 2>&1 | tail -1
    daily_after "$out"
    line FAIL pc-lyrics-run "exec timed out; script, fixture, island and data removed log=$log" "$t0"; return 1
  fi
  daily_after "$out"
  grep -q '^STARTED' <<<"$out" || { grep -v '^CAP|' <<<"$out" | tail -20; line FAIL pc-lyrics-run "no STARTED log=$log" "$t0"; return 1; }
  line PASS pc-lyrics-run "$(grep -o '^STARTED.*' <<<"$out")" "$t0"
  check pc-lyrics-fixture FIXTURE 'setup=\[OK track 1;OK art on;OK buttons 1 1;OK timeline 10 180;OK play\]'
  if grep -q '^SKIPPED_ALL' <<<"$out"; then
    # The user's own music took the island (M1): nothing of the lyrics can be watched.
    line SKIP pc-lyrics-steps "$(grep -o '^SKIPPED_ALL.*' <<<"$out")" "$(now)"
  else
    check pc-lyrics-offer OFFER 'button=True requests=0 online=False'
    check pc-lyrics-local LOCAL 'set=\[OK set music lyricsFolder island=applied\] found=True lines=90 requests=0'
    # Lines every 2 s for 6 s: one frame per line change (3, give or take the edges). The user's own
    # music may take the island (M1); then these can't be watched and are skipped, not faked.
    if grep -q '^LINES skipped' <<<"$out"; then line SKIP pc-lyrics-lines "$(grep -o '^LINES.*' <<<"$out" | sed 's/^LINES //')" "$(now)"
    else check pc-lyrics-lines LINES 'try=[1-3] frames_6s=[2-4] animations=0 distinct=[3-4] kana=[3-4] mode=pill'; fi
    if grep -q '^PAUSED skipped' <<<"$out"; then line SKIP pc-lyrics-paused "$(grep -o '^PAUSED.*' <<<"$out" | sed 's/^PAUSED //')" "$(now)"
    else check pc-lyrics-paused PAUSED 'frames_3s=0 center_is_title=True'; fi
    # The click's republish after 8 s without readings: the host's position doesn't jump (> 1 s).
    if grep -q '^ANCHOR skipped' <<<"$out"; then line SKIP pc-lyrics-anchor "$(grep -o '^ANCHOR.*' <<<"$out" | sed 's/^ANCHOR //')" "$(now)"
    else check pc-lyrics-anchor ANCHOR 'press=\[ok\] back_ok=True ahead_ok=True waited_s=([89]|[12][0-9])'; fi
    check pc-lyrics-offset OFFSET 'press=\[ok\] offset_ms=500 saved=True'
    check pc-lyrics-wrong WRONG 'press=\[ok\] lyrics=False buttons=False saved=True'
    if grep -q '^ONLINE skipped' <<<"$out"; then line SKIP pc-lyrics-online "$(grep -o '^ONLINE.*' <<<"$out")" "$(now)"
    else
      check pc-lyrics-online ONLINE 'meta=True timeline=True shown=True offer=True quiet_before_click=True press=\[ok\] found=True lines=[1-9][0-9]* requests=[1-3] setting=True'
      check pc-lyrics-cache CACHE 'off=\[OK set music lyricsOnline island=applied\] found=True lines=[1-9][0-9]* requests_delta=0'
    fi
  fi
  check pc-lyrics-quit QUIT 'exited=True'
  check pc-lyrics-left LEFT 'pids=\[\]'
  check pc-lyrics-focus FOREGROUND 'taken=False'
  check pc-lyrics-cleanup CLEANUP 'data_removed=True'
  if grep -q '^KILLED' <<<"$out"; then grep '^KILLED' <<<"$out"; line FAIL pc-lyrics-killed "" "$(now)"; rc=1; fi
  grep '^SKIPPED capture' <<<"$out"
  t0=$(now)
  local caps="$CAPTURES/lyrics-$(date +%Y%m%d-%H%M%S)"
  local copy; copy=$(pc_env SHIMA_CAPTURE_COPY_DIR)
  local saved; saved=$(python3 tools/mask_capture.py "$log" "$caps" ${copy:+"$copy"} 2>&1)
  if grep -q '^CAPTURE' <<<"$saved"; then line PASS pc-lyrics-captures "pngs=$(grep -c "^CAPTURE $caps" <<<"$saved") dir=$caps" "$t0"
  elif grep -q '^SKIPPED_ALL' <<<"$out"; then line SKIP pc-lyrics-captures "nothing of the fixture was shown" "$t0"
  else echo "$saved"; line FAIL pc-lyrics-captures "" "$t0"; rc=1; fi
  if [ $rc -eq 0 ]; then line PASS pc-lyrics "log=$log" "$T0"; else line FAIL pc-lyrics "log=$log" "$T0"; fi
  return $rc
}

build_fs_fixture() {
  local t0; t0=$(now)
  if cargo xwin build --profile $PROFILE --target $TARGET -p shima-fs-fixture --color never >"$LOG_DIR/xwin-fs-fixture.log" 2>&1; then
    line PASS pc-build-fs-fixture "shima-fs-fixture.exe=$(stat -c %s "$TARGET_DIR/$TARGET/$PROFILE/shima-fs-fixture.exe")" "$t0"
  else grep -E '^error' -A8 "$LOG_DIR/xwin-fs-fixture.log" | head -40; line FAIL pc-build-fs-fixture "log=$LOG_DIR/xwin-fs-fixture.log" "$t0"; return 1; fi
}

cmd_pc_fullscreen() {
  local T0 t0 out rc=0; T0=$(now)
  build_win pc-build || return 1
  build_fs_fixture || return 1
  cmd_pc_stop || return 1
  $PC stop "$PC_SUBDIR\\shima-fs-fixture.exe" >/dev/null 2>&1
  $PC stop "$PC_SUBDIR\\plugins\\hello\\hello.exe" >/dev/null 2>&1
  local src="$LOG_DIR/fs-plugins"
  rm -rf "$src"; mkdir -p "$src/hello"
  cp "$WIN_HELLO_EXE" examples/hello/shima-plugin.json examples/hello/icon.svg "$src/hello/"
  pc_push "$WIN_EXE" "$WIN_SETTINGS_EXE" "$TARGET_DIR/$TARGET/$PROFILE/shima-fs-fixture.exe" tools/pc_fullscreen.ps1 || return 1
  t0=$(now)
  if out=$($PC push "$src"/* --to "$PC_SUBDIR\\plugins" 2>&1); then line PASS pc-push-plugins "hello" "$t0"
  else echo "$out"; line FAIL pc-push-plugins "" "$t0"; return 1; fi
  t0=$(now)
  local log="$LOG_DIR/pc-fullscreen.log"
  if ! pc_script pc_fullscreen.ps1 240 fs-run "$(style_arg)"; then
    $PC stop "$PC_SUBDIR\\shima-fs-fixture.exe" --force 2>&1 | tail -1
    echo "$out" >"$log"; daily_after "$out"
    line FAIL pc-fullscreen-run "exec timed out; script, fixture, island and data removed log=$log" "$t0"; return 1
  fi
  echo "$out" >"$log"
  daily_after "$out"
  grep -q '^STARTED' <<<"$out" || { echo "$out" | tail -20; line FAIL pc-fullscreen-run "no STARTED log=$log" "$t0"; return 1; }
  line PASS pc-fullscreen-run "$(grep -o '^STARTED.*' <<<"$out")" "$t0"
  check pc-fs-base BASE 'hidden= visible=True topmost=True evals=[1-9][0-9]* reason=[a-z-]+ fixture=\[READY pid=[0-9]+ monitors=[1-9]\]'
  # Real minimise/restore events of another process reach the hooks and a verdict follows.
  check pc-fs-hooks HOOKS 'seen=True events=\+[1-9][0-9]* evals=\+[1-9][0-9]*'
  # Hide latency = the 150 ms debounce + one read.
  check pc-fs-cover COVER 'hidden=fullscreen reason=covers visible=False presence=busy timer_due= hide_ms=([1-4][0-9]{2}) ok=True'
  check pc-fs-hidden-idle HIDDEN_IDLE 'secs=10 frames=0 cpu_ms=([0-9]|[1-4][0-9])(\.[0-9])? fs_events=\+[0-9]+ hook_calls=\+[0-9]+$'
  check pc-fs-crit CRIT 'banner= crit_waiting=True presence=busy frames=0'
  check pc-fs-dismiss DISMISS 'effect=\[dismiss @dev/fsdemo\] banner= mode=pill'
  check pc-fs-show SHOW 'hidden= reason=(not-covering|maximized) visible=True topmost=True show_ms=([1-4][0-9]{2}) ok=True banner=@dev/fsdemo crit_waiting=False'
  check pc-fs-maximized MAXIMIZED 'hidden= reason=maximized'
  check pc-fs-cloaked CLOAKED 'hidden= reason=cloaked'
  check_style pc-fs
  if grep -q '^OTHER skipped' <<<"$out"; then line SKIP pc-fs-other-monitor "$(grep -o '^OTHER.*' <<<"$out" | sed 's/^OTHER //')" "$(now)"
  else check pc-fs-other-monitor OTHER 'hidden= reason=other-monitor'; fi
  if grep -q '^REAL skipped' <<<"$out"; then line SKIP pc-fs-real-foreground "$(grep -o '^REAL.*' <<<"$out" | sed 's/^REAL //')" "$(now)"
  else check pc-fs-real-foreground REAL 'got=True hidden=True hide_ms=[0-9]+ restored=\[OK restore back=True\] shown=True show_ms=[0-9]+ fg_back=True total_ms=([0-9]{1,3}|[1-4][0-9]{3})$'; fi
  check pc-fs-lock LOCK 'on=True timer_due= frames_3s=0 off=True timer_back=True'
  check pc-fs-display DISPLAY 'on=True timer_due= frames_3s=0 off=True timer_back=True'
  check pc-fs-workarea WORKAREA 'events=\+1 frames=0 mode=pill window_same=True'
  check pc-fs-resume RESUME 'topmost=True evals=\+[1-9][0-9]* hidden='
  # The clock owns the pill: one timer frame if a minute boundary falls in the 20 s, nothing else.
  check pc-fs-idle IDLE 'secs=20 frames=([01]) timer_frames=\1 animations=0 cpu_ms=([0-9]|[1-4][0-9])(\.[0-9])? fs_events=\+[0-9]+ hook_calls=\+[0-9]+ mode=pill'
  check pc-fs-endsession ENDSESSION 'hello_pid=[0-9]+ exited=True exit_ms=([0-9]{1,3}|1[0-9]{3}) plugin_gone=True log_in_data=True log_by_exe=False'
  check pc-fs-focus FOREGROUND 'taken=False'
  check pc-fs-cleanup CLEANUP 'data_removed=True'
  if grep -q '^KILLED' <<<"$out"; then grep '^KILLED' <<<"$out"; line FAIL pc-fs-killed "" "$(now)"; rc=1; fi
  if [ $rc -eq 0 ]; then line PASS pc-fullscreen "log=$log" "$T0"; else line FAIL pc-fullscreen "log=$log" "$T0"; fi
  return $rc
}

# Run tools/<script> on the PC; on an exec timeout stop the orphaned script and every shima*.exe
# it left (the island, its settings) and remove its data folder. $1 = script, $2 = timeout, $3 =
# data folder under the dev folder. Sets $out; returns 1 on a timeout.
pc_script() {
  local root="${WNL_PC_ROOT:-\$env:USERPROFILE\\Projects\\wnl-dev}"
  local script="$root\\$PC_SUBDIR\\$1"
  out=$($PC exec "powershell -NoProfile -ExecutionPolicy Bypass -File \"$script\"${4:-}" --timeout "$2" 2>&1 | tr -d '\r')
  if grep -q '^\[pc\] exec exit=124' <<<"$out"; then
    $PC exec "Get-CimInstance Win32_Process -Filter \"Name='powershell.exe'\" | Where-Object { \$_.CommandLine -like \"*$script*\" } | ForEach-Object { Stop-Process -Id \$_.ProcessId -Force; \"CLEANUP script pid=\$(\$_.ProcessId)\" }" 2>&1 | tr -d '\r' | grep '^CLEANUP'
    $PC exec "Get-CimInstance Win32_Process | Where-Object { \$_.ExecutablePath -like \"$root\\$PC_SUBDIR\\$3\\*\" } | ForEach-Object { Stop-Process -Id \$_.ProcessId -Force; \"CLEANUP pid=\$(\$_.ProcessId)\" }" 2>&1 | tr -d '\r' | grep '^CLEANUP'
    $PC stop "$PC_EXE" --force 2>&1 | tail -1
    $PC stop "$PC_SETTINGS_EXE" --force 2>&1 | tail -1
    $PC fetch "$PC_SUBDIR\\$3" --out "$LOG_DIR/$3-leftover" --remove 2>&1 | tail -1
    return 1
  fi
}

cmd_pc_tray() {
  local T0 t0 out rc=0; T0=$(now)
  build_win pc-build || return 1
  cmd_pc_stop || return 1
  pc_push "$WIN_EXE" "$WIN_SETTINGS_EXE" tools/pc_tray.ps1 || return 1
  t0=$(now)
  local log="$LOG_DIR/pc-tray.log"
  if ! pc_script pc_tray.ps1 180 tray-run; then
    echo "$out" >"$log"; daily_after "$out"
    line FAIL pc-tray-run "exec timed out; script, island and data removed (the test key is removed by the next run) log=$log" "$t0"; return 1
  fi
  echo "$out" >"$log"
  daily_after "$out"
  grep -q '^STARTED' <<<"$out" || { echo "$out" | tail -20; line FAIL pc-tray-run "no STARTED log=$log" "$t0"; return 1; }
  line PASS pc-tray-run "$(grep -o '^STARTED.*' <<<"$out")" "$t0"
  # Windows' own lookup of the icon by GUID: S_OK while it is there, a failure after quit.
  check pc-tray-added ADDED 'tray=added adds=1 dot=False guid_set=True windows=0x00000000'
  check pc-tray-menu MENU 'items=\[Abrir ajustes\|Ocultar isla\|Iniciar con Windows:off\|-\|Salir\]'
  check pc-tray-hide HIDE 'effect=hide hidden=user visible=False frames_3s=0 timer_due= menu=\[Abrir ajustes\|Mostrar isla\|'
  check pc-tray-crit-dot CRIT_DOT 'dot=True crit_waiting=True banner= windows=0x00000000'
  check pc-tray-show SHOW 'effect=show hidden= visible=True topmost=True banner=@dev/traydemo dot=False'
  # Always the installed exe: refused (greyed) without an install.
  check pc-tray-autostart AUTOSTART 'before=False no_install=\[denied\] no_value=True enabled_installed=True on=\[autostart on\] value_installed=True checked=True off=\[autostart off\] gone=True real_untouched=True'
  check pc-tray-taskbar TASKBAR 'adds=1->2 tray=added same_guid=True windows=0x00000000'
  check pc-tray-settings SETTINGS 'effect=settings started=True'
  check pc-tray-idle IDLE 'secs=10 frames=0 cpu_ms=([0-9]|[1-4][0-9])(\.[0-9])? mode=pill'
  check pc-tray-quit QUIT 'effect=quit exited=True windows_after=0x[89A-F][0-9A-F]{7}'
  check pc-tray-focus FOREGROUND 'taken=False'
  check pc-tray-cleanup CLEANUP 'data_removed=True test_key_removed=True'
  if grep -q '^KILLED' <<<"$out"; then grep '^KILLED' <<<"$out"; line FAIL pc-tray-killed "" "$(now)"; rc=1; fi
  if [ $rc -eq 0 ]; then line PASS pc-tray "log=$log" "$T0"; else line FAIL pc-tray "log=$log" "$T0"; fi
  return $rc
}

cmd_pc_install() {
  local T0 t0 out rc=0; T0=$(now)
  build_win pc-build || return 1
  cmd_pc_stop || return 1
  pc_push "$WIN_EXE" "$WIN_SETTINGS_EXE" tools/pc_install.ps1 || return 1
  t0=$(now)
  local log="$LOG_DIR/pc-install.log"
  if ! pc_script pc_install.ps1 300 install-run; then
    echo "$out" >"$log"; daily_after "$out"
    line FAIL pc-install-run "exec timed out; script, islands and the throwaway profile removed (the test key is removed by the next run) log=$log" "$t0"; return 1
  fi
  echo "$out" >"$log"
  daily_after "$out"
  grep -q '^INSTALL' <<<"$out" || { echo "$out" | tail -20; line FAIL pc-install-run "no INSTALL log=$log" "$t0"; return 1; }
  line PASS pc-install-run "" "$t0"
  # Hidden is right while the user's own full-screen app holds the island's monitor.
  check pc-install-first INSTALL 'exit=0 files=True run_ok=True entry_ok=True lnk_ok=True island=True ready_ms=[0-9]+ visible=(True hidden= |False hidden=fullscreen fs_reason=(covers|d3d|over-full-screen) )'
  check pc-install-second-start SECOND 'settings_opened=True second_exited=True autostart_exited=True autostart_settings=0 same_island=True'
  check pc-install-update UPDATE 'exit=0 old_quit=True new_island=True ready_ms=[0-9]+ new_bytes=True holder_alive=True holder_exited_after=False aside=(True|False) aside_file=(True|False) files=\[[^]]*\] run_kept_off=True'
  check pc-install-old-cleanup OLD_CLEANUP 'holder_exited=True island=True old_gone=True'
  check pc-install-rollback ROLLBACK 'exit=1 reopened=True island=True settings_unchanged=True no_new_left=True'
  check pc-install-usage USAGE 'exit=2 said=True'
  check pc-install-finish-guard FINISH_GUARD 'exit=1 decoy_kept=True'
  check pc-install-finish-token FINISH_TOKEN 'exit=1 two_args_exit=2 files_kept=True entry_kept=True'
  check pc-install-uninstall UNINSTALL 'exit=0 island_quit=True files_gone=True left=\[\] run_gone=True entry_gone=True lnk_gone=True data_kept=True temp_copy=1'
  check pc-install-temp-cleanup TEMP_CLEANUP 'stale=1 island=True stale_gone=True live_kept=True other_kept=True exited=True'
  check pc-install-real-untouched REAL 'untouched=True'
  check pc-install-focus FOREGROUND 'taken=False'
  check pc-install-cleanup CLEANUP 'data_removed=True test_key_removed=True'
  if grep -q '^KILLED' <<<"$out"; then grep '^KILLED' <<<"$out"; line FAIL pc-install-killed "" "$(now)"; rc=1; fi
  if [ $rc -eq 0 ]; then line PASS pc-install "log=$log" "$T0"; else line FAIL pc-install "log=$log" "$T0"; fi
  return $rc
}

cmd_pc_daily() { # $1 = check (default) | start | stop
  local mode=${1:-check} T0 t0 out rc=0; T0=$(now)
  case "$mode" in check|start|stop) ;; *) echo "usage: ./dev.sh pc-daily [check|start|stop]"; return 2 ;; esac
  local root="${WNL_PC_ROOT:-\$env:USERPROFILE\\Projects\\wnl-dev}"
  local script="$root\\$PC_SUBDIR\\pc_daily_check.ps1"
  if [ "$mode" = stop ]; then
    out=$($PC exec "powershell -NoProfile -ExecutionPolicy Bypass -File \"$script\" -Mode stop" --timeout 60 2>&1 | tr -d '\r')
    check pc-daily-stop DAILY_STOP 'gone=True data_removed=True'; return $rc
  fi
  build_win pc-build || return 1
  cmd_pc_stop || return 1
  # The "daily" copy: the same build from another folder (outside the dev folder).
  $PC stop "shima-daily\\shima.exe" >/dev/null 2>&1
  t0=$(now)
  if out=$($PC push "$WIN_EXE" --to shima-daily 2>&1); then line PASS pc-push-daily "shima-daily" "$t0"
  else echo "$out"; line FAIL pc-push-daily "" "$t0"; return 1; fi
  pc_push "$WIN_EXE" tools/pc_daily_check.ps1 || return 1
  t0=$(now)
  if [ "$mode" = start ]; then
    out=$($PC exec "powershell -NoProfile -ExecutionPolicy Bypass -File \"$script\" -Mode start" --timeout 60 2>&1 | tr -d '\r')
    check pc-daily-start DAILY_START 'up=True pid=[0-9]+'; return $rc
  fi
  out=$($PC exec "powershell -NoProfile -ExecutionPolicy Bypass -File \"$script\"" --timeout 240 2>&1 | tr -d '\r')
  local log="$LOG_DIR/pc-daily.log"
  echo "$out" >"$log"
  grep -q '^STARTED' <<<"$out" || { echo "$out" | tail -20; line FAIL pc-daily-run "no STARTED log=$log" "$t0"; return 1; }
  line PASS pc-daily-run "$(grep -o '^STARTED.*' <<<"$out")" "$t0"
  check pc-daily-pause PAUSE 'paused=True daily_alive=True daily_visible=False dev_owns_pipe=True dev_visible=True'
  check pc-daily-dev-untouched DEV 'paused=False dev_still_owns=True dev_visible=True'
  check pc-daily-resume RESUME 'daily_owns_pipe=True daily_visible=True marker_left=False'
  check pc-daily-deadline DEADLINE 'hidden_meanwhile=True back=True after_ms=([5-9][0-9]{3}|1[0-4][0-9]{3})'
  check pc-daily-contended CONTENDED 'waited_hidden=True back=True after_dev_quit_ms=[0-9]+'
  # Shown at the pause's 5 s + 60 s (+ the 1 s retry), logged once, pipe back once free.
  check pc-daily-stuck STUCK 'shown_anyway=True shown_ms=6[5-9][0-9]{3} dev_held=True reclaimed=True reclaim_ms=[0-9]+ logged=1'
  check pc-daily-quit QUIT 'daily_exited=True'
  check pc-daily-cleanup CLEANUP 'data_removed=True'
  grep '^DAILY' <<<"$out"
  if grep -q '^KILLED' <<<"$out"; then grep '^KILLED' <<<"$out"; line FAIL pc-daily-killed "" "$(now)"; rc=1; fi
  if [ $rc -eq 0 ]; then line PASS pc-daily "log=$log" "$T0"; else line FAIL pc-daily "log=$log" "$T0"; fi
  return $rc
}

cmd_pc_show_settings() {
  local T0 t0 out rc=0 pid png; T0=$(now)
  build_win pc-build || return 1
  $PC stop "$PC_SETTINGS_EXE" >/dev/null 2>&1
  local demo="$LOG_DIR/settings-demo"
  rm -rf "$demo"; mkdir -p "$demo/Local/plugins/hello" "$demo/Local/plugins/hello-py"
  cp examples/hello/shima-plugin.json "$WIN_HELLO_EXE" "$demo/Local/plugins/hello/"
  cp examples/hello-py/shima-plugin.json examples/hello-py/main.py "$demo/Local/plugins/hello-py/"
  # Records of a removed plugin: listed under "Registros sin plugin", never applied.
  mkdir -p "$demo/Local/secrets/old-plugin" "$demo/Roaming/plugins/old-plugin"
  printf 'x' >"$demo/Local/secrets/old-plugin/token.bin"
  printf '{}' >"$demo/Roaming/plugins/old-plugin/settings.json"
  printf '{"plugins": {"old-plugin": {"hash": "%064d", "folder": "0-0", "enabled": true, "approvedAt": 0}}}' 0 >"$demo/Local/consent.json"
  pc_push "$WIN_SETTINGS_EXE" || return 1
  $PC push "$demo" --to "$PC_SUBDIR" >/dev/null 2>&1 || { line FAIL pc-push-demo "" "$T0"; return 1; }
  # The settings CLI below tells a running island what it changed: never the user's daily one.
  local root="${WNL_PC_ROOT:-\$env:USERPROFILE\\Projects\\wnl-dev}" paused
  paused=$($PC exec "powershell -NoProfile -ExecutionPolicy Bypass -File \"$root\\$PC_SUBDIR\\pc_daily.ps1\" -DailyAction suspend" 2>&1 | tr -d '\r')
  mkdir -p "$CAPTURES"
  shot() { # $1 = name: launch on hello (no focus), capture, stop
    t0=$(now); png="$CAPTURES/settings-$1-$(date +%Y%m%d-%H%M%S).png"
    out=$($PC launch "$PC_SETTINGS_EXE" -- --data-dir settings-demo --open hello 2>&1)
    pid=$(sed -n 's/.* pid=\([0-9]*\) .*/\1/p' <<<"$out" | tail -1)
    local fg; fg=$(sed -n 's/.* foreground=\([A-Za-z?]*\) .*/\1/p' <<<"$out" | tail -1)
    sleep 1
    if [ -n "$pid" ] && $PC capture "$pid" --out "$png" >/dev/null 2>&1; then
      line PASS "pc-settings-$1" "png=$png foreground=$fg" "$t0"
    else echo "$out"; line FAIL "pc-settings-$1" "foreground=$fg" "$t0"; rc=1; fi
    [ "$fg" = TAKEN ] && { line FAIL pc-focus "foreground=TAKEN" "$(now)"; rc=1; }
    [ -n "$pid" ] && $PC stop "$pid" >/dev/null 2>&1
  }
  shot consent
  out=$($PC run --timeout 30 "$PC_SETTINGS_EXE" --data-dir settings-demo --approve hello 2>&1 | tr -d '\r')
  grep -q '^OK approve hello' <<<"$out" || { echo "$out"; rc=1; }
  $PC run --timeout 30 "$PC_SETTINGS_EXE" --data-dir settings-demo --set hello greeting Buenas >/dev/null 2>&1 || rc=1
  shot settings
  $PC fetch "$PC_SUBDIR\\settings-demo" --out "$LOG_DIR/settings-demo-back" --remove >/dev/null 2>&1 || rc=1
  daily_after "$paused"
  if [ $rc -eq 0 ]; then line PASS pc-show-settings "captures=$CAPTURES" "$T0"; else line FAIL pc-show-settings "" "$T0"; fi
  return $rc
}

case "${SHIMA_STYLE:-}" in '' | notch | island) ;; *) echo "SHIMA_STYLE must be notch or island"; exit 2 ;; esac
case "${1:-}" in
  test) cmd_test ;;
  snap-update) cmd_snap_update ;;
  clippy) cmd_clippy ;;
  fmt-check) cmd_fmt_check ;;
  build-win) build_win ;;
  build-dist) build_win build-dist ;;
  plugin-check) cmd_plugin_check ;;
  pc-plugins) cmd_pc_plugins ;;
  pc-consent) cmd_pc_consent ;;
  pc-island) cmd_pc_island ;;
  pc-page) cmd_pc_page ;;
  pc-clock) cmd_pc_clock ;;
  pc-music) cmd_pc_music ;;
  pc-lyrics) cmd_pc_lyrics ;;
  pc-show-settings) cmd_pc_show_settings ;;
  pc-selftest) cmd_pc_selftest ;;
  pc-docs) cmd_pc_docs ;;
  pc-fullscreen) cmd_pc_fullscreen ;;
  pc-tray) cmd_pc_tray ;;
  pc-install) cmd_pc_install ;;
  pc-daily) shift; cmd_pc_daily "$@" ;;
  pc-measure) shift; cmd_pc_measure "$@" ;;
  pc-stop) cmd_pc_stop ;;
  *) sed -n '2,/^[^#]/{/^#/p}' "$0"; exit 2 ;;
esac
rc=$?
if [ $rc -eq 0 ]; then echo "RESULT PASS"; else echo "RESULT FAIL"; fi
exit $rc
