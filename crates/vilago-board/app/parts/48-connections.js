// **What each service's Connections card says** (#892, #984, #985).
const CONNECTIONS = {
  bluesky: {
    initial: "B", disc: "sm-blue", name: "Bluesky", idle: "your Bluesky, for your agents",
    line: (c) => c.account + " · direct messages " + (c.dms ? "allowed" : "not allowed"),
    add: "Connect another Bluesky account", several: "Agents post from the ticked one unless they say which.",
  },
};
// **A service's Connections card** (#892, #984, #985): each linked account,
// from the facts, with its Disconnect -- and, with two or more, a radio that
// makes it main and the line that says what main means -- then a button to
// link another; or, with none, a row with Set up. Once a Disconnect is
// answered with words (it could not, `ok: false`), they are its line and
// Disconnect is offered again; answered with none, its row waits for the
// facts that drop it; while it is not answered, nothing to tap.
function ConnectionGroup({ kind }) {
  const w = CONNECTIONS[kind];
  const all = connectionsOf(kind);
  // **Linked again** (#989 minors): a Disconnect that was done, and facts
  // newer than its answer -- that list it again, set up from another chat,
  // or that dropped it -- end it.
  for (const [key, d] of DISCONNECT) {
    if (!key.startsWith(kind + "|") || d.said === null || d.ok === false || FACTS_SEEN <= d.factsAt) continue;
    DISCONNECT.delete(key);
  }
  if (!all.length) {
    return html`<${Row} disc=${w.initial} discCls=${w.disc} name=${w.name} line=${w.idle}
      act=${html`<${Button} cls="small" hook=${{ "data-setup-open": kind }}>Set up<//>`}/>`;
  }
  const several = all.length > 1;
  const refused = MAINS.get(kind);
  return html`<div class="conngroup"><div class="connhead"><${Disc} cls=${w.disc}>${w.initial}<//>
    <span class="main"><span class="name">${w.name}</span>${several ? html`<span class="line">${w.several}</span>` : null}</span></div>
    ${refused && refused.said ? html`<p class="perr">${String(refused.said)}</p>` : null}
    ${all.map((c) => {
      const gone = DISCONNECT.get(kind + "|" + c.id);
      const again = disconnectRefused(gone);
      // **Not main while it is going, or gone** (#985 review A-M7); a
      // refused Disconnect leaves it linked, and it can be main again.
      const leaving = gone && !again;
      return html`<${AccountRow} kind=${kind} group=${"main-" + kind} c=${c} several=${several} leaving=${leaving}
        line=${gone ? String(gone.said || "Disconnecting…") : w.line(c)}/>`;
    })}
    <${Button} cls="small addacct" hook=${{ "data-setup-open": kind }}>${w.add}<//></div>`;
}
// **One linked account's row** (#985, #1017): its Disconnect, unless it is
// going; with two or more accounts, its radio, which makes it main, and the
// Main tag on the main one.
function AccountRow({ kind, group, c, several, leaving, line }) {
  const radio = several
    ? html`<input type="radio" name=${group} data-main=${kind} data-account=${c.id} checked=${c.main || null}
        aria-label=${"Make " + c.account + " your main account"} disabled=${leaving || null}/>`
    : null;
  return html`<div class="acctrow">${radio}<span class="main">${line}${
    c.main && several && !leaving ? html`<span class="tag">Main</span>` : null}</span>${
    leaving ? null : html`<${Button} cls="small" hook=${{ "data-disconnect": kind, "data-account": c.id }}>Disconnect<//>`}</div>`;
}
// **Mail & Calendar** (#1017, option B): Gmail's and iCloud's accounts on
// one card, a heading each, with one main across both.
const MAIL_KINDS = [
  { kind: "gmail", head: "Gmail", disc: "G", cls: "sm sm-amber", setUp: "Gmail & Google Calendar",
    add: "Link another Google account" },
  { kind: "icloud", head: "iCloud", disc: "iC", cls: "sm", setUp: "iCloud Mail & Calendar",
    add: "Link another iCloud account" },
];
// **Every mail account, from the facts** (#1017): Gmail's and iCloud's, as
// `{kind, id, account, main}`, `main` across both. Facts from before #985
// mark none: the first is main then.
function mailAccounts() {
  const all = ACS.facts && Array.isArray(ACS.facts.connections) ? ACS.facts.connections : [];
  const mine = all.filter((c) => c && (c.kind === "gmail" || c.kind === "icloud"));
  const anyMain = mine.some((c) => c.main === true);
  return mine.map((c, i) => ({
    kind: c.kind, id: String(c.id || c.account || ""), account: String(c.account || ""),
    main: anyMain ? c.main === true : i === 0,
  }));
}
// **The Mail & Calendar card** (#1017, option B): its head; under each kind
// its accounts and a button to link another, or a row to set it up; with two
// or more accounts in all, a radio each that makes it main, and the line that
// says what main means.
function MailCard() {
  // **Linked again** (#989 minors): as a service's card does, for both kinds.
  for (const [key, d] of DISCONNECT) {
    if (!(key.startsWith("gmail|") || key.startsWith("icloud|")) || d.said === null || d.ok === false ||
      FACTS_SEEN <= d.factsAt) continue;
    DISCONNECT.delete(key);
  }
  const all = mailAccounts();
  const several = all.length > 1;
  const refused = MAINS.get("mail");
  return html`<div class="conngroup"><div class="connhead"><${Disc} cls="sm-orange">M<//>
    <span class="main"><span class="name">Mail & Calendar</span><span class="line">${several
      ? "Agents read all of them. They send and add events with the ticked one unless they say which."
      : "your mail and calendar, for your agents"}</span></span></div>
    ${refused && refused.said ? html`<p class="perr">${String(refused.said)}</p>` : null}
    ${MAIL_KINDS.map((k) => {
      const mine = all.filter((c) => c.kind === k.kind);
      if (!mine.length) {
        return html`<div class="acctrow"><${Disc} cls=${k.cls}>${k.disc}<//><span class="main">${k.setUp}</span>
          <${Button} cls="small" hook=${{ "data-setup-open": k.kind }}>Set up<//></div>`;
      }
      // One mail account's row: not main while it is going, or gone (#985
      // review A-M7); a refused Disconnect leaves it linked.
      return html`<div class="subhead">${k.head}</div>
        ${mine.map((c) => {
          const gone = DISCONNECT.get(c.kind + "|" + c.id);
          return html`<${AccountRow} kind=${c.kind} group="main-mail" c=${c} several=${several}
            leaving=${gone && !disconnectRefused(gone)} line=${gone ? String(gone.said || "Disconnecting…") : String(c.account)}/>`;
        })}
        <${Button} cls="small addacct" hook=${{ "data-setup-open": k.kind }}>${k.add}<//>`;
    })}</div>`;
}
// **A service's linked accounts, from the facts** (#892, #985): each
// `{kind, id, account, main, dms}`, as the harness lists them -- main first.
// Facts from before #985 carry no `id` or `main`: the account is its own
// id, and the one there is main.
function connectionsOf(kind) {
  const all = ACS.facts && Array.isArray(ACS.facts.connections) ? ACS.facts.connections : [];
  const mine = all.filter((c) => c && c.kind === kind);
  const anyMain = mine.some((c) => c.main === true);
  return mine.map((c, i) => ({
    kind, id: String(c.id || c.account || ""), account: String(c.account || ""),
    main: anyMain ? c.main === true : i === 0, dms: c.dms === true,
  }));
}
// **Disconnects sent, by connection and account** (#892, #985): its
// request, and what the harness said of it once it answered (`null` until
// then), and whether it did it. One at a time per account; fresh facts end
// it.
const DISCONNECT = new Map();
// **A choice of main sent** (#985): by connection, and `mail` for Gmail's and
// iCloud's one main (#1017). Its request, and what the harness said when it
// would not. The facts show what is main.
const MAINS = new Map();
function onConnection(p) {
  if (p.kind !== "connection.result" || typeof p.request !== "string") return;
  for (const d of DISCONNECT.values()) {
    if (d.request === p.request) { d.said = String(p.said || ""); d.ok = p.ok !== false; d.factsAt = FACTS_SEEN; }
  }
  for (const m of MAINS.values()) {
    if (m.request === p.request) m.said = p.ok === false ? String(p.said || "") : "";
  }
}
// **A Disconnect answered as not done** (#984 review): it can be sent again.
function disconnectRefused(d) {
  return Boolean(d && d.said !== null && d.ok === false);
}
// Linked again from a flow: what was said of a disconnect of that kind is
// done with.
function dropDisconnects(kind) {
  for (const key of [...DISCONNECT.keys()]) if (key.startsWith(kind + "|")) DISCONNECT.delete(key);
}
// **What is linked already**, for a flow's paste step (#985): the accounts,
// and that the same one again gets the new password.
function LinkedAlready({ kind }) {
  const all = connectionsOf(kind);
  if (!all.length) return null;
  const mail = kind === "gmail" || kind === "icloud";
  return html`<p class="hint">${(mail ? "Linked already: " : "Connected already: ") + all.map((c) => c.account).join(", ") +
    (mail ? ". Another address is added beside it. The same address again gets this new password."
      : ". Another handle is connected beside it. The same account again gets this new password.")}</p>`;
}

// The words a flow's screens say, by flow.
function setupWords(flow) {
  const P = KeyCard.provider(flow);
  const gmail = P.takes === "app-password";
  const icloud = P.takes === "icloud-app-password";
  const bluesky = P.takes === "bluesky-app-password";
  const site = P.takes === "site-login";
  return {
    P, address: P.takes === "address", gmail, icloud, bluesky, site,
    name: gmail ? "Gmail & Calendar" : icloud ? "iCloud Mail & Calendar" : bluesky ? "Bluesky" : site ? "Website login"
      : "Add " + (P.takes === "address" ? "your own Ollama" : P.name),
    starts: P.prefix ? "It starts with " + P.prefix : "Paste the whole key",
  };
}

// **What a key or password typed so far is, never what it says** (#1869 PR
// 4b-2): "ok" once it looks complete, else which hint to show, "" for the
// first. Main's checks, as its wiring had them; the wiring reads the fields
// (`wireKeyFlow`), and the view draws Add and the hint from this.
function keyCheck(w, f, key, acct) {
  const k = String(key || "");
  if (w.site) return k.length ? "ok" : "";
  if (w.gmail || w.icloud) {
    const va = w.icloud ? KeyCard.validateIcloudAddress(acct) : KeyCard.validateAccount(acct);
    const vp = w.icloud ? KeyCard.validateApplePassword(k) : KeyCard.validateAppPassword(k);
    return va.complete && vp.complete ? "ok" : !va.complete ? (w.icloud && KeyCard.validateAccount(acct).complete ? "domain" : "")
      : vp.stripped.length === 0 ? "none" : vp.stripped.length < 16 ? "short" : "not16";
  }
  if (w.bluesky) {
    const v = KeyCard.validateBlueskyPassword(k);
    return v.complete ? "ok" : v.stripped.length === 0 ? "" : "short";
  }
  const v = KeyCard.validateKey(f.flow, k);
  return v.complete ? "ok" : v.foreign ? "foreign" : v.stripped.length === 0 ? ""
    : w.P.prefix && v.stripped.indexOf(w.P.prefix) !== 0 ? "prefix" : "short";
}
// The hint under the field, for what `keyCheck` said.
function keyWords(w, code) {
  if (w.site) return "Sealed on this phone before it leaves. After you send it, it isn't shown again.";
  return code === "ok" ? "Looks complete" : code === "short" ? "Looks incomplete: keep copying"
    : code === "foreign" ? "That's a key for another company, not " + w.P.name
    : code === "prefix" ? "That doesn't start with " + w.P.prefix
    : code === "domain" ? "Only @icloud.com, @me.com and @mac.com addresses"
    : code === "none" ? "Now the 16 letters. " + (w.icloud ? "Dashes and spaces" : "Spaces") + " are fine"
    : code === "not16" ? "That isn't 16 letters"
    : w.gmail || w.icloud ? "Your " + (w.gmail ? "Gmail" : "iCloud") + " address, then the 16 letters"
    : w.bluesky ? "Four groups of four, with hyphens" : w.starts;
}
// **A secret's field** (keys, app passwords, a login's password): never
// given a value, keyed by the flow it's for, and shown or hidden as the
// page says (`SETUP_LIVE.shown`, forgotten with the flow or its step).
function KeyField({ ident, label, ph }) {
  const shown = !!SETUP_LIVE.shown;
  return html`<div class="fwrap"><input key=${"setup-key:" + ident} type=${shown ? "text" : "password"} id="setup-key"
    data-setupkey="1" autocomplete="off" autocapitalize="off" spellcheck=${false} aria-label=${label} placeholder=${ph}/>
    <button class="small" data-setup-show="1">${shown ? "hide" : "show"}</button></div>`;
}
// The paste's hint and the button that sends it: from the box and the check.
function keyHint(w, ready) {
  return html`<p class="hint" id="setup-count">${ready ? keyWords(w, SETUP_LIVE.keyState) : "Getting ready…"}</p>`;
}
function keyOff(ready) { return ready && SETUP_LIVE.keyState === "ok" ? null : true; }

// **A provider's key flow, Gmail's, iCloud's, Bluesky's, your Ollama's and
// a website login's, drawn by Preact** (#1869 PR 4b-2): main's screens, word
// for word. Each is keyed by the draft it's for (its flow, its login and its
// nonce: a new draft is a new nonce) and its step, so one provider's or one
// login's field is never another's, and what the page knew of the last
// one's fields goes with it (`pontoFlowIdent`).
function KeyFlowView({ sc }) {
  openSetup(sc.flow, sc.row, sc.login);
  const f = SETUPF;
  const w = setupWords(f.flow);
  const P = w.P;
  const ident = "key:" + f.flow + ":" + (f.login || "") + ":" + f.nonce;
  pontoFlowIdent(ident, f.step);
  const steps = w.address ? OLLAMA_STEPS : w.gmail ? GMAIL_STEPS : w.icloud ? ICLOUD_STEPS : w.bluesky ? BLUESKY_STEPS
    : w.site ? (f.login ? SITE_NEW_STEPS : SITE_STEPS) : KEY_STEPS;
  const flow = (tag, back, label, cur, body, acts) => html`<${Flow} key=${ident + ":" + f.step + ":" + tag} back=${back}
    label=${label} cur=${cur} name=${w.name} steps=${steps} acts=${acts}>${body}<//>`;
  const origin = setupOrigin();
  const toSetup = { go: origin };
  const backLabel = setupBack(f);
  const backTo = html`<button class="quiet" data-setup-done=${origin}>${"Back to " + backLabel}</button>`;
  const again = html`<button class="big" data-setup-again="1">Start again</button>`;
  const bad = (title, text, note) => html`<${Bad} title=${title} text=${text} note=${note}/>`;
  const wait = (title, text, cap) => html`<${Wait} title=${title} text=${text} cap=${cap}/>`;
  const s = { f, w, P, ident, flow, toSetup, backLabel, backTo, again, bad, wait, origin, steps };
  // **Gmail's Mail size step** (#1274) comes before its app password, so the
  // screens shared with the other flows are a step further along in its bar.
  const g = w.gmail ? 1 : 0;
  // **Built with no identity** (deploy, on #816): the harness could not read
  // its key when it sent this app. Our side, not the person's, and nothing
  // here can work until a new app comes.
  if (!IDENTITY_PK) {
    return flow("noid", toSetup, backLabel, 0, bad("Setup isn't available yet",
      "The harness couldn't read its own key when it sent this app. It sends a new one when it can.", "Nothing was sent."), backTo);
  }
  const bundle = ["about", "handle", "make", "away", "site", "limit", "limit-open"].indexOf(f.step) >= 0 ? null : setupBundle(f);
  // **A bundle that fails its check is not used**, whatever the step: the
  // person is told, and nothing is sent.
  if (bundle && bundle.fatal === "invalid") {
    return flow("invalid", toSetup, backLabel, 3 + g, bad("This didn't come from your agent",
      "Don't type anything here. It wasn't sealed by the harness that runs your agents.", "Nothing was sent."), html`${again}${backTo}`);
  }
  const view = f.handoff ? KeyCard.derive({ handoff: f.handoff }, HANDOFF_UPDATES) : null;
  if (view && view.result) return keyEnding(s, KeyCard.endingFor(view.result).key, view.result.provider || {});
  if (f.step === "adding" || (view && (view.submitted || view.stage))) {
    if (view && view.submitted) SETUP_LIVE.sending = false;
    if (!(view && view.submitted) && !SETUP_LIVE.sending) {
      // A send that never landed, or one before this page: back to the
      // secret's step, as the key card heals a stale Checking.
      f.step = w.address ? "pick" : w.site ? "password" : "paste";
      f.handoff = null;
      keepSetup();
      pontoFlowIdent(ident, f.step);
    } else {
      const few = "This usually takes a few seconds.";
      return w.site
        ? flow("adding", { setupstep: "password" }, "Password", f.login ? 1 : 3, wait("Keeping it", "Sealed on this phone.", ""), null)
        : w.bluesky ? flow("adding", { setupstep: "paste" }, "Paste", 4, wait("Logging in to Bluesky", "So you know it works.", few), null)
        : w.icloud ? flow("adding", { setupstep: "paste" }, "Paste", 3, wait("Checking with Apple", "So you know it works.", few), null)
        : flow("adding", { setupstep: w.address ? "pick" : "paste" }, w.address ? "Pick" : "Paste", 3 + g,
          w.gmail ? wait("Saving it", "Keeping it for your mail and calendar.", few)
            : wait("Adding", w.address ? "Asking your Ollama for that model, so you know it's there."
              : "Trying the key with " + P.name + ", so you know it works.", few), null);
    }
  }
  if (bundle && bundle.fatal === "expired") {
    return flow("expired", toSetup, backLabel, 2 + g, bad("This took too long",
      "The harness keeps a seal for a day, and this one closed before anything was sent.", "Nothing was sent."), again);
  }
  s.bundle = bundle;
  s.ready = !!(bundle && bundle.c);
  s.failed = SETUP_LIVE.sendFailed ? html`<p class="perr">Couldn't send just now. Check your connection and try again.</p>` : null;
  if (w.address) return ollamaSteps(s);
  if (w.gmail) return gmailSteps(s);
  if (w.icloud) return icloudSteps(s);
  if (w.bluesky) return blueskySteps(s);
  if (w.site) return siteSteps(s);
  if (f.step === "make") {
    return flow("make", { setupstep: "about" }, "About", 1, html`<h2>${"Make a key on " + P.name}</h2>
      <ol class="howto"><li>${"Open " + P.name + "'s keys page."}</li>
      <li>Create a key. Name it anything: it's only so you recognise it.</li>
      ${P.prefix ? html`<li>Copy it. It starts with <b>${P.prefix}</b>.</li>` : html`<li>Copy all of it.</li>`}</ol>${makeHint()}`,
      html`<button class="big" data-setup-keys="1">${"Open " + P.name + "'s keys page"}</button>
      <button class="quiet" data-setupstep="paste">I already have a key</button>`);
  }
  if (f.step === "away") return awayStep(s, "Make a key", 1, P.name);
  if (f.step === "paste") {
    askBundle(f);
    return flow("paste", { setupstep: "make" }, "Make a key", 2, html`<h2>${"Paste your " + P.name + " key"}</h2>
      <${KeyField} ident=${ident} label=${P.name + " key"} ph=${(P.prefix || "") + "…"}/>${keyHint(w, s.ready)}${s.failed}
      <p class="hint">Spaces and line breaks are fine: we take them out. After you send it, it isn't shown again.</p>`,
      html`<button class="big" data-setup-submit="1" disabled=${keyOff(s.ready)}>Add this key</button>
      <button class="quiet" data-setupstep="away">${"Take me back to " + P.name}</button>`);
  }
  return flow("about", toSetup, backLabel, 0, html`<h2>${P.title}</h2><dl class="facts"><dt>Does</dt><dd>${P.does}</dd>
    <dt>Your key</dt><dd>${"Sealed on this phone before it leaves. Only the harness can open it, and only once: " +
      "not your agents, and not anyone else in this chat."}</dd>
    <dt>Billing</dt><dd>${P.billing}</dd></dl>
    <p class="hint">${"You'll go to " + P.name + " to make a key, then come back and paste it. About two minutes. " +
      "This app has no internet connection of its own."}</p>`,
    html`<button class="big" data-setupstep="make">Start</button>`);
}
// "Then come straight back", under each Make step.
function makeHint() { return html`<p class="hint">Then come straight back here. We'll be waiting on the paste screen.</p>`; }
// **Waiting for you**, while the person is at the provider's page.
function awayStep(s, label, cur, where) {
  return s.flow("away", { setupstep: "make" }, label, cur, html`<div class="wait"><div class="big2">Waiting for you</div>
    <p class="lead">${"You're over at " + where + ". When you come back, we'll be on the next step."}</p>
    <p class="hint">Nothing has been sent yet. You can close this and come back tomorrow.</p></div>`,
    html`<button class="big" data-setupstep="paste">I'm back</button>
    <button class="quiet" data-setupstep="make">Show me the steps again</button>`);
}
