#!/usr/bin/env bash
# **Mail's move to the fixed mxr** (#2041): from 0.6.160 to 0.6.261, which
# keeps the inbox through an index rebuild (mxr#1045, #1047) -- with each
# mailbox downloaded again, the result checked against the mail server before
# it's used, and a way back.
#
#   deploy/mxr-move.sh --check             the pre-checks; changes nothing
#   deploy/mxr-move.sh [--no-carry-sent]   the move
#   deploy/mxr-move.sh --resume            finish a move left paused for turns
#   deploy/mxr-move.sh --rollback [move-…] back to 0.6.160 and the store from
#                                          before the move (the newest, or that one)
#   deploy/mxr-move.sh --clean             delete the moves' backups, once the
#                                          watch is over
#
# Run on the host as the deploy user, from a checkout that has this commit.
# Each step says what it did, and the first that fails stops it. It prints
# counts, folder names and UIDs, never a message or an address (#2012's
# rule); an account is "account 1". Everything it prints is also in
# ~/vilago-mail-move/<move>.log.
#
# **The steps** (#2041's brief, c.7352566550; the order differs where noted):
#   1. Pre-checks, read only: the container runs the freeze (085d05b, #2126)
#      or later; mxr is held, frozen, on 0.6.160, and the freeze is noted;
#      mise has 0.6.261 or can fetch it; room for two copies of the store;
#      and, from the mail server (read only), how long mail would be paused.
#   5a. mxr 0.6.261 installed and its binary checked against the pin -- before
#      the pause, so mail is off for less time. Nothing runs it yet: the
#      harness holds mxr on 0.6.160 till it restarts.
#   3. Mail paused: see "The pause" below.
#   4. The store backed up (SQLite's backup API) and its index copied aside,
#      in <home>/mail/move-<UTC>/backup.
#   2. What 0.6.160 lists -- every message, the inbox, sent -- on a copy of
#      the backup: the sent marks are noted here, from the backup, so it's
#      a still store (the brief has this before the pause).
#   6. On a second copy, each Gmail account's re-download set to start at
#      its lowest All Mail UID, looked up read-only.
#   7. mxr 0.6.261 downloads it again, and every All Mail UID the server
#      listed must be a row in the copy (7a); the server's inbox is read
#      (8a), every message of it, then one more sync for what came
#      meanwhile; the sent marks put back (--carry-sent, the default); the
#      index dropped and rebuilt.
#   8. Checked: every Message-ID in each account's INBOX on the server is
#      listed by mxr's inbox search, every message mxr listed before it
#      still lists (by Message-ID), and (carrying them) no sent mark is
#      lost. Any miss: the copy is dropped and mail resumed on 0.6.160 with
#      its store untouched, by itself (exit 4).
#   9. The checked copy put in place -- refused if the store changed while
#      paused -- then mxr held, frozen, on 0.6.261 ("#2041: watching a day
#      after the move"), and the nightly update's record told it was checked
#      at its sha256; new turns held (#1637's `updating`) and those in
#      flight waited for; the container stopped, the pause lifted, the
#      container started, so the harness reads the hold; and its reader
#      watched coming up on 0.6.261 and staying up. One that doesn't: rolled
#      back by itself (exit 4). The copy's folder is removed; the backup and
#      the store it replaced stay.
#  10. --rollback: read first, by what's on disk -- a move that never put
#      its copy in place only has its pause lifted. Else paused again; the
#      backup and its index copied in, then put in place (the store it
#      replaces kept aside); the hold back to 0.6.160 as it was, and 0.6.261
#      recorded as failed, so nothing runs it on this store; then the stop,
#      start and watch on 0.6.160. Run again after a rollback whose reader
#      didn't come back, it leaves the store and does the rest again.
#
# **The pause, and why this way.** mxr's own lease beside the store is held
# exclusively, by a small container (`<container>-mail-paused`), for the whole
# move. It's how mxr keeps a store still for its own offline maintenance:
# every mxr, 0.6.160 and 0.6.261 alike, takes the lease shared before it
# opens the store, and one that can't says "Workspace is held by offline
# maintenance" and ends, the store untouched. So: the reader is stopped as
# the harness stops it (its group, SIGTERM, then SIGKILL), the lease is
# taken as it lets go, and every start of the reader the harness tries till
# the end is refused. Asks for mail meanwhile are told mail's reader didn't
# start. The rest of the harness keeps running; the container isn't
# restarted for the pause. It is restarted once, at the end -- stopped
# before the pause is lifted, so no reader starts in between: the harness
# reads the holds only as it boots, so that is the only way it runs the new
# mxr (or, after a rollback, the old one again). A failure before the swap
# needs no restart at all.
#
# **A turn in flight holds the restart** (as deploy/update.sh), with new
# turns held meanwhile (#1637's marker): it's waited for, up to 10 minutes;
# past that the move stops with mail still paused (exit 3), the hold on new
# turns lifted, and `--resume` finishes it. VILAGO_DEPLOY_ANYWAY=1 restarts
# anyway. Hangup, interrupt and terminate are ignored, as in
# replace-container.sh: a client that goes away loses only the output.
#
# Exit codes: 0 done; 1 refused or failed before mail was paused, nothing
# changed; 3 left paused for a turn (--resume); 4 the move didn't keep the
# mail and was undone by itself, on 0.6.160; 5 something failed while mail
# was paused and couldn't be undone -- mail is still paused and needs a
# person, who reads the log and runs --rollback.
set -uo pipefail
trap '' HUP INT TERM PIPE
cd "$(dirname "$0")/.." || exit 1
REPO=$PWD
HELPER=$REPO/deploy/mxr_move.py

# Overridable ONLY so the script can be tested against a throwaway install;
# a move never sets them.
C="${VILAGO_CONTAINER:-vilago}"
VOL="${VILAGO_VOLUME:-vilago-home}"
NET="${MXR_MOVE_NETWORK:-bridge}"
FAIL_AT="${MXR_MOVE_FAIL_AT:-}"
IDLE_WAIT="${MXR_MOVE_IDLE_WAIT:-600}"
LOGS="${MXR_MOVE_LOGS:-$HOME/vilago-mail-move}"

SPEC=github:planetaryescape/mxr
FROM=0.6.160
# MEASURED: `captools::MXR`'s pin, the `mxr` in mxr-v0.6.160-linux-x86_64.tar.gz.
FROM_SHA=4cbda54a2ce7e67307cccf0feb075c674f7570342d9f82d0e7af9c2c3b8850f8
TO=0.6.261
# MEASURED: the `mxr` in mxr-v0.6.261-linux-x86_64.tar.gz, as mise installs it
# after checking the tarball against the .sha256 mxr publishes beside it.
TO_SHA=805b00666acfbe67ff616d0ffad7577f8608d5da9b8ada0d0e82ebe82539b9a7
# A pin is the sha256 of the binary the harness runs, found by `mxr_bin`:
# `<version>/mxr` for both of these, and `<version>/bin/mxr` (a launcher) for a
# release that ships `bin/mxr-runtime` beside it, from 0.6.312 (#2206).
# The merge of #2126: mxr frozen in the nightly update, and IPC protocol 34.
FREEZE=085d05b3
WATCH="#2041: watching a day after the move"
# `toolupdate::MXR_FROZEN`, for a hold that was never recorded.
FROZEN_WHY="#2041: mail moves to a newer mxr only in a planned move with a full resync of the mailbox, so the night leaves mxr where it is"
PAUSER="$C-mail-paused"

MODE=move
CARRY=carry
ROLLBACK_OF=""
for a in "$@"; do
  case "$a" in
    --check) MODE=check ;;
    --resume) MODE=resume ;;
    --rollback) MODE=rollback ;;
    --clean) MODE=clean ;;
    --carry-sent) CARRY=carry ;;
    --no-carry-sent) CARRY=keep ;;
    move-*) ROLLBACK_OF=$a ;;
    *) echo "deploy/mxr-move.sh: unknown argument: $a" >&2; exit 1 ;;
  esac
done

STAMP=$(date -u +%Y%m%dT%H%M%SZ)
mkdir -p "$LOGS" && chmod 700 "$LOGS"
LOG="$LOGS/$STAMP-$MODE.log"
# `-p`: the log keeps being written when the client's end goes away.
exec > >(tee -p -a "$LOG") 2>&1

say() { echo "$(date -u +%H:%M:%SZ) $*"; }
step() { echo; say "== $*"; }
die() { local code=$1; shift; say "STOPPED: $*"; exit "$code"; }

# In the install's container, as its user: the helper, given on stdin.
hx() { docker exec -i "$C" python3 -I - "$@" < "$HELPER"; }
# In a throwaway container of the install's image: only <home>/mail/ (at /m)
# and mxr's installs, read-only (at /x); the network only where it's named.
tx() {
  local net=$1; shift
  docker run --rm --sig-proxy=false --network "$net" --user "$UG" \
    --mount "type=volume,src=$VOL,dst=/m,volume-subpath=mail" \
    --mount "type=volume,src=$VOL,dst=/x,volume-subpath=$MXR_DIR,readonly" \
    --mount "type=bind,src=$HELPER,dst=/s/mxr_move.py,readonly" \
    --tmpfs /tmp --entrypoint python3 "$IMG" -I /s/mxr_move.py "$@"
}
# **The binary the harness runs for mxr `$1`**, found through `mise bin-paths`
# as `captools::pinned_binary` finds it, never by composing `<version>/mxr`
# (#2206): a release from 0.6.312 has `bin/mxr`, a launcher, and `bin/mxr-runtime`,
# which is also `<version>/mxr`. The harness runs the launcher, so its label,
# and what's hashed and watched here, are the launcher's. Prints its path in
# the container.
mxr_bin() {
  local dirs
  mapfile -t dirs < <(docker exec "$C" mise bin-paths "$SPEC@$1" 2>/dev/null)
  [ "${#dirs[@]}" -gt 0 ] || return 1
  hx binary "${dirs[@]}"
}
# The same binary, as the throwaway containers see mxr's installs (at /x).
xbin() {
  local b
  b=$(mxr_bin "$1") || return 1
  case "$b" in
    "$HOMEC/$MXR_DIR"/*) echo "/x/${b#"$HOMEC/$MXR_DIR/"}" ;;
    *) return 1 ;;
  esac
}
# The move's own record, in its folder.
state() { hx state "$HOMEC/mail/$MD/move.json" "$@" >/dev/null; }
getstate() { hx get "$HOMEC/mail/$MD/move.json" "$1"; }
# A failure a test asks for (MXR_MOVE_FAIL_AT), at `$1`, once: the rollback
# it sets off passes the same places.
test_fails() {
  [ -n "$FAIL_AT" ] && [ "$FAIL_AT" = "$1" ] || return 1
  FAIL_AT=""
  say "(failing here, as the test asked: $1)"
}
paused() {
  [ "$(docker inspect -f '{{.State.Running}}' "$PAUSER" 2>/dev/null)" = true ] \
    && hx exists "$HOMEC/mail/$MD/paused"
}

# What every mode needs to know about the install: its home, image and user,
# and where mise keeps mxr.
learn() {
  command -v docker >/dev/null || die 1 "no docker on PATH"
  [ "$(docker inspect -f '{{.State.Running}}' "$C" 2>/dev/null)" = true ] \
    || die 1 "the container $C isn't running"
  HOMEC=$(docker exec "$C" printenv VILAGO_HOME 2>/dev/null)
  HOMEC=${HOMEC:-/home/vilago/.vilago}
  IMG=$(docker inspect -f '{{.Image}}' "$C")
  UG=$(docker exec "$C" stat -c %u:%g "$HOMEC/mail" 2>/dev/null) \
    || die 1 "mail isn't set up here: there's no $HOMEC/mail"
  local from_dir
  from_dir=$(docker exec "$C" mise where "$SPEC@$FROM" 2>/dev/null) \
    || die 1 "mise has no mxr $FROM here"
  case "$from_dir" in
    "$HOMEC"/*) MXR_DIR=$(dirname "${from_dir#"$HOMEC"/}") ;;
    *) die 1 "mise keeps mxr outside the install's home ($from_dir)" ;;
  esac
}

# **1. The pre-checks**: nothing is changed.
precheck() {
  step "1. pre-checks (read only)"
  docker inspect "$PAUSER" >/dev/null 2>&1 \
    && die 1 "mail is paused by an earlier run ($PAUSER is there): finish it with --resume, or --rollback"
  local said sha
  said=$(docker exec "$C" vilago --version 2>/dev/null)
  sha=$(sed -n 's/.*(\([0-9a-f]\{7,40\}\)).*/\1/p' <<<"$said")
  [ -n "$sha" ] || die 1 "can't tell which commit $C runs (it says: $said)"
  git -C "$REPO" cat-file -e "$sha^{commit}" 2>/dev/null \
    || die 1 "$C runs $sha, which this checkout doesn't have: fetch, then run it again"
  git -C "$REPO" merge-base --is-ancestor "$FREEZE" "$sha" \
    || die 1 "$C runs $sha, from before mxr's freeze ($FREEZE, #2126): ship that first"
  say "ok: $C runs $sha, which has mxr's freeze ($FREEZE)"
  HOLD_BEFORE=$(hx hold-entry "$HOMEC") || die 1 "the holds couldn't be read"
  hx precheck-hold "$HOMEC" "$FROM" || die 1 "mxr isn't held as the move expects (above)"
  local got remote bin
  bin=$(mxr_bin "$FROM") || die 1 "mise has no mxr binary for $FROM"
  got=$(hx sha256 "$bin") || die 1 "mxr $FROM's binary couldn't be read"
  [ "$got" = "$FROM_SHA" ] || die 1 "mxr $FROM's binary isn't the one pinned ($got)"
  say "ok: mail runs mxr $FROM, the binary pinned"
  if docker exec "$C" mise where "$SPEC@$TO" >/dev/null 2>&1; then
    say "ok: mise has mxr $TO installed already"
  # mise hides releases younger than its minimum age from a listing (0.6.261
  # was, on 2 Dec), not from an install by version. Captured, then read: a
  # pipe into `grep -q` can end in SIGPIPE, which pipefail counts.
  elif remote=$(docker exec -e MISE_MINIMUM_RELEASE_AGE=0 "$C" mise ls-remote "$SPEC" 2>/dev/null) \
    && grep -qx "$TO" <<<"$remote"; then
    say "ok: mise can fetch mxr $TO"
  else
    die 1 "mise neither has mxr $TO nor lists it as a release"
  fi
  docker exec "$C" test -f "$HOMEC/mail/data/mxr.db" || die 1 "there's no mail store ($HOMEC/mail/data/mxr.db)"
  local accounts used free
  accounts=$(docker exec "$C" grep -c '^\[accounts\.[^.]*\]$' "$HOMEC/mail/config/config.toml" 2>/dev/null || echo 0)
  [ "$accounts" -gt 0 ] || die 1 "mail's config names no account"
  used=$(docker exec "$C" du -sB1 "$HOMEC/mail/data" | cut -f1)
  free=$(docker exec "$C" df -B1 --output=avail "$HOMEC/mail" | tail -1 | tr -d ' ')
  # The backup, and a copy to work on; then the store it replaces, kept.
  [ "$free" -gt $(( used * 5 / 2 + (512 << 20) )) ] \
    || die 1 "not enough room: the store is $(( used >> 20 )) MiB and $(( free >> 20 )) MiB are free; $(( (used * 5 / 2 + (512 << 20)) >> 20 )) MiB are needed"
  say "ok: $accounts account(s); the store is $(( used >> 20 )) MiB, $(( free >> 20 )) MiB free"
  tx none exists /m/data/mxr.db || die 1 "a throwaway container of $C's image can't see the store (docker's volume-subpath?)"
  say "ok: a throwaway container of $C's image sees the store, and mxr's installs read-only"
  say "the mail server, read only: where each Gmail account's All Mail starts"
  tx "$NET" uids /m /tmp/uids.json || die 1 "the mail server couldn't be asked"
  local busy reader
  busy=$(hx busy "$HOMEC")
  reader=$(hx reader "$HOMEC")
  say "now: mail's reader $reader; $busy turn(s) in flight (the restart at the end waits for them)"
}

# **5a. mxr $TO installed and checked**, while mail still runs.
install_to() {
  step "5a. mxr $TO installed, and checked against its pin (mail still runs on $FROM)"
  if ! docker exec "$C" mise where "$SPEC@$TO" >/dev/null 2>&1; then
    docker exec "$C" mise install --yes "$SPEC@$TO" || die 1 "mise couldn't install mxr $TO"
  fi
  local got bin
  bin=$(mxr_bin "$TO") || die 1 "mxr $TO's binary isn't where mise said"
  got=$(hx sha256 "$bin") || die 1 "mxr $TO's binary couldn't be read"
  if [ "$got" != "$TO_SHA" ]; then
    docker exec "$C" mise uninstall "$SPEC@$TO" >/dev/null 2>&1
    die 1 "mxr $TO's binary isn't the one pinned ($got), so it was removed"
  fi
  say "ok: mxr $TO is installed, the binary the harness runs ($bin) the one pinned; nothing runs it yet"
}

# **3. Mail paused** (the header says how and why).
pause() {
  step "3. mail paused"
  docker run -d --rm --name "$PAUSER" --network none --user "$UG" \
    --mount "type=volume,src=$VOL,dst=/m,volume-subpath=mail" \
    --mount "type=bind,src=$HELPER,dst=/s/mxr_move.py,readonly" \
    --entrypoint python3 "$IMG" -I /s/mxr_move.py hold-lease /m/.data.mxr-workspace.lock "/m/$MD/paused" >/dev/null \
    || return 1
  local round i stopped
  for round in 1 2 3 4 5; do
    stopped=$(hx reader "$HOMEC" --stop)
    say "the reader stopped: $stopped"
    for i in $(seq 30); do
      paused && break 2
      sleep 0.5
    done
  done
  paused || { say "the lease couldn't be taken"; return 1; }
  local open
  open=$(hx store-open "$HOMEC")
  [ "$open" = "[]" ] || { say "processes still have the store open: $open"; return 1; }
  say "ok: paused by mxr's own maintenance lease, held by $PAUSER; nothing has the store open,"
  say "    and the harness's next start of the reader is refused till the move ends"
}

unpause() {
  docker rm -f "$PAUSER" >/dev/null 2>&1
  hx rm "$HOMEC/mail/$MD/paused" >/dev/null 2>&1 || true
}

# **4. The store backed up**, its index copied aside.
backup() {
  step "4. the store backed up, its index copied aside"
  tx none backup /m/data "/m/$MD/backup" || return 1
  # What a write would change, from here: the swap is refused if it moved.
  tx none facts /m/data "/m/$MD/facts.json" >/dev/null || return 1
  say "in $HOMEC/mail/$MD/backup"
}

# **2. What mxr $FROM lists**: the count to keep, and the sent marks.
note() {
  step "2. what mxr $FROM lists, on a copy of the backup -- with the sent marks"
  local from_x
  from_x=$(xbin "$FROM") || { say "mise has no mxr binary for $FROM"; return 1; }
  tx none copy "/m/$MD/backup" /m/config "/m/$MD/scratch" || return 1
  tx none list "/m/$MD/scratch" "$from_x" "/m/$MD/before.json" || return 1
  tx none rm "/m/$MD/scratch" || return 1
  say "noted in $HOMEC/mail/$MD/before.json"
}

# **6-8. The re-download, on a copy, and its check.**
redownload() {
  local to_x
  to_x=$(xbin "$TO") || { say "mise has no mxr binary for $TO"; return 1; }
  step "6. a copy, each Gmail account's re-download set to start at its first message"
  tx none copy "/m/$MD/backup" /m/config "/m/$MD/work" || return 1
  tx "$NET" uids "/m/$MD/work" "/m/$MD/uids.json" || return 1
  tx none set-cursors "/m/$MD/work" "/m/$MD/uids.json" || return 1
  step "7. downloaded again with mxr $TO"
  tx "$NET" sync "/m/$MD/work" "$to_x" backfill 120 || return 1
  step "7a. every All Mail message the server listed is in the copy again, by UID"
  tx "$NET" coverage "/m/$MD/work" "/m/$MD/uids.json" || return 1
  step "8a. the server's inbox, read only; then one more sync for what came meanwhile"
  tx "$NET" gmail "/m/$MD/work" "/m/$MD/server.json" || return 1
  tx "$NET" sync "/m/$MD/work" "$to_x" once || return 1
  if [ "$CARRY" = carry ]; then
    step "7b. the sent marks put back"
    tx none put-sent "/m/$MD/work" "/m/$MD/before.json" || return 1
  else
    say "(the sent marks aren't carried: --no-carry-sent)"
  fi
  step "7c. the index dropped, and rebuilt by mxr $TO, with nothing but the store"
  tx none rm "/m/$MD/work/data/search_index" || return 1
  tx none list "/m/$MD/work" "$to_x" "/m/$MD/after.json" || return 1
}

check() {
  step "8. checked against the server"
  tx none judge "/m/$MD/before.json" "/m/$MD/after.json" "/m/$MD/server.json" "$CARRY" || return 1
  test_fails judge && return 1
  return 0
}

# **9a. The checked copy put in place.**
swap() {
  step "9a. the checked copy put in place"
  paused || { say "mail isn't paused any more"; return 1; }
  tx none finalize "/m/$MD/work" || return 1
  # The facts catch a writer; this, a reader that opened it without writing.
  local open
  open=$(hx store-open "$HOMEC")
  [ "$open" = "[]" ] || { say "processes have the store open: $open"; return 1; }
  tx none swap /m/data "/m/$MD/work/data" "/m/$MD/replaced" "/m/$MD/facts.json" || return 1
}

# **5b. mxr held, frozen, on $1; the record says $1 was checked.**
hold_on() {
  local entry=$1 kind=$2 why=${3:-}
  hx set-hold "$HOMEC" "$entry" || return 1
  hx record "$HOMEC" "$kind" "$FROM" "$TO" "$TO_SHA" "$why" || return 1
}

# **New turns held, and those in flight waited for** (#1637's `updating`
# marker, as base's deploy writes it, then deploy/update.sh's `busy`): the
# harness starts no new turn while the marker is there, and its boot removes
# it. Without it, a long turn after a long turn runs the wait out.
hold_turns() {
  hx updating "$HOMEC" || say "(the hold on new turns couldn't be written; waiting anyway)"
}
let_turns_go() { hx rm "$HOMEC/updating" >/dev/null 2>&1 || true; }

wait_idle() {
  [ "${VILAGO_DEPLOY_ANYWAY:-}" = 1 ] && return 0
  local waited=0 n
  while :; do
    n=$(hx busy "$HOMEC")
    [ "$n" = 0 ] && return 0
    [ "$waited" -ge "$IDLE_WAIT" ] && return 1
    say "waiting for $n turn(s) in flight before the restart"
    sleep 15
    waited=$(( waited + 15 ))
  done
}

# **The restart**, then the reader watched: it opens the store with mxr `$1`
# (the harness notes "<version> <sha256>" once it answers a ping), and stays
# up two minutes.
restart_and_watch() {
  local v=$1 sha=$2 since i said at pid pids
  since=$(hx opened-by "$HOMEC" | sed -n 's/.*"at": *\([0-9]*\).*/\1/p')
  # **Stopped first, then the pause lifted, then started** (j2's review of
  # #2127): lifted while the harness still ran, it could start a reader with
  # the hold it booted with -- after a rollback, 0.6.261 on the store just
  # put back, which migrates it and rebuilds its index.
  docker stop -t 30 "$C" >/dev/null || { say "the container didn't stop; mail stays paused"; return 1; }
  docker rm -f "$PAUSER" >/dev/null 2>&1
  tx none rm "/m/$MD/paused" >/dev/null 2>&1
  docker start "$C" >/dev/null || { say "the container didn't start again: docker start $C"; return 1; }
  say "stopped $C, lifted the pause, started it; waiting for mail's reader on mxr $v"
  for i in $(seq 120); do
    sleep 5
    said=$(hx opened-by "$HOMEC" 2>/dev/null) || continue
    at=$(sed -n 's/.*"at": *\([0-9]*\).*/\1/p' <<<"$said")
    if [ "${at:-0}" -gt "${since:-0}" ] && grep -q "\"said\": \"$v $sha\"" <<<"$said"; then
      break
    fi
    [ "$i" = 120 ] && { say "mail's reader didn't open the store with mxr $v in 10 minutes (last: $said)"; return 1; }
  done
  pids=$(hx reader "$HOMEC")
  say "the reader opened the store with mxr $v and answered: $pids"
  hx reader-runs "$HOMEC" "$v" || { say "but it isn't running mxr $v"; return 1; }
  pid=$(sed -n 's/.*"pids": *\[\([0-9]*\).*/\1/p' <<<"$pids")
  for i in $(seq 12); do
    sleep 10
    hx reader "$HOMEC" | grep -Eq "[[ ,]$pid[],]" || { say "the reader stopped $(( i * 10 )) s after it started"; return 1; }
  done
  test_fails reader && return 1
  say "ok: mail's reader runs mxr $v, and stayed up two minutes"
}

# Undo a move that hasn't put anything in place: drop its copies, unpause.
undo_unswapped() {
  step "undo: nothing was put in place; the copies dropped, mail resumed on $FROM"
  tx none rm "/m/$MD/work" "/m/$MD/scratch" >/dev/null 2>&1
  unpause
  state stage=undone
  say "mail's reader starts again on its next use (the harness retries a refused start after"
  say "5 minutes); its store and hold are as they were. The backup stays in $HOMEC/mail/$MD"
}

# **10. Back to $FROM and the backup.**
roll_back() {
  step "10. rollback: mxr $FROM and the store from before $MD"
  # **Read before anything is paused** (j2's review of #2127), and by what's
  # on disk: `replaced` is there once the copy was put in place, `restored`
  # once the backup was put back.
  hx exists "$HOMEC/mail/$MD/backup/backup.json" || die 1 "there's no backup in $MD; nothing was changed"
  if ! hx exists "$HOMEC/mail/$MD/replaced"; then
    say "the move never put its copy in place: the store and the hold are the ones from before"
    if paused; then
      tx none rm "/m/$MD/work" "/m/$MD/scratch" >/dev/null 2>&1
      unpause
      say "the pause lifted; mail's reader starts again on its next use"
    fi
    state stage=undone
    exit 0
  fi
  local restore=yes
  if hx exists "$HOMEC/mail/$MD/restored"; then
    restore=no
    say "the backup was put back already; the store stays as it is, and the hold, the record and"
    say "the restart are done again"
  fi
  if ! paused; then
    docker rm -f "$PAUSER" >/dev/null 2>&1
    pause || { unpause; die 1 "mail couldn't be paused for the rollback; nothing was rolled back"; }
  fi
  if [ "$restore" = yes ]; then
    tx none restore /m/data "/m/$MD/backup" "/m/$MD/rolled-back-$STAMP" \
      || die 5 "the backup couldn't be put back; mail is PAUSED ($PAUSER), its store as it was: read the log"
  fi
  local before
  before=$(getstate hold_before)
  [ -n "$before" ] || before="{\"keep\":\"$FROM\",\"frozen\":\"$FROZEN_WHY\"}"
  hold_on "$before" failed "#2041: rolled back by deploy/mxr-move.sh" \
    || die 5 "the hold couldn't be put back; mail is PAUSED ($PAUSER): read the log"
  say "ok: mxr held on $FROM as before; $TO recorded as failed, so nothing runs it on this store"
  state stage=rolled-back
  hold_turns
  wait_idle || say "turns are still in flight; restarting anyway, as the rollback can't wait"
  restart_and_watch "$FROM" "$FROM_SHA" || die 5 "mail's reader didn't come back on $FROM after the rollback: read the log"
  say "rolled back. The store the move left is kept in $HOMEC/mail/$MD/rolled-back-$STAMP"
}

# A failure while mail is paused, before anything was put in place.
failed_paused() {
  say "$1"
  undo_unswapped
  exit 4
}

move() {
  learn
  precheck
  [ "$MODE" = check ] && { step "pre-checks passed; nothing was changed"; exit 0; }
  install_to
  MD="move-$STAMP"
  hx state "$HOMEC/mail/$MD/move.json" stage=started "from=$FROM" "to=$TO" "carry=$CARRY" \
    "hold_before=$HOLD_BEFORE" >/dev/null \
    || die 1 "the move's folder couldn't be made"
  if ! pause; then
    unpause
    die 1 "mail couldn't be paused; nothing was changed"
  fi
  state stage=paused
  backup || failed_paused "the backup failed"
  state stage=backed-up
  note || failed_paused "listing what $FROM has failed"
  redownload || failed_paused "the re-download failed"
  check || failed_paused "the move didn't keep the mail; undone"
  state stage=checked
  swap || failed_paused "the checked copy couldn't be put in place; undone"
  state stage=swapped
  step "5b. mxr held, frozen, on $TO; the update's record says it was checked"
  hold_on "{\"keep\":\"$TO\",\"frozen\":\"$WATCH\"}" updated || { roll_back; exit 4; }
  state stage=held
  resume
}

resume() {
  step "9b. mail resumed: the container stopped and started, so the harness reads the hold"
  hold_turns
  if ! wait_idle; then
    let_turns_go
    say "turns are still in flight after ${IDLE_WAIT}s. Mail stays PAUSED, with the new store"
    say "in place: run deploy/mxr-move.sh --resume to finish (VILAGO_DEPLOY_ANYWAY=1 restarts anyway)"
    exit 3
  fi
  if ! restart_and_watch "$TO" "$TO_SHA"; then
    say "mail's reader didn't come up on $TO; rolling back"
    roll_back
    exit 4
  fi
  state stage=done
  # The copy kept mail's config, its password with it, and mxr's log.
  tx none rm "/m/$MD/work" >/dev/null 2>&1 || say "(the copy's folder $MD/work couldn't be removed)"
  step "done: mail runs mxr $TO, held and frozen for the watch"
  say "back: deploy/mxr-move.sh --rollback $MD"
  say "the backup ($HOMEC/mail/$MD) goes with: deploy/mxr-move.sh --clean, once the watch is over"
}

newest_move() {
  docker exec "$C" sh -c "ls -d '$HOMEC'/mail/move-* 2>/dev/null | sort | tail -1" | xargs -r basename
}

case "$MODE" in
  check|move) move ;;
  resume)
    learn
    MD=$(newest_move)
    [ -n "$MD" ] && [ "$(getstate stage)" = held ] && paused \
      || die 1 "there's no move waiting to resume (the newest is ${MD:-none}, at $(getstate stage 2>/dev/null))"
    resume ;;
  rollback)
    learn
    MD=${ROLLBACK_OF:-$(newest_move)}
    [ -n "$MD" ] || die 1 "there's no move to roll back"
    state "rollback_at=$STAMP"
    roll_back ;;
  clean)
    learn
    docker inspect "$PAUSER" >/dev/null 2>&1 && die 1 "mail is paused ($PAUSER): finish the move first"
    step "the moves' folders deleted"
    for d in $(docker exec "$C" sh -c "ls -d '$HOMEC'/mail/move-* 2>/dev/null" | xargs -r -n1 basename); do
      say "$d: $(docker exec "$C" du -sh "$HOMEC/mail/$d" | cut -f1)"
      tx none rm "/m/$d" || die 1 "$d couldn't be deleted"
    done
    say "done" ;;
esac
