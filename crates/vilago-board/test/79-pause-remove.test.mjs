// The tasks app's tests for Pause, Resume and Remove on an agent's page
// (#2214): app/parts/39-agent-page.js's buttons and `RemoveView`, and what the
// harness's `agentconfig.removal` and `agentconfig.changed` do to them.
import test from 'node:test';
import assert from 'node:assert/strict';
import { EX, clone, goldenCard, press, sets, payloads, sentKinds } from './harness.mjs';

const kinds = (run, kind) => payloads(run.sent).filter((p) => p.kind === kind);
const all = (run, sel) => { run.text(); return run.el('list').querySelectorAll(sel); };
const facts2 = (over = {}) => {
  const f = clone(EX.facts);
  Object.assign(f.agents.find((a) => a.agent === 'j2'), over);
  return f;
};

test('an agent that works offers Pause, and Pause sends one pause and shows it paused', () => {
  const run = goldenCard('#agent-j2');
  const t = run.text();
  assert.ok(t.includes('Pause Du - j2'), t);
  assert.ok(t.includes('Remove Du - j2…'), t);
  press(run, '[data-pause]');
  const sent = kinds(run, 'agentconfig.pause');
  assert.equal(sent.length, 1);
  assert.equal(sent[0].agent, 'j2');
  const after = run.text();
  assert.ok(after.includes('Du - j2 is paused.'), after);
  assert.ok(after.includes('Resume Du - j2'), after);
});

test('a paused agent says so, how many messages wait, and offers Resume, which sends one resume', () => {
  const run = goldenCard('#agent-j2', [facts2({ paused: true, waiting: 2 })]);
  const t = run.text();
  assert.ok(t.includes('is paused. 2 messages are waiting for it.'), t);
  assert.ok(t.includes('answering anyone'), t);
  press(run, '[data-pause]');
  assert.equal(kinds(run, 'agentconfig.resume').length, 1);
  assert.equal(kinds(run, 'agentconfig.pause').length, 0);
  assert.ok(!run.text().includes('is paused.'), 'shown answering again');
});

test('one message waiting is said in the singular, and none is not said', () => {
  assert.ok(goldenCard('#agent-j2', [facts2({ paused: true, waiting: 1 })]).text().includes('1 message is waiting for it.'));
  const t = goldenCard('#agent-j2', [facts2({ paused: true, waiting: 0 })]).text();
  assert.ok(t.includes('is paused.') && !t.includes('waiting for it'), t);
});

test('an agent being removed offers neither Pause nor Remove', () => {
  const t = goldenCard('#agent-j2', [facts2({ paused: true, removing: true })]).text();
  assert.ok(t.includes('is being removed.'), t);
  assert.ok(!t.includes('Resume Du') && !t.includes('Remove Du - j2…'), t);
});

test('Remove goes to its own page, which asks for what removing ends, once', () => {
  const run = goldenCard('#agent-j2');
  press(run, '[data-go]', (b) => b.dataset.go === 'agent-j2-remove');
  const t = run.text();
  assert.ok(t.includes('Remove Du - j2?'), t);
  assert.ok(t.includes('be undone from the app.'), t);
  run.text();
  assert.equal(kinds(run, 'agentconfig.ask_removal').length, 1, 'asked once, however often it is drawn');
});

test("the Remove page says this agent's own counts, and the name is typed before the button works", () => {
  const run = goldenCard('#agent-j2-remove', [EX.removal]);
  const t = run.text();
  assert.ok(t.includes('its 3 groups'), t);
  assert.ok(t.includes('Its 2 open tasks are cancelled, and its 1 scheduled job is deleted.'), t);
  assert.ok(t.includes('Type j2 to confirm'), t);
  assert.ok(t.includes('The name j2 is never given to another agent.'), t);
  const go = () => all(run, '[data-remove-go]')[0];
  assert.ok(go().disabled, 'off until the name is typed');
  sets(run, '[data-remove-typed]', 'j');
  assert.ok(go().disabled, 'off for a part of it');
  press(run, '[data-remove-go]');
  assert.equal(kinds(run, 'agentconfig.remove').length, 0, 'a tap on it while off sends nothing');
  sets(run, '[data-remove-typed]', 'j2');
  assert.ok(!go().disabled, 'on once typed');
  press(run, '[data-remove-go]');
  const sent = kinds(run, 'agentconfig.remove');
  assert.equal(sent.length, 1);
  assert.deepEqual([sent[0].agent, sent[0].typed], ['j2', 'j2']);
  assert.ok(run.text().includes('is being removed'), run.text());
});

test("a person's last agent can't be removed from its page", () => {
  const run = goldenCard('#agent-j2-remove', [{ ...EX.removal, last: true }]);
  const t = run.text();
  assert.ok(t.includes('Make another agent first.'), t);
  sets(run, '[data-remove-typed]', 'j2');
  assert.ok(all(run, '[data-remove-go]')[0].disabled, 'off even when typed');
});

test('a refused remove is said, and the person can try again', () => {
  const run = goldenCard('#agent-j2-remove', [EX.removal]);
  sets(run, '[data-remove-typed]', 'j2');
  press(run, '[data-remove-go]');
  run.arrive(EX.changed_refused);
  const t = run.text();
  assert.ok(t.includes('Make another agent first.'), t);
  assert.ok(!t.includes('is being removed'), t);
  assert.ok(sentKinds(run).includes('agentconfig.remove'));
});

test('the Remove page is not the page of another agent, and starts with nothing typed', () => {
  const run = goldenCard('#agent-j2-remove', [EX.removal]);
  sets(run, '[data-remove-typed]', 'j2');
  press(run, '[data-go]', (b) => b.dataset.go === 'agent-j2');
  press(run, '[data-go]', (b) => b.dataset.go === 'agent-j2-remove');
  assert.equal(all(run, '[data-remove-typed]')[0].value, '', 'drawn afresh: nothing typed');
});
