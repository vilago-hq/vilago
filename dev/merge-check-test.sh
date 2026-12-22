#!/usr/bin/env bash
# Tests for merge-check.sh (#2163), run by hand:
#
#   dev/merge-check-test.sh
#
# **Every check is shown failing, then passing.** Each case builds a throwaway
# git repository (a bare "remote", a clone the script works in, and a work
# tree to make the PR in), changes one thing, runs the script, and says which
# checks it printed FAIL for. The FAIL case has to fail that check and nothing
# else, and the PASS case beside it has to end `ALL PASS`, so a check that
# passes everything, or fails everything, is seen.
#
# **No network, no GitHub, no build host.** `gh` is a stub that answers from
# canned JSON in environment variables (FAKE_GH_PR_VIEW, FAKE_GH_PR_VIEW_AFTER,
# FAKE_GH_PR_LIST) and, for a merge, does in the "remote" what GitHub does.
# `docker`, `df` and the helpers deploy keeps (true-main.sh, worktree-busy.sh,
# wt-seed.sh) are stubs too, and "base" is a command that, like base's ssh,
# hands a login shell that is **fish** whatever it is given: it refuses
# anything but `bash -s` and runs what it is sent on stdin, here, with
# FAKE_HOST=base. Nothing outside a temporary folder is read or written.
#
# The script under test can be swapped for a copy (MERGE_CHECK), which is how a
# mutation is shown to turn a case red.
#
# Exit 0 when every case did what it should.
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
SCRIPT=${MERGE_CHECK:-$here/merge-check.sh}

for tool in git jq awk date tar; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "needs $tool" >&2
    exit 2
  fi
done
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
# A world of its own: no user or system git config, a fixed identity.
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.org GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.org
export GIT_TERMINAL_PROMPT=0

passes=0
fails=0
failed=()
ok() {
  passes=$((passes + 1))
  echo "  ok   $1"
}
bad() {
  fails=$((fails + 1))
  failed+=("$1")
  echo "  FAIL $1"
  if [ -n "${2:-}" ]; then
    echo "$2" | sed 's/^/       | /'
  fi
}

# ---- the stubs --------------------------------------------------------------------

S=$T/stubs
mkdir -p "$S/watch"

cat >"$S/gh" <<'STUB'
#!/usr/bin/env bash
# A gh that answers from canned JSON in the environment.
echo "gh $*" >>"$FAKE_STATE/gh.log"
case "${1:-} ${2:-}" in
"pr view")
  if [ "${FAKE_GH_VIEW_FAILS:-}" = 1 ]; then echo "HTTP 502" >&2; exit 1; fi
  if [ -e "$FAKE_STATE/merged" ]; then
    printf '%s' "${FAKE_GH_PR_VIEW_AFTER//@MERGE@/$(cat "$FAKE_STATE/merge")}"
  else
    printf '%s' "$FAKE_GH_PR_VIEW"
  fi
  ;;
"pr list")
  branch=""
  while [ $# -gt 0 ]; do
    if [ "$1" = --head ]; then branch=$2; fi
    shift
  done
  if [ "${FAKE_GH_LIST_FAILS:-}" = 1 ]; then echo "HTTP 502" >&2; exit 1; fi
  jq -c --arg b "$branch" '.[$b] // []' <<<"${FAKE_GH_PR_LIST:-{\}}"
  ;;
"pr ready")
  exit "${FAKE_GH_READY_RC:-0}"
  ;;
"pr merge")
  if [ "${FAKE_GH_MERGE_RC:-0}" != 0 ]; then echo "merge refused" >&2; exit "$FAKE_GH_MERGE_RC"; fi
  pr=$3
  match=""
  while [ $# -gt 0 ]; do
    if [ "$1" = --match-head-commit ]; then match=$2; fi
    shift
  done
  head=$(git -C "$FAKE_REMOTE" rev-parse "refs/pull/$pr/head")
  if [ "$match" != "$head" ]; then echo "head moved" >&2; exit 1; fi
  main=$(git -C "$FAKE_REMOTE" rev-parse refs/heads/main)
  tree=$(git -C "$FAKE_REMOTE" merge-tree --write-tree "$main" "$head")
  if [ "${FAKE_GH_MERGE_MODE:-}" = other-tree ]; then tree=4b825dc642cb6eb9a060e54bf8d69288fbee4904; fi
  m=$(git -C "$FAKE_REMOTE" commit-tree "$tree" -p "$main" -p "$head" -m "Merge pull request #$pr")
  if [ "${FAKE_GH_MERGE_MODE:-}" = main-moves ]; then
    m2=$(git -C "$FAKE_REMOTE" commit-tree "$tree" -p "$m" -m "somebody else pushed")
    git -C "$FAKE_REMOTE" update-ref refs/heads/main "$m2"
  else
    git -C "$FAKE_REMOTE" update-ref refs/heads/main "$m"
  fi
  echo "$m" >"$FAKE_STATE/merge"
  touch "$FAKE_STATE/merged"
  ;;
*)
  echo "the fake gh does not know: $*" >&2
  exit 3
  ;;
esac
STUB

cat >"$S/docker" <<'STUB'
#!/usr/bin/env bash
# A docker with one container per host: FAKE_HOST is build or base.
host=${FAKE_HOST:-build}
case "$1" in
buildx)
  [[ "$*" == "buildx build "* && " $* " == *" --target licenses "* && " $* " == *" -f deploy/Containerfile "* && "${!#}" == - ]] || exit 3
  tar -xOf - Cargo.lock deploy/about.toml >"$FAKE_STATE/inputs" || exit 4
  if grep -qx 'unlisted' "$FAKE_STATE/inputs"; then
    echo 'unlisted dependency' >&2
    exit 1
  fi
  ;;
inspect) var=FAKE_IMAGE_$host; echo "localhost/vilago:${!var}" ;;
logs) cat "$FAKE_STATE/$host.container.log" ;;
*) echo "the fake docker does not know: $*" >&2; exit 3 ;;
esac
STUB

cat >"$S/df" <<'STUB'
#!/usr/bin/env bash
echo "Filesystem 1024-blocks Used Available Capacity Mounted on"
echo "/dev/x 1000 ${FAKE_DF_USE:-40} 1 ${FAKE_DF_USE:-40}% /"
STUB

cat >"$S/base.sh" <<'STUB'
#!/usr/bin/env bash
# "ssh base". Base's login shell is fish, so a command line given as an argument is
# parsed by fish (`if [ ... ]; then` is an error there): the only thing this runs is
# `bash -s`, and what it is sent on stdin is the script.
if [ "${FAKE_BASE_DOWN:-}" = 1 ]; then echo "ssh: connect timed out" >&2; exit 255; fi
echo "$*" >>"$FAKE_STATE/base.argv"
if [ "$*" != "bash -s" ]; then
  echo "fish: Missing end to balance this if statement" >&2
  exit 127
fi
FAKE_HOST=base exec bash -s
STUB

cat >"$S/watch/true-main.sh" <<'STUB'
#!/usr/bin/env bash
# What deploy's true-main.sh does, against the fake remote: fetch main, say what it is.
cd "$1" || exit 3
n=$(cat "$FAKE_STATE/tm_fails" 2>/dev/null || echo 0)
if [ "$n" -gt 0 ]; then echo $((n - 1)) >"$FAKE_STATE/tm_fails"; exit 1; fi
git fetch -q "$MC_REMOTE" main >/dev/null 2>&1 || exit 1
git rev-parse FETCH_HEAD
STUB

cat >"$S/watch/worktree-busy.sh" <<'STUB'
#!/usr/bin/env bash
if [ "${FAKE_BUSY:-}" = 1 ]; then echo "BUSY: 3 process(es)"; exit 1; fi
echo idle
STUB

cat >"$S/watch/wt-seed.sh" <<'STUB'
#!/usr/bin/env bash
echo "wt-seed $*" >>"$FAKE_STATE/seed.log"
if [ "${FAKE_SEED_REFUSES:-}" = 1 ]; then echo "wt-seed: refused" >&2; exit 1; fi
STUB
chmod +x "$S"/gh "$S"/docker "$S"/df "$S"/base.sh "$S"/watch/*

# ---- the world: a remote, a clone, a work tree, deploy's folders --------------------

N=0
PR=7
W="" REMOTE="" WORK="" CLONE="" MAIN0="" HEAD="" TREE_GATED="" GC=""

put() { # put <path under the work tree>: its contents on stdin
  mkdir -p "$(dirname "$WORK/$1")"
  cat >"$WORK/$1"
}

seed() {
  echo 'locked' | put Cargo.lock
  echo 'accepted' | put deploy/about.toml
  # The statics' list: sixty entries, one on three lines the way rustfmt writes a long one.
  {
    echo '//! the fixture'
    echo 'const KEPT: &[(&str, &str, &str)] = &['
    echo '    // ---- a comment with ( parens ) and "quotes"'
    local i
    for i in $(seq 1 60); do
      echo "    (\"vilago-core/src/f$i.rs\", \"S$i\", \"a reason ($i)\"),"
    done
    echo '    ("vilago-core/src/a.rs", "OLD", "an old one"),'
    printf '    (\n        "vilago-core/src/multi.rs",\n        "multi::M",\n        "rustfmt put this one on three lines",\n    ),\n'
    echo '];'
    echo
    echo 'const REGISTRY: (&str, &str) = ("vilago-core/src/install.rs", "registry::R");'
  } | put crates/vilago/src/statics_tests.rs
  put crates/vilago-core/src/a.rs <<'EOF'
use std::sync::Mutex;

static OLD: Mutex<u8> = Mutex::new(0);

pub fn f() -> u8 {
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_works() {
        assert_eq!(f(), 1);
    }
}
EOF
  put crates/vilago-core/src/doc.txt <<'EOF'
nothing here yet
EOF
  # The seat card's facts, as agentcard.rs builds them.
  put crates/vilago/src/agentcard.rs <<'EOF'
pub(crate) fn facts_for(home: &Path) -> Result<serde_json::Value> {
    let providers: Vec<serde_json::Value> = things
        .map(|c| {
            serde_json::json!({
                "name": c.name,
                "kind": c.kind,
            })
        })
        .collect();
    Ok(serde_json::json!({
        "v": 1, "kind": "agentconfig.facts", "live": true,
        "start": start.map(|a| a.0.clone()),
        "agents": agents, "providers": providers,
        // **Where the New agent flow starts** (#996).
        "default_provider": crate::provision::default_for(&choices),
        "connections": connections_of(home, human),
        "ponto_catalog": crate::ponto_setup::catalog_facts(home, human),
        "pebble": crate::pebble::setup::facts(home, &st.registry, human),
        "prefs": prefs_store(home).load().get(&human.0),
        "colors": colors,
        "taken": crate::badge::taken_slots(home, &st.registry),
    }))
}

pub(crate) async fn seat_facts(home: &Path, seat: &InstanceKey) -> Result<serde_json::Value> {
    let mut f = facts_for(home, cfg, st, &seat.human, None)?;
    f["seat"] = serde_json::json!(seat.agent.0);
    f["tools"] = crate::tools_facts::facts(home).await;
    f["jobs"] =
        serde_json::json!(crate::jobs::jobs_facts(home, ctx, st, seat, now).await);
    if f["village"] == serde_json::Value::Null {
        f["village"] = serde_json::json!(crate::village::village_facts(st));
    }
    f["operator"] = serde_json::json!(st.registry.is_operator(&seat.human));
    Ok(f)
}
EOF
  local keys='"v":1,"kind":"agentconfig.facts","live":true,"start":null,"seat":"j1","agents":[],"providers":[{"name":"x"}],"default_provider":"cc","connections":[],"ponto_catalog":{},"pebble":{},"prefs":{},"colors":{},"taken":[],"tools":{},"jobs":[],"village":{},"operator":true'
  put docs/agent-config-wire-format.md <<EOF
# Wire format

\`\`\`json example=facts
{"v":1,"kind":"agentconfig.facts"}
\`\`\`

\`\`\`json example=facts_seat
{$keys}
\`\`\`
EOF
  # The Vilago card.
  put crates/vilago-board/src/lib.rs <<'EOF'
pub const VERSION: &str = "0.02";

#[cfg(test)]
mod tests {
    const SHIPPED: &[(&str, &str)] = &[
        (
            "0.01",
            "c87c006d6a72ae7eb44561afd9af6db28173f2d88a8a873573fcc8192ebd49e9",
        ),
        // **Back to five tabs** (#2158).
        (
            "0.02",
            "72177c5a1eceb7be532cbf9f4283d66489cf1ea6c7256508967d046f8240b073",
        ),
    ];
}
EOF
  echo 'name = "Vilago v0.02"' | put crates/vilago-board/app/manifest.toml
  printf '<html>\n<head>\n<title>Vilago v0.02</title>\n</head>\n<body>one</body>\n</html>\n' | put crates/vilago-board/app/index.html
}

new_world() {
  N=$((N + 1))
  W=$T/w$N
  REMOTE=$W/remote.git
  WORK=$W/work
  CLONE=$W/clone
  mkdir -p "$W/watch/logs" "$W/base-watch" "$W/wt" "$W/logs-build" "$W/logs-base" "$W/state"
  cp "$S"/watch/*.sh "$W/watch/"
  : >"$W/watch/gated-trees"
  git init -q --bare -b main "$REMOTE"
  git init -q -b main "$WORK"
  seed
  git -C "$WORK" add -A
  # A date of its own, so the after-window cases know where main stood and when.
  GIT_AUTHOR_DATE='2026-12-01T00:00:00Z' GIT_COMMITTER_DATE='2026-12-01T00:00:00Z' git -C "$WORK" commit -q -m seed
  git -C "$WORK" push -q "$REMOTE" main
  git clone -q "$REMOTE" "$CLONE"
  MAIN0=$(git -C "$WORK" rev-parse HEAD)
  HEAD=""
  # What a clean world looks like to the script and the stubs.
  export FAKE_STATE=$W/state FAKE_REMOTE=$REMOTE
  export FAKE_IMAGE_build=${MAIN0:0:7} FAKE_IMAGE_base=${MAIN0:0:7}
  unset FAKE_GH_VIEW_FAILS FAKE_GH_LIST_FAILS FAKE_GH_READY_RC FAKE_GH_MERGE_RC FAKE_GH_MERGE_MODE \
    FAKE_BUSY FAKE_SEED_REFUSES FAKE_BASE_DOWN FAKE_DF_USE FAKE_GH_PR_LIST MC_ACCEPT MC_PRIVATE_DENY MC_NOW MC_WINDOW_TZ
  : >"$W/state/build.container.log"
  : >"$W/state/base.container.log"
  : >"$W/state/gh.log"
  touch "$W/watch/logs/build-auto-${MAIN0:0:7}.log"
}

# A PR from main: edit the work tree, then finish_pr.
start_pr() {
  git -C "$WORK" checkout -q -B "pr$PR" main
}
finish_pr() {
  git -C "$WORK" add -A
  git -C "$WORK" commit -q -m "pr $PR"
  HEAD=$(git -C "$WORK" rev-parse HEAD)
  git -C "$WORK" push -q "$REMOTE" "HEAD:refs/pull/$PR/head"
  git -C "$WORK" checkout -q main
  set_pr "$HEAD"
}
# Canned gh answers for the PR; $2 is a jq filter that changes the open answer.
set_pr() {
  FAKE_GH_PR_VIEW=$(jq -nc --arg h "$1" '{baseRefName: "main", headRefOid: $h, isDraft: false, state: "OPEN",
    closingIssuesReferences: [],
    comments: [{author: {login: "deploy"}, createdAt: "2026-12-05T16:48:24Z",
      body: ("**Gating now (deploy), at " + $h[0:8] + ". Please do not push to this branch.** Reviewed: approve.")}]}' |
    jq -c "${2:-.}")
  FAKE_GH_PR_VIEW_AFTER='{"state":"MERGED","mergeCommit":{"oid":"@MERGE@"}}'
  export FAKE_GH_PR_VIEW FAKE_GH_PR_VIEW_AFTER
}
# Main moves: a commit pushed to the remote's main from the work tree.
main_moves() { # main_moves <file> <text>
  git -C "$WORK" checkout -q main
  echo "$2" >>"$WORK/$1"
  git -C "$WORK" add -A
  git -C "$WORK" commit -q -m "main moves"
  git -C "$WORK" push -q "$REMOTE" main
}

OUT="" RC=0
run() {
  OUT=$(
    cd "$W" || exit 99
    PATH="$S:$PATH" MC_REPO=owner/repo MC_GIT_DIR=$CLONE MC_WATCH=$W/watch MC_WT_DIR=$W/wt MC_REMOTE=$REMOTE \
      MC_BASE="$S/base.sh" MC_BASE_WATCH=$W/base-watch MC_LOGS_DIR=$W/logs-build MC_BASE_LOGS_DIR=$W/logs-base \
      MC_RETRY_SLEEP=0 timeout 120 "$SCRIPT" "$@" 2>&1
  )
  RC=$?
}
# The checks that printed FAIL, space-separated, not counting a check that says
# it was "not checked": that is only a check that needed what another one did
# not make.
failed_checks() {
  grep -v '^FAIL [^:]*: not checked:' <<<"$OUT" | sed -n 's/^FAIL \([^:]*\):.*/\1/p' | tr '\n' ' ' | sed 's/ $//'
}

# expect_fail <label> <check> [<text the FAIL line has>]: that check, and only
# that one, printed FAIL, and the run did not end ALL PASS.
expect_fail() {
  local label=$1 check=$2 text=${3:-} got
  got=$(failed_checks)
  if [ "$RC" -ne 1 ]; then
    bad "$label: exit status $RC, not 1" "$OUT"
  elif [ "$got" != "$check" ]; then
    bad "$label: FAIL for '$got', not '$check'" "$OUT"
  elif [ -n "$text" ] && ! grep -q "^FAIL $check: .*$text" <<<"$OUT"; then
    bad "$label: the FAIL line does not say '$text'" "$OUT"
  elif grep -qx 'ALL PASS' <<<"$OUT"; then
    bad "$label: ALL PASS after a FAIL" "$OUT"
  else
    ok "FAIL $check: $label"
  fi
}
# expect_pass <label> <check>...: the run ended ALL PASS, and each check printed PASS.
expect_pass() {
  local label=$1 check
  shift
  if [ "$RC" -ne 0 ]; then
    bad "$label: exit status $RC, not 0" "$OUT"
    return
  fi
  if [ "$(tail -n 1 <<<"$OUT")" != 'ALL PASS' ] && ! grep -qx 'ALL PASS' <<<"$OUT"; then
    bad "$label: no ALL PASS" "$OUT"
    return
  fi
  for check in "$@"; do
    if ! grep -q "^PASS $check\b" <<<"$OUT"; then
      bad "$label: no PASS $check" "$OUT"
      return
    fi
  done
  ok "PASS $*: $label"
}
# assert <label> <condition command...>: a side effect the run should have had.
assert() {
  local label=$1
  shift
  if "$@"; then ok "$label"; else bad "$label" "$OUT"; fi
}
gh_was_called() { grep -q "$1" "$FAKE_STATE/gh.log"; }
gh_was_not_called() { ! grep -q "$1" "$FAKE_STATE/gh.log"; }

# ---- review ----------------------------------------------------------------------

echo "usage and setup (exit 2, nothing checked)"
new_world
OUT=$("$SCRIPT" 2>&1)
RC=$?
assert "no mode: usage, exit 2" test "$RC" -eq 2
OUT=$(MC_REPO=o/r MC_GIT_DIR=$CLONE MC_WATCH=$W/watch "$SCRIPT" review 7 abc 2>&1)
RC=$?
assert "a short head is refused, exit 2" test "$RC" -eq 2
OUT=$(MC_GIT_DIR=$CLONE MC_WATCH=$W/watch "$SCRIPT" review 7 "$MAIN0" 2>&1)
RC=$?
assert "no MC_REPO: FAIL setup, exit 2" test "$RC" -eq 2

echo "1. base-and-head"
new_world; start_pr; echo "a line" >>"$WORK/crates/vilago-core/src/doc.txt"; finish_pr
set_pr "$HEAD" '.baseRefName = "develop"'
run review $PR "$HEAD"
expect_fail "the PR is based on develop" base-and-head "develop"
set_pr "$HEAD" '.headRefOid = "'"$MAIN0"'"'
run review $PR "$HEAD"
expect_fail "the PR's head is not the one reviewed" base-and-head "not the"
set_pr "$HEAD" '.state = "MERGED"'
run review $PR "$HEAD"
expect_fail "the PR is already merged" base-and-head "MERGED"
FAKE_GH_VIEW_FAILS=1 run review $PR "$HEAD"
expect_fail "gh cannot read the PR" base-and-head "could not read"
set_pr "$HEAD"
run review $PR "$HEAD"
expect_pass "base is main, head is the one named" base-and-head head-fetched

echo "2. head-fetched, merges-cleanly"
new_world; start_pr; echo "a line" >>"$WORK/crates/vilago-core/src/doc.txt"; finish_pr
git -C "$REMOTE" update-ref -d "refs/pull/$PR/head"
run review $PR "$HEAD"
expect_fail "the PR's head is not on the remote" head-fetched "could not fetch"
assert "and merges-cleanly says it was not checked, rather than passing" grep -q '^FAIL merges-cleanly: not checked' <<<"$OUT"
git -C "$WORK" push -q "$REMOTE" "$HEAD:refs/pull/$PR/head"
run review $PR "$HEAD"
expect_pass "the head is fetched" head-fetched
new_world; start_pr; echo "mine" >"$WORK/crates/vilago-core/src/doc.txt"; finish_pr
main_moves crates/vilago-core/src/doc.txt "theirs"
run review $PR "$HEAD"
expect_fail "main changed the same file" merges-cleanly "conflicts with main [0-9a-f]*: crates/vilago-core/src/doc.txt"
new_world; start_pr; echo "mine" >"$WORK/crates/vilago-core/src/new.txt"; finish_pr
main_moves crates/vilago-core/src/doc.txt "theirs"
run review $PR "$HEAD"
expect_pass "main moved elsewhere, it still merges, and the tree is printed" merges-cleanly
assert "the tree is on the PASS line" grep -qE '^PASS merges-cleanly: main [0-9a-f]{12}, tree [0-9a-f]{40}$' <<<"$OUT"

echo "3. statics-kept"
new_world; start_pr; echo 'static NEWONE: u8 = 0;' >>"$WORK/crates/vilago-core/src/a.rs"; finish_pr
run review $PR "$HEAD"
expect_fail "a new static is not on KEPT" statics-kept "vilago-core/src/a.rs NEWONE"
new_world; start_pr
printf 'thread_local! {\n    static SWITCH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };\n}\n' >>"$WORK/crates/vilago-core/src/a.rs"; finish_pr
run review $PR "$HEAD"
expect_fail "a new thread_local! is not on KEPT" statics-kept "SWITCH"
new_world; start_pr
printf 'fn f2() {\n    static INSIDE: u8 = 0;\n}\ntokio::task_local! {\n    pub(crate) static DEADLINE: u64;\n}\n' >>"$WORK/crates/vilago-core/src/a.rs"; finish_pr
run review $PR "$HEAD"
expect_fail "a function's static and a task_local! are not on KEPT" statics-kept "f2::INSIDE"
grep -q 'DEADLINE' <<<"$OUT" && ok "  (and the task_local! is named too)" || bad "the task_local! DEADLINE is not named" "$OUT"
new_world; start_pr
printf 'static TWICE: u8 = 0;\nstatic TWICE: u8 = 1;\n' >"$WORK/crates/vilago-core/src/b.rs"
sed -i 's|^    ("vilago-core/src/a.rs", "OLD", "an old one"),|&\n    ("vilago-core/src/b.rs", "TWICE", "one entry for two"),|' "$WORK/crates/vilago/src/statics_tests.rs"
finish_pr
run review $PR "$HEAD"
expect_fail "two statics of one name, one KEPT entry" statics-kept "vilago-core/src/b.rs TWICE"
new_world; start_pr
echo 'static NEWONE: u8 = 0;' >>"$WORK/crates/vilago-core/src/a.rs"
sed -i 's|^    ("vilago-core/src/a.rs", "OLD", "an old one"),|&\n    ("vilago-core/src/a.rs", "NEWONE", "a new one, kept"),|' "$WORK/crates/vilago/src/statics_tests.rs"
finish_pr
run review $PR "$HEAD"
expect_pass "the new static is on KEPT" statics-kept
new_world; start_pr
printf 'static TWICE: u8 = 0;\nstatic TWICE: u8 = 1;\n' >"$WORK/crates/vilago-core/src/b.rs"
sed -i 's|^    ("vilago-core/src/a.rs", "OLD", "an old one"),|&\n    ("vilago-core/src/b.rs", "TWICE", "one"),\n    ("vilago-core/src/b.rs", "TWICE", "two"),|' "$WORK/crates/vilago/src/statics_tests.rs"
finish_pr
run review $PR "$HEAD"
expect_pass "two statics of one name, two KEPT entries" statics-kept
new_world; start_pr
printf '#[cfg(test)]\nstatic STAND_IN: u8 = 0;\n\n#[cfg(test)]\nmod more {\n    static IN_TESTS: u8 = 0;\n}\n\n#[cfg(any(test, feature = "test-support"))]\nthread_local! {\n    pub static FAKE: u8 = 0;\n}\n' >>"$WORK/crates/vilago-core/src/a.rs"
printf 'static IN_A_TEST_FILE: u8 = 0;\n' >"$WORK/crates/vilago-core/src/a_tests.rs"
printf '#[cfg(test)]\nmod only_tests;\n' >"$WORK/crates/vilago-core/src/lib.rs"
printf 'static IN_A_TEST_MODULE: u8 = 0;\n' >"$WORK/crates/vilago-core/src/only_tests.rs"
finish_pr
run review $PR "$HEAD"
expect_pass "statics in test code: #[cfg(test)] items, a *_tests.rs file and a test-only module" statics-kept
new_world; start_pr
head -n 30 "$WORK/crates/vilago/src/statics_tests.rs" >"$W/k"
printf '];\n' >>"$W/k"
cp "$W/k" "$WORK/crates/vilago/src/statics_tests.rs"
finish_pr
run review $PR "$HEAD"
expect_fail "KEPT has too few entries to be the real one: the check says it is blind, it does not pass" statics-kept "blind"
# A deleted file can't add a static (#2306): the diff lists it, the merged tree no longer has it.
new_world; start_pr
rm "$WORK/crates/vilago-core/src/a.rs"
finish_pr
run review $PR "$HEAD"
expect_pass "a PR that only deletes a Rust file under crates/*/src/" base-and-head merges-cleanly statics-kept seat-facts-pinned card-version closes-no-issues nothing-private
new_world; start_pr
rm "$WORK/crates/vilago-core/src/a.rs"
echo 'static UNLISTED: u8 = 0;' >"$WORK/crates/vilago-core/src/b.rs"
finish_pr
run review $PR "$HEAD"
expect_fail "a PR that deletes one Rust file and adds an unlisted static in another" statics-kept "vilago-core/src/b.rs UNLISTED"
assert "and does not say it could not read the deleted file" bash -c '! grep -q "could not read" <<<"$1"' _ "$OUT"
new_world; start_pr
rm "$WORK/crates/vilago-core/src/a.rs"
echo 'static LISTED: u8 = 0;' >"$WORK/crates/vilago-core/src/b.rs"
sed -i 's|^    ("vilago-core/src/a.rs", "OLD", "an old one"),|    ("vilago-core/src/b.rs", "LISTED", "a new one, kept"),|' "$WORK/crates/vilago/src/statics_tests.rs"
finish_pr
run review $PR "$HEAD"
expect_pass "a PR that deletes one Rust file and adds a listed static in another" statics-kept

echo "4. seat-facts-pinned"
new_world; start_pr
sed -i 's|^        "taken": .*|&\n        "brand_new": crate::x::facts(home),|' "$WORK/crates/vilago/src/agentcard.rs"; finish_pr
run review $PR "$HEAD"
expect_fail "a new key in facts_for is not in the facts_seat example" seat-facts-pinned "brand_new"
new_world; start_pr
sed -i 's|^    f\["operator"\] = .*|&\n    f["watching"] = serde_json::json!(x);|' "$WORK/crates/vilago/src/agentcard.rs"; finish_pr
run review $PR "$HEAD"
expect_fail "a new f[\"key\"] in seat_facts is not in the example" seat-facts-pinned "watching"
new_world; start_pr
sed -i 's|^    f\["operator"\] = .*|&\n    f["signing"] =\n        crate::signing::facts(home);|' "$WORK/crates/vilago/src/agentcard.rs"; finish_pr
run review $PR "$HEAD"
expect_fail "a new key assigned across two lines is read too" seat-facts-pinned "signing"
new_world; start_pr
sed -i 's|^        "taken": .*|&\n        "brand_new": crate::x::facts(home),|' "$WORK/crates/vilago/src/agentcard.rs"
sed -i 's|"operator":true|"operator":true,"brand_new":1|' "$WORK/docs/agent-config-wire-format.md"; finish_pr
run review $PR "$HEAD"
expect_pass "the new key is in the example, so in the pinned set" seat-facts-pinned
new_world; start_pr
sed -i 's|^                "kind": c.kind,|&\n                "nested_only": 1,|' "$WORK/crates/vilago/src/agentcard.rs"; finish_pr
run review $PR "$HEAD"
expect_pass "a key inside a provider's entry is not a top-level fact" seat-facts-pinned
new_world; start_pr
printf 'pub(crate) fn facts_for() {}\n' >"$WORK/crates/vilago/src/agentcard.rs"; finish_pr
run review $PR "$HEAD"
expect_pass "the PR cannot make the check blind about its own change: main's keys are what is read first" seat-facts-pinned

echo "5. card-version"
# A PR that changes the card; $1 is what it does to VERSION: nothing, or the new version
# with the manifest, <title> and SHIPPED each brought along (a word list: manifest title shipped).
card_pr() { # card_pr <version> [manifest] [title] [shipped]
  local v=$1 x
  new_world
  start_pr
  sed -i 's|one|two|' "$WORK/crates/vilago-board/app/index.html"
  sed -i "s|VERSION: &str = \"0.02\"|VERSION: \&str = \"$v\"|" "$WORK/crates/vilago-board/src/lib.rs"
  for x in "${@:2}"; do
    case $x in
      manifest) echo "name = \"Vilago v$v\"" >"$WORK/crates/vilago-board/app/manifest.toml" ;;
      title) sed -i "s|<title>Vilago v0.02|<title>Vilago v$v|" "$WORK/crates/vilago-board/app/index.html" ;;
      shipped) sed -i "s|^    \];|        (\n            \"$v\",\n            \"0000000000000000000000000000000000000000000000000000000000000000\",\n        ),\n    ];|" "$WORK/crates/vilago-board/src/lib.rs" ;;
    esac
  done
  finish_pr
}
card_pr 0.02
run review $PR "$HEAD"
expect_fail "the page changed, VERSION did not" card-version "not above main's 0.02"
new_world; start_pr
printf '<!-- a note -->\n// a comment line\n' >>"$WORK/crates/vilago-board/app/index.html"
sed -i 's|^<body>one|  /* another comment */\n<body>one|' "$WORK/crates/vilago-board/app/index.html"
finish_pr
run review $PR "$HEAD"
expect_pass "only whole-line comments changed in the card, which the shipped page drops: no new version" card-version
assert "and it says why" grep -q 'only comments changed' <<<"$OUT"
new_world; start_pr
printf '<!-- a note -->\n<p>new text</p>\n' >>"$WORK/crates/vilago-board/app/index.html"
finish_pr
run review $PR "$HEAD"
expect_fail "a comment and a line of markup changed: it is a change" card-version "not above main's 0.02"
card_pr 0.03
run review $PR "$HEAD"
expect_fail "VERSION is up, the manifest and <title> are not" card-version "manifest.toml's name says '0.02'"
card_pr 0.03 manifest
run review $PR "$HEAD"
expect_fail "the manifest is up, <title> is not" card-version "<title> says '0.02'"
card_pr 0.03 manifest title
run review $PR "$HEAD"
expect_fail "version, manifest and <title> agree, SHIPPED has no entry" card-version "SHIPPED"
card_pr 0.03 manifest title shipped
run review $PR "$HEAD"
expect_pass "version, manifest, <title> and SHIPPED all say 0.03" card-version
# Base runs a commit whose card was at 1.74 (the numbering restarted when Board became Vilago).
git -C "$WORK" checkout -q -B older "$MAIN0"
sed -i 's|VERSION: &str = "0.02"|VERSION: \&str = "1.74"|' "$WORK/crates/vilago-board/src/lib.rs"
git -C "$WORK" commit -q -am "an older card"
OLD=$(git -C "$WORK" rev-parse HEAD)
git -C "$WORK" push -q "$REMOTE" older
git -C "$CLONE" fetch -q "$REMOTE" older
git -C "$WORK" checkout -q main
FAKE_IMAGE_base=${OLD:0:7} run review $PR "$HEAD"
expect_fail "base runs a card at 1.74, the PR says 0.03" card-version "above 1.74"
FAKE_BASE_DOWN=1 run review $PR "$HEAD"
expect_fail "base cannot be reached, so its version is not known" card-version "could not read the image base runs"
FAKE_IMAGE_base=abcdef1 run review $PR "$HEAD"
expect_fail "base's image names a commit this clone does not have" card-version "not a commit"
run review $PR "$HEAD"
expect_pass "base runs main's card, and the PR is above it" card-version
new_world; start_pr; echo "a line" >>"$WORK/crates/vilago-core/src/doc.txt"; finish_pr
FAKE_BASE_DOWN=1 run review $PR "$HEAD"
expect_pass "no card change: base is not asked" card-version

echo "6. closes-no-issues"
new_world; start_pr; echo "a line" >>"$WORK/crates/vilago-core/src/doc.txt"; finish_pr
set_pr "$HEAD" '.closingIssuesReferences = [{"number": 12}, {"number": 40}]'
run review $PR "$HEAD"
expect_fail "the PR would close #12 and #40" closes-no-issues "#12 #40"
set_pr "$HEAD"
run review $PR "$HEAD"
expect_pass "the PR closes nothing" closes-no-issues

echo "7. nothing-private"
priv_pr() { # priv_pr <path> <the line it adds>: the PR, not yet reviewed
  new_world
  start_pr
  mkdir -p "$(dirname "$WORK/$1")"
  printf '%s\n' "$2" >>"$WORK/$1"
  finish_pr
}
priv() { # priv <path> <the line it adds>
  priv_pr "$1" "$2"
  run review $PR "$HEAD"
}
priv crates/vilago-core/src/doc.txt 'the box is at 100.101.102.103 on the tailnet'
expect_fail "a tailnet address, 100.101.102.103" nothing-private "a tailnet address"
priv crates/vilago-core/src/doc.txt 'try 100.64.0.1 or 100.127.255.254'
expect_fail "the edges of 100.64.0.0/10" nothing-private "a tailnet address"
priv crates/vilago-core/src/doc.txt 'built in /home/somebody/src/thing'
expect_fail "a /home/<user> path" nothing-private "a home path"
priv crates/vilago-core/src/doc.txt 'write to somebody@fake-provider.net'
expect_fail "an email outside the example domains" nothing-private "an email address"
priv crates/vilago-core/src/a.rs '// ask somebody@fake-provider.net'
expect_fail "an email in production Rust" nothing-private "an email address"
priv crates/vilago-core/src/doc.txt 'try 100.63.255.255, 100.128.0.1, 1100.64.0.1 and 10.0.0.1, in /home/vilago and /home/you, or ana@example.org, a@b.example, git@github.com, tool@0.45.0, icon@2x.png'
expect_pass "outside 100.64/10, placeholder users and example domains are not private" nothing-private
priv docs/builder-agents.md 'the build host is 100.101.102.103, home /home/somebody'
expect_pass "the manual that is not published names them on purpose" nothing-private
priv crates/vilago-core/tests/fixture.rs 'let who = "somebody@fake-provider.net";'
expect_pass "an email in a tests/ file is a fixture" nothing-private
new_world; start_pr
printf '#[cfg(test)]\nmod more_tests {\n    fn who() -> &str {\n        "somebody@fake-provider.net"\n    }\n}\n' >>"$WORK/crates/vilago-core/src/a.rs"
finish_pr
run review $PR "$HEAD"
expect_pass "an email inside a #[cfg(test)] module is a fixture" nothing-private
new_world; start_pr
printf '#[cfg(test)]\nmod more_tests {\n    const BOX: &str = "100.101.102.103";\n}\n' >>"$WORK/crates/vilago-core/src/a.rs"
finish_pr
run review $PR "$HEAD"
expect_fail "but a tailnet address in a test module is still private" nothing-private "a tailnet address"
MC_PRIVATE_ALLOW='^crates/vilago-core/src/a\.rs$' run review $PR "$HEAD"
expect_pass "MC_PRIVATE_ALLOW lets a named path through" nothing-private

echo "7b. MC_PRIVATE_DENY: a match is always a FAIL, in test code and allowed paths too"
DENY='zebra-host|ana\.k@'
priv crates/vilago-core/src/doc.txt 'deploy it on zebra-host tonight'
expect_pass "without MC_PRIVATE_DENY that line is nothing" nothing-private
priv_pr crates/vilago-core/src/doc.txt 'deploy it on zebra-host tonight'
MC_PRIVATE_DENY=$DENY run review $PR "$HEAD"
expect_fail "a line the diff adds matches the deny regex" nothing-private "MC_PRIVATE_DENY"
n=$(git -C "$WORK" show "$HEAD:crates/vilago-core/src/doc.txt" | wc -l)
assert "it names path:line" grep -q "crates/vilago-core/src/doc.txt:$n" <<<"$OUT"
assert "it does not print what matched, or the regex" test -z "$(grep -iE 'zebra|ana' <<<"$OUT")"
priv_pr crates/vilago-core/src/doc.txt 'deploy it on ZEBRA-Host tonight'
MC_PRIVATE_DENY=$DENY run review $PR "$HEAD"
expect_fail "the match is on the line as written and in lower case" nothing-private "MC_PRIVATE_DENY"
priv_pr docs/builder-agents.md 'the box is called zebra-host'
MC_PRIVATE_DENY=$DENY run review $PR "$HEAD"
expect_fail "a path the allow-list lets through is still checked" nothing-private "MC_PRIVATE_DENY"
priv_pr crates/vilago-core/tests/fixture.rs 'let who = "ana.k@fake-provider.net";'
MC_PRIVATE_DENY=$DENY run review $PR "$HEAD"
expect_fail "an email in a tests/ file is a fixture, unless the deny regex says it is not" nothing-private "MC_PRIVATE_DENY"
new_world; start_pr
printf '#[cfg(test)]\nmod more_tests {\n    fn who() -> &str {\n        "ana.k@fake-provider.net"\n    }\n}\n' >>"$WORK/crates/vilago-core/src/a.rs"
finish_pr
MC_PRIVATE_DENY=$DENY run review $PR "$HEAD"
expect_fail "an email inside a #[cfg(test)] module, the same" nothing-private "MC_PRIVATE_DENY"
priv_pr crates/vilago-core/src/doc.txt 'deploy it on zebra-host tonight'
MC_PRIVATE_DENY=$DENY MC_PRIVATE_ALLOW='^crates/vilago-core/src/doc\.txt$' run review $PR "$HEAD"
expect_fail "MC_PRIVATE_ALLOW does not let a deny match through" nothing-private "MC_PRIVATE_DENY"
MC_PRIVATE_DENY=$DENY MC_ACCEPT='nothing-private=a doc that must name the box' run review $PR "$HEAD"
expect_fail "and neither does MC_ACCEPT" nothing-private "MC_PRIVATE_DENY"
assert "nothing was called accepted" test -z "$(grep -E '^ACCEPTED|\(accepted:' <<<"$OUT")"
priv_pr crates/vilago-core/src/doc.txt 'a clean line, 100.63.1.1 and ana@example.org'
MC_PRIVATE_DENY=$DENY run review $PR "$HEAD"
expect_pass "a PR with no match passes with the deny regex set" nothing-private
MC_PRIVATE_DENY='(' run review $PR "$HEAD"
assert "a deny regex that is not a regex is a setup error, exit 2" test "$RC" -eq 2
assert "and it says so" grep -q '^FAIL setup: MC_PRIVATE_DENY' <<<"$OUT"

# An accepted FAIL: a PASS line that says so, named again above ALL PASS.
# A world for each check that may be accepted, with that check failing.
acc_world() {
  case $1 in
    statics-kept)
      new_world; start_pr; echo 'static NEWONE: u8 = 0;' >>"$WORK/crates/vilago-core/src/a.rs"; finish_pr ;;
    seat-facts-pinned)
      new_world; start_pr
      sed -i 's|^        "taken": .*|&\n        "brand_new": crate::x::facts(home),|' "$WORK/crates/vilago/src/agentcard.rs"; finish_pr ;;
    card-version) card_pr 0.02 ;;
    closes-no-issues)
      new_world; start_pr; echo "a line" >>"$WORK/crates/vilago-core/src/doc.txt"; finish_pr
      set_pr "$HEAD" '.closingIssuesReferences = [{"number": 12}]' ;;
    nothing-private) priv_pr crates/vilago-core/src/doc.txt 'the box is at 100.101.102.103 on the tailnet' ;;
  esac
}
# expect_accepted <label> <check> <reason>
expect_accepted() {
  local label=$1 check=$2 reason=$3 a p
  if [ "$RC" -ne 0 ]; then
    bad "$label: exit status $RC, not 0" "$OUT"
  elif ! grep -qxF "PASS $check (accepted: $reason)" <<<"$OUT"; then
    bad "$label: no 'PASS $check (accepted: $reason)' line" "$OUT"
  elif grep -q '^FAIL' <<<"$OUT"; then
    bad "$label: a FAIL line is left" "$OUT"
  else
    a=$(grep -n "^ACCEPTED $check: $reason" <<<"$OUT" | head -n 1 | cut -d: -f1)
    p=$(grep -nx 'ALL PASS' <<<"$OUT" | head -n 1 | cut -d: -f1)
    if [ -z "$a" ] || [ -z "$p" ] || [ "$a" -ge "$p" ]; then
      bad "$label: not named again above ALL PASS (ACCEPTED at '$a', ALL PASS at '$p')" "$OUT"
    else
      ok "PASS $check (accepted): $label"
    fi
  fi
}
echo "7c. MC_ACCEPT: a known false positive, passed in the open"
for c in statics-kept seat-facts-pinned card-version closes-no-issues nothing-private; do
  acc_world "$c"
  run review $PR "$HEAD"
  expect_fail "without the accept, $c fails" "$c"
  MC_ACCEPT="$c=known and reasoned (#2146)" run review $PR "$HEAD"
  expect_accepted "with it, $c is an accepted pass" "$c" "known and reasoned (#2146)"
done
acc_world closes-no-issues
MC_ACCEPT=' closes-no-issues = spaces are trimmed ' run review $PR "$HEAD"
expect_accepted "the name and the reason are trimmed" closes-no-issues "spaces are trimmed"
new_world; start_pr
echo 'static NEWONE: u8 = 0;' >>"$WORK/crates/vilago-core/src/a.rs"
echo 'the box is at 100.101.102.103 on the tailnet' >>"$WORK/crates/vilago-core/src/doc.txt"
finish_pr
MC_ACCEPT='statics-kept=one of two' run review $PR "$HEAD"
expect_fail "an accept covers the check it names and no other" nothing-private
assert "statics-kept is the accepted one" grep -qxF 'PASS statics-kept (accepted: one of two)' <<<"$OUT"
MC_ACCEPT='statics-kept=one of two;nothing-private=two of two' run review $PR "$HEAD"
expect_accepted "two accepts, each named" statics-kept "one of two"
expect_accepted "two accepts, each named" nothing-private "two of two"
assert "the exit status is 0 and the last line is ALL PASS" test "$(tail -n 1 <<<"$OUT")" = 'ALL PASS'
acc_world closes-no-issues
MC_ACCEPT='nothing-private=not needed' run review $PR "$HEAD"
expect_fail "an accept for a check that passes changes nothing about the one that fails" closes-no-issues
assert "and it says the accept was not needed" grep -qx 'NOTE accept for nothing-private was not needed: it passed' <<<"$OUT"

echo "7d. an accept that names anything else is refused, exit 2, nothing run"
acc_world closes-no-issues
for a in 'merges-cleanly=x' 'base-and-head=x' 'head-fetched=x' 'gate-green=x' 'gate-summary=x' 'gate-after-approval=x' \
  'gate-tree-is-current=x' 'merge=x' 'merged=x' 'image-is-main=x' 'no-hold-base=x' 'pr-finished=x' 'disk=x' 'bogus=x' \
  'closes-no-issues=ok;merges-cleanly=x' 'closes-no-issues=ok;closes-no-issues=twice' \
  'closes-no-issues' 'closes-no-issues=' 'closes-no-issues=  ' '=reason' 'statics-kept=a;;card-version'; do
  MC_ACCEPT=$a run review $PR "$HEAD"
  if [ "$RC" -eq 2 ] && grep -q '^FAIL setup: MC_ACCEPT' <<<"$OUT" && ! grep -q '^PASS' <<<"$OUT" && ! grep -q 'ALL PASS' <<<"$OUT"; then
    ok "MC_ACCEPT='$a' is refused, exit 2, before any check"
  else
    bad "MC_ACCEPT='$a' was not refused" "RC=$RC
$OUT"
  fi
done
MC_ACCEPT=$'closes-no-issues=one\ntwo' run review $PR "$HEAD"
assert "a reason with a line break is refused" test "$RC" -eq 2

echo "7e. a check that was not made is not accepted"
new_world; start_pr; echo "mine" >"$WORK/crates/vilago-core/src/doc.txt"; finish_pr
main_moves crates/vilago-core/src/doc.txt "theirs"
MC_ACCEPT='statics-kept=x;card-version=x;nothing-private=x' run review $PR "$HEAD"
expect_fail "main conflicts: that is not accepted" merges-cleanly "conflicts"
assert "statics-kept says it was not checked, not accepted" grep -q '^FAIL statics-kept: not checked' <<<"$OUT"
assert "and nothing is called accepted" test -z "$(grep -E '^ACCEPTED|\(accepted:' <<<"$OUT")"

echo "review, all together"
new_world; start_pr; echo "a line" >>"$WORK/crates/vilago-core/src/doc.txt"; finish_pr
run review $PR "$HEAD"
expect_pass "a clean PR" base-and-head head-fetched merges-cleanly statics-kept seat-facts-pinned card-version closes-no-issues nothing-private
assert "review does not merge or call gh pr merge" gh_was_not_called 'pr merge'
assert "review prints no ALL PASS before its checks, and nothing after it" test "$(tail -n 1 <<<"$OUT")" = 'ALL PASS'

# ---- merge ------------------------------------------------------------------------

# A gate log for the PR: gate_log <file> [tree] [parent main] [head in log] [gate in-line sha] [stamp]
GATE_STAMP='2026-12-05 08:48:17 PST'
gate_log() {
  local out=$1
  git -C "$CLONE" fetch -q "$REMOTE" "+refs/pull/$PR/head:refs/remotes/origin/pr$PR"
  git -C "$CLONE" fetch -q "$REMOTE" main
  local main tree gc
  main=$(git -C "$CLONE" rev-parse FETCH_HEAD)
  tree=$(git -C "$CLONE" merge-tree --write-tree "$main" "$HEAD")
  gc=$(git -C "$CLONE" commit-tree "$tree" -p "$main" -p "$HEAD" -m "gate #$PR")
  TREE_GATED=$tree
  GC=$gc
  {
    echo "start=$GATE_STAMP main=${3:-$main} head=${4:-$HEAD} tree=${2:-$tree} gatecommit=$gc"
    echo "=== gate in /somewhere/wt/deploy-$PR @ ${5:-${gc:0:8}} (bookworm) ==="
    echo "   Compiling foo v0.1.0"
    echo "        PASS [   0.012s] vilago a_panicked_task_is_reported"
    echo "        PASS [   0.012s] vilago a_failed_login_is_refused"
    echo "     Summary [ 241.653s] 6813 tests run: 6813 passed (2 slow), 76 skipped"
    echo "=== vilago-browser has no test-pages feature: steps 15 and 16 skipped ==="
    echo "=== GATE GREEN ==="
    echo "end=2026-12-05 08:58:48 PST main=$main head=$HEAD tree=$tree gatecommit=$gc"
    echo "gate_rc=0 load=7.73 11.48 8.82"
  } >"$out"
}
merge_world() { # a clean PR, ready to merge
  new_world
  start_pr
  echo "a line" >>"$WORK/crates/vilago-core/src/doc.txt"
  finish_pr
  gate_log "$W/gate.log"
}

echo "8. licences on the merged tree"
new_world; start_pr; echo 'on the branch' >>"$WORK/Cargo.lock"; finish_pr
main_moves deploy/about.toml 'on main'
run review $PR "$HEAD"
expect_pass "the image's licence stage succeeds" licences
assert "checked the PR's lockfile" grep -qx 'on the branch' "$W/state/inputs"
assert "with the policy from the newer main" grep -qx 'on main' "$W/state/inputs"
new_world; start_pr; echo 'unlisted' >>"$WORK/Cargo.lock"; finish_pr
run review $PR "$HEAD"
expect_fail "an unlisted licence blocks review" licences
gate_log "$W/gate.log"
run merge $PR "$HEAD" "$W/gate.log"
expect_fail "an unlisted licence still blocks a green gate" licences
assert "no gh pr merge on a licence failure" gh_was_not_called 'pr merge'

echo "7d. (merge) an accept for a gate check is refused"
merge_world
set_pr "$HEAD" '.closingIssuesReferences = [{"number": 12}]'
MC_ACCEPT='gate-green=the log is odd' run merge $PR "$HEAD" "$W/gate.log"
assert "merge refuses an accept for a gate check, and does not merge" test "$RC" -eq 2
assert "no gh pr merge" gh_was_not_called 'pr merge'

echo "7f. merge uses the accept"
merge_world
set_pr "$HEAD" '.closingIssuesReferences = [{"number": 12}]'
run merge $PR "$HEAD" "$W/gate.log"
expect_fail "merge: the PR closes #12" closes-no-issues
assert "nothing was merged" gh_was_not_called 'pr merge'
MC_ACCEPT='closes-no-issues=#12 is closed by hand after the merge' run merge $PR "$HEAD" "$W/gate.log"
expect_accepted "merge goes on past the accepted check" closes-no-issues "#12 is closed by hand after the merge"
assert "gh pr merge was run" gh_was_called "pr merge $PR"
assert "the last line still names the merge commit" grep -qE "^merged #$PR as [0-9a-f]{40}\$" <<<"$(tail -n 1 <<<"$OUT")"
assert "the ACCEPTED line is above ALL PASS, and ALL PASS above merged" test "$(grep -n '^ACCEPTED\|^ALL PASS\|^merged #' <<<"$OUT" | cut -d: -f2 | cut -d' ' -f1 | tr '\n' ' ')" = 'ACCEPTED ALL merged '

echo "9. the gate's log"
merge_world
grep -v '^=== GATE GREEN ===$' "$W/gate.log" >"$W/g2.log"
run merge $PR "$HEAD" "$W/g2.log"
expect_fail "no GATE GREEN line" gate-green
assert "and nothing was merged" gh_was_not_called 'pr merge'
merge_world
sed -i 's|^ *Summary .*|     Summary [ 241.653s] 6813 tests run: 6812 passed, 1 failed, 76 skipped|' "$W/gate.log"
run merge $PR "$HEAD" "$W/gate.log"
expect_fail "a Summary line with a failure" gate-summary
merge_world
grep -v 'Summary' "$W/gate.log" >"$W/g2.log"
run merge $PR "$HEAD" "$W/g2.log"
expect_fail "no Summary line" gate-summary
merge_world
sed -i 's|^   Compiling foo.*|thread main panicked at src/x.rs:1|' "$W/gate.log"
run merge $PR "$HEAD" "$W/gate.log"
expect_fail "a line that says panicked" gate-no-failures "line 3"
merge_world
sed -i 's|^   Compiling foo.*|        FAIL [   0.5s] vilago a_test|' "$W/gate.log"
run merge $PR "$HEAD" "$W/gate.log"
expect_fail "a FAIL line" gate-no-failures
merge_world
run merge $PR "$HEAD" "$W/gate.log"
expect_pass "a green log; test names that say panicked and failed are not failures" gate-green gate-summary gate-no-failures
merge_world
run merge $PR "$HEAD" "$W/no-such.log"
expect_fail "no log at all" gate-log

echo "9. the gate commit"
merge_world
gate_log "$W/gate.log" 0000000000000000000000000000000000000000
run merge $PR "$HEAD" "$W/gate.log"
RC_SAVE=$RC
if [ "$RC_SAVE" -eq 1 ] && grep -q '^FAIL gate-commit: .*not the tree the log names' <<<"$OUT"; then
  ok "FAIL gate-commit: the log names a tree the gate commit does not have"
else
  bad "gate-commit: the wrong tree" "$OUT"
fi
merge_world
gate_log "$W/gate.log" "" "$MAIN0" "" ""
other=$(git -C "$CLONE" commit-tree "$TREE_GATED" -p "$HEAD" -p "$MAIN0" -m swapped)
sed -i "s|gatecommit=[0-9a-f]*|gatecommit=$other|" "$W/gate.log"
run merge $PR "$HEAD" "$W/gate.log"
if grep -q '^FAIL gate-commit: .*parents' <<<"$OUT"; then
  ok "FAIL gate-commit: the gate commit's parents are not main and head"
else
  bad "gate-commit: parents" "$OUT"
fi
merge_world
gate_log "$W/gate.log" "" "" "$MAIN0"
run merge $PR "$HEAD" "$W/gate.log"
expect_fail "the log gated another head" gate-commit "gated ${MAIN0:0:12}"
merge_world
gate_log "$W/gate.log" "" "" "" "deadbeef"
run merge $PR "$HEAD" "$W/gate.log"
expect_fail "the '=== gate in ... @ <sha>' line names another commit" gate-commit "deadbeef"
merge_world
gate_log "$W/gate.log" "" "" "" ""
sed -i "s|gatecommit=[0-9a-f]*|gatecommit=1111111111111111111111111111111111111111|" "$W/gate.log"
run merge $PR "$HEAD" "$W/gate.log"
expect_fail "the gate commit is not in the clone" gate-commit "not in this clone"
merge_world
run merge $PR "$HEAD" "$W/gate.log"
expect_pass "a gate commit with the gated tree and main and head as parents" gate-commit

echo "9. the gate started after its approval"
merge_world
GATE_STAMP='2026-12-05 08:20:00 PST' gate_log "$W/gate.log"
GATE_STAMP='2026-12-05 08:20:00 PST'
gate_log "$W/gate.log"
GATE_STAMP='2026-12-05 08:48:17 PST'
run merge $PR "$HEAD" "$W/gate.log"
expect_fail "the gate started 28 minutes before the approval" gate-after-approval "before the approval"
merge_world
set_pr "$HEAD" '.comments = [{"author":{"login":"deploy"},"createdAt":"2026-12-05T16:00:00Z","body":"READY"}]'
run merge $PR "$HEAD" "$W/gate.log"
expect_fail "no comment approves this head" gate-after-approval "no comment"
merge_world
set_pr "$HEAD" '.comments[0].body = "Reviewed: approve, at 12345678"'
run merge $PR "$HEAD" "$W/gate.log"
expect_fail "the approval names another head" gate-after-approval "no comment"
merge_world
set_pr "$HEAD" '.comments[0].body = "Reviewed (deploy) at " + .headRefOid[0:8] + ": NOT APPROVED, two fixes"'
run merge $PR "$HEAD" "$W/gate.log"
expect_fail "a comment that says NOT APPROVED is not an approval" gate-after-approval "no comment"
merge_world
set_pr "$HEAD" '.comments[0].body = "Reviewed (deploy) at " + .headRefOid[0:8] + ": APPROVED"'
run merge $PR "$HEAD" "$W/gate.log"
expect_pass "a 'Reviewed (deploy) at <head>: APPROVED' comment is an approval" gate-after-approval
merge_world
run merge $PR "$HEAD" "$W/gate.log"
expect_pass "the gate started 7 s before deploy's 'Gating now' comment, inside the slack" gate-after-approval
# Every comment is posted from one GitHub account, so only deploy's own words are an approval.
approval_is() { # approval_is <label> <check expected: fail|pass> <body jq expression>
  merge_world
  set_pr "$HEAD" ".comments[0].body = $3"
  run merge $PR "$HEAD" "$W/gate.log"
  if [ "$2" = fail ]; then
    expect_fail "$1" gate-after-approval "no comment"
  else
    expect_pass "$1" gate-after-approval
  fi
}
approval_is "a builder's 'waiting for approval at <head>' is not an approval" fail '"waiting for approval at " + .headRefOid[0:8]'
approval_is "a builder saying the head is 'approved by me' is not one" fail '"READY " + .headRefOid[0:8] + ", approved by me, gating now please"'
approval_is "the 'Gating now' words inside a longer comment are not the marker" fail '"as for **Gating now (deploy), at " + .headRefOid[0:8] + ". approve"'
approval_is "a review that asks for changes and says 'approval' is not an approval" fail '"**Review (j2, deploy) at " + .headRefOid[0:8] + ": changes requested.** Will give approval after the fixes."'
approval_is "a review by somebody who is not deploy is not one" fail '"Reviewed (somebody-else) at " + .headRefOid[0:8] + ": approve"'
approval_is "a 'Gating now' by somebody who is not deploy is not one" fail '"**Gating now (somebody-else), at " + .headRefOid[0:8] + ". approve"'
approval_is "'**Review (j2, deploy) at <head>: approve.**' is an approval" pass '"**Review (j2, deploy) at " + .headRefOid[0:8] + ": approve.** All good."'
approval_is "deploy's real 'Gating now (j2)' comment is one" pass '"**Gating now (j2), at " + .headRefOid[0:8] + ". Please do not push to this branch.** Reviewed: approve."'
merge_world
set_pr "$HEAD" '.comments[0].body = "**Gating now (rolf), at " + .headRefOid[0:8] + ". Please do not push.** Reviewed: approve."'
MC_APPROVER_NAMES=rolf run merge $PR "$HEAD" "$W/gate.log"
expect_pass "MC_APPROVER_NAMES says who deploy is called" gate-after-approval
merge_world
set_pr "$HEAD" '.comments[0].body = "**Gating now (rolf), at " + .headRefOid[0:8] + ". Please do not push.** Reviewed: approve."'
run merge $PR "$HEAD" "$W/gate.log"
expect_fail "and without it that name is not deploy's" gate-after-approval "no comment"
MC_APPROVER_NAMES='x y' run merge $PR "$HEAD" "$W/gate.log"
assert "MC_APPROVER_NAMES with anything but names is a setup error" test "$RC" -eq 2
merge_world
set_pr "$HEAD" '.comments[0].createdAt = "2026-12-05T16:00:00Z"'
run merge $PR "$HEAD" "$W/gate.log"
expect_pass "the gate started after the approval" gate-after-approval

echo "9. main has not moved"
merge_world
main_moves crates/vilago-core/src/doc.txt "main changes the file the PR changes"
run merge $PR "$HEAD" "$W/gate.log"
expect_fail "main moved to something that conflicts" merges-cleanly "conflicts"
assert "and the tree check says it was not checked" grep -q '^FAIL gate-tree-is-current: not checked' <<<"$OUT"
merge_world
main_moves crates/vilago-core/src/other.txt "another PR merged"
run merge $PR "$HEAD" "$W/gate.log"
expect_fail "main moved to a commit that changes the merge" gate-tree-is-current "main moved"
assert "and nothing was merged" gh_was_not_called 'pr merge'
merge_world
run merge $PR "$HEAD" "$W/gate.log"
expect_pass "main is where the gate left it" gate-tree-is-current

echo "10-12. the merge"
merge_world
FAKE_GH_MERGE_RC=1 run merge $PR "$HEAD" "$W/gate.log"
expect_fail "gh pr merge refuses, and the script does not go on to say merged" merge "refused"
assert "nothing was recorded" test ! -s "$W/watch/gated-trees"
assert "the last line says the merge is unfinished" grep -q '^MERGE UNFINISHED' <<<"$OUT"
merge_world
run merge $PR "$HEAD" "$W/gate.log"
expect_pass "the merge, then MERGED, main and the tree" merge merged main-is-merge merge-tree-is-gated
assert "gh was told --merge --match-head-commit <head>, never --squash" gh_was_called "pr merge $PR --repo owner/repo --merge --match-head-commit $HEAD"
assert "no squash" gh_was_not_called -- '--squash'
assert "the last line names the merge commit" grep -qE "^merged #$PR as [0-9a-f]{40}\$" <<<"$(tail -n 1 <<<"$OUT")"
MERGED=$(git -C "$REMOTE" rev-parse refs/heads/main)
assert "the commit on the last line is main's head" test "$(tail -n 1 <<<"$OUT")" = "merged #$PR as $MERGED"
assert "gated-trees has '<tree> <7-char merge> #<PR>'" test "$(cat "$W/watch/gated-trees")" = "$TREE_GATED ${MERGED:0:7} #$PR"
merge_world
set_pr "$HEAD" '.isDraft = true'
run merge $PR "$HEAD" "$W/gate.log"
expect_pass "a draft is made ready, then merged" merge
assert "gh pr ready came before gh pr merge" test "$(grep -n 'pr ready\|pr merge' "$W/state/gh.log" | cut -d' ' -f2-3 | tr '\n' ',')" = "pr ready,pr merge,"
merge_world
set_pr "$HEAD" '.isDraft = true'
FAKE_GH_READY_RC=1 run merge $PR "$HEAD" "$W/gate.log"
if [ "$RC" -eq 1 ] && grep -q '^FAIL ready' <<<"$OUT" && gh_was_not_called 'pr merge'; then
  ok "FAIL ready: gh pr ready refuses, so no merge is tried"
else
  bad "ready refused" "$OUT"
fi
merge_world
FAKE_GH_PR_VIEW_AFTER='{"state":"OPEN","mergeCommit":null}' run merge $PR "$HEAD" "$W/gate.log"
expect_fail "gh does not say MERGED after the merge" merged "says 'OPEN'"
merge_world
FAKE_GH_MERGE_MODE=main-moves run merge $PR "$HEAD" "$W/gate.log"
expect_fail "main is not the merge commit" main-is-merge "not the merge commit"
assert "and nothing was recorded" test ! -s "$W/watch/gated-trees"
merge_world
# Fail the fetch twice right after the merge (cannot lock ref), then it works.
cat >"$W/watch/true-main.sh" <<'STUB'
#!/usr/bin/env bash
cd "$1" || exit 3
if [ -e "$FAKE_STATE/merged" ]; then
  n=$(cat "$FAKE_STATE/after_fails" 2>/dev/null || echo 0)
  if [ "$n" -lt "${FAKE_AFTER_FAILS:-0}" ]; then echo $((n + 1)) >"$FAKE_STATE/after_fails"; exit 1; fi
fi
git fetch -q "$MC_REMOTE" main >/dev/null 2>&1 || exit 1
git rev-parse FETCH_HEAD
STUB
chmod +x "$W/watch/true-main.sh"
FAKE_AFTER_FAILS=2 run merge $PR "$HEAD" "$W/gate.log"
expect_pass "the fetch after the merge fails twice (cannot lock ref) and is tried again" main-is-merge
merge_world
cp "$W/watch/true-main.sh" "$W/watch/true-main.sh.keep"
cat >"$W/watch/true-main.sh" <<'STUB'
#!/usr/bin/env bash
cd "$1" || exit 3
if [ -e "$FAKE_STATE/merged" ]; then exit 1; fi
git fetch -q "$MC_REMOTE" main >/dev/null 2>&1 || exit 1
git rev-parse FETCH_HEAD
STUB
chmod +x "$W/watch/true-main.sh"
run merge $PR "$HEAD" "$W/gate.log"
expect_fail "the fetch after the merge fails five times" main-is-merge "5 tries"
merge_world
FAKE_GH_MERGE_MODE=other-tree run merge $PR "$HEAD" "$W/gate.log"
expect_fail "the merge commit's tree is not the gated tree" merge-tree-is-gated "nothing recorded"
assert "so nothing is recorded in gated-trees" test ! -s "$W/watch/gated-trees"
merge_world
run merge $PR "$HEAD" "$W/gate.log"
expect_pass "the merge commit's tree is the gated tree, and is recorded" merge-tree-is-gated
merge_world
sed -i 's|^=== GATE GREEN ===$|=== GATE RED ===|' "$W/gate.log"
run merge $PR "$HEAD" "$W/gate.log"
assert "a red log: exit 1, 'NOT MERGED'" test "$RC" -eq 1 -a "$(tail -n 1 <<<"$OUT" | cut -c1-10)" = "NOT MERGED"
assert "a red log: gh pr merge is never called" gh_was_not_called 'pr merge'
assert "a red log: main is where it was" test "$(git -C "$REMOTE" rev-parse refs/heads/main)" = "$MAIN0"

# ---- cleanup -----------------------------------------------------------------------

echo "13-15. cleanup"
cleanup_world() { # a merged PR and deploy's worktree for it
  new_world
  start_pr
  echo "a line" >>"$WORK/crates/vilago-core/src/doc.txt"
  finish_pr
  git -C "$CLONE" worktree add -q -b "deploy-$PR" "$W/wt/deploy-$PR" "$MAIN0"
  set_pr "$HEAD" '.state = "MERGED"'
}
cleanup_world
set_pr "$HEAD"
run cleanup $PR
expect_fail "the PR is still open" pr-finished "OPEN"
assert "and its worktree is still there" test -d "$W/wt/deploy-$PR"
cleanup_world
run cleanup $PR
expect_pass "merged: the seed is saved, the worktree and its branch go" pr-finished seed-saved worktree-idle worktree-removed branch-removed
assert "wt-seed.sh save was run on deploy's worktree" grep -q "wt-seed save $W/wt/deploy-$PR" "$W/state/seed.log"
assert "the worktree is gone" test ! -d "$W/wt/deploy-$PR"
assert "the branch is gone" test -z "$(git -C "$CLONE" branch --list "deploy-$PR")"
assert "the worktree was idle before the seed was saved" test "$(grep -n '^PASS worktree-idle\|^PASS seed-saved' <<<"$OUT" | cut -d: -f2 | cut -d' ' -f2 | tr '\n' ' ')" = 'worktree-idle seed-saved '
cleanup_world
set_pr "$HEAD" '.state = "CLOSED"'
run cleanup $PR
expect_pass "closed is finished too: its worktree and branch go" pr-finished seed-saved worktree-idle worktree-removed branch-removed
assert "a closed PR built no merged tree: no seed was saved" test ! -s "$W/state/seed.log"
assert "and it says the seed was skipped" grep -q '^PASS seed-saved: skipped' <<<"$OUT"
assert "the worktree is gone" test ! -d "$W/wt/deploy-$PR"
cleanup_world
FAKE_SEED_REFUSES=1 run cleanup $PR
expect_fail "wt-seed.sh refuses, so nothing is removed" seed-saved "refused"
assert "the worktree is still there" test -d "$W/wt/deploy-$PR"
cleanup_world
FAKE_BUSY=1 run cleanup $PR
expect_fail "something is working in the worktree" worktree-idle "exit 1"
assert "no seed was saved from a worktree a gate may still be building in" test ! -s "$W/state/seed.log"
assert "the worktree is still there" test -d "$W/wt/deploy-$PR"
assert "and so is its branch" test -n "$(git -C "$CLONE" branch --list "deploy-$PR")"
cleanup_world
echo "left behind" >"$W/wt/deploy-$PR/crates/vilago-core/src/untracked.txt"
run cleanup $PR
expect_fail "an untracked file: git would not remove it (never --force)" worktree-removed "would not remove"
assert "the worktree is still there" test -d "$W/wt/deploy-$PR"
cleanup_world
rm -rf "$W/wt/deploy-$PR"
git -C "$CLONE" worktree prune
run cleanup $PR
expect_pass "run again, with the worktree already gone, only the branch is left to remove" worktree-removed branch-removed

echo "14. builders' worktrees"
builders() {
  cleanup_world
  local age
  git -C "$CLONE" worktree add -q -b j1/old "$W/wt/j1-old" "$MAIN0"
  git -C "$CLONE" worktree add -q -b j1/fresh "$W/wt/j1-fresh" "$MAIN0"
  git -C "$CLONE" worktree add -q -b j1/open "$W/wt/j1-open" "$MAIN0"
  git -C "$CLONE" worktree add -q -b j1/nopr "$W/wt/j1-nopr" "$MAIN0"
  git -C "$CLONE" worktree add -q --detach "$W/wt/j1-detached" "$MAIN0"
  FAKE_GH_PR_LIST=$(jq -nc --arg old "$(date -u -d '3 days ago' +%Y-%m-%dT%H:%M:%SZ)" --arg new "$(date -u -d '2 hours ago' +%Y-%m-%dT%H:%M:%SZ)" '{
    "j1/old": [{number: 11, state: "MERGED", mergedAt: $old, closedAt: $old}],
    "j1/fresh": [{number: 12, state: "MERGED", mergedAt: $new, closedAt: $new}],
    "j1/open": [{number: 13, state: "MERGED", mergedAt: $old, closedAt: $old}, {number: 14, state: "OPEN", mergedAt: null, closedAt: null}]}')
  export FAKE_GH_PR_LIST
}
builders
FAKE_GH_LIST_FAILS=1 run cleanup $PR
expect_fail "gh cannot list the PRs of a builder's branch" builders-worktrees "could not list"
builders
run cleanup $PR
expect_pass "one worktree is reported, none is removed" builders-worktrees
assert "the finished-for-days worktree is reported" grep -q "^REPORT stale-worktree $W/wt/j1-old " <<<"$OUT"
assert "the one finished two hours ago is not" test -z "$(grep 'j1-fresh' <<<"$OUT")"
assert "the one with an open PR is not" test -z "$(grep 'j1-open' <<<"$OUT")"
assert "a branch with no PR is not" test -z "$(grep 'j1-nopr' <<<"$OUT")"
assert "and every builder's worktree is still there" test -d "$W/wt/j1-old" -a -d "$W/wt/j1-fresh" -a -d "$W/wt/j1-open" -a -d "$W/wt/j1-detached"

echo "15. disk"
cleanup_world
FAKE_DF_USE=91 run cleanup $PR
expect_fail "/ is 91% used" disk "91%"
cleanup_world
FAKE_DF_USE=85 run cleanup $PR
expect_pass "85% is not above 85%" disk
cleanup_world
FAKE_DF_USE=40 run cleanup $PR
expect_pass "40% used" disk

# ---- after a window ------------------------------------------------------------------

echo "16. no HOLD file"
new_world
touch "$W/watch/HOLD"
run after-window build
expect_fail "build has a HOLD file" no-hold-build "deploy is held"
rm "$W/watch/HOLD"
touch "$W/base-watch/HOLD"
run after-window build
expect_fail "base has a HOLD file" no-hold-base "deploy is held"
rm "$W/base-watch/HOLD"
FAKE_BASE_DOWN=1 run after-window build
if [ "$RC" -eq 1 ] && grep -q '^FAIL no-hold-base: could not look (exit 255)' <<<"$OUT"; then
  ok "FAIL no-hold-base: base cannot be reached, so 'no HOLD' is not assumed"
else
  bad "base down" "$OUT"
fi
run after-window build
expect_pass "no HOLD on either host" no-hold-build no-hold-base
assert "base was only ever asked for 'bash -s': the commands went on stdin, not as an argument" test -s "$W/state/base.argv" -a "$(sort -u "$W/state/base.argv")" = "bash -s"

echo "17. the image is the one built from main"
new_world
FAKE_IMAGE_build=abcdef1 run after-window build
expect_fail "the container runs an image the newest build did not take" image-is-main "newest build took"
new_world
git -C "$WORK" checkout -q -B side "$MAIN0"
echo side >"$WORK/side.txt"
git -C "$WORK" add -A
git -C "$WORK" commit -q -m "a commit that is not on main"
SIDE=$(git -C "$WORK" rev-parse HEAD)
git -C "$WORK" push -q "$REMOTE" side
git -C "$CLONE" fetch -q "$REMOTE" side
git -C "$WORK" checkout -q main
rm "$W/watch/logs/build-auto-${MAIN0:0:7}.log"
touch "$W/watch/logs/build-auto-${SIDE:0:7}.log"
FAKE_IMAGE_build=${SIDE:0:7} run after-window build
expect_fail "the image's commit is not on main" image-is-main "not on main"
new_world
rm "$W/watch/logs/build-auto-${MAIN0:0:7}.log"
run after-window build
expect_fail "there is no build log to compare with" image-is-main "no build-auto"
new_world
touch "$W/watch/logs/build-auto-0000000.log" -d '2 days ago'
run after-window build
expect_pass "the container runs the newest build's image, which is on main (an older build log is passed over)" image-is-main
echo "17. at 03:00 base runs the image build has"
new_world
FAKE_IMAGE_base=abcdef1 run after-window base
expect_fail "base runs an older image" base-has-builds-image "base runs abcdef1"
new_world
run after-window base
expect_pass "base runs build's image" image-is-main base-has-builds-image
new_world
FAKE_IMAGE_base=abcdef1 run after-window build
expect_pass "after the 15:00 window base is not asked, so its older image is not a failure" image-is-main

echo "17b. the window shipped what main had when it began"
# The windows are 03:00 and 15:00 Pacific, and each is decided at 02:15 and 14:05.
# main_at <time> <text>: main moves at that time; AT is the commit.
main_at() {
  GIT_AUTHOR_DATE=$1 GIT_COMMITTER_DATE=$1 main_moves crates/vilago-core/src/doc.txt "$2"
  AT=$(git -C "$WORK" rev-parse HEAD)
}
# image_is <commit>: the container, and the newest build log, are that commit's.
image_is() {
  rm -f "$W"/watch/logs/build-auto-*.log
  touch "$W/watch/logs/build-auto-${1:0:7}.log"
  FAKE_IMAGE_build=${1:0:7}
  FAKE_IMAGE_base=${1:0:7}
}
at() { date -u -d "$1" +%s; }
# 15:20 PST on 5 December: the 15:00 window began, deciding at 14:05 PST (22:05Z).
new_world
main_at 2026-12-05T20:00:00Z "before the cutoff"; BEFORE=$AT
main_at 2026-12-05T22:30:00Z "after the cutoff"; AFTER=$AT
image_is "$MAIN0"
MC_NOW=$(at '2026-12-05 23:20:00Z') run after-window build
expect_fail "the 15:00 window shipped nothing: the container still runs what was on main before the last merge" window-shipped "${BEFORE:0:12}"
assert "the FAIL line names the image it found" grep -q "^FAIL window-shipped: .*runs ${MAIN0:0:7}" <<<"$OUT"
assert "the other checks passed: the image is on main and is the newest build's" grep -q '^PASS image-is-main' <<<"$OUT"
image_is "$BEFORE"
MC_NOW=$(at '2026-12-05 23:20:00Z') run after-window build
expect_pass "the container runs main as it was at 14:05" image-is-main window-shipped
image_is "$AFTER"
MC_NOW=$(at '2026-12-05 23:20:00Z') run after-window build
expect_pass "or something newer" window-shipped
# What main gets after the cutoff is not the window's to ship.
new_world
main_at 2026-12-05T22:30:00Z "after the cutoff"
image_is "$MAIN0"
MC_NOW=$(at '2026-12-05 23:20:00Z') run after-window build
expect_pass "a merge after 14:05 does not have to be in the 15:00 window's image" window-shipped
# 03:20 PST on 5 December: the 03:00 window, deciding at 02:15 PST (10:15Z).
new_world
main_at 2026-12-05T09:00:00Z "01:00 PST"; BEFORE=$AT
main_at 2026-12-05T11:00:00Z "03:00 PST"
image_is "$MAIN0"
MC_NOW=$(at '2026-12-05 11:20:00Z') run after-window build
expect_fail "the 03:00 window shipped nothing" window-shipped "${BEFORE:0:12}"
image_is "$BEFORE"
MC_NOW=$(at '2026-12-05 11:20:00Z') run after-window build
expect_pass "the 03:00 window shipped what main had at 02:15" window-shipped
# 01:00 PST: the window to look back at is yesterday's 15:00.
new_world
main_at 2026-12-04T20:00:00Z "yesterday 12:00 PST"; BEFORE=$AT
main_at 2026-12-04T22:30:00Z "yesterday 14:30 PST"
image_is "$MAIN0"
MC_NOW=$(at '2026-12-05 09:00:00Z') run after-window build
expect_fail "at 01:00 the window is yesterday's 15:00, which shipped nothing" window-shipped "${BEFORE:0:12}"
image_is "$BEFORE"
MC_NOW=$(at '2026-12-05 09:00:00Z') run after-window build
expect_pass "yesterday's 15:00 window shipped what main had at 14:05 yesterday" window-shipped
# In July the clocks are PDT: 14:05 PDT is 21:05Z, not 22:05Z.
new_world
main_at 2027-07-05T20:00:00Z "13:00 PDT"; BEFORE=$AT
main_at 2027-07-05T21:30:00Z "14:30 PDT"
image_is "$BEFORE"
MC_NOW=$(at '2027-07-05 22:20:00Z') run after-window build
expect_pass "in summer the cutoff is 14:05 PDT: a merge at 14:30 PDT is after it" window-shipped
image_is "$MAIN0"
MC_NOW=$(at '2027-07-05 22:20:00Z') run after-window build
expect_fail "and the one at 13:00 PDT was not shipped" window-shipped "${BEFORE:0:12}"
new_world
main_at 2026-12-05T13:00:00Z "13:00Z"; BEFORE=$AT
image_is "$MAIN0"
MC_NOW=$(at '2026-12-05 15:20:00Z') run after-window build
expect_pass "at 15:20Z it is 07:20 PST: the window is 03:00 PST, and a merge at 13:00Z came after its 02:15 PST cutoff" window-shipped
MC_WINDOW_TZ=UTC MC_NOW=$(at '2026-12-05 15:20:00Z') run after-window build
expect_fail "MC_WINDOW_TZ=UTC: the 15:00 window decided at 14:05Z, and the 13:00Z merge was before it" window-shipped "${BEFORE:0:12}"
MC_WINDOW_TZ='not a zone' run after-window build
assert "a time zone that is not a name is a setup error" test "$RC" -eq 2
new_world
image_is "$MAIN0"
MC_NOW=$(at '2026-11-01 23:20:00Z') run after-window build
expect_pass "main had no commit yet when the window began: nothing to ship" window-shipped
FAKE_IMAGE_base=abcdef1 MC_NOW=$(at '2026-12-05 23:20:00Z') run after-window base
expect_fail "after-window base asks the same of the image build runs" base-has-builds-image
MC_NOW=nonsense run after-window build
assert "MC_NOW that is not a number is a setup error" test "$RC" -eq 2

echo "18. no 'went out unsigned'"
new_world
printf 'INFO up\nWARN a payload went out unsigned\n' >"$W/state/build.container.log"
run after-window build
expect_fail "the container's log says a payload went out unsigned" no-unsigned "container's log"
new_world
printf 'a payload went out unsigned\n' >"$W/logs-build/20261204T110556Z-d129290.log"
touch -d '1 hour ago' "$W/logs-build/20261204T110556Z-d129290.log"
printf 'fine\n' >"$W/logs-build/20261205T110555Z-9270e74.log"
run after-window build
expect_pass "an older kept log has it, the newest does not: only the newest counts" no-unsigned
new_world
printf 'fine\n' >"$W/logs-build/20261204T110556Z-d129290.log"
touch -d '1 hour ago' "$W/logs-build/20261204T110556Z-d129290.log"
printf 'a payload went out unsigned\n' >"$W/logs-build/20261205T110555Z-9270e74.log"
run after-window build
expect_fail "the log kept from the process before says it (said once per process)" no-unsigned "20261205T110555Z-9270e74.log"
new_world
run after-window build
expect_pass "none in the container's log, and no kept log yet" no-unsigned
new_world
printf 'a payload went out unsigned\n' >"$W/state/base.container.log"
run after-window base
expect_fail "base's own log is the one read after the base window" no-unsigned "container's log"
new_world
rm -rf "$W/logs-build"
run after-window build
expect_fail "the kept logs' folder cannot be read" no-unsigned "could not read the kept logs"

echo "19. the counts of ERROR and panicked"
new_world
printf 'ERROR a\nERROR b\nINFO ok\nthread x panicked at y\nERROR c\n' >"$W/state/build.container.log"
run after-window build
expect_pass "three ERROR lines and one panicked are counted, and are not a failure by themselves" log-counts
assert "the counts are on the PASS line" grep -q '^PASS log-counts: ERROR=3 panicked=1 ' <<<"$OUT"

echo
echo "$passes passed, $fails failed"
if [ "$fails" -ne 0 ]; then
  printf '  %s\n' "${failed[@]}"
  exit 1
fi
exit 0
