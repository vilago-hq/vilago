// The board's own protocol, as docs/board-wire-format.md writes it (#1643):
// each update the card sends, as the page sends it from what a person does,
// field for field; and each the harness sends, as the page draws it. The
// harness's tests (`vilago-board`, `the_board_wire_format`) hold the Rust
// side to the same examples.
import test from 'node:test';
import assert from 'node:assert/strict';
import { onScreen } from './harness.mjs';
import { choicesOf } from './harness.mjs';
import { BEX } from './harness.mjs';
import { loadCard, facts, row, payloads, tap, asYuki, asMia, seat, agentsFacts, m3 } from './harness.mjs';
import { utcSeat, WED, withResults, openButtons, openPage, ownSeat, LIVE_PERSONS } from './harness.mjs';
import { reporting, zoneSent, settle, newDraft, typeNew, addNew, addsSent } from './harness.mjs';
import { forOpen, pickOpen, yukisAgents, handable, mineAt, dueOn, yukisSeat, EX, sets, press } from './harness.mjs';
import { pageOf, sectionOf } from './harness.mjs';

const sentOf = (run, type) => payloads(run.sent).filter((p) => p.type === type);

// ---- From the card to the harness.

test('Done on a row sends the act as the doc has it', () => {
  const run = loadCard([facts([mineAt('t1', { title: 'call the bank', due: dueOn('2026-10-14') })], utcSeat)], { ...asYuki, now: WED });
  run.text();
  tap(run, 't1', 'close');
  assert.deepEqual(sentOf(run, 'act'), [BEX.act]);
});
test('Add sends the add as the doc has it', () => {
  const run = newDraft();
  typeNew(run, 'buy milk');
  addNew(run);
  assert.deepEqual(addsSent(run), [BEX.add]);
});
test('Open in the reviewer sends the open as the doc has it', () => {
  const run = loadCard([facts([withResults('t1')], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 't1');
  openButtons(run).find((b) => b.dataset.file === '0').onclick();
  assert.deepEqual(sentOf(run, 'open'), [BEX.open]);
});
test('a seat card that has replayed sends the opened the doc has', async () => {
  const run = loadCard([facts([row('t1', { kind: 'task', legal: LIVE_PERSONS })], ownSeat)], { ...asYuki, resolves: true });
  await Promise.resolve();
  assert.deepEqual(sentOf(run, 'opened'), [BEX.opened]);
});
// Twenty done rows, t1 newest to t20 oldest, and five more on the harness.
const done = (k) => row('t' + k, { kind: 'task', state: 'closed', legal: ['reopen'], updatedAt: 100 - k, title: 'done ' + k });
const twentyDone = async () => {
  const run = loadCard([facts(Array.from({ length: 20 }, (_, i) => done(i + 1)), { ...ownSeat, counts: { done: 25 } })], { ...asYuki, resolves: true });
  await Promise.resolve();
  run.text();
  run.el('list').querySelectorAll('[data-more]')[0].onclick();
  return run;
};
test('Show 20 more sends the more the doc has', async () => {
  assert.deepEqual(sentOf(await twentyDone(), 'more'), [BEX.more]);
});
test("a link asks for and opens the doc's single row", async () => {
  const run = loadCard([facts([], ownSeat)], { ...asYuki, hash: '#row-t21', resolves: true });
  await Promise.resolve();
  run.text();
  assert.deepEqual(sentOf(run, 'more'), [BEX['more-linked']]);
  run.arrive(BEX['page-linked']);
  assert.match(pageOf(run), /done 21/);
});
// **No card sends `standing` since v1.57** (#2038): an agent's page has no
// Ask me each time now. The harness still takes one from an older card.
test("an agent's page sends no standing, whatever its facts carry", () => {
  const run = loadCard([facts([], seat([])), agentsFacts([m3({ standing: [{ forWhom: 'yuki', name: 'Yuki' }] })])], { ...asMia, hash: '#agent-m3' });
  run.text();
  assert.equal(run.el('list').querySelectorAll('[data-standing]').length, 0);
  assert.deepEqual(sentOf(run, 'standing'), []);
  assert.equal(BEX.standing.type, 'standing', 'the doc keeps it, for an older card');
});
test('facts newer than the card send the version_mismatch the doc has', () => {
  assert.deepEqual(sentOf(loadCard([facts([row('t1')], { v: 99 })]), 'version_mismatch'), [BEX.version_mismatch]);
});
test('a device in another zone sends the zone the doc has', async () => {
  const run = loadCard([facts([], { zone: 'America/Los_Angeles', zoneSettled: false })], { page: reporting, resolves: true, deviceZone: 'Europe/Berlin' });
  await settle();
  assert.deepEqual(zoneSent(run.sent), [BEX.zone]);
});
const handing = () => {
  const run = loadCard([facts([handable('t2')], utcSeat), yukisAgents], { ...asYuki, now: WED });
  openPage(run, 't2');
  forOpen(run, 't2');
  return run;
};
test("For on a row asks whom it can go to, as the doc's giving-ask", () => {
  assert.deepEqual(sentOf(handing(), 'giving'), [BEX['giving-ask']]);
});
test("For on a new task asks whom any can go to, as the doc's giving-ask-any", () => {
  const run = newDraft([yukisAgents]);
  pickOpen(run, 'for');
  assert.deepEqual(sentOf(run, 'giving'), [BEX['giving-ask-any']]);
});
const envoyPicked = () => {
  const run = loadCard([facts([], yukisSeat), EX.facts], { ...asYuki, hash: '#new-agent' });
  run.text();
  sets(run, '[data-new]', 'Trip envoy');
  press(run, '[data-new-envoy]', (b) => b.dataset.newEnvoy === '1');
  return run;
};
test("an envoy picked asks for its groups, as the doc's envoyGroups-ask", () => {
  assert.deepEqual(sentOf(envoyPicked(), 'envoyGroups'), [BEX['envoyGroups-ask']]);
});

// ---- From the harness to the card.

test("the doc's facts are drawn", () => {
  const t = loadCard([BEX.facts], asYuki).text();
  assert.ok(t.includes('id="row-t1"') && t.includes('draft the plan'), t);
});
test("the doc's replaced facts stop the card, which sends nothing", () => {
  const run = loadCard([facts([row('t1')]), BEX['facts-replaced']]);
  run.text();
  assert.equal(run.el('list').textContent, BEX['facts-replaced'].warn);
  assert.equal(run.sent.length, 0);
});
test("the doc's refused puts the row back and says why", () => {
  const run = loadCard([facts([mineAt('t1', { title: 'call the bank', due: dueOn('2026-10-14') })], utcSeat)], { ...asYuki, now: WED });
  run.text();
  tap(run, 't1', 'close');
  assert.equal(sectionOf(run, 't1'), 'Done');
  run.arrive(BEX.refused);
  assert.equal(sectionOf(run, 't1'), 'Next 7 days', run.text());
  assert.ok(run.text().includes(BEX.refused.text), run.text());
});
test("the doc's page adds its rows to the list that asked", async () => {
  const run = await twentyDone();
  run.arrive(BEX.page);
  assert.ok(run.text().includes('id="row-t21"'), run.text());
});
// The doc's lean row, on a page of the done list, opened (#2221 part F3).
const leanOpened = async () => {
  const run = await twentyDone();
  run.arrive(BEX['page-lean']);
  openPage(run, 't30');
  return run;
};
test("an opened lean row sends the rowNotes-ask the doc has", async () => {
  assert.deepEqual(sentOf(await leanOpened(), 'rowNotes'), [BEX['rowNotes-ask']]);
});
test("the doc's rowNotes draws the opened row's notes", async () => {
  const run = await leanOpened();
  assert.ok(run.text().includes('Getting the notes'), run.text());
  run.arrive(BEX.rowNotes);
  const t = run.text();
  assert.ok(t.includes('They open at nine') && t.includes('Ready on Thursday, and paid for.'), t);
  assert.ok(t.includes('example.com/pharmacy'), t);
  assert.ok(!t.includes('Getting the notes') && !t.includes('2 earlier'), t);
});
test("the doc's giving answers For with its people", () => {
  const run = handing();
  run.arrive(BEX.giving);
  run.text();
  const picks = onScreen(run, '[data-for-pick]').map((b) => b.dataset.forPick);
  assert.ok(picks.includes('person:sam') && picks.includes('person:mia'), JSON.stringify(picks));
});
test("the doc's envoyGroups answers the envoy's groups", () => {
  const run = envoyPicked();
  run.arrive(BEX.envoyGroups);
  assert.ok(choicesOf(run, 'new-group').includes('>Trip<'), run.text());
});
