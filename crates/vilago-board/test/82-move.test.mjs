// #2253. Both info lines address the original row, including after a handoff.
import test from 'node:test';
import assert from 'node:assert/strict';
import { go, payloads, loadCard, facts, row, asYuki, YUKI, utcSeat, WED, yukisAgents, lineOf } from './harness.mjs';

const now = Math.floor(WED / 1000);
const work = row('t42', { kind: 'agent', from: 'yuki', fromName: 'Yuki', to: 'j1', toName: 'Unu', toWhose: 'yuki',
  title: 'Draft a guide', createdAt: now - 720, state: 'claimed', legal: ['move', 'note'], lines: [lineOf('j1', 'Unu', 'Draft saved')] });
const moved = { ...work, to: 'j2', toName: 'Du', state: 'open', assignment: 33, handedBy: { by: 'yuki', at: now },
  lines: [...work.lines, { ...lineOf('yuki', 'Yuki', '➡️ from Unu to Du. Finish it'), moved: now }] };
const card = (r, seat = utcSeat, hash = '#row-t42') => loadCard([facts([r], seat), yukisAgents], { ...asYuki, now: WED, hash });
const all = (run, sel) => { run.text(); return run.el('list').querySelectorAll(sel); };
const button = (run) => all(run, '[data-pvalue]').find((b) => b.dataset.pvalue === 'move');
const acts = (run) => payloads(run.sent).filter((p) => p.type === 'act');
function pick(run) {
  button(run).onclick();
  assert.ok(payloads(run.sent).some((p) => p.type === 'giving' && p.for === work.id));
  run.arrive({ type: 'giving', for: work.id, people: [], agents: ['j2'], assignment: 0 });
  const choices = all(run, '[data-for-pick]');
  assert.deepEqual(Array.from(choices, (x) => x.dataset.forPick), ['agent:j2']);
  choices[0].onclick();
}

test('Move to… asks before stopping, cancels cleanly and sends one shared note with the move', () => {
  const run = card(work);
  pick(run);
  assert.match(run.text(), /Unu will stop\. Du - j2 will get the same task with its notes and files\./);
  assert.match(run.text(), /Move to Du - j2/);
  all(run, '[data-move-cancel]')[0].onclick();
  assert.deepEqual(acts(run), []);
  pick(run);
  const note = all(run, '[data-move-note]')[0];
  note.value = ' Finish it ';
  note.oninput();
  run.arrive(facts([work], utcSeat));
  assert.equal(all(run, '[data-move-note]')[0].value, ' Finish it ');
  const confirm = all(run, '[data-set]')[0];
  confirm.onclick();
  confirm.onclick();
  assert.deepEqual(acts(run), [{ type: 'act', id: 't42', action: 'move', assignment: 0, to: 'j2', self: 'yukis-hash', note: 'Finish it' }]);
  assert.match(run.text(), /Du - j2 · not started · moved just now/);
  run.arrive(facts([moved], utcSeat));
  assert.match(run.text(), /Du · not started · moved just now/);
});

test('only the person or poster in their own chat, including after a decline, can move without typing', () => {
  assert.ok(!button(card(work, YUKI)));
  assert.ok(!button(card({ ...work, from: 'sam', toWhose: 'sam' })));
  assert.ok(!button(card({ ...work, state: 'asked', legal: ['cancel'] })));
  assert.ok(button(card({ ...work, from: 'sam' })));
  assert.ok(button(card({ ...work, toWhose: 'sam' })));
  const run = card({ ...work, state: 'declined' });
  pick(run);
  all(run, '[data-set]')[0].onclick();
  assert.equal(acts(run)[0].note, '');
});

test('a new assignment arriving under an open sheet invalidates confirmation', () => {
  const run = card(work);
  pick(run);
  run.arrive(facts([moved], utcSeat));
  all(run, '[data-set]')[0]?.onclick();
  assert.deepEqual(acts(run), []);
});

test('the old info line at startup and the new one while open reach the same updated task', () => {
  const run = card(work);
  assert.match(run.text(), /Unu · working on it/);
  run.arrive(facts([moved], utcSeat));
  const open = run.text();
  go(run, 'tasks');
  for (const text of [open, card(moved).text(), go(run, 'row-t42')]) {
    assert.match(text, /Du · not started · moved just now/);
    assert.match(text, /Draft saved/);
    assert.match(text, /You[^<]*12:00/);
    assert.equal(text.split('➡️ from Unu to Du. Finish it').length, 2);
  }
});


test('a group child moves without exposing a private note and a stale list offers no target', () => {
  const run = card({ ...work, parent: 't41', assignment: 32 });
  button(run).onclick();
  const reply = { type: 'giving', for: work.id, agents: ['j2'], people: [], noNote: true };
  run.arrive({ ...reply, assignment: 31 });
  assert.equal(all(run, '[data-for-pick]').length, 0);
  run.arrive({ ...reply, assignment: 32 });
  all(run, '[data-for-pick]')[0].onclick();
  assert.equal(all(run, '[data-move-note]').length, 0);
  all(run, '[data-set]')[0].onclick();
  assert.equal(acts(run)[0].assignment, 32);
  assert.equal(acts(run)[0].note, '');
});
