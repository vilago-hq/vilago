#!/usr/bin/env bash
# Publish the image of a gated tree (#1793): the deploy window's build of it,
# pushed as <tag> and then as `stable`, which is what `install-image.sh`
# (vilago.dev/install.sh) pulls.
#
#   deploy/publish-image.sh [--check] <gated tree> <tag>
#
#   <gated tree>  the full sha of a tree that passed the gate, as a line of the
#                 list in VILAGO_GATED_TREES names it: "<tree> <short commit> ...",
#                 one tree per line. The commit is main's merge commit with
#                 that tree, which the window builds as localhost/vilago:<short
#                 commit>, and that's the image pushed.
#   <tag>         this release's tag, such as 2026.12.03. Never `stable`, which
#                 this moves, or `latest`, which nothing should pull.
#   --check       everything but the push.
#
# Where it goes is VILAGO_IMAGE, ending in `:stable`: the same setting
# `install-image.sh` pulls, whose default this reads from that script, so the
# two can't name different places. Logging in to the registry is the
# caller's: `docker login <registry>` first.
#
# **It refuses rather than pushes**, with nothing pushed:
#   - a tree that isn't in the gated list;
#   - no image for its commit, or one whose `vilago --version` names another
#     commit, or `+dirty`: an image is published only as the gate saw it;
#   - an image that isn't linux/amd64;
#   - a tag that's already in the registry: a release is never overwritten;
#   - a registry that can't be asked whether it has the tag;
#   - no VILAGO_IMAGE and no default, or one that doesn't end in `:stable`.
#
# **The order is <tag>, then `stable`**, so `stable` never names an image that
# isn't also under its own tag. A push that fails between the two leaves
# `stable` where it was.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"

die() {
  echo "deploy/publish-image.sh: $*" >&2
  echo "  Nothing was pushed." >&2
  exit 1
}
usage() {
  echo "usage: $0 [--check] <gated tree> <tag>" >&2
  exit 2
}

CHECK=0
if [ "${1:-}" = --check ]; then
  CHECK=1
  shift
fi
[ $# -eq 2 ] || usage
TREE=$1
TAG=$2

[[ $TREE =~ ^[0-9a-f]{40}$ ]] || die "the gated tree is its full 40-character sha, not \"$TREE\""
[[ $TAG =~ ^[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}$ ]] || die "\"$TAG\" isn't a tag Docker takes"
case $TAG in
  stable | latest) die "\"$TAG\" isn't a release tag: \`stable\` is moved by this script, and nothing pulls \`latest\`" ;;
esac

# **Where to**, from the one setting.
default=$(sed -n 's/^VILAGO_DEFAULT_IMAGE="\(.*\)"$/\1/p' "$here/install-image.sh" | head -n 1)
TARGET=${VILAGO_IMAGE:-$default}
[ -n "$TARGET" ] || die "VILAGO_IMAGE isn't set, and install-image.sh names no published image yet"
[[ $TARGET == *:stable ]] || die "VILAGO_IMAGE ($TARGET) must end in :stable, the tag install-image.sh pulls"
REPO=${TARGET%:stable}

# **Gated**: the tree is on the list, and the list names its commit.
LIST=${VILAGO_GATED_TREES:-}
[ -n "$LIST" ] || die "VILAGO_GATED_TREES isn't set: it's the list of gated trees, and only a gated tree is published"
[ -r "$LIST" ] || die "can't read the gated trees list $LIST"
line=$(awk -v t="$TREE" '$1 == t { print; exit }' "$LIST")
[ -n "$line" ] || die "tree $TREE isn't in $LIST: only a gated tree is published"
COMMIT=$(awk '{ print $2 }' <<<"$line")
[[ $COMMIT =~ ^[0-9a-f]{7,40}$ ]] || die "$LIST names no commit for tree $TREE: \"$line\""
LOCAL=localhost/vilago:$COMMIT

# **The window's image of that commit, and it says so.**
docker image inspect "$LOCAL" >/dev/null 2>&1 || die "there's no image $LOCAL here; the window builds it from $COMMIT"
platform=$(docker image inspect --format '{{.Os}}/{{.Architecture}}' "$LOCAL")
[ "$platform" = linux/amd64 ] || die "$LOCAL is $platform, and only linux/amd64 is published for now"
version=$(docker run --rm --network none --entrypoint /usr/local/bin/vilago "$LOCAL" --version) ||
  die "couldn't ask $LOCAL for its version"
[[ $version == *"($COMMIT)" ]] || die "$LOCAL says \"$version\", not a clean build of $COMMIT"

# **Never over a release, and nothing pushed on a guess** (j2's review of
# #2128). Only Docker's "no such manifest" says the tag isn't there; anything
# else -- an unreachable registry, an unknown host, a login refused ("denied")
# -- is a registry that couldn't be asked, and is refused. MEASURED 2026-12-02
# in Docker 29, each with its own words. A registry on this machine is plain
# HTTP, as a test's is, and Docker asks one only when told it's insecure
# (MEASURED the same day: without it, a tag that was there read as missing).
insecure=()
case $REPO in localhost:* | 127.0.0.1:*) insecure=(--insecure) ;; esac
if asked=$(docker manifest inspect "${insecure[@]}" "$REPO:$TAG" 2>&1 >/dev/null); then
  die "$REPO:$TAG is already in the registry, and a release is never overwritten"
fi
case $asked in
  "no such manifest: "*) ;;
  *) die "couldn't ask the registry whether $REPO:$TAG is there (logged in? docker login ${REPO%%/*}): $asked" ;;
esac

echo "publish: $LOCAL ($version, tree $TREE) as $REPO:$TAG and $REPO:stable"
if [ "$CHECK" = 1 ]; then
  echo "CHECK OK: everything but the push."
  exit 0
fi

docker tag "$LOCAL" "$REPO:$TAG"
docker tag "$LOCAL" "$REPO:stable"
# The registry's names only, not the image: localhost/vilago:<commit> stays.
untag() { docker image rm "$REPO:$TAG" "$REPO:stable" >/dev/null 2>&1 || true; }
trap untag EXIT
docker push -q "$REPO:$TAG" >/dev/null || die "the push of $REPO:$TAG failed (above)"
if ! docker push -q "$REPO:stable" >/dev/null; then
  echo "deploy/publish-image.sh: $REPO:$TAG is pushed, but the push of $REPO:stable failed (above)," >&2
  echo "  so stable is where it was. Push it again with: docker tag $LOCAL $REPO:stable && docker push $REPO:stable" >&2
  exit 1
fi
digest=$(docker image inspect --format '{{range .RepoDigests}}{{println .}}{{end}}' "$LOCAL" | grep -F "$REPO@" | head -n 1 || true)
echo "PUBLISHED $REPO:$TAG and $REPO:stable${digest:+ ($digest)}"
