// The tasks app's tests for app/parts/47-ponto-connection.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { here, EX, HEX, unescape } from './harness.mjs';
import { row, facts, scopes, press } from './harness.mjs';
import { opened, typeKey, submitKey, field } from './harness.mjs';
import { shows, PONTO_LINEAR, pontoConn, pontoFacts } from './harness.mjs';
import { pontoCard, LINEAR_KEY, sentOf, keysOf } from './harness.mjs';
import { toPontoPaste, mcpConn, PONTO_GITHUB, githubConn } from './harness.mjs';
import { typeIn } from './harness.mjs';
import { path } from './harness.mjs';
import { foldedAt, go } from './harness.mjs';
// **What its person granted it** (t4306): a signed-in connection's page lists
// its grant's scopes, every one, with how to grant fewer; a pasted key's page,
// or one with none, has no such section; each scope is escaped.
test("A signed-in connection's page lists what its person granted it", () => {
  const many = ['offline_access', 'user:read', 'account:read']
    .concat(Array.from({ length: 400 }, (_, i) => 'product-' + String(i).padStart(3, '0') + '.write'));
  const cf = (granted) => pontoConn({ id: 'cloudflare', account: 'Cloudflare', signed_in_as: null, origin: 'by_hand',
    engine: 'code_with_pkce', hosts: ['mcp.cloudflare.com'], env: [], placeholder: 'vilago-secret:cloudflare',
    terms_checked: false, granted });
  const page = (c) => pontoCard('#setup-ponto-row-cloudflare', { connections: [c] }).text();
  let t = unescape(page(cf(many)));
  assert.ok(t.includes('What you granted it') &&
    t.includes('403 permissions: offline_access, user:read, account:read, product-000.write, ') &&
    t.includes(', product-399.write</p>'), t);
  assert.ok(t.includes('As Cloudflare last said. To grant fewer, sign in again and agree to fewer on its page.'), t);
  t = unescape(page(cf(['user:read', 'account:read'])));
  assert.ok(t.includes('2 permissions: user:read, account:read'), t);
  t = page(cf(['data:read_write']));
  assert.ok(t.includes('<p class="hint granted">data:read_write</p>'), t);
  for (const none of [[], null, undefined, 'user:read', [7, '']]) {
    t = page(cf(none));
    assert.ok(!t.includes('What you granted it'), JSON.stringify(none) + ': ' + t);
  }
  assert.ok(!pontoCard('#setup-ponto-row-linear', { connections: [pontoConn()] }).text().includes('What you granted it'));
  t = page(cf(['<b>all</b>', 'user:read']));
  assert.ok(t.includes('&lt;b&gt;all&lt;/b&gt;, user:read') && !t.includes('<b>all</b>'), t);
});
// **A waiting key move, from Setup** (#1831 part 3): the page shows old and
// new side by side before Replace the key, and its OK sends
// `ponto.accept_move` with the shown pin.
const MOVE = { from: { hosts: ['api.github.com'], goes: ['the Authorization header, as Bearer the key'] },
  to: { hosts: ['api.github.com', 'api.extra.example'], goes: ['the X-Elsewhere header, as the key'] },
  pin: '0123456789abcdef' };

test("A waiting move is drawn old and new side by side, before Replace the key", () => {
  const run = pontoCard('#setup-ponto-row-github', { connections: [githubConn({ moves: MOVE })] });
  const t = unescape(run.text());
  assert.ok(t.includes("vilago's service list would send"), t);
  assert.ok(t.includes("until you OK it here"), t);
  // The note itself never offers Replace the key: since #1846 it takes no waiting move.
  const note = t.slice(t.indexOf('class="note bad"'), t.indexOf("</div>", t.indexOf('class="note bad"')));
  assert.ok(note.includes("It keeps going where it goes now until you OK it here."), note);
  assert.ok(!note.includes("Replace"), note);
  assert.ok(t.includes('the Authorization header, as Bearer the key'), t);
  assert.ok(t.includes('the X-Elsewhere header, as the key'), t);
  assert.ok(t.includes('api.extra.example'), t);
  // Before the page's actions row (Replace the key sits there).
  assert.ok(t.indexOf('OK, move it') < t.indexOf('data-ponto-save'), t);
});

test("The move's OK sends ponto.accept_move with the shown pin, exact keys", () => {
  const run = pontoCard('#setup-ponto-row-github', { connections: [githubConn({ moves: MOVE })] });
  press(run, '[data-ponto-accept-move]');
  const sent = sentOf(run, 'ponto.accept_move');
  assert.equal(sent.length, 1, JSON.stringify(sent));
  assert.deepEqual(keysOf(sent[0]), ['id', 'kind', 'pin', 'request', 'v']);
  assert.equal(sent[0].id, 'github');
  assert.equal(sent[0].pin, MOVE.pin);
});

test("A move's success says Moved., and stays until the facts drop the move", () => {
  const run = pontoCard('#setup-ponto-row-github', { connections: [githubConn({ moves: MOVE })] });
  press(run, '[data-ponto-accept-move]');
  const [first] = sentOf(run, 'ponto.accept_move');
  run.arrive({ v: 1, kind: 'ponto.result', request: first.request, id: 'github', ok: true, said: '' });
  assert.ok(run.text().includes('Moved.'), run.text());
  // The facts still carry the move (they haven't arrived yet): the OK is
  // not drawn again, the pin is the same.
  const sent = sentOf(run, 'ponto.accept_move');
  assert.equal(sent.length, 1, 'no second send');
});

test("A move's refusal is said, and a move without moves draws nothing", () => {
  const run = pontoCard('#setup-ponto-row-github', { connections: [githubConn({ moves: MOVE })] });
  press(run, '[data-ponto-accept-move]');
  const [first] = sentOf(run, 'ponto.accept_move');
  run.arrive({ v: 1, kind: 'ponto.result', request: first.request, id: 'github', ok: false,
    said: "GitHub's list has changed since you looked: look again." });
  assert.ok(run.text().includes('has changed since you looked'), run.text());
  // Nothing waits: no move block at all.
  const quiet = pontoCard('#setup-ponto-row-github', { connections: [githubConn({ moves: null })] });
  assert.ok(!quiet.text().includes('OK, move it'), quiet.text());
});

// **A changed tool list, from Setup** (Ponto step 9c): said, and "Use its
// tools as listed now" sends `ponto.approve_tools` with the facts' pin,
// once, golden as the wire format's; refused, it says why and offers it
// again; approved, fresh facts end it.
test("An MCP server whose tools changed says so, and Use its tools as listed now sends their pin once", () => {
  const run = pontoCard('#setup-ponto-row-github-s-mcp-server', { connections: [mcpConn({ changed: true })] });
  let t = unescape(run.text());
  assert.ok(t.includes('Its server lists other tools than you approved, so your agents use none of them'), t);
  run.text();
  const b = run.el('list').querySelectorAll('[data-ponto-approve]')[0];
  b.onclick();
  b.onclick();
  let sent = sentOf(run, 'ponto.approve_tools');
  assert.equal(sent.length, 1, 'once');
  assert.deepEqual(keysOf(sent[0]), keysOf(HEX.ponto_approve_tools));
  assert.deepEqual({ ...sent[0], request: 'r' }, { ...HEX.ponto_approve_tools, request: 'r' });
  assert.ok(run.text().includes('Approving…'), run.text());
  run.arrive({ ...HEX.ponto_result, request: sent[0].request, id: 'github-s-mcp-server', ok: false,
    said: 'Not approved: it has listed other tools again since.' });
  t = unescape(run.text());
  assert.ok(t.includes('Not approved: it has listed other tools again since.') && t.includes('data-ponto-approve'), t);
  press(run, '[data-ponto-approve]');
  sent = sentOf(run, 'ponto.approve_tools');
  assert.equal(sent.length, 2);
  run.arrive({ ...HEX.ponto_result, request: sent[1].request, id: 'github-s-mcp-server' });
  assert.ok(run.text().includes('Approved.'), run.text());
  run.arrive(pontoFacts({ connections: [mcpConn()] }));
  t = unescape(run.text());
  assert.ok(!t.includes('other tools than you approved') && !t.includes('Approved.'), t);
});
// **A connection's latest calls** (#1399, Ponto step 8b): whose, where,
// how it came back and when, held and refused marked, every word escaped;
// one the page can't read is left out, and none is no section.
test("A connection's page lists its latest calls: whose, where, its status and when, held and refused marked", () => {
  const j1 = (EX.facts.agents.find((a) => a.agent === 'j1') || {}).name || 'j1';
  const at = Math.floor(Date.now() / 1000) - 60;
  const d = new Date(at * 1000);
  const hm = d.getHours() + ':' + String(d.getMinutes()).padStart(2, '0');
  const calls = [
    { at, agent: 'j1', by: 'agent', method: 'POST', host: 'api.linear.app', port: 443, path: '/graphql', status: 200,
      what: 'sent' },
    { at, agent: 'j1', by: 'agent', method: 'POST', host: 'api.linear.app', port: 443,
      path: '/repos/yuki/vilago/issues/12/comments/attachments', what: 'held' },
    { at, by: 'setup', method: 'GET', host: 'api.linear.app', port: 8443, path: '/<b>me</b>', status: 401, what: 'refused' },
    { at, by: 'mcp', method: 'POST', host: 'mcp.linear.app', port: 443, path: '/mcp', status: 202, what: 'sent' },
    { at, by: 'refresh', method: 'POST', host: 'api.linear.app', port: 443, path: '/oauth/token', status: 200, what: 'sent' },
    { at: 'soon', by: 'agent', method: 'GET', host: 'api.linear.app', path: '/x', what: 'sent' },
    { at, by: 'agent', method: 'GET', host: 'api.linear.app', path: '/y', what: 'lost' },
  ];
  const run = pontoCard('#setup-ponto-row-linear', { connections: [pontoConn({ calls })] });
  const raw = run.text();
  const t = unescape(raw);
  assert.ok(t.includes('Latest calls') && t.includes('Never what a call sent.'), t);
  assert.ok(t.includes(j1 + ' · POST api.linear.app/graphql</span><span class="line">200 · ' + hm), t);
  assert.ok(t.includes(j1 + ' · POST api.linear.app/repos/…/attachments') &&
    t.includes('<span class="tag warn">held for your yes</span> · ' + hm), t);
  assert.ok(raw.includes("Setup&#39;s check · GET api.linear.app:8443/&lt;b&gt;me&lt;/b&gt;") &&
    !raw.includes('<b>me</b>'), raw);
  assert.ok(t.includes('<span class="tag warn">refused</span> 401 · ' + hm), t);
  assert.ok(t.includes("vilago's MCP client · POST mcp.linear.app/mcp"), t);
  assert.ok(t.includes('vilago, keeping your sign-in · POST api.linear.app/oauth/token</span><span class="line">200'), t);
  assert.equal((t.match(/class="tag warn"/g) || []).length, 2, 'held and refused alone are marked');
  assert.ok(!t.includes('/x<') && !t.includes('/y<'), 'one it cannot read is left out: ' + t);
  assert.ok(t.indexOf('Latest calls') > t.indexOf('What agents may do'), 'below its rules: ' + t);
  for (const none of [pontoConn(), pontoConn({ calls: [] })]) {
    const r = pontoCard('#setup-ponto-row-linear', { connections: [none] });
    assert.ok(!r.text().includes('Latest calls'), r.text());
  }
});
// **A connection's page offers signing in** where its entry does: again for
// one signed in, instead of a key for one with a pasted key; neither for
// one whose entry has no sign-in. Again keeps its rules: the flow is one
// step, and ends on its page.
test("A connection's page signs it in again, or instead of a key, where its entry signs in", () => {
  let t = unescape(pontoCard('#setup-ponto-row-github', { catalog: [PONTO_GITHUB], connections: [githubConn()] }).text());
  assert.ok(t.includes('Sign in again') && !t.includes('Replace the key'), t);
  t = unescape(pontoCard('#setup-ponto-row-github',
    { catalog: [PONTO_GITHUB], connections: [githubConn({ engine: 'token' })] }).text());
  assert.ok(t.includes('Sign in instead of a key') && t.includes('Replace the key'), t);
  t = unescape(pontoCard('#setup-ponto-row-linear', { connections: [pontoConn()] }).text());
  assert.ok(!t.includes('Sign in') && t.includes('Replace the key'), t);
  const run = pontoCard('#setup-ponto-row-github', { catalog: [PONTO_GITHUB], connections: [githubConn()] });
  press(run, '[data-setup-open]', (b) => b.dataset.setupOpen === 'ponto-signin-github');
  assert.equal(run.location.hash, '#setup-ponto-signin-github');
  t = unescape(run.text());
  assert.ok(t.includes('Sign in to GitHub again') && t.includes('Its rules stay as they are.'), t);
  press(run, '[data-ponto-signin]');
  const [sent] = sentOf(run, 'ponto.sign_in');
  assert.equal(sent.catalog, 'github');
  run.arrive({ ...HEX.ponto_code, request: sent.request });
  assert.ok(run.text().includes('WDJB-MJHT'), run.text());
  run.arrive({ ...HEX.ponto_result, request: sent.request, id: 'github', said: 'GitHub is signed in again as hiroyuki.' });
  t = unescape(run.text());
  assert.ok(t.includes('GitHub is signed in again as hiroyuki.') && !t.includes('What may your agents do'), t);
  press(run, '[data-ponto-quit]');
  assert.equal(run.location.hash, '#setup-ponto-row-github');
  // One that isn't connected any more, or whose entry has no sign-in here.
  const gone = pontoCard('#setup-ponto-signin-github', { catalog: [PONTO_GITHUB], connections: [] });
  assert.ok(unescape(gone.text()).includes("That connection isn't here any more"), gone.text());
  const none = pontoCard('#setup-ponto-signin-github',
    { catalog: [{ ...PONTO_GITHUB, signs_in: false }], connections: [githubConn()] });
  assert.ok(unescape(none.text()).includes("GitHub can't be signed in to here"), none.text());
});
// **No real key** (#1947; Yuki, 23 Nov: agents never hold a key): a
// connection's page has no section, switch or warning for giving an agent its
// key, whatever the facts say -- an old harness's `handed`, or `hands_in` --
// and sends no `ponto.hand_in`, since nothing on the page can.
test("A connection's page has no real key to give an agent", () => {
  const a = EX.facts.agents[0];
  const name = String(a.name || a.agent);
  for (const over of [{}, { handed: [a.agent], hands_in: true }, { hands_in: false }]) {
    const run = pontoCard('#setup-ponto-row-linear',
      { connections: [pontoConn(over)], agents: [...EX.facts.agents, { agent: 'e9', name: 'An envoy - e9', envoy: true }] });
    const t = unescape(run.text());
    assert.ok(t.includes('data-ponto-use="' + a.agent + '"'), 'its other switches are there: ' + t);
    for (const gone of ['The real key', 'the real key', 'data-ponto-hand', 'send it anywhere', 'terms keep its key off agents']) {
      assert.ok(!t.includes(gone), gone + ' in ' + t);
    }
    assert.ok(!t.includes('Give ' + name), t);
    assert.equal(sentOf(run, 'ponto.hand_in').length, 0);
  }
});
// **What a new key would add, said before it's taken** (deploy's note on
// #1377): on the connection's page above Replace the key, and on Replace's
// Paste step; and nothing when the catalog has added nothing.
test("A connection's page and Replace's Paste say the hosts a new key would add", () => {
  const added = 'Replacing the key also sends it to uploads.linear.app and files.linear.app: vilago has added them ' +
    'to Linear since you connected it.';
  const run = pontoCard('#setup-ponto-row-linear',
    { connections: [pontoConn({ hosts_on_replace: ['uploads.linear.app', 'files.linear.app'] })] });
  let t = unescape(run.text());
  assert.ok(t.includes(added), t);
  assert.ok(t.indexOf(added) < t.indexOf('Replace the key</button>'), 'said before the button: ' + t);
  t = unescape(press(run, '[data-setup-open]', (b) => b.dataset.setupOpen === 'ponto-key-linear'));
  assert.ok(t.includes('Paste a new key for Linear') && t.includes(added), t);
  // One host is "it"; none says nothing, and neither does a harness that
  // sends no field.
  const one = pontoCard('#setup-ponto-row-linear', { connections: [pontoConn({ hosts_on_replace: ['files.linear.app'] })] });
  assert.ok(unescape(one.text()).includes('sends it to files.linear.app: vilago has added it to Linear'), one.text());
  for (const c of [pontoConn({ hosts_on_replace: [] }), pontoConn()]) {
    const r = pontoCard('#setup-ponto-row-linear', { connections: [c] });
    assert.ok(!r.text().includes('Replacing the key also'), r.text());
    r.location.hash = '#setup-ponto-key-linear';
    r.fire('hashchange');
    assert.ok(!r.text().includes('Replacing the key also'), r.text());
  }
});
test('A key is plain ASCII, and is never kept: not in localStorage, not in the draft', () => {
  const storage = new Map();
  const run = pontoCard('#setup-ponto-add-linear', {}, { storage });
  toPontoPaste(run);
  const button = () => run.el('list').querySelectorAll('[data-setup-submit]')[0];
  typeKey(run, 'lin_api_ünicode');
  assert.equal(button().disabled, true);
  // The hint, as the page draws it (#1869 PR 4a).
  assert.ok(run.text().includes('<p class="hint" id="setup-count">A key is plain letters, digits and symbols</p>'), run.text());
  typeKey(run, LINEAR_KEY);
  assert.equal(button().disabled, false);
  submitKey(run);
  for (const [key, v] of storage) assert.ok(!v.includes(LINEAR_KEY), key + ': ' + v);
});
test("Nothing from the catalog or a connection reaches the markup, and a key page that isn't https isn't opened", () => {
  const evil = '<img src=x onerror=1>';
  const run = pontoCard('#setup-ponto', {
    connections: [pontoConn({ id: 'x', account: evil, signed_in_as: evil })],
    catalog: [{ ...PONTO_LINEAR, name: evil, about: evil, terms: evil, key_how: evil, key_page: 'javascript:alert(1)' }],
  });
  for (const hash of ['#setup', '#setup-ponto', '#setup-ponto-add-linear', '#setup-ponto-row-x']) {
    run.location.hash = hash;
    run.fire('hashchange');
    const t = run.text();
    assert.ok(!t.includes('<img src=x'), hash + ': ' + t);
  }
  run.location.hash = '#setup-ponto-add-linear';
  run.fire('hashchange');
  const t = press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make');
  assert.ok(!t.includes('data-ponto-keys'), 'no button to a page that isn\'t https: ' + t);
  assert.ok(t.includes('<button class="big" data-setupstep="paste">I already have a key'), t);
});

// **Which of the person's agents may use a connection** (#1708, the facts'
// `agents` and `ponto.agents`): a switch per agent of theirs, never an envoy,
// every one on with no list; off sends the rest; none goes while one is
// saving; a refusal is said and the switch goes back; fresh facts end it; on
// again for every one sends `null`.
test("A connection's page chooses which of the person's agents may use it", () => {
  const agents = [{ agent: 'j1', name: 'Unu - j1' }, { agent: 'j2', name: 'Du - j2' },
    { agent: 'e9', name: 'An envoy - e9', envoy: true }];
  const run = pontoCard('#setup-ponto-row-linear', { connections: [pontoConn({ agents: null })], agents });
  let t = unescape(run.text());
  for (const id of ['j1', 'j2']) {
    assert.ok(t.includes('data-ponto-use="' + id + '" role="switch" aria-checked="true"'), id + ': ' + t);
  }
  assert.ok(t.includes('Unu - j1 may use it') && !t.includes('data-ponto-use="e9"'), 'never an envoy: ' + t);
  const pick = (id) => (b) => b.dataset.pontoUse === id;
  t = unescape(press(run, '[data-ponto-use]', pick('j2')));
  let sent = sentOf(run, 'ponto.agents');
  assert.equal(sent.length, 1);
  assert.deepEqual({ ...sent[0], request: 'r' }, { v: 1, kind: 'ponto.agents', request: 'r', id: 'linear', agents: ['j1'] });
  assert.ok(t.includes('Saving…') && t.includes('data-ponto-use="j2" role="switch" aria-checked="false"'), t);
  press(run, '[data-ponto-use]', pick('j1'));
  assert.equal(sentOf(run, 'ponto.agents').length, 1, 'none while one is saving');
  run.arrive({ ...HEX.ponto_result, request: sent[0].request, id: 'linear', ok: false,
    said: "Not changed: j2 isn't one of your own agents." });
  t = unescape(run.text());
  assert.ok(t.includes("Not changed: j2 isn't one of your own agents.") &&
    t.includes('data-ponto-use="j2" role="switch" aria-checked="true"'), t);
  press(run, '[data-ponto-use]', pick('j2'));
  sent = sentOf(run, 'ponto.agents');
  assert.equal(sent.length, 2);
  run.arrive({ ...HEX.ponto_result, request: sent[1].request, id: 'linear' });
  run.arrive(pontoFacts({ connections: [pontoConn({ agents: ['j1'] })], agents }));
  t = unescape(run.text());
  assert.ok(t.includes('data-ponto-use="j2" role="switch" aria-checked="false"') && !t.includes('Saving…'), t);
  press(run, '[data-ponto-use]', pick('j2'));
  sent = sentOf(run, 'ponto.agents');
  assert.deepEqual({ ...sent[2], request: 'r' }, { v: 1, kind: 'ponto.agents', request: 'r', id: 'linear', agents: null });
});

// **A connection's page says what its agents call it, and who may use it**
// (#1748): its id first; then, above the switches, every agent, only those
// chosen, or none, as a warning.
test("A connection's page says its id and who may use it", () => {
  const agents = [{ agent: 'j1', name: 'Unu - j1' }, { agent: 'j2', name: 'Du - j2' },
    { agent: 'e9', name: 'An envoy - e9', envoy: true }];
  const page = (list) => unescape(pontoCard('#setup-ponto-row-linear',
    { connections: [pontoConn({ agents: list })], agents }).text());
  let t = page(null);
  assert.ok(t.includes('<dl class="facts"><dt>Your agents call it</dt><dd>linear</dd>'), t);
  assert.ok(t.includes('<p class="hint">Every agent of yours may use it.</p>'), t);
  assert.ok(page(['j1', 'j2']).includes('Every agent of yours may use it.'), 'every one named is every one');
  t = page(['j1']);
  assert.ok(t.includes('<p class="hint">Only Unu - j1 may use it.</p>'), t);
  t = page([]);
  assert.ok(t.includes('<p class="note bad">No agent of yours may use it.</p>'), t);
  assert.ok(t.indexOf('No agent of yours may use it.') < t.indexOf('data-ponto-use="j1"'), 'above the switches: ' + t);
});

// **Its per-agent switches under Advanced, closed** (#1878; Yuki, 22 Nov): the
// line that says who may use it stays in sight; the switches, in today's
// words, are in a fold headed Advanced that each connection's page starts
// with shut, and that stays open, once opened, as a switch redraws the page.
// The rules, the hosts and Disconnect stay where they were.
test("A connection's per-agent switches are under Advanced, closed until it's opened", () => {
  const agents = [{ agent: 'j1', name: 'Unu - j1' }, { agent: 'j2', name: 'Du - j2' }];
  const run = pontoCard('#setup-ponto-row-github',
    { connections: [githubConn({ agents: null }), pontoConn({ agents: null })], agents });
  let t = unescape(run.text());
  const at = (s) => { const i = t.indexOf(s); assert.ok(i >= 0, s + ' is not shown: ' + t); return i; };
  assert.ok(t.includes('<details class="donebox" data-fold="ponto-use-advanced-github"><summary><div class="sect">' +
    'Advanced</div></summary>'), 'closed: ' + t);
  for (const s of ['data-ponto-use="j1" role="switch" aria-checked="true"', 'data-ponto-use="j2"', 'Unu - j1 may use it',
    "An agent that's off can't use GitHub: it gets no key for it, not even a stand-in."]) {
    assert.ok(foldedAt(t, at(s)), s + ' is under Advanced: ' + t);
  }
  for (const s of ['Every agent of yours may use it.', 'What agents may do', '<dt>Your key goes to</dt>',
    'data-ponto-save="github"', 'data-ponto-unlink="github"']) {
    assert.ok(!foldedAt(t, at(s)), s + ' stays where it was: ' + t);
  }
  assert.ok(at('Every agent of yours may use it.') < at('<summary><div class="sect">Advanced'), 'the line above it: ' + t);
  // Opened, it stays open as a switch redraws the page.
  const fold = run.el('list').querySelectorAll('[data-fold]').find((d) => d.dataset.fold === 'ponto-use-advanced-github');
  fold.open = true;
  fold.ontoggle();
  t = unescape(press(run, '[data-ponto-use]', (b) => b.dataset.pontoUse === 'j2'));
  assert.ok(t.includes('data-fold="ponto-use-advanced-github" open><summary>'), 'kept open: ' + t);
  assert.deepEqual(sentOf(run, 'ponto.agents').map((p) => p.agents), [['j1']]);
  // Another connection's page starts with its own shut.
  t = unescape(go(run, 'setup-ponto-row-linear'));
  assert.ok(t.includes('data-fold="ponto-use-advanced-linear"><summary>'), t);
});

// **A connection shared with everyone on the vilago** (#1830, #1845's
// facts): `ponto_shared`, never a key. The operator's carries
// `calls_by_person`.
const SHARED = { kind: 'ponto', shared: true, by: 'Yuki', id: 'brave-search', account: 'Brave Search', about: 'Web search.',
  hosts: ['api.search.brave.com'], rule: 'read_and_change', groups: false, linked_at: 1793400000, own_wins: false,
  mcp: null, calls: [] };
const FOR_YUKI = { ...SHARED, calls_by_person: [{ person: 'Mia', count: 2, last_at: 1793400600 }] };
const BRAVE_LISTED = { id: 'brave-search', name: 'Brave Search', about: 'Web search.',
  package: 'npm:@brave/brave-search-mcp-server', settings: ['BRAVE_API_KEY={key}'], hosts: ['api.search.brave.com'],
  header: { name: 'X-Subscription-Token', template: '{}' }, linked: false, shareable: true, everyone: false };

test("The operator's shared page sends shared: true on its rules and Disconnect, and shows others' counts only", () => {
  const run = pontoCard('#setup-ponto-shared-brave-search', { ponto_shared: [FOR_YUKI] });
  let t = unescape(run.text());
  assert.ok(t.includes('Shared with everyone on this vilago') && t.includes('Mia') && t.includes('2 calls') &&
    t.includes('Never what they asked.') && t.includes('Disconnect ends it for everyone on this vilago'), t);
  press(run, '[data-ponto-rule]', (b) => b.dataset.pontoRule === 'read_only');
  press(run, '[data-ponto-shared-save]');
  const [rules] = sentOf(run, 'ponto.rules');
  assert.deepEqual({ ...rules, request: 'r' },
    { v: 1, kind: 'ponto.rules', request: 'r', id: 'brave-search', rule: 'read_only', groups: false, shared: true });
  // **Asked first** (j2's nit on #1858): one tap sends nothing, and says
  // whose agents lose it; Keep it goes back.
  assert.ok(!t.includes('data-ponto-shared-unlink'), 'no one-tap Disconnect: ' + t);
  t = unescape(press(run, '[data-ponto-shared-ask]'));
  assert.ok(t.includes("Disconnect Brave Search for everyone? Every person's agents here lose it, yours too, " +
    "Mia's among them. The harness forgets your key.") && t.includes('Keep it'), t);
  assert.equal(sentOf(run, 'ponto.unlink').length, 0, 'nothing sent on the first tap');
  t = unescape(press(run, '[data-ponto-shared-keep]'));
  assert.ok(!t.includes('data-ponto-shared-unlink') && t.includes('data-ponto-shared-ask'), t);
  assert.equal(sentOf(run, 'ponto.unlink').length, 0, 'nor on Keep it');
  press(run, '[data-ponto-shared-ask]');
  press(run, '[data-ponto-shared-unlink]');
  const [unlink, ...more] = sentOf(run, 'ponto.unlink');
  assert.equal(more.length, 0);
  assert.deepEqual({ ...unlink, request: 'r' }, { v: 1, kind: 'ponto.unlink', request: 'r', id: 'brave-search', shared: true });
  t = unescape(run.text());
  assert.ok(t.includes('Disconnecting, for everyone'), t);
});

test("Someone else's shared page has no key, rules or Disconnect, and has Use my own key instead", () => {
  const run = pontoCard('#setup-ponto-shared-brave-search', { ponto_shared: [SHARED], ponto_local_catalog: [BRAVE_LISTED] });
  const t = unescape(run.text());
  assert.ok(t.includes('Shared by Yuki · their key and plan') && t.includes('Use my own key instead') &&
    t.includes("yours is then used for your agents instead of Yuki's"), t);
  for (const none of ['data-ponto-rule', 'data-ponto-shared-save', 'data-ponto-shared-unlink', 'data-ponto-unlink',
    'data-setupkey', 'Your key goes to', 'Mia', 'calls_by_person']) {
    assert.ok(!t.includes(none), none + ' in ' + t);
  }
  assert.ok(t.includes('data-setup-open="ponto-local-brave-search"'), t);
  // **Their own wins** (#1845): said, and no button to make one.
  const own = unescape(pontoCard('#setup-ponto-shared-brave-search', { ponto_shared: [{ ...SHARED, own_wins: true }],
    ponto_local_catalog: [BRAVE_LISTED] }).text());
  assert.ok(own.includes("Your own Brave Search is used for your agents, not Yuki's.") &&
    !own.includes('Use my own key instead'), own);
});

test("Each shared connection's end is said once", () => {
  const storage = new Map();
  const ended = { ponto_shared_ended: [{ id: 'brave-search', name: 'Brave Search', by: 'Yuki', at: 1793401000 }] };
  // On Setup's front page, drawn by Preact since #1869 PR 1: drawn again,
  // it's still said while the page is up.
  const said = (run) => unescape(run.text()).includes('Yuki stopped sharing Brave Search.');
  const first = pontoCard('#setup', ended, { storage });
  assert.ok(said(first), first.text());
  go(first, 'setup-ponto');
  go(first, 'setup');
  assert.ok(said(first), 'still said while the page is up');
  const again = pontoCard('#setup', ended, { storage });
  assert.ok(!said(again), 'not said again');
  assert.ok(!again.text().includes('Everyone on this vilago'), 'nothing else to say, no section');
});

test("Setup's Everyone on this vilago lists each shared row, in the operator's words or everyone else's", () => {
  // The section of Setup's front page, from its heading on.
  const section = (run) => {
    const t = unescape(run.text());
    return t.includes('Everyone on this vilago') ? t.slice(t.indexOf('Everyone on this vilago')) : '';
  };
  let h = section(pontoCard('#setup', { ponto_shared: [FOR_YUKI] }));
  assert.ok(h.includes('Shared with everyone here. Only you see this, as the one running it.') &&
    h.includes('data-setup-open="ponto-shared-brave-search"') && h.includes('Brave Search'), h);
  h = section(pontoCard('#setup', { ponto_shared: [SHARED] }));
  assert.ok(h.includes('Yuki, who runs this vilago, shares these. Your agents can use them.') &&
    h.includes('Shared by Yuki') && h.includes('data-setup-open="ponto-shared-brave-search"') &&
    !h.includes('Only you see this'), h);
  assert.equal(section(pontoCard('#setup', {})), '', 'nothing shared, no section');
});

// **An AWS call shows the operation it named** (#1935 section 3, step 3), in
// place of its method; one it didn't name, or a name no service writes so,
// shows its method and path as before.
test("A call that named an AWS operation shows it, in place of POST /", () => {
  const j1 = (EX.facts.agents.find((a) => a.agent === 'j1') || {}).name || 'j1';
  const at = Math.floor(Date.now() / 1000) - 60;
  const calls = [
    { at, agent: 'j1', by: 'agent', method: 'POST', host: 'sqs.us-east-1.amazonaws.com', port: 443, path: '/',
      operation: 'sqs:SendMessage', status: 200, what: 'sent' },
    { at, agent: 'j1', by: 'agent', method: 'POST', host: 'sqs.us-east-1.amazonaws.com', port: 443, path: '/q',
      operation: '<b>x</b>', status: 200, what: 'sent' },
  ];
  const run = pontoCard('#setup-ponto-row-linear', { connections: [pontoConn({ calls })] });
  const t = unescape(run.text());
  assert.ok(t.includes(j1 + ' · sqs:SendMessage · sqs.us-east-1.amazonaws.com/</span>'), t);
  assert.ok(t.includes(j1 + ' · POST sqs.us-east-1.amazonaws.com/q</span>') && !t.includes('<b>x</b>'), t);
});
// **AWS's default region changes alone** (#1935 section 3, step 3): its page
// shows it, Save sends it beside the rules, an empty one clears it, one that
// isn't a region's name keeps Save off; R2's fixed `auto`, or a connection
// whose entry asks none, has no field and sends none.
test("An AWS connection's page changes its default region alone, and R2's has none", () => {
  const label = 'Your default region, such as us-east-1 (optional)';
  const awsEntry = { ...PONTO_LINEAR, id: 'aws', name: 'Amazon Web Services', asks: { region: { label } } };
  const r2Entry = { ...PONTO_LINEAR, id: 'cloudflare-r2', name: 'Cloudflare R2', asks: { region: { label, value: 'auto' } } };
  const aws = pontoConn({ id: 'aws', account: 'Amazon Web Services', asks: { region: { label, value: 'us-east-1' } } });
  const r2 = pontoConn({ id: 'cloudflare-r2', account: 'Cloudflare R2', asks: { region: { label, value: 'auto' } } });
  const run = pontoCard('#setup-ponto-row-aws', { connections: [aws], catalog: [awsEntry] });
  const t = unescape(run.text());
  assert.ok(t.includes(label), t);
  const f = run.el('list').querySelectorAll('[data-ponto-page-region]')[0];
  assert.equal(f.value, 'us-east-1');
  typeIn(run, 'data-ponto-page-region', 'not a region');
  assert.ok(unescape(run.text()).includes("That isn't a region's name"), run.text());
  press(run, '[data-ponto-save]');
  assert.equal(sentOf(run, 'ponto.rules').length, 0, 'nothing sent for a bad region');
  typeIn(run, 'data-ponto-page-region', ' EU-West-2 ');
  press(run, '[data-ponto-save]');
  const [sent] = sentOf(run, 'ponto.rules');
  assert.deepEqual({ ...sent, request: 'r' },
    { v: 1, kind: 'ponto.rules', request: 'r', id: 'aws', rule: 'read_and_change', groups: false, region: 'eu-west-2' });
  const cleared = pontoCard('#setup-ponto-row-aws', { connections: [aws], catalog: [awsEntry] });
  typeIn(cleared, 'data-ponto-page-region', '');
  press(cleared, '[data-ponto-save]');
  assert.equal(sentOf(cleared, 'ponto.rules')[0].region, '', 'empty clears it');
  const fixed = pontoCard('#setup-ponto-row-cloudflare-r2', { connections: [r2], catalog: [r2Entry] });
  assert.equal(fixed.el('list').querySelectorAll('[data-ponto-page-region]').length, 0, fixed.text());
  press(fixed, '[data-ponto-rule]', (b) => b.dataset.pontoRule === 'read_only');
  press(fixed, '[data-ponto-save]');
  assert.ok(!('region' in sentOf(fixed, 'ponto.rules')[0]), 'R2 sends none');
});
