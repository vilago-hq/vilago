// The tasks app's tests for the Scheduled Jobs tab, drawn by Preact (#1869
// PR 6a): `35-repeat.js`'s `JobsView` -- the lists, each chat's under its
// name, a job's sheet and its editor, each keyed by its job -- and
// `RepeatRule`, the task repeat editor's too (#1869 PR 7d). State that goes
// with the job; double taps; hostile and non-string facts.
import test from 'node:test';
import assert from 'node:assert/strict';
import { EX, unescape, go, payloads, loadCard, facts, asYuki, yukisSeat, isOff } from './harness.mjs';
import { ZONED, FRI_8PM, DENTIST, sheetOf } from './harness.mjs';

const H = '<img src=x onerror=alert(1)>" data-evil="1';
const held = (run) => run.ev('VIEWS.has(document.getElementById("list"))');
const all = (run, sel) => { run.text(); return run.el('list').querySelectorAll(sel); };
const one = (run, sel, pick = () => true) => all(run, sel).find(pick);
const tap = (run, sel, pick) => { const b = one(run, sel, pick); assert.ok(b, 'nothing matches ' + sel + ' in ' + run.text()); b.onclick(); return run.text(); };
const open = (run, id) => tap(run, '[data-sched]', (b) => b.dataset.sched === id);
const edit = (run, id) => { open(run, id); return tap(run, '[data-sched-edit]'); };
const prompt = (run) => one(run, '[data-job-prompt]');
const typePrompt = (run, v) => { const n = prompt(run); n.value = v; n.oninput(); return n; };
const sent = (run, kind) => payloads(run.sent).filter((p) => p.kind === kind);

// **Made-up jobs**, one of each timing the editor shows, and one it can't:
// two in this chat, the rest in two other chats.
const at = (d, h) => Date.UTC(2026, 10, d, h) / 1000;
const job = (over) => ({ agent: 'j1', group: null, here: true, chat: 'Unu - j1', calls: false, ...over });
const PLANTS = job({ id: 'p1', title: 'Water the plants', prompt: 'Remind me to water the plants.', when: 'every Friday at 17:00',
  next: at(6, 1), timing: { kind: 'repeat', repeat: { rule: { type: 'weekly', every: 1, days: ['fri'] } }, times: ['17:00'], from: '2026-10-01' } });
const RENT = job({ id: 'r1', title: 'Rent', prompt: 'Remind me the rent is due.', when: 'every month on the 1st at 9:00',
  next: at(1, 17), timing: { kind: 'repeat', repeat: { rule: { type: 'monthly', every: 1, on: { each: [1] } } }, times: ['09:00'], from: '2026-10-01' } });
const SIGNUPS = job({ id: 'b1', title: 'Bake sale sign-ups', prompt: 'Count the sign-ups in the sheet.', when: 'every 2 hours, 8:00 to 20:00',
  next: at(2, 18), agent: null, group: 'Bake sale', here: false, chat: 'Bake sale',
  timing: { kind: 'hourly', every_min: 120, between: { from: '08:00', to: '20:00' } } });
const ODD = job({ id: 'o1', title: 'At sunrise', prompt: 'Say good morning.', when: 'at sunrise', next: null, agent: 'j2', here: false,
  chat: 'Du - j2', timing: null });
const DENT = { ...DENTIST, here: false, chat: 'Tri - j3', agent: 'j3' };
const JOBS = [PLANTS, RENT, SIGNUPS, ODD, DENT];
const card = (jobs = JOBS, opts = {}) => loadCard([facts([], ZONED), { ...EX.facts_seat, jobs }],
  { ...asYuki, hash: '#jobs', echo: false, now: FRI_8PM, deviceZone: 'Asia/Kolkata', ...opts });
// The editor on a job, its timing picked as a person would.
const kind = (run, k) => { const s = one(run, '[data-job-kind]'); s.value = k; s.onchange(); return run.text(); };

const SCREENS = [
  ['the lists, this chat and two other chats', () => card(), 'In your other chats'],
  ['no jobs', () => card([]), 'No scheduled jobs.'],
  ['none in this chat', () => card([SIGNUPS]), 'None in this chat.'],
  ["a job's sheet", () => { const r = card(); open(r, 'p1'); return r; }, 'Delete this job'],
  ["a job's sheet, Delete asked", () => { const r = card(); open(r, 'p1'); tap(r, '[data-sched-ask]'); return r; }, "It won't run again."],
  ["a job's sheet, deleting", () => { const r = card(); open(r, 'p1'); tap(r, '[data-sched-ask]'); tap(r, '[data-sched-delete]'); return r; },
    'The harness deletes it'],
  ['the editor, weekly at a time', () => { const r = card(); edit(r, 'p1'); return r; }, 'Editing a scheduled job'],
  ['the editor, monthly on dates', () => { const r = card(); edit(r, 'r1'); return r; }, 'On the…'],
  ['the editor, monthly on the second Friday', () => {
    const r = card();
    edit(r, 'r1');
    tap(r, '[data-rep-mode]', (b) => b.dataset.repMode === 'the');
    return r;
  }, 'Day: Friday'],
  ['the editor, hourly between two times', () => { const r = card(); edit(r, 'b1'); return r; }, 'Only between'],
  ['the editor, once', () => { const r = card(); edit(r, 's9'); return r; }, 'Doesn'],
  ["the editor, a timing it can't show", () => { const r = card(); edit(r, 'o1'); return r; }, 'Pick a new timing'],
  ['the editor, saving', () => { const r = card(); edit(r, 'p1'); typePrompt(r, 'And the fern.'); tap(r, '[data-job-save]'); return r; },
    'The harness saves it'],
];

// ---- Drawn by Preact, and the swap ----

test('the Jobs tab, a job\'s sheet and its editor are drawn by Preact, with no innerHTML write', () => {
  for (const [what, make, says] of SCREENS) {
    const run = make();
    const t = unescape(run.text());
    assert.ok(t.includes(says), what + ': ' + t);
    assert.equal(run.el('list').writes, 0, what + ' was written as markup');
    assert.equal(held(run), true, what + ': Preact holds the box');
  }
});

// **Both ways**, with the Tasks tab (#1869 PR 7b), Ideas (7a), the Agents
// tab and Setup, all Preact's. Back, the tab is drawn afresh: nothing open.
test('the Jobs tab swaps both ways with the tabs around it, and comes back with nothing open', () => {
  for (const [what, make, says] of SCREENS) {
    const run = make();
    for (const [other, its, preact] of [['work', 'Work', true], ['ideas', 'well lit place', true], ['agents', 'Your agents', true],
      ['setup', 'AI providers', true]]) {
      let t = unescape(go(run, other));
      assert.ok(t.includes(its) && !t.includes('data-sched='), what + ' to ' + other + ': ' + t);
      assert.equal(held(run), preact, what + ' to ' + other);
      t = unescape(go(run, 'jobs'));
      assert.ok(t.includes('Scheduled Jobs') && !t.includes('class="scrim"'), what + ', back from ' + other + ': ' + t);
      assert.equal(held(run), true, what + ', back from ' + other);
    }
  }
});

// ---- Identity: one job straight after another ----

// **Another job's sheet is its own**: none of the first's nodes, and not
// its Delete asked.
test("going straight from one job's sheet to another's draws the second in nodes of its own, with nothing of the first's", () => {
  const run = card();
  open(run, 'p1');
  tap(run, '[data-sched-ask]');
  const first = ['.sheet', '.sacts', '[data-close-sheet]'].map((s) => all(run, s)[0]);
  const t = unescape(open(run, 'r1'));
  assert.ok(sheetOf(run).includes('<h2>Rent</h2>') && !t.includes("It won't run again."), t);
  ['.sheet', '.sacts', '[data-close-sheet]'].forEach((s, i) => assert.notEqual(all(run, s)[0], first[i], s + ": the first job's node"));
  assert.ok(one(run, '[data-sched-edit]', (b) => b.dataset.schedEdit === 'r1'), 'its own Edit');
});

// **An editor is its job's**: another job opened never shows the first's
// draft -- the typed prompt or the timing picked -- and its own editor
// starts from its own facts. Main drew the first's draft in the second's
// sheet.
test("one job's editor straight after another's starts from its own job, in nodes of its own", () => {
  const run = card();
  edit(run, 'p1');
  const typed = typePrompt(run, 'Typed for the plants.');
  kind(run, 'daily');
  open(run, 'r1');
  let s = sheetOf(run);
  assert.ok(s.includes('<h2>Rent</h2>') && !s.includes('Typed for the plants.'), s);
  assert.ok(!s.includes('data-job-prompt'), 'the sheet, not an editor: ' + s);
  tap(run, '[data-sched-edit]');
  s = sheetOf(run);
  assert.ok(s.includes('Editing Rent'), s);
  assert.notEqual(prompt(run), typed, "the first job's field");
  assert.equal(prompt(run).value, 'Remind me the rent is due.');
  assert.ok(s.includes('aria-label="Repeat: Monthly"'), "its own timing: " + s);
  // Saving it sends its own prompt, untouched: no prompt at all.
  tap(run, '[data-job-save]');
  const p = sent(run, 'schedule.edit');
  assert.equal(p.length, 1);
  assert.equal(p[0].id, 'r1');
  assert.equal(p[0].prompt, undefined, JSON.stringify(p[0]));
});

// **Each chat's jobs are its own list**, keyed by the chat: two chats, two
// lists, and a job in each.
test("each other chat's jobs are a list of their own, under its name", () => {
  const run = card();
  const t = unescape(run.text());
  for (const [chat, title] of [['With Du - j2', 'At sunrise'], ['In Bake sale', 'Bake sale sign-ups'], ['With Tri - j3', 'Dentist reminder']]) {
    assert.ok(t.includes('<div class="sect">' + chat + '</div>'), chat + ': ' + t);
    assert.ok(t.indexOf(chat) < t.indexOf(title), chat);
  }
  assert.ok(t.includes('<div class="sect">In this chat <span class="c">2</span></div>'), t);
  assert.ok(t.includes('<div class="sect">In your other chats <span class="c">3</span></div>'), t);
});

// ---- State goes with the tab: drawn afresh, nothing of before ----

// **Away and back, the tab starts afresh**: no sheet, no editor, no draft,
// no "Deleted." from before. A redraw (facts arriving) keeps them.
test('the Jobs tab drawn afresh opens nothing and says nothing of before; a redraw keeps the editor and its draft', () => {
  for (const away of ['work', 'agents', 'setup']) {
    const run = card();
    edit(run, 'p1');
    typePrompt(run, 'Half a thought');
    run.arrive({ ...EX.facts_seat, jobs: JOBS });
    assert.equal(prompt(run).value, 'Half a thought', 'kept across a redraw');
    go(run, away);
    const t = go(run, 'jobs');
    assert.ok(!t.includes('class="scrim"'), away + ': ' + t);
    edit(run, 'p1');
    assert.equal(prompt(run).value, 'Remind me to water the plants.', away + ': its own prompt');
  }
  // A delete that went through says so, until the tab is drawn afresh.
  const run = card([PLANTS], { echo: true });
  open(run, 'p1');
  tap(run, '[data-sched-ask]');
  tap(run, '[data-sched-delete]');
  const req = sent(run, 'schedule.delete')[0].request;
  run.arrive({ v: 1, kind: 'schedule.result', request: req, id: 'p1', ok: true, said: 'Deleted "Water the plants".' });
  assert.ok(unescape(run.text()).includes('Deleted "Water the plants".'), run.text());
  go(run, 'work');
  assert.ok(!unescape(go(run, 'jobs')).includes('Deleted "Water the plants".'), run.text());
});

// ---- Double taps ----

test('each button that sends, tapped twice, sends once: the second tap lands on what replaced it', () => {
  // Delete: Deleting…, with no button; the first button tapped again, once.
  let run = card();
  open(run, 'p1');
  tap(run, '[data-sched-ask]');
  let b = one(run, '[data-sched-delete]');
  b.onclick();
  assert.equal(all(run, '[data-sched-delete]').length, 0, run.text());
  assert.ok(run.text().includes('Deleting'), run.text());
  b.onclick();
  assert.equal(sent(run, 'schedule.delete').length, 1);
  // Save: Saving…, with no button.
  run = card();
  edit(run, 'p1');
  typePrompt(run, 'And the fern.');
  b = one(run, '[data-job-save]');
  b.onclick();
  assert.equal(all(run, '[data-job-save]').length, 0, run.text());
  b.onclick();
  assert.equal(sent(run, 'schedule.edit').length, 1);
});

// **A number typed in the job editor's Every is the person's** (j2's
// review of #2006; so since #1869 PR 6a): facts arriving put no number
// back over it, and Save sends it, even if the field's change never fires.
test("a number typed in the job editor's Every isn't put back by facts, and Save sends it", () => {
  const run = card();
  edit(run, 'p1');
  const box = one(run, '.repevery');
  box.focus();
  box.value = '3';
  if (box.oninput) box.oninput();
  const writes = box.valueWrites;
  const n = run.sent.length;
  for (const [what, f] of [['the jobs', { ...EX.facts_seat, jobs: JOBS }], ['the tasks', facts([], ZONED)]]) {
    run.arrive(f);
    run.text();
    assert.ok(one(run, '.repevery') === box, what + ': the same field');
    assert.equal(box.value, '3', what);
    assert.equal(box.valueWrites, writes, what + ': nothing wrote its value');
    assert.ok(run.focused() === box, what + ': the focus');
    assert.equal(run.sent.length, n, what + ': nothing sent');
  }
  tap(run, '[data-job-save]');
  const p = sent(run, 'schedule.edit')[0];
  assert.ok(JSON.stringify(p).includes('"every":3'), JSON.stringify(p));
});

// ---- What the facts and the harness say ----

test('what a job, its chat and the harness say is text on the Jobs tab', () => {
  const evil = job({ id: 'e1', title: H, prompt: H, when: H, next: at(6, 1), chat: H, agent: 'j1', here: false,
    timing: { kind: 'repeat', repeat: { rule: { type: 'daily', every: 1 } }, times: ['09:00'], from: '2026-10-01' } });
  const group = job({ id: 'e2', title: H, prompt: H, when: H, next: null, agent: null, group: H, here: true, chat: H, timing: null });
  const run = card([evil, group], { echo: true });
  const shots = [run.text(), open(run, 'e1'), tap(run, '[data-sched-ask]')];
  tap(run, '[data-sched-delete]');
  let req = sent(run, 'schedule.delete')[0].request;
  run.arrive({ v: 1, kind: 'schedule.result', request: req, id: 'e1', ok: false, said: H });
  shots.push(run.text(), tap(run, '[data-sched-edit]'));
  assert.equal(prompt(run).value, H, "the prompt is its field's text");
  tap(run, '[data-job-save]');
  req = sent(run, 'schedule.edit')[0].request;
  run.arrive({ v: 1, kind: 'schedule.result', request: req, id: 'e1', ok: false, said: H });
  shots.push(run.text());
  run.arrive({ v: 1, kind: 'schedule.result', request: req, id: 'e1', ok: true, said: H });
  shots.push(run.text(), open(run, 'e2'), tap(run, '[data-sched-edit]'));
  for (const t of shots) {
    assert.ok(t.includes('&lt;img src=x onerror=alert(1)&gt;'), t);
    assert.ok(!t.includes('<img src=x') && !t.includes(' data-evil="1"'), t);
  }
});

test("facts that aren't strings are drawn as text, and the Jobs tab still draws", () => {
  const odd = job({ id: 'n1', title: 42, prompt: 43, when: 44, next: at(6, 1), chat: 45, here: false,
    timing: { kind: 'once', day: '2026-11-05', at: '08:30' } });
  const run = card([odd]);
  let t = unescape(run.text());
  // A chat's name that isn't a string gives way to its agent's, as on main.
  assert.ok(t.includes('<div class="ti">42</div>') && t.includes('<div class="sect">With Unu - j1</div>') && t.includes('>44 · next '), t);
  t = unescape(open(run, 'n1'));
  assert.ok(t.includes('<h2>42</h2>') && t.includes('<div class="asked">43</div>') && t.includes('<dd>44</dd>'), t);
  tap(run, '[data-sched-edit]');
  assert.equal(prompt(run).value, '43');
});

