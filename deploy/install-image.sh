#!/bin/sh
# Install vilago on a Linux machine from its published image (#1793).
#
#   curl -fsSL https://vilago.dev/install.sh | sh
#
# Or download it, check it against the sha256 published beside it, read it,
# and then run it:
#
#   curl -fsSLO https://vilago.dev/install.sh
#   sha256sum install.sh        # the same as https://vilago.dev/install.sh.sha256
#   sh install.sh
#
# **This is the script vilago.dev serves**, byte for byte, as `install.sh`.
# `deploy/install.sh` is a different thing: it builds vilago from source and
# runs it under systemd, for a maintainer's machine.
#
# What it does, as root on a new machine:
#   1. Checks the machine: Linux, x86_64, enough free disk. Docker is here, or
#      it offers to install it the distribution's way, never silently, and
#      Docker starts at boot.
#   2. Pulls the image (VILAGO_IMAGE).
#   3. Does the first run on a new volume, `vilago-home`: one agent and its
#      chat account, and no AI key. Then it starts the container `vilago`,
#      restarting always, with no ports.
#   4. Prints the invite: a QR, and a link to open on your device (a phone or
#      computer running Delta Chat). It's also written to ~/vilago-invite.txt
#      and to this machine's console, so a cloud's browser console shows it
#      with no SSH key. After you join, you choose an AI in the Vilago app's
#      Setup.
#
# **Run it again to update.** It pulls the image again and, when it changed,
# replaces the container and keeps the volume. It never does a first run on a
# volume that already exists.
#
# **Less than 2 GB of memory gets a warning, not a refusal** (Yuki,
# 2026-12-05): it installs and joins in less, but agents at work need more.
#
# **It refuses rather than guesses**: a `vilago` container or a `vilago-home`
# volume it didn't make, a volume with no install in it, a key or a relay for
# a machine that already has an install, or a missing key after --key.
#
# Options:
#   --no-pull          use VILAGO_IMAGE as it's already loaded here (tests,
#                      or an image copied in with `docker load`); don't pull
#   --install-docker   install Docker without asking, when it's missing
#   --chatmail DOMAIN  the chatmail relay for the new install's accounts
#                      (also VILAGO_CHATMAIL; the default is setup's own)
#   --key KEY          an OpenRouter key for the first run (also
#                      OPENROUTER_API_KEY). The less safe way: see below.
#
# Environment:
#   VILAGO_IMAGE            the image to install
#   VILAGO_BOOT_ANYWAY=1    go on though nothing here starts Docker at boot
#   VILAGO_DEPLOY_ANYWAY=1  update even while an agent is in the middle of a turn
#
# **A key here is the less safe way.** --key puts it on this command line, so
# `ps` and your shell's history can see it. On a cloud machine it usually goes
# in the user-data, which stays readable inside the machine for its whole
# life. Choosing an AI in the Vilago app's Setup, after you join, keeps the
# key off this machine's command line and out of the cloud's settings. When
# you do give one, it goes only into the volume's `secrets/`, by setup: never
# into a file this script leaves, never into its output, and never into the
# container's environment after the first run.
#
# Everything is in functions and `main` runs on the last line, so a download
# cut off halfway runs nothing.
set -eu

# **The image, one setting** (#1793). `deploy/publish-image.sh` reads its
# default from this line too, so the two can't name different places. It was
# empty until launch day (#487); from launch it names the published image.
VILAGO_DEFAULT_IMAGE="ghcr.io/vilago-hq/vilago:stable"

CONTAINER=vilago
VOLUME=vilago-home
# **What makes a container or a volume ours.** Anything named `vilago` or
# `vilago-home` without it was made some other way -- by hand, by
# `deploy/compose.yaml`, by a maintainer's deploy -- and may hold somebody's
# install, so this script leaves it alone.
LABEL=dev.vilago.install
HOME_IN_IMAGE=/home/vilago/.vilago
# The image is about 2 GB, an update briefly keeps two, and the agents' work
# needs room after that.
MIN_FREE_GB=5
# **2 GB of memory at least** (Yuki, 2026-12-05): each agent's turn takes about
# 230 MB more while it works, and an install with 12 agents uses about 3 GB
# (base, MEASURED 2026-12-05). A 2 GB server shows the system a little less
# (1909 MB on Hetzner's CPX12, a 1 GB one 927 MB: MEASURED 2026-12-05), so the
# line is drawn at 1.5.
MIN_MEMORY_MB=1500
# How long a new container has to stay up before it counts as started.
SETTLE_SECONDS=10

say() { printf '%s\n' "$*"; }
refuse() {
  printf 'vilago install: %s\n' "$*" >&2
  exit 1
}

usage() {
  cat <<'EOF'
Install vilago from its published image, or update it.

  sh install.sh [--no-pull] [--install-docker] [--chatmail DOMAIN] [--key KEY]

  --no-pull          use VILAGO_IMAGE as it's already loaded here; don't pull
  --install-docker   install Docker without asking, when it's missing
  --chatmail DOMAIN  the chatmail relay for the new install's accounts
  --key KEY          an OpenRouter key for the first run (less safe: you can
                     choose an AI in the Vilago app's Setup after you join
                     instead)

Run it again to update. Read the top of the script for the details.
EOF
}

parse_args() {
  NO_PULL=0
  INSTALL_DOCKER=0
  CHATMAIL=${VILAGO_CHATMAIL:-}
  KEY=""
  KEY_GIVEN=0
  if [ -n "${OPENROUTER_API_KEY:-}" ]; then
    KEY=$OPENROUTER_API_KEY
    KEY_GIVEN=1
  fi
  while [ $# -gt 0 ]; do
    case $1 in
      --no-pull) NO_PULL=1 ;;
      --install-docker) INSTALL_DOCKER=1 ;;
      --chatmail)
        [ $# -ge 2 ] || refuse "--chatmail needs a domain."
        CHATMAIL=$2
        shift
        ;;
      --chatmail=*) CHATMAIL=${1#*=} ;;
      --key)
        [ $# -ge 2 ] || refuse "--key needs a key after it."
        KEY=$2
        KEY_GIVEN=1
        shift
        ;;
      --key=*)
        KEY=${1#*=}
        KEY_GIVEN=1
        ;;
      -h | --help)
        usage
        exit 0
        ;;
      -*)
        usage >&2
        refuse "unknown option: $1"
        ;;
      *)
        # Not echoed: a key pasted without --key in front of it would be.
        usage >&2
        refuse "unexpected argument (not shown, in case it's a key)."
        ;;
    esac
    shift
  done
  # **Only the first run's `docker run` sees the key**, and only by name.
  unset OPENROUTER_API_KEY
  if [ "$KEY_GIVEN" = 1 ]; then
    case $KEY in
      "" | *[![:graph:]]*) refuse "--key needs a key: it's empty or has spaces in it." ;;
    esac
  fi
  if [ -n "$CHATMAIL" ]; then
    case $CHATMAIL in
      -* | *[!A-Za-z0-9.-]*) refuse "--chatmail takes a domain, such as nine.testrun.org." ;;
    esac
  fi
}

check_machine() {
  os=$(uname -s)
  [ "$os" = Linux ] || refuse "vilago runs on Linux, and this is $os."
  arch=$(uname -m)
  case $arch in
    x86_64 | amd64) ;;
    *) refuse "the image is built for x86_64 only, for now, and this machine is $arch." ;;
  esac
  # Where Docker keeps images, when it's running to say; else where it would.
  dir=$(docker info --format '{{.DockerRootDir}}' 2>/dev/null || true)
  [ -n "$dir" ] && [ -d "$dir" ] || dir=/var/lib
  free_kb=$(df -Pk "$dir" | awk 'NR == 2 { print $4 }')
  case $free_kb in
    "" | *[!0-9]*) refuse "couldn't tell how much disk is free at $dir." ;;
  esac
  free_gb=$((free_kb / 1024 / 1024))
  [ "$free_gb" -ge "$MIN_FREE_GB" ] ||
    refuse "vilago needs at least $MIN_FREE_GB GB free at $dir, and there's $free_gb GB."
  # Memory, from getconf rather than /proc/meminfo, so a test can stand in
  # for it. Not told: no warning.
  pages=$(getconf _PHYS_PAGES 2>/dev/null || true)
  page=$(getconf PAGESIZE 2>/dev/null || true)
  case $pages:$page in
    :* | *: | *[!0-9:]*) ;;
    *)
      mem_mb=$((pages * (page / 1024) / 1024))
      [ "$mem_mb" -ge "$MIN_MEMORY_MB" ] ||
        say "Warning: this machine has $mem_mb MB of memory, and vilago needs at least 2 GB. It will install, but agents may stop when it runs out."
      ;;
  esac
}

is_root() { [ "$(id -u)" = 0 ]; }
have_systemd() { [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1; }
# Whether there's a person at a terminal to ask. Not stdin: under
# `curl | sh` that's the script itself.
can_ask() { (: </dev/tty) 2>/dev/null; }

os_release() { sed -n "s/^$1=//p" /etc/os-release 2>/dev/null | tr -d '"' | head -n 1; }

offer_docker() {
  id=$(os_release ID)
  like=$(os_release ID_LIKE)
  pm=""
  case $id in
    debian | ubuntu) pm=apt ;;
    fedora) pm=dnf ;;
    *)
      case " $like " in
        *" debian "* | *" ubuntu "*) pm=apt ;;
      esac
      ;;
  esac
  [ -n "$pm" ] || refuse "Docker isn't installed, and this script only installs it on Debian, Ubuntu and Fedora. Install Docker (https://docs.docker.com/engine/install/), then run this again."
  case $pm in
    apt) what="the docker.io package with apt-get" ;;
    dnf) what="the moby-engine package with dnf" ;;
  esac
  if [ "$INSTALL_DOCKER" != 1 ]; then
    can_ask || refuse "Docker isn't installed, and there's no terminal to ask you about installing it. To let this script install $what, run it again with --install-docker."
    printf 'Docker is not installed. Install %s now? [y/N] ' "$what" >/dev/tty
    answer=""
    read -r answer </dev/tty || answer=""
    case $answer in
      y | Y | yes | Yes | YES) ;;
      *) refuse "vilago runs in Docker. Install it, then run this again." ;;
    esac
  fi
  is_root || refuse "installing Docker needs root. Run this again as root, or with sudo."
  say "Installing Docker ($what)..."
  case $pm in
    apt)
      DEBIAN_FRONTEND=noninteractive apt-get update -q &&
        DEBIAN_FRONTEND=noninteractive apt-get install -y -q docker.io
      ;;
    dnf) dnf install -y -q moby-engine ;;
  esac || refuse "installing Docker failed (above)."
}

ensure_docker() {
  command -v docker >/dev/null 2>&1 || offer_docker
  # **`restart: always` holds only if Docker itself starts at boot**, and
  # nothing fails at install time when it won't: weeks later the machine
  # reboots and vilago is simply gone. So it's checked with `is-enabled`, not
  # `is-active`, as `deploy/up.sh` does, and set when it isn't.
  if [ "${VILAGO_BOOT_ANYWAY:-}" = 1 ]; then
    say "Not checking that Docker starts at boot (VILAGO_BOOT_ANYWAY=1)."
  elif have_systemd; then
    if ! systemctl is-enabled --quiet docker 2>/dev/null; then
      is_root || refuse "Docker isn't set to start at boot, so vilago wouldn't come back after a restart. Run: sudo systemctl enable --now docker"
      say "Setting Docker to start at boot (systemctl enable --now docker)."
      systemctl enable --now docker ||
        refuse "couldn't set Docker to start at boot (above). If something else starts it at boot (Docker from a snap, say), run this again with VILAGO_BOOT_ANYWAY=1."
    fi
  else
    refuse "there's no systemd here to start Docker at boot, so vilago wouldn't come back after a restart. If something else starts Docker at boot, run this again with VILAGO_BOOT_ANYWAY=1."
  fi
  docker info >/dev/null 2>&1 ||
    refuse "can't reach Docker. Run this as root, or as a user in the docker group, with Docker running."
}

# `ours`, `foreign` or `none`, for the container or volume named $2.
ownership() {
  docker "$1" inspect "$2" >/dev/null 2>&1 || {
    echo none
    return
  }
  case $1 in
    container) mark=$(docker container inspect --format "{{ index .Config.Labels \"$LABEL\" }}" "$2" 2>/dev/null) || mark="" ;;
    volume) mark=$(docker volume inspect --format "{{ index .Labels \"$LABEL\" }}" "$2" 2>/dev/null) || mark="" ;;
  esac
  if [ "$mark" = 1 ]; then echo ours; else echo foreign; fi
}

# Whether the volume has an install in it. Asked with the image, so it works
# the same under rootless Docker and Docker Desktop, where the volume isn't a
# directory on this machine.
has_install() {
  rc=0
  docker run --rm --network none -v "$VOLUME:/v:ro" --entrypoint test "$IMAGE" -f /v/state.json || rc=$?
  case $rc in
    0) return 0 ;;
    1) return 1 ;;
    *) refuse "couldn't look inside the volume $VOLUME (docker exited $rc)." ;;
  esac
}

get_image() {
  if [ "$NO_PULL" = 1 ]; then
    docker image inspect "$IMAGE" >/dev/null 2>&1 ||
      refuse "--no-pull, but there's no image $IMAGE loaded here."
    say "Using $IMAGE as it's loaded here (--no-pull)."
  else
    say "Pulling $IMAGE..."
    docker pull -q "$IMAGE" >/dev/null || refuse "couldn't pull $IMAGE (above)."
  fi
}

image_id() { docker image inspect --format '{{.Id}}' "$1"; }
short() {
  s=${1#sha256:}
  printf '%.12s' "$s"
}

# The long-running container: restarting always, an init to reap orphans, the
# 30 seconds `deploy/compose.yaml` gives the harness to hand back its turns,
# the volume, and no ports and no key.
start_container() {
  docker run -d --name "$CONTAINER" --label "$LABEL=1" \
    --restart always --init --stop-timeout 30 \
    -v "$VOLUME:$HOME_IN_IMAGE" "$IMAGE" >/dev/null
}

# Running, and not started again, SETTLE_SECONDS after it was started: a
# container that exits at once comes back under `restart: always` and would
# look running. Its start time says so, where a restart count needn't.
stays_up() {
  t0=$(docker container inspect --format '{{.State.StartedAt}}' "$CONTAINER" 2>/dev/null || echo missing)
  sleep "$SETTLE_SECONDS"
  st=$(docker container inspect --format '{{.State.Status}} {{.State.StartedAt}}' "$CONTAINER" 2>/dev/null || echo missing)
  [ "$st" = "running $t0" ]
}

last_lines() {
  say "Its last lines:" >&2
  docker logs --tail 15 "$CONTAINER" 2>&1 | redact | sed 's/^/  /' >&2 || true
}

# The key, if any, cut out of anything shown. Through the environment, not an
# argument, so it isn't on awk's command line either.
redact() {
  K=$KEY awk 'BEGIN { k = ENVIRON["K"] }
    { if (k != "") while ((i = index($0, k)) > 0) $0 = substr($0, 1, i - 1) "[key]" substr($0, i + length(k)); print }'
}

# Every console the kernel writes to (`tty1`, `ttyS0`...), so the browser
# console of any cloud shows the invite. VILAGO_CONSOLES replaces the list,
# for tests.
consoles() {
  if [ -n "${VILAGO_CONSOLES+set}" ]; then
    printf '%s\n' "$VILAGO_CONSOLES"
  elif [ -r /sys/class/tty/console/active ]; then
    tr ' ' '\n' </sys/class/tty/console/active | while read -r c; do
      [ -z "$c" ] || printf '/dev/%s\n' "$c"
    done
  else
    echo /dev/console
  fi
}

first_run() {
  docker volume create --label "$LABEL=1" "$VOLUME" >/dev/null
  say "Setting up the first agent and its chat account. This takes a minute or so..."
  if [ -n "$KEY" ]; then
    set -- --provider openrouter
  else
    set -- --no-provider
  fi
  [ -z "$CHATMAIL" ] || set -- "$@" --chatmail "$CHATMAIL"
  rc=0
  if [ -n "$KEY" ]; then
    # **By name**: the value is in docker's environment, not on its command
    # line, and this container is removed when setup ends.
    OPENROUTER_API_KEY=$KEY docker run --rm --name vilago-first-run -e OPENROUTER_API_KEY \
      -v "$VOLUME:$HOME_IN_IMAGE" "$IMAGE" setup --no-serve "$@" >"$WORK/setup.out" 2>&1 || rc=$?
  else
    docker run --rm --name vilago-first-run \
      -v "$VOLUME:$HOME_IN_IMAGE" "$IMAGE" setup --no-serve "$@" >"$WORK/setup.out" 2>&1 || rc=$?
  fi
  if [ "$rc" != 0 ]; then
    redact <"$WORK/setup.out" | sed 's/^/  /' >&2
    # Made a minute ago by this run, and with no install in it: removed, so
    # running this again starts clean instead of refusing the leftover.
    docker volume rm "$VOLUME" >/dev/null 2>&1 || true
    refuse "the first run failed (above). Its volume was removed, so running this again starts clean."
  fi
  # Kept before the container starts, so it isn't lost if that goes wrong.
  keep_invite
  start_container
  if ! stays_up; then
    last_lines
    refuse "vilago didn't stay up after its first run. The install is kept in the volume $VOLUME${file:+, with its invite in $file}, and running this again starts it again."
  fi
  if [ -n "$KEY" ]; then print_invite; else print_invite 1; fi
}

# Where the invite is kept on this machine.
invite_file() {
  if is_root; then echo /root/vilago-invite.txt; else echo "${HOME:-.}/vilago-invite.txt"; fi
}

# The invite, in ~/vilago-invite.txt and on the consoles. The QR is there when
# this run's setup drew one.
keep_invite() {
  url=$(docker run --rm --network none -v "$VOLUME:/v:ro" --entrypoint cat "$IMAGE" /v/invite.txt | head -n 1) || url=""
  [ -n "$url" ] || refuse "there's no invite in the volume $VOLUME."
  # **The QR is setup's own**: the lines it drew, made of block characters.
  # Nothing on a new machine draws one, and the image has nothing but vilago
  # to draw it with.
  qr=$(LC_ALL=C grep -E '^[█▀▄ ]+$' "$WORK/setup.out" 2>/dev/null | LC_ALL=C grep '█' || true)
  file=$(invite_file)
  {
    say "$url"
    say ""
    [ -z "$qr" ] || say "$qr"
    say ""
    say "This is your vilago's invite. Scan the QR with Delta Chat, or open the"
    say "link on your device (a phone or computer running Delta Chat)."
  } >"$WORK/invite"
  (umask 077 && rm -f "$file" && cp "$WORK/invite" "$file") || file=""
  for dev in $(consoles); do
    [ -w "$dev" ] || continue
    # A serial console with nobody on it mustn't hold the install up.
    { printf '\nvilago:\n' && cat "$WORK/invite" && printf '\n'; } |
      timeout 5 tee -- "$dev" >/dev/null 2>&1 || true
  done
}

# $1 is 1 when the AI is still to be chosen.
print_invite() {
  say ""
  say "vilago is running. To join it, scan this with Delta Chat on your device,"
  say "or open the link there:"
  say ""
  [ -z "$qr" ] || say "$qr"
  say ""
  say "  $url"
  say ""
  [ -z "$file" ] || say "The invite is also in $file, and on this machine's console."
  [ "${1:-}" != 1 ] || say "Once you've joined, choose an AI in the Vilago app's Setup."
  say "Run this script again to update vilago."
}

update() {
  # **What an update cut off halfway left** (j2's review of #2128): the old
  # container, set aside as `vilago-old`. With no `vilago` beside it, it was
  # cut off between the rename and the new start, so `vilago-old` is the last
  # one that worked: it's put back, to run or be updated as ever. With a
  # `vilago` there, the new one had started, and the old one goes.
  if [ "$O" = ours ]; then
    if [ "$C" = ours ]; then
      docker rm -f "$CONTAINER-old" >/dev/null
    else
      docker rename "$CONTAINER-old" "$CONTAINER"
      C=ours
      say "Put back the vilago an earlier update had set aside."
    fi
  fi
  new=$(image_id "$IMAGE")
  if [ "$C" = none ]; then
    start_container
    stays_up || {
      last_lines
      refuse "vilago didn't stay up. Its install is kept in the volume $VOLUME."
    }
    # **A first run cut off after its setup** (j2's review): setup finished,
    # and the script was gone before it kept the invite. So it's kept now,
    # from the volume, with no QR, since there's no setup's output to draw it.
    if [ -e "$(invite_file)" ]; then
      say "vilago is running again, on its install in the volume $VOLUME."
    else
      keep_invite
      print_invite
    fi
    return
  fi
  # **Ours always restarts**: an update cut off with it set aside may have
  # left it `no`.
  docker update --restart always "$CONTAINER" >/dev/null
  old=$(docker container inspect --format '{{.Image}}' "$CONTAINER")
  if [ "$old" = "$new" ]; then
    # `restarting` too: up to date, but not up.
    if [ "$(docker container inspect --format '{{.State.Status}}' "$CONTAINER")" != running ]; then
      docker restart -t 30 "$CONTAINER" >/dev/null
      stays_up || {
        last_lines
        refuse "vilago didn't stay up. Its install is kept in the volume $VOLUME."
      }
      say "vilago wasn't running, and is again. It's up to date ($(short "$new"))."
    else
      say "vilago is up to date ($(short "$new")), and running."
    fi
    return
  fi
  # **Not in the middle of a turn**: replacing the container ends it, and the
  # work done so far is lost. The harness keeps one file per running turn in
  # `in-flight/`, inside the volume, so the container is what can list it.
  if [ "${VILAGO_DEPLOY_ANYWAY:-}" != 1 ]; then
    busy=$(docker exec "$CONTAINER" sh -c 'ls -A "${VILAGO_HOME:-$HOME/.vilago}/in-flight" 2>/dev/null | wc -l' 2>/dev/null || echo 0)
    [ "${busy:-0}" -eq 0 ] ||
      refuse "an agent is in the middle of a turn, and updating now would cut it off. The new image is downloaded: run this again in a few minutes, or with VILAGO_DEPLOY_ANYWAY=1."
  fi
  say "Updating vilago: image $(short "$old") -> $(short "$new")."
  # **The old container is kept, stopped, until the new one stays up, and
  # never restarts by itself meanwhile** (j2's review of #2128). Docker
  # starts an `always` container again whenever its daemon starts, stopped or
  # not -- MEASURED by j2, 2026-12-02 -- so an update cut off here, then a
  # reboot or a Docker upgrade, would run the old and the new on one volume:
  # two harnesses in one home. So `no` comes before the stop, and the rollback
  # puts `always` back.
  docker update --restart no "$CONTAINER" >/dev/null
  docker stop -t 30 "$CONTAINER" >/dev/null
  docker rename "$CONTAINER" "$CONTAINER-old"
  if start_container && stays_up; then
    docker rm "$CONTAINER-old" >/dev/null
    # Its disk back, when nothing else uses it: on a small machine, two
    # images is 4 GB.
    docker image rm "$old" >/dev/null 2>&1 || true
    say "Updated. The install in the volume $VOLUME is unchanged."
  else
    last_lines
    docker rm -f "$CONTAINER" >/dev/null 2>&1 || true
    docker rename "$CONTAINER-old" "$CONTAINER"
    docker update --restart always "$CONTAINER" >/dev/null
    docker start "$CONTAINER" >/dev/null
    refuse "the new image didn't stay up, so vilago is back on the one it had ($(short "$old"))."
  fi
}

main() {
  parse_args "$@"
  check_machine
  ensure_docker
  IMAGE=${VILAGO_IMAGE:-$VILAGO_DEFAULT_IMAGE}
  [ -n "$IMAGE" ] || refuse "no image to install: this copy of the script doesn't name a published one yet. Set VILAGO_IMAGE to the image to install."

  C=$(ownership container "$CONTAINER")
  O=$(ownership container "$CONTAINER-old")
  V=$(ownership volume "$VOLUME")
  [ "$O" != foreign ] || refuse "there's a container named $CONTAINER-old here that this script didn't make, and an update sets the old vilago aside under that name. Rename or remove it, then run this again."

  [ "$C" != foreign ] || refuse "there's already a container named $CONTAINER here that this script didn't make. It may be another vilago install, so it's left alone. If you know it isn't wanted, remove it (docker rm -f $CONTAINER) and run this again."
  [ "$V" != foreign ] || refuse "there's already a volume named $VOLUME here that this script didn't make. It may hold another install's accounts and keys, so it's left alone."
  [ "$V" != none ] || [ "$C" = none ] || refuse "the container $CONTAINER is here, but its volume $VOLUME isn't."
  if [ "$V" = ours ]; then
    [ "$KEY_GIVEN" = 0 ] || refuse "this machine already has a vilago install (in the volume $VOLUME), and a key is only used on a first run. Add or change the AI in the Vilago app's Setup."
    [ -z "$CHATMAIL" ] || refuse "this machine already has a vilago install (in the volume $VOLUME), and --chatmail or VILAGO_CHATMAIL is only used on a first run."
  fi

  WORK=$(mktemp -d)
  trap 'rm -rf "$WORK"' EXIT
  trap 'exit 130' INT TERM HUP
  get_image
  if [ "$V" = none ]; then
    first_run
  else
    has_install || refuse "the volume $VOLUME has no install in it, and a first run never goes on a volume that's already here. If it's left from a first run that didn't finish, remove it (docker volume rm $VOLUME) and run this again."
    update
  fi
}

main "$@"
