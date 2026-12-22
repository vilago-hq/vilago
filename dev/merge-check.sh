#!/usr/bin/env bash
# merge-check.sh -- the checks deploy runs around every merge, as one script
# that passes or fails (#2163).
#
#   dev/merge-check.sh review <PR> <head>            before the gate, licences only
#   dev/merge-check.sh merge <PR> <head> <gate-log>  the merge itself
#   dev/merge-check.sh cleanup <PR>                  after the merge
#   dev/merge-check.sh after-window <build|base>     after each 03:00 / 15:00 window
#
# **Output:** one line per check, `PASS <check>` or `FAIL <check>: <why>`, then
# `ALL PASS` only when the exit status is 0. In `merge` mode the last line
# names the merge commit. **Callers act on the exit status alone** (0 all
# passed, 1 a check failed, 2 the script was set up wrong), never on grepped
# output.
#
# **Every check is an explicit `if ... then fail`**, and nothing here runs
# under `set -e`: `a && b` under `set -e` once recorded a red tree as gated,
# and a pipe once hid a refused merge's exit status. A command whose status
# matters is never the left side of a pipe, and its status is read on the
# line after it.
#
# **Nothing private is in this file.** Where things are comes from the
# environment, and none of it has a default that names a host, an address, a
# home folder or an account:
#
#   MC_REPO           the repository on GitHub, owner/name
#   MC_GIT_DIR        a clone or a worktree of it, where git runs
#   MC_WATCH          deploy's helper folder: true-main.sh, worktree-busy.sh,
#                     wt-seed.sh, askpass.sh, gated-trees, logs/ and HOLD
#   MC_WT_DIR         the folder that holds the worktrees (cleanup)
#   MC_BASE           a command that runs what it is sent on base: an ssh
#                     helper. It is given `bash -s` as its arguments and the
#                     commands on its stdin, because base's login shell is
#                     fish and parses a command line given as an argument
#                     (after-window, review)
#   MC_BASE_WATCH     deploy's helper folder on base (after-window)
#   MC_LOGS_DIR       the kept container logs on this host, and
#   MC_BASE_LOGS_DIR  on base (after-window); `$HOME` in either is expanded
#                     by the host it runs on, so one value can serve both
#   MC_CONTAINER      the container's name (vilago)
#   MC_REMOTE         where the PR heads are fetched from; the GitHub
#                     address of MC_REPO over :443 when it is not set
#   MC_PRIVATE_ALLOW  more paths, as one regex, where an address, a home path
#                     or an email is on purpose
#   MC_PRIVATE_DENY   one regex, kept outside the repository (deploy's
#                     environment), checked on every added line, test code and
#                     allowed paths too. A match is always a FAIL, never
#                     accepted, and only path:line is printed, never the line
#                     or the regex
#   MC_ACCEPT         "check=reason;check=reason": turn that check's FAIL into
#                     `PASS <check> (accepted: <reason>)`, named again above
#                     `ALL PASS`. Only statics-kept, seat-facts-pinned,
#                     card-version, closes-no-issues and nothing-private (not
#                     a MC_PRIVATE_DENY match); any other name is refused,
#                     exit 2. A check that was "not checked" is not accepted
#   MC_APPROVER_NAMES who deploy signs as, as `name|name` (j2|deploy): the
#                     approval comment is one of theirs (review, merge)
#   MC_WINDOW_TZ      the zone of the 03:00 and 15:00 windows
#                     (America/Los_Angeles); MC_NOW, an epoch, is "now" for
#                     the tests
#   MC_RETRY_SLEEP    seconds between retried fetches (3)
#   MC_APPROVAL_SLACK seconds a gate may start before its approval comment (120)
#   MC_STALE_SECS     how long a finished PR's worktree waits before it is
#                     reported (86400)
#   MC_DISK_MAX       the most `/` may be used, in percent (85)
#   MC_DISK_PATH      the folder `df` asks about (/)
#
# Needs bash, git (2.38 or later), gh, jq, awk and GNU date and coreutils.
# Review and merge need Docker with buildx. dev/merge-check-test.sh runs
# without a network, with a stub Docker and canned answers from gh.

set -u -o pipefail
LC_ALL=C
export LC_ALL
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE

FAILS=0
MAIN=""     # true main, once read
TREE=""     # merge-tree(true main, head), once made
PRJSON=""   # gh's answer about the PR, once read
GH_OUT=""
GH_ERR=""
TMPD=""

# MC_ACCEPT, read once: the reason for each check that may be accepted, which
# of them passed on their own, and the lines named again at the end.
declare -A ACCEPT_REASON=()
declare -A ACCEPT_PASSED=()
ACCEPTED=()
ACCEPTABLE=" statics-kept seat-facts-pinned card-version closes-no-issues nothing-private "

pass() {
  if [ -n "${ACCEPT_REASON[$1]+x}" ]; then
    ACCEPT_PASSED[$1]=1
  fi
  if [ $# -ge 2 ]; then
    printf 'PASS %s: %s\n' "$1" "$2"
  else
    printf 'PASS %s\n' "$1"
  fi
}
# A FAIL that nothing may turn into a pass.
fail_hard() {
  printf 'FAIL %s: %s\n' "$1" "$2"
  FAILS=$((FAILS + 1))
}
# A FAIL, unless MC_ACCEPT accepts that check and the check was made: "not
# checked" is not a FAIL to accept, there is nothing to say was wrong.
fail() {
  if [ -n "${ACCEPT_REASON[$1]+x}" ] && [[ $2 != "not checked:"* ]]; then
    printf 'PASS %s (accepted: %s)\n' "$1" "${ACCEPT_REASON[$1]}"
    ACCEPTED+=("$1: ${ACCEPT_REASON[$1]} (the check said: $(first_line "$2"))")
    return
  fi
  fail_hard "$1" "$2"
}
trim() {
  local s=$1
  s=${s#"${s%%[![:space:]]*}"}
  s=${s%"${s##*[![:space:]]}"}
  printf '%s' "$s"
}
# MC_ACCEPT="check=reason;check=reason" into ACCEPT_REASON. Anything but the
# checks that may be accepted, a reason that is empty, a name twice: refused.
load_accepts() {
  local raw=${MC_ACCEPT:-} piece name reason
  local -a pieces
  if [ -z "$raw" ]; then
    return 0
  fi
  if [[ $raw == *[[:cntrl:]]* ]]; then
    stop setup "MC_ACCEPT has a line break or another control character in it"
  fi
  IFS=';' read -r -a pieces <<<"$raw"
  for piece in "${pieces[@]}"; do
    piece=$(trim "$piece")
    if [ -z "$piece" ]; then
      continue
    fi
    if [[ $piece != *=* ]]; then
      stop setup "MC_ACCEPT: '$piece' is not check=reason"
    fi
    name=$(trim "${piece%%=*}")
    reason=$(trim "${piece#*=}")
    if [ -z "$name" ] || [[ $ACCEPTABLE != *" $name "* ]]; then
      stop setup "MC_ACCEPT: '$name' cannot be accepted; only${ACCEPTABLE% }"
    fi
    if [ -z "$reason" ]; then
      stop setup "MC_ACCEPT: '$name' has no reason"
    fi
    if [ -n "${ACCEPT_REASON[$name]+x}" ]; then
      stop setup "MC_ACCEPT: '$name' is named twice"
    fi
    ACCEPT_REASON[$name]=$reason
  done
}
# Said before the last line of a run: what was accepted, and what was named
# in MC_ACCEPT for nothing (only when the checks were run).
report_accepted() {
  local line name
  for line in "${ACCEPTED[@]+"${ACCEPTED[@]}"}"; do
    printf 'ACCEPTED %s\n' "$line"
  done
  if [ "${1:-}" = ran ] && [ "${#ACCEPT_REASON[@]}" -gt 0 ]; then
    while IFS= read -r name; do
      if [ -n "${ACCEPT_PASSED[$name]+x}" ]; then
        printf 'NOTE accept for %s was not needed: it passed\n' "$name"
      fi
    done < <(printf '%s\n' "${!ACCEPT_REASON[@]}" | sort)
  fi
}
# The script is set up wrong, so nothing was checked.
stop() {
  printf 'FAIL %s: %s\n' "$1" "$2"
  exit 2
}
first_line() {
  local s=$1
  s=${s%%$'\n'*}
  printf '%s' "${s:0:200}"
}
is_sha() { [[ $1 =~ ^[0-9a-f]{40}$ ]]; }
is_num() { [[ $1 =~ ^[0-9]+$ ]]; }
# A folder that goes inside double quotes in a command run on a host.
safe_path() { [[ $1 =~ ^[A-Za-z0-9_./\$+-]+$ ]]; }
need() {
  local n
  for n in "$@"; do
    if [ -z "${!n:-}" ]; then
      stop setup "$n is not set"
    fi
  done
}

g() { git -C "$MC_GIT_DIR" "$@"; }

# gh's answer in GH_OUT, its complaint in GH_ERR; the status is gh's.
run_gh() {
  local rc
  GH_OUT=$(gh "$@" 2>"$TMPD/gh.err")
  rc=$?
  GH_ERR=$(<"$TMPD/gh.err")
  return $rc
}

# Run a shell command on a host: `build` is this one, `base` is reached with
# MC_BASE. The command's output is on stdout and its status is the status.
# Base's login shell is fish, which parses a command line given as an argument
# (`if [ ... ]; then` is an error there), so base is given `bash -s` and the
# command on its stdin.
on_host() {
  local host=$1 cmd=$2
  local -a base
  if [ "$host" = base ]; then
    read -r -a base <<<"${MC_BASE:-}"
    if [ "${#base[@]}" -eq 0 ]; then
      return 127
    fi
    "${base[@]}" bash -s <<<"$cmd"
    return $?
  fi
  sh -c "$cmd"
}

# True main, from the helper that fetches it over :443 and refuses a stale
# ref. TRUEMAIN is the commit; the status is 1 when there isn't one.
TRUEMAIN=""
true_main() {
  local out
  TRUEMAIN=""
  if [ ! -x "$MC_WATCH/true-main.sh" ]; then
    return 1
  fi
  if ! out=$("$MC_WATCH/true-main.sh" "$MC_GIT_DIR" 2>/dev/null); then
    return 1
  fi
  if ! is_sha "$out"; then
    return 1
  fi
  TRUEMAIN=$out
  return 0
}
# Right after a merge the fetch can fail with "cannot lock ref" (#1960). The
# helper keeps its stderr, so any failure is tried again, five times in all.
true_main_retry() {
  local i
  for i in 1 2 3 4 5; do
    if true_main; then
      return 0
    fi
    if [ "$i" -lt 5 ]; then
      sleep "${MC_RETRY_SLEEP:-3}"
    fi
  done
  return 1
}

need_tree() {
  if [ -z "$TREE" ]; then
    fail "$1" "not checked: there is no merged tree, see merges-cleanly"
    return 1
  fi
  return 0
}

# ---- checks before the gate ------------------------------------------

# 1. The base is main, and the PR head is the one named.
check_base_and_head() {
  local state base head
  if ! run_gh pr view "$PR" --repo "$MC_REPO" \
    --json baseRefName,headRefOid,isDraft,state,closingIssuesReferences,comments; then
    fail base-and-head "gh could not read PR #$PR: $(first_line "$GH_ERR")"
    return
  fi
  PRJSON=$GH_OUT
  if ! jq -e . >/dev/null 2>&1 <<<"$PRJSON"; then
    fail base-and-head "gh's answer for PR #$PR is not JSON"
    PRJSON=""
    return
  fi
  base=$(jq -r '.baseRefName // ""' <<<"$PRJSON")
  head=$(jq -r '.headRefOid // ""' <<<"$PRJSON")
  state=$(jq -r '.state // ""' <<<"$PRJSON")
  if [ "$state" != OPEN ]; then
    fail base-and-head "PR #$PR is $state, not OPEN"
    return
  fi
  if [ "$base" != main ]; then
    fail base-and-head "PR #$PR is based on '$base', not main"
    return
  fi
  if [ "$head" != "$HEAD" ]; then
    fail base-and-head "PR #$PR's head is ${head:0:12}, not the ${HEAD:0:12} that was reviewed"
    return
  fi
  pass base-and-head "main, head ${HEAD:0:12}"
}

# The PR head, fetched, so merge-tree can read it.
fetch_head() {
  local out
  export GIT_TERMINAL_PROMPT=0
  if [ -z "${GIT_ASKPASS:-}" ] && [ -x "$MC_WATCH/askpass.sh" ]; then
    export GIT_ASKPASS="$MC_WATCH/askpass.sh"
  fi
  if ! out=$(timeout 90 git -C "$MC_GIT_DIR" fetch -q "$REMOTE" \
    "+refs/pull/$PR/head:refs/remotes/origin/pr$PR" 2>&1); then
    fail head-fetched "could not fetch PR #$PR's head: $(first_line "$out")"
    return 1
  fi
  if ! g cat-file -e "$HEAD^{commit}" 2>/dev/null; then
    fail head-fetched "${HEAD:0:12} is not a commit of PR #$PR"
    return 1
  fi
  pass head-fetched
  return 0
}

# 2. It merges cleanly with true main.
check_merges_cleanly() {
  local out rc paths
  if ! true_main; then
    fail merges-cleanly "could not read true main (the fetch failed)"
    return
  fi
  MAIN=$TRUEMAIN
  out=$(g merge-tree --write-tree --name-only "$MAIN" "$HEAD" 2>&1)
  rc=$?
  if [ "$rc" -ne 0 ]; then
    # The first line is the tree with the conflicts in it, then the files, then a blank line.
    paths=$(awk 'NR == 1 {next} /^$/ {exit} {printf "%s%s", sep, $0; sep = " "}' <<<"$out")
    fail merges-cleanly "conflicts with main ${MAIN:0:12}: ${paths:-$(first_line "$out")}"
    return
  fi
  TREE=${out%%$'\n'*}
  if ! is_sha "$TREE"; then
    TREE=""
    fail merges-cleanly "merge-tree printed no tree"
    return
  fi
  pass merges-cleanly "main ${MAIN:0:12}, tree $TREE"
}

# 3. Every new static is kept. A port of statics_tests' own reading
# (`statics_in`), run on the files the PR changed, at main and at the merged
# tree: a static the merged tree has more of than main must be on KEPT, as many
# times as it is declared. Test code is left out the way statics_in leaves it.
STATICS_AWK=$(
  cat <<'AWK'
function ltrim(s) { sub(/^[ \t]+/, "", s); return s }
function rtrim(s) { sub(/[ \t\r]+$/, "", s); return s }
function novis(s,   r, i) {
  if (substr(s, 1, 3) == "pub") {
    r = substr(s, 4)
    if (substr(r, 1, 1) == " ") return ltrim(r)
    if (substr(r, 1, 1) == "(") { i = index(r, ")"); if (i > 0) return ltrim(substr(r, i + 1)); return s }
  }
  return s
}
function fn_name(t,   i, q, rest) {
  t = novis(t)
  split("const |async |unsafe |extern \"C\" ", q, "|")
  for (i = 1; i <= 4; i++) if (substr(t, 1, length(q[i])) == q[i]) t = substr(t, length(q[i]) + 1)
  if (substr(t, 1, 3) != "fn ") return ""
  rest = substr(t, 4)
  if (match(rest, /^[A-Za-z0-9_]+/)) return substr(rest, 1, RLENGTH)
  return ""
}
function static_name(t,   n, rest, name) {
  t = novis(t)
  if (substr(t, 1, 7) != "static ") return ""
  rest = substr(t, 8)
  if (substr(rest, 1, 4) == "mut ") rest = substr(rest, 5)
  if (!match(rest, /^[A-Za-z0-9_]+/)) return ""
  name = substr(rest, 1, RLENGTH)
  if (name !~ /^[A-Z0-9_]+$/) return ""
  if (substr(ltrim(substr(rest, RLENGTH + 1)), 1, 1) != ":") return ""
  return name
}
function tests_only(a) {
  return index(a, "#[cfg(test)]") == 1 || index(a, "#[cfg(any(test") == 1 || a == "#[test]" || index(a, "#[tokio::test") == 1
}
function ends(s, c) { return substr(s, length(s), 1) == c }
# With want == "tests" the lines of test code are printed, by number, instead
# of the statics.
function mark() { if (want == "tests") print NR }
BEGIN { fnname = ""; skipping = -1; test_item = 0; in_head = -1 }
{
  line = $0
  t = ltrim(line)
  indent = length(line) - length(t)
  end = rtrim(t)
  if (skipping >= 0) {
    mark()
    if (indent == skipping && substr(t, 1, 1) == "}") skipping = -1
    next
  }
  if (in_head >= 0) {
    if (indent < in_head) {
      in_head = -1
    } else {
      mark()
      if (ends(end, "{")) { skipping = in_head; in_head = -1 }
      else if (ends(end, ";") || (indent == in_head && ends(end, ","))) in_head = -1
      next
    }
  }
  if (tests_only(end)) { mark(); test_item = 1; next }
  if (test_item) {
    mark()
    if (substr(t, 1, 2) == "#[" || substr(t, 1, 3) == "///" || substr(t, 1, 2) == "//") next
    test_item = 0
    if (ends(end, "{")) skipping = indent
    else if (!ends(end, ";") && !ends(end, ",")) in_head = indent
    next
  }
  if (substr(line, 1, 1) == "}") fnname = ""
  if (substr(t, 1, 2) == "//") next
  f = fn_name(t)
  if (f != "") fnname = f
  s = static_name(t)
  if (s != "" && want != "tests") print (fnname == "" ? s : fnname "::" s)
}
AWK
)

# The statics a Rust source on stdin declares in production code, one per line.
statics_in() { awk "$STATICS_AWK"; }
# The numbers of the lines that are test code in a Rust source on stdin.
test_lines_in() { awk -v want=tests "$STATICS_AWK"; }

# Is the file (under crates/) compiled only for tests? Its name says so, as
# statics_tests' own test_only_file does, or the crate declares it as
# `#[cfg(test)] mod <name>;` (test_support's test_only_modules).
test_only_file() {
  local rest=$1 base mod
  base=${rest##*/}
  case $base in
    tests.rs | *_tests.rs | hermetic.rs | fake_cli.rs) return 0 ;;
  esac
  case $rest in *test_support*) return 0 ;; esac
  mod=${base%.rs}
  if [ "$mod" = mod ]; then
    mod=${rest%/*}
    mod=${mod##*/}
  fi
  local crate=${rest%%/*}
  if g grep -h -A1 -E '^[[:space:]]*#\[cfg\(test\)\][[:space:]]*$' "$TREE" -- "crates/$crate/src" 2>/dev/null |
    awk -v m="$mod" '
      { t = $0; gsub(/^[ \t]+|[ \t\r]+$/, "", t) }
      prev == "#[cfg(test)]" && (t == "mod " m ";" || t == "pub(crate) mod " m ";") { hit = 1 }
      { prev = t }
      END { exit hit ? 0 : 1 }'; then
    return 0
  fi
  return 1
}

# The (file, name) of each entry of KEPT, read as text: the strings of each
# parenthesis, the first two of them, whether rustfmt left the entry on one line
# or put it on three.
KEPT_AWK=$(
  cat <<'AWK'
/^const KEPT/ { on = 1; next }
on && /^\];/ { exit }
on {
  line = $0
  t = line; sub(/^[ \t]+/, "", t)
  if (substr(t, 1, 2) == "//") next
  n = length(line)
  for (i = 1; i <= n; i++) {
    c = substr(line, i, 1)
    if (instr) {
      if (c == "\\") { i++; cur = cur substr(line, i, 1) }
      else if (c == "\"") { instr = 0; if (depth == 1) { nstr++; if (nstr == 1) file = cur; else if (nstr == 2) print file "\t" cur } }
      else cur = cur c
    } else if (c == "\"") { instr = 1; cur = "" }
    else if (c == "(") { depth++; if (depth == 1) nstr = 0 }
    else if (c == ")") depth--
  }
}
AWK
)

check_statics_kept() {
  need_tree statics-kept || return
  local kept_src f rest src before after n line total=0
  local -A K A B
  local -a bad=()
  local TAB=$'\t'
  local registry="vilago-core/src/install.rs${TAB}registry::R"
  if ! kept_src=$(g cat-file blob "$TREE:crates/vilago/src/statics_tests.rs" 2>&1); then
    fail statics-kept "the merged tree has no crates/vilago/src/statics_tests.rs"
    return
  fi
  # KEPT's entries: ("file under crates/", "name", "why"), on one line or three.
  while IFS=$'\t' read -r f n; do
    if [ -z "$f" ]; then continue; fi
    K["$f$TAB$n"]=$(( ${K["$f$TAB$n"]:-0} + 1 ))
    total=$((total + 1))
  done < <(awk "$KEPT_AWK" <<<"$kept_src")
  if [ "$total" -lt 50 ]; then
    fail statics-kept "read only $total entries from KEPT: this check is blind, the file's shape changed"
    return
  fi
  K["$registry"]=$(( ${K["$registry"]:-0} + 1 ))
  while IFS= read -r f; do
    case $f in crates/*.rs) ;; *) continue ;; esac
    rest=${f#crates/}
    case "/$rest" in */src/*) ;; *) continue ;; esac
    if test_only_file "$rest"; then continue; fi
    if ! src=$(g cat-file blob "$TREE:$f" 2>&1); then
      fail statics-kept "could not read $f in the merged tree"
      return
    fi
    if ! after=$(statics_in <<<"$src"); then
      fail statics-kept "could not read the statics in $f"
      return
    fi
    before=""
    if g cat-file -e "$MAIN:$f" 2>/dev/null; then
      if ! src=$(g cat-file blob "$MAIN:$f" 2>&1); then
        fail statics-kept "could not read $f at main"
        return
      fi
      if ! before=$(statics_in <<<"$src"); then
        fail statics-kept "could not read the statics in $f at main"
        return
      fi
    fi
    A=()
    B=()
    while IFS= read -r line; do
      if [ -n "$line" ]; then A["$line"]=$(( ${A["$line"]:-0} + 1 )); fi
    done <<<"$after"
    while IFS= read -r line; do
      if [ -n "$line" ]; then B["$line"]=$(( ${B["$line"]:-0} + 1 )); fi
    done <<<"$before"
    for n in "${!A[@]}"; do
      if [ "${A[$n]}" -gt "${B[$n]:-0}" ]; then
        if [ "${K["$rest$TAB$n"]:-0}" -lt "${A[$n]}" ]; then
          bad+=("$rest $n")
        fi
      fi
    done
  # **Without the deleted files** (#2306): the diff lists them, the merged tree
  # no longer has them, and a deleted file can't add a static.
  done < <(g diff --name-only --no-renames --diff-filter=d "$MAIN" "$TREE")
  if [ "${#bad[@]}" -gt 0 ]; then
    fail statics-kept "not on KEPT in crates/vilago/src/statics_tests.rs: ${bad[*]}"
    return
  fi
  pass statics-kept
}

# 4. Every new seat-card fact is pinned. The seat card's facts are what
# agentcard.rs's facts_for puts in its json! and seat_facts adds with
# f["key"] = ...; the test pins their keys to the `facts_seat` example in
# docs/agent-config-wire-format.md. This reads the top-level keys both ways, at
# main and in the merged tree, and wants each new one in the example.
FACTS_AWK=$(
  cat <<'AWK'
function indent_of(s,   t) { t = s; sub(/^[ \t]+/, "", t); return length(s) - length(t) }
function keys_of(s,   k) {
  while (match(s, /"[A-Za-z0-9_]+"[ \t]*:/)) {
    k = substr(s, RSTART + 1, RLENGTH - 1); sub(/".*$/, "", k); print k
    s = substr(s, RSTART + RLENGTH)
  }
}
/^(pub(\([a-z]+\))? )?fn facts_for\(/ { region = "facts"; injson = 0; next }
/^(pub(\([a-z]+\))? )?(async )?fn seat_facts\(/ { region = "seat"; next }
/^}/ { region = ""; injson = 0; next }
region == "facts" {
  if (!injson) { if ($0 ~ /^[ \t]*Ok\(serde_json::json!\(\{[ \t]*$/) { injson = 1; jind = -1 } ; next }
  if ($0 ~ /^[ \t]*\}\)\)?;?[ \t]*$/ && jind >= 0 && indent_of($0) < jind) { injson = 0; next }
  if ($0 ~ /^[ \t]*\/\//) next
  if (jind < 0) jind = indent_of($0)
  if (indent_of($0) == jind) keys_of($0)
  next
}
region == "seat" {
  s = $0
  while (match(s, /f\["[A-Za-z0-9_]+"\][ \t]*=([^=]|$)/)) {
    k = substr(s, RSTART + 3, RLENGTH - 3); sub(/".*$/, "", k); print k
    s = substr(s, RSTART + RLENGTH)
  }
}
AWK
)

check_seat_facts_pinned() {
  need_tree seat-facts-pinned || return
  local src before after golden new k n
  local -a bad=()
  if ! src=$(g cat-file blob "$MAIN:crates/vilago/src/agentcard.rs" 2>&1); then
    fail seat-facts-pinned "main has no crates/vilago/src/agentcard.rs"
    return
  fi
  if ! before=$(awk "$FACTS_AWK" <<<"$src"); then
    fail seat-facts-pinned "could not read the facts' keys at main"
    return
  fi
  n=$(grep -c . <<<"$before")
  if [ "$n" -lt 15 ]; then
    fail seat-facts-pinned "read only $n keys of the seat card's facts at main: this check is blind, facts_for's shape changed"
    return
  fi
  if ! src=$(g cat-file blob "$TREE:crates/vilago/src/agentcard.rs" 2>&1); then
    fail seat-facts-pinned "the merged tree has no crates/vilago/src/agentcard.rs"
    return
  fi
  if ! after=$(awk "$FACTS_AWK" <<<"$src"); then
    fail seat-facts-pinned "could not read the facts' keys in the merged tree"
    return
  fi
  if ! src=$(g cat-file blob "$TREE:docs/agent-config-wire-format.md" 2>&1); then
    fail seat-facts-pinned "the merged tree has no docs/agent-config-wire-format.md"
    return
  fi
  if ! golden=$(awk '/^```json example=facts_seat[ \t]*$/ {on = 1; next} on && /^```/ {exit} on {print}' <<<"$src" |
    jq -r 'keys[]'); then
    fail seat-facts-pinned "could not read the facts_seat example in docs/agent-config-wire-format.md"
    return
  fi
  new=$(comm -13 <(sort -u <<<"$before") <(sort -u <<<"$after"))
  while IFS= read -r k; do
    if [ -z "$k" ]; then continue; fi
    if ! grep -qx -- "$k" <<<"$golden"; then
      bad+=("$k")
    fi
  done <<<"$new"
  if [ "${#bad[@]}" -gt 0 ]; then
    fail seat-facts-pinned "new facts not in the facts_seat example (docs/agent-config-wire-format.md), so not in the pinned key set: ${bad[*]}"
    return
  fi
  pass seat-facts-pinned
}

# 5. A changed Vilago app card has a new version.
version_at() { # version_at <rev>: the card's VERSION in lib.rs at a commit or tree
  local src
  if ! src=$(g cat-file blob "$1:crates/vilago-board/src/lib.rs" 2>/dev/null); then
    return 1
  fi
  awk '/^pub const VERSION: &str = "[0-9][0-9.]*";/ {s = $0; sub(/^pub const VERSION: &str = "/, "", s); sub(/".*$/, "", s); print s; exit}' <<<"$src"
}
# 0 when $1 is strictly above $2 (dotted numbers).
version_above() {
  local top
  if [ "$1" = "$2" ]; then
    return 1
  fi
  top=$(printf '%s\n%s\n' "$1" "$2" | sort -V | tail -n 1)
  if [ "$top" = "$1" ]; then
    return 0
  fi
  return 1
}
# Does the diff on stdin, of the card's files, change anything but whole-line
# comments and blank lines? The shipped page drops those (as_shipped), so they
# need no new version; a binary file, such as the icon, counts as a change.
CARD_AWK=$(
  cat <<'AWK'
/^diff --git / { hdr = 1; next }
hdr && /^@@ / { hdr = 0; next }
hdr { next }
/^Binary files / { changed = 1; next }
/^[+-]/ {
  t = substr($0, 2); sub(/^[ \t]+/, "", t); sub(/[ \t\r]+$/, "", t)
  if (t == "" || t ~ /^(\/\/|\/\*|\*|<!--|-->)/) next
  changed = 1
}
END { print changed + 0 }
AWK
)
check_card_version() {
  need_tree card-version || return
  local changed vnew vmain mv tv shipped last img sha vbase out rc src real
  if ! changed=$(g diff --name-only --no-renames "$MAIN" "$TREE" -- crates/vilago-board/app/); then
    fail card-version "could not list what changed under crates/vilago-board/app/"
    return
  fi
  if [ -z "$changed" ]; then
    pass card-version "the card is unchanged"
    return
  fi
  if ! vnew=$(version_at "$TREE") || [ -z "$vnew" ]; then
    fail card-version "no VERSION in crates/vilago-board/src/lib.rs in the merged tree"
    return
  fi
  if ! vmain=$(version_at "$MAIN") || [ -z "$vmain" ]; then
    fail card-version "no VERSION in crates/vilago-board/src/lib.rs at main"
    return
  fi
  if ! version_above "$vnew" "$vmain"; then
    if ! real=$(g diff --no-renames -U0 --no-color "$MAIN" "$TREE" -- crates/vilago-board/app/ | awk "$CARD_AWK"); then
      fail card-version "could not read what changed in the card"
      return
    fi
    if [ "$real" = 0 ] && [ "$vnew" = "$vmain" ]; then
      pass card-version "only comments changed under crates/vilago-board/app/, which the shipped page drops"
      return
    fi
    fail card-version "the card changed but VERSION is $vnew, not above main's $vmain"
    return
  fi
  # The version base runs now, from the commit in its image's tag.
  out=$(on_host base "docker inspect -f '{{.Config.Image}}' \"${MC_CONTAINER:-vilago}\"" 2>&1)
  rc=$?
  if [ "$rc" -ne 0 ]; then
    fail card-version "could not read the image base runs: $(first_line "$out")"
    return
  fi
  img=${out##*:}
  sha=$img
  if ! [[ $sha =~ ^[0-9a-f]{7,40}$ ]] || ! g cat-file -e "$sha^{commit}" 2>/dev/null; then
    fail card-version "base's image tag '$img' is not a commit this clone has"
    return
  fi
  if ! vbase=$(version_at "$sha") || [ -z "$vbase" ]; then
    fail card-version "no VERSION in crates/vilago-board/src/lib.rs at base's commit $sha"
    return
  fi
  if ! version_above "$vnew" "$vbase"; then
    fail card-version "VERSION is $vnew, not above $vbase, which base runs now ($sha)"
    return
  fi
  src=$(g cat-file blob "$TREE:crates/vilago-board/app/manifest.toml" 2>/dev/null)
  mv=$(awk '/^name = ".* v[0-9][0-9.]*"[ \t]*$/ {s = $0; sub(/^.* v/, "", s); sub(/".*$/, "", s); print s; exit}' <<<"$src")
  src=$(g cat-file blob "$TREE:crates/vilago-board/app/index.html" 2>/dev/null)
  tv=$(awk 'match($0, /<title>[^<]* v[0-9][0-9.]*<\/title>/) {s = substr($0, RSTART, RLENGTH); sub(/^.* v/, "", s); sub(/<.*$/, "", s); print s; exit}' <<<"$src")
  if [ "$mv" != "$vnew" ] || [ "$tv" != "$vnew" ]; then
    fail card-version "VERSION says $vnew, manifest.toml's name says '${mv:-nothing}' and <title> says '${tv:-nothing}'"
    return
  fi
  if ! src=$(g cat-file blob "$TREE:crates/vilago-board/src/lib.rs" 2>&1); then
    fail card-version "could not read crates/vilago-board/src/lib.rs in the merged tree"
    return
  fi
  if ! shipped=$(awk '/^[ \t]*const SHIPPED/ {on = 1; next} on && /^[ \t]*\];/ {exit}
      on && match($0, /^[ \t]*"[0-9]+\.[0-9]+",[ \t]*$/) { s = $0; gsub(/[ \t",]/, "", s); print s }' <<<"$src"); then
    fail card-version "could not read SHIPPED"
    return
  fi
  last=$(tail -n 1 <<<"$shipped")
  if [ "$last" != "$vnew" ]; then
    fail card-version "SHIPPED's last entry is '${last:-none}', not $vnew"
    return
  fi
  pass card-version "$vnew, above main's $vmain and base's $vbase"
}

# 6. The PR closes no issues.
check_closes_no_issues() {
  local n
  if [ -z "$PRJSON" ]; then
    fail closes-no-issues "not checked: PR #$PR was not read"
    return
  fi
  n=$(jq -r '(.closingIssuesReferences // []) | length' <<<"$PRJSON")
  if ! is_num "$n"; then
    fail closes-no-issues "gh's answer has no closingIssuesReferences"
    return
  fi
  if [ "$n" -ne 0 ]; then
    fail closes-no-issues "PR #$PR would close $n issue(s): $(jq -r '[.closingIssuesReferences[].number | "#\(.)"] | join(" ")' <<<"$PRJSON")"
    return
  fi
  pass closes-no-issues
}

# 7. Nothing private in what the diff adds: a tailnet address (Tailscale's 100.64/10),
# a /home/<user> path, an email outside the example domains. Paths where these
# are the subject (tests that refuse them, the manual that is not published)
# are let through by name.
PRIVATE_OK_DEFAULT='^docs/builder-agents\.md$|^dev/merge-check-test\.sh$|^crates/vilago-core/src/bug_reports\.rs$|^crates/vilago-core/src/ponto\.rs$|^crates/vilago-core/src/ponto/|^crates/vilago-proxy/src/destination\.rs$|^crates/vilago/src/(efforts|report_bug|proxy|ponto_connect|ssh_grant)\.rs$|^crates/vilago-board/test/|^crates/vilago-board/app/parts/47-ponto-connection\.js$|^docs/handoff-wire-format\.md$'
PRIVATE_AWK=$(
  cat <<'AWK'
function allowed(f) { return allow != "" && f ~ allow }
function report(kind) { print file "\t" line "\t" kind }
function scan(s,   t, ip, pre, post, p, u, m, dom, tld, loc) {
  t = s
  while (match(t, /[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+/)) {
    ip = substr(t, RSTART, RLENGTH)
    pre = (RSTART > 1) ? substr(t, RSTART - 1, 1) : ""
    post = substr(t, RSTART + RLENGTH, 1)
    t = substr(t, RSTART + RLENGTH)
    split(ip, p, ".")
    if (p[1] + 0 == 100 && p[2] + 0 >= 64 && p[2] + 0 <= 127 && pre !~ /[0-9.]/ && post !~ /[0-9]/) { report("a tailnet address"); break }
  }
  t = s
  while (match(t, /\/home\/[A-Za-z_][A-Za-z0-9._-]*/)) {
    pre = (RSTART > 1) ? substr(t, RSTART - 1, 1) : ""
    u = substr(t, RSTART + 6, RLENGTH - 6)
    t = substr(t, RSTART + RLENGTH)
    sub(/[._-]+$/, "", u)
    if (pre ~ /[A-Za-z0-9_.-]/) continue
    if (!(u in okuser)) { report("a home path"); break }
  }
  t = s
  while (match(t, /[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+/)) {
    m = substr(t, RSTART, RLENGTH)
    t = substr(t, RSTART + RLENGTH)
    loc = m; sub(/@.*$/, "", loc)
    dom = tolower(m); sub(/^[^@]*@/, "", dom)
    tld = dom; sub(/^.*\./, "", tld)
    if (tld in fileext || tld !~ /^[a-z]+$/) continue
    if (loc in okloc) continue
    if (dom in okdom) continue
    if (dom ~ /\.(example|test|invalid|localhost)$/) continue
    report("an email address"); break
  }
}
BEGIN {
  allow = ENVIRON["MC_ALLOW_RE"]
  deny = ENVIRON["MC_DENY_RE"]
  n = split("vilago user you me someone example name x", a, " "); for (i = 1; i <= n; i++) okuser[a[i]] = 1
  n = split("example.com example.org example.net vilago.dev users.noreply.github.com", a, " "); for (i = 1; i <= n; i++) okdom[a[i]] = 1
  n = split("git noreply", a, " "); for (i = 1; i <= n; i++) okloc[a[i]] = 1
  n = split("png jpg jpeg gif svg webp ico css js mjs rs md toml json html txt", a, " "); for (i = 1; i <= n; i++) fileext[a[i]] = 1
  file = ""; line = 0; inhdr = 0
}
/^diff --git / { inhdr = 1; file = ""; next }
inhdr && /^\+\+\+ / { file = ($0 == "+++ /dev/null") ? "" : substr($0, 7); next }
inhdr && !/^@@ / { next }
/^@@ / { inhdr = 0; s = $0; sub(/^@@ -[^ ]+ \+/, "", s); sub(/[ ,].*$/, "", s); line = s + 0 - 1; next }
/^\+/ {
  line++
  if (file == "") next
  body = substr($0, 2)
  if (deny != "" && (body ~ deny || tolower(body) ~ deny)) report("a denied pattern")
  if (!allowed(file)) scan(body)
}
AWK
)
# A file that is test code by its path: an email in one is a fixture.
test_path() {
  [[ $1 =~ (^|/)(tests?|fixtures)/ ]] || [[ $1 =~ (_tests|^tests|/tests)\.rs$ ]] ||
    [[ $1 =~ \.test\.(mjs|js)$ ]] || [[ $1 == *test_support* ]] ||
    [[ $1 =~ (^|/)(hermetic|fake_cli)\.rs$ ]]
}
check_nothing_private() {
  need_tree nothing-private || return
  local allow out f l kind src tl listed=""
  local -a found=() denied=()
  local -A tests_of
  allow=$PRIVATE_OK_DEFAULT
  if [ -n "${MC_PRIVATE_ALLOW:-}" ]; then
    allow="$allow|$MC_PRIVATE_ALLOW"
  fi
  if ! g diff --no-renames --no-color -U0 "$MAIN" "$TREE" >"$TMPD/added.diff" 2>"$TMPD/diff.err"; then
    fail nothing-private "could not diff main against the merged tree: $(first_line "$(<"$TMPD/diff.err")")"
    return
  fi
  if ! MC_ALLOW_RE=$allow MC_DENY_RE=${MC_PRIVATE_DENY:-} awk "$PRIVATE_AWK" "$TMPD/added.diff" >"$TMPD/private.hits"; then
    fail nothing-private "could not scan the diff"
    return
  fi
  while IFS=$'\t' read -r f l kind; do
    if [ -z "$f" ]; then continue; fi
    # MC_PRIVATE_DENY: nothing exempts it, test code and allowed paths included.
    if [ "$kind" = "a denied pattern" ]; then
      denied+=("$f:$l")
      continue
    fi
    # An email in test code, by its path or inside a #[cfg(test)] item, is a fixture.
    if [ "$kind" = "an email address" ]; then
      if test_path "$f"; then continue; fi
      if [[ $f == *.rs ]]; then
        if [ -z "${tests_of[$f]+x}" ]; then
          if ! src=$(g cat-file blob "$TREE:$f" 2>&1); then
            fail nothing-private "could not read $f in the merged tree"
            return
          fi
          if ! tl=$(test_lines_in <<<"$src"); then
            fail nothing-private "could not read the test code of $f"
            return
          fi
          tests_of[$f]=$'\n'"$tl"$'\n'
        fi
        if [[ ${tests_of[$f]} == *$'\n'"$l"$'\n'* ]]; then continue; fi
      fi
    fi
    found+=("$f:$l: $kind")
  done <"$TMPD/private.hits"
  if [ "${#denied[@]}" -gt 0 ]; then
    listed=$(printf '%s; ' "${denied[@]:0:6}")
    if [ "${#denied[@]}" -gt 6 ]; then listed="${listed}and $((${#denied[@]} - 6)) more; "; fi
    fail_hard nothing-private "the diff adds a line that matches MC_PRIVATE_DENY, which is never accepted: ${listed%; }"
    return
  fi
  if [ "${#found[@]}" -gt 0 ]; then
    listed=$(printf '%s; ' "${found[@]:0:6}")
    if [ "${#found[@]}" -gt 6 ]; then listed="${listed}and $((${#found[@]} - 6)) more; "; fi
    fail nothing-private "the diff adds something private: ${listed%; }"
    return
  fi
  pass nothing-private
}

# MC_PRIVATE_DENY has to be a regex, and not one that matches every line.
check_deny_regex() {
  local rc
  if [ -z "${MC_PRIVATE_DENY:-}" ]; then
    return 0
  fi
  MC_DENY_RE=$MC_PRIVATE_DENY awk 'BEGIN { if ("" ~ ENVIRON["MC_DENY_RE"]) exit 3 }' >/dev/null 2>&1
  rc=$?
  if [ "$rc" -eq 3 ]; then
    stop setup "MC_PRIVATE_DENY matches an empty line, so it would match every line"
  elif [ "$rc" -ne 0 ]; then
    stop setup "MC_PRIVATE_DENY is not a regular expression awk can read"
  fi
}

# 8. Build only the image's licence stage, on exactly the tree being reviewed.
# The archive contains neither a checkout's uncommitted files nor its .git.
# BuildKit can reuse that stage at merge if the tree hasn't changed. No image
# is loaded or published. A failure here cannot be accepted with MC_ACCEPT.
check_licences() {
  local context=$TMPD/source.tar log=$TMPD/licences.log
  need_tree licences || return
  if ! g archive --format=tar "$TREE" >"$context"; then
    fail_hard licences "could not archive the merged tree"
    return
  fi
  if ! timeout 600 docker buildx build --platform linux/amd64 --progress=plain \
      --target licenses --output=type=cacheonly -f deploy/Containerfile - \
      <"$context" >"$log" 2>&1; then
    tail -n 40 "$log" >&2
    fail_hard licences "the image's licence stage failed on $TREE (see above)"
    return
  fi
  pass licences "$TREE"
}

run_review() {
  PRJSON=""
  MAIN=""
  TREE=""
  check_base_and_head
  if fetch_head; then
    check_merges_cleanly
  else
    fail merges-cleanly "not checked: the PR head was not fetched"
  fi
  check_statics_kept
  check_seat_facts_pinned
  check_card_version
  check_closes_no_issues
  check_nothing_private
  # Don't give Docker a tree that failed the earlier checks.
  if [ "$FAILS" -eq 0 ]; then
    check_licences
  fi
}

# ---- the gate's log ----------------------------------------------------------

# 9. What the manual's "Deploy checks the log before it merges" lists.
check_gate_log() {
  local log=$1 line main head tree gc gcrep stamp started approved cutoff slack
  local nm parents sha8 ok c first
  if [ ! -r "$log" ]; then
    fail gate-log "cannot read the gate log $log"
    return
  fi
  if grep -qx '=== GATE GREEN ===' "$log"; then
    pass gate-green
  else
    fail gate-green "no '=== GATE GREEN ===' line in the log"
  fi
  line=$(grep -E '^[[:space:]]*Summary \[' "$log" | tail -n 1)
  if [[ $line =~ ([0-9]+)\ tests\ run:\ ([0-9]+)\ passed ]] && [ "${BASH_REMATCH[1]}" = "${BASH_REMATCH[2]}" ] &&
    [[ $line != *failed* ]]; then
    pass gate-summary "$(sed 's/^[[:space:]]*//' <<<"$line" | cut -c1-80)"
  else
    fail gate-summary "no nextest Summary line saying every test passed (${line:-no Summary line})"
  fi
  # A passing test's name can hold "failed" or "panicked"; its PASS line is not a failure.
  nm=$(awk '/^[ \t]*(PASS|SLOW|LEAK|START)[ \t]*\[/ {next}
    /FAIL|FAILED|panicked|SIGSEGV|TIMEOUT/ {c++; if (!f) f = NR} END {print c + 0, f + 0}' "$log")
  c=${nm% *}
  first=${nm#* }
  if [ "$c" = 0 ]; then
    pass gate-no-failures
  else
    fail gate-no-failures "$c line(s) say FAIL, FAILED, panicked, SIGSEGV or TIMEOUT, the first at line $first"
  fi
  # The gate's own start line: start=<time> main=<sha> head=<sha> tree=<sha> gatecommit=<sha>
  line=$(grep -m1 '^start=' "$log")
  main=""
  head=""
  tree=""
  gc=""
  if [[ $line =~ main=([0-9a-f]{40}) ]]; then main=${BASH_REMATCH[1]}; fi
  if [[ $line =~ head=([0-9a-f]{40}) ]]; then head=${BASH_REMATCH[1]}; fi
  if [[ $line =~ tree=([0-9a-f]{40}) ]]; then tree=${BASH_REMATCH[1]}; fi
  if [[ $line =~ gatecommit=([0-9a-f]{40}) ]]; then gc=${BASH_REMATCH[1]}; fi
  gcrep=$(grep -m1 '^=== gate in .* @ [0-9a-f]' "$log")
  sha8=""
  if [[ $gcrep =~ @\ ([0-9a-f]+) ]]; then sha8=${BASH_REMATCH[1]}; fi
  ok=1
  if [ -z "$main" ] || [ -z "$head" ] || [ -z "$tree" ] || [ -z "$gc" ]; then
    fail gate-commit "the log has no start line naming main, head, tree and gatecommit"
    ok=0
  elif [ "$head" != "$HEAD" ]; then
    fail gate-commit "the log gated ${head:0:12}, not ${HEAD:0:12}"
    ok=0
  elif ! g cat-file -e "$gc^{commit}" 2>/dev/null; then
    fail gate-commit "the gate commit ${gc:0:12} is not in this clone"
    ok=0
  elif [ "$(g rev-parse "$gc^{tree}" 2>/dev/null)" != "$tree" ]; then
    fail gate-commit "the gate commit's tree is not the tree the log names ($tree)"
    ok=0
  else
    parents=$(g rev-list --parents -n 1 "$gc" 2>/dev/null)
    if [ "$parents" != "$gc $main $head" ]; then
      fail gate-commit "the gate commit's parents are not main ${main:0:12} and head ${head:0:12}"
      ok=0
    elif [ -z "$sha8" ] || [[ $gc != "$sha8"* ]]; then
      fail gate-commit "the '=== gate in ... @ ${sha8:-?}' line does not name the gate commit ${gc:0:8}"
      ok=0
    fi
  fi
  if [ "$ok" = 1 ]; then
    pass gate-commit "${gc:0:12}: tree $tree, parents main and head"
  fi
  # The gate started after its approval: the first PR comment that names the
  # head and is deploy's own: one that starts "**Gating now (<deploy>)", or
  # whose first line is "Review(ed) (<deploy>...) ...: approve". Every comment
  # on a PR comes from one GitHub account, so a builder's "waiting for approval
  # at <head>", or a review that asks for changes and says "approval" further
  # on, is nobody's approval. Deploy posts the "Gating now" comment right after
  # it launches the gate, MEASURED on #2161 and #2162 as 6 and 7 seconds after,
  # so the gate may start a little before the comment, and no more than the
  # slack.
  slack=${MC_APPROVAL_SLACK:-120}
  stamp=${line#start=}
  stamp=${stamp%% main=*}
  if ! started=$(date -d "$stamp" +%s 2>/dev/null); then
    fail gate-after-approval "cannot read the gate's start time '$stamp'"
  else
    mark='\((?:'"$APPROVERS"')(?:,[^)]*)?\)'
    approved=$(jq -r --arg h "${HEAD:0:8}" --arg mark "$mark" '[(.comments // [])[]
      | select((.body | contains($h))
        and ((.body | test("^\\s*\\*\\*Gating now " + $mark))
          or ((.body | split("\n")[0]) | test("Review(?:ed)? " + $mark + "[^:]*:\\s*\\**\\s*approv"; "i"))))
      | .createdAt] | sort | .[0] // ""' <<<"$PRJSON")
    if [ -z "$approved" ]; then
      fail gate-after-approval "no comment on PR #$PR names ${HEAD:0:8} and is deploy's: '**Gating now (name)' first, or 'Review(ed) (name) ...: approve' on its first line"
    elif ! cutoff=$(date -d "$approved" +%s 2>/dev/null); then
      fail gate-after-approval "cannot read the approval comment's time '$approved'"
    elif [ "$started" -lt $((cutoff - slack)) ]; then
      fail gate-after-approval "the gate started $((cutoff - started)) s before the approval comment ($approved)"
    else
      pass gate-after-approval "approved $approved, gate started $stamp"
    fi
  fi
  # Main has not moved: the merge of true main and head is still the gated tree.
  if [ -z "$TREE" ]; then
    fail gate-tree-is-current "not checked: there is no merged tree"
  elif [ -z "$tree" ] || [ "$TREE" != "$tree" ]; then
    fail gate-tree-is-current "merge-tree(true main, head) is $TREE, the gate ran on ${tree:-no tree}: main moved, gate again"
  else
    pass gate-tree-is-current "$TREE"
  fi
}

# ---- 10-12. the merge itself --------------------------------------------------

do_merge() {
  local draft state merge_oid main2 tree i rc
  draft=$(jq -r '.isDraft // false' <<<"$PRJSON")
  if [ "$draft" = true ]; then
    if ! run_gh pr ready "$PR" --repo "$MC_REPO"; then
      fail ready "gh pr ready refused: $(first_line "$GH_ERR")"
      return 1
    fi
    pass ready "PR #$PR is no longer a draft"
  fi
  # Never squash, and only this head.
  run_gh pr merge "$PR" --repo "$MC_REPO" --merge --match-head-commit "$HEAD"
  rc=$?
  if [ "$rc" -ne 0 ]; then
    fail merge "gh pr merge refused (exit $rc): $(first_line "$GH_ERR$GH_OUT")"
    return 1
  fi
  pass merge "merged ${HEAD:0:12} with a merge commit"
  state=""
  merge_oid=""
  for i in 1 2 3 4 5; do
    if run_gh pr view "$PR" --repo "$MC_REPO" --json state,mergeCommit; then
      state=$(jq -r '.state // ""' <<<"$GH_OUT")
      merge_oid=$(jq -r '.mergeCommit.oid // ""' <<<"$GH_OUT")
      if [ "$state" = MERGED ] && is_sha "$merge_oid"; then
        break
      fi
    fi
    if [ "$i" -lt 5 ]; then
      sleep "${MC_RETRY_SLEEP:-3}"
    fi
  done
  if [ "$state" != MERGED ] || ! is_sha "$merge_oid"; then
    fail merged "PR #$PR says '${state:-nothing}' after the merge, with merge commit '${merge_oid:-none}'"
    return 1
  fi
  pass merged "PR #$PR says MERGED, as ${merge_oid:0:12}"
  if ! true_main_retry; then
    fail main-is-merge "could not fetch main after the merge, in 5 tries"
    return 1
  fi
  main2=$TRUEMAIN
  if [ "$main2" != "$merge_oid" ]; then
    fail main-is-merge "main is ${main2:0:12}, not the merge commit ${merge_oid:0:12}"
    return 1
  fi
  pass main-is-merge "${main2:0:12}"
  if ! tree=$(g rev-parse "$merge_oid^{tree}" 2>&1); then
    fail merge-tree-is-gated "cannot read the merge commit's tree: $(first_line "$tree")"
    return 1
  fi
  if [ "$tree" != "$TREE" ]; then
    fail merge-tree-is-gated "the merge commit's tree is $tree, the gated tree is $TREE: nothing recorded, the window gates this main itself"
    return 1
  fi
  if ! printf '%s %s #%s\n' "$tree" "${merge_oid:0:7}" "$PR" >>"$GATED_TREES"; then
    fail recorded "could not append to $GATED_TREES"
    return 1
  fi
  pass merge-tree-is-gated "$tree, recorded as ${merge_oid:0:7} #$PR"
  MERGE_COMMIT=$merge_oid
  return 0
}

# ---- 13-15. cleanup ----------------------------------------------------------

remove_branch() { # remove_branch <branch>
  local out
  if g rev-parse -q --verify "refs/heads/$1" >/dev/null 2>&1; then
    if ! out=$(g branch -D "$1" 2>&1); then
      fail branch-removed "git would not delete $1: $(first_line "$out")"
    else
      pass branch-removed "$1"
    fi
  else
    pass branch-removed "$1 was not there"
  fi
}

check_cleanup() {
  local W="$MC_WT_DIR/deploy-$PR" BR="deploy-$PR" state out rc
  local wt branch prs fin newest age now count=0 listed=0 busy
  local -a reported=()
  if ! run_gh pr view "$PR" --repo "$MC_REPO" --json state; then
    fail pr-finished "gh could not read PR #$PR: $(first_line "$GH_ERR")"
    return
  fi
  state=$(jq -r '.state // ""' <<<"$GH_OUT")
  if [ "$state" != MERGED ] && [ "$state" != CLOSED ]; then
    fail pr-finished "PR #$PR is '$state': cleanup is for a merged or closed PR"
    return
  fi
  pass pr-finished "$state"
  # 13. deploy's own worktree. Nothing may be working in it first (a seed is
  # never saved from a worktree a gate is still building in); then, for a
  # merged PR, the seed is saved from it (a closed PR built no merged tree, so
  # it has none to save); then it and its branch go.
  if [ -d "$W" ]; then
    out=$("$MC_WATCH/worktree-busy.sh" "$W" 2>&1)
    rc=$?
    if [ "$rc" -ne 0 ]; then
      fail worktree-idle "worktree-busy.sh says exit $rc: $(first_line "$out")"
    else
      pass worktree-idle
      if [ "$state" = MERGED ]; then
        out=$("$MC_WATCH/wt-seed.sh" save "$W" 2>&1)
        rc=$?
        if [ "$rc" -ne 0 ]; then
          fail seed-saved "wt-seed.sh save refused (exit $rc), so nothing is removed: $(first_line "$out")"
          rc=1
        else
          pass seed-saved
        fi
      else
        pass seed-saved "skipped: PR #$PR was closed, not merged, so it built no merged tree"
      fi
      if [ "$rc" -eq 0 ]; then
        if ! out=$(g worktree remove "$W" 2>&1); then
          fail worktree-removed "git would not remove $W: $(first_line "$out")"
        else
          pass worktree-removed "$W"
          remove_branch "$BR"
        fi
      fi
    fi
  else
    pass worktree-removed "$W is already gone"
    remove_branch "$BR"
  fi
  # 14. Builders' worktrees whose PRs have all been finished for over a day:
  # reported, never removed. A worktree is a builder's if it is under the
  # worktree folder and is not deploy's.
  now=$(date +%s)
  while IFS= read -r wt; do
    case $wt in "$MC_WT_DIR"/deploy-*) continue ;; "$MC_WT_DIR"/*) ;; *) continue ;; esac
    branch=$(g -C "$wt" branch --show-current 2>/dev/null)
    if [ -z "$branch" ]; then continue; fi
    count=$((count + 1))
    if ! run_gh pr list --repo "$MC_REPO" --head "$branch" --state all --json number,state,mergedAt,closedAt; then
      fail builders-worktrees "gh could not list the PRs of $branch: $(first_line "$GH_ERR")"
      return
    fi
    prs=$GH_OUT
    listed=$(jq -r 'length' <<<"$prs")
    if [ "$listed" = 0 ]; then continue; fi
    if [ "$(jq -r '[.[] | select(.state != "MERGED" and .state != "CLOSED")] | length' <<<"$prs")" != 0 ]; then
      continue
    fi
    fin=$(jq -r '[.[] | (.mergedAt // .closedAt // "")] | max // ""' <<<"$prs")
    if [ -z "$fin" ]; then continue; fi
    if ! newest=$(date -d "$fin" +%s 2>/dev/null); then continue; fi
    age=$((now - newest))
    if [ "$age" -gt "${MC_STALE_SECS:-86400}" ]; then
      reported+=("$wt ($branch, finished $((age / 3600)) h ago: $(jq -r '[.[] | "#\(.number) \(.state)"] | join(", ")' <<<"$prs"))")
    fi
  done < <(g worktree list --porcelain | sed -n 's/^worktree //p')
  for wt in "${reported[@]+"${reported[@]}"}"; do
    printf 'REPORT stale-worktree %s\n' "$wt"
  done
  pass builders-worktrees "${#reported[@]} to tell the builders about, $count looked at, none removed"
  # 15. The disk.
  busy=$(df -P "${MC_DISK_PATH:-/}" | awk 'NR == 2 {gsub(/%/, "", $5); print $5}')
  if ! is_num "$busy"; then
    fail disk "could not read how full ${MC_DISK_PATH:-/} is"
  elif [ "$busy" -gt "${MC_DISK_MAX:-85}" ]; then
    fail disk "${MC_DISK_PATH:-/} is $busy% used, above ${MC_DISK_MAX:-85}%"
  else
    pass disk "$busy% used"
  fi
}

# ---- 16-19. after a window ------------------------------------------------------

# 16. No HOLD file on either host.
check_no_hold() {
  local host path out rc
  for host in build base; do
    if [ "$host" = build ]; then path="$MC_WATCH/HOLD"; else path="$MC_BASE_WATCH/HOLD"; fi
    if ! safe_path "$path"; then
      fail "no-hold-$host" "the folder '$path' has characters that don't belong in a path"
      continue
    fi
    out=$(on_host "$host" "if [ -e \"$path\" ]; then echo present; else echo absent; fi" 2>&1)
    rc=$?
    if [ "$rc" -ne 0 ]; then
      fail "no-hold-$host" "could not look (exit $rc): $(first_line "$out")"
    elif [ "$out" = present ]; then
      fail "no-hold-$host" "a HOLD file is there: deploy is held"
    elif [ "$out" = absent ]; then
      pass "no-hold-$host"
    else
      fail "no-hold-$host" "could not tell: $(first_line "$out")"
    fi
  done
}

image_sha_on() { # image_sha_on <host>: the commit in the container's image tag, in IMG
  local out rc
  IMG=""
  out=$(on_host "$1" "docker inspect -f '{{.Config.Image}}' \"${MC_CONTAINER:-vilago}\"" 2>&1)
  rc=$?
  if [ "$rc" -ne 0 ]; then
    IMG_ERR="could not read the container's image (exit $rc): $(first_line "$out")"
    return 1
  fi
  IMG=${out##*:}
  if ! [[ $IMG =~ ^[0-9a-f]{7,40}$ ]]; then
    IMG_ERR="the image '$out' has no commit in its tag"
    IMG=""
    return 1
  fi
  return 0
}

# 17b. The window shipped what main had when it began. The container runs the
# image of the newest build, and that is on main (image-is-main); but if the
# window shipped nothing (a turn in flight, a refusal that wrote no HOLD), the
# newest build is the one before, and it matches. So the image is also set
# against main as it stood when the window was decided: 14:05 for the 15:00
# window, 02:15 for the 03:00 one, in MC_WINDOW_TZ. It has to have that commit.
check_window_shipped() {
  local built=$1 now tz ymd t15 t03 day cutoff when expected rc
  tz=${MC_WINDOW_TZ:-America/Los_Angeles}
  now=${MC_NOW:-$(date +%s)}
  if ! ymd=$(TZ=$tz date -d "@$now" +%F 2>/dev/null) || [ -z "$ymd" ]; then
    fail window-shipped "could not read the date in $tz"
    return
  fi
  t15=$(TZ=$tz date -d "$ymd 15:00" +%s 2>/dev/null)
  t03=$(TZ=$tz date -d "$ymd 03:00" +%s 2>/dev/null)
  if ! is_num "$t15" || ! is_num "$t03"; then
    fail window-shipped "could not work out the windows of $ymd in $tz"
    return
  fi
  if [ "$now" -ge "$t15" ]; then
    day=$ymd
    cutoff=$(TZ=$tz date -d "$day 14:05" +%s 2>/dev/null)
  elif [ "$now" -ge "$t03" ]; then
    day=$ymd
    cutoff=$(TZ=$tz date -d "$day 02:15" +%s 2>/dev/null)
  else
    day=$(TZ=$tz date -d "$ymd 12:00 1 day ago" +%F 2>/dev/null)
    cutoff=$(TZ=$tz date -d "$day 14:05" +%s 2>/dev/null)
  fi
  if ! is_num "$cutoff"; then
    fail window-shipped "could not work out when the last window was decided"
    return
  fi
  when=$(TZ=$tz date -d "@$cutoff" '+%F %H:%M %Z' 2>/dev/null)
  expected=$(g rev-list -1 --first-parent --before="$cutoff +0000" "$TRUEMAIN" 2>/dev/null)
  rc=$?
  if [ "$rc" -ne 0 ]; then
    fail window-shipped "could not read what main was at $when"
    return
  fi
  if [ -z "$expected" ]; then
    pass window-shipped "main had no commit at $when, when the last window was decided"
    return
  fi
  g merge-base --is-ancestor "$expected" "$built" 2>/dev/null
  rc=$?
  if [ "$rc" -eq 0 ]; then
    pass window-shipped "the image has ${expected:0:12}, main at $when"
  elif [ "$rc" -eq 1 ]; then
    fail window-shipped "main was ${expected:0:12} at $when, when the last window was decided, but the container runs $built, which does not have it: the window shipped nothing"
  else
    fail window-shipped "could not compare the image $built with ${expected:0:12}"
  fi
}

# 17. The container runs the image built from main, and at 03:00 base runs the
# image build has.
check_image_is_main() {
  local mode=$1 f newest="" sha built
  IMG_ERR=""
  if ! image_sha_on build; then
    fail image-is-main "$IMG_ERR"
    return
  fi
  built=$IMG
  for f in "$MC_WATCH"/logs/build-auto-*.log; do
    if [ ! -e "$f" ]; then continue; fi
    if [ -z "$newest" ] || [ "$f" -nt "$newest" ]; then newest=$f; fi
  done
  if [ -z "$newest" ]; then
    fail image-is-main "no build-auto-<sha>.log in $MC_WATCH/logs"
    return
  fi
  sha=${newest##*/build-auto-}
  sha=${sha%.log}
  if [[ $built != "$sha"* ]] && [[ $sha != "$built"* ]]; then
    fail image-is-main "the container runs $built, the newest build took $sha"
    return
  fi
  if ! true_main; then
    fail image-is-main "could not read true main"
    return
  fi
  if ! g merge-base --is-ancestor "$built" "$TRUEMAIN" 2>/dev/null; then
    fail image-is-main "$built is not on main (${TRUEMAIN:0:12})"
    return
  fi
  pass image-is-main "$built, the newest build, on main"
  check_window_shipped "$built"
  if [ "$mode" = base ]; then
    if ! image_sha_on base; then
      fail base-has-builds-image "$IMG_ERR"
      return
    fi
    if [[ $IMG != "$built"* ]] && [[ $built != "$IMG"* ]]; then
      fail base-has-builds-image "base runs $IMG, build runs $built"
      return
    fi
    pass base-has-builds-image "$IMG"
  fi
}

# 18-19. No "went out unsigned", and the counts of ERROR and panicked.
check_logs() {
  local host=$1 dir name out rc unsigned errors panicked kept kunsigned
  if [ "$host" = build ]; then dir=${MC_LOGS_DIR:-}; else dir=${MC_BASE_LOGS_DIR:-}; fi
  if ! safe_path "$dir"; then
    fail no-unsigned "the kept logs' folder '$dir' is not set, or has characters that don't belong in a path"
    return
  fi
  if ! on_host "$host" "docker logs \"${MC_CONTAINER:-vilago}\" 2>&1" >"$TMPD/container.log" 2>"$TMPD/container.err"; then
    fail no-unsigned "could not read the container's log on $host: $(first_line "$(<"$TMPD/container.err")")"
    return
  fi
  unsigned=$(awk '/went out unsigned/ {n++} END {print n + 0}' "$TMPD/container.log")
  errors=$(awk '/ERROR/ {n++} END {print n + 0}' "$TMPD/container.log")
  panicked=$(awk '/panicked/ {n++} END {print n + 0}' "$TMPD/container.log")
  # The line is said once per process, so the log kept from the one before counts too.
  out=$(on_host "$host" "cd \"$dir\" && ls -t | head -n 1" 2>&1)
  rc=$?
  if [ "$rc" -ne 0 ]; then
    fail no-unsigned "could not read the kept logs in $dir on $host (exit $rc): $(first_line "$out")"
    return
  fi
  name=$out
  kunsigned=0
  kept="no kept log"
  if [ -n "$name" ]; then
    if ! [[ $name =~ ^[A-Za-z0-9_.-]+$ ]]; then
      fail no-unsigned "the newest kept log's name '$name' is odd"
      return
    fi
    out=$(on_host "$host" "awk '/went out unsigned/ {n++} END {print n + 0}' \"$dir/$name\"" 2>&1)
    rc=$?
    if [ "$rc" -ne 0 ] || ! is_num "$out"; then
      fail no-unsigned "could not read the kept log $name on $host: $(first_line "$out")"
      return
    fi
    kunsigned=$out
    kept=$name
  fi
  if [ "$unsigned" -ne 0 ] || [ "$kunsigned" -ne 0 ]; then
    fail no-unsigned "'went out unsigned' is in the container's log ($unsigned line(s)) or in $kept ($kunsigned)"
  else
    pass no-unsigned "none in the container's log or in $kept"
  fi
  pass log-counts "ERROR=$errors panicked=$panicked on $host, for the window check to set against yesterday's"
}

# ---- main -------------------------------------------------------------------------

usage() {
  cat >&2 <<'USAGE'
usage: merge-check.sh review <PR> <head>
       merge-check.sh merge <PR> <head> <gate-log>
       merge-check.sh cleanup <PR>
       merge-check.sh after-window <build|base>
USAGE
  exit 2
}

main() {
  local mode=${1:-}
  if [ -z "$mode" ]; then usage; fi
  shift
  if ! TMPD=$(mktemp -d); then
    stop setup "cannot make a temporary folder"
  fi
  trap 'rm -rf "$TMPD"' EXIT
  load_accepts
  case $mode in
    review | merge)
      if [ "$mode" = review ] && [ $# -ne 2 ]; then usage; fi
      if [ "$mode" = merge ] && [ $# -ne 3 ]; then usage; fi
      PR=$1
      HEAD=$2
      is_num "$PR" || stop setup "the PR '$PR' is not a number"
      is_sha "$HEAD" || stop setup "the head must be the full 40-hex sha"
      need MC_REPO MC_GIT_DIR MC_WATCH
      REMOTE=${MC_REMOTE:-https://github.com:443/$MC_REPO.git}
      GATED_TREES=${MC_GATED_TREES:-$MC_WATCH/gated-trees}
      APPROVERS=${MC_APPROVER_NAMES:-j2|deploy}
      if ! [[ $APPROVERS =~ ^[A-Za-z0-9_-]+(\|[A-Za-z0-9_-]+)*$ ]]; then
        stop setup "MC_APPROVER_NAMES is names between |, like j2|deploy"
      fi
      check_deny_regex
      run_review
      if [ "$mode" = merge ]; then
        check_gate_log "$3"
        if [ "$FAILS" -ne 0 ]; then
          report_accepted ran
          printf 'NOT MERGED: %s check(s) failed\n' "$FAILS"
          exit 1
        fi
        MERGE_COMMIT=""
        if ! do_merge; then
          report_accepted ran
          printf 'MERGE UNFINISHED: %s check(s) failed; look before going on\n' "$FAILS"
          exit 1
        fi
      fi
      REPORT_RAN=ran
      ;;
    cleanup)
      if [ $# -ne 1 ]; then usage; fi
      PR=$1
      is_num "$PR" || stop setup "the PR '$PR' is not a number"
      need MC_REPO MC_GIT_DIR MC_WATCH MC_WT_DIR
      check_cleanup
      ;;
    after-window)
      if [ $# -ne 1 ]; then usage; fi
      case $1 in build | base) ;; *) usage ;; esac
      need MC_GIT_DIR MC_WATCH MC_BASE MC_BASE_WATCH
      if [ -n "${MC_NOW:-}" ] && ! is_num "$MC_NOW"; then
        stop setup "MC_NOW is not a number of seconds"
      fi
      if ! [[ ${MC_WINDOW_TZ:-America/Los_Angeles} =~ ^[A-Za-z0-9_+/-]+$ ]]; then
        stop setup "MC_WINDOW_TZ is not a time zone name"
      fi
      check_no_hold
      check_image_is_main "$1"
      check_logs "$1"
      ;;
    *) usage ;;
  esac
  report_accepted "${REPORT_RAN:-}"
  if [ "$FAILS" -ne 0 ]; then
    printf 'FAILED: %s check(s)\n' "$FAILS"
    exit 1
  fi
  printf 'ALL PASS\n'
  if [ "$mode" = merge ]; then
    printf 'merged #%s as %s\n' "$PR" "$MERGE_COMMIT"
  fi
  exit 0
}

# Run when it is run, not when it is read in (the test reads it in).
if [ "${BASH_SOURCE[0]}" = "$0" ]; then
  main "$@"
fi
