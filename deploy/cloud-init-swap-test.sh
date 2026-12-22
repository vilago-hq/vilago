#!/usr/bin/env bash
# Tests for the 1 GB swap file a cloud server's first boot makes (#2291), run
# by hand on a machine with Docker:
#
#   deploy/cloud-init-swap-test.sh
#
# **One swap line, in three places.** cloud-init.yaml has it first in
# bootcmd, which runs on every boot but, on the first, before cloud-init grows
# the disk, and first in runcmd, which runs once it has; the DigitalOcean
# image's 001_onboot makes the same file. This checks that the two lines are
# the same, that cloud-init-check.sh's pre-launch user data keeps runcmd's,
# and then runs the line and 001_onboot's swap step as cloud-init would, as
# root in a throwaway Debian container with no network, through the boots
# that matter: the first boot's bootcmd with too little room (on Hetzner, a
# half-made /swapfile.part, a /swapfile line in /etc/fstab for no file, and
# an error from cloud-init: MEASURED 2026-12-21), runcmd once the disk has
# grown, every boot after, a server left that way by the first boot before
# this fix, a write that fails, and a filesystem fallocate can't do.
#
# **Only the disk and swapon are stand-ins:** df, fallocate and dd act as a
# disk with FREE_KB free would, and swapon keeps a list of what's on, since a
# container can't turn swap on. mkswap is the real one.
#
# The files under test are read from DEPLOY (this folder by default), which
# is how the test is shown failing on an older tree.
#
# Exit 0 when every check passed.
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
DEPLOY=${DEPLOY:-$here}
YAML=$DEPLOY/cloud-init.yaml
ONBOOT=$DEPLOY/images/digitalocean/files/var/lib/cloud/scripts/per-instance/001_onboot
IMAGE=docker.io/library/debian:bookworm-slim
SHELLCHECK=docker.io/koalaman/shellcheck:stable
D=cloud-init-swap-test-$$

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
}
check() {
  local what=$1
  shift
  if "$@" >/dev/null 2>&1; then ok "$what"; else bad "$what"; fi
}
not() { ! "$@"; }

T=$(mktemp -d "${TMPDIR:-/tmp}/cloud-init-swap-test.XXXXXX")
cleanup() {
  docker rm -f "$D" >/dev/null 2>&1 || true
  rm -rf "$T"
}
trap cleanup EXIT
mkdir -p "$T/bin"

# The first list item in section $1 of file $2 (the first that mentions
# /swapfile, with $3), as written.
item() {
  awk -v s="$1:" -v swap="${3:-}" '
    $0 == s { on = 1; next }
    on && /^[^#[:space:]]/ { exit }
    on && /^  - / && (swap == "" || /\/swapfile/) { print; exit }
  ' "$2"
}
# The command in a `- [sh, -c, "..."]` item.
command_of() { sed -n 's/^  - \[sh, -c, "\(.*\)"\]$/\1/p' <<<"$1"; }
# No \ or " in it, so the text between the quotes is the command as YAML
# reads it.
as_written() { [ -n "$line" ] && [[ $line != *[\\\"]* ]]; }

echo "== static"
boot=$(item bootcmd "$YAML" swap)
run1=$(item runcmd "$YAML")
line=$(command_of "$boot")
check "bootcmd has a swap line" test -n "$line"
check "  and runcmd's first step is the same line" test "$run1" = "$boot"
check "  a [sh, -c, \"...\"] with no \\ or \" in it" as_written
printf '#!/bin/sh\n%s\n' "$line" >"$T/line.sh"
sed -n '/^swap() {$/,/^swap || /p' "$ONBOOT" >"$T/onboot.sh"
check "001_onboot has a swap step, run as 'swap || ...'" grep -q '^swap || ' "$T/onboot.sh"
check "this test is shellcheck-clean" \
  docker run --rm -v "$here:/mnt:ro" "$SHELLCHECK" /mnt/cloud-init-swap-test.sh
check "the swap line is shellcheck-clean as POSIX sh" \
  docker run --rm -v "$T:/mnt:ro" "$SHELLCHECK" -s sh /mnt/line.sh
check "001_onboot is shellcheck-clean as POSIX sh" \
  docker run --rm -v "$(dirname "$ONBOOT"):/mnt:ro" "$SHELLCHECK" -s sh /mnt/001_onboot
check "cloud-init-check.sh is shellcheck-clean" \
  docker run --rm -v "$DEPLOY:/mnt:ro" "$SHELLCHECK" /mnt/cloud-init-check.sh

echo "== cloud-init-check.sh's pre-launch user data"
if bash "$DEPLOY/cloud-init-check.sh" user-data >"$T/user-data.yaml" 2>"$T/user-data.err"; then
  ok "it's made"
else
  bad "it's made: $(cat "$T/user-data.err")"
fi
check "  runcmd's first step is still the swap line" test "$(item runcmd "$T/user-data.yaml")" = "$boot"
check "  then the pre-launch steps" grep -q -- '--no-pull' "$T/user-data.yaml"
check "  and not the download" not grep -q "until curl" "$T/user-data.yaml"
check "  bootcmd's swap line as it was" test "$(item bootcmd "$T/user-data.yaml" swap)" = "$boot"

# The stand-ins. Each one logs what it was asked, and refuses what it wasn't
# written for, so a change to the line shows up here rather than passing.
cat >"$T/bin/df" <<'EOF'
#!/bin/sh
# df -Pk /, as a disk with $FREE_KB free would answer.
[ "$*" = "-Pk /" ] || { echo "df stand-in: not written for: $*" >&2; exit 2; }
echo "Filesystem     1024-blocks    Used Available Capacity Mounted on"
echo "/dev/sda1         40000000 1600000 ${FREE_KB:?} 5% /"
EOF
cat >"$T/bin/fallocate" <<'EOF'
#!/bin/sh
# fallocate -l 1G FILE, on a disk with $FREE_KB free. FAIL_FALLOCATE: a
# filesystem that can't; FAIL_WRITE: one that fills up meanwhile. Either way
# it leaves the file it opened, empty, as the real one does.
echo "fallocate $*" >>/run/writes
{ [ $# = 3 ] && [ "$1 $2" = "-l 1G" ]; } || { echo "fallocate stand-in: not written for: $*" >&2; exit 2; }
if [ -n "${FAIL_FALLOCATE:-}" ]; then
  : >"$3"
  echo "fallocate: fallocate failed: Operation not supported" >&2
  exit 1
fi
if [ "${FREE_KB:?}" -lt 1048576 ] || [ -n "${FAIL_WRITE:-}" ]; then
  : >"$3"
  echo "fallocate: fallocate failed: No space left on device" >&2
  exit 1
fi
exec /usr/bin/fallocate "$@"
EOF
cat >"$T/bin/dd" <<'EOF'
#!/bin/sh
# dd if=/dev/zero of=FILE bs=1M count=1024: with less room than that, or
# FAIL_WRITE, it stops part way, where it did on Hetzner (#2291).
echo "dd $*" >>/run/writes
[ "$1 $3 $4 $5" = "if=/dev/zero bs=1M count=1024 status=none" ] || { echo "dd stand-in: not written for: $*" >&2; exit 2; }
of=${2#of=}
if [ "${FREE_KB:?}" -lt 1048576 ] || [ -n "${FAIL_WRITE:-}" ]; then
  truncate -s 416284672 "$of"
  echo "dd: error writing '$of': No space left on device" >&2
  exit 1
fi
exec /usr/bin/dd "$@"
EOF
cat >"$T/bin/swapon" <<'EOF'
#!/bin/sh
# swapon: a container can't turn swap on, so this keeps the list of what is.
case $* in
  "--show=NAME --noheadings") cat /run/swaps-on ;;
  /swapfile)
    echo "swapon $*" >>/run/swapon-runs
    [ -f /swapfile ] || { echo "swapon: cannot open /swapfile: No such file or directory" >&2; exit 255; }
    [ "$(/usr/bin/dd if=/swapfile bs=1 skip=4086 count=10 status=none)" = SWAPSPACE2 ] ||
      { echo "swapon: /swapfile: read swap header failed" >&2; exit 255; }
    echo /swapfile >>/run/swaps-on
    ;;
  *) echo "swapon stand-in: not written for: $*" >&2; exit 2 ;;
esac
EOF
chmod 755 "$T/bin/"*
printf '%s\n' "$line" >"$T/line"

cat >"$T/boots.sh" <<'EOF'
#!/bin/bash
# Run in the container, as root: each boot that matters, for the line as
# cloud-init runs it (sh -c), and for 001_onboot's swap step (sh -eu).
set -uo pipefail
export PATH=/t/bin:$PATH
fails=0
ok() { echo "  ok   $1"; }
bad() {
  fails=$((fails + 1))
  echo "  FAIL $1 [$v]"
}
check() {
  local what=$1
  shift
  if "$@" >/dev/null 2>&1; then ok "$what"; else bad "$what"; fi
}
v=
cp /etc/fstab /root/fstab.before
fresh() {
  rm -f /swapfile /swapfile.part
  cp /root/fstab.before /etc/fstab
  : >/run/swaps-on
  : >/run/swapon-runs
  : >/run/writes
}
in_fstab() { grep -c '^/swapfile[[:space:]]' /etc/fstab; }
swapons() { wc -l </run/swapon-runs; }
made() {
  [ "$(stat -c '%a %s' /swapfile)" = "600 1073741824" ] &&
    [ "$(/usr/bin/dd if=/swapfile bs=1 skip=4086 count=10 status=none)" = SWAPSPACE2 ]
}
on() { grep -qx /swapfile /run/swaps-on; }
# Each boot starts its own count of swapon runs and writes.
boot() {
  : >/run/swapon-runs
  : >/run/writes
  case $1 in
    line) sh -c "$(cat /t/line)" ;;
    001_onboot) sh -eu /t/onboot.sh ;;
  esac
}
none_made() {
  check "  no /swapfile" test ! -e /swapfile
  check "  no /swapfile.part" test ! -e /swapfile.part
  check "  no /swapfile line in /etc/fstab" test "$(in_fstab)" = 0
  check "  swapon not run" test "$(swapons)" = 0
}

for v in line 001_onboot; do
  echo "== $v"
  fresh
  truncate -s 416284672 /swapfile.part
  chmod 644 /swapfile.part
  FREE_KB=400000 boot $v
  check "too little room (400 MB free, Hetzner's first-boot bootcmd), half a /swapfile.part from before: ends well" test $? = 0
  check "  nothing written" test ! -s /run/writes
  none_made

  FREE_KB=39000000 boot $v
  check "then with room (38 GB free, runcmd once the disk has grown): ends well" test $? = 0
  check "  /swapfile made: 1 GB, only root's, a swap file" made
  check "  no /swapfile.part" test ! -e /swapfile.part
  check "  in /etc/fstab once" test "$(in_fstab)" = 1
  check "  swapon run, and it's on" eval 'test "$(swapons)" = 1 && on'

  ino=$(stat -c %i /swapfile)
  FREE_KB=39000000 boot $v
  check "every boot after, with it on: ends well" test $? = 0
  check "  the same /swapfile, not made again" test "$(stat -c %i /swapfile)" = "$ino"
  check "  still in /etc/fstab once" test "$(in_fstab)" = 1
  check "  swapon not run" test "$(swapons)" = 0

  : >/run/swaps-on
  FREE_KB=39000000 boot $v
  check "a boot where it isn't on: ends well" test $? = 0
  check "  swapon run, and it's on" eval 'test "$(swapons)" = 1 && on'
  check "  still in /etc/fstab once" test "$(in_fstab)" = 1

  fresh
  echo '/swapfile none swap sw 0 0' >>/etc/fstab
  FREE_KB=400000 boot $v
  check "a server left with a /swapfile line and no file (before #2291), too little room: ends well" test $? = 0
  check "  no /swapfile" test ! -e /swapfile
  check "  /etc/fstab left alone" test "$(in_fstab)" = 1
  check "  swapon not run" test "$(swapons)" = 0
  FREE_KB=39000000 boot $v
  check "  then with room: made, in /etc/fstab once, and on" eval 'made && test "$(in_fstab)" = 1 && on'

  fresh
  FREE_KB=39000000 FAIL_WRITE=1 boot $v
  check "a write that fails part way, though df showed room: ends well" test $? = 0
  none_made

  fresh
  FREE_KB=39000000 FAIL_FALLOCATE=1 boot $v
  check "a filesystem fallocate can't do: ends well" test $? = 0
  check "  dd made it: 1 GB, only root's, a swap file" made
  check "  in /etc/fstab once, and on" eval 'test "$(in_fstab)" = 1 && on'
done
exit $((fails > 0))
EOF

echo "== the boots, in a throwaway $IMAGE"
timeout 300 docker run --rm --name "$D" --network none -v "$T:/t:ro" "$IMAGE" bash /t/boots.sh >"$T/boots.out" 2>"$T/boots.err"
rc=$?
cat "$T/boots.out"
passes=$((passes + $(grep -c '^  ok ' "$T/boots.out")))
while IFS= read -r f; do
  fails=$((fails + 1))
  failed+=("${f#  FAIL }")
done < <(grep '^  FAIL ' "$T/boots.out")
if [ "$rc" != 0 ] && ! grep -q '^  FAIL ' "$T/boots.out"; then
  sed 's/^/  stderr: /' "$T/boots.err" | tail -n 20
  bad "the boots ran (exit $rc)"
fi

echo
echo "$passes passed, $fails failed"
if [ "$fails" -gt 0 ]; then
  printf '  %s\n' "${failed[@]}"
  exit 1
fi
