// The file reviewer's select and copy (#1881): what a copy says, which block a
// selection is in, what a tap does, the order the clipboard is tried in, and
// that a slide swipe is not set off while words are chosen. The page and its
// fakes are in harness.mjs.
import { test, assert, page, between, el, tx, frag, selection, range, selectCode, swipe } from './harness.mjs';

const A = selectCode();
const gutter = (n) => el('div', { class: 'line-gutter' }, [String(n)]);
const sourceLine = (n, text) => el('div', { class: 'source-line', 'data-line': n }, [gutter(n), el('div', { class: 'line-content' }, [text])]);
const codeLine = (n, text) => el('div', { class: 'code-line', 'data-paragraph': n }, [text]);
const li = (n, text, bullet = '•') =>
  el('li', { 'data-paragraph': n }, [el('span', { class: 'bullet' }, [bullet]), el('div', { class: 'li-content' }, [text])]);
const tr = (n, ...cells) => el('tr', { 'data-paragraph': n }, cells.map((c) => el('td', {}, [c])));
const para = (n, ...kids) => el('div', { class: 'md-block', 'data-paragraph': n }, [el('p', {}, kids)]);

test("a source file's lines copy as the code: no gutter, no line number, blank lines kept", () => {
  const lines = el('div', { class: 'source-view' }, [
    sourceLine(1, 'fn main() {'),
    sourceLine(2, '    let a = 1;'),
    sourceLine(3, '\n'),
    sourceLine(4, '}'),
  ]);
  assert.equal(A.copyTextOf(lines), 'fn main() {\n    let a = 1;\n\n}');
  assert.equal(A.copyTextOf(sourceLine(2, '    let a = 1;')), '    let a = 1;', 'one picked line is that line');
});

test("a fenced block's lines copy line by line, a blank one blank", () => {
  const pre = el('pre', {}, [codeLine(5, 'a = 1'), codeLine(6, ' '), codeLine(7, 'b = 2')]);
  assert.equal(A.copyTextOf(pre), 'a = 1\n\nb = 2');
});

test('a table row copies as its cells separated by tabs, so it pastes into a spreadsheet', () => {
  const table = el('table', {}, [el('tbody', {}, [tr(0, 'Who', 'What'), tr(1, 'Ana', 'books the room')])]);
  assert.equal(A.copyTextOf(table), 'Who\tWhat\nAna\tbooks the room');
  assert.equal(A.copyTextOf(tr(1, 'Ana', 'books the room')), 'Ana\tbooks the room', 'one picked row');
});

test('a list copies without its bullets, numbers or ticks', () => {
  const list = el('ul', {}, [
    li(2, 'Ana books the room'),
    li(3, 'Ben sends the invite'),
    el('li', { class: 'task done', 'data-paragraph': 4 }, [el('span', { class: 'task-mark' }, ['✅']), ' Cy brings the cake']),
  ]);
  assert.equal(A.copyTextOf(list), 'Ana books the room\nBen sends the invite\nCy brings the cake');
  assert.equal(A.copyTextOf(el('ol', {}, [li(5, 'first', '1.'), li(6, 'second', '2.')])), 'first\nsecond');
});

test('paragraphs copy one to a line, inline markup runs on, and a comment bubble is not text', () => {
  const bubble = el('span', { class: 'comment-bubble' }, ['x']);
  const root = el('div', {}, [
    el('div', { class: 'md-block', 'data-paragraph': 0 }, [bubble, el('p', {}, ['We ship on ', el('strong', {}, ['Thursday']), ',\n   after the gate is green.'])]),
    para(1, 'Ana books ', el('a', { href: 'https://x.example' }, ['the room']), '.'),
  ]);
  assert.equal(A.copyTextOf(root), 'We ship on Thursday, after the gate is green.\nAna books the room.');
  // A partial selection is a fragment of clones.
  assert.equal(A.copyTextOf(frag(['Thursday, after the gate'])), 'Thursday, after the gate');
});

test('hostile text is only ever text: the copy carries it and the card shows it as text', () => {
  const evil = '<img src=x onerror=alert(1)> and <script>1</script>';
  assert.equal(A.copyTextOf(para(0, evil)), evil, 'it is copied as the words it is');
  assert.equal(A.quoteLine('<b>hi</b>'), 'on: “<b>hi</b>”');
  const code = between('/*SELECT*/', '/*SELECT_END*/');
  assert.ok(!/innerHTML|insertAdjacentHTML|document\.write/.test(code), 'the selection code writes no markup');
  assert.ok(page.includes("on.textContent = quoteLine("), "the card's line is set as text");
});

test("the card's line is the words, short and on one line", () => {
  assert.equal(A.quoteLine('Thursday,\n  after   the gate'), 'on: “Thursday, after the gate”');
  const long = A.quoteLine('word '.repeat(60));
  assert.ok(long.length <= 'on: “”'.length + 121, long.length);
  assert.ok(long.endsWith('…”'), long);
});

test('a selection is in the block it starts in: a paragraph, a list item, a table row, a source line', () => {
  const p = para(4, 'We ship on Thursday.');
  const item = li(7, 'Ana books the room');
  const row = tr(9, 'Ana', 'books');
  const line = sourceLine(12, 'let a = 1;');
  const inP = p.childNodes[0].childNodes[0];
  assert.equal(A.anchorOf(inP, 3, false).n, 4);
  assert.equal(A.anchorOf(item.childNodes[1].childNodes[0], 2, false).n, 7);
  assert.equal(A.anchorOf(row.childNodes[1].childNodes[0], 1, false).n, 9);
  const a = A.anchorOf(line.childNodes[1].childNodes[0], 4, false);
  assert.equal(a.n, 12);
  assert.equal(a.el, line, 'and which element it is');
  // A point that is an element and an offset, as a triple-click leaves.
  const root = el('div', {}, [p, item]);
  assert.equal(A.anchorOf(root, 0, false).n, 4, 'the start: the child at the offset');
  assert.equal(A.anchorOf(root, 2, true).n, 7, 'the end: the child before the offset');
  assert.equal(A.anchorOf(el('div', {}, ['nothing commentable']), 0, false), null);
});

test('a selection from one block into another is anchored at its start, and says where it ends', () => {
  const content = el('div', {}, []);
  const a = para(3, 'one two three');
  const b = para(5, 'four five six');
  for (const k of [a, b]) { k.parentNode = content; content.childNodes.push(k); }
  const r = range(a.childNodes[0].childNodes[0], 4, b.childNodes[0].childNodes[0], 4, frag([el('p', {}, ['two three']), el('p', {}, ['four'])]), content);
  const s = A.selectionFrom(selection(r), content);
  assert.equal(s.mode, 'select');
  assert.equal(s.anchor, 3);
  assert.equal(s.endAnchor, 5);
  assert.equal(s.text, 'two three\nfour');
  assert.equal(s.range, r, 'the range is kept');
});

test('no selection, a collapsed one, one outside the file or one of only a gutter or a bullet is no state', () => {
  const content = el('div', {}, []);
  const a = para(3, 'one two three');
  a.parentNode = content;
  content.childNodes.push(a);
  const inside = a.childNodes[0].childNodes[0];
  const r = (contents, at = inside) => range(at, 0, at, 3, contents, content);
  assert.equal(A.selectionFrom(selection(null), content), null);
  assert.equal(A.selectionFrom(selection(r(frag(['one'])), true), content), null, 'collapsed');
  const outside = el('div', {}, ['elsewhere']);
  assert.equal(A.selectionFrom(selection(range(outside.childNodes[0], 0, outside.childNodes[0], 3, frag(['els']), outside)), content), null, 'not in the file');
  assert.equal(A.selectionFrom(selection(r(frag([el('span', { class: 'bullet' }, ['•'])]))), content), null, 'only a bullet');
  assert.equal(A.selectionFrom(selection(r(frag([el('div', { class: 'line-gutter' }, ['12'])]))), content), null, 'only a gutter');
  assert.equal(A.selectionFrom(selection(r(frag(['one']))), content).mode, 'select', 'a real one does make a state');
});

test('a tap: picks a block, a second tap or a tap with words chosen only clears, a drag that ended in words is left alone', () => {
  assert.equal(A.clickAction({ mode: 'none' }, true, 4), 'pick');
  assert.equal(A.clickAction({ mode: 'pick', anchor: 4 }, true, 5), 'pick', 'another block: the pick moves');
  assert.equal(A.clickAction({ mode: 'pick', anchor: 4 }, true, 4), 'clear', 'the same block again');
  assert.equal(A.clickAction({ mode: 'select', anchor: 4 }, true, 4), 'clear', 'words were chosen: the tap only clears');
  assert.equal(A.clickAction({ mode: 'select', anchor: 4 }, true, 9), 'clear', 'even on another block');
  assert.equal(A.clickAction({ mode: 'none' }, false, 4), 'ignore', 'a mouse drag ends in a click, with words live');
  assert.equal(A.clickAction({ mode: 'pick', anchor: 4 }, false, 5), 'ignore');
});

function clipboardCase({ write, exec }) {
  const calls = [];
  const nav = write === 'absent' ? {} : {
    clipboard: {
      writeText: (t) => {
        calls.push('writeText');
        if (write === 'throws') throw new Error('nope');
        return write === 'resolves' ? Promise.resolve() : Promise.reject(new Error('denied'));
      },
    },
  };
  const ta = { setAttribute() {}, focus() {}, select() {}, setSelectionRange() {}, remove() { calls.push('removed'); }, style: {} };
  const doc = {
    createElement: () => ta,
    body: { appendChild() { calls.push('textarea'); } },
    execCommand: (c) => { calls.push('execCommand'); return exec; },
  };
  return { calls, run: () => A.copyToClipboard('hello', nav, doc) };
}

test('copy tries writeText first and never the older way when it worked', async () => {
  const c = clipboardCase({ write: 'resolves', exec: true });
  assert.equal(await c.run(), 'writeText');
  assert.deepEqual(c.calls, ['writeText'], 'the iPad says true to execCommand and copies nothing: never first');
});

test('copy falls back to execCommand when writeText is refused, throws or is missing', async () => {
  for (const write of ['rejects', 'throws', 'absent']) {
    const c = clipboardCase({ write, exec: true });
    assert.equal(await c.run(), 'execCommand', write);
    assert.ok(c.calls.indexOf('execCommand') > (write === 'absent' ? -1 : c.calls.indexOf('writeText')), write + ': in that order');
    assert.ok(c.calls.includes('removed'), write + ': the helper box is taken away');
  }
});

test('copy says so when neither way worked', async () => {
  const c = clipboardCase({ write: 'rejects', exec: false });
  assert.equal(await c.run(), null);
});

test('a slide swipe is not set off while words are chosen, and is otherwise', () => {
  for (const selected of ['before', 'after']) {
    const s = swipe({ selected });
    s.drag(300, 100, 100, 110);
    assert.deepEqual(s.shown, [], `words chosen ${selected} the swipe: no slide change`);
  }
  const free = swipe({ selected: 'no' });
  free.drag(300, 100, 100, 110);
  assert.deepEqual(free.shown, [2], 'a swipe left with nothing chosen goes on to the next slide');
  free.drag(100, 100, 300, 105);
  assert.deepEqual(free.shown, [2, 0], 'and right goes back');
});

test('the page no longer claims the press: no long-press, no contextmenu, no user-select: none on a block', () => {
  assert.ok(!/attachLongPress|LONG_PRESS|navigator\.vibrate/.test(page), 'the long-press code is gone');
  assert.ok(!/addEventListener\(\s*'contextmenu'/.test(page), 'a right-click is the browser’s own menu');
  const rules = [...page.matchAll(/([^{}]+)\{([^{}]*)\}/g)].filter((m) => /user-select:\s*none|touch-action|touch-callout/.test(m[2]));
  for (const [, sel] of rules) {
    assert.ok(!/data-paragraph|\.md-block\b|\.code-line|\.source-line\b(?!\s+\.line-gutter)|\.content li|\.content tr/.test(sel.replace(/\.content \.(line-gutter|bullet|task-mark)/g, '')),
      'a rule that stops selection must not reach text: ' + sel.trim());
  }
  const down = page.match(/addEventListener\(\s*'pointerdown'|\['pointerdown'/g) || [];
  assert.equal(down.length, 1, 'pointerdown is used once, to keep focus on the row’s buttons');
});

test('the words: the hint, the row and the menu item', () => {
  assert.ok(page.includes('Tap a paragraph, or hold to select words.'));
  for (const w of ['>Comment<', '>Copy<', 'aria-label="Clear"', 'Copy whole file']) assert.ok(page.includes(w), w);
  assert.ok(page.includes('Selected: press Copy in the menu.'));
});
