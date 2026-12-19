// The tasks app's tests for app/parts/48-connections.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { AEX, unescape, loadCard, payloads } from './harness.mjs';
import { row, facts, asYuki, tabs } from './harness.mjs';
import { type, yukisSeat, press, answer } from './harness.mjs';
import { BUILT_PAGE, bundleUpdate, opened, setupCard } from './harness.mjs';
import { requests, submitKey, GMAIL_PW, toGmailPaste } from './harness.mjs';
import { typeGmail, withConnections, setupTab, bs } from './harness.mjs';
import { TWO_GMAILS, ic, MIXED, approveCard } from './harness.mjs';
import { shows } from './harness.mjs';
// **Gmail & Calendar's row** (#984): linked, by its address, with one
// Disconnect, as Bluesky's; Set up when it isn't.
test("Setup's Gmail & Calendar row says it is linked, and sends one Disconnect", () => {
  const run = setupTab([{ kind: 'gmail', account: 'yuki@gmail.com' }]);
  let t = unescape(run.text());
  assert.ok(t.includes('>yuki@gmail.com<'), t);
  assert.ok(!/data-setup-open="gmail">Set up</.test(t), 'no Set up while linked: ' + t);
  t = press(run, '[data-disconnect]');
  assert.ok(!t.includes('data-disconnect="gmail"'), 'a second Disconnect is offered: ' + t);
  const sent = payloads(run.sent).filter((p) => p.kind === 'connection.disconnect');
  assert.equal(sent.length, 1, JSON.stringify(sent));
  assert.equal(sent[0].connection, 'gmail');
  run.arrive({ v: 1, kind: 'connection.result', request: sent[0].request, ok: true,
    said: 'Disconnected. Also revoke the app password in your Google account: Security → App passwords.' });
  t = unescape(run.text());
  assert.ok(t.includes('Disconnected. Also revoke the app password in your Google account'), t);
});
test("a Disconnect the harness could not do is said, and offered again", () => {
  const run = setupTab([{ kind: 'gmail', account: 'yuki@gmail.com' }]);
  press(run, '[data-disconnect]');
  const sent = payloads(run.sent).filter((p) => p.kind === 'connection.disconnect');
  assert.equal(sent.length, 1);
  run.arrive({ v: 1, kind: 'connection.result', request: sent[0].request, ok: false,
    said: "Couldn't disconnect Gmail & Calendar. Try again in a moment." });
  const t = unescape(run.text());
  assert.ok(t.includes("Couldn't disconnect Gmail & Calendar. Try again in a moment."), t);
  assert.ok(t.includes('data-disconnect="gmail"'), 'Disconnect again: ' + t);
});
// **Linked again from another chat** (#989 minors, #985): the Disconnect's
// words stay while the facts on the card are the ones from before it; facts
// newer than its answer -- that drop it, or list it again -- end them.
test("a Connection linked again from another chat drops the old Disconnect words", () => {
  const run = setupTab([{ kind: 'gmail', account: 'yuki@gmail.com' }]);
  press(run, '[data-disconnect]');
  const sent = payloads(run.sent).filter((p) => p.kind === 'connection.disconnect');
  run.arrive({ v: 1, kind: 'connection.result', request: sent[0].request, ok: true,
    said: 'Disconnected. Also revoke the app password in your Google account: Security → App passwords.' });
  let t = unescape(run.text());
  assert.ok(t.includes('Disconnected. Also revoke'), 'the facts from before still say linked: ' + t);
  run.arrive(withConnections([]));
  t = unescape(run.text());
  assert.ok(!t.includes('Disconnected. Also revoke') && /data-setup-open="gmail">Set up</.test(t), t);
  run.arrive(withConnections([{ kind: 'gmail', account: 'yuki@gmail.com' }]));
  t = unescape(run.text());
  assert.ok(t.includes('>yuki@gmail.com<') && !t.includes('Disconnected. Also revoke'), t);
  assert.ok(t.includes('data-disconnect="gmail"'), t);
});
test('Mail & Calendar with nothing linked shows its head and a Set up row for each kind', () => {
  const t = unescape(setupTab([]).text());
  assert.ok(t.includes('Mail & Calendar') && t.includes('your mail and calendar, for your agents'), t);
  assert.ok(t.includes('Gmail & Google Calendar') && t.includes('iCloud Mail & Calendar'), t);
  assert.ok(/data-setup-open="gmail">Set up</.test(t) && /data-setup-open="icloud">Set up</.test(t), t);
  assert.ok(!t.includes('class="subhead"') && !t.includes('data-main='), t);
});
test('two Gmail accounts and an iCloud one: a heading each, one radio group, Main on iCloud', () => {
  const run = setupTab(MIXED);
  const t = unescape(run.text());
  assert.ok(t.includes('Agents read all of them. They send and add events with the ticked one unless they say which.'), t);
  assert.ok(t.indexOf('>Gmail</div>') < t.indexOf('yuki@gmail.com') && t.indexOf('>iCloud</div>') < t.indexOf('jexample@mac.com'), t);
  const radios = run.el('list').querySelectorAll('[data-main]');
  assert.deepEqual(radios.map((r) => r.dataset.account), ['yuki@gmail.com', 'yuki@work.example', 'jexample@mac.com']);
  assert.equal((t.match(/name="main-mail"/g) || []).length, 3, t);
  // Ticked: the radio's `checked`, a property Preact sets, as a browser
  // has it (since #1869 PR 1), not an attribute in the markup.
  assert.deepEqual(radios.map((r) => r.checked), [false, false, true]);
  assert.equal((t.match(/class="tag"[^>]*>Main</g) || []).length, 1, t);
  assert.ok(t.includes('Link another Google account') && t.includes('Link another iCloud account'), t);
});
test('only iCloud linked: its heading and account, no radio, and Set up for Gmail', () => {
  const t = unescape(setupTab([ic('jexample@mac.com', true)]).text());
  assert.ok(t.includes('>iCloud</div>') && t.includes('jexample@mac.com'), t);
  assert.ok(!t.includes('data-main='), t);
  assert.ok(/data-setup-open="gmail">Set up</.test(t), t);
  assert.ok(t.includes('Link another iCloud account'), t);
});
test('ticking an iCloud account sends connection.main with its kind, and a refusal is said once', () => {
  const run = setupTab(MIXED);
  press(run, '[data-main]', (b) => b.dataset.account === 'yuki@work.example');
  const sent = payloads(run.sent).filter((p) => p.kind === 'connection.main');
  assert.deepEqual([sent[0].connection, sent[0].account], ['gmail', 'yuki@work.example']);
  run.arrive({ v: 1, kind: 'connection.result', request: sent[0].request, ok: false, said: "That account isn't linked any more." });
  const t = unescape(run.text());
  assert.equal(t.split("That account isn't linked any more.").length - 1, 1, t);
  press(run, '[data-main]', (b) => b.dataset.account === 'jexample@mac.com');
  assert.equal(payloads(run.sent).filter((p) => p.kind === 'connection.main').length, 1, 'iCloud is main already');
});
test('Disconnect on an iCloud account names its kind and leaves the others', () => {
  const run = setupTab(MIXED);
  const t = unescape(press(run, '[data-disconnect]', (b) => b.dataset.account === 'jexample@mac.com'));
  const sent = payloads(run.sent).filter((p) => p.kind === 'connection.disconnect');
  assert.deepEqual([sent[0].connection, sent[0].account], ['icloud', 'jexample@mac.com']);
  assert.ok(/data-disconnect="gmail" data-account="yuki@gmail.com"/.test(t), t);
});
// **The main radio follows the Disconnect** (#985 review A-M7): off while
// its account is being disconnected, and on again once a refused one has
// left the account linked.
test('a main radio is off while its account disconnects, and on again after a refusal', () => {
  const run = setupTab(TWO_GMAILS);
  const radio = () => {
    const m = unescape(run.text()).match(/<input type="radio"[^>]*data-account="yuki@work\.example"[^>]*>/);
    return m ? m[0] : '';
  };
  assert.ok(!/ disabled/.test(radio()), 'before: ' + radio());
  press(run, '[data-disconnect]', (b) => b.dataset.account === 'yuki@work.example');
  assert.ok(/ disabled/.test(radio()), 'while it disconnects: ' + radio());
  const sent = payloads(run.sent).filter((p) => p.kind === 'connection.disconnect');
  assert.equal(sent.length, 1);
  run.arrive({ v: 1, kind: 'connection.result', request: sent[0].request, ok: false,
    said: "Couldn't disconnect Gmail & Calendar. Try again in a moment." });
  assert.ok(!/ disabled/.test(radio()), 'refused, still linked: ' + radio());
});
// **Main is still tagged after a refused Disconnect** (#985 minors' review
// M6): it is still linked and still main.
test('a main account whose Disconnect was refused is still tagged Main', () => {
  const run = setupTab(TWO_GMAILS);
  const main = TWO_GMAILS.find((c) => c.main).account;
  const row = () => {
    const t = unescape(run.text());
    const at = t.indexOf('data-account="' + main + '"');
    return t.slice(at, t.indexOf('</div>', at));
  };
  assert.ok(row().includes('<span class="tag">Main</span>'), 'before: ' + row());
  press(run, '[data-disconnect]', (b) => b.dataset.account === main);
  const sent = payloads(run.sent).filter((p) => p.kind === 'connection.disconnect');
  run.arrive({ v: 1, kind: 'connection.result', request: sent[0].request, ok: false,
    said: "Couldn't disconnect Gmail & Calendar. Try again in a moment." });
  assert.ok(row().includes('<span class="tag">Main</span>'), 'refused: ' + row());
});
test('Bluesky lists its accounts by handle, with its own line and Connect another', () => {
  const t = unescape(setupTab([bs('@yuki.bsky.social', 'did:plc:yuki1', true),
    bs('@yuki-studio.bsky.social', 'did:plc:yuki2', false, false)]).text());
  assert.ok(t.includes('Agents post from the ticked one unless they say which.'), t);
  assert.ok(t.includes('@yuki-studio.bsky.social · direct messages not allowed'), t);
  assert.ok(t.includes('Connect another Bluesky account'), t);
  assert.ok(/data-main="bluesky" data-account="did:plc:yuki2"/.test(t), t);
});
test('facts from before #985, with no id or main, still draw one account', () => {
  const run = setupTab([{ kind: 'gmail', account: 'yuki@gmail.com' }]);
  const t = press(run, '[data-disconnect]');
  const sent = payloads(run.sent).filter((p) => p.kind === 'connection.disconnect');
  assert.equal(sent[0].account, 'yuki@gmail.com', t);
});
test('the Gmail paste step says what is linked already', () => {
  const run = loadCard([facts([], yukisSeat), withConnections(TWO_GMAILS)],
    { ...asYuki, hash: '#setup-gmail', page: BUILT_PAGE, crypto: true });
  const t = unescape(toGmailPaste(run));
  assert.ok(t.includes('Linked already: yuki@gmail.com, yuki@work.example.'), t);
  assert.ok(t.includes('The same address again gets this new password.'), t);
});
test('a Gmail flow that linked an account ends naming it', () => {
  const run = setupCard('#setup-gmail');
  toGmailPaste(run);
  const asked = requests(run)[0];
  const { update } = bundleUpdate(asked.nonce, 'gmail');
  run.arrive(update);
  typeGmail(run, 'yuki@work.example', GMAIL_PW);
  submitKey(run);
  run.arrive({ v: 1, kind: 'handoff.result', handoff: update.handoff, opened: true,
    provider: { ok: true, account: 'yuki@work.example' } });
  const t = unescape(run.text());
  assert.ok(t.includes('yuki@work.example is linked'), t);
});
test('the Setup tab is drawn as a cog', () => {
  const run = setupTab([]);
  run.text();
  const bar = run.el('tabs').innerHTML;
  const setup = bar.slice(bar.indexOf('data-tab="setup"'), bar.indexOf('data-tab="ideas"'));
  assert.ok(setup.includes('M 10.46 4.76 L 10.58 1.90') && setup.includes('r="3"'), setup);
});
// **Screen A names the account** (#985): "Posts as", and "Not your main" when
// it isn't.
test('screen A names the account it acts as, and says when it is not main', () => {
  let t = unescape(approveCard([AEX['row-images']], '#approve-t7').text());
  assert.ok(t.includes('Posts as') && t.includes('@yuki.bsky.social'), t);
  assert.ok(!t.includes('Not your main'), t);
  assert.ok(t.indexOf('Posts as') < t.indexOf('class="asked"'), 'at the top');
  const asked = { ...AEX['row-images'].approval.asked,
    account: { as: 'Posts as', value: '@yuki-studio.bsky.social', main: false } };
  const row = { ...AEX['row-images'], approval: { ...AEX['row-images'].approval, asked } };
  t = unescape(approveCard([row], '#approve-t7').text());
  assert.ok(t.includes('@yuki-studio.bsky.social') && t.includes('Not your main'), t);
  const evil = { ...asked, account: { as: '<b>x</b>', value: '<img src=x>', main: false } };
  t = approveCard([{ ...row, approval: { ...row.approval, asked: evil } }], '#approve-t7').text();
  assert.ok(!t.includes('<img src=x') && !t.includes('<b>x</b>'), t);
});
test("Setup's Gmail & Calendar row offers Set up when it isn't linked", () => {
  const t = setupTab([{ kind: 'bluesky', account: '@yuki.bsky.social', dms: false }]).text();
  assert.ok(t.includes('data-setup-open="gmail"') && !t.includes('data-disconnect="gmail"'), t);
  assert.ok(t.includes('your mail and calendar, for your agents'), t);
});

// **No calendar switch** (#2026): a person's own agents write their calendar
// without asking, so Mail & Calendar offers nothing to turn it on or off, and
// a `calendar_always` from an older harness changes nothing.
test('Mail & Calendar has no calendar switch, whatever the facts say', () => {
  const run = setupTab([{ ...MIXED[0], calendar_always: true }, MIXED[1], MIXED[2]]);
  const t = unescape(run.text());
  assert.ok(t.includes('Mail & Calendar') && t.includes('yuki@gmail.com'), t);
  assert.equal(run.el('list').querySelectorAll('[data-cal-always]').length, 0, t);
  assert.ok(!t.includes('Always allow calendar changes') && !t.includes('without asking'), t);
});
