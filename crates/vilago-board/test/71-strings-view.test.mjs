// The tasks app's tests for the last screens drawn as strings, drawn by
// Preact (#1869 step 8): the bar (`Tabs`), the Work heading (`WorkTop`),
// the warning and the newer-card line, the "waiting for the harness…"
// lines, and the ring's page (`PebbleView`). And j2's three nits on #2006:
// the chips' fades drawn on the next paint, not inside the draw that wires
// them; the next sheet opening with no fades of the last; the list under
// New task drawn again only by facts.
import test from 'node:test';
import assert from 'node:assert/strict';
import { html, EX, unescape, loadCard, facts, payloads, row, asYuki, yukisSeat, utcSeat, WED, go, lit } from './harness.mjs';
import { ringAt, ringFacts, sentRing, BUILT_PAGE, newDraft, typeNew, leaveNew, mineAt } from './harness.mjs';

const held = (run, id = 'list') => run.ev('VIEWS.has(document.getElementById("' + id + '"))');
const all = (run, sel, id = 'list') => { run.text(); return run.el(id).querySelectorAll(sel); };
const one = (run, sel, pick = () => true, id = 'list') => all(run, sel, id).find(pick);
const H = '<img src=x onerror=alert(1)>';
// A card offered a newer one than itself (#1741).
const [, MAJOR, MINOR] = /<title>Vilago v(\d+)\.(\d+)<\/title>/.exec(html);
const NEWER = 'Vilago v' + MAJOR + '.' + (Number(MINOR) + 1);

// ---- Drawn by Preact ----

test('the bar, the Work heading, the warning and the newer-card line are drawn by Preact, with no innerHTML write', () => {
  const run = loadCard([facts([row('t1'), row('t2', { title: 'a second task' })], { ...yukisSeat, warn: 'Too many rows.', app: NEWER })], asYuki);
  const t = run.text();
  const count = () => '<h1 class="pt">Work <span class="cnt">(' + run.ev('listCount(MODE)') + ')</span></h1>';
  assert.ok(t.includes('data-tab="tasks" class="on"') && t.includes(count()), t);
  assert.ok(t.includes('<div class="warn">Too many rows.</div>'), t);
  assert.ok(run.el('newer').innerHTML.includes('data-update-card="1"'), run.el('newer').innerHTML);
  for (const id of ['tabs', 'pills', 'warnbox', 'newer']) {
    assert.equal(held(run, id), true, id + ': Preact holds the box');
    assert.equal(run.el(id).writes, 0, id + ' was written as markup');
  }
  // The next facts, with no warning: the box empties, still Preact's.
  run.arrive(facts([row('t1')], { ...yukisSeat, app: NEWER }));
  assert.equal(run.el('warnbox').innerHTML, '');
  assert.equal(run.el('warnbox').writes, 0);
  assert.ok(run.text().includes(count()), 'the count follows');
});
test('the "waiting for the harness…" lines are drawn by Preact, then the tab once its facts come', () => {
  for (const [tab, says] of [['agents', 'People and Agents'], ['jobs', 'Scheduled Jobs']]) {
    const run = loadCard([facts([], yukisSeat)], { ...asYuki, hash: '#' + tab });
    assert.ok(run.text().includes('<div class="empty">waiting for the harness…</div>'), tab + ': ' + run.text());
    assert.equal(held(run), true, tab + ': Preact holds the box');
    assert.equal(run.el('list').writes, 0, tab + "'s waiting line was written as markup");
    run.arrive(EX.facts);
    assert.ok(!run.text().includes('waiting for the harness'), tab + ': ' + run.text());
    assert.equal(lit(run), tab);
    assert.ok(run.el('sub').textContent.includes(says) || run.text().includes(says), tab + ': ' + run.text());
  }
  // Not one of your agents: Back, and the line.
  const run = loadCard([facts([], yukisSeat), EX.facts], { ...asYuki, hash: '#agent-nobody' });
  assert.ok(run.text().includes('That is not one of your agents.') && run.text().includes('data-go="agents"'), run.text());
  assert.equal(run.el('list').writes, 0);
});
test("the ring's page is drawn by Preact, with no innerHTML write, and swaps both ways with Setup", () => {
  for (const pebble of [{}, { on: true, agent: 'j2' }, { on: true, tested: true, agent: 'j1', heard: null }, { available: false }]) {
    const run = ringAt('#setup-pebble', pebble);
    const t = unescape(run.text());
    assert.ok(t.includes('Pebble Index') && t.includes('data-go="setup"'), JSON.stringify(pebble) + ': ' + t);
    assert.equal(held(run), true, JSON.stringify(pebble) + ': Preact holds the box');
    assert.equal(run.el('list').writes, 0, JSON.stringify(pebble) + ': written as markup');
  }
  const run = ringAt('#setup', {});
  const back = one(run, '[data-setup-open]', (b) => b.dataset.setupOpen === 'pebble');
  go(run, 'setup-pebble');
  assert.ok(unescape(run.text()).includes('Make my link'), run.text());
  go(run, 'setup');
  assert.ok(one(run, '[data-setup-open]', (b) => b.dataset.setupOpen === 'pebble') !== back, 'Setup drawn afresh');
  assert.equal(run.el('list').writes, 0);
});

// ---- Tapped twice, and hostile text ----

test("the ring's Make my link, a row of its agents and Update, each tapped twice, do what one tap does", () => {
  const run = ringAt('#setup-pebble', {});
  const j2 = one(run, '[data-pebble-agent]', (b) => b.dataset.pebbleAgent === 'j2');
  j2.onclick();
  j2.onclick();
  const make = one(run, '[data-pebble-act]', (b) => b.dataset.pebbleAct === 'connect');
  make.onclick();
  make.onclick();
  run.text();
  const sent = sentRing(run);
  assert.equal(sent.length, 1, JSON.stringify(sent));
  assert.deepEqual([sent[0].kind, sent[0].agent], ['pebble.connect', 'j2']);
  const card = loadCard([facts([row('t1')], { ...yukisSeat, app: NEWER })], asYuki);
  card.text();
  const update = card.el('newer').querySelectorAll('[data-update-card]')[0];
  update.onclick();
  update.onclick();
  assert.equal(payloads(card.sent).filter((p) => p.type === 'update').length, 1);
});
test("a warning, the ring's words and an agent's name are drawn as text, and a name that isn't a string as one", () => {
  const run = loadCard([facts([row('t1')], { ...yukisSeat, warn: H })], asYuki);
  const w = run.el('warnbox').innerHTML;
  assert.ok(w.includes('&lt;img src=x onerror=alert(1)&gt;') && !w.includes('<img'), w);
  const agents = EX.facts.agents.map((a, i) => (i === 1 ? { ...a, name: 42 } : i === 0 ? { ...a, name: H } : a));
  const ring = loadCard([facts([], yukisSeat), { ...ringFacts({}), agents }], { ...asYuki, hash: '#setup-pebble', page: BUILT_PAGE, crypto: true });
  one(ring, '[data-pebble-act]', (b) => b.dataset.pebbleAct === 'connect').onclick();
  const [first] = sentRing(ring);
  ring.arrive({ v: 1, kind: 'pebble.result', request: first.request, ok: false, said: H });
  const t = ring.text();
  assert.ok(!t.includes('<img') && t.includes('&lt;img src=x onerror=alert(1)&gt;'), t);
  assert.ok(all(ring, '[data-pebble-agent]').some((b) => b.textContent.startsWith('42')), t);
});

// ---- j2's nits on #2006 ----

// The chips overflowing, as a phone's narrow sheet has them.
const overflow = (run) => {
  const row = one(run, '.qchips');
  row.scrollWidth = 600;
  row.clientWidth = 300;
  row.scrollLeft = 0;
  return row;
};
// **A chip's picker takes the focus** (#1070 polish), also when the chips
// overflow and their fades change with it: the fades are drawn on the next
// paint, so no draw nested in this one takes the focus and gives it back
// to the title (the keyboard over the picker, on a phone).
test("a chip's picker opened with the chips overflowing has the focus, and the fades are drawn after", () => {
  const run = newDraft();
  typeNew(run, 'call mum');
  const chips = overflow(run);
  one(run, '.ntitle').focus();
  one(run, '[data-pick]', (b) => b.dataset.pick === 'day').onclick();
  assert.equal(run.focused() && run.focused().dataset.pickSheet, 'day', 'the picker has the focus');
  run.text();
  assert.equal(run.focused() && run.focused().dataset.pickSheet, 'day', 'and keeps it after the fades are drawn');
  assert.ok(one(run, '.qchips') === chips && chips.className.split(' ').includes('more'), chips.className);
});
test('New task opens again with no fades of the last one', () => {
  const run = newDraft();
  overflow(run);
  typeNew(run, 'call mum');
  run.text();
  assert.ok(one(run, '.qchips').className.includes('more'), 'faded: ' + one(run, '.qchips').className);
  leaveNew(run);
  one(run, '[data-new-task]').onclick();
  assert.equal(one(run, '.qchips').className, 'qchips', 'a new sheet, its chips not known to overflow');
});
// **What's typed draws only the sheet** (j2's nit on #2006): the list under
// it is drawn again when facts bring new rows, not on each keystroke.
test('a keystroke in New task draws only the sheet, and facts draw the list under it again', () => {
  const run = loadCard([facts([mineAt('w1', { title: 'water the plants' })], utcSeat)], { ...asYuki, now: WED });
  run.text();
  run.ev('window.SEATS = 0; { const s = SeatList; SeatList = function (p) { window.SEATS += 1; return s(p); }; } true');
  one(run, '[data-new-task]').onclick();
  run.text();
  const opened = run.ev('window.SEATS');
  assert.ok(opened >= 1, 'drawn once with the sheet: ' + opened);
  for (const t of ['b', 'bu', 'buy', 'buy b', 'buy bread']) typeNew(run, t);
  assert.equal(run.ev('window.SEATS'), opened, 'not drawn again as it is typed');
  run.arrive(facts([mineAt('w1', { title: 'water the plants' }), mineAt('w2', { title: 'a new row arrives' })], utcSeat));
  run.text();
  assert.ok(run.ev('window.SEATS') > opened, 'drawn again by facts');
  assert.ok(all(run, '.qunder')[0].innerHTML.includes('a new row arrives'), all(run, '.qunder')[0].innerHTML);
  assert.equal(one(run, '.ntitle').value, 'buy bread', 'the title as typed');
});
