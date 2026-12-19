// The tasks app's tests for New agent and the Agent Config flows, drawn by
// Preact (#1869 PR 5b): `41-new-agent.js`'s `NewAgentView`, `40-flows.js`'s
// `ModelFlowView` (with the icon colour step), `EffortView` and `SoulView`,
// and `39-agent-page.js`'s `JobView`. Each keyed by the agent it's for, and
// New agent by its request and step; state that goes with them; double
// taps; hostile and non-string facts.
import test from 'node:test';
import assert from 'node:assert/strict';
import { choicesOf } from './harness.mjs';
import { EX, clone, unescape, go, payloads, loadCard, facts, yukisSeat, asYuki, press, sets } from './harness.mjs';
import { valueOf, newField, jobField, walkNew, created, answer, newCard, isOff } from './harness.mjs';

const H = '<img src=x onerror=alert(1)>" data-evil="1';
const held = (run) => run.ev('VIEWS.has(document.getElementById("list"))');
const all = (run, sel) => { run.text(); return run.el('list').querySelectorAll(sel); };
const one = (run, sel, pick = () => true) => all(run, sel).find(pick);
// Which choice is on, by its hook's value: `-1` for the default.
const on = (run, hook) => one(run, '[' + hook + ']', (b) => b.attrs['aria-pressed'] === 'true').attrs[hook];
// Whether the first button `sel` matches is off, as Preact set it or as a
// string page drew it (`isOff`).
const off = (run, sel) => { run.text(); return isOff(run, sel); };
const kinds = (run, kind) => payloads(run.sent).filter((p) => p.kind === kind);

// **Two agents on openrouter's DeepSeek**, whose list names three effort
// levels: j2 and j3, each with a Job and a soul of its own. Nine models, so
// the model step has its search.
const DS = 'deepseek/deepseek-v4.1-flash';
// The model step opens on the default filters: no makers picked.
const two = (over2 = {}, over3 = {}) => {
  const f = clone(EX.facts);
  f.prefs = null;
  const j2 = f.agents.find((a) => a.agent === 'j2');
  Object.assign(j2, { model: DS, effort: null, job: { title: 'Developer', sha: 's2' } });
  f.agents.push({ ...clone(j2), agent: 'j3', name: 'Tri - j3', job: { title: 'Tester', sha: 's3' },
    soul: { from: 'edited', sha: 'c3', auto: false }, ...over3 });
  Object.assign(j2, over2);
  return f;
};
const NINE = { ...EX.models, models: [...EX.models.models,
  ...[1, 2, 3, 4, 5, 6].map((n) => ({ ...EX.models.models[0], id: 'maker' + n + '/tool', name: 'Maker' + n + ': Tool',
    released: '2025-0' + n + '-01' }))] };
const JOB2 = { v: 1, kind: 'agentconfig.job', agent: 'j2', title: 'Developer', details: 'Rust.', sha: 's2' };
const JOB3 = { v: 1, kind: 'agentconfig.job', agent: 'j3', title: 'Tester', details: 'Forms.', sha: 's3' };
const SOUL2 = EX.soul;
const SOUL3 = { ...EX.soul, agent: 'j3', text: '# Who you are\n\nBe careful.', sha: 'c3' };
const card = (hash, f = two(), extra = [JOB2, JOB3, SOUL2, SOUL3]) =>
  loadCard([facts([], yukisSeat), f, NINE, ...extra], { ...asYuki, hash });
const next = (run, to) => press(run, '[data-flow-next]', (b) => b.dataset.flowNext === to);
const step = (run, to) => press(run, '[data-newstep]', (b) => b.dataset.newstep === to);
// DeepSeek's levels, by their place in its list; NINE's models by theirs.
const LOW = 0, HIGH = 1, MAX = 2, GLM = 0, DSI = 1;
const level = (run, hook, i) => press(run, '[' + hook + ']', (b) => b.attrs[hook] === String(i));
const typeIn = (run, sel, value, pick) => {
  const n = one(run, sel, pick);
  n.value = value;
  n.oninput();
  return n;
};

const SCREENS = [
  ['New agent, its Job', () => newCard('#new-agent'), 'What the new agent is for'],
  ['New agent, an envoy\'s Job', () => {
    const r = newCard('#new-agent');
    press(r, '[data-new-envoy]', (b) => b.dataset.newEnvoy === '1');
    return r;
  }, 'Which group is it for?'],
  ['New agent, Runs on', () => { const r = newCard('#new-agent'); sets(r, '[data-new]', 'Helper'); step(r, 'runs'); return r; },
    'What should it run on?'],
  ['New agent, Create', () => { const r = newCard('#new-agent'); walkNew(r); return r; }, 'Create this agent?'],
  ['New agent, making it', () => { const r = newCard('#new-agent'); walkNew(r); press(r, '[data-new-create]'); return r; }, 'Making it'],
  ['New agent, made', () => {
    const r = newCard('#new-agent');
    walkNew(r);
    press(r, '[data-new-create]');
    answer(r, 'created');
    return r;
  }, 'j3 is made'],
  ['New agent, not made', () => {
    const r = newCard('#new-agent');
    walkNew(r);
    press(r, '[data-new-create]');
    answer(r, 'created_refused');
    return r;
  }, 'Not made'],
  ["an agent's model flow, Provider", () => card('#agent-j2-model'), 'Which provider?'],
  ["an agent's model flow, Model", () => { const r = card('#agent-j2-model'); next(r, 'model'); return r; }, 'Which model on openrouter?',
    'Which provider?'],
  ["an agent's model flow, its icon colour", () => {
    const r = card('#agent-j2-model');
    next(r, 'model');
    next(r, 'colour');
    return r;
  }, 'Claude and OpenAI models have fixed colours', 'Which provider?'],
  ["an agent's model flow, Effort", () => { const r = card('#agent-j2-model'); next(r, 'model'); next(r, 'effort'); return r; },
    'Only the levels openrouter names for this model', 'Which provider?'],
  ["an agent's model flow, Applying", () => {
    const r = card('#agent-j2-model');
    next(r, 'model');
    next(r, 'effort');
    level(r, 'data-effort-i', MAX);
    press(r, '[data-apply]');
    return r;
  }, 'Checking the new model'],
  ["an agent's model flow, Done", () => {
    const r = card('#agent-j2-model');
    next(r, 'model');
    next(r, 'effort');
    level(r, 'data-effort-i', HIGH);
    press(r, '[data-apply]');
    r.arrive(EX.result_ok);
    return r;
  }, 'now runs on', 'Which provider?'],
  ["an agent's model flow, Not changed", () => {
    const r = card('#agent-j2-model');
    next(r, 'model');
    next(r, 'effort');
    level(r, 'data-effort-i', HIGH);
    press(r, '[data-apply]');
    r.arrive(EX.result_refused);
    return r;
  }, 'a pin wins over a switch', 'Which provider?'],
  ["an agent's effort page", () => card('#agent-j2-effort'), 'the model j2 runs now'],
  ["an agent's effort page, Applying", () => {
    const r = card('#agent-j2-effort');
    level(r, 'data-eff-i', LOW);
    press(r, '[data-eff-apply]');
    return r;
  }, "Changing Du - j2's effort", 'the model j2 runs now'],
  ["an agent's effort page, Done", () => {
    const r = card('#agent-j2-effort');
    level(r, 'data-eff-i', HIGH);
    press(r, '[data-eff-apply]');
    r.arrive(EX.result_ok);
    return r;
  }, 'now runs on', 'the model j2 runs now'],
  ["an agent's soul, asked for", () => card('#agent-j2-soul', two(), []), "Asking for j2's soul"],
  ["an agent's soul", () => card('#agent-j2-soul'), "This text goes into j2's instructions in every chat"],
  ["an agent's Job, asked for", () => card('#agent-j2-job', two(), []), "Reading j2's job"],
  ["an agent's Job", () => card('#agent-j2-job'), 'Job details'],
  ["an envoy's Job", () => card('#agent-j2-job', two({ envoy: true })), 'Up to 3,000 characters'],
  ["an agent's Job that can't be read", () => card('#agent-j2-job', two({ job: { unreadable: true } })), 'so it cannot be edited here'],
];

// ---- Drawn by Preact, and the swap ----

test("New agent, an agent's model flow, its effort, soul and Job are drawn by Preact, with no innerHTML write", () => {
  for (const [what, make, says] of SCREENS) {
    const run = make();
    const t = unescape(run.text());
    assert.ok(t.includes(says), what + ': ' + t);
    assert.equal(run.el('list').writes, 0, what + ' was written as markup');
    assert.equal(held(run), true, what + ': Preact holds the box');
  }
});

// **Both ways**, with an agent's page, the Agents tab, Setup, Jobs, Ideas
// and the Tasks list, all Preact's now (#1869 PR 7b). Back on a flow's or a page's
// hash, it's drawn afresh (`afresh`): New agent's draft is the flow's own.
test("each of 5b's screens swaps both ways: with an agent's page, the Agents tab, Setup, and another tab", () => {
  for (const [what, make, says, afresh] of SCREENS) {
    const run = make();
    const back = run.location.hash.slice(1);
    for (const [other, its, preact] of [['agent-j2', "Other people's work for j2", true], ['agents', 'Your agents', true],
      ['setup', 'AI providers', true], ['jobs', 'Scheduled', true], ['ideas', 'well lit place', true], ['work', 'Work', true]]) {
      let t = unescape(go(run, other));
      assert.ok(t.includes(its) && !t.includes(says), what + ' to ' + other + ': ' + t);
      assert.equal(held(run), preact, what + ' to ' + other);
      t = unescape(go(run, back));
      assert.ok(t.includes(afresh || says), what + ', back from ' + other + ': ' + t);
      assert.equal(held(run), true, what + ', back from ' + other);
    }
  }
});

// ---- Identity: one agent straight after another, one step after another ----

// **Another agent's flow is its own**: none of the first's nodes, its
// search, the model it picked or its effort.
test("going straight from one agent's model flow to another's draws the second in nodes of its own, with nothing of the first's", () => {
  const run = card('#agent-j2-model');
  next(run, 'model');
  typeIn(run, '[data-search]', 'glm');
  level(run, 'data-model-i', GLM);
  const first = ['.back', '[data-search]', '[data-model-i]', '[data-flow-next]'].map((s) => all(run, s)[0]);
  let t = unescape(go(run, 'agent-j3-model'));
  assert.ok(t.includes('‹ Tri - j3') && t.includes('Which provider?') && !t.includes('Du - j2'), t);
  assert.notEqual(all(run, '.back')[0], first[0], ".back: j2's node");
  assert.notEqual(all(run, '[data-flow-next]')[0], first[3], "[data-flow-next]: j2's node");
  t = unescape(next(run, 'model'));
  ['[data-search]', '[data-model-i]', '[data-flow-next]'].forEach((s, i) => assert.notEqual(all(run, s)[0], first[i + 1], s + ": j2's node"));
  assert.equal(valueOf(run, '[data-search]'), '', "j2's search");
  assert.equal(on(run, 'data-model-i'), String(DSI), "j3's own model: " + t);
  next(run, 'effort');
  assert.equal(on(run, 'data-effort-i'), '-1', "j3's own effort");
});

test("going straight from one agent's effort page to another's picks the second's own level, in nodes of its own", () => {
  const run = card('#agent-j2-effort', two({ effort: 'low' }));
  assert.ok(level(run, 'data-eff-i', MAX).includes('>Apply</button>'), run.text());
  const first = ['.back', '[data-eff-i]', '[data-eff-apply]'].map((s) => all(run, s)[0]);
  const t = unescape(go(run, 'agent-j3-effort'));
  assert.ok(t.includes('‹ Tri - j3') && t.includes('the model j3 runs now'), t);
  ['.back', '[data-eff-i]', '[data-eff-apply]'].forEach((s, i) => assert.notEqual(all(run, s)[0], first[i], s + ": j2's node"));
  assert.equal(on(run, 'data-eff-i'), '-1', "j3's own level");
  assert.ok(t.includes('>Nothing to change</button>'), t);
  assert.equal(off(run, '[data-eff-apply]'), true);
});

test("going straight from one agent's soul to another's shows the second's own text, in a field of its own", () => {
  const run = card('#agent-j2-soul');
  const field = typeIn(run, '[data-soul]', 'typed for j2');
  assert.equal(off(run, '[data-soul-save]'), false);
  const t = unescape(go(run, 'agent-j3-soul'));
  assert.ok(t.includes('Tri - j3: soul.md'), t);
  assert.notEqual(one(run, '[data-soul]'), field, "j2's field");
  assert.equal(valueOf(run, '[data-soul]'), SOUL3.text);
  assert.equal(off(run, '[data-soul-save]'), true, 'nothing typed for j3');
  // And back: j2's page is drawn afresh, from its soul.
  go(run, 'agent-j2-soul');
  assert.equal(valueOf(run, '[data-soul]'), SOUL2.text);
});

test("going straight from one agent's Job to another's shows the second's own, in fields of their own", () => {
  const run = card('#agent-j2-job');
  const title = typeIn(run, '[data-job]', 'typed for j2', jobField('title'));
  press(run, '[data-job-save]');
  assert.ok(run.text().includes('Saving…'), run.text());
  const save = one(run, '[data-job-save]');
  const t = unescape(go(run, 'agent-j3-job'));
  assert.ok(t.includes('Tri - j3: Job') && !t.includes('Saving…'), t);
  assert.notEqual(one(run, '[data-job]', jobField('title')), title, "j2's field");
  assert.notEqual(one(run, '[data-job-save]'), save, "j2's Save");
  assert.equal(valueOf(run, '[data-job]', jobField('title')), 'Tester');
  assert.equal(valueOf(run, '[data-job]', jobField('details')), 'Forms.');
  assert.equal(off(run, '[data-job-save]'), false, "j2's save is j2's");
});

// **Each step of New agent is its own**: no field or button of one is
// another's, and back on a step its fields hold the draft.
test("each step of New agent is drawn in nodes of its own, and back on the Job its fields hold the draft", () => {
  const run = newCard('#new-agent');
  run.text();
  const title = typeIn(run, '[data-new]', 'Helper', newField('title'));
  const jobNext = one(run, '[data-newstep]', (b) => b.dataset.newstep === 'runs');
  const jobBack = one(run, '.back');
  assert.equal(off(run, '[data-newstep]'), false, 'Next follows the title');
  step(run, 'runs');
  const runsNext = one(run, '[data-newstep]', (b) => b.dataset.newstep === 'create');
  assert.notEqual(runsNext, jobNext, "the Job's Next");
  assert.notEqual(one(run, '.back'), jobBack, "the Job's back");
  assert.equal(all(run, '[data-new]').length, 0, run.text());
  step(run, 'create');
  const create = one(run, '[data-new-create]');
  assert.notEqual(one(run, '.back'), jobBack);
  step(run, 'runs');
  step(run, 'job');
  assert.notEqual(one(run, '[data-new]', newField('title')), title, 'a field of its own');
  assert.equal(valueOf(run, '[data-new]', newField('title')), 'Helper', "the draft's title");
  // An emptied title turns its own Next off, with no write into it.
  typeIn(run, '[data-new]', '  ', newField('title'));
  assert.equal(off(run, '[data-newstep]'), true);
  typeIn(run, '[data-new]', 'Helper', newField('title'));
  step(run, 'runs');
  step(run, 'create');
  assert.notEqual(one(run, '[data-new-create]'), create, "the last Create's button");
});

// ---- State goes with identity: a page drawn afresh knows nothing of before ----

// **Drawn afresh, from another page or tab, a page starts from the facts**:
// what's typed, picked, saving or said is forgotten. A redraw (facts
// arriving) keeps it.
test("an agent's soul, Job, effort and model flow drawn afresh start from the facts; a redraw keeps what's typed and picked", () => {
  for (const away of ['agent-j2', 'setup', 'jobs']) {
    let run = card('#agent-j2-soul');
    typeIn(run, '[data-soul]', 'half a soul');
    run.arrive(two());
    assert.equal(valueOf(run, '[data-soul]'), 'half a soul', 'kept across a redraw');
    go(run, away);
    go(run, 'agent-j2-soul');
    assert.equal(valueOf(run, '[data-soul]'), SOUL2.text, away + ': the soul');
    assert.equal(off(run, '[data-soul-save]'), true, away);

    run = card('#agent-j2-job');
    typeIn(run, '[data-job]', 'half a title', jobField('title'));
    run.arrive(two());
    assert.equal(valueOf(run, '[data-job]', jobField('title')), 'half a title', 'kept across a redraw');
    press(run, '[data-job-save]');
    go(run, away);
    let t = go(run, 'agent-j2-job');
    assert.equal(valueOf(run, '[data-job]', jobField('title')), 'Developer', away + ': the Job');
    assert.ok(!t.includes('Saving…'), away + ': ' + t);
    assert.equal(off(run, '[data-job-save]'), false, away);

    run = card('#agent-j2-effort');
    level(run, 'data-eff-i', MAX);
    run.arrive(two());
    assert.equal(on(run, 'data-eff-i'), String(MAX), 'kept across a redraw');
    go(run, away);
    go(run, 'agent-j2-effort');
    assert.equal(on(run, 'data-eff-i'), '-1', away + ': its own level');

    run = card('#agent-j2-model');
    next(run, 'model');
    typeIn(run, '[data-search]', 'glm');
    level(run, 'data-model-i', GLM);
    run.arrive(two());
    assert.equal(on(run, 'data-model-i'), String(GLM), 'kept across a redraw');
    assert.equal(valueOf(run, '[data-search]'), 'glm', 'kept across a redraw');
    go(run, away);
    t = unescape(go(run, 'agent-j2-model'));
    assert.ok(t.includes('Which provider?'), away + ': ' + t);
    next(run, 'model');
    assert.equal(valueOf(run, '[data-search]'), '', away + ': the search');
    assert.equal(on(run, 'data-model-i'), String(DSI), away + ': its own model');
  }
});

// **A step's search is the step's**: away to the icon colour and back, or
// on to Effort and back, the model step's search starts empty.
test("the model step's search is forgotten when the step is left", () => {
  for (const [to, back] of [['colour', '[data-colour-grey]'], ['effort', '[data-flowstep]']]) {
    const run = card('#agent-j2-model');
    next(run, 'model');
    typeIn(run, '[data-search]', 'glm');
    next(run, to);
    press(run, back);
    assert.ok(run.text().includes('Which model on openrouter?'), run.text());
    assert.equal(valueOf(run, '[data-search]'), '', to);
  }
});

// ---- Double taps ----

// **Each button that sends, tapped twice, sends once**: the second tap
// lands on what replaced it -- no button, or the same one off -- and a tap
// that raced the redraw, on the button that was there, sends nothing.
test('each button that sends, tapped twice, sends once: the second tap lands on what replaced it', () => {
  // Create: Making it, with no button.
  let run = newCard('#new-agent');
  walkNew(run);
  let b = one(run, '[data-new-create]');
  b.onclick();
  assert.equal(all(run, '[data-new-create]').length, 0, run.text());
  b.onclick();
  assert.equal(created(run).length, 1);
  // Apply, in the model flow: Applying, with no button.
  run = card('#agent-j2-model');
  next(run, 'model');
  next(run, 'effort');
  level(run, 'data-effort-i', MAX);
  b = one(run, '[data-apply]');
  b.onclick();
  assert.equal(all(run, '[data-apply]').length, 0, run.text());
  b.onclick();
  assert.equal(kinds(run, 'agentconfig.apply').length, 1);
  // Apply, on the effort page: Applying, with no button.
  run = card('#agent-j2-effort');
  level(run, 'data-eff-i', LOW);
  b = one(run, '[data-eff-apply]');
  b.onclick();
  assert.equal(all(run, '[data-eff-apply]').length, 0, run.text());
  b.onclick();
  assert.equal(kinds(run, 'agentconfig.apply').length, 1);
  // Save the soul: Saving…, its Save off.
  run = card('#agent-j2-soul');
  typeIn(run, '[data-soul]', 'Be brief.');
  press(run, '[data-soul-save]');
  b = one(run, '[data-soul-save]');
  assert.equal(off(run, '[data-soul-save]'), true);
  assert.ok(run.text().includes('Saving…'), run.text());
  b.onclick();
  assert.equal(kinds(run, 'agentconfig.soul_set').length, 1);
  // Save the Job: Saving…, its Save off. Main sent it again.
  run = card('#agent-j2-job');
  typeIn(run, '[data-job]', 'Lead developer', jobField('title'));
  press(run, '[data-job-save]');
  b = one(run, '[data-job-save]');
  assert.equal(off(run, '[data-job-save]'), true);
  b.onclick();
  assert.equal(kinds(run, 'agentconfig.job_set').length, 1);
});

// ---- What the facts and the harness say ----

test("what an agent, its provider and model, its soul and Job, and the harness say is text on 5b's screens", () => {
  const shots = [];
  const f = two({ name: H, provider: H, model: H, effort: H, pinned: H, job: { title: H, sha: 's2' }, soul: { from: H, sha: 'h2', auto: false } });
  f.providers.push({ name: H, kind: H, whose: 'founder', owner: H, model: H, works: true, held: null, refused: null });
  const models = { v: 1, kind: 'agentconfig.models', provider: H, fetched_at: 1790000000, error: H, speeds: false,
    models: [{ id: H, name: H + ': ' + H, efforts: [H], released: '2026-01-01', tools: true }] };
  const soul = { ...EX.soul, text: H, sha: 'h2', from: H };
  const job = { ...JOB2, title: H, details: H };
  let run = loadCard([facts([], yukisSeat), f, models, soul, job], { ...asYuki, hash: '#agent-j2-model' });
  shots.push(run.text());
  run.ev('FLOW.step = "model"; render();');
  shots.push(run.text());
  run.ev('FLOW.model = ' + JSON.stringify(H) + '; FLOW.step = "colour"; COLOUR_PICK = "#bc5a2d"; render();');
  shots.push(run.text());
  run.ev('FLOW.step = "effort"; render();');
  shots.push(run.text());
  run.ev('FLOW.applied = true; render();');
  run.arrive({ v: 1, kind: 'agentconfig.result', agent: 'j2', ok: false, reason: H });
  shots.push(run.text());
  run.arrive({ v: 1, kind: 'agentconfig.result', agent: 'j2', ok: true, now: { provider: H, model: H, effort: H } });
  shots.push(run.text());
  shots.push(go(run, 'agent-j2-effort'), go(run, 'agent-j2-soul'));
  assert.equal(valueOf(run, '[data-soul]'), H, 'the soul is the field\'s text');
  typeIn(run, '[data-soul]', 'x');
  press(run, '[data-soul-save]');
  run.arrive({ v: 1, kind: 'agentconfig.soul_saved', agent: 'j2', ok: false, reason: H });
  shots.push(run.text(), go(run, 'agent-j2-job'));
  assert.equal(valueOf(run, '[data-job]', jobField('title')), H);
  press(run, '[data-job-save]');
  run.arrive({ v: 1, kind: 'agentconfig.job_saved', agent: 'j2', ok: false, reason: H });
  shots.push(run.text());
  // New agent: a provider and its models, a group, and what the harness says.
  const g = clone(EX.facts);
  g.providers = [{ name: H, kind: 'openai-compatible', whose: 'founder', owner: H, model: H, works: true, held: null, refused: null }];
  g.default_provider = H;
  run = loadCard([facts([], yukisSeat), g, models], { ...asYuki, hash: '#new-agent' });
  typeIn(run, '[data-new]', H, newField('title'));
  press(run, '[data-new-envoy]', (b) => b.dataset.newEnvoy === '1');
  run.arrive({ type: 'envoyGroups', groups: [{ conv: H, name: H }] });
  shots.push(choicesOf(run, 'new-group'));
  const sel = one(run, '[data-new-group]');
  sel.value = H;
  sel.onchange();
  shots.push(step(run, 'runs'), step(run, 'create'), press(run, '[data-new-create]'));
  run.arrive({ v: 1, kind: 'agentconfig.created', request: created(run)[0].request, ok: false, reason: H });
  shots.push(run.text());
  run = newCard('#new-agent');
  walkNew(run);
  press(run, '[data-new-create]');
  run.arrive({ v: 1, kind: 'agentconfig.created', request: created(run)[0].request, ok: true, agent: H, name: H });
  shots.push(run.text());
  for (const t of shots) {
    assert.ok(t.includes('&lt;img src=x onerror=alert(1)&gt;'), t);
    assert.ok(!t.includes('<img src=x') && !t.includes(' data-evil="1"'), t);
  }
});

// **Facts that aren't strings** are drawn as text, through `String()`.
test("facts that aren't strings are drawn as text, and 5b's screens still draw", () => {
  const f = two({ name: 42, provider: 7, model: 8, effort: 9, job: { title: 10, sha: 's2' } });
  const run = loadCard([facts([], yukisSeat), f, NINE, JOB2, SOUL2], { ...asYuki, hash: '#agent-j2-model' });
  let t = unescape(run.text());
  assert.ok(t.includes('‹ 42') && t.includes('Now: 7 · 8, effort 9.'), t);
  t = unescape(go(run, 'agent-j2-effort'));
  assert.ok(t.includes('‹ 42') && t.includes('On 7 · 8, the model j2 runs now.'), t);
  t = unescape(go(run, 'agent-j2-soul'));
  assert.ok(t.includes('<h2>42: soul.md</h2>'), t);
  t = unescape(go(run, 'agent-j2-job'));
  assert.ok(t.includes('<h2>42: Job</h2>'), t);
  const g = clone(EX.facts);
  g.providers = [{ ...g.providers[0], name: 5 }];
  g.default_provider = 5;
  const n = loadCard([facts([], yukisSeat), g], { ...asYuki, hash: '#new-agent' });
  typeIn(n, '[data-new]', 'Helper', newField('title'));
  t = unescape(step(n, 'runs'));
  assert.ok(t.includes(">5 (the install's)</button>"), t);
});
