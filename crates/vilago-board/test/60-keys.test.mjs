// The tasks app's tests for the key card's flows, drawn by Preact (#1869
// PR 4b-2): `KeyFlowView` (48-connections.js) with `49-other-logins.js`'s
// steps -- a provider's key, Gmail, iCloud, Bluesky, your Ollama and a
// website login, its Change too. The code page is gone (#1992). The four rules for secrets, each kind of secret;
// identity, one of a kind straight after another; double taps; typing.
import test from 'node:test';
import assert from 'node:assert/strict';
import { unescape, go, press, payloads, HEX, setupCard, pontoCard, pontoConn, githubConn, LINEAR_KEY, toPontoPaste } from './harness.mjs';
import { requests, submits, bundleUpdate, opened, typeKey, submitKey, toPaste, OR_KEY } from './harness.mjs';
import { GMAIL_PW, toGmailPaste, typeGmail, ICLOUD_PW, toIcloudPaste, BLUESKY_PW, toBlueskyPaste } from './harness.mjs';
import { SITE_URL, SITE_PW, toSitePassword, sitesTab, LOGIN_OK, LOGIN_REFUSED } from './harness.mjs';

const H = '<img src=x onerror=alert(1)>" data-evil="1';
const held = (run) => run.ev('VIEWS.has(document.getElementById("list"))');
// Pebble's page, the last Setup screen drawn as a string until #1869 step 8.
const RING = '<div class="flowname">Pebble Index</div>';
const all = (run, sel) => { run.text(); return run.el('list').querySelectorAll(sel); };
const submitOf = (run) => all(run, '[data-setup-submit]')[0];
// **Whether a button is off**: as Preact or a string page's wiring last set
// it, or else as a string page's markup drew it (the fake's parsed tag reads
// no bare attribute), so the guards here run on main's page too.
const off = (run, hook = 'data-setup-submit') => {
  const b = all(run, '[' + hook + ']')[0];
  assert.ok(b, 'no ' + hook + ': ' + run.text());
  if (typeof b.disabled === 'boolean') return b.disabled;
  return new RegExp('<button[^>]*' + hook + '="1"[^>]*\\sdisabled[\\s>]').test(run.el('list').innerHTML);
};
const actOf = (run) => unescape((/data-setup-submit="1"[^>]*>([^<]*)</.exec(run.text()) || [])[1] || '');
// **A redraw from outside**: an update the flow entry takes, for nothing on
// this page.
const redraw = (run) => { run.arrive({ v: 1, kind: 'claude.fetching', request: 'f0f0f0f0f0f0f0f0' }); run.text(); };
// The paste's hint: as the wiring wrote it on a string page, or as the view
// drew it.
const hint = (run) => {
  const box = run.el('setup-count');
  if (box && box.textContent) return box.textContent;
  const m = /<p class="hint" id="setup-count">([^<]*)<\/p>/.exec(run.text());
  return m ? unescape(m[1]) : null;
};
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
const CHANGE_ID = '0123456789abcdef';
const changeCard = (opts) => sitesTab([{ ...LOGIN_REFUSED, id: CHANGE_ID }], '#setup-site-' + CHANGE_ID + '-password', opts);

// **Each kind of secret the key card's flows seal**: how to reach its field,
// how to type it (the goldens' inputs), what it seals to, something its
// checks refuse, and its button's words.
const KINDS = [
  { name: "OpenRouter's key", card: (o) => setupCard('#setup-openrouter', o), flow: 'openrouter', to: toPaste,
    type: (run, v) => typeKey(run, v), secret: OR_KEY, golden: { secret_type: 'provider-key', provider: 'openrouter', secret: OR_KEY },
    bad: OR_KEY.slice(0, 20), badHint: 'Looks incomplete: keep copying', act: 'Add this key' },
  { name: "Gmail's app password", card: (o) => setupCard('#setup-gmail', o), flow: 'gmail', to: toGmailPaste,
    type: (run, v) => typeGmail(run, ' yuki@gmail.com ', v).k, secret: GMAIL_PW, golden: HEX.gmail_plaintext,
    bad: 'abcd', badHint: 'Looks incomplete: keep copying', act: 'Set it up' },
  { name: "iCloud's app-specific password", card: (o) => setupCard('#setup-icloud', o), flow: 'icloud', to: toIcloudPaste,
    type: (run, v) => typeGmail(run, ' JExample@Mac.com ', v).k, secret: ICLOUD_PW, golden: HEX.icloud_plaintext,
    bad: 'ABCD', badHint: 'Looks incomplete: keep copying', act: 'Link it' },
  { name: "Bluesky's app password", card: (o) => setupCard('#setup-bluesky', o), flow: 'bluesky', to: (run) => toBlueskyPaste(run),
    type: (run, v) => typeKey(run, v), secret: BLUESKY_PW, golden: HEX.bluesky_plaintext,
    bad: 'ABCD-ef', badHint: 'Looks incomplete: keep copying', act: 'Connect' },
  { name: "a website login's password", card: (o) => setupCard('#setup-site', o), flow: 'site',
    to: (run) => toSitePassword(run, ' ' + SITE_URL + ' ', ' yuki@example.com '), type: (run, v) => typeKey(run, v),
    secret: SITE_PW, golden: HEX.site_plaintext, bad: '',
    badHint: "Sealed on this phone before it leaves. After you send it, it isn't shown again.", act: 'Keep it' },
  { name: "a login's Change", card: changeCard, flow: 'site',
    to: (run) => { const u = all(run, '[data-setupchangeuser]')[0]; u.value = 'yuki@example.com'; u.oninput(); },
    type: (run, v) => typeKey(run, v), secret: 'a-new-password', golden: HEX.site_password_plaintext, bad: '',
    badHint: "Sealed on this phone before it leaves. After you send it, it isn't shown again.", act: 'Keep it' },
];
// OpenAI's key: another company's key is refused by name.
const OPENAI = { name: "OpenAI's key", card: (o) => setupCard('#setup-openai', o), flow: 'openai', to: toPaste,
  type: (run, v) => typeKey(run, v) };
// To a kind's field, with its box there or not.
function toField(k, { box = true, opts } = {}) {
  const run = k.card(opts);
  run.text();
  k.to(run);
  const b = bundleUpdate(requests(run).at(-1).nonce, k.flow);
  if (box) run.arrive(b.update);
  return { run, b };
}

// ---- Drawn by Preact, and the swap ----

const SCREENS = [
  ["a provider's About", () => setupCard('#setup-openrouter'), 'Billing'],
  ["a provider's Make a key", () => { const r = setupCard('#setup-openrouter'); press(r, '[data-setupstep]', (b) => b.dataset.setupstep === 'make'); return r; },
    "Open OpenRouter's keys page"],
  ["a provider's paste", () => toField(KINDS[0]).run, 'Paste your OpenRouter key'],
  ['Waiting for you', () => { const r = setupCard('#setup-openrouter'); toPaste(r); press(r, '[data-setupstep]', (b) => b.dataset.setupstep === 'away'); return r; },
    'Waiting for you'],
  ["Gmail's Mail size", () => { const r = setupCard('#setup-gmail'); press(r, '[data-setupstep]', (b) => b.dataset.setupstep === 'limit'); return r; },
    'keep your mail sync small'],
  ["Gmail's paste", () => toField(KINDS[1]).run, 'Your Gmail address'],
  ["iCloud's paste", () => toField(KINDS[2]).run, 'Your iCloud Mail address'],
  ["Bluesky's handle", () => { const r = setupCard('#setup-bluesky'); press(r, '[data-setupstep]', (b) => b.dataset.setupstep === 'handle'); return r; },
    'Your Bluesky handle'],
  ["Bluesky's paste", () => toField(KINDS[3]).run, 'Paste your app password'],
  ["your Ollama's address", () => { const r = setupCard('#setup-ollama'); press(r, '[data-setupstep]', (b) => b.dataset.setupstep === 'where'); return r; },
    'Where is your Ollama?'],
  ["a website login's site", () => { const r = setupCard('#setup-site'); press(r, '[data-setupstep]', (b) => b.dataset.setupstep === 'site'); return r; },
    'Which site, and who are you there?'],
  ["a website login's password", () => toField(KINDS[4]).run, 'Your password for power.example.com'],
  ["a login's Change", () => changeCard(), 'Change your login for library.example.org'],
  ['Adding', () => { const { run } = toField(KINDS[0]); typeKey(run, OR_KEY); submitKey(run); return run; }, 'Trying the key with OpenRouter'],
  ['an ending', () => {
    const { run, b } = toField(KINDS[0]);
    typeKey(run, OR_KEY);
    submitKey(run);
    run.arrive({ v: 1, kind: 'handoff.result', handoff: b.update.handoff, opened: true, provider: { ok: true } });
    return run;
  }, 'OpenRouter is added'],
];

test("the key card's flows and the code page are drawn by Preact, with no innerHTML write", () => {
  for (const [what, make, says] of SCREENS) {
    const run = make();
    const t = unescape(run.text());
    assert.ok(t.includes(says), what + ': ' + t);
    assert.equal(run.el('list').writes, 0, what + ' was written as markup');
    assert.equal(held(run), true, what + ': Preact holds the box');
  }
});

test("each of 4b-2's screens swaps both ways: with Setup's front page, and with the ring's page", () => {
  for (const [what, make, says] of SCREENS) {
    const run = make();
    const back = run.location.hash.slice(1);
    let t = go(run, 'setup');
    assert.ok(t.includes('AI providers') && !unescape(t).includes(says), what + ': ' + t);
    t = unescape(go(run, back));
    assert.ok(!t.includes('AI providers'), what + ': ' + t);
    t = go(run, 'setup-pebble');
    assert.ok(t.includes(RING) && !unescape(t).includes(says), what + ': ' + t);
    assert.equal(held(run), true, what + ': Preact holds it');
    t = unescape(go(run, back));
    assert.ok(!t.includes('Pebble Index') && held(run), what + ': ' + t);
  }
});

// ---- The four rules ----

// **Rule 1: a secret lives only in its field**: uncontrolled, the same
// field across redraws, in no markup, vnode, send, storage or page state,
// and emptied once sealed.
test('each secret typed, with the page drawn again and again, is only in its field', () => {
  for (const k of KINDS) {
    const storage = new Map();
    const { run } = toField(k, { opts: { storage } });
    const field = k.type(run, k.secret);
    const forms = [k.secret, k.secret.replace(/[\s-]/g, '')];
    const looked = (when) => {
      const strings = vnodeStrings(run);
      assert.ok(strings.length > 10, k.name + ': the vnode walk sees the page: ' + strings.length);
      const state = run.ev('JSON.stringify([SETUPF, SETUP_LIVE.keyState, SETUP_LIVE.addr, SETUP_LIVE.shown])');
      for (const s of forms) {
        assert.ok(!strings.some((x) => x.includes(s)), k.name + ', ' + when + ': in a vnode');
        assert.ok(!run.text().includes(s), k.name + ', ' + when + ': in the markup');
        assert.ok(!JSON.stringify(payloads(run.sent)).includes(s), k.name + ', ' + when + ': sent');
        for (const [key, v] of storage) assert.ok(!v.includes(s), k.name + ', ' + when + ': kept as ' + key);
        assert.ok(!state.includes(s), k.name + ', ' + when + ': in the page state ' + state);
      }
    };
    for (let i = 0; i < 4; i++) {
      redraw(run);
      assert.equal(all(run, '[data-setupkey]')[0], field, k.name + ': the same field');
      assert.equal(field.value, k.secret, k.name);
      assert.equal(field.valueWrites, 1, k.name + ': its value written by a redraw');
    }
    assert.ok(!('value' in field.attrs), k.name + ': drawn with a value');
    looked('typed');
    submitKey(run);
    assert.equal(field.value, '', k.name + ': emptied once sealed');
    looked('sealed');
  }
});

// **Rule 2: the sealing doesn't move** (`20-keycard.js` is untouched): typed
// in two goes with the page drawn between, each opens to the harness's
// golden plaintext, once.
test('each secret, typed in two goes with the page drawn between, is sealed as the harness reads it, once', () => {
  for (const k of KINDS) {
    const { run, b } = toField(k);
    k.type(run, k.secret.slice(0, 4));
    redraw(run);
    const button = submitOf(run);
    k.type(run, k.secret);
    redraw(run);
    submitKey(run);
    // A second tap has nothing to land on, and the old button's handler
    // finds the field empty.
    assert.equal(all(run, '[data-setup-submit]').length, 0, k.name + ': ' + run.text());
    button.onclick();
    assert.equal(submits(run).length, 1, k.name + ': one tap, one seal');
    assert.deepEqual(opened(submits(run)[0], b.secret), k.golden, k.name);
  }
});

// **Rule 3: each button is drawn from the box and the field's check**,
// under main's conditions, and stays so across redraws; the hint says what
// main's wiring said.
test("each Add is off until its box is ready and what's typed passes main's checks, and stays so across redraws", () => {
  for (const k of KINDS) {
    const { run, b } = toField(k, { box: false });
    k.type(run, k.secret);
    assert.equal(off(run), true, k.name + ': no box yet');
    assert.equal(hint(run), 'Getting ready…', k.name);
    run.arrive(b.update);
    assert.equal(off(run), false, k.name + ': the box, and a ' + k.name);
    assert.equal(actOf(run), k.act);
    redraw(run);
    assert.equal(off(run), false, k.name + ': across a redraw');
    k.type(run, k.bad);
    assert.equal(off(run), true, k.name + ': ' + JSON.stringify(k.bad));
    assert.equal(hint(run), k.badHint, k.name);
    redraw(run);
    assert.equal(off(run), true, k.name + ': across a redraw');
  }
});

// **The hints are main's**: for each kind, what the field holds gives the
// words main's wiring wrote (50-folds.js at 9bcd0c70, lines 184-270). Run on
// main's page too, as a guard.
test("the paste's hint says what main's said, for each kind and what's typed", () => {
  const cases = [
    [KINDS[0], [['', 'It starts with sk-or-'], ['abc', "That doesn't start with sk-or-"],
      [OR_KEY.slice(0, 20), 'Looks incomplete: keep copying'], [OR_KEY, 'Looks complete']]],
    [OPENAI, [[OR_KEY, "That's a key for another company, not OpenAI"]]],
    [KINDS[1], [['', 'Now the 16 letters. Spaces are fine'], ['abcd efgh', 'Looks incomplete: keep copying'],
      ['abcd efgh ijkl mnop qrst', "That isn't 16 letters"], [GMAIL_PW, 'Looks complete']]],
    [KINDS[2], [['', 'Now the 16 letters. Dashes and spaces are fine'], ['ABCD', 'Looks incomplete: keep copying'],
      [ICLOUD_PW, 'Looks complete']]],
    [KINDS[3], [['', 'Four groups of four, with hyphens'], ['ABCD-ef', 'Looks incomplete: keep copying'], [BLUESKY_PW, 'Looks complete']]],
  ];
  for (const [k, inputs] of cases) {
    const { run } = toField(k);
    for (const [typed, says] of inputs) {
      k.type(run, typed);
      assert.equal(hint(run), says, k.name + ': ' + JSON.stringify(typed));
    }
  }
  // Gmail's and iCloud's address first.
  for (const [hash, to, acct, says] of [
    ['#setup-gmail', toGmailPaste, 'yuki', 'Your Gmail address, then the 16 letters'],
    ['#setup-icloud', toIcloudPaste, 'yuki@gmail.com', 'Only @icloud.com, @me.com and @mac.com addresses'],
    ['#setup-icloud', toIcloudPaste, 'yuki', 'Your iCloud address, then the 16 letters'],
  ]) {
    const run = setupCard(hash);
    to(run);
    run.arrive(bundleUpdate(requests(run).at(-1).nonce, hash.slice(7)).update);
    typeGmail(run, acct, '');
    assert.equal(hint(run), says, hash + ' ' + acct);
  }
});

// **No wiring writes into what Preact draws**: not `disabled`, not text,
// not a field's type; a secret's field is only ever emptied, once sealed.
// The functions that wire the flows, or move their drafts and steps, read
// from the page itself (j2's follow-ups on #1905).
const WIRING = ['wireKeyFlow', 'wirePonto', 'wireClaude', 'wireCodex', 'wireSetup', 'sendSealed', 'setupStep',
  'openSetup', 'wireFolds', 'wirePontoList',
  // The Agents tab's, an agent's page's and its icon page's (#1869 PR 5a).
  'wireAgents', 'wirePeople', 'wireVisitors', 'wireIconOpen', 'wireIconPage', 'saveIcon', 'choosePicture',
  // New agent's, and an agent's model flow, effort and soul (#1869 PR 5b).
  'wireNewAgent', 'wireEditors', 'keepPick', 'openPick', 'askModelsNow', 'ensureModels',
  // The Jobs tab's: its lists and sheet, its editor, and the repeat rule (#1869 PR 6a).
  'wireJobs', 'wireSchedEdit', 'wireRepeat',
  // Screen A's and the Confirm screen's (#1869 PR 6b).
  'wireApproval',
  // The Ideas tab's (#1869 PR 7a).
  'wireIdeas',
  // A row's page (#1869 PR 7c).
  'wirePage',
  // New task's, its pickers', a page's picker's and a field's (#1869 PR 7d).
  'wireNew', 'wirePickers', 'wirePop', 'wireDayTime', 'drawField'];
// Writing into a node: its state as a property (disabled, checked, text,
// markup, type, placeholder, class, hidden), an attribute, or its classes.
const NODE_WRITES = /\.(disabled|checked|textContent|innerHTML|outerHTML|type|placeholder|className|hidden)\s*=(?!=)|\.(setAttribute|removeAttribute|toggleAttribute)\(|\bclassList\b/;
test("the flows' wiring writes nothing into the page, and empties a secret's field only", () => {
  const run = setupCard('#setup');
  for (const fn of WIRING) {
    const src = run.ev(fn + '.toString()');
    assert.ok(src.length > 40, fn + ' read as ' + src);
    // Statement by statement: what's between semicolons and braces.
    for (const st of src.split(/[;{}]/).map((x) => x.trim()).filter(Boolean)) {
      assert.ok(!NODE_WRITES.test(st), fn + ' writes into the page: ' + st);
      // A field's value only ever emptied, once sealed.
      if (/\.value\s*=(?!=)/.test(st)) assert.match(st, /^\w+\.value\s*=\s*""$/, fn + ' writes a value: ' + st);
      // `Object.assign` only on the draft or the page's own state: a
      // picker's is its copy, `s`.
      for (const m of st.matchAll(/Object\.assign\(\s*([\w.]+)/g)) {
        assert.ok(['SETUPF', 'f', 'SETUP_LIVE', 's'].includes(m[1]), fn + ' assigns into ' + m[1] + ': ' + st);
      }
    }
  }
  // The scan finds what it looks for: a write of each kind, in a function
  // of the page's own shape, is caught.
  for (const bad of ['b.disabled = true', 'n.setAttribute("type", "text")', 'n.classList.add("x")', 'n.hidden = false',
    'n.className = "x"', 'n.placeholder = "x"', 'n.checked = true', 'n.removeAttribute("disabled")']) {
    assert.ok(NODE_WRITES.test(bad), bad);
  }
  assert.doesNotMatch('key.value = "x"', /^\w+\.value\s*=\s*""$/);
});

// ---- A field's state is its step's (j2's follow-ups on #1905) ----

// **Show doesn't outlive the step**: shown, then away and back, the paste's
// field is a new one -- a password field, empty, its button "show", and Add
// off, with the box ready. Each kind with a show, and a service's key.
test('a key field shown, then a step away and back, is a password field again, empty, with Add off', () => {
  const away = (run) => press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'away');
  const back = (run) => press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste');
  for (const [what, make, type, leave] of [
    ["OpenRouter's key", () => toField(KINDS[0]).run, (run) => typeKey(run, OR_KEY), (run) => { away(run); back(run); }],
    ["Gmail's app password", () => toField(KINDS[1]).run, (run) => typeGmail(run, 'yuki@gmail.com', GMAIL_PW).k, (run) => { away(run); back(run); }],
    ["Bluesky's app password", () => toField(KINDS[3]).run, (run) => typeKey(run, BLUESKY_PW), (run) => { away(run); back(run); }],
    ["a website login's password", () => toField(KINDS[4]).run, (run) => typeKey(run, SITE_PW),
      (run) => { press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'site'); press(run, '[data-setup-site-next]'); }],
    ["a service's key", () => { const r = pontoCard('#setup-ponto-add-linear', {}, { crypto: true }); toPontoPaste(r); return r; },
      (run) => typeKey(run, LINEAR_KEY), (run) => { press(run, '[data-ponto-keys]', (b) => b.dataset.pontoKeys === 'away'); back(run); }],
  ]) {
    const run = make();
    const first = type(run);
    all(run, '[data-setup-show]')[0].onclick();
    assert.equal(first.attrs.type, 'text', what + ': shown');
    leave(run);
    const field = all(run, '[data-setupkey]')[0];
    assert.notEqual(field, first, what + ': a field of its own');
    assert.equal(field.attrs.type, 'password', what + ': a password field again');
    assert.equal(all(run, '[data-setup-show]')[0].textContent, 'show', what);
    assert.equal(field.value, '', what);
    assert.equal(run.ev('SETUP_LIVE.keyState'), '', what);
    assert.equal(submitOf(run).disabled, true, what + ': its button off');
  }
});

// **A send that didn't land** comes back to the paste: a new field, hidden,
// empty and off, saying the send failed.
test("a send that didn't land comes back to a hidden, empty field, with Add off", () => {
  const { run } = toField(KINDS[0], { opts: { echo: false } });
  typeKey(run, OR_KEY);
  all(run, '[data-setup-show]')[0].onclick();
  submitKey(run);
  assert.ok(unescape(run.text()).includes('Trying the key with OpenRouter'), run.text());
  for (const t of run.timers.filter((x) => x.ms === 10000)) t.f();
  const t = unescape(run.text());
  assert.ok(t.includes('Paste your OpenRouter key') && t.includes("Couldn't send just now"), t);
  const field = all(run, '[data-setupkey]')[0];
  assert.equal(field.attrs.type, 'password');
  assert.equal(field.value, '');
  assert.equal(submitOf(run).disabled, true);
});

// **What a send said is the flow's**: "Couldn't send just now" and "That's
// too long to send" go with it, and aren't said on another's page.
test("a send that failed, or was too long, isn't said on another flow's page", () => {
  const { run } = toField(KINDS[0], { opts: { echo: false } });
  typeKey(run, OR_KEY);
  submitKey(run);
  for (const t of run.timers.filter((x) => x.ms === 10000)) t.f();
  assert.ok(unescape(run.text()).includes("Couldn't send just now"), run.text());
  run.ev(`(() => { SETUPF = { flow: "openai", step: "paste", nonce: newRequestId(), row: null, handoff: null, done: false,
    login: null }; keepSetup(); location.hash = "#setup-openai"; render(); })()`);
  let t = unescape(run.text());
  assert.ok(t.includes('Paste your OpenAI key') && !t.includes("Couldn't send just now"), t);
  // Too long, on a login's add, then straight to another login's Change.
  const site = sitesTab([LOGIN_REFUSED], '#setup-site');
  toSitePassword(site, ' ' + SITE_URL + ' ', ' yuki@example.com ');
  site.arrive(bundleUpdate(requests(site).at(-1).nonce, 'site').update);
  typeKey(site, 'x'.repeat(3000));
  submitKey(site);
  assert.ok(unescape(site.text()).includes('too long to send'), site.text());
  t = unescape(go(site, 'setup-site-' + LOGIN_REFUSED.id + '-password'));
  assert.ok(t.includes('Change your login for library.example.org') && !t.includes('too long to send'), t);
});

// **Rule 4: a key's page is the provider's own**, as main has it, and what
// the harness says is text.
test("Open opens only the provider's own page, and what the harness says is text", () => {
  for (const [hash, flow, to] of [['#setup-openrouter', 'openrouter', 'make'], ['#setup-openai', 'openai', 'make'],
    ['#setup-gmail', 'gmail', 'make'], ['#setup-icloud', 'icloud', 'make'], ['#setup-bluesky', 'bluesky', null]]) {
    const run = setupCard(hash);
    run.text();
    if (to) press(run, '[data-setupstep]', (b) => b.dataset.setupstep === (flow === 'gmail' ? 'limit' : to));
    if (flow === 'gmail') press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make');
    if (flow === 'bluesky') {
      press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'handle');
      const h = all(run, '[data-setuphandle]')[0];
      h.value = 'yuki.bsky.social';
      h.oninput();
      press(run, '[data-setup-handle-next]');
    }
    press(run, '[data-setup-keys]');
    const own = run.ev('KeyCard.provider(' + JSON.stringify(flow) + ').keysUrl');
    assert.ok(own.startsWith('https://'), own);
    assert.deepEqual(run.opened, [own], flow);
  }
  // What the harness says, on the endings and your Ollama's steps.
  for (const provider of [{ ok: false, reason: H }, { ok: true, account: H }, { ok: true, note: H }]) {
    for (const k of [KINDS[0], KINDS[2], KINDS[3], KINDS[4]]) {
      const { run, b } = toField(k);
      k.type(run, k.secret);
      submitKey(run);
      run.arrive({ v: 1, kind: 'handoff.result', handoff: b.update.handoff, opened: true, provider: { ...provider, site: H } });
      const t = run.text();
      assert.ok(!t.includes('<img') && !t.includes(' data-evil="1"'), k.name + ': ' + t);
    }
  }
  const run = setupCard('#setup-ollama');
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'where');
  const { update } = bundleUpdate(requests(run).at(-1).nonce, 'ollama');
  run.arrive(update);
  run.arrive({ v: 1, kind: 'keycard.models', handoff: update.handoff, address: H, error: H, models: [] });
  let t = run.text();
  assert.ok(t.includes('&lt;img src=x') && !t.includes('<img'), t);
  run.arrive({ v: 1, kind: 'keycard.models', handoff: update.handoff, address: H, models: [] });
  t = run.text();
  assert.ok(t.includes('Your Ollama at &lt;img src=x') && !t.includes('<img'), t);
});

// ---- Identity: one of a kind straight after another ----

// **A key typed for one provider is never another's** (4a's lesson): the
// next provider's draft, on the same step, gets a field of its own, empty,
// and Add off, at once and with its own box ready; a tap seals nothing.
test("a key typed on one provider's key page isn't in another's, and Add stays off there", () => {
  const { run } = toField(KINDS[0]);
  const first = typeKey(run, OR_KEY);
  assert.equal(submitOf(run).disabled, false, "OpenRouter's, ready");
  // Straight to OpenAI's paste, as a draft kept from another visit would
  // come back.
  run.ev(`(() => { SETUPF = { flow: "openai", step: "paste", nonce: newRequestId(), row: null, handoff: null, done: false,
    login: null }; keepSetup(); location.hash = "#setup-openai"; render(); })()`);
  const check = (what) => {
    const t = unescape(run.text());
    assert.ok(t.includes('Paste your OpenAI key'), what + ': ' + t);
    const field = all(run, '[data-setupkey]')[0];
    assert.notEqual(field, first, what + ': a field of its own');
    assert.equal(field.value, '', what);
    assert.equal(run.ev('SETUP_LIVE.keyState'), '', what);
    assert.equal(submitOf(run).disabled, true, what + ': Add off');
  };
  check('at once');
  run.arrive(bundleUpdate(requests(run).at(-1).nonce, 'openai').update);
  check('with its box ready');
  submitKey(run);
  assert.equal(submits(run).length, 0, 'nothing sealed');
  // And by the page's own way there: OpenAI's About, then its paste.
  const again = toField(KINDS[0]).run;
  typeKey(again, OR_KEY);
  go(again, 'setup-openai');
  toPaste(again);
  again.arrive(bundleUpdate(requests(again).at(-1).nonce, 'openai').update);
  assert.equal(all(again, '[data-setupkey]')[0].value, '');
  assert.equal(submitOf(again).disabled, true);
});

test("a password typed for one login isn't in another login's Change, and Keep it stays off there", () => {
  const run = sitesTab([LOGIN_OK, LOGIN_REFUSED], '#setup-site-' + LOGIN_OK.id + '-password');
  run.text();
  run.arrive(bundleUpdate(requests(run).at(-1).nonce, 'site').update);
  const first = typeKey(run, SITE_PW);
  assert.equal(submitOf(run).disabled, false, "the first login's, ready");
  go(run, 'setup-site-' + LOGIN_REFUSED.id + '-password');
  const check = (what) => {
    const t = unescape(run.text());
    assert.ok(t.includes('Change your login for library.example.org'), what + ': ' + t);
    const field = all(run, '[data-setupkey]')[0];
    assert.notEqual(field, first, what + ': a field of its own');
    assert.equal(field.value, '', what);
    assert.equal(run.ev('SETUP_LIVE.keyState'), '', what);
    assert.equal(submitOf(run).disabled, true, what + ': Keep it off');
  };
  check('at once');
  run.arrive(bundleUpdate(requests(run).at(-1).nonce, 'site').update);
  check('with its box ready');
  submitKey(run);
  assert.equal(submits(run).length, 0, 'nothing sealed');
});

test("a Gmail address and password typed aren't in iCloud's fields, opened straight after", () => {
  const { run } = toField(KINDS[1]);
  const { a, k } = typeGmail(run, 'yuki@gmail.com', GMAIL_PW);
  run.ev(`(() => { SETUPF = { flow: "icloud", step: "paste", nonce: newRequestId(), row: null, handoff: null, done: false,
    login: null }; keepSetup(); location.hash = "#setup-icloud"; render(); })()`);
  run.arrive(bundleUpdate(requests(run).at(-1).nonce, 'icloud').update);
  assert.ok(unescape(run.text()).includes('Your iCloud Mail address'), run.text());
  const [a2] = all(run, '[data-setupacct]');
  const [k2] = all(run, '[data-setupkey]');
  assert.ok(a2 !== a && k2 !== k, 'fields of their own');
  assert.equal(a2.value + k2.value, '');
  assert.equal(submitOf(run).disabled, true);
});

// ---- Double taps, and your Ollama ----

test("your Ollama's Find its models and Check and add, tapped twice, each send once", () => {
  const run = setupCard('#setup-ollama');
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'where');
  const { update, secret } = bundleUpdate(requests(run).at(-1).nonce, 'ollama');
  run.arrive(update);
  const addr = all(run, '[data-setupaddr]')[0];
  const find = () => all(run, '[data-setup-list]')[0];
  assert.equal(off(run, 'data-setup-list'), true, 'no address yet');
  addr.value = 'http://localhost:11434';
  addr.oninput();
  const button = find();
  assert.equal(off(run, 'data-setup-list'), false);
  button.onclick();
  assert.equal(all(run, '[data-setup-list]').length, 0, 'Find its models is gone: ' + run.text());
  assert.equal(payloads(run.sent).filter((p) => p.kind === 'keycard.list_models').length, 1);
  run.arrive({ v: 1, kind: 'keycard.models', handoff: update.handoff, address: 'http://localhost:11434', models: ['qwen3:4b'] });
  const check = all(run, '[data-setup-check]')[0];
  check.onclick();
  assert.equal(all(run, '[data-setup-check]').length, 0, run.text());
  check.onclick();
  assert.equal(submits(run).length, 1);
  assert.deepEqual(opened(submits(run)[0], secret), { secret_type: 'provider-address', provider: 'ollama',
    secret: 'http://localhost:11434', model: 'qwen3:4b' });
});

// ---- What isn't a secret, typed ----

// **Kept with the draft, and drawn from it**: the same field each letter,
// its value never written by a redraw, its caret where it was put; Next on
// once it's whole.
test("a field that isn't secret keeps every letter and its caret as it's typed, and Next is drawn from it", () => {
  for (const [what, make, attr, word, next] of [
    ["Bluesky's handle", () => { const r = setupCard('#setup-bluesky'); press(r, '[data-setupstep]', (b) => b.dataset.setupstep === 'handle'); return r; },
      'data-setuphandle', 'yuki.bsky.social', 'data-setup-handle-next'],
    ["a login's address", () => { const r = setupCard('#setup-site'); press(r, '[data-setupstep]', (b) => b.dataset.setupstep === 'site');
      const u = all(r, '[data-setupuser]')[0]; u.value = 'yuki'; u.oninput(); return r; }, 'data-setupurl', SITE_URL, 'data-setup-site-next'],
    ["a login's username", () => { const r = setupCard('#setup-site'); press(r, '[data-setupstep]', (b) => b.dataset.setupstep === 'site');
      const u = all(r, '[data-setupurl]')[0]; u.value = SITE_URL; u.oninput(); return r; }, 'data-setupuser', 'yuki', 'data-setup-site-next'],
    ["your Ollama's address", () => { const r = setupCard('#setup-ollama'); press(r, '[data-setupstep]', (b) => b.dataset.setupstep === 'where');
      r.arrive(bundleUpdate(requests(r).at(-1).nonce, 'ollama').update); return r; }, 'data-setupaddr', 'http://nas:11434', 'data-setup-list'],
    ["a Change's username", () => changeCard(), 'data-setupchangeuser', 'yuki2', null],
  ]) {
    const run = make();
    const box = all(run, '[' + attr + ']')[0];
    box.value = '';
    box.oninput();
    if (next) assert.equal(off(run, next), true, what + ': Next, empty');
    box.focus();
    let typed = '';
    for (const ch of word) {
      typed += ch;
      box.value = typed;
      box.selectionStart = box.selectionEnd = typed.length;
      const writes = box.valueWrites;
      box.oninput();
      redraw(run);
      assert.equal(all(run, '[' + attr + ']')[0], box, what + ': the same field');
      assert.equal(box.value, typed, what);
      assert.equal(box.valueWrites, writes, what + ': its value written by a redraw');
      assert.equal(run.focused(), box, what);
    }
    if (next) assert.equal(off(run, next), false, what + ': Next, once whole');
    box.value = typed.slice(0, 2) + 'X' + typed.slice(2);
    box.selectionStart = box.selectionEnd = 3;
    box.oninput();
    redraw(run);
    assert.equal(box.selectionStart, 3, what + ': the caret');
  }
});

// ---- Show ----

// **Show is the page's word**, drawn on the field and the button, kept
// across a redraw, and forgotten with the flow: a new one's field starts
// hidden. A service's key page's too (4a's show wrote into the field).
test('show is drawn from the page, kept across a redraw, and a new flow starts hidden', () => {
  const { run } = toField(KINDS[0]);
  const field = typeKey(run, OR_KEY);
  const show = () => all(run, '[data-setup-show]')[0];
  assert.equal(field.attrs.type, 'password');
  show().onclick();
  redraw(run);
  assert.equal(all(run, '[data-setupkey]')[0], field, 'the same field');
  assert.equal(field.attrs.type || field.type, 'text');
  assert.equal(show().textContent, 'hide');
  assert.equal(field.value, OR_KEY);
  run.ev(`(() => { SETUPF = { flow: "openai", step: "paste", nonce: newRequestId(), row: null, handoff: null, done: false,
    login: null }; keepSetup(); location.hash = "#setup-openai"; render(); })()`);
  const next = all(run, '[data-setupkey]')[0];
  assert.equal(next.attrs.type, 'password', "OpenAI's starts hidden");
  assert.equal(show().textContent, 'show');
  // A service's key page.
  const p = pontoCard('#setup-ponto-key-github', { connections: [githubConn(), pontoConn()] }, { crypto: true });
  p.text();
  const key = typeKey(p, LINEAR_KEY);
  all(p, '[data-setup-show]')[0].onclick();
  p.text();
  assert.equal(key.attrs.type, 'text');
  assert.equal(all(p, '[data-setup-show]')[0].textContent, 'hide');
});
