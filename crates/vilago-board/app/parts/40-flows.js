// ---- Change the model ----
function openPick() {
  PICK = AC.prefsOf(KEPT_HERE || AC.prefsNow(ACS));
  PICK_WAS = JSON.stringify(PICK);
  MAKERS_OPEN = false;
  MAKERS_ALL = false;
}
// Leaving the model step: the filters go to the harness if they changed.
function keepPick() {
  if (PICK && JSON.stringify(PICK) !== PICK_WAS) {
    acSend(AC.asPrefs(PICK));
    KEPT_HERE = PICK;
  }
  PICK = null;
}
function annotated(all) {
  if (ANN_FOR !== all) { ANN_FOR = all; ANN_OF = AC.annotate(all); }
  return ANN_OF;
}
// What the list allows: the makers with how many models each can be an
// agent, and which filters have the facts they need.
function facets(all, ann) {
  const makers = new Map();
  all.forEach((m, i) => {
    const a = ann[i];
    if (a && a.maker && a.copy !== "batch" && AC.agentReady(m)) makers.set(a.maker, (makers.get(a.maker) || 0) + 1);
  });
  const valid = all.filter((m, i) => ann[i]);
  const sorts = [];
  if (ann.some((a) => a && a.released)) sorts.push(["new", "Newest"]);
  if (valid.some((m) => m.price && typeof m.price.input === "number")) sorts.push(["cheap", "Cheapest"]);
  if (valid.some((m) => typeof m.context === "number")) sorts.push(["context", "Biggest window"]);
  const listed = ACS.models[FLOW.provider];
  if (listed && listed.speeds === true) sorts.push(["fast", "Fastest"]);
  const lines = new Set(ann.filter(Boolean).map(AC.lineOf));
  return {
    makers, sorts,
    knowsTools: valid.some((m) => typeof m.tools === "boolean" || Array.isArray(m.output)),
    folds: ann.some((a) => a && a.copy) || lines.size < ann.filter(Boolean).length,
    hasGens: ann.some((a) => a && a.gen > 1),
  };
}
function usable(f) {
  const sorts = f.sorts.map(([k]) => k);
  return { ...PICK, makers: PICK.makers.filter((mk) => f.makers.has(mk)), sort: sorts.includes(PICK.sort) ? PICK.sort : "new" };
}
function makerName(all, ann, mk) {
  for (let i = 0; i < all.length; i++) {
    const n = ann[i] && ann[i].maker === mk && all[i].name;
    if (typeof n === "string" && /^[^:]{1,40}: /.test(n)) return n.slice(0, n.indexOf(": "));
  }
  return mk;
}
// The model step's filters: the makers, the generations, Agent-ready,
// Newest per line and the sort, as far as the list has the facts for each.
function Controls({ all, ann, f }) {
  let makers = null;
  SHOWN_MAKERS = [];
  if (f.makers.size > 1) {
    const chosen = new Set(PICK.makers);
    const order = [...f.makers.keys()].sort((a, b) => (chosen.has(b) - chosen.has(a)) || f.makers.get(b) - f.makers.get(a) || (a < b ? -1 : 1));
    const anyChosen = order.some((mk) => chosen.has(mk));
    const editing = MAKERS_OPEN || !anyChosen;
    SHOWN_MAKERS = editing ? (MAKERS_ALL ? order : order.slice(0, Math.max(12, chosen.size))) : order.filter((mk) => chosen.has(mk));
    makers = html`<div class="flbl"><span>Makers</span>${anyChosen ? html`<button class="link" data-makers-clear="1">All makers</button>` : null}</div>
      <div class="fchips">${SHOWN_MAKERS.map((mk, i) => html`<button class="fchip" aria-pressed=${String(chosen.has(mk))} data-maker=${i}>${
        makerName(all, ann, mk)}${editing ? html` <small>${f.makers.get(mk)}</small>` : null}</button>`)}${
        editing && SHOWN_MAKERS.length < order.length ? html`<button class="fchip edit" data-makers-more="1">${order.length - SHOWN_MAKERS.length + " more makers"}</button>` : null}${
        editing && anyChosen ? html`<button class="fchip edit" data-makers-edit="0">Done</button>` : null}${
        editing ? null : html`<button class="fchip edit" data-makers-edit="1">Edit</button>`}</div>`;
  }
  const u = usable(f);
  SHOWN_SORTS = f.sorts.map(([k]) => k);
  const chip = (hook, on, words) => html`<button class="fchip" aria-pressed=${String(on)} ...${hook}>${words}</button>`;
  const row = [f.knowsTools ? chip({ "data-agentready": "1" }, PICK.agent_ready, "Agent-ready") : null,
    f.folds ? chip({ "data-newest": "1" }, PICK.newest_per_line, "Newest per line") : null,
    f.sorts.length > 1 ? html`<${PickField} cls="sel" hook=${{ "data-sort": "1" }} id="sort" kind="list" name="Sort"
      value=${f.sorts.findIndex(([k]) => k === u.sort)} options=${f.sorts.map(([, l], i) => [i, l])}/>` : null];
  return html`${makers}${f.hasGens ? html`<div class="seg">${[[1, "Latest"], [2, "Last 2"], [3, "Last 3"], [0, "All"]].map(([g, l]) =>
    html`<button aria-pressed=${String(PICK.generations === g)} data-gen=${g}>${l}</button>`)}</div>` : null}${
    row.some(Boolean) ? html`<div class="row2">${row}</div>` : null}`;
}
function ModelRow({ all, ann, i }) {
  const x = all[i];
  const a = ann[i];
  const tag = (cls, words) => html`<span class=${cls ? "tag " + cls : "tag"}>${words}</span>`;
  const tags = [];
  if (x.measured === true) tags.push(tag("ok", "in our evals"));
  if (x.reasoning === true) tags.push(tag("", "reasons"));
  if (Array.isArray(x.input) && x.input.includes("image")) tags.push(tag("", "reads pictures"));
  if (x.tools === false) tags.push(tag("warn", "no tools"));
  if (PICK.newest_per_line) {
    const was = AC.olderOf(all, ann, i).sort((p, q) => (ann[p].released < ann[q].released ? 1 : -1));
    if (was.length) tags.push(tag("", "also " + was.slice(0, 3).map((j) => ann[j].slug).join(", ") + (was.length > 3 ? " and " + (was.length - 3) + " more" : "")));
  }
  const meta = [when(a.released), priceText(x.price), windowText(x.context), speedText(AC.speedOf(ACS, FLOW.provider, x.id))].filter(Boolean);
  const now = agentNow();
  if (now && modelOf(settingOf(now)) === x.id && now.provider === FLOW.provider) meta.unshift("now");
  const name = typeof x.name === "string" && x.name ? x.name.replace(/^[^:]{1,40}: /, "") : "";
  // Chosen by name only: "The provider's default" is its own row, even when
  // the default is this model.
  return html`<${Choice} attr="data-model-i" value=${i} on=${x.id === FLOW.model} label=${name || x.id} dot=${dotOf(FLOW.provider, x.id)}
    sub=${[(name ? x.id + " · " : "") + meta.join(" · "), ...tags.map((t) => [" ", t])]}/>`;
}
function ModelHits() {
  const p = FLOW.provider;
  const m = ACS.models[p];
  const all = m ? m.models : [];
  const ann = annotated(all);
  const f = facets(all, ann);
  const u = usable(f);
  const r = AC.narrow(all, ann, u, QUERY);
  const speed = (i) => AC.speedOf(ACS, p, all[i].id);
  let note = null;
  if (u.sort === "fast") {
    const near = AC.sortIdx(all, ann, r.idx, "new").slice(0, SHOWN);
    const missing = near.filter((i) => speed(i) === undefined).map((i) => all[i].id);
    if (missing.length && !AC.askingSpeeds(ACS, p) && !SPEEDS_SENT[p]) {
      acSend(AC.askSpeeds(p, missing));
      SPEEDS_SENT[p] = true;
    }
    const sp = ACS.speeds[p];
    if (sp && sp.error) note = html`<p class="note bad">${String(sp.error)}</p>`;
    else if (missing.length) note = html`<p class="hint">Asking OpenRouter how fast these are…</p>`;
  }
  const idx = AC.sortIdx(all, ann, r.idx, u.sort, speed);
  const def = providerNamed(p);
  return html`<p class="hint"><b>${idx.length}</b>${" of " + r.steps[0].n + " models fit" + (QUERY.trim() ? " and match the search." : ".")}</p>${note}
    <div class="opts"><${Choice} attr="data-model-i" value="-1" on=${FLOW.model == null} label="The provider's default"
      sub=${def && def.model ? String(def.model) : "whatever " + p + " uses when none is named"}/>${idx.slice(0, SHOWN).map((i) => html`<${ModelRow} all=${all} ann=${ann} i=${i}/>`)}</div>
    ${idx.length ? null : html`<p class="hint">Nothing fits. Clear the search, or tap All makers.</p>`}${
    idx.length > SHOWN ? html`<p class="hint">${idx.length - SHOWN + " more; narrow the list to see them."}</p>` : null}`;
}
// The agent the flow is for, as the facts show it now.
function agentNow() { return FLOW ? agentsOf().find((x) => x.agent === FLOW.agent) || null : null; }

function providerStep(a, flow) {
  const pinned = a.pinned;
  const p = providerNamed(FLOW.provider);
  return flow({ go: "agent-" + a.agent }, String(a.name || a.agent), 0, html`<h2>Which provider?</h2><p class="lead">${"Now: " + describe(settingOf(a)) + "."}</p>
    <label for="flow-provider">Provider</label><${PickField} cls="sel wide" hook=${{ id: "flow-provider", "data-flow-provider": "1" }}
      id="flow-provider" kind="list" name="Provider" value=${FLOW.provider} options=${providersOf().map((x) =>
      [x.name, x.name, (pinned && x.name !== pinned) || (a.envoy && x.kind === "codex")])}/>
    ${p ? html`<div class="acard"><div class="val">${String(p.name)}</div><div class="hint">${p.kind + " · " + whoseWords(p) +
      (p.model ? " · default model " + p.model : "")}</div></div>` : null}
    ${pinned ? html`<p class="hint">${(a.name || a.agent) + " is pinned to " + pinned + " in config.toml, so it runs " + pinned +
      "'s default model; the operator changes that there. You can still change its effort."}</p>` : null}<${AddHere}/>`,
  html`<button class="big" data-flow-next="model">Next: model</button>`);
}
function modelStep(a, flow) {
  const p = FLOW.provider;
  const m = ACS.models[p];
  if (!PICK) openPick();
  const waiting = !m ? waitingOnModels(p) : AC.asking(ACS, p) && waitingOnModels(p) === true;
  const all = m ? m.models : [];
  const ann = annotated(all);
  const gaveUp = modelsGaveUp(p);
  const status = waiting ? html`<p class="hint">${"Asking " + p + " for its models" + (m ? "; showing the list it gave before." : "…")}</p>`
    : gaveUp ? html`<p class="note bad">${p + " did not answer with its models" + (m ? "; this is the list it gave before." : ". Nothing to choose from yet.")}</p>`
    : m && m.error ? html`<p class="note bad">${String(m.error)}</p>`
    : m && m.fetched_at ? html`<p class="lead">${ann.filter(Boolean).length + " models, listed " + age(m.fetched_at) + "."}</p>` : null;
  return flow({ step: "provider" }, "Provider", 1, html`<h2>${"Which model on " + p + "?"}</h2>${status}
    ${all.length > 8 ? html`<input class="field" id="flow-search" type="search" placeholder="Search, e.g. flash or glm 5" autocomplete="off"
      data-search="1" value=${QUERY}/>` : null}<${Controls} all=${all} ann=${ann} f=${facets(all, ann)}/><${ModelHits}/>`,
  html`<button class="big" data-flow-next="effort">Next: effort</button>${colourable(FLOW)
    ? html`<button class="quiet" data-flow-next="colour">Icon colour for this model</button>` : null}${(m && m.error && !waiting) || gaveUp
    ? html`<button class="quiet" data-ask-again="1">Ask again</button>` : null}`);
}
function colourStep(flow) {
  const id = String(modelOf(FLOW));
  const near = COLOUR_PICK ? AC.nearTier(COLOUR_PICK) : null;
  return flow({ step: "model" }, "Model", 1, html`<h2>Icon colour</h2><p class="lead">${"For " + id + ", on every agent of yours that runs it. " +
    "Claude and OpenAI models have fixed colours; this one is yours to pick."}</p>
    <div class="swatches">${AC.swatches().map((w, i) => html`<button class="swatch" aria-label=${w.name.charAt(0).toUpperCase() + w.name.slice(1)}
      aria-pressed=${String(COLOUR_PICK === w.hex)} style=${"background:" + w.hex} data-swatch=${i}></button>`)}</div>
    ${near ? html`<p class="hint">${"This is the " + near + " that marks a Claude or OpenAI tier, so it may be taken for one."}</p>` : null}`,
  html`<button class="big" data-colour-use="1" disabled=${!COLOUR_PICK || null}>Use this colour</button><button class="quiet" data-colour-grey="1">Stone</button>`);
}
// The levels a model takes, and why there are no others.
function EffortRows({ s, attr }) {
  const levels = levelsOf(s);
  const p = s.provider;
  const waiting = !ACS.models[p] ? waitingOnModels(p) : AC.asking(ACS, p) && waitingOnModels(p) === true;
  const note = levels === null && waiting ? html`<p class="hint">${"Asking " + p + " which effort levels its models take…"}</p>`
    : levels === null && modelsGaveUp(p) ? html`<p class="note bad">${p + " did not answer with its models, so its effort levels are not known. Only its default is offered."}</p>`
    : levels === null ? html`<p class="hint">${p + " has not said which levels this model takes, so only its default is offered."}</p>`
    : levels.length === 0 ? html`<p class="hint">This model takes no effort level.</p>` : null;
  return html`<div class="opts"><${Choice} attr=${attr} value="-1" on=${s.effort == null} label="The model's default"/>${(levels || []).map((l, i) =>
    html`<${Choice} attr=${attr} value=${i} on=${l === s.effort} label=${l}/>`)}</div>${note}`;
}
function effortStep(a, flow) {
  const nothing = unchangedSetting(settingOf(a), FLOW);
  return flow(a.pinned ? { step: "provider" } : { step: "model" }, a.pinned ? "Provider" : "Model", 2, html`<h2>How hard should it think?</h2>
    <p class="lead">${"On " + FLOW.provider + " · " + (modelOf(FLOW) || "its default model") + ". Only the levels " + FLOW.provider + " names for this model."}</p>
    <${EffortRows} s=${FLOW} attr="data-effort-i"/>`,
  html`<button class="big" data-apply="1" disabled=${nothing || null}>${nothing ? "Nothing to change" : "Apply to " + a.agent}</button>`);
}
// **The model flow** (#803): Provider · Model · Effort, then Applying and
// what it came to. A result is shown when it came after this visit applied.
// **Drawn by Preact** (#1869 PR 5b): each screen keyed by the agent, its
// step, and what it shows, so nothing of one agent's flow or one step is
// drawn into another's. The flow is the agent's (`FLOW`), fresh each time
// the page is drawn afresh (`renderAgents`), and what a step knows of its
// own field -- the search -- is forgotten when it's left.
function ModelFlowView({ a }) {
  if (!FLOW || FLOW.agent !== a.agent) {
    FLOW = { agent: a.agent, step: "provider", ...settingOf(a), opened: LAST_SERIAL, applied: false };
    PICK = null;
  }
  if (FLOW.at !== FLOW.step) {
    FLOW.at = FLOW.step;
    QUERY = "";
  }
  const name = String(a.name || a.agent);
  const at = (tag) => (back, label, cur, body, acts) => html`<${Flow} key=${"model:" + a.agent + ":" + tag} back=${back} label=${label} cur=${cur}
    name="Change the model" steps=${STEPS} acts=${acts}>${body}<//>`;
  const toAgent = { go: "agent-" + a.agent };
  if (AC.pending(ACS, a.agent) || APPLY_SENT[a.agent]) {
    return at("applying")(toAgent, name, 3, html`<${Wait} title="Applying" text=${"Checking the new model and applying it to " + name + "."}
      cap="The new model answers one question first."/>`, null);
  }
  const r = ACS.results[a.agent];
  if (FLOW.applied && r && r.serial > FLOW.opened) {
    if (r.ok) {
      return at("done")(toAgent, name, 3, html`<${Ok} title="Done" text=${name + " now runs on " + describe(r.now || settingOf(a)) + "."}/>`,
        html`<button class="big" data-flow-done="1">Done</button><${CloseLine}/>`);
    }
    return at("bad")(toAgent, name, 3, html`<${Bad} title="Not changed" text=${String(r.reason || "The harness refused the change.")} note="Nothing was changed."/>`,
      html`<button class="big" data-flow-again="1">Start again</button><button class="quiet" data-go=${"agent-" + a.agent}>${"Back to " + name}</button>`);
  }
  const flow = at(FLOW.step);
  if (FLOW.step === "model") return modelStep(a, flow);
  if (FLOW.step === "colour") return colourStep(flow);
  if (FLOW.step === "effort") return effortStep(a, flow);
  return providerStep(a, at("provider"));
}

// ---- Effort, on the model it runs now ----
// **Drawn by Preact** (#1869 PR 5b), keyed by the agent and what it shows;
// the level picked and what an apply came to are the agent's, and
// forgotten when the page is drawn afresh (`renderAgents`).
function EffortView({ a }) {
  const name = String(a.name || a.agent);
  const now = settingOf(a);
  const s = { ...now, model: a.pinned ? null : now.model };
  if (EFFORT_PICK.has(a.agent)) s.effort = EFFORT_PICK.get(a.agent);
  ensureModels(s.provider);
  const page = (tag, body) => html`<div class="page" key=${"effort:" + a.agent + ":" + tag}><button class="back" data-go=${"agent-" + a.agent}>‹ ${name}</button>${body}</div>`;
  const applied = EFFORT_APPLIED.get(a.agent);
  if (applied != null && (AC.pending(ACS, a.agent) || APPLY_SENT[a.agent])) {
    return page("applying", html`<${Wait} title="Applying" text=${"Changing " + name + "'s effort."}/>`);
  }
  const r = ACS.results[a.agent];
  if (applied != null && r && r.serial > applied) {
    return r.ok
      ? page("done", html`<${Ok} title="Done" text=${name + " now runs on " + describe(r.now || now) + "."}/>
        <div class="fa"><button class="big" data-go=${"agent-" + a.agent} data-effort-done="1">Done</button><${CloseLine}/></div>`)
      : page("bad", html`<${Bad} title="Not changed" text=${String(r.reason || "The harness refused the change.")} note="Nothing was changed."/>
        <div class="fa"><button class="big" data-effort-done="1">Start again</button></div>`);
  }
  const nothing = unchangedSetting(now, s);
  return page("pick", html`<h2>How hard should it think?</h2><p class="lead">${"On " + s.provider + " · " + (modelOf(s) || "its default model") +
    ", the model " + a.agent + " runs now. Only the levels " + s.provider + " names for it."}</p><${EffortRows} s=${s} attr="data-eff-i"/>
    <div class="fa"><button class="big" data-eff-apply="1" disabled=${nothing || null}>${nothing ? "Nothing to change" : "Apply"}</button></div>`);
}

// ---- soul.md ----
const SOUL_FROM = { default: "default", edited: "edited", none: "none", unreadable: "unreadable" };
// **Drawn by Preact** (#1869 PR 5b), keyed by the agent: its text field is
// its own, and what's typed in it is the agent's draft (`SOUL_DRAFT`),
// forgotten when the page is drawn afresh (`renderAgents`).
function SoulView({ a }) {
  const name = String(a.name || a.agent);
  const sum = AC.soulSummary(ACS, a.agent);
  const known = AC.soulKnown(ACS, a.agent);
  const page = (tag, body) => html`<div class="page" key=${"soul:" + a.agent + ":" + tag}><button class="back" data-go=${"agent-" + a.agent}>‹ ${name}</button>
    <h2>${name + ": soul.md"}</h2><p class="lead">${"This text goes into " + a.agent + "'s instructions in every chat. The default is based on OpenClaw's SOUL.md."}</p>
    ${sum ? html`<p class="state">${"soul.md · " + (SOUL_FROM[sum.from] || sum.from)}</p>` : null}${body}</div>`;
  if (!known) {
    if (!AC.askingSoul(ACS, a.agent) && !SOUL_ASK_SENT[a.agent]) {
      acSend(AC.askSoul(a.agent));
      SOUL_ASK_SENT[a.agent] = true;
    }
    return page("asking", html`<p class="hint">${"Asking for " + a.agent + "'s soul…"}</p>`);
  }
  // The text being edited follows the soul until the person changes it.
  if (known.text !== SOUL_BASE.get(a.agent)) {
    const draft = SOUL_DRAFT.get(a.agent);
    if (draft == null || draft === SOUL_BASE.get(a.agent)) SOUL_DRAFT.set(a.agent, known.text);
    SOUL_BASE.set(a.agent, known.text);
  }
  const draft = SOUL_DRAFT.get(a.agent) ?? known.text;
  const n = draft.length;
  const over = n > AC.MAX_SOUL;
  const saving = AC.savingSoul(ACS, a.agent);
  const r = ACS.soulSaved[a.agent];
  const unchanged = draft === SOUL_BASE.get(a.agent);
  const note = saving ? html`<p class="hint">Saving…</p>`
    : r && r.serial > SOUL_OPENED_AT && r.ok !== true ? html`<p class="note bad">${String(r.reason || "The harness did not save it.")}</p>`
    : r && r.serial > SOUL_OPENED_AT && unchanged ? html`<p class="hint">Saved.</p>` : null;
  return page("text", html`<textarea class="soul" id="soul-text" data-soul="1" spellcheck=${false} aria-label=${name + "'s soul"} value=${draft}></textarea>
    <p class="hint">${n.toLocaleString("en-US") + " of " + AC.MAX_SOUL.toLocaleString("en-US") + " characters" +
      (over ? " — too long to save" : " · it applies from " + a.agent + "'s next reply")}</p>
    ${note}<div class="fa"><button class="big" data-soul-save="1" disabled=${unchanged || saving || over || null}>Save</button>${
      sum && sum.from !== "default" && !saving ? html`<button class="quiet" data-soul-default="1">Back to the default</button>` : null}</div>`);
}

// ---- What each control does ----
function wireEditors(list, a) {
  const all = (sel) => Array.from(list.querySelectorAll(sel));
  for (const b of all("[data-flowstep]")) b.onclick = () => {
    if (FLOW && FLOW.step === "model") keepPick();
    FLOW.step = b.dataset.flowstep;
    render();
  };
  for (const s of all("[data-flow-provider]")) s.onchange = () => {
    if (!FLOW || s.value === FLOW.provider) return;
    FLOW.provider = s.value;
    FLOW.model = null;
    FLOW.effort = null;
    render();
  };
  for (const b of all("[data-flow-next]")) b.onclick = () => {
    const to = b.dataset.flowNext;
    if (FLOW.step === "model" && to !== "colour") keepPick();
    if (to === "model") {
      QUERY = "";
      openPick();
      ensureModels(FLOW.provider);
      if (a.pinned) { FLOW.model = null; FLOW.step = "effort"; render(); return; }
    }
    if (to === "effort") {
      ensureModels(FLOW.provider);
      const levels = levelsOf(FLOW);
      if (FLOW.effort != null && !(levels && levels.includes(FLOW.effort))) FLOW.effort = null;
    }
    if (to === "colour") COLOUR_PICK = ACS.colors[String(modelOf(FLOW)).toLowerCase()] || null;
    FLOW.step = to;
    render();
  };
  for (const b of all("[data-model-i]")) b.onclick = () => {
    const i = Number(b.dataset.modelI);
    const m = ACS.models[FLOW.provider];
    if (i === -1) FLOW.model = null;
    else {
      const x = m && m.models[i];
      if (!x || typeof x.id !== "string") return;
      FLOW.model = x.id;
    }
    render();
  };
  for (const f of all("[data-search]")) f.oninput = () => { QUERY = String(f.value || ""); render(); };
  for (const b of all("[data-maker]")) b.onclick = () => {
    const mk = SHOWN_MAKERS[Number(b.dataset.maker)];
    if (!PICK || mk == null) return;
    const s = new Set(PICK.makers);
    if (s.has(mk)) s.delete(mk); else s.add(mk);
    PICK.makers = [...s];
    render();
  };
  for (const b of all("[data-makers-edit]")) b.onclick = () => { MAKERS_OPEN = b.dataset.makersEdit === "1"; MAKERS_ALL = false; render(); };
  for (const b of all("[data-makers-more]")) b.onclick = () => { MAKERS_ALL = true; render(); };
  for (const b of all("[data-makers-clear]")) b.onclick = () => { if (PICK) { PICK.makers = []; MAKERS_OPEN = true; } render(); };
  for (const b of all("[data-gen]")) b.onclick = () => { if (PICK) { PICK.generations = Number(b.dataset.gen); render(); } };
  for (const b of all("[data-agentready]")) b.onclick = () => { if (PICK) { PICK.agent_ready = !PICK.agent_ready; render(); } };
  for (const b of all("[data-newest]")) b.onclick = () => { if (PICK) { PICK.newest_per_line = !PICK.newest_per_line; render(); } };
  for (const s of all("[data-sort]")) s.onchange = () => { const k = SHOWN_SORTS[Number(s.value)]; if (PICK && k) { PICK.sort = k; render(); } };
  for (const b of all("[data-ask-again]")) b.onclick = () => { askModelsNow(FLOW.provider); render(); };
  for (const b of all("[data-swatch]")) b.onclick = () => { const w = AC.swatches()[Number(b.dataset.swatch)]; if (w) { COLOUR_PICK = w.hex; render(); } };
  const keepColour = (colour) => {
    const id = modelOf(FLOW);
    const key = String(id).toLowerCase();
    if ((ACS.colors[key] || null) !== colour) {
      acSend(AC.asColour(id, colour));
      if (colour) ACS.colors[key] = colour; else delete ACS.colors[key];
    }
    FLOW.step = "model";
    render();
  };
  for (const b of all("[data-colour-use]")) b.onclick = () => { if (COLOUR_PICK) keepColour(COLOUR_PICK); };
  for (const b of all("[data-colour-grey]")) b.onclick = () => keepColour(null);
  for (const b of all("[data-effort-i]")) b.onclick = () => {
    const i = Number(b.dataset.effortI);
    const levels = levelsOf(FLOW);
    if (i === -1) FLOW.effort = null;
    else if (levels && levels[i] != null) FLOW.effort = levels[i];
    render();
  };
  for (const b of all("[data-apply]")) b.onclick = () => {
    if (AC.pending(ACS, a.agent) || APPLY_SENT[a.agent]) return;
    const to = { provider: FLOW.provider, model: FLOW.model, effort: FLOW.effort };
    if (unchangedSetting(settingOf(a), to)) return;
    acSend(AC.asApply(a.agent, settingOf(a), to));
    APPLY_SENT[a.agent] = true;
    FLOW.applied = true;
    FLOW.opened = LAST_SERIAL;
    render();
  };
  for (const b of all("[data-flow-done]")) b.onclick = () => { FLOW = null; go("agent-" + a.agent); };
  for (const b of all("[data-flow-again]")) b.onclick = () => {
    FLOW = { agent: a.agent, step: "provider", ...settingOf(a), opened: LAST_SERIAL, applied: false };
    render();
  };
  for (const b of all("[data-eff-i]")) b.onclick = () => {
    const i = Number(b.dataset.effI);
    const s = { ...settingOf(a), model: a.pinned ? null : a.model };
    const levels = levelsOf(s);
    if (i === -1) EFFORT_PICK.set(a.agent, null);
    else if (levels && levels[i] != null) EFFORT_PICK.set(a.agent, levels[i]);
    render();
  };
  for (const b of all("[data-eff-apply]")) b.onclick = () => {
    if (AC.pending(ACS, a.agent) || APPLY_SENT[a.agent] || !EFFORT_PICK.has(a.agent)) return;
    const now = settingOf(a);
    const to = { ...now, model: a.pinned ? null : now.model, effort: EFFORT_PICK.get(a.agent) };
    if (unchangedSetting(now, to)) return;
    acSend(AC.asApply(a.agent, now, to));
    APPLY_SENT[a.agent] = true;
    EFFORT_APPLIED.set(a.agent, LAST_SERIAL);
    render();
  };
  for (const b of all("[data-effort-done]")) b.onclick = () => {
    EFFORT_APPLIED.delete(a.agent);
    EFFORT_PICK.delete(a.agent);
    if (b.dataset.go) go(b.dataset.go); else render();
  };
  for (const t of all("[data-soul]")) t.oninput = () => { SOUL_DRAFT.set(a.agent, String(t.value)); render(); };
  for (const b of all("[data-soul-save]")) b.onclick = () => {
    const known = AC.soulKnown(ACS, a.agent);
    const draft = SOUL_DRAFT.get(a.agent);
    if (!known || draft == null || draft === SOUL_BASE.get(a.agent) || AC.savingSoul(ACS, a.agent) || draft.length > AC.MAX_SOUL) return;
    acSend(AC.asSoulSet(a.agent, known.sha, draft));
    ACS.soulSets[a.agent] = { text: draft, serial: LAST_SERIAL + 0.5 };
    render();
  };
  for (const b of all("[data-soul-default]")) b.onclick = () => {
    const known = AC.soulKnown(ACS, a.agent);
    if (!known || AC.savingSoul(ACS, a.agent)) return;
    acSend(AC.asSoulSet(a.agent, known.sha, null));
    ACS.soulSets[a.agent] = { text: null, serial: LAST_SERIAL + 0.5 };
    // Edits in the field go: the default replaces them when it arrives.
    SOUL_DRAFT.set(a.agent, SOUL_BASE.get(a.agent));
    render();
  };
}

