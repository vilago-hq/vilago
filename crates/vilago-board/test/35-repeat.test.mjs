// The tasks app's tests for app/parts/35-repeat.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { choicesOf } from './harness.mjs';
import { here, EX, loadCard, payloads } from './harness.mjs';
import { facts, sheetOf, asYuki, go, YUKI } from './harness.mjs';
import { type, yukisSeat, press, answer } from './harness.mjs';
import { jobsCard, openJob, pressIn, DENTIST } from './harness.mjs';
import { editCard, editJob, field, choose } from './harness.mjs';
import { saved, typed } from './harness.mjs';
// **This chat's jobs first, then each other chat's under its name** (#1909;
// Yuki, 22 Nov, on the mock: "I like the alternative"): the facts' `here`
// and `chat`. A row in this chat is today's; one under its chat doesn't
// name the chat again.
test("the Scheduled Jobs tab lists this chat's jobs first, then each other chat's under its name", () => {
  const run = jobsCard();
  const t = run.text();
  assert.equal(run.el('sub').textContent, 'Scheduled Jobs');
  assert.ok(t.includes('<div class="sect">In this chat <span class="c">1</span></div>'), t);
  assert.ok(t.includes('<div class="ti">News briefing</div>'), t);
  // By name, as the facts' agents give it (#1045's mockups, #1300).
  assert.ok(t.includes('Unu - j1 · every day at 8:00 and 17:00 · next '), t);
  assert.ok(t.includes('<div class="sect">In your other chats <span class="c">1</span></div>'), t);
  assert.ok(t.includes('<div class="sect">In Owl Hours</div>'), t);
  assert.ok(t.includes('<div class="sub">every day at 7:40</div>'), 'under its chat, not named again: ' + t);
  assert.ok(t.indexOf('In this chat') < t.indexOf('In your other chats'), t);
  assert.ok(t.indexOf('In your other chats') < t.indexOf('Owl Hours podcast digest'), t);
  // Calling is what a job says it does, not a switch (#1045).
  assert.ok(!t.includes('calls you'), t);
  assert.ok(!t.includes('paused'), 'no paused state: ' + t);
  assert.ok(t.includes('🔁'), t);
});
// **The chat with the soonest next run first, and in each chat its jobs
// soonest first** (#1909); one with no next run after them.
test("other chats come soonest first, and so do each chat's jobs", () => {
  const base = EX.facts_seat.jobs[0];
  const job = (id, title, next, over) => ({ ...base, id, title, prompt: title, next, here: false, ...over });
  const j2 = { agent: 'j2', group: null, chat: 'Du - j2' };
  const fam = { agent: null, group: 'Family', chat: 'Family' };
  const jobs = [
    { ...base, here: true, chat: 'Unu - j1' },
    job('a', 'Invoice check', 1791900000, j2),
    job('b', 'Grocery list', 1791800000, fam),
    job('c', 'Paused one', null, fam),
    job('d', 'Standup notes', 1791700000, j2),
  ];
  const t = loadCard([facts([], yukisSeat), { ...EX.facts_seat, jobs }], { ...asYuki, hash: '#jobs' }).text();
  const at = (s) => {
    const i = t.indexOf(s);
    assert.ok(i >= 0, s + ' is not shown: ' + t);
    return i;
  };
  assert.ok(t.includes('<div class="sect">In your other chats <span class="c">4</span></div>'), t);
  // Du - j2's chat first: its Standup notes runs before anything in Family.
  assert.ok(at('<div class="sect">With Du - j2</div>') < at('<div class="sect">In Family</div>'), t);
  assert.ok(at('>Standup notes<') < at('>Invoice check<'), 'in a chat, soonest first: ' + t);
  assert.ok(at('>Invoice check<') < at('<div class="sect">In Family</div>'), 'a chat\'s jobs together: ' + t);
  assert.ok(at('>Grocery list<') < at('>Paused one<'), 'no next run last: ' + t);
});
// **None in this chat** (#1909): said under its heading, with the other
// chats' below.
test('none in this chat says so, above the other chats', () => {
  const jobs = EX.facts_seat.jobs.map((j) => ({ ...j, here: false }));
  const t = loadCard([facts([], yukisSeat), { ...EX.facts_seat, jobs }], { ...asYuki, hash: '#jobs' }).text();
  assert.ok(t.includes('<div class="sect">In this chat <span class="c">0</span></div><div class="empty">None in this chat.</div>'), t);
  assert.ok(t.includes('<div class="sect">In your other chats <span class="c">2</span></div>'), t);
  assert.ok(t.includes('<div class="sect">With Unu - j1</div>'), t);
});
// **A group's card has no Scheduled Jobs** (#1909): no bar, and not at
// `#jobs` either, even if it were sent a seat's facts.
test("a group's card never lists jobs", () => {
  const group = loadCard([facts([], YUKI), EX.facts_seat], { ...asYuki, hash: '#jobs' });
  const t = group.text();
  assert.equal(group.el('tabs').innerHTML, '');
  assert.ok(!t.includes('In this chat') && !t.includes('News briefing'), t);
});
test("a job's sheet asks before Delete, sends it once, and says what came of it", () => {
  const run = jobsCard();
  let t = openJob(run, 's4');
  assert.ok(t.includes('<h2>News briefing</h2>') && t.includes('A short news briefing from my feeds, here.'), t);
  assert.ok(t.includes('<dt>Posts to</dt><dd>your chat with Unu - j1</dd>'), t);
  t = pressIn(run, '[data-sched-ask]');
  assert.ok(t.includes('Delete &quot;News briefing&quot;? It won&#39;t run again. A run already going finishes.') ||
    t.includes("Delete \"News briefing\"? It won't run again. A run already going finishes."), t);
  assert.equal(payloads(run.sent).filter((p) => p.kind === 'schedule.delete').length, 0, 'nothing until the confirm');
  // Tapped twice, as a hurried thumb does, before the answer.
  const del = run.el('list').querySelectorAll('[data-sched-delete]')[0];
  del.onclick();
  del.onclick();
  const sent = payloads(run.sent).filter((p) => p.kind === 'schedule.delete');
  assert.equal(sent.length, 1, 'once');
  assert.deepEqual(Object.keys(sent[0]).sort(), Object.keys(EX.schedule_delete).sort());
  assert.equal(sent[0].kind, 'schedule.delete');
  assert.equal(sent[0].id, 's4');
  assert.match(sent[0].request, /^[0-9a-f]{16}$/);
  assert.ok(run.text().includes('Deleting'), run.text());
  run.arrive({ ...EX.schedule_result, request: sent[0].request });
  t = run.text();
  assert.ok(t.includes('class="saved"') && t.includes('It won&#39;t run again'), t);
  assert.ok(!t.includes('<div class="sheet"'), 'the sheet closed');
});
test('a refused Delete is said on the sheet, beside Delete', () => {
  const run = jobsCard();
  openJob(run, 's4');
  pressIn(run, '[data-sched-ask]');
  pressIn(run, '[data-sched-delete]');
  const req = payloads(run.sent).find((p) => p.kind === 'schedule.delete').request;
  run.arrive({ v: 1, kind: 'schedule.result', request: req, id: 's4', ok: false, said: 'That job is not scheduled any more.' });
  const t = run.text();
  assert.ok(t.includes('<p class="refused">That job is not scheduled any more.</p>'), t);
  assert.ok(t.includes('data-sched-ask'), 'Delete again: ' + t);
});
test('no jobs says how to make one', () => {
  const run = loadCard([facts([], yukisSeat), { ...EX.facts_seat, jobs: [] }], { ...asYuki, hash: '#jobs' });
  assert.ok(run.text().includes('No scheduled jobs.'), run.text());
});
test("jobs are said on the person's clock, not the phone's, and the foot says which", () => {
  const s4 = { ...EX.facts_seat.jobs[0], next: Date.UTC(2026, 10, 2, 15, 0) / 1000 };
  // Both in this chat (#1909), as today's rows.
  const run = editCard([s4, { ...DENTIST, here: true }]);
  const t = run.text();
  assert.ok(t.includes('Unu - j1 · every day at 8:00 and 17:00 · next Mon 7:00'), t);
  assert.ok(t.includes('Unu - j1 · Once, on Thu 5 Nov at 8:30 · next Thu 8:30'), t);
  assert.ok(t.includes('⏰'), 'a one-time job is marked as one: ' + t);
  assert.equal(run.el('foot').textContent, 'Times are Pacific (Los Angeles). Tap a job to change it. To set one up, ask an agent.');
});
test("a job's sheet has Edit above Delete, and no Calls you", () => {
  const run = editCard();
  openJob(run, 's7');
  const s = sheetOf(run);
  assert.ok(s.includes('data-sched-edit') && s.indexOf('data-sched-edit') < s.indexOf('data-sched-ask'), s);
  assert.ok(s.includes('<button class="big" data-sched-edit="s7">Edit</button>'), s);
  assert.ok(!s.includes('Calls you'), s);
  assert.ok(s.includes('<p class="hint">Times are Pacific (Los Angeles).</p>'), s);
});
test("Edit opens the task repeat editor on the job's timing, with At", () => {
  const run = editCard();
  editJob(run, 's4');
  const s = sheetOf(run);
  assert.ok(s.includes('<div class="sheet edit"'), s);
  assert.ok(s.includes('🔁 Editing a scheduled job</div><h2>News briefing</h2>'), s);
  // The prompt is the field's own value, as Preact sets it (#1869 PR 6a).
  assert.ok(field(run, '[data-job-prompt]').value.endsWith('A short news briefing from my feeds, here.'), s);
  assert.ok(s.includes('<div class="repsum">Every day at 8:00 and 17:00</div>'), s);
  assert.equal(field(run, '[data-job-kind]').value, 'daily');
  assert.ok(s.includes('aria-label="Repeat: Daily">Daily</button>'), s);
  const kinds = choicesOf(run, 'job-kind');
  for (const k of ['Doesn&#39;t repeat', 'Weekly', 'Monthly', 'Hourly']) assert.ok(kinds.includes('>' + k + '</button>'), k + ': ' + kinds);
  assert.ok(s.includes('>8:00</button>') && s.includes('>17:00</button>'), s);
  assert.equal(run.el('list').querySelectorAll('[data-job-time-x]').length, 2, 'each can go, as there are two');
  assert.ok(s.includes('+ Add time'), s);
  assert.ok(s.includes('<button data-job-end="never" aria-pressed="true">Never</button>'), s);
  assert.ok(s.includes('Times are Pacific (Los Angeles). Runs: Unu - j1 · Posts to your chat with Unu - j1. To change those, ask an agent.'), s);
  assert.ok(s.includes('data-job-save') && s.includes('data-job-cancel'), s);
  assert.ok(!s.includes('data-sched-ask'), 'no Delete while editing: ' + s);
});
test('weekly, at several times a day: Save sends the timing, once, and not what it does', () => {
  const run = editCard();
  editJob(run, 's4');
  let t = choose(run, '[data-job-kind]', 'weekly');
  // A new weekly repeat starts on today, Yuki's Friday.
  assert.ok(t.includes('<div class="repsum">Every week on Friday at 8:00 and 17:00</div>'), t);
  press(run, '[data-rep-day]', (b) => b.dataset.repDay === 'mon');
  pressIn(run, '[data-job-add]');
  t = run.text();
  assert.ok(t.includes('at 8:00, 17:00 and 18:00'), t);
  press(run, '[data-job-time-x]', (b) => b.dataset.jobTimeX === '1');
  t = choose(run, '[data-job-time]', '07:30', (f) => f.dataset.jobTime === '0');
  assert.ok(t.includes('<div class="repsum">Every week on Mon and Fri at 7:30 and 18:00</div>'), t);
  // Tapped twice, as a hurried thumb does, before the answer.
  const save = field(run, '[data-job-save]');
  save.onclick();
  save.onclick();
  const sent = payloads(run.sent).filter((p) => p.kind === 'schedule.edit');
  assert.equal(sent.length, 1, 'once');
  assert.deepEqual(Object.keys(sent[0]).sort(), Object.keys(EX.schedule_edit).filter((k) => k !== 'prompt').sort());
  assert.equal(sent[0].id, 's4');
  assert.match(sent[0].request, /^[0-9a-f]{16}$/);
  assert.deepEqual(sent[0].timing, {
    kind: 'repeat', repeat: { rule: { type: 'weekly', every: 1, days: ['mon', 'fri'] } },
    times: ['07:30', '18:00'], from: '2026-10-12',
  });
  assert.ok(run.text().includes('Saving'), run.text());
});
test('what it does, rewritten, is all a Save sends when the timing is as it was', () => {
  const run = editCard();
  editJob(run, 's4');
  const box = field(run, '[data-job-prompt]');
  box.value = 'News briefing\nA short news briefing from my feeds, and the weather.';
  box.oninput();
  const sent = saved(run);
  assert.equal(sent[0].prompt, 'News briefing\nA short news briefing from my feeds, and the weather.');
  assert.ok(!('timing' in sent[0]), JSON.stringify(sent[0]));
});
test('hourly: every few minutes, only between two times, until a day', () => {
  const run = editCard();
  editJob(run, 's4');
  let t = choose(run, '[data-job-kind]', 'hourly');
  assert.ok(t.includes('<div class="repsum">Every hour</div>'), t);
  assert.ok(!t.includes('data-job-add'), 'no At for an hourly job: ' + t);
  choose(run, '[data-job-unit]', 'minutes');
  t = choose(run, '[data-job-every]', '15');
  assert.ok(t.includes('<div class="repsum">Every 15 minutes</div>'), t);
  assert.ok(t.includes('role="switch" aria-checked="false"'), t);
  pressIn(run, '[data-job-between]');
  choose(run, '[data-job-to]', '21:00');
  press(run, '[data-job-end]', (b) => b.dataset.jobEnd === 'date');
  t = choose(run, '[data-job-until]', '2026-12-18');
  assert.ok(t.includes('<div class="repsum">Every 15 minutes, between 7:00 and 21:00, until 18 Dec 2026</div>'), t);
  assert.ok(t.includes('>18 Dec 2026</button>'), t);
  assert.deepEqual(saved(run)[0].timing, {
    kind: 'hourly', every_min: 15, between: { from: '07:00', to: '21:00' }, until: '2026-12-18',
  });
});
test("doesn't repeat: a one-time job on a day, at a time", () => {
  const run = editCard();
  editJob(run, 's4');
  let t = choose(run, '[data-job-kind]', 'once');
  assert.ok(t.includes('⏰ Editing a scheduled job'), t);
  choose(run, '[data-job-day]', '2026-11-05');
  t = choose(run, '[data-job-at]', '08:30');
  assert.ok(t.includes('<div class="repsum">Once, on Thu 5 Nov at 8:30</div>'), t);
  assert.ok(t.includes('>Thu 5 Nov 2026</button>') && t.includes('>8:30</button>'), t);
  assert.ok(!t.includes('End repeat'), t);
  assert.deepEqual(saved(run)[0].timing, { kind: 'once', day: '2026-11-05', at: '08:30' });
});
test('a one-time job opens on its day and time', () => {
  const run = editCard([DENTIST]);
  editJob(run, 's9');
  const s = sheetOf(run);
  assert.ok(s.includes('⏰ Editing a scheduled job'), s);
  assert.equal(field(run, '[data-job-kind]').value, 'once');
  assert.match(s, />Doesn(&#39;|')t repeat<\/button>/);
  assert.ok(s.includes('<div class="repsum">Once, on Thu 5 Nov at 8:30</div>'), s);
});
test('monthly: each day picked, or on the…', () => {
  const run = editCard();
  editJob(run, 's4');
  let t = choose(run, '[data-job-kind]', 'monthly');
  assert.ok(t.includes('<div class="repsum">Every month on the 30th at 8:00 and 17:00</div>'), t);
  press(run, '[data-rep-date]', (b) => b.dataset.repDate === '15');
  t = run.text();
  assert.ok(t.includes('<div class="repsum">Every month on the 15th and 30th at 8:00 and 17:00</div>'), t);
  press(run, '[data-rep-mode]', (b) => b.dataset.repMode === 'the');
  t = run.text();
  assert.ok(t.includes('<div class="repsum">Every month on the last Friday at 8:00 and 17:00</div>'), t);
  assert.deepEqual(saved(run)[0].timing.repeat, {
    rule: { type: 'monthly', every: 1, on: { the: { nth: 'last', what: { day: 'fri' } } } },
  });
});
test("a timing the editor can't show opens in words, and isn't lost by editing what it does", () => {
  const run = editCard();
  editJob(run, 's7');
  let s = sheetOf(run);
  assert.ok(s.includes('This job&#39;s timing was set in a way the editor can&#39;t show: <b>every day at 7:40</b>.') ||
    s.includes("This job's timing was set in a way the editor can't show: <b>every day at 7:40</b>."), s);
  assert.ok(s.includes('Pick a new timing'), s);
  assert.ok(!s.includes('data-job-kind'), s);
  assert.ok(s.includes('Times are Pacific (Los Angeles). Posts to Owl Hours. To change that, ask an agent.'), s);
  const box = field(run, '[data-job-prompt]');
  box.value = 'Owl Hours podcast digest, in three lines';
  box.oninput();
  const sent = saved(run);
  assert.equal(sent[0].prompt, 'Owl Hours podcast digest, in three lines');
  assert.ok(!('timing' in sent[0]), 'its timing stays: ' + JSON.stringify(sent[0]));
});
test('Pick a new timing replaces one the editor can\'t show', () => {
  const run = editCard();
  editJob(run, 's7');
  const t = pressIn(run, '[data-job-pick]');
  assert.ok(t.includes('<div class="repsum">Every day at 9:00</div>'), t);
  assert.deepEqual(saved(run)[0].timing, {
    kind: 'repeat', repeat: { rule: { type: 'daily', every: 1 } }, times: ['09:00'], from: '2026-10-30',
  });
});
test('a refused Save is said above Save, and the editor keeps what was typed', () => {
  const run = editCard();
  editJob(run, 's4');
  const box = field(run, '[data-job-prompt]');
  box.value = 'Add one line on the markets.';
  box.oninput();
  const req = saved(run)[0].request;
  // Deleted elsewhere while this was open: the facts come without it.
  run.arrive({ ...EX.facts_seat, jobs: [] });
  run.arrive({ v: 1, kind: 'schedule.result', request: req, id: 's4', ok: false,
    said: 'Not saved: this job was deleted while you were editing it.' });
  run.text();
  const s = sheetOf(run);
  assert.ok(s.includes('<p class="refused">Not saved: this job was deleted while you were editing it.</p>'), s);
  assert.ok(s.indexOf('class="refused"') < s.indexOf('data-job-save'), 'said above Save: ' + s);
  assert.equal(field(run, '[data-job-prompt]').value, 'Add one line on the markets.', s);
});
test('a Save that went through closes the editor and the sheet, and says so', () => {
  const run = editCard();
  editJob(run, 's4');
  choose(run, '[data-job-kind]', 'weekly');
  const req = saved(run)[0].request;
  run.arrive({ v: 1, kind: 'schedule.result', request: req, id: 's4', ok: true,
    said: 'Saved "News briefing": Every week on Friday at 8:00 and 17:00.' });
  const t = run.text();
  assert.ok(t.includes('<div class="saved">Saved &quot;News briefing&quot;') || t.includes('<div class="saved">Saved "News briefing"'), t);
  assert.ok(!t.includes('<div class="sheet'), 'closed: ' + t);
});
test('at most six times a day, and × only while there is more than one', () => {
  const run = editCard();
  editJob(run, 's4');
  for (let i = 0; i < 4; i++) pressIn(run, '[data-job-add]');
  let t = run.text();
  assert.equal(run.el('list').querySelectorAll('[data-job-time]').length, 6);
  assert.ok(!t.includes('data-job-add'), 'no seventh: ' + t);
  for (let i = 0; i < 5; i++) pressIn(run, '[data-job-time-x]');
  t = run.text();
  assert.equal(run.el('list').querySelectorAll('[data-job-time]').length, 1);
  assert.equal(run.el('list').querySelectorAll('[data-job-time-x]').length, 0, t);
});
test("Cancel goes back to the job's sheet, and sends nothing", () => {
  const run = editCard();
  editJob(run, 's4');
  choose(run, '[data-job-kind]', 'hourly');
  const t = pressIn(run, '[data-job-cancel]');
  assert.ok(t.includes('data-sched-edit') && !t.includes('Editing a scheduled job'), t);
  assert.equal(payloads(run.sent).filter((p) => p.kind === 'schedule.edit').length, 0);
});
