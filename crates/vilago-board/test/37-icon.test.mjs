// The tasks app's tests for app/parts/37-icon.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { here, matches, m3, go } from './harness.mjs';
import { press, answer, m4, iconCard } from './harness.mjs';
import { lastSent, choose, saved, path } from './harness.mjs';
import { readFileSync } from './harness.mjs';
test("an agent's page has an Icon section after Soul, and its header icon and Change open the icon page", () => {
  const run = iconCard([m4()], '#agent-m4');
  const t = run.text();
  assert.ok(t.indexOf('>Icon<') > t.indexOf('>Soul<'), 'Icon comes after Soul: ' + t);
  assert.ok(t.includes('dots · 3, your colour'), t);
  assert.ok(t.includes('data-icon="agent:m4"'), 'the icon is drawn, not a flat disc: ' + t);
  const opens = run.el('list').querySelectorAll('[data-icon-open]');
  assert.equal(opens.length, 2, 'the header icon and the section Change');
  assert.ok(opens.every((b) => b.dataset.go === 'agent-m4-icon'));
  opens[0].onclick();
  assert.equal(run.location.hash, '#agent-m4-icon');
  assert.ok(run.text().includes('class="flowname">Icon'), run.text());
});
test('the icon page greys the slots the harness would refuse, but the agent\'s own', () => {
  const run = iconCard([m4()], '#agent-m4-icon');
  run.text();
  const counts = run.el('list').querySelectorAll('[data-icon-count]');
  const dots3 = counts.find((b) => b.dataset.iconCount === '3');
  const dots5 = counts.find((b) => b.dataset.iconCount === '5');
  assert.ok(!('disabled' in dots3.attrs || dots3.disabled), 'its own slot is not greyed');
  assert.ok(run.el('list').innerHTML.includes('data-icon-count="5" aria-pressed="false" disabled'), run.el('list').innerHTML);
  assert.ok(dots5, 'listed, greyed');
  // A family with a free count moves to it; one with none is disabled.
  const t = press(run, '[data-icon-family]', (b) => b.dataset.iconFamily === 'rings');
  assert.ok(t.includes('data-icon-family="rings" aria-pressed="true"'), t);
  assert.ok(t.includes('data-icon-count="3" aria-pressed="true"'), 'rings:2 is taken, so rings:3: ' + t);
});
test('Drawn, then Picture, then Drawn keeps the drawn choices; Picture cannot save without a picture', () => {
  const run = iconCard([m4()], '#agent-m4-icon');
  press(run, '[data-icon-family]', (b) => b.dataset.iconFamily === 'spokes');
  press(run, '[data-icon-colour]', (b) => b.dataset.iconColour === '');
  let t = press(run, '[data-icon-mode]', (b) => b.dataset.iconMode === 'picture');
  assert.ok(t.includes('Choose a picture'), t);
  assert.ok(t.includes('Everyone who talks to m4 sees it'), t);
  assert.ok(t.includes('data-icon-save="1" disabled'), 'nothing to save yet: ' + t);
  t = press(run, '[data-icon-mode]', (b) => b.dataset.iconMode === 'drawn');
  assert.ok(t.includes('data-icon-family="spokes" aria-pressed="true"'), t);
  assert.ok(t.includes('aria-pressed="true" data-icon-colour=""'), 'grey still chosen: ' + t);
});
test('Save sends one icon update with what changed, and its answer says Icon saved or why not', () => {
  const run = iconCard([m4()], '#agent-m4-icon');
  press(run, '[data-icon-family]', (b) => b.dataset.iconFamily === 'pie');
  press(run, '[data-icon-colour]', (b) => b.dataset.iconColour !== '');
  press(run, '[data-icon-save]');
  const p = lastSent(run);
  assert.equal(p.kind, 'agentconfig.icon');
  assert.equal(p.agent, 'm4');
  assert.equal(p.mode, 'drawn');
  assert.deepEqual(JSON.parse(JSON.stringify(p.pattern)), { family: 'pie', count: 3 }, 'pie:2 is taken');
  assert.match(p.color, /^#[0-9a-f]{6}$/);
  assert.match(p.request, /^[0-9a-f]{16}$/);
  assert.ok(!('jpeg' in p));
  assert.equal(run.sent.filter((u) => u.payload.kind === 'agentconfig.icon').length, 1, 'one update per Save');
  assert.ok(run.text().includes('Saving…'));
  run.arrive({ v: 1, kind: 'agentconfig.icon_saved', request: p.request, agent: 'm4', ok: false, reason: 'pie:3 is another agent\'s now.' });
  let t = run.text();
  assert.ok(t.includes('pie:3 is another agent&#39;s now.') || t.includes("pie:3 is another agent's now."), t);
  press(run, '[data-icon-save]');
  const again = lastSent(run);
  run.arrive({ v: 1, kind: 'agentconfig.icon_saved', request: again.request, agent: 'm4', ok: true });
  t = run.text();
  assert.equal(run.location.hash, '#agent-m4');
  assert.ok(t.includes('Icon saved.'), t);
  // An answer replayed from the log, to nothing this card sent now, says nothing.
  const quiet = iconCard([m4()], '#agent-m4', {});
  quiet.arrive({ v: 1, kind: 'agentconfig.icon_saved', request: again.request, agent: 'm4', ok: true });
  assert.ok(!quiet.text().includes('Icon saved.'));
});
test('a tier model\'s colour is fixed on the icon page, and Save sends no colour for it', () => {
  const run = iconCard([m3({ badge: { solid: '#bc5a2d', partner: '#d99c80', from: 'tier', pattern: { family: 'checker', count: 2 }, effort: 4, picture: null, picture_kept: null } })], '#agent-m3-icon');
  const t = run.text();
  assert.ok(t.includes('Fixed by opus'), t);
  assert.ok(!t.includes('data-icon-colour'), t);
  press(run, '[data-icon-count]', (b) => b.dataset.iconCount === '3');
  press(run, '[data-icon-save]');
  assert.ok(!('color' in lastSent(run)), JSON.stringify(lastSent(run)));
});
test('a picture is chosen through importFiles, and one that cannot be read is said', async () => {
  const run = iconCard([m4()], '#agent-m4-icon');
  let asked = null;
  run.sandbox.webxdc.importFiles = async (opts) => { asked = opts; return [{ name: 'me.heic' }]; };
  press(run, '[data-icon-mode]', (b) => b.dataset.iconMode === 'picture');
  press(run, '[data-icon-choose]');
  await new Promise((r) => setImmediate(r));
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(JSON.parse(JSON.stringify(asked)), { mimeTypes: ['image/*'] });
  const t = run.text();
  assert.ok(t.includes('That picture can&#39;t be read here.') || t.includes("That picture can't be read here."), t);
});
test('a picture on is drawn from the thumbnail asked for once, in its ring', () => {
  const sha = 'ab'.repeat(32);
  const run = iconCard([m4({ badge: { ...m4().badge, picture: sha } })], '#agent-m4');
  let t = run.text();
  assert.ok(t.includes('Your picture'), t);
  const asks = run.sent.filter((u) => u.payload.kind === 'agentconfig.ask_picture');
  assert.equal(asks.length, 1, JSON.stringify(run.sent));
  assert.deepEqual(JSON.parse(JSON.stringify(asks[0].payload)), { v: 1, kind: 'agentconfig.ask_picture', agent: 'm4' });
  run.arrive({ v: 1, kind: 'agentconfig.picture_is', agent: 'm4', sha, jpeg: '/9j/4AAQ' });
  t = run.text();
  assert.ok(t.includes('src="data:image/jpeg;base64,/9j/4AAQ"'), t);
  assert.ok(t.includes('conic-gradient(#449bbb 0 60%'), 'the ring at effort 3: ' + t);
  assert.equal(run.sent.filter((u) => u.payload.kind === 'agentconfig.ask_picture').length, 1, 'asked once');
});
// **The app draws what the harness draws** (#846): the harness's own pixels,
// sampled (`badge.rs`, `the_apps_renderer_is_pinned`), against the app's
// port. Arithmetic-only families exactly; those drawn with atan2 or hypot
// (pie, spokes, rings) within one sample in nine flipping at an edge.
test("the app's icon renderer matches the harness's at sampled pixels", () => {
  const run = iconCard([m4()], '#agents');
  const specs = JSON.parse(readFileSync(path.join(here, 'fixtures/badge-samples.json'), 'utf8'));
  assert.equal(specs.length, 10);
  for (const s of specs) {
    const rgba = run.sandbox.badgeRGBA({ solid: s.solid, partner: s.partner, pattern: { family: s.family, count: s.count }, effort: s.effort }, 256, 3);
    const tolerance = ['pie', 'spokes', 'rings'].includes(s.family) ? 12 : 0;
    for (let i = 0; i < 256; i++) {
      const x = (i % 16) * 16 + 8, y = Math.floor(i / 16) * 16 + 8, o = (y * 256 + x) * 4;
      for (let ch = 0; ch < 4; ch++) {
        const want = parseInt(s.samples.slice(i * 8 + ch * 2, i * 8 + ch * 2 + 2), 16);
        assert.ok(Math.abs(rgba[o + ch] - want) <= tolerance,
          `${s.family}:${s.count} at (${x}, ${y}) channel ${ch}: ${rgba[o + ch]} vs ${want}`);
      }
    }
  }
});
