#!/usr/bin/env bash
# dev.sh — agent dev loop for the shima workspace (shima-core, shima, shima-settings, shima-plugin, examples/hello).
#
#   ./dev.sh test               cargo test --workspace (core + island model + settings kittest)
#                               + tools/test_pc.py (pc.py path guard)
#   ./dev.sh snap-update        re-record failing settings snapshots (UPDATE_SNAPSHOTS=1)
#   ./dev.sh clippy             clippy native + cargo xwin clippy (msvc), whole workspace
#   ./dev.sh build-win          xwin release build of shima.exe + shima-settings.exe + the hello
#                               example plugin (sizes)
#   ./dev.sh plugin-check       debug build of shima + hello, then `shima --plugin-check` (protocol
#                               conformance; cut at 60 s, `timeout` 120 s) on the Rust example
#                               (SDK) and the Python one (no SDK)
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
#                               --plugin-check PASS, quit leaves no plugin process. If the PC exec
#                               times out, the orphaned script and the island are stopped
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
WIN_HELLO_EXE="$TARGET_DIR/$TARGET/release/hello.exe"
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
  if cargo xwin build --release --target $TARGET -p shima -p shima-settings -p shima-example-hello --color never >"$LOG_DIR/xwin-build.log" 2>&1; then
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
    line FAIL pc-plugins-run "exec timed out; script and island stopped log=$LOG_DIR/pc-plugins.log" "$t0"; return 1
  fi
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
  local rev0; rev0=$(jq '[.[] | .p.hello.view_rev // 0] | map(select(. > 0)) | first // 0' <<<"$js")
  step pc-plugin-hello ".hello.state == \"Running\" and .hello.view_rev > $rev0 and .hello.restarts == 0" \
    "\"state=\(.hello.state) rev=$rev0->\(.hello.view_rev) restarts=\(.hello.restarts) pid=\(.hello.pid)\""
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
  step pc-plugin-py ".[\"hello-py\"].state == \"Running\" and .[\"hello-py\"].view_rev >= 2" \
    "\"state=\(.[\"hello-py\"].state) rev=\(.[\"hello-py\"].view_rev) alerts=\(.[\"hello-py\"].alerts | @json)\""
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
  plugin-check) cmd_plugin_check ;;
  pc-plugins) cmd_pc_plugins ;;
  pc-selftest) cmd_pc_selftest ;;
  pc-measure) shift; cmd_pc_measure "${1:-}" ;;
  pc-show) shift; cmd_pc_show "${1:-}" ;;
  pc-stop) cmd_pc_stop ;;
  *) sed -n '2,42p' "$0"; exit 2 ;;
esac
rc=$?
if [ $rc -eq 0 ]; then echo "RESULT PASS"; else echo "RESULT FAIL"; fi
exit $rc
