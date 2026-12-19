// The tasks app's tests for the Tasks list, drawn by Preact (#1869 PR 7b):
// Mine, Agents and Others, a group's card, each row keyed by its id, its
// quick answers, the folds, what waits with no row, and a request's own
// buttons. Typing in New task isn't drawn over by facts; one row's change
// in a long list redraws that row alone.
import test from 'node:test';
import assert from 'node:assert/strict';
import { AEX, VEX, unescape, go, payloads, loadCard, facts, row, asYuki, YUKI, utcSeat, WED } from './harness.mjs';
import { mineAt, dueOn, decision, agentRow, modeTo, openPage, newDraft, typeNew, sectionOf } from './harness.mjs';

const held = (run) => run.ev('VIEWS.has(document.getElementById("list"))');
const all = (run, sel) => { run.text(); return run.el('list').querySelectorAll(sel); };
const one = (run, sel, pick = () => true) => all(run, sel).find(pick);
const rowEl = (run, id) => one(run, '[data-sheet]', (b) => b.dataset.sheet === id);
const card = (rows, extra = {}, opts = {}) => loadCard([facts(rows, { ...utcSeat, ...extra })], { ...asYuki, now: WED, ...opts });

// **A row in every list**, on Yuki's seat card, Wed 14 Oct in UTC.
const ROWS = [
  decision('d1', { options: ['Thu 15', 'Fri 16'] }),
  AEX.row,
  mineAt('w1', { title: 'buy bread', due: dueOn('2026-10-14') }),
  mineAt('w2', { title: 'call the vet', due: dueOn('2026-10-16', '15:00'), mark: { level: 'urgent' } }),
  mineAt('l1', { title: 'fix the gate', due: dueOn('2026-11-30') }),
  mineAt('l2', { title: 'clean the gutters', later: { until: '2026-10-20', step: 1 } }),
  mineAt('s1', { title: 'learn the banjo' }),
  mineAt('x1', { title: 'an old chore', state: 'closed' }),
  agentRow('a1', { title: 'draft the plan', state: 'claimed' }),
  agentRow('a2', { title: 'tidy the docs', state: 'closed' }),
  row('g1', { title: 'pack the tent', given: true, to: 'sam', toName: 'Sam', from: 'yuki', fromName: 'Yuki' }),
];
const WAITING = { confirms: [AEX.confirm], creates: [AEX['new-agent']] };
const group = (rows = [row('t1', { title: 'book the hall' }), row('t2', { title: 'a done thing', state: 'closed' })]) =>
  loadCard([facts(rows, { ...YUKI, envoys: [VEX.envoy] })], { ...asYuki, echo: false });

const SCREENS = [
  ['Mine, every section', () => card(ROWS, WAITING), ['Decisions', 'which day for the call?', 'install ripgrep', 'Next 7 days', 'buy bread',
    'Later', 'fix the gate', 'Someday', 'learn the banjo', 'agent-browser', 'a tester for the bake sale', '>Done <']],
  ['Agents', () => { const r = card(ROWS); modeTo(r, 'agents'); return r; }, ['What your agents are working on', 'draft the plan']],
  ['Others', () => { const r = card(ROWS); modeTo(r, 'others'); return r; }, ["What you've given other people", 'pack the tent']],
  ['nothing to do', () => card([]), ['Nothing to do.']],
  ["a group's card", () => group(), ['book the hall', '>Done <', 'Envoys']],
];

// ---- Drawn by Preact, and the swap ----

test('every list of the Tasks tab is drawn by Preact, with no innerHTML write', () => {
  for (const [what, make, says] of SCREENS) {
    const run = make();
    const t = unescape(run.text());
    for (const s of says) assert.ok(t.includes(s), what + ': ' + s + ' in ' + t);
    assert.equal(run.el('list').writes, 0, what + ' was written as markup');
    assert.equal(held(run), true, what + ': Preact holds the box');
  }
});
test("the list swaps both ways with a row's page, New task, Jobs and screen A", () => {
  const run = card(ROWS, WAITING);
  run.text();
  const first = rowEl(run, 'w1');
  // A row's page, Preact's too since #1869 PR 7c.
  let t = openPage(run, 'w1');
  assert.equal(held(run), true);
  assert.ok(t.includes('data-page-back') && !t.includes('data-sheet="w2"'), t);
  run.el('list').querySelectorAll('[data-page-back]')[0].onclick();
  t = run.text();
  assert.equal(held(run), true, 'the list, Preact holding the box');
  assert.ok(t.includes('data-sheet="w2"') && !t.includes('data-page-back'), t);
  assert.ok(rowEl(run, 'w1') !== first, 'drawn afresh after the page');
  // New task, over the list, Preact's too since #1869 PR 7d.
  one(run, '[data-new-task]').onclick();
  t = run.text();
  assert.equal(held(run), true);
  assert.ok(t.includes('class="qunder" inert aria-hidden="true"') && t.includes('data-sheet="w1"') && t.includes('data-ntitle'),
    'the list under the sheet: ' + t);
  run.fire('keydown', { key: 'Escape' });
  assert.equal(held(run), true);
  assert.ok(!run.text().includes('data-ntitle'), run.text());
  // Preact's screens on either side.
  for (const other of ['jobs', 'approve-t5', 'ideas']) {
    go(run, other);
    t = go(run, 'work');
    assert.equal(held(run), true, other);
    assert.ok(t.includes('data-sheet="w1"') && t.includes('data-sheet="t5"'), other + ': ' + t);
  }
});

// ---- Identity: each row its own ----

// **Rows keyed by their ids** (#1869 step 7): a row that arrives above
// another leaves that one's node -- and the focus on it -- where they were.
test('a row arriving above another keeps that row its own node, and the focus on it', () => {
  const run = card(ROWS);
  modeTo(run, 'agents');
  const a1 = rowEl(run, 'a1');
  a1.focus();
  run.arrive(facts([...ROWS, agentRow('a0', { title: 'a stat one', state: 'claimed', mark: { level: 'stat' } })], utcSeat));
  const t = run.text();
  assert.ok(t.indexOf('data-sheet="a0"') < t.indexOf('data-sheet="a1"'), 'the stat row first: ' + t);
  assert.ok(rowEl(run, 'a1') === a1, "a1's node");
  assert.ok(run.focused() === a1 && a1.dataset.sheet === 'a1', 'the focus stayed on a1');
  // And switching lists draws the other list's rows in nodes of their own.
  modeTo(run, 'mine');
  modeTo(run, 'agents');
  assert.ok(rowEl(run, 'a1') !== a1, 'Agents drawn afresh after Mine');
});
// **One row's change in a long list redraws that row** (#1869 step 7):
// no markup written, no row made again, every other row's node as it was.
test("one row's change in a 200-row list makes no node and keeps the other 199", () => {
  const rows = Array.from({ length: 200 }, (_, i) => agentRow('a' + i, { title: 'job ' + i, state: 'claimed', updatedAt: 1790000000 }));
  const run = card(rows);
  modeTo(run, 'agents');
  const before = new Map(rows.map((r) => [r.id, rowEl(run, r.id)]));
  const writes = run.el('list').writes;
  let made = 0;
  const d = run.sandbox.document;
  for (const k of ['createElement', 'createElementNS', 'createTextNode']) {
    const f = d[k];
    d[k] = (...a) => { made += 1; return f(...a); };
  }
  const changed = rows.map((r) => (r.id === 'a7' ? { ...r, title: 'job 7, renamed' } : r));
  run.arrive(facts(changed, utcSeat));
  const t = run.text();
  assert.ok(t.includes('>job 7, renamed<'), t);
  assert.equal(run.el('list').writes, writes, 'no markup written');
  assert.equal(made, 0, 'no node made');
  let same = 0;
  for (const [id, el] of before) if (rowEl(run, id) === el) same += 1;
  assert.equal(same, 200, 'every row its own node, the renamed one too');
});

// ---- Typing isn't drawn over ----

// **New task's title, as facts arrive** (#1869 step 7): the field, what's
// typed in it, its caret and the focus stay as they were -- an input
// method's word in progress lives in that node -- and nothing is sent.
test("typing in New task's title over the list isn't drawn over when facts arrive", () => {
  const run = newDraft();
  const box = one(run, '[data-ntitle]');
  typeNew(run, 'buy firewo');
  box.focus();
  box.selectionStart = box.selectionEnd = 10;
  const sent = run.sent.length;
  run.arrive(facts([mineAt('n1', { title: 'a new row arrives' })], utcSeat));
  run.text();
  assert.ok(one(run, '[data-ntitle]') === box, 'the same field');
  assert.equal(box.value, 'buy firewo');
  assert.deepEqual([box.selectionStart, box.selectionEnd], [10, 10], 'the caret');
  assert.ok(run.focused() === box, 'the focus');
  assert.equal(run.sent.length, sent, 'nothing sent');
});

// ---- Each button that sends, tapped twice ----

// **The second tap lands on what the first left**: the same row's same
// button, if it's still drawn. One act, or one decide, each.
test("each button on a row that sends, tapped twice, sends once", () => {
  const cases = [
    ['a tick', (run) => card(ROWS), '[data-act]', (b) => b.dataset.act === 'close' && b.dataset.id === 'w1', (p) => p.action === 'close'],
    ['Now', (run) => card(ROWS), '[data-act]', (b) => b.dataset.act === 'now' && b.dataset.id === 'l2', (p) => p.action === 'now'],
    ["a decision's option", (run) => card(ROWS), '[data-act]', (b) => b.dataset.act === 'decide' && b.dataset.note === 'Fri 16',
      (p) => p.action === 'decide'],
    ["a request's Allow", (run) => card(ROWS), '[data-approve-row]', (b) => b.dataset.approveRow === 'allow', (p) => p.kind === 'approval.decide'],
    ["a request's Don't allow", (run) => card(ROWS), '[data-approve-row]', (b) => b.dataset.approveRow === 'no', (p) => p.kind === 'approval.decide'],
    ["a group's Mark as done", (run) => group([row('t1', { title: 'book the hall' })]), '[data-act]', (b) => b.dataset.act === 'close',
      (p) => p.action === 'close'],
    ['Show 20 more', (run) => card([mineAt('x1', { title: 'an old chore', state: 'closed' })], { counts: { done: 30 } }), '[data-more]',
      () => true, (p) => p.type === 'more'],
  ];
  for (const [what, make, sel, pick, sends] of cases) {
    const run = make();
    if (what === 'Show 20 more') {
      run.text();
      run.ev('FOLDS.add("done"); render()');
    }
    const b = one(run, sel, pick);
    assert.ok(b, what + ': ' + run.text());
    b.onclick({ target: b });
    if (run.location.hash) go(run, 'work');
    const again = one(run, sel, pick);
    if (again) again.onclick({ target: again });
    assert.equal(payloads(run.sent).filter(sends).length, 1, what);
  }
});

// ---- Hostile and non-string facts ----

const H = '<img src=x onerror=alert(1)>" data-evil="1';
test("what agents, people and the harness say is text on every list", () => {
  const rows = [
    decision('d1', { title: H, options: [H], fromName: H, notes: [{ by: 'j1', act: 'asked', at: 1790000000, text: H + ' https://x.test/' + H }] }),
    { ...AEX.row, title: H, fromName: H, approval: { ...AEX.row.approval, asked: { ...AEX.row.approval.asked, reason: H, all: H, service: H } } },
    mineAt('w1', { title: H, due: dueOn('2026-10-14'), giverName: H, room: H, offers: [{ agent: 'j2', agentName: H }] }),
    mineAt('l1', { title: H, due: dueOn('2026-11-30'), room: H }),
    agentRow('a1', { title: H, state: 'claimed', toName: H, room: H, waitName: H, forName: H }),
    row('g1', { title: H, given: true, to: 'sam', toName: H, from: 'yuki', fromName: 'Yuki', room: H }),
    mineAt('x1', { pointer: H, title: '', state: 'closed' }),
  ];
  const confirms = [{ ...AEX.confirm, asked: { ...AEX.confirm.asked, body: H, agent: H } }];
  const creates = [{ ...AEX['new-agent'], title: H, agent: H }];
  const shots = [];
  const run = card(rows, { confirms, creates });
  run.arrive({ type: 'refused', to: 'yuki', row: 'w1', text: H });
  shots.push(run.text());
  shots.push(modeTo(run, 'agents'), modeTo(run, 'others'));
  const g = loadCard([facts([row('t1', { title: H, fromName: H, room: H })], { ...YUKI,
    envoys: [{ ...VEX.envoy, name: H, whose: H, promise: H, title: H, details: H }] })], { ...asYuki, echo: false });
  shots.push(g.text());
  for (const t of shots) {
    assert.ok(t.includes('&lt;img src=x onerror=alert(1)&gt;'), t);
    assert.ok(!t.includes('<img src=x') && !t.includes(' data-evil="1"'), t);
  }
  // A link in a quote is a link, and only its own address: it stops at the
  // `<` after it, as its pattern says (the string list read it in the
  // escaped text, where `&lt;` ran on).
  assert.ok(shots[0].includes('<a href="https://x.test/" target="_blank" rel="noopener">https://x.test/</a>&lt;img'), shots[0]);
});
test("facts that aren't strings are drawn as text, and every list still draws", () => {
  const rows = [
    decision('d1', { title: 5, options: [6, 7], fromName: 8, notes: [{ by: 'j1', act: 'asked', at: 1790000000, text: 9 }] }),
    mineAt('w1', { title: 10, due: dueOn('2026-10-14'), giverName: 11, room: 12 }),
    agentRow('a1', { title: 13, state: 'claimed', toName: 14, room: 15 }),
    row('g1', { title: 16, given: true, to: 'sam', toName: 17, from: 'yuki', fromName: 'Yuki' }),
  ];
  const run = card(rows);
  let t = unescape(run.text());
  for (const s of ['>5<', '>6</button>', '>7</button>', '>9<', '>10<', 'from 11', 'in 12']) assert.ok(t.includes(s), s + ': ' + t);
  t = unescape(modeTo(run, 'agents'));
  assert.ok(t.includes('>13<') && t.includes('in 15'), t);
  t = unescape(modeTo(run, 'others'));
  assert.ok(t.includes('>16<') && t.includes('17 hasn'), t);
  assert.equal(sectionOf(run, 'g1') !== undefined, true);
});
