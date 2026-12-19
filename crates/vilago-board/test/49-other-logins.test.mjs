// The tasks app's tests for app/parts/49-other-logins.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { here, html, EX, clone } from './harness.mjs';
import { HEX, unescape, loadCard, payloads } from './harness.mjs';
import { row, facts, asYuki, yukisSeat } from './harness.mjs';
import { press, answer, BUILT_PAGE, bundleUpdate } from './harness.mjs';
import { opened, setupCard, requests, submits } from './harness.mjs';
import { typeKey, submitKey, GMAIL_PW, GMAIL_IMAP } from './harness.mjs';
import { toGmailPaste, onStep, typeGmail, BLUESKY_PW } from './harness.mjs';
import { typeHandle, handleNext, toBlueskyPaste, withConnections } from './harness.mjs';
import { setupTab, gm, TWO_GMAILS, MIXED } from './harness.mjs';
import { ICLOUD_PW, toIcloudPaste, claudeStarts, CLAUDE_CODE } from './harness.mjs';
import { toClaudeLink, codexStarts, CODEX_URL, field } from './harness.mjs';
import { shows, typed } from './harness.mjs';
test('Gmail & Calendar walks About, App password and Paste, and seals the address and the password', () => {
  const run = setupCard('#setup-gmail');
  let t = unescape(run.text());
  assert.ok(t.includes('Set up Gmail & Gcal for your agents') && t.includes('Your password'), t);
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'limit');
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make');
  press(run, '[data-setup-keys]');
  assert.deepEqual(run.opened, ['https://myaccount.google.com/apppasswords']);
  t = unescape(press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste'));
  assert.ok(t.includes('Paste your app password'), t);
  const asked = requests(run)[0];
  assert.equal(asked.flow, 'gmail');
  const { update, secret } = bundleUpdate(asked.nonce, 'gmail');
  run.arrive(update);
  const { k } = typeGmail(run, ' yuki@gmail.com ', GMAIL_PW);
  t = submitKey(run);
  assert.equal(k.value, '', 'the password field is emptied once sealed');
  assert.ok(t.includes('Saving it'), t);
  assert.equal(onStep(run), 'Save', 'the bar counts Mail size');
  assert.deepEqual(opened(submits(run)[0], secret), HEX.gmail_plaintext);
  run.arrive({ v: 1, kind: 'handoff.result', handoff: update.handoff, opened: true, provider: { ok: true } });
  t = unescape(run.text());
  assert.ok(t.includes('Gmail & Gcal is set up') && t.includes('Ask one of your agents about your mail or your calendar.'), t);
});
test("Gmail & Calendar offers the IMAP folder limit before the app password: Open opens Gmail's settings, Skip goes on", () => {
  // **Mail size** (#1274; Yuki, 2026-10-26): optional, and nothing is sent or
  // checked; the setting is the Google account's own.
  const run = setupCard('#setup-gmail');
  let t = unescape(run.text());
  assert.ok(t.includes('First, an optional step to keep your mail sync small.'), t);
  t = unescape(press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'limit'));
  for (const s of ['Optional: keep your mail sync small', 'Folder size limits', 'no more than <b>1,000</b> messages',
    'Forwarding and POP/IMAP', "Older mail stays in Gmail, but they can't find it.", 'your whole Google account',
    'Only on a computer, not in the Gmail app', 'more than one Google account', 'You can skip this', '‹ About']) {
    assert.ok(t.includes(s), s + ': ' + t);
  }
  assert.equal(onStep(run), 'Mail size');
  assert.equal(requests(run).length, 0, 'no bundle is asked for on this step');
  t = unescape(press(run, '[data-setup-imap]'));
  assert.deepEqual(run.opened, [GMAIL_IMAP]);
  assert.ok(t.includes("Gmail's settings are open") && t.includes('Next: the app password'), t);
  assert.equal(onStep(run), 'Mail size', 'still this step once it is open');
  press(run, '[data-setup-imap-only]');
  assert.deepEqual(run.opened, [GMAIL_IMAP, GMAIL_IMAP], 'opened again from the same step');
  t = unescape(press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make'));
  assert.ok(t.includes('Make an app password on Google') && t.includes('‹ Mail size'), t);
  assert.equal(onStep(run), 'App password');
  // Skip, in a flow of its own: straight to the app password, nothing opened.
  const skip = setupCard('#setup-gmail');
  skip.text();
  t = unescape(press(skip, '[data-setupstep]', (b) => b.dataset.setupstep === 'limit'));
  assert.ok(t.includes('Skip: make the app password'), t);
  t = unescape(press(skip, '[data-setupstep]', (b) => b.dataset.setupstep === 'make'));
  assert.ok(t.includes('Make an app password on Google'), t);
  assert.deepEqual(skip.opened, []);
});
test("iCloud's flow has no Mail size step: Start goes to the app-specific password", () => {
  const run = setupCard('#setup-icloud');
  const t = unescape(run.text());
  assert.ok(!t.includes('Mail size') && !t.includes('mail sync small'), t);
  assert.ok(t.includes('data-setupstep="make"'), t);
});
test('Gmail & Calendar waits for an address and all 16 letters', () => {
  const run = setupCard('#setup-gmail');
  toGmailPaste(run);
  run.arrive(bundleUpdate(requests(run)[0].nonce, 'gmail').update);
  const button = () => run.el('list').querySelectorAll('[data-setup-submit]')[0];
  for (const [account, password] of [['yuki', GMAIL_PW], ['yuki@gmail.com', 'abcd efgh ijkl'], ['', '']]) {
    typeGmail(run, account, password);
    assert.equal(button().disabled, true, account + '/' + password);
    submitKey(run);
  }
  assert.equal(submits(run).length, 0);
  typeGmail(run, 'yuki@gmail.com', GMAIL_PW);
  assert.equal(button().disabled, false, 'a whole address and password');
});
test("a Gmail & Calendar refused says what it wanted, and Start again keeps it a Gmail flow", () => {
  const run = setupCard('#setup-gmail');
  toGmailPaste(run);
  const { update } = bundleUpdate(requests(run)[0].nonce, 'gmail');
  run.arrive(update);
  typeGmail(run, 'yuki@gmail.com', GMAIL_PW);
  submitKey(run);
  run.arrive({ v: 1, kind: 'handoff.result', handoff: update.handoff, opened: true, provider: { ok: false, reason: 'no' } });
  const t = unescape(run.text());
  assert.ok(t.includes("That wasn't set up") && t.includes('16-letter app password'), t);
  press(run, '[data-setup-again]');
  run.text();
  assert.equal(requests(run).length, 2, 'Start again asks for a new bundle');
  assert.equal(requests(run)[1].flow, 'gmail');
});
test('a redraw keeps both Gmail fields, and no password reaches localStorage', () => {
  const storage = new Map();
  const run = setupCard('#setup-gmail', { storage });
  toGmailPaste(run);
  typeGmail(run, 'yuki@gmail.com', GMAIL_PW);
  // The bundle arrives while it is typed, and the page redraws.
  run.arrive(bundleUpdate(requests(run)[0].nonce, 'gmail').update);
  run.sandbox.document.activeElement = run.el('list').querySelectorAll('[data-setupkey]')[0];
  const t = run.text();
  const [a] = run.el('list').querySelectorAll('[data-setupacct]');
  const [k] = run.el('list').querySelectorAll('[data-setupkey]');
  assert.equal(a.value, 'yuki@gmail.com', t);
  assert.equal(k.value, GMAIL_PW);
  submitKey(run);
  for (const [key, v] of storage) assert.ok(!v.includes('abcd') && !v.includes('efgh'), key + ': ' + v);
});
test('Bluesky walks About, Handle, Password and Paste, and seals the handle and the password', () => {
  const run = setupCard('#setup-bluesky');
  let t = unescape(run.text());
  assert.ok(t.includes('Connect Bluesky for your agents') && t.includes('Your password'), t);
  t = unescape(press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'handle'));
  assert.ok(t.includes('Your Bluesky handle'), t);
  typeHandle(run, ' @Yuki.BSKY.social ');
  t = unescape(press(run, '[data-setup-handle-next]'));
  assert.ok(t.includes('Make an app password on Bluesky') && t.includes('Allow access to your direct messages'), t);
  press(run, '[data-setup-keys]');
  assert.deepEqual(run.opened, ['https://bsky.app/settings/app-passwords']);
  t = unescape(run.text());
  assert.ok(t.includes('Waiting for you'), t);
  t = unescape(press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste'));
  assert.ok(t.includes('Paste your app password') && t.includes('@yuki.bsky.social'), t);
  const asked = requests(run)[0];
  assert.equal(asked.flow, 'bluesky');
  const { update, secret } = bundleUpdate(asked.nonce, 'bluesky');
  run.arrive(update);
  const k = typeKey(run, BLUESKY_PW);
  t = submitKey(run);
  assert.equal(k.value, '', 'the password field is emptied once sealed');
  assert.ok(t.includes('Logging in to Bluesky'), t);
  assert.deepEqual(opened(submits(run)[0], secret), HEX.bluesky_plaintext);
  run.arrive({ v: 1, kind: 'handoff.result', handoff: update.handoff, opened: true,
    provider: { ok: true, note: 'Connected as @yuki.bsky.social — direct messages: allowed' } });
  t = unescape(run.text());
  assert.ok(t.includes('Bluesky is connected') && t.includes('Connected as @yuki.bsky.social — direct messages: allowed'), t);
});
test('Bluesky waits for a handle, then for a password of its shape', () => {
  const run = setupCard('#setup-bluesky');
  run.text();
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'handle');
  for (const h of ['yuki', '', 'yuki bsky.social']) {
    typeHandle(run, h);
    assert.equal(handleNext(run).disabled, true, h);
  }
  typeHandle(run, 'yuki.bsky.social');
  assert.equal(handleNext(run).disabled, false);
  press(run, '[data-setup-handle-next]');
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste');
  run.arrive(bundleUpdate(requests(run)[0].nonce, 'bluesky').update);
  const button = () => run.el('list').querySelectorAll('[data-setup-submit]')[0];
  for (const pw of ['abcd-efgh', 'abcd efgh ijkl mn12x', '']) {
    typeKey(run, pw);
    assert.equal(button().disabled, true, pw);
    submitKey(run);
  }
  assert.equal(submits(run).length, 0);
  typeKey(run, BLUESKY_PW);
  assert.equal(button().disabled, false);
});
test("Bluesky's I already have one goes straight to Paste", () => {
  const run = setupCard('#setup-bluesky');
  run.text();
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'handle');
  typeHandle(run, 'yuki.bsky.social');
  press(run, '[data-setup-handle-next]');
  const t = unescape(press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste'));
  assert.ok(t.includes('Paste your app password'), t);
});
test("a Bluesky login refused shows Bluesky's reason, and Start again keeps the handle", () => {
  const run = setupCard('#setup-bluesky');
  toBlueskyPaste(run);
  const { update } = bundleUpdate(requests(run)[0].nonce, 'bluesky');
  run.arrive(update);
  typeKey(run, BLUESKY_PW);
  submitKey(run);
  run.arrive({ v: 1, kind: 'handoff.result', handoff: update.handoff, opened: true,
    provider: { ok: false, reason: "Bluesky doesn't know that handle." } });
  let t = unescape(run.text());
  // Not "didn't accept that": the reason may be that Bluesky didn't answer (#892 review).
  assert.ok(t.includes("Bluesky isn't connected") && t.includes("Bluesky doesn't know that handle."), t);
  t = unescape(press(run, '[data-setup-again]'));
  assert.ok(t.includes('Paste your app password') && t.includes('@yuki.bsky.social'), t);
});
test('iCloud Mail & Calendar walks About, App password and Paste, and seals the address and the dashed password', () => {
  const run = setupCard('#setup-icloud');
  let t = unescape(run.text());
  assert.ok(t.includes('Set up iCloud Mail & Calendar for your agents') && t.includes('two-factor authentication'), t);
  assert.ok(t.includes('Only @icloud.com, @me.com and @mac.com addresses.'), t);
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make');
  t = unescape(run.text());
  assert.ok(t.includes('Sign-In and Security, then App-Specific Passwords'), t);
  press(run, '[data-setup-keys]');
  assert.deepEqual(run.opened, ['https://account.apple.com/account/manage']);
  t = unescape(press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste'));
  assert.ok(t.includes('Paste your app-specific password') && t.includes('Checked with Apple before it\'s kept.'), t);
  const asked = requests(run)[0];
  assert.equal(asked.flow, 'icloud');
  const { update, secret } = bundleUpdate(asked.nonce, 'icloud');
  run.arrive(update);
  const { k } = typeGmail(run, ' JExample@Mac.com ', ICLOUD_PW);
  t = submitKey(run);
  assert.equal(k.value, '', 'the password field is emptied once sealed');
  assert.ok(t.includes('Checking with Apple'), t);
  assert.deepEqual(opened(submits(run)[0], secret), HEX.icloud_plaintext);
  run.arrive({ v: 1, kind: 'handoff.result', handoff: update.handoff, opened: true, provider: { ok: true, account: 'jexample@mac.com' } });
  t = unescape(run.text());
  assert.ok(t.includes('jexample@mac.com is linked') && t.includes('Ask one of your agents about your mail.'), t);
});
test('iCloud waits for an address on Apple\'s domains and all 16 letters', () => {
  const run = setupCard('#setup-icloud');
  toIcloudPaste(run);
  run.arrive(bundleUpdate(requests(run)[0].nonce, 'icloud').update);
  const button = () => run.el('list').querySelectorAll('[data-setup-submit]')[0];
  typeGmail(run, 'yuki@gmail.com', ICLOUD_PW);
  assert.equal(button().disabled, true, 'not an Apple address');
  typeGmail(run, 'yuki@icloud.com', 'abcd efgh ijkl mn0p');
  assert.equal(button().disabled, true);
  submitKey(run);
  assert.equal(submits(run).length, 0);
  typeGmail(run, 'yuki@icloud.com', ICLOUD_PW);
  assert.equal(button().disabled, false);
});
test("an iCloud refusal says the harness's reason, and Start again keeps it an iCloud flow", () => {
  const run = setupCard('#setup-icloud');
  toIcloudPaste(run);
  const { update } = bundleUpdate(requests(run)[0].nonce, 'icloud');
  run.arrive(update);
  typeGmail(run, 'jexample@mac.com', ICLOUD_PW);
  submitKey(run);
  run.arrive({ v: 1, kind: 'handoff.result', handoff: update.handoff, opened: true,
    provider: { ok: false, reason: "Apple didn't accept that address and app password." } });
  const t = unescape(run.text());
  assert.ok(t.includes("That wasn't linked") && t.includes("Apple didn't accept that address and app password."), t);
  press(run, '[data-setup-again]');
  run.text();
  assert.equal(requests(run)[1].flow, 'icloud');
});
test('the iCloud paste step says what is linked already', () => {
  const run = loadCard([facts([], yukisSeat), withConnections(MIXED)],
    { ...asYuki, hash: '#setup-icloud', page: BUILT_PAGE, crypto: true });
  const t = unescape(toIcloudPaste(run));
  assert.ok(t.includes('Linked already: jexample@mac.com.'), t);
});
test('Setup lists two Gmail accounts, a radio each, the main one ticked and tagged, and what main means', () => {
  const run = setupTab(TWO_GMAILS);
  const t = unescape(run.text());
  assert.ok(t.includes('yuki@gmail.com') && t.includes('yuki@work.example'), t);
  assert.ok(t.includes('Agents read all of them. They send and add events with the ticked one unless they say which.'), t);
  const radios = run.el('list').querySelectorAll('[data-main]');
  assert.deepEqual(radios.map((r) => r.dataset.account), ['yuki@gmail.com', 'yuki@work.example']);
  // Ticked: the radio's `checked`, a property Preact sets, as a browser has
  // it (since #1869 PR 1), not an attribute in the markup.
  assert.deepEqual(radios.map((r) => r.checked), [true, false]);
  assert.equal((t.match(/class="tag"[^>]*>Main</g) || []).length, 1, t);
  const add = run.el('list').querySelectorAll('[data-setup-open]').filter((b) => b.dataset.setupOpen === 'gmail');
  assert.equal(add.length, 1, t);
  assert.ok(t.includes('Link another Google account'), t);
});
test('one account has no radio and no line about main', () => {
  const t = unescape(setupTab([gm('yuki@gmail.com', true)]).text());
  assert.ok(!t.includes('data-main='), t);
  assert.ok(!t.includes('Agents read all of them'), t);
  assert.ok(t.includes('Link another Google account'), t);
});
test('Link another Google account opens the Gmail flow', () => {
  const run = setupTab(TWO_GMAILS);
  press(run, '[data-setup-open]', (b) => b.dataset.setupOpen === 'gmail');
  assert.equal(run.location.hash, '#setup-gmail');
});
test('Disconnect names the account it is on, and leaves the other', () => {
  const run = setupTab(TWO_GMAILS);
  let t = press(run, '[data-disconnect]', (b) => b.dataset.account === 'yuki@work.example');
  const sent = payloads(run.sent).filter((p) => p.kind === 'connection.disconnect');
  assert.equal(sent.length, 1, JSON.stringify(sent));
  assert.equal(sent[0].connection, 'gmail');
  assert.equal(sent[0].account, 'yuki@work.example');
  t = unescape(t);
  assert.ok(/data-disconnect="gmail" data-account="yuki@gmail.com"/.test(t), 'the other keeps its Disconnect: ' + t);
  assert.ok(!/data-disconnect="gmail" data-account="yuki@work.example"/.test(t), t);
});
test('a disconnect answered with nothing to say shows nothing, and the row goes with the next facts', () => {
  const run = setupTab(TWO_GMAILS);
  press(run, '[data-disconnect]', (b) => b.dataset.account === 'yuki@work.example');
  const sent = payloads(run.sent).filter((p) => p.kind === 'connection.disconnect');
  run.arrive({ v: 1, kind: 'connection.result', request: sent[0].request, ok: true, said: '' });
  let t = unescape(run.text());
  assert.ok(!t.includes('Disconnected.'), t);
  run.arrive(withConnections([gm('yuki@gmail.com', true)]));
  t = unescape(run.text());
  assert.ok(!t.includes('yuki@work.example') && !t.includes('Disconnecting'), t);
  // Linked again later: a row of its own, not the old disconnect's.
  run.arrive(withConnections(TWO_GMAILS));
  t = unescape(run.text());
  assert.ok(/data-disconnect="gmail" data-account="yuki@work.example"/.test(t), t);
});
test('ticking another account sends connection.main for it, and a refusal is said', () => {
  const run = setupTab(TWO_GMAILS);
  press(run, '[data-main]', (b) => b.dataset.account === 'yuki@work.example');
  const sent = payloads(run.sent).filter((p) => p.kind === 'connection.main');
  assert.equal(sent.length, 1, JSON.stringify(sent));
  assert.equal(sent[0].connection, 'gmail');
  assert.equal(sent[0].account, 'yuki@work.example');
  run.arrive({ v: 1, kind: 'connection.result', request: sent[0].request, ok: false,
    said: "That account isn't linked any more." });
  const t = unescape(run.text());
  assert.ok(t.includes("That account isn't linked any more."), t);
});
test('Claude: a fetch already under way in the background says it is still downloading (#809)', () => {
  const run = setupCard('#setup-claude~row-t9');
  press(run, '[data-claude-start]');
  const start = claudeStarts(run)[0];
  run.arrive({ v: 1, kind: 'claude.fetching', request: start.request, already: true });
  const t = run.text();
  assert.ok(t.includes('Claude Code is still downloading'), t);
  assert.ok(!t.includes('Fetching Claude Code'), t);
});
test('Claude: Start asks for a sign-in, shows its link, and seals the code to a claude bundle', () => {
  const run = setupCard('#setup-claude~row-t9');
  let t = unescape(run.text());
  assert.ok(t.includes('Add Claude for your agents') && t.includes('Signing in'), t);
  press(run, '[data-claude-start]');
  const start = claudeStarts(run)[0];
  assert.match(start.request, /^[0-9a-f]{16}$/);
  assert.equal(start.row, 't9');
  const { row: _, ...bare } = start;
  assert.deepEqual(Object.keys(bare).sort(), Object.keys(HEX.claude_start).sort(), 'the wire format\'s claude.start');
  assert.ok(run.text().includes('Starting the sign-in'));
  run.arrive({ v: 1, kind: 'claude.fetching', request: start.request });
  assert.ok(run.text().includes('Fetching Claude Code'));
  run.arrive({ v: 1, kind: 'claude.link', request: start.request, url: 'https://claude.ai/oauth/authorize?x=1' });
  t = run.text();
  assert.ok(t.includes('Sign in to Claude') && t.includes('Open the sign-in page'), t);
  press(run, '[data-claude-open]');
  assert.deepEqual(run.opened, ['https://claude.ai/oauth/authorize?x=1']);
  t = run.text();
  assert.ok(t.includes('Paste the code'), t);
  const asked = requests(run)[0];
  assert.equal(asked.flow, 'claude');
  const { update, secret } = bundleUpdate(asked.nonce, 'claude');
  run.arrive(update);
  typeKey(run, '  ' + CLAUDE_CODE + ' ');
  t = submitKey(run);
  assert.ok(t.includes('Signing in') && t.includes('Then confirming you'), t);
  const sealed = opened(submits(run)[0], secret);
  assert.deepEqual(sealed, { secret_type: 'claude-code', provider: 'claude', secret: CLAUDE_CODE });
  assert.deepEqual(Object.keys(sealed), Object.keys(HEX.claude_plaintext), "the wire format's plaintext, in its order");
});
test('a_link_to_another_host_is_not_opened', () => {
  for (const url of ['https://evil.example/claude.ai/', 'https://claude.ai.evil.example/x', 'http://claude.ai/x',
    'https://claude.com.evil.example/cai/oauth/authorize', 'http://claude.com/cai/oauth/authorize',
    'https://evilclaude.com/x', 'javascript:alert(1)']) {
    const run = setupCard('#setup-claude');
    toClaudeLink(run, url);
    const t = unescape(run.text());
    assert.ok(t.includes("That link isn't Claude's"), url + ': ' + t);
    assert.equal(run.el('list').querySelectorAll('[data-claude-open]').length, 0, url);
    assert.deepEqual(run.opened, [], url);
  }
  // Claude Code's own sign-in link is on claude.com (#826): the shape reauth.rs's
  // tests carry. Until v0.20 this one was refused, and so was every real link.
  for (const url of ['https://claude.com/cai/oauth/authorize?code=true&state=abc123',
    'https://platform.claude.com/oauth/x', 'https://claude.ai/oauth/authorize?x=1']) {
    const ok = setupCard('#setup-claude');
    toClaudeLink(ok, url);
    press(ok, '[data-claude-open]');
    assert.deepEqual(ok.opened, [url], url);
  }
});
test("Claude's endings: added names the provider, a refusal gives Claude's words, no_login says it timed out", () => {
  const facts2 = clone(EX.facts);
  // `works` in the facts (#819) leaves "As \"claude-yuki\"" a name, not an object.
  facts2.providers.push({ name: 'claude-yuki', kind: 'claude-code', whose: 'yours', model: 'sonnet', works: true });
  for (const [result, words] of [
    [{ opened: true, provider: { ok: true } }, 'As "claude-yuki", for all your agents.'],
    [{ opened: true, provider: { ok: false, reason: 'OAuth error: <b>bad</b>' } }, 'Claude said: OAuth error: &lt;b&gt;bad&lt;/b&gt;'],
    [{ opened: false, reason: 'no_login' }, 'The sign-in timed out'],
  ]) {
    const run = loadCard([facts([], yukisSeat), facts2], { ...asYuki, hash: '#setup-claude', page: BUILT_PAGE, crypto: true });
    toClaudeLink(run);
    press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste');
    const { update } = bundleUpdate(requests(run)[0].nonce, 'claude');
    run.arrive(update);
    typeKey(run, CLAUDE_CODE);
    submitKey(run);
    run.arrive({ v: 1, kind: 'handoff.result', handoff: update.handoff, ...result });
    const t = run.text();
    assert.ok(t.includes(words) || unescape(t).includes(words), JSON.stringify(result) + ': ' + t);
  }
});
test('Start again starts a new sign-in, and a failed start says why', () => {
  const run = setupCard('#setup-claude');
  run.text();
  press(run, '[data-claude-start]');
  const first = claudeStarts(run)[0];
  run.arrive({ v: 1, kind: 'claude.failed', request: first.request, reason: 'Claude Code could not be fetched' });
  const t = unescape(run.text());
  assert.ok(t.includes("The sign-in didn't start") && t.includes('Claude Code could not be fetched'), t);
  press(run, '[data-claude-again]');
  const starts = claudeStarts(run);
  assert.equal(starts.length, 2);
  assert.notEqual(starts[0].request, starts[1].request);
});
test("Setup's Claude row says Sign in again once the person has Claude", () => {
  const facts2 = clone(EX.facts);
  facts2.providers.push({ name: 'claude-yuki', kind: 'claude-code', whose: 'yours', model: 'sonnet' });
  const run = loadCard([facts([], yukisSeat), facts2], { ...asYuki, hash: '#setup', page: BUILT_PAGE, crypto: true });
  const t = run.text();
  assert.ok(t.includes('claude-yuki · your subscription') && t.includes('Sign in again'), t);
  const fresh = setupCard('#setup');
  assert.ok(fresh.text().includes('>Add</button>'));
});
// **Whether it works** (#819): the facts' `works` on the person's own Claude
// says "working" or "not signed in", and the latter makes Sign in again the
// primary button. Nothing known -- absent, null, or not a boolean -- draws
// the row as before.
test("Setup's Claude row says whether it works", () => {
  const row = (works) => {
    const f = clone(EX.facts);
    const p = { name: 'claude-yuki', kind: 'claude-code', whose: 'yours', model: 'sonnet' };
    if (works !== undefined) p.works = works;
    f.providers.push(p);
    const run = loadCard([facts([], yukisSeat), f], { ...asYuki, hash: '#setup', page: BUILT_PAGE, crypto: true });
    return run.text();
  };
  const working = row(true);
  assert.ok(working.includes('claude-yuki · your subscription · working'), working);
  assert.ok(!working.includes('small primary'), working);
  const refused = row(false);
  assert.ok(refused.includes('claude-yuki · your subscription · not signed in'), refused);
  assert.ok(refused.includes('<button class="small primary" data-setup-open="claude">Sign in again</button>'), refused);
  for (const unknown of [undefined, null, 'yes']) {
    const t = row(unknown);
    assert.ok(t.includes('claude-yuki · your subscription</span>'), String(unknown) + ': ' + t);
    assert.ok(!t.includes('· working') && !t.includes('· not signed in'), String(unknown) + ': ' + t);
    assert.ok(t.includes('<button class="small" data-setup-open="claude">Sign in again</button>'), t);
  }
  const css = html.match(/<style>([\s\S]*?)<\/style>/)[1];
  assert.ok(css.includes('.provrow button.small.primary'), 'the primary row button has a rule');
});
test('the Setup tab lists Codex after Claude, with Add', () => {
  const t = setupCard('#setup').text();
  const codex = t.indexOf('<span class="name">Codex</span>');
  assert.ok(codex > t.indexOf('<span class="name">Claude</span>'), t);
  assert.ok(t.includes('your ChatGPT subscription'), t);
  assert.ok(t.includes('<button class="small" data-setup-open="codex">Add</button>'), t);
});
test("Setup's Codex row says Sign in again once the person has Codex, and whether it works", () => {
  const row = (extra) => {
    const f = clone(EX.facts);
    f.providers.push(extra);
    return loadCard([facts([], yukisSeat), f], { ...asYuki, hash: '#setup', page: BUILT_PAGE, crypto: true }).text();
  };
  const theirs = (works) => {
    const p = { name: 'codex-yuki', kind: 'codex', whose: 'yours', model: 'gpt-top' };
    if (works !== undefined) p.works = works;
    return row(p);
  };
  assert.ok(theirs(true).includes('codex-yuki · your ChatGPT subscription · working'), theirs(true));
  const refused = theirs(false);
  assert.ok(refused.includes('codex-yuki · your ChatGPT subscription · not signed in'), refused);
  assert.ok(refused.includes('<button class="small primary" data-setup-open="codex">Sign in again</button>'), refused);
  assert.ok(theirs(undefined).includes('<button class="small" data-setup-open="codex">Sign in again</button>'));
  // The install's own codex is not the person's.
  const install = row({ name: 'cx', kind: 'codex', whose: 'install', model: null });
  assert.ok(install.includes('<button class="small" data-setup-open="codex">Add</button>'), install);
});
test("Codex: Start asks for a sign-in, shows its link and code, and opens only OpenAI's page", () => {
  const run = setupCard('#setup-codex~row-t9');
  let t = unescape(run.text());
  assert.ok(t.includes('Add Codex for your agents') && t.includes('Device code authorization'), t);
  press(run, '[data-codex-start]');
  const start = codexStarts(run)[0];
  assert.match(start.request, /^[0-9a-f]{16}$/);
  assert.equal(start.row, 't9');
  const { row: _, ...bare } = start;
  assert.deepEqual(Object.keys(bare).sort(), Object.keys(HEX.codex_start).sort(), "the wire format's codex.start");
  assert.ok(run.text().includes('Starting the sign-in'));
  run.arrive({ v: 1, kind: 'codex.fetching', request: start.request, already: false });
  assert.ok(run.text().includes('Fetching Codex'));
  run.arrive({ v: 1, kind: 'codex.link', request: start.request, url: CODEX_URL, code: 'ABCD-EFG23' });
  t = run.text();
  assert.ok(t.includes('Sign in to Codex') && t.includes('ABCD-EFG23') && t.includes('Open the sign-in page'), t);
  press(run, '[data-codex-open]');
  assert.deepEqual(run.opened, [CODEX_URL]);
  let copied = null;
  run.sandbox.navigator = { clipboard: { writeText: async (x) => { copied = x; } } };
  press(run, '[data-codex-copy]');
  assert.equal(copied, 'ABCD-EFG23');
});
test("a Codex link to another host is not opened, and its code is not shown", () => {
  for (const url of ['https://auth.openai.com.evil.example/codex/device', 'http://auth.openai.com/codex/device',
    'https://evil.example/auth.openai.com/', 'javascript:alert(1)']) {
    const run = setupCard('#setup-codex');
    run.text();
    press(run, '[data-codex-start]');
    run.arrive({ v: 1, kind: 'codex.link', request: codexStarts(run)[0].request, url, code: 'ABCD-EFG23' });
    const t = unescape(run.text());
    assert.ok(t.includes("That link isn't OpenAI's") && !t.includes('ABCD-EFG23'), url + ': ' + t);
    assert.ok(!t.includes('data-codex-open'), url + ': ' + t);
    assert.deepEqual(run.opened, [], url);
  }
});
test("Codex's endings: added, failed after the link, failed to start, and Start again", () => {
  const linked = () => {
    const run = setupCard('#setup-codex');
    run.text();
    press(run, '[data-codex-start]');
    const request = codexStarts(run)[0].request;
    run.arrive({ v: 1, kind: 'codex.link', request, url: CODEX_URL, code: 'ABCD-EFG23' });
    return [run, request];
  };
  const [added, a] = linked();
  added.arrive({ v: 1, kind: 'codex.result', request: a, ok: true,
    said: "Codex added, on gpt-top. Choose it for an agent in that agent's settings." });
  let t = unescape(added.text());
  assert.ok(t.includes('Codex is added') && t.includes('Codex added, on gpt-top.'), t);
  const [failed, f] = linked();
  failed.arrive({ v: 1, kind: 'codex.failed', request: f, reason: 'The code expired after 15 minutes. Start again.' });
  t = unescape(failed.text());
  assert.ok(t.includes("That didn't sign in") && t.includes('The code expired after 15 minutes.'), t);
  assert.ok(!t.includes('ABCD-EFG23'), 'a spent code is not shown: ' + t);
  press(failed, '[data-codex-again]');
  const starts = codexStarts(failed);
  assert.equal(starts.length, 2);
  assert.notEqual(starts[0].request, starts[1].request);
  const early = setupCard('#setup-codex');
  early.text();
  press(early, '[data-codex-start]');
  early.arrive({ v: 1, kind: 'codex.failed', request: codexStarts(early)[0].request,
    reason: 'Codex is not installed here, and there is no mise to fetch it with' });
  t = unescape(early.text());
  assert.ok(t.includes("The sign-in didn't start") && t.includes('Codex is not installed here'), t);
});
// **Start again on every step** (#986 review): after a restart the harness
// has forgotten the sign-in and never says how it ended, so the card must not
// be left on a dead code. A start while one waits joins it.
test('a Codex sign-in can be started again from any step, as after a restart', () => {
  const run = setupCard('#setup-codex');
  run.text();
  press(run, '[data-codex-start]');
  let t = run.text();
  assert.ok(t.includes('data-codex-again'), 'starting: ' + t);
  run.arrive({ v: 1, kind: 'codex.fetching', request: codexStarts(run)[0].request, already: true });
  t = run.text();
  assert.ok(t.includes('data-codex-again'), 'fetching: ' + t);
  run.arrive({ v: 1, kind: 'codex.link', request: codexStarts(run)[0].request, url: CODEX_URL, code: 'ABCD-EFG23' });
  t = run.text();
  assert.ok(t.includes('data-codex-again'), 'the link step: ' + t);
  press(run, '[data-codex-again]');
  const starts = codexStarts(run);
  assert.equal(starts.length, 2);
  assert.notEqual(starts[0].request, starts[1].request);
  assert.ok(run.text().includes('Starting the sign-in'));
});
test("the wire format's Codex updates draw the app's screens", () => {
  const run = setupCard('#setup-codex');
  run.text();
  press(run, '[data-codex-start]');
  const request = codexStarts(run)[0].request;
  run.arrive({ ...HEX.codex_fetching, request });
  assert.ok(run.text().includes('Fetching Codex'));
  run.arrive({ ...HEX.codex_link, request });
  assert.ok(run.text().includes(HEX.codex_link.code));
  run.arrive({ ...HEX.codex_result, request });
  assert.ok(unescape(run.text()).includes(HEX.codex_result.said));
  const failed = setupCard('#setup-codex');
  failed.text();
  press(failed, '[data-codex-start]');
  failed.arrive({ ...HEX.codex_failed, request: codexStarts(failed)[0].request });
  assert.ok(unescape(failed.text()).includes(HEX.codex_failed.reason));
});
test("Setup says a provider's hold or what to fix, on that provider's own row", () => {
  // **At a fixed noon** (#1041's re-gate): an hour on from the real clock
  // after 23:00 is tomorrow, which the card says, and this read as a fault.
  const NOON = new Date(2026, 9, 14, 12, 0).getTime();
  const at = (p) => {
    const f = clone(EX.facts);
    f.providers.push(...p);
    const run = loadCard([facts([], yukisSeat), f], { ...asYuki, hash: '#setup', page: BUILT_PAGE, crypto: true, now: NOON });
    return run.text();
  };
  const soon = Math.floor(NOON / 1000) + 3600;
  const hhmm = (s) => { const d = new Date(s * 1000); return d.getHours() + ':' + String(d.getMinutes()).padStart(2, '0'); };
  // The person's own Claude: its line says the hold in place of "working".
  let t = at([{ name: 'claude-yuki', kind: 'claude-code', whose: 'yours', model: 'sonnet', works: true,
    held: { why: 'limit', until: soon, service: 'Claude' }, refused: null }]);
  assert.ok(t.includes('claude-yuki · your subscription · at its usage limit until ' + hhmm(soon)), t);
  assert.ok(!t.includes('· working'), t);
  // The person's own Codex (#986) says its hold on its row, and gets no other.
  t = at([{ name: 'codex-yuki', kind: 'codex', whose: 'yours', model: 'gpt-top', works: true,
    held: { why: 'limit', until: soon, service: 'Codex' }, refused: null }]);
  assert.ok(t.includes('codex-yuki · your ChatGPT subscription · at its usage limit until ' + hhmm(soon)), t);
  assert.ok(!t.includes('codex-yuki · Codex'), t);
  // Two OpenRouter keys: each its own row, by name.
  t = at([
    { name: 'openrouter-yuki', kind: 'openai-compatible', whose: 'yours', model: 'm', works: true,
      held: null, refused: { why: 'credits', model: null, service: 'OpenRouter' } },
    { name: 'openrouter-two', kind: 'openai-compatible', whose: 'yours', model: 'm', works: true,
      held: { why: 'rate', until: soon, service: 'OpenRouter' }, refused: null },
    { name: 'ollama-yuki', kind: 'openai-compatible', whose: 'yours', model: 'qwen3-coder', works: true,
      held: null, refused: { why: 'model', model: 'qwen3-coder', service: 'Ollama Cloud' } },
  ]);
  assert.ok(t.includes('openrouter-yuki · OpenRouter'), t);
  assert.ok(t.includes('No credits left · add some at openrouter.ai'), t);
  assert.ok(t.includes('openrouter-two · OpenRouter'), t);
  assert.ok(t.includes('Rate limited · trying again at ' + hhmm(soon)), t);
  assert.ok(t.includes("Model qwen3-coder isn&#39;t available"), t);
  // Nothing to say: Setup as it was.
  t = at([{ name: 'openrouter-yuki', kind: 'openai-compatible', whose: 'yours', model: 'm', works: true, held: null, refused: null }]);
  assert.ok(!t.includes('openrouter-yuki'), t);
});
test("Setup shows the founder's subscription to someone else, with no Sign in, beside their own Add (#996)", () => {
  const at = (p) => {
    const f = clone(EX.facts);
    f.providers.push(...p);
    const run = loadCard([facts([], yukisSeat), f], { ...asYuki, hash: '#setup', page: BUILT_PAGE, crypto: true });
    return unescape(run.text());
  };
  const soon = Math.floor(Date.now() / 1000) + 7200;
  let t = at([{ name: 'claude-yuki', kind: 'claude-code', whose: 'founder', owner: 'Yuki', model: 'sonnet', works: true, held: null, refused: null }]);
  assert.ok(t.includes("Yuki's subscription · working"), t);
  assert.ok(t.includes('data-setup-open="claude">Add'), 'their own Add stays: ' + t);
  assert.ok(!t.includes('Sign in again'), t);
  t = at([{ name: 'claude-yuki', kind: 'claude-code', whose: 'founder', owner: 'Yuki', model: 'sonnet', works: true,
    held: { why: 'limit', until: soon, service: 'Claude' }, refused: null }]);
  assert.ok(t.includes("Yuki's subscription · at its usage limit until"), t);
  assert.ok(!t.includes('claude-yuki · Claude'), 'said once, on its own row: ' + t);
  // The founder's own Setup is as it was.
  t = at([{ name: 'claude-yuki', kind: 'claude-code', whose: 'yours', owner: null, model: 'sonnet', works: true, held: null, refused: null }]);
  assert.ok(t.includes('claude-yuki · your subscription · working'), t);
  assert.ok(!t.includes("'s subscription · working"), t);
});
