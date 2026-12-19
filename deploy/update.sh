#!/usr/bin/env bash
# Bring a container install up to date: the code, the image -- with a fresh
# OS layer -- and the container, in one step (#943).
#   ./deploy/update.sh          pull, rebuild, recreate
#   ./deploy/update.sh --back   go back to the image before the last update
#
# **Why it exists.** Re-running `./deploy/up.sh` after a `git pull` changes
# nothing: `compose up -d` reuses the image it finds under `localhost/vilago:dev`.
# And a plain rebuild reuses the cached apt layer, so the image keeps the OS
# packages of whenever it was first built -- MEASURED 2026-10-09 on our own
# install, five days of security fixes behind with every deploy since. This
# rebuilds with `--pull` and a new `APT_REFRESH` (the Containerfile's), so
# the OS's security fixes (Ubuntu's since #2041) arrive with the code.
#
# **What it refuses.** Local changes to the checkout (a pull would have to merge
# them), and a turn in flight: recreating the container ends that turn mid-call,
# as `install.sh` explains. `VILAGO_DEPLOY_ANYWAY=1` overrides the second, for a
# harness that is wedged.
#
# **What `--back` restores.** The image only, kept as `localhost/vilago:prev`
# by the last update. The checkout stays where the update left it, so the next
# update pulls nothing new and rebuilds the same code; say so rather than
# pretend the code went back too.
#
# Compose's own `COMPOSE_FILE` and `COMPOSE_PROJECT_NAME` are honoured, so a
# second install -- or a test -- can run this against its own project.
set -euo pipefail
cd "$(dirname "$0")/.."

die() { echo "deploy/update.sh: $*" >&2; exit 1; }
export COMPOSE_FILE="${COMPOSE_FILE:-deploy/compose.yaml}"
if command -v docker >/dev/null 2>&1; then
  RUNTIME=docker
elif command -v podman >/dev/null 2>&1; then
  RUNTIME=podman
else
  die "no docker and no podman on PATH"
fi
compose() { $RUNTIME compose "$@"; }
# The image compose runs, as the compose file names it.
# `config --images` is Docker Compose v2's; podman-compose may not have it,
# so the files' own `image:` lines are the fallback, the last one winning as
# compose's merge does.
IMAGE="$(compose config --images 2>/dev/null | head -1 || true)"
if [ -z "$IMAGE" ]; then
  IFS=: read -ra files <<<"$COMPOSE_FILE"
  IMAGE="$(grep -hE '^\s+image:' "${files[@]}" 2>/dev/null | tail -1 | awk '{print $2}')"
fi
[ -n "$IMAGE" ] || die "compose names no image in $COMPOSE_FILE"
PREV="${IMAGE%:*}:prev"
# Empty, not a failure, for an image that is not there: the first update has
# none, and under `pipefail` a failed lookup would end the script.
#
# **The whole id, `sha256:...`.** With Docker's containerd image store a short
# id is read as a NAME -- MEASURED: `docker tag 8a6e01b50e9d x` failed with
# "No such image: 8a6e01b50e9d:latest" -- so ids are kept whole and shortened
# only to be printed (`short`).
image_id() { $RUNTIME image inspect --format '{{.Id}}' "$1" 2>/dev/null || true; }
short() { local id="${1#sha256:}"; echo "${id:0:12}"; }
# **The image the container is running**, which is what an update replaces and
# `--back` returns to -- not whatever the tag points at, which a build moves.
running_image() {
  local c
  c="$(compose ps -q vilago 2>/dev/null | head -1)"
  [ -n "$c" ] || return 0
  $RUNTIME inspect --format '{{.Image}}' "$c" 2>/dev/null || true
}

# **A turn in flight, asked of the container itself.** The harness writes one
# file per running turn into `in-flight/` under its home, which here is a
# volume; the container is the one place that can list it.
busy() {
  [ "${VILAGO_DEPLOY_ANYWAY:-}" = "1" ] && return 1
  local n
  n="$(compose exec -T vilago sh -c 'ls -A "$HOME/.vilago/in-flight" 2>/dev/null | wc -l' 2>/dev/null || echo 0)"
  [ "${n:-0}" -gt 0 ]
}
wait_idle() {
  if busy; then
    die "a turn is running. Wait for it, or: VILAGO_DEPLOY_ANYWAY=1 $0 $*"
  fi
}

if [ "${1:-}" = "--back" ]; then
  [ -n "$(image_id "$PREV")" ] || die "there is no $PREV to go back to: no update has run here"
  wait_idle --back
  was="$(image_id "$IMAGE")"
  $RUNTIME tag "$PREV" "$IMAGE"
  compose up -d --force-recreate
  echo "Back on the image before the last update: $(short "$was") -> $(short "$(image_id "$IMAGE")")."
  echo "The checkout is unchanged ($(git rev-parse --short HEAD)); the next update rebuilds it."
  exit 0
fi
[ -z "${1:-}" ] || die "unknown argument: $1 (use --back, or nothing)"

# **Only a clean checkout pulls.** A merge here is a decision for a person.
git diff --quiet && git diff --cached --quiet \
  || die "the checkout has local changes; commit or stash them first"
from="$(git rev-parse --short HEAD)"
# **The OS base, as the Containerfile pins it** (#2041): its runtime `FROM`'s
# name and digest, read before and after the pull, so a pull that moves the
# base says so. Before #2041 it was a floating `debian:trixie-slim`.
base() { sed -n 's|^FROM docker.io/library/\([a-z]*:[^@ ]*\)@\(sha256:[0-9a-f]\{12\}\).*|\1@\2|p' deploy/Containerfile | tail -1; }
base_was="$(base || true)"
git pull --ff-only --quiet || die "git pull --ff-only failed; the checkout has diverged"
to="$(git rev-parse --short HEAD)"
old="$(running_image || true)"
[ -n "$old" ] || old="$(image_id "$IMAGE")"
# **A turn now means not starting**: a build takes minutes, and it would
# only be thrown away.
wait_idle
# **The running image is kept by NAME, before the build moves the tag.** In
# Docker's containerd image store an image with no name left is gone, though a
# container still runs it -- MEASURED: tagging it by its whole id after the
# build failed, "No such image: sha256:05d3...". So `:prev` is taken first, and
# `--back` has something to go back to.
kept=""
if [ -n "$old" ]; then
  if [ "$(image_id "$IMAGE")" = "$old" ]; then
    $RUNTIME tag "$IMAGE" "$PREV" && kept=1
  elif $RUNTIME tag "$old" "$PREV" 2>/dev/null; then
    kept=1
  else
    echo "NOTE: the running image has no name left, so --back will have nothing to return to"
  fi
fi
# The commit `vilago --version` names, as `up.sh` exports it.
export VILAGO_BUILD_COMMIT="$to"
# **Built before anything is stopped**, so a build that fails leaves the
# running container as it was.
compose build --pull --build-arg APT_REFRESH="$(date -u +%Y%m%dT%H%M%SZ)"
new="$(image_id "$IMAGE")"

# **And a turn that started during the build**: the tag goes back to the
# image that is running, so nothing has changed but the checkout.
if busy; then
  [ -n "$kept" ] && $RUNTIME tag "$PREV" "$IMAGE"
  die "a turn started while the image was building, so nothing was swapped. The code is
     pulled; run this again when the turn ends, or: VILAGO_DEPLOY_ANYWAY=1 $0"
fi
compose up -d --force-recreate

echo "Updated: code $from -> $to, image $(short "${old:-none}") -> $(short "$new"), OS base ${base_was:-?} -> $(base || echo ?)."
[ -n "$kept" ] && echo "If it misbehaves: $0 --back"
compose ps
