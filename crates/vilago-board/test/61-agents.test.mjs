// The tasks app's tests for the Agents tab, an agent's page and its icon
// page, drawn by Preact (#1869 PR 5a): `38-people.js`'s `AgentsView` and the
// people under it, `39-agent-page.js`'s `AgentView`, and `37-icon.js`'s
// `Icon`, `Picture` and `IconView`. Each keyed by the agent it's for; state
// that goes with the agent; double taps; hostile and non-string facts.
import test from 'node:test';
import assert from 'node:assert/strict';
import { unescape, go, payloads, loadCard, facts, seat, asMia, m3, m4, agentsFacts, iconCard } from './harness.mjs';
import { EX, peopleCard, visitorsCard, openInvite, makeVisitorButton } from './harness.mjs';

const H = '<img src=x onerror=alert(1)>" data-evil="1';
const held = (run) => run.ev('VIEWS.has(document.getElementById("list"))');
const all = (run, sel) => { run.text(); return run.el('list').querySelectorAll(sel); };
const one = (run, sel, pick = () => true) => all(run, sel).find(pick);
// Three agents, as the screenshots have them: one routed (m4), one Claude
// (m3), one Codex (m5); and m6, another routed one, for two icon pages.
const m5 = (over = {}) => m3({ agent: 'm5', name: 'Kvin - m5', provider: 'codex-mia', model: 'gpt-5.1-codex',
  badge: { solid: '#10a37f', from: 'tier' }, ...over });
const m6 = (over = {}) => m4({ agent: 'm6', name: 'Ses - m6', badge: { ...m4().badge, pattern: { family: 'pie', count: 2 } }, ...over });
const THREE = () => [m3(), m4(), m5()];
const pressed = (run, hook) => one(run, '[' + hook + ']', (b) => b.attrs['aria-pressed'] === 'true');

const SCREENS = [
  ['the Agents tab, three agents', () => iconCard(THREE(), '#agents'), 'Your agents'],
  ['the Agents tab, none yet', () => iconCard([], '#agents'), 'No agents yet.'],
  ['People, Visitors and Unidentified', () => visitorsCard(), 'Unidentified'],
  ['the Invite sheet', () => { const r = peopleCard(); openInvite(r); return r; }, 'Make an invite link'],
  ["an agent's page", () => iconCard(THREE(), '#agent-m3'), "Other people's work for m3"],
  ["an envoy's page", () => iconCard([m3({ envoy: true })], '#agent-m3'), "an envoy's Job is its only standing instructions"],
  ["an agent's page with its picture", () => iconCard([m4({ badge: { ...m4().badge, picture: 'ab'.repeat(32) } })], '#agent-m4'),
    'Your picture'],
  ['an icon page, Drawn', () => iconCard([m4()], '#agent-m4-icon'), 'How many'],
  // Drawn afresh, a fresh draft: back from elsewhere, it's on Drawn.
  ['an icon page, Picture', () => { const r = iconCard([m4()], '#agent-m4-icon'); one(r, '[data-icon-mode]', (b) => b.dataset.iconMode === 'picture').onclick(); return r; },
    'Choose a picture', 'How many'],
  ["a tier model's icon page", () => iconCard([m3()], '#agent-m3-icon'), 'Fixed by opus'],
];

// ---- Drawn by Preact, and the swap ----

test('the Agents tab, an agent\'s page and its icon page are drawn by Preact, with no innerHTML write', () => {
  for (const [what, make, says] of SCREENS) {
    const run = make();
    const t = unescape(run.text());
    assert.ok(t.includes(says), what + ': ' + t);
    assert.equal(run.el('list').writes, 0, what + ' was written as markup');
    assert.equal(held(run), true, what + ': Preact holds the box');
  }
});

test("each of 5a's screens swaps both ways: with Setup, with 5b's screens, and with another tab", () => {
  for (const [what, make, says, afresh] of SCREENS) {
    const run = make();
    const back = run.location.hash.slice(1);
    // 5b's Job page and New agent are Preact's too (#1869 PR 5b).
    for (const [other, its, preact] of [['setup', 'AI providers', true], ['agent-m3-job', 'Job title', true],
      ['new-agent', 'New agent', true], ['jobs', 'Scheduled', true], ['ideas', 'well lit place', true], ['work', 'Work', true]]) {
      if (other === 'agent-m3-job' && !run.ev('(AGENTS.agents || []).some((x) => x.agent === "m3")')) continue;
      let t = unescape(go(run, other));
      assert.ok(t.includes(its) && !t.includes(says), what + ' to ' + other + ': ' + t);
      assert.equal(held(run), preact, what + ' to ' + other);
      t = unescape(go(run, back));
      assert.ok(t.includes(afresh || says), what + ', back from ' + other + ': ' + t);
      assert.equal(held(run), true, what + ', back from ' + other);
    }
  }
});

// ---- Identity: one agent straight after another ----

// **Another agent's page is drawn afresh** (the brief's lesson from steps
// 1-4): none of the first's nodes, or its "Icon saved". (Its Ask me each
// time went with #2038.)
test("going straight from one agent's page to another's draws the second in nodes of its own, with nothing of the first's", () => {
  const yuki = [{ forWhom: 'yuki', name: 'Yuki' }];
  const run = iconCard([m4({ standing: yuki }), m6({ standing: yuki })], '#agent-m4');
  run.ev('ICON_SAID = { agent: "m4", text: "Icon saved. m4\'s avatar follows within a minute." }; render();');
  const nodes = ['.back', '.iconbtn', '.acard'].map((s) => all(run, s)[0]);
  assert.ok(run.text().includes('Icon saved.'), run.text());
  const t = unescape(go(run, 'agent-m6'));
  assert.ok(t.includes('Ses - m6') && !t.includes('Kvar - m4') && !t.includes('Icon saved.'), t);
  assert.ok(t.includes("Other people's work for m6") && !t.includes('for m4'), t);
  ['.back', '.iconbtn', '.acard'].forEach((s, i) => assert.notEqual(all(run, s)[0], nodes[i], s + ': the first page\'s node'));
  assert.equal(all(run, '[data-standing]').length, 0, 'a standing-yes control');
});

// **Another agent's icon page starts its own draft**: its own pattern and
// colour, no "Saving…", no error, in nodes of its own.
test("going straight from one agent's icon page to another's starts the second's own draft, in nodes of its own", () => {
  const run = iconCard([m4(), m6()], '#agent-m4-icon');
  one(run, '[data-icon-family]', (b) => b.dataset.iconFamily === 'checker').onclick();
  one(run, '[data-icon-colour]', (b) => b.dataset.iconColour === '').onclick();
  const save = one(run, '[data-icon-save]');
  save.onclick();
  assert.ok(run.text().includes('Saving…'), run.text());
  const first = ['.seg2', '.fchips', '[data-icon-save]', '[data-icon]'].map((s) => all(run, s)[0]);
  const t = unescape(go(run, 'agent-m6-icon'));
  assert.ok(t.includes('‹ m6') && !t.includes('Saving…'), t);
  ['.seg2', '.fchips', '[data-icon-save]', '[data-icon]'].forEach((s, i) => assert.notEqual(all(run, s)[0], first[i], s + ": m4's node"));
  assert.equal(pressed(run, 'data-icon-family').dataset.iconFamily, 'pie', "m6's own pattern");
  assert.equal(pressed(run, 'data-icon-count').dataset.iconCount, '2');
  assert.equal(one(run, '[data-icon-colour]', (b) => b.dataset.iconColour === '').attrs['aria-pressed'], 'false', "m4's grey");
  assert.equal(one(run, '[data-icon-save]').disabled, false, 'Save');
  assert.equal(unescape(one(run, '[data-icon-save]').textContent), 'Save');
});

// **Drawn afresh, a fresh draft**, as its Change gives one: away and back by
// a link, not only by Change, and from another tab.
test('the icon page drawn afresh starts a fresh draft, as its Change does; a redraw keeps it', () => {
  for (const away of ['agent-m4', 'setup', 'jobs']) {
    const run = iconCard([m4()], '#agent-m4-icon');
    one(run, '[data-icon-family]', (b) => b.dataset.iconFamily === 'checker').onclick();
    one(run, '[data-icon-count]', (b) => b.dataset.iconCount === '5').onclick();
    // A redraw (facts arriving) keeps it.
    run.arrive(agentsFacts([m4()], { taken: ['dots:3'] }));
    assert.equal(pressed(run, 'data-icon-family').dataset.iconFamily, 'checker', 'kept across a redraw');
    go(run, away);
    go(run, 'agent-m4-icon');
    assert.equal(pressed(run, 'data-icon-family').dataset.iconFamily, 'dots', away + ': its own again');
    assert.equal(pressed(run, 'data-icon-count').dataset.iconCount, '3', away);
  }
});

// ---- Double taps ----

test('each button that sends, tapped twice, sends once: the second tap lands on what replaced it', () => {
  // Make an invite link: the sheet waits, with no button to tap.
  let run = peopleCard();
  openInvite(run);
  one(run, '[data-invite-send]').onclick();
  assert.equal(all(run, '[data-invite-send]').length, 0, run.text());
  assert.ok(run.text().includes('Making the invite'), run.text());
  assert.equal(payloads(run.sent).filter((p) => p.kind === 'invite.request').length, 1);
  // Make visitor: its button is off, Making…, and a tap on it sends nothing.
  run = visitorsCard();
  makeVisitorButton(run).onclick();
  const now = makeVisitorButton(run);
  assert.equal(now.disabled, true);
  now.onclick();
  assert.equal(payloads(run.sent).filter((p) => p.kind === 'visitor.make').length, 1);
  // Save: Saving…, off.
  run = iconCard([m4()], '#agent-m4-icon');
  one(run, '[data-icon-family]', (b) => b.dataset.iconFamily === 'checker').onclick();
  one(run, '[data-icon-save]').onclick();
  const save = one(run, '[data-icon-save]');
  assert.equal(save.disabled, true);
  save.onclick();
  assert.equal(payloads(run.sent).filter((p) => p.kind === 'agentconfig.icon').length, 1);
});

// ---- What the facts and the harness say ----

test("what an agent, a person or the harness says is text on 5a's screens", () => {
  const shots = [];
  const evil = m4({ name: H, provider: H, model: H, job: { title: H, sha: 'aa' }, standing: [{ forWhom: H, name: H }] });
  let run = iconCard([evil], '#agents', { person: H });
  shots.push(run.text(), go(run, 'agent-m4'), go(run, 'agent-m4-icon'));
  run.ev('ICON_SAVING.set("r1", "m4"); ICON_DRAFT.saving = "r1";');
  run.arrive({ v: 1, kind: 'agentconfig.icon_saved', request: 'r1', agent: 'm4', ok: false, reason: H });
  shots.push(run.text());
  run = iconCard([m3({ name: H, model: H })], '#agent-m3-icon');
  shots.push(run.text());
  run = visitorsCard({
    village: [{ name: H, founder: true, agents: 1, you: true }],
    visitors: [{ name: H, since: 1790000000, groups: [H] }],
    unidentified: [{ group: 'g1', key: 'AB12CD34EF56', name: H, address: H, group_name: H, visitor_in: [H] }],
  });
  shots.push(run.text());
  one(run, '[data-visitor-make]').onclick();
  const made = payloads(run.sent).find((p) => p.kind === 'visitor.make');
  run.arrive({ ...EX.visitor_result, request: made.request, ok: false, said: H });
  shots.push(run.text());
  run = peopleCard();
  openInvite(run);
  one(run, '[data-invite-send]').onclick();
  const asked = payloads(run.sent).find((p) => p.kind === 'invite.request');
  run.arrive({ v: 1, kind: 'invite.result', request: asked.request, ok: true, said: H, link: H, until: 1790000000 });
  shots.push(run.text());
  for (const t of shots) {
    assert.ok(t.includes('&lt;img src=x onerror=alert(1)&gt;'), t);
    assert.ok(!t.includes('<img src=x') && !t.includes(' data-evil="1"'), t);
  }
});

// **Facts that aren't strings** are drawn as text, through `String()`.
test("facts that aren't strings are drawn as text, and the page still draws", () => {
  const odd = m4({ name: 42, provider: 7, model: 8, effort: 9, job: { title: 10, sha: 'aa' }, standing: [{ forWhom: 11, name: 12 }] });
  const run = iconCard([odd], '#agents', { person: 13 });
  let t = unescape(run.text());
  assert.ok(t.includes('<span class="name">42</span>') && t.includes('7 · 8 · effort 9'), t);
  t = unescape(go(run, 'agent-m4'));
  for (const words of ['<div class="name">42</div>', "13's agent", '7 · 8', '<div class="val">9</div>', '<div class="val">10</div>']) {
    assert.ok(t.includes(words), words + ' in ' + t);
  }
});

// **A picture is a `data:` JPEG, as main draws it**: a thumbnail the harness
// sends goes in only if it is base64, and the one chosen here is made here.
test("a picture is drawn only from a base64 thumbnail, as a data: JPEG, as main draws it", () => {
  const sha = 'ab'.repeat(32);
  const run = iconCard([m4({ badge: { ...m4().badge, picture: sha } })], '#agent-m4');
  run.arrive({ v: 1, kind: 'agentconfig.picture_is', agent: 'm4', sha, jpeg: 'x" onerror="alert(1)' });
  let t = run.text();
  assert.ok(!t.includes('<img') && t.includes('<span class="blank"></span>'), t);
  run.arrive({ v: 1, kind: 'agentconfig.picture_is', agent: 'm4', sha, jpeg: '/9j/4AAQ' });
  t = run.text();
  assert.ok(t.includes('<img alt="" src="data:image/jpeg;base64,/9j/4AAQ">'), t);
  assert.ok(t.includes('style="background:conic-gradient(#449bbb 0 60%, #449bbb47 60% 100%)"'), t);
});
