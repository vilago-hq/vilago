#!/usr/bin/env bash
# Install the harness as a supervised systemd user service.
#   ./deploy/install.sh
# Re-run it after any rebuild; it is idempotent.
#
# This one builds from source, for a maintainer's machine. The one vilago.dev
# serves, which installs the published image, is `deploy/install-image.sh`.
set -euo pipefail
cd "$(dirname "$0")/.."
HOME_DIR="${VILAGO_HOME:-$HOME/.vilago}"

# **Refuse to restart on top of a turn in flight.**
#
# A restart kills the turn mid-call. `recover_dropped_work` picks the row back
# up, so nothing is LOST -- but the model work is redone from the start and
# the person watching sees a build stall with no reason given. MEASURED
# 2026-09-18: a deploy landed 473 seconds into j1's work turn, and the row
# that was nearly done took another twenty-five minutes to reach the room.
#
# **A file, not a log grep.** The harness writes one per running turn into
# `in-flight/` and removes it when the turn ends; it clears the directory at
# boot, so a crash cannot leave a stale one blocking every future deploy. The
# repository's own rule is to gate on a status rather than on parsed output --
# a grep that silently stops matching after a log line is reworded is a gate
# that silently stops gating.
#
# `VILAGO_DEPLOY_ANYWAY=1` overrides, for when the harness is wedged and
# restarting it IS the fix.
#
# **A marker only means anything while the harness is RUNNING.** The harness
# clears the directory at boot and removes each file when its turn ends, but
# an unclean stop -- `systemctl stop` mid-turn, a kill, a crash -- leaves one
# behind. MEASURED 2026-09-19, by doing it: the service was stopped with a
# turn in flight, and the deploy that would have restarted it then refused
# because of the file the stop had stranded. The boot-clear cannot help,
# because booting is what the refusal is preventing. So the liveness check
# comes first: no process, no turns, and the markers are debris.
BUSY_DIR="$HOME_DIR/in-flight"
running() { systemctl --user is-active --quiet vilago.service; }
if running && [ -d "$BUSY_DIR" ] && [ -n "$(ls -A "$BUSY_DIR" 2>/dev/null)" ]; then
  if [ "${VILAGO_DEPLOY_ANYWAY:-}" = "1" ]; then
    echo "NOTE: $(ls "$BUSY_DIR" | tr '\n' ' ')is mid-turn; restarting anyway"
  else
    echo "REFUSED: a turn is in flight -- $(ls "$BUSY_DIR" | tr '\n' ' ')"
    echo "  Nothing was built, installed or restarted."
    echo "  Wait for the turn, or: VILAGO_DEPLOY_ANYWAY=1 $0"
    exit 1
  fi
fi

cargo build --release -p vilago

# **Where cargo ACTUALLY put it, asked rather than assumed.**
#
# This used to install the literal relative path `target/release/vilago`, which
# agrees with the build above only when nothing redirects cargo's output. Both
# `CARGO_TARGET_DIR` in the environment and `build.target-dir` in a
# `.cargo/config.toml` redirect it, and the merge agent runs its gate with
# `CARGO_TARGET_DIR` pointed at a shared target directory.
#
# Carried into this script, that builds THERE and installs from `target/` HERE.
# In a fresh worktree it fails loudly, because that path does not exist. In a
# long-lived checkout it EXISTS and can be arbitrarily old -- so the service
# restarts on a stale binary while `installed-from` confidently names the new
# commit, and nothing in the output says otherwise. A near miss on the
# 2026-09-22 deploy, avoided by `env -u CARGO_TARGET_DIR` as a habit rather
# than by anything in here.
#
# The second invocation is a cached no-op: cargo re-emits the artifact line for
# an up-to-date build, so this reports the path without rebuilding.
VILAGO_BIN=$(cargo build --release -p vilago --message-format=json 2>/dev/null \
  | sed -n 's/.*"executable":"\([^"]*vilago\)".*/\1/p' | tail -1)
if [ -z "${VILAGO_BIN:-}" ] || [ ! -x "$VILAGO_BIN" ]; then
  echo "REFUSED: cargo reported no vilago executable to install."
  echo "  Nothing was installed and nothing was restarted."
  exit 1
fi

mkdir -p ~/.local/bin ~/.config/systemd/user
# ONE directory for everything the harness owns: accounts (which hold private
# OpenPGP keys), timelines, and config.toml (which holds API keys). 700 because
# of both, and it was too loose before either of them moved in.
mkdir -p "$HOME_DIR"
chmod 700 "$HOME_DIR"

# Migrate an install that predates the move, rather than silently starting with
# no configuration and a service that will not boot.
if [ -f ~/.config/vilago/vilago.env ] && [ ! -f "$HOME_DIR/vilago.env" ]; then
  mv ~/.config/vilago/vilago.env "$HOME_DIR/vilago.env"
  echo "moved vilago.env into $HOME_DIR"
  rmdir ~/.config/vilago 2>/dev/null || true
fi

# Installed, NOT run from the build directory: a `cargo build` would otherwise
# swap the executable out from under a running service. `$VILAGO_BIN` is what
# cargo said it built, not a path this script guessed -- see above.
install -m 755 "$VILAGO_BIN" ~/.local/bin/vilago
install -m 644 deploy/vilago.service ~/.config/systemd/user/vilago.service
[ -f "$HOME_DIR/vilago.env" ] || install -m 600 deploy/vilago.env.example "$HOME_DIR/vilago.env"
# **The service runs with the PATH this was installed from** (#304). A systemd
# user manager starts with a short PATH of its own -- MEASURED on Ubuntu 24.04,
# 2026-09-24, it has neither ~/.local/bin, where claude's installer and this
# script both put their binaries, nor Homebrew's mise -- so a service that
# found nothing this shell had failed every turn. Written once; a PATH already
# in the file is the operator's and is left alone.
if ! grep -q '^PATH=' "$HOME_DIR/vilago.env"; then
  # Absolute directories only: a relative one means wherever the service
  # runs, not where this ran.
  printf 'PATH="%s"\n' "$(printf '%s' "$PATH" | tr ':' '\n' | grep '^/' | paste -sd: -)" \
    >> "$HOME_DIR/vilago.env"
  echo "wrote this shell's PATH into $HOME_DIR/vilago.env for the service"
fi
[ -f "$HOME_DIR/config.toml" ] || {
  install -m 600 deploy/config.toml.example "$HOME_DIR/config.toml"
  echo "wrote $HOME_DIR/config.toml — set the claude-code bin path before starting"
}
# It holds API keys whether it was just written or has been there for months.
chmod 600 "$HOME_DIR/config.toml" "$HOME_DIR/vilago.env" 2>/dev/null || true

# **Asked again, immediately before the restart.** The check at the top is
# there to avoid a pointless six-minute build; this one is the one that has to
# be right. A turn can start at any moment during that build, and killing it
# is the whole thing being prevented.
if running && [ -d "$BUSY_DIR" ] && [ -n "$(ls -A "$BUSY_DIR" 2>/dev/null)" ] \
   && [ "${VILAGO_DEPLOY_ANYWAY:-}" != "1" ]; then
  echo "REFUSED: a turn started while this built -- $(ls "$BUSY_DIR" | tr '\n' ' ')"
  echo "  The binary is built and installed; nothing was restarted, and"
  echo "  $HOME_DIR/installed-from still names the build that IS running."
  echo "  Re-run when it is idle, or: VILAGO_DEPLOY_ANYWAY=1 $0"
  exit 1
fi

# **Start it: systemd --user where it works, a detached process where it does
# not** (#198). A cloud VM (Hetzner root, or AWS/DO `ubuntu`) may have no user
# session bus, and an agent on such a box daemonises with setsid rather than
# assume systemd. `show-environment` is the probe: it succeeds only when the
# user manager is actually reachable.
if systemctl --user show-environment >/dev/null 2>&1; then
  systemctl --user daemon-reload
  systemctl --user enable vilago.service
  # RESTART, not `enable --now`. `--now` starts a stopped unit and does nothing
  # at all to a running one, so re-running this after a rebuild installed the new
  # binary and left the old one serving -- while printing "active (running)" and
  # looking like a successful deploy. MEASURED: installed at 21:16, still running
  # the 21:12 process.
  systemctl --user restart vilago.service
  STARTED="systemd --user (survives logout with linger, and reboot)"
else
  echo "systemctl --user is not usable here; starting a detached process instead."
  # No unit to restart, so this cannot swap a running harness the way the
  # RESTART above does: one already serving holds the home lock and
  # `run --detach` is refused rather than starting a second. Upgrading one in
  # place needs a supervisor; on a fresh VM there is none running and this is
  # the first start.
  if ! "$HOME/.local/bin/vilago" run --detach; then
    echo "REFUSED: could not start in the background."
    echo "  If an older harness is already running it holds $HOME_DIR/harness.lock;"
    echo "  stop that process and re-run this."
    exit 1
  fi
  STARTED="vilago run --detach (NOT restart-safe and does not survive reboot; a supervisor would add both)"
fi

# **Which build is running, recorded where the harness can read it, and
# written only once it IS running.**
#
# There is one binary path and one systemd unit, so two sessions deploying
# from two worktrees overwrite each other -- and nothing about the running
# process says whose it is. MEASURED 2026-09-18: several minutes went into
# diagnosing "repeats after the fix", which were really a build from two
# minutes before the fix, and the only thing that settled it was comparing
# the deploy timestamp against the log by hand.
#
# **After the restart, not before.** It used to be written beside the
# `install`, which was fine while nothing could refuse in between. The
# in-flight guard can, and a marker naming a build that was never started is
# the exact confusion this file exists to prevent.
#
# Best-effort: a tree with no git, or a dirty one, must not fail an install.
printf '%s %s\n' \
  "$(git rev-parse --short HEAD 2>/dev/null || echo unknown)$(git diff --quiet 2>/dev/null || echo +dirty)" \
  "$(pwd)" > "$HOME_DIR/installed-from" 2>/dev/null || true

echo "started: $STARTED"
if systemctl --user show-environment >/dev/null 2>&1; then
  # Without linger the service stops at logout and does not start at boot.
  if [ "$(loginctl show-user "$USER" --property=Linger --value)" != "yes" ]; then
    echo "NOTE: run  sudo loginctl enable-linger $USER  so it survives logout and reboot"
  fi
  systemctl --user status vilago.service --no-pager | head -5
else
  echo "NOTE: watch $HOME_DIR/run.log; the harness will not come back after a reboot."
fi
