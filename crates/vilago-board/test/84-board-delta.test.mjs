// #2272. Use only synthetic updates on the current copy.
import {
  test, assert, loadCard, html, keyed, asYuki, asIs, signUpdate, CARD_A, CARD_B,
  facts, mineAt, utcSeat, EX, AEX, REPLACED, payloads, COPY_KEY, WED,
  go, pageOf, backFromPage, tap,
} from './harness.mjs';

const page = keyed(html);
const opts = { ...asYuki, page, crypto: true, echo: false, resolves: true };
const check = (name, fn) => test(name, { timeout: 15000 }, fn);
const on = (p, n, id = CARD_A) => asIs(signUpdate(p, n, id));
const item = n => mineAt('t1', { title: String(n) });
const board = n => on(facts([item(n)], { ...utcSeat, warn: '1' }), n);
const patch = (base, n, ops = { rows: [item(n)] }, id) => on({ type: 'factsDelta', v: 1, base, ...ops }, n, id);
const chain = [board(1), patch(1, 3), patch(3, 6), patch(6, 9)];
const open = (updates, extra) => loadCard(updates, { ...opts, ...extra });
const asks = c => payloads(c.sent).filter(p => p.type === 'opened' && !p.report);
const turn = () => new Promise(resolve => setImmediate(resolve));
const until = async f => {
  const end = Date.now() + 8000;
  while (!f()) {
    assert.ok(Date.now() < end, 'delivery timed out');
    await new Promise(r => setTimeout(r, 10));
  }
};
const view = c => JSON.parse(c.ev('JSON.stringify(FACT_ROWS.map(r => [r.id,r.title]))'));
const rev = c => c.ev('NEWEST.facts');
const one = (c, n) => {
  assert.deepEqual(view(c), [['t1', String(n)]]);
  assert.equal(rev(c), n);
};

check('exact signed base, full rows, eviction, order, null, deletion and both open revisions', async () => {
  const c = open([board(1), on(EX.facts, 2), patch(1, 5, {
    rows: [item(5), mineAt('t2', { title: '2' })], order: ['t2', 't1'],
    set: { zone: null, counts: { done: 8 } }, unset: ['warn'],
  })]);
  await turn();
  assert.deepEqual(view(c), [['t2','2'], ['t1','5']]);
  assert.equal(c.ev('ZONE_KNOWN.zone'), null);
  assert.equal(c.ev('COUNTS.done'), 8);
  assert.equal(c.el('warnbox').textContent, '');
  assert.deepEqual(asks(c).map(p => [p.boardRev, p.configRev]), [[5, 2]]);
  c.arrive(patch(5, 7, { remove: ['t2'], order: ['t1'] }));
  assert.deepEqual(view(c), [['t1','5']]);
  c.arrive(patch(7, 8, { remove: ['t1'], order: [] }));
  assert.deepEqual(view(c), []);
});

check('missing first or middle change holds the cache, then drains in base order', async () => {
  for (const i of [1, 2]) {
    const storage = new Map();
    const c = open(chain.slice(0, i), { storage });
    await turn();
    c.text();
    const checkpoint = storage.get(COPY_KEY);
    for (const p of chain.slice(i + 1).reverse()) c.arrive(p);
    assert.match(c.text(), /Catching up/);
    assert.equal(storage.get(COPY_KEY), checkpoint);
    one(c, i === 1 ? 1 : 3);
    c.arrive(chain[i]);
    one(c, 9);
    assert.doesNotMatch(c.text(), /Catching up/);
    assert.equal(asks(c).length, 1);
    const saved = JSON.parse(storage.get(COPY_KEY));
    assert.deepEqual(saved.updates.map(u => u.payload.sig.n), [1,3,6,9]);
    assert.equal(saved.serial, 4);
    assert.equal(saved.newest.facts, 9);
    const again = open([], { storage });
    await until(() => again.listenedFrom() !== null);
    assert.equal(again.listenedFrom(), 4);
    one(again, 9);
    again.arrive(chain[2]);
    one(again, 9);
  }
});

check('late batch, lost full and persistent holes coalesce repairs and stop on a full', async () => {
  let now = WED;
  const c = open([], { now: () => now });
  const fire = async ms => {
    const i = c.timers.findIndex(t => t.ms === ms);
    assert.ok(i >= 0, 'timer ' + ms);
    now += ms;
    c.timers.splice(i, 1)[0].f();
    await turn();
  };
  await turn();
  await fire(1200);
  c.batch([chain[2], chain[1], chain[0]]);
  await turn();
  one(c, 6);
  c.arrive(patch(11, 13));
  c.arrive(patch(11, 13));
  await fire(2000);
  assert.deepEqual(asks(c).filter(p => p.none).map(p => p.boardRev), [0,6]);
  c.arrive(patch(13, 14));
  assert.equal(asks(c).filter(p => p.none).length, 2);
  await fire(30000);
  assert.equal(asks(c).filter(p => p.none).length, 3);
  c.arrive(board(15));
  await fire(30000);
  one(c, 15);
  assert.equal(asks(c).filter(p => p.none).length, 3);
  const empty = open([chain[1]]);
  await turn();
  assert.equal(asks(empty)[0].none, true);
  empty.arrive(chain[0]);
  one(empty, 3);
});

check('a gap at replay sends one empty open, replacement wins even before repair', async () => {
  const storage = new Map();
  const c = open([chain[0], chain[2], chain[3]], { storage });
  await turn();
  assert.deepEqual(asks(c).map(p => [p.none,p.boardRev]), [[true,1]]);
  assert.match(c.text(), /Catching up/);
  c.arrive(on(REPLACED, 10));
  c.arrive(board(11));
  assert.match(c.text(), /This copy stopped updating/);
  assert.doesNotMatch(c.text(), /Catching up/);
  assert.match(open([], { storage }).text(), /This copy stopped updating/);
});

check('a superseding full or rollback discards old branches, keeps later successors and skips obsolete checks', async () => {
  const c = open([...chain, patch(12, 15), board(12), chain[2]]);
  await turn();
  one(c, 15);
  assert.equal(asks(c)[0].board.checked, 2);
  c.arrive(patch(17, 20));
  c.arrive(board(18));
  one(c, 18);
  assert.doesNotMatch(c.text(), /Catching up/);
  c.arrive(board(21));
  one(c, 21);
});

check('wrong copy, forgery, duplicate and malformed operations cannot spend a revision', async () => {
  const c = open([board(1)]);
  await turn();
  const forged = signUpdate({type:'factsDelta',v:1,base:1,rows:[item(4)]}, 4, CARD_A);
  forged.rows[0].title = '5';
  for (const p of [asIs(forged), patch(1, 4, undefined, CARD_B), asIs({type:'factsDelta', v:1, base:1}), ...[
    { v:2 }, { base:0 }, { base:4 }, {}, { rows: {} }, { rows:[null] }, { rows:[item(2),item(3)] },
    { order:['t1','t1'] }, { order:['t2'] }, { remove:['t2'] }, { remove:['t1'] },
    { rows:[mineAt('t2')] }, { set:{replaced:true} }, { unset:['type'] },
    { set:{rows:[]} }, { set:{warn:1},unset:['warn'] }, { set:{people:{p:4}} },
    { set:JSON.parse('{"__proto__":{}}') }, { rows:[item(4)],extra:1 },
  ].map(ops => patch(1, 4, ops))]) {
    c.arrive(p);
    one(c, 1);
    assert.equal(c.ev('SEEN.has(4)'), false);
  }
  c.arrive(patch(1, 4));
  c.arrive(patch(1, 4));
  one(c, 4);
  const bare = loadCard([facts([item(1)], utcSeat), patch(1, 4).__asIs], asYuki);
  assert.deepEqual(view(bare), [['t1','1']]);
});

check('a lost, broken, corrupt or unwriteable chain replays from zero', async () => {
  const storage = new Map();
  const first = open(chain, { storage });
  first.text();
  one(first, 9);
  const good = storage.get(COPY_KEY);
  for (const breakIt of [h => h.updates.splice(1,1), h => h.newest.facts++, h => h.serial++,
    h => h.updates[1].payload.rows[0].title = '7', h => h.updates[1].payload.sig.s = '0']) {
    const saved = JSON.parse(good);
    breakIt(saved);
    storage.set(COPY_KEY, JSON.stringify(saved));
    const c = open(chain, { storage });
    await until(() => c.listenedFrom() !== null);
    assert.equal(c.listenedFrom(), 0);
    one(c, 9);
  }
  storage.set(COPY_KEY, good);
  const c = open([...chain, patch(9, 12)], { storageImpl: {
    getItem: k => storage.get(k), setItem() { throw Error('quota'); }, removeItem: k => storage.delete(k),
  } });
  await until(() => c.listenedFrom() !== null);
  c.text();
  assert.ok(!storage.has(COPY_KEY));
  const again = open(chain, { storage });
  assert.equal(again.listenedFrom(), 0);
  one(again, 9);
});

check('a pending tap stays pending across a metadata change, a new full clears old dependencies', async () => {
  const c = open([board(1)]);
  await turn();
  c.text();
  tap(c, 't1', 'close');
  c.arrive(patch(1, 3, { set: { counts: { done: 2 } } }));
  assert.equal(c.ev('PENDING.length'), 1);
  assert.equal(c.ev('COUNTS.done'), 2);
  c.arrive(board(6));
  c.arrive(patch(3, 8));
  one(c, 6);
  assert.doesNotMatch(c.text(), /Catching up/);
});


check('a terminal replacement bypasses missing changes even within a single batch', async () => {
  const c = open([chain[2], on(REPLACED, 10), board(11)]);
  await turn();
  assert.match(c.text(), /This copy stopped updating/);
  assert.equal(asks(c).length, 0);
});

check('an invalid reordered operation cannot block the valid successor', async () => {
  const c = open([board(1), patch(3, 6, { rows:[null] }), patch(3, 6), patch(1, 3)]);
  await turn();
  one(c, 6);
  assert.doesNotMatch(c.text(), /Catching up/);
});

check('an action during a gap survives reopen without saving its cursor past the hole', async () => {
  const storage = new Map();
  const c = open([board(1)], { storage });
  await turn();
  c.text();
  c.arrive(chain[2]);
  c.text();
  tap(c, 't1', 'close');
  c.text();
  const resumed = open([board(1), chain[2]], { storage });
  await turn();
  assert.equal(resumed.listenedFrom(), 1);
  assert.equal(resumed.ev('PENDING.length'), 1);
  resumed.arrive(chain[1]);
  one(resumed, 6);
  assert.equal(resumed.ev('PENDING.length'), 1);
});

check('reordered changes are bounded and an overflow waits for the next full', async () => {
  const c = open([board(1), ...Array.from({length: 32}, (_, i) => patch(i + 2, i + 3))]);
  await turn();
  assert.equal(c.ev('WAITING_BOARD.size'), 31);
  assert.equal(asks(c)[0].none, true);
  c.arrive(patch(1, 2));
  one(c, 33);
  assert.match(c.text(), /Catching up/);
  c.arrive(board(36));
  one(c, 36);
  assert.doesNotMatch(c.text(), /Catching up/);
});

check('the history size cap never drops an intermediate board change', () => {
  const storage = new Map();
  const pad = '0'.repeat(500000);
  const c = open([board(1), ...[1,2,3,4].map(n => patch(n, n + 1, {set:{data:pad + n}}))], { storage });
  c.ev('saveHistory()');
  assert.equal(rev(c), 5);
  assert.equal(storage.has(COPY_KEY), false);
});

// Exercise the app boundary only. ArcaneChat models a resolving listener
// without native verification. Parla hands over a delayed batch.
for (const [client, mode] of [
  ['Delta Chat', { subtle: true }],
  ['ArcaneChat', {}],
  ['Parla', { parla: true, parlaDelay: 25 }],
]) {
  check(client + ' simulation: cold and live links before data, after paging and during repair', async () => {
    const base = on(facts([item(1), AEX.row], utcSeat), 1);
    const old = mineAt('t30', { state: 'closed', lean: '30', title: '30' });
    const added = mineAt('t2', { title: '2' });
    const updates = [base, on(EX.facts, 2),
      patch(1, 3, { rows: [added], order: ['t1', 't2', AEX.row.id] })];
    for (const [hash, dest] of [['approve-t5','data-approve="yes"'], ['agent-j1','data-go="agent-j1-icon"'], ['setup-openai','OpenAI']]) {
      const cold = open([...updates, patch(7, 8)], { ...mode, hash: '#' + hash });
      await until(() => cold.ev('REPLAYED') && cold.text().includes(dest));
      assert.match(cold.text(), /Catching up/);
      assert.equal(rev(cold), 3);
      cold.arrive(patch(3, 7));
      await until(() => rev(cold) === 8);
      assert.ok(cold.text().includes(dest));
    }
    for (const id of ['t1','t2']) {
      const c = open(updates, { ...mode, hash: '#row-' + id });
      await until(() => c.ev('REPLAYED') && pageOf(c) && c.ev('PAGE') === id);
      assert.equal(rev(c), 3);
      c.arrive(on({ type:'page', list:'done', rows:[old], more:false }, 4));
      await until(() => c.ev('PAGES.has("done")'));
      go(c, 'row-t30');
      await until(() => c.ev('PAGE') === 't30');
      c.arrive(on({ type:'rowNotes', id:'t30', lean:'30', row:{ lines:[{ text:'303' }] } }, 5));
      await until(() => pageOf(c).includes('303'));
      c.arrive(patch(7, 8));
      await until(() => c.text().includes('Catching up'));
      assert.ok(pageOf(c).includes('303'));
      go(c, 'approve-t5');
      await until(() => c.text().includes('data-approve="yes"'));
      go(c, 'agent-j1');
      await until(() => c.text().includes('data-go="agent-j1-icon"'));
      go(c, 'setup-openai');
      await until(() => c.text().includes('OpenAI'));
      go(c, 'row-t1');
      go(c, 'row-t2');
      await until(() => c.ev('PAGE') === 't2');
      backFromPage(c);
      c.arrive(on(facts([item(10), added], utcSeat), 10));
      await until(() => rev(c) === 10 && !c.text().includes('Catching up'));
      assert.equal(pageOf(c), '');
    }
  });
}
