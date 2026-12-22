// The tasks app's tests for app/parts/34-new-task.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { titleNow, noteNow } from './harness.mjs';
import { onScreen } from './harness.mjs';
import { loadCard, payloads, row, facts } from './harness.mjs';
import { modeTo, openPage, menuOf, deleteOnPage } from './harness.mjs';
import { backFromPage, pageOf, YUKI, asYuki } from './harness.mjs';
import { tap, seat, tabs, lit } from './harness.mjs';
import { go, type, field, shows } from './harness.mjs';
import { WED, utcSeat, mineAt, GIVING } from './harness.mjs';
import { yukisAgents, handable, newDraft, typeNew } from './harness.mjs';
import { pickOpen, pressNew, setPick, leaveNew } from './harness.mjs';
import { clearNew, values, addsSent, addNew } from './harness.mjs';
import { reopen } from './harness.mjs';
import { REPLACED } from './harness.mjs';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
// **New task is a quick-add sheet on the keyboard** (#1333, option D; Yuki,
// 2026-10-30): over the list, which stays in view, dimmed and inert.
test('+ opens New task as a sheet over the list: the caret in its title, the chips and ↑, Work lit', () => {
  const run = loadCard([facts([mineAt('m1', { title: 'call the bank' })], utcSeat)], { ...asYuki, now: WED });
  run.text();
  assert.equal(run.el('list').querySelectorAll('.addbox').length, 0, 'no add field');
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  const t = run.text();
  assert.equal(lit(run), 'tasks', 'the bar, Work lit (#1105): ' + t);
  assert.ok(t.includes('class="qdock" role="dialog" aria-modal="true" aria-label="New task"'), t);
  assert.ok(/<div class="qunder" inert aria-hidden="true">[\s\S]*call the bank[\s\S]*<\/div><div class="qscrim"/.test(t), 'the list under it, inert: ' + t);
  assert.equal(run.el('pills').inert, true, 'Mine | Agents | Others under it too');
  assert.equal(run.el('tabs').inert, true, 'and the bar');
  assert.equal(run.el('list').querySelectorAll('.ntitle').length, 1, t);
  assert.ok(run.focused() && run.focused().dataset.ntitle, 'the caret in the title: ' + JSON.stringify(run.focused() && run.focused().dataset));
  assert.deepEqual(values(run), [['day', 'Day'], ['time', 'Time'], ['repeats', 'Repeats'], ['for', 'Me']]);
  assert.equal(run.el('list').querySelectorAll('[data-new-task]').length, 0, 'no + under the sheet');
  assert.ok(/class="qsend off" data-new-add="1" aria-label="Add"/.test(t), '↑, faint with nothing written: ' + t);
  assert.ok(!t.includes('data-new-cancel') && !t.includes('<h1 class="pt">New task</h1>'), 'no Cancel, no page heading: ' + t);
  const back = leaveNew(run);
  assert.equal(run.el('list').querySelectorAll('[data-new-task]').length, 1, 'back on the list: ' + back);
  assert.ok(!back.includes('aria-label="New task"') && !back.includes('qunder'), back);
  assert.equal(run.el('pills').inert, false);
  assert.equal(run.el('tabs').inert, false);
});
// **A picker takes the keyboard's place** (#1333, option D): under the
// sheet, which stays in view with its chip lit; Repeats grows it to full
// height, as its tall sheet did.
test("a picker opens in the keyboard's place under the sheet, its chip lit; Repeats grows it to full height", () => {
  const run = newDraft();
  typeNew(run, 'call the dentist');
  let t = pickOpen(run, 'day');
  assert.ok(t.includes('class="qdock" role="dialog" aria-modal="true" aria-label="New task" data-picker="day"'), t);
  assert.ok(t.includes('class="qpanel"') && !t.includes('class="scrim pop"'), "in the keyboard's place, not a pop-up: " + t);
  assert.ok(t.indexOf('class="qsheet"') < t.indexOf('class="qpanel"'), 'under the sheet: ' + t);
  assert.ok(titleNow(run) === 'call the dentist', 'the task stays in view: ' + t);
  assert.ok(/data-pick="day"[^>]* aria-expanded="true"/.test(t) && /data-pick="time"[^>]* aria-expanded="false"/.test(t), 'its chip lit: ' + t);
  assert.ok(/class="qsend off"/.test(t), '↑ waits for Set: ' + t);
  setPick(run);
  t = run.text();
  assert.ok(!t.includes('qpanel') && /class="qsend" data-new-add/.test(t), t);
  t = pickOpen(run, 'repeats');
  assert.ok(t.includes('class="qdock tall"') && t.includes('data-picker="repeats"'), 'Repeats grows the sheet: ' + t);
  setPick(run);
  assert.ok(run.text().includes('class="qdock" role="dialog"'), 'and Set shrinks it back');
});
// **Day's quick picks** (#1333, the mockups): Today, Tomorrow and Next week
// -- the coming Monday -- over the month.
test("Day's quick picks: Today, Tomorrow and Next week, the coming Monday, picked as a day in the month is", () => {
  const run = newDraft();
  let t = pickOpen(run, 'day');
  assert.deepEqual(run.el('list').querySelectorAll('[data-quick-day]').map((b) => b.dataset.quickDay), ['2026-10-14', '2026-10-15', '2026-10-19']);
  assert.ok(t.includes('>Today</button>') && t.includes('>Tomorrow</button>') && t.includes('>Next week</button>'), t);
  assert.ok(t.indexOf('data-quick-day') < t.indexOf('class="calhead"'), 'over the month: ' + t);
  pressNew(run, 'quick-day', 'quickDay', '2026-10-19');
  t = run.text();
  assert.ok(/data-quick-day="2026-10-19" aria-pressed="true"/.test(t) && /data-quick-day="2026-10-14" aria-pressed="false"/.test(t), t);
  assert.ok(/class="cday on[^"]*" data-cal-day="2026-10-19"/.test(t), 'filled in the month too: ' + t);
  const chip = run.el('list').querySelectorAll('[data-pick]').find((b) => b.dataset.pick === 'day');
  assert.deepEqual([chip.className, chip.attrs['aria-label'], chip.attrs['aria-expanded']], ['qc', 'Day: Mon 19', 'true'],
    'its chip, lit, says what Set would keep: ' + t);
  setPick(run);
  assert.deepEqual(values(run)[0], ['day', 'Mon 19']);
  // On a Friday, Next week is Monday the 2nd, in the next month, which the month shows.
  const fri = newDraft([], { now: Date.UTC(2026, 9, 30, 12, 0) });
  pickOpen(fri, 'day');
  pressNew(fri, 'quick-day', 'quickDay', '2026-11-02');
  assert.ok(fri.text().includes('November 2026'), fri.text());
  assert.deepEqual(['2026-10-19', '2026-10-18', '2026-10-30'].map((d) => run.ev('nextWeekDay("' + d + '")')), ['2026-10-26', '2026-10-19', '2026-11-02'],
    'a Monday is a week on; a Sunday, tomorrow');
});
// **Leaving New task** (#1333, option D): no Cancel. A tap outside, a swipe
// down or Escape closes it; its words wait for the next +, with a dot on +,
// as another icon keeps them (#1105). × starts over.
test('a tap outside keeps a draft with words for the next +, a dot on +; empty, it just closes; × starts over', () => {
  const run = newDraft();
  let t = leaveNew(run);
  assert.ok(!t.includes('class="dot"') && t.includes('aria-label="Add a task"'), 'empty, it just closes: ' + t);
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  t = run.text();
  assert.ok(/data-new-clear="1" aria-label="Clear this task" hidden/.test(t), 'no × with nothing written: ' + t);
  typeNew(run, 'call the dentist');
  pickOpen(run, 'day');
  pressNew(run, 'quick-day', 'quickDay', '2026-10-15');
  setPick(run);
  assert.ok(/data-new-clear="1" aria-label="Clear this task">/.test(run.text()), '× once something is written: ' + run.text());
  t = leaveNew(run);
  assert.ok(t.includes('class="dot"') && t.includes('aria-label="Add a task, a draft waiting"'), 'the dot on +: ' + t);
  assert.equal(addsSent(run).length, 0, 'nothing sent');
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  t = run.text();
  assert.ok(titleNow(run) === 'call the dentist', 'the draft again: ' + t);
  assert.deepEqual(values(run)[0], ['day', 'Thu 15'], 'its values too');
  assert.ok(run.focused() && run.focused().dataset.ntitle, 'the caret in its title');
  t = clearNew(run);
  assert.ok(t.includes('aria-label="New task"') && t.includes('aria-label="What needs doing" placeholder="What needs doing"></textarea>'), 'cleared, still open: ' + t);
  assert.deepEqual(values(run)[0], ['day', 'Day'], 'its values too');
  assert.ok(run.focused() && run.focused().dataset.ntitle, 'the caret back in the title');
  t = leaveNew(run);
  assert.ok(!t.includes('class="dot"'), 'nothing kept: ' + t);
  // Add is done with a kept draft.
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  typeNew(run, 'buy milk');
  leaveNew(run);
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  run.text();
  t = addNew(run);
  assert.ok(!t.includes('class="dot"'), 'Add clears the dot: ' + t);
});
test('a swipe down the sheet closes it as a tap outside does; a short one, or one from the title, does not', () => {
  const run = newDraft();
  typeNew(run, 'call the dentist');
  const swipe = (from, to, tagName = 'DIV') => {
    const s = run.el('list').querySelectorAll('.qsheet')[0];
    s.onpointerdown({ clientY: from, target: { tagName }, pointerId: 1, isPrimary: true });
    s.onpointermove({ clientY: to });
    s.onpointerup({ clientY: to });
    return run.text();
  };
  assert.ok(swipe(300, 330).includes('aria-label="New task"'), 'a short one springs back');
  assert.ok(swipe(300, 420, 'TEXTAREA').includes('aria-label="New task"'), "one from the title is the field's");
  const t = swipe(300, 420);
  assert.ok(!t.includes('aria-label="New task"') && t.includes('class="dot"'), 'closed, the draft kept: ' + t);
});
// **On the keyboard** (#1333): the sheet's bottom is the gap the keyboard
// leaves under the visual viewport -- iOS's webview keeps its layout
// height and shrinks only that; Android's resizes itself, and leaves none.
test('the sheet sits on the keyboard: the gap under the visual viewport, followed as it moves', () => {
  const kb = 'window.innerHeight = 800; window.KB_SET = {}; window.KB_ON = {};' +
    'document.documentElement = { style: { setProperty: (k, v) => { window.KB_SET[k] = v; } } };' +
    'window.visualViewport = { height: 800, offsetTop: 0, addEventListener: (t, f) => { window.KB_ON[t] = f; } };';
  const run = newDraft([], { instrument: kb });
  assert.equal(run.ev('KB_SET["--kb"]'), '0px', 'no keyboard, no gap');
  assert.ok(run.ev('typeof KB_ON.resize') === 'function' && run.ev('typeof KB_ON.scroll') === 'function', 'it follows the viewport');
  run.ev('visualViewport.height = 500; visualViewport.offsetTop = 40; KB_ON.resize()');
  assert.equal(run.ev('KB_SET["--kb"]'), '260px', 'iOS: the keyboard under the visual viewport');
  run.ev('window.innerHeight = 500; visualViewport.offsetTop = 0; KB_ON.resize()');
  assert.equal(run.ev('KB_SET["--kb"]'), '0px', 'Android: the webview resized itself');
});
// **The Repeats chip** (#1333, the mockups): short, as "Weekly"; its label
// and the Repeats picker say it whole.
test('the Repeats chip says a repeat short, and its label says it whole', () => {
  const run = newDraft();
  const short = (rule) => run.ev('repeatShort(' + JSON.stringify(rule) + ')');
  assert.deepEqual([
    { type: 'daily', every: 1 }, { type: 'daily', every: 3 }, { type: 'weekly', every: 1, days: ['sat'] },
    { type: 'weekly', every: 2, days: ['mon', 'thu'] }, { type: 'monthly', every: 1, on: { each: [3] } }, { type: 'monthly', every: 6, on: { each: [3] } },
  ].map(short), ['Daily', 'Every 3 days', 'Weekly', 'Every 2 weeks', 'Monthly', 'Every 6 months']);
});
test('+ is on every list of a seat card, and not on a group card', () => {
  const run = loadCard([facts([], utcSeat)], { ...asYuki, now: WED });
  for (const mode of ['mine', 'agents', 'others']) {
    modeTo(run, mode);
    assert.equal(run.el('list').querySelectorAll('[data-new-task]').length, 1, mode);
  }
  const group = loadCard([facts([], YUKI)], asYuki);
  group.text();
  assert.equal(group.el('list').querySelectorAll('[data-new-task]').length, 0);
});
test('a draft survives new facts, its picker open', () => {
  const run = newDraft();
  typeNew(run, 'buy firewood');
  pickOpen(run, 'day');
  run.arrive(facts([], utcSeat));
  const t = run.text();
  assert.ok(titleNow(run) === 'buy firewood' && t.includes('data-picker="day"'), t);
  assert.equal(lit(run), 'tasks', t);
});
test('Add sends the title alone for Me, and goes back to the list', () => {
  const run = newDraft();
  typeNew(run, '  buy milk ');
  const t = addNew(run);
  assert.deepEqual(addsSent(run), [{ type: 'add', title: 'buy milk', self: 'yukis-hash' }]);
  assert.equal(run.el('list').querySelectorAll('[data-new-task]').length, 1, 'the list again: ' + t);
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  assert.ok(run.text().includes('></textarea>'), 'a new draft is empty: ' + run.text());
});
test('Add with nothing written sends nothing and says so', () => {
  const run = newDraft();
  typeNew(run, '   ');
  const t = addNew(run);
  assert.equal(addsSent(run).length, 0);
  assert.ok(t.includes('Write what needs doing.') && t.includes('data-new-add'), t);
});
test('Add sends the day, the time, the zone, the repeat and an agent to give it to', () => {
  const run = newDraft([yukisAgents], { deviceZone: 'Europe/Paris' });
  typeNew(run, 'buy firewood');
  pickOpen(run, 'day');
  pressNew(run, 'cal-day', 'calDay', '2026-10-16');
  setPick(run);
  pickOpen(run, 'time');
  pressNew(run, 'wheel', 'wheel', 'h:3');
  setPick(run);
  pickOpen(run, 'repeats');
  const type = run.el('list').querySelectorAll('.reptype')[0];
  type.value = 'weekly';
  type.onchange();
  setPick(run);
  pickOpen(run, 'for');
  pressNew(run, 'for-pick', 'forPick', 'agent:j2');
  setPick(run);
  addNew(run);
  assert.deepEqual(addsSent(run), [{
    type: 'add', title: 'buy firewood', due: { day: '2026-10-16', at: '15:00' }, zone: 'Europe/Paris',
    repeat: { rule: { type: 'weekly', every: 1, days: ['fri'] } }, agent: 'j2', self: 'yukis-hash',
  }]);
});
test('Add gives a task to someone, in a chat or just you two', () => {
  const run = newDraft([GIVING]);
  typeNew(run, 'pack the first-aid kit');
  pickOpen(run, 'for');
  pressNew(run, 'for-pick', 'forPick', 'person:sam');
  setPick(run);
  addNew(run);
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  run.text();
  typeNew(run, 'bring the tent');
  pickOpen(run, 'for');
  pressNew(run, 'for-pick', 'forPick', 'person:mia');
  pressNew(run, 'in-pick', 'inPick', 'us');
  setPick(run);
  addNew(run);
  assert.deepEqual(addsSent(run), [
    { type: 'add', title: 'pack the first-aid kit', for: 'sam', in: 'trip-grp', self: 'yukis-hash' },
    { type: 'add', title: 'bring the tent', for: 'mia', in: 'us', self: 'yukis-hash' },
  ]);
});
test('a repeat or a time with no day is sent with today', () => {
  const run = newDraft();
  typeNew(run, 'water the plants');
  run.ev('NEW.repeat = { rule: { type: "daily", every: 1 } }');
  addNew(run);
  assert.deepEqual(addsSent(run)[0].due, { day: '2026-10-14' });
});
test('a day word leaves the title on Add, with an "on" before it', () => {
  const cases = [
    ['buy firewood tomorrow', 'buy firewood', '2026-10-15'],
    ['Call mom on Friday', 'Call mom', '2026-10-16'],
    ['send the forms WED', 'send the forms', '2026-10-21'],
    ['today: pay rent', 'pay rent', '2026-10-14'],
    ['Call mom Friday.', 'Call mom.', '2026-10-16'],
    ['Lemon Friday', 'Lemon', '2026-10-16'],
  ];
  for (const [title, sent, day] of cases) {
    const run = newDraft();
    typeNew(run, title);
    addNew(run);
    const p = addsSent(run).pop();
    assert.equal(p.title, sent, title);
    assert.equal(p.due.day, day, title);
  }
});
test('a day picked by hand keeps the word in the title on Add', () => {
  const run = newDraft();
  typeNew(run, 'buy firewood tomorrow');
  pickOpen(run, 'day');
  pressNew(run, 'cal-day', 'calDay', '2026-10-17');
  setPick(run);
  addNew(run);
  const p = addsSent(run).pop();
  assert.equal(p.title, 'buy firewood tomorrow');
  assert.equal(p.due.day, '2026-10-17');
});
test('a refused add opens its draft again, saying why', () => {
  const run = newDraft([GIVING]);
  typeNew(run, 'a title the harness finds too long');
  pickOpen(run, 'for');
  pressNew(run, 'for-pick', 'forPick', 'person:sam');
  setPick(run);
  addNew(run);
  run.arrive({ type: 'refused', to: 'yuki', row: 'add', text: "A task's title is one line of at most 300 characters." });
  const t = run.text();
  assert.ok(t.includes('at most 300 characters') && titleNow(run) === 'a title the harness finds too long', t);
  assert.deepEqual(values(run).slice(3), [['for', 'Sam'], ['in', 'Trip']]);
  const replayed = loadCard([facts([], utcSeat), { type: 'refused', to: 'yuki', row: 'add', text: 'old news' }], { ...asYuki, now: WED });
  assert.ok(!replayed.text().includes('old news') && !replayed.text().includes('data-new-add'), 'an old refusal opens nothing');
});
test('a group card has no + and no New task', () => {
  const group = loadCard([facts([], YUKI)], asYuki);
  group.text();
  assert.equal(group.el('list').querySelectorAll('[data-new-task]').length, 0);
  assert.ok(!group.text().includes('data-new-add'), group.text());
});
// **New task's first note** (#1075, board 2a): the Notes box.
test("New task has an Add a note line under its title, and its words go as the task's first note", () => {
  const run = newDraft();
  const t = run.text();
  assert.ok(/<\/div><textarea class="nnote" data-nnote="1" rows="1" placeholder="Add a note"/.test(t), t);
  typeNew(run, 'buy firewood');
  addNew(run);
  assert.equal(addsSent(run).pop().note, undefined, 'no words, no note');
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  run.text();
  typeNew(run, 'buy firewood');
  const box = run.el('list').querySelectorAll('.nnote')[0];
  box.value = '  the dry kind ';
  box.oninput();
  addNew(run);
  assert.equal(addsSent(run).pop().note, 'the dry kind');
  run.arrive({ type: 'refused', to: 'yuki', row: 'add', text: 'Not now.' });
  assert.ok(noteNow(run) === '  the dry kind ', 'a refused draft keeps its note: ' + run.text());
});
test("a first note past 500 characters is said on New task, and nothing is sent", () => {
  const run = newDraft();
  typeNew(run, 'buy firewood');
  const box = run.el('list').querySelectorAll('.nnote')[0];
  box.value = 'x'.repeat(501);
  box.oninput();
  const t = addNew(run);
  assert.equal(addsSent(run).length, 0);
  assert.ok(t.includes('A note is at most 500 characters; this one is 501.') && t.includes('data-new-add'), t);
});
test('a page a link opens is a full page from its first paint, the bar under it', () => {
  const run = loadCard([facts([mineAt('t1', { title: 'call the bank' })], utcSeat)], { ...asYuki, now: WED, hash: '#row-t1' });
  run.text();
  assert.ok(pageOf(run).includes('call the bank'), run.text());
  assert.equal(lit(run), 'tasks', run.el('tabs').innerHTML);
});
test("⋯ Delete: your own item's delete, your agent's task's cancel, and none when there's nothing to delete", () => {
  const rows = [
    mineAt('m1', { title: 'call the bank' }),
    row('a1', { kind: 'agent', from: 'yuki', fromName: 'Yuki', to: 'j1', toName: 'j1', title: 'tidy the plan', legal: ['cancel'] }),
    mineAt('d1', { title: 'done one', state: 'closed', legal: ['reopen'] }),
  ];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'm1');
  assert.equal(menuOf(run), 'delete');
  deleteOnPage(run);
  assert.deepEqual(payloads(run.sent).pop(), { type: 'act', id: 'm1', action: 'delete', to: null, self: 'yukis-hash', note: '' });
  assert.equal(pageOf(run), '', 'Delete closes the page');
  modeTo(run, 'agents');
  openPage(run, 'a1');
  assert.equal(menuOf(run), 'cancel');
  backFromPage(run);
  modeTo(run, 'mine');
  run.ev('FOLDS.add("done")');
  openPage(run, 'd1');
  assert.equal(menuOf(run), null, 'nothing to delete');
});
test('For is text while an agent works it', () => {
  const r = handable('h3', { with: { agent: 'j2', agentName: 'Du - j2', state: 'claimed', since: 1790000000 } });
  const run = loadCard([facts([r], utcSeat), yukisAgents], { ...asYuki, now: WED });
  modeTo(run, 'agents');
  const t = openPage(run, 'h3');
  assert.ok(t.includes('data-pvalue="for" disabled') && t.includes('aria-label="For: Du - j2"'), t);
});
// **Time's wheels scroll** (#1907; Yuki, 2026-11-22): a mouse wheel or
// trackpad over a column moves it a step, a drag a step a cell, and the
// arrow keys; a tap still picks. A wheel over it never reaches the page.
const wheelCol = (run, key) => run.el('list').querySelectorAll('.wcol').find((c) => c.dataset.wcol === key);
const picked = (run, key) => {
  const t = run.text();
  const m = new RegExp('class="wcell w0" data-wheel="' + key + ':([^"]*)"').exec(t);
  return m && m[1];
};
const notch = (run, key, deltaY, extra = {}) => {
  let prevented = 0;
  wheelCol(run, key).onwheel({ deltaY, deltaMode: 0, preventDefault: () => { prevented += 1; }, ...extra });
  return prevented;
};
test('a wheel notch over a column moves its pick one step, and never reaches the page', () => {
  const run = newDraft();
  pickOpen(run, 'time');
  // Opened with no time: 1:00 PM.
  assert.deepEqual(['h', 'm', 'p'].map((k) => picked(run, k)), ['1', '0', 'PM']);
  assert.equal(notch(run, 'h', 100), 1, 'the wheel is its own: the page behind is not scrolled');
  assert.equal(picked(run, 'h'), '2', 'down is the next hour');
  notch(run, 'h', -100);
  notch(run, 'h', -100);
  assert.equal(picked(run, 'h'), '12', 'up is the one before, round the clock');
  notch(run, 'm', 100);
  assert.equal(picked(run, 'm'), '5', 'minutes go by five');
  notch(run, 'm', -100);
  notch(run, 'm', -100);
  assert.equal(picked(run, 'm'), '55');
  assert.equal(picked(run, 'h'), '12', 'the hour stays where it was');
  notch(run, 'p', 100);
  assert.equal(picked(run, 'p'), 'AM', 'AM and PM toggle');
  notch(run, 'p', -100);
  assert.equal(picked(run, 'p'), 'PM');
  setPick(run);
  assert.deepEqual(values(run)[1], ['time', '12:55 PM'], 'Set keeps what the wheels say');
});
test('a trackpad sends small deltas: a step for each 40 pixels, in a line, and a line of text is a step', () => {
  const run = newDraft();
  pickOpen(run, 'time');
  for (let i = 0; i < 3; i += 1) notch(run, 'h', 10);
  assert.equal(picked(run, 'h'), '1', '30 pixels is not a step');
  notch(run, 'h', 10);
  assert.equal(picked(run, 'h'), '2');
  notch(run, 'h', 25);
  notch(run, 'h', -25);
  assert.equal(picked(run, 'h'), '2', 'turning back drops what was gathered');
  notch(run, 'h', 3, { deltaMode: 1 });
  assert.equal(picked(run, 'h'), '3', 'a mouse that scrolls by lines');
  assert.equal(notch(run, 'h', 0), 1, 'a sideways nudge is still not the page');
  assert.equal(picked(run, 'h'), '3');
});
test('a drag on a column steps once for every 34 pixels, down for the earlier, and is not a tap', () => {
  const run = newDraft();
  pickOpen(run, 'time');
  const list = run.el('list');
  const drag = (key, from, ...to) => {
    wheelCol(run, key).onpointerdown({ clientY: from, pointerId: 4, isPrimary: true, button: 0, target: wheelCol(run, key) });
    for (const y of to) {
      list.onpointermove({ clientY: y, pointerId: 4 });
      run.text();
    }
    list.onpointerup({ clientY: to[to.length - 1], pointerId: 4 });
    return run.text();
  };
  drag('h', 300, 330);
  assert.equal(picked(run, 'h'), '1', 'a short drag is not a step');
  drag('h', 300, 333);
  assert.equal(picked(run, 'h'), '1', '33 pixels is not a cell');
  drag('h', 300, 266);
  assert.equal(picked(run, 'h'), '2', 'a cell up is the next');
  drag('h', 300, 300 - 34 * 3 - 5);
  assert.equal(picked(run, 'h'), '5', 'three cells more, in one drag, through redraws');
  drag('h', 300, 334, 368);
  assert.equal(picked(run, 'h'), '3', 'two cells down are the two before');
  drag('m', 300, 300 + 34);
  assert.equal(picked(run, 'm'), '55');
  // The tap that ends a drag picks nothing more.
  const cell = onScreen(run, '[data-wheel]').find((b) => b.dataset.wheel === 'h:5');
  assert.ok(cell, 'two cells away is drawn');
  cell.onclick();
  assert.equal(picked(run, 'h'), '3', 'the click after a drag is the drag\'s');
  onScreen(run, '[data-wheel]').find((b) => b.dataset.wheel === 'h:5').onclick();
  assert.equal(picked(run, 'h'), '5', 'a tap of its own picks');
});
test('the arrow keys on a focused column move it, and the column keeps the focus', () => {
  const run = newDraft();
  pickOpen(run, 'time');
  assert.equal(wheelCol(run, 'h').attrs.tabindex, '0', 'a column can be focused');
  let prevented = 0;
  const key = (k) => wheelCol(run, 'h').onkeydown({ key: k, preventDefault: () => { prevented += 1; } });
  key('ArrowDown');
  assert.equal(picked(run, 'h'), '2');
  assert.equal(run.focused() && run.focused().dataset.wcol, 'h', 'still on the hour');
  key('ArrowUp');
  key('ArrowUp');
  assert.equal(picked(run, 'h'), '12');
  assert.equal(prevented, 3, 'an arrow is the column\'s, not the page\'s');
  key('Tab');
  assert.equal(prevented, 3, 'other keys go on as they were');
});
test('a tap on a cell still picks it', () => {
  const run = newDraft();
  pickOpen(run, 'time');
  pressNew(run, 'wheel', 'wheel', 'h:3');
  assert.equal(picked(run, 'h'), '3');
});
// **Nothing behind New task scrolls while it's open** (#1907): the page is
// locked where it was, and let go where it was when New task closes.
test('the page behind New task is locked while it is open, and let go at the place it was', () => {
  const scroll = 'window.LOCK = new Set(); window.SCROLLED = []; window.scrollX = 0; window.scrollY = 240;' +
    'window.scrollTo = (x, y) => { window.SCROLLED.push([x, y]); };' +
    'document.documentElement = { style: { setProperty() {} }, classList: { add: (c) => LOCK.add(c), remove: (c) => LOCK.delete(c) } };';
  const run = loadCard([facts([], utcSeat)], { ...asYuki, now: WED, instrument: scroll });
  run.text();
  assert.equal(run.ev('LOCK.size'), 0, 'free before New task');
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  run.text();
  assert.equal(run.ev('LOCK.has("qopen")'), true, 'locked while it is open');
  pickOpen(run, 'time');
  assert.equal(run.ev('LOCK.has("qopen")'), true, 'and under a picker');
  assert.equal(run.ev('SCROLLED.length'), 0);
  setPick(run);
  assert.equal(run.ev('LOCK.has("qopen")'), true, 'and when the picker closes');
  leaveNew(run);
  assert.equal(run.ev('LOCK.size'), 0, 'let go when it closes');
  assert.deepEqual(JSON.parse(run.ev('JSON.stringify(SCROLLED)')), [[0, 240]], 'at the place it was');
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  run.text();
  assert.equal(run.ev('LOCK.has("qopen")'), true, 'locked again');
  run.ev('window.scrollY = 500');
  leaveNew(run);
  assert.deepEqual(JSON.parse(run.ev('JSON.stringify(SCROLLED[1])')), [0, 240], 'the place it was when it opened');
});
// **Every way out of New task lets the page go** (#1907, j2's review): not
// only closing it. A screen that isn't New task is never drawn locked.
const LOCKING = 'window.LOCK = new Set(); window.SCROLLED = []; window.scrollX = 0; window.scrollY = 240;' +
  'window.scrollTo = (x, y) => { window.SCROLLED.push([x, y]); };' +
  'document.documentElement = { style: { setProperty() {} }, classList: { add: (c) => LOCK.add(c), remove: (c) => LOCK.delete(c) } };';
const openLocked = () => {
  const run = loadCard([facts([], utcSeat)], { ...asYuki, now: WED, instrument: LOCKING });
  run.text();
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  run.text();
  assert.equal(run.ev('LOCK.has("qopen")'), true, 'locked while New task is open');
  return run;
};
test('a link or the back button to another tab lets the page go, and back to New task locks it again', () => {
  for (const tab of ['jobs', 'agents', 'ideas', 'setup']) {
    const run = openLocked();
    go(run, tab);
    assert.equal(run.ev('LOCK.has("qopen")'), false, tab + ' draws scrollable');
    // Let go at the place it was, then the other tab at its top (#2338).
    assert.deepEqual(JSON.parse(run.ev('JSON.stringify(SCROLLED)')), [[0, 240], [0, 0]], tab + ': at the place it was, then the top');
  }
  const run = openLocked();
  go(run, 'work');
  assert.equal(run.ev('LOCK.has("qopen")'), true, 'New task is still the screen');
});
test('the screens that replace New task let the page go: the replaced card, and a request', () => {
  const replaced = openLocked();
  replaced.arrive(REPLACED);
  replaced.text();
  assert.equal(replaced.ev('LOCK.has("qopen")'), false, 'the replaced card');
  const approve = openLocked();
  go(approve, 'approve-t5');
  assert.equal(approve.ev('LOCK.has("qopen")'), false, 'a request\'s screen');
});
test('the Work tab icon in the tab bar lets the page go too', () => {
  const run = openLocked();
  run.el('tabs').querySelectorAll('[data-tab]').find((b) => b.dataset.tab === 'jobs').onclick();
  run.text();
  assert.equal(run.ev('LOCK.has("qopen")'), false, 'another icon');
});
// The page's CSS: the sheet and its panels don't chain a scroll to the page,
// the wheels take their own drag, and the page is locked (`qopen`).
test('the card styles the lock, the contained scroll and the wheels\' own drag', () => {
  const css = readFileSync(path.join(path.dirname(fileURLToPath(import.meta.url)), '../app/index.html'), 'utf8');
  const rule = (sel) => {
    const m = css.match(new RegExp('(?:^|\\n)' + sel.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + ' \\{([^}]*)\\}'));
    return m ? m[1] : '';
  };
  assert.match(rule('html.qopen, html.qopen body'), /overflow:\s*hidden/);
  assert.match(rule('.qdock'), /overscroll-behavior:\s*contain/);
  assert.match(rule('.qpanel'), /overscroll-behavior:\s*contain/);
  assert.match(rule('.qscrim'), /touch-action:\s*none/);
  assert.match(rule('.wcol'), /touch-action:\s*none/);
  assert.match(rule('.qchips'), /touch-action:\s*pan-x/, 'the chips still pan sideways');
  assert.match(rule('.qsheet'), /touch-action:\s*none/, 'and the sheet is still swiped');
});
