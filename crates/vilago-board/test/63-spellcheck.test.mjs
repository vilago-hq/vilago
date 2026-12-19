// The tasks app's tests for a field's spellcheck (#1953): Preact sets it as
// the element's boolean property, so `spellcheck="false"` -- a non-empty
// string -- turned it on, on secret fields too. It's `${false}` now, read
// here as the property, and a scan refuses a string one in every part.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { here, HEX, press, setupCard, pontoCard, toPaste, toGmailPaste, bundleUpdate, requests, claudeStarts } from './harness.mjs';
import { toAtlassianPaste, PONTO_LINEAR_CODE, sentOf } from './harness.mjs';

// **Every element Preact drew with a spellcheck**, in the list's box.
const spelled = (run) => {
  run.text();
  const out = [];
  const walk = (n) => {
    for (const c of n.childNodes || []) {
      if (c.nodeType !== 1) continue;
      if (c.attrMap.has('spellcheck')) out.push(c);
      walk(c);
    }
  };
  walk(run.el('list'));
  return out;
};
const step = (run, to) => press(run, '[data-setupstep]', (b) => b.dataset.setupstep === to);

// Each Preact screen with a field that asks for spellcheck off, reached as a
// person would, and the hooks of the fields on it that must have it off.
// `secret` names the ones a secret is typed into.
const SCREENS = [
  ["a key's field, hidden (48-connections.js)", () => { const r = setupCard('#setup-openrouter'); toPaste(r); return r; },
    ['data-setupkey'], ['data-setupkey']],
  ["a key's field, shown", () => { const r = setupCard('#setup-openrouter'); toPaste(r); press(r, '[data-setup-show]'); return r; },
    ['data-setupkey'], ['data-setupkey']],
  ["Gmail's address, beside its app password (49-other-logins.js)", () => { const r = setupCard('#setup-gmail'); toGmailPaste(r); return r; },
    ['data-setupacct', 'data-setupkey'], ['data-setupkey']],
  ["Bluesky's handle", () => { const r = setupCard('#setup-bluesky'); r.text(); step(r, 'handle'); return r; }, ['data-setuphandle'], []],
  ["a website login's address and user name", () => { const r = setupCard('#setup-site'); r.text(); step(r, 'site'); return r; },
    ['data-setupurl', 'data-setupuser'], []],
  ["Claude's code", () => {
    const r = setupCard('#setup-claude');
    r.text();
    press(r, '[data-claude-start]');
    r.arrive({ v: 1, kind: 'claude.link', request: claudeStarts(r).at(-1).request, url: 'https://claude.ai/oauth/authorize?x=1' });
    press(r, '[data-claude-open]');
    r.arrive(bundleUpdate(requests(r).at(-1).nonce, 'claude').update);
    return r;
  }, ['data-setupkey'], ['data-setupkey']],
  ["your Ollama's address", () => {
    const r = setupCard('#setup-ollama');
    r.text();
    step(r, 'where');
    r.arrive(bundleUpdate(requests(r)[0].nonce, 'ollama').update);
    return r;
  }, ['data-setupaddr'], []],
  ['Browse & search (45-ponto-services.js)', () => pontoCard('#setup-ponto-browse'), ['data-pontoq'], []],
  ["a service's address (46-ponto-flow.js)", () => { const r = pontoCard('#setup-ponto-add-home-assistant'); r.text(); step(r, 'address'); return r; },
    ['data-pontohost'], []],
  ["a program's MCP server, by hand", () => {
    const r = pontoCard('#setup-ponto-new');
    r.text();
    step(r, 'form');
    press(r, '[data-ponto-what]', (b) => b.dataset.pontoWhat === 'local');
    return r;
  }, ['data-pontoregq', 'data-pontoname'], []],
  ["a sign-in's pasted address", () => {
    const r = pontoCard('#setup-ponto-add-linear', { catalog: [PONTO_LINEAR_CODE] });
    r.text();
    press(r, '[data-ponto-signin]');
    r.arrive({ ...HEX.ponto_authorize, request: sentOf(r, 'ponto.sign_in')[0].request });
    return r;
  }, ['data-ponto-pasted'], ['data-ponto-pasted']],
  ["Atlassian's email and site, beside its key", () => toAtlassianPaste().run, ['data-ponto-username', 'data-ponto-site', 'data-setupkey'],
    ['data-setupkey']],
  ['an SSH server (47-ponto-connection.js)', () => pontoCard('#setup-ssh-new'), ['data-sshaddr', 'data-sshpaste'], []],
];

// **Read as the property**, as a browser's spellchecker reads it: off on
// every field the source asks it off for. On main, each was on.
test('every field Preact draws with spellcheck off has it off, as the property a browser reads', () => {
  // Every field found on, so one run names them all.
  const on = [];
  for (const [what, make, hooks, secrets] of SCREENS) {
    const run = make();
    const fields = spelled(run);
    for (const h of hooks) assert.ok(fields.some((f) => h in f.attrs), what + ': no ' + h + ' with a spellcheck in ' + run.el('list').innerHTML);
    for (const f of fields) {
      const hook = Object.keys(f.attrs).find((k) => k.startsWith('data-')) || f.localName;
      if (f.spellcheck !== false || f.getAttribute('spellcheck') !== 'false') on.push(what + ': ' + hook);
    }
    // **A secret's field** also fills nothing in from before, and
    // capitalizes nothing: off, or a one-time code's own token.
    for (const h of secrets) {
      const f = fields.find((x) => h in x.attrs);
      assert.ok(['off', 'one-time-code'].includes(f.getAttribute('autocomplete')), what + ' ' + h + ': ' + f.markup.slice(0, 160));
      assert.equal(f.getAttribute('autocapitalize'), 'off', what + ' ' + h);
    }
  }
  assert.deepEqual(on, [], 'spellcheck on');
});

// **The scan**: in every part, a `spellcheck` is a real boolean -- `${false}`
// in a template, `false` in an attributes object -- or the markup of a screen
// still drawn as a string, inside a single-quoted string that starts with
// `<`, where the attribute's text is what a browser parses.
const PARTS = path.join(here, '../app/parts');
const spellcheckOk = (line, at, sign, rest) => {
  if (sign === ':') return /^(false|true)\b/.test(rest);
  if (/^\$\{(false|true)\}/.test(rest)) return true;
  return /^["']/.test(rest) && /'<[^'`]*$/.test(line.slice(0, at));
};
const scan = (line) => [...line.matchAll(/spellcheck\s*([=:])\s*/g)]
  .map((m) => spellcheckOk(line, m.index, m[1], line.slice(m.index + m[0].length)));
test("no part sets spellcheck to a string on what Preact draws", () => {
  let seen = 0;
  const strings = [];
  for (const name of readdirSync(PARTS).filter((n) => n.endsWith('.js'))) {
    readFileSync(path.join(PARTS, name), 'utf8').split('\n').forEach((line, i) => {
      if (/^\s*\/\//.test(line)) return;
      for (const ok of scan(line)) {
        seen += 1;
        if (!ok) strings.push(name + ':' + (i + 1));
      }
    });
  }
  assert.ok(seen >= 15, 'found the fields: ' + seen);
  assert.deepEqual(strings, [], 'spellcheck set as a string');
  // The scan finds what it looks for, and passes what's right.
  for (const bad of ['html`<input spellcheck="false"/>`', '<textarea spellcheck="false">', "attrs: { spellcheck: 'false' }",
    '{ autocapitalize: "off", spellcheck: "false" }', 'spellcheck=${"false"}', "x = '<b>' + html`<input spellcheck=\"false\">`"]) {
    assert.ok(scan(bad).includes(false), bad);
  }
  for (const good of ['html`<input spellcheck=${false}/>`', '{ spellcheck: false }', "h += '<textarea data-soul=\"1\" spellcheck=\"false\" '"]) {
    assert.ok(!scan(good).includes(false), good);
  }
});
