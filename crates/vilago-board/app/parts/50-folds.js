// **A fold kept open or shut** across a redraw (#1022 PR 3; t4389).
function wireFolds(list) {
  for (const d of list.querySelectorAll("[data-fold]")) d.ontoggle = () => {
    if (d.open) FOLDS.add(d.dataset.fold);
    else FOLDS.delete(d.dataset.fold);
  };
}
// **The Pebble ring's wiring** (#1023): its acts, and the agent its notes go to --
// picked before a link is made, sent at once once it is connected. Moved from
// `wireSetup` (#1702), body as it was.
function wirePebble(list) {
  const all = (sel) => Array.from(list.querySelectorAll(sel));
  // **The Pebble ring** (#1023): its acts, and the agent its notes go to --
  // picked before a link is made, sent at once once it is connected.
  for (const b of all("[data-pebble-act]")) b.onclick = () => {
    const f = pebbleFacts();
    const act = b.dataset.pebbleAct;
    const agent = act === "disconnect" ? null
      : act === "connect" ? PEBBLE.picked || (f && f.agent) || (agentsOf()[0] || {}).agent
      : pebbleTo(f);
    pebbleSend("pebble." + act, agent);
  };
  for (const b of all("[data-pebble-agent]")) b.onclick = () => {
    const f = pebbleFacts();
    const agent = b.dataset.pebbleAgent;
    if (f && f.on && f.tested) {
      if (agent !== f.agent) pebbleSend("pebble.agent", agent);
      return;
    }
    PEBBLE.picked = agent;
    render();
  };
}

// **A website login's wiring** (#1110 2c): a login's page, and its acts. Moved
// from `wireSetup` (#1702), body as it was.
function wireSiteLogins(list) {
  const all = (sel) => Array.from(list.querySelectorAll(sel));
  // **Website logins** (#1110 2c): a login's page, and its acts.
  for (const b of all("[data-site-page]")) b.onclick = () => go("setup-site-" + b.dataset.sitePage);
  for (const b of all("[data-site-remove]")) b.onclick = () => {
    const id = b.dataset.siteRemove;
    if (siteLeaving(id)) return;
    const request = newRequestId();
    DISCONNECT.set("site|" + id, { request, said: null });
    send({ v: 1, kind: "connection.disconnect", request, connection: "site", account: id });
    render();
  };
}

// **The connections list's wiring** (Ponto step 5): a connection's page.
// Moved from `wireSetup` (#1702), body as it was.
function wirePontoList(list) {
  const all = (sel) => Array.from(list.querySelectorAll(sel));
  // **Ponto's connections** (step 5): a connection's page, and the SSH page
  // an SSH connection opens from the services card.
  for (const b of all("[data-ponto-page]")) b.onclick = () => go("setup-ponto-row-" + b.dataset.pontoPage);
  for (const b of all("[data-ssh-page]")) b.onclick = () => go("setup-ssh-row-" + b.dataset.sshPage);
  for (const b of all("[data-ssh-new]")) b.onclick = () => { sshReset(); go("setup-ssh-new"); };
  // **The paste-a-link box, and a job's Cancel** (#1808). https:// only —
  // the harness refuses the rest, and says so beside the box; a refusal
  // arrives as a `ponto.result` with the request's answer.
  const input = all("[data-ponto-link]")[0];
  const goBtn = all("[data-ponto-go]")[0];
  if (input) input.oninput = () => {
    // **Kept as typed** (#1808): a redraw carries what was pasted, and clears
    // a refusal that no longer applies.
    PONTO_TYPED_LINK.link = input.value;
    if (PONTO_TYPED_LINK.refused) PONTO_TYPED_LINK.refused = null;
  };
  if (input && goBtn) {
    goBtn.onclick = () => {
      const link = String(input.value || "").trim();
      if (!pontoLinkOk(link)) {
        PONTO_TYPED_LINK.refused = "Only a link that starts with https:// can be looked into.";
        PONTO_TYPED_LINK.link = link;
        keepSetup();
        render();
        return;
      }
      PONTO_TYPED_LINK.link = link;
      PONTO_TYPED_LINK.refused = null;
      send({ v: 1, kind: "ponto.connect", request: newRequestId(), link });
      render();
    };
  }
  for (const b of all("[data-ponto-cancel]")) {
    b.onclick = () => {
      send({ v: 1, kind: "ponto.connect_cancel", request: newRequestId(), id: b.dataset.pontoCancel });
      render();
    };
  }
  // **A drafted job's Look** opens its kind's template, by the draft's kind
  // (#1808): the key page for a pasted-key draft, the local page for a
  // local one — the same page a catalog service of that kind gets.
  for (const b of all("[data-ponto-draft-open]")) {
    const job = pontoConnecting().find((j) => j.id === b.dataset.pontoDraftOpen);
    const d = job && typeof job.draft === "string" ? pontoDraft(job.draft) : null;
    if (d && d.kind === "local") {
      b.onclick = () => { SETUPF = null; keepSetup(); go("setup-ponto-draft-" + d.id); };
    } else if (d) {
      b.onclick = () => { go("setup-ponto-draftkey-" + d.id); };
    }
  }
}

// **The key card's flow tail** (#805): steps, keys, IMAP, done, Bluesky's
// handle, a website login's site, a Change's username, and the key field.
// Moved from `wireSetup` (#1702). `all` is the helper the shared part had,
// and `P` is the flow's provider. **Drawn by Preact** (#1869 PR 4b-2): the
// wiring writes nothing into what it draws. What isn't a secret is kept with
// the draft as it's typed, and drawn from there; the secrets stay in their
// fields, and the page keeps only what `keyCheck` makes of them.
function wireKeyFlow(list, sc, all, P) {
  const w = setupWords(SETUPF.flow);
  for (const b of all("[data-setupstep]")) b.onclick = () => { SETUP_LIVE.sendFailed = false; setupStep(b.dataset.setupstep); };
  for (const b of all("[data-setup-keys]")) b.onclick = () => { setupStep("away"); window.open(P.keysUrl, "_blank"); };
  for (const b of all("[data-setup-keys-only]")) b.onclick = () => window.open(P.keysUrl, "_blank");
  // Gmail's IMAP settings (#1274): the step stays, saying they're open.
  for (const b of all("[data-setup-imap]")) b.onclick = () => { setupStep("limit-open"); window.open(P.imapUrl, "_blank"); };
  for (const b of all("[data-setup-imap-only]")) b.onclick = () => window.open(P.imapUrl, "_blank");
  // **Setup's question after mail is set up** (#2019, step 3).
  for (const b of all("[data-mail-drafts]")) b.onclick = () => {
    askMailDrafts(mailDraftsKey(), b.dataset.mailDrafts === "yes");
    render();
  };
  for (const b of all("[data-setup-done]")) b.onclick = () => {
    const to = b.dataset.setupDone;
    const v = SETUPF.handoff ? KeyCard.derive({ handoff: SETUPF.handoff }, HANDOFF_UPDATES) : null;
    FINISHED_FLOW = !!(v && v.result && KeyCard.endingFor(v.result).key === "added" && to.startsWith("row-"));
    SETUPF = { done: true };
    keepSetup();
    SETUPF = null;
    go(to);
  };
  // **What isn't a secret, kept with the draft as it's typed**: Bluesky's
  // handle (#892), a website login's address and username (#1110 2c), a
  // Change's username; your Ollama's address only for the page.
  const kept = (hook, k) => {
    const n = all("[" + hook + "]")[0];
    if (n) n.oninput = () => { SETUPF[k] = String(n.value); keepSetup(); render(); };
  };
  kept("data-setuphandle", "handle");
  kept("data-setupurl", "url");
  kept("data-setupuser", "user");
  kept("data-setupchangeuser", "user");
  for (const b of all("[data-setup-handle-next]")) b.onclick = () => {
    const v = KeyCard.validateHandle(SETUPF.handle || "");
    if (!v.complete) return;
    SETUPF.handle = v.handle;
    setupStep("make");
  };
  for (const b of all("[data-setup-site-next]")) b.onclick = () => {
    const a = KeyCard.validateSiteAddress(SETUPF.url || ""), u = KeyCard.validateSiteUser(SETUPF.user || "");
    if (!a.complete || !u.complete) return;
    Object.assign(SETUPF, { url: a.url, user: u.user });
    setupStep("password");
  };
  for (const b of all("[data-setup-again]")) b.onclick = () => {
    const row = SETUPF.row;
    SETUPF = { flow: SETUPF.flow, step: P.takes === "address" ? "where" : P.takes === "site-login" ? "password" : "paste",
      nonce: newRequestId(), row, handoff: null, done: false, handle: SETUPF.handle, url: SETUPF.url, user: SETUPF.user,
      login: SETUPF.login || null };
    keepSetup();
    render();
  };
  // **The key field**: its value is read here and nowhere else, and the
  // field is emptied once it is sealed.
  const key = all("[data-setupkey]")[0];
  const acct = all("[data-setupacct]")[0];
  const submit = all("[data-setup-submit]")[0];
  const bundle = () => setupBundle(SETUPF);
  const check = () => (key ? keyCheck(w, SETUPF, key.value, acct ? acct.value : "") : "");
  if (key && submit) {
    key.oninput = () => { SETUP_LIVE.keyState = check(); render(); };
    if (acct) acct.oninput = key.oninput;
    submit.onclick = () => {
      const b = bundle();
      if (!b || !b.c || check() !== "ok") return;
      let update;
      try {
        // iCloud Mail & Calendar (#1017) and Gmail & Calendar (#806): the
        // address and the password, sealed together. A website login (#1110
        // 2c): the password as typed, with the address and the username the
        // draft keeps, or with the login's id. Bluesky (#892): with the
        // handle the draft keeps.
        update = (w.icloud ? KeyCard.newIcloudSubmit(b.c, SETUPF.flow, acct.value, key.value)
          : w.gmail ? KeyCard.newAppPasswordSubmit(b.c, SETUPF.flow, acct.value, key.value)
          : w.site ? KeyCard.newSiteSubmit(b.c, SETUPF.flow, SETUPF.login ? { id: SETUPF.login, user: SETUPF.user || "" }
            : { url: SETUPF.url || "", user: SETUPF.user || "" }, key.value)
          : w.bluesky ? KeyCard.newBlueskySubmit(b.c, SETUPF.flow, SETUPF.handle || "", key.value)
          : KeyCard.newSubmit(b.c, SETUPF.flow, KeyCard.validateKey(SETUPF.flow, key.value).stripped)).update;
      } catch (e) {
        if (w.site) {
          SETUP_LIVE.tooLong = !!e && e.message === "too long";
          render();
        }
        return;
      }
      key.value = "";
      SETUP_LIVE.keyState = "";
      sendSealed(update, b.c.handoff);
    };
  }
  // **What the view was drawn from matches the fields** (as `wirePonto`): a
  // field drawn afresh, empty, can't leave Add on.
  const now = check();
  if (key && now !== (SETUP_LIVE.keyState || "")) {
    SETUP_LIVE.keyState = now;
    scheduleRender();
  }
  const addr = all("[data-setupaddr]")[0];
  const list1 = all("[data-setup-list]")[0];
  if (addr && list1) {
    addr.oninput = () => { SETUP_LIVE.addr = String(addr.value); render(); };
    list1.onclick = () => {
      const b = bundle();
      if (!b || !b.c || !String(addr.value).trim()) return;
      SETUP_LIVE.listFrom = KeyCard.deriveModels(b.c, HANDOFF_UPDATES).asks;
      SETUP_LIVE.listFailed = false;
      SETUP_LIVE.pick = 0;
      const from = SETUP_LIVE.listFrom;
      const fail = () => { if (SETUP_LIVE.listFrom === from) { SETUP_LIVE.listFrom = null; SETUP_LIVE.listFailed = true; setupStep("where"); } };
      setTimeout(fail, LANDS_WITHIN_MS);
      setupStep("pick");
      try {
        const p = window.webxdc.sendUpdate(KeyCard.listModels(b.c, addr.value), "");
        if (p && typeof p.then === "function") p.catch(fail);
      } catch (e) { fail(); }
    };
  }
  for (const r of all("[data-setup-model]")) r.onclick = () => { SETUP_LIVE.pick = Number(r.dataset.setupModel); render(); };
  for (const c of all("[data-setup-check]")) c.onclick = () => {
    // Once: a draft sent is sent (#1869 PR 4b-2).
    if (SETUPF.handoff) return;
    const b = bundle();
    const m = b && b.c ? KeyCard.deriveModels(b.c, HANDOFF_UPDATES).models : null;
    const model = m && m.models[SETUP_LIVE.pick];
    if (typeof model !== "string") return;
    let update;
    try { update = KeyCard.newAddressSubmit(b.c, SETUPF.flow, m.address, model).update; } catch (e) { return; }
    sendSealed(update, b.c.handoff);
  };
}

function wireSetup(list, sc) {
  const all = (sel) => Array.from(list.querySelectorAll(sel));
  wireFolds(list);
  // **A secret's show** (#1869 PR 4b-2): drawn from the page's word, which a
  // new flow forgets, never written into the field or the button.
  for (const b of all("[data-setup-show]")) b.onclick = () => { SETUP_LIVE.shown = !SETUP_LIVE.shown; render(); };
  // **An MCP server** (t4389): Another service, with An MCP server picked
  // while it's still being described.
  for (const b of all("[data-ponto-mcp]")) b.onclick = () => {
    openPonto("new", null);
    if (SETUPF.step === "about" || SETUPF.step === "form") {
      SETUPF.form.what = "mcp";
      keepSetup();
    }
    go("setup-ponto-new");
  };
  for (const b of all("[data-go]")) b.onclick = () => go(b.dataset.go);
  for (const b of all("[data-facts-again]")) b.onclick = () => askFacts("tap");
  for (const b of all("[data-pictures-from]")) b.onclick = () => {
    const from = b.dataset.picturesFrom;
    if (ownChat() && ACS.facts && from !== ACS.facts.pictures_from) send({ v: 1, kind: "agentconfig.prefs", pictures_from: from });
  };
  for (const b of all("[data-setup-open]")) b.onclick = () => go("setup-" + b.dataset.setupOpen);
  for (const b of all("[data-disconnect]")) b.onclick = () => {
    const kind = b.dataset.disconnect;
    const account = b.dataset.account || "";
    const key = kind + "|" + account;
    if (DISCONNECT.has(key) && !disconnectRefused(DISCONNECT.get(key))) return;
    const request = newRequestId();
    DISCONNECT.set(key, { request, said: null });
    send({ v: 1, kind: "connection.disconnect", request, connection: kind, account });
    render();
  };
  // **Making an account main** (#985): its radio sends it; the facts that
  // follow tick it.
  for (const r of all("[data-main]")) r.onclick = () => {
    const kind = r.dataset.main;
    const account = r.dataset.account || "";
    const mail = kind === "gmail" || kind === "icloud";
    const now = (mail ? mailAccounts() : connectionsOf(kind)).find((c) => c.main);
    if (now && now.id === account && now.kind === kind) return;
    const gone = DISCONNECT.get(kind + "|" + account);
    if (gone && !disconnectRefused(gone)) return;
    const request = newRequestId();
    MAINS.set(mail ? "mail" : kind, { request, said: null });
    send({ v: 1, kind: "connection.main", request, connection: kind, account });
    render();
  };
  // **The drawn screen's own wiring** (#1623, #1702): the entry that draws
  // this page wires it -- the key card's flow tail among them, its entry's
  // `wire` -- and a screen that carries another screen's buttons runs that
  // entry's wire too (`alsoWired`). The shared blocks above run for every
  // screen, as they did.
  const drawn = setupScreenFor(sc.page);
  if (drawn && drawn.wire) drawn.wire(list, sc);
  // **A screen that carries another screen's buttons** (#1702): the ring's
  // row sits on Setup's own screen, so its wire runs there too.
  for (const e of SETUP_SCREENS) {
    if (e !== drawn && e.alsoWired && e.alsoWired.indexOf(sc.page) >= 0 && e.wire) e.wire(list, sc);
  }
}
function renderSetup(sc) {
  showTasksParts(false);
  // **The screen's own heading, or Setup's** (#1623): a flow's bar says its
  // name, so it takes none.
  // **The front page's title wears the Vilago mark** (#1869 PR 1).
  const drawn = setupScreenFor(sc.page) || SETUP_SCREENS[0];
  heading(setupHeadingOf(sc.page), drawn === SETUP_SCREENS[0]);
  document.getElementById("foot").textContent = "";
  const list = document.getElementById("list");
  // **The view that draws it**: an entry's `view`, or the one its
  // `viewOf(sc)` picks (#1869 PR 4a: the flows, each its own).
  const view = drawn.viewOf ? drawn.viewOf(sc) : drawn.view;
  // A login's page asks for its use log again each time it opens.
  if (sc.page !== "site" || sc.login !== SITE_PAGE.login) leaveSitePage();
  // A connection's page starts from its rules as the facts give them.
  if (sc.page !== "ponto-row" || sc.id !== PONTO_PAGE.id) {
    PONTO_PAGE.id = null;
    PONTO_SAID.clear();
  }
  // **Drawn by the entry its page belongs to** (#1623): the same screens in
  // the same order, and a page no entry takes falls back to Setup's own.
  // Preact draws every one (#1869 step 8).
  // **A view drawn afresh starts knowing nothing of a field** (j2's review
  // of #1893): another view, or one after another tab, never takes whether
  // a key looked complete from what was drawn before.
  if (!VIEWS.has(list) || SETUP_LIVE.view !== view) pontoFlowIdent(null);
  SETUP_LIVE.view = view;
  showView(list, html`<${view} sc=${sc}/>`);
  wireSetup(list, sc);
}

// What a Job save sends. Named and pure, as actPayload is.
function jobPayload(agent, was, title, details) {
  return { v: 1, kind: "agentconfig.job_set", agent, was, title, details };
}

function wireAgents(list, a) {
  if (!list.querySelectorAll) return;
  for (const b of list.querySelectorAll("[data-go]")) b.onclick = () => {
    if ("flowOpen" in b.dataset) FLOW = null;
    if ("soulOpen" in b.dataset) SOUL_OPENED_AT = LAST_SERIAL;
    if ("newOpen" in b.dataset) NEWF = null;
    go(b.dataset.go);
  };
  if (!a) return;
  // **Pause, Resume** (#2214): asked, and shown paused (or not) at once; the
  // facts the harness posts next say the same.
  for (const b of list.querySelectorAll("[data-pause]")) b.onclick = () => {
    const agent = b.dataset.agent;
    const was = b.dataset.pause === "resume";
    PAUSE_SAID.delete(agent);
    if (was) send({ v: 1, kind: "agentconfig.resume", agent });
    else send({ v: 1, kind: "agentconfig.pause", agent });
    const mine = AGENTS && (AGENTS.agents || []).find((x) => x.agent === agent);
    if (mine) mine.paused = !was;
    render();
  };
  // **Remove** (#2214): the name typed, and a button that waits for it.
  const typedName = list.querySelectorAll("[data-remove-typed]")[0];
  const removeGo = list.querySelectorAll("[data-remove-go]")[0];
  if (typedName && removeGo) {
    const may = () => {
      const n = REMOVAL_COUNTS.get(a.agent);
      return typedName.value === a.agent && !!n && !n.last;
    };
    typedName.oninput = () => {
      REMOVAL.set(a.agent, { ...(REMOVAL.get(a.agent) || {}), typed: typedName.value, said: null });
      // The page draws the button from the draft: its `disabled` is its.
      render();
    };
    removeGo.onclick = () => {
      if (!may()) return;
      send({ v: 1, kind: "agentconfig.remove", agent: a.agent, typed: typedName.value });
      REMOVAL.set(a.agent, { ...(REMOVAL.get(a.agent) || {}), said: null, sent: true });
      render();
    };
  }
  // Array.from: a browser's NodeList has no `find`.
  const field = (k) => Array.from(list.querySelectorAll("[data-job]")).find((n) => n.dataset.job === k);
  const title = field("title");
  const details = field("details");
  const save = list.querySelectorAll("[data-job-save]")[0];
  if (!title || !details || !save) return;
  const keep = () => JOB_TYPED.set(a.agent, { title: title.value, details: details.value });
  title.oninput = keep;
  details.oninput = keep;
  save.onclick = () => {
    // One save at a time: a second tap lands on its button, off.
    if (JOB_SAVING.has(a.agent)) return;
    // Kept as typed, whether or not an input event said so: a refused save
    // leaves the fields as they were.
    keep();
    const sent = { title: title.value.trim(), details: details.value.trim() };
    JOB_SAVING.set(a.agent, sent);
    JOB_SAID.delete(a.agent);
    send(jobPayload(a.agent, (a.job && a.job.sha) || null, sent.title, sent.details));
    render();
  };
}

