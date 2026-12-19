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
const OWN_KINDS = new Set(/*KINDS*/["agentconfig.apply","agentconfig.ask_facts","agentconfig.ask_job","agentconfig.ask_models","agentconfig.ask_picture","agentconfig.ask_soul","agentconfig.ask_speeds","agentconfig.color","agentconfig.create","agentconfig.icon","agentconfig.job_set","agentconfig.prefs","agentconfig.soul_set","approval.decide","claude.start","codex.start","handoff.request","handoff.submit","keycard.list_models","connection.disconnect","connection.main","pebble.agent","pebble.connect","pebble.disconnect","pebble.renew","site.uses","mail.drafts","schedule.delete","schedule.edit","watch.pause","watch.resume","watch.stop","watch.change","watch.undo","watch.day","watch.skipped","invite.request","visitor.make","signing.make","signing.forget","signing.ask_again","ponto.agents","ponto.connect","ponto.connect_cancel","ponto.approve_tools","ponto.accept_move","ponto.dismiss","ponto.registry","ponto.revert","ponto.rules","ponto.ssh_link","ponto.ssh_rules","ponto.ssh_scan","ponto.ssh_unlink","ponto.unlink","ponto.update","ponto.sign_in","ponto.paste","ponto.probe"]/*KINDS_END*/);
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
// **WebCrypto's Ed25519 where the runtime has it** (MEASURED on home, Node
// 22: 0.23 ms a check, against 64 ms for the tweetnacl built in here, which a
// full replay of a long card would spend minutes on), the key imported once.
// It needs a secure context and a recent engine; where either is missing,
// `null`, and tweetnacl checks.
const SUBTLE_KEY = (() => {
  try {
    if (!IDENTITY_KEY || typeof crypto !== "object" || !crypto || !crypto.subtle) return null;
    return crypto.subtle.importKey("raw", IDENTITY_KEY, { name: "Ed25519" }, false, ["verify"]).catch(() => null);
  } catch (e) {
    return null;
  }
})();
let CHECKS_WITH = IDENTITY_KEY ? "tweetnacl" : "";
if (SUBTLE_KEY) SUBTLE_KEY.then((k) => { if (k) CHECKS_WITH = "webcrypto"; });
function naclSays(msg, s) {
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
  let msg;
  let s;
  try {
    msg = Uint8Array.from(new TextEncoder().encode(UPDATE_DOMAIN + CARD_ID + "\n" + sig.n + "\n" + canonSigned(p, "sig")));
    s = KeyCard.b64decode(sig.s);
  } catch (e) {
    return false;
  }
  if (s.length !== 64) return false;
  if (!SUBTLE_KEY) return naclSays(msg, s);
  return SUBTLE_KEY.then((k) => (k ? crypto.subtle.verify("Ed25519", k, s, msg) : naclSays(msg, s)));
}
// **May this update be taken?** Signed, if it verifies; unsigned, if it is
// one of this card's own kinds of send.
function verdict(p) {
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
  if (n <= SEEN_FLOOR || SEEN.has(n)) return false;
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
// **Each update checked, then taken, in the order it came.** On a card with a
// key, what arrives together -- a replay -- is queued and checked after it.
const INBOX = [];
let PUMP_DUE = false;
let DRAINED = [];
// **The facts queued together are decided together** (deploy, reviewing the
// plan and the drain): most of a long card's updates are facts -- the
// board's, and on a seat card the Agent Config's -- only the newest is shown,
// and where tweetnacl checks each is 64 ms or more. So each kind's are
// checked from the highest `n` down, and the first that verifies and is
// newer than the newest taken is taken; every other is let go, never applied.
// A forged one behind a real one costs one failed check, and a real one a
// member posts again loses to the newer. `DECIDED` holds each one's verdict
// until the queue reaches it.
const DECIDED = new Map();
function undecided(k) {
  return INBOX.filter((u) => signedNewest(u && u.payload) === k && !DECIDED.has(u));
}
function decideNewest(k) {
  const queued = undecided(k);
  const nOf = (u) => (Number.isSafeInteger(u.payload.sig.n) ? u.payload.sig.n : -1);
  const byN = queued.slice().sort((a, b) => nOf(b) - nOf(a));
  const settle = (winner) => {
    for (const u of queued) DECIDED.set(u, u === winner);
  };
  const from = (i) => {
    for (; i < byN.length; i++) {
      const u = byN[i];
      // No newer than the newest taken: neither is any after it.
      if (nOf(u) <= (NEWEST[k] || 0)) break;
      const v = verdict(u.payload);
      if (v && typeof v.then === "function") {
        return v.then((ok) => ok === true, () => false).then((ok) => (ok ? settle(u) : from(i + 1)));
      }
      if (v === true) return settle(u);
    }
    settle(null);
  };
  return from(0);
}
function pump() {
  PUMP_DUE = true;
  let waiting = false;
  try {
    while (INBOX.length) {
      const u = INBOX[0];
      const p = u && u.payload;
      const k = signedNewest(p);
      if (k && !DECIDED.has(u) && undecided(k).length > 1) {
        const d = decideNewest(k);
        if (d && typeof d.then === "function") {
          waiting = true;
          d.then(pump, pump);
          return;
        }
      }
      if (DECIDED.has(u)) {
        const ok = DECIDED.get(u);
        DECIDED.delete(u);
        INBOX.shift();
        take(u, ok);
        continue;
      }
      const v = verdict(p);
      if (v && typeof v.then === "function") {
        waiting = true;
        v.then((ok) => ok === true, () => false).then((ok) => {
          INBOX.shift();
          try {
            take(u, ok);
          } finally {
            pump();
          }
        });
        return;
      }
      INBOX.shift();
      take(u, v === true);
    }
  } finally {
    if (!waiting) PUMP_DUE = false;
  }
  const waiters = DRAINED;
  DRAINED = [];
  for (const f of waiters) f();
}
// Resolved once every update that has arrived is taken or let go.
function drained() {
  return PUMP_DUE || INBOX.length ? new Promise((r) => DRAINED.push(r)) : Promise.resolve();
}
function take(u, ok) {
  const p = u && u.payload;
  if (ok && IDENTITY_PK && p && p.sig) ok = fresh(p);
  // A frozen card keeps what froze it, and nothing after: later facts would
  // put the freeze out of the copy, and it would open live (#1042's review).
  const frozen = OUTDATED;
  if (ok) applyUpdate(u);
  if (!frozen) keep(u, ok);
}

// **The card's history, kept** (#1042): a trimmed copy of the updates that
// still matter and the last serial applied, in this card's own storage, so
// an open folds the copy and asks dc-core only for what is newer. No copy, a
// bad one or no storage: everything, from 0, as before.
const HISTORY_KEY = "vilago.board.history";
const HISTORY_MAX = 2000000;
let HISTORY = { v: 1, card: MY_V, serial: 0, updates: [] };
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
    if (h && h.v === 1 && h.card === MY_V && Number.isInteger(h.serial) && Array.isArray(h.updates) && h.updates.every(whole) &&
      (h.pending === undefined || (Array.isArray(h.pending) && h.pending.every(sent))) && ns(h.seen) && newest(h.newest) && floor(h.seenFloor)) return h;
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
    const whole = () => JSON.stringify({ ...HISTORY, pending: PENDING, seen: [...SEEN], newest: NEWEST, seenFloor: SEEN_FLOOR });
    let s = whole();
    // **Over the cap, the oldest updates go** (D5 on #1540), the facts
    // never, until it fits beside the drafts and flows this storage also
    // holds: the copy keeps its facts and what it has seen. Dropped whole, it
    // was dropped on every save after, and every open checked every signed
    // update again.
    while (s.length > HISTORY_MAX && HISTORY.updates.some((x) => !newestOnly(x.payload))) {
      let over = s.length - HISTORY_MAX;
      HISTORY.updates = HISTORY.updates.filter((x) => {
        if (over <= 0 || newestOnly(x.payload)) return true;
        over -= JSON.stringify(x).length + 1;
        return false;
      });
      s = whole();
    }
    // Facts alone that big: nothing kept.
    if (s.length > HISTORY_MAX) localStorage.removeItem(HISTORY_KEY);
    else localStorage.setItem(HISTORY_KEY, s);
  } catch (e) {
    // Full or blocked: nothing kept, and the next open replays everything.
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
  if (p.type === "facts") return list.filter((x) => x.payload.type !== "facts").concat([u]);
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
  // Nothing to check: taken as it comes, as before.
  if (!IDENTITY_PK && !INBOX.length) {
    take(u, true);
    return;
  }
  INBOX.push(u);
  if (PUMP_DUE) return;
  PUMP_DUE = true;
  Promise.resolve().then(pump);
}
const SAVED = loadHistory();
if (SAVED) {
  // Drawn as they were, before the facts they're folded on (#1095).
  PENDING = SAVED.pending || [];
  PENDING_N = PENDING.reduce((n, e) => Math.max(n, Number(e.n) || 0), 0);
  delete SAVED.pending;
  // What it had taken, and so needs no check again: this card's own storage,
  // which nobody else writes (#1065).
  SEEN = new Set(SAVED.seen || []);
  NEWEST = { ...(SAVED.newest || {}) };
  SEEN_FLOOR = SAVED.seenFloor || 0;
  delete SAVED.seen;
  delete SAVED.newest;
  delete SAVED.seenFloor;
  HISTORY = SAVED;
  for (const e of PENDING) wakeUnsaved(e);
  restack();
  for (const u of SAVED.updates) applyUpdate(u);
}
const ready = window.webxdc.setUpdateListener(onUpdate, SAVED ? SAVED.serial : 0);
if (ready && typeof ready.then === "function") {
  const replayed = () => {
    REPLAYED = true;
    askFacts();
    askOpened();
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
  ready.then(() => {
    if (!SUBTLE_KEY && !PUMP_DUE && !INBOX.length) replayed();
    else Promise.resolve(SUBTLE_KEY).then(drained).then(replayed);
  });
}
