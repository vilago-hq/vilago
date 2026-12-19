// The file reviewer's Sent section (#2071): a file whose comments were sent
// is kept, read-only, with its comments, and #112's bug (a sent file coming
// back among the open ones) cannot return. The page's own state functions,
// between /*SENT*/ and /*SENT_END*/, run in a vm over plain objects.
import { test, assert, page, between, sentCode, freshState, clone } from './harness.mjs';

const A = sentCode();
const SELF = 'me@x';
const NOW = 1_800_000_000_000;

const doc = (fileId, title, content = 'one\ntwo\nthree\n', extra = {}) => ({ type: 'document', version: 1.65, fileId, chunks: [{ title, content, ...extra }] });
const documentUpdate = (fileId, title, content, extra) => ({ payload: doc(fileId, title, content, extra), serial: 1, max_serial: 9 });
const commentsUpdate = (fileId, title, by, comments, info) => ({
  payload: { type: 'comments', fileTitle: title, fileId, comments, senderAddr: by },
  info: info === undefined ? undefined : info, serial: 2, max_serial: 9,
});
const onLine = (n, text, context = 'ctx') => ({ comment: text, line: n, context });
const onPara = (n, text, context = 'ctx') => ({ comment: text, paragraph: n, context });
const ctx = (over = {}) => ({ selfAddr: SELF, live: false, now: NOW, ...over });
const ids = (st) => st.documents.map((d) => d.fileId);

test('a replay of document then comments keeps the file under Sent and not among the open ones', () => {
  const st = freshState();
  assert.deepEqual(clone(A.applyDocument(st, documentUpdate('f1', 'plan.md', '# Plan\n\nWe ship Thursday.'))), { sent: false, added: 1 });
  assert.deepEqual(ids(st), ['f1']);
  const r = A.applyComments(st, commentsUpdate('f1', 'plan.md', SELF, [onPara(1, 'Wednesday?')]), ctx());
  assert.equal(r.removed, 1);
  assert.deepEqual(ids(st), [], 'it left the open files');
  assert.equal(st.sent.length, 1);
  assert.equal(st.sent[0].docs[0].content, '# Plan\n\nWe ship Thursday.', 'its text is kept');
  assert.equal(A.entryCount(st.sent[0]), 1);
  assert.equal(st.sentFileIds.f1, true);
});

test('the reverse order, comments before the document, also keeps it under Sent and never open', () => {
  const st = freshState();
  A.applyComments(st, commentsUpdate('f1', 'plan.md', SELF, [onPara(1, 'Wednesday?')]), ctx());
  const r = A.applyDocument(st, documentUpdate('f1', 'plan.md', '# Plan\n\nWe ship Thursday.'));
  assert.deepEqual(clone(r), { sent: true });
  assert.deepEqual(ids(st), [], '#112: a sent id is never open');
  assert.equal(st.sent[0].docs.length, 1);
  assert.equal(st.sent[0].docs[0].content, '# Plan\n\nWe ship Thursday.');
});

test('every order of three files’ updates leaves no sent id among the open files, and keeps all three', () => {
  const files = ['a', 'b', 'c'].map((n) => ({ id: 'f' + n, title: n + '.md' }));
  const updates = [];
  for (const f of files) {
    updates.push(documentUpdate(f.id, f.title, 'text of ' + f.title));
    updates.push(commentsUpdate(f.id, f.title, SELF, [onPara(0, 'c on ' + f.title)]));
  }
  const perms = (xs) => (xs.length <= 1 ? [xs] : xs.flatMap((x, i) => perms([...xs.slice(0, i), ...xs.slice(i + 1)]).map((p) => [x, ...p])));
  let n = 0;
  for (const order of perms(updates.map((_, i) => i))) {
    const st = freshState();
    for (const i of order) {
      const u = updates[i];
      if (u.payload.type === 'comments') A.applyComments(st, u, ctx());
      else A.applyDocument(st, u);
      for (const d of st.documents) assert.ok(!st.sentFileIds[d.fileId], `order ${order}: ${d.fileId} is sent and open`);
    }
    assert.deepEqual(ids(st), [], `order ${order}`);
    assert.equal(st.sent.length, 3, `order ${order}`);
    for (const e of st.sent) {
      assert.equal(e.docs.length, 1, `order ${order}: ${e.key} has its file`);
      assert.equal(e.sends.length, 1, `order ${order}: ${e.key} has its send`);
    }
    n++;
  }
  assert.equal(n, 720);
});

test('the same update seen twice is kept once', () => {
  const st = freshState();
  const u = commentsUpdate('f1', 'plan.md', SELF, [onPara(0, 'x')]);
  A.applyDocument(st, documentUpdate('f1', 'plan.md', 'a'));
  A.applyComments(st, u, ctx());
  A.applyComments(st, u, ctx());
  A.applyDocument(st, documentUpdate('f1', 'plan.md', 'a'));
  assert.equal(st.sent.length, 1);
  assert.equal(st.sent[0].sends.length, 1);
  assert.equal(st.sent[0].docs.length, 1);
  assert.deepEqual(ids(st), []);
});

test('a live send has a time; a replayed one says "sent earlier" and never a guessed time', () => {
  const live = freshState();
  A.applyComments(live, commentsUpdate('f1', 'plan.md', SELF, [onPara(0, 'x')]), ctx({ live: true }));
  assert.equal(live.sent[0].sends[0].at, NOW);
  assert.match(A.entryWhen(live.sent[0], NOW), /\d/, 'a time');
  const replayed = freshState();
  A.applyComments(replayed, commentsUpdate('f1', 'plan.md', SELF, [onPara(0, 'x')]), ctx({ live: false }));
  assert.equal(replayed.sent[0].sends[0].at, null);
  assert.equal(A.entryWhen(replayed.sent[0], NOW), 'sent earlier');
  // One send we didn't watch makes the whole entry "sent earlier".
  A.applyComments(replayed, commentsUpdate('f1', 'plan.md', 'ana@x', [onPara(1, 'y')], 'Ana sent 1 comment for plan.md'), ctx({ live: true }));
  assert.equal(A.entryWhen(replayed.sent[0], NOW), 'sent earlier');
});

test('our own send moves the file at once, and the echo of it only confirms: one send, one time', () => {
  const st = freshState();
  A.applyDocument(st, documentUpdate('f1', 'plan.md', 'text'));
  const comments = [onPara(0, 'Wednesday?')];
  const r = A.moveFileToSent(st, 'f1', 'plan.md', { by: 'You', mine: true, at: NOW, fileTitle: 'plan.md', comments, local: true });
  assert.equal(r.removed, 1);
  assert.deepEqual(ids(st), []);
  assert.equal(st.sent[0].sends.length, 1);
  // The update comes back to our own listener, live, a moment later.
  A.applyComments(st, commentsUpdate('f1', 'plan.md', SELF, comments), ctx({ live: true, now: NOW + 900 }));
  assert.equal(st.sent[0].sends.length, 1, 'the echo is not a second send');
  assert.equal(st.sent[0].sends[0].at, NOW, 'and keeps the time of the tap');
  assert.equal(st.sent[0].sends[0].echoed, true);
});

test('Send moves a chunked file whole: its siblings go with it, in file order', () => {
  const st = freshState();
  A.applyDocument(st, { payload: { type: 'document', fileId: 'big', language: 'rust', chunks: [
    { title: 'big.rs (1-3)', content: 'a\nb\nc', startLine: 1 }, { title: 'big.rs (4-6)', content: 'd\ne\nf', startLine: 4 } ] } });
  A.applyDocument(st, documentUpdate('other', 'other.md', 'x'));
  assert.equal(st.documents.length, 3);
  A.moveFileToSent(st, 'big', 'big.rs (4-6)', { by: 'You', mine: true, at: NOW, fileTitle: 'big.rs (4-6)', comments: [onLine(5, 'why')], local: true });
  assert.deepEqual(ids(st), ['other'], 'only the other file is still open');
  assert.equal(st.sent.length, 1, 'one entry for the file');
  assert.deepEqual(clone(st.sent[0].docs.map((d) => d.title)), ['big.rs (1-3)', 'big.rs (4-6)']);
  assert.equal(st.sent[0].title, 'big.rs', 'the chunk suffix is not part of the file’s name');
  assert.deepEqual(clone(A.commentsFor(st.sent[0], 'big.rs (4-6)')), { 5: [{ by: 'You', text: 'why', context: 'ctx' }] });
  assert.deepEqual(clone(A.commentsFor(st.sent[0], 'big.rs (1-3)')), {}, 'the comment is on the chunk it was made on');
});

test('two senders on one file make one entry with two sends, named', () => {
  const st = freshState();
  A.applyDocument(st, documentUpdate('f1', 'plan.md', 'text'));
  A.applyComments(st, commentsUpdate('f1', 'plan.md', SELF, [onPara(0, 'a'), onPara(1, 'b')]), ctx());
  A.applyComments(st, commentsUpdate('f1', 'plan.md', 'ana@x', [onPara(1, 'c')], 'Ana sent 1 comment for plan.md'), ctx());
  assert.equal(st.sent.length, 1);
  assert.equal(st.sent[0].sends.length, 2);
  assert.equal(A.entryCount(st.sent[0]), 3);
  assert.equal(A.entryNames(st.sent[0]), 'You and Ana');
  assert.deepEqual(clone(A.commentsFor(st.sent[0], 'plan.md')[1]).map((c) => c.by + ':' + c.text), ['You:b', 'Ana:c'], 'each says who wrote it');
});

test('a comments update with no fileId, from before 1.60, still works, by title', () => {
  const st = freshState();
  A.applyDocument(st, { payload: { type: 'document', chunks: [{ title: 'old.md', content: 'text' }] } });
  assert.equal(st.documents.length, 1);
  A.applyComments(st, { payload: { type: 'comments', fileTitle: 'old.md', comments: [onPara(0, 'hi')], senderAddr: SELF }, serial: 3, max_serial: 9 }, ctx());
  assert.deepEqual(ids(st), []);
  assert.equal(st.sent[0].key, 'title:old.md');
  assert.equal(st.sentTitles['old.md'], true);
  // The old single-payload document form of the same title is kept, not reopened.
  const r = A.applyDocument(st, { payload: { title: 'old.md', markdown: 'text again' } });
  assert.deepEqual(clone(r), { sent: true });
  assert.equal(st.documents.length, 0);
});

test('a cache restore keeps Sent, and drops a sent file found in the cache’s open list', () => {
  const st = freshState();
  A.applyDocument(st, documentUpdate('f1', 'plan.md', 'text'));
  A.applyDocument(st, documentUpdate('f2', 'notes.md', 'more'));
  A.applyComments(st, commentsUpdate('f1', 'plan.md', SELF, [onPara(0, 'x')]), ctx({ live: true }));
  // What the cache holds: f1 is sent, and (as an older write could leave it) also still open.
  const cache = clone({ docs: [...st.documents, { title: 'plan.md', content: 'text', fileId: 'f1' }], sentFileIds: st.sentFileIds, sentTitles: st.sentTitles, sent: st.sent });
  const back = freshState();
  back.documents.push(...cache.docs);
  back.sentFileIds = cache.sentFileIds;
  assert.equal(A.restoreSent(back, cache.sent), 1);
  assert.equal(A.dropSentFromOpen(back), 1);
  assert.deepEqual(ids(back), ['f2'], '#112: a sent file is not open after a restore');
  assert.equal(back.sent[0].sends[0].at, NOW, 'Sent keeps what it had, time included');
  assert.equal(back.sent[0].docs[0].content, 'text');
});

test('what the cache hands back is checked: shapes, bounds, text only', () => {
  const st = freshState();
  const garbage = [null, 7, 'x', {}, { key: 5 }, { key: 'k', docs: 'no', sends: [] },
    { key: 'id:g', docs: [null, { title: 7, content: { a: 1 } }], sends: [null, { by: 'A'.repeat(500), at: 'soon', comments: [{ comment: 'ok', paragraph: 1 }, { comment: 9, line: 1 }, { comment: 'no anchor' }] }] }];
  assert.equal(A.restoreSent(st, garbage), 1);
  const e = st.sent[0];
  assert.equal(e.docs.length, 1);
  assert.equal(e.docs[0].content, null);
  assert.equal(e.sends[0].by.length, 40);
  assert.equal(e.sends[0].at, null);
  assert.equal(e.sends[0].comments.length, 1);
  assert.equal(A.restoreSent(st, 'not a list'), 0);
});

test('the 21st sent file drops the oldest, whole', () => {
  const st = freshState();
  for (let i = 1; i <= 21; i++) A.applyComments(st, commentsUpdate('f' + i, 'f' + i + '.md', SELF, [onPara(0, 'c' + i)]), ctx());
  assert.equal(st.sent.length, 20);
  assert.ok(!st.sent.some((e) => e.key === 'id:f1'), 'the oldest is gone');
  assert.deepEqual(A.sentOrder(st).slice(0, 2).map((e) => e.key), ['id:f21', 'id:f20'], 'newest first');
  assert.equal(A.sentOrder(st)[19].key, 'id:f2');
});

test('past 400 KB the oldest files lose their text and keep their comments', () => {
  const st = freshState();
  const big = 'x'.repeat(150_000);
  for (let i = 1; i <= 4; i++) {
    A.applyDocument(st, documentUpdate('f' + i, 'f' + i + '.md', big));
    A.applyComments(st, commentsUpdate('f' + i, 'f' + i + '.md', SELF, [onPara(0, 'about ' + i, 'the line ' + i)]), ctx());
  }
  assert.ok(A.sentBytes(st) <= 400_000, A.sentBytes(st));
  const byKey = Object.fromEntries(st.sent.map((e) => [e.key, e]));
  assert.equal(byKey['id:f1'].docs[0].content, null, 'the oldest lost its text');
  assert.equal(byKey['id:f4'].docs[0].content, big, 'the newest kept it');
  assert.equal(A.entryCount(byKey['id:f1']), 1, 'but keeps its comments');
  assert.deepEqual(clone(A.keptComments(byKey['id:f1'], [])), [{ by: 'You', text: 'about 1', context: 'the line 1' }], 'and the lines they were on');
  // A file past the budget by itself is kept as comments alone.
  const huge = freshState();
  A.applyDocument(huge, documentUpdate('h', 'h.md', 'y'.repeat(500_000)));
  A.applyComments(huge, commentsUpdate('h', 'h.md', SELF, [onPara(0, 'z')]), ctx());
  assert.equal(huge.sent[0].docs[0].content, null);
  assert.equal(A.entryCount(huge.sent[0]), 1);
});

test('who sent: You for our address, a first name only from an info line of exactly the reviewer’s shape, else Someone', () => {
  assert.equal(A.senderName(SELF, SELF, 'whatever'), 'You');
  assert.equal(A.senderName('ana@x', SELF, 'Ana sent 2 comments for plan.md'), 'Ana');
  assert.equal(A.senderName('ana@x', SELF, 'Ana sent 1 comment for plan.md'), 'Ana');
  assert.equal(A.senderName('ana@x', SELF, '2 comments sent for plan.md'), 'Someone', 'no first name was written');
  assert.equal(A.senderName('ana@x', SELF, 'Ana Banana sent 2 comments for x'), 'Someone');
  assert.equal(A.senderName('ana@x', SELF, 'Ana said hi for plan.md'), 'Someone');
  assert.equal(A.senderName('ana@x', SELF, undefined), 'Someone');
  assert.equal(A.senderName('', '', 'Ana sent 2 comments for plan.md'), 'Ana', 'a claimed address proves nothing, and the label is only a label');
});

test('hostile text in a comment, its context, a title, a claimed name and the file stays text', () => {
  const evil = '<img src=x onerror=alert(1)><script>alert(2)</script>';
  const st = freshState();
  A.applyDocument(st, documentUpdate('f1', evil, evil));
  A.applyComments(st, commentsUpdate('f1', evil, 'evil@x', [onPara(0, evil, evil)], evil + ' sent 1 comment for ' + evil), ctx());
  const e = st.sent[0];
  assert.equal(e.sends[0].by, 'Someone', 'a name that doesn’t match the shape is not used');
  assert.equal(typeof e.sends[0].comments[0].comment, 'string');
  assert.equal(e.sends[0].comments[0].comment, evil, 'kept as the words they are');
  assert.equal(e.title, evil.trim());
  // And nothing that shows them writes markup.
  const code = between('/*SENT*/', '/*SENT_END*/');
  assert.ok(!/innerHTML|insertAdjacentHTML|document\.write/.test(code), 'the state code writes no markup');
  const ui = between('// ── #2071: the Sent list and a sent file', '// ── Document display');
  const html = [...ui.matchAll(/innerHTML\s*=\s*([^;]+);/g)].map((m) => m[1].trim());
  assert.deepEqual(html, ['ICON_BUBBLE', 'ICON_LOCK'], 'only the two constant icons are ever set as markup: ' + html);
});

test('comments are bounded, and what has no anchor or no text is dropped', () => {
  const many = Array.from({ length: 800 }, (_, i) => onLine(i + 1, 'c' + i));
  assert.equal(A.sanitizeComments(many).length, 500);
  const [c] = A.sanitizeComments([{ comment: 'x'.repeat(9000), line: 3, context: 'y'.repeat(900), slide: 2, extra: 'dropped' }]);
  assert.equal(c.comment.length, 4000);
  assert.equal(c.context.length, 300);
  assert.equal(c.slide, 2);
  assert.ok(!('extra' in c));
  assert.deepEqual(clone(A.sanitizeComments([{ comment: 'no anchor' }, { line: 1 }, null, 'x', { comment: 'ok', paragraph: 0 }])), [{ comment: 'ok', context: '', paragraph: 0 }]);
  assert.deepEqual(clone(A.sanitizeComments('nope')), []);
});

test('a sent file’s comments that match no kept text still show, as a plain list', () => {
  const st = freshState();
  A.applyComments(st, commentsUpdate('f1', 'plan.md', SELF, [onPara(2, 'Make it half past six.', 'Doors open at six.')]), ctx());
  const e = st.sent[0];
  assert.equal(e.docs.length, 0);
  assert.deepEqual(clone(A.keptComments(e, [])), [{ by: 'You', text: 'Make it half past six.', context: 'Doors open at six.' }]);
  assert.deepEqual(clone(A.keptComments(e, ['plan.md'])), [], 'except those of a part that is shown');
  assert.equal(A.countText(1), '1 comment');
  assert.equal(A.countText(3), '3 comments');
});

// ---- the page: what the screens do ------------------------------------------

test('on a sent file a bubble shows the comments read-only: no card, no Comment, no Send', () => {
  const card = page.slice(page.indexOf('function openCommentCard('));
  assert.ok(card.startsWith("function openCommentCard(anchor, quote) {\n  // #2071: on a sent file a bubble shows who wrote what, read-only. No card.\n  if (viewMode !== 'open') { showSentComments(anchor); return; }"), 'the card never opens outside the open files');
  assert.ok(page.includes("function sendComments() {\n  if (viewMode !== 'open' || activeIndex < 0) return;"), 'Send is for open files');
  assert.ok(page.includes("if (selState.mode === 'none' || viewMode !== 'open') return;"), 'the row’s Comment is for open files');
  assert.ok(page.includes('body.ro #sel-comment, body.ro #kebab-export { display: none; }'), 'a sent file’s row has Copy only, and no Export');
  const sentUi = between('// ── #2071: the Sent list and a sent file', '// ── Document display');
  assert.ok(!/saveComment|deleteComment|sendUpdate|openCommentCard\(|promptCloseTab/.test(sentUi), 'the Sent screens reach no comment, send or close action');
});

test('the strip shows Sent whenever something was sent, even with no file open', () => {
  assert.ok(page.includes("(documents.length === 0 && sentFiles.length === 0) ? 'none' : ''"));
  assert.ok(page.includes("if (sentFiles.length > 0) {\n    var sentTab"), 'the Sent tab is not tied to the open files');
});

test('the cache holds the Sent list, and loses it before it loses the ids', () => {
  const persist = between('function persistFrCacheNow() {', 'function persistFrCache() {');
  assert.equal((persist.match(/sent: sentFiles/g) || []).length, 2, 'the full write and the trimmed one carry it');
  const last = persist.slice(persist.lastIndexOf('try {'));
  assert.ok(!/sent: sentFiles/.test(last) && /sentFileIds: sentFileIds/.test(last), 'the last retry drops the list and keeps the ids');
  assert.ok(page.includes('restoreSent(sstate(), cache.sent);\n  dropSentFromOpen(sstate());'), 'a restore drops open files whose id is sent');
});

test('the words: the empty screen asks the agent, and Sent says what it is', () => {
  assert.ok(page.includes('Ask your agent to send a file to review it here.'));
  assert.ok(!page.includes('Ask Claude to send a file'));
  for (const w of ['Newest first. Tap a file to open it.', 'be changed here. Hold to select words and copy.', 'Nothing sent yet.',
    't kept here. These are the lines that were commented on.', "'Sent by ' + entryNames(e)"]) assert.ok(page.includes(w), w);
});
