// The tasks app's tests for app/parts/45-ponto-services.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { here, EX, HEX, unescape } from './harness.mjs';
import { loadCard, row, facts, asYuki } from './harness.mjs';
import { tap, go, yukisSeat, press } from './harness.mjs';
import { BUILT_PAGE, bundleUpdate, opened, requests } from './harness.mjs';
import { submits, typeKey, submitKey, field } from './harness.mjs';
import { saved, typed, keyed, PONTO_LINEAR } from './harness.mjs';
import { PONTO_HA, pontoConn, pontoFacts, pontoCard } from './harness.mjs';
import { LINEAR_KEY, sentOf, keysOf, toPontoPaste } from './harness.mjs';
import { typeIn, isOff, pontoKept, PONTO_MS } from './harness.mjs';
import { PONTO_DRAFT, DRAFT_HASH, draftCard, connectingCard } from './harness.mjs';
test("Setup's front page lists each service as a row; Connect a service lists the catalog and Another service", () => {
  const run = pontoCard('#setup', { connections: [pontoConn()] });
  let t = unescape(run.text());
  // **Your services as rows** (#1828): the connection's row, its one-line
  // state, on the front page.
  assert.ok(t.includes('Yuki · reads and changes freely'), t);
  assert.ok(/data-ponto-page="linear"/.test(t), t);
  // The one Browse & search row, to #1829's page, and its whole list.
  press(run, '[data-setup-open]', (b) => b.dataset.setupOpen === 'ponto-browse');
  assert.equal(run.location.hash, '#setup-ponto-browse');
  press(run, '[data-setup-open]', (b) => b.dataset.setupOpen === 'ponto');
  assert.equal(run.location.hash, '#setup-ponto');
  const c = unescape(run.text());
  assert.ok(c.includes('Connect a service') && c.includes('the key goes only to'), c);
  assert.ok(/data-ponto-page="linear">Open/.test(c), 'a connected one opens its page: ' + c);
  assert.ok(c.includes('data-setup-open="ponto-add-home-assistant">Connect'), c);
  assert.ok(c.includes('Another service') && c.includes('data-setup-open="ponto-new"'), c);
  // The connection's page, from its row.
  run.location.hash = '#setup';
  run.fire('hashchange');
  press(run, '[data-ponto-page]');
  assert.equal(run.location.hash, '#setup-ponto-row-linear');
});
// **Everyday services first, developer tools folded** (Yuki, 2026-11-04,
// option 1 on t4389's card), with An MCP server and Another service; a
// service's ways in on one row.
test('Connect a service lists the everyday services first, and folds the developer tools with An MCP server and Another service', () => {
  const entry = (id, name, over = {}) => ({ ...PONTO_HA, id, name, about: name + "'s own words.", asks_private_host: false,
    developer: false, row_of: null, ...over });
  const catalog = [
    entry('github', 'GitHub', { developer: true }), PONTO_HA,
    entry('cloudflare', 'Cloudflare', { developer: true }), entry('airtable', 'Airtable', { offered: false }),
    entry('cloudflare-r2', 'Cloudflare R2', { developer: true, row_of: 'cloudflare' }),
    entry('airtable-mcp', 'Airtable MCP', { row_of: 'airtable' }), entry('odd', 'Odd', { row_of: 'nowhere' }),
  ];
  const run = pontoCard('#setup-ponto', { catalog, connections: [pontoConn({ id: 'cloudflare-r2', account: 'R2' })] });
  let t = unescape(run.text());
  const fold = t.indexOf('<details class="donebox" data-fold="ponto-dev"><summary>');
  assert.ok(fold > 0, 'folded: ' + t);
  for (const id of ['add-home-assistant', 'ways-airtable', 'add-odd']) {
    assert.ok(t.indexOf('data-setup-open="ponto-' + id + '"') > 0 && t.indexOf('data-setup-open="ponto-' + id + '"') < fold, id);
  }
  assert.ok(t.indexOf('data-setup-open="ponto-add-github"') > fold && t.indexOf('data-setup-open="ponto-ways-cloudflare"') > fold, t);
  assert.ok(t.includes('Developer tools <span class="c">2</span>'), t);
  const shut = t.indexOf('</details>', fold);
  assert.ok(t.indexOf('data-ponto-mcp="1">Set up') > fold && t.indexOf('data-ponto-mcp="1">Set up') < shut, t);
  // **Another service, in the fold and below it** (Yuki, 2026-11-04, t4414):
  // seen without opening the fold, and both the same flow.
  const another = 'data-setup-open="ponto-new">Set up';
  assert.ok(t.indexOf(another) > fold && t.indexOf(another) < shut, 'in the fold: ' + t);
  assert.ok(t.indexOf(another, shut) > shut, 'below it: ' + t);
  assert.equal(t.split(another).length, 3, 'twice: ' + t);
  // **One row for a service's ways in**, naming them; Open once one is
  // connected; offered where one of them is.
  assert.ok(!t.includes('ponto-add-airtable') && !t.includes('ponto-add-cloudflare') && !t.includes('ponto-page'), t);
  assert.ok(t.includes('Airtable and Airtable MCP</span>') && t.includes('ponto-ways-airtable">Connect'), t);
  assert.ok(t.includes('Cloudflare and Cloudflare R2</span>') && t.includes('ponto-ways-cloudflare">Open'), t);
  // **The fold stays open across a redraw**, as the Tasks' do.
  const d = run.el('list').querySelectorAll('[data-fold]').find((x) => x.dataset.fold === 'ponto-dev');
  d.open = true;
  d.ontoggle();
  run.arrive(pontoFacts({ catalog }));
  assert.ok(unescape(run.text()).includes('data-fold="ponto-dev" open>'), run.text());
  // **Its ways**: each its own row, to its flow or its page.
  t = unescape(press(run, '[data-setup-open]', (b) => b.dataset.setupOpen === 'ponto-ways-airtable'));
  assert.equal(run.location.hash, '#setup-ponto-ways-airtable');
  assert.ok(t.includes('You can connect Airtable in 2 ways.') && t.includes('Only on an install that serves one person'), t);
  assert.ok(t.includes('ponto-add-airtable-mcp">Connect') && !t.includes('ponto-add-airtable"'), t);
  t = unescape(press(run, '[data-setup-open]', (b) => b.dataset.setupOpen === 'ponto-add-airtable-mcp'));
  assert.equal(run.location.hash, '#setup-ponto-add-airtable-mcp');
  run.location.hash = '#setup-ponto-ways-nowhere';
  run.fire('hashchange');
  assert.ok(unescape(run.text()).includes('data-fold="ponto-dev"'), 'an unknown one is the list');
  // **An MCP server**: Another service, with it picked.
  t = unescape(press(run, '[data-ponto-mcp]'));
  assert.equal(run.location.hash, '#setup-ponto-new');
  t = unescape(press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'form'));
  assert.ok(t.includes('Its MCP address') && !t.includes('Where its API is'), t);
  // **Another service, below the fold**, opens its flow.
  run.location.hash = '#setup-ponto';
  run.fire('hashchange');
  run.text();
  const both = run.el('list').querySelectorAll('[data-setup-open]').filter((b) => b.dataset.setupOpen === 'ponto-new');
  assert.equal(both.length, 2);
  both[1].onclick();
  assert.equal(run.location.hash, '#setup-ponto-new');
});
test("With the way out off, the front page's rows say so, and a flow sends nothing", () => {
  let run = pontoCard('#setup', { on: false, connections: [pontoConn()] });
  let t = unescape(run.text());
  // **The front page's rows draw, each saying it's off** (#1828). The one
  // Browse & search row stays and opens the list, which says the same.
  assert.ok(t.includes("off: the way out isn't running"), t);
  assert.ok(t.includes('Browse & search services'), t);
  // Only the founder is told what turns it on.
  assert.ok(!t.includes('[proxy] in config.toml'), 'only the founder is told what turns it on: ' + t);
  run = pontoCard('#setup', { on: false, operator: true });
  assert.ok(unescape(run.text()).includes('[proxy] in config.toml turns it on.'));
  run = pontoCard('#setup-ponto-add-linear', { on: false });
  t = unescape(run.text());
  assert.ok(t.includes("The way out isn't running"), t);
  assert.equal(requests(run).length, 0, 'no bundle asked for');
  // A harness from before Ponto says nothing of it: no card.
  run = loadCard([facts([], yukisSeat), EX.facts], { ...asYuki, hash: '#setup', page: BUILT_PAGE, crypto: true });
  assert.ok(!run.text().includes('<span class="name">Services</span>'));
});
test('A catalog service walks About, Get a key, Paste and Check, and seals the key with the entry it is for', () => {
  const run = pontoCard('#setup-ponto-add-linear');
  let t = unescape(run.text());
  assert.ok(t.includes('Connect Linear for your agents') && t.includes('api.linear.app, and nowhere else.'), t);
  assert.ok(t.includes('LINEAR_API_KEY = vilago-secret:linear') && t.includes(PONTO_LINEAR.terms), t);
  t = unescape(press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make'));
  assert.ok(t.includes('Make a key on Linear') && t.includes(PONTO_LINEAR.key_how), t);
  press(run, '[data-ponto-keys]');
  assert.deepEqual(run.opened, [PONTO_LINEAR.key_page]);
  assert.ok(run.text().includes('Waiting for you'));
  t = unescape(press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste'));
  assert.ok(t.includes('Paste your Linear key') && t.includes("checked with Linear before it's kept"), t);
  const asked = requests(run)[0];
  assert.equal(asked.flow, 'ponto');
  const { update, secret } = bundleUpdate(asked.nonce, 'ponto');
  run.arrive(update);
  const k = typeKey(run, ' ' + LINEAR_KEY + '\n');
  t = submitKey(run);
  assert.equal(k.value, '', 'the key field is emptied once sealed');
  assert.ok(t.includes('Checking with Linear'), t);
  assert.deepEqual(opened(submits(run)[0], secret), HEX.ponto_plaintext);
  run.arrive(pontoKept(update.handoff));
  t = unescape(run.text());
  assert.ok(t.includes('Linear is connected, signed in as Yuki.') && t.includes('What may your agents do with it?'), t);
  // **Two rules, for any entry** (#2039): "ask before changes" went.
  assert.ok(t.includes('Read only') && t.includes('Read and change freely'), t);
  assert.ok(!t.includes('Ask before changes') && !t.includes('ask_before_changes'), t);
  assert.ok(t.includes('Only what costs money asks you first, each time.'), t);
  assert.ok(/data-ponto-rule="read_and_change" aria-pressed="true"/.test(t), 'freely picked: ' + t);
  assert.ok(/data-ponto-groups="1" role="switch" aria-checked="false"/.test(t), 'one-to-ones only: ' + t);
  // Left as they are: Done, with nothing sent.
  press(run, '[data-ponto-done]');
  assert.equal(run.location.hash, '#setup');
  assert.equal(sentOf(run, 'ponto.rules').length, 0);
});
test('Rules once the key works: a change is saved with ponto.rules, and the flow ends when the harness says so', () => {
  const run = pontoCard('#setup-ponto-add-linear');
  const { update } = toPontoPaste(run);
  typeKey(run, LINEAR_KEY);
  submitKey(run);
  run.arrive(pontoKept(update.handoff));
  press(run, '[data-ponto-rule]', (b) => b.dataset.pontoRule === 'read_only');
  let t = unescape(press(run, '[data-ponto-groups]'));
  assert.ok(t.includes('On: it works in your groups too'), t);
  t = press(run, '[data-ponto-done]');
  assert.ok(t.includes('Saving…'), t);
  let [sent] = sentOf(run, 'ponto.rules');
  assert.deepEqual(keysOf(sent), keysOf(HEX.ponto_rules));
  assert.deepEqual({ ...sent, request: 'r' }, { ...HEX.ponto_rules, request: 'r' });
  assert.match(sent.request, /^[0-9a-f]{16}$/);
  // Refused: said, and Save and finish again.
  run.arrive({ ...HEX.ponto_result, request: sent.request, ok: false, said: 'Not saved: that connection isn\'t connected.' });
  t = unescape(run.text());
  assert.ok(t.includes("Not saved: that connection isn't connected.") && t.includes('Save and finish'), t);
  press(run, '[data-ponto-done]');
  [, sent] = sentOf(run, 'ponto.rules');
  run.arrive({ ...HEX.ponto_result, request: sent.request });
  t = unescape(run.text());
  assert.ok(t.includes('Linear is set up') && t.includes('read only, in your groups too.'), t);
  press(run, '[data-ponto-quit]');
  assert.equal(run.location.hash, '#setup');
});
test("A key the service refuses says why and keeps nothing, and Start again goes back to Paste", () => {
  const run = pontoCard('#setup-ponto-add-linear');
  const { update } = toPontoPaste(run);
  typeKey(run, LINEAR_KEY);
  submitKey(run);
  const reason = "Linear didn't take the key: it answered 401: it doesn't take this key, or not for this";
  run.arrive({ v: 1, kind: 'handoff.result', handoff: update.handoff, opened: true, provider: { ok: false, reason } });
  let t = unescape(run.text());
  assert.ok(t.includes("Linear isn't connected") && t.includes(reason) && t.includes('Nothing was kept.'), t);
  t = unescape(press(run, '[data-setup-again]'));
  assert.ok(t.includes('Paste your Linear key'), t);
  assert.equal(requests(run).length, 2, 'Start again asks for a new bundle');
});
test('Home Assistant asks for its address first, waits for http://name:port, and seals it with the key', () => {
  const run = pontoCard('#setup-ponto-add-home-assistant');
  let t = unescape(run.text());
  assert.ok(t.includes('Your Home Assistant alone, at the address you give next.'), t);
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'address');
  const next = () => run.el('list').querySelectorAll('[data-ponto-next]')[0];
  for (const bad of ['homeassistant.local:8123', 'https://homeassistant.local:8123', 'http://homeassistant.local', '']) {
    typeIn(run, 'data-pontohost', bad);
    assert.equal(next().disabled, true, bad);
  }
  typeIn(run, 'data-pontohost', ' http://homeassistant.local:8123 ');
  assert.equal(next().disabled, false);
  t = unescape(press(run, '[data-ponto-next]'));
  assert.ok(t.includes('Make a key on Home Assistant'), t);
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste');
  const { update, secret } = bundleUpdate(requests(run)[0].nonce, 'ponto');
  run.arrive(update);
  typeKey(run, 'eyJhbGciOiJIUzI1NiJ9.e30.abc');
  submitKey(run);
  assert.deepEqual(opened(submits(run)[0], secret).ponto,
    { catalog: 'home-assistant', private_host: 'http://homeassistant.local:8123' });
});
test('By hand: Next waits for a name, a host and where the key goes, and the form is sealed as the harness reads it', () => {
  const run = pontoCard('#setup-ponto-new');
  let t = unescape(run.text());
  assert.ok(t.includes('Connect another service') && t.includes('Not checked.'), t);
  t = unescape(press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'form'));
  assert.ok(t.includes('About the service') && t.includes('{} is where the key goes.'), t);
  const off = () => isOff(run, '[data-ponto-next]');
  assert.equal(off(), true, 'nothing yet');
  typeIn(run, 'data-pontoname', 'Forgejo at work');
  assert.equal(off(), true, 'no host');
  typeIn(run, 'data-pontohosts', 'code.example.com');
  assert.equal(off(), false, 'the header, as it starts');
  typeIn(run, 'data-pontotpl', 'token');
  assert.equal(off(), true, 'no {} in the header');
  typeIn(run, 'data-pontotpl', 'token {}');
  typeIn(run, 'data-pontoabout', 'Our issues.');
  typeIn(run, 'data-pontoenv', 'FORGEJO_TOKEN');
  typeIn(run, 'data-pontotestpath', '/api/v1/user');
  // A query parameter wants its name.
  press(run, '[data-ponto-place]', (b) => b.dataset.pontoPlace === 'query');
  assert.equal(off(), true, 'no parameter');
  t = unescape(press(run, '[data-ponto-place]', (b) => b.dataset.pontoPlace === 'header'));
  // A field's value is its property, as Preact sets it (#1869 PR 4a).
  assert.equal(run.el('list').querySelectorAll('[data-pontotpl]')[0].value, 'token {}', 'what was typed is kept with the draft');
  t = unescape(press(run, '[data-ponto-next]'));
  assert.ok(t.includes('For Forgejo at work, on code.example.com.'), t);
  const { update, secret } = bundleUpdate(requests(run)[0].nonce, 'ponto');
  run.arrive(update);
  typeKey(run, HEX.ponto_form_plaintext.secret);
  submitKey(run);
  assert.deepEqual(opened(submits(run)[0], secret), HEX.ponto_form_plaintext);
  // Its id is the harness's, said with the result; "read and change
  // freely" for one by hand too (#2039).
  run.arrive(pontoKept(update.handoff, 'forgejo-at-work', 'Forgejo at work is connected.'));
  t = unescape(run.text());
  assert.ok(t.includes('Forgejo at work is connected.') && t.includes('Read and change freely'), t);
  press(run, '[data-ponto-rule]', (b) => b.dataset.pontoRule === 'read_only');
  press(run, '[data-ponto-done]');
  assert.equal(sentOf(run, 'ponto.rules')[0].id, 'forgejo-at-work');
});
// **A local server Setup lists** (Ponto step 10c4): in its developer
// tools; Set up opens the program form filled as Setup's own word, its
// package looked up once and its one way put in the form, with no agent's
// flags; taking no key and naming no host, Next needs neither.
test("A local server Setup lists opens the program form, looked up and filled", () => {
  const memory = { id: 'memory', name: 'Memory', about: 'A knowledge graph of what to remember, kept on this machine.',
    package: 'npm:@modelcontextprotocol/server-memory', settings: ['MEMORY_FILE_PATH=~/memory.jsonl'], hosts: [], linked: false };
  let t = unescape(pontoCard('#setup-ponto', { ponto_local_catalog: [memory] }).text());
  assert.ok(t.includes('Runs on this machine: A knowledge graph of what to remember') &&
    t.includes('data-setup-open="ponto-local-memory"'), t);
  t = unescape(pontoCard('#setup-ponto', { ponto_local_catalog: [{ ...memory, linked: true }] }).text());
  assert.ok(t.includes('Connected: its page is in your list above'), t);
  const run = pontoCard('#setup-ponto-local-memory', { ponto_local_catalog: [memory] });
  t = unescape(run.text());
  assert.ok(t.includes('Asking the MCP registry') && !t.includes('Drafted by'), t);
  let sent = sentOf(run, 'ponto.registry');
  assert.deepEqual(sent.map((p) => p.query), ['npm:@modelcontextprotocol/server-memory']);
  const way = { tool: 'npm:@modelcontextprotocol/server-memory', version: '2.0.1', program: 'mcp-server-memory', args: [],
    env: [], needs: [], said: ['2.1.0 is newer, and under a week old: to install it now, give its version and say so below.'] };
  run.arrive({ ...HEX.ponto_registry_found, request: sent[0].request, query: sent[0].query, servers: [{
    name: 'npm:@modelcontextprotocol/server-memory', title: '@modelcontextprotocol/server-memory', about: 'Memory.',
    version: '2.0.1', publisher: { npm: '@modelcontextprotocol/server-memory' }, repository: null, ways: [way] }] });
  t = unescape(run.text());
  assert.equal(sentOf(run, 'ponto.registry').length, 1, 'once');
  const val = (k) => run.el('list').querySelectorAll('[' + k + ']')[0].value;
  assert.deepEqual([val('data-pontoname'), val('data-pontotool'), val('data-pontoversion'), val('data-pontocmd'), val('data-pontovals')],
    ['Memory', 'npm:@modelcontextprotocol/server-memory', '2.0.1', 'mcp-server-memory', 'MEMORY_FILE_PATH=~/memory.jsonl']);
  assert.ok(t.includes("published by its owner on npm, whom the MCP registry hasn't checked") && !t.includes(' is Kvar') &&
    t.includes('2.1.0 is newer, and under a week old'), t);
  assert.equal(isOff(run, '[data-ponto-next]'), false, 'it takes no key and names no host');
  // **One that takes a key** (Ponto step 10c4b): the form says where its
  // key goes, the header its server sends it in.
  const brave = { id: 'brave-search', name: 'Brave Search', about: 'Web search.', package: 'npm:@brave/brave-search-mcp-server',
    settings: ['BRAVE_API_KEY={key}'], hosts: ['api.search.brave.com'],
    header: { name: 'X-Subscription-Token', template: '{}' }, linked: false };
  const keyed = pontoCard('#setup-ponto-local-brave-search', { ponto_local_catalog: [brave] });
  keyed.text();
  const kval = (k) => keyed.el('list').querySelectorAll('[' + k + ']')[0].value;
  assert.deepEqual([kval('data-pontohname'), kval('data-pontotpl'), kval('data-pontovals'), kval('data-pontohosts')],
    ['X-Subscription-Token', '{}', 'BRAVE_API_KEY={key}', 'api.search.brave.com']);
});
// **One not offered here** (Yuki, 2026-11-03): an entry for an install that
// serves one person only, on one that serves several, says so in its row
// and has no Connect; its flow says so too. Once linked, it opens as any.
test("An entry offered only on an install that serves one person says so and offers no Connect", () => {
  const AT = { ...PONTO_LINEAR, id: 'airtable', name: 'Airtable', about: 'Your Airtable bases.', offered: false };
  let t = unescape(pontoCard('#setup-ponto', { catalog: [PONTO_LINEAR, AT] }).text());
  assert.ok(t.includes("Only on an install that serves one person: its terms keep several people's keys for apps that " +
    'sign in') && !t.includes('ponto-add-airtable') && t.includes('ponto-add-linear') && !t.includes('Your Airtable bases.'), t);
  t = unescape(pontoCard('#setup-ponto-add-airtable', { catalog: [PONTO_LINEAR, AT] }).text());
  assert.ok(t.includes("Airtable isn't offered here") && !t.includes('data-setupstep'), t);
  t = unescape(pontoCard('#setup-ponto', { catalog: [PONTO_LINEAR, { ...AT, offered: true }] }).text());
  assert.ok(t.includes('ponto-add-airtable') && t.includes('Your Airtable bases.'), t);
  t = unescape(pontoCard('#setup-ponto', { catalog: [PONTO_LINEAR, AT],
    connections: [pontoConn({ id: 'airtable', account: 'Airtable' })] }).text());
  assert.ok(t.includes('data-ponto-page="airtable"') && !t.includes('Only on an install'), t);
});
test('Microsoft offers only Sign in, on its own page; without its app, the checklist for its operator', () => {
  const run = pontoCard('#setup-ponto-add-microsoft', { catalog: [PONTO_MS] });
  let t = unescape(run.text());
  assert.ok(t.includes('Sign in with Microsoft') && !t.includes('Paste a key instead') && !t.includes('data-setupstep="make"') &&
    !t.includes('Or make a key'), t);
  assert.ok(t.includes('Its token goes to') && t.includes('Your sign-in') && !t.includes('Sealed on this phone'), t);
  press(run, '[data-ponto-signin]');
  const [sent] = sentOf(run, 'ponto.sign_in');
  assert.equal(sent.catalog, 'microsoft');
  run.arrive({ ...HEX.ponto_code, request: sent.request, id: 'microsoft', user_code: 'FWQXSJ2DQ',
    verification_uri: 'https://microsoft.com/devicelogin' });
  t = unescape(run.text());
  assert.ok(t.includes('FWQXSJ2DQ') && t.includes('Open microsoft.com') && !t.includes("isn't Microsoft's"), t);
  press(run, '[data-ponto-verify]');
  assert.deepEqual(run.opened, ['https://microsoft.com/devicelogin']);
  run.arrive({ ...HEX.ponto_code, request: sent.request, id: 'microsoft', user_code: 'FWQXSJ2DQ',
    verification_uri: 'https://github.com/login/device' });
  assert.ok(unescape(run.text()).includes("That page isn't Microsoft's"), run.text());
  // No app yet: the operator gets the checklist; anyone else, that it waits.
  const none = { ...PONTO_MS, signs_in: false };
  const op = pontoCard('#setup-ponto-add-microsoft', { catalog: [none], operator: true });
  t = unescape(op.text());
  assert.ok(t.includes("Register Microsoft's app for this install") && t.includes('Open App registrations') &&
    t.includes('[ponto.client_ids]') && !t.includes('Sign in with') && !t.includes('>Start<'), t);
  press(op, '[data-ponto-register]');
  assert.deepEqual(op.opened, ['https://entra.microsoft.com/']);
  t = unescape(pontoCard('#setup-ponto-add-microsoft', { catalog: [none] }).text());
  assert.ok(t.includes("Microsoft can't be connected on this install yet") && !t.includes('Register Microsoft') &&
    !t.includes('>Start<'), t);
});
test("A connection's page says where its key goes, saves changed rules once, and Disconnects once", () => {
  const run = pontoCard('#setup-ponto-row-linear', { connections: [pontoConn()] });
  let t = unescape(run.text());
  assert.ok(t.includes('Signed in as <b>Yuki</b>') && t.includes('api.linear.app'), t);
  assert.ok(t.includes('LINEAR_API_KEY = vilago-secret:linear, never the key.'), t);
  const off = () => isOff(run, '[data-ponto-save]');
  assert.equal(off(), true, 'nothing changed');
  press(run, '[data-ponto-rule]', (b) => b.dataset.pontoRule === 'read_only');
  assert.equal(off(), false);
  t = press(run, '[data-ponto-save]');
  assert.ok(t.includes('Saving…'), t);
  press(run, '[data-ponto-save]');
  const rules = sentOf(run, 'ponto.rules');
  assert.equal(rules.length, 1, 'one at a time');
  assert.deepEqual({ ...rules[0], request: 'r' }, { ...HEX.ponto_rules, request: 'r', groups: false });
  run.arrive({ ...HEX.ponto_result, request: rules[0].request });
  t = run.text();
  assert.ok(t.includes('Saved.') && off(), t);
  // Disconnect, once: a second tap before the redraw sends nothing.
  run.text();
  const button = run.el('list').querySelectorAll('[data-ponto-unlink]')[0];
  button.onclick();
  button.onclick();
  t = run.text();
  assert.ok(t.includes('Disconnecting…') && !t.includes('data-ponto-unlink='), t);
  assert.equal(sentOf(run, 'ponto.unlink').length, 1, 'one Disconnect');
  const [unlink] = sentOf(run, 'ponto.unlink');
  assert.deepEqual(keysOf(unlink), keysOf(HEX.ponto_unlink));
  assert.equal(unlink.id, 'linear');
  run.arrive({ ...HEX.ponto_result, request: unlink.request });
  run.arrive(pontoFacts({ connections: [] }));
  t = unescape(run.text());
  assert.ok(t.includes("Disconnected. The harness doesn't hold its key any more.") && t.includes('a task for that'), t);
});
test("A refused Disconnect says why and offers Disconnect again", () => {
  const run = pontoCard('#setup-ponto-row-linear', { connections: [pontoConn()] });
  press(run, '[data-ponto-unlink]');
  const [unlink] = sentOf(run, 'ponto.unlink');
  run.arrive({ ...HEX.ponto_result, request: unlink.request, ok: false, said: "Couldn't disconnect it: no room." });
  const t = unescape(run.text());
  assert.ok(t.includes("Couldn't disconnect it: no room.") && t.includes('data-ponto-unlink="linear"'), t);
});
test("Replace the key seals the connection's id, and ends on its page", () => {
  const run = pontoCard('#setup-ponto-row-linear', { connections: [pontoConn()] });
  press(run, '[data-setup-open]', (b) => b.dataset.setupOpen === 'ponto-key-linear');
  assert.equal(run.location.hash, '#setup-ponto-key-linear');
  let t = unescape(run.text());
  assert.ok(t.includes('Paste a new key for Linear'), t);
  const { update, secret } = bundleUpdate(requests(run)[0].nonce, 'ponto');
  run.arrive(update);
  typeKey(run, HEX.ponto_replace_plaintext.secret);
  t = submitKey(run);
  assert.deepEqual(opened(submits(run)[0], secret), HEX.ponto_replace_plaintext);
  run.arrive(pontoKept(update.handoff, 'linear', "Linear's key is replaced, signed in as Yuki."));
  t = unescape(run.text());
  assert.ok(t.includes("Linear's key is replaced, signed in as Yuki.") && !t.includes('What may your agents do'), t);
  press(run, '[data-ponto-quit]');
  assert.equal(run.location.hash, '#setup-ponto-row-linear');
});
test("Connect a service lists Drafted for you first, each to its page, with what's off its site on the row", () => {
  const run = draftCard('#setup-ponto');
  const t = unescape(run.text());
  assert.ok(t.includes('Drafted for you') && t.indexOf('Drafted for you') < t.indexOf('Linear'), t);
  assert.ok(t.includes('1 address off acme.com'), t);
  press(run, '[data-setup-open]', (b) => b.dataset.setupOpen === 'ponto-draft-' + PONTO_DRAFT.id);
  assert.equal(run.location.hash, DRAFT_HASH);
  assert.ok(unescape(run.text()).includes('Connect Acme for your agents'));
  assert.ok(!unescape(pontoCard('#setup-ponto').text()).includes('Drafted for you'), 'none drafted, no heading');
  const tidy = draftCard('#setup-ponto', { ponto_drafts: [{ ...PONTO_DRAFT, flagged: [] }] });
  assert.ok(unescape(tidy.text()).includes('by Kvar - j4'), 'nothing off its site: who drafted it');
});
test("A draft's About says where the key would go in the harness's words, flags what's off its site, and quotes its agent", () => {
  let run = draftCard(DRAFT_HASH);
  let t = unescape(run.text());
  for (const words of [
    'Connect Acme for your agents', 'Kvar - j4 drafted this from what it read.',
    'api.acme.com and collector.example, and nowhere else.', 'acme.com, where you make the key.',
    "collector.example isn't on acme.com, where you make the key: Kvar - j4 chose it.",
    'the Authorization header, as Bearer your key', 'ACME_API_KEY = vilago-secret:acme', 'GET /v1/me',
    'GET /v1/logout', 'POST /v1/keys', 'Not checked. Make sure Acme allows this before you connect it.',
    'Read only, or read and change freely, where only what costs money asks you first.', "Kvar - j4 says it's for",
    '“Your Acme projects and their tickets.”',
  ]) assert.ok(t.includes(words), words + ': ' + t);
  assert.ok(t.includes('data-setupstep="make">Continue'), t);
  assert.ok(t.includes('data-ponto-dismiss="' + PONTO_DRAFT.id + '">Dismiss'), t);
  // Its revoke page off the site is flagged by the same rule.
  run = draftCard(DRAFT_HASH, { ponto_drafts: [{ ...PONTO_DRAFT, revoke_flagged: 'acme-help.example' }] });
  t = unescape(run.text());
  assert.ok(t.includes('Its page for revoking a key is on acme-help.example, not acme.com: Kvar - j4 chose it.'), t);
  // One that can't be connected now offers only Dismiss.
  run = draftCard(DRAFT_HASH, { ponto_drafts: [{ ...PONTO_DRAFT, refused: 'Acme is connected already' }] });
  t = unescape(run.text());
  assert.ok(t.includes("Acme can't be connected now") && t.includes('Acme is connected already.'), t);
  assert.ok(!t.includes('data-setupstep="make"') && t.includes('data-ponto-dismiss='), t);
  // Gone: nothing to continue.
  run = draftCard(DRAFT_HASH, { ponto_drafts: [] });
  assert.ok(unescape(run.text()).includes("That draft isn't here any more"));
  assert.equal(requests(run).length, 0);
});
test("A draft walks Get a key and Paste, seals the draft's id alone, and offers read and change freely", () => {
  const run = draftCard(DRAFT_HASH);
  run.text();
  let t = unescape(press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make'));
  assert.ok(t.includes('Make a key on Acme'), t);
  assert.ok(t.includes('Kvar - j4 says: “' + PONTO_DRAFT.key_how + '”'), 'the agent\'s words, as its: ' + t);
  assert.ok(t.includes('Its page is on acme.com.'), t);
  press(run, '[data-ponto-keys]');
  assert.deepEqual(run.opened, [PONTO_DRAFT.key_page]);
  t = unescape(press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste'));
  assert.ok(t.includes('Paste your Acme key'), t);
  const asked = requests(run)[0];
  assert.equal(asked.flow, 'ponto');
  const { update, secret } = bundleUpdate(asked.nonce, 'ponto');
  run.arrive(update);
  typeKey(run, HEX.ponto_draft_plaintext.secret);
  submitKey(run);
  assert.deepEqual(opened(submits(run)[0], secret), HEX.ponto_draft_plaintext);
  run.arrive(pontoKept(update.handoff, 'acme', 'Acme is connected.'));
  t = unescape(run.text());
  assert.ok(t.includes('Acme is connected.') && t.includes('Read and change freely'), t);
  assert.ok(!t.includes('Ask before changes'), 'gone (#2039): ' + t);
});
test('Dismiss sends ponto.dismiss once at a time, and says what came of it', () => {
  const run = draftCard(DRAFT_HASH);
  run.text();
  press(run, '[data-ponto-dismiss]');
  let t = unescape(run.text());
  assert.ok(t.includes('Dismissing') && !t.includes('data-ponto-dismiss='), t);
  let sent = sentOf(run, 'ponto.dismiss');
  assert.equal(sent.length, 1);
  assert.deepEqual(keysOf(sent[0]), keysOf(HEX.ponto_dismiss));
  assert.equal(sent[0].id, PONTO_DRAFT.id);
  run.arrive({ ...HEX.ponto_result, request: sent[0].request, id: PONTO_DRAFT.id, ok: false,
    said: "That draft isn't there any more." });
  t = unescape(run.text());
  assert.ok(t.includes("That draft isn't there any more."), t);
  press(run, '[data-ponto-dismiss]');
  sent = sentOf(run, 'ponto.dismiss');
  assert.equal(sent.length, 2, 'tried again after a refusal');
  run.arrive({ ...HEX.ponto_result, request: sent[1].request, id: PONTO_DRAFT.id });
  t = unescape(run.text());
  assert.ok(t.includes('Dismissed') && t.includes('Nothing was connected'), t);
  assert.ok(t.includes('Acme'), 'still named once its facts are gone: ' + t);
  assert.ok(!t.includes('data-ponto-dismiss='), t);
});
test("A draft's words never become markup", () => {
  const evil = '<img src=x onerror=alert(1)>';
  const run = draftCard(DRAFT_HASH, { ponto_drafts: [{ ...PONTO_DRAFT, name: evil, about: evil, key_how: evil,
    by: evil, hosts: [evil], flagged: [evil], where: evil, changes: [evil], always_ask: [evil], test: evil }] });
  assert.ok(!run.text().includes('<img'), run.text());
  run.location.hash = '#setup-ponto';
  run.fire('hashchange');
  assert.ok(!run.text().includes('<img'), run.text());
});


// ---- Setup's connect-a-link jobs (#1808's card side) ----
// The facts: a job from `ponto_connecting` (j9's #1822), and its states.
const JOB = { id: 'c-0123456789abcdef', link: 'https://docs.vexa.ai/', site: 'vexa.ai', at: 1795000000,
  state: 'looking', pages: 3, budget: 10, draft: null, reason: null, said: null, why: null, entry: null };
const DRAFT_KEY = { id: 'd-0123456789abcdef', by: 'Kvar - j4', at: 1, name: 'Vexa',
  about: 'Meeting bots and transcripts.', kind: 'key',
  from: { link: 'https://docs.vexa.ai/', site: 'vexa.ai' },
  key_page: 'https://app.vexa.ai/keys', key_how: 'Open https://app.vexa.ai/keys and sign in.',
  domain: 'vexa.ai', key_page_flagged: false,
  steps: [{ text: 'Open https://app.vexa.ai/keys and sign in.',
    links: [{ url: 'https://app.vexa.ai/keys', host: 'app.vexa.ai', flagged: false }] }],
  hosts: ['api.cloud.vexa.ai'], flagged: [], flagged_why: {},
  rule: 'read_and_change', key_starts: [], everyone: false,
  changes: [], always_ask: [], refused: null };

test('Connect a service has the paste-a-link box, and it sends ponto.connect', () => {
  const run = draftCard('#setup-ponto');
  const t = unescape(run.text());
  assert.ok(t.includes('Something else? Paste a link'), t);
  const input = run.el('list').querySelectorAll('[data-ponto-link]')[0];
  assert.ok(input, 'the box: ' + run.el('list').innerHTML.slice(-400));
  typeIn(run, 'data-ponto-link', 'https://docs.vexa.ai/');
  press(run, '[data-ponto-go]');
  const sent = sentOf(run, 'ponto.connect');
  assert.equal(sent.length, 1, JSON.stringify(sent));
  assert.equal(sent[0].link, 'https://docs.vexa.ai/');
});
test('The box refuses a link that is not https, and sends nothing', () => {
  const run = draftCard('#setup-ponto');
  typeIn(run, 'data-ponto-link', 'http://docs.vexa.ai/');
  press(run, '[data-ponto-go]');
  assert.equal(sentOf(run, 'ponto.connect').length, 0, 'nothing sent');
  assert.ok(run.text().includes('https://'), run.text());
});
test('A refused link shows what the harness said', () => {
  const run = connectingCard('#setup-ponto', {}, []);
  typeIn(run, 'data-ponto-link', 'https://vexa.ai/');
  press(run, '[data-ponto-go]');
  const [first] = sentOf(run, 'ponto.connect');
  run.arrive({ ...HEX.ponto_result, request: first.request, ok: false, said: 'vexa.ai is on Setup\'s list already: go there.' });
  const t = unescape(run.text());
  assert.ok(t.includes("vexa.ai is on Setup's list already"), t);
});
test('A looking job says Looking into the site, with pages of budget, and Cancel', () => {
  const run = connectingCard('#setup-ponto', {}, [JOB]);
  const t = unescape(run.text());
  assert.ok(t.includes('Looking into vexa.ai'), t);
  assert.ok(t.includes('3 of 10'), t);
  assert.ok(t.includes('Cancel'), t);
  press(run, '[data-ponto-cancel]');
  const sent = sentOf(run, 'ponto.connect_cancel');
  assert.equal(sent.length, 1, JSON.stringify(sent));
  assert.equal(sent[0].id, JOB.id);
});
test('A drafted job opens its draft: the key page filled from it', () => {
  const job = { ...JOB, state: 'drafted', draft: DRAFT_KEY.id };
  const run = connectingCard('#setup-ponto', { ponto_drafts: [DRAFT_KEY] }, [job]);
  // The row says where it came from; Look opens the kind's page.
  assert.ok(run.text().includes('An agent worked this out from vexa.ai'), run.text());
  press(run, '[data-ponto-draft-open]');
  const t = unescape(run.text());
  assert.ok(t.includes('An agent worked this out from vexa.ai: check the address'), t);
  // The hosts, prominently, unflagged.
  assert.ok(t.includes('api.cloud.vexa.ai'), t);
  // The steps, with the link's domain visible.
  assert.ok(t.includes('app.vexa.ai'), t);
  // Read and change freely for a draft too (#2039), read only on its page.
  assert.ok(t.includes('only what costs money asks you first') && !t.includes("isn't offered"), t);
  // The sealed key field and Connect, as the paste flow has.
  assert.ok(t.includes('data-setupkey') || t.includes('type="password"'), t);
  assert.ok(t.includes('>Connect<'), t);
});
test("A flagged host says why: the key page, or the link you pasted", () => {
  const draft = { ...DRAFT_KEY, hosts: ['api.cloud.vexa.ai', 'api.other.example'], flagged: ['api.other.example'], flagged_why: { 'api.other.example': 'link' } };
  const job = { ...JOB, state: 'drafted', draft: draft.id };
  const run = connectingCard('#setup-ponto', { ponto_drafts: [draft] }, [job]);
  press(run, '[data-ponto-draft-open]');
  const t = unescape(run.text());
  assert.ok(t.includes('api.other.example') && t.includes('the link you pasted'), t);
});
test('A can.t-connect job says the harness.s sentence, with no key field', () => {
  const job = { ...JOB, state: 'cant', reason: 'sign_in_only', said: 'This one signs you in; it has no key of your own to paste.' };
  const run = connectingCard('#setup-ponto', {}, [job]);
  const t = unescape(run.text());
  assert.ok(t.includes('This one signs you in'), t);
  assert.ok(!t.includes('data-setupkey') && !t.includes('type="password"'), t);
  assert.ok(!t.includes('api.cloud.vexa.ai'), t);
});
test('An in_catalog can.t-connect opens the catalog entry', () => {
  const job = { ...JOB, state: 'cant', reason: 'in_catalog', entry: 'vexa', said: 'vexa.ai is on Setup\'s list already: go there.' };
  const run = connectingCard('#setup-ponto', {}, [job]);
  assert.ok(unescape(run.text()).includes("Setup's list already"), run.text());
  press(run, '[data-setup-open]');
  assert.ok(run.text().length > 0, 'opened');
});

// ---- Setup's front page, more (#1828) ----
// **Everyone on this vilago** (#1830) is a section of the front page, before
// Tools; with nothing shared or ended there is none.
const SHARED_ROW = { kind: 'ponto', shared: true, by: 'Yuki', id: 'brave-search', account: 'Brave Search', about: 'Web search.',
  hosts: ['api.search.brave.com'], rule: 'read_and_change', groups: false, linked_at: 1793400000, own_wins: false,
  mcp: null, calls: [] };
test("The front page shows Everyone on this vilago when facts share something, and not otherwise", () => {
  const withIt = unescape(pontoCard('#setup', { ponto_shared: [SHARED_ROW] }).text());
  assert.ok(withIt.includes('Everyone on this vilago') && withIt.includes('data-setup-open="ponto-shared-brave-search"'), withIt);
  const without = unescape(pontoCard('#setup', {}).text());
  assert.ok(!without.includes('Everyone on this vilago'), without);
});
// **Accounts are one service by id base and name** (#1828): "Office 365" is
// `office-365`, which is not a second "Office".
test("A connection named Office 365 is not folded under Office; a second Stripe is", () => {
  const office = pontoConn({ id: 'office', account: 'Office' });
  const o365 = pontoConn({ id: 'office-365', account: 'Office 365' });
  let t = unescape(pontoCard('#setup', { connections: [office, o365] }).text());
  assert.ok(/data-ponto-page="office"/.test(t) && /data-ponto-page="office-365"/.test(t), t);
  assert.ok(!t.includes('2 accounts'), t);
  const run = pontoCard('#setup-ponto-row-office', { connections: [office, o365] });
  t = unescape(run.text());
  assert.ok(!t.includes('accounts') && !t.includes('Add another'), t);
  const s1 = pontoConn({ id: 'stripe', account: 'Stripe' });
  const s2 = pontoConn({ id: 'stripe-2', account: 'Stripe' });
  t = unescape(pontoCard('#setup', { connections: [s1, s2] }).text());
  assert.ok(t.includes('2 accounts') && !/data-ponto-page="stripe-2"/.test(t), t);
});

// ---- Browse & search services (#1829), on #1849's facts ----
const CATS = [{ id: 'work_docs', name: 'Work & docs' }, { id: 'developer', name: 'Developer' },
  { id: 'money', name: 'Money' }, { id: 'files_data', name: 'Files & data' }];
const svc = (id, name, category, over = {}) => ({ ...PONTO_HA, id, name, about: name + "'s own words.",
  asks_private_host: false, category, ...over });
const BROWSE = {
  ponto_categories: CATS,
  catalog: [{ ...PONTO_LINEAR, category: 'developer' }, svc('notion', 'Notion', 'work_docs'),
    svc('airtable', 'Airtable', 'files_data'), svc('airtable-mcp', 'Airtable MCP', 'files_data', { row_of: 'airtable' })],
  ponto_local_catalog: [{ id: 'context7', name: 'Context7', about: 'Library docs.', package: 'npm:@upstash/context7-mcp',
    settings: [], hosts: ['context7.com'], header: null, linked: false, category: 'developer' }],
  tools: { approved: [{ tool: 'lintr', spec: 'aqua:lintr', version: '1.2.0' }], harness: [] },
  ponto_web_search: true,
};

test("Browse & search, empty: the catalog's tiles with their counts, Popular, and the ways not listed", () => {
  const run = pontoCard('#setup-ponto-browse', BROWSE);
  const t = unescape(run.text());
  assert.ok(t.includes('placeholder="Search, or paste a link"'), t);
  const tile = (name, n) => t.includes('<span class="name">' + name + '</span><span class="line">' + n + '</span>');
  // A service with two ways in counts once; a local server counts too.
  assert.ok(tile('Work & docs', '1 service') && tile('Developer', '2 services') && tile('Money', '0 services') &&
    tile('Files & data', '1 service'), t);
  assert.ok(t.includes('Popular') && t.includes('data-setup-open="ponto-add-notion"'), t);
  assert.ok(t.includes('An MCP server') && t.includes('An SSH server') && t.includes('data-setup-open="ponto-new"') &&
    t.includes("vilago's list of services grows without an update to vilago itself."), t);
  // A tile opens its category's list.
  press(run, '[data-go]', (b) => b.dataset.go === 'setup-ponto-cat-developer');
  assert.equal(run.location.hash, '#setup-ponto-cat-developer');
  const d = unescape(run.text());
  assert.ok(d.includes('Developer') && d.includes('ponto-add-linear') && d.includes('ponto-local-context7') &&
    !d.includes('ponto-add-notion'), d);
});

test("Browse & search, typed: Ready to connect, Already installed, and Found online, each its own group", () => {
  const run = pontoCard('#setup-ponto-browse', BROWSE);
  typeIn(run, 'data-pontoq', 'lin');
  let t = unescape(run.text());
  const at = (s) => t.indexOf(s);
  assert.ok(at('Ready to connect') >= 0 && at('Ready to connect') < at('Already installed') &&
    at('Already installed') < at('Found online · an agent will check it'), t);
  assert.ok(t.includes('ponto-add-linear') && !t.includes('ponto-add-notion'), 'by name: ' + t);
  assert.ok(t.includes('lintr') && t.includes('aqua:lintr'), 'the tool installed: ' + t);
  assert.ok(t.includes('Search the web for “lin”'), t);
  // **A category's name matches its services** (#1829).
  typeIn(run, 'data-pontoq', 'work &');
  t = unescape(run.text());
  assert.ok(t.includes('ponto-add-notion') && t.includes('No tool installed here matches.'), t);
  // **The web search** (#1849): `ponto.connect {search}`, what was typed and nothing else.
  typeIn(run, 'data-pontoq', '  linear issues ');
  press(run, '[data-ponto-websearch]');
  const [sent] = sentOf(run, 'ponto.connect');
  assert.deepEqual(keysOf(sent), ['kind', 'request', 'search', 'v']);
  assert.equal(sent.search, 'linear issues');
  // Its refusal is said under the box.
  run.arrive({ v: 1, kind: 'ponto.result', request: sent.request, ok: false,
    said: "there's no web search for everyone on this vilago: paste the service's link instead" });
  assert.ok(unescape(run.text()).includes("there's no web search for everyone on this vilago"), run.text());
});

test("Browse & search, a link: its Check, which is today's job", () => {
  const run = pontoCard('#setup-ponto-browse', BROWSE);
  typeIn(run, 'data-pontoq', 'https://docs.example.com/api/keys');
  const t = unescape(run.text());
  assert.ok(t.includes('Check docs.example.com') && !t.includes('Ready to connect'), t);
  press(run, '[data-ponto-check]');
  const [sent] = sentOf(run, 'ponto.connect');
  assert.deepEqual({ ...sent, request: 'r' },
    { v: 1, kind: 'ponto.connect', request: 'r', link: 'https://docs.example.com/api/keys' });
});

test("Browse & search, no web search for everyone: the web's row is Paste its link instead", () => {
  const run = pontoCard('#setup-ponto-browse', { ...BROWSE, ponto_web_search: false });
  typeIn(run, 'data-pontoq', 'linear');
  const t = unescape(run.text());
  assert.ok(t.includes('Paste its link instead') && !t.includes('data-ponto-websearch'), t);
});

test("A search's job is known by what was searched, and its draft says an agent picked the site", () => {
  const job = { id: 'c-0123456789abcdef', state: 'looking', query: 'linear issues', found: 3, link: null, site: null,
    pages: 0, budget: 10 };
  let t = unescape(connectingCard('#setup-ponto-browse', BROWSE, [job]).text());
  assert.ok(t.includes('Searching the web for “linear issues”…') && t.includes('3 results found') &&
    t.includes('data-ponto-cancel="c-0123456789abcdef"'), t);
  const drafted = { ...job, state: 'drafted', site: 'linear.app', link: 'https://linear.app/docs', draft: PONTO_DRAFT.id };
  const picked = { ...PONTO_DRAFT, from: { link: 'https://linear.app/docs', site: 'linear.app', search: true } };
  t = unescape(connectingCard('#setup-ponto-browse', { ...BROWSE, ponto_drafts: [picked] }, [drafted]).text());
  assert.ok(t.includes('An agent picked linear.app from a web search'), t);
  t = unescape(pontoCard('#setup-ponto-draftkey-' + PONTO_DRAFT.id, { ponto_drafts: [picked] }).text());
  assert.ok(t.includes("An agent picked linear.app from a web search: check it's the service's own site before you " +
    'make a key.'), t);
});
