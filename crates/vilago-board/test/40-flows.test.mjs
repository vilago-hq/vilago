// The tasks app's tests for app/parts/40-flows.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { GROUP_HTML, SCRIPT_RE, gm } from './harness.mjs';
// **One function to a name** (#1532, E4): the page had two top-level
// `function canon`s, and the second won everywhere, so an edit to the first
// did nothing, and deleting the second "as a duplicate" would have broken
// every signed update. The page's scripts share one scope.
test('no top-level function name is declared twice on the page', () => {
  const names = [];
  for (const [, attrs, body] of GROUP_HTML.matchAll(SCRIPT_RE)) {
    if (/\ssrc=/.test(attrs)) continue;
    for (const [, name] of body.matchAll(/^(?:async\s+)?function\s*\*?\s*([A-Za-z_$][\w$]*)\s*\(/gm)) names.push(name);
  }
  assert.ok(names.length > 100, 'found the functions: ' + names.length);
  const twice = [...new Set(names.filter((n, i) => names.indexOf(n) !== i))];
  assert.deepEqual(twice, [], 'declared more than once: ' + twice.join(', '));
});
