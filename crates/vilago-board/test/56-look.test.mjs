// The tasks app's tests for its look (#1869, PR 0): the Vilago colours, from
// vilago-branding's palette.json, on every screen, with today's screens, taps
// and words. The sheet is app/index.html's <style>; the mark on the Ideas tab
// is app/parts/36-ideas.js's.
import test from 'node:test';
import assert from 'node:assert/strict';
import { here, html, readFileSync, path } from './harness.mjs';
import { loadCard, facts, row, asMia, seat, openTab, pontoCard, pontoConn, go } from './harness.mjs';

// **palette.json as vilago-branding has it** (22 Nov), byte for byte, and
// its mark: what the sheet is held to.
const PALETTE = JSON.parse(readFileSync(path.join(here, 'fixtures', 'palette.json'), 'utf8'));
const MARK = readFileSync(path.join(here, 'fixtures', 'vilago-mark.svg'), 'utf8');

const SHEET = html.match(/<style>([\s\S]*?)<\/style>/)[1].replace(/\/\*[\s\S]*?\*\//g, '');
const tokensOf = (body) => Object.fromEntries(
  body.split(';').map((d) => d.trim()).filter((d) => d.startsWith('--'))
    .map((d) => [d.slice(0, d.indexOf(':')).trim(), d.slice(d.indexOf(':') + 1).trim()]));
// The light set, then dark's over it, as the cascade gives them.
const LIGHT_SET = tokensOf(SHEET.match(/(?:^|\n)\s*:root \{([^}]*)\}/)[1]);
const DARK_SET = tokensOf(SHEET.match(/@media \(prefers-color-scheme: dark\) \{\s*:root \{([^}]*)\}/)[1]);
const MODES = { light: LIGHT_SET, dark: { ...LIGHT_SET, ...DARK_SET } };
// A token's value in a mode, its var()s followed.
function val(mode, name) {
  let v = MODES[mode][name];
  for (let i = 0; v !== undefined && i < 10; i++) {
    const m = v.match(/^var\((--[a-z0-9-]+)\)$/);
    if (!m) return v.toUpperCase();
    v = MODES[mode][m[1]];
  }
  assert.fail(mode + ': ' + name + ' is not a colour the sheet sets: ' + v);
}
// The rules outside the token sheet: [selector, body].
const RULES = [...SHEET.replace(/:root \{[^}]*\}/g, '').matchAll(/([^{}]+)\{([^{}]*)\}/g)]
  .map((m) => [m[1].trim().replace(/\s+/g, ' '), m[2]]).filter(([s]) => !s.startsWith('@'));
const prop = (body, p) => (body.match(new RegExp('(?:^|[;\\s])' + p + ':([^;]+)')) || [])[1]?.trim();
const tokenIn = (v) => (v || '').match(/^var\((--[a-z0-9-]+)\)$/)?.[1];

// WCAG 2's contrast ratio, from two #RRGGBB colours.
function luminance(hex) {
  const n = parseInt(hex.slice(1, 7), 16);
  const c = [n >> 16 & 255, n >> 8 & 255, n & 255].map((x) => x / 255)
    .map((x) => (x <= 0.03928 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4));
  return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
}
function ratio(a, b) {
  const [x, y] = [luminance(a), luminance(b)];
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}
// Each pair [words, under them] at `least` or more, in both modes.
function holds(pairs, least, what) {
  const low = [];
  for (const mode of ['light', 'dark']) {
    for (const [fg, bg] of pairs) {
      const r = ratio(val(mode, fg), val(mode, bg));
      if (r < least) low.push(mode + ': ' + fg + ' on ' + bg + ' is ' + r.toFixed(2) + ':1');
    }
  }
  assert.deepEqual(low, [], what + ' at ' + least + ':1 or more');
}

const slug = (s) => s.toLowerCase().replace(/_/g, '-');
// A mark's shapes, in order: its houses, its gap and its windows.
const shapes = (svg) => [...svg.matchAll(/<(polygon|rect) [^>]*?(points="[^"]*"|x="[^"]*" y="[^"]*" width="[^"]*" height="[^"]*")/g)]
  .map((m) => m[1] + ' ' + m[2]);
test("the sheet's colours are palette.json's, under its own names, and no other", () => {
  for (const c of PALETTE.colours) {
    for (const mode of ['light', 'dark']) {
      assert.equal(val(mode, '--' + slug(c.name)), c.hex, mode + ': ' + c.name);
      assert.equal(val(mode, '--' + slug(c.name) + '-pattern'), c.pattern, mode + ': ' + c.name + "'s lighter shade");
    }
  }
  for (const [name, hex] of Object.entries(PALETTE.accents)) {
    for (const mode of ['light', 'dark']) assert.equal(val(mode, '--' + slug(name)), hex, mode + ': ' + name);
  }
  // The guide's page table, light and dark.
  for (const mode of ['light', 'dark']) {
    for (const [name, hex] of Object.entries(PALETTE.ui[mode])) assert.equal(val(mode, '--' + name), hex, mode + ': ' + name);
  }
  // **No colour outside the lists**: every colour the sheet writes is one of
  // the solids, their lighter shades, the accents or the page table's -- a
  // scrim is one of those, seen through. Not the "darker" shades, kept only
  // for reference.
  const listed = new Set([
    ...PALETTE.colours.flatMap((c) => [c.hex, c.pattern]),
    ...Object.values(PALETTE.accents), ...Object.values(PALETTE.ui.light), ...Object.values(PALETTE.ui.dark),
  ].map((h) => h.toUpperCase()));
  const written = [...Object.values(LIGHT_SET), ...Object.values(DARK_SET)].join(' ').match(/#[0-9a-fA-F]{3,8}\b/g);
  assert.ok(written.length > 40, 'the sheet writes its colours: ' + written.length);
  for (const h of written) {
    assert.ok(/^#[0-9a-fA-F]{6}([0-9a-fA-F]{2})?$/.test(h), h);
    assert.ok(listed.has(h.slice(0, 7).toUpperCase()), h + ' is not in palette.json');
  }
});
// **The palette's names, and the roles** (#1869 step 8): the names the
// screens used before the new look are gone, and what the app needs beyond
// the palette is set in both modes.
test("the old names are gone, the app's own tokens point at the palette, and every token a rule uses is set", () => {
  const old = ['--bg', '--ink', '--ink-mute', '--line', '--orange', '--accent', '--step', '--green', '--amber', '--violet',
    '--blue', '--disc', '--ok-bg', '--bad-bg'];
  for (const name of old) {
    assert.ok(!(name in LIGHT_SET) && !(name in DARK_SET), name + ' is still set');
    assert.ok(!html.includes('var(' + name + ')'), name + ' is still used');
  }
  const own = ['--surface', '--sunk', '--on-accent', '--on-pattern', '--text-mute', '--sel', '--danger', '--ok-ink', '--ok-line',
    '--pic-bg', '--scrim'];
  for (const mode of ['light', 'dark']) for (const name of own) assert.match(val(mode, name), /^#[0-9A-F]{6}([0-9A-F]{2})?$/, name);
  assert.equal(val('light', '--danger'), '#A1383E', 'danger is Brick');
  assert.equal(val('dark', '--ok-ink'), val('dark', '--moss-pattern'), "ok as words in dark is Moss's lighter shade");
  // A var() with no fallback names a token the sheet sets: in the sheet's
  // rules and in every part's markup.
  const used = new Set([...(SHEET + html.slice(html.indexOf('</style>'))).matchAll(/var\((--[a-z0-9-]+)\)/g)].map((m) => m[1]));
  const unset = [...used].filter((n) => !(n in LIGHT_SET));
  assert.deepEqual(unset, []);
});
test('contrast holds, from the tokens themselves, in light and dark', () => {
  // **White on each solid under words**: every rule that sets white words
  // on a fill, and a danger button's solid Brick. A disc's letter is an
  // icon (below).
  const under = RULES.filter(([s, b]) => prop(b, 'color') === 'var(--on-accent)' && !/\.disc\b/.test(s))
    .map(([s, b]) => [s, tokenIn(prop(b, 'background'))]);
  assert.ok(under.length >= 10 && under.every(([, t]) => t), JSON.stringify(under));
  const danger = RULES.find(([s]) => s === '.big.danger');
  assert.equal(tokenIn(prop(danger[1], 'background')), '--brick', 'a danger button is solid Brick, in dark too');
  holds([...under.map(([, t]) => ['--on-accent', t]), ['--on-accent', '--brick']], 4.5, 'white on a solid under words');
  // The words on the page and on cards, and the links.
  holds([['--text', '--page'], ['--text', '--surface'], ['--text-mute', '--page'], ['--text-mute', '--surface'],
    ['--link', '--page'], ['--link', '--surface'], ['--link', '--sel']], 4.5, 'words and links');
  // **The roles as words**: danger, ok, and urgent's dark words on Ochre's
  // lighter shade.
  holds([['--danger', '--page'], ['--danger', '--surface'], ['--ok-ink', '--page'], ['--ok-ink', '--surface'],
    ['--on-pattern', '--ochre-pattern']], 4.5, 'danger, ok and urgent as words');
  // **Terracotta as words only at large sizes** (4.2:1 on Paper): the page
  // titles, 20px bold, at 3:1. The only other rule in the accent's colour is
  // the bar's, whose buttons hold icons and no words.
  const accented = RULES.filter(([, b]) => /^var\(--terracotta\)$/.test(prop(b, 'color') || ''))
    .map(([s]) => s);
  assert.deepEqual(accented, ['.pt', '.tabs button.on']);
  const pt = RULES.find(([s]) => s === '.pt')[1];
  assert.ok(parseFloat(prop(pt, 'font-size')) >= 18.66 && Number(prop(pt, 'font-weight')) >= 700, pt);
  holds([['--terracotta', '--page'], ['--terracotta', '--surface']], 3, 'Terracotta as large words');
  // **A disc's letter is an icon**, at 3:1 (the guide's "large only"): on
  // each fill a disc takes.
  const discs = RULES.filter(([s, b]) => /\.disc\b/.test(s) && tokenIn(prop(b, 'background')))
    .map(([s, b]) => [prop(b, 'color') === 'var(--on-accent)' ? '--on-accent' : '--page', tokenIn(prop(b, 'background'))]);
  assert.ok(discs.length >= 8, JSON.stringify(discs));
  holds(discs, 3, "a disc's letter");
});
test('the Ideas tab wears the Vilago mark in its own colours, on a pill when it is the tab you are on', () => {
  const run = loadCard([facts([row('t1')], seat([]))], asMia);
  run.text();
  openTab(run, 'ideas');
  run.text();
  const bar = run.el('tabs').innerHTML;
  const ideas = bar.slice(bar.indexOf('data-tab="ideas"'));
  assert.ok(/^data-tab="ideas" class="on" aria-label="Ideas" aria-current="page"><svg class="vmark"/.test(ideas), ideas);
  assert.ok(!bar.includes('M9.5 18h5'), 'no bulb: ' + bar);
  // Shape for shape the brand's file: its houses, its gap and its windows.
  const mark = ideas.slice(0, ideas.indexOf('</svg>'));
  assert.deepEqual(shapes(mark), shapes(MARK));
  assert.equal(shapes(mark).length, 10);
  // Its colours are the sheet's Terracotta and Window glow, the same in both
  // modes, and none of its own.
  assert.ok(!/#[0-9a-fA-F]{3,8}\b/.test(mark), mark);
  const fill = (sel) => tokenIn(prop(RULES.find(([s]) => s === sel)[1], 'fill'));
  assert.equal(fill('.vmark .vmh'), '--terracotta');
  assert.equal(fill('.vmark .vmw'), '--window-glow');
  assert.equal(val('dark', '--terracotta'), val('light', '--terracotta'));
  assert.equal(val('dark', '--window-glow'), PALETTE.accents.window_glow);
  assert.equal(mark.match(/class="vmh"/g).length, 1);
  assert.equal(mark.match(/class="vmw"/g).length, 4);
  assert.deepEqual(RULES.find(([s]) => s === '.tabs svg.vmark')[1].trim(), 'stroke:none;');
  assert.equal(tokenIn(prop(RULES.find(([s]) => s === '.tabs button.on svg')[1], 'background')), '--sel');
});
// **#1873**: Setup's front page puts its rows straight under a heading
// (#1860), and today's sheet styled a button row only inside a group, so
// they drew as the browser's plain grey buttons.
test("Setup's front page rows outside a group are drawn as rows, not the browser's buttons", () => {
  const run = pontoCard('#setup', { connections: [pontoConn()] });
  const t = run.text();
  for (const hook of ['data-ponto-page="linear"', 'data-setup-open="ponto-browse"']) {
    assert.ok(t.includes('<button class="acctrow" ' + hook), hook + ': ' + t);
  }
  const bare = RULES.find(([s]) => s === 'button.acctrow');
  assert.ok(bare, 'a rule for a row outside a group');
  assert.equal(prop(bare[1], 'background'), 'var(--surface)');
  assert.equal(prop(bare[1], 'border'), '1px solid var(--rule)');
  assert.equal(prop(bare[1], 'border-radius'), 'var(--radius)');
  assert.equal(prop(bare[1], 'width'), '100%');
  assert.equal(prop(bare[1], 'text-align'), 'left');
  // In a group it stays a line under the group's head.
  const grouped = RULES.find(([s]) => s === '.conngroup button.acctrow');
  assert.equal(prop(grouped[1], 'border'), '0');
  assert.equal(prop(grouped[1], 'border-radius'), '0');
  assert.equal(prop(grouped[1], 'background'), 'none');
});
test("the guide's shape and type: the system's font, 0.5rem corners, lines and no shadows", () => {
  const body = RULES.find(([s]) => s === 'body')[1];
  assert.equal(prop(body, 'font'), '15px/1.45 system-ui,-apple-system,"Segoe UI",Roboto,sans-serif');
  assert.equal(LIGHT_SET['--radius'], '0.5rem');
  // Corners are 0.5rem, 12px on a big tile and a sheet's top, or a pill or
  // a disc; never today's 10, 14, 16 or 18px.
  const corners = RULES.map(([s, b]) => [s, prop(b, 'border-radius')]).filter(([, r]) => r);
  const odd = corners.filter(([, r]) => /\b(10|14|16|18)px\b/.test(r));
  assert.deepEqual(odd, []);
  // **No shadows**: a thing that floats has a line.
  const shadowed = RULES.filter(([, b]) => /box-shadow:[^;]*rgba\(/.test(b)).map(([s]) => s);
  assert.deepEqual(shadowed, []);
  for (const sel of ['.fab', '.qsheet', '.pmenu']) {
    assert.equal(prop(RULES.find(([s]) => s === sel)[1], 'border'), '1px solid var(--rule)', sel);
  }
  // Buttons are semibold.
  for (const sel of ['.big', '.nbtn.solid', '.pbtn.solid']) {
    assert.equal(prop(RULES.find(([s]) => s === sel)[1], 'font-weight'), '600', sel);
  }
});
// **The mark before Setup's title** (#1869 PR 1; Yuki's pick 7): the brand's
// shapes in its colours, as the Ideas tab wears it, 24px or more beside the
// words, and on Setup's front page alone.
test("Setup's title wears the Vilago mark, the brand's shapes in its own colours, on Setup's front page alone", () => {
  const run = pontoCard('#setup', {});
  run.text();
  const sub = run.el('sub');
  assert.equal(sub.textContent, 'Setup');
  assert.ok(!sub.hidden);
  const mark = sub.innerHTML;
  assert.ok(/^<svg class="vmark hmark" viewBox="0 0 100 100" aria-hidden="true">/.test(mark), mark);
  assert.ok(mark.endsWith('</svg>Setup'), mark);
  assert.deepEqual(shapes(mark), shapes(MARK));
  assert.ok(!/#[0-9a-fA-F]{3,8}\b/.test(mark.replace('url(#vmark-gap-h)', '')), mark);
  assert.equal(mark.match(/class="vmh"/g).length, 1);
  assert.equal(mark.match(/class="vmw"/g).length, 4);
  // Its own mask, apart from the Ideas tab's.
  assert.ok(mark.includes('<mask id="vmark-gap-h"') && mark.includes('mask="url(#vmark-gap-h)"'), mark);
  const rule = RULES.find(([s]) => s === '.pt svg.hmark')[1];
  assert.ok(parseFloat(prop(rule, 'width')) >= 24 && prop(rule, 'width') === prop(rule, 'height'), rule);
  assert.equal(prop(rule, 'stroke'), 'none');
  // Not on another screen's title.
  go(run, 'agents');
  assert.equal(sub.textContent, 'People and Agents');
  assert.ok(!sub.innerHTML.includes('<svg'), sub.innerHTML);
  go(run, 'setup');
  assert.ok(sub.innerHTML.startsWith('<svg class="vmark hmark"'), sub.innerHTML);
});
