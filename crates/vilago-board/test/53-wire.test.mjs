// The tasks app's tests for app/parts/53-wire.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { here, GROUP_HTML, html, BEFORE } from './harness.mjs';
import { EX, clone, REPLACED, unescape } from './harness.mjs';
import { signUpdate, asIs, loadCard, payloads } from './harness.mjs';
import { row, facts, buttons, sectionOf } from './harness.mjs';
import { modeTo, openPage, pageOf, YUKI } from './harness.mjs';
import { asYuki, tap, asMia, seat } from './harness.mjs';
import { m3, go, type, mias } from './harness.mjs';
import { yukisSeat, answer, GOLDEN, BUILT_PAGE } from './harness.mjs';
import { opened, reporting, zoneSent, settle } from './harness.mjs';
import { decided, shows, reopen, OTHER_KEY } from './harness.mjs';
import { CARD_A, CARD_B, withCard, keyed } from './harness.mjs';
import { KEYED_GROUP, titled, COUNTING, path } from './harness.mjs';
import { readFileSync, webcrypto } from './harness.mjs';
test('its title is its version', () => {
  assert.match(html, /<title>Vilago v\d+\.\d+<\/title>/);
});
test('the rows in the facts are drawn', () => {
  const run = loadCard([facts([row('t1'), row('t2', { pointer: 'src/lantern/' })])]);
  const t = run.text();
  assert.ok(t.includes('id="row-t1"'), t);
  assert.ok(t.includes('docs/plan.md'), t);
  assert.ok(t.includes('src/lantern/'), t);
  assert.equal(run.sent.length, 0, 'nothing is sent for drawing');
});
test('a card told it was replaced says so, sends nothing, and takes no more facts', () => {
  const run = loadCard([facts([row('t1')]), REPLACED]);
  assert.ok(run.text().includes('This copy stopped updating.'), run.text());
  assert.equal(run.sent.length, 0, 'the harness already knows');
  run.arrive(facts([row('t9', { pointer: 'late/' })]));
  assert.ok(!run.text().includes('late/'), 'a replaced card draws nothing new');
});
test('a card from before v0.05 told it was replaced clears its rows, says so, and sends nothing', () => {
  // Its log holds v4 facts: that card was only ever sent v4.
  // Its page writes markup, as the cards before Preact did (`old`).
  const run = loadCard([facts([row('t1')], { v: 4 }), REPLACED], { page: BEFORE, old: true });
  const t = run.text();
  assert.ok(t.includes('This copy stopped updating.'), t);
  assert.ok(!t.includes('docs/plan.md'), t);
  assert.equal(run.sent.length, 0, 'no version_mismatch');
});
test('a card sent facts newer than itself reports it once, says a new board is on its way, and shows the replaced screen once the harness says so', () => {
  const run = loadCard([facts([row('t1')], { v: 99 })]);
  assert.deepEqual(payloads(run.sent), [{ type: 'version_mismatch', appVersion: 51, serverVersion: 99 }]);
  // **On its way, not replaced** (#1797): nothing has been sent yet, so no
  // directions to a card that does not exist.
  assert.ok(run.text().includes('A newer Vilago app is on its way'), run.text());
  assert.ok(!run.text().includes('open the newest Vilago below'), run.text());
  run.arrive(facts([row('t1')], { v: 100 }));
  assert.equal(run.sent.length, 1, 'once');
  // Then replaced:true switches it to the replaced screen (#1797): the one
  // update a frozen card still takes.
  run.arrive(REPLACED);
  assert.ok(run.text().includes('This copy stopped updating.'), run.text());
  assert.ok(run.text().includes('open the newest Vilago below'), run.text());
});
test('a card that finds itself out of date after drawing rows stays on the on-its-way screen', () => {
  // Rows first, as a real log has them: their paint is queued, and must not
  // land over the screen the newer facts put up.
  const run = loadCard([facts([row('t1')]), facts([row('t1')], { v: 99 })]);
  const t = run.text();
  assert.ok(t.includes('A newer Vilago app is on its way'), t);
  assert.ok(!t.includes('docs/plan.md'), t);
});
test('a row addressed to the viewer is theirs: it leads the list, with Done on it', () => {
  const run = loadCard([facts([row('t1')], { people: { yuki: ['yukis-hash'] } })], { selfAddr: 'yukis-hash' });
  const t = run.text();
  assert.ok(t.includes('id="row-t1"') && sectionOf(run, 't1') === null, 'one list (#1074): ' + t);
  assert.ok(buttons(run, 't1').includes('close'), JSON.stringify(buttons(run, 't1')));
});
test('a row addressed to someone else is not the viewer\'s: listed, with no buttons', () => {
  const run = loadCard([facts([row('t1')], { people: { yuki: ['yukis-hash'] } })], { selfAddr: 'someone-else' });
  assert.ok(run.text().includes('id="row-t1"'));
  assert.deepEqual(buttons(run, 't1'), []);
});
test('an address is not a match: only the hash in people is', () => {
  const run = loadCard([facts([row('t1', { toAddr: 'yuki@x' })])], { selfAddr: 'yuki@x' });
  run.text();
  assert.deepEqual(buttons(run, 't1'), []);
});
test('the switches a viewer picked stay picked when new facts arrive', () => {
  const rows = [mias('t1', { to: 'm3', toName: 'm3', state: 'claimed' }), mias('t2', { to: 'm3', toName: 'm3', state: 'closed', legal: ['reopen'], room: 'crew' })];
  const run = loadCard([facts(rows, seat([]))], asMia);
  modeTo(run, 'agents');
  run.arrive(facts(rows, seat([])));
  const t = run.text();
  const pills = run.el('pills').innerHTML;
  assert.ok(pills.includes('data-mode="agents" aria-pressed="true"'), pills);
  assert.ok(t.includes('id="row-t1"') && t.includes('id="row-t2"'), t);
});
test('a row with a title shows it as the headline, and one without shows its pointer', () => {
  const run = loadCard([facts([row('t1', { title: 'pick an image provider' }), row('t2')])]);
  const t = run.text();
  assert.ok(t.includes('<div class="ti">pick an image provider</div>'), t);
  assert.ok(t.includes('<div class="ti">docs/plan.md</div>'), 'no title, the pointer: ' + t);
  // The page shows an agent's pointer under its title.
  assert.ok(openPage(run, 't1').includes('<div class="pptr">docs/plan.md</div>'), pageOf(run));
});
test('a device in another zone sends it once, after the replay, against the newest facts', async () => {
  const card = loadCard(
    [facts([], { zone: 'Europe/Berlin', zoneSettled: false }), facts([], { zone: 'America/Los_Angeles', zoneSettled: false })],
    { page: reporting, resolves: true, deviceZone: 'Europe/Berlin' },
  );
  await settle();
  assert.deepEqual(zoneSent(card.sent), [{ type: 'zone', timeZone: 'Europe/Berlin' }]);
});
test('a device in the stored zone sends nothing', async () => {
  const card = loadCard([facts([], { zone: 'Europe/Berlin', zoneSettled: false })], {
    page: reporting,
    resolves: true,
    deviceZone: 'Europe/Berlin',
  });
  await settle();
  assert.deepEqual(zoneSent(card.sent), []);
});
test('once the person was asked, a disagreeing device sends nothing', async () => {
  const card = loadCard([facts([], { zone: 'America/Los_Angeles', zoneSettled: true })], {
    page: reporting,
    resolves: true,
    deviceZone: 'Europe/Berlin',
  });
  await settle();
  assert.deepEqual(zoneSent(card.sent), []);
});
test('a card with the report off, or facts with no zone, sends nothing', async () => {
  const off = loadCard([facts([], { zone: 'America/Los_Angeles', zoneSettled: false })], {
    resolves: true,
    deviceZone: 'Europe/Berlin',
  });
  const group = loadCard([facts([])], { page: reporting, resolves: true, deviceZone: 'Europe/Berlin' });
  await settle();
  assert.deepEqual(zoneSent(off.sent), [], 'the report is off');
  assert.deepEqual(zoneSent(group.sent), [], 'no zone in the facts: not a seat card');
});
test("on a group's card only what the harness signed for that card is taken (#1065)", () => {
  const shown = (u) => unescape(loadCard([u], { ...asYuki, page: KEYED_GROUP, crypto: true }).text());
  assert.ok(shown(titled('the harness said so')).includes('the harness said so'), 'signed for this card');
  for (const [why, u] of [
    ['unsigned', asIs(titled('a member said so'))],
    ['by another key', asIs(signUpdate(titled('a member said so'), 5, CARD_A, OTHER_KEY))],
    ['for another card', asIs(signUpdate(titled('a member said so'), 5, CARD_B))],
    ['with no card id', asIs(signUpdate(titled('a member said so'), 5, ''))],
  ]) {
    assert.ok(!shown(u).includes('a member said so'), why);
  }
  const changed = signUpdate(titled('the harness said so'), 5, CARD_A);
  changed.rows[0].title = 'a member said so';
  assert.ok(!shown(asIs(changed)).includes('a member said so'), 'changed after it was signed');
  const fraction = signUpdate(titled('the harness said so'), 5, CARD_A);
  fraction.rows[0].updatedAt = 1.5;
  assert.ok(!shown(asIs(fraction)).includes('the harness said so'), 'a number the harness never signs');
});
test("a member's replaced, version stamp, refusal, envoy notes and own-kind facts are not taken (#1065)", () => {
  const run = loadCard([
    titled('still the board'),
    asIs(facts([], { ...YUKI, replaced: true })),
    asIs(facts([], { ...YUKI, v: 999 })),
    asIs({ type: 'refused', to: 'yuki', row: 't1', text: 'a member refused it' }),
    asIs({ type: 'envoyNotes', agent: 'j1', notes: [{ name: 'forged' }] }),
    asIs({ type: 'envoyNote', agent: 'j1', name: 'forged', text: 'a forged note' }),
    asIs({ kind: 'schedule.delete', type: 'facts', v: 7, rows: [row('t9', { title: 'past the kind branches' })], ...YUKI }),
  ], { ...asYuki, page: KEYED_GROUP, crypto: true });
  const t = unescape(run.text());
  assert.ok(t.includes('still the board'), t);
  for (const forged of ['This copy stopped updating.', 'a member refused it', 'past the kind branches']) {
    assert.ok(!t.includes(forged), forged + ': ' + t);
  }
  assert.equal(run.ev('OUTDATED'), false);
  assert.ok(!payloads(run.sent).some((p) => p.type === 'version_mismatch'), 'no mismatch reported');
  assert.equal(run.ev('ENVOY_NOTES.size'), 0);
});
test("the card's own kinds of send are taken unsigned, and only without a type (#1065)", () => {
  const run = loadCard([facts([], yukisSeat)], { ...asYuki, page: keyed(html), crypto: true });
  run.arrive(asIs({ v: 1, kind: 'agentconfig.ask_soul', agent: 'j1' }));
  assert.ok(run.ev('ACS.askedSoul.j1 > 0'), 'its own ask, from its other device');
  run.arrive(asIs({ v: 1, kind: 'agentconfig.soul', agent: 'j2', text: 'forged soul' }));
  assert.equal(run.ev('ACS.souls.j2'), undefined, "the harness's answer, unsigned");
});
test("an answer that arrives behind a newer facts is taken; nothing signed is taken twice; an older facts is not (#1065; deploy)", () => {
  const f6 = signUpdate(titled('board six'), 6, CARD_A);
  const r5 = signUpdate({ type: 'refused', to: 'yuki', row: 't1', text: 'refused, said late' }, 5, CARD_A);
  // Taken as a card whose replay is done takes them: a refusal replayed with
  // no tap of its own waiting isn't shown (#1532, B16).
  const run = loadCard([asIs(f6), asIs(r5)], { ...asYuki, page: KEYED_GROUP, crypto: true, instrument: 'REPLAYED = true;' });
  let t = unescape(run.text());
  assert.ok(t.includes('board six') && t.includes('refused, said late'), t);
  run.arrive(asIs(signUpdate(titled('board four'), 4, CARD_A)));
  t = unescape(run.text());
  assert.ok(t.includes('board six') && !t.includes('board four'), 'an older facts: ' + t);
  // The row moves on, which clears its refusal; the refusal again is a replay.
  run.arrive(asIs(signUpdate(facts([row('t1', { title: 'board seven', state: 'claimed' })], YUKI), 7, CARD_A)));
  run.arrive(asIs(r5));
  t = unescape(run.text());
  assert.ok(t.includes('board seven') && !t.includes('refused, said late'), 'the refusal again: ' + t);
  run.arrive(asIs(f6));
  assert.ok(unescape(run.text()).includes('board seven'), 'the facts again');
});
test("a reopened card holds what it took, and not a forged facts that came after (#1065)", () => {
  const storage = new Map();
  const replay = [titled('the real board'), asIs(facts([row('t9', { title: 'a forged board' })], YUKI))];
  loadCard(replay, { ...asYuki, page: KEYED_GROUP, storage, crypto: true, echo: false }).text();
  const kept = JSON.parse(storage.get('vilago.board.history'));
  assert.equal(kept.updates.filter((u) => u.payload.type === 'facts').length, 1, 'only the real facts kept');
  assert.equal(kept.newest.facts, 1001);
  const again = loadCard(replay, { ...asYuki, page: KEYED_GROUP, storage, crypto: true, echo: false });
  assert.ok(again.listenedFrom() > 0, 'from its copy');
  const t = unescape(again.text());
  assert.ok(t.includes('the real board') && !t.includes('a forged board'), t);
  // What it had taken is known again: the same facts posted once more is old.
  again.arrive(asIs(signUpdate(titled('the real board, again'), 1001, CARD_A)));
  assert.ok(!unescape(again.text()).includes('again'), 'a replay after reopening');
});
test("a replay checks only the newest of its facts, and not a refusal nothing waits for (#1065; deploy; #2221)", () => {
  const replay = Array.from({ length: 30 }, (_, i) => titled('version ' + i));
  replay.push({ type: 'refused', to: 'yuki', row: 't1', text: 'no' });
  const run = loadCard(replay, {
    ...asYuki, page: KEYED_GROUP, crypto: true,
    instrument: 'var CHECKS = 0; const realSays = naclSays; naclSays = (m, s) => { CHECKS += 1; return realSays(m, s); };',
  });
  const t = unescape(run.text());
  assert.ok(t.includes('version 29') && !t.includes('version 28'), t);
  assert.equal(run.ev('CHECKS'), 1, 'the newest facts; the refusal is let go unread');
});
test("a forged facts behind a real one costs one failed check, and the real one is taken (#1065; deploy)", () => {
  const real = asIs(signUpdate(titled('real six'), 6, CARD_A));
  const forged = asIs(signUpdate(titled('forged seven'), 7, CARD_A, OTHER_KEY));
  const run = loadCard([real, forged], { ...asYuki, page: KEYED_GROUP, crypto: true, instrument: COUNTING });
  const t = unescape(run.text());
  assert.ok(t.includes('real six') && !t.includes('forged seven'), t);
  assert.equal(run.ev('CHECKS'), 2);
  assert.equal(run.ev('NEWEST.facts'), 6);
  const many = Array.from({ length: 30 }, (_, i) => titled('version ' + i));
  many.push(asIs(signUpdate(titled('forged newest'), 5000, CARD_A, OTHER_KEY)));
  const big = loadCard(many, { ...asYuki, page: KEYED_GROUP, crypto: true, instrument: COUNTING });
  const b = unescape(big.text());
  assert.ok(b.includes('version 29') && !b.includes('version 28') && !b.includes('forged newest'), b);
  assert.equal(big.ev('CHECKS'), 2, 'the forgery, then the newest real one');
  assert.equal(big.ev('APPLIED'), 1, 'a facts let go is never applied');
});
test("an answer let go from what the card has seen is not taken again (#1247's review)", () => {
  const storage = new Map();
  const refusal = (n, text) => asIs(signUpdate({ type: 'refused', to: 'yuki', row: 't1', text }, n, CARD_A));
  const replay = [asIs(signUpdate(titled('the board'), 10, CARD_A))];
  for (let n = 11; n <= 15; n++) replay.push(refusal(n, 'answer ' + n));
  // Taken as a card whose replay is done takes them (#1532, B16).
  const run = loadCard(replay, { ...asYuki, page: KEYED_GROUP, storage, crypto: true, echo: false, instrument: 'SEEN_MAX = 3; REPLAYED = true;' });
  assert.ok(unescape(run.text()).includes('answer 15'));
  assert.equal(run.ev('SEEN_FLOOR'), 12);
  // The row moves on, which clears its refusal; the evicted answers again.
  run.arrive(asIs(signUpdate(facts([row('t1', { title: 'the board', state: 'claimed' })], YUKI), 20, CARD_A)));
  run.arrive(refusal(11, 'answer 11'));
  run.arrive(refusal(12, 'answer 12'));
  let t = unescape(run.text());
  assert.ok(!t.includes('answer 11') && !t.includes('answer 12'), t);
  // Kept with the history: a reopened card refuses them too.
  const again = loadCard([...replay, asIs(signUpdate(facts([row('t1', { title: 'the board', state: 'claimed' })], YUKI), 20, CARD_A))],
    { ...asYuki, page: KEYED_GROUP, storage, crypto: true, echo: false, instrument: 'SEEN_MAX = 3; REPLAYED = true;' });
  assert.equal(again.ev('SEEN_FLOOR'), 12);
  again.arrive(refusal(11, 'answer 11'));
  t = unescape(again.text());
  assert.ok(!t.includes('answer 11'), t);
});
test("the Agent Config facts of a replay are decided as the board's are: the newest checked, a forged newest refused (#1247's review)", () => {
  const ac = (n, name, by = GOLDEN) => {
    const f = clone(EX.facts);
    f.agents[0].name = name;
    return asIs(signUpdate(f, n, CARD_A, by));
  };
  const replay = [facts([], yukisSeat)];
  for (let n = 100; n < 120; n++) replay.push(ac(n, 'name ' + n));
  replay.push(ac(500, 'forged name', OTHER_KEY));
  const counting = COUNTING + 'var AC_APPLIED = 0; const realAc = onAgentConfig; onAgentConfig = (p, s) => { if (p.kind === "agentconfig.facts") AC_APPLIED += 1; return realAc(p, s); };';
  const run = loadCard(replay, { ...asYuki, page: withCard(BUILT_PAGE, CARD_A), crypto: true, instrument: counting });
  run.text();
  assert.equal(run.ev('AGENTS.agents[0].name'), 'name 119');
  assert.equal(run.ev('AC_APPLIED'), 1, 'one Agent Config facts applied');
  assert.equal(run.ev('CHECKS'), 3, "the board's facts, the forgery, the newest real one");
});
test("an old real facts a member posts again behind a newer one loses to it (#1065)", () => {
  const six = asIs(signUpdate(titled('board six'), 6, CARD_A));
  const three = asIs(signUpdate(titled('board three'), 3, CARD_A));
  const run = loadCard([six, three], { ...asYuki, page: KEYED_GROUP, crypto: true, instrument: COUNTING });
  const t = unescape(run.text());
  assert.ok(t.includes('board six') && !t.includes('board three'), t);
  assert.equal(run.ev('CHECKS'), 1);
});
test("with WebCrypto a forged facts behind a real one is refused, and the real one taken (#1065)", async () => {
  const real = asIs(signUpdate(facts([row('t1', { title: 'real six' })], yukisSeat), 6, CARD_A));
  const forged = asIs(signUpdate(facts([row('t1', { title: 'forged seven' })], yukisSeat), 7, CARD_A, OTHER_KEY));
  const run = loadCard([real, forged], { ...asYuki, page: keyed(html), crypto: true, subtle: true });
  await run.settle();
  const t = unescape(run.text());
  assert.ok(t.includes('real six') && !t.includes('forged seven'), t);
});
test("with WebCrypto the replay is checked in order before the card asks for its lists, and says how it checks (#1065)", async () => {
  const replay = [facts([row('t1', { title: 'first' })], yukisSeat), facts([row('t1', { title: 'first' }), row('t2', { title: 'checked in order' })], yukisSeat)];
  const run = loadCard(replay, { ...asYuki, page: keyed(html), crypto: true, subtle: true, resolves: true });
  assert.ok(!unescape(run.text()).includes('first'), 'not taken before it is checked');
  await run.settle();
  await new Promise((r) => setImmediate(r));
  const t = unescape(run.text());
  assert.ok(t.includes('first') && t.includes('checked in order'), t);
  assert.equal(payloads(run.sent).find((p) => p.type === 'opened').checks, 'webcrypto-capped');
  run.arrive(asIs(signUpdate(facts([row('t1', { title: 'forged' })], yukisSeat), 9, CARD_A, OTHER_KEY)));
  await run.settle();
  assert.ok(!unescape(run.text()).includes('forged'), 'WebCrypto refuses another key');
  const nacl = loadCard(replay, { ...asYuki, page: keyed(html), crypto: true, resolves: true });
  await new Promise((r) => setImmediate(r));
  assert.equal(payloads(nacl.sent).find((p) => p.type === 'opened').checks, 'tweetnacl');
});
test("a card built with no key takes every update, as before (#1065)", () => {
  const t = unescape(loadCard([facts([row('t1', { title: 'no key to check' })], YUKI)], { ...asYuki, page: GROUP_HTML }).text());
  assert.ok(t.includes('no key to check'), t);
});
test("what the harness signs, the card checks alike: the harness's own samples (#1065)", () => {
  const fx = JSON.parse(readFileSync(path.join(here, 'fixtures/signed-updates.json'), 'utf8'));
  assert.ok(fx.samples.length >= 5);
  for (const s of fx.samples) {
    const run = loadCard([], { page: withCard(keyed(GROUP_HTML).replace(CARD_A, ''), s.card), crypto: true });
    const literal = JSON.stringify(s.payload);
    assert.equal(run.ev('canonSigned(' + literal + ', "sig")'), s.canonical, literal);
    assert.equal(run.ev('verdict(' + literal + ')'), true, literal);
    const later = clone(s.payload);
    later.sig.n += 1;
    assert.equal(run.ev('verdict(' + JSON.stringify(later) + ')'), false, 'another n');
  }
});
// **Nor the old key card's two asks** (#1577): nothing sends them since the
// key card went (#805, #1583), and nothing takes them unsigned any more.
// Setup's own `keycard.list_models` still is.
test("the old key card's asks are not taken unsigned", () => {
  const run = loadCard([], { page: KEYED_GROUP, crypto: true });
  for (const kind of ['keycard.request_fresh', 'keycard.report_unavailable']) {
    assert.equal(run.ev('verdict(' + JSON.stringify({ v: 1, kind }) + ')'), false, kind);
  }
  assert.equal(run.ev('verdict(' + JSON.stringify({ v: 1, kind: 'keycard.list_models' }) + ')'), true);
});
test("the kinds the card takes back unsigned are the kinds it sends (#1065)", () => {
  const written = new Set([...GROUP_HTML.matchAll(/kind: *["']([a-z]+(?:\.[a-z_]+)+)["']/g)].map((m) => m[1]));
  for (const m of GROUP_HTML.matchAll(/<\$\{PebbleButton\} act="([a-z]+)"/g)) written.add('pebble.' + m[1]);
  for (const m of GROUP_HTML.matchAll(/pebbleSend\("(pebble\.[a-z_]+)"/g)) written.add(m[1]);
  const own = loadCard([], { page: KEYED_GROUP, crypto: true }).ev('[...OWN_KINDS]');
  assert.deepEqual([...own].sort(), [...written].sort());
});

// **A newer card, on demand** (#1741; Yuki, 17 Nov): facts naming a newer
// card, with this card's stamp, draw as before, and one quiet line under the
// footer offers it; its Update sends `update` once. Its own name, an older
// one or none shows no line, nor does a visitor's card, a replaced one, or an
// outdated one, which still reports itself.
test('facts naming a newer card draw as before, with an Update line that asks once', () => {
  const [, major, minor] = /<title>Vilago v(\d+)\.(\d+)<\/title>/.exec(html);
  const newer = 'Vilago v' + major + '.' + (Number(minor) + 1);
  const run = loadCard([facts([row('t1')], { app: newer })]);
  assert.ok(run.text().includes('id="row-t1"'), 'drawn as before');
  let line = run.el('newer').innerHTML;
  assert.ok(line.includes('A newer Vilago app is available: ') && line.includes('data-update-card="1"'), line);
  assert.equal(run.sent.length, 0, 'nothing sent unasked');
  run.el('newer').querySelectorAll('[data-update-card]')[0].onclick();
  assert.deepEqual(payloads(run.sent), [{ type: 'update' }]);
  line = run.el('newer').innerHTML;
  assert.ok(line.includes('Updating: the new Vilago app arrives in this chat.') && !line.includes('data-update-card'), line);
  run.arrive(facts([row('t1')], { app: newer }));
  assert.equal(payloads(run.sent).filter((p) => p.type === 'update').length, 1, 'once');
  // **The restart** (#2143): the name is "Vilago v0.01", so a Board card's
  // number, 1.74, which the harness tells the cards that came before, is
  // nothing to this one, which reads only a Vilago name.
  for (const app of ['Vilago v' + major + '.' + minor, 'Board v0.01', 'Board v1.74',
    'Board v1.75 is now Vilago v' + major + '.' + minor, undefined]) {
    const r = loadCard([facts([row('t1')], app ? { app } : {})]);
    assert.equal(r.el('newer').innerHTML, '', String(app));
  }
  const visitors = loadCard([facts([row('t1')], { app: newer, visitorAddrs: ['somebody-s-hash'] })]);
  assert.equal(visitors.el('newer').innerHTML, '', 'never to a visitor');
  const replaced = loadCard([facts([row('t1')], { app: newer }), REPLACED]);
  assert.equal(replaced.el('newer').innerHTML, '', 'not on a replaced card');
  const outdated = loadCard([facts([row('t1')], { app: newer, v: 99 })]);
  assert.equal(outdated.el('newer').innerHTML, '', 'nor an outdated one');
  assert.deepEqual(payloads(outdated.sent), [{ type: 'version_mismatch', appVersion: 51, serverVersion: 99 }],
    'which still reports itself');
});
// **A kind of update this card doesn't know is ignored** (#1741): a newer
// harness may send one, and an older card keeps working.
test('a kind of update this card does not know is ignored', () => {
  const run = loadCard([facts([row('t1')])]);
  run.arrive({ type: 'from_a_newer_harness', rows: [row('t9')] });
  run.arrive({ v: 1, kind: 'newer.kind', agent: 'j1' });
  const t = run.text();
  assert.ok(t.includes('id="row-t1"') && !t.includes('id="row-t9"'), t);
  assert.equal(run.sent.length, 0);
  assert.equal(run.ev('OUTDATED'), false);
});
