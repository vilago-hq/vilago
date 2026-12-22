// The tasks app's tests for the Ideas tab and the screens of one line,
// drawn by Preact (#1869 PR 7a): `36-ideas.js`'s `IdeasView`, each idea keyed
// by its id, and `52-approvals.js`' frozen card's two screens and a
// visitor's, keyed by which each is.
import test from 'node:test';
import assert from 'node:assert/strict';
import { EX, REPLACED, clone, unescape, go, loadCard, facts, row, asYuki, yukisSeat, keyed, html } from './harness.mjs';
import { ideasCard, ideaOf, tapIdea, ideaSettles, shows } from './harness.mjs';

const held = (run) => run.ev('VIEWS.has(document.getElementById("list"))');
const all = (run, sel) => { run.text(); return run.el('list').querySelectorAll(sel); };
const one = (run, sel, pick = () => true) => all(run, sel).find(pick);
const idea = (run, id) => one(run, '[data-idea]', (b) => b.dataset.idea === id);
// The example seat with no agent that searches the web: no web ideas.
const NO_WEB = (() => {
  const f = clone(EX.facts_seat);
  f.providers = [{ name: 'or', kind: 'openai-compatible', whose: 'install', model: 'm', works: true }];
  f.agents = f.agents.map((a) => ({ ...a, provider: 'or', pinned: null }));
  return f;
})();
const visitor = () => loadCard([facts([row('t1')], { visitorAddrs: ['anns-hash'] })], { selfAddr: 'anns-hash', echo: false });

const SCREENS = [
  ['the Ideas tab', () => ideasCard(), 'Try an idea'],
  ['an idea drafted', () => {
    const r = ideasCard();
    r.sandbox.webxdc.sendToChat = () => Promise.resolve();
    tapIdea(r, 'briefing');
    return r;
  }, "pick your agent's chat"],
  ['an idea with Copy', () => { const r = ideasCard(); tapIdea(r, 'week'); return r; }, '>Copy</button>'],
  ['the replaced card', () => loadCard([facts([row('t1')]), REPLACED]), 'Close it and open the newest Vilago below.'],
  ['a newer card on its way', () => loadCard([facts([row('t1')], { v: 99 })]), 'A newer Vilago app is on its way'],
  ["a visitor's", visitor, "Visitors can't read the group board."],
];

// ---- Drawn by Preact, and the swap ----

test('the Ideas tab and the screens of one line are drawn by Preact, with no innerHTML write', () => {
  for (const [what, make, says] of SCREENS) {
    const run = make();
    const t = unescape(run.text());
    assert.ok(t.includes(says), what + ': ' + t);
    assert.equal(run.el('list').writes, 0, what + ' was written as markup');
    assert.equal(held(run), true, what + ': Preact holds the box');
  }
});
test('the Ideas tab swaps both ways with the Tasks list and with the Jobs tab', () => {
  const run = ideasCard();
  run.text();
  assert.equal(held(run), true);
  // The list is Preact's too since #1869 PR 7b.
  let t = go(run, 'work');
  assert.equal(held(run), true, 'the list, Preact holding the box');
  assert.ok(!t.includes('Try an idea'), t);
  const writes = run.el('list').writes;
  t = go(run, 'ideas');
  assert.equal(held(run), true);
  assert.equal(run.el('list').writes, writes, 'no markup written');
  assert.ok(t.includes('Try an idea') && t.includes('data-idea="briefing"'), t);
  t = go(run, 'jobs');
  assert.ok(t.includes('Scheduled Jobs') || t.includes('data-sched'), t);
  assert.ok(!t.includes('Try an idea'), t);
  t = go(run, 'ideas');
  assert.ok(t.includes('Try an idea'), t);
  tapIdea(run, 'week');
  assert.ok(run.text().includes('data-idea-copy="week"'), 'still wired: ' + run.text());
});
// #2272. The signed replacement can arrive while any tab is open, or
// already be in its history when an old link opens the app.
for (const tab of ['work', 'jobs', 'agents', 'setup', 'ideas']) {
  for (const live of [true, false]) {
    test(`replacement takes over ${tab} ${live ? 'live' : 'during replay'}`, () => {
      const updates = [facts([row('t1')], yukisSeat), EX.facts_seat];
      const run = loadCard(live ? updates : [...updates, REPLACED],
        { ...asYuki, hash: '#' + tab, page: keyed(html), crypto: true, echo: false });
      if (live) {
        run.text();
        const current = run.el('tabs').querySelectorAll('[aria-current]');
        assert.deepEqual(current.map((b) => b.dataset.tab), [tab === 'work' ? 'tasks' : tab]);
        run.arrive(REPLACED);
      }
      run.text();
      const list = run.el('list');
      assert.equal(list.textContent, 'This copy stopped updating. Close it and open the newest Vilago below.');
      assert.match(list.innerHTML, /role="alert"><h1>This copy stopped updating\.<\/h1>/);
      assert.equal(held(run), true);
      for (const id of ['sub', 'tabs', 'pills', 'warnbox', 'foot', 'newer', 'picker']) {
        assert.equal(run.el(id).innerHTML, '', id);
      }
    });
  }
}

// ---- Identity ----

// **An idea's state is its own** (#1869 step 7: identity in every key):
// the ideas that agents searching the web bring arrive above it, and its
// row, its Copy box and its text stay the same nodes -- a selection in it
// isn't lost, nor handed to another idea.
test("an idea keeps its own row and Copy box when other ideas arrive above it", () => {
  const run = ideasCard(NO_WEB);
  tapIdea(run, 'week');
  const r = idea(run, 'week');
  const box = one(run, '[data-idea-text]');
  assert.ok(r && box, run.text());
  assert.equal(box.value, ideaOf('week').text);
  run.arrive(EX.facts_seat);
  const t = run.text();
  assert.ok(shows(t, ideaOf('shop').title), 'the web ideas arrived: ' + t);
  // Nodes compared as nodes: a failure doesn't print two whole trees.
  assert.ok(idea(run, 'week') === r, "the week idea's row");
  assert.ok(one(run, '[data-idea-text]') === box, 'its Copy box');
  assert.equal(one(run, '[data-idea-text]').dataset.ideaText, 'week');
});
// **Which frozen screen it is**: on its way, then replaced, is a screen of
// its own, not the last one's node with new words.
test('the replaced screen after the on-its-way one is drawn afresh', () => {
  const run = loadCard([facts([row('t1')], { v: 99 })]);
  const coming = one(run, '.empty');
  assert.ok(coming, run.text());
  run.arrive(REPLACED);
  assert.ok(run.text().includes('Close it and open the newest Vilago below.'), run.text());
  assert.ok(one(run, '.empty') !== coming, "the last screen's node");
});

// ---- Taps ----

// **An idea sends the harness nothing**, tapped once or twice: each tap
// hands its text to the chat picker, as the host asks.
test('an idea tapped twice sends the harness nothing, and Copy with no clipboard selects its text', async () => {
  const run = ideasCard();
  const drafts = [];
  run.sandbox.webxdc.sendToChat = (m) => { drafts.push(m.text); return Promise.resolve(); };
  const before = run.sent.length;
  const b = idea(run, 'digest');
  b.onclick();
  b.onclick();
  await ideaSettles();
  assert.equal(run.sent.length, before);
  assert.deepEqual(drafts, [ideaOf('digest').text, ideaOf('digest').text]);
  const plain = ideasCard();
  tapIdea(plain, 'week');
  let selected = 0;
  one(plain, '[data-idea-text]').select = () => { selected += 1; };
  one(plain, '[data-idea-copy]').onclick();
  assert.equal(selected, 1, 'with no clipboard, its text is selected');
});
