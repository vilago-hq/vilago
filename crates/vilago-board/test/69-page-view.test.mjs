// The tasks app's tests for a row's page, drawn by Preact (#1869 PR 7c):
// `32-row.js`' `PageView`, keyed by its row -- its title, how it stands,
// its answer, its values, its notes and ⋯ -- and its picker over it, in a
// box of its own. Typing in its title, its answer and its note isn't drawn
// over by facts; one page straight after another is its own.
import test from 'node:test';
import assert from 'node:assert/strict';
import { unescape, go, payloads, loadCard, facts, row, asYuki, YUKI, utcSeat, WED, LIVE_PERSONS, REPLACED } from './harness.mjs';
import { mineAt, dueOn, decision, openPage, lineOf, yukisAgents, handable, newDraft, onScreen, whenOn } from './harness.mjs';

const held = (run) => run.ev('VIEWS.has(document.getElementById("list"))');
const all = (run, sel) => { run.text(); return run.el('list').querySelectorAll(sel); };
const one = (run, sel, pick = () => true) => all(run, sel).find(pick);
const card = (rows, opts = {}) => loadCard([facts(rows, utcSeat), yukisAgents], { ...asYuki, now: WED, ...opts });
// A row's page, by its link: a row in any list, or in a fold.
const pageFor = (run, id) => go(run, 'row-' + id);
const TASK = mineAt('n1', { title: 'call the bank', due: dueOn('2026-10-14'), legal: [...LIVE_PERSONS, 'when', 'later', 'note', 'title'],
  lines: [lineOf('j1', 'Unu - j1', 'They open at 9: https://bank.test/hours')] });
const ASK = decision('d1', { options: ['Thu 15', 'Fri 16'], legal: [...LIVE_PERSONS, 'note'] });
const QUESTION = decision('q1', { verb: 'answer', title: 'which hotel did you like?', legal: [...LIVE_PERSONS, 'note'] });
const ago = Math.floor(WED / 1000) - 3600;
const ROWS = [
  TASK, ASK, QUESTION,
  mineAt('x1', { title: 'book the dentist', state: 'closed', legal: ['reopen', 'note'], outcome: { by: 'yukis-hash', act: 'closed', at: ago } }),
  mineAt('x2', { title: 'an old idea', state: 'declined', deleted: true, legal: ['restore'], outcome: { by: 'yukis-hash', at: ago } }),
  row('a1', { kind: 'agent', from: 'yuki', fromName: 'Yuki', to: 'j1', toName: 'Unu - j1', toWhose: 'yuki', state: 'claimed', title: 'draft the plan',
    waitName: 'Yuki', waitWhat: 'the budget', ask: lineOf('yuki', 'Yuki', 'Draft the plan for the launch.'), legal: ['cancel', 'note', 'urgent', 'stat'] }),
  handable('o1', { offers: [{ agent: 'j2', agentName: 'Du - j2', note: 'I know the dealers.' }] }),
  row('g1', { kind: 'task', given: true, giverName: 'Yuki', from: 'yuki', fromName: 'Yuki', to: 'sam', toName: 'Sam', state: 'claimed',
    title: 'pack the kit', legal: ['reassign', 'cancel', 'note'] }),
];

const PAGES = [
  ['a task of yours: its title a field, Mark as done, Later, its values and a line', 'n1', ['data-ptitle="n1"', 'Mark as done', 'Later',
    'data-pvalue="day"', 'They open at 9', 'href="https://bank.test/hours"']],
  ['a decision: its options, Something else and Decide', 'd1', ['data-opt="Fri 16"', 'placeholder="Something else"', '>Decide<']],
  ['a question: its answer and Answer', 'q1', ['placeholder="Your answer"', '>Answer<']],
  ['done, in its green band, with Not done yet', 'x1', ['class="pband"', 'Not done yet']],
  ['deleted, with Restore', 'x2', ['Deleted', '>Restore<']],
  ["an agent's task: how it stands, what it waits for, which agent, ⋯", 'a1', ['Waiting for <b>Yuki</b>: the budget', 'class="pagent"',
    'data-page-menu']],
  ['an offer: Give it to and No thanks', 'o1', ['Give it to Du - j2', 'No thanks']],
  ['what you gave: For, and ⋯', 'g1', ['aria-label="For: Sam"', 'data-page-menu']],
];

// ---- Drawn by Preact, and the swap ----

test('a page of every kind is drawn by Preact, with no innerHTML write', () => {
  for (const [what, id, says] of PAGES) {
    const run = card(ROWS);
    run.text();
    const writes = run.el('list').writes;
    const t = unescape(pageFor(run, id));
    for (const s of says) assert.ok(t.includes(unescape(s)), what + ': ' + s + ' in ' + t);
    assert.equal(run.el('list').writes, writes, what + ' was written as markup');
    assert.equal(held(run), true, what + ': Preact holds the box');
  }
  // A group's card: read-only, and says where to act.
  const g = loadCard([facts([row('t1', { title: 'book the hall' })], YUKI)], { ...asYuki, now: WED });
  const t = openPage(g, 't1');
  assert.ok(t.includes('class="tpage"') && !t.includes('data-ptitle') && held(g), t);
});
test('a page swaps both ways with the list, another page, New task and Jobs', () => {
  const run = card(ROWS);
  run.text();
  let t = openPage(run, 'n1');
  const page = one(run, '.tpage');
  t = go(run, 'row-d1');
  assert.ok(t.includes('data-opt="Fri 16"') && !t.includes('data-ptitle="n1"'), 'straight to another page: ' + t);
  assert.ok(one(run, '.tpage') !== page, "not the first page's node");
  one(run, '[data-page-back]').onclick();
  t = run.text();
  assert.equal(held(run), true);
  assert.ok(t.includes('data-sheet="n1"') && !t.includes('class="tpage"'), t);
  one(run, '[data-new-task]').onclick();
  assert.equal(held(run), true, "New task, Preact's too (#1869 PR 7d)");
  run.fire('keydown', { key: 'Escape' });
  openPage(run, 'n1');
  assert.equal(held(run), true);
  go(run, 'jobs');
  t = go(run, 'row-n1');
  assert.ok(t.includes('data-ptitle="n1"'), t);
});

// ---- Typing isn't drawn over ----

// **The title, the answer and the note, as facts arrive** (#1869 step 7):
// each field, what's typed in it, its caret and the focus stay as they
// were -- an input method's word in progress lives in that node -- and
// nothing is sent.
test("typing in a page's title, answer or note isn't drawn over when facts arrive", () => {
  for (const [what, id, sel] of [['the title', 'n1', '.ptitle'], ['a note', 'n1', '.pnote'], ['an answer', 'd1', '.panswer']]) {
    const run = card(ROWS);
    pageFor(run, id);
    const box = one(run, sel);
    box.value = 'half a wor';
    box.oninput();
    box.focus();
    box.selectionStart = box.selectionEnd = 5;
    const sent = run.sent.length;
    run.arrive(facts([...ROWS, mineAt('z1', { title: 'a new row arrives' })], utcSeat));
    run.text();
    assert.ok(one(run, sel) === box, what + ': the same field');
    assert.equal(box.value, 'half a wor', what);
    assert.deepEqual([box.selectionStart, box.selectionEnd], [5, 5], what + ': the caret');
    assert.ok(run.focused() === box, what + ': the focus');
    assert.equal(run.sent.length, sent, what + ': nothing sent');
  }
});

// ---- Identity: each page its own ----

// **One page straight after another** (a link to a row, from a page): its
// own nodes, nothing typed or picked on the first, and the first's kept for
// it.
test("one row's page straight after another's starts from its own row, in nodes of its own", () => {
  const run = card(ROWS);
  pageFor(run, 'd1');
  one(run, '[data-opt]', (b) => b.dataset.opt === 'Fri 16').onclick();
  const answer = one(run, '.panswer');
  answer.value = 'or Monday';
  answer.oninput();
  go(run, 'row-q1');
  run.text();
  const t = run.el('list').innerHTML;
  assert.ok(one(run, '.panswer') !== answer, "not the first page's field");
  assert.equal(one(run, '.panswer').value, '', 'nothing typed on the first');
  assert.ok(!t.includes('aria-pressed="true"'), 'nothing picked on the first: ' + t);
  go(run, 'row-d1');
  assert.equal(one(run, '.panswer').value, 'or Monday', 'the first keeps its own');
  assert.ok(run.el('list').innerHTML.includes('data-opt="Fri 16" data-id="d1" aria-pressed="true"'), run.text());
});

// ---- Each button that sends, tapped twice ----

// **The second tap lands on what the first left**: the same row's same
// button on the page, if it's still drawn. One act each.
test("each button on a page that sends, tapped twice, sends once", () => {
  const press = (run, sel, pick, what) => {
    const b = one(run, sel, pick);
    assert.ok(b, what + ': ' + sel + ' in ' + run.el('list').innerHTML);
    b.onclick({ target: b });
  };
  // ⋯ opened, where the page still has it.
  const openMenu = (run) => {
    const m = one(run, '[data-page-menu]');
    if (m && m.attrs['aria-expanded'] !== 'true') m.onclick();
  };
  const cases = [
    ['Mark as done', 'n1', '[data-act]', (b) => b.dataset.act === 'close', (p) => p.action === 'close'],
    ['Later', 'n1', '[data-act]', (b) => b.dataset.act === 'later', (p) => p.action === 'later'],
    ['Decide', 'd1', '[data-decide]', () => true, (p) => p.action === 'decide', (run) => {
      one(run, '[data-opt]', (b) => b.dataset.opt === 'Thu 15').onclick();
    }],
    ['Answer', 'q1', '[data-decide]', () => true, (p) => p.action === 'decide', (run) => {
      const box = one(run, '.panswer');
      box.value = 'The Riverside';
      box.oninput();
    }],
    ['Add a note', 'n1', '[data-note-add]', () => true, (p) => p.action === 'note', (run) => {
      const box = one(run, '.pnote');
      box.value = 'ask for Ana';
      box.oninput();
    }],
    ['Not done yet', 'x1', '[data-act]', (b) => b.dataset.act === 'reopen', (p) => p.action === 'reopen'],
    ['Restore', 'x2', '[data-act]', (b) => b.dataset.act === 'restore', (p) => p.action === 'restore'],
    ['Give it to', 'o1', '[data-act]', (b) => b.dataset.act === 'offer' && b.dataset.yes === '1', (p) => p.action === 'offer'],
    ['Make urgent', 'a1', '[data-mark]', (b) => b.dataset.mark === 'urgent', (p) => p.action === 'urgent', openMenu],
    ['Delete', 'g1', '[data-delete]', () => true, (p) => p.action === 'cancel', openMenu],
  ];
  for (const [what, id, sel, pick, sends, before] of cases) {
    const run = card(ROWS);
    pageFor(run, id);
    if (before) before(run);
    press(run, sel, pick, what);
    if (before && what !== 'Add a note' && what !== 'Answer' && what !== 'Decide') before(run);
    const again = one(run, sel, pick);
    if (again) again.onclick({ target: again });
    assert.equal(payloads(run.sent).filter(sends).length, 1, what);
  }
  // The title, left twice: once.
  const run = card(ROWS);
  pageFor(run, 'n1');
  const title = one(run, '.ptitle');
  title.value = 'call the bank today';
  title.oninput();
  title.onkeydown({ key: 'Enter', preventDefault() {} });
  title.onblur();
  assert.equal(payloads(run.sent).filter((p) => p.action === 'title').length, 1, 'a new title');
});

// ---- The page's picker, over it ----

// **A page's picker is drawn with its page** (#1869 PR 7d; in a box of its
// own in 7c), keyed by its kind, the page inert under it; Set closes it and
// the focus goes back to the value.
test("a page's picker is drawn over it, and Set puts the focus back on its value", () => {
  const run = card(ROWS);
  pageFor(run, 'n1');
  const w = whenOn(run);
  const t = w.open('day');
  assert.ok(run.el('list').innerHTML.includes('data-pick-sheet="day"') && held(run), t);
  assert.ok(one(run, '.tpage').attrs.inert !== undefined, 'the page is inert under it');
  assert.equal(run.focused() && run.focused().dataset.pickSheet, 'day');
  w.tap('[data-cal-day]', 'calDay', '2026-10-16');
  w.save();
  assert.ok(!run.el('list').innerHTML.includes('data-pick-sheet'), run.text());
  assert.ok(one(run, '.tpage').attrs.inert === undefined);
  assert.equal(run.focused() && run.focused().dataset.pvalue, 'day');
  assert.deepEqual(payloads(run.sent).pop().due, { day: '2026-10-16' });
});

// **A frozen card leaves nothing over its line** (j2's review of #2003):
// the wire draws the replaced and on-its-way screens without `render()`,
// and a page's picker, New task's (#1869 PR 7d) and a field's over either
// (`#picker`) go with the rest. Where their buttons were, a tap sends
// nothing.
test("a page's or New task's picker, and a field's over it, close when the wire freezes the card, and nothing in them sends", () => {
  const freezes = [['replaced', (run) => run.arrive(REPLACED)],
    ['a newer card on its way', (run) => run.arrive(facts(ROWS, { ...utcSeat, v: 99 }))]];
  const repeats = (open) => (run) => {
    open(run);
    onScreen(run, '[data-field]').find((b) => b.dataset.field === 'reptype').onclick();
  };
  const onPage = (run) => pageFor(run, 'n1');
  const onNew = (run) => one(run, '[data-new-task]').onclick();
  for (const [what, freeze] of freezes) {
    for (const [picker, open] of [["a page's Day", (run) => { onPage(run); whenOn(run).open('day'); }],
      ["a page's Repeats, and its Repeat field's list", repeats((run) => { onPage(run); whenOn(run).open('repeats'); })],
      ["New task's Day", (run) => { onNew(run); one(run, '[data-pick]', (b) => b.dataset.pick === 'day').onclick(); }],
      ["New task's Repeats, and its Repeat field's list", repeats((run) => { onNew(run); one(run, '[data-pick]', (b) => b.dataset.pick === 'repeats').onclick(); })]]) {
      const run = card(ROWS);
      run.text();
      open(run);
      run.text();
      const hooks = ['[data-set]', '[data-none]', '[data-cal-day]', '[data-cal-month]', '[data-wheel]', '[data-field-pick]', '[data-field]',
        '[data-rep-end]', '[data-pop-scrim]'];
      const taps = ['list', 'picker'].flatMap((id) => hooks.flatMap((h) => run.el(id).querySelectorAll(h)));
      assert.ok(taps.some((b) => 'set' in b.dataset), what + ', ' + picker + ': Set is there to tap');
      freeze(run);
      const t = run.text();
      const at = what + ', ' + picker;
      assert.equal(run.el('picker').innerHTML, '', at + ': #picker');
      assert.ok(!/<(button|textarea|input|a)\b/.test(t) && !t.includes('tabindex'), at + ': only the line: ' + t);
      const sent = run.sent.length;
      for (const b of taps) if (b.onclick) b.onclick({ target: b });
      run.text();
      assert.equal(run.sent.length, sent, at + ': a tap where they were sends nothing');
    }
  }
});

// ---- Non-string facts ----

test("facts that aren't strings are drawn as text on a page", () => {
  const rows = [
    mineAt('n1', { title: 5, room: 6, giverName: 7, legal: [...LIVE_PERSONS, 'note'], lines: [lineOf('j1', 8, 'nine')] }),
    row('a1', { kind: 'agent', from: 'yuki', fromName: 'Yuki', to: 'j1', toName: 10, state: 'claimed', title: 11, waitName: 12, waitWhat: 13 }),
  ];
  const run = card(rows);
  let t = unescape(pageFor(run, 'n1'));
  for (const s of ['>5<', 'Who <b>7</b>', 'Where <b>6</b>', '8: </span>nine']) assert.ok(t.includes(s), s + ': ' + t);
  t = unescape(pageFor(run, 'a1'));
  for (const s of ['>11<', '10 · ', '<b>12</b>: 13']) assert.ok(t.includes(s), s + ': ' + t);
});
