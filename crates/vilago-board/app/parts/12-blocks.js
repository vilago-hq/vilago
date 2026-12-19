'use strict';
// ---- The blocks (#1869, PLAN.md §2) ----
//
// **The screens Preact draws are built from these**, with htm's tagged
// templates for markup: no JSX, so no build step. Preact puts every value
// in as text or as an attribute's value, never as markup, so nothing is
// escaped by hand, and nothing here or in a screen hands Preact markup to
// put in as markup (`no_part_names_dangerously_set_inner_html`), nor writes
// markup into the page itself (`no_part_writes_markup`, #1869 step 8).
//
// Each block draws the markup, classes, `data-…` hooks and words the
// string screens drew, so the wiring that finds a button by its hook
// (`wireSetup`) and the tests that read a screen carried over as they were.
const html = htm.bind(preact.h);

// **A disc**: initials or a sign, in a colour its class names.
function Disc({ cls, children }) {
  return html`<span class=${cls ? "disc " + cls : "disc"}>${children}</span>`;
}
// **A button**: its class (`small`, `big`, `quiet`…), its hook as the
// attributes it carries (`{ "data-setup-open": "claude" }`), and its words.
function Button({ cls, hook, disabled, children }) {
  return html`<button class=${cls} ...${hook || {}} disabled=${disabled || null}>${children}</button>`;
}
// **A section's heading**, and what's under it. Today's markup is flat --
// the heading, then its rows -- so it stays flat.
function Section({ title, children }) {
  return html`<div class="sect">${title}</div>${children}`;
}
// **A row**: a disc, a name and a line, then what it does.
// - As a card (`.provrow`), with a button after it, or nothing.
// - As a button that opens a page (`.acctrow` with `hook`), with a chevron.
// `name` is in `.name`; `tag` follows it.
function Row({ disc, discCls, name, tag, line, act, hook }) {
  const main = html`<span class="main"><span class="name">${name}${tag}</span>${
    line !== undefined && line !== null ? html`<span class="line">${line}</span>` : null}</span>`;
  const d = disc !== undefined && disc !== null ? html`<${Disc} cls=${discCls}>${disc}<//>` : null;
  if (hook) {
    return html`<button class="acctrow" ...${hook}>${d}${main}<span class="chev" aria-hidden="true">›</span></button>`;
  }
  return html`<div class="provrow">${d}${main}${act}</div>`;
}
// **A field** (#1869 PR 2): an input with its attributes as the string
// page wrote them, and its value. Preact keeps the same input across a
// redraw and writes its value only when it differs, so what's typed and the
// caret stay where they are with no help.
function Field({ attrs, value }) {
  return html`<input ...${attrs} value=${value}/>`;
}
// **A switch** (#1869 PR 3): `.jsw`'s words and its `.sw` button, on or
// off, with its hook first and anything else it carries (`tail`) after,
// as the string pages wrote them. Its `aria-label` is its words, or `aria`.
function Switch({ label, hook, on, disabled, tail, aria }) {
  return html`<div class="jsw"><span>${label}</span><button class="sw" ...${hook} role="switch" aria-checked=${String(!!on)}
    aria-label=${aria || label} disabled=${disabled || null} ...${tail || {}}></button></div>`;
}
// **One of several, as a row with a radio** (#1869 PR 3): its hook naming
// the value, and a model's colour dot before it (`dot`, PR 5b).
function Choice({ attr, value, on, label, sub, dot }) {
  return html`<button class=${on ? "opt on" : "opt"} ...${{ [attr]: value }} aria-pressed=${String(!!on)}>${dot
    ? html`<span class="dot" style=${"background:" + dot}></span>` : null}<span class="ot">
    <span class="on1">${label}</span>${sub ? html`<span class="sub">${sub}</span>` : null}</span>
    <span class="radio" aria-hidden="true"></span></button>`;
}
// **A flow's page** (#1869 PR 4a): the string flows' `flowHtml`'s markup --
// its back button (to a step, a new agent's step, a Setup step, or a
// page), its name, its step bar, what's on it, and its buttons at the
// foot. `steps` is the bar's words, `cur` the step it's on.
function Flow({ back, label, cur, name, steps, acts, children }) {
  const b = back.step ? { "data-flowstep": back.step } : back.newstep ? { "data-newstep": back.newstep }
    : back.setupstep ? { "data-setupstep": back.setupstep } : { "data-go": back.go };
  return html`<div class="page flow"><button class="back" ...${b}>‹ ${label}</button><div class="flowname">${name}</div>
    <${Steps} cur=${cur} steps=${steps}/>${children}<div class="fa">${acts}</div></div>`;
}
// `stepsHtml`'s: each step done, on, or to come.
function Steps({ cur, steps }) {
  return html`<ol class="steps" aria-label="Steps">${steps.map((l, i) => html`<li class=${i < cur ? "done" : i === cur ? "on" : ""}>
    <span class="sn">${i < cur ? html`<${Tick}/>` : String(i + 1)}</span><span class="sl">${l}</span></li>`)}</ol>`;
}
// A tick.
function Tick() {
  return html`<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4"
    stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M5 12l5 5 9-10"/></svg>`;
}
// Waiting, done, or not.
function Wait({ title, text, cap }) {
  return html`<div class="wait"><div class="ring" aria-hidden="true"></div><div class="big2">${title}</div>
    <p class="lead">${text}</p>${cap ? html`<div class="hint">${cap}</div>` : null}</div>`;
}
function Ok({ title, text }) {
  return html`<div class="wait"><div class="okbig"><${Tick}/></div><div class="big2">${title}</div><p class="lead">${text}</p></div>`;
}
function Bad({ title, text, note }) {
  return html`<div class="wait"><div class="badbig" aria-hidden="true">!</div><div class="big2">${title}</div>
    <p class="lead">${text}</p>${note ? html`<div class="hint">${note}</div>` : null}</div>`;
}
// How to leave, under a flow that's done.
function CloseLine() {
  return html`<p class="closeline">${CLOSE_TEXT}</p>`;
}
// **A page of a flow with no steps to walk**: back to `back`, its name, and
// what's on it, as `flowHtml` drew one, its empty step bar
// included, so the page sits where it did.
function Page({ back, label, name, children }) {
  return html`<div class="page flow"><button class="back" data-go=${back}>‹ ${label}</button>
    <div class="flowname">${name}</div><ol class="steps" aria-label="Steps"></ol>${children}<div class="fa"></div></div>`;
}
// **The Vilago mark** (vilago-branding's `logo/vilago-mark.svg`, shape for
// shape, as the Ideas tab wears it): Terracotta houses and Window glow
// windows (`.vmark`), in light and dark. `gap` is its mask's id, its own
// for each place the mark sits.
function Mark({ cls, gap }) {
  const front = ["9,90 9,60 27.5,43 46,60 46,90", "52,90 52,62 71.5,45 91,62 91,90"];
  return html`<svg class=${cls ? "vmark " + cls : "vmark"} viewBox="0 0 100 100" aria-hidden="true"><defs>
    <mask id=${gap} maskUnits="userSpaceOnUse" x="0" y="0" width="100" height="100">
    <rect width="100" height="100" fill="white"/>
    ${front.map((p) => html`<polygon points=${p} fill="black" stroke="black" stroke-width="13" stroke-linejoin="round"/>`)}
    </mask></defs><g class="vmh" stroke-width="3" stroke-linejoin="round"><g mask=${"url(#" + gap + ")"}>
    <polygon points="20,62 20,30 35,13 50,30 50,62"/><polygon points="54,62 54,34 68,19 82,34 82,62"/></g>
    ${front.map((p) => html`<polygon points=${p}/>`)}</g>
    <rect class="vmw" x="30" y="27" width="9" height="9" rx="1.2"/><rect class="vmw" x="63" y="31" width="8" height="8" rx="1.2"/>
    <rect class="vmw" x="22" y="68" width="11" height="11" rx="1.2"/><rect class="vmw" x="66.5" y="70" width="11.0" height="11" rx="1.2"/>
    </svg>`;
}

// **A box Preact draws into** (PLAN.md §4) is emptied once, then only
// Preact changes it. One that also takes plain text -- the heading, as
// text or with the mark -- is let go first (`leaveView`), so Preact's next
// draw starts afresh rather than from nodes the text replaced.
const VIEWS = new Set();
function showView(box, vnode) {
  if (!VIEWS.has(box)) {
    box.textContent = "";
    VIEWS.add(box);
  }
  preact.render(vnode, box);
}
function leaveView(box) {
  if (!box || !VIEWS.has(box)) return;
  preact.render(null, box);
  VIEWS.delete(box);
}
