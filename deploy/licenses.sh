#!/usr/bin/env bash
# The list of third-party licences for the crates linked into `vilago` (#2213,
# #489 item 4), and the check that every one is on the allowed list.
#
#   deploy/licenses.sh <out dir> [<manifest path>]
#
# Writes <out dir>/THIRD-PARTY-LICENSES.txt: every crate `vilago` links, with
# its licence's text, then the notices for the bundled native code. A missing
# list, missing notices or an unaccepted licence stops the build.
#
# Merge checks and the image run the same licenses stage, before compiling
# with the same locked dependencies. The image installs the result in
# /usr/share/doc/vilago/. The Containerfile pins cargo-about. When changing a
# native dependency, check its bundled sources and update native-notices.txt.
# The manifest path defaults to crates/vilago's. The config and the
# template are `about.toml` and `about.hbs` beside this script. Tests can
# override them with LICENSES_CONFIG and LICENSES_TEMPLATE.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"

die() {
  echo "deploy/licenses.sh: $*" >&2
  exit 1
}

[ $# -ge 1 ] && [ $# -le 2 ] || {
  echo "usage: $0 <out dir> [<manifest path>]" >&2
  exit 2
}
out=$1
manifest=${2:-$here/../crates/vilago/Cargo.toml}
config=${LICENSES_CONFIG:-$here/about.toml}
template=${LICENSES_TEMPLATE:-$here/about.hbs}
notices=$here/native-notices.txt

command -v cargo-about >/dev/null 2>&1 || die "cargo-about isn't installed (cargo install --locked --features cli cargo-about)"
[ -r "$manifest" ] || die "can't read $manifest"
[ -r "$config" ] || die "can't read $config"
[ -r "$template" ] || die "can't read $template"

[ -f "$notices" ] && [ -s "$notices" ] || die "missing or empty $notices"
mkdir -p "$out"
list=$(mktemp "${TMPDIR:-/tmp}/third-party.XXXXXX")
trap 'rm -f "$list"' EXIT

# --fail: also a crate whose licence can't be read, or has no text to show.
cargo about generate --locked --fail \
  --manifest-path "$manifest" --config "$config" \
  --output-file "$list" "$template" ||
  die "a crate's licence isn't on the allowed list (${config##*/}), or couldn't be read (above)"
[ -s "$list" ] || die "cargo-about wrote no list"
printf '\n' >>"$list"
cat "$notices" >>"$list"
mv "$list" "$out/THIRD-PARTY-LICENSES.txt"
chmod 0644 "$out/THIRD-PARTY-LICENSES.txt"
echo "licenses: $(grep -c '^Used by:' "$out/THIRD-PARTY-LICENSES.txt") licence texts for the crates $manifest links, in $out/THIRD-PARTY-LICENSES.txt"
