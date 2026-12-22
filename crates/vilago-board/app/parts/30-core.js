'use strict';
// **A start-up that fails says so on the card** (#2221): until the board has
// drawn, an error thrown anywhere -- in this script as it runs, or in what an
// update sets off -- is said in place of "waiting for the harness…", not only
// in the console, which nobody in a chat app sees. First in the script, and
// reading nothing declared after it, so it works even when the line that
// throws is the next one.
const STARTUP = { error: "", drawn: false };
function startupFailed(e) {
  if (STARTUP.drawn || STARTUP.error) return;
  const why = e && typeof e === "object" ? String(e.message || e) : String(e || "");
  STARTUP.error = "This app hit an error while starting: " + (why || "unknown error");
  const list = document.getElementById("list");
  if (!list) return;
  try {
    leaveView(list);
  } catch (x) {
    // No Preact to leave: the line alone.
  }
  list.textContent = STARTUP.error;
}
if (typeof addEventListener === "function") {
  addEventListener("error", (ev) => startupFailed(ev && (ev.error || ev.message)));
  addEventListener("unhandledrejection", (ev) => startupFailed(ev && ev.reason));
}
// **The harness's identity key, built in when the card is sent** (#805):
// the public half of `handoffs/identity`, which signs every handoff bundle.
// The Setup flows check a bundle against this and nothing else: a key that
// came in an update could be anybody's. An unbuilt card has "", and no
// bundle verifies against it.
const IDENTITY_PK = /*IDENTITY*/""/*IDENTITY_END*/;
// **Whether the harness built this card as a seat card** (#1232's delta
// review): the person's own one-to-one with their agent. In the page's bytes,
// which no update can change. The facts' `standing` is not enough on its own:
// dc-core says nothing of who sent an update, so a group member can forge
// facts carrying it.
const SEAT = /*SEAT*/false/*SEAT_END*/;
// **This card's own id, built in when the card is sent** (#1065): every
// update the harness signs for this card names it, so one it signed for
// another card -- a member's seat card, another group's -- is no use here.
const CARD_ID = /*CARD*/""/*CARD_END*/;
// The board is a VIEW. The harness owns the rows; every act is a status
// update the harness validates. This file holds no state that matters —
// it renders the last facts and sends acts back (#795: inbox/outbox are
// views over one board, never queues).
const ROWS = [];
// **Who each person on the board is, to this card** (#532): their token,
// with every `selfAddr` their keys give this card. MINE is the tokens whose
// list holds our own SELF. Set from each facts update.
let PEOPLE = {};
let MINE = new Set();
// **Taps of ours the harness refused, and why** (#534), by row id, with the
// state the row was in: shown on that row until it moves.
const REFUSED = new Map();
// **Who may give this seat's agent work without asking its person** (#689):
// `{agent, allowed: [{forWhom, name}]}`, sent to a seat card only -- the card
// in a person's one-to-one with their own agent. Null on any other card,
// which then has no second tab.
let STANDING = null;
// **The Agents tab's facts** (#802): `agentconfig.facts` as the harness posts
// them to a seat card -- the person's agents and the providers they may use --
// or null until they arrive. Only a seat card is sent them.
let AGENTS = null;
// How many live facts have arrived: what a Connections row compares an
// answer's moment against (#989 minors).
let FACTS_SEEN = 0;
// A group's envoys (#971), and their notes asked for: by serial, serial/name.
let ENVOYS = [];
// **This group's visitors** (#971 7b), by the selfAddr this card has for
// each: one of them sees only that visitors can't read the board.
let VISITOR_ADDRS = [];
const ENVOY_NOTES = new Map();
// The note's time each ask was for: one held for that time isn't asked again.
const ENVOY_AT = new Map();
// Each agent's Job, whole, as `agentconfig.job` or a save sent it, by agent:
// `{title, details, sha}`. Asked for when its page opens without it.
const JOBS = new Map();
// The Job page's own state, by agent: what is typed (kept across renders, as
// TYPED is for rows), the save waiting for its answer, and what that answer
// said, shown under the fields.
const JOB_TYPED = new Map();
const JOB_SAVING = new Map();
const JOB_SAID = new Map();
// **The Remove page's own state, by agent** (#2214): what it would end
// (`agentconfig.removal`), what is typed, whether Remove was sent, and what
// came of it. Forgotten when the page is drawn afresh.
const REMOVAL = new Map();
// What removing each agent would end, as the harness last counted it: kept
// across the page's visits (it is asked again at each), as a Job's text is.
const REMOVAL_COUNTS = new Map();
// A Pause or Resume the agent's page said no to, by agent.
const PAUSE_SAID = new Map();
// The asks already sent, so a render does not send them again.
const ASKED = new Set();
// Whether the update log has been replayed: an ask for the facts is sent only
// after it, when the replay held none.
let REPLAYED = false;
let ZONE_KNOWN = null;
// The row id a deep link has already been honoured for. A hash stays in the
// URL forever, so without this the widen below re-fires on every render and
// the pills stop working.
let HASH_PLACED = "";
// Set when Done on a finished flow brings the person back to its task row
// (#804): the foot then says how to close the app, as the flow's last
// screen did.
let FINISHED_FLOW = false;
// SELF comes from webxdc's own per-instance identity, set ONCE, never from
// a facts update. #833 review (P1-1): pushBoardFacts sends one
// facts update PER ACCOUNT in the conversation, each stamped with that
// account's own address, and webxdc status updates cross accounts
// (CLAUDE.md, measured at #277 step 0) — so every copy of this app
// receives N different `self` values and a `SELF = p.self || SELF` here
// kept whichever arrived last, in map-iteration order. That is not
// cosmetic: SELF gates whether any buttons render at all, and it is the
// only actor identity stamped onto every act this app sends (see send()
// below) — the value the poster-only guards (cancel, reopen, reassign)
// check on the harness side. window.webxdc.selfAddr is per-instance and
// cannot be clobbered by another account's broadcast, unlike a payload
// field every account's copy receives.
//
// **selfAddr is not an address** (#532). Since dc-core 1.151.0 it is the
// lower-case hex of sha256("{own key's fingerprint}-{this card's
// Message-ID}"): different on every card, the same on every device with
// that key. The harness computes it for each person and sends it as
// `people`.
const SELF = (window.webxdc && window.webxdc.selfAddr) || "";

// **Is this row yours?** `to`/`from` are TOKENS -- a human's id, an agent's
// serial -- and are what an act carries back, because that is what the harness
// resolves. A row is yours when its token is in MINE: the people whose
// `selfAddr` for this card is ours. v2 to v4 compared `selfAddr` with an
// email address (`toAddr`), which never matched on any current client, so a
// row addressed to a person was not under "Yours" and drew no buttons.
function isTo(r) { return MINE.has(r.to); }
function isFrom(r) { return !!r.from && MINE.has(r.from); }

// MY_V is the payload shape this asset speaks. It must equal the harness's
// vilago_board::ASSET_VERSION in the same build -- the drift test pins the
// pair, because a bump that moves one and not the other makes every fresh card
// report a mismatch against itself.
//
// A .xdc is an ATTACHMENT: these bytes are frozen in the message that carried
// them, and no redeploy replaces them. So after a shape change this card is an
// old asset still sitting in the chat, being sent facts it cannot render. It
// says so ONCE, freezes, and shows why; the harness ships a replacement
// (n-way #817).
const MY_V = 51;
let OUTDATED = false;
// **Told it was replaced, not just out of date** (#1797): which freeze it is.
let REPLACED_TOLD = false;

// **Where a task stands, in the words a person reads** (#1343): the
// harness's table, `vilago_board::words`, which `card()` writes here, so the
// card and the chat's lines say the same. A test pins this copy to it.
const WORDS = /*WORDS*/{"added":{"did":"added","state":"Added"},"asked":{"did":"asked {to}","state":"Not started"},"done":{"did":"finished","state":"Done"},"failed":{"did":"couldn't finish","state":"Couldn't finish"},"handedBack":{"did":"handed back","state":"Handed back"},"started":{"did":"started","state":"Working on it"},"waiting":{"did":"is waiting for {who}","state":"Waiting for {who}"}}/*WORDS_END*/;
// How the card says a task stands, `name` for {who} or {to}: "Working on it".
// The name goes in by a function, so a `$&` in it is itself (deploy's review
// of #1346, N1).
function standsAs(key, name) {
  return WORDS[key].state.replace("{who}", () => name || "").replace("{to}", () => name || "");
}
// The same mid-sentence: "working on it".
function standsMid(key, name) {
  const s = standsAs(key, name);
  return s.charAt(0).toLowerCase() + s.slice(1);
}
// What happened, after a name: "finished", "couldn't finish".
function didAs(key, name) {
  return WORDS[key].did.replace("{who}", () => name || "").replace("{to}", () => name || "");
}

// **The Work tab** (#932; docs/designs/2026-10-10-board-lld.md §3): an inbox
// in three sections, each newest first -- **Needs you**, what waits on the
// viewer; **In progress**, every other live row; **Done**, the last 20. It
// replaced the Mine / Not done / This chat chips of v0.19-v0.31: what needs
// you can no longer be filtered away.
//
// `LIVE` is open-or-claimed: the rows somebody still owes.
const LIVE = new Set(["open", "claimed"]);
const DONE_SHOWN = 20;
// **Which section a row sits in.** A request this viewer decides is in Needs
// you whatever its room or state (#840), and so is a live row addressed to
// them. A work ask still waiting for its person (`asked`) is in progress.
// `every_state_lands_in_one_section` runs this function against the states.
function sectionOf(r) {
  if (r.approval && r.approval.decide && (LIVE.has(r.state) || r.state === "asked")) return "you";
  if (isTo(r) && LIVE.has(r.state)) return "you";
  if (LIVE.has(r.state) || r.state === "asked") return "progress";
  return "done";
}
// **Mine, Agents or Others** (#1074, mockups 1a-1c), on a seat card: the
// person's own items, their agents' work (with what they gave an agent), or
// what they gave other people.
let MODE = "mine";
// What the harness counted of the lists it sends 20 of (`counts`).
let COUNTS = {};
// **Pages asked for** ("Show 20 more"), by list ("done", "deleted",
// "agents", "someday"): rows past the facts' 20, kept across facts.
const PAGES = new Map();
// A list waiting for its page: one ask at a time.
const MORE_ASKED = new Set();
// A list whose last page said there are no more: not asked again until new
// facts (review I2).
const NO_MORE = new Set();
// The folds opened (Done, Deleted, and Agents' and Others' Done), kept
// across redraws.
const FOLDS = new Set();
// **New task** (#1075; #1333): the draft while its sheet is open, else
// null, kept across redraws; and what the open picker is changing, a copy of
// the draft's values that Set keeps.
let NEW = null;
let PICKED = null;
// **A draft left by another icon** (#1105), or by leaving New task with
// words in it (#1333): + opens it again, and has a dot until then; × and
// Add are done with it.
let KEPT_NEW = null;
// **The last draft added, until the harness answers it** (#1075): a row
// with its title in the facts says it was made; a refusal opens it again,
// once nothing else is open; an answer much later is another device's.
let SENT_NEW = null;
let NEW_REFUSED = null;
const SENT_WAIT_MS = 10 * 60 * 1000;
// **Whom you can give a task to** (#1022 PR 6), as the harness last answered
// this card.
let GIVING = null;
function givingPerson(id) {
  return (GIVING || []).find((p) => p && p.id === id) || null;
}
// Asked each time a picker that needs it opens: who shares which chats moves.
// **For one row** (#1072, LLD proposed 11 and 12): whom it can go to.
function askGiving(id) {
  send(id ? { type: "giving", for: id } : { type: "giving" });
}
// The harness's answer for one row: `{id, people}`.
let GIVING_FOR = null;
// **The groups an envoy can be for** (#971 dedicated envoys), as the harness
// last answered this seat card: `[{conv, name}]`, null until it has. Asked
// once a card, when New agent's Job step first shows Envoy.
let ENVOY_GROUPS = null;
let ENVOY_GROUPS_ASKED = false;
function askEnvoyGroups() {
  if (ENVOY_GROUPS_ASKED) return;
  ENVOY_GROUPS_ASKED = true;
  // A fresh ask drops the last answer: a group no longer listed isn't shown
  // or sent while it is out (deploy's review of #1162).
  ENVOY_GROUPS = null;
  send({ type: "envoyGroups" });
}
function envoyGroupName(conv) {
  const g = (ENVOY_GROUPS || []).find((x) => x && x.conv === conv);
  return g ? g.name : null;
}
// This viewer's own token, as an act's `to` names them.
function myToken() {
  return Array.from(MINE)[0] || "";
}
// Whether board facts have arrived: a card holding none says so when it asks.
let BOARD_SEEN = false;
// **The person's own item**: one addressed to them, which is a task or a
// decision -- a person is never an agent row's addressee.
function mine(r) {
  return isTo(r);
}
// A request waiting for this viewer's OK, which only their seat card decides.
function needsOk(r) {
  return !!(r.approval && r.approval.decide && liveRow(r));
}
function liveRow(r) {
  return LIVE.has(r.state) || r.state === "asked";
}
// A list's rows: the facts', then its pages', once each. **The facts win**:
// a paged row the facts now carry, in whatever list, is theirs to place.
function merged(fromFacts, key) {
  const out = fromFacts.slice();
  for (const r of PAGES.get(key) || []) {
    if (!ROWS.some((x) => x.id === r.id) && !out.some((x) => x.id === r.id)) out.push(r);
  }
  return out;
}
// **A row the new facts no longer carry, of a list with pages, slid out of
// the 20** (review I2): a newer row took its place, and the pages start after
// it, so it is kept with them -- else the list would show a gap. Live rows are
// always in the facts, but for Someday's (#1022 PR 4).
function keepSlidOut(was) {
  for (const r of was) {
    if (FACT_ROWS.some((x) => x.id === r.id)) continue;
    const key = liveRow(r)
      ? (mine(r) && r.later && !r.later.until ? "someday" : null)
      : r.given ? "others" : mine(r) ? (r.deleted ? "deleted" : "done") : "agents";
    if (!key) continue;
    const have = PAGES.get(key);
    if (have && have.length && !have.some((x) => x.id === r.id)) have.push(r);
  }
}
// A row on this card, from the facts or a page.
function rowById(id) {
  const r = ROWS.find((x) => x.id === id);
  if (r) return r;
  return pagedRow(id);
}
function pagedRow(id) {
  for (const rows of PAGES.values()) {
    const p = rows.find((x) => x.id === id);
    if (p) return p;
  }
  return null;
}
// **An ended row's notes, fetched when it is opened** (#2221 part F3): a
// seat card's facts, pages and What's left carry an ended row lean -- what
// its line shows, and `lean`, a mark of what it left off -- and the page
// asks for the rest with `rowNotes`. The harness's answers, by row: `{lean,
// row}`, drawn only on a row with the same mark. `vilago_board::LEAN_KEYS`
// is the same list.
const LEAN_KEYS = ["ask", "lines", "linesMore", "offers", "personNotes", "results", "resultsMore", "links", "notes", "outcome"];
const ROW_NOTES = new Map();
// What this card has asked, as "id:lean", and when: once each, until the
// row is opened again.
const NOTES_ASKED = new Map();
// **How long the notes are waited for** (j2's nit on #2239): an answer
// that hasn't come in 10 s -- the row has left the seat, or its post
// failed -- is said to have failed, and opening the row again asks again.
const NOTES_WAIT_MS = 10 * 1000;
// A row with its notes put back, once they have come for its mark; else the
// row as it is.
function fullRow(r) {
  if (!r || !r.lean) return r;
  const d = ROW_NOTES.get(r.id);
  if (!d || d.lean !== r.lean) return r;
  // Only what a lean row leaves off: an answer moves nothing else.
  const out = { ...r };
  for (const k of LEAN_KEYS) {
    delete out[k];
    if (Object.prototype.hasOwnProperty.call(d.row, k)) out[k] = d.row[k];
  }
  delete out.lean;
  return out;
}
// Asked for a lean row whose notes haven't come, once for its mark, on a
// seat card once its replay is done.
function askRowNotes(r) {
  if (!r || !r.lean || !REPLAYED || !STANDING || OUTDATED) return;
  const key = r.id + ":" + r.lean;
  if (NOTES_ASKED.has(key)) return;
  NOTES_ASKED.set(key, Date.now());
  send({ type: "rowNotes", id: r.id });
  setTimeout(scheduleRender, NOTES_WAIT_MS + 50);
}
// Whether a lean row's notes were asked for and haven't come in time.
function notesLost(r) {
  const at = NOTES_ASKED.get(r.id + ":" + r.lean);
  return at !== undefined && Date.now() - at >= NOTES_WAIT_MS;
}

// **A change shows at once** (#1095): what this card sent that the facts
// don't carry yet, each act drawn on its row the moment it is sent. The
// harness stays the authority: facts that carry an act let it go, and a
// refusal puts the row back as the facts have it. `FACT_ROWS` are the rows as
// the last facts sent them; `ROWS` is them with these drawn on top, and a row
// for each New task not made yet.
let FACT_ROWS = [];
let PENDING = [];
let PENDING_N = 0;
// What each act changes: a later act on the same field takes the place of
// an earlier one still pending, and keeps what it was before both.
const PENDING_FIELDS = {
  close: "state", decide: "state", fail: "state", decline: "state", delete: "state", cancel: "state", reopen: "state",
  restore: "state", title: "title", later: "later", now: "later", when: "when", hand: "for", offer: "for", reassign: "for", move: "for",
  urgent: "mark", stat: "mark", not_urgent: "mark", tag: "tags", untag: "tags",
};
// **A value as text, the same whatever order an object's keys came in**:
// what `fieldSig` compares. Not `canonSigned`, which is what a signature is
// over, and refuses what the harness never signs (#1532, E4): the page had
// two functions called `canon`, and the second, that one, won everywhere.
function stableText(v) {
  if (Array.isArray(v)) return "[" + v.map(stableText).join(",") + "]";
  if (v && typeof v === "object") return "{" + Object.keys(v).sort().map((k) => JSON.stringify(k) + ":" + stableText(v[k])).join(",") + "}";
  return JSON.stringify(v === undefined ? null : v);
}
// What a row says of one field, to tell whether the facts have moved it.
function fieldSig(k, r) {
  if (k === "state") return stableText({ state: r.state, deleted: !!r.deleted });
  if (k === "title") return String(r.title || "");
  if (k === "later") return stableText(r.later || null);
  if (k === "when") return stableText({ day: (r.due && r.due.day) || "", at: (r.due && r.due.at) || "", repeat: r.repeat || null });
  if (k === "mark") return stableText(r.mark ? r.mark.level : null);
  if (k === "tags") return stableText(rowTags(r));
  return stableText({ to: r.to, given: !!r.given, with: withLive(r) ? r.with.agent : "", offers: (r.offers || []).map((o) => o.agent) });
}
// How many lines a row has had, those the facts carry and those before.
function linesTotal(r) {
  return (Number.isInteger(r.linesMore) ? r.linesMore : 0) + (Array.isArray(r.lines) ? r.lines.length : 0);
}
const isNoteAct = (e) => e.p.action === "note" || e.p.action === "comment";
// **Not saved yet** (Yuki, 10-17): nothing for 30 seconds, then said faintly
// on its row and page until the facts carry it.
const UNSAVED_MS = 30 * 1000;
function unsavedOf(r) {
  return PENDING.some((e) => (e.p.id === r.id || e.key === r.id) && Date.now() - e.at >= UNSAVED_MS);
}
// Painted again when an act turns 30 seconds old.
function wakeUnsaved(e) {
  const left = UNSAVED_MS - (Date.now() - e.at);
  if (left >= 0) setTimeout(scheduleRender, left + 50);
}
// **Sent, and drawn**: every act a person makes goes through here. `extra`
// is what the act doesn't carry and its row needs drawn: a name, a chat.
function sendAct(p, extra = {}) {
  send(p);
  pend(p, extra);
}
function pend(p, extra) {
  const e = { n: ++PENDING_N, at: Date.now(), p: JSON.parse(JSON.stringify(p)), ...extra };
  if (p.type === "add") {
    e.key = "new-" + e.at + "-" + e.n;
    // A row with its title that was here before is not the one it makes.
    e.before = FACT_ROWS.filter((r) => r.title === p.title).map((r) => r.id);
    PENDING.push(e);
  } else {
    const raw = FACT_ROWS.find((x) => x.id === p.id) || pagedRow(p.id);
    const k = PENDING_FIELDS[p.action];
    if (!raw || !(k || p.action === "note" || p.action === "comment")) return;
    // **A child's reopen is its item's** (the final review's I3): the harness
    // gives the item back to its agent and leaves the child as it was.
    if (p.action === "reopen" && raw.parent) return;
    if (k) {
      const prev = PENDING.find((x) => x.p.id === p.id && x.k === k);
      e.k = k;
      e.base = prev ? prev.base : fieldSig(k, raw);
      // When the row last moved: an act that puts a field back as it was
      // is carried only by facts from after it moved (the final review's I1).
      e.baseAt = prev ? prev.baseAt : Number(raw.updatedAt || 0);
      e.mids = prev ? prev.mids.concat([prev.target]) : [];
      if (prev) PENDING = PENDING.filter((x) => x !== prev);
    } else {
      // Its own words, by this person, past the lines the row had: another's
      // line isn't it (the final review's M2).
      const mine = PENDING.filter((x) => x.p.id === p.id && isNoteAct(x));
      e.need = linesTotal(raw) + mine.length + 1;
      e.from = linesTotal(raw);
      e.nth = mine.filter((x) => x.p.note === p.note).length + 1;
    }
    PENDING.push(e);
    if (k) e.target = fieldSig(k, pendingOn(raw));
  }
  wakeUnsaved(e);
  pendingMoved();
}
// Whether the facts carry an entry: its row's line count reached the one it
// needs, or its field is now what it set -- or what nobody here set.
function carried(e) {
  const raw = FACT_ROWS.find((x) => x.id === e.p.id);
  if (!raw) return false;
  if (e.need) {
    const more = Number.isInteger(raw.linesMore) ? raw.linesMore : 0;
    // More lines since than the card carries: counted, as nothing else can be.
    if (more > e.from) return linesTotal(raw) >= e.need;
    const lines = Array.isArray(raw.lines) ? raw.lines : [];
    const said = lines.filter((l, i) => more + i >= e.from && l && MINE.has(l.by) && l.text === e.p.note).length;
    return said >= e.nth;
  }
  const s = fieldSig(e.k, raw);
  if (s === e.target) return e.target !== e.base || Number(raw.updatedAt || 0) !== e.baseAt;
  return s !== e.base && !e.mids.includes(s);
}
// **New facts let go what they carry**, and on its row every act sent
// before it: the harness takes a card's acts in order. Facts that come 10
// minutes on and still don't carry one let it go too: the harness has moved
// on without it. Only facts that come now -- replayed ones may be from just
// after it was sent.
function settle() {
  const last = new Map();
  PENDING.forEach((e, i) => {
    if (e.p.type !== "add" && carried(e)) last.set(e.p.id, i);
  });
  const gone = (e) => REPLAYED && Date.now() - e.at >= SENT_WAIT_MS;
  PENDING = PENDING.filter((e, i) => {
    if (gone(e)) return false;
    if (e.p.type === "add") return !FACT_ROWS.some((r) => r.title === e.p.title && !e.before.includes(r.id));
    return !(last.has(e.p.id) && i <= last.get(e.p.id));
  });
}
// **A refusal puts the row back** as the facts have it; a refused add takes
// the last one sent, while its answer is still to come.
function unpend(id) {
  if (id === "add") {
    const adds = PENDING.filter((e) => e.p.type === "add" && Date.now() - e.at < SENT_WAIT_MS);
    const last = adds[adds.length - 1];
    PENDING = PENDING.filter((e) => e !== last);
  } else {
    PENDING = PENDING.filter((e) => e.p.id !== id);
  }
  pendingMoved();
}
function pendingMoved() {
  restack();
  saveSoon();
  scheduleRender();
}
// ROWS: the facts' rows with what is pending drawn on them; a row only a page
// holds, where the facts will put it; and each New task not made yet.
function restack() {
  ROWS.length = 0;
  // A lean row's notes, once they have come, under its pending acts.
  for (const r of FACT_ROWS) ROWS.push(pendingOn(fullRow(r)));
  for (const id of new Set(PENDING.map((e) => e.p.id))) {
    if (!id || FACT_ROWS.some((x) => x.id === id)) continue;
    const r = pagedRow(id);
    if (r) ROWS.push(pendingOn(fullRow(r)));
  }
  for (const e of PENDING) if (e.p.type === "add") ROWS.push(addedRow(e));
}
// A row with its pending acts drawn on a copy: the facts' own stay as sent.
// What it offers is what the harness will offer on it, as it now stands.
function pendingOn(raw) {
  const acts = PENDING.filter((e) => e.p.id === raw.id);
  if (!acts.length) return raw;
  const r = JSON.parse(JSON.stringify(raw));
  for (const e of acts) drawAct(r, e);
  if (!r.approval) r.legal = legalFor(r);
  return r;
}
// **What a row offers, by how it stands**: the harness's `legal_for`, which
// `the_legal_acts_are_the_same_on_both_sides` runs this against.
function legalFor(r) {
  const persons = r.kind === "task" || r.kind === "decision";
  const handedBack = persons && r.state === "declined";
  if (r.deleted) return ["restore", "reopen", "note"].concat(handedBack ? ["reassign", "cancel"] : []);
  const byState = {
    open: ["claim", "close", "decide", "decline", "fail", "reassign", "cancel"],
    claimed: ["close", "decide", "decline", "fail", "reassign", "cancel"],
    asked: ["cancel"],
  };
  let legal = (byState[r.state] || ["reopen"]).slice();
  if (handedBack) legal.push("reassign", "cancel");
  if (persons) legal = legal.filter((a) => a !== "decline");
  if (persons && (r.state === "open" || r.state === "claimed")) {
    legal.push("delete", "title", "when", "later", "notes");
    if (r.later) legal.push("now");
    legal.push("hand");
    if ((r.offers || []).length) legal.push("offer");
  }
  if (persons) legal.push("comment");
  // **Urgent, stat, or neither** (#1649): an agent's live work.
  if (r.kind === "agent" && (r.state === "open" || r.state === "claimed")) {
    const level = r.mark ? r.mark.level : "";
    if (level !== "urgent") legal.push("urgent");
    if (level !== "stat") legal.push("stat");
    if (level) legal.push("not_urgent");
  }
  if (r.kind === "agent" && ["open", "claimed", "declined"].includes(r.state)) legal.push("move");
  legal.push("note");
  return legal;
}
// **What an act does to its row**, as the harness's fold will: the band and
// the list it moves to, its line, its new value.
function drawAct(r, e) {
  const p = e.p;
  const me = myToken();
  const at = Math.floor(e.at / 1000);
  const line = (text) => {
    if (text) r.lines = (Array.isArray(r.lines) ? r.lines : []).concat([{ by: me, byName: "", text }]);
  };
  const end = (state, act, text) => {
    r.state = state;
    r.outcome = { by: me, byName: "", act, at, ...(text ? { text } : {}) };
    r.updatedAt = at;
  };
  const handTo = (agent, name) => {
    r.with = { agent, agentName: name || agent, state: "open" };
    r.offers = (r.offers || []).filter((o) => o.agent !== agent);
  };
  switch (p.action) {
    case "note":
    case "comment":
      line(p.note);
      break;
    case "title":
      r.title = p.title;
      break;
    case "decide":
      // A decision's answer is its band's; on a task, Decided… is a line.
      if (r.kind === "decision") {
        end("closed", "decided", p.note);
        break;
      }
      end("closed", "closed", p.note);
      line(p.note);
      break;
    case "close":
    case "fail":
    case "decline": {
      const state = { close: "closed", fail: "failed", decline: "declined" }[p.action];
      end(state, state, p.note);
      line(p.note);
      break;
    }
    case "delete":
      end("declined", "dropped", p.note);
      r.deleted = true;
      break;
    case "cancel":
      end("cancelled", "cancelled", p.note);
      break;
    case "reopen":
    case "restore":
      // **Not done yet on an item its agent finished** goes back to that
      // agent (`give_back`), as its facts will say.
      if (p.action === "reopen" && r.with && r.with.state === "closed" && r.outcome && r.outcome.by === r.with.agent) {
        r.with = { ...r.with, state: "open" };
      }
      r.state = "open";
      r.deleted = false;
      delete r.outcome;
      r.updatedAt = at;
      break;
    case "later": {
      const step = nextStep(r);
      const until = laterUntil(step, ymdIn(personZone(), e.at));
      r.later = until ? { step, until } : { step };
      break;
    }
    case "now":
      delete r.later;
      break;
    case "when":
      if (p.due) r.due = { ...p.due, zone: p.zone || (r.due && r.due.zone) || personZone() };
      else delete r.due;
      if (p.repeat) r.repeat = p.repeat;
      else delete r.repeat;
      // A date brings it back, as the harness's fold says: a When always
      // carries one, changed or not.
      delete r.later;
      break;
    case "hand":
      handTo(p.to, e.name);
      break;
    case "offer":
      if (p.yes) handTo(p.to, ((r.offers || []).find((o) => o.agent === p.to) || {}).agentName);
      else r.offers = (r.offers || []).filter((o) => o.agent !== p.to);
      break;
    // **Marked, or not** (#1649), on the person's own word.
    case "urgent":
    case "stat":
      r.mark = { level: p.action, by: me, byName: "" };
      break;
    case "not_urgent":
      delete r.mark;
      break;
    // **A tag added or taken off** (#2080): on its row at once, as the fold
    // will have it: a duplicate or a sixth changes nothing.
    case "tag": {
      const t = tagOf(p.tag);
      if (t && !rowTags(r).includes(t) && rowTags(r).length < TAGS_MAX) r.tags = rowTags(r).concat([t]);
      break;
    }
    case "untag":
      r.tags = rowTags(r).filter((x) => x !== tagOf(p.tag));
      break;
    case "move":
      r.toWhose = me;
      // The next picker needs the real assignment from the facts.
      r.moving = true;
      delete r.waitName;
      delete r.waitWhat;
      // fall through
    case "reassign":
      // Handed on, it's live and its new holder's, with no Later.
      r.to = p.to;
      r.toName = e.name || p.to;
      r.given = p.action !== "move" && !MINE.has(p.to);
      r.state = "open";
      r.deleted = false;
      delete r.outcome;
      delete r.later;
      r.handedBy = { by: me, byName: "", at };
      r.updatedAt = at;
      break;
  }
}
// **A New task, before its row comes**: its title and values, and nothing to
// tap but its page.
function addedRow(e) {
  const p = e.p;
  const me = myToken();
  const at = Math.floor(e.at / 1000);
  // **The title as the harness will have it** (#2080): its `#word`s are tags.
  const lifted = liftTags(p.title);
  const r = { id: e.key, kind: "task", verb: "do", pointer: "list", title: lifted.title, state: "open", from: me, to: me,
    legal: [], createdAt: at, updatedAt: at };
  if (lifted.tags.length) r.tags = lifted.tags;
  if (p.due) r.due = { ...p.due, zone: p.zone || personZone() };
  if (p.repeat) r.repeat = p.repeat;
  if (p.note) r.lines = [{ by: me, byName: "", text: p.note }];
  if (p.agent) r.with = { agent: p.agent, agentName: e.name || p.agent, state: "open" };
  if (p.for) {
    r.to = p.for;
    r.toName = e.name || p.for;
    r.given = true;
    if (e.room) r.room = e.room;
  }
  return r;
}
const byMade = (a, b) => (b.createdAt || 0) - (a.createdAt || 0) || String(b.id).localeCompare(String(a.id));
const byMoved = (a, b) => (b.updatedAt || 0) - (a.updatedAt || 0) || String(b.id).localeCompare(String(a.id));

// **The Setup screens** (#1623, #1575 step 5.3): one ordered list, and every
// place that used to name a screen by hand reads it from here. A route is
// tried in this order and the first that matches wins, so the order below is
// the page's own.
//
// An entry says what the screen is and what it takes:
// - `routes`: what it answers to -- each a `hash` string or a `regex`, and the
//   `page` that gives, or a function `of(match)` for one that reads its ids
//   out of the hash;
// - `view` (or `viewOf(sc)`, which picks one), `heading`: the component
//   Preact draws it with, given `sc` -- every screen's since #1869 step 8,
//   when the last string `render` went -- and whether it takes the Setup
//   heading (a flow's own bar says its name instead);
// - `built`, `opens`: whether a task row can open it, and that row's label.
//
// Adding a screen is one entry here, not eight places over six parts. The
// kinds a screen receives and sends come in step 5.3's second half, and its
// `wire` with them.
const SETUP_SCREENS = [
  {
    name: "setup",
    takes: [],
    pages: ["setup"],
    routes: [{ hash: "setup", page: "setup" }],
    view: () => SetupView(),
    heading: "Setup",
  },
  {
    name: "pebble",
    wire: (list) => wirePebble(list),
    takes: [{ take: "pebble.result", handle: (p) => onPebble(p) }],
    // **And its wire runs on Setup's own screen**: the ring's row sits on the
    // connections card there. `pages` is what the entry *draws*; `alsoWired`
    // is a screen that carries its buttons, so `wireSetup` runs its wire on
    // both.
    alsoWired: ["setup"],
    pages: ["pebble"],
    routes: [{ hash: "setup-pebble", page: "pebble" }],
    view: () => PebbleView(),
    heading: "",
  },
  {
    // **The service list's signing key** (#2074 PR 2): the operator's page.
    name: "signing",
    wire: (list) => wireSigning(list),
    takes: [{ take: "signing.result", handle: (p) => onSigning(p) }],
    pages: ["signing"],
    routes: [{ hash: "setup-signing", page: "signing" }],
    view: () => SigningView(),
    heading: "",
  },
  {
    // **Report a problem** (#2078 PR 3): Setup's Help row, and the Ideas tab's
    // last row, open its page; both rows are wired by it.
    name: "report",
    takes: [],
    wire: (list) => wireReport(list),
    alsoWired: ["setup"],
    pages: ["report"],
    routes: [{ hash: "setup-report", page: "report" }],
    view: () => ReportView(),
    heading: "",
  },
  {
    // **A website login's page** (#1110 2c, M7 and M10).
    name: "site",
    takes: [
      { take: "site.result", handle: (p) => onSite(p) },
      // Told on the card with its line in the chat: the facts that follow
      // carry its state, so there is nothing to do and nothing to redraw.
      { take: "site.failed", handle: null, render: false },
    ],
    // **A login's Remove** is this page's button, and the card of logins is
    // on Setup's own screen: one wire does both, so the entry says it runs
    // there too (`alsoWired`).
    pages: ["site"],
    wire: (list) => wireSiteLogins(list),
    alsoWired: ["setup"],
    routes: [{ regex: /^setup-site-([0-9a-f]{1,64})$/, of: (m) => ({ page: "site", login: m[1] }) }],
    view: ({ sc }) => SitePageView({ sc }),
    heading: "",
    // It draws no field of its own: the login's fields are its flow's.
  },
  {
    // **The tools sub-page** (#1828): one front-page row opens it; its list
    // and the install paragraph live here, not on the front page.
    name: "tools",
    takes: [],
    pages: ["tools"],
    routes: [{ hash: "setup-tools", page: "tools" }],
    view: () => ToolsView(),
    heading: "",
  },
  {
    // **Browse & search services** (#1829): the front page's Browse row
    // opens it, and a category's tile its list.
    name: "ponto-browse",
    takes: [],
    pages: ["ponto-browse"],
    routes: [{ hash: "setup-ponto-browse", page: "ponto-browse" },
      { regex: /^setup-ponto-cat-([a-z_]{1,32})$/, of: (m) => ({ page: "ponto-browse", category: m[1] }) }],
    view: ({ sc }) => BrowseView({ sc }),
    wire: (list) => wirePontoBrowse(list),
    heading: "",
    // **The search box keeps what's typed, and its caret, by itself**: Preact
    // keeps the same input across a redraw (#1869 PR 2).
  },
  {
    name: "ponto",
    takes: [{ take: "ponto.registry_found", handle: (p) => onRegistry(p) }],
    // **The services list wires itself, and Setup's connections card**: the
    // list is this page, and the card with its rows sits on Setup's own
    // screen. `wirePontoList` does both, so the entry says so.
    pages: ["ponto"],
    alsoWired: ["setup"],
    routes: [{ hash: "setup-ponto", page: "ponto" }],
    view: () => PontoListView(),
    wire: (list) => wirePontoList(list),
    heading: "",
  },
  {
    name: "ponto-row",
    takes: [],
    wire: (list, sc) => wirePontoRow(list, sc),
    pages: ["ponto-row"],
    routes: [{ regex: /^setup-ponto-row-([a-z][a-z0-9-]{0,39})$/, of: (m) => ({ page: "ponto-row", id: m[1] }) },
      // **A connection shared with everyone on the vilago** (#1830): its own
      // page, since a person's own may have the same id.
      { regex: /^setup-ponto-shared-([a-z][a-z0-9-]{0,39})$/, of: (m) => ({ page: "ponto-row", id: m[1], shared: true }) }],
    view: ({ sc }) => ConnectionView({ sc }),
    heading: "",
  },
  {
    name: "ponto-ways",
    takes: [],
    pages: ["ponto-ways"],
    routes: [{ regex: /^setup-ponto-ways-([a-z][a-z0-9-]{0,39})$/, of: (m) => ({ page: "ponto-ways", id: m[1] }) }],
    view: ({ sc }) => WaysView({ id: sc.id }),
    heading: "",
  },
  {
    name: "flow",
    takes: [
      { prefix: "handoff.", handle: (p) => onHandoff(p) },
      { prefix: "keycard.", handle: (p) => onHandoff(p) },
      // **The Ponto five**, as the ssh entry below takes them: both get each
      // one, and **`onPonto` runs first**, as main's branch did -- this entry
      // is earlier in the list, and the dispatch runs in registry order.
      { take: "ponto.result", handle: (p) => onPonto(p) },
      { take: "ponto.code", handle: (p) => onPonto(p) },
      { take: "ponto.authorize", handle: (p) => onPonto(p) },
      { take: "ponto.probed", handle: (p) => onPonto(p) },
      { take: "ponto.ssh_keys", handle: (p) => onPonto(p) },
      { take: "connection.result", handle: (p) => onConnection(p) },
      { take: "mail.drafts.result", handle: (p) => onMailDrafts(p) },
      { prefix: "claude.", handle: (p) => onClaude(p) },
      { prefix: "codex.", handle: (p) => onCodex(p) },
    ],
    pages: ["flow"],
    // **Every flow, in one entry**: they share a page and `viewOf` picks
    // which, so one route must not win over another. The services with
    // a key of their own come first, then a website login's new password.
    routes: [
      { regex: /^setup-(claude|codex|openrouter|openai|ollama-cloud|ollama|gmail|icloud|bluesky|site)$/, of: (m) => ({ page: "flow", flow: m[1] }) },
      { hash: "setup-ponto-new", page: "flow", flow: "ponto", which: "new" },
      { regex: /^setup-ponto-draft-(d-[0-9a-f]{16})$/, of: (m) => ({ page: "flow", flow: "ponto", which: "draft:" + m[1] }) },
      // **A drafted job's kind template** (#1808): the same page a catalog
      // service of that kind gets, filled from the draft.
      { regex: /^setup-ponto-draftkey-(d-[0-9a-f]{16})$/, of: (m) => ({ page: "flow", flow: "ponto", which: "draftkey:" + m[1] }) },
      { regex: /^setup-ponto-local-([a-z][a-z0-9-]{0,39})$/, of: (m) => ({ page: "flow", flow: "ponto", which: "local:" + m[1] }) },
      { regex: /^setup-ponto-add-([a-z][a-z0-9-]{0,39})$/, of: (m) => ({ page: "flow", flow: "ponto", which: "add:" + m[1] }) },
      { regex: /^setup-ponto-key-([a-z][a-z0-9-]{0,39})$/, of: (m) => ({ page: "flow", flow: "ponto", which: "key:" + m[1] }) },
      { regex: /^setup-ponto-signin-([a-z][a-z0-9-]{0,39})$/, of: (m) => ({ page: "flow", flow: "ponto", which: "signin:" + m[1] }) },
      { regex: /^setup-site-([0-9a-f]{1,64})-password$/, of: (m) => ({ page: "flow", flow: "site", row: null, login: m[1] }) },
    ],
    // **Every flow is Preact's** (#1869 PRs 4a and 4b): a service's, Claude's,
    // Codex's, and the key card's (`KeyFlowView`: a provider's key, Gmail,
    // iCloud, Bluesky, your Ollama and a website login).
    viewOf: (sc) => (sc.flow === "ponto" ? PontoFlowView : sc.flow === "claude" ? ClaudeFlowView
      : sc.flow === "codex" ? CodexFlowView : KeyFlowView),
    // **Every flow's wiring, its own now** (#1702): a sign-in's to
    // `wireClaude`, `wirePonto` and `wireCodex`; the key card's to
    // `wireKeyFlow`, which is this entry's too.
    wire: (list, sc) => (sc.flow === "claude" ? wireClaude(list) : sc.flow === "ponto" ? wirePonto(list)
      : sc.flow === "codex" ? wireCodex(list) : wireKeyFlow(list, sc,
        (sel) => Array.from(list.querySelectorAll(sel)), KeyCard.provider(SETUPF.flow))),
    heading: "",
    built: true,
    opens: {
      "setup-claude": "Add Claude", "setup-codex": "Add Codex", "setup-openrouter": "Add OpenRouter",
      "setup-openai": "Add OpenAI", "setup-ollama-cloud": "Add Ollama Cloud", "setup-ollama": "Add your Ollama",
      "setup-gmail": "Set up", "setup-site": "Add your login",
    },
  },
  {
    // **An SSH server** (Ponto step 17a): Connect, and a connected one's page.
    // One entry, since both keep the same fields.
    name: "ssh",
    takes: [
      // **The Ponto five**, each also taken by the flow entry above: one
      // request's answer goes to whichever flow sent the ask, and each
      // handler acts only on a request it made. It runs second, so the two
      // handlers keep main's order -- `onPonto`, then `onSsh`.
      { take: "ponto.result", handle: (p) => onSsh(p) },
      { take: "ponto.code", handle: (p) => onSsh(p) },
      { take: "ponto.authorize", handle: (p) => onSsh(p) },
      { take: "ponto.probed", handle: (p) => onSsh(p) },
      { take: "ponto.ssh_keys", handle: (p) => onSsh(p) },
    ],
    wire: (list, sc) => wireSsh(list, sc),
    pages: ["ssh-new", "ssh-row"],
    routes: [
      { hash: "setup-ssh-new", page: "ssh-new" },
      { regex: /^setup-ssh-row-([a-z][a-z0-9-]{0,39})$/, of: (m) => ({ page: "ssh-row", id: m[1] }) },
    ],
    view: ({ sc }) => (sc.page === "ssh-row" ? SshRowView({ sc }) : SshNewView()),
    heading: "",
  },
];
// **Whether a take is this update**: its `take`, or its `prefix`. Named
// `take` and not `kind`, because the page's own test reads every
// `kind: "…"` in its source as a kind it *sends* (#1065), and what is sent is
// the Rust table's (`CARD_KINDS`); a take names something it receives.
function takeHits(t, kind) {
  return typeof t.take === "string" ? t.take === kind : kind.startsWith(t.prefix);
}
// **Hand a Setup update to every entry that takes it**, in registry order,
// and say whether anything took it at all. `render: false` on a take means
// what it took changes no drawing: today's `site.failed` bare return.
function setupTook(p) {
  const kind = typeof p.kind === "string" ? p.kind : "";
  let took = false;
  let redraw = false;
  for (const e of SETUP_SCREENS) {
    for (const t of e.takes) {
      if (!takeHits(t, kind)) continue;
      took = true;
      if (t.handle) t.handle(p);
      if (t.render !== false) redraw = true;
    }
  }
  return { took, redraw };
}
// **The entry that draws `page`**, by the pages it says it draws: a route with
// `of(match)` may give more than one, so the route alone cannot say it.
function setupScreenFor(page) {
  return SETUP_SCREENS.find((e) => e.pages.indexOf(page) >= 0) || null;
}
// What the Setup heading is for `page`, or "Setup" for one no entry takes.
function setupHeadingOf(page) {
  const e = setupScreenFor(page);
  return e ? e.heading : "Setup";
}
// **A hash's Setup screen**, in `SETUP_SCREENS` order -- "" for one no entry
// takes. Its `page` names the entry that renders it.
function setupScreenOf(h) {
  for (const e of SETUP_SCREENS) {
    for (const r of e.routes) {
      if (typeof r.hash === "string" && r.hash === h) return { ...r, screen: e };
      const m = r.regex ? r.regex.exec(h) : null;
      if (m) return { ...r.of(m), screen: e };
    }
  }
  return null;
}
// Whether a task row may open `opens`, and what its button says.
function setupBuilt(name) { return SETUP_SCREENS.some((e) => e.built === true && e.opens && name in e.opens); }
function setupOpensLabel(name) {
  for (const e of SETUP_SCREENS) if (e.opens && name in e.opens) return e.opens[name];
  return "";
}

