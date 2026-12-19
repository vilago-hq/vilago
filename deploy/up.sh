#!/usr/bin/env bash
# Bring the harness up as a container, and refuse if it would not come back.
#   ./deploy/up.sh
# Idempotent: re-run it after a rebuild or a config change.
set -euo pipefail
cd "$(dirname "$0")/.."
COMPOSE_FILE="deploy/compose.yaml"

# **`restart: always` is a promise the container runtime keeps only if the
# runtime itself starts at boot**, and that is the step that is invisible when
# it is missed. Nothing fails at install time. The machine reboots weeks later
# and the harness is simply gone, with no log line saying so, because the thing
# that would have written one never started.
#
# MEASURED 2026-09-20: `docker.service` and `podman-restart.service` were both
# `disabled` by default on two different machines here. So this is checked
# rather than assumed, and checked with `is-enabled` -- `is-active` would pass
# on a runtime someone started by hand this morning and that will not be there
# after a reboot.
#
# Gated on the exit status, not on parsed output: `is-enabled` prints several
# words that mean enabled (`enabled`, `enabled-runtime`, `alias`), and matching
# on the text is how a check silently stops checking.
#
# `VILAGO_BOOT_ANYWAY=1` overrides, for when something else supervises the
# runtime. It is read BEFORE the checks, so that it can actually reach them.
SKIP_BOOT_CHECK="${VILAGO_BOOT_ANYWAY:-}"

die() { echo "deploy/up.sh: $*" >&2; exit 1; }

if command -v docker >/dev/null 2>&1; then
  RUNTIME=docker
  compose() { docker compose -f "$COMPOSE_FILE" "$@"; }
  if [ "$SKIP_BOOT_CHECK" != "1" ] && ! systemctl is-enabled --quiet docker 2>/dev/null; then
    die "docker is not enabled at boot, so the harness would not survive a reboot.
     Fix it, then re-run this:

         sudo systemctl enable --now docker

     Or set VILAGO_BOOT_ANYWAY=1 to bring it up regardless -- appropriate only
     when something else is supervising the runtime."
  fi
elif command -v podman >/dev/null 2>&1; then
  RUNTIME=podman
  compose() { podman compose -f "$COMPOSE_FILE" "$@"; }
  # Rootless podman needs BOTH: the restart service to replay `restart: always`
  # at login, and linger so that login happens without a human session.
  if [ "$SKIP_BOOT_CHECK" != "1" ]; then
    missing=""
    systemctl --user is-enabled --quiet podman-restart.service 2>/dev/null \
      || missing="podman-restart.service"
    # `Linger=yes` is the whole output of this property, and loginctl offers no
    # exit status for it, so a string test is what is available here.
    [ "$(loginctl show-user "$USER" --property=Linger 2>/dev/null)" = "Linger=yes" ] \
      || missing="${missing:+$missing and }linger"
    if [ -n "$missing" ]; then
      die "$missing not set, so the harness would not survive a reboot.
     Fix it, then re-run this:

         systemctl --user enable --now podman-restart.service
         sudo loginctl enable-linger $USER

     Or set VILAGO_BOOT_ANYWAY=1 to bring it up regardless."
    fi
  fi
else
  die "no docker and no podman on PATH"
fi

if [ "$SKIP_BOOT_CHECK" = "1" ]; then
  echo "NOTE: boot-survival check skipped (VILAGO_BOOT_ANYWAY=1)"
fi

# **A stop mid-turn costs the turn, not the message.** The harness handles
# SIGTERM by handing back the dedupe claims of turns that have not delivered,
# so the next process answers that message rather than treating every later
# copy as already-handled. What is lost is the model work already done, which a
# person watching sees as a stall with no reason given. `install.sh` refuses
# outright for the systemd path; here the harness home is inside a volume, so
# the in-flight marker directory is not readable from the host without a
# running container to ask. Left as a note rather than as a check that only
# sometimes works.

# The commit the image names, when it is built here: its build context has no
# `.git` for `build.rs` to ask. Kept if already set. `+dirty` when a file the
# binary is built from differs from that commit or is untracked, as `build.rs`
# says it (its `SOURCES`).
if [ -z "${VILAGO_BUILD_COMMIT:-}" ]; then
  VILAGO_BUILD_COMMIT="$(git rev-parse --short HEAD 2>/dev/null || true)"
  if [ -n "$VILAGO_BUILD_COMMIT" ] \
    && [ -n "$(git status --porcelain -- crates Cargo.toml Cargo.lock 2>/dev/null)" ]; then
    VILAGO_BUILD_COMMIT="$VILAGO_BUILD_COMMIT+dirty"
  fi
fi
export VILAGO_BUILD_COMMIT

echo "runtime: $RUNTIME"
compose up -d
echo
compose ps
echo
echo "Logs:    $RUNTIME compose -f $COMPOSE_FILE logs -f"
echo "Pairing: the invite is printed on first run; it is in those logs."
