// Tests for the file reviewer's select-and-copy (#1881). The page is the REAL
// app/index.html: the code between its /*SELECT*/ and /*SELECT_END*/ markers
// (the pure part: what a copy says, which block a selection is in, what a tap
// does, how the clipboard is tried) and between /*SWIPE*/ and /*SWIPE_END*/ is
// run in a vm sandbox over the small fake DOM below. Gestures and the real
// clipboard are for the device checklist in the PR, which node can't see.
import test from 'node:test';
export { test };
import assert from 'node:assert/strict';
export { assert };
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import vm from 'node:vm';

export const page = readFileSync(fileURLToPath(new URL('../app/index.html', import.meta.url)), 'utf8');

export function between(a, b) {
  const i = page.indexOf(a);
  const j = page.indexOf(b);
  assert.ok(i >= 0 && j > i, `the page has ${a} ... ${b}`);
  return page.slice(i + a.length, j);
}

// ---- a very small DOM -------------------------------------------------
function matches(n, sel) {
  sel = sel.trim();
  let m;
  if ((m = /^([a-z]*)\[([a-z-]+)\]$/i.exec(sel))) {
    return (!m[1] || n.tagName === m[1].toUpperCase()) && n.attrs[m[2]] !== undefined;
  }
  if (sel.startsWith('.')) return n.classList.contains(sel.slice(1));
  if (sel.startsWith('#')) return n.attrs.id === sel.slice(1);
  return n.tagName === sel.toUpperCase();
}
export function tx(s) {
  return { nodeType: 3, nodeValue: s, parentNode: null };
}
export function el(tag, attrs = {}, kids = []) {
  const classes = String(attrs.class || '').split(/\s+/).filter(Boolean);
  const n = {
    nodeType: 1,
    tagName: tag.toUpperCase(),
    attrs,
    classList: { contains: (c) => classes.includes(c) },
    childNodes: [],
    parentNode: null,
    getAttribute: (k) => (attrs[k] === undefined ? null : String(attrs[k])),
    closest(sel) {
      const alts = sel.split(',');
      for (let x = n; x && x.nodeType === 1; x = x.parentNode) if (alts.some((a) => matches(x, a))) return x;
      return null;
    },
    querySelector(sel) {
      const alts = sel.split(',');
      for (const k of n.childNodes) {
        if (k.nodeType !== 1) continue;
        if (alts.some((a) => matches(k, a))) return k;
        const d = k.querySelector(sel);
        if (d) return d;
      }
      return null;
    },
    contains(x) {
      for (let y = x; y; y = y.parentNode) if (y === n) return true;
      return false;
    },
  };
  for (const k of kids) {
    const kid = typeof k === 'string' ? tx(k) : k;
    kid.parentNode = n;
    n.childNodes.push(kid);
  }
  return n;
}
export function frag(kids = []) {
  const f = { nodeType: 11, childNodes: [], parentNode: null };
  for (const k of kids) f.childNodes.push(typeof k === 'string' ? tx(k) : k);
  return f;
}

/** A selection over `range`, as `window.getSelection()` gives it. */
export function selection(range, collapsed = false) {
  return { rangeCount: range ? 1 : 0, isCollapsed: collapsed, getRangeAt: () => range };
}
export function range(start, startOffset, end, endOffset, contents, ancestor) {
  const r = {
    startContainer: start, startOffset, endContainer: end, endOffset,
    commonAncestorContainer: ancestor || start,
    cloneContents: () => contents,
    cloneRange: () => r,
  };
  return r;
}

// ---- the page's pure code ---------------------------------------------
export function selectCode() {
  const sandbox = vm.createContext({ Promise, String, Number, Object, Array });
  vm.runInContext(between('/*SELECT*/', '/*SELECT_END*/') + '\nthis.api = { copyTextOf, anchorOf, selectionFrom, clickAction, quoteLine, copyToClipboard };', sandbox);
  return sandbox.api;
}

// ---- the page's slide swipe, over fakes --------------------------------
export function swipe({ selected }) {
  const listeners = {};
  const shown = [];
  const live = { rangeCount: 0, isCollapsed: true };
  const content = { addEventListener: (t, f) => { listeners[t] = f; } };
  const sandbox = vm.createContext({
    document: { getElementById: () => content },
    window: { getSelection: () => live },
    isSlideModeActive: () => true,
    currentDoc: () => ({ currentSlide: 1 }),
    showSlide: (i) => shown.push(i),
    Math,
  });
  vm.runInContext(between('/*SWIPE*/', '/*SWIPE_END*/'), sandbox);
  const touch = (x, y) => ({ clientX: x, clientY: y });
  return {
    shown,
    /** A finger from (x0, y0) to (x1, y1); `selected` says words were chosen
     *  before it starts (`before`) or by the time it ends (`after`). */
    drag(x0, y0, x1, y1) {
      const set = (on) => { live.rangeCount = on ? 1 : 0; live.isCollapsed = !on; };
      set(selected === 'before');
      listeners.touchstart({ target: { classList: { contains: () => false }, parentNode: null }, touches: [touch(x0, y0)] });
      set(selected === 'before' || selected === 'after');
      listeners.touchend({ changedTouches: [touch(x1, y1)] });
    },
  };
}

// ---- the page's Sent state, over plain objects (#2071) ------------------
export function sentCode() {
  const sandbox = vm.createContext({ Promise, String, Number, Object, Array, JSON, Date, Math, isFinite });
  const names = ['SENT_MAX_FILES', 'SENT_MAX_BYTES', 'sentKeyOf', 'baseTitleOf', 'matchesFile', 'isSentFile', 'plainDoc', 'sanitizeComments', 'senderName',
    'ensureEntry', 'sentBytes', 'trimSent', 'keepDocs', 'addSend', 'moveFileToSent', 'applyComments', 'applyDocument', 'dropSentFromOpen', 'restoreSent',
    'sentOrder', 'entryCount', 'entryNames', 'countText', 'whenText', 'entryWhen', 'commentsFor', 'keptComments'];
  vm.runInContext(between('/*SENT*/', '/*SENT_END*/') + '\nthis.api = { ' + names.join(', ') + ' };', sandbox);
  return sandbox.api;
}
/** A fresh state: open files, sent entries, and the sent ids. */
export function freshState() {
  return { documents: [], sent: [], sentFileIds: {}, sentTitles: {} };
}
export const clone = (x) => JSON.parse(JSON.stringify(x));
