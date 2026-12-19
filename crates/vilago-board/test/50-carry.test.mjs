// **What is typed stays on the screen it was typed on** (#1901): straight to
// another provider's, another login's, another wait's, the next screen's
// field is empty, and its button off. Since #1869 PR 4b-2 Preact draws them
// all, each keyed by the draft or wait it's for; before, a string screen's
// fields were carried across its own redraw (`setupTyping`), and these held
// that to its own screen.
import test from 'node:test';
import assert from 'node:assert/strict';
import { unescape, go, press, requests, submits, bundleUpdate, typeKey, submitKey, toPaste, OR_KEY, SITE_PW,
  LOGIN_OK, LOGIN_REFUSED, sitesTab, pontoCard, pontoConn, githubConn, LINEAR_KEY, claudeStarts, CLAUDE_CODE } from './harness.mjs';

const keyField = (run) => { run.text(); return run.el('list').querySelectorAll('[data-setupkey]')[0]; };
// **Whether a string screen's button is off**: as its wiring last set it, or
// else as its markup drew it (the fake's parsed tag reads no bare
// attribute).
const off = (run, hook = 'data-setup-submit') => {
  const b = run.el('list').querySelectorAll('[' + hook + ']')[0];
  assert.ok(b, 'no ' + hook + ': ' + run.text());
  if (typeof b.disabled === 'boolean') return b.disabled;
  return new RegExp('<button[^>]*' + hook + '="1"[^>]*\\sdisabled[\\s>]').test(run.el('list').innerHTML);
};
const CHANGE = '#setup-site-' + LOGIN_REFUSED.id + '-password';
// **A login's Change page, as it opens straight after another screen**: on
// its password field, empty, and Keep it off, at once and with its own box
// ready; a tap seals nothing.
function changePageIsEmpty(run, what) {
  const before = submits(run).length;
  const check = (when) => {
    const t = unescape(run.text());
    assert.ok(t.includes('Change your login for library.example.org'), what + ', ' + when + ': ' + t);
    assert.equal(keyField(run).value, '', what + ', ' + when + ': the password field');
    assert.equal(off(run), true, what + ', ' + when + ': Keep it');
  };
  check('at once');
  const asked = requests(run).at(-1);
  assert.equal(asked.flow, 'site');
  run.arrive(bundleUpdate(asked.nonce, 'site').update);
  check('with its box ready');
  submitKey(run);
  assert.equal(submits(run).length, before, what + ': nothing sealed');
}

test("a key typed on OpenRouter's page isn't in a login's password field opened straight after", () => {
  const run = sitesTab([LOGIN_OK, LOGIN_REFUSED], '#setup-openrouter');
  toPaste(run);
  run.arrive(bundleUpdate(requests(run).at(-1).nonce).update);
  typeKey(run, OR_KEY);
  assert.equal(off(run), false, "OpenRouter's, ready");
  go(run, CHANGE.slice(1));
  changePageIsEmpty(run, "from OpenRouter's key");
});

test("a password typed for one login isn't in another login's field opened straight after", () => {
  const run = sitesTab([LOGIN_OK, LOGIN_REFUSED], '#setup-site-' + LOGIN_OK.id + '-password');
  run.text();
  run.arrive(bundleUpdate(requests(run).at(-1).nonce, 'site').update);
  typeKey(run, SITE_PW);
  assert.equal(off(run), false, "the first login's, ready");
  go(run, CHANGE.slice(1));
  changePageIsEmpty(run, "from the first login's password");
});

// **Nothing is read from a box Preact holds**: a view keeps its own fields.
test("a key typed on a service's key page, which Preact draws, isn't in a string screen's field", () => {
  const run = pontoCard('#setup-ponto-key-github', { connections: [githubConn(), pontoConn(), LOGIN_REFUSED] });
  run.text();
  run.arrive(bundleUpdate(requests(run).at(-1).nonce, 'ponto').update);
  typeKey(run, LINEAR_KEY);
  go(run, CHANGE.slice(1));
  changePageIsEmpty(run, "from GitHub's key");
});

test("Claude's code, typed in a box Preact holds, isn't in a string screen's field", () => {
  const run = sitesTab([LOGIN_REFUSED], '#setup-claude');
  run.text();
  press(run, '[data-claude-start]');
  run.arrive({ v: 1, kind: 'claude.link', request: claudeStarts(run).at(-1).request, url: 'https://claude.ai/oauth/authorize?x=1' });
  press(run, '[data-claude-open]');
  run.arrive(bundleUpdate(requests(run).at(-1).nonce, 'claude').update);
  typeKey(run, CLAUDE_CODE);
  go(run, CHANGE.slice(1));
  changePageIsEmpty(run, "from Claude's code");
});

// The issue's own case: OpenAI opens on its About step, which has no field,
// so nothing reaches its key's step even before #1901. Held all the same.
test("a key typed on OpenRouter's page isn't in OpenAI's, opened straight after", () => {
  const run = sitesTab([], '#setup-openrouter');
  toPaste(run);
  run.arrive(bundleUpdate(requests(run).at(-1).nonce).update);
  typeKey(run, OR_KEY);
  go(run, 'setup-openai');
  toPaste(run);
  run.arrive(bundleUpdate(requests(run).at(-1).nonce, 'openai').update);
  assert.ok(unescape(run.text()).includes('Add OpenAI'), run.text());
  assert.equal(keyField(run).value, '');
  assert.equal(off(run), true, 'Add this key');
});

// **The same screen keeps what's typed**, as before #1901: the box arriving
// redraws the page, and the key, the focus and the caret stay.
test('typed on a key page, a redraw keeps the value, the focus and the caret', () => {
  const run = sitesTab([], '#setup-openrouter');
  toPaste(run);
  const old = typeKey(run, OR_KEY);
  old.selectionStart = old.selectionEnd = 5;
  run.sandbox.document.activeElement = old;
  run.arrive(bundleUpdate(requests(run).at(-1).nonce).update);
  const now = keyField(run);
  assert.equal(now.value, OR_KEY);
  assert.equal(run.sandbox.document.activeElement, now, 'the focus');
  assert.deepEqual([now.selectionStart, now.selectionEnd], [5, 5], 'the caret');
  assert.equal(off(run), false, 'Add this key, on');
  assert.ok(run.text().includes('<p class="hint" id="setup-count">Looks complete</p>'), run.text());
});
