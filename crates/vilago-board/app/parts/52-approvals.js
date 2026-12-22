// **Approvals** (#840, docs/approval-wire-format.md). What each decision of
// ours was answered, by request; which screen sent one, so it sends once;
// and the seat's confirmations from the facts.
const APPROVING = new Map();
const APPROVE_SENT = new Map();
// **A reply's edited text** (#2019, the mail reply card): what Save kept, by
// card, with the draft it was made from, so a draft that changed under it (a
// second mail on the thread) is never replaced by an older edit; and the cards
// whose text box is open.
const REPLY_SAVED = new Map();
const REPLY_EDITING = new Set();
// **Which cards' key fields hold enough to store** (#1981), by card: never
// what was typed, which stays in the field.
const PASTE_READY = new Set();
let CONFIRMS = [];
// The new agents this seat's agent proposed, waiting (#840).
let CREATES = [];
// **A request's own buttons** (#840): Allow and Don't allow where the
// harness would take them -- the person's own seat card, while it waits --
// and Details, which opens screen A. Anywhere else, who it waits for; a
// work ask's row already says it waits for its person.
function ApprovalActs({ r }) {
  const a = r.approval;
  if (!STANDING || !a.decide || !a.asked) {
    // Only the seat decides (#840 LLD §4): anywhere else, where to.
    return r.state === "asked" || !LIVE.has(r.state) ? null
      : html`<div class="hint">${"Decide in your chat with " + String(r.fromName || r.from) + " ›"}</div>`;
  }
  // **A key to paste** (#1981): only screen A's sealed field can carry it.
  if (a.asked && a.asked.paste) {
    return html`<div class="acts"><button class="primary" data-go=${"approve-" + r.id}>Paste the key</button><button
      data-approve-row="no" data-row=${r.id}>Don't store</button></div>`;
  }
  // **Allow, once** (#2039): "Allow all for this task" (#1879) and "Always
  // allow" (#1950) went.
  return html`<div class="acts"><button class="primary" data-approve-row="allow" data-row=${r.id}>Allow</button><button
    data-approve-row="no" data-row=${r.id}>Don't allow</button><button
    class="link" data-go=${"approve-" + r.id}>Details</button></div>`;
}
// **What an answer is to** (#1985): a row's request, by its row and the
// request, so a task's next request is its own, with nothing of the last
// one's answer -- on its row, and on screen A.
function approveKey(row, ref) {
  return "approve-" + row + "-" + ref;
}
// **What a screen is about** (#840): an approval row, by `#approve-<row>`, or
// a confirmation, by `#confirm-<store>-<seq>`, from the board or the answer to a link.
function approvalSubject(sc) {
  if (sc.page === "approve") {
    const r = rowById(sc.row);
    const a = r && r.approval;
    return { key: approveKey(sc.row, a ? a.ref : ""), row: r, ref: a ? a.ref : null, asked: a ? a.asked : null,
      decide: !!(a && a.decide && a.asked), confirm: false };
  }
  const c = CONFIRMS.find((x) => x && x.ref === sc.ref) || null;
  return { key: "confirm-" + sc.ref, row: null, ref: sc.ref, asked: c ? c.asked : null, decide: !!(c && c.asked),
    confirm: true };
}
// How many other requests wait on this person here, rows and confirmations.
function moreWaiting(s) {
  return ROWS.filter((r) => r.approval && r.approval.decide && (!s.row || r.id !== s.row.id)).length +
    CONFIRMS.filter((c) => c && c.ref !== s.ref).length;
}
// **Screen A and the Confirm screen, drawn by Preact** (#1869 PR 6b), as
// the string page drew them: back to the row or to Tasks, the screen's name,
// what's on it, and its answers at the foot.
function ApprovalPage({ back, name, acts, children }) {
  return html`<div class="page flow"><button class="back" data-go=${back}>‹ Work</button><div class="flowname">${name}</div>${
    children}<div class="fa">${acts}</div></div>`;
}
// **A Bluesky post's images, under what is asked** (#892 PR 3b): a preview
// is drawn only when it is base64 and no longer than a preview is, so nothing
// else reaches a src; its alt text is always said.
const PREVIEW_B64 = /^[A-Za-z0-9+/]+={0,2}$/;
function AskedImages({ a }) {
  const ims = Array.isArray(a.images) ? a.images.slice(0, 4) : [];
  // Two to a row, as Bluesky shows them, so the answers stay near.
  return ims.length ? html`<div class=${ims.length === 1 ? "asked-imgs one" : "asked-imgs"}>${ims.map((im) => {
    const alt = String((im && im.alt) ?? "");
    const j = im && typeof im.jpeg === "string" ? im.jpeg : "";
    return j.length <= 32768 && PREVIEW_B64.test(j)
      ? html`<figure class="asked-img"><img alt=${alt} src=${"data:image/jpeg;base64," + j}/><figcaption>${alt}</figcaption></figure>`
      : html`<p class="hint">${"Image: " + alt + " (no preview)"}</p>`;
  })}</div>` : null;
}
// **Screen A, and the Confirm screen** (#840, LLD §2): who asks and when,
// what is asked in the harness's own words -- agent text in it is quoted or
// one line -- and one button per answer the harness offers. Then what came
// of it; or, for a request no longer waiting here, that there is nothing to
// decide. Keyed by what it is about (`approvalSubject`), so nothing pressed
// or said on one card is drawn on another.
function ApprovalView({ s }) {
  const back = s.row && ROWS.includes(s.row) && !PAGE ? "row-" + s.row.id : "tasks";
  const rep = s.asked && s.asked.reply && typeof s.asked.reply === "object" ? s.asked.reply : null;
  // What the result screen needs once the facts no longer carry the request.
  const kept = (() => {
    const k = APPROVE_SENT.get(s.key);
    const m = k ? APPROVING.get(k) : null;
    return m && m.reply ? m.reply : null;
  })();
  const who = rep ? String(rep.name || "them") : kept ? kept.name : "";
  const page = (body, acts) => html`<${ApprovalPage} back=${back} name=${rep || kept ? "Reply to " + who : s.confirm ? "Confirm" : "Approve"} acts=${acts}>${body}<//>`;
  const done = html`<button class="big" data-go=${back}>Done</button><${CloseLine}/>`;
  const sent = APPROVE_SENT.get(s.key);
  const said = sent ? APPROVING.get(sent) : null;
  if (said && said.result) {
    const o = said.result.outcome;
    const more = moreWaiting(s);
    if (kept && (o === "allowed" || o === "not allowed")) return page(replyResult(kept, o === "allowed", more), done);
    return page(o === "allowed" || o === "not allowed" ? html`<${Ok} title=${o === "allowed" ? "Allowed" : "Not allowed"}
      text=${said.result.said}/>${more ? html`<p class="hint">${more + " more waiting"}</p>` : null}`
      : html`<${Bad} title=${o === "settled" ? "Already settled" : "Not taken"} text=${said.result.said}/>`, done);
  }
  if (sent) return page(html`<${Wait} title="Sending" text="The harness acts on it as soon as it arrives."/>`, null);
  if (!s.decide) {
    const r = s.row;
    const last = r && Array.isArray(r.notes) && r.notes.length ? r.notes[r.notes.length - 1].text : "";
    const what = r && !LIVE.has(r.state) && r.state !== "asked"
      ? "It was " + (r.state === "cancelled" ? "withdrawn" : "decided") + (last ? ": " + last : ".")
      : "It is not waiting for you here.";
    return page(html`<div class="wait"><div class="big2">Nothing to decide</div><p class="lead">${what}</p></div>`,
      html`<button class="big" data-go=${back}>Back</button>`);
  }
  const a = s.asked;
  const agent = String(a.agent ?? "");
  const ac = a.account;
  if (rep) return page(replyCard(s, rep, agent, ac, a), replyActs(s));
  // **One tap per answer** (#1430): a standing yes is its own button, in
  // the offer's own words. Everything for this task (#1879) and a
  // connection's Always allow (#1950) went (#2039).
  // **A key to paste** (#1981): the field, sealed here before it leaves,
  // and Store it only once enough is typed.
  if (a.paste && typeof a.paste === "object") return page(html`<p class="lead">${agent + " asks · " + age(a.at)}</p><div
    class="asked">${String(a.body ?? "")}</div>${pasteField(a.paste)}`, pasteActs(a.paste, PASTE_READY.has(s.key)));
  const answer = (k, words) => (k === "yes" || words ? html`<button class="big" data-approve=${k}>${String(words ?? "")}</button>` : null);
  return page(html`${ac && typeof ac === "object" ? html`<div class="acctstrip">${String(ac.as || "") + " "}<b>${String(ac.value || "")}</b>${
    ac.main === false ? html`<span class="tag warn">Not your main</span>` : null}</div>` : null}<p class="lead">${s.confirm
    ? "You asked " + agent + " for it in this chat" : agent + " asks · " + age(a.at)}</p><div class="asked">${String(a.body ?? "")}</div><${
    AskedImages} a=${a}/>${a.reason ? html`<p class="hint"><b>${"In " + agent + "'s words:"}</b>${" " + a.reason}</p>` : null}`,
  html`${answer("yes", a.yes)}${answer("always", a.always)}<button class="quiet"
    data-approve="no">${s.confirm ? "Cancel" : "Don't allow"}</button>`);
}
// **The reply card** (#2019, docs/mocks/2026-11-25-mail-reply-card, screens 2
// to 4): who it is from, the agent's line on the mail, then the reply with its
// people marked fixed, its subject, and the draft, whole. **Everything in it is
// text**: the line and the draft are an agent's, and the mail it answers a
// stranger's. Edit changes the text only; To and the subject stay.
function replyText(s, r) {
  const saved = REPLY_SAVED.get(s.key);
  return saved && saved.base === String(r.text ?? "") ? saved.text : String(r.text ?? "");
}
function replyCard(s, r, agent, ac, a) {
  const who = String(r.name || "them");
  const addr = (Array.isArray(r.to) ? r.to : []).map(String).join(", ");
  const editing = REPLY_EDITING.has(s.key);
  return html`${ac && typeof ac === "object" ? html`<div class="acctstrip">${"From "}<b>${String(ac.value || "")}</b>${
    ac.main === false ? html`<span class="tag warn">Not your main</span>` : null}</div>` : null}<p class="lead">${r.updated
    ? html`${who + " wrote again · " + age(a.at)}<span class="updated">Updated</span>`
    : agent + " drafted it from " + who + "'s mail · " + age(a.at)}</p><div class="lbl">${who + "'s mail"}</div><p
    class="summary">${String(r.her_mail ?? "")}</p><div class="lbl">Your reply</div><dl class="kv"><dt>To</dt><dd>${
    who === addr ? addr : who + " <" + addr + ">"}<span class="fixed">the thread's</span></dd><dt>Subject</dt><dd>${
    String(r.subject ?? "")}</dd></dl>${editing
    ? html`<textarea class="edit" data-reply-box="1" aria-label="Your reply" maxlength="20000" defaultValue=${replyText(s, r)}></textarea><p
      class="hint">To and the subject stay as they are: a reply goes back to the people on the thread.</p>`
    : html`<div class="asked">${replyText(s, r)}</div><p class="hint">${"It goes only to the people on " + who +
      "'s thread. Edit changes the text."}</p>`}`;
}
function replyActs(s) {
  return REPLY_EDITING.has(s.key)
    ? html`<button class="big" data-reply-save="1">Save</button><button class="quiet" data-reply-cancel="1">Cancel</button>`
    : html`<button class="big" data-approve="yes">Send</button><button class="quiet" data-reply-edit="1">Edit</button><button
      class="quiet" data-approve="no">Don't send</button>`;
}
// What the result screen needs of a reply once the facts no longer carry it:
// who, the mail's subject without its `Re:`, the account, the agent.
function replyKept(s, r) {
  const ac = s.asked && s.asked.account && typeof s.asked.account === "object" ? s.asked.account : null;
  return { name: String(r.name || "them"), subject: String(r.subject ?? "").replace(/^\s*re:\s*/i, ""),
    from: ac ? String(ac.value || "") : "", agent: String((s.asked && s.asked.agent) || "your agent") };
}
// **After the answer** (mock screens 4a, 4b): sent, or not sent, and the card closed.
function replyResult(k, sent, more) {
  const who = String(k.name || "them");
  return html`<div class="wait">${sent ? html`<div class="okbig"><${Tick}/></div>` : null}<div class="big2">${
    sent ? "Sent to " + who : "Not sent"}</div><p class="lead">${sent
    ? "Your reply to \u201c" + k.subject + "\u201d went from " + (k.from || "your account") + ", in the thread. The card is closed."
    : "Nothing went to " + who + ", and the card is closed. If " + who + " writes again, " + k.agent + " drafts a new reply."}</p>${
    more ? html`<p class="hint">${more + " more waiting"}</p>` : null}</div>`;
}
function renderApproval(sc) {
  showTasksParts(false);
  heading("");
  document.getElementById("foot").textContent = "";
  const list = document.getElementById("list");
  const s = approvalSubject(sc);
  showView(list, html`<${ApprovalView} key=${s.key} s=${s}/>`);
  wireApproval(list, s);
}
function wireApproval(list, s) {
  if (!list.querySelectorAll) return;
  for (const b of list.querySelectorAll("[data-go]")) b.onclick = () => go(b.dataset.go);
  // **Edit, Save and Cancel** (#2019): the text box opens, and Save keeps what
  // is in it (never an empty one), with the draft it was made from.
  const reply = s.asked && s.asked.reply && typeof s.asked.reply === "object" ? s.asked.reply : null;
  for (const b of list.querySelectorAll("[data-reply-edit]")) b.onclick = () => {
    if (!reply || APPROVE_SENT.has(s.key)) return;
    REPLY_EDITING.add(s.key);
    render();
  };
  for (const b of list.querySelectorAll("[data-reply-cancel]")) b.onclick = () => {
    REPLY_EDITING.delete(s.key);
    render();
  };
  for (const b of list.querySelectorAll("[data-reply-save]")) b.onclick = () => {
    if (!reply) return;
    const box = list.querySelectorAll("[data-reply-box]")[0];
    const text = box ? String(box.value ?? "") : "";
    if (!text.trim()) return;
    REPLY_SAVED.set(s.key, { text, base: String(reply.text ?? "") });
    REPLY_EDITING.delete(s.key);
    render();
  };
  // **A key to paste** (#1981): Store it is on once enough is typed, and
  // sends it sealed; what was typed is cleared from the field.
  const paste = s.asked && s.asked.paste && typeof s.asked.paste === "object" ? s.asked.paste : null;
  // **Whether enough is typed, never what** (as Setup's key field): the
  // view draws Store it from it.
  for (const box of list.querySelectorAll("[data-paste-box]")) box.oninput = () => {
    if (pasteReady(paste, box.value)) PASTE_READY.add(s.key);
    else PASTE_READY.delete(s.key);
    render();
  };
  for (const b of list.querySelectorAll("[data-paste-store]")) b.onclick = () => {
    const box = list.querySelectorAll("[data-paste-box]")[0];
    const c = pasteBundle(paste);
    if (!box || !s.decide || !s.ref || !c || !pasteReady(paste, box.value)) return;
    let sealed;
    try { sealed = sealPaste(c, String(box.value)); } catch (e) { return; }
    box.value = "";
    PASTE_READY.delete(s.key);
    decideApproval(s.key, s.ref, true, false, "", null, sealed);
    render();
  };
  for (const b of list.querySelectorAll("[data-approve]")) b.onclick = () => {
    if (!s.decide || !s.ref) return;
    // **One tap per answer** (#1430): "always" allows with the standing yes;
    // "yes" allows this once.
    const allow = b.dataset.approve !== "no";
    // **Send sends exactly what is on the screen** (#2019): a reply's edited
    // text rides in the decision, when it changed.
    const edited = allow && reply ? replyText(s, reply) : "";
    decideApproval(s.key, s.ref, allow, allow && b.dataset.approve === "always",
      edited && edited !== String(reply.text ?? "") ? edited : "", reply ? replyKept(s, reply) : null);
    REPLY_EDITING.delete(s.key);
    render();
  };
}
// **The confirmations and new agents waiting on this seat's person** (#840
// PR 3), each a button to its own screen, keyed by its ref. Only a seat
// card's facts carry them.
function Waiting() {
  const item = (key, mk, text, sub, go) => html`<div class="item" key=${key} data-go=${go} role="button" tabindex="0"><div class="mk"
    aria-hidden="true">${mk}</div><div class="body"><div class="ti">${text}</div><div class="sub">${sub}</div><div class="acts"><button
    class="primary" data-go=${go}>Open</button></div></div></div>`;
  return [...CONFIRMS.filter((c) => c && typeof c.ref === "string" && c.asked).map((c) => item(c.ref, "✋",
    String(c.asked.body || "").split("\n")[0], "You asked " + String(c.asked.agent || "your agent") + " for it", "confirm-" + c.ref.replace(":", "-"))),
  ...CREATES.filter((c) => c && typeof c.ref === "string").map((c) => item(c.ref, "🆕", String(c.title || "a new agent"),
    "New agent from " + String(c.agent || ""), "new-agent~create-" + (c.ref.split(":")[1] || "")))];
}
// **A key to paste** (#1981): the card's handoff, checked against the
// identity key this card was built with (IDENTITY_PK), whatever the facts
// carried; null when it doesn't verify or has run out.
function pasteBundle(p) {
  if (!p || typeof p !== "object") return null;
  const c = { v: 1, handoff: String(p.handoff || ""), handoff_pk: String(p.handoff_pk || ""),
    expires_at: Number(p.expires_at) || 0, handoff_sig: String(p.handoff_sig || ""), identity_pk: IDENTITY_PK };
  return KeyCard.verifyBundle(c, Math.floor(Date.now() / 1000)).ok ? c : null;
}
function pasteMin(p) { return Math.max(8, Number(p && p.min) || 8); }
function pasteReady(p, typed) { return !!pasteBundle(p) && String(typed || "").trim().length >= pasteMin(p); }
// **The key, sealed to the card's handoff** (#1981): what Store it sends, as
// `sealed` in its decision. Throws where it can't be sealed.
function sealPaste(c, value) {
  const plaintext = JSON.stringify({ secret_type: "paste", secret: String(value).trim() });
  if (new TextEncoder().encode(plaintext).length > KeyCard.MAX_PLAIN) throw new Error("too long");
  const pair = nacl.box.keyPair();
  const nonce = nacl.randomBytes(24);
  const ct = nacl.box(new TextEncoder().encode(plaintext), nonce, KeyCard.b64decode(c.handoff_pk), pair.secretKey);
  return { v: 1, kind: "handoff.submit", handoff: c.handoff, epk: KeyCard.b64encode(pair.publicKey),
    nonce: KeyCard.b64encode(nonce), ct: KeyCard.b64encode(ct) };
}
function pasteField(p) {
  if (!pasteBundle(p)) return html`<${Bad} title="This field can't be used" text="Its key has run out, or isn't this vilago's. Ask your agent to send the request again for a new card."/>`;
  return html`<div class="lbl">${"Paste " + String(p.name || "the key")}</div><input class="paste" type="password"
    data-paste-box="1" autocomplete="off" spellcheck=${false} aria-label=${"Paste " + String(p.name || "the key")}/><p
    class="hint">${"Sealed on this device before it leaves: only vilago opens it, once, for this request. At least " +
    pasteMin(p) + " characters."}</p>`;
}
function pasteActs(p, ready) {
  return html`${pasteBundle(p) ? html`<button class="big" data-paste-store="1" disabled=${ready ? null : true}>Store it</button>` : null}<button
    class="quiet" data-approve="no">Don't store</button>`;
}
// What one decision sends. Named and pure, as createPayload is.
function decidePayload(ref, allow, standing, text, sealed) {
  const p = { v: 1, kind: "approval.decide", request: newRequestId(), ref, allow: !!allow };
  // **A reply's edited text** (#2019): only with a yes, and only when it changed.
  if (allow && typeof text === "string" && text) p.text = text;
  // **A pasted key, sealed** (#1981): only with a yes.
  if (allow && sealed && typeof sealed === "object") p.sealed = sealed;
  if (standing) p.standing = true;
  return p;
}
// Sent once per request: a second tap, or the row's and screen A's, sends
// nothing more (#1985: a row's next request is another).
function decideApproval(key, ref, allow, standing, text, reply, sealed) {
  if (APPROVE_SENT.has(key)) return;
  const p = decidePayload(ref, allow, standing, text, sealed);
  APPROVE_SENT.set(key, p.request);
  APPROVING.set(p.request, { allow: p.allow, result: null, reply: reply || null });
  send(p);
}
function onApproval(p) {
  if (p.v !== 1 || p.kind !== "approval.result" || typeof p.request !== "string") return;
  const a = APPROVING.get(p.request);
  if (!a) return;
  a.result = { outcome: String(p.outcome || ""), said: String(p.said || "") };
}

// The row's buttons: the acts its state allows (`legal`) that this viewer
// may make, in plain words, with one why box for them all.
// **The flows this version opens** (#804), and what a row's button for each
// says. A row whose flow is not built yet draws no button.
// **What a task row may open** (#1623): Setup's screens from their registry,
// and the two that are not Setup -- New agent and the Ideas page -- here.
const NOT_SETUP_BUILT = ["new-agent", "ideas"];
const NOT_SETUP_LABELS = { "new-agent": "Make an agent", "ideas": "See ideas" };
const BUILT_HAND = new Set(NOT_SETUP_BUILT);
function builtHas(name) { return BUILT_HAND.has(name) || setupBuilt(name); }
function opensLabelOf(name) { return NOT_SETUP_LABELS[name] || setupOpensLabel(name); }
// The button, which goes first among the row's own, as the one to tap: its
// words, or "" with none.
function opensOf(r) {
  return STANDING && r.opens && builtHas(r.opens) && LIVE.has(r.state) ? String(opensLabelOf(r.opens) || "Open") : "";
}

// actPayload builds what one tap sends. Named and pure, so a test can call
// it without the click handler.
function actPayload(rowID, action, to, noteBox) {
  const note = noteBox ? String(noteBox.value || "").trim() : "";
  return { type: "act", id: rowID, action, to: to || null, self: SELF, note };
}

function send(payload) { window.webxdc.sendUpdate({ payload }, ""); }

// **A screen of one line** (#1869 PR 7a), drawn by Preact and keyed by
// which it is: the frozen card's two and a visitor's, with nothing else on
// the card -- no heading, warning, bar, pills or foot.
//
// The outdated screen. Deliberately not an error: nothing is broken and
// nothing the reader did caused it. The replacement is already on its way, and
// the only thing this card can usefully do is stop pretending to be current --
// a stale board that still offers buttons is worse than one that says it is
// stale, because the buttons would act on rows this asset may be misreading.
//
// **Nothing over it either** (j2's review of #2003): a page's picker, New
// task's and a field's (`#picker`) are closed with the rest, also when the
// wire draws this screen without `render()`, so none of their buttons acts.
function lineScreen(key, line) {
  heading("");
  for (const id of ["warnbox", "tabs", "pills"]) showView(document.getElementById(id), null);
  document.getElementById("foot").textContent = "";
  EDIT = PICKED = WHEN = FIELD = null;
  leaveView(document.getElementById("picker"));
  showView(document.getElementById("list"), html`<div class="empty" key=${key}>${line}</div>`);
}
function renderForAVisitor() {
  lineScreen("visitor", "Visitors can't read the group board.");
}
// Drawn from the wire as well as by render(): a frozen card holds nothing
// still (#1907).
function renderOutdated() {
  lockPage(false);
  lineScreen("replaced", html`<div class="stopped" role="alert"><h1>This copy stopped updating.</h1> Close it and open the newest Vilago below.</div>`);
}
// **A newer board is on its way, not here yet** (#1797): the card noticed it
// is out of date and reported it, but the harness has not sent the new card —
// and may not for a while, or at all, inside the cooldown. Only point
// to the new copy once it exists.
function renderOnItsWay() {
  lockPage(false);
  lineScreen("coming", "A newer Vilago app is on its way…");
}

// AT MOST ONE PAINT PER FRAME, NOT ONE PER UPDATE (#1130). A card's
// status-update log is append-only and dc-core never prunes a live
// instance's -- MEASURED on the production board (msg 6539): 1,515 updates,
// 97.6 MB, ~85 updates and ~5.5 MB an hour over the 17.8 hours it was
// active. Every one of them is a WHOLE-BOARD snapshot, and the handler below
// replaces ROWS wholesale, so painting per update repaints ~190 rows 1,515
// times to show what the last update alone says.
//
// One of THREE compounding costs, and the docs say so rather than crediting
// this with the whole of the slow cold open: the same replay also fetches
// and parses 97.6 MB before a single row reaches this code, and the payloads
// are unbounded snapshots rather than deltas. Both are open on #1130.
//
// A flag and a frame. Nothing is dropped -- every update still updates ROWS,
// synchronously and in order -- only the PAINT is coalesced, so the frame
// shows the newest state exactly as a per-update paint would have left it.
// "Per batch" only if the client hands us the replay in one task; the claim
// the code can make is per FRAME.
//
// BOTH a frame and a timer, because the failure modes are not symmetric. A
// frame is the right unit (it is what the compositor will honour anyway, and
// it coalesces updates that arrive across several tasks as well as within
// one), but a webview that never runs one -- hidden, throttled, a host we
// have not measured -- would leave the board blank forever, which is worse
// than any amount of slowness. The timer is the floor; whichever arrives
// first paints, and the flag makes the other a no-op.
let renderQueued = false;
function scheduleRender() {
  if (renderQueued) return;
  renderQueued = true;
  const paint = () => { if (!renderQueued) return; renderQueued = false; render(); };
  // THE FLOOR IS ARMED FIRST, and the order is the whole point (#1136
  // review, P2). The flag is already true here, so anything that
  // throws before a callback is armed latches it true forever and the board
  // goes permanently blank -- not late, blank -- which is precisely the
  // outcome the floor exists to prevent. Arming the floor first means the
  // frame call is the only thing that can throw, and the floor has already
  // been armed when it does.
  setTimeout(paint, 50);
  if (typeof requestAnimationFrame === "function") requestAnimationFrame(paint);
}

