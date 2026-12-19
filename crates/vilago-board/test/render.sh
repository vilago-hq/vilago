#!/usr/bin/env bash
# render.sh <fixture> <hash> <out.png> [taps]
#
# Renders the Tasks app (app/index.html) in headless chromium, 390 CSS pixels
# wide at 2x, at its full height, with webxdc-stub.js replaying the updates in
# fixtures/<fixture>.json. <hash> is the screen, as in §A of
# docs/designs/2026-10-04-tasks-app.md, without the '#'; pass "" for none.
#
# For checking a screen against docs/designs/tasks-app/<name>.png by eye
# (§K): the same words, the same controls in the same order. Headless
# chromium is not Delta Chat's webview; say which one a check used.
#
# [taps] is a JSON array of taps to replay once the page draws, as
# webxdc-stub.js describes, in place of the fixture's own: how a render
# reaches a flow's later steps.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
fixture=${1:?fixture name, from fixtures/}
hash=${2-}
out=${3:?output png}
taps=${4-}
fx="$here/fixtures/$fixture.json"
[ -f "$fx" ] || { echo "no fixture $fx" >&2; exit 2; }
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
# The page with its parts put in (#1598), as vilago_board::index_html builds
# it: BOARD_PAGE if it names one, or the crate's `page` example's.
if [ -n "${BOARD_PAGE-}" ]; then
  cp "$BOARD_PAGE" "$dir/index.html"
else
  (cd "$here" && cargo run -q -p vilago-board --example page) > "$dir/index.html"
fi
# Built with the handoff wire format's golden identity (#805), as the harness
# builds a card with its own: a fixture's bundle is signed by that seed.
sed -i 's#/\*IDENTITY\*/""/\*IDENTITY_END\*/#/*IDENTITY*/"JUO5L/EJVRFHatyDadtt3JM2ZaEZeN2hQE7hBmypVZ0="/*IDENTITY_END*/#' "$dir/index.html"
grep -q 'JUO5L/EJVRFH' "$dir/index.html" || { echo "the identity was not built in" >&2; exit 1; }
{ printf 'window.__FIXTURE__ = '; cat "$fx"; printf ';\n'
  [ -n "$taps" ] && printf 'window.__FIXTURE__.taps = %s;\n' "$taps"
  cat "$here/webxdc-stub.js"; } > "$dir/webxdc.js"
url="file://$dir/index.html${hash:+#$hash}"
chrome=${CHROMIUM:-chromium}
# Each run gets its own profile: the page keeps a flow's step in
# localStorage, so a second run on the first one's profile opens where the
# first run's taps left it, and the taps replay against the wrong screen.
common=(--headless=new --no-sandbox --disable-gpu --hide-scrollbars --virtual-time-budget=8000)
h=$("$chrome" "${common[@]}" --user-data-dir="$dir/measure" --window-size=390,844 --dump-dom "$url" 2>/dev/null |
  grep -o 'data-render-height="[0-9]*"' | grep -o '[0-9][0-9]*' || true)
h=${h:-844}
[ "$h" -lt 844 ] && h=844
"$chrome" "${common[@]}" --user-data-dir="$dir/shot" --force-device-scale-factor=2 --window-size=390,"$h" \
  --screenshot="$out" "$url" >/dev/null 2>&1
[ -s "$out" ] || { echo "chromium wrote no $out" >&2; exit 1; }
echo "$out: 390x$h"
