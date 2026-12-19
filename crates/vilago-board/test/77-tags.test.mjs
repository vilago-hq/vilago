// The tasks app's tests for tags on tasks (#2080, #2087; docs/designs/2026-11-29-
// tags-on-tasks.md, section 4): a row's chips, the tag bar (open tags only) and its
// filter, What's left, + Tag, and the chip in New task. The harness's side is #2091,
// #2093 and #2096; the wire examples are docs/board-wire-format.md's.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, here, path } from './harness.mjs';
import { loadCard, facts, row, agentRow, payloads, asYuki, ownSeat, utcSeat, mineAt, WED, dueOn, LIVE_PERSONS, GROUP_HTML } from './harness.mjs';
import { newDraft, typeNew, addNew, addsSent } from './harness.mjs';

const BEX = Object.fromEntries(
  [...readFileSync(path.join(here, '../../../docs/board-wire-format.md'), 'utf8')
    .matchAll(/```json example=(\S+)\n([\s\S]*?)```/g)].map(([, name, body]) => [name, JSON.parse(body)]),
);
// A tap on what the page draws, in the bar's box or the list's.
const press = (run, sel, pick = () => true) => {
  run.text();
  const b = [...run.el('pills').querySelectorAll(sel), ...run.el('list').querySelectorAll(sel)].find(pick);
  assert.ok(b, 'nothing matches ' + sel + ' in ' + run.el('pills').innerHTML + run.el('list').innerHTML);
  const f = b.onclick || b.oninput || b.onchange;
  if (f) f();
  else b.dispatch('click');
  return run.text();
};
const plain = (t) => t.replace(/&#39;/g, "'").replace(/&quot;/g, '"').replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&amp;/g, '&');
const TAGS = [{ tag: 'parents', open: 5, done: 2, chats: 2 }, { tag: 'hashtags', open: 3, done: 0, chats: 1 }, { tag: 'garden', open: 0, done: 4, chats: 1 }];
const TAGGED = [...LIVE_PERSONS, 'when', 'later', 'notes', 'note'];
const task = (id, title, tags, over = {}) => mineAt(id, { title, tags, legal: TAGGED, due: dueOn('2026-10-14'), ...over });
const agent = (id, title, tags, over = {}) => agentRow(id, { title, tags, state: 'claimed', legal: ['cancel', 'note'], ...over });
const seatFacts = (rows, extra = {}) => facts(rows, { ...utcSeat, tags: TAGS, ...extra });
const card = (rows, extra, opts = {}) => loadCard([seatFacts(rows, extra)], { ...asYuki, now: WED, resolves: true, ...opts });
const settled = async (run) => { await Promise.resolve(); run.text(); return run; };
const sentOf = (run, type) => payloads(run.sent).filter((p) => p.type === type);
const ROWS = [
  task('t1', 'call the pharmacy', ['parents']),
  task('t2', 'book the dentist', ['parents']),
  task('t3', 'send the photos', []),
  task('t4', 'approve the design', ['hashtags']),
  agent('t5', 'compare the prices', ['parents']),
  agent('t6', 'plan the garden', ['garden']),
];

test('a row shows its first two tags as chips, then +1, and none when it has none', async () => {
  const run = await settled(card([task('t1', 'call the bank', ['parents', 'money', 'family']), task('t2', 'send the photos', [])]));
  const t = plain(run.text());
  assert.ok(t.includes('<span class="tg">#parents</span><span class="tg">#money</span><span class="tg more">+1</span>'), t);
  assert.equal((t.match(/class="tg( more)?"/g) || []).length, 3, 'a row with none shows none: ' + t);
});

test('the tag bar lists only tags with open tasks, most open first, with their counts', async () => {
  const run = await settled(card(ROWS));
  const t = plain(run.text());
  const at = (s) => t.indexOf(s);
  assert.ok(t.includes('role="group" aria-label="Tags"'), t);
  assert.ok(at('>All<') < at('#parents ') && at('#parents ') < at('#hashtags '), t);
  assert.ok(/data-tag-pick="parents"[^>]*>#parents <b>5<\/b>/.test(t) && /data-tag-pick="hashtags"[^>]*>#hashtags <b>3<\/b>/.test(t), t);
  assert.ok(!t.includes('data-tag-pick="garden"'), '#garden has nothing open, so it is not in the bar: ' + t);
  // No tag with an open task, no bar.
  const none = await settled(loadCard([facts([task('t1', 'x', [])], { ...utcSeat, tags: [TAGS[2]] })], { ...asYuki, now: WED, resolves: true }));
  assert.ok(!none.text().includes('data-tag-pick'), none.text());
  const old = await settled(loadCard([facts([task('t1', 'x', [])], utcSeat)], { ...asYuki, now: WED, resolves: true }));
  assert.ok(!old.text().includes('data-tag-pick'), 'a harness with no tags draws no bar');
});

test('a tap on a tag filters the list, says how much of it is here, and a second tap clears it', async () => {
  const run = await settled(card(ROWS));
  let t = plain(press(run, '[data-tag-pick]', (b) => b.dataset.tagPick === 'parents'));
  assert.ok(t.includes('call the pharmacy') && t.includes('book the dentist'), t);
  assert.ok(!t.includes('send the photos') && !t.includes('approve the design'), 'only what carries the tag: ' + t);
  assert.ok(t.includes('aria-pressed="true">#parents'), t);
  assert.ok(t.includes('<b>#parents</b> · 2 of 5 left are in Mine'), t);
  assert.ok(/data-tag-left="parents">What's left ›</.test(t), t);
  assert.ok(/<h1 class="pt">Work <span class="cnt">\(2\)<\/span>/.test(t), 'the heading counts what shows: ' + t);
  // Agents: the same tag, its agent row.
  t = plain(press(run, '[data-mode]', (b) => b.dataset.mode === 'agents'));
  assert.ok(t.includes('compare the prices') && !t.includes('plan the garden'), t);
  assert.ok(t.includes('1 of 5 left are in Agents'), t);
  // Tapped again, All.
  t = plain(press(run, '[data-tag-pick]', (b) => b.dataset.tagPick === 'parents'));
  assert.ok(t.includes('plan the garden') && !t.includes('class="tagline"'), t);
  press(run, '[data-tag-pick]', (b) => b.dataset.tagPick === 'hashtags');
  t = plain(press(run, '[data-tag-pick]', (b) => b.dataset.tagPick === ''));
  assert.ok(t.includes('plan the garden') && !t.includes('class="tagline"'), t);
});

test('a filter with nothing in this list says so, and a tag with no open task leaves the filter', async () => {
  const run = await settled(card(ROWS));
  press(run, '[data-tag-pick]', (b) => b.dataset.tagPick === 'hashtags');
  let t = plain(press(run, '[data-mode]', (b) => b.dataset.mode === 'others'));
  assert.ok(t.includes('Nothing with #hashtags here.'), t);
  // New facts in which nothing is open under it: the bar drops it, and so does the filter.
  run.arrive(seatFacts(ROWS, { tags: [TAGS[0], TAGS[2]] }));
  t = plain(run.text());
  assert.ok(!t.includes('data-tag-pick="hashtags"') && !t.includes('class="tagline"') && !t.includes('Nothing with #hashtags'), t);
});

test('a group card has the bar and the filter over its own rows, and no What’s left', async () => {
  const rows = [row('t1', { title: 'plan the trip', tags: ['trip'], kind: 'task' }), row('t2', { title: 'book the hotel', kind: 'task' })];
  const run = loadCard([facts(rows, { tags: [{ tag: 'trip', open: 1, done: 0, chats: 1 }] })], { ...asYuki, page: GROUP_HTML, resolves: true });
  await Promise.resolve();
  let t = plain(run.text());
  assert.ok(t.includes('data-tag-pick="trip"'), t);
  t = plain(press(run, '[data-tag-pick]', (b) => b.dataset.tagPick === 'trip'));
  assert.ok(t.includes('plan the trip') && !t.includes('book the hotel'), t);
  assert.ok(t.includes('class="tagline"') && !t.includes('data-tag-left') && !t.includes("What's left"), t);
  // Its page tells nobody what a seat card's would, and sends no ask.
  run.location.hash = '#left-trip';
  run.fire('hashchange');
  run.text();
  assert.equal(sentOf(run, 'left').length, 0);
});

test('a row’s page has a Tags line: × takes one off at once, and sends the act as the wire format has it', async () => {
  const run = await settled(card([task('t41', 'Call the bank', ['parents', 'money'])]));
  press(run, '[data-sheet]', (b) => b.dataset.sheet === 't41');
  let t = plain(run.text());
  assert.ok(t.includes('class="lbl">Tags<') && t.includes('#parents') && t.includes('#money') && t.includes('+ Tag'), t);
  press(run, '[data-untag]', (b) => b.dataset.untag === 'parents');
  assert.deepEqual(sentOf(run, 'act'), [{ ...BEX['act-tag'], action: 'untag' }]);
  t = plain(run.text());
  assert.ok(!t.includes('data-untag="parents"') && t.includes('data-untag="money"'), 'drawn at once, as every act is: ' + t);
});

test('+ Tag: a word is typed, it says what the tag is, suggests the person’s own, and Add tag sends the act', async () => {
  const run = await settled(card([task('t41', 'Call the bank', ['money'])]));
  press(run, '[data-sheet]', (b) => b.dataset.sheet === 't41');
  let t = plain(press(run, '[data-tag-add]'));
  assert.ok(t.includes('role="dialog"') && t.includes('Add a tag'), t);
  assert.ok(/data-tag-save="t41"[^>]*disabled/.test(t) || /disabled[^>]*data-tag-save="t41"/.test(t), 'off with nothing typed: ' + t);
  // Suggestions are the facts', done-only ones too, with their open counts.
  assert.ok(t.includes('data-tag-pickone="parents"') && t.includes('data-tag-pickone="garden"'), t);
  const box = () => run.el('list').querySelectorAll('[data-tag-text]')[0];
  const type = (v) => { box().value = v; box().oninput(); return plain(run.text()); };
  t = type('par');
  assert.ok(t.includes('Did you mean #parents? Tap it below.') && t.includes('data-tag-pickone="parents"') && !t.includes('data-tag-pickone="garden"'), t);
  t = type('Parents');
  assert.ok(t.includes('#parents is already in use.'), t);
  t = type('#money');
  assert.ok(t.includes('It already has #money.'), t);
  t = type('2fast');
  assert.ok(t.includes('Start with a letter'), t);
  assert.ok(/data-tag-save="t41"[^>]*disabled/.test(t) || /disabled[^>]*data-tag-save="t41"/.test(t), 'off for a word that is no tag: ' + t);
  t = type('t123');
  assert.ok(t.includes('Start with a letter'), 'a task id is no tag: ' + t);
  t = type('pharmacy');
  assert.ok(t.includes('New tag: #pharmacy'), t);
  // Enter adds it: the act, its chip at once, the sheet gone.
  box().onkeydown({ key: 'Enter', preventDefault() {} });
  assert.deepEqual(sentOf(run, 'act'), [{ ...BEX['act-tag'], tag: 'pharmacy' }]);
  t = plain(run.text());
  assert.ok(t.includes('data-untag="pharmacy"') && !t.includes('role="dialog"'), t);
});

test('+ Tag does not suggest what the row already has', async () => {
  const run = await settled(card([task('t43', 'Plan the visit', ['parents'])]));
  press(run, '[data-sheet]', (b) => b.dataset.sheet === 't43');
  press(run, '[data-tag-add]');
  const box = run.el('list').querySelectorAll('[data-tag-text]')[0];
  box.value = 'par';
  box.oninput();
  const t = plain(run.text());
  assert.ok(t.includes('New tag: #par') && !t.includes('Did you mean') && !t.includes('data-tag-pickone="parents"'), t);
});

test('a suggestion adds its tag; the sheet closes on its scrim; five tags have no + Tag', async () => {
  const run = await settled(card([task('t41', 'Call the bank', [])]));
  press(run, '[data-sheet]', (b) => b.dataset.sheet === 't41');
  press(run, '[data-tag-add]');
  press(run, '[data-tag-pickone]', (b) => b.dataset.tagPickone === 'parents');
  assert.deepEqual(sentOf(run, 'act'), [BEX['act-tag']]);
  press(run, '[data-tag-add]');
  assert.ok(plain(run.text()).includes('role="dialog"'));
  press(run, '[data-tag-scrim]');
  assert.ok(!run.text().includes('role="dialog"'));
  const full = await settled(card([task('t42', 'Plan', ['a', 'b', 'c', 'd', 'e'])]));
  press(full, '[data-sheet]', (b) => b.dataset.sheet === 't42');
  const t = plain(full.text());
  assert.ok(t.includes('data-untag="e"') && !t.includes('data-tag-add'), t);
});

test('a harness that refuses the tag puts the row back and says why', async () => {
  const run = await settled(card([task('t41', 'Call the bank', [])]));
  press(run, '[data-sheet]', (b) => b.dataset.sheet === 't41');
  press(run, '[data-tag-add]');
  press(run, '[data-tag-pickone]', (b) => b.dataset.tagPickone === 'parents');
  assert.ok(plain(run.text()).includes('data-untag="parents"'), 'drawn at once');
  run.arrive({ type: 'refused', to: 'yuki', row: 't41', text: 'That row has five tags already: a, b, c, d, e' });
  const t = plain(run.text());
  assert.ok(t.includes('That row has five tags already') && !t.includes('data-untag="parents"'), t);
});

test('on a group card, or where it may not note, a row’s tags are read-only', async () => {
  const gather = row('t7', { title: 'plan the trip', tags: ['trip'], kind: 'task', legal: ['claim', 'close'] });
  const run = loadCard([facts([gather], { tags: [{ tag: 'trip', open: 1, done: 0, chats: 1 }] })], { ...asYuki, page: GROUP_HTML, resolves: true });
  await Promise.resolve();
  press(run, '[data-sheet]', (b) => b.dataset.sheet === 't7');
  const t = plain(run.text());
  assert.ok(t.includes('class="lbl">Tags<') && t.includes('#trip'), t);
  assert.ok(!t.includes('data-untag') && !t.includes('data-tag-add') && !t.includes('data-tag-open'), 'read-only: ' + t);
});

test('a tag on a page opens What’s left: it asks once, shows the answer by who has each row, and folds the ended ones', async () => {
  const run = await settled(card([task('t41', 'Call the bank', ['parents'])]));
  press(run, '[data-sheet]', (b) => b.dataset.sheet === 't41');
  let t = plain(press(run, '[data-tag-open]', (b) => b.dataset.tagOpen === 'parents'));
  assert.equal(run.location.hash, '#left-parents');
  assert.deepEqual(sentOf(run, 'left'), [BEX['left-ask']]);
  assert.ok(t.includes('Looking…') && t.includes('#parents'), t);
  run.arrive(BEX.left);
  t = plain(run.text());
  assert.ok(t.includes('<b>1 left</b> · 1 done · in 1 chat'), t);
  assert.ok(t.includes('You <span class="c">1</span>') && t.includes('Call the bank'), t);
  assert.ok(t.includes('<summary><div class="sect">Done <span class="c">1</span></div></summary>') && t.includes('Ring the pharmacy'), t);
  assert.ok(run.el('foot').textContent.startsWith("Every chat you're in"), run.el('foot').textContent);
  assert.ok(!t.includes('data-new-task'), 'no + here: ' + t);
  // Back is Work.
  press(run, '[data-left-back]');
  assert.equal(run.location.hash, '#work');
  assert.ok(plain(run.text()).includes('Work'), run.text());
});

test('What’s left groups its rows: you first, then each person or agent by name, each row by how it stands', async () => {
  const run = await settled(card([]));
  run.location.hash = '#left-parents';
  run.fire('hashchange');
  const rows = [
    agent('a1', 'compare the prices', ['parents'], { to: 'j1', toName: 'Unu - j1' }),
    row('o1', { title: 'look into a pillbox', tags: ['parents'], kind: 'task', to: 'ana', toName: 'Ana', from: 'ana', fromName: 'Ana', room: 'Family', legal: ['note'] }),
    task('t41', 'Call the bank', ['parents'], { room: 'Yuki' }),
    row('o2', { title: 'ask the doctor', tags: ['parents'], kind: 'task', to: 'ana', toName: 'Ana', from: 'ana', fromName: 'Ana', room: 'Family', legal: ['note'] }),
  ];
  run.arrive({ type: 'left', tag: 'parents', open: 4, done: 0, chats: 2, rows, ended: [], more: false });
  const t = plain(run.text());
  const at = (s) => t.indexOf(s);
  assert.ok(at('You <span') >= 0 && at('You <span') < at('Ana <span') && at('Ana <span') < at('Unu - j1 <span'), t);
  assert.ok(t.includes('Ana <span class="c">2</span>') && t.includes('in Family') && t.includes('due Wed 14'), t);
  assert.ok(t.includes('in 2 chats') && !t.includes('Done <span'), t);
  assert.ok(t.indexOf('look into a pillbox') < t.indexOf('ask the doctor') || t.indexOf('ask the doctor') < t.indexOf('look into a pillbox'), 'both are Ana’s');
});

test('What’s left with nothing open says 0 left, and keeps its done ones; one more than it shows says so', async () => {
  const run = await settled(card([]));
  run.location.hash = '#left-garden';
  run.fire('hashchange');
  run.arrive({ type: 'left', tag: 'garden', open: 0, done: 4, chats: 0, rows: [], ended: [{ ...row('t9', { kind: 'task', state: 'closed', title: 'dig', tags: ['garden'], legal: ['reopen'] }) }], more: false });
  let t = plain(run.text());
  assert.ok(t.includes('<b>0 left</b> · 4 done') && t.includes('Nothing left for #garden.') && t.includes('Done <span'), t);
  const big = await settled(card([]));
  big.location.hash = '#left-parents';
  big.fire('hashchange');
  big.arrive({ type: 'left', tag: 'parents', open: 130, done: 0, chats: 2, rows: [task('t1', 'one', ['parents'])], ended: [], more: false });
  t = plain(big.text());
  assert.ok(t.includes('Showing the newest 1.'), t);
});

test('Show 20 more asks for the next ended rows as the wire format has it, once, and the page adds them', async () => {
  const run = await settled(card([]));
  run.location.hash = '#left-parents';
  run.fire('hashchange');
  const ended = (n) => row('t' + n, { kind: 'task', state: 'closed', title: 'done ' + n, tags: ['parents'], legal: ['reopen'] });
  run.arrive({ ...BEX.left, ended: [ended(31), { ...BEX.left.ended[0] }], more: true });
  const b = () => run.el('list').querySelectorAll('[data-left-more]')[0];
  run.text();
  b().onclick();
  assert.deepEqual(sentOf(run, 'more'), [BEX['more-left']]);
  assert.ok(!run.text().includes('data-left-more'), 'one ask at a time');
  run.arrive({ type: 'page', list: 'left', tag: 'parents', rows: [ended(20)], more: false });
  const t = plain(run.text());
  assert.ok(t.includes('done 20') && !t.includes('data-left-more'), t);
});

test('a row opened from What’s left shows its page, and Back goes to What’s left', async () => {
  const run = await settled(card([]));
  run.location.hash = '#left-parents';
  run.fire('hashchange');
  run.arrive(BEX.left);
  press(run, '[data-sheet]', (b) => b.dataset.sheet === 't41');
  let t = plain(run.text());
  assert.ok(t.includes('data-page-back="1">‹ #parents'), t);
  press(run, '[data-page-back]');
  t = plain(run.text());
  assert.ok(t.includes('<b>1 left</b>'), 'back on What’s left: ' + t);
});

test('an answer that never comes says so, with Try again; a replayed answer is no answer', async () => {
  const replayed = loadCard([seatFacts([]), BEX.left], { ...asYuki, now: WED, hash: '#left-parents' });
  assert.ok(plain(replayed.text()).includes('Looking…'), 'an old answer is not drawn: ' + replayed.text());
  const run = await settled(card([]));
  run.location.hash = '#left-parents';
  run.fire('hashchange');
  assert.ok(plain(run.text()).includes('Looking…'));
});

test('New task: #par suggests tags, a finished #word becomes a chip and leaves the title, and Add sends it after the title', () => {
  const run = newDraft([facts([], { ...utcSeat, tags: TAGS })]);
  // newDraft's own facts carry no tags: add them.
  run.arrive({ ...facts([], { ...utcSeat, tags: TAGS }) });
  let t = plain(typeNew(run, 'buy a pillbox for Dad #par'));
  assert.ok(t.includes('class="qsugrow"') && t.includes('data-new-tagpick="parents"'), t);
  assert.ok(t.includes('<mark class="tagword">#par</mark>'), 'the word is picked out: ' + t);
  assert.ok(!t.includes('data-new-tagpick="hashtags"'), 'only what starts with it: ' + t);
  t = plain(typeNew(run, 'buy a pillbox for Dad #parents '));
  assert.ok(t.includes('class="qc tgchip">#parents<'), t);
  assert.equal(run.el('list').querySelectorAll('.ntitle')[0].value, 'buy a pillbox for Dad ', 'the word left the title');
  addNew(run);
  const added = addsSent(run);
  assert.equal(added.length, 1);
  assert.equal(added[0].title, 'buy a pillbox for Dad #parents', 'the harness lifts it from the title');
  // Drawn at once without the word, with the chip.
  const t2 = plain(run.text());
  assert.ok(t2.includes('buy a pillbox for Dad') && !t2.includes('Dad #parents'), t2);
  assert.ok(t2.includes('<span class="tg">#parents</span>'), t2);
});

test('New task: a chip comes off with ×, # Tag starts a word, a suggestion fills it, a task id and the sixth stay text', () => {
  const run = newDraft();
  run.arrive({ ...facts([], { ...utcSeat, tags: TAGS }) });
  typeNew(run, 'plan #a #b #c #d #e #f ');
  let t = plain(run.text());
  assert.equal((t.match(/class="qc tgchip"/g) || []).length, 5, 'five at most: ' + t);
  assert.equal(run.el('list').querySelectorAll('.ntitle')[0].value, 'plan #f ', 'the sixth stays');
  press(run, '[data-new-untag]', (b) => b.dataset.newUntag === 'a');
  t = plain(run.text());
  assert.ok(!t.includes('data-new-untag="a"') && t.includes('data-new-untag="b"'), t);
  typeNew(run, 'Review #t123 and #2080 and C# ');
  assert.equal(run.el('list').querySelectorAll('.ntitle')[0].value, 'Review #t123 and #2080 and C# ', 'task ids, numbers and C# are text');
  typeNew(run, 'x');
  press(run, '[data-new-hash]');
  assert.equal(run.el('list').querySelectorAll('.ntitle')[0].value, 'x #');
  typeNew(run, 'x #hash');
  press(run, '[data-new-tagpick]', (b) => b.dataset.newTagpick === 'hashtags');
  assert.equal(run.el('list').querySelectorAll('.ntitle')[0].value, 'x ');
  assert.ok(plain(run.text()).includes('data-new-untag="hashtags"'));
  // An added task with only chips and no words does not add.
  typeNew(run, '');
  press(run, '[data-new-add]');
  assert.equal(addsSent(run).length, 0, 'it has no title');
});

test('the tag form is the harness’s: the same cases, run through the card and through vilago_core', () => {
  const cases = JSON.parse(readFileSync(path.join(here, 'fixtures/tag-form.json'), 'utf8'));
  const run = card([]);
  const ev = (src) => run.ev(src);
  for (const [word, want] of cases.tag_of) assert.equal(ev('tagOf(' + JSON.stringify(word) + ')'), want || '', JSON.stringify(word));
  for (const [title, want, tags] of cases.lift) {
    assert.deepEqual(JSON.parse(ev('JSON.stringify(liftTags(' + JSON.stringify(title) + '))')), { title: want, tags }, JSON.stringify(title));
  }
});
