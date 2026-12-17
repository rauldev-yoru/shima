#!/usr/bin/env bash
# dev.sh — agent dev loop for templates/shima (shima).
#
#   ./dev.sh test            cargo test (unit + kittest UI tests, headless)       -> PASS/FAIL test ...
#   ./dev.sh snap-update     re-record failing snapshots (UPDATE_SNAPSHOTS=1)      -> PASS/FAIL snap-update ...
#   ./dev.sh clippy          clippy native + cargo xwin clippy (msvc)             -> PASS/FAIL clippy-<target> ...
#   ./dev.sh pc-show [SNAP]  xwin release build -> pc.py relaunch (push, stop old, swap, launch
#                            without taking the foreground, capture PNG locally; 2 enishi round
#                            trips) -> optionally pixel-compare the client area with
#                            tests/snapshots/SNAP.png. WNL_ACTIVATE=1 lets the window take focus.
#   ./dev.sh pc-stop         close the app on the PC (exact image path)
#
# Every step prints one parseable line: `PASS|FAIL <step> <key=value>... <secs>s`.
# Exit code is non-zero on the first FAIL.
set -uo pipefail
export LC_ALL=C # parseable numbers (no locale decimal comma)
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"

ROOT="$(pwd)"
PC="python3 $ROOT/tools/pc.py"
APP=shima
PC_SUBDIR=shima
PC_EXE="$PC_SUBDIR\\$APP.exe"
TARGET=x86_64-pc-windows-msvc
if [[ -z "${CARGO_TARGET_DIR:-}" ]] && [[ -w /mnt/fast-disk-2/dev ]]; then
  export CARGO_TARGET_DIR=/mnt/fast-disk-2/dev/cargo-target/shima  # AGENTS.md fast-disk rule
fi
TARGET_DIR="${CARGO_TARGET_DIR:-target}"
WIN_EXE="$TARGET_DIR/$TARGET/release/$APP.exe"
LOG_DIR="${TMPDIR:-/tmp}/shima-dev"
mkdir -p "$LOG_DIR"

now() { date +%s.%N; }
secs() { printf '%.2f' "$(echo "$(now) - $1" | bc)"; }
line() { echo "$1 $2${3:+ $3} $(secs "$4")s"; }

run_tests() { # $1 = step name, rest = env assignments
  local step=$1; shift
  local t0 log; t0=$(now); log="$LOG_DIR/$step.log"
  env "$@" cargo test --color never >"$log" 2>&1
  local rc=$?
  local passed failed
  passed=$(grep -o '[0-9]* passed' "$log" | awk '{s+=$1} END {print s+0}')
  failed=$(grep -o '[0-9]* failed' "$log" | awk '{s+=$1} END {print s+0}')
  rm -f tests/snapshots/*.old.png
  if [ $rc -eq 0 ]; then
    line PASS "$step" "passed=$passed failed=0" "$t0"
  else
    # surface the important bits for the agent: failing tests, snapshot diffs, compile errors
    grep -E '^error(\[|:)|panicked at|did not match snapshot|Missing snapshot|^test .* FAILED' "$log" | head -40
    for d in tests/snapshots/*.diff.png; do [ -e "$d" ] && echo "DIFF $(pwd)/$d"; done
    line FAIL "$step" "passed=$passed failed=$failed log=$log" "$t0"
    return 1
  fi
}

cmd_test() { run_tests test; }

cmd_snap_update() {
  run_tests snap-update UPDATE_SNAPSHOTS=1 || return 1
  rm -f tests/snapshots/*.diff.png tests/snapshots/*.new.png
  for f in tests/snapshots/*.png; do echo "SNAPSHOT $(pwd)/$f"; done
}

cmd_clippy() {
  local t0 rc=0
  t0=$(now)
  if cargo clippy --all-targets --color never -- -D warnings >"$LOG_DIR/clippy-linux.log" 2>&1; then
    line PASS clippy-linux "" "$t0"
  else
    grep -E '^(error|warning)' -A6 "$LOG_DIR/clippy-linux.log" | head -40
    line FAIL clippy-linux "log=$LOG_DIR/clippy-linux.log" "$t0"; rc=1
  fi
  t0=$(now)
  if cargo xwin clippy --target $TARGET --color never -- -D warnings >"$LOG_DIR/clippy-msvc.log" 2>&1; then
    line PASS clippy-msvc "" "$t0"
  else
    grep -E '^(error|warning)' -A6 "$LOG_DIR/clippy-msvc.log" | head -40
    line FAIL clippy-msvc "log=$LOG_DIR/clippy-msvc.log" "$t0"; rc=1
  fi
  return $rc
}

cmd_pc_stop() {
  local t0 out; t0=$(now)
  out=$($PC stop "$PC_EXE" 2>&1); local rc=$?
  local stopped; stopped=$(sed -n 's/.*stopped=\[\([^]]*\)\].*/\1/p' <<<"$out" | tail -1)
  if [ $rc -eq 0 ]; then line PASS pc-stop "stopped=[$stopped]" "$t0"; else echo "$out"; line FAIL pc-stop "" "$t0"; return 1; fi
}

cmd_pc_show() {
  local snap=${1:-}
  local T0 t0 out rc=0; T0=$(now)

  t0=$(now)
  if cargo xwin build --release --target $TARGET --color never >"$LOG_DIR/xwin-build.log" 2>&1; then
    line PASS pc-build "exe=$WIN_EXE size=$(stat -c %s "$WIN_EXE")" "$t0"
  else
    grep -E '^error' -A8 "$LOG_DIR/xwin-build.log" | head -40
    line FAIL pc-build "log=$LOG_DIR/xwin-build.log" "$t0"; return 1
  fi

  # ONE relaunch = 2 enishi round trips: tar into shima\.wnl-staging, then one PowerShell
  # exec that stops the running copy (exact image path; the exe is locked while it runs), swaps
  # the new exe in, launches it without activation (SW_SHOWNOACTIVATE -> with_active(false)),
  # waits for the window (eframe shows it after the first frame) and returns a PrintWindow PNG.
  t0=$(now)
  local png; png="$(pwd)/.pc-captures/$(date +%Y%m%d-%H%M%S).png"
  local act=(); [ "${WNL_ACTIVATE:-0}" = 1 ] && act=(--activate)
  out=$($PC relaunch "$WIN_EXE" --to "$PC_SUBDIR" --capture "$png" "${act[@]}" 2>&1)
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
    out=$(python3 tools/compare_capture.py "$png" "tests/snapshots/$snap.png" 2>&1); local crc=$?
    echo "$out"
    [ $crc -ne 0 ] && rc=1
    if [ $crc -eq 0 ]; then line PASS pc-compare "snapshot=$snap" "$t0"; else line FAIL pc-compare "snapshot=$snap" "$t0"; fi
  fi
  local verdict=PASS; [ "${rc:-0}" -ne 0 ] && verdict=FAIL
  echo "CAPTURE $png"
  echo "WINDOW pid=$pid hwnd=$hwnd  (windows_ui_snapshot {window:{hwnd:$hwnd}}; close with ./dev.sh pc-stop)"
  line $verdict pc-show "" "$T0"
  [ $verdict = PASS ]
}

case "${1:-}" in
  test) cmd_test ;;
  snap-update) cmd_snap_update ;;
  clippy) cmd_clippy ;;
  pc-show) shift; cmd_pc_show "${1:-}" ;;
  pc-stop) cmd_pc_stop ;;
  *) sed -n '2,14p' "$0"; exit 2 ;;
esac
