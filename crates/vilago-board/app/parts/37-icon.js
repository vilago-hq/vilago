// ---- An agent's icon, as the harness draws it (#846) ----
//
// The harness's `badge::render`, ported: every pattern is one test on (x, y),
// the disc and its inked edge, and the ring filled for effort/5 of a turn,
// each pixel the mean of SS×SS samples with premultiplied alpha. A test pins
// it to the Rust renderer's own pixels (`test/fixtures/badge-samples.json`).
const BADGE = { SIZE: 256, DISC_R: 104, RING_R: 118, RING_W: 17 };
const BADGE_COUNTS = { checker: [2, 3, 5, 8], dots: [2, 3, 5], "v-stripes": [2, 3, 5, 8, 13],
  "h-stripes": [2, 3, 5, 8, 13], diagonal: [2, 3, 5, 8, 13], pie: [2, 3, 5, 8, 13],
  rings: [2, 3, 5, 8], spokes: [2, 3, 5, 8] };
const BADGE_FAMILIES = Object.keys(BADGE_COUNTS);
function badgeIn(f, n, x, y) {
  const size = BADGE.SIZE, half = size / 2;
  n = Math.max(2, n);
  const angle = () => { const a = Math.atan2(y - half, x - half) + Math.PI / 2; return a < 0 ? a + 2 * Math.PI : a; };
  const odd = (v) => ((Math.floor(v) % 2) + 2) % 2 === 1;
  switch (f) {
    case "checker": { const s = size / n; return ((Math.floor(x / s) + Math.floor(y / s)) % 2 + 2) % 2 === 1; }
    case "dots": { const s = size / n; const cx = (Math.floor(x / s) + 0.5) * s, cy = (Math.floor(y / s) + 0.5) * s; return Math.hypot(x - cx, y - cy) < s * 0.32; }
    case "v-stripes": return odd(x / (size / n));
    case "h-stripes": return odd(y / (size / n));
    case "diagonal": { const k = Math.SQRT1_2; const u = (x - half) * k - (y - half) * k + half; return odd((u + size) / (size * Math.SQRT2 / n)); }
    case "pie": return odd(angle() / (2 * Math.PI) * n);
    case "rings": return odd(Math.hypot(x - half, y - half) / (half / n));
    case "spokes": { const v = angle() / (2 * Math.PI) * n; return v - Math.floor(v) < 0.30; }
  }
  return false;
}
function badgeRgb(h) {
  const m = /^#([0-9a-fA-F]{6})$/.exec(String(h || ""));
  if (!m) return null;
  const n = parseInt(m[1], 16);
  return [n >> 16, (n >> 8) & 255, n & 255];
}
// The badge's RGBA at `px`² (the harness draws 256), `ss`² samples a pixel.
function badgeRGBA(spec, px, ss) {
  const size = BADGE.SIZE, half = size / 2, sc = size / px;
  const solid = badgeRgb(spec.solid) || [127, 127, 127], partner = badgeRgb(spec.partner) || [89, 89, 89];
  const fam = spec.pattern && BADGE_COUNTS[spec.pattern.family] ? spec.pattern.family : "checker";
  const cnt = spec.pattern ? spec.pattern.count | 0 : 2;
  const arcEnd = 2 * Math.PI * Math.min(5, Math.max(0, spec.effort | 0)) / 5;
  const out = new Uint8ClampedArray(px * px * 4), n = ss * ss, INK = [11, 15, 23];
  for (let py = 0; py < px; py++) for (let qx = 0; qx < px; qx++) {
    let r0 = 0, g0 = 0, b0 = 0, a0 = 0;
    for (let sy = 0; sy < ss; sy++) for (let sx = 0; sx < ss; sx++) {
      const x = (qx + (sx + 0.5) / ss) * sc, y = (py + (sy + 0.5) / ss) * sc;
      const dx = x - half, dy = y - half, r = Math.hypot(dx, dy);
      let c, a;
      if (r <= BADGE.DISC_R) {
        c = badgeIn(fam, cnt, x, y) ? partner : solid;
        if (r > BADGE.DISC_R - 1.5) c = [c[0] * 0.88 + INK[0] * 0.12, c[1] * 0.88 + INK[1] * 0.12, c[2] * 0.88 + INK[2] * 0.12];
        a = 1;
      } else if (r >= BADGE.RING_R - BADGE.RING_W / 2 && r <= BADGE.RING_R + BADGE.RING_W / 2) {
        let an = Math.atan2(dy, dx) + Math.PI / 2;
        if (an < 0) an += 2 * Math.PI;
        c = solid;
        a = an <= arcEnd ? 1 : 0.28;
      } else continue;
      r0 += c[0] * a; g0 += c[1] * a; b0 += c[2] * a; a0 += 255 * a;
    }
    const al = a0 / n, o = (py * px + qx) * 4;
    if (al < 0.5) continue;
    out[o] = Math.min(255, Math.max(0, Math.round((r0 / n) * 255 / al)));
    out[o + 1] = Math.min(255, Math.max(0, Math.round((g0 / n) * 255 / al)));
    out[o + 2] = Math.min(255, Math.max(0, Math.round((b0 / n) * 255 / al)));
    out[o + 3] = Math.min(255, Math.max(0, Math.round(al)));
  }
  return out;
}
const slotOf = (p) => (p && p.family ? p.family + ":" + p.count : "");
// The drawn icon's spec for agent `a`, or for the icon page's draft of it.
function iconSpec(a, draft) {
  const b = a.badge || {};
  let pair = { solid: b.solid, partner: b.partner };
  if (draft && draft.colour !== undefined && b.from !== "tier") pair = draft.colour ? AC.chosenPair(draft.colour) || AC.STONE : AC.STONE;
  return { solid: pair.solid, partner: pair.partner, pattern: draft ? draft.pattern : b.pattern, effort: b.effort };
}
// Thumbnails of agents' pictures, by sha (`agentconfig.picture_is`), and the
// pictures asked for, once each.
const PICTURES = new Map();
const PICTURE_ASKED = new Set();
// **An icon** (#1869 PR 5a, drawn by Preact): the picture in its ring when
// one is on, else a canvas, sized for its place (`.ic`'s CSS sizes, at the
// screen's pixel ratio, as main measured them once drawn) and painted once
// Preact has put it on the page (`paintIcon`). `draft` is the icon page's
// preview, painted from its draft.
const ICON_PX = { md: 38, lg: 48, xl: 132 };
function Icon({ a, size, draft }) {
  const b = a.badge || {};
  if (b.picture && !draft) return html`<${Picture} a=${a} sha=${b.picture} size=${size}/>`;
  const px = Math.max(16, Math.round(ICON_PX[size] * (self.devicePixelRatio || 1)));
  const spec = iconSpec(a, draft ? ICON_DRAFT : null);
  return html`<canvas class=${"ic " + size} data-icon=${(draft ? "draft:" : "agent:") + a.agent} role="img"
    aria-label=${draft ? "the icon as it will be" : a.agent + "'s icon"} width=${px} height=${px} ref=${(c) => paintIcon(c, spec)}/>`;
}
// A canvas's pixels, from its spec: what's drawn in it, not the page.
function paintIcon(c, spec) {
  if (!c || !c.getContext) return;
  const g = c.getContext("2d");
  const img = g.createImageData(c.width, c.width);
  img.data.set(badgeRGBA(spec, c.width, c.width > 128 ? 2 : 3));
  g.putImageData(img, 0, 0);
}
// A picture, round, in the ring at the agent's effort in its model's colour
// -- what the harness composites (decision 3 of the #846 LLD). Its thumbnail
// is asked for once when this card lacks it. Its source is a `data:` JPEG,
// as main's: a thumbnail `onIcon` checked, or the one chosen here.
function Picture({ a, sha, size, url }) {
  const b = a.badge || {};
  const src = url || (sha ? PICTURES.get(sha) : null);
  if (!src && sha && !PICTURE_ASKED.has(sha)) {
    PICTURE_ASKED.add(sha);
    send({ v: 1, kind: "agentconfig.ask_picture", agent: a.agent });
  }
  const solid = badgeRgb(b.solid) ? b.solid : "#7f7f7f";
  const pct = Math.round(Math.min(5, Math.max(0, b.effort | 0)) * 20);
  return html`<span class=${"pic " + size} style=${"background:conic-gradient(" + solid + " 0 " + pct + "%, " + solid + "47 " + pct +
    "% 100%)"} role="img" aria-label=${a.agent + "'s picture"}>${src ? html`<img alt="" src=${src}/>` : html`<span class="blank"></span>`}</span>`;
}

// The Icon section's value: the picture, or the pattern and where its
// colour comes from.
function iconWords(a) {
  const b = a.badge || {};
  if (b.picture) return "Your picture";
  const from = b.from === "tier" ? "its model's colour" : b.from === "chosen" ? "your colour" : "grey";
  return (b.pattern ? b.pattern.family + " · " + b.pattern.count : "drawn") + ", " + from;
}

// **The icon page's draft** (#846): Drawn or Picture, with both sides held, so
// switching back finds the other as it was. `colour` is undefined for
// unchanged, null for grey. `jpeg` is a picture chosen here, as base64.
let ICON_DRAFT = null;
// The Save in flight, by request, and the last answer said on the page.
const ICON_SAVING = new Map();
let ICON_SAID = null;
function openIcon(a) {
  const b = a.badge || {};
  ICON_SAID = null;
  ICON_DRAFT = { agent: a.agent, mode: b.picture ? "picture" : "drawn", colour: undefined,
    pattern: b.pattern ? { family: b.pattern.family, count: b.pattern.count } : { family: "checker", count: 2 },
    jpeg: null, preview: null, error: null, saving: null };
}
// The slots the harness would refuse this agent: every taken one but its own.
function takenFor(a) {
  const own = slotOf((a.badge || {}).pattern);
  return new Set((AGENTS.taken || []).filter((t) => t !== own));
}
// **The icon page** (#846; #1869 PR 5a, drawn by Preact): keyed by its
// agent, its draft that agent's (`openIcon`), and a fresh one each time the
// page is drawn afresh (`renderAgents`).
function IconView({ a }) {
  if (!ICON_DRAFT || ICON_DRAFT.agent !== a.agent) openIcon(a);
  const d = ICON_DRAFT, b = a.badge || {}, photo = d.mode === "picture";
  const kept = b.picture || b.picture_kept;
  const chip = (hook, on, off, words) => html`<button class="fchip" ...${hook} aria-pressed=${String(!!on)} disabled=${off || null}>${words}</button>`;
  const taken = takenFor(a);
  const now = d.colour !== undefined ? d.colour : null;
  // The 14 by name (#1868), and Stone for no colour of yours.
  const drawn = html`<div class="flbl"><span>Colour</span></div>
    ${b.from === "tier" ? html`<p class="hint">${"Fixed by " + (a.model || "its model") + ": Claude and OpenAI models have their own colours."}</p>`
      : html`<div class="swatches">${AC.swatches().map((w) => html`<button class="swatch" aria-label=${w.name.charAt(0).toUpperCase() +
        w.name.slice(1)} aria-pressed=${String(now === w.hex)} style=${"background:" + w.hex} data-icon-colour=${w.hex}></button>`)}</div>
      <div class="pick"><button class="fchip" aria-pressed=${String(d.colour === null)} data-icon-colour="">Stone</button></div>
      <p class="hint">${"For every agent of yours on " + (a.model || "its model") + "."}</p>`}
    <div class="flbl"><span>Pattern</span></div><div class="fchips">${BADGE_FAMILIES.map((f) => chip({ "data-icon-family": f },
      d.pattern.family === f, !BADGE_COUNTS[f].some((n) => !taken.has(f + ":" + n)), f))}</div>
    <div class="flbl"><span>How many</span></div><div class="fchips">${BADGE_COUNTS[d.pattern.family].map((n) => {
      const t = taken.has(d.pattern.family + ":" + n);
      return chip({ "data-icon-count": String(n) }, d.pattern.count === n, t, t ? html`${n} <small>taken</small>` : String(n));
    })}</div>
    <p class="hint">A pattern is one agent's across the install, so those in use are greyed out.</p>`;
  const picture = html`<button class="quiet" data-icon-choose="1">${d.jpeg || kept ? "Choose another picture" : "Choose a picture"}</button>
    <p class="hint">It replaces the drawn icon. The drawn one is set aside, not lost: switch back to Drawn and it is as you left it.</p>
    <p class="hint">${"Everyone who talks to " + a.agent + " sees it, in groups with other people too."}</p>`;
  const can = !d.saving && (!photo || d.jpeg || kept);
  return html`<div class="page flow" key=${"icon:" + a.agent}><button class="back" data-go=${"agent-" + a.agent}>‹ ${a.agent}</button>
    <div class="flowname">Icon</div><div class="iconprev">${photo ? html`<${Picture} a=${a} sha=${d.jpeg ? null : kept} size="xl" url=${d.preview}/>`
      : html`<${Icon} a=${a} size="xl" draft=${true}/>`}</div>
    <div class="seg2"><button data-icon-mode="drawn" aria-pressed=${String(!photo)}>Drawn</button>
    <button data-icon-mode="picture" aria-pressed=${String(photo)}>Picture</button></div>
    ${photo ? picture : drawn}${d.error ? html`<p class="note bad">${d.error}</p>` : null}
    <div class="fa"><button class="big" data-icon-save="1" disabled=${can ? null : true}>${d.saving ? "Saving…" : "Save"}</button>
    <button class="quiet" data-go=${"agent-" + a.agent}>Cancel</button></div></div>`;
}
// Opening the page starts a fresh draft from what the facts say.
function wireIconOpen(list, a) {
  if (!list.querySelectorAll || !a) return;
  for (const b of list.querySelectorAll("[data-icon-open]")) {
    const was = b.onclick;
    b.onclick = () => { openIcon(a); if (was) was(); else go("agent-" + a.agent + "-icon"); };
  }
}
function wireIconPage(list, a) {
  const all = (sel) => Array.from(list.querySelectorAll(sel));
  const d = ICON_DRAFT;
  for (const b of all("[data-icon-mode]")) b.onclick = () => { d.mode = b.dataset.iconMode; d.error = null; render(); };
  for (const b of all("[data-icon-colour]")) b.onclick = () => { d.colour = b.dataset.iconColour || null; render(); };
  for (const b of all("[data-icon-family]")) b.onclick = () => {
    const f = b.dataset.iconFamily, taken = takenFor(a);
    if (d.pattern.family === f) return;
    const n = BADGE_COUNTS[f].find((c) => !taken.has(f + ":" + c));
    if (n) { d.pattern = { family: f, count: n }; render(); }
  };
  for (const b of all("[data-icon-count]")) b.onclick = () => { d.pattern = { family: d.pattern.family, count: Number(b.dataset.iconCount) }; render(); };
  for (const b of all("[data-icon-choose]")) b.onclick = () => choosePicture();
  for (const b of all("[data-icon-save]")) b.onclick = () => saveIcon(a);
}
// **Save**: one `agentconfig.icon`, answered once by `icon_saved` (#846).
// Drawn sends the pattern and colour that changed; Picture sends a picture
// chosen here, and never a pattern or colour, which stay as they were.
function saveIcon(a) {
  const d = ICON_DRAFT;
  if (!d || d.saving) return;
  const p = { v: 1, kind: "agentconfig.icon", request: newRequestId(), agent: a.agent, mode: d.mode };
  if (d.mode === "drawn") {
    if (slotOf(d.pattern) !== slotOf((a.badge || {}).pattern)) p.pattern = d.pattern;
    if (d.colour !== undefined && (a.badge || {}).from !== "tier") p.color = d.colour;
  } else if (d.jpeg) {
    p.jpeg = d.jpeg;
  }
  d.saving = p.request;
  d.error = null;
  ICON_SAVING.set(p.request, a.agent);
  send(p);
  render();
}
// **A picture, chosen through the chat app** (`webxdc.importFiles`), made a
// square JPEG of at most 19,000 bytes here -- on white, so a transparent one
// does not turn black -- which the harness checks again.
async function choosePicture() {
  const d = ICON_DRAFT;
  try {
    if (!window.webxdc || typeof webxdc.importFiles !== "function") throw new Error("unreadable");
    const files = await webxdc.importFiles({ mimeTypes: ["image/*"] });
    if (!files || !files.length) return;
    const made = await jpegOf(files[0]);
    d.jpeg = made.b64;
    d.preview = "data:image/jpeg;base64," + made.b64;
    d.error = null;
  } catch (e) {
    d.error = e && e.message === "too detailed" ? "That picture is too detailed to fit." : "That picture can't be read here.";
  }
  render();
}
async function jpegOf(file) {
  const bmp = await createImageBitmap(file);
  const c = document.createElement("canvas");
  c.width = 256; c.height = 256;
  const g = c.getContext("2d");
  g.fillStyle = "#ffffff";
  g.fillRect(0, 0, 256, 256);
  const side = Math.min(bmp.width, bmp.height);
  g.drawImage(bmp, (bmp.width - side) / 2, (bmp.height - side) / 2, side, side, 0, 0, 256, 256);
  for (let q = 0.82; q >= 0.4 - 1e-9; q -= 0.06) {
    const blob = await new Promise((r) => c.toBlob(r, "image/jpeg", q));
    if (blob && blob.size <= 19000) {
      const bytes = new Uint8Array(await blob.arrayBuffer());
      let bin = "";
      for (let i = 0; i < bytes.length; i++) bin += String.fromCharCode(bytes[i]);
      return { b64: btoa(bin) };
    }
  }
  throw new Error("too detailed");
}
// What an icon update says (#846): a Save's answer, or a picture's thumbnail.
// An answer to a Save this card did not send now -- one replayed from the log
// on reopening -- says nothing; an upload replayed from the log is dropped.
function onIcon(p) {
  if (p.kind === "agentconfig.picture_is") {
    if (typeof p.sha === "string" && typeof p.jpeg === "string" && /^[A-Za-z0-9+/=]+$/.test(p.jpeg)) {
      PICTURES.set(p.sha, "data:image/jpeg;base64," + p.jpeg);
    }
    return;
  }
  if (p.kind !== "agentconfig.icon_saved" || typeof p.request !== "string") return;
  const agent = ICON_SAVING.get(p.request);
  if (!agent) return;
  ICON_SAVING.delete(p.request);
  const d = ICON_DRAFT && ICON_DRAFT.agent === agent ? ICON_DRAFT : null;
  if (p.ok === true) {
    ICON_DRAFT = null;
    ICON_SAID = { agent, text: "Icon saved. " + agent + "'s avatar follows within a minute." };
    go("agent-" + agent);
  } else if (d) {
    d.saving = null;
    d.error = String(p.reason || "It was not saved.");
  }
}

function soulWord(soul) {
  const from = soul && soul.from;
  return from === "edited" ? "edited" : from === "none" ? "none" : from === "unreadable" ? "unreadable" : "default";
}

// What an agent runs on, in one line: provider · model · effort · soul.
function runsLine(a) {
  return [a.provider, a.model || "its default model",
    a.effort ? "effort " + a.effort : "model's default effort", "soul " + soulWord(a.soul)].join(" · ");
}

// **Other people's work, in one line** (#2038): it starts without asking
// the person, whoever gives it, and the agent says so in its chat with them.
const OTHERS_LINE = "other people's work starts without asking you";

