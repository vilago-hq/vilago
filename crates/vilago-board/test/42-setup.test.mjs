// The tasks app's tests for app/parts/42-setup.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { asIs, signUpdate, REPLACED } from './harness.mjs';
import { here, html, EX, unescape } from './harness.mjs';
import { pontoFacts, pontoConn, pontoCard, press as pPress } from './harness.mjs';
import { loadCard, payloads, row, facts } from './harness.mjs';
import { buttons, openPage, asYuki, tap } from './harness.mjs';
import { lit, go, type, yukisSeat } from './harness.mjs';
import { press, answer, seqBytes, b64 } from './harness.mjs';
import { GOLDEN, GOLDEN_PK, BUILT_PAGE, NACL_SRC } from './harness.mjs';
import { OR_KEY, bundleUpdate, opened, setupCard } from './harness.mjs';
import { requests, submits, toPaste, typeKey } from './harness.mjs';
import { submitKey, setupTab, TOOLS, toolsTab } from './harness.mjs';
import { ringFacts, ringAt, sentRing, field } from './harness.mjs';
import { shows, typed, naclVendor, createHash } from './harness.mjs';
test('the inlined TweetNaCl.js is v1.0.3, byte-identical to the vendored file', () => {
  assert.equal(createHash('sha256').update(NACL_SRC).digest('hex'),
    '973cc5733cc7432e30ee4682098f413094f494bccf76a567c23908c5035ddbbc');
  const inlined = html.match(/<script>\n(!function\(i\)[\s\S]*?)<\/script>/);
  assert.ok(inlined, 'no inlined TweetNaCl.js');
  assert.equal(inlined[1], NACL_SRC);
});
test('the identity is built in between its markers, once, and empty in the template', () => {
  assert.equal(html.split('/*IDENTITY*/').length, 2);
  assert.ok(html.includes('const IDENTITY_PK = /*IDENTITY*/""/*IDENTITY_END*/;'));
  assert.equal(b64(GOLDEN.publicKey), GOLDEN_PK, 'the golden seed is the wire format\'s');
});
test('the Setup tab lists Claude, Codex, the four providers and Gmail & Calendar, and each opens its flow', () => {
  const run = setupCard('#setup');
  const t = run.text();
  for (const n of ['Claude', 'Codex', 'OpenRouter', 'OpenAI', 'Ollama Cloud', 'Ollama']) assert.ok(t.includes('<span class="name">' + n + '</span>'), n);
  const opens = run.el('list').querySelectorAll('[data-setup-open]').map((b) => b.dataset.setupOpen);
  // The front page's rows (#1828): Mail, Website logins (site), then the
  // one Browse & search row (#1829's page), then Bluesky.
  // The Pebble row has no open here.
  assert.deepEqual(opens, ['claude', 'codex', 'openrouter', 'openai', 'ollama-cloud', 'ollama', 'gmail', 'icloud',
    'site', 'ponto-browse', 'bluesky']);
  assert.ok(t.includes('Connections') && t.includes('Mail &amp; Calendar'), t);
  press(run, '[data-setup-open]', (b) => b.dataset.setupOpen === 'openai');
  assert.equal(run.location.hash, '#setup-openai');
  assert.ok(run.text().includes('Add OpenAI for live calls and pictures'));
  assert.equal(lit(run), 'setup', 'the bar, Setup lit (#1105)');
});
test('OpenAI\'s row and card say pictures as well as calls (#2219)', () => {
  const run = setupCard('#setup');
  assert.ok(run.text().includes('live calls and pictures'), run.text());
  press(run, '[data-setup-open]', (b) => b.dataset.setupOpen === 'openai');
  const t = run.text();
  assert.ok(t.includes('lets any of your agents make pictures'), t);
  assert.ok(t.includes('verify your organization'), t);
  assert.ok(t.includes('The calls and pictures are billed to your OpenAI account'), t);
});
test('a key flow asks for a bundle on reaching Paste, once, and seals the key to it', () => {
  const run = setupCard('#setup-openrouter');
  let t = run.text();
  assert.ok(t.includes('Add OpenRouter for your agents') && t.includes('Billing'), t);
  assert.equal(requests(run).length, 0, 'nothing asked before Paste');
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make');
  press(run, '[data-setup-keys]');
  assert.deepEqual(run.opened, ['https://openrouter.ai/settings/keys']);
  t = run.text();
  assert.ok(t.includes('Waiting for you'), t);
  t = press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste');
  assert.ok(t.includes('Paste your OpenRouter key') && t.includes('Getting ready'), t);
  run.text();
  const asked = requests(run);
  assert.equal(asked.length, 1);
  assert.equal(asked[0].v, 1);
  assert.equal(asked[0].flow, 'openrouter');
  assert.match(asked[0].nonce, /^[0-9a-f]{16}$/);
  const { update, secret } = bundleUpdate(asked[0].nonce);
  run.arrive(update);
  const field = typeKey(run, '  ' + OR_KEY.slice(0, 20) + '\n' + OR_KEY.slice(20) + ' ');
  t = submitKey(run);
  assert.equal(field.value, '', 'the field is emptied once the key is sealed');
  assert.ok(t.includes('Adding') && t.includes('Trying the key with OpenRouter'), t);
  const sub = submits(run);
  assert.equal(sub.length, 1);
  assert.equal(sub[0].handoff, update.handoff);
  assert.deepEqual(opened(sub[0], secret), { secret_type: 'provider-key', provider: 'openrouter', secret: OR_KEY });
  assert.equal(requests(run).length, 1, 'asked once');
});
test("a bundle the built-in identity did not sign is refused, and nothing is sent", () => {
  const other = naclVendor.sign.keyPair.fromSeed(seqBytes(0x90, 32));
  for (const [what, make] of [
    ['signed by another identity', (n) => bundleUpdate(n, 'openrouter', { by: other })],
    ['naming its own identity', (n) => bundleUpdate(n, 'openrouter', { by: other, extra: { identity_pk: b64(other.publicKey) } })],
    ['re-dated after signing', (n) => { const b = bundleUpdate(n); b.update.expires_at += 3600; return b; }],
    ['for another flow', (n) => bundleUpdate(n, 'openai')],
  ]) {
    const run = setupCard('#setup-openrouter');
    toPaste(run);
    run.arrive(make(requests(run)[0].nonce).update);
    const t = unescape(run.text());
    assert.ok(t.includes("This didn't come from your agent") && t.includes('Nothing was sent.'), what + ': ' + t);
    assert.ok(!run.el('list').querySelectorAll('[data-setupkey]').length, what + ': no field to type in');
    assert.equal(submits(run).length, 0, what);
  }
});
test('an expired bundle is refused when the flow opens it', () => {
  const run = setupCard('#setup-openrouter');
  toPaste(run);
  run.arrive(bundleUpdate(requests(run)[0].nonce, 'openrouter', { expiresAt: 1000 }).update);
  const t = run.text();
  assert.ok(t.includes('This took too long') && t.includes('Start again'), t);
  assert.ok(!run.el('list').querySelectorAll('[data-setupkey]').length);
  press(run, '[data-setup-again]');
  run.text();
  const asked = requests(run);
  assert.equal(asked.length, 2, 'Start again asks for a new bundle');
  assert.notEqual(asked[0].nonce, asked[1].nonce);
});
test("Add this key turns on only for a whole key, once the flow's bundle has come", () => {
  const run = setupCard('#setup-openrouter');
  toPaste(run);
  const button = () => run.el('list').querySelectorAll('[data-setup-submit]')[0];
  typeKey(run, OR_KEY);
  assert.equal(button().disabled, true, 'no bundle yet');
  run.arrive(bundleUpdate(requests(run)[0].nonce).update);
  for (const [key, off] of [[OR_KEY.slice(0, 20), true], ['sk-ant-' + 'a'.repeat(60), true], [OR_KEY, false]]) {
    typeKey(run, key);
    assert.equal(button().disabled, off, key);
  }
});
test('a bundle answering another nonce is not used', () => {
  const run = setupCard('#setup-openrouter');
  toPaste(run);
  run.arrive(bundleUpdate('0000000000000000').update);
  typeKey(run, OR_KEY);
  const t = run.text();
  assert.ok(t.includes('Getting ready'), t);
  assert.ok(t.includes('data-setup-submit="1" disabled'), 'Add stays off: ' + t);
  submitKey(run);
  assert.equal(submits(run).length, 0);
});
test('the result says how it ended, and an unknown reason takes the hostile ending', () => {
  for (const [result, words] of [
    [{ opened: true, provider: { ok: true } }, 'OpenRouter is added'],
    [{ opened: true, provider: { ok: false, reason: 'no' } }, "OpenRouter didn't accept that key"],
    [{ opened: false, reason: 'expired' }, 'This took too long'],
    [{ opened: false, reason: 'spent' }, 'Already used'],
    [{ opened: false, reason: 'unavailable' }, "Something on our side isn't working"],
    [{ opened: false, reason: 'unopenable' }, "This isn't valid"],
    [{ opened: false, reason: 'made up' }, "This isn't valid"],
  ]) {
    const run = setupCard('#setup-openrouter');
    toPaste(run);
    const { update } = bundleUpdate(requests(run)[0].nonce);
    run.arrive(update);
    typeKey(run, OR_KEY);
    submitKey(run);
    run.arrive({ v: 1, kind: 'handoff.result', handoff: update.handoff, ...result });
    const t = unescape(run.text());
    assert.ok(t.includes(words), JSON.stringify(result) + ': ' + t);
  }
});
test('no typed secret reaches localStorage', () => {
  const storage = new Map();
  const run = setupCard('#setup-openrouter', { storage });
  toPaste(run);
  run.arrive(bundleUpdate(requests(run)[0].nonce).update);
  typeKey(run, OR_KEY);
  // A redraw while it is typed, as an update brings one.
  run.arrive({ v: 1, kind: 'agentconfig.facts', ...EX.facts });
  run.text();
  submitKey(run);
  assert.ok(storage.size > 0, 'the flow keeps its step');
  for (const [k, v] of storage) assert.ok(!v.includes(OR_KEY.slice(9)), k + ' holds the key: ' + v);
});
test('a flow begun from a row asks with that row, and Done goes back to it', () => {
  const t7 = row('t7', { kind: 'task', to: 'yuki', toName: 'Yuki', from: 'j1', fromName: 'j1', opens: 'setup-openrouter' });
  const run = setupCard('', {}, [t7]);
  openPage(run, 't7');
  const b = run.el('list').querySelectorAll('[data-opens]')[0];
  assert.equal(b.dataset.opens, 'setup-openrouter');
  b.onclick();
  assert.equal(run.location.hash, '#setup-openrouter~row-t7');
  run.fire('hashchange');
  toPaste(run);
  const asked = requests(run)[0];
  assert.equal(asked.row, 't7');
  const { update } = bundleUpdate(asked.nonce);
  run.arrive(update);
  typeKey(run, OR_KEY);
  submitKey(run);
  run.arrive({ v: 1, kind: 'handoff.result', handoff: update.handoff, opened: true, provider: { ok: true } });
  const t = run.text();
  assert.ok(t.includes('Its task is done. Ask one of your agents to switch to it.') && t.includes('‹ Tasks'), t);
  press(run, '[data-setup-done]');
  assert.equal(run.location.hash, '#row-t7');
});
test("Setup's Tools row opens the sub-page: each tool by name, the install paragraph below", () => {
  const run = toolsTab(TOOLS);
  const front = unescape(run.text());
  // The front page's row says how many; no spec string, no backends.
  assert.ok(front.includes('3 tools installed'), front);
  assert.ok(!front.includes('aqua:BurntSushi/ripgrep'), front);
  press(run, '[data-setup-open]', (b) => b.dataset.setupOpen === 'tools');
  // The escaping is what the last assertion is about, so it reads the raw text.
  const raw = run.text();
  const t = unescape(raw);
  assert.ok(t.includes('ripgrep') && t.includes('aqua:BurntSushi/ripgrep · 15.1.0'), t);
  assert.ok(t.includes('Claude Code') && t.includes("the harness's own · agents run on Claude Code with it"), t);
  assert.ok(t.includes('core, aqua, github, gitlab or ubi') && t.includes('github:owner/repo'), t);
  assert.ok(t.includes('12 GB free') && t.includes('03:15–04:30 Pacific'), t);
  assert.ok(t.includes('https://mise.jdx.dev/registry.html') && !t.includes('href="https://mise'), t);
  assert.ok(!raw.includes('<img src=x') && !raw.includes('<b>y</b>') && raw.includes('&lt;img src=x onerror=1&gt;'), raw);
});
test("Setup shows no Tools row when the harness sends none", () => {
  const t = toolsTab(undefined).text();
  assert.ok(!t.includes('tools installed'), t);
});
test("Setup's Bluesky row says who is connected, and sends one Disconnect", () => {
  const run = setupTab([{ kind: 'bluesky', account: '@yuki.bsky.social', dms: true }]);
  let t = unescape(run.text());
  assert.ok(t.includes('@yuki.bsky.social · direct messages allowed'), t);
  t = press(run, '[data-disconnect]');
  assert.ok(!t.includes('data-disconnect='), 'a second Disconnect is offered: ' + t);
  const sent = payloads(run.sent).filter((p) => p.kind === 'connection.disconnect');
  assert.equal(sent.length, 1, JSON.stringify(sent));
  assert.equal(sent[0].connection, 'bluesky');
  run.arrive({ v: 1, kind: 'connection.result', request: sent[0].request, ok: true,
    said: 'Disconnected. Also revoke the app password in Bluesky: Settings → App passwords.' });
  t = unescape(run.text());
  assert.ok(t.includes('Disconnected. Also revoke the app password in Bluesky'), t);
});
test("no Pebble row where the install's door isn't open", () => {
  const t = unescape(ringAt('#setup', { available: false }).text());
  assert.ok(!t.includes('Pebble Index'), t);
});
test("the Pebble row says what it is, then waiting, then where notes go", () => {
  let t = unescape(ringAt('#setup', {}).text());
  assert.ok(t.includes('Pebble Index') && t.includes("your ring's voice notes, to an agent"), t);
  assert.ok(/data-setup-open="pebble">Set up</.test(t), t);
  t = unescape(ringAt('#setup', { on: true }).text());
  assert.ok(t.includes("link sent in this chat · waiting for your ring's test"), t);
  const heard = Math.floor(Date.now() / 1000) - 300;
  t = unescape(ringAt('#setup', { on: true, tested: true, agent: 'j2', heard }).text());
  assert.ok(t.includes('notes go to Du - j2 · last note 5 minutes ago'), t);
  assert.ok(/data-pebble-act="disconnect"[^>]*>Disconnect</.test(t), t);
  t = unescape(ringAt('#setup', { on: true, tested: true, heard: null }).text());
  assert.ok(t.includes('notes go to Unu - j1 · no notes yet'), t);
});
test("the ring's page: Yuki's words, a pick of agents, and Make my link sends once", () => {
  const run = ringAt('#setup-pebble', {});
  let t = unescape(run.text());
  assert.ok(t.includes('Hold your ring and talk. What you say comes to one of your agents, in your chat with it. ' +
    'It can answer, call you back, remind you and keep your tasks; for your mail, calendar or anything private, ' +
    'it asks you to type.'), t);
  assert.ok(t.includes('your first agent') && t.includes('Du - j2'), t);
  assert.ok(t.includes('Copy the link I send in this chat.') && t.includes('Tap Send test event.'), t);
  assert.ok(t.includes('Anyone with the link can talk to your agent as you.'), t);
  press(run, '[data-pebble-agent]', (b) => b.dataset.pebbleAgent === 'j2');
  t = press(run, '[data-pebble-act]', (b) => b.dataset.pebbleAct === 'connect');
  assert.ok(t.includes('Sending…'), t);
  press(run, '[data-pebble-act]', () => true);
  const sent = sentRing(run);
  assert.equal(sent.length, 1, JSON.stringify(sent));
  assert.equal(sent[0].kind, 'pebble.connect');
  assert.equal(sent[0].agent, 'j2');
  assert.equal(typeof sent[0].request, 'string');
  // An answer to another request changes nothing.
  run.arrive({ v: 1, kind: 'pebble.result', request: 'not-ours', ok: true, said: '' });
  assert.ok(unescape(run.text()).includes('Sending…'));
  run.arrive({ v: 1, kind: 'pebble.result', request: sent[0].request, ok: true, said: '' });
  t = unescape(run.text());
  assert.ok(t.includes('Link sent in this chat') && t.includes("Waiting for your ring's test…"), t);
  assert.ok(t.includes('Notes will go to Du - j2.'), t);
});
test("a refused act says why, and can be tried again", () => {
  const run = ringAt('#setup-pebble', {});
  press(run, '[data-pebble-act]', (b) => b.dataset.pebbleAct === 'connect');
  const [first] = sentRing(run);
  run.arrive({ v: 1, kind: 'pebble.result', request: first.request, ok: false,
    said: "The ring isn't set up on this install." });
  const t = unescape(run.text());
  assert.ok(t.includes("The ring isn't set up on this install.") && !t.includes('Sending…'), t);
  press(run, '[data-pebble-act]', (b) => b.dataset.pebbleAct === 'connect');
  assert.equal(sentRing(run).length, 2);
});
test("waiting: New link keeps the agent, and Disconnect ends it", () => {
  const run = ringAt('#setup-pebble', { on: true, agent: 'j2' });
  let t = unescape(run.text());
  assert.ok(t.includes('Link sent in this chat') && t.includes('Copy the link from this chat.'), t);
  press(run, '[data-pebble-act]', (b) => b.dataset.pebbleAct === 'renew');
  let sent = sentRing(run);
  assert.equal(sent[0].kind, 'pebble.renew');
  assert.equal(sent[0].agent, 'j2');
  run.arrive({ v: 1, kind: 'pebble.result', request: sent[0].request, ok: true, said: '' });
  press(run, '[data-pebble-act]', (b) => b.dataset.pebbleAct === 'disconnect');
  sent = sentRing(run);
  assert.equal(sent[1].kind, 'pebble.disconnect');
  assert.equal(sent[1].agent, undefined);
});
test("connected: picking another agent sends pebble.agent, the same one nothing", () => {
  const run = ringAt('#setup-pebble', { on: true, tested: true, agent: 'j1', heard: null });
  let t = unescape(run.text());
  assert.ok(t.includes('No notes yet') && t.includes('New link') && t.includes('Disconnect'), t);
  press(run, '[data-pebble-agent]', (b) => b.dataset.pebbleAgent === 'j1');
  assert.equal(sentRing(run).length, 0);
  press(run, '[data-pebble-agent]', (b) => b.dataset.pebbleAgent === 'j2');
  const sent = sentRing(run);
  assert.equal(sent.length, 1);
  assert.equal(sent[0].kind, 'pebble.agent');
  assert.equal(sent[0].agent, 'j2');
});
// The final review's fixes (#1023 PR 3).
test("the ring's page has the bar, Setup lit, and Make my link comes before the phone steps", () => {
  const run = ringAt('#setup-pebble', {});
  const t = unescape(run.text());
  assert.equal(lit(run), 'setup', 'the bar, Setup lit (#1105)');
  assert.ok(t.indexOf('Make my link') < t.indexOf('Then, on your phone'), t);
});
test("an act with no answer gives its buttons back after a minute", () => {
  const run = ringAt('#setup-pebble', {});
  press(run, '[data-pebble-act]', (b) => b.dataset.pebbleAct === 'connect');
  const [first] = sentRing(run);
  const wait = run.timers.filter((x) => x.ms === 60000);
  assert.equal(wait.length, 1, JSON.stringify(run.timers.map((x) => x.ms)));
  wait[0].f();
  let t = unescape(run.text());
  assert.ok(t.includes('No answer came. Try again.') && !t.includes('Sending…'), t);
  // Its answer, late, changes nothing; a new tap sends again.
  run.arrive({ v: 1, kind: 'pebble.result', request: first.request, ok: true, said: '' });
  t = unescape(run.text());
  assert.ok(!t.includes('Link sent in this chat'), t);
  press(run, '[data-pebble-act]', (b) => b.dataset.pebbleAct === 'connect');
  assert.equal(sentRing(run).length, 2);
});
test("New link before the facts come goes to the agent picked, as the page says", () => {
  const run = ringAt('#setup-pebble', {});
  press(run, '[data-pebble-agent]', (b) => b.dataset.pebbleAgent === 'j2');
  press(run, '[data-pebble-act]', (b) => b.dataset.pebbleAct === 'connect');
  run.arrive({ v: 1, kind: 'pebble.result', request: sentRing(run)[0].request, ok: true, said: '' });
  press(run, '[data-pebble-act]', (b) => b.dataset.pebbleAct === 'renew');
  const sent = sentRing(run);
  assert.equal(sent[1].kind, 'pebble.renew');
  assert.equal(sent[1].agent, 'j2');
});
test("a ring result with no request is not ours", () => {
  const run = ringAt('#setup-pebble', {});
  run.arrive({ v: 1, kind: 'pebble.result', request: null, ok: false, said: 'Not for this card.' });
  assert.ok(!unescape(run.text()).includes('Not for this card.'));
});
test("an agent's name on the ring's page is escaped", () => {
  const agents = EX.facts.agents.map((a, i) => (i === 1 ? { ...a, name: '<b>x' } : a));
  const run = loadCard([facts([], yukisSeat), { ...ringFacts({}), agents }],
    { ...asYuki, hash: '#setup-pebble', page: BUILT_PAGE, crypto: true });
  const t = run.text();
  assert.ok(t.includes('&lt;b&gt;x') && !t.includes('<b>x'), t);
});

// ---- Setup's front page (#1828) ----
// The fixture: two Ponto connections of one service (Stripe and Stripe-2),
// one SSH connection, and 12 tools.
const TWO_STRIPE = [
  { kind: 'ponto', id: 'stripe', account: 'Stripe', rule: 'read_and_change', groups: true,
    env: ['STRIPE_KEY'], linked_at: 1794000000 },
  { kind: 'ponto', id: 'stripe-2', account: 'Stripe', rule: 'read_and_change', groups: false,
    env: ['STRIPE_KEY_2'], linked_at: 1794100000 },
];
const TWELVE = { approved: Array.from({ length: 8 }, (_, i) => ({ tool: 'tool-' + i, spec: 'github:o/r' + i, version: '1.0.' + i })),
  harness: Array.from({ length: 4 }, (_, i) => ({ name: 'own-' + i, version: '2.' + i, why: 'what it does' })),
  backends: ['mise'], free: '90 GB free.', window: '03:15–04:30' };

test("The front page shows your services as rows, one per service, and one Browse row", () => {
  const run = loadCard([facts([], yukisSeat), pontoFacts({ connections: TWO_STRIPE, catalog: [] })],
    { ...asYuki, hash: '#setup', page: BUILT_PAGE, crypto: true });
  const t = unescape(run.text());
  // One row per service, not one per connection: "2 accounts" for Stripe.
  assert.ok(t.includes('Stripe') && t.includes('2 accounts'), t);
  assert.ok(t.includes('Browse & search services'), t);
});

test('"N tools installed" opens the tools sub-page, and the front page has no spec', () => {
  const run = loadCard([facts([], yukisSeat), { ...EX.facts, tools: TWELVE }],
    { ...asYuki, hash: '#setup', page: BUILT_PAGE, crypto: true });
  const t = unescape(run.text());
  assert.ok(t.includes('12 tools installed'), t);
  assert.ok(!t.includes('github:o/r0'), t);
  press(run, '[data-setup-open]', (b) => b.dataset.setupOpen === 'tools');
  const sub = unescape(run.text());
  assert.ok(sub.includes('tool-0') && sub.includes('tool-7') && sub.includes('own-3'), sub);
  assert.ok(sub.includes('install_tool'), sub);
});

test("A service's page lists its two accounts, with Add another", () => {
  const run = loadCard([facts([], yukisSeat), pontoFacts({ connections: TWO_STRIPE, catalog: [] })],
    { ...asYuki, hash: '#setup', page: BUILT_PAGE, crypto: true });
  press(run, '[data-ponto-page]', (b) => b.dataset.pontoPage === 'stripe');
  const t = unescape(run.text());
  // The page lists both accounts (the other one opens its page) and offers Add another.
  assert.ok(t.includes('2 accounts'), t);
  assert.ok(t.includes('data-ponto-page="stripe-2"'), t);
  assert.ok(t.includes('data-setup-open="ponto-new">Add another'), t);
  press(run, '[data-ponto-page]', (b) => b.dataset.pontoPage === 'stripe-2');
  assert.equal(run.location.hash, '#setup-ponto-row-stripe-2');
  assert.ok(unescape(run.text()).includes('data-ponto-page="stripe"'), 'its page lists the first too');
});

test("A service with one account has no accounts list on its page", () => {
  const run = loadCard([facts([], yukisSeat), pontoFacts({ connections: [TWO_STRIPE[0]], catalog: [] })],
    { ...asYuki, hash: '#setup', page: BUILT_PAGE, crypto: true });
  press(run, '[data-ponto-page]', (b) => b.dataset.pontoPage === 'stripe');
  const t = unescape(run.text());
  assert.ok(!t.includes('accounts') && !t.includes('Add another'), t);
});

// **No AI yet** (#2123): a first run with none opens Setup on "Choose your
// AI", with every way to add one; with any provider in the facts it's "AI
// providers", as before. While no facts have come, Setup waits.
test("with no AI to run on, Setup's first section is Choose your AI", () => {
  const card = (extra) => unescape(loadCard([facts([], yukisSeat), ...extra],
    { ...asYuki, hash: '#setup', page: BUILT_PAGE, crypto: true }).text());
  const none = card([{ ...EX.facts, providers: [] }]);
  assert.ok(none.includes('Choose your AI') && !none.includes('AI providers'), none);
  assert.ok(none.includes('Your agents need an AI to think with.'), none);
  for (const flow of ['claude', 'codex', 'openrouter', 'ollama-cloud', 'ollama']) {
    assert.ok(none.includes('data-setup-open="' + flow + '"'), flow + ': ' + none);
  }
  assert.ok(EX.facts.providers.length > 0, 'the example has providers');
  const some = card([EX.facts]);
  assert.ok(some.includes('AI providers') && !some.includes('Choose your AI'), some);
  const unknown = card([]);
  assert.ok(unknown.includes('Getting your settings…') && !unknown.includes('Choose your AI') && !unknown.includes('data-setup-open'), unknown);
});
test('Pictures from appears only for two keys and sends a personal choice', () => {
  const storage = new Map();
  const run = setupCard('#setup', { storage });
  assert.ok(!run.text().includes('Pictures from'));
  run.arrive({ ...EX.facts, pictures_from: 'openrouter' });
  const t = run.text();
  assert.ok(t.includes('Pictures from') && t.includes('OpenRouter (Nano Banana Pro)') && t.includes('OpenAI (GPT Image 2.6)'));
  const selected = () => run.el('list').querySelectorAll('[data-pictures-from]')
    .filter(b => b.attrs['aria-pressed'] === 'true').map(b => b.dataset.picturesFrom);
  assert.deepEqual(selected(), ['openrouter']);
  const pick = (kind) => press(run, '[data-pictures-from]', b => b.dataset.picturesFrom === kind);
  assert.ok(pick('openai').includes('Saving your choice'));
  assert.deepEqual(selected(), ['openrouter'], 'wait for signed facts before showing a change');
  const choices = () => payloads(run.sent).filter(p => p.kind === 'agentconfig.prefs').map(p => p.pictures_from);
  assert.deepEqual(choices(), ['openai']);
  run.arrive({ ...EX.facts, pictures_from: 'openai' });
  assert.ok(!run.text().includes('Saving your choice'));
  assert.deepEqual(selected(), ['openai']);
  pick('openrouter');
  assert.deepEqual(choices(), ['openai', 'openrouter']);
  run.arrive({ ...EX.facts, pictures_from: null });
  assert.ok(!run.text().includes('Pictures from'));
  assert.equal(run.el('list').querySelectorAll('[data-pictures-from]').length, 0);
});
test('Pictures from reopens with the cached choice and asks for no new facts', async () => {
  const storage = new Map();
  const replay = [facts([], yukisSeat), { ...EX.facts, pictures_from: 'openai' }];
  const opts = { ...asYuki, storage, hash: '#setup', page: BUILT_PAGE, crypto: true };
  const run = loadCard(replay, opts);
  run.text();
  // Close before the harness confirms the tap.
  press(run, '[data-pictures-from]', b => b.dataset.picturesFrom === 'openrouter');
  const tap = payloads(run.sent).find(p => p.kind === 'agentconfig.prefs');
  assert.equal(tap.pictures_from, 'openrouter');
  const next = loadCard([...replay, tap], { ...opts, resolves: true });
  await Promise.resolve();
  assert.equal(next.listenedFrom(), replay.length + 1, 'opened from the saved copy');
  assert.equal(payloads(next.sent).filter(p => p.kind === 'agentconfig.ask_facts').length, 0);
  assert.ok(!next.text().includes('Saving your choice'), 'the copy skips the tap');
  const selected = () => next.el('list').querySelectorAll('[data-pictures-from]')
    .filter(b => b.attrs['aria-pressed'] === 'true').map(b => b.dataset.picturesFrom);
  assert.deepEqual(selected(), ['openai']);
  next.arrive({ ...EX.facts, pictures_from: 'openrouter' });
  next.text();
  assert.deepEqual(selected(), ['openrouter']);
});

// Run the page's own timers without waiting half a minute (#2249).
const asksForSettings = run => payloads(run.sent).filter(p => p.kind === 'agentconfig.ask_facts').length;
function fireWait(run, ms) {
  const i = run.timers.findIndex(t => t.ms === ms);
  assert.ok(i >= 0, 'no timer for ' + ms + ' ms');
  run.timers.splice(i, 1)[0].f();
}
const missingSettings = (opts = {}) => loadCard([facts([], yukisSeat)],
  { ...asYuki, hash: '#setup', resolves: true, page: BUILT_PAGE, crypto: true, ...opts });

test('Setup backs off after a lost request, stops at three, and still lets the person retry (#2249)', async () => {
  const run = missingSettings();
  await Promise.resolve();
  assert.equal(asksForSettings(run), 1);
  assert.doesNotMatch(run.text(), /Try again/);
  run.arrive(facts([], yukisSeat));
  assert.equal(asksForSettings(run), 1, 'board refresh');
  fireWait(run, 10000);
  assert.equal(asksForSettings(run), 2);
  const late = unescape(run.text());
  assert.ok(late.includes("Your settings haven't reached this app yet") && late.includes('Try again'));
  assert.doesNotMatch(late, /data-setup-open|Choose your AI|>Add</);
  fireWait(run, 20000);
  assert.equal(asksForSettings(run), 3);
  for (const t of run.timers.slice()) t.f();
  run.arrive(facts([], yukisSeat));
  assert.equal(asksForSettings(run), 3, 'no fourth automatic send');
  assert.match(press(run, '[data-facts-again]'), /Getting your settings…/);
  assert.equal(asksForSettings(run), 4);
  run.arrive(EX.facts);
  assert.match(run.text(), /AI providers/);
  assert.doesNotMatch(run.text(), /Try again|Getting your settings/);
  fireWait(run, 10000);
  assert.equal(asksForSettings(run), 4);
});

test('a late signed answer stops the retries, even after a bad signature (#2249)', async () => {
  const run = missingSettings();
  await Promise.resolve();
  run.arrive(asIs({ ...signUpdate(EX.facts, 2000), providers: [] }));
  fireWait(run, 10000);
  assert.equal(asksForSettings(run), 2);
  assert.doesNotMatch(run.text(), /Choose your AI/);
  run.arrive(EX.facts);
  fireWait(run, 20000);
  assert.match(run.text(), /AI providers/);
  assert.equal(asksForSettings(run), 2);
});

test('a replaced card and a visitor do not ask again for settings (#2249)', async () => {
  for (const stop of [REPLACED, facts([], { ...yukisSeat, visitorAddrs: [asYuki.selfAddr] })]) {
    const run = missingSettings();
    await Promise.resolve();
    assert.equal(asksForSettings(run), 1);
    run.arrive(stop);
    fireWait(run, 10000);
    assert.equal(asksForSettings(run), 1);
  }
});

test('a failed first send still lets the card announce its open and retry (#2249)', async () => {
  const run = missingSettings({ instrument: `
    const sendUpdate = webxdc.sendUpdate;
    webxdc.sendUpdate = (u) => {
      if (u.payload.kind === 'agentconfig.ask_facts') {
        webxdc.sendUpdate = sendUpdate;
        throw new Error('send failed');
      }
      sendUpdate(u);
    };` });
  await Promise.resolve();
  assert.ok(payloads(run.sent).some(p => p.type === 'opened'));
  fireWait(run, 10000);
  assert.equal(asksForSettings(run), 1);
  press(run, '[data-facts-again]');
  assert.equal(asksForSettings(run), 2);
  fireWait(run, 20000);
  assert.equal(asksForSettings(run), 2, 'the tap superseded the pending retry');
});

// **A saved key shows as saved, on any card** (#2250): Setup's key rows read
// the facts' `keys`, not a flow's handoff history, which a card renewed or
// replaced since the key was added doesn't have. Replace is the same flow.
const OPENAI_SAVED = { kind: 'openai', name: 'openai-yuki', added_at: 1791640000, works: true };
// One key row as drawn: its name to the end of its button.
function keyRow(run, flow, name) {
  const t = unescape(run.text());
  const from = t.indexOf('<span class="name">' + name + '</span>');
  assert.ok(from >= 0, name + ' has no row in ' + t);
  const at = t.indexOf('data-setup-open="' + flow + '"', from);
  assert.ok(at >= 0, name + ' has no button in ' + t);
  return t.slice(from, t.indexOf('</button>', at) + '</button>'.length);
}
test('Setup names the saved call mode on the OpenAI row', () => {
  for (const [calls, words] of [['live', 'Calls on GPT-Live, with your camera.'], ['voice', 'Calls are voice only (older model).']]) {
    const run = setupCard('#setup');
    run.arrive({ ...EX.facts, keys: [{ ...OPENAI_SAVED, calls }] });
    const row = keyRow(run, 'openai', 'OpenAI');
    assert.ok(row.includes('Working. ' + words), row);
    assert.ok(row.includes('Replace'), row);
  }
});
test('OpenAI done says when a new key only supports voice', () => {
  const run = setupCard('#setup-openai');
  toPaste(run);
  const { update } = bundleUpdate(requests(run)[0].nonce, 'openai');
  run.arrive(update);
  typeKey(run, 'sk-proj-' + 'a'.repeat(48));
  submitKey(run);
  run.arrive({ v: 1, kind: 'handoff.result', handoff: update.handoff, opened: true, provider: { ok: true, calls: 'voice' } });
  const page = unescape(run.text());
  assert.ok(page.includes('OpenAI is added') && page.includes('Calls are voice only'), page);
});
test('a saved OpenAI key says it works and offers Replace, from the facts alone (#2250)', () => {
  const run = setupCard('#setup');
  let row = keyRow(run, 'openai', 'OpenAI');
  assert.ok(row.includes('<span class="line">live calls and pictures</span>') && row.includes('data-setup-open="openai">Add<'), row);
  run.arrive({ ...EX.facts, keys: [OPENAI_SAVED] });
  row = keyRow(run, 'openai', 'OpenAI');
  assert.ok(row.includes('<span class="line">Working. Your agents can answer calls and make pictures with it.</span>'), row);
  assert.ok(row.includes('<button class="small" data-setup-open="openai">Replace</button>'), row);
  // A fresh card: no flow's history says it was added.
  assert.equal(run.ev('HANDOFF_UPDATES.length'), 0);
  // The kinds not saved are still to add.
  for (const [flow, name] of [['openrouter', 'OpenRouter'], ['ollama-cloud', 'Ollama Cloud'], ['ollama', 'Ollama']]) {
    assert.ok(keyRow(run, flow, name).includes('data-setup-open="' + flow + '">Add<'), flow);
  }
  // Replace opens OpenAI's own flow.
  press(run, '[data-setup-open]', (b) => b.dataset.setupOpen === 'openai');
  assert.equal(run.location.hash, '#setup-openai');
  assert.ok(run.text().includes('Add OpenAI for live calls and pictures'));
});
test('a saved key that does not work says to replace it, as the main button (#2250)', () => {
  const run = setupCard('#setup');
  run.arrive({ ...EX.facts, keys: [{ ...OPENAI_SAVED, works: false }, { kind: 'openrouter', name: 'openrouter-yuki', added_at: 1, works: null }] });
  const row = keyRow(run, 'openai', 'OpenAI');
  assert.ok(row.includes('<span class="line">Not working: replace the key</span>'), row);
  assert.ok(row.includes('<button class="small primary" data-setup-open="openai">Replace</button>'), row);
  // Nothing known about it is not "not working".
  const or = keyRow(run, 'openrouter', 'OpenRouter');
  assert.ok(or.includes('<span class="line">Working. Your agents can use it.</span>'), or);
  assert.ok(or.includes('<button class="small" data-setup-open="openrouter">Replace</button>'), or);
});
// Facts from a harness before `keys` don't say which are saved; no facts at
// all is Setup's own wait (#2249).
test('facts that do not say which keys are saved leave a key row claiming neither (#2250)', () => {
  const older = { ...EX.facts };
  delete older.keys;
  const run = loadCard([facts([], yukisSeat), older], { ...asYuki, hash: '#setup', page: BUILT_PAGE, crypto: true });
  const row = keyRow(run, 'openai', 'OpenAI');
  assert.ok(row.includes('<span class="line">live calls and pictures</span>'), row);
  assert.ok(row.includes('data-setup-open="openai">Open<'), row);
});
