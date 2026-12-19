// **A connection's page**: who it's signed in as, where its key goes, what
// agents see, its rules to change, Replace the key, and Disconnect.
// `PONTO_PAGE` is the rules being changed, from the facts when it opens.
const PONTO_PAGE = { id: null, rule: null, groups: false, region: "" };
// **Change rules sent, by connection**: what was sent, and what the harness
// said once it answered (`null` until then).
const PONTO_SAID = new Map();
// **Its frame** (#1869 PR 3): back to Setup, what's on it, and its buttons
// at the foot when it has any.
function ConnPage({ acts, children }) {
  return html`<div class="page flow"><button class="back" data-go="setup">‹ Setup</button>${children}${
    acts ? html`<div class="fa">${acts}</div>` : null}</div>`;
}
function ConnectionView({ sc }) {
  // **Each connection's page is its own** (#1869 PR 3): keyed by its id, so
  // Preact draws another's afresh rather than reusing this one's elements,
  // and a fold opened by hand here isn't open there.
  if (sc.shared) return html`<${SharedView} sc=${sc}/>`;
  const c = pontoConnection(sc.id);
  const gone = DISCONNECT.get("ponto|" + sc.id);
  if (!c) {
    return html`<${ConnPage} key=${"c:" + sc.id}><p class="lead">${gone && gone.said !== null && gone.ok !== false
      // **One that took no key** (Ponto step 10c2; j2's F1 on #1499): none
      // to revoke.
      ? (gone.keyless === true ? "Disconnected. It took no key, so there's nothing to revoke."
        : "Disconnected. The harness doesn't hold its key any more. Revoke it where you made it: a task for that is on your list.")
      : "This connection isn't here any more."}</p><//>`;
  }
  const m = pontoMcp(c);
  if (PONTO_PAGE.id !== c.id) {
    Object.assign(PONTO_PAGE, { id: c.id, rule: pontoRule(c.rule), groups: c.groups === true, region: pontoRegionOf(c) });
  }
  const sees = pontoSees(c);
  const local = pontoLocal(c);
  // **One service, more accounts** (#1828): the front page's one row says
  // "N accounts"; its page lists each, this one marked, with Add another
  // (a by-hand connection of the same service is `<id>-2`).
  const accts = pontoAccounts(c.id);
  // **One that takes no key** (Ponto step 10c2): where it reaches instead.
  const keyless = !!local && local.keyless === true;
  const said = PONTO_SAID.get(c.id);
  const saving = !!said && said.said === null;
  const region = pontoRegionChange(c);
  const sent = !!said && said.ok === true && said.rule === PONTO_PAGE.rule && said.groups === PONTO_PAGE.groups &&
    (!region.asked || said.region === region.typed);
  const changed = !region.bad && (PONTO_PAGE.rule !== pontoRule(c.rule) || PONTO_PAGE.groups !== (c.groups === true) ||
    region.changed);
  const name = pontoName(c);
  // **What its agents call it** (#1748): its id, which `call_api` takes. A
  // Stripe by hand is `stripe-2`, not `stripe`.
  const body = html`<h2>${name}</h2>${typeof c.signed_in_as === "string" && c.signed_in_as
    ? html`<div class="acctstrip">Signed in as <b>${c.signed_in_as}</b></div>` : null}
    ${pontoOn() ? null : html`<p class="note bad">Off: the way out isn't running, so your agents can't use it.</p>`}
    ${accts.length > 1 ? html`<div class="sect">${accts.length + " accounts"}</div>${accts.map((a) => a.id === c.id
      ? html`<div class="acctrow"><span class="main"><span>${pontoName(a)}</span><span class="line">${"This one · " + pontoLine(a)}</span></span></div>`
      : html`<button class="acctrow" data-ponto-page=${a.id}><span class="main"><span>${pontoName(a)}</span>
          <span class="line">${pontoLine(a)}</span></span><span class="chev" aria-hidden="true">›</span></button>`)}
      <button class="small addacct" data-setup-open="ponto-new">Add another</button>` : null}
    <dl class="facts"><dt>Your agents call it</dt><dd>${String(c.id)}</dd>${keyless
      ? html`<dt>Its key</dt><dd>It takes none.</dd><dt>It reaches</dt><dd>${pontoHosts(c) || "Nothing outside this machine"}</dd>`
      : html`<dt>Your key goes to</dt><dd>${pontoHosts(c) || "Nowhere yet"}</dd>`}
      ${sees ? html`<dt>Agents see</dt><dd>${sees + ", never the key."}</dd>` : null}
      ${m ? html`<dt>Its MCP server</dt><dd>${typeof m.url === "string" ? m.url : "Runs here: " + m.program}</dd>
        <dt>Its tools</dt><dd>${pontoToolsLine(m)}</dd>` : null}
      ${local ? html`<dt>Its version</dt><dd>${local.version + (typeof local.runtime === "string" ? ", on " + local.runtime : "")}</dd>` : null}
      <dt>Terms</dt><dd>${c.terms_checked === true ? "Checked for the catalog." : "Not checked."}</dd>
      ${typeof c.linked_at === "number" && c.linked_at > 0
        ? html`<dt>Connected</dt><dd>${when(new Date(c.linked_at * 1000).toISOString().slice(0, 10))}</dd>` : null}</dl>
    <div class="sect">What agents may do</div>
    <${Rules} rule=${PONTO_PAGE.rule} groups=${PONTO_PAGE.groups} mcp=${!!m}/>
    ${region.asked ? html`<label for="ponto-page-region">${typeof c.asks.region.label === "string"
      ? c.asks.region.label : "Your default region"}</label><${Field} attrs=${{ key: "ponto-page-region", type: "text",
        id: "ponto-page-region", "data-ponto-page-region": "1", autocomplete: "off", autocapitalize: "off",
        spellcheck: false, placeholder: "us-east-1" }} value=${PONTO_PAGE.region}/>
      <p class="hint">${region.bad ? "That isn't a region's name, such as us-east-1."
        : "Where your agents' tools work when they name no region. Left empty, they name one each time."}</p>` : null}
    ${m ? html`<${Reads} l=${local}/>` : null}
    ${said && said.said !== null && said.ok === false ? html`<p class="perr">${String(said.said)}</p>`
      : sent ? html`<p class="hint">Saved.</p>` : null}
    <${Move} c=${c}/>
    <${Use} c=${c}/>
    <${Granted} c=${c}/>
    ${m ? html`<${McpTools} c=${c} m=${m}/>` : null}
    ${local ? html`<${Update} c=${c} l=${local}/>` : null}
    <${Calls} c=${c}/>
    ${disconnectRefused(gone) ? html`<p class="perr">${String(gone.said)}</p>` : null}`;
  // **One shape, Disconnecting… or not** (j2's review of #1889): the same
  // children, with the hint in its place and the buttons dropped, so
  // Preact never matches the body afresh.
  const disconnecting = gone && !disconnectRefused(gone);
  const onReplace = pontoOnReplace(c, name);
  // **Its own, signed in to by its address** (Ponto step 11c), too.
  const signsIn = (pontoEntry(c.id) && pontoEntry(c.id).signs_in === true) || (c.origin === "by_hand" && pontoSignedIn(c));
  const acts = html`<button class="big" data-ponto-save=${c.id} disabled=${changed && !saving && !sent ? null : true}>${
    saving ? "Saving…" : "Save the rules"}</button>
    ${onReplace ? html`<p class="hint">${onReplace}</p>` : null}
    ${pontoSignedIn(c) || keyless ? null : html`<button class="quiet" data-setup-open=${"ponto-key-" + c.id}>Replace the key</button>`}
    ${signsIn ? html`<button class="quiet" data-setup-open=${"ponto-signin-" + c.id}>${
      pontoSignedIn(c) ? "Sign in again" : "Sign in instead of a key"}</button>` : null}
    <button class="quiet danger" data-ponto-unlink=${c.id}>Disconnect</button>
    <p class="hint">${keyless ? "Disconnect stops it and removes what was installed for it."
      : "Disconnect forgets the key here. A task then reminds you to revoke it where you made it."}</p>`;
  return html`<${ConnPage} key=${"c:" + sc.id} acts=${disconnecting ? null : acts}>${body}${
    disconnecting ? html`<p class="hint">Disconnecting…</p>` : null}<//>`;
}
// **"Use its tools as listed now" sent, by connection** (Ponto step 9c): its
// request, the list's pin, and what the harness said once it answered
// (`null` until then).
const PONTO_APPROVED = new Map();
// **A key move shown, by connection** (#1831 part 3): the pin the page
// showed, and what the harness said once it answered (`null` until then).
const PONTO_MOVED = new Map();
// **A waiting move, drawn** (#1831 part 3): old and new side by side — each
// side where its key goes, in the harness's words, and its hosts — with an
// OK that takes the move as Replace key would, the key kept.
function Move({ c }) {
  const mv = c.moves;
  if (!mv || typeof mv.pin !== "string") return null;
  const a = PONTO_MOVED.get(c.id);
  if (a && a.pin !== mv.pin) PONTO_MOVED.delete(c.id);
  const going = !!a && a.pin === mv.pin && (a.said === null || a.ok === true);
  const side = (label, x0) => {
    const x = x0 || {};
    return html`<div class="moved"><div class="sect">${label}</div><ul class="alwayson">${
      (Array.isArray(x.goes) ? x.goes : []).map((g) => html`<li>${String(g)}</li>`)}</ul>
      <p class="hint">${"It reaches: " + (Array.isArray(x.hosts) ? x.hosts : []).join(", ")}</p></div>`;
  };
  return html`<div class="note bad">${"vilago's service list would send " + pontoName(c) +
    "'s key somewhere new. It keeps going where it goes now until you OK it here."}</div>
    <div class="moves2">${side("It goes now", mv.from)}${side("The list says", mv.to)}</div>
    ${going ? html`<p class="hint">${a.said === null ? "Moving…" : "Moved."}</p>` : null}
    ${a && a.said !== null && a.ok === false ? html`<p class="perr">${String(a.said)}</p>` : null}
    ${going ? null : html`<button class="small" data-ponto-accept-move=${c.id}>OK, move it</button>`}`;
}
// **An MCP server's tools** (Ponto step 9c): each with its own mark, in its
// server's words; a list that waits for the person's yes says so, with
// "Use its tools as listed now".
function McpTools({ c, m }) {
  const a = PONTO_APPROVED.get(c.id);
  if (a && (a.pin !== m.pin || m.changed !== true) && a.ok !== false) PONTO_APPROVED.delete(c.id);
  const going = !!a && a.pin === m.pin && (a.said === null || a.ok === true);
  const tools = pontoTools(m);
  const more = (typeof m.tools_count === "number" ? m.tools_count : tools.length) - tools.length;
  return html`${m.changed === true ? html`<p class="note bad">Its server lists other tools than you approved, so your agents use none of them until you say yes.</p>
    ${going ? html`<p class="hint">${a.said === null ? "Approving…" : "Approved."}</p>`
      : html`<button class="small" data-ponto-approve=${c.id}>Use its tools as listed now</button>`}
    ${a && a.said !== null && a.ok === false ? html`<p class="perr">${String(a.said)}</p>` : null}` : null}
    ${tools.length ? html`<div class="sect">Its tools</div>
      ${tools.map((t) => html`<div class="acctrow"><span class="main"><span>${t.name}</span><span class="line">${
        (t.read_only === true ? "Read-only, by its own mark" : "May change something") +
        (typeof t.about === "string" && t.about ? ": " + t.about : "")}</span></span></div>`)}
      ${more > 0 ? html`<p class="hint">${"And " + more + " more."}</p>` : null}
      <p class="hint">Each tool's words are its server's. A call that may change something asks you first.</p>` : null}`;
}
// **A connection's latest calls** (#1399, Ponto step 8b): each `{at, agent?,
// by, method, host, port, path, status?, what}`, newest first, at most 20.
// Never a query or a body: the harness keeps neither.
const PONTO_CALL_WHAT = ["sent", "held", "refused"];
function pontoCalls(c) {
  return Array.isArray(c.calls) ? c.calls.filter((x) => x && typeof x.at === "number" && typeof x.method === "string" &&
    typeof x.host === "string" && typeof x.path === "string" && PONTO_CALL_WHAT.includes(x.what)).slice(0, 20) : [];
}
// Who made it: its agent, Setup's own check, or the harness's MCP client.
function pontoCallBy(x) {
  if (x.by === "setup") return "Setup's check";
  if (x.by === "mcp") return "vilago's MCP client";
  // The refresh owner's exchange at its token endpoint (#1413, Ponto 13a3).
  if (x.by === "refresh") return "vilago, keeping your sign-in";
  return pontoAgent(typeof x.agent === "string" ? x.agent : "") || "An agent";
}
// **Where it went**, short: `api.github.com/repos/…/issues`, its port only
// when it isn't 443.
function pontoCallAt(x) {
  let path = String(x.path);
  if (path.length > 40) {
    const segs = path.split("/").filter(Boolean);
    if (segs.length > 2) path = "/" + segs[0] + "/…/" + segs[segs.length - 1];
    if (path.length > 40) path = path.slice(0, 39) + "…";
  }
  const port = typeof x.port === "number" && x.port !== 443 ? ":" + x.port : "";
  return x.host + port + path;
}
// When, on this phone's clock: "10:42", "yesterday 10:42", "Oct 30 10:42".
function pontoCallWhen(sec, nowMs) {
  const d = new Date(sec * 1000);
  const day = (t) => new Date(t.getFullYear(), t.getMonth(), t.getDate()).getTime();
  const diff = Math.round((day(new Date(nowMs)) - day(d)) / 86400000);
  const t = d.getHours() + ":" + two(d.getMinutes());
  if (diff === 0) return t;
  if (diff === 1) return "yesterday " + t;
  return d.toLocaleString("en", { month: "short" }) + " " + d.getDate() + " " + t;
}
// **Its default region, where it may change** (#1935 section 3, step 3):
// one its catalog entry asks for and doesn't fix, as AWS's; never R2's
// `auto`. What it is now, what's typed, normalized, and whether it moved.
function pontoRegionOf(c) {
  return c.asks && c.asks.region && typeof c.asks.region.value === "string" ? c.asks.region.value : "";
}
function pontoRegionChange(c) {
  const e = pontoEntry(c.id);
  const asked = !!(c.asks && c.asks.region && e && e.asks && e.asks.region && !e.asks.region.value);
  const raw = String(PONTO_PAGE.region || "").trim();
  const typed = pontoRegion(raw);
  const bad = asked && raw !== "" && !typed;
  return { asked, typed, bad, changed: asked && !bad && typed !== pontoRegionOf(c) };
}
// **What a call did**: its AWS operation where it named one (#1935 section
// 3, step 3), `sqs:SendMessage`, else its method; then where it went.
function pontoCallDid(x) {
  const op = typeof x.operation === "string" && /^[a-z0-9-]+:[A-Za-z0-9, ]+$/.test(x.operation) ? x.operation : null;
  return op ? op + " · " + pontoCallAt(x) : x.method + " " + pontoCallAt(x);
}
function Calls({ c }) {
  const all = pontoCalls(c);
  if (!all.length) return null;
  return html`<div class="sect">Latest calls</div>
    ${all.map((x) => html`<div class="acctrow"><span class="main"><span>${pontoCallBy(x) + " · " + pontoCallDid(x)}</span>
      <span class="line">${x.what === "sent" ? (typeof x.status === "number" ? String(x.status) : "sent")
        : html`<span class="tag warn">${x.what === "held" ? "held for your yes" : "refused"}</span>${
          typeof x.status === "number" ? " " + String(x.status) : ""}`}${" · " + pontoCallWhen(x.at, Date.now())}</span></span></div>`)}
    <p class="hint">What went out with its key, newest first: whose it was, where it went and how it came back. Never what a call sent.</p>`;
}
// **The person's own agents, never an envoy** (#971): what a switch per agent
// lists. **There is no "real key" here** (#1947; Yuki, 23 Nov): agents never
// hold a key, so a connection's page has no switch to give one.
function pontoOwnAgents() {
  return agentsOf().filter((a) => a && typeof a.agent === "string" && a.agent && a.envoy !== true);
}
// **Which of the person's agents may use a connection** (#1708): the facts'
// `agents`, its list, or `null` for every one of them. A switch per agent of
// the person's, never an envoy, as for the real key; each turn sends
// `ponto.agents` with the whole list, or `null` once every one is on again.
// `PONTO_USE` is what was sent, by connection, and what the harness said
// (`null` until then); fresh facts with that list end it. **The switches sit
// under Advanced** (#1878; Yuki, 22 Nov): a fold each connection's page starts
// with shut, kept open across a redraw once opened, and the line saying who
// may use it above it, in sight either way.
const PONTO_USE = new Map();
function pontoUsers(c, agents) {
  return Array.isArray(c.agents) ? pontoStrs(c.agents) : agents.map((a) => a.agent);
}
function pontoSameAgents(a, b) { return a.length === b.length && a.every((x) => b.includes(x)); }
function pontoUseOf(c) {
  const agents = pontoOwnAgents();
  if (!agents.length) return null;
  const now = pontoUsers(c, agents);
  const sent = PONTO_USE.get(c.id);
  if (sent && sent.ok === true && pontoSameAgents(now, sent.users)) PONTO_USE.delete(c.id);
  const s = PONTO_USE.get(c.id);
  const going = !!s && (s.said === null || s.ok === true);
  return { agents, s, going, saving: going && s.said === null, refused: s && s.said !== null && s.ok === false ? s.said : null,
    users: going ? s.users : now, fold: "ponto-use-advanced-" + c.id,
    off: "An agent that's off can't use " + pontoName(c) + ": it gets no key for it, not even a stand-in." };
}
// The page's.
function Use({ c }) {
  const u = pontoUseOf(c);
  if (!u) return null;
  return html`<${Who} agents=${u.agents} users=${u.users}/>
    <details class="donebox" data-fold=${u.fold} open=${FOLDS.has(u.fold) || null}><summary><div class="sect">Advanced</div></summary>
    ${u.agents.map((a) => {
      const label = String(a.name || a.agent) + " may use it";
      return html`<${Switch} label=${label} hook=${{ "data-ponto-use": a.agent }} on=${u.users.includes(a.agent)}
        disabled=${u.saving} tail=${{ "data-ponto-use-for": c.id }}/>`;
    })}
    ${u.saving ? html`<p class="hint">Saving…</p>` : null}
    ${u.refused !== null ? html`<p class="perr">${String(u.refused)}</p>` : null}
    <p class="hint">${u.off}</p></details>`;
}
// **Who may use it, in a line above its switches** (#1748): every agent of
// the person's, only the ones named, or, as a warning, none of them. `users`
// is the list as the switches show it.
function pontoWhoOf(agents, users) {
  const on = agents.filter((a) => users.includes(a.agent)).map((a) => String(a.name || a.agent));
  if (!on.length) return { cls: "note bad", words: "No agent of yours may use it." };
  if (on.length === agents.length) return { cls: "hint", words: "Every agent of yours may use it." };
  const named = on.length === 1 ? on[0] : on.slice(0, -1).join(", ") + " and " + on[on.length - 1];
  return { cls: "hint", words: "Only " + named + " may use it." };
}
function Who({ agents, users }) {
  const w = pontoWhoOf(agents, users);
  return html`<p class=${w.cls}>${w.words}</p>`;
}
// **Its switches, wired** (#1708; #1748): on its page and in the flow that
// saved it, each switch naming its connection (`data-ponto-use-for`). The
// whole list goes each time, or `null` once every agent is on again.
function wirePontoUse(list) {
  for (const s of Array.from(list.querySelectorAll("[data-ponto-use]"))) s.onclick = () => {
    const c = pontoConnection(s.dataset.pontoUseFor);
    if (!c) return;
    const was = PONTO_USE.get(c.id);
    if (was && was.said === null) return;
    const agents = pontoOwnAgents().map((a) => a.agent);
    const users = was && was.ok === true ? was.users : pontoUsers(c, pontoOwnAgents());
    const a = s.dataset.pontoUse;
    const next = agents.filter((x) => (x === a) !== users.includes(x));
    const request = newRequestId();
    PONTO_USE.set(c.id, { request, users: next, said: null, ok: null });
    send({ v: 1, kind: "ponto.agents", request, id: c.id, agents: next.length === agents.length ? null : next });
    render();
  };
}
// An agent of the person's, by its name where it has one.
function pontoAgent(id) {
  const a = agentsOf().find((x) => x && x.agent === id);
  return a && a.name ? a.name : String(id || "");
}
function wirePontoRow(list, sc) {
  if (sc.shared) return wirePontoShared(list, sc);
  const all = (sel) => Array.from(list.querySelectorAll(sel));
  const c = pontoConnection(sc.id);
  if (!c) return;
  const m = pontoMcp(c);
  // **Its sibling accounts** (#1828), each to its page.
  for (const b of all("[data-ponto-page]")) b.onclick = () => go("setup-ponto-row-" + b.dataset.pontoPage);
  for (const r of all("[data-ponto-rule]")) r.onclick = () => { PONTO_PAGE.rule = r.dataset.pontoRule; render(); };
  for (const s of all("[data-ponto-groups]")) s.onclick = () => { PONTO_PAGE.groups = !PONTO_PAGE.groups; render(); };
  // **Its default region, as typed** (#1935 section 3, step 3), drawn again
  // through Setup's refocus, as the SSH fields are.
  for (const i of all("[data-ponto-page-region]")) i.oninput = () => { PONTO_PAGE.region = String(i.value); render(); };
  for (const b of all("[data-ponto-save]")) b.onclick = () => {
    const was = PONTO_SAID.get(c.id);
    if (was && was.said === null) return;
    const region = pontoRegionChange(c);
    if (region.bad) return;
    if (PONTO_PAGE.rule === pontoRule(c.rule) && PONTO_PAGE.groups === (c.groups === true) && !region.changed) return;
    const request = newRequestId();
    PONTO_SAID.set(c.id, { request, said: null, ok: null, rule: PONTO_PAGE.rule, groups: PONTO_PAGE.groups,
      region: region.typed });
    send({ v: 1, kind: "ponto.rules", request, id: c.id, rule: PONTO_PAGE.rule, groups: PONTO_PAGE.groups,
      ...(region.asked ? { region: region.typed } : {}) });
    render();
  };
  for (const b of all("[data-ponto-approve]")) b.onclick = () => {
    const was = PONTO_APPROVED.get(c.id);
    if (!m || typeof m.pin !== "string" || (was && was.pin === m.pin && (was.said === null || was.ok === true))) return;
    const request = newRequestId();
    PONTO_APPROVED.set(c.id, { request, pin: m.pin, said: null, ok: null });
    send({ v: 1, kind: "ponto.approve_tools", request, id: c.id, pin: m.pin });
    render();
  };
  // **The move's OK** (#1831 part 3): takes the move as Replace key would,
  // the key kept, with the pin the page showed.
  for (const b of all("[data-ponto-accept-move]")) b.onclick = () => {
    const mv = c.moves;
    if (!mv || typeof mv.pin !== "string") return;
    const was = PONTO_MOVED.get(c.id);
    if (was && was.pin === mv.pin && (was.said === null || was.ok === true)) return;
    const request = newRequestId();
    PONTO_MOVED.set(c.id, { request, pin: mv.pin, said: null, ok: null });
    send({ v: 1, kind: "ponto.accept_move", request, id: c.id, pin: mv.pin });
    render();
  };
  // **An update, installed on a yes; Back** (Ponto step 10b5): once each,
  // until its answer.
  const busy = () => { const was = PONTO_UPDATE.get(c.id); return !!was && was.said === null; };
  for (const b of all("[data-ponto-update]")) b.onclick = () => {
    if (busy()) return;
    const request = newRequestId();
    const version = String(b.dataset.version || "");
    PONTO_UPDATE.set(c.id, { request, kind: "update", version, said: null, ok: null });
    const msg = { v: 1, kind: "ponto.update", request, id: c.id, version };
    if (b.dataset.now === "1") msg.now = true;
    send(msg);
    render();
  };
  for (const b of all("[data-ponto-revert]")) b.onclick = () => {
    const l = pontoLocal(c);
    if (busy() || !l || typeof l.back !== "string") return;
    const request = newRequestId();
    PONTO_UPDATE.set(c.id, { request, kind: "revert", version: l.back, said: null, ok: null });
    send({ v: 1, kind: "ponto.revert", request, id: c.id });
    render();
  };
  // **Which agents may use it** (#1708): the whole list each time.
  wirePontoUse(list);
  for (const b of all("[data-ponto-unlink]")) b.onclick = () => {
    const key = "ponto|" + c.id;
    if (DISCONNECT.has(key) && !disconnectRefused(DISCONNECT.get(key))) return;
    const request = newRequestId();
    // Whether it took a key, for what its page says once it's gone.
    DISCONNECT.set(key, { request, said: null, keyless: !!pontoLocal(c) && pontoLocal(c).keyless === true });
    send({ v: 1, kind: "ponto.unlink", request, id: c.id });
    render();
  };
}
// **SSH connections** (Ponto step 17a): servers the person's agents sign in
// to with a key the harness makes and keeps, through its broker. Each is
// `{kind: "ponto_ssh", id, name, servers, authorized, groups, usable, calls}`
// among the facts' connections. Connected from the Developer tools fold:
// its servers, then their host keys, fetched (`ponto.ssh_scan`) or pasted,
// each pinned only once the person has compared it, then `ponto.ssh_link`.
// Its page shows the line for `authorized_keys`, its switch for groups, its
// sign-ins and Disconnect.
function sshConnections() {
  const all = ACS.facts && Array.isArray(ACS.facts.connections) ? ACS.facts.connections : [];
  return all.filter((c) => c && c.kind === "ponto_ssh" && typeof c.id === "string" && PONTO_ID.test(c.id));
}
function sshConnection(id) { return sshConnections().find((c) => c.id === id) || null; }
function sshServers(c) { return Array.isArray(c && c.servers) ? c.servers.filter((s) => s && typeof s.name === "string") : []; }
// The host key types the broker checks, as the harness's `HOST_KEY_TYPES`.
const SSH_TYPES = ["ssh-ed25519", "ecdsa-sha2-nistp256", "ecdsa-sha2-nistp384", "ssh-rsa"];
// **The flow's fields**, kept across a redraw as Setup's are; what a scan
// found, the keys pinned, and the link sent.
const SSHF = { scan: null, pinned: [], link: null, rules: null };
const SSH_FIELDS = ["sshname", "sshserver", "sshaddr", "sshport", "sshusers", "sshpaste"];
function sshValue(list, k) {
  const f = list && Array.from(list.querySelectorAll("[data-" + k + "]"))[0];
  return f ? String(f.value || "").trim() : String(SSHF[k] || "").trim();
}
// **A known_hosts line pasted**: its type and key, whatever comes before.
function sshPasted(text) {
  const w = String(text || "").trim().split(/\s+/);
  const i = w.findIndex((x) => SSH_TYPES.includes(x));
  return i >= 0 && /^[A-Za-z0-9+/=]{16,2048}$/.test(w[i + 1] || "") ? w[i] + " " + w[i + 1] : "";
}
// **What Connect sends**, from the fields, or null while something's missing.
function sshLinkOf() {
  const users = String(SSHF.sshusers || "").split(/[\s,]+/).filter(Boolean);
  const port = Number(SSHF.sshport || "22");
  // **Only what's shown is pinned** (j2's F1 on #1483): a key switched on
  // from a scan of this address and port, drawn with its fingerprint, and
  // a pasted line, in its field. A pin from another scan counts for nothing.
  const s = SSHF.scan;
  const here = s && s.address === String(SSHF.sshaddr || "").trim() && s.port === port;
  const keys = here ? SSHF.pinned.filter((l) => s.keys.some((k) => k.line === l)) : [];
  const pasted = sshPasted(SSHF.sshpaste);
  if (pasted && !keys.includes(pasted)) keys.push(pasted);
  const server = String(SSHF.sshserver || "").trim();
  if (!String(SSHF.sshname || "").trim() || !PONTO_ID.test(server) || !String(SSHF.sshaddr || "").trim() ||
    !users.length || !keys.length || !(port > 0 && port < 65536 && Number.isInteger(port))) return null;
  return { name: String(SSHF.sshname).trim(), server: { name: server, address: String(SSHF.sshaddr).trim(), port,
    users, host_keys: keys } };
}
// **An SSH server, connected** (#1869 PR 4a: drawn by Preact). Its fields
// are kept in `SSHF` as they're typed -- none is a secret: vilago makes the
// key -- and the view draws Connect on or off from them.
function SshNewView() {
  const l = SSHF.link;
  const page = (tag, body, acts) => html`<${Flow} key=${"ssh-new:" + tag} back=${{ go: "setup-ponto" }} label="Connect a service" cur=${0}
    name="An SSH server" steps=${[]} acts=${acts}>${body}<//>`;
  if (l && l.ok === true) {
    return page("done", html`<p class="lead">${l.name + " is connected. Its page has the line to add to the server."}</p>`,
      html`<button class="big" data-ssh-page=${l.id}>Open its page</button>`);
  }
  const field = (k, label, ph, type = "text") => html`<label for=${k}>${label}</label><${Field} attrs=${{ key: k, type, id: k,
    ["data-" + k]: "1", autocomplete: "off", autocapitalize: "off", spellcheck: false, placeholder: ph }} value=${String(SSHF[k] || "")}/>`;
  const s = SSHF.scan;
  const going = !!(l && l.said === null);
  return page("form", html`<p class="lead">Your agents sign in with a key vilago makes and keeps, which never enters their sandbox: ssh -F "$VILAGO_SSH_CONFIG" with the name below, and git through it.</p>
    ${field("sshname", "What you call it", "Home server")}${field("sshserver", "The name agents use", "home")}
    ${field("sshaddr", "Its address", "home.example.com or 100.64.0.7")}${field("sshport", "Port", "22", "number")}
    ${field("sshusers", "Users it may sign in as", "hiroyuki")}
    <div class="sect">Its host keys</div>
    <p class="hint">vilago signs only for a server holding a key you pin. Compare each with the server's own: ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub, run on it.</p>
    <button class="small" data-ssh-scan="1" disabled=${s && s.said === null ? true : null}>${s && s.said === null ? "Asking…" : "Fetch its host keys"}</button>
    ${s && s.said !== null && s.ok === false ? html`<p class="perr">${String(s.said)}</p>` : null}
    ${s && Array.isArray(s.keys) && s.keys.length ? html`<p class="hint">${"From " + s.address + " port " + s.port + ". Fetch again after changing either."}</p>` : null}
    ${(s && Array.isArray(s.keys) ? s.keys : []).map((k) => html`<${Switch} label=${String(k.line).split(" ")[0] + " " + k.fingerprint}
      hook=${{ "data-ssh-pin": k.line }} on=${SSHF.pinned.includes(k.line)} aria="Pin it"/>`)}
    <label for="sshpaste">Or a line from a known_hosts you trust</label>
    <textarea key="sshpaste" id="sshpaste" data-sshpaste="1" rows="2" spellcheck=${false} value=${String(SSHF.sshpaste || "")}></textarea>
    ${l && l.said !== null && l.ok === false ? html`<p class="perr">${String(l.said)}</p>` : null}`,
    html`<button class="big" data-ssh-link="1" disabled=${!!sshLinkOf() && !going ? null : true}>${going ? "Connecting…" : "Connect"}</button>`);
}
// **A new flow, from nothing** (j2's F2 on #1483): opened from Developer
// tools, or left for the page of the one it connected.
function sshReset() {
  Object.assign(SSHF, { scan: null, pinned: [], link: null, rules: null });
  for (const k of SSH_FIELDS) delete SSHF[k];
}
// The line for authorized_keys, copied.
let SSH_COPIED = null;
// **An SSH connection's page** (#1869 PR 4a: drawn by Preact).
function SshRowView({ sc }) {
  const c = sshConnection(sc.id);
  const gone = DISCONNECT.get("ssh|" + sc.id);
  if (!c) {
    return html`<${ConnPage} key=${"ssh:" + sc.id}><p class="lead">${gone && gone.said ? String(gone.said)
      : "This connection isn't here any more."}</p><//>`;
  }
  // **Why it can't be used here, as the harness says it** (#1553): the
  // kernel, or the network wall (#1521 B18). An older harness says nothing,
  // and the kernel was then the only reason.
  const why = typeof c.why_not === "string" && c.why_not.trim() ? c.why_not
    : "This kernel can't keep one agent from another's broker (it needs Landlock ABI 9), so no agent signs in with it here.";
  const g = SSHF.rules && SSHF.rules.id === c.id ? SSHF.rules : null;
  const calls = pontoCalls(c);
  const disconnecting = gone && !disconnectRefused(gone);
  const body = html`<h2>${String(c.name || c.id)}</h2>${c.usable !== true ? html`<p class="note bad">${why}</p>` : null}
    <dl class="facts">${sshServers(c).map((s) => {
      const pins = (Array.isArray(s.host_keys) ? s.host_keys : []).map((k) => k && k.fingerprint).filter(Boolean);
      return html`<dt>${s.name}</dt><dd>${pontoStrs(s.users).join(", ") + " @ " + s.address + (s.port !== 22 ? ":" + s.port : "")}<br/>
        <span class="line">${pins.join(", ")}</span></dd>`;
    })}</dl>
    ${typeof c.authorized === "string" ? html`<div class="sect">Add this to each server</div><p><code class="sshline">${c.authorized}</code></p>
      <button class="small" data-ssh-copy="1">${SSH_COPIED === c.id ? "Copied" : "Copy"}</button>
      <p class="hint">One line in ~/.ssh/authorized_keys of each user it signs in as. restrict means no forwarding of any kind and no terminal. For an account that can't become root, a root-owned keys file (AuthorizedKeysFile /etc/ssh/authorized_keys/%u, in a Match User block for it) keeps a sign-in from adding keys of its own. An account in docker or wheel is root anyway.</p>` : null}
    <${Switch} label="In your groups too" hook=${{ "data-ssh-groups": "1" }} on=${g && g.said === null ? g.groups : c.groups === true}
      disabled=${!!(g && g.said === null)}/>
    ${g && g.said !== null && g.ok === false ? html`<p class="perr">${String(g.said)}</p>` : null}
    ${calls.length ? html`<div class="sect">Latest sign-ins</div>${calls.map((x) => html`<div class="acctrow"><span class="main">
      <span>${pontoCallBy(x) + " · " + x.host + " " + x.path}</span><span class="line">${pontoCallWhen(x.at, Date.now())}</span></span></div>`)}` : null}
    ${disconnectRefused(gone) ? html`<p class="perr">${String(gone.said)}</p>` : null}`;
  return html`<${ConnPage} key=${"ssh:" + sc.id} acts=${disconnecting ? null : html`<button class="quiet danger" data-ssh-unlink=${c.id}>Disconnect</button>
    <p class="hint">Disconnect forgets its key here. Then take its line out of each server.</p>`}>${body}${
    disconnecting ? html`<p class="hint">Disconnecting…</p>` : null}<//>`;
}
function wireSsh(list, sc) {
  const all = (sel) => Array.from(list.querySelectorAll(sel));
  for (const k of SSH_FIELDS) {
    // Kept, and Connect turned on or off where it stands: a redraw here would
    // come back through Setup's refocus, which calls this again.
    for (const f of all("[data-" + k + "]")) f.oninput = () => {
      SSHF[k] = f.value;
      render();
    };
  }
  for (const b of all("[data-ssh-scan]")) b.onclick = () => {
    for (const k of SSH_FIELDS) SSHF[k] = sshValue(list, k);
    if (SSHF.scan && SSHF.scan.said === null) return;
    const id = String(SSHF.sshserver || "").trim();
    if (!PONTO_ID.test(id) || !SSHF.sshaddr) return;
    const request = newRequestId();
    // A new scan starts with no pin: one from the last is of another server.
    SSHF.scan = { request, said: null, ok: null, keys: [], address: String(SSHF.sshaddr).trim(),
      port: Number(SSHF.sshport || "22") };
    SSHF.pinned = [];
    send({ v: 1, kind: "ponto.ssh_scan", request, id, address: String(SSHF.sshaddr).trim(),
      port: Number(SSHF.sshport || "22") });
    render();
  };
  for (const b of all("[data-ssh-pin]")) b.onclick = () => {
    const line = b.dataset.sshPin;
    SSHF.pinned = SSHF.pinned.includes(line) ? SSHF.pinned.filter((x) => x !== line) : SSHF.pinned.concat([line]);
    render();
  };
  for (const b of all("[data-ssh-link]")) b.onclick = () => {
    for (const k of SSH_FIELDS) SSHF[k] = sshValue(list, k);
    const l = sshLinkOf();
    if (!l || (SSHF.link && SSHF.link.said === null)) return;
    const request = newRequestId();
    SSHF.link = { request, said: null, ok: null, id: l.server.name, name: l.name };
    send({ v: 1, kind: "ponto.ssh_link", request, id: l.server.name, name: l.name, servers: [l.server], groups: false });
    render();
  };
  // **Open its page** ends the flow: the next starts from empty fields
  // (j2's F2 on #1483).
  for (const b of all("[data-ssh-page]")) b.onclick = () => { sshReset(); go("setup-ssh-row-" + b.dataset.sshPage); };
  const c = sc.page === "ssh-row" ? sshConnection(sc.id) : null;
  if (!c) return;
  for (const b of all("[data-ssh-copy]")) b.onclick = () => {
    const clip = typeof navigator !== "undefined" && navigator.clipboard;
    if (!clip || typeof clip.writeText !== "function") return;
    clip.writeText(c.authorized).then(() => { SSH_COPIED = c.id; scheduleRender(); }, () => {});
  };
  for (const b of all("[data-ssh-groups]")) b.onclick = () => {
    if (SSHF.rules && SSHF.rules.said === null) return;
    const request = newRequestId();
    SSHF.rules = { request, said: null, ok: null, id: c.id, groups: c.groups !== true };
    send({ v: 1, kind: "ponto.ssh_rules", request, id: c.id, groups: SSHF.rules.groups });
    render();
  };
  for (const b of all("[data-ssh-unlink]")) b.onclick = () => {
    const key = "ssh|" + c.id;
    if (DISCONNECT.has(key) && !disconnectRefused(DISCONNECT.get(key))) return;
    const request = newRequestId();
    DISCONNECT.set(key, { request, said: null });
    send({ v: 1, kind: "ponto.ssh_unlink", request, id: c.id });
    render();
  };
}
// **What came of a scan, a Connect or a switch of ours.**
function onSsh(p) {
  if (typeof p.request !== "string") return;
  const s = SSHF.scan;
  if (p.kind === "ponto.ssh_keys" && s && s.request === p.request) {
    s.said = String(p.said || "");
    s.ok = p.ok === true;
    s.keys = Array.isArray(p.keys) ? p.keys.filter((k) => k && typeof k.line === "string" &&
      SSH_TYPES.includes(k.line.split(" ")[0]) && typeof k.fingerprint === "string") : [];
  }
  for (const x of [SSHF.link, SSHF.rules]) {
    if (p.kind === "ponto.result" && x && x.request === p.request) { x.said = String(p.said || ""); x.ok = p.ok === true; }
  }
}
// **What came of a Change rules or a Disconnect of ours**: the page's, or the
// flow's Rules.
function onPonto(p) {
  // **What the harness found at an MCP server's address** (Ponto step 11c):
  // a sign-in, with where its token would go, its own host first; or a key,
  // pasted, with why where it said. Its paste screen says which.
  const o = SETUPF && SETUPF.flow === "ponto" && SETUPF.probe;
  if (p.kind === "ponto.probed" && o && o.request === p.request) {
    o.hosts = p.sign_in === true ? pontoStrs(p.hosts) : [];
    // **The resource it signs in for** (j2 on #1455), where it names one.
    o.resource = p.sign_in === true && typeof p.resource === "string" ? p.resource : "";
    o.said = String(p.said || "");
    keepSetup();
  }
  if ((p.kind !== "ponto.result" && p.kind !== "ponto.code" && p.kind !== "ponto.authorize") ||
    typeof p.request !== "string") return;
  // **A sign-in of ours** (Ponto step 13b): its code, then how it ended.
  // Its paste's answer is the sign-in's (step 14).
  const s = SETUPF && SETUPF.flow === "ponto" && SETUPF.signin && (SETUPF.signin.request === p.request ||
    (!!SETUPF.signin.paste && SETUPF.signin.paste === p.request)) ? SETUPF.signin : null;
  if (s && p.kind === "ponto.code" && !s.result && typeof p.user_code === "string" &&
    /^[A-Za-z0-9-]{1,32}$/.test(p.user_code) && typeof p.verification_uri === "string") {
    s.code = { user_code: p.user_code, verification_uri: p.verification_uri,
      verification_uri_complete: typeof p.verification_uri_complete === "string" ? p.verification_uri_complete : null,
      expires_at: typeof p.expires_at === "number" ? p.expires_at : null };
    keepSetup();
  }
  // Its page to say yes on (step 14), and where that page sends the person.
  if (s && p.kind === "ponto.authorize" && !s.result && typeof p.url === "string") {
    s.authorize = { url: p.url, relay: typeof p.relay === "string" ? p.relay : "",
      expires_at: typeof p.expires_at === "number" ? p.expires_at : null,
      id: typeof p.id === "string" && PONTO_ID.test(p.id) ? p.id : "" };
    keepSetup();
  }
  if (s && p.kind === "ponto.result") {
    s.result = { ok: p.ok === true, said: String(p.said || ""), id: typeof p.id === "string" ? p.id : "" };
    keepSetup();
  }
  if (p.kind !== "ponto.result") return;
  for (const d of DISCONNECT.values()) {
    if (d.request === p.request) { d.said = String(p.said || ""); d.ok = p.ok !== false; d.factsAt = FACTS_SEEN; }
  }
  for (const s of PONTO_SAID.values()) {
    if (s.request === p.request) { s.said = String(p.said || ""); s.ok = p.ok === true; }
  }
  for (const a of PONTO_APPROVED.values()) {
    if (a.request === p.request) { a.said = String(p.said || ""); a.ok = p.ok === true; }
  }
  for (const u of PONTO_UPDATE.values()) {
    if (u.request === p.request) { u.said = String(p.said || ""); u.ok = p.ok === true; }
  }
  for (const u of PONTO_USE.values()) {
    if (u.request === p.request) { u.said = String(p.said || ""); u.ok = p.ok === true; }
  }
  for (const mv of PONTO_MOVED.values()) {
    if (mv.request === p.request) { mv.said = String(p.said || ""); mv.ok = p.ok === true; }
  }
  for (const d of PONTO_DISMISSED.values()) {
    if (d.request === p.request) { d.said = String(p.said || ""); d.ok = p.ok === true; }
  }
  // **A paste-a-link refusal, said beside the box** (#1808): the harness's
  // word rides the reply to the request the box sent.
  if (PONTO_TYPED_LINK.link && p.ok === false && typeof p.said === "string") {
    PONTO_TYPED_LINK.refused = p.said;
  }
  // **A web search's answer** (#1829): a refusal is said under the box.
  const searched = PONTO_BROWSE.sent;
  if (searched && searched.request === p.request) {
    searched.said = String(p.said || "");
    searched.ok = p.ok === true;
  }
  if (SETUPF && SETUPF.flow === "ponto" && SETUPF.saving === p.request) {
    SETUPF.saving = null;
    if (p.ok === true) SETUPF.saved = true;
    else SETUPF.said = String(p.said || "") || "Not saved.";
    keepSetup();
  }
}

// ---- Shared with everyone on this vilago (#1830) ----
// **The operator's connections everyone's agents may use** (#1845): the
// facts' `ponto_shared`, beside `ponto_connections` so an older card never
// shows one as the person's own. Never a key. The operator's carry
// `calls_by_person`; nobody else's do.
function pontoShared() {
  const all = ACS.facts && Array.isArray(ACS.facts.ponto_shared) ? ACS.facts.ponto_shared : [];
  return all.filter((s) => s && s.shared === true && typeof s.id === "string" && PONTO_ID.test(s.id) &&
    typeof s.by === "string");
}
function pontoSharedOne(id) { return pontoShared().find((s) => s.id === id) || null; }
// **Whether this person shares it**: the operator, whose facts count
// everyone else's calls.
function pontoSharesIt(s) { return Array.isArray(s.calls_by_person); }
// The rules being changed on a shared page, as `PONTO_PAGE` is a person's own.
const PONTO_SHARED_PAGE = { id: null, rule: null, groups: false };
// **"Disconnect for everyone" asked first** (j2's nit on #1858): the shared
// connection whose question is showing, as a job's Delete asks.
let PONTO_SHARED_ASK = null;
// **Who loses it**: every person's agents, the operator's own too, naming
// the people whose agents have used it.
function pontoSharedLoss(s) {
  const who = (Array.isArray(s.calls_by_person) ? s.calls_by_person : [])
    .filter((x) => x && typeof x.person === "string" && x.person).map((x) => x.person + "'s");
  return "Disconnect " + pontoName(s) + " for everyone? Every person's agents here lose it, yours too" +
    (who.length ? ", " + pontoAnd(who) + " among them" : "") + ". The harness forgets your key.";
}
// **Its listed form, connected just for this person** (#1845's "Use my own
// key"): a listed local server's, or a catalog entry's; none for another.
function pontoOwnForm(s) {
  return pontoLocalEntry(s.id) ? "ponto-local-" + s.id : pontoEntry(s.id) ? "ponto-add-" + s.id : "";
}
// **Everyone else's use, counts only** (#1845): each person's number of
// calls through it and the last one's time, never what they asked.
function OthersCalls({ s }) {
  const rows = (Array.isArray(s.calls_by_person) ? s.calls_by_person : []).filter((x) => x &&
    typeof x.person === "string" && typeof x.count === "number");
  if (!rows.length) return html`<p class="hint">Nobody else's agents have used it yet.</p>`;
  return html`<div class="sect">Everyone else's use</div>
    ${rows.map((x) => html`<div class="acctrow"><span class="main"><span>${x.person}</span><span class="line">${
      x.count + (x.count === 1 ? " call" : " calls") + (typeof x.last_at === "number"
        ? " · the last " + pontoCallWhen(x.last_at, Date.now()) : "")}</span></span></div>`)}
    <p class="hint">How many calls each person's agents made with it, and when they last did. Never what they asked.</p>`;
}
// **A shared connection's page** (#1830): for the operator, its rules and
// Disconnect, which say so for everyone; for anyone else, whose it is and
// "Use my own key instead", with no key, rules or Disconnect.
function SharedView({ sc }) {
  const s = pontoSharedOne(sc.id);
  const gone = DISCONNECT.get("ponto-shared|" + sc.id);
  if (!s) {
    return html`<${ConnPage} key=${"s:" + sc.id}><p class="lead">${gone && gone.said !== null && gone.ok !== false
      ? "Disconnected for everyone on this vilago. Nobody's agents use it now, and the harness doesn't hold its key. " +
        "Revoke it where you made it."
      : "This isn't shared any more."}</p><//>`;
  }
  const m = pontoMcp(s);
  const name = pontoName(s);
  const facts = (who) => html`<dl class="facts"><dt>${who}</dt><dd>${String(s.id)}</dd><dt>It reaches</dt>
    <dd>${pontoHosts(s) || "Nothing outside this machine"}</dd>${m ? html`<dt>Its tools</dt><dd>${pontoToolsLine(m)}</dd>` : null}
    ${typeof s.linked_at === "number" && s.linked_at > 0
      ? html`<dt>Shared</dt><dd>${when(new Date(s.linked_at * 1000).toISOString().slice(0, 10))}</dd>` : null}</dl>`;
  if (!pontoSharesIt(s)) {
    const words = PONTO_RULE_WORDS[pontoRule(s.rule)];
    const own = pontoOwnForm(s);
    return html`<${ConnPage} key=${"s:" + sc.id} acts=${own && s.own_wins !== true ? html`<button class="big" data-setup-open=${own}>Use my own key instead</button>
      <p class="hint">${"Connected just for you, yours is then used for your agents instead of " + s.by + "'s."}</p>` : null}>
      <h2>${name}</h2><div class="acctstrip">${"Shared by " + s.by + " · their key and plan"}</div>${facts("Your agents call it")}
      <p class="hint">${s.by + "'s rule for it: " + words.label.toLowerCase() +
        (s.groups === true ? ", in your groups too." : ", in your one-to-ones only.")}</p>
      ${s.own_wins === true ? html`<p class="note ok">${"Your own " + name + " is used for your agents, not " + s.by + "'s."}</p>` : null}
      <${Calls} c=${s}/><//>`;
  }
  if (PONTO_SHARED_PAGE.id !== s.id) {
    Object.assign(PONTO_SHARED_PAGE, { id: s.id, rule: pontoRule(s.rule), groups: s.groups === true });
  }
  const said = PONTO_SAID.get("shared:" + s.id);
  const saving = !!said && said.said === null;
  const sent = !!said && said.ok === true && said.rule === PONTO_SHARED_PAGE.rule && said.groups === PONTO_SHARED_PAGE.groups;
  const changed = PONTO_SHARED_PAGE.rule !== pontoRule(s.rule) || PONTO_SHARED_PAGE.groups !== (s.groups === true);
  const body = html`<h2>${name}</h2><div class="acctstrip">Shared with everyone on this vilago</div>
    ${facts("Everyone's agents call it")}<div class="sect">What everyone's agents may do</div>
    <${Rules} rule=${PONTO_SHARED_PAGE.rule} groups=${PONTO_SHARED_PAGE.groups} mcp=${!!m}/>
    ${said && said.said !== null && said.ok === false ? html`<p class="perr">${String(said.said)}</p>`
      : sent ? html`<p class="hint">Saved, for everyone.</p>` : null}
    <${Calls} c=${s}/><${OthersCalls} s=${s}/>
    ${disconnectRefused(gone) ? html`<p class="perr">${String(gone.said)}</p>` : null}`;
  const disconnecting = gone && !disconnectRefused(gone);
  // **"Disconnect for everyone" asked first** (j2's nit on #1858).
  const acts = PONTO_SHARED_ASK === s.id
    ? html`<div class="confirm"><p>${pontoSharedLoss(s)}</p>
      <button class="big danger" data-ponto-shared-unlink=${s.id}>Disconnect for everyone</button>
      <button class="quiet" data-ponto-shared-keep="1">Keep it</button></div>`
    : html`<button class="big" data-ponto-shared-save=${s.id} disabled=${changed && !saving && !sent ? null : true}>${
      saving ? "Saving…" : "Save the rules"}</button>
      <button class="quiet danger" data-ponto-shared-ask=${s.id}>Disconnect for everyone</button>
      <p class="hint">Disconnect ends it for everyone on this vilago: nobody's agents use it after, and the harness forgets the key. Revoke it where you made it, too.</p>`;
  return html`<${ConnPage} key=${"s:" + sc.id} acts=${disconnecting ? null : acts}>${body}${
    disconnecting ? html`<p class="hint">Disconnecting, for everyone…</p>` : null}<//>`;
}
function wirePontoShared(list, sc) {
  const all = (sel) => Array.from(list.querySelectorAll(sel));
  const s = pontoSharedOne(sc.id);
  if (!s || !pontoSharesIt(s)) return;
  const p = PONTO_SHARED_PAGE;
  for (const r of all("[data-ponto-rule]")) r.onclick = () => { p.rule = r.dataset.pontoRule; render(); };
  for (const b of all("[data-ponto-groups]")) b.onclick = () => { p.groups = !p.groups; render(); };
  for (const b of all("[data-ponto-shared-save]")) b.onclick = () => {
    const was = PONTO_SAID.get("shared:" + s.id);
    if (was && was.said === null) return;
    if (p.rule === pontoRule(s.rule) && p.groups === (s.groups === true)) return;
    const request = newRequestId();
    PONTO_SAID.set("shared:" + s.id, { request, said: null, ok: null, rule: p.rule, groups: p.groups });
    send({ v: 1, kind: "ponto.rules", request, id: s.id, rule: p.rule, groups: p.groups, shared: true });
    render();
  };
  for (const b of all("[data-ponto-shared-ask]")) b.onclick = () => { PONTO_SHARED_ASK = s.id; render(); };
  for (const b of all("[data-ponto-shared-keep]")) b.onclick = () => { PONTO_SHARED_ASK = null; render(); };
  for (const b of all("[data-ponto-shared-unlink]")) b.onclick = () => {
    const key = "ponto-shared|" + s.id;
    // Only from its question: one tap never disconnects everyone.
    if (PONTO_SHARED_ASK !== s.id) return;
    if (DISCONNECT.has(key) && !disconnectRefused(DISCONNECT.get(key))) return;
    PONTO_SHARED_ASK = null;
    const request = newRequestId();
    DISCONNECT.set(key, { request, said: null });
    send({ v: 1, kind: "ponto.unlink", request, id: s.id, shared: true });
    render();
  };
}
// **"<by> stopped sharing <name>", once each** (#1845's review): the facts'
// `ponto_shared_ended` keeps each end for a week, so the card keeps which it
// has said. Said for the rest of the page's life, then not again.
const PONTO_ENDED_KEY = "vilago-ponto-shared-ended";
const PONTO_ENDED_NOW = new Set();
function pontoSharedEndedNow() {
  const all = (ACS.facts && Array.isArray(ACS.facts.ponto_shared_ended) ? ACS.facts.ponto_shared_ended : [])
    .filter((e) => e && typeof e.name === "string" && typeof e.by === "string" && typeof e.at === "number");
  const key = (e) => String(e.id || e.name) + "|" + e.at;
  let seen = [];
  try { seen = JSON.parse(localStorage.getItem(PONTO_ENDED_KEY) || "[]"); } catch (e) { seen = []; }
  if (!Array.isArray(seen)) seen = [];
  const shown = all.filter((e) => PONTO_ENDED_NOW.has(key(e)) || !seen.includes(key(e)));
  const fresh = shown.filter((e) => !seen.includes(key(e)));
  if (fresh.length) {
    for (const e of fresh) PONTO_ENDED_NOW.add(key(e));
    // The facts drop an end after its week, and so does this.
    const keep = seen.filter((k) => all.some((e) => key(e) === k)).concat(fresh.map(key));
    try { localStorage.setItem(PONTO_ENDED_KEY, JSON.stringify(keep)); } catch (e) { /* said again next time */ }
  }
  return shown;
}
