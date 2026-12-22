// The tasks app's tests for app/parts/33-lists.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { fieldValue } from './harness.mjs';
import { valueOf, jobField } from './harness.mjs';
import { here, GROUP_HTML, html, EX } from './harness.mjs';
import { matches, loadCard, payloads, row } from './harness.mjs';
import { facts, buttons, sectionOf, scopes } from './harness.mjs';
import { modeTo, workHeading, headAt, agentRow } from './harness.mjs';
import { openPage, pickOpt, writeAnswer, decideOnPage } from './harness.mjs';
import { backFromPage, pageOf, labels, YUKI } from './harness.mjs';
import { asYuki, tap, asMia, seat } from './harness.mjs';
import { tabs, openTab, m3, agentsFacts } from './harness.mjs';
import { go, type, mias, press } from './harness.mjs';
import { sets, answer, VEX, opened } from './harness.mjs';
import { requests, m4, decided, saved } from './harness.mjs';
import { shows, ownSeat, LIVE_PERSONS, decision } from './harness.mjs';
import { tapOption, tapPlain, openFromQuick, WED } from './harness.mjs';
import { utcSeat, mineAt, adds, typed } from './harness.mjs';
import { reopen, unescape } from './harness.mjs';
import { inOrder } from './harness.mjs';
test('a card with no standing draws no tabs', () => {
  const run = loadCard([facts([row('t1')], YUKI)], asYuki);
  run.text();
  assert.deepEqual(tabs(run), []);
});
test('a seat card has a bar of five: Work with what needs you, Scheduled Jobs, People and Agents, Setup, and Ideas, and no Watching (#2158)', () => {
  const run = loadCard([facts([row('t1', { to: 'mia', toName: 'Mia', kind: 'decision', verb: 'decide' })], seat([]))], asMia);
  run.text();
  assert.deepEqual(tabs(run), ['tasks', 'jobs', 'agents', 'setup', 'ideas']);
  assert.ok(run.el('tabs').innerHTML.includes('aria-label="Ideas"'), run.el('tabs').innerHTML);
  assert.ok(run.el('tabs').innerHTML.includes('aria-label="Scheduled Jobs"'), run.el('tabs').innerHTML);
  assert.ok(!run.el('tabs').innerHTML.includes('Watching') && !run.el('tabs').innerHTML.includes('data-tab="watching"'), run.el('tabs').innerHTML);
  const bar = run.el('tabs').innerHTML;
  assert.ok(bar.includes('aria-label="Work, 1 need you"') && bar.includes('>1</span>'), bar);
  assert.ok(bar.includes('aria-label="People and Agents"') && bar.includes('aria-label="Setup"'), bar);
  assert.ok(!/<button[^>]*>[A-Za-z]/.test(bar), 'icons, no words: ' + bar);
  assert.equal(workHeading(run), 'Work');
  openTab(run, 'agents');
  assert.equal(run.location.hash, '#agents', 'a tab is a screen the hash names');
  run.text();
  assert.equal(run.el('sub').textContent, 'People and Agents');
});
test('the Agents tab lists each agent with what it runs on, and opens its page', () => {
  const run = loadCard([facts([], seat([])), agentsFacts([m3({ standing: [{ forWhom: 'yuki', name: 'Yuki' }] }), m3({ agent: 'm4', name: 'm4', effort: null, soul: { from: 'default' } })])], { ...asMia, hash: '#agents' });
  const t = run.text();
  assert.ok(t.includes('Tri - m3'), t);
  assert.ok(t.includes('claude-mia · opus · effort high · soul edited'), t);
  assert.ok(t.includes("claude-mia · opus · model&#39;s default effort · soul default") || t.includes("model's default effort · soul default"), t);
  // **Other people's work starts without asking** (#2038), for each agent,
  // whatever standing yes the facts still carry.
  assert.equal(t.split("other people&#39;s work starts without asking you").length - 1, 2, t);
  assert.ok(!t.includes('may give it work without asking') && !t.includes('ask you first'), t);
  assert.ok(!t.includes('data-toggle'), 'no filters on this tab: ' + t);
  run.el('list').querySelectorAll('[data-go]').find((b) => b.dataset.go === 'agent-m4').onclick();
  assert.equal(run.location.hash, '#agent-m4');
});
test("an agent's page says other people's work for it starts without asking, and that it tells you", () => {
  // **Whatever standing yes the facts still carry** (#2038): nobody is asked
  // now, so there is no one to let through and no Ask me each time.
  for (const standing of [[{ forWhom: 'yuki', name: 'Yuki' }], undefined]) {
    const run = loadCard([facts([], seat([])), agentsFacts([m3(standing ? { standing } : {})])], { ...asMia, hash: '#agent-m3' });
    const t = unescape(run.text());
    for (const words of ['Runs on', 'claude-mia · opus', 'Effort', 'Job', 'Not written yet', 'Soul', 'soul.md · edited',
      "Mia's agent", "Other people's work for m3", 'Starts without asking you',
      'Work another person or your envoy gives m3 starts at once, and m3 tells you in its chat with you who asked and what.']) {
      assert.ok(t.includes(words), words + ' in ' + t);
    }
    assert.ok(!t.includes('Ask me each time') && !t.includes('Answer 3') && !t.includes('Nobody'), t);
    assert.ok(!run.el('list').querySelectorAll('[data-standing]').length, t);
  }
});
test("a hash naming nobody's agent, or no screen, is not followed", () => {
  const run = loadCard([facts([], seat([])), agentsFacts([m3()])], { ...asMia, hash: '#agent-j9' });
  assert.ok(run.text().includes('That is not one of your agents.'), run.text());
  go(run, 'setup-later');
  assert.equal(workHeading(run), 'Work', 'a screen this version lacks is the Work tab');
});
test("a group's card follows no screen hash, and says where agents and setup are", () => {
  const run = loadCard([facts([row('t1')], YUKI), agentsFacts([m3()])], { ...asYuki, hash: '#agents' });
  const t = run.text();
  assert.deepEqual(tabs(run), []);
  assert.ok(t.includes('id="row-t1"'), 'its rows: ' + t);
  assert.equal(run.el('foot').textContent, 'Your agents and setup are in your own chat with each of your agents.');
});
test('a seat card asks for the agent facts once after its replay, and a group card never', async () => {
  // The lists' own ask (#1022 PR 3) is left out: see its test.
  const asked = (run) => payloads(run.sent).filter((p) => p.type !== 'opened');
  const seatCard = loadCard([facts([], seat([]))], { ...asMia, resolves: true });
  await Promise.resolve();
  assert.deepEqual(asked(seatCard), [{ v: 1, kind: 'agentconfig.ask_facts' }]);
  seatCard.arrive(facts([], seat([])));
  assert.equal(asked(seatCard).length, 1, 'once');
  const had = loadCard([facts([], seat([])), agentsFacts([m3()])], { ...asMia, resolves: true });
  await Promise.resolve();
  assert.equal(asked(had).length, 0, 'not when the replay held them');
  const group = loadCard([facts([row('t1')], YUKI)], { ...asYuki, resolves: true });
  await Promise.resolve();
  assert.equal(group.sent.length, 0, "a group's card is nobody's seat");
});
test('the Job page asks for the Job, shows it, and Save sends it with the sha it showed', () => {
  const run = loadCard([facts([], seat([])), agentsFacts([m3({ job: { title: 'Developer', sha: 's1' } })])],
    { ...asMia, hash: '#agent-m3-job', echo: false });
  assert.ok(unescape(run.text()).includes("Reading m3's job…"), run.text());
  assert.deepEqual(payloads(run.sent), [{ v: 1, kind: 'agentconfig.ask_job', agent: 'm3' }]);
  run.text();
  assert.equal(run.sent.length, 1, 'asked once');
  run.arrive({ v: 1, kind: 'agentconfig.job', agent: 'm3', title: 'Developer', details: 'Rust.', sha: 's1' });
  const t = run.text();
  assert.equal(valueOf(run, '[data-job]', jobField('title')), 'Developer', t);
  assert.equal(valueOf(run, '[data-job]', jobField('details')), 'Rust.', t);
  assert.ok(t.includes("Saved · it applies from m3&#39;s next reply") || t.includes("Saved · it applies from m3's next reply"), t);
  assert.ok(t.includes('reads the details at the start of every reply'), t);
  type(run, 'title', ' Delta Chat developer ');
  type(run, 'details', 'Expertise includes Rust.');
  run.el('list').querySelectorAll('[data-job-save]')[0].onclick();
  assert.deepEqual(payloads(run.sent)[1], {
    v: 1, kind: 'agentconfig.job_set', agent: 'm3', was: 's1',
    title: 'Delta Chat developer', details: 'Expertise includes Rust.',
  });
  assert.ok(run.text().includes('Saving…'), run.text());
});
test('a Job never written is not asked for, and saves with was null', () => {
  const run = loadCard([facts([], seat([])), agentsFacts([m3()])], { ...asMia, hash: '#agent-m3-job', echo: false });
  const t = run.text();
  assert.ok(t.includes('Not written yet'), t);
  assert.equal(run.sent.length, 0, 'nothing to ask for');
  type(run, 'title', 'Coach');
  run.el('list').querySelectorAll('[data-job-save]')[0].onclick();
  assert.equal(payloads(run.sent)[0].was, null);
});
test("a Job save's answer is said: saved, or not and why", async () => {
  const run = loadCard([facts([], seat([])), agentsFacts([m3()])], { ...asMia, hash: '#agent-m3-job', echo: false, resolves: true });
  await Promise.resolve();
  run.text();
  type(run, 'title', 'Coach');
  run.el('list').querySelectorAll('[data-job-save]')[0].onclick();
  run.arrive({ v: 1, kind: 'agentconfig.job_saved', agent: 'm3', ok: false, reason: 'the job title is one line' });
  assert.equal(valueOf(run, '[data-job]', jobField('title')), 'Coach', 'a refused save keeps what was typed: ' + run.text());
  assert.ok(run.text().includes('Not saved: the job title is one line'), run.text());
  run.el('list').querySelectorAll('[data-job-save]')[0].onclick();
  run.arrive({ v: 1, kind: 'agentconfig.job_saved', agent: 'm3', ok: true, sha: 's2' });
  const t = run.text();
  assert.ok(t.includes('Saved · it applies from'), t);
  assert.equal(valueOf(run, '[data-job]', jobField('title')), 'Coach', 'the page keeps what was saved, without asking: ' + t);
  assert.ok(!payloads(run.sent).some((p) => p.kind === 'agentconfig.ask_job'), JSON.stringify(payloads(run.sent)));
});
test("the Agents tab speaks the wire format's golden examples", () => {
  const yukiSeat = { people: { yuki: ['yukis-hash'] }, standing: { agent: 'j1', allowed: [] } };
  const run = loadCard([facts([], yukiSeat), EX.facts_seat, EX.job], { ...asYuki, hash: '#agents', echo: false });
  const t = run.text();
  assert.ok(t.includes('Unu - j1') && t.includes('Du - j2'), t);
  assert.ok(t.includes('other people&#39;s work starts without asking you'), t);
  const page = go(run, 'agent-j2');
  assert.ok(page.includes('Delta Chat developer'), page);
  assert.ok(page.includes("Yuki&#39;s agent") || page.includes("Yuki's agent"), page);
  const job = go(run, 'agent-j2-job');
  assert.equal(valueOf(run, '[data-job]', jobField('title')), 'Delta Chat developer', job);
  assert.equal(valueOf(run, '[data-job]', jobField('details')), 'Expertise includes Rust and the Delta Chat core.', job);
  assert.equal(run.sent.length, 0, 'the replayed Job matches the facts, so nothing is asked');
  // j1 has no Job yet: a save from its page is the example's, with its title
  // and details, for j1.
  go(run, 'agent-j1-job');
  type(run, 'title', EX.job_set.title);
  type(run, 'details', EX.job_set.details);
  run.el('list').querySelectorAll('[data-job-save]')[0].onclick();
  assert.deepEqual(payloads(run.sent), [{ ...EX.job_set, agent: 'j1' }]);
  run.arrive({ ...EX.job_saved, agent: 'j1' });
  assert.ok(run.text().includes('Saved'), run.text());
});
// **No This chat** (Yuki, 2026-10-13: "remove it"): Agents is every chat
// the person is in.
test("a seat card's Agents shows every chat's work, with no This chat", () => {
  const theirs = { to: 'm3', toName: 'm3', state: 'claimed' };
  const run = loadCard([facts([mias('t1', { ...theirs }), mias('t2', { ...theirs, room: 'crew' })], seat([]))], asMia);
  run.text();
  assert.deepEqual(scopes(run), [], 'Mine has no chats switch');
  const t = modeTo(run, 'agents');
  assert.deepEqual(scopes(run), [], 'and Agents none either');
  assert.ok(t.includes('id="row-t1"') && t.includes('id="row-t2"'), t);
});
test("Mine and Agents each hold every chat's", () => {
  const run = loadCard([facts([
    mias('t1'),
    mias('t2', { room: 'crew', to: 'm3', toName: 'm3', state: 'claimed' }),
    mias('t3', { room: 'crew' }),
    mias('t4', { room: 'crew', state: 'closed', legal: [] }),
    mias('t5', { to: 'm3', toName: 'm3', state: 'claimed' }),
  ], seat([]))], asMia);
  let t = modeTo(run, 'agents');
  assert.ok(t.includes('id="row-t5"') && t.includes('id="row-t2"'), t);
  t = modeTo(run, 'mine');
  assert.ok(t.includes('id="row-t1"') && t.includes('id="row-t3"') && t.includes('id="row-t4"'), 'Mine is every chat: ' + t);
});
test('every state lands in its section', () => {
  const others = { to: 'm3', toName: 'm3' };
  const rows = [
    mias('t1'),
    mias('t2', { state: 'claimed' }),
    mias('t3', { ...others }),
    mias('t4', { ...others, state: 'claimed' }),
    mias('t5', { ...others, state: 'asked' }),
    mias('t6', { state: 'closed', legal: [] }),
    mias('t7', { state: 'failed' }),
    mias('t8', { state: 'declined' }),
    mias('t9', { state: 'cancelled', legal: [] }),
  ];
  // A group's card (#932).
  const run = loadCard([facts(rows, { people: { mia: ['mias-hash'] } })], asMia);
  run.text();
  // **One list, then Done** (#1074): what needs you first.
  const group = run.text();
  const want = { t1: null, t2: null, t3: null, t4: null, t5: null, t6: 'Done', t7: 'Done', t8: 'Done', t9: 'Done' };
  for (const [id, sect] of Object.entries(want)) assert.ok(group.includes('id="row-' + id + '"') && sectionOf(run, id) === sect, id);
  assert.ok(group.indexOf('id="row-t2"') < group.indexOf('id="row-t3"'), 'what needs you first: ' + group);
  // A seat card's Mine, then Agents (#1022 PR 3).
  const own = loadCard([facts(rows, seat([]))], asMia);
  own.text();
  const mine = { t1: 'Someday', t2: 'Someday', t6: 'Done', t7: 'Done', t8: 'Done', t9: 'Done' };
  for (const [id, sect] of Object.entries(mine)) assert.equal(sectionOf(own, id), sect, id);
  const work = modeTo(own, 'agents');
  // **Agents is one list, with no headers** (#1074).
  for (const id of ['t3', 't4', 't5']) assert.ok(work.includes('id="row-' + id + '"') && sectionOf(own, id) === null, id);
});
test('Done shows the last 20, newest first', () => {
  const rows = [];
  for (let i = 1; i <= 25; i++) rows.push(mias('t' + i, { state: 'closed', legal: [], updatedAt: 1790000000 + i }));
  // A group's card holds its own chat's rows, and shows the last 20.
  const run = loadCard([facts(rows, { people: { mia: ['mias-hash'] } })], asMia);
  const t = run.text();
  assert.ok(t.includes('>Done <span class="c">last 20</span>'), t);
  assert.ok(t.includes('id="row-t25"') && t.includes('id="row-t6"') && !t.includes('id="row-t5"'), t);
  assert.ok(t.indexOf('id="row-t25"') < t.indexOf('id="row-t6"'), 'newest first');
  // A seat card is sent the last 20, and how many there are (#1022 PR 3).
  const own = loadCard([facts(rows.slice(5), { ...seat([]), counts: { done: 25 } })], asMia);
  const o = own.text();
  assert.ok(o.includes('>Done <span class="c">25</span>'), o);
  assert.ok(o.indexOf('id="row-t25"') < o.indexOf('id="row-t6"'), 'newest first');
  assert.equal(own.el('list').querySelectorAll('[data-more]').length, 1, 'and offers the rest');
});
test("a group's card has no scope switch", () => {
  const run = loadCard([facts([row('t1')], YUKI)], asYuki);
  run.text();
  assert.deepEqual(scopes(run), []);
});
test('a link to a row opens its page once, and lists it outlined', () => {
  const rows = [mias('t1'), mias('t2', { room: 'crew', to: 'm3', toName: 'm3', state: 'claimed' })];
  const run = loadCard([facts(rows, seat([]))], asMia);
  go(run, 'row-t2');
  assert.ok(pageOf(run).includes('<h1 class="ptitle">docs/plan.md</h1>'), 'its page: ' + run.text());
  backFromPage(run);
  assert.ok(run.text().includes('id="row-t2"'), run.text());
  // Outlined in the markup from the next redraw on, and the page stays shut.
  run.arrive(facts(rows, seat([])));
  assert.ok(run.text().includes('class="item focused" id="row-t2"'), run.text());
  assert.equal(pageOf(run), '', 'once per link');
});
test('a row opens its page, and ‹ Tasks closes it', () => {
  const run = loadCard([facts([row('t1', { title: 'review the plan' })], YUKI)], asYuki);
  openPage(run, 't1');
  assert.ok(pageOf(run).includes('<h1 class="ptitle">review the plan</h1>'), pageOf(run));
  backFromPage(run);
  assert.equal(pageOf(run), '');
});
test('each row wears its marker: a fixed tool for new and own work, and a mark for every other state', () => {
  const run = loadCard([facts([
    row('t7'),
    row('t8', { state: 'claimed', to: 'j3', toName: 'j3' }),
    row('t9', { state: 'claimed', from: 'j1', to: 'j1', toName: 'j1' }),
    row('t10', { state: 'asked' }),
    row('t11', { state: 'closed', legal: [] }),
    row('t12', { state: 'failed' }),
    row('t13', { state: 'declined' }),
    row('t14', { state: 'cancelled', legal: [] }),
    row('t15', { state: 'closed', legal: [], approval: { ref: 'installs:1', decide: false },
      notes: [{ by: 'Yuki', act: 'decided', at: 1, text: 'not allowed' }] }),
  ])]);
  const t = run.text();
  const mark = (id) => {
    const at = t.indexOf('id="row-' + id + '"');
    return t.slice(t.indexOf('<div class="mk" aria-hidden="true">', at) + 35).split('</div>')[0];
  };
  assert.equal(mark('t7'), '🧰', 'tool 7 % 8');
  assert.equal(mark('t8'), '⏳');
  assert.equal(mark('t9'), '⛏️', 'own work keeps its tool: 9 % 8');
  assert.equal(mark('t10'), '✋');
  assert.equal(mark('t11'), '✅');
  assert.equal(mark('t12'), '❌');
  assert.equal(mark('t13'), '↩️');
  assert.equal(mark('t14'), '🚫');
  assert.equal(mark('t15'), '🙅');
});
test('the page has no colour outside its tokens', () => {
  const css = html.match(/<style>([\s\S]*?)<\/style>/)[1];
  // Comments first: an issue number (#932) is not a colour.
  const rest = css.replace(/\/\*[\s\S]*?\*\//g, '').replace(/:root \{[^}]*\}/g, '');
  assert.ok(!/#[0-9a-fA-F]{3,8}\b/.test(rest), (rest.match(/[^\n]*#[0-9a-fA-F]{3,8}\b[^\n]*/) || [''])[0]);
  assert.match(css, /@media \(prefers-color-scheme: dark\)/);
});
// **A group's card takes no seat facts** (#1232's delta review; #1196's minor
// 3): any member of a group can send its card facts carrying `standing`, and
// Agent Config facts, so a card the harness didn't build as a seat ignores
// both. No Mine | Agents | Others, no standing-yes control, no agents. The
// same updates on a seat card draw them.
test("a group's card with forged standing and Agent Config facts draws no seat view", () => {
  const forYuki = row('t1', { to: 'm3', toName: 'm3', forName: 'Yuki', standing: { forWhom: 'yuki', allowed: false } });
  const updates = () => [facts([forYuki], seat([{ forWhom: 'yuki', name: 'Yuki' }])), agentsFacts([m3()])];
  const group = loadCard(updates(), { ...asMia, page: GROUP_HTML });
  group.text();
  assert.ok(!group.el('pills').innerHTML.includes('data-mode'), 'Mine | Agents | Others: ' + group.el('pills').innerHTML);
  openPage(group, 't1');
  assert.ok(!pageOf(group).includes('data-standing'), pageOf(group));
  assert.ok(!go(group, 'agents').includes('Tri - m3'), group.text());
  const own = loadCard(updates(), asMia);
  own.text();
  assert.ok(own.el('pills').innerHTML.includes('data-mode'), own.el('pills').innerHTML);
  modeTo(own, 'agents');
  openPage(own, 't1');
  // **Nor on a seat** (#2038): no standing-yes control anywhere.
  assert.ok(!pageOf(own).includes('data-standing'), pageOf(own));
  assert.ok(go(own, 'agents').includes('Tri - m3'), own.text());
});
// **A visitor of the group can't read its board** (#971 7b; Yuki,
// 2026-10-24): named in the facts by the selfAddr this card has for them,
// they see only that, and ask nothing; a member who isn't one sees the board.
test("a visitor of the group sees that visitors can't read its board, and nothing of it", () => {
  const theirs = facts([row('t1')], { visitorAddrs: ['anns-hash'] });
  const run = loadCard([theirs], { selfAddr: 'anns-hash', echo: false });
  const t = run.text();
  assert.ok(unescape(t).includes("Visitors can't read the group board."), t);
  assert.ok(!t.includes('id="row-t1"'), t);
  assert.equal(run.sent.length, 0, 'nothing asked for a visitor');
  const sams = loadCard([theirs], { selfAddr: 'sams-hash', echo: false });
  const s = sams.text();
  assert.ok(s.includes('id="row-t1"'), s);
  assert.ok(!s.includes("Visitors can't read"), s);
});
test("a group's card shows its envoys and their Job, and their notes here when asked", () => {
  const run = loadCard([facts([row('t1')], { ...YUKI, envoys: [VEX.envoy] })], { ...asYuki, echo: false });
  let t = run.text();
  assert.ok(t.includes('>Envoys <span class="c">1</span>'), t);
  assert.ok(unescape(t).includes("Trip envoy - e1 · Yuki's envoy"), t);
  assert.ok(t.includes('It follows only its Job, which Yuki sets'), t);
  assert.ok(t.includes('Trip planner') && t.includes('Ask before booking.'), t);
  press(run, '[data-envoy-notes]');
  assert.deepEqual(payloads(run.sent).pop(), VEX['ask-notes']);
  run.arrive(VEX['ask-notes']);
  assert.ok(run.text().includes('data-envoy-notes="e1"'), 'an ask coming back is no answer');
  run.arrive(VEX.notes);
  t = run.text();
  assert.ok(t.includes('data-envoy-note="e1"') && t.includes('>plan.md</button>'), t);
  press(run, '[data-envoy-note]');
  assert.deepEqual(payloads(run.sent).pop(), VEX['ask-note']);
  run.arrive(VEX['ask-note']);
  run.arrive(VEX.note);
  assert.ok(run.text().includes('Day 1: museum.'), run.text());
});
test("a decision's options are tapped on its row to decide, and Something else opens its page for words", () => {
  const run = loadCard([facts([decision('t1', { options: ['Thu 15', 'Fri 16'] })], ownSeat)], asYuki);
  run.text();
  assert.equal(sectionOf(run, 't1'), 'Decisions');
  tapOption(run, 't1', 'decide', 'Fri 16');
  assert.deepEqual(payloads(run.sent), [
    { type: 'act', id: 't1', action: 'decide', to: null, self: 'yukis-hash', note: 'Fri 16' },
  ]);
  const again = loadCard([facts([decision('t1', { options: ['Thu 15', 'Fri 16'] })], ownSeat)], asYuki);
  again.text();
  tapPlain(again, 't1', 'decide');
  assert.equal(again.sent.length, 0, 'Something else sends nothing yet');
  assert.ok(pageOf(again).includes('class="panswer"') && pageOf(again).includes('Write your answer'), pageOf(again));
  writeAnswer(again, 't1', 'Mon 19');
  pickOpt(again, 'Thu 15');
  decideOnPage(again, 't1');
  assert.deepEqual(payloads(again.sent).map((p) => p.note), ['Mon 19'], 'words win over a pick');
});
test('pick any sends every option picked', () => {
  const run = loadCard([facts([decision('t1', { options: ['Thu 15', 'Fri 16', 'Sat 17'], pickAny: true })], ownSeat)], asYuki);
  openPage(run, 't1');
  decideOnPage(run, 't1');
  assert.equal(run.sent.length, 0, 'nothing picked, nothing written');
  pickOpt(run, 'Thu 15');
  pickOpt(run, 'Fri 16');
  pickOpt(run, 'Sat 17');
  pickOpt(run, 'Sat 17');
  decideOnPage(run, 't1');
  assert.deepEqual(payloads(run.sent).map((p) => [p.action, p.note]), [['decide', 'Thu 15, Fri 16']]);
});
test('a question takes words, and Answer needs them; what is written survives new facts', () => {
  const rows = [decision('t1', { verb: 'answer', title: 'which hotel did you like?' })];
  const run = loadCard([facts(rows, ownSeat)], asYuki);
  openFromQuick(run, 't1');
  assert.ok(pageOf(run).includes('class="pbtn solid">Answer</button>') && pageOf(run).includes('placeholder="Your answer"'), pageOf(run));
  decideOnPage(run, 't1');
  assert.equal(run.sent.length, 0);
  assert.ok(pageOf(run).includes('Write your answer, then tap Answer.'), pageOf(run));
  writeAnswer(run, 't1', 'The Riverside');
  run.arrive(facts(rows, ownSeat));
  assert.equal(fieldValue(run, '.panswer'), 'The Riverside', 'kept');
  decideOnPage(run, 't1');
  assert.deepEqual(payloads(run.sent).map((p) => [p.action, p.note]), [['decide', 'The Riverside']]);
});
test("a person's deleted item says so on its page, with Restore", () => {
  const ago = Math.floor(WED / 1000) - 3600;
  const gone = loadCard([facts([mineAt('t1', { state: 'declined', deleted: true, legal: ['restore', 'reopen'], updatedAt: ago })], utcSeat)], { ...asYuki, now: WED });
  assert.ok(openPage(gone, 't1').includes('<div class="pstatus">Deleted · 1h</div>'), pageOf(gone));
  assert.deepEqual(labels(gone, 't1'), ['Restore']);
  tap(gone, 't1', 'restore');
  assert.deepEqual(payloads(gone.sent).map((p) => p.action), ['restore']);
});
test('away from your own chat, your item is shown and not answered', () => {
  const run = loadCard([facts([decision('t1', { options: ['Thu 15', 'Fri 16'] })], YUKI)], asYuki);
  run.text();
  assert.deepEqual(buttons(run, 't1').filter((a) => a === 'decide' || a === 'delete' || a === 'close'), []);
  const t = openPage(run, 't1');
  assert.ok(t.includes('From your own chat with your agent.'), t);
  assert.ok(!t.includes('data-decide') && !t.includes('data-opt'), t);
});
test("a person's items say what happened in their own words", () => {
  const decided = (verb, text) => row('t1', {
    kind: 'decision', verb, state: 'closed', legal: ['reopen'],
    notes: [{ by: 'Yuki', act: 'decided', at: 1790000000, text }],
  });
  const run = loadCard([facts([decided('decide', 'Fri 16')], ownSeat)], asYuki);
  assert.ok(run.text().includes('You decided: Fri 16'), run.text());
  const q = loadCard([facts([decided('answer', 'The Riverside')], ownSeat)], asYuki);
  assert.ok(q.text().includes('You answered: The Riverside'), q.text());
});
test("an answer its agent records reads as its person's", () => {
  const recorded = row('t1', {
    kind: 'decision', verb: 'decide', state: 'closed', legal: ['reopen'],
    notes: [{ by: 'j1', act: 'decided', at: 1790000000, text: 'Friday' }],
  });
  const mine = loadCard([facts([recorded], ownSeat)], asYuki);
  assert.ok(mine.text().includes('You decided: Friday'), mine.text());
  const theirs = loadCard([facts([recorded], YUKI)], { selfAddr: 'someone-else' });
  assert.ok(theirs.text().includes('Yuki decided: Friday'), theirs.text());
});
test('a seat card opens on Mine: Decisions, then Someday, with Done and Deleted folded', () => {
  const rows = [
    row('a1', { kind: 'decision', verb: 'decide', approval: { ref: 'x:1', decide: true }, legal: [], title: 'install ripgrep' }),
    row('t1', { kind: 'task', legal: LIVE_PERSONS, title: 'buy milk' }),
    row('t2', { kind: 'task', state: 'closed', legal: ['reopen'], title: 'old milk' }),
    row('t3', { kind: 'task', state: 'declined', deleted: true, legal: ['restore', 'reopen'], title: 'gone' }),
    agentRow('w1', { title: 'j1 work' }),
  ];
  const run = loadCard([facts(rows, ownSeat)], asYuki);
  const t = run.text();
  const at = ['Decisions', 'Someday', 'Done', 'Deleted'].map((n) => headAt(t, n));
  assert.ok(at.every((x, i) => x >= 0 && (i === 0 || x > at[i - 1])), JSON.stringify(at) + t);
  assert.ok(!t.includes('id="row-w1"'), 'the agent row is under Agents: ' + t);
  const pills = run.el('pills').innerHTML;
  assert.ok(pills.includes('Work <span class="cnt">(1)</span>'), pills);
  assert.ok(modeTo(run, 'agents').includes('id="row-w1"'), run.text());
});
test('Agents lists its work newest first, and what ended after it', () => {
  const rows = [
    agentRow('w1', { createdAt: 30, title: 'here live' }),
    agentRow('w2', { room: 'Trip', createdAt: 40, title: 'trip live' }),
    agentRow('w3', { state: 'closed', updatedAt: 50, legal: ['reopen'], title: 'here done' }),
  ];
  const run = loadCard([facts(rows, { ...ownSeat, counts: { agents: 1 } })], asYuki);
  let t = modeTo(run, 'agents');
  assert.ok(t.indexOf('id="row-w2"') >= 0 && t.indexOf('id="row-w2"') < t.indexOf('id="row-w1"'), 'newest made first: ' + t);
  assert.ok(t.indexOf('id="row-w1"') < t.indexOf('id="row-w3"'), 'what ended after it: ' + t);
  assert.equal(run.el('foot').textContent, "Only chats you're in.");
});
test('the Work title line counts the list shown and switches Mine, Agents and Others', () => {
  const rows = [
    row('t1', { kind: 'task', legal: LIVE_PERSONS, title: 'buy milk' }),
    agentRow('w1', { title: 'j1 work' }),
    row('g1', { kind: 'task', given: true, giverName: 'Yuki', from: 'yuki', fromName: 'Yuki', to: 'sam', toName: 'Sam', title: 'pack the kit' }),
  ];
  const run = loadCard([facts(rows, ownSeat)], asYuki);
  run.text();
  const pills = run.el('pills').innerHTML;
  assert.ok(pills.includes('Work <span class="cnt">('), pills);
  assert.deepEqual(run.el('pills').querySelectorAll('[data-mode]').map((b) => b.dataset.mode), ['mine', 'agents', 'others']);
  assert.equal(run.el('pills').querySelectorAll('[data-showing]').length, 0, 'no Open / All');
  assert.ok(run.el('sub').hidden || !run.el('sub').textContent, 'the title line is the heading');
  for (const [mode, id] of [['agents', 'w1'], ['others', 'g1'], ['mine', 't1']]) {
    const t = modeTo(run, mode);
    assert.ok(t.includes('id="row-' + id + '"'), mode + ': ' + t);
    assert.ok(run.el('pills').innerHTML.includes('aria-pressed="true">' + mode[0].toUpperCase() + mode.slice(1) + '<'), mode);
  }
});
test('Show 20 more asks once for the next page, and a page adds to its list once, and facts win', async () => {
  const done = (k) => row('d' + k, { kind: 'task', state: 'closed', legal: ['reopen'], updatedAt: 100 - k, title: 'done ' + k });
  const first = Array.from({ length: 20 }, (_, i) => done(i + 1));
  const rest = Array.from({ length: 5 }, (_, i) => done(i + 21));
  const run = loadCard([facts(first, { ...ownSeat, counts: { done: 25 } })], { ...asYuki, resolves: true });
  await Promise.resolve();
  run.text();
  const more = () => run.el('list').querySelectorAll('[data-more]');
  more()[0].onclick();
  const asks = () => payloads(run.sent).filter((p) => p.type === 'more');
  assert.deepEqual(asks(), [{ type: 'more', list: 'done', before: 'd20' }]);
  run.text();
  assert.equal(more().length, 0, 'one ask at a time');
  run.arrive({ type: 'page', list: 'done', rows: rest, more: false });
  let t = run.text();
  for (let k = 1; k <= 25; k++) assert.ok(t.includes('id="row-d' + k + '"'), 'd' + k + ': ' + t);
  assert.equal(more().length, 0, 'none left to show');
  run.arrive({ type: 'page', list: 'done', rows: rest, more: false });
  assert.equal((run.text().match(/id="row-d21"/g) || []).length, 1, 'a page twice adds once');
  run.arrive(facts([...first, row('d21', { kind: 'task', legal: LIVE_PERSONS, title: 'done 21' })], { ...ownSeat, counts: { done: 24 } }));
  t = run.text();
  assert.equal(sectionOf(run, 'd21'), 'Someday', 'the facts win: ' + t);
  assert.equal((t.match(/id="row-d21"/g) || []).length, 1, t);
  const early = loadCard([facts(first, { ...ownSeat, counts: { done: 25 } }), { type: 'page', list: 'done', rows: rest, more: false }], asYuki);
  assert.ok(!early.text().includes('id="row-d21"'), 'a page in the replay is an old one');
});
test('a seat card asks for its lists once it has replayed, and a group card does not', async () => {
  const opened = (run) => payloads(run.sent).filter((p) => p.type === 'opened');
  const seatCard = loadCard([facts([row('t1', { kind: 'task', legal: LIVE_PERSONS })], ownSeat)], { ...asYuki, resolves: true });
  assert.deepEqual(opened(seatCard), [], 'not before the replay is done');
  await Promise.resolve();
  assert.deepEqual(opened(seatCard), [{ type: 'opened' }]);
  const before = seatCard.text();
  seatCard.arrive({ type: 'opened' });
  assert.equal(seatCard.text(), before, 'an opened update changes nothing');
  seatCard.arrive(facts([row('t1', { kind: 'task', legal: LIVE_PERSONS })], ownSeat));
  seatCard.text();
  assert.equal(opened(seatCard).length, 1, 'once per open');
  const group = loadCard([facts([row('t1')], YUKI)], { ...asYuki, resolves: true });
  await Promise.resolve();
  assert.deepEqual(opened(group), [], "a group's card is pushed every move");
  const bare = loadCard([], { ...asYuki, resolves: true });
  await Promise.resolve();
  // With nothing handed over, a quiet moment first: Parla's history comes
  // after its promise (#2221).
  assert.deepEqual(opened(bare), [], 'not before a quiet moment');
  for (const t of bare.timers.filter((x) => x.ms === 1200)) t.f();
  assert.deepEqual(opened(bare), [{ type: 'opened', none: true }]);
});
test('a link to a row opens it in its own list', () => {
  const t9 = agentRow('t9', { state: 'closed', legal: ['reopen'], title: 'old work' });
  const run = loadCard([facts([row('t1', { kind: 'task', legal: LIVE_PERSONS }), t9], ownSeat)], { ...asYuki, hash: '#row-t9' });
  assert.ok(pageOf(run).includes('old work'), pageOf(run));
  const t = backFromPage(run);
  const pills = run.el('pills').innerHTML;
  assert.ok(pills.includes('data-mode="agents" aria-pressed="true"'), pills);
  assert.ok(t.includes('id="row-t9"'), t);
});
test('a row the facts slide out after a page stays in its list, and a last page ends Show 20 more', async () => {
  const done = (k, over = {}) =>
    row('d' + k, { kind: 'task', state: 'closed', legal: ['reopen'], updatedAt: 100 - k, title: 'done ' + k, ...over });
  const first = Array.from({ length: 20 }, (_, i) => done(i + 1));
  const run = loadCard([facts(first, { ...ownSeat, counts: { done: 25 } })], { ...asYuki, resolves: true });
  await Promise.resolve();
  run.text();
  run.arrive({ type: 'page', list: 'done', rows: Array.from({ length: 5 }, (_, i) => done(i + 21)), more: false });
  // A row ends: the facts carry it and d1..d19, and d20 slid out of the 20.
  run.arrive(facts([done(0, { updatedAt: 200 }), ...first.slice(0, 19)], { ...ownSeat, counts: { done: 26 } }));
  const t = run.text();
  for (let k = 0; k <= 25; k++) assert.ok(t.includes('id="row-d' + k + '"'), 'd' + k + ': ' + t);
  assert.equal(run.el('list').querySelectorAll('[data-more]').length, 0, 'all 26 are shown');
  // A page that says there are no more ends the asking, until new facts.
  const short = loadCard([facts(first, { ...ownSeat, counts: { done: 25 } })], { ...asYuki, resolves: true });
  await Promise.resolve();
  short.text();
  short.el('list').querySelectorAll('[data-more]')[0].onclick();
  short.arrive({ type: 'page', list: 'done', rows: [done(21)], more: false });
  short.text();
  assert.equal(short.el('list').querySelectorAll('[data-more]').length, 0, 'no more after a last page');
});
test("Agents pages its history on from the oldest row the card holds", async () => {
  const away = Array.from({ length: 20 }, (_, i) =>
    agentRow('a' + (i + 1), { state: 'closed', legal: ['reopen'], room: 'Trip', updatedAt: 100 - i }));
  const run = loadCard([facts(away, { ...ownSeat, counts: { agents: 25 } })], { ...asYuki, resolves: true });
  await Promise.resolve();
  const t = modeTo(run, 'agents');
  assert.ok(t.includes('>Done <span class="c">25</span>'), t);
  run.el('list').querySelectorAll('[data-more]')[0].onclick();
  assert.deepEqual(payloads(run.sent).filter((p) => p.type === 'more'), [
    { type: 'more', list: 'agents', before: 'a20' },
  ]);
  const older = Array.from({ length: 5 }, (_, i) =>
    agentRow('h' + i, { state: 'closed', legal: ['reopen'], updatedAt: 50 - i }));
  run.arrive({ type: 'page', list: 'agents', rows: older, more: false });
  const after = run.text();
  for (let k = 0; k < 5; k++) assert.ok(after.includes('id="row-h' + k + '"'), 'h' + k + ': ' + after);
});

// **Marked rows first** (#1649): stat, then urgent, then the rest as before,
// in Agents and on a group's card.
test("marked rows go first, stat then urgent, in Agents and on a group's card", () => {
  const theirs = { kind: 'agent', to: 'm3', toName: 'm3', toWhose: 'mia', state: 'claimed' };
  const rows = [
    mias('t1', { ...theirs, createdAt: 30 }),
    mias('t2', { ...theirs, createdAt: 10, mark: { level: 'urgent', by: 'mia' } }),
    mias('t3', { ...theirs, createdAt: 20, mark: { level: 'stat', by: 'mia' } }),
    mias('t4', { ...theirs, createdAt: 40 }),
  ];
  const run = loadCard([facts(rows, seat([]))], asMia);
  inOrder(modeTo(run, 'agents'), ['id="row-t3"', 'id="row-t2"', 'id="row-t4"', 'id="row-t1"']);
  const group = loadCard([facts(rows, YUKI)], asYuki);
  inOrder(group.text(), ['id="row-t3"', 'id="row-t2"', 'id="row-t1"', 'id="row-t4"']);
});
