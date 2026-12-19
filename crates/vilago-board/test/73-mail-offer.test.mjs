// Mail reply card, step 3 (#2019; docs/mocks/2026-11-25-mail-reply-card, screens
// 5 and 6a to 6c): Setup's one question when mail is connected, and the quiet job
// it makes on the Jobs tab, with "Turn it off". Made-up names throughout.
import test from 'node:test';
import assert from 'node:assert/strict';
import { unescape, loadCard, payloads, facts, asYuki, EX, ZONED, FRI_8PM } from './harness.mjs';
import { press, bundleUpdate, setupCard, requests, submitKey, typeGmail, GMAIL_PW } from './harness.mjs';

const sentOf = (run, kind) => payloads(run.sent).filter((p) => p.kind === kind);
const all = (run, sel) => { run.text(); return run.el('list').querySelectorAll(sel); };
const one = (run, sel, pick = () => true) => all(run, sel).find(pick);
const tap = (run, sel, pick) => { const b = one(run, sel, pick); assert.ok(b, 'nothing matches ' + sel + ' in ' + run.text()); b.onclick(); return run.text(); };

// ---- Screen 5: Setup's question

// A Gmail setup, walked to the end: Setup says it is set up.
const setUp = () => {
  const run = setupCard('#setup-gmail');
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'limit');
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make');
  press(run, '[data-setup-keys]');
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste');
  const asked = requests(run)[0];
  const { update } = bundleUpdate(asked.nonce, 'gmail');
  run.arrive(update);
  typeGmail(run, ' yuki@gmail.com ', GMAIL_PW);
  submitKey(run);
  run.arrive({ v: 1, kind: 'handoff.result', handoff: update.handoff, opened: true, provider: { ok: true } });
  return run;
};

test('when Gmail is set up, one question is asked, in the mock\'s words, and nothing is on yet', () => {
  const run = setUp();
  const t = unescape(run.text());
  for (const s of [
    'Gmail &amp; Gcal is set up'.replace('&amp;', '&'),
    '<p class="q">Want an agent to look for mail that asks you something and draft replies?</p>',
    'It looks at new mail every 15 minutes, 8am to 8pm, every day. Nothing is sent without your tap.',
    ' does it, in this chat.',
    '<button class="big" data-mail-drafts="yes">Yes</button><button class="quiet" data-mail-drafts="no">Not now</button>',
  ]) assert.ok(t.includes(s), s + '\n' + t);
  assert.equal(sentOf(run, 'mail.drafts').length, 0, 'nothing is asked for until they say yes');
  assert.ok(!t.includes('data-setup-done'), 'the question comes before Done: ' + t);
});

test('Yes asks the harness for the job once, waits, and says what it is on', () => {
  const run = setUp();
  tap(run, '[data-mail-drafts]', (b) => b.dataset.mailDrafts === 'yes');
  const [p] = sentOf(run, 'mail.drafts');
  assert.deepEqual([p.v, p.on, typeof p.request], [1, true, 'string']);
  assert.ok(unescape(run.text()).includes('Turning it on'), run.text());
  // A second tap sends nothing more.
  assert.equal(sentOf(run, 'mail.drafts').length, 1);
  run.arrive({ v: 1, kind: 'mail.drafts.result', request: p.request, ok: true,
    said: 'Unu - j1 looks at new mail every 15 minutes, 8am to 8pm, every day, and drafts a reply to any that asks you something. Nothing is sent without your tap.' });
  const t = unescape(run.text());
  assert.ok(t.includes('Unu - j1 looks at new mail every 15 minutes, 8am to 8pm, every day'), t);
  assert.ok(t.includes('data-setup-done'), 'Done after: ' + t);
  assert.ok(!t.includes('data-mail-drafts'), t);
});

test('Not now asks for nothing and goes on to Done', () => {
  const run = setUp();
  const t = unescape(tap(run, '[data-mail-drafts]', (b) => b.dataset.mailDrafts === 'no'));
  assert.equal(sentOf(run, 'mail.drafts').length, 0, 'nothing was asked for');
  assert.ok(t.includes('data-setup-done') && !t.includes('data-mail-drafts'), t);
  assert.ok(!t.includes('looks at new mail'), t);
});

test('a refusal is said, and nothing is claimed to be on', () => {
  const run = setUp();
  tap(run, '[data-mail-drafts]', (b) => b.dataset.mailDrafts === 'yes');
  const [p] = sentOf(run, 'mail.drafts');
  run.arrive({ v: 1, kind: 'mail.drafts.result', request: p.request, ok: false, said: "Your mail isn't set up yet, so there is nothing to look at." });
  const t = unescape(run.text());
  assert.ok(t.includes("Your mail isn't set up yet, so there is nothing to look at."), t);
  assert.ok(!t.includes('looks at new mail every'), t);
});

// ---- Screens 6a to 6c: the Jobs tab

const job = (over) => ({ agent: 'j1', group: null, here: true, chat: 'Unu - j1', calls: false, ...over });
const MAIL = job({
  id: 'm1', title: 'Draft replies to mail', quiet: true, mail: true, replies: true, says: "there's a mail to answer", next: null,
  prompt: "When new mail asks Yuki something, read it and draft a reply for Yuki to send. Say nothing unless there's a mail to answer.",
  when: 'when new mail comes, 8:00 to 20:00', timing: null,
});
const PLANTS = job({ id: 'p1', title: 'Water the plants', prompt: 'Remind me to water the plants.', when: 'every Friday at 17:00',
  next: Date.UTC(2026, 10, 6, 1) / 1000, timing: null });
const card = (jobs) => loadCard([facts([], ZONED), { ...EX.facts_seat, jobs }],
  { ...asYuki, hash: '#jobs', echo: false, now: FRI_8PM, deviceZone: 'Asia/Kolkata' });

test("the quiet job is a row, with when it wakes and 'quiet'", () => {
  const run = card([MAIL, PLANTS]);
  const t = unescape(run.text());
  assert.ok(t.includes('Draft replies to mail'), t);
  assert.ok(/<div class="sub">[^<]*when new mail comes, 8:00 to 20:00 · quiet<\/div>/.test(t), t);
  assert.ok(t.includes('✉️'), 'its own mark: ' + t);
  // Another job's row is as it was.
  assert.ok(!/Water the plants<\/div><div class="sub">[^<]*quiet/.test(t), t);
});

test("its sheet says what it does, who runs it, when it wakes, when it says something, and where it posts", () => {
  const run = card([MAIL, PLANTS]);
  tap(run, '[data-sched]', (b) => b.dataset.sched === 'm1');
  const t = unescape(run.text());
  for (const s of [
    ' Quiet job</div><h2>Draft replies to mail</h2>',
    "<div class=\"asked\">When new mail asks Yuki something, read it and draft a reply for Yuki to send. Say nothing unless there's a mail to answer.</div>",
    '<dt>Runs</dt>', '<dt>Wakes</dt><dd>when new mail comes, 8:00 to 20:00, every day</dd>',
    "<dt>Says</dt><dd>only when there's a mail to answer</dd>", '<dt>Posts to</dt><dd>your chat with ',
    '<button class="big" data-sched-edit="m1">Edit</button>', '<button class="quiet" data-sched-ask="1">Turn it off</button>',
  ]) assert.ok(t.includes(s), s + '\n' + t);
  assert.ok(!t.includes('Delete this job'), t);
  assert.ok(!t.includes('<dt>Next</dt>'), 'a job with no clock has no next run: ' + t);
});

test('Turn it off asks once, and Keep it keeps it', () => {
  const run = card([MAIL]);
  tap(run, '[data-sched]', (b) => b.dataset.sched === 'm1');
  let t = unescape(tap(run, '[data-sched-ask]'));
  assert.ok(t.includes('Turn off “Draft replies to mail”? '), t);
  assert.ok(t.includes(' stops looking at your mail for replies. A run already going finishes.'), t);
  assert.ok(t.includes('<button class="big danger" data-sched-delete="m1">Turn it off</button><button class="quiet" data-sched-keep="1">Keep it</button>'), t);
  t = unescape(tap(run, '[data-sched-keep]'));
  assert.ok(t.includes('data-sched-ask') && !t.includes('data-sched-delete'), t);
  assert.equal(sentOf(run, 'schedule.delete').length, 0, 'nothing was sent');
});

test('Turn it off sends the job\'s delete, once, and waits', () => {
  const run = card([MAIL]);
  tap(run, '[data-sched]', (b) => b.dataset.sched === 'm1');
  tap(run, '[data-sched-ask]');
  const t = unescape(tap(run, '[data-sched-delete]'));
  assert.ok(t.includes('Turning it off'), t);
  assert.deepEqual(sentOf(run, 'schedule.delete').map((p) => p.id), ['m1']);
});

test('a job that is not the mail job still says Delete this job and Delete', () => {
  const run = card([MAIL, PLANTS]);
  tap(run, '[data-sched]', (b) => b.dataset.sched === 'p1');
  let t = unescape(run.text());
  assert.ok(t.includes('Delete this job') && !t.includes('Turn it off'), t);
  t = unescape(tap(run, '[data-sched-ask]'));
  assert.ok(t.includes('>Delete</button>') && t.includes("It won't run again."), t);
});
