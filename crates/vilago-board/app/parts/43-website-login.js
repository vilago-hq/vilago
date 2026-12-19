// ---- Website logins (#1110 2c; the mockup's M1, M7 and M10) ----
// Each from the facts, `{id, site, account, url, state, why, at, held,
// refused, added, used}` as the harness lists them: never a password.
function siteLogins() {
  const all = ACS.facts && Array.isArray(ACS.facts.connections) ? ACS.facts.connections : [];
  return all.filter((c) => c && c.kind === "site" && typeof c.id === "string" && /^[0-9a-f]{1,64}$/.test(c.id));
}
function siteLogin(id) { return siteLogins().find((l) => l.id === id) || null; }
function siteAgent(id) {
  const a = agentsOf().find((x) => x && x.agent === id);
  return a && a.name ? a.name : String(id || "");
}
// The site a flow is for: the login's, or the address typed.
function siteHostOf(f) {
  const l = f.login ? siteLogin(f.login) : null;
  return l ? String(l.site || "") : KeyCard.validateSiteAddress(f.url || "").host;
}
function siteFailing(l) { return l.state === "cant-log-in"; }
// Its state's tag: logged in, or what keeps it from it -- its class and
// words, for its block (`SiteTag`).
function siteTagOf(l) {
  if (l.state === "logged-in") return { cls: "tag", words: "Logged in" };
  // A refused password waits for a Change (#1239's review); anything else
  // is the last try's note.
  if (l.state === "cant-log-in") return { cls: "tag warn", words: l.refused ? "Needs a new password" : "Can’t log in" };
  return null;
}
// Its line on the card: the account, then its last use, or since when it
// can't log in.
function siteLine(l) {
  const at = typeof l.at === "number" && l.at > 0 ? l.at : 0;
  const used = l.used && typeof l.used.at === "number" ? l.used : null;
  const tail = siteFailing(l) ? (at ? "since " + age(at) : "")
    : used ? "used " + age(used.at) + " by " + siteAgent(used.agent) : "not used yet";
  return String(l.account || "") + (tail ? " · " + tail : "");
}
// A Remove sent and not refused: its row and page wait for the facts.
function siteLeaving(id) {
  const d = DISCONNECT.get("site|" + id);
  return d && !disconnectRefused(d) ? d : null;
}
// **The Website logins card** (M1; Preact since #1869 PR 1): each login with
// its state and last use, which opens its page, and Add a website login.
function SitesCard() {
  return html`<div class="conngroup"><div class="connhead"><${Disc} cls="sm-violet">W<//>
    <span class="main"><span class="name">Website logins</span>
    <span class="line">Sites your agents use as you. They never see the passwords.</span></span></div>
    ${siteLogins().map((l) => {
      const gone = siteLeaving(l.id);
      return html`<button class="acctrow" data-site-page=${l.id}><span class="main"><span>${String(l.site || "")}${gone ? null : html`<${SiteTag} l=${l}/>`}</span>
        <span class="line">${gone ? String(gone.said || "Removing…") : siteLine(l)}</span></span><span class="chev" aria-hidden="true">›</span></button>`;
    })}
    <button class="small addacct" data-setup-open="site">Add a website login</button></div>`;
}
// Its state's tag, as a block.
function SiteTag({ l }) {
  const t = siteTagOf(l);
  return t ? html`<span class=${t.cls}>${t.words}</span>` : null;
}
// **A login's page** (M7; M10 when it can't log in): its use log, asked for
// once each time the page opens, and its acts -- Log in again now, Change
// the password and Remove -- each one at a time.
const SITE_PAGE = { login: null, request: null, uses: null, failed: false };
function leaveSitePage() { Object.assign(SITE_PAGE, { login: null, request: null, uses: null, failed: false }); }
function askSiteUses(id) {
  if (SITE_PAGE.login === id) return;
  const request = newRequestId();
  Object.assign(SITE_PAGE, { login: id, request, uses: null, failed: false });
  send({ v: 1, kind: "site.uses", request, login: id });
}
// What came of an ask of ours: the use log, or how Log in again went.
function onSite(p) {
  if (p.kind !== "site.result" || typeof p.request !== "string") return;
  if (p.request === SITE_PAGE.request) {
    SITE_PAGE.request = null;
    if (p.ok === true && Array.isArray(p.uses)) SITE_PAGE.uses = p.uses.filter((u) => u && typeof u === "object").slice(-50);
    else SITE_PAGE.failed = true;
  }
}
// One line of the use log: who and what for, then when, who asked, and how
// a refusal or a failure ended.
function SiteUse({ u }) {
  const outcome = String(u.outcome || "");
  const bad = /^(Refused|Couldn't|There's no)/.test(outcome);
  const r = typeof u.row === "string" && u.row ? rowById(u.row) : null;
  const what = siteAgent(u.agent) + (r && r.title ? " · " + r.title : "");
  const w = [typeof u.at === "number" ? age(u.at) : "", u.from ? "asked by " + u.from : "", bad ? outcome : ""];
  return html`<li class=${bad ? "no" : null}>${what}<span class="w">${w.filter(Boolean).join(" · ")}</span></li>`;
}
// **A login's page, drawn by Preact** (#1869 PR 4b-1): keyed by the login,
// so another's is drawn afresh.
function SitePageView({ sc }) {
  const l = siteLogin(sc.login);
  const key = "site:" + sc.login;
  if (!l) {
    const gone = DISCONNECT.get("site|" + sc.login);
    return html`<${ConnPage} key=${key}><p class="lead">${gone && gone.said !== null && gone.ok !== false
      ? "Removed. Its password and its kept session are gone from the harness." : "This login isn't kept any more."}</p><//>`;
  }
  askSiteUses(l.id);
  const failing = siteFailing(l);
  const ago = l.at ? age(l.at) : "";
  const d = DISCONNECT.get("site|" + l.id);
  const leaving = !!siteLeaving(l.id);
  const body = html`<h2>${String(l.site || "")}<${SiteTag} l=${l}/></h2>
    <div class="acctstrip">As <b>${String(l.account || "")}</b>${", on " + (/^https:\/\/[^/?#]+/.exec(String(l.url || "")) || [""])[0]}</div>
    ${failing ? html`<p class="note bad"><b>${(ago ? ago.charAt(0).toUpperCase() + ago.slice(1) : "Last time") + ":"}</b>${" " +
      (typeof l.found_by === "string" && l.found_by ? siteAgent(l.found_by) + " found: " : "") + String(l.why || "it couldn't log in") + "."}</p>
      <dl class="facts">${l.refused
        ? html`<dt>Password</dt><dd>Your agents don't type it again until you change it, so the site doesn't lock you out.</dd>`
        : html`<dt>Agents</dt><dd>Try again when you next ask them for something on this site.</dd>`}</dl>`
    : html`<dl class="facts">${l.state === "logged-in" && l.at
      ? html`<dt>Session</dt><dd>${"Logged in " + age(l.at) + ". The site decides how long it lasts."}</dd>` : null}
      <dt>Who</dt><dd>Your own agents, on things you ask for.</dd>
      ${typeof l.added === "number" && l.added > 0 ? html`<dt>Added</dt><dd>${when(new Date(l.added * 1000).toISOString().slice(0, 10))}</dd>` : null}</dl>`}
    <div class="sect">Used</div>
    ${SITE_PAGE.uses ? SITE_PAGE.uses.length ? html`<ul class="tl">${SITE_PAGE.uses.slice().reverse().map((u) => html`<${SiteUse} u=${u}/>`)}</ul>`
      : html`<p class="hint">Not used yet.</p>`
      : html`<p class="hint">${SITE_PAGE.failed ? "Couldn't get its use log." : "Getting its use log…"}</p>`}
    ${disconnectRefused(d) ? html`<p class="perr">${String(d.said)}</p>` : null}`;
  const acts = html`<button class=${l.refused ? "big" : "quiet"} data-go=${"setup-site-" + l.id + "-password"}>Change the username or password</button>
    <button class=${l.refused ? "quiet danger" : "big"} data-site-remove=${l.id}>Remove this login</button>
    <p class="hint">Removes the password and the kept session from the harness. To end the session on the site too, log out there or change your password there.</p>`;
  // One shape, removing or not (as a connection's page, #1889's review).
  return html`<${ConnPage} key=${key} acts=${leaving ? null : acts}>${body}${leaving ? html`<p class="hint">Removing…</p>` : null}<//>`;
}
