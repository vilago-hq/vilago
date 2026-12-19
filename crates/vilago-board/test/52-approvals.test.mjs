// The tasks app's tests for app/parts/52-approvals.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { EX, AEX, loadCard, payloads } from './harness.mjs';
import { row, facts, buttons, YUKI } from './harness.mjs';
import { asYuki, seat, lit, go } from './harness.mjs';
import { yukisSeat, press, newCard, walkNew } from './harness.mjs';
import { created, answer, opened, requests } from './harness.mjs';
import { approveCard, tapYes, decided, proposedCard } from './harness.mjs';
import { typeTitle, toCreate, waitingCard, shows } from './harness.mjs';
import { decision, valueOf, newField, unescape } from './harness.mjs';
test("an approval row offers Allow, Don't allow and Details only where the harness would take them", () => {
  let t = approveCard([AEX.row]).text();
  assert.ok(t.includes('<div class="mk" aria-hidden="true">✋</div>'), t);
  assert.ok(t.includes('data-approve-row="allow"') && t.includes('data-approve-row="no"'), t);
  assert.ok(t.includes('data-go="approve-t5"'), t);
  t = approveCard([{ ...AEX['row-waiting'], room: '' }]).text();
  assert.ok(!t.includes('data-approve-row'), t);
  assert.ok(t.includes('Decide in your chat with j1'), t);
});
test('a card that is nobody\'s seat draws an approval row with no buttons', () => {
  const t = loadCard([facts([AEX.row], YUKI)], asYuki).text();
  assert.ok(!t.includes('data-approve-row') && !t.includes('data-act='), t);
  assert.ok(t.includes('Decide in your chat with j1'), t);
});
// **A Bluesky post's images on screen A** (#892 PR 3b): each preview drawn
// with its alt text under what is asked.
test("screen A draws a Bluesky post's images with their alt text", () => {
  const t = approveCard([AEX['row-images']], '#approve-t7').text();
  const [a, b] = AEX['row-images'].approval.asked.images;
  assert.ok(
    t.includes('<figure class="asked-img"><img alt="' + a.alt + '" src="data:image/jpeg;base64,' + a.jpeg + '">'),
    t,
  );
  assert.ok(t.includes('<figcaption>' + a.alt + '</figcaption>'), t);
  assert.ok(t.includes('<figcaption>' + b.alt + '</figcaption>') && !t.includes('(no preview)'), t);
  assert.ok(t.indexOf('class="asked"') < t.indexOf('asked-img'), 'under what is asked');
});
// Review Focus 4: the alt text is the agent's; the preview is drawn only
// as base64, no longer than a preview is, so nothing else reaches a src.
test("an image's alt text is escaped and a forged preview is not drawn", () => {
  const images = [
    { alt: '<img src=x onerror=alert(1)>"', jpeg: 'x" onerror="alert(1)' },
    { alt: 'one', jpeg: 'javascript:alert(1)' },
    { alt: 'two', jpeg: 'A'.repeat(32772) },
    { alt: 'three' },
  ];
  const asked = { ...AEX['row-images'].approval.asked, images };
  const row = { ...AEX['row-images'], approval: { ...AEX['row-images'].approval, asked } };
  const t = approveCard([row], '#approve-t7').text();
  assert.ok(t.includes('Image: &lt;img src=x onerror=alert(1)&gt;&quot; (no preview)'), t);
  assert.ok(!t.includes('<img src=x') && !t.includes('onerror="') && !t.includes('javascript:'), t);
  assert.ok(!t.includes('data:image'), t);
  for (const n of ['one', 'two', 'three']) assert.ok(t.includes('Image: ' + n + ' (no preview)'), t);
});
// **What the agent wrote, apart from what the harness verified** (#840 PR
// 3, LLD §3.4): its reason is labelled as its words, and shown as text.
test("screen A shows the agent's reason apart, as text", () => {
  const evil = '<img src=x onerror=alert(1)>';
  const asked = { ...AEX.row.approval.asked, reason: evil };
  const t = approveCard([{ ...AEX.row, approval: { ...AEX.row.approval, asked } }], '#approve-t5').text();
  assert.ok(unescape(t).includes("In j1's words"), t);
  assert.ok(t.includes('&lt;img src=x') && !t.includes('<img src=x'), t);
});
test('with no reason, screen A says nothing of one', () => {
  const asked = { ...AEX.row.approval.asked };
  delete asked.reason;
  const t = approveCard([{ ...AEX.row, approval: { ...AEX.row.approval, asked } }], '#approve-t5').text();
  assert.ok(!t.includes("'s words"), t);
});
test('Allow on the row sends the golden decide, once', () => {
  const run = approveCard([AEX.row]);
  run.text();
  const allow = run.el('list').querySelectorAll('[data-approve-row]').find((b) => b.dataset.approveRow === 'allow');
  allow.onclick();
  allow.onclick();
  const sent = payloads(run.sent).filter((p) => p.kind === 'approval.decide');
  assert.equal(sent.length, 1, 'once');
  assert.match(sent[0].request, /^[0-9a-f]{16}$/);
  assert.deepEqual({ ...sent[0], request: AEX.decide.request }, AEX.decide);
});
// **A task's next request is its own** (#1985): on a card left open, a
// row answered once and then asked again -- as a site publish asks for an
// upload pass and then for the file hashes -- is answered again, from its
// row and on screen A, which shows the new ask and not the last outcome.
const NEXT = { ...AEX.row, approval: { ...AEX.row.approval, ref: 'installs:15',
  asked: { ...AEX.row.approval.asked, body: 'j1 asks to install fd: aqua:sharkdp/fd 10.2.0.', yes: 'Install fd' } } };
const fromRow = (run, k = 'allow') => press(run, '[data-approve-row]', (b) => b.dataset.approveRow === k);
test("a task's second request is answered on the open card, from its row and on screen A", () => {
  const run = approveCard([AEX.row]);
  fromRow(run);
  run.arrive({ ...AEX['result-allowed'], request: decided(run)[0].request });
  run.arrive(facts([NEXT], yukisSeat));
  const t = go(run, 'approve-t5');
  assert.ok(t.includes('install fd') && t.includes('>Install fd<'), 'the new ask: ' + t);
  assert.ok(!t.includes('Allowed') && !t.includes('Installing ripgrep'), 'not the last outcome: ' + t);
  go(run, 'work');
  fromRow(run);
  assert.deepEqual(decided(run).map((p) => [p.ref, p.allow]), [['installs:12', true], ['installs:15', true]]);
  // And on screen A, the next one after that.
  run.arrive({ ...AEX['result-allowed'], request: decided(run)[1].request });
  run.arrive(facts([{ ...NEXT, approval: { ...NEXT.approval, ref: 'installs:16' } }], yukisSeat));
  go(run, 'approve-t5');
  tapYes(run);
  assert.deepEqual(decided(run).map((p) => p.ref), ['installs:12', 'installs:15', 'installs:16']);
});
// **Still once per request** (#1985): its row's answer and screen A's
// between them, each tapped twice, send one decide.
test("one request, from its row and on screen A, each tapped twice, sends once", () => {
  const run = approveCard([AEX.row], '#approve-t5');
  run.text();
  const yes = run.el('list').querySelectorAll('[data-approve]').find((b) => b.dataset.approve === 'yes');
  go(run, 'work');
  const allow = run.el('list').querySelectorAll('[data-approve-row]').find((b) => b.dataset.approveRow === 'allow');
  allow.onclick();
  allow.onclick();
  run.text();
  yes.onclick();
  yes.onclick();
  assert.deepEqual(decided(run).map((p) => p.ref), ['installs:12']);
});
test('an approval row offers no row act, whatever legal says', () => {
  const t = approveCard([{ ...AEX.row, legal: ['claim', 'close', 'decide', 'decline', 'fail', 'reassign', 'cancel'] }]).text();
  assert.ok(!t.includes('data-act='), t);
});
test("#approve-<row> opens screen A with the harness's words and its answers", () => {
  const run = approveCard([AEX.row], '#approve-t5');
  const t = run.text();
  assert.ok(t.includes('>Approve<') && t.includes('j1 asks to install ripgrep'), t);
  assert.ok(t.includes('data-approve="yes"') && t.includes('>Install it<') && unescape(t).includes("Don't allow"), t);
  assert.equal(lit(run), 'tasks', 'the bar, Work lit (#1105)');
});
test('Allow on screen A sends the golden decide once, and shows what came of it', () => {
  const run = approveCard([AEX.row], '#approve-t5');
  let t = tapYes(run);
  assert.ok(t.includes('Sending'), t);
  const again = run.el('list').querySelectorAll('[data-approve]');
  for (const b of again) b.onclick();
  const sent = decided(run);
  assert.equal(sent.length, 1, 'once');
  assert.deepEqual({ ...sent[0], request: AEX.decide.request }, AEX.decide);
  run.arrive({ ...AEX['result-allowed'], request: sent[0].request });
  t = run.text();
  assert.ok(t.includes('Allowed') && t.includes('Installing ripgrep now'), t);
});
test('an answer not taken says why', () => {
  for (const [ex, words] of [['result-refused', 'not yours to decide'], ['result-settled', 'withdrawn by j1']]) {
    const run = approveCard([AEX.row], '#approve-t5');
    tapYes(run);
    run.arrive({ ...AEX[ex], request: decided(run)[0].request });
    const t = run.text();
    assert.ok(t.includes(words) && !t.includes('Allowed'), ex + ': ' + t);
  }
});
test('what else waits is said after a decision', () => {
  const run = approveCard([AEX.row, { ...AEX.row, id: 't6', approval: { ...AEX.row.approval, ref: 'installs:14' } }], '#approve-t5');
  tapYes(run);
  run.arrive({ ...AEX['result-allowed'], request: decided(run)[0].request });
  assert.ok(run.text().includes('1 more waiting'), run.text());
});
// **One tap per answer** (#1430): where a standing yes is offered, three
// buttons -- allow once, always allow in the offer's own words, and no.
// Where none is, two.
test('a request with no standing yes has two buttons, and no checkbox', () => {
  const run = approveCard([AEX.row], '#approve-t5');
  const t = run.text();
  assert.ok(!t.includes('data-approve-always'), 'a checkbox with nothing standing: ' + t);
  assert.equal(run.el('list').querySelectorAll('[data-approve]').length, 2, t);
});

test('a standing yes is three buttons, with no checkbox, and always sends standing in one tap', () => {
  const always = "Let Tri - cm3 do it, and let Yuki's requests come to Tri - cm3 without asking you";
  const row = { ...AEX.row, approval: { ...AEX.row.approval, ref: 'asks:3', asked: { ...AEX.row.approval.asked, always } } };
  const run = approveCard([row], '#approve-t5');
  const t = run.text();
  // **No checkbox**, and the offer's own words as a button's words.
  assert.ok(!t.includes('data-approve-always'), 'the checkbox is still drawn: ' + t);
  assert.ok(t.includes("Yuki&#39;s requests come to Tri - cm3"), t);
  const buttons = run.el('list').querySelectorAll('[data-approve]');
  assert.equal(buttons.length, 3, t);
  // **One tap on always** sends the standing yes.
  const alwaysBtn = buttons.find((b) => b.dataset.approve === 'always');
  assert.ok(alwaysBtn, 'no always button: ' + t);
  alwaysBtn.onclick();
  assert.deepEqual({ ...decided(run)[0], request: AEX['decide-always'].request }, AEX['decide-always']);
});

test('a tap on yes with a standing yes offered sends no standing', () => {
  const always = "Let Tri - cm3 do it, and let Yuki's requests come to Tri - cm3 without asking you";
  const row = { ...AEX.row, approval: { ...AEX.row.approval, ref: 'asks:3', asked: { ...AEX.row.approval.asked, always } } };
  const run = approveCard([row], '#approve-t5');
  run.text();
  tapYes(run);
  const d = decided(run)[0];
  assert.ok(d, 'nothing sent');
  assert.equal(d.standing, undefined, 'the yes carried a standing: ' + JSON.stringify(d));
});
test('hostile agent text on the row and on screen A shows as text', () => {
  const evil = '<img src=x onerror=alert(1)>';
  const asked = { ...AEX.row.approval.asked, body: evil, yes: evil, agent: evil, always: evil };
  const row = { ...AEX.row, title: evil, approval: { ...AEX.row.approval, asked } };
  for (const hash of ['', '#approve-t5']) {
    const t = approveCard([row], hash).text();
    assert.ok(!t.includes('<img'), hash + ': ' + t);
    assert.ok(t.includes('&lt;img'), hash + ': ' + t);
  }
});
test('a request no longer waiting opens the closed screen, with no buttons', () => {
  const closed = { ...AEX['row-waiting'], state: 'closed', notes: [{ by: 'yuki', act: 'closed', at: 1791400200, text: 'allowed' }] };
  const t = approveCard([closed], '#approve-t5').text();
  assert.ok(t.includes('Nothing to decide') && t.includes('allowed'), t);
  assert.ok(!t.includes('data-approve'), t);
});
test("on a card that is nobody's seat, #approve opens nothing", () => {
  const t = loadCard([facts([AEX.row], YUKI)], { ...asYuki, hash: '#approve-t5' }).text();
  assert.ok(!t.includes('data-approve'), t);
});
// **The Confirm screen** (#840, LLD §2): what the person asked for in this
// chat, confirmed from its line.
test('#confirm-<store>-<seq> opens CONFIRM, and its button sends the decide for that request', () => {
  const run = approveCard([], '#confirm-installs-13', { confirms: [AEX.confirm] });
  const t = run.text();
  assert.ok(t.includes('>Confirm<') && t.includes('You asked j1 for it in this chat'), t);
  assert.ok(t.includes('>Install it<') && t.includes('Cancel'), t);
  tapYes(run);
  assert.deepEqual({ ...decided(run)[0], request: AEX.decide.request }, { ...AEX.decide, ref: 'installs:13' });
});
test('a confirmation no longer waiting opens the closed screen', () => {
  const t = approveCard([], '#confirm-installs-13').text();
  assert.ok(t.includes('Nothing to decide') && !t.includes('data-approve'), t);
});
test('#new-agent~create-<seq> opens the flow filled in from what the agent proposed', () => {
  const run = proposedCard([AEX['new-agent']]);
  const t = run.text();
  assert.equal(valueOf(run, '[data-new]', newField('title')), 'a tester for the bake sale', t);
  const details = valueOf(run, '[data-new]', newField('details'));
  assert.ok(details.includes('Tests the bake sale site.') && details.includes('- check the forms'), details);
  assert.ok(!t.includes('data-newstep="runs" disabled'), 'a title is there, so Next is: ' + t);
});
test('its Create names the proposal it makes', () => {
  const run = proposedCard([AEX['new-agent']]);
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'runs');
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'create');
  press(run, '[data-new-create]');
  const sent = payloads(run.sent).filter((p) => p.kind === 'agentconfig.create');
  assert.equal(sent.length, 1);
  assert.equal(sent[0].create, 'provision:7');
  assert.equal(sent[0].title, 'a tester for the bake sale');
  assert.equal(sent[0].provider, 'cc');
});
test('a proposal no longer waiting opens the flow empty, and says so', () => {
  const t = proposedCard([]).text();
  assert.ok(t.includes('already answered'), t);
  assert.ok(t.includes('data-newstep="runs" disabled'), 'nothing filled in: ' + t);
});
test('what an agent proposed shows as text in the flow', () => {
  const evil = '<img src=x onerror=alert(1)>';
  const run = proposedCard([{ ...AEX['new-agent'], title: evil, details: evil }]);
  const t = run.text();
  assert.ok(!t.includes('<img'), t);
  // In its fields as their text, never as markup.
  assert.equal(valueOf(run, '[data-new]', newField('title')), evil);
  assert.equal(valueOf(run, '[data-new]', newField('details')), evil);
});
test('a proposal no longer waiting makes a plain agent', () => {
  const run = proposedCard([]);
  typeTitle(run, 'Tester');
  toCreate(run);
  const sent = created(run);
  assert.equal(sent.length, 1);
  assert.equal(sent[0].create, undefined, JSON.stringify(sent[0]));
});
test('Start again after a refusal makes a plain agent', () => {
  const run = proposedCard([AEX['new-agent']]);
  toCreate(run);
  answer(run, 'created_refused');
  press(run, '[data-new-again]');
  toCreate(run);
  const sent = created(run);
  assert.equal(sent.length, 2, JSON.stringify(sent));
  assert.equal(sent[0].create, 'provision:7');
  assert.equal(sent[1].create, undefined, JSON.stringify(sent[1]));
});
test('New agent opened without the proposal starts fresh', () => {
  const storage = new Map();
  proposedCard([AEX['new-agent']], '#new-agent~create-7', { storage }).text();
  const t = proposedCard([AEX['new-agent']], '#new-agent', { storage }).text();
  assert.ok(!t.includes('a tester for the bake sale'), t);
});
// **Don't create it is the person's no** (#840 PR 3): with chat gone it is
// the only one, so on a proposal it declines it -- from the first step too.
test("Don't create it on a proposed agent declines the proposal", () => {
  const run = proposedCard([AEX['new-agent']]);
  press(run, '[data-new-drop]');
  const d = decided(run);
  assert.equal(d.length, 1, JSON.stringify(d));
  assert.equal(d[0].ref, 'provision:7');
  assert.equal(d[0].allow, false);
  assert.equal(created(run).length, 0);
});
test("Don't create it on a plain New agent decides nothing", () => {
  const run = newCard('#new-agent');
  walkNew(run);
  press(run, '[data-new-drop]');
  assert.equal(decided(run).length, 0);
});
test('the seat card lists its confirmations and new agents, each opening its screen', () => {
  const run = waitingCard([AEX.confirm], [AEX['new-agent']]);
  let t = run.text();
  assert.ok(t.includes('data-go="confirm-installs-13"'), t);
  assert.ok(t.includes('data-go="new-agent~create-7"'), t);
  t = press(run, '[data-go]', (b) => b.dataset.go === 'confirm-installs-13');
  assert.ok(t.includes('data-approve="yes"'), 'the Confirm screen: ' + t);
});
test('a listed new agent opens its flow filled in', () => {
  const run = waitingCard([], [AEX['new-agent']]);
  const t = press(run, '[data-go]', (b) => b.dataset.go === 'new-agent~create-7');
  assert.equal(valueOf(run, '[data-new]', newField('title')), 'a tester for the bake sale', t);
});
test('what an agent wrote in a listed request shows as text', () => {
  const evil = '<img src=x onerror=alert(1)>';
  const t = waitingCard([{ ...AEX.confirm, asked: { ...AEX.confirm.asked, body: evil } }],
    [{ ...AEX['new-agent'], title: evil, agent: evil }]).text();
  assert.ok(!t.includes('<img src=x') && t.includes('&lt;img src=x'), t);
});
test('a card with nothing waiting lists nothing', () => {
  const t = loadCard([facts([], yukisSeat), EX.facts], asYuki).text();
  assert.ok(!t.includes('confirm-') && !t.includes('new-agent~create-'), t);
});
// **A new agent's reason, in the flow it opens** (#840 cleanup, LLD §3.4):
// labelled as the agent's words, apart from what it proposed, and as text.
test("the New agent flow shows the proposing agent's reason, as text", () => {
  const evil = '<img src=x onerror=alert(1)>';
  const t = proposedCard([{ ...AEX['new-agent'], reason: evil }]).text();
  assert.ok(unescape(t).includes("In j1's words"), t);
  assert.ok(t.includes('&lt;img src=x') && !t.includes('<img src=x'), t);
});
test('a proposal with no reason shows none', () => {
  const c = { ...AEX['new-agent'] };
  delete c.reason;
  const t = proposedCard([c]).text();
  assert.ok(!t.includes("'s words"), t);
});
test('a proposed model comes only with its own provider', () => {
  const run = proposedCard([{ ...AEX['new-agent'], provider: 'nope', model: 'm1' }]);
  toCreate(run);
  const sent = created(run)[0];
  assert.notEqual(sent.provider, 'nope');
  assert.equal(sent.model, null, JSON.stringify(sent));
});

// **Allow, once** (#2039): "Allow all for this task" (#1879) and "Always
// allow" (#1950) went. An older harness's words for them draw neither, on
// the row or on screen A, and a yes sends no scope.
test('a request offers no Allow all or Always allow, whatever its facts carry, and a yes sends no scope', () => {
  const asked = { ...AEX.row.approval.asked, all: 'Allow everything for this task', service: 'Always allow cloudflare' };
  const row = { ...AEX.row, approval: { ...AEX.row.approval, asked } };
  let t = approveCard([row]).text();
  assert.ok(!t.includes('data-approve-row="all"') && !t.includes('data-approve-row="service"'), t);
  assert.ok(!t.includes('Allow all for this task') && !t.includes('>Always allow<'), t);
  const run = approveCard([row], '#approve-t5');
  t = run.text();
  assert.ok(!t.includes('data-approve="all"') && !t.includes('data-approve="service"'), t);
  tapYes(run);
  const d = decided(run)[0];
  assert.equal(d.scope, undefined, JSON.stringify(d));
  assert.equal(d.standing, undefined, JSON.stringify(d));
});
