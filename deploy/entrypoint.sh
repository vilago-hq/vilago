#!/bin/sh
# What the container does when it starts.
#
# **The image used to run `vilago run` directly, and a new install crashlooped.**
# MEASURED 2026-09-21 on a fresh volume: `run` exits with "no state at
# /home/vilago/.vilago/state.json", and `restart: always` then does that for
# ever. `run` serves an install; it does not create one. So something has to
# decide which of the two a starting container is doing, and that is this file.
#
# **First run is opt-in, not inferred from an empty directory.** Auto-running
# `setup` whenever `state.json` is missing would make `compose up` work on a
# fresh install, and would also mean that mounting the WRONG volume -- a typo, a
# named volume that never got created, a bind mount to a path that does not
# exist yet -- silently provisions a second install: a new chatmail account, a
# new identity, a harness answering as somebody who has never existed. With
# `restart: always` there is no crash to notice it by. So an empty home is an
# error unless the operator has said, in this specific container, that a first
# run is what they want.
set -eu

VILAGO_BIN="${VILAGO_BIN:-/usr/local/bin/vilago}"
HOME_DIR="${VILAGO_HOME:-/home/vilago/.vilago}"

# **Anything but the default `run` is passed straight through**, so the image
# stays a normal CLI: `docker compose run --rm vilago setup --json`,
# `... vilago rooms`, `... vilago --help` all still work, and so does anything
# added later without this file having to learn about it.
if [ "${1:-run}" != "run" ]; then
    exec "$VILAGO_BIN" "$@"
fi

if [ ! -f "$HOME_DIR/state.json" ]; then
    if [ "${VILAGO_FIRST_RUN:-}" = "1" ]; then
        # `setup` provisions and then serves, so this replaces `run` rather
        # than preceding it. It is also safe to reach without a terminal: a
        # provider that's named and doesn't answer exits 1 and writes nothing,
        # and with none named and none found it sets up with no AI (#2123),
        # chosen in the Vilago app's Setup after joining.
        exec "$VILAGO_BIN" setup
    fi
    echo "vilago: no install at $HOME_DIR (no state.json)." >&2
    echo "" >&2
    echo "  If this SHOULD be a first run, set VILAGO_FIRST_RUN=1 and start" >&2
    echo "  again; the container will provision an agent and print an invite." >&2
    echo "" >&2
    echo "  If you expected an install here, the volume is probably not the" >&2
    echo "  one you meant. Refusing rather than provisioning a second install" >&2
    echo "  over the top of the mistake." >&2
    exit 1
fi

exec "$VILAGO_BIN" "$@"
