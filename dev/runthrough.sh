#!/usr/bin/env bash
# runthrough.sh -- the daily run-through of the image build runs (#2164):
# steps 0 to 2, and the result, the stamp and the log they leave.
#
#   dev/runthrough.sh run [--if-needed]   test the image build runs now
#   dev/runthrough.sh stamped [<image>]   is that image stamped green? (exit 0 yes)
#   dev/runthrough.sh status              print the last result
#   dev/runthrough.sh claude-token        one-time setup, by hand, at a terminal
#
# **What a run is.** Step 0, the preflight: docker answers, the container runs
# an image, the disk, the relay, the Claude login (one real request), the
# worktree. Step 1: `dev/merge-check.sh after-window build`. Step 2: the live
# tests (`live_*`, `#[ignore]`d), compiled in the bookworm image from the
# image's own commit and run against the SHIPPED image's `vilago`
# (`dev/runthrough-bin.sh`), so what is tested is what base will run. **No
# model is called here apart from the preflight request.** Evals and the rest
# of the person's day are later PRs.
#
# **Three outcomes, and one that is not one:**
#   GREEN    every step passed. The image is stamped.
#   RED      a step was answered and its own check failed.
#   NOT RUN  a step could not be judged (no login, rate limit, relay down, a
#            timeout, a tool missing). NOT RUN is never a result: it stamps
#            nothing and records no RED, so the next call tries again.
# **A run writes no HOLD.** HOLD is for a failed build or ship (j2's call).
# The result is `runthrough-last`; the stamp is `runthrough-green`, one line
# per green image: `<image ID> <tag> <UTC time> <log>`, keyed on the image ID
# (`sha256:...`), never the tag, which can be moved.
#
# **Exit status** (callers act on this alone): 0 green, or `--if-needed` and
# nothing to do; 1 RED; 3 NOT RUN, or another run is in progress (it holds
# `$RT_OUT/runthrough.lock`: this one then does nothing and touches nothing);
# 2 the script was set up wrong.
# `stamped`: 0 stamped, 1 not, 2 could not tell.
#
# **`--if-needed`** is the rule for every path that reaches base: run when
# the container's image ID has no stamp and the last result is not a RED for
# that same image; a NOT RUN, or no result, runs.
#
# **Time:** a run's own deadline is RT_DEADLINE (1500 s): steps not begun by
# then are NOT RUN. At RT_HARD_STOP (1800 s) everything is killed. **The test
# containers** carry the prefix RT_PREFIX (never the install's name), publish
# no port, and are removed at the end of every run, the hard stop's too. The
# log's LAST LINE is `TIMES compile=<s> tests=<s> total=<s>`.
#
# **Nothing private is in this file:** where things are comes from the
# environment, with no default naming a host, a folder of a person or an
# account:
#
#   RT_WATCH       deploy's helper folder: in-bookworm.sh (required)
#   RT_OUT         where runthrough-last, runthrough-green and logs/ go (RT_WATCH)
#   RT_GATE_LOCK   the gate's lock file, taken for the compile and run (required)
#   RT_WT          a worktree of the repo that is the run-through's own (required)
#   RT_MC          merge-check.sh (beside this script); it reads MC_* from the
#                  environment, as deploy sets them
#   RT_CONTAINER   build's install (vilago)
#   RT_PREFIX      the test containers' name prefix (vilago-runthrough)
#   RT_TOKEN_FILE  the setup-token ($RT_WATCH/runthrough/claude-token), mode 600
#   RT_CLAUDE      the claude CLI (claude); RT_CLAUDE_MODEL (haiku)
#   RT_RELAY       the chatmail relay the tests use, as VILAGO_CHATMAIL (required)
#   RT_JOIN_INVITE_FILE  an install's invite; when set and not empty the join
#                  test runs too (the test install that supplies it is PR 2)
#   RT_DEADLINE 1500, RT_HARD_STOP 1800, RT_LOCK_WAIT 600, RT_TEST_WAIT 900,
#   RT_CLAUDE_WAIT 90, RT_DISK_MAX 85, RT_DISK_PATH /, RT_TZ the zone of
#   "Sunday" (America/Los_Angeles), RT_WEEKDAY 1-7 for the tests
#
# Needs bash, git, jq, flock, timeout, curl, docker. Tested without a network
# or a model by dev/runthrough-test.sh, which stubs them.

set -u -o pipefail
LC_ALL=C
export LC_ALL
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE

IMG_RE='^sha256:[0-9a-f]{64}$'
SELF=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)/$(basename "${BASH_SOURCE[0]}")
TMPD=""
IMG=${IMG:-}   # the run's child gets these from its parent
TAG=${TAG:-}
ERR=${ERR:-}

die() { printf 'runthrough: %s\n' "$*" >&2; exit 2; }
need() {
  local v
  for v in "$@"; do
    if [ -z "${!v:-}" ]; then die "$v is not set"; fi
  done
}
first_line() {
  local s=${1%%$'\n'*}
  s=${s//[[:cntrl:]]/ }
  printf '%s' "${s:0:300}"
}
is_num() { [[ ${1:-} =~ ^[0-9]+$ ]]; }
now() { date +%s; }
iso() { date -u -d "@$1" +%Y-%m-%dT%H:%M:%SZ; }

config() {
  RT_OUT=${RT_OUT:-${RT_WATCH:-}}
  RT_MC=${RT_MC:-$(dirname "$SELF")/merge-check.sh}
  RT_CONTAINER=${RT_CONTAINER:-vilago}
  RT_PREFIX=${RT_PREFIX:-vilago-runthrough}
  RT_TOKEN_FILE=${RT_TOKEN_FILE:-${RT_WATCH:-}/runthrough/claude-token}
  RT_CLAUDE=${RT_CLAUDE:-claude}
  RT_CLAUDE_MODEL=${RT_CLAUDE_MODEL:-haiku}
  RT_DEADLINE=${RT_DEADLINE:-1500}
  RT_HARD_STOP=${RT_HARD_STOP:-1800}
  RT_LOCK_WAIT=${RT_LOCK_WAIT:-600}
  RT_TEST_WAIT=${RT_TEST_WAIT:-900}
  RT_CLAUDE_WAIT=${RT_CLAUDE_WAIT:-90}
  RT_DISK_MAX=${RT_DISK_MAX:-85}
  RT_DISK_PATH=${RT_DISK_PATH:-/}
  RT_TZ=${RT_TZ:-America/Los_Angeles}
  local v
  for v in RT_DEADLINE RT_HARD_STOP RT_LOCK_WAIT RT_TEST_WAIT RT_CLAUDE_WAIT RT_DISK_MAX; do
    if ! is_num "${!v}"; then die "$v is not a number of seconds"; fi
  done
  if ! [[ $RT_PREFIX =~ ^[a-z][a-z0-9_.-]{3,40}$ ]] || [ "$RT_PREFIX" = "$RT_CONTAINER" ]; then
    die "RT_PREFIX must be a name of its own, not the install's"
  fi
  if ! [[ $RT_TZ =~ ^[A-Za-z0-9_+/-]+$ ]]; then die "RT_TZ is not a time zone name"; fi
}

# ---- the result and the stamp -------------------------------------------------

# field <file> <key>: the rest of the line that starts with <key>.
field() {
  awk -v k="$2" '$1 == k { sub(/^[^ ]+ ?/, ""); print; exit }' "$1" 2>/dev/null
}
LAST() { printf '%s/runthrough-last' "$RT_OUT"; }
GREEN() { printf '%s/runthrough-green' "$RT_OUT"; }

is_stamped() { # is_stamped <image ID>
  if [ ! -f "$(GREEN)" ]; then return 1; fi
  awk -v id="$1" '$1 == id { f = 1 } END { exit f ? 0 : 1 }' "$(GREEN)"
}

# write_result <RESULT> <step> <why> <compile s> <tests s> <total s>
write_result() {
  local res=$1 step=$2 why=$3 comp=$4 tests=$5 total=$6 streak=0 prev_img prev_res prev_n f tmp
  f=$(LAST)
  if [ "$res" = "NOT RUN" ]; then
    prev_img=$(field "$f" image)
    prev_res=$(field "$f" result)
    prev_n=$(field "$f" not_run_streak)
    is_num "$prev_n" || prev_n=0
    if [ "$prev_img" = "$IMG" ] && [ "$prev_res" = "NOT RUN" ]; then streak=$((prev_n + 1)); else streak=1; fi
  fi
  tmp=$f.tmp.$$
  {
    printf 'run %s\n' "$RT_RUN_ID"
    printf 'image %s\n' "${IMG:-unknown}"
    printf 'tag %s\n' "${TAG:-unknown}"
    printf 'result %s\n' "$res"
    printf 'step %s\n' "$step"
    printf 'why %s\n' "$(first_line "$why")"
    printf 'log %s\n' "$RT_LOG"
    printf 'started %s\n' "$(iso "$RT_START")"
    printf 'compile_seconds %s\n' "$comp"
    printf 'tests_seconds %s\n' "$tests"
    printf 'total_seconds %s\n' "$total"
    printf 'not_run_streak %s\n' "$streak"
  } >"$tmp" && mv -f "$tmp" "$f"
}

stamp_green() {
  if is_stamped "$IMG"; then return 0; fi
  printf '%s %s %s %s\n' "$IMG" "$TAG" "$(iso "$(now)")" "$RT_LOG" >>"$(GREEN)"
}

# ---- the image under test -----------------------------------------------------

# read_image: IMG (sha256:...) and TAG of the container's image, or ERR.
read_image() {
  local out rc running id ref
  ERR=""
  out=$(timeout 30 docker inspect --format '{{.State.Running}}|{{.Image}}|{{.Config.Image}}' "$RT_CONTAINER" 2>&1)
  rc=$?
  if [ "$rc" -ne 0 ]; then
    ERR="docker could not inspect $RT_CONTAINER: $(first_line "$out")"
    return 1
  fi
  IFS='|' read -r running id ref <<<"$out"
  if [ "$running" != true ]; then ERR="$RT_CONTAINER is not running"; return 1; fi
  if ! [[ $id =~ $IMG_RE ]]; then ERR="$RT_CONTAINER has no image ID I can read"; return 1; fi
  IMG=$id
  TAG=${ref##*:}
  return 0
}

cleanup_containers() { # every container this run (or an earlier, killed one) left
  local ids
  ids=$(docker ps -aq --filter "name=^${RT_PREFIX}-" 2>/dev/null)
  if [ -n "$ids" ]; then
    # shellcheck disable=SC2086
    docker rm -f $ids >/dev/null 2>&1
  fi
  return 0
}

# ---- the steps -----------------------------------------------------------------

FIRST_FAIL=""
FIRST_FAIL_WHY=""
FIRST_NOTRUN=""
FIRST_NOTRUN_WHY=""
PRE_OK=1
COMPILE_S=0
TESTS_S=0

ok() { printf 'PASS %s%s\n' "$1" "${2:+: $2}"; }
red() {
  printf 'FAIL %s: %s\n' "$1" "$2"
  if [ -z "$FIRST_FAIL" ]; then FIRST_FAIL=$1; FIRST_FAIL_WHY=$2; fi
}
not_run() {
  printf 'NOT RUN %s: %s\n' "$1" "$2"
  if [ -z "$FIRST_NOTRUN" ]; then FIRST_NOTRUN=$1; FIRST_NOTRUN_WHY=$2; fi
}
pre_fail() { not_run "$1" "$2"; PRE_OK=0; }
elapsed() { echo $(($(now) - RT_START)); }
remaining() { echo $((RT_DEADLINE - $(elapsed))); }

# claude_answers <token file>: ask Haiku one thing, with the token on a pipe
# (CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR, as the harness hands it over, never
# an environment variable), in an empty config folder so no other login can
# answer. `claude auth status` is not used: with a made-up token it still says
# logged in (#272). Sets ASK_WHY. Typed by the structured fields the harness
# types them by (claude_code.rs), never by the words of a message.
ASK_WHY=""
claude_answers() {
  local tokfile=$1 out err rc cfg result rate auth status st reset ov
  ASK_WHY=""
  if ! command -v "$RT_CLAUDE" >/dev/null 2>&1; then
    ASK_WHY="the claude CLI is not installed"
    return 1
  fi
  cfg=$(mktemp -d "$TMPD/claude.XXXXXX") || { ASK_WHY="no scratch folder"; return 1; }
  out=$cfg/out
  err=$cfg/err
  env -u CLAUDE_CODE_OAUTH_TOKEN -u ANTHROPIC_API_KEY -u ANTHROPIC_AUTH_TOKEN \
    CLAUDE_CONFIG_DIR="$cfg/config" CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR=3 \
    timeout -k 5 "$RT_CLAUDE_WAIT" "$RT_CLAUDE" -p 'reply ok' --model "$RT_CLAUDE_MODEL" \
    --output-format stream-json --verbose --max-turns 1 \
    3< <(cat "$tokfile") </dev/null >"$out" 2>"$err"
  rc=$?
  result=$(jq -c -R 'fromjson? // empty' "$out" 2>/dev/null | jq -s -c '[.[] | select(.type == "result")] | last // empty' 2>/dev/null)
  if [ -n "$result" ] && [ "$(jq -r '.is_error == false' <<<"$result")" = true ] && [ "$rc" -eq 0 ]; then
    return 0
  fi
  rate=$(jq -c -R 'fromjson? // empty' "$out" 2>/dev/null | jq -s -c '[.[] | select(.type == "rate_limit_event") | .rate_limit_info] | last // empty' 2>/dev/null)
  auth=$(jq -c -R 'fromjson? // empty' "$out" 2>/dev/null | jq -s -r '[.[] | select(.error == "authentication_failed")] | length' 2>/dev/null)
  status=""
  if [ -n "$result" ]; then status=$(jq -r '.api_error_status // empty' <<<"$result"); fi
  st=""
  ov=""
  reset=""
  if [ -n "$rate" ]; then
    st=$(jq -r '.status // empty' <<<"$rate")
    ov=$(jq -r '.overageStatus // empty' <<<"$rate")
    reset=$(jq -r '.resetsAt // empty' <<<"$rate")
  fi
  if [ "$rc" -eq 124 ] || [ "$rc" -eq 137 ]; then
    ASK_WHY="no answer from Claude in $RT_CLAUDE_WAIT s"
  elif [ "$status" = 401 ] || [ "${auth:-0}" != 0 ]; then
    ASK_WHY="the Claude login was refused (401): the setup-token is revoked or wrong"
  elif [ "$st" = rejected ] && [ "$ov" != allowed ] && [ "$ov" != allowed_warning ]; then
    if is_num "$reset"; then
      ASK_WHY="the Claude plan's usage limit is reached; it lifts at $(date -u -d "@$reset" '+%F %H:%M UTC')"
    else
      ASK_WHY="the Claude plan's usage limit is reached"
    fi
  elif [ "$status" = 429 ]; then
    ASK_WHY="Claude is rate limiting (429)"
  elif [ "$status" = 529 ]; then
    ASK_WHY="Claude is overloaded (529)"
  elif [ "$status" = 402 ]; then
    ASK_WHY="Claude says no credits (402)"
  elif [ -n "$status" ]; then
    ASK_WHY="Claude answered with an error ($status)"
  else
    ASK_WHY="no answer from Claude (exit $rc): $(first_line "$(cat "$err" 2>/dev/null)")"
  fi
  return 1
}

preflight() {
  local out rc code busy tokmode
  # docker
  out=$(timeout 30 docker version --format '{{.Server.Version}}' 2>&1)
  rc=$?
  if [ "$rc" -ne 0 ]; then pre_fail 0-docker "docker does not answer: $(first_line "$out")"; else ok 0-docker "server $out"; fi
  # the image the container runs
  if [ -z "$IMG" ]; then
    pre_fail 0-image "${ERR:-no image to test}"
  else
    ok 0-image "$IMG ($TAG)"
  fi
  # the disk
  busy=$(df -P "$RT_DISK_PATH" 2>/dev/null | awk 'NR == 2 { gsub(/%/, "", $5); print $5 }')
  if ! is_num "$busy"; then
    pre_fail 0-disk "could not read how full $RT_DISK_PATH is"
  elif [ "$busy" -gt "$RT_DISK_MAX" ]; then
    pre_fail 0-disk "$RT_DISK_PATH is $busy% used, above $RT_DISK_MAX%"
  else
    ok 0-disk "$busy% used"
  fi
  # the relay the live tests use
  code=$(curl -sS -m 20 -o /dev/null -w '%{http_code}' "https://$RT_RELAY/" 2>/dev/null)
  if [[ $code =~ ^[23][0-9][0-9]$ ]]; then
    ok 0-relay "$RT_RELAY answers"
  else
    pre_fail 0-relay "$RT_RELAY does not answer (HTTP ${code:-none})"
  fi
  # the Claude login: the file, then one real request
  if [ ! -s "$RT_TOKEN_FILE" ]; then
    pre_fail 0-claude-token "no setup-token yet: run dev/runthrough.sh claude-token, at a terminal"
    pre_fail 0-claude-login "not asked: no setup-token"
  else
    tokmode=$(stat -c %a "$RT_TOKEN_FILE" 2>/dev/null)
    if [ "$tokmode" != 600 ]; then
      pre_fail 0-claude-token "the setup-token file is mode ${tokmode:-unknown}, not 600"
      pre_fail 0-claude-login "not asked: the setup-token file is not private"
    else
      ok 0-claude-token "the file is there, mode 600"
      if claude_answers "$RT_TOKEN_FILE"; then
        ok 0-claude-login "$RT_CLAUDE_MODEL answered"
      else
        pre_fail 0-claude-login "$ASK_WHY"
      fi
    fi
  fi
  # the worktree, at the image's commit, with the tests that can run it
  worktree_at_image
}

worktree_at_image() {
  local rc out
  if [ -z "$IMG" ]; then pre_fail 0-worktree "no image, so no commit"; return; fi
  if [ ! -x "$RT_WATCH/in-bookworm.sh" ]; then pre_fail 0-worktree "no in-bookworm.sh in $RT_WATCH"; return; fi
  if ! git -C "$RT_WT" rev-parse --git-dir >/dev/null 2>&1; then pre_fail 0-worktree "$RT_WT is not a worktree"; return; fi
  if ! git -C "$RT_WT" cat-file -e "$TAG^{commit}" 2>/dev/null; then
    pre_fail 0-worktree "the image's commit $TAG is not in $RT_WT's clone"
    return
  fi
  if ! git -C "$RT_WT" grep -q VILAGO_RUNTHROUGH_BIN "$TAG" -- crates/vilago/tests/rig/mod.rs 2>/dev/null; then
    pre_fail 0-worktree "the image's tests ($TAG) predate the run-through: they cannot run the shipped binary"
    return
  fi
  out=$(git -C "$RT_WT" checkout -q -f --detach "$TAG" 2>&1)
  rc=$?
  if [ "$rc" -ne 0 ]; then pre_fail 0-worktree "could not check out $TAG: $(first_line "$out")"; return; fi
  ok 0-worktree "$TAG checked out, its tests can run the shipped binary"
}

step_after_window() {
  local out rc fails
  out=$(timeout -k 10 300 "$RT_MC" after-window build 2>&1)
  rc=$?
  printf '%s\n' "$out" | sed 's/^/    | /'
  case $rc in
    0) ok 1-after-window "every check passed" ;;
    1)
      fails=$(printf '%s\n' "$out" | awk '/^FAIL /{ sub(/:.*/, ""); print $2 }')
      if [ -n "$fails" ] && ! printf '%s\n' "$fails" | grep -qv '^no-hold-'; then
        not_run 1-after-window "deploy is held (a HOLD file): nothing was judged"
      else
        red 1-after-window "$(printf '%s\n' "$out" | grep -m1 '^FAIL ' | cut -c1-300)"
      fi
      ;;
    2) not_run 1-after-window "merge-check was set up wrong: $(first_line "$(printf '%s\n' "$out" | tail -1)")" ;;
    124 | 137) not_run 1-after-window "merge-check did not finish in 300 s" ;;
    *) not_run 1-after-window "merge-check stopped with status $rc" ;;
  esac
}

# test_binaries <cargo json>: "<test target> <path on this host>" for each.
test_binaries() {
  jq -r 'select(.reason == "compiler-artifact" and .profile.test == true and .executable != null)
         | .target.name + " " + .executable' "$1" 2>/dev/null |
    sed "s#^\\([^ ]*\\) /target/#\\1 $RT_WT/target/bookworm/#"
}

# run_one <name> <binary> <test> [env...]
run_one() {
  local name=$1 bin=$2 test=$3 left t0 rc secs wait
  shift 3
  left=$(remaining)
  if [ "$left" -le 0 ]; then not_run "2-$name" "the run's $RT_DEADLINE s deadline was reached before it began"; return; fi
  wait=$RT_TEST_WAIT
  if [ "$left" -lt "$wait" ]; then wait=$left; fi
  t0=$(now)
  # The settings are exported in a subshell, not given to `env`, so an invite
  # is never in an argument list.
  (
    for kv in "$@"; do export "$kv"; done
    exec timeout -k 15 "$wait" "$bin" --ignored --exact --test-threads 1 --nocapture "$test"
  ) 2>&1 | sed 's/^/    | /'
  rc=${PIPESTATUS[0]}
  secs=$(($(now) - t0))
  case $rc in
    0) ok "2-$name" "${secs}s" ;;
    124 | 137) not_run "2-$name" "it was stopped after $wait s, before it said either way" ;;
    *) red "2-$name" "the test failed (exit $rc, ${secs}s); its output is above" ;;
  esac
}

step_live_tests() {
  local lockwait t0 json rc line target bin full=0 weekday invite
  exec 8>"$RT_GATE_LOCK" || { not_run 2-gate-lock "could not open the gate lock"; return; }
  lockwait=$RT_LOCK_WAIT
  if [ "$(remaining)" -lt "$lockwait" ]; then lockwait=$(remaining); fi
  if [ "$lockwait" -lt 1 ]; then lockwait=1; fi
  if ! flock -w "$lockwait" 8; then
    not_run 2-gate-lock "the gate lock stayed busy for $lockwait s"
    exec 8>&-
    return
  fi
  t0=$(now)
  json=$TMPD/build.json
  timeout -k 20 "$(( $(remaining) > 0 ? $(remaining) : 1 ))" "$RT_WATCH/in-bookworm.sh" "$RT_WT" \
    cargo test --locked --no-run -p vilago --test live_first_run --test live_join_an_install \
    --message-format=json >"$json" 2>"$TMPD/build.err"
  rc=$?
  COMPILE_S=$(($(now) - t0))
  if [ "$rc" -ne 0 ]; then
    sed 's/^/    | /' <"$TMPD/build.err" | tail -20
    not_run 2-compile "the live tests did not compile in ${COMPILE_S}s (exit $rc): nothing was judged"
    exec 8>&-
    return
  fi
  ok 2-compile "${COMPILE_S}s"
  declare -A BIN=()
  while read -r target bin; do
    if [ -x "$bin" ]; then BIN[$target]=$bin; fi
  done < <(test_binaries "$json")
  if [ -z "${BIN[live_first_run]:-}" ]; then
    not_run 2-first-run "no live_first_run test program was built"
    exec 8>&-
    return
  fi
  weekday=${RT_WEEKDAY:-$(TZ=$RT_TZ date +%u)}
  if [ "$weekday" = 7 ]; then full=1; fi
  local -a ENVV=(
    VILAGO_FIRSTRUN=1
    "VILAGO_RUNTHROUGH_BIN=$(dirname "$SELF")/runthrough-bin.sh"
    "VILAGO_RUNTHROUGH_IMAGE=$IMG"
    "VILAGO_RUNTHROUGH_PREFIX=$RT_PREFIX"
    "VILAGO_CHATMAIL=$RT_RELAY"
  )
  # Daily: one fresh install pairs (two accounts). Sundays: the other three too.
  run_one first-run-pairs "${BIN[live_first_run]}" a_fresh_install_pairs_and_its_first_agent_says_hello "${ENVV[@]}"
  if [ "$full" = 1 ]; then
    # **Not through the image wrapper:** this test kills the pid the harness
    # prints, so it needs a host process; in a container that pid is somebody
    # else's here, and the container ends with its first process. It runs the
    # cargo-built harness of the image's commit, and the log names it so.
    if [ -x "$RT_WT/target/bookworm/debug/vilago" ]; then
      printf 'NOTE 2-first-run-detach: runs the cargo-built harness, not the image (a host-process test)\n'
      run_one first-run-detach "${BIN[live_first_run]}" run_detach_serves_in_the_background_and_a_second_is_refused \
        "${ENVV[@]}" "VILAGO_RUNTHROUGH_BIN=$RT_WT/target/bookworm/debug/vilago"
    else
      not_run 2-first-run-detach "no cargo-built harness at $RT_WT/target/bookworm/debug/vilago"
    fi
    run_one first-run-join-first "${BIN[live_first_run]}" a_join_scanned_before_the_harness_runs_still_pairs "${ENVV[@]}"
    run_one first-run-no-ai "${BIN[live_first_run]}" a_first_run_with_no_ai_pairs_and_tells_the_person_to_choose_one "${ENVV[@]}"
  else
    printf 'SKIP 2-first-run-others: three more first-run tests (five accounts) run on Sundays only\n'
  fi
  if [ -n "${RT_JOIN_INVITE_FILE:-}" ] && [ -s "$RT_JOIN_INVITE_FILE" ] && [ -n "${BIN[live_join_an_install]:-}" ]; then
    invite=$(head -n 1 "$RT_JOIN_INVITE_FILE")
    run_one join "${BIN[live_join_an_install]}" a_stand_in_joins_and_is_asked_to_choose_an_ai "${ENVV[@]}" "VILAGO_JOIN_INVITE=$invite"
  else
    printf 'SKIP 2-join: no invite from a test install (RT_JOIN_INVITE_FILE); the test install is PR 2\n'
  fi
  TESTS_S=$(($(now) - t0 - COMPILE_S))
  exec 8>&-
}

# cmd_steps: the child, under the hard stop.
cmd_steps() {
  local res step why total
  printf 'runthrough %s: image %s (%s)\n' "$RT_RUN_ID" "$IMG" "$TAG"
  preflight
  if [ "$PRE_OK" = 1 ]; then
    step_after_window
    step_live_tests
  else
    printf 'NOT RUN 1-after-window, 2-live-tests: not started, the preflight did not pass\n'
  fi
  cleanup_containers
  if [ -n "$FIRST_FAIL" ]; then
    res=RED step=$FIRST_FAIL why=$FIRST_FAIL_WHY
  elif [ -n "$FIRST_NOTRUN" ]; then
    res="NOT RUN" step=$FIRST_NOTRUN why=$FIRST_NOTRUN_WHY
  else
    res=GREEN step=- why=""
  fi
  total=$(elapsed)
  printf 'RESULT %s%s\n' "$res" "${FIRST_FAIL:+ (first red: $FIRST_FAIL)}"
  write_result "$res" "$step" "$why" "$COMPILE_S" "$TESTS_S" "$total"
  if [ "$res" = GREEN ]; then stamp_green; fi
  printf 'TIMES compile=%s tests=%s total=%s\n' "$COMPILE_S" "$TESTS_S" "$total"
}

# ---- the commands ----------------------------------------------------------------

already_done() { # the image has a stamp, or the last result is its RED
  if is_stamped "$IMG"; then DONE_WHY="$IMG is stamped green"; return 0; fi
  if [ "$(field "$(LAST)" image)" = "$IMG" ] && [ "$(field "$(LAST)" result)" = RED ]; then
    DONE_WHY="the last result is a RED for $IMG (step $(field "$(LAST)" step)); run without --if-needed to try again"
    return 0
  fi
  return 1
}

cmd_run() {
  local if_needed=0 a rc res child
  for a in "$@"; do
    case $a in
      --if-needed) if_needed=1 ;;
      *) die "run: unknown argument '$a'" ;;
    esac
  done
  need RT_WATCH RT_GATE_LOCK RT_WT RT_RELAY
  config
  TMPD=$(mktemp -d) || die "no scratch folder"
  trap 'rm -rf "$TMPD"' EXIT
  mkdir -p "$RT_OUT/logs" || die "cannot make $RT_OUT/logs"
  # **One run at a time.** A second run would move RT_WT under the first (the
  # checkout) and remove its test containers by prefix, mid-test, and the
  # first would record a RED that is not real, which `--if-needed` then keeps
  # for that image. So the lock is taken before anything else is touched:
  # a second run says why and exits 3, and leaves the result, the log folder's
  # newest log, the worktree and the containers as they were. Every process
  # the run starts inherits the lock, so it is held until the last of them is
  # gone, even if this script is killed.
  exec 9>"$RT_OUT/runthrough.lock" || die "cannot open $RT_OUT/runthrough.lock"
  if ! flock -n 9; then
    printf 'NOT RUN run-through: another run is in progress (it holds %s/runthrough.lock); this one did nothing\n' "$RT_OUT"
    exit 3
  fi
  read_image
  if [ "$if_needed" = 1 ] && [ -n "$IMG" ] && already_done; then
    printf 'SKIP run-through: %s\n' "$DONE_WHY"
    exit 0
  fi
  RT_RUN_ID=$(date -u +%Y%m%dT%H%M%SZ)
  RT_LOG=$RT_OUT/logs/runthrough-$RT_RUN_ID.log
  RT_START=$(now)
  : >"$RT_LOG" || die "cannot write $RT_LOG"
  export RT_RUN_ID RT_LOG RT_START IMG TAG ERR
  # **Its own session**, so what the hard stop leaves behind can be found:
  # `timeout` signals its own process group, and each `timeout` inside makes
  # another one. The session ID is the child's PID (a background job of a
  # script is not a group leader, so setsid does not fork).
  setsid timeout -k 20 "$RT_HARD_STOP" "$SELF" _steps >>"$RT_LOG" 2>&1 </dev/null &
  child=$!
  wait "$child"
  rc=$?
  pkill -KILL -s "$child" 2>/dev/null
  cleanup_containers
  if [ "$(field "$(LAST)" run)" != "$RT_RUN_ID" ]; then
    # The child did not finish: the hard stop, or it died. Say so in the log
    # and the result.
    printf 'NOT RUN hard-stop: the run was stopped after %s s (status %s) and its containers removed\n' "$(elapsed)" "$rc" >>"$RT_LOG"
    write_result "NOT RUN" hard-stop "stopped after $(elapsed) s (status $rc)" 0 0 "$(elapsed)"
  fi
  if ! tail -n 1 "$RT_LOG" | grep -q '^TIMES '; then
    printf 'TIMES compile=? tests=? total=%s\n' "$(elapsed)" >>"$RT_LOG"
  fi
  cat "$RT_LOG"
  res=$(field "$(LAST)" result)
  case $res in
    GREEN) exit 0 ;;
    RED) exit 1 ;;
    *) exit 3 ;;
  esac
}

cmd_stamped() {
  need RT_WATCH
  config
  local id=${1:-}
  if [ -z "$id" ]; then
    read_image || { printf 'runthrough: %s\n' "$ERR" >&2; exit 2; }
    id=$IMG
  fi
  if ! [[ $id =~ $IMG_RE ]]; then die "'$id' is not an image ID (sha256:...)"; fi
  if is_stamped "$id"; then
    printf 'stamped %s\n' "$id"
    exit 0
  fi
  printf 'not stamped %s\n' "$id"
  exit 1
}

cmd_status() {
  need RT_WATCH
  config
  if [ ! -f "$(LAST)" ]; then printf 'no run-through result yet\n'; exit 1; fi
  cat "$(LAST)"
}

# write_token_file <token>: the setup-token, at mode 600, in a folder at 700.
write_token_file() {
  local tok=$1 dir tmp
  dir=$(dirname "$RT_TOKEN_FILE")
  (umask 077 && mkdir -p "$dir") || return 1
  chmod 700 "$dir" 2>/dev/null
  tmp=$(umask 077 && mktemp "$dir/.token.XXXXXX") || return 1
  printf '%s\n' "$tok" >"$tmp" && chmod 600 "$tmp" && mv -f "$tmp" "$RT_TOKEN_FILE"
}

cmd_claude_token() {
  local tok
  need RT_WATCH
  config
  if [ ! -t 0 ] || [ ! -t 2 ]; then
    die "claude-token needs a terminal, so a token can't be fed from a pipe or a chat"
  fi
  printf 'On any machine with your Claude plan, run: claude setup-token\n' >&2
  printf 'Paste the token it prints; typing is hidden.\n' >&2
  IFS= read -r -s -p 'setup-token: ' tok </dev/tty
  printf '\n' >&2
  if [[ -z $tok || $tok == *[[:space:][:cntrl:]]* || ${#tok} -lt 20 ]]; then
    die "that is not a setup-token (empty, or spaces in it, or too short); nothing was written"
  fi
  TMPD=$(mktemp -d) || die "no scratch folder"
  trap 'rm -rf "$TMPD"' EXIT
  write_token_file "$tok" || die "could not write $RT_TOKEN_FILE"
  tok=""
  if claude_answers "$RT_TOKEN_FILE"; then
    printf 'the token is saved (mode 600) and Claude answered with it\n' >&2
    exit 0
  fi
  rm -f "$RT_TOKEN_FILE"
  printf 'the token did not work, so it was removed: %s\n' "$ASK_WHY" >&2
  exit 1
}

usage() {
  cat >&2 <<'USAGE'
usage: runthrough.sh run [--if-needed]
       runthrough.sh stamped [<image ID>]
       runthrough.sh status
       runthrough.sh claude-token
USAGE
  exit 2
}

main() {
  if [ $# -lt 1 ]; then usage; fi
  local c=$1
  shift
  case $c in
    run) cmd_run "$@" ;;
    _steps) need RT_RUN_ID RT_LOG RT_START; need RT_WATCH RT_GATE_LOCK RT_WT RT_RELAY; config
      TMPD=$(mktemp -d) || die "no scratch folder"
      trap 'rm -rf "$TMPD"' EXIT
      cmd_steps ;;
    stamped) cmd_stamped "$@" ;;
    status) cmd_status ;;
    claude-token) cmd_claude_token ;;
    *) usage ;;
  esac
}

# Run when it is run, not when it is read in (the test reads it in).
if [ "${BASH_SOURCE[0]}" = "$0" ]; then
  main "$@"
fi
