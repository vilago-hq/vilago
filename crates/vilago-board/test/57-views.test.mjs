// The tasks app's tests for the screens Preact draws (#1869 PR 1): Setup's
// front page and its Tools page, the blocks they're built from
// (app/parts/12-blocks.js), and the swap between them and the string
// screens in the same box. PLAN.md §4 and §6.
import test from 'node:test';
import assert from 'node:assert/strict';
import { unescape, go, press, pontoCard, pontoConn, pontoFacts, typeIn, githubConn, payloads, HEX } from './harness.mjs';

const H = '<img src=x onerror=alert(1)>" data-evil="1';
const TOOLS = {
  approved: [{ tool: 'lintr', spec: 'aqua:lintr', version: '1.2.0' }],
  harness: [{ name: 'git', why: 'commits for your agents' }],
  backends: ['aqua', 'github'],
  registry: 'aquaproj.github.io',
};
const setupCard = (hash, over = {}) => pontoCard(hash, { connections: [pontoConn()], tools: TOOLS, ...over });
const count = (t, s) => t.split(s).length - 1;
// Pebble's page: the last Setup screen drawn as a string, until #1869 step
// 8, so the one the swaps go to (Add OpenRouter was until PR 4b-2, Replace
// the key before PR 4a, and Add Claude before PR 4b-1).
const RING = '<button class="back" data-go="setup">‹ Setup</button><div class="flowname">Pebble Index</div>';
// Whether Preact holds the list (`showView`), by the page's own record.
const held = (run) => run.ev('VIEWS.has(document.getElementById("list"))');

test("Setup's front page and its Tools page are drawn by Preact, with no innerHTML write to their box", () => {
  const run = setupCard('#setup');
  const list = run.el('list');
  let t = unescape(run.text());
  assert.ok(t.includes('AI providers') && t.includes('Connections') && t.includes('2 tools installed'), t);
  assert.equal(list.writes, 0, 'the front page was written as markup');
  assert.ok(list.childNodes.length > 10, 'Preact drew it: ' + list.childNodes.length);
  // Its rows' hooks are the string page's, so a tap goes where it went.
  press(run, '[data-setup-open]', (b) => b.dataset.setupOpen === 'tools');
  assert.equal(run.location.hash, '#setup-tools');
  t = unescape(run.text());
  assert.ok(t.includes('<div class="flowname">Tools</div>') && t.includes('lintr') && t.includes('aqua:lintr · 1.2.0') &&
    t.includes("the harness's own · commits for your agents") && t.includes('It installs from aqua or github') &&
    t.includes("Look up a tool's name at aquaproj.github.io"), t);
  assert.equal(list.writes, 0, 'the Tools page was written as markup');
  press(run, '[data-go]', (b) => b.dataset.go === 'setup');
  assert.equal(run.location.hash, '#setup');
  assert.equal(count(run.text(), 'AI providers'), 1);
  assert.equal(list.writes, 0);
});

// **No screen is a string any more** (#1869 step 8): the ring's page, the
// last one, swaps both ways with Setup's front page and on to Work, each
// alone in the box and none written as markup.
test("the ring's page and Setup's front page swap both ways, then Work and Tools, each drawn alone in the box", () => {
  const run = setupCard('#setup-pebble');
  const list = run.el('list');
  run.text();
  assert.equal(held(run), true, "Pebble's page is Preact's");
  let t = go(run, 'setup');
  assert.equal(count(t, 'AI providers'), 1, t);
  assert.ok(!list.innerHTML.includes(RING) && list.childNodes.length > 0, list.innerHTML);
  t = go(run, 'setup-pebble');
  assert.ok(t.includes(RING) && !t.includes('AI providers'), t);
  t = go(run, 'setup');
  assert.equal(count(t, 'AI providers'), 1, t);
  assert.ok(!t.includes(RING), t);
  t = go(run, 'work');
  assert.ok(!t.includes('data-setup-open'), t);
  t = go(run, 'setup-tools');
  assert.ok(t.includes('lintr') && count(t, '<div class="flowname">Tools</div>') === 1, t);
  assert.equal(held(run), true);
  assert.equal(list.writes, 0, 'written as markup');
});

test("the front page's rows keep today's words, order and hooks", () => {
  const run = setupCard('#setup', {
    connections: [pontoConn(), { kind: 'gmail', id: 'g1', account: 'yuki@example.com', main: true },
      { kind: 'gmail', id: 'g2', account: 'work@example.com' }],
  });
  const t = unescape(run.text());
  const order = ['AI providers', 'data-setup-open="claude"', 'data-setup-open="codex"', 'data-setup-open="openrouter"',
    'data-setup-open="ollama"', 'Connections', 'Mail &amp; Calendar', 'data-setup-open="site"',
    'data-ponto-page="linear"', 'data-setup-open="ponto-browse"', 'data-setup-open="bluesky"', '>Tools</div>',
    'data-setup-open="tools"'].map((s) => [s, t.indexOf(s.replace('&amp;', '&'))]);
  for (const [s, at] of order) assert.ok(at >= 0, s + ' in ' + t);
  for (let i = 1; i < order.length; i++) assert.ok(order[i][1] > order[i - 1][1], order[i][0] + ' after ' + order[i - 1][0]);
  // A service's row has its name in `.name`, as every other row (j8's note
  // on #1880).
  assert.ok(t.includes('<button class="acctrow" data-ponto-page="linear"><span class="main"><span class="name">Linear</span>'), t);
  // Two mail accounts: a radio each, the main one ticked and tagged.
  const radios = run.el('list').querySelectorAll('[data-main]');
  // `checked` is the radio's property, as Preact sets it in a browser.
  assert.deepEqual(radios.map((r) => [r.attrs.name, r.dataset.account, r.checked, r.attrs['aria-label']]), [
    ['main-mail', 'g1', true, 'Make yuki@example.com your main account'],
    ['main-mail', 'g2', false, 'Make work@example.com your main account']]);
  assert.ok(t.includes('<span class="main">yuki@example.com<span class="tag">Main</span></span>' +
    '<button class="small" data-disconnect="gmail" data-account="g1">Disconnect</button>'), t);
});

test("what an agent or a service can name stays text on the screens Preact draws", () => {
  const run = setupCard('#setup', {
    connections: [pontoConn({ name: H }),
      { kind: 'site', id: 'ab12', site: H, account: H, state: 'logged-in' },
      { kind: 'gmail', id: 'g1', account: H, main: true }, { kind: 'icloud', id: 'i1', account: H },
      { kind: 'bluesky', id: 'b1', account: H, main: true }, { kind: 'bluesky', id: 'b2', account: 'two' }],
    tools: { approved: [{ tool: H, spec: H, version: H }], harness: [{ name: H, why: H }], backends: [H], registry: H },
  });
  for (const hash of ['setup', 'setup-tools']) {
    const t = go(run, hash);
    assert.ok(t.includes('&lt;img src=x onerror=alert(1)&gt;&quot; data-evil=&quot;1'), hash + ': ' + t);
    assert.ok(!t.includes('<img') && !t.includes(' data-evil="1"'), hash + ': ' + t);
  }
});

// **A fact that isn't a string is drawn as text** (j2's review of #1885):
// `esc()` coerced every value; Preact takes an object as a node, writes its
// own fields onto it, and the facts can't be written out again after.
test("a login's site or an account that isn't a string is drawn as text, and the facts stay as they came", () => {
  const odd = { kind: 'site', id: 'ab12', site: { x: 1 }, account: 'me', state: 'logged-in' };
  const run = setupCard('#setup', { connections: [pontoConn(), odd] });
  const t = run.text();
  assert.ok(t.includes('<button class="acctrow" data-site-page="ab12"><span class="main"><span>[object Object]'), t);
  const facts = run.ev('JSON.stringify(ACS.facts.connections.find((c) => c.kind === "site"))');
  assert.deepEqual(JSON.parse(facts), odd);
});

// **The Claude row keys on its provider's name** (j2's review of #1885), as
// it did before Preact drew it: one with no name is still to add.
test("a Claude provider with no name leaves the Claude row as Add", () => {
  const t = unescape(setupCard('#setup', { providers: [{ kind: 'claude-code', whose: 'yours', works: true }] }).text());
  const row = t.slice(t.indexOf('<span class="name">Claude</span>'), t.indexOf('data-setup-open="claude"') + 40);
  assert.ok(row.includes('<span class="line">your subscription</span>') && row.includes('data-setup-open="claude">Add<'), row);
  assert.ok(!t.includes('undefined'), t);
});

// **One site tag** (j2's review of #1885): Setup's front page and the
// login's own page draw it with one block, from one place, so the two
// can't drift.
test("a login's tag on Setup's front page is the one its own page shows", () => {
  const TAGS = { 'logged-in': '<span class="tag">Logged in</span>', 'cant-log-in': '<span class="tag warn">Can’t log in</span>',
    refused: '<span class="tag warn">Needs a new password</span>', new: '' };
  for (const l of [{ state: 'logged-in' }, { state: 'cant-log-in' }, { state: 'cant-log-in', refused: true }, { state: 'new' }]) {
    const login = { kind: 'site', id: 'ab12', site: 'example.com', account: 'me', ...l };
    const run = setupCard('#setup', { connections: [pontoConn(), login] });
    const tag = TAGS[l.refused ? 'refused' : l.state];
    let t = run.text();
    assert.ok(t.includes('<span>example.com' + tag + '</span>'), l.state + ': ' + tag + ' in ' + t);
    t = go(run, 'setup-site-ab12');
    assert.ok(t.includes('<h2>example.com' + tag + '</h2>'), l.state + ': ' + tag + ' in ' + t);
  }
});

// ---- PR 2 (#1869): Browse & search, a category's list, Connect a service
// and a service's ways in, drawn by Preact. ----
const CATS = [{ id: 'work_docs', name: 'Work & docs' }, { id: 'developer', name: 'Developer' }];
const svc = (id, name, category, over = {}) => ({ id, name, about: name + "'s own words.", hosts: [], env: ['X_TOKEN'],
  placeholder: 'vilago-secret:' + id, key_page: 'https://example.com/keys', key_how: 'Make one.', terms: 'Checked.',
  asks_private_host: false, linked: false, category, ...over });
const BROWSE = {
  ponto_categories: CATS, ponto_web_search: true,
  catalog: [svc('linear', 'Linear', 'developer'), svc('notion', 'Notion', 'work_docs'),
    svc('airtable', 'Airtable', 'work_docs'), svc('airtable-mcp', 'Airtable MCP', 'work_docs', { row_of: 'airtable' })],
  connections: [pontoConn()],
};
const browseCard = (hash, over = {}) => pontoCard(hash, { ...BROWSE, ...over });
const PR2_SCREENS = [
  ['setup-ponto-browse', '<div class="flowname">Browse &amp; search services</div>'],
  ['setup-ponto-cat-work_docs', '<div class="flowname">Work &amp; docs</div>'],
  ['setup-ponto', '<div class="flowname">Connect a service</div>'],
  ['setup-ponto-ways-airtable', 'You can connect Airtable in 2 ways.'],
];

test('Browse & search, a category, Connect a service and its ways are drawn by Preact, with no innerHTML write to the box', () => {
  for (const [hash, says] of PR2_SCREENS) {
    const run = browseCard('#' + hash);
    const t = run.text();
    assert.ok(t.includes(says), hash + ': ' + t);
    assert.equal(run.el('list').writes, 0, hash + ' was written as markup');
    assert.equal(held(run), true, hash);
  }
  // Typed, and a link: still Preact's, still no markup written.
  const run = browseCard('#setup-ponto-browse');
  typeIn(run, 'data-pontoq', 'air');
  assert.ok(run.text().includes('Ready to connect') && run.text().includes('Airtable and Airtable MCP'), run.text());
  typeIn(run, 'data-pontoq', 'https://docs.example.com/api');
  assert.ok(unescape(run.text()).includes('Check docs.example.com'), run.text());
  assert.equal(run.el('list').writes, 0);
});

test("each of PR 2's screens swaps both ways: with Setup's front page, Preact to Preact, and with the ring's page", () => {
  for (const [hash, says] of PR2_SCREENS) {
    const run = browseCard('#' + hash);
    run.text();
    // To the front page and back: Preact to Preact, each alone.
    let t = go(run, 'setup');
    assert.equal(count(t, 'AI providers'), 1, hash + ': ' + t);
    assert.ok(!t.includes(says), hash + ': ' + t);
    t = go(run, hash);
    assert.ok(t.includes(says) && !t.includes('AI providers'), hash + ': ' + t);
    // On to the ring's page, Preact's too since #1869 step 8.
    t = go(run, 'setup-pebble');
    assert.ok(t.includes(RING) && !t.includes(says), hash + ': ' + t);
    assert.equal(held(run), true, hash);
    // And back: Preact draws it afresh, once.
    t = go(run, hash);
    assert.equal(count(t, says), 1, hash + ': ' + t);
    assert.equal(held(run), true, hash);
  }
  // A connected row's Open, tapped: to its page, Preact's too since PR 3.
  const run = browseCard('#setup-ponto-cat-developer');
  press(run, '[data-ponto-page]', (b) => b.dataset.pontoPage === 'linear');
  assert.equal(run.location.hash, '#setup-ponto-row-linear');
  assert.ok(run.text().includes('data-ponto-rule'), run.text());
  assert.equal(held(run), true);
});

test("what the catalog says on PR 2's screens is text: a service's name, its about and its category", () => {
  const bad = { ...BROWSE, ponto_categories: [{ id: 'work_docs', name: H }, CATS[1]],
    catalog: [svc('evil', H, 'work_docs', { about: H }), svc('evil-2', H + ' 2', 'work_docs', { row_of: 'evil', about: H }),
      ...BROWSE.catalog],
    ponto_drafts: [], ponto_local_catalog: [{ id: 'loc', name: H, about: H, package: 'npm:x', settings: [], hosts: [],
      header: null, linked: false, category: 'work_docs' }] };
  const run = pontoCard('#setup-ponto-browse', bad);
  const seen = [];
  for (const hash of ['setup-ponto-browse', 'setup-ponto-cat-work_docs', 'setup-ponto', 'setup-ponto-ways-evil']) {
    seen.push([hash, go(run, hash)]);
  }
  go(run, 'setup-ponto-browse');
  typeIn(run, 'data-pontoq', 'img');
  seen.push(['typed', run.text()]);
  for (const [hash, t] of seen) {
    assert.ok(t.includes('&lt;img src=x onerror=alert(1)&gt;&quot; data-evil=&quot;1'), hash + ': ' + t);
    assert.ok(!t.includes('<img') && !t.includes(' data-evil="1"'), hash + ': ' + t);
  }
});

test('the search box keeps every character and its caret while it types, with redraws in between', () => {
  const run = browseCard('#setup-ponto-browse');
  run.text();
  const box = run.el('list').querySelectorAll('[data-pontoq]')[0];
  box.focus();
  let typed = '';
  for (const ch of 'airtab') {
    typed += ch;
    // A key: the field's value and caret move, and its input event redraws.
    box.value = typed;
    box.selectionStart = box.selectionEnd = typed.length;
    box.oninput();
    // Facts arrive mid-word, and redraw the page again.
    run.arrive(pontoFacts({ ...BROWSE }));
    run.text();
    const now = run.el('list').querySelectorAll('[data-pontoq]')[0];
    assert.equal(now, box, 'the same box after "' + typed + '"');
    assert.equal(now.value, typed);
    assert.equal([now.selectionStart, now.selectionEnd].join(), [typed.length, typed.length].join(), typed);
    assert.equal(run.focused(), box, 'still focused after "' + typed + '"');
  }
  assert.ok(unescape(run.text()).includes('Airtable and Airtable MCP') && !run.text().includes('Notion'), run.text());
  // A caret moved back, and a letter typed there.
  box.value = 'aiXrtab';
  box.selectionStart = box.selectionEnd = 3;
  box.oninput();
  run.text();
  assert.equal(box.value, 'aiXrtab');
  assert.equal(box.selectionStart, 3);
});

// ---- PR 3 (#1869): a connection's page, its key's move, and a shared
// connection's page, drawn by Preact. ----
const AGENTS = [{ agent: 'j1', name: 'Unu - j1' }, { agent: 'j2', name: 'Du - j2' }];
const MOVES = { pin: 'p1', from: { goes: ['api.linear.app'], hosts: ['api.linear.app'] },
  to: { goes: ['api.linear.com'], hosts: ['api.linear.com'] } };
const SHARE = (over = {}) => ({ kind: 'ponto', id: 'brave-search', account: 'Brave Search', shared: true, by: 'Yuki',
  rule: 'read_only', groups: false, hosts: ['api.search.brave.com'], linked_at: 1793400000, ...over });
const connCard = (hash, over = {}) => pontoCard(hash, { connections: [githubConn({ agents: null }),
  pontoConn({ agents: null, moves: MOVES })], agents: AGENTS,
  ponto_shared: [SHARE({ calls_by_person: [{ person: 'Mia', count: 3, last_at: 1793401000 }] })], ...over });
const PR3_SCREENS = [
  ['setup-ponto-row-github', '<h2>GitHub</h2>'],
  ['setup-ponto-row-linear', 'It keeps going where it goes now until you OK it here.'],
  ['setup-ponto-shared-brave-search', 'Shared with everyone on this vilago'],
];

test("a connection's page, its key's move and a shared connection's page are drawn by Preact, with no innerHTML write", () => {
  for (const [hash, says] of PR3_SCREENS) {
    const run = connCard('#' + hash);
    const t = unescape(run.text());
    assert.ok(t.includes(says), hash + ': ' + t);
    assert.equal(run.el('list').writes, 0, hash + ' was written as markup');
    assert.equal(held(run), true, hash);
  }
  // Someone else's shared one, and one that's gone.
  for (const [over, hash, says] of [[{ ponto_shared: [SHARE()] }, 'setup-ponto-shared-brave-search', 'Shared by Yuki · their key and plan'],
    [{}, 'setup-ponto-row-gone', "This connection isn't here any more."]]) {
    const run = connCard('#' + hash, over);
    assert.ok(unescape(run.text()).includes(says), hash + ': ' + run.text());
    assert.equal(run.el('list').writes, 0, hash);
  }
});

test("a connection's page swaps both ways: with Setup's front page, Browse & search and the ring's page", () => {
  for (const [hash, says] of PR3_SCREENS) {
    const run = connCard('#' + hash);
    run.text();
    for (const [other, mark] of [['setup', 'AI providers'], ['setup-ponto-browse', 'data-pontoq']]) {
      let t = unescape(go(run, other));
      assert.ok(t.includes(mark) && !t.includes(says), hash + ' to ' + other + ': ' + t);
      assert.equal(held(run), true);
      t = unescape(go(run, hash));
      assert.equal(count(t, says), 1, hash + ' back: ' + t);
    }
    let t = go(run, 'setup-pebble');
    assert.ok(t.includes(RING) && !unescape(t).includes(says), hash + ': ' + t);
    assert.equal(held(run), true, hash);
    t = unescape(go(run, hash));
    assert.equal(count(t, says), 1, hash + ': ' + t);
    assert.equal(held(run), true, hash);
  }
});

test("a switch tap redraws in place: the same switch, Advanced still open, and ponto.agents sent as today", () => {
  const run = connCard('#setup-ponto-row-github');
  run.text();
  const fold = run.el('list').querySelectorAll('[data-fold]').find((d) => d.dataset.fold === 'ponto-use-advanced-github');
  fold.open = true;
  fold.ontoggle();
  const sw = run.el('list').querySelectorAll('[data-ponto-use]').find((b) => b.dataset.pontoUse === 'j2');
  assert.equal(sw.attrs['aria-checked'], 'true');
  press(run, '[data-ponto-use]', (b) => b.dataset.pontoUse === 'j2');
  const now = run.el('list').querySelectorAll('[data-ponto-use]').find((b) => b.dataset.pontoUse === 'j2');
  assert.equal(now, sw, 'the same switch');
  assert.equal(now.attrs['aria-checked'], 'false');
  assert.equal(now.disabled, true, 'off while it saves');
  assert.equal(run.el('list').querySelectorAll('[data-fold]').find((d) => d.dataset.fold === 'ponto-use-advanced-github'), fold);
  assert.equal(fold.open, true, 'Advanced stays open');
  const sent = payloads(run.sent).filter((p) => p.kind === 'ponto.agents');
  assert.deepEqual({ ...sent[0], request: 'r' }, { v: 1, kind: 'ponto.agents', request: 'r', id: 'github', agents: ['j1'] });
  // A rule tapped redraws in place too.
  const rule = run.el('list').querySelectorAll('[data-ponto-rule]').find((b) => b.dataset.pontoRule === 'read_only');
  press(run, '[data-ponto-rule]', (b) => b.dataset.pontoRule === 'read_only');
  assert.equal(run.el('list').querySelectorAll('[data-ponto-rule]').find((b) => b.dataset.pontoRule === 'read_only'), rule);
  assert.equal(rule.attrs['aria-pressed'], 'true');
  assert.equal(run.el('list').writes, 0);
});

test("what a connection, a service or an agent can name stays text on a connection's page and a shared one's", () => {
  const evil = [{ agent: 'j1', name: H }, AGENTS[1]];
  const call = { at: 1793401000, agent: 'j1', by: 'agent', method: 'GET', host: 'api.github.com', path: '/' + H, status: 200,
    what: 'sent' };
  const run = pontoCard('#setup-ponto-row-github', {
    connections: [githubConn({ agents: null, account: H, signed_in_as: H, hosts: [H], granted: [H, 'x'.repeat(256)],
      calls: [call], always: [{ id: 'a1', agent: 'j1', route: 'POST ' + H, at: 1793400000 }] })],
    agents: evil, ponto_shared: [SHARE({ account: H, hosts: [H], calls_by_person: [{ person: H, count: 1 }], calls: [call] })] });
  for (const hash of ['setup-ponto-row-github', 'setup-ponto-shared-brave-search']) {
    const t = go(run, hash);
    assert.ok(t.includes('&lt;img src=x onerror=alert(1)&gt;&quot; data-evil=&quot;1'), hash + ': ' + t);
    assert.ok(!t.includes('<img') && !t.includes(' data-evil="1"'), hash + ': ' + t);
  }
  // The scopes, every one escaped, a 256-byte one with no space included.
  const t = go(run, 'setup-ponto-row-github');
  assert.ok(t.includes('<p class="hint granted">2 permissions: &lt;img') && t.includes('x'.repeat(256) + '</p>'), t);
});

// **Another connection's page starts afresh** (#1869 PR 3): Advanced opened
// by hand on one connection's page isn't open on the next one's, as the
// string page drew each anew.
test("Advanced opened by hand on one connection's page is shut on the next one's", () => {
  const run = connCard('#setup-ponto-row-github');
  run.text();
  const fold = (id) => run.el('list').querySelectorAll('[data-fold]').find((d) => d.dataset.fold === 'ponto-use-advanced-' + id);
  const github = fold('github');
  github.open = true;
  github.ontoggle();
  go(run, 'setup-ponto-row-linear');
  assert.ok(fold('linear'), run.text());
  assert.notEqual(fold('linear'), github, 'a fold of its own');
  assert.equal(fold('linear').open, false, 'shut: ' + run.text());
  go(run, 'setup-ponto-row-github');
  assert.equal(fold('github').open, true, 'and GitHub\'s is open again, as it was left');
});

// **A use switch tapped, answered, and tapped again sends one each time**
// (j2's review of #1889): never two for one tap.
test('a use switch tapped, answered and tapped again sends exactly one ponto.agents a tap', () => {
  const run = connCard('#setup-ponto-row-github');
  run.text();
  const tap = () => press(run, '[data-ponto-use]', (b) => b.dataset.pontoUse === 'j2');
  tap();
  tap();
  let sent = payloads(run.sent).filter((p) => p.kind === 'ponto.agents');
  assert.equal(sent.length, 1, 'one while it saves');
  run.arrive({ ...HEX.ponto_result, request: sent[0].request, id: 'github' });
  run.arrive(pontoFacts({ connections: [githubConn({ agents: ['j1'] }), pontoConn({ agents: null, moves: MOVES })], agents: AGENTS }));
  run.text();
  tap();
  sent = payloads(run.sent).filter((p) => p.kind === 'ponto.agents');
  assert.equal(sent.length, 2, 'one more, for the second tap');
  assert.deepEqual(sent[1].agents, null, 'every agent again');
});

// **More of what a service or the harness can say, as text** (j2's review of
// #1889): whose a shared one is, an MCP server's tools, a key's move, a
// local server's reads and its deprecation, and what the harness said.
test("a shared one's sharer, an MCP tool, a move, reads, a deprecation and the harness's words are text", () => {
  const local = { program: 'x', reads: [{ route: 'POST ' + H }], deprecated: H, updates: true, version: '1', looked_at: 1 };
  const mcp = { url: 'https://mcp.example.com/mcp', tools: [{ name: H, about: H, read_only: true }], tools_count: 1,
    listed_at: 1793400000 };
  const run = pontoCard('#setup-ponto-row-github', {
    connections: [githubConn({ agents: null, mcp, local, moves: { pin: 'p', from: { goes: [H], hosts: [H] }, to: { goes: [H], hosts: [H] } } })],
    agents: AGENTS, ponto_shared: [SHARE({ by: H })] });
  const pages = [go(run, 'setup-ponto-row-github')];
  // What the harness says, refused.
  press(run, '[data-ponto-use]', (b) => b.dataset.pontoUse === 'j2');
  const sent = payloads(run.sent).filter((p) => p.kind === 'ponto.agents');
  run.arrive({ ...HEX.ponto_result, request: sent[0].request, id: 'github', ok: false, said: H });
  pages.push(run.text());
  pages.push(go(run, 'setup-ponto-shared-brave-search'));
  for (const t of pages) {
    assert.ok(t.includes('&lt;img src=x onerror=alert(1)&gt;'), t);
    assert.ok(!t.includes('<img') && !t.includes(' data-evil="1"'), t);
  }
  const t = unescape(pages[0]);
  for (const s of ['Read-only, by its own mark: ' + H, 'It reaches: ' + H, "Its maintainers deprecated 1 on npm: “" + H]) {
    assert.ok(t.includes(s), s + ' in ' + t);
  }
});
