// The tasks app's tests for the Board's "Report a problem" (#2078 PR 3;
// docs/designs/2026-11-29-report-a-bug.md, section 6): one plain item, in Setup's
// Help and at the end of the Ideas tab, that asks "What went wrong?" and drafts the
// words in the person's chat with their agent, as an idea is drafted. Nothing is
// filed from the Board, and nothing goes to the harness from it.
import test from 'node:test';
import assert from 'node:assert/strict';
import { press } from './harness.mjs';
import { ideasCard, ideaSettles, setupCard, shows, payloads } from './harness.mjs';

const plain = (t) => t.replace(/&#39;/g, "'").replace(/&quot;/g, '"').replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&amp;/g, '&');
const reportCard = () => setupCard('#setup-report');
const typeInto = (run, value) => {
  run.text();
  const box = run.el('list').querySelectorAll('[data-report-text]')[0];
  box.value = value;
  box.oninput();
  return run.text();
};
const draftButton = (run) => run.el('list').querySelectorAll('[data-report-draft]')[0];

test("Setup's Help has Report a problem, and it opens the page", () => {
  const run = setupCard('#setup');
  const t = plain(run.text());
  assert.ok(t.includes('class="sect">Help<') || t.includes('>Help<'), t);
  assert.ok(t.includes('Report a problem') && t.includes('Something went wrong with vilago? Tell your agent.'), t);
  press(run, '[data-report-open]', () => true);
  assert.equal(run.location.hash, '#setup-report');
  assert.ok(plain(run.text()).includes('What went wrong?'), run.text());
});

test('the Ideas tab ends with Report a problem, and its page goes back to Ideas', () => {
  const run = ideasCard();
  const t = plain(run.text());
  assert.ok(t.indexOf('Try an idea') < t.indexOf('Something wrong?') && t.indexOf('Something wrong?') < t.indexOf('Report a problem'), t);
  press(run, '[data-report-open]', () => true);
  assert.equal(run.location.hash, '#setup-report');
  const page = run.text();
  assert.ok(/data-go="ideas">‹ Ideas</.test(plain(page)), page);
  // From Setup, Back goes to Setup.
  const fromSetup = setupCard('#setup');
  press(fromSetup, '[data-report-open]', () => true);
  assert.ok(/data-go="setup">‹ Setup</.test(plain(fromSetup.text())), fromSetup.text());
});

test('the page asks What went wrong? in a box, and Draft it stays off until something is written', () => {
  const run = reportCard();
  let t = plain(run.text());
  assert.ok(t.includes('What went wrong?') && t.includes('data-report-text="1"'), t);
  assert.ok(t.includes("Pick your agent's chat, then send it."), t);
  assert.ok(/data-report-draft="1"[^>]*disabled/.test(t) || /disabled[^>]*data-report-draft="1"/.test(t), 'off with nothing written: ' + t);
  t = plain(typeInto(run, '   \n  '));
  assert.ok(/data-report-draft="1"[^>]*disabled/.test(t) || /disabled[^>]*data-report-draft="1"/.test(t), 'off with only spaces: ' + t);
  t = plain(typeInto(run, 'The card never came'));
  assert.ok(!/data-report-draft="1"[^>]*disabled/.test(t) && !/disabled[^>]*data-report-draft="1"/.test(t), 'on: ' + t);
});

test('Draft it hands "Report a problem: <what they wrote>" to the chat picker, once, and says to pick the chat', async () => {
  const run = reportCard();
  const drafts = [];
  run.sandbox.webxdc.sendToChat = (m) => { drafts.push(m); return Promise.resolve(); };
  typeInto(run, '  The card never came after I asked for it.\nIt was a mail card.  ');
  const before = run.sent.length;
  draftButton(run).onclick();
  assert.deepEqual(JSON.parse(JSON.stringify(drafts)), [{ text: 'Report a problem: The card never came after I asked for it.\nIt was a mail card.' }],
    'the words, trimmed, after the head, and nothing else');
  assert.equal(run.sent.length, before, 'nothing goes to the harness');
  let t = plain(run.text());
  assert.ok(t.includes("In Delta Chat, pick your agent's chat, then send it."), t);
  // MEASURED on Yuki's devices (#967): the host's promise resolves before the person picks, so nothing says "sent".
  await ideaSettles();
  t = plain(run.text());
  assert.ok(!/\bsent\b/i.test(t.replace(/send it/g, '').replace(/Nothing is sent from here/g, '').replace(/then send it/g, '')), t);
  assert.ok(!t.includes('data-idea-copy'), 'no Copy when the draft was handed over: ' + t);
});

test('with no sendToChat the draft is shown with Copy, which copies exactly it', async () => {
  const run = reportCard();
  typeInto(run, 'A refused tool, for no reason');
  draftButton(run).onclick();
  const t = plain(run.text());
  const box = run.el('list').querySelectorAll('[data-idea-text]')[0];
  assert.ok(t.includes('data-idea-text="report"') && box.value === 'Report a problem: A refused tool, for no reason', t);
  assert.ok(!t.includes('pick your agent'), 'no draft to pick a chat for: ' + t);
  let copied = null;
  run.sandbox.navigator = { clipboard: { writeText: async (x) => { copied = x; } } };
  run.el('list').querySelectorAll('[data-idea-copy]')[0].onclick();
  await ideaSettles();
  assert.equal(copied, 'Report a problem: A refused tool, for no reason');
  assert.ok(run.text().includes('>Copied</button>'), run.text());
});

test('a sendToChat that fails, or throws, falls back to Copy', async () => {
  for (const fail of [() => Promise.reject(new Error('no')), () => { throw new Error('no'); }]) {
    const run = reportCard();
    run.sandbox.webxdc.sendToChat = fail;
    typeInto(run, 'Something wrong');
    draftButton(run).onclick();
    await ideaSettles();
    const t = plain(run.text());
    assert.ok(t.includes('data-idea-copy="report"'), t);
    assert.ok(!t.includes('In Delta Chat, pick your agent'), t);
  }
});

test('nothing is filed from the Board: the whole flow sends the harness no update at all', async () => {
  const run = setupCard('#setup');
  const drafts = [];
  run.sandbox.webxdc.sendToChat = (m) => { drafts.push(m.text); return Promise.resolve(); };
  run.text();
  const before = run.sent.length;
  press(run, '[data-report-open]', () => true);
  typeInto(run, 'It broke');
  draftButton(run).onclick();
  draftButton(run).onclick();
  await ideaSettles();
  assert.equal(drafts.length, 2, 'each tap drafts again');
  assert.equal(run.sent.length, before, 'no update to the harness, of any kind');
  assert.equal(payloads(run.sent).filter((p) => /report|bug|issue/i.test(String(p.kind || p.type))).length, 0);
});

test('editing the words after a draft takes the draft back, so a stale one cannot be copied', async () => {
  const run = reportCard();
  run.sandbox.webxdc.sendToChat = () => Promise.resolve();
  typeInto(run, 'First');
  draftButton(run).onclick();
  assert.ok(plain(run.text()).includes('pick your agent'), 'drafted');
  const t = plain(typeInto(run, 'First, and more'));
  assert.ok(!t.includes('pick your agent'), 'the note is gone: ' + t);
});

test('what is typed is only ever text, and the draft carries it as it is', () => {
  const evil = '<img src=x onerror=alert(1)> & <script>1</script>';
  const run = reportCard();
  const drafts = [];
  run.sandbox.webxdc.sendToChat = (m) => { drafts.push(m.text); return Promise.resolve(); };
  typeInto(run, evil);
  assert.ok(!run.text().includes('<img') && !run.text().includes('<script>1'), run.text());
  draftButton(run).onclick();
  assert.deepEqual(drafts, ['Report a problem: ' + evil]);
  const plainRun = reportCard();
  typeInto(plainRun, evil);
  draftButton(plainRun).onclick();
  const raw = plainRun.text();
  assert.ok(!raw.includes('<img') && !raw.includes('<script>1'), raw);
});

test('the words the skill reads: the head is "Report a problem: " and the page says nothing is filed from here', () => {
  const t = plain(reportCard().text());
  assert.ok(shows(t, 'Nothing is sent from here: your agent writes the report, and shows you every word of it before anything is filed.'), t);
  assert.ok(!/github|issue/i.test(t.replace(/Something went wrong with vilago\?/g, '')), 'the Board names no repo and files no issue: ' + t);
});
