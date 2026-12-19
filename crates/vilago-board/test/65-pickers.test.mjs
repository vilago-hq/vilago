// The tasks app's tests for the pickers a field opens (#1982; Yuki, 24 Nov,
// on a job's Repeat: the phone's own plain list, in another font, colour
// and shape). Every list, day and time on the Board opens a picker the page
// draws, New task's own -- its rows, its Day with the quick picks, its time
// wheels -- over whatever is open. The same choices, words and values; one
// tap opens, one tap picks a row, and Set keeps a day or a time; labelled,
// Escape closes, and the focus goes back to the field.
import test from 'node:test';
import assert from 'node:assert/strict';
import { html, EX, unescape, payloads, loadCard, facts, asYuki, yukisSeat, goldenCard, press, sets, go } from './harness.mjs';
import { newDraft, pickOpen, setPick, pressNew, values, openPage, whenOn, mineAt, dueOn, utcSeat, WED } from './harness.mjs';
import { editCard, editJob, saved, onScreen } from './harness.mjs';

// A field on the screen, by its id.
const fieldIn = (run, id) => {
  run.text();
  return onScreen(run, '[data-field]').find((b) => b.dataset.field === id);
};
// What the picker over the page draws: nothing while none is open.
const layer = (run) => {
  run.text();
  return run.el('picker').innerHTML;
};
// One tap on a field opens its picker.
const openF = (run, id) => {
  const b = fieldIn(run, id);
  assert.ok(b, 'no field ' + id + ' in ' + run.text());
  b.onclick();
  return layer(run);
};
// A list's rows, in order: [value, words, ticked].
const rows = (run) => [...layer(run).matchAll(/data-field-pick="([^"]*)" aria-pressed="(true|false)"[^>]*>([^<]*)/g)]
  .map(([, v, on, w]) => [unescape(v), unescape(w), on === 'true']);
const inPicker = (run, sel, pick = () => true) => {
  run.text();
  const b = run.el('picker').querySelectorAll(sel).find(pick);
  assert.ok(b, 'nothing matches ' + sel + ' in ' + layer(run));
  return b;
};
// One more tap picks a row; a day or a time is tapped, then Set.
const pickRow = (run, v) => {
  inPicker(run, '[data-field-pick]', (b) => unescape(b.dataset.fieldPick) === v).onclick();
  return run.text();
};
const tapDay = (run, ymd) => inPicker(run, '[data-cal-day]', (b) => b.dataset.calDay === ymd).onclick();
const nextMonth = (run) => inPicker(run, '[data-cal-month]', (b) => b.dataset.calMonth === '1').onclick();
const tapWheel = (run, v) => inPicker(run, '[data-wheel]', (b) => b.dataset.wheel === v).onclick();
const setF = (run) => {
  inPicker(run, '[data-set]').onclick();
  return run.text();
};
const choose = (run, id, v) => {
  openF(run, id);
  return pickRow(run, v);
};
const focusedField = (run) => run.focused() && run.focused().dataset && run.focused().dataset.field;
const esc = (run) => {
  run.fire('keydown', { key: 'Escape' });
  return run.text();
};

// ---- None of the phone's own ----

// The page as a card is built: its markup, its style and every script in
// it. The one number field, Every n, stays a field: it's typed, on the
// phone's number keys, and opens no picker.
test('no native select, date or time field is left in the Board', () => {
  const left = [];
  for (const re of [/<select\b/g, /<option\b/g, /type=["']?(date|time|datetime-local|month|week)\b/g]) {
    for (const m of html.matchAll(re)) left.push(m[0] + ': ' + html.slice(Math.max(0, m.index - 60), m.index + 40));
  }
  assert.deepEqual(left, []);
});

// **Which z-index the sheet gives an element of these classes**, as the
// cascade picks it: of the rules whose selector is only classes it has, the
// most classes wins, then the last (found on #1982's phone shots, not by a
// fake DOM: `.scrim`'s 20 came after `.pop`'s 30, and won).
const STYLE = html.match(/<style>([\s\S]*?)<\/style>/)[1].replace(/\/\*[\s\S]*?\*\//g, '');
const zOf = (...classes) => {
  let won = null;
  for (const [, sels, body] of STYLE.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    const z = (body.match(/z-index:\s*(\d+)/) || [])[1];
    if (!z) continue;
    for (const sel of sels.split(',').map((x) => x.trim())) {
      if (!/^(\.[\w-]+)+$/.test(sel)) continue;
      const has = sel.slice(1).split('.');
      if (has.every((c) => classes.includes(c)) && (!won || has.length >= won.n)) won = { n: has.length, z: Number(z) };
    }
  }
  assert.ok(won, classes.join(' ') + ' gets no z-index');
  return won.z;
};
// **A page's pop-up is over New task's sheet** (j2's nit on #1983): a
// picker's `scrim pop`, at `.pop`'s height, not `.scrim`'s.
test("a page's picker is drawn over New task's sheet, and over a sheet", () => {
  assert.ok(zOf('scrim', 'pop') > zOf('qdock'), 'under New task: ' + zOf('scrim', 'pop'));
  assert.ok(zOf('scrim', 'pop') > zOf('scrim'), 'under a sheet');
});
// **A field's picker is the same pop-up**, drawn after the screen, so it is
// over one as high: a page's picker, or a job's editor.
test("a field's picker is drawn over New task's sheet", () => {
  assert.ok(zOf('scrim', 'pop') > zOf('qdock'), 'under the sheet');
  assert.ok(html.indexOf('<div id="picker">') > html.indexOf('<div id="list">'), 'drawn after the screen, so over a sheet as high');
  const run = newDraft();
  pickOpen(run, 'repeats');
  assert.ok(openF(run, 'reptype').startsWith('<div class="scrim pop"'), layer(run));
});

// ---- A task's Repeat editor (1-4) ----

test("a task's Repeat opens New task's list: one tap opens, one picks, with the same choices", () => {
  const run = newDraft();
  pickOpen(run, 'repeats');
  const f = fieldIn(run, 'reptype');
  assert.ok(f, run.text());
  assert.equal(f.attrs['aria-label'], 'Repeat: Never', 'labelled, with its value');
  assert.equal(f.attrs['aria-haspopup'], 'dialog');
  assert.equal(f.attrs['aria-expanded'], 'false');
  const l = openF(run, 'reptype');
  assert.ok(l.includes('role="dialog" aria-modal="true" aria-label="Repeat"'), l);
  assert.ok(l.includes('<h2>Repeat</h2>'), l);
  assert.equal(fieldIn(run, 'reptype').attrs['aria-expanded'], 'true');
  assert.deepEqual(rows(run), [['never', 'Never', true], ['daily', 'Daily', false], ['weekly', 'Weekly', false],
    ['monthly', 'Monthly', false]]);
  assert.ok(!l.includes('data-set'), 'a row is picked with one tap, no Set: ' + l);
  assert.equal(run.focused() && run.focused().dataset.pickSheet, 'list', 'the focus is in the picker');
  const t = pickRow(run, 'weekly');
  assert.equal(layer(run), '', 'closed by the pick');
  assert.ok(t.includes('Every week on Wednesday'), 'from today: ' + t);
  assert.equal(focusedField(run), 'reptype', 'the focus is back on the field');
  assert.equal(fieldIn(run, 'reptype').attrs['aria-label'], 'Repeat: Weekly');
  setPick(run);
  assert.deepEqual(values(run).slice(0, 3), [['day', 'Wed 14'], ['time', 'Time'], ['repeats', 'Weekly']]);
});
test('a row picked again is no change: the days picked stay', () => {
  const run = newDraft();
  pickOpen(run, 'repeats');
  choose(run, 'reptype', 'weekly');
  pressNew(run, 'rep-day', 'repDay', 'fri');
  let t = run.text();
  assert.ok(t.includes('Every week on Wed and Fri'), t);
  t = choose(run, 'reptype', 'weekly');
  assert.ok(t.includes('Every week on Wed and Fri'), 'not started over: ' + t);
});
test("a page's Repeats: monthly on the second Tuesday, until a day picked on New task's Day, as before", () => {
  const run = loadCard([facts([mineAt('r1', { due: dueOn('2026-10-13') })], utcSeat)], { ...asYuki, now: WED });
  openPage(run, 'r1');
  const w = whenOn(run);
  w.open('repeats');
  choose(run, 'reptype', 'monthly');
  w.tap('[data-rep-mode]', 'repMode', 'the');
  openF(run, 'repnth');
  assert.deepEqual(rows(run).map((r) => r[1]), ['first', 'second', 'third', 'fourth', 'last']);
  assert.equal(rows(run).find((r) => r[2])[0], 'second', "its own day's: the 13th is the second Tuesday");
  pickRow(run, 'first');
  openF(run, 'repwhat');
  assert.deepEqual(rows(run).map((r) => r[1]), ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday',
    'day', 'weekday', 'weekend day']);
  pickRow(run, 'weekday');
  assert.equal(w.summary(), 'Every month on the first weekday');
  w.tap('[data-rep-end]', 'repEnd', 'date');
  // On a date…: nothing picked yet, as the empty field it was.
  assert.equal(fieldIn(run, 'repuntil').value, '');
  assert.equal(fieldIn(run, 'repuntil').attrs['aria-label'], 'End repeat on: Pick a day');
  const l = openF(run, 'repuntil');
  assert.ok(l.includes('class="qpicks"') && l.includes('class="cal"'), "New task's Day, quick picks first: " + l);
  assert.ok(l.includes('<span>October 2026</span>'), 'on this month: ' + l);
  nextMonth(run);
  nextMonth(run);
  tapDay(run, '2026-12-31');
  assert.equal(w.summary(), 'Every month on the first weekday', 'kept only with Set');
  setF(run);
  assert.equal(layer(run), '');
  assert.equal(focusedField(run), 'repuntil');
  assert.equal(w.summary(), 'Every month on the first weekday, until 31 Dec 2026');
  w.save();
  assert.deepEqual(w.sent().pop().repeat,
    { rule: { type: 'monthly', every: 1, on: { the: { nth: 'first', what: 'weekday' } } }, until: '2026-12-31' });
});
test("Escape closes a field's picker and nothing else, picking nothing, and the focus goes back", () => {
  const run = newDraft();
  pickOpen(run, 'repeats');
  openF(run, 'reptype');
  esc(run);
  assert.equal(layer(run), '');
  assert.ok(run.text().includes('data-picker="repeats"'), 'Repeats is still open: ' + run.text());
  assert.equal(fieldIn(run, 'reptype').attrs['aria-label'], 'Repeat: Never');
  assert.equal(focusedField(run), 'reptype');
  // A tap outside it is the same.
  openF(run, 'reptype');
  const sc = inPicker(run, '[data-pop-scrim]');
  sc.onclick({ target: sc });
  assert.equal(layer(run), '');
  assert.ok(run.text().includes('data-picker="repeats"'), run.text());
});

// ---- A scheduled job's editor (5-8) ----

test("a job's Repeat (Yuki's screenshot) is New task's list, with the same choices and its timing ticked", () => {
  const run = editCard();
  editJob(run, 's4');
  assert.equal(fieldIn(run, 'job-kind').attrs['aria-label'], 'Repeat: Daily');
  openF(run, 'job-kind');
  assert.deepEqual(rows(run), [['once', "Doesn't repeat", false], ['daily', 'Daily', true], ['weekly', 'Weekly', false],
    ['monthly', 'Monthly', false], ['hourly', 'Hourly', false]]);
  const t = pickRow(run, 'weekly');
  assert.ok(t.includes('<div class="repsum">Every week on Friday at 8:00 and 17:00</div>'), t);
  assert.equal(focusedField(run), 'job-kind');
});
test("a job's At is New task's time wheels, kept with Set, and saved as before", () => {
  const run = editCard();
  editJob(run, 's4');
  choose(run, 'job-kind', 'weekly');
  press(run, '[data-rep-day]', (b) => b.dataset.repDay === 'mon');
  assert.equal(fieldIn(run, 'job-time:0').attrs['aria-label'], 'At: 8:00');
  const l = openF(run, 'job-time:0');
  assert.ok(l.includes('class="wheels"') && l.includes('aria-label="At"'), l);
  tapWheel(run, 'h:7');
  tapWheel(run, 'm:10');
  tapWheel(run, 'm:20');
  tapWheel(run, 'm:30');
  assert.ok(run.text().includes('at 8:00 and 17:00'), 'kept only with Set: ' + run.text());
  const t = setF(run);
  assert.ok(t.includes('<div class="repsum">Every week on Mon and Fri at 7:30 and 17:00</div>'), t);
  assert.equal(focusedField(run), 'job-time:0');
  assert.deepEqual(saved(run)[0].timing, {
    kind: 'repeat', repeat: { rule: { type: 'weekly', every: 1, days: ['mon', 'fri'] } },
    times: ['07:30', '17:00'], from: '2026-10-12',
  });
});
test("a time's × still takes it off, apart from the time that opens its picker", () => {
  const run = editCard();
  editJob(run, 's4');
  press(run, '[data-job-time-x]', (b) => b.dataset.jobTimeX === '1');
  assert.equal(layer(run), '', 'the × opens no picker');
  assert.ok(run.text().includes('<div class="repsum">Every day at 8:00</div>'), run.text());
});
test('hourly: the every and unit lists, From and To on the wheels, until a day, as before', () => {
  const run = editCard();
  editJob(run, 's4');
  choose(run, 'job-kind', 'hourly');
  openF(run, 'job-unit');
  assert.deepEqual(rows(run), [['minutes', 'minutes', false], ['hours', 'hour', true]]);
  pickRow(run, 'minutes');
  openF(run, 'job-every');
  assert.deepEqual(rows(run).map((r) => r[0]), ['5', '10', '15', '30']);
  assert.equal(rows(run).find((r) => r[2])[0], '30');
  let t = pickRow(run, '15');
  assert.ok(t.includes('<div class="repsum">Every 15 minutes</div>'), t);
  press(run, '[data-job-between]');
  assert.equal(fieldIn(run, 'job-to').attrs['aria-label'], 'To: 22:00');
  openF(run, 'job-to');
  tapWheel(run, 'h:9');
  setF(run);
  press(run, '[data-job-end]', (b) => b.dataset.jobEnd === 'date');
  assert.equal(fieldIn(run, 'job-until').attrs['aria-label'], 'End repeat on: 29 Nov 2026');
  openF(run, 'job-until');
  nextMonth(run);
  tapDay(run, '2026-12-18');
  t = setF(run);
  assert.ok(t.includes('<div class="repsum">Every 15 minutes, between 7:00 and 21:00, until 18 Dec 2026</div>'), t);
  assert.deepEqual(saved(run)[0].timing, {
    kind: 'hourly', every_min: 15, between: { from: '07:00', to: '21:00' }, until: '2026-12-18',
  });
});
test("doesn't repeat: On is New task's Day and at its wheels, as before", () => {
  const run = editCard();
  editJob(run, 's4');
  choose(run, 'job-kind', 'once');
  assert.equal(fieldIn(run, 'job-day').attrs['aria-label'], 'On: Fri 30 Oct 2026');
  const l = openF(run, 'job-day');
  assert.ok(l.includes('aria-pressed="true" aria-label="Friday, October 30"') || l.includes('cday on'), 'its day picked: ' + l);
  nextMonth(run);
  tapDay(run, '2026-11-05');
  setF(run);
  openF(run, 'job-at');
  tapWheel(run, 'm:10');
  tapWheel(run, 'm:20');
  tapWheel(run, 'm:30');
  const t = setF(run);
  assert.ok(t.includes('<div class="repsum">Once, on Thu 5 Nov at 8:30</div>'), t);
  assert.deepEqual(saved(run)[0].timing, { kind: 'once', day: '2026-11-05', at: '08:30' });
});
test("a job's monthly On the… is the task editor's lists", () => {
  const run = editCard();
  editJob(run, 's4');
  choose(run, 'job-kind', 'monthly');
  press(run, '[data-rep-mode]', (b) => b.dataset.repMode === 'the');
  choose(run, 'job-repnth', 'second');
  const t = choose(run, 'job-repwhat', 'weekend_day');
  assert.ok(t.includes('<div class="repsum">Every month on the second weekend day at 8:00 and 17:00</div>'), t);
  assert.deepEqual(saved(run)[0].timing.repeat, {
    rule: { type: 'monthly', every: 1, on: { the: { nth: 'second', what: 'weekend_day' } } },
  });
});
// **Each editor's fields are its own** (j2's nit on #1983): a picker finds
// its field by id, the first with it, so no id is both a task editor's and
// a job editor's -- were both ever drawn at once, each would open its own.
test("no field id is both the task editor's and a job editor's", () => {
  const ids = (run) => onScreen(run, '[data-field]').map((b) => b.dataset.field);
  const job = new Set();
  const run = editCard();
  editJob(run, 's4');
  for (const k of ['weekly', 'monthly', 'hourly', 'once']) {
    choose(run, 'job-kind', k);
    if (k === 'monthly') press(run, '[data-rep-mode]', (b) => b.dataset.repMode === 'the');
    if (k === 'hourly') press(run, '[data-job-between]');
    if (k !== 'once') press(run, '[data-job-end]', (b) => b.dataset.jobEnd === 'date');
    ids(run).forEach((i) => job.add(i));
  }
  const task = new Set();
  const page = loadCard([facts([mineAt('r1', { due: dueOn('2026-10-13') })], utcSeat)], { ...asYuki, now: WED });
  openPage(page, 'r1');
  const w = whenOn(page);
  w.open('repeats');
  choose(page, 'reptype', 'monthly');
  w.tap('[data-rep-mode]', 'repMode', 'the');
  w.tap('[data-rep-end]', 'repEnd', 'date');
  ids(page).forEach((i) => task.add(i));
  assert.ok(job.has('job-repnth') && task.has('repnth'), [...job].join() + ' / ' + [...task].join());
  assert.deepEqual([...task].filter((i) => job.has(i)), [], 'shared');
});
test("the wheels in a field's picker scroll as New task's do, and never the page", () => {
  const run = editCard();
  editJob(run, 's4');
  openF(run, 'job-time:0');
  let stopped = 0;
  inPicker(run, '[data-wcol]', (c) => c.dataset.wcol === 'm').onwheel({ deltaY: 100, deltaMode: 0, preventDefault: () => { stopped += 1; } });
  assert.equal(stopped, 1);
  setF(run);
  assert.ok(run.text().includes('at 8:05 and 17:00'), run.text());
});
test('a picker goes with its field: another tab closes it', () => {
  const run = editCard();
  editJob(run, 's4');
  openF(run, 'job-kind');
  go(run, 'agents');
  assert.equal(layer(run), '');
});

// ---- Flows and New agent (9, 10) ----

test("Flows' Provider and Sort open New task's list", () => {
  const run = goldenCard('#agent-j2-model', [EX.models]);
  assert.equal(fieldIn(run, 'flow-provider').attrs['aria-label'], 'Provider: openrouter');
  openF(run, 'flow-provider');
  assert.deepEqual(rows(run), [['cc', 'cc', false], ['openrouter', 'openrouter', true]]);
  pickRow(run, 'cc');
  assert.equal(fieldIn(run, 'flow-provider').value, 'cc');
  assert.ok(run.text().includes('<div class="val">cc</div>'), run.text());
  choose(run, 'flow-provider', 'openrouter');
  press(run, '[data-flow-next]', (b) => b.dataset.flowNext === 'model');
  openF(run, 'sort');
  const fastest = rows(run).find((r) => r[1] === 'Fastest');
  assert.ok(fastest, 'Fastest is offered: ' + layer(run));
  pickRow(run, fastest[0]);
  assert.ok(payloads(run.sent).some((p) => p.kind === 'agentconfig.ask_speeds'));
});
test("New agent's group, Provider and Model open New task's list, and Create sends what was picked", () => {
  const run = loadCard([facts([], yukisSeat), EX.facts], { ...asYuki, hash: '#new-agent' });
  run.text();
  sets(run, '[data-new]', 'Trip envoy');
  press(run, '[data-new-envoy]', (b) => b.dataset.newEnvoy === '1');
  run.arrive({ type: 'envoyGroups', groups: [{ conv: 'g1', name: 'Trip' }, { conv: 'g2', name: 'Hikes' }] });
  openF(run, 'new-group');
  assert.deepEqual(rows(run), [['', 'Not yet', true], ['g1', 'Trip', false], ['g2', 'Hikes', false]]);
  pickRow(run, 'g1');
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'runs');
  openF(run, 'new-provider');
  assert.deepEqual(rows(run).map((r) => r[0]), ['cc', 'openrouter']);
  pickRow(run, 'openrouter');
  run.arrive(EX.models);
  openF(run, 'new-model');
  assert.deepEqual(rows(run).map((r) => r[0]), ['', 'z-ai/glm-5.3-flash', 'deepseek/deepseek-v4.1-flash', 'some/no-effort']);
  assert.equal(rows(run)[0][1], "z-ai/glm-5.3-flash (openrouter's default)");
  pickRow(run, 'deepseek/deepseek-v4.1-flash');
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'create');
  press(run, '[data-new-create]');
  const p = payloads(run.sent).find((x) => x.kind === 'agentconfig.create');
  assert.equal(p.group, 'g1');
  assert.equal(p.provider, 'openrouter');
  assert.equal(p.model, 'deepseek/deepseek-v4.1-flash');
});
test('a choice the old list greyed out is greyed out, and picks nothing', () => {
  // An envoy never runs on Codex: its row is there, and off.
  const codex = { ...EX.facts, providers: [...EX.facts.providers, { name: 'codex', kind: 'codex', whose: 'install' }],
    agents: EX.facts.agents.map((a) => (a.agent === 'j2' ? { ...a, envoy: true } : a)) };
  const run = goldenCard('#agent-j2-model', [codex]);
  openF(run, 'flow-provider');
  assert.ok(/data-field-pick="codex" aria-pressed="false" disabled/.test(layer(run)), layer(run));
});
