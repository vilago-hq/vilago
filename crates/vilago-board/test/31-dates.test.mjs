// The tasks app's tests for app/parts/31-dates.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { html, loadCard, payloads, row } from './harness.mjs';
import { facts, buttons, sectionOf, foldedAt } from './harness.mjs';
import { inFold, modeTo, headAt, agentRow } from './harness.mjs';
import { openPage, backFromPage, pageOf, YUKI } from './harness.mjs';
import { asYuki, tap, seat, tabs } from './harness.mjs';
import { type, sets, field, ownSeat } from './harness.mjs';
import { LIVE_PERSONS, decision, WED, utcSeat } from './harness.mjs';
import { dueOn, mineAt, weeklyTue, whenOn } from './harness.mjs';
import { newDraft, typeNew, pickOpen, pressNew } from './harness.mjs';
import { setPick, values, typed, reopen } from './harness.mjs';
test('a seat card sorts Mine by when', () => {
  const rows = [
    mineAt('o1', { title: 'pay the fee', due: dueOn('2026-10-12') }),
    mineAt('t1', { title: 'call the bank', due: dueOn('2026-10-14', '15:00') }),
    mineAt('w1', { title: 'plan the trip', due: dueOn('2026-10-17') }),
    mineAt('n1', { title: 'water the plants' }),
    mineAt('f1', { title: 'renew the passport', due: dueOn('2026-11-03') }),
    mineAt('b1', { title: 'fix the gate', later: { step: 1, until: '2026-10-15' } }),
    mineAt('s1', { title: 'learn the harp', later: { step: 4 } }),
  ];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  const t = run.text();
  const at = ['Next 7 days', 'Later', 'Someday'].map((h) => headAt(t, h));
  assert.ok(at.every((x) => x >= 0) && at.every((x, i) => i === 0 || at[i - 1] < x), at.join() + ': ' + t);
  const want = { o1: 'Next 7 days', t1: 'Next 7 days', w1: 'Next 7 days', n1: 'Someday', f1: 'Later', b1: 'Later', s1: 'Someday' };
  for (const [id, sect] of Object.entries(want)) assert.equal(sectionOf(run, id), sect, id);
  for (const line of ['<span class="day hot">Mon 12</span>', '<span class="day hot">Today 3 PM</span>', 'Sat 17', 'due Tue 3 Nov', 'back Thu 15 · Later once',
    'out of the list until you bring it back']) {
    assert.ok(t.includes(line), line + ': ' + t);
  }
  assert.equal(headAt(t, 'Tasks'), -1, 'no Tasks heading: ' + t);
});
test('Mine is Decisions, then Next 7 days by day, Later and Someday, with Done and Deleted folded', () => {
  const rows = [
    row('a1', { kind: 'decision', verb: 'decide', approval: { ref: 'x:1', decide: true }, legal: [], title: 'install ripgrep' }),
    mineAt('d1', { kind: 'decision', verb: 'decide', options: ['Thu', 'Fri'], title: 'which day', due: dueOn('2026-10-20') }),
    mineAt('o1', { title: 'pay the fee', due: dueOn('2026-10-12') }),
    mineAt('t1', { title: 'call the bank', due: dueOn('2026-10-14', '15:00') }),
    mineAt('w1', { title: 'plan the trip', due: dueOn('2026-10-17') }),
    mineAt('f1', { title: 'renew the passport', due: dueOn('2026-11-03') }),
    mineAt('n1', { title: 'water the plants' }),
    mineAt('s1', { title: 'learn the harp', later: { step: 4 } }),
    mineAt('c1', { title: 'old milk', state: 'closed', legal: ['reopen'] }),
    mineAt('x1', { title: 'gone', state: 'declined', deleted: true, legal: ['restore', 'reopen'] }),
  ];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  const t = run.text();
  const want = { a1: 'Decisions', d1: 'Decisions', o1: 'Next 7 days', t1: 'Next 7 days', w1: 'Next 7 days',
    f1: 'Later', n1: 'Someday', s1: 'Someday', c1: 'Done', x1: 'Deleted' };
  for (const [id, sect] of Object.entries(want)) assert.equal(sectionOf(run, id), sect, id + ': ' + t);
  // **An incomplete task is always in sight** (#1127; Yuki, 2026-10-19):
  // only Done and Deleted fold.
  for (const id of ['f1', 'n1', 's1']) assert.equal(inFold(run, id), false, id + ' is folded: ' + t);
  for (const id of ['c1', 'x1']) assert.equal(inFold(run, id), true, id + ' is not folded: ' + t);
  assert.ok(!t.includes('data-fold="later"') && !t.includes('data-fold="someday"'), t);
  const at = ['Decisions', 'Next 7 days', 'Later', 'Someday', 'Done', 'Deleted'].map((h) => headAt(t, h));
  assert.ok(at.every((x, i) => x >= 0 && (i === 0 || at[i - 1] < x)), at.join() + ': ' + t);
  assert.ok(t.indexOf('id="row-o1"') < t.indexOf('id="row-t1"') && t.indexOf('id="row-t1"') < t.indexOf('id="row-w1"'), 'by day: ' + t);
  for (const gone of ['Overdue', 'Today', 'No date', 'Needs your OK', 'With your agents', 'Waiting on others']) {
    assert.equal(headAt(t, gone), -1, gone + ': ' + t);
  }
  assert.ok(run.el('pills').innerHTML.includes('Work <span class="cnt">(5)</span>'), 'decisions and the week: ' + run.el('pills').innerHTML);
  assert.ok(run.el('tabs').innerHTML.includes('Work, 2 need you'), 'the badge counts decisions: ' + run.el('tabs').innerHTML);
});
test('every live row on a seat card is in one list', () => {
  const since = Math.floor(WED / 1000);
  const rows = [
    mineAt('m1', { title: 'mine' }),
    mineAt('h1', { title: 'handed', with: { agent: 'j2', agentName: 'j2', state: 'claimed', since } }),
    agentRow('c1', { title: 'its child', parent: 'h1', to: 'j2', toName: 'j2', from: 'yuki', fromName: 'Yuki' }),
    agentRow('w1', { title: 'agent work' }),
    row('g1', { kind: 'task', given: true, giverName: 'Yuki', from: 'yuki', fromName: 'Yuki', to: 'sam', toName: 'Sam', title: 'gift' }),
  ];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  const seen = {};
  for (const mode of ['mine', 'agents', 'others']) {
    const t = modeTo(run, mode);
    for (const r of rows) if (t.includes('id="row-' + r.id + '"')) (seen[r.id] ||= []).push(mode);
  }
  assert.deepEqual(seen, { m1: ['mine'], h1: ['agents'], w1: ['agents'], g1: ['others'] });
});
test('a row in the next 7 days has a circle to tick it done, one line, and its day', () => {
  const rows = [
    mineAt('o1', { title: 'pay the fee', due: dueOn('2026-10-11') }),
    mineAt('t1', { title: 'call the dentist', due: dueOn('2026-10-14', '15:00') }),
    mineAt('w1', { title: 'sort the garage', due: dueOn('2026-10-15') }),
    mineAt('r1', { title: 'take out the recycling', due: dueOn('2026-10-20'), repeat: { rule: { type: 'weekly', every: 1, days: ['tue'] } } }),
    mineAt('g1', { title: 'bring the tent', due: dueOn('2026-10-17'), giverName: 'Sam', room: 'Family' }),
    mineAt('f1', { title: 'research SUVs', due: dueOn('2026-10-16'), offers: [{ agent: 'j2', agentName: 'j2' }] }),
  ];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  const t = run.text();
  const day = (id) => {
    const at = t.indexOf('id="row-' + id + '"');
    const m = t.slice(at).match(/<span class="day( hot)?">([^<]*)<\/span>/);
    return m && [m[2], !!m[1]];
  };
  assert.deepEqual(day('o1'), ['Sun 11', true]);
  assert.deepEqual(day('t1'), ['Today 3 PM', true]);
  assert.deepEqual(day('w1'), ['Thu 15', false]);
  assert.deepEqual(day('r1'), ['Tue 20 ↻', false]);
  assert.ok(t.includes('from Sam · in Family'), t);
  assert.ok(t.includes('j2 offers to do it'), t);
  assert.deepEqual(buttons(run, 'w1'), ['close'], 'the circle only: ' + JSON.stringify(buttons(run, 'w1')));
  assert.ok(t.includes('aria-label="Mark as done: sort the garage"'), t);
  assert.ok(!t.includes('>Not for me<') && !t.includes('data-sheet-open'), 'no quick buttons: ' + t);
  tap(run, 'w1', 'close');
  assert.equal(payloads(run.sent).pop().action, 'close');
});
test('an offer is answered on the page, not on the row', () => {
  const r = mineAt('f1', { title: 'research SUVs', offers: [{ agent: 'j2', agentName: 'j2', note: 'three-row SUVs' }], legal: [...LIVE_PERSONS, 'hand', 'offer'] });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  run.text();
  assert.equal(run.el('list').querySelectorAll('[data-yes]').length, 0, 'none on the row');
  openPage(run, 'f1');
  assert.ok(pageOf(run).includes('Give it to j2'), pageOf(run));
});
test('Agents is what your agents are working on, with what you gave them, and Done folded', () => {
  const since = Math.floor(WED / 1000);
  const rows = [
    mineAt('h1', { title: 'book the ferry', with: { agent: 'j2', agentName: 'j2', state: 'claimed', since }, createdAt: 30 }),
    agentRow('c1', { title: 'book the ferry', parent: 'h1', to: 'j2', toName: 'j2', from: 'yuki', fromName: 'Yuki' }),
    agentRow('w1', { title: 'compare the campsites', state: 'claimed', room: 'Trip', to: 'j2', toName: 'j2', createdAt: 20 }),
    agentRow('a1', { title: 'draft the newsletter', state: 'asked', to: 's1', toName: "Sam's s1", createdAt: 10 }),
    agentRow('e1', { title: 'summarize the notes', state: 'closed', legal: ['reopen'], updatedAt: 50 }),
  ];
  const run = loadCard([facts(rows, { ...utcSeat, counts: { agents: 1 } })], { ...asYuki, now: WED });
  const t = modeTo(run, 'agents');
  assert.ok(t.includes('What your agents are working on'), t);
  assert.ok(!t.includes('id="row-c1"'), 'the item stands for its child: ' + t);
  assert.ok(t.indexOf('id="row-h1"') < t.indexOf('id="row-w1"') && t.indexOf('id="row-w1"') < t.indexOf('id="row-a1"'), 'newest made first: ' + t);
  for (const line of ['Working on it · you gave it', 'Working on it · in Trip', 'waiting for an OK']) assert.ok(t.includes(line), line + ': ' + t);
  assert.ok(t.includes('<span class="av" role="img" aria-label="j2">j2</span>'), t);
  assert.equal(sectionOf(run, 'e1'), 'Done');
  assert.ok(t.includes('data-fold="agents"'), t);
  assert.equal(headAt(t, 'In progress'), -1, 'no headers: ' + t);
});
test("Others is what you've given other people, with Done folded and paged as others", () => {
  const given = (id, over) => row(id, { kind: 'task', given: true, giverName: 'Yuki', from: 'yuki', fromName: 'Yuki', to: 'sam', toName: 'Sam', ...over });
  const rows = [
    given('g1', { title: 'pack the kit', state: 'claimed', room: 'Trip', due: dueOn('2026-10-16') }),
    given('g2', { title: 'return the chairs', state: 'open', room: 'Family' }),
    given('g3', { title: 'old gift', state: 'closed', legal: ['reopen'], updatedAt: 40 }),
  ];
  const run = loadCard([facts(rows, { ...utcSeat, counts: { others: 25 } })], { ...asYuki, now: WED });
  const t = modeTo(run, 'others');
  assert.ok(t.includes('What you&#39;ve given other people'), t);
  assert.ok(t.includes('Sam is working on it · in Trip'), t);
  assert.ok(t.includes('Sam hasn&#39;t answered yet · in Family'), t);
  assert.ok(t.includes('<span class="day">Fri 16</span>'), t);
  assert.equal(sectionOf(run, 'g3'), 'Done');
  run.ev("FOLDS.add('others'); render()");
  const more = run.el('list').querySelectorAll('[data-more]')[0];
  assert.equal(more && more.dataset.more, 'others', run.text());
});
test('a link to a row in a fold or another list opens that list and its fold', () => {
  const rows = [
    mineAt('s1', { title: 'learn the harp' }),
    row('g3', { kind: 'task', given: true, giverName: 'Yuki', from: 'yuki', fromName: 'Yuki', to: 'sam', toName: 'Sam', state: 'closed', legal: ['reopen'] }),
  ];
  const harp = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED, hash: '#row-s1' });
  assert.ok(pageOf(harp).includes('learn the harp'), 'its page: ' + harp.text());
  backFromPage(harp);
  // Someday is no fold (#1127): the row is in sight.
  assert.equal(inFold(harp, 's1'), false, harp.text());
  const gift = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED, hash: '#row-g3' });
  backFromPage(gift);
  assert.ok(gift.el('pills').innerHTML.includes('aria-pressed="true">Others<'), gift.el('pills').innerHTML);
  assert.ok(gift.el('list').innerHTML.includes('data-fold="others" open'), gift.text());
});
test("a group's card is one list, what needs you first, with Done folded", () => {
  const rows = [
    agentRow('p1', { title: 'in progress', createdAt: 30 }),
    row('y1', { title: 'for Yuki', createdAt: 10 }),
    agentRow('d1', { title: 'ended', state: 'closed', legal: ['reopen'] }),
  ];
  const run = loadCard([facts(rows, YUKI)], asYuki);
  const t = run.text();
  assert.ok(t.indexOf('id="row-y1"') < t.indexOf('id="row-p1"'), 'what needs you first: ' + t);
  for (const gone of ['Needs you', 'In progress']) assert.equal(headAt(t, gone), -1, gone + ': ' + t);
  assert.ok(t.includes('data-fold="groupdone"') && !t.includes('data-fold="groupdone" open'), 'Done folded: ' + t);
  assert.equal(sectionOf(run, 'd1'), 'Done');
});
test('a decision put off is in its fold, and the badge counts only those in view', () => {
  const rows = [
    mineAt('d1', { kind: 'decision', verb: 'decide', options: ['Thu', 'Fri'], title: 'someday', later: { step: 4 } }),
    mineAt('d2', { kind: 'decision', verb: 'decide', options: ['Thu', 'Fri'], title: 'tomorrow', later: { step: 1, until: '2026-10-15' } }),
    mineAt('d3', { kind: 'decision', verb: 'decide', options: ['Thu', 'Fri'], title: 'now' }),
  ];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  run.text();
  assert.equal(sectionOf(run, 'd1'), 'Someday');
  assert.equal(sectionOf(run, 'd2'), 'Later');
  assert.equal(sectionOf(run, 'd3'), 'Decisions');
  assert.ok(run.el('tabs').innerHTML.includes('Work, 1 need you'), run.el('tabs').innerHTML);
});
test("a finished child of an item is in Agents' Done, and the count is what is drawn", () => {
  const since = Math.floor(WED / 1000);
  const rows = [
    mineAt('h1', { title: 'book the ferry', state: 'closed', legal: ['reopen'], with: { agent: 'j2', agentName: 'j2', state: 'closed', since } }),
    agentRow('c1', { title: 'book the ferry', parent: 'h1', to: 'j2', toName: 'j2', from: 'yuki', fromName: 'Yuki', state: 'closed', legal: ['reopen'] }),
    agentRow('e1', { title: 'summarize the notes', state: 'closed', legal: ['reopen'] }),
  ];
  const run = loadCard([facts(rows, { ...utcSeat, counts: { agents: 2 } })], { ...asYuki, now: WED });
  const t = modeTo(run, 'agents');
  assert.equal(sectionOf(run, 'c1'), 'Done', t);
  assert.equal(sectionOf(run, 'e1'), 'Done', t);
  assert.ok(t.includes('>Done <span class="c">2</span>'), t);
  assert.equal(run.el('list').querySelectorAll('[data-more]').length, 0, 'nothing more to show: ' + t);
});
test('a gift said not for me or not done stays in Others for its giver to move', () => {
  const given = (id, over) => row(id, { kind: 'task', given: true, giverName: 'Yuki', from: 'yuki', fromName: 'Yuki', to: 'mia', toName: 'Mia', ...over });
  const rows = [
    given('w2', { title: 'bring the tent', state: 'declined', legal: ['reopen'] }),
    given('w3', { title: 'fix the gate', state: 'failed', legal: ['reopen'], to: 'sam', toName: 'Sam' }),
    given('w4', { title: 'old gift', state: 'closed', legal: ['reopen'] }),
  ];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  const t = modeTo(run, 'others');
  assert.equal(sectionOf(run, 'w2'), null, 'in the list, not a fold: ' + t);
  assert.equal(sectionOf(run, 'w3'), null, t);
  assert.equal(sectionOf(run, 'w4'), 'Done', t);
  for (const line of ['Mia: not for me', "Sam couldn&#39;t finish"]) assert.ok(t.includes(line), line + ': ' + t);
  assert.ok(run.el('pills').innerHTML.includes('Work <span class="cnt">(2)</span>'), run.el('pills').innerHTML);
  assert.ok(!t.includes('Nothing given yet.'), t);
});
// The serial is the row's own field, never read out of the name (#1299,
// deploy's review H2): a name can come in either order and have digits in it
// ("Area51", "R2"). All of a long one ("ak12"); a chosen one by 3 letters.
test("an agent's row says which agent, by its short name, and names it for a screen reader", () => {
  const since = Math.floor(WED / 1000);
  const rows = [
    agentRow('w1', { title: 'one', state: 'claimed', to: 'j1', toName: "Yuki's Unu - j1" }),
    agentRow('w2', { title: 'two', state: 'claimed', to: 'j2', toName: 'Du - j2' }),
    agentRow('w3', { title: 'three', state: 'asked', to: 's1', toName: "Sam's s1" }),
    agentRow('w4', { title: 'four', state: 'claimed', to: 'j3', toName: 'j3 - Area51' }),
    agentRow('w5', { title: 'five', state: 'claimed', to: 'ak12', toName: 'Dek du - ak12' }),
    agentRow('w6', { title: 'six', state: 'claimed', to: 'scout', toName: 'Leader - scout' }),
    mineAt('h7', { title: 'seven', with: { agent: 'j4', agentName: 'R2 - j4', state: 'claimed', since } }),
  ];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  const t = modeTo(run, 'agents');
  for (const [short, name] of [['j1', "Yuki&#39;s Unu - j1"], ['j2', 'Du - j2'], ['s1', 'Sam&#39;s s1'],
    ['j3', 'j3 - Area51'], ['ak12', 'Dek du - ak12'], ['sco', 'Leader - scout'], ['j4', 'R2 - j4']]) {
    assert.ok(t.includes('<span class="av" role="img" aria-label="' + name + '">' + short + '</span>'), short + ': ' + t);
  }
});
test("sections follow the due's own zone", () => {
  const la = { ...ownSeat, zone: 'America/Los_Angeles' };
  const r = mineAt('z1', { due: { day: '2026-10-14', zone: 'America/Los_Angeles' } });
  const early = loadCard([facts([r], la)], { ...asYuki, now: Date.UTC(2026, 9, 14, 6, 0) });
  early.text();
  assert.equal(sectionOf(early, 'z1'), 'Next 7 days', 'still the 13th in Los Angeles');
  const late = loadCard([facts([r], la)], { ...asYuki, now: Date.UTC(2026, 9, 15, 8, 0) });
  const t = late.text();
  assert.equal(sectionOf(late, 'z1'), 'Next 7 days');
  assert.ok(t.includes('<span class="day hot">Wed 14</span>'), t);
});
test('an item due while put off comes back overdue', () => {
  const r = mineAt('p1', { due: dueOn('2026-10-13'), later: { step: 1, until: '2026-10-15' } });
  const wed = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  const t = wed.text();
  assert.equal(sectionOf(wed, 'p1'), 'Later');
  assert.ok(t.includes('back Thu 15'), t);
  const thu = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED + 86400000 });
  const u = thu.text();
  assert.equal(sectionOf(thu, 'p1'), 'Next 7 days');
  assert.ok(u.includes('<span class="day hot">Tue 13</span>'), u);
});
test("a page's Day and Time send a When; No date clears it", () => {
  const rows = [mineAt('r1', { title: 'call the bank', due: dueOn('2026-10-16') }), mineAt('r2', { title: 'water the plants' })];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED, deviceZone: 'Europe/Berlin' });
  const w = whenOn(run);
  openPage(run, 'r1');
  assert.ok(pageOf(run).includes('aria-label="Day: Fri 16"'), pageOf(run));
  openPage(run, 'r2');
  assert.ok(pageOf(run).includes('+ Day'), pageOf(run));
  assert.ok(w.open('day').includes('data-picker="day"'), run.text());
  w.tap('[data-cal-day]', 'calDay', '2026-10-15');
  w.save();
  assert.deepEqual(w.sent().pop(), {
    type: 'act', id: 'r2', action: 'when', due: { day: '2026-10-15' }, repeat: null, zone: 'Europe/Berlin', self: 'yukis-hash',
  });
  assert.ok(pageOf(run).includes('water the plants') && !run.text().includes('data-picker'), 'Set closes the picker, not the page');
  // The harness takes it, and the facts say so.
  run.arrive(facts([rows[0], mineAt('r2', { title: 'water the plants', due: dueOn('2026-10-15') })], utcSeat));
  w.open('time');
  w.tap('[data-wheel]', 'wheel', 'h:3');
  w.save();
  assert.deepEqual(w.sent().pop().due, { day: '2026-10-15', at: '15:00' });
  // No date, on the row that has one.
  openPage(run, 'r1');
  w.open('day');
  w.q('[data-none]')[0].onclick();
  run.text();
  assert.deepEqual([w.sent().pop()].map((p) => [p.due, p.repeat]), [[null, null]]);
});
test('Later puts it off, saying when it is back, and Now brings it back', () => {
  // l3 was put off once and is back (#1022 PR 5, PR 4's M5: Later is offered
  // in the window only), so its next Later is step 2.
  const rows = [mineAt('l1', { title: 'call the bank' }), mineAt('l2', { title: 'fix the gate', later: { step: 1, until: '2026-10-15' } }),
    mineAt('l3', { title: 'mend the fence', later: { step: 1, until: '2026-10-13' } })];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  const tap = (act, id) => run.el('list').querySelectorAll('[data-act]').find((b) => b.dataset.act === act && b.dataset.id === id).onclick();
  openPage(run, 'l1');
  assert.ok(pageOf(run).includes('aria-label="Later · back tomorrow"'), pageOf(run));
  tap('later', 'l1');
  assert.deepEqual([payloads(run.sent).pop()].map((p) => [p.action, p.id]), [['later', 'l1']]);
  openPage(run, 'l3');
  assert.ok(pageOf(run).includes('aria-label="Later · back Mon 19"'), pageOf(run));
  openPage(run, 'l2');
  assert.ok(pageOf(run).includes('data-act="now"'), pageOf(run));
  assert.ok(!pageOf(run).includes('data-act="later"'), 'put off: Now, not Later');
  backFromPage(run);
  assert.ok(buttons(run, 'l2').includes('now'), 'Now in the Later fold');
  tap('now', 'l2');
  assert.deepEqual([payloads(run.sent).pop()].map((p) => [p.action, p.id]), [['now', 'l2']]);
});
test('Someday pages like Done', () => {
  const rows = Array.from({ length: 20 }, (_, i) => mineAt('s' + (i + 1), { later: { step: 4 }, updatedAt: 100 - i }));
  const run = loadCard([facts(rows, { ...utcSeat, counts: { someday: 25 } })], { ...asYuki, now: WED });
  const t = run.text();
  assert.ok(t.includes('>Someday <span class="c">25</span>'), t);
  // **Paged in the open section** (#1127; Yuki, 2026-10-19).
  assert.equal(inFold(run, 's1'), false, 'Someday is folded: ' + t);
  const html = run.el('list').innerHTML;
  assert.equal(foldedAt(html, html.indexOf('data-more="someday"')), false, 'Show 20 more is in a fold: ' + t);
  const more = run.el('list').querySelectorAll('[data-more]');
  assert.deepEqual(more.map((b) => b.dataset.more), ['someday']);
  more[0].onclick();
  assert.deepEqual(payloads(run.sent).filter((p) => p.type === 'more'), [{ type: 'more', list: 'someday', before: 's20' }]);
});
// Review I3: **a dated item put off to Someday says its day, and comes back
// overdue once it has passed** (LLD Proposed 3).
test('a dated Someday item says when it is due, and comes back overdue', () => {
  const r = mineAt('d1', { title: 'renew the passport', due: dueOn('2026-10-20'), later: { step: 4 } });
  const wed = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  const t = wed.text();
  assert.equal(sectionOf(wed, 'd1'), 'Someday');
  assert.ok(t.includes('Someday · due Tue 20 Oct'), t);
  assert.ok(!t.includes('no date ·'), t);
  const after = loadCard([facts([r], utcSeat)], { ...asYuki, now: Date.UTC(2026, 9, 21, 12, 0) });
  const u = after.text();
  assert.equal(sectionOf(after, 'd1'), 'Next 7 days');
  assert.ok(u.includes('<span class="day hot">Tue 20</span>'), u);
});
test("a page's values say how it repeats, and its old notes are its first line", () => {
  const rows = [
    mineAt('r1', { title: 'take out the recycling', due: dueOn('2026-10-13'), repeat: weeklyTue, personNotes: 'blue bin' }),
    mineAt('r2', { title: 'water the plants' }),
  ];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  const t = run.text();
  assert.ok(t.includes('Tue 13 ↻'), 'its day says it repeats: ' + t);
  let s = openPage(run, 'r1');
  assert.ok(s.includes('aria-label="Repeats: Every week on Tuesday"'), s);
  assert.ok(s.includes('<div class="pline">blue bin</div>') && !s.includes('data-notes-edit'), s);
  s = openPage(run, 'r2');
  assert.ok(s.includes('+ Repeats'), s);
});
test('a day word in the title sets the day and is picked out as it is typed', () => {
  const cases = [
    ['buy firewood tomorrow', 'tomorrow', 'Thu 15'],
    ['Call mom Friday', 'Friday', 'Fri 16'],
    ['send the forms WED', 'WED', 'Wed 21'],
    ['pay rent today', 'today', 'Wed 14'],
    ['ring the vet on tue.', 'tue', 'Tue 20'],
  ];
  for (const [title, word, day] of cases) {
    const run = newDraft();
    typeNew(run, title);
    const t = typed(run);
    assert.ok(t.includes('<mark class="dayword">' + word + '</mark>'), title + ': ' + t);
    // Its label as it is now: Preact adds one an update gives it after the
    // attributes it had (#1869 PR 7d).
    const chip = run.el('list').querySelectorAll('[data-pick]').find((b) => b.dataset.pick === 'day');
    assert.ok(chip.className === 'qc hot' && chip.attrs['aria-label'] === 'Day: ' + day, title + ': ' + t);
    assert.ok(run.text().includes('data-new-add'), 'still the page, not redrawn: ' + title);
    // A redraw: Preact draws what changed, never over what's typed (#1869 PR 7d).
    run.ev('render()');
    assert.ok(run.text().includes('<mark class="dayword">' + word + '</mark>'), 'and on a redraw: ' + title);
  }
});
test('a day word taken out of the title unsets the day it set', () => {
  const run = newDraft();
  typeNew(run, 'buy firewood tomorrow');
  const t = typeNew(run, 'buy firewood tomorro') && typed(run);
  assert.ok(!t.includes('<mark') && t.includes('class="qc unset" data-pick="day"'), t);
});
test('a day picked by hand wins over the word, which then stays plain', () => {
  const run = newDraft();
  typeNew(run, 'buy firewood tomorrow');
  pickOpen(run, 'day');
  pressNew(run, 'cal-day', 'calDay', '2026-10-17');
  setPick(run);
  assert.ok(!run.text().includes('<mark'), run.text());
  typeNew(run, 'buy firewood tomorrow!');
  const t = typed(run);
  assert.ok(!t.includes('<mark') && t.includes('Day: Sat 17'), 'the word no longer counts: ' + t);
});
test('not a day word: part of a longer word, a possessive, or a name with a dot', () => {
  for (const title of ['check Monday.com', 'sundays at the pool', 'tomorrowland tickets', 'wednesdays', "prep today's notes", 'shift Mon-Fri']) {
    const run = newDraft();
    typeNew(run, title);
    const t = typed(run);
    assert.ok(!t.includes('<mark'), title + ': ' + t);
    assert.ok(t.includes('class="qc unset" data-pick="day"'), title + ': ' + t);
  }
});
