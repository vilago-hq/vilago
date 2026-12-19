#!/usr/bin/env bash
# runthrough-bin.sh -- the SHIPPED image's `vilago`, as the live tests' binary
# (#2164). The daily run-through sets VILAGO_RUNTHROUGH_BIN to this file, and
# the live tests start it where they would start the cargo-built binary, so
# what is tested is the image base will run, not a compile of the same commit.
#
# It runs `vilago` from the image named by VILAGO_RUNTHROUGH_IMAGE (an image
# ID, `sha256:...`, never a tag) in a container of its own:
#   - **named `<prefix>-...`** (VILAGO_RUNTHROUGH_PREFIX, vilago-runthrough),
#     never the install's name, so the run-through removes every one of them
#     at the end of a run, a killed one too (a SIGKILLed `docker run` leaves
#     its container behind, and a test that fails mid-way kills its harness);
#   - **publishing no port**; it is on the host's network, because the
#     live tests' stand-in model listens on the host's loopback. The tests
#     open ephemeral ports only, and build's install is not on the host's
#     network, so nothing here can take a port that install holds;
#   - as the caller's user, with the caller's TMPDIR and working folder at the
#     same paths (the tests keep their scratch homes there) and nothing else
#     of the host's: no home folder, no docker socket, no keys.
# The arguments, the standard streams and the exit status go through. The
# environment goes through for VILAGO_*, RUST_*, HOME, TMPDIR, LANG and TZ
# only: no tokens, no keys, nothing else a caller had.
set -u
IMAGE=${VILAGO_RUNTHROUGH_IMAGE:-}
PREFIX=${VILAGO_RUNTHROUGH_PREFIX:-vilago-runthrough}
if ! [[ $IMAGE =~ ^sha256:[0-9a-f]{64}$ ]]; then
  echo "runthrough-bin: VILAGO_RUNTHROUGH_IMAGE must be an image ID (sha256:...), not '${IMAGE}'" >&2
  exit 2
fi
if ! [[ $PREFIX =~ ^[a-z][a-z0-9_.-]{3,40}$ ]] || [ "$PREFIX" = vilago ]; then
  echo "runthrough-bin: VILAGO_RUNTHROUGH_PREFIX is not a usable container name" >&2
  exit 2
fi
TMP=${TMPDIR:-/tmp}
TMP=$(cd "$TMP" 2>/dev/null && pwd -P) || { echo "runthrough-bin: TMPDIR is not a folder" >&2; exit 2; }
HERE=$(pwd -P)
args=(run --rm -i --init --name "${PREFIX}-$$-${RANDOM}" --label "vilago-runthrough=1"
  --network host --user "$(id -u):$(id -g)" --security-opt no-new-privileges
  -v "$TMP:$TMP" -w "$HERE" --entrypoint /usr/local/bin/vilago)
case $HERE in "$TMP" | "$TMP"/*) ;; *) args+=(-v "$HERE:$HERE") ;; esac
while IFS= read -r name; do
  case $name in
    VILAGO_RUNTHROUGH_* | VILAGO_CONFORMANCE_* | VILAGO_RIG_* | VILAGO_JOIN_*) ;; # the run's own, not the harness's
    VILAGO_* | RUST_* | HOME | TMPDIR | LANG | TZ) args+=(-e "$name") ;;
  esac
done < <(compgen -e)
exec docker "${args[@]}" "$IMAGE" "$@"
