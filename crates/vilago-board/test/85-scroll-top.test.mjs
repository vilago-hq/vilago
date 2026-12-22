// **Every screen opens at the top** (#2338). The window is the app's only
// scroller, and a redraw keeps its scroll, so a screen drawn in place of
// another began where that one was scrolled to. `render()` keeps the screen it
// drew last, and when the next one is another, the window goes to its top;
// then whatever that screen asks to have in view is put there.
//
// The screens are walked from the page's own data: each tab of the bar, each
// of an agent's pages, and every route of Setup's registry, so a screen added
// later is covered with no change here. Made-up rows and words throughout.
import test from 'node:test';
import assert from 'node:assert/strict';
import { AEX, EX, facts, loadCard, asYuki, utcSeat, WED, mineAt, go, openPage, backFromPage, leaveNew,
  routeHash } from './harness.mjs';

// **The window, scrolled to 500**, and every scroll the page asks for, in
// order: `scrollTo`'s `[x, y]`; an element put in view, as `['into', what,
// block]`; and a focus that scrolls -- one without `preventScroll` -- as
// `['focus', what]`. A row is named by its id, anything else by its tag and
// data attributes.
const SCROLLING = `(() => {
  window.SCROLLED = []; window.scrollX = 0; window.scrollY = 500;
  window.scrollTo = (x, y) => { SCROLLED.push([x, y]); };
  document.documentElement = { style: { setProperty() {} }, classList: { add() {}, remove() {} } };
  const watch = (n, what) => {
    if (!n || n.scrollWatched) return n;
    n.scrollWatched = true;
    n.scrollIntoView = (o) => { SCROLLED.push(['into', what(), o && o.block]); };
    const f = n.focus;
    n.focus = (o) => { if (!o || !o.preventScroll) SCROLLED.push(['focus', what()]); return f.call(n, o); };
    return n;
  };
  const named = (n) => watch(n, () => n.localName + ' ' + Object.keys(n.dataset).join(' '));
  // Preact makes its elements with createElementNS.
  for (const k of ['createElement', 'createElementNS']) {
    const make = document[k];
    document[k] = (...a) => named(make(...a));
  }
  const byId = document.getElementById;
  document.getElementById = (id) => { const n = byId(id); return id.startsWith('row-') ? watch(n, () => id) : n; };
})();`;
const ROWS = [mineAt('m1', { title: 'call the bank' }), mineAt('m2', { title: 'water the plants', tags: ['garden'] }), AEX.row];
const BOARD = facts(ROWS, { ...utcSeat, confirms: [AEX.confirm], tags: [{ tag: 'garden', open: 1, done: 0, chats: 1 }] });
const card = (hash = '#work', seat = EX.facts_seat) =>
  loadCard([BOARD, seat], { ...asYuki, hash, now: WED, echo: false, instrument: SCROLLING });
const scrolled = (run) => JSON.parse(run.ev('JSON.stringify(SCROLLED)'));
const forget = (run) => { run.text(); run.ev('SCROLLED.length = 0'); };
// What the hash names, as the page reads it.
const screenOf = (run, hash) => {
  run.location.hash = '#' + hash;
  return run.ev('JSON.stringify(screen())');
};

// **Every screen, from data**: the bar's tabs, a request and a confirmation,
// What's left for a tag, New agent, an agent's page and each page of it, and
// each route of Setup's registry, as a hash.
function everyScreen() {
  const run = card();
  run.text();
  const agent = EX.facts_seat.agents[0].agent;
  const tabs = JSON.parse(run.ev('JSON.stringify(BAR.map((b) => b[0]))'));
  const agentPages = JSON.parse(run.ev('JSON.stringify(Object.keys(AGENT_PAGES))'))
    .map((p) => (p ? 'agent-' + agent + '-' + p : 'agent-' + agent));
  const setup = run.ev('SETUP_SCREENS').flatMap((e) => e.routes.map((r) => routeHash(r)));
  return [...tabs, 'approve-' + AEX.row.id, 'confirm-' + AEX.confirm.ref.replace(':', '-'), 'left-garden', 'new-agent',
    ...agentPages, ...setup];
}

test('every screen opens at the top, and an update on it scrolls nothing', () => {
  const hashes = everyScreen();
  assert.ok(hashes.length > 30, 'the walk found the screens: ' + hashes.join(' '));
  for (const h of hashes) {
    // From a screen that isn't this one: Work's, or Scheduled Jobs' for Work.
    const probe = card();
    const from = screenOf(probe, h) === screenOf(probe, 'work') ? 'jobs' : 'work';
    const run = card('#' + from);
    forget(run);
    go(run, h);
    const got = scrolled(run);
    assert.deepEqual(got.at(-1), [0, 0], '#' + h + ' opens at the top: ' + JSON.stringify(got));
    // **Same screen, new facts**: a redraw never scrolls.
    forget(run);
    run.arrive(BOARD);
    run.arrive(EX.facts_seat);
    run.text();
    assert.deepEqual(scrolled(run), [], '#' + h + ': an update scrolled it');
  }
});

test("a task's page opens at the top, its focus on Back without scrolling, and Back lands on its row", () => {
  const run = card();
  forget(run);
  openPage(run, 'm1');
  assert.deepEqual(scrolled(run), [[0, 0]], 'the page at its top, and nothing after');
  forget(run);
  backFromPage(run);
  assert.deepEqual(scrolled(run), [[0, 0], ['into', 'row-m1', 'center']], 'the list, then its row in view');
});

test('a row link still puts its row in view, after the top', () => {
  // A request's row is outlined in the list, not opened (`renderWork`), and
  // placed by `focusHashRow`.
  const run = card('#jobs');
  forget(run);
  go(run, 'row-' + AEX.row.id);
  assert.deepEqual(scrolled(run), [[0, 0], ['into', 'row-' + AEX.row.id, 'center']]);
  forget(run);
  run.arrive(BOARD);
  run.text();
  assert.deepEqual(scrolled(run), [], 'once per link');
});

test('an old #watching link still lands at its section', () => {
  const watch = { id: 'w3', group: 'Family', agent: 'j1', agent_name: 'Unu - j1', state: 'on', why: null,
    instruction: 'tell me when they settle on a date', directly: true, corrections: [], used: 0, kept: 0 };
  const run = card('#agents', { ...EX.facts_seat, watching: [watch], jobs: [] });
  forget(run);
  go(run, 'watching');
  const got = scrolled(run);
  assert.deepEqual(got.slice(0, 1), [[0, 0]], JSON.stringify(got));
  assert.equal(got.length, 2, JSON.stringify(got));
  assert.equal(got[1][0], 'into');
  assert.ok(got[1][1].includes('watchingSection'), JSON.stringify(got));
  assert.equal(got[1][2], 'start');
});

test('New task still holds the list where it was, and lets it go there', () => {
  const run = card();
  forget(run);
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  run.text();
  leaveNew(run);
  assert.deepEqual(scrolled(run), [[0, 500]], 'no top: New task is a sheet over the list');
});

test('New task opened again on another visit to Work lets the list go at its top', () => {
  // Its draft stays open across a link to another tab. Back on Work, the lock
  // is taken where that tab was scrolled, as Work is drawn; Work opens at its
  // top, so that is where New task lets it go.
  const run = card();
  run.text();
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  run.text();
  go(run, 'jobs');
  run.ev('window.scrollY = 300');
  forget(run);
  go(run, 'work');
  leaveNew(run);
  assert.deepEqual(scrolled(run), [[0, 0], [0, 0]], 'Work at its top, and let go there');
});
