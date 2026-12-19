// The tasks app's tests for Setup's Signing key section, for every person (#2074 PR 2, then
// #2112 decision 5): the page the plan describes
// (docs/designs/2026-12-01-general-signing.md, section 5). The page and its fakes are in
// harness.mjs. The messages are the wire format's golden examples
// (`docs/agent-config-wire-format.md`); the seat fact is the plan's own, written out here.
import test from 'node:test';
import assert from 'node:assert/strict';
import { EX, payloads, press } from './harness.mjs';
import { signingAt, sentSigning } from './harness.mjs';

const PUB = '9f'.repeat(16) + '0a'.repeat(16);
const NOW = Math.floor(Date.now() / 1000);
const B64 = 'AAAAC3NzaC1lZDI1NTE5AAAAI' + 'A'.repeat(43);
const SSH = "ssh-ed25519 " + B64 + " Yuki's vilago key";
const SIGNERS = 'yuki@example.org namespaces="file" ssh-ed25519 ' + B64;
// The plan's fact for a person: their own key, and what it has done. The operator's alone adds the list's part, flat: `pinned`, `last`, `always`.
const key = (over = {}) => ({ public: PUB, ssh: SSH, allowed_signers: SIGNERS, made_at: NOW - 3 * 86400, signed: 0, ...over });
const operator = (list = {}, over = {}) => key({ pinned: false, last: null, always: [], ...list, ...over });
const plain = (t) => t.replace(/&#39;/g, "'").replace(/&quot;/g, '"').replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&amp;/g, '&');
const text = (run) => plain(run.text());
const tick = () => new Promise((r) => setTimeout(r, 0));
const click = (run, act) => press(run, '[data-signing-act]', (b) => b.dataset.signingAct === act);

test('Setup shows the Signing key section to every person: nothing only without the seat fact', () => {
  const none = text(signingAt('#setup', undefined));
  assert.ok(!none.includes('Signing key') && !none.includes('data-setup-open="signing"'), none);
  const t = text(signingAt('#setup', null));
  assert.ok(t.includes('class="sect">Signing key') || t.includes('>Signing key<'), t);
  assert.ok(/data-setup-open="signing"/.test(t), t);
  assert.ok(t.includes('Your signing key') && t.includes('Not made yet · lets your agents sign files for you'), t);
  // A person who is not the operator has a key like any other: no service list part anywhere.
  const mine = text(signingAt('#setup-signing', key()));
  assert.ok(!mine.includes('service list') && !mine.includes('Always allow') && !/data-signing-ask/.test(mine), mine);
});

test('with a key its row says when it was made and how many things it has signed; the operator\'s adds the list', () => {
  let t = text(signingAt('#setup', key()));
  assert.ok(t.includes('made 3 days ago · nothing signed yet') && !t.includes('pinned'), t);
  t = text(signingAt('#setup', key({ signed: 3 })));
  assert.ok(t.includes('made 3 days ago · 3 signed') && !t.includes('pinned'), t);
  t = text(signingAt('#setup', operator({}, { signed: 1 })));
  assert.ok(t.includes('made 3 days ago · 1 signed · not pinned yet'), t);
  t = text(signingAt('#setup', operator({ pinned: true, last: { serial: 7, at: NOW - 60 } }, { signed: 4 })));
  assert.ok(t.includes('made 3 days ago · 4 signed · pinned · last serial 7'), t);
});

test('the page with no key says what it is for, and Make a signing key sends one request and waits', () => {
  const run = signingAt('#setup-signing', null);
  let t = text(run);
  assert.ok(t.includes("Lets your agents sign files for you, so others can check they're from you. The key stays on this install: " +
    'agents never see it, and each signing asks you first.'), t);
  assert.ok(!t.includes('service list'), 'no word of the list for someone who has no key: ' + t);
  assert.equal(sentSigning(run).length, 0, 'nothing until the tap');
  const b = run.el('list').querySelectorAll('[data-signing-act]')[0];
  b.onclick();
  b.onclick();
  const sent = sentSigning(run);
  assert.equal(sent.length, 1, 'once');
  assert.deepEqual(Object.keys(sent[0]).sort(), Object.keys(EX.signing_make).sort());
  assert.equal(sent[0].kind, 'signing.make');
  assert.equal(sent[0].v, 1);
  assert.match(sent[0].request, /^[0-9a-f]{16}$/);
  assert.ok(text(run).includes('Making…'), text(run));
});

test("an answer for another request is ignored; a refusal's words show; a good answer's too", () => {
  const run = signingAt('#setup-signing', null);
  run.text();
  run.el('list').querySelectorAll('[data-signing-act]')[0].onclick();
  const { request } = sentSigning(run)[0];
  run.arrive({ v: 1, kind: 'signing.result', request: 'not-ours', ok: false, said: 'nope' });
  assert.ok(text(run).includes('Making…') && !text(run).includes('nope'), text(run));
  run.arrive({ v: 1, kind: 'signing.result', request, ok: false, said: 'You already have a signing key.' });
  const t = text(run);
  assert.ok(t.includes('You already have a signing key.') && t.includes('Make a signing key'), t);
  // The buttons are back: one more try goes out.
  run.el('list').querySelectorAll('[data-signing-act]')[0].onclick();
  assert.equal(sentSigning(run).length, 2);
  const again = sentSigning(run)[1].request;
  run.arrive({ v: 1, kind: 'signing.result', request: again, ok: true, said: 'Made. Copy its public key from here.' });
  assert.ok(text(run).includes('Made. Copy its public key from here.'), text(run));
});

test('a key shows its two lines whole, each with Copy, when it was made, and how much it has signed', () => {
  const t = text(signingAt('#setup-signing', key()));
  assert.ok(t.includes('data-signing-text="ssh">' + SSH + '<'), 'the public key line, whole, in one box: ' + t);
  assert.ok(t.includes('data-signing-text="signers">' + SIGNERS + '<'), 'the allowed_signers line, whole: ' + t);
  assert.ok(/data-signing-act="copy-ssh"[^>]*>Copy</.test(t) && /data-signing-act="copy-signers"[^>]*>Copy</.test(t), t);
  assert.ok(t.includes('Made 3 days ago.') && t.includes('Nothing signed yet.'), t);
  assert.ok(!t.includes(PUB), 'the hex is the key’s id for Forget, not something to read: ' + t);
  assert.ok(text(signingAt('#setup-signing', key({ signed: 1 }))).includes('Signed 1 thing.'));
  assert.ok(text(signingAt('#setup-signing', key({ signed: 3 }))).includes('Signed 3 things.'));
});

test('the operator\'s page also has the service list: pinned or not, the last serial, and Always allow', () => {
  let t = text(signingAt('#setup-signing', operator()));
  assert.ok(t.includes('Not pinned yet: a release has to pin it before anything it signs is taken.'), t);
  assert.ok(t.includes('No list signed yet.') && t.includes('No agent signs the list without asking you.'), t);
  assert.ok(t.includes('data-signing-text="ssh"'), 'and the same two lines as everyone: ' + t);
  t = text(signingAt('#setup-signing', operator({ pinned: true, last: { serial: 7, at: NOW - 7200 } })));
  assert.ok(t.includes('Pinned: this release takes lists it signs.') && !t.includes('Not pinned yet'), t);
  assert.ok(t.includes('Last signed: serial 7, 2 hours ago.'), t);
});

test('only what the plan says is drawn: a private half in the facts, by any name, is never shown', () => {
  const secret = 'PRIVATE-SEED-0123456789';
  const t = text(signingAt('#setup-signing', { ...key(), key: secret, seed: secret, private: secret, secret, extra: secret }));
  assert.ok(!t.includes(secret), 'the page draws no field but the plan’s: ' + t);
  const front = text(signingAt('#setup', { ...key(), key: secret, seed: secret }));
  assert.ok(!front.includes(secret), front);
});

test('a public half that is not 64 hex digits is not shown as a key, and cannot be copied or forgotten', () => {
  for (const bad of ['', 'xyz', PUB.slice(1), PUB + 'a', PUB.toUpperCase(), '<b>' + PUB + '</b>', 7, {}]) {
    const run = signingAt('#setup-signing', key({ public: bad }));
    const t = text(run);
    assert.ok(t.includes("The harness sent a key this page can't read."), String(bad) + ': ' + t);
    assert.ok(!t.includes('data-signing-text') && !/data-signing-act="(copy-ssh|copy-signers|forget)"/.test(t), 'no Copy, and nothing to name to forget: ' + String(bad));
    assert.equal(sentSigning(run).length, 0, 'nothing sent: ' + String(bad));
  }
});

test('a line that is not one plain line of its shape is not drawn or copied: a newline would be a second entry in a file', () => {
  const bad = [
    SSH + '\nssh-ed25519 ' + B64 + ' mallory', SSH + '\r\n', SSH + '‮', SSH + ' x', 'ssh-rsa ' + B64, 'ssh-ed25519 ', 7, null, {},
  ];
  for (const b of bad) {
    const run = signingAt('#setup-signing', key({ ssh: b }));
    const t = text(run);
    assert.ok(t.includes("The harness sent a line this page can't read."), JSON.stringify(b) + ': ' + t);
    assert.ok(!t.includes('data-signing-text="ssh"') && !/data-signing-act="copy-ssh"/.test(t), JSON.stringify(b));
    assert.ok(t.includes('data-signing-text="signers"'), 'the other line is still fine: ' + JSON.stringify(b));
  }
  for (const b of [SIGNERS + '\nmallory namespaces="*" ssh-ed25519 ' + B64, 'yuki@example.org namespaces="file" ssh-rsa ' + B64,
    'a b namespaces="file" ssh-ed25519 ' + B64, SIGNERS + ' extra', 'namespaces="file" ssh-ed25519 ' + B64, 'yuki‮@x namespaces="file" ssh-ed25519 ' + B64,
    '*@example.org namespaces="file" ssh-ed25519 ' + B64, 'yuki@*.org namespaces="file" ssh-ed25519 ' + B64,
    'jo?@example.org namespaces="file" ssh-ed25519 ' + B64, '!yuki@example.org namespaces="file" ssh-ed25519 ' + B64,
    'yuki@example.org,mallory namespaces="file" ssh-ed25519 ' + B64, '#yuki@example.org namespaces="file" ssh-ed25519 ' + B64,
    'yuki@example.org namespaces="*" ssh-ed25519 ' + B64, 'yuki@example.org namespaces="file,*" ssh-ed25519 ' + B64,
    'yuki@example.org namespaces="fil?" ssh-ed25519 ' + B64, 'yuki@example.org namespaces="*@vilago.dev" ssh-ed25519 ' + B64,
    'yuki@example.org namespaces="file,,x" ssh-ed25519 ' + B64, 'yuki@example.org namespaces="file," ssh-ed25519 ' + B64,
    'yuki@example.org namespaces="" ssh-ed25519 ' + B64]) {
    const t = text(signingAt('#setup-signing', key({ allowed_signers: b })));
    assert.ok(t.includes("The harness sent a line this page can't read."), JSON.stringify(b) + ': ' + t);
    assert.ok(!t.includes('data-signing-text="signers"'), JSON.stringify(b));
  }
  // A key comment may hold spaces and any plain letters: a person's name.
  const t = text(signingAt('#setup-signing', key({ ssh: 'ssh-ed25519 ' + B64 + " Zoë O'Neil's vilago key" })));
  assert.ok(t.includes("Zoë O'Neil's vilago key"), t);
});

test('the wire format’s own examples draw, and each message the page sends is its example, field for field', () => {
  // The operator's: the list's part is flat on the fact (`pinned`, `last`, `always`).
  const g = EX.facts_signing.signing;
  const run = signingAt('#setup-signing', g);
  const t = text(run);
  assert.ok(t.includes(g.ssh) && t.includes(g.allowed_signers) && t.includes('Signed 3 things.'), t);
  assert.ok(t.includes('Not pinned yet') && t.includes('Last signed: serial 7') && t.includes('j8') && t.includes('Signs the list without asking you'), t);
  assert.ok(/data-setup-open="signing"/.test(text(signingAt('#setup', g))));
  assert.ok(text(signingAt('#setup', g)).includes('3 signed · not pinned yet · last serial 7'));
  // Another person's: the same two lines, and nothing of the list.
  const p = EX.facts_signing_person.signing;
  const mine = text(signingAt('#setup-signing', p));
  assert.ok(mine.includes(p.ssh) && mine.includes(p.allowed_signers) && mine.includes('Nothing signed yet.'), mine);
  assert.ok(!mine.includes('service list') && !mine.includes('Always allow') && !/data-signing-ask/.test(mine), mine);
  // What it sends has the golden messages' fields, and their values' shapes.
  const made = signingAt('#setup-signing', null);
  made.text();
  made.el('list').querySelectorAll('[data-signing-act]')[0].onclick();
  const m = sentSigning(made)[0];
  assert.deepEqual(Object.keys(m).sort(), Object.keys(EX.signing_make).sort());
  assert.equal(m.v, EX.signing_make.v);
  assert.equal(m.kind, EX.signing_make.kind);
  assert.equal(m.request.length, EX.signing_make.request.length);
  // And answers: its own example, for its request.
  made.arrive({ ...EX.signing_result, request: m.request });
  assert.ok(text(made).includes(EX.signing_result.said), text(made));
});

test('a key whose public half cannot be read (null) says so, has no Copy, and is forgotten by naming null', () => {
  const run = signingAt('#setup-signing', key({ public: null }));
  let t = text(run);
  assert.ok(t.includes("whose public half can't be read here"), t);
  assert.ok(!t.includes('data-signing-text') && !/data-signing-act="copy/.test(t), t);
  assert.ok(/data-signing-act="forget"/.test(t), 'it can still be forgotten: ' + t);
  assert.ok(/data-setup-open="signing"/.test(text(signingAt('#setup', key({ public: null })))), 'and the front row is there');
  click(run, 'forget');
  click(run, 'forget-yes');
  click(run, 'forget-yes');
  const sent = sentSigning(run);
  assert.equal(sent.length, 1, 'once');
  assert.deepEqual(Object.keys(sent[0]).sort(), Object.keys(EX.signing_forget).sort());
  assert.equal(sent[0].kind, 'signing.forget');
  assert.equal(sent[0].public, null, 'the facts showed none, so it names none');
});

test('Copy puts exactly the line it sits beside on the clipboard, and says Copied beside that one only', async () => {
  for (const [which, line, other] of [['ssh', SSH, 'signers'], ['signers', SIGNERS, 'ssh']]) {
    const run = signingAt('#setup-signing', key());
    let copied = null;
    run.sandbox.navigator = { clipboard: { writeText: async (x) => { copied = x; } } };
    click(run, 'copy-' + which);
    await tick();
    assert.equal(copied, line);
    const t = text(run);
    assert.ok(new RegExp('data-signing-act="copy-' + which + '"[^>]*>Copied<').test(t), t);
    assert.ok(new RegExp('data-signing-act="copy-' + other + '"[^>]*>Copy<').test(t), t);
  }
});

test('Copy tries writeText first, then execCommand only when it is refused or missing, never the reverse', async () => {
  const log = [];
  const run = signingAt('#setup-signing', key());
  run.sandbox.document.body = { appendChild: () => log.push('box') };
  run.sandbox.document.execCommand = (c) => { log.push('exec:' + c); return true; };
  run.sandbox.navigator = { clipboard: { writeText: async () => { log.push('write'); throw new Error('denied'); } } };
  click(run, 'copy-ssh');
  await tick();
  assert.deepEqual(log, ['write', 'box', 'exec:copy'], 'refused, so the older way, after it');
  assert.ok(/data-signing-act="copy-ssh"[^>]*>Copied</.test(text(run)), text(run));
  // Worked: the older way is not tried at all (the iPad's says true and copies nothing).
  log.length = 0;
  const ok = signingAt('#setup-signing', key());
  ok.sandbox.document.body = { appendChild: () => log.push('box') };
  ok.sandbox.document.execCommand = (c) => { log.push('exec:' + c); return true; };
  ok.sandbox.navigator = { clipboard: { writeText: async () => { log.push('write'); } } };
  click(ok, 'copy-signers');
  await tick();
  assert.deepEqual(log, ['write']);
  // No clipboard at all: the older way.
  log.length = 0;
  const none = signingAt('#setup-signing', key());
  none.sandbox.document.body = { appendChild: () => log.push('box') };
  none.sandbox.document.execCommand = (c) => { log.push('exec:' + c); return true; };
  none.sandbox.navigator = {};
  click(none, 'copy-ssh');
  assert.deepEqual(log, ['box', 'exec:copy']);
});

test('when neither way can copy, the line is selected where it is and it does not say Copied', async () => {
  const run = signingAt('#setup-signing', key());
  const selected = [];
  run.sandbox.document.createRange = () => ({ selectNodeContents: (n) => selected.push(n.getAttribute('data-signing-text')) });
  run.sandbox.window.getSelection = () => ({ removeAllRanges() {}, addRange() {} });
  run.sandbox.navigator = { clipboard: { writeText: async () => { throw new Error('denied'); } } };
  click(run, 'copy-signers');
  await tick();
  assert.deepEqual(selected, ['signers']);
  assert.ok(!/data-signing-act="copy-[a-z]*"[^>]*>Copied</.test(text(run)), text(run));
});

test('each agent with Always allow is named, with Ask me each time, which sends that agent once', () => {
  const run = signingAt('#setup-signing', operator({ always: ['j2', 'j8'] }));
  let t = text(run);
  assert.ok(t.includes('Du - j2') && t.includes('Signs the list without asking you'), t);
  assert.ok(t.includes('j8'), t);
  assert.equal(run.el('list').querySelectorAll('[data-signing-ask]').length, 2);
  const b = run.el('list').querySelectorAll('[data-signing-ask]').find((x) => x.dataset.signingAsk === 'j2');
  b.onclick();
  b.onclick();
  const sent = sentSigning(run);
  assert.equal(sent.length, 1, 'once');
  assert.deepEqual(Object.keys(sent[0]).sort(), Object.keys(EX.signing_ask_again).sort());
  assert.equal(sent[0].kind, 'signing.ask_again');
  assert.equal(sent[0].agent, 'j2');
  t = text(run);
  assert.ok(t.includes('Sending…'), t);
});

test('an Always allow or a last serial in a person’s facts, with no `pinned`, is not drawn: it is the operator’s part', () => {
  const t = text(signingAt('#setup-signing', key({ always: ['j2'], last: { serial: 9, at: NOW } })));
  assert.ok(!t.includes('Du - j2') && !/data-signing-ask/.test(t) && !t.includes('serial 9') && !t.includes('Pinned'), t);
});

test('Forget this key asks first, sends nothing until Forget it, and names the key it showed', () => {
  const run = signingAt('#setup-signing', key());
  let t = plain(click(run, 'forget'));
  assert.ok(t.includes('Forget this signing key?'), t);
  assert.ok(t.includes("Your agents can't sign for you until you make another key. Files it already signed stay valid"), t);
  assert.ok(!t.includes('offline key') && !t.includes('Always allow'), 'the list’s words are the operator’s: ' + t);
  assert.equal(sentSigning(run).length, 0, 'asked, not sent');
  // Keep it goes back.
  t = plain(click(run, 'keep'));
  assert.ok(t.includes('data-signing-text') && !t.includes('Forget this signing key?'), t);
  assert.equal(sentSigning(run).length, 0);
  click(run, 'forget');
  click(run, 'forget-yes');
  click(run, 'forget-yes');
  const sent = sentSigning(run);
  assert.equal(sent.length, 1, 'once');
  assert.deepEqual(Object.keys(sent[0]).sort(), Object.keys(EX.signing_forget).sort());
  assert.equal(sent[0].kind, 'signing.forget');
  assert.equal(sent[0].public, PUB, 'the key the page showed, so a stale page cannot forget a newer one');
});

test('for the operator, Forget says what happens to the list: Always allow cleared, the pin stays, the offline key signs', () => {
  const run = signingAt('#setup-signing', operator({ always: ['j2'] }));
  const t = plain(click(run, 'forget'));
  assert.ok(t.includes("Your agents can't sign for you until you make another key"), t);
  assert.ok(t.includes('Each Always allow for the service list is cleared'), t);
  assert.ok(t.includes('stays pinned in releases until one removes it') && t.includes('your own offline key still signs the list'), t);
  assert.equal(sentSigning(run).length, 0, 'asked, not sent');
});

test('after a forget the facts show no key, and the page goes back to Make a signing key', () => {
  const run = signingAt('#setup-signing', key());
  click(run, 'forget');
  click(run, 'forget-yes');
  const { request } = sentSigning(run)[0];
  run.arrive({ v: 1, kind: 'signing.result', request, ok: true, said: 'Forgotten.' });
  assert.ok(!text(run).includes('Forget this signing key?'), 'the confirmation is closed');
  run.arrive({ v: 1, kind: 'agentconfig.facts', live: true, start: null, seat: 'j1', person: 'Yuki', agents: [], providers: [], prefs: null, colors: {}, signing: null });
  const t = text(run);
  assert.ok(t.includes('Make a signing key') && !t.includes('data-signing-text'), t);
});

test('what the harness says and an agent is called is only ever text', () => {
  const evil = '<img src=x onerror=alert(1)>';
  const run = signingAt('#setup-signing', operator({ always: [evil] }, { made_at: evil }));
  let raw = run.text();
  assert.ok(raw.includes('&lt;img src=x onerror=alert(1)&gt;') && !raw.includes('<img'), raw);
  // A comment on the key is a person's name: it is text too.
  raw = signingAt('#setup-signing', key({ ssh: 'ssh-ed25519 ' + B64 + ' ' + evil })).text();
  assert.ok(!raw.includes('<img') && raw.includes('&lt;img'), raw);
  const none = signingAt('#setup-signing', null);
  none.text();
  none.el('list').querySelectorAll('[data-signing-act]')[0].onclick();
  none.arrive({ v: 1, kind: 'signing.result', request: sentSigning(none)[0].request, ok: false, said: evil + '<script>1</script>' });
  raw = none.text();
  assert.ok(!raw.includes('<img') && !raw.includes('<script>1'), raw);
  assert.ok(raw.includes('&lt;img'), raw);
});

test('on a card with no signing fact the page says there is none to show, and nothing can be sent', () => {
  const run = signingAt('#setup-signing', undefined);
  const t = text(run);
  assert.ok(t.includes('This install has no signing key to show.'), t);
  assert.ok(!t.includes('person who runs this install'), 'it is not the operator’s alone now: ' + t);
  assert.ok(!/data-signing-(act|ask)/.test(t), t);
  assert.equal(sentSigning(run).length, 0);
  assert.equal(payloads(run.sent).filter((p) => String(p.kind).startsWith('signing.')).length, 0);
});

test('nothing the page sends carries the key: its three messages are the plan’s, field for field', () => {
  const run = signingAt('#setup-signing', operator({ always: ['j8'] }));
  press(run, '[data-signing-ask]', () => true);
  const ask = sentSigning(run)[0];
  assert.deepEqual(Object.keys(ask).sort(), Object.keys(EX.signing_ask_again).sort());
  const fresh = signingAt('#setup-signing', key());
  click(fresh, 'forget');
  click(fresh, 'forget-yes');
  const forget = sentSigning(fresh)[0];
  assert.deepEqual(Object.keys(forget).sort(), Object.keys(EX.signing_forget).sort());
  assert.ok(JSON.stringify([ask, forget]).length < 400 && !/seed|private|secret/i.test(JSON.stringify([ask, forget])));
});
