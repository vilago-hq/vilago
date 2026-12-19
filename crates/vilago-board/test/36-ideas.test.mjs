// The tasks app's tests for app/parts/36-ideas.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { EX, clone, facts, tap } from './harness.mjs';
import { seat, IDEA_LIST, ideaOf, ideasCard } from './harness.mjs';
import { shows, tapIdea, ideaSettles } from './harness.mjs';
import { unescape } from './harness.mjs';
test('the Ideas tab says what Vilago is, then the ideas; inviting only to an operator', () => {
  // The golden seat facts are the founder's since #966 (`operator: true`).
  let run = ideasCard({ ...EX.facts_seat, operator: false });
  let t = run.text();
  assert.equal(run.el('sub').textContent, 'Ideas');
  assert.ok(t.includes('class="hero"'), t);
  // (Yuki's own text now says messages are encrypted, #1914: it is his claim to make.)
  for (const i of IDEA_LIST.filter((i) => !i.operator)) assert.ok(shows(t, i.title) && shows(t, i.line), i.id + ': ' + t);
  assert.ok(!t.includes(ideaOf('invite').title), 'inviting is an operator\'s');
  run = ideasCard({ ...EX.facts_seat, operator: true });
  assert.ok(run.text().includes(ideaOf('invite').title), run.text());
});
test('the web-research ideas show only when one of your agents searches the web: a Claude or ChatGPT provider', () => {
  const web = IDEA_LIST.filter((i) => i.web);
  assert.deepEqual(web.map((i) => i.id), ['shop', 'research', 'price', 'flight']);
  // The example seat's agents are on `cc`, a claude-code provider.
  let t = ideasCard().text();
  for (const i of web) assert.ok(shows(t, i.title), i.id + ': ' + t);
  const routed = clone(EX.facts_seat);
  routed.providers = [{ name: 'or', kind: 'openai-compatible', whose: 'install', model: 'm', works: true }];
  routed.agents = routed.agents.map((a) => ({ ...a, provider: 'or', pinned: null }));
  t = ideasCard(routed).text();
  for (const i of web) assert.ok(!shows(t, i.title), i.id + ' shown with no agent that searches: ' + t);
  assert.ok(shows(t, ideaOf('briefing').title), 'the others still show: ' + t);
  const codex = clone(routed);
  codex.providers.push({ name: 'cx', kind: 'codex', whose: 'install', model: null, works: true });
  codex.agents[0].provider = 'cx';
  t = ideasCard(codex).text();
  for (const i of web) assert.ok(shows(t, i.title), i.id + ' hidden with a codex agent: ' + t);
});
test('the flight idea asks for the whole job: every traveller, the moment check-in opens, each pass sent here, no upsells (#2061)', () => {
  const f = ideaOf('flight');
  assert.equal(f.title, 'I can check you in for your flight');
  assert.equal(f.web, true, 'it needs the browser');
  const ids = IDEA_LIST.map((i) => i.id);
  assert.equal(ids.indexOf('flight'), ids.indexOf('price') + 1, 'after price, with the other errands');
  for (const w of ['everyone on the booking', 'as soon as check-in opens', 'each boarding pass', 'seat', "Don't buy seats, bags or upgrades"])
    assert.ok(f.text.includes(w), w + ': ' + f.text);
  const t = ideasCard().text();
  assert.ok(shows(t, f.title) && shows(t, f.line), t);
});
test("a tap drafts the idea in the chat the person picks, sends the harness nothing, and says to pick their agent's", async () => {
  const run = ideasCard();
  const drafts = [];
  run.sandbox.webxdc.sendToChat = (m) => { drafts.push(m); return Promise.resolve(); };
  const before = run.sent.length;
  let t = tapIdea(run, 'briefing');
  assert.deepEqual(JSON.parse(JSON.stringify(drafts)), [{ text: ideaOf('briefing').text }]);
  assert.equal(run.sent.length, before, 'nothing is sent to the harness');
  assert.ok(t.includes('pick your agent&#39;s chat') || t.includes("pick your agent's chat"), t);
  // MEASURED: it resolves before the person picks, so nothing says "sent".
  await ideaSettles();
  t = run.text();
  assert.ok(!/\bsent\b/i.test(t.replace(/send it/g, '')), t);
  assert.ok(!t.includes('data-idea-copy'), 'no Copy when the draft was handed over: ' + t);
});
test('with no sendToChat, an idea shows its text with Copy, which copies it', async () => {
  const run = ideasCard();
  let t = tapIdea(run, 'week');
  // Its text is the field's own value, as Preact sets it (#1869 PR 7a).
  const box = run.el('list').querySelectorAll('[data-idea-text]')[0];
  assert.ok(t.includes('data-idea-text="week"') && box.value === ideaOf('week').text, t);
  let copied = null;
  run.sandbox.navigator = { clipboard: { writeText: async (x) => { copied = x; } } };
  run.el('list').querySelectorAll('[data-idea-copy]')[0].onclick();
  await ideaSettles();
  assert.equal(copied, ideaOf('week').text);
  assert.ok(run.text().includes('>Copied</button>'), run.text());
});
test('a sendToChat that fails, or throws, falls back to Copy', async () => {
  for (const fail of [() => Promise.reject(new Error('no')), () => { throw new Error('no'); }]) {
    const run = ideasCard();
    run.sandbox.webxdc.sendToChat = fail;
    tapIdea(run, 'digest');
    await ideaSettles();
    const t = run.text();
    assert.ok(t.includes('data-idea-copy="digest"'), t);
    assert.ok(!t.includes('pick your agent'), 'no draft to pick a chat for: ' + t);
  }
});
// **The top card** (#1914; Yuki, 2026-11-22): the Vilago logo -- the mark and
// the name -- and Yuki's text, word for word with three typos fixed.
const HERO_HEAD = 'Vilago gives you a clean, well lit place to collaborate with agents';
const HERO_POINTS = [
  'Vilago is open source and is a messaging harness for the open source Delta Chat messaging app',
  'You pick the AI providers - frontier, open weight, local',
  'You control where they run - your computer or a server you control',
  'You decide what data, tools, and services to give to your agents',
  'Agents use cryptographic identity, messages are encrypted, and a network proxy ensures agents never see passwords and keys',
  'Vilago lets you collaborate with multiple agents and people in the same chats',
  'Vilago is messaging forward - send messages in groups and 1:1s, leave voice messages, make live phone calls, send files and photos',
  'Have your agents build their own apps that run in your messaging chats',
];
const heroOf = (t) => t.slice(t.indexOf('<div class="hero">'), t.indexOf('<div class="sect">'));
test("the top card wears the Vilago logo, and says Yuki's text word for word", () => {
  const t = ideasCard().text();
  const hero = heroOf(t);
  assert.ok(hero.startsWith('<div class="hero"><div class="herohead"><svg class="vmark herologo"'), hero);
  assert.ok(hero.includes('<span class="heroname">Vilago</span>'), 'the name beside the mark: ' + hero);
  assert.ok(hero.includes('<h3>' + HERO_HEAD + '</h3>'), hero);
  const items = [...hero.matchAll(/<li>([^<]*)<\/li>/g)].map((m) => unescape(m[1]));
  assert.deepEqual(items, HERO_POINTS, 'the eight points, as Yuki wrote them');
  assert.ok(hero.includes('>Read more on the web site</button>'), hero);
  assert.ok(!t.includes('village of people'), 'the old heading is gone');
  assert.ok(!hero.includes('class="h1"') && !hero.includes('viewBox="0 0 320 120"'), "the houses illustration is gone");
  assert.ok(!hero.includes('<p>'), 'the old paragraph is gone');
});
test('Read more on the web site opens vilago.dev, and nothing else', () => {
  const run = ideasCard();
  const opened = [];
  run.sandbox.open = (...a) => opened.push(a);
  run.text();
  const links = run.el('list').querySelectorAll('[data-hero-web]');
  assert.equal(links.length, 1);
  links[0].onclick();
  assert.deepEqual(opened, [['https://vilago.dev', '_blank']]);
});
test('the call idea is now the shopping one, shown only with an agent that browses the web', () => {
  assert.equal(ideaOf('call'), undefined, 'no call idea');
  const shop = ideaOf('shop');
  assert.equal(shop.title, 'I can browse the web and, if you want, shop for you');
  assert.equal(shop.web, true);
  assert.ok(!IDEA_LIST.some((i) => /call you when it/.test(i.title)));
  const routed = clone(EX.facts_seat);
  routed.providers = [{ name: 'or', kind: 'openai-compatible', whose: 'install', model: 'm', works: true }];
  routed.agents = routed.agents.map((a) => ({ ...a, provider: 'or', pinned: null }));
  assert.ok(shows(ideasCard().text(), shop.title), 'with an agent that browses');
  assert.ok(!shows(ideasCard(routed).text(), shop.title), 'and not without');
});
