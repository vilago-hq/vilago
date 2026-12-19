// **Your services as rows on Setup's front page** (#1828): today's Ponto
// and SSH connections, one row per service -- "N accounts" for more than
// one of a service, its one-line state for a single one -- each to its
// page; then the one "Browse & search services ›" row, which opens
// #1829's page and, until that lands, today's Connect a service list.
function ServicesRows() {
  // **Connected again**: a Disconnect that was done, and facts newer than
  // its answer, end it, as a service's card does.
  for (const [key, d] of DISCONNECT) {
    if (!key.startsWith("ponto|") || d.said === null || d.ok === false || FACTS_SEEN <= d.factsAt) continue;
    DISCONNECT.delete(key);
  }
  // A harness from before Ponto says nothing of it — but the one Browse &
  // search row always shows (#1828): it opens the list, which says the same.
  const has_facts = !!(ACS.facts && typeof ACS.facts.ponto_on === "boolean");
  const on = has_facts && pontoOn();
  // **Grouped by service** (`pontoServiceKey`): the same id base and the
  // same name, so a second Stripe is `stripe-2` named "Stripe", while
  // "Office 365" (`office-365`) is not folded under "Office".
  const byService = new Map();
  for (const c of pontoConnections()) {
    const k = pontoServiceKey(c);
    if (!byService.has(k)) byService.set(k, []);
    byService.get(k).push(c);
  }
  return html`${[...byService.values()].map((cs) => {
    const first = cs[0];
    // A Disconnect under way is said on the row, as the old card said it.
    const gone = cs.length === 1 ? DISCONNECT.get("ponto|" + first.id) : null;
    const leaving = !!gone && !disconnectRefused(gone);
    return html`<${Row} hook=${{ "data-ponto-page": first.id }} name=${pontoName(first)}
      line=${cs.length > 1 ? cs.length + " accounts" : leaving ? String(gone.said || "Disconnecting…") : pontoLine(first)}/>`;
  })}
  ${sshConnections().map((c) => {
    // **Its SSH servers**, one row (a service with its servers listed on
    // its page).
    const n = sshServers(c).length;
    return html`<${Row} hook=${{ "data-ssh-page": c.id }} name=${String(c.name || c.id)}
      line=${"SSH · " + n + (n === 1 ? " server" : " servers")}/>`;
  })}
  <${Row} hook=${{ "data-setup-open": "ponto-browse" }} disc="+" name="Browse & search services"
    line=${on ? "Anything with an API, worked out from its docs" : "off: the way out isn't running"}/>
  ${has_facts && !on && AGENTS && AGENTS.operator === true ? html`<p class="hint">[proxy] in config.toml turns it on.</p>` : null}`;
}

// **Connect a service**: the catalog, each to its flow or its page once
// connected -- the everyday services first, then the developer tools folded
// below them with An MCP server and Another service, by hand (Yuki,
// 2026-11-04, option 1 on t4389's card). **Another service is below the
// fold too** (Yuki, 2026-11-04, t4414), seen without opening it: both rows
// open the same flow.
function PontoListView() {
  const page = (body) => html`<${Page} back="setup" label="Setup" name="Connect a service">${body}<//>`;
  if (!pontoOn()) return page(html`<${PontoOff}/>`);
  // **Drafted for you** (Ponto step 6b): what an agent drafted, first, each
  // to its About, with what's off its site said on the row.
  const drafts = pontoDrafts();
  const rows = pontoRows();
  const dev = rows.filter((r) => r[0].developer === true);
  const another = html`<${MoreRow} name="Another service" line="One that isn't listed: you say where its key goes"
    hook=${{ "data-setup-open": "ponto-new" }}/>`;
  return page(html`<p class="lead">Your agents use it with your key. The harness keeps the key: they see a stand-in, and the key goes only to the service's own addresses.</p>
    ${drafts.length ? html`<div class="sect">Drafted for you</div>` : null}
    ${drafts.map((d) => {
      const flagged = pontoStrs(d.flagged).length + (typeof d.revoke_flagged === "string" && d.revoke_flagged ? 1 : 0);
      const line = typeof d.refused === "string" && d.refused ? "can't be connected now"
        : typeof d.mcp_server === "string" ? "from the MCP registry, by " + String(d.by || "your agent")
        : flagged ? flagged + (flagged > 1 ? " addresses" : " address") + " off " + String(d.domain || "its site")
        : "by " + String(d.by || "your agent");
      return html`<${Row} disc=${pontoInitials(d.name)} name=${String(d.name)} line=${line}
        act=${html`<${Button} cls="small" hook=${{ "data-setup-open": "ponto-draft-" + d.id }}>Look<//>`}/>`;
    })}
    ${drafts.length ? html`<div class="sect">Listed</div>` : null}
    ${rows.filter((r) => r[0].developer !== true).map((r) => html`<${ListRow} r=${r}/>`)}
    <${LinkBox}/>
    <details class="donebox" data-fold="ponto-dev" open=${FOLDS.has("ponto-dev") || null}><summary>
      <div class="sect">Developer tools <span class="c">${dev.length}</span></div></summary>
      ${dev.map((r) => html`<${ListRow} r=${r}/>`)}
      ${pontoLocalCatalog().map((e) => html`<${MoreRow} name=${String(e.name)}
        line=${e.linked === true ? "Connected: its page is in your list above" : "Runs on this machine: " + String(e.about || "")}
        hook=${{ "data-setup-open": "ponto-local-" + e.id }}/>`)}
      <${MoreRow} name="An MCP server" line="One by its address: your agents use its tools" hook=${{ "data-ponto-mcp": "1" }}/>
      <${MoreRow} name="An SSH server" line="Your agents sign in to it with a key vilago keeps" hook=${{ "data-ssh-new": "1" }}/>
      ${another}</details>
    ${another}`);
}
// **A way in that isn't listed, as a row**: a `+`, what it is, and Set up.
function MoreRow({ name, line, hook }) {
  return html`<${Row} disc="+" name=${name} line=${line} act=${html`<${Button} cls="small" hook=${hook}>Set up<//>`}/>`;
}
// **The paste-a-link box, and the jobs it started** (#1808): the box under
// the catalog ("Something else? Paste a link."), a job's looking state with
// its Cancel, its drafted outcome opened by the page below, and its
// can't-connect sentence.
function LinkBox() {
  const typed = PONTO_TYPED_LINK || {};
  return html`<${JobRows}/><div class="sect">Something else? Paste a link.</div>
    ${typed.refused ? html`<p class="perr">${String(typed.refused)}</p>` : null}
    <div class="provrow"><${Field} attrs=${{ "data-ponto-link": "1", type: "text", placeholder: "https:// the service's own page",
      autocomplete: "off" }} value=${String(typed.link || "")}/><button class="small" data-ponto-go="1">Look into it</button></div>`;
}

// **Setup's jobs, each a row** (#1808): looking, with its Cancel; drafted,
// with its Look; or its can't-connect sentence. **A search's** (#1829) is
// known by what was searched until a result's page is read, and says the
// agent picked its site.
function JobRows() {
  return pontoConnecting().map((j) => {
    const site = typeof j.site === "string" && j.site ? j.site : "";
    const query = typeof j.query === "string" ? j.query : "";
    if (j.state === "looking") {
      const read = typeof j.pages === "number" && typeof j.budget === "number" ? j.pages + " of " + j.budget + " pages read" : "";
      return html`<${Row} disc="…" name=${site ? "Looking into " + site + "…" : "Searching the web for “" + query + "”…"}
        line=${site || typeof j.found !== "number" ? read : j.found + (j.found === 1 ? " result" : " results") + " found"}
        act=${html`<${Button} cls="small" hook=${{ "data-ponto-cancel": j.id }}>Cancel<//>`}/>`;
    }
    if (j.state === "drafted") {
      const d = typeof j.draft === "string" ? pontoDraft(j.draft) : null;
      const name = String(d && d.name || site || query);
      return html`<${Row} disc=${pontoInitials(name)} name=${name}
        line=${query ? "An agent picked " + (site || "a site") + " from a web search" : "An agent worked this out from " + site}
        act=${d ? html`<${Button} cls="small" hook=${{ "data-ponto-draft-open": j.id }}>Look<//>` : null}/>`;
    }
    if (j.state === "cant") {
      return html`<${Row} disc="×" name=${site || "“" + query + "”"} line=${String(j.said || "It couldn't be worked out from what was read.")}
        act=${j.reason === "in_catalog" && typeof j.entry === "string"
          ? html`<${Button} cls="small" hook=${{ "data-setup-open": "ponto-add-" + j.entry }}>Go there<//>` : null}/>`;
    }
    return null;
  });
}


// **The catalog's rows** (t4389): each entry with a row of its own, and
// after it those that share it (`row_of`), other ways into its service.
function pontoRows() {
  const all = pontoCatalog();
  const own = (e) => typeof e.row_of !== "string" || !all.some((h) => h.id === e.row_of && typeof h.row_of !== "string");
  const rows = all.filter(own).map((e) => [e]);
  for (const e of all) if (!own(e)) rows.find((r) => r[0].id === e.row_of).push(e);
  return rows;
}
// **A row of Connect a service**: an entry, to its flow or its page once
// connected; a service with several ways in, to its ways.
function ListRow({ r }) {
  const e = r[0];
  const linked = r.some((w) => w.linked === true || !!pontoConnection(w.id));
  // **One not offered here** (Yuki, 2026-11-03): for an install that
  // serves one person only, as its line says.
  const off = !linked && r.every((w) => w.offered === false);
  const [hook, words] = r.length > 1 ? [{ "data-setup-open": "ponto-ways-" + e.id }, linked ? "Open" : "Connect"]
    : linked ? [{ "data-ponto-page": e.id }, "Open"] : [{ "data-setup-open": "ponto-add-" + e.id }, "Connect"];
  return html`<${Row} disc=${pontoInitials(e.name)} name=${String(e.name)}
    line=${off ? PONTO_ONE : r.length > 1 ? pontoAnd(r.map((w) => String(w.name))) : String(e.about || "")}
    act=${off ? null : html`<${Button} cls="small" hook=${hook}>${words}<//>`}/>`;
}
// **A service's ways in** (t4389), from its row: each a connection of its
// own, to its flow or its page.
function WaysView({ id }) {
  const r = pontoOn() && pontoRows().find((x) => x[0].id === id);
  if (!r) return html`<${PontoListView}/>`;
  return html`<${Page} back="setup-ponto" label="Connect a service" name=${String(r[0].name)}>
    <p class="lead">${"You can connect " + r[0].name + " in " + r.length + " ways. Each is a connection of its own."}</p>
    ${r.map((w) => html`<${ListRow} r=${[w]}/>`)}<//>`;
}

// **The flow's draft**, by what it's for: `add:<catalog id>`, `new`, or
// `key:<connection id>` for a new key. Kept as every flow's is: never the key.
function openPonto(which, row) {
  if (!SETUPF) {
    try { SETUPF = JSON.parse(localStorage.getItem(SETUP_KEY) || "null"); } catch (e) { SETUPF = null; }
  }
  if (!SETUPF || SETUPF.done || SETUPF.flow !== "ponto" || SETUPF.which !== which) {
    SETUPF = { flow: "ponto", which, step: which.startsWith("key:") ? "paste" : which.startsWith("signin:") ? "signin"
      : "about", nonce: newRequestId(), row: row || null, handoff: null, done: false, private_host: "",
      form: { ...PONTO_FORM }, rule: "read_and_change", groups: false, saving: null, said: "", saved: false,
      how: null, signin: null, ask_username: "", ask_site: "", ask_value: "", ask_host: "", ask_region: "", probe: null };
    keepSetup();
  }
  if (!SETUPF.form || typeof SETUPF.form !== "object") SETUPF.form = { ...PONTO_FORM };
  // **A local server's draft fills the program form** (Ponto step 10c3),
  // once: its name and words, its hosts and settings, and its name in the
  // registry, to look up.
  const local = which.startsWith("draft:") ? pontoLocalDraft(which.slice(6)) : null;
  // **A local server Setup lists** (Ponto step 10c4): the same, as
  // Setup's own word, and its one way put in the form when it comes.
  const listed = which.startsWith("local:") ? pontoLocalEntry(which.slice(6)) : null;
  if (listed && SETUPF.form.curated !== listed.id) {
    const settings = pontoStrs(listed.settings).join(" ");
    // **Where its key goes** (Ponto step 10c4b): the header its server
    // sends it in, for one that takes a key.
    const header = listed.header && typeof listed.header.name === "string" && typeof listed.header.template === "string"
      ? listed.header : null;
    SETUPF.form = { ...PONTO_FORM, what: "local", name: String(listed.name), about: String(listed.about || ""),
      hosts: pontoStrs(listed.hosts).join(" "), vals: settings, agentvals: settings, regq: String(listed.package),
      curated: listed.id, ...(header ? { place: "header", hname: header.name, tpl: header.template } : {}) };
    SETUPF.step = "form";
    keepSetup();
  }
  if (local && SETUPF.form.drafted !== local.id) {
    const settings = pontoStrs(local.settings).join(" ");
    SETUPF.form = { ...PONTO_FORM, what: "local", name: String(local.name || ""), about: String(local.about || ""),
      hosts: pontoStrs(local.hosts).join(" "), vals: settings, agentvals: settings, regq: String(local.mcp_server),
      drafted: local.id, draftedby: String(local.by || ""), draftedhosts: pontoStrs(local.hosts) };
    SETUPF.step = "form";
    keepSetup();
  }
  if (row && SETUPF.row !== row) { SETUPF.row = row; keepSetup(); }
}
// What the flow is for, and what it says.
function pontoWhat(f) {
  const which = String(f.which || "");
  let kind = which === "new" ? "new" : which.slice(0, which.indexOf(":"));
  const id = kind === "new" ? "" : which.slice(which.indexOf(":") + 1);
  // **A local server drafted by its registry name** (Ponto step 10c3): its
  // flow is the program form's, which its draft prefilled.
  if ((kind === "draft" && pontoLocalDraft(id)) || (kind === "local" && pontoLocalEntry(id))) kind = "new";
  const entry = kind === "new" ? null : kind === "draft" ? pontoDraft(id) : pontoEntry(id);
  const conn = kind === "key" || kind === "signin" ? pontoConnection(id) : null;
  const name = kind === "new" ? (String(f.form.name || "").trim() || "the service")
    : kind === "add" || kind === "draft" ? (entry ? entry.name
      : kind === "draft" ? (PONTO_DISMISSED.get(id) || {}).name || "The draft" : id)
    : conn ? pontoName(conn) : id;
  const asks = kind === "add" && !!entry && entry.asks_private_host === true;
  const page = entry && /^https:\/\//.test(String(entry.key_page || "")) ? String(entry.key_page) : "";
  // **Signing in on another device** (Ponto step 13b): chosen on About, or
  // again for one connected. A draft's flow is a catalog entry's (step 6b),
  // with no address of the person's own, and never a sign-in.
  const signs = kind === "signin" || (kind !== "key" && f.how === "signin");
  // **An MCP server by its address** (Ponto step 11c): a new one from the
  // form, or one connected that way, signed in to on its own page.
  const byAddress = kind === "new" ? signs : !!conn && conn.origin === "by_hand" && pontoSignedIn(conn);
  // **Signed in to on its own page** (Ponto step 14): OAuth's code, pasted
  // back from vilago's sign-in page, where the facts' `sign_in` says `code`.
  // Facts before step 14 don't say, and every sign-in was a device's.
  const byCode = (!!entry && entry.sign_in === "code") || byAddress;
  // Where a new one's token would go, as the harness found them: none
  // where it takes a key.
  const hosts = pontoStrs(f.probe && f.probe.hosts);
  const steps = kind === "signin" ? ["Sign in"] : kind === "key" ? ["Paste", "Check"]
    : kind === "new" ? ["About", "Service"].concat(signs ? ["Sign in"] : ["Paste", "Check"], ["Rules"])
    : signs ? ["About", "Sign in", "Rules"]
    : asks ? ["About", "Address", "Get a key", "Paste", "Check", "Rules"] : ["About", "Get a key", "Paste", "Check", "Rules"];
  const mine = kind === "key" || kind === "signin";
  const origin = f.row ? "row-" + f.row : mine ? "setup-ponto-row-" + id : "setup";
  const back = f.row ? "Tasks" : mine ? name : "Setup";
  const title = kind === "new" ? "Another service" : name;
  return { kind, id, entry, conn, name, asks, page, steps, origin, back, title, signs, byCode, byAddress, hosts };
}
// **A person's own address for it**: http://name:port, as the harness takes one.
function pontoAddress(s) {
  return /^http:\/\/[A-Za-z0-9.-]+:[0-9]{1,5}\/?$/.test(String(s || "").trim());
}
// **Whether its address on the person's network is instead of a server of
// theirs** (Yuki's call on t4407, N1 on #1462): a Nextcloud's, which may be at a
// public name instead. Home Assistant's is its only one.
function pontoOrServer(w) {
  const a = w && w.asks && w.kind === "add" ? pontoAsks(w.entry) : null;
  return !!(a && a.host);
}
// **Whether the address step can go on**: an address, or, where it's
// instead of a server of theirs, none.
function pontoAddressOk(w, v) {
  return pontoAddress(v) || (pontoOrServer(w) && !String(v || "").trim());
}
// **What it asks beside the key, now**: no server of theirs where they gave
// its address on their network instead (N1 on #1462).
function pontoAsksNow(w, f) {
  const a = w && w.kind === "add" ? pontoAsks(w.entry) : null;
  if (!a || !a.host || !(w.asks && pontoAddress(f.private_host))) return a;
  const rest = { ...a, host: null };
  return rest.username || rest.site || rest.value || rest.region ? rest : null;
}
function pontoSplit(s) { return String(s || "").split(/[\s,]+/).filter(Boolean); }
// Words between spaces, commas kept: a program's arguments and values.
function pontoWords(s) { return String(s || "").split(/\s+/).filter(Boolean); }
// **An MCP server's address** (Ponto step 9c): https:// and a host name,
// which is where its key goes. "" for anything else.
function pontoMcpHost(s) {
  const m = /^https:\/\/([A-Za-z0-9.-]+)(?:[/?#][\x21-\x7e]*)?$/.exec(String(s || "").trim());
  return m ? m[1].toLowerCase() : "";
}
// Where a form's key goes, as the paste screen says it.
function pontoFormHosts(g) { return g.what === "mcp" ? pontoMcpHost(g.mcp_url) : pontoHosts(pontoForm(g)); }
// **The form as the harness reads it** (`ponto::form::Form`): only its fields.
function pontoForm(g) {
  const placement = g.place === "basic" ? { basic: { username: String(g.user || "").trim(), password: "{}" } }
    : g.place === "query" ? { query: { name: String(g.qname || "").trim() } }
    : { header: { name: String(g.hname || "").trim(), template: String(g.tpl || "").trim() } };
  // **An MCP server** (Ponto step 9c): its address; the harness takes its
  // host as the one its key goes to.
  if (g.what === "mcp") {
    return { name: String(g.name || "").trim(), about: String(g.about || "").trim(), placement,
      mcp_url: String(g.mcp_url || "").trim() };
  }
  // **A program's MCP server** (Ponto step 10a3): installed at its version,
  // its key going to the hosts named.
  if (g.what === "local") {
    return { name: String(g.name || "").trim(), about: String(g.about || "").trim(), hosts: pontoSplit(g.hosts),
      placement, local: { tool: String(g.tool || "").trim(), version: String(g.version || "").trim(),
        command: pontoWords(g.cmd), env: pontoWords(g.vals), reach: pontoSplit(g.reach),
        // **Installed now, though under a week old** (Ponto step 10b4):
        // said only when its person chose it.
        ...(g.now === true ? { now: true } : {}) } };
  }
  const form = { name: String(g.name || "").trim(), about: String(g.about || "").trim(), hosts: pontoSplit(g.hosts),
    placement, env: pontoSplit(g.env) };
  if (String(g.private_host || "").trim()) form.private_host = String(g.private_host).trim();
  if (String(g.test_path || "").trim()) form.test_path = String(g.test_path).trim();
  return form;
}
// Whether the form says enough to send: a name, somewhere for the key, and
// where on a request it goes. The harness says what else is wrong.
function pontoFormReady(g) {
  const f = pontoForm(g);
  const where = f.placement.header ? f.placement.header.name && f.placement.header.template.indexOf("{}") >= 0
    : f.placement.basic ? !!f.placement.basic.username : !!f.placement.query.name;
  if (g.what === "mcp") return !!f.name && !!pontoMcpHost(f.mcp_url) && !!where;
  if (g.what === "local") {
    // **A bundle's manifest says how it starts** (Ponto step 10b4b).
    const starts = f.local.command.length > 0 || /^mcpb:/.test(f.local.tool);
    return !!f.name && (f.hosts.length > 0 || pontoKeyless(g)) && !!f.local.tool && !!f.local.version && starts && !!where;
  }
  return !!f.name && (f.hosts.length > 0 || pontoAddress(f.private_host)) && !!where;
}
// A key as pasted: line breaks and the spaces at its ends out.
function pontoKey(s) {
  const t = String(s).replace(/[\r\n\t]+/g, "").trim();
  return t && t.length <= 8192 && /^[\x20-\x7e]+$/.test(t) ? t : "";
}
// What's sealed beside the key (`ponto_setup::Sealed`): what it's for.
function pontoSealed(f, w) {
  if (w.kind === "key") return { replace: w.id };
  if (w.kind === "new") return { form: pontoForm(f.form) };
  // A draft by its id alone: the harness builds it from the draft it kept.
  if (w.kind === "draft") return { draft: w.id };
  const s = { catalog: w.id };
  // **Its address on their network**: Home Assistant's; a Nextcloud's only
  // where they gave one instead of its public name (N1 on #1462).
  const home = String(f.private_host || "").trim();
  if (w.asks && (home || !pontoOrServer(w))) s.private_host = home;
  // **What its person filled in**, beside the key (#1443).
  const asks = pontoAsksNow(w, f);
  if (asks && asks.username) s.username = pontoUsername(f.ask_username);
  if (asks && asks.site) s.site = pontoSite(f.ask_site, asks.site.domain);
  if (asks && asks.value) s.value = pontoValue(f.ask_value);
  if (asks && asks.host) s.host = pontoServer(f.ask_host, asks.host.path);
  // **Its default region, where they gave one** (step 18c, profiles).
  if (asks && asks.region && pontoRegion(f.ask_region)) s.region = pontoRegion(f.ask_region);
  return s;
}
// **What a catalog entry asks its person for, beside the key** (`ponto::Asks`,
// #1443): Atlassian's email, Basic's user name, and its site's name, the
// part before `.atlassian.net`. Neither is a secret. `null` for one that
// asks nothing.
function pontoAsks(e) {
  const a = e && e.asks && typeof e.asks === "object" ? e.asks : {};
  const username = a.username && typeof a.username.label === "string" ? { label: a.username.label } : null;
  const t = a.site && typeof a.site.template === "string" && a.site.template.startsWith("{site}.") ? a.site.template : "";
  const site = t && typeof a.site.label === "string" ? { label: a.site.label, domain: t.slice("{site}".length) } : null;
  // **A value its tools send beside the key** (`Asks::value`): Trello's
  // API key, which isn't a secret.
  const value = a.value && typeof a.value.label === "string" ? { label: a.value.label } : null;
  // **Their own server's host** (`Asks::host`): Nextcloud's, Mastodon's;
  // with its path, where it may be under one (`Ask::path`): Nextcloud's.
  const host = a.host && typeof a.host.label === "string" ? { label: a.host.label, path: a.host.path === true } : null;
  // **A default region** (`Asks::region`, step 18c profiles): AWS's,
  // optional; never one the catalog fixes, as R2's `auto`.
  const region = a.region && typeof a.region.label === "string" && !a.region.value ? { label: a.region.label } : null;
  return username || site || value || host || region ? { username, site, value, host, region } : null;
}
// **A region's name**, as AWS names one: `us-east-1`, in lower case. "" for
// anything else.
function pontoRegion(v) {
  const t = String(v || "").trim().toLowerCase();
  return /^[a-z]{2}(-[a-z]+){1,2}-[0-9]{1,2}$/.test(t) ? t : "";
}
// **A server's host**, from what the person typed: its address or its name.
// One public name with a dot, in lower case; no port, IP or local name.
// **Its path too, where it may be under one** (`path`; N3 on #1462): as
// typed, up to where the server's own pages begin, so an address copied
// from the browser (`/nextcloud/index.php/apps/files`) gives `/nextcloud`:
// at its first script, login, share or OCS part, else its last `apps` (j2's
// note 1 on #1465), so `/apps/nextcloud/apps/files` gives `/apps/nextcloud`.
// At most 4 parts of letters, digits, -, ., _ and ~, **none a user's own
// `~name`** (j2's B1 on #1465): on a UserDir host, `/~mallory/` is somebody
// else's, and the key goes to the whole host.
function pontoServer(v, path) {
  const t = String(v || "").trim().replace(/^https:\/\//i, "").replace(/[?#].*$/, "");
  const i = t.indexOf("/");
  const host = (i < 0 ? t : t.slice(0, i)).toLowerCase();
  if (!/^([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z][a-z0-9-]*[a-z0-9]$/.test(host) ||
    /(^|\.)(local|localhost|internal|lan|home\.arpa)$/.test(host)) return "";
  if (!path || i < 0) return host;
  const parts = t.slice(i).split("/").filter(Boolean);
  const stop = parts.findIndex((x) => /\.php$/i.test(x) || x === "login" || x === "s" || x === "ocs");
  const end = stop >= 0 ? stop : parts.lastIndexOf("apps");
  const kept = end < 0 ? parts : parts.slice(0, end);
  if (kept.length > 4 || !kept.every((x) => /^[A-Za-z0-9._~-]+$/.test(x) && x !== "." && x !== ".." && x[0] !== "~")) return "";
  const named = kept.length ? host + "/" + kept.join("/") : host;
  return named.length - host.length <= 100 ? named : "";
}
// **Where its key goes, once its person has named their server**: shown
// as they type. Its host, and where its calls go under a path.
function pontoServerHint(v, path) {
  const named = pontoServer(v, path);
  const i = named.indexOf("/");
  return named ? "Your key goes to " + (i < 0 ? named : named.slice(0, i)) + ", which you named, and nowhere else." +
      (i < 0 ? "" : " Its calls go under " + named.slice(i) + " there.")
    : path ? "Its address, as you open it: the server's own public name, and its path if it's under one."
    : "Its address, as you open it: the server's own public name, with no path.";
}
// A value as the harness takes one: one word of plain text.
function pontoValue(v) {
  const t = String(v || "").trim();
  return t.length <= 128 && /^[\x21-\x7e]+$/.test(t) ? t : "";
}
// A user name as the harness takes one: one word of plain text, no `:`.
function pontoUsername(v) {
  const t = String(v || "").trim();
  return t.length <= 256 && /^[\x21-\x39\x3b-\x7e]+$/.test(t) ? t : "";
}
// **A site's name**, from what the person typed: its whole address, its
// host, or just its name. One DNS label, in lower case.
function pontoSite(v, domain) {
  let t = String(v || "").trim().toLowerCase().replace(/^https?:\/\//, "").replace(/[/?#].*$/, "");
  if (domain && t.endsWith(domain)) t = t.slice(0, t.length - domain.length);
  return /^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/.test(t) ? t : "";
}
function pontoAsksFilled(f, asks) {
  return !asks || ((!asks.username || !!pontoUsername(f.ask_username)) && (!asks.site || !!pontoSite(f.ask_site, asks.site.domain)) &&
    (!asks.value || !!pontoValue(f.ask_value)) && (!asks.host || !!pontoServer(f.ask_host, asks.host.path)) &&
    (!asks.region || !String(f.ask_region || "").trim() || !!pontoRegion(f.ask_region)));
}
// The key, sealed to the handoff's key as KeyCard seals one, with what it's
// for: the plaintext's keys in this order. Too long to seal throws 'too long'.
function sealPonto(c, secret, ponto) {
  const plaintext = JSON.stringify({ secret_type: "ponto-token", provider: "ponto", secret, ponto });
  if (new TextEncoder().encode(plaintext).length > KeyCard.MAX_PLAIN) throw new Error("too long");
  const pair = nacl.box.keyPair();
  const nonce = nacl.randomBytes(24);
  const ct = nacl.box(new TextEncoder().encode(plaintext), nonce, KeyCard.b64decode(c.handoff_pk), pair.secretKey);
  return { payload: { v: 1, kind: "handoff.submit", handoff: c.handoff, epk: KeyCard.b64encode(pair.publicKey),
    nonce: KeyCard.b64encode(nonce), ct: KeyCard.b64encode(ct) } };
}


// ---- Browse & search services (#1829) ----
// **What's typed in the box, and the web search sent**: never a secret, and
// kept only for this page's life.
const PONTO_BROWSE = { q: "", sent: null };
// **Popular**: the card's own pick, those the catalog has, in this order.
const PONTO_POPULAR = ["gmail", "google-calendar", "google-drive", "notion", "todoist", "github"];
// **The catalog's tiles** (#1849): the facts' `ponto_categories`, in order.
function pontoCategories() {
  const all = ACS.facts && Array.isArray(ACS.facts.ponto_categories) ? ACS.facts.ponto_categories : [];
  return all.filter((c) => c && typeof c.id === "string" && /^[a-z_]{1,32}$/.test(c.id) && typeof c.name === "string");
}
// **What a tile holds**: its catalog rows, by the row's head, so a service
// with two ways in counts once; and its local servers.
function pontoInCategory(id) {
  return { rows: pontoRows().filter((r) => r[0].category === id),
    local: pontoLocalCatalog().filter((e) => e.category === id) };
}
// **A local server Setup lists, as a row** (Ponto step 10c4): to its form.
function LocalRow({ e }) {
  return html`<${Row} disc=${pontoInitials(e.name)} name=${String(e.name)}
    line=${e.linked === true ? "Connected: its page is in your list on Setup" : "Runs on this machine: " + String(e.about || "")}
    act=${html`<${Button} cls="small" hook=${{ "data-setup-open": "ponto-local-" + e.id }}>Set up<//>`}/>`;
}
// **The tools installed here whose name has `needle`** (#1828's sub-page's
// rows, read-only): what the foreman installed, and the harness's own.
function ToolsMatching({ needle }) {
  const t = ACS.facts && ACS.facts.tools;
  if (!t || typeof t !== "object") return null;
  const has = (s) => String(s || "").toLowerCase().includes(needle);
  const rows = [
    ...toolsList(t.approved).filter((a) => has(a.tool)).map((a) => html`<${Row} disc=${String(a.tool || "").slice(0, 2).toUpperCase()}
      name=${String(a.tool || "")} line=${String(a.spec || "") + (a.version ? " · " + String(a.version) : "")}/>`),
    ...toolsList(t.harness).filter((o) => has(o.name)).map((o) => html`<${Row} disc=${String(o.name || "").slice(0, 2).toUpperCase()}
      name=${String(o.name || "")} line=${"the harness's own · " + String(o.why || "")}/>`),
  ];
  return rows.length ? rows : null;
}
// **The most a search is** (#1849): the harness refuses more.
const PONTO_SEARCH_MAX = 200;
// **Browse & search services** (#1829): the box ("Search, or paste a
// link"); under it while it's empty, the catalog's tiles with their counts,
// Popular, and the ways in that aren't listed; typed, what vilago lists,
// the tools installed here, and the web, each its own group; a link, its
// Check, which is #1808's job. Setup's jobs are on top throughout.
function BrowseView({ sc }) {
  const cat = sc && sc.category ? pontoCategories().find((c) => c.id === sc.category) : null;
  if (cat) {
    const { rows, local } = pontoInCategory(cat.id);
    return html`<${Page} back="setup-ponto-browse" label="Browse & search" name=${String(cat.name)}>${
      rows.length || local.length
        ? html`${rows.map((r) => html`<${ListRow} r=${r}/>`)}${local.map((e) => html`<${LocalRow} e=${e}/>`)}`
        : html`<p class="lead">Nothing listed here yet.</p>`}<//>`;
  }
  const page = (body) => html`<${Page} back="setup" label="Setup" name="Browse & search services">${body}<//>`;
  if (!pontoOn()) return page(html`<${PontoOff}/>`);
  const q = String(PONTO_BROWSE.q || "");
  const t = q.trim();
  const said = PONTO_BROWSE.sent;
  // The box, what was refused, and Setup's jobs come first, in the same
  // places whatever is typed, so Preact keeps the box as it is.
  const top = html`<${Field} attrs=${{ class: "field", type: "search", "data-pontoq": "1", placeholder: "Search, or paste a link",
    autocomplete: "off", autocapitalize: "off", spellcheck: false, "aria-label": "Search, or paste a link" }} value=${q}/>
    ${PONTO_TYPED_LINK.refused ? html`<p class="perr">${String(PONTO_TYPED_LINK.refused)}</p>`
      : said && said.said !== null && said.ok === false ? html`<p class="perr">${String(said.said)}</p>` : null}
    <${JobRows}/>`;
  if (/^https?:\/\//i.test(t)) {
    // **A link**: its Check first, which is today's job (#1808).
    const site = pontoHostOf(t);
    return page(html`${top}${site
      ? html`<${Row} hook=${{ "data-ponto-check": "1" }} disc="✓" name=${"Check " + site}
          line="An agent reads its pages and works out how to connect it, for you to check"/>`
      : html`<p class="perr">Only a link that starts with https:// can be looked into.</p>`}`);
  }
  if (t) {
    const needle = t.toLowerCase();
    const catName = (id) => (pontoCategories().find((c) => c.id === id) || {}).name || "";
    const hit = (e) => [e.name, e.about, catName(e.category)].some((x) => String(x || "").toLowerCase().includes(needle));
    const ready = [...pontoRows().filter((r) => r.some(hit)).map((r) => html`<${ListRow} r=${r}/>`),
      ...pontoLocalCatalog().filter(hit).map((e) => html`<${LocalRow} e=${e}/>`)];
    const web = ACS.facts && ACS.facts.ponto_web_search === true && t.length <= PONTO_SEARCH_MAX;
    return page(html`${top}<div class="sect">Ready to connect</div>
      ${ready.length ? ready : html`<p class="hint">Nothing vilago lists matches.</p>`}
      <div class="sect">Already installed</div>
      ${ToolsMatching({ needle }) || html`<p class="hint">No tool installed here matches.</p>`}
      <div class="sect">Found online · an agent will check it</div>
      ${web ? html`<${Row} hook=${{ "data-ponto-websearch": "1" }} disc="⌕" name=${"Search the web for “" + t + "”"}
          line="An agent reads what it finds and works out how to connect it, for you to check"/>`
        : html`<${Row} disc="⌕" name="Paste its link instead" line=${t.length > PONTO_SEARCH_MAX ? "A search is at most 200 characters."
          : "There's no web search for everyone on this vilago, so paste the service's own https:// link in the box."}/>`}`);
  }
  // **Empty**: what an agent drafted, the tiles, Popular, the rest.
  const cats = pontoCategories();
  const popular = PONTO_POPULAR.map((id) => pontoRows().find((r) => r[0].id === id)).filter(Boolean);
  return page(html`${top}
    ${pontoDrafts().map((d) => html`<${Row} disc=${pontoInitials(d.name)} name=${String(d.name)}
      line=${"Drafted by " + String(d.by || "your agent")}
      act=${html`<${Button} cls="small" hook=${{ "data-setup-open": "ponto-draft-" + d.id }}>Look<//>`}/>`)}
    ${cats.length ? html`<div class="tiles">${cats.map((c) => {
      const { rows, local } = pontoInCategory(c.id);
      const n = rows.length + local.length;
      return html`<button class="tile" data-go=${"setup-ponto-cat-" + c.id}><span class="name">${String(c.name)}</span>
        <span class="line">${n + (n === 1 ? " service" : " services")}</span></button>`;
    })}</div>` : null}
    ${popular.length ? html`<div class="sect">Popular</div>${popular.map((r) => html`<${ListRow} r=${r}/>`)}` : null}
    <div class="sect">Not listed?</div>
    <${MoreRow} name="An MCP server" line="One by its address: your agents use its tools" hook=${{ "data-ponto-mcp": "1" }}/>
    <${MoreRow} name="An SSH server" line="Your agents sign in to it with a key vilago keeps" hook=${{ "data-ssh-new": "1" }}/>
    <${MoreRow} name="Another service" line="One that isn't listed: you say where its key goes" hook=${{ "data-setup-open": "ponto-new" }}/>
    <${Row} hook=${{ "data-setup-open": "ponto" }} name="The whole list"/>
    <p class="hint">vilago's list of services grows without an update to vilago itself.</p>`);
}
// **Its wiring**: the list's own (rows, jobs, a draft's Look, the ways not
// listed), then the box, a link's Check and the web search.
function wirePontoBrowse(list) {
  wirePontoList(list);
  const all = (sel) => Array.from(list.querySelectorAll(sel));
  const box = all("[data-pontoq]")[0];
  if (box) box.oninput = () => {
    const v = String(box.value || "");
    if (v === PONTO_BROWSE.q) return;
    PONTO_BROWSE.q = v;
    if (PONTO_TYPED_LINK.refused) PONTO_TYPED_LINK.refused = null;
    render();
  };
  const sent = () => {
    // Its job shows on top; the box is emptied, as nothing more is asked.
    PONTO_BROWSE.q = "";
    if (box) box.value = "";
    render();
  };
  for (const b of all("[data-ponto-check]")) b.onclick = () => {
    const link = String(PONTO_BROWSE.q || "").trim();
    if (!pontoLinkOk(link)) return;
    PONTO_TYPED_LINK.link = link;
    PONTO_TYPED_LINK.refused = null;
    send({ v: 1, kind: "ponto.connect", request: newRequestId(), link });
    sent();
  };
  for (const b of all("[data-ponto-websearch]")) b.onclick = () => {
    const search = String(PONTO_BROWSE.q || "").trim();
    if (!search || search.length > PONTO_SEARCH_MAX) return;
    const request = newRequestId();
    PONTO_BROWSE.sent = { request, said: null, ok: null };
    send({ v: 1, kind: "ponto.connect", request, search });
    sent();
  };
}
