// **New task** (#1075; #1333, option D; Yuki, 2026-10-30): + opens it as a
// sheet over the list, on the keyboard: the title, a note, the values as
// chips, and ↑. A chip's picker takes the keyboard's place, and closes with
// Set. No Cancel: a tap on the list above, a swipe down or Escape closes it.
// **The values' icons**, as shapes Preact draws (`Glyph`): New task's
// chips and a page's values; a file and a link are a result's (#1073).
const ICON_SHAPES = {
  day: [["rect", { x: 4, y: 5, width: 16, height: 15, rx: 2 }], ["path", { d: "M4 10h16M9 3v4M15 3v4" }]],
  time: [["circle", { cx: 12, cy: 12, r: 8 }], ["path", { d: "M12 8v4l3 2" }]],
  repeats: [["path", { d: "M5 12a7 7 0 0 1 12-5l2 2M19 12a7 7 0 0 1-12 5l-2-2" }], ["path", { d: "M19 5v4h-4M5 19v-4h4" }]],
  for: [["circle", { cx: 12, cy: 9, r: 3.5 }], ["path", { d: "M5 20c0-3.5 3-6 7-6s7 2.5 7 6" }]],
  in: [["path", { d: "M5 5h14v10H10l-5 4z" }]],
  file: [["path", { d: "M7 3h7l4 4v14H7z" }], ["path", { d: "M14 3v4h4" }]],
  link: [["path", { d: "M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1" }], ["path", { d: "M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1" }]],
};
function Glyph({ kind, size }) {
  return html`<svg viewBox="0 0 24 24" width=${size} height=${size} aria-hidden="true">${ICON_SHAPES[kind].map(([t, a]) => preact.h(t, a))}</svg>`;
}
const PICK_NAMES = { day: "Day", time: "Time", repeats: "Repeats", for: "For", in: "In" };
// The values a picker changes, copied so that only Set keeps them.
const PICK_FIELDS = ["day", "at", "timed", "repeat", "ending", "forKind", "forId", "forName", "inConv", "inName", "month",
  "wordDay", "dayPicked"];
function freshDraft() {
  return {
    title: "", tags: [], day: "", at: "", timed: false, repeat: null, ending: "never", said: "", note: "",
    forKind: "me", forId: "", forName: "", inConv: "", inName: "", month: "", pick: null, wordDay: false, dayPicked: false,
    dayBefore: "",
  };
}
function openNewTask() {
  // **The caret in the title** (#1333), at the end of a kept draft's: in
  // +'s own tap, so a phone raises its keyboard.
  FOCUS = { sel: "[data-ntitle]", end: true };
  if (KEPT_NEW) {
    NEW = { ...KEPT_NEW, pick: null };
    KEPT_NEW = null;
    PICKED = null;
    render();
    return;
  }
  NEW = freshDraft();
  PICKED = null;
  render();
}
// **Words in a draft** (#1333): what leaving keeps, and × clears.
function hasWords(d) {
  return Boolean(d && (String(d.title || "").trim() || String(d.note || "").trim() || (d.tags || []).length));
}
// **Leaving New task** (#1333, option D; Yuki, 2026-10-30): a tap on the
// list above, a swipe down or Escape. Its words wait for the next +, as
// another icon keeps them (#1105); with none, it just closes.
function leaveNewTask() {
  if (hasWords(NEW)) KEPT_NEW = { ...NEW, pick: null, said: "" };
  closeNewTask();
}
// **×** (#1333): the draft starts over, the caret back in its title.
function clearNewTask() {
  // × on a sheet already closed opens nothing.
  if (!NEW) return;
  NEW = freshDraft();
  PICKED = null;
  WHEN = null;
  FOCUS = { sel: "[data-ntitle]" };
  render();
}
function closeNewTask() {
  // Back to +, whether Add or leaving closed it.
  FOCUS = { sel: "[data-new-task]" };
  NEW = null;
  PICKED = null;
  WHEN = null;
  render();
}
// **What a picker changes** (#1075, #1076): New task's draft, or the open
// page's (`EDIT`), a copy of its row's values.
let EDIT = null;
function pickTarget() {
  return NEW || EDIT;
}
function openPicker(kind) {
  const d = pickTarget();
  d.pick = kind === "in" ? "for" : kind;
  PICKED = JSON.parse(JSON.stringify(Object.fromEntries(PICK_FIELDS.map((k) => [k, d[k]]))));
  PICKED.said = "";
  // Open on the picked day, ignoring any month only browsed to before.
  // With no day, Set alone counts as tapping Today (#2335).
  PICKED.month = "";
  if (d.pick === "day" && !PICKED.day) {
    Object.assign(PICKED, { day: whenToday(), dayPicked: true, wordDay: false });
  }
  // Time opens an hour ahead (#2337). Round the instant to a wheel step
  // before reading the local clock, even across a daylight-saving change.
  if (d.pick === "time" && !(PICKED.timed && PICKED.at)) {
    const now = Date.now();
    const zone = personZone();
    const step = 5 * 60 * 1000;
    const next = Math.round((now + 60 * 60 * 1000) / step) * step;
    const today = ymdIn(zone, now);
    const nextDay = ymdIn(zone, next);
    const { day, wordDay, dayPicked } = PICKED;
    if (nextDay > today && (!day || day === today)) {
      PICKED.overnight = {
        now: hmIn(zone, now),
        tonight: { day, wordDay, dayPicked },
        tomorrow: { day: nextDay, wordDay: false, dayPicked: true },
      };
    }
    setWheelTime(PICKED, hmIn(zone, next));
  }
  // **Repeats is the When sheet's own editor** (2e, as built), run on the
  // copy: `RepeatEditor` and its wiring read and write `WHEN`.
  if (d.pick === "repeats") WHEN = PICKED;
  // Who you can give it to moves: asked each time For opens.
  if (d.pick === "for" || d.pick === "move") askGiving(d === EDIT ? EDIT.id : null);
  FOCUS = { sel: "[data-pick-sheet]" };
  render();
}
// Where the focus goes when a picker closes: on a page, the value it was
// opened from; on New task, the title, which gives the keyboard back
// (#1333).
function backToValue(d) {
  if (d && d.pick) FOCUS = d === EDIT ? { sel: "[data-pvalue]", key: "pvalue", value: d.pick } : { sel: "[data-ntitle]", end: true };
}
// Closed without Set: what was picked is let go.
function dropPicker() {
  const d = pickTarget();
  backToValue(d);
  if (d) d.pick = null;
  if (d === EDIT) EDIT = null;
  PICKED = null;
  WHEN = null;
  render();
}
// **A page's values, changed** (#1076): a copy of the row's day, time and
// repeat, which a picker changes and Set sends as a When.
function openEdit(id, kind) {
  const r = rowById(id);
  if (!r) return;
  if (kind === "move") {
    EDIT = { id, assignment: r.assignment || 0, agents: true };
    GIVING_FOR = null;
    return openPicker(kind);
  }
  const repeat = r.repeat ? JSON.parse(JSON.stringify(r.repeat)) : null;
  const giver = !!r.given;
  EDIT = {
    id, day: (r.due && r.due.day) || "", at: (r.due && r.due.at) || "", timed: !!(r.due && r.due.at), repeat,
    ending: repeat && repeat.until ? "date" : "never", forKind: giver ? "person" : "me", forId: giver ? r.to : "",
    forName: giver ? r.toName || r.to : "", inConv: "", inName: "", month: "", wordDay: false, dayPicked: true, pick: null,
    agents: !!(forChoices(r) || {}).agents,
    people: !!(forChoices(r) || {}).people,
  };
  EDIT.orig = JSON.stringify(editPayload(EDIT));
  EDIT.forOrig = EDIT.forKind + ":" + EDIT.forId;
  openPicker(kind);
}
// What a page's When says: the day -- today for a repeat with none, as the
// When sheet's -- its time, and the repeat.
function editPayload(d) {
  const day = d.day || (d.repeat ? whenToday() : "");
  return { due: day ? { day, ...(d.timed && d.at ? { at: d.at } : {}) } : null, repeat: draftRepeat(d) };
}
// **For, on a page** (#1072, LLD §2): an agent of yours is given it (`hand`);
// a person, or back to its giver, is handed it (`reassign`); Me, on what you
// gave, takes it back. Nothing when nothing changed.
function sendFor() {
  const d = EDIT;
  EDIT = null;
  const r = rowById(d.id);
  if (!r || d.forKind + ":" + d.forId === d.forOrig) return;
  let action = "reassign";
  let to = d.forId;
  if (d.forKind === "agent") action = "hand";
  else if (d.forKind === "me") {
    if (!r.given) return;
    to = myToken();
  }
  sendAct({ type: "act", id: d.id, action, to, self: SELF, note: "" }, { name: d.forName });
}
// Sent once a picker on a page is Set or cleared, and only if it changed
// (the When sheet's M5).
function sendEdit() {
  const d = EDIT;
  EDIT = null;
  const now = editPayload(d);
  if (JSON.stringify(now) === d.orig) return;
  const p = { type: "act", id: d.id, action: "when", due: now.due, repeat: now.repeat };
  if (deviceZone()) p.zone = deviceZone();
  p.self = SELF;
  sendAct(p);
}
// The repeat the draft would send, as the When sheet's (`whenPayload`).
function draftRepeat(d) {
  if (!d.repeat) return null;
  const repeat = { rule: d.repeat.rule };
  if (d.ending === "date" && d.repeat.until) repeat.until = d.repeat.until;
  return repeat;
}
// **New task's values, as chips** (#1333, the mockups): a value's own
// words, or its name, faint; orange for a day a word in the title set; lit
// while its picker is open, saying what Set would keep.
function QChip({ kind, value, hot, whole }) {
  return html`<button class=${!value ? "qc unset" : hot ? "qc hot" : "qc"} data-pick=${kind} aria-label=${value ? PICK_NAMES[kind] + ": " + (whole ||
    value) : null} aria-expanded=${String(NEW.pick === kind)}><${Glyph} kind=${kind} size="15"/>${value ? String(value) : PICK_NAMES[kind]}</button>`;
}
function QValues() {
  const d = NEW.pick && PICKED ? { ...NEW, ...PICKED } : NEW;
  const rep = draftRepeat(d);
  return html`<${QChip} kind="day" value=${d.day ? pageDay(d.day) : ""} hot=${d.wordDay}/><${QChip} kind="time" value=${d.timed && d.at
    ? timeShort(d.at) : ""}/><${QChip} kind="repeats" value=${rep ? repeatShort(rep.rule) : ""} whole=${rep ? repeatSaid(rep) : ""}/><${QChip}
    kind="for" value=${d.forKind === "me" ? "Me" : d.forName}/>${d.forKind === "person" ? html`<${QChip} kind="in" value=${d.inName || "Just us"}/>`
    : null}<button class="qc unset" data-new-hash="1" aria-label="Add a tag">${"# Tag"}</button>`;
}
// **A repeat, short** (#1333, the mockups' "Weekly"), for its chip; the
// chip's label and the Repeats picker say it whole (`repeatSaid`).
function repeatShort(rule) {
  const unit = { daily: ["Daily", "days"], weekly: ["Weekly", "weeks"], monthly: ["Monthly", "months"] }[rule && rule.type];
  if (!unit) return PICK_NAMES.repeats;
  const n = Number(rule.every) || 1;
  return n === 1 ? unit[0] : "Every " + n + " " + unit[1];
}
// **A day word in a title** (#1075, LLD proposed 4): "today", "tomorrow", or
// a weekday, whole or its first three letters, in any case; a weekday is the
// next one after today. A whole word: not part of a longer one, a
// possessive, a hyphenated pair, or a name with a dot ("Monday.com").
const DAY_WORDS = { today: 0, tomorrow: 1 };
const WEEKDAY_WORDS = ["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"];
function dayWordIn(title, today) {
  const t = String(title || "");
  const re = /[A-Za-z]+/g;
  let m;
  while ((m = re.exec(t))) {
    const w = m[0].toLowerCase();
    let day = null;
    if (w in DAY_WORDS) day = addDays(today, DAY_WORDS[w]);
    else {
      const i = WEEKDAY_WORDS.findIndex((k) => k === w || (w.length === 3 && k.startsWith(w)));
      if (i >= 0) day = addDays(today, ((i - weekdayOf(today) + 7) % 7) || 7);
    }
    if (!day) continue;
    const end = m.index + m[0].length;
    if (/[0-9_@'’-]/.test(t.charAt(m.index - 1) || " ") || /^([0-9_@'’-]|\.[A-Za-z0-9])/.test(t.slice(end))) continue;
    return { start: m.index, end, day };
  }
  return null;
}
// What the title says, as typed: a day word sets the day unless one was
// picked by hand, and taking the word out gives back the day held before it
// -- today, for a time or a repeat -- so the line says what Add sends.
function titleTyped(typed) {
  // **A finished `#word` leaves the title for a chip** (#2080).
  const v = liftFinishedTags(NEW, typed);
  NEW.title = v;
  if (NEW.dayPicked) return;
  const w = dayWordIn(v, whenToday());
  if (w) {
    if (!NEW.wordDay) NEW.dayBefore = NEW.day;
    Object.assign(NEW, { day: w.day, wordDay: true });
  } else if (NEW.wordDay) {
    // No day before it, with a time or a repeat set since: today, as Add sends.
    const day = NEW.dayBefore || (NEW.repeat || (NEW.timed && NEW.at) ? whenToday() : "");
    Object.assign(NEW, { day, wordDay: false, dayBefore: "" });
  }
}
// The title as typed, drawn under its field, its day word picked out.
function Mirror() {
  const t = NEW.title;
  const w = NEW.wordDay ? dayWordIn(t, whenToday()) : null;
  // **Its day word and its `#word`s picked out** (#2080).
  const marks = w ? [[w.start, w.end, "dayword"]] : [];
  for (const m of t.matchAll(/(^|\s)(#[A-Za-z][A-Za-z0-9_-]*)/g)) marks.push([m.index + m[1].length, m.index + m[1].length + m[2].length, "tagword"]);
  if (!marks.length) return t;
  marks.sort((a, b) => a[0] - b[0]);
  const out = [];
  let at = 0;
  for (const [s, e, cls] of marks) {
    if (s < at) continue;
    out.push(t.slice(at, s), html`<mark class=${cls}>${t.slice(s, e)}</mark>`);
    at = e;
  }
  out.push(t.slice(at));
  return out;
}
// **The sheet, drawn by Preact** (#1333, option D; mockups
// docs/designs/tasks-app/NewTaskD*.png; #1869 PR 7d): over a scrim, a dialog
// of the title with × to start over, its first note (#1075, board 2a), the
// chips and ↑; under it, the open chip's picker in the keyboard's place,
// keyed by its kind, the sheet inert above it. Repeats is tall. The title
// and the note are the person's fields: drawn again, they keep what's
// typed, its caret and an input method's word in progress.
let CHIP_EDGES = "";
function NewTask() {
  const d = NEW;
  return html`<div class="qscrim" data-new-scrim="1"></div><div class=${d.pick === "repeats" ? "qdock tall" : "qdock"} role="dialog"
    aria-modal="true" aria-label="New task" data-picker=${d.pick || null}><div class="qsheet" inert=${!!d.pick}><div class="grab"
    aria-hidden="true"></div><div class="qtrow"><div class="nfield"><div class="nmirror" aria-hidden="true"><${Mirror}/></div><textarea class="ntitle"
    data-ntitle="1" rows="1" aria-label="What needs doing" placeholder="What needs doing" value=${d.title}></textarea></div><button class="qclear"
    data-new-clear="1" aria-label="Clear this task" hidden=${!hasWords(d)}><span aria-hidden="true">×</span></button></div><textarea class="nnote"
    data-nnote="1" rows="1" placeholder="Add a note" aria-label="Notes" value=${d.note}></textarea><${NewTags}/><div class="qrow"><div class=${"qchips" + CHIP_EDGES}><${QValues}/></div><button
    class=${sendClass()} data-new-add="1" aria-label="Add"><svg viewBox="0 0 24 24" width="19" height="19" aria-hidden="true"><path
    d="M12 19V5M6 11l6-6 6 6"/></svg></button></div>${d.said ? html`<div class="refused">${d.said}</div>` : null}</div>${d.pick ? html`<${Panel}
    key=${d.pick} kind=${d.pick}/>` : null}</div>`;
}
// ↑ is faint with nothing to add, and while a picker waits for Set.
function sendClass() {
  return "qsend" + (NEW.pick || !String(NEW.title).trim() ? " off" : "");
}
// **A chip's picker, in the keyboard's place** (#1333): the page's own
// pickers (`PickBody`) under the sheet, Day with its quick picks first.
function Panel({ kind }) {
  return html`<div class="qpanel" role="group" aria-label=${PICK_NAMES[kind]} tabindex="-1" data-pick-sheet=${kind}>${kind === "day"
    ? html`<${QuickDays} s=${PICKED}/>` : null}<${PickBody} kind=${kind}/><${PFoot} none=${noneOf(kind)}/></div>`;
}
// No date or No time, where a picker clears its value.
function noneOf(kind) {
  return kind === "day" ? "No date · Someday" : kind === "time" ? "No time" : "";
}
// Set, under a picker; and No date or No time, where it clears.
function PFoot({ none }) {
  return html`<div class="pfoot">${none ? html`<button class="nbtn" data-none="1">${none}</button>` : html`<span></span>`}<button class="nbtn solid"
    data-set="1">Set</button></div>`;
}
// **Day's quick picks** (#1333, the mockups): Today, Tomorrow and Next
// week, picked as a day in the month is, and kept with Set.
function QuickDays({ s }) {
  const today = whenToday();
  return html`<div class="qpicks">${[["Today", today], ["Tomorrow", addDays(today, 1)], ["Next week", nextWeekDay(today)]].map(([label, day]) =>
    html`<button class="chip" data-quick-day=${day} aria-pressed=${String(s.day === day)} aria-label=${label + ", " + dayLong(day)}>${label}</button>`)}</div>`;
}
// Next week is the coming Monday: a week on from a Monday.
function nextWeekDay(today) {
  return addDays(today, (8 - weekdayOf(today)) % 7 || 7);
}
// **What Add sends** (#1075, LLD §3): the title, its day word taken out
// (with an "on" before it) when the word set the day; the day, and today for
// a repeat or a time with none, as the When sheet's; the time, this device's
// zone, the repeat; and whom it is for -- one of your agents, or a person
// and where.
function newPayload() {
  const d = NEW;
  let title = d.title;
  const w = d.wordDay ? dayWordIn(title, whenToday()) : null;
  if (w) {
    // "on Friday", but never "on today": that "on" is the title's own.
    const weekday = !(title.slice(w.start, w.end).toLowerCase() in DAY_WORDS);
    const left = (title.slice(0, w.start).replace(weekday ? /\bon\s+$/i : /$^/, "") + title.slice(w.end))
      .replace(/\s+/g, " ").replace(/\s+([.,!?;:])/g, "$1").replace(/^[\s.,!?;:-]+/, "").trim();
    if (left) title = left;
  }
  // **Its tags go after the title as `#word`s**, which the harness lifts
  // (#2080, section 4): New task needs nothing new on the wire.
  const p = { type: "add", title: (title.trim() + tagWords(d)).trim() };
  const day = d.day || (d.repeat || (d.timed && d.at) ? whenToday() : "");
  if (day) {
    p.due = { day, ...(d.timed && d.at ? { at: d.at } : {}) };
    if (deviceZone()) p.zone = deviceZone();
  }
  const repeat = draftRepeat(d);
  if (repeat) p.repeat = repeat;
  const note = String(d.note || "").trim();
  if (note) p.note = note;
  if (d.forKind === "agent") p.agent = d.forId;
  if (d.forKind === "person") {
    p.for = d.forId;
    p.in = d.inConv || "us";
  }
  p.self = SELF;
  return p;
}
// **Add**: sent, and back to the list. The draft is kept until the next
// one: if the harness refuses it, the page opens on it again, saying why.
// `vilago_core::TITLE_MAX`, which `the_card_caps_titles_as_the_harness_does`
// holds this to: a longer title is said here, never sent to be refused.
const TITLE_MAX = 300;
function addNewTask() {
  // A second tap, on a sheet already closed, adds nothing.
  if (!NEW) return;
  const p = newPayload();
  const n = Array.from(p.title).length;
  // Chips alone are no title.
  const words = tagWords(NEW);
  const typed = words && p.title.endsWith(words) ? p.title.slice(0, -words.length) : words ? "" : p.title;
  if (!typed.trim() || n > TITLE_MAX) {
    NEW.said = typed.trim() ? "A task's title is one line of at most " + TITLE_MAX + " characters." : "Write what needs doing.";
    render();
    return;
  }
  if (p.note && noteTooLong(p.note)) {
    NEW.said = "A note is at most " + NOTE_MAX + " characters; this one is " + Array.from(p.note).length + ".";
    render();
    return;
  }
  sendAct(p, { name: NEW.forName, room: NEW.inName });
  SENT_NEW = { draft: { ...NEW, pick: null, said: "" }, title: p.title, at: Date.now() };
  REFUSED.delete("add");
  closeNewTask();
}
// **A picker on a page** (boards 2b-2h): a pop-up from the bottom, closed
// with Set; Day and Time can also be cleared. New task's are in the
// keyboard's place (`Panel`, #1333). Drawn with its page (#1869 PR 7d).
function PagePicker({ kind }) {
  if (kind === "move") return html`<${MovePicker}/>`;
  return html`<${Pop} kind=${kind} name=${PICK_NAMES[kind]}><${PickBody} kind=${kind}/><${PFoot} none=${noneOf(kind)}/><//>`;
}
// Move asks For's question for this assignment. Opening a second time
// after a move cannot reuse the old answer, even with the same holder.
function moveChoices() {
  const g = GIVING_FOR;
  return g && g.id === EDIT.id && g.assignment === EDIT.assignment && Array.isArray(g.agents) ? g.agents : null;
}
function sameAssignment(r) {
  return r && (r.assignment || 0) === EDIT.assignment && canOpenMove(r);
}
function canMove(r) {
  return sameAssignment(r) && (moveChoices() || []).includes(PICKED.forId);
}
function MovePicker() {
  const r = rowById(EDIT.id), name = PICKED.forName, choices = moveChoices();
  const ok = canMove(r);
  if (!sameAssignment(r)) {
    return html`<${Pop} kind="move" name="This task has changed"><button class="nbtn" data-move-cancel="1">Close</button><//>`;
  }
  return html`<${Pop} kind="move" name="Move to…">${choices && choices.length ? html`<${ForList}/>` : html`<div class="hint">${
    choices ? "No other agent can take this task." : "Finding your agents…"}</div>`}${ok ? html`<p class="hint">${
    (r.state === "claimed" ? (r.toName || r.to) + " will stop. " : "") + name + " will get the same task with its notes and files."}</p>${
    GIVING_FOR.noNote ? null : html`<label><span class="lbl">Shared note (optional)</span><textarea class="why" data-move-note="1" rows="2" maxlength=${NOTE_MAX}
    value=${PICKED.note || ""}></textarea></label>`}` : null}<div class="pfoot"><button class="nbtn" data-move-cancel="1">Cancel</button>
    <button class="nbtn solid" data-set="1" disabled=${!ok}>${ok ? "Move to " + name : "Move"}</button></div><//>`;
}
// A pop-up from the bottom, named: a page's picker, or a field's (#1982).
function Pop({ kind, name, children }) {
  return html`<div class="scrim pop" data-pop-scrim="1" data-picker=${kind}><div class=${kind === "repeats" ? "sheet tall" : "sheet"} role="dialog"
    aria-modal="true" aria-label=${name} tabindex="-1" data-pick-sheet=${kind}><div class="grab"></div><h2>${name}</h2>${children}</div></div>`;
}
function PickBody({ kind }) {
  if (kind === "day") return html`<${Cal} s=${PICKED}/>`;
  if (kind === "time") return html`<${Wheels} s=${PICKED}/>`;
  if (kind === "repeats") return html`<${RepeatEditor}/>${PICKED.said ? html`<div class="refused">${PICKED.said}</div>` : null}`;
  return html`<${ForList}/>`;
}
// **Day** (board 2b): a month, Sunday first; today ringed, the pick filled,
// the days before today faint but still a day to pick. `s` is what it picks
// into: the open picker's copy, or a field's (#1982).
function Cal({ s }) {
  const today = whenToday();
  const month = s.month || (s.day || today).slice(0, 7);
  const [y, m] = ymdParts(month + "-01");
  const first = month + "-01";
  const days = new Date(Date.UTC(y, m, 0)).getUTCDate();
  const cells = Array.from({ length: weekdayOf(first) }, () => html`<span></span>`);
  for (let d = 1; d <= days; d++) {
    const ymd = month + "-" + String(d).padStart(2, "0");
    cells.push(html`<button class=${"cday" + (ymd === s.day ? " on" : ymd === today ? " today" : "") + (ymd < today ? " past" : "")}
      data-cal-day=${ymd} aria-pressed=${String(ymd === s.day)} aria-label=${dayLong(ymd)}>${d}</button>`);
  }
  return html`<div class="calhead"><button class="calnav" data-cal-month="-1" aria-label="Last month">‹</button><span>${MONTH_NAMES[m - 1] + " " +
    y}</span><button class="calnav" data-cal-month="1" aria-label="Next month">›</button></div><div class="cal">${["S", "M", "T", "W", "T", "F",
    "S"].map((x) => html`<span class="cwd">${x}</span>`)}${cells}</div>`;
}
const MONTH_NAMES = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October",
  "November", "December"];
// **Time** (board 2c): hours, minutes by five, AM or PM, each column drawing
// its pick with two either side; a tap on one picks it.
function Wheels({ s }) {
  const { h, m, pm } = wheelParts(s);
  const around = (vals, i) => [-2, -1, 0, 1, 2].map((k) => vals[(i + k + vals.length) % vals.length]);
  const hours = Array.from({ length: 12 }, (_, i) => i + 1);
  const mins = Array.from({ length: 12 }, (_, i) => i * 5);
  // Each column named, and the cell in the band -- the time picked -- pressed.
  const named = { h: "Hour", m: "Minute", p: "AM or PM" };
  const col = (key, shown, label) => html`<div class="wcol" role="group" aria-label=${named[key]} data-wcol=${key} tabindex="0">${shown.map((v, k) =>
    v === null ? html`<span class="wcell"></span>` : html`<button class=${"wcell w" + Math.abs(k - 2)} data-wheel=${key + ":" + v}
    aria-pressed=${String(k === 2)}>${label(v)}</button>`)}</div>`;
  return html`<div class="wheels"><div class="wband" aria-hidden="true"></div>${col("h", around(hours, h - 1), String)}${col("m", around(mins, m / 5),
    (v) => String(v).padStart(2, "0"))}${col("p", pm ? [null, "AM", "PM", null, null] : [null, null, "AM", "PM", null], String)}</div>`;
}
// A tap on a time's column: that part of the time, kept in 24 hours.
function pickWheel(key, v, s = PICKED) {
  const [h24, mi] = String(s.at).split(":").map(Number);
  let h = h24;
  let m = mi;
  if (key === "h") h = (Number(v) % 12) + (h24 >= 12 ? 12 : 0);
  if (key === "m") m = Number(v);
  if (key === "p") h = (h24 % 12) + (v === "PM" ? 12 : 0);
  setWheelTime(s, String(h).padStart(2, "0") + ":" + String(m).padStart(2, "0"));
}
// A suggestion after midnight can still be dialled back to tonight (#1070).
// Only a task whose suggested time crossed midnight has these two choices.
function setWheelTime(s, at) {
  s.at = at;
  s.timed = true;
  const o = s.overnight;
  if (o) Object.assign(s, at > o.now ? o.tonight : o.tomorrow);
}
// The time as the three columns hold it: hour 1-12, minute by five, PM.
function wheelParts(s = PICKED) {
  const [h24, mi] = String(s.at).split(":").map(Number);
  return { h: (h24 % 12) || 12, m: Math.floor(mi / 5) * 5, pm: h24 >= 12 };
}
// **The wheels scroll** (#1907; Yuki, 2026-11-22): they look like wheels, so
// a mouse wheel or trackpad over a column, a drag and the arrow keys move it
// as a tap on a cell does. One step is an hour, five minutes, or AM to PM
// and back; hours and minutes go round.
const WHEEL_CELL = 34;
const WHEEL_NOTCH = 40;
const WHEEL_SLOP = 6;
function stepWheel(key, dir, s = PICKED) {
  const { h, m, pm } = wheelParts(s);
  if (key === "h") pickWheel(key, ((h - 1 + dir + 12) % 12) + 1, s);
  else if (key === "m") pickWheel(key, (((m / 5 + dir) % 12) + 12) % 12 * 5, s);
  else if (key === "p") pickWheel(key, pm ? "AM" : "PM", s);
}
// What a wheel event has gathered for a column, in pixels: a trackpad sends
// many small ones, a mouse a notch of a hundred (or a few lines).
let WHEEL_GATHERED = { key: "", sum: 0, at: 0 };
// A drag on a column, kept here: the column is drawn again at each step.
let WHEEL_DRAG = null;
// A drag was just made, so the click that ends it picks nothing.
let WHEEL_DRAGGED = false;
function wheelPixels(e) {
  const dy = Number(e && e.deltaY) || 0;
  const mode = e && e.deltaMode;
  return mode === 1 ? dy * 16 : mode === 2 ? dy * 100 : dy;
}
function wireWheels(list, s, redraw) {
  const cols = Array.from(list.querySelectorAll(".wcol"));
  for (const col of cols) {
    const key = col.dataset && col.dataset.wcol;
    if (!key) continue;
    // **The wheel is the column's**: never the page's behind it.
    col.onwheel = (e) => {
      if (e && e.preventDefault) e.preventDefault();
      const dy = wheelPixels(e);
      if (!dy) return;
      const g = WHEEL_GATHERED;
      const stamp = Number(e && e.timeStamp) || 0;
      if (g.key !== key || Math.sign(g.sum) !== Math.sign(dy) || (stamp && stamp - g.at > 400)) {
        Object.assign(g, { key, sum: 0 });
      }
      g.sum += dy;
      g.at = stamp;
      if (Math.abs(g.sum) < WHEEL_NOTCH) return;
      const dir = g.sum > 0 ? 1 : -1;
      g.sum = 0;
      stepWheel(key, dir, s);
      redraw();
    };
    col.onkeydown = (e) => {
      const dir = e && e.key === "ArrowDown" ? 1 : e && e.key === "ArrowUp" ? -1 : 0;
      if (!dir) return;
      if (e.preventDefault) e.preventDefault();
      // The column is drawn again: the focus goes back to it.
      FOCUS = { sel: "[data-wcol]", key: "wcol", value: key };
      stepWheel(key, dir, s);
      redraw();
    };
    col.onpointerdown = (e) => {
      WHEEL_DRAGGED = false;
      if (!e || e.isPrimary === false || e.button > 0) return;
      WHEEL_DRAG = { key, from: e.clientY, steps: 0, moved: false, id: e.pointerId };
    };
  }
  // The rest of a drag is the list's, which stays when its columns are drawn again.
  const owns = (e) => WHEEL_DRAG && (e.pointerId === undefined || WHEEL_DRAG.id === undefined || e.pointerId === WHEEL_DRAG.id);
  list.onpointermove = (e) => {
    const d = e && owns(e) ? WHEEL_DRAG : null;
    if (!d) return;
    const dy = e.clientY - d.from;
    if (!d.moved) {
      if (Math.abs(dy) < WHEEL_SLOP) return;
      d.moved = true;
      try {
        // From here the moves are this list's wherever the pointer goes.
        list.setPointerCapture(e.pointerId);
      } catch (err) {
        // Without pointer capture the moves still come over the list.
      }
    }
    // Down is the cells above: the earlier times.
    const want = -Math.trunc(dy / WHEEL_CELL);
    if (want === d.steps) return;
    while (d.steps !== want) {
      const dir = want > d.steps ? 1 : -1;
      stepWheel(d.key, dir, s);
      d.steps += dir;
    }
    redraw();
  };
  const end = (e) => {
    if (!WHEEL_DRAG || !owns(e || {})) return;
    WHEEL_DRAGGED = WHEEL_DRAG.moved;
    WHEEL_DRAG = null;
  };
  list.onpointerup = end;
  list.onpointercancel = end;
}
// **Nothing behind New task scrolls while it is open** (#1907): the page is
// locked where it was, and let go there (`html.qopen`, with the sheet's own
// `overscroll-behavior`). A scroll over the calendar or the sheet's other
// panels has nowhere to chain to either.
let PAGE_LOCK = null;
// Whether `render` is about to draw New task: its sheet is Work's alone, on a
// seat card, and the replaced card and a visitor's screen come before it.
function newTaskShows() {
  if (!NEW || !STANDING || OUTDATED || VISITOR_ADDRS.includes(SELF)) return false;
  const sc = screen();
  return sc.tab === "tasks" && !sc.page;
}
function lockPage(on) {
  const root = typeof document !== "undefined" ? document.documentElement : null;
  if (!root || !root.classList) return;
  if (on && !PAGE_LOCK) {
    PAGE_LOCK = { x: window.scrollX || 0, y: window.scrollY || 0 };
    root.classList.add("qopen");
  } else if (!on && PAGE_LOCK) {
    const at = PAGE_LOCK;
    PAGE_LOCK = null;
    root.classList.remove("qopen");
    if (typeof window.scrollTo === "function") window.scrollTo(at.x, at.y);
  }
}
// **For** (board 2h): one list -- you, your agents, the people you can give
// it to -- the pick ticked; a person picked shows where (In).
// One row of a list, the pick ticked: For's, and a field's (#1982).
function FRow({ attr, value, label, on, off }) {
  return html`<button class="frow" ...${{ [attr]: value }} aria-pressed=${String(on)} disabled=${!!off}>${String(label)}${on
    ? html`<span class="ftick" aria-hidden="true">✓</span>` : null}</button>`;
}
function ForList() {
  const row = (key, label, on) => html`<${FRow} attr="data-for-pick" value=${key} label=${label} on=${on}/>`;
  // **On a page** (#1072): this row's own list, and agents only for its holder.
  const page = pickTarget() === EDIT;
  const moving = page && EDIT.pick === "move";
  const own = agentsOf().filter((a) => a && typeof a.agent === "string");
  const agents = moving ? moveChoices().map((agent) => own.find((a) => a.agent === agent) || { agent }) : page && !EDIT.agents ? [] : own;
  const people = page ? (!EDIT.people ? [] : GIVING_FOR && GIVING_FOR.id === EDIT.id ? GIVING_FOR.people : null) : GIVING;
  // In is New task's: a row stays in its chat.
  const who = !page && PICKED.forKind === "person" ? givingPerson(PICKED.forId) : null;
  const chip = (conv, name) => html`<button class="chip" aria-pressed=${String(PICKED.inConv === conv)} data-in-pick=${conv}>${String(name)}</button>`;
  // No People heading over nobody: a gift from a one-to-one goes to no one else.
  return html`<div class="flist" role="group" aria-label="For">${moving ? null : row("me", "Me", PICKED.forKind === "me")}${agents.length
    ? html`<div class="lbl">Your agents</div>${agents.map((a) => row("agent:" + a.agent, a.name || a.agent, PICKED.forKind === "agent" && PICKED.forId === a.agent))}` : null}${
    people === null || people.length ? html`<div class="lbl">People</div>${people === null ? html`<div class="hint">Finding who you can give it to…</div>`
    : people.map((p) => row("person:" + p.id, p.name, PICKED.forKind === "person" && PICKED.forId === p.id))}` : null}</div>${who
    ? html`<div class="lbl">In</div><div class="chips">${(who.rooms || []).map((r) => chip(r.conv, r.name))}${chip("us", "Just us")}</div>` : null}`;
}
function pickFor(key) {
  const [kind, id] = key === "me" ? ["me", ""] : [key.slice(0, key.indexOf(":")), key.slice(key.indexOf(":") + 1)];
  PICKED.forKind = kind;
  PICKED.forId = id;
  PICKED.inConv = "";
  PICKED.inName = "";
  PICKED.forName = "";
  if (kind === "agent") {
    const a = agentsOf().find((x) => x && x.agent === id);
    PICKED.forName = (a && (a.name || a.agent)) || id;
  }
  if (kind === "person") {
    const p = givingPerson(id) || ((GIVING_FOR && GIVING_FOR.people) || []).find((x) => x && x.id === id);
    const room = ((p && p.rooms) || [])[0];
    PICKED.forName = (p && p.name) || id;
    PICKED.inConv = room ? room.conv : "us";
    PICKED.inName = room ? room.name : "Just us";
  }
}
// **Set keeps what was picked** (boards 2b-2h); a repeat or a time with no
// day is today's, as the When sheet's is; a repeat is checked as Save checks
// it there.
function setPicker() {
  const d = pickTarget();
  // A picker closed under the tap -- by a frozen card's screen -- sets nothing.
  if (!d || !d.pick || !PICKED) return;
  const kind = d.pick;
  if (kind === "move") {
    if (canMove(rowById(d.id))) sendAct({ type: "act", id: d.id, action: kind, assignment: d.assignment, to: PICKED.forId,
      self: SELF, note: GIVING_FOR.noNote ? "" : (PICKED.note || "").trim() }, { name: PICKED.forName });
    return dropPicker();
  }
  if (d.pick === "repeats") {
    const rule = PICKED.repeat && PICKED.repeat.rule;
    if (rule && rule.type === "weekly" && !(rule.days || []).length) PICKED.said = "Pick at least one day.";
    else if (rule && rule.on && rule.on.each && !rule.on.each.length) PICKED.said = "Pick at least one day of the month.";
    if (PICKED.said) {
      render();
      return;
    }
  }
  // **Midnight is tomorrow's** (Yuki, 10-16): 12:00 AM on no day, or today,
  // is already past. Set by hand from here: a day word typed after doesn't
  // move it back.
  const today = whenToday();
  if (kind === "time" && PICKED.timed && PICKED.at === "00:00" && (!PICKED.day || PICKED.day === today)) {
    Object.assign(PICKED, { day: addDays(today, 1), wordDay: false, dayPicked: true });
  }
  if (!PICKED.day && (PICKED.repeat || (PICKED.timed && PICKED.at))) PICKED.day = today;
  delete PICKED.said;
  delete PICKED.overnight;
  backToValue(d);
  Object.assign(d, PICKED);
  d.pick = null;
  PICKED = null;
  WHEN = null;
  if (d === EDIT) (kind === "for" ? sendFor() : sendEdit());
  render();
}
// **No date · Someday, and No time**: cleared, and closed. No date clears
// the time and the repeat with it, as the When sheet's does.
function pickNone() {
  const d = pickTarget();
  if (!d || !d.pick) return;
  if (d.pick === "day") {
    Object.assign(d, { day: "", at: "", timed: false, repeat: null, ending: "never", wordDay: false, dayPicked: true });
  }
  if (d.pick === "time") Object.assign(d, { at: "", timed: false });
  backToValue(d);
  d.pick = null;
  PICKED = null;
  WHEN = null;
  if (d === EDIT) sendEdit();
  render();
}
function wireNew(list) {
  if (!list.querySelectorAll) return;
  for (const box of list.querySelectorAll(".ntitle")) {
    box.oninput = () => {
      // One line: a pasted line break is a space in the box too, or the
      // caret drawn over the mirror is a line out of step. Drawn again,
      // the field keeps its caret.
      const typed = String(box.value);
      const v = typed.replace(/\n/g, " ");
      const at = [box.selectionStart, box.selectionEnd];
      titleTyped(v);
      render();
      if (v !== typed) {
        try {
          box.setSelectionRange(at[0], at[1]);
        } catch (e) {
          // A field without a selection keeps the browser's.
        }
      }
    };
    box.onkeydown = (e) => {
      if (e && e.key === "Enter" && !composing(e) && e.preventDefault) e.preventDefault();
    };
  }
  wirePickers(list);
  wireNewTags(list);
  // The note line grows as it's typed in, also where `field-sizing` isn't.
  for (const box of list.querySelectorAll(".nnote")) {
    box.oninput = () => {
      NEW.note = String(box.value);
      fit(box);
      render();
    };
    fit(box);
  }
  for (const b of list.querySelectorAll("[data-new-clear]")) b.onclick = () => clearNewTask();
  for (const b of list.querySelectorAll("[data-new-add]")) b.onclick = () => addNewTask();
  // A tap on the list above: the open picker closes without Set, else the sheet.
  for (const sc of list.querySelectorAll("[data-new-scrim]")) sc.onclick = () => (NEW && NEW.pick ? dropPicker() : leaveNewTask());
  wireSwipe(list);
  wirePop(list);
  lockPage(true);
  watchKeyboard();
  placeDock();
  fadeChips(list);
}
// **A swipe down the sheet closes it** (#1333), as a tap on the list above
// does: past SWIPE_CLOSE pixels, or it springs back. Not from a field,
// whose own drag selects, nor from a button.
const SWIPE_CLOSE = 60;
function wireSwipe(list) {
  for (const s of list.querySelectorAll(".qsheet")) {
    let from = null;
    const back = () => {
      from = null;
      if (s.style) s.style.transform = "";
    };
    s.onpointerdown = (e) => {
      const t = e && e.target;
      const held = t && typeof t.closest === "function" ? t.closest("textarea, button")
        : /^(textarea|button)$/i.test(String((t && t.tagName) || ""));
      if (!NEW || NEW.pick || !e || e.isPrimary === false || held) return;
      from = e.clientY;
      try {
        s.setPointerCapture(e.pointerId);
      } catch (err) {
        // An element without pointer capture still gets the moves over it.
      }
    };
    s.onpointermove = (e) => {
      if (from === null || !s.style) return;
      const dy = Math.max(0, e.clientY - from);
      s.style.transform = dy ? "translateY(" + dy + "px)" : "";
    };
    s.onpointerup = (e) => {
      if (from === null) return;
      const dy = e.clientY - from;
      back();
      if (dy > SWIPE_CLOSE) leaveNewTask();
    };
    s.onpointercancel = back;
  }
}
// **The sheet sits on the keyboard** (#1333): its bottom is the gap the
// keyboard leaves under the visual viewport. iOS's webview keeps its
// layout height and shrinks only the visual viewport; Android's resizes
// itself, and leaves none. Followed as the viewport moves, and the chips'
// fade as its width does (a phone turned).
function placeDock() {
  const root = typeof document !== "undefined" ? document.documentElement : null;
  if (!root || !root.style || typeof root.style.setProperty !== "function") return;
  const vv = typeof window !== "undefined" ? window.visualViewport : null;
  const gap = vv ? window.innerHeight - vv.height - vv.offsetTop : 0;
  root.style.setProperty("--kb", (Number.isFinite(gap) ? Math.max(0, Math.round(gap)) : 0) + "px");
}
function onViewport() {
  placeDock();
  const list = NEW && typeof document !== "undefined" ? document.getElementById("list") : null;
  if (list) fadeChips(list);
}
let KB_WATCHED = false;
function watchKeyboard() {
  if (KB_WATCHED || typeof window === "undefined") return;
  KB_WATCHED = true;
  const vv = window.visualViewport;
  if (typeof window.addEventListener === "function") window.addEventListener("resize", onViewport);
  if (vv && typeof vv.addEventListener === "function") {
    vv.addEventListener("resize", onViewport);
    vv.addEventListener("scroll", onViewport);
  }
}
// **The chips scroll sideways once they don't fit** (#1333): faded at an
// edge with more past it (`CHIP_EDGES`, drawn into its class), and
// scrolled to the chip whose picker is open. The fades are drawn on the
// next paint, never inside the draw that's wiring them (j2's nit on #2006):
// a draw nested in this one took the focus it was to give.
function fadeChips(list) {
  for (const row of list.querySelectorAll(".qchips")) {
    if (typeof row.scrollWidth !== "number") continue;
    const lit = typeof row.querySelector === "function" ? row.querySelector('[aria-expanded="true"]') : null;
    if (lit) {
      const right = lit.offsetLeft + lit.offsetWidth;
      if (right > row.scrollLeft + row.clientWidth) row.scrollLeft = right - row.clientWidth;
      if (lit.offsetLeft < row.scrollLeft) row.scrollLeft = lit.offsetLeft;
    }
    const edges = () => {
      const e = (row.scrollLeft > 1 ? " less" : "") + (row.scrollLeft + row.clientWidth < row.scrollWidth - 1 ? " more" : "");
      if (e !== CHIP_EDGES) {
        CHIP_EDGES = e;
        scheduleRender();
      }
    };
    edges();
    row.onscroll = edges;
  }
}
// **A picker's pop-up** (boards 2b-2h), on New task or a page.
function wirePop(list) {
  for (const b of list.querySelectorAll("[data-move-cancel]")) b.onclick = dropPicker;
  for (const n of list.querySelectorAll("[data-move-note]")) n.oninput = () => { PICKED.note = n.value; };
  for (const b of list.querySelectorAll("[data-set]")) b.onclick = () => setPicker();
  for (const b of list.querySelectorAll("[data-none]")) b.onclick = () => pickNone();
  wireDayTime(list, PICKED, render);
  for (const b of list.querySelectorAll("[data-for-pick]")) b.onclick = () => {
    pickFor(b.dataset.forPick);
    render();
  };
  for (const b of list.querySelectorAll("[data-in-pick]")) b.onclick = () => {
    const p = givingPerson(PICKED.forId);
    const room = ((p && p.rooms) || []).find((r) => r.conv === b.dataset.inPick);
    PICKED.inConv = b.dataset.inPick;
    PICKED.inName = room ? room.name : "Just us";
    render();
  };
  wireRepeat(list);
  for (const sc of list.querySelectorAll("[data-pop-scrim]")) sc.onclick = (e) => {
    if (!e || e.target === sc) dropPicker();
  };
}
// **A day's and a time's taps** (boards 2b and 2c): a quick pick, a day of
// the month, another month, a cell of the wheels or the wheels moved, into
// `s` -- the open picker's copy, or a field's (#1982) -- and drawn again.
function wireDayTime(list, s, redraw) {
  const day = (d, more) => () => {
    Object.assign(s, { day: d, dayPicked: true, wordDay: false }, more);
    redraw();
  };
  for (const b of list.querySelectorAll("[data-quick-day]")) b.onclick = day(b.dataset.quickDay, { month: "" });
  for (const b of list.querySelectorAll("[data-cal-day]")) b.onclick = day(b.dataset.calDay);
  for (const b of list.querySelectorAll("[data-cal-month]")) b.onclick = () => {
    const [y, m] = ymdParts((s.month || (s.day || whenToday()).slice(0, 7)) + "-01");
    s.month = new Date(Date.UTC(y, m - 1 + Number(b.dataset.calMonth), 1)).toISOString().slice(0, 7);
    redraw();
  };
  for (const b of list.querySelectorAll("[data-wheel]")) b.onclick = () => {
    // The click that ends a drag is the drag's (#1907).
    if (WHEEL_DRAGGED) {
      WHEEL_DRAGGED = false;
      return;
    }
    const [key, v] = b.dataset.wheel.split(":");
    pickWheel(key, v, s);
    redraw();
  };
  wireWheels(list, s, redraw);
}
function wirePickers(list) {
  for (const b of list.querySelectorAll("[data-pick]")) b.onclick = () => openPicker(b.dataset.pick);
}
// **A field's own picker** (#1982; Yuki, 24 Nov, on a job's Repeat: the
// phone's plain list, in another font, colour and shape). Every list, day
// and time a form asks for opens New task's -- its rows, its Day with the
// quick picks, its wheels -- in a pop-up over whatever is open, light or
// dark. The field is a button that holds its value and says when it
// changes (`onchange`), as the pull-down or the date or time field it
// replaced did, so what a pick does is as before. One tap opens; one more
// picks a row, and a day or a time is kept with Set, as New task's are.
let FIELD = null;
// Each field drawn, by its id: its kind, name, value and choices, which a
// tap on it opens.
const FIELDS = new Map();
// **A field's button**: "Repeat: Weekly" names it, value and all, as the
// pull-down's label did.
function PickField({ cls, hook, id, kind, name, value, options, shown }) {
  value = String(value ?? "");
  FIELDS.set(id, { kind, name, value, options });
  const o = options && options.find((x) => String(x[0]) === value);
  const said = options ? (o ? o[1] : value) : shown;
  return html`<button class=${cls} ...${hook} data-field=${id} value=${value} aria-haspopup="dialog" aria-expanded=${String(!!FIELD &&
    FIELD.id === id)} aria-label=${name + ": " + said}>${said}</button>`;
}
function fieldEl(id) {
  const list = document.getElementById("list");
  return (list && Array.from(list.querySelectorAll("[data-field]")).find((b) => b.dataset.field === id)) || null;
}
function openField(id) {
  const f = FIELDS.get(id);
  if (!f) return;
  FIELD = { ...f, id, day: f.value, at: f.value, month: "" };
  render();
  FOCUS = { sel: "[data-pick-sheet]" };
  drawField();
}
// **Closed**: a value picked goes to its field as a change, when it is one
// -- a pull-down said none for the choice it had -- and none, from Escape
// or a tap outside, leaves it be. The focus goes back to the field.
function pickField(v) {
  // A second tap, on a picker already closed, picks nothing.
  if (!FIELD) return;
  const id = FIELD.id;
  FIELD = null;
  const b = fieldEl(id);
  if (b && v !== null && String(v) !== String(b.value) && b.onchange) {
    b.value = v;
    b.onchange();
  } else render();
  drawField();
  const n = fieldEl(id);
  if (n && n.focus) n.focus();
}
// **Drawn over the screen by Preact** (`#picker`; #1869 PR 7d), after it:
// each field's tap wired, and the open one's picker, keyed by its field,
// which goes when its field does.
function FieldPop({ f }) {
  return html`<${Pop} kind=${f.kind} name=${f.name}>${f.kind === "list" ? html`<div class="flist">${f.options.map(([v, l, off]) => html`<${FRow}
    attr="data-field-pick" value=${v} label=${l} on=${String(v) === f.value} off=${off}/>`)}</div>` : html`${f.kind === "day"
    ? html`<${QuickDays} s=${f}/><${Cal} s=${f}/>` : html`<${Wheels} s=${f}/>`}<${PFoot} none=""/>`}<//>`;
}
function drawField() {
  const box = document.getElementById("picker");
  const list = document.getElementById("list");
  if (!box || !list || !list.querySelectorAll) return;
  for (const b of list.querySelectorAll("[data-field]")) b.onclick = () => openField(b.dataset.field);
  if (FIELD && !fieldEl(FIELD.id)) FIELD = null;
  const f = FIELD;
  showView(box, f ? html`<${FieldPop} key=${f.id} f=${f}/>` : null);
  if (!f) return;
  for (const b of box.querySelectorAll("[data-field-pick]")) b.onclick = () => pickField(b.dataset.fieldPick);
  for (const b of box.querySelectorAll("[data-set]")) b.onclick = () => pickField(f.kind === "day" ? f.day : f.at);
  for (const sc of box.querySelectorAll("[data-pop-scrim]")) sc.onclick = (e) => {
    if (!e || e.target === sc) pickField(null);
  };
  wireDayTime(box, f, drawField);
  if (FOCUS) focusAfter(box, null);
}

// How many waiting items `waitingHtml` draws.
function waitingCount() {
  return CONFIRMS.filter((c) => c && typeof c.ref === "string" && c.asked).length +
    CREATES.filter((c) => c && typeof c.ref === "string").length;
}

function wireWork(list) {
  if (!list.querySelectorAll) return;
  // A tap on a row opens its sheet -- unless it was on one of the row's own
  // buttons or links, which do their own thing.
  for (const it of list.querySelectorAll("[data-sheet]")) {
    it.onclick = (e) => {
      const t = e && e.target;
      if (t && typeof t.closest === "function" && t.closest("button, a, input, textarea, summary")) return;
      openPage(it.dataset.sheet);
    };
    it.onkeydown = (e) => {
      if (!e || (e.key !== "Enter" && e.key !== " ")) return;
      // The row's own buttons -- its circle -- do their own thing.
      const t = e.target;
      if (t && t !== it && typeof t.closest === "function" && t.closest("button, a, input, textarea, summary")) return;
      openPage(it.dataset.sheet);
    };
  }
  for (const b of list.querySelectorAll("[data-sheet-open]")) b.onclick = () => openPage(b.dataset.sheetOpen);
  // **Seat cards** (#1022 PR 3; #1075): + opens New task.
  for (const b of list.querySelectorAll("[data-new-task]")) b.onclick = () => openNewTask();
  for (const b of list.querySelectorAll("[data-envoy-notes]")) b.onclick = () => send({ type: "envoyNotes", agent: b.dataset.envoyNotes });
  for (const b of list.querySelectorAll("[data-envoy-note]")) b.onclick = () => {
    const k = b.dataset.envoyNote + "/" + b.dataset.note, at = Number(b.dataset.at), held = ENVOY_NOTES.get(k);
    if (held && held.at === at) return;
    ENVOY_AT.set(k, at);
    send({ type: "envoyNote", agent: b.dataset.envoyNote, name: b.dataset.note });
  };
  // **A result opened** (#1022 PR 8): into the chat's reviewer, or the chat.
  for (const b of list.querySelectorAll("[data-open]")) b.onclick = () => {
    const file = Number(b.dataset.file);
    if (!Number.isInteger(file) || file < 0) return;
    send({ type: "open", id: b.dataset.open, file, self: SELF });
    OPENING.add(b.dataset.open + "/" + file);
    render();
  };
  wireFolds(list);
  // **Repeats** (#1022 PR 5; #1075, #1076): the editor in its picker.
  wireRepeat(list);

  for (const b of list.querySelectorAll("[data-more]")) b.onclick = () => {
    const key = b.dataset.more;
    MORE_ASKED.add(key);
    send({ type: "more", list: key, before: b.dataset.before });
    render();
  };
  for (const b of list.querySelectorAll("[data-opens]")) b.onclick = () => go(b.dataset.opens + "~row-" + b.dataset.row);
  for (const b of list.querySelectorAll("[data-go]")) b.onclick = () => go(b.dataset.go);
  // Allow or Don't allow on the row (#840): sent once, and screen A says
  // what came of it.
  for (const b of list.querySelectorAll("[data-approve-row]")) b.onclick = () => {
    const r = ROWS.find((x) => x.id === b.dataset.row);
    if (!r || !r.approval || !r.approval.decide) return;
    decideApproval(approveKey(r.id, r.approval.ref), r.approval.ref, b.dataset.approveRow === "allow", false);
    go("approve-" + r.id);
  };
  for (const b of list.querySelectorAll("[data-act]")) b.onclick = () => {
    const p = actPayload(b.dataset.id, b.dataset.act, b.dataset.to, null);
    // **Later says this device's zone** (#1022 PR 5, PR 4's M1), for a person
    // with none stored: the day it says is the day it is back.
    if (p.action === "later" && deviceZone()) p.zone = deviceZone();
    // **An option tapped is the answer** (#1021).
    const tapped = rowById(p.id);
    if (b.dataset.note) p.note = b.dataset.note;
    // **An offer's answer** (#1022 PR 7): yes or no thanks.
    if (b.dataset.yes) p.yes = b.dataset.yes === "1";
    // Said HERE, before the send: a decision says what was decided, and Can't
    // do it says why. The box appears for it, on the sheet.
    const needs = ACTIONS[p.action];
    if (needs && needs.note && !p.note) {
      const ask = tapped && tapped.kind === "decision"
        ? "Write your answer, then tap " + (question(tapped) ? "Answer" : "Decide") + "."
        : needs.ask;
      PAGE = p.id;
      // To the answer to write, or Back.
      FOCUS = tapped && tapped.kind === "decision" ? { sel: "[data-panswer]", key: "panswer", value: p.id } : { sel: "[data-page-back]" };
      REFUSED.set(p.id, { text: ask, state: tapped ? tapped.state : "", why: tapped && tapped.kind === "decision" ? "answer" : "" });
      render();
      return;
    }
    if (noteTooLong(p.note)) {
      const row = rowById(p.id);
      REFUSED.set(p.id, {
        text: "A note is at most " + NOTE_MAX + " characters; this one is " +
          Array.from(p.note).length + ". Shorten it and tap again.",
        state: row ? row.state : "",
      });
      render();
      return;
    }
    sendAct(p);
  };
}

