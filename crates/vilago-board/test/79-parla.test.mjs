// **A card in Parla 0.13** (#2221): Parla's `setUpdateListener` resolves at
// once, hands the whole history over afterwards in one synchronous batch,
// keeps no storage between opens and can run without WebCrypto,
// so every signature can cost tweetnacl's 64 ms. The card sat on
// "waiting for the harness…" while one loop checked them all. These run it
// as Parla does (`loadCard`'s `parla`), and as Delta Chat does, on the same
// long history.
import {
  test, assert, loadCard, asIs, facts, row, yukisSeat, asYuki, CARD_A, GOLDEN, keyed, html, EX, clone,
  canonOf, signUpdate, webcrypto, unescape, payloads, openPage, pageOf, go, pontoConn, PARLA_MAX_FRAME, parlaFrame,
} from './harness.mjs';
import { createPrivateKey, sign as edSign } from 'node:crypto';

const PAGE = keyed(html);

// **Signed as the harness signs** (`signUpdate`), but by node's own Ed25519:
// tweetnacl takes as long to sign as to check, and a long history is 2,000
// of them. Ed25519 is deterministic, so the two give the same signature,
// which the first test holds them to.
const KEY = createPrivateKey({
  key: {
    kty: 'OKP', crv: 'Ed25519',
    d: Buffer.from(GOLDEN.secretKey.slice(0, 32)).toString('base64url'),
    x: Buffer.from(GOLDEN.publicKey).toString('base64url'),
  },
  format: 'jwk',
});
function message(p, n) {
  return Buffer.from('vilago board update 1\n' + CARD_A + '\n' + n + '\n' + canonOf(p), 'utf8');
}
function fastSigned(payload, n) {
  const p = clone(payload);
  delete p.sig;
  const msg = message(p, n);
  return { ...p, sig: { n, s: edSign(null, msg, KEY).toString('base64') } };
}

const board = (label) => facts(Array.from({ length: 8 }, (_, r) => row('t' + r, { title: label + ' ' + r })), yukisSeat);
// **A long card's history, as a seat card's is**: mostly the board's facts
// and the Agent Config facts, with answers among them -- pages, refusals,
// whom to give to, Jobs -- the card's own asks, unsigned, and now and then
// an answer only a check can decide. The newest facts last but one, and an
// old refusal of its row after it.
function longHistory(total = 2000) {
  const out = [];
  let n = 0;
  const next = (p) => out.push(asIs(fastSigned(p, ++n)));
  for (let i = 0; out.length < total - 2; i++) {
    const m = i % 20;
    if (m === 12 || m === 13) {
      const f = clone(EX.facts);
      f.agents[0].name = 'name ' + i;
      next(f);
    } else if (m === 14) next({ type: 'page', list: 'mine', rows: [row('old' + i, { title: 'an old page' })], more: false });
    else if (m === 15) next({ type: 'refused', to: 'yuki', row: 't1', text: 'an old refusal ' + i });
    else if (m === 16) next({ type: 'giving', people: [{ id: 'j1', name: 'old giving ' + i }] });
    else if (m === 17) next({ v: 1, kind: 'agentconfig.job', agent: 'j1', title: 'job ' + i, details: 'its details', sha: 's' + i });
    else if (m === 18) out.push(asIs({ v: 1, kind: 'agentconfig.ask_soul', agent: 'j1' }));
    else if (m === 19 && i % 100 === 19) next({ v: 1, kind: 'schedule.result', request: 'r' + i, ok: true, text: 'Deleted.' });
    else next(board('task at ' + i + ':'));
  }
  next(board('final task'));
  next({ type: 'refused', to: 'yuki', row: 't1', text: 'an old refusal at the end' });
  return out;
}

const until = async (cond, ms, what) => {
  const end = Date.now() + ms;
  while (!cond()) {
    if (Date.now() > end) assert.fail(what + ', not within ' + ms + ' ms');
    await new Promise((r) => setTimeout(r, 10));
  }
};
// Each signature the page checks, and how long it took, in ms.
const CHECKING = 'var CHECKS = 0; var CHECK_MS = []; const realSays = naclSays;' +
  'naclSays = (m, s) => { const t = Date.now(); try { return realSays(m, s); } finally { CHECKS += 1; CHECK_MS.push(Date.now() - t); } };';
// **What held the page** (#2221's review): a timer of the test's own, every
// 5 ms, which runs only when the page lets go -- of a slice, or of a chain
// of promises. A check can't be cut short, so a turn may run one check past
// its time; each gap over 200 ms more than its longest check is a stall.
function held(run) {
  const stalls = [];
  let at = Date.now();
  let seen = 0;
  let longest = 0;
  const t = setInterval(() => {
    const now = Date.now();
    const ms = JSON.parse(run.ev('JSON.stringify(CHECK_MS.slice(' + seen + '))'));
    seen += ms.length;
    const gap = now - at;
    longest = Math.max(longest, gap);
    if (gap - Math.max(0, ...ms) > 200) stalls.push({ gap, checks: ms.length });
    at = now;
  }, 5);
  return { stalls, longest: () => longest, stop: () => clearInterval(t) };
}
const parlaOpts = (extra = {}) => ({ ...asYuki, page: PAGE, parla: true, crypto: true, storage: new Map(), ...extra });
const shown = (run) => ['tabs', 'pills', 'list'].map((id) => unescape(run.el(id).innerHTML)).join('\n');

test("the long history is signed as the harness signs it (#2221)", () => {
  const p = board('one');
  assert.deepEqual(fastSigned(p, 7), signUpdate(p, 7, CARD_A));
});

// Tap before the last facts are checked. Only a verified row may open,
// and the replay must not leave an earlier copy on the screen (#2254).
function tapDuringReplay(run) {
  assert.ok(run.ev('queued() && !REPLAYED'));
  go(run, 'row-t1');
  assert.ok(!pageOf(run).includes('final task 1'));
}
const linkedTask = run => run.ev('REPLAYED && BOARD_SEEN') && pageOf(run).includes('final task 1');

test("Delta Chat: a tap during a 2,000-update replay opens the checked row (#2254)", async () => {
  const replay = longHistory();
  replay[0] = asIs(fastSigned(facts([], yukisSeat), 1));
  const opts = { ...asYuki, page: PAGE, crypto: true, storage: new Map() };
  loadCard(replay.slice(0, 1), opts).text();
  const run = loadCard(replay, { ...opts, subtle: true, resolves: true });
  assert.equal(run.listenedFrom(), 1);
  tapDuringReplay(run);
  await until(() => linkedTask(run), 10000, 'linked task');
  assert.doesNotMatch(pageOf(run), /task at /);
});

test("Parla: a 2,000-update card is checked in slices, says how far it has got, and draws within 10 s (#2221)", async () => {
  const replay = longHistory(2000);
  assert.equal(replay.length, 2000);
  let skew = 0;
  const t0 = Date.now();
  // The page's clock runs 20 s ahead once it is open, so it says what it is doing.
  const run = loadCard(replay, parlaOpts({ now: () => Date.now() + skew, instrument: CHECKING }));
  const h = held(run);
  skew = 20000;
  try {
    await until(() => /Still checking 2,000 updates \([\d,]+ done\)…/.test(unescape(run.el('list').textContent)), 10000,
      'the progress line');
    tapDuringReplay(run);
    await until(() => linkedTask(run), 10000, 'linked task');
  } finally {
    h.stop();
  }
  const took = Date.now() - t0;
  await new Promise((r) => setTimeout(r, 100));
  const t = shown(run);
  assert.ok(t.includes('final task 1') && !t.includes('task at '), t);
  assert.ok(took < 10000, 'drawn in ' + took + ' ms');
  assert.deepEqual(h.stalls, [], 'the page held for over 200 ms');
  console.log('# parla 2000: drawn in ' + took + ' ms, ' + run.ev('CHECKS') + ' checks, held at most ' + h.longest() + ' ms');
});

test("Parla: the card asks for its lists once, after the replay, and reads no old answer as a new one (#2221)", async () => {
  const run = loadCard(longHistory(400), parlaOpts());
  await until(() => run.ev('REPLAYED') && run.ev('BOARD_SEEN'), 10000, 'the board');
  await new Promise((r) => setTimeout(r, 100));
  const opened = payloads(run.sent).filter((p) => p.type === 'opened');
  assert.equal(opened.length, 1);
  assert.equal(opened[0].checks, 'tweetnacl');
  assert.equal(opened[0].none, undefined);
  assert.equal(opened[0].board.accepted, 1);
  assert.equal(opened[0].agentconfig.accepted, 1);
  assert.equal(run.ev('PAGES.size'), 0, 'no old page');
  assert.equal(run.ev('GIVING'), null, 'no old answer of whom to give to');
  assert.ok(!shown(run).includes('an old refusal'), shown(run));
});

test("Parla and Delta Chat draw the same board from the same history (#2221)", async () => {
  const replay = longHistory(400);
  const dc = loadCard(replay, { ...asYuki, page: PAGE, crypto: true, subtle: true, resolves: true, storage: new Map() });
  await until(() => dc.ev('REPLAYED'), 10000, "Delta Chat's replay");
  const parla = loadCard(replay, parlaOpts());
  await until(() => parla.ev('REPLAYED') && parla.ev('BOARD_SEEN'), 10000, "Parla's replay");
  await new Promise((r) => setTimeout(r, 100));
  const d = (dc.text(), shown(dc));
  assert.ok(d.includes('final task 1'), d);
  assert.equal(shown(parla), d);
  const state = 'JSON.stringify([AGENTS && AGENTS.agents[0].name, [...JOBS], [...PAGES], GIVING, [...REFUSED]])';
  assert.equal(parla.ev(state), dc.ev(state));
});

test("a card nothing reaches says so after 15 s, and an empty Parla replay asks for its lists (#2221)", async () => {
  let clock = 1800000000000;
  const run = loadCard([], { ...asYuki, page: PAGE, crypto: true, resolves: true, now: () => clock });
  assert.ok(!unescape(run.text()).includes('No board updates'), 'not before');
  clock += 15000;
  for (const t of run.timers.filter((x) => x.ms === 15000)) t.f();
  const t = unescape(run.text());
  assert.ok(t.includes('No board updates from your agents reached this app.') && t.includes('If this stays') && t.includes('try Delta Chat'), t);
  // Under Parla, nothing at all comes: the card still asks, once, after a quiet second.
  const parla = loadCard([], parlaOpts());
  await until(() => payloads(parla.sent).some((p) => p.type === 'opened'), 3000, 'the ask');
  const empty = { arrived: 0, checked: 0, failed: 0, accepted: 0 };
  assert.deepEqual(payloads(parla.sent).filter((p) => p.type === 'opened'), [{
    type: 'opened', none: true, boardRev: 0, configRev: 0, checks: 'tweetnacl', board: empty, agentconfig: empty,
    asks: { sent: 0, failed: 0 }, openFailed: 0, largeNacl: 0,
  }]);
});

test("an error while the card starts is shown on it, not only in the console (#2221)", () => {
  const run = loadCard([], { ...asYuki, page: PAGE, crypto: true });
  run.fire('error', { error: new Error('something broke') });
  assert.ok(unescape(run.el('list').textContent).includes('something broke'), run.el('list').textContent);
  const other = loadCard([], { ...asYuki, page: PAGE, crypto: true });
  other.fire('unhandledrejection', { reason: new Error('a promise broke') });
  assert.ok(unescape(other.el('list').textContent).includes('a promise broke'), other.el('list').textContent);
  // Once the board is drawn, it stays: the console has the error, as before.
  const drawn = loadCard([board('drawn')], { ...asYuki, page: PAGE, crypto: true });
  drawn.text();
  drawn.fire('error', { error: new Error('later') });
  assert.ok(unescape(drawn.text()).includes('drawn 1') && !unescape(drawn.text()).includes('later'));
});

test("a signed update a replay lets go unread costs no check, and is refused when posted again (#2221)", () => {
  const counting = 'var CHECKS = 0; const realSays = naclSays; naclSays = (m, s) => { CHECKS += 1; return realSays(m, s); };';
  const refusal = fastSigned({ type: 'refused', to: 'yuki', row: 't1', text: 'an old refusal' }, 5);
  const page = fastSigned({ type: 'page', list: 'mine', rows: [row('old', { title: 'an old page' })], more: false }, 6);
  const run = loadCard([asIs(fastSigned(board('the board'), 4)), asIs(refusal), asIs(page)],
    { ...asYuki, page: PAGE, crypto: true, instrument: counting });
  assert.ok(unescape(run.text()).includes('the board 1'));
  assert.equal(run.ev('CHECKS'), 1, 'the facts alone');
  // The replay done, the same refusal posted again is an old one.
  run.ev('REPLAYED = true;');
  run.arrive(asIs(refusal));
  assert.ok(!unescape(run.text()).includes('an old refusal'), 'posted again');
  // A forgery let go with the `n` the harness will use next keeps nothing out:
  // the real update with that `n` is still taken.
  const forged = { type: 'refused', to: 'yuki', row: 't1', text: 'forged', sig: { n: 9, s: refusal.sig.s } };
  const run2 = loadCard([asIs(fastSigned(board('the board'), 4)), asIs(forged)], { ...asYuki, page: PAGE, crypto: true });
  assert.ok(!unescape(run2.text()).includes('forged'));
  run2.ev('REPLAYED = true;');
  run2.arrive(asIs(fastSigned({ type: 'refused', to: 'yuki', row: 't1', text: 'the real refusal' }, 9)));
  assert.ok(unescape(run2.text()).includes('the real refusal'), run2.text());
});

test("an update that throws while the queue is checked doesn't stop the rest (#2221)", async () => {
  const instrument = 'const realApply = applyUpdate; applyUpdate = (u) => { if (u.payload && u.payload.request === "boom") throw new Error("it broke"); return realApply(u); };';
  const run = loadCard([], { ...asYuki, page: PAGE, crypto: true, instrument });
  // Both at once, as a replay hands them over, then a slice of the queue.
  const thrower = fastSigned({ v: 1, kind: 'schedule.result', request: 'boom', ok: true }, 1);
  run.ev('onUpdate(' + JSON.stringify({ payload: thrower, serial: 1 }) + '); onUpdate(' + JSON.stringify({ payload: fastSigned(board('after it'), 2), serial: 2 }) + ');');
  assert.throws(() => run.ev('pump()'), /it broke/);
  // The next slice, in its turn: the board after it is taken.
  for (const t of run.timers.filter((x) => x.ms === 0)) t.f();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(run.ev('BOARD_SEEN'), true, 'the rest went on');
  assert.ok(unescape(run.text()).includes('after it 1'), run.text());
});

test("Parla-like, with WebCrypto but no Ed25519: the checks still let the page go (#2221's review)", async () => {
  const run = loadCard(longHistory(1000), parlaOpts({ subtle: 'no-ed25519', instrument: CHECKING }));
  const h = held(run);
  try {
    await until(() => run.ev('REPLAYED') && run.ev('BOARD_SEEN'), 15000, 'the board');
  } finally {
    h.stop();
  }
  await new Promise((r) => setTimeout(r, 100));
  assert.ok(shown(run).includes('final task 1'), shown(run));
  assert.equal(run.ev('CHECKS_WITH'), 'tweetnacl');
  assert.ok(run.ev('CHECKS') > 5, 'checked ' + run.ev('CHECKS'));
  assert.deepEqual(h.stalls, [], 'the page held for over 200 ms');
  console.log('# no Ed25519, 1000: ' + run.ev('CHECKS') + ' checks, held at most ' + h.longest() + ' ms');
});

test("Parla: a history slower to come than the quiet wait is still read as the replay (#2221's review)", async () => {
  const run = loadCard(longHistory(200), parlaOpts({ parlaDelay: 1700 }));
  // The quiet wait passes with nothing come, and the card asks.
  await until(() => payloads(run.sent).some((p) => p.type === 'opened'), 3000, 'the ask');
  assert.equal(run.ev('ARRIVED'), 1, 'only the echo of its ask');
  await until(() => run.ev('ARRIVED') > 1 && run.ev('REPLAYED') && run.ev('BOARD_SEEN'), 10000, 'the board');
  await new Promise((r) => setTimeout(r, 100));
  assert.ok(shown(run).includes('final task 1'), shown(run));
  assert.ok(!shown(run).includes('an old refusal'), shown(run));
  assert.equal(run.ev('PAGES.size'), 0, 'no old page');
  assert.equal(run.ev('GIVING'), null, 'no old answer of whom to give to');
});

test("an update let go unread keeps out its own copy, whatever else comes with its n (#2221's review)", () => {
  const refusal = fastSigned({ type: 'refused', to: 'yuki', row: 't1', text: 'the real refusal' }, 5);
  // Let go after it, with its `n` and another signature: a forgery's mark is
  // added, not put in its place.
  const forged = { type: 'refused', to: 'yuki', row: 't1', text: 'forged', sig: { n: 5, s: fastSigned(board('x'), 5).sig.s } };
  const run = loadCard([asIs(fastSigned(board('the board'), 4)), asIs(refusal), asIs(forged)],
    { ...asYuki, page: PAGE, crypto: true });
  assert.ok(unescape(run.text()).includes('the board 1'));
  run.ev('REPLAYED = true;');
  run.arrive(asIs(refusal));
  assert.ok(!unescape(run.text()).includes('the real refusal'), 'posted again');
  // The same mark, kept in the card's copy, across a reopen.
  const storage = new Map();
  const first = loadCard([asIs(fastSigned(board('the board'), 4)), asIs(refusal)], { ...asYuki, page: PAGE, crypto: true, storage });
  first.text();
  first.ev('saveHistory()');
  const again = loadCard([asIs(fastSigned(board('the board'), 4)), asIs(refusal)], { ...asYuki, page: PAGE, crypto: true, storage });
  again.ev('REPLAYED = true;');
  again.arrive(asIs(refusal));
  assert.ok(!unescape(again.text()).includes('the real refusal'), 'posted again, after a reopen');
});

test("a forgery let go with a real signature on another payload keeps nothing out (#2221's review)", () => {
  const real = fastSigned({ type: 'refused', to: 'yuki', row: 't1', text: 'the real refusal' }, 9);
  const forged = { type: 'refused', to: 'yuki', row: 't1', text: 'forged', sig: { ...real.sig } };
  const run = loadCard([asIs(fastSigned(board('the board'), 4)), asIs(forged)], { ...asYuki, page: PAGE, crypto: true });
  assert.ok(!unescape(run.text()).includes('forged'));
  run.ev('REPLAYED = true;');
  run.arrive(asIs(real));
  assert.ok(unescape(run.text()).includes('the real refusal'), run.text());
});

test("an older Job a replay let go is refused when posted again, as one taken is (#2221's review)", () => {
  const job = (n, title) => fastSigned({ v: 1, kind: 'agentconfig.job', agent: 'j1', title, details: 'its details', sha: 's' + n }, n);
  const older = job(10, 'the older job');
  const run = loadCard([asIs(fastSigned(board('the board'), 4)), asIs(older), asIs(job(11, 'the newer job'))],
    { ...asYuki, page: PAGE, crypto: true });
  run.text();
  const jobs = () => run.ev('JSON.stringify([...JOBS])');
  assert.ok(jobs().includes('the newer job') && !jobs().includes('the older job'), jobs());
  run.ev('REPLAYED = true;');
  run.arrive(asIs(older));
  run.text();
  assert.ok(jobs().includes('the newer job') && !jobs().includes('the older job'), 'posted again: ' + jobs());
});

// **L, the order of Ed25519's group**, little-endian. S and S + L check the
// same in tweetnacl, which takes S as it comes; WebCrypto refuses S ≥ L.
const ORDER = Buffer.from('edd3f55c1a631258d69cf7a2def9de1400000000000000000000000000000010', 'hex');
function plusOrder(s) {
  const b = Buffer.from(s, 'base64');
  let carry = 0;
  for (let i = 0; i < 32; i++) {
    const t = b[32 + i] + ORDER[i] + carry;
    b[32 + i] = t & 0xff;
    carry = t >> 8;
  }
  return b.toString('base64');
}

test("a refusal let go unread is refused when posted again with its signature written another way (#2221's review)", () => {
  const refusal = fastSigned({ type: 'refused', to: 'yuki', row: 't1', text: 'the real refusal' }, 5);
  const run = loadCard([asIs(fastSigned(board('the board'), 4)), asIs(refusal)], { ...asYuki, page: PAGE, crypto: true });
  assert.ok(unescape(run.text()).includes('the board 1'));
  run.ev('REPLAYED = true;');
  // The same 64 bytes in base64 without its padding, and with a space in it.
  const s = refusal.sig.s;
  assert.ok(s.endsWith('=='), s);
  run.arrive(asIs({ ...refusal, sig: { n: 5, s: s.replace(/=+$/, '') } }));
  assert.ok(!unescape(run.text()).includes('the real refusal'), 'without its padding');
  run.arrive(asIs({ ...refusal, sig: { n: 5, s: s.slice(0, 40) + ' ' + s.slice(40) } }));
  assert.ok(!unescape(run.text()).includes('the real refusal'), 'with a space in it');
});

test("a signature whose S is past the group's order is refused, as WebCrypto refuses it (#2221's review)", () => {
  const refusal = fastSigned({ type: 'refused', to: 'yuki', row: 't1', text: 'the real refusal' }, 5);
  const run = loadCard([asIs(fastSigned(board('the board'), 4)), asIs(refusal)], { ...asYuki, page: PAGE, crypto: true });
  assert.ok(unescape(run.text()).includes('the board 1'));
  assert.equal(run.ev('CHECKS_WITH'), 'tweetnacl');
  run.ev('REPLAYED = true;');
  // Let go unread, then posted again with S + L.
  run.arrive(asIs({ ...refusal, sig: { n: 5, s: plusOrder(refusal.sig.s) } }));
  assert.ok(!unescape(run.text()).includes('the real refusal'), 'posted again with S + L');
  // One never seen is no more taken with S + L, and is as it was signed.
  const fresh = fastSigned({ type: 'refused', to: 'yuki', row: 't1', text: 'a new refusal' }, 7);
  run.arrive(asIs({ ...fresh, sig: { n: 7, s: plusOrder(fresh.sig.s) } }));
  assert.ok(!unescape(run.text()).includes('a new refusal'), 'a new one with S + L');
  run.arrive(asIs(fresh));
  assert.ok(unescape(run.text()).includes('a new refusal'), 'as signed: ' + run.text());
});

// **A 20 MB history** (#2221 part F3): a busy seat card's, of 125 KB
// snapshots of 80 rows, as they were before the ended rows went lean, and
// the newest one lean -- half its rows ended, each with its mark.
const RAW = (h) => h.reduce((n, u) => n + Buffer.byteLength(JSON.stringify(u.__asIs), 'utf8'), 0);
const heavy = (label) => facts(Array.from({ length: 80 }, (_, r) => row('t' + r, {
  title: label + ' ' + r,
  notes: [{ by: 'j1', act: 'finished', at: 1790000000, text: ('what ' + label + ' said, at length. ').repeat(40) }],
})), yukisSeat);
const leanBoard = () => facts(Array.from({ length: 80 }, (_, r) => {
  const ended = r >= 40;
  const x = row('t' + r, {
    title: 'final task ' + r,
    ...(ended ? { kind: 'task', state: 'closed', legal: ['reopen', 'note'], linesMore: 2, lean: 'm' + r, updatedAt: 1790000000 + r,
      outcome: { by: 'j1', byName: 'j1', act: 'closed', at: 1790000000 + r } } : {}),
  });
  if (ended) delete x.notes;
  return x;
}), yukisSeat);
function bigHistory(bytes) {
  const out = [];
  let n = 0;
  let raw = 0;
  while (raw < bytes) {
    out.push(asIs(fastSigned(heavy('old board ' + n), ++n)));
    raw += Buffer.byteLength(JSON.stringify(out[out.length - 1].__asIs), 'utf8');
  }
  out.push(asIs(fastSigned(leanBoard(), ++n)));
  return out;
}

test("Parla: a 20 MB history fits its frame, draws, and an ended row opened shows its notes (#2221 part F3)", async () => {
  const replay = bigHistory(20e6);
  const raw = RAW(replay);
  assert.ok(raw > 20e6 && raw < 20.5e6, raw + ' bytes');
  const t0 = Date.now();
  const run = loadCard(replay, parlaOpts());
  await until(() => run.ev('REPLAYED') && run.ev('BOARD_SEEN'), 30000, 'the board');
  await new Promise((r) => setTimeout(r, 100));
  assert.equal(run.parlaClosed(), false, 'Parla kept the app open');
  const t = shown(run);
  assert.ok(t.includes('final task 1') && !t.includes('old board'), t.slice(0, 2000));
  console.log('# parla 20 MB: ' + replay.length + ' updates, ' + raw + ' bytes raw, drawn in ' + (Date.now() - t0) + ' ms');
  // The newest ended row, opened: asked for once, and its notes drawn.
  const page = unescape(openPage(run, 't79'));
  assert.ok(page.includes('Getting the notes…'), page.slice(0, 2000));
  await until(() => payloads(run.sent).some((p) => p.type === 'rowNotes'), 3000, 'the ask');
  assert.deepEqual(payloads(run.sent).filter((p) => p.type === 'rowNotes'), [{ type: 'rowNotes', id: 't79' }]);
  run.arrive(asIs(fastSigned({ type: 'rowNotes', id: 't79', lean: 'm79', row: {
    lines: [{ by: 'j1', byName: 'j1', text: 'Booked the 9:40 train.' }, { by: 'j1', byName: 'j1', text: 'The tickets are in your mail.' }],
  } }, replay.length + 1)));
  await until(() => unescape(run.text()).includes('The tickets are in your mail.'), 3000, 'the notes');
  assert.ok(!unescape(run.text()).includes('Getting the notes'), run.text());
});

test("Parla: a history whose frame is over 24 MiB closes the app, as Parla does (#2221 part F3)", () => {
  const replay = bigHistory(25.2e6);
  const batch = replay.map((u, i) => ({ payload: u.__asIs, serial: i + 1, max_serial: replay.length }));
  assert.ok(parlaFrame(batch) > PARLA_MAX_FRAME, 'the frame is ' + parlaFrame(batch));
  const run = loadCard(replay, parlaOpts());
  assert.equal(run.parlaClosed(), true);
  // And the 20 MB one's frame is under it, with room to spare.
  const twenty = bigHistory(20e6).map((u, i) => ({ payload: u.__asIs, serial: i + 1, max_serial: 1 }));
  assert.ok(parlaFrame(twenty) < PARLA_MAX_FRAME * 0.9, 'the frame is ' + parlaFrame(twenty));
});

// #2249. Another device opened this card and asked for its settings. This
// device may have missed the first copy, the reply, or both. Replay the
// same sizes and order without using any real account's updates.
const settings = {
  ...EX.facts, live: true, ponto_on: true,
  providers: [
    { name: 'my-claude', kind: 'claude-code', whose: 'yours' },
    { name: 'my-codex', kind: 'codex', whose: 'yours' },
    { name: 'router', kind: 'openrouter', whose: 'founder' },
  ],
  connections: Array.from({ length: 14 }, (_, i) => pontoConn({ id: 'service' + i, account: 'Service ' + i })),
};

// #2277. Record even the calls the client would reject. A retry after
// failure is too late where the first call can abort the process.
const PARLA_UA = 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/60.5 Safari/605.1.15';
const ELECTRON_UA = 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Electron/33.0.0 Safari/537.36';
async function cryptoReplay(updates, userAgent, maxBytes = Infinity) {
  const sizes = [];
  const subtle = {
    importKey: (...args) => webcrypto.subtle.importKey(...args),
    async verify(algorithm, key, signature, data) {
      sizes.push(data.byteLength);
      return data.byteLength <= maxBytes && webcrypto.subtle.verify(algorithm, key, signature, data);
    },
  };
  const run = loadCard(updates.map(asIs), parlaOpts({ subtle, userAgent, instrument: CHECKING }));
  const opened = () => payloads(run.sent).find(p => p.type === 'opened');
  await until(opened, 8000, 'open after verification');
  return { run, sizes, open: opened(), nacl: run.ev('CHECKS') };
}

// Parla on Linux passes the short self-check but refuses large messages.
async function limitedCrypto(updates) {
  const result = await cryptoReplay(updates, PARLA_UA, 65000);
  assert.equal(result.open.checks, 'webcrypto-capped');
  return result;
}

// Count the whole signed message in UTF-8, including the header. A count
// of JS characters or payload bytes alone would miss the boundary.
function sized(payload, n, bytes) {
  const p = { ...payload, padding: '🌱' };
  p.padding += 'x'.repeat(bytes - message(p, n).length);
  return fastSigned(p, n);
}

test('Parla accepts signed 110 KB settings with a size-limited verifier (#2277)', async () => {
  const { run, open } = await limitedCrypto([fastSigned(board('task'), 1), sized(settings, 2, 110000)]);
  assert.equal(open.agentconfig.accepted, 1);
  assert.equal(open.largeNacl, 1);
  assert.match(go(run, 'setup'), /AI providers/);
});

test('Parla on Linux never sends WebCrypto more than 60000 signed bytes, even during startup (#2277)', async () => {
  const { sizes, open, nacl } = await limitedCrypto([sized(board('task'), 1, 60001), sized(settings, 2, 110000)]);
  assert.deepEqual(sizes, [1, 1]);
  assert.equal(nacl, 2);
  assert.equal(open.largeNacl, 2);
  assert.equal(open.board.accepted, 1);
  assert.equal(open.agentconfig.accepted, 1);
});

test('large settings with changed content or S + L fail the tweetnacl checks (#2277)', async () => {
  const changed = sized(settings, 2, 110000);
  changed.providers[0].name = 'changed';
  const other = sized(settings, 3, 110000);
  other.sig.s = plusOrder(other.sig.s);
  const { open, nacl } = await limitedCrypto([fastSigned(board('task'), 1), changed, other]);
  assert.deepEqual(open.agentconfig, { arrived: 2, checked: 2, failed: 2, accepted: 0 });
  assert.equal(nacl, 2);
  assert.equal(open.largeNacl, 2);
});

test('WebCrypto checks a lean board at exactly 60000 signed bytes (#2277)', async () => {
  const { sizes, open, nacl } = await limitedCrypto([sized(leanBoard(), 1, 60000), sized(settings, 2, 60001)]);
  assert.deepEqual(sizes, [1, 1, 60000]);
  assert.equal(open.board.accepted, 1);
  assert.equal(open.agentconfig.accepted, 1);
  assert.equal(nacl, 1);
  assert.equal(open.largeNacl, 1);
});

for (const [client, userAgent] of [
  ['Electron', ELECTRON_UA],
  ['Android WebView', 'Mozilla/5.0 (Linux; Android 14; Mobile; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/130.0.0.0 Mobile Safari/537.36'],
  ['iPhone', 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148'],
  ['iPad', 'Mozilla/5.0 (iPad; CPU OS 18_0 like Mac OS X) AppleWebKit/605.1.15 Mobile/15E148'],
  ['Mac', 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 Safari/605.1.15'],
]) {
  test(client + ' uses WebCrypto for full boards and 110 KB settings (#2277)', async () => {
    const updates = [sized(board('task'), 1, 107600), sized(settings, 2, 110000)];
    const { sizes, open, nacl } = await cryptoReplay(updates, userAgent);
    assert.deepEqual(sizes, [1, 1, 107600, 110000]);
    assert.equal(open.checks, 'webcrypto');
    assert.equal(open.board.accepted, 1);
    assert.equal(open.agentconfig.accepted, 1);
    assert.equal(nacl, 0);
    assert.equal(open.largeNacl, 0);
  });
}

for (const [client, userAgent] of [
  ['empty user agent', ''],
  ['unknown client', 'Example/1.0'],
  ['Linux WebKit', 'Mozilla/5.0 (Linux) AppleWebKit/605.1.15 Safari/605.1.15'],
  ['Mac without WebKit', 'Mozilla/5.0 (Macintosh) Gecko/20100101 Firefox/123.0'],
]) {
  test(client + ' keeps the WebCrypto cap (#2277)', async () => {
    const updates = [sized(leanBoard(), 1, 60000), sized(settings, 2, 110000)];
    const { sizes, open, nacl } = await cryptoReplay(updates, userAgent);
    assert.deepEqual(sizes, [1, 1, 60000]);
    assert.equal(open.checks, 'webcrypto-capped');
    assert.equal(open.agentconfig.accepted, 1);
    assert.equal(nacl, 1);
    assert.equal(open.largeNacl, 1);
  });
}

function setupReplay(copies) {
  const pad = (p, bytes) => ({ ...p, padding: 'x'.repeat(bytes - Buffer.byteLength(JSON.stringify(p))) });
  const lists = pad({ ...board('task'), v: 51 }, 101000);
  const config = pad(settings, 98000);
  const opened = { type: 'opened', checks: 'webcrypto' };
  const log = [];
  const post = (p) => log.push(asIs(fastSigned(p, log.length + 1)));
  post(lists);
  if (copies === 2) post(config);
  log.push(asIs({ ...opened, none: true }));
  post(lists);
  log.push(asIs(EX.ask_facts));
  if (copies) post(config);
  log.push(asIs(opened));
  for (let i = 0; i < 3; i++) post(lists);
  for (let i = 0; i < 5; i++) post({ type: 'move', v: 1 });
  for (let i = 0; i < 3; i++) log.push(asIs(opened));
  return log;
}

for (const [client, opts] of [
  ['Parla', { parla: true }],
  ['Parla without Ed25519', { parla: true, subtle: 'no-ed25519' }],
  ['Delta Chat', { resolves: true, subtle: true, userAgent: ELECTRON_UA }],
]) {
  test(client + ' shows the settings from either copy and waits if both are missing (#2249)', async () => {
    for (const copies of [2, 1, 0]) {
      const run = loadCard(setupReplay(copies), { ...asYuki, page: PAGE, hash: '#setup', crypto: true, storage: new Map(), ...opts });
      assert.equal(run.parlaClosed(), false);
      await until(() => run.ev('REPLAYED && BOARD_SEEN && !queued()'), 5000, 'replay');
      await until(() => run.text().includes('data-setup-open') || run.text().includes('Getting your settings'), 3000, 'Setup');
      const sent = payloads(run.sent);
      const opens = sent.filter(p => p.type === 'opened');
      assert.equal(opens.length, 1);
      const [open] = opens;
      assert.equal(open.checks, opts.parla ? 'tweetnacl' : 'webcrypto');
      assert.equal(open.largeNacl, opts.parla ? (copies ? 2 : 1) : 0);
      assert.deepEqual(sent.filter(p => p.kind === 'agentconfig.ask_facts'), copies ? [] : [EX.ask_facts]);
      const t = unescape(run.el('list').innerHTML);
      if (copies) {
        assert.equal(run.ev('ACS.facts.providers.length'), 3);
        assert.ok(t.includes('my-claude') && t.includes('my-codex') && t.includes('OpenRouter'));
        assert.equal(run.el('list').querySelectorAll('[data-ponto-page]').length, 14);
      } else {
        assert.ok(t.includes('Getting your settings…'), 'still missing after replay');
        assert.doesNotMatch(t, /data-setup-open|Choose your AI|>Add</);
      }
    }
  });
}
