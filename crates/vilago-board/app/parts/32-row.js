// **The tool a row wears** (#932, LLD §7): a row gets one of eight tools
// (six until #1916 added ⚒️ and 🧰), fixed by the row's id, so a row keeps its
// tool for life. `vilago_board::tool_for` is the same function, and
// `the_tool_is_the_same_on_both_sides` runs this one against it.
const TOOLS = ["🔨", "⛏️", "🪚", "🛠️", "🔧", "🪛", "⚒️", "🧰"];
function toolFor(id) {
  const m = /^t?(\d{1,15})$/.exec(String(id || ""));
  return TOOLS[(m ? Number(m[1]) : 0) % TOOLS.length];
}
function lastNote(r) {
  const n = r.notes || [];
  return n.length ? n[n.length - 1] : null;
}
// **The marker**: the same as the chat line's (LLD §7). A decided approval
// shows how it was decided, from its close note (`approvals.rs` ALLOWED).
function markerOf(r) {
  if (r.approval && r.state === "closed") {
    const n = lastNote(r);
    return n && String(n.text || "").trim().toLowerCase() === "not allowed" ? "🙅" : "👍";
  }
  if (r.deleted) return "🗑️";
  switch (r.state) {
    case "open":
      return r.approval ? "✋" : r.kind === "decision" ? "❓" : toolFor(r.id);
    case "claimed":
      return isMarker(r) ? toolFor(r.id) : "⏳";
    case "asked":
      return "✋";
    case "closed":
      return "✅";
    case "failed":
      return "❌";
    case "declined":
      return "↩️";
    case "cancelled":
      return "🚫";
    default:
      return "•";
  }
}
// The viewer is "You"; anyone else by the name the harness sent.
function nameOf(token, name) {
  return token && MINE.has(token) ? "You" : String(name || token || "somebody");
}
// **What is happening, in one sentence**, as the chat line says it: who, and
// what they did or owe.
function happening(r) {
  const from = nameOf(r.from, r.fromName);
  const to = nameOf(r.to, r.toName);
  // After the first clause, "you" is lower case.
  const by = from === "You" ? "you" : from;
  const n = lastNote(r);
  switch (r.state) {
    case "open":
      if (r.approval) return from + " asks " + (isTo(r) ? "you" : to);
      if (isMarker(r)) return from + " " + didAs("added") + " it";
      return isTo(r) ? from + " asked you" : "Waiting for " + to + " to start · " + by + " asked";
    case "claimed":
      return to + (to === "You" ? " are " : " is ") + (r.waitName ? standsMid("waiting", r.waitName) : standsMid("started")) +
        (isMarker(r) ? "" : " · " + by + " asked");
    case "asked":
      return from + " asked " + to + " · waiting for an OK";
    case "closed":
      // **What was decided** (#1076): the outcome's, which a note added
      // after doesn't move.
      if (r.outcome && r.outcome.act === "decided" && r.kind === "decision") {
        return to + (question(r) ? " answered: " : " decided: ") + String(r.outcome.text || "");
      }
      // **Done by the agent it was handed to** (#1022 PR 7).
      if (r.with && r.with.state === "closed" && (!n || n.act !== "decided")) return "done by " + r.with.agentName;
      if (n && n.act === "decided" && n.by) {
        // **A person's answer, in their words** (#1021): theirs, whether
        // they tapped it or one of their agents recorded what they said.
        if (r.kind !== "decision") return n.by + " decided";
        return to + (question(r) ? " answered: " : " decided: ") + n.text;
      }
      return to + " " + didAs("done");
    case "failed":
      return to + " " + didAs("failed");
    case "declined":
      // **Not for me** (#1022 PR 6): a person's item, said not to be theirs.
      if (r.deleted) return to + " deleted it";
      return personal(r) ? to + ": not for me" : to + " " + didAs("handedBack");
    case "cancelled":
      // **Stopped by its agent for its person** (#1296, step 5; deploy's
      // review of #1324, N3), not withdrawn by whoever asked.
      if (r.outcome && r.outcome.act === "stopped") return to + " stopped it";
      return from + " withdrew";
    default:
      return "";
  }
}
// "3 PM", "3:30 PM": a row's day column is short.
function timeTight(hm) {
  return timeShort(hm).replace(":00 ", " ");
}
// **A live item's day, on its row** (#1074, mockup 1a): "Sun 11" late,
// "Today 3 PM", "Thu 15", with ↻ when it repeats; orange late or today.
function Day({ r, sect }) {
  if (!r.due || !r.due.day || (sect !== "week" && sect !== "given")) return null;
  if (!(sect === "given" ? gaveOpen(r) : liveRow(r))) return null;
  const w = sect === "week" ? whenOf(r) : "";
  const at = r.due.at ? " " + timeTight(r.due.at) : "";
  const word = w === "today" ? "Today" + at : dayShort(r.due.day) + (w === "overdue" ? "" : at);
  return html`<span class=${w === "overdue" || w === "today" ? "day hot" : "day"}>${word + (sect === "week" && r.repeat ? " ↻" : "")}</span>`;
}
// **What leads a row**: a circle on a task of yours to tick it done; else
// its marker, as before.
function Lead({ r, sect }) {
  if ((sect === "week" || sect === "later") && (r.legal || []).includes("close") && actorMayAct(r, "close") && shownAct(r, "close")) {
    return html`<button class="tick" data-act="close" data-id=${r.id} aria-label=${"Mark as done: " + String(r.title || r.pointer)}></button>`;
  }
  // Whose work it is, in Agents and Others (#1074, mockups 1b and 1c).
  const by = sect === "agents" && liveRow(r) ? (mine(r) && r.with ? [r.with.agentName || r.with.agent, r.with.agent] : [r.toName || r.to, r.to])
    : sect === "given" && gaveOpen(r) ? [r.toName || r.to] : null;
  if (by) return html`<span class="av" role="img" aria-label=${String(by[0] ?? "")}>${by.length > 1 ? agentShort(by[1]) : initialOf(by[0])}</span>`;
  return html`<div class="mk" aria-hidden="true">${markerOf(r)}</div>`;
}
// **A row's one line**: for an item of yours, whom it's from, where, and an
// agent's offer (#1074, LLD proposed 7), with Later's day back in its fold;
// for anything else, what is happening, as before.
function Sub({ r, sect }) {
  let line;
  if (sect === "week" || sect === "later") {
    const parts = [];
    if (sect === "later") {
      // It repeats, said on the line as LLD §4 says (Next 7 days says it by
      // its day).
      const w = whenLine(r);
      if (w) parts.push(w + (r.repeat ? " ↻" : ""));
    }
    if (r.giverName && !r.given) parts.push("from " + r.giverName + (r.between ? " · just you two" : ""));
    if (r.room) parts.push("in " + r.room);
    if (ownChat() && !withLive(r)) for (const o of r.offers || []) parts.push((o.agentName || o.agent) + " offers to do it");
    line = parts.join(" · ");
  } else if (sect === "agents" && liveRow(r)) {
    // **Agents' and Others' rows** (#1074, mockups 1b and 1c): how it stands.
    line = agentLine(r);
  } else if (sect === "given" && gaveOpen(r)) {
    line = otherLine(r);
  } else if (sect === "left") {
    // **What's left for a tag** (#2080): its day, how it stands, where.
    line = leftLine(r);
  } else {
    const t = relStamp(r.updatedAt, Math.floor(Date.now() / 1000));
    line = (r.given ? givenLine(r) : withLive(r) ? withLine(r) : (whenLine(r) || happening(r))) + forNote(r) + fromNote(r) + roomNote(r);
    if (t) return html`<div class="sub">${line + " · "}<span class="stamp">${t}</span><${TagChips} r=${r}/></div>`;
  }
  // **A row's tags** (#2080): two chips, then "+1", after its line.
  return line || rowTags(r).length ? html`<div class="sub">${line}<${TagChips} r=${r}/></div>` : null;
}
// **One row** (#932; #1074, mockup 1a): what leads it, its title, one line,
// and its day. A decision keeps its quote and its answer's buttons; Later's
// and Someday's keep Now. The rest is on its sheet: a tap opens it, and the
// id is what an info line's `#row-<id>` lands on (#899).
// **A row's mark** (#1649): Urgent or Stat, before its title.
function markOf(r) {
  const level = r.mark && r.mark.level;
  return level === "urgent" || level === "stat" ? level : "";
}
// Where a row goes among live ones (#1649): stat, then urgent, then the rest.
function markRank(r) {
  const level = markOf(r);
  return level === "stat" ? 0 : level === "urgent" ? 1 : 2;
}
// **A row, drawn by Preact** (#1869 PR 7b), keyed by its id where a list
// draws it: its own buttons, what was refused and "Not saved yet" are
// that row's, never the next one's.
function Item({ r, sect }) {
  let quote = "";
  if (sect === "you") {
    const n = lastNote(r);
    const a = r.approval && r.approval.asked;
    quote = a && a.reason ? '"' + String(a.reason) + '"' : n && n.text ? String(n.text) : "";
  }
  const level = markOf(r);
  const refused = refusedOf(r);
  return html`<div class=${"item" + (sect === "done" ? " done" : "") + (HASH_PLACED === "row-" + r.id ? " focused" : "")} id=${"row-" + r.id}
    data-sheet=${r.id} role="button" tabindex="0"><${Lead} r=${r} sect=${sect}/><div class="body"><div class="ti">${level
    ? html`<span class=${"mark " + level}>${level === "stat" ? "Stat" : "Urgent"}</span>` : null}${(level ? " " : "") + String(r.title || r.pointer)}</div>
    <${Sub} r=${r} sect=${sect}/>${unsavedOf(r) ? html`<div class="unsaved">Not saved yet</div>` : null}${quote
    ? html`<div class="quote"><${Linked} text=${quote}/></div>` : null}${refused ? html`<div class="refused">${refused}</div>` : null}${sect === "you"
    ? html`<${Quick} r=${r}/>` : sect === "later" && ownChat() && (r.legal || []).includes("now") && actorMayAct(r, "now")
    ? html`<div class="acts"><button data-act="now" data-id=${r.id}>Now</button></div>` : null}</div><${Day} r=${r} sect=${sect}/></div>`;
}
// **Prose with its links made links**: a row's quote, a page's lines and
// asks, as an agent or a person wrote them.
const LINK_RE = /https?:\/\/[^\s<"']+/g;
function Linked({ text }) {
  const s = String(text);
  const out = [];
  let at = 0;
  for (const m of s.matchAll(LINK_RE)) {
    out.push(s.slice(at, m.index), html`<a href=${m[0]} target="_blank" rel="noopener">${m[0]}</a>`);
    at = m.index + m[0].length;
  }
  out.push(s.slice(at));
  return out;
}
// **What you gave someone, as it stands** (#1022 PR 6): theirs to tell, and
// its day. Never their Later, repeat or notes: the facts don't carry them.
function givenLine(r) {
  return happening(r) + (r.due && r.due.day ? " · due " + dayShort(r.due.day) : "");
}
// **Whom a task given to you is from** (#1022 PR 6): "from Yuki", and "just
// you two" when no chat holds it; the chat it's in is `roomNote`'s.
function fromNote(r) {
  if (!r.giverName || r.given) return "";
  return " · from " + r.giverName + (r.between ? " · just you two" : "");
}
// **A person's own item** (#1022): a task or a decision, which only they end,
// and only from their own chat with an agent -- a seat card, which only they
// and that agent see. A group's card shows it, read-only.
function personal(r) {
  return r.kind === "task" || r.kind === "decision";
}
function ownChat() {
  return SEAT && STANDING !== null;
}
// What a person's item offers on this card: its own acts from their own chat
// only, and always its asker's.
const PERSONAL_ACTS = {
  task: ["close", "delete", "restore", "when", "later", "now", "notes", "comment"],
  decision: ["delete", "restore", "when", "later", "now", "notes", "comment"],
};
function shownAct(r, a) {
  if (!personal(r)) return true;
  // **Not for me, on a task someone gave you** (the final review's C2), from
  // your own chat.
  if (a === "decline") return ownChat() && isTo(r) && !!r.giverName;
  // **What its own person does to their item is from their own chat** (PR 5's
  // final review, C1): every repeat after the first is posted by them. Delete
  // is Withdraw there, so it isn't drawn twice.
  if (a === "cancel" || a === "reopen" || a === "reassign") return !isTo(r) || (a !== "cancel" && ownChat());
  return ownChat() && PERSONAL_ACTS[r.kind].includes(a);
}
// **A question** (#1021): a decision with no options, asked as one.
function question(r) {
  return r.kind === "decision" && !(r.options || []).length && r.verb === "answer";
}
// A decision for the viewer, to answer here.
function deciding(r) {
  return r.kind === "decision" && isTo(r) && ownChat() && LIVE.has(r.state) && (r.legal || []).includes("decide");
}

// **The one-tap answer a Needs you row carries**: Allow and Don't allow on a
// request; a decision's options, or Answer…; the flow's own button, or Mark as done,
// on a row for you, with More for the rest on its sheet.
function Quick({ r }) {
  if (r.approval) return html`<${ApprovalActs} r=${r}/>`;
  const more = html`<button class="link" data-sheet-open=${r.id}>More</button>`;
  if (deciding(r)) {
    const opts = r.options || [];
    if (opts.length && !r.pickAny) {
      return html`<div class="acts">${opts.map((o) => html`<button data-act="decide" data-id=${r.id} data-note=${o}>${String(o)}</button>`)}<button
        data-act="decide" data-id=${r.id}>Something else…</button>${more}</div>`;
    }
    return html`<div class="acts"><button class="primary" data-sheet-open=${r.id}>${opts.length ? "Choose…" : "Answer…"}</button>${more}</div>`;
  }
  const opens = opensOf(r);
  // **Not for me** (the final review's C2): on a task someone gave you.
  const can = (a) => (r.legal || []).includes(a) && actorMayAct(r, a) && shownAct(r, a);
  return html`<div class="acts">${opens ? html`<button class="primary" data-opens=${r.opens} data-row=${r.id}>${opens}</button>` : null}${can("close")
    ? html`<button data-act="close" data-id=${r.id} class=${opens ? "" : "primary"}>Mark as done</button>` : null}${can("decline")
    ? html`<button data-act="decline" data-id=${r.id}>Not for me</button>` : null}${more}</div>`;
}

// **The page** (#1076, boards 3a-5e): a row opened, one full page for every
// kind, drawn instead of the list. ‹ Tasks goes back; ⋯ holds Delete.
let PAGE = null;
let HASH_PAGED = "";
function openPage(id) {
  const r = rowById(id);
  if (!r) return;
  // A request's details are its own screen, as before (#932).
  if (r.approval) {
    go("approve-" + r.id);
    return;
  }
  PAGE = id;
  FOCUS = { sel: "[data-page-back]" };
  // **Opened again, asked again** (#2221 part F3): an answer that never
  // came is asked for once more.
  if (r.lean) NOTES_ASKED.delete(r.id + ":" + r.lean);
  render();
}
function closePage() {
  if (PAGE) FOCUS = { row: PAGE };
  PAGE = null;
  PMENU = null;
  WHEN = null;
  EDIT = null;
  PICKED = null;
  render();
  // After placing the row, release the fragment without adding a history
  // entry. Otherwise the same tap again cannot fire hashchange (#2254).
  if (LINK_HASH.startsWith("row-") && typeof history !== "undefined") {
    try {
      history.replaceState(null, "", "#work");
      // A webview can silently ignore replaceState. Keep this visit consumed.
      LINK_HASH = fragment();
      PAGES.delete("linked");
    } catch { /* Some embedded views leave the fragment in place. */ }
  }
}
// **Where Back goes from a page**: What's left, when it was opened from there.
function backWord() {
  const sc = screen();
  return sc.page === "left" ? "#" + sc.tag : "Tasks";
}
function kindWord(r) {
  return r.kind === "decision" ? (question(r) ? "Question" : "Decision") : "Task";
}
// **Who asked, or gave it, and where** (boards 3b-4d): nothing on your own.
function WhoWhere({ who, room }) {
  return who || room ? html`<div class="pwho">${who ? html`Who <b>${String(who)}</b>` : null}${room ? html`${who ? " · Where " : "Where "}<b>${String(room)}</b>`
    : null}</div>` : null;
}
// A day on the page: "Sun 11", or "Fri 9 Oct" outside this month.
function pageDay(ymd) {
  return ymd.slice(0, 7) === ymdIn(personZone(), Date.now()).slice(0, 7) ? dayShort(ymd) : dayLong(ymd);
}
// **The values, as one line** (boards 3a, 4c-4e): Day, Time, Repeats, For,
// and In on what you gave a person.
// **Whom the viewer can hand this page's row on to** (#1072, LLD §2 and
// proposed 11): what they gave, back to themselves or to people; their own
// item, to their agents and people. Not while an agent works it. Null when
// it isn't theirs to hand on.
function forChoices(r) {
  if (!ownChat() || r.approval || withLive(r)) return null;
  const can = (a) => (r.legal || []).includes(a) && actorMayAct(r, a);
  // **A gift handed back** -- deleted by its holder, or said not for me
  // before -- is its giver's to hand on (LLD §2's old rows).
  if (r.given) return (gaveOpen(r) || r.state === "declined") && can("reassign") ? { agents: false, people: true } : null;
  if (!personal(r) || !isTo(r) || !liveRow(r)) return null;
  const agents = can("hand");
  const people = can("reassign");
  return agents || people ? { agents, people } : null;
}
// **What ⋯ deletes with** (#1072, LLD §2): the holder's own item, `delete`;
// what you gave, or an agent's task you asked for, `cancel`. From your own
// chat only.
let PMENU = null;
function deleteActOf(r) {
  if (!ownChat() || r.approval) return null;
  const can = (a) => (r.legal || []).includes(a) && actorMayAct(r, a) && shownAct(r, a);
  if (personal(r) && isTo(r) && liveRow(r) && can("delete")) return "delete";
  if (r.given && (gaveOpen(r) || r.state === "declined") && can("cancel")) return "cancel";
  if (r.kind === "agent" && liveRow(r) && can("cancel")) return "cancel";
  return null;
}
// **Make urgent, Make stat, Not urgent** (#1649): on your own agent's live
// work, from your own chat, as the row allows.
const MARKS = [["urgent", "Make urgent"], ["stat", "Make stat"], ["not_urgent", "Not urgent"]];
function marksOf(r) {
  if (!ownChat() || r.approval || r.kind !== "agent" || !liveRow(r)) return [];
  return MARKS.filter(([a]) => (r.legal || []).includes(a) && actorMayAct(r, a));
}
function Menu({ r }) {
  const act = deleteActOf(r);
  const marks = marksOf(r);
  if (!act && !marks.length) return null;
  const open = PMENU === r.id;
  return html`<button class="pdots" data-page-menu="1" aria-label="More" aria-haspopup="menu" aria-expanded=${String(open)}>⋯</button>${open
    ? html`<div class="pmenu" role="menu">${act ? html`<button role="menuitem" data-delete=${act} data-id=${r.id}>Delete</button>` : null}${marks.map(([a,
      label]) => html`<button role="menuitem" data-mark=${a} data-id=${r.id}>${label}</button>`)}</div>` : null}`;
}
// Whether this page's day, time and repeat are the viewer's to change: their
// own live item, from their own chat (#1022 PR 4's When).
function canWhen(r) {
  return ownChat() && isTo(r) && personal(r) && liveRow(r) && !r.approval && (r.legal || []).includes("when") && actorMayAct(r, "when");
}
function Values({ r }) {
  const due = r.due || {};
  const forName = withLive(r) ? r.with.agentName || r.with.agent : r.given ? r.toName || r.to : "Me";
  const still = !canWhen(r);
  // One value on the line: its icon and what it is, or a faint "+ Day".
  const value = (kind, v, off) => html`<button class=${v ? "vfrag" : "vfrag unset"} data-pvalue=${kind} disabled=${off} aria-label=${v
    ? PICK_NAMES[kind] + ": " + v : null}><${Glyph} kind=${kind} size="17"/>${v ? String(v) : "+ " + PICK_NAMES[kind]}</button>`;
  return html`<div class="vline pvalues">${value("day", due.day ? pageDay(due.day) : "", still)}${value("time", due.at ? timeShort(due.at) : "", still)}${
    value("repeats", r.repeat ? repeatSaid(r.repeat) : "", still)}${value("for", forName, !forChoices(r))}${r.given && r.room
    ? value("in", r.room, true) : null}</div>`;
}
// One line of the notes box: yours plain, anyone else's with their name.
function Line({ by, byName, text, moved }) {
  const mine = by && MINE.has(by);
  const stamp = moved ? " · " + dayShort(ymdIn(personZone(), moved * 1000)) + " " + timeShort(hmIn(personZone(), moved * 1000)) : "";
  return html`<div class="pline">${mine && !moved ? null : html`<span class="pby">${(mine ? "You" : String(byName || by || "")) + stamp + ": "}</span>`}<${Linked}
    text=${text}/></div>`;
}
// **The notes box** (#1071, boards 3a-5e): the old private notes first,
// then the lines, oldest first. **One list, in the order it happened**
// (#1096): the words an attempt ended with are a line in their place, with
// the files and links its act made under them; an act that made something
// and said nothing shows only those. What an act older than the lines the
// card carries made comes first, after "and N earlier".
function Notes({ r }) {
  // **An ended row's notes, on their way** (#2221 part F3): a lean row's
  // are asked for when it is opened, and its line count is all of them.
  const waiting = !!r.lean;
  const lines = (Array.isArray(r.lines) ? r.lines : []).filter((l) => l && typeof l.text === "string");
  const ids = (l, key) => (Array.isArray(l[key]) ? l[key].filter(Number.isInteger) : []);
  const files = filesOf(r);
  const links = linksOf(r);
  const madeBy = new Set(lines.flatMap((l) => ids(l, "made")));
  const linkedBy = new Set(lines.flatMap((l) => ids(l, "linked")));
  const typed = PTYPED.get("note:" + r.id) || "";
  const refused = refusedOf(r, "note:" + r.id);
  // **"Add a note" ends the box** (#1071, boards 3a-5e), also once it's
  // done: it may be reopened. Add shows once something is written. The
  // field is the person's: drawn again, it keeps what's typed, its caret
  // and an input method's word in progress (#1869 PR 7c).
  return html`<div class="lbl">Notes</div><div class="pnotes">${waiting ? html`<div class="pmore">${notesLost(r) ? "Couldn't get the notes. Open it again to try once more." : "Getting the notes…"}</div>`
    : null}${r.personNotes
    ? html`<div class="pline"><${Linked} text=${r.personNotes}/></div>` : null}${!waiting && Number.isInteger(r.linesMore) && r.linesMore > 0
    ? html`<div class="pmore">${"and " + r.linesMore + " earlier"}</div>` : null}<${Results}
    r=${r} rs=${files.filter((x) => !madeBy.has(x.i))} ls=${links.filter((x) => !linkedBy.has(x.k)).map((x) => x.l)}/>${lines.map((l) => html`${l.text
    ? html`<${Line} by=${l.by} byName=${l.byName} text=${l.text} moved=${l.moved}/>` : null}<${Results} r=${r} rs=${ids(l, "made").map((i) => files.find((x) => x.i === i))
    .filter(Boolean)} ls=${ids(l, "linked").map((k) => links.find((x) => x.k === k)).filter(Boolean).map((x) => x.l)}/>`)}<${Results} r=${r} rs=${[]}
    ls=${[]} more=${Number.isInteger(r.resultsMore) && r.resultsMore > 0 ? r.resultsMore : 0}/>${canNote(r) ? html`<textarea class="pnote"
    data-pnote=${r.id} rows="1" placeholder="Add a note" aria-label="Add a note" value=${typed}></textarea><button class="pnadd" data-note-add=${r.id}
    hidden=${!typed.trim()}>Add</button>${refused ? html`<div class="refused">${refused}</div>` : null}` : null}</div>`;
}
// Whether the viewer adds a note here, or retitles it: their own chat, and
// `authorize`'s rule (`actorMayAct`).
function canNote(r) {
  return ownChat() && !r.approval && (r.legal || []).includes("note") && actorMayAct(r, "note");
}
function canTitle(r) {
  return ownChat() && !r.approval && (r.legal || []).includes("title") && actorMayAct(r, "title");
}
// **A note, added** (#1071): at most NOTE_MAX, said here; it wakes nobody.
function addNoteOnPage(id) {
  const r = rowById(id);
  const note = (PTYPED.get("note:" + id) || "").trim();
  if (!r || !note) return;
  if (noteTooLong(note)) {
    REFUSED.set("note:" + id, { text: "A note is at most " + NOTE_MAX + " characters; this one is " + Array.from(note).length + ".", state: r.state });
    render();
    return;
  }
  sendAct({ type: "act", id, action: "note", note, self: SELF });
  PTYPED.delete("note:" + id);
  REFUSED.delete("note:" + id);
  render();
}
// **A new title** (#1076, LLD proposed 14): one line of at most TITLE_MAX;
// nothing when it didn't change.
function titleOnPage(id, value) {
  const r = rowById(id);
  if (!r) return;
  const title = String(value).replace(/\s+/g, " ").trim();
  if (!title || title === (r.title || r.pointer)) {
    // Put back as it was: a refusal of what was typed no longer stands.
    if ((REFUSED.get(id) || {}).why === "title") {
      REFUSED.delete(id);
      scheduleRender();
    }
    return;
  }
  if (Array.from(title).length > TITLE_MAX) {
    REFUSED.set(id, { text: "A task's title is one line of at most " + TITLE_MAX + " characters.", state: r.state, why: "title" });
    scheduleRender();
    return;
  }
  // Its row has it at once (#1095), and the field shows the row's: painted
  // next frame, so the tap that left the field still lands.
  sendAct({ type: "act", id, action: "title", title, self: SELF });
  PTYPED.delete("title:" + id);
  REFUSED.delete(id);
  scheduleRender();
}
// **The asker's words** (board 3a): who asked and how long ago, then what
// they asked -- on an item someone else asked for.
function About({ r }) {
  const a = r.ask;
  if (!a || typeof a.text !== "string" || !a.text || MINE.has(a.by)) return null;
  const age = relStamp(r.createdAt, Math.floor(Date.now() / 1000));
  return html`<div class="pabout"><div class="pwhen">${String(a.byName || a.by || "") + (age ? " · " + age : "")}</div><${Linked} text=${a.text}/></div>`;
}
// **Handed to you** (board 4e): by whom, while it's yours -- "gave it back"
// when it is your own again, "handed it to you" on someone's gift.
function Handed({ r }) {
  const h = r.handedBy;
  if (!h || MINE.has(h.by) || !isTo(r) || !liveRow(r)) return null;
  const age = relStamp(h.at, Math.floor(Date.now() / 1000));
  return html`<div class="pstatus"><b>${String(h.byName || h.by)}</b>${(r.giverName ? " handed it to you" : " gave it back to you") +
    (age ? " · " + age : "")}</div>`;
}
// **With an agent** (board 5a): who works it, and since when.
function With({ r }) {
  if (!withLive(r)) return null;
  const w = r.with;
  const at = w.state === "claimed" && w.since ? " since " + timeShort(hmIn(personZone(), w.since * 1000)) : "";
  return html`<div class="pstatus">With <b>${String(w.agentName || w.agent)}</b>${" · " + (w.state === "claimed" ? standsMid("started") + at
    : standsMid("asked"))}</div>`;
}
// **An agent offers to take it** (board 4a), on its person's own page while
// nobody works it: Give it to, or No thanks.
function offersOf(r) {
  return ownChat() && isTo(r) && liveRow(r) && !withLive(r) && Array.isArray(r.offers) ? r.offers : [];
}
function Offers({ r }) {
  return offersOf(r).map((o) => {
    const name = String(o.agentName || o.agent);
    return html`<div class="poffer"><div class="pwhen"><b>${name}</b> offers</div><div><${Linked} text=${"I could do that for you" + (o.note
      ? ": " + o.note : ".")}/></div><div class="pacts"><button data-act="offer" data-id=${r.id} data-to=${o.agent} data-yes="1" class="pbtn solid">${
      "Give it to " + name}</button><button data-act="offer" data-id=${r.id} data-to=${o.agent} data-yes="0" class="pbtn">No thanks</button></div></div>`;
  });
}
// A name as the page says it: "you" for the viewer.
function whoName(by, byName) {
  return by && MINE.has(by) ? "you" : String(byName || by || "");
}
// **Reopen, or Not done yet** (boards 4f, 5d, 5e): on its person's own item
// it's Not done yet; on an agent's task, or what you gave, Reopen.
function reopenOf(r) {
  if (!(r.legal || []).includes("reopen") || !actorMayAct(r, "reopen") || !shownAct(r, "reopen")) return null;
  // A person's item, or their agent's task -- also what they posted -- from
  // their own chat only (#1022; #1070; deploy's review of #1081): a group
  // card can be tapped as anyone.
  if ((personal(r) || ownersAgent(r)) && !ownChat()) return null;
  return html`<button data-act="reopen" data-id=${r.id} class="pbtn">${personal(r) && isTo(r) ? "Not done yet" : "Reopen"}</button>`;
}
// **How it ended** (boards 4f, 5d, 5e; LLD proposed 8): done or decided in a
// green band, who and when, with its way back; couldn't, or deleted, in a
// line, with theirs.
function Ended({ r }) {
  const now = Math.floor(Date.now() / 1000);
  const o = r.outcome || {};
  const age = relStamp(o.at || r.updatedAt, now);
  const when = age ? " · " + age : "";
  const acts = (back) => (back ? html`<div class="pacts">${back}</div>` : null);
  if (r.deleted || r.state === "cancelled") {
    const can = (a) => (r.legal || []).includes(a) && actorMayAct(r, a) && shownAct(r, a);
    const back = can("restore") ? html`<button data-act="restore" data-id=${r.id} class="pbtn">Restore</button>` : reopenOf(r);
    // Who deleted it (LLD proposed 8), as Done says who did it.
    const by = o.by ? whoName(o.by, o.byName) : "";
    // **An agent's task is stopped or withdrawn, not deleted** (#1532, B17;
    // step 5's design): as its line says, "Unu - u7 stopped it", "You
    // withdrew". A person's item is deleted.
    const how = r.deleted || personal(r) ? "Deleted" : o.act === "stopped" ? "Stopped" : "Withdrawn";
    return html`<div class="pstatus">${how + (by ? " by " : "")}${by ? html`<b>${by}</b>` : null}${when}</div>${acts(back)}`;
  }
  const doer = String(o.by !== undefined ? whoName(o.by, o.byName)
    : r.with && r.with.state === "closed" ? r.with.agentName || r.with.agent : whoName(r.to, r.toName));
  if (r.state === "closed") {
    // A decision's answer: the outcome's, or an older card's last note.
    const n = lastNote(r);
    const answer = o.act === "decided" ? o.text : !r.outcome && n && n.act === "decided" ? n.text : null;
    return html`<div class="pband"><span class="pcheck" aria-hidden="true"><svg viewBox="0 0 24 24" width="15" height="15"><path
      d="M5 12.5l4.5 4.5L19 7.5"/></svg></span><div class="pbandw">${answer !== null && answer !== undefined
      ? html`<b class="pok">Decided</b>${": " + answer + " · "}<b>${doer}</b>` : html`<b class="pok">${standsAs("done")}</b> by <b>${doer}</b>`}${
      when}</div>${reopenOf(r)}</div>`;
  }
  return html`<div class="pstatus"><b>${doer}</b>${" " + didAs(r.state === "failed" ? "failed" : "handedBack") + when}</div>${acts(reopenOf(r))}`;
}
// **An agent's own task, live** (boards 5b, 5c): the agent, how it stands,
// how long since it was asked, then what was asked.
function agentAge(r) {
  const moved = r.handedBy && r.handedBy.at;
  return (moved ? "moved " : "") + relStamp(moved || r.createdAt, Math.floor(Date.now() / 1000));
}
function AgentAbout({ r }) {
  const waiting = r.state === "claimed" && r.waitName;
  const how = waiting ? standsMid("waiting", r.waitName) : r.state === "claimed" ? standsMid("started") : r.state === "asked"
    ? (r.okName ? "waiting on " + r.okName + "'s OK" : "waiting for an OK") : standsMid(!r.handedBy && isMarker(r) ? "added" : "asked");
  const age = agentAge(r);
  const a = r.ask && typeof r.ask.text === "string" ? r.ask.text : "";
  // **What it waits for** (#1337), in the agent's words, under the ask.
  const [pre, post] = standsAs("waiting", "\u0000").split("\u0000");
  return html`<div class="pabout"><div class="pwhen">${(r.toName || r.to) + " · " + how + (age ? " · " + age : "")}</div>${a
    ? html`<${Linked} text=${a}/>` : null}</div>${waiting && r.waitWhat ? html`<div class="pstatus">${pre}<b>${String(r.waitName)}</b><${Linked}
    text=${post + ": " + r.waitWhat}/></div>` : null}`;
}
function canOpenMove(r) {
  return ownChat() && !r.moving && (r.legal || []).includes("move") && actorMayAct(r, "move");
}
// **Who asked and where, and which agent** (boards 5b-5e): an agent's task
// has no day, time or repeat.
function AgentLine({ r }) {
  return html`<${WhoWhere} who=${r.forName || (r.from && !isMarker(r) ? r.fromName || r.from : "")} room=${r.room}/><div class="pagent"><${Glyph}
    kind="for" size="17"/>${String(r.toName || r.to)}${canOpenMove(r) ? html`<button class="pbtn" style="margin-left:auto" data-pvalue="move">Move to…</button>` : null}</div>`;
}
// **How it stands** (boards 3a, 4a, 4e, 5a-5e), under the title.
function Status({ r }) {
  if (r.deleted || ["closed", "failed", "declined", "cancelled"].includes(r.state)) return html`<${Ended} r=${r}/>`;
  if (r.kind === "agent") return html`<${AgentAbout} r=${r}/>`;
  return html`<${Handed} r=${r}/><${With} r=${r}/><${About} r=${r}/><${Offers} r=${r}/>`;
}
// **Later beside it** (boards 3a-3c): today's steps -- tomorrow, Monday, the
// 1st, Someday -- under one Later, in the window; Now while it's put off.
function Later({ r }) {
  const can = (a) => (r.legal || []).includes(a) && actorMayAct(r, a);
  const w = whenOf(r);
  if (can("later") && ["overdue", "today", "week", "nodate"].includes(w)) {
    const today = ymdIn(personZone(), Date.now());
    const back = laterUntil(nextStep(r), today);
    const said = !back ? "Later · Someday" : "Later · back " + (back === addDays(today, 1) ? "tomorrow" : dayShort(back));
    return html`<button data-act="later" data-id=${r.id} class="pbtn" aria-label=${said}><${Glyph} kind="time" size="17"/>Later</button>`;
  }
  if (can("now") && (w === "later" || w === "someday")) return html`<button data-act="now" data-id=${r.id} class="pbtn">Now</button>`;
  return null;
}
// What a decision's page has picked, and what is written there: kept across
// redraws, until it is sent.
const PICKS = new Map();
const PTYPED = new Map();
// **The one orange button that settles it, with Later** (boards 3a-3c): Mark
// as done on a task, or the flow it opens; a decision's options, Something else and
// Decide; a question's answer and Answer. From the person's own chat only.
function Settle({ r }) {
  if (!personal(r) || !isTo(r) || !LIVE.has(r.state) || r.approval || withLive(r)) return null;
  if (!ownChat()) return html`<div class="hint">From your own chat with your agent.</div>`;
  const can = (a) => (r.legal || []).includes(a) && actorMayAct(r, a);
  if (r.kind === "decision") {
    if (!can("decide")) return null;
    const opts = r.options || [];
    const picked = PICKS.get(r.id) || [];
    const said = opts.length ? "Something else" : "Your answer";
    // The answer is the person's field: drawn again, it keeps what's typed,
    // its caret and an input method's word in progress (#1869 PR 7c).
    return html`${opts.length ? html`<div class="popts">${opts.map((o) => html`<button class="popt" data-opt=${o} data-id=${r.id} aria-pressed=${String(
      picked.includes(o))}>${String(o)}</button>`)}</div>` : null}<textarea class="panswer" data-panswer=${r.id} rows=${opts.length ? 1 : 3}
      maxlength="2000" placeholder=${said} aria-label=${said} value=${PTYPED.get(r.id) || ""}></textarea><div class="pacts"><button data-decide=${r.id}
      class="pbtn solid">${question(r) ? "Answer" : "Decide"}</button><${Later} r=${r}/></div>`;
  }
  // **An offer waiting is the one thing to answer** (board 4a): no Mark as done or
  // Later beside Give it to; the list's circle still ticks it done.
  if (offersOf(r).length) return null;
  const opens = opensOf(r);
  // **"Mark as done"** (#1319, Yuki 2026-10-29): "Done" on a task's page read
  // like "close this view". A flow's own last button still says Done.
  return html`<div class="pacts">${opens ? html`<button class="pbtn solid" data-opens=${r.opens} data-row=${r.id}>${opens}</button>` : can("close")
    ? html`<button data-act="close" data-id=${r.id} class="pbtn solid">Mark as done</button>` : null}<${Later} r=${r}/></div>`;
}
// Decide, or Answer: what is written wins over what is picked; nothing
// sends nothing, and says so.
function decideOnPage(id) {
  const r = rowById(id);
  if (!r) return;
  // Picks in the question's order, not the order they were tapped.
  const picks = PICKS.get(id) || [];
  const note = (PTYPED.get(id) || "").trim() || (r.options || []).filter((o) => picks.includes(o)).join(", ");
  const say = (text, why) => {
    REFUSED.set(id, { text, state: r.state, why });
    render();
  };
  if (!note) return say("Write your answer, then tap " + (question(r) ? "Answer" : "Decide") + ".", "answer");
  if (noteTooLong(note)) {
    return say("A note is at most " + NOTE_MAX + " characters; this one is " + Array.from(note).length + ". Shorten it and tap again.");
  }
  sendAct({ type: "act", id, action: "decide", to: null, self: SELF, note });
  PICKS.delete(id);
  PTYPED.delete(id);
  REFUSED.delete(id);
  render();
}
// **A row's page, drawn by Preact** (#1869 PR 7c), keyed by its row: what's
// typed in its title, its answer and its note, what was picked and the
// menu are that row's, and a facts update draws none of its fields over.
// Its picker is over it, keyed by its kind (PR 7d).
function PageView({ r }) {
  const title = String(r.title || r.pointer);
  const level = markOf(r);
  const refused = refusedOf(r);
  const p = r.pointer;
  return html`<div class="tpage" inert=${!!(EDIT && EDIT.id === r.id && EDIT.pick) || !!(TAGSHEET && TAGSHEET.id === r.id)}><div class="ptop"><button class="back" data-page-back="1">‹ ${backWord()}</button>
    <span class="pkind">${kindWord(r)}</span><span class="pslot"><${Menu} r=${r}/></span></div>${canTitle(r)
    // The page's heading, for a screen reader, while its title is a field.
    ? html`<h1 class="sr-only">${title}</h1><textarea class="ptitle" data-ptitle=${r.id} rows="1" aria-label="Title" value=${PTYPED.has("title:" + r.id)
      ? PTYPED.get("title:" + r.id) : title}></textarea>`
    : html`<h1 class="ptitle">${level ? html`<span class=${"mark " + level}>${level === "stat" ? "Stat" : "Urgent"}</span>` : null}${(level ? " " : "") +
      title}</h1>`}${r.title && p && p !== "list"
    // An agent's pointer says what it works on; a person's own item's is the
    // list. A link where it is one.
    ? html`<div class="pptr">${/^https?:\/\//.test(p) ? html`<a href=${p} target="_blank" rel="noopener">${p}</a>` : String(p)}</div>` : null}${unsavedOf(r)
    ? html`<div class="unsaved">Not saved yet</div>` : null}<${Status} r=${r}/><${Settle} r=${r}/>${refused ? html`<div class="refused">${refused}</div>`
    : null}<div class="hair"></div>${r.kind === "agent" ? html`<${AgentLine} r=${r}/>` : html`<${WhoWhere} who=${r.given ? "" : r.giverName ||
    (r.from && !MINE.has(r.from) && !isMarker(r) ? r.fromName || r.from : "")} room=${r.room}/><${Values} r=${r}/>`}<div class="hair"></div><${TagsLine}
    r=${r}/><${Notes} r=${r}/></div>${EDIT && EDIT.id === r.id && EDIT.pick ? html`<${PagePicker}
    key=${EDIT.pick} kind=${EDIT.pick}/>` : null}${TAGSHEET && TAGSHEET.id === r.id ? html`<${TagSheet} r=${r}/>` : null}`;
}
// **An input method composing** (Japanese, Chinese): its Enter confirms
// the word, and isn't the field's.
function composing(e) {
  return !!(e && (e.isComposing || e.keyCode === 229));
}
// **Grown to what is in it** where `field-sizing` isn't (iOS before 26.2):
// the note and the title, as they're typed in.
function fit(box) {
  let sizes = false;
  try {
    sizes = typeof CSS !== "undefined" && !!CSS.supports && CSS.supports("field-sizing", "content");
  } catch (e) {
    sizes = false;
  }
  if (sizes || !box.style) return;
  box.style.height = "auto";
  box.style.height = box.scrollHeight + "px";
}
function wirePage(list) {
  if (!list.querySelectorAll) return;
  for (const b of list.querySelectorAll("[data-page-back]")) b.onclick = () => closePage();
  for (const b of list.querySelectorAll("[data-page-menu]")) b.onclick = () => {
    PMENU = PMENU === PAGE ? null : PAGE;
    FOCUS = { sel: PMENU ? (deleteActOf(rowById(PAGE) || {}) ? "[data-delete]" : "[data-mark]") : "[data-page-menu]" };
    render();
  };
  // **Make urgent, Make stat, Not urgent** (#1649): sent, and the page stays.
  for (const b of list.querySelectorAll("[data-mark]")) b.onclick = () => {
    sendAct({ type: "act", id: b.dataset.id, action: b.dataset.mark, to: null, self: SELF, note: "" });
    PMENU = null;
    render();
  };
  // **Delete** (#1072): sent, and back to the list.
  for (const b of list.querySelectorAll("[data-delete]")) b.onclick = () => {
    sendAct({ type: "act", id: b.dataset.id, action: b.dataset.delete, to: null, self: SELF, note: "" });
    PMENU = null;
    closePage();
  };
  for (const b of list.querySelectorAll("[data-pvalue]")) b.onclick = () => {
    if (!b.disabled && PAGE) openEdit(PAGE, b.dataset.pvalue);
  };
  wirePop(list);
  for (const b of list.querySelectorAll("[data-opt]")) b.onclick = () => {
    const r = rowById(b.dataset.id);
    if (!r) return;
    const o = b.dataset.opt;
    const had = PICKS.get(r.id) || [];
    PICKS.set(r.id, had.includes(o) ? had.filter((x) => x !== o) : r.pickAny ? had.concat([o]) : [o]);
    // Picked: "Write your answer" no longer stands.
    if ((REFUSED.get(r.id) || {}).why === "answer") REFUSED.delete(r.id);
    render();
  };
  for (const box of list.querySelectorAll(".panswer")) box.oninput = () => PTYPED.set(box.dataset.panswer, String(box.value));
  for (const b of list.querySelectorAll("[data-decide]")) b.onclick = () => decideOnPage(b.dataset.decide);
  for (const box of list.querySelectorAll(".pnote")) {
    fit(box);
    box.oninput = () => {
      PTYPED.set("note:" + box.dataset.pnote, String(box.value));
      fit(box);
      // Add shows once something is written: drawn again, the field as
      // typed.
      render();
    };
    box.onkeydown = (e) => {
      if (!e || e.key !== "Enter" || e.shiftKey || composing(e)) return;
      if (e.preventDefault) e.preventDefault();
      addNoteOnPage(box.dataset.pnote);
    };
  }
  for (const b of list.querySelectorAll("[data-note-add]")) b.onclick = () => addNoteOnPage(b.dataset.noteAdd);
  for (const box of list.querySelectorAll(".ptitle")) {
    if (!box.dataset || !box.dataset.ptitle) continue;
    fit(box);
    box.oninput = () => {
      PTYPED.set("title:" + box.dataset.ptitle, String(box.value));
      fit(box);
    };
    box.onkeydown = (e) => {
      if (!e || e.key !== "Enter" || composing(e)) return;
      if (e.preventDefault) e.preventDefault();
      titleOnPage(box.dataset.ptitle, box.value);
    };
    box.onblur = () => titleOnPage(box.dataset.ptitle, box.value);
  }
}
// **The repeat being edited** (#1022 PR 5, mockup 2e): Repeats' copy, on
// New task or a page (#1075, #1076), which `RepeatEditor` and `wireRepeat`
// read and write across redraws.
let WHEN = null;
const REP_WHAT = [["mon", "Monday"], ["tue", "Tuesday"], ["wed", "Wednesday"], ["thu", "Thursday"], ["fri", "Friday"],
  ["sat", "Saturday"], ["sun", "Sunday"], ["day", "day"], ["weekday", "weekday"], ["weekend_day", "weekend day"]];
// Repeat's choices, and On the…'s first, second, … last.
const REP_TYPES = [["never", "Never"], ["daily", "Daily"], ["weekly", "Weekly"], ["monthly", "Monthly"]];
const REP_NTH = ["first", "second", "third", "fourth", "last"].map((k) => [k, k]);
function repWhatKey(what) {
  return what && typeof what === "object" ? what.day : what === "any_day" ? "day" : what;
}
function repWhatOf(key) {
  return DAY_KEYS.includes(key) ? { day: key } : key === "day" ? "any_day" : key;
}
function dayKeyOf(ymd) {
  return DAY_KEYS[(weekdayOf(ymd) + 6) % 7];
}
// "second" for the 8th to the 14th.
function nthOf(ymd) {
  return ["first", "second", "third", "fourth", "last"][Math.min(Math.floor((ymdParts(ymd)[2] - 1) / 7), 4)];
}
// **A new repeat starts on the item's own day** (mockup 2e): its weekday, or
// its day of the month.
function repDefault(type, day) {
  if (type === "daily") return { type, every: 1 };
  if (type === "weekly") return { type, every: 1, days: [dayKeyOf(day)] };
  return { type, every: 1, on: { each: [ymdParts(day)[2]] } };
}
function whenToday() {
  return ymdIn(personZone(), Date.now());
}
// What Save would send: the day (today, for a repeat with none: LLD §7) and
// the repeat.
function whenPayload() {
  const day = WHEN.day || (WHEN.repeat ? whenToday() : "");
  const due = day ? { day, ...(WHEN.timed && WHEN.at ? { at: WHEN.at } : {}) } : null;
  let repeat = null;
  if (WHEN.repeat) {
    repeat = { rule: WHEN.repeat.rule };
    if (WHEN.ending === "date" && WHEN.repeat.until) repeat.until = WHEN.repeat.until;
  }
  return { due, repeat };
}
// **The repeat's editor, drawn by Preact** (#1869 PR 7d): Repeat, the
// rule (`RepeatRule`, the job editor's too) and when it ends.
function RepeatEditor() {
  const rep = WHEN.repeat;
  const rule = rep && rep.rule;
  const dated = WHEN.ending === "date";
  return html`<div class="lbl">Repeat</div><div class="repsum">${repeatSaid(whenPayload().repeat)}</div><${PickField} cls="reptype" id="reptype"
    kind="list" name="Repeat" value=${rule ? rule.type : "never"} options=${REP_TYPES}/>${rule ? html`<${RepeatRule} rule=${rule}/><div
    class="lbl">End repeat</div><div class="seg2" role="group" aria-label="End repeat"><button data-rep-end="never" aria-pressed=${String(!dated)}>Never</button><button
    data-rep-end="date" aria-pressed=${String(dated)}>On a date…</button></div>${dated ? html`<${PickField} cls="repuntil" id="repuntil" kind="day"
    name="End repeat on" value=${rep.until} shown=${rep.until ? untilSaid(rep.until) : "Pick a day"}/>` : null}` : null}`;
}

