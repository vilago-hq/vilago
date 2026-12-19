// The tasks app's tests for connecting a service, drawn by Preact (#1869
// PR 4a): its flow (`46-ponto-flow.js`) -- a catalog service's About, its
// steps, the paste, a sign-in on another device and on the service's own
// page, by hand, an MCP server, the done step -- and an SSH server's two
// screens (`47-ponto-connection.js`). With the four rules for secrets.
import test from 'node:test';
import assert from 'node:assert/strict';
import { unescape, go, press, pontoCard, pontoConn, pontoFacts, typeIn, payloads, HEX } from './harness.mjs';
import { PONTO_LINEAR, PONTO_LINEAR_CODE, PONTO_GITHUB, LINEAR_KEY, RELAYED, sentOf, toPontoPaste, typeKey } from './harness.mjs';
import { submitKey, submits, opened, requests, bundleUpdate, pontoKept, sshConn, githubConn, PONTO_DRAFT } from './harness.mjs';

const H = '<img src=x onerror=alert(1)>" data-evil="1';
const count = (t, s) => t.split(s).length - 1;
const held = (run) => run.ev('VIEWS.has(document.getElementById("list"))');
// Pebble's page, the last Setup screen drawn as a string until #1869 step 8.
const RING = '<div class="flowname">Pebble Index</div>';
// **Every prop of every vnode Preact holds for the list**, as strings: what
// a secret must never be in (Preact's own fields, `__k` its children).
const vnodeStrings = (run) => JSON.parse(run.ev(`(() => {
  const out = [];
  const strings = (x, depth) => {
    if (x === null || x === undefined || typeof x === "function") return;
    if (typeof x !== "object") { out.push(String(x)); return; }
    // A vnode's children are walked as vnodes, below; any other object's
    // strings are taken, a level or two deep.
    if (depth > 2 || "__k" in x || "type" in x) return;
    for (const y of Object.values(x)) strings(y, depth + 1);
  };
  const walk = (v) => {
    if (!v || typeof v !== "object") return;
    // A text vnode's props is its text, whole.
    if (typeof v.props === "string" || typeof v.props === "number") out.push(String(v.props));
    else for (const [k, x] of Object.entries(v.props || {})) if (k !== "children") strings(x, 0);
    for (const c of v.__k || []) walk(c);
  };
  walk(document.getElementById("list").__k);
  return JSON.stringify(out);
})()`));

// The screens 4a draws, each reached as a person would.
const SCREENS = [
  ['a catalog service\'s About', () => pontoCard('#setup-ponto-add-linear'), "Connect Linear for your agents"],
  ['its steps', () => { const r = pontoCard('#setup-ponto-add-linear'); r.text(); press(r, '[data-setupstep]', (b) => b.dataset.setupstep === 'make'); return r; },
    'Make a key on Linear'],
  ['its paste', () => { const r = pontoCard('#setup-ponto-add-linear', {}, { crypto: true }); toPontoPaste(r); return r; }, 'Paste your Linear key'],
  ['by hand', () => { const r = pontoCard('#setup-ponto-new'); r.text(); press(r, '[data-setupstep]', (b) => b.dataset.setupstep === 'form'); return r; },
    'About the service'],
  ['a sign-in\'s code', () => {
    const r = pontoCard('#setup-ponto-add-github', { catalog: [PONTO_GITHUB, PONTO_LINEAR] });
    r.text(); press(r, '[data-ponto-signin]'); r.arrive({ ...HEX.ponto_code, request: sentOf(r, 'ponto.sign_in')[0].request }); return r;
  }, 'Sign in on GitHub'],
  ['a sign-in on its own page', () => {
    const r = pontoCard('#setup-ponto-add-linear', { catalog: [PONTO_LINEAR_CODE] });
    r.text(); press(r, '[data-ponto-signin]'); r.arrive({ ...HEX.ponto_authorize, request: sentOf(r, 'ponto.sign_in')[0].request }); return r;
  }, 'Say yes on Linear'],
  ['the done step', () => {
    const r = pontoCard('#setup-ponto-add-linear', {}, { crypto: true });
    const b = toPontoPaste(r); typeKey(r, LINEAR_KEY); submitKey(r); r.arrive(pontoKept(b.update.handoff)); return r;
  }, 'What may your agents do with it?'],
  ['a drafted job\'s key page', () => pontoCard('#setup-ponto-draftkey-' + PONTO_DRAFT.id, { ponto_drafts: [PONTO_DRAFT] }),
    'How to get the key'],
  ['an SSH server', () => pontoCard('#setup-ssh-new'), 'Its host keys'],
  ['an SSH connection\'s page', () => pontoCard('#setup-ssh-row-home', { connections: [sshConn()] }), 'Add this to each server'],
];

test("connecting a service, each of its screens, and an SSH server's are drawn by Preact, with no innerHTML write", () => {
  for (const [what, open, says] of SCREENS) {
    const run = open();
    const t = unescape(run.text());
    assert.ok(t.includes(says), what + ': ' + t);
    assert.equal(run.el('list').writes, 0, what + ' was written as markup');
    assert.equal(held(run), true, what);
  }
});

test("each of 4a's screens swaps both ways: with Setup's front page, and with the ring's page", () => {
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

// **Rule 1: a secret lives only in its field.**
test('a key typed, with the page drawn again and again, is only in its field: not in the markup, a vnode, a send or storage', () => {
  const storage = new Map();
  const run = pontoCard('#setup-ponto-add-linear', {}, { crypto: true, storage });
  toPontoPaste(run);
  const field = typeKey(run, LINEAR_KEY);
  for (let i = 0; i < 4; i++) {
    run.arrive(pontoFacts({}));
    run.text();
    assert.equal(run.el('list').querySelectorAll('[data-setupkey]')[0], field, 'the same field');
    assert.equal(field.value, LINEAR_KEY, 'still in its field');
  }
  const looked = () => {
    assert.ok(vnodeStrings(run).length > 20, 'the vnode walk sees the page: ' + vnodeStrings(run).length);
    assert.ok(!run.text().includes(LINEAR_KEY), 'in the markup');
    assert.ok(!vnodeStrings(run).some((s) => s.includes(LINEAR_KEY)), 'in a vnode');
    assert.ok(!JSON.stringify(payloads(run.sent)).includes(LINEAR_KEY), 'sent');
    for (const [k, v] of storage) assert.ok(!v.includes(LINEAR_KEY), 'kept as ' + k);
    assert.ok(!run.ev('JSON.stringify([SETUPF, SETUP_LIVE.keyState, SETUP_LIVE.pasted])').includes(LINEAR_KEY), 'in the page state');
  };
  looked();
  // Back a step and on again: no field anywhere holds it, and the key's is
  // a new one, empty.
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make');
  run.text();
  for (const f of run.el('list').querySelectorAll('[type]')) assert.notEqual(f.value, LINEAR_KEY);
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste');
  const fresh = run.el('list').querySelectorAll('[data-setupkey]')[0];
  assert.notEqual(fresh, field, 'a field of its own');
  assert.equal(fresh.value, '');
  looked();
  // Sealed, it goes only inside the box, and the field is emptied.
  typeKey(run, LINEAR_KEY);
  submitKey(run);
  assert.equal(fresh.value, '');
  looked();
});

test("a sign-in's pasted address is only in its field until it's sent as ponto.paste", () => {
  const storage = new Map();
  const run = pontoCard('#setup-ponto-add-linear', { catalog: [PONTO_LINEAR_CODE] }, { storage });
  run.text();
  press(run, '[data-ponto-signin]');
  run.arrive({ ...HEX.ponto_authorize, request: sentOf(run, 'ponto.sign_in')[0].request });
  run.text();
  assert.equal(run.el('list').querySelectorAll('[data-ponto-send]')[0].disabled, true, 'nothing pasted yet');
  const box = typeIn(run, 'data-ponto-pasted', RELAYED);
  run.arrive(pontoFacts({ catalog: [PONTO_LINEAR_CODE] }));
  run.text();
  assert.equal(run.el('list').querySelectorAll('[data-ponto-pasted]')[0], box);
  assert.equal(box.value, RELAYED);
  assert.equal(run.el('list').querySelectorAll('[data-ponto-send]')[0].disabled, false);
  assert.ok(!run.text().includes(RELAYED) && !vnodeStrings(run).some((s) => s.includes(RELAYED)), 'markup or vnode');
  for (const [k, v] of storage) assert.ok(!v.includes(RELAYED), 'kept as ' + k);
  press(run, '[data-ponto-send]');
  assert.equal(box.value, '', 'emptied once sent');
  assert.deepEqual(sentOf(run, 'ponto.paste').map((p) => p.blob), [RELAYED]);
});

// **Rule 2: the sealing doesn't move.** The same box opens to the harness's
// golden plaintext, the key typed with the page drawn between.
test('the key sealed from the moved screen opens to what the harness reads, as before', () => {
  const run = pontoCard('#setup-ponto-add-linear', {}, { crypto: true });
  const b = toPontoPaste(run);
  typeKey(run, LINEAR_KEY.slice(0, 10));
  run.arrive(pontoFacts({}));
  typeKey(run, LINEAR_KEY);
  run.arrive(pontoFacts({}));
  submitKey(run);
  assert.deepEqual(opened(submits(run)[0], b.secret), HEX.ponto_plaintext);
  assert.equal(submits(run).length, 1);
});

// **Rule 3: Connect waits** for the box and a key that looks complete, as the
// string page's wiring had it, across redraws.
test('Connect is off until the box is ready and the key looks complete, and stays so across redraws', () => {
  const run = pontoCard('#setup-ponto-add-linear', {}, { crypto: true });
  run.text();
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make');
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste');
  const submit = () => { run.text(); return run.el('list').querySelectorAll('[data-setup-submit]')[0]; };
  const hint = () => (run.text().match(/<p class="hint" id="setup-count">([^<]*)<\/p>/) || [])[1];
  typeKey(run, LINEAR_KEY);
  assert.equal(submit().disabled, true, 'no box yet');
  assert.equal(hint(), 'Getting ready…');
  run.arrive(pontoFacts({}));
  assert.equal(submit().disabled, true, 'still no box');
  run.arrive(bundleUpdate(requests(run).at(-1).nonce, 'ponto').update);
  assert.equal(submit().disabled, false, 'the box, and the key');
  assert.equal(hint(), 'Looks complete');
  run.arrive(pontoFacts({}));
  assert.equal(submit().disabled, false, 'across a redraw');
  typeKey(run, 'lin_api_ünicode');
  assert.equal(submit().disabled, true, 'not a key');
  assert.equal(hint(), 'A key is plain letters, digits and symbols');
  typeKey(run, '');
  assert.equal(hint(), 'Paste the whole key');
  assert.equal(submit().disabled, true);
});

// **Rule 4: a sign-in's page is the service's own**, and its code is text
// (a code that isn't one, the harness's answer drops: 46's tests).
test("a sign-in's code is text, and a page that isn't the service's own is neither shown nor opened", () => {
  const run = pontoCard('#setup-ponto-add-github', { catalog: [PONTO_GITHUB, PONTO_LINEAR] });
  run.text();
  press(run, '[data-ponto-signin]');
  const req = sentOf(run, 'ponto.sign_in')[0].request;
  run.arrive({ ...HEX.ponto_code, request: req });
  let t = unescape(run.text());
  assert.ok(t.includes('<p class="devcode" data-ponto-code="1">WDJB-MJHT</p>') && t.includes('data-ponto-verify'), t);
  press(run, '[data-ponto-verify]');
  assert.deepEqual(run.opened, [HEX.ponto_code.verification_uri], "only the service's own page");
  for (const u of ['https://evil.example/login/device', 'http://github.com/login/device', 'javascript:alert(1)']) {
    run.arrive({ ...HEX.ponto_code, request: req, verification_uri: u });
    t = unescape(run.text());
    assert.ok(t.includes("That page isn't GitHub's") && !t.includes('data-ponto-verify'), u + ': ' + t);
  }
  assert.equal(run.opened.length, 1, 'and none of these');
});

test('a field that isn\'t secret keeps every letter and its caret as it\'s typed, with facts arriving between', () => {
  for (const [what, steps, attr, word] of [
    ['a name, by hand', (r) => press(r, '[data-setupstep]', (b) => b.dataset.setupstep === 'form'), 'data-pontoname', 'Forgejo'],
    ['its hosts', (r) => press(r, '[data-setupstep]', (b) => b.dataset.setupstep === 'form'), 'data-pontohosts', 'code.example.com'],
    ['an MCP address', (r) => { press(r, '[data-setupstep]', (b) => b.dataset.setupstep === 'form');
      press(r, '[data-ponto-what]', (b) => b.dataset.pontoWhat === 'mcp'); }, 'data-pontomcpurl', 'https://mcp.example.com/'],
  ]) {
    const run = pontoCard('#setup-ponto-new');
    run.text();
    steps(run);
    const box = run.el('list').querySelectorAll('[' + attr + ']')[0];
    box.focus();
    let typed = '';
    for (const ch of word) {
      typed += ch;
      box.value = typed;
      box.selectionStart = box.selectionEnd = typed.length;
      // Only the test writes the value: the redraws below don't.
      const writes = box.valueWrites;
      box.oninput();
      run.arrive(pontoFacts({}));
      run.text();
      assert.equal(run.el('list').querySelectorAll('[' + attr + ']')[0], box, what + ': the same field');
      assert.equal(box.value, typed, what);
      assert.equal(box.valueWrites, writes, what + ': its value written by a redraw');
      assert.equal(run.focused(), box, what);
    }
    // A letter typed with the caret moved back: it stays where it was put,
    // which a write of the value would move to the end.
    box.value = typed.slice(0, 2) + 'X' + typed.slice(2);
    box.selectionStart = box.selectionEnd = 3;
    box.oninput();
    run.arrive(pontoFacts({}));
    run.text();
    assert.equal(box.selectionStart, 3, what + ': the caret');
  }
});

test("what a service, a draft, a harness or an SSH server says is text on 4a's screens", () => {
  const evil = { ...PONTO_LINEAR, name: H, about: H, terms: H, key_how: H };
  const shot = [];
  let run = pontoCard('#setup-ponto-add-linear', { catalog: [evil] });
  shot.push(run.text());
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make');
  shot.push(run.text());
  run = pontoCard('#setup-ponto-add-linear', { catalog: [evil] }, { crypto: true });
  const b = toPontoPaste(run);
  shot.push(run.text());
  typeKey(run, LINEAR_KEY);
  submitKey(run);
  run.arrive(pontoKept(b.update.handoff, 'linear', H));
  shot.push(run.text());
  run = pontoCard('#setup-ssh-row-home', { connections: [sshConn({ name: H, usable: false, why_not: H, authorized: H,
    servers: [{ name: H, address: H, port: 22, users: [H], host_keys: [{ fingerprint: H }] }] })] });
  shot.push(run.text());
  for (const t of shot) {
    assert.ok(t.includes('&lt;img src=x onerror=alert(1)&gt;'), t);
    assert.ok(!t.includes('<img') && !t.includes(' data-evil="1"'), t);
  }
});

// **A double tap sends once** (j2's review of #1889): SSH's Connect, tapped
// twice before the harness answers, then again after.
test("SSH's Connect tapped twice sends one ponto.ssh_link, and one more only after the harness answers", () => {
  const run = pontoCard('#setup-ssh-new');
  run.text();
  for (const [k, v] of [['sshname', 'Home'], ['sshserver', 'home'], ['sshaddr', 'home.example.com'], ['sshusers', 'yuki'],
    ['sshpaste', 'home.example.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl']]) {
    typeIn(run, 'data-' + k, v);
  }
  const link = () => run.el('list').querySelectorAll('[data-ssh-link]')[0];
  assert.equal(link().disabled, false, run.text());
  press(run, '[data-ssh-link]');
  press(run, '[data-ssh-link]');
  const sent = sentOf(run, 'ponto.ssh_link');
  assert.equal(sent.length, 1);
  assert.equal(link().disabled, true, 'off while it connects');
  run.arrive({ ...HEX.ponto_result, request: sent[0].request, ok: false, said: 'Not connected: try again.' });
  press(run, '[data-ssh-link]');
  assert.equal(sentOf(run, 'ponto.ssh_link').length, 2);
});

// **A key typed for one is never another's** (j2's review of #1893): from
// one connection's Replace the key straight to another's, and from one
// drafted job's key page to another's, a field of its own, empty, and
// Connect off -- even once the next one's box is ready.
test("a key typed on one connection's key page isn't in another's, and Connect stays off there", () => {
  const run = pontoCard('#setup-ponto-key-github', { connections: [githubConn(), pontoConn()] }, { crypto: true });
  run.text();
  run.arrive(bundleUpdate(requests(run).at(-1).nonce, 'ponto').update);
  const github = typeKey(run, LINEAR_KEY);
  run.text();
  assert.equal(run.el('list').querySelectorAll('[data-setup-submit]')[0].disabled, false, "GitHub's, ready");
  go(run, 'setup-ponto-key-linear');
  const check = (what) => {
    run.text();
    const field = run.el('list').querySelectorAll('[data-setupkey]')[0];
    assert.ok(unescape(run.text()).includes('Paste a new key for Linear'), what + ': ' + run.text());
    assert.notEqual(field, github, what + ': a field of its own');
    assert.equal(field.value, '', what + ': empty');
    assert.equal(run.ev('SETUP_LIVE.keyState'), '', what);
    assert.equal(run.el('list').querySelectorAll('[data-setup-submit]')[0].disabled, true, what + ': Connect off');
  };
  check('at once');
  run.arrive(bundleUpdate(requests(run).at(-1).nonce, 'ponto').update);
  check("with Linear's box ready");
  submitKey(run);
  assert.equal(submits(run).length, 0, 'nothing sealed');
});

test("a key typed on one drafted job's key page isn't in another's", () => {
  const other = { ...PONTO_DRAFT, id: 'd-' + 'f'.repeat(16), name: 'Other' };
  const run = pontoCard('#setup-ponto-draftkey-' + PONTO_DRAFT.id, { ponto_drafts: [PONTO_DRAFT, other] });
  run.text();
  const first = typeKey(run, LINEAR_KEY);
  go(run, 'setup-ponto-draftkey-' + other.id);
  const field = run.el('list').querySelectorAll('[data-setupkey]')[0];
  assert.ok(unescape(run.text()).includes('Connect Other'), run.text());
  assert.notEqual(field, first, 'a field of its own');
  assert.equal(field.value, '');
  assert.equal(run.ev('SETUP_LIVE.keyState'), '');
  assert.equal(run.el('list').querySelectorAll('[data-setup-submit]')[0].disabled, true);
});

// **The drafted job's key page names what it connects** (j2's note on
// #1893): "Connect <service>", with no step bar -- not `flowHtml`'s own
// defaults, "Change the model" and the model flow's steps, as before v1.28.
test("a drafted job's key page is named for the service it connects, with no step bar", () => {
  const t = unescape(pontoCard('#setup-ponto-draftkey-' + PONTO_DRAFT.id, { ponto_drafts: [PONTO_DRAFT] }).text());
  assert.ok(t.includes('<div class="page flow"><button class="back" data-go="setup-ponto">‹ Connect a service</button>' +
    '<div class="flowname">Connect Acme</div><ol class="steps" aria-label="Steps"></ol><h2>Connect Acme</h2>'), t);
  assert.ok(!t.includes('Change the model') && !t.includes('<span class="sl">Provider</span>'), t);
});
