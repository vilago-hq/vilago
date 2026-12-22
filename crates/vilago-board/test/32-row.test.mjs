// The tasks app's tests for app/parts/32-row.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { titleNow } from './harness.mjs';
import { fieldValue, drawnFor } from './harness.mjs';
import { onScreen } from './harness.mjs';
import { valueOf, newField } from './harness.mjs';
import { here, html, EX, unescape } from './harness.mjs';
import { loadCard, payloads, row, facts } from './harness.mjs';
import { buttons, sectionOf, modeTo, agentRow } from './harness.mjs';
import { openPage, pickOpt, writeAnswer, decideOnPage } from './harness.mjs';
import { forOpen, giving, menuOf, deleteOnPage } from './harness.mjs';
import { lineOf, backFromPage, pageOf, labels } from './harness.mjs';
import { YUKI, asYuki, tap, asMia } from './harness.mjs';
import { seat, lit, m3, agentsFacts } from './harness.mjs';
import { go, type, mias, yukisSeat } from './harness.mjs';
import { press, sets, rowOf, newCard } from './harness.mjs';
import { walkNew, created, answer, VEX } from './harness.mjs';
import { opened, m4, settle, decided } from './harness.mjs';
import { field, saved, shows, peopleCard } from './harness.mjs';
import { openInvite, ownSeat, LIVE_PERSONS, decision } from './harness.mjs';
import { tapPlain, WED, utcSeat, dueOn } from './harness.mjs';
import { mineAt, weeklyTue, whenOn, GIVING } from './harness.mjs';
import { yukisAgents, handable, offerTap, withResults } from './harness.mjs';
import { openButtons, newDraft, typeNew, pickOpen } from './harness.mjs';
import { pressNew, setPick, dropNew, values } from './harness.mjs';
import { typed, addsSent, addNew, inOrder } from './harness.mjs';
import { notesOf, noteBox, typeNote, addNote } from './harness.mjs';
import { reopen } from './harness.mjs';
// **"Mark as done", not "Done"** (#1319, Yuki 2026-10-29): on a task's page
// "Done" read like "close this view".
test('a task of yours offers Mark as done and Later on its page, and a decision Decide', () => {
  const run = loadCard([facts([mineAt('t1', { title: 'call the bank' }), decision('t2', { options: ['Thu 15', 'Fri 16'] })], utcSeat)], { ...asYuki, now: WED });
  assert.deepEqual(labels(run, 't1'), ['Mark as done']);
  assert.ok(pageOf(run).includes('<button data-act="close" data-id="t1" class="pbtn solid">Mark as done</button>'), pageOf(run));
  assert.ok(/data-act="later" data-id="t1" class="pbtn"[^>]*>.*Later</.test(pageOf(run)), pageOf(run));
  openPage(run, 't2');
  assert.ok(pageOf(run).includes('class="pbtn solid">Decide</button>'), pageOf(run));
  assert.ok(!pageOf(run).includes('data-act="decline"') && !pageOf(run).includes('data-act="fail"'), 'no Not for me, no Can\'t do it');
});
test("an agent's task you asked for offers Reopen once it is settled, and nothing while it works", () => {
  const mine = { kind: 'agent', from: 'yuki', to: 'j1', fromName: 'Yuki', toName: 'j1' };
  const run = loadCard([facts([
    row('t1', mine),
    row('t2', { ...mine, state: 'closed', legal: ['reopen'] }),
  ], YUKI)], asYuki);
  run.text();
  assert.deepEqual(labels(run, 't1'), [], 'Delete is in ⋯ (Task 8)');
  assert.deepEqual(labels(run, 't2'), ['Reopen']);
});
test('Decide with nothing picked and nothing written sends nothing, and says so', () => {
  const run = loadCard([facts([decision('t1', { options: ['Thu 15', 'Fri 16'] })], ownSeat)], asYuki);
  openPage(run, 't1');
  decideOnPage(run, 't1');
  assert.equal(run.sent.length, 0, 'nothing sent');
  assert.ok(pageOf(run).includes('Write your answer, then tap Decide.'), pageOf(run));
  pickOpt(run, 'Thu 15');
  decideOnPage(run, 't1');
  assert.deepEqual(payloads(run.sent), [
    { type: 'act', id: 't1', action: 'decide', to: null, self: 'yukis-hash', note: 'Thu 15' },
  ]);
});
test('a refused tap is shown on its row to the tapper only, until the row moves', () => {
  const refused = { type: 'refused', to: 'yuki', row: 't1', text: 'a fail needs a note saying what stopped it' };
  // The answer to Yuki's own tap, which the card is still waiting on (#1532).
  const yuki = loadCard([facts([row('t1')], YUKI)], asYuki);
  yuki.text();
  tap(yuki, 't1', 'close');
  yuki.arrive(refused);
  assert.ok(yuki.text().includes('a fail needs a note'), yuki.text());
  const other = loadCard([facts([row('t1')], YUKI)], { selfAddr: 'someone-else' });
  other.arrive(refused);
  assert.ok(!other.text().includes('a fail needs a note'), other.text());
  yuki.arrive(facts([row('t1', { state: 'claimed' })], YUKI));
  assert.ok(!yuki.text().includes('a fail needs a note'), 'gone once the row moved');
});
test('a row quotes no note, and its page shows its lines, not its acts', () => {
  const note = (act, text, at) => ({ by: 'j1', act, at, text });
  const run = loadCard([facts([row('t1', {
    notes: [note('asked', 'first ask', 1), note('handed back', 'not mine', 2), note('reopened', 'try again', 3)],
    lines: [lineOf('j1', 'j1', 'a line'), lineOf('mia', 'Mia', 'a later line')],
  })])]);
  const t = run.text();
  assert.ok(!t.includes('<div class="quote">') && !t.includes('first ask'), 'only a decision quotes (#1074): ' + t);
  const sh = openPage(run, 't1') && pageOf(run);
  assert.ok(sh.indexOf('j1: </span>a line') < sh.indexOf('Mia: </span>a later line'), 'oldest first: ' + sh);
  // **A task is data and state** (LLD): its acts are not a timeline.
  assert.ok(!sh.includes('not mine') && !sh.includes('try again'), sh);
});
test('an answer is capped at 500 characters, counted as a person counts them', () => {
  const run = loadCard([facts([decision('t1', { verb: 'answer', title: 'which hotel?' })], ownSeat)], asYuki);
  openPage(run, 't1');
  writeAnswer(run, 't1', 'x'.repeat(501));
  decideOnPage(run, 't1');
  assert.equal(run.sent.length, 0, 'nothing sent');
  assert.ok(run.text().includes('at most 500 characters; this one is 501'), run.text());
  // 500 CJK characters are 1,500 bytes: a byte count would refuse them.
  writeAnswer(run, 't1', '字'.repeat(500));
  decideOnPage(run, 't1');
  assert.equal(run.sent.length, 1, 'sent');
});
test('a row from another chat says where it lives, and one from this chat does not', () => {
  const run = loadCard([facts([row('t1', { room: 'Crew' }), row('t2')])]);
  const t = run.text();
  const t1 = t.slice(t.indexOf('id="row-t1"'), t.indexOf('id="row-t2"'));
  const t2 = t.slice(t.indexOf('id="row-t2"'));
  assert.ok(t1.includes(' · in Crew'), t1);
  assert.ok(!t2.includes(' · in '), t2);
});
test('nothing from a row reaches the markup', () => {
  const hostile = '<img src=x onerror=alert(1)>';
  const run = loadCard([facts([row('t1', {
    pointer: hostile, toName: hostile, title: hostile, room: hostile,
    notes: [{ by: hostile, act: hostile, at: 1, text: hostile }, { by: 'j1', act: 'asked', at: 2, text: hostile }],
  })])]);
  assert.ok(!run.text().includes('<img'), run.text());
});
// **The notes list stays fresh** (the final review's M2, M3): each note's
// time, a way to ask again after a reopen's replay, and a note already held
// for the same time not asked for again.
test("a group's card lists an envoy's notes with their time, asks again, and reads a held note once", () => {
  const run = loadCard([facts([row('t1')], { ...YUKI, envoys: [VEX.envoy] })], { ...asYuki, echo: false });
  run.text();
  run.arrive({ ...VEX.notes, notes: [{ ...VEX.notes.notes[0], at: Math.floor(Date.now() / 1000) - 120 }] });
  assert.ok(run.text().includes('2 minutes ago'), run.text());
  const asks = () => payloads(run.sent).filter((p) => p.type === 'envoyNotes' || p.type === 'envoyNote').length;
  press(run, '[data-envoy-notes]');
  assert.equal(asks(), 1, 'asked again');
  press(run, '[data-envoy-note]');
  assert.equal(asks(), 2, 'the note asked for');
  run.arrive(VEX.note);
  press(run, '[data-envoy-note]');
  assert.equal(asks(), 2, 'a note held for the same time is not asked for again');
});
test("a seat card draws no envoys, and a group with none draws no Envoys part", () => {
  const seatRun = loadCard([facts([], { ...yukisSeat, envoys: [VEX.envoy] })], asYuki);
  assert.ok(!seatRun.text().includes('data-envoy-notes'), seatRun.text());
  const group = loadCard([facts([row('t1')], YUKI)], asYuki);
  assert.ok(!group.text().includes('Envoys <span'), group.text());
});
test("an envoy's Job page says its Job is its standing instructions and public, at most 3,000", () => {
  const page = (envoy) => {
    const run = loadCard([facts([], seat([])), agentsFacts([m3({ envoy, job: { title: 'Door', sha: 's1' } })])],
      { ...asMia, hash: '#agent-m3-job', echo: false });
    run.arrive({ v: 1, kind: 'agentconfig.job', agent: 'm3', title: 'Door', details: 'Greet them.', sha: 's1' });
    return unescape(run.text());
  };
  const t = page(true);
  assert.ok(t.includes("m3's Job is its standing instructions; what you tell it in this chat stays here."), t);
  assert.ok(t.includes('write rules, not private facts. Up to 3,000 characters.'), t);
  assert.ok(t.includes('maxlength="3000"'), t);
  const plain = page(false);
  assert.ok(!plain.includes('maxlength="3000"') && plain.includes('reads the details at the start'), plain);
});
test("an envoy's soul is the default, with nothing to edit", () => {
  const run = loadCard([facts([], seat([])), agentsFacts([m3({ envoy: true })])], { ...asMia, hash: '#agent-m3' });
  const t = run.text();
  assert.ok(t.includes('an envoy&#39;s Job is its only standing instructions'), t);
  assert.ok(!t.includes('data-soul-open'), t);
});
test('an agent made in New agent sends no envoy', () => {
  const run = newCard('#new-agent');
  walkNew(run);
  press(run, '[data-new-create]');
  assert.equal(created(run)[0].envoy, undefined);
});
test("New agent's back link goes where the flow began", () => {
  for (const [hash, back] of [['#new-agent', '#agents'], ['#new-agent~row-t5', '#row-t5']]) {
    const run = newCard(hash, {}, [rowOf('t5')]);
    run.text();
    press(run, '[data-go]', (b) => b.className === 'back');
    assert.equal(run.location.hash, back, hash);
  }
});
test('the Agents tab offers New agent, which opens the flow with the bar under it', () => {
  const run = newCard('#agents');
  let t = press(run, '[data-new-open]');
  assert.equal(run.location.hash, '#new-agent');
  t = go(run, 'new-agent');
  assert.ok(t.includes('Job title') && t.includes('Job details'), t);
  assert.equal(lit(run), 'agents', 'the bar, Agents lit (#1105)');
});
test('New agent walks Job, Runs on and Create, and Create sends the golden example', () => {
  const run = newCard('#new-agent~row-t5', {}, [rowOf('t5')]);
  let t = run.text();
  assert.ok(t.includes('data-newstep="runs" disabled'), 'no Next before a title: ' + t);
  t = walkNew(run);
  assert.ok(t.includes('Create this agent?') && t.includes('Delta Chat developer') && t.includes('A new agent on cc'), t);
  assert.equal(created(run).length, 0, 'nothing is sent before Create');
  // Tapped twice before the page redraws.
  const create = run.el('list').querySelectorAll('[data-new-create]')[0];
  create.onclick();
  create.onclick();
  const sent = created(run);
  assert.equal(sent.length, 1, 'Create sends once');
  assert.match(sent[0].request, /^[0-9a-f]{16}$/);
  assert.deepEqual({ ...sent[0], request: EX.create.request }, EX.create);
});
test('the making shows what the harness says, and the made agent is a page away', () => {
  const run = newCard('#new-agent~row-t5', {}, [rowOf('t5')]);
  walkNew(run);
  let t = press(run, '[data-new-create]');
  assert.ok(t.includes('Making it') && t.includes('cc answered'), t);
  answer(run, 'creating');
  t = run.text();
  assert.ok(t.includes('<span class="ok">') && t.includes('ring sm'), 'the provider answered, the agent is being set up: ' + t);
  answer(run, 'created');
  t = unescape(run.text());
  assert.ok(t.includes('j3 is made') && t.includes("Open j3's page"), t);
  assert.ok(t.includes('Finished? Close the app with ‹ at the top.'), t);
  press(run, '[data-new-done]', (b) => b.dataset.newDone === 'agent-j3');
  assert.equal(run.location.hash, '#agent-j3');
});
test("Done goes back where the flow began: the task's row, else Agents", () => {
  for (const [hash, back] of [['#new-agent~row-t5', '#row-t5'], ['#new-agent', '#agents']]) {
    const run = newCard(hash, {}, [rowOf('t5')]);
    walkNew(run);
    press(run, '[data-new-create]');
    answer(run, 'created');
    press(run, '[data-new-done]', (b) => !b.dataset.newDone.startsWith('agent-'));
    assert.equal(run.location.hash, back, hash);
  }
});
test('back on its row, a finished flow outlines the row and says how to close the app', () => {
  const run = newCard('#new-agent~row-t5', {}, [rowOf('t5')]);
  walkNew(run);
  press(run, '[data-new-create]');
  answer(run, 'created');
  press(run, '[data-new-done]', (b) => b.dataset.newDone === 'row-t5');
  run.fire('hashchange');
  let t = run.text();
  assert.ok(t.includes('class="item focused" id="row-t5"'), t);
  assert.ok(!t.includes('<div class="sheet"'), 'outlined, not opened, on the way back from a flow');
  assert.equal(run.el('foot').textContent, 'Finished? Close the app with ‹ at the top.');
  // The harness closes the row: it stays outlined through the redraw.
  run.arrive(facts([{ ...rowOf('t5'), state: 'closed', legal: [] }], yukisSeat));
  t = run.text();
  assert.ok(t.includes('class="item done focused" id="row-t5"'), t);
  go(run, 'agents');
  go(run, 'tasks');
  assert.notEqual(run.el('foot').textContent, 'Finished? Close the app with ‹ at the top.');
});
test('a refused making says why, and Start again keeps the Job and makes a new request', () => {
  const run = newCard('#new-agent');
  walkNew(run);
  press(run, '[data-new-create]');
  answer(run, 'created_refused');
  let t = run.text();
  assert.ok(t.includes('Not made') && t.includes('another agent of yours is being made'), t);
  t = press(run, '[data-new-again]');
  assert.equal(valueOf(run, '[data-new]', newField('title')), 'Delta Chat developer', 'the Job is kept: ' + t);
  walkNew(run);
  press(run, '[data-new-create]');
  const sent = created(run);
  assert.equal(sent.length, 2);
  assert.notEqual(sent[0].request, sent[1].request, 'a new request, which the harness has not seen');
});
test("Don't create it sends nothing, and the next New agent starts empty", () => {
  const storage = new Map();
  const run = newCard('#new-agent', { storage });
  walkNew(run);
  press(run, '[data-new-done]');
  assert.equal(run.location.hash, '#agents');
  assert.equal(created(run).length, 0);
  const t = go(run, 'new-agent');
  assert.equal(valueOf(run, '[data-new]', newField('title')), '', 'the title is empty again: ' + t);
});
test('a flow reopened after Create shows the making from the replay, and sends nothing again', () => {
  const storage = new Map();
  const first = newCard('#new-agent', { storage });
  walkNew(first);
  press(first, '[data-new-create]');
  const request = created(first)[0].request;
  // The app closed and opened again: the replay holds the harness's answers.
  const again = loadCard([facts([], yukisSeat), EX.facts, { ...EX.creating, request }],
    { ...asYuki, hash: '#new-agent', storage });
  let t = again.text();
  assert.ok(t.includes('Making it') && t.includes('ring sm'), t);
  assert.equal(created(again).length, 0, 'not sent again');
  again.arrive({ ...EX.created, request });
  t = again.text();
  assert.ok(t.includes('j3 is made'), t);
});
test('an answer to another request changes nothing on this flow', () => {
  const run = newCard('#new-agent');
  walkNew(run);
  press(run, '[data-new-create]');
  run.arrive({ ...EX.created, request: '0000000000000000' });
  const t = run.text();
  assert.ok(t.includes('Making it') && !t.includes('j3 is made'), t);
});
test('a row that opens New agent offers Make an agent, which opens the flow for that row', () => {
  const run = newCard('', {}, [rowOf('t5'), row('t6', { kind: 'task', to: 'yuki', toName: 'Yuki', opens: 'setup-later' })]);
  // **On its sheet** (#1074): a row carries no buttons but a circle.
  const flows = (id) => {
    openPage(run, id);
    return run.el('list').querySelectorAll('[data-opens]');
  };
  assert.equal(flows('t6').length, 0, 'only a flow this version has gets a button');
  const opens = flows('t5');
  assert.deepEqual(opens.map((b) => [b.dataset.opens, b.dataset.row]), [['new-agent', 't5']]);
  opens[0].onclick();
  assert.equal(run.location.hash, '#new-agent~row-t5');
  const t = go(run, 'new-agent~row-t5');
  assert.ok(t.includes('Tasks'), 'back goes to Tasks: ' + t);
});
test('a row that opens the Ideas list offers See ideas, which opens it (#1001)', () => {
  const t8 = row('t8', { kind: 'task', to: 'yuki', toName: 'Yuki', from: 'j1', fromName: 'j1', title: 'learn about ideas',
    pointer: 'ideas', opens: 'ideas' });
  const run = newCard('', {}, [t8]);
  openPage(run, 't8');
  const b = run.el('list').querySelectorAll('[data-opens]');
  assert.deepEqual(b.map((x) => [x.dataset.opens, x.dataset.row]), [['ideas', 't8']]);
  assert.ok(run.text().includes('data-row="t8">See ideas</button>'), run.text());
  b[0].onclick();
  assert.equal(run.location.hash, '#ideas~row-t8');
  go(run, 'ideas~row-t8');
  assert.equal(run.el('sub').textContent, 'Ideas');
});
test("a row's flow button is drawn only on a seat card, and only while the row is live", () => {
  const group = loadCard([facts([rowOf('t5')], YUKI)], asYuki);
  group.text();
  assert.equal(group.el('list').querySelectorAll('[data-opens]').length, 0, 'a group card');
  const done = newCard('', {}, [{ ...rowOf('t5'), state: 'done' }]);
  done.text();
  assert.equal(done.el('list').querySelectorAll('[data-opens]').length, 0, 'a done row');
});
test('nothing typed into New agent reaches the markup', () => {
  const run = newCard('#new-agent');
  const t = walkNew(run, '<img src=x onerror=alert(1)>', '<script>x</script>');
  assert.ok(!t.includes('<img src=x') && !t.includes('<script>x'), t);
  assert.ok(t.includes('&lt;img src=x onerror=alert(1)&gt;'), t);
});
// **An answer that arrives while the sheet is closed is kept** (#966, the
// final review's Important 3): closing it while it makes the invite, then
// opening it again, shows the link -- not a fresh form a second tap of which
// would make a second invite. Done, after it is seen, starts afresh, and a
// tap outside the sheet closes it as Close does.
test('an answer that arrives while the sheet is closed is there when it opens again', () => {
  const run = peopleCard();
  openInvite(run);
  run.el('list').querySelectorAll('[data-invite-send]')[0].onclick();
  const req = payloads(run.sent)[0].request;
  run.el('list').querySelectorAll('[data-invite-close]')[0].onclick();
  assert.ok(!run.text().includes('<div class="sheet"'), 'closed');
  run.arrive({ ...EX.invite_result, request: req });
  let t = openInvite(run);
  assert.ok(t.includes(EX.invite_result.link), t);
  assert.equal(payloads(run.sent).length, 1, 'no second invite');
  const scrim = run.el('list').querySelectorAll('[data-scrim]')[0];
  scrim.onclick({ target: scrim });
  assert.ok(!run.text().includes('<div class="sheet"'), 'a tap outside closes it');
  t = openInvite(run);
  assert.ok(t.includes('data-invite-send') && !t.includes(EX.invite_result.link), 'afresh: ' + t);
});
test("a page's Repeats sets a weekly repeat with its day", () => {
  const run = loadCard([facts([mineAt('r1', { title: 'take out the recycling', due: dueOn('2026-10-13') })], utcSeat)],
    { ...asYuki, now: WED, deviceZone: 'UTC' });
  openPage(run, 'r1');
  const w = whenOn(run);
  w.open('repeats');
  assert.equal(w.summary(), "Doesn't repeat");
  w.pickType('weekly');
  assert.equal(w.summary(), 'Every week on Tuesday', 'its own day');
  const days = w.q('[data-rep-day]').map((b) => b.dataset.repDay);
  assert.deepEqual(days, ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'], 'Monday first');
  w.tap('[data-rep-day]', 'repDay', 'fri');
  assert.equal(w.summary(), 'Every week on Tue and Fri');
  w.set('.repevery', '2');
  assert.equal(w.summary(), 'Every 2 weeks on Tue and Fri');
  w.tap('[data-rep-end]', 'repEnd', 'date');
  w.set('.repuntil', '2027-06-30');
  assert.equal(w.summary(), 'Every 2 weeks on Tue and Fri, until 30 Jun 2027');
  w.save();
  const p = w.sent().pop();
  assert.deepEqual(p.due, { day: '2026-10-13' });
  assert.deepEqual(p.repeat, { rule: { type: 'weekly', every: 2, days: ['tue', 'fri'] }, until: '2027-06-30' });
});
test('monthly each and on the', () => {
  const run = loadCard([facts([mineAt('r1', { due: dueOn('2026-10-13') })], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'r1');
  const w = whenOn(run);
  w.open('repeats');
  w.pickType('monthly');
  assert.equal(w.summary(), 'Monthly on the 13th', 'its own day of the month');
  w.tap('[data-rep-date]', 'repDate', '1');
  assert.equal(w.summary(), 'Monthly on the 1st and 13th');
  w.tap('[data-rep-mode]', 'repMode', 'the');
  w.set('.repnth', 'second');
  w.set('.repwhat', 'tue');
  assert.equal(w.summary(), 'Every month on the second Tuesday');
  w.save();
  assert.deepEqual(w.sent().pop().repeat, { rule: { type: 'monthly', every: 1, on: { the: { nth: 'second', what: { day: 'tue' } } } } });
  w.open('repeats');
  w.pickType('monthly');
  w.tap('[data-rep-mode]', 'repMode', 'the');
  w.set('.repwhat', 'weekday');
  w.save();
  assert.deepEqual(w.sent().pop().repeat.rule.on.the.what, 'weekday');
});
test('a repeat with no day sets today', () => {
  const run = loadCard([facts([mineAt('r1', { title: 'water the plants' })], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'r1');
  const w = whenOn(run);
  w.open('repeats');
  w.pickType('daily');
  w.save();
  const p = w.sent().pop();
  assert.deepEqual(p.due, { day: '2026-10-14' });
  assert.deepEqual(p.repeat, { rule: { type: 'daily', every: 1 } });
});
test('Never clears the repeat, and Set with nothing changed sends nothing', () => {
  const run = loadCard([facts([mineAt('r1', { due: dueOn('2026-10-13'), repeat: weeklyTue })], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'r1');
  const w = whenOn(run);
  w.open('repeats');
  assert.equal(w.summary(), 'Every week on Tuesday');
  w.save();
  assert.equal(w.sent().length, 0, 'nothing changed, nothing sent');
  w.open('repeats');
  w.pickType('never');
  w.save();
  const p = w.sent().pop();
  assert.equal(p.repeat, null);
  assert.deepEqual(p.due, { day: '2026-10-13' }, 'the due as it was');
});
test("a page's picker keeps what was picked when facts arrive", () => {
  const rows = [mineAt('r1', { due: dueOn('2026-10-13') })];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'r1');
  const w = whenOn(run);
  w.open('repeats');
  w.pickType('weekly');
  run.arrive(facts(rows, utcSeat));
  const t = run.text();
  assert.ok(t.includes('data-picker="repeats"'), 'still open: ' + t);
  assert.equal(w.summary(), 'Every week on Tuesday', 'Weekly kept');
  w.save();
  assert.equal(w.sent().pop().repeat.rule.type, 'weekly');
});
test('Later is offered only in the window, and Now only while put off', () => {
  const rows = [
    mineAt('w1', { title: 'in the window', due: dueOn('2026-10-15') }),
    mineAt('p1', { title: 'put off', later: { step: 1, until: '2026-10-19' } }),
    mineAt('b1', { title: 'back again', later: { step: 1, until: '2026-10-13' } }),
  ];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  const acts = (id) => {
    openPage(run, id);
    const s = pageOf(run);
    return { later: s.includes('data-act="later"'), now: s.includes('data-act="now"') };
  };
  assert.deepEqual(acts('w1'), { later: true, now: false });
  assert.deepEqual(acts('p1'), { later: false, now: true });
  assert.deepEqual(acts('b1'), { later: true, now: false }, 'its day has come: back in the window');
});
test('the Work count is the window and what needs your OK', () => {
  const rows = [
    mineAt('a', { due: dueOn('2026-10-14') }),
    mineAt('b'),
    mineAt('c', { later: { step: 1, until: '2026-10-19' } }),
    mineAt('d', { later: { step: 4 } }),
  ];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  run.text();
  assert.ok(run.el('pills').innerHTML.includes('Work <span class="cnt">(1)</span>'), run.el('pills').innerHTML);
});
test('a date in another year says its year', () => {
  const run = loadCard([facts([mineAt('y1', { due: dueOn('2027-01-05') })], utcSeat)], { ...asYuki, now: WED });
  const t = run.text();
  assert.ok(t.includes('due Tue 5 Jan 2027'), t);
});
// PR 5's final review (C1): **an item its own person posted** -- every repeat
// after the first -- **is theirs to act on from their own chat**, and Delete
// is its Withdraw there.
test("a person's own item has Delete in ⋯ on their own card, once, and nothing on a group card", () => {
  const self = row('s1', { kind: 'task', from: 'yuki', fromName: 'Yuki', legal: [...LIVE_PERSONS, 'when', 'later', 'notes'] });
  const group = loadCard([facts([self], YUKI)], asYuki);
  openPage(group, 's1');
  assert.ok(!pageOf(group).includes('data-page-menu') && !pageOf(group).includes('data-delete'), 'not from a group card: ' + pageOf(group));
  const own = loadCard([facts([self], ownSeat)], asYuki);
  openPage(own, 's1');
  assert.equal(menuOf(own), 'delete', 'Delete is its Withdraw');
});
// PR 5's final review (M-a, re-graded): **No date on a repeating item clears
// the repeat with the day**, rather than setting today.
test('No date on a repeating item clears its repeat', () => {
  const run = loadCard([facts([mineAt('r1', { due: dueOn('2026-10-15'), repeat: weeklyTue })], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'r1');
  const w = whenOn(run);
  w.open('day');
  w.q('[data-none]')[0].onclick();
  run.text();
  const p = w.sent().pop();
  assert.equal(p.due, null);
  assert.equal(p.repeat, null);
});
test('the one given a task sees who it is from and where', () => {
  const gift = (id, over) => row(id, { kind: 'task', legal: LIVE_PERSONS, from: 'sam', fromName: 'Sam', giverName: 'Sam', forName: 'Sam', ...over });
  const run = loadCard([facts([gift('g1', { title: 'fix the tap', room: 'Trip' }), gift('g2', { title: 'book the ferry', between: true })], utcSeat)],
    { ...asYuki, now: WED });
  const t = run.text();
  assert.ok(t.includes('from Sam · in Trip'), t);
  assert.ok(t.includes('from Sam · just you two'), t);
  assert.ok(!t.includes('for Sam'), 'said once: ' + t);
});
test("what you gave: your page's For hands it on or takes it back, and ⋯ deletes it", () => {
  const given = (id, over) => row(id, { kind: 'task', given: true, giverName: 'Yuki', from: 'yuki', fromName: 'Yuki', ...over });
  const rows = [
    given('w1', { title: 'pack the kit', to: 'sam', toName: 'Sam', state: 'claimed', legal: ['close', 'decide', 'decline', 'fail', 'reassign', 'cancel'] }),
    given('w2', {
      title: 'bring the tent', to: 'mia', toName: 'Mia', state: 'declined', legal: ['reopen', 'comment', 'note', 'reassign', 'cancel'],
      due: dueOn('2026-10-16'), lines: [lineOf('mia', 'Mia', 'no room in my car')],
    }),
  ];
  const run = loadCard([facts(rows, utcSeat), yukisAgents], { ...asYuki, now: WED });
  const t = modeTo(run, 'others');
  assert.ok(t.includes('id="row-w1"') && t.includes('id="row-w2"'), t);
  for (const line of ['Sam is working on it', 'Mia: not for me', '<span class="day">Fri 16</span>']) assert.ok(t.includes(line), line + ': ' + t);
  const s = openPage(run, 'w2');
  assert.ok(s.includes('Mia: </span>no room in my car'), 'her line is on the page: ' + s);
  assert.ok(s.includes('aria-label="For: Mia"') && !/data-pvalue="day"(?! disabled)/.test(s), 'For is yours, her day is not: ' + s);
  forOpen(run, 'w2');
  run.arrive(giving('w2', GIVING.people));
  let f = run.text();
  const picks = onScreen(run, '[data-for-pick]').map((b) => b.dataset.forPick);
  assert.deepEqual(picks, ['me', 'person:sam', 'person:mia'], 'Me and people, no agents (LLD proposed 11): ' + f);
  assert.ok(/data-for-pick="person:mia" aria-pressed="true"/.test(f), 'Mia has it: ' + f);
  pressNew(run, 'for-pick', 'forPick', 'me');
  setPick(run);
  assert.deepEqual(payloads(run.sent).pop(), { type: 'act', id: 'w2', action: 'reassign', to: 'yuki', self: 'yukis-hash', note: '' });
  forOpen(run, 'w2');
  pressNew(run, 'for-pick', 'forPick', 'person:sam');
  setPick(run);
  assert.deepEqual(payloads(run.sent).pop(), { type: 'act', id: 'w2', action: 'reassign', to: 'sam', self: 'yukis-hash', note: '' });
  openPage(run, 'w1');
  assert.equal(menuOf(run), 'cancel', "a gift's Delete is its giver's cancel");
  deleteOnPage(run);
  assert.equal(payloads(run.sent).pop().action, 'cancel');
  assert.equal(pageOf(run), '', 'Delete closes the page');
  modeTo(run, 'agents');
  assert.ok(!run.text().includes('id="row-w1"'), "not agents' work: " + run.text());
});
test('a group card has no For, and gives nothing from a row', () => {
  const group = loadCard([facts([row('w1', { kind: 'task', given: true, to: 'sam', toName: 'Sam' })], YUKI)], asYuki);
  const t = group.text();
  assert.equal(group.el('list').querySelectorAll('[data-add-for-open]').length, 0);
  openPage(group, 'w1');
  assert.ok(!pageOf(group).includes('data-give-other'), pageOf(group));
});
// The final review's C2: **Not for me, on a task someone gave you**, from
// your own chat, with why.
test('a task given to you is handed back with For, or deleted; never Not for me', () => {
  const gift = row('g1', { kind: 'task', legal: [...LIVE_PERSONS, 'hand', 'note', 'title'], from: 'sam', fromName: 'Sam', giverName: 'Sam', title: 'fix the tap' });
  const run = loadCard([facts([gift], utcSeat), yukisAgents], { ...asYuki, now: WED });
  run.text();
  assert.ok(!buttons(run, 'g1').includes('decline'), 'not on its row: ' + run.text());
  const s = openPage(run, 'g1');
  assert.ok(!s.includes('data-act="decline"') && !s.includes('Not for me'), s);
  assert.equal(menuOf(run), 'delete');
  forOpen(run, 'g1');
  run.arrive(giving('g1', [{ id: 'sam', name: 'Sam', rooms: [] }, { id: 'mia', name: 'Mia', rooms: [] }]));
  const f = run.text();
  assert.deepEqual(onScreen(run, '[data-for-pick]').map((b) => b.dataset.forPick),
    ['me', 'agent:j1', 'agent:j2', 'person:sam', 'person:mia'], 'the holder may give it to an agent of theirs: ' + f);
  pressNew(run, 'for-pick', 'forPick', 'person:sam');
  setPick(run);
  assert.deepEqual(payloads(run.sent).pop(), { type: 'act', id: 'g1', action: 'reassign', to: 'sam', self: 'yukis-hash', note: '' });
  const group = loadCard([facts([gift], YUKI)], asYuki);
  group.text();
  assert.ok(!buttons(group, 'g1').includes('decline'), 'not on a group card');
});
// The final review's I2: **a gift that's done is done** -- nothing on it
// undoes it.
test("a gift that's done offers its giver nothing to undo it", () => {
  const done = row('w9', {
    kind: 'task', given: true, giverName: 'Yuki', from: 'yuki', fromName: 'Yuki', to: 'sam', toName: 'Sam',
    state: 'closed', legal: ['reopen'], title: 'pack the kit',
  });
  const run = loadCard([facts([done], utcSeat)], { ...asYuki, now: WED });
  const t = modeTo(run, 'others');
  assert.ok(t.includes('id="row-w9"'), t);
  assert.ok(t.includes('Sam finished'), t);
  openPage(run, 'w9');
  const s = pageOf(run);
  for (const a of ['data-give-other', 'data-act="cancel"', 'data-act="reassign"']) assert.ok(!s.includes(a), a + ': ' + s);
});
test('an offer shows on its page, and Give it to j2 sends a yes', () => {
  const r = handable('h1', { offers: [{ agent: 'j2', agentName: 'j2', note: 'compare three-row SUVs' }] });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  const t = openPage(run, 'h1');
  assert.ok(t.includes('<div class="poffer"><div class="pwhen"><b>j2</b> offers</div>'), t);
  assert.ok(t.includes('I could do that for you: compare three-row SUVs'), t);
  assert.ok(t.includes('Give it to j2</button>') && t.includes('No thanks</button>'), t);
  offerTap(run, 'h1', true);
  assert.deepEqual(payloads(run.sent).pop(), { type: 'act', id: 'h1', action: 'offer', to: 'j2', yes: true, self: 'yukis-hash', note: '' });
});
test('No thanks sends a no', () => {
  const r = handable('h1', { offers: [{ agent: 'j2', agentName: 'j2' }] });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'h1');
  offerTap(run, 'h1', false);
  assert.deepEqual(payloads(run.sent).pop(), { type: 'act', id: 'h1', action: 'offer', to: 'j2', yes: false, self: 'yukis-hash', note: '' });
});
test("For on your own item lists Me, your agents and people; an agent is given it, a person handed it", () => {
  const run = loadCard([facts([handable('h2')], utcSeat), yukisAgents], { ...asYuki, now: WED });
  openPage(run, 'h2');
  const asks = () => payloads(run.sent).filter((p) => p.type === 'giving');
  forOpen(run, 'h2');
  assert.deepEqual(asks(), [{ type: 'giving', for: 'h2' }], 'asks whom this one can go to');
  assert.ok(run.text().includes('Finding who you can give it to'), run.text());
  run.arrive(giving('h2', GIVING.people));
  const f = run.text();
  assert.deepEqual(onScreen(run, '[data-for-pick]').map((b) => b.dataset.forPick),
    ['me', 'agent:j1', 'agent:j2', 'person:sam', 'person:mia'], f);
  assert.ok(/data-for-pick="me" aria-pressed="true"/.test(f), f);
  assert.equal(onScreen(run, '[data-in-pick]').length, 0, 'no In on a page: it stays in its chat');
  pressNew(run, 'for-pick', 'forPick', 'agent:j2');
  setPick(run);
  assert.deepEqual(payloads(run.sent).pop(), { type: 'act', id: 'h2', action: 'hand', to: 'j2', self: 'yukis-hash', note: '' });
  // **Given at once** (#1095): j2's now, so For is text while it works it.
  assert.ok(/data-pvalue="for" disabled aria-label="For: Du - j2"/.test(pageOf(run)), pageOf(run));
  const sam = loadCard([facts([handable('h2')], utcSeat), yukisAgents], { ...asYuki, now: WED });
  openPage(sam, 'h2');
  forOpen(sam, 'h2');
  sam.arrive(giving('h2', GIVING.people));
  sam.text();
  pressNew(sam, 'for-pick', 'forPick', 'person:sam');
  setPick(sam);
  assert.deepEqual(payloads(sam.sent).pop(), { type: 'act', id: 'h2', action: 'reassign', to: 'sam', self: 'yukis-hash', note: '' });
  assert.ok(pageOf(sam).includes('aria-label="For: Sam"'), 'handed at once: ' + pageOf(sam));
  const before = sam.sent.length;
  forOpen(sam, 'h2');
  setPick(sam);
  assert.equal(sam.sent.length, before + 1, 'Sam, unchanged: only the ask goes');
});
test('Agents lists what an agent is doing for you', () => {
  const since = Math.floor(Date.UTC(2026, 9, 14, 14, 5) / 1000);
  const r = handable('h3', { with: { agent: 'j2', agentName: 'j2', state: 'claimed', since } });
  const run = loadCard([facts([r, handable('h9', { title: 'call the bank' })], utcSeat), yukisAgents], { ...asYuki, now: WED });
  run.text();
  assert.equal(sectionOf(run, 'h9'), 'Someday');
  const t = modeTo(run, 'agents');
  assert.ok(t.includes('id="row-h3"'), t);
  assert.ok(t.includes('Working on it · you gave it'), t);
  openPage(run, 'h3');
  assert.ok(!pageOf(run).includes('data-hand-open'), 'already with j2: ' + pageOf(run));
});
test('a done item says who did it in a green band, with Not done yet, and its result in its note', () => {
  const at = Math.floor(WED / 1000) - 40 * 60;
  const r = mineAt('h4', {
    title: 'research SUVs', state: 'closed', legal: ['reopen', 'note'],
    with: { agent: 'j2', agentName: 'Du - j2', state: 'closed', since: 1790000000 },
    outcome: { by: 'j2', byName: 'Du - j2', act: 'closed', at, text: 'Three fit: Highlander, Pilot, Telluride.' },
    lines: [lineOf('j2', 'Du - j2', 'Three fit: Highlander, Pilot, Telluride.')],
  });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  const t = run.text();
  assert.ok(t.includes('done by Du - j2'), t);
  const s = openPage(run, 'h4');
  assert.ok(s.includes('<div class="pband">') && s.includes('<b class="pok">Done</b> by <b>Du - j2</b> · 40m'), s);
  assert.ok(s.includes('<button data-act="reopen" data-id="h4" class="pbtn">Not done yet</button>'), s);
  assert.ok(s.includes('Du - j2: </span>Three fit'), 'its result is its note: ' + s);
  assert.ok(!s.includes('data-act="comment"'), 'no Comment: ' + s);
});
test('a group card shows with whom, and no offers or Give it to', () => {
  const r = row('h5', {
    kind: 'task', title: 'research SUVs', legal: [...LIVE_PERSONS, 'hand', 'comment', 'offer'],
    with: { agent: 'j2', agentName: 'Du - j2', state: 'claimed', since: 1790000000 },
    offers: [{ agent: 'j3', agentName: 'Tri - j3', note: 'me too' }],
  });
  const group = loadCard([facts([r], YUKI)], asYuki);
  const t = group.text();
  assert.ok(unescape(t).includes('with Du - j2'), t);
  assert.ok(!t.includes('I could do that'), t);
  openPage(group, 'h5');
  assert.ok(!pageOf(group).includes('data-hand-open'), pageOf(group));
});
// The final review's M1: **done by its agent only when its agent finished
// it** -- not when it couldn't and its person did it.
test('a done item is done by its agent only when its agent finished it', () => {
  const r = mineAt('h6', {
    title: 'research SUVs', state: 'closed', legal: ['reopen', 'comment'],
    with: { agent: 'j2', agentName: 'j2', state: 'failed', since: 1790000000 },
    notes: [{ by: 'Yuki', act: 'finished', at: 1790000100, text: 'did it myself' }],
  });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  const t = run.text();
  assert.ok(!t.includes('done by j2'), t);
});
test('each result says what it does', () => {
  const run = loadCard([facts([withResults('r1')], utcSeat)], { ...asYuki, now: WED });
  // **On its sheet** (#1074): a row carries no results.
  const t = openPage(run, 'r1');
  for (const s of ['j2/suv-comparison.md', 'Open in the reviewer', 'j2/suv-prices.xlsx', 'Send to my chat']) {
    assert.ok(pageOf(run).includes(s), s + ': ' + t);
  }
  // **Only what opens** (#1073, LLD §5): code is never a result.
  assert.ok(!pageOf(run).includes('fetch.py'), t);
  const group = loadCard([facts([row('r2', { results: [{ name: 'Trip/docs/plan.pdf', opens: 'file', i: 0 }] })], YUKI)], asYuki);
  const g = openPage(group, 'r2');
  assert.ok(g.includes('Send to this chat') && !g.includes('Send to my chat'), g);
});
test('Open in the reviewer sends an open', () => {
  const run = loadCard([facts([withResults('r1')], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'r1');
  openButtons(run).find((b) => b.dataset.file === '0').onclick();
  assert.deepEqual(payloads(run.sent).pop(), { type: 'open', id: 'r1', file: 0, self: 'yukis-hash' });
  run.text();
  openButtons(run).find((b) => b.dataset.file === '1').onclick();
  assert.deepEqual(payloads(run.sent).pop(), { type: 'open', id: 'r1', file: 1, self: 'yukis-hash' });
});
test('a result that opens nowhere is not drawn (#1073, LLD §5)', () => {
  const r = withResults('r3', { results: [{ name: 'notes/plan.md', opens: null, i: 0 }, { name: 'x.md', opens: 'reviewer' }] });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  const t = openPage(run, 'r3');
  assert.ok(!t.includes('notes/plan.md') && !t.includes('x.md'), t);
  assert.equal(openButtons(run).length, 0, 'neither code nor a result with no index opens');
});
// Review Focus 5.
test('a_result_link_is_drawn_escaped', () => {
  const r = withResults('r4', {
    results: [],
    links: ['https://github.com/x/y/pull/1', 'javascript:alert(1)', 'https://x.org/a"><script>alert(1)</script>'],
  });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'r4');
  const h = run.el('list').innerHTML;
  assert.ok(h.includes('href="https://github.com/x/y/pull/1"'), h);
  assert.ok(!h.includes('javascript:'), h);
  assert.ok(!h.includes('<script>'), h);
});
// **#1052's follow-ups** (10, 14).
test('a refused open says why, and offers the open again', () => {
  const run = loadCard([facts([withResults('r1')], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'r1');
  openButtons(run).find((b) => b.dataset.file === '0').onclick();
  assert.ok(run.text().includes('On its way to the chat'), run.text());
  run.arrive({ type: 'refused', to: 'yuki', row: 'r1', text: "suv.md doesn't open from this board" });
  const t = run.text();
  assert.ok(!t.includes('On its way to the chat'), t);
  assert.ok(unescape(t).includes("doesn't open from this board"), t);
  assert.ok(openButtons(run).some((b) => b.dataset.file === '0'), 'Open in the reviewer again');
});
test('a row with more results than it carries says how many more', () => {
  const run = loadCard([facts([withResults('r5', { resultsMore: 5 })], utcSeat)], { ...asYuki, now: WED });
  assert.ok(openPage(run, 'r5').includes('and 5 more'), run.text());
  const none = loadCard([facts([withResults('r6')], utcSeat)], { ...asYuki, now: WED });
  assert.ok(!openPage(none, 'r6').includes('more</div>'), none.text());
});
// **The final review's fixes** (#1070 PR 4).
// 300 characters (Yuki, 2026-10-23; 60 before).
test('a title past 300 characters is said on the page and not sent', () => {
  const run = newDraft();
  const long = 'Call the insurance company about the rental car claim from last week, '.repeat(5).trim();
  typeNew(run, long);
  const t = addNew(run);
  assert.equal(addsSent(run).length, 0);
  assert.ok(t.includes("A task&#39;s title is one line of at most 300 characters.") && t.includes('data-new-add'), t);
  typeNew(run, 'x'.repeat(296) + ' tomorrow');
  addNew(run);
  assert.equal(addsSent(run).pop().title, 'x'.repeat(296), 'counted without its day word');
});
test('an add its facts answered is not reopened by a later refusal', () => {
  const run = newDraft();
  typeNew(run, 'buy milk');
  addNew(run);
  run.arrive(facts([mineAt('n1', { title: 'buy milk' })], utcSeat));
  run.arrive({ type: 'refused', to: 'yuki', row: 'add', text: 'another device' });
  assert.ok(!run.text().includes('data-new-add'), run.text());
  const late = newDraft();
  typeNew(late, 'buy bread');
  addNew(late);
  late.ev('SENT_NEW.at = 0');
  late.arrive({ type: 'refused', to: 'yuki', row: 'add', text: 'much later' });
  assert.ok(!late.text().includes('data-new-add'), 'not long after it was sent: ' + late.text());
});
test('a refusal while another draft is open opens its own once that one closes', () => {
  const run = newDraft();
  typeNew(run, 'a first task');
  addNew(run);
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  run.text();
  typeNew(run, 'a second task');
  run.arrive({ type: 'refused', to: 'yuki', row: 'add', text: 'Not this one.' });
  // What's typed is the field's own, not drawn over (#1869 PR 7b).
  assert.equal(run.el('list').querySelectorAll('[data-ntitle]')[0].value, 'a second task');
  assert.ok(!run.text().includes('Not this one.'), run.text());
  dropNew(run);
  const t = run.text();
  assert.ok(titleNow(run) === 'a first task' && t.includes('Not this one.'), t);
});
test("a refusal while a page is open waits for it to close", () => {
  const run = loadCard([facts([mineAt('r2', { title: 'water the plants' })], utcSeat)], { ...asYuki, now: WED });
  run.text();
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  run.text();
  typeNew(run, 'a first task');
  addNew(run);
  openPage(run, 'r2');
  whenOn(run).open('day');
  run.arrive({ type: 'refused', to: 'yuki', row: 'add', text: 'Not this one.' });
  assert.ok(run.text().includes('data-picker="day"') && !run.text().includes('data-new-add'), run.text());
  backFromPage(run);
  assert.ok(titleNow(run) === 'a first task', run.text());
});
test('"on" leaves the title only before a weekday', () => {
  for (const [title, sent] of [
    ['Turn the heating on today', 'Turn the heating on'],
    ['Come on tomorrow and fix the sink', 'Come on and fix the sink'],
    ['Call mom on Friday', 'Call mom'],
  ]) {
    const run = newDraft();
    typeNew(run, title);
    addNew(run);
    assert.equal(addsSent(run).pop().title, sent, title);
  }
});
test('the list leaves room under its last row for +', () => {
  const run = loadCard([facts([], utcSeat)], { ...asYuki, now: WED });
  const t = run.text();
  assert.ok(/<div class="fabroom"><\/div><button class="fab"/.test(t), t);
});
test('a row opens its page: back, the kind, the title, the asker, Who, the values and the notes', () => {
  const r = mineAt('t1', {
    title: 'Renew the car registration', due: dueOn('2026-10-11'), from: 'j1', fromName: 'Unu - j1',
    ask: lineOf('j1', 'Unu - j1', 'The registration expires Sunday; the renewal form is online.'),
    createdAt: Math.floor(WED / 1000) - 9 * 86400,
    lines: [lineOf('yuki', 'Yuki', 'Needs the emissions slip first.')],
  });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  const t = openPage(run, 't1');
  assert.equal(lit(run), 'tasks', 'the bar, Work lit (#1105)');
  assert.ok(run.el('pills').hidden);
  for (const s of ['‹ Tasks', '<span class="pkind">Task</span>', '>Renew the car registration<',
    'Unu - j1 · 9d', 'The registration expires Sunday', 'Who <b>Unu - j1</b>', 'Sun 11', '+ Time', '+ Repeats',
    '<div class="lbl">Notes</div>', '<div class="pline">Needs the emissions slip first.</div>']) assert.ok(t.includes(s), s + ': ' + t);
  run.el('list').querySelectorAll('[data-page-back]')[0].onclick();
  assert.ok(run.text().includes('data-new-task'), 'back on the list');
});
test("the notes box: yours plain, others' with their name, oldest first, and the old private notes first", () => {
  const r = mineAt('t2', {
    title: 'Pick up the rental van', personNotes: 'my own old notes',
    lines: [lineOf('mia', 'Mia', 'Not on the rental insurance.'), lineOf('yuki', 'Yuki', 'I will call them.')],
    linesMore: 3,
  });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  const t = openPage(run, 't2');
  const box = t.slice(t.indexOf('class="pnotes"'));
  const order = ['my own old notes', 'and 3 earlier', 'Mia: </span>Not on the rental insurance.', 'I will call them.'].map((s) => box.indexOf(s));
  assert.ok(order.every((x, i) => x > 0 && (i === 0 || x > order[i - 1])), JSON.stringify(order) + box);
});
test('a page open when its row leaves the facts closes, and one that changes redraws', () => {
  const run = loadCard([facts([mineAt('t3', { title: 'call the bank' })], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 't3');
  run.arrive(facts([mineAt('t3', { title: 'call the bank', state: 'closed', legal: ['reopen', 'note'] })], utcSeat));
  assert.ok(pageOf(run).includes('call the bank'), 'still open, now done');
  run.arrive(facts([], utcSeat));
  assert.equal(pageOf(run), '', 'gone from the facts: closed');
  assert.equal(payloads(run.sent).filter((p) => p.type === 'act').length, 0);
});
test("results are drawn in the doer's note, each saying what it does", () => {
  const r = withResults('r1', {
    lines: [{ ...lineOf('j2', 'Du - j2', 'Three fit.'), made: [0, 1] }],
    outcome: { by: 'j2', byName: 'Du - j2', act: 'closed', at: 1, text: 'Three fit.' },
  });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  const t = openPage(run, 'r1');
  const box = t.slice(t.indexOf('class="pnotes"'));
  assert.ok(box.includes('Du - j2: </span>Three fit.'), box);
  assert.ok(box.indexOf('Three fit.') < box.indexOf('data-open="r1"'), 'its results after its line: ' + box);
});
// **#1096**: one list, in the order it happened.
test("a finish's words are a note in their place, with its files and links under it, and a later note after", () => {
  const r = withResults('r7', {
    links: ['https://github.com/x/y/pull/7'],
    lines: [
      lineOf('j2', 'Du - j2', 'Looking at three.'),
      { ...lineOf('j2', 'Du - j2', 'Three fit.'), made: [1, 0], linked: [0] },
      lineOf('yuki', 'Yuki', 'Thanks, booking the Pilot.'),
    ],
    outcome: { by: 'j2', byName: 'Du - j2', act: 'closed', at: 1, text: 'Three fit.' },
  });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  const box = notesOf(openPage(run, 'r7'));
  inOrder(box, ['Looking at three.', 'Three fit.', 'suv-prices.xlsx', 'suv-comparison.md', 'github.com/x/y/pull/7', 'Thanks, booking the Pilot.']);
  assert.equal(box.split('Three fit.').length - 1, 1, 'its words once, never again as the outcome: ' + box);
});
test('a finish with no words: what it made stands alone at its place', () => {
  const r = withResults('r8', {
    lines: [lineOf('yuki', 'Yuki', 'first'), { ...lineOf('j2', 'Du - j2', ''), made: [0] }, lineOf('yuki', 'Yuki', 'after')],
  });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  const box = notesOf(openPage(run, 'r8'));
  inOrder(box, ['first', 'suv-comparison.md', 'after']);
  assert.ok(!box.includes('Du - j2: </span></div>'), 'no empty note: ' + box);
});
test('what an act older than the lines made comes after "and N earlier"', () => {
  const r = withResults('r9', { links: ['https://x.org/old'], linesMore: 4, lines: [lineOf('yuki', 'Yuki', 'a later note')] });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  const box = notesOf(openPage(run, 'r9'));
  inOrder(box, ['and 4 earlier', 'suv-comparison.md', 'suv-prices.xlsx', 'x.org/old', 'a later note']);
});
test('how it stands: given back to you, handed to you, or with an agent', () => {
  const now = Math.floor(WED / 1000);
  const rows = [
    mineAt('v1', { title: 'Pick up the rental van', handedBy: { by: 'mia', byName: 'Mia', at: now - 3600 } }),
    mineAt('v2', { title: 'bring the tent', giverName: 'Sam', handedBy: { by: 'mia', byName: 'Mia', at: now - 7200 } }),
    mineAt('v3', { title: 'mine again', handedBy: { by: 'yuki', byName: 'Yuki', at: now } }),
    handable('v4', { with: { agent: 'j2', agentName: 'Du - j2', state: 'claimed', since: Math.floor(Date.UTC(2026, 9, 14, 14, 5) / 1000) } }),
  ];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  assert.ok(openPage(run, 'v1').includes('<div class="pstatus"><b>Mia</b> gave it back to you · 1h</div>'), pageOf(run));
  assert.ok(openPage(run, 'v2').includes('<div class="pstatus"><b>Mia</b> handed it to you · 2h</div>'), pageOf(run));
  assert.ok(!openPage(run, 'v3').includes('class="pstatus"'), 'your own hand-on says nothing: ' + pageOf(run));
  backFromPage(run);
  modeTo(run, 'agents');
  const t = openPage(run, 'v4');
  assert.ok(t.includes('<div class="pstatus">With <b>Du - j2</b> · working on it since 2:05 PM</div>'), t);
  assert.ok(!t.includes('pbtn solid'), 'nothing to settle while it works: ' + t);
});
test('your own done task, and a decided decision, wear the green band', () => {
  const now = Math.floor(WED / 1000);
  const rows = [
    mineAt('d1', { title: 'call the bank', state: 'closed', legal: ['reopen', 'note'],
      outcome: { by: 'yuki', byName: 'Yuki', act: 'closed', at: now - 7200 } }),
    decision('d2', { state: 'closed', legal: ['reopen', 'note'],
      outcome: { by: 'yuki', byName: 'Yuki', act: 'decided', at: now - 7200, text: 'Thursday' } }),
  ];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  let t = openPage(run, 'd1');
  assert.ok(t.includes('<b class="pok">Done</b> by <b>you</b> · 2h') && t.includes('>Not done yet</button>'), t);
  t = openPage(run, 'd2');
  assert.ok(t.includes('<b class="pok">Decided</b>: Thursday · <b>you</b> · 2h'), t);
  assert.ok(!t.includes('</span>Thursday</div>'), 'the answer is in the band, not a note line: ' + t);
});
test("an agent's own task: how it stands, who asked and where, which agent; no values, no orange", () => {
  const now = Math.floor(WED / 1000);
  const agentTask = (id, over) => row(id, { kind: 'agent', from: 'yuki', fromName: 'Yuki', forName: 'Yuki', room: 'Trip', createdAt: now - 40 * 60, ...over });
  const rows = [
    agentTask('a1', { title: 'Compare the two campsites', to: 'j2', toName: 'Du - j2', state: 'claimed',
      ask: lineOf('yuki', 'Yuki', 'Lakeview vs Pine Hollow: price, shade, water.') }),
    // Sam's request of Yuki's j1: Yuki answers it (deploy's review of #1292, M3).
    agentTask('a2', { title: 'Draft the club newsletter', to: 'j1', toName: 'Unu - j1', state: 'asked', forName: 'Sam', okName: 'Yuki', createdAt: now - 3 * 3600 }),
    agentTask('a3', { title: 'Summarize the PTA notes', to: 'j3', toName: 'Tri - j3', state: 'closed', legal: ['reopen', 'note'],
      outcome: { by: 'j3', byName: 'Tri - j3', act: 'closed', at: now - 5 * 86400, text: 'Two pages.' },
      lines: [lineOf('j3', 'Tri - j3', 'Two pages.')] }),
    agentTask('a4', { title: 'Find a cheaper phone plan', to: 'j2', toName: 'Du - j2', state: 'failed', legal: ['reopen', 'note'],
      outcome: { by: 'j2', byName: 'Du - j2', act: 'failed', at: now - 7 * 86400, text: "The carrier's site needs your login." },
      lines: [lineOf('j2', 'Du - j2', "The carrier's site needs your login.")] }),
  ];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  modeTo(run, 'agents');
  let t = openPage(run, 'a1');
  for (const s of ['<span class="pkind">Task</span>', '<div class="pwhen">Du - j2 · working on it · 40m</div>', 'Lakeview vs Pine Hollow',
    'Who <b>Yuki</b> · Where <b>Trip</b>', '<div class="pagent">']) assert.ok(t.includes(s), s + ': ' + t);
  assert.ok(!t.includes('data-pvalue') && !t.includes('pbtn solid'), 'no values, no orange: ' + t);
  t = openPage(run, 'a2');
  assert.ok(t.includes('Unu - j1 · waiting on Yuki&#39;s OK · 3h'), t);
  t = openPage(run, 'a3');
  assert.ok(t.includes('<b class="pok">Done</b> by <b>Tri - j3</b> · 5d') && t.includes('class="pbtn">Reopen</button>'), t);
  t = openPage(run, 'a4');
  assert.ok(t.includes('<div class="pstatus"><b>Du - j2</b> couldn&#39;t finish · 7d</div>'), t);
  assert.ok(t.includes('class="pbtn">Reopen</button>') && t.includes('Du - j2: </span>The carrier'), t);
});
test('a gift you withdrew says Deleted, with Reopen', () => {
  const r = row('g1', { kind: 'task', given: true, giverName: 'Yuki', from: 'yuki', fromName: 'Yuki', to: 'sam', toName: 'Sam',
    state: 'cancelled', legal: ['reopen', 'note'], updatedAt: Math.floor(WED / 1000) - 3600 });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  modeTo(run, 'others');
  const t = openPage(run, 'g1');
  assert.ok(t.includes('<div class="pstatus">Deleted · 1h</div>') && t.includes('class="pbtn">Reopen</button>'), t);
});
test("a page's values are text where they aren't yours to change", () => {
  const rows = [
    row('g1', { kind: 'task', given: true, giverName: 'Yuki', from: 'yuki', fromName: 'Yuki', to: 'sam', toName: 'Sam', room: 'Trip', due: dueOn('2026-10-16') }),
  ];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  modeTo(run, 'others');
  const t = openPage(run, 'g1');
  assert.ok(t.includes('data-pvalue="day" disabled') && t.includes('data-pvalue="time" disabled'), t);
  assert.ok(t.includes('aria-label="For: Sam"') && t.includes('aria-label="In: Trip"'), t);
});
// **A group card's page** (#1076, LLD proposed 6): the same page, read.
test("a group card's page is read-only, and says where to act on it", () => {
  const r = row('k1', {
    kind: 'task', title: 'pack the first-aid kit', room: 'Trip', from: 'sam', fromName: 'Sam', giverName: 'Sam',
    legal: [...LIVE_PERSONS, 'when', 'later', 'note', 'title', 'hand'], due: dueOn('2026-10-16'),
    lines: [lineOf('sam', 'Sam', 'The big one, please.')],
  });
  const group = loadCard([facts([r], YUKI)], { ...asYuki, now: WED });
  const t = openPage(group, 'k1');
  for (const s of ['>pack the first-aid kit<', 'Who <b>Sam</b>', 'Where <b>Trip</b>', 'Fri 16', 'Sam: </span>The big one, please.',
    '<div class="hint">From your own chat with your agent.</div>']) assert.ok(t.includes(s), s + ': ' + t);
  assert.ok(!t.includes('data-act=') && !t.includes('data-decide'), 'nothing to tap: ' + t);
  assert.ok(!/data-pvalue="\w+"(?! disabled)/.test(t), 'values are text: ' + t);
  assert.ok(!t.includes('class="pnote"') && !t.includes('<textarea class="ptitle"') && !t.includes('data-page-menu'), t);
});
test('Add a note: the field ends the box, also on a done task; Add shows once something is written', () => {
  const rows = [mineAt('n1', { title: 'call the bank', legal: [...LIVE_PERSONS, 'note', 'title'] }),
    mineAt('n2', { title: 'done one', state: 'closed', legal: ['reopen', 'note'] })];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  let t = openPage(run, 'n1');
  assert.ok(t.indexOf('class="pnote"') > t.indexOf('class="pnotes"') && t.includes('placeholder="Add a note"'), t);
  assert.ok(t.includes('data-note-add="n1" hidden'), 'no Add until something is written: ' + t);
  typeNote(run, ' the dry kind ');
  assert.ok(!('hidden' in run.el('list').querySelectorAll('[data-note-add]')[0].attrs), pageOf(run));
  addNote(run);
  assert.deepEqual(payloads(run.sent).pop(), { type: 'act', id: 'n1', action: 'note', note: 'the dry kind', self: 'yukis-hash' });
  assert.equal(fieldValue(run, '.pnote'), '', 'cleared');
  run.ev('FOLDS.add("done")');
  t = openPage(run, 'n2');
  assert.ok(t.includes('class="pnote"'), 'a done task still takes a note: ' + t);
});
test('a note is sent with Enter, kept across new facts, and refused past 500 characters', () => {
  const rows = [mineAt('n1', { title: 'call the bank', legal: [...LIVE_PERSONS, 'note'] })];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'n1');
  typeNote(run, 'kept');
  run.arrive(facts(rows, utcSeat));
  assert.equal(fieldValue(run, '.pnote'), 'kept', pageOf(run));
  typeNote(run, 'x'.repeat(501));
  addNote(run);
  assert.equal(payloads(run.sent).filter((p) => p.action === 'note').length, 0);
  assert.ok(run.text().includes('A note is at most 500 characters; this one is 501.'), run.text());
  const box = typeNote(run, 'by Enter');
  box.onkeydown({ key: 'Enter', shiftKey: false, preventDefault() {} });
  assert.deepEqual(payloads(run.sent).pop().note, 'by Enter');
});
test("the title is edited where it stands by its holder, and an agent's task's isn't", () => {
  const rows = [mineAt('n1', { title: 'call the bank', legal: [...LIVE_PERSONS, 'note', 'title'] }),
    row('a1', { kind: 'agent', from: 'yuki', fromName: 'Yuki', to: 'j1', toName: 'j1', title: 'tidy the plan', legal: ['cancel', 'note'] })];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'n1');
  const field = () => run.el('list').querySelectorAll('.ptitle')[0];
  assert.equal(field().tag, 'textarea', pageOf(run));
  const edit = (text) => {
    run.text();
    field().value = text;
    field().onkeydown({ key: 'Enter', preventDefault() {} });
    return run.text();
  };
  edit('call the bank');
  assert.equal(payloads(run.sent).filter((p) => p.action === 'title').length, 0, 'unchanged, nothing sent');
  edit('  call the bank today  ');
  assert.deepEqual(payloads(run.sent).pop(), { type: 'act', id: 'n1', action: 'title', title: 'call the bank today', self: 'yukis-hash' });
  const t = edit('x'.repeat(301));
  assert.ok(t.includes('A task&#39;s title is one line of at most 300 characters.'), t);
  assert.equal(payloads(run.sent).filter((p) => p.action === 'title').length, 1);
  modeTo(run, 'agents');
  assert.ok(openPage(run, 'a1').includes('<h1 class="ptitle">tidy the plan</h1>'), 'plain text: ' + pageOf(run));
});
test('no note field and no title field on a group card', () => {
  const r = row('k1', { kind: 'task', title: 'pack the kit', legal: [...LIVE_PERSONS, 'note', 'title'] });
  const group = loadCard([facts([r], YUKI)], asYuki);
  const t = openPage(group, 'k1');
  assert.ok(!t.includes('class="pnote"') && !t.includes('<textarea class="ptitle"'), t);
});
// **The final review's fixes** (#1070 PR 5).
test('a gift its holder deleted, or declined before, is its giver to hand on or delete: never a refused Reopen', () => {
  const gift = (id, over) => row(id, { kind: 'task', given: true, giverName: 'Yuki', from: 'yuki', fromName: 'Yuki', to: 'mia', toName: 'Mia',
    state: 'declined', ...over });
  const rows = [
    gift('x1', { title: 'deleted by Mia', deleted: true, legal: ['restore', 'reopen', 'note', 'reassign', 'cancel'] }),
    gift('x2', { title: 'not for me, from before', legal: ['reopen', 'comment', 'note', 'reassign', 'cancel'] }),
  ];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  for (const id of ['x1', 'x2']) {
    run.ev('MODE = "others"; FOLDS.add("others")');
    const t = openPage(run, id);
    assert.ok(!t.includes('data-act="reopen"'), id + ': the harness refuses it: ' + t);
    assert.ok(/data-pvalue="for"(?! disabled)/.test(t), id + ': For is his: ' + t);
    assert.equal(menuOf(run), 'cancel', id);
  }
});
test("a gift its giver's agent posted is the giver's too: For, Delete and a note", () => {
  const r = row('y1', { kind: 'task', given: true, giverName: 'Yuki', from: 'j1', fromName: 'j1', to: 'mia', toName: 'Mia',
    title: 'bring the chairs', legal: ['close', 'decide', 'decline', 'fail', 'reassign', 'cancel', 'note'] });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  modeTo(run, 'others');
  const t = openPage(run, 'y1');
  assert.ok(/data-pvalue="for"(?! disabled)/.test(t), t);
  assert.ok(t.includes('class="pnote"'), t);
  assert.equal(menuOf(run), 'cancel');
});
test('a title is saved when its field is left, also after new facts arrived while it was typed', () => {
  const rows = [mineAt('n1', { title: 'call the bank', legal: [...LIVE_PERSONS, 'note', 'title'] })];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'n1');
  let field = run.el('list').querySelectorAll('.ptitle')[0];
  field.value = 'call the bank today';
  field.oninput();
  run.arrive(facts(rows, utcSeat));
  run.text();
  field = run.el('list').querySelectorAll('.ptitle')[0];
  assert.equal(field.value, 'call the bank today', 'kept across the redraw');
  field.onblur();
  assert.deepEqual(payloads(run.sent).pop(), { type: 'act', id: 'n1', action: 'title', title: 'call the bank today', self: 'yukis-hash' });
  assert.equal(fieldValue(run, '.ptitle'), 'call the bank today', 'the sent title stays until the facts carry it');
  run.arrive(facts([mineAt('n1', { title: 'call the bank today', legal: [...LIVE_PERSONS, 'note', 'title'] })], utcSeat));
  run.el('list').querySelectorAll('.ptitle')[0].onblur();
  assert.equal(payloads(run.sent).filter((p) => p.action === 'title').length, 1, 'once');
});
test("a decided decision's row still says what was decided after a note", () => {
  const r = row('d1', { kind: 'decision', verb: 'decide', state: 'closed', legal: ['reopen', 'note'],
    outcome: { by: 'yuki', byName: 'Yuki', act: 'decided', at: 1790000000, text: 'Thursday' },
    notes: [{ by: 'Yuki', act: 'noted', at: 1790000100, text: 'told the school' }] });
  const run = loadCard([facts([r], ownSeat)], asYuki);
  assert.ok(run.text().includes('You decided: Thursday'), run.text());
});
test("a group card's page offers no Reopen on a person's item", () => {
  const r = row('z1', { kind: 'task', from: 'yuki', fromName: 'Yuki', to: 'sam', toName: 'Sam', state: 'closed', legal: ['reopen', 'note'] });
  const group = loadCard([facts([r], YUKI)], asYuki);
  group.run = null;
  group.ev('FOLDS.add("groupdone")');
  const t = openPage(group, 'z1');
  assert.ok(!t.includes('data-act="reopen"'), t);
});
// **An agent's own person** (#1070; build's PR 1 review, I3): withdraws or
// reopens its task from their own chat, as `authorize` lets them.
test("an agent's own person may delete or reopen its task, and nobody else's", () => {
  const agentRow = (id, over) => row(id, { kind: 'agent', from: 'j1', fromName: 'j1', to: 'j2', toName: 'Du - j2', toWhose: 'yuki', ...over });
  const rows = [
    agentRow('a1', { title: 'tidy the plan', legal: ['cancel', 'note'] }),
    agentRow('a2', { title: 'done one', state: 'closed', legal: ['reopen', 'note'] }),
    agentRow('a3', { title: 'hers', to: 'm4', toName: 'm4', toWhose: 'mia', legal: ['cancel', 'note'] }),
  ];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  modeTo(run, 'agents');
  openPage(run, 'a1');
  assert.equal(menuOf(run), 'cancel');
  run.ev('FOLDS.add("agents")');
  assert.ok(openPage(run, 'a2').includes('data-act="reopen"'), pageOf(run));
  openPage(run, 'a3');
  assert.equal(menuOf(run), null, "not Mia's agent's");
  const group = loadCard([facts(rows, YUKI)], asYuki);
  group.ev('FOLDS.add("groupdone")');
  assert.ok(!openPage(group, 'a2').includes('data-act="reopen"'), 'from your own chat only: ' + pageOf(group));
});
// **An agent's own person moves its task from their own chat** (deploy's
// review of #1081): a group card can be tapped as anyone, so it draws them no
// Reopen there, also on what they posted; who asked for it and isn't its
// person still has theirs.
test("a group card offers an agent's own person no Reopen, also on what they posted", () => {
  const done = (id, over) => row(id, { kind: 'agent', to: 'j1', toName: 'Unu - j1', toWhose: 'yuki', state: 'closed', legal: ['reopen', 'note'], ...over });
  const rows = [done('g1', { from: 'yuki', fromName: 'Yuki' }), done('g2', { from: 'mia', fromName: 'Mia' })];
  const both = { people: { yuki: ['yukis-hash'], mia: ['mias-hash'] } };
  const yuki = loadCard([facts(rows, both)], asYuki);
  yuki.ev('FOLDS.add("groupdone")');
  assert.ok(!openPage(yuki, 'g1').includes('data-act="reopen"'), 'his own, posted by him: ' + pageOf(yuki));
  backFromPage(yuki);
  assert.ok(!openPage(yuki, 'g2').includes('data-act="reopen"'), pageOf(yuki));
  const mia = loadCard([facts(rows, both)], asMia);
  mia.ev('FOLDS.add("groupdone")');
  assert.ok(openPage(mia, 'g2').includes('data-act="reopen"'), 'hers to reopen: ' + pageOf(mia));
  const seatCard = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  seatCard.ev('FOLDS.add("agents")');
  modeTo(seatCard, 'agents');
  assert.ok(openPage(seatCard, 'g1').includes('data-act="reopen"'), 'from his own chat: ' + pageOf(seatCard));
});
// **Polish** (#1070): what the reviews of PRs 3, 4 and 5 left.
test('"and N earlier" and ⋯ each have their own style', () => {
  assert.equal(html.split('.pmore {').length - 1, 1, 'one .pmore rule');
  const run = loadCard([facts([mineAt('m1', { title: 'call the bank', linesMore: 3, lines: [lineOf('j1', 'j1', 'rang twice')] })], utcSeat)], { ...asYuki, now: WED });
  const t = openPage(run, 'm1');
  assert.ok(t.includes('<div class="pmore">and 3 earlier</div>'), t);
  assert.ok(/<button class="pdots" data-page-menu="1"/.test(t), t);
});
test('while an offer waits, its page has one orange button: no Done or Later until it is answered', () => {
  const r = handable('h1', { offers: [{ agent: 'j2', agentName: 'j2', note: 'compare three-row SUVs' }] });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  const t = openPage(run, 'h1');
  assert.equal(t.split('class="pbtn solid"').length - 1, 1, t);
  assert.ok(!t.includes('data-act="close"') && !t.includes('data-act="later"'), t);
  run.arrive(facts([handable('h1')], utcSeat));
  const u = pageOf(run);
  assert.ok(u.includes('data-act="close"') && u.includes('data-act="later"'), u);
  // A decision an agent offers to take keeps Decide.
  const d = decision('d1', { legal: [...LIVE_PERSONS, 'offer'], offers: [{ agent: 'j2', agentName: 'j2' }] });
  const dec = loadCard([facts([d], ownSeat)], asYuki);
  assert.ok(openPage(dec, 'd1').includes('data-decide="d1"'), pageOf(dec));
});
test('a note refused for its length is said under the note field', () => {
  const rows = [mineAt('n1', { title: 'call the bank', legal: [...LIVE_PERSONS, 'note'] })];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'n1');
  typeNote(run, 'x'.repeat(501));
  addNote(run);
  const p = pageOf(run);
  const said = p.indexOf('A note is at most 500 characters');
  assert.ok(said > p.indexOf('class="pnote"') && said > p.indexOf('>Notes<'), p);
  typeNote(run, 'shorter');
  addNote(run);
  assert.ok(!pageOf(run).includes('A note is at most'), 'sent, and gone: ' + pageOf(run));
});
test("a too-long title put back as it was takes its refusal away", () => {
  const rows = [mineAt('n1', { title: 'call the bank', legal: [...LIVE_PERSONS, 'note', 'title'] })];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'n1');
  const blur = (text) => {
    run.text();
    const f = run.el('list').querySelectorAll('.ptitle')[0];
    f.value = text;
    f.oninput();
    f.onblur();
    return run.text();
  };
  assert.ok(blur('x'.repeat(301)).includes('at most 300 characters'), run.text());
  assert.ok(!blur('call the bank').includes('at most 300 characters'), run.text());
  assert.equal(payloads(run.sent).filter((p) => p.action === 'title').length, 0);
});
test('picking an answer takes "Write your answer" away, from the page and from the row', () => {
  const rows = [decision('t1', { options: ['Thu 15', 'Fri 16'] })];
  const run = loadCard([facts(rows, ownSeat)], asYuki);
  openPage(run, 't1');
  decideOnPage(run, 't1');
  assert.ok(pageOf(run).includes('Write your answer, then tap Decide.'), pageOf(run));
  assert.ok(!pickOpt(run, 'Fri 16').includes('Write your answer'), pageOf(run));
  backFromPage(run);
  // The row's Something else… opens the page saying it.
  run.text();
  tapPlain(run, 't1', 'decide');
  assert.ok(pageOf(run).includes('Write your answer, then tap Decide.'), pageOf(run));
  assert.ok(!pickOpt(run, 'Thu 15').includes('Write your answer'), pageOf(run));
});
test('⋯ is closed when a page is opened again', () => {
  const run = loadCard([facts([mineAt('m1', { title: 'call the bank' })], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'm1');
  assert.equal(menuOf(run), 'delete');
  backFromPage(run);
  const t = openPage(run, 'm1');
  assert.ok(t.includes('aria-expanded="false"') && !t.includes('data-delete'), t);
});
test('a page whose row leaves with Repeats open lets a refused New task come back', () => {
  const run = loadCard([facts([mineAt('r2', { title: 'water the plants' })], utcSeat)], { ...asYuki, now: WED });
  run.text();
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  run.text();
  typeNew(run, 'a first task');
  addNew(run);
  openPage(run, 'r2');
  whenOn(run).open('repeats');
  run.arrive({ type: 'refused', to: 'yuki', row: 'add', text: 'Not this one.' });
  run.arrive(facts([], utcSeat));
  const t = run.text();
  assert.ok(titleNow(run) === 'a first task' && t.includes('Not this one.'), t);
});
test('pick any sends the picks in the order the question lists them', () => {
  const run = loadCard([facts([decision('t1', { options: ['Thu 15', 'Fri 16', 'Sat 17'], pickAny: true })], ownSeat)], asYuki);
  openPage(run, 't1');
  pickOpt(run, 'Sat 17');
  pickOpt(run, 'Thu 15');
  decideOnPage(run, 't1');
  assert.deepEqual(payloads(run.sent).map((p) => p.note), ['Thu 15, Sat 17']);
});
test('For with nobody else to hand it to draws no empty People heading', () => {
  const r = row('y1', { kind: 'task', given: true, giverName: 'Yuki', from: 'yuki', fromName: 'Yuki', to: 'mia', toName: 'Mia',
    title: 'bring the chairs', legal: ['close', 'decide', 'decline', 'fail', 'reassign', 'cancel', 'note'] });
  const run = loadCard([facts([r], utcSeat)], { ...asYuki, now: WED });
  modeTo(run, 'others');
  openPage(run, 'y1');
  forOpen(run, 'y1');
  assert.ok(run.text().includes('>People<'), 'still finding: ' + run.text());
  run.arrive(giving('y1', []));
  const t = run.text();
  assert.ok(!t.includes('>People<'), t);
  assert.ok(t.includes('data-for-pick="me"'), t);
});
test('Enter while an input method composes neither sends a note nor saves a title', () => {
  const rows = [mineAt('n1', { title: 'call the bank', legal: [...LIVE_PERSONS, 'note', 'title'] })];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'n1');
  for (const composing of [{ isComposing: true }, { keyCode: 229 }]) {
    typeNote(run, 'にほんご').onkeydown({ key: 'Enter', ...composing, preventDefault() {} });
    run.text();
    const f = run.el('list').querySelectorAll('.ptitle')[0];
    f.value = 'にほんご';
    f.onkeydown({ key: 'Enter', ...composing, preventDefault() {} });
  }
  assert.deepEqual(payloads(run.sent), []);
  noteBox(run).onkeydown({ key: 'Enter', preventDefault() {} });
  assert.deepEqual(payloads(run.sent).map((p) => p.action), ['note']);
  // New task's title keeps its Enter for the input method.
  const nt = newDraft();
  let stopped = false;
  nt.el('list').querySelectorAll('.ntitle')[0].onkeydown({ key: 'Enter', isComposing: true, preventDefault() { stopped = true; } });
  assert.equal(stopped, false);
});
test('a deleted page says who deleted it', () => {
  const ago = Math.floor(WED / 1000) - 3600;
  const gone = (by, byName) => mineAt('t1', { state: 'declined', deleted: true, legal: ['restore', 'reopen'], updatedAt: ago,
    outcome: { by, byName, act: 'dropped', at: ago } });
  const mine = loadCard([facts([gone('yuki', 'Yuki')], utcSeat)], { ...asYuki, now: WED });
  assert.ok(openPage(mine, 't1').includes('<div class="pstatus">Deleted by <b>you</b> · 1h</div>'), pageOf(mine));
  const g = row('g1', { kind: 'task', given: true, giverName: 'Yuki', from: 'yuki', fromName: 'Yuki', to: 'mia', toName: 'Mia',
    state: 'declined', deleted: true, legal: ['reopen', 'note', 'reassign', 'cancel'], updatedAt: ago,
    outcome: { by: 'mia', byName: 'Mia', act: 'dropped', at: ago } });
  const run = loadCard([facts([g], utcSeat)], { ...asYuki, now: WED });
  modeTo(run, 'others');
  assert.ok(openPage(run, 'g1').includes('<div class="pstatus">Deleted by <b>Mia</b> · 1h</div>'), pageOf(run));
});
test('the card carries none of the old sheet code', () => {
  for (const gone of ['function offersHtml', 'function handHtml', 'HANDING', 'function givenActsHtml', 'ASK_OTHER', 'NOTE_OPEN',
    'data-hand-open', 'data-give-other']) {
    assert.ok(!html.includes(gone), gone);
  }
});
test('where a field cannot size itself, the note and title grow to what is in them', () => {
  const rows = [mineAt('n1', { title: 'call the bank', legal: [...LIVE_PERSONS, 'note', 'title'] })];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  const had = run.sandbox.CSS;
  try {
    for (const [supports, want] of [[false, '66px'], [true, undefined]]) {
      run.sandbox.CSS = { supports: () => supports };
      openPage(run, 'n1');
      for (const cls of ['.pnote', '.ptitle']) {
        const box = run.el('list').querySelectorAll(cls)[0];
        box.style = {};
        box.scrollHeight = 66;
        box.oninput();
        assert.equal(box.style.height, want, cls + ' supports=' + supports);
      }
    }
  } finally {
    run.sandbox.CSS = had;
  }
});
// And New task's note line (#1333): one line, grown as it's typed in.
test("where a field cannot size itself, New task's note line grows to what is in it", () => {
  const run = newDraft();
  const had = run.sandbox.CSS;
  try {
    for (const [supports, want] of [[false, '66px'], [true, undefined]]) {
      run.sandbox.CSS = { supports: () => supports };
      const box = run.el('list').querySelectorAll('.nnote')[0];
      box.style = {};
      box.scrollHeight = 66;
      box.value = 'the dry kind\nand kindling';
      box.oninput();
      assert.equal(box.style.height, want, 'supports=' + supports);
    }
  } finally {
    run.sandbox.CSS = had;
  }
});
test("a group card opened from a link to a finished task opens its Done fold once, and lets it be closed", () => {
  const rows = [agentRow('p1', { title: 'in progress' }), agentRow('d1', { title: 'ended', state: 'closed', legal: ['reopen'] })];
  const run = loadCard([facts(rows, YUKI)], { ...asYuki, hash: '#row-d1' });
  assert.ok(run.text().includes('<div class="tpage">'), 'the link opens its page: ' + run.text());
  const t = backFromPage(run);
  assert.ok(t.includes('data-fold="groupdone" open'), 'its fold open: ' + t);
  const fold = run.el('list').querySelectorAll('[data-fold]').find((d) => d.dataset.fold === 'groupdone');
  fold.open = false;
  fold.ontoggle();
  run.arrive(facts(rows, YUKI));
  const u = run.text();
  assert.ok(u.includes('data-fold="groupdone"') && !u.includes('data-fold="groupdone" open'), u);
});
test('Someday pages its put-off rows, also beside undated ones', () => {
  const rows = [
    ...Array.from({ length: 20 }, (_, i) => mineAt('s' + (i + 1), { later: { step: 4 }, updatedAt: 100 - i })),
    ...['u1', 'u2', 'u3'].map((id) => mineAt(id, { title: 'undated ' + id })),
  ];
  const run = loadCard([facts(rows, { ...utcSeat, counts: { someday: 25 } })], { ...asYuki, now: WED });
  const t = run.text();
  assert.ok(t.includes('>Someday <span class="c">28</span>'), t);
  for (const id of ['s20', 'u3']) assert.equal(sectionOf(run, id), 'Someday', id);
  run.el('list').querySelectorAll('[data-more]')[0].onclick();
  assert.deepEqual(payloads(run.sent).filter((p) => p.type === 'more'), [{ type: 'more', list: 'someday', before: 's20' }]);
});
test("Agents with only finished work doesn't say No work yet", () => {
  const rows = [agentRow('d1', { title: 'ended', state: 'closed', legal: ['reopen'] })];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  const t = modeTo(run, 'agents');
  assert.ok(t.includes('data-fold="agents"') && !t.includes('No work yet.'), t);
  const none = loadCard([facts([], utcSeat)], { ...asYuki, now: WED });
  assert.ok(modeTo(none, 'agents').includes('No work yet.'));
});
test('a name that starts with an emoji is its avatar whole', () => {
  const g = row('g1', { kind: 'task', given: true, giverName: 'Yuki', from: 'yuki', fromName: 'Yuki', to: 'sam', toName: '😀 Sam', title: 'bring the chairs' });
  const run = loadCard([facts([g], utcSeat)], { ...asYuki, now: WED });
  const t = modeTo(run, 'others');
  assert.ok(t.includes('>😀</span>'), t);
  assert.ok(!/[\ud800-\udbff](?![\udc00-\udfff])/.test(t), 'no lone surrogate');
});
test('a repeating task put off to Later or Someday says it repeats on its row', () => {
  const rows = [
    mineAt('l1', { title: 'water the plants', due: dueOn('2026-11-03'), repeat: weeklyTue, later: { step: 3, until: '2026-11-03' } }),
    mineAt('l2', { title: 'clean the gutters', due: dueOn('2026-10-20'), repeat: weeklyTue, later: { step: 4 } }),
  ];
  const run = loadCard([facts(rows, utcSeat)], { ...asYuki, now: WED });
  run.arrive(facts(rows, utcSeat));
  const t = run.text();
  for (const id of ['l1', 'l2']) {
    const at = t.indexOf('id="row-' + id + '"');
    const row = t.slice(at, t.indexOf('id="row-', at + 5) > 0 ? t.indexOf('id="row-', at + 5) : undefined);
    assert.ok(row.includes('↻'), id + ': ' + row);
  }
});
test('a day word typed and taken out gives back the day held before it', () => {
  const run = newDraft();
  pickOpen(run, 'time');
  setPick(run);
  assert.deepEqual(values(run)[0], ['day', 'Wed 14'], 'a time with no day is today');
  // The values line as typing repaints it.
  const day = () => [...run.el('list').querySelectorAll('.qchips')[0].innerHTML.matchAll(/data-pick="day"[^>]*>(?:<svg[\s\S]*?<\/svg>)?([^<]*)</g)][0][1];
  typeNew(run, 'call mum tomorrow');
  assert.equal(day(), 'Thu 15');
  typeNew(run, 'call mum');
  assert.equal(day(), 'Wed 14', 'back to the day it had');
  addNew(run);
  assert.equal(addsSent(run).pop().due.day, '2026-10-14');
});
test('Day opens on the picked day, not on a month only browsed to', () => {
  const run = newDraft();
  pickOpen(run, 'day');
  pressNew(run, 'cal-month', 'calMonth', '1');
  pressNew(run, 'cal-month', 'calMonth', '1');
  assert.ok(run.text().includes('December 2026'), run.text());
  setPick(run);
  assert.ok(pickOpen(run, 'day').includes('October 2026'), run.text());
});
test('Time at 23:30 offers 00:30 tomorrow and only Set keeps it', () => {
  const run = newDraft([], { now: Date.UTC(2026, 9, 14, 23, 30) });
  pickOpen(run, 'time');
  onScreen(run, '[data-new-scrim]')[0].onclick();
  assert.equal(run.ev('NEW.day'), '');
  assert.equal(run.ev('NEW.at'), '');
  pickOpen(run, 'time');
  setPick(run);
  assert.deepEqual(values(run).slice(0, 2), [['day', 'Thu 15'], ['time', '12:30 AM']]);
  typeNew(run, 'call the vet');
  addNew(run);
  assert.deepEqual(addsSent(run).pop().due, { day: '2026-10-15', at: '00:30' });
});
test('a day in another month says its month on the values line', () => {
  const run = newDraft();
  pickOpen(run, 'day');
  pressNew(run, 'cal-month', 'calMonth', '1');
  pressNew(run, 'cal-day', 'calDay', '2026-11-16');
  setPick(run);
  assert.deepEqual(values(run)[0], ['day', 'Mon 16 Nov']);
});
test('a pasted line break leaves the title box as one line', () => {
  const run = newDraft();
  const box = run.el('list').querySelectorAll('.ntitle')[0];
  box.value = 'buy milk\nand bread';
  box.oninput();
  assert.equal(box.value, 'buy milk and bread');
});
// **A draft's group with no answer yet** (deploy's review of #1162, T3):
// the Create sends none, since only a group the picker lists is sent.
test("a draft's group is not sent before the groups are answered", () => {
  const draft = { step: 'job', title: 'Trip envoy', details: '', envoy: true, group: 'g1',
    provider: EX.facts.providers[0].name, model: null, request: 'ab12cd34ab12cd34', row: null, from: null,
    create: null, filled: false, sent: false, done: false };
  const storage = new Map([['vilago.tasks.newagent', JSON.stringify(draft)]]);
  const run = loadCard([facts([], yukisSeat), EX.facts], { ...asYuki, hash: '#new-agent', storage });
  run.text();
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'runs');
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'create');
  press(run, '[data-new-create]');
  assert.equal(created(run)[0].group, undefined, 'a group not yet listed was sent');
});
// **A row its agent stopped says so** (#1296, step 5; deploy's review of
// #1324, N3): not that whoever asked for it withdrew it.
test('a row its agent stopped reads as stopped, not withdrawn', () => {
  const run = loadCard([facts([], utcSeat)], { ...asYuki, now: WED });
  const said = (over) => run.ev('happening(' + JSON.stringify(row('s1', {
    kind: 'agent', from: 'yuki', fromName: 'Yuki', to: 'u7', toName: 'Unu - u7', state: 'cancelled', ...over,
  })) + ')');
  assert.equal(said({ outcome: { by: 'u7', byName: 'Unu - u7', act: 'stopped', at: 1, text: 'Unu - u7 stopped it for Yuki' } }),
    'Unu - u7 stopped it');
  assert.equal(said({ outcome: { by: 'yuki', byName: 'Yuki', act: 'cancelled', at: 1 } }), 'You withdrew');
  // **And its page, as its line** (#1532, B17): the status line said
  // "Deleted by Unu - u7", and "Deleted by you".
  const page = (over) => {
    const card = loadCard([facts([row('s1', {
      kind: 'agent', from: 'yuki', fromName: 'Yuki', to: 'u7', toName: 'Unu - u7', state: 'cancelled', legal: ['reopen', 'note'], ...over,
    })], utcSeat)], { ...asYuki, now: WED });
    modeTo(card, 'agents');
    return openPage(card, 's1');
  };
  const stopped = page({ outcome: { by: 'u7', byName: 'Unu - u7', act: 'stopped', at: 1 } });
  assert.ok(stopped.includes('<div class="pstatus">Stopped by <b>Unu - u7</b>'), stopped);
  const withdrawn = page({ outcome: { by: 'yuki', byName: 'Yuki', act: 'cancelled', at: 1 } });
  assert.ok(withdrawn.includes('<div class="pstatus">Withdrawn by <b>you</b>'), withdrawn);
  assert.ok(!stopped.includes('Deleted') && !withdrawn.includes('Deleted'), stopped + withdrawn);
});
// **A row waiting for its person's reply** (#1337): whom it waits for, and
// what for, where it said "on it".
test('a row waiting for a reply says whom it waits for, and what for', () => {
  const run = loadCard([facts([], utcSeat)], { ...asYuki, now: WED });
  const working = row('s1', {
    kind: 'agent', from: 'p1', fromName: 'p1', to: 'p1', toName: 'Club Registrar - p1', state: 'claimed',
  });
  const waiting = { ...working, waitName: 'Yuki', waitWhat: 'the new wording for the email' };
  const ev = (fn, r) => run.ev(fn + '(' + JSON.stringify(r) + ')');
  assert.equal(ev('agentLine', waiting), 'Waiting for Yuki');
  assert.equal(ev('otherLine', waiting), 'Club Registrar - p1 is waiting for Yuki');
  const about = drawnFor(run, 'AgentAbout', JSON.stringify(waiting));
  assert.ok(about.includes('Club Registrar - p1 · waiting for Yuki'), about);
  assert.ok(about.includes('Waiting for <b>Yuki</b>: the new wording for the email'), about);
  assert.equal(ev('agentLine', working), 'Working on it');
  assert.equal(ev('otherLine', working), 'Club Registrar - p1 is working on it');
  assert.ok(!drawnFor(run, 'AgentAbout', JSON.stringify(working)).includes('aiting'));
});

// **Urgent and stat** (#1649): the mark a row wears, and Make urgent, Make
// stat and Not urgent in the ⋯ of your own agent's live work, from your own
// chat.
const MARKABLE = ['close', 'decide', 'decline', 'fail', 'reassign', 'cancel', 'urgent', 'stat', 'note'];
const yukisAgentRow = (id, over = {}) =>
  row(id, { kind: 'agent', from: 'yuki', fromName: 'Yuki', to: 'j1', toName: 'j1', toWhose: 'yuki', state: 'claimed', legal: MARKABLE, ...over });
// The marks in a page's ⋯, opened.
const marksIn = (run) => {
  const t = run.text();
  const dots = run.el('list').querySelectorAll('[data-page-menu]')[0];
  if (!dots) return [];
  if (!t.includes('class="pmenu"')) dots.onclick();
  return run.el('list').querySelectorAll('[data-mark]').map((b) => b.dataset.mark);
};
test('a marked row wears Urgent or Stat before its title, on its row and its page', () => {
  const run = loadCard([facts([
    yukisAgentRow('t1', { title: 'the outage', mark: { level: 'stat', by: 'yuki', byName: 'Yuki' } }),
    yukisAgentRow('t2', { title: 'the report', mark: { level: 'urgent', by: 'yuki', byName: 'Yuki' } }),
    yukisAgentRow('t3', { title: 'the slides' }),
  ], ownSeat)], asYuki);
  const t = modeTo(run, 'agents');
  assert.ok(t.includes('<span class="mark stat">Stat</span> the outage'), t);
  assert.ok(t.includes('<span class="mark urgent">Urgent</span> the report'), t);
  assert.ok(!t.includes('</span> the slides'), t);
  openPage(run, 't1');
  assert.ok(pageOf(run).includes('<h1 class="ptitle"><span class="mark stat">Stat</span> the outage</h1>'), pageOf(run));
});
test("your own agent's work offers Make urgent and Make stat in ⋯, sends each, and draws it at once", () => {
  const run = loadCard([facts([yukisAgentRow('t1')], ownSeat)], asYuki);
  modeTo(run, 'agents');
  openPage(run, 't1');
  assert.deepEqual(marksIn(run), ['urgent', 'stat']);
  assert.ok(pageOf(run).includes('>Make urgent</button>') && pageOf(run).includes('>Make stat</button>'), pageOf(run));
  run.el('list').querySelectorAll('[data-mark]').find((b) => b.dataset.mark === 'urgent').onclick();
  assert.deepEqual(payloads(run.sent).at(-1), { type: 'act', id: 't1', action: 'urgent', to: null, self: 'yukis-hash', note: '' });
  assert.ok(pageOf(run).includes('<span class="mark urgent">Urgent</span>'), 'drawn at once: ' + pageOf(run));
  assert.deepEqual(marksIn(run), ['stat', 'not_urgent'], 'and now Not urgent');
  assert.ok(pageOf(run).includes('>Not urgent</button>'), pageOf(run));
});
test("no marks on another person's agent's work, or from a group's card", () => {
  const theirs = loadCard([facts([yukisAgentRow('t1', { toWhose: 'mia' })], ownSeat)], asYuki);
  modeTo(theirs, 'agents');
  openPage(theirs, 't1');
  assert.deepEqual(marksIn(theirs), []);
  const group = loadCard([facts([yukisAgentRow('t1')], YUKI)], asYuki);
  openPage(group, 't1');
  assert.deepEqual(marksIn(group), []);
});
