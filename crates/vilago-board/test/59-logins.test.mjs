// The tasks app's tests for Claude's and Codex's sign-ins and a website
// login's page, drawn by Preact (#1869 PR 4b-1): `49-other-logins.js`'s
// `ClaudeFlowView` and `CodexFlowView`, and `43-website-login.js`'s
// `SitePageView`. With the four rules for secrets, for Claude's code.
import test from 'node:test';
import assert from 'node:assert/strict';
import { unescape, go, press, payloads, HEX, setupCard, pontoCard, pontoConn } from './harness.mjs';
import { requests, submits, bundleUpdate, opened, typeKey, submitKey, claudeStarts, CLAUDE_CODE, CODEX_URL } from './harness.mjs';
import { LOGIN_OK, LOGIN_REFUSED } from './harness.mjs';

const H = '<img src=x onerror=alert(1)>" data-evil="1';
const count = (t, s) => t.split(s).length - 1;
const held = (run) => run.ev('VIEWS.has(document.getElementById("list"))');
// Pebble's page, the last Setup screen drawn as a string until #1869 step 8.
const RING = '<div class="flowname">Pebble Index</div>';
// **Every string Preact holds for the list**: each vnode's text whole, and
// its props' strings (58-flows' walk).
const vnodeStrings = (run) => JSON.parse(run.ev(`(() => {
  const out = [];
  const strings = (x, depth) => {
    if (x === null || x === undefined || typeof x === "function") return;
    if (typeof x !== "object") { out.push(String(x)); return; }
    if (depth > 2 || "__k" in x || "type" in x) return;
    for (const y of Object.values(x)) strings(y, depth + 1);
  };
  const walk = (v) => {
    if (!v || typeof v !== "object") return;
    if (typeof v.props === "string" || typeof v.props === "number") out.push(String(v.props));
    else for (const [k, x] of Object.entries(v.props || {})) if (k !== "children") strings(x, 0);
    for (const c of v.__k || []) walk(c);
  };
  walk(document.getElementById("list").__k);
  return JSON.stringify(out);
})()`));

// Claude's sign-in, to its code field, with its box there or not.
function toClaudePaste(run, { box = true } = {}) {
  run.text();
  press(run, '[data-claude-start]');
  const start = claudeStarts(run).at(-1);
  run.arrive({ v: 1, kind: 'claude.link', request: start.request, url: 'https://claude.ai/oauth/authorize?x=1' });
  press(run, '[data-claude-open]');
  const asked = requests(run).at(-1);
  const b = bundleUpdate(asked.nonce, 'claude');
  if (box) run.arrive(b.update);
  return b;
}
const addClaude = (run) => { run.text(); return run.el('list').querySelectorAll('[data-setup-submit]')[0]; };
// Codex's sign-in, to its code.
function toCodexCode(run) {
  run.text();
  press(run, '[data-codex-start]');
  const start = payloads(run.sent).filter((p) => p.kind === 'codex.start').at(-1);
  run.arrive({ v: 1, kind: 'codex.link', request: start.request, url: CODEX_URL, code: 'ABCD-EFG23' });
  return start;
}

const SCREENS = [
  ["Claude's About", () => setupCard('#setup-claude'), 'Add Claude for your agents'],
  ["Claude's sign-in", () => { const r = setupCard('#setup-claude'); r.text(); press(r, '[data-claude-start]');
    r.arrive({ v: 1, kind: 'claude.link', request: claudeStarts(r)[0].request, url: 'https://claude.ai/oauth/authorize?x=1' }); return r; },
    'Sign in to Claude'],
  ["Claude's code", () => { const r = setupCard('#setup-claude'); toClaudePaste(r); return r; }, 'Paste the code'],
  ["Codex's About", () => setupCard('#setup-codex'), 'Add Codex for your agents'],
  ["Codex's code", () => { const r = setupCard('#setup-codex'); toCodexCode(r); return r; }, 'Sign in to Codex'],
  ["a login's page", () => pontoCard('#setup-site-' + LOGIN_OK.id, { connections: [pontoConn(), LOGIN_OK] }), 'Remove this login'],
  ["a login that can't log in", () => pontoCard('#setup-site-' + LOGIN_REFUSED.id, { connections: [pontoConn(), LOGIN_REFUSED] }),
    'Change the username or password'],
];

test("Claude's and Codex's sign-ins and a login's page are drawn by Preact, with no innerHTML write", () => {
  for (const [what, open, says] of SCREENS) {
    const run = open();
    const t = unescape(run.text());
    assert.ok(t.includes(says), what + ': ' + t);
    assert.equal(run.el('list').writes, 0, what + ' was written as markup');
    assert.equal(held(run), true, what);
  }
});

test("each of 4b-1's screens swaps both ways: with Setup's front page, and with the ring's page", () => {
  for (const [what, open, says] of SCREENS) {
    const run = open();
    run.text();
    const hash = run.location.hash.replace(/^#/, '');
    let t = unescape(go(run, 'setup'));
    assert.ok(t.includes('AI providers') && !t.includes(says), what + ': ' + t);
    assert.equal(held(run), true, what);
    t = go(run, 'setup-pebble');
    assert.ok(t.includes(RING) && !unescape(t).includes(says), what + ': ' + t);
    assert.equal(held(run), true, what);
    t = unescape(go(run, hash));
    assert.equal(held(run), true, what);
    assert.ok(!t.includes(RING), what + ': ' + t);
  }
});

// **Rule 1: Claude's code lives only in its field.**
test("Claude's code typed, with the page drawn again and again, is only in its field", () => {
  const storage = new Map();
  const run = setupCard('#setup-claude', { storage });
  toClaudePaste(run);
  const field = typeKey(run, CLAUDE_CODE);
  const looked = () => {
    const strings = vnodeStrings(run);
    assert.ok(strings.length > 10, 'the vnode walk sees the page: ' + strings.length);
    assert.ok(!strings.some((s) => s.includes(CLAUDE_CODE)), 'in a vnode');
    assert.ok(!run.text().includes(CLAUDE_CODE), 'in the markup');
    assert.ok(!JSON.stringify(payloads(run.sent)).includes(CLAUDE_CODE), 'sent');
    for (const [k, v] of storage) assert.ok(!v.includes(CLAUDE_CODE), 'kept as ' + k);
    assert.ok(!run.ev('JSON.stringify([SETUPF, SETUP_LIVE.keyState])').includes(CLAUDE_CODE), 'in the page state');
  };
  for (let i = 0; i < 4; i++) {
    run.arrive({ v: 1, kind: 'claude.fetching', request: 'f0f0f0f0f0f0f0f0' });
    run.text();
    assert.equal(run.el('list').querySelectorAll('[data-setupkey]')[0], field, 'the same field');
    assert.equal(field.value, CLAUDE_CODE);
  }
  looked();
  submitKey(run);
  assert.equal(field.value, '', 'emptied once sealed');
  looked();
});

// **A code typed for one sign-in is never the next one's** (4a's lesson):
// Start again begins a new sign-in, and its code field is its own.
test("a code typed for one Claude sign-in isn't in the next one's field, and Add Claude stays off there", () => {
  const run = setupCard('#setup-claude');
  toClaudePaste(run);
  const first = typeKey(run, CLAUDE_CODE);
  assert.equal(addClaude(run).disabled, false, 'ready');
  // Straight to another sign-in's code field: a new sign-in (its own
  // request and box), on the same step, as one kept from another visit
  // would come back.
  run.ev(`(() => { SETUPF = { flow: "claude", step: "paste", nonce: newRequestId(), request: newRequestId(), row: null,
    handoff: null, done: false }; keepSetup(); render(); })()`);
  const check = (what) => {
    run.text();
    const field = run.el('list').querySelectorAll('[data-setupkey]')[0];
    assert.notEqual(field, first, what + ': a field of its own');
    assert.equal(field.value, '', what);
    assert.equal(run.ev('SETUP_LIVE.keyState'), '', what);
    assert.equal(addClaude(run).disabled, true, what + ': Add Claude off');
  };
  check('at once');
  run.arrive(bundleUpdate(requests(run).at(-1).nonce, 'claude').update);
  check('with its box ready');
  const before = submits(run).length;
  submitKey(run);
  assert.equal(submits(run).length, before, 'nothing sealed');
});

// **Rule 2: the sealing doesn't move.**
test("Claude's code, typed with the page drawn between, is sealed as the harness reads it, once", () => {
  const run = setupCard('#setup-claude');
  const { secret } = toClaudePaste(run);
  typeKey(run, CLAUDE_CODE.slice(0, 20));
  run.arrive({ v: 1, kind: 'claude.fetching', request: 'f0f0f0f0f0f0f0f0' });
  typeKey(run, '  ' + CLAUDE_CODE + ' ');
  run.arrive({ v: 1, kind: 'claude.fetching', request: 'f0f0f0f0f0f0f0f0' });
  submitKey(run);
  // A second tap has nothing to land on: Add Claude is gone, and the field
  // was emptied.
  assert.equal(run.el('list').querySelectorAll('[data-setup-submit]').length, 0, run.text());
  assert.equal(submits(run).length, 1, 'one tap, one sealed code');
  const sealed = opened(submits(run)[0], secret);
  assert.deepEqual(sealed, { secret_type: 'claude-code', provider: 'claude', secret: CLAUDE_CODE });
  assert.deepEqual(Object.keys(sealed), Object.keys(HEX.claude_plaintext));
});

// **Rule 3: Add Claude waits** for the box and a code, across redraws.
test('Add Claude is off until the box is ready and a code is typed, and stays so across redraws', () => {
  const run = setupCard('#setup-claude');
  toClaudePaste(run, { box: false });
  typeKey(run, CLAUDE_CODE);
  assert.equal(addClaude(run).disabled, true, 'no box yet');
  assert.ok(run.text().includes('<p class="hint" id="setup-count">Getting ready…</p>'), run.text());
  run.arrive(bundleUpdate(requests(run).at(-1).nonce, 'claude').update);
  assert.equal(addClaude(run).disabled, false, 'the box, and a code');
  run.arrive({ v: 1, kind: 'claude.fetching', request: 'f0f0f0f0f0f0f0f0' });
  assert.equal(addClaude(run).disabled, false, 'across a redraw');
  typeKey(run, '   ');
  assert.equal(addClaude(run).disabled, true, 'no code');
});

// **Rule 4: a sign-in's page is the provider's own**, and its words text.
test("a sign-in page that isn't Claude's or OpenAI's is neither shown nor opened, and what they say is text", () => {
  let run = setupCard('#setup-claude');
  run.text();
  press(run, '[data-claude-start]');
  run.arrive({ v: 1, kind: 'claude.link', request: claudeStarts(run)[0].request, url: 'https://evil.example/claude.ai/' });
  let t = unescape(run.text());
  assert.ok(t.includes("That link isn't Claude's") && !t.includes('data-claude-open'), t);
  run = setupCard('#setup-claude');
  run.text();
  press(run, '[data-claude-start]');
  run.arrive({ v: 1, kind: 'claude.failed', request: claudeStarts(run)[0].request, reason: H });
  t = run.text();
  assert.ok(t.includes('&lt;img src=x') && !t.includes('<img'), t);
  run = setupCard('#setup-codex');
  run.text();
  press(run, '[data-codex-start]');
  const req = payloads(run.sent).filter((p) => p.kind === 'codex.start')[0].request;
  run.arrive({ v: 1, kind: 'codex.link', request: req, url: CODEX_URL, code: H });
  t = run.text();
  assert.ok(t.includes('<p class="devcode" data-codex-code="1">&lt;img src=x') && !t.includes('<img'), t);
  press(run, '[data-codex-open]');
  assert.deepEqual(run.opened, [CODEX_URL]);
  run.arrive({ v: 1, kind: 'codex.link', request: req, url: 'https://auth.openai.com.evil.example/x', code: 'X' });
  t = unescape(run.text());
  assert.ok(t.includes("That link isn't OpenAI's") && !t.includes('data-codex-open'), t);
  run.arrive({ v: 1, kind: 'codex.result', request: req, ok: true, said: H });
  t = run.text();
  assert.ok(t.includes('&lt;img src=x') && !t.includes('<img'), t);
});

test("what a login says is text on its page: its site, account, address, why, who found it, and its uses", () => {
  const evil = { ...LOGIN_REFUSED, site: H, account: H, url: 'https://' + 'x'.repeat(8) + '/' + H, why: H, found_by: 'j1' };
  const run = pontoCard('#setup-site-' + evil.id, { connections: [pontoConn(), evil], agents: [{ agent: 'j1', name: H }] });
  run.text();
  const asked = payloads(run.sent).filter((p) => p.kind === 'site.uses').at(-1);
  run.arrive({ v: 1, kind: 'site.result', request: asked.request, ok: true, uses: [{ at: 1793400000, agent: 'j1', from: H, outcome: "Couldn't " + H }] });
  const t = run.text();
  assert.ok(t.includes('&lt;img src=x onerror=alert(1)&gt;'), t);
  assert.ok(!t.includes('<img') && !t.includes(' data-evil="1"'), t);
});

// **Two logins' pages, one straight after the other** (4a's lesson): the
// second is drawn afresh, with none of the first's uses or its Removing….
test("going straight from one login's page to another's draws the second afresh, with nothing of the first's", () => {
  const run = pontoCard('#setup-site-' + LOGIN_OK.id, { connections: [pontoConn(), LOGIN_OK, LOGIN_REFUSED] });
  run.text();
  const asked = payloads(run.sent).filter((p) => p.kind === 'site.uses').at(-1);
  run.arrive({ v: 1, kind: 'site.result', request: asked.request, ok: true, uses: [{ at: 1793400000, agent: 'j1', from: 'FIRSTS-USE' }] });
  assert.ok(run.text().includes('asked by FIRSTS-USE'), run.text());
  run.el('list').querySelectorAll('[data-site-remove]')[0].onclick();
  assert.ok(run.text().includes('Removing…'), run.text());
  const first = run.el('list').querySelectorAll('.page')[0];
  const t = go(run, 'setup-site-' + LOGIN_REFUSED.id);
  assert.notEqual(run.el('list').querySelectorAll('.page')[0], first, 'a page of its own');
  assert.ok(t.includes('library.example.org') && !t.includes('power.example.com'), t);
  assert.ok(!t.includes('FIRSTS-USE') && t.includes('Getting its use log…'), t);
  assert.ok(!t.includes('Removing…') && t.includes('data-site-remove="' + LOGIN_REFUSED.id + '"'), t);
  assert.equal(payloads(run.sent).filter((p) => p.kind === 'site.uses').at(-1).login, LOGIN_REFUSED.id);
});

// **A double tap sends once**: Codex's Start, and a login's Remove.
test("Codex's Start and a login's Remove, tapped twice, each send once", () => {
  // Codex's Start: once tapped, it's gone from the page, so a second tap
  // has nothing to land on.
  let run = setupCard('#setup-codex');
  press(run, '[data-codex-start]');
  assert.equal(run.el('list').querySelectorAll('[data-codex-start]').length, 0, run.text());
  assert.equal(payloads(run.sent).filter((p) => p.kind === 'codex.start').length, 1);
  run = pontoCard('#setup-site-' + LOGIN_OK.id, { connections: [pontoConn(), LOGIN_OK] });
  run.text();
  const remove = run.el('list').querySelectorAll('[data-site-remove]')[0];
  remove.onclick();
  remove.onclick();
  assert.equal(payloads(run.sent).filter((p) => p.kind === 'connection.disconnect').length, 1);
  assert.ok(run.text().includes('Removing…') && !run.text().includes('data-site-remove'), run.text());
});
