// The mail reply card (#2019, docs/mocks/2026-11-25-mail-reply-card): screen A
// for a request that is a reply to a mail, as the mock draws it. Who it is from,
// the agent's line on the mail, the reply with its people fixed, its subject and
// the draft; Send, Edit (the text only, with Save and Cancel) and Don't send;
// what Send carries when the text was edited; the card updated by a second mail;
// and "Sent to Ana" or "Not sent" after. Made-up names throughout.
import test from 'node:test';
import assert from 'node:assert/strict';
import { AEX, unescape, payloads, approveCard, decided, facts, yukisSeat } from './harness.mjs';

const all = (run, sel) => { run.text(); return run.el('list').querySelectorAll(sel); };
const one = (run, sel, pick = () => true) => all(run, sel).find(pick);
const tapAttr = (run, attr) => {
  const b = one(run, '[' + attr + ']');
  assert.ok(b, 'no ' + attr + ' in ' + run.text());
  b.onclick();
  return run.text();
};
const tapYes = (run) => one(run, '[data-approve]', (b) => b.dataset.approve === 'yes').onclick();

const ROW = AEX['row-reply'];
const REPLY = ROW.approval.asked.reply;
const withReply = (patch = {}, rowPatch = {}) => ({
  ...ROW, ...rowPatch,
  approval: { ...ROW.approval, asked: { ...ROW.approval.asked, reply: { ...REPLY, ...patch } } },
});
const card = (row) => approveCard([row], '#approve-' + row.id);

test('a reply is drawn as the mock draws it', () => {
  const run = card(ROW);
  const t = unescape(run.text());
  for (const s of [
    '<div class="flowname">Reply to Ana Ruiz</div>',
    '<div class="acctstrip">From <b>yuki@example.com</b></div>',
    "j1 drafted it from Ana Ruiz's mail · ",
    "<div class=\"lbl\">Ana Ruiz's mail</div><p class=\"summary\">Ana asks if you're free for dinner on Friday, at 7pm at Lupa.</p>",
    '<div class="lbl">Your reply</div><dl class="kv"><dt>To</dt><dd>Ana Ruiz <ana@example.org><span class="fixed">the thread\'s</span></dd>',
    '<dt>Subject</dt><dd>Re: Dinner Friday?</dd>',
    '<div class="asked">Hi Ana,\n\nFriday at 7 sounds great.\n\nYuki</div>',
    "It goes only to the people on Ana Ruiz's thread. Edit changes the text.",
    '<button class="big" data-approve="yes">Send</button><button class="quiet" data-reply-edit="1">Edit</button>',
    '<button class="quiet" data-approve="no">Don\'t send</button>',
  ]) assert.ok(t.includes(s), s + '\n' + t);
  assert.ok(!t.includes('data-approve="always"') && !t.includes('data-approve="all"'), t);
  assert.equal(run.el('list').writes, 0, 'drawn by Preact, not written as markup');
});

test('what an agent and a stranger wrote is text on the card', () => {
  const H = '<img src=x onerror=alert(1)>" data-evil="1';
  const run = card(withReply({ name: H, her_mail: H, subject: H, text: H, to: [H] }));
  const t = run.text();
  assert.ok(!t.includes('<img') && !t.includes('data-evil="1"'), t);
  assert.ok(unescape(t).includes(H), 'the words are there, as text');
});

test('Send with nothing edited sends the draft as it is: no text in the decision', () => {
  const run = card(ROW);
  tapYes(run);
  const [p] = decided(run);
  assert.deepEqual([p.ref, p.allow, 'text' in p, 'standing' in p, 'scope' in p], ['actions:41', true, false, false, false]);
});

test('Edit opens the text box, Cancel closes it and nothing was kept', () => {
  const run = card(ROW);
  let t = tapAttr(run, 'data-reply-edit');
  assert.ok(t.includes('<textarea class="edit"'), t);
  assert.ok(t.includes('data-reply-save="1"') && t.includes('data-reply-cancel="1"'), t);
  assert.ok(!t.includes('data-approve="yes"'), 'no Send while the box is open: ' + t);
  assert.ok(t.includes('To and the subject stay as they are'), t);
  assert.ok(t.includes('<dd>Re: Dinner Friday?</dd>') || t.includes('Re: Dinner Friday?'), 'the subject stays: ' + t);
  one(run, "[data-reply-box]").value = 'something else entirely';
  t = tapAttr(run, 'data-reply-cancel');
  assert.ok(t.includes('Friday at 7 sounds great.') && !t.includes('something else entirely'), t);
  tapYes(run);
  assert.equal('text' in decided(run)[0], false, 'a cancelled edit is not sent');
});

test('Save keeps the text on the screen, and Send sends exactly it', () => {
  const run = card(ROW);
  tapAttr(run, 'data-reply-edit');
  one(run, "[data-reply-box]").value = "Hi Ana,\n\nFriday at 7 sounds great. I'll bring dessert!\n\nYuki";
  const t = tapAttr(run, 'data-reply-save');
  assert.ok(unescape(t).includes("I'll bring dessert!"), t);
  assert.ok(!t.includes('<textarea'), t);
  tapYes(run);
  const [p] = decided(run);
  assert.equal(p.text, "Hi Ana,\n\nFriday at 7 sounds great. I'll bring dessert!\n\nYuki");
  assert.equal(p.allow, true);
});

test("an empty text isn't saved, and Don't send carries no text", () => {
  const run = card(ROW);
  tapAttr(run, 'data-reply-edit');
  one(run, "[data-reply-box]").value = '   ';
  const t = tapAttr(run, 'data-reply-save');
  assert.ok(t.includes('<textarea'), 'still open: ' + t);
  one(run, "[data-reply-box]").value = 'x';
  tapAttr(run, 'data-reply-save');
  one(run, '[data-approve]', (b) => b.dataset.approve === 'no').onclick();
  const [p] = decided(run);
  assert.deepEqual([p.allow, 'text' in p], [false, false]);
});

test('a second mail on the thread updates the card: marked Updated, and an older edit does not cover the new draft', () => {
  const run = card(ROW);
  tapAttr(run, 'data-reply-edit');
  one(run, "[data-reply-box]").value = 'my edit of the first draft';
  tapAttr(run, 'data-reply-save');
  assert.ok(unescape(run.text()).includes('my edit of the first draft'));
  // The harness amends the one request: a new line, a new draft, updated.
  const upd = withReply({ updated: true, her_mail: 'Ana says 7:30 suits better, same place.', text: 'Hi Ana,\n\n7:30 works.\n\nYuki' });
  run.arrive(facts([upd], yukisSeat));
  const t = unescape(run.text());
  assert.ok(t.includes('Ana Ruiz wrote again · ') && t.includes('<span class="updated">Updated</span>'), t);
  assert.ok(t.includes('Ana says 7:30 suits better, same place.'), t);
  assert.ok(t.includes('7:30 works.') && !t.includes('my edit of the first draft'), 'the new draft, not the old edit: ' + t);
  tapYes(run);
  assert.equal('text' in decided(run)[0], false, 'nothing of the old edit is sent');
});

test('Sent to Ana, and Not sent, after the answer', () => {
  let run = card(ROW);
  tapYes(run);
  assert.ok(run.text().includes('Sending'), run.text());
  run.arrive({ ...AEX['result-allowed'], request: decided(run)[0].request });
  let t = unescape(run.text());
  assert.ok(t.includes('<div class="big2">Sent to Ana Ruiz</div>'), t);
  assert.ok(t.includes('Your reply to “Dinner Friday?” went from yuki@example.com, in the thread. The card is closed.'), t);
  assert.ok(t.includes('<div class="flowname">Reply to Ana Ruiz</div>'), t);
  run = card(ROW);
  one(run, '[data-approve]', (b) => b.dataset.approve === 'no').onclick();
  run.arrive({ ...AEX['result-allowed'], outcome: 'not allowed', request: decided(run)[0].request });
  t = unescape(run.text());
  assert.ok(t.includes('<div class="big2">Not sent</div>'), t);
  assert.ok(t.includes('Nothing went to Ana Ruiz, and the card is closed. If Ana Ruiz writes again, j1 drafts a new reply.'), t);
});

test('the decision carries the text, and only a yes does', () => {
  const run = card(ROW);
  tapAttr(run, 'data-reply-edit');
  one(run, "[data-reply-box]").value = 'edited';
  tapAttr(run, 'data-reply-save');
  tapYes(run);
  assert.deepEqual(payloads(run.sent).filter((p) => p.kind === 'approval.decide').map((p) => [p.allow, p.text]), [[true, 'edited']]);
});
