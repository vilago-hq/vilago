// **The repeat** (#1022 PR 5): each pick writes WHEN -- Repeats' copy, on
// New task or a page (#1075, #1076) -- and redraws.
function wireRepeat(list) {
  const repRule = () => WHEN && WHEN.repeat && WHEN.repeat.rule;
  for (const el of list.querySelectorAll(".reptype")) el.onchange = () => {
    const until = WHEN.repeat && WHEN.repeat.until;
    WHEN.repeat = el.value === "never" ? null : { rule: repDefault(el.value, WHEN.day || whenToday()) };
    if (WHEN.repeat && until) WHEN.repeat.until = until;
    render();
  };
  // Every: the rule takes what's typed as it's typed, from 1 to 99, with
  // no redraw; a change clamps it and lets the typing go (`EVERY_TYPED`).
  for (const el of list.querySelectorAll(".repevery")) {
    el.oninput = () => {
      const r = repRule();
      if (!r) return;
      const v = String(el.value);
      EVERY_TYPED.set(r, v);
      const n = Number(v);
      if (Number.isInteger(n) && n >= 1 && n <= 99) r.every = n;
    };
    el.onchange = () => {
      const r = repRule();
      if (r) {
        r.every = Math.max(1, Math.min(99, Math.floor(Number(el.value)) || 1));
        EVERY_TYPED.delete(r);
      }
      render();
    };
  }
  for (const b of list.querySelectorAll("[data-rep-day]")) b.onclick = () => {
    const r = repRule();
    if (!r) return;
    const k = b.dataset.repDay;
    r.days = r.days.includes(k) ? r.days.filter((x) => x !== k) : DAY_KEYS.filter((x) => x === k || r.days.includes(x));
    render();
  };
  for (const b of list.querySelectorAll("[data-rep-mode]")) b.onclick = () => {
    const r = repRule();
    if (!r) return;
    const day = WHEN.day || whenToday();
    r.on = b.dataset.repMode === "the" ? { the: { nth: nthOf(day), what: { day: dayKeyOf(day) } } } : { each: [ymdParts(day)[2]] };
    render();
  };
  for (const b of list.querySelectorAll("[data-rep-date]")) b.onclick = () => {
    const r = repRule();
    if (!r || !r.on || !r.on.each) return;
    const n = Number(b.dataset.repDate);
    r.on.each = r.on.each.includes(n) ? r.on.each.filter((x) => x !== n) : r.on.each.concat([n]).sort((x, y) => x - y);
    render();
  };
  for (const el of list.querySelectorAll(".repnth")) el.onchange = () => {
    const r = repRule();
    if (r && r.on && r.on.the) r.on.the.nth = el.value;
    render();
  };
  for (const el of list.querySelectorAll(".repwhat")) el.onchange = () => {
    const r = repRule();
    if (r && r.on && r.on.the) r.on.the.what = repWhatOf(el.value);
    render();
  };
  for (const b of list.querySelectorAll("[data-rep-end]")) b.onclick = () => {
    WHEN.ending = b.dataset.repEnd;
    if (WHEN.ending === "never" && WHEN.repeat) delete WHEN.repeat.until;
    render();
  };
  for (const el of list.querySelectorAll(".repuntil")) el.onchange = () => {
    if (WHEN.repeat) WHEN.repeat.until = el.value;
    render();
  };
}

// **The repeat's rule, drawn by Preact** (#1869 PR 6a): a task's repeat
// editor's (`RepeatEditor`, PR 7d) and a job's; `wireRepeat` wires both. Its
// fields' ids start with `pre`, the job editor's "job-", so none is the task
// editor's too (j2's nit on #1983).
//
// **What's typed in Every is the person's** (j2's review of #2006): kept
// by its rule, apart from it -- the rule is what's sent -- and drawn as
// the field's value while it's typed, so a draw as facts arrive never puts
// the rule's number back. A string, as the field's own value is, so Preact
// doesn't write it on every draw. A rule opened again is a new copy, with
// nothing typed.
const EVERY_TYPED = new WeakMap();
function RepeatRule({ rule, pre = "" }) {
  const unit = { daily: ["day", "days"], weekly: ["week", "weeks"], monthly: ["month", "months"] }[rule.type];
  const the = !!(rule.on && rule.on.the);
  const each = (rule.on && rule.on.each) || [];
  const t = the ? rule.on.the : null;
  return html`<div class="reprow">Every <input type="number" class="repevery" min="1" max="99" aria-label="Every"
    value=${EVERY_TYPED.has(rule) ? EVERY_TYPED.get(rule) : String(rule.every)}/>
    ${" " + (rule.every === 1 ? unit[0] : unit[1])}</div>${rule.type === "weekly" ? html`<div class="repdays">${DAY_KEYS.map((k, i) =>
    html`<button class="dy" data-rep-day=${k} aria-pressed=${String((rule.days || []).includes(k))} aria-label=${DAY_LONG[i]}>${DAY_SHORT[i][0]}</button>`)}</div>`
    : null}${rule.type === "monthly" ? html`<div class="seg2" role="group" aria-label="Monthly on"><button data-rep-mode="each" aria-pressed=${String(!the)}>Each</button>
    <button data-rep-mode="the" aria-pressed=${String(the)}>On the…</button></div>${!the ? html`<div class="repgrid">${Array.from({ length: 31 }, (_, i) => i + 1).map((n) =>
    html`<button class="dt" data-rep-date=${n} aria-pressed=${String(each.includes(n))}>${n}</button>`)}</div>` : html`<div class="reprow">
    <${PickField} cls="repnth" id=${pre + "repnth"} kind="list" name="Which" value=${t.nth} options=${REP_NTH}/>
    <${PickField} cls="repwhat" id=${pre + "repwhat"} kind="list" name="Day" value=${repWhatKey(t.what)} options=${REP_WHAT}/></div>`}` : null}`;
}

// **Escape closes the sheet**, as a dialog does.
if (typeof addEventListener === "function") {
  addEventListener("keydown", (e) => {
    // An input method's Escape cancels its word, not the page.
    if (!e || e.key !== "Escape" || composing(e)) return;
    // A field's picker first: it is over everything else (#1982).
    if (FIELD) pickField(null);
    else if (pickTarget() && pickTarget().pick) dropPicker();
    // ⋯'s menu first, then its page (#1070 polish).
    else if (PAGE && PMENU) {
      PMENU = null;
      FOCUS = { sel: "[data-page-menu]" };
      render();
    } else if (PAGE) closePage();
    // New task closes as a tap on the list above does, its words kept
    // (#1333; Yuki, 10-30). It let them go before, as Cancel did (10-16).
    else if (NEW) leaveNewTask();
    // A job's editor goes back to its sheet, as Cancel does (#1045).
    else if (SCHED_EDIT) {
      SCHED_EDIT = null;
      render();
    }
  });
}

// **Which screen the hash names** (#802; §A of
// docs/designs/2026-10-04-tasks-app.md): `#agents`, `#agent-<agent>` or
// `#agent-<agent>-job` on a seat card. Anything else -- a row's `#row-<id>`,
// no hash, a hash this version does not know, or any hash on a card that is
// nobody's seat -- is the Tasks tab.
function screen() {
  if (!ownChat()) return { tab: "tasks" };
  // A flow begun from a task row says which (#804): `#new-agent~row-t5`.
  const [h, from] = fragment().split("~");
  const row = from && /^row-([A-Za-z0-9]{1,32})$/.test(from) ? from.slice(4) : null;
  // A new agent an agent proposed (#840): `#new-agent~create-<seq>`.
  const create = from && /^create-(\d{1,12})$/.test(from) ? "provision:" + from.slice(7) : null;
  if (h === "new-agent") return { tab: "agents", page: "new", row, create };
  // A request, from its line or its row (#840): screen A, or the Confirm
  // screen for what the person asked for in this chat.
  if (/^approve-[A-Za-z0-9]{1,32}$/.test(h)) return { tab: "tasks", page: "approve", row: h.slice(8) };
  // **What's left for a tag** (#2080), on a seat card.
  const left = /^left-([a-z][a-z0-9_-]{0,31})$/.exec(h);
  if (left) return { tab: "tasks", page: "left", tag: left[1] };
  const conf = /^confirm-(installs|edits|actions|invites|joins|asks)-(\d{1,12})$/.exec(h);
  if (conf) return { tab: "tasks", page: "confirm", ref: conf[1] + ":" + conf[2] };
  // **Setup's screens** (#1623): one registry, in its order, so the first
  // match wins as these did. A flow keeps the row it was opened from.
  const setup = setupScreenOf(h);
  if (setup) {
    const { screen, ...rest } = setup;
    // A provider link can precede the settings that decide Add or Replace.
    if (!ACS.facts && rest.page === "flow") return { tab: "setup" };
    // Only a flow carries the row it was opened from, as before.
    return rest.page === "flow" ? { tab: "setup", row, ...rest } : { tab: "setup", ...rest };
  }
  if (h === "agents") return { tab: "agents" };
  if (h === "work") return { tab: "tasks" };
  if (h === "jobs") return { tab: "jobs" };
  // #2158: Watching was a tab of its own; an old link lands on its section of Scheduled Jobs.
  if (h === "watching") return { tab: "jobs", section: "watching" };
  if (h === "ideas") return { tab: "ideas" };
  let m = /^agent-(.+)-(job|soul|effort|model|icon|remove)$/.exec(h);
  if (m) return { tab: "agents", agent: m[1], page: m[2] };
  m = /^agent-(.+)$/.exec(h);
  if (m) return { tab: "agents", agent: m[1] };
  return { tab: "tasks" };
}


// **Go to a screen**: the hash is set, so the chat client's back and a
// reopened app land where the person was, and the screen is drawn.
function go(h) {
  if (typeof location !== "undefined") location.hash = "#" + h;
  render();
}

// **The Scheduled Jobs tab** (#965; docs/designs/2026-10-10-board-lld.md §13):
// the person's own jobs, from the seat's `agentconfig.facts` (`jobs`), and
// Delete, after a confirm. Deleting stops future runs; a run already going
// finishes. The harness answers `schedule.result`.
let SCHED_SHEET = null;
let SCHED_CONFIRM = false;
// Job id to the request its Delete sent, and request to what came of it.
const SCHED_SENT = new Map();
const SCHED_SAID = new Map();
// The last delete that went through, said at the top of the tab.
let SCHED_DONE = "";
function schedJobs() {
  return AGENTS && Array.isArray(AGENTS.jobs) ? AGENTS.jobs.filter((j) => j && typeof j.id === "string") : [];
}
const DAY_NAMES = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
function two(n) {
  return (n < 10 ? "0" : "") + n;
}
// **When a job next runs, on this phone's clock**, or on `zone`'s (#1045,
// the person's, which their jobs run on): "today 17:00", "tomorrow 7:40",
// "Fri 17:00", or the date when it is further off.
function nextWords(sec, nowMs, zone) {
  if (zone) {
    const day = ymdIn(zone, sec * 1000);
    const diff = daysBetween(ymdIn(zone, nowMs), day);
    const [h, m] = hmIn(zone, sec * 1000).split(":");
    const t = Number(h) + ":" + m;
    if (diff === 0) return "today " + t;
    if (diff === 1) return "tomorrow " + t;
    if (diff > 1 && diff < 7) return DAY_NAMES[weekdayOf(day)] + " " + t;
    return day + " " + t;
  }
  const d = new Date(sec * 1000);
  const now = new Date(nowMs);
  const day = (x) => new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime();
  const diff = Math.round((day(d) - day(now)) / 86400000);
  const t = d.getHours() + ":" + two(d.getMinutes());
  if (diff === 0) return "today " + t;
  if (diff === 1) return "tomorrow " + t;
  if (diff > 1 && diff < 7) return DAY_NAMES[d.getDay()] + " " + t;
  return d.getFullYear() + "-" + two(d.getMonth() + 1) + "-" + two(d.getDate()) + " " + t;
}
// **Which clock a person's jobs are on** (#1045): "Pacific (Los Angeles)",
// from their zone's own name; the phone's when the harness holds none.
function zoneSaid(zone) {
  const city = String(zone).split("/").pop().replace(/_/g, " ");
  let name = "";
  try {
    const p = Intl.DateTimeFormat("en-US", { timeZone: zone, timeZoneName: "longGeneric" }).formatToParts(Date.now())
      .find((x) => x.type === "timeZoneName");
    name = p ? String(p.value).replace(/ Time$/, "") : "";
  } catch (e) {
    name = "";
  }
  return name && !/^GMT/.test(name) ? name + " (" + city + ")" : city;
}
function jobsClock() {
  return ZONE_KNOWN && ZONE_KNOWN.zone ? "Times are " + zoneSaid(ZONE_KNOWN.zone) + "." : "Times are this phone's.";
}
function jobsZone() {
  return ZONE_KNOWN && ZONE_KNOWN.zone ? ZONE_KNOWN.zone : null;
}
// **Until when, on this phone's clock** (#957 PR 2): `nextWords` without
// "today", for a hold -- "15:15", "tomorrow 7:40", "Fri 17:00".
function untilWords(sec, nowMs) {
  return nextWords(sec, nowMs).replace(/^today /, "");
}
// **What a provider's hold or refusal says** (#957 PR 2), or "".
function holdWords(p) {
  const h = p && p.held, r = p && p.refused;
  if (h && h.why === "limit") return "At its usage limit until " + untilWords(h.until, Date.now());
  if (h && h.why === "rate") return "Rate limited · trying again at " + untilWords(h.until, Date.now());
  if (r && r.why === "credits") {
    const at = r.service === "OpenRouter" ? "openrouter.ai" : r.service === "Ollama Cloud" ? "ollama.com" : "";
    return "No credits left" + (at ? " · add some at " + at : "");
  }
  if (r && r.why === "model") return r.model ? "Model " + r.model + " isn't available" : "Its model isn't available";
  return "";
}
// The agent a job runs on, by its name as the facts give it ("Unu - j1",
// #1300), or as the job names it.
function schedAgent(j) {
  const a = j.agent ? agentsOf().find((x) => x && x.agent === j.agent) : null;
  return a && a.name ? String(a.name) : j.agent ? String(j.agent) : "";
}
// Where a job posts: its group, or the person's chat with its agent.
function schedWhere(j) {
  return j.group ? String(j.group) : j.agent ? "your chat with " + schedAgent(j) : "a group";
}
// One line: who runs it, when, and the next run. Calling is what a job says
// it does, not a switch (#1045; Yuki, 2026-10-13).
function schedLine(j) {
  const parts = [j.agent ? schedAgent(j) : "in " + schedWhere(j), String(j.when || "")];
  if (typeof j.next === "number") parts.push("next " + nextWords(j.next, Date.now(), jobsZone()));
  // **A quiet job says so** (#2019, step 3; screen 6a).
  if (j.quiet === true) parts.push("quiet");
  return parts.filter(Boolean).join(" · ");
}
function schedOnce(j) {
  return j.when === "once" || !!(j.timing && j.timing.kind === "once");
}
function schedMark(j) {
  return j.mail === true ? "✉️" : schedOnce(j) ? "⏰" : "🔁";
}
// A job's row, keyed by the job, with the line under its title.
function JobRow({ j, line }) {
  return html`<div class="item" data-sched=${j.id} role="button" tabindex="0"><div class="mk" aria-hidden="true">${schedMark(j)}</div>
    <div class="body"><div class="ti">${String(j.title ?? "")}</div><div class="sub">${line}</div></div></div>`;
}
// **This chat's jobs first, then each of your other chats', under its
// name** (#1909; Yuki, 22 Nov, on the mock: "I like the alternative"). The
// harness marks a job `here` when it runs in this card's chat, and names its
// chat (`chat`): the agent's name for a one-to-one, the group's for a group.
function schedHere(j) {
  return j.here === true;
}
// "With Du - j2", or "In Owl Hours": a one-to-one names its agent, a group
// doesn't.
function schedChat(j) {
  const name = typeof j.chat === "string" && j.chat ? j.chat : j.agent ? schedAgent(j) : j.group ? String(j.group) : "";
  return j.agent ? "With " + name : "In " + (name || "a group");
}
// Which chat a job is in, to put it with the others there.
function schedChatKey(j) {
  return j.agent ? "agent:" + j.agent : "group:" + schedChat(j);
}
// Soonest first; one with no next run after them, as they came.
function schedSoonest(a, b) {
  const at = (j) => (typeof j.next === "number" ? j.next : Infinity);
  return at(a) === at(b) ? 0 : at(a) < at(b) ? -1 : 1;
}
// A row under its chat's name, which it doesn't say again: when, and the
// next run.
function schedOtherLine(j) {
  const parts = [String(j.when || "")];
  if (typeof j.next === "number") parts.push("next " + nextWords(j.next, Date.now(), jobsZone()));
  return parts.filter(Boolean).join(" · ");
}
function Sect({ label, n }) {
  return html`<div class="sect">${label}${typeof n === "number" ? html` <span class="c">${n}</span>` : null}</div>`;
}
// "In this chat", as today's rows, or "None in this chat."; then "In your
// other chats": a list per chat, keyed by the chat, the chat with the
// soonest next run first, and in each the soonest first.
function JobLists({ jobs }) {
  const here = jobs.filter(schedHere);
  const other = jobs.filter((j) => !schedHere(j)).sort(schedSoonest);
  const chats = [];
  for (const j of other) {
    const c = chats.find((x) => x.key === schedChatKey(j));
    if (c) c.jobs.push(j);
    else chats.push({ key: schedChatKey(j), name: schedChat(j), jobs: [j] });
  }
  return html`<${Sect} label="In this chat" n=${here.length}/>${here.length ? html`<div class="list">${here.map((j) =>
    html`<${JobRow} key=${j.id} j=${j} line=${schedLine(j)}/>`)}</div>` : html`<div class="empty">None in this chat.</div>`}
    ${other.length ? html`<${Sect} label="In your other chats" n=${other.length}/>` : null}${chats.map((c) => html`<${preact.Fragment} key=${c.key}>
    <${Sect} label=${c.name}/><div class="list">${c.jobs.map((j) => html`<${JobRow} key=${j.id} j=${j} line=${schedOtherLine(j)}/>`)}</div><//>`)}`;
}
// A row of the sheet's facts, when it has a value.
function Kv({ k, v }) {
  return v ? html`<dt>${k}</dt><dd>${v}</dd>` : null;
}
// **A job's sheet**, keyed by the job: what it does, Edit, and Delete after
// a confirm.
function JobSheet({ j }) {
  const sent = SCHED_SENT.get(j.id);
  const said = sent ? SCHED_SAID.get(sent) : null;
  const title = String(j.title ?? "");
  // **"Turn it off"** for the job Setup's question makes (#2019, step 3;
  // screen 6c): it deletes the job, and says what stops.
  const off = j.replies === true;
  const acts = sent && !said ? html`<${Wait} title=${off ? "Turning it off" : "Deleting"} text=${off ? "The harness turns it off as soon as this arrives." : "The harness deletes it as soon as this arrives."}/>`
    : SCHED_CONFIRM ? (off
      ? html`<div class="confirm"><p>${"Turn off \u201c" + title + "\u201d? " + (schedAgent(j) || "Your agent") + " stops looking at your mail for replies. A run already going finishes."}</p>
      <button class="big danger" data-sched-delete=${j.id}>Turn it off</button><button class="quiet" data-sched-keep="1">Keep it</button></div>`
      : html`<div class="confirm"><p>${"Delete \"" + title + "\"? It won't run again. A run already going finishes."}</p>
      <button class="big danger" data-sched-delete=${j.id}>Delete</button><button class="quiet" data-sched-keep="1">Keep it</button></div>`)
    : html`${said && !said.ok ? html`<p class="refused">${said.said}</p>` : null}<button class="big" data-sched-edit=${j.id}>Edit</button>
      <button class="quiet" data-sched-ask="1">${off ? "Turn it off" : "Delete this job"}</button>`;
  const quiet = j.quiet === true;
  return html`<div class="scrim" data-scrim="1"><div class="sheet" role="dialog" aria-modal="true" aria-label=${title}><div class="grab"></div>
    <div class="state">${schedMark(j) + (quiet ? " Quiet job" : schedOnce(j) ? " One-time job" : " Scheduled job")}</div><h2>${title}</h2>
    <div class="asked">${String(j.prompt ?? "")}</div><dl class="kv"><${Kv} k="Runs" v=${j.agent ? schedAgent(j) : ""}/><${Kv} k=${j.mail ? "Wakes" : "When"}
    v=${String(j.when ?? "") + (j.mail && j.when ? ", every day" : "")}/>
    <${Kv} k="Says" v=${quiet && j.says ? "only when " + String(j.says) : ""}/>
    <${Kv} k="Next" v=${typeof j.next === "number" ? nextWords(j.next, Date.now(), jobsZone()) : ""}/><${Kv} k="Posts to" v=${schedWhere(j)}/></dl>
    <p class="hint">${jobsClock()}</p><div class="sacts">${acts}</div><button class="quiet" data-close-sheet="1">Close</button></div></div>`;
}
// **Editing a job** (#1045; mockups jobs-2 to jobs-5): what it does, and the
// task repeat editor with At, Hourly and a one-time day, opened on the
// timing the facts carry. WHEN holds the rule, as for a task, so its days
// and its months are the task editor's own. `job` is the job as it was
// opened, so the editor stays with what was typed if the job goes.
let SCHED_EDIT = null;
const JOB_TIMES_MAX = 6;
const JOB_KINDS = [["once", "Doesn't repeat"], ["daily", "Daily"], ["weekly", "Weekly"], ["monthly", "Monthly"], ["hourly", "Hourly"]];
function hmShown(hm) {
  const [h, m] = String(hm).split(":");
  return Number(h) + ":" + m;
}
function schedEditOf(j) {
  const t = j.timing;
  const e = {
    job: j, prompt: String(j.prompt || ""), kind: "cant", times: ["09:00"], every_min: 60, between: null,
    day: whenToday(), at: "09:00", from: whenToday(), ending: "never", until: "",
  };
  WHEN = { day: null, repeat: null, ending: "never" };
  if (t && t.kind === "repeat") {
    e.kind = "repeat";
    e.times = (t.times || []).slice().sort();
    e.from = t.from || e.from;
    WHEN.repeat = { rule: JSON.parse(JSON.stringify(t.repeat.rule)) };
    if (t.repeat.until) [e.ending, e.until] = ["date", t.repeat.until];
  } else if (t && t.kind === "hourly") {
    e.kind = "hourly";
    e.every_min = t.every_min;
    e.between = t.between ? { from: t.between.from, to: t.between.to } : null;
    if (t.until) [e.ending, e.until] = ["date", t.until];
  } else if (t && t.kind === "once") {
    [e.kind, e.day, e.at] = ["once", t.day, t.at];
  }
  return e;
}
// What Save sends as the timing, or null for one the editor can't show.
function schedTiming() {
  const e = SCHED_EDIT;
  const until = e.ending === "date" && e.until ? e.until : null;
  if (e.kind === "repeat") {
    const repeat = { rule: WHEN.repeat.rule };
    if (until) repeat.until = until;
    return { kind: "repeat", repeat, times: e.times.slice(), from: e.from };
  }
  if (e.kind === "hourly") {
    const t = { kind: "hourly", every_min: e.every_min };
    if (e.between) t.between = { from: e.between.from, to: e.between.to };
    if (until) t.until = until;
    return t;
  }
  if (e.kind === "once") return { kind: "once", day: e.day, at: e.at };
  return null;
}
// **A time or a day as a chip**, which opens New task's wheels or Day
// (#1982), and its ×, apart.
function Chip({ shown, kind, id, hook, value, label, x }) {
  return html`<span class="jtime"><${PickField} cls="jopen" hook=${hook} id=${id} kind=${kind} name=${label} value=${value} shown=${shown}/>${x}</span>`;
}
function jobDayShown(ymd) {
  const [y, m, d] = String(ymd).split("-").map(Number);
  return ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][new Date(Date.UTC(y, m - 1, d)).getUTCDay()] + " " + untilSaid(ymd);
}
function JobEnd({ e }) {
  const dated = e.ending === "date";
  return html`<div class="jlbl">End repeat</div><div class="seg2" role="group" aria-label="End repeat"><button data-job-end="never"
    aria-pressed=${String(!dated)}>Never</button><button data-job-end="date" aria-pressed=${String(dated)}>On a date…</button></div>
    ${dated ? html`<div class="jrow"><${Chip} shown=${untilSaid(e.until)} kind="day" id="job-until" hook=${{ "data-job-until": "1" }}
      value=${e.until} label="End repeat on"/></div>` : null}`;
}
function JobRepeat({ j, e }) {
  if (e.kind === "cant") {
    return html`<div class="lbl">Repeat</div><div class="jnote">This job's timing was set in a way the editor can't show: <b>${String(j.when ?? "")}</b>${
      ". You can change what it does and keep it, or pick a new timing, which replaces it."}</div><button class="small pick" data-job-pick="1">Pick a new timing</button>`;
  }
  const kind = e.kind === "repeat" ? WHEN.repeat.rule.type : e.kind;
  const head = html`<div class="lbl">Repeat</div><div class="repsum">${timingSaid(schedTiming())}</div>
    <${PickField} cls="reptype" hook=${{ "data-job-kind": "1" }} id="job-kind" kind="list" name="Repeat" value=${kind} options=${JOB_KINDS}/>`;
  const at = (id, hook, value, label, x) => html`<${Chip} shown=${hmShown(value)} kind="time" id=${id} hook=${hook} value=${value} label=${label} x=${x}/>`;
  if (e.kind === "repeat") {
    const many = e.times.length > 1;
    return html`${head}<${RepeatRule} rule=${WHEN.repeat.rule} pre="job-"/><div class="jlbl">At</div><div class="jtimes">${e.times.map((t, i) =>
      at("job-time:" + i, { "data-job-time": i }, t, "At", many ? html`<button class="x" data-job-time-x=${i} aria-label=${"Remove " + hmShown(t)}>×</button>` : null))}${
      e.times.length < JOB_TIMES_MAX ? html`<button class="jadd" data-job-add="1">+ Add time</button>` : null}</div><${JobEnd} e=${e}/>`;
  }
  if (e.kind === "hourly") {
    const hours = e.every_min % 60 === 0;
    const steps = hours ? Array.from({ length: 23 }, (_, i) => i + 1) : [5, 10, 15, 30];
    const n = hours ? e.every_min / 60 : e.every_min;
    return html`${head}<div class="reprow">Every <${PickField} cls="reptype" hook=${{ "data-job-every": "1" }} id="job-every" kind="list" name="Every"
      value=${n} options=${steps.map((s) => [s, String(s)])}/><${PickField} cls="reptype" hook=${{ "data-job-unit": "1" }} id="job-unit" kind="list"
      name="Unit" value=${hours ? "hours" : "minutes"} options=${[["minutes", "minutes"], ["hours", n === 1 && hours ? "hour" : "hours"]]}/></div>
      <${Switch} label="Only between" hook=${{ "data-job-between": "1" }} on=${e.between}/>${e.between ? html`<div class="jrow">${
      at("job-from", { "data-job-from": "1" }, e.between.from, "From")} and ${at("job-to", { "data-job-to": "1" }, e.between.to, "To")}</div>`
      : null}<${JobEnd} e=${e}/>`;
  }
  return html`${head}<div class="jlbl">On</div><div class="jrow"><${Chip} shown=${jobDayShown(e.day)} kind="day" id="job-day" hook=${{ "data-job-day": "1" }}
    value=${e.day} label="On"/> at ${at("job-at", { "data-job-at": "1" }, e.at, "At")}</div>`;
}
// **The editor**, keyed by its job: what was typed and picked is that job's
// draft (`SCHED_EDIT`), never another's.
function JobEdit({ j }) {
  const e = SCHED_EDIT;
  const sent = SCHED_SENT.get(j.id);
  const said = sent ? SCHED_SAID.get(sent) : null;
  const where = schedWhere(j);
  const title = String(j.title ?? "");
  return html`<div class="scrim" data-scrim="1"><div class="sheet edit" role="dialog" aria-modal="true" aria-label=${"Editing " + title}>
    <div class="grab"></div><div class="state">${(e.kind === "once" ? "⏰" : "🔁") + " Editing a scheduled job"}</div><h2>${title}</h2>
    <div class="jlbl">What it does</div><textarea class="why" data-job-prompt="1" aria-label="What it does" value=${e.prompt}></textarea>
    <${JobRepeat} j=${j} e=${e}/><p class="hint">${jobsClock() + (j.agent ? " Runs: " + schedAgent(j) + " · Posts to " + where +
      ". To change those, ask an agent." : " Posts to " + where + ". To change that, ask an agent.")}</p><div class="sacts">${sent && !said
      ? html`<${Wait} title="Saving" text="The harness saves it as soon as this arrives."/>` : html`${said && !said.ok
      ? html`<p class="refused">${said.said}</p>` : null}<button class="big" data-job-save="1">Save</button><button class="quiet" data-job-cancel="1">Cancel</button>`}
    </div></div></div>`;
}
// "17:00" an hour on from "16:00", not one it already has.
function nextFreeTime(times) {
  let [h, m] = String(times[times.length - 1] || "08:00").split(":").map(Number);
  for (let i = 0; i < 24; i++) {
    h = (h + 1) % 24;
    const t = two(h) + ":" + two(m);
    if (!times.includes(t)) return t;
  }
  return null;
}
function wireSchedEdit(list, j) {
  const e = SCHED_EDIT;
  wireRepeat(list);
  const times = (ts) => Array.from(new Set(ts.filter((t) => /^\d\d:\d\d$/.test(t)))).sort();
  for (const box of list.querySelectorAll("[data-job-prompt]")) box.oninput = () => { e.prompt = String(box.value); };
  for (const el of list.querySelectorAll("[data-job-kind]")) el.onchange = () => {
    const v = el.value;
    if (v === "once") {
      if (e.kind === "repeat") e.at = e.times[0] || e.at;
      e.kind = "once";
    } else if (v === "hourly") {
      e.kind = "hourly";
    } else {
      e.kind = "repeat";
      WHEN.repeat = { rule: repDefault(v, whenToday()) };
      if (!e.times.length) e.times = ["09:00"];
    }
    render();
  };
  for (const el of list.querySelectorAll("[data-job-time]")) el.onchange = () => {
    const ts = e.times.slice();
    ts[Number(el.dataset.jobTime)] = String(el.value);
    e.times = times(ts).length ? times(ts) : e.times;
    render();
  };
  for (const b of list.querySelectorAll("[data-job-time-x]")) b.onclick = (ev) => {
    if (ev && ev.preventDefault) ev.preventDefault();
    if (e.times.length > 1) e.times = e.times.filter((_, i) => i !== Number(b.dataset.jobTimeX));
    render();
  };
  for (const b of list.querySelectorAll("[data-job-add]")) b.onclick = () => {
    const t = e.times.length < JOB_TIMES_MAX ? nextFreeTime(e.times) : null;
    if (t) e.times = times(e.times.concat([t]));
    render();
  };
  for (const b of list.querySelectorAll("[data-job-end]")) b.onclick = () => {
    e.ending = b.dataset.jobEnd;
    // A month from today, to start from.
    if (e.ending === "date" && !e.until) e.until = addDays(whenToday(), 30);
    render();
  };
  for (const el of list.querySelectorAll("[data-job-until]")) el.onchange = () => {
    if (el.value) e.until = String(el.value);
    render();
  };
  for (const el of list.querySelectorAll("[data-job-unit]")) el.onchange = () => {
    e.every_min = el.value === "hours" ? 60 : 30;
    render();
  };
  for (const el of list.querySelectorAll("[data-job-every]")) el.onchange = () => {
    const n = Number(el.value);
    e.every_min = e.every_min % 60 === 0 ? n * 60 : n;
    render();
  };
  for (const b of list.querySelectorAll("[data-job-between]")) b.onclick = () => {
    e.between = e.between ? null : { from: "07:00", to: "22:00" };
    render();
  };
  for (const [sel, k] of [["[data-job-from]", "from"], ["[data-job-to]", "to"]]) {
    for (const el of list.querySelectorAll(sel)) el.onchange = () => {
      if (e.between && el.value) e.between[k] = String(el.value);
      render();
    };
  }
  for (const el of list.querySelectorAll("[data-job-day]")) el.onchange = () => {
    if (el.value) e.day = String(el.value);
    render();
  };
  for (const el of list.querySelectorAll("[data-job-at]")) el.onchange = () => {
    if (el.value) e.at = String(el.value);
    render();
  };
  for (const b of list.querySelectorAll("[data-job-pick]")) b.onclick = () => {
    e.kind = "repeat";
    WHEN.repeat = { rule: repDefault("daily", whenToday()) };
    e.times = ["09:00"];
    e.from = whenToday();
    render();
  };
  for (const b of list.querySelectorAll("[data-job-cancel]")) b.onclick = () => {
    SCHED_EDIT = null;
    render();
  };
  for (const b of list.querySelectorAll("[data-job-save]")) b.onclick = () => {
    // Sent once: a second tap, while the first is answered, sends nothing.
    const was = SCHED_SENT.get(j.id);
    if (was && !SCHED_SAID.has(was)) return;
    const p = { v: 1, kind: "schedule.edit", request: newRequestId(), id: j.id };
    if (e.prompt !== String(j.prompt || "")) p.prompt = e.prompt;
    // Only a timing that changed: the one it opened with keeps its cron.
    const t = schedTiming();
    if (t && JSON.stringify(t) !== JSON.stringify(j.timing)) p.timing = t;
    SCHED_SENT.set(j.id, p.request);
    send(p);
    render();
  };
}
// **The tab, drawn by Preact** (#1869 PR 6a): the lists, and the open
// job's sheet or editor, each keyed by its job. Drawn afresh -- from
// another tab -- it starts with nothing open and nothing said.
let JOBS_SHOWN = false;
function JobsView({ jobs, open }) {
  return html`${SCHED_DONE ? html`<div class="saved">${SCHED_DONE}</div>` : null}${jobs.length ? html`<${JobLists} jobs=${jobs}/>`
    : html`<div class="empty">No scheduled jobs. Ask an agent to set one up, like "every morning at 7, send me the news".</div>`}${
    open && SCHED_EDIT ? html`<${JobEdit} key=${"edit:" + open.id} j=${open}/>` : open ? html`<${JobSheet} key=${"sheet:" + open.id} j=${open}/>` : null}${
    html`<${WatchSection}/>`}`;
}
function renderJobs(sc) {
  heading("Scheduled Jobs");
  showTasksParts(false);
  document.getElementById("foot").textContent = jobsClock() + " Tap a job to change it. To set one up, ask an agent.";
  const list = document.getElementById("list");
  if (!AGENTS) {
    JOBS_SHOWN = false;
    showView(list, html`<div class="empty" key="waiting">${waitingText()}</div>`);
    return;
  }
  if (!JOBS_SHOWN || !VIEWS.has(list)) {
    SCHED_SHEET = null;
    SCHED_DONE = "";
    SCHED_SENT.clear();
    watchVisit();
    WATCH_PLACED = false;
  }
  JOBS_SHOWN = true;
  askWatchDay();
  const jobs = schedJobs();
  // A job being edited stays open, as it was opened, if the facts lose it:
  // what was typed isn't lost, and Save says why it can't be kept.
  const editing = SCHED_EDIT && SCHED_EDIT.job.id === SCHED_SHEET ? SCHED_EDIT.job : null;
  const open = SCHED_SHEET ? jobs.find((j) => j.id === SCHED_SHEET) || editing : null;
  // The editor is its job's: another job's sheet never shows its draft.
  if (!open || !editing) SCHED_EDIT = null;
  if (!open) SCHED_CONFIRM = false;
  showView(list, html`<${JobsView} jobs=${jobs} open=${open}/>`);
  wireJobs(list, open);
  wireWatching(list);
  placeWatching(sc, list);
}
// An old `#watching` link lands at the section, once per visit.
let WATCH_PLACED = false;
function placeWatching(sc, list) {
  if (!sc || sc.section !== "watching") { WATCH_PLACED = false; return; }
  if (WATCH_PLACED || !list.querySelectorAll) return;
  const el = list.querySelectorAll("[data-watching-section]")[0];
  if (!el) return;
  WATCH_PLACED = true;
  // After the new screen's top (#2338).
  placeInView(el, "start");
}
function wireJobs(list, open) {
  if (!list.querySelectorAll) return;
  for (const it of list.querySelectorAll("[data-sched]")) {
    const openIt = () => { SCHED_SHEET = it.dataset.sched; SCHED_CONFIRM = false; SCHED_DONE = ""; render(); };
    it.onclick = openIt;
    it.onkeydown = (e) => { if (e && (e.key === "Enter" || e.key === " ")) openIt(); };
  }
  const close = () => { SCHED_SHEET = null; SCHED_CONFIRM = false; SCHED_EDIT = null; render(); };
  if (open && SCHED_EDIT) wireSchedEdit(list, open);
  for (const b of list.querySelectorAll("[data-sched-edit]")) b.onclick = () => {
    SCHED_EDIT = schedEditOf(open);
    // A refusal said before is the Delete's, not this edit's.
    SCHED_SENT.delete(open.id);
    render();
  };
  for (const b of list.querySelectorAll("[data-close-sheet]")) b.onclick = close;
  // A tap outside an editor leaves it be: what was typed goes only by Cancel.
  for (const sc of list.querySelectorAll("[data-scrim]")) sc.onclick = (e) => { if ((!e || e.target === sc) && !SCHED_EDIT) close(); };
  for (const b of list.querySelectorAll("[data-sched-ask]")) b.onclick = () => { SCHED_CONFIRM = true; render(); };
  for (const b of list.querySelectorAll("[data-sched-keep]")) b.onclick = () => { SCHED_CONFIRM = false; render(); };
  for (const b of list.querySelectorAll("[data-sched-delete]")) b.onclick = () => {
    const id = b.dataset.schedDelete;
    // Sent once: a second tap, while the first is answered, sends nothing.
    const was = SCHED_SENT.get(id);
    if (was && !SCHED_SAID.has(was)) return;
    const p = { v: 1, kind: "schedule.delete", request: newRequestId(), id };
    SCHED_SENT.set(id, p.request);
    SCHED_CONFIRM = false;
    send(p);
    render();
  };
}
function onSchedule(p) {
  if (p.v !== 1 || typeof p.request !== "string") return;
  const id = String(p.id || "");
  if (SCHED_SENT.get(id) !== p.request) return;
  SCHED_SAID.set(p.request, { ok: !!p.ok, said: String(p.said || "") });
  // A delete or a save that went through closes its sheet and says so; a
  // refusal stays on the sheet, beside Delete or above Save.
  if (p.ok) {
    SCHED_DONE = String(p.said || "Deleted.");
    if (SCHED_SHEET === id) {
      SCHED_SHEET = null;
      SCHED_EDIT = null;
    }
  }
}

