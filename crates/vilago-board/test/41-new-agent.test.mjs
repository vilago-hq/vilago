// The tasks app's tests for app/parts/41-new-agent.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { choicesOf } from './harness.mjs';
import { EX, clone, HEX, unescape } from './harness.mjs';
import { loadCard, payloads, row, facts } from './harness.mjs';
import { asYuki, type, yukisSeat, press } from './harness.mjs';
import { sets, walkNew, created, answer } from './harness.mjs';
import { BUILT_PAGE, setupCard, claudeStarts, shows } from './harness.mjs';
import { WED } from './harness.mjs';
// **An envoy from New agent** (#971 PR 3a): chosen on the Job step, offered
// no Codex provider, named on Create, and sent as `envoy: true`.
test('New agent makes an envoy, and offers it no Codex provider', () => {
  const f = clone(EX.facts);
  f.providers = [...f.providers, { ...f.providers[0], name: 'cx', kind: 'codex' }];
  const run = loadCard([facts([], yukisSeat), f], { ...asYuki, hash: '#new-agent' });
  run.text();
  sets(run, '[data-new]', 'Door');
  press(run, '[data-new-envoy]', (b) => b.dataset.newEnvoy === '1');
  assert.ok(run.text().includes('An envoy has no shell'), run.text());
  // **And that its Job is its only standing instructions, and public**
  // (#971 transparency).
  assert.ok(unescape(run.text()).includes("Its Job is its only standing instructions, and it's public"), run.text());
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'runs');
  assert.ok(!run.text().includes('value="cx"'), 'Codex is offered to an envoy');
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'create');
  assert.ok(run.text().includes('Create this envoy?'), run.text());
  press(run, '[data-new-create]');
  assert.equal(created(run)[0].envoy, true);
});
// **Which group an envoy is for** (#971 dedicated envoys, design §1):
// asked once on the Job step with Envoy on, Not yet first, the one picked
// named on Create and sent; switching to Agent sends none.
test('New agent asks which group an envoy is for, and sends the one picked', () => {
  const run = loadCard([facts([], yukisSeat), EX.facts], { ...asYuki, hash: '#new-agent' });
  run.text();
  sets(run, '[data-new]', 'Trip envoy');
  press(run, '[data-new-envoy]', (b) => b.dataset.newEnvoy === '1');
  run.text();
  assert.equal(payloads(run.sent).filter((p) => p.type === 'envoyGroups').length, 1, 'asked once');
  run.arrive({ type: 'envoyGroups', groups: [{ conv: 'g1', name: 'Trip' }, { conv: 'g2', name: 'Hikes' }] });
  const t = run.text();
  assert.ok(t.includes('Which group is it for?'), t);
  const g = choicesOf(run, 'new-group');
  assert.ok(g.indexOf('Not yet') > -1 && g.indexOf('Not yet') < g.indexOf('>Trip<'), g);
  const sel = run.el('list').querySelectorAll('[data-new-group]')[0];
  sel.value = 'g1';
  sel.onchange();
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'runs');
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'create');
  assert.ok(run.text().includes('and joins Trip'), run.text());
  press(run, '[data-new-create]');
  assert.equal(created(run)[0].group, 'g1');
  assert.equal(payloads(run.sent).filter((p) => p.type === 'envoyGroups').length, 1, 'asked once');
});
// **A group a draft kept, no longer one of the person's** (PR 2's review,
// M3): the picker shows Not yet, no group is sent, and Start again asks for
// the groups again.
test("a draft's group no longer listed is not sent, and Start again asks again", () => {
  const draft = { step: 'job', title: 'Trip envoy', details: '', envoy: true, group: 'gone',
    provider: EX.facts.providers[0].name, model: null, request: 'ab12cd34ab12cd34', row: null, from: null,
    create: null, filled: false, sent: false, done: false };
  const storage = new Map([['vilago.tasks.newagent', JSON.stringify(draft)]]);
  const run = loadCard([facts([], yukisSeat), EX.facts], { ...asYuki, hash: '#new-agent', storage });
  run.text();
  run.arrive({ type: 'envoyGroups', groups: [{ conv: 'g1', name: 'Trip' }] });
  run.text();
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'runs');
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'create');
  assert.ok(!run.text().includes('and joins'), run.text());
  press(run, '[data-new-create]');
  assert.equal(created(run)[0].group, undefined, 'a group not listed was sent');
  run.arrive({ v: 1, kind: 'agentconfig.created', request: created(run)[0].request, ok: false, reason: 'not made' });
  press(run, '[data-new-again]');
  run.text();
  assert.equal(payloads(run.sent).filter((p) => p.type === 'envoyGroups').length, 2, 'asked again');
});
test('an agent made in New agent is sent with no group', () => {
  const run = loadCard([facts([], yukisSeat), EX.facts], { ...asYuki, hash: '#new-agent' });
  run.text();
  sets(run, '[data-new]', 'Helper');
  press(run, '[data-new-envoy]', (b) => b.dataset.newEnvoy === '1');
  run.arrive({ type: 'envoyGroups', groups: [{ conv: 'g1', name: 'Trip' }] });
  run.text();
  const sel = run.el('list').querySelectorAll('[data-new-group]')[0];
  sel.value = 'g1';
  sel.onchange();
  press(run, '[data-new-envoy]', (b) => b.dataset.newEnvoy === '0');
  assert.ok(!run.text().includes('Which group is it for?'), run.text());
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'runs');
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'create');
  press(run, '[data-new-create]');
  assert.equal(created(run)[0].group, undefined);
  assert.equal(created(run)[0].envoy, undefined);
});
// **The new-agent flow** (j2's review on #1602): "did not answer" belongs to
// an ask that went unanswered, not to the moment before the card's own ask
// has come back to it. That page says "Asking ..." and then gives up.
test("the new-agent flow says Asking until its ask is answered or given up on", () => {
  let clock = WED;
  const f = clone(EX.facts);
  const run = loadCard([facts([], yukisSeat), f], { ...asYuki, hash: '#new-agent', echo: true, now: () => clock });
  run.text();
  sets(run, '[data-new]', 'Delta Chat developer');
  const runs = unescape(press(run, '[data-newstep]', (b) => b.dataset.newstep === 'runs'));
  assert.ok(runs.includes('Asking cc for its models'), runs);
  assert.ok(!runs.includes('did not answer'), 'not before its ask is answered: ' + runs);
  const wake = run.timers.filter((x) => x.ms === 100050).pop();
  assert.ok(wake, JSON.stringify(run.timers.map((x) => x.ms)));
  clock += 100001;
  wake.f();
  const after = unescape(run.text());
  assert.ok(!after.includes('Asking cc for its models'), after);
  assert.ok(after.includes('cc did not answer with its models'), after);
});
test("a new agent starts on the facts' default, and the founder's says whose (#996)", () => {
  const f = clone(EX.facts);
  f.providers.push({ name: 'claude-yuki', kind: 'claude-code', whose: 'founder', owner: 'Yuki', model: 'sonnet', works: true, held: null, refused: null });
  f.default_provider = 'claude-yuki';
  const run = loadCard([facts([], yukisSeat), f], { ...asYuki, hash: '#new-agent' });
  // walkNew's steps, with the Runs on step's text kept.
  run.text();
  sets(run, '[data-new]', 'Delta Chat developer');
  const d = run.el('list').querySelectorAll('[data-new]').find((n) => n.dataset.new === 'details');
  d.value = 'Expertise includes Rust.';
  d.oninput();
  const runs = unescape(press(run, '[data-newstep]', (b) => b.dataset.newstep === 'runs'));
  assert.ok(runs.includes("claude-yuki (Yuki's)"), runs);
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'create');
  press(run, '[data-new-create]');
  assert.equal(created(run)[0].provider, 'claude-yuki', 'it started on the default');
});
test("a hold's time is said on the phone's clock, as the Jobs tab says one", () => {
  const { untilWords } = loadCard([facts([], yukisSeat), EX.facts], { ...asYuki, hash: '#setup', page: BUILT_PAGE }).sandbox;
  const now = new Date(2026, 9, 10, 9, 0).getTime();
  assert.equal(untilWords(new Date(2026, 9, 10, 15, 15).getTime() / 1000, now), '15:15');
  assert.equal(untilWords(new Date(2026, 9, 11, 7, 40).getTime() / 1000, now), 'tomorrow 7:40');
  assert.equal(untilWords(new Date(2026, 9, 16, 17, 0).getTime() / 1000, now), 'Fri 17:00');
});
test("the wire format's Claude updates draw the app's screens", () => {
  const run = setupCard('#setup-claude');
  run.text();
  press(run, '[data-claude-start]');
  const request = claudeStarts(run)[0].request;
  run.arrive({ ...HEX.claude_fetching, request });
  assert.ok(run.text().includes('Fetching Claude Code'));
  run.arrive({ ...HEX.claude_link, request });
  assert.ok(run.text().includes('Sign in to Claude'));
  const failed = setupCard('#setup-claude');
  failed.text();
  press(failed, '[data-claude-start]');
  failed.arrive({ ...HEX.claude_failed, request: claudeStarts(failed)[0].request });
  assert.ok(unescape(failed.text()).includes(HEX.claude_failed.reason));
});
