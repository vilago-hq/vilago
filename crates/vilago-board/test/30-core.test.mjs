// The tasks app's tests for app/parts/30-core.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { titleNow } from './harness.mjs';
import { fieldValue, drawnFor } from './harness.mjs';
import { onScreen } from './harness.mjs';
import { choicesOf } from './harness.mjs';
import { here, GROUP_HTML, html, SCRIPT_RE } from './harness.mjs';
import { EX, AEX, unescape, loadCard } from './harness.mjs';
import { payloads, row, facts, buttons } from './harness.mjs';
import { sectionOf, modeTo, workHeading, agentRow } from './harness.mjs';
import { openPage, writeAnswer, decideOnPage, giving } from './harness.mjs';
import { menuOf, deleteOnPage, lineOf, backFromPage } from './harness.mjs';
import { pageOf, YUKI, asYuki, tap } from './harness.mjs';
import { seat, tabs, openTab, lit } from './harness.mjs';
import { go, type, yukisSeat, press } from './harness.mjs';
import { sets, created, answer, opened } from './harness.mjs';
import { setupCard, approveCard, field, saved } from './harness.mjs';
import { shows, ownSeat, LIVE_PERSONS, decision } from './harness.mjs';
import { tapPlain, WED, utcSeat, dueOn } from './harness.mjs';
import { mineAt, whenOn, GIVING, yukisAgents } from './harness.mjs';
import { newDraft, typeNew, pickOpen, pressNew } from './harness.mjs';
import { setPick, leaveNew, dropNew, values } from './harness.mjs';
import { typed, addsSent, addNew, notesOf } from './harness.mjs';
import { typeNote, addNote, keyDown, reopen } from './harness.mjs';
import { COPY_KEY, noEcho, pendingCount, NOW_S } from './harness.mjs';
import { sectionOfTitle, pontoCard, sshConn } from './harness.mjs';
// **The Tasks tab's controls stay on the Tasks tab** (v0.18): the sub line
// and the filters are hidden on Agents and Setup, after Tasks has drawn them
// as well as before; and `hidden` wins over the `display` their own rule
// sets, which it did not in v0.17.
test("the Work tab's scope switch is hidden on People and Agents and on Setup, and each tab has its heading", () => {
  const run = setupCard('');
  run.text();
  const scopeShown = () => !run.el('pills').hidden;
  assert.ok(scopeShown());
  assert.ok(run.el('pills').innerHTML.includes('data-mode'), 'Work drew its switch');
  for (const [tab, head] of [['agents', 'People and Agents'], ['setup', 'Setup']]) {
    openTab(run, tab);
    run.text();
    assert.ok(!scopeShown(), tab);
    assert.equal(run.el('sub').textContent, head);
  }
  openTab(run, 'tasks');
  run.text();
  assert.ok(scopeShown());
  assert.equal(workHeading(run), 'Work');
  const css = html.match(/<style>([\s\S]*?)<\/style>/)[1];
  assert.match(css, /\[hidden\]\s*\{\s*display:\s*none\s*!important;?\s*\}/, 'hidden must beat a rule that sets display');
});
// **The bar on every page** (#1105, Yuki 2026-10-18): an icon goes to its
// tab's top; New task's draft is kept for the next +, and Cancel drops it.
test("another icon leaves New task and keeps its draft for the next +", () => {
  const run = newDraft();
  typeNew(run, 'buy firewood');
  openTab(run, 'agents');
  let t = run.text();
  assert.ok(!t.includes('<h1 class="pt">New task</h1>'), t);
  openTab(run, 'tasks');
  t = run.text();
  assert.ok(!t.includes('<h1 class="pt">New task</h1>'), 'Work shows its list: ' + t);
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  assert.ok(titleNow(run) === 'buy firewood', 'the draft was kept: ' + run.text());
  dropNew(run);
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  assert.ok(titleNow(run) !== 'buy firewood', '× drops it');
});
// The final review's fixes (#1105).
test("a draft kept with a picker open opens again without it", () => {
  const run = newDraft();
  typeNew(run, 'buy firewood');
  pickOpen(run, 'day');
  openTab(run, 'agents');
  openTab(run, 'tasks');
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  const t = run.text();
  assert.ok(titleNow(run) === 'buy firewood' && !t.includes('data-picker="day"'), t);
});
test("a refusal doesn't open over a kept draft, and the kept draft survives it", () => {
  const run = loadCard([facts([], utcSeat)], { ...asYuki, now: WED });
  run.text();
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  typeNew(run, 'a first task');
  addNew(run);
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  typeNew(run, 'a second task');
  openTab(run, 'agents');
  run.arrive({ type: 'refused', to: 'yuki', row: 'add', text: 'Not this one.' });
  openTab(run, 'tasks');
  let t = run.text();
  assert.ok(titleNow(run) !== 'a first task', 'the refusal opened over the kept draft: ' + t);
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  t = run.text();
  assert.ok(titleNow(run) === 'a second task', 'the kept draft: ' + t);
  dropNew(run);
  t = run.text();
  assert.ok(titleNow(run) === 'a first task' && t.includes('Not this one.'), 'then the refusal: ' + t);
});
test("the confirm screen keeps the bar, Work lit", () => {
  const run = approveCard([], '#confirm-installs-13', { confirms: [AEX.confirm] });
  run.text();
  assert.equal(lit(run), 'tasks', run.el('tabs').innerHTML);
});
test("Work's icon on a task's page goes back to the list", () => {
  const run = loadCard([facts([mineAt('t1', { title: 'call the bank' })], utcSeat)], { ...asYuki, now: WED, hash: '#row-t1' });
  run.text();
  assert.ok(pageOf(run).includes('call the bank'), run.text());
  openTab(run, 'tasks');
  assert.equal(run.el('list').querySelectorAll('[data-new-task]').length, 1, 'back on the list: ' + run.text());
});
test("a group card still has no bar", () => {
  const group = loadCard([facts([], YUKI)], asYuki);
  group.text();
  assert.equal(group.el('tabs').innerHTML, '');
});
test('Day: a month to tap a day in, Set keeps it, and No date clears it', () => {
  const run = newDraft();
  let t = pickOpen(run, 'day');
  assert.ok(t.includes('data-picker="day"') && t.includes('October 2026'), t);
  assert.ok(t.includes('No date · Someday'), t);
  assert.ok(/class="cday on" data-cal-day="2026-10-14"/.test(t), 'today starts selected');
  assert.ok(t.includes('data-quick-day="2026-10-14" aria-pressed="true"'), 'Today is pressed');
  pressNew(run, 'cal-day', 'calDay', '2026-10-16');
  t = run.text();
  assert.ok(/class="cday on[^"]*" data-cal-day="2026-10-16"/.test(t), 'the pick filled: ' + t);
  assert.ok(/class="cday today[^"]*" data-cal-day="2026-10-14"/.test(t), 'today outlined: ' + t);
  assert.deepEqual(values(run)[0], ['day', 'Fri 16'], 'its chip says what Set would keep (#1333)');
  setPick(run);
  assert.ok(!run.text().includes('data-picker'), 'Set closes it');
  assert.deepEqual(values(run)[0], ['day', 'Fri 16']);
  pickOpen(run, 'day');
  pressNew(run, 'cal-month', 'calMonth', '1');
  assert.ok(run.text().includes('November 2026') && run.text().includes('data-cal-day="2026-11-30"'), run.text());
  onScreen(run, '[data-none]')[0].onclick();
  assert.ok(!run.text().includes('data-picker'), 'No date closes it');
  assert.deepEqual(values(run)[0], ['day', 'Day']);
});
// Five minutes into Thursday in the person's zone, still Wednesday on the device (#2335).
const tokyoSeat = { ...utcSeat, zone: 'Asia/Tokyo' };
const justAfterMidnight = { now: Date.UTC(2026, 9, 14, 15, 5), deviceZone: 'UTC' };
test('Day defaults to today on New task and Set keeps it even if the title changes', () => {
  const run = newDraft([facts([], tokyoSeat)], justAfterMidnight);
  pickOpen(run, 'day');
  leaveNew(run);
  assert.equal(run.ev('NEW.day'), '');
  typeNew(run, 'Friday');
  assert.equal(run.ev('NEW.day'), '2026-10-16');
  assert.ok(pickOpen(run, 'day').includes('class="cday on" data-cal-day="2026-10-16"'));
  setPick(run);
  typeNew(run, '');
  assert.equal(run.ev('NEW.day'), '');
  pickOpen(run, 'day');
  setPick(run);
  assert.equal(run.ev('NEW.day'), '2026-10-15');
  assert.equal(run.ev('NEW.dayPicked'), true);
  typeNew(run, 'Friday');
  assert.equal(run.ev('NEW.day'), '2026-10-15');
});
test('Day on a task keeps its date or sends today on Set', () => {
  const rows = [mineAt('r1', { due: dueOn('2026-10-20') }), mineAt('r2')];
  const run = loadCard([facts(rows, tokyoSeat)], { ...asYuki, ...justAfterMidnight });
  const w = whenOn(run);
  openPage(run, 'r1');
  assert.ok(w.open('day').includes('class="cday on" data-cal-day="2026-10-20"'));
  w.save();
  assert.equal(w.sent().length, 0);
  openPage(run, 'r2');
  w.open('day');
  keyDown(run, 'Escape');
  assert.equal(w.sent().length, 0);
  w.open('day');
  w.save();
  assert.deepEqual(w.sent().map((p) => [p.id, p.due]), [['r2', { day: '2026-10-15' }]]);
});
// An hour from the instant, rounded to the nearest five minutes (#2337).
for (const [zone, now, day, at] of [
  ['UTC', Date.UTC(2026, 9, 14, 9, 58), '2026-10-14', '11:00'],
  ['UTC', Date.UTC(2026, 9, 14, 9, 52), '2026-10-14', '10:50'],
  // Rounding alone can move the suggestion into tomorrow.
  ['UTC', Date.UTC(2026, 9, 14, 22, 58), '2026-10-15', '00:00'],
  // 01:40 just before the clocks jump to 03:00.
  ['America/New_York', Date.UTC(2026, 2, 8, 6, 40), '2026-03-08', '03:40'],
  // 00:07:30 on Thursday, still Wednesday on the device.
  ['Asia/Kathmandu', Date.UTC(2026, 9, 14, 18, 22, 30), '2026-10-15', '01:10'],
]) {
  test('Time opens an hour ahead in ' + zone + ' and Set keeps ' + at, () => {
    const run = newDraft([facts([], { ...utcSeat, zone })], { now, deviceZone: 'UTC' });
    pickOpen(run, 'time');
    const pressed = onScreen(run, '[data-wheel]').filter((b) => b.attrs['aria-pressed'] === 'true');
    const [h, m] = at.split(':').map(Number);
    assert.deepEqual(pressed.map((b) => b.dataset.wheel), ['h:' + (h % 12 || 12), 'm:' + m, h < 12 ? 'p:AM' : 'p:PM']);
    setPick(run);
    assert.equal(run.ev('NEW.at'), at);
    assert.equal(run.ev('NEW.day'), day);
  });
}
test('Time on a task keeps its own time or sends the suggestion only on Set', () => {
  const rows = [mineAt('r1', { due: dueOn('2026-10-20', '16:35') }), mineAt('r2')];
  const run = loadCard([facts(rows, tokyoSeat)], { ...asYuki, ...justAfterMidnight });
  const w = whenOn(run);
  openPage(run, 'r1');
  w.open('time');
  assert.equal(run.ev('PICKED.at'), '16:35');
  w.save();
  assert.equal(w.sent().length, 0);
  openPage(run, 'r2');
  w.open('time');
  keyDown(run, 'Escape');
  assert.equal(w.sent().length, 0);
  w.open('time');
  w.save();
  assert.deepEqual(w.sent().map((p) => [p.id, p.due]), [['r2', { day: '2026-10-15', at: '01:05' }]]);
});
test('Time: three columns to tap, Set keeps the time, and No time clears it', () => {
  const run = newDraft([], { now: Date.UTC(2026, 9, 14, 11, 58) });
  let t = pickOpen(run, 'time');
  assert.ok(t.includes('data-picker="time"') && t.includes('No time'), t);
  // 11:58 rounds up across noon to 1 PM.
  assert.ok(t.includes('class="wcell w0" data-wheel="h:1"') && t.includes('class="wcell w0" data-wheel="p:PM"'));
  pressNew(run, 'wheel', 'wheel', 'h:3');
  // Two either side are shown: 30 is three taps from 00.
  assert.equal(onScreen(run, '[data-wheel]').filter((b) => b.dataset.wheel === 'm:30').length, 0);
  for (const m of ['m:10', 'm:20', 'm:30']) pressNew(run, 'wheel', 'wheel', m);
  t = run.text();
  assert.ok(t.includes('class="wcell w0" data-wheel="h:3"') && t.includes('class="wcell w0" data-wheel="m:30"'), t);
  setPick(run);
  assert.deepEqual(values(run).slice(0, 2), [['day', 'Wed 14'], ['time', '3:30 PM']], 'a time with no day is today');
  pickOpen(run, 'time');
  pressNew(run, 'wheel', 'wheel', 'p:AM');
  setPick(run);
  assert.deepEqual(values(run)[1], ['time', '3:30 AM']);
  pickOpen(run, 'time');
  onScreen(run, '[data-none]')[0].onclick();
  assert.deepEqual(values(run)[1], ['time', 'Time']);
  assert.deepEqual(values(run)[0], ['day', 'Wed 14'], 'the day stays');
});
test('Repeats: the agreed editor, one height, and Set gives a repeat with no day today', () => {
  const run = newDraft();
  let t = pickOpen(run, 'repeats');
  assert.ok(t.includes('data-picker="repeats"') && t.includes('class="qdock tall"'), t);
  assert.ok(t.includes('class="reptype"') && t.includes('Doesn&#39;t repeat'), t);
  const type = run.el('list').querySelectorAll('.reptype')[0];
  type.value = 'weekly';
  type.onchange();
  t = run.text();
  assert.ok(t.includes('Every week on Wednesday'), 'from today: ' + t);
  pressNew(run, 'rep-day', 'repDay', 'thu');
  pressNew(run, 'rep-day', 'repDay', 'wed');
  setPick(run);
  assert.deepEqual(values(run).slice(0, 3), [['day', 'Wed 14'], ['time', 'Time'], ['repeats', 'Weekly']]);
  assert.ok(run.text().includes('aria-label="Repeats: Every week on Thursday"'), run.text());
  pickOpen(run, 'repeats');
  pressNew(run, 'rep-day', 'repDay', 'thu');
  setPick(run);
  t = run.text();
  assert.ok(t.includes('data-picker="repeats"') && t.includes('Pick at least one day.'), 'a weekly repeat needs a day: ' + t);
});
test('For: Me, your agents and people in one list; a person shows In, an agent none', () => {
  const asks = (run) => payloads(run.sent).filter((p) => p.type === 'giving').length;
  const run = newDraft([yukisAgents]);
  assert.equal(asks(run), 0, 'not before it opens');
  let t = pickOpen(run, 'for');
  assert.equal(asks(run), 1);
  assert.ok(t.includes('Finding who you can give it to'), t);
  run.arrive(facts([], utcSeat));
  run.text();
  assert.equal(asks(run), 1, 'not again on a redraw');
  run.arrive(GIVING);
  t = run.text();
  const picks = onScreen(run, '[data-for-pick]').map((b) => b.dataset.forPick);
  assert.deepEqual(picks, ['me', 'agent:j1', 'agent:j2', 'person:sam', 'person:mia']);
  assert.ok(t.indexOf('Your agents') < t.indexOf('Du - j2') && t.indexOf('People') < t.indexOf('>Sam'), t);
  assert.ok(/data-for-pick="me" aria-pressed="true"/.test(t), 'Me ticked: ' + t);
  pressNew(run, 'for-pick', 'forPick', 'person:mia');
  t = run.text();
  assert.deepEqual(onScreen(run, '[data-in-pick]').map((b) => b.dataset.inPick), ['trip-grp', 'fam-grp', 'us']);
  pressNew(run, 'in-pick', 'inPick', 'fam-grp');
  setPick(run);
  assert.deepEqual(values(run).slice(3), [['for', 'Mia'], ['in', 'Family']]);
  pickOpen(run, 'for');
  pressNew(run, 'for-pick', 'forPick', 'agent:j2');
  assert.equal(onScreen(run, '[data-in-pick]').length, 0, 'no In for an agent');
  setPick(run);
  assert.deepEqual(values(run).slice(3), [['for', 'Du - j2']]);
  assert.equal(asks(run), 2, 'asked again on the next opening');
});
test('a picker closed without Set keeps what was there before it opened', () => {
  const run = newDraft();
  pickOpen(run, 'day');
  pressNew(run, 'cal-day', 'calDay', '2026-10-16');
  setPick(run);
  pickOpen(run, 'day');
  pressNew(run, 'cal-day', 'calDay', '2026-10-20');
  assert.deepEqual(values(run)[0], ['day', 'Tue 20'], 'shown while it is open');
  run.el('list').querySelectorAll('[data-new-scrim]')[0].onclick();
  assert.ok(!run.text().includes('data-picker'), 'the scrim closes it');
  assert.ok(run.text().includes('aria-label="New task"'), 'and only it: ' + run.text());
  assert.deepEqual(values(run)[0], ['day', 'Fri 16']);
});
test('a page takes the focus to Back, and gives it back to its row', () => {
  const run = loadCard([facts([mineAt('m1', { title: 'call the bank' })], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'm1');
  assert.ok(run.focused() && run.focused().dataset.pageBack, JSON.stringify(run.focused() && run.focused().dataset));
  backFromPage(run);
  assert.equal(run.focused().rowId, 'row-m1');
});
test('an editable title still gives the page a heading', () => {
  const run = loadCard([facts([mineAt('n1', { title: 'call the bank', legal: [...LIVE_PERSONS, 'note', 'title'] })], utcSeat)], { ...asYuki, now: WED });
  const t = openPage(run, 'n1');
  assert.ok(t.includes('<h1 class="sr-only">call the bank</h1>') && t.includes('<textarea class="ptitle"'), t);
  assert.ok(/\.sr-only \{[^}]*clip/.test(html), 'hidden from sight, not from a screen reader');
});
test('⋯ takes the focus to Delete, and Escape closes the menu before the page', () => {
  const run = loadCard([facts([mineAt('m1', { title: 'call the bank' })], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'm1');
  assert.equal(menuOf(run), 'delete');
  run.text();
  assert.equal(run.focused().dataset.delete, 'delete');
  const t = keyDown(run, 'Escape');
  assert.ok(pageOf(run) && !t.includes('data-delete'), 'the menu closed, the page open: ' + t);
  assert.ok(run.focused().dataset.pageMenu, JSON.stringify(run.focused() && run.focused().dataset));
  keyDown(run, 'Escape');
  assert.equal(pageOf(run), '', 'then the page');
});
test("Enter or Space on a row's own button is that button's, not the row's", () => {
  const run = loadCard([facts([mineAt('m1', { title: 'call the bank' })], utcSeat)], { ...asYuki, now: WED });
  run.text();
  const it = run.el('list').querySelectorAll('[data-sheet]').find((b) => b.dataset.sheet === 'm1');
  const onTick = { closest: (sel) => (sel.includes('button') ? {} : null) };
  for (const key of ['Enter', ' ']) it.onkeydown({ key, target: onTick });
  assert.equal(pageOf(run), '', 'no page: ' + run.text());
  it.onkeydown({ key: 'Enter', target: it });
  assert.ok(pageOf(run), 'the row itself opens it');
});
test("the circle's tap area is at least 24px", () => {
  assert.ok(/\.item \.tick::after \{[^}]*inset:-[1-9]px/.test(html) && /\.item \.tick \{[^}]*position:relative/.test(html), 'a hit area round it');
});
test('a picker takes the focus, keeps what is behind it inert, and gives the focus back: the title on New task, its value on a page', () => {
  const run = newDraft();
  let t = pickOpen(run, 'time');
  assert.ok(t.includes('<div class="qsheet" inert>'), t);
  assert.ok(run.focused() && run.focused().dataset.pickSheet, JSON.stringify(run.focused() && run.focused().dataset));
  setPick(run);
  assert.ok(run.focused() && run.focused().dataset.ntitle, 'Set gives the keyboard back, the caret in the title: ' + JSON.stringify(run.focused() && run.focused().dataset));
  assert.ok(!run.text().includes('<div class="qsheet" inert>'), run.text());
  pickOpen(run, 'day');
  onScreen(run, '[data-none]')[0].onclick();
  assert.ok(run.focused() && run.focused().dataset.ntitle, 'and No date: ' + JSON.stringify(run.focused() && run.focused().dataset));
  pickOpen(run, 'day');
  keyDown(run, 'Escape');
  assert.ok(run.focused() && run.focused().dataset.ntitle, 'and Escape: ' + JSON.stringify(run.focused() && run.focused().dataset));
  assert.ok(run.text().includes('aria-label="New task"'), 'Escape closed the picker only');
  const page = loadCard([facts([mineAt('r1', { title: 'water the plants' })], utcSeat)], { ...asYuki, now: WED });
  openPage(page, 'r1');
  t = whenOn(page).open('day');
  assert.ok(t.includes('<div class="tpage" inert>'), t);
  keyDown(page, 'Escape');
  assert.equal(page.focused().dataset.pvalue, 'day');
});
test("Time's columns are named, and the time picked is pressed", () => {
  const run = newDraft();
  const t = pickOpen(run, 'time');
  // Each column is a stop of its own for the arrow keys (#1907).
  for (const [name, key] of [['Hour', 'h'], ['Minute', 'm'], ['AM or PM', 'p']]) {
    assert.ok(t.includes('<div class="wcol" role="group" aria-label="' + name + '" data-wcol="' + key + '" tabindex="0">'), name + ': ' + t);
  }
  const wheels = t.slice(t.indexOf('class="wheels"'), t.indexOf('class="pfoot"'));
  assert.equal(wheels.split('aria-pressed="true"').length - 1, 3, wheels);
  assert.ok(/data-wheel="h:1" aria-pressed="true"/.test(t) && /data-wheel="p:PM" aria-pressed="true"/.test(t), t);
});
test("For's choices are buttons, not a listbox holding headings", () => {
  const run = newDraft([yukisAgents]);
  const t = pickOpen(run, 'for');
  assert.ok(!t.includes('role="listbox"') && !t.includes('role="option"'), t);
  assert.ok(/data-for-pick="me" aria-pressed="true"/.test(t), t);
});
test('Escape closes New task as a tap outside does: its words kept for the next +', () => {
  const run = newDraft();
  typeNew(run, 'a draft');
  const t = keyDown(run, 'Escape');
  assert.ok(!t.includes('aria-label="New task"') && t.includes('class="dot"'), t);
  assert.ok(run.focused() && run.focused().dataset.newTask, JSON.stringify(run.focused() && run.focused().dataset));
  assert.equal(payloads(run.sent).filter((p) => p.type === 'add').length, 0);
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  assert.ok(titleNow(run) === 'a draft', run.text());
});
// The final review's fixes (Polish B + C).
test('a day word, then a time, then the word taken out: the line says today, as Add sends', () => {
  const run = newDraft();
  typeNew(run, 'call mum tomorrow');
  pickOpen(run, 'time');
  setPick(run);
  const day = () => [...run.el('list').querySelectorAll('.qchips')[0].innerHTML.matchAll(/data-pick="day"[^>]*>(?:<svg[\s\S]*?<\/svg>)?([^<]*)</g)][0][1];
  typeNew(run, 'call mum');
  assert.equal(day(), 'Wed 14');
  addNew(run);
  assert.equal(addsSent(run).pop().due.day, '2026-10-14');
});
test('the focus stays on the control that had it when the card is drawn again', () => {
  const run = newDraft([yukisAgents]);
  pickOpen(run, 'for');
  assert.ok(run.focused().dataset.pickSheet, 'on the sheet');
  run.arrive(GIVING);
  run.text();
  assert.ok(run.focused() && run.focused().dataset.pickSheet, "still on it after For's answer: " + JSON.stringify(run.focused() && run.focused().dataset));
  const page = loadCard([facts([mineAt('m1', { title: 'call the bank' })], utcSeat)], { ...asYuki, now: WED });
  openPage(page, 'm1');
  page.arrive(facts([mineAt('m1', { title: 'call the bank' })], utcSeat));
  page.text();
  assert.ok(page.focused() && page.focused().dataset.pageBack, JSON.stringify(page.focused() && page.focused().dataset));
});
// 23:30 in Tokyo, 14:30 on the device.
for (const [word, day] of [['today', '2026-10-15'], ['Friday', '2026-10-16']]) {
  test('Time past midnight with ' + word + ' in the title gives ' + day, () => {
    const run = newDraft([facts([], tokyoSeat)], { now: Date.UTC(2026, 9, 14, 14, 30), deviceZone: 'UTC' });
    typeNew(run, word);
    pickOpen(run, 'time');
    assert.equal(run.ev('PICKED.day'), day);
    setPick(run);
    assert.equal(run.ev('NEW.at'), '00:30');
    assert.equal(run.ev('NEW.day'), day);
    if (word === 'today') {
      typeNew(run, 'today!');
      assert.equal(run.ev('NEW.day'), day);
      assert.equal(run.ev('NEW.dayPicked'), true);
      assert.equal(run.ev('NEW.wordDay'), false);
    }
  });
}
test('late at night, a time dialled for tonight stays tonight', () => {
  const run = newDraft([], { now: Date.UTC(2026, 9, 14, 23, 10) });
  pickOpen(run, 'time');
  // From 00:10, step through 00 and 50 to bring 45 into view.
  for (const v of ['h:11', 'm:0', 'm:50', 'm:45', 'p:PM']) pressNew(run, 'wheel', 'wheel', v);
  setPick(run);
  assert.deepEqual(values(run).slice(0, 2), [['day', 'Wed 14'], ['time', '11:45 PM']]);
});
test('midnight moved to tomorrow stays there as the title is typed', () => {
  const run = newDraft([], { now: Date.UTC(2026, 9, 14, 22, 0) });
  typeNew(run, 'call mum today');
  pickOpen(run, 'time');
  for (const v of ['h:12', 'p:AM']) pressNew(run, 'wheel', 'wheel', v);
  setPick(run);
  typeNew(run, 'call mum today!');
  addNew(run);
  assert.deepEqual(addsSent(run).pop().due, { day: '2026-10-15', at: '00:00' });
});
test('Escape while an input method composes keeps the New task draft', () => {
  const run = newDraft();
  typeNew(run, 'a draft');
  run.fire('keydown', { key: 'Escape', isComposing: true });
  assert.ok(run.text().includes('aria-label="New task"'), run.text());
});
test('leaving and Add give the focus back to +; Something else… to the answer', () => {
  const run = newDraft();
  leaveNew(run);
  assert.ok(run.focused() && run.focused().dataset.newTask, JSON.stringify(run.focused() && run.focused().dataset));
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  typeNew(run, 'a task');
  addNew(run);
  assert.ok(run.focused() && run.focused().dataset.newTask, JSON.stringify(run.focused() && run.focused().dataset));
  const d = loadCard([facts([decision('t1', { options: ['Thu 15', 'Fri 16'] })], ownSeat)], asYuki);
  d.text();
  tapPlain(d, 't1', 'decide');
  assert.ok(d.focused() && d.focused().dataset.panswer === 't1', JSON.stringify(d.focused() && d.focused().dataset));
});
test('a note shows the moment it is added, and once its facts carry it', () => {
  const r = mineAt('n1', { title: 'call the bank', legal: [...LIVE_PERSONS, 'note'], lines: [lineOf('j1', 'j1', 'ask first')] });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'n1');
  typeNote(run, 'they open at 9');
  const t = addNote(run);
  assert.ok(notesOf(t).includes('<div class="pline">they open at 9</div>'), 'before any facts: ' + notesOf(t));
  assert.ok(notesOf(t).indexOf('ask first') < notesOf(t).indexOf('they open at 9'), notesOf(t));
  // Facts from before the harness took it change nothing.
  run.arrive(facts([r], utcSeat));
  assert.ok(notesOf(pageOf(run)).includes('they open at 9'), pageOf(run));
  // The harness took it: its facts carry the note, drawn once.
  run.arrive(facts([{ ...r, lines: [...r.lines, lineOf('yuki', 'Yuki', 'they open at 9')] }], utcSeat));
  assert.equal(notesOf(pageOf(run)).split('they open at 9').length - 1, 1, pageOf(run));
  assert.equal(pendingCount(run), 0);
});
test('Done moves a task to Done at once, with its band', () => {
  const r = mineAt('d1', { title: 'call the bank', due: dueOn('2026-10-14') });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  assert.equal(sectionOf(run, 'd1'), 'Next 7 days');
  tap(run, 'd1', 'close');
  assert.equal(sectionOf(run, 'd1'), 'Done', 'before any facts: ' + run.text());
  assert.ok(openPage(run, 'd1').includes('<b class="pok">Done</b> by <b>you</b>'), pageOf(run));
  backFromPage(run);
  const done = { ...r, state: 'closed', legal: ['reopen', 'note'], outcome: { by: 'yuki', byName: 'Yuki', act: 'closed', at: NOW_S } };
  run.arrive(facts([done], utcSeat));
  assert.equal(sectionOf(run, 'd1'), 'Done');
  assert.equal(pendingCount(run), 0);
});
test('an answer shows in its band at once', () => {
  const q = decision('q1', { verb: 'answer', title: 'which hotel?', options: [] });
  const run = loadCard([facts([q], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'q1');
  writeAnswer(run, 'q1', 'the Riverside');
  const t = decideOnPage(run, 'q1');
  assert.ok(t.includes('<b class="pok">Decided</b>: the Riverside · <b>you</b>'), 'before any facts: ' + t);
  assert.ok(!t.includes('class="panswer"'), 'no answer box once answered: ' + t);
});
test('a refused change goes back as the facts have it, and says why', () => {
  const r = mineAt('d1', { title: 'call the bank', due: dueOn('2026-10-14') });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  run.text();
  tap(run, 'd1', 'close');
  assert.equal(sectionOf(run, 'd1'), 'Done');
  run.arrive({ type: 'refused', to: 'yuki', row: 'd1', text: 'not from this card' });
  assert.equal(sectionOf(run, 'd1'), 'Next 7 days', run.text());
  assert.ok(run.text().includes('not from this card'), 'the reason, on the row as it is again: ' + run.text());
  assert.equal(pendingCount(run), 0);
});
test("Later moves it at once, Now brings it back at once, and the Later's facts undo neither", () => {
  const r = mineAt('l1', { title: 'call the bank', due: dueOn('2026-10-14') });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'l1');
  tap(run, 'l1', 'later');
  backFromPage(run);
  assert.equal(sectionOf(run, 'l1'), 'Later', run.text());
  assert.ok(buttons(run, 'l1').includes('now'), 'Now at once, as its facts will offer it: ' + run.text());
  tap(run, 'l1', 'now');
  assert.equal(sectionOf(run, 'l1'), 'Next 7 days', run.text());
  // The Later's facts come before the Now's: it stays where Now put it. Each
  // act moves the row (`updatedAt`).
  run.arrive(facts([mineAt('l1', { title: 'call the bank', due: dueOn('2026-10-14'), later: { step: 1, until: '2026-10-15' }, updatedAt: r.updatedAt + 1 })], utcSeat));
  assert.equal(sectionOf(run, 'l1'), 'Next 7 days', 'not back in Later: ' + run.text());
  run.arrive(facts([{ ...r, updatedAt: r.updatedAt + 2 }], utcSeat));
  assert.equal(sectionOf(run, 'l1'), 'Next 7 days');
  assert.equal(pendingCount(run), 0);
});
test('Not done yet brings a done task back at once, with its circle', () => {
  const done = mineAt('d2', {
    title: 'call the bank', due: dueOn('2026-10-14'), state: 'closed', legal: ['reopen', 'comment', 'note'],
    outcome: { by: 'yuki', byName: 'Yuki', act: 'closed', at: NOW_S - 60 },
  });
  const run = loadCard([facts([done], utcSeat)], { ...asYuki, now: WED });
  assert.equal(sectionOf(run, 'd2'), 'Done');
  openPage(run, 'd2');
  tap(run, 'd2', 'reopen');
  backFromPage(run);
  assert.equal(sectionOf(run, 'd2'), 'Next 7 days', run.text());
  assert.ok(buttons(run, 'd2').includes('close'), 'its circle: ' + run.text());
});
test('Delete hides it at once', () => {
  const r = mineAt('x1', { title: 'call the bank', due: dueOn('2026-10-14') });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'x1');
  assert.equal(menuOf(run), 'delete');
  deleteOnPage(run);
  assert.equal(sectionOf(run, 'x1'), 'Deleted', run.text());
  assert.ok(!buttons(run, 'x1').includes('close'), run.text());
});
test('a new title shows at once, on the page and in the list', () => {
  const r = mineAt('n1', { title: 'call the bank', legal: [...LIVE_PERSONS, 'note', 'title'], due: dueOn('2026-10-14') });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'n1');
  const field = run.el('list').querySelectorAll('.ptitle')[0];
  field.value = 'call the bank today';
  field.onkeydown({ key: 'Enter', preventDefault() {} });
  assert.equal(fieldValue(run, '.ptitle'), 'call the bank today', pageOf(run));
  const t = backFromPage(run);
  assert.ok(t.includes('<div class="ti">call the bank today</div>'), t);
  run.arrive({ type: 'refused', to: 'yuki', row: 'n1', text: 'not now' });
  assert.ok(run.text().includes('<div class="ti">call the bank</div>'), 'put back: ' + run.text());
});
test('a new day shows at once, and moves it', () => {
  const r = mineAt('w1', { title: 'water the plants', due: dueOn('2026-10-14') });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  const w = whenOn(run);
  openPage(run, 'w1');
  w.open('day');
  w.tap('[data-cal-day]', 'calDay', '2026-10-30');
  w.save();
  assert.ok(pageOf(run).includes('aria-label="Day: Fri 30"'), pageOf(run));
  backFromPage(run);
  assert.equal(sectionOf(run, 'w1'), 'Later', run.text());
});
test('a new task shows in its list at once, and once when its row comes', () => {
  const run = newDraft();
  typeNew(run, 'buy milk today');
  addNew(run);
  assert.equal(sectionOfTitle(run, 'buy milk'), 'Next 7 days', 'before any facts: ' + run.text());
  run.arrive(facts([mineAt('m1', { title: 'buy milk', due: dueOn('2026-10-14') })], utcSeat));
  const t = run.text();
  assert.equal(t.split('<div class="ti">buy milk</div>').length - 1, 1, t);
  assert.ok(t.includes('id="row-m1"'), t);
  assert.equal(pendingCount(run), 0);
});
test('a task given to an agent shows in Agents at once', () => {
  const run = newDraft([yukisAgents]);
  typeNew(run, 'research SUVs');
  pickOpen(run, 'for');
  pressNew(run, 'for-pick', 'forPick', 'agent:j2');
  setPick(run);
  addNew(run);
  modeTo(run, 'agents');
  assert.ok(run.text().includes('<div class="ti">research SUVs</div>'), run.text());
});
test('a refused add takes its row away, and its draft opens again', () => {
  const run = newDraft();
  typeNew(run, 'buy milk today');
  assert.ok(addNew(run).includes('<div class="ti">buy milk</div>'), run.text());
  run.arrive({ type: 'refused', to: 'yuki', row: 'add', text: 'not now' });
  const t = run.text();
  assert.ok(titleNow(run) === 'buy milk today' && t.includes('not now'), t);
  dropNew(run);
  assert.ok(!run.text().includes('<div class="ti">buy milk</div>'), run.text());
});
// **Not saved yet** (#1095): nothing for 30 seconds, then said faintly, on
// the row and its page, until the facts carry it.
test("a change the harness hasn't answered in 30 seconds says Not saved yet", () => {
  let clock = WED;
  const r = mineAt('d1', { title: 'call the bank', due: dueOn('2026-10-14') });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: () => clock });
  run.text();
  tap(run, 'd1', 'close');
  assert.ok(!run.text().includes('Not saved yet'), 'nothing at first: ' + run.text());
  // The page is painted again once 30 seconds have gone.
  const wake = run.timers.filter((t) => t.ms >= 30000);
  assert.equal(wake.length, 1, JSON.stringify(run.timers.map((t) => t.ms)));
  clock += 29000;
  assert.ok(!run.text().includes('Not saved yet'), run.text());
  clock += 2000;
  wake[0].f();
  assert.ok(run.text().includes('<div class="unsaved">Not saved yet</div>'), run.text());
  assert.ok(openPage(run, 'd1').includes('Not saved yet'), pageOf(run));
  backFromPage(run);
  run.arrive(facts([{ ...r, state: 'closed', legal: ['reopen', 'note'], outcome: { by: 'yuki', byName: 'Yuki', act: 'closed', at: NOW_S } }], utcSeat));
  assert.ok(!run.text().includes('Not saved yet'), run.text());
});
test('a change not yet answered is still shown when the card opens again, until its facts come', () => {
  const storage = new Map();
  const r = mineAt('d1', { title: 'call the bank', due: dueOn('2026-10-14') });
  const before = [facts([r], utcSeat)];
  const first = reopen(before, storage);
  first.text();
  tap(first, 'd1', 'close');
  first.text();
  assert.equal(JSON.parse(storage.get(COPY_KEY)).pending.length, 1, storage.get(COPY_KEY));
  // Opened again, nothing newer: still done.
  const again = reopen(before, storage);
  assert.equal(sectionOf(again, 'd1'), 'Done', again.text());
  // Opened again after the harness answered: once, as its facts say.
  const done = { ...r, state: 'closed', legal: ['reopen', 'note'], outcome: { by: 'yuki', byName: 'Yuki', act: 'closed', at: NOW_S } };
  const answered = reopen([...before, { type: 'act', id: 'd1', action: 'close' }, facts([done], utcSeat)], storage);
  assert.equal(sectionOf(answered, 'd1'), 'Done');
  assert.equal(answered.ev('PENDING.length'), 0);
});
test("a change the facts still don't carry 10 minutes on is let go", async () => {
  let clock = WED;
  const r = mineAt('d1', { title: 'call the bank', due: dueOn('2026-10-14') });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: () => clock, resolves: true });
  await Promise.resolve();
  run.text();
  tap(run, 'd1', 'close');
  clock += 9 * 60000;
  run.arrive(facts([r], utcSeat));
  assert.equal(sectionOf(run, 'd1'), 'Done', 'not yet: ' + run.text());
  clock += 2 * 60000;
  run.arrive(facts([r], utcSeat));
  assert.equal(sectionOf(run, 'd1'), 'Next 7 days', run.text());
  assert.equal(pendingCount(run), 0);
});
test('a card opened long after keeps what was never answered, whatever facts it replays', () => {
  const storage = new Map();
  const r = mineAt('d1', { title: 'call the bank', due: dueOn('2026-10-14') });
  const first = reopen([facts([r], utcSeat)], storage);
  first.text();
  tap(first, 'd1', 'close');
  first.text();
  const later = reopen([facts([r], utcSeat), { type: 'act', id: 'd1', action: 'close' }, facts([r], utcSeat)], storage, { now: WED + 3600000 });
  assert.equal(sectionOf(later, 'd1'), 'Done', later.text());
  assert.ok(later.text().includes('Not saved yet'), later.text());
});
// **The final review's fixes** (#1095).
test('an undo stays put when facts from before either come first', () => {
  const r = mineAt('l1', { title: 'call the bank', due: dueOn('2026-10-14') });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'l1');
  tap(run, 'l1', 'later');
  backFromPage(run);
  tap(run, 'l1', 'now');
  // An agent's move elsewhere: facts with the row as it was before both.
  run.arrive(facts([r], utcSeat));
  assert.equal(sectionOf(run, 'l1'), 'Next 7 days', run.text());
  // Then the Later's: still where Now put it.
  run.arrive(facts([{ ...r, updatedAt: r.updatedAt + 5, later: { step: 1, until: '2026-10-15' }, legal: [...r.legal, 'now'] }], utcSeat));
  assert.equal(sectionOf(run, 'l1'), 'Next 7 days', 'not back in Later: ' + run.text());
  run.arrive(facts([{ ...r, updatedAt: r.updatedAt + 6 }], utcSeat));
  assert.equal(pendingCount(run), 0);
});
test("another's note doesn't take my pending note, nor my Done before it", () => {
  const r = mineAt('n1', { title: 'call the bank', due: dueOn('2026-10-14'), legal: [...LIVE_PERSONS, 'note'], lines: [lineOf('j1', 'j1', 'ask first')] });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'n1');
  tap(run, 'n1', 'close');
  typeNote(run, 'they open at 9');
  addNote(run);
  backFromPage(run);
  run.arrive(facts([{ ...r, updatedAt: r.updatedAt + 1, lines: [...r.lines, lineOf('j2', 'j2', 'I can call them')] }], utcSeat));
  assert.equal(sectionOf(run, 'n1'), 'Done', 'still done: ' + run.text());
  assert.ok(notesOf(openPage(run, 'n1')).includes('they open at 9'), pageOf(run));
  assert.equal(pendingCount(run), 2);
});
test('a When on a put-off item brings it back, as the harness does, whatever changed', () => {
  const r = mineAt('l2', { title: 'fix the gate', due: dueOn('2026-10-20'), later: { step: 1, until: '2026-10-15' } });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  assert.equal(sectionOf(run, 'l2'), 'Later');
  run.ev('sendAct({ type: "act", id: "l2", action: "when", due: { day: "2026-10-20" }, repeat: { rule: { type: "daily", every: 1 } }, self: "yukis-hash" })');
  assert.equal(sectionOf(run, 'l2'), 'Next 7 days', run.text());
});
test("Reopen on an agent's finished child is drawn by its facts, and Not done yet gives the item back to its agent", () => {
  const since = Math.floor(WED / 1000);
  const rows = [
    mineAt('h1', { title: 'book the ferry', state: 'closed', legal: ['reopen', 'note'], with: { agent: 'j2', agentName: 'j2', state: 'closed', since },
      outcome: { by: 'j2', byName: 'j2', act: 'closed', at: since } }),
    agentRow('c1', { title: 'book the ferry', parent: 'h1', to: 'j2', toName: 'j2', from: 'yuki', fromName: 'Yuki', state: 'closed', legal: ['reopen', 'note'] }),
  ];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  modeTo(run, 'agents');
  openPage(run, 'c1');
  tap(run, 'c1', 'reopen');
  assert.equal(pendingCount(run), 0, 'its item is what the harness reopens');
  backFromPage(run);
  modeTo(run, 'mine');
  run.ev('FOLDS.add("done")');
  openPage(run, 'h1');
  tap(run, 'h1', 'reopen');
  backFromPage(run);
  const t = modeTo(run, 'agents');
  assert.ok(t.includes('id="row-h1"'), 'with j2 again: ' + t);
  assert.ok(!modeTo(run, 'mine').includes('id="row-h1"'), run.text());
});
test('a kept copy with a broken pending act gives a full replay', () => {
  const rows = [facts([mineAt('t1', { title: 'call the bank' })], utcSeat)];
  for (const bad of [{ at: 1, p: { type: 'act', id: 't1', action: 'later' }, k: 'later' }, { at: 1, p: { type: 'add', title: 'x' } },
    { at: 1, p: { type: 'act', id: 't1', action: 'note', note: 'x' } }]) {
    const storage = new Map([[COPY_KEY, JSON.stringify({ v: 1, card: 31, serial: 1, updates: [{ serial: 1, payload: rows[0] }], pending: [bad] })]]);
    const run = reopen(rows, storage, noEcho);
    assert.equal(run.listenedFrom(), 0, JSON.stringify(bad));
    assert.ok(run.text().includes('call the bank'), JSON.stringify(bad));
  }
});
// **A fresh ask drops the last answer** (deploy's review of #1162): after
// Start again, the picker asks again and lists nothing until it is answered.
test('a fresh ask for the groups drops the last answer', () => {
  const run = loadCard([facts([], yukisSeat), EX.facts], { ...asYuki, hash: '#new-agent' });
  run.text();
  sets(run, '[data-new]', 'Trip envoy');
  press(run, '[data-new-envoy]', (b) => b.dataset.newEnvoy === '1');
  run.arrive({ type: 'envoyGroups', groups: [{ conv: 'g1', name: 'Trip' }] });
  assert.ok(choicesOf(run, 'new-group').includes('>Trip<'), run.text());
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'runs');
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'create');
  press(run, '[data-new-create]');
  run.arrive({ v: 1, kind: 'agentconfig.created', request: created(run)[0].request, ok: false, reason: 'not made' });
  press(run, '[data-new-again]');
  const t = run.text();
  assert.equal(payloads(run.sent).filter((p) => p.type === 'envoyGroups').length, 2, 'asked again');
  assert.ok(t.includes('Asking for your groups'), t);
  assert.ok(!choicesOf(run, 'new-group').includes('>Trip<'), t);
});
// **One word for each state, from the harness's table** (#1343; Yuki,
// 2026-10-30): the card says where a task stands in `WORDS`' words, and
// follows the table when it changes.
test('the card says where a task stands in the words of its table', () => {
  const run = loadCard([facts([], utcSeat)], { ...asYuki, now: WED });
  const agents = (state, over = {}) => row('s1', {
    kind: 'agent', from: 'j1', fromName: 'j1', to: 'j2', toName: 'Du - j2', state, ...over,
  });
  const ev = (fn, r) => run.ev(fn + '(' + JSON.stringify(r) + ')');
  assert.equal(ev('agentLine', agents('claimed')), 'Working on it');
  assert.equal(ev('agentLine', agents('open')), 'Not started');
  assert.equal(ev('agentLine', agents('open', { from: 'j2' })), 'Added');
  assert.equal(ev('happening', agents('claimed')), 'Du - j2 is working on it · j1 asked');
  assert.equal(ev('happening', agents('failed')), "Du - j2 couldn't finish");
  assert.equal(ev('happening', agents('open', { from: 'j2', fromName: 'Du - j2' })), 'Du - j2 added it');
  assert.ok(drawnFor(run, 'AgentAbout', JSON.stringify(agents('claimed'))).includes('Du - j2 · working on it'));
  run.ev('WORDS.started.state = "Busy with it"; WORDS.failed.did = "gave up"');
  assert.equal(ev('agentLine', agents('claimed')), 'Busy with it');
  assert.equal(ev('happening', agents('failed')), 'Du - j2 gave up');
});
// **A name goes into the words as itself** (deploy's review of #1346, N1):
// a `$&` in it isn't read as a replacement pattern.
test('a name with a dollar sign goes into the words as itself', () => {
  const run = loadCard([facts([], utcSeat)], { ...asYuki, now: WED });
  assert.equal(run.ev('standsAs("waiting", "Jo$&e")'), 'Waiting for Jo$&e');
  assert.equal(run.ev('didAs("asked", "Jo$$e")'), 'asked Jo$$e');
  const waiting = row('s1', {
    kind: 'agent', from: 'j2', fromName: 'Du - j2', to: 'j2', toName: 'Du - j2', state: 'claimed',
    waitName: "Jo$'e", waitWhat: 'the wording',
  });
  const about = drawnFor(run, 'AgentAbout', JSON.stringify(waiting));
  assert.ok(about.includes('Waiting for <b>Jo$&#39;e</b>: the wording'), about);
});
// **Why it can't, as the harness says it** (#1553): behind the network wall
// (#1521 B18) with a kernel that is fine, the page blamed the kernel.
test("An SSH connection's page says why it can't be used here, as the harness says it", () => {
  const wall = 'No turn gets an SSH connection behind the network wall: a walled command reaches only the proxy, ' +
    'and SSH dials its server directly.';
  const run = pontoCard('#setup-ssh-row-home', { connections: [sshConn({ usable: false, why_not: wall })] });
  const t = unescape(run.text());
  assert.ok(t.includes(wall), t);
  assert.ok(!t.includes("This kernel can't"), t);
  const marked = pontoCard('#setup-ssh-row-home', { connections: [sshConn({ usable: false, why_not: '<b>wall</b>' })] });
  assert.ok(!marked.text().includes('<b>wall</b>') && marked.text().includes('&lt;b&gt;wall&lt;/b&gt;'), 'escaped');
});
// **The main script runs strict** (#1532, from the review's section G), as
// the Agent Config and key card blocks do: an assignment to a name nobody
// declared throws, rather than making a global.
test('the main script runs in strict mode', () => {
  const main = [...GROUP_HTML.matchAll(SCRIPT_RE)].map(([, , body]) => body).find((b) => b.includes('const IDENTITY_PK'));
  assert.ok(main, 'the main script');
  assert.ok(/^\s*'use strict';/.test(main), main.slice(0, 200));
});
// **Nothing from a row reaches its page as markup** (#1532, from the review's
// section G): every text a row carries, hostile, on its page in every state,
// on a seat card and on a group's, comes out as text.
test('nothing from a row reaches its page', () => {
  const H = '<img src=x onerror=alert(1)>" data-evil="1';
  const line = lineOf(H, H, H);
  const hostile = (id, kind, state, over = {}) => row(id, {
    kind, state, title: H, pointer: H, from: H, fromName: H, to: H, toName: H, forName: H, room: H, giverName: H,
    okName: H, waitName: state === 'claimed' ? H : undefined, waitWhat: state === 'claimed' ? H : undefined,
    ask: line, lines: [line], notes: [{ by: H, act: 'asked', at: 1790000000, text: H }],
    outcome: ['closed', 'failed', 'declined', 'cancelled'].includes(state) ? { by: H, byName: H, act: state, at: 1790000000, text: H } : undefined,
    options: kind === 'decision' ? [H, H + ' 2'] : undefined,
    legal: ['reopen', 'note', 'close', 'claim'],
    ...over,
  });
  const states = ['open', 'claimed', 'asked', 'closed', 'failed', 'declined', 'cancelled'];
  const rows = [];
  let n = 0;
  for (const kind of ['task', 'decision', 'agent']) {
    for (const state of states) rows.push(hostile('t' + ++n, kind, state));
  }
  rows.push(hostile('t' + ++n, 'task', 'declined', { deleted: true }));
  rows.push(hostile('t' + ++n, 'task', 'open', { given: true }));
  for (const [where, extra] of [['a seat card', utcSeat], ['a group card', YUKI]]) {
    const run = loadCard([facts(rows, extra)], { ...asYuki, now: WED });
    run.text();
    for (const r of rows) {
      const page = drawnFor(run, 'PageView', 'rowById(' + JSON.stringify(r.id) + ')');
      const at = where + ', ' + r.kind + ' ' + r.state + (r.deleted ? ' deleted' : '') + (r.given ? ' given' : '');
      assert.ok(page.includes('class="tpage"'), at + ': no page');
      assert.ok(page.includes('&lt;img src=x onerror=alert(1)&gt;'), at + ': its title, as text: ' + page);
      assert.ok(!page.includes('<img'), at + ': ' + page);
      assert.ok(!page.includes('data-evil="1"'), at + ': ' + page);
    }
  }
});
