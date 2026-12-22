#!/usr/bin/env bash
# Make a vilago version, from the public repository, in one command (#2213):
# the tag, the image, its licences, the release notes, and the line for the
# site.
#
#   deploy/release.sh [--check | --publish] [--notes <file>] <X.Y.Z>
#
#   <X.Y.Z>        the version: the one in Cargo.toml's [workspace.package]
#                  (#488). The tag is vX.Y.Z, and so is the image's.
#   --check        the default: everything but the pushes and the release.
#                  It builds the image and checks it, so a --publish after it
#                  builds from the cache.
#   --publish      the same, and then the pushes and the release.
#   --notes <file> the top of the release notes, which deploy writes. After it
#                  come "Before you update" (deploy/before-you-update.md, if it
#                  says anything) and the titles of what was merged since the
#                  last tag.
#
# Run it in a checkout of the public repository, at the head of `main`, on a
# machine with git, docker and gh. **Logging in is the caller's**: `docker
# login ghcr.io` and `gh auth login` first. The script never reads or prints a
# token, and the anonymous clone below never sees one.
#
# **It refuses rather than pushes**, with nothing pushed:
#   - a tree with any change in it, or an untracked file;
#   - a HEAD that isn't the head of main on the remote, which it asks;
#   - a version that isn't X.Y.Z, or isn't Cargo.toml's;
#   - a tag vX.Y.Z that's already here or on the remote;
#   - an image tag that's already in the registry: a release is never
#     overwritten (as `publish-image.sh` has it, whose checks these are);
#   - a registry or a GitHub it can't ask; no VILAGO_IMAGE and no default, or
#     one that doesn't end in `:stable`.
#
# **Then it builds, and checks what it built, still with nothing pushed:**
#   1. An anonymous clone of the remote at that commit: no login, no home, no
#      credentials, so a build that needs more than the public source fails
#      here. Its tree, without `.git`, is the build context.
#   2. `docker build -f deploy/Containerfile` for linux/amd64, with
#      VILAGO_BUILD_COMMIT and the OCI labels (source, revision, version,
#      licenses), and no attestations: what's pushed is the one image, as
#      publish-image.sh pushes it, not an index with provenance beside it.
#   3. The image's `vilago --version` says X.Y.Z and the commit, with no
#      `+dirty`; it's linux/amd64; and /usr/share/doc/vilago/ holds our three
#      LICENSE files, as they are in the tree, and the list of third-party
#      licences (deploy/licenses.sh, which the build runs and which fails for
#      a crate whose licence isn't on deploy/about.toml's list).
#   Building before the tag is pushed is on purpose (#2213 has the tag first):
#   a build or a licence that fails then leaves nothing public behind, and the
#   clone of the tag that follows the push proves it names the commit built.
#
# **Then, with --publish, in this order:**
#   1. The tag, annotated "vilago X.Y.Z", pushed; then an anonymous clone of
#      it, which must be the commit that was built.
#   2. The image as :vX.Y.Z, then as :stable, each push tried up to three
#      times (ghcr.io has refused a first push once). `stable` never names an
#      image that isn't also under its own tag, and a push of `stable` that
#      fails leaves it where it was.
#   3. **A stranger's look**: both manifests asked for with no login at all,
#      and the same digest as was pushed. A package that's still private (the
#      first release) fails this, and the script says so and stops before the
#      release: set the package to Public, then make the release by hand with
#      the command it prints.
#   4. The GitHub release for the tag, on the public repository.
#   5. The site step: the install.sh to publish, and its sha256. The site is
#      another repository, and this script doesn't touch it.
#
# What goes where, all in the environment:
#   VILAGO_IMAGE               where the image goes, ending in `:stable`; the
#                              default is read from install-image.sh, so the
#                              two can't name different places
#   VILAGO_RELEASE_REMOTE      the git remote (origin) and VILAGO_RELEASE_BRANCH
#                              its branch (main)
#   VILAGO_RELEASE_CLONE_URL   where the anonymous clone is from; the remote's
#                              address by default, with any login taken out and
#                              an ssh address for GitHub made https
#   VILAGO_RELEASE_GH_REPO     owner/name of the GitHub repository, from the
#                              clone address by default
#   VILAGO_RELEASE_RETRY_WAIT  seconds between a push's tries (5)
#   CARGO_BUILD_JOBS           passed to the build, as the Containerfile takes it
#
# amd64 only, for now. Not here: GitHub Actions, the tarball, Linuxbrew, signing
# the image, and the site's repository.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"

PUSHED=()
DIED=0
WORK=
MADE_TAGS=
REPO=
LOCAL=
PUBLISH_NOTES=

state_note() {
  if [ ${#PUSHED[@]} -eq 0 ]; then
    echo "  Nothing was pushed." >&2
  else
    echo "  Already out there: ${PUSHED[*]}" >&2
  fi
}
die() {
  DIED=1
  echo "deploy/release.sh: $*" >&2
  state_note
  exit 1
}
usage() {
  echo "usage: $0 [--check | --publish] [--notes <file>] <X.Y.Z>" >&2
  exit 2
}
finish() {
  local rc=$?
  if [ "$rc" -ne 0 ] && [ "$DIED" = 0 ]; then
    echo "deploy/release.sh: stopped by an error (above)" >&2
    state_note
  fi
  # The registry's names only, not the image: localhost/vilago-release stays.
  if [ -n "$MADE_TAGS" ]; then docker image rm "$MADE_TAGS" "$REPO:stable" >/dev/null 2>&1 || true; fi
  if [ -n "$WORK" ]; then rm -rf "$WORK"; fi
}
trap finish EXIT

# ---------------------------------------------------------------- arguments
MODE=
NOTES_FILE=
VERSION=
while [ $# -gt 0 ]; do
  case $1 in
    --check | --publish)
      [ -z "$MODE" ] || [ "$MODE" = "${1#--}" ] || usage
      MODE=${1#--}
      ;;
    --notes)
      [ $# -ge 2 ] || usage
      NOTES_FILE=$2
      shift
      ;;
    -h | --help) usage ;;
    -*) usage ;;
    *)
      [ -z "$VERSION" ] || usage
      VERSION=$1
      ;;
  esac
  shift
done
[ -n "$VERSION" ] || usage
MODE=${MODE:-check}
[[ $VERSION =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] ||
  die "the version is X.Y.Z, three numbers (as in Cargo.toml), not \"$VERSION\"; the tag adds the v"
TAG=v$VERSION
[ -z "$NOTES_FILE" ] || [ -r "$NOTES_FILE" ] || die "can't read the notes file $NOTES_FILE"

REMOTE=${VILAGO_RELEASE_REMOTE:-origin}
BRANCH=${VILAGO_RELEASE_BRANCH:-main}
WAIT=${VILAGO_RELEASE_RETRY_WAIT:-5}
TRIES=3

for tool in git docker sha256sum; do
  command -v "$tool" >/dev/null 2>&1 || die "$tool isn't installed"
done
docker buildx version >/dev/null 2>&1 || die "docker buildx isn't installed: the stranger's look at the registry is made with it"
ROOT=$(git -C "$here" rev-parse --show-toplevel 2>/dev/null) || die "$here isn't in a git checkout"

# ---------------------------------------------------------------- refusals
# **A clean tree**: a release is of a commit, and nothing else.
dirty=$(git -C "$ROOT" status --porcelain) || die "can't read the git status of $ROOT"
[ -z "$dirty" ] || die "the working tree isn't clean; commit, stash or remove:
$(head -n 10 <<<"$dirty")"

# **The head of main on the remote**, which is asked, not remembered.
HEAD_SHA=$(git -C "$ROOT" rev-parse HEAD)
SHORT=$(git -C "$ROOT" rev-parse --short HEAD)
asked=$(git -C "$ROOT" ls-remote "$REMOTE" "refs/heads/$BRANCH" 2>&1) ||
  die "can't ask $REMOTE for $BRANCH's head: $asked"
remote_head=$(awk '{ print $1; exit }' <<<"$asked")
[ -n "$remote_head" ] || die "$REMOTE has no branch $BRANCH"
[ "$HEAD_SHA" = "$remote_head" ] ||
  die "HEAD (${HEAD_SHA:0:12}) isn't $BRANCH's head on $REMOTE (${remote_head:0:12}): release from $BRANCH, up to date and pushed"

# **The version is Cargo.toml's** (#488).
cargo_version=$(awk '
  /^\[/ { section = $0 }
  section == "[workspace.package]" && /^version[[:space:]]*=/ {
    sub(/^[^"]*"/, ""); sub(/".*$/, ""); print; exit
  }' "$ROOT/Cargo.toml" 2>/dev/null || true)
[ -n "$cargo_version" ] || die "no workspace version in $ROOT/Cargo.toml"
[ "$cargo_version" = "$VERSION" ] ||
  die "Cargo.toml's workspace version is $cargo_version, not $VERSION: the release commit sets it first"

# **A tag that isn't there yet**, here or on the remote.
if git -C "$ROOT" rev-parse -q --verify "refs/tags/$TAG" >/dev/null; then
  die "tag $TAG is already here"
fi
asked=$(git -C "$ROOT" ls-remote --tags "$REMOTE" "refs/tags/$TAG" 2>&1) ||
  die "can't ask $REMOTE for the tag $TAG: $asked"
[ -z "$asked" ] || die "tag $TAG is already on $REMOTE"

# **Where the clone is from, and which GitHub repository the release is on.**
public_url() {
  local u=$1
  case $u in
    git@github.com:*) u=https://github.com/${u#git@github.com:} ;;
    ssh://git@github.com/*) u=https://github.com/${u#ssh://git@github.com/} ;;
    https://*@*) u=https://${u#https://*@} ;;
  esac
  printf '%s\n' "$u"
}
if [ -n "${VILAGO_RELEASE_CLONE_URL:-}" ]; then
  CLONE_URL=$VILAGO_RELEASE_CLONE_URL
else
  remote_url=$(git -C "$ROOT" remote get-url "$REMOTE" 2>/dev/null) || die "there's no remote named $REMOTE"
  CLONE_URL=$(public_url "$remote_url")
fi
gh_guess=
case $CLONE_URL in
  https://github.com/*)
    gh_guess=${CLONE_URL#https://github.com/}
    gh_guess=${gh_guess%/}
    gh_guess=${gh_guess%.git}
    ;;
esac
GH_REPO=${VILAGO_RELEASE_GH_REPO:-$gh_guess}
[[ $GH_REPO =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]] ||
  die "can't tell which GitHub repository the release is on from $CLONE_URL: set VILAGO_RELEASE_GH_REPO to owner/name"

# **gh, logged in**: the release is the last step, and a missing login found
# there would leave a tag and an image with no release.
command -v gh >/dev/null 2>&1 || die "gh isn't installed: the release is made with it"
gh auth status >/dev/null 2>&1 || die "gh isn't logged in (gh auth login): the release is made with it"

# **Where the image goes**, from the one setting, as publish-image.sh reads it.
default=$(sed -n 's/^VILAGO_DEFAULT_IMAGE="\(.*\)"$/\1/p' "$here/install-image.sh" 2>/dev/null | head -n 1 || true)
TARGET=${VILAGO_IMAGE:-$default}
[ -n "$TARGET" ] || die "VILAGO_IMAGE isn't set, and install-image.sh names no published image"
[[ $TARGET == *:stable ]] || die "VILAGO_IMAGE ($TARGET) must end in :stable, the tag install-image.sh pulls"
REPO=${TARGET%:stable}

# **Never over a release, and nothing pushed on a guess**: only Docker's "no
# such manifest" says the tag isn't there; an unreachable registry, an unknown
# host, a login refused are a registry that couldn't be asked. A registry on
# this machine is plain HTTP, and Docker asks one only when told it's
# insecure (both MEASURED, as in publish-image.sh).
insecure=()
case $REPO in localhost:* | 127.0.0.1:*) insecure=(--insecure) ;; esac
if asked=$(docker manifest inspect "${insecure[@]}" "$REPO:$TAG" 2>&1 >/dev/null); then
  die "$REPO:$TAG is already in the registry, and a release is never overwritten"
fi
case $asked in
  "no such manifest: "*) ;;
  *) die "couldn't ask the registry whether $REPO:$TAG is there (logged in? docker login ${REPO%%/*}): $asked" ;;
esac

echo "release: vilago $VERSION from ${HEAD_SHA:0:12} ($MODE) as $REPO:$TAG and $REPO:stable, and the release on $GH_REPO"

# ---------------------------------------------------------------- the notes
WORK=$(mktemp -d "${TMPDIR:-/tmp}/vilago-release.XXXXXX")
NOTES=$WORK/notes.md

# User-level plugins can disappear with an empty Docker config. Try this
# before we build or push anything, using the same directory as the two
# anonymous manifest requests. Never copy the caller's credentials into it.
STRANGER=$WORK/stranger
mkdir -p "$STRANGER"
DOCKER_CONFIG=$STRANGER docker buildx version >/dev/null 2>&1 ||
  die "can't run docker buildx with an empty Docker config. Install buildx system-wide so the anonymous registry check can use it."

# The top part, "Before you update", and the titles merged since the last tag:
# a squash-merged PR's own title, and a merge commit's PR title with its number.
make_notes() {
  local prev range h s b n before=() lines=()
  # The tags of earlier releases are on the remote, and may not be here.
  git -C "$ROOT" fetch -q --no-tags "$REMOTE" 'refs/tags/v*:refs/tags/v*' 2>/dev/null || true
  prev=$(git -C "$ROOT" describe --tags --abbrev=0 --match 'v[0-9]*.[0-9]*.[0-9]*' HEAD 2>/dev/null || true)
  range=HEAD
  [ -z "$prev" ] || range=$prev..HEAD
  while IFS= read -r h; do
    [ -n "$h" ] || continue
    s=$(git -C "$ROOT" log -1 --format=%s "$h")
    if [[ $s =~ ^Merge\ pull\ request\ \#([0-9]+)\  ]]; then
      n=${BASH_REMATCH[1]}
      b=$(git -C "$ROOT" log -1 --format=%b "$h" | sed -n '/[^[:space:]]/{p;q;}')
      s="${b:-$s} (#$n)"
    fi
    lines+=("$s")
    [ ${#lines[@]} -lt 300 ] || break
  done < <(git -C "$ROOT" log --first-parent --format=%H "$range")
  if [ -r "$ROOT/deploy/before-you-update.md" ]; then
    mapfile -t before <"$ROOT/deploy/before-you-update.md"
  fi
  {
    if [ -n "$NOTES_FILE" ]; then
      cat "$NOTES_FILE"
      echo
    fi
    if [ -n "$(tr -d '[:space:]' <<<"${before[*]:-}")" ]; then
      printf '## Before you update\n\n'
      printf '%s\n' "${before[@]}"
      echo
    fi
    if [ ${#lines[@]} -gt 0 ]; then
      printf "## What's changed\n\n"
      printf -- '- %s\n' "${lines[@]}"
    fi
  } >"$NOTES"
}
make_notes

# ---------------------------------------------------------------- the build
# **An anonymous clone**: no credentials, no helper, no home, no ssh agent.
anon_git() {
  env -i PATH="$PATH" HOME="$WORK/home" GIT_TERMINAL_PROMPT=0 GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null \
    git -c credential.helper= "$@"
}
anon_clone() { # <ref> <dir>
  mkdir -p "$WORK/home"
  anon_git clone -q --no-checkout --filter=blob:none "$CLONE_URL" "$2" &&
    anon_git -C "$2" -c advice.detachedHead=false checkout -q --detach "$1"
}

CTX=$WORK/source
anon_clone "$HEAD_SHA" "$CTX" ||
  die "couldn't make an anonymous clone of $CLONE_URL at ${HEAD_SHA:0:12}: a build from the public source alone can't start (above)"
[ "$(anon_git -C "$CTX" rev-parse HEAD)" = "$HEAD_SHA" ] || die "the anonymous clone isn't at ${HEAD_SHA:0:12}"
[ -r "$CTX/deploy/Containerfile" ] || die "the clone has no deploy/Containerfile"
[ -r "$CTX/deploy/install-image.sh" ] || die "the clone has no deploy/install-image.sh, which the site serves"
# The build context is the tree, as an image's always was: no .git.
rm -rf "$CTX/.git"

LOCAL=localhost/vilago-release:$TAG
# What the image says about itself. The base image's own description and date
# would otherwise be the package page's (MEASURED: "The Ubuntu container image
# maintained by Canonical"). README's one line; the date is the commit's.
DESCRIPTION="Vilago: group chat for people and their agents"
COMMIT_DATE=$(git -C "$ROOT" show -s --format=%cI "$HEAD_SHA")
buildargs=(--build-arg "VILAGO_BUILD_COMMIT=$SHORT")
[ -z "${CARGO_BUILD_JOBS:-}" ] || buildargs+=(--build-arg "CARGO_BUILD_JOBS=$CARGO_BUILD_JOBS")
echo "build: $LOCAL from an anonymous clone of $CLONE_URL"
docker build --platform linux/amd64 --provenance=false --sbom=false -f "$CTX/deploy/Containerfile" -t "$LOCAL" "${buildargs[@]}" \
  --label "org.opencontainers.image.title=vilago" \
  --label "org.opencontainers.image.description=$DESCRIPTION" \
  --label "org.opencontainers.image.created=$COMMIT_DATE" \
  --label "org.opencontainers.image.source=https://github.com/$GH_REPO" \
  --label "org.opencontainers.image.revision=$HEAD_SHA" \
  --label "org.opencontainers.image.version=$VERSION" \
  --label "org.opencontainers.image.licenses=AGPL-3.0-or-later AND MPL-2.0" \
  "$CTX" || die "the image didn't build (above)"

# **What it built says what it is.**
platform=$(docker image inspect --format '{{.Os}}/{{.Architecture}}' "$LOCAL")
[ "$platform" = linux/amd64 ] || die "$LOCAL is $platform, and only linux/amd64 is published for now"
version=$(docker run --rm --network none --entrypoint /usr/local/bin/vilago "$LOCAL" --version) ||
  die "couldn't ask $LOCAL for its version"
[ "$version" = "vilago $VERSION ($SHORT)" ] ||
  die "$LOCAL says \"$version\", not a clean build of $VERSION ($SHORT)"
declare -A WANT=([revision]="$HEAD_SHA" [version]="$VERSION" [source]="https://github.com/$GH_REPO"
  [created]="$COMMIT_DATE" [description]="$DESCRIPTION" [licenses]="AGPL-3.0-or-later AND MPL-2.0")
for k in "${!WANT[@]}"; do
  got=$(docker image inspect --format "{{index .Config.Labels \"org.opencontainers.image.$k\"}}" "$LOCAL")
  [ "$got" = "${WANT[$k]}" ] || die "$LOCAL's $k label says \"$got\", not \"${WANT[$k]}\""
done

# **The licences are in it, and can be read**: ours, as they are in the tree,
# and the crate licences and native notices that deploy/licenses.sh lists in the
# build and fails for a crate whose licence isn't allowed. They're read as the
# image's own user (uid 1000), not as root, which reads anything: a folder
# nobody can enter is no use (MEASURED on the first build of this).
DOC=/usr/share/doc/vilago
read_doc() { docker run --rm --network none --user 1000:1000 --entrypoint cat "$LOCAL" "$DOC/$1"; }
for f in LICENSE LICENSE-AGPL-3.0.txt LICENSE-MPL-2.0.txt; do
  if ! read_doc "$f" >"$WORK/doc-$f" 2>/dev/null || ! cmp -s "$CTX/$f" "$WORK/doc-$f"; then
    die "$LOCAL's $DOC/$f is missing, can't be read by the image's own user, or isn't the tree's $f"
  fi
done
if ! read_doc THIRD-PARTY-LICENSES.txt >"$WORK/doc-third-party" 2>/dev/null || [ ! -s "$WORK/doc-third-party" ]; then
  die "$LOCAL has no $DOC/THIRD-PARTY-LICENSES.txt (or it's empty, or the image's own user can't read it): the list of the licences of the crates linked in"
fi
echo "built: $LOCAL, $version, linux/amd64, with its licences in $DOC"

# ---------------------------------------------------------------- the site step
site_step() { # <tree holding install-image.sh>
  local sha
  sha=$(sha256sum "$1/deploy/install-image.sh" | cut -d' ' -f1)
  cat <<EOF

SITE STEP (the site is another repository, and this script doesn't touch it):
  1. publish deploy/install-image.sh, as it is at tag $TAG, as install.sh:
       git show $TAG:deploy/install-image.sh >install.sh
  2. publish its checksum as install.sh.sha256:
       $sha  install.sh
EOF
}

print_notes() {
  echo
  echo "RELEASE NOTES ($1):"
  sed 's/^/  | /' "$NOTES"
}

if [ "$MODE" = check ]; then
  print_notes "what --publish would put on the release"
  site_step "$CTX"
  echo
  echo "CHECK OK: everything but the pushes and the release. --publish does them (the image stays here as $LOCAL, which a --publish builds from the cache)."
  exit 0
fi

# ---------------------------------------------------------------- the pushes
# Kept after the run, so a stop between the pushes and the release has its
# notes to make the release with.
PUBLISH_NOTES=${TMPDIR:-/tmp}/vilago-release-$VERSION-notes.md
cp "$NOTES" "$PUBLISH_NOTES"
release_cmd="gh release create $TAG --repo $GH_REPO --verify-tag --title \"vilago $VERSION\" --notes-file $PUBLISH_NOTES"

# **The tag first**: the source, before what's built from it.
git -C "$ROOT" tag -a "$TAG" -m "vilago $VERSION" "$HEAD_SHA" ||
  die "couldn't make the tag (git needs user.name and user.email)"
if ! git -C "$ROOT" push -q "$REMOTE" "refs/tags/$TAG:refs/tags/$TAG"; then
  git -C "$ROOT" tag -d "$TAG" >/dev/null 2>&1 || true
  die "the push of tag $TAG to $REMOTE failed (above)"
fi
PUSHED+=("tag $TAG")

# It names the commit that was built, and anyone can clone it.
TAGCLONE=$WORK/tag-clone
anon_clone "refs/tags/$TAG" "$TAGCLONE" ||
  die "the tag $TAG is pushed, but an anonymous clone of it failed (above); the image is not pushed"
[ "$(anon_git -C "$TAGCLONE" rev-parse HEAD)" = "$HEAD_SHA" ] ||
  die "the tag $TAG is pushed, but it isn't the commit that was built; the image is not pushed"

# A push of $1, tried again, writing its digest to PUSH_DIGEST.
PUSH_DIGEST=
push_retry() {
  local ref=$1 n=1 out
  while :; do
    if out=$(docker push "$ref" 2>&1); then
      PUSH_DIGEST=$(sed -n 's/.*digest: \(sha256:[0-9a-f]\{64\}\).*/\1/p' <<<"$out" | tail -n 1)
      [ -n "$PUSH_DIGEST" ] || {
        echo "$out" >&2
        return 1
      }
      return 0
    fi
    if [ "$n" -ge "$TRIES" ]; then
      echo "$out" >&2
      return 1
    fi
    echo "release: the push of $ref failed (try $n of $TRIES), trying again: $(tail -n 1 <<<"$out")" >&2
    n=$((n + 1))
    sleep "$WAIT"
  done
}

docker tag "$LOCAL" "$REPO:$TAG"
docker tag "$LOCAL" "$REPO:stable"
MADE_TAGS=$REPO:$TAG
push_retry "$REPO:$TAG" ||
  die "the push of $REPO:$TAG failed (above). The tag $TAG is pushed and the image isn't; push it with: docker push $REPO:$TAG (logged in? docker login ${REPO%%/*}), then stable, then: $release_cmd"
PUSHED+=("$REPO:$TAG")
TAG_DIGEST=$PUSH_DIGEST

# **Then stable**, which never names an image that isn't also under its tag.
if ! push_retry "$REPO:stable"; then
  die "$REPO:$TAG is pushed, but the push of $REPO:stable failed (above), so stable is where it was. Push it again with: docker push $REPO:stable; then check as a stranger and make the release: $release_cmd"
fi
PUSHED+=("$REPO:stable")
[ "$PUSH_DIGEST" = "$TAG_DIGEST" ] || die "$REPO:stable was pushed as $PUSH_DIGEST, but $REPO:$TAG as $TAG_DIGEST: they should be one image"

# **A stranger's look**: no login of the caller's, an empty Docker config.
for ref in "$REPO:$TAG" "$REPO:stable"; do
  if ! DOCKER_CONFIG=$STRANGER docker buildx imagetools inspect --raw "$ref" >"$WORK/manifest" 2>"$WORK/manifest.err"; then
    die "a stranger can't read $ref: $(head -n 3 "$WORK/manifest.err" | tr '\n' ' ')
  Most likely the package is still private, as a first release's is: on GitHub, open the package's settings and make it Public. Stopping before the release. Once it's public, make it with: $release_cmd"
  fi
  got=sha256:$(sha256sum "$WORK/manifest" | cut -d' ' -f1)
  [ "$got" = "$TAG_DIGEST" ] || die "a stranger gets $got for $ref, but $TAG_DIGEST was pushed. Make the release once that's settled with: $release_cmd"
done
echo "stranger: both manifests are readable with no login, and are $TAG_DIGEST"

# **The release.**
url=$(gh release create "$TAG" --repo "$GH_REPO" --verify-tag --title "vilago $VERSION" --notes-file "$NOTES") ||
  die "the GitHub release failed (above); the tag and the image are out. Make it with: $release_cmd"
PUSHED+=("release $TAG")
rm -f "$PUBLISH_NOTES"

echo
echo "PUBLISHED $REPO:$TAG and $REPO:stable ($TAG_DIGEST), tag $TAG, and the release${url:+ $url}"
print_notes "published"
site_step "$TAGCLONE"
if [ -s "$ROOT/deploy/before-you-update.md" ]; then
  echo
  echo "NEXT: deploy/before-you-update.md was about this release; empty it in the next commit."
fi
