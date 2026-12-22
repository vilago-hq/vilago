#!/usr/bin/env bash
# The real run of deploy/cloud-init.yaml on a cloud server (#1795): what a
# maintainer runs from the build machine, beside making and deleting the
# server through the cloud's API.
#
#   deploy/cloud-init-check.sh user-data           the user data for the run (stdout)
#   deploy/cloud-init-check.sh feed IP IMAGE       docker save IMAGE | the server's docker load
#   deploy/cloud-init-check.sh check IP            the first boot's checks; prints the invite
#   deploy/cloud-init-check.sh again IP            reboot: still one install, running
#   deploy/cloud-init-check.sh rerun IP            a new instance to cloud-init: still one install
#
# **Before launch nothing is published**, so `user-data` is cloud-init.yaml
# with its last step swapped: the run waits for `feed` to copy in the install
# script from this tree, which installs Docker (and then stops: no image yet),
# and for the image `feed` loads from here, tagged localhost/vilago:test, before
# installing with --no-pull. After launch, the file itself is the user data,
# unchanged.
#
# SSH is as root with VILAGO_DROPLET_KEY, a key made for the run and given to
# the server when it's made. Its host key is new each time, so it's kept in a
# known_hosts beside that key, and only for this run.
# The checks are commands for the server, quoted to expand there:
# shellcheck disable=SC2016
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
TEST_IMAGE=localhost/vilago:test

die() {
  echo "cloud-init-check: $*" >&2
  exit 1
}
# Short: a socket's path is at most 108 bytes, and ssh adds 17 making it.
control_path() { echo "${XDG_RUNTIME_DIR:-/tmp}/cic-%C"; }
# **One connection for all the checks** (#1794): a firewall that limits SSH,
# as the DigitalOcean image's `ufw limit ssh` does, refuses the sixth new
# connection within 30 seconds (MEASURED 2026-12-03: "Connection refused" from
# the fifth check on, after the first answer). So they share one, kept a
# minute after the last.
on() {
  local ip=$1
  shift
  local key=${VILAGO_DROPLET_KEY:?set VILAGO_DROPLET_KEY to the SSH key for the run}
  ssh -i "$key" -o BatchMode=yes -o ConnectTimeout=15 -o StrictHostKeyChecking=accept-new \
    -o UserKnownHostsFile="$key.known_hosts" \
    -o ControlMaster=auto -o ControlPath="$(control_path)" -o ControlPersist=60 \
    -o ServerAliveInterval=5 -o ServerAliveCountMax=3 "root@$ip" "$@"
}
# The shared connection closed, before a reboot takes the server away.
off() {
  ssh -o ControlPath="$(control_path)" -O exit "root@$1" >/dev/null 2>&1 || true
}
# Wait until the server answers SSH again, at most 10 minutes.
answers() {
  for _ in $(seq 60); do
    on "$1" true 2>/dev/null && return 0
    sleep 10
  done
  die "$1 never answered SSH"
}
# This boot's id, new at every boot.
boot_id() { on "$1" cat /proc/sys/kernel/random/boot_id 2>/dev/null; }
# **Back from a reboot: SSH answers, from a boot that isn't $2** (j2,
# #2150), at most 10 minutes. A shutdown can be slow, and the old boot
# answering looks like the new one. With $3, the host key is forgotten before
# each try: a new instance has new keys, and the old boot's, learned again,
# would lock out the new one.
rebooted() {
  local ip=$1 old=$2 new_keys=${3:-} id end=$((SECONDS + 600))
  while [ "$SECONDS" -lt "$end" ]; do
    [ -z "$new_keys" ] || ssh-keygen -q -R "$ip" -f "$VILAGO_DROPLET_KEY.known_hosts" >/dev/null 2>&1 || true
    id=$(boot_id "$ip") || id=""
    [ -n "$id" ] && [ "$id" != "$old" ] && return 0
    sleep 10
  done
  die "$ip never came back from its reboot"
}
ok() { echo "  ok   $*"; }
bad() {
  echo "  FAIL $*"
  FAILED=1
}
expect() {
  local what=$1
  shift
  if "$@" >/dev/null 2>&1; then ok "$what"; else bad "$what"; fi
}

user_data() {
  # **runcmd is the file's last section** (j2, #2150): this swaps everything
  # from it to the end, so a section after it would quietly be missing from
  # the run. One is refused instead.
  # **But runcmd's swap-file line stays, ahead of the pre-launch steps**
  # (#2291): it's what makes the swap file on a first boot whose bootcmd had
  # no room, and the run checks for that. It comes first in runcmd, so the
  # pre-launch steps go in at the first step that isn't it, in place of that
  # step and all the rest; runcmd's comments are dropped with them.
  awk -v image="$TEST_IMAGE" '
    swapped && /^[^#[:space:]][^:]*:/ {
      print "cloud-init-check: " $1 " comes after runcmd:, and the run would drop it; keep runcmd last" > "/dev/stderr"
      exit 1
    }
    swapped { next }
    inrun && /^[[:space:]]*#/ { next }
    inrun && /^  - .*\/swapfile/ { print; kept++; next }
    inrun && /^  - / {
      print "  # Pre-launch (#1795): the install script and the image, both from the"
      print "  # build machine (cloud-init-check.sh feed); Docker installed by the"
      print "  # script, which then stops with no image; then the install."
      print "  - [sh, -c, \"i=0; until [ -s /root/vilago-install.sh ]; do i=$((i+1)); [ $i -lt 720 ] || exit 1; sleep 5; done\"]"
      print "  - [sh, -c, \"VILAGO_IMAGE=" image " sh /root/vilago-install.sh --install-docker --no-pull || true\"]"
      print "  - [sh, -c, \"i=0; until docker image inspect " image " >/dev/null 2>&1; do i=$((i+1)); [ $i -lt 720 ] || exit 1; sleep 5; done\"]"
      print "  - [sh, -c, \"VILAGO_IMAGE=" image " sh /root/vilago-install.sh --no-pull\"]"
      swapped = 1
      next
    }
    /^runcmd:$/ { inrun = 1 }
    { print }
    END {
      if (!swapped) {
        print "cloud-init-check: cloud-init.yaml has no runcmd: with a step after its swap line" > "/dev/stderr"
        exit 1
      }
      if (kept != 1) {
        print "cloud-init-check: runcmd in cloud-init.yaml has " kept + 0 " swap-file lines before its other steps, not 1" > "/dev/stderr"
        exit 1
      }
    }
  ' "$here/cloud-init.yaml"
}

feed() {
  local ip=$1 image=$2
  docker image inspect "$image" >/dev/null || die "no image $image here"
  answers "$ip"
  # **The script first**: the first boot waits for it, then installs Docker
  # with it. Copied whole and checked, rather than carried in the user data.
  on "$ip" 'cat >/root/vilago-install.sh.part && chmod 700 /root/vilago-install.sh.part && mv /root/vilago-install.sh.part /root/vilago-install.sh' <"$here/install-image.sh"
  [ "$(on "$ip" 'sha256sum </root/vilago-install.sh')" = "$(sha256sum <"$here/install-image.sh")" ] ||
    die "the install script didn't arrive whole"
  # Docker comes from that; the image waits for it.
  for _ in $(seq 60); do
    on "$ip" 'command -v docker >/dev/null && docker info >/dev/null 2>&1' && break
    sleep 10
  done
  local t0=$SECONDS
  docker save "$image" | gzip -1 | on "$ip" "gunzip | docker load >/dev/null && docker tag '$image' '$TEST_IMAGE'"
  echo "fed $image to $ip as $TEST_IMAGE in $((SECONDS - t0)) s"
}

# How many errors cloud-init had on this boot: `early`, in its first stage
# (init-local, before anything of this file runs), or `file`, in the stages
# where this file runs, less the early ones, which cloud-init repeats in each
# later stage's list (MEASURED 2026-12-05, #2151). `status` itself exits 1
# with an error, and 2 with only a warning, so its answer is read either way.
ci_errors() {
  on "$1" "cloud-init status --format json >/run/cloud-init-check.json; python3 - $2 /run/cloud-init-check.json" <<'PY'
import json, sys
d = json.load(open(sys.argv[2]))
early = set(d["init-local"]["errors"])
later = {e for s in ("init", "modules-config", "modules-final") for e in d[s]["errors"]} - early
print(len(early) if sys.argv[1] == "early" else len(later))
PY
}

# **One install, running**: what every boot must find.
running() {
  local ip=$1 early
  expect "cloud-init finished" on "$ip" 'cloud-init status --wait >/dev/null; cloud-init status --long | grep -q "^extended_status: .*done$"'
  # **Errors where this file runs fail the check; the first stage's only get
  # a note** (#2151). On Hetzner, most boots after the first (4 restarts of
  # 5) fail cloud-init's init-local before anything of this file runs: its
  # metadata lookup brings up enp1s0 just as the image's network file renames
  # it to eth0, and the boot carries on 30 s later (MEASURED 2026-12-05,
  # Ubuntu 26.04, cloud-init 26.2). Vilago comes back all the same.
  expect "  with no errors where this file runs" [ "$(ci_errors "$ip" file)" = 0 ]
  early=$(ci_errors "$ip" early) || early="?"
  [ "$early" = 0 ] || echo "  note cloud-init's first stage had $early error(s) before this file ran (on Hetzner, most restarts: #2151)"
  expect "vilago is running" on "$ip" '[ "$(docker inspect -f "{{.State.Status}}" vilago)" = running ]'
  expect "  restarting always, with no ports" on "$ip" '[ "$(docker inspect -f "{{.HostConfig.RestartPolicy.Name}} {{len .HostConfig.PortBindings}}" vilago)" = "always 0" ]'
  expect "Docker starts at boot" on "$ip" 'systemctl is-enabled --quiet docker'
  # **On, and about 1 GB**: swapon shows a page less than the file, its
  # header (MEASURED 2026-12-05: 1073737728 of 1073741824).
  expect "the 1 GB swap file is on" on "$ip" 'swapon --show=NAME,SIZE --noheadings --bytes | awk '"'"'$1 == "/swapfile" && $2 > 1000000000 { f = 1 } END { exit !f }'"'"''
  expect "  in /etc/fstab once" on "$ip" '[ "$(grep -c "^/swapfile[[:space:]]" /etc/fstab)" = 1 ]'
  # The first boot's bootcmd, before the disk grew, left one on Hetzner (#2291).
  expect "  and no half-made /swapfile.part" on "$ip" '[ ! -e /swapfile.part ]'
  expect "one first run in all" on "$ip" '[ "$(grep -c "Setting up the first agent" /var/log/cloud-init-output.log)" = 1 ]'
  expect "  and its state" on "$ip" 'docker exec vilago test -f /home/vilago/.vilago/state.json'
}

check() {
  local ip=$1
  FAILED=0
  answers "$ip"
  running "$ip"
  expect "no AI key: an empty [providers], nothing in secrets/" on "$ip" '
    c=$(docker exec vilago cat /home/vilago/.vilago/config.toml)
    echo "$c" | grep -qx "\[providers\]" && ! echo "$c" | grep -q "^\[providers\." &&
      [ -z "$(docker exec vilago sh -c "ls -A /home/vilago/.vilago/secrets 2>/dev/null")" ]'
  expect "the invite is in /root/vilago-invite.txt, only root's" on "$ip" 'grep -q "https://i.delta.chat/" /root/vilago-invite.txt && [ "$(stat -c %a /root/vilago-invite.txt)" = 600 ]'
  expect "  with its QR" on "$ip" 'grep -q "█" /root/vilago-invite.txt'
  expect "the login message shows it" on "$ip" 'run-parts /etc/update-motd.d 2>/dev/null | grep -q "https://i.delta.chat/"'
  echo "  consoles: $(on "$ip" 'cat /sys/class/tty/console/active')"
  # **On the console's screen**, read back from the virtual console's memory:
  # a serial console keeps no copy to read.
  expect "the console's login prompt shows it after a restart" on "$ip" '[ "$(readlink /etc/issue.d/vilago-invite.issue)" = /root/vilago-invite.txt ]'
  expect "a console's screen shows it" on "$ip" '
    for c in $(cat /sys/class/tty/console/active); do
      case $c in tty[0-9]*) n=${c#tty}; [ "$n" = 0 ] && n=$(fgconsole 2>/dev/null || echo 1)
        tr -d "\n" </dev/vcs$n | grep -q "i.delta.chat/#" && exit 0 ;;
      esac
    done
    exit 1'
  on "$ip" 'head -n 1 /root/vilago-invite.txt' >"${VILAGO_DROPLET_KEY}.invite"
  echo "  invite: kept beside the key, for the stand-in to join"
  [ "$FAILED" = 0 ]
}

again() {
  local ip=$1 before
  FAILED=0
  before=$(boot_id "$ip") || die "can't read $ip's boot id"
  on "$ip" 'systemctl reboot' || true
  off "$ip"
  rebooted "$ip" "$before"
  running "$ip"
  [ "$FAILED" = 0 ]
}

rerun() {
  local ip=$1 before
  FAILED=0
  before=$(boot_id "$ip") || die "can't read $ip's boot id"
  # **As a server made from a snapshot of this one would**: cloud-init
  # forgets this instance, as DigitalOcean's image cleanup has it do, and runs
  # everything per-instance again, the install script too. Not `cloud-init
  # clean`, which deletes /var/lib/cloud/scripts as well, and with it the
  # one-click image's first boot (MEASURED 2026-12-03, #1794). A new instance
  # to cloud-init is new SSH host keys too.
  # **The old network file moved aside too** (#2151): it matches the network
  # card by MAC address, and a server made from a snapshot has a new one, so
  # there it no longer applies. Left in place on Hetzner, it renames the card
  # under cloud-init's metadata lookup, which gives up and runs with no user
  # data at all (MEASURED 2026-12-05).
  on "$ip" 'f=/etc/netplan/50-cloud-init.yaml; { [ ! -e $f ] || mv $f /root/50-cloud-init.yaml.before-rerun; } && rm -rf /var/lib/cloud/instances/* /var/lib/cloud/instance /var/lib/cloud/data/instance-id && systemctl reboot' || true
  off "$ip"
  rebooted "$ip" "$before" new-keys
  running "$ip"
  expect "the second time, the install script found it up to date" on "$ip" 'grep -q "vilago is up to date" /var/log/cloud-init-output.log'
  [ "$FAILED" = 0 ]
}

case ${1:-} in
  user-data) user_data ;;
  feed) feed "${2:?IP}" "${3:?IMAGE}" ;;
  check) check "${2:?IP}" ;;
  again) again "${2:?IP}" ;;
  rerun) rerun "${2:?IP}" ;;
  *) die "usage: $0 user-data | feed IP IMAGE | check IP | again IP | rerun IP" ;;
esac
