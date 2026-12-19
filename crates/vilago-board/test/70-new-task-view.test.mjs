// The tasks app's tests for New task, drawn by Preact (#1869 PR 7d):
// `34-new-task.js`' `NewTask` -- the sheet, its title and note, the chips --
// and the open chip's picker in the keyboard's place, keyed by its kind; a
// page's picker, drawn with its page; a field's picker in `#picker`, keyed
// by its field; and the task repeat editor (`RepeatEditor`). Typing isn't
// drawn over, by a keystroke or by facts; the page behind is held still;
// a second tap does what the first left.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, path, fileURLToPath, unescape, go, payloads, loadCard, facts, asYuki, utcSeat, WED, LIVE_PERSONS } from './harness.mjs';
import { mineAt, dueOn, newDraft, typeNew, typed, pickOpen, setPick, leaveNew, GIVING, whenOn, yukisAgents } from './harness.mjs';

const held = (run, id = 'list') => run.ev('VIEWS.has(document.getElementById("' + id + '"))');
const all = (run, sel, id = 'list') => { run.text(); return run.el(id).querySelectorAll(sel); };
const one = (run, sel, pick = () => true, id = 'list') => all(run, sel, id).find(pick);
const chip = (run, kind) => one(run, '[data-pick]', (b) => b.dataset.pick === kind);
const sheet = (run, id = 'list') => one(run, '[data-pick-sheet]', () => true, id);
const field = (run, id) => one(run, '[data-field]', (b) => b.dataset.field === id);
const TASK = mineAt('n1', { title: 'call the bank', due: dueOn('2026-10-14'), legal: [...LIVE_PERSONS, 'when', 'later', 'note', 'title'] });
const card = (rows = [TASK], opts = {}) => loadCard([facts(rows, utcSeat), yukisAgents], { ...asYuki, now: WED, ...opts });
const pageFor = (run, id) => go(run, 'row-' + id);
// The page behind New task, as the card locks it (#1907).
const LOCKING = 'window.LOCK = new Set(); window.SCROLLED = []; window.scrollX = 0; window.scrollY = 240;' +
  'window.scrollTo = (x, y) => { window.SCROLLED.push([x, y]); };' +
  'document.documentElement = { style: { setProperty() {} }, classList: { add: (c) => LOCK.add(c), remove: (c) => LOCK.delete(c) } };';
const locked = (run) => run.ev('LOCK.has("qopen")');

// ---- Drawn by Preact ----

test("New task, each of its pickers, a page's and a field's list over them are drawn by Preact, with no innerHTML write", () => {
  const run = newDraft([GIVING]);
  assert.ok(unescape(run.text()).includes('placeholder="What needs doing"'), run.text());
  assert.equal(held(run), true, 'Preact holds the box');
  for (const kind of ['day', 'time', 'repeats', 'for']) {
    pickOpen(run, kind);
    assert.equal(one(run, '.qdock').dataset.picker, kind, kind + ': the dock says which');
    assert.equal(sheet(run).dataset.pickSheet, kind, kind + ': its panel, in the keyboard\'s place');
    if (kind === 'repeats') {
      field(run, 'reptype').onclick();
      run.text();
      assert.ok(all(run, '[data-field-pick]', 'picker').length > 3, "the Repeat field's list, over it");
      assert.equal(held(run, 'picker'), true, "Preact holds the field's box");
      one(run, '[data-field-pick]', (b) => b.dataset.fieldPick === 'never', 'picker').onclick();
      assert.equal(run.el('picker').innerHTML, '', 'and it closes');
    }
    leaveNew(run);
    assert.equal(one(run, '.qdock').dataset.picker, undefined, kind + ': closed');
  }
  assert.equal(run.el('list').writes, 0, 'New task was written as markup');
  assert.equal(run.el('picker').writes, 0, "a field's list was written as markup");
  const page = card();
  pageFor(page, 'n1');
  for (const kind of ['day', 'time', 'repeats']) {
    whenOn(page).open(kind);
    assert.equal(sheet(page).dataset.pickSheet, kind, "a page's " + kind + ', drawn with its page');
    one(page, '[data-pop-scrim]').onclick();
  }
  assert.equal(page.el('list').writes, 0, "a page's picker was written as markup");
  const card_ = readFileSync(path.join(path.dirname(fileURLToPath(import.meta.url)), '../app/index.html'), 'utf8');
  assert.ok(!card_.includes('id="pop"'), "a page's picker has no box of its own");
});

// ---- Typing isn't drawn over ----

// **What's typed stays the person's** (#1869 step 7): drawn again -- by a
// keystroke's own redraw, by facts, with a picker's chip lit -- New task's
// title and note are the same fields, their value never written, the caret
// where it was, the focus on them; an input method's word in progress
// lives in that node. Nothing is sent.
test("typing in New task's title and note keeps each field, its value, its caret and the focus, through a keystroke and facts", () => {
  for (const [what, sel] of [['the title', '.ntitle'], ['the note', '.nnote']]) {
    const run = newDraft();
    const box = one(run, sel);
    box.focus();
    box.value = 'call mum tomorrow';
    box.selectionStart = box.selectionEnd = 4;
    const writes = box.valueWrites;
    const sent = run.sent.length;
    const kept = (at) => {
      run.text();
      assert.ok(one(run, sel) === box, what + ', ' + at + ': the same field');
      assert.equal(box.value, 'call mum tomorrow', what + ', ' + at);
      assert.equal(box.valueWrites, writes, what + ', ' + at + ': nothing wrote its value');
      assert.deepEqual([box.selectionStart, box.selectionEnd], [4, 4], what + ', ' + at + ': the caret');
      assert.ok(run.focused() === box, what + ', ' + at + ': the focus');
      assert.equal(run.sent.length, sent, what + ', ' + at + ': nothing sent');
    };
    box.oninput();
    kept('a keystroke');
    if (sel === '.ntitle') assert.ok(typed(run).includes('<mark class="dayword">tomorrow</mark>'), 'its day word, picked out: ' + typed(run));
    run.arrive(facts([mineAt('w1', { title: 'a new row arrives' })], utcSeat));
    kept('facts');
    run.arrive(facts([mineAt('w1', { title: 'a new row arrives' }), mineAt('w2', { title: 'and another' })], utcSeat));
    kept('more facts');
  }
});
test("an input method's word in progress isn't drawn over, nor its Enter taken, and the title stays one line", () => {
  const run = newDraft();
  const box = one(run, '.ntitle');
  box.focus();
  // A word in progress: the browser says so on each input and its Enter.
  box.value = 'buy にん';
  box.selectionStart = box.selectionEnd = 6;
  box.oninput();
  const writes = box.valueWrites;
  let taken = 0;
  box.onkeydown({ key: 'Enter', isComposing: true, preventDefault: () => { taken += 1; } });
  assert.equal(taken, 0, "the input method's Enter is its own");
  run.arrive(facts([mineAt('w1', { title: 'a new row arrives' })], utcSeat));
  run.text();
  assert.ok(one(run, '.ntitle') === box, 'the same field');
  assert.equal(box.value, 'buy にん');
  assert.equal(box.valueWrites, writes, 'nothing wrote its value');
  assert.deepEqual([box.selectionStart, box.selectionEnd], [6, 6], 'the caret');
  box.onkeydown({ key: 'Enter', preventDefault: () => { taken += 1; } });
  assert.equal(taken, 1, 'Enter, the word done, adds no line');
  // A pasted line break: a space in the box too, the caret where it was.
  box.value = 'buy\nbread';
  box.selectionStart = box.selectionEnd = 6;
  box.oninput();
  run.text();
  assert.ok(one(run, '.ntitle') === box, 'still the same field');
  assert.equal(box.value, 'buy bread');
  assert.deepEqual([box.selectionStart, box.selectionEnd], [6, 6], 'the caret, put back');
});

// **A number typed in Every is the person's too** (j2's review of #2006):
// facts arriving draw the editor again, and put no number back over it --
// the same field, what's typed in it, never written, the focus on it, and
// nothing sent. Set keeps it even if the field's change never fires, as
// on iOS, where a tap on a button leaves the focus where it was.
const typeEvery = (run, v) => {
  const box = one(run, '.repevery');
  box.focus();
  box.value = v;
  if (box.oninput) box.oninput();
  return box;
};
// Each place, opened as a person would, and how its Set sends.
const EVERY_IN = [["New task's Repeats", () => {
  const run = newDraft();
  typeNew(run, 'water the plants');
  pickOpen(run, 'repeats');
  return run;
}, (run) => {
  setPick(run);
  one(run, '[data-new-add]').onclick();
  return payloads(run.sent).filter((p) => p.type === 'add').pop();
}], ["a page's Repeats", () => {
  const run = card();
  pageFor(run, 'n1');
  whenOn(run).open('repeats');
  return run;
}, (run) => {
  whenOn(run).save();
  return whenOn(run).sent().pop();
}]];
for (const [what, open, set] of EVERY_IN) {
  test("a number typed in Every isn't put back by facts, and Set keeps it: " + what, () => {
    const run = open();
    whenOn(run).pickType('weekly');
    const box = typeEvery(run, '3');
    const writes = box.valueWrites;
    const sent = run.sent.length;
    const w1 = mineAt('w1', { title: 'a new row arrives' });
    for (const more of [[w1], [w1, mineAt('w2', { title: 'and another' })]]) {
      run.arrive(facts([TASK, ...more], utcSeat));
      run.text();
      const at = what + ', facts with ' + more.length + ' more';
      assert.ok(one(run, '.repevery') === box, at + ': the same field');
      assert.equal(box.value, '3', at);
      assert.equal(box.valueWrites, writes, at + ': nothing wrote its value');
      assert.ok(run.focused() === box, at + ': the focus');
      assert.equal(run.sent.length, sent, at + ': nothing sent');
    }
    const p = set(run);
    assert.equal(p && p.repeat && p.repeat.rule.every, 3, what + ': ' + JSON.stringify(p));
  });
}

// ---- The page behind, held still ----

test('the page stays locked behind New task as it is typed in, each picker opens and facts arrive, and is let go after', () => {
  const run = loadCard([facts([], utcSeat), GIVING], { ...asYuki, now: WED, instrument: LOCKING });
  run.text();
  one(run, '[data-new-task]').onclick();
  run.text();
  assert.equal(locked(run), true, 'locked while it is open');
  assert.equal(all(run, '.qunder')[0].attrs.inert, '', 'and the list under it is inert');
  typeNew(run, 'pack the tent');
  assert.equal(locked(run), true, 'as it is typed in');
  for (const kind of ['day', 'time', 'repeats', 'for']) {
    pickOpen(run, kind);
    assert.equal(locked(run), true, 'under ' + kind);
    leaveNew(run);
  }
  run.arrive(facts([mineAt('w1', { title: 'a new row arrives' })], utcSeat));
  run.text();
  assert.equal(locked(run), true, 'as facts arrive');
  leaveNew(run);
  assert.equal(run.ev('LOCK.size'), 0, 'let go when it closes');
  assert.deepEqual(JSON.parse(run.ev('JSON.stringify(SCROLLED)')), [[0, 240]], 'at the place it was');
});
test("Time's wheels turn under a wheel, never the page, and a column stays the same node as it's drawn again", () => {
  const run = newDraft();
  pickOpen(run, 'time');
  const col = one(run, '[data-wcol]', (c) => c.dataset.wcol === 'h');
  let stopped = 0;
  col.onwheel({ deltaY: 200, deltaMode: 0, preventDefault: () => { stopped += 1; } });
  run.text();
  assert.equal(stopped, 1, "the wheel's, not the page's");
  assert.ok(one(run, '[data-wcol]', (c) => c.dataset.wcol === 'h') === col, 'the same column, for the rest of a drag');
  assert.notEqual(run.ev('PICKED.at'), '', 'and it turned');
});

// ---- Identity ----

// **The open picker is its kind's** (#1869 step 7): one opened straight
// over another -- New task's, a page's or a field's -- is new nodes, with
// nothing of the last one's left on them (here, where it was scrolled to).
test("a picker opened over another is new nodes: New task's by its kind, a page's by its kind, a field's by its field", () => {
  const run = newDraft();
  pickOpen(run, 'day');
  const day = sheet(run);
  day.scrollTop = 120;
  run.ev('openPicker("time")');
  assert.equal(sheet(run).dataset.pickSheet, 'time');
  assert.ok(sheet(run) !== day, "New task's Time isn't Day's panel");
  assert.equal(sheet(run).scrollTop, undefined, 'nor scrolled as it was');
  const page = card();
  pageFor(page, 'n1');
  whenOn(page).open('day');
  const pday = sheet(page);
  pday.scrollTop = 120;
  page.ev('openPicker("time")');
  assert.equal(sheet(page).dataset.pickSheet, 'time');
  assert.ok(sheet(page) !== pday, "a page's Time isn't Day's pop-up");
  assert.equal(sheet(page).scrollTop, undefined);
  // Two fields of the same kind: a list each.
  const rep = newDraft();
  pickOpen(rep, 'repeats');
  field(rep, 'reptype').onclick();
  one(rep, '[data-field-pick]', (b) => b.dataset.fieldPick === 'monthly', 'picker').onclick();
  one(rep, '[data-rep-mode]', (b) => b.dataset.repMode === 'the').onclick();
  rep.text();
  field(rep, 'repnth').onclick();
  const nth = sheet(rep, 'picker');
  nth.scrollTop = 120;
  rep.ev('openField("repwhat")');
  rep.text();
  assert.ok(sheet(rep, 'picker') !== nth, "Day's list isn't Which's");
  assert.equal(sheet(rep, 'picker').scrollTop, undefined);
  assert.ok(all(rep, '[data-field-pick]', 'picker').some((b) => b.dataset.fieldPick === 'day'), "Day's own rows");
});
// **Back to New task from another tab, it's drawn again** (v1.50 left the
// other tab's list on the screen, New task held as drawn): the sheet over
// the Tasks list, its words as they were.
test('New task, another tab and back: New task again, over the Tasks list, its words kept', () => {
  for (const tab of ['agents', 'jobs', 'ideas']) {
    const run = newDraft();
    typeNew(run, 'buy bread');
    go(run, tab);
    assert.equal(all(run, '.ntitle').length, 0, tab + ': not over ' + tab);
    go(run, 'work');
    assert.equal(one(run, '.ntitle').value, 'buy bread', tab + ' and back: ' + run.text());
    assert.ok(all(run, '.qunder')[0].innerHTML.includes('Nothing to do.'), tab + ': the Tasks list under it, not ' + tab + "'s: " + run.text());
  }
});
test('New task opened again after Add is a new sheet, its fields empty', () => {
  const run = newDraft();
  const box = one(run, '.ntitle');
  typeNew(run, 'buy bread');
  one(run, '[data-new-add]').onclick();
  run.text();
  one(run, '[data-new-task]').onclick();
  const again = one(run, '.ntitle');
  assert.ok(again && again !== box, 'a new title field');
  assert.equal(again.value, '');
  assert.equal(one(run, '.nnote').value, '');
});

// ---- Tapped twice ----

// **The second tap lands on what the first left**: Add sends once; Set,
// None, ×, a row in For, In, a field's row and a pop-up's scrim do what
// one tap does, and nothing throws.
test('each button in New task and its pickers, tapped twice, does what one tap does', () => {
  const run = newDraft([GIVING]);
  typeNew(run, 'pack the tent');
  pickOpen(run, 'day');
  const set = one(run, '[data-set]');
  const quick = one(run, '[data-quick-day]');
  quick.onclick();
  quick.onclick();
  set.onclick();
  set.onclick();
  run.text();
  assert.equal(one(run, '.qdock').dataset.picker, undefined, 'Set closed Day');
  assert.ok(chip(run, 'day').attrs['aria-label'], 'and kept a day');
  pickOpen(run, 'for');
  const sam = one(run, '[data-for-pick]', (b) => b.dataset.forPick === 'person:sam');
  sam.onclick();
  sam.onclick();
  const trip = one(run, '[data-in-pick]', (b) => b.dataset.inPick === 'trip-grp');
  trip.onclick();
  trip.onclick();
  setPick(run);
  assert.equal(chip(run, 'for').attrs['aria-label'], 'For: Sam');
  pickOpen(run, 'repeats');
  field(run, 'reptype').onclick();
  const weekly = one(run, '[data-field-pick]', (b) => b.dataset.fieldPick === 'weekly', 'picker');
  weekly.onclick();
  weekly.onclick();
  assert.equal(field(run, 'reptype').value, 'weekly');
  assert.equal(run.el('picker').innerHTML, '', 'the list closed');
  setPick(run);
  const clear = one(run, '[data-new-clear]');
  const sent = run.sent.length;
  typeNew(run, 'pack the tent');
  const add = one(run, '[data-new-add]');
  add.onclick();
  add.onclick();
  run.text();
  assert.equal(payloads(run.sent.slice(sent)).filter((p) => p.title === 'pack the tent').length, 1, 'Add sends once');
  clear.onclick();
  clear.onclick();
  run.text();
  // × and Add's twice leave a working card: New task opens again.
  one(run, '[data-new-task]').onclick();
  assert.ok(one(run, '.ntitle'), run.text());
});
test("a page's Set, None and scrim, tapped twice, send one change each", () => {
  for (const [what, hook, edits] of [['Set', '[data-set]', 1], ['None', '[data-none]', 1], ['the scrim', '[data-pop-scrim]', 0]]) {
    const run = card();
    pageFor(run, 'n1');
    whenOn(run).open('day');
    if (hook === '[data-set]') one(run, '[data-cal-day]', (b) => b.dataset.calDay === '2026-10-20').onclick();
    const b = one(run, hook);
    const sent = run.sent.length;
    b.onclick({ target: b });
    b.onclick({ target: b });
    run.text();
    assert.equal(payloads(run.sent.slice(sent)).filter((p) => p.action === 'when').length, edits, what);
    assert.equal(sheet(run), undefined, what + ': closed');
  }
});

// ---- Hostile text, and facts that aren't strings ----

test("hostile text in New task is drawn as text, and a person's or a room's name that isn't a string as one", () => {
  const giving = { type: 'giving', people: [{ id: 'sam', name: 42, rooms: [{ conv: 'c1', name: 7 }] },
    { id: 'eve', name: '<img src=x onerror=alert(1)>', rooms: [] }] };
  const run = newDraft([giving]);
  const t = typeNew(run, '<img src=x onerror=alert(1)> tomorrow');
  assert.equal(all(run, '[onerror]').length + all(run, '[src]').length, 0, 'no element from typed text: ' + t);
  assert.ok(unescape(typed(run)).includes('<img src=x onerror=alert(1)> <mark class="dayword">tomorrow</mark>'), typed(run));
  pickOpen(run, 'for');
  const rows = all(run, '[data-for-pick]').map((b) => b.textContent);
  assert.ok(rows.includes('42') && rows.includes('<img src=x onerror=alert(1)>'), rows.join(' | '));
  assert.equal(all(run, '[onerror]').length, 0, 'no element from a name');
  one(run, '[data-for-pick]', (b) => b.dataset.forPick === 'person:sam').onclick();
  assert.ok(all(run, '[data-in-pick]').some((b) => b.textContent === '7'), 'its room, as text');
  setPick(run);
  assert.equal(chip(run, 'for').textContent, '42');
  assert.equal(chip(run, 'for').attrs['aria-label'], 'For: 42');
});
