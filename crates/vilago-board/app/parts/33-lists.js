// **The page's heading**, one per tab, at the top of its screen (#932).
// **With the Vilago mark before it** (#1869 PR 1), on Setup's front page:
// Preact draws that one, and lets it go for any other.
function heading(text, mark) {
  const h = document.getElementById("sub");
  if (!h) return;
  if (mark && text) showView(h, html`<${Mark} cls="hmark" gap="vmark-gap-h"/>${text}`);
  else {
    leaveView(h);
    h.textContent = text || "";
  }
  h.hidden = !text;
}
// The scope switch is the Work tab's alone.
function showTasksParts(on) {
  const el = document.getElementById("pills");
  if (el) el.hidden = !on;
}
// **The Work title line, on a seat card only** (#1074, mockup 1a): "Work",
// how many are in the list shown, and Mine | Agents | Others. A group's card
// holds its own chat's rows, and has none.
const MODES = [["mine", "Mine"], ["agents", "Agents"], ["others", "Others"]];
// Drawn by Preact (#1869 step 8).
function WorkTop() {
  return html`<div class="worktop"><h1 class="pt">Work <span class="cnt">(${listCount(MODE)})</span></h1><div class="seg3" role="group"
    aria-label="Whose work">${MODES.map(([k, l]) => html`<button key=${k} data-mode=${k} aria-pressed=${String(MODE === k)}>${l}</button>`)}</div></div>`;
}
function renderScope() {
  const box = document.getElementById("pills");
  if (!box) return;
  showView(box, STANDING ? html`<${WorkTop}/><${TagBar}/>` : html`<${TagBar}/>`);
  if (!box.querySelectorAll) return;
  wireTagBar(box);
  if (!STANDING) return;
  for (const b of box.querySelectorAll("[data-mode]")) b.onclick = () => { MODE = b.dataset.mode; render(); };
}
// **A decision for the viewer** (#1074, mockup 1a): an approval they
// decide, or their own live decision or question -- unless they put it off,
// when it is in Later or Someday, as a task is (the final review's I1).
function decisionRow(r) {
  if (needsOk(r)) return true;
  if (!(mine(r) && r.kind === "decision" && liveRow(r) && !withLive(r))) return false;
  return !(r.later && ["later", "someday"].includes(whenOf(r)));
}
// What the Decisions section holds, and the Work badge counts: its rows and
// what waits with no row (confirmations, new agents).
function decisionsCount() {
  return ROWS.filter(decisionRow).length + waitingCount();
}
// **Which list a seat card's row is in** (#1074, mockups 1a-1c): its own
// items in Mine, what an agent works for them in Agents (an item handed to
// one stands for the child working it), what they gave someone in Others.
// Null for that child.
function listOf(r) {
  if (decisionRow(r)) return "mine";
  if (r.given) return "others";
  if (mine(r)) return withLive(r) ? "agents" : "mine";
  // A live child: its item stands for it. Once it ended, it is Agents'
  // history like any other (the final review's I2).
  if (r.parent && liveRow(r) && ROWS.some((x) => x.id === r.parent && mine(x))) return null;
  return "agents";
}
// The live window: overdue, today and the next 7 days.
const WINDOW = ["overdue", "today", "week"];
// **A gift its giver can still move** (#1022 PR 6; the final review's
// I3): live, said not for me, or not done.
function gaveOpen(r) {
  return liveRow(r) || (r.state === "declined" && !r.deleted) || r.state === "failed";
}
// How many the list `mode` shows live: for Mine, Decisions and the window.
function listCount(mode) {
  // **A tag filter counts what it shows** (#2080).
  const rows = taggedRows(ROWS);
  if (mode === "mine") {
    return (TAGSEL ? rows.filter(decisionRow).length : decisionsCount()) +
      rows.filter((r) => listOf(r) === "mine" && mine(r) && liveRow(r) && !decisionRow(r) && WINDOW.includes(whenOf(r))).length;
  }
  if (mode === "others") return rows.filter((r) => listOf(r) === "others" && gaveOpen(r)).length;
  return rows.filter((r) => liveRow(r) && listOf(r) === mode).length;
}

// **Every screen opens at the top** (#2338). The window is the app's only
// scroller, and a redraw keeps its scroll, so a screen drawn in place of
// another began where that one was scrolled to. Every drawing comes here, so
// here is the one rule: the screen drawn last (`drawnKey`), and when the one
// just drawn is another, the window goes to its top. After drawing, since a
// link opens its row's page as Work is drawn. A redraw of the same screen --
// new facts, typing, a picker or a sheet opening or closing -- never scrolls.
// What the screen asks to have in view (`placeInView`) is placed after that.
let DRAWN = null;
let PLACE = null;
function render() {
  PLACE = null;
  drawScreen();
  const key = drawnKey();
  if (key !== DRAWN) {
    // The first screen is where the window already is: at its top.
    if (DRAWN !== null) toTop();
    DRAWN = key;
  }
  // A field's picker, over whatever the screen is (#1982).
  drawField();
  const p = PLACE;
  PLACE = null;
  if (p && typeof p.el.scrollIntoView === "function") p.el.scrollIntoView({ block: p.block });
}
// **Which screen was drawn**: a frozen one, or what the hash names with the
// row whose page is open -- the tab, a request's or a confirmation's, What's
// left for a tag, an agent and its page, Watching's section, and Setup's page,
// flow and what it is for.
function drawnKey() {
  if (OUTDATED) return REPLACED_TOLD ? "replaced" : "coming";
  if (VISITOR_ADDRS.includes(SELF)) return "visitor";
  return JSON.stringify([screen(), PAGE]);
}
function toTop() {
  if (typeof window === "undefined" || typeof window.scrollTo !== "function") return;
  window.scrollTo(0, 0);
  // New task's lock, taken as this screen was drawn, lets go at its top too.
  if (PAGE_LOCK) PAGE_LOCK = { x: 0, y: 0 };
}
// **Put `el` in view once the screen is drawn** (#2338): after the top, so a
// row a link names, the row Back came from and Watching's section stay where
// they are placed. The last one asked for wins.
function placeInView(el, block) {
  if (el) PLACE = { el, block };
}
function drawScreen() {
  // **A frozen card stays frozen, whoever asked for the paint** (#531). The
  // paint runs on the next frame, so facts that arrived before the card was
  // replaced -- or found itself out of date -- queued one that fires AFTER
  // the outdated screen was drawn, and drew the rows back over it.
  const list = document.getElementById("list");
  const pending = !OUTDATED && !VISITOR_ADDRS.includes(SELF) && followLink();
  // **Only New task's sheet holds the page still** (#1907): any other screen
  // -- another tab, a request's, the replaced card -- is drawn free.
  if (!newTaskShows()) lockPage(false);
  // The frozen screens and a visitor's are Preact's (#1869 PR 7a).
  if (OUTDATED || VISITOR_ADDRS.includes(SELF)) leaveView(document.getElementById("sub"));
  if (OUTDATED) {
    // **Which freeze it is** (#1797): "replaced" names a card the harness
    // has already superseded, so the newer one is below in the chat; a
    // newer facts stamp alone says only that a new board is on its way.
    if (REPLACED_TOLD) renderOutdated();
    else renderOnItsWay();
    return;
  }
  // **A visitor of the group can't read its board** (#971 7b; Yuki,
  // 2026-10-24): the harness names each by the selfAddr this card has for
  // them.
  if (VISITOR_ADDRS.includes(SELF)) {
    renderForAVisitor();
    return;
  }
  const sc = screen();
  renderTabs(sc);
  if (pending) {
    heading("");
    showTasksParts(false);
    document.getElementById("foot").textContent = "";
    const late = LINK_WAIT && Date.now() - LINK_WAIT >= NOTES_WAIT_MS;
    showView(list, html`<button class="back" data-go="work">‹ Tasks</button><div class="empty">${late
      ? html`Couldn’t get this item. <button class="link" data-link-retry>Try again</button>`
      : "Getting this item…"}</div>`);
    for (const b of list.querySelectorAll("[data-go]")) b.onclick = () => go("work");
    for (const b of list.querySelectorAll("[data-link-retry]")) b.onclick = () => { LINK_WAIT = 0; render(); };
    return;
  }
  // Away from the Agents tab, its icon page is drawn afresh when it's back;
  // and the Jobs tab, with nothing open.
  if (sc.tab !== "agents") AGENT_VIEW = null;
  if (sc.tab !== "jobs") JOBS_SHOWN = false;
  if (sc.tab === "jobs") {
    renderJobs(sc);
    return;
  }
  if (sc.tab === "ideas") {
    renderIdeas();
    return;
  }
  if (sc.tab === "agents") {
    renderAgents(sc);
    return;
  }
  if (sc.tab === "setup") {
    renderSetup(sc);
    return;
  }
  if (sc.page === "approve" || sc.page === "confirm") {
    renderApproval(sc);
    return;
  }
  // **What's left for a tag** (#2080): a page of its own, unless a row of it is
  // open, whose page is Work's.
  if (sc.page === "left" && !PAGE && !NEW) {
    renderLeft(sc);
    return;
  }
  renderWork();
}

function renderWork() {
  const list = document.getElementById("list");
  // **No empty board while there is none to draw** (#2221): while the
  // replay is checked, or once the wait is long enough to say what it is
  // for, the line that says so (`waitingText`).
  if (waitingShown()) {
    heading("");
    showTasksParts(false);
    document.getElementById("foot").textContent = "";
    showView(list, html`<div class="empty" key="waiting">${waitingText()}</div>`);
    return;
  }
  // **The page** (#1076): a row opened, while it is in the facts. One that
  // left takes its menu and picker with it, before a refused New task is
  // looked at: what was being edited is gone.
  if (PAGE && !rowById(PAGE)) {
    PAGE = null;
    PMENU = null;
    if (!NEW) {
      EDIT = null;
      PICKED = null;
      WHEN = null;
    }
  }
  // Nor over a kept draft (#1105's final review, I2): it waits for that one.
  if (!NEW && NEW_REFUSED && !WHEN && !PAGE && !KEPT_NEW && STANDING) {
    NEW = NEW_REFUSED;
    NEW_REFUSED = null;
  }
  // **New task** (#1075; #1333, option D): a sheet over the list, which
  // stays in view under it -- dimmed and inert, with Mine | Agents | Others
  // and the bar.
  if (NEW && STANDING) {
    heading("");
    showTasksParts(true);
    renderScope();
    document.getElementById("pills").inert = true;
    document.getElementById("tabs").inert = true;
    document.getElementById("foot").textContent = "";
    // **New task, drawn by Preact** (#1869 PR 7d), over the list as it
    // stands, dimmed and inert: an update draws what changed, and never
    // over what's typed (`NewTask`).
    const typing = typingIn();
    showView(list, html`<div class="qunder" inert aria-hidden="true"><${Under} key=${MODE} rows=${FACT_ROWS}/></div><${NewTask}/>`);
    wireNew(list);
    focusAfter(list, typing);
    return;
  }
  NEW = null;
  // The next sheet opens with no fades of this one's (j2's nit on #2006).
  CHIP_EDGES = "";
  document.getElementById("pills").inert = false;
  // **A link opens its row's page, once per link** (#899's `#row-<id>`): the
  // fragment can stay in the URL after Back. An update must not reopen it.
  const linked = LINK_HASH.startsWith("row-") ? LINK_HASH.slice(4) : "";
  // Not on the way back from a finished flow: that row is outlined, not opened.
  const r = linked && rowById(linked);
  if (r && LINK_HASH !== HASH_PAGED && !FINISHED_FLOW) {
    HASH_PAGED = LINK_HASH;
    // An approval outside the visible lists has no row to outline.
    if (!r.approval || !ROWS.includes(r)) {
      PAGE = linked;
      if (r.lean) NOTES_ASKED.delete(r.id + ":" + r.lean);
    }
    // A group card's Done fold, opened once for a link to a row in it:
    // closing it keeps it closed.
    if (!STANDING && sectionOf(r) === "done") FOLDS.add("groupdone");
    // **On a seat card, in the row's own list** (#1022 PR 3), once: the
    // switches stay the person's after.
    if (STANDING) {
      MODE = listOf(r) || "agents";
      if (MODE !== "mine" && !liveRow(r)) FOLDS.add(MODE);
      if (MODE === "mine" && !liveRow(r)) FOLDS.add(r.deleted ? "deleted" : "done");
    }
  }
  if (PAGE) {
    heading("");
    showTasksParts(false);
    // The bar stays, Work lit (#1105): drawn above, before a link set the page.
    document.getElementById("foot").textContent = "";
    // **The page, drawn by Preact** (#1869 PR 7c), keyed by its row, its
    // picker over it.
    const typing = typingIn();
    // A lean row's notes put back once they have come, and asked for until
    // then (#2221 part F3).
    const r = fullRow(rowById(PAGE));
    if (r.approval && ownChat()) return renderApproval({ page: "approve", row: PAGE });
    askRowNotes(r);
    showView(list, html`<${PageView} key=${r.id} r=${r}/>`);
    wireWork(list);
    wirePage(list);
    wireTags(list);
    focusAfter(list, typing);
    return;
  }
  // A seat card's heading is on its title line (`renderScope`).
  heading(STANDING ? "" : "Work");
  showTasksParts(true);
  renderScope();
  // A card that is nobody's seat -- a group's -- says where the rest is.
  document.getElementById("foot").textContent = FINISHED_FLOW
    ? CLOSE_TEXT
    : STANDING
    ? MODE === "mine" ? "" : "Only chats you're in."
    : "Your agents and setup are in your own chat with each of your agents.";
  // **The list, drawn by Preact** (#1869 PR 7b): each row keyed by its id,
  // so a facts update redraws only what changed in it, and each list by its
  // mode, so a row in Mine is never Agents' node.
  const typing = typingIn();
  showView(list, STANDING ? html`<${SeatList} key=${MODE} linked=${linked}/><div class="fabroom"></div><${Fab}/>`
    : html`<${GroupList} linked=${linked}/>`);
  wireWork(list);
  focusAfter(list, typing);
  focusHashRow();
}

// **A list's heading**: its name, and how many.
function ListSect({ hot, label, n }) {
  return html`<div class=${hot ? "sect hot" : "sect"}>${label + " "}<span class="c">${n}</span></div>`;
}
// A list of rows, each keyed by its id, as one section draws them.
function Rows({ rows, sect, lead }) {
  return html`<div class="list">${lead}${rows.map((r) => html`<${Item} key=${r.id} r=${r} sect=${typeof sect === "function" ? sect(r) : sect}/>`)}</div>`;
}

// **A group's card** (#932; #1074, LLD proposed 6): one list of its own
// chat's live rows, what needs the viewer first, then the last 20 that
// ended, folded.
function GroupList({ linked }) {
  const live = [];
  const done = [];
  for (const r of taggedRows(ROWS)) (sectionOf(r) === "done" ? done : live).push(r);
  // **Then a marked row** (#1649): stat, then urgent, then the rest.
  const rank = (r) => (sectionOf(r) === "you" ? 0 : 1 + markRank(r));
  // Stable: within each, the order the harness sent.
  live.sort((a, b) => rank(a) - rank(b));
  done.sort(byMoved);
  let shownDone = done.slice(0, DONE_SHOWN);
  // The row a link names is shown even when it is older than the last 20;
  // its fold is opened once, with the link (`renderWork`).
  const old = done.find((r) => r.id === linked);
  if (old && !shownDone.includes(old)) shownDone = shownDone.concat([old]);
  // **What waits with no row comes first** (#840 PR 3): a confirmation and a
  // proposed new agent have no row, and listed here each stays reachable.
  const any = live.length || waitingCount();
  return html`${any ? html`<${Rows} lead=${html`<${Waiting}/>`} rows=${live} sect=${(r) => (sectionOf(r) === "you" ? "you" : "progress")}/>` : null}${
    shownDone.length ? html`<details class="donebox" data-fold="groupdone" open=${FOLDS.has("groupdone")}><summary><${ListSect} label="Done"
    n=${done.length > DONE_SHOWN ? "last " + DONE_SHOWN : done.length}/></summary><${Rows} rows=${shownDone} sect="done"/></details>` : null}${
    !any && !shownDone.length ? html`<div class="empty">${emptyOf("No work yet.")}</div>` : null}<${Envoys}/>`;
}

// **A group's envoys** (#971): read-only, with their notes when asked.
function Envoys() {
  if (STANDING || !ENVOYS.length) return null;
  return html`<${ListSect} label="Envoys" n=${ENVOYS.length}/><div class="list">${ENVOYS.map((e) => {
    const a = String(e.agent), notes = ENVOY_NOTES.get(a);
    return html`<div class="envoy" key=${a}><div class="name">${String(e.name || a) + " · " + String(e.whose ?? "") + "'s envoy"}</div>
      <p class="hint">${String(e.promise ?? "")}</p><div class="lbl">Its Job</div><div class="val">${String(e.title || (e.details ? "No title"
      : "It has no Job yet."))}</div>${e.details ? html`<div class="et">${String(e.details)}</div>` : null}${notes ? (notes.length ? notes.map((n) => {
      const o = ENVOY_NOTES.get(a + "/" + n.name);
      return html`<button class="small" data-envoy-note=${a} data-note=${n.name} data-at=${Number(n.at)}>${String(n.name)}</button><span
        class="hint">${age(Number(n.at))}</span>${o ? html`<div class="et">${String(o.text) + (o.shortened ? "\n… (shortened)" : "")}</div>` : null}`;
    }) : html`<div class="hint">No notes here yet.</div>`) : null}<button class="small" data-envoy-notes=${a}>${notes ? "Ask again" : "Notes here"}</button></div>`;
  })}</div>`;
}

// **A seat card's Work tab** (#1022 PR 3; #1074, mockups 1a-1c): Mine,
// Agents or Others.
function SeatList({ linked }) {
  return MODE === "agents" ? html`<${AgentWork}/>` : MODE === "others" ? html`<${OthersWork}/>` : html`<${MineWork}/>`;
}
// **The list under New task**, drawn again only when the facts bring new
// rows (j2's nit on #2006): what's typed and picked in the sheet changes
// nothing under it, so a keystroke draws only the sheet. It's dimmed and
// inert, so nothing in it changes otherwise; a new mode is a new one.
class Under extends preact.Component {
  shouldComponentUpdate(p) {
    return p.rows !== this.props.rows;
  }
  render() {
    return html`<${SeatList}/>`;
  }
}
// **+**, with a dot while a draft with words waits for it (#1333).
function Fab() {
  const kept = hasWords(KEPT_NEW);
  return html`<button class="fab" data-new-task="1" aria-label=${kept ? "Add a task, a draft waiting" : "Add a task"}>${kept
    ? html`<span class="dot" aria-hidden="true"></span>` : null}<svg viewBox="0 0 24 24" width="26" height="26" aria-hidden="true"><path
    d="M12 5v14M5 12h14"/></svg></button>`;
}
// **Mine** (#1074, mockup 1a): Decisions, then the next 7 days by day --
// overdue and today first -- then Later (dated past the week, or put off to
// a day) and Someday (no date, or put off to Someday), then Done and Deleted,
// folded. **An incomplete task is always in sight** (#1127; Yuki,
// 2026-10-19): only what is finished folds. An item an agent works is in
// Agents; a gift in Others.
function MineWork() {
  // **A tag filter** (#2080): what carries the tag; nothing waits with no row.
  const waitingN = TAGSEL ? 0 : waitingCount();
  const decide = taggedRows(ROWS).filter(decisionRow).sort(byMade);
  const live = taggedRows(ROWS).filter((r) => listOf(r) === "mine" && mine(r) && liveRow(r) && !decisionRow(r));
  const by = { overdue: [], today: [], week: [], nodate: [], later: [], someday: [] };
  for (const r of live) by[whenOf(r)].push(r);
  const week = by.overdue.concat(by.today, by.week).sort(byDue);
  // **No date is Someday** (Yuki, 2026-10-15). The harness pages only what
  // was put off to Someday; an undated item is always in the facts.
  const putOff = (r) => !!(r.later && !r.later.until);
  const ended = taggedRows(ROWS).filter((r) => mine(r) && !liveRow(r));
  return html`${decide.length || waitingN ? html`<${ListSect} hot label="Decisions" n=${decide.length + waitingN}/><${Rows} lead=${html`<${Waiting}/>`}
    rows=${decide} sect="you"/>` : null}${week.length ? html`<${ListSect} label="Next 7 days" n=${week.length}/><${Rows} rows=${week} sect="week"/>` : null}
    <${Paged} open name="later" label="Later" rows=${by.later} order=${byBack} sect="later"/><${Paged} open name="someday" label="Someday"
    rows=${taggedRows(merged(by.someday.concat(by.nodate), "someday"))} counted=${counting(COUNTS.someday)} order=${byMoved} sect="later" paged=${putOff}/>
    <${Paged} name="done" label="Done" rows=${taggedRows(merged(ended.filter((r) => !r.deleted), "done"))} counted=${counting(COUNTS.done)}/><${Paged} name="deleted"
    label="Deleted" rows=${taggedRows(merged(ended.filter((r) => r.deleted), "deleted"))} counted=${counting(COUNTS.deleted)}/>${!decide.length && !waitingN && !live.length
    && !ended.length ? html`<div class="empty">${emptyOf("Nothing to do. Tap + to add a task, or ask one of your agents.")}</div>` : null}`;
}
// **Others** (#1074, mockup 1c): what the person gave other people, by its
// day, with Done folded and paged.
function OthersWork() {
  const live = taggedRows(ROWS).filter((r) => listOf(r) === "others" && gaveOpen(r)).sort(byDue);
  const ended = taggedRows(merged(ROWS.filter((r) => listOf(r) === "others" && !gaveOpen(r)), "others"));
  return html`<div class="lede">What you've given other people</div>${live.length ? html`<${Rows} rows=${live} sect="given"/>`
    : ended.length ? null : html`<div class="empty">${emptyOf("Nothing given yet.")}</div>`}<${Paged} name="others" label="Done" rows=${ended} counted=${counting(COUNTS.others)}/>`;
}
// **Agents** (#1074, mockup 1b): what the person's agents are working on --
// their own work in every chat the person is in, and what the person gave
// them -- newest made first, with Done folded and paged.
function AgentWork() {
  // **Stat, then urgent, first** (#1649), each newest made first.
  const live = taggedRows(ROWS).filter((r) => listOf(r) === "agents" && liveRow(r)).sort((a, b) => markRank(a) - markRank(b) || byMade(a, b));
  const ended = taggedRows(ROWS).filter((r) => listOf(r) === "agents" && !liveRow(r));
  // "No work yet." only when Done is empty too, as Others says it.
  return html`<div class="lede">What your agents are working on</div>${live.length ? html`<${Rows} rows=${live} sect="agents"/>`
    : ended.length ? null : html`<div class="empty">${emptyOf("No work yet.")}</div>`}<${Paged} name="agents" label="Done" rows=${taggedRows(merged(ended, "agents"))}
    counted=${counting(COUNTS.agents)}/>`;
}
// How an agent's work stands, on its row: on it, not started, or waiting.
function agentLine(r) {
  if (mine(r) && r.with) return standsAs(r.with.state === "claimed" ? "started" : "asked") + " · you gave it";
  if (r.state === "claimed") return (r.waitName ? standsAs("waiting", r.waitName) : standsAs("started")) + roomNote(r);
  if (r.state === "asked") return happening(r) + roomNote(r);
  return (r.handedBy ? standsAs("asked") + " · " + agentAge(r) : standsAs(isMarker(r) ? "added" : "asked")) + roomNote(r);
}
// How a gift stands, on its row: "Sam is working on it", "Sam hasn't answered
// yet", and, for its giver to move, "Mia: not for me" or "Sam couldn't finish".
function otherLine(r) {
  const who = String(r.toName || r.to);
  if (!liveRow(r)) return happening(r) + roomNote(r);
  if (r.state === "claimed") return who + " is " + (r.waitName ? standsMid("waiting", r.waitName) : standsMid("started")) + roomNote(r);
  return who + " hasn't answered yet" + roomNote(r);
}
// **An agent's short name**, for its row's lead (#1074, mockup 1b: "j2"):
// its serial, from the row's own field rather than read out of its name
// (#1299), where "j3 - Area51" would give "Area51". All of a serial with a
// number, "ak12"; a chosen one, "scout", by its first 3 letters.
function agentShort(serial) {
  const s = String(serial || "").trim();
  return /^[a-z]{1,4}[0-9]+$/i.test(s) ? s : Array.from(s).slice(0, 3).join("") || "?";
}
// The first letter of a name, for a row's lead: a whole character, also an
// emoji's two halves.
function initialOf(name) {
  return (Array.from(String(name || "").trim())[0] || "?").toUpperCase();
}

// **A list of rows, with "Show 20 more"** (#1022 PR 3; #1074; #1127): Done
// and Deleted folded, as Agents' and Others' Done are, or open, as Mine's
// Later and Someday are; with how many it has in all, and nothing with no
// rows. `paged` says which of `rows` the harness pages (`counted` of them):
// "Show 20 more" goes on from the oldest of those, never from a row the
// harness doesn't list -- while the harness counted more than are shown, no
// page is on its way and the last one did not say there are no more.
function Paged({ open, name: k, label, rows, counted, order = byMoved, sect = "done", paged = () => true }) {
  if (!rows.length) return null;
  rows.sort(order);
  const inList = rows.filter(paged);
  const listed = Math.max(counted || 0, inList.length);
  const cursor = inList[inList.length - 1];
  const body = html`<${Rows} rows=${rows} sect=${sect}/>${inList.length < listed && cursor && !MORE_ASKED.has(k) && !NO_MORE.has(k)
    ? html`<button class="linkbtn more" data-more=${k} data-before=${cursor.id}>Show 20 more</button>` : null}`;
  const head = html`<${ListSect} label=${label} n=${listed + rows.length - inList.length}/>`;
  return open ? html`${head}${body}` : html`<details class="donebox" data-fold=${k} open=${FOLDS.has(k)}><summary>${head}</summary>${body}</details>`;
}


