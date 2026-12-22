// Tests for the tasks card (#531). `cargo test -p vilago-board` runs them
// against the page put together from its parts (#1598); to run them alone:
//   cargo run -q -p vilago-board --example page > /tmp/board.html
//   BOARD_PAGE=/tmp/board.html node --test crates/vilago-board/test/*.test.mjs
//
// The card under test is the REAL page: its script blocks run in a
// vm sandbox with a fake DOM and a fake webxdc, as the Agent Config card's do.
// Preact draws every screen into the small DOM below (#1869), and the page
// finds its buttons with querySelectorAll; it writes no markup (#1869 step
// 8), so a box that's given some throws.
import test from 'node:test';
export { test };
import assert from 'node:assert/strict';
export { assert };
import { readFileSync } from 'node:fs';
export { readFileSync };
import { fileURLToPath } from 'node:url';
export { fileURLToPath };
import path from 'node:path';
export { path };
import vm from 'node:vm';
export { vm };
import { createHash, webcrypto } from 'node:crypto';
export { createHash, webcrypto };
import naclVendor from '../vendor/tweetnacl.min.js';
export { naclVendor };

export const here = path.dirname(fileURLToPath(import.meta.url));
// The page is `BOARD_PAGE`: app/index.html with its parts put in, as
// `vilago_board::index_html` does (#1598); app/index.html alone has only
// markers where its scripts go. Or the page as a card ships it, its comment
// lines left out: `the_shipped_page_passes_the_cards_own_tests` runs these
// against that.
// **As a seat card is built** (#1232): `SEAT` on, as `vilago_board::card`
// writes it for a person's own one-to-one. `GROUP_HTML` is the page as any
// other card is built.
assert.ok(process.env.BOARD_PAGE, 'set BOARD_PAGE to the page: `cargo run -q -p vilago-board --example page` prints it');
export const GROUP_HTML = readFileSync(process.env.BOARD_PAGE, 'utf8');
assert.equal(GROUP_HTML.split('/*SEAT*/false/*SEAT_END*/').length, 2, 'the page carries SEAT once');
export const html = GROUP_HTML.replace('/*SEAT*/false/*SEAT_END*/', '/*SEAT*/true/*SEAT_END*/');
// The card every room had before v0.05: app/index.html as ba32481 left it,
// unchanged from then until v0.05. A card's bytes in a room are never
// updated, so a notice to it has to work on exactly these.
export const BEFORE = readFileSync(path.join(here, 'before-v0.05.html'), 'utf8');
export const SCRIPT_RE = /<script([^>]*)>([\s\S]*?)<\/script>/g;
// Every ```json example=<name> block in the board's wire format.
export const BEX = Object.fromEntries(
  [...readFileSync(path.join(here, '../../../docs/board-wire-format.md'), 'utf8')
    .matchAll(/```json example=(\S+)\n([\s\S]*?)```/g)].map(([, name, body]) => [name, JSON.parse(body)]),
);
// Every ```json example=<name> block in the Agent Config wire format, which
// the Agents tab speaks on a seat card (#802), as the Agent Config card's
// own tests read it.
export const EX = Object.fromEntries(
  [...readFileSync(path.join(here, '../../../docs/agent-config-wire-format.md'), 'utf8')
    .matchAll(/```json example=(\S+)\n([\s\S]*?)```/g)].map(([, name, body]) => [name, JSON.parse(body)]),
);
export const clone = (x) => JSON.parse(JSON.stringify(x));
// The handoff wire format's golden examples (#805, #806).
export const HEX = Object.fromEntries(
  [...readFileSync(path.join(here, '../../../docs/handoff-wire-format.md'), 'utf8')
    .matchAll(/```json example=(\S+)\n([\s\S]*?)```/g)].map(([, name, body]) => [name, JSON.parse(body)]),
);

// The approval wire format's golden examples (#840).
export const AEX = Object.fromEntries(
  [...readFileSync(path.join(here, '../../../docs/approval-wire-format.md'), 'utf8')
    .matchAll(/```json example=(\S+)\n([\s\S]*?)```/g)].map(([, name, body]) => [name, JSON.parse(body)]),
);

// The wire example is checked against replaced() in Rust.
export const REPLACED = BEX['facts-replaced'];

// Markup's text as it reads, its entities undone.
export const unescape = (t) => t.replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"')
  .replace(/&#39;/g, "'").replace(/&amp;/g, '&');
// **What has the focus** (#1070 polish, a11y): the node the page last
// called focus() on, or `{ rowId }` for a row it found by its id.
export let FOCUSED = null;
export function matches(node, selector) {
  if (selector.startsWith('.')) return node.className.split(/\s+/).includes(selector.slice(1));
  const attr = selector.match(/^\[([\w-]+)\]$/);
  if (attr) return attr[1] in node.attrs;
  throw new Error(`the fake DOM does not know the selector ${selector}`);
}

// **A small DOM, for the screens Preact draws** (#1869 PR 1, PLAN.md §6):
// what Preact 10 calls -- create, insert and remove, the child and sibling
// links, attributes, `style` and listeners -- and no more. An element
// serializes back to markup (`innerHTML`), as the string screens wrote it:
// its attributes in the order they were set, a boolean one bare, text and
// values escaped, and no end tag on a void one. It answers `matches` and
// `press`.
const VOID = new Set(['area', 'br', 'col', 'embed', 'hr', 'img', 'input', 'link', 'meta', 'source', 'track', 'wbr']);
const escHtml = (t) => String(t).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
  .replace(/"/g, '&quot;').replace(/'/g, '&#39;');
export class FakeNode {
  constructor(nodeType) {
    this.nodeType = nodeType;
    this.parentNode = null;
    this.childNodes = [];
  }
  get firstChild() { return this.childNodes[0] || null; }
  get lastChild() { return this.childNodes[this.childNodes.length - 1] || null; }
  get nextSibling() {
    const p = this.parentNode;
    return p ? p.childNodes[p.childNodes.indexOf(this) + 1] || null : null;
  }
  get previousSibling() {
    const p = this.parentNode;
    return p ? p.childNodes[p.childNodes.indexOf(this) - 1] || null : null;
  }
  insertBefore(node, ref) {
    if (node.parentNode) node.parentNode.removeChild(node);
    const at = ref ? this.childNodes.indexOf(ref) : -1;
    if (ref && at < 0) throw new Error('insertBefore: the reference is not a child');
    if (at < 0) this.childNodes.push(node);
    else this.childNodes.splice(at, 0, node);
    node.parentNode = this;
    if (this.drawn) this.drawn();
    return node;
  }
  appendChild(node) { return this.insertBefore(node, null); }
  removeChild(node) {
    const at = this.childNodes.indexOf(node);
    if (at < 0) throw new Error('removeChild: not a child');
    this.childNodes.splice(at, 1);
    node.parentNode = null;
    return node;
  }
  remove() { if (this.parentNode) this.parentNode.removeChild(this); }
  get textContent() { return this.childNodes.map((c) => c.textContent).join(''); }
}
export class FakeText extends FakeNode {
  constructor(data) {
    super(3);
    this.data = String(data);
  }
  get textContent() { return this.data; }
  get markup() { return escHtml(this.data); }
}
export class FakeEl extends FakeNode {
  constructor(tag, ns) {
    super(1);
    this.localName = tag;
    this.namespaceURI = ns || 'http://www.w3.org/1999/xhtml';
    this.attrMap = new Map();
    this.listeners = {};
    this.onclick = null;
    // **A string style is its attribute**, as a browser reflects it, where
    // Preact sets it (`cssText`), so the markup shows it (#1869 PR 5a).
    const el = this;
    this.style = {
      get cssText() { return el.getAttribute('style') || ''; },
      set cssText(v) { if (v) el.attrMap.set('style', String(v)); else el.attrMap.delete('style'); },
      setProperty() {},
    };
    // **A form control's state is a property** (j2's review of #1885), as
    // in a browser, so Preact sets it as one: `checked` and `value` aren't
    // attributes, and don't show in the markup. `disabled` reflects to its
    // attribute, as a browser's does.
    this.checked = false;
    this.valueNow = '';
    // Where the caret is, as a text field has it.
    this.selectionStart = 0;
    this.selectionEnd = 0;
    // How often its value was written (j2's review of #1893).
    this.valueWrites = 0;
  }
  // The caret put back, as a browser's field puts it (#1869 PR 7d).
  setSelectionRange(start, end) {
    this.selectionStart = start;
    this.selectionEnd = end;
  }
  // **Writing a field's value puts its caret at the end**, as a browser
  // does, and is counted: so a test that keeps a caret where it put it, or
  // counts no write, proves nothing wrote the value under it.
  get value() { return this.valueNow; }
  set value(v) {
    this.valueNow = String(v ?? '');
    this.selectionStart = this.selectionEnd = this.valueNow.length;
    this.valueWrites += 1;
    // **An option's value is its attribute**, as a browser reflects it
    // (#1869 PR 5b): a field's isn't.
    if (this.localName === 'option') this.attrMap.set('value', this.valueNow);
  }
  get disabled() { return this.attrMap.has('disabled'); }
  set disabled(v) {
    if (v) this.attrMap.set('disabled', true);
    else this.attrMap.delete('disabled');
  }
  // **`spellcheck` is a boolean, as a browser's is** (#1953): Preact sets it
  // as the property, so a string -- even "false" -- turns it on. It reflects
  // to its attribute as "true" or "false"; unset, it's on.
  get spellcheck() { return this.attrMap.get('spellcheck') !== 'false'; }
  set spellcheck(v) { this.attrMap.set('spellcheck', v ? 'true' : 'false'); }
  // A `<details>`'s `open` reflects to its attribute too (#1869 PR 2).
  get open() { return this.attrMap.has('open'); }
  set open(v) {
    if (v) this.attrMap.set('open', true);
    else this.attrMap.delete('open');
  }
  get tag() { return this.localName; }
  get nodeName() { return this.localName.toUpperCase(); }
  setAttribute(k, v) { this.attrMap.set(k, v === true ? true : String(v)); }
  removeAttribute(k) { this.attrMap.delete(k); }
  getAttribute(k) { return this.attrMap.has(k) ? String(this.attrMap.get(k) === true ? '' : this.attrMap.get(k)) : null; }
  hasAttribute(k) { return this.attrMap.has(k); }
  get attributes() { return [...this.attrMap.keys()].map((name) => ({ name, value: this.getAttribute(name) })); }
  // Its attributes as an object, for `matches` and the tests.
  get attrs() { return Object.fromEntries(this.attributes.map((a) => [a.name, a.value])); }
  get className() { return this.getAttribute('class') || ''; }
  get dataset() {
    const d = {};
    for (const { name, value } of this.attributes) {
      if (name.startsWith('data-')) d[name.slice(5).replace(/-([a-z])/g, (_, c) => c.toUpperCase())] = value;
    }
    return d;
  }
  addEventListener(type, f) { (this.listeners[type] ||= []).push(f); }
  removeEventListener(type, f) { this.listeners[type] = (this.listeners[type] || []).filter((g) => g !== f); }
  // A tap as a browser sends one, to what Preact listens with.
  dispatch(type) {
    const e = { type, target: this, currentTarget: this, preventDefault() {}, stopPropagation() {} };
    for (const f of this.listeners[type] || []) f.call(this, e);
  }
  focus() { FOCUSED = this; }
  querySelectorAll(selector) {
    const out = [];
    const walk = (n) => {
      for (const c of n.childNodes) {
        if (c.nodeType !== 1) continue;
        if (matches(c, selector)) out.push(c);
        walk(c);
      }
    };
    walk(this);
    return out;
  }
  get innerHTML() { return this.childNodes.map((c) => c.markup).join(''); }
  get markup() {
    const a = [...this.attrMap].map(([k, v]) => (v === true ? ' ' + k : ' ' + k + '="' + escHtml(v) + '"')).join('');
    return '<' + this.localName + a + '>' + (VOID.has(this.localName) ? '' : this.innerHTML + '</' + this.localName + '>');
  }
}
export const fakeDocument = {
  createElement: (tag) => new FakeEl(tag),
  createElementNS: (ns, tag) => new FakeEl(tag, ns),
  createTextNode: (data) => new FakeText(data),
};

// **A box of the page** (`list`, `sub`…), as Preact draws it, with the
// small DOM above, or as plain text (`textContent`), which is what its
// `textContent` reads until Preact draws again. Markup written into it
// throws: the page writes none (#1869 step 8). `writes` counts the tries.
// **An old card's page** (`BEFORE`) still writes markup: given `old`, the
// box keeps it to be read back, and finds nothing in it.
export function fakeElement(id, old = false) {
  let dom = false;
  let plain = '';
  let markup = '';
  const box = new FakeEl('div');
  const clear = () => { for (const c of [...box.childNodes]) box.removeChild(c); };
  box.id = id;
  box.value = '';
  box.writes = 0;
  box.drawn = () => { dom = true; };
  Object.defineProperties(box, {
    innerHTML: {
      get: () => (dom ? FakeEl.prototype.__lookupGetter__('innerHTML').call(box) : markup),
      set: (v) => {
        box.writes += 1;
        if (!old) throw new Error('the page wrote markup into #' + id + ': ' + String(v).slice(0, 80));
        markup = String(v);
      },
    },
    textContent: {
      get: () => (dom ? FakeNode.prototype.__lookupGetter__('textContent').call(box) : plain),
      set: (v) => {
        plain = String(v);
        markup = '';
        clear();
        dom = false;
      },
    },
    focus: { value: () => {} },
  });
  return box;
}

// **An update as the harness signs it** (#1065): `n`, and the identity
// key's signature (GOLDEN, the handoff wire format's, unless `by`) over the
// card's id, `n` and the payload's canonical form -- written here apart from
// the page's own `canonSigned`. The harness's own samples
// (`fixtures/signed-updates.json`) hold the page to the harness.
export function canonOf(v, skip) {
  if (typeof v === 'number') {
    if (!Number.isSafeInteger(v)) throw new Error('signUpdate: ' + v + ' has no canonical form');
    return String(v);
  }
  if (v === null || typeof v !== 'object') return JSON.stringify(v);
  if (Array.isArray(v)) return '[' + v.map((x) => canonOf(x)).join(',') + ']';
  return '{' + Object.keys(v).filter((k) => k !== skip).sort().map((k) => JSON.stringify(k) + ':' + canonOf(v[k])).join(',') + '}';
}
export function signUpdate(payload, n, cardId = '', by = GOLDEN) {
  const p = clone(payload);
  delete p.sig;
  const msg = new TextEncoder().encode('vilago board update 1\n' + cardId + '\n' + n + '\n' + canonOf(p));
  return { ...p, sig: { n, s: Buffer.from(naclVendor.sign.detached(msg, by.secretKey)).toString('base64') } };
}
// Handed to the page as it is: not signed by the test's harness.
export const asIs = (p) => ({ __asIs: p });

// The real page (`page`, this card unless told otherwise), with `replay`
// handed to its listener as dc-core would, and what it sends echoed back to it
// with the next serial.
// `storage` is a localStorage the page may keep a flow in, shared by every
// load given the same one, as a reopened app finds its own; none by default.
// `crypto` gives the page what a browser gives the Setup flows (#805):
// webcrypto, btoa and atob, and a TextEncoder of the page's own realm, as the
// key card's tests do (tweetnacl's instanceof checks refuse another realm's
// Uint8Array). `opened` collects what the page asks window.open to open.
//
// **A page built with a key** (#1065) is handed every update signed, as the
// harness signs it, unless it is `asIs(...)`: its `n` its place, so a replay
// is signed alike each time it loads. It checks them with tweetnacl, at once,
// as each arrives and before the page is read; `subtle` gives it WebCrypto
// instead, which checks later, and a test awaits `settle()`. `instrument` runs
// in the page before the replay is checked.
//
// **As Parla 0.13 runs a card** (#2221), given `parla`: `setUpdateListener`
// resolves at once, before anything is handed over, and the whole replay
// comes on the next tick in one synchronous batch, each update with its
// `max_serial`, as Parla's `__webxdc_deliver` does. Its timers and frames
// are real ones, and nothing pumps the queue for the page: it checks in its
// own time, and a test waits for it. Give it `crypto: true` without
// `subtle`, to simulate Parla without WebCrypto. `parlaDelay` is how
// long the pull takes, in ms. The page's timers don't keep a test running.
//
// **Parla's one frame** (#2221 part F3): it hands the whole history to its
// web view JSON-escaped inside one `eval` string, and a frame over
// `Wire.MAX_FRAME`, 24 MiB, stops the pipe and closes the app ("Webxdc IPC
// queue limit exceeded"). Given `parla`, a history whose frame is over it is
// handed nothing, and `parlaClosed()` says so.
//
// `subtle: 'no-ed25519'` is a browser's WebCrypto that has no Ed25519: the
// key's import fails. Pass an object to supply a test implementation of
// crypto.subtle, including the startup checks.
export const PARLA_MAX_FRAME = 25165824;
// The frame Parla would send for `batch`: its JSON, escaped as a string.
export const parlaFrame = (batch) => Buffer.byteLength(JSON.stringify(JSON.stringify(batch)), 'utf8');
export function loadCard(replay = [], { selfAddr = 'somebody-s-hash', echo = true, page = html, hash = '', resolves = false, storage = null, storageImpl = null, crypto = false, deviceZone = null, now = null, subtle = false, userAgent, instrument = '', old = false, parla = false, parlaDelay = 0 } = {}) {
  const keyed = /\/\*IDENTITY\*\/"[^"]+"/.test(page);
  const cardId = (page.match(/\/\*CARD\*\/"([0-9a-f]*)"/) || [])[1] || '';
  let signN = 1000;
  const harness = (u) => {
    signN += 1;
    if (u && u.__asIs) return u.__asIs;
    return keyed && u && typeof u === 'object' ? signUpdate(u, signN, cardId) : u;
  };
  replay = replay.map(harness);
  const els = new Map();
  const el = (id) => {
    if (!els.has(id)) els.set(id, fakeElement(id, old));
    return els.get(id);
  };
  const sent = [];
  FOCUSED = null;
  const listeners = {};
  let listener = null;
  let serial = 0;
  let listenedFrom = null;
  let parlaClosed = false;
  const webxdc = {
    selfAddr,
    sendUpdate(update) {
      assert.ok(update && 'payload' in update, `dc-core would refuse ${JSON.stringify(update)}`);
      sent.push(update);
      if (echo && listener) listener({ payload: update.payload, serial: ++serial });
    },
    setUpdateListener(cb, start = 0) {
      listener = cb;
      listenedFrom = start;
      if (parla) {
        // Parla's bridge: the promise first, then the pull's answer, all of
        // it, in one `forEach` (#2221).
        const batch = replay.map((u) => ({ payload: clone(u), serial: ++serial })).filter((u) => u.serial > start);
        for (const u of batch) u.max_serial = serial;
        if (parlaFrame(batch) > PARLA_MAX_FRAME) {
          parlaClosed = true;
          return Promise.resolve();
        }
        setTimeout(() => { for (const u of batch) cb(u); }, parlaDelay);
        return Promise.resolve();
      }
      // dc-core delivers the updates after `start` (webxdc spec); the replay
      // is numbered 1..n, alike on every load of the same replay (#1042).
      for (const u of replay) {
        const s = ++serial;
        if (s > start) cb({ payload: clone(u), serial: s });
      }
      // dc-core's resolves once the replay is done; `resolves` says whether
      // this fake's does, for the page's ask after a replay (#802).
      return resolves ? Promise.resolve() : undefined;
    },
  };
  // **Frames are queued, as a browser queues them**, and run before a test
  // reads the page: an update's paint lands after everything else that
  // arrived in the same task, which is the order that drew rows over a
  // replaced card. The page's timer floor never fires; the frame paints.
  const frames = [];
  const timers = [];
  const flush = () => {
    while (frames.length) frames.shift()();
  };
  // A real timer, under Parla, that keeps no test running once it is done.
  const real = (f, ms) => {
    const t = setTimeout(f, ms);
    if (t && typeof t.unref === 'function') t.unref();
    return 0;
  };
  const sandbox = {
    console,
    TextEncoder,
    // A row's element exists only once the list has drawn it, as in a
    // browser: a deep link to a row a filter hides finds nothing (#799).
    document: {
      // The page's own title, as a browser's document has it: the card's
      // name, which it compares the facts' `app` with (#1741).
      title: (/<title>([^<]*)<\/title>/.exec(page) || [])[1] || '',
      // What Preact makes the screens it draws with (#1869 PR 1).
      ...fakeDocument,
      get activeElement() { return FOCUSED; },
      set activeElement(v) { FOCUSED = v; },
      getElementById: (id) => (id.startsWith('row-')
        ? (el('list').innerHTML.includes('id="' + id + '"') ? { scrollIntoView() {}, classList: { add() {} }, focus() { FOCUSED = { rowId: id, owner: 'list', dataset: { sheet: id.slice(4) } }; } } : null)
        : el(id)),
    },
    location: { hash },
    // As a browser's, under Parla (#2221): a frame about 60 times a second.
    requestAnimationFrame: (f) => (parla ? real(f, 16) : frames.push(f)),
    // Kept, never run: a test runs the ones it means to (#1095). Under Parla
    // kept and run, as a browser runs them.
    setTimeout: (f, ms) => {
      timers.push({ f, ms });
      if (parla) real(f, ms);
      return 0;
    },
    // Kept, so a test can fire `hashchange` as a browser does when a
    // link or the page sets the hash (#802).
    addEventListener: (type, f) => (listeners[type] ||= []).push(f),
  };
  // A storage of the test's own making: one that throws, say (#1042).
  if (storageImpl) sandbox.localStorage = storageImpl;
  if (storage) {
    sandbox.localStorage = {
      getItem: (k) => (storage.has(k) ? storage.get(k) : null),
      setItem: (k, v) => storage.set(k, String(v)),
      removeItem: (k) => storage.delete(k),
    };
  }
  if (userAgent !== undefined) sandbox.navigator = { userAgent };
  sandbox.window = sandbox;
  sandbox.self = sandbox;
  const opened = [];
  sandbox.open = (u) => opened.push(u);
  if (crypto) {
    const getRandomValues = (a) => webcrypto.getRandomValues(a);
    sandbox.crypto = subtle === 'no-ed25519'
      ? { getRandomValues, subtle: { importKey: () => Promise.reject(new Error('Unrecognized name')), verify: () => Promise.reject(new Error('Unrecognized name')) } }
      : typeof subtle === 'object' && subtle ? { getRandomValues, subtle }
      : subtle ? webcrypto : { getRandomValues };
    sandbox.btoa = (x) => Buffer.from(x, 'latin1').toString('base64');
    sandbox.atob = (x) => Buffer.from(x, 'base64').toString('latin1');
  }
  // The device's own zone, as `Intl` reports it (#863); a format in a named
  // zone is the real one (#1022 PR 4).
  if (deviceZone) {
    const Real = Intl.DateTimeFormat;
    sandbox.Intl = {
      DateTimeFormat: function (locale, opts) {
        return opts && opts.timeZone ? new Real(locale, opts) : { resolvedOptions: () => ({ timeZone: deviceZone }) };
      },
    };
  }
  // **The clock**, fixed when `now` is given (#1022 PR 4): `Date.now()` and
  // `new Date()` say it. A function is a clock the test moves (#1095).
  if (now !== null) {
    const at = () => (typeof now === 'function' ? now() : now);
    sandbox.Date = class extends Date {
      constructor(...a) {
        if (a.length) super(...a);
        else super(at());
      }
      static now() {
        return at();
      }
    };
  }
  const ctx = vm.createContext(sandbox);
  if (crypto) vm.runInContext(REALM_SHIMS, ctx, { filename: 'shims.js' });
  for (const [, attrs, body] of page.matchAll(SCRIPT_RE)) {
    const src = attrs.match(/\ssrc="([^"]*)"/);
    if (src) {
      if (src[1] !== 'webxdc.js') throw new Error(`the page loads ${src[1]}, which the card does not ship`);
      sandbox.webxdc = webxdc;
    } else vm.runInContext(body, ctx, { filename: 'app.js' });
  }
  // **One slice, the whole queue** (#2221's review), but under Parla: a
  // slice's end yields to a timer, and these timers never run.
  if (keyed && !parla) vm.runInContext('if (typeof SLICE_MS !== "undefined") SLICE_MS = Infinity;', ctx);
  if (instrument) vm.runInContext(instrument, ctx);
  // **Checked at once**, every update queued (#2221: `Infinity`, the whole
  // queue in one go, where the page checks in slices). Not under Parla, whose
  // page checks in its own time.
  const pumpNow = () => {
    if (keyed && !subtle && !parla) vm.runInContext('pump(Infinity)', ctx);
  };
  pumpNow();
  const arrive = (payload, max_serial) => {
    listener({ payload: clone(harness(payload)), serial: ++serial, max_serial });
    pumpNow();
  };
  const text = () => {
    pumpNow();
    flush();
    return ['warnbox', 'tabs', 'pills', 'list', 'foot'].map((id) => el(id).innerHTML).join('\n');
  };
  const fire = (type, e) => (listeners[type] || []).forEach((f) => f(e));
  // **Run a line in the page's realm** (#1074): its top-level state, such as
  // the folds opened.
  const ev = (src) => vm.runInContext(src, ctx);
  const focused = () => FOCUSED;
  const settle = () => vm.runInContext('drained()', ctx);
  // A pull delivered after the listener's promise, with replies in its window.
  const batch = (updates) => {
    const end = serial + updates.length;
    for (const u of updates) arrive(u, end);
  };
  return { sent, arrive: (p) => arrive(p), batch, text, el, location: sandbox.location, fire, opened, sandbox, ev, focused, listenedFrom: () => listenedFrom, timers, settle,
    parlaClosed: () => parlaClosed };
}

// UTF-8 shims defined INSIDE the vm realm (from the key card's tests).
export const REALM_SHIMS =
  'self.TextEncoder = class { encode(s = "") { const b = unescape(encodeURIComponent(s));' +
  ' const a = new Uint8Array(b.length); for (let i = 0; i < b.length; i++) a[i] = b.charCodeAt(i); return a; } };' +
  'self.TextDecoder = class { decode(bytes) { let s = ""; for (const b of bytes) s += String.fromCharCode(b);' +
  ' return decodeURIComponent(escape(s)); } };';

export const payloads = (sent) => JSON.parse(JSON.stringify(sent.map((u) => u.payload)));

export function row(id, over = {}) {
  return {
    id,
    verb: 'do',
    pointer: 'docs/plan.md',
    state: 'open',
    from: 'j1',
    to: 'yuki',
    fromName: 'j1',
    toName: 'Yuki',
    // legal_for(Open), vilago-board/src/lib.rs.
    legal: ['claim', 'close', 'decide', 'decline', 'fail', 'reassign', 'cancel'],
    notes: [{ by: 'j1', act: 'asked', at: 1790000000, text: 'Draft the plan for the launch.' }],
    updatedAt: 1790000000,
    ...over,
  };
}

export const facts = (rows, extra = {}) => ({ type: 'facts', v: 7, rows, ...extra });







// The buttons drawn on row `id`, by the act each one sends.
export const buttons = (run, id) =>
  run.el('list').querySelectorAll('[data-act]').filter((b) => b.dataset.id === id).map((b) => b.dataset.act);
// **The Work tab's sections** (#932): the section heading a row sits under.
export const sectionOf = (run, id) => {
  const t = run.text();
  const at = t.indexOf('id="row-' + id + '"');
  if (at < 0) return null;
  let found = null;
  for (const name of ['Done', 'Decisions', 'Next 7 days', 'Later', 'Someday', 'Deleted']) {
    const h = t.lastIndexOf('>' + name + ' <span class="c">', at);
    if (h >= 0 && (found === null || h > found[1])) found = [name, h];
  }
  return found && found[0];
};
// **Whether the place `at` in the list is inside a fold** (`<details>`),
// open or not.
export const foldedAt = (html, at) => {
  const before = html.slice(0, at);
  return (before.match(/<details/g) || []).length > (before.match(/<\/details>/g) || []).length;
};
// Whether a row is inside a fold.
export const inFold = (run, id) => {
  const html = run.el('list').innerHTML;
  const at = html.indexOf('id="row-' + id + '"');
  assert.ok(at >= 0, id + ' is not shown');
  return foldedAt(html, at);
};
// A chats switch, which no card has since v0.15 (Yuki, 2026-10-13).
export const scopes = (run) => run.el('pills').querySelectorAll('[data-scope]').map((b) => b.dataset.scope);
// **Mine or Agents, and Open or All** (#1022 PR 3), on a seat card.
export const modeTo = (run, key) => {
  run.text();
  run.el('pills').querySelectorAll('[data-mode]').find((b) => b.dataset.mode === key).onclick();
  return run.text();
};
// **The Work heading** (#1074): a seat card's is on its title line.
export const workHeading = (run) => run.el('sub').textContent || (run.el('pills').innerHTML.match(/<h1 class="pt">(\w+)/) || [])[1];
export const headAt = (t, name) => t.indexOf('>' + name + ' <span class="c">');
export const agentRow = (id, over = {}) =>
  row(id, { kind: 'agent', to: 'j1', toName: 'j1', from: 'j1', fromName: 'j1', ...over });
// Open row `id`'s sheet, as a tap on the row does.
// **A row opened** (#1076, boards 3a-5e): its page, drawn instead of the list.
export const openPage = (run, id) => {
  run.text();
  backFromPage(run);
  run.el('list').querySelectorAll('[data-sheet]').find((b) => b.dataset.sheet === id).onclick();
  return run.text();
};
// **Settling from the page** (#1076): a decision's option, its words, Decide.
export const pickOpt = (run, label) => {
  run.text();
  run.el('list').querySelectorAll('[data-opt]').find((b) => b.dataset.opt === label).onclick();
  return run.text();
};
export const writeAnswer = (run, id, text) => {
  run.text();
  const box = run.el('list').querySelectorAll('.panswer').find((b) => b.dataset.panswer === id);
  box.value = text;
  box.oninput();
};
export const decideOnPage = (run, id) => {
  run.text();
  run.el('list').querySelectorAll('[data-decide]').find((b) => b.dataset.decide === id).onclick();
  return run.text();
};
// **For, and ⋯, on a page** (#1072).
export const forOpen = (run, id) => {
  run.text();
  run.el('list').querySelectorAll('[data-pvalue]').find((b) => b.dataset.pvalue === 'for').onclick();
  return run.text();
};
export const giving = (id, people) => ({ type: 'giving', for: id, people });
// The act ⋯ deletes with, or null when there's no ⋯.
export const menuOf = (run) => {
  const t = run.text();
  if (!t.includes('data-page-menu')) return null;
  run.el('list').querySelectorAll('[data-page-menu]')[0].onclick();
  const b = run.el('list').querySelectorAll('[data-delete]')[0];
  return b ? b.dataset.delete : null;
};
export const deleteOnPage = (run) => {
  run.text();
  run.el('list').querySelectorAll('[data-delete]')[0].onclick();
  return run.text();
};
// A line in a row's notes box (#1071, LLD §3).
export const lineOf = (by, byName, text) => ({ by, byName, text });
// ‹ Tasks, when a page is open.
export const backFromPage = (run) => {
  run.text();
  const back = run.el('list').querySelectorAll('[data-page-back]')[0];
  if (back) back.onclick();
  return run.text();
};
// A Scheduled Jobs sheet's markup, or "": its sheet, or its editor (#1045).
export const sheetOf = (run) => {
  const t = run.el('list').innerHTML;
  const at = t.search(/<div class="sheet( edit)?"/);
  return at < 0 ? '' : t.slice(at);
};
// The open page's markup, or "".
export const pageOf = (run) => {
  run.text();
  const t = run.el('list').innerHTML;
  return t.includes('<div class="tpage"') ? t : '';
};






// The labels of the act buttons on row `id`'s sheet, in order.
export const labels = (run, id) => {
  openPage(run, id);
  return [...pageOf(run).matchAll(/<button data-act="[^"]*" data-id="([^"]*)" class="[^"]*">([^<]*)<\/button>/g)]
    .filter((m) => m[1] === id).map((m) => unescape(m[2]));
};
export const YUKI = { people: { yuki: ['yukis-hash'] } };
export const asYuki = { selfAddr: 'yukis-hash' };
// Tap the button for `act` on row `id`, with `note` typed in its box.
export function tap(run, id, act, note = '') {
  for (const box of run.el('list').querySelectorAll('.why')) if (box.dataset.for === id) box.value = note;
  run.el('list').querySelectorAll('[data-act]').find((b) => b.dataset.act === act && b.dataset.id === id).onclick();
}










// **A seat card's second tab** (#689): Mia's card in her one-to-one with m3,
// listing whose requests reach m3 without asking her.
export const asMia = { selfAddr: 'mias-hash' };
export const seat = (allowed) => ({ people: { mia: ['mias-hash'] }, standing: { agent: 'm3', allowed } });
export const tabs = (run) => run.el('tabs').querySelectorAll('[data-tab]').map((b) => b.dataset.tab);
export const openTab = (run, key) => run.el('tabs').querySelectorAll('[data-tab]').find((b) => b.dataset.tab === key).onclick();
// **The tab lit in the bar** (#1105): the bar is on every page of a seat card.
export const lit = (run) => (/data-tab="(\w+)" class="on"/.exec(run.el('tabs').innerHTML) || [])[1];


// **The Agents tab** (#802): Mia's seat card in her one-to-one with m3, with
// the Agent Config facts the harness posts to a seat card.
export const m3 = (over = {}) => ({
  agent: 'm3', name: 'Tri - m3', provider: 'claude-mia', model: 'opus', effort: 'high', pinned: null,
  badge: { solid: '#bc5a2d', from: 'tier' }, soul: { from: 'edited', sha: 'aa', auto: false },
  job: { title: null, sha: null }, standing: [], ...over,
});
export const agentsFacts = (agents, over = {}) => ({
  v: 1, kind: 'agentconfig.facts', live: true, start: null, seat: 'm3', person: 'Mia',
  agents, providers: [{ name: 'claude-mia', kind: 'claude-code', whose: 'yours', model: 'sonnet' }],
  prefs: null, colors: {}, ...over,
});
// **A hash a route takes, from the route itself** (#1623; shared since #2338,
// whose scroll walk opens every Setup screen too). The registry's own regexes
// are the input here, so filling their groups in is the test's job: a group
// naming a hex run gets hex, the id pattern gets an id, and a group of
// alternatives takes its first.
const routeGroup = (group) => {
  // **A group's own source, filled in**: its character classes become
  // characters they match, and everything else is kept as it is written, so
  // `d-[0-9a-f]{16}` gives `d-0123456789abcdef`, not `0123456789abcdef`.
  let g = group.replace(/^\(\?:/, '').replace(/^\(/, '').replace(/\)$/, '');
  g = g.replace(/\[([^\]]*)\](\{\d+(?:,\d*)?\})?/g, (_, cls, count) => {
    const hex = /0-9a-f/.test(cls);
    const n = count ? Math.min(Number(count.slice(1, -1).split(',')[0]), 16) : 1;
    return (hex ? '0123456789abcdef' : 'x').slice(0, n);
  });
  if (g.indexOf('|') >= 0) g = g.split('|')[0];
  return g.replace(/[?^$]/g, '');
};
export const routeHash = (r) => {
  if (typeof r.hash === 'string') return r.hash;
  const src = r.regex.source.replace(/^\^/, '').replace(/\$$/, '');
  // One pass over the source: a group becomes what it matches, anything else
  // is kept, and an optional `?` drops.
  let out = '';
  for (let i = 0; i < src.length; i += 1) {
    if (src[i] === '\\') { out += src[i + 1] || ''; i += 1; continue; }
    if (src[i] !== '(') { out += src[i]; continue; }
    let depth = 0;
    let j = i;
    for (; j < src.length; j += 1) {
      if (src[j] === '\\') { j += 1; continue; }
      if (src[j] === '(') depth += 1;
      if (src[j] === ')' && (depth -= 1) === 0) break;
    }
    const group = src.slice(i, j + 1);
    out += routeGroup(group);
    if (src[j + 1] === '?') j += 1;
    i = j;
  }
  return out.replace(/^\.\*$/, '').replace(/[?^$]/g, '');
};
export const go = (run, hash) => { run.location.hash = '#' + hash; run.fire('hashchange'); return run.text(); };
export const type = (run, field, value) => {
  const n = run.el('list').querySelectorAll('[data-job]').find((x) => x.dataset.job === field);
  n.value = value;
  n.oninput();
};












// **The filters, on a seat card** (v0.19; This chat since #799): Mia's seat
// card holds a row that lives in her one-to-one with m3 and one from the
// crew chat.
export const mias = (id, over = {}) => row(id, { to: 'mia', toName: 'Mia', ...over });


















// **The agent page's editors** (#803), on Yuki's seat card with j1, from the
// Agent Config wire format's golden examples: j2 runs on openrouter's
// z-ai/glm-5.3-flash at the model's default effort.
export const yukisSeat = { people: { yuki: ['yukis-hash'] }, standing: { agent: 'j1', allowed: [] } };
export const goldenCard = (hash, extra = [], opts = {}) =>
  loadCard([facts([], yukisSeat), EX.facts, ...extra], { ...asYuki, hash, ...opts });
export const press = (run, sel, pick = () => true) => {
  run.text();
  const b = run.el('list').querySelectorAll(sel).find(pick);
  assert.ok(b, 'nothing matches ' + sel + ' in ' + run.el('list').innerHTML);
  // A handler the page set, or a tap to what Preact listens with.
  const f = b.onclick || b.oninput || b.onchange;
  if (f) f();
  else b.dispatch('click');
  return run.text();
};
export const sets = (run, sel, value) => {
  run.text();
  const n = run.el('list').querySelectorAll(sel)[0];
  assert.ok(n, 'nothing matches ' + sel);
  n.value = value;
  (n.onchange || n.oninput)();
  return run.text();
};
export const sentKinds = (run) => payloads(run.sent).map((p) => p.kind || p.type);
// **A field's value** (#1869 PR 5b): Preact sets it as the field's own, as a
// browser keeps it, not as markup.
export const valueOf = (run, sel, pick = () => true) => {
  run.text();
  const n = run.el('list').querySelectorAll(sel).find(pick);
  assert.ok(n, 'nothing matches ' + sel + ' in ' + run.el('list').innerHTML);
  return n.value;
};
export const newField = (k) => (n) => n.dataset.new === k;
// **A field's choices** (#1982): what its picker lists, opened with a tap on
// the field and closed again with Escape, picking nothing.
export const choicesOf = (run, id) => {
  run.text();
  const f = run.el('list').querySelectorAll('[data-field]').find((b) => b.dataset.field === id);
  assert.ok(f, 'no field ' + id + ' in ' + run.el('list').innerHTML);
  f.onclick();
  run.text();
  const t = run.el('picker').innerHTML;
  run.fire('keydown', { key: 'Escape' });
  run.text();
  return t;
};
export const jobField = (k) => (n) => n.dataset.job === k;



















// **New agent** (#804), on Yuki's seat card with j1: Job, Runs on, Create,
// then what the harness says as it makes it, from the wire format's golden
// examples. The page makes the request id; the examples' is put in its place.
export const rowOf = (id) => row(id, {
  kind: 'task', to: 'yuki', toName: 'Yuki', from: 'j1', fromName: 'j1', verb: 'do', title: 'make a new agent',
  pointer: 'chat', opens: 'new-agent',
});
export const newCard = (hash, opts = {}, rows = []) =>
  loadCard([facts(rows, yukisSeat), EX.facts], { ...asYuki, hash, ...opts });
// Job, then Runs on, then Create, as a person taps them.
export const walkNew = (run, title = 'Delta Chat developer', details = 'Expertise includes Rust and the Delta Chat core.') => {
  run.text();
  sets(run, '[data-new]', title);
  const d = run.el('list').querySelectorAll('[data-new]').find((n) => n.dataset.new === 'details');
  d.value = details;
  d.oninput();
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'runs');
  return press(run, '[data-newstep]', (b) => b.dataset.newstep === 'create');
};
export const created = (run) => payloads(run.sent).filter((p) => p.kind === 'agentconfig.create');
export const answer = (run, ex) => run.arrive({ ...EX[ex], request: created(run)[0].request });





// **A group's envoys** (#971 transparency, Yuki 2026-10-20): the Envoys part
// under Work, from the envoy wire format's golden examples, and its notes
// asked for, listed and read out. A seat card draws none.
export const VEX = Object.fromEntries(
  [...readFileSync(path.join(here, '../../../docs/envoy-wire-format.md'), 'utf8')
    .matchAll(/```json example=(\S+)\n([\s\S]*?)```/g)].map(([, name, body]) => [name, JSON.parse(body)]),
);






















// **Setup** (#805), on Yuki's seat card with j1, built with the wire format's
// golden identity: the seed 0x40..0x5f, whose public half is pinned there.
export const seqBytes = (start, n) => Uint8Array.from({ length: n }, (_, i) => (start + i) & 0xff);
export const b64 = (bytes) => Buffer.from(bytes).toString('base64');
export const unb64 = (x) => new Uint8Array(Buffer.from(x, 'base64'));
export const GOLDEN = naclVendor.sign.keyPair.fromSeed(seqBytes(0x40, 32));
export const GOLDEN_PK = 'JUO5L/EJVRFHatyDadtt3JM2ZaEZeN2hQE7hBmypVZ0=';
export const BUILT_PAGE = html.replace('/*IDENTITY*/""/*IDENTITY_END*/', '/*IDENTITY*/"' + GOLDEN_PK + '"/*IDENTITY_END*/');
export const NACL_SRC = readFileSync(path.join(here, '../vendor/tweetnacl.min.js'), 'utf8');
export const OR_KEY = 'sk-or-v1-' + 'ab'.repeat(32);

// The fixed layout the identity signs, built from the wire format's table.
export function signedPayloadOf(c) {
  const out = Buffer.alloc(41 + Buffer.byteLength(c.handoff, 'ascii'));
  out[0] = 1;
  Buffer.from(unb64(c.handoff_pk)).copy(out, 1);
  out.writeBigUInt64BE(BigInt(c.expires_at), 33);
  Buffer.from(c.handoff, 'ascii').copy(out, 41);
  return new Uint8Array(out);
}
// A `handoff.bundle` answering `nonce`, signed by `by` (the golden identity
// unless told), and the handoff key's secret half, to open what is sealed.
export function bundleUpdate(nonce, flow = 'openrouter', { by = GOLDEN, expiresAt = 4102444800, handoff = '00112233445566778899aabbccddeeff', extra = {} } = {}) {
  const box = naclVendor.box.keyPair();
  const b = { v: 1, kind: 'handoff.bundle', nonce, flow, handoff, handoff_pk: b64(box.publicKey), expires_at: expiresAt, handoff_sig: '' };
  b.handoff_sig = b64(naclVendor.sign.detached(signedPayloadOf(b), by.secretKey));
  return { update: { ...b, ...extra }, secret: box.secretKey };
}
// What a submission sealed, opened with the handoff's secret half.
export function opened(sub, secret) {
  const plain = naclVendor.box.open(unb64(sub.ct), unb64(sub.nonce), unb64(sub.epk), secret);
  assert.ok(plain, 'the submission does not open with the handoff key');
  return JSON.parse(Buffer.from(plain).toString('utf8'));
}
export const setupCard = (hash, opts = {}, rows = []) =>
  loadCard([facts(rows, yukisSeat), EX.facts], { ...asYuki, hash, page: BUILT_PAGE, crypto: true, ...opts });
export const requests = (run) => payloads(run.sent).filter((p) => p.kind === 'handoff.request');
export const submits = (run) => payloads(run.sent).filter((p) => p.kind === 'handoff.submit');
// To the paste screen of `flow`, and the bundle asked for there.
export function toPaste(run) {
  run.text();
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make');
  return press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste');
}
export function typeKey(run, value) {
  run.text();
  const f = run.el('list').querySelectorAll('[data-setupkey]')[0];
  assert.ok(f, 'no key field: ' + run.el('list').innerHTML);
  f.value = value;
  f.oninput();
  return f;
}
export function submitKey(run) {
  run.text();
  const b = run.el('list').querySelectorAll('[data-setup-submit]')[0];
  b.onclick();
  return run.text();
}


















// **Gmail & Calendar** (#806): About · Mail size (#1274) · App password ·
// Paste · Save.
export const GMAIL_PW = 'abcd efgh ijkl mnop';
export const GMAIL_IMAP = 'https://mail.google.com/mail/u/0/#settings/fwdandpop';
export function toGmailPaste(run) {
  run.text();
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'limit');
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make');
  return press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste');
}
// The step the bar marks as this one.
export function onStep(run) {
  const m = /<li class="on"><span class="sn">[^<]*<\/span><span class="sl">([^<]*)<\/span>/.exec(run.el('list').innerHTML);
  return m && m[1];
}
export function typeGmail(run, account, password) {
  run.text();
  const a = run.el('list').querySelectorAll('[data-setupacct]')[0];
  const k = run.el('list').querySelectorAll('[data-setupkey]')[0];
  assert.ok(a && k, 'no Gmail fields: ' + run.el('list').innerHTML);
  a.value = account;
  a.oninput();
  k.value = password;
  k.oninput();
  return { a, k };
}







// **Bluesky** (#892): About · Handle · Password · Paste · Connect -- Gmail's
// shape with the handle on a screen of its own (Yuki, 2026-10-08), and
// OpenRouter's paste.
export const BLUESKY_PW = 'ABCD-efgh-ijkl-mn12';
export function typeHandle(run, value) {
  run.text();
  const h = run.el('list').querySelectorAll('[data-setuphandle]')[0];
  assert.ok(h, 'no handle field: ' + run.el('list').innerHTML);
  h.value = value;
  h.oninput();
  return h;
}
export const handleNext = (run) => run.el('list').querySelectorAll('[data-setup-handle-next]')[0];
export function toBlueskyPaste(run, handle = ' @Yuki.BSKY.social ') {
  run.text();
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'handle');
  typeHandle(run, handle);
  press(run, '[data-setup-handle-next]');
  return press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste');
}





// **Bluesky's Connections row** (#892): its state from the facts, and one
// Disconnect.
export const withConnections = (connections) => ({ ...EX.facts, connections });
export const setupTab = (connections) =>
  loadCard([facts([], yukisSeat), withConnections(connections)], { ...asYuki, hash: '#setup', page: BUILT_PAGE, crypto: true });

// **Tools** (#1152): read-only -- what the foreman installed here and the
// harness's own, each marked, how installs work, and where names are looked
// up, as text to copy. None from a harness that sends no tools.
export const TOOLS = {
  approved: [{ tool: 'ripgrep', spec: 'aqua:BurntSushi/ripgrep', version: '15.1.0' },
    { tool: '<img src=x onerror=1>', spec: 'aqua:x/<b>y</b>', version: '1.0' }],
  harness: [{ name: 'Claude Code', version: '2.1.0', why: 'agents run on Claude Code with it' }],
  backends: ['core', 'aqua', 'github', 'gitlab', 'ubi'],
  free: '12 GB', window: '03:15–04:30 Pacific', registry: 'https://mise.jdx.dev/registry.html',
};
export const toolsTab = (tools) =>
  loadCard([facts([], yukisSeat), tools === undefined ? EX.facts : { ...EX.facts, tools }],
    { ...asYuki, hash: '#setup', page: BUILT_PAGE, crypto: true });




// **The Pebble ring's row and page** (#1023, the LLD §3 and the Setup
// canvas): drawn from the facts' `pebble`, with one act at a time.
export const ringFacts = (pebble) => ({ ...EX.facts, pebble: { ...EX.facts.pebble, available: true, ...pebble } });
export const ringAt = (hash, pebble) =>
  loadCard([facts([], yukisSeat), ringFacts(pebble)], { ...asYuki, hash, page: BUILT_PAGE, crypto: true });
export const sentRing = (run) => payloads(run.sent).filter((p) => typeof p.kind === 'string' && p.kind.startsWith('pebble.'));















// **Several accounts** (#985): grouped by service, a radio for main, an add
// button, and a Disconnect per account that names it.
export const gm = (account, main) => ({ kind: 'gmail', account, id: account, main });
export const bs = (handle, id, main, dms = true) => ({ kind: 'bluesky', account: handle, id, main, dms });
export const TWO_GMAILS = [gm('yuki@gmail.com', true), gm('yuki@work.example', false)];

// **Mail & Calendar** (#1017, option B): Gmail's and iCloud's accounts under
// a heading each, one main across both, a Set up row for a kind not linked.
export const ic = (account, main) => ({ kind: 'icloud', account, id: account, main });
export const MIXED = [gm('yuki@gmail.com', false), gm('yuki@work.example', false), ic('jexample@mac.com', true)];






// **The iCloud flow** (#1017): About · App password · Paste · Link.
export const ICLOUD_PW = 'ABCD EFGH-ijkl mnop';
export function toIcloudPaste(run) {
  run.text();
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make');
  return press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste');
}




















// **Website logins** (#1110 2c; the mockup's M1-M4, M6, M7 and M10): the
// Add flow, About · Site · Password · Check, Bluesky's shape; a login's own
// page, its use log asked for when it opens; and Remove.
export const SITE_URL = 'https://power.example.com/login';
export const SITE_PW = 'correct-horse-battery';
export const LOGIN_OK = { kind: 'site', id: '0123456789abcdef', site: 'power.example.com', account: 'yuki@example.com',
  url: SITE_URL, state: 'logged-in', why: '', at: 1790000000, held: false, refused: false, added: 1789000000,
  used: { at: 1790000100, agent: 'j1' } };
export const LOGIN_REFUSED = { kind: 'site', id: 'fedcba9876543210', site: 'library.example.org', account: 'yukih',
  url: 'https://library.example.org/', state: 'cant-log-in', why: 'the site refused the password', at: 1790000200,
  held: true, refused: true, added: 1789000000, used: null };
export const LOGIN_PUZZLE = { ...LOGIN_REFUSED, id: '00000000000000aa', site: 'parking.example.gov',
  why: 'the site showed a picture puzzle', held: false, refused: false };
export const sitesTab = (logins, hash = '#setup', opts = {}) =>
  loadCard([facts([], yukisSeat), withConnections(logins)], { ...asYuki, hash, page: BUILT_PAGE, crypto: true, ...opts });
export function typeSite(run, url, user) {
  run.text();
  const u = run.el('list').querySelectorAll('[data-setupurl]')[0];
  const n = run.el('list').querySelectorAll('[data-setupuser]')[0];
  assert.ok(u && n, 'no site fields: ' + run.el('list').innerHTML);
  u.value = url;
  u.oninput();
  n.value = user;
  n.oninput();
}
export const siteNext = (run) => run.el('list').querySelectorAll('[data-setup-site-next]')[0];
export function toSitePassword(run, url = ' ' + SITE_URL + ' ', user = ' yuki@example.com ') {
  run.text();
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'site');
  typeSite(run, url, user);
  return press(run, '[data-setup-site-next]');
}


























// **Claude** (#807): About · Sign in · Paste · Add.
export const claudeStarts = (run) => payloads(run.sent).filter((p) => p.kind === 'claude.start');
export const CLAUDE_CODE = 'A'.repeat(60) + '#' + 'B'.repeat(43);
export function toClaudeLink(run, url = 'https://claude.ai/oauth/authorize?code=true') {
  run.text();
  press(run, '[data-claude-start]');
  const start = claudeStarts(run)[0];
  run.arrive({ v: 1, kind: 'claude.link', request: start.request, url });
  return start;
}








// **Codex, on the person's own ChatGPT plan** (#986): About · Sign in ·
// Added. The harness answers `codex.start` with the link and the one-time
// code (`codex.link`), and once the person has entered it, `codex.result`.
export const codexStarts = (run) => payloads(run.sent).filter((p) => p.kind === 'codex.start');
export const CODEX_URL = 'https://auth.openai.com/codex/device';















// ---- An agent's icon (#846) ----

// m4 runs an untiered model, so its colour is the person's to pick.
export const m4 = (over = {}) => m3({
  agent: 'm4', name: 'Kvar - m4', provider: 'openrouter', model: 'z-ai/glm-5.3-flash',
  badge: { solid: '#449bbb', partner: '#1e7c9b', from: 'chosen', pattern: { family: 'dots', count: 3 }, effort: 3,
    picture: null, picture_kept: null },
  ...over,
});
export const iconCard = (agents, hash, over = {}) =>
  loadCard([facts([], seat([])), agentsFacts(agents, { taken: ['dots:3', 'dots:5', 'pie:2', 'rings:2'], ...over })], { ...asMia, hash });
export const lastSent = (run) => run.sent[run.sent.length - 1].payload;









// **The device's zone is sent only while it differs from the harness's, and
// not once the person was asked** (#863). The page as built for a person's own
// 1:1, with ZONE_REPORT on; the zone is read after the replay, from the
// newest facts.
export const reporting = html.replace('/*ZONE*/false/*ZONE_END*/', '/*ZONE*/true/*ZONE_END*/');
export const zoneSent = (sent) => payloads(sent).filter((p) => p && p.type === 'zone');
export const settle = () => new Promise((r) => setImmediate(r));






// **Approvals** (#840): a request's row on its person's own seat card, with
// Allow and Don't allow where the harness would take them, from the approval
// wire format's golden examples.
export const approveCard = (rows, hash = '', extra = {}) =>
  loadCard([facts(rows, { ...yukisSeat, ...extra })], { ...asYuki, hash });









// **Screen A** (#840, LLD §2): what is asked, in the harness's words and as
// text, with its answers as buttons; then what came of it.
export const tapYes = (run) => {
  run.text();
  const b = run.el('list').querySelectorAll('[data-approve]').find((x) => x.dataset.approve === 'yes');
  assert.ok(b, run.el('list').innerHTML);
  b.onclick();
  return run.text();
};
export const decided = (run) => payloads(run.sent).filter((p) => p.kind === 'approval.decide');











// **A new agent an agent proposed** (#840, LLD §1): its line opens the New
// agent flow filled in from it, and Create names it, so making it settles it.
export const proposedCard = (creates, hash = '#new-agent~create-7', opts = {}) =>
  loadCard([facts([], { ...yukisSeat, creates }), EX.facts], { ...asYuki, hash, ...opts });





// **A draft is its proposal's, and only while that waits** (2c's final
// review): opened without it, or after it was answered, or started again,
// it makes a plain agent; a model comes only with its own provider.
export const typeTitle = (run, title) => {
  run.text();
  const n = run.el('list').querySelectorAll('[data-new]').find((x) => x.dataset.new === 'title');
  n.value = title;
  n.oninput();
};
export const toCreate = (run) => {
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'runs');
  press(run, '[data-newstep]', (b) => b.dataset.newstep === 'create');
  press(run, '[data-new-create]');
};






// **What has no row is listed on the seat card** (#840 PR 3, its final
// review): a confirmation and a proposed new agent stay reachable when the
// line that opened them in chat now opens a card since replaced.
export const waitingCard = (confirms, creates) =>
  loadCard([facts([], { ...yukisSeat, confirms, creates }), EX.facts], asYuki);








// **The Scheduled Jobs tab** (#965): Yuki's seat card, with the wire format's
// golden seat facts, which carry his jobs.
export const jobsCard = (extra = [], opts = {}) =>
  loadCard([facts([], yukisSeat), EX.facts_seat, ...extra], { ...asYuki, hash: '#jobs', echo: false, ...opts });
export const openJob = (run, id) => {
  run.text();
  run.el('list').querySelectorAll('[data-sched]').find((b) => b.dataset.sched === id).onclick();
  return run.text();
};
export const pressIn = (run, sel) => {
  run.el('list').querySelectorAll(sel)[0].onclick();
  return run.text();
};





// **Editing a job** (#1045; the mockups Yuki approved on 2026-10-30, jobs-1
// to jobs-5): Edit above Delete, the task repeat editor with At, Hourly and
// a one-time day, a timing it can't show, and a refused Save. On Yuki's clock,
// Pacific, whatever the phone's.
export const ZONED = { ...yukisSeat, zone: 'America/Los_Angeles', zoneSettled: true };
// Fri 30 Oct 2026, 20:00 in Los Angeles.
export const FRI_8PM = Date.UTC(2026, 9, 31, 3, 0);
export const DENTIST = {
  id: 's9', title: 'Dentist reminder', prompt: "Remind me that the dentist is at 10:00, and that it's on Hawthorne.",
  when: 'Once, on Thu 5 Nov at 8:30', next: Date.UTC(2026, 10, 5, 16, 30) / 1000, agent: 'j1', group: null, calls: false,
  timing: { kind: 'once', day: '2026-11-05', at: '08:30' },
};
export const editCard = (jobs = EX.facts_seat.jobs, extra = []) =>
  loadCard([facts([], ZONED), { ...EX.facts_seat, jobs }, ...extra],
    { ...asYuki, hash: '#jobs', echo: false, now: FRI_8PM, deviceZone: 'Asia/Kolkata' });
export const editJob = (run, id) => {
  openJob(run, id);
  return pressIn(run, '[data-sched-edit]');
};
export const field = (run, sel, pick = () => true) => {
  run.text();
  const f = run.el('list').querySelectorAll(sel).find(pick);
  assert.ok(f, 'nothing matches ' + sel + ' in ' + run.el('list').innerHTML);
  return f;
};
export const choose = (run, sel, value, pick) => {
  const f = field(run, sel, pick);
  f.value = value;
  (f.onchange || f.oninput)();
  return run.text();
};
export const saved = (run) => {
  pressIn(run, '[data-job-save]');
  return payloads(run.sent).filter((p) => p.kind === 'schedule.edit');
};
















// **The Ideas tab** (#967): the page's own list, as the harness reads it.
export const IDEA_LIST = JSON.parse(html.split('/*ideas*/')[1].split('/*end ideas*/')[0]);
export const ideaOf = (id) => IDEA_LIST.find((i) => i.id === id);
export const ideasCard = (seatFacts = EX.facts_seat) =>
  loadCard([facts([], yukisSeat), seatFacts], { ...asYuki, hash: '#ideas', echo: false });
export const shows = (t, s) => t.includes(s) || t.includes(s.replace(/'/g, '&#39;'));
export const tapIdea = (run, id) => {
  run.text();
  run.el('list').querySelectorAll('[data-idea]').find((b) => b.dataset.idea === id).onclick();
  return run.text();
};
export const ideaSettles = async () => {
  await new Promise((r) => setImmediate(r));
  await new Promise((r) => setImmediate(r));
};






// **People and Invite someone** (#966): Yuki's seat card, with the wire
// format's golden seat facts, which carry the village and that he founded it.
export const peopleCard = (extra = [], opts = {}, factsExtra = {}) =>
  loadCard([facts([], yukisSeat), { ...EX.facts_seat, ...factsExtra }, ...extra],
    { ...asYuki, hash: '#agents', echo: false, ...opts });
export const openInvite = (run) => {
  run.text();
  run.el('list').querySelectorAll('[data-invite-open]')[0].onclick();
  return run.text();
};





// **Visitors and Unidentified** (#971 §2.3, §2.6; PR 2b, the mockup Yuki
// approved on 2026-10-23): after People, before Invite someone.
export const visitorsCard = (factsExtra = {}) => peopleCard([], {}, { ...EX.facts_visitors, ...factsExtra });
export const makeVisitorButton = (run) => {
  run.text();
  return run.el('list').querySelectorAll('[data-visitor-make]')[0];
};











// **A person's items** (#1022 PR 2, #1021): a decision's options, a
// question's words, Delete and Restore -- from their own chat only.
export const ownSeat = { people: { yuki: ['yukis-hash'] }, standing: { agent: 'j1', allowed: [] } };
export const LIVE_PERSONS = ['claim', 'close', 'decide', 'decline', 'fail', 'reassign', 'cancel', 'delete'];
export const decision = (id, over = {}) =>
  row(id, { kind: 'decision', verb: 'decide', title: 'which day for the call?', legal: LIVE_PERSONS, ...over });
// Tap the button for `act` on row `id` carrying `note` (an option), or, with
// no note given, the act's own button: the LAST one drawn, the sheet's.
export function tapOption(run, id, act, note) {
  run.el('list').querySelectorAll('[data-act]').find((b) => b.dataset.act === act && b.dataset.id === id && b.dataset.note === note).onclick();
}
export function tapPlain(run, id, act, typed = '') {
  for (const box of run.el('list').querySelectorAll('.why')) if (box.dataset.for === id) box.value = typed;
  const all = run.el('list').querySelectorAll('[data-act]').filter((b) => b.dataset.act === act && b.dataset.id === id && !b.dataset.note);
  all[all.length - 1].onclick();
}
export const openFromQuick = (run, id) => {
  run.text();
  run.el('list').querySelectorAll('[data-sheet-open]').find((b) => b.dataset.sheetOpen === id).onclick();
  return run.text();
};









// **Mine and Agents** (#1022 PR 3): a seat card's Work tab is the person's
// own items, the same on each of their cards, or their agents' work.










// **When** (#1022 PR 4): Yuki's own items on his seat card, at a fixed time.
// Wed 14 Oct 2026, 12:00 UTC.
export const WED = Date.UTC(2026, 9, 14, 12, 0);
export const utcSeat = { ...ownSeat, zone: 'UTC' };
export const dueOn = (day, at) => ({ day, ...(at ? { at } : {}), zone: 'UTC' });
export const mineAt = (id, over = {}) =>
  row(id, { kind: 'task', legal: [...LIVE_PERSONS, 'when', 'later', 'notes', ...(over.later ? ['now'] : [])], ...over });




















// **Repeating and notes** (#1022 PR 5; mockups 2a, 2b and 2e). Weeks start on
// Monday (Yuki).
export const weeklyTue = { rule: { type: 'weekly', every: 1, days: ['tue'] } };


// **A page's values, changed** (#1076): its Day, Time and Repeats pickers,
// by selector, on `run`.
export const whenOn = (run) => {
  const q = (sel) => onScreen(run, sel);
  return {
    q,
    open: (kind) => {
      run.text();
      q('[data-pvalue]').find((b) => b.dataset.pvalue === kind).onclick();
      return run.text();
    },
    pickType: (type) => {
      const sel = q('.reptype')[0];
      sel.value = type;
      sel.onchange();
      return run.text();
    },
    tap: (sel, key, val) => {
      q(sel).find((b) => b.dataset[key] === val).onclick();
      return run.text();
    },
    set: (sel, val) => {
      const el = q(sel)[0];
      el.value = val;
      (el.onchange || el.oninput)();
      return run.text();
    },
    summary: () => {
      const t = run.text();
      const m = t.match(/<div class="repsum">([^<]*)<\/div>/);
      return m && unescape(m[1]);
    },
    save: () => {
      run.text();
      q('[data-set]')[0].onclick();
      return run.text();
    },
    sent: () => payloads(run.sent).filter((p) => p.action === 'when'),
  };
};












// **Person to person** (#1022 PR 6, mockup 3b): giving a task to someone
// from the add box, what the one given it sees, and Waiting on others.
export const GIVING = {
  type: 'giving',
  people: [
    { id: 'sam', name: 'Sam', rooms: [{ conv: 'trip-grp', name: 'Trip' }] },
    { id: 'mia', name: 'Mia', rooms: [{ conv: 'trip-grp', name: 'Trip' }, { conv: 'fam-grp', name: 'Family' }] },
  ],
};
export const pickIn = (run, attr, key, value) => {
  run.text();
  run.el('list').querySelectorAll('[data-' + attr + ']').find((b) => b.dataset[key] === value).onclick();
  run.text();
};
export const openFor = (run) => {
  run.text();
  run.el('list').querySelectorAll('[data-add-for-open]')[0].onclick();
  run.text();
};
export const adds = (run) => payloads(run.sent).filter((p) => p.type === 'add');







// **Handing a task to an agent** (#1022 PR 7, mockup 3a).
export const yukisAgents = agentsFacts([m3({ agent: 'j1', name: 'Unu - j1' }), m3({ agent: 'j2', name: 'Du - j2' })], { seat: 'j1', person: 'Yuki' });
export const handable = (id, over = {}) =>
  mineAt(id, { title: 'research SUVs', legal: [...LIVE_PERSONS, 'when', 'later', 'notes', 'hand', 'comment', ...(over.offers ? ['offer'] : [])], ...over });
export const offerTap = (run, id, yes) =>
  run.el('list').querySelectorAll('[data-act]').find((b) => b.dataset.act === 'offer' && b.dataset.id === id && b.dataset.yes === (yes ? '1' : '0')).onclick();








// **Results that open** (#1022 PR 8, mockup 3c).
export const withResults = (id, over = {}) =>
  mineAt(id, {
    title: 'research SUVs', state: 'closed', legal: ['reopen', 'comment'],
    results: [
      { name: 'j2/suv-comparison.md', opens: 'reviewer', i: 0 },
      { name: 'j2/suv-prices.xlsx', opens: 'file', i: 1 },
      { name: 'fetch.py', opens: null, i: 2 },
    ],
    ...over,
  });
export const openButtons = (run) => run.el('list').querySelectorAll('[data-open]');







// **New task** (#1075, boards 2a-2i): + opens a full page, the title, the
// values as one line, Cancel and Add; each value pops up its picker.
export const newDraft = (extra = [], opts = {}) => {
  const run = loadCard([facts([], utcSeat), ...extra], { ...asYuki, now: WED, ...opts });
  run.text();
  run.el('list').querySelectorAll('[data-new-task]')[0].onclick();
  run.text();
  return run;
};
export const typeNew = (run, title) => {
  const box = run.el('list').querySelectorAll('.ntitle')[0];
  box.value = title;
  box.oninput();
  return run.text();
};
export const pickOpen = (run, kind) => {
  run.el('list').querySelectorAll('[data-pick]').find((b) => b.dataset.pick === kind).onclick();
  return run.text();
};
// **What's on the screen**: the list's box, a page's and New task's pickers
// with it (#1869 PR 7d; a page's was in a box of its own in 7c).
export const onScreen = (run, sel) => run.el('list').querySelectorAll(sel);
// **What a Preact block draws for a row**, as markup (#1869 PR 7c): `r` is
// the row, as the page's own expression for it.
export const drawnFor = (run, block, r) => run.ev('(() => { const b = document.createElement("div"); preact.render(html`<${' + block +
  '} r=${' + r + '}/>`, b); return b.innerHTML; })()');
// New task's title and note as typed: the fields' own values, as Preact
// sets them (#1869 PR 7d); "" with no New task.
export const titleNow = (run) => { run.text(); const b = run.el('list').querySelectorAll('.ntitle')[0]; return b ? b.value : ''; };
export const noteNow = (run) => { run.text(); const b = run.el('list').querySelectorAll('.nnote')[0]; return b ? b.value : ''; };
// A field's value, as Preact sets it: the field's own, not its markup.
export const fieldValue = (run, sel) => { run.text(); return run.el('list').querySelectorAll(sel)[0].value; };
export const pressNew = (run, attr, key, value) => {
  onScreen(run, '[data-' + attr + ']').find((b) => b.dataset[key] === value).onclick();
  return run.text();
};
export const setPick = (run) => {
  onScreen(run, '[data-set]')[0].onclick();
  return run.text();
};
// **Leaving New task** (#1333, option D): a tap on the dimmed list above
// the sheet, which keeps the draft's words for the next +.
export const leaveNew = (run) => {
  run.el('list').querySelectorAll('[data-new-scrim]')[0].onclick();
  return run.text();
};
// **×**: the draft cleared, the sheet still open.
export const clearNew = (run) => {
  run.el('list').querySelectorAll('[data-new-clear]')[0].onclick();
  return run.text();
};
// A draft let go: × (when it has words), then leaving.
// × shows as it is now: typing shows it in place, with the sheet as drawn
// left alone (#1869 PR 7b), so its `hidden` as set, else as drawn.
export const dropNew = (run) => {
  const x = run.el('list').querySelectorAll('[data-new-clear]')[0];
  if (x && !(x.hidden !== undefined ? x.hidden : 'hidden' in x.attrs)) clearNew(run);
  return leaveNew(run);
};
// The values line's words, in order: what each value says.
export const values = (run) => {
  const t = run.el('list').innerHTML;
  return [...t.matchAll(/data-pick="(\w+)"[^>]*>(?:<svg[\s\S]*?<\/svg>)?([^<]*)</g)].map(([, k, v]) => [k, v]);
};





















// **A day word in the title** (#1075, LLD proposed 4): what typing draws,
// in place -- the title's mirror and the values line.
export const typed = (run) => ['.nmirror', '.qchips'].map((c) => run.el('list').querySelectorAll(c)[0].innerHTML).join('\n');





// **Add** (#1075): what the draft sends, and what comes back.
export const addsSent = (run) => payloads(run.sent).filter((p) => p.type === 'add');
export const addNew = (run) => {
  run.el('list').querySelectorAll('[data-new-add]')[0].onclick();
  return run.text();
};
















// **The page** (#1076, boards 3a-5e): a row opens its task as a full page.





// The notes box of an opened page, in the order it is drawn.
export const inOrder = (box, said) => {
  const at = said.map((s) => box.indexOf(s));
  assert.ok(at.every((x, i) => x > 0 && (i === 0 || x > at[i - 1])), JSON.stringify(at) + box);
};
export const notesOf = (t) => t.slice(t.indexOf('class="pnotes"'));















// **A note, and a new title, from the page** (#1071, #1076).
export const noteBox = (run) => run.el('list').querySelectorAll('.pnote')[0];
export const typeNote = (run, text) => {
  run.text();
  const box = noteBox(run);
  box.value = text;
  box.oninput();
  return box;
};
export const addNote = (run) => {
  run.el('list').querySelectorAll('[data-note-add]')[0].onclick();
  return run.text();
};




































// **Accessibility** (#1070 polish, Polish C): focus, headings, keys.
export const keyDown = (run, key) => {
  run.fire('keydown', { key });
  return run.text();
};
















export const reopen = (replay, storage, opts = {}) => loadCard(replay, { ...asYuki, now: WED, storage, ...opts });
export const COPY_KEY = 'vilago.board.history';



// The kinds a seat card meets, in one history: folded whole, and from a copy
// kept part way. The card's own sends aren't echoed, so both opens number the
// history alike.
export const SEAT_HISTORY = () => [
  facts([mineAt('t1', { title: 'call the bank' })], utcSeat),
  { type: 'giving', people: GIVING.people },
  yukisAgents,
  { type: 'page', list: 'done', rows: [], more: false },
  facts([mineAt('t1', { title: 'call the bank' }), mineAt('t2', { title: 'buy milk' })], utcSeat),
  { type: 'refused', to: 'yuki', row: 't1', text: 'Not this one.' },
  agentsFacts([m3({ agent: 'j1', name: 'Unu - j1' })], { seat: 'j1', person: 'Yuki' }),
  { type: 'act', id: 't1', action: 'close', self: 'yukis-hash', note: '' },
  facts([mineAt('t2', { title: 'buy milk' })], utcSeat),
];
export const noEcho = { echo: false };
export const copyScreens = (run) => [run.text(), go(run, 'agents'), go(run, 'setup')];






// **One of each soul, model list, Job and icon** (D5 on #1540): a soul is up
// to 16,000 characters a save, and every one was kept. Cut after each update,
// a card from its copy folds to what a full replay folds to.
export const SOULS_HISTORY = () => {
  const soul = (agent, text) => ({ ...clone(EX.soul), agent, text });
  const set = (agent, text) => ({ ...clone(EX.soul_set), agent, text });
  const models = (n) => ({ ...clone(EX.models), models: clone(EX.models.models).slice(0, n) });
  return [
    yukisAgents,
    soul('j2', 'A'.repeat(16000)),
    set('j2', 'B'.repeat(16000)),
    clone(EX.soul_saved),
    models(3),
    { ...clone(EX.job), details: 'the first Job' },
    clone(EX.job_set),
    clone(EX.icon),
    soul('j2', 'C'.repeat(16000)),
    set('j2', 'D'),
    clone(EX.soul_saved_refused),
    set('j2', 'E'),
    clone(EX.soul_saved),
    set('j2', 'F'),
    models(1),
    { ...clone(EX.job), details: 'the second Job' },
    { ...clone(EX.icon), request: 'r2' },
    soul('j1', 'G'),
    facts([mineAt('t1', { title: 'call the bank' })], utcSeat),
  ];
};






// Every rule the copy trims by, and kinds it keeps whole, cut after each
// update, with the replay's end both told and not (#1042, the spec: a kind
// is trimmed only where a test shows the card comes out the same).
export const PICTURE = (sha, jpeg) => ({ v: 1, kind: 'agentconfig.picture_is', sha, jpeg });
export const RULES_HISTORY = () => [
  facts([mineAt('t1', { title: 'call the bank' })], utcSeat),
  yukisAgents,
  PICTURE('aa', 'AAAA'),
  PICTURE('bb', 'BBBB'),
  { v: 1, kind: 'approval.result', request: 'r1', outcome: 'allowed', said: 'yes' },
  PICTURE('aa', 'CCCC'),
  agentsFacts([m3({ agent: 'j1', name: 'Unu - j1' })], { seat: 'j1', person: 'Yuki', live: false }),
  { v: 1, kind: 'schedule.result', request: 'q1', id: 'job1', ok: true, said: 'Deleted.' },
  facts([mineAt('t2', { title: 'buy milk' })], utcSeat),
];

// **A change shows at once** (#1095): the card draws what it sent the moment
// it sends it, and the harness's next facts confirm it or put it back.
export const pendingCount = (run) => run.ev('PENDING.length');
export const NOW_S = Math.floor(WED / 1000);










// The section a row titled `title` is drawn under, as `sectionOf` reads it.
export const sectionOfTitle = (run, title) => {
  const t = run.text();
  const at = t.indexOf('<div class="ti">' + title + '</div>');
  if (at < 0) return null;
  const id = t.slice(0, at).match(/id="row-([^"]*)"[^>]*>(?![\s\S]*id="row-)/);
  return id ? sectionOf(run, id[1]) : null;
};















// ---- #1065: the harness's word, signed ----

export const OTHER_KEY = naclVendor.sign.keyPair.fromSeed(seqBytes(0x60, 32));
export const CARD_A = '00112233445566778899aabbccddeeff';
export const CARD_B = 'ffeeddccbbaa99887766554433221100';
export const withCard = (page, id) => page.replace('/*CARD*/""/*CARD_END*/', '/*CARD*/"' + id + '"/*CARD_END*/');
export const keyed = (page) => withCard(page.replace('/*IDENTITY*/""/*IDENTITY_END*/', '/*IDENTITY*/"' + GOLDEN_PK + '"/*IDENTITY_END*/'), CARD_A);
export const KEYED_GROUP = keyed(GROUP_HTML);
export const titled = (title) => facts([row('t1', { title })], YUKI);







// Counts what is checked and which facts are applied.
export const COUNTING = 'var CHECKS = 0; const realSays = naclSays; naclSays = (m, s) => { CHECKS += 1; return realSays(m, s); };' +
  'var APPLIED = 0; const realApply = applyUpdate; applyUpdate = (u) => { if (u.payload && u.payload.type === "facts") APPLIED += 1; return realApply(u); };';











// ---- Ponto's connections (Ponto step 5) ----

// **Setup's Services** (Ponto step 5): the catalog the facts carry, a
// service's flow -- About · Get a key · Paste · Check · Rules -- and a
// connection's page with its rules, Replace the key and Disconnect. The key
// is sealed with what it's for; the rest is wire messages the harness pins to
// the same golden examples (docs/handoff-wire-format.md).
export const PONTO_LINEAR = EX.facts_seat.ponto_catalog[0];
export const PONTO_HA = {
  id: 'home-assistant', name: 'Home Assistant', about: 'Your home, through its own API.', hosts: [], env: ['HASS_TOKEN'],
  placeholder: 'vilago-secret:home-assistant', key_page: 'https://my.home-assistant.io/redirect/profile/',
  key_how: 'In your profile, under Security, make a long-lived access token.', terms: 'Checked 2026-10-31: your own server.',
  asks_private_host: true, linked: false,
};
export const pontoConn = (over = {}) => ({
  kind: 'ponto', id: 'linear', account: 'Linear', signed_in_as: 'Yuki', rule: 'read_and_change', groups: false,
  origin: 'catalog', hosts: ['api.linear.app'], private_host: null, env: ['LINEAR_API_KEY'],
  placeholder: 'vilago-secret:linear', terms_checked: true, linked_at: 1793400000, ...over,
});
export const pontoFacts = ({ on = true, connections = [], catalog = [PONTO_LINEAR, PONTO_HA], ...over } = {}) =>
  ({ ...EX.facts, connections, ponto_catalog: catalog, ponto_on: on, ...over });
export const pontoCard = (hash, opts = {}, cardOpts = {}) =>
  loadCard([facts([], yukisSeat), pontoFacts(opts)], { ...asYuki, hash, page: BUILT_PAGE, crypto: true, ...cardOpts });
export const LINEAR_KEY = HEX.ponto_plaintext.secret;
export const sentOf = (run, kind) => payloads(run.sent).filter((p) => p.kind === kind);
export const keysOf = (o) => Object.keys(o).sort();
// To Linear's paste screen, with a bundle there to seal to.
export function toPontoPaste(run, flow = 'ponto') {
  run.text();
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make');
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste');
  const asked = requests(run).at(-1);
  assert.equal(asked.flow, flow);
  const b = bundleUpdate(asked.nonce, flow);
  run.arrive(b.update);
  return b;
}
export function typeIn(run, attr, value) {
  run.text();
  const f = run.el('list').querySelectorAll('[' + attr + ']')[0];
  assert.ok(f, 'no ' + attr + ': ' + run.el('list').innerHTML);
  f.value = value;
  f.oninput();
  return f;
}
// **Whether a button is off**: as the page last set it, or as it drew it --
// the fake reads no bare `disabled` out of markup.
export const isOff = (run, sel) => {
  const b = run.el('list').querySelectorAll(sel)[0];
  assert.ok(b, 'nothing matches ' + sel);
  if (typeof b.disabled === 'boolean') return b.disabled;
  return new RegExp(sel.replace(/[[\]]/g, '') + '="[^"]*" disabled>').test(run.el('list').innerHTML);
};
export const pontoKept = (handoff, id = 'linear', note = 'Linear is connected, signed in as Yuki.') =>
  ({ ...HEX.ponto_kept, handoff, provider: { ok: true, note, id } });

















export const MCP_PIN = HEX.ponto_approve_tools.pin;
export const mcpConn = (mcp = {}) => pontoConn({
  id: 'github-s-mcp-server', account: "GitHub's MCP server", signed_in_as: null, origin: 'by_hand',
  hosts: ['api.githubcopilot.com'], env: [], placeholder: 'vilago-secret:github-s-mcp-server', terms_checked: false,
  mcp: { url: 'https://api.githubcopilot.com/mcp/', listed_at: 1793400000, changed: false,
    pin: MCP_PIN, tools: [{ name: 'get_me', read_only: true, about: 'Who you are.' },
      { name: 'create_issue', read_only: false, about: 'Makes an issue.' }], tools_count: 46, ...mcp },
});







// **Signing in on another device** (Ponto step 13b): an entry whose facts
// say `signs_in` offers Sign in with it beside Paste a key; the card sends
// `ponto.sign_in`, shows the code it's given on the provider's own page, and
// once the harness says it's connected, the rules. Golden as the wire
// format's examples.
export const PONTO_GITHUB = {
  id: 'github', name: 'GitHub', about: 'Your repositories, issues and pull requests.',
  hosts: ['api.github.com', 'github.com'], env: ['GH_TOKEN', 'GITHUB_TOKEN'], placeholder: 'vilago-secret:github',
  key_page: 'https://github.com/settings/personal-access-tokens/new', key_how: 'Make a fine-grained token.',
  terms: 'Checked 2026-10-31.', asks_private_host: false, linked: false, signs_in: true,
};
export const githubConn = (over = {}) => pontoConn({ id: 'github', account: 'GitHub', signed_in_as: 'hiroyuki',
  hosts: ['api.github.com', 'github.com'], env: ['GH_TOKEN', 'GITHUB_TOKEN'], placeholder: 'vilago-secret:github',
  engine: 'device_grant', ...over });




// **Atlassian asks for its person's email and site beside the key** (#1443):
// its About says where the key goes, their site first; its paste screen asks
// for both, in the catalog's words; nothing is sent without both; and the
// seal carries them, the site as its name alone however it was typed.
export const PONTO_ATLASSIAN = {
  id: 'atlassian', name: 'Atlassian', about: 'Your Jira issues and Confluence pages, at your own Atlassian site.',
  hosts: ['api.atlassian.com'], env: ['JIRA_API_TOKEN', 'ATLASSIAN_API_TOKEN'], placeholder: 'vilago-secret:atlassian',
  key_page: 'https://id.atlassian.com/manage-profile/security/api-tokens', key_how: 'Create an API token.',
  terms: 'Checked 2026-11-03.', asks_private_host: false, linked: false, signs_in: false,
  asks: { username: { label: 'The email you sign in to Atlassian with', env: ['ATLASSIAN_EMAIL'] },
    site: { label: 'Your Atlassian site', template: '{site}.atlassian.net', env: ['ATLASSIAN_SITE'] } },
};
export const toAtlassianPaste = () => {
  const run = pontoCard('#setup-ponto-add-atlassian', { catalog: [PONTO_ATLASSIAN] });
  run.text();
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'make');
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'paste');
  const b = bundleUpdate(requests(run).at(-1).nonce, 'ponto');
  run.arrive(b.update);
  return { run, secret: b.secret };
};









// **Signing in on the service's own page** (Ponto step 14): the card asks
// for its page, opens only that, and sends the address vilago's sign-in page
// shows, only where it's this sign-in's; then the rules, or why not. Golden
// as the wire format's examples.
export const PONTO_LINEAR_CODE = { ...PONTO_LINEAR, signs_in: true, sign_in: 'code', sign_in_hosts: ['linear.app'] };
export const RELAYED = HEX.ponto_paste.blob;



// **An MCP server by its address, signed in to on its own page** (Ponto
// step 11c): the form's Next looks at it as the paste opens; one that asks
// for a sign-in says where its token would go beside its Sign in, which
// sends the form with those hosts; its page is opened only on them, and the
// paste names the connection by the id its page gave. Golden as the wire
// format's examples.
export const EX_FORM = HEX.ponto_probe.form;
export function toProbe(run) {
  press(run, '[data-setupstep]', (b) => b.dataset.setupstep === 'form');
  press(run, '[data-ponto-what]', (b) => b.dataset.pontoWhat === 'mcp');
  typeIn(run, 'data-pontoname', EX_FORM.name);
  typeIn(run, 'data-pontoabout', EX_FORM.about);
  typeIn(run, 'data-pontomcpurl', ' ' + EX_FORM.mcp_url + ' ');
  const t = unescape(press(run, '[data-ponto-next]'));
  const sent = sentOf(run, 'ponto.probe');
  return { t, probe: sent[sent.length - 1] };
}
export const EX_AUTHORIZE = { ...HEX.ponto_authorize, id: 'example', host: 'auth.example.com',
  url: HEX.ponto_authorize.url.replace('https://linear.app/oauth/authorize', 'https://auth.example.com/authorize') };
export const EX_SIGNS = 'Example signs in on its own page. Its token goes to mcp.example.com and auth.example.com, and nowhere ' +
  'else. Or paste a key.';





// **Microsoft is signed in to, never pasted** (Ponto step 13b3): with the
// operator's app it offers only Sign in, and its page is Microsoft's own,
// which isn't one of its key's hosts; without one, its operator is shown the
// checklist, and anyone else that it waits on them. Never Start or Paste.
export const PONTO_MS = {
  id: 'microsoft', name: 'Microsoft', about: 'Your Outlook.com mail and calendar, contacts, OneDrive files and To Do.',
  hosts: ['graph.microsoft.com', 'login.microsoftonline.com'], env: ['MICROSOFT_GRAPH_TOKEN'],
  placeholder: 'vilago-secret:microsoft', key_page: 'https://microsoft.com/devicelogin', key_how: 'Sign in.',
  terms: 'Checked 2026-11-01.', asks_private_host: false, linked: false, signs_in: true, pastes: false,
  sign_in_hosts: ['microsoft.com', 'www.microsoft.com'],
  register: { page: 'https://entra.microsoft.com/', steps: ['Open App registrations, and choose New registration.',
    'Copy its Application (client) ID into config.toml as microsoft under [ponto.client_ids].'] },
};











// ---- #1025: a bundle is for the card it was made for ----






// ---- Drafted connections (Ponto step 6b) ----

// **A connection an agent drafts** waits under "Drafted for you": its About
// is the harness's facts first -- where the key would go, on which site, and
// what's off it -- then the agent's words, quoted as its. The paste seals the
// draft's id alone (docs/handoff-wire-format.md, ponto_draft_plaintext).
export const PONTO_DRAFT = EX.facts_seat.ponto_drafts[0];
export const DRAFT_HASH = '#setup-ponto-draft-' + PONTO_DRAFT.id;
export const draftCard = (hash, over = {}) => pontoCard(hash, { ponto_drafts: [PONTO_DRAFT], ...over });
// **A connecting job's card** (#1808): the facts carry `ponto_connecting`
// beside `ponto_drafts`, so the paste-a-link tests can build the page with
// jobs in it.
export const connectingCard = (hash, over = {}, connecting = []) =>
  pontoCard(hash, { ponto_connecting: connecting, ...over });






// ---- SSH connections (Ponto step 17a) ----

// **An SSH server**, from the Developer tools fold: its host keys fetched and
// pinned, or a known_hosts line pasted, then Connect; and its page, with the
// line for authorized_keys, its switch for groups, its sign-ins and
// Disconnect. The taps are the handoff wire format's golden examples.
export const SSH_ED = HEX.ponto_ssh_link.servers[0].host_keys[0];
export const SSH_PRINT = HEX.ponto_ssh_keys.keys[0].fingerprint;
export const sshConn = (over = {}) => ({
  kind: 'ponto_ssh', id: 'home', name: 'Home server', groups: false, usable: true, linked_at: 1793400000,
  servers: [{ name: 'home', address: '100.101.102.103', port: 22, users: ['jexample'],
    host_keys: [{ line: SSH_ED, fingerprint: SSH_PRINT }] }],
  authorized: 'restrict ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIByhomeinstall vilago:home',
  calls: [{ at: 1793400100, agent: 'j1', by: 'agent', connection: 'home', method: 'SSH', host: 'home', port: 22,
    path: 'as jexample', what: 'sent' }],
  ...over,
});
export function sshFill(run) {
  typeIn(run, 'data-sshname', 'Home server');
  typeIn(run, 'data-sshserver', 'home');
  typeIn(run, 'data-sshaddr', '100.101.102.103');
  typeIn(run, 'data-sshusers', 'jexample');
}


// **The signing key's row and page** (#2074 PR 2, #2112): drawn from the agent-config facts' `signing`, which the
// harness puts on each person's seat card, their own key only (#2112): `undefined` is no such fact, `null` no key yet.
export const signingFacts = (signing) => (signing === undefined ? EX.facts : { ...EX.facts, signing });
export const signingAt = (hash, signing) =>
  loadCard([facts([], yukisSeat), signingFacts(signing)], { ...asYuki, hash, page: BUILT_PAGE, crypto: true });
export const sentSigning = (run) => payloads(run.sent).filter((p) => typeof p.kind === 'string' && p.kind.startsWith('signing.'));
