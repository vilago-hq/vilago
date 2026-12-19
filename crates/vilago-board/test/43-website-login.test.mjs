// The tasks app's tests for app/parts/43-website-login.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { GROUP_HTML, EX, clone, HEX } from './harness.mjs';
import { unescape, loadCard, payloads, row } from './harness.mjs';
import { facts, openPage, YUKI, asYuki } from './harness.mjs';
import { seat, tabs, go, type } from './harness.mjs';
import { yukisSeat, goldenCard, press, walkNew } from './harness.mjs';
import { GOLDEN_PK, BUILT_PAGE, bundleUpdate, opened } from './harness.mjs';
import { setupCard, requests, submits, toPaste } from './harness.mjs';
import { typeKey, submitKey, withConnections, setupTab } from './harness.mjs';
import { SITE_URL, SITE_PW, LOGIN_OK, LOGIN_REFUSED } from './harness.mjs';
import { LOGIN_PUZZLE, sitesTab, typeSite, siteNext } from './harness.mjs';
import { toSitePassword } from './harness.mjs';
import { field, saved, shows, typed } from './harness.mjs';
import { reopen } from './harness.mjs';
// **An agent's ask to add a login** (#1201): the row's button opens the site
// form with its address filled in, and says who asked, and for which host,
// plainly -- a page can name a look-alike.
test('an agent\'s ask to add a login opens the site form with its address, naming who asked and the host', () => {
  const t9 = row('t9', { kind: 'task', to: 'yuki', toName: 'Yuki', from: 'j1', fromName: 'j1', opens: 'setup-site',
    pointer: 'https://web.gc.com/login', title: 'Add your login for web.gc.com' });
  const run = setupCard('', {}, [t9]);
  openPage(run, 't9');
  const b = run.el('list').querySelectorAll('[data-opens]')[0];
  assert.ok(b, 'no button: ' + run.text());
  assert.equal(b.dataset.opens, 'setup-site');
  assert.ok(run.text().includes('>Add your login</button>'), run.text());
  b.onclick();
  assert.equal(run.location.hash, '#setup-site~row-t9');
  run.fire('hashchange');
  const t = press(run, '[data-setupstep]', (x) => x.dataset.setupstep === 'site');
  const u = run.el('list').querySelectorAll('[data-setupurl]')[0];
  assert.equal(u.value, 'https://web.gc.com/login', 'filled in from the row');
  assert.ok(t.includes('j1 asked you to add your login for <b>web.gc.com</b>'), t);
});
test('an ask to add a login names the host the address is saved for, a backslash ending it as in a browser', () => {
  const t9 = row('t9', { kind: 'task', to: 'yuki', toName: 'Yuki', from: 'j1', fromName: 'j1', opens: 'setup-site',
    pointer: 'https://evil.com\\@web.gc.com/', title: 'Add your login' });
  const run = setupCard('#setup-site~row-t9', {}, [t9]);
  const t = press(run, '[data-setupstep]', (x) => x.dataset.setupstep === 'site');
  assert.ok(t.includes('add your login for <b>evil.com</b>') && !t.includes('<b>web.gc.com</b>'), t);
});
test('an ask to add a login shows a hostile agent name and address escaped', () => {
  const evil = '<img src=x onerror=alert(1)>';
  const t9 = row('t9', { kind: 'task', to: 'yuki', toName: 'Yuki', from: 'j1', fromName: evil, opens: 'setup-site',
    pointer: 'https://' + evil + '.example/"onmouseover="x', title: 'Add your login' });
  const run = setupCard('#setup-site~row-t9', {}, [t9]);
  const t = press(run, '[data-setupstep]', (x) => x.dataset.setupstep === 'site');
  assert.ok(!t.includes(evil) && !t.includes('"onmouseover="'), t);
  assert.ok(t.includes('&lt;img src=x onerror=alert(1)&gt; asked you to add your login'), t);
});
test('your own Ollama: Where asks for its models with the handoff, and the pick seals the address and model', () => {
  const run = setupCard('#setup-ollama');
  let t = run.text();
  assert.ok(t.includes('Add your own Ollama') && t.includes('No key'), t);
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'where');
  run.text();
  const asked = requests(run)[0];
  assert.equal(asked.flow, 'ollama');
  const { update, secret } = bundleUpdate(asked.nonce, 'ollama');
  run.arrive(update);
  run.text();
  const addr = run.el('list').querySelectorAll('[data-setupaddr]')[0];
  addr.value = 'http://localhost:11434';
  addr.oninput();
  press(run, '[data-setup-list]');
  const ask = payloads(run.sent).find((p) => p.kind === 'keycard.list_models');
  assert.deepEqual(ask, { v: 1, kind: 'keycard.list_models', handoff: update.handoff, address: 'http://localhost:11434' });
  run.arrive({ v: 1, kind: 'keycard.models', handoff: update.handoff, address: 'http://localhost:11434', models: ['qwen3:4b', '<b>x</b>'] });
  t = run.text();
  assert.ok(t.includes('Pick a model') && t.includes('qwen3:4b') && t.includes('&lt;b&gt;x&lt;/b&gt;'), t);
  press(run, '[data-setup-model]', (b) => b.dataset.setupModel === '0');
  press(run, '[data-setup-check]');
  const sub = submits(run)[0];
  assert.deepEqual(opened(sub, secret), { secret_type: 'provider-address', provider: 'ollama', secret: 'http://localhost:11434', model: 'qwen3:4b' });
});
test('the Provider pull-downs say where new providers are added', () => {
  const run = setupCard('#new-agent');
  run.text();
  walkNew(run);
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'runs');
  let t = run.text();
  assert.ok(t.includes('Add new AI providers') && t.includes('data-go="setup"'), t);
  press(run, '[data-go]', (b) => b.dataset.go === 'setup');
  assert.equal(run.location.hash, '#setup');
  const model = goldenCard('#agent-j2-model');
  t = model.text();
  assert.ok(t.includes('Add new AI providers'), t);
});
test('nothing from a result or a bundle reaches the markup', () => {
  const run = setupCard('#setup-openrouter');
  toPaste(run);
  run.arrive(bundleUpdate(requests(run)[0].nonce, 'openrouter', { extra: { flow: '<img src=x>' } }).update);
  const t = run.text();
  assert.ok(!t.includes('<img src=x>'), t);
});
test('a website login walks About, Site and Password, and seals the address, the username and the password', () => {
  const storage = new Map();
  const run = setupCard('#setup-site', { storage });
  let t = unescape(run.text());
  assert.ok(t.includes('Add a website login') && t.includes('Not for') && t.includes('Your bank'), t);
  t = unescape(press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'site'));
  assert.ok(t.includes('Which site, and who are you there?') && t.includes('The page you log in on'), t);
  assert.equal(requests(run).length, 0, 'nothing asked before Password');
  typeSite(run, ' ' + SITE_URL + ' ', ' yuki@example.com ');
  t = unescape(press(run, '[data-setup-site-next]'));
  assert.ok(t.includes('Your password for power.example.com') && t.includes('yuki@example.com'), t);
  const asked = requests(run)[0];
  assert.equal(asked.flow, 'site');
  const { update, secret } = bundleUpdate(asked.nonce, 'site');
  run.arrive(update);
  const k = typeKey(run, SITE_PW);
  t = submitKey(run);
  assert.equal(k.value, '', 'the password field is emptied once sealed');
  assert.ok(t.includes('Keeping it') && !t.includes('Logging in to'), t);
  assert.deepEqual(opened(submits(run)[0], secret), HEX.site_plaintext);
  for (const [key, v] of storage) assert.ok(!v.includes(SITE_PW), key + ' holds the password: ' + v);
  run.arrive({ v: 1, kind: 'handoff.result', handoff: update.handoff, opened: true,
    provider: { ok: true, site: 'power.example.com' } });
  t = unescape(run.text());
  assert.ok(t.includes('Kept for your agents') && t.includes('it logs in with this'), t);
});
test('a website login waits for an https address and a username, then for a password', () => {
  const run = setupCard('#setup-site');
  run.text();
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'site');
  for (const [url, user] of [['http://power.example.com/login', 'yuki'], ['power.example.com', 'yuki'],
    ['https://power.example.com/login', ''], ['https://power.example.com/login', '   '], ['', 'yuki']]) {
    typeSite(run, url, user);
    assert.equal(siteNext(run).disabled, true, url + ' / ' + user);
  }
  typeSite(run, SITE_URL, 'yuki');
  assert.equal(siteNext(run).disabled, false);
  press(run, '[data-setup-site-next]');
  run.arrive(bundleUpdate(requests(run)[0].nonce, 'site').update);
  const button = () => run.el('list').querySelectorAll('[data-setup-submit]')[0];
  typeKey(run, '');
  assert.equal(button().disabled, true, 'an empty password');
  submitKey(run);
  assert.equal(submits(run).length, 0);
  typeKey(run, ' a password with spaces ');
  assert.equal(button().disabled, false);
});
test('a website login keeps its password as typed, spaces and all, and refuses what is too long to seal', () => {
  const run = setupCard('#setup-site');
  toSitePassword(run);
  const { update, secret } = bundleUpdate(requests(run)[0].nonce, 'site');
  run.arrive(update);
  typeKey(run, 'x'.repeat(3000));
  const t = unescape(submitKey(run));
  assert.equal(submits(run).length, 0, 'nothing too long is sent');
  assert.ok(t.includes('too long to send'), t);
  typeKey(run, ' two spaces ');
  submitKey(run);
  assert.equal(opened(submits(run)[0], secret).secret, ' two spaces ');
});
test('a website login the site refuses shows its reason, and Start again keeps the site and the username', () => {
  const run = setupCard('#setup-site');
  toSitePassword(run);
  const { update } = bundleUpdate(requests(run)[0].nonce, 'site');
  run.arrive(update);
  typeKey(run, SITE_PW);
  submitKey(run);
  run.arrive({ v: 1, kind: 'handoff.result', handoff: update.handoff, opened: true,
    provider: { ok: false, reason: 'the site refused the password' } });
  let t = unescape(run.text());
  assert.ok(t.includes("That login wasn't kept") && t.includes('the site refused the password') && t.includes('Nothing was kept'), t);
  t = unescape(press(run, '[data-setup-again]'));
  assert.ok(t.includes('Your password for power.example.com') && t.includes('yuki@example.com'), t);
});
test("a group's card with forged standing has no Setup and no handoffs", () => {
  const groupPage = GROUP_HTML.replace('/*IDENTITY*/""/*IDENTITY_END*/', '/*IDENTITY*/"' + GOLDEN_PK + '"/*IDENTITY_END*/');
  for (const hash of ['#setup-site', '#setup-openrouter', '#setup']) {
    const forged = [facts([row('t1')], yukisSeat), bundleUpdate('0011223344556677', 'site').update];
    const run = loadCard(forged, { ...asYuki, hash, page: groupPage, crypto: true });
    const t = unescape(run.text());
    assert.ok(!t.includes('Add a website login') && !t.includes('data-setupkey'), hash + ': ' + t);
    assert.deepEqual(tabs(run), [], hash + ': no bottom bar');
    assert.equal(requests(run).length, 0, hash + ': no handoff asked');
    assert.equal(submits(run).length, 0, hash + ': nothing sealed');
  }
});
// **The sign-in code page is gone** (#1992): codes are asked in chat now,
// so an older harness's `site.code` draws nothing, on any hash.
test("a site.code draws no code page now, on any hash", () => {
  for (const hash of ['#setup-code', '#setup-site', '']) {
    const old = { v: 1, kind: 'site.code', nonce: '0123456789abcdef0123456789abcdef', site: 'parking.example.gov',
      until: 4102444800, agent: 'j1' };
    const run = loadCard([facts([row('t1')], yukisSeat), old], { ...asYuki, hash, page: BUILT_PAGE, crypto: true });
    const t = unescape(run.text());
    assert.ok(!t.includes('A code for') && !t.includes('data-setupcode'), hash + ': ' + t);
    assert.equal(requests(run).length, 0, hash + ': no bundle asked');
  }
});
test("Setup's Website logins card lists each login with its state and last use, and opens its page", () => {
  const run = sitesTab([LOGIN_OK, LOGIN_REFUSED]);
  const t = unescape(run.text());
  assert.ok(t.includes('Website logins') && t.includes('They never see the passwords'), t);
  assert.ok(t.includes('power.example.com') && t.includes('Logged in') && t.includes('yuki@example.com · used'), t);
  assert.ok(t.includes('library.example.org') && t.includes('Needs a new password') && t.includes('yukih · since'), t);
  assert.ok(t.includes('Add a website login'), t);
  press(run, '[data-site-page]', (b) => b.dataset.sitePage === LOGIN_REFUSED.id);
  assert.equal(run.location.hash, '#setup-site-' + LOGIN_REFUSED.id);
  press(run, '[data-go]', (b) => b.dataset.go === 'setup');
  press(run, '[data-setup-open]', (b) => b.dataset.setupOpen === 'site');
  assert.equal(run.location.hash, '#setup-site');
});
test("a login's page asks for its use log once, shows it newest first, and never as markup", () => {
  const run = sitesTab([LOGIN_OK], '#setup-site-' + LOGIN_OK.id);
  let t = unescape(run.text());
  assert.ok(t.includes('power.example.com') && t.includes('As <b>yuki@example.com</b>, on https://power.example.com'), t);
  run.text();
  const asks = payloads(run.sent).filter((p) => p.kind === 'site.uses');
  assert.equal(asks.length, 1, JSON.stringify(asks));
  assert.equal(asks[0].login, LOGIN_OK.id);
  run.arrive({ v: 1, kind: 'site.result', request: asks[0].request, ok: true, login: LOGIN_OK.id, uses: [
    { at: 1790000000, agent: 'j1', row: null, from: 'Yuki', outcome: 'Logged in to power.example.com.' },
    { at: 1790000300, agent: 'j1', row: null, from: '<img src=x onerror=alert(1)>', outcome: 'Refused: someone else asked.' },
  ] });
  t = run.text();
  assert.ok(!t.includes('<img src=x'), t);
  const items = run.el('list').innerHTML.split('<li').slice(1);
  assert.equal(items.length, 2, t);
  assert.ok(items[0].includes('Refused: someone else asked.') && items[0].startsWith(' class="no"'), items[0]);
  run.text();
  assert.equal(payloads(run.sent).filter((p) => p.kind === 'site.uses').length, 1, 'asked once');
});
test("a login that couldn't log in for another reason says so, and offers no Log in again", () => {
  const run = sitesTab([LOGIN_PUZZLE], '#setup-site-' + LOGIN_PUZZLE.id);
  const t = unescape(run.text());
  assert.ok(t.includes('Can’t log in') && t.includes('the site showed a picture puzzle'), t);
  assert.ok(t.includes('Try again when you next ask them'), t);
  assert.ok(!t.includes('Log in again') && !t.includes('Try again now'), t);
  assert.equal(run.el('list').querySelectorAll('[data-site-again]').length, 0, t);
});
test("a login refused for its password offers Change, and says the password waits for it", () => {
  const run = sitesTab([LOGIN_REFUSED], '#setup-site-' + LOGIN_REFUSED.id);
  const t = unescape(run.text());
  assert.ok(t.includes('the site refused the password') && t.includes('Change the username or password'), t);
  assert.ok(t.includes('don’t type it again until you change it') || t.includes("don't type it again until you change it"), t);
  assert.equal(run.el('list').querySelectorAll('[data-site-again]').length, 0, t);
  press(run, '[data-go]', (b) => b.dataset.go === 'setup-site-' + LOGIN_REFUSED.id + '-password');
  assert.equal(run.location.hash, '#setup-site-' + LOGIN_REFUSED.id + '-password');
});
test('a Change of a login is sealed with its id and its username, and the old one is said to stay when refused', () => {
  const login = { ...LOGIN_REFUSED, id: '0123456789abcdef' };
  const run = sitesTab([login], '#setup-site-0123456789abcdef-password');
  let t = unescape(run.text());
  assert.ok(t.includes('Change your login for library.example.org'), t);
  const user = run.el('list').querySelectorAll('[data-setupchangeuser]')[0];
  assert.ok(user && user.value === 'yukih', 'the username, prefilled: ' + run.el('list').innerHTML);
  user.value = 'yuki@example.com';
  user.oninput();
  const asked = requests(run)[0];
  assert.equal(asked.flow, 'site');
  const { update, secret } = bundleUpdate(asked.nonce, 'site');
  run.arrive(update);
  typeKey(run, 'a-new-password');
  submitKey(run);
  assert.deepEqual(opened(submits(run)[0], secret), HEX.site_password_plaintext);
  run.arrive({ v: 1, kind: 'handoff.result', handoff: update.handoff, opened: true,
    provider: { ok: false, reason: "a login's address mustn't have a username or a password in it" } });
  t = unescape(run.text());
  assert.ok(t.includes("The change wasn't kept") && t.includes('The login is as it was'), t);
});
test("a refused login names the agent that found it, and reads as needing a new password", () => {
  const run = sitesTab([{ ...LOGIN_REFUSED, found_by: 'j1', why: 'Incorrect password' }], '#setup-site-' + LOGIN_REFUSED.id);
  const t = unescape(run.text());
  assert.ok(t.includes('Needs a new password') && !t.includes('Can’t log in'), t);
  assert.ok(t.includes(' found: Incorrect password'), t);
  const other = sitesTab([{ ...LOGIN_PUZZLE, found_by: 'j1' }], '#setup-site-' + LOGIN_PUZZLE.id);
  assert.ok(unescape(other.text()).includes('Can’t log in'), other.text());
  const old = sitesTab([{ ...LOGIN_OK, state: 'needs-code', at: 0 }], '#setup');
  assert.ok(!unescape(old.text()).includes('Needs your code'), old.text());
});
test("a login's failure notice is taken quietly", () => {
  const run = sitesTab([LOGIN_REFUSED], '#setup-site-' + LOGIN_REFUSED.id);
  const before = run.text();
  run.arrive({ v: 1, kind: 'site.failed', login: LOGIN_REFUSED.id, site: 'library.example.org', failure: 'refused',
    why: 'Incorrect password', nonce: 'notice-1' });
  assert.equal(run.text(), before);
});
test("Remove sends once, and the login's page says it is gone", () => {
  const run = sitesTab([LOGIN_OK], '#setup-site-' + LOGIN_OK.id);
  let t = press(run, '[data-site-remove]');
  assert.equal(run.el('list').querySelectorAll('[data-site-remove]').length, 0, 'a second Remove is offered: ' + t);
  const sent = payloads(run.sent).filter((p) => p.kind === 'connection.disconnect');
  assert.equal(sent.length, 1, JSON.stringify(sent));
  assert.deepEqual([sent[0].connection, sent[0].account], ['site', LOGIN_OK.id]);
  run.arrive({ v: 1, kind: 'connection.result', request: sent[0].request, ok: true, said: '' });
  run.arrive({ ...withConnections([]), v: 1, kind: 'agentconfig.facts' });
  t = unescape(run.text());
  assert.ok(t.includes('Removed'), t);
});
test("Setup's Bluesky row offers Set up when it isn't connected, and shows a hostile handle as text", () => {
  let t = setupTab([]).text();
  assert.ok(t.includes('data-setup-open="bluesky"') && !t.includes('data-disconnect='), t);
  t = setupTab([{ kind: 'bluesky', account: '<img src=x onerror=alert(1)>', dms: false }]).text();
  assert.ok(!t.includes('<img src=x') && t.includes('&lt;img src=x'), t);
});
test("a card built with no identity says Setup isn't available yet, and asks for nothing", () => {
  const run = loadCard([facts([], yukisSeat), EX.facts], { ...asYuki, hash: '#setup-openrouter', crypto: true });
  const t = unescape(run.text());
  assert.ok(t.includes("Setup isn't available yet") && !t.includes("didn't come from your agent"), t);
  assert.ok(!run.el('list').querySelectorAll('[data-setupstep]').length, 'no way on');
  assert.equal(requests(run).length, 0);
});
