#!/usr/bin/env bash
# Tests for release.sh (#2213), run by hand on a machine with Docker:
#
#   deploy/release-test.sh
#
# **Everything runs inside a throwaway Docker** (docker:dind, --privileged,
# --rm): two registries (one open, one that wants a login, which is what a
# package that is still private looks like to a stranger), a "remote" git
# repository, and a checkout of it holding a stub of this project. Nothing is
# pushed anywhere real, and nothing on this machine is touched.
#
# **The stub project** is the real `deploy/release.sh` beside a stub
# `deploy/Containerfile` that builds a busybox image whose `vilago` prints
# `vilago <version from Cargo.toml> (<the commit it was given>)`, and which
# carries `/usr/share/doc/vilago/` as the real image does. Files in `stub/` make
# it misbehave the way a bad build would: `stub/dirty`, `stub/no-third-party`.
# `gh` is a stub that writes down what it was asked, and `docker` is a thin
# shim in front of the real one that writes down each push (and what the
# remote and the registry held at that moment) and can be told to fail one.
#
# The script under test can be swapped for a copy (RELEASE_SH), which is how a
# mutation -- a check taken out -- is shown to turn a test red.
#
# Exit 0 when every check passed.
# shellcheck disable=SC2016
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
RELEASE_SH=${RELEASE_SH:-$here/release.sh}
LICENSES_SH=${LICENSES_SH:-$here/licenses.sh}
D=release-test-$$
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
inner() { docker exec "$D" sh -c "$1"; }
said() { grep -qF -- "$1" <<<"$OUT"; }
not_said() { ! grep -qF -- "$1" <<<"$OUT"; }
refused() { [ "$RC" != 0 ] && [ "$RC" != 2 ]; }
usage_error() { [ "$RC" = 2 ]; }
succeeded() { [ "$RC" = 0 ]; }
show() { while IFS= read -r l; do printf '       | %s\n' "$l"; done <<<"$OUT"; }

cleanup() { docker rm -f "$D" >/dev/null 2>&1 || true; }
trap cleanup EXIT

# The script, run in the checkout inside the throwaway Docker. IMG is where the
# image goes (the open registry unless a scenario says otherwise); IMG=default
# leaves VILAGO_IMAGE unset, so the script reads it from install-image.sh.
IMG=localhost:5000/vilago:stable
rel() {
  local env=(-e "PATH=/work/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
    -e VILAGO_RELEASE_GH_REPO=vilago-hq/vilago -e VILAGO_RELEASE_RETRY_WAIT=0)
  [ "$IMG" = default ] || env+=(-e "VILAGO_IMAGE=$IMG")
  [ -z "${EXTRA_ENV:-}" ] || env+=(-e "$EXTRA_ENV")
  OUT=$(docker exec -w /work/repo "${env[@]}" "$D" bash deploy/release.sh "$@" 2>&1)
  RC=$?
}
fx() { inner ". /work/fx.sh; $1"; }
events() { inner 'cat /work/events 2>/dev/null'; }
ghlog() { inner 'cat /work/gh.log 2>/dev/null'; }
remote_tags() { inner 'git -C /work/remote.git tag -l' | paste -sd, -; }
reg_tags() { inner "wget -qO- http://127.0.0.1:${1:-5000}/v2/vilago/tags/list 2>/dev/null" | sed -n 's/.*"tags":\[\([^]]*\)\].*/\1/p' | tr -d '"' | tr ',' '\n' | sort | paste -sd, -; }
# The digest of a reference's manifest, as the registry serves it.
digest_of() { inner "docker buildx imagetools inspect --raw $1 2>/dev/null | sha256sum | cut -d' ' -f1"; }
# Nothing went out: no tag on the remote beyond the one before, nothing in the
# registry, no release.
nothing_out() { [ "$(remote_tags)" = v1.2.2 ] && [ -z "$(reg_tags)" ] && ! grep -q 'release create' <<<"$(ghlog)"; }
no_build() { ! grep -q '^build' <<<"$(events)"; }
# a comes before b in the events log (and both are there).
before() {
  local ev
  ev=$(events)
  local la lb
  la=$(grep -n -m1 -- "$1" <<<"$ev" | cut -d: -f1)
  lb=$(grep -n -m1 -- "$2" <<<"$ev" | cut -d: -f1)
  [ -n "$la" ] && [ -n "$lb" ] && [ "$la" -lt "$lb" ]
}
count_events() { grep -c -- "$1" <<<"$(events)" || true; }
fresh_events() { inner ': >/work/events; : >/work/gh.log; rm -f /work/gh-notes /work/gh-nologin /work/fake-arch'; }

echo "== static"
check "release.sh is shellcheck-clean" \
  docker run --rm -v "$(dirname "$RELEASE_SH"):/mnt:ro" docker.io/koalaman/shellcheck:stable "/mnt/$(basename "$RELEASE_SH")"
check "licenses.sh is shellcheck-clean" \
  docker run --rm -v "$(dirname "$LICENSES_SH"):/mnt:ro" docker.io/koalaman/shellcheck:stable "/mnt/$(basename "$LICENSES_SH")"
check "this test is shellcheck-clean" \
  docker run --rm -v "$here:/mnt:ro" docker.io/koalaman/shellcheck:stable /mnt/release-test.sh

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
inner 'apk add -q bash git coreutils grep sed gawk >/dev/null && mkdir -p /work/bin /work/auth'
docker cp "$RELEASE_SH" "$D:/work/release.sh" >/dev/null
docker cp "$LICENSES_SH" "$D:/work/licenses.sh" >/dev/null
# A test-only login for the registry that wants one: vilago / testpass.
docker exec -i "$D" sh -c 'cat >/work/auth/htpasswd' <<'HT'
vilago:$2y$05$qu78wZx49jA82kdF3jtvq.38daCPbkGyM/ODXVC1TcA07xQsDHwNC
HT
docker exec -i "$D" sh -c 'cat >/work/bin/gh; chmod +x /work/bin/gh' <<'SH'
#!/bin/sh
# The stub gh: writes down what it was asked.
echo "gh $*" >>/work/gh.log
case "$1 $2" in
  "auth status")
    [ ! -e /work/gh-nologin ] || { echo "You are not logged in to any GitHub hosts." >&2; exit 1; }
    ;;
  "release create")
    while [ $# -gt 0 ]; do
      [ "$1" != --notes-file ] || cp "$2" /work/gh-notes
      shift
    done
    echo "gh-release-created" >>/work/events
    echo "https://github.com/vilago-hq/vilago/releases/tag/stub"
    ;;
esac
SH
docker exec -i "$D" sh -c 'cat >/work/bin/docker; chmod +x /work/bin/docker' <<'SH'
#!/bin/sh
# The docker shim: writes down pushes, builds and the stranger's questions, can
# fail a push (/work/fail/<tag> holds how many times) and can say another
# architecture (/work/fake-arch).
REAL=/usr/local/bin/docker
case "$1" in
  push)
    for last; do :; done
    tag=${last##*:}
    r=$(wget -qO- http://127.0.0.1:5000/v2/vilago/tags/list 2>/dev/null | sed -n 's/.*"tags":\[\([^]]*\)\].*/\1/p' | tr -d '"' | tr ',' ' ')
    t=$(git ls-remote --refs /work/remote.git 'refs/tags/v*' | wc -l | tr -d ' ')
    echo "push $last tags_on_remote=$t registry_has=[$r]" >>/work/events
    n=0
    [ ! -f "/work/fail/$tag" ] || n=$(cat "/work/fail/$tag")
    if [ "$n" -gt 0 ]; then
      echo $((n - 1)) >"/work/fail/$tag"
      echo "denied: the push was refused (simulated)" >&2
      exit 1
    fi
    ;;
  build) echo "build" >>/work/events ;;
  buildx)
    if [ -n "${DOCKER_CONFIG:-}" ] && [ "${USER_ONLY_BUILDX:-}" = 1 ]; then
      echo "docker: 'buildx' is not a docker command" >&2
      exit 1
    fi
    [ "$2" != imagetools ] || echo "stranger $* DOCKER_CONFIG=${DOCKER_CONFIG:-}" >>/work/events
    ;;
  image)
    if [ "$2 $3 $4" = "inspect --format {{.Os}}/{{.Architecture}}" ] && [ -e /work/fake-arch ]; then
      echo linux/arm64
      exit 0
    fi
    ;;
esac
exec "$REAL" "$@"
SH
docker exec -i "$D" sh -c 'cat >/work/fx.sh' <<'FX'
# The fixture: a bare "remote", a checkout of it, and ways to move them.
R=/work/repo
REM=/work/remote.git
fx_write() { # path, content
  mkdir -p "$(dirname "$R/$1")"
  printf '%s\n' "$2" >"$R/$1"
}
fx_commit() { # path, content, message
  fx_write "$1" "$2"
  git -C $R add "$1"
  git -C $R commit -q -m "$3"
  git -C $R push -q origin HEAD:main
}
# A fresh remote and checkout, the checkout at the remote's head: Cargo.toml
# says $1 (1.2.3); v1.2.2 is the last release, and is on the remote only; since
# it, two squash-merged PRs and a merge commit, and one commit before it.
fx_new() {
  v=${1:-1.2.3}
  rm -rf $R $REM /work/other /work/fail
  mkdir -p /work/fail
  git init -q --bare -b main $REM
  git -C $REM config uploadpack.allowFilter true
  git -C $REM config uploadpack.allowAnySHA1InWant true
  git clone -q file://$REM $R 2>/dev/null
  git -C $R symbolic-ref HEAD refs/heads/main
  git -C $R config user.name "Release Test"
  git -C $R config user.email release-test@example.invalid
  printf '[workspace.package]\nversion = "%s"\nedition = "2021"\n' "$v" >$R/Cargo.toml
  printf '[package]\nversion = "9.9.9"\n' >$R/other.toml
  echo "licence of the whole" >$R/LICENSE
  echo "AGPL text" >$R/LICENSE-AGPL-3.0.txt
  echo "MPL text" >$R/LICENSE-MPL-2.0.txt
  echo junk >$R/.gitignore
  mkdir -p $R/deploy $R/stub
  : >$R/stub/.keep
  cp /work/release.sh $R/deploy/release.sh
  cp /work/licenses.sh $R/deploy/licenses.sh
  printf '#!/bin/sh\nVILAGO_DEFAULT_IMAGE="localhost:5000/vilago:stable"\necho install\n' >$R/deploy/install-image.sh
  cat >$R/deploy/Containerfile <<'CF'
FROM docker.io/library/busybox:1.37
ARG VILAGO_BUILD_COMMIT=
ARG CARGO_BUILD_JOBS
COPY . /ctx/
COPY LICENSE LICENSE-AGPL-3.0.txt LICENSE-MPL-2.0.txt /usr/share/doc/vilago/
RUN mkdir -p /usr/local/bin; \
    ver=$(sed -n 's/^version = "\(.*\)"/\1/p' /ctx/Cargo.toml | head -n 1); \
    c="$VILAGO_BUILD_COMMIT"; \
    [ ! -e /ctx/stub/dirty ] || c="$c+dirty"; \
    [ ! -e /ctx/junk ] || c="$c+dirty"; \
    [ ! -e /ctx/.git ] || c="$c+dirty"; \
    printf '#!/bin/sh\necho "vilago %s (%s)"\n' "$ver" "$c" >/usr/local/bin/vilago; \
    chmod +x /usr/local/bin/vilago; \
    [ -e /ctx/stub/no-third-party ] || echo "third party licences" >/usr/share/doc/vilago/THIRD-PARTY-LICENSES.txt; \
    [ ! -e /ctx/stub/wrong-license ] || echo "not the tree's" >/usr/share/doc/vilago/LICENSE; \
    [ ! -e /ctx/stub/empty-third-party ] || : >/usr/share/doc/vilago/THIRD-PARTY-LICENSES.txt; \
    [ ! -e /ctx/stub/no-doc ] || rm -rf /usr/share/doc/vilago; \
    [ ! -e /ctx/stub/unreadable-doc ] || chmod 0644 /usr/share/doc/vilago
CF
  printf -- '- This release converts old contacts; an older vilago may not open your data after it.\n' >$R/deploy/before-you-update.md
  git -C $R add -A
  git -C $R commit -q -m "Old stuff (#10)"
  git -C $R push -q origin HEAD:main
  git -C $R tag -a v1.2.2 -m "vilago 1.2.2"
  git -C $R push -q origin v1.2.2
  git -C $R tag -d v1.2.2 >/dev/null
  fx_commit a.txt a "Fix a (#12)"
  git -C $R checkout -q -b feat
  fx_write c.txt c
  git -C $R add c.txt
  git -C $R commit -q -m "inside the feature branch"
  git -C $R checkout -q main
  git -C $R merge -q --no-ff feat -m "Merge pull request #15 from someone/feat" -m "Add c"
  git -C $R push -q origin HEAD:main
  fx_commit b.txt b "Fix b (#13)"
  echo "top of the notes" >/work/notes.md
  : >/work/events
  : >/work/gh.log
  rm -f /work/gh-notes /work/gh-nologin /work/fake-arch
}
# The remote moves on without this checkout.
fx_remote_ahead() {
  rm -rf /work/other
  git clone -q file://$REM /work/other 2>/dev/null
  git -C /work/other config user.name other
  git -C /work/other config user.email other@example.invalid
  echo x >/work/other/x.txt
  git -C /work/other add x.txt
  git -C /work/other commit -q -m "Someone else's (#20)"
  git -C /work/other push -q origin HEAD:main
}
FX
# The two images come from this machine's Docker, not the hub's, which refuses
# a run's pulls when several runs are at once.
for img in docker.io/library/busybox:1.37 docker.io/library/registry:2; do
  docker image inspect "$img" >/dev/null 2>&1 || docker pull -q "$img" >/dev/null
done
docker save docker.io/library/busybox:1.37 docker.io/library/registry:2 | docker exec -i "$D" docker load >/dev/null
inner 'docker run -d --name registry -p 127.0.0.1:5000:5000 docker.io/library/registry:2 >/dev/null &&
  docker run -d --name registry-auth -p 127.0.0.1:5001:5000 -v /work/auth:/auth -e REGISTRY_AUTH=htpasswd \
    -e REGISTRY_AUTH_HTPASSWD_REALM=test -e REGISTRY_AUTH_HTPASSWD_PATH=/auth/htpasswd docker.io/library/registry:2 >/dev/null' || {
  echo "couldn't start the registries"
  exit 1
}
for _ in $(seq 30); do
  inner 'wget -qO- http://127.0.0.1:5000/v2/ >/dev/null 2>&1; wget -S -qO- http://127.0.0.1:5001/v2/ 2>&1 | grep -q "401"' && break
  sleep 1
done
inner 'docker login localhost:5001 -u vilago -p testpass >/dev/null 2>&1' || echo "(the login to the second registry failed)"

echo "== the arguments"
fx 'fx_new 1.2.3' >/dev/null
rel
check "no version: a usage error" usage_error
rel 1.2
check "1.2: refused as not X.Y.Z" refused
check "  and it says what a version is" said "X.Y.Z"
rel v1.2.3
check "v1.2.3: refused (the tag is vX.Y.Z; the version is X.Y.Z)" refused
rel 1.2.3.4
check "1.2.3.4: refused" refused
rel 01.2.3
check "01.2.3: refused" refused
rel --check --publish 1.2.3
check "--check with --publish: a usage error" usage_error
rel --notes /work/does-not-exist.md 1.2.3
check "--notes with a file that isn't there: refused" refused
check "  and nothing was built" no_build

echo "== refusals: nothing pushed, nothing built"
fx 'echo changed >>$R/a.txt'
rel 1.2.3
check "a changed file: refused" refused
check "  and it says the tree isn't clean" said "isn't clean"
check "  nothing went out" nothing_out
check "  and nothing was built" no_build
fx 'git -C $R checkout -q a.txt; echo new >$R/new.txt'
rel 1.2.3
check "a file not in git: refused" refused
check "  and it says the tree isn't clean" said "isn't clean"
check "  nothing went out" nothing_out
fx 'rm -f $R/new.txt; echo local >$R/local.txt; git -C $R add local.txt; git -C $R commit -q -m "not pushed"'
rel 1.2.3
check "a commit that isn't on the remote: refused" refused
check "  and it says HEAD isn't main's head" said "isn't main's head"
check "  nothing went out" nothing_out
fx 'fx_new 1.2.3; fx_remote_ahead'
rel 1.2.3
check "a remote that has moved on: refused" refused
check "  and it says HEAD isn't main's head" said "isn't main's head"
check "  nothing went out" nothing_out
fx 'fx_new 1.2.3; git -C $R checkout -q --detach HEAD~1'
rel 1.2.3
check "HEAD an older commit than main's: refused" refused
check "  and it says HEAD isn't main's head" said "isn't main's head"
fx 'fx_new 1.2.3; git -C $R remote set-url origin file:///work/nowhere.git'
rel 1.2.3
check "a remote that can't be asked: refused" refused
check "  and it says so" said "can't ask"
check "  nothing was built" no_build
fx 'fx_new 1.2.3'
rel 1.2.4
check "a version that isn't Cargo.toml's: refused" refused
check "  and it says what Cargo.toml has" said "workspace version is 1.2.3"
check "  nothing went out" nothing_out
check "  and nothing was built" no_build
fx 'git -C $R tag v1.2.3'
rel 1.2.3
check "a tag that's already here: refused" refused
check "  and it says the tag is there" said "tag v1.2.3 is already"
check "  nothing went out" nothing_out
check "  and nothing was built" no_build
fx 'git -C $R tag -d v1.2.3 >/dev/null; rm -rf /work/other; git clone -q file://$REM /work/other 2>/dev/null; git -C /work/other config user.name o; git -C /work/other config user.email o@example.invalid; git -C /work/other tag -a v1.2.3 -m x; git -C /work/other push -q origin v1.2.3'
rel 1.2.3
check "a tag that's only on the remote: refused" refused
check "  and it says the tag is there" said "tag v1.2.3 is already"
check "  and nothing was built" no_build
fx 'fx_new 1.2.3; docker tag docker.io/library/busybox:1.37 localhost:5000/other/vilago:v1.2.3 && docker push -q localhost:5000/other/vilago:v1.2.3 >/dev/null'
IMG=localhost:5000/other/vilago:stable rel 1.2.3
check "an image tag that's already in the registry: refused" refused
check "  and it says a release is never overwritten" said "already in the registry"
check "  the tag wasn't pushed" test "$(remote_tags)" = v1.2.2
check "  and nothing was built" no_build
IMG=localhost:5999/vilago:stable rel 1.2.3
check "a registry that can't be asked: refused" refused
check "  and it says so" said "couldn't ask the registry"
check "  and nothing was built" no_build
IMG=localhost:5000/vilago:latest rel 1.2.3
check "an image not ending in :stable: refused" refused
check "  and it says why" said "must end in :stable"
check "  and nothing was built" no_build
fx 'fx_commit deploy/install-image.sh "VILAGO_DEFAULT_IMAGE=\"\"" "no default"'
IMG=default rel 1.2.3
check "no VILAGO_IMAGE and no default: refused" refused
check "  and it says so" said "VILAGO_IMAGE isn't set"
fx 'fx_new 1.2.3'
inner 'touch /work/gh-nologin'
rel 1.2.3
check "gh not logged in: refused before anything" refused
check "  and it says so" said "gh"
check "  nothing went out" nothing_out
check "  and nothing was built" no_build
inner 'rm -f /work/gh-nologin'

# A user plugin disappears when the stranger's empty Docker config is used.
fx 'fx_new 1.2.3'
EXTRA_ENV=USER_ONLY_BUILDX=1 rel --check 1.2.3
check "buildx visible only to the caller: refused in preflight" refused
check "  says buildx is missing with an empty config" said "buildx with an empty Docker config"
check "  gives the remedy" said "system-wide"
check "  no suggestion to make a package public" not_said "private"
check "  nothing went out" nothing_out
check "  and nothing was built" no_build

echo "== --check: everything but the pushes"
fx 'fx_new 1.2.3'
heads() {
  HEAD_SHA=$(inner 'git -C /work/repo rev-parse HEAD')
  HEAD_SHORT=$(inner 'git -C /work/repo rev-parse --short HEAD')
}
heads
inner 'echo ignored >/work/repo/junk'
rel --notes /work/notes.md 1.2.3
check "by default, it's a check, and it passes" succeeded || show
check "  and says it was a check" said "CHECK OK"
check "  the image says its version and commit" said "vilago 1.2.3 ($HEAD_SHORT)"
check "  the notes begin with the top part, from the file" said "top of the notes"
check "  and have a Before you update section" said "## Before you update"
check "  with the one-way change in it" said "an older vilago may not open your data"
check "  and the PR titles since the last tag" said "Fix a (#12)"
check "  including the second" said "Fix b (#13)"
check "  and a merged PR by its own title" said "Add c (#15)"
check "  but not the commit inside the merged branch" not_said "inside the feature branch"
check "  nor anything from before the last tag" not_said "Old stuff (#10)"
check "  the site step has the sha256 of install.sh" said "$(inner 'sha256sum /work/repo/deploy/install-image.sh | cut -d" " -f1')  install.sh"
check "  nothing went out" nothing_out
check "  and no tag was made here" test -z "$(inner 'git -C /work/repo tag -l v1.2.3')"
check "  no release was asked for" test -z "$(ghlog | grep 'release create')"
check "  and the image's description and date are ours, not the base image's" \
  test "$(inner 'docker image inspect --format "{{index .Config.Labels \"org.opencontainers.image.description\"}}|{{index .Config.Labels \"org.opencontainers.image.created\"}}" localhost/vilago-release:v1.2.3')" = "Vilago: group chat for people and their agents|$(inner 'git -C /work/repo show -s --format=%cI HEAD')"
check "  the image is built, from the clone and not from this folder" \
  inner 'docker image inspect localhost/vilago-release:v1.2.3 >/dev/null'
check "  and the image has the labels" test "$(inner 'docker image inspect --format "{{index .Config.Labels \"org.opencontainers.image.revision\"}} {{index .Config.Labels \"org.opencontainers.image.version\"}} {{index .Config.Labels \"org.opencontainers.image.source\"}}" localhost/vilago-release:v1.2.3')" = "$HEAD_SHA 1.2.3 https://github.com/vilago-hq/vilago"
check "  and the licences, ours and the third parties'" \
  inner 'c=$(docker create localhost/vilago-release:v1.2.3) && docker cp $c:/usr/share/doc/vilago/. /work/doc-out && docker rm $c >/dev/null && test -s /work/doc-out/THIRD-PARTY-LICENSES.txt && cmp /work/doc-out/LICENSE /work/repo/LICENSE && cmp /work/doc-out/LICENSE-AGPL-3.0.txt /work/repo/LICENSE-AGPL-3.0.txt && cmp /work/doc-out/LICENSE-MPL-2.0.txt /work/repo/LICENSE-MPL-2.0.txt'
rel --check --notes /work/notes.md 1.2.3
check "--check, said outright: the same" succeeded
inner 'rm -f /work/repo/junk'

echo "== --check: no notes, no Before you update"
fx 'git -C $R rm -q deploy/before-you-update.md; git -C $R commit -q -m "nothing one-way"; git -C $R push -q origin HEAD:main'
rel 1.2.3
check "with no --notes and no one-way changes: it passes" succeeded || show
check "  and there's no Before you update section" not_said "Before you update"
check "  but the PR titles are there" said "Fix a (#12)"

echo "== refusals after the build: nothing pushed"
fx 'fx_new 1.2.3; fx_commit stub/dirty x "dirty build"'
rel 1.2.3
check "an image that says +dirty: refused" refused
check "  and it says so" said "not a clean build"
check "  nothing went out" nothing_out
fx 'fx_new 1.2.3; fx_commit stub/no-third-party x "no third-party licences"'
rel 1.2.3
check "an image with no third-party licence list: refused" refused
check "  and it says which file" said "THIRD-PARTY-LICENSES.txt"
check "  nothing went out" nothing_out
fx 'fx_new 1.2.3; fx_commit stub/wrong-license x "a LICENSE that isn'"'"'t the tree'"'"'s"'
rel 1.2.3
check "an image whose LICENSE isn't the tree's: refused" refused
check "  and it says which file" said "isn't the tree's LICENSE"
check "  nothing went out" nothing_out
fx 'fx_new 1.2.3; fx_commit stub/empty-third-party x "an empty list of third-party licences"'
rel 1.2.3
check "an image whose list of third-party licences is empty: refused" refused
check "  and it says which file" said "THIRD-PARTY-LICENSES.txt"
check "  nothing went out" nothing_out
fx 'fx_new 1.2.3; fx_commit stub/no-doc x "no licences folder"'
rel 1.2.3
check "an image with no /usr/share/doc/vilago: refused" refused
check "  and it says where the licences go" said "/usr/share/doc/vilago"
check "  nothing went out" nothing_out
fx 'fx_new 1.2.3; fx_commit stub/unreadable-doc x "a licences folder nobody can enter"'
rel 1.2.3
check "an image whose /usr/share/doc/vilago can't be entered: refused" refused
check "  nothing went out" nothing_out
fx 'fx_new 1.2.3'
inner 'touch /work/fake-arch'
rel 1.2.3
check "an image that isn't linux/amd64: refused" refused
check "  and it says so" said "linux/amd64"
check "  nothing went out" nothing_out
inner 'rm -f /work/fake-arch'
EXTRA_ENV=VILAGO_RELEASE_CLONE_URL=file:///work/nowhere.git rel 1.2.3
check "a clone that can't be made: refused" refused
check "  and it says so" said "clone"
check "  nothing went out" nothing_out

echo "== --publish: the first release"
fx 'fx_new 1.2.3'
heads
fresh_events
rel --publish --notes /work/notes.md 1.2.3
check "--publish: it succeeds" succeeded || show
check "  and says what's out" said "PUBLISHED"
check "  the tag is on the remote" test "$(remote_tags)" = v1.2.2,v1.2.3
check "  and it's an annotated tag" test "$(inner 'git -C /work/remote.git cat-file -t refs/tags/v1.2.3')" = tag
check "  named for the version" test "$(inner 'git -C /work/remote.git tag -l -n1 v1.2.3 | tr -s " "')" = "v1.2.3 vilago 1.2.3"
check "  on the commit that was built" test "$(inner 'git -C /work/remote.git rev-parse "v1.2.3^{commit}"')" = "$HEAD_SHA"
check "  the registry has v1.2.3 and stable" test "$(reg_tags)" = stable,v1.2.3
check "  both are the same image" test "$(digest_of localhost:5000/vilago:v1.2.3)" = "$(digest_of localhost:5000/vilago:stable)"
check "  and it's the one that was pushed (the digest is printed)" said "sha256:$(digest_of localhost:5000/vilago:stable)"
check "  the tag is pushed before the image" before 'push localhost:5000/vilago:v1.2.3 tags_on_remote=2' 'push localhost:5000/vilago:stable'
check "  the version tag is pushed, then stable" before 'push localhost:5000/vilago:v1.2.3' 'push localhost:5000/vilago:stable'
check "  and when stable is pushed, the version tag is already there" \
  grep -qE 'push localhost:5000/vilago:stable tags_on_remote=[0-9]+ registry_has=\[.*v1\.2\.3.*\]' <<<"$(events)"
check "  the stranger asked for both, with no login of the caller's" \
  test "$(count_events 'stranger buildx imagetools inspect --raw localhost:5000/vilago:')" = 2
check "  from a folder with no login in it" \
  grep -q 'DOCKER_CONFIG=/.*stranger' <<<"$(events)"
check "  and only after both were pushed" before 'push localhost:5000/vilago:stable' 'stranger'
check "  the release is made, after the stranger's look" before 'stranger' 'gh-release-created'
check "  for the tag, on the public repo, which has to exist" \
  grep -q 'release create v1.2.3 --repo vilago-hq/vilago --verify-tag' <<<"$(ghlog)"
check "  with the notes: the top part first" test "$(inner 'head -n 1 /work/gh-notes')" = "top of the notes"
check "  then Before you update, then the changes" \
  test "$(inner 'grep -n "^## " /work/gh-notes | cut -d: -f2 | paste -sd, -')" = "## Before you update,## What's changed"
check "  with the PR titles" inner 'grep -qF "Fix a (#12)" /work/gh-notes && grep -qF "Add c (#15)" /work/gh-notes'
check "  the site step has the sha256 of install.sh as it is at the tag" \
  said "$(inner 'git -C /work/repo show v1.2.3:deploy/install-image.sh | sha256sum | cut -d" " -f1')  install.sh"
check "  and the image says its version and commit, pulled back from stable" \
  test "$(inner 'docker pull -q localhost:5000/vilago:stable >/dev/null && docker run --rm --entrypoint /usr/local/bin/vilago localhost:5000/vilago:stable --version')" = "vilago 1.2.3 ($HEAD_SHORT)"
check "  what's pushed is one image, not an index with attestations beside it" \
  test "$(inner 'docker buildx imagetools inspect --raw localhost:5000/vilago:stable | grep -c "\"manifests\""')" = 0
check "  and the labels are on the pushed image" \
  test "$(inner 'docker image inspect --format "{{index .Config.Labels \"org.opencontainers.image.revision\"}}" localhost:5000/vilago:stable')" = "$HEAD_SHA"
FIRST_DIGEST=$(digest_of localhost:5000/vilago:stable)
rel --publish 1.2.3
check "the same version again: refused" refused
check "  and it says the tag is there" said "tag v1.2.3 is already"
check "  stable is where it was" test "$(digest_of localhost:5000/vilago:stable)" = "$FIRST_DIGEST"

echo "== --publish: a push that fails once is tried again"
fx 'fx_new 1.2.5; echo 1 >/work/fail/v1.2.5'
fresh_events
rel --publish 1.2.5
check "a first push refused once: it succeeds" succeeded || show
check "  the version tag was pushed twice" test "$(count_events 'push localhost:5000/vilago:v1.2.5')" = 2
check "  and the registry has it, and stable" test "$(reg_tags)" = stable,v1.2.3,v1.2.5

echo "== --publish: stable's push fails"
fx 'fx_new 1.2.4; echo 99 >/work/fail/stable'
fresh_events
BEFORE=$(digest_of localhost:5000/vilago:stable)
rel --publish --notes /work/notes.md 1.2.4
check "a stable that can't be pushed: refused, saying so" refused || show
check "  and it says stable is where it was" said "stable is where it was"
check "  it tried again" test "$(count_events 'push localhost:5000/vilago:stable')" = 3
check "  the version tag is there" inner 'wget -qO- http://127.0.0.1:5000/v2/vilago/tags/list | grep -q v1.2.4'
check "  and stable is the image it was" test "$(digest_of localhost:5000/vilago:stable)" = "$BEFORE"
check "  no release was made for it" test -z "$(ghlog | grep 'release create v1.2.4')"

echo "== --publish: a package that's still private"
fx 'fx_new 1.3.0'
fresh_events
IMG=localhost:5001/vilago:stable rel --publish 1.3.0
check "a registry a stranger can't read: it stops" refused || show
check "  and says the package is private" said "private"
check "  and says to make it public" said "Public"
check "  the images are there, for someone logged in" \
  inner 'docker manifest inspect --insecure localhost:5001/vilago:v1.3.0 >/dev/null && docker manifest inspect --insecure localhost:5001/vilago:stable >/dev/null'
check "  the tag is pushed" test "$(remote_tags)" = v1.2.2,v1.3.0
check "  and no release was made" test -z "$(ghlog | grep 'release create')"
check "  the stranger asked with no login" grep -q 'DOCKER_CONFIG=/.*stranger' <<<"$(events)"

echo
echo "PASS $passes, FAIL $fails"
for f in "${failed[@]}"; do echo "  failed: $f"; done
[ "$fails" = 0 ]
