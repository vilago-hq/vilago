// ---- Tags on tasks (#2080, #2087; docs/designs/2026-11-29-tags-on-tasks.md, section 4) ----
//
// **A tag belongs to the task** and is seen by whoever sees the task. The card
// draws what the harness sends: a row's `tags`, the facts' `tags` (every tag,
// counted by the harness: `open`, `done`, `chats`), and What's left's answer.
// **The tag bar shows only the tags with `open` above 0** (Yuki's condition):
// the rest are for + Tag's suggestions. The form is the harness's
// (`vilago_core::tag_of`, which `the_tag_form_is_the_harnesss` runs this
// against): a letter, then up to 31 of `a-z`, `0-9`, `_` and `-`, kept in lower
// case; not a task id (`#t123`) and not a number.
const TAGS_MAX = 5;
const TAGS_SHOWN = 2;
// The facts' `tags`, as the harness counted them, most open first.
let TAG_FACTS = [];
// The tag the lists are filtered by, "" for all. One at a time.
let TAGSEL = "";
// What's left, answered, by tag: `{open, done, chats, rows, ended, more}`.
const LEFTS = new Map();
// A tag's current timeout, or null when no answer came.
const LEFT_WAIT = new Map();
const LEFT_WAIT_MS = 15 * 1000;
// + Tag's sheet, `{id, text}`, while it is open.
let TAGSHEET = null;

function tagOf(word) {
  const w = String(word === undefined || word === null ? "" : word).replace(/^#/, "").toLowerCase();
  if (!/^[a-z][a-z0-9_-]{0,31}$/.test(w)) return "";
  return /^t[0-9]+$/.test(w) ? "" : w;
}
// **A title with its tags lifted out**, as the harness lifts them
// (`vilago_core::lift_tags`): each `#word` of the form, at the start or after
// a space, goes, and the spaces close up; a second of one is the same tag, a
// sixth stays; a title that would be left empty keeps its words.
function liftTags(title) {
  const tags = [];
  const kept = [];
  for (const word of String(title).split(" ")) {
    const t = word.startsWith("#") ? tagOf(word) : "";
    if (t && tags.includes(t)) continue;
    if (t && tags.length < TAGS_MAX) { tags.push(t); continue; }
    kept.push(word);
  }
  const rest = kept.join(" ").trim();
  return !tags.length || !rest ? { title: String(title), tags } : { title: rest, tags };
}
function rowTags(r) {
  return r && Array.isArray(r.tags) ? r.tags.filter((t) => typeof t === "string") : [];
}
// The rows of a list that carry the tag the lists are filtered by.
function taggedRows(rows) {
  return TAGSEL ? rows.filter((r) => rowTags(r).includes(TAGSEL)) : rows;
}
// "Show 20 more" is the harness's, by list, and doesn't know a tag: while a
// tag filters, a list shows what the card holds of it.
function counting(n) {
  return TAGSEL ? 0 : n;
}
function tagFactsOf(p) {
  return Array.isArray(p.tags)
    ? p.tags.filter((t) => t && typeof t.tag === "string" && Number.isInteger(t.open) && Number.isInteger(t.done)) : [];
}
function openTags() {
  return TAG_FACTS.filter((t) => t.open > 0);
}
// A row's tag chips: two, then "+1".
function TagChips({ r }) {
  const t = rowTags(r);
  if (!t.length) return null;
  return html`${t.slice(0, TAGS_SHOWN).map((x) => html`<span class="tg" key=${x}>${"#" + x}</span>`)}${t.length > TAGS_SHOWN
    ? html`<span class="tg more">${"+" + (t.length - TAGS_SHOWN)}</span>` : null}`;
}

// **The bar under Mine | Agents | Others**: All, then each tag with an open
// task, the most open first, with how many. A tap filters by it, a second tap
// clears. A filter says how much of its tag is in this list.
function TagBar() {
  const bar = openTags();
  if (TAGSEL && !bar.some((t) => t.tag === TAGSEL)) TAGSEL = "";
  if (!bar.length) return null;
  return html`<div class="tagbar" role="group" aria-label="Tags"><button class=${TAGSEL ? "tgb" : "tgb on"} data-tag-pick=""
    aria-pressed=${String(!TAGSEL)}>All</button>${bar.map((t) => html`<button key=${t.tag} class=${TAGSEL === t.tag ? "tgb on" : "tgb"}
    data-tag-pick=${t.tag} aria-pressed=${String(TAGSEL === t.tag)}>${"#" + t.tag + " "}<b>${t.open}</b></button>`)}</div>${TagLine()}`;
}
function TagLine() {
  if (!TAGSEL) return null;
  const f = TAG_FACTS.find((t) => t.tag === TAGSEL);
  const total = f ? f.open : 0;
  const here = Math.min(total, ROWS.filter((r) => liveRow(r) && rowTags(r).includes(TAGSEL) && (!STANDING || listOf(r) === MODE)).length);
  const where = !STANDING ? "left here" : "of " + total + " left are in " + ({ mine: "Mine", agents: "Agents", others: "Others" }[MODE] || "this list");
  return html`<div class="tagline"><span><b>${"#" + TAGSEL}</b>${" · " + (STANDING ? here + " " : total + " ") + where}</span>${ownChat()
    ? html`<button class="lnk" data-tag-left=${TAGSEL}>What's left ›</button>` : null}</div>`;
}
function wireTagBar(box) {
  if (!box.querySelectorAll) return;
  for (const b of box.querySelectorAll("[data-tag-pick]")) {
    b.onclick = () => {
      const t = b.dataset.tagPick;
      TAGSEL = !t || TAGSEL === t ? "" : t;
      render();
    };
  }
  for (const b of box.querySelectorAll("[data-tag-left]")) b.onclick = () => openLeft(b.dataset.tagLeft);
}
// What a list says when the filter leaves it empty.
function emptyOf(words) {
  return TAGSEL ? "Nothing with #" + TAGSEL + " here." : words;
}

// **What's left for a tag** (seat cards only), a page of its own: asked for
// each time it opens (what's left moves), its answer drawn as it comes.
function openLeft(tag) {
  const t = tagOf(tag);
  if (!t || !ownChat()) return;
  leaveWork();
  askLeft(t);
  go("left-" + t);
}
function askLeft(tag) {
  const lost = () => {
    if (LEFT_WAIT.get(tag) !== lost) return;
    LEFT_WAIT.set(tag, null);
    scheduleRender();
  };
  LEFT_WAIT.set(tag, lost);
  setTimeout(lost, LEFT_WAIT_MS);
  send({ type: "left", tag });
}
// The answer: seat cards only, and live (a replayed one is an old answer; the
// ask comes back too, with no rows, and is no answer). Its rows are the card's
// to open a page of.
function onLeft(p) {
  if (!REPLAYED || !STANDING || !Array.isArray(p.rows)) return;
  const tag = tagOf(p.tag);
  if (!tag) return;
  const rows = p.rows.filter((r) => r && typeof r.id === "string");
  const ended = (Array.isArray(p.ended) ? p.ended : []).filter((r) => r && typeof r.id === "string");
  LEFTS.set(tag, { open: Number(p.open) || 0, done: Number(p.done) || 0, chats: Number(p.chats) || 0, rows, ended, more: p.more === true });
  PAGES.set("left:" + tag, rows.concat(ended));
  LEFT_WAIT.delete(tag);
  MORE_ASKED.delete("left:" + tag);
  scheduleRender();
}
// More of What's left's ended rows, for the "Show 20 more" it sent.
function onLeftPage(p) {
  if (!REPLAYED || !STANDING) return;
  const tag = tagOf(p.tag);
  const d = tag && LEFTS.get(tag);
  if (!d) return;
  for (const r of p.rows || []) if (r && typeof r.id === "string" && !d.ended.some((x) => x.id === r.id)) d.ended.push(r);
  d.more = p.more !== false;
  PAGES.set("left:" + tag, d.rows.concat(d.ended));
  MORE_ASKED.delete("left:" + tag);
  scheduleRender();
}
// Who has a row, for What's left's groups: you, or the agent working it, or
// whoever it is for.
function leftWho(r) {
  if (withLive(r)) return { id: "agent:" + r.with.agent, name: String(r.with.agentName || r.with.agent) };
  if (isTo(r)) return { id: "me", name: "You" };
  return { id: "to:" + r.to, name: String(r.toName || r.to) };
}
function leftGroups(rows) {
  const groups = new Map();
  for (const r of rows) {
    const w = leftWho(r);
    if (!groups.has(w.id)) groups.set(w.id, { id: w.id, name: w.name, rows: [] });
    groups.get(w.id).rows.push(r);
  }
  return Array.from(groups.values()).sort((a, b) => (a.id === "me" ? -1 : b.id === "me" ? 1 : a.name.localeCompare(b.name)));
}
// A row's line under its title here: its day, how it stands, where.
function leftLine(r) {
  if (r.kind === "agent") return agentLine(r);
  const parts = [];
  if (r.due && r.due.day && liveRow(r)) parts.push("due " + dayShort(r.due.day));
  if (withLive(r)) parts.push(withLine(r));
  else if (!isTo(r)) parts.push(happening(r));
  if (r.room) parts.push("in " + r.room);
  return parts.join(" · ");
}
function LeftView({ tag }) {
  const d = LEFTS.get(tag);
  const back = html`<div class="ptop"><button class="back" data-left-back="1">‹ Tasks</button><span class="pkind">Tag</span><span
    class="pslot"></span></div>`;
  if (!d) {
    return html`<div class="tpage">${back}<h1 class="ptitle">${"#" + tag}</h1>${LEFT_WAIT.get(tag) === null
      ? html`<div class="empty">No answer came.<button class="lnk" data-left-again=${tag}>Try again</button></div>`
      : html`<div class="empty">Looking…</div>`}</div>`;
  }
  const chats = d.chats === 1 ? "1 chat" : d.chats + " chats";
  const groups = leftGroups(d.rows);
  const more = d.more && d.ended.length && !MORE_ASKED.has("left:" + tag);
  return html`<div class="tpage">${back}<h1 class="ptitle">${"#" + tag}</h1><div class="pwho"><b>${d.open + " left"}</b>${" · " + d.done
    + " done" + (d.open ? " · in " + chats : "")}</div>${d.rows.length < d.open ? html`<div class="hint">${"Showing the newest " + d.rows.length + "."}</div>` : null}${
    !d.open ? html`<div class="empty">${"Nothing left for #" + tag + "."}</div>` : null}${groups.map((g) => html`<${ListSect} key=${g.id} label=${g.name}
    n=${g.rows.length}/><${Rows} rows=${g.rows} sect="left"/>`)}${d.ended.length ? html`<details class="donebox" data-fold="leftdone" open=${FOLDS.has("leftdone")}><summary><${ListSect}
    label="Done" n=${d.done}/></summary><${Rows} rows=${d.ended} sect="done"/>${more ? html`<button class="linkbtn more" data-left-more=${tag}
    data-before=${d.ended[d.ended.length - 1].id}>Show 20 more</button>` : null}</details>` : null}</div>`;
}
function renderLeft(sc) {
  // A cold link didn't pass through openLeft. Wait for a live answer.
  const tag = sc.tag;
  if (REPLAYED && !LEFTS.has(tag) && !LEFT_WAIT.has(tag)) askLeft(tag);
  heading("");
  showTasksParts(false);
  document.getElementById("foot").textContent = "Every chat you're in, and what you can see there.";
  const list = document.getElementById("list");
  showView(list, html`<${LeftView} tag=${sc.tag}/>`);
  wireLeft(list, sc.tag);
}
function wireLeft(list, tag) {
  if (!list.querySelectorAll) return;
  for (const b of list.querySelectorAll("[data-left-back]")) b.onclick = () => go("work");
  for (const b of list.querySelectorAll("[data-left-again]")) b.onclick = () => openLeft(b.dataset.leftAgain);
  for (const b of list.querySelectorAll("[data-left-more]")) {
    b.onclick = () => {
      const k = "left:" + tag;
      if (MORE_ASKED.has(k)) return;
      MORE_ASKED.add(k);
      send({ type: "more", list: "left", tag, before: b.dataset.before });
      render();
    };
  }
  wireWork(list);
}

// **A row's Tags line, on its page**: each tag with × to take it off (a tap on
// the tag opens What's left, on a seat card), and + Tag. Read-only where the
// viewer may not tag; nothing where there are none to show and none to add.
// The harness's rule is the note's (`authorize`), so the card's is too.
function canTag(r) {
  return ownChat() && !r.approval && (r.legal || []).includes("note") && actorMayAct(r, "note");
}
function TagsLine({ r }) {
  const tags = rowTags(r);
  const can = canTag(r);
  if (!tags.length && !can) return null;
  return html`<div class="lbl">Tags</div><div class="tagrow">${tags.map((t) => html`<span class="tgx" key=${t}>${ownChat()
    ? html`<button class="tgxl" data-tag-open=${t}>${"#" + t}</button>` : html`<span class="tgxl">${"#" + t}</span>`}${can
    ? html`<button class="tgxx" data-untag=${t} data-id=${r.id} aria-label=${"Remove #" + t}>×</button>` : null}</span>`)}${can && tags.length < TAGS_MAX
    ? html`<button class="tgadd" data-tag-add=${r.id}>+ Tag</button>` : null}</div><div class="hair"></div>`;
}
// What + Tag's sheet says of what is typed.
function tagHint(text, had) {
  const typed = String(text).replace(/^#+/, "").trim();
  if (!typed) return { ok: false, words: "A letter, then letters, numbers, - and _. Capitals don't matter." };
  const t = tagOf(typed);
  if (!t) return { ok: false, words: "Start with a letter, then letters, numbers, - and _ (up to 32)." };
  if (had.includes(t)) return { ok: false, words: "It already has #" + t + "." };
  if (had.length >= TAGS_MAX) return { ok: false, words: "A task has at most " + TAGS_MAX + " tags." };
  const known = TAG_FACTS.find((x) => x.tag === t);
  if (known) return { ok: true, tag: t, words: "#" + t + " is already in use." };
  const near = TAG_FACTS.find((x) => x.tag !== t && !had.includes(x.tag) && (x.tag.startsWith(t) || t.startsWith(x.tag) || oneEditApart(t, x.tag)));
  return { ok: true, tag: t, words: near ? "Did you mean #" + near.tag + "? Tap it below." : "New tag: #" + t };
}
// Two tags one letter changed, added or taken out (the harness's `near_miss`).
function oneEditApart(a, b) {
  if (Math.abs(a.length - b.length) > 1) return false;
  if (a.length === b.length) {
    let n = 0;
    for (let i = 0; i < a.length; i += 1) if (a[i] !== b[i]) n += 1;
    return n === 1;
  }
  const [s, l] = a.length < b.length ? [a, b] : [b, a];
  let i = 0;
  while (i < s.length && s[i] === l[i]) i += 1;
  return s.slice(i) === l.slice(i + 1);
}
// **The tags to pick**: the person's own, from the facts, done-only ones
// included, that the row hasn't, matching what is typed.
function tagChoices(had, typed) {
  const p = String(typed).replace(/^#+/, "").trim().toLowerCase();
  return TAG_FACTS.filter((t) => !had.includes(t.tag) && (!p || t.tag.startsWith(p))).slice(0, 8);
}
function TagSheet({ r }) {
  const s = TAGSHEET;
  const had = rowTags(r);
  const hint = tagHint(s.text, had);
  const picks = tagChoices(had, s.text);
  return html`<div class="qscrim" data-tag-scrim="1"></div><div class="qdock" role="dialog" aria-modal="true" aria-label="Add a tag"><div
    class="qsheet"><div class="grab" aria-hidden="true"></div><div class="lbl">Add a tag</div><div class="tagin"><span class="hash">#</span><${Field}
    attrs=${{ type: "text", "data-tag-text": "1", maxlength: 33, autocomplete: "off", autocapitalize: "off", spellcheck: false, "aria-label": "Tag",
    placeholder: "a word, like parents" }} value=${s.text}/></div><div class="tghint">${hint.words}</div>${picks.length
    ? html`<div class="tagbar wrap">${picks.map((t) => html`<button key=${t.tag} class="tgb" data-tag-pickone=${t.tag}>${"#" + t.tag}${t.open
      ? html` <b>${t.open}</b>` : null}</button>`)}</div>` : null}<button class="pbtn solid wide" data-tag-save=${r.id} disabled=${!hint.ok}>Add tag</button></div></div>`;
}
function openTagSheet(id) {
  TAGSHEET = { id, text: "" };
  FOCUS = { sel: "[data-tag-text]" };
  render();
}
function closeTagSheet() {
  if (!TAGSHEET) return;
  FOCUS = { sel: "[data-tag-add]" };
  TAGSHEET = null;
  render();
}
// A tag added or taken off a row: an act, drawn at once as every act is.
function tagAct(id, action, tag) {
  const r = rowById(id);
  if (!r || !canTag(r)) return;
  const t = tagOf(tag);
  if (!t) return;
  const had = rowTags(r);
  if (action === "tag" && (had.includes(t) || had.length >= TAGS_MAX)) return;
  if (action === "untag" && !had.includes(t)) return;
  sendAct({ type: "act", id, action, tag: t, to: null, self: SELF, note: "" });
}
function wireTags(list) {
  if (!list.querySelectorAll) return;
  for (const b of list.querySelectorAll("[data-tag-open]")) b.onclick = () => openLeft(b.dataset.tagOpen);
  for (const b of list.querySelectorAll("[data-untag]")) b.onclick = () => tagAct(b.dataset.id, "untag", b.dataset.untag);
  for (const b of list.querySelectorAll("[data-tag-add]")) b.onclick = () => openTagSheet(b.dataset.tagAdd);
  for (const b of list.querySelectorAll("[data-tag-scrim]")) b.onclick = () => closeTagSheet();
  for (const b of list.querySelectorAll("[data-tag-pickone]")) b.onclick = () => saveTag(TAGSHEET && TAGSHEET.id, b.dataset.tagPickone);
  for (const b of list.querySelectorAll("[data-tag-save]")) b.onclick = () => saveTag(b.dataset.tagSave, TAGSHEET && TAGSHEET.text);
  for (const box of list.querySelectorAll("[data-tag-text]")) {
    box.oninput = () => {
      if (!TAGSHEET) return;
      TAGSHEET.text = String(box.value);
      render();
    };
    box.onkeydown = (e) => {
      if (!e || composing(e)) return;
      if (e.key === "Enter") {
        if (e.preventDefault) e.preventDefault();
        if (TAGSHEET) saveTag(TAGSHEET.id, TAGSHEET.text);
      } else if (e.key === "Escape") closeTagSheet();
    };
  }
}
function saveTag(id, text) {
  if (!TAGSHEET || !id) return;
  const r = rowById(id);
  if (!r || !tagHint(text, rowTags(r)).ok) return;
  tagAct(id, "tag", text);
  TAGSHEET = null;
  FOCUS = { sel: "[data-tag-add]" };
  render();
}

// **New task's tags**: a finished `#word` (one a space follows) leaves the
// title for a chip; `#par` being typed suggests the person's tags. The title
// is sent with the chips' words after it, and the harness lifts them
// (section 4: New task needs nothing new).
function tagWordAtEnd(title) {
  const m = /(^|\s)#([A-Za-z0-9_-]*)$/.exec(String(title));
  return m ? m[2].toLowerCase() : null;
}
// The tags a title says done: moved to the draft's chips, the title without them.
function liftFinishedTags(draft, v) {
  const words = String(v).split(" ");
  const last = words.pop();
  const kept = [];
  for (const w of words) {
    const tag = w.startsWith("#") ? tagOf(w) : "";
    if (tag && draft.tags.includes(tag)) continue;
    if (tag && draft.tags.length < TAGS_MAX) { draft.tags.push(tag); continue; }
    kept.push(w);
  }
  kept.push(last);
  return kept.join(" ");
}
// The words a draft's chips are sent as, after its title.
function tagWords(d) {
  return (d.tags || []).map((t) => " #" + t).join("");
}
function NewTags() {
  const d = NEW;
  const typing = tagWordAtEnd(d.title);
  if (typing === null && !d.tags.length) return null;
  const picks = typing === null ? [] : TAG_FACTS.filter((t) => !d.tags.includes(t.tag) && t.tag.startsWith(typing)).slice(0, 6);
  const fresh = typing === null ? "" : tagOf(typing);
  const isNew = Boolean(fresh) && !TAG_FACTS.some((t) => t.tag === fresh) && !d.tags.includes(fresh) && d.tags.length < TAGS_MAX;
  return html`<div class="qsugrow"><span class="sl">Tags</span><${NewTagChips}/>${picks.map((t) => html`<button key=${t.tag} class="tgb" data-new-tagpick=${t.tag}>${"#" +
    t.tag}${t.open ? html` <b>${t.open}</b>` : null}</button>`)}${isNew ? html`<button class="tgb" data-new-tagpick=${fresh}>${"Add #" + fresh}</button>`
    : null}${typing !== null && !picks.length && !isNew ? html`<span class="sl">${typing ? "Not a tag yet" : "A word, like parents"}</span>` : null}</div>`;
}
function NewTagChips() {
  return NEW.tags.map((t) => html`<span class="qc tgchip" key=${t}>${"#" + t}<button class="tgxx" data-new-untag=${t} aria-label=${"Remove #" + t}>×</button></span>`);
}
function wireNewTags(list) {
  if (!list.querySelectorAll) return;
  for (const b of list.querySelectorAll("[data-new-untag]")) {
    b.onclick = () => {
      NEW.tags = NEW.tags.filter((t) => t !== b.dataset.newUntag);
      render();
    };
  }
  for (const b of list.querySelectorAll("[data-new-hash]")) {
    b.onclick = () => {
      if (tagWordAtEnd(NEW.title) === null) NEW.title = NEW.title && !/\s$/.test(NEW.title) ? NEW.title + " #" : NEW.title + "#";
      FOCUS = { sel: "[data-ntitle]", end: true };
      render();
    };
  }
  for (const b of list.querySelectorAll("[data-new-tagpick]")) {
    b.onclick = () => {
      const tag = tagOf(b.dataset.newTagpick);
      if (tag && !NEW.tags.includes(tag) && NEW.tags.length < TAGS_MAX) NEW.tags.push(tag);
      NEW.title = NEW.title.replace(/(^|\s)#[A-Za-z0-9_-]*$/, "$1");
      FOCUS = { sel: "[data-ntitle]", end: true };
      render();
    };
  }
}
