// **The harness's word, signed** (#1065; Yuki, 2026-10-25). dc-core keeps no
// sender for an update, so on a group's card any member could post what the
// harness posts: facts with rows of their own, a `replaced`, a refusal. The
// harness signs everything it posts with the identity key this card was built
// with (IDENTITY_PK), over this card's own id (CARD_ID), a counter `n` and the
// payload in the one form both write (`canonSigned`; the harness's
// `vilago_board::signed_message`). This card takes from the harness only what
// verifies, and from anyone else only its own kinds of send.
//
// A card built with no key takes every update, as before: there is nothing to
// check against, and only a harness that could not sign builds one.
const UPDATE_DOMAIN = "vilago board update 1\n";
// **What this card sends** (the kinds below), which its other devices, or a
// group's members, send back: taken unsigned, as before. Each is a `kind`
// with no `type`: a `type` would carry it past the `kind` branches to one of
// the harness's (`{kind: "schedule.delete", type: "facts"}`). Every `type` the
// card sends is an ask or a tap nothing here reads back, so none is taken
// unsigned. The harness writes this list from its kinds table
// (`vilago_board::kinds`, #1643), and `53-wire.test.mjs` holds it to the
// kinds the page writes.
const OWN_KINDS = new Set(/*KINDS*/["agentconfig.apply","agentconfig.ask_facts","agentconfig.ask_job","agentconfig.ask_models","agentconfig.ask_picture","agentconfig.ask_removal","agentconfig.ask_soul","agentconfig.ask_speeds","agentconfig.color","agentconfig.create","agentconfig.icon","agentconfig.job_set","agentconfig.pause","agentconfig.prefs","agentconfig.remove","agentconfig.resume","agentconfig.soul_set","approval.decide","claude.start","codex.start","handoff.request","handoff.submit","keycard.list_models","connection.disconnect","connection.main","pebble.agent","pebble.connect","pebble.disconnect","pebble.renew","site.uses","mail.drafts","schedule.delete","schedule.edit","watch.pause","watch.resume","watch.stop","watch.change","watch.undo","watch.day","watch.skipped","invite.request","visitor.make","signing.make","signing.forget","signing.ask_again","ponto.agents","ponto.connect","ponto.connect_cancel","ponto.approve_tools","ponto.accept_move","ponto.dismiss","ponto.registry","ponto.revert","ponto.rules","ponto.ssh_link","ponto.ssh_rules","ponto.ssh_scan","ponto.ssh_unlink","ponto.unlink","ponto.update","ponto.sign_in","ponto.paste","ponto.probe"]/*KINDS_END*/);
const HARNESS_KINDS = /*HARNESS_KINDS*/[]/*HARNESS_KINDS_END*/;
// **What replaces what came before** (deploy, reviewing the plan): the
// board's facts -- with `replaced` and the version stamp -- and the Agent
// Config facts. Only one newer than the newest taken is taken. Anything else
// signed is taken once, by its `n`, whatever order it came in: an answer
// that arrives behind a later facts is still an answer.
//
// One key for every Agent Config facts: the harness builds them in one place
// (agentcard.rs), always `live` (#803). A `live: false` is an old harness's,
// which no card of this version is sent.
function newestOnly(p) {
  return p.type === "facts" ? "facts" : p.kind === "agentconfig.facts" ? "agentconfig.facts" : "";
}
let NEWEST = {};
let SEEN = new Set();
// The `n`s kept with the history. A card is renewed at 2,000 updates, but
// only once it is quiet, so a busy one can pass this (#1247's review).
let SEEN_MAX = 4000;
// **The highest `n` let go from SEEN** (#1247's review): an update at or
// below it is refused, as one seen would be, rather than taken again once it
// has been forgotten. An answer that late is a reorder no relay makes.
let SEEN_FLOOR = 0;
// **The payload as both write it** (#1065): JSON with no spaces, keys sorted
// by UTF-16 unit (as `sort` sorts), strings as `JSON.stringify` writes them,
// `skip` left out at the top. Integers within 2^53 only: the harness signs no
// other number, so a payload with one is nobody's it checks.
function canonSigned(v, skip) {
  if (typeof v === "number") {
    if (!Number.isSafeInteger(v)) throw new Error("no canonical form");
    return String(v);
  }
  if (v === null || typeof v !== "object") return JSON.stringify(v);
  if (Array.isArray(v)) return "[" + v.map((x) => canonSigned(x)).join(",") + "]";
  return "{" + Object.keys(v).filter((k) => k !== skip).sort()
    .map((k) => JSON.stringify(k) + ":" + canonSigned(v[k])).join(",") + "}";
}
const IDENTITY_KEY = (() => {
  if (!IDENTITY_PK) return null;
  try {
    const k = KeyCard.b64decode(IDENTITY_PK);
    return k.length === 32 ? k : null;
  } catch (e) {
    return null;
  }
})();
// WebKitGTK's Ed25519 can reject messages near 64 KiB or abort inside
// libgcrypt (#2277). The one-byte self-check cannot detect this limit.
// Keep large checks off the UI thread on Chromium and Apple WebKit.
// WebKitGTK also says AppleWebKit, so require an Apple platform too.
const WEBCRYPTO_MAX = 60000;
const LARGE_WEBCRYPTO = (() => {
  try {
    const ua = navigator.userAgent;
    return typeof ua === "string" && (ua.includes("Chrome/") ||
      (ua.includes("AppleWebKit") && /\b(iPhone|iPad|Macintosh)\b/.test(ua)));
  } catch (e) {
    return false;
  }
})();
let LARGE_NACL = 0;
// #2277. Import alone doesn't tell us whether verification works. Check
// RFC 8032 §7.1 test 2 and a different message before using this engine
// for any updates. Both paths still check the card's own identity key.
let CHECKS_WITH = IDENTITY_KEY ? "tweetnacl" : "";
async function checkedKey(subtle) {
  const load = key => subtle.importKey("raw", key, "Ed25519", false, ["verify"]);
  try {
    const key = await load(IDENTITY_KEY);
    const test = await load(KeyCard.b64decode("PUAXw+hDiVqStwqnTRt+vJyYLM8uxJaMwM1V8Sr0Zgw="));
    const sig = KeyCard.b64decode("kqAJqfDUyrhyDoILX2QlQKKye1QWUD+Ps3YiI+vbadoIWsHkPhWZbkWPNhPQ8R2MOHsurrQwKu6wDSkWErsMAA==");
    const verify = byte => subtle.verify("Ed25519", test, sig, Uint8Array.of(byte));
    CHECKS_WITH = "webcrypto-refused";
    if (await verify(0x72) === true && await verify(0x73) === false) {
      CHECKS_WITH = LARGE_WEBCRYPTO ? "webcrypto" : "webcrypto-capped";
      return key;
    }
  } catch (e) {
    // Import unsupported, or a check threw. Use tweetnacl in either case.
  }
  return null;
}
const SUBTLE_KEY = (() => {
  try {
    if (IDENTITY_KEY && typeof crypto === "object" && crypto && crypto.subtle) return checkedKey(crypto.subtle);
  } catch (e) {}
  return null;
})();
// **S below the order of Ed25519's group** (RFC 8032, 5.1.7; #2221's
// review): tweetnacl takes S + L as it takes S, so one signature could be
// written two ways, while WebCrypto refuses S ≥ L. `s` is the signature's 64
// bytes, S its last 32, little-endian.
const ED25519_L = [0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde, 0x14,
  0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10];
function sBelowOrder(s) {
  for (let i = 31; i >= 0; i--) if (s[32 + i] !== ED25519_L[i]) return s[32 + i] < ED25519_L[i];
  return false;
}
function naclSays(msg, s) {
  if (msg.byteLength > WEBCRYPTO_MAX) LARGE_NACL++;
  if (!sBelowOrder(s)) return false;
  try {
    return nacl.sign.detached.verify(msg, s, IDENTITY_KEY);
  } catch (e) {
    return false;
  }
}
// Whether `p` is signed by the harness for this card: true or false, or a
// promise of one where WebCrypto checks.
//
// **A forged signature costs one check** (#1247's review): 0.23 ms, or 64 ms
// where tweetnacl checks. dc-core keeps no sender, so there is nobody to slow
// down; a member posting forgeries could as well have posted anything before
// this, and the queue decides a batch's facts with one check each way.
function signedHere(p) {
  const sig = p.sig;
  if (!IDENTITY_KEY || !sig || typeof sig !== "object" || !Number.isSafeInteger(sig.n) || sig.n < 0 ||
    typeof sig.s !== "string") return false;
  const msg = signedBytes(p);
  let s;
  try {
    s = KeyCard.b64decode(sig.s);
  } catch (e) {
    return false;
  }
  if (!msg || s.length !== 64) return false;
  if (!SUBTLE_KEY || (!LARGE_WEBCRYPTO && msg.byteLength > WEBCRYPTO_MAX)) return naclSays(msg, s);
  return SUBTLE_KEY.then((k) => (k ? crypto.subtle.verify("Ed25519", k, s, msg) : naclSays(msg, s)));
}
// What the harness signed for `p`: the domain, this card's id, `n` and the
// payload's one form. Null for one with no such form.
function signedBytes(p) {
  try {
    return Uint8Array.from(new TextEncoder().encode(UPDATE_DOMAIN + CARD_ID + "\n" + p.sig.n + "\n" + canonSigned(p, "sig")));
  } catch (e) {
    return null;
  }
}
// **May this update be taken?** Signed, if it verifies; unsigned, if it is
// one of this card's own kinds of send.
// Count the verdicts actually sought, including the candidates checked
// newest-first. A superseded item was dequeued without failing anything.
function verdict(p) {
  const c = streamCounts(p);
  const v = checkUpdate(p);
  if (!c) return v;
  const record = ok => {
    c.checked++;
    if (ok !== true) c.failed++;
    return ok;
  };
  return v && typeof v.then === "function" ? v.then(record, () => record(false)) : record(v);
}
function checkUpdate(p) {
  if (!IDENTITY_PK) return true;
  if (!p || typeof p !== "object") return false;
  if ("sig" in p) return signedHere(p);
  return typeof p.kind === "string" && OWN_KINDS.has(p.kind) && !("type" in p);
}
// A verified update's `n`, against what was taken (deploy, reviewing the
// plan): a facts no newer than the newest is old, and a signed update seen
// before is one a member posted again.
function fresh(p) {
  const n = p.sig.n;
  const k = newestOnly(p);
  if (k) {
    if (n <= (NEWEST[k] || 0)) return false;
    NEWEST[k] = n;
    return true;
  }
  if (n <= SEEN_FLOOR || SEEN.has(n) || (LET_GO.has(n) && LET_GO.get(n).has(sigMark(p)))) return false;
  SEEN.add(n);
  if (SEEN.size > SEEN_MAX) {
    const gone = SEEN.values().next().value;
    SEEN.delete(gone);
    SEEN_FLOOR = Math.max(SEEN_FLOOR, gone);
  }
  return true;
}
// The newest-only key of a signed `p`, or "" (#1247's review: the Agent
// Config facts are decided as the board's are).
function signedNewest(p) {
  return !!p && typeof p === "object" && !!p.sig && typeof p.sig === "object" ? newestOnly(p) : "";
}
// **What a later one of the same kind replaces, by which field** (#2221): a
// Job, a provider's models, a picture and an apply's result each replace
// what the card read of the one before, for that agent, provider or sha.
// The kept copy trims Jobs and model lists to the newest the same way
// (`trimmed`'s NEWEST_BY) and keeps every picture and apply result, of which
// the card reads only the newest. Queued together, they are
// decided as the facts are: the newest that verifies is taken, and the rest
// let go, never applied. Its `n` is taken once, as any answer's is.
const REPLACED_BY = {
  "agentconfig.job": "agent",
  "agentconfig.models": "provider",
  "agentconfig.picture_is": "sha",
  "agentconfig.result": "agent",
};
// The key a signed `p` is decided by among those queued with it, or "" for
// one checked on its own.
function decidedBy(p) {
  // A retirement is final even if a full is delivered in the same batch.
  if (p && (isPatch(p) || (p.type === "facts" && p.replaced === true))) return "";
  const k = signedNewest(p);
  if (k || !p || typeof p !== "object" || !p.sig || typeof p.sig !== "object") return k;
  const by = REPLACED_BY[p.kind];
  return by && typeof p[by] === "string" ? p.kind + "\n" + p[by] : "";
}
// **Each update checked, then taken, in the order it came.** On a card with a
// key, what arrives together -- a replay -- is queued and checked after it.
//
// **In slices** (#2221): about SLICE_MS of checking, then the page's turn,
// so it paints and says how far it has got. Where tweetnacl checks, one
// check is a slice. Parla hands the history over at once. Without
// WebCrypto one loop over all of it held the page on "waiting for the
// harness…" for as long as that took.
//
// INBOX[HEAD] is the next to take, and those before it are done: an index,
// not `shift`, and each key's queued updates in QUEUED_BY, not found by
// filtering the whole queue for each, which made a long replay O(n²). Each
// entry is `{u, k, decided}`: the update, its `decidedBy` key, and its
// verdict once a decision has given it one.
const INBOX = [];
let HEAD = 0;
const QUEUED_BY = new Map();
let PUMP_DUE = false;
// "check" while a WebCrypto check is out, "slice" while the next slice waits
// its turn: either way that one goes on, and no other (PUMP_TURN).
let PUMP_WAIT = "";
let PUMP_TURN = 0;
let DRAINED = [];
// `let`, so the tests' harness checks a whole queue at once (`loadCard`).
let SLICE_MS = 50;
// When the slice under way ends. A check's answer goes on in the same
// slice, not a new one: where WebCrypto is there but has no Ed25519, every
// check is tweetnacl's inside a promise, and a fresh slice for each would
// chain them all in microtasks, and never yield.
let SLICE_UNTIL = 0;
// How many updates came since the card opened, and how many of them are
// taken or let go (#2221): what the waiting line says.
// Listener traffic only. Reopening a saved copy does not deliver it again.
const counts = () => ({ arrived: 0, checked: 0, failed: 0, accepted: 0 });
const BOARD_COUNTS = counts();
const CONFIG_COUNTS = counts();
function streamCounts(p) {
  return p && (boardPart(p) ? BOARD_COUNTS : p.kind === "agentconfig.facts" ? CONFIG_COUNTS : null);
}
let ARRIVED = 0;
let CHECKED = 0;
function queued() {
  return INBOX.length - HEAD;
}
// Milliseconds, as finely as the page can tell.
function clock() {
  return typeof performance === "object" && performance && typeof performance.now === "function" ? performance.now() : Date.now();
}
// **The facts queued together are decided together** (deploy, reviewing the
// plan and the drain): most of a long card's updates are facts -- the
// board's, and on a seat card the Agent Config's -- only the newest is shown,
// and where tweetnacl checks each is 64 ms or more. So each key's are
// checked from the highest `n` down, and the first that verifies -- and, for
// the facts, is newer than the newest taken -- is taken; every other is let
// go, never applied. A forged one behind a real one costs one failed check,
// and a real one a member posts again loses to the newer. DECIDING is the
// decision under way, one check a step, so a run of forgeries is sliced too.
let DECIDING = null;
function decideStep(k) {
  if (!DECIDING) {
    const group = QUEUED_BY.get(k) || [];
    QUEUED_BY.delete(k);
    const nOf = (e) => (Number.isSafeInteger(e.u.payload.sig.n) ? e.u.payload.sig.n : -1);
    DECIDING = { group, nOf, i: 0, newest: k === newestOnly(group[0].u.payload), byN: group.slice().sort((a, b) => nOf(b) - nOf(a)) };
  }
  const d = DECIDING;
  const settle = (winner) => {
    if (winner && k === "facts") FULL_AHEAD = d.nOf(winner);
    for (const e of d.group) {
      e.decided = e === winner;
      // An older Job, models, picture or result: refused if posted again,
      // as it was when every one was checked. The facts' NEWEST does that
      // for theirs.
      if (!e.decided && !d.newest) letGo(e.u.payload);
    }
    DECIDING = null;
  };
  if (d.i >= d.byN.length) return settle(null);
  const e = d.byN[d.i];
  // No newer than the newest taken: neither is any after it.
  if (d.newest && d.nOf(e) <= (NEWEST[k] || 0)) return settle(null);
  d.i += 1;
  const v = verdict(e.u.payload);
  if (v && typeof v.then === "function") return v.then((ok) => ok === true, () => false).then((ok) => { if (ok) settle(e); });
  if (v === true) settle(e);
}
// **What a replay lets go unread is let go unchecked** (#2221): an update
// `applyUpdate` would drop as things stand (`dropsUnread`) -- an old page,
// a refusal nothing waits for, an answer of whom to give to before any
// facts -- costs no check. Neither does an older Job, model list, picture or
// apply result that loses to a newer one queued with it.
//
// LET_GO keeps, for each one's `n`, a mark of all it is: the first 16 bytes
// of the SHA-512 of what the harness would have signed and its signature's
// 64 bytes (`sigMark`), decoded, so the same signature written another way
// in base64 makes the same mark, and one with S + L doesn't verify
// (`naclSays`). So the same update posted again is refused once it verifies,
// as one taken would be (`fresh`); while a forgery let go with an `n` the
// harness has yet to use, or with a real signature on another payload,
// keeps nothing out: its mark is another, and an `n`'s marks are added to,
// never replaced. As many marks as SEEN keeps `n`s, the oldest `n` going
// first: unchecked, they raise no floor, which a forgery's `n` could set.
const LET_GO = new Map();
let LET_GO_MARKS = 0;
function sigMark(p) {
  const msg = signedBytes(p);
  let sig;
  try {
    sig = KeyCard.b64decode(p.sig.s);
  } catch (e) {
    return "";
  }
  if (!msg || sig.length !== 64) return "";
  const both = new Uint8Array(msg.length + sig.length);
  both.set(msg);
  both.set(sig, msg.length);
  return Array.from(nacl.hash(both).subarray(0, 16), (b) => (b < 16 ? "0" : "") + b.toString(16)).join("");
}
function letGo(p) {
  const sig = p.sig;
  if (!sig || typeof sig !== "object" || !Number.isSafeInteger(sig.n) || typeof sig.s !== "string") return;
  const mark = sigMark(p);
  if (!mark) return;
  if (!LET_GO.has(sig.n)) LET_GO.set(sig.n, new Set());
  const marks = LET_GO.get(sig.n);
  if (marks.has(mark)) return;
  marks.add(mark);
  LET_GO_MARKS += 1;
  while (LET_GO_MARKS > SEEN_MAX && LET_GO.size) {
    const [n, gone] = LET_GO.entries().next().value;
    LET_GO.delete(n);
    LET_GO_MARKS -= gone.size;
  }
}
// One step of the queue: a check toward a decision, or the next update
// taken or let go. A promise where WebCrypto checks.
function step() {
  const e = INBOX[HEAD];
  const p = e.u && e.u.payload;
  if (isPatch(p)) {
    // Decide even a single later full first. Only a verified winner
    // may make a whole prefix of the replay unnecessary.
    if (DECIDING || QUEUED_BY.has("facts")) return decideStep("facts");
    if (!SEAT || !IDENTITY_KEY || OUTDATED || "kind" in p || !p.sig ||
        p.base < Math.max(FULL_AHEAD, NEWEST.facts || 0)) return next(false);
  }
  if (e.decided === undefined && !DECIDING && IDENTITY_PK && p && typeof p === "object" && "sig" in p && dropsUnread(p)) {
    unqueue(e);
    letGo(p);
    return next(false);
  }
  if (e.k && e.decided === undefined) {
    const group = QUEUED_BY.get(e.k);
    if (DECIDING || (group && group.length > 1)) return decideStep(e.k);
    unqueue(e);
  }
  if (e.decided !== undefined) return next(e.decided);
  const v = verdict(p);
  if (v && typeof v.then === "function") return v.then((ok) => ok === true, () => false).then(next);
  return next(v === true);
}
// Out of its key's group, so no decision counts it.
function unqueue(e) {
  const group = e.k ? QUEUED_BY.get(e.k) : null;
  const i = group ? group.indexOf(e) : -1;
  if (i >= 0) group.splice(i, 1);
  if (group && !group.length) QUEUED_BY.delete(e.k);
}
// The head of the queue, done with: taken if `ok`, else let go.
function next(ok) {
  const e = dequeue();
  take(e.u, ok === true);
}
function dequeue() {
  const e = INBOX[HEAD];
  INBOX[HEAD] = undefined;
  HEAD += 1;
  if (HEAD === INBOX.length) {
    INBOX.length = 0;
    HEAD = 0;
  }
  CHECKED += 1;
  return e;
}
// **The queue, a slice at a time.** `pump(Infinity)` checks all of it at
// once, as the card did before slices: the tests' way of reading the page
// once everything has arrived (`loadCard`), past a slice's turn but never
// past a check that is out.
function pump(budget) {
  if (PUMP_WAIT === "check" || (PUMP_WAIT === "slice" && budget !== Infinity)) return;
  PUMP_WAIT = "";
  PUMP_DUE = true;
  if (!SLICE_UNTIL) SLICE_UNTIL = clock() + SLICE_MS;
  const until = budget === Infinity ? Infinity : SLICE_UNTIL;
  let was = CHECKED;
  try {
    while (queued()) {
      if (clock() >= until) return later("slice", new Promise((r) => setTimeout(r, 0)));
      was = CHECKED;
      const r = step();
      if (r && typeof r.then === "function") return later("check", r);
    }
  } catch (e) {
    // The update that threw is let go, if it is still at the head, and any
    // decision it was in with it; the rest still go on, and the error is
    // seen (STARTUP, before the board has drawn).
    if (CHECKED === was && queued()) {
      if (DECIDING) for (const x of DECIDING.group) if (x.decided === undefined) x.decided = false;
      DECIDING = null;
      unqueue(dequeue());
    }
    later("slice", new Promise((r) => setTimeout(r, 0)));
    throw e;
  }
  PUMP_DUE = false;
  PUMP_TURN += 1;
  SLICE_UNTIL = 0;
  sayProgress();
  reportRecovery();
  repairBoard();
  const waiters = DRAINED;
  DRAINED = [];
  for (const f of waiters) f();
}
function later(what, p) {
  PUMP_WAIT = what;
  const turn = ++PUMP_TURN;
  sayProgress();
  const go = () => {
    if (turn !== PUMP_TURN) return;
    PUMP_WAIT = "";
    // The page has had its turn: a new slice.
    if (what === "slice") SLICE_UNTIL = 0;
    pump();
  };
  p.then(go, (e) => {
    go();
    throw e;
  });
}
// Resolved once every update that has arrived is taken or let go.
function drained() {
  return PUMP_DUE || queued() ? new Promise((r) => DRAINED.push(r)) : Promise.resolve();
}
// #2272. A patch changes one complete board into another. Build in
// isolation: a bad last operation must not change a row or spend an n.
const isPatch = p => p && p.type === "factsDelta";
const boardPart = p => p.type === "facts" || isPatch(p);
const recordOf = x => !!x && typeof x === "object" && !Array.isArray(x);
const rowId = id => typeof id === "string" && id.length > 0;
const patchRow = r => recordOf(r) && rowId(r.id);
function patchShape(p) {
  if (p.v !== 1 || !Number.isSafeInteger(p.base) || p.base <= 0 || p.base >= p.sig.n ||
      !Object.keys(p).every(k => ["type","v","sig","base","rows","order","remove","set","unset"].includes(k)) ||
      !["rows","order","remove","unset"].every(k => !(k in p) || Array.isArray(p[k])) ||
      ("set" in p && !recordOf(p.set))) return false;
  const safe = k => rowId(k) && !(k in {}) && !["type","kind","rows","sig","v","replaced","_sent"].includes(k);
  const fields = p.set || {}, keys = [...Object.keys(fields), ...(p.unset || [])];
  if (!keys.every(safe) || new Set(keys).size !== keys.length) return false;
  if (fields.people && (!recordOf(fields.people) || !Object.values(fields.people).every(Array.isArray))) return false;
  if (fields.counts && !recordOf(fields.counts)) return false;
  if (!((p.rows || []).every(patchRow) && (p.remove || []).every(rowId))) return false;
  const ids = [...(p.remove || []), ...(p.rows || []).map(r => r.id)];
  if (new Set(ids).size !== ids.length) return false;
  if (p.order) return p.order.every(rowId) && new Set(p.order).size === p.order.length;
  return !(p.remove && p.remove.length) && keys.length + ids.length > 0;
}
function patched(view, p) {
  if (!view || !Array.isArray(view.rows)) return null;
  const next = { ...view, ...p.set };
  delete next.sig;
  for (const k of p.unset || []) {
    if (!(k in next)) return null;
    delete next[k];
  }
  const rows = new Map();
  for (const r of view.rows) {
    if (!patchRow(r) || rows.has(r.id)) return null;
    rows.set(r.id, r);
  }
  for (const id of p.remove || []) if (!rows.delete(id)) return null;
  for (const r of p.rows || []) {
    if (!p.order && !rows.has(r.id)) return null;
    rows.set(r.id, r);
  }
  if (p.order) {
    if (p.order.length !== rows.size || !p.order.every(id => rows.has(id))) return null;
    next.rows = p.order.map(id => rows.get(id));
  } else next.rows = [...rows.values()];
  return next;
}

// Only the sender's last 31 changes can follow a full. A later full
// supersedes every older branch, even during a reordered replay.
const WAITING_BOARD = new Map();
let BOARD_VIEW = null;
let FULL_AHEAD = 0;
let MISSED_BOARD = 0;
let REPAIR_DUE = false;
let REPAIRS = 0;
let LAST_REPAIR = 0;
function boardGap() {
  return !OUTDATED && (WAITING_BOARD.size > 0 || MISSED_BOARD > (NEWEST.facts || 0));
}
function boardWarning(p) {
  const words = [boardGap() ? "Catching up…" : "", p && p.warn].filter(Boolean).join(" ");
  showView(document.getElementById("warnbox"), words ? html`<div class="warn">${words}</div>` : null);
}
// Wait for the rest of a live batch. The initial open already asks
// for a full when replay ends with a hole. Bound retries even offline.
function repairBoard() {
  if (!boardGap()) {
    REPAIRS = 0;
    return;
  }
  if (!REPLAYED || !SEAT || (BOARD_SEEN && !STANDING) || REPAIR_DUE || REPAIRS >= 3) return;
  REPAIR_DUE = true;
  setTimeout(() => {
    drained().then(() => {
      REPAIR_DUE = false;
      if (REPLAYED && boardGap()) {
        ASKED.delete("repair");
        askOpened("repair");
        repairBoard();
      }
    });
  }, Math.max(2000, LAST_REPAIR + 30000 - Date.now()));
}
function followBoard() {
  for (const base of WAITING_BOARD.keys()) {
    if (base < NEWEST.facts || OUTDATED) WAITING_BOARD.delete(base);
  }
  while (WAITING_BOARD.has(NEWEST.facts)) {
    const u = WAITING_BOARD.get(NEWEST.facts);
    WAITING_BOARD.delete(NEWEST.facts);
    const next = patched(BOARD_VIEW, u.payload);
    if (!next) break;
    applyUpdate({ payload: next, serial: u.serial });
    BOARD_VIEW = next;
    NEWEST.facts = u.payload.sig.n;
    BOARD_COUNTS.accepted++;
    // Keep the original signed update, in dependency order. Its serial
    // can be older than the full or predecessor that unlocked it.
    HISTORY.updates.push({ serial: u.serial, payload: JSON.parse(JSON.stringify(u.payload)) });
    saveSoon();
    for (const base of WAITING_BOARD.keys()) if (base < NEWEST.facts) WAITING_BOARD.delete(base);
  }
  if (!OUTDATED) boardWarning(BOARD_VIEW);
}
function takePatch(u, ok) {
  const p = u.payload;
  if (!OUTDATED && ok && SEAT && IDENTITY_KEY && CARD_ID && patchShape(p) &&
      p.base >= (NEWEST.facts || 0) && !WAITING_BOARD.has(p.base)) {
    if (WAITING_BOARD.size >= 31 && p.base !== NEWEST.facts) {
      MISSED_BOARD = Math.max(MISSED_BOARD, p.sig.n);
    } else {
      WAITING_BOARD.set(p.base, u);
    }
    followBoard();
  }
  if (!OUTDATED) keep(u, false);
}
function take(u, ok) {
  const p = u && u.payload;
  if (isPatch(p)) return takePatch(u, ok);
  if (OUTDATED && (REPLACED_TOLD || !p || p.type !== "facts" || p.replaced !== true)) return;
  if (ok && IDENTITY_PK && p && p.sig) ok = fresh(p);
  // Keep what froze the card. Only a confirmed replacement can supersede
  // "on its way" (#1797). Save it too, or the next frame can save its
  // sequence number alongside the old screen and skip it on reopen (#2272).
  const frozen = OUTDATED, replaced = REPLACED_TOLD;
  if (ok) {
    const previous = ACS.facts;
    applyUpdate(u);
    if (!OUTDATED && p) {
      if (p.type === "facts" && BOARD_SEEN) BOARD_COUNTS.accepted++;
      if (p.kind === "agentconfig.facts" && ACS.facts !== previous) CONFIG_COUNTS.accepted++;
    }
  }
  if (!frozen || (!replaced && REPLACED_TOLD)) keep(u, ok);
  if (ok && p && p.type === "facts") {
    BOARD_VIEW = p;
    followBoard();
  }
}

// **The card's history, kept** (#1042): a trimmed copy of the updates that
// still matter and the last serial applied, in this card's own storage, so
// an open folds the copy and asks dc-core only for what is newer. No copy, a
// bad one or no storage: everything, from 0, as before.
const HISTORY_KEY = "vilago.board.history";
const HISTORY_MAX = 2000000;
let HISTORY = { v: 1, card: MY_V, serial: 0, updates: [] };
// The card's own storage is private to the already checked copy. Bind
// the cursor, the guards and the chain in one corruption check. It is
// never an authenticator for incoming updates.
function copyMark(s) {
  let n = 2166136261;
  for (let i = 0; i < s.length; i++) n = Math.imul(n ^ s.charCodeAt(i), 16777619);
  return n;
}
function encoded(h) {
  const s = JSON.stringify(h);
  return s.slice(0, -1) + ',"mark":' + copyMark(CARD_ID + IDENTITY_PK + s) + "}";
}
function validMark(h) {
  const mark = h.mark;
  delete h.mark;
  return mark === copyMark(CARD_ID + IDENTITY_PK + JSON.stringify(h));
}
function checkedCopy(h) {
  if (!validMark(h)) return false;
  let view = null, revision = 0;
  for (const { serial, payload: p } of h.updates) {
    if (!Number.isSafeInteger(serial) || serial <= 0 || serial > h.serial) return false;
    if (!boardPart(p)) continue;
    if (isPatch(p)) {
      if (!IDENTITY_KEY || !SEAT || !view || p.base !== revision || !patchShape(p)) return false;
      view = patched(view, p);
      if (!view) return false;
    } else {
      if (view) return false;
      view = p;
    }
    if (IDENTITY_PK) revision = p.sig.n;
  }
  if (revision !== (h.newest.facts || 0)) return false;
  BOARD_VIEW = view;
  return true;
}
function loadHistory() {
  try {
    const h = JSON.parse(localStorage.getItem(HISTORY_KEY) || "null");
    // Each update a {serial, payload}: a broken one would throw before
    // anything else is asked for, on every open.
    const whole = (x) => x && typeof x === "object" && typeof x.serial === "number" && x.payload && typeof x.payload === "object";
    // And what it sent that the facts didn't carry yet (#1095), if any.
    const sent = (x) => x && typeof x === "object" && typeof x.at === "number" && x.p && typeof x.p === "object" &&
      (x.p.type === "add" ? typeof x.key === "string" && Array.isArray(x.before)
        : typeof x.k === "string" ? typeof x.base === "string" && typeof x.target === "string" && Array.isArray(x.mids)
        : [x.need, x.from, x.nth].every(Number.isInteger));
    // And the signed `n`s it has taken (#1065).
    const ns = (x) => x === undefined || (Array.isArray(x) && x.every(Number.isSafeInteger));
    const newest = (x) => x === undefined || (x && typeof x === "object" && Object.values(x).every(Number.isSafeInteger));
    const floor = (x) => x === undefined || Number.isSafeInteger(x);
    // And what it let go unchecked, each `n` with its marks (#2221).
    const letGo = (x) => x === undefined || (Array.isArray(x) && x.every((e) => Array.isArray(e) && e.length === 2 &&
      Number.isSafeInteger(e[0]) && Array.isArray(e[1]) && e[1].every((m) => typeof m === "string")));
    if (h && h.v === 1 && h.card === MY_V && Number.isInteger(h.serial) && Array.isArray(h.updates) && h.updates.every(whole) &&
      (h.pending === undefined || (Array.isArray(h.pending) && h.pending.every(sent))) && ns(h.seen) && newest(h.newest) && floor(h.seenFloor) &&
      letGo(h.letGo) && checkedCopy(h)) return h;
    localStorage.removeItem(HISTORY_KEY);
  } catch (e) {
    // No storage, or nothing readable in it: a full replay.
  }
  return null;
}
let SAVE_QUEUED = false;
function saveHistory() {
  SAVE_QUEUED = false;
  try {
    if (boardGap()) {
      // A tap can still be made on the last good view. Save only its
      // local overlay against the previous checkpoint, never a new cursor.
      const old = JSON.parse(localStorage.getItem(HISTORY_KEY) || "null");
      if (old && !validMark(old)) return localStorage.removeItem(HISTORY_KEY);
      if (JSON.stringify(old && old.pending || []) === JSON.stringify(PENDING)) return;
      const checkpoint = old || { v: 1, card: MY_V, serial: 0, updates: [], newest: {} };
      const s = encoded({ ...checkpoint, pending: PENDING });
      if (s.length > HISTORY_MAX) localStorage.removeItem(HISTORY_KEY);
      else localStorage.setItem(HISTORY_KEY, s);
      return;
    }
    const whole = () => encoded({ ...HISTORY, pending: PENDING, seen: [...SEEN], newest: NEWEST, seenFloor: SEEN_FLOOR, letGo: [...LET_GO].map(([n, marks]) => [n, [...marks]]) });
    const required = x => newestOnly(x.payload) || isPatch(x.payload);
    let s = whole();
    // **Over the cap, the oldest updates go** (D5 on #1540), the facts
    // never, until it fits beside the drafts and flows this storage also
    // holds: the copy keeps its facts and what it has seen. Dropped whole, it
    // was dropped on every save after, and every open checked every signed
    // update again.
    while (s.length > HISTORY_MAX && HISTORY.updates.some(x => !required(x))) {
      let over = s.length - HISTORY_MAX;
      HISTORY.updates = HISTORY.updates.filter((x) => {
        if (over <= 0 || required(x)) return true;
        over -= JSON.stringify(x).length + 1;
        return false;
      });
      s = whole();
    }
    // Facts alone that big: nothing kept.
    if (s.length > HISTORY_MAX) localStorage.removeItem(HISTORY_KEY);
    else localStorage.setItem(HISTORY_KEY, s);
  } catch (e) {
    // A failed write must not leave an older cursor in use.
    try { localStorage.removeItem(HISTORY_KEY); } catch (blocked) {}
  }
}
// **What of the history still matters** (#1042, the spec's table): the
// newest board facts; the newest Agent Config facts, and the newest live
// one, which is the one the fold draws; the newest picture per sha; every
// other kind whole. A page, a giving answer, a refusal and this card's own
// taps and pings are read again by nothing a reopened card shows -- and a
// refusal's fold reads whose it is from facts the copy may have dropped.
function trimmed(list, u) {
  const p = u.payload || {};
  if (typeof p.kind === "string") {
    const by = NEWEST_BY[p.kind];
    if (p.kind === "agentconfig.facts") {
      const live = p.live !== false;
      list = list.filter((x) => x.payload.kind !== "agentconfig.facts" || (!live && x.payload.live !== false));
    } else if (p.kind === "agentconfig.picture_is") {
      list = list.filter((x) => !(x.payload.kind === "agentconfig.picture_is" && x.payload.sha === p.sha));
    } else if (by && typeof p[by] === "string") {
      list = list.filter((x) => !(x.payload.kind === p.kind && x.payload[by] === p[by]));
    }
    list = list.concat([u]);
    return SOUL_KINDS.has(p.kind) && typeof p.agent === "string" ? soulTrimmed(list, p.agent) : list;
  }
  if (p.type === "facts") return list.filter((x) => !boardPart(x.payload)).concat([u]);
  return list;
}
// **The newest of each, by agent or provider** (D5 on #1540): a model list
// is a provider's whole catalogue, a Job's details and an icon's picture can
// be long, and each replaces what the card read of the one before. The
// card's own Job and icon saves are read again by nothing; the newest of
// each is kept all the same.
const NEWEST_BY = {
  "agentconfig.models": "provider",
  "agentconfig.job": "agent",
  "agentconfig.job_set": "agent",
  "agentconfig.icon": "agent",
};
// **A soul's updates, the few the fold still reads** (D5 on #1540): each
// soul and each save of one carries up to 16,000 characters. Kept, for
// `agent`: its newest `soul`, newest `soul_set` and newest `soul_saved`, and
// the save that last changed its soul with the set it saved -- which fold to
// what every one of them does.
const SOUL_KINDS = new Set(["agentconfig.soul", "agentconfig.soul_set", "agentconfig.soul_saved"]);
function soulTrimmed(list, agent) {
  const mine = (x) => SOUL_KINDS.has(x.payload.kind) && x.payload.agent === agent;
  let soul = null, set = null, saved = null, changed = null, changedSet = null;
  for (const x of list) {
    if (!mine(x)) continue;
    const q = x.payload;
    if (q.kind === "agentconfig.soul" && typeof q.text === "string") {
      soul = changed = x;
      changedSet = null;
    } else if (q.kind === "agentconfig.soul_set" && (typeof q.text === "string" || q.text === null)) {
      set = x;
    } else if (q.kind === "agentconfig.soul_saved") {
      saved = x;
      if (q.ok === true && set) {
        changed = x;
        changedSet = set;
      }
    }
  }
  const kept = new Set([soul, set, saved, changed, changedSet]);
  return list.filter((x) => !mine(x) || kept.has(x));
}
// **Only what this card took is kept** (#1065): an update it let go still
// moves the serial on, so it is not asked for again, but kept, a forged facts
// would put the harness's newest out of the copy.
function keep(u, taken) {
  if (!u || typeof u.serial !== "number" || u.serial <= HISTORY.serial) return;
  if (!taken) {
    HISTORY.serial = u.serial;
    saveSoon();
    return;
  }
  // What arrived, not the live objects the card goes on to change.
  let payload;
  try {
    payload = JSON.parse(JSON.stringify(u.payload));
  } catch (e) {
    return;
  }
  HISTORY.serial = u.serial;
  // Keep the confirmed choice with the other facts. Replaying the tap
  // would put Setup back into "Saving your choice" on reopen (#2219).
  if (payload && payload.kind === "agentconfig.prefs" && payload.pictures_from) {
    saveSoon();
    return;
  }
  HISTORY.updates = trimmed(HISTORY.updates, { serial: u.serial, payload });
  saveSoon();
}
function saveSoon() {
  if (!SAVE_QUEUED && typeof requestAnimationFrame === "function") {
    SAVE_QUEUED = true;
    requestAnimationFrame(saveHistory);
  }
}
function onUpdate(u) {
  const c = streamCounts(u && u.payload);
  if (c) c.arrived++;
  ARRIVED += 1;
  LAST_ARRIVAL = clock();
  // The last of a batch, by dc-core's `max_serial` (#2221).
  const last = !!u && typeof u.serial === "number" && typeof u.max_serial === "number" && u.serial >= u.max_serial;
  // **A history later than the quiet wait** (#2221): the replay was called
  // done with nothing come, and the first batch to come has more behind it
  // -- a Parla pull slower than QUIET_MS. It is the replay after all: read
  // as one until it is checked, then done again. The echo of the card's own
  // ask, with no `max_serial` or the last of its own, is no such batch.
  if (QUIET_CALLED && !BATCH_ENDED && !LATE_BATCH && !last && !!u && typeof u.max_serial === "number") {
    REPLAYED = false;
    LATE_BATCH = true;
    // A partial late pull can omit its last serial. Give it the same
    // quiet deadline as the first pull, then allow Setup to ask.
    afterQuiet(() => !LATE_BATCH, finishLateBatch);
    // The pull may contain replies to asks sent after the quiet wait.
    // Never trust replayed replies. Let the page still in view ask afresh.
    // Keep an answered link marked until a snapshot supersedes its row.
    if (LINK_WAIT > 0 && !PAGES.has("linked")) LINK_WAIT = 0;
    NOTES_ASKED.clear();
    LEFT_WAIT.clear();
  }
  if (last) BATCH_ENDED = true;
  if (!IDENTITY_PK && !queued()) {
    // Nothing to check: taken as it comes, as before.
    CHECKED += 1;
    take(u, true);
  } else {
    const e = { u, k: IDENTITY_PK ? decidedBy(u && u.payload) : "", decided: undefined };
    INBOX.push(e);
    if (e.k) {
      const group = QUEUED_BY.get(e.k);
      if (group) group.push(e);
      else QUEUED_BY.set(e.k, [e]);
    }
    if (!PUMP_DUE) {
      PUMP_DUE = true;
      Promise.resolve().then(() => pump());
    }
  }
  if (LATE_BATCH && last) finishLateBatch();
  if (BATCH_WAIT && BATCH_ENDED) BATCH_WAIT();
}
// **Saying what the card is waiting for** (#2221). "waiting for the
// harness…" said for ever tells a person nothing: past WAIT_SAY_MS with no
// board, the card says how far its checking has got, or, with nothing left
// to check, that nothing came and what to try. A start-up error is said
// first (STARTUP). The Work tab says it in place of an empty board, and the
// Agents and Jobs tabs in place of their own wait.
const OPENED_AT = clock();
const WAIT_SAY_MS = 15000;
let PROGRESS_SAID = 0;
function counted(n) {
  return String(n).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
}
function missingUpdates(settings) {
  const c = settings ? CONFIG_COUNTS : BOARD_COUNTS;
  const kind = settings ? "settings" : "board";
  let text = settings ? "Your settings haven't reached this app yet." : "No board updates from your agents reached this app.";
  if (c.arrived) {
    text = counted(c.arrived) + " " + kind + " update" + (c.arrived === 1 ? "" : "s") + " reached this app. ";
    text += c.failed && c.checked === c.failed ? "The signature check failed." : "None could be used.";
  }
  if (settings ? ASK_FAILED : OPEN_FAILED) text += " This app couldn't send a request for your " + kind + ".";
  return text;
}
function waitingText() {
  if (STARTUP.error) return STARTUP.error;
  if (clock() - OPENED_AT < WAIT_SAY_MS) return "waiting for the harness…";
  if (queued()) return "Still checking " + counted(ARRIVED) + " updates (" + counted(CHECKED) + " done)…";
  return missingUpdates(BOARD_SEEN) + " If this stays, try Delta Chat.";
}
// Whether the Work tab says it: no board yet, and the replay still being
// checked, or a wait long enough to say so, or a start-up that failed.
function waitingShown() {
  return !BOARD_SEEN && (queued() > 0 || !!STARTUP.error || clock() - OPENED_AT >= WAIT_SAY_MS);
}
// The board or settings can arrive after 15 s. If the answer comes later, report
// recovery once, after all its checks. Never start another refresh here.
function reportRecovery() {
  if ((OPENED_EMPTY || FACTS_ASKS) && BOARD_SEEN && ACS.facts && clock() - OPENED_AT >= WAIT_SAY_MS) askOpened("report");
}
// Each slice, and the end of the queue, draws the line again while it
// shows, at most twice a second.
function sayProgress() {
  if (clock() - OPENED_AT < WAIT_SAY_MS || (BOARD_SEEN && (!SEAT || AGENTS))) return;
  if (queued() && clock() - PROGRESS_SAID < 500) return;
  PROGRESS_SAID = clock();
  scheduleRender();
}
setTimeout(() => {
  if (!BOARD_SEEN || (SEAT && !AGENTS)) scheduleRender();
  if (SEAT && ASKED.has("opened")) drained().then(() => {
    if (!BOARD_SEEN && !boardGap()) askOpened("retryBoard");
    else reportRecovery();
  });
}, WAIT_SAY_MS);
const SAVED = loadHistory();
if (SAVED) {
  // Drawn as they were, before the facts they're folded on (#1095).
  PENDING = SAVED.pending || [];
  PENDING_N = PENDING.reduce((n, e) => Math.max(n, Number(e.n) || 0), 0);
  delete SAVED.pending;
  // What it had taken, and so needs no check again: this card's own storage,
  // which nobody else writes (#1065). And what it let go unread (#2221).
  SEEN = new Set(SAVED.seen || []);
  NEWEST = { ...(SAVED.newest || {}) };
  SEEN_FLOOR = SAVED.seenFloor || 0;
  for (const [n, marks] of SAVED.letGo || []) {
    LET_GO.set(n, new Set(marks));
    LET_GO_MARKS += LET_GO.get(n).size;
  }
  delete SAVED.seen;
  delete SAVED.newest;
  delete SAVED.seenFloor;
  delete SAVED.letGo;
  HISTORY = SAVED;
  for (const e of PENDING) wakeUnsaved(e);
  restack();
  // Settle pending actions once, against the entire reconstructed view.
  for (const u of SAVED.updates) {
    if (!isPatch(u.payload)) applyUpdate(u.payload.type === "facts" ? { ...u, payload: JSON.parse(JSON.stringify(BOARD_VIEW)) } : u);
  }
}
// **When the replay is done** (#2221). The spec's promise resolves once the
// updates known when the listener was set have been handed over, and Delta
// Chat's does. Parla's resolves at once and hands the history over after,
// in one batch, so the promise alone called the replay done before it
// began: the asks went out first, and old answers were read as new ones. So
// it is done once the promise has resolved and what came with it is
// checked: what came before it resolved, as in Delta Chat; or else the
// first batch, to its last update by `max_serial`, or to QUIET_MS with
// nothing more, or nothing at all. An empty replay so waits QUIET_MS before
// its asks, in Delta Chat too: nothing tells the two apart.
const QUIET_MS = 1200;
let LAST_ARRIVAL = 0;
let BATCH_ENDED = false;
let BATCH_WAIT = null;
// Whether the replay was called done by the quiet wait with nothing come,
// and whether a late first batch is being read as the replay.
let QUIET_CALLED = false;
let LATE_BATCH = false;
let REPLAY_DONE = null;
function finishLateBatch() {
  LATE_BATCH = false;
  drained().then(() => REPLAY_DONE && REPLAY_DONE());
}
function afterQuiet(done, finish) {
  const look = () => {
    if (done()) return;
    const quiet = ARRIVED ? clock() - LAST_ARRIVAL : QUIET_MS;
    if (quiet < QUIET_MS) return setTimeout(look, QUIET_MS - quiet);
    finish();
  };
  setTimeout(look, QUIET_MS);
}
const ready = window.webxdc.setUpdateListener(onUpdate, SAVED ? SAVED.serial : 0);
if (ready && typeof ready.then === "function") {
  const replayed = () => {
    REPLAYED = true;
    REPLAY_DONE = replayed;
    // A page drawn during replay could not ask for its row or notes then.
    if (LINK_HASH || PAGE) scheduleRender();
    askFacts();
    // A late partial pull may have held the retry at the 15 s deadline.
    if (SEAT && !BOARD_SEEN && !boardGap() && ASKED.has("opened") && clock() - OPENED_AT >= WAIT_SAY_MS) askOpened("retryBoard");
    else askOpened();
    repairBoard();
    reportRecovery();
    // The device's zone, against the newest facts (#863): ZONE_REPORT sends
    // only while they differ. A client whose replay says nothing never gets
    // here, and reports nothing.
    if (ZONE_KNOWN) {
      window.vilagoZoneKnown = ZONE_KNOWN;
      if (window.vilagoZone) window.vilagoZone();
    }
  };
  // Once the replay is checked and taken (#1065); at once, as before, when
  // nothing is left to check.
  const checked = () => {
    if (!SUBTLE_KEY && !PUMP_DUE && !queued()) replayed();
    else Promise.resolve(SUBTLE_KEY).then(drained).then(replayed);
  };
  ready.then(() => {
    if (ARRIVED) return checked();
    let done = false;
    BATCH_WAIT = () => {
      if (done) return;
      done = true;
      BATCH_WAIT = null;
      checked();
    };
    // Nothing by now is nothing to wait for; a batch with no `max_serial`
    // is in once QUIET_MS passes with nothing more.
    afterQuiet(() => done, () => {
      if (!ARRIVED) QUIET_CALLED = true;
      BATCH_WAIT();
    });
  });
}
