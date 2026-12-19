// Watching, a section of Scheduled Jobs (#1987, step 6; #2158 moved it from a tab): docs/designs/2026-11-24-the-observer.md §1,
// §6, §7): `52-watching.js` -- each of the person's watches from the seat's
// facts, the day and the list of what was skipped as the harness answers them,
// and pause, resume, stop, Edit and a deleted correction sent to it. Made-up
// groups and words throughout.
import test from 'node:test';
import assert from 'node:assert/strict';
import { EX, go, unescape, payloads, loadCard, facts, asYuki, yukisSeat, ZONED, FRI_8PM } from './harness.mjs';

const H = '<img src=x onerror=alert(1)>" data-evil="1';
const all = (run, sel) => { run.text(); return run.el('list').querySelectorAll(sel); };
const one = (run, sel, pick = () => true) => all(run, sel).find(pick);
const tap = (run, sel, pick) => { const b = one(run, sel, pick); assert.ok(b, 'nothing matches ' + sel + ' in ' + run.text()); b.onclick(); return run.text(); };
const sent = (run, kind) => payloads(run.sent).filter((p) => p.kind === kind);
const act = (kind, id) => (b) => 'watch.' + b.dataset.watchAct === kind && b.dataset.watchId === id;

const watch = (over = {}) => ({ id: 'w3', group: 'Family', agent: 'j1', agent_name: 'Unu - j1', state: 'on', why: null,
  instruction: 'tell me when they settle on a date', directly: true,
  corrections: [{ id: 41, kind: 'too_much', rule: 'skip who is bringing what', example: 'I can bring the salad' }], used: 1, kept: 1, ...over });
const card = (watching = [watch()], opts = {}) => loadCard([facts([], yukisSeat), { ...EX.facts_seat, watching, jobs: [] }],
  { ...asYuki, hash: '#jobs', echo: false, now: FRI_8PM, ...opts });
const DAY = { id: 'w3', day: '2026-11-27', read: 212, told: 2, close: 1, skipped: 209, tags: [['chit-chat', 112], ['logistics', 40]],
  unread: ['paused: 4 messages not read'], cant: ['2 pictures not looked at', "edits aren't read yet"],
  close_calls: [{ at: 1, when: '2:14 pm', who: 'Ana', tag: 'flagged', quote: 'are you free for lunch?', reason: 'asks you something' }],
  note: 'They are choosing a day for dinner.' };
const dayOf = (run, days = [DAY]) => {
  run.text();
  const [ask] = sent(run, 'watch.day');
  run.arrive({ v: 1, kind: 'watch.day.result', request: ask.request, ok: true, days });
  return run.text();
};

test('with no watches there is no section: no heading, no words, and the day is not asked for', () => {
  const run = card([]);
  const t = unescape(run.text());
  assert.ok(!t.includes('Watching') && !t.includes('No groups watched') && !t.includes('data-watching-section'), t);
  assert.ok(!run.el('foot').textContent.includes('Your watches'), run.el('foot').textContent);
  assert.equal(sent(run, 'watch.day').length, 0);
  assert.ok(!run.el('tabs').innerHTML.includes('and Watching'));
  // A job list is as it was.
  assert.ok(t.includes('No scheduled jobs.'), t);
});

test('with a watch, Scheduled Jobs shows its jobs first and the Watching section under them, and the bar says so', () => {
  const run = card([watch()]);
  const t = unescape(run.text());
  assert.ok(t.includes('data-watching-section') && t.includes('>Watching <span class="c">1</span>'), t);
  assert.ok(!run.el('foot').textContent.includes('Your watches'), 'the heading says it, not the foot: ' + run.el('foot').textContent);
  assert.ok(run.el('tabs').innerHTML.includes('aria-label="Scheduled Jobs and Watching"'), run.el('tabs').innerHTML);
  assert.equal(run.el('tabs').querySelectorAll('[data-tab]').length, 5);
});

test('the section sits after the job list', () => {
  const run = loadCard([facts([], yukisSeat), { ...EX.facts_seat, watching: [watch()],
    jobs: [{ id: 'p1', title: 'Water the plants', prompt: 'Remind me to water the plants.', when: 'every Friday at 17:00', agent: 'j1', group: null, here: true,
      chat: 'Unu - j1', calls: false, next: 1, timing: null }] }],
    { ...asYuki, hash: '#jobs', echo: false, now: FRI_8PM });
  const t = unescape(run.text());
  assert.ok(t.includes('Water the plants') && t.indexOf('Water the plants') < t.indexOf('data-watching-section'), t);
});

test("each watch is listed with its group, agent, state, words and corrections; the day is asked for once", () => {
  const run = card([watch(), watch({ id: 'w4', group: 'Club', state: 'paused', why: 'you paused it', corrections: [], used: 0, kept: 0 }),
    watch({ id: 'w5', group: 'Old', state: 'stopped', why: 'you stopped it' })]);
  const t = unescape(run.text());
  for (const s of ['Family', 'Unu - j1 · Watching', 'tell me when they settle on a date', 'skip who is bringing what', '"I can bring the salad"',
    '1 used, 1 kept', 'Club', 'Paused: you paused it', 'Stopped: you stopped it', 'Counting today']) assert.ok(t.includes(s), s + '\n' + t);
  assert.equal(sent(run, 'watch.day').length, 1, 'the day is asked for once');
  // Another redraw is not another ask (#2158).
  run.arrive({ ...EX.facts_seat, watching: [watch(), watch({ id: 'w4', group: 'Club', state: 'paused', why: 'you paused it', corrections: [], used: 0, kept: 0 }),
    watch({ id: 'w5', group: 'Old', state: 'stopped', why: 'you stopped it' })] });
  run.text();
  assert.equal(sent(run, 'watch.day').length, 1, 'a redraw does not ask again');
  assert.match(sent(run, 'watch.day')[0].request, /^[0-9a-f]{16}$/);
  assert.equal(sent(run, 'watch.skipped').length, 0, 'the list waits for a tap');
  // A stopped watch has no switches and no day.
  assert.ok(!one(run, '[data-watch-act]', act('watch.pause', 'w5')) && !one(run, '[data-watch-act]', act('watch.undo', 'w5')));
});

test('the day shows the counts, tags, what was not read, close calls and the note, as the harness sent them', () => {
  const run = card();
  const t = unescape(dayOf(run));
  for (const s of ['Read 212: told 2, close calls 1, skipped 209.', 'Skipped, by tag: chit-chat 112, logistics 40.', 'Not read: paused: 4 messages not read.',
    "Couldn't see: 2 pictures not looked at; edits aren't read yet.", '2:14 pm · Ana · flagged', 'are you free for lunch?',
    'What I think is going on there: They are choosing a day for dinner.']) assert.ok(t.includes(s), s + '\n' + t);
  // Another request's answer is not this one's.
  const other = card();
  other.arrive({ v: 1, kind: 'watch.day.result', request: 'ffffffffffffffff', ok: true, days: [DAY] });
  assert.ok(unescape(other.text()).includes('Counting today'));
});

test('Pause and Resume send once, and what the harness says is shown', () => {
  const run = card();
  tap(run, '[data-watch-act]', act('watch.pause', 'w3'));
  tap(run, '[data-watch-act]', act('watch.pause', 'w3'));
  const [p] = sent(run, 'watch.pause');
  assert.deepEqual([p.v, p.id, sent(run, 'watch.pause').length], [1, 'w3', 1], 'a second tap sends nothing more');
  assert.match(p.request, /^[0-9a-f]{16}$/);
  run.arrive({ v: 1, kind: 'watch.result', request: p.request, id: 'w3', ok: true, said: "Paused. Nothing is read in Family while it's paused." });
  assert.ok(unescape(run.text()).includes("Paused. Nothing is read in Family while it's paused."));
  // The facts that follow say it's paused: Resume is offered, not Pause.
  run.arrive({ ...EX.facts_seat, watching: [watch({ state: 'paused', why: 'you paused it' })] });
  const t = unescape(run.text());
  assert.ok(t.includes('Paused: you paused it') && one(run, '[data-watch-act]', act('watch.resume', 'w3')) && !one(run, '[data-watch-act]', act('watch.pause', 'w3')), t);
  tap(run, '[data-watch-act]', act('watch.resume', 'w3'));
  assert.equal(sent(run, 'watch.resume').length, 1);
});

test('a refusal is said, and the switch can be tried again', () => {
  const run = card();
  tap(run, '[data-watch-act]', act('watch.pause', 'w3'));
  const [p] = sent(run, 'watch.pause');
  run.arrive({ v: 1, kind: 'watch.result', request: p.request, id: 'w3', ok: false, said: 'That watch is not yours.' });
  const t = unescape(run.text());
  assert.ok(t.includes('<p class="perr">That watch is not yours.</p>'), t);
  tap(run, '[data-watch-act]', act('watch.pause', 'w3'));
  assert.equal(sent(run, 'watch.pause').length, 2);
});

test('Stop asks first; Keep it sends nothing and Stop it sends the stop', () => {
  const run = card();
  tap(run, '[data-watch-ask]');
  assert.ok(unescape(run.text()).includes('Stop watching Family?'));
  tap(run, '[data-watch-keep]');
  assert.equal(sent(run, 'watch.stop').length, 0);
  assert.ok(!unescape(run.text()).includes('Stop watching Family?'));
  tap(run, '[data-watch-ask]');
  tap(run, '[data-watch-act]', act('watch.stop', 'w3'));
  const [p] = sent(run, 'watch.stop');
  assert.deepEqual([p.id, sent(run, 'watch.stop').length], ['w3', 1]);
});

test("Edit opens the instruction in a box; Save sends it, Cancel sends nothing", () => {
  const run = card();
  tap(run, '[data-watch-edit]');
  const box = one(run, '[data-watch-text]');
  assert.equal(box.value, 'tell me when they settle on a date');
  assert.ok(unescape(run.text()).includes('maxlength="1000"'), 'the box takes at most what the harness keeps');
  tap(run, '[data-watch-cancel]');
  assert.equal(sent(run, 'watch.change').length, 0);
  assert.ok(!one(run, '[data-watch-text]'), 'the box is closed');
  tap(run, '[data-watch-edit]');
  const b = one(run, '[data-watch-text]');
  b.value = 'tell me only about the fees';
  b.oninput();
  tap(run, '[data-watch-save]');
  const [p] = sent(run, 'watch.change');
  assert.deepEqual([p.id, p.instruction, p.v], ['w3', 'tell me only about the fees', 1]);
  run.arrive({ v: 1, kind: 'watch.result', request: p.request, id: 'w3', ok: true, said: 'Saved. For Family I now tell you: tell me only about the fees' });
  assert.ok(!one(run, '[data-watch-text]'), 'the box closes once it is saved');
  assert.ok(unescape(run.text()).includes('Saved. For Family'));
});

test('a correction is deleted by its number', () => {
  const run = card();
  tap(run, '[data-watch-act]', act('watch.undo', 'w3'));
  const [p] = sent(run, 'watch.undo');
  assert.deepEqual([p.id, p.correction, p.v], ['w3', 41, 1]);
});

test('everything skipped is asked for on a tap, newest first with its tag, and the next page by how many are shown', () => {
  const run = card();
  dayOf(run);
  assert.equal(sent(run, 'watch.skipped').length, 0);
  tap(run, '[data-watch-list]');
  const [ask] = sent(run, 'watch.skipped');
  assert.deepEqual([ask.id, ask.from, ask.v], ['w3', 0, 1]);
  run.arrive({ v: 1, kind: 'watch.skipped.result', request: ask.request, id: 'w3', ok: true, from: 0, more: 1, total: 3, older: 7,
    items: [{ at: 3, when: 'Fri 27 Nov, 2:10 pm', who: 'Ben', tag: 'banter', quote: 'lol', reason: 'x' },
      { at: 2, when: 'Fri 27 Nov, 2:09 pm', who: 'Ana', tag: 'chit-chat', quote: '', reason: '' }] });
  let t = unescape(run.text());
  assert.ok(t.includes('Fri 27 Nov, 2:10 pm · Ben · banter') && t.indexOf('2:10 pm') < t.indexOf('2:09 pm'), t);
  assert.ok(t.includes('(the words are no longer kept)') && t.includes('Older (1 more)') && t.includes('7 older, counted and no longer kept.'), t);
  tap(run, '[data-watch-more]');
  const next = sent(run, 'watch.skipped')[1];
  assert.deepEqual([next.id, next.from], ['w3', 2]);
  run.arrive({ v: 1, kind: 'watch.skipped.result', request: next.request, id: 'w3', ok: true, from: 2, more: 0, total: 3, older: 7,
    items: [{ at: 1, when: 'Fri 27 Nov, 2:08 pm', who: 'Cy', tag: 'banter', quote: 'ok', reason: '' }] });
  t = unescape(run.text());
  assert.ok(t.includes('2:10 pm') && t.includes('2:08 pm') && !t.includes('Older ('), t);
  // A second tap hides it again.
  tap(run, '[data-watch-list]');
  assert.ok(!unescape(run.text()).includes('Skipped, newest first'));
});

test('what a group, its words, a quote and the harness say is text, and facts that are not strings still draw', () => {
  const evil = watch({ group: H, instruction: H, agent_name: H, why: H, state: 'paused',
    corrections: [{ id: 1, kind: 'missed', rule: H, example: H }] });
  const run = card([evil]);
  const shots = [run.text(), dayOf(run, [{ ...DAY, id: 'w3', close_calls: [{ when: H, who: H, tag: H, quote: H }], note: H, unread: [H], cant: [H], tags: [[H, 1]] }])];
  tap(run, '[data-watch-list]');
  const [ask] = sent(run, 'watch.skipped');
  run.arrive({ v: 1, kind: 'watch.skipped.result', request: ask.request, id: 'w3', ok: true, from: 0, more: 0, total: 1, older: 0,
    items: [{ when: H, who: H, tag: H, quote: H, reason: H }] });
  shots.push(run.text(), tap(run, '[data-watch-edit]'));
  run.arrive({ v: 1, kind: 'watch.result', request: 'x', id: 'w3', ok: false, said: H });
  for (const t of shots) {
    assert.ok(t.includes('&lt;img src=x onerror=alert(1)&gt;'), t);
    assert.ok(!t.includes('<img src=x') && !t.includes(' data-evil="1"'), t);
  }
  assert.equal(one(run, '[data-watch-text]').value, H, "the instruction is its field's text");
  const odd = card([{ id: 'w9', group: 42, agent_name: 43, instruction: 44, state: 'on', corrections: 'no' }]);
  assert.ok(unescape(odd.text()).includes('<div class="ti">42</div>'));
});

test("a stopped watch alone is shown without asking for a day, and an old #watching link lands on Scheduled Jobs, at the section", () => {
  const run = card([watch({ state: 'stopped', why: 'you stopped it' })]);
  const t = unescape(run.text());
  assert.ok(t.includes('Stopped: you stopped it') && t.includes('data-watching-section'), t);
  assert.equal(sent(run, 'watch.day').length, 0, 'only a live watch has a day to count');
  const old = card([watch()], { hash: '#watching' });
  const o = unescape(old.text());
  assert.ok(o.includes('data-watching-section'), o);
  assert.equal(old.el('sub').textContent, 'Scheduled Jobs');
  assert.equal(old.el('tabs').querySelectorAll('[data-tab]').find((b) => b.className === 'on').dataset.tab, 'jobs');
  assert.equal(sent(old, 'watch.day').length, 1);
});

test('the day is asked again on a new visit to Scheduled Jobs, not on each redraw', () => {
  const run = card();
  run.text();
  assert.equal(sent(run, 'watch.day').length, 1);
  go(run, 'agents');
  go(run, 'jobs');
  assert.equal(sent(run, 'watch.day').length, 2, 'a new visit asks again');
});

test('a card that is nobody\'s seat has no bar and draws no watch', () => {
  const group = loadCard([facts([], {}), { ...EX.facts_seat, watching: [watch()] }], { ...asYuki, hash: '#watching', echo: false });
  const t = unescape(group.text());
  assert.ok(!t.includes('Family') && !t.includes('tell me when they settle'), 'a group card draws no watch: ' + t);
  assert.equal(sent(group, 'watch.day').length, 0, 'and asks for none');
});
