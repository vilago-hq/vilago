// The tasks app's tests for app/parts/46-ponto-flow.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { here, EX, HEX, unescape } from './harness.mjs';
import { row, facts, go, press } from './harness.mjs';
import { answer, bundleUpdate, opened, requests } from './harness.mjs';
import { submits, typeKey, submitKey, field } from './harness.mjs';
import { saved, shows, values, typed } from './harness.mjs';
import { PONTO_LINEAR, pontoConn, pontoFacts, pontoCard } from './harness.mjs';
import { sentOf, keysOf, typeIn, isOff } from './harness.mjs';
import { pontoKept, mcpConn, PONTO_GITHUB, githubConn } from './harness.mjs';
import { PONTO_ATLASSIAN, toAtlassianPaste, PONTO_LINEAR_CODE, RELAYED } from './harness.mjs';
import { EX_FORM, toProbe, EX_AUTHORIZE, EX_SIGNS } from './harness.mjs';
import { SSH_ED, SSH_PRINT, sshConn, sshFill } from './harness.mjs';
import { path } from './harness.mjs';
import { foldedAt } from './harness.mjs';
// **An MCP server, by hand** (Ponto step 9c): its https:// address is where
// its key goes, with no hosts, variables or check path of its own, and the
// form is sealed as the harness's golden example has it.
// **The server's hint, as the page draws it** (#1869 PR 4a): in the flow's
// own markup now, not written into a box by its wiring.
const serverHint = (run) => (unescape(run.text()).match(/<p class="hint" id="ponto-server-hint">([^<]*)<\/p>/) || [])[1] || '';
test('By hand, an MCP server: Next waits for its https address, and the form is sealed as the harness reads it', () => {
  const run = pontoCard('#setup-ponto-new');
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'form');
  let t = unescape(press(run, '[data-ponto-what]', (b) => b.dataset.pontoWhat === 'mcp'));
  assert.ok(t.includes('Its MCP address') && !t.includes('Where its API is') && !t.includes('Variables agents find it in') &&
    !t.includes('A check'), t);
  const off = () => isOff(run, '[data-ponto-next]');
  typeIn(run, 'data-pontoname', "GitHub's MCP server");
  assert.equal(off(), true, 'no address');
  typeIn(run, 'data-pontomcpurl', 'http://api.githubcopilot.com/mcp/');
  assert.equal(off(), true, 'not https');
  typeIn(run, 'data-pontomcpurl', 'https://api.githubcopilot.com/mcp/');
  assert.equal(off(), false, 'the header, as it starts');
  typeIn(run, 'data-pontoabout', 'Issues and code.');
  // **Looked at as it's pasted** (Ponto step 11c): it takes a key.
  press(run, '[data-ponto-next]');
  const [probe] = sentOf(run, 'ponto.probe');
  assert.deepEqual({ ...probe, request: 'r' }, { v: 1, kind: 'ponto.probe', request: 'r',
    form: { name: "GitHub's MCP server", about: 'Issues and code.', mcp_url: 'https://api.githubcopilot.com/mcp/' } });
  run.arrive({ ...HEX.ponto_probed, request: probe.request, sign_in: false, hosts: [] });
  t = unescape(run.text());
  assert.ok(t.includes("For GitHub's MCP server, on api.githubcopilot.com.") && !t.includes('Sign in with'), t);
  const { update, secret } = bundleUpdate(requests(run)[0].nonce, 'ponto');
  run.arrive(update);
  typeKey(run, HEX.ponto_mcp_plaintext.secret);
  submitKey(run);
  assert.deepEqual(opened(submits(run)[0], secret), HEX.ponto_mcp_plaintext);
  run.arrive(pontoKept(update.handoff, 'github-s-mcp-server',
    "GitHub's MCP server is connected: its server lists 46 tools, 30 of them marked read-only by it."));
  t = unescape(run.text());
  assert.ok(t.includes('its server lists 46 tools') && t.includes('Only the tools it marks read-only.') &&
    t.includes('All its tools, with no card. Only what may move money asks you first.'), t);
  // Back to an API: its own fields again, and the address isn't sent.
  const api = pontoCard('#setup-ponto-new');
  press(api, '[data-setupstep]', (b) => b.dataset.setupstep === 'form');
  press(api, '[data-ponto-what]', (b) => b.dataset.pontoWhat === 'mcp');
  t = unescape(press(api, '[data-ponto-what]', (b) => b.dataset.pontoWhat === 'api'));
  assert.ok(t.includes('Where its API is') && !t.includes('Its MCP address'), t);
});
// **A program's MCP server, by hand** (Ponto step 10a3): where it comes
// from, its exact version and how it starts, beside the hosts its key goes
// to, and the form sealed as the harness's golden example has it. It isn't
// at an address, so it's never probed.
test("By hand, a program's MCP server: Next waits for its version and program, and the form is sealed as the harness reads it", () => {
  const run = pontoCard('#setup-ponto-new');
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'form');
  let t = unescape(press(run, '[data-ponto-what]', (b) => b.dataset.pontoWhat === 'local'));
  assert.ok(t.includes('Where it comes from') && t.includes('How it starts') && !t.includes('Its MCP address') &&
    !t.includes('Variables agents find it in') && !t.includes('A check'), t);
  const off = () => isOff(run, '[data-ponto-next]');
  const form = HEX.ponto_local_plaintext.ponto.form;
  typeIn(run, 'data-pontoname', form.name);
  typeIn(run, 'data-pontoabout', form.about);
  typeIn(run, 'data-pontohosts', form.hosts.join(' '));
  typeIn(run, 'data-pontotool', form.local.tool);
  assert.equal(off(), true, 'no version');
  typeIn(run, 'data-pontoversion', form.local.version);
  assert.equal(off(), true, 'no program');
  typeIn(run, 'data-pontocmd', ' ' + form.local.command.join('  ') + ' ');
  typeIn(run, 'data-pontovals', form.local.env.join(' '));
  assert.equal(off(), false, 'the header, as it starts');
  press(run, '[data-ponto-next]');
  assert.equal(sentOf(run, 'ponto.probe').length, 0, 'a program is never probed');
  t = unescape(run.text());
  assert.ok(t.includes("For GitHub's MCP server, on api.github.com."), t);
  const { update, secret } = bundleUpdate(requests(run)[0].nonce, 'ponto');
  run.arrive(update);
  typeKey(run, HEX.ponto_local_plaintext.secret);
  submitKey(run);
  assert.deepEqual(opened(submits(run)[0], secret), HEX.ponto_local_plaintext);
  run.arrive(pontoKept(update.handoff, 'github-s-mcp-server',
    "GitHub's MCP server is connected: its server lists 2 tools, 1 of them marked read-only by it."));
  t = unescape(run.text());
  assert.ok(t.includes('Only the tools it marks read-only.') &&
    t.includes('All its tools, with no card. Only what may move money asks you first.'), t);
});
// **Found in the MCP registry** (Ponto step 10c1): a search sent once,
// its servers shown with who published them; a way picked from a search
// asks again by its server's name, as the harness's golden example has
// it, and its answer fills the form, saying what it needs and that the
// hosts are its person's to say. A refused way has no Use.
test("A program's MCP server found in the MCP registry fills the form", () => {
  const run = pontoCard('#setup-ponto-new');
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'form');
  let t = unescape(press(run, '[data-ponto-what]', (b) => b.dataset.pontoWhat === 'local'));
  assert.ok(t.includes('Find it in the MCP registry') && t.includes('Or say where it comes from yourself, below.'), t);
  typeIn(run, 'data-pontoregq', ' demo ');
  const look = () => run.el('list').querySelectorAll('[data-ponto-reg]')[0];
  look().onclick();
  look().onclick();
  let sent = sentOf(run, 'ponto.registry');
  assert.equal(sent.length, 1, 'once');
  assert.deepEqual({ ...sent[0], request: 'r' }, { ...HEX.ponto_registry, request: 'r', query: 'demo' });
  assert.ok(run.text().includes('Asking the MCP registry'), run.text());
  const found = HEX.ponto_registry_found;
  run.arrive({ ...found, request: 'ffffffffffffffff' });
  assert.ok(run.text().includes('Asking the MCP registry'), 'another lookup\'s answer is not ours');
  const server = found.servers[0];
  const searched = { ...server, ways: [{ ...server.ways[0], program: null },
    { tool: 'npm:two-keys', version: '1.0.0', env: [], needs: [], said: [], program: null, args: [],
      refused: 'It needs 2 secrets (A_KEY, B_KEY), and a connection holds one key.' }] };
  run.arrive({ ...found, request: sent[0].request, query: 'demo', servers: [searched] });
  t = unescape(run.text());
  assert.ok(t.includes('Demo 1.2.3') && t.includes('io.github.example/demo, published by the GitHub account example.') &&
    t.includes('npm:@example/demo-mcp 1.2.3') && t.includes('It needs 2 secrets (A_KEY, B_KEY)'), t);
  assert.equal(run.el('list').querySelectorAll('[data-ponto-reg-use]').length, 1, 'no Use for a refused way');
  // **Picked from a search: asked again by its name**, for its program.
  // What was typed before is replaced, though Setup keeps typing across a
  // render.
  typeIn(run, 'data-pontotool', 'npm:typed-before');
  typeIn(run, 'data-pontocmd', 'typed-before');
  press(run, '[data-ponto-reg-use]');
  sent = sentOf(run, 'ponto.registry');
  assert.equal(sent.length, 2);
  assert.deepEqual({ ...sent[1], request: 'r' }, { ...HEX.ponto_registry, request: 'r' });
  run.arrive({ ...found, request: sent[1].request });
  t = unescape(run.text());
  assert.ok(t.includes('Filled in from io.github.example/demo, as the registry gives it.') &&
    t.includes("It needs DEMO_URL: Your instance's address. Add it.") && t.includes('It can also be given DEMO_DEBUG.'), t);
  const val = (k) => run.el('list').querySelectorAll('[' + k + ']')[0].value;
  assert.deepEqual([val('data-pontoname'), val('data-pontoabout'), val('data-pontotool'), val('data-pontoversion'),
    val('data-pontocmd'), val('data-pontovals')],
    ['Demo', 'Its notes.', 'npm:@example/demo-mcp', '1.2.3', 'demo-mcp stdio', 'DEMO_TOKEN={key} DEMO_REGION=eu']);
  assert.equal(isOff(run, '[data-ponto-next]'), true, 'its hosts are its person\'s to say');
  typeIn(run, 'data-pontohosts', 'api.example.com');
  assert.equal(isOff(run, '[data-ponto-next]'), false);
  // **The way picked, by its package** (j2's N2 on #1498): gone from the
  // name's answer, it's said, and nothing more is filled.
  typeIn(run, 'data-pontoregq', 'demo');
  press(run, '[data-ponto-reg]');
  sent = sentOf(run, 'ponto.registry');
  run.arrive({ ...found, request: sent[2].request, query: 'demo', servers: [searched] });
  press(run, '[data-ponto-reg-use]');
  sent = sentOf(run, 'ponto.registry');
  run.arrive({ ...found, request: sent[3].request, servers: [{ ...server, ways: [{ ...server.ways[0], tool: 'npm:@example/other' }] }] });
  t = unescape(run.text());
  assert.ok(t.includes("It doesn't offer npm:@example/demo-mcp any more. Pick one of its ways again."), t);
  // **A name's answer used at once**, and what went wrong said.
  typeIn(run, 'data-pontoregq', 'io.github.nope/x');
  press(run, '[data-ponto-reg]');
  sent = sentOf(run, 'ponto.registry');
  run.arrive({ ...found, request: sent[4].request, query: 'io.github.nope/x', ok: false,
    said: 'the MCP registry has no server called io.github.nope/x.', servers: [] });
  assert.ok(unescape(run.text()).includes('the MCP registry has no server called io.github.nope/x.'), run.text());
});
// **A program that takes no key** (Ponto step 10c2): {key} nowhere and no
// host, so Next doesn't wait for one; its Connect has no key to paste, says
// it reaches nothing, and seals the form alone, as the harness's golden
// example has it. Its page says it takes none, with no key to replace.
test("A program that takes no key is connected with none pasted", () => {
  const run = pontoCard('#setup-ponto-new');
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'form');
  press(run, '[data-ponto-what]', (b) => b.dataset.pontoWhat === 'local');
  const form = HEX.ponto_keyless_plaintext.ponto.form;
  typeIn(run, 'data-pontoname', form.name);
  typeIn(run, 'data-pontoabout', form.about);
  typeIn(run, 'data-pontotool', form.local.tool);
  typeIn(run, 'data-pontoversion', form.local.version);
  typeIn(run, 'data-pontocmd', form.local.command.join(' '));
  typeIn(run, 'data-pontovals', 'API_KEY={key}');
  assert.equal(isOff(run, '[data-ponto-next]'), true, 'a key needs its hosts');
  typeIn(run, 'data-pontovals', form.local.env.join(' '));
  assert.equal(isOff(run, '[data-ponto-next]'), false, 'one that takes no key needs none');
  press(run, '[data-ponto-next]');
  const { update, secret } = bundleUpdate(requests(run)[0].nonce, 'ponto');
  run.arrive(update);
  let t = unescape(run.text());
  assert.ok(t.includes("It takes no key, so there's nothing to paste. It reaches nothing outside this machine.") &&
    !t.includes('data-setupkey') && t.includes('>Connect<'), t);
  press(run, '[data-setup-submit]');
  assert.deepEqual(opened(submits(run)[0], secret), HEX.ponto_keyless_plaintext);
  // **Its page**: it takes no key, and reaches nothing.
  const conn = { ...mcpConn({ url: undefined, program: 'npm:@modelcontextprotocol/server-memory 2.0.1' }), hosts: [],
    local: { tool: 'npm:@modelcontextprotocol/server-memory', version: '2.0.1', now: false, runtime: 'Node 26.13.0',
      keyless: true, updates: true, looked_at: null, newer: null, said: null, changed: false, back: null } };
  t = unescape(pontoCard('#setup-ponto-row-github-s-mcp-server', { connections: [conn] }).text());
  assert.ok(t.includes('It takes none.') && t.includes('Nothing outside this machine') && !t.includes('Replace the key') &&
    !t.includes('Your key goes to'), t);
  // **Nothing to revoke or hand in** (j2's F1 on #1499).
  const page = pontoCard('#setup-ponto-row-github-s-mcp-server', { connections: [conn], agents: EX.facts.agents });
  // **Nor for any MCP server** (j2 on #1499): a local one with a key, or a
  // remote one, though agents are there to offer it to.
  for (const c of [{ ...conn, local: { ...conn.local, keyless: false } }, mcpConn()]) {
    assert.ok(!unescape(pontoCard('#setup-ponto-row-github-s-mcp-server', { connections: [c], agents: EX.facts.agents })
      .text()).includes('The real key'), JSON.stringify(c));
  }
  t = unescape(page.text());
  assert.ok(!/revoke/i.test(t) && !t.includes('The real key') &&
    t.includes('Disconnect stops it and removes what was installed for it.'), t);
  press(page, '[data-ponto-unlink]');
  const [unlink] = sentOf(page, 'ponto.unlink');
  page.arrive({ ...HEX.ponto_result, request: unlink.request, id: conn.id });
  page.arrive(pontoFacts({ connections: [] }));
  t = unescape(page.text());
  assert.ok(t.includes("Disconnected. It took no key, so there's nothing to revoke.") && !t.includes('a task for that'), t);
});
// **A local server drafted by its registry name** (Ponto step 10c3): its
// row says so; Look opens the program form, prefilled with its name, words,
// hosts and settings, said to be its agent's word, and its server looked up
// once by that name; Use keeps its settings over the registry's; and it's
// sealed as a form, never as a draft.
test("A local server's draft opens the program form, prefilled and looked up", () => {
  const draft = { id: 'd-0123456789abcdef', by: 'Kvar - j4', at: 1, name: 'Demo', about: 'Its notes.',
    mcp_server: 'io.github.example/demo', hosts: ['api.example.com'],
    settings: ['DEMO_REGION=us', 'DEMO_FILE=notes.jsonl', 'DEMO_TOKEN=junk'], refused: null };
  let t = unescape(pontoCard('#setup-ponto', { ponto_drafts: [draft] }).text());
  assert.ok(t.includes('Drafted for you') && t.includes('from the MCP registry, by Kvar - j4'), t);
  const run = pontoCard('#setup-ponto-draft-' + draft.id, { ponto_drafts: [draft] });
  t = unescape(run.text());
  assert.ok(t.includes('Drafted by Kvar - j4 as io.github.example/demo. Its name, hosts and settings are its word') &&
    t.includes('Asking the MCP registry'), t);
  let sent = sentOf(run, 'ponto.registry');
  assert.equal(sent.length, 1, 'looked up once');
  assert.deepEqual({ ...sent[0], request: 'r' }, { ...HEX.ponto_registry, request: 'r' });
  run.arrive({ ...HEX.ponto_registry_found, request: sent[0].request });
  run.text();
  assert.equal(sentOf(run, 'ponto.registry').length, 1, 'not again once answered');
  press(run, '[data-ponto-reg-use]');
  const val = (k) => run.el('list').querySelectorAll('[' + k + ']')[0].value;
  assert.deepEqual([val('data-pontoname'), val('data-pontoabout'), val('data-pontotool'), val('data-pontocmd'), val('data-pontovals')],
    ['Demo', 'Its notes.', 'npm:@example/demo-mcp', 'demo-mcp stdio', 'DEMO_TOKEN={key} DEMO_REGION=us DEMO_FILE=notes.jsonl']);
  // **Its settings, said as its agent's** (j2's F1 on #1501): both values
  // where one replaced the registry's, and none where the key goes.
  t = unescape(run.text());
  assert.ok(t.includes("DEMO_REGION=us is Kvar - j4's; the registry gives eu.") &&
    t.includes("DEMO_FILE=notes.jsonl is Kvar - j4's.") &&
    t.includes("DEMO_TOKEN=junk is Kvar - j4's, and isn't used: the registry puts your key there."), t);
  assert.equal(val('data-pontohosts'), 'api.example.com');
  press(run, '[data-ponto-next]');
  const { update, secret } = bundleUpdate(requests(run)[0].nonce, 'ponto');
  run.arrive(update);
  // **Its hosts, flagged as its agent's choice** on Paste, as step 6 does.
  t = unescape(run.text());
  assert.ok(t.includes("Your key goes to api.example.com: Kvar - j4 chose it, and the registry doesn't say where."), t);
  typeKey(run, 'madeup-0123456789abcdef');
  submitKey(run);
  const sealed = opened(submits(run)[0], secret).ponto;
  assert.ok(sealed.form && !sealed.draft, JSON.stringify(sealed));
  assert.deepEqual(sealed.form.local.env, ['DEMO_TOKEN={key}', 'DEMO_REGION=us', 'DEMO_FILE=notes.jsonl']);
  // **Keyless, with a host its person typed too**: only the draft's is
  // flagged, as where it reaches.
  const free = pontoCard('#setup-ponto-draft-' + draft.id, { ponto_drafts: [draft] });
  free.text();
  const asked = sentOf(free, 'ponto.registry');
  const keyless = HEX.ponto_registry_found.servers[0];
  free.arrive({ ...HEX.ponto_registry_found, request: asked[0].request,
    servers: [{ ...keyless, ways: [{ ...keyless.ways[0], env: ['DEMO_REGION=eu'] }] }] });
  press(free, '[data-ponto-reg-use]');
  typeIn(free, 'data-pontohosts', 'api.example.com own.example.com');
  press(free, '[data-ponto-next]');
  free.arrive(bundleUpdate(requests(free)[0].nonce, 'ponto').update);
  t = unescape(free.text());
  assert.ok(t.includes("It takes no key") && t.includes("It reaches api.example.com: Kvar - j4 chose it.") &&
    !t.includes('own.example.com: Kvar'), t);
  // **One that can't be connected now** is a draft's page, with Dismiss.
  const gone = pontoCard('#setup-ponto-draft-' + draft.id,
    { ponto_drafts: [{ ...draft, refused: 'Demo is connected already' }] });
  t = unescape(gone.text());
  assert.ok(t.includes("Demo can't be connected now") && t.includes('data-ponto-dismiss=') &&
    !t.includes('Find it in the MCP registry'), t);
  assert.equal(sentOf(gone, 'ponto.registry').length, 0);
});
// **An MCPB bundle** (Ponto step 10b4b): its address and its hash, and
// nothing for how it starts, which its manifest says; sealed with no
// command.
test("By hand, an MCPB bundle's server needs no program, and is sealed with none", () => {
  const run = pontoCard('#setup-ponto-new');
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'form');
  let t = unescape(press(run, '[data-ponto-what]', (b) => b.dataset.pontoWhat === 'local'));
  assert.ok(t.includes("mcpb: and its bundle's https:// address") && t.includes('For a bundle, its SHA-256.') &&
    t.includes('Nothing for a bundle, whose manifest says.'), t);
  const off = () => isOff(run, '[data-ponto-next]');
  typeIn(run, 'data-pontoname', 'Black Duck');
  typeIn(run, 'data-pontohosts', 'api.example.com');
  typeIn(run, 'data-pontotool', 'npm:demo-mcp');
  typeIn(run, 'data-pontoversion', '1.0.0');
  typeIn(run, 'data-pontovals', 'gateway_key={key}');
  assert.equal(off(), true, 'a package names its program');
  typeIn(run, 'data-pontotool', ' mcpb:https://github.com/o/r/releases/download/v1/x.mcpb ');
  typeIn(run, 'data-pontoversion', 'ab'.repeat(32));
  assert.equal(off(), false, 'a bundle names none');
  press(run, '[data-ponto-next]');
  const { update, secret } = bundleUpdate(requests(run)[0].nonce, 'ponto');
  run.arrive(update);
  typeKey(run, 'madeup-0123456789abcdef');
  submitKey(run);
  const local = opened(submits(run)[0], secret).ponto.form.local;
  assert.deepEqual([local.tool, local.version, local.command, local.env],
    ['mcpb:https://github.com/o/r/releases/download/v1/x.mcpb', 'ab'.repeat(32), [], ['gateway_key={key}']]);
});
// **A program said now** (Ponto step 10b4): only what's been out a week, as
// it starts, and `now` sealed only when its person chooses it.
test("By hand, a program's version can be installed now, though under a week old", () => {
  const run = pontoCard('#setup-ponto-new');
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'form');
  let t = unescape(press(run, '[data-ponto-what]', (b) => b.dataset.pontoWhat === 'local'));
  assert.ok(t.includes("Only what's been out a week") && t.includes('This version now'), t);
  const form = HEX.ponto_local_plaintext.ponto.form;
  typeIn(run, 'data-pontoname', form.name);
  typeIn(run, 'data-pontohosts', form.hosts.join(' '));
  typeIn(run, 'data-pontotool', form.local.tool);
  typeIn(run, 'data-pontoversion', form.local.version);
  typeIn(run, 'data-pontocmd', form.local.command.join(' '));
  typeIn(run, 'data-pontovals', form.local.env.join(' '));
  press(run, '[data-ponto-now]', (b) => b.dataset.pontoNow === 'now');
  press(run, '[data-ponto-next]');
  const { update, secret } = bundleUpdate(requests(run)[0].nonce, 'ponto');
  run.arrive(update);
  typeKey(run, HEX.ponto_local_plaintext.secret);
  submitKey(run);
  const sealed = opened(submits(run)[0], secret);
  assert.equal(sealed.ponto.form.local.now, true);
  // Back to a week: `now` isn't said at all.
  const again = pontoCard('#setup-ponto-new');
  press(again, '[data-setupstep]', (b) => b.dataset.setupstep === 'form');
  press(again, '[data-ponto-what]', (b) => b.dataset.pontoWhat === 'local');
  press(again, '[data-ponto-now]', (b) => b.dataset.pontoNow === 'now');
  t = unescape(press(again, '[data-ponto-now]', (b) => b.dataset.pontoNow === 'week'));
  assert.ok(t.includes('aria-pressed="true"'), t);
});
// **A program's MCP server's page** (Ponto step 10a3): what runs, where
// a remote one has its address, with its tools, and no trust switch
// (#2039).
test("A program's MCP server's page says what runs, with its tools", () => {
  const local = mcpConn({ url: undefined, program: 'github:github/github-mcp-server 0.20.1' });
  const t = unescape(pontoCard('#setup-ponto-row-github-s-mcp-server', { connections: [local] }).text());
  assert.ok(t.includes('Runs here: github:github/github-mcp-server 0.20.1') &&
    t.includes('46 tools, 1 marked read-only by it') && !t.includes('Trust its read-only marks'), t);
});
// **A local server's updates** (Ponto step 10b5): its version and runtime;
// that it's the newest, or the newer one the day's look found, with
// Install; one under a week old installed only "now"; Back to the one an
// update replaced; each sent once, golden as the wire format's, and its
// answer said; a change to its files, and a "now" it was installed with,
// said; and none of it for one Setup can't update.
test("A local server's page offers its newer version and Back, each sent once", () => {
  const day = 86400;
  const now = Math.floor(Date.now() / 1000);
  const conn = (l = {}) => ({ ...mcpConn({ url: undefined, program: 'npm:@x/memory 2.1.0' }),
    local: { tool: 'npm:@x/memory', version: '2.1.0', now: false, runtime: 'Node 26.13.0', updates: true,
      looked_at: now - 3600, newer: null, said: null, changed: false, back: null, ...l } });
  const page = (l) => pontoCard('#setup-ponto-row-github-s-mcp-server', { connections: [conn(l)] });
  let t = unescape(page().text());
  assert.ok(t.includes('Its version') && t.includes('2.1.0, on Node 26.13.0') && t.includes('Its updates') &&
    t.includes("It's the newest, as of 1 hour ago.") && !t.includes('data-ponto-update') &&
    !t.includes('data-ponto-revert') && !t.includes('before it was a week old'), t);
  t = unescape(page({ looked_at: null }).text());
  assert.ok(t.includes('Its newest is looked for once a day.'), t);
  t = unescape(page({ said: "registry.npmjs.org answered 503" }).text());
  assert.ok(t.includes("Its newest couldn't be looked for: registry.npmjs.org answered 503"), t);
  t = unescape(page({ changed: true, now: true }).text());
  assert.ok(t.includes('Its files changed since they were installed.') &&
    t.includes('You said to install this version before it was a week old.'), t);
  // **A week old: Install.**
  const run = page({ newer: { version: '2.2.0', published: now - 10 * day, waits_until: now - 3 * day } });
  t = unescape(run.text());
  assert.ok(t.includes('2.2.0 is out, published ') &&
    t.includes("It's installed beside this one, which stays until it has listed its tools.") &&
    t.includes('>Install 2.2.0<'), t);
  run.text();
  const b = run.el('list').querySelectorAll('[data-ponto-update]')[0];
  b.onclick();
  b.onclick();
  let sent = sentOf(run, 'ponto.update');
  assert.equal(sent.length, 1, 'once');
  assert.deepEqual({ ...sent[0], request: 'r' }, { ...HEX.ponto_update, request: 'r', id: 'github-s-mcp-server' });
  assert.ok(run.text().includes('Installing 2.2.0…') && !run.text().includes('data-ponto-update'), run.text());
  run.arrive({ ...HEX.ponto_result, request: sent[0].request, id: 'github-s-mcp-server',
    said: 'Memory is updated to 2.2.0: its server lists 9 tools. Back puts 2.1.0 back.' });
  assert.ok(run.text().includes('Memory is updated to 2.2.0: its server lists 9 tools.'), run.text());
  // **Under a week old: Install now**, which says so.
  const young = page({ newer: { version: '2.2.0', published: now - 2 * day, waits_until: now + 5 * day } });
  t = unescape(young.text());
  assert.ok(t.includes("It's under a week old, and most poisoned releases are caught within days") &&
    t.includes('>Install 2.2.0 now<'), t);
  press(young, '[data-ponto-update]');
  assert.equal(sentOf(young, 'ponto.update')[0].now, true);
  // **Back**, refused: said, and offered again.
  const back = page({ back: '2.0.0' });
  t = unescape(back.text());
  assert.ok(t.includes('>Back to 2.0.0<'), t);
  press(back, '[data-ponto-revert]');
  sent = sentOf(back, 'ponto.revert');
  assert.deepEqual({ ...sent[0], request: 'r' }, { ...HEX.ponto_revert, request: 'r', id: 'github-s-mcp-server' });
  assert.ok(back.text().includes('Putting 2.0.0 back…'), back.text());
  back.arrive({ ...HEX.ponto_result, request: sent[0].request, id: 'github-s-mcp-server', ok: false,
    said: "Memory wasn't put back: 2.0.0's files aren't as they were installed, so install it again instead" });
  t = unescape(back.text());
  assert.ok(t.includes("2.0.0's files aren't as they were installed") && t.includes('data-ponto-revert'), t);
  // **Deprecated** (j2's N3 on #1505): said in its maintainers' words, and
  // their current version offered, though its number is lower.
  t = unescape(page({ version: '2026.8.31', deprecated: 'Use 1.0.0 and on',
    newer: { version: '2.1.4', published: now - 10 * day, waits_until: now - 3 * day } }).text());
  assert.ok(t.includes('Its maintainers deprecated 2026.8.31 on npm: \u201cUse 1.0.0 and on\u201d') &&
    t.includes('2.1.4 is their current version, published ') && t.includes('>Install 2.1.4<'), t);
  t = unescape(page({ deprecated: 'Unmaintained' }).text());
  assert.ok(t.includes('Its maintainers deprecated 2.1.0 on npm: \u201cUnmaintained\u201d') &&
    t.includes('No other version is offered, as of 1 hour ago.') && !t.includes("It's the newest"), t);
  // **What Setup's list counts as reads** (Ponto 10d), or why none do.
  t = unescape(page({ reads: [{ route: 'POST /v2/map', keys: null },
    { route: 'POST /v2/search', keys: ['query', 'limit'] }] }).text());
  assert.ok(t.includes("Setup's list counts these as reads, though they're sent as changes, so they run under " +
    'read only too: POST /v2/map; POST /v2/search, when its body has only the fields listed for it.'), t);
  t = unescape(page({ reads: [], reads_off: "its hosts aren't only api.firecrawl.dev" }).text());
  assert.ok(t.includes("Setup's list counts some of its requests as reads, but not for this one: its hosts aren't " +
    'only api.firecrawl.dev.'), t);
  t = unescape(page({ reads: [], reads_off: null }).text());
  assert.ok(!t.includes('as reads'), t);
  // **None of it where Setup can't update it**, or for another kind.
  t = unescape(page({ updates: false, back: '2.0.0' }).text());
  assert.ok(t.includes('2.1.0, on Node 26.13.0') && !t.includes('Its updates') && !t.includes('data-ponto-revert'), t);
  t = unescape(pontoCard('#setup-ponto-row-github-s-mcp-server', { connections: [mcpConn()] }).text());
  assert.ok(!t.includes('Its version') && !t.includes('Its updates'), t);
});
// **An MCP server's page** (Ponto step 9c): its address and its tools in
// their server's words, with their marks; its rules saved in `ponto.rules`,
// with no trust switch (#2039); and none of that on a web API's page.
test("An MCP server's page lists its tools, and saves its rules with no trust switch", () => {
  const list = unescape(pontoCard('#setup', { connections: [mcpConn()] }).text());
  assert.ok(list.includes('reads and changes freely · 46 tools'), list);
  const run = pontoCard('#setup-ponto-row-github-s-mcp-server', { connections: [mcpConn()] });
  let t = unescape(run.text());
  assert.ok(t.includes('https://api.githubcopilot.com/mcp/') &&
    t.includes('46 tools, 1 marked read-only by it (of the first 2)'), t);
  assert.ok(t.includes('Read-only, by its own mark: Who you are.') && t.includes('May change something: Makes an issue.') &&
    t.includes('And 44 more.'), t);
  assert.ok(t.includes('Only the tools it marks read-only.') &&
    t.includes('All its tools, with no card. Only what may move money asks you first.'), t);
  assert.ok(!t.includes('data-ponto-trust') && !t.includes('Trust its') && !t.includes('data-ponto-approve'), t);
  assert.equal(isOff(run, '[data-ponto-save]'), true, 'nothing changed');
  press(run, '[data-ponto-rule]', (b) => b.dataset.pontoRule === 'read_only');
  assert.equal(isOff(run, '[data-ponto-save]'), false);
  press(run, '[data-ponto-save]');
  const [sent] = sentOf(run, 'ponto.rules');
  assert.deepEqual({ ...sent, request: 'r' }, { ...HEX.ponto_rules, request: 'r', id: 'github-s-mcp-server',
    rule: 'read_only', groups: false });
  run.arrive({ ...HEX.ponto_result, request: sent.request, id: 'github-s-mcp-server' });
  assert.ok(run.text().includes('Saved.'), run.text());
  // Not listed yet: said, and no tools.
  const fresh = pontoCard('#setup-ponto-row-github-s-mcp-server',
    { connections: [mcpConn({ listed_at: null, tools: [], tools_count: 0, pin: null })] });
  assert.ok(unescape(fresh.text()).includes("Not listed yet: your agents' first turn lists them."), fresh.text());
  // A web API's page has no tools, and its rules carry no switch.
  const web = pontoCard('#setup-ponto-row-linear', { connections: [pontoConn()] });
  assert.ok(!web.text().includes('Its tools'), web.text());
  press(web, '[data-ponto-rule]', (b) => b.dataset.pontoRule === 'read_only');
  press(web, '[data-ponto-save]');
  assert.ok(!('trusts_hints' in sentOf(web, 'ponto.rules')[0]));
});
test('Sign in with GitHub: the card asks for a code, shows it with GitHub\'s page, then the rules', () => {
  const run = pontoCard('#setup-ponto-add-github', { catalog: [PONTO_GITHUB, PONTO_LINEAR] });
  let t = unescape(run.text());
  assert.ok(t.includes('Sign in with GitHub') && t.includes('Paste a key instead') &&
    t.includes("You'll sign in on GitHub's own page"), t);
  t = unescape(press(run, '[data-ponto-signin]'));
  assert.ok(t.includes('Asking GitHub for a code') && t.includes('Start again'), t);
  const [sent] = sentOf(run, 'ponto.sign_in');
  assert.deepEqual({ ...sent, request: 'r' }, { ...HEX.ponto_sign_in, request: 'r' });
  run.arrive({ ...HEX.ponto_code, request: 'f0f0f0f0f0f0f0f0' });
  assert.ok(!run.text().includes('WDJB-MJHT'), "another sign-in's code isn't this one's");
  run.arrive({ ...HEX.ponto_code, request: sent.request });
  t = unescape(run.text());
  assert.ok(t.includes('Sign in on GitHub') && t.includes('WDJB-MJHT') && t.includes('Open github.com') &&
    t.includes('Copy the code'), t);
  press(run, '[data-ponto-verify]');
  assert.deepEqual(run.opened, ['https://github.com/login/device']);
  let copied = null;
  run.sandbox.navigator = { clipboard: { writeText: async (x) => { copied = x; } } };
  press(run, '[data-ponto-copy]');
  assert.equal(copied, 'WDJB-MJHT');
  run.arrive({ ...HEX.ponto_result, request: sent.request, id: 'github', said: 'GitHub is connected, signed in as hiroyuki.' });
  run.arrive(pontoFacts({ catalog: [PONTO_GITHUB], connections: [githubConn({ rule: 'read_and_change' })] }));
  t = unescape(run.text());
  assert.ok(t.includes('GitHub is connected, signed in as hiroyuki.') && t.includes('What may your agents do with it?'), t);
  assert.ok(!t.includes('connected already'), 'fresh facts with it connected keep the flow: ' + t);
  press(run, '[data-ponto-rule]', (b) => b.dataset.pontoRule === 'read_only');
  press(run, '[data-ponto-done]');
  const [rules] = sentOf(run, 'ponto.rules');
  assert.deepEqual([rules.id, rules.rule], ['github', 'read_only']);
  // Paste a key is still there, and an entry with no sign-in starts as before.
  const paste = pontoCard('#setup-ponto-add-github', { catalog: [PONTO_GITHUB] });
  t = unescape(press(paste, '[data-ponto-paste]'));
  assert.ok(t.includes('Make a key on GitHub'), t);
  const linear = unescape(pontoCard('#setup-ponto-add-linear').text());
  assert.ok(!linear.includes('data-ponto-signin') && linear.includes('data-setupstep="make"'), linear);
});
// **A sign-in that doesn't connect**, and a page that isn't the provider's:
// said, with Start again, which asks with a new request; nothing opened.
test("A sign-in sends the person only to the provider's own page, and says why one didn't connect", () => {
  const run = pontoCard('#setup-ponto-add-github', { catalog: [PONTO_GITHUB] });
  press(run, '[data-ponto-signin]');
  let [sent] = sentOf(run, 'ponto.sign_in');
  // A code that isn't plain letters, digits and dashes isn't shown.
  run.arrive({ ...HEX.ponto_code, request: sent.request, user_code: 'WDJB MJHT <b>1 - Allow</b>' });
  assert.ok(unescape(run.text()).includes('Asking GitHub for a code'), run.text());
  for (const u of ['https://evil.example.com/login/device', 'http://github.com/login/device',
    'https://github.com.evil.example/login/device']) {
    run.arrive({ ...HEX.ponto_code, request: sent.request, verification_uri: u });
    const t = unescape(run.text());
    assert.ok(t.includes("That page isn't GitHub's") && !t.includes('WDJB-MJHT') && !t.includes('data-ponto-verify'), u + ': ' + t);
    assert.deepEqual(run.opened, [], u);
  }
  run.arrive({ ...HEX.ponto_result, request: sent.request, id: 'github', ok: false,
    said: 'You said no on GitHub\'s page, so nothing was connected.' });
  let t = unescape(run.text());
  assert.ok(t.includes("GitHub isn't connected") && t.includes("You said no on GitHub's page") &&
    t.includes('Nothing was kept.'), t);
  press(run, '[data-ponto-signin]');
  const both = sentOf(run, 'ponto.sign_in');
  assert.equal(both.length, 2);
  assert.notEqual(both[1].request, both[0].request, 'a new request, which ends the one before');
  t = unescape(run.text());
  assert.ok(t.includes('Asking GitHub for a code') && !t.includes("isn't connected"), t);
});
test("Atlassian's key goes with its person's email and site, sealed beside it", () => {
  const about = unescape(pontoCard('#setup-ponto-add-atlassian', { catalog: [PONTO_ATLASSIAN] }).text());
  assert.ok(about.includes('your-site.atlassian.net and api.atlassian.com, and nowhere else.'), about);
  const { run, secret } = toAtlassianPaste();
  let t = unescape(run.text());
  assert.ok(t.includes('The email you sign in to Atlassian with') && t.includes('Your Atlassian site') &&
    t.includes('Its name, the part before .atlassian.net.') && t.includes('data-setupkey'), t);
  typeIn(run, 'data-ponto-username', ' yuki@example.com ');
  typeIn(run, 'data-ponto-site', 'https://Acme.atlassian.net/jira/');
  typeKey(run, 'ATATT3x-0123456789');
  assert.ok(!isOff(run, '[data-setup-submit]'), 'both there');
  t = submitKey(run);
  const [sub] = submits(run);
  assert.deepEqual(opened(sub, secret).ponto,
    { catalog: 'atlassian', username: 'yuki@example.com', site: 'acme' });
  assert.equal(opened(sub, secret).secret, 'ATATT3x-0123456789');
  // Without one, nothing is sent.
  for (const [user, site] of [['', 'acme'], ['yuki@example.com', ''], ['yuki@example.com', 'acme.evil.com'],
    ['yuki:x@example.com', 'acme']]) {
    const { run: r } = toAtlassianPaste();
    if (user) typeIn(r, 'data-ponto-username', user);
    if (site) typeIn(r, 'data-ponto-site', site);
    typeKey(r, 'ATATT3x-0123456789');
    assert.ok(isOff(r, '[data-setup-submit]'), user + ' ' + site);
    submitKey(r);
    assert.equal(submits(r).length, 0, 'nothing sent: ' + user + ' ' + site);
  }
  // An entry that asks nothing seals nothing more.
  const linear = pontoCard('#setup-ponto-add-linear');
  assert.ok(!unescape(linear.text()).includes('your-site'));
});
// **Trello's API key, filled in beside its token** (`Asks::value`, j2 on
// t4204): its field, the paste waits for it, and it's sealed as `value`.
test("Trello's API key is filled in beside its token, and sealed as its value", () => {
  const TRELLO = { ...PONTO_ATLASSIAN, id: 'trello', name: 'Trello', hosts: ['api.trello.com'], env: ['TRELLO_TOKEN'],
    placeholder: 'vilago-secret:trello', asks: { value: { label: "Your Power-Up's API key", env: ['TRELLO_API_KEY'] } } };
  const to = () => {
    const run = pontoCard('#setup-ponto-add-trello', { catalog: [TRELLO] });
    run.text();
    press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make');
    press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste');
    const b = bundleUpdate(requests(run).at(-1).nonce, 'ponto');
    run.arrive(b.update);
    return { run, secret: b.secret };
  };
  const { run, secret } = to();
  const t = unescape(run.text());
  assert.ok(t.includes("Your Power-Up's API key") && !t.includes('data-ponto-username') && !t.includes('data-ponto-site'), t);
  typeKey(run, 'ATTA0123456789');
  assert.ok(isOff(run, '[data-setup-submit]'), 'no key yet');
  typeIn(run, 'data-ponto-value', ' ab12cd34 ');
  typeKey(run, 'ATTA0123456789');
  assert.ok(!isOff(run, '[data-setup-submit]'), 'both there');
  submitKey(run);
  assert.deepEqual(opened(submits(run)[0], secret).ponto, { catalog: 'trello', value: 'ab12cd34' });
  const { run: r } = to();
  typeIn(r, 'data-ponto-value', 'two words');
  typeKey(r, 'ATTA0123456789');
  assert.ok(isOff(r, '[data-setup-submit]'), 'one word only');
});
// **AWS's default region, optional, beside its key id** (`Asks::region`,
// Ponto step 18c profiles): its field, the paste goes without it, sealed as
// `region` in lower case where given, and held back for one that isn't a
// region. R2's own, which the catalog fixes, is never asked.
test("AWS's default region is optional beside its key id, and R2's own is never asked", () => {
  const AWS = { ...PONTO_ATLASSIAN, id: 'aws', name: 'Amazon Web Services', hosts: ['amazonaws.com'],
    env: ['AWS_SECRET_ACCESS_KEY'], placeholder: 'vilago-secret:aws',
    asks: { value: { label: "The access key's ID", env: ['AWS_ACCESS_KEY_ID'] },
      region: { label: 'Your default region, such as us-east-1 (optional)', env: ['AWS_REGION', 'AWS_DEFAULT_REGION'] } } };
  const R2 = { ...AWS, id: 'cloudflare-r2', name: 'Cloudflare R2', placeholder: 'vilago-secret:cloudflare-r2',
    asks: { value: AWS.asks.value, region: { ...AWS.asks.region, value: 'auto' } } };
  const to = (entry) => {
    const run = pontoCard('#setup-ponto-add-' + entry.id, { catalog: [entry] });
    run.text();
    press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make');
    press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste');
    const b = bundleUpdate(requests(run).at(-1).nonce, 'ponto');
    run.arrive(b.update);
    return { run, secret: b.secret };
  };
  const KEY = 'wJalrXUtnFEMI0K7MDENG0bPxRfiCYEXAMPLEKEY';
  const { run, secret } = to(AWS);
  const t = unescape(run.text());
  assert.ok(t.includes('Your default region, such as us-east-1 (optional)') && t.includes('data-ponto-region'), t);
  typeIn(run, 'data-ponto-value', 'AKIAIOSFODNN7EXAMPLE');
  typeKey(run, KEY);
  assert.ok(!isOff(run, '[data-setup-submit]'), 'no region needed');
  submitKey(run);
  assert.deepEqual(opened(submits(run)[0], secret).ponto, { catalog: 'aws', value: 'AKIAIOSFODNN7EXAMPLE' });
  const { run: west, secret: s2 } = to(AWS);
  typeIn(west, 'data-ponto-value', 'AKIAIOSFODNN7EXAMPLE');
  typeIn(west, 'data-ponto-region', ' US-West-2 ');
  typeKey(west, KEY);
  submitKey(west);
  assert.deepEqual(opened(submits(west)[0], s2).ponto,
    { catalog: 'aws', value: 'AKIAIOSFODNN7EXAMPLE', region: 'us-west-2' });
  const { run: odd } = to(AWS);
  typeIn(odd, 'data-ponto-value', 'AKIAIOSFODNN7EXAMPLE');
  typeIn(odd, 'data-ponto-region', 'us east');
  typeKey(odd, KEY);
  assert.ok(isOff(odd, '[data-setup-submit]'), 'not a region');
  const { run: r2 } = to(R2);
  assert.ok(!unescape(r2.text()).includes('data-ponto-region'), 'R2 is auto');
});
// **Their own server's host, named beside the key** (`Asks::host`, j2 on
// t4204): Mastodon's field takes an address or a name, says where the key
// goes once it's one public name, and seals it as `host`; an IP, a port, a
// local name or none keeps the paste waiting.
test("Mastodon's server is named beside its token, shown as where the key goes, and sealed as its host", () => {
  const MASTODON = { ...PONTO_ATLASSIAN, id: 'mastodon', name: 'Mastodon', hosts: [], env: ['MASTODON_ACCESS_TOKEN'],
    placeholder: 'vilago-secret:mastodon', asks: { host: { label: 'Your Mastodon server', env: ['MASTODON_HOST'] } } };
  const about = unescape(pontoCard('#setup-ponto-add-mastodon', { catalog: [MASTODON] }).text());
  assert.ok(about.includes('your own server, and nowhere else.'), about);
  const to = () => {
    const run = pontoCard('#setup-ponto-add-mastodon', { catalog: [MASTODON] });
    run.text();
    press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make');
    press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste');
    const b = bundleUpdate(requests(run).at(-1).nonce, 'ponto');
    run.arrive(b.update);
    return { run, secret: b.secret };
  };
  const { run, secret } = to();
  let t = unescape(run.text());
  assert.ok(t.includes('Your Mastodon server') && t.includes("the server's own public name, with no path"), t);
  typeKey(run, 'tok-0123456789');
  assert.ok(isOff(run, '[data-setup-submit]'), 'no server yet');
  typeIn(run, 'data-ponto-server', ' https://Mastodon.Social/@yuki ');
  assert.equal(serverHint(run),
    'Your key goes to mastodon.social, which you named, and nowhere else.');
  typeKey(run, 'tok-0123456789');
  assert.ok(!isOff(run, '[data-setup-submit]'), 'both there');
  submitKey(run);
  assert.deepEqual(opened(submits(run)[0], secret).ponto, { catalog: 'mastodon', host: 'mastodon.social' });
  for (const bad of ['192.168.1.5', 'nas.local', 'localhost', 'mastodon.social:8443', 'social', 'home.lan']) {
    const { run: r } = to();
    typeIn(r, 'data-ponto-server', bad);
    typeKey(r, 'tok-0123456789');
    assert.ok(isOff(r, '[data-setup-submit]'), bad);
  }
});
// **A Nextcloud under a path** (Yuki's call on t4407, N3 on #1462): its field
// keeps the path as typed, up to where the server's own pages begin, says
// the key goes to the host and the calls under the path, and seals both; a
// server that may not be under a path still drops it.
test("Nextcloud's server keeps its path, up to its own pages, and the key still goes to its host", () => {
  const NEXTCLOUD = { ...PONTO_ATLASSIAN, id: 'nextcloud', name: 'Nextcloud', hosts: [], env: ['NEXTCLOUD_APP_PASSWORD'],
    placeholder: 'vilago-secret:nextcloud', asks: { host: { label: 'Your Nextcloud server', env: ['NEXTCLOUD_HOST'], path: true } } };
  const to = () => {
    const run = pontoCard('#setup-ponto-add-nextcloud', { catalog: [NEXTCLOUD] });
    run.text();
    press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make');
    press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste');
    const b = bundleUpdate(requests(run).at(-1).nonce, 'ponto');
    run.arrive(b.update);
    return { run, secret: b.secret };
  };
  const { run, secret } = to();
  const t = unescape(run.text());
  assert.ok(t.includes("and its path if it's under one"), t);
  typeIn(run, 'data-ponto-server', ' https://Files.Example.NET/NextCloud/index.php/apps/files?dir=/ ');
  assert.equal(serverHint(run),
    'Your key goes to files.example.net, which you named, and nowhere else. Its calls go under /NextCloud there.');
  typeKey(run, 'tok-0123456789');
  assert.ok(!isOff(run, '[data-setup-submit]'), 'both there');
  submitKey(run);
  assert.deepEqual(opened(submits(run)[0], secret).ponto, { catalog: 'nextcloud', host: 'files.example.net/NextCloud' });
  const server = (v, p) => run.ev('pontoServer(' + JSON.stringify(v) + ', ' + p + ')');
  assert.equal(server('files.example.net/', true), 'files.example.net');
  assert.equal(server('files.example.net/s/AbCd', true), 'files.example.net');
  assert.equal(server('files.example.net/a/b/c/d', true), 'files.example.net/a/b/c/d');
  // **Cut at its first script, login, share or OCS part, else its last
  // apps** (j2's note 1 on #1465).
  assert.equal(server('files.example.net/nextcloud/apps/files', true), 'files.example.net/nextcloud');
  assert.equal(server('files.example.net/apps/nextcloud/apps/files', true), 'files.example.net/apps/nextcloud');
  assert.equal(server('files.example.net/apps/nextcloud/s/AbCd', true), 'files.example.net/apps/nextcloud');
  assert.equal(server('files.example.net/nextcloud/ocs/v2.php/cloud/user', true), 'files.example.net/nextcloud');
  assert.equal(server('files.example.net/apps/files', true), 'files.example.net');
  assert.equal(server('files.example.net/a~b', true), 'files.example.net/a~b');
  assert.equal(server('files.example.net/nextcloud', false), 'files.example.net');
  // **Never a UserDir's** (j2's B1 on #1465): other people's pages are on
  // that host.
  for (const bad of ['files.example.net/a/b/c/d/e', 'files.example.net/../x', 'files.example.net/a%20b', 'nas.local/nextcloud',
    '192.168.1.5/nextcloud', 'files.example.net:8443/nextcloud', 'example.edu/~yuki/nextcloud', 'example.edu/nextcloud/~yuki']) {
    assert.equal(server(bad, true), '', bad);
    const { run: r } = to();
    typeIn(r, 'data-ponto-server', bad);
    typeKey(r, 'tok-0123456789');
    assert.ok(isOff(r, '[data-setup-submit]'), bad);
  }
});
// **A Nextcloud on its person's own network, or at a public name** (Yuki's
// call on t4407, N1 on #1462): its address step may be left empty, and then
// its server is named beside the key; with an address, no server is asked,
// and only the address is sealed.
test("Nextcloud's address on your network is instead of its public name, and either is sealed alone", () => {
  const NEXTCLOUD = { ...PONTO_ATLASSIAN, id: 'nextcloud', name: 'Nextcloud', hosts: [], env: ['NEXTCLOUD_APP_PASSWORD'],
    placeholder: 'vilago-secret:nextcloud', asks_private_host: true,
    asks: { host: { label: 'Your Nextcloud server', env: ['NEXTCLOUD_HOST'], path: true } } };
  const to = (address) => {
    const run = pontoCard('#setup-ponto-add-nextcloud', { catalog: [NEXTCLOUD] });
    run.text();
    press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'address');
    const next = () => run.el('list').querySelectorAll('[data-ponto-next]')[0];
    const t = unescape(run.text());
    assert.ok(t.includes("if it's only there") && t.includes('Leave this empty'), t);
    assert.ok(!next().disabled, 'empty: at a public name');
    for (const bad of ['nas.local:8080', 'https://nas.local:8080', 'http://nas.local']) {
      typeIn(run, 'data-pontohost', bad);
      assert.equal(next().disabled, true, bad);
    }
    typeIn(run, 'data-pontohost', address);
    assert.equal(next().disabled, false, address);
    press(run, '[data-ponto-next]');
    press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste');
    const b = bundleUpdate(requests(run).at(-1).nonce, 'ponto');
    run.arrive(b.update);
    return { run, secret: b.secret };
  };
  let { run, secret } = to(' http://nas.local:8080 ');
  let t = unescape(run.text());
  assert.ok(!t.includes('Your Nextcloud server'), 'no server beside the key');
  typeKey(run, 'tok-0123456789');
  assert.ok(!isOff(run, '[data-setup-submit]'), 'the address is enough');
  submitKey(run);
  assert.deepEqual(opened(submits(run)[0], secret).ponto, { catalog: 'nextcloud', private_host: 'http://nas.local:8080' });
  ({ run, secret } = to(''));
  t = unescape(run.text());
  assert.ok(t.includes('Your Nextcloud server'), t);
  typeKey(run, 'tok-0123456789');
  assert.ok(isOff(run, '[data-setup-submit]'), 'no server yet');
  typeIn(run, 'data-ponto-server', 'cloud.example.org/nextcloud');
  typeKey(run, 'tok-0123456789');
  submitKey(run);
  assert.deepEqual(opened(submits(run)[0], secret).ponto, { catalog: 'nextcloud', host: 'cloud.example.org/nextcloud' });
});
test("Sign in with Linear on its own page: the card opens it, sends the address it ends on, then the rules", () => {
  const run = pontoCard('#setup-ponto-add-linear', { catalog: [PONTO_LINEAR_CODE] });
  let t = unescape(run.text());
  assert.ok(t.includes('Sign in with Linear') && t.includes('Paste a key instead') &&
    t.includes("You'll say yes on Linear's own page, then paste back the address it ends on."), t);
  const only = unescape(pontoCard('#setup-ponto-add-linear', { catalog: [{ ...PONTO_LINEAR_CODE, pastes: false }] }).text());
  assert.ok(only.includes("On Linear's own page, then pasted back here.") && !only.includes('Paste a key instead'), only);
  t = unescape(press(run, '[data-ponto-signin]'));
  assert.ok(t.includes('Starting the sign-in') && t.includes('Start again') && !t.includes('Asking Linear for a code'), t);
  const [sent] = sentOf(run, 'ponto.sign_in');
  assert.deepEqual({ ...sent, request: 'r' }, { ...HEX.ponto_sign_in, catalog: 'linear', request: 'r' });
  run.arrive({ ...HEX.ponto_authorize, request: 'f0f0f0f0f0f0f0f0' });
  assert.ok(unescape(run.text()).includes('Starting the sign-in'), "another sign-in's page isn't this one's");
  run.arrive({ ...HEX.ponto_authorize, request: sent.request });
  t = unescape(run.text());
  assert.ok(t.includes('Say yes on Linear') && t.includes('Open linear.app') && t.includes('data-ponto-pasted') &&
    t.includes('Copy the address it shows') && t.includes('Never paste it anywhere else'), t);
  press(run, '[data-ponto-open]');
  assert.deepEqual(run.opened, [HEX.ponto_authorize.url]);
  const box = typeIn(run, 'data-ponto-pasted', ' ' + RELAYED.slice(0, 40) + '\n' + RELAYED.slice(40) + ' ');
  t = unescape(press(run, '[data-ponto-send]'));
  assert.equal(box.value, '', 'emptied once sent');
  assert.ok(t.includes('Checking with Linear') && !t.includes('data-ponto-pasted'), t);
  const [paste] = sentOf(run, 'ponto.paste');
  assert.deepEqual({ ...paste, request: 'r' }, { ...HEX.ponto_paste, request: 'r' });
  assert.ok(/^[0-9a-f]{16}$/.test(paste.request) && paste.request !== sent.request, paste.request);
  run.arrive({ ...HEX.ponto_result, request: paste.request, id: 'linear', said: 'Linear is connected, signed in as Yuki.' });
  run.arrive(pontoFacts({ catalog: [PONTO_LINEAR_CODE], connections: [pontoConn({ engine: 'code_with_pkce' })] }));
  t = unescape(run.text());
  assert.ok(t.includes('Linear is connected, signed in as Yuki.') && t.includes('What may your agents do with it?'), t);
  // **Signed in again**, from its page: its rules stay, and no key to replace.
  const conn = pontoConn({ engine: 'code_with_pkce' });
  t = unescape(pontoCard('#setup-ponto-row-linear', { catalog: [PONTO_LINEAR_CODE], connections: [conn] }).text());
  assert.ok(t.includes('Sign in again') && !t.includes('Replace the key'), t);
  const again = pontoCard('#setup-ponto-signin-linear', { catalog: [PONTO_LINEAR_CODE], connections: [conn] });
  t = unescape(again.text());
  assert.ok(t.includes('Sign in to Linear again') &&
    t.includes("You say yes on Linear's own page, then paste back the address it ends on. Its rules stay as they are."), t);
  press(again, '[data-ponto-signin]');
  const [re] = sentOf(again, 'ponto.sign_in');
  again.arrive({ ...HEX.ponto_authorize, request: re.request });
  assert.ok(unescape(again.text()).includes('Say yes on Linear'));
  typeIn(again, 'data-ponto-pasted', RELAYED);
  press(again, '[data-ponto-send]');
  const [p2] = sentOf(again, 'ponto.paste');
  assert.equal(p2.blob, RELAYED);
  again.arrive({ ...HEX.ponto_result, request: p2.request, id: 'linear', said: 'Linear is signed in again as Yuki.' });
  t = unescape(again.text());
  assert.ok(t.includes('Linear is signed in again as Yuki.') && !t.includes('What may your agents do with it?'), t);
});
test("Linear's sign-in opens only Linear's page, sends only this sign-in's address, and says why one didn't connect", () => {
  const run = pontoCard('#setup-ponto-add-linear', { catalog: [PONTO_LINEAR_CODE] });
  press(run, '[data-ponto-signin]');
  const [sent] = sentOf(run, 'ponto.sign_in');
  for (const u of ['https://evil.example.com/oauth/authorize?state=Wq3Jb1bS0rD7kXH2mN8pQe',
    'http://linear.app/oauth/authorize?state=Wq3Jb1bS0rD7kXH2mN8pQe', 'https://linear.app.evil.example/oauth/authorize']) {
    run.arrive({ ...HEX.ponto_authorize, request: sent.request, url: u });
    const t = unescape(run.text());
    assert.ok(t.includes("That page isn't Linear's") && !t.includes('data-ponto-open') && !t.includes('data-ponto-pasted'),
      u + ': ' + t);
  }
  assert.deepEqual(run.opened, []);
  run.arrive({ ...HEX.ponto_authorize, request: sent.request });
  assert.ok(unescape(run.text()).includes('Say yes on Linear'));
  const state = 'state=Wq3Jb1bS0rD7kXH2mN8pQe';
  for (const [paste, why] of [
    ['lin_code_0123456789abcdef', "That isn't the address vilago's sign-in page shows"],
    [RELAYED.replace('https://auth.vilago.dev/', 'https://auth.vilago.dev.evil.example/'), "That isn't the address"],
    [RELAYED.replace('/oauth/cb?', '/oauth/cb2?'), "That isn't the address"],
    [RELAYED.replace(/code=[^&]*&/, ''), "That isn't the address"],
    [RELAYED.replace(state, 'state=Xq3Jb1bS0rD7kXH2mN8pQe'), "That's from another sign-in"],
    [RELAYED.replace(state, ''), "That isn't the address"],
    ['https://auth.vilago.dev/oauth/cb?error=access_denied&' + state, 'Linear said no (access_denied).'],
  ]) {
    const box = typeIn(run, 'data-ponto-pasted', paste);
    const t = unescape(press(run, '[data-ponto-send]'));
    assert.ok(t.includes(why) && t.includes('data-ponto-pasted'), paste + ': ' + t);
    assert.equal(box.value, '', 'emptied: ' + paste);
  }
  assert.equal(sentOf(run, 'ponto.paste').length, 0, 'nothing sent');
  // Without the relay it was told, no address is this sign-in's.
  run.arrive({ ...HEX.ponto_authorize, request: sent.request, relay: undefined });
  typeIn(run, 'data-ponto-pasted', RELAYED);
  assert.ok(unescape(press(run, '[data-ponto-send]')).includes("That isn't the address"));
  assert.equal(sentOf(run, 'ponto.paste').length, 0, 'nothing sent without a relay');
  // A refusal is said, with Start again, which asks with a new request.
  run.arrive({ ...HEX.ponto_authorize, request: sent.request });
  typeIn(run, 'data-ponto-pasted', RELAYED);
  let t = unescape(press(run, '[data-ponto-send]'));
  const pastes = sentOf(run, 'ponto.paste');
  assert.equal(pastes.length, 1);
  assert.ok(!t.includes('another sign-in') && t.includes('Checking with Linear'), 'the last why goes: ' + t);
  run.arrive({ ...HEX.ponto_result, request: pastes[0].request, ok: false, said: "Linear didn't take the code." });
  t = unescape(run.text());
  assert.ok(t.includes("Linear isn't connected") && t.includes("Linear didn't take the code.") && t.includes('Start again'), t);
  press(run, '[data-ponto-signin]');
  const all = sentOf(run, 'ponto.sign_in');
  assert.equal(all.length, 2);
  assert.notEqual(all[1].request, sent.request);
  t = unescape(run.text());
  assert.ok(t.includes('Starting the sign-in') && !t.includes("didn't take the code"), t);
  // One that couldn't start is said, as a device's is.
  run.arrive({ ...HEX.ponto_result, request: all[1].request, ok: false,
    said: "Linear can't be signed in to just now: vilago's client document isn't as pinned." });
  t = unescape(run.text());
  assert.ok(t.includes("Linear isn't connected") && t.includes("client document isn't as pinned"), t);
});
test("An MCP server by its address that asks for a sign-in: its hosts first, then its own page, then the rules", () => {
  const run = pontoCard('#setup-ponto-new');
  let { t, probe } = toProbe(run);
  assert.ok(t.includes('Paste your Example key') && !t.includes('Sign in with Example'), t);
  assert.deepEqual({ ...probe, request: 'r' }, { ...HEX.ponto_probe, request: 'r' });
  run.arrive({ ...HEX.ponto_probed, request: 'f0f0f0f0f0f0f0f0' });
  assert.ok(!unescape(run.text()).includes('Sign in with Example'), "another look's answer isn't this one's");
  run.arrive({ ...HEX.ponto_probed, request: probe.request });
  t = unescape(run.text());
  assert.ok(t.includes(EX_SIGNS) && t.includes('Sign in with Example') && t.includes('Paste your Example key'), t);
  t = unescape(press(run, '[data-ponto-signin]'));
  assert.ok(t.includes('Starting the sign-in'), t);
  const [sent] = sentOf(run, 'ponto.sign_in');
  assert.deepEqual({ ...sent, request: 'r' }, { ...HEX.ponto_sign_in_by_address, request: 'r' });
  // A page off the hosts it showed isn't opened.
  run.arrive({ ...EX_AUTHORIZE, request: sent.request, url: 'https://evil.example.com/authorize?state=x' });
  assert.ok(unescape(run.text()).includes("That page isn't Example's"));
  press(run, '[data-ponto-signin]');
  const re = sentOf(run, 'ponto.sign_in')[1];
  run.arrive({ ...EX_AUTHORIZE, request: re.request });
  t = unescape(run.text());
  assert.ok(t.includes('Say yes on Example') && t.includes('Open auth.example.com'), t);
  press(run, '[data-ponto-open]');
  assert.deepEqual(run.opened, [EX_AUTHORIZE.url]);
  typeIn(run, 'data-ponto-pasted', RELAYED);
  press(run, '[data-ponto-send]');
  const [paste] = sentOf(run, 'ponto.paste');
  assert.deepEqual({ ...paste, request: 'r' }, { ...HEX.ponto_paste_by_address, blob: RELAYED, request: 'r' });
  run.arrive({ ...HEX.ponto_result, request: paste.request, id: 'example',
    said: 'Example is connected: its server lists 3 tools, 1 of them marked read-only by it.' });
  t = unescape(run.text());
  assert.ok(t.includes('Example is connected: its server lists 3 tools') && t.includes('What may your agents do with it?') &&
    t.includes('Only the tools it marks read-only.') && t.includes('All its tools, with no card.'), t);
  press(run, '[data-ponto-rule]', (b) => b.dataset.pontoRule === 'read_only');
  press(run, '[data-ponto-done]');
  assert.equal(sentOf(run, 'ponto.rules')[0].id, 'example');
});
// **The resource it signs in for, shown where it isn't the address typed**
// (j2 on #1455): its origin, as Airtable's server names itself.
test("An MCP server by its address that signs in for its origin says so beside its hosts", () => {
  const run = pontoCard('#setup-ponto-new');
  const { probe } = toProbe(run);
  run.arrive({ ...HEX.ponto_probed, request: probe.request, resource: 'https://mcp.example.com' });
  const t = unescape(run.text());
  assert.ok(t.includes('It signs in for https://mcp.example.com, as its server names itself.'), t);
  const same = pontoCard('#setup-ponto-new');
  const { probe: p2 } = toProbe(same);
  same.arrive({ ...HEX.ponto_probed, request: p2.request });
  assert.ok(!unescape(same.text()).includes('It signs in for'), 'the address itself');
});
test("An MCP server by its address that takes a key is pasted, saying why where the harness said", () => {
  const run = pontoCard('#setup-ponto-new');
  const { probe } = toProbe(run);
  const said = "Example takes neither a client document nor a registration, so it can't sign vilago in this way.";
  run.arrive({ ...HEX.ponto_probed, request: probe.request, sign_in: false, said });
  const t = unescape(run.text());
  assert.ok(t.includes('Paste your Example key') && t.includes('For Example, on mcp.example.com.') && t.includes(said) &&
    !t.includes('Sign in with Example') && !t.includes(EX_SIGNS), t);
  // An API is never looked at, and keeps nothing of one that was.
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'form');
  press(run, '[data-ponto-what]', (b) => b.dataset.pontoWhat === 'api');
  typeIn(run, 'data-pontohosts', 'code.example.com');
  const api = unescape(press(run, '[data-ponto-next]'));
  assert.equal(sentOf(run, 'ponto.probe').length, 1);
  assert.ok(!api.includes(said), api);
});
test("An MCP server by its address is signed in to again from its page, by its id", () => {
  const conn = mcpConn({ url: EX_FORM.mcp_url });
  const by = { ...conn, id: 'example', account: 'Example', engine: 'code_with_pkce',
    hosts: ['mcp.example.com', 'auth.example.com'] };
  let t = unescape(pontoCard('#setup-ponto-row-example', { connections: [by] }).text());
  assert.ok(t.includes('Sign in again') && !t.includes('Replace the key'), t);
  t = unescape(pontoCard('#setup-ponto-row-github-s-mcp-server', { connections: [conn] }).text());
  assert.ok(!t.includes('Sign in again') && t.includes('Replace the key'), "a pasted key's: " + t);
  const again = pontoCard('#setup-ponto-signin-example', { connections: [by] });
  t = unescape(again.text());
  assert.ok(t.includes('Sign in to Example again') &&
    t.includes("You say yes on Example's own page, then paste back the address it ends on. Its rules stay as they are."), t);
  press(again, '[data-ponto-signin]');
  const [sent] = sentOf(again, 'ponto.sign_in');
  assert.deepEqual({ ...sent, request: 'r' },
    { v: 1, kind: 'ponto.sign_in', request: 'r', id: 'example', rule: 'read_and_change', groups: false });
  again.arrive({ ...EX_AUTHORIZE, request: sent.request });
  assert.ok(unescape(again.text()).includes('Open auth.example.com'));
  typeIn(again, 'data-ponto-pasted', RELAYED);
  press(again, '[data-ponto-send]');
  const [paste] = sentOf(again, 'ponto.paste');
  assert.deepEqual({ ...paste, request: 'r' }, { ...HEX.ponto_paste_by_address, blob: RELAYED, request: 'r' });
  again.arrive({ ...HEX.ponto_result, request: paste.request, id: 'example', said: 'Example is signed in again: its server lists 3 tools.' });
  t = unescape(again.text());
  assert.ok(t.includes('Example is signed in again') && !t.includes('What may your agents do with it?'), t);
});
test('An SSH server: offered under Developer tools, its host keys fetched once, one pinned, then one ponto.ssh_link', () => {
  const run = pontoCard('#setup-ponto');
  let t = unescape(run.text());
  assert.ok(t.includes('An SSH server'), t);
  press(run, '[data-ssh-new]');
  assert.equal(run.location.hash, '#setup-ssh-new');
  sshFill(run);
  assert.equal(isOff(run, '[data-ssh-link]'), true, 'no host key pinned yet');
  t = press(run, '[data-ssh-scan]');
  assert.ok(t.includes('Asking…'), t);
  run.el('list').querySelectorAll('[data-ssh-scan]')[0].onclick();
  const scans = sentOf(run, 'ponto.ssh_scan');
  assert.equal(scans.length, 1, 'one at a time');
  assert.deepEqual({ ...scans[0], request: 'r' }, { ...HEX.ponto_ssh_scan, request: 'r' });
  run.arrive({ ...HEX.ponto_ssh_keys, request: scans[0].request });
  t = unescape(run.text());
  assert.ok(t.includes(SSH_PRINT) && t.includes('ssh-keygen -lf'), t);
  assert.equal(isOff(run, '[data-ssh-link]'), true, 'shown is not pinned');
  press(run, '[data-ssh-pin]');
  assert.equal(isOff(run, '[data-ssh-link]'), false);
  t = press(run, '[data-ssh-link]');
  assert.ok(t.includes('Connecting…'), t);
  run.el('list').querySelectorAll('[data-ssh-link]')[0].onclick();
  const links = sentOf(run, 'ponto.ssh_link');
  assert.equal(links.length, 1, 'one Connect');
  assert.deepEqual({ ...links[0], request: 'r' }, { ...HEX.ponto_ssh_link, request: 'r' });
  run.arrive({ ...HEX.ponto_result, request: links[0].request, id: 'home' });
  t = unescape(run.text());
  assert.ok(t.includes('Home server is connected.'), t);
  press(run, '[data-ssh-page]');
  assert.equal(run.location.hash, '#setup-ssh-row-home');
  assert.equal(run.ev('SSHF.link'), null, 'Open its page ends the flow');
  // **The next one starts from nothing** (j2's F2 on #1483), whatever was
  // left: Developer tools' row starts it anew.
  run.ev('SSHF.link = { ok: true, said: "", id: "home", name: "Home server" }');
  press(run, '[data-go]', (b) => b.dataset.go === 'setup');
  press(run, '[data-setup-open]', (b) => b.dataset.setupOpen === 'ponto-browse');
  press(run, '[data-ssh-new]');
  t = unescape(run.text());
  assert.ok(!t.includes('is connected') && !t.includes(SSH_PRINT), t);
  assert.equal(isOff(run, '[data-ssh-link]'), true);
});
// **Only what's shown is pinned** (j2's F1 on #1483): a key pinned from a
// scan of one address isn't sent once the address changes, nor after a new
// scan, which starts with none pinned.
test('An SSH server pins only keys shown from a scan of its address and port as they are now', () => {
  const run = pontoCard('#setup-ssh-new');
  sshFill(run);
  typeIn(run, 'data-sshaddr', '10.0.0.9');
  press(run, '[data-ssh-scan]');
  const [first] = sentOf(run, 'ponto.ssh_scan');
  const wrong = 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIWrongServerWrongServerWrongServerWrong';
  run.arrive({ ...HEX.ponto_ssh_keys, request: first.request, keys: [{ line: wrong, fingerprint: 'SHA256:wrong' }] });
  press(run, '[data-ssh-pin]');
  assert.equal(isOff(run, '[data-ssh-link]'), false);
  typeIn(run, 'data-sshaddr', '100.101.102.103');
  assert.equal(isOff(run, '[data-ssh-link]'), true, "a pin from another address's scan");
  press(run, '[data-ssh-scan]');
  const second = sentOf(run, 'ponto.ssh_scan').at(-1);
  assert.equal(second.address, '100.101.102.103');
  run.arrive({ ...HEX.ponto_ssh_keys, request: second.request });
  const t = unescape(run.text());
  assert.ok(t.includes(SSH_PRINT) && !t.includes('SHA256:wrong'), t);
  assert.equal(isOff(run, '[data-ssh-link]'), true, 'a new scan pins nothing');
  press(run, '[data-ssh-pin]');
  assert.equal(isOff(run, '[data-ssh-link]'), false);
  press(run, '[data-ssh-scan]');
  run.arrive({ ...HEX.ponto_ssh_keys, request: sentOf(run, 'ponto.ssh_scan').at(-1).request });
  assert.equal(isOff(run, '[data-ssh-link]'), true, 'the same key again, not pinned again');
  press(run, '[data-ssh-pin]');
  press(run, '[data-ssh-link]');
  const [link] = sentOf(run, 'ponto.ssh_link');
  assert.deepEqual(link.servers[0].host_keys, [SSH_ED]);
});
test('An SSH server can be pinned by a pasted known_hosts line, and a refused Connect says why', () => {
  const run = pontoCard('#setup-ssh-new');
  sshFill(run);
  typeIn(run, 'data-sshpaste', '[100.101.102.103]:22 ' + SSH_ED + ' root@home');
  assert.equal(isOff(run, '[data-ssh-link]'), false);
  press(run, '[data-ssh-link]');
  const [link] = sentOf(run, 'ponto.ssh_link');
  assert.deepEqual(link.servers[0].host_keys, [SSH_ED]);
  const said = 'your SSH connection Lab names a server home already: give this one another name';
  run.arrive({ ...HEX.ponto_result, request: link.request, ok: false, said });
  const t = unescape(run.text());
  assert.ok(t.includes(said), t);
  assert.equal(isOff(run, '[data-ssh-link]'), false, 'Connect again');
});
test("An SSH connection's page: under Services, the line to add and its pins, groups switched once, one Disconnect", () => {
  const setup = pontoCard('#setup', { connections: [sshConn()] });
  let t = unescape(setup.text());
  assert.ok(t.includes('Home server') && t.includes('SSH · 1 server'), t);
  press(setup, '[data-ssh-page]');
  assert.equal(setup.location.hash, '#setup-ssh-row-home');
  const run = pontoCard('#setup-ssh-row-home', { connections: [sshConn()] });
  t = unescape(run.text());
  assert.ok(t.includes('restrict ssh-ed25519') && t.includes('authorized_keys') && t.includes(SSH_PRINT), t);
  assert.ok(t.includes('home as jexample') && t.includes('jexample @ 100.101.102.103'), t);
  assert.ok(!t.includes("can't keep one agent"), t);
  press(run, '[data-ssh-groups]');
  run.el('list').querySelectorAll('[data-ssh-groups]')[0].onclick();
  const rules = sentOf(run, 'ponto.ssh_rules');
  assert.equal(rules.length, 1, 'one at a time');
  assert.deepEqual({ ...rules[0], request: 'r' }, { ...HEX.ponto_ssh_rules, request: 'r' });
  run.arrive({ ...HEX.ponto_result, request: rules[0].request, id: 'home' });
  run.text();
  const button = run.el('list').querySelectorAll('[data-ssh-unlink]')[0];
  button.onclick();
  button.onclick();
  t = run.text();
  assert.ok(t.includes('Disconnecting…') && !t.includes('data-ssh-unlink='), t);
  const unlinks = sentOf(run, 'ponto.ssh_unlink');
  assert.equal(unlinks.length, 1, 'one Disconnect');
  assert.deepEqual(keysOf(unlinks[0]), keysOf(HEX.ponto_ssh_unlink));
  const said = 'Disconnected: vilago has forgotten its key. Take the line ending vilago:home out of the authorized_keys on home.';
  run.arrive({ ...HEX.ponto_result, request: unlinks[0].request, id: 'home', said });
  run.arrive(pontoFacts({ connections: [] }));
  t = unescape(run.text());
  assert.ok(t.includes(said), t);
});
test("An SSH connection's page says when this kernel can't use it", () => {
  const run = pontoCard('#setup-ssh-row-home', { connections: [sshConn({ usable: false })] });
  const t = unescape(run.text());
  assert.ok(t.includes("This kernel can't keep one agent from another's broker"), t);
});

// **Choosing its agents is part of saving it** (#1748): the step after
// it's connected says what its agents call it and who may use it, with the
// switches, which send as its page's do; the step after the rules says both.
test("A connection just saved says its id and who may use it, with the switches", () => {
  const agents = [{ agent: 'j1', name: 'Unu - j1' }, { agent: 'j2', name: 'Du - j2' }];
  const run = pontoCard('#setup-ponto-add-github', { catalog: [PONTO_GITHUB], agents });
  press(run, '[data-ponto-signin]');
  const [sent] = sentOf(run, 'ponto.sign_in');
  run.arrive({ ...HEX.ponto_code, request: sent.request });
  run.arrive({ ...HEX.ponto_result, request: sent.request, id: 'github', said: 'GitHub is connected, signed in as hiroyuki.' });
  run.arrive(pontoFacts({ catalog: [PONTO_GITHUB], connections: [githubConn({ agents: ['j1'] })], agents }));
  let t = unescape(run.text());
  assert.ok(t.includes('GitHub is connected, signed in as hiroyuki.</p><p class="hint">Your agents call it github.</p>'), t);
  assert.ok(t.includes('<p class="hint">Only Unu - j1 may use it.</p>') &&
    t.includes('data-ponto-use="j2" role="switch" aria-checked="false"'), t);
  press(run, '[data-ponto-use]', (b) => b.dataset.pontoUse === 'j2');
  const [use] = sentOf(run, 'ponto.agents');
  assert.deepEqual({ ...use, request: 'r' }, { v: 1, kind: 'ponto.agents', request: 'r', id: 'github', agents: null });
  run.arrive({ ...HEX.ponto_result, request: use.request, id: 'github' });
  run.arrive(pontoFacts({ catalog: [PONTO_GITHUB], connections: [githubConn({ agents: null })], agents }));
  press(run, '[data-ponto-rule]', (b) => b.dataset.pontoRule === 'read_only');
  press(run, '[data-ponto-done]');
  const [rules] = sentOf(run, 'ponto.rules');
  run.arrive({ ...HEX.ponto_result, request: rules.request, id: 'github' });
  t = unescape(run.text());
  assert.ok(t.includes('GitHub is set up') && t.includes('Your agents call it github.') &&
    t.includes('Every agent of yours may use it.'), t);
});

// **A connection just made is every agent's, its switches under Advanced**
// (#1878): the card names no agents as it connects, the harness saves a new
// one with no list, which its facts say as `agents: null` (its
// `a_connections_agents_are_chosen_by_its_own_person_alone`), and facts with
// no `agents` at all are read the same. So the step after it's connected says
// every agent of yours may use it, never an envoy, each switch on, in the fold
// its page has, shut.
test("A connection just made is on for every agent of yours, its switches under Advanced", () => {
  const agents = [{ agent: 'j1', name: 'Unu - j1' }, { agent: 'j2', name: 'Du - j2' },
    { agent: 'e9', name: 'An envoy - e9', envoy: true }];
  for (const conn of [githubConn({ agents: null }), githubConn()]) {
    const run = pontoCard('#setup-ponto-add-github', { catalog: [PONTO_GITHUB], agents });
    press(run, '[data-ponto-signin]');
    const [sent] = sentOf(run, 'ponto.sign_in');
    assert.ok(!('agents' in sent), 'it names no agents: ' + JSON.stringify(sent));
    run.arrive({ ...HEX.ponto_code, request: sent.request });
    run.arrive({ ...HEX.ponto_result, request: sent.request, id: 'github', said: 'GitHub is connected, signed in as hiroyuki.' });
    run.arrive(pontoFacts({ catalog: [PONTO_GITHUB], connections: [conn], agents }));
    const t = unescape(run.text());
    const why = JSON.stringify(conn.agents) + ': ' + t;
    assert.ok(t.includes('<p class="hint">Every agent of yours may use it.</p>'), why);
    for (const id of ['j1', 'j2']) {
      const i = t.indexOf('data-ponto-use="' + id + '" role="switch" aria-checked="true"');
      assert.ok(i >= 0 && foldedAt(t, i), id + ' on, under Advanced: ' + why);
    }
    assert.ok(!t.includes('data-ponto-use="e9"'), 'never an envoy: ' + why);
    assert.ok(t.includes('<details class="donebox" data-fold="ponto-use-advanced-github"><summary><div class="sect">' +
      'Advanced</div></summary>'), 'shut: ' + why);
  }
});

// **Who a shareable service is for** (#1830): where the facts' `everyone`
// says this person may share it -- the operator, on Brave Search's listed
// server -- its Paste offers "Just me" (the default) or "Everyone on this
// vilago", and only the second seals `everyone: true` beside the form.
const BRAVE = { id: 'brave-search', name: 'Brave Search', about: 'Web search.', package: 'npm:@brave/brave-search-mcp-server',
  settings: ['BRAVE_API_KEY={key}'], hosts: ['api.search.brave.com'],
  header: { name: 'X-Subscription-Token', template: '{}' }, linked: false, shareable: true };
function braveToPaste(everyone) {
  const run = pontoCard('#setup-ponto-local-brave-search', { ponto_local_catalog: [{ ...BRAVE, everyone }] });
  typeIn(run, 'data-pontotool', 'npm:@brave/brave-search-mcp-server');
  typeIn(run, 'data-pontoversion', '2.0.58');
  typeIn(run, 'data-pontocmd', 'brave-search-mcp-server');
  press(run, '[data-ponto-next]');
  const { update, secret } = bundleUpdate(requests(run).at(-1).nonce, 'ponto');
  run.arrive(update);
  return { run, secret };
}
test("A shareable service's Paste offers Just me or Everyone, and only Everyone seals everyone: true", () => {
  let { run, secret } = braveToPaste(true);
  const t = unescape(run.text());
  assert.ok(t.includes('Just me') && t.includes('Everyone on this vilago') &&
    t.includes("Everyone's agents here can use it. Everyone's searches use your key and your plan."), t);
  press(run, '[data-ponto-for]', (b) => b.dataset.pontoFor === 'everyone');
  assert.ok(run.el('list').querySelectorAll('[data-ponto-for]').find((b) => b.dataset.pontoFor === 'everyone')
    .className.split(' ').includes('on'), 'marked where it is');
  typeKey(run, 'BSA0123456789abcdef');
  submitKey(run);
  const all = opened(submits(run)[0], secret).ponto;
  assert.equal(all.everyone, true);
  assert.equal(all.form.name, 'Brave Search');
  // **Just me, the default**: nothing about everyone.
  ({ run, secret } = braveToPaste(true));
  typeKey(run, 'BSA0123456789abcdef');
  submitKey(run);
  assert.equal('everyone' in opened(submits(run)[0], secret).ponto, false);
  // **And on a catalog entry the facts offer it on**: beside its id.
  run = pontoCard('#setup-ponto-add-linear', { catalog: [{ ...PONTO_LINEAR, shareable: true, everyone: true }] });
  run.text();
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make');
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste');
  const b = bundleUpdate(requests(run).at(-1).nonce, 'ponto');
  run.arrive(b.update);
  press(run, '[data-ponto-for]', (x) => x.dataset.pontoFor === 'everyone');
  typeKey(run, HEX.ponto_plaintext.secret);
  submitKey(run);
  const linear = opened(submits(run)[0], b.secret).ponto;
  assert.deepEqual([linear.catalog, linear.everyone], ['linear', true]);
});
test("Where the facts don't offer everyone, the Paste has no choice and seals none", () => {
  const { run, secret } = braveToPaste(false);
  const t = unescape(run.text());
  assert.ok(!t.includes('Everyone on this vilago') && !t.includes('data-ponto-for'), t);
  typeKey(run, 'BSA0123456789abcdef');
  submitKey(run);
  assert.equal('everyone' in opened(submits(run)[0], secret).ponto, false);
});
