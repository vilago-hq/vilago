// **A service's flow**: About · (Address) · Get a key · Paste · Check · Rules
// from the catalog; About · Service · Paste · Check · Rules by hand; Paste ·
// Check for a new key. The rules come once the key works, with the safe ones
// picked, as the design orders them.
// **Drawn by Preact** (#1869 PR 4a). Each screen of the flow is its own
// page, keyed by the step and branch it's on: a step's elements are never
// reused for another's, so nothing typed on one turns up on the next.
// **A secret lives only in its field**: the key and a sign-in's pasted
// address are uncontrolled inputs, with no value from state, read once
// when they're sealed or sent and emptied after (`wirePonto`). What the
// page knows of them is only whether one looks complete
// (`SETUP_LIVE.keyState`, `SETUP_LIVE.pasted`), never what it says.
function openPontoDraftKey(d, row) {
  const flagged = Array.isArray(d.flagged) ? d.flagged : [];
  const why = d.flagged_why && typeof d.flagged_why === "object" ? d.flagged_why : {};
  // The same SETUPF shape the paste flow builds, with the draft's fields
  // already filled: the hand-off, the paste and Connect below are the flow's.
  SETUPF = { flow: "ponto", which: "new", step: "paste", nonce: newRequestId(), row: row || null,
    handoff: null, done: false, private_host: "", form: { ...PONTO_FORM, what: "add",
      name: String(d.name || ""), about: String(d.about || ""),
      hosts: (Array.isArray(d.hosts) ? d.hosts : []).join(" "),
      place: "header", hname: "Authorization", tpl: "Bearer {}", user: "", qname: "", env: "",
      drafted: d.id, draftedby: String(d.by || "Your agent"), draftedhosts: flagged },
    rule: "read_and_change", groups: false, saving: null, said: "", saved: false,
    how: "key", signin: null, ask_username: "", ask_site: "", ask_value: "", ask_host: "", ask_region: "", probe: null };
  keepSetup();
  const f = SETUPF;
  const w = pontoWhat(f);
  const ident = "draftkey:" + d.id;
  pontoFlowIdent(ident, f.step);
  askBundle(f);
  const bundle = setupBundle(f);
  const ready = bundle && bundle.c;
  const hosts = pontoFormHosts(f.form);
  // **The paste screen's own field** (#1808): the key is sealed here as the
  // paste flow's, with the hand-off the same one -- `ready` only names what
  // the hint says, and whether Connect may go.
  // **Its frame names what it connects** (j2's note on #1893): "Connect
  // <service>", with no step bar. Until v1.28 it took `flowHtml`'s own
  // defaults, "Change the model" with the model flow's steps.
  return html`<${Flow} key=${ident} back=${{ go: "setup-ponto" }} label="Connect a service" cur=${0} name=${"Connect " + w.name} steps=${[]}
    acts=${html`<button class="big" data-setup-submit="1" data-ponto="1" disabled=${pontoSubmitOff(f, w, ready) || null}>Connect</button>`}>
    <h2>${"Connect " + w.name}</h2><${DraftFrom} d=${d}/>
    <p class="lead">${String(d.about || d.name || "")}</p>
    <div class="sect">Where your key goes</div><p class="hint">Your key goes only to these, and nowhere else:</p>
    <ul class="alwayson">${(Array.isArray(d.hosts) ? d.hosts : []).map((h) => html`<li>${String(h)}${
      why[h] ? html`<span class="hint">${pontoFlaggedWhy(why[h])}</span>` : null}</li>`)}</ul>
    ${typeof d.where === "string" ? html`<p class="hint">${d.where}</p>` : null}
    <div class="sect">What it may do</div>
    <p class="hint">Read and change freely: only what costs money asks you first, each time. Pick read only once it's connected, on its page.</p>
    <div class="sect">How to get the key</div><${KeySteps} steps=${d.steps}/>
    ${typeof d.refused === "string" && d.refused ? html`<p class="perr">${d.refused}</p>` : null}
    <p class="hint">${hosts ? "For " + w.name + ", on " + hosts + "." : "For " + w.name + "."}</p>
    <${KeyField} ident=${ident} label=${w.name + " key"} ph="…"/>
    ${SETUP_LIVE.tooLong ? html`<p class="perr">That's too much to send. Shorten what the page says about the service.</p>` : null}
    <p class="hint" id="setup-count">${pontoCountWords(ready)}</p>
    <p class="hint">${"It's checked with " + w.name + " before it's kept. After you send it, it isn't shown again."}</p><//>`;
}
// **A flow's identity** (j2's review of #1893): the connection, service or
// draft it's for (`f.which`, or the drafted job's id). Each screen is keyed
// by it, so one connection's key field is never another's; and when it
// changes, what the page knew of the last one's fields goes.
// **What it forgets** (#1869 PR 4b-2; j2's follow-ups on #1905): with the
// flow, a send that failed or was too long; with the flow or its step, what
// it knew of the step's field -- whether a key looked complete or was
// pasted, whether it was shown, an address typed -- since each step's field
// is a new one. A view calls it with its step, and again once it moves its
// own step (a send that didn't land, back to the paste). `null` forgets it
// all.
function pontoFlowIdent(ident, step) {
  if (SETUP_LIVE.flowIdent !== ident || ident === null) {
    Object.assign(SETUP_LIVE, { flowIdent: ident, stepIdent: null, sendFailed: false, tooLong: false });
  }
  const at = ident === null ? null : ident + ":" + (step || "");
  if (SETUP_LIVE.stepIdent !== at || at === null) {
    Object.assign(SETUP_LIVE, { stepIdent: at, keyState: "", pasted: false, shown: false, addr: null });
  }
}
// What the paste screen's hint says: getting ready, or what's in the field.
function pontoCountWords(ready) {
  if (!ready) return "Getting ready…";
  const k = SETUP_LIVE.keyState;
  return k === "ok" ? "Looks complete" : k === "bad" ? "A key is plain letters, digits and symbols" : "Paste the whole key";
}
// **Connect is off** until the box is ready, the key looks complete, and
// what's asked beside it is filled, as the wiring had it.
function pontoSubmitOff(f, w, ready) {
  return !(ready && SETUP_LIVE.keyState === "ok" && pontoAsksFilled(f, pontoAsksNow(w, f)));
}

function PontoFlowView({ sc }) {
  // **A drafted job's kind template** (#1808): the draft's own page, filled
  // from it — before the flow's own what/why, which are for the by-hand
  // forms.
  if (sc.which && String(sc.which).startsWith("draftkey:")) {
    const d = pontoDraft(String(sc.which).slice(9));
    if (d) return openPontoDraftKey(d, sc.row);
  }
  openPonto(sc.which || "", sc.row);
  const f = SETUPF;
  const w = pontoWhat(f);
  const ident = "flow:" + String(f.which || "");
  pontoFlowIdent(ident, f.step);
  const at = (s) => Math.max(0, w.steps.indexOf(s));
  // Each screen keyed by the flow it's for, its step and its branch (`tag`).
  const flow = (tag, back, label, cur, body, acts) => html`<${Flow} key=${ident + ":" + f.step + ":" + tag} back=${back}
    label=${label} cur=${cur} name=${w.title} steps=${w.steps} acts=${acts}>${body}<//>`;
  const toOrigin = { go: w.origin };
  const quit = html`<button class="quiet" data-ponto-quit=${w.origin}>${"Back to " + w.back}</button>`;
  const bad = (title, text, note) => html`<${Bad} title=${title} text=${text} note=${note}/>`;
  if (!IDENTITY_PK) {
    return flow("noid", toOrigin, w.back, 0, bad("Setup isn't available yet",
      "The harness couldn't read its own key when it sent this app. It sends a new one when it can.", "Nothing was sent."), quit);
  }
  if (!f.handoff && !f.signin) {
    if (w.kind === "signin" && !w.conn) {
      return flow("gone", toOrigin, w.back, 0, bad("That connection isn't here any more", "There's nothing to sign in to again.",
        ""), quit);
    }
    if (w.kind === "signin" && !(w.entry && w.entry.signs_in === true) && !w.byAddress) {
      return flow("nosignin", toOrigin, w.back, 0, bad(w.name + " can't be signed in to here",
        "This install has no sign-in for it. Replace its key instead.", ""), quit);
    }
    if (w.kind === "add" && !w.entry) {
      return flow("nooffer", toOrigin, w.back, 0, bad("That service isn't offered", "The catalog this install sent doesn't have it.",
        ""), quit);
    }
    if (w.kind === "add" && w.entry.offered === false) {
      return flow("notoffered", toOrigin, w.back, 0, bad(w.name + " isn't offered here", PONTO_ONE + ".", ""), quit);
    }
    if (w.kind === "add" && pontoConnection(w.id)) {
      return flow("already", toOrigin, w.back, 0, bad(w.name + " is connected already", "Its page in Setup replaces its key.", ""),
        html`<button class="big" data-ponto-page=${w.id}>Open its page</button>${quit}`);
    }
    if (w.kind === "draft" && !w.entry && (PONTO_DISMISSED.get(w.id) || {}).ok === true) {
      return flow("dismissed", toOrigin, w.back, 0, html`<${Ok} title="Dismissed" text="Nothing was connected, and no key was asked for."/>`,
        html`<button class="big" data-ponto-quit=${w.origin}>${"Back to " + w.back}</button>`);
    }
    if (w.kind === "draft" && !w.entry) {
      return flow("nodraft", toOrigin, w.back, 0, bad("That draft isn't here any more",
        "It was connected, dismissed, drafted again, or left a week. Your agent can draft it again.", ""), quit);
    }
    if (w.kind === "key" && !w.conn) {
      return flow("nokey", toOrigin, w.back, 0, bad("That connection isn't here any more", "There's no key to replace.", ""), quit);
    }
    if (!pontoOn()) {
      return flow("off", toOrigin, w.back, 0, bad("The way out isn't running", PONTO_OFF, "Nothing was sent."), quit);
    }
  }
  // A new key has no steps before its paste.
  if (w.kind === "key" && f.step !== "paste" && f.step !== "adding") { f.step = "paste"; keepSetup(); }
  pontoFlowIdent(ident, f.step);
  if (f.step === "signin" && (w.kind === "add" || w.kind === "signin" || w.byAddress)) return pontoSignIn(f, w, flow, quit);
  const bundle = f.step === "paste" || f.step === "adding" ? setupBundle(f) : null;
  if (bundle && bundle.fatal === "invalid") {
    return flow("invalid", toOrigin, w.back, at("Paste"), bad("This didn't come from your agent",
      "Don't type anything here. It wasn't sealed by the harness that runs your agents.", "Nothing was sent."),
      html`<button class="big" data-setup-again="1">Start again</button>${quit}`);
  }
  const view = f.handoff ? KeyCard.derive({ handoff: f.handoff }, HANDOFF_UPDATES) : null;
  if (view && view.result) return pontoEnding(f, w, view.result, flow, quit);
  if (f.step === "adding" || (view && (view.submitted || view.stage))) {
    if (view && view.submitted) SETUP_LIVE.sending = false;
    if (!(view && view.submitted) && !SETUP_LIVE.sending) {
      f.step = "paste";
      f.handoff = null;
      keepSetup();
      pontoFlowIdent(ident, f.step);
    } else {
      return flow("checking", { setupstep: "paste" }, "Paste", at("Check"),
        html`<${Wait} title=${"Checking with " + w.name} text="So you know it works." cap="This usually takes a few seconds."/>`, null);
    }
  }
  if (bundle && bundle.fatal === "expired") {
    return flow("expired", toOrigin, w.back, at("Paste"), bad("This took too long",
      "The harness keeps a seal for a day, and this one closed before anything was sent.", "Nothing was sent."),
      html`<button class="big" data-setup-again="1">Start again</button>`);
  }
  const failed = SETUP_LIVE.sendFailed ? html`<p class="perr">Couldn't send just now. Check your connection and try again.</p>` : null;
  const tooLong = (what) => SETUP_LIVE.tooLong
    ? html`<p class="perr">${"That's too much to send. Shorten what the " + what + " says about the service."}</p>` : null;
  if (f.step === "address" && w.asks) {
    // **Or at a public name instead** (N1 on #1462): a Nextcloud's.
    const or = pontoOrServer(w);
    return flow("address", { setupstep: "about" }, "About", at("Address"), html`<h2>${"Where is your " + w.name + "?"}</h2>
      <label for="ponto-host">${or ? "Its address on your network, if it's only there" : "Its address on your network"}</label>
      <${Field} attrs=${{ key: "pontohost", type: "url", id: "ponto-host", "data-pontohost": "1", autocapitalize: "off",
        spellcheck: false, placeholder: or ? "http://nas.local:8080" : "http://homeassistant.local:8123" }} value=${String(f.private_host || "")}/>
      <p class="hint">${or ? "With http:// and its port, as you open it at home. Only that address gets the key. At a " +
        "public name, such as cloud.example.org? Leave this empty, and name it beside the key."
        : "With http:// and its port, as you open it at home. Only that address gets the key."}</p>`,
      html`<button class="big" data-ponto-next="address" disabled=${pontoAddressOk(w, f.private_host) ? null : true}>Next</button>`);
  }
  if (f.step === "form" && w.kind === "new") return pontoFormStep(f, flow, at);
  if (f.step === "make" && (w.kind === "add" || w.kind === "draft")) {
    // A draft's steps are its agent's words, said as its (step 6b).
    const how = w.kind === "draft" ? String(w.entry.by || "Your agent") + " says: “" + String(w.entry.key_how || "") +
      "”" : String(w.entry.key_how || "");
    return flow("make", { setupstep: w.asks ? "address" : "about" }, w.asks ? "Address" : "About", at("Get a key"),
      html`<h2>${"Make a key on " + w.name}</h2><p class="para">${how}</p>
      ${w.kind === "draft" && w.page ? html`<p class="hint">${"Its page is on " + String(w.entry.domain || "") + "."}</p>` : null}
      <p class="hint">Then come straight back here. We'll be waiting on the paste screen.</p>`,
      html`${w.page ? html`<button class="big" data-ponto-keys="away">${"Open " + w.name + "'s page"}</button>` : null}
      <button class=${w.page ? "quiet" : "big"} data-setupstep="paste">I already have a key</button>`);
  }
  if (f.step === "away" && (w.kind === "add" || w.kind === "draft")) {
    return flow("away", { setupstep: "make" }, "Get a key", at("Get a key"), html`<div class="wait"><div class="big2">Waiting for you</div>
      <p class="lead">${"You're over at " + w.name + ". When you come back, we'll be on the next step."}</p>
      <p class="hint">Nothing has been sent yet. You can close this and come back tomorrow.</p></div>`,
      html`<button class="big" data-setupstep="paste">I'm back</button>
      <button class="quiet" data-setupstep="make">Show me the steps again</button>`);
  }
  if (f.step === "paste") {
    askBundle(f);
    const ready = bundle && bundle.c;
    const back = w.kind === "key" ? toOrigin : { setupstep: w.kind === "new" ? "form" : "make" };
    const label = w.kind === "key" ? w.back : w.kind === "new" ? "Service" : "Get a key";
    // **A program that takes no key** (Ponto step 10c2): nothing to paste,
    // and Connect seals its form alone.
    if (w.kind === "new" && pontoKeyless(f.form)) {
      const hosts = pontoFormHosts(f.form);
      return flow("keyless", back, label, at("Paste"), html`<h2>${"Connect " + w.name}</h2>
        <p class="lead">${"It takes no key, so there's nothing to paste. " + (hosts ? "It reaches " + hosts +
          " through the way out, and nothing else." : "It reaches nothing outside this machine.")}</p>
        <${DraftedHosts} g=${f.form} keyed=${false}/>${failed}${tooLong("form")}
        <p class="hint">${ready ? "It's installed, then its tools are listed, before it's kept." : "Getting ready…"}</p>`,
        html`<button class="big" data-setup-submit="1" data-ponto="1" data-keyless="1" disabled=${ready ? null : true}>Connect</button>`);
    }
    const asks = pontoAsksNow(w, f);
    return flow("paste", back, label, at("Paste"), html`<h2>${w.kind === "key" ? "Paste a new key for " + w.name : "Paste your " + w.name + " key"}</h2>
      ${w.kind === "new" ? html`<p class="lead">${"For " + w.name + ", on " + pontoFormHosts(f.form) + "."}</p>
        <${DraftedHosts} g=${f.form} keyed=${true}/>` : null}
      ${w.hosts.length ? html`<p class="note ok">${w.name + " signs in on its own page. Its token goes to " +
        pontoAnd(w.hosts) + ", and nowhere else." + (f.probe.resource && f.probe.resource.replace(/\/$/, "") !==
          f.probe.form.mcp_url.replace(/\/$/, "") ? " It signs in for " + f.probe.resource + ", as its server names itself."
          : "") + " Or paste a key."}</p>`
        : w.kind === "new" && f.probe && f.probe.said ? html`<p class="hint">${String(f.probe.said)}</p>` : null}
      ${w.kind === "key" && pontoOnReplace(w.conn, w.name) ? html`<p class="lead">${pontoOnReplace(w.conn, w.name)}</p>` : null}
      ${asks ? html`<${Asks} f=${f} asks=${asks}/>` : null}
      <${ForWhom} f=${f} w=${w}/>
      <${KeyField} ident=${ident} label=${w.name + " key"} ph="…"/>
      <p class="hint" id="setup-count">${pontoCountWords(ready)}</p>${failed}${tooLong("form")}
      <p class="hint">${"It's checked with " + w.name + " before it's kept. After you send it, it isn't shown again."}</p>`,
      html`${w.hosts.length ? html`<button class="big" data-ponto-signin="1">${"Sign in with " + w.name}</button>` : null}
      <button class="big" data-setup-submit="1" data-ponto="1" disabled=${pontoSubmitOff(f, w, ready) || null}>${
        w.kind === "key" ? "Replace the key" : "Connect"}</button>
      ${w.page ? html`<button class="quiet" data-ponto-keys=${w.kind === "key" ? "open" : "away"}>${
        w.kind === "key" ? "Open " + w.name + "'s page" : "Take me back to " + w.name}</button>` : null}`);
  }
  if (w.kind === "new") {
    return flow("about", toOrigin, w.back, 0, html`<h2>Connect another service</h2>
      <dl class="facts"><dt>For</dt><dd>A service with an API, or an MCP server, that isn't listed. You say where its key goes.</dd>
      <dt>Your key goes to</dt><dd>The addresses you give, and nowhere else.</dd>
      <dt>Agents see</dt><dd>A stand-in the harness swaps for your key on the way out. They never see the key.</dd>
      <dt>Your key</dt><dd>Sealed on this phone before it leaves. Only the harness opens it, and keeps it on the machine your agents run on. Nobody in this chat sees it.</dd>
      <dt>Terms</dt><dd>Not checked. Make sure the service allows this before you connect it.</dd>
      <dt>Rules</dt><dd>Read only, or read and change freely, where only what costs money asks you first.</dd></dl>
      <p class="hint">Make a key on the service first, then come back and say where it goes. About five minutes.</p>`,
      html`<button class="big" data-setupstep="form">Start</button>`);
  }
  if (w.kind === "draft") return pontoDraftAbout(w, flow, toOrigin, quit, bad);
  const e = w.entry;
  if (!e) return flow("nooffer", toOrigin, w.back, 0, bad("That service isn't offered", "The catalog this install sent doesn't have it.", ""), quit);
  const sees = pontoSees(e);
  const signsIn = e.signs_in === true && !w.asks;
  // **One that's signed in to, never pasted** (Ponto step 13b3): Microsoft.
  const pastes = e.pastes !== false;
  return flow("about", toOrigin, w.back, 0, html`<h2>${"Connect " + w.name + " for your agents"}</h2>
    <dl class="facts"><dt>Does</dt><dd>${String(e.about || "")}</dd>
    <dt>${pastes ? "Your key goes to" : "Its token goes to"}</dt><dd>${w.asks ? "Your " + w.name +
      " alone, at the address you give next." : pontoHosts(e) + ", and nowhere else."}</dd>
    ${sees ? html`<dt>Agents see</dt><dd>${sees + ": a stand-in the harness swaps for your key on the way out. They never see the key."}</dd>` : null}
    ${pastes ? html`<dt>Your key</dt><dd>Sealed on this phone before it leaves. Only the harness opens it, and keeps it on the machine your agents run on. Nobody in this chat sees it.</dd>`
      : html`<dt>Your sign-in</dt><dd>${"On " + w.name + "'s own page" + (w.byCode ? ", then pasted back here" : ", with a code shown here") +
        ". What it gives goes only to the harness, which keeps it on the machine your agents run on."}</dd>`}
    <dt>Terms</dt><dd>${String(e.terms || "") || "Not checked."}</dd></dl>
    ${signsIn || pastes ? html`<p class="hint">${signsIn ? (w.byCode ? "You'll say yes on " + w.name + "'s own page, " +
      "then paste back the address it ends on. About a minute." : "You'll sign in on " + w.name + "'s own page with " +
      "a code shown here, and say yes there. About a minute.") + (pastes ? " Or make a key there and paste it." : "")
      : "You'll go to " + w.name + " to make a key, then come back and paste it. About two minutes."}</p>`
      : html`<${Register} e=${e} w=${w}/>`}`,
    signsIn ? html`<button class="big" data-ponto-signin="1">${"Sign in with " + w.name}</button>${
      pastes ? html`<button class="quiet" data-ponto-paste="1">Paste a key instead</button>` : null}`
      : pastes ? html`<button class="big" data-setupstep=${w.asks ? "address" : "make"}>Start</button>` : quit);
}
// **An entry whose app is the operator's to register** (Ponto step 13b3):
// its checklist for the install's operator, with its console's page; for
// anyone else, that it waits on them.
function Register({ e, w }) {
  const r = e.register && typeof e.register === "object" ? e.register : null;
  const steps = r ? pontoStrs(r.steps) : [];
  if (!(AGENTS && AGENTS.operator === true) || !steps.length) {
    return html`<p class="note bad">${w.name + " can't be connected on this install yet: its operator hasn't " +
      "registered " + w.name + "'s app for it. Ask them."}</p>`;
  }
  const page = pontoHostOf(r.page) ? String(r.page) : "";
  return html`<h2>${"Register " + w.name + "'s app for this install"}</h2>
    <p class="lead">You run this install, so you register the app people here sign in to. It's free.</p>
    <ol class="howto">${steps.map((x) => html`<li>${x}</li>`)}</ol>
    ${page ? html`<button class="small" data-ponto-register="1">${"Open " + pontoHostOf(page)}</button>` : null}`;
}
// **A draft's About** (Ponto step 6b, D2): the harness's facts first --
// where the key would go, on which site, and what's off it, flagged as the
// agent's choice -- then the agent's own words, quoted as its. Continue goes
// on to make a key; Dismiss forgets the draft.
function pontoDraftAbout(w, flow, toOrigin, quit, bad) {
  const d = w.entry;
  const by = String(d.by || "Your agent");
  const site = typeof d.domain === "string" ? d.domain : "";
  const list = (a) => pontoAnd(pontoStrs(a));
  const gone = PONTO_DISMISSED.get(d.id);
  const dismiss = gone && gone.said === null ? html`<p class="hint">Dismissing…</p>`
    : html`<button class="quiet danger" data-ponto-dismiss=${d.id}>Dismiss</button>`;
  const why = gone && gone.ok === false ? html`<p class="perr">${String(gone.said || "Not dismissed.")}</p>` : null;
  if (typeof d.refused === "string" && d.refused) {
    return flow("refused", toOrigin, w.back, 0, html`${bad(w.name + " can't be connected now", d.refused + ".",
      "Nothing was sent. Dismiss it, and ask " + by + " again if you still want it.")}${why}`, html`${dismiss}${quit}`);
  }
  // **What's off its site**, flagged in the fact it's about (D2).
  const flag = (t) => html`<p class="perr">${t}</p>`;
  const sees = pontoSees(d);
  const fact = (dt, dd) => (dd ? html`<dt>${dt}</dt><dd>${dd}</dd>` : null);
  return flow("draft", toOrigin, w.back, 0, html`<h2>${"Connect " + w.name + " for your agents"}</h2>
    <p class="lead">${by + " drafted this from what it read. Check where your key would go before you connect it."}</p>
    <dl class="facts"><dt>Your key goes to</dt><dd>${list(d.hosts) + ", and nowhere else."}${pontoStrs(d.flagged).map((h) =>
      flag(h + " isn't on " + site + ", where you make the key: " + by + " chose it."))}</dd>
    ${fact("Its site", site ? site + ", where you make the key." : "")}
    ${fact("It goes in", typeof d.where === "string" ? d.where : "")}
    ${fact("Agents see", sees ? sees + ": a stand-in the harness swaps for your key on the way out." : "")}
    ${fact("Its check", typeof d.test === "string" && d.test ? d.test : "None: the key is kept unchecked.")}
    ${fact("Counts as a change", list(pontoStrs(d.changes).concat(pontoStrs(d.always_ask))))}
    ${typeof d.revoke_page === "string" && d.revoke_page ? html`<dt>Revoke it at</dt><dd>${d.revoke_page}${
      typeof d.revoke_flagged === "string" && d.revoke_flagged ? flag("Its page for revoking a key is on " +
        d.revoke_flagged + ", not " + site + ": " + by + " chose it.") : null}</dd>` : null}
    <dt>Your key</dt><dd>Sealed on this phone before it leaves. Only the harness opens it, and keeps it on the machine your agents run on. Nobody in this chat sees it.</dd>
    ${fact("Terms", "Not checked. Make sure " + w.name + " allows this before you connect it.")}
    ${fact("Rules", "Read only, or read and change freely, where only what costs money asks you first.")}
    ${fact(by + " says it's for", d.about ? "“" + String(d.about) + "”" : "")}</dl>${why}`,
    html`<button class="big" data-setupstep="make">Continue</button>${dismiss}${quit}`);
}
// **By hand**: what the service is, where its key goes and how it's checked.
// None of it is a secret: each field is kept with the draft as it's typed.
function pontoFormStep(f, flow, at) {
  const g = f.form;
  const field = (k, label, ph, type = "text", hint = "") => html`<label for=${"ponto-" + k}>${label}</label>
    <${Field} attrs=${{ key: "ponto-" + k, type, id: "ponto-" + k, ["data-ponto" + k.replace(/_/g, "")]: "1", autocapitalize: "off",
      spellcheck: false, placeholder: ph }} value=${String(g[k] || "")}/>${hint ? html`<p class="hint">${hint}</p>` : null}`;
  const place = (k, label, sub) => html`<${Choice} attr="data-ponto-place" value=${k} on=${g.place === k} label=${label} sub=${sub}/>`;
  const how = g.place === "basic" ? field("user", "User name", "api", "text", "The key is the password.")
    : g.place === "query" ? field("qname", "Parameter", "api_key", "text", "The key goes in the address, as ?api_key=…")
    : html`${field("hname", "Header", "Authorization")}${field("tpl", "Its value", "Bearer {}", "text", "{} is where the key goes.")}`;
  // **An API, or an MCP server** (Ponto step 9c): an MCP server is its
  // address, and its tools are listed to check the key.
  const mcp = g.what === "mcp";
  const local = g.what === "local";
  const what = (k, label, sub) => html`<${Choice} attr="data-ponto-what" value=${k} on=${(mcp || local ? g.what : "api") === k}
    label=${label} sub=${sub}/>`;
  const now = (k, on, label, sub) => html`<${Choice} attr="data-ponto-now" value=${k} on=${on} label=${label} sub=${sub}/>`;
  return flow("form", { setupstep: "about" }, "About", at("Service"), html`<h2>About the service</h2>
    ${what("api", "An API", "Your agents send it requests with the key")}
    ${what("mcp", "An MCP server", "Your agents use its tools, which the harness calls with the key")}
    ${what("local", "A program on this machine", "An MCP server the harness installs and runs, in a sandbox")}
    ${field("name", "Its name", mcp || local ? "GitHub's MCP server" : "Forgejo at work")}
    ${field("about", "What agents can do with it", "Our issues and pull requests")}
    ${local ? html`<${Reg} g=${g}/>${field("tool", "Where it comes from", "github:github/github-mcp-server", "text", "mise's name for its " +
      "release: github:, gitlab:, aqua: or ubi:, then its owner and name. Or npm: or pypi: and its package, or " +
      "mcpb: and its bundle's https:// address.")}
      ${field("version", "Its version", "0.20.1", "text", "Exact. It stays at this one until you install another. " +
        "For a bundle, its SHA-256.")}
      ${field("cmd", "How it starts", "github-mcp-server stdio", "text", "Its program's name, then its arguments. " +
        "Nothing for a bundle, whose manifest says.")}
      ${field("vals", "What it's given", "GITHUB_PERSONAL_ACCESS_TOKEN={key}", "text", "NAME=value, with spaces " +
        "between. It's given a stand-in where {key} is, never the key.")}
      ${field("hosts", "The hosts its key goes to", "api.github.com", "text", "Host names only. The key goes to " +
        "these and nowhere else.")}
      ${field("reach", "Other hosts it reaches", "uploads.github.com:443", "text", "Optional: host:port. It reaches " +
        "nothing else.")}
      <div class="sect">How new it may be</div>
      ${now("week", g.now !== true, "Only what's been out a week", "What it needs too. Most poisoned releases are caught within days.")}
      ${now("now", g.now === true, "This version now", "Though it's under a week old. What it needs takes the newest too on npm.")}`
    : mcp ? field("mcp_url", "Its MCP address", "https://mcp.example.com/mcp", "url", "The https:// address its maker " +
      "gives. The key goes to its host and nowhere else, and its tools are listed to check the key.")
      : html`${field("hosts", "Where its API is", "api.example.com", "text", "Host names only, with spaces between two or " +
        "more. The key goes to these and nowhere else.")}
      ${field("private_host", "Or, on your own network", "http://nas.local:8080", "url", "Only for one at home: http:// " +
        "and its port.")}`}
    <div class="sect">Where the key goes</div>
    ${place("header", "In a header", "Authorization: Bearer … is the usual")}
    ${place("basic", "As a Basic password", "With a user name")}
    ${place("query", "In the address", "As a query parameter")}${how}
    ${mcp || local ? null : html`${field("env", "Variables agents find it in", "EXAMPLE_TOKEN", "text", "Optional. Upper case, such as " +
      "EXAMPLE_TOKEN, for the tools that read one.")}
      ${field("test_path", "A check", "/api/v1/user", "text", "Optional: a path on its API that works only with the key. " +
        "Without one, the key is kept unchecked.")}`}`,
    html`<button class="big" data-ponto-next="form" disabled=${pontoFormReady(g) ? null : true}>Next</button>`);
}
// **The Rules once it's connected**, by a key or a sign-in: kept under
// `id`, its card's line first, then the rules to pick, saved with the same
// message as Change rules.
function pontoAdded(f, w, id, note, flow) {
  const last = w.steps.length - 1;
  const done = html`<button class="big" data-ponto-quit=${w.origin} data-ponto-added="1">Done</button><${CloseLine}/>`;
  const now = (id && pontoConnection(id)) || { rule: "read_and_change", groups: false };
  // **What its agents call it, and who may use it** (#1748), once its facts
  // have it: its id, and the line its page shows above the switches.
  const conn = id ? pontoConnection(id) : null;
  const calls = conn ? html`<p class="hint">${"Your agents call it " + conn.id + "."}</p>` : null;
  if (f.saved) {
    const words = PONTO_RULE_WORDS[pontoRule(f.rule)];
    const agents = pontoOwnAgents();
    return flow("saved", { go: w.origin }, w.back, w.steps.length, html`<${Ok} title=${w.name + " is set up"} text=${"Its agents' rule: " +
      words.label.toLowerCase() + (f.groups ? ", in your groups too." : ", in your one-to-ones only.")}/>${calls}${
      conn && agents.length ? html`<${Who} agents=${agents} users=${pontoUsers(conn, agents)}/>` : null}`, done);
  }
  // **Choosing its agents is part of saving it** (#1748): the switches its
  // page has, here, under Advanced and shut as there (#1878). A new one is
  // every agent's: the harness saves it with no list.
  const changed = pontoRule(f.rule) !== pontoRule(now.rule) || !!f.groups !== (now.groups === true);
  return flow("added", { go: w.origin }, w.back, last, html`<p class="note ok">${note || w.name + " is connected."}</p>${calls}
    <h2>What may your agents do with it?</h2>
    <${Rules} rule=${f.rule} groups=${f.groups}
      mcp=${w.kind === "new" && (f.form.what === "mcp" || f.form.what === "local")}/>
    ${conn ? html`<${Use} c=${conn}/>` : null}
    ${f.said ? html`<p class="perr">${String(f.said)}</p>` : null}
    ${id ? null : html`<p class="hint">Change its rules on its page in Setup.</p>`}`,
    f.saving ? html`<p class="hint">Saving…</p>`
      : html`<button class="big" data-ponto-done=${id} disabled=${changed && !id ? true : null}>${changed ? "Save and finish" : "Done"}</button><${CloseLine}/>`);
}
// **Who it's for, where it may be everyone's** (#1830): "Just me" or
// "Everyone on this vilago", offered only where the facts' `everyone` says
// this person may share it -- the operator, on a shareable service: a
// catalog entry's, or a listed local server's form as Setup filled it.
function pontoOffersEveryone(f, w) {
  if (w.kind === "add") return !!w.entry && w.entry.everyone === true;
  const listed = w.kind === "new" && f.form && f.form.curated ? pontoLocalEntry(f.form.curated) : null;
  return !!listed && listed.everyone === true;
}
function ForWhom({ f, w }) {
  if (!pontoOffersEveryone(f, w)) return null;
  const all = f.everyone === true;
  return html`<div class="sect">Who it's for</div>
    <${Choice} attr="data-ponto-for" value="me" on=${!all} label="Just me"/>
    <${Choice} attr="data-ponto-for" value="everyone" on=${all} label="Everyone on this vilago"
      sub="Everyone's agents here can use it. Everyone's searches use your key and your plan."/>`;
}
// **Signing in on another device** (Ponto step 13b): the code to type on the
// provider's own page, then how it ended -- the rules, for a new one. On
// every step while it waits, Start again: after a restart the harness has
// forgotten the sign-in, and a new one ends the one before.
function pontoSignIn(f, w, flow, quit) {
  const at = pontoAt(w, "Sign in");
  const back = w.kind === "signin" ? { go: w.origin } : { setupstep: w.kind === "new" ? "paste" : "about" };
  const label = w.kind === "signin" ? w.back : w.kind === "new" ? "Paste" : "About";
  const s = f.signin;
  const again = html`<button class="quiet" data-ponto-signin="1">Start again</button>`;
  const restart = html`<button class="big" data-ponto-signin="1">Start again</button>`;
  if (!s) {
    return flow("signin-start", back, label, at, html`<h2>${"Sign in to " + w.name + " again"}</h2>
      <p class="lead">${(w.byCode ? "You say yes on " + w.name + "'s own page, then paste back the address it " +
        "ends on." : "You type a code on " + w.name + "'s own page and say yes there.") + " Its rules stay as they are."}</p>`,
      html`<button class="big" data-ponto-signin="1">${w.byCode ? "Start" : "Get a code"}</button>${quit}`);
  }
  const r = s.result;
  if (r && r.ok) return pontoSigned(f, w, r.id, r.said, flow);
  if (r) {
    return flow("signin-no", back, label, at, html`<${Bad} title=${w.kind === "signin" ? "Not signed in again" : w.name + " isn't connected"}
      text=${String(r.said || "It didn't say why.")} note=${w.kind === "signin" ? "The sign-in before is still the one in use." : "Nothing was kept."}/>`,
      html`${restart}${quit}<${CloseLine}/>`);
  }
  if (w.byCode) return pontoCode(f, w, s, flow, back, label, at, again, quit, restart);
  const c = s.code;
  if (!c) {
    return flow("signin-asking", back, label, at, html`<${Wait} title=${"Asking " + w.name + " for a code"}
      text="A short code, to type on its own page." cap="This usually takes a few seconds."/>`, again);
  }
  // **Only the service's own page** is shown, or opened (`pontoVerifies`).
  if (!pontoVerifies(c.verification_uri, w)) {
    return flow("signin-notits", back, label, at, html`<${Bad} title=${"That page isn't " + w.name + "'s"}
      text=${"The page to type the code on should be on " + w.name + "'s own address, so it wasn't opened."} note="Nothing was sent."/>`,
      html`${restart}${quit}`);
  }
  const host = pontoHostOf(c.verification_uri);
  const until = typeof c.expires_at === "number" ? "The code works until " + untilWords(c.expires_at, Date.now()) + ". " : "";
  return flow("signin-code", back, label, at, html`<h2>${"Sign in on " + w.name}</h2>
    <ol class="howto"><li>${"Open " + host + ", and sign in to " + w.name + " there."}</li>
    <li>Enter this code, and say yes to vilago.</li></ol>
    <p class="devcode" data-ponto-code="1">${String(c.user_code)}</p>
    <p class="hint">${(PONTO_COPIED === s.request ? "Copied. " : "") + until + "This waits until you've said yes " +
      "there, then checks it with one small request."}</p>`,
    html`<button class="big" data-ponto-verify="1">${"Open " + host}</button>
    <button class="quiet" data-ponto-copy="1">Copy the code</button>${again}`);
}
// **Signed in**: the rules for a new one, or that it's signed in again.
function pontoSigned(f, w, id, said, flow) {
  if (w.kind !== "signin") return pontoAdded(f, w, typeof id === "string" && PONTO_ID.test(id) ? id : w.id, said, flow);
  return flow("signed-again", { go: w.origin }, w.back, w.steps.length, html`<${Ok} title=${said || w.name + " is signed in again"}
    text="Your agents use it from their next request."/>`,
    html`<button class="big" data-ponto-quit=${w.origin} data-ponto-added="1">Done</button><${CloseLine}/>`);
}
// **Signing in on the service's own page** (Ponto step 14, OAuth's code with
// PKCE): its page to say yes on, then the address it ends on, pasted here and
// sent as `ponto.paste`; then how it ended, as a device's ends. With PKCE the
// code is no use without the verifier, which never leaves the harness, and
// its first paste spends it. **The address is a secret's**: uncontrolled, as
// the key is, and emptied when it's sent.
function pontoCode(f, w, s, flow, back, label, at, again, quit, restart) {
  if (s.paste) {
    return flow("code-checking", back, label, at, html`<${Wait} title=${"Checking with " + w.name}
      text=${"It takes the code to " + w.name + ", and checks what it gives with one small request."}
      cap="This usually takes a few seconds."/>`, again);
  }
  const a = s.authorize;
  if (!a) {
    return flow("code-starting", back, label, at, html`<${Wait} title="Starting the sign-in" text=${"Getting " + w.name + "'s page ready."}
      cap="This usually takes a few seconds."/>`, again);
  }
  if (!pontoVerifies(a.url, w)) {
    return flow("code-notits", back, label, at, html`<${Bad} title=${"That page isn't " + w.name + "'s"}
      text=${"The page to say yes on should be on " + w.name + "'s own address, so it wasn't opened."} note="Nothing was sent."/>`,
      html`${restart}${quit}`);
  }
  const host = pontoHostOf(a.url);
  const until = typeof a.expires_at === "number" ? "It works until " + untilWords(a.expires_at, Date.now()) + ". " : "";
  return flow("code", back, label, at, html`<h2>${"Say yes on " + w.name}</h2>
    <ol class="howto"><li>${"Open " + host + ", sign in to " + w.name + " there, and say yes to vilago."}</li>
    <li>It sends you on to vilago's sign-in page. Copy the address it shows.</li><li>Paste it here.</li></ol>
    <textarea key="ponto-pasted" id="ponto-pasted" data-ponto-pasted="1" rows="3" autocomplete="off" autocapitalize="off"
      spellcheck=${false} aria-label="The address it shows"></textarea>
    ${s.said ? html`<p class="perr">${String(s.said)}</p>` : null}
    <p class="hint">${until + "Only the harness can use it, and only once. Never paste it anywhere else."}</p>`,
    html`<button class="big" data-ponto-open="1">${"Open " + host}</button>
    <button class="big" data-ponto-send="1" disabled=${SETUP_LIVE.pasted ? null : true}>Sign in</button>${again}`);
}
// **How it ended**: the rules once a key works, or why not, as every flow's
// endings say it.
function pontoEnding(f, w, r, flow, quit) {
  const key = KeyCard.endingFor(r).key;
  const said = r.provider && typeof r.provider === "object" ? r.provider : {};
  const done = html`<button class="big" data-ponto-quit=${w.origin} data-ponto-added="1">Done</button><${CloseLine}/>`;
  const again = html`<button class="big" data-setup-again="1">Start again</button>${quit}<${CloseLine}/>`;
  const note = String(said.note || "");
  const bad = (tag, title, text, n, acts) => flow(tag, { go: w.origin }, w.back, pontoAt(w, "Check"),
    html`<${Bad} title=${title} text=${text} note=${n}/>`, acts);
  if (key === "added" && w.kind === "key") {
    return flow("replaced", { go: w.origin }, w.back, w.steps.length, html`<${Ok} title=${note || w.name + "'s key is replaced"}
      text="Your agents use the new one from their next request. Revoke the old one where you made it."/>`, done);
  }
  if (key === "added") {
    // **The id it's kept under**, which a hand-made one's is the harness's.
    const id = typeof said.id === "string" && PONTO_ID.test(said.id) ? said.id : w.kind === "add" ? w.id : "";
    return pontoAdded(f, w, id, note, flow);
  }
  if (key === "refused") {
    return bad("refused", w.kind === "key" ? "The key wasn't replaced" : w.name + " isn't connected", String(said.reason || "It wasn't kept."),
      w.kind === "key" ? "The old key is still the one in use." : "Nothing was kept.", again);
  }
  if (key === "expiredPost") {
    return bad("expiredpost", "This took too long", "The harness keeps a seal for a day, and this one closed before anything was kept.",
      "Your key wasn't used for anything here.", again);
  }
  if (key === "spent") {
    return bad("spent", "Already used", "Each seal works once. If " + w.name + " isn't connected yet, start again.",
      "Your key wasn't used for anything here.", again);
  }
  if (key === "unavailable") {
    return bad("unavailable", "Something on our side isn't working", "This isn't anything you did, and your key is fine.",
      "Your agent will come back to you when it's fixed.", html`${quit}<${CloseLine}/>`);
  }
  return bad("invalid-ending", "This isn't valid", "Don't paste your key again. Revoke the one you made" +
    (w.kind === "new" ? "" : " on " + w.name) + ": nothing was kept.", "This isn't something you did.", html`${quit}<${CloseLine}/>`);
}
// **What its person fills in beside the key** (#1443), kept with the draft
// as it's typed: none of it is the key.
function Asks({ f, asks }) {
  const input = (k, type, field, ph) => html`<${Field} attrs=${{ key: "ponto-" + k, type, id: "ponto-" + k, ["data-ponto-" + k]: "1",
    autocomplete: "off", autocapitalize: "off", spellcheck: false, ...(ph ? { placeholder: ph } : {}) }} value=${String(f[field] || "")}/>`;
  return html`${asks.username ? html`<label for="ponto-username">${asks.username.label}</label>${input("username", "email", "ask_username")}` : null}
    ${asks.site ? html`<label for="ponto-site">${asks.site.label}</label>${input("site", "text", "ask_site", "your-site" + asks.site.domain)}
      <p class="hint">${"Its name, the part before " + asks.site.domain + "."}</p>` : null}
    ${asks.host ? html`<label for="ponto-server">${asks.host.label}</label>${input("server", "url", "ask_host", "server.example.org")}
      <p class="hint" id="ponto-server-hint">${pontoServerHint(f.ask_host, asks.host.path)}</p>` : null}
    ${asks.value ? html`<label for="ponto-value">${asks.value.label}</label>${input("value", "text", "ask_value")}` : null}
    ${asks.region ? html`<label for="ponto-region">${asks.region.label}</label>${input("region", "text", "ask_region", "us-east-1")}
      <p class="hint">Where your agents' tools work when they name no region. Left empty, they name one each time.</p>` : null}`;
}
// `pontoDraftedHostsHtml`'s: the hosts an agent chose that the registry
// doesn't name.
function DraftedHosts({ g, keyed }) {
  if (!g || !g.drafted) return null;
  const chose = pontoSplit(g.hosts).filter((h) => pontoStrs(g.draftedhosts).includes(h));
  if (!chose.length) return null;
  const by = String(g.draftedby || "Your agent");
  const it = chose.length > 1 ? "them" : "it";
  return html`<p class="perr">${keyed ? "Your key goes to " + pontoAnd(chose) + ": " + by + " chose " + it +
    ", and the registry doesn't say where." : "It reaches " + pontoAnd(chose) + ": " + by + " chose " + it + "."}</p>`;
}
// A drafted service's key steps, each link's domain shown (`pontoStepWords`).
function KeySteps({ steps }) {
  return Array.isArray(steps) ? html`<ol class="steps">${pontoStepWords(steps).map((t) => html`<li>${t}</li>`)}</ol>` : null;
}
// Where an agent found a drafted service (`pontoDraftFromWords`).
function DraftFrom({ d }) {
  const t = pontoDraftFromWords(d);
  return t ? html`<p class="hint">${t}</p>` : null;
}
// **The MCP registry, on a local server's form** (Ponto step 10c1):
// `pontoRegHtml`'s, as a block. Its search box is kept with the draft as
// it's typed (`regq`), as the form's fields are.
function Reg({ g }) {
  // **A draft's server, looked up once** (Ponto step 10c3): by the name its
  // agent gave, as the registry has it.
  // **A listed local server's, too** (Ponto step 10c4), whose one way is
  // put in the form when it comes.
  const auto = g.drafted || (g.curated ? "local:" + g.curated : null);
  if (auto && PONTO_REG_ASKED !== auto && (!PONTO_REG || PONTO_REG.said !== null)) {
    PONTO_REG_ASKED = auto;
    pontoRegLook(g.regq, g.curated && /^(npm|pypi):/.test(String(g.regq)) ? String(g.regq) : undefined);
  }
  const r = PONTO_REG;
  const going = !!r && r.said === null;
  const by = String(g.draftedby || "Your agent");
  const head = html`<div class="sect">Find it in the MCP registry</div>
    <${Field} attrs=${{ key: "ponto-regq", type: "text", id: "ponto-regq", "data-pontoregq": "1", autocapitalize: "off", spellcheck: false,
      placeholder: "memory, or io.github.owner/server" }} value=${String(g.regq || "")}/>
    <button class="small" data-ponto-reg="1" disabled=${going || null}>Look it up</button>
    ${g.drafted ? html`<p class="note">${"Drafted by " + String(g.draftedby || "your agent") + " as " + String(g.regq) +
      ". Its name, hosts and settings are its word: check them, and what the registry gives."}</p>` : null}`;
  if (!r) return html`${head}<p class="hint">Or say where it comes from yourself, below.</p>`;
  if (going) return html`${head}<p class="hint">Asking the MCP registry…</p>`;
  return html`${head}${r.said ? html`<p class=${r.ok ? "hint" : "perr"}>${String(r.said)}</p>` : null}
    ${r.servers.map((s, i) => html`<div class="sect">${(s.title || s.name) + " " + (s.version || "")}</div>
      <p class="hint">${s.name + ", published by " + pontoPublisher(s.publisher) + "."}</p>${s.about ? html`<p>${s.about}</p>` : null}
      ${(Array.isArray(s.ways) ? s.ways : []).map((w, j) => html`<p class="hint">${String(w.tool) + " " + String(w.version)}</p>${
        typeof w.refused === "string" ? html`<p class="perr">${w.refused}</p>`
          : html`<button class="small" data-ponto-reg-use=${i + ":" + j}>Use this</button>`}`)}`)}
    ${r.used ? html`<p class="note ok">${"Filled in from " + r.used.s.name + ", as the registry gives it. Check it, and " +
      "say the hosts its key goes to, which the registry doesn't."}</p>
      ${(Array.isArray(r.used.w.needs) ? r.used.w.needs : []).map((n) => html`<p class="hint">${"It needs " + String(n.name) +
        (n.about ? ": " + String(n.about) : "") + ". Add it."}</p>`)}
      ${pontoStrs(r.used.w.said).map((t) => html`<p class="hint">${t}</p>`)}
      ${g.drafted ? pontoWords(g.agentvals).map((m) => {
        // **The draft's settings, said as its agent's** (j2's F1 on #1501):
        // both values where one replaced the registry's, and one where the
        // registry puts the key, not used.
        const name = m.split("=")[0];
        const reg = pontoStrs(r.used.w.env).find((v) => v.split("=")[0] === name);
        return html`<p class="perr">${reg && reg.includes("{key}") ? m + " is " + by + "'s, and isn't used: the registry " +
          "puts your key there." : reg && reg !== m ? m + " is " + by + "'s; the registry gives " + reg.slice(name.length + 1) +
          "." : m + " is " + by + "'s."}</p>`;
      }) : null}
      ${!/^mcpb:/.test(String(r.used.w.tool)) && typeof r.used.w.program !== "string" && pontoStrs(r.used.w.args).length
        ? html`<p class="hint">${"After its program, its arguments: " + pontoStrs(r.used.w.args).join(" ")}</p>` : null}` : null}`;
}


// **What's sealed beside the key**: `pontoSealed`'s, with `everyone: true`
// where it's offered and chosen (#1830). The harness refuses it otherwise.
function pontoSealedFor(f, w) {
  const s = pontoSealed(f, w);
  return f.everyone === true && pontoOffersEveryone(f, w) ? { ...s, everyone: true } : s;
}
// **Where a sign-in's page is**: its https:// address's host, or "".
function pontoHostOf(u) {
  const m = /^https:\/\/([A-Za-z0-9.-]+)(?:[/?#][\x21-\x7e]*)?$/.exec(String(u || ""));
  return m ? m[1].toLowerCase() : "";
}
// **The page the card sends the person to is the provider's own**: on one
// of its hosts, as the facts give them, as Codex's is on OpenAI's.
function pontoVerifies(u, w) {
  const host = pontoHostOf(u);
  // Where its sign-in may send the person (step 13b3: Microsoft's page isn't
  // one of its key's hosts), then its hosts.
  const hosts = pontoStrs((w.entry && w.entry.sign_in_hosts) || []).concat(pontoStrs((w.entry && w.entry.hosts) || []),
    pontoStrs((w.conn && w.conn.hosts) || []), pontoStrs(w.hosts || []));
  return !!host && hosts.includes(host);
}
// The code on the clipboard, where there is one. It's on the screen either
// way, to be typed.
let PONTO_COPIED = null;
function copyPontoCode(s) {
  const clip = typeof navigator !== "undefined" && navigator.clipboard;
  if (!s || !s.code || !clip || typeof clip.writeText !== "function") return;
  clip.writeText(s.code.user_code).then(() => {
    PONTO_COPIED = s.request;
    scheduleRender();
  }, () => {});
}
// A query's value by its name, decoded; `null` where it isn't there.
function pontoParam(query, name) {
  for (const part of String(query || "").split("&")) {
    const i = part.indexOf("=");
    if ((i < 0 ? part : part.slice(0, i)) !== name) continue;
    try { return decodeURIComponent((i < 0 ? "" : part.slice(i + 1)).replace(/\+/g, " ")); } catch (e) { return null; }
  }
  return null;
}
// **The address vilago's sign-in page shows** (Ponto step 14): where the
// service sent the person back to, with its code, `state` and `iss`. It must
// be at `ponto.authorize`'s `relay`, with the `state` its page carried. The
// harness checks both again, and `iss`. The spaces and line breaks a copy
// picks up go.
function pontoCallback(text, a, name) {
  const t = String(text || "").replace(/\s+/g, "");
  const split = (u) => {
    const m = /^(https?:\/\/[^?#]+)\?([^#]*)$/.exec(u);
    return m ? { at: m[1], q: m[2] } : null;
  };
  const asked = split(String(a.url || ""));
  const got = split(t);
  const isnt = { why: "That isn't the address vilago's sign-in page shows. Copy all of it there, and paste it here." };
  if (!asked || !got || got.at !== a.relay) return isnt;
  const error = pontoParam(got.q, "error");
  if (error !== null) return { why: name + " said no (" + error + "). Start again to sign in." };
  if (!pontoParam(got.q, "code") || !pontoParam(got.q, "state")) return isnt;
  if (pontoParam(got.q, "state") !== pontoParam(asked.q, "state")) {
    return { why: "That's from another sign-in. Paste the address this one ends on, or start again." };
  }
  return { address: t };
}
function pontoAt(w, s) { return Math.max(0, w.steps.indexOf(s)); }
// **One signed in to, not pasted**: on another device (step 13b) or on the
// service's own page (step 14).
function pontoSignedIn(c) { return c.engine === "device_grant" || c.engine === "code_with_pkce"; }
// Leave the flow for `to`, done with its draft.
function finishPonto(to, added) {
  FINISHED_FLOW = !!added && String(to).startsWith("row-");
  SETUPF = { done: true };
  keepSetup();
  SETUPF = null;
  go(to);
}
// What a key field holds, as the page may know it: "ok" for one that looks
// complete, "bad" for one that doesn't, "" for none. Never the key.
function pontoKeyState(v) {
  return pontoKey(v) ? "ok" : String(v || "").trim() ? "bad" : "";
}
function wirePonto(list) {
  const all = (sel) => Array.from(list.querySelectorAll(sel));
  const f = SETUPF;
  if (!f || f.flow !== "ponto") return;
  const w = pontoWhat(f);
  for (const b of all("[data-setupstep]")) b.onclick = () => { SETUP_LIVE.sendFailed = false; setupStep(b.dataset.setupstep); };
  for (const b of all("[data-ponto-keys]")) b.onclick = () => {
    if (!w.page) return;
    if (b.dataset.pontoKeys === "away") setupStep("away");
    window.open(w.page, "_blank");
  };
  for (const b of all("[data-ponto-quit]")) b.onclick = () => finishPonto(b.dataset.pontoQuit, "pontoAdded" in b.dataset);
  // **Who it's for** (#1830): marked where it's drawn, not drawn again, so a
  // key already pasted stays in its field.
  // Drawn again by Preact now (#1869 PR 4a), which leaves the key field as
  // it is.
  for (const r of all("[data-ponto-for]")) r.onclick = () => {
    f.everyone = r.dataset.pontoFor === "everyone";
    keepSetup();
    render();
  };
  // **Which agents may use it** (#1748), chosen as it's saved.
  wirePontoUse(list);
  // **Sign in** (Ponto step 13b): a new request each time, which ends any
  // sign-in before it; its rules are the safe ones until it's connected.
  for (const b of all("[data-ponto-signin]")) b.onclick = () => {
    const request = newRequestId();
    Object.assign(f, { step: "signin", how: "signin", signin: { request, code: null, result: null, authorize: null,
      paste: null, said: "" } });
    keepSetup();
    // By its address (step 11c): a new one's form and the hosts shown, or
    // its id.
    send({ v: 1, kind: "ponto.sign_in", request, ...(w.kind === "new" ? { form: f.probe.form, hosts: w.hosts }
      : { [w.byAddress ? "id" : "catalog"]: w.id }), rule: pontoRule(f.rule), groups: !!f.groups });
    render();
  };
  for (const b of all("[data-ponto-paste]")) b.onclick = () => {
    Object.assign(f, { how: null, signin: null });
    setupStep("make");
  };
  for (const b of all("[data-ponto-verify]")) b.onclick = () => {
    const c = f.signin && f.signin.code;
    if (!c || !pontoVerifies(c.verification_uri, w)) return;
    const u = c.verification_uri_complete && pontoVerifies(c.verification_uri_complete, w) ? c.verification_uri_complete
      : c.verification_uri;
    window.open(u, "_blank");
  };
  for (const b of all("[data-ponto-copy]")) b.onclick = () => copyPontoCode(f.signin);
  // **The service's own page, and the address it ends on** (step 14): the
  // page only where it's the service's; the address only where it's this
  // sign-in's, and the field emptied either way.
  for (const b of all("[data-ponto-open]")) b.onclick = () => {
    const a = f.signin && f.signin.authorize;
    if (a && pontoVerifies(a.url, w)) window.open(a.url, "_blank");
  };
  const pasted = all("[data-ponto-pasted]")[0];
  const sendCode = all("[data-ponto-send]")[0];
  if (pasted && sendCode) {
    // **Whether there's an address, never what it says** (#1869 PR 4a): the
    // view draws Sign in on or off from it.
    pasted.oninput = () => { SETUP_LIVE.pasted = !!String(pasted.value).trim(); render(); };
    sendCode.onclick = () => {
      const s = f.signin;
      if (!s || !s.authorize || s.paste || !String(pasted.value).trim()) return;
      const got = pontoCallback(pasted.value, s.authorize, w.name);
      pasted.value = "";
      SETUP_LIVE.pasted = false;
      s.said = got.why || "";
      if (!got.why) {
        s.paste = newRequestId();
        // By its address, the connection's id its page named (step 11c).
        send({ v: 1, kind: "ponto.paste", request: s.paste, [w.byAddress ? "id" : "catalog"]: s.authorize.id || w.id,
          blob: got.address });
      }
      keepSetup();
      render();
    };
  }
  for (const b of all("[data-ponto-register]")) b.onclick = () => {
    const r = w.entry && w.entry.register;
    if (r && pontoHostOf(r.page)) window.open(String(r.page), "_blank");
  };
  for (const b of all("[data-ponto-page]")) b.onclick = () => finishPonto("setup-ponto-row-" + b.dataset.pontoPage, false);
  // **Dismiss a draft** (Ponto step 6b): once, until the harness answers.
  for (const b of all("[data-ponto-dismiss]")) b.onclick = () => {
    const id = b.dataset.pontoDismiss;
    const was = PONTO_DISMISSED.get(id);
    if (!PONTO_DRAFT_ID.test(id) || (was && (was.said === null || was.ok === true))) return;
    const request = newRequestId();
    PONTO_DISMISSED.set(id, { request, said: null, ok: null, name: w.name });
    send({ v: 1, kind: "ponto.dismiss", request, id });
    render();
  };
  // The person's own address, kept with the draft as it's typed.
  const host = all("[data-pontohost]")[0];
  const next = (k) => all("[data-ponto-next]").find((b) => b.dataset.pontoNext === k);
  if (host && next("address")) {
    host.oninput = () => { f.private_host = String(host.value); keepSetup(); render(); };
    next("address").onclick = () => {
      if (!pontoAddressOk(w, f.private_host)) return;
      f.private_host = String(f.private_host).trim();
      setupStep("make");
    };
  }
  // The form, kept with the draft as it's typed: nothing in it is a secret.
  for (const k of PONTO_FIELDS) {
    const el = all("[data-ponto" + k.replace(/_/g, "") + "]")[0];
    if (!el) continue;
    el.oninput = () => {
      f.form[k] = String(el.value);
      keepSetup();
      render();
    };
  }
  for (const r of all("[data-ponto-place]")) r.onclick = () => { f.form.place = r.dataset.pontoPlace; keepSetup(); render(); };
  for (const r of all("[data-ponto-now]")) r.onclick = () => { f.form.now = r.dataset.pontoNow === "now"; keepSetup(); render(); };
  // **The MCP registry, asked** (Ponto step 10c1); a way used, or its
  // server asked for by name first when a search left its program to npm.
  for (const b of all("[data-ponto-reg]")) b.onclick = () => { pontoRegLook(f.form.regq); render(); };
  for (const b of all("[data-ponto-reg-use]")) b.onclick = () => {
    const [i, j] = String(b.dataset.pontoRegUse).split(":").map(Number);
    const r = PONTO_REG;
    const s = r && r.said !== null && r.servers[i];
    const w = s && Array.isArray(s.ways) ? s.ways[j] : null;
    if (!w || typeof w.refused === "string") return;
    if (/^npm:/.test(String(w.tool)) && typeof w.program !== "string" && !String(r.query).includes("/") &&
      !/^(npm|pypi):/.test(String(r.query))) {
      pontoRegLook(s.name, String(w.tool));
    } else {
      pontoRegUse(f.form, s, w);
      keepSetup();
    }
    render();
  };
  for (const r of all("[data-ponto-what]")) r.onclick = () => {
    f.form.what = ["mcp", "local"].includes(r.dataset.pontoWhat) ? r.dataset.pontoWhat : "api";
    keepSetup();
    render();
  };
  if (next("form")) {
    next("form").onclick = () => {
      if (!pontoFormReady(f.form)) return;
      // **An MCP server, looked at first** (Ponto step 11c), each time: the
      // form the sign-in sends, the server, what it's for and its address.
      const { name, about, mcp_url } = pontoForm(f.form);
      Object.assign(f, { how: null, probe: f.form.what === "mcp" && { request: newRequestId(), form: { name, about, mcp_url } } });
      if (f.probe) send({ v: 1, kind: "ponto.probe", ...f.probe });
      setupStep("paste");
    };
  }
  // **The key field**: its value is read here and nowhere else, and the
  // field is emptied once it is sealed.
  const key = all("[data-setupkey]")[0];
  const submit = all("[data-setup-submit]")[0];
  // **What its person fills in beside the key** (#1443): kept as typed, and
  // the key isn't sent without it. The view draws Connect on or off, and
  // the server's hint, from what's kept (#1869 PR 4a).
  const asks = pontoAsksNow(w, f);
  for (const [sel, field] of [["[data-ponto-username]", "ask_username"], ["[data-ponto-site]", "ask_site"],
    ["[data-ponto-value]", "ask_value"], ["[data-ponto-server]", "ask_host"], ["[data-ponto-region]", "ask_region"]]) {
    for (const i of all(sel)) {
      i.oninput = () => {
        f[field] = String(i.value);
        keepSetup();
        render();
      };
    }
  }
  // **Connect, with no key** (Ponto step 10c2): its form sealed alone.
  if (!key && submit && submit.dataset.keyless === "1") {
    submit.onclick = () => {
      const b = setupBundle(f);
      if (!b || !b.c || !pontoKeyless(f.form)) return;
      let update;
      try { update = sealPonto(b.c, "", pontoSealedFor(f, w)); } catch (e) {
        SETUP_LIVE.tooLong = !!e && e.message === "too long";
        render();
        return;
      }
      sendSealed(update, b.c.handoff);
    };
  }
  if (key && submit) {
    // **Whether the key looks complete, never what it is** (#1869 PR 4a):
    // the view draws Connect and its hint from it.
    key.oninput = () => { SETUP_LIVE.keyState = pontoKeyState(key.value); render(); };
    submit.onclick = () => {
      const b = setupBundle(f);
      const v = pontoKey(key.value);
      if (!v || !b || !b.c || !pontoAsksFilled(f, asks)) return;
      let update;
      try { update = sealPonto(b.c, v, pontoSealedFor(f, w)); } catch (e) {
        SETUP_LIVE.tooLong = !!e && e.message === "too long";
        render();
        return;
      }
      key.value = "";
      SETUP_LIVE.keyState = "";
      sendSealed(update, b.c.handoff);
    };
  }
  // **What the view was drawn from matches the fields** (#1869 PR 4a): a key
  // field drawn afresh is empty, and one carried over keeps what's in it, so
  // Connect and Sign in follow the fields, not what was last typed.
  const keyNow = key ? pontoKeyState(key.value) : "";
  const pastedNow = !!(pasted && String(pasted.value).trim());
  if (keyNow !== (SETUP_LIVE.keyState || "") || pastedNow !== !!SETUP_LIVE.pasted) {
    SETUP_LIVE.keyState = keyNow;
    SETUP_LIVE.pasted = pastedNow;
    scheduleRender();
  }
  for (const b of all("[data-setup-again]")) b.onclick = () => {
    Object.assign(SETUPF, { step: "paste", nonce: newRequestId(), handoff: null, saving: null, said: "", saved: false });
    keepSetup();
    render();
  };
  // **The rules, once the key works**: saved with the same message as
  // Change rules, or left as they are.
  for (const r of all("[data-ponto-rule]")) r.onclick = () => { f.rule = r.dataset.pontoRule; f.said = ""; keepSetup(); render(); };
  for (const s of all("[data-ponto-groups]")) s.onclick = () => { f.groups = !f.groups; f.said = ""; keepSetup(); render(); };
  for (const b of all("[data-ponto-done]")) b.onclick = () => {
    const id = b.dataset.pontoDone;
    const now = (id && pontoConnection(id)) || { rule: "read_and_change", groups: false };
    if (pontoRule(f.rule) === pontoRule(now.rule) && !!f.groups === (now.groups === true)) {
      finishPonto(w.origin, true);
      return;
    }
    if (!id || f.saving) return;
    const request = newRequestId();
    Object.assign(f, { saving: request, said: "" });
    keepSetup();
    send({ v: 1, kind: "ponto.rules", request, id, rule: pontoRule(f.rule), groups: !!f.groups });
    render();
  };
}

