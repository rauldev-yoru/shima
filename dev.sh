#!/usr/bin/env bash
# dev.sh — agent dev loop for the shima workspace (shima-core, shima, shima-settings).
#
#   ./dev.sh test               cargo test --workspace (core + island model + settings kittest)
#                               + tools/test_pc.py (pc.py path guard)
#   ./dev.sh snap-update        re-record failing settings snapshots (UPDATE_SNAPSHOTS=1)
#   ./dev.sh clippy             clippy native + cargo xwin clippy (msvc), whole workspace
#   ./dev.sh build-win          xwin release build of shima.exe + shima-settings.exe (sizes)
#   ./dev.sh pc-selftest        build-win -> pc-stop -> push both exes -> shima.exe --selftest
#                               (offscreen, no window) -> pc.py fetch of the PNG/JSON folder into
#                               .pc-captures/ -> summary of selftest.json
#   ./dev.sh pc-measure [warp|hw|both]
#                               build-win -> pc-stop -> push shima.exe + tools/measure_island.ps1
#                               -> run it on the PC (shows the island for ~1.5 min per driver,
#                               never takes the focus; default warp = the island's default
#                               driver, started without flags) -> MEASURE {json} per driver + table
#   ./dev.sh pc-show [SNAP]     build-win -> pc.py relaunch of shima-settings.exe (egui; push,
#                               stop old, swap, launch without taking the foreground, PrintWindow
#                               PNG; 2 enishi round trips) -> optionally pixel-compare the client
#                               area with crates/shima-settings/tests/snapshots/SNAP.png.
#                               WNL_ACTIVATE=1 lets the window take focus. The island has no
#                               titled window to capture: check it with pc-selftest / pc-measure.
#   ./dev.sh pc-stop            close shima.exe and shima-settings.exe on the PC (exact image paths)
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
WIN_EXE="$TARGET_DIR/$TARGET/release/$APP.exe"
WIN_SETTINGS_EXE="$TARGET_DIR/$TARGET/release/$APP-settings.exe"
SNAP_DIR=crates/shima-settings/tests/snapshots
CAPTURES="$ROOT/.pc-captures"
LOG_DIR="${TMPDIR:-/tmp}/shima-dev"
mkdir -p "$LOG_DIR"

now() { date +%s.%N; }
secs() { printf '%.2f' "$(echo "$(now) - $1" | bc)"; }
line() { echo "$1 $2${3:+ $3} $(secs "$4")s"; }

run_tests() { # $1 = step name, rest = env assignments
  local step=$1; shift
  local t0 log; t0=$(now); log="$LOG_DIR/$step.log"
  env "$@" cargo test --workspace --color never >"$log" 2>&1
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

cmd_clippy() {
  local t0 rc=0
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

build_win() { # xwin release build of both exes; prints their sizes
  local t0; t0=$(now)
  if cargo xwin build --release --target $TARGET -p shima -p shima-settings --color never >"$LOG_DIR/xwin-build.log" 2>&1; then
    line PASS "${1:-build-win}" "shima.exe=$(stat -c %s "$WIN_EXE") shima-settings.exe=$(stat -c %s "$WIN_SETTINGS_EXE")" "$t0"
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

pc_push() { # $@ = local files -> <PC_ROOT>\shima
  local t0 out; t0=$(now)
  if out=$($PC push "$@" --to "$PC_SUBDIR" 2>&1); then
    line PASS pc-push "$(grep -o '[0-9.]* MB' <<<"$out" | tail -1 | tr -d ' ')" "$t0"
  else
    echo "$out"; line FAIL pc-push "" "$t0"; return 1
  fi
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
  summary=$(jq -r '"result=\(.result) cases=\(.cases | length) cases_failed=\([.cases[] | select(.pass | not)] | length) matrix=\(.matrix | length) matrix_failed=[\(.matrix_failed | join(","))] icon_font_installed=\(.icon_font_installed) max_render_ms=\([.matrix[].render_ms] | max)"' "$json")
  result=$(jq -r .result "$json")
  echo "SELFTEST $json"
  [ "$result" = PASS ] || rc=1
  if [ $rc -eq 0 ]; then line PASS pc-selftest "$summary" "$T0"; else line FAIL pc-selftest "$summary" "$T0"; fi
  return $rc
}

cmd_pc_measure() {
  local drv=${1:-warp}
  case "$drv" in hw|warp|both) ;; *) echo "usage: ./dev.sh pc-measure [warp|hw|both]"; return 2 ;; esac
  local T0 out rc=0; T0=$(now)
  build_win pc-build || return 1
  cmd_pc_stop || return 1
  pc_push "$WIN_EXE" tools/measure_island.ps1 || return 1
  # PC_ROOT lives in pc.py; the script path is spelled for PowerShell (no user name here).
  local root="${WNL_PC_ROOT:-\$env:USERPROFILE\\Projects\\wnl-dev}"
  local t0; t0=$(now)
  out=$($PC exec "powershell -NoProfile -ExecutionPolicy Bypass -File \"$root\\$PC_SUBDIR\\measure_island.ps1\" -Driver $drv" --timeout 600 2>&1) || rc=1
  echo "$out" > "$LOG_DIR/pc-measure.log"
  local results; results=$(grep '^RESULT {' <<<"$out" | sed 's/^RESULT /MEASURE /')
  [ -n "$results" ] && echo "$results"
  sed -n '/^REFRESH_HZ/,/^\[pc\]/p' <<<"$out" | grep -v '^\[pc\]' | sed '/^\s*$/d'
  local expected=1; [ "$drv" = both ] && expected=2
  local got; got=$(grep -c '^MEASURE' <<<"$results")
  local stolen; stolen=$(grep '^MEASURE' <<<"$results" | sed 's/^MEASURE //' | jq -r 'select(.took_foreground) | .driver' | paste -sd, -)
  # The island must report the driver it was asked for (warp = started with no flag).
  local wrong; wrong=$(grep '^MEASURE' <<<"$results" | sed 's/^MEASURE //' | jq -r 'select(.renderer != "d2d-dcomp-" + .driver) | "\(.driver):\(.renderer)"' | paste -sd, -)
  local left; left=$(grep -c '^KILLED' <<<"$out")
  [ "$got" -eq "$expected" ] || rc=1
  [ -z "$stolen" ] || rc=1
  [ -z "$wrong" ] || rc=1
  local info="drivers=$got/$expected renderer_mismatch=[${wrong}] took_foreground=[${stolen}] killed_after_quit=$left log=$LOG_DIR/pc-measure.log"
  if [ $rc -eq 0 ]; then line PASS pc-measure "$info" "$t0"; else line FAIL pc-measure "$info" "$t0"; fi
  return $rc
}

cmd_pc_show() {
  local snap=${1:-}
  local T0 t0 out rc=0; T0=$(now)

  build_win pc-build || return 1

  # ONE relaunch = 2 enishi round trips: tar into shima\.wnl-staging, then one PowerShell exec
  # that stops the running settings window (exact image path; the exe is locked while it runs),
  # swaps the new exe in, launches it without activation (SW_SHOWNOACTIVATE ->
  # with_active(false)), waits for its window (eframe shows it after the first frame) and
  # returns a PrintWindow PNG.
  t0=$(now)
  local png; png="$CAPTURES/$(date +%Y%m%d-%H%M%S).png"
  local act=(); [ "${WNL_ACTIVATE:-0}" = 1 ] && act=(--activate)
  out=$($PC relaunch "$WIN_SETTINGS_EXE" --to "$PC_SUBDIR" --capture "$png" "${act[@]}" 2>&1)
  local res; res=$(grep '^\[pc\] relaunch' <<<"$out" | tail -1)
  local pid hwnd fg
  pid=$(sed -n 's/.* pid=\([0-9]*\) .*/\1/p' <<<"$res")
  hwnd=$(sed -n 's/.* hwnd=\([0-9]*\) .*/\1/p' <<<"$res")
  fg=$(sed -n 's/.* foreground=\([A-Za-z?]*\) .*/\1/p' <<<"$res")
  if grep -q '^\[pc\] relaunch .* ok ' <<<"$res"; then
    line PASS pc-relaunch "pid=$pid hwnd=$hwnd $(grep -o 'window_ms=[0-9]*' <<<"$res") foreground=$fg \
$(grep -o 'replaced=\[[0-9,]*\]' <<<"$res") $(grep -o 'push=[^ ]*' <<<"$res") $(grep -o 'exec=[^ ]*' <<<"$res")" "$t0"
    line PASS pc-capture "png=$png size=$(sed -n 's/.* size=\([0-9x]*\) .*/\1/p' <<<"$res")" "$(now)"
  else echo "$out"; line FAIL pc-relaunch "" "$t0"; return 1; fi
  # focus safety: the test window must never own the user's foreground (WNL_ACTIVATE=1 opts out)
  if [ "$fg" = TAKEN ] && [ "${WNL_ACTIVATE:-0}" != 1 ]; then
    line FAIL pc-focus "foreground=TAKEN (the app activated itself)" "$(now)"; rc=1
  fi

  if [ -n "$snap" ]; then
    t0=$(now)
    out=$(python3 tools/compare_capture.py "$png" "$SNAP_DIR/$snap.png" 2>&1); local crc=$?
    echo "$out"
    [ $crc -ne 0 ] && rc=1
    if [ $crc -eq 0 ]; then line PASS pc-compare "snapshot=$snap" "$t0"; else line FAIL pc-compare "snapshot=$snap" "$t0"; fi
  fi
  local verdict=PASS; [ "$rc" -ne 0 ] && verdict=FAIL
  echo "CAPTURE $png"
  echo "WINDOW pid=$pid hwnd=$hwnd  (windows_ui_snapshot {window:{hwnd:$hwnd}}; close with ./dev.sh pc-stop)"
  line $verdict pc-show "" "$T0"
  [ $verdict = PASS ]
}

case "${1:-}" in
  test) cmd_test ;;
  snap-update) cmd_snap_update ;;
  clippy) cmd_clippy ;;
  build-win) build_win ;;
  pc-selftest) cmd_pc_selftest ;;
  pc-measure) shift; cmd_pc_measure "${1:-}" ;;
  pc-show) shift; cmd_pc_show "${1:-}" ;;
  pc-stop) cmd_pc_stop ;;
  *) sed -n '2,24p' "$0"; exit 2 ;;
esac
rc=$?
if [ $rc -eq 0 ]; then echo "RESULT PASS"; else echo "RESULT FAIL"; fi
exit $rc
