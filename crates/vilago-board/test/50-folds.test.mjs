// **Setup's screens are one list** (#1623, #1575 step 5.3): every place that
// used to name one by hand reads `SETUP_SCREENS`, so an entry has to be whole
// or a screen opens on nothing -- and a missing heading or field fails
// quietly, which is what this holds.
//
// Run against the page itself, not its text: the registry is the page's.
import test from 'node:test';
import assert from 'node:assert/strict';
import { facts, loadCard, asYuki, yukisSeat, EX, ringFacts, BUILT_PAGE, sitesTab, LOGIN_OK,
  pontoCard, pontoConn, sshConn, setupCard } from './harness.mjs';
// **The screens the buttons test draws**, as hashes: both tests read this
// list, so a hash added to the buttons test is counted as drawn without a
// second list to keep in step (#1706 review).
const DRAW_HASHES = [
  '#setup-claude',
  '#setup-pebble',
  '#setup-signing',
  '#setup-report',
  '#setup',
  '#setup-site-' + LOGIN_OK.id,
  '#setup-ponto',
  '#setup-ponto-browse',
  '#setup-ponto-row-linear',
  '#setup-ssh-new',
  '#setup-ssh-row-home',
];

const registry = () => loadCard([facts([], yukisSeat), EX.facts], { ...asYuki, hash: '#setup' });
// **A hash a route takes, from the route itself.** The registry's own regexes
// are the input here, so filling their groups in is the test's job: a group
// naming a hex run gets hex, the id pattern gets an id, and a group of
// alternatives takes its first.
const fill = (group) => {
  // **A group's own source, filled in**: its character classes become
  // characters they match, and everything else is kept as it is written, so
  // `d-[0-9a-f]{16}` gives `d-0123456789abcdef`, not `0123456789abcdef`.
  let g = group.replace(/^\(\?:/, '').replace(/^\(/, '').replace(/\)$/, '');
  g = g.replace(/\[([^\]]*)\](\{\d+(?:,\d*)?\})?/g, (_, cls, count) => {
    const hex = /0-9a-f/.test(cls);
    const n = count ? Math.min(Number(count.slice(1, -1).split(',')[0]), 16) : 1;
    return (hex ? '0123456789abcdef' : 'x').slice(0, n);
  });
  if (g.indexOf('|') >= 0) g = g.split('|')[0];
  return g.replace(/[?^$]/g, '');
};
const sample = (r) => {
  if (typeof r.hash === 'string') return r.hash;
  const src = r.regex.source.replace(/^\^/, '').replace(/\$$/, '');
  // One pass over the source: a group becomes what it matches, anything else
  // is kept, and an optional `?` drops.
  let out = '';
  for (let i = 0; i < src.length; i += 1) {
    if (src[i] === '\\') { out += src[i + 1] || ''; i += 1; continue; }
    if (src[i] !== '(') { out += src[i]; continue; }
    let depth = 0;
    let j = i;
    for (; j < src.length; j += 1) {
      if (src[j] === '\\') { j += 1; continue; }
      if (src[j] === '(') depth += 1;
      if (src[j] === ')' && (depth -= 1) === 0) break;
    }
    const group = src.slice(i, j + 1);
    out += fill(group);
    if (src[j + 1] === '?') j += 1;
    i = j;
  }
  return out.replace(/^\.\*$/, '').replace(/[?^$]/g, '');
};

test('every Setup screen is one whole entry, and its route opens its own page', () => {
  const run = registry();
  const screens = run.ev('SETUP_SCREENS');
  assert.ok(Array.isArray(screens) && screens.length > 0, 'the registry is empty');
  // **Every entry with a `wire` is drawn by the buttons test below**: the
  // screens it draws, read from its `want` rows through each route's page,
  // hold every wired entry's name. A wire added with no test of its buttons
  // fails here, because its name is not among them.
  const wired = screens.filter((e) => e.wire || (e.alsoWired && e.alsoWired.length));
  const drawn = new Set();
  for (const h of DRAW_HASHES) {
    // `screen()` reads `location.hash`, as it does in the page, so the hash
    // is set and asked again, as a link would do.
    run.ev('location.hash = ' + JSON.stringify(h) + ';');
    const got = run.ev('JSON.stringify(screen())');
    if (got) drawn.add(JSON.parse(got).page || 'setup');
  }
  const missing = wired.filter((e) => e.pages.some((p) => !drawn.has(p))
    && !(e.alsoWired || []).some((a) => drawn.has(a)));
  // **Cross-realm arrays**: `missing` maps over the page's own objects, so
  // its array is that realm's and `deepEqual` against `[]` fails on the
  // prototype. A length check says the same thing.
  assert.equal(missing.length, 0, 'a wired entry the buttons test never draws: '
    + missing.map((e) => e.name).join(', '));
  const pages = new Set();
  for (const e of screens) {
    assert.equal(typeof e.name, 'string', 'an entry has no name');
    // A string screen renders; one Preact draws has a `view` instead (#1869
    // PR 1), or a `viewOf(sc)` for one entry of several views (the flows,
    // PR 4a) -- exactly one of the three.
    const draws = [e.render, e.view, e.viewOf].filter((x) => typeof x === 'function').length;
    assert.equal(draws, 1, e.name + ' has no render, view or viewOf, or more than one');
    assert.equal(typeof e.heading, 'string', e.name + ' has no heading');
    assert.ok(Array.isArray(e.routes) && e.routes.length > 0, e.name + ' has no route');
    assert.ok(Array.isArray(e.pages) && e.pages.length > 0, e.name + ' names no page it draws');
    for (const r of e.routes) {
      assert.ok(typeof r.hash === 'string' || (r.regex && r.regex.source), e.name + ' has an empty route');
      // **A route that names its page draws that one**, and it is in `pages`.
      if (typeof r.page === 'string') {
        assert.ok(e.pages.indexOf(r.page) >= 0, e.name + ' draws ' + r.page + ' but does not say so');
      }
    }
    // **Two screens may not draw one page**: the first would always win.
    for (const p of e.pages) {
      assert.ok(!pages.has(p), 'two entries draw page ' + p);
      pages.add(p);
    }
  }
  // **Each route resolves to the entry that owns it.**
  for (const e of screens) {
    for (const r of e.routes) {
      const hash = sample(r);
      // screen() reads `location`, which the sandbox gives; set the hash and
      // ask the page itself, as a link would.
      run.location.hash = '#' + hash;
      const got = run.ev('JSON.stringify(screen())');
      const sc = JSON.parse(got);
      assert.equal(sc.tab, 'setup', hash + ' did not open Setup');
      const want = typeof r.page === 'string' ? r.page : null;
      if (want) assert.equal(sc.page, want, hash + ' opened ' + sc.page + ', not ' + want);
    }
  }
});

// **A Setup screen still drawn as a string has no field** (#1869 PR 4b-2):
// Preact keeps what's typed in a view's fields across a redraw, as a browser
// does. A string screen would lose it, since nothing carries a field's value
// across a string screen's redraw any more (`setupTyping` went when the last
// string screen with a field did). So a field means a view.
// **Every Setup screen is Preact's** (#1869 step 8): each entry draws with
// a `view` (or `viewOf`), and none with a string `render`. The ring's page
// was the last.
test('every Setup screen is drawn by Preact: a view each, and no string render', () => {
  const run = loadCard([facts([], yukisSeat), ringFacts({ on: true, tested: true })], { ...asYuki, hash: '#setup-pebble' });
  const strings = JSON.parse(run.ev('JSON.stringify(SETUP_SCREENS.filter((e) => "render" in e || !(e.view || e.viewOf)).map((e) => e.name))'));
  assert.deepEqual(strings, [], 'the string screens');
  assert.ok(run.text().includes('Pebble Index'), run.text());
  assert.equal(run.ev('VIEWS.has(document.getElementById("list"))'), true);
});

test('a task row opens the Setup screens the registry says are built, under its labels', () => {
  const run = registry();
  const names = JSON.parse(run.ev('JSON.stringify(SETUP_SCREENS.filter((e) => e.built === true && e.opens)' +
    '.flatMap((e) => Object.keys(e.opens)))'));
  assert.ok(names.length >= 8, 'the Setup screens that open from a row: ' + names.join(', '));
  for (const n of names) {
    assert.equal(run.ev('setupBuilt(' + JSON.stringify(n) + ')'), true, n + ' is not built');
    assert.notEqual(run.ev('setupOpensLabel(' + JSON.stringify(n) + ')'), '', n + ' has no label');
  }
  // The two that are not Setup stay known the same way.
  assert.equal(run.ev('setupBuilt("ideas")'), false);
  assert.equal(run.ev('BUILT_HAND.has("ideas")'), true);
});

// **What Setup takes is what the harness sends** (j2's note on #1623): the
// registry's `takes` are held to `HARNESS_KINDS`, which the card is given from
// `kinds.rs`'s `CARD_KINDS` at build time -- so the page and the table cannot
// drift, and no list here is copied by hand.
test('every kind Setup takes is one the harness sends, and none it does not', () => {
  const run = registry();
  const takes = run.ev('SETUP_SCREENS.flatMap((e) => e.takes.map((t) => t.take || t.prefix))');
  assert.ok(takes.length > 0, 'the registry takes nothing');
  const sent = run.ev('HARNESS_KINDS');
  assert.ok(Array.isArray(sent) && sent.length > 20, 'HARNESS_KINDS read as ' + JSON.stringify(sent).slice(0, 80));
  for (const t of takes) {
    if (t.endsWith('.')) {
      // A prefix: some kind the harness sends starts with it.
      assert.ok(sent.some((k) => k.startsWith(t)), t + ' is a prefix nothing the harness sends has');
    } else {
      assert.ok(sent.indexOf(t) >= 0, t + ' is taken and the harness does not send it');
    }
  }
  // **Every harness-sent kind today's Setup branches handled is taken**, once
  // -- except the Ponto five, which the service entry and the SSH entry both
  // take, as `onPonto` and `onSsh` were both called.
  const once = ['handoff.bundle', 'handoff.progress', 'handoff.result', 'keycard.models',
    'pebble.result', 'site.failed', 'site.result',
    'ponto.registry_found', 'connection.result',
    'claude.failed', 'claude.fetching', 'claude.link',
    'codex.failed', 'codex.fetching', 'codex.link', 'codex.result'];
  const twice = ['ponto.result', 'ponto.code', 'ponto.authorize', 'ponto.probed', 'ponto.ssh_keys'];
  // **A take matches a kind by its name or by its prefix**, as `takeHits` does.
  const count = (k) => takes.filter((t) => (t.endsWith('.') ? k.startsWith(t) : t === k)).length;
  for (const k of once) assert.equal(count(k), 1, k + ' is taken ' + count(k) + ' times');
  for (const k of twice) assert.equal(count(k), 2, k + ' is taken ' + count(k) + ' times');
  // **The harness-sent kinds that are Setup's are exactly what is taken**:
  // nothing the harness sends for Setup goes unanswered.
  const setupSent = sent.filter((k) => k.startsWith('handoff.') || k.startsWith('keycard.')
    || k.startsWith('ponto.') || k.startsWith('claude.') || k.startsWith('codex.')
    || k.startsWith('site.') || k === 'pebble.result' || k === 'connection.result');
  // **Cross-realm arrays**: `sent` comes from the page's own realm, so its
  // `filter` is that realm's array and `deepEqual` against `[]` would fail on
  // the prototype. A length check says the same thing.
  const unanswered = [...setupSent].filter((k) => count(k) === 0);
  assert.equal(unanswered.length, 0, 'the harness sends these and no entry takes them: ' + unanswered.join(', '));
  // **And nothing outside Setup is caught by a Setup take.**
  for (const other of ['approval.result', 'invite.result', 'visitor.result', 'schedule.result']) {
    assert.equal(count(other), 0, other + ' is taken by Setup');
  }
});

// **Every Setup screen that has buttons is wired when it's drawn** (#1702):
// the wiring moved onto the entries' `wire`, so a screen with a moved block
// draws its button with an `onclick`. Run against the page, as the other
// registry tests are.
test('every Setup screen with a wire has its buttons wired when it is drawn', () => {
  const run = registry();
  const screens = run.ev('SETUP_SCREENS');
  // **A button from each moved block**, by the screen it belongs to: the
  // selector is the block's own, and the page is what the screen draws.
  // Each screen with its facts: the ring's buttons draw once the ring is on
  // and tested, and the connections card is on Setup's own screen.
  const want = [
    // **The Claude sign-in's Start**: `wireClaude`, through the flow entry's
    // `wire`.
    { hash: '#setup-claude', sel: '[data-claude-start]',
      card: () => setupCard('#setup-claude') },
    { hash: '#setup-pebble', sel: '[data-pebble-act]',
      card: () => loadCard([facts([], yukisSeat), ringFacts({ on: true, tested: true })],
        { ...asYuki, hash: '#setup-pebble', page: BUILT_PAGE, crypto: true }) },
    // **The signing key's page** (#2074 PR 2): `wireSigning`, through its own entry.
    { hash: '#setup-signing', sel: '[data-signing-act]',
      card: () => loadCard([facts([], yukisSeat), { ...EX.facts, signing: null }],
        { ...asYuki, hash: '#setup-signing', page: BUILT_PAGE, crypto: true }) },
    // **Report a problem's page** (#2078 PR 3): `wireReport`, through its own entry.
    { hash: '#setup-report', sel: '[data-report-draft]', card: () => setupCard('#setup-report') },
    { hash: '#setup', sel: '[data-pebble-act]',
      card: () => loadCard([facts([], yukisSeat), ringFacts({ on: true, tested: true })],
        { ...asYuki, hash: '#setup', page: BUILT_PAGE, crypto: true }) },
    { hash: '#setup', sel: '[data-site-page]', card: () => sitesTab([LOGIN_OK]) },
    { hash: '#setup-site-' + LOGIN_OK.id, sel: '[data-site-remove]', card: () => sitesTab([LOGIN_OK], '#setup-site-' + LOGIN_OK.id) },
    // The services list is #setup-ponto's page; its card sits on #setup.
    { hash: '#setup-ponto', sel: '[data-ponto-page]', card: () => pontoCard('#setup-ponto', { connections: [pontoConn()] }) },
    { hash: '#setup-ponto', sel: '[data-ssh-new]', card: () => pontoCard('#setup-ponto') },
    // **Browse & search** (#1829): its own wire, which carries the list's.
    { hash: '#setup-ponto-browse', sel: '[data-ssh-new]', card: () => pontoCard('#setup-ponto-browse') },
    // **The new SSH server's Scan**: `wireSsh`, on the screen the entry draws.
    { hash: '#setup-ssh-new', sel: '[data-ssh-scan]', card: () => pontoCard('#setup-ssh-new') },
    // **The services card on Setup's own screen** (the ponto entry's other
    // `alsoWired`): its SSH rows are the same wire.
    // **An SSH connection's row**: the services card draws it once one is
    // connected, as its own line beside the services'.
    { hash: '#setup', sel: '[data-ssh-page]', card: () => pontoCard('#setup', { connections: [sshConn()] }) },
    // A Ponto connection's page, and the SSH page: each a wired entry's own.
    { hash: '#setup-ponto-row-linear', sel: '[data-ponto-save]',
      card: () => pontoCard('#setup-ponto-row-linear', { connections: [pontoConn()] }) },
    { hash: '#setup-ssh-row-home', sel: '[data-ssh-groups]',
      card: () => pontoCard('#setup-ssh-row-home', { connections: [sshConn()] }) },
  ];
  // **The drawn hashes are exactly DRAW_HASHES**, which the coverage check
  // reads: neither list can drift from the other.
  // **As sets**: `want` may draw one screen twice (Setup's card carries the
  // ring's row and its own), so the comparison is of the screens, not rows.
  const drawn = new Set(want.map((w) => w.hash));
  assert.deepEqual([...drawn].sort(), [...DRAW_HASHES].sort(),
    'the buttons test draws ' + JSON.stringify([...drawn].sort()) + ', DRAW_HASHES is '
    + JSON.stringify([...DRAW_HASHES].sort()));
  for (const w of want) {
    const r = w.card();
    r.text();
    const btn = r.el('list').querySelectorAll(w.sel)[0];
    assert.ok(btn, w.hash + ' drew no ' + w.sel);
    assert.equal(typeof btn.onclick, 'function', w.hash + ': ' + w.sel + ' has no onclick');
  }
  // **And the ring's page is `wirePebble`'s**: its acts and its agent pick
  // are the moved block, on the screen its entry draws.
  const ring = loadCard([facts([], yukisSeat), ringFacts({ on: true, tested: true })],
    { ...asYuki, hash: '#setup-pebble', page: BUILT_PAGE, crypto: true });
  ring.text();
  for (const sel of ['[data-pebble-act]', '[data-pebble-agent]']) {
    const b = ring.el('list').querySelectorAll(sel)[0];
    assert.ok(b && typeof b.onclick === 'function', '#setup-pebble: ' + sel + ' has no onclick');
  }
  // **A second wire runs on a screen that carries another screen's buttons**:
  // Setup's own screen has the ring's row (the pebble entry's `alsoWired`).
  const setup = loadCard([facts([], yukisSeat), ringFacts({ on: true, tested: true })],
    { ...asYuki, hash: '#setup', page: BUILT_PAGE, crypto: true });
  setup.text();
  const row = setup.el('list').querySelectorAll('[data-pebble-act]')[0];
  assert.ok(row && typeof row.onclick === 'function', '#setup: the ring row has no onclick');
});
