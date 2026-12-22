// The tasks app's tests for app/parts/54-history.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { REPLACED, unescape, signUpdate, asIs } from './harness.mjs';
import { loadCard, row, facts, giving } from './harness.mjs';
import { asYuki, tap, go, type } from './harness.mjs';
import { answer, bundleUpdate, opened, setupCard } from './harness.mjs';
import { requests, submits, submitKey, GMAIL_PW, toGmailPaste, HEX } from './harness.mjs';
import { typeGmail, shows, WED, utcSeat } from './harness.mjs';
import { mineAt, typed, reopen, COPY_KEY } from './harness.mjs';
import { SEAT_HISTORY, noEcho, copyScreens, SOULS_HISTORY } from './harness.mjs';
import { PICTURE, RULES_HISTORY, CARD_A, KEYED_GROUP } from './harness.mjs';
import { titled } from './harness.mjs';
// **Board card history** (#1042).
test('the test webxdc replays only what is after the serial the card asks from', () => {
  const run = loadCard([facts([row('t1')]), facts([row('t2')])]);
  assert.equal(run.listenedFrom(), 0, 'with nothing kept, the card asks from 0');
  assert.ok(run.text().includes('id="row-t2"'));
});
test('a reopened card folds its copy, then only what is newer', () => {
  const storage = new Map();
  const first = [facts([mineAt('t1', { title: 'call the bank' })], utcSeat)];
  reopen(first, storage).text();
  assert.ok(storage.has(COPY_KEY), 'a copy is kept');
  const later = [...first, facts([mineAt('t1', { title: 'call the bank' }), mineAt('t2', { title: 'buy milk' })], utcSeat)];
  const b = reopen(later, storage);
  assert.equal(b.listenedFrom(), 1, 'it asks only for what came after its copy');
  const t = b.text();
  assert.ok(t.includes('call the bank') && t.includes('buy milk'), t);
  assert.equal(t, reopen(later, null).text(), 'the same screen as a full replay');
});
test("a bad copy, another version's, or storage that throws gives a full replay", () => {
  const rows = [facts([mineAt('t1', { title: 'call the bank' })], utcSeat)];
  for (const bad of ['not json', JSON.stringify({ v: 1, card: 29, serial: 5, updates: [] }), JSON.stringify({ v: 2 })]) {
    const storage = new Map([[COPY_KEY, bad]]);
    const run = reopen(rows, storage);
    assert.equal(run.listenedFrom(), 0, bad);
    assert.ok(run.text().includes('call the bank'), bad);
  }
  const throwing = { getItem() { throw new Error('blocked'); }, setItem() { throw new Error('full'); }, removeItem() { throw new Error('blocked'); } };
  const run = loadCard(rows, { ...asYuki, now: WED, storageImpl: throwing });
  assert.equal(run.listenedFrom(), 0);
  assert.ok(run.text().includes('call the bank'));
});
test('a card from its copy is the card a full replay draws', () => {
  const whole = SEAT_HISTORY();
  for (let k = 1; k < whole.length; k++) {
    const storage = new Map();
    reopen(whole.slice(0, k), storage, noEcho).text();
    const resumed = reopen(whole, storage, noEcho);
    assert.deepEqual(copyScreens(resumed), copyScreens(reopen(whole, null, noEcho)), 'kept after ' + k);
  }
});
// **An old refusal stays old** (#1532, B16): a full replay -- a second
// device, its storage cleared, a copy dropped -- shows no refusal the card
// wasn't waiting on, as a card opened from its copy, which keeps none,
// doesn't. The answer to a tap it is still waiting on is shown, replayed or
// not.
test('a refusal in the log is not shown on a full replay', () => {
  const whole = [
    facts([mineAt('t1', { title: 'call the bank' })], utcSeat),
    { type: 'refused', to: 'yuki', row: 't1', text: 'Not this one.' },
  ];
  const storage = new Map();
  reopen(whole, storage, noEcho).text();
  const copied = reopen(whole, storage, noEcho).text();
  const full = reopen(whole, null, noEcho).text();
  assert.ok(!copied.includes('Not this one.'), 'from its copy: ' + copied);
  assert.ok(!full.includes('Not this one.'), 'a full replay: ' + full);
  assert.equal(full, copied, 'the same screen either way');
  const kept = new Map();
  const tapped = reopen(whole.slice(0, 1), kept, noEcho);
  tapped.text();
  tap(tapped, 't1', 'close');
  tapped.text();
  const answered = reopen(whole, kept, noEcho).text();
  assert.ok(answered.includes('Not this one.'), 'the answer to its own tap: ' + answered);
});
test('the copy keeps the newest facts, and no pages, giving answers, refusals or taps', () => {
  const storage = new Map();
  reopen(SEAT_HISTORY(), storage, noEcho).text();
  const copy = JSON.parse(storage.get(COPY_KEY));
  const types = copy.updates.map((u) => u.payload.type || u.payload.kind);
  assert.equal(types.filter((t) => t === 'facts').length, 1, JSON.stringify(types));
  for (const gone of ['giving', 'page', 'act', 'refused']) assert.ok(!types.includes(gone), gone + ': ' + JSON.stringify(types));
  assert.equal(types.filter((t) => t === 'agentconfig.facts').length, 1, JSON.stringify(types));
});
test('a copy over 2 MB is not kept', () => {
  const storage = new Map();
  const big = facts([mineAt('t1', { title: 'call the bank', notes: [{ by: 'yuki', act: 'noted', at: 1, text: 'x'.repeat(2100000) }] })], utcSeat);
  reopen([big], storage, noEcho).text();
  assert.ok(!storage.has(COPY_KEY));
});
// **Over 2 MB, the oldest updates go, and the copy stays** (D5 on #1540):
// dropped whole, it was dropped on every save after, and every open checked
// every signed update again.
test('a copy over 2 MB keeps its newest facts and what it has seen', () => {
  const storage = new Map();
  const result = (n) => asIs(signUpdate({ v: 1, kind: 'schedule.result', request: 'q' + n, id: 'job' + n, ok: true, said: 'x'.repeat(400000) }, n, CARD_A));
  const replay = [asIs(signUpdate(titled('the first board'), 10, CARD_A))];
  for (let n = 11; n <= 16; n++) replay.push(result(n));
  replay.push(asIs(signUpdate(titled('the newest board'), 20, CARD_A)));
  loadCard(replay, { ...asYuki, page: KEYED_GROUP, storage, crypto: true, echo: false }).text();
  assert.ok(storage.has(COPY_KEY), 'a copy is kept');
  const raw = storage.get(COPY_KEY);
  assert.ok(raw.length <= 2000000, String(raw.length));
  const kept = JSON.parse(raw);
  assert.deepEqual(kept.updates.filter((u) => u.payload.type === 'facts').map((u) => u.payload.rows[0].title), ['the newest board']);
  const ids = kept.updates.filter((u) => u.payload.kind === 'schedule.result').map((u) => u.payload.id);
  assert.ok(ids.length > 0 && ids.includes('job16') && !ids.includes('job11'), 'the oldest go first: ' + ids);
  assert.deepEqual([...kept.seen].sort((a, b) => a - b), [11, 12, 13, 14, 15, 16], 'what it has seen');
  assert.equal(kept.newest.facts, 20);
  const again = loadCard(replay, { ...asYuki, page: KEYED_GROUP, storage, crypto: true, echo: false });
  assert.equal(again.listenedFrom(), replay.length, 'it opens from its copy');
  assert.ok(unescape(again.text()).includes('the newest board'));
});
test('each soul, model list, Job and icon is kept once, and the card folds as a full replay folds', () => {
  const whole = SOULS_HISTORY();
  const folded = (run) => [...copyScreens(run), run.ev('JSON.stringify(ACS)'), run.ev('JSON.stringify([...JOBS])')];
  for (let k = 1; k < whole.length; k++) {
    const storage = new Map();
    reopen(whole.slice(0, k), storage, noEcho).text();
    const resumed = reopen(whole, storage, noEcho);
    assert.deepEqual(folded(resumed), folded(reopen(whole, null, noEcho)), 'kept after ' + k);
  }
  const storage = new Map();
  reopen(whole, storage, noEcho).text();
  const kept = JSON.parse(storage.get(COPY_KEY)).updates.map((u) => {
    const q = u.payload;
    return [q.kind || q.type, q.agent || q.provider || '', typeof q.text === 'string' ? q.text[0] : q.request || ''];
  });
  assert.deepEqual(kept, [
    ['agentconfig.facts', '', ''],
    ['agentconfig.job_set', 'j2', ''],
    ['agentconfig.soul', 'j2', 'C'],
    ['agentconfig.soul_set', 'j2', 'E'],
    ['agentconfig.soul_saved', 'j2', ''],
    ['agentconfig.soul_set', 'j2', 'F'],
    ['agentconfig.models', 'openrouter', ''],
    ['agentconfig.job', 'j2', ''],
    ['agentconfig.icon', 'j2', 'r2'],
    ['agentconfig.soul', 'j1', 'G'],
    ['facts', '', ''],
  ]);
});
test('a replaced card opens frozen from its copy', () => {
  const storage = new Map();
  reopen([facts([mineAt('t1')], utcSeat), REPLACED], storage, noEcho).text();
  const again = reopen([], storage, noEcho);
  assert.ok(again.text().includes('This copy stopped updating.'), again.text());
});
// #2272. The mismatch schedules a save. The signed replacement arrives
// before that frame, so the saved facts must match the new replay guard.
test('a replacement before the next paint supersedes “on its way” even after reopening', () => {
  const opts = { page: KEYED_GROUP, storage: new Map(), crypto: true, echo: false };
  const newer = facts([], { v: 99 });
  const run = loadCard([newer], opts);
  run.arrive(REPLACED);
  assert.ok(run.text().includes('This copy stopped updating.'), run.text());
  const again = loadCard([newer, REPLACED], opts);
  assert.ok(again.text().includes('This copy stopped updating.'), again.text());
  assert.equal(again.listenedFrom(), 2, 'the notice itself is kept');
});
// **No typed secret reaches the copy** (#806; #2009). The copy keeps what
// arrived, the sealed submission among it, and some of that is random: the
// request's nonce (hex), the sealed submission's `ct`, `epk` and `nonce`,
// the bundle's key and signature, and the harness's signature on each
// update. A 4-letter piece of the password turns up in those by chance now
// and then (`abcd` in a hex nonce failed a gate), and a chance match looks
// just like a leak. So each random value is taken out first, once it's shown
// to be what it says -- the nonce as 16 hex digits, the sealed parts by
// opening them with the handoff key to the submission, the rest as the
// harness's own -- and every other character of the copy is searched.
const PIECES = GMAIL_PW.split(/[^A-Za-z0-9]+/).filter((x) => x.length >= 4);
const piecesIn = (text) => PIECES.filter((p) => text.includes(p));
const withoutRandom = (copy, randoms) => randoms.reduce((t, r) => t.split(r).join('<random>'), copy);
// The copy after Gmail's password is typed, sealed and sent, and the random
// values in it. `instrument` runs in the page, before the flow opens.
function gmailCopy(instrument = '') {
  const storage = new Map();
  const run = setupCard('#setup-gmail', { storage, instrument });
  toGmailPaste(run);
  typeGmail(run, 'yuki@gmail.com', GMAIL_PW);
  const bundle = bundleUpdate(requests(run)[0].nonce, 'gmail');
  run.arrive(bundle.update);
  run.text();
  submitKey(run);
  run.text();
  const copy = storage.get(COPY_KEY) || '';
  const [req] = requests(run);
  const [sub] = submits(run);
  assert.match(req.nonce, /^[0-9a-f]{16}$/, "the request's nonce is hex");
  assert.deepEqual(opened(sub, bundle.secret), HEX.gmail_plaintext, 'the sealed parts are the password, sealed');
  const sigs = JSON.parse(copy).updates.map((u) => u.payload.sig && u.payload.sig.s).filter((x) => typeof x === 'string');
  assert.ok(sigs.length >= 2, "the harness's signatures: " + sigs.length);
  const randoms = [req.nonce, sub.ct, sub.epk, sub.nonce, bundle.update.handoff_pk, bundle.update.handoff_sig, ...sigs];
  assert.ok(randoms.every((r) => typeof r === 'string' && r.length >= 16 && copy.includes(r)), 'each is in the copy');
  return { copy, randoms };
}
test('no typed secret reaches the copy', () => {
  const { copy, randoms } = gmailCopy();
  assert.ok(copy.includes('handoff.submit'), 'the sealed submission is kept: ' + copy.slice(0, 200));
  assert.deepEqual(piecesIn(withoutRandom(copy, randoms)), [], 'a piece of the password is in the copy');
});
// **A chance match isn't a leak, and a leak is still one** (#2009): with the
// card's random bytes made to spell `abcd`, the request's nonce holds it and
// the copy is still clean; a piece put anywhere else in the copy is found.
test("a piece of the password in the copy's random values is chance, and anywhere else a leak", () => {
  const forced = gmailCopy('crypto.getRandomValues = (a) => { a.fill(0); a[0] = 0xab; a[1] = 0xcd; return a; };');
  assert.ok(forced.copy.includes('"abcd000000000000"'), 'the nonce spells it: ' + forced.copy.slice(0, 300));
  assert.deepEqual(piecesIn(forced.copy), ['abcd'], 'the whole copy has it by chance');
  assert.deepEqual(piecesIn(withoutRandom(forced.copy, forced.randoms)), []);
  const { copy, randoms } = gmailCopy();
  for (const piece of PIECES) {
    const leaked = copy.replace('"kind":"handoff.submit"', '"kind":"handoff.submit","note":"' + piece + '"');
    assert.notEqual(leaked, copy);
    assert.deepEqual(piecesIn(withoutRandom(leaked, randoms)), [piece], piece);
  }
});
// The final review's fixes (#1042 PR 1).
test('a frozen card stays frozen from its copy, whatever came after the freeze', () => {
  for (const freeze of [REPLACED, { type: 'facts', v: 99, rows: [] }]) {
    const storage = new Map();
    reopen([facts([mineAt('t1')], utcSeat), freeze, facts([mineAt('t2', { title: 'buy milk' })], utcSeat)], storage, noEcho).text();
    const again = reopen([], storage, noEcho).text();
    assert.ok(!again.includes('buy milk'), 'nothing after the freeze: ' + again);
  }
});
test('the copy holds what arrived, not what the card made of it since', () => {
  const storage = new Map();
  const run = reopen([facts([mineAt('t1', { title: 'call the bank' })], utcSeat)], storage, noEcho);
  run.text();
  run.ev('ROWS[0].title = "changed on the card"');
  // Saved again by an update of another kind, which leaves the facts kept.
  run.arrive(PICTURE('zz', 'ZZZZ'));
  run.text();
  assert.ok(!storage.get(COPY_KEY).includes('changed on the card'), storage.get(COPY_KEY).slice(0, 300));
});
test('a copy with a broken update in it gives a full replay', () => {
  const rows = [facts([mineAt('t1', { title: 'call the bank' })], utcSeat)];
  for (const bad of [[null], [{ serial: 1 }], [{ serial: 'x', payload: {} }]]) {
    const storage = new Map([[COPY_KEY, JSON.stringify({ v: 1, card: 30, serial: 3, updates: bad })]]);
    const run = reopen(rows, storage, noEcho);
    assert.equal(run.listenedFrom(), 0, JSON.stringify(bad));
    assert.ok(run.text().includes('call the bank'), JSON.stringify(bad));
  }
});
test('every trimming rule draws the card a full replay draws', () => {
  const whole = RULES_HISTORY();
  for (const resolves of [false, true]) {
    for (let k = 1; k < whole.length; k++) {
      const storage = new Map();
      reopen(whole.slice(0, k), storage, { ...noEcho, resolves }).text();
      const resumed = reopen(whole, storage, { ...noEcho, resolves });
      assert.deepEqual(copyScreens(resumed), copyScreens(reopen(whole, null, { ...noEcho, resolves })), 'kept after ' + k + ', resolves ' + resolves);
    }
  }
  const storage = new Map();
  reopen(whole, storage, noEcho).text();
  const kinds = JSON.parse(storage.get(COPY_KEY)).updates.map((u) => u.payload.kind || u.payload.type);
  assert.deepEqual(kinds, ['agentconfig.facts', 'agentconfig.picture_is', 'approval.result', 'agentconfig.picture_is', 'agentconfig.facts', 'schedule.result', 'facts']);
});
