// **An ended row's notes, fetched when it is opened** (#2221 part F3): a
// seat card's facts carry an ended row lean -- what its line shows, and a
// `lean` mark -- and its page asks for the rest with `rowNotes`, drawing an
// answer only on a row with the same mark.
import test from 'node:test';
import assert from 'node:assert/strict';
import { loadCard, facts, row, payloads, asYuki, ownSeat, openPage, notesOf, typeNote, addNote, GROUP_HTML, unescape } from './harness.mjs';

// Yuki's own task, closed by j1, lean: its two lines and its ask left off.
function ended(id, over = {}) {
  const r = row(id, {
    kind: 'task', state: 'closed', legal: ['reopen', 'note'], title: 'Ring the pharmacy', linesMore: 2, lean: 'aaaa',
    outcome: { by: 'j1', byName: 'j1', act: 'closed', at: 1790000000 }, ...over,
  });
  delete r.notes;
  return r;
}
const LINES = [{ by: 'j1', byName: 'j1', text: 'They open at nine.' }, { by: 'j1', byName: 'j1', text: 'Ready on Thursday.' }];
const answer = (id, lean, lines = LINES) => ({
  type: 'rowNotes', id, lean, row: {
    ask: { by: 'j2', byName: 'j2', text: 'Ask whether it is ready' }, lines,
    notes: [{ by: 'j1', act: 'finished', at: 1790000000, text: lines[lines.length - 1].text }],
    outcome: { by: 'j1', byName: 'j1', act: 'closed', at: 1790000000, text: lines[lines.length - 1].text },
  },
});
const asked = (run) => payloads(run.sent).filter((p) => p.type === 'rowNotes');
const seatCard = async (replay) => {
  const run = loadCard(replay, { ...asYuki, resolves: true });
  await Promise.resolve();
  return run;
};
const count = (t, s) => t.split(s).length - 1;

test('an opened lean row asks for its notes once, and draws them when they come', async () => {
  const run = await seatCard([facts([ended('t30')], ownSeat)]);
  run.text();
  assert.deepEqual(asked(run), [], 'not before it is opened');
  let t = unescape(openPage(run, 't30'));
  assert.deepEqual(asked(run), [{ type: 'rowNotes', id: 't30' }]);
  assert.ok(notesOf(t).includes('Getting the notes…') && !t.includes('2 earlier'), notesOf(t));
  run.text();
  assert.equal(asked(run).length, 1, 'drawn again, not asked again');
  // An answer for another mark is not this row's.
  run.arrive(answer('t30', 'bbbb'));
  t = unescape(run.text());
  assert.ok(t.includes('Getting the notes…') && !t.includes('They open at nine.'), notesOf(t));
  run.arrive(answer('t30', 'aaaa'));
  t = unescape(run.text());
  assert.ok(notesOf(t).includes('They open at nine.') && notesOf(t).includes('Ready on Thursday.'), notesOf(t));
  assert.ok(!t.includes('Getting the notes') && !t.includes('2 earlier'), notesOf(t));
  assert.equal(asked(run).length, 1);
});

test('facts that move its mark ask again, and the older answer is not drawn on it', async () => {
  const run = await seatCard([facts([ended('t30')], ownSeat)]);
  openPage(run, 't30');
  run.arrive(answer('t30', 'aaaa'));
  assert.ok(unescape(run.text()).includes('Ready on Thursday.'));
  run.arrive(facts([ended('t30', { lean: 'cccc', linesMore: 3 })], ownSeat));
  let t = unescape(run.text());
  assert.ok(t.includes('Getting the notes…') && !t.includes('Ready on Thursday.'), notesOf(t));
  assert.deepEqual(asked(run), [{ type: 'rowNotes', id: 't30' }, { type: 'rowNotes', id: 't30' }]);
  run.arrive(answer('t30', 'cccc', [...LINES, { by: 'yuki', byName: 'Yuki', text: 'Picked it up.' }]));
  t = unescape(run.text());
  assert.ok(notesOf(t).includes('Picked it up.') && !t.includes('Getting the notes'), notesOf(t));
});

test('opened again, a row whose notes never came asks again', async () => {
  const run = await seatCard([facts([ended('t30')], ownSeat)]);
  openPage(run, 't30');
  openPage(run, 't30');
  assert.equal(asked(run).length, 2);
});

test("notes that don't come in 10 s are said to have failed, and opening the row again asks again", async () => {
  let clock = 1800000000000;
  const run = loadCard([facts([ended('t30')], ownSeat)], { ...asYuki, resolves: true, now: () => clock });
  await Promise.resolve();
  let t = unescape(openPage(run, 't30'));
  assert.ok(t.includes('Getting the notes…'), notesOf(t));
  clock += 9000;
  for (const x of run.timers.filter((x) => x.ms === 10050)) x.f();
  assert.ok(unescape(run.text()).includes('Getting the notes…'), 'not yet');
  clock += 1000;
  for (const x of run.timers.filter((x) => x.ms === 10050)) x.f();
  t = unescape(run.text());
  assert.ok(t.includes('get the notes. Open it again to try once more.') && !t.includes('Getting the notes'), notesOf(t));
  t = unescape(openPage(run, 't30'));
  assert.equal(asked(run).length, 2, 'asked again');
  assert.ok(t.includes('Getting the notes…'), notesOf(t));
  run.arrive(answer('t30', 'aaaa'));
  assert.ok(unescape(run.text()).includes('They open at nine.'));
});

test('a replayed answer is dropped, and the opened row asks for its own', async () => {
  const run = await seatCard([facts([ended('t30')], ownSeat), answer('t30', 'aaaa')]);
  const t = unescape(openPage(run, 't30'));
  assert.ok(t.includes('Getting the notes…') && !t.includes('They open at nine.'), notesOf(t));
  assert.equal(asked(run).length, 1);
});

test("a group's card never asks, and draws no answer", async () => {
  const run = loadCard([facts([ended('t30')], { people: { yuki: ['yukis-hash'] } })], { ...asYuki, page: GROUP_HTML, resolves: true });
  await Promise.resolve();
  openPage(run, 't30');
  run.arrive(answer('t30', 'aaaa'));
  assert.deepEqual(asked(run), []);
  assert.ok(!unescape(run.text()).includes('They open at nine.'));
});

test('a note added on a lean row is drawn once, and is settled by the facts that carry it', async () => {
  const run = await seatCard([facts([ended('t30')], ownSeat)]);
  openPage(run, 't30');
  run.arrive(answer('t30', 'aaaa'));
  typeNote(run, 'Picked it up.');
  let t = unescape(addNote(run));
  assert.equal(count(notesOf(t), 'Picked it up.'), 1, notesOf(t));
  // The facts carry it: three lines, and a new mark.
  run.arrive(facts([ended('t30', { lean: 'dddd', linesMore: 3 })], ownSeat));
  assert.equal(run.ev('PENDING.length'), 0, 'carried');
  run.arrive(answer('t30', 'dddd', [...LINES, { by: 'yukis-hash', byName: 'Yuki', text: 'Picked it up.' }]));
  t = unescape(run.text());
  assert.equal(count(notesOf(t), 'Picked it up.'), 1, notesOf(t));
});

test('an answer moves only what a lean row left off', async () => {
  const run = await seatCard([facts([ended('t30')], ownSeat)]);
  openPage(run, 't30');
  const a = answer('t30', 'aaaa');
  a.row.state = 'open';
  a.row.title = 'Something else';
  run.arrive(a);
  const t = unescape(run.text());
  assert.ok(t.includes('Ring the pharmacy') && !t.includes('Something else') && t.includes('They open at nine.'), t.slice(0, 3000));
});
