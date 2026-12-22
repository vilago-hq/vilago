// #2277. Simulate the JS boundary of trufae/parla ad23c17, src/webxdc.vala
// 465–493. No saved state. The listener resolves before the host answers
// its pull, sends cross the JSON boundary and serials can have gaps.
import { test, assert, asYuki, CARD_A, EX, facts, go, html, keyed, loadCard, payloads,
  row, signUpdate, unescape, utcSeat, WED, yukisAgents } from './harness.mjs';

const work = row('t42', { kind: 'agent', from: 'yuki', to: 'j1', toWhose: 'yuki',
  title: 'Draft a guide', state: 'claimed', legal: ['move', 'note'] });
const board = facts([work], utcSeat);
const config = { ...EX.facts, live: true };
const signed = (p, n) => signUpdate(p, n, CARD_A);
const good = [signed(board, 1), signed(config, 2)];
const bad = p => ({ ...p, changed: true });
const zero = { arrived: 0, checked: 0, failed: 0, accepted: 0 };
const one = { arrived: 1, checked: 1, failed: 0, accepted: 1 };
const turn = () => new Promise(r => setImmediate(r));
const check = (name, f) => test(name, { timeout: 8000 }, f);

async function parla({ verify, fail = '' } = {}) {
  let now = WED;
  const script = `
    window.posts = [];
    window.fail = ${JSON.stringify(fail)};
    window.webkit = { messageHandlers: { webxdc: { postMessage(text) {
      const msg = JSON.parse(text);
      const p = msg.update?.payload;
      if (fail && (p?.type === fail || p?.kind === fail)) throw Error('send');
      posts.push(msg);
    } } } };
    ${verify ? 'crypto = { subtle: { importKey: crypto.subtle.importKey.bind(crypto.subtle), verify: ' + verify + ' } };' : ''}
    (() => {
      const post = msg => webkit.messageHandlers.webxdc.postMessage(JSON.stringify(msg));
      let callback, last = 0;
      window.webxdc = {
        selfAddr: 'yukis-hash', selfName: 'test',
        setUpdateListener(cb, from) {
          callback = cb;
          last = from || 0;
          post({ type: 'pull', serial: last });
          return Promise.resolve();
        },
        sendUpdate(update) { post({ type: 'send', update }); }
      };
      window.__webxdc_deliver = batch => batch.forEach(u => {
        if (u.serial <= last) return;
        last = u.serial;
        if (callback) callback(u);
      });
    })();
  `;
  const page = keyed(html).replace('<script src="webxdc.js"></script>', '<script>' + script + '</script>');
  const run = loadCard([], { ...asYuki, crypto: true, subtle: true, page, now: () => now });
  const posted = () => JSON.parse(run.ev('JSON.stringify(posts)'));
  const sent = () => posted().slice(1).map(m => m.update.payload);
  const opens = () => sent().filter(p => p.type === 'opened');
  await turn();
  assert.deepEqual(posted(), [{ type: 'pull', serial: 0 }]);
  assert.equal(run.ev('REPLAYED'), false);
  let serial = 0;
  async function deliver(updates, more = 0) {
    const max_serial = serial + updates.length * 3 + more;
    const batch = updates.map(payload => ({ payload, serial: serial += 3, max_serial }));
    // The pull and a host notification overlap.
    for (let i = 0; i < 2; ++i) run.ev('__webxdc_deliver(' + JSON.stringify(batch) + ')');
    await run.settle();
    await turn();
    run.text();
  }
  async function fire(ms) {
    const i = run.timers.findIndex(t => t.ms === ms);
    assert.ok(i >= 0, 'missing timer ' + ms);
    now += ms;
    run.timers.splice(i, 1)[0].f();
    await run.ev('SUBTLE_KEY');
    await turn();
    run.text();
  }
  return { ...run, deliver, opens, sent, advance: fire, view: () => unescape(run.text()) };
}

for (const verify of ['async () => false', 'async () => true', 'async () => { throw Error("verify"); }']) {
  check('Parla bridge falls back for both streams when verification misbehaves: ' + verify, async () => {
    const c = await parla({ verify });
    await c.deliver([...good, bad(signed(board, 3)), bad(signed(config, 4))]);
    assert.match(go(c, 'row-t42'), /Draft a guide/);
    assert.match(go(c, 'setup'), /AI providers/);
    const [p] = c.opens();
    assert.equal(p.checks, 'webcrypto-refused');
    for (const counts of [p.board, p.agentconfig]) {
      assert.deepEqual(counts, { arrived: 2, checked: 2, failed: 1, accepted: 1 });
    }
    assert.deepEqual(p.asks, { sent: 0, failed: 0 });
  });
}

check('Parla and Delta Chat count actual checks, skip older facts and ignore unrelated updates', async () => {
  const c = await parla();
  const updates = [signed(board, 1), signed(board, 2), signed(config, 3), { type: 'opened' }, EX.ask_facts];
  await c.deliver(updates);
  const storage = new Map();
  const options = { ...asYuki, page: keyed(html), crypto: true, subtle: true, resolves: true, storage };
  const dc = loadCard([board, board, config, { type: 'opened' }, EX.ask_facts], options);
  await dc.settle();
  await turn();
  const [p] = c.opens();
  assert.equal(p.checks, 'webcrypto-capped');
  assert.deepEqual(p.board, { ...one, arrived: 2 });
  assert.deepEqual(p.agentconfig, one);
  assert.deepEqual([p.boardRev, p.configRev], [2, 3]);
  const local = { ...p, boardRev: 1002, configRev: 1003 };
  assert.deepEqual(payloads(dc.sent).filter(x => x.type === 'opened'), [local]);
  assert.match(go(dc, 'row-t42'), /Draft a guide/);
  dc.ev('saveHistory()');
  const again = loadCard([], options);
  assert.ok(again.listenedFrom() > 0);
  await turn();
  again.timers.find(t => t.ms === 1200).f();
  await again.ev('SUBTLE_KEY');
  await turn();
  assert.match(go(again, 'row-t42'), /Draft a guide/);
  assert.match(go(again, 'setup'), /AI providers/);
  assert.deepEqual(payloads(again.sent).filter(x => x.type === 'opened'), [{ ...local, board: zero, agentconfig: zero }]);
});

check('Parla with no delivery asks for a board again once, then accepts a late reply', async () => {
  const c = await parla();
  await c.advance(1200);
  assert.deepEqual(c.opens()[0].board, zero);
  await c.advance(15000);
  assert.match(c.view(), /No board updates from your agents reached this app/);
  assert.deepEqual(c.opens().map(p => p.none), [true, true]);
  await c.deliver([good[0]]);
  assert.match(go(c, 'row-t42'), /Draft a guide/);
  assert.equal(c.sent().filter(p => p.kind === 'agentconfig.ask_facts').length, 1);
  await c.deliver([good[1]]);
  await c.advance(10000);
  assert.match(go(c, 'setup'), /AI providers/);
  assert.equal(c.opens().filter(p => !p.report).length, 2);
});

check('Parla distinguishes rejected board and settings updates and recovers after each', async () => {
  const c = await parla();
  await c.deliver(good.map(bad));
  await c.advance(15000);
  assert.match(c.view(), /1 board update reached this app.*failed/i);
  assert.deepEqual(c.opens()[0].board, { ...one, failed: 1, accepted: 0 });
  await c.deliver([good[0]]);
  go(c, 'setup');
  await c.advance(10000);
  assert.match(c.view(), /1 settings update reached this app.*failed/i);
  assert.match(c.view(), /Try again/);
  await c.deliver([good[1]]);
  assert.match(c.view(), /AI providers/);
  assert.doesNotMatch(c.view(), /Try again/);
});

check('Parla reports a throwing settings request even when the board came after the open', async () => {
  const c = await parla({ fail: 'agentconfig.ask_facts' });
  await c.advance(1200);
  await c.deliver([good[0]]);
  go(c, 'setup');
  await c.advance(10000);
  assert.match(c.view(), /couldn.t send.*settings/i);
  assert.match(c.view(), /Try again/);
  const [first, late] = c.opens();
  assert.deepEqual(first.asks, { sent: 0, failed: 0 });
  assert.equal(late.report, true);
  assert.deepEqual(late.board, one);
  assert.deepEqual(late.agentconfig, zero);
  assert.deepEqual(late.asks, { sent: 0, failed: 2 });
  c.ev('fail = ""');
  c.el('list').querySelectorAll('[data-facts-again]')[0].onclick();
  await c.deliver([good[1]]);
  assert.match(c.view(), /AI providers/);
  await c.advance(15000);
  assert.equal(c.opens().filter(p => !p.report).length, 1);
});

check('Parla recovers if the first board request throws and the next succeeds', async () => {
  const c = await parla({ fail: 'opened' });
  await c.advance(1200);
  c.ev('fail = ""');
  await c.advance(15000);
  assert.equal(c.opens()[0].openFailed, 1);
  await c.deliver(good);
  assert.match(go(c, 'setup'), /AI providers/);
});

check('Parla resumes after a late batch stops short of max_serial', async () => {
  const c = await parla();
  await c.advance(1200);
  await c.deliver([good[0]], 3);
  assert.equal(c.ev('REPLAYED'), false);
  await c.advance(1200);
  assert.equal(c.ev('REPLAYED'), true);
  assert.equal(c.sent().filter(p => p.kind === 'agentconfig.ask_facts').length, 1);
  await c.advance(10000);
  assert.deepEqual(c.opens().at(-1).asks, { sent: 2, failed: 0 });
  await c.deliver([good[1]]);
  assert.match(go(c, 'setup'), /AI providers/);
});

check('Parla reports a late recovery without asking again and can move the same task', async () => {
  const c = await parla();
  await c.advance(1200);
  await c.deliver([good[0], signed(yukisAgents, 2)]);
  await c.advance(15000);
  const late = c.opens().at(-1);
  assert.equal(late.report, true);
  assert.deepEqual(late.agentconfig, one);
  go(c, 'row-t42');
  const buttons = selector => { c.text(); return c.el('list').querySelectorAll(selector); };
  buttons('[data-pvalue]').find(b => b.dataset.pvalue === 'move').onclick();
  assert.ok(c.sent().some(p => p.type === 'giving' && p.for === work.id));
  await c.deliver([signed({ type: 'giving', for: work.id, people: [], agents: ['j2'], assignment: 0 }, 3)]);
  buttons('[data-for-pick]')[0].onclick();
  buttons('[data-set]')[0].onclick();
  const [act] = c.sent().filter(p => p.type === 'act');
  assert.equal(act.to, 'j2');
  assert.equal(act.id, work.id);
  const moved = { ...work, to: 'j2', toName: 'Second', state: 'open', assignment: 33 };
  await c.deliver([signed(facts([moved], utcSeat), 4)]);
  assert.match(c.view(), /Second/);
});
check('Parla counts the first failed ask and a subsequent successful retry without claiming delivery', async () => {
  const c = await parla({ fail: 'agentconfig.ask_facts' });
  await c.deliver([good[0]]);
  assert.deepEqual(c.opens()[0].asks, { sent: 0, failed: 1 });
  c.ev('fail = ""');
  await c.advance(10000);
  assert.deepEqual(c.opens()[1].asks, { sent: 1, failed: 1 });
  assert.match(unescape(go(c, 'setup')), /Your settings haven't reached this app yet/);
  await c.deliver([good[1]]);
  assert.match(c.view(), /AI providers/);
});

check('a late pull after the board retry still reports recovery once', async () => {
  const c = await parla();
  await c.advance(1200);
  await c.advance(15000);
  await c.deliver(good);
  await c.deliver([signed(board, 3)]);
  const reports = c.opens().filter(p => p.report);
  assert.equal(reports.length, 1);
  assert.deepEqual(reports[0].board, one);
  assert.deepEqual(reports[0].agentconfig, one);
  assert.equal(c.opens().filter(p => !p.report).length, 2);
});

check('settings that reach the listener after 15 s can complete Setup even after the last retry', async () => {
  const c = await parla();
  await c.advance(1200);
  await c.deliver([good[0]]);
  go(c, 'setup');
  await c.advance(15000);
  await c.advance(10000);
  await c.advance(20000);
  assert.equal(c.sent().filter(p => p.kind === 'agentconfig.ask_facts').length, 3);
  assert.deepEqual(c.opens().at(-1).asks, { sent: 2, failed: 0 });
  await c.deliver([good[1]]);
  assert.match(c.view(), /AI providers/);
  assert.equal(c.opens().filter(p => p.report).length, 1);
});

check('a partial replay crossing the 15 s timer cannot swallow the board retry', async () => {
  const c = await parla();
  await c.advance(1200);
  await c.deliver([bad(good[0])], 3);
  await c.advance(15000);
  assert.equal(c.opens().length, 1, 'wait for outstanding history');
  await c.advance(1200);
  assert.equal(c.opens().length, 2, 'retry as soon as replay finishes');
  assert.equal(c.opens()[1].board.failed, 1);
  await c.deliver(good);
  assert.match(go(c, 'setup'), /AI providers/);
  assert.equal(c.opens().filter(p => !p.report).length, 2);
});
