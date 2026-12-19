// **People** (#966; LLD §14): who is in the village, from the seat's facts
// (`village`): the founder labelled "founder", others with the day they
// joined on this phone's clock, and how many agents each has. Invite
// someone is the founder's (`operator`).
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
function villagePeople() {
  return AGENTS && Array.isArray(AGENTS.village) ? AGENTS.village.filter((p) => p && typeof p.name === "string") : [];
}
function personLine(p) {
  const parts = [];
  if (p.founder) parts.push("founder");
  else if (typeof p.joined === "number") {
    const d = new Date(p.joined * 1000);
    parts.push("joined " + d.getDate() + " " + MONTHS[d.getMonth()] + " " + d.getFullYear());
  }
  const n = Number(p.agents) || 0;
  parts.push(n === 1 ? "1 agent" : n + " agents");
  return parts.join(" · ");
}
// **Drawn by Preact** (#1869 PR 5a), as the rest of the Agents tab.
function People() {
  const people = villagePeople();
  return html`${people.length ? html`<div class="sect">People <span class="c">${people.length}</span></div><div class="list">
    ${people.map((p) => html`<${Person} name=${p.name + (p.you ? " (you)" : "")} sub=${personLine(p)}/>`)}</div>` : null}
    <${Visitors}/><${Unidentified}/>
    ${AGENTS.operator === true ? html`<div class="fa"><button class="big" data-invite-open="1">Invite someone</button></div>` : null}
    ${INVITE_OPEN && AGENTS.operator === true ? html`<${InviteSheet}/>` : null}`;
}
// One person's line: who, then what they are here.
function Person({ name, sub, acts }) {
  return html`<div class="item"><div class="mk" aria-hidden="true">👤</div><div class="body"><div class="ti">${name}</div>
    <div class="sub">${sub}</div>${acts}</div></div>`;
}

// **Invite someone** (#966; LLD §15, and Yuki: one tap, no name): a
// one-use, 24-hour link to the newcomer's own first agent, which takes their
// name from their Delta Chat when they join. The harness answers
// `invite.result`: the link and when it ends, or why not.
let INVITE_OPEN = false;
let INVITE_SENT = null;
const INVITE_SAID = new Map();
function InviteSheet() {
  const said = INVITE_SENT ? INVITE_SAID.get(INVITE_SENT) : null;
  const body = INVITE_SENT && !said ? html`<h2>Invite someone</h2><${Wait} title="Making the invite" text="Its agent and its link."/>`
    : said && said.ok ? html`<h2>Here's the invite</h2><p>${said.said}</p><div class="asked">${said.link}</div>
      ${typeof said.until === "number" ? html`<p class="hint">${"It works once, until " + nextWords(said.until, Date.now()) + "."}</p>` : null}`
    : html`<h2>Invite someone</h2>${said ? html`<p class="refused">${said.said}</p>` : null}
      <p>You get a link to send them. Whoever opens it gets their own agent, and it takes the name from their Delta Chat.</p>
      <p class="hint">The link works once, for 24 hours.</p><button class="big" data-invite-send="1">Make an invite link</button>`;
  return html`<div class="scrim" data-scrim="1"><div class="sheet" role="dialog" aria-modal="true" aria-label="Invite someone">
    <div class="grab"></div>${body}<button class="quiet" data-invite-close="1">${said && said.ok ? "Done" : "Close"}</button></div></div>`;
}
function wirePeople(list) {
  if (!list.querySelectorAll) return;
  wireVisitors(list);
  for (const b of list.querySelectorAll("[data-invite-open]")) b.onclick = () => { INVITE_OPEN = true; render(); };
  // **An answer is kept until it is seen**: one that arrives while the sheet
  // is closed shows when it opens again, and closing a sheet that showed its
  // answer starts the next invite afresh. A tap outside closes it too.
  const close = () => {
    INVITE_OPEN = false;
    if (INVITE_SENT && INVITE_SAID.has(INVITE_SENT)) INVITE_SENT = null;
    render();
  };
  for (const b of list.querySelectorAll("[data-invite-close]")) b.onclick = close;
  for (const sc of list.querySelectorAll("[data-scrim]")) sc.onclick = (e) => { if (!e || e.target === sc) close(); };
  for (const b of list.querySelectorAll("[data-invite-send]")) b.onclick = () => {
    // Sent once: a second tap, while the first is answered, sends nothing.
    if (INVITE_SENT && !INVITE_SAID.has(INVITE_SENT)) return;
    const p = { v: 1, kind: "invite.request", request: newRequestId() };
    INVITE_SENT = p.request;
    send(p);
    render();
  };
}
function onInvite(p) {
  if (p.v !== 1 || typeof p.request !== "string" || p.request !== INVITE_SENT) return;
  INVITE_SAID.set(p.request, {
    ok: !!p.ok, said: String(p.said || ""),
    link: typeof p.link === "string" ? p.link : "", until: typeof p.until === "number" ? p.until : null,
  });
}

// **Visitors and Unidentified** (#971 §2.3, §2.6; PR 2b, the mockup Yuki
// approved on 2026-10-23): `visitors` on every seat, `unidentified` on the
// founder's alone. Make visitor sends a line's group and key, once, and
// waits; the answer is said above Visitors.
const VISITOR_WAIT = new Map();
let VISITOR_SAID = null;
// **Not left waiting** (deploy's review of #1196, minor 1): a wait ends when
// its line leaves Unidentified, or a minute on.
function waitingNow(w) {
  return w.live && Date.now() - w.at < 60000;
}
// Read as the facts arrive: drawing is batched, so facts without the line
// may never be drawn before the line comes back.
function endWaitsGone() {
  const lines = new Set(unidentifiedOf().map((u) => u.group + " " + u.key));
  for (const w of VISITOR_WAIT.values()) if (!lines.has(w.k)) w.live = false;
}
function visitorsOf() {
  return AGENTS && Array.isArray(AGENTS.visitors) ? AGENTS.visitors.filter((v) => v && typeof v.name === "string") : [];
}
function unidentifiedOf() {
  if (!AGENTS || AGENTS.operator !== true || !Array.isArray(AGENTS.unidentified)) return [];
  return AGENTS.unidentified.filter((u) => u && typeof u.group === "string" && typeof u.key === "string");
}
// "1A2B…9F": a key's first four and last two, to hold against Delta Chat's.
function shortKey(k) {
  const s = String(k).replace(/\s+/g, "").toUpperCase();
  return s.length > 8 ? s.slice(0, 4) + "…" + s.slice(-2) : s;
}
function Visitors() {
  const vs = visitorsOf();
  return html`${VISITOR_SAID ? VISITOR_SAID.ok ? html`<div class="saved">${VISITOR_SAID.said}</div>`
    : html`<p class="refused">${VISITOR_SAID.said}</p>` : null}
    ${vs.length ? html`<div class="sect">Visitors <span class="c">${vs.length}</span></div><div class="list">${vs.map((v) => {
      const d = new Date(Number(v.since) * 1000);
      const groups = (Array.isArray(v.groups) ? v.groups : []).map(String).join(", ");
      return html`<${Person} name=${v.name} sub=${"visitor in " + groups + " · since " + d.getDate() + " " + MONTHS[d.getMonth()]}/>`;
    })}</div>` : null}`;
}
function Unidentified() {
  const us = unidentifiedOf();
  if (!us.length) return null;
  const waiting = new Set([...VISITOR_WAIT.values()].filter(waitingNow).map((w) => w.k));
  return html`<div class="sect">Unidentified <span class="c">${us.length}</span></div><div class="list">${us.map((u) => {
    const parts = ["key " + shortKey(u.key), "unidentified in " + String(u.group_name || "")];
    const other = Array.isArray(u.visitor_in) ? u.visitor_in.map(String) : [];
    if (other.length) parts.push("a visitor in " + other.join(", "));
    const busy = waiting.has(u.group + " " + u.key);
    return html`<${Person} key=${u.group + " " + u.key} name=${'"' + String(u.name || "") + '" <' + String(u.address || "") + ">"}
      sub=${parts.join(" · ")} acts=${html`<div class="acts"><button class="small" data-visitor-make="1" data-visitor-group=${u.group}
        data-visitor-key=${u.key} disabled=${busy || null}>${busy ? "Making…" : "Make visitor"}</button></div>`}/>`;
  })}</div>`;
}
function wireVisitors(list) {
  for (const b of list.querySelectorAll("[data-visitor-make]")) b.onclick = () => {
    const group = b.dataset.visitorGroup, key = b.dataset.visitorKey;
    if (!group || !key) return;
    const k = group + " " + key;
    // Sent once: a second tap while the first waits sends nothing.
    if ([...VISITOR_WAIT.values()].some((w) => w.k === k && waitingNow(w))) return;
    const p = { v: 1, kind: "visitor.make", request: newRequestId(), group, key };
    VISITOR_WAIT.set(p.request, { k, at: Date.now(), live: true });
    VISITOR_SAID = null;
    send(p);
    render();
  };
}
function onVisitor(p) {
  if (p.v !== 1 || typeof p.request !== "string" || !VISITOR_WAIT.has(p.request)) return;
  VISITOR_WAIT.delete(p.request);
  VISITOR_SAID = { ok: !!p.ok, said: String(p.said || "") };
}

// **The Agents tab's list** (#802; #1869 PR 5a, drawn by Preact): each
// agent a row keyed by the agent, New agent, then the people.
function AgentsView() {
  const agents = AGENTS.agents || [];
  const make = html`<div class="fa"><button class="big" data-go="new-agent" data-new-open="1">New agent</button></div>`;
  if (!agents.length) return html`<div class="empty">No agents yet.</div>${make}<${People}/>`;
  return html`<div class="sect">Your agents <span class="c">${agents.length}</span></div>
    ${agents.map((a) => html`<button key=${a.agent} class="agentrow" data-go=${"agent-" + a.agent}><${Icon} a=${a} size="md"/>
      <span class="main"><span class="name">${String(a.name || a.agent)}</span><span class="line">${(a.envoy ? "Envoy · " : "") + runsLine(a)}</span>
      <span class="line">${OTHERS_LINE}</span></span><span class="chev" aria-hidden="true">›</span></button>`)}${make}<${People}/>`;
}
