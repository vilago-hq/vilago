// ---- Setup (#805) ----
//
// The key providers and your own Ollama, moved from the key card (#338): its
// `KeyCard` logic above, unchanged, and its screens as flows here. A flow
// asks the harness for a handoff bundle when it reaches the secret
// (`handoff.request`), checks the bundle against IDENTITY_PK -- the key built
// into this card, never one from an update -- its expiry and that its nonce
// is this flow's, and seals the secret to it. Nothing typed is kept: not in
// localStorage, not in a variable once it is sent.
const SETUP_ROWS = [
  ["openrouter", "OR", "agents and pictures, on your key"],
  ["openai", "OA", "live calls and pictures"],
  ["ollama-cloud", "OC", "Ollama's hosted models"],
  ["ollama", "OL", "one you run yourself"],
];
const KEY_STEPS = ["About", "Make a key", "Paste", "Add"];
const OLLAMA_STEPS = ["About", "Where", "Pick", "Add"];
const GMAIL_STEPS = ["About", "Mail size", "App password", "Paste", "Save"];
const ICLOUD_STEPS = ["About", "App password", "Paste", "Link"];
const BLUESKY_STEPS = ["About", "Handle", "Password", "Paste", "Connect"];
const SITE_STEPS = ["About", "Site", "Password", "Check"];
const SITE_NEW_STEPS = ["Password", "Check"];
const SETUP_KEY = "vilago.tasks.setup";
// How long a send has to come back through the listener: Delta Chat hands
// every update to every peer's listener, the sender's own included, so one
// dc-core took comes back at once (the key card's LANDS_WITHIN_MS).
const LANDS_WITHIN_MS = 10000;
// The flow being walked: {flow, step, nonce, row, handoff}. Kept in
// localStorage, so a person back from a keys page finds the step they left.
// Never the key, nor the address typed.
let SETUPF = null;
// The bundles the harness posted, by the nonce each answers.
const BUNDLES = new Map();
// Every handoff.* and keycard.* payload, in replay order: what
// KeyCard.derive and KeyCard.deriveModels read.
const HANDOFF_UPDATES = [];
const VOICE_ONLY = "Calls are voice only (older model).";
// This page's own sends still in flight, and what failed: only for its
// lifetime, as the key card's `optimistic` and `listFrom` are.
const SETUP_LIVE = { asked: new Set(), sending: false, sendFailed: false, listFrom: null, listFailed: false, pick: 0 };

function keepSetup() {
  try { localStorage.setItem(SETUP_KEY, JSON.stringify(SETUPF)); } catch (e) { /* none kept */ }
}
function openSetup(flow, row, login) {
  if (!SETUPF) {
    try { SETUPF = JSON.parse(localStorage.getItem(SETUP_KEY) || "null"); } catch (e) { SETUPF = null; }
  }
  // A new password for a website login (#1110 2c) is a draft of its own, by
  // the login's id.
  if (!SETUPF || SETUPF.done || SETUPF.flow !== flow || (SETUPF.login || null) !== (login || null)) {
    SETUPF = { flow, step: login ? "password" : "about", nonce: newRequestId(), row: row || null, handoff: null, done: false,
      login: login || null };
    keepSetup();
  }
  if (row && SETUPF.row !== row) { SETUPF.row = row; keepSetup(); }
  // **An agent's ask to add a login** (#1201): the address from its row,
  // filled in, to check and change.
  if (flow === "site" && row && !login && !SETUPF.url) {
    const r = rowById(row);
    if (r && r.opens === "setup-site" && typeof r.pointer === "string") { SETUPF.url = r.pointer; keepSetup(); }
  }
}
// A web address's host -- between "://" and the next "/", "\\", "?" or "#",
// as a browser reads it, without a "user@" -- or the address as given when it
// isn't one.
function hostOfUrl(u) {
  const m = /^[a-z][a-z0-9+.-]*:\/\/([^/\\?#]*)/i.exec(String(u || "").trim());
  return m ? m[1].replace(/^.*@/, "").toLowerCase() : String(u || "");
}
function setupStep(step) {
  SETUPF.step = step;
  keepSetup();
  render();
}
// Where Done and Back go: the task's row when the flow began from one, and a
// website login's page from its new password.
function setupOrigin() {
  return SETUPF && SETUPF.row ? "row-" + SETUPF.row : SETUPF && SETUPF.login ? "setup-site-" + SETUPF.login : "setup";
}
function setupBack(f) { return f.row ? "Tasks" : f.login ? "Login" : "Setup"; }

// **The bundle for this flow, checked** (#805): `{c}` to seal to, `{fatal}`
// when it is not to be used, or null while the harness has not answered.
// The identity is IDENTITY_PK whatever the update carried.
function setupBundle(f) {
  const b = BUNDLES.get(f.nonce);
  if (!b) return null;
  if (b.flow !== f.flow) return { fatal: "invalid" };
  const c = { v: b.v, handoff: b.handoff, handoff_pk: b.handoff_pk, expires_at: b.expires_at,
    handoff_sig: b.handoff_sig, identity_pk: IDENTITY_PK };
  const check = KeyCard.verifyBundle(c, Math.floor(Date.now() / 1000));
  return check.ok ? { c } : { fatal: check.fatal };
}
// Ask for the bundle once per page, when the flow reaches its secret.
function askBundle(f) {
  if (!ownChat() || BUNDLES.has(f.nonce) || SETUP_LIVE.asked.has(f.nonce)) return;
  SETUP_LIVE.asked.add(f.nonce);
  const p = { v: 1, kind: "handoff.request", flow: f.flow, nonce: f.nonce };
  if (f.row) p.row = f.row;
  send(p);
}
function onHandoff(p) {
  // A seat card's alone, by its bytes: known before any facts, so a replay
  // keeps what a seat card was sent.
  if (!SEAT) return;
  if (p.kind === "handoff.bundle" && typeof p.nonce === "string" && !BUNDLES.has(p.nonce)) BUNDLES.set(p.nonce, p);
  HANDOFF_UPDATES.push(p);
}

// The harness offers a choice only with both keys. It sends the effective
// choice back in signed facts, including after a key is removed (#2219).
function PicturesFrom() {
  const from = ACS.facts && ACS.facts.pictures_from;
  if (from !== "openrouter" && from !== "openai") return null;
  return html`<${Section} title="Pictures from">
    <${Choice} attr="data-pictures-from" value="openrouter" on=${from === "openrouter"}
      label="OpenRouter (Nano Banana Pro)" sub="Billed to your OpenRouter account."/>
    <${Choice} attr="data-pictures-from" value="openai" on=${from === "openai"}
      label="OpenAI (GPT Image 2.6)" sub="Billed to your OpenAI account."/>
    ${ACS.pictureSaving ? html`<p class="hint" role="status">Saving your choice…</p>` : null}
  <//>`;
}

// **Setup's front page** (#805; #1869 PR 1, drawn by Preact): the AI
// providers, then Connections, Everyone on this vilago and Tools, in that
// order, each a row as before. Every word and `data-…` hook is the string
// page's, so `wireSetup` wires it as it did.
function SetupView() {
  // No settings yet tells us nothing about what the person has set up.
  if (!ACS.facts) {
    return html`<div class="empty" role="status">${FACTS_LATE
      ? html`${missingUpdates(true)} <button class="lnk" data-facts-again="1">Try again</button>`
      : "Getting your settings…"}</div>`;
  }
  const founders = (p) => p && p.whose === "founder" && (p.kind === "claude-code" || p.kind === "codex");
  // Claude first (#807): Add, or the person's own with Sign in again.
  // Whether it works (#819): its credential was last accepted, or refused.
  // Anything but a boolean -- nothing known yet -- says nothing.
  const cp = theirClaudeProvider();
  const claude = cp ? cp.name : null;
  // Codex (#986): the person's own ChatGPT plan, as Claude's row.
  const xp = theirCodexProvider();
  const add = (flow, words, primary) =>
    html`<${Button} cls=${primary ? "small primary" : "small"} hook=${{ "data-setup-open": flow }}>${words}<//>`;
  const tools = toolsCount();
  const keys = savedKeys();
  // **No AI yet** (#2123): a first run with none, whose person chooses one
  // here. Only once the facts say so: none known yet is not none.
  const noAI = Array.isArray(ACS.facts.providers) && !ACS.facts.providers.length;
  return html`<${Section} title=${noAI ? "Choose your AI" : "AI providers"}>
    ${noAI ? html`<p class="hint">Your agents need an AI to think with. Sign in with your Claude or ChatGPT subscription, or add a key.</p>` : null}
    ${providersOf().filter(founders).map((p) => {
      // **The founder's subscriptions** (#996): everyone may run on them,
      // and only the founder renews them, so no button.
      const claude = p.kind === "claude-code";
      return html`<${Row} disc=${claude ? "C" : "CX"} discCls=${claude ? "sm-orange" : "sm-green"} name=${claude ? "Claude" : "Codex"}
        line=${(p.owner || "The founder") + "'s subscription" + providerState(p)}/>`;
    })}
    <${Row} disc="C" discCls="sm-orange" name="Claude" line=${claude ? claude + " · your subscription" + providerState(cp) : "your subscription"}
      act=${add("claude", claude ? "Sign in again" : "Add", cp && cp.works === false)}/>
    <${Row} disc="CX" discCls="sm-green" name="Codex"
      line=${xp ? xp.name + " · your ChatGPT subscription" + providerState(xp) : "your ChatGPT subscription"}
      act=${add("codex", xp ? "Sign in again" : "Add", xp && xp.works === false)}/>
    ${providersOf().filter((p) => p && p !== cp && p !== xp && !founders(p) && holdWords(p)).map((p) => {
      // **Any other provider held or refused** (#957 PR 2): its own row, by
      // its name, so two keys of one service show apart (Yuki, 2026-10-10).
      const service = (p.held && p.held.service) || (p.refused && p.refused.service) || p.kind;
      return html`<${Row} disc=${String(service).slice(0, 2).toUpperCase()} name=${p.name + " · " + service} line=${holdWords(p)}/>`;
    })}
    ${SETUP_ROWS.map(([flow, initials, line]) => {
      // **A saved key says so, and Replace is its flow again** (#2250): its
      // card's own words, or that it doesn't work. Facts that don't say
      // claim neither, and its button only opens the flow.
      const p = KeyCard.provider(flow);
      const k = keys && keys.get(flow);
      return html`<${Row} disc=${initials} discCls=${flow === "openrouter" ? "sm-violet" : null}
        name=${p.name} line=${k ? (k.works === false ? "Not working: replace the key" :
          k.calls === "live" ? "Working. Calls on GPT-Live, with your camera." :
          k.calls === "voice" ? "Working. " + VOICE_ONLY : p.added.row) : line}
        act=${add(flow, !keys ? "Open" : k ? "Replace" : "Add", !!k && k.works === false)}/>`;
    })}
  <//>
  <${PicturesFrom}/>
  <${Section} title="Connections">
    <${MailCard}/><${SitesCard}/><${ServicesRows}/><${PebbleRow}/><${ConnectionGroup} kind="bluesky"/>
  <//>
  <${SharedSection}/>
  <${SigningSection}/>
  ${tools ? html`<${Section} title="Tools"><${ToolsRow} n=${tools}/><//>` : null}
  <${Section} title="Help"><${ReportRow} from="setup"/><//>`;
}
// **The keys the person saved, by kind** (#2250): the facts' `keys`, or null
// when they don't say -- a harness from before them. (No facts at all is
// Setup's own wait, #2249.) A card renewed or replaced since a key was added
// has none of the handoff history a flow reads, so the front page reads only
// this.
function savedKeys() {
  const k = ACS.facts && ACS.facts.keys;
  if (!Array.isArray(k)) return null;
  const by = new Map();
  for (const e of k) if (e && typeof e === "object" && typeof e.kind === "string") by.set(e.kind, e);
  return by;
}
// A provider's state after its name: held or refused, in its words; else
// working, or not signed in; nothing when nothing is known.
function providerState(p) {
  const held = holdWords(p);
  return held ? " · " + held.charAt(0).toLowerCase() + held.slice(1)
    : p.works === true ? " · working" : p.works === false ? " · not signed in" : "";
}

// **Everyone on this vilago** (#1830, j8's): what the operator shares, said
// as theirs ("Only you see this"), or as theirs to everyone else; each a
// row to its page; and each end, once. Nothing shared or ended, nothing.
function SharedSection() {
  const rows = pontoShared();
  const ended = pontoSharedEndedNow();
  if (!rows.length && !ended.length) return null;
  const mine = rows.some(pontoSharesIt);
  return html`<${Section} title="Everyone on this vilago">
    ${ended.map((e) => html`<p class="note">${e.by + " stopped sharing " + e.name + "."}</p>`)}
    ${rows.length ? html`<p class="hint">${mine ? "Shared with everyone here. Only you see this, as the one running it."
      : rows[0].by + ", who runs this vilago, shares these. Your agents can use them."}</p>` : null}
    ${rows.map((s) => html`<${Row} disc=${pontoInitials(pontoName(s))} name=${pontoName(s)}
      line=${mine ? "Everyone's agents use it, on your key and plan"
        : s.own_wins === true ? "Shared by " + s.by + " · your own is used instead" : "Shared by " + s.by}
      act=${html`<${Button} cls="small" hook=${{ "data-setup-open": "ponto-shared-" + s.id }}>Open<//>`}/>`)}
  <//>`;
}

// **The front page's Tools row** (#1828): "N tools installed ›", no spec
// strings and no backends here -- those are the sub-page's.
function toolsCount() {
  const t = ACS.facts && ACS.facts.tools;
  if (!t || typeof t !== "object") return 0;
  return toolsList(t.approved).length + toolsList(t.harness).length;
}
function toolsList(x) { return Array.isArray(x) ? x.filter((y) => y && typeof y === "object") : []; }
function ToolsRow({ n }) {
  return html`<${Row} hook=${{ "data-setup-open": "tools" }} disc="T" name=${n + " tools installed"}
    line="For your agents, kept current each night"/>`;
}
// **The tools sub-page** (#1828; Preact since #1869 PR 1): each tool by
// name, a plain line on what it does where the harness knows one, and how
// installs work below it; where a tool's name is looked up, as text to copy
// (a card links out nowhere).
function ToolsView() {
  const t = ACS.facts && ACS.facts.tools;
  const page = (body) => html`<${Page} back="setup" label="Setup" name="Tools">${body}<//>`;
  const none = html`<p class="lead">Nothing installed yet.</p>`;
  if (!t || typeof t !== "object") return page(none);
  const initials = (s) => String(s || "").slice(0, 2).toUpperCase();
  const rows = [
    ...toolsList(t.approved).map((a) => html`<${Row} disc=${initials(a.tool)} name=${String(a.tool || "")}
      line=${String(a.spec || "") + (a.version ? " · " + String(a.version) : "")}/>`),
    ...toolsList(t.harness).map((o) => html`<${Row} disc=${initials(o.name)} name=${String(o.name || "")}
      line=${"the harness's own · " + String(o.why || "")}/>`),
  ];
  const from = (Array.isArray(t.backends) ? t.backends : []).map(String);
  const sources = from.length > 1 ? from.slice(0, -1).join(", ") + " or " + from[from.length - 1] : from.join("");
  return page(html`${rows.length ? rows : none}
    <p class="hint">${"Your agents ask the foreman for a tool with install_tool, and you decide each one in Tasks. " +
      (sources ? "It installs from " + sources + ", never npm, pipx, cargo and the like, whose packages run their own " +
        "code as they install. " : "") +
      "A tool published as a GitHub release can be asked for as github:owner/repo." +
      (t.free ? " " + t.free + " free." : "") +
      (t.window ? " Tools are kept current each night, " + t.window + "." : "")}</p>
    ${t.registry ? html`<p class="hint">${"Look up a tool's name at " + String(t.registry)}</p>` : null}`);
}

// ---- The Pebble ring (#1023, the LLD §3 and the Setup canvas) ----
// The facts' `pebble`, or null: the row and its page show only where this
// install's door is open and the person has an agent.
function pebbleFacts() {
  const f = ACS.facts && ACS.facts.pebble;
  return f && typeof f === "object" && f.available === true && agentsOf().length ? f : null;
}
// **The act in flight** (one at a time): its request and kind, what the
// harness said when it refused one, the agent picked before a link is made,
// and that a link was made and its facts may not have come yet.
const PEBBLE = { request: null, kind: null, said: "", picked: null, sent: false };
function pebbleAgentName(id) {
  const a = agentsOf().find((x) => x && x.agent === id);
  return a && a.name ? a.name : String(id || "");
}
function PebbleRow() {
  const f = pebbleFacts();
  if (!f) return null;
  const row = (line, act) => html`<div class="provrow"><${Disc} cls="sm-violet">P<//>
    <button class="main" data-setup-open="pebble"><span class="name">Pebble Index</span><span class="line">${line}</span></button>${act}</div>`;
  const open = (words) => html`<${Button} cls="small" hook=${{ "data-setup-open": "pebble" }}>${words}<//>`;
  if (!f.on) return row("your ring's voice notes, to an agent", open("Set up"));
  if (!f.tested) return row("link sent in this chat · waiting for your ring's test", open("Open"));
  const busy = PEBBLE.request !== null;
  return row("notes go to " + pebbleAgentName(f.agent) + " · " + (f.heard ? "last note " + age(f.heard) : "no notes yet"),
    html`<${Button} cls="small" hook=${{ "data-pebble-act": "disconnect" }} disabled=${busy}>${
      busy && PEBBLE.kind === "pebble.disconnect" ? "Sending…" : "Disconnect"}<//>`);
}
const PEBBLE_STEPS = [
  "Copy the link from this chat.",
  "In the Pebble app, open Index, then the webhook for Hold & talk.",
  "Paste the link as the URL.",
  "Choose Transcription only.",
  "Tap Send test event.",
];
// **The ring's page, drawn by Preact** (#1869 step 8): where its notes go,
// as radio rows (`Choice`), the steps on the phone, and its acts.
function PebbleSteps({ first }) {
  return html`<ol class="howto">${[first || PEBBLE_STEPS[0], ...PEBBLE_STEPS.slice(1)].map((t) => html`<li>${t}</li>`)}</ol>`;
}
function PebbleAgents({ on }) {
  return agentsOf().filter((a) => a && typeof a.agent === "string").map((a, i) => html`<${Choice} attr="data-pebble-agent"
    value=${a.agent} on=${a.agent === on} label=${String(a.name || a.agent)} sub=${i === 0 ? "your first agent" : ""}/>`);
}
function PebbleButton({ act, label, cls }) {
  const busy = PEBBLE.request !== null;
  return html`<${Button} cls=${cls} hook=${{ "data-pebble-act": act }} disabled=${busy}>${busy && PEBBLE.kind === "pebble." + act
    ? "Sending…" : label}<//>`;
}
function PebbleView() {
  const f = pebbleFacts();
  const page = (body, acts) => html`<div class="page flow"><button class="back" data-go="setup">‹ Setup</button><div
    class="flowname">Pebble Index</div>${body}${PEBBLE.said ? html`<p class="perr">${String(PEBBLE.said)}</p>` : null}<div
    class="fa">${acts}</div></div>`;
  if (!f) return page(html`<p class="lead">The ring isn't set up on this install.</p>`, null);
  const two = html`<${PebbleButton} act="renew" label="New link" cls="quiet"/><${PebbleButton} act="disconnect" label="Disconnect"
    cls="quiet"/>`;
  if (f.on && f.tested) {
    return page(html`<div class="sect">Notes go to</div><${PebbleAgents} on=${f.agent}/><p class="hint">${f.heard
      ? "Last note " + age(f.heard) : "No notes yet"}</p>`, two);
  }
  if (f.on || PEBBLE.sent) {
    return page(html`<div class="provrow"><span class="main"><span class="name">Link sent in this chat</span><span
      class="line">Waiting for your ring's test…</span><span class="line">${"Notes will go to " + pebbleAgentName(pebbleTo(f)) +
      "."}</span></span></div><div class="sect">On your phone</div><${PebbleSteps}/>`, two);
  }
  const picked = PEBBLE.picked || f.agent || agentsOf()[0].agent;
  return page(html`<p class="lead">${"Hold your ring and talk. What you say comes to one of your agents, in your chat with it. " +
    "It can answer, call you back, remind you and keep your tasks; for your mail, calendar or anything private, it asks you " +
    "to type."}</p><div class="sect">Notes go to</div><${PebbleAgents} on=${picked}/><${PebbleButton} act="connect" label="Make my link"
    cls="big"/><div class="sect">Then, on your phone</div><${PebbleSteps} first="Copy the link I send in this chat."/><p
    class="hint">${"Anyone with the link can talk to your agent as you. You can make a new one here at any time, and the old " +
    "one stops working."}</p>`, null);
}
// **Where notes go while a link waits**: the agent picked for a link made
// here, until the facts say it is on; then theirs. What the page says and
// what New link sends (the final review's M4).
function pebbleTo(f) {
  return PEBBLE.sent && !(f && f.on) ? PEBBLE.picked || (f && f.agent) : (f && f.agent) || PEBBLE.picked;
}
// **An act not answered within a minute** gives its buttons back (the final
// review's M2): the harness answers at once or not at all.
const PEBBLE_WAIT_MS = 60 * 1000;
// One act, unless one is already waiting for its answer.
function pebbleSend(kind, agent) {
  if (PEBBLE.request !== null) return;
  const request = newRequestId();
  Object.assign(PEBBLE, { request, kind, said: "" });
  send(Object.assign({ v: 1, kind, request }, agent ? { agent } : {}));
  setTimeout(() => {
    if (PEBBLE.request !== request) return;
    Object.assign(PEBBLE, { request: null, kind: null, said: "No answer came. Try again." });
    render();
  }, PEBBLE_WAIT_MS);
  render();
}
// What came of it: refused, its words; done, the facts that follow show it
// -- and a link made shows its waiting page at once.
function onPebble(p) {
  if (p.kind !== "pebble.result" || typeof p.request !== "string" || p.request !== PEBBLE.request) return;
  const kind = PEBBLE.kind;
  Object.assign(PEBBLE, { request: null, kind: null });
  if (p.ok === false) {
    PEBBLE.said = String(p.said || "That didn't work.");
    return;
  }
  PEBBLE.said = "";
  if (kind === "pebble.connect" || kind === "pebble.renew") PEBBLE.sent = true;
  if (kind === "pebble.disconnect") Object.assign(PEBBLE, { sent: false, picked: null });
}

// ---- Your signing key (#2074 PR 2, for every person: #2112 decision 5) ----
//
// **Every person's own key** (docs/designs/2026-12-01-general-signing.md,
// decision 5): the harness puts `signing` in each person's seat facts, their
// own key only. No such fact draws nothing (a harness that has no signing);
// `null` is no key yet; else the key's facts: `public` (64 hex digits),
// `ssh` (the one-line public key) and `allowed_signers` (the line others
// check with), `made_at`, `signed` (how many things it has signed) and, on the
// operator's alone, the service list's part, flat: `pinned`, `last` ({serial, at}) and `always`.
// **The private half never reaches a card**, so nothing here reads or draws
// any field but those.
//
// **The two lines are what a person pastes into their own files**
// (`allowed_signers`, `authorized_keys`), so each is drawn and copied only if
// it is exactly one plain line of the shape the plan gives: a newline in one
// would be a second entry in somebody's file.
// **No wildcard either**: in `allowed_signers` a `*`, `?` or `!` in the
// principal, or a `*` or `?` in the namespaces, would trust more than the one
// person (a comma in the principal makes a list, a leading `#` a comment), so any
// of them refuses the line. Namespaces are names, joined by single commas.
const SIGN_HEX = /^[0-9a-f]{64}$/;
const SIGN_BAD = "\\u0000-\\u001f\\u007f-\\u009f\\u2028\\u2029\\u202a-\\u202e\\u2066-\\u2069\\ufeff";
const SIGN_B64 = "[A-Za-z0-9+/]+={0,2}";
// One namespace: names only, so no `*` or `?`; the list of them is joined by single commas.
const SIGN_NS = "[A-Za-z0-9@._-]+";
const SIGN_SSH = new RegExp("^ssh-ed25519 " + SIGN_B64 + "(?: [^" + SIGN_BAD + "]*)?$");
const SIGN_SIGNERS = new RegExp("^[^\\s\"#*?!," + SIGN_BAD + "][^\\s\"*?!," + SIGN_BAD + "]* namespaces=\"" + SIGN_NS + "(?:," + SIGN_NS + ")*\" ssh-ed25519 " + SIGN_B64 + "$");
const SIGN = { request: null, kind: null, said: "", done: "", forgetting: false, copied: "" };
const SIGN_WAIT_MS = 60 * 1000;
function signingState() {
  const f = ACS.facts;
  if (!f || typeof f !== "object" || !("signing" in f)) return undefined;
  const s = f.signing;
  return s === null ? null : s && typeof s === "object" ? s : undefined;
}
// **`public` is `null` where the person has a key whose public half can't be
// read**: there is no key to show or copy, and Forget names it as `null`.
// Anything else that isn't 64 hex digits is something this page can't name.
// The public half, only if it is what the plan says it is.
function signingPublic(s) { return s && typeof s.public === "string" && SIGN_HEX.test(s.public) ? s.public : null; }
// The two lines to copy, each only if it is one plain line of its shape.
function signingSsh(s) { return s && typeof s.ssh === "string" && SIGN_SSH.test(s.ssh) ? s.ssh : null; }
function signingSigners(s) { return s && typeof s.allowed_signers === "string" && SIGN_SIGNERS.test(s.allowed_signers) ? s.allowed_signers : null; }
// **The operator's part**, the service list: the fact's own `pinned`, `last` and
// `always`, flat, and on the operator's card alone, so a `pinned` that is a
// boolean says it is theirs. Nothing for anybody else, whatever else the fact
// carries (`last` and `always` without it are not drawn).
function signingList(s) { return s && typeof s.pinned === "boolean" ? s : null; }
function signingAlways(s) { const l = signingList(s); return Array.isArray(l && l.always) ? l.always.filter((a) => typeof a === "string") : []; }
function signingLast(s) {
  const l = signingList(s);
  const x = l && l.last;
  return x && typeof x === "object" && Number.isFinite(x.serial) ? x : null;
}
function signingCount(s) { return Number.isInteger(s && s.signed) && s.signed > 0 ? s.signed : 0; }
function signingLine(s) {
  if (s === null) return "Not made yet · lets your agents sign files for you";
  const n = signingCount(s);
  const parts = [Number.isFinite(s.made_at) ? "made " + age(s.made_at) : "made", n ? n + " signed" : "nothing signed yet"];
  const l = signingList(s);
  if (l) {
    parts.push(l.pinned === true ? "pinned" : "not pinned yet");
    const x = signingLast(s);
    if (x) parts.push("last serial " + x.serial);
  }
  return parts.join(" · ");
}
// **Setup's front page**: one row, to the page, for everyone. Nothing where the
// harness sends no signing fact.
function SigningSection() {
  const s = signingState();
  if (s === undefined) return null;
  return html`<${Section} title="Signing key"><${Row} hook=${{ "data-setup-open": "signing" }} disc="SK" name="Your signing key"
    line=${signingLine(s)}/><//>`;
}
const SIGN_FOR = "Lets your agents sign files for you, so others can check they're from you. The key stays on this install: " +
  "agents never see it, and each signing asks you first.";
// One line to copy: the text in a box and its Copy, or why there is none.
function signingCopy(label, which, line, hint) {
  return html`<div class="sect">${label}</div>
    ${line ? html`<div class="asked" data-signing-text=${which}>${line}</div><${Button} cls="small" hook=${{ "data-signing-act": "copy-" + which }}>${
      SIGN.copied === which ? "Copied" : "Copy"}<//>` : html`<p class="perr">The harness sent a line this page can't read.</p>`}
    <p class="hint">${hint}</p>`;
}
// **The page**: no key, or the key and what it has done.
function SigningView() {
  const s = signingState();
  const busy = SIGN.request !== null;
  const page = (body, acts) => html`<div class="page flow"><button class="back" data-go="setup">‹ Setup</button><div
    class="flowname">Signing key</div>${body}${SIGN.said ? html`<p class="perr">${String(SIGN.said)}</p>`
      : SIGN.done ? html`<p class="note">${String(SIGN.done)}</p>` : null}<div class="fa">${acts}</div></div>`;
  if (s === undefined) return page(html`<p class="lead">This install has no signing key to show.</p>`, null);
  if (s === null) {
    return page(html`<p class="lead">${SIGN_FOR}</p>`,
      html`<${Button} cls="big" hook=${{ "data-signing-act": "make" }} disabled=${busy}>${
        busy && SIGN.kind === "signing.make" ? "Making…" : "Make a signing key"}<//>`);
  }
  const list = signingList(s);
  if (SIGN.forgetting) {
    return page(html`<p class="lead">Forget this signing key?</p><p class="hint">${"Your agents can't sign for you until you make " +
      "another key. Files it already signed stay valid for anyone who trusts its public half." + (list
        ? " Each Always allow for the service list is cleared. Its public half stays pinned in releases until one removes it, " +
          "and your own offline key still signs the list." : "")}</p>`, html`<${Button} cls="big" hook=${{
      "data-signing-act": "forget-yes" }} disabled=${busy}>${busy && SIGN.kind === "signing.forget" ? "Forgetting…" : "Forget it"}<//><${
      Button} cls="quiet" hook=${{ "data-signing-act": "keep" }} disabled=${busy}>Keep it<//>`);
  }
  const pub = signingPublic(s);
  const l = signingLast(s);
  const always = signingAlways(s);
  const n = signingCount(s);
  return page(html`<p class="lead">${SIGN_FOR}</p>
    ${s.public === null ? html`<p class="perr">${"You have a signing key whose public half can't be read here. You can forget it and make a new one."}</p>`
      : pub ? null : html`<p class="perr">The harness sent a key this page can't read.</p>`}
    ${pub ? html`${signingCopy("Your public key", "ssh", signingSsh(s), "Give this out so others know it's you.")}
    ${signingCopy("To check your signatures", "signers", signingSigners(s), "Others put this line in their allowed_signers file.")}` : null}
    <p class="hint">${Number.isFinite(s.made_at) ? "Made " + age(s.made_at) + "." : "Made on this install."}</p>
    <p class="hint">${n ? "Signed " + n + (n === 1 ? " thing." : " things.") : "Nothing signed yet."}</p>
    ${list ? html`<div class="sect">Vilago's service list</div>
    ${list.pinned === true ? html`<p class="hint">Pinned: this release takes lists it signs.</p>`
      : html`<p class="note">Not pinned yet: a release has to pin it before anything it signs is taken.</p>`}
    <p class="hint">${l ? "Last signed: serial " + l.serial + (Number.isFinite(l.at) ? ", " + age(l.at) : "") + "." : "No list signed yet."}</p>
    <div class="sect">Always allow</div>
    ${always.length ? always.map((a) => html`<div class="provrow"><span class="main"><span class="name">${pebbleAgentName(a)}</span><span
      class="line">Signs the list without asking you</span></span><${Button} cls="small" hook=${{ "data-signing-ask": a }} disabled=${busy}>${
      busy && SIGN.kind === "signing.ask_again" ? "Sending…" : "Ask me each time"}<//></div>`)
      : html`<p class="hint">No agent signs the list without asking you.</p>`}` : null}`,
  pub || s.public === null ? html`<${Button} cls="quiet" hook=${{ "data-signing-act": "forget" }} disabled=${busy}>Forget this key<//>` : null);
}
// **One act at a time**: `p` is the payload, which takes the request.
function signingSend(p) {
  if (SIGN.request !== null) return;
  const request = newRequestId();
  Object.assign(SIGN, { request, kind: p.kind, said: "", done: "" });
  send(Object.assign({ request }, p));
  setTimeout(() => {
    if (SIGN.request !== request) return;
    Object.assign(SIGN, { request: null, kind: null, said: "No answer came. Try again." });
    render();
  }, SIGN_WAIT_MS);
  render();
}
// What came of it: refused, its words; done, the facts that follow show it.
function onSigning(p) {
  if (p.kind !== "signing.result" || typeof p.request !== "string" || p.request !== SIGN.request) return;
  const kind = SIGN.kind;
  Object.assign(SIGN, { request: null, kind: null });
  if (p.ok === false) {
    SIGN.said = String(p.said || "That didn't work.");
    return;
  }
  SIGN.said = "";
  SIGN.done = typeof p.said === "string" ? p.said : "";
  if (kind === "signing.forget") SIGN.forgetting = false;
}
// **Copy one of the two lines**: `navigator.clipboard.writeText` first, then the
// older `execCommand('copy')` only if the first is missing or refused (the
// Mac's Delta Chat refuses the first, and the iPad's second says it worked and
// copies nothing, so it is never first); and if neither can, the line is
// selected where it is, to copy by hand. What is copied is that line, as
// drawn, and nothing else.
function copySigningLine(which) {
  const s = signingState();
  const text = which === "ssh" ? signingSsh(s) : which === "signers" ? signingSigners(s) : null;
  if (!text) return;
  const done = () => {
    SIGN.copied = which;
    scheduleRender();
    setTimeout(() => { if (SIGN.copied === which) SIGN.copied = ""; scheduleRender(); }, 2000);
  };
  const select = () => {
    const box = Array.from(document.getElementById("list").querySelectorAll("[data-signing-text]")).find((b) => b.getAttribute("data-signing-text") === which);
    if (box && typeof document.createRange === "function" && typeof window.getSelection === "function") {
      const r = document.createRange();
      r.selectNodeContents(box);
      const sel = window.getSelection();
      sel.removeAllRanges();
      sel.addRange(r);
    }
  };
  const old = () => {
    let ok = false;
    try {
      if (document.body && typeof document.execCommand === "function") {
        const ta = document.createElement("textarea");
        ta.value = text;
        ta.setAttribute("readonly", "");
        ta.style.cssText = "position:fixed;left:0;top:0;width:2em;height:2em;opacity:0;";
        document.body.appendChild(ta);
        ta.focus();
        if (ta.select) ta.select();
        ok = !!document.execCommand("copy");
        if (ta.remove) ta.remove();
      }
    } catch (e) { ok = false; }
    if (ok) done(); else select();
  };
  const clip = typeof navigator !== "undefined" && navigator.clipboard;
  if (clip && typeof clip.writeText === "function") {
    let p;
    try { p = clip.writeText(text); } catch (e) { old(); return; }
    if (p && typeof p.then === "function") p.then(done, old); else done();
    return;
  }
  old();
}
function wireSigning(list) {
  const all = (sel) => Array.from(list.querySelectorAll(sel));
  for (const b of all("[data-signing-act]")) b.onclick = () => {
    const act = b.dataset.signingAct;
    if (act === "make") signingSend({ v: 1, kind: "signing.make" });
    else if (act === "copy-ssh") copySigningLine("ssh");
    else if (act === "copy-signers") copySigningLine("signers");
    else if (act === "forget") { SIGN.forgetting = true; SIGN.said = ""; SIGN.done = ""; render(); }
    else if (act === "keep") { SIGN.forgetting = false; render(); }
    else if (act === "forget-yes") {
      // The key the page showed, so a stale page can't forget a newer one; or
      // `null` where the facts showed a key with no readable public half.
      const s = signingState();
      const pub = signingPublic(s);
      if (pub) signingSend({ v: 1, kind: "signing.forget", public: pub });
      else if (s && s.public === null) signingSend({ v: 1, kind: "signing.forget", public: null });
    }
  };
  for (const b of all("[data-signing-ask]")) b.onclick = () => signingSend({ v: 1, kind: "signing.ask_again", agent: b.dataset.signingAsk });
}
