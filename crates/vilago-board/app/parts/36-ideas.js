// **The Ideas tab** (#967; docs/designs/2026-10-10-board-lld.md §16): what
// Vilago is, then a fixed list of ideas. A tap drafts the idea's text in the
// chat the person picks (`webxdc.sendToChat`), for them to change and send.
//
// MEASURED on Yuki's Android and desktop (#967, 2026-10-10): the host asks
// which chat and leaves the text there as an unsent draft, and its promise
// resolves at once, before the person picks. So a tap never says "sent": it
// says to pick their agent's chat. Only a failure is news, and a host
// without the call, or one that fails it, shows the text with Copy.
//
// **IDEAS is JSON between the two markers**, so the harness can read it:
// `vilago_board::ideas()`, and `no_idea_is_a_harness_keyword`, which keeps a
// draft from being one of the words the harness answers itself. An idea for
// an `operator` only is shown to one: inviting is theirs (`invite_person`).
const IDEAS = /*ideas*/[
  {"id": "briefing", "mark": "☀️", "title": "I can send you a morning briefing", "line": "News, weather and your calendar every day at 7:00", "text": "Every morning at 7:00, send me a short briefing: the main news, today's weather where I am, and what's on my calendar today."},
  {"id": "shop", "mark": "🛒", "title": "I can browse the web and, if you want, shop for you", "line": "Find it, compare prices, and buy it if you say so", "text": "Find <what> for me online: compare prices and reviews, and send me the best option with a link. If I say yes, buy it for me with my login for that store: the harness asks me again before anything is paid.", "web": true},
  {"id": "inbox", "mark": "📬", "title": "I can watch your inbox and call you", "line": "When a reply you're waiting for lands, I call you", "text": "Watch my Gmail for a reply about <what>. Check every hour, and call me when it arrives."},
  {"id": "birthdays", "mark": "🎂", "title": "I can remember birthdays for you", "line": "A reminder a week before each birthday and anniversary", "text": "Remind me a week before every birthday and anniversary on my calendar. The ones that matter most to me: <names>."},
  {"id": "digest", "mark": "📰", "title": "I can send you a weekly newsletter digest", "line": "The best of your newsletters, every Sunday morning", "text": "Every Sunday at 9:00, read this week's newsletters in my inbox and send me a short digest of the best of them."},
  {"id": "week", "mark": "📅", "title": "I can plan your week with you", "line": "Every Monday, what's coming up and what to get ready", "text": "Every Monday at 8:00, look at my calendar for the week and tell me what's coming up and what I should get ready."},
  {"id": "research", "mark": "🔎", "title": "I can research something for you", "line": "Compare the options and send a short pick with links", "text": "Research <what> for me: compare the main options, and tell me which you'd pick and why, with links.", "web": true},
  {"id": "price", "mark": "🏷️", "title": "I can watch a price for you", "line": "A daily check, and a call or a message when it drops", "text": "Every day, check the price of <what> and tell me when it drops below <price>.", "web": true},
  {"id": "flight", "mark": "✈️", "title": "I can check you in for your flight", "line": "The moment check-in opens, with your boarding passes", "text": "Check me in for my flight <which flight, or my next one>. Find it in my email or calendar, and check in everyone on the booking (ask me first if I'm not travelling with all of them). Do it on the airline's website with my login as soon as check-in opens. Then send me each boarding pass here as a picture or a PDF, with the seat. Don't buy seats, bags or upgrades unless I say so.", "web": true},
  {"id": "race", "mark": "🏃", "title": "I can coach you for a race", "line": "A training plan, with a check-in every Sunday", "text": "Coach me for a race: <which race>, on <date>. Ask me how I train now, make me a plan, and check in with me every Sunday."},
  {"id": "subscriptions", "mark": "💳", "title": "I can find subscriptions you could cancel", "line": "From the receipts in your email", "text": "Look through the receipts in my email for subscriptions I pay for, and tell me which ones I could cancel. Any I'm keeping for sure: <list>."},
  {"id": "goal", "mark": "🎯", "title": "I can give your goal its own agent", "line": "An agent that plans it and reports to you weekly", "text": "I'd like an agent of its own for my goal: <goal>. It would plan it with me and report to me every week. What do you need from me?"},
  {"id": "game", "mark": "🎲", "title": "I can create a game for you to play in your chats", "line": "Tell me the idea; I'll build it from scratch as a chat app", "text": "Create a game for us to play here in our chat, built from scratch as a chat app. The kind of game: <what>. Who's playing: <who>."},
  {"id": "invite", "mark": "👪", "title": "I can help you bring someone into the village", "line": "Invite a friend and give them their own agent", "text": "I'd like to invite someone into the village, with an agent of their own. What do you need from me?", "operator": true}
]/*end ideas*/;
// **The top card** (#1914; Yuki, 2026-11-22): the Vilago logo -- the mark and
// the name -- then Yuki's text, word for word with three typos fixed. Its link
// opens the web site, as the card opens its other links: a webxdc app has no
// navigation of its own, so a button calls `window.open`.
const VILAGO_WEB = "https://vilago.dev";
const HERO_HEAD = "Vilago gives you a clean, well lit place to collaborate with agents";
const HERO_POINTS = [
  "Vilago is open source and is a messaging harness for the open source Delta Chat messaging app",
  "You pick the AI providers - frontier, open weight, local",
  "You control where they run - your computer or a server you control",
  "You decide what data, tools, and services to give to your agents",
  "Agents use cryptographic identity, messages are encrypted, and a network proxy ensures agents never see passwords and keys",
  "Vilago lets you collaborate with multiple agents and people in the same chats",
  "Vilago is messaging forward - send messages in groups and 1:1s, leave voice messages, make live phone calls, send files and photos",
  "Have your agents build their own apps that run in your messaging chats",
];
// The idea last handed to `sendToChat`, the one shown with Copy, and the
// one Copy put on the clipboard.
let IDEA_DRAFTED = null;
let IDEA_COPY = null;
let IDEA_COPIED = null;
// **The web-research ideas need an agent that searches the web** (Yuki, 2026-10-10): one on a
// Claude or ChatGPT subscription, read from the Setup facts as its provider's `kind`.
const WEB_KINDS = ["claude-code", "codex"];
function hasWebAgent() {
  const kinds = new Map(providersOf().map((p) => [p && p.name, p && p.kind]));
  return agentsOf().some((a) => a && WEB_KINDS.includes(kinds.get(a.pinned || a.provider)));
}
function ideasShown() {
  const operator = !!(AGENTS && AGENTS.operator === true);
  const web = hasWebAgent();
  return IDEAS.filter((i) => (!i.operator || operator) && (!i.web || web));
}
// **An idea, drawn by Preact** (#1869 PR 7a), keyed by its id: its row,
// what a tap said under it, and its text with Copy where the host can't
// draft it.
function IdeaRow({ i }) {
  return html`<div class="item" data-idea=${i.id} role="button" tabindex="0"><div class="mk" aria-hidden="true">${i.mark}</div>
    <div class="body"><div class="ti">${i.title}</div><div class="sub">${i.line}</div>${IDEA_DRAFTED === i.id
    ? html`<div class="ideanote">In Delta Chat, pick your agent's chat, then send it.</div>` : null}</div></div>${IDEA_COPY === i.id
    ? html`<div class="ideacopy"><textarea readonly rows="3" data-idea-text=${i.id} value=${i.text}></textarea><button class="quiet"
      data-idea-copy=${i.id}>${IDEA_COPIED === i.id ? "Copied" : "Copy"}</button></div>` : null}`;
}
// **The tab**: the Vilago logo and what it is, then the ideas.
function IdeasView({ ideas }) {
  return html`<div class="hero"><div class="herohead"><${Mark} cls="herologo" gap="vmark-gap-i"/><span class="heroname">Vilago</span></div>
    <h3>${HERO_HEAD}</h3><ul>${HERO_POINTS.map((p) => html`<li>${p}</li>`)}</ul>
    <button class="link herolink" data-hero-web="1">Read more on the web site</button></div><div class="sect">Try an idea</div>
    <div class="list">${ideas.map((i) => html`<${IdeaRow} key=${i.id} i=${i}/>`)}</div>
    <div class="sect">Something wrong?</div><div class="list"><${ReportRow} from="ideas"/></div>`;
}
function renderIdeas() {
  heading("Ideas");
  showTasksParts(false);
  document.getElementById("foot").textContent = "An idea leaves a message in the chat you pick, for you to change and send.";
  const list = document.getElementById("list");
  showView(list, html`<${IdeasView} ideas=${ideasShown()}/>`);
  wireIdeas(list);
}
function wireIdeas(list) {
  if (!list.querySelectorAll) return;
  const byId = (id) => IDEAS.find((i) => i.id === id);
  for (const b of list.querySelectorAll("[data-hero-web]")) b.onclick = () => window.open(VILAGO_WEB, "_blank");
  for (const it of list.querySelectorAll("[data-idea]")) {
    const tap = () => draftIdea(byId(it.dataset.idea));
    it.onclick = tap;
    it.onkeydown = (e) => { if (e && (e.key === "Enter" || e.key === " ")) tap(); };
  }
  for (const b of list.querySelectorAll("[data-idea-copy]")) b.onclick = () => copyIdea(byId(b.dataset.ideaCopy));
  wireReportOpen(list);
}
function draftIdea(idea) {
  if (!idea) return;
  IDEA_COPIED = null;
  const w = typeof webxdc === "undefined" ? null : webxdc;
  if (!w || typeof w.sendToChat !== "function") {
    IDEA_DRAFTED = null;
    IDEA_COPY = idea.id;
    render();
    return;
  }
  IDEA_COPY = null;
  IDEA_DRAFTED = idea.id;
  let p;
  try {
    p = w.sendToChat({ text: idea.text });
  } catch (e) {
    p = Promise.reject(e);
  }
  if (p && typeof p.then === "function") {
    p.then(null, () => {
      IDEA_DRAFTED = null;
      IDEA_COPY = idea.id;
      scheduleRender();
    });
  }
  render();
}
function copyIdea(idea) {
  if (!idea) return;
  // A host with no clipboard: the text is selected, for the person to copy.
  const select = () => {
    const list = document.getElementById("list");
    const box = list.querySelectorAll ? Array.from(list.querySelectorAll("[data-idea-text]")).find((t) => t.dataset.ideaText === idea.id) : null;
    if (box && typeof box.select === "function") box.select();
  };
  const clip = typeof navigator !== "undefined" && navigator.clipboard;
  if (!clip || typeof clip.writeText !== "function") {
    select();
    return;
  }
  clip.writeText(idea.text).then(() => {
    IDEA_COPIED = idea.id;
    scheduleRender();
  }, select);
}

// ---- Report a problem (#2078 PR 3; docs/designs/2026-11-29-report-a-bug.md §6) ----
//
// **One plain item, in Setup's Help and at the end of the Ideas tab.** It asks
// "What went wrong?", then drafts "Report a problem: <what they wrote>" in the
// chat the person picks, with `webxdc.sendToChat`, as an idea is drafted: the
// host asks which chat and leaves it unsent (#967, MEASURED), so it is the
// person's own message once they send it, to their agent. **Nothing is filed
// from the Board, and nothing goes to the harness from it**: the agent drafts
// the report and the card shows it whole, as the plan's section 4 has it. A
// host without `sendToChat`, or one that refuses it, shows the text with Copy.
// The words "Report a problem:" are the ones the skill knows as the person
// asking.
const REPORT_HEAD = "Report a problem: ";
// What was typed (kept only while the card is open: it may be about anything),
// whether the draft was handed to the host, whether Copy is shown instead, and
// where Back goes.
const REPORT = { text: "", drafted: false, copy: false, from: "setup" };
function reportReady() { return REPORT.text.trim().length > 0; }
function reportDraft() { return REPORT_HEAD + REPORT.text.trim(); }
// The row that opens the page, on Setup's front page and on the Ideas tab.
function ReportRow({ from }) {
  return html`<${Row} hook=${{ "data-report-open": from }} disc="!" name="Report a problem"
    line="Something went wrong with vilago? Tell your agent."/>`;
}
function ReportView() {
  const back = REPORT.from === "ideas" ? ["ideas", "Ideas"] : ["setup", "Setup"];
  return html`<div class="page flow"><button class="back" data-go=${back[0]}>‹ ${back[1]}</button><div class="flowname">Report a
    problem</div><p class="lead">What went wrong?</p><textarea class="reporttext" data-report-text="1" rows="5" maxlength="2000"
    aria-label="What went wrong?" placeholder="Say what happened, and what you expected" value=${REPORT.text}></textarea>
    ${REPORT.drafted ? html`<div class="ideanote">In Delta Chat, pick your agent's chat, then send it.</div>` : null}
    ${REPORT.copy ? html`<div class="ideacopy"><textarea readonly rows="4" data-idea-text="report" value=${reportDraft()}></textarea><button
      class="quiet" data-idea-copy="report">${IDEA_COPIED === "report" ? "Copied" : "Copy"}</button></div>` : null}
    <p class="hint">${"Pick your agent's chat, then send it. Nothing is sent from here: your agent writes the report, and shows you every word of it before anything is filed."}</p><div class="fa"><${Button} cls="big" hook=${{ "data-report-draft": "1" }}
    disabled=${!reportReady()}>Draft it in my chat<//></div></div>`;
}
function wireReportOpen(list) {
  if (!list.querySelectorAll) return;
  for (const b of list.querySelectorAll("[data-report-open]")) {
    b.onclick = () => {
      REPORT.from = b.dataset.reportOpen === "ideas" ? "ideas" : "setup";
      REPORT.drafted = false;
      REPORT.copy = false;
      IDEA_COPIED = null;
      go("setup-report");
    };
  }
}
function wireReport(list) {
  if (!list.querySelectorAll) return;
  wireReportOpen(list);
  for (const t of list.querySelectorAll("[data-report-text]")) {
    t.oninput = () => {
      REPORT.text = String(t.value || "");
      REPORT.drafted = false;
      REPORT.copy = false;
      IDEA_COPIED = null;
      render();
    };
  }
  for (const b of list.querySelectorAll("[data-report-draft]")) b.onclick = () => draftReport();
  for (const b of list.querySelectorAll("[data-idea-copy]")) {
    if (b.dataset.ideaCopy === "report") b.onclick = () => copyIdea({ id: "report", text: reportDraft() });
  }
}
function draftReport() {
  if (!reportReady()) return;
  IDEA_COPIED = null;
  const w = typeof webxdc === "undefined" ? null : webxdc;
  if (!w || typeof w.sendToChat !== "function") {
    REPORT.drafted = false;
    REPORT.copy = true;
    render();
    return;
  }
  REPORT.copy = false;
  REPORT.drafted = true;
  let p;
  try {
    p = w.sendToChat({ text: reportDraft() });
  } catch (e) {
    p = Promise.reject(e);
  }
  if (p && typeof p.then === "function") {
    p.then(null, () => {
      REPORT.drafted = false;
      REPORT.copy = true;
      scheduleRender();
    });
  }
  render();
}

// **The bottom bar, on a seat card only** (#932, LLD §2): icons with no text,
// each named for screen readers. Release 1 draws the three tabs it has
// screens for, Scheduled Jobs (#965) and Ideas (#967). A card with no
// `standing` is a group's, or a one-to-one that is nobody's seat, and shows
// its work alone. Work carries the Needs you count.
const BAR = [
  ["tasks", "Work", () => html`<svg viewBox="0 0 24 24" aria-hidden="true"><rect x="4" y="4" width="16" height="16" rx="3"/><path d="M8 12l3 3 5-6"/></svg>`],
  ["jobs", "Scheduled Jobs", () => html`<svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="8.5"/><path d="M12 7.5V12l3 2"/></svg>`],
  ["agents", "People and Agents", () => html`<svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="8" cy="9" r="3"/><circle cx="16" cy="9"
    r="3"/><path d="M3 20c0-3 2.5-5 5-5s5 2 5 5M11 20c0-3 2.5-5 5-5s5 2 5 5"/></svg>`],
  // A toothed cog (#995): the wheel before it read as a ship's.
  ["setup", "Setup", () => html`<svg viewBox="0 0 24 24" aria-hidden="true"><path d=${"M 10.46 4.76 L 10.58 1.90 L 13.42 1.90 L 13.54 4.76 " +
    "A 7.4 7.4 0 0 1 16.03 5.79 L 18.14 3.85 L 20.15 5.86 L 18.21 7.97 A 7.4 7.4 0 0 1 19.24 10.46 L 22.10 10.58 L 22.10 13.42 " +
    "L 19.24 13.54 A 7.4 7.4 0 0 1 18.21 16.03 L 20.15 18.14 L 18.14 20.15 L 16.03 18.21 A 7.4 7.4 0 0 1 13.54 19.24 L 13.42 22.10 " +
    "L 10.58 22.10 L 10.46 19.24 A 7.4 7.4 0 0 1 7.97 18.21 L 5.86 20.15 L 3.85 18.14 L 5.79 16.03 A 7.4 7.4 0 0 1 4.76 13.54 " +
    "L 1.90 13.42 L 1.90 10.58 L 4.76 10.46 A 7.4 7.4 0 0 1 5.79 7.97 L 3.85 5.86 L 5.86 3.85 L 7.97 5.79 A 7.4 7.4 0 0 1 10.46 4.76 Z"}/><circle
    cx="12" cy="12" r="3"/></svg>`],
  // **The Vilago mark** in place of the bulb (#1869): vilago-branding's
  // `logo/vilago-mark.svg` (`Mark`), its colours the sheet's Terracotta and
  // Window glow (`.vmark`).
  ["ideas", "Ideas", () => html`<${Mark} gap="vmark-gap"/>`],
];
// **The bar, drawn by Preact** (#1869 step 8): each tab, the one you're on
// lit, and how many need you on Work.
function Tabs({ sc }) {
  const n = STANDING ? decisionsCount() : 0;
  return BAR.map(([key, label, icon]) => {
    const count = key === "tasks" ? n : 0;
    const on = sc.tab === key;
    return html`<button key=${key} data-tab=${key} class=${on ? "on" : ""} aria-label=${(key === "jobs" && watchesOf().length ? label + " and Watching" : label) + (count ? ", " + count + " need you" : "")}
      aria-current=${on ? "page" : null}>${icon()}${count ? html`<span class="n" aria-hidden="true">${count}</span>` : null}</button>`;
  });
}
function renderTabs(sc) {
  const box = document.getElementById("tabs");
  if (!box) return;
  // **On every page** (#1105, Yuki 2026-10-18): only a group card, with no
  // seat, has none.
  if (!ownChat()) {
    showView(box, null);
    return;
  }
  showView(box, html`<${Tabs} sc=${sc}/>`);
  // **Inert under an open picker** (the final review's I1), as the page is.
  box.inert = Boolean(NEW || (EDIT && EDIT.pick));
  if (!box.querySelectorAll) return;
  for (const b of box.querySelectorAll("[data-tab]")) {
    b.onclick = () => {
      // **An icon goes to its tab's top** (#1105): a task's page closes,
      // and New task's draft is kept for the next + (Yuki, 2026-10-18).
      // Without its open picker or its words (the final review's I1, M4).
      leaveWork();
      go(b.dataset.tab);
    };
  }
}

// A tab or a new info link leaves any previous task and its pickers.
function leaveWork() {
  if (NEW) KEPT_NEW = { ...NEW, pick: null, said: "" };
  NEW = null;
  PAGE = null;
  PMENU = null;
  WHEN = null;
  EDIT = null;
  PICKED = null;
  TAGSHEET = null;
}

// **The Agents tab** (#802): the list, an agent's page, its pages, and New
// agent, from the Agent Config facts. **Each is Preact's** (#1869 PR 5a and
// 5b), keyed by the agent and page it's for, and New agent by its request
// and step. A page drawn afresh -- from another page, agent or tab, not
// redrawn -- starts knowing nothing of its fields or choices (`agentPageFresh`).
let AGENT_VIEW = null;
const AGENT_PAGES = { "": AgentView, icon: IconView, job: JobView, model: ModelFlowView, effort: EffortView, soul: SoulView, remove: RemoveView };
function agentPageFresh(view, a) {
  if (view === IconView) openIcon(a);
  if (view === ModelFlowView) FLOW = null;
  if (view === EffortView) {
    EFFORT_PICK.delete(a.agent);
    EFFORT_APPLIED.delete(a.agent);
  }
  if (view === SoulView) {
    SOUL_DRAFT.delete(a.agent);
    SOUL_BASE.delete(a.agent);
    SOUL_OPENED_AT = LAST_SERIAL;
  }
  if (view === JobView) [JOB_TYPED, JOB_SAVING, JOB_SAID].forEach((m) => m.delete(a.agent));
  // The Remove page starts with nothing typed, and counts asked for again.
  if (view === RemoveView) { REMOVAL.delete(a.agent); ASKED.delete("removal|" + a.agent); }
}
function renderAgents(sc) {
  showTasksParts(false);
  heading(!sc.agent && !sc.page ? "People and Agents" : "");
  document.getElementById("foot").textContent = "";
  const list = document.getElementById("list");
  const a = AGENTS && sc.agent ? (AGENTS.agents || []).find((x) => x.agent === sc.agent) : null;
  const view = !AGENTS ? null : sc.page === "new" ? NewAgentView : !sc.agent ? AgentsView : a ? AGENT_PAGES[sc.page || ""] : null;
  const drawn = view ? (sc.page || "") + ":" + (a ? a.agent : "") : null;
  if (view && a && (AGENT_VIEW !== drawn || !VIEWS.has(list))) agentPageFresh(view, a);
  AGENT_VIEW = drawn;
  if (!view) {
    showView(list, !AGENTS ? html`<div class="empty" key="waiting">${waitingText()}</div>`
      : html`<button class="back" data-go="agents">‹ Agents</button><div class="empty">That is not one of your agents.</div>`);
    wireAgents(list, null);
    return;
  }
  showView(list, html`<${view} a=${a} sc=${sc}/>`);
  wireAgents(list, a);
  if (view === AgentsView) wirePeople(list);
  if (view === IconView) wireIconPage(list, a);
  if (view === NewAgentView) wireNewAgent(list, sc);
  if (a && view !== IconView && view !== AgentView) wireEditors(list, a);
  wireIconOpen(list, a);
}

// **The field being typed in, kept across a redraw**: every update redraws
// the page, and a new field would take the focus with its caret at the
// start -- MEASURED on the Agent Config card, where "gemini" typed into its
// search came out "inimeg". Which field, where its caret was, and how far it
// was scrolled.
// **And the control with the focus** (#1070 polish): a page's Back, a
// value, a picker's sheet, a row -- found again by the key it is drawn with,
// and its row's id where buttons share one, or a redraw drops the focus.
const FOCUS_KEYS = ["tagText", "reportText", "ntitle", "nnote", "pnote", "ptitle", "panswer", "pickSheet", "pageBack",
  "pageMenu", "delete", "pvalue", "pick", "wheel", "calDay", "calMonth", "forPick", "inPick", "set", "none", "newTask",
  "newClear", "newAdd", "quickDay", "noteAdd", "decide", "opt", "act", "sheet", "sheetOpen"];
function typingIn() {
  const a = typeof document !== "undefined" ? document.activeElement : null;
  if (!a || !a.dataset) return null;
  const key = FOCUS_KEYS.find((k) => k in a.dataset);
  if (!key) return null;
  return { key, value: a.dataset[key], id: a.dataset.id, start: a.selectionStart, end: a.selectionEnd, top: a.scrollTop };
}
// **Where the focus goes next** (#1070 polish): a page or a picker opened or
// closed moves it -- to Back, a picker's sheet, the value it was opened
// from, or the row -- in place of keeping the field typed in.
let FOCUS = null;
function focusAfter(list, typing) {
  const f = FOCUS;
  FOCUS = null;
  if (!f) return refocus(list, typing);
  const n = f.row
    ? typeof document !== "undefined" && document.getElementById("row-" + f.row)
    : list.querySelectorAll && Array.from(list.querySelectorAll(f.sel)).find((x) => !f.key || (x.dataset && x.dataset[f.key] === f.value));
  if (!n || !n.focus) return;
  // **Without scrolling** (#2338): a new screen stays at its top and a
  // redraw where it was. The row Back came from is put in view on purpose.
  focusStill(n);
  if (f.row) placeInView(n, "center");
  // At the end of what is written (#1333): a kept draft goes on where it stopped.
  if (f.end) {
    try {
      const at = String(n.value || "").length;
      n.setSelectionRange(at, at);
    } catch (e) {
      // Not a text field.
    }
  }
}
function refocus(list, t) {
  if (!t || !list.querySelectorAll) return;
  const attr = "data-" + t.key.replace(/[A-Z]/g, (c) => "-" + c.toLowerCase());
  const f = Array.from(list.querySelectorAll("[" + attr + "]"))
    .find((n) => n.dataset[t.key] === t.value && (t.id === undefined || n.dataset.id === t.id));
  // **A field Preact kept is as it was** (#1869 PR 7c): its focus, caret and
  // an input method's word in progress are left alone.
  if (!f || !f.focus || f === document.activeElement) return;
  focusStill(f);
  try { f.setSelectionRange(t.start, t.end); } catch (e) { /* not a text field */ }
  if (typeof t.top === "number") f.scrollTop = t.top;
}
// The focus to `n`, the window left where it is.
function focusStill(n) {
  try {
    n.focus({ preventScroll: true });
  } catch (e) {
    n.focus();
  }
}

