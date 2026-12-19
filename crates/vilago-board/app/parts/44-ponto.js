// ---- Ponto's connections (Ponto step 5) ----
// **A service the person connects for their agents** (docs/designs/
// 2026-10-31-ponto.md, step 5): from the catalog the facts carry, or by hand.
// Its key is sealed on this phone with what it's for, and checked through the
// way out before it's kept; agents see only a stand-in. The Services card
// lists each one; its page has its rules, Replace the key and Disconnect.
const PONTO_ID = /^[a-z][a-z0-9-]{0,39}$/;
const PONTO_OFF = "Connections need the way out, which isn't running on this install.";
// **Two rules** (#2039, D1): "ask before changes" went, and one stored so
// reads as freely, as the harness loads it.
const PONTO_RULES = ["read_only", "read_and_change"];
function pontoRule(r) { return r === "read_only" ? "read_only" : "read_and_change"; }
// **Why an entry isn't offered** (Yuki, 2026-11-03): its terms keep several
// people's personal keys for apps that sign in.
const PONTO_ONE = "Only on an install that serves one person: its terms keep several people's keys for apps that sign in";
const PONTO_RULE_WORDS = {
  read_only: { label: "Read only", sub: "Every change is refused.", short: "reads only" },
  read_and_change: { label: "Read and change freely", sub: "Only what costs money asks you first, each time.",
    short: "reads and changes freely" },
};
// **An MCP server's rules, in its terms** (Ponto step 9c): its tools, not
// requests, with no card for a call (#2039, D12).
const PONTO_MCP_RULE_SUB = {
  read_only: "Only the tools it marks read-only.",
  read_and_change: "All its tools, with no card. Only what may move money asks you first.",
};
// The by-hand form as it starts: a header, as most APIs take a key.
const PONTO_FORM = { what: "api", name: "", about: "", hosts: "", private_host: "", place: "header",
  hname: "Authorization", tpl: "Bearer {}", user: "", qname: "", env: "", test_path: "", mcp_url: "",
  tool: "", version: "", cmd: "", vals: "", reach: "", regq: "" };
// Its fields, each kept with the draft as it's typed: none is a secret.
const PONTO_FIELDS = ["name", "about", "hosts", "private_host", "hname", "tpl", "user", "qname", "env", "test_path",
  "mcp_url", "tool", "version", "cmd", "vals", "reach", "regq"];
function pontoStrs(a) { return Array.isArray(a) ? a.filter((x) => typeof x === "string" && x) : []; }
function pontoCatalog() {
  const all = ACS.facts && Array.isArray(ACS.facts.ponto_catalog) ? ACS.facts.ponto_catalog : [];
  return all.filter((e) => e && typeof e.id === "string" && PONTO_ID.test(e.id) && typeof e.name === "string");
}
function pontoEntry(id) { return pontoCatalog().find((e) => e.id === id) || null; }
// **The local servers Setup lists** (Ponto step 10c4), from the facts'
// `ponto_local_catalog`: each runs on this machine, looked up when opened.
function pontoLocalCatalog() {
  const all = ACS.facts && Array.isArray(ACS.facts.ponto_local_catalog) ? ACS.facts.ponto_local_catalog : [];
  return all.filter((e) => e && typeof e.id === "string" && PONTO_ID.test(e.id) && typeof e.name === "string" &&
    typeof e.package === "string");
}
function pontoLocalEntry(id) { return pontoLocalCatalog().find((e) => e.id === id) || null; }
// **The drafts the person's agents made** (Ponto step 6b), from the facts'
// `ponto_drafts`: the hosts, the site and what's flagged are the harness's;
// what it's for and what to pick are the agent's words, quoted as theirs.
const PONTO_DRAFT_ID = /^d-[0-9a-f]{16}$/;
function pontoDrafts() {
  const all = ACS.facts && Array.isArray(ACS.facts.ponto_drafts) ? ACS.facts.ponto_drafts : [];
  return all.filter((d) => d && typeof d.id === "string" && PONTO_DRAFT_ID.test(d.id) && typeof d.name === "string" &&
    !(PONTO_DISMISSED.has(d.id) && PONTO_DISMISSED.get(d.id).ok === true));
}
function pontoDraft(id) { return pontoDrafts().find((d) => d.id === id) || null; }
// **A local MCP server's draft** (Ponto step 10c3), by its name in the MCP
// registry, that can be connected now; or null.
function pontoLocalDraft(id) {
  const d = pontoDraft(id);
  return d && typeof d.mcp_server === "string" && !(typeof d.refused === "string" && d.refused) ? d : null;
}
// **A Dismiss of ours** (`ponto.dismiss`), by the draft's id: its request,
// and what came of it.
const PONTO_DISMISSED = new Map();
// **The person's connections, from the facts**: each `{kind: "ponto", id, …}`.
function pontoConnections() {
  const all = ACS.facts && Array.isArray(ACS.facts.connections) ? ACS.facts.connections : [];
  return all.filter((c) => c && c.kind === "ponto" && typeof c.id === "string" && PONTO_ID.test(c.id));
}
function pontoConnection(id) { return pontoConnections().find((c) => c.id === id) || null; }
// **A connection's service** (#1828): a second Stripe is `stripe-2`, so its
// service is its id up to the `-2`. The accounts of one service are its
// connections with the same base.
function pontoBase(id) {
  const m = /^(.*?)-[0-9]+$/.exec(String(id || ""));
  return m ? m[1] : String(id || "");
}
// **Same service** (#1828): the same id base *and* the same name. A by-hand
// connection's id comes from its name, so "Office 365" is `office-365` and
// "Route 53" is `route-53`: not a second "Office" or "Route". A real second
// Stripe is `stripe-2` and named "Stripe".
function pontoServiceKey(c) { return pontoBase(c.id) + "\u0000" + pontoName(c); }
function pontoAccounts(id) {
  const c = pontoConnection(id);
  return c ? pontoConnections().filter((x) => pontoServiceKey(x) === pontoServiceKey(c)) : [];
}
// **Whether the way out runs** (j9's answer to Q2): without it no connection
// works and no key can be checked.
function pontoOn() { return !!(ACS.facts && ACS.facts.ponto_on === true); }
// The founder is told what turns it on.
function PontoOff() {
  return html`<p class="lead">${PONTO_OFF}</p>${
    AGENTS && AGENTS.operator === true ? html`<p class="hint">[proxy] in config.toml turns it on.</p>` : null}`;
}

// ---- Setup's connect-a-link jobs (#1808) ----
// **The person's Setup jobs**, newest first, from the facts' `ponto_connecting`.
// One runs at a time; a second paste while one runs is refused by the
// harness, and its refusal is said beside the box.
const PONTO_JOB_ID = /^c-[0-9a-f]{16}$/;
function pontoConnecting() {
  const all = ACS.facts && Array.isArray(ACS.facts.ponto_connecting) ? ACS.facts.ponto_connecting : [];
  // **A search's job has no site** until a result's page is read (#1829):
  // its query is what it's known by until then.
  return all.filter((j) => j && typeof j.id === "string" && PONTO_JOB_ID.test(j.id) &&
    (typeof j.site === "string" || typeof j.query === "string"));
}
// **The link a person pasted, kept while the harness answers**: sent with the
// tap, and never a secret. Cleared when the facts name a job for it.
const PONTO_TYPED_LINK = { link: "", refused: null };
// **The box's own check**: https:// only — the harness refuses the rest, and
// the box says so before sending one it can see is wrong.
function pontoLinkOk(link) {
  return /^https:\/\/\S+$/.test(String(link || "").trim());
}
// **A flagged host's why, in words** (#1808): where the flag came from.
function pontoFlaggedWhy(w) {
  const why = String(w || "");
  return why === "key_page" ? "off the key page's site"
    : why === "link" ? "off the link you pasted"
    : why === "key_page,link" ? "off both the key page's site and the link you pasted"
    // **A search's** (#1829): off the site the agent picked from its results.
    : why === "result" ? "off the site the agent picked"
    : why === "key_page,result" ? "off both the key page's site and the site the agent picked"
    : "off the site you pasted";
}
// **Where a draft came from, on its page** (#1808, #1829): the site the
// person's link was on, or the one an agent picked from a web search --
// its pick, never one the person chose.
function pontoDraftFromWords(d) {
  if (!d || !d.from || typeof d.from.site !== "string") return "";
  return d.from.search === true ? "An agent picked " + d.from.site + " from a web search: " +
    "check it's the service's own site before you make a key." : "An agent worked this out from " + d.from.site +
    ": check the address.";
}
// **The steps, with every link's domain shown** (#1808): the harness finds
// the links and flags the off-site ones; the card prints them as text.
function pontoStepWords(steps) {
  return steps.map((st) => {
    let text = String(st.text || "");
    for (const l of Array.isArray(st.links) ? st.links : []) {
      const u = String(l.url || "");
      if (!u) continue;
      const flag = l.flagged === true ? " (off the service\'s site — check it)" : "";
      text = text.split(u).join(u + " [" + String(l.host || "") + "]" + flag);
    }
    return text;
  });
}

// ---- Setup's connect-a-link jobs (#1808) ----
// **The person's Setup jobs**, newest first, from the facts' `ponto_connecting`.
// One runs at a time; a second paste while one runs is refused by the
// harness, and its refusal is said beside the box.
function pontoName(c) { return String(c.account || c.name || c.id || ""); }
function pontoAnd(items) {
  return items.length < 2 ? items.join("") : items.slice(0, -1).join(", ") + " and " + items[items.length - 1];
}
// Where its key goes: its hosts, and the person's own address.
function pontoHosts(x) {
  // **The person's own site**, where it asks for one and they haven't said
  // it yet (#1443): `your-site.atlassian.net`.
  const a = x.asks && x.asks.site && typeof x.asks.site.template === "string" && !x.asks.site.value
    ? [x.asks.site.template.replace("{site}", "your-site")]
    // **Their own server**, before they've named it (`Asks::host`).
    : x.asks && x.asks.host && !x.asks.host.value ? ["your own server"] : [];
  return pontoAnd(a.concat(pontoStrs(x.hosts), typeof x.private_host === "string" && x.private_host ? [x.private_host] : []));
}
// **What its person granted it** (t4306): its grant's scopes, as the service
// last said them; none for a pasted key.
function pontoGranted(c) { return pontoStrs(c.granted); }
function Granted({ c }) {
  const g = pontoGranted(c);
  if (!g.length) return null;
  return html`<div class="sect">What you granted it</div>
    <p class="hint granted">${(g.length > 1 ? g.length + " permissions: " : "") + g.join(", ")}</p>
    <p class="hint">${"As " + pontoName(c) + " last said. To grant fewer, sign in again and agree to fewer on its page."}</p>`;
}
// What agents see in the key's place: `GH_TOKEN and GITHUB_TOKEN = vilago-secret:github`.
function pontoSees(x) {
  const env = pontoStrs(x.env);
  return env.length && typeof x.placeholder === "string" ? pontoAnd(env) + " = " + x.placeholder : "";
}
// **What a new key would add** (deploy's note on #1377): the hosts the
// catalog has added since it was connected, which Replace the key takes.
function pontoOnReplace(c, name) {
  const extra = pontoStrs(c && c.hosts_on_replace);
  // **A waiting move does not ride Replace** (#1846's new head): a signed
  // list in use sends no hosts_on_replace, and only the move's own page
  // OKs it.
  if (!extra.length) return "";
  return "Replacing the key also sends it to " + pontoAnd(extra) + ": vilago has added " +
    (extra.length > 1 ? "them" : "it") + " to " + name + " since you connected it.";
}
function pontoInitials(name) {
  const caps = String(name).match(/[A-Z0-9]/g);
  return caps && caps.length > 1 ? caps[0] + caps[1] : String(name).slice(0, 2).toUpperCase();
}
// **An MCP server's facts** (Ponto step 9c): `{url, listed_at, changed,
// pin, tools, tools_count}`, or null for any other kind. A local
// one's `program` is where a remote one's `url` is (step 10a3).
function pontoMcp(c) {
  const m = c && c.mcp;
  return m && typeof m === "object" && (typeof m.url === "string" || typeof m.program === "string") ? m : null;
}
// **A local server's version and its update** (Ponto step 10b5): `{tool,
// version, now, runtime, updates, looked_at, newer: {version, published,
// waits_until}, deprecated, said, changed, back, reads, reads_off}`, or
// null for any other kind. `deprecated` is npm's words on the version installed (j2's N3 on
// #1505).
function pontoLocal(c) {
  const l = c && c.local;
  return l && typeof l === "object" && typeof l.version === "string" ? l : null;
}
// A Unix time's day, as `when` says one.
function pontoDay(t) { return when(new Date(t * 1000).toISOString().slice(0, 10)); }
// **"Install 1.9.0" or "Back to 1.2.3" sent, by connection** (Ponto step
// 10b5): its request, which it was, the version, and what the harness said
// once it answered (`null` until then).
const PONTO_UPDATE = new Map();
// **A lookup in the MCP registry, from the program form** (Ponto step
// 10c1): its request and query, what the harness said once it answered
// (`null` until then), the servers found, the way picked from a search,
// which asks again by its server's name for its program, and the way put
// in the form. Only for this page's life.
let PONTO_REG = null;
// The draft whose server was looked up for its form, once (Ponto step 10c3).
let PONTO_REG_ASKED = null;
function pontoRegLook(query, pick) {
  const q = String(query || "").trim();
  if (!q || q.length > 200 || (PONTO_REG && PONTO_REG.said === null)) return;
  PONTO_REG = { request: newRequestId(), query: q, said: null, ok: null, servers: [],
    pick: typeof pick === "string" ? pick : null, used: null };
  send({ v: 1, kind: "ponto.registry", request: PONTO_REG.request, query: q });
}
// **A way, put in the form**: where it comes from, its version, how it
// starts and what it's given, and its name and words where the form has
// none. The hosts its key goes to stay its person's to say.
// **A form field the harness's answer fills, in the page too**: Setup keeps
// what's typed across a render and puts it back, so a field that held text
// would otherwise get its old text back over the new.
function pontoFieldSet(g, k, v) {
  g[k] = v;
  const list = typeof document !== "undefined" && document.getElementById ? document.getElementById("list") : null;
  const el = list && list.querySelectorAll ? Array.from(list.querySelectorAll("[data-ponto" + k.replace(/_/g, "") + "]"))[0] : null;
  if (el) el.value = v;
}
function pontoRegUse(g, s, w) {
  const tool = String(w.tool || "");
  pontoFieldSet(g, "tool", tool);
  pontoFieldSet(g, "version", String(w.version || ""));
  // With no program it names, how it starts is its person's to say.
  pontoFieldSet(g, "cmd", /^mcpb:/.test(tool) || typeof w.program !== "string" ? "" : [w.program].concat(pontoStrs(w.args)).join(" "));
  // **A draft's settings stay** (Ponto step 10c3): its agent's word, over
  // the registry's value by the same name.
  // Never one where the registry puts the key (j2's F1 on #1501).
  const keyed = new Set(pontoStrs(w.env).filter((v) => v.includes("{key}")).map((v) => v.split("=")[0]));
  const mine = pontoWords(g.agentvals).filter((v) => !keyed.has(v.split("=")[0]));
  const named = new Set(mine.map((v) => v.split("=")[0]));
  pontoFieldSet(g, "vals", pontoStrs(w.env).filter((v) => !named.has(v.split("=")[0])).concat(mine).join(" "));
  if (!String(g.name || "").trim()) pontoFieldSet(g, "name", String(s.title || "") || String(s.name).split("/").pop());
  if (!String(g.about || "").trim()) pontoFieldSet(g, "about", String(s.about || ""));
  PONTO_REG.used = { s, w };
}
// Who published it, as the registry checked: a GitHub account or a domain.
function pontoPublisher(p) {
  return p && typeof p.github === "string" ? "the GitHub account " + p.github
    : p && typeof p.domain === "string" ? p.domain
    // **A package from its own registry** (Ponto step 10c4): not checked.
    : p && (typeof p.npm === "string" || typeof p.pypi === "string")
      ? "its owner on " + (typeof p.npm === "string" ? "npm" : "PyPI") + ", whom the MCP registry hasn't checked"
    : "nobody it checked";
}
// **The registry's answer to our lookup**: its servers; and a way picked
// from a search, its server asked for by name, put in the form.
function onRegistry(p) {
  const r = PONTO_REG;
  if (!r || p.request !== r.request) return;
  r.said = String(p.said || "");
  r.ok = p.ok === true;
  r.servers = Array.isArray(p.servers) ? p.servers.filter((s) => s && typeof s.name === "string") : [];
  const s = r.servers[0];
  // **The way picked, by its package** (j2's N2 on #1498): the server may
  // have published another version since the search.
  const w = r.pick !== null && s && Array.isArray(s.ways) ? s.ways.find((x) => x && x.tool === r.pick) : null;
  if (r.pick !== null && s && !w) {
    r.said = "It doesn't offer " + r.pick + " any more. Pick one of its ways again.";
    r.ok = false;
  } else if (w && typeof w.refused !== "string" && SETUPF && SETUPF.form) {
    pontoRegUse(SETUPF.form, s, w);
    keepSetup();
  }
}
// **A program that takes no key** (Ponto step 10c2): its command and its
// values put {key} nowhere. Nothing is pasted, and it needs no host.
function pontoKeyless(g) {
  return g.what === "local" && !/\{key\}/.test(String(g.cmd || "") + " " + String(g.vals || ""));
}
// **What Setup's list counts as reads** (Ponto 10d): a listed server's
// `reads`, each `{route, keys}`, which read only takes though they're sent
// as changes, one with keys only with a body of those; or `reads_off`, why
// none do for this one.
function Reads({ l }) {
  if (!l) return null;
  const reads = Array.isArray(l.reads) ? l.reads.filter((r) => r && typeof r.route === "string") : [];
  if (reads.length) {
    return html`<p class="hint">${"Setup's list counts these as reads, though they're sent as changes, so " +
      "they run under read only too: " + reads.map((r) => r.route +
        (Array.isArray(r.keys) ? ", when its body has only the fields listed for it" : "")).join("; ") + "."}</p>`;
  }
  return typeof l.reads_off === "string" && l.reads_off ? html`<p class="hint">${"Setup's list counts some of " +
    "its requests as reads, but not for this one: " + l.reads_off + "."}</p>` : null;
}
// **Its updates**: the newer one the day's look found, to install on a yes,
// or that it's the newest; Back to the one an update replaced; and a
// change to its files since they were installed, said.
function Update({ c, l }) {
  if (l.updates !== true) return null;
  const u = PONTO_UPDATE.get(c.id);
  const going = !!u && u.said === null;
  // **Deprecated by its maintainers** (j2's N3 on #1505): said in their
  // words, and what's offered is their current version, though its number
  // may be lower.
  const dep = typeof l.deprecated === "string" && l.deprecated ? l.deprecated : null;
  const n = l.newer && typeof l.newer.version === "string" ? l.newer : null;
  const waits = !!n && typeof n.waits_until === "number" && n.waits_until * 1000 > Date.now();
  return html`<div class="sect">Its updates</div>
    ${l.changed === true ? html`<p class="note bad">Its files changed since they were installed. Installing a version replaces them.</p>` : null}
    ${dep ? html`<p class="note bad">${"Its maintainers deprecated " + l.version + " on npm: “" + dep + "”"}</p>` : null}
    ${n ? html`<p class="hint">${n.version + (dep ? " is their current version" : " is out") +
      (typeof n.published === "number" ? ", published " + pontoDay(n.published) : "") + "." + (waits
        ? " It's under a week old, and most poisoned releases are caught within days: it's a week old on " +
          pontoDay(n.waits_until) + "." : " It's installed beside this one, which stays until it has listed its tools.")}</p>
      ${going ? null : html`<button class="small" data-ponto-update=${c.id} data-version=${n.version}
        data-now=${waits ? "1" : null}>${"Install " + n.version + (waits ? " now" : "")}</button>`}`
    : typeof l.looked_at === "number" ? html`<p class="hint">${typeof l.said === "string" && l.said
      ? "Its newest couldn't be looked for: " + l.said
      : dep ? "No other version is offered, as of " + age(l.looked_at) + "." : "It's the newest, as of " + age(l.looked_at) + "."}</p>`
    : html`<p class="hint">Its newest is looked for once a day.</p>`}
    ${typeof l.back === "string" && l.back && !going
      ? html`<button class="quiet" data-ponto-revert=${c.id}>${"Back to " + l.back}</button>` : null}
    ${going ? html`<p class="hint">${u.kind === "revert" ? "Putting " + u.version + " back…" : "Installing " + u.version + "…"}</p>`
      : u ? html`<p class=${u.ok ? "hint" : "perr"}>${String(u.said)}</p>` : null}
    ${l.now === true ? html`<p class="hint">You said to install this version before it was a week old.</p>` : null}`;
}
function pontoTools(m) {
  return Array.isArray(m.tools) ? m.tools.filter((t) => t && typeof t.name === "string" && t.name) : [];
}
// "46 tools, 30 marked read-only by it", or that none are listed yet.
function pontoToolsLine(m) {
  const n = typeof m.tools_count === "number" ? m.tools_count : pontoTools(m).length;
  if (typeof m.listed_at !== "number") return "Not listed yet: your agents' first turn lists them.";
  const reads = pontoTools(m).filter((t) => t.read_only === true).length;
  return n + (n === 1 ? " tool" : " tools") + ", " + reads + " marked read-only by it" +
    (n > pontoTools(m).length ? " (of the first " + pontoTools(m).length + ")" : "");
}
// A connection's line on the Services card.
function pontoLine(c) {
  if (!pontoOn()) return "off: the way out isn't running";
  const w = PONTO_RULE_WORDS[pontoRule(c.rule)];
  const m = pontoMcp(c);
  const tools = !m ? "" : m.changed === true ? "its tools changed"
    : typeof m.tools_count === "number" && typeof m.listed_at === "number" ? m.tools_count + " tools" : "";
  return [typeof c.signed_in_as === "string" ? c.signed_in_as : "", w ? w.short : "", tools,
    c.groups === true ? "in groups too" : ""].filter(Boolean).join(" · ");
}
// **The rules a person picks**: the two, for any connection (#2039), and
// the groups switch. An MCP server's in its terms.
function pontoRuleRows(rule, mcp) {
  return PONTO_RULES.map((k) => ({
    k, on: pontoRule(rule) === k, label: PONTO_RULE_WORDS[k].label, sub: (mcp && PONTO_MCP_RULE_SUB[k]) || PONTO_RULE_WORDS[k].sub }));
}
function pontoGroupsWords(groups) {
  return groups ? "On: it works in your groups too, where everyone there sees what it reads."
    : "Off: it works only in your one-to-ones with your agents.";
}
function Rules({ rule, groups, mcp }) {
  return html`${pontoRuleRows(rule, mcp).map((r) => html`<${Choice} attr="data-ponto-rule" value=${r.k} on=${r.on}
    label=${r.label} sub=${r.sub}/>`)}
    <${Switch} label="In your groups too" hook=${{ "data-ponto-groups": "1" }} on=${groups}/>
    <p class="hint">${pontoGroupsWords(groups)}</p>`;
}

