// **Watching, a section of Scheduled Jobs** (#1987, step 6; #2158 moved it from a tab of its own; docs/designs/2026-11-24-the-observer.md
// §1, §6, §7), under the job list on a seat card, only when the person has a watch: each of the person's watches with its
// state, its standing instruction and its corrections, from the seat's facts
// (`watching`); the day's counts, close calls and note, and the list of what
// it skipped, which the harness sends when asked (`watch.day`, `watch.skipped`:
// what changes with every batch isn't in the facts). Pause, resume, stop,
// Edit the instruction and delete a correction go to the harness, which does
// them through the watch's own acts (`watch.result`). **Starting stays in the
// chat with the agent.** Everything a quote says is other people's words: text.
const WATCH = { dayReq: null, day: new Map(), lists: new Map(), sent: new Map(), last: null, edit: null, confirm: null };
// The watches whose day was asked for in this visit to Scheduled Jobs: asked once, not on every redraw.
let WATCH_ASKED = new Set();
// What each switch sends.
const WATCH_ACT = { pause: { kind: "watch.pause" }, resume: { kind: "watch.resume" }, stop: { kind: "watch.stop" }, undo: { kind: "watch.undo" } };
function watchesOf() {
  return AGENTS && Array.isArray(AGENTS.watching) ? AGENTS.watching.filter((w) => w && typeof w.id === "string") : [];
}
function watchState(w) {
  const why = w.why ? ": " + String(w.why) : "";
  return w.state === "paused" ? "Paused" + why : w.state === "stopped" ? "Stopped" + why : "Watching";
}
function watchDay(w) {
  const d = WATCH.day.get(w.id);
  if (!d) return html`<div class="hint">Counting today…</div>`;
  const tags = Array.isArray(d.tags) ? d.tags.map((t) => String(t[0]) + " " + String(t[1])).join(", ") : "";
  const unread = Array.isArray(d.unread) && d.unread.length ? "Not read: " + d.unread.join("; ") + "." : "";
  const cant = Array.isArray(d.cant) && d.cant.length ? "Couldn't see: " + d.cant.join("; ") + "." : "";
  const l = WATCH.lists.get(w.id);
  return html`<div class="sect">Today</div><div>Read ${d.read}: told ${d.told}, close calls ${d.close}, skipped ${d.skipped}.</div>
    ${tags ? html`<div class="hint">Skipped, by tag: ${tags}.</div>` : null}${unread ? html`<div class="hint">${unread}</div>` : null}
    ${cant ? html`<div class="hint">${cant}</div>` : null}${d.note ? html`<div class="hint">What I think is going on there: ${String(d.note)}</div>` : null}
    ${Array.isArray(d.close_calls) && d.close_calls.length ? html`<div class="sect">Close calls</div>${d.close_calls.map((c, i) =>
      html`<div key=${i} class="sub">${String(c.when || "")} · ${String(c.who || "someone")} · ${String(c.tag || "")}<div class="asked">${String(c.quote || "(no words kept)")}</div></div>`)}` : null}
    ${d.skipped ? html`<button class="quiet" data-watch-list=${w.id}>${l ? "Hide what it skipped" : "Everything it skipped (" + d.skipped + ")"}</button>` : null}${l && l.items ? html`<${WatchSkipped} w=${w} l=${l}/>` : null}`;
}
function WatchSkipped({ w, l }) {
  return html`<div class="sect">Skipped, newest first</div>${l.items.map((s, i) => html`<div key=${i} class="sub">${String(s.when || "")} · ${String(s.who || "someone")} · ${String(s.tag || "")}
    <div class="asked">${String(s.quote || "(the words are no longer kept)")}</div></div>`)}${l.more > 0 ? html`<button class="quiet" data-watch-more=${w.id}>Older (${l.more} more)</button>` : null}
    ${l.older > 0 ? html`<div class="hint">${l.older} older, counted and no longer kept.</div>` : null}`;
}
function WatchView({ w }) {
  const live = w.state === "on" || w.state === "paused";
  const ed = WATCH.edit && WATCH.edit.id === w.id ? WATCH.edit : null;
  const last = WATCH.last && WATCH.last.id === w.id ? WATCH.last : null;
  const cs = Array.isArray(w.corrections) ? w.corrections : [];
  return html`<div class="wcard" data-watch=${w.id}><div class="ti">${String(w.group || "")}</div>
    <div class="sub">${String(w.agent_name || w.agent || "")} · ${watchState(w)}</div>
    ${ed ? html`<textarea class="why" data-watch-text=${w.id} maxlength="1000" aria-label="What to tell you" value=${ed.text}></textarea>
      <div class="sacts"><button class="big" data-watch-save=${w.id}>Save</button><button class="quiet" data-watch-cancel="1">Cancel</button></div>`
      : html`<div class="asked">${String(w.instruction || "")}</div>`}
    ${last ? html`<p class=${last.ok ? "saved" : "perr"}>${last.said}</p>` : null}
    ${live && !ed ? html`<div class="sacts">${WATCH.confirm === w.id ? html`<p>Stop watching ${String(w.group || "")}? It ends here; nothing is posted there.</p>
      <button class="big" data-watch-act="stop" data-watch-id=${w.id}>Stop it</button><button class="quiet" data-watch-keep="1">Keep it</button>`
      : html`<button class="quiet" data-watch-act=${w.state === "paused" ? "resume" : "pause"} data-watch-id=${w.id}>${w.state === "paused" ? "Resume" : "Pause"}</button>
      <button class="quiet" data-watch-edit=${w.id}>Edit</button><button class="quiet danger" data-watch-ask=${w.id}>Stop</button>`}</div>` : null}
    ${live ? watchDay(w) : null}
    ${cs.length ? html`<div class="sect">Corrections <span class="c">${String(w.used)} used, ${String(w.kept)} kept</span></div>${cs.map((c) =>
      html`<div key=${c.id} class="item"><div class="body"><div class="ti">${String(c.rule || "")}</div>${c.example ? html`<div class="sub">"${String(c.example)}"</div>` : null}</div>
      ${live ? html`<button class="quiet" data-watch-act="undo" data-watch-id=${w.id} data-correction=${String(c.id)}>Delete</button>` : null}</div>`)}` : null}</div>`;
}
// The section: nothing at all with no watch (no heading, no empty state).
function WatchSection() {
  const ws = watchesOf();
  return ws.length ? html`<div class="sect" data-watching-section="1">Watching <span class="c">${ws.length}</span></div><div>${ws.map((w) => html`<${WatchView} key=${w.id} w=${w}/>`)}</div>` : null;
}
// **Opening Scheduled Jobs** starts the visit afresh; the day's counts are asked
// once for the live watches in it, and again only for one that is live later.
function watchVisit() {
  WATCH_ASKED = new Set();
  WATCH.day = new Map();
  WATCH.lists = new Map();
  WATCH.last = WATCH.edit = WATCH.confirm = null;
}
function askWatchDay() {
  const live = watchesOf().filter((w) => w.state === "on" || w.state === "paused").map((w) => w.id);
  if (!live.some((id) => !WATCH_ASKED.has(id))) return;
  for (const id of live) WATCH_ASKED.add(id);
  WATCH.dayReq = newRequestId();
  send({ v: 1, kind: "watch.day", request: WATCH.dayReq });
}
function watchSend(p, id) {
  p.v = 1;
  p.request = newRequestId();
  p.id = id;
  WATCH.sent.set(id, p.request);
  WATCH.last = null;
  send(p);
}
function wireWatching(list) {
  if (!list.querySelectorAll) return;
  for (const b of list.querySelectorAll("[data-watch-act]")) b.onclick = () => {
    const id = b.dataset.watchId;
    // Sent once: a second tap, before the answer, sends nothing.
    if (WATCH.sent.has(id) && !WATCH.last) return;
    const p = { ...WATCH_ACT[b.dataset.watchAct] };
    if (b.dataset.watchAct === "undo") p.correction = Number(b.dataset.correction);
    WATCH.confirm = null;
    watchSend(p, id);
    render();
  };
  for (const b of list.querySelectorAll("[data-watch-ask]")) b.onclick = () => { WATCH.confirm = b.dataset.watchAsk; render(); };
  for (const b of list.querySelectorAll("[data-watch-keep]")) b.onclick = () => { WATCH.confirm = null; render(); };
  for (const b of list.querySelectorAll("[data-watch-edit]")) b.onclick = () => {
    const w = watchesOf().find((x) => x.id === b.dataset.watchEdit);
    WATCH.edit = w ? { id: w.id, text: String(w.instruction || "") } : null;
    WATCH.last = null;
    render();
  };
  for (const t of list.querySelectorAll("[data-watch-text]")) t.oninput = () => { if (WATCH.edit) WATCH.edit.text = String(t.value); };
  for (const b of list.querySelectorAll("[data-watch-cancel]")) b.onclick = () => { WATCH.edit = null; render(); };
  for (const b of list.querySelectorAll("[data-watch-save]")) b.onclick = () => {
    if (!WATCH.edit) return;
    const id = WATCH.edit.id;
    watchSend({ kind: "watch.change", instruction: WATCH.edit.text }, id);
    render();
  };
  // The full list of what it skipped is asked for on the tap, and the next
  // page on another.
  for (const b of list.querySelectorAll("[data-watch-list]")) b.onclick = () => {
    const id = b.dataset.watchList;
    if (WATCH.lists.has(id)) WATCH.lists.delete(id);
    else WATCH.lists.set(id, { items: null, more: 0, older: 0, req: askSkipped(id, 0) });
    render();
  };
  for (const b of list.querySelectorAll("[data-watch-more]")) b.onclick = () => {
    const id = b.dataset.watchMore;
    const l = WATCH.lists.get(id);
    if (l) l.req = askSkipped(id, l.items.length);
  };
}
function askSkipped(id, from) {
  const request = newRequestId();
  send({ v: 1, kind: "watch.skipped", request, id, from });
  return request;
}
function onWatch(p) {
  if (p.v !== 1 || typeof p.request !== "string") return;
  if (p.kind === "watch.day.result") {
    if (p.request !== WATCH.dayReq || !Array.isArray(p.days)) return;
    WATCH.day = new Map(p.days.filter((d) => d && typeof d.id === "string").map((d) => [d.id, d]));
  } else if (p.kind === "watch.skipped.result") {
    const l = WATCH.lists.get(String(p.id));
    if (!l || l.req !== p.request) return;
    if (!p.ok || !Array.isArray(p.items)) return void WATCH.lists.delete(String(p.id));
    l.items = (p.from ? l.items || [] : []).concat(p.items);
    l.more = Number(p.more) || 0;
    l.older = Number(p.older) || 0;
  } else if (p.kind === "watch.result") {
    const id = String(p.id || "");
    if (WATCH.sent.get(id) !== p.request) return;
    WATCH.last = { id, ok: !!p.ok, said: String(p.said || "") };
    if (p.ok) WATCH.edit = null;
  }
}
