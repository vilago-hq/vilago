// The tasks app's tests for app/parts/38-people.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { EX, payloads, tap, sets } from './harness.mjs';
import { answer, field, saved, shows } from './harness.mjs';
import { peopleCard, openInvite, visitorsCard, makeVisitorButton } from './harness.mjs';
test('People lists the founder as founder and others with when they joined and their agents', () => {
  const t = peopleCard().text();
  assert.ok(t.includes('People <span class="c">2</span>'), t);
  assert.ok(t.includes('Yuki (you)'), t);
  assert.ok(t.includes('founder · 2 agents'), t);
  assert.ok(/Mia<\/div><div class="sub">joined \d{1,2} [A-Z][a-z]{2} 2026 · 1 agent</.test(t), t);
});
test('Invite someone is offered to the founder only', () => {
  assert.ok(peopleCard().text().includes('data-invite-open'));
  assert.ok(!peopleCard([], {}, { operator: false }).text().includes('data-invite-open'));
});
test('the Invite sheet asks nothing, sends one request, waits, and shows the link and when it ends', () => {
  const run = peopleCard();
  let t = openInvite(run);
  assert.ok(t.includes('Invite someone') && t.includes('data-invite-send'), t);
  assert.ok(t.includes('takes the name from their Delta Chat'), t);
  assert.ok(!t.includes('<input'), 'no field: ' + t);
  assert.equal(run.sent.length, 0, 'nothing until the tap');
  const sendBtn = run.el('list').querySelectorAll('[data-invite-send]')[0];
  sendBtn.onclick();
  sendBtn.onclick();
  const sent = payloads(run.sent);
  assert.equal(sent.length, 1, 'once');
  assert.deepEqual(Object.keys(sent[0]).sort(), Object.keys(EX.invite_request).sort());
  assert.equal(sent[0].kind, 'invite.request');
  assert.match(sent[0].request, /^[0-9a-f]{16}$/);
  assert.ok(run.text().includes('Making the invite'), run.text());
  run.arrive({ ...EX.invite_result, request: sent[0].request });
  t = run.text();
  assert.ok(t.includes(EX.invite_result.link), t);
  assert.ok(t.includes("Here&#39;s the invite") || t.includes("Here's the invite"), t);
  assert.ok(t.includes('It works once, until '), t);
});
test('Visitors and Unidentified come after People and before Invite someone', () => {
  const t = visitorsCard().text();
  const at = (s) => t.indexOf(s);
  assert.ok(at('People <span') < at('Visitors <span class="c">1</span>'), t);
  assert.ok(at('Visitors <span') < at('Unidentified <span class="c">1</span>'), t);
  assert.ok(at('Unidentified <span') < at('data-invite-open'), t);
  assert.ok(t.includes('Bob</div><div class="sub">visitor in Family · since '), t);
  assert.ok(t.includes('&quot;Ann&quot; &lt;ann@example.org&gt;'), t);
  assert.ok(t.includes('key 1A2B…9F · unidentified in Family'), t);
  assert.ok(t.includes('>Make visitor</button>'), t);
});
test('a line says the groups they visit already', () => {
  const un = [{ ...EX.facts_visitors.unidentified[0], visitor_in: ['Hikes', 'Book club'] }];
  const t = visitorsCard({ unidentified: un }).text();
  assert.ok(t.includes('unidentified in Family · a visitor in Hikes, Book club'), t);
});
test('with visitors dark the card shows neither section', () => {
  const t = peopleCard().text();
  assert.ok(!t.includes('Visitors <span') && !t.includes('Unidentified') && !t.includes('data-visitor-make'), t);
});
test('a resident sees Visitors and no Unidentified', () => {
  const t = visitorsCard({ operator: false }).text();
  assert.ok(t.includes('Visitors <span'), t);
  assert.ok(!t.includes('Unidentified') && !t.includes('data-visitor-make'), t);
});
test('Make visitor sends the line, once, waits, and says what came of it above Visitors', () => {
  const run = visitorsCard();
  const btn = makeVisitorButton(run);
  btn.onclick();
  btn.onclick();
  const sent = payloads(run.sent);
  assert.equal(sent.length, 1, 'once');
  assert.deepEqual(Object.keys(sent[0]).sort(), Object.keys(EX.visitor_make).sort());
  assert.equal(sent[0].kind, 'visitor.make');
  assert.equal(sent[0].group, EX.facts_visitors.unidentified[0].group);
  assert.equal(sent[0].key, EX.facts_visitors.unidentified[0].key);
  assert.match(sent[0].request, /^[0-9a-f]{16}$/);
  let t = run.text();
  assert.ok(t.includes('disabled>Making…</button>'), t);
  run.arrive({ ...EX.visitor_result, request: sent[0].request });
  t = run.text();
  assert.ok(t.includes('<div class="saved">Ann is now a visitor in Family.</div>'), t);
  assert.ok(t.indexOf('class="saved"') < t.indexOf('Visitors <span'), 'above Visitors: ' + t);
  assert.ok(t.includes('>Make visitor</button>'), 'not waiting any more: ' + t);
});
test('a refused Make visitor is said, and the line can be tapped again', () => {
  const run = visitorsCard();
  makeVisitorButton(run).onclick();
  const req = payloads(run.sent)[0].request;
  run.arrive({ v: 1, kind: 'visitor.result', request: req, ok: false, said: "they aren't in Family now" });
  const t = run.text();
  assert.ok(t.includes('<p class="refused">they aren&#39;t in Family now</p>'), t);
  makeVisitorButton(run).onclick();
  assert.equal(payloads(run.sent).length, 2, 'again');
});
// **Names are text** (deploy's review of #1196, minor 4): whoever sets a
// name, an address or a group's name can't put markup on the card.
test('a hostile name, address or group is shown as text', () => {
  const bad = '<img src=x onerror=alert(1)>';
  const t = visitorsCard({
    visitors: [{ name: bad, groups: [bad], since: 1792681200 }],
    unidentified: [{ ...EX.facts_visitors.unidentified[0], name: bad, address: bad, group_name: bad, visitor_in: [bad] }],
  }).text();
  assert.ok(!t.includes('<img src=x'), t);
  assert.ok(t.includes('&lt;img src=x onerror=alert(1)&gt;'), t);
});
test('an answer to a request this card did not send is ignored', () => {
  const run = visitorsCard();
  run.text();
  run.arrive({ ...EX.visitor_result, request: '0000000000000000' });
  assert.ok(!run.text().includes('class="saved"'), run.text());
});
test('a refused invite is said on the sheet, and it can be asked again', () => {
  const run = peopleCard();
  openInvite(run);
  run.el('list').querySelectorAll('[data-invite-send]')[0].onclick();
  const req = payloads(run.sent)[0].request;
  run.arrive({ v: 1, kind: 'invite.result', request: req, ok: false, link: null, until: null,
    said: 'I could not make the invite: provider cc did not answer' });
  const t = run.text();
  assert.ok(t.includes('<p class="refused">I could not make the invite: provider cc did not answer</p>'), t);
  assert.ok(t.includes('data-invite-send'), 'again: ' + t);
});
