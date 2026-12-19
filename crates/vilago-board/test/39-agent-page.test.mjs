// The tasks app's tests for app/parts/39-agent-page.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { choicesOf } from './harness.mjs';
import { valueOf, unescape } from './harness.mjs';
import { EX, clone, asIs, loadCard } from './harness.mjs';
import { payloads, row, facts, modeTo } from './harness.mjs';
import { openPage, pageOf, YUKI, asYuki } from './harness.mjs';
import { tap, asMia, seat, lit } from './harness.mjs';
import { m3, agentsFacts, go, type } from './harness.mjs';
import { mias, yukisSeat, goldenCard, press } from './harness.mjs';
import { sets, sentKinds, answer, opened } from './harness.mjs';
import { requests, field, peopleCard, WED } from './harness.mjs';
test("an agent's page offers Change on Runs on and Effort, and Edit on Soul", () => {
  const run = goldenCard('#agent-j2');
  const gos = run.text() && run.el('list').querySelectorAll('[data-go]').map((b) => b.dataset.go);
  for (const g of ['agent-j2-model', 'agent-j2-effort', 'agent-j2-soul', 'agent-j2-job']) assert.ok(gos.includes(g), g + ' in ' + gos);
});
// **Prices are micro-dollars on the wire** (#1663): the harness sends whole
// numbers only, because a fraction has no canonical form the card can write
// back alike, and a payload with one went out unsigned and was dropped --
// which is what left the Model step and the effort page waiting for ever. The
// card must divide, and Cheapest must still order by real money.
//
// Seen failing before the fix: `priceText` printed the raw micro-dollars,
// "$50000.00 in · $400000.00 out".
test('a model list with micro-dollar prices shows dollars', () => {
  const run = goldenCard('#agent-j2-model', [], { echo: true });
  press(run, '[data-flow-next]', (b) => b.dataset.flowNext === 'model');
  run.arrive(EX.models);
  const t = run.text();
  // The golden facts' maker filter leaves DeepSeek showing: $0.02 in, $0.60
  // out, from 20000 and 600000 micro-dollars.
  assert.ok(t.includes('$0.02 in · $0.60 out'), 'dollars, not micro-dollars: ' + t);
  assert.ok(!t.includes('600000'), 'no raw micro-dollars: ' + t);
});

// **An ask the harness never answers** (#1196 follow-up): before this, the
// model step and the effort page said "Asking …" for ever, because nothing on
// the page could give up. Seen failing with MODELS_WAIT_MS at 100000 and the
// give-up branch removed: the page kept saying "Asking openrouter".
test('a model list the harness never answers is given up on, and can be asked again', () => {
  let clock = WED;
  const run = goldenCard('#agent-j2-model', [], { echo: true, now: () => clock });
  let t = run.text();
  press(run, '[data-flow-next]', (b) => b.dataset.flowNext === 'model');
  assert.ok(sentKinds(run).includes('agentconfig.ask_models'), 'asks for the list');
  t = run.text();
  assert.ok(t.includes('Asking openrouter for its models'), t);
  assert.ok(!t.includes('did not answer'), t);
  // The redraw that gives up is armed for the moment the wait ends.
  const wake = run.timers.filter((x) => x.ms === 100050);
  assert.equal(wake.length, 1, JSON.stringify(run.timers.map((x) => x.ms)));
  clock += 99999;
  t = run.text();
  assert.ok(t.includes('Asking openrouter for its models'), 'still waiting: ' + t);
  clock += 2;
  wake[0].f();
  t = run.text();
  assert.ok(!t.includes('Asking openrouter for its models'), 'given up: ' + t);
  assert.ok(t.includes('openrouter did not answer with its models'), t);
  assert.ok(t.includes('data-ask-again="1"'), 'an ask again to tap: ' + t);
  // Tapping it asks once more, and the page waits again.
  const asks = () => payloads(run.sent).filter((p) => p.kind === 'agentconfig.ask_models').length;
  const before = asks();
  t = press(run, '[data-ask-again]');
  assert.equal(asks(), before + 1, 'asked again');
  assert.ok(t.includes('Asking openrouter for its models'), t);
});
// **A reopened card** (j2's review on #1602): `asking` comes from the card's
// update history, so it outlives the page, but the moment of the ask does
// not. A card opened after an unanswered ask must still give up on it: its
// wait starts when the page first sees the ask.
test('a reopened card with an unanswered ask gives up on it, and can ask again', () => {
  let clock = WED;
  const ask = asIs({ v: 1, kind: 'agentconfig.ask_models', provider: 'openrouter' });
  const run = goldenCard('#agent-j2-model', [ask], { echo: true, now: () => clock });
  let t = run.text();
  press(run, '[data-flow-next]', (b) => b.dataset.flowNext === 'model');
  t = run.text();
  assert.ok(t.includes('Asking openrouter for its models'), t);
  assert.ok(!t.includes('did not answer'), t);
  // Nothing was sent: the ask is the replay's, and `asking` still holds.
  assert.ok(!sentKinds(run).includes('agentconfig.ask_models'), 'asks nothing: ' + sentKinds(run));
  const wake = run.timers.filter((x) => x.ms === 100050);
  assert.equal(wake.length, 1, JSON.stringify(run.timers.map((x) => x.ms)));
  clock += 100001;
  wake[0].f();
  t = run.text();
  assert.ok(!t.includes('Asking openrouter for its models'), 'given up: ' + t);
  assert.ok(t.includes('openrouter did not answer with its models'), t);
  assert.ok(t.includes('data-ask-again="1"'), 'an ask again to tap: ' + t);
});
// The same wait on the effort page, which reads the same list: it must not
// offer "The model's default" as the only rung for ever either.
test('the effort page gives up on a list that never comes, and says why', () => {
  let clock = WED;
  const run = goldenCard('#agent-j2-effort', [], { echo: true, now: () => clock });
  let t = run.text();
  assert.ok(t.includes('Asking openrouter which effort levels its models take'), t);
  clock += 100001;
  const wake = run.timers.filter((x) => x.ms === 100050).pop();
  assert.ok(wake, JSON.stringify(run.timers.map((x) => x.ms)));
  wake.f();
  t = run.text();
  assert.ok(!t.includes('Asking openrouter which effort levels'), 'given up: ' + t);
  assert.ok(t.includes('did not answer with its models, so its effort levels are not known'), t);
});
test('Change the model walks Provider, Model and Effort, and applies the golden example', () => {
  const run = goldenCard('#agent-j2-model', [], { echo: true });
  let t = run.text();
  assert.ok(t.includes('Which provider?') && t.includes('Now: openrouter · z-ai/glm-5.3-flash'), t);
  assert.equal(lit(run), 'agents', 'the bar, Agents lit (#1105)');
  t = press(run, '[data-flow-next]', (b) => b.dataset.flowNext === 'model');
  assert.ok(sentKinds(run).includes('agentconfig.ask_models'), 'asks for the list');
  run.arrive(EX.models);
  t = run.text();
  assert.ok(t.includes('Which model on openrouter?') && t.includes('DeepSeek V4.1 Flash'), t);
  press(run, '[data-model-i]', (b) => b.dataset.modelI === '1');
  t = press(run, '[data-flow-next]', (b) => b.dataset.flowNext === 'effort');
  assert.ok(t.includes('How hard should it think?'), t);
  press(run, '[data-effort-i]', (b) => b.dataset.effortI === '1');
  t = press(run, '[data-apply]');
  const apply = payloads(run.sent).find((p) => p.kind === 'agentconfig.apply');
  assert.deepEqual(apply, EX.apply);
  assert.ok(t.includes('Applying'), t);
  run.arrive(EX.result_ok);
  t = run.text();
  assert.ok(t.includes('Done') && t.includes('now runs on openrouter · deepseek/deepseek-v4.1-flash, effort high'), t);
  assert.ok(t.includes('Finished? Close the app with ‹ at the top.'), t);
  press(run, '[data-flow-done]');
  assert.equal(run.location.hash, '#agent-j2');
});
test('a refused change says why, and Start again goes back to the provider', () => {
  const run = goldenCard('#agent-j2-model', [EX.models]);
  press(run, '[data-flow-next]', (b) => b.dataset.flowNext === 'model');
  press(run, '[data-model-i]', (b) => b.dataset.modelI === '1');
  press(run, '[data-flow-next]', (b) => b.dataset.flowNext === 'effort');
  press(run, '[data-apply]');
  run.arrive(EX.result_refused);
  let t = run.text();
  assert.ok(t.includes('Not changed') && t.includes('a pin wins over a switch'), t);
  t = press(run, '[data-flow-again]');
  assert.ok(t.includes('Which provider?'), t);
});
test('the provider pull-down lists only the facts\' providers, and a pinned agent goes straight to effort', () => {
  const pinned = clone(EX.facts);
  pinned.agents[1].pinned = 'openrouter';
  const run = loadCard([facts([], yukisSeat), pinned, EX.models], { ...asYuki, hash: '#agent-j2-model' });
  const t = run.text();
  const p = choicesOf(run, 'flow-provider');
  assert.ok(/data-field-pick="cc"[^>]* disabled/.test(p) && /data-field-pick="openrouter"/.test(p), p);
  assert.ok(t.includes('is pinned to openrouter'), t);
  const e = press(run, '[data-flow-next]', (b) => b.dataset.flowNext === 'model');
  assert.ok(e.includes('How hard should it think?'), 'no model step for a pinned agent: ' + e);
});
test('leaving the model step sends the filters once, when they changed', () => {
  const run = goldenCard('#agent-j2-model', [EX.models]);
  press(run, '[data-flow-next]', (b) => b.dataset.flowNext === 'model');
  press(run, '[data-flow-next]', (b) => b.dataset.flowNext === 'effort');
  assert.ok(!sentKinds(run).includes('agentconfig.prefs'), 'unchanged: nothing sent');
  press(run, '[data-flowstep]', (b) => b.dataset.flowstep === 'model');
  press(run, '[data-agentready]');
  press(run, '[data-flow-next]', (b) => b.dataset.flowNext === 'effort');
  const prefs = payloads(run.sent).filter((p) => p.kind === 'agentconfig.prefs');
  assert.equal(prefs.length, 1);
  assert.equal(prefs[0].prefs.agent_ready, false);
});
test('a model with no fixed colour offers Icon colour, which sends the pick', () => {
  const run = goldenCard('#agent-j2-model', [EX.models]);
  press(run, '[data-flow-next]', (b) => b.dataset.flowNext === 'model');
  press(run, '[data-model-i]', (b) => b.dataset.modelI === '1');
  let t = press(run, '[data-flow-next]', (b) => b.dataset.flowNext === 'colour');
  assert.ok(t.includes('Icon colour') && t.includes('deepseek/deepseek-v4.1-flash'), t);
  press(run, '[data-swatch]', (b) => b.dataset.swatch === '2');
  t = press(run, '[data-colour-use]');
  const c = payloads(run.sent).find((p) => p.kind === 'agentconfig.color');
  assert.equal(c.model, 'deepseek/deepseek-v4.1-flash');
  assert.match(c.color, /^#[0-9a-f]{6}$/);
  assert.ok(t.includes('Which model on openrouter?'), 'back on the model step: ' + t);
});
test('the Fastest sort asks how fast the models are', () => {
  const run = goldenCard('#agent-j2-model', [EX.models]);
  press(run, '[data-flow-next]', (b) => b.dataset.flowNext === 'model');
  const sel = run.el('list').querySelectorAll('[data-sort]')[0];
  const opts = choicesOf(run, 'sort').match(/data-field-pick="(\d+)"[^>]*>Fastest</);
  assert.ok(opts, 'Fastest is offered when the list has speeds');
  sets(run, '[data-sort]', opts[1]);
  assert.ok(sentKinds(run).includes('agentconfig.ask_speeds'), sentKinds(run).join());
  assert.ok(sel);
});
test('the effort page applies a level on the model it runs now', () => {
  const run = goldenCard('#agent-j2-effort', [EX.models]);
  let t = run.text();
  assert.ok(t.includes('On openrouter · z-ai/glm-5.3-flash, the model j2 runs now'), t);
  assert.ok(t.includes('Nothing to change'), 'the effort it has is no change: ' + t);
  const glm = EX.models.models.findIndex((m) => m.id === 'z-ai/glm-5.3-flash');
  assert.ok(glm >= 0);
  // The example lists no levels for this model: only its default is offered.
  assert.ok(t.includes('only its default is offered'), t);
  const j1 = goldenCard('#agent-j1-effort', [{ ...EX.models, provider: 'cc', models: [{ id: 'sonnet', efforts: ['low', 'high'] }] }]);
  press(j1, '[data-eff-i]', (b) => b.dataset.effI === '0');
  t = press(j1, '[data-eff-apply]');
  const apply = payloads(j1.sent).find((p) => p.kind === 'agentconfig.apply');
  assert.deepEqual(apply.to, { provider: 'cc', model: 'sonnet', effort: 'low' });
  assert.deepEqual(apply.was, { provider: 'cc', model: 'sonnet', effort: 'high' });
  assert.ok(t.includes('Applying'), t);
});
test('the soul page asks for the soul, saves it against the sha shown, and goes back to the default', () => {
  const run = goldenCard('#agent-j2-soul');
  let t = run.text();
  assert.ok(unescape(t).includes("Asking for j2's soul…"), t);
  assert.ok(sentKinds(run).includes('agentconfig.ask_soul'));
  run.arrive(EX.soul);
  t = run.text();
  assert.ok(valueOf(run, '[data-soul]').includes('Have opinions.'), t);
  const field = run.el('list').querySelectorAll('[data-soul]')[0];
  field.value = '# Who you are\n\nBe brief.';
  field.oninput();
  press(run, '[data-soul-save]');
  const set = payloads(run.sent).find((p) => p.kind === 'agentconfig.soul_set');
  assert.deepEqual(set, { v: 1, kind: 'agentconfig.soul_set', agent: 'j2', was: EX.soul.sha, text: '# Who you are\n\nBe brief.' });
  assert.ok(!run.text().includes('data-soul-default'), 'no Back to the default while a save is out');
  run.arrive({ v: 1, kind: 'agentconfig.soul_saved', agent: 'j2', ok: true, sha: 'b'.repeat(64) });
  press(run, '[data-soul-default]');
  const back = payloads(run.sent).filter((p) => p.kind === 'agentconfig.soul_set').pop();
  assert.deepEqual(back, { v: 1, kind: 'agentconfig.soul_set', agent: 'j2', was: 'b'.repeat(64), text: null });
});
test('nothing from a model list or a soul reaches the markup', () => {
  const hostile = '<img src=x onerror=alert(1)>';
  const models = { ...EX.models, models: [{ id: hostile, name: hostile, efforts: [hostile], tier: 'red;x' }], error: hostile };
  const run = goldenCard('#agent-j2-model', [models, { ...EX.soul, text: hostile }]);
  press(run, '[data-flow-next]', (b) => b.dataset.flowNext === 'model');
  assert.ok(!run.text().includes('<img'), run.text());
  assert.ok(!go(run, 'agent-j2-soul').includes('<img'), run.text());
});
test('nothing from the agent facts reaches the markup', () => {
  const hostile = '<img src=x onerror=alert(1)>';
  const run = loadCard([facts([], seat([])), agentsFacts([m3({ name: hostile, provider: hostile, model: hostile,
    effort: hostile, badge: { solid: 'red;background:url(x)' }, job: { title: hostile, sha: 'x' },
    standing: [{ forWhom: hostile, name: hostile }] })], { person: hostile })], { ...asMia, hash: '#agent-m3' });
  assert.ok(!run.text().includes('<img'), run.text());
  assert.ok(!run.text().includes('url(x)'), run.text());
  assert.ok(!go(run, 'agents').includes('<img'), run.text());
});
test('a row m3 does for Yuki offers no standing yes on its sheet, whatever its facts carry', () => {
  // **Nothing to let through** (#2038): Yuki's work for m3 starts without
  // asking Mia, so neither Let… nor Ask me each time is drawn.
  const forYuki = (id, allowed) =>
    row(id, { to: 'm3', toName: 'm3', forName: 'Yuki', standing: { forWhom: 'yuki', allowed } });
  const run = loadCard([facts([forYuki('t1', false), forYuki('t2', true)], seat([{ forWhom: 'yuki', name: 'Yuki' }]))], asMia);
  modeTo(run, 'agents');
  for (const id of ['t1', 't2']) {
    openPage(run, id);
    assert.ok(!pageOf(run).includes('data-standing') && !pageOf(run).includes('without asking'), pageOf(run));
  }
  assert.deepEqual(payloads(run.sent), []);
});
test('a row carrying a standing yes on a card that is nobody\'s seat draws no control', () => {
  const run = loadCard([facts([row('t1', { standing: { forWhom: 'yuki', allowed: false } })], YUKI)], asYuki);
  assert.ok(!run.text().includes('data-standing'), run.text());
});
// **Not left waiting** (deploy's review of #1196, minor 1): the wait ends
// when the line leaves Unidentified, or a minute on.
test('a line that leaves Unidentified, or waits a minute, is not left waiting', () => {
  let clock = Date.parse('2026-10-23T12:00:00Z');
  const run = peopleCard([], { now: () => clock }, EX.facts_visitors);
  run.text();
  run.el('list').querySelectorAll('[data-visitor-make]')[0].onclick();
  assert.ok(run.text().includes('Making…'), run.text());
  clock += 61000;
  run.arrive({ ...EX.facts_seat, ...EX.facts_visitors });
  let t = run.text();
  assert.ok(!t.includes('Making…') && t.includes('>Make visitor</button>'), 'a minute on: ' + t);
  run.el('list').querySelectorAll('[data-visitor-make]')[0].onclick();
  assert.ok(run.text().includes('Making…'), 'tapped again: ' + run.text());
  run.arrive({ ...EX.facts_seat, ...EX.facts_visitors, unidentified: [] });
  run.arrive({ ...EX.facts_seat, ...EX.facts_visitors });
  t = run.text();
  assert.ok(!t.includes('Making…') && t.includes('>Make visitor</button>'), 'left and came back: ' + t);
});
