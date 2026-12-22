#!/usr/bin/env bash
# Tests for licenses.sh and about.toml (#2213), run by hand on a machine with
# Docker:
#
#   deploy/licenses-test.sh
#
# **cargo-about runs in a throwaway container** of the Containerfile's builder
# image (LICENSES_TEST_IMAGE, rust:1-bookworm by default), with no network,
# over a fixture workspace of path crates. The fixture's root is named
# `vilago` and is AGPL-3.0-or-later, as ours is; its dependencies are the
# cases. CARGO_ABOUT is a cargo-about built for that image, at the version the
# Containerfile pins; when it isn't given, it's built here first, which takes
# a few minutes and the network.
#
# The config under test can be swapped for a copy (ABOUT_TOML), which is how a
# mutation -- a licence let through that shouldn't be -- is shown to turn a
# test red.
#
# Exit 0 when every check passed.
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
IMAGE=${LICENSES_TEST_IMAGE:-docker.io/library/rust:1-bookworm}
ABOUT_TOML=${ABOUT_TOML:-$here/about.toml}
ABOUT_VERSION=$(sed -n 's/^ARG CARGO_ABOUT_VERSION=\(.*\)$/\1/p' "$here/Containerfile" | head -n 1)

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
  if "$@" >/dev/null 2>&1; then
    ok "$what"
  else
    bad "$what"
    return 1
  fi
}
said() { grep -qF -- "$1" <<<"$OUT"; }
refused() { [ "$RC" != 0 ]; }
succeeded() { [ "$RC" = 0 ]; }
show() { while IFS= read -r l; do printf '       | %s\n' "$l"; done <<<"$OUT"; }

T=$(mktemp -d "${TMPDIR:-/tmp}/licenses-test.XXXXXX")
trap 'rm -rf "$T"' EXIT

echo "== static"
check "licenses.sh is shellcheck-clean" \
  docker run --rm -v "$here:/mnt:ro" docker.io/koalaman/shellcheck:stable /mnt/licenses.sh
check "this test is shellcheck-clean" \
  docker run --rm -v "$here:/mnt:ro" docker.io/koalaman/shellcheck:stable /mnt/licenses-test.sh

echo "== the config names every crate of ours that's AGPL"
# A new AGPL crate of ours has to be added to about.toml, or the image build
# refuses it, so a crate that's added here without it is caught first.
agpl_crates=$(grep -l '^license = "AGPL-3.0-or-later"' "$here"/../crates/*/Cargo.toml | while read -r f; do sed -n 's/^name = "\(.*\)"/\1/p' "$f" | head -n 1; done | sort | paste -sd' ' -)
named=$(awk '/^\[[a-z0-9_-]+\]$/ { name = substr($0, 2, length($0) - 2) } /^accepted = \["AGPL-3.0-or-later"\]$/ { print name }' "$ABOUT_TOML" | sort | paste -sd' ' -)
check "the AGPL crates in crates/ ($agpl_crates) are the ones about.toml accepts it for ($named)" test -n "$agpl_crates" -a "$agpl_crates" = "$named"
check "the Containerfile pins a cargo-about version" test -n "$ABOUT_VERSION"

echo "== cargo-about"
ABOUT=${CARGO_ABOUT:-}
if [ -z "$ABOUT" ]; then
  mkdir -p "$T/about-build"
  echo "  (building cargo-about $ABOUT_VERSION for $IMAGE)"
  docker run --rm --user "$(id -u):$(id -g)" -e HOME=/tmp -e CARGO_HOME=/tmp/cargo -v "$T/about-build:/out" "$IMAGE" \
    cargo install --locked --features cli --root /out "cargo-about@$ABOUT_VERSION" >"$T/about-build.log" 2>&1 || {
    tail -n 20 "$T/about-build.log"
    echo "couldn't build cargo-about"
    exit 1
  }
  ABOUT=$T/about-build/bin/cargo-about
fi

# A crate: dir, name, licence expression (or "-" for none), licence file text
# (or "-" for no file).
crate() {
  local dir=$T/fixture/$1 name=$1 lic=$2 text=$3
  mkdir -p "$dir/src"
  : >"$dir/src/lib.rs"
  {
    printf '[package]\nname = "%s"\nversion = "0.1.0"\nedition = "2021"\n' "$name"
    [ "$lic" = - ] || printf 'license = "%s"\n' "$lic"
  } >"$dir/Cargo.toml"
  [ "$text" = - ] || printf '%s\n' "$text" >"$dir/LICENSE"
}
MIT_TEXT='Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions: The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software. THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED.'
# The root, `vilago`, with $1 as extra lines under [dependencies].
root() {
  local dir=$T/fixture/vilago
  mkdir -p "$dir/src"
  : >"$dir/src/lib.rs"
  printf '[package]\nname = "vilago"\nversion = "0.1.0"\nedition = "2021"\nlicense = "AGPL-3.0-or-later"\n\n[dependencies]\npermissive = { path = "../permissive" }\ndual = { path = "../dual" }\nmpl = { path = "../mpl" }\n%s\n' "$1" >"$dir/Cargo.toml"
  printf 'AGPL text\n' >"$dir/LICENSE"
  rm -f "$dir/Cargo.lock"
}
crate permissive MIT "$MIT_TEXT"
crate dual "MIT OR GPL-3.0-only" "$MIT_TEXT"
crate mpl MPL-2.0 "Mozilla Public License Version 2.0"
crate sspl SSPL-1.0 "Server Side Public License"
crate agpl-third-party AGPL-3.0-or-later "GNU AFFERO GENERAL PUBLIC LICENSE Version 3"
crate nolicense - -
crate acme LicenseRef-Acme "Acme's own terms"
chmod -R a+rX "$T/fixture"

# Runs licenses.sh over the fixture in the container, the way the Containerfile
# does: as a user who isn't root, with no network and no registry.
gen() {
  rm -rf "$T/out"
  mkdir -p "$T/out"
  OUT=$(docker run --rm --network none --user "$(id -u):$(id -g)" -e HOME=/tmp -e CARGO_HOME=/tmp/cargo \
    -e LICENSES_CONFIG=/config/about.toml \
    -v "$T/fixture:/w" -v "$T/out:/out" -v "${fixture_scripts:-$here}:/deploy:ro" -v "$ABOUT_TOML:/config/about.toml:ro" \
    -v "$ABOUT:/usr/local/bin/cargo-about:ro" -w /w/vilago "$IMAGE" \
    bash -c 'cargo generate-lockfile --offline >/dev/null 2>&1 && bash /deploy/licenses.sh /out /w/vilago/Cargo.toml' 2>&1)
  RC=$?
}
listed() { grep -qF -- "$1" "$T/out/THIRD-PARTY-LICENSES.txt"; }
tail_matches_notices() {
  local file=$here/native-notices.txt
  [ -s "$file" ] && tail -c "$(wc -c <"$file")" "$T/out/THIRD-PARTY-LICENSES.txt" | cmp - "$file"
}
no_list() { [ ! -e "$T/out/THIRD-PARTY-LICENSES.txt" ]; }

echo "== accepted: permissive, MPL-2.0, a choice that includes one, and our own AGPL crate"
root ""
gen
check "the list is made" succeeded || show
check "  it lists the MIT crate" listed "permissive 0.1.0"
check "  with the licence's text" listed "Permission is hereby granted"
check "  the MPL crate" listed "mpl 0.1.0"
check "  our own AGPL crate" listed "vilago 0.1.0"
check "  and a crate offered under a choice by the one that's allowed" listed "dual 0.1.0"
check "  which isn't listed under the GPL it also offered" test "$(grep -c 'GPL-3.0-only\|GNU GENERAL PUBLIC' "$T/out/THIRD-PARTY-LICENSES.txt")" = 0

check "  the full native notices follow the crate list" tail_matches_notices
for text in 'Zetetic LLC' 'OpenSSL Project Authors' 'Apache License' 'The ggml authors' 'BoringSSL' 'fiat-crypto' 'BLAKE3'; do
  check "  bundled code: $text" listed "$text"
done

echo "== refused: the native notices are missing or empty"
mkdir "$T/scripts"
cp "$here/licenses.sh" "$here/about.hbs" "$T/scripts/"
fixture_scripts=$T/scripts gen
check "  missing notices: refused" refused
check "  says which file" said "native-notices.txt"
check "  no partial list" no_list
: >"$T/scripts/native-notices.txt"
fixture_scripts=$T/scripts gen
check "  empty notices: refused" refused
check "  no partial list" no_list

echo "== refused: a licence that isn't on the list"
root 'sspl = { path = "../sspl" }'
gen
check "a crate under SSPL-1.0: refused" refused
check "  and says which crate" said "sspl"
check "  and no list is written" no_list
root 'agpl-third-party = { path = "../agpl-third-party" }'
gen
check "a third-party crate under the AGPL: refused" refused
check "  and says which crate" said "agpl-third-party"
check "  and no list is written" no_list
root 'nolicense = { path = "../nolicense" }'
gen
check "a crate that says no licence: refused" refused
check "  and says which crate" said "nolicense"
root 'acme = { path = "../acme" }'
gen
check "a crate under a licence of its own: refused" refused
check "  and says which crate" said "acme"

echo "== not refused: what isn't linked into the binary"
root ""
printf '\n[dev-dependencies]\nsspl = { path = "../sspl" }\n' >>"$T/fixture/vilago/Cargo.toml"
gen
check "a crate only under [dev-dependencies]: not refused" succeeded || show
root ""
printf '\n[build-dependencies]\nsspl = { path = "../sspl" }\n' >>"$T/fixture/vilago/Cargo.toml"
gen
check "a crate only under [build-dependencies]: not refused" succeeded || show
root ""
printf '\n[target.x86_64-pc-windows-msvc.dependencies]\nsspl = { path = "../sspl" }\n' >>"$T/fixture/vilago/Cargo.toml"
gen
check "a crate only for Windows: not refused" succeeded || show

echo
echo "PASS $passes, FAIL $fails"
for f in "${failed[@]}"; do echo "  failed: $f"; done
[ "$fails" = 0 ]
