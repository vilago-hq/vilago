// **The 14 warm colours on the Board's side** (#1868): its table is the
// brand's, as the harness's is; a picked colour is drawn as the harness
// draws it; and the icon page and the model's colour step offer the 14, by
// name, with Stone for no colour of yours.
import test from 'node:test';
import assert from 'node:assert/strict';
import { here, path, readFileSync, iconCard, m4, press, lastSent, goldenCard, EX, payloads } from './harness.mjs';

const fixture = (name) => JSON.parse(readFileSync(path.join(here, 'fixtures', name), 'utf8'));
const AC = (run, what) => JSON.parse(run.ev('JSON.stringify(AgentConfig.' + what + ')'));

test("the Board's 14 are the brand's palette, the table the harness's is held to", () => {
  const run = iconCard([m4()], '#agents');
  const brand = fixture('palette.json').colours.map((c) => [c.name.toLowerCase(), c.hex.toLowerCase(), c.pattern.toLowerCase()]);
  assert.deepEqual(AC(run, 'PALETTE'), brand);
  assert.deepEqual(AC(run, 'STONE'), { solid: '#887f74', partner: '#b6afa5' }, 'Stone, no colour');
});

// **What the Board previews is what the harness draws**: the harness's own
// pairs, as its renderer fixture carries them (`the_apps_renderer_is_pinned`:
// Sage, `chosen_pair("#36a0ab")` and Stone, in turn).
test('a picked colour is drawn as the harness draws it: the nearest of the 14', () => {
  const run = iconCard([m4()], '#agents');
  const specs = fixture('badge-samples.json');
  const pair = (s) => ({ solid: s.solid, partner: s.partner });
  assert.deepEqual(JSON.parse(run.ev('JSON.stringify(AgentConfig.chosenPair("#36a0ab"))')), pair(specs[1]), 'a pick from before');
  assert.deepEqual(AC(run, 'STONE'), pair(specs[2]));
  assert.deepEqual(pair(specs[0]), { solid: '#5aa183', partner: '#8bc7a9' }, 'Sage, the harness says');
  for (const [name, hex, pattern] of AC(run, 'PALETTE')) {
    assert.deepEqual(JSON.parse(run.ev('JSON.stringify(AgentConfig.chosenPair(' + JSON.stringify(hex) + '))')), { solid: hex, partner: pattern }, name);
  }
  assert.equal(run.ev('AgentConfig.chosenPair("blue")'), null);
});

test('the icon page offers the 14 by name, and Stone for no colour of yours, with no free picker', () => {
  const run = iconCard([m4()], '#agent-m4-icon');
  const t = run.text();
  const labels = [...t.matchAll(/<button class="swatch" aria-label="([^"]+)"/g)].map((m) => m[1]);
  assert.deepEqual(labels, ['Rose', 'Brick', 'Terracotta', 'Apricot', 'Walnut', 'Ochre', 'Moss', 'Sage', 'Teal', 'Lake', 'Sky',
    'Heather', 'Plum', 'Stone']);
  assert.ok(!t.includes('type="color"') && !t.includes('Any colour') && !t.includes('>Grey<'), t);
  assert.ok(t.includes('data-icon-colour="">Stone</button>'), t);
  press(run, '[data-icon-colour]', (b) => b.dataset.iconColour === '#378197');
  assert.ok(run.text().includes('aria-label="Lake" aria-pressed="true"'), run.text());
  press(run, '[data-icon-save]');
  assert.equal(lastSent(run).color, '#378197', 'Lake');
  const again = iconCard([m4()], '#agent-m4-icon');
  press(again, '[data-icon-colour]', (b) => b.dataset.iconColour === '');
  press(again, '[data-icon-save]');
  assert.equal(lastSent(again).color, null, 'Stone: no colour of yours');
});

test("the model's colour step offers the 14, and says when a pick is a tier's colour", () => {
  const run = goldenCard('#agent-j2-model', [EX.models]);
  press(run, '[data-flow-next]', (b) => b.dataset.flowNext === 'model');
  press(run, '[data-model-i]', (b) => b.dataset.modelI === '1');
  let t = press(run, '[data-flow-next]', (b) => b.dataset.flowNext === 'colour');
  assert.equal([...t.matchAll(/<button class="swatch"/g)].length, 14, t);
  assert.ok(!t.includes('type="color"') && t.includes('data-colour-grey="1">Stone</button>'), t);
  t = press(run, '[data-swatch]', (b) => b.dataset.swatch === '7');
  assert.ok(t.includes('This is the sage that marks a Claude or OpenAI tier'), t);
  t = press(run, '[data-swatch]', (b) => b.dataset.swatch === '9');
  assert.ok(!t.includes('that marks a Claude or OpenAI tier'), t);
  press(run, '[data-colour-use]');
  assert.equal(payloads(run.sent).find((p) => p.kind === 'agentconfig.color').color, '#378197');
});
