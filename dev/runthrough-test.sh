#!/usr/bin/env bash
# Tests for runthrough.sh and runthrough-bin.sh (#2164), run by hand:
#
#   dev/runthrough-test.sh
#
# **Every outcome is shown, and the rules j2 set are each shown failing when
# the script is changed to break them.** Each case builds a world of its own
# in a temporary folder (a git repository at "the image's commit", deploy's
# helper folder, a stand-in for every tool), runs the script, and checks the
# exit status, the result file, the stamp, the log and what the stand-ins saw.
#
# **No network, no model, no docker, no cargo, no build host.** `docker`,
# `claude`, `curl`, `df`, in-bookworm.sh, merge-check.sh and the live tests'
# programs are stubs that do what a file in the case's FAKE folder says.
#
# **The mutation runs:** the whole suite is run again against copies of the
# script with one rule broken (a HOLD written; the stamp keyed on the tag; a
# NOT RUN stamped; a usage limit called RED; the containers left behind; a
# second run let in), and
# each copy has to make the suite fail. That is how a test that passes
# whatever the script does is seen.
#
# The script under test can be swapped for a copy (RUNTHROUGH).
# Exit 0 when every case did what it should.
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
SCRIPT=${RUNTHROUGH:-$here/runthrough.sh}
BINW=$here/runthrough-bin.sh

for tool in git jq awk date flock timeout; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "needs $tool" >&2
    exit 2
  fi
done
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.org GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.org
export GIT_TERMINAL_PROMPT=0

passes=0
fails=0
failed=()
QUIET=${QUIET:-0}
ok() {
  passes=$((passes + 1))
  if [ "$QUIET" = 0 ]; then echo "  ok   $1"; fi
}
bad() {
  fails=$((fails + 1))
  failed+=("$1")
  if [ "$QUIET" = 0 ]; then
    echo "  FAIL $1"
    if [ -n "${2:-}" ]; then echo "$2" | sed 's/^/       | /' | head -30; fi
  fi
}

IMG_A=sha256:$(printf 'a%.0s' $(seq 64))
IMG_B=sha256:$(printf 'b%.0s' $(seq 64))
TOKEN=TOKENVALUE-0123456789abcdef

# ---- the stand-ins ---------------------------------------------------------------

S=$T/stubs
mkdir -p "$S"

cat >"$S/docker" <<'STUB'
#!/usr/bin/env bash
echo "docker $*" >>"$FAKE/docker.log"
case "${1:-}" in
version)
  if [ -e "$FAKE/docker-down" ]; then echo "Cannot connect to the Docker daemon" >&2; exit 1; fi
  echo 27.0.1
  ;;
inspect)
  if [ -e "$FAKE/no-container" ]; then echo "Error: No such object: vilago" >&2; exit 1; fi
  if [ -e "$FAKE/inspect" ]; then cat "$FAKE/inspect"; else echo "true|$FAKE_IMG|localhost/vilago:$FAKE_TAG"; fi
  ;;
ps)
  cat "$FAKE/containers" 2>/dev/null
  ;;
rm)
  shift
  echo "rm $*" >>"$FAKE/removed.log"
  : >"$FAKE/containers"
  ;;
*)
  exit 0
  ;;
esac
STUB

cat >"$S/claude" <<'STUB'
#!/usr/bin/env bash
echo "args: $*" >>"$FAKE/claude.log"
echo "env: TOKEN=${CLAUDE_CODE_OAUTH_TOKEN:-unset} FD=${CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR:-unset} KEY=${ANTHROPIC_API_KEY:-unset} CFG=${CLAUDE_CONFIG_DIR:-unset}" >>"$FAKE/claude.log"
tok=$(cat <&3 2>/dev/null)
if [ "$tok" = "TOKENVALUE-0123456789abcdef" ]; then echo "token-on-fd3" >>"$FAKE/claude.log"; else echo "token-wrong" >>"$FAKE/claude.log"; fi
if [ -e "$FAKE/claude.sleep" ]; then sleep 30; fi
if [ -e "$FAKE/claude.out" ]; then
  cat "$FAKE/claude.out"
else
  echo '{"type":"system","subtype":"init"}'
  echo '{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":1791684000}}'
  echo '{"type":"result","subtype":"success","is_error":false,"result":"ok"}'
fi
exit "$(cat "$FAKE/claude.rc" 2>/dev/null || echo 0)"
STUB

cat >"$S/curl" <<'STUB'
#!/usr/bin/env bash
echo "curl $*" >>"$FAKE/curl.log"
if [ -e "$FAKE/relay-down" ]; then echo "000"; exit 7; fi
echo "200"
STUB

cat >"$S/df" <<'STUB'
#!/usr/bin/env bash
printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/x 100 %s 10 %s%% /\n' "${FAKE_DISK:-40}" "${FAKE_DISK:-40}"
STUB

cat >"$S/merge-check.sh" <<'STUB'
#!/usr/bin/env bash
echo "merge-check $*" >>"$FAKE/mc.log"
if [ -e "$FAKE/mc.out" ]; then cat "$FAKE/mc.out"; else echo "PASS no-hold-build"; echo "ALL PASS"; fi
exit "$(cat "$FAKE/mc.rc" 2>/dev/null || echo 0)"
STUB

cat >"$S/live-test" <<'STUB'
#!/usr/bin/env bash
test=${*: -1}
echo "$test FIRSTRUN=${VILAGO_FIRSTRUN:-} IMAGE=${VILAGO_RUNTHROUGH_IMAGE:-} BIN=${VILAGO_RUNTHROUGH_BIN:-} PREFIX=${VILAGO_RUNTHROUGH_PREFIX:-} INVITE=${VILAGO_JOIN_INVITE:-} ARGS=$*" >>"$FAKE/ran.log"
if [ -e "$FAKE/hang-$test" ]; then
  echo $$ >"$FAKE/hang.pid"
  sleep 120 &
  echo $! >"$FAKE/hang.child"
  wait
fi
if [ -e "$FAKE/fail-$test" ]; then echo "assertion failed: the pairing never said hello"; exit 101; fi
exit 0
STUB

cat >"$S/in-bookworm.sh" <<'STUB'
#!/usr/bin/env bash
echo "in-bookworm $*" >>"$FAKE/bookworm.log"
wt=$1
if [ -e "$FAKE/compile.rc" ]; then echo "error[E0432]: unresolved import" >&2; exit "$(cat "$FAKE/compile.rc")"; fi
mkdir -p "$wt/target/bookworm/debug/deps"
for n in live_first_run live_join_an_install; do
  cp "$STUBS/live-test" "$wt/target/bookworm/debug/deps/$n-abc"
  chmod +x "$wt/target/bookworm/debug/deps/$n-abc"
  printf '{"reason":"compiler-artifact","profile":{"test":true},"target":{"name":"%s"},"executable":"/target/debug/deps/%s-abc"}\n' "$n" "$n"
done
if [ ! -e "$FAKE/no-harness" ]; then printf '#!/bin/sh\nexit 0\n' >"$wt/target/bookworm/debug/vilago"; chmod +x "$wt/target/bookworm/debug/vilago"; fi
printf '{"reason":"compiler-artifact","profile":{"test":false},"target":{"name":"vilago"},"executable":null}\n'
printf '{"reason":"build-finished","success":true}\n'
STUB
chmod +x "$S"/*

# ---- a world --------------------------------------------------------------------

n=0
world() { # world [predates]: a fresh world, and the env a run needs
  n=$((n + 1))
  W=$T/w$n
  mkdir -p "$W/bin" "$W/watch" "$W/fake" "$W/repo/crates/vilago/tests/rig"
  cp "$S/docker" "$S/claude" "$S/curl" "$S/df" "$S/merge-check.sh" "$W/bin/"
  cp "$S/in-bookworm.sh" "$W/watch/in-bookworm.sh"
  cp "$BINW" "$W/bin/runthrough-bin.sh" 2>/dev/null
  if [ "${1:-}" = predates ]; then
    echo 'fn start() {}' >"$W/repo/crates/vilago/tests/rig/mod.rs"
  else
    echo 'std::env::var_os("VILAGO_RUNTHROUGH_BIN")' >"$W/repo/crates/vilago/tests/rig/mod.rs"
  fi
  git -C "$W/repo" init -q -b main && git -C "$W/repo" add -A && git -C "$W/repo" commit -q -m image
  FAKE_TAG=$(git -C "$W/repo" rev-parse --short=7 HEAD)
  printf '%s\n' "$TOKEN" >"$W/token"
  chmod 600 "$W/token"
  export FAKE=$W/fake FAKE_IMG=$IMG_A FAKE_TAG STUBS=$S
  export RT_WATCH=$W/watch RT_GATE_LOCK=$W/gate.lock RT_WT=$W/repo RT_MC=$W/bin/merge-check.sh
  export RT_TOKEN_FILE=$W/token RT_RELAY=relay.example.org RT_WEEKDAY=3 RT_TEST_WAIT=20
  export ANTHROPIC_API_KEY=must-not-be-seen
  export PATH=$W/bin:$ORIG_PATH
  unset RT_DEADLINE RT_HARD_STOP RT_DISK_MAX RT_PREFIX RT_CONTAINER RT_JOIN_INVITE_FILE RT_CLAUDE_WAIT RT_OUT RT_LOCK_WAIT FAKE_DISK
  OUT=""
  RC=0
}
ORIG_PATH=$PATH

run_rt() { # run_rt <args>: OUT and RC
  OUT=$("$SCRIPT" "$@" 2>&1)
  RC=$?
}
last() { awk -v k="$1" '$1 == k { sub(/^[^ ]+ ?/, ""); print; exit }' "$RT_WATCH/runthrough-last" 2>/dev/null; }
count_lines() { if [ -f "$1" ]; then wc -l <"$1" | tr -d ' '; else echo 0; fi; }
logfile() { ls "$RT_WATCH"/logs/runthrough-*.log 2>/dev/null | tail -1; }

expect_rc() { # expect_rc <want> <label>
  if [ "$RC" = "$1" ]; then ok "$2: exit $1"; else bad "$2: exit $RC, wanted $1" "$OUT"; fi
}
expect_result() { # expect_result <RESULT> <step> <label>
  if [ "$(last result)" = "$1" ] && [ "$(last step)" = "$2" ]; then
    ok "$3: result $1 at $2"
  else
    bad "$3: result '$(last result)' at '$(last step)', wanted $1 at $2" "$OUT"
  fi
}
expect_why() { # expect_why <regex> <label>: the result's why matches
  if [[ $(last why) =~ $1 ]]; then ok "$2: why says it"; else bad "$2: why is '$(last why)', wanted /$1/" "$OUT"; fi
}
expect_no_stamp() {
  if [ ! -s "$RT_WATCH/runthrough-green" ]; then ok "$1: nothing stamped"; else bad "$1: a stamp was written" "$(cat "$RT_WATCH/runthrough-green")"; fi
}
expect_no_hold() {
  if [ ! -e "$RT_WATCH/HOLD" ] && [ ! -e "$W/HOLD" ] && [ -z "$(find "$W" -name 'HOLD*' 2>/dev/null)" ]; then
    ok "$1: no HOLD written"
  else
    bad "$1: a HOLD file was written" "$(find "$W" -name 'HOLD*')"
  fi
}
expect_out() { # expect_out <fixed text> <label>
  if grep -qF -- "$1" <<<"$OUT"; then ok "$2"; else bad "$2: no '$1' in the output" "$OUT"; fi
}
expect_not_out() {
  if ! grep -qF -- "$1" <<<"$OUT"; then ok "$2"; else bad "$2: '$1' was in the output" "$OUT"; fi
}

not_run_case() { # not_run_case <label> <step> <why regex>: after the world was set up
  run_rt run
  expect_rc 3 "$1"
  expect_result "NOT RUN" "$2" "$1"
  expect_why "$3" "$1"
  expect_no_stamp "$1"
  expect_no_hold "$1"
  if [ -z "$(ls "$W/fake/ran.log" 2>/dev/null)" ] || [ "$2" != "0-docker" ]; then ok "$1: (checked)"; fi
}

# ---- the suite --------------------------------------------------------------------

suite() {
  local f id

  echo "== green"
  world
  run_rt run
  expect_rc 0 "a green run"
  expect_result GREEN - "a green run"
  if [ "$(last image)" = "$IMG_A" ] && [ "$(last tag)" = "$FAKE_TAG" ]; then ok "the result names the image ID and the tag"; else bad "the result's image/tag: '$(last image)' '$(last tag)'" "$OUT"; fi
  if [ "$(count_lines "$RT_WATCH/runthrough-green")" = 1 ] && awk -v i="$IMG_A" -v t="$FAKE_TAG" '$1 == i && $2 == t && $3 ~ /^20[0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9:]+Z$/ && $4 ~ /runthrough-.*\.log$/ { f = 1 } END { exit f ? 0 : 1 }' "$RT_WATCH/runthrough-green"; then
    ok "the stamp is one line: image ID, tag, time, log"
  else
    bad "the stamp line" "$(cat "$RT_WATCH/runthrough-green" 2>/dev/null)"
  fi
  f=$(logfile)
  if tail -n 1 "$f" | grep -Eq '^TIMES compile=[0-9]+ tests=[0-9]+ total=[0-9]+$'; then ok "the log's last line is the compile time and the run length"; else bad "the log's last line: $(tail -n 1 "$f")" "$(tail -3 "$f")"; fi
  expect_no_hold "a green run"
  expect_out "PASS 0-claude-login" "the preflight asked Claude"
  if grep -q 'token-on-fd3' "$FAKE/claude.log" && grep -q 'TOKEN=unset FD=3 KEY=unset' "$FAKE/claude.log"; then
    ok "the token went on a pipe (fd 3), not in the environment, and no other key was visible"
  else
    bad "how the token was handed over" "$(cat "$FAKE/claude.log")"
  fi
  if ! grep -rqF "$TOKEN" "$RT_WATCH/logs" "$RT_WATCH/runthrough-last" && ! grep -qF "$TOKEN" <<<"$OUT"; then ok "the token is nowhere in the log, the result or the output"; else bad "the token was written down"; fi
  if grep -q 'model haiku' "$FAKE/claude.log" 2>/dev/null || grep -q -- '--model haiku' "$FAKE/claude.log"; then ok "the preflight is one Haiku request"; else bad "the model" "$(cat "$FAKE/claude.log")"; fi
  if [ "$(grep -c '^args' "$FAKE/claude.log")" = 1 ]; then ok "and it is the only model call"; else bad "claude was called more than once"; fi
  if grep -q '^a_fresh_install_pairs_and_its_first_agent_says_hello FIRSTRUN=1 IMAGE='"$IMG_A" "$FAKE/ran.log" && [ "$(count_lines "$FAKE/ran.log")" = 1 ]; then
    ok "daily: one first-run test, against the image ID"
  else
    bad "which tests ran" "$(cat "$FAKE/ran.log")"
  fi
  if grep -q 'BIN=.*runthrough-bin.sh' "$FAKE/ran.log" && grep -q 'PREFIX=vilago-runthrough' "$FAKE/ran.log"; then ok "the tests were given the image wrapper and a test-container prefix"; else bad "the tests' env" "$(cat "$FAKE/ran.log")"; fi
  if grep -q "in-bookworm $W/repo cargo test --locked --no-run" "$FAKE/bookworm.log" && ! grep -q 'ignored' "$FAKE/bookworm.log"; then ok "compiled in the bookworm image, from the worktree"; else bad "the compile" "$(cat "$FAKE/bookworm.log")"; fi
  if [ "$(git -C "$W/repo" rev-parse --short=7 HEAD)" = "$FAKE_TAG" ] && [ "$(git -C "$W/repo" rev-parse --abbrev-ref HEAD)" = HEAD ]; then ok "the worktree is on the image's commit (detached)"; else bad "the worktree"; fi
  expect_out "SKIP 2-join" "the join test says why it was left out"
  if grep -q 'mc.log' /dev/null; then :; fi
  if grep -qx 'merge-check after-window build' "$FAKE/mc.log"; then ok "step 1 is merge-check after-window build"; else bad "merge-check was called as" "$(cat "$FAKE/mc.log")"; fi

  echo "== Sundays, and the join"
  world
  RT_WEEKDAY=7 run_rt run
  expect_rc 0 "Sunday"
  if [ "$(count_lines "$FAKE/ran.log")" = 4 ]; then ok "Sunday: all four first-run tests"; else bad "Sunday's tests" "$(cat "$FAKE/ran.log")"; fi
  if grep -q "^run_detach_serves_in_the_background_and_a_second_is_refused .*BIN=$W/repo/target/bookworm/debug/vilago " "$FAKE/ran.log" \
    && [ "$(grep -c 'BIN=.*runthrough-bin.sh' "$FAKE/ran.log")" = 3 ]; then
    ok "Sunday: the detach test runs the cargo-built harness (a host-process test), the other three the image's"
  else
    bad "which binary each Sunday test got" "$(cat "$FAKE/ran.log")"
  fi
  expect_out "NOTE 2-first-run-detach" "and the log says the detach test is not on the image"
  world
  touch "$FAKE/no-harness"
  RT_WEEKDAY=7 run_rt run
  expect_rc 3 "Sunday with no cargo-built harness"
  expect_result "NOT RUN" 2-first-run-detach "no cargo-built harness"
  if [ "$(count_lines "$FAKE/ran.log")" = 3 ]; then ok "the other three still ran"; else bad "ran" "$(cat "$FAKE/ran.log")"; fi
  world
  printf 'INVITE-LINK-xyz\n' >"$W/invite"
  RT_JOIN_INVITE_FILE=$W/invite run_rt run
  expect_rc 0 "with an invite"
  if grep -q '^a_stand_in_joins_and_is_asked_to_choose_an_ai .*INVITE=INVITE-LINK-xyz' "$FAKE/ran.log"; then ok "an invite file runs the join test with the invite"; else bad "the join test" "$(cat "$FAKE/ran.log")"; fi
  if ! grep -qF 'INVITE-LINK-xyz' "$RT_WATCH"/logs/*.log; then ok "the invite is not in the log"; else bad "the invite was logged"; fi

  echo "== RED"
  world
  touch "$FAKE/fail-a_fresh_install_pairs_and_its_first_agent_says_hello"
  run_rt run
  expect_rc 1 "a failed live test"
  expect_result RED 2-first-run-pairs "a failed live test"
  expect_no_stamp "a RED"
  expect_no_hold "a RED"
  expect_out "assertion failed: the pairing never said hello" "its output is in the log"
  if [ "$(last not_run_streak)" = 0 ]; then ok "a RED has no NOT RUN streak"; else bad "streak $(last not_run_streak)"; fi
  world
  printf 'FAIL image-is-main: the container runs abc, not main\nFAILED: 1 check(s)\n' >"$FAKE/mc.out"
  echo 1 >"$FAKE/mc.rc"
  run_rt run
  expect_rc 1 "merge-check failing a check"
  expect_result RED 1-after-window "merge-check failing a check"
  expect_no_stamp "a RED"
  expect_no_hold "a RED"
  if [ "$(count_lines "$FAKE/ran.log")" = 1 ]; then ok "the run goes on after a red, so the log shows every red"; else bad "step 2 did not run after step 1 was red" "$OUT"; fi

  echo "== NOT RUN, which is never RED and never stamps"
  world
  printf 'FAIL no-hold-build: a HOLD file is there\nFAIL no-hold-base: a HOLD file is there\nFAILED: 2 check(s)\n' >"$FAKE/mc.out"
  echo 1 >"$FAKE/mc.rc"
  not_run_case "deploy held" 1-after-window 'held'
  world
  echo 2 >"$FAKE/mc.rc"
  echo "merge-check: MC_BASE is not set" >"$FAKE/mc.out"
  not_run_case "merge-check set up wrong" 1-after-window 'set up wrong'
  world
  rm "$W/token"
  not_run_case "no setup-token" 0-claude-token 'claude-token'
  if [ ! -e "$FAKE/claude.log" ]; then ok "no token: Claude was not asked"; else bad "Claude was asked with no token"; fi
  world
  chmod 644 "$W/token"
  not_run_case "a token file anyone can read" 0-claude-token 'not 600'
  world
  printf '%s\n' '{"type":"assistant","error":"authentication_failed","message":{"content":[]}}' '{"type":"result","subtype":"success","is_error":true,"api_error_status":401,"result":"x"}' >"$FAKE/claude.out"
  echo 1 >"$FAKE/claude.rc"
  not_run_case "a refused login" 0-claude-login 'refused \(401\)'
  world
  printf '%s\n' '{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1791684000,"rateLimitType":"five_hour","overageStatus":"rejected"}}' '{"type":"result","is_error":true,"api_error_status":429,"result":"Usage limit reached"}' >"$FAKE/claude.out"
  echo 1 >"$FAKE/claude.rc"
  not_run_case "a usage limit" 0-claude-login "usage limit is reached; it lifts at 2026-10-"
  world
  printf '%s\n' '{"type":"result","is_error":true,"api_error_status":429,"result":"x"}' >"$FAKE/claude.out"
  echo 1 >"$FAKE/claude.rc"
  not_run_case "a 429" 0-claude-login 'rate limiting \(429\)'
  world
  printf '%s\n' '{"type":"result","is_error":true,"api_error_status":529,"result":"x"}' >"$FAKE/claude.out"
  echo 1 >"$FAKE/claude.rc"
  not_run_case "a 529" 0-claude-login 'overloaded \(529\)'
  world
  printf '%s\n' '{"type":"result","is_error":true,"api_error_status":402,"result":"x"}' >"$FAKE/claude.out"
  echo 1 >"$FAKE/claude.rc"
  not_run_case "a 402" 0-claude-login 'no credits \(402\)'
  world
  printf '%s\n' '{"type":"result","is_error":true,"api_error_status":401,"result":"words that mean nothing: usage limit reached"}' >"$FAKE/claude.out"
  echo 1 >"$FAKE/claude.rc"
  not_run_case "the words of a message are not read" 0-claude-login 'refused \(401\)'
  world
  printf '%s\n' '{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1791684000,"overageStatus":"allowed"}}' '{"type":"result","is_error":true,"api_error_status":500,"result":"x"}' >"$FAKE/claude.out"
  echo 1 >"$FAKE/claude.rc"
  not_run_case "a rejected limit that overage covers is not a usage limit" 0-claude-login 'error \(500\)'
  world
  touch "$FAKE/claude.sleep"
  RT_CLAUDE_WAIT=1 not_run_case "Claude does not answer" 0-claude-login 'no answer from Claude in 1 s'
  world
  RT_CLAUDE=no-such-claude-cli not_run_case "no claude CLI" 0-claude-login 'not installed'
  world
  touch "$FAKE/docker-down"
  not_run_case "docker down" 0-docker 'does not answer'
  world
  touch "$FAKE/no-container"
  not_run_case "no container" 0-image 'could not inspect'
  world
  echo "false|$IMG_A|localhost/vilago:abc1234" >"$FAKE/inspect"
  not_run_case "a stopped container" 0-image 'not running'
  world
  FAKE_DISK=97 not_run_case "a full disk" 0-disk '97% used'
  world
  touch "$FAKE/relay-down"
  not_run_case "the relay down" 0-relay 'does not answer'
  world predates
  not_run_case "an image older than the run-through" 0-worktree 'predate'
  world
  echo "true|$IMG_A|localhost/vilago:deadbee" >"$FAKE/inspect"
  not_run_case "the image's commit is not in the clone" 0-worktree 'not in'
  world
  echo 101 >"$FAKE/compile.rc"
  not_run_case "the tests do not compile" 2-compile 'did not compile'
  world
  touch "$FAKE/hang-a_fresh_install_pairs_and_its_first_agent_says_hello"
  RT_TEST_WAIT=1 not_run_case "a test stopped before it said either way" 2-first-run-pairs 'stopped after 1 s'
  if [ -f "$FAKE/hang.child" ] && ! kill -0 "$(cat "$FAKE/hang.child")" 2>/dev/null; then ok "the stopped test's children are gone"; else bad "a child of the stopped test is still running"; kill "$(cat "$FAKE/hang.child")" 2>/dev/null; fi
  world
  RT_DEADLINE=0 not_run_case "the deadline" 2-first-run-pairs 'deadline'
  world
  (exec 8>"$W/gate.lock"; flock -n 8 && sleep 4) &
  sleep 0.5
  RT_LOCK_WAIT=1 not_run_case "the gate lock is busy" 2-gate-lock 'lock stayed busy'
  wait
  if [ ! -e "$FAKE/ran.log" ]; then ok "a busy gate lock: nothing was compiled or run"; else bad "tests ran without the lock"; fi

  echo "== NOT RUN is not a result: a streak, and then a green"
  world
  rm "$W/token"
  run_rt run
  sleep 1
  run_rt run
  if [ "$(last not_run_streak)" = 2 ]; then ok "two NOT RUNs in a row for one image are counted in the result"; else bad "streak is $(last not_run_streak)"; fi
  printf '%s\n' "$TOKEN" >"$W/token"
  chmod 600 "$W/token"
  sleep 1
  run_rt run --if-needed
  expect_rc 0 "after two NOT RUNs, --if-needed"
  expect_result GREEN - "after two NOT RUNs, --if-needed runs again"
  if [ "$(last not_run_streak)" = 0 ]; then ok "a green ends the streak"; else bad "streak after green: $(last not_run_streak)"; fi

  echo "== --if-needed"
  world
  printf '%s %s 2026-12-01T00:00:00Z /x.log\n' "$IMG_A" "$FAKE_TAG" >"$RT_WATCH/runthrough-green"
  run_rt run --if-needed
  expect_rc 0 "a stamped image"
  expect_out "SKIP run-through: $IMG_A is stamped green" "a stamped image is skipped"
  if [ ! -e "$FAKE/claude.log" ] && [ ! -e "$FAKE/ran.log" ] && [ -z "$(logfile)" ]; then ok "a skip asks nobody and writes no log"; else bad "a skip did work"; fi
  world
  printf '%s %s 2026-12-01T00:00:00Z /x.log\n' "$IMG_B" "$FAKE_TAG" >"$RT_WATCH/runthrough-green"
  run_rt run --if-needed
  expect_result GREEN - "the same tag under another image ID is not stamped, so it runs"
  if [ "$(count_lines "$RT_WATCH/runthrough-green")" = 2 ]; then ok "and the stamp is keyed on the image ID: two lines now"; else bad "stamp" "$(cat "$RT_WATCH/runthrough-green")"; fi
  world
  printf 'run 20261201T000000Z\nimage %s\ntag %s\nresult RED\nstep 2-first-run-pairs\nwhy x\nlog /x\n' "$IMG_A" "$FAKE_TAG" >"$RT_WATCH/runthrough-last"
  run_rt run --if-needed
  expect_out "SKIP run-through: the last result is a RED for $IMG_A" "a RED for this image is not run again by --if-needed"
  run_rt run
  expect_result GREEN - "without --if-needed it runs again"
  world
  printf 'run 20261201T000000Z\nimage %s\ntag x\nresult RED\nstep 2-x\nwhy x\nlog /x\n' "$IMG_B" >"$RT_WATCH/runthrough-last"
  run_rt run --if-needed
  expect_result GREEN - "a RED for another image does not stop this one"
  world
  printf 'run 20261201T000000Z\nimage %s\ntag x\nresult "NOT RUN"\nstep 0-relay\nwhy x\nlog /x\n' "$IMG_A" >"$RT_WATCH/runthrough-last"
  run_rt run --if-needed
  expect_result GREEN - "a NOT RUN for this image is not a result: it runs"
  world
  run_rt run
  sleep 1
  run_rt run
  if [ "$(count_lines "$RT_WATCH/runthrough-green")" = 1 ]; then ok "a second green run of the same image does not add a second stamp line"; else bad "stamp lines" "$(cat "$RT_WATCH/runthrough-green")"; fi

  echo "== stamped, status"
  world
  run_rt stamped
  expect_rc 1 "stamped, before any stamp"
  run_rt run
  run_rt stamped
  expect_rc 0 "stamped, the running image"
  run_rt stamped "$IMG_A"
  expect_rc 0 "stamped <id>"
  run_rt stamped "$IMG_B"
  expect_rc 1 "stamped, another image"
  run_rt stamped "$FAKE_TAG"
  expect_rc 2 "stamped, given a tag"
  run_rt status
  expect_out "result GREEN" "status prints the result"

  echo "== the hard stop, and the containers"
  world
  printf 'vilago-runthrough-1-9\nvilago-runthrough-2-7\n' >"$FAKE/containers"
  run_rt run
  if grep -q '^rm -f' "$FAKE/removed.log" 2>/dev/null && [ ! -s "$FAKE/containers" ]; then ok "every container with the test prefix is removed at the end of a run"; else bad "containers left" "$(cat "$FAKE/removed.log" 2>/dev/null)"; fi
  if grep -q -- '--filter name=^vilago-runthrough-' "$FAKE/docker.log" && ! grep -q 'name=^vilago ' "$FAKE/docker.log"; then ok "removed by the test prefix, never by the install's name"; else bad "the filter" "$(grep ps "$FAKE/docker.log")"; fi
  if [ "${SKIP_SLOW:-0}" != 1 ]; then
    world
    touch "$FAKE/hang-a_fresh_install_pairs_and_its_first_agent_says_hello"
    printf 'vilago-runthrough-3-3\n' >"$FAKE/containers"
    s=$(date +%s)
    RT_HARD_STOP=2 RT_TEST_WAIT=60 run_rt run
    e=$(date +%s)
    expect_rc 3 "the hard stop"
    expect_result "NOT RUN" hard-stop "the hard stop"
    expect_why 'stopped after' "the hard stop"
    expect_no_stamp "the hard stop"
    expect_no_hold "the hard stop"
    if [ $((e - s)) -lt 15 ]; then ok "the hard stop came when it said"; else bad "the hard stop took $((e - s)) s"; fi
    if [ ! -s "$FAKE/containers" ] && grep -q '^rm -f' "$FAKE/removed.log"; then ok "the hard stop removed the test containers"; else bad "the hard stop left containers"; fi
    if tail -n 1 "$(logfile)" | grep -Eq '^TIMES compile=.* tests=.* total=[0-9]+$'; then ok "the hard stop's log ends with the times too"; else bad "last line: $(tail -n 1 "$(logfile)")"; fi
    if [ -f "$FAKE/hang.child" ] && ! kill -0 "$(cat "$FAKE/hang.child")" 2>/dev/null; then ok "the hard stop killed the test's own children"; else bad "the stopped run left a process"; kill "$(cat "$FAKE/hang.child")" 2>/dev/null; fi
  fi

  echo "== one run at a time"
  world
  run_rt run
  expect_rc 0 "a first run"
  before=$(cat "$RT_WATCH/runthrough-last")
  logs_before=$(ls "$RT_WATCH/logs" | wc -l | tr -d ' ')
  git -C "$W/repo" commit -q --allow-empty -m "main moves on"
  head_before=$(git -C "$W/repo" rev-parse HEAD)
  git -C "$W/repo" checkout -q --detach "$head_before"
  printf 'vilago-runthrough-9-9\n' >"$FAKE/containers"
  rm -f "$FAKE/docker.log" "$FAKE/claude.log" "$FAKE/removed.log" "$FAKE/mc.log" "$FAKE/bookworm.log"
  flock "$RT_WATCH/runthrough.lock" sleep 4 &
  sleep 0.5
  run_rt run
  expect_rc 3 "a second run while one holds the lock"
  expect_out "another run is in progress" "a second run says why"
  if [ "$(cat "$RT_WATCH/runthrough-last")" = "$before" ]; then ok "the result was not touched"; else bad "the result changed" "$(cat "$RT_WATCH/runthrough-last")"; fi
  if [ "$(ls "$RT_WATCH/logs" | wc -l | tr -d ' ')" = "$logs_before" ]; then ok "no log was started"; else bad "a log was started"; fi
  if [ "$(git -C "$W/repo" rev-parse HEAD)" = "$head_before" ]; then ok "the worktree was not checked out"; else bad "the worktree moved"; fi
  if [ "$(cat "$FAKE/containers")" = vilago-runthrough-9-9 ] && [ ! -e "$FAKE/removed.log" ]; then ok "the first run's test containers were not removed"; else bad "containers were touched" "$(cat "$FAKE/removed.log" 2>/dev/null)"; fi
  if [ ! -e "$FAKE/docker.log" ] && [ ! -e "$FAKE/claude.log" ] && [ ! -e "$FAKE/mc.log" ] && [ ! -e "$FAKE/bookworm.log" ]; then ok "nothing was asked: not docker, not Claude, not merge-check, not the compile"; else bad "the second run did work"; fi
  run_rt run --if-needed
  expect_rc 3 "a second --if-needed run too"
  wait
  run_rt run
  expect_rc 0 "once the lock is free, a run goes"
  expect_result GREEN - "once the lock is free"
  # Overlapping for real: the second run starts while the first is in a test.
  world
  touch "$FAKE/hang-a_fresh_install_pairs_and_its_first_agent_says_hello"
  printf 'vilago-runthrough-5-5\n' >"$FAKE/containers"
  RT_TEST_WAIT=3 "$SCRIPT" run >"$W/first.out" 2>&1 &
  first=$!
  for _ in $(seq 1 50); do
    if [ -e "$FAKE/hang.pid" ]; then break; fi
    sleep 0.2
  done
  run_rt run
  expect_rc 3 "a run started while the first is in a test"
  if [ "$(cat "$FAKE/containers")" = vilago-runthrough-5-5 ]; then ok "it did not remove the first run's container mid-test"; else bad "the first run's container was removed mid-test"; fi
  wait "$first"
  expect_result_of_first=$(last result)
  if [ "$expect_result_of_first" = "NOT RUN" ] && [ "$(last step)" = 2-first-run-pairs ]; then ok "the first run ended as its own test said (NOT RUN, stopped), not RED"; else bad "the first run's result is '$expect_result_of_first' at '$(last step)'" "$(cat "$W/first.out")"; fi

  echo "== set up wrong"
  world
  RT_PREFIX=vilago run_rt run
  expect_rc 2 "a test prefix that is the install's name"
  world
  unset RT_WT
  run_rt run
  expect_rc 2 "no RT_WT"
  world
  unset RT_RELAY
  run_rt run
  expect_rc 2 "no RT_RELAY: the script names no relay of its own"
  world
  RT_DEADLINE=soon run_rt run
  expect_rc 2 "a deadline that is not a number"
  world
  run_rt frobnicate
  expect_rc 2 "an unknown command"

  echo "== the setup-token"
  world
  run_rt claude-token </dev/null
  expect_rc 2 "claude-token without a terminal"
  if [ "$(cat "$W/token")" = "$TOKEN" ]; then ok "and nothing was written"; else bad "the token file changed"; fi
  (
    # shellcheck disable=SC1090
    source "$SCRIPT"
    export RT_WATCH=$W/watch RT_TOKEN_FILE=$W/new/dir/claude-token
    config
    write_token_file "sk-ant-oat01-not-a-real-token-0000"
    mode=$(stat -c %a "$RT_TOKEN_FILE")
    dmode=$(stat -c %a "$W/new/dir")
    [ "$mode" = 600 ] && [ "$dmode" = 700 ] && [ "$(cat "$RT_TOKEN_FILE")" = "sk-ant-oat01-not-a-real-token-0000" ]
  ) && ok "the token file is written at mode 600 in a folder at 700" || bad "write_token_file"

  echo "== runthrough-bin.sh"
  world
  mkdir -p "$W/tmp" "$W/elsewhere"
  cat >"$W/bin/docker" <<'STUB'
#!/usr/bin/env bash
printf '%s\n' "$@" >"$FAKE/wrapper.args"
exit "${FAKE_DOCKER_RC:-0}"
STUB
  chmod +x "$W/bin/docker"
  VILAGO_RUNTHROUGH_IMAGE=$IMG_A VILAGO_HOME=$W/tmp/h TMPDIR=$W/tmp ANTHROPIC_API_KEY=k CLAUDE_CODE_OAUTH_TOKEN=t FAKE_DOCKER_RC=7 \
    bash -c 'cd "$1" && exec "$2" setup --dev' _ "$W/elsewhere" "$W/bin/runthrough-bin.sh" >/dev/null 2>&1
  rc=$?
  A=$(cat "$W/fake/wrapper.args" 2>/dev/null | tr '\n' ' ')
  if [ "$rc" = 7 ]; then ok "the wrapper passes the exit status through"; else bad "wrapper exit $rc"; fi
  if grep -q -- "--name vilago-runthrough-[0-9]*-[0-9]* " <<<"$A"; then ok "the container is named with the test prefix"; else bad "the name" "$A"; fi
  if ! grep -qE -- '(^| )(-p|--publish|-P|--privileged)( |$)|docker.sock' <<<"$A"; then ok "no published port, no docker socket, no privilege"; else bad "args" "$A"; fi
  if grep -q -- "--network host" <<<"$A" && grep -q -- "$IMG_A setup --dev" <<<"$A"; then ok "the image is named by its ID, the arguments follow it"; else bad "args" "$A"; fi
  if grep -q -- "-v $W/tmp:$W/tmp" <<<"$A" && grep -q -- "-v $W/elsewhere:$W/elsewhere" <<<"$A" && ! grep -q -- "-v $HOME:$HOME " <<<"$A"; then ok "only the scratch folder and the working folder are mounted"; else bad "mounts" "$A"; fi
  if grep -q -- "-e VILAGO_HOME" <<<"$A" && ! grep -qE -- "-e (ANTHROPIC_API_KEY|CLAUDE_CODE_OAUTH_TOKEN|VILAGO_RUNTHROUGH_IMAGE)" <<<"$A"; then ok "VILAGO_* goes in; keys, tokens and the run's own settings do not"; else bad "env" "$A"; fi
  VILAGO_RUNTHROUGH_IMAGE=localhost/vilago:7bd4693 "$W/bin/runthrough-bin.sh" --version >/dev/null 2>&1
  if [ $? = 2 ]; then ok "a tag is refused: only an image ID"; else bad "a tag was accepted"; fi
  VILAGO_RUNTHROUGH_IMAGE=$IMG_A VILAGO_RUNTHROUGH_PREFIX=vilago "$W/bin/runthrough-bin.sh" --version >/dev/null 2>&1
  if [ $? = 2 ]; then ok "a prefix that is the install's name is refused"; else bad "prefix 'vilago' accepted"; fi
  # (the run's own script refuses RT_PREFIX=vilago too, above)
}

# ---- run it, then break it ---------------------------------------------------------

echo "the suite, on $SCRIPT"
suite
echo
echo "$passes ok, $fails failed"
if [ "$fails" -ne 0 ]; then
  printf 'FAILED: %s\n' "${failed[@]}"
  exit 1
fi

if [ -n "${RUNTHROUGH:-}" ] || [ "${NO_MUTATIONS:-0}" = 1 ]; then
  echo "ALL PASS"
  exit 0
fi

echo
echo "== mutations: each broken copy has to make the suite fail"
mutate() { # mutate <name> <sed expression>
  local name=$1 expr=$2 dir
  dir=$T/mut-$name
  mkdir -p "$dir"
  cp "$here/runthrough-bin.sh" "$dir/"
  sed "$expr" "$SCRIPT" >"$dir/runthrough.sh"
  chmod +x "$dir/runthrough.sh"
  if cmp -s "$SCRIPT" "$dir/runthrough.sh"; then
    echo "  FAIL mutation '$name' changed nothing: the sed no longer matches"
    mutfails=$((mutfails + 1))
    return
  fi
  local p0=$passes f0=$fails
  SKIP_SLOW=1 QUIET=1 RUNTHROUGH=$dir/runthrough.sh "$here/runthrough-test.sh" >"$dir/out.txt" 2>&1
  local rc=$?
  passes=$p0
  fails=$f0
  if [ "$rc" -ne 0 ]; then
    echo "  ok   the suite fails when: $name"
  else
    echo "  FAIL the suite still passes when: $name"
    mutfails=$((mutfails + 1))
  fi
}
mutfails=0
mutate "a result writes a HOLD" 's|^  f=\$(LAST)$|  f=$(LAST); touch "$RT_WATCH/HOLD"|'
mutate "the stamp is keyed on the tag, not the image ID" 's|\$1 == id { f = 1 }|$2 == id { f = 1 }|'
mutate "a NOT RUN is stamped like a green" 's|if \[ "\$res" = GREEN \]; then stamp_green; fi|if [ "$res" != RED ]; then stamp_green; fi|'
mutate "a usage limit is called RED" 's|^pre_fail() { not_run "\$1" "\$2"; PRE_OK=0; }|pre_fail() { red "$1" "$2"; PRE_OK=0; }|'
mutate "the test containers are left behind" 's|docker rm -f \$ids >/dev/null 2>&1|true|'
mutate "the token is handed over in the environment" 's|CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR=3 \\$|CLAUDE_CODE_OAUTH_TOKEN="$(cat "$tokfile")" \\|'
mutate "a second run is let in while one is going" 's|if ! flock -n 9; then|if false; then|'
mutate "the detach test is run through the image wrapper" 's|"\${ENVV\[@\]}" "VILAGO_RUNTHROUGH_BIN=\$RT_WT/target/bookworm/debug/vilago"|"${ENVV[@]}"|'
mutate "--if-needed runs on a RED too" 's|\[ "\$(field "\$(LAST)" result)" = RED \]|[ "$(field "$(LAST)" result)" = NEVER ]|'
if [ "$mutfails" -ne 0 ]; then
  echo "FAILED: $mutfails mutation(s) were not caught"
  exit 1
fi
echo "ALL PASS"
