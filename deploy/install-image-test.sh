#!/usr/bin/env bash
# Tests for install-image.sh and publish-image.sh (#1793), run by hand on a
# machine with Docker:
#
#   deploy/install-image-test.sh
#
# **Everything runs inside a throwaway Docker** (docker:dind, --privileged,
# --rm): a local registry, stub images, and the installs under test. Nothing
# is published anywhere, and nothing named `vilago` or `vilago-home` on this
# machine is touched. One more throwaway container, a plain Debian with no
# Docker, checks that Docker is never installed without being asked.
#
# **The stub image** runs the real `deploy/entrypoint.sh` in front of a
# `vilago` that's a shell script: `setup` writes `state.json`, `config.toml`,
# `secrets/` and `invite.txt` and prints a QR and the link as the real one
# does; it fails, as the real one does, with no provider and no `--no-provider`;
# `run` serves until it's stopped. A crashing variant tests the rollback.
#
# The scripts under test can be swapped for copies (INSTALL_SH, PUBLISH_SH),
# which is how a mutation is shown to turn a check red.
#
# Exit 0 when every check passed.
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
INSTALL_SH=${INSTALL_SH:-$here/install-image.sh}
PUBLISH_SH=${PUBLISH_SH:-$here/publish-image.sh}
D=install-test-$$
DIND=docker.io/library/docker:29-dind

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
# check "what" command...: passes when the command succeeds. Fails with 1,
# so `check ... || show` shows the output of a run that didn't do its job.
check() {
  local what=$1
  shift
  if "$@" >/dev/null 2>&1; then
    ok "$what"
  else
    bad "$what"
    return 1
  fi
}
# A shell command inside the throwaway Docker.
inner() { docker exec "$D" sh -c "$1"; }
# The scripts, inside it: OUT is their output, RC their exit status.
# VILAGO_CONSOLES always points at a file: the inner Docker is privileged, so
# the real consoles would be this machine's.
run() {
  OUT=$(docker exec "$D" env VILAGO_CONSOLES=/work/console "$@" 2>&1)
  RC=$?
}
said() { grep -qF -- "$1" <<<"$OUT"; }
not_said() { ! grep -qF -- "$1" <<<"$OUT"; }
has() { grep -qF -- "$2" <<<"$1"; }
lacks() { ! grep -qF -- "$2" <<<"$1"; }
refused() { [ "$RC" != 0 ]; }
succeeded() { [ "$RC" = 0 ]; }
show() { while IFS= read -r l; do printf '       | %s\n' "$l"; done <<<"$OUT"; }

no_container() { ! inner "docker container inspect $1" >/dev/null 2>&1; }
no_volume() { ! inner 'docker volume inspect vilago-home' >/dev/null 2>&1; }
nothing_installed() { no_container vilago && no_container vilago-first-run && no_volume; }
cid() { inner 'docker container inspect --format "{{.Id}}" vilago' 2>/dev/null; }
policy() { inner "docker container inspect --format '{{.HostConfig.RestartPolicy.Name}}' $1" 2>/dev/null; }
running() { [ "$(inner 'docker container inspect --format "{{.State.Status}}" vilago' 2>/dev/null)" = running ]; }
# The commit of the image a container or a reference runs, from its --version.
commit_of_container() { inner 'docker exec vilago vilago --version' 2>/dev/null | sed -n 's/.*(\(.*\))$/\1/p'; }
commit_of_image() { inner "docker pull -q $1 >/dev/null && docker run --rm --entrypoint /usr/local/bin/vilago $1 --version" 2>/dev/null | sed -n 's/.*(\(.*\))$/\1/p'; }
vol() { inner "cat /var/lib/docker/volumes/vilago-home/_data/$1" 2>/dev/null; }
setups() { vol setup-runs | wc -l | tr -d ' '; }
tags() { inner 'wget -qO- http://127.0.0.1:5000/v2/vilago/tags/list 2>/dev/null' | sed -n 's/.*"tags":\[\([^]]*\)\].*/\1/p' | tr -d '"' | tr ',' '\n' | sort | paste -sd, -; }
clean_install() {
  inner 'docker rm -f vilago vilago-old >/dev/null 2>&1; docker volume rm vilago-home >/dev/null 2>&1; rm -f /root/vilago-invite.txt; : >/work/console' || true
}
# Every file in the throwaway Docker holding $1, but for the install's volume.
files_with() {
  docker exec "$D" sh -c 'find / \( -path /proc -o -path /sys -o -path /dev \) -prune -o -type f -print0 |
    xargs -0 grep -lF -- "$1" 2>/dev/null | grep -v "^/var/lib/docker/volumes/vilago-home/_data/"' _ "$1"
}
# **The key went nowhere but secrets/**: not the output, the container, the
# inner Docker's logs, or any file outside the volume.
key_nowhere() {
  local key=$1 label=$2
  check "$label: the key isn't in the script's output" not_said "$key"
  check "$label: the key isn't in the container's config" lacks "$(inner 'docker container inspect vilago')" "$key"
  check "$label: no key in the container's environment" lacks "$(inner 'docker exec vilago env')" OPENROUTER
  check "$label: the key isn't in any file outside the volume" test -z "$(files_with "$key")"
  check "$label: the key isn't in the inner Docker's own log" lacks "$(docker logs "$D" 2>&1)" "$key"
  check "$label: the key is in the volume's secrets/" test "$(vol secrets/openrouter)" = "$key"
}

cleanup() { docker rm -f "$D" >/dev/null 2>&1 || true; }
trap cleanup EXIT

echo "== static"
check "install-image.sh is shellcheck-clean as POSIX sh" \
  docker run --rm -v "$(dirname "$INSTALL_SH"):/mnt:ro" docker.io/koalaman/shellcheck:stable -s sh "/mnt/$(basename "$INSTALL_SH")"
check "publish-image.sh is shellcheck-clean" \
  docker run --rm -v "$(dirname "$PUBLISH_SH"):/mnt:ro" docker.io/koalaman/shellcheck:stable "/mnt/$(basename "$PUBLISH_SH")"
check "this test is shellcheck-clean" \
  docker run --rm -v "$here:/mnt:ro" docker.io/koalaman/shellcheck:stable /mnt/install-image-test.sh

echo "== the default image (set from launch, #487)"
default_of() { sed -n 's/^VILAGO_DEFAULT_IMAGE="\(.*\)"$/\1/p' "$1" | head -n 1; }
check "install-image.sh names the published image as its default" \
  test "$(default_of "$INSTALL_SH")" = ghcr.io/vilago-hq/vilago:stable
check "  and publish-image.sh reads its default from that line" \
  grep -qF 's/^VILAGO_DEFAULT_IMAGE=' "$PUBLISH_SH"

echo "== the throwaway Docker"
docker run -d --rm --privileged --name "$D" "$DIND" >/dev/null || {
  echo "couldn't start $DIND"
  exit 1
}
for _ in $(seq 60); do
  inner 'docker info' >/dev/null 2>&1 && break
  sleep 1
done
inner 'docker info >/dev/null' || {
  echo "the inner Docker didn't come up"
  exit 1
}
inner 'apk add -q dash bash >/dev/null && mkdir -p /work/stub /work/shim-arm /work/shim-df /work/shim-mem'
docker cp "$INSTALL_SH" "$D:/work/install-image.sh" >/dev/null
docker cp "$PUBLISH_SH" "$D:/work/publish-image.sh" >/dev/null
# **Copies that name no image**, for the refusals of a script with no published
# image: the real ones name one from launch (#487), so they don't refuse for
# want of it. publish-image.sh reads the default from the install-image.sh
# beside it, so the pair has a folder of its own.
inner 'mkdir -p /work/nodefault && cp /work/publish-image.sh /work/nodefault/publish-image.sh &&
  sed "s/^VILAGO_DEFAULT_IMAGE=.*/VILAGO_DEFAULT_IMAGE=\"\"/" /work/install-image.sh >/work/nodefault/install-image.sh'
check "the copies for the no-default refusals name no image" \
  inner 'grep -qx "VILAGO_DEFAULT_IMAGE=\"\"" /work/nodefault/install-image.sh'
docker cp "$here/entrypoint.sh" "$D:/work/stub/entrypoint.sh" >/dev/null
docker exec -i "$D" sh -c 'cat >/work/stub/vilago' <<'STUB'
#!/bin/sh
# The stub vilago: see install-image-test.sh.
H=${VILAGO_HOME:-/home/vilago/.vilago}
case ${1:-} in
  --version) echo "vilago 0.1.0 ($(cat /stub-version))" ;;
  setup)
    shift
    prov="" relay=nine.testrun.org
    while [ $# -gt 0 ]; do
      case $1 in
        --no-provider) prov=none ;;
        --provider) prov=$2; shift ;;
        --chatmail) relay=$2; shift ;;
        --no-serve) ;;
        *) echo "stub setup: unknown $1" >&2; exit 2 ;;
      esac
      shift
    done
    [ ! -f "$H/state.json" ] || { echo "stub setup: already set up" >&2; exit 1; }
    [ -n "$prov" ] || { echo "no provider could be authenticated" >&2; exit 1; }
    if [ "$prov" = openrouter ] && [ -z "${OPENROUTER_API_KEY:-}" ]; then
      echo "openrouter: set OPENROUTER_API_KEY, or pass --key" >&2; exit 1
    fi
    if [ "$relay" = fail.invalid ]; then
      mkdir -p "$H/accounts"; echo "stub setup: can't reach $relay" >&2; exit 1
    fi
    mkdir -p "$H/secrets"
    [ "$prov" != openrouter ] || printf '%s' "$OPENROUTER_API_KEY" >"$H/secrets/openrouter"
    printf 'provider = "%s"\nchatmail = "%s"\n' "$prov" "$relay" >"$H/config.toml"
    echo '{}' >"$H/state.json"
    echo "setup $(cat /stub-version)" >>"$H/setup-runs"
    url="https://i.delta.chat/#STUBFP&a=stub%40$relay&n=stub&i=I$$&s=S$$"
    echo "$url" >"$H/invite.txt"
    printf '\n████████\n█ ▀▀ ▄ █\n█▄ ▀ ▄▀█\n████████\n'
    printf 'Scan this with Delta Chat, or open the link on the device running it:\n\n  %s\n\n' "$url"
    printf '(the link is also in %s/invite.txt)\n' "$H"
    ;;
  run)
    [ -z "$(cat /stub-crash)" ] || { echo "stub: crashing" >&2; exit 3; }
    echo "run $(cat /stub-version)" >>"$H/runs"
    trap 'exit 0' TERM
    while :; do sleep 1; done
    ;;
  *) echo "stub: $*" ;;
esac
STUB
docker exec -i "$D" sh -c 'cat >/work/stub/Containerfile' <<'CF'
FROM docker.io/library/busybox:1.37
ARG STUB_VERSION
ARG STUB_CRASH=
RUN adduser -D -u 1000 -h /home/vilago vilago && mkdir -p /home/vilago/.vilago \
 && chown -R 1000:1000 /home/vilago && echo "$STUB_VERSION" >/stub-version \
 && echo "$STUB_CRASH" >/stub-crash
COPY vilago entrypoint.sh /usr/local/bin/
USER vilago
ENV HOME=/home/vilago
VOLUME /home/vilago/.vilago
ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
CMD ["run"]
CF
docker exec -i "$D" sh -c 'cat >/work/shim-arm/uname; chmod +x /work/shim-arm/uname' <<'SH'
#!/bin/sh
case ${1:-} in -m) echo aarch64 ;; *) exec /bin/uname "$@" ;; esac
SH
# A 1 GB machine: 928 MB, as a 1 GB Hetzner server showed (#2151).
docker exec -i "$D" sh -c 'cat >/work/shim-mem/getconf; chmod +x /work/shim-mem/getconf' <<'SH'
#!/bin/sh
case ${1:-} in _PHYS_PAGES) echo 237568 ;; PAGESIZE) echo 4096 ;; *) exec /usr/bin/getconf "$@" ;; esac
SH
docker exec -i "$D" sh -c 'cat >/work/shim-df/df; chmod +x /work/shim-df/df' <<'SH'
#!/bin/sh
echo "Filesystem 1024-blocks Used Available Capacity Mounted on"
echo "/dev/x 4194304 3145728 1048576 75% /"
SH
cat <<'LIST' | docker exec -i "$D" sh -c 'cat >/work/gated-trees'
1111111111111111111111111111111111111111 aaaaaaa #1
2222222222222222222222222222222222222222 bbbbbbb #2
3333333333333333333333333333333333333333 ccccccc #3
5555555555555555555555555555555555555555 eeeeeee #5
6666666666666666666666666666666666666666 ddddddd #6
LIST
# The console stands in for a device, so it's there before anything writes it.
inner 'chmod +x /work/stub/vilago /work/stub/entrypoint.sh && : >/work/console
  docker pull -q docker.io/library/busybox:1.37 >/dev/null &&
  docker pull -q docker.io/library/registry:2 >/dev/null &&
  docker run -d --name registry -p 127.0.0.1:5000:5000 docker.io/library/registry:2 >/dev/null
  cd /work/stub
  docker build -q -f Containerfile -t localhost/vilago:aaaaaaa --build-arg STUB_VERSION=aaaaaaa . >/dev/null &&
  docker build -q -f Containerfile -t localhost/vilago:bbbbbbb --build-arg STUB_VERSION=bbbbbbb . >/dev/null &&
  docker build -q -f Containerfile -t localhost/vilago:ccccccc --build-arg STUB_VERSION=ccccccc+dirty . >/dev/null &&
  docker build -q -f Containerfile -t localhost/vilago:ddddddd --build-arg STUB_VERSION=ddddddd --build-arg STUB_CRASH=1 . >/dev/null &&
  docker build -q -f Containerfile -t localhost/vilago:fffffff --build-arg STUB_VERSION=fffffff . >/dev/null' || {
  echo "couldn't build the stub images or start the registry"
  exit 1
}
for _ in $(seq 30); do
  inner 'wget -qO- http://127.0.0.1:5000/v2/ >/dev/null 2>&1' && break
  sleep 1
done

REG=localhost:5000/vilago:stable
PUB=("VILAGO_IMAGE=$REG" VILAGO_GATED_TREES=/work/gated-trees bash /work/publish-image.sh)
T1=1111111111111111111111111111111111111111
T2=2222222222222222222222222222222222222222

echo "== publish: refusals, then the first release"
run VILAGO_GATED_TREES=/work/gated-trees bash /work/nodefault/publish-image.sh "$T1" r1
check "no VILAGO_IMAGE and no default: refused" refused
check "  and it says so" said "VILAGO_IMAGE isn't set"
run VILAGO_IMAGE=localhost:5000/vilago:latest VILAGO_GATED_TREES=/work/gated-trees bash /work/publish-image.sh "$T1" r1
check "a VILAGO_IMAGE not ending in :stable: refused" refused
run "${PUB[@]}" "$T1" stable
check "the tag stable: refused" refused
run "${PUB[@]}" "$T1" "bad tag"
check "a tag Docker doesn't take: refused" refused
run "${PUB[@]}" 4444444444444444444444444444444444444444 r1
check "a tree that isn't gated: refused" refused
check "  and it says so" said "isn't in /work/gated-trees"
run "${PUB[@]}" 5555555555555555555555555555555555555555 r1
check "a gated tree with no image built: refused" refused
run "${PUB[@]}" 3333333333333333333333333333333333333333 r1
check "an image that says +dirty: refused" refused
check "  and it says so" said "not a clean build of ccccccc"
run VILAGO_IMAGE=$REG bash /work/publish-image.sh "$T1" r1
check "no gated trees list: refused" refused
run "${PUB[@]/localhost:5000/localhost:5999}" "$T1" r1
check "a registry that can't be asked: refused" refused
check "  and it says so" said "couldn't ask the registry"
run "${PUB[@]}" --check "$T1" r1
check "--check: passes" succeeded
check "nothing pushed by the refusals or --check" test -z "$(tags)"
run "${PUB[@]}" "$T1" r1
check "publish tree 1 as r1" succeeded || show
check "  the registry has r1 and stable" test "$(tags)" = "r1,stable"
check "  stable is commit aaaaaaa" test "$(commit_of_image localhost:5000/vilago:stable)" = aaaaaaa
run "${PUB[@]}" "$T1" r1
check "r1 again: refused, a release is never overwritten" refused
check "  and it says so" said "already in the registry"

echo "== install: refusals with nothing installed"
I=(VILAGO_BOOT_ANYWAY=1 "VILAGO_IMAGE=$REG")
run VILAGO_BOOT_ANYWAY=1 dash /work/nodefault/install-image.sh
check "no image named: refused" refused
check "  and it says so" said "no image to install"
run "${I[@]}" PATH=/work/shim-arm:/usr/local/bin:/usr/bin:/bin dash /work/install-image.sh
check "an aarch64 machine: refused" refused
check "  and it says so" said "x86_64"
run "${I[@]}" PATH=/work/shim-df:/usr/local/bin:/usr/bin:/bin dash /work/install-image.sh
check "1 GB free: refused" refused
check "  and it says so" said "at least 5 GB"
run PATH=/work/shim-mem:/usr/local/bin:/usr/bin:/bin VILAGO_BOOT_ANYWAY=1 dash /work/nodefault/install-image.sh
check "1 GB of memory: warned" said "has 928 MB of memory, and vilago needs at least 2 GB"
check "  and carried on, to the next refusal" said "no image to install"
run VILAGO_IMAGE=$REG dash /work/install-image.sh
check "nothing starts Docker at boot (no systemd): refused" refused
check "  and it says so" said "VILAGO_BOOT_ANYWAY=1"
run "${I[@]}" dash /work/install-image.sh --key
check "--key with nothing after it: refused" refused
run "${I[@]}" dash /work/install-image.sh --key ""
check "--key with an empty key: refused" refused
run "${I[@]}" dash /work/install-image.sh "sk-or-v1-pasted-without-key-flag"
check "a bare argument: refused" refused
check "  and it isn't echoed" not_said "pasted-without"
run "${I[@]}" VILAGO_IMAGE=localhost/vilago:notloaded dash /work/install-image.sh --no-pull
check "--no-pull with no such image: refused" refused
run "${I[@]}" dash /work/install-image.sh --chatmail 'x;y'
check "--chatmail that isn't a domain: refused" refused
check "nothing was installed by any of them" nothing_installed

echo "== install: a first run that fails"
run "${I[@]}" dash /work/install-image.sh --chatmail fail.invalid
check "refused" refused
check "  shows setup's error" said "can't reach fail.invalid"
check "  removed its volume, and left no container" nothing_installed

echo "== install: the first run, with no key"
run "${I[@]}" dash /work/install-image.sh
check "it succeeds" succeeded || show
check "  the container is running" running
check "  on the published stable, aaaaaaa" test "$(commit_of_container)" = aaaaaaa
check "  labelled as ours" test "$(inner 'docker container inspect --format "{{ index .Config.Labels \"dev.vilago.install\" }}" vilago')" = 1
check "  restarting always" test "$(inner 'docker container inspect --format "{{.HostConfig.RestartPolicy.Name}}" vilago')" = always
check "  with an init" test "$(inner 'docker container inspect --format "{{.HostConfig.Init}}" vilago')" = true
check "  and no ports" test "$(inner 'docker container inspect --format "{{len .HostConfig.PortBindings}}" vilago')" = 0
check "  no key in its environment" lacks "$(inner 'docker container inspect --format "{{json .Config.Env}}" vilago')" OPENROUTER
check "  its volume is labelled as ours" test "$(inner 'docker volume inspect --format "{{ index .Labels \"dev.vilago.install\" }}" vilago-home')" = 1
check "  setup ran once, with --no-provider" test "$(setups):$(vol config.toml | head -n 1)" = '1:provider = "none"'
check "  no first-run container is left" no_container vilago-first-run
check "  the output has the link" said "https://i.delta.chat/#STUBFP"
check "  and the QR" said "█ ▀▀ ▄ █"
check "  and says to choose an AI in Setup" said "choose an AI in the Vilago app's Setup"
check "  no memory warning, with this machine's memory" not_said "of memory, and vilago needs"
invite_file=$(inner 'cat /root/vilago-invite.txt' 2>/dev/null)
console=$(inner 'cat /work/console' 2>/dev/null)
check "  /root/vilago-invite.txt has the link" has "$invite_file" "https://i.delta.chat/#STUBFP"
check "  and the QR" has "$invite_file" "█ ▀▀ ▄ █"
check "  and only root can read it" test "$(inner 'stat -c %a /root/vilago-invite.txt')" = 600
check "  the console has the link" has "$console" "https://i.delta.chat/#STUBFP"
check "  and the QR" has "$console" "█ ▀▀ ▄ █"
first=$(cid)

echo "== install: run again, nothing new"
run "${I[@]}" dash /work/install-image.sh
check "it succeeds" succeeded || show
check "  says it's up to date" said "up to date"
check "  the same container" test "$(cid)" = "$first"
check "  no second first run" test "$(setups)" = 1
inner 'docker stop vilago >/dev/null'
run "${I[@]}" dash /work/install-image.sh
check "stopped: run again starts it" succeeded || show
check "  running" running
check "  the same container" test "$(cid)" = "$first"
inner 'docker update --restart no vilago >/dev/null'
run "${I[@]}" dash /work/install-image.sh
check "left with restart no: run again sets it always" test "$(policy vilago)" = always

echo "== install: a key or a relay for a machine that has an install"
run "${I[@]}" dash /work/install-image.sh --key sk-or-v1-late-key
check "--key: refused" refused
check "  and the key isn't echoed" not_said "late-key"
run "${I[@]}" OPENROUTER_API_KEY=sk-or-v1-late-env-key dash /work/install-image.sh
check "OPENROUTER_API_KEY: refused" refused
check "  and the key isn't echoed" not_said "late-env-key"
run "${I[@]}" dash /work/install-image.sh --chatmail example.org
check "--chatmail: refused" refused
check "  the container is untouched" test "$(cid)" = "$first"

echo "== install: an update"
run "${PUB[@]}" "$T2" r2
check "publish tree 2 as r2" succeeded || show
check "  stable is now bbbbbbb" test "$(commit_of_image localhost:5000/vilago:stable)" = bbbbbbb
check "  and r1 is still aaaaaaa" test "$(commit_of_image localhost:5000/vilago:r1)" = aaaaaaa
run "${I[@]}" dash /work/install-image.sh
check "run again: it updates" succeeded || show
check "  says so" said "Updating vilago"
check "  a new container" test "$(cid)" != "$first"
check "  running bbbbbbb" test "$(commit_of_container)" = bbbbbbb
check "  on the same install: no second first run" test "$(setups)" = 1
check "  the old container is gone" no_container vilago-old
second=$(cid)

echo "== install: an update while an agent is mid-turn"
inner "docker exec vilago sh -c 'mkdir -p ~/.vilago/in-flight && touch ~/.vilago/in-flight/t1'"
run "${I[@]}" VILAGO_IMAGE=localhost/vilago:aaaaaaa dash /work/install-image.sh --no-pull
check "mid-turn: refused" refused
check "  and it says so" said "middle of a turn"
check "  the container is untouched" test "$(cid)" = "$second"

echo "== install: a published update that won't stay up"
# As on a person's machine: the pull moves stable off the running image, which
# is then left with no name at all.
run "${PUB[@]}" 6666666666666666666666666666666666666666 r3
check "publish a crashing build as r3" succeeded || show
inner 'docker image rm -f localhost/vilago:bbbbbbb >/dev/null'
run "${I[@]}" VILAGO_DEPLOY_ANYWAY=1 dash /work/install-image.sh
check "VILAGO_DEPLOY_ANYWAY=1 goes on mid-turn, and the new image crashes: refused" refused
check "  and it says it went back" said "back on the one it had"
check "  the old container is back" test "$(cid)" = "$second"
check "  and running" running
check "  on bbbbbbb, though its image has no name left" test "$(commit_of_container)" = bbbbbbb
check "  restarting always again" test "$(policy vilago)" = always
check "  no container left over" no_container vilago-old
inner "docker exec vilago sh -c 'rm -rf ~/.vilago/in-flight'"
run "${PUB[@]}" "$T1" r4
check "publish tree 1 again as r4, so stable is a good build" succeeded || show

echo "== install: the container gone, and an update stopped halfway"
inner 'docker rm -f vilago >/dev/null'
run "${I[@]}" dash /work/install-image.sh
check "container removed: run again starts one" succeeded || show
check "  running" running
check "  with no second first run" test "$(setups)" = 1

# **Cut off during the settle** (j2's review): the script is killed once the
# new container is up. The old one, set aside, must not restart by itself:
# Docker starts an `always` container again when its daemon starts, and two
# would run on one volume.
F=(VILAGO_BOOT_ANYWAY=1 VILAGO_IMAGE=localhost/vilago:fffffff)
before=$(cid)
# shellcheck disable=SC2016 # expanded by the inner shell, on purpose
inner 'VILAGO_CONSOLES=/work/console VILAGO_BOOT_ANYWAY=1 VILAGO_IMAGE=localhost/vilago:fffffff \
    dash /work/install-image.sh --no-pull >/work/cut.log 2>&1 & p=$!
  i=0
  until [ "$(docker container inspect --format "{{.Config.Image}}" vilago 2>/dev/null)" = localhost/vilago:fffffff ]; do
    i=$((i + 1)); [ $i -lt 600 ] || break; sleep 0.1
  done
  kill -9 $p'
check "cut off during the settle: the old one is set aside" test "$(inner 'docker container inspect --format "{{.Id}}" vilago-old' 2>/dev/null)" = "$before"
check "  and won't restart by itself" test "$(policy vilago-old)" = no
check "  the new one is running" test "$(commit_of_container)" = fffffff
run "${F[@]}" dash /work/install-image.sh --no-pull
check "  run again: it succeeds" succeeded || show
check "  on the new one, with the old one gone" test "$(commit_of_container):$(no_container vilago-old && echo gone)" = fffffff:gone

# **Cut off between the rename and the new start** (j2's review): a lone
# vilago-old, which is the last one that worked, is put back, not replaced.
put=$(cid)
inner 'docker update --restart no vilago >/dev/null && docker stop vilago >/dev/null && docker rename vilago vilago-old'
run "${F[@]}" dash /work/install-image.sh --no-pull
check "left as vilago-old: run again puts it back" succeeded || show
check "  says so" said "Put back"
check "  the same container" test "$(cid)" = "$put"
check "  running" running
check "  restarting always" test "$(policy vilago)" = always
check "  and vilago-old is gone" no_container vilago-old
inner 'docker create --name vilago-old docker.io/library/busybox:1.37 >/dev/null'
run "${F[@]}" dash /work/install-image.sh --no-pull
check "a vilago-old it didn't make: refused" refused
check "  and it says so" said "vilago-old here that this script didn't make"
check "  vilago is untouched" test "$(cid)" = "$put"
check "  and running" running
inner 'docker rm -f vilago-old >/dev/null'

# **A first run cut off after its setup** (j2's review): the volume has its
# install, nothing runs it, and the invite was never kept.
clean_install
inner 'docker volume create --label dev.vilago.install=1 vilago-home >/dev/null &&
  docker run --rm -v vilago-home:/home/vilago/.vilago localhost/vilago:fffffff setup --no-provider --no-serve >/dev/null'
run "${F[@]}" dash /work/install-image.sh --no-pull
check "first run cut off after setup: run again starts it" succeeded || show
check "  running, with no second first run" test "$(running && echo up):$(setups)" = up:1
check "  and shows the invite" said "https://i.delta.chat/#STUBFP"
check "  keeps it in /root/vilago-invite.txt" has "$(inner 'cat /root/vilago-invite.txt' 2>/dev/null)" "https://i.delta.chat/#STUBFP"
check "  and on the console" has "$(inner 'cat /work/console' 2>/dev/null)" "https://i.delta.chat/#STUBFP"
run "${F[@]}" dash /work/install-image.sh --no-pull
check "  run again: the invite isn't shown again" not_said "i.delta.chat"

echo "== install: a container or a volume it didn't make"
clean_install
inner 'docker run -d --name vilago docker.io/library/busybox:1.37 sleep 600 >/dev/null'
run "${I[@]}" dash /work/install-image.sh
check "a container named vilago: refused" refused
check "  and it says so" said "didn't make"
check "  it's still running" running
check "  no volume was made" no_volume
clean_install
inner 'docker volume create vilago-home >/dev/null && docker run --rm -v vilago-home:/v docker.io/library/busybox:1.37 touch /v/state.json'
run "${I[@]}" dash /work/install-image.sh
check "a volume named vilago-home: refused" refused
check "  and it says so" said "didn't make"
check "  no container was made" no_container vilago
clean_install
inner 'docker volume create --label dev.vilago.install=1 vilago-home >/dev/null'
run "${I[@]}" dash /work/install-image.sh
check "our volume with no install in it: refused" refused
check "  and it says so" said "no install in it"
check "  no container was made" no_container vilago
check "  the volume is still there" inner 'docker volume inspect vilago-home' 
clean_install

echo "== install: a first run with a key"
K1="sk-or-v1-fake$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')"
run "${I[@]}" dash /work/install-image.sh --key "$K1"
check "--key: it succeeds" succeeded || show
check "  setup ran with openrouter" test "$(vol config.toml | head -n 1)" = 'provider = "openrouter"'
check "  and doesn't say to choose an AI" not_said "choose an AI"
key_nowhere "$K1" "--key"
clean_install
K2="sk-or-v1-fake$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')"
run "${I[@]}" OPENROUTER_API_KEY="$K2" dash /work/install-image.sh
check "OPENROUTER_API_KEY: it succeeds" succeeded || show
key_nowhere "$K2" "OPENROUTER_API_KEY"
clean_install

echo "== Docker is never installed without being asked (Debian, no Docker, curl | sh)"
OUT=$(docker run --rm -i -e VILAGO_CONSOLES=/dev/null docker.io/library/debian:bookworm-slim \
  sh -c 'sh; echo "rc=$?"; dpkg -s docker.io >/dev/null 2>&1 && echo DOCKER-INSTALLED || echo no-docker' <"$INSTALL_SH" 2>&1)
check "no terminal and no --install-docker: refused" said "rc=1"
check "  says how to allow it" said "--install-docker"
check "  and Docker wasn't installed" said "no-docker"
OUT=$(docker run --rm -i -e VILAGO_CONSOLES=/dev/null docker.io/library/debian:bookworm-slim \
  sh -c 'sh -s -- --install-docker; echo "rc=$?"; dpkg -s docker.io >/dev/null 2>&1 && echo DOCKER-INSTALLED || echo no-docker' <"$INSTALL_SH" 2>&1)
check "--install-docker: Docker is installed the distribution's way" said "DOCKER-INSTALLED"
check "  then, with no systemd, refused before anything else" said "no systemd here"

echo
echo "PASS $passes, FAIL $fails"
for f in "${failed[@]}"; do echo "  failed: $f"; done
[ "$fails" = 0 ]
