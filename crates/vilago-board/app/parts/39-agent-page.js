// **A card on an agent's page**: its label and button, its value, its hint.
function Card({ label, value, hint, button }) {
  return html`<div class="acard"><div class="head"><span class="lbl">${label}</span>${button}</div>
    <div class="val">${value}</div><div class="hint">${hint}</div></div>`;
}
// **An agent's page** (#802): what it runs on, its effort, its Job, its soul,
// and who may give it work without asking. **Drawn by Preact** (#1869 PR
// 5a), keyed by the agent, so another agent's page is drawn afresh.
function AgentView({ a }) {
  const name = String(a.name || a.agent);
  const job = a.job || {};
  const waiting = a.waiting | 0;
  const go = (to, words, more) => html`<button class="small" data-go=${"agent-" + a.agent + to} ...${more || {}}>${words}</button>`;
  return html`<${preact.Fragment} key=${"agent:" + a.agent}><button class="back" data-go="agents">‹ Agents</button>
    ${ICON_SAID && ICON_SAID.agent === a.agent ? html`<div class="saved">${ICON_SAID.text}</div>` : null}
    ${a.removing ? html`<div class="saved" style="color:var(--text)">${name + " is being removed."}</div>`
      : a.paused ? html`<div class="saved" style="color:var(--text)">${name + " is paused." + (waiting ? " " + waiting + (waiting === 1 ? " message is" : " messages are") + " waiting for it." : "")}</div>` : null}
    ${PAUSE_SAID.has(a.agent) ? html`<div class="status bad">${PAUSE_SAID.get(a.agent)}</div>` : null}
    <div class="who"><button class="iconbtn" data-go=${"agent-" + a.agent + "-icon"} data-icon-open="1" aria-label=${"Change " + a.agent + "'s icon"}>
      <${Icon} a=${a} size="lg"/><span class="pen" aria-hidden="true">✎</span></button>
      <div><div class="name">${name}</div>${AGENTS.person ? html`<div class="whose">${String(AGENTS.person) + "'s " + (a.envoy ? "envoy" : "agent")}</div>` : null}</div></div>
    <${Card} label="Runs on" value=${String(a.provider) + " · " + (a.model || "its default model")} hint="the provider, the model, and its effort"
      button=${go("-model", "Change", { "data-flow-open": "1" })}/>
    <${Card} label="Effort" value=${String(a.effort || "the model's default")} hint="how hard it thinks, on the model it runs now"
      button=${go("-effort", "Change")}/>
    <${Card} label="Job" value=${job.unreadable ? "Its definition could not be read" : job.title ? String(job.title) : job.sha ? "No title yet"
      : "Not written yet"} hint=${"what " + a.agent + " is for"} button=${job.unreadable ? null : go("-job", "Edit")}/>
    ${a.envoy ? html`<${Card} label="Soul" value="The default" hint="an envoy's Job is its only standing instructions"/>`
      : html`<${Card} label="Soul" value=${"soul.md · " + soulWord(a.soul)} hint=${"what " + a.agent + " is told about who it is, in every chat"}
        button=${a.soul ? go("-soul", "Edit", { "data-soul-open": "1" }) : null}/>`}
    <${Card} label="Icon" value=${iconWords(a)} hint=${a.badge && a.badge.picture
      ? "a picture in place of the drawn icon; the drawn one is kept for a switch back"
      : "its colour comes from its model; the pattern tells it from your other agents"} button=${go("-icon", "Change", { "data-icon-open": "1" })}/>
    <div class="acard"><div class="lbl">${"Other people's work for " + a.agent}</div><div class="val">Starts without asking you</div>
    <div class="hint" style="margin-top:10px">${"Work another person or your envoy gives " + a.agent + " starts at once, and " + a.agent +
      " tells you in its chat with you who asked and what. So does being added to someone's group."}</div></div>
    ${a.removing ? null : html`<${preact.Fragment}><div class="acard"><div class="lbl">${a.paused ? "Paused" : "Pause or remove"}</div>
    <div class="hint" style="margin-top:6px">${a.paused
      ? name + " isn't answering anyone, and its scheduled jobs are skipped. Messages to it wait, and it answers them when you resume it."
      : "Paused, " + name + " answers nobody and its scheduled jobs are skipped. Messages to it wait until you resume it."}</div></div>
    <button class="quiet" style="margin-top:4px" data-pause=${a.paused ? "resume" : "pause"} data-agent=${a.agent}>${(a.paused ? "Resume " : "Pause ") + name}</button>
    <button class="quiet danger" style="margin-top:8px" data-go=${"agent-" + a.agent + "-remove"}>${"Remove " + name + "…"}</button><//>`}<//>`;
}

// **Remove's confirm page** (#2214): what removing would end, for this agent,
// as the harness counts it; the agent's name to type; and a button that
// stays off until it is typed. A person's last agent can't be removed.
function RemoveView({ a }) {
  const name = String(a.name || a.agent);
  const st = REMOVAL.get(a.agent) || {};
  if (!ASKED.has("removal|" + a.agent)) {
    ASKED.add("removal|" + a.agent);
    send({ v: 1, kind: "agentconfig.ask_removal", agent: a.agent });
  }
  const n = REMOVAL_COUNTS.get(a.agent);
  const last = n ? n.last : false;
  const typed = st.typed || "";
  const plural = (k, one, many) => k + " " + (k === 1 ? one : many);
  if (st.sent || a.removing) {
    return html`<div class="page" key=${"remove:" + a.agent + ":done"}><button class="back" data-go="agents">‹ Agents</button>
      <h2>${name + " is being removed"}</h2><p class="lead">It stops now. Its files are kept on the server for 30 days.</p></div>`;
  }
  return html`<div class="page" key=${"remove:" + a.agent}><button class="back" data-go=${"agent-" + a.agent}>‹ ${name}</button>
    <h2>${"Remove " + name + "?"}</h2><p class="lead">This can't be undone from the app.</p>
    ${last ? html`<div class="status bad">Make another agent first. It's your last one.</div>` : null}
    <div class="acard"><div class="lbl">What happens</div>
    <ul style="margin:8px 0 0 18px;padding:0;font-size:14px;line-height:1.45">
      <li>${name + " stops at once and leaves " + (n ? "its " + plural(n.groups, "group", "groups") : "its groups") + ". Each group sees a line saying it left."}</li>
      <li>${"Your chat with " + name + " stays on your phone, but nobody answers in it."}</li>
      <li>${n ? "Its " + plural(n.tasks, "open task is", "open tasks are") + " cancelled, and its " + plural(n.jobs, "scheduled job is", "scheduled jobs are") + " deleted."
        : "Its open tasks are cancelled, and its scheduled jobs are deleted."}</li>
      <li>Its files and memory are kept on the server for 30 days, then deleted.</li>
      <li>${"The name " + a.agent + " is never given to another agent."}</li>
    </ul></div>
    <label for="remove-confirm">${"Type " + a.agent + " to confirm"}</label>
    <input id="remove-confirm" data-remove-typed=${a.agent} placeholder=${a.agent} value=${typed} autocomplete="off"/>
    ${st.said ? html`<div class="status bad">${st.said}</div>` : null}
    <button class="big danger" style="margin-top:12px" data-remove-go=${a.agent} disabled=${typed === a.agent && n && !last ? null : true}>${"Remove " + name}</button>
    <button class="quiet" style="margin-top:6px" data-go=${"agent-" + a.agent}>Keep it</button></div>`;
}

// An envoy's Job is public (#971); the harness holds it to 3,000 too.
const ENVOY_JOB_CHARS = 3000;
const ENVOY_HINT = "An envoy has no shell, files, browser, mail, calendar or calls, and keeps nothing from its " +
  "chat with you. Its Job is its only standing instructions, and it's public: each group it joins is shown it, " +
  "and can read its notes there.";
// **The Job page** (#802): the title is the definition's role and the
// details its persona. The text is asked for when the page has none for the
// sha the facts show, and never kept in the facts. **Drawn by Preact**
// (#1869 PR 5b), keyed by the agent and what it shows: what's typed, a save
// waiting and what it came to are the agent's, and forgotten when the page
// is drawn afresh (`renderAgents`).
function JobView({ a }) {
  const name = String(a.name || a.agent);
  const job = a.job || {};
  const sha = job.sha || null;
  const page = (tag, body) => html`<div class="page" key=${"job:" + a.agent + ":" + tag}><button class="back" data-go=${"agent-" + a.agent}>‹ ${name}</button>
    <h2>${name + ": Job"}</h2><p class="lead">${a.envoy ? a.agent + "'s Job is its standing instructions; what you tell it in this chat stays here. Anyone it " +
      "talks to may learn this Job, and each group it's in is shown it: write rules, not private facts. Up to 3,000 characters."
      : "What " + a.agent + " is for. " + a.agent + " reads the details at the start of every reply, and your other agents see the title."}</p>${body}</div>`;
  if (job.unreadable) return page("bad", html`<div class="status bad">Its definition could not be read, so it cannot be edited here.</div>`);
  const have = sha ? JOBS.get(a.agent) : { title: "", details: "", sha: null };
  if (!have || have.sha !== sha) {
    const ask = "job|" + a.agent + "|" + sha;
    if (!ASKED.has(ask)) {
      ASKED.add(ask);
      send({ v: 1, kind: "agentconfig.ask_job", agent: a.agent });
    }
    return page("reading", html`<div class="status">${"Reading " + a.agent + "'s job…"}</div>`);
  }
  const typed = JOB_TYPED.get(a.agent) || have;
  const saving = JOB_SAVING.has(a.agent);
  const said = JOB_SAID.get(a.agent);
  return page("edit", html`<label for="job-title">Job title</label><input id="job-title" data-job="title" maxlength="140"
    placeholder="Health advisor, web developer…" value=${typed.title}/><label for="job-details">Job details</label>
    <textarea id="job-details" data-job="details" maxlength=${a.envoy ? ENVOY_JOB_CHARS : null} placeholder="Expertise includes …" value=${typed.details}></textarea>
    <div class=${said && !said.ok ? "status bad" : "status"}>${saving ? "Saving…" : said ? said.text
      : (sha ? "Saved" : "Not written yet") + " · it applies from " + a.agent + "'s next reply"}</div>
    <button class="big" data-job-save=${a.agent} disabled=${saving || null}>Save</button>`);
}

// ---- The agent page's editors (#803) ----
//
// Effort, soul.md and Change the model, moved here from the Agent Config
// card. What they know is the Agent Config card's own state
// (`self.AgentConfig`, the script above), folded from every agentconfig.*
// update this card sees, its own sends among them, in serial order.
const AC = self.AgentConfig;
let ACS = AC.empty();
// The highest serial seen: what a page notes when it opens, so an answer
// from before then is not shown as this visit's.
let LAST_SERIAL = 0;
// **The model flow while it is open**: the agent, its step ("provider",
// "model", "colour", "effort"), the setting being chosen, the serial it
// opened at, and whether this visit applied it.
let FLOW = null;
// Sent from this device until the answer comes back: dc-core hands the card
// its own update later, and until then the folded state does not know.
const APPLY_SENT = {};
const SPEEDS_SENT = {};
const SOUL_ASK_SENT = {};
// The effort page: the level picked, and the serial it applied at.
const EFFORT_PICK = new Map();
const EFFORT_APPLIED = new Map();
// The soul page: the text being edited and the text it started from, by
// agent, and the serial the page opened at.
const SOUL_DRAFT = new Map();
const SOUL_BASE = new Map();
let SOUL_OPENED_AT = 0;
// The model step's filters while it is open, as they were when it opened,
// and the search; a change is sent once, when the step is left (#625).
let PICK = null;
let PICK_WAS = "";
let KEPT_HERE = null;
let QUERY = "";
let MAKERS_OPEN = false;
let MAKERS_ALL = false;
let SHOWN_MAKERS = [];
let SHOWN_SORTS = [];
let ANN_FOR = null;
let ANN_OF = [];
// The Colour step's pick.
let COLOUR_PICK = null;
// Models listed at once; the rest are reached by searching.
const SHOWN = 60;
const CLOSE_TEXT = "Finished? Close the app with ‹ at the top.";
const STEPS = ["Provider", "Model", "Effort"];

// An Agent Config helper's update, sent as the board's are.
function acSend(update) { send(update.payload); }
function agentsOf() { return ACS.facts && Array.isArray(ACS.facts.agents) ? ACS.facts.agents : []; }
function providersOf() { return ACS.facts && Array.isArray(ACS.facts.providers) ? ACS.facts.providers : []; }
function providerNamed(name) { return providersOf().find((p) => p && p.name === name) || null; }
// Whose a provider is, in the person's words (#996): theirs, the
// founder's by name, or the install's.
function whoseWords(p) {
  return p.whose === "yours" ? "yours" : p.whose === "founder" ? (p.owner || "the founder") + "'s" : "the install's";
}
function settingOf(a) { return { provider: a.provider, model: a.model ?? null, effort: a.effort ?? null }; }
// The model a setting runs: the one it names, or its provider's default,
// which the facts name. `null` only for a CLI's built-in default.
function modelOf(s) {
  if (s.model != null) return s.model;
  const p = providerNamed(s.provider);
  return p && p.model ? p.model : null;
}
// Whether `to` changes nothing, compared by the model each runs.
function unchangedSetting(was, to) { return AC.same({ ...was, model: modelOf(was) }, { ...to, model: modelOf(to) }); }
function levelsOf(s) {
  const m = modelOf(s);
  return m == null ? null : AC.effortsOf(ACS, s.provider, m);
}
function describe(s) {
  const p = providerNamed(s.provider);
  const model = s.model == null ? "its default model" + (p && p.model ? " (" + p.model + ")" : "") : s.model;
  return s.provider + " · " + model + ", effort " + (s.effort == null ? "the model's default" : s.effort);
}
// **How long a model list is waited for** (#1196 follow-up): an ask the
// harness never answers -- a card it will not answer, a post that failed, a
// fetch that hung -- used to leave the model step and the effort page saying
// "Asking ..." for ever, with nothing a person could do but reopen the card.
// After this long the page stops calling it "on its way", says so, and offers
// to ask again. The ask is not repeated on its own: `asking` still holds.
// **Longer than any ask takes**: asking a spawned provider is a CLI run of
// up to 90 seconds (`catalogue_for`), so a shorter wait would call a
// working ask a failed one.
const MODELS_WAIT_MS = 100000;
const MODELS_ASKED_AT = new Map();
// The moments already waited on, so a page that draws twice does not arm two
// redraws for the same deadline.
const MODELS_WAKE_ARMED = new Set();
// Whether an ask for `provider`'s models is still worth waiting on: asked,
// unanswered, and not yet given up on. Arms one redraw for the moment it is.
// **A reopened card** (j2's review on #1602): `asking` is folded from the
// update history, so it outlives the page. An ask this page has not sent
// itself -- one in the replay -- starts its wait when the page first sees it,
// or the card that Yuki reopened would say "Asking ..." for ever again.
function waitingOnModels(provider) {
  if (!AC.asking(ACS, provider)) return false;
  let at = MODELS_ASKED_AT.get(provider);
  if (at == null) {
    at = Date.now();
    MODELS_ASKED_AT.set(provider, at);
  }
  const deadline = at + MODELS_WAIT_MS;
  const left = deadline - Date.now();
  if (left <= 0) return false;
  // The page only redraws on an update, and the update this is waiting for
  // is the one that never comes: without this the "gave up" state would not
  // be drawn until something else arrived.
  if (!MODELS_WAKE_ARMED.has(deadline)) {
    MODELS_WAKE_ARMED.add(deadline);
    setTimeout(scheduleRender, left + 50);
  }
  return true;
}
// Asked, and given up on: the list that never came.
function modelsGaveUp(provider) {
  return AC.asking(ACS, provider) && !waitingOnModels(provider);
}
function askModelsNow(provider) {
  MODELS_ASKED_AT.set(provider, Date.now());
  // A new ask is a new wait, even for the same moment as the last one.
  MODELS_WAKE_ARMED.clear();
  // As a string, or its echo isn't folded as an ask and the next draw asks
  // again, for ever (#1869 PR 5b, a provider fact that isn't a string).
  acSend(AC.askModels(String(provider)));
}
function ensureModels(provider) {
  const m = ACS.models[provider];
  if ((!m || m.error) && !AC.asking(ACS, provider)) askModelsNow(provider);
}
// The tier colour the harness gave model `id` on `provider`'s list, or null.
function tierOf(provider, id) {
  const m = ACS.models[provider];
  const hit = m && Array.isArray(m.models) ? m.models.find((x) => x && x.id === id) : null;
  return hit && typeof hit.tier === "string" && AC.hexRgb(hit.tier) ? hit.tier.toLowerCase() : null;
}
function colourable(s) {
  const id = modelOf(s);
  return id != null && !tierOf(s.provider, id);
}
// The disc colour a model's agents are drawn in: its tier's, the person's
// pick, or grey.
function dotOf(provider, id) {
  const t = id == null ? null : tierOf(provider, id);
  if (t) return t;
  const c = id == null ? null : ACS.colors[String(id).toLowerCase()];
  // chosenPair is null for anything that is not #rrggbb: Stone then.
  const pair = c ? AC.chosenPair(c) : null;
  return pair ? pair.solid : AC.STONE.solid;
}
function age(at) {
  const s = Math.max(0, Math.floor(Date.now() / 1000) - at);
  const ago = (n, unit) => n + " " + unit + (n === 1 ? "" : "s") + " ago";
  if (s < 90) return "just now";
  if (s < 3600) return ago(Math.floor(s / 60), "minute");
  if (s < 86400) return ago(Math.floor(s / 3600), "hour");
  return ago(Math.floor(s / 86400), "day");
}
function when(day) {
  const d = new Date(String(day) + "T00:00:00Z");
  if (isNaN(d.getTime())) return "";
  const m = d.toLocaleString("en", { month: "short", timeZone: "UTC" });
  return d.getUTCFullYear() === new Date().getUTCFullYear() ? m + " " + d.getUTCDate() : m + " " + d.getUTCFullYear();
}
// **Micro-dollars per million tokens** (#1663): the harness sends whole
// numbers only, because a fraction has no canonical form and went out
// unsigned. `1500000` is $1.50.
const PRICE_UNIT = 1e6;
function priceText(p) {
  if (!p || typeof p.input !== "number" || typeof p.output !== "number") return "";
  if (p.input === 0 && p.output === 0) return "free";
  const f = (x) => "$" + (x >= 10 * PRICE_UNIT ? (x / PRICE_UNIT).toFixed(0) : (x / PRICE_UNIT).toFixed(2));
  return f(p.input) + " in · " + f(p.output) + " out";
}
function speedText(v) {
  if (!v) return "";
  const first = typeof v.ttft_ms === "number" && v.ttft_ms > 0 ? ", first token " + (v.ttft_ms / 1000).toFixed(1) + " s" : "";
  return "up to " + Math.round(v.tps) + " tok/s" + first;
}
function windowText(n) {
  if (typeof n !== "number" || n <= 0) return "";
  return (n >= 1e6 ? String(Math.round(n / 104857.6) / 10).replace(/\.0$/, "") + "M" : Math.round(n / 1000) + "K") + " context";
}

