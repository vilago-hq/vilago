// ---- New agent (#804) ----
//
// Job · Runs on · Create, then what the harness says as it makes it. The
// request id is made once per flow and kept with its step, so a reopened
// flow sends the same request, which the harness answers once.
const NEW_STEPS = ["Job", "Runs on", "Create"];
const NEW_KEY = "vilago.tasks.newagent";
let NEWF = null;
// What the harness said of each request: the stages done, and how it ended.
const CREATING = new Map();
function newRequestId() {
  const b = new Uint8Array(8);
  try { crypto.getRandomValues(b); } catch (e) { for (let i = 0; i < 8; i++) b[i] = Math.floor(Math.random() * 256); }
  return Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("");
}
function keepNew() {
  try { localStorage.setItem(NEW_KEY, JSON.stringify(NEWF)); } catch (e) { /* none kept */ }
}
function openNew(row, create) {
  if (!NEWF) {
    try { NEWF = JSON.parse(localStorage.getItem(NEW_KEY) || "null"); } catch (e) { NEWF = null; }
  }
  // **A draft is the proposal's it was opened from** (#840; 2c's final
  // review): opened for another proposal, or without one, it starts fresh.
  if (!NEWF || NEWF.done || (!NEWF.sent && (NEWF.from || null) !== (create || null))) {
    // Where a new agent with no provider named would land (#996), else the first.
    const first = (ACS.facts && providerNamed(ACS.facts.default_provider)) || providersOf()[0];
    // A new flow asks for the groups again: who is in which moves.
    ENVOY_GROUPS_ASKED = false;
    NEWF = { step: "job", title: "", details: "", envoy: false, group: null, provider: first ? first.name : "", model: null,
      request: newRequestId(), row: row || null, from: create || null, create: null, filled: false, sent: false,
      done: false };
  }
  if (row) NEWF.row = row;
  // **Filled in from what the agent proposed** (#840, LLD §1), once: when
  // the facts carrying it and the person's providers are here -- either may
  // come after the first paint -- and before anything is typed. Only then
  // does its Create name it; a model comes only with its own provider.
  const c = create && CREATES.find((x) => x && x.ref === create);
  if (c && !NEWF.filled && !NEWF.sent && providersOf().length && !NEWF.title && !NEWF.details) {
    NEWF.title = String(c.title || "");
    NEWF.details = String(c.details || "");
    // An envoy proposed opens as one (#971 PR 3a).
    NEWF.envoy = !!c.envoy;
    if (c.provider && providerNamed(c.provider)) {
      NEWF.provider = c.provider;
      NEWF.model = c.model ?? null;
    }
    NEWF.create = create;
    NEWF.filled = true;
    keepNew();
  }
}
// Where Done and Don't go: the Tasks tab with the row shown, when the flow
// began from one, else Agents.
function newOrigin() { return NEWF && NEWF.row ? "row-" + NEWF.row : "agents"; }
// **The providers a new agent may run on**: an envoy never Codex (#971 PR
// 3a), which keeps its own way to edit files whatever it is told.
function providersFor(f) { return providersOf().filter((x) => !(f && f.envoy) || x.kind !== "codex"); }
// **Which group an envoy is for** (#971 dedicated envoys, design §1): one of
// the person's groups, or Not yet, when the first group with someone else in
// it that it joins becomes its group.
function EnvoyGroup({ f }) {
  askEnvoyGroups();
  return html`<label for="new-group">Which group is it for?</label><${PickField} cls="sel wide" hook=${{ id: "new-group", "data-new-group": "1" }}
    id="new-group" kind="list" name="Which group is it for?" value=${f.group || ""} options=${[["", "Not yet"],
      ...(ENVOY_GROUPS || []).map((g) => [g.conv, g.name])]}/>${ENVOY_GROUPS ? null : html`<p class="hint">Asking for your groups…</p>`}
    <p class="hint">It works only there, besides your own groups and its chat with you. Not yet: the first group with someone else in it that it joins.</p>`;
}
// **New agent, drawn by Preact** (#1869 PR 5b): each screen keyed by the
// flow's request and its step or stage, so no node of one step -- a field,
// a pressed button -- is another's. What's typed is the flow's own draft
// (`NEWF`), kept with its request id as before.
function NewAgentView({ sc }) {
  openNew(sc.row, sc.create);
  const f = NEWF;
  const said = CREATING.get(f.request) || { stages: new Set(), result: null };
  const flow = (tag, back, label, cur, body, acts) => html`<${Flow} key=${"new:" + f.request + ":" + tag} back=${back} label=${label} cur=${cur}
    name="New agent" steps=${NEW_STEPS} acts=${acts}>${body}<//>`;
  const toOrigin = (words, drop) => html`<button class="quiet" data-new-done=${newOrigin()} data-new-drop=${drop ? "1" : null}>${words}</button>`;
  if (f.sent && said.result && said.result.ok) {
    const made = said.result.agent;
    return flow("made", { go: "agents" }, "Agents", 3, html`<${Ok} title=${made + " is made"}
      text="It said hello to you in a chat of its own. Its effort, soul and who may give it work are on its page."/>`,
    html`<button class="big" data-new-done=${newOrigin()}>Done</button><button class="quiet" data-new-done=${"agent-" + made}>${"Open " + made + "'s page"}</button><${CloseLine}/>`);
  }
  if (f.sent && said.result) {
    return flow("notmade", { go: "agents" }, "Agents", 3, html`<${Bad} title="Not made" text=${String(said.result.reason || "The harness did not make it.")}
      note="Nothing was made."/>`, html`<button class="big" data-new-again="1">Start again</button>${toOrigin("Back to " + (f.row ? "your task" : "Agents"))}`);
  }
  if (f.sent) {
    const st = said.stages;
    const line = (done, now, n, text) => html`<li>${done ? html`<span class="ok"><${Tick}/></span>` : now ? html`<span class="ring sm" aria-hidden="true"></span>`
      : html`<span class="num">${n}</span>`}${text}</li>`;
    return flow("making", { newstep: "create" }, "Create", 3, html`<div class="making"><div class="big2">Making it</div><ul class="prog-list">
      ${line(st.has("provider"), !st.has("provider"), 1, f.provider + " answered")}${line(st.has("hello"), st.has("provider") && !st.has("hello"), 2, "Setting up agent")}${
      line(false, st.has("hello"), 3, "Saying hello to you")}</ul></div>`, null);
  }
  if (f.step === "runs") {
    ensureModels(f.provider);
    const m = ACS.models[f.provider];
    const p = providerNamed(f.provider);
    const def = p && p.model ? p.model : null;
    const models = m && Array.isArray(m.models) ? m.models.filter((x) => x && typeof x.id === "string").slice(0, 100) : [];
    return flow("runs", { newstep: "job" }, "Job", 1, html`<h2>What should it run on?</h2>
      <label for="new-provider">Provider</label><${PickField} cls="sel wide" hook=${{ id: "new-provider", "data-new-provider": "1" }} id="new-provider"
        kind="list" name="Provider" value=${f.provider} options=${providersFor(f).map((x) => [x.name, x.name + " (" + whoseWords(x) + ")"])}/><${AddHere}/>
      <label for="new-model">Model</label><${PickField} cls="sel wide" hook=${{ id: "new-model", "data-new-model": "1" }} id="new-model" kind="list"
        name="Model" value=${f.model ?? ""} options=${[["", def ? def + " (" + f.provider + "'s default)" : f.provider + "'s default"],
        ...models.map((x) => [x.id, x.id])]}/>
      ${modelsGaveUp(f.provider) ? html`<p class="note bad">${f.provider + " did not answer with its models."}</p>`
        : !m || waitingOnModels(f.provider) ? html`<p class="hint">${"Asking " + f.provider + " for its models…"}</p>` : null}
      <p class="hint">Each provider has a default model, chosen for you here. Its effort starts at the model's default.</p>`,
    html`<button class="big" data-newstep="create" disabled=${!f.provider || null}>Next: create</button>`);
  }
  if (f.step === "create") {
    const noun = f.envoy ? "envoy" : "agent";
    const joins = f.envoy && f.group && envoyGroupName(f.group);
    return flow("create", { newstep: "runs" }, "Runs on", 2, html`<h2>${"Create this " + noun + "?"}</h2><div class="acard">
      <div class="val">${"A new " + noun + " on " + f.provider + (f.model ? " (" + f.model + ")" : "")}</div>
      <div class="hint"><b>Job title:</b> ${f.title}</div>${f.details ? html`<div class="hint"><b>Job details:</b> ${f.details}</div>` : null}
      <div class="hint">${"Once it's made, it messages you in a chat of its own" + (joins ? " and joins " + joins : "") + ", in a few moments."}</div></div>`,
    html`<button class="big" data-new-create="1">${"Create the " + noun}</button>${toOrigin("Don't create it", true)}`);
  }
  const from = f.from && CREATES.find((x) => x && x.ref === f.from);
  // **The proposing agent's reason, in its own words** (#840 cleanup, LLD
  // §3.4): apart from what it proposed, which fills the fields below.
  const why = from && from.reason ? html`<p class="hint"><b>${"In " + from.agent + "'s words:"}</b> ${String(from.reason)}</p>` : null;
  // **Don't create it, from the first step** when an agent proposed it
  // (#840 PR 3): the person's no to the proposal.
  const decline = f.create ? toOrigin("Don't create it", true) : null;
  // **An agent or an envoy** (#971 PR 3a), chosen here and never changed.
  return flow("job", { go: newOrigin() }, f.row ? "Tasks" : "Agents", 0, html`<h2>Job</h2>${f.from && !f.filled && !from
    ? html`<p class="hint">What the agent proposed was already answered. You can still make an agent here.</p>` : null}${why}
    <p class="lead">What the new agent is for. You can change it on its page later.</p>
    <div class="seg2" role="group" aria-label="Kind"><button data-new-envoy="0" aria-pressed=${String(!f.envoy)}>Agent</button>
    <button data-new-envoy="1" aria-pressed=${String(!!f.envoy)}>Envoy</button></div>${f.envoy ? html`<p class="hint">${ENVOY_HINT}</p><${EnvoyGroup} f=${f}/>` : null}
    <label for="new-title">Job title</label><input id="new-title" data-new="title" maxlength="140" placeholder="Health advisor, web developer…" value=${f.title}/>
    <label for="new-details">Job details</label><textarea id="new-details" data-new="details" placeholder="Expertise includes …" value=${f.details}></textarea>
    <p class="hint">Its soul.md starts as the default, and can be edited on its page.</p>`,
  html`<button class="big" data-newstep="runs" disabled=${!f.title.trim() || null}>Next: runs on</button>${decline}`);
}
// What a Create sends. Named and pure, as actPayload is.
function createPayload(f) {
  const p = { v: 1, kind: "agentconfig.create", request: f.request, title: f.title.trim(), details: f.details.trim(),
    provider: f.provider, model: f.model ?? null };
  if (f.row) p.row = f.row;
  if (f.create) p.create = f.create;
  // `envoy`, not `kind`, which names the message (#971 PR 3a).
  if (f.envoy) p.envoy = true;
  // Its group, an envoy's only (#971 dedicated envoys).
  if (f.envoy && f.group) p.group = f.group;
  return p;
}
function wireNewAgent(list, sc) {
  const all = (sel) => Array.from(list.querySelectorAll(sel));
  for (const t of all("[data-new]")) t.oninput = () => {
    NEWF[t.dataset.new] = String(t.value);
    keepNew();
    // The Next button follows the title: Preact keeps the field as it is.
    if (t.dataset.new === "title") render();
  };
  for (const b of all("[data-newstep]")) b.onclick = () => { NEWF.step = b.dataset.newstep; keepNew(); render(); };
  for (const s of all("[data-new-provider]")) s.onchange = () => { NEWF.provider = s.value; NEWF.model = null; keepNew(); render(); };
  for (const s of all("[data-new-group]")) s.onchange = () => { NEWF.group = s.value || null; keepNew(); render(); };
  for (const b of all("[data-new-envoy]")) b.onclick = () => {
    NEWF.envoy = b.dataset.newEnvoy === "1";
    if (!NEWF.envoy) NEWF.group = null;
    // An envoy on Codex moves to the first provider it may run on.
    if (!providersFor(NEWF).some((x) => x.name === NEWF.provider)) {
      const first = providersFor(NEWF)[0];
      NEWF.provider = first ? first.name : "";
      NEWF.model = null;
    }
    keepNew();
    render();
  };
  for (const s of all("[data-new-model]")) s.onchange = () => { NEWF.model = s.value || null; keepNew(); render(); };
  for (const b of all("[data-new-create]")) b.onclick = () => {
    if (NEWF.sent) return;
    // Only a group the picker lists, which is the one it shows.
    if (NEWF.group && !envoyGroupName(NEWF.group)) NEWF.group = null;
    NEWF.sent = true;
    keepNew();
    send(createPayload(NEWF));
    render();
  };
  for (const b of all("[data-new-done]")) b.onclick = () => {
    const to = b.dataset.newDone;
    const result = (CREATING.get(NEWF.request) || {}).result;
    // **Don't create it on a proposal is the person's no to it** (#840 PR
    // 3): with chat gone there is no other.
    if ("newDrop" in b.dataset && NEWF.create && !NEWF.sent) send(decidePayload(NEWF.create, false));
    if ("newDrop" in b.dataset || result) { NEWF = { done: true }; keepNew(); NEWF = null; }
    FINISHED_FLOW = !!(result && result.ok && to.startsWith("row-"));
    go(to);
  };
  for (const b of all("[data-new-again]")) b.onclick = () => {
    const keep = NEWF;
    // Started again, it makes a plain agent: the proposal was answered, or
    // its Create refused (2c's final review).
    NEWF = { ...keep, step: "job", request: newRequestId(), create: null, sent: false, done: false };
    ENVOY_GROUPS_ASKED = false;
    keepNew();
    render();
  };
}

// Under a Provider pull-down (#805): Setup adds a provider of the person's own.
function AddHere() {
  return html`<p class="hint">Add new AI providers <button class="linkbtn" data-go="setup">here</button>.</p>`;
}

