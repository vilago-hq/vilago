// **No standing-yes control** (#2038): other people's work for the person's
// agents starts without asking them, so there is nothing to let through or
// to be asked again about.

// **A second deep link into a card that is already open.** Without this the
// hash changes and nothing happens: `focusHashRow` runs at the end of a
// render, and a card nobody has touched does not re-render on its own. The
// harness sends one info message per row move now, so the second one landing
// on an open card is the ordinary case rather than the exotic one.
if (typeof addEventListener === "function") {
  addEventListener("hashchange", () => render());
}

// **One visit to a link** (#2254). A hash can arrive before the first
// facts, between replay slices, or on a card already showing another task.
// Read it at paint time too: go() paints before hashchange fires. Back
// consumes a visit, not every future visit to this same row.
let LINK_HASH = "";
let LINK_WAIT = 0;
function fragment() {
  return typeof location === "undefined" ? "" : (location.hash || "").slice(1);
}
function followLink() {
  const hash = fragment();
  if (hash !== LINK_HASH) {
    if (!hash.startsWith("row-") || LINK_HASH.startsWith("row-")) FINISHED_FLOW = false;
    LINK_HASH = hash;
    HASH_PAGED = HASH_PLACED = "";
    LINK_WAIT = 0;
    PAGES.delete("linked");
    if (PAGE || /^(row|approve)-/.test(hash)) leaveWork();
  }
  // A move can precede the snapshot that names its task by a minute.
  // A seat can also open a task beyond its first twenty. Ask for just
  // that row once, after replay, when a live page answer can be read.
  const m = /^(?:row|approve)-(t[0-9]{1,19})$/.exec(hash);
  if (!m || !ownChat() || FINISHED_FLOW || rowById(m[1])) return false;
  // An open page may drop out of the first twenty during replay.
  // After Back, though, leave the person where they are.
  if (HASH_PAGED === hash && PAGE !== m[1]) return false;
  if (REPLAYED && !LINK_WAIT) {
    LINK_WAIT = Date.now();
    setTimeout(scheduleRender, NOTES_WAIT_MS + 50);
    try { send({ type: "more", list: "linked", id: m[1] }); }
    catch { LINK_WAIT = -1; }
  }
  return true;
}

function focusHashRow() {
  // Every global here is guarded, and that is not defensiveness for its own
  // sake: the asset's render walk runs under node with a stub DOM and no
  // `location` at all, so an unguarded read throws inside render() and takes
  // the whole board down — rows and all — to place a scroll nobody asked for.
  // A deep link is a nicety; rendering the board is the feature.
  const id = fragment();
  // Only a row's hash: `#agents` and the like are screens (#802), and an
  // element that happened to have that id is not what they name.
  if (!id.startsWith("row-")) return;
  // ONCE PER HASH. This function runs at the end of every render. On
  // clients that leave the fragment in place after Back, without this the
  // scroll and the `focused` outline re-fire on every facts update, yanking
  // the view back to one row while somebody is reading another.
  //
  // No filter hides the row the hash names (`listed`), so its element is
  // drawn whichever filters are on (v0.19). Until v0.18 a filter that hid it
  // was widened instead. A hash whose row has not arrived yet is placed by
  // the render that draws it.
  if (id === HASH_PLACED) return;
  const el = document.getElementById(id);
  if (!el) return;
  HASH_PLACED = id;
  // After the new screen's top (#2338), by render().
  placeInView(el, "center");
  if (el.classList) el.classList.add("focused");
}

// Acts are offered from what the HARNESS says is legal — the row's legal
// list rides the facts, so a stale view offers stale buttons and the
// harness refuses them with the reason. The button list is not this
// file's opinion.
//
// EXCEPT reassign (#833 review, P1-2): actsHtml emitted no
// data-to, the click handler always read `b.dataset.to || null`, and
// `atp.Act`'s EventReassign arm refuses an empty addressee — so every tap
// produced a warn, forever, and the tooltip's "the harness will ask who"
// described a picker that does not exist anywhere in this file or the
// harness. Filtered out here rather than shipped as a button whose only
// outcome is a refusal; reassign stays tool-only until this app has an
// addressee picker to give it a real `to`.
// The board is newest-first (#957), and this is the evidence for it: an
// order the reader cannot verify is one they have to take on trust. So the
// sort and the stamp ship together -- a board that reorders itself with no
// visible reason reads as arbitrary.
//
// SECONDS -- and check that rather than trust this line (#957 review,
// P3-6, which asked for a citation anyone can re-derive): atp.Create
// and atp.Act are the only producers of CreatedAt and Event.At, and both
// use now.Unix(). Multiplying lands in the year 56000 and dividing lands in
// 1970, and neither errors -- the row just carries a stamp nobody can make
// sense of.
function relStamp(sec, nowSec) {
  if (!sec) return "";
  const d = Math.max(0, nowSec - sec);
  if (d < 60) return "just now";
  if (d < 3600) return Math.floor(d / 60) + "m";
  if (d < 86400) return Math.floor(d / 3600) + "h";
  if (d < 172800) return "yesterday";
  return Math.floor(d / 86400) + "d";
}
// isMarker reports whether r is a self-assignment: no handoff happened,
// so the who-line must not read as one (#1007 design review, j8 the
// Designer, found while reading j6's own reports on the tool
// side: "from X · to Y" with the same address on both sides reads as a
// handoff to nowhere -- j4 - Elena → j4 - Elena -- which is worse than
// no line at all). Matches on the ADDRESS, not the display name: two
// different agents can share a display string in theory, but From/To are
// the harness's own stamped addresses, never a name a person typed.
function isMarker(r) {
  return !!r.from && r.from === r.to;
}

// Where the row lives, when it is not this card's chat (#576): "in Crew".
function roomNote(r) {
  return r.room ? " · in " + r.room : "";
}
// Whom the work is for, when not the doer's own person (#688): "for Mia".
function forNote(r) {
  return r.forName && !r.giverName ? " · for " + r.forName : "";
}

// **A tap of the viewer's that was refused**, on its row, while the row is
// still as it was (#534): what was said, or "".
function refusedOf(r, key = r.id) {
  const f = REFUSED.get(key);
  return f && f.state === r.state ? String(f.text) : "";
}

// **What a person can do, in plain words** (#534). Each button sends one
// act, and the harness applies it or says why not. `note` is whether the why
// box must say something first: a decision says what was decided, and "Can't
// do it" says why, or the line in the chat would say nothing. The harness
// refuses both without one.
//
// Claim and reassign are not offered to a person: claim is how an agent takes
// work on, and reassign needs a picker this card does not have.
const ACTIONS = {
  // On a row addressed to the viewer.
  close: { label: "Mark as done", note: false },
  decide: { label: "Decided…", note: true, ask: "Say what was decided, then tap Decided… again." },
  fail: { label: "Can't do it", note: true, ask: "Say why you can't, then tap Can't do it again." },
  // On a person's own item (#1022): Delete hides it, Restore brings it back.
  delete: { label: "Delete", note: false },
  restore: { label: "Restore", note: false },
  // On a row the viewer raised.
  cancel: { label: "Withdraw", note: false },
  // **A comment** (#1022 PR 7), on an item and to the agent working it.
  comment: { label: "Comment", note: true, ask: "Write your comment, then tap Comment again." },
  reopen: { label: "Reopen", note: false },
};

// **The longest note, in characters** (#535): the harness's
// `vilago_core::NOTE_MAX`, which `the_card_caps_notes_as_the_harness_does`
// pins. Counted as a person counts them: `Array.from` counts code points,
// where `.length` would count UTF-16 units and a byte count would count
// three for one CJK character. Said before the send, on the row.
const NOTE_MAX = 500;
function noteTooLong(note) {
  return Array.from(note).length > NOTE_MAX;
}

// **The viewer's own agent's row** (#1070): `toWhose` names whose agent it
// is addressed to; its own person may withdraw or reopen it (LLD proposed 9).
function ownersAgent(r) {
  return r.kind === "agent" && !!r.toWhose && MINE.has(r.toWhose);
}

// **The harness's own rule** (`vilago_core::authorize`), so the card never
// draws a button the harness would refuse: a row's addressee claims, closes,
// decides, declines and fails it, and its poster cancels, reopens and
// reassigns it; a person's item's holder hands it on too (#1072). The people
// on a task add notes, and its holder or giver retitles it (#1070).
// `the_card_offers_what_authorize_allows` runs this function
// against `authorize` for every act and every viewer.
function actorMayAct(r, act) {
  // The same as `ownersAgent`, here so the harness's tests can run this
  // function on its own.
  const owners = r.kind === "agent" && !!r.toWhose && MINE.has(r.toWhose);
  // **Nothing on a request's row, from anyone** (#840, LLD §3.7): it is
  // decided through `approval.decide` alone. A work ask's row (#689), still
  // waiting for its person, is its asking agent's, and its poster may still
  // withdraw it -- and nobody may do anything else to it.
  if (r && r.approval) return r.state === "asked" && act === "cancel" && isFrom(r);
  switch (act) {
    // **Urgent, stat, or neither** (#1649): your own agent's work.
    case "urgent":
    case "stat":
    case "not_urgent":
      return owners;
    // **A person's item is handed on, never declined** (#1072).
    case "decline":
      return isTo(r) && !(r.kind === "task" || r.kind === "decision");
    case "claim":
    case "close":
    case "decide":
    case "fail":
      return isTo(r);
    // **A person's own item** (#1022), as `authorize` has it: never an
    // agent's work, and a deleted one is restored by its person alone.
    case "delete":
      return isTo(r) && r.kind !== "agent";
    case "restore":
      return isTo(r) && !!r.deleted;
    // **When, Later and Now** (#1022 PR 4): the person's own item; Now once
    // it is put off.
    case "when":
    case "later":
    case "notes":
      return isTo(r) && r.kind !== "agent";
    case "now":
      return isTo(r) && r.kind !== "agent" && !!r.later;
    // **Giving it to an agent, and an offer's answer** (#1022 PR 7): their own
    // live item.
    case "hand":
    case "offer":
      return isTo(r) && (r.kind === "task" || r.kind === "decision") && (r.state === "open" || r.state === "claimed");
    // **A comment on their own item** (#1022 PR 7).
    case "comment":
      return isTo(r) && r.kind !== "agent";
    // **Not done yet** (#1022 PR 7): its person reopens their own done item.
    // And **an agent's own person** (#1070) reopens their agent's task.
    //
    // **What you gave is yours to move** (#1022 PR 6), also when your agent
    // posted it for you: `given` is the harness's word that you are its giver.
    // **And a gift handed back is never put back** (deploy's review of #1047):
    // it is handed on or deleted.
    case "reopen":
      if (r.state === "declined" && (r.given || r.giverName)) return false;
      return isFrom(r) || !!r.given || (isTo(r) && (r.kind === "task" || r.kind === "decision") && r.state === "closed") ||
        owners;
    case "cancel":
      return isFrom(r) || !!r.given || owners;
    // **The holder hands it on** (#1072).
    case "move":
      return owners || (r.kind === "agent" && isFrom(r));
    case "reassign":
      return isFrom(r) || !!r.given || (isTo(r) && r.kind !== "agent" && !r.deleted && (r.state === "open" || r.state === "claimed"));
    // **A note** (#1071): on a person's item, its holder and its giver; on an
    // agent's task, whoever asked for it. The harness also takes one from the
    // person it's for when they're neither; the card can't tell that apart,
    // so it offers less, never more.
    // **A tag, added or taken off** (#2080): the note's rule.
    case "tag":
    case "untag":
    case "note":
      return isFrom(r) || !!r.given || (isTo(r) && r.kind !== "agent");
    // **A new title** (#1070): its holder, or who gave it, on a live item.
    case "title":
      return r.kind !== "agent" && !r.deleted && (r.state === "open" || r.state === "claimed") &&
        (isTo(r) || !!r.given);
    default:
      return false;
  }
}

