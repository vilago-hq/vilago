// The tasks app's tests for screen A and the Confirm screen, drawn by Preact
// (#1869 PR 6b): `52-approvals.js`'s `ApprovalView`, keyed by what each is
// about (`approvalSubject`), and what comes after an answer. Each answer
// tapped twice; hostile and non-string facts; the cards new since step 6's
// brief: Always allow (#1955), a key stored in a service (#1956) and a change
// too big to show (#1977).
import test from 'node:test';
import assert from 'node:assert/strict';
import { AEX, unescape, go, payloads, approveCard, decided } from './harness.mjs';

const held = (run) => run.ev('VIEWS.has(document.getElementById("list"))');
const all = (run, sel) => { run.text(); return run.el('list').querySelectorAll(sel); };
const one = (run, sel, pick = () => true) => all(run, sel).find(pick);
const answer = (run, k) => one(run, '[data-approve]', (b) => b.dataset.approve === k);
const tap = (run, k) => {
  const b = answer(run, k);
  assert.ok(b, 'no ' + k + ' in ' + run.text());
  b.onclick();
  return run.text();
};

// **Made-up requests**: an install (the doc's), another, and two new
// since the brief, in the harness's words (`vilago-core` `actions.rs`).
const ASKED = AEX.row.approval.asked;
const req = (id, ref, asked) => ({ ...AEX.row, id, title: 'request ' + id, approval: { ref, decide: true, asked: { ...ASKED, ...asked } } });
const INSTALL = AEX.row;
const FD = req('t6', 'installs:14', { body: 'j1 asks to install fd: aqua:sharkdp/fd.' });
// **A key stored in a service** (#1956): the store, the service, the key's
// names and where it goes; "Store it", and no switch.
const STORE_BODY = 'Du - j2 asks to store your cloudflare key in fly (my-app) as CF_TOKEN, CLOUDFLARE_API_TOKEN.\n' +
  'Your cloudflare key goes into fly (my-app) as CF_TOKEN, CLOUDFLARE_API_TOKEN: vilago puts it there, in the places this ' +
  'request names, and your agents never see it. **The service keeps it, and code deployed there can read it**, and your ' +
  "cloudflare connection's rules don't apply to the stored copy.\nPOST api.machines.dev/v1/apps/my-app/secrets";
const STORE = req('t8', 'actions:30', { kind: 'act', agent: 'Du - j2', body: STORE_BODY, yes: 'Store it', no: "Don't store it" });
// **A change too big to show** (#1977): its size, its type and its files,
// never its start; and a push, by its ref updates.
const BIG_BODY = 'j1 asks to send PUT api.cloudflare.com/client/v4/accounts/a1/stream\nThrough your connection cloudflare.\n' +
  'PUT api.cloudflare.com/client/v4/accounts/a1/stream\nIts content type: audio/mpeg\n' +
  'Its body is 15.0 MB, too big to show here. A yes allows exactly all of it.\nIt carries 3 files.';
const BIG = req('t9', 'actions:31', { kind: 'act', body: BIG_BODY, yes: 'Allow' });
const PUSH = req('t10', 'actions:32', { kind: 'act', body: 'j1 asks to push to github.com/yuki/site\nIts ref updates:\n' +
  '  refs/heads/main 1a2b3c4 → 5d6e7f8', yes: 'Allow' });
// Every answer a request can offer: "everything for this task" and "Always
// allow" went (#2039), so an older harness's words for them draw nothing.
const EVERY = req('t11', 'actions:33', { kind: 'act', yes: 'Allow once', all: 'Allow everything for this task',
  always: 'Always allow j1 to install', service: 'Always allow cloudflare' });
const CONFIRM = AEX.confirm;
// A request no longer waiting: closed, its last note what came of it.
const decidedBefore = (r, text) => ({ ...r, state: 'closed', approval: { ref: r.approval.ref, decide: false },
  notes: [{ by: 'yuki', act: 'closed', at: 1, text }] });
const card = (rows, hash, confirms = []) => approveCard(rows, hash, { confirms });

const SCREENS = [
  ['screen A, an install', () => card([INSTALL], '#approve-t5'), 'Install it'],
  ['screen A, an older harness\'s every answer', () => card([EVERY], '#approve-t11'), 'data-approve="always"'],
  ["screen A, a Bluesky post's images", () => card([AEX['row-images']], '#approve-t7'), 'asked-imgs'],
  ['screen A, a key stored in a service', () => card([STORE], '#approve-t8'), 'Store it'],
  ['screen A, a change too big to show', () => card([BIG], '#approve-t9'), 'too big to show here'],
  ['screen A, a push', () => card([PUSH], '#approve-t10'), 'Its ref updates'],
  ['Confirm', () => card([], '#confirm-installs-13', [CONFIRM]), 'You asked j1 for it in this chat'],
  ['sending', () => { const r = card([INSTALL], '#approve-t5'); tap(r, 'yes'); return r; }, 'Sending'],
  ['allowed, and what else waits', () => {
    const r = card([INSTALL, FD], '#approve-t5');
    tap(r, 'yes');
    r.arrive({ ...AEX['result-allowed'], request: decided(r)[0].request });
    return r;
  }, '1 more waiting'],
  ['not taken', () => {
    const r = card([INSTALL], '#approve-t5');
    tap(r, 'yes');
    r.arrive({ ...AEX['result-refused'], request: decided(r)[0].request });
    return r;
  }, 'Not taken'],
  ['a request decided before', () => card([decidedBefore(INSTALL, 'Allowed.')], '#approve-t5'), 'It was decided: Allowed.'],
  ['a confirmation no longer waiting', () => card([], '#confirm-installs-99'), 'It is not waiting for you here.'],
];

// ---- Drawn by Preact, and the swap ----

test('screen A, Confirm and what comes after an answer are drawn by Preact, with no innerHTML write', () => {
  for (const [what, make, says] of SCREENS) {
    const run = make();
    const t = unescape(run.text());
    assert.ok(t.includes(says), what + ': ' + t);
    assert.equal(run.el('list').writes, 0, what + ' was written as markup');
    assert.equal(held(run), true, what + ': Preact holds the box');
  }
});
test("a request's screen swaps both ways with the Tasks list", () => {
  const run = card([INSTALL, FD], '');
  let t = run.text();
  assert.ok(t.includes('request t6') || t.includes('install ripgrep'), t);
  // The list is Preact's too since #1869 PR 7b.
  assert.equal(held(run), true);
  const before = run.el('list').writes;
  t = go(run, 'approve-t5');
  assert.equal(held(run), true, 'Preact holds it');
  assert.ok(t.includes('>Install it<') && !t.includes('data-sheet='), t);
  t = go(run, 'work');
  assert.equal(held(run), true, 'the list, Preact holding the box');
  assert.equal(run.el('list').writes, before, 'no markup written');
  assert.ok(!t.includes('data-approve="yes"') && t.includes('data-sheet="t6"'), t);
  go(run, 'approve-t6');
  assert.equal(held(run), true);
  tap(run, 'yes');
  assert.deepEqual(decided(run).map((p) => p.ref), ['installs:14']);
});

// ---- Identity: each card its own ----

// **Two cards, one after the other** (j2's go-ahead on #1869): nothing of
// the first -- a node, a pressed answer, "Sending" -- is the second's, and
// each keeps its own. One pair is a store card, then an ordinary one.
const PAIRS = [
  ['two installs', [INSTALL, FD], [], 'approve-t5', 'approve-t6', 'installs:12', 'installs:14', 'aqua:sharkdp/fd'],
  ['a store card, then an ordinary one', [STORE, INSTALL], [], 'approve-t8', 'approve-t5', 'actions:30', 'installs:12', 'install ripgrep'],
  ['a confirmation, then a request', [INSTALL], [CONFIRM], 'confirm-installs-13', 'approve-t5', 'installs:13', 'installs:12', 'install ripgrep'],
];
test("one card straight after another starts from its own request, in nodes of its own", () => {
  for (const [what, rows, confirms, first, second, ref1, ref2, says] of PAIRS) {
    const run = card(rows, '#' + first, confirms);
    const page = one(run, '.page');
    const yes = answer(run, 'yes');
    assert.ok(page && yes, what);
    assert.ok(tap(run, 'yes').includes('Sending'), what);
    let t = go(run, second);
    assert.ok(t.includes(says) && !t.includes('Sending'), what + ': the second is its own: ' + t);
    assert.notEqual(one(run, '.page'), page, what + ": the first card's page");
    assert.notEqual(answer(run, 'yes'), yes, what + ": the first card's button");
    tap(run, 'yes');
    assert.deepEqual(decided(run).map((p) => p.ref), [ref1, ref2], what);
    t = go(run, first);
    assert.ok(t.includes('Sending'), what + ': the first keeps its own: ' + t);
  }
});

// ---- Each answer sends once ----

// **Tapped twice**, as a hurried thumb does: the second tap lands on what
// the first left, and sends nothing; nor a tap after the answer came.
test('each answer on screen A and on Confirm, tapped twice, sends one decide', () => {
  const want = { yes: { allow: true }, always: { allow: true, standing: true }, no: { allow: false } };
  const t = card([EVERY], '#approve-t11').text();
  assert.ok(!t.includes('data-approve="all"') && !t.includes('data-approve="service"'), t);
  for (const [k, w] of Object.entries(want)) {
    const run = card([EVERY], '#approve-t11');
    const b = answer(run, k);
    b.onclick();
    b.onclick();
    const sent = decided(run);
    assert.equal(sent.length, 1, k);
    const { v, kind, request, ref, ...rest } = sent[0];
    assert.deepEqual([ref, rest], ['actions:33', w], k);
    run.arrive({ ...AEX['result-allowed'], request });
    b.onclick();
    assert.equal(decided(run).length, 1, k + ': after the answer came');
  }
  for (const [k, allow] of [['yes', true], ['no', false]]) {
    const run = card([], '#confirm-installs-13', [CONFIRM]);
    const b = answer(run, k);
    b.onclick();
    b.onclick();
    assert.deepEqual(decided(run).map((p) => [p.ref, p.allow]), [['installs:13', allow]], 'Confirm ' + k);
  }
});

// ---- The new cards' words and hooks ----

test("a store card's words and answers are as the harness wrote them, and its yes is for that request alone", () => {
  const run = card([STORE], '#approve-t8');
  const t = unescape(run.text());
  assert.ok(t.includes('<div class="asked">' + STORE_BODY + '</div>'), t);
  assert.ok(t.includes('<p class="lead">Du - j2 asks · '), t);
  assert.ok(t.includes('<div class="fa"><button class="big" data-approve="yes">Store it</button><button class="quiet" data-approve="no">' +
    "Don't allow</button></div>"), 'one yes, no switch: ' + t);
  tap(run, 'yes');
  const [p] = payloads(run.sent);
  assert.deepEqual([p.ref, p.allow, 'standing' in p, 'scope' in p], ['actions:30', true, false, false]);
});
test('a change too big to show is said by its size, type and files, and a push by its ref updates', () => {
  let t = unescape(card([BIG], '#approve-t9').text());
  for (const s of ['Its body is 15.0 MB, too big to show here. A yes allows exactly all of it.', 'It carries 3 files.',
    'Its content type: audio/mpeg']) assert.ok(t.includes(s), s + ': ' + t);
  assert.ok(!t.includes('Its body begins'), t);
  t = unescape(card([PUSH], '#approve-t10').text());
  assert.ok(t.includes('Its ref updates:\n  refs/heads/main 1a2b3c4 → 5d6e7f8'), t);
});

// ---- Hostile and non-string facts ----

const H = '<img src=x onerror=alert(1)>" data-evil="1';
test("what an agent and the harness say is text on screen A, Confirm and what follows", () => {
  const asked = { agent: H, body: H, reason: H, yes: H, all: H, always: H, service: H, at: 1791400000,
    account: { as: H, value: H, main: false }, images: [{ alt: H, jpeg: 'not base64!' }, { alt: H, jpeg: 'AAAA' }] };
  const shots = [];
  let run = card([req('t12', 'actions:34', asked)], '#approve-t12');
  shots.push(run.text());
  tap(run, 'yes');
  run.arrive({ ...AEX['result-allowed'], request: decided(run)[0].request, said: H });
  shots.push(run.text());
  run = card([req('t12', 'actions:34', asked)], '#approve-t12');
  tap(run, 'no');
  run.arrive({ ...AEX['result-settled'], request: decided(run)[0].request, said: H });
  shots.push(run.text());
  shots.push(card([decidedBefore(req('t12', 'actions:34', asked), H)], '#approve-t12').text());
  shots.push(card([], '#confirm-installs-13', [{ ...CONFIRM, asked: { ...CONFIRM.asked, agent: H, body: H, yes: H } }]).text());
  for (const t of shots) {
    assert.ok(t.includes('&lt;img src=x onerror=alert(1)&gt;'), t);
    assert.ok(!t.includes('<img src=x') && !t.includes(' data-evil="1"'), t);
  }
});
test("facts that aren't strings are drawn as text, and screen A still draws", () => {
  const asked = { agent: 42, body: 7, yes: 8, always: 9, reason: 10, at: 1791400000, account: { as: 11, value: 12 },
    images: [{ alt: 13 }] };
  const run = card([req('t13', 'actions:35', asked)], '#approve-t13');
  const t = unescape(run.text());
  for (const s of ['42 asks · ', '<div class="asked">7</div>', '>8</button>', '>9</button>', "In 42's words:</b> 10",
    '11 <b>12</b>', 'Image: 13 (no preview)']) assert.ok(t.includes(s), s + ': ' + t);
  tap(run, 'yes');
  run.arrive({ ...AEX['result-allowed'], request: decided(run)[0].request, said: 14 });
  assert.ok(run.text().includes('<p class="lead">14</p>'), run.text());
});
