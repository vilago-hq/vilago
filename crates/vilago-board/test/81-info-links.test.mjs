// Info lines can arrive a minute ahead of the next board (#2254).
import {
  test, assert, loadCard, facts, row, asYuki, ownSeat, html, GROUP_HTML, keyed,
  asIs, payloads, pageOf, backFromPage, go, AEX, BEX, EX, unescape, valueOf, newField,
} from './harness.mjs';

const old = row('t30', { kind: 'task', state: 'closed', lean: '42', title: 'Pick up the glasses' });
const other = row('t2', { title: 'Check the mail' });
const board = (...rows) => facts(rows, ownSeat);
const linked = (...rows) => ({ type: 'page', list: 'linked', id: rows[0].id, rows, more: false });
const asks = (run, type) => payloads(run.sent).filter(p => p.type === type);
const until = async (ok, what) => {
  const end = Date.now() + 5000;
  while (!ok()) {
    assert.ok(Date.now() < end, what);
    await new Promise(resolve => setTimeout(resolve, 10));
  }
};

for (const [client, mode] of [
  ['Parla', { parla: true, parlaDelay: 30 }],
  ['Delta Chat', { resolves: true, subtle: true }],
]) {
  const open = (hash, events) => loadCard(events,
    { ...asYuki, page: keyed(html), crypto: true, storage: new Map(), hash, ...mode });
  // Delta Chat opens its saved copy, then replays from the saved serial.
  // Parla starts empty and delivers the lot in a later batch.
  const cold = (hash, events) => {
    const opts = { ...asYuki, page: keyed(html), crypto: true, hash };
    if (mode.parla) return loadCard(events, { ...opts, ...mode });
    const storage = new Map();
    const first = loadCard(events.slice(0, 1), { ...opts, hash: '', storage });
    first.text();
    const run = loadCard(events, { ...opts, storage, ...mode });
    assert.equal(run.listenedFrom(), 1);
    return run;
  };

  for (const [dest, href] of Object.entries(BEX['info-links'])) {
    test(client + ' opens ' + href + ' from cold (' + dest + ')', async () => {
      const events = [facts([other, AEX.row], {
        ...ownSeat, confirms: [AEX.confirm], creates: [AEX['new-agent']],
      }), { type: 'move', v: 1 }];
      if (['agent', 'new', 'proposal'].includes(dest)) events.push(EX.facts);
      const run = cold(new URL(href, 'https://example.org/').hash, events);
      await until(() => run.ev('REPLAYED && BOARD_SEEN') && run.text().includes('Work'), 'first paint');
      switch (dest) {
        case 'tasks':
        case 'work':
          assert.equal(pageOf(run), '');
          assert.ok(run.text().includes(other.title));
          break;
        case 'row':
          assert.ok(pageOf(run).includes(other.title));
          break;
        case 'approvalRow':
          assert.equal(pageOf(run), '');
          assert.equal(run.ev('HASH_PLACED'), 'row-t5');
          assert.match(run.el('list').innerHTML, /id="row-t5"/);
          break;
        case 'approval':
          assert.match(run.text(), /data-approve="yes"/);
          assert.match(run.text(), /Install it/);
          break;
        case 'left':
          await until(() => { run.text(); return asks(run, 'left').length; }, 'ask for this tag');
          assert.deepEqual(asks(run, 'left'), [BEX['left-ask']]);
          run.arrive(BEX.left);
          await until(() => pageOf(run).includes('Call the bank'), 'tag answer');
          assert.ok(pageOf(run).includes('#parents'));
          break;
        case 'agent':
          await until(() => run.text().includes('data-go="agent-j1-icon"'), 'agent page');
          break;
        case 'new':
          await until(() => run.text().includes('data-newstep="runs"'), 'new agent');
          break;
        case 'proposal':
          await until(() => run.text().includes('data-newstep="runs"'), 'proposal');
          assert.equal(valueOf(run, '[data-new]', newField('title')), AEX['new-agent'].title);
          break;
        case 'confirm':
          assert.match(run.text(), /You asked j1 for it in this chat/);
          assert.match(run.text(), /Install it/);
          break;
        case 'settings':
        case 'setup':
          assert.match(unescape(run.text()), /Getting your settings/);
          run.arrive(EX.facts);
          await until(() => run.text().includes(dest === 'setup' ? 'Add OpenAI' : 'data-setup-open'), 'after settings');
          assert.doesNotMatch(run.text(), /Getting your settings/);
          break;
        default: assert.fail('untested board link ' + href);
      }
      assert.deepEqual(asks(run, 'more'), []);
    });
  }

  async function afterQuiet(hash, rows, type) {
    const run = cold(hash, mode.parla ? [] : [rows]);
    await until(() => run.timers.some(t => t.ms === 1200), 'empty replay');
    run.timers.find(t => t.ms === 1200).f();
    await until(() => run.ev('QUIET_CALLED && REPLAYED'), 'quiet wait');
    if (mode.parla) run.arrive(rows); // the answer to opened, before the pull
    await until(() => { run.text(); return asks(run, type).length; }, 'first ask');
    return run;
  }

  test(client + ' drops an earlier approval when the late batch settles it', async () => {
    const run = await afterQuiet('#approve-t5', board(other), 'more');
    run.arrive(linked(AEX.row));
    await until(() => run.text().includes('data-approve="yes"'), 'live request');
    run.batch([{ type: 'move', v: 1 }, board({ ...AEX.row, approval: null })]);
    await until(() => run.ev('REPLAYED') && !run.text().includes('data-approve="yes"'), 'settled');
    run.arrive(board(other));
    await until(() => run.ev('ROWS[0].id === "t2"') && run.text().includes('Getting this item'), 'fresh lookup');
    assert.equal(asks(run, 'more').length, 2);
    assert.doesNotMatch(run.text(), /Install it/);
  });

  for (const notes of [false, true]) {
    const type = notes ? 'rowNotes' : 'more';
    test(client + ' retries ' + type + ' when a late batch swallows the answer', async () => {
      const rows = board(notes ? old : other);
      const run = await afterQuiet('#row-t30', rows, type);
      const ask = notes ? { type, id: old.id } : { type, list: 'linked', id: old.id };
      assert.deepEqual(asks(run, type), [ask]);
      const reply = title => notes
        ? { type, id: old.id, lean: old.lean, row: { lines: [{ text: title }] } }
        : linked({ ...old, title });
      run.batch([{ type: 'move', v: 1 }, reply('Stale answer'), rows]);
      assert.equal(run.ev('REPLAYED'), false);
      await until(() => {
        run.text();
        return run.ev('REPLAYED') && asks(run, type).length > 1;
      }, 'fresh ask');
      assert.deepEqual(asks(run, type), [ask, ask]);
      assert.ok(!pageOf(run).includes('Stale answer'));
      run.arrive(reply('Ready at noon'));
      await until(() => pageOf(run).includes('Ready at noon'), 'fresh answer');
      assert.equal(asks(run, type).length, 2);
    });
  }

  test(client + ' stays on the list after Back if the view ignores replaceState', async () => {
    const run = cold('#row-t2', [board(other), { type: 'move', v: 1 }]);
    await until(() => run.ev('REPLAYED') && pageOf(run).includes(other.title), 'linked task');
    run.sandbox.history = { replaceState() {} };
    backFromPage(run);
    assert.equal(run.location.hash, '#row-t2');
    run.arrive(board({ ...other, title: 'Pick up the mail' }));
    await until(() => run.text().includes('Pick up the mail'), 'new facts');
    assert.equal(pageOf(run), '');
  });

  test(client + ' keeps normal opening, tab navigation and separate board and Setup updates', async () => {
    const run = open('', [board(other)]);
    await until(() => run.ev('REPLAYED') && run.text().includes(other.title), 'open on Work');
    assert.equal(pageOf(run), '');
    go(run, 'row-t2');
    assert.ok(pageOf(run).includes(other.title));
    run.arrive({ type: 'move', v: 1 });
    run.arrive(EX.facts);
    await until(() => run.ev('AGENTS && !queued()'), 'settings only');
    assert.ok(pageOf(run).includes(other.title));
    const newer = { ...other, title: 'Read the letters' };
    run.arrive(board(newer, AEX.row));
    await until(() => pageOf(run).includes(newer.title), 'updated task');
    backFromPage(run);
    assert.equal(pageOf(run), '');
    assert.match(go(run, 'approve-t5'), /Install it/);
    assert.match(go(run, 'setup-openai'), /OpenAI/);
    assert.match(go(run, 'work'), /Read the letters/);
    assert.deepEqual(asks(run, 'more'), []);
  });

  test(client + ' opens an already available task directly from a cold start', async () => {
    const run = open('#row-t2', [board(other), EX.facts]);
    await until(() => run.ev('REPLAYED') && pageOf(run).includes(other.title), 'known task');
    assert.deepEqual(asks(run, 'more'), []);
    backFromPage(run);
    run.arrive(board(other));
    await until(() => !run.ev('queued()'), 'refresh after Back');
    assert.equal(pageOf(run), '');
  });

  test(client + ' opens the linked task ahead of the next snapshot, then loads its notes', async () => {
    const run = open('#row-t30', [board(other), linked(old), { type: 'move', v: 1 }]);
    assert.equal(asks(run, 'more').length, 0);
    await until(() => run.ev('REPLAYED && BOARD_SEEN'), 'replay');
    await until(() => { run.text(); return asks(run, 'more').length; }, 'request after paint');
    assert.deepEqual(asks(run, 'more'), [{ type: 'more', list: 'linked', id: 't30' }]);
    assert.equal(pageOf(run), '', 'no old answer from replay');
    run.arrive(asIs(linked(old)));
    run.arrive(linked(other));
    await until(() => !run.ev('queued()'), 'unrelated answers');
    assert.equal(pageOf(run), '', 'ignore unsigned and unrelated answers');
    run.arrive(linked(old));
    await until(() => pageOf(run).includes(old.title), 'task page');
    assert.deepEqual(asks(run, 'rowNotes'), [{ type: 'rowNotes', id: old.id }]);
    run.arrive({ type: 'rowNotes', id: old.id, lean: old.lean, row: { lines: [{ text: 'Ready at noon' }] } });
    await until(() => pageOf(run).includes('Ready at noon'), 'notes');
    backFromPage(run);
    run.arrive(board(old, other));
    await until(() => run.ev('ROWS.length === 2'), 'snapshot');
    assert.equal(pageOf(run), '', 'Back wins');
    assert.equal(asks(run, 'more').length, 1);
  });

  test(client + ' honours the latest tap during loading, and the same task after another item', async () => {
    const run = open('#row-t2', [board(old, other, AEX.row), EX.facts]);
    go(run, 'row-t30');
    await until(() => run.ev('REPLAYED') && pageOf(run).includes(old.title), 'task during load');
    backFromPage(run);
    assert.match(go(run, 'approve-t5'), /Install it/);
    assert.match(go(run, 'setup-openai'), /OpenAI/);
    go(run, 'row-t30');
    assert.ok(pageOf(run).includes(old.title), 'new tap on the first link');
    go(run, 'row-t37');
    assert.equal(pageOf(run), '', 'do not leave the previous task in view');
    go(run, 'approve-t5');
    run.arrive(linked(row('t37')));
    await until(() => !run.ev('queued()'), 'late answer');
    assert.match(run.text(), /Install it/);
    assert.equal(pageOf(run), '');
  });
}

test('the first paint can precede replay completion on a link to a closed task', async () => {
  const run = loadCard([board(old), EX.facts], { ...asYuki, echo: false, hash: '#row-t30', resolves: true });
  assert.match(unescape(pageOf(run)), /Getting the notes/);
  assert.equal(asks(run, 'rowNotes').length, 0);
  await Promise.resolve();
  run.text();
  assert.deepEqual(asks(run, 'rowNotes'), [{ type: 'rowNotes', id: old.id }]);
});

test('a row that comes in a later page opens once and a late answer cannot replace it', async () => {
  const run = loadCard([board(other)], { ...asYuki, hash: '#row-t30', resolves: true });
  await Promise.resolve();
  run.text();
  run.arrive({ type: 'page', list: 'done', rows: [old], more: false });
  assert.ok(pageOf(run).includes(old.title));
  go(run, 'row-t2');
  run.arrive(linked(old));
  assert.ok(pageOf(run).includes(other.title));
  go(run, 'row-t30');
  assert.ok(pageOf(run).includes(old.title));
  assert.equal(asks(run, 'more').length, 1);
});

test('a group waits for its own row without asking for private pages', async () => {
  const run = loadCard([facts([other])], { ...asYuki, hash: '#row-t2', page: GROUP_HTML, resolves: true });
  await Promise.resolve();
  assert.ok(pageOf(run).includes(other.title));
  go(run, 'row-t30');
  assert.equal(pageOf(run), '', 'no stale task');
  run.arrive(facts([other, row('t30', { title: old.title })]));
  assert.ok(pageOf(run).includes(old.title));
  assert.deepEqual(asks(run, 'more'), []);
});

test('an approval can follow its message and the next snapshot supersedes it', async () => {
  const run = loadCard([board(other)], { ...asYuki, hash: '#approve-t5', resolves: true });
  await Promise.resolve();
  assert.match(run.text(), /Getting this item/);
  assert.deepEqual(asks(run, 'more'), [{ type: 'more', list: 'linked', id: 't5' }]);
  run.arrive(linked(AEX.row));
  assert.match(run.text(), /Install it/);
  run.arrive(board({ ...AEX.row, approval: null }));
  assert.doesNotMatch(run.text(), /Install it/);
  run.arrive(board(other));
  assert.doesNotMatch(run.text(), /Install it/);
});

test('an unavailable link can be retried or left, and later arrivals respect that', async () => {
  let now = 123000;
  const run = loadCard([board(other)], { ...asYuki, hash: '#row-t30', resolves: true, now: () => now });
  await Promise.resolve();
  assert.match(run.text(), /Getting this item/);
  now += 11000;
  run.ev('render()');
  assert.match(run.text(), /Try again/);
  run.el('list').querySelectorAll('[data-link-retry]')[0].onclick();
  assert.match(run.text(), /Getting this item/);
  assert.equal(asks(run, 'more').length, 2);
  run.arrive({ ...linked(old), rows: [] });
  assert.match(run.text(), /Try again/);
  run.el('list').querySelectorAll('[data-go]')[0].onclick();
  run.arrive(linked(old));
  run.arrive(board(old, other));
  assert.equal(pageOf(run), '');
  assert.ok(run.text().includes(other.title));
});

test('a link still open when its row leaves the snapshot can fetch it again', async () => {
  const run = loadCard([board(old)], { ...asYuki, hash: '#row-t30', resolves: true });
  assert.ok(pageOf(run).includes(old.title));
  run.arrive(board(other));
  await Promise.resolve();
  assert.match(run.text(), /Getting this item/);
  run.arrive(linked(old));
  assert.ok(pageOf(run).includes(old.title));
});

test('Back leaves the same link available for the next tap', () => {
  const run = loadCard([board(other)], { ...asYuki, hash: '#row-t2' });
  run.sandbox.history = { replaceState(_, __, hash) { run.location.hash = hash; } };
  assert.ok(pageOf(run).includes(other.title));
  backFromPage(run);
  assert.equal(pageOf(run), '');
  assert.notEqual(run.location.hash, '#row-t2', 'the browser needs a change to fire hashchange');
  go(run, 'row-t2');
  assert.ok(pageOf(run).includes(other.title));
});

test('a task link to an approval outside the visible lists shows the request', async () => {
  const run = loadCard([board(other)], { ...asYuki, hash: '#row-t5', resolves: true });
  await Promise.resolve();
  run.text();
  run.arrive(linked(AEX.row));
  assert.match(run.text(), /Install it/);
  run.el('list').querySelectorAll('[data-go]')[0].onclick();
  assert.doesNotMatch(run.text(), /Install it/);
  assert.equal(asks(run, 'more').length, 1);
});
