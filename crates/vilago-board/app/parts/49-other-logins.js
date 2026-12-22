// **Gmail & Calendar** (#806): the key card's Gmail flow, About · App
// password · Paste · Save. The address and the 16 letters are sealed
// together, as `KeyCard.newAppPasswordSubmit` seals them, to a handoff made
// for `gmail`; the harness alone reads them. **Drawn by Preact** (#1869 PR
// 4b-2), as the other steps here, in `KeyFlowView`'s frame (`s`).
function gmailSteps(s) {
  const { f, w, flow } = s;
  // **Mail size** (#1274; Yuki, 2026-10-26): optional, before the app
  // password. Gmail can show IMAP only the newest mail in each folder, which
  // keeps mxr's syncs small. The harness can't see the setting, so nothing is
  // checked or sent. Its page opens as the app passwords page does; on a
  // phone that is likely the Gmail app, which hasn't the setting, hence "on a
  // computer" and the path written out.
  if (f.step === "limit" || f.step === "limit-open") {
    const open = f.step === "limit-open";
    return flow("limit", { setupstep: "about" }, "About", 1, html`<h2>Optional: keep your mail sync small</h2>
      ${open ? html`<p class="note ok">Gmail's settings are open. Once you've saved the limit there, come back for the app password.</p>` : null}
      <p class="para">${"Gmail can show your agents only your newest mail in each folder. On a computer, open Gmail's " +
        "settings, and under "}<b>Folder size limits</b> choose “Limit IMAP folders to contain no more than <b>1,000</b> messages”. Then Save Changes.</p>
      <p class="path">Gmail › Settings (gear) › See all settings › Forwarding and POP/IMAP › Folder size limits</p>
      <p class="hint">${"Your agents then see the newest 1,000 messages in each folder. Older mail stays in Gmail, but " +
        "they can't find it."}</p>
      <p class="hint">It's for your whole Google account: Apple Mail, Thunderbird and other mail apps see the same 1,000.</p>
      <p class="hint">${"Only on a computer, not in the Gmail app. If you use more than one Google account, check which " +
        "one is open."}</p>
      ${open ? null : html`<p class="hint">You can skip this: linking works either way. Doing it first keeps the first sync short.</p>`}`,
      open
        ? html`<button class="big" data-setupstep="make">Next: the app password</button>
          <button class="quiet" data-setup-imap-only="1">Open Gmail's settings again</button>`
        : html`<button class="big" data-setup-imap="1">Open Gmail's IMAP settings</button>
          <button class="quiet" data-setupstep="make">Skip: make the app password</button>`);
  }
  if (f.step === "make") {
    return flow("make", { setupstep: "limit" }, "Mail size", 2, html`<h2>Make an app password on Google</h2>
      <ol class="howto"><li>Open Google's app passwords page.</li>
      <li>${"Give it any name (it's only so you recognise it) and create it. If Google says app passwords " +
        "aren't available, turn on 2-Step Verification first."}</li><li>Copy the 16 letters it shows.</li></ol>${makeHint()}`,
      html`<button class="big" data-setup-keys="1">Open Google's app passwords page</button>
      <button class="quiet" data-setupstep="paste">I already have one</button>`);
  }
  if (f.step === "away") return awayStep(s, "App password", 2, "Google");
  if (f.step === "paste") {
    return pasteStep(s, "App password", 3, "Paste your app password", "Your Gmail address", "you@gmail.com",
      html`<label for="setup-key">The app password</label>`, "App password", "xxxx xxxx xxxx xxxx",
      html`<p class="hint">Spaces are fine: we take them out. After you send it, it isn't shown again.</p>`, null, "Set it up", "Google");
  }
  return aboutStep(s, "Your password", PW_WORDS, "Cost", html`<p class="hint">${"You'll go to Google to make an app password, then " +
    "come back and paste it. About two minutes. Google gives app passwords only to accounts with 2-Step Verification on."}</p>
    <p class="hint">First, an optional step to keep your mail sync small.</p>`, "limit");
}
// Who sees a password: the same words for Gmail, Bluesky and a website login.
const PW_WORDS = "Sealed on this phone before it leaves. Only the harness opens it, and keeps it on the machine your agents " +
  "run on. Your agents never see it, and nobody in this chat does.";
// **An About step**: the provider's title and what it does, then `what` and
// `cost`'s words, and its Start.
function aboutStep(s, what, words, costWord, tail, start, more) {
  const P = s.w.P;
  return s.flow("about", s.toSetup, s.backLabel, 0, html`<h2>${P.title}</h2><dl class="facts"><dt>Does</dt><dd>${P.does}</dd>
    <dt>${what}</dt><dd>${words}</dd>${more}${costWord ? html`<dt>${costWord}</dt><dd>${P.billing}</dd>` : null}</dl>${tail}`,
    html`<button class="big" data-setupstep=${start}>Start</button>`);
}
// **Gmail's and iCloud's paste**: what's linked already, the address, the
// password, and Set it up or Link it.
function pasteStep(s, label, cur, title, acctLabel, acctPh, keyLabel, aria, ph, hints, data, act, where) {
  const { f, w, ident } = s;
  askBundle(f);
  return s.flow("paste", { setupstep: "make" }, label, cur, html`<h2>${title}</h2><${LinkedAlready} kind=${f.flow}/>
    <label for="setup-acct">${acctLabel}</label><input key=${"setup-acct:" + ident} type="email" id="setup-acct" data-setupacct="1"
      autocomplete="email" autocapitalize="off" spellcheck=${false} placeholder=${acctPh}/>
    ${keyLabel}<${KeyField} ident=${ident} label=${aria} ph=${ph}/>${keyHint(w, s.ready)}${s.failed}${hints}`,
    html`<button class="big" data-setup-submit="1" ...${data} disabled=${keyOff(s.ready)}>${act}</button>
    <button class="quiet" data-setupstep="away">${"Take me back to " + where}</button>`);
}
// **iCloud Mail & Calendar** (#1017): Gmail's shape, About · App password ·
// Paste · Link, with Apple's page for app-specific passwords. The address and
// the password are sealed together, as `KeyCard.newIcloudSubmit` seals them,
// and the harness checks them with Apple before it keeps them.
function icloudSteps(s) {
  const { f } = s;
  if (f.step === "make") {
    return s.flow("make", { setupstep: "about" }, "About", 1, html`<h2>Make an app-specific password</h2>
      <ol class="howto"><li>Open Apple's account page and sign in.</li>
      <li>${"Go to Sign-In and Security, then App-Specific Passwords, and add one. Any name will do; " +
        "\"vilago\" is suggested."}</li><li>Copy the password. It looks like <b>xxxx-xxxx-xxxx-xxxx</b>.</li></ol>${makeHint()}`,
      html`<button class="big" data-setup-keys="1">Open Apple's account page</button>
      <button class="quiet" data-setupstep="paste">I already have one</button>`);
  }
  if (f.step === "away") return awayStep(s, "App password", 1, "Apple");
  if (f.step === "paste") {
    return pasteStep(s, "App password", 2, "Paste your app-specific password", "Your iCloud Mail address", "you@icloud.com",
      html`<label for="setup-key">The app-specific password</label>`, "App-specific password", "xxxx-xxxx-xxxx-xxxx",
      html`<p class="hint">Dashes and spaces are fine. Apple shows it once, so paste it before you close Apple's page.</p>
      <p class="hint">Checked with Apple before it's kept.</p>`, { "data-icloud": "1" }, "Link it", "Apple");
  }
  return aboutStep(s, "Your password", "The app-specific password opens your iCloud mail, calendars and contacts; vilago " +
    "uses only mail and calendars. It is sealed on this phone before it leaves, and only the harness opens it and " +
    "keeps it. Your agents never see it, and nobody in this chat does.", "Cost",
    html`<p class="hint">${"You'll go to Apple to make an app-specific password, then come back and paste it. About two " +
      "minutes. Apple gives app-specific passwords only to accounts with two-factor authentication on."}</p>`, "make",
    html`<dt>Addresses</dt><dd>Only @icloud.com, @me.com and @mac.com addresses.</dd>`);
}

// **Bluesky** (#892): About · Handle · Password · Paste · Connect -- Gmail's
// shape, with the handle on a screen of its own (Yuki, 2026-10-08), and
// OpenRouter's paste. The handle is kept with the draft; the app password,
// as every key, only in its field until it is sealed.
function blueskySteps(s) {
  const { f, w, flow, ident } = s;
  if (f.step === "handle") {
    return flow("handle", { setupstep: "about" }, "About", 1, html`<h2>Your Bluesky handle</h2><${LinkedAlready} kind="bluesky"/>
      <label for="setup-handle">Handle</label><input type="text" id="setup-handle" data-setuphandle="1" autocomplete="username"
        autocapitalize="off" spellcheck=${false} placeholder="you.bsky.social" value=${f.handle || ""}/>
      <p class="hint">The name people find you by on Bluesky. An @ at the start is fine.</p>`,
      html`<button class="big" data-setup-handle-next="1" disabled=${KeyCard.validateHandle(f.handle || "").complete ? null : true}>Next</button>`);
  }
  if (f.step === "make") {
    return flow("make", { setupstep: "handle" }, "Handle", 2, html`<h2>Make an app password on Bluesky</h2>
      <ol class="howto"><li>Open Bluesky's app passwords page.</li>
      <li>Add one. Give it any name (it's only so you recognise it), and tick <b>Allow access to your direct messages</b>.</li>
      <li>Copy the password it shows. It looks like <b>xxxx-xxxx-xxxx-xxxx</b>.</li></ol>${makeHint()}`,
      html`<button class="big" data-setup-keys="1">Open Bluesky's app passwords page</button>
      <button class="quiet" data-setupstep="paste">I already have one</button>`);
  }
  if (f.step === "away") return awayStep(s, "Password", 2, "Bluesky");
  if (f.step === "paste") {
    askBundle(f);
    return flow("paste", { setupstep: "make" }, "Password", 3, html`<h2>Paste your app password</h2>
      <p class="lead">For <b>${"@" + (f.handle || "")}</b>.</p>
      <${KeyField} ident=${ident} label="App password" ph="xxxx-xxxx-xxxx-xxxx"/>${keyHint(w, s.ready)}${s.failed}
      <p class="hint">After you send it, it isn't shown again.</p>`,
      html`<button class="big" data-setup-submit="1" data-bluesky="1" disabled=${keyOff(s.ready)}>Connect</button>
      <button class="quiet" data-setupstep="away">Take me back to Bluesky</button>`);
  }
  return aboutStep(s, "Your password", PW_WORDS, "Cost",
    html`<p class="hint">You'll give your handle, then make an app password on Bluesky and paste it here. About two minutes.</p>`, "handle");
}

// **A website login** (#1110 2c, M2-M4): About · Site · Password · Check,
// Bluesky's shape. The address and the username are kept with the draft, as
// Bluesky's handle is: the seat card shows both once it's kept. The
// password, as every key, only in its field until it is sealed, and as
// typed: a password may begin or end with a space. A new password for a
// login kept (`f.login`) is Password · Check.
function siteSteps(s) {
  const { f, w, flow, ident } = s;
  const l = f.login ? siteLogin(f.login) : null;
  if (f.login && !l) {
    return flow("gone", s.toSetup, s.backLabel, 0, s.bad("That login isn't kept any more", "There's nothing to change.", ""),
      html`<button class="quiet" data-setup-done="setup">Back to Setup</button>`);
  }
  const a = KeyCard.validateSiteAddress(f.url || ""), u = KeyCard.validateSiteUser(f.user || "");
  if (f.step === "password" && !l && !(a.complete && u.complete)) { f.step = "site"; keepSetup(); }
  pontoFlowIdent(ident, f.step);
  if (f.step === "site") {
    // **Who asked, for which site** (#1201; deploy's review, 3): an ask names
    // its agent and the host plainly, since a page can name a look-alike.
    const ask = f.row ? rowById(f.row) : null;
    return flow("site", { setupstep: "about" }, "About", 1, html`<h2>Which site, and who are you there?</h2>
      ${ask && ask.opens === "setup-site" ? html`<p class="hint">${nameOf(ask.from, ask.fromName) + " asked you to add your login for "}<b>${
        a.host || hostOfUrl(f.url || ask.pointer)}</b>. Check it's the site you mean before you type a password: your agents use this login only there.</p>` : null}
      <label for="setup-url">The page you log in on</label><input type="url" id="setup-url" data-setupurl="1" autocapitalize="off"
        spellcheck=${false} placeholder="https://example.com/login" value=${f.url || ""}/>
      <p class="hint">${"Paste it from your browser. Your agents get this login only on this site. A look-alike address, " +
        "or a page that sends them somewhere else to log in, gets nothing."}</p>
      <label for="setup-user">Your username or email there</label>${userField("data-setupuser", f)}`,
      html`<button class="big" data-setup-site-next="1" disabled=${a.complete && u.complete ? null : true}>Next</button>`);
  }
  if (f.step === "password") {
    askBundle(f);
    // A Change edits the username too, from the login's own.
    if (l && typeof f.user !== "string") { f.user = String(l.account || ""); keepSetup(); }
    return flow("password", l ? s.toSetup : { setupstep: "site" }, l ? s.backLabel : "Site", l ? 0 : 2,
      html`<h2>${(l ? "Change your login for " : "Your password for ") + siteHostOf(f)}</h2>
      ${l ? html`<label for="setup-user">Your username or email there</label>${userField("data-setupchangeuser", f)}`
        : html`<p class="lead">As <b>${u.user}</b>.</p>`}
      <label for="setup-key">Password</label><${KeyField} ident=${ident} label="Password"/>${keyHint(w, s.ready)}${s.failed}
      ${SETUP_LIVE.tooLong ? html`<p class="perr">${"That's too long to send: the address, the username and the password together " +
        "are more than a seal holds."}</p>` : null}
      <p class="hint">${l ? "Kept as you type it. An agent the site refused is told to try again."
        : "Kept as you type it: nothing logs in to check it. If the site refuses it when an agent logs in, you're told in this chat."}</p>`,
      html`<button class="big" data-setup-submit="1" data-siteflow="1" disabled=${keyOff(s.ready)}>Keep it</button>`);
  }
  return aboutStep(s, "Your password", PW_WORDS, null,
    html`<p class="hint">${"Kept as you type it. When a site asks for a code, your agent finds it in your mail, or asks you " +
      "here."}</p>`, "site", html`<dt>Who</dt><dd>${"Only your own agents, on things you asked for. Not when someone else asks in a " +
      "group, and not from a Pebble note."}</dd><dt>Not for</dt><dd>Your bank, or the email account you use to reset other passwords.</dd>`);
}
// A login's username field: not a secret, kept with the draft as it's typed.
function userField(hook, f) {
  return html`<input type="text" id="setup-user" ...${{ [hook]: "1" }} autocomplete="username" autocapitalize="off" spellcheck=${false}
    value=${f.user || ""}/>`;
}

// **Claude, on the person's own subscription** (#807): About · Sign in ·
// Paste · Add. `claude.start` asks the harness to start a sign-in, which
// answers with the link Claude's sign-in made (`claude.link`), after
// `claude.fetching` when Claude Code must be fetched first. The code Claude's
// page shows is sealed to a handoff made for `claude`, as a key is, and the
// harness hands it to the sign-in waiting for it.
const CLAUDE_STEPS = ["About", "Sign in", "Paste", "Add"];
// What the harness said of each start, by its request id.
const CLAUDE_SAID = new Map();
function onClaude(p) {
  if (typeof p.request !== "string") return;
  const said = CLAUDE_SAID.get(p.request) || { fetching: false, link: null, failed: null };
  if (p.kind === "claude.fetching") { said.fetching = true; said.already = !!p.already; }
  if (p.kind === "claude.link" && typeof p.url === "string") said.link = p.url;
  if (p.kind === "claude.failed") said.failed = String(p.reason || "");
  CLAUDE_SAID.set(p.request, said);
}
// **A link the app opens is Claude's own** (deploy, on #801): on
// https://claude.com/, https://claude.ai/ or https://platform.claude.com/, and
// no other. claude.com is where Claude Code's sign-in actually is
// (`https://claude.com/cai/oauth/authorize?...`, as reauth.rs's tests carry
// it); until v0.20 it was missing here, and every real link was refused (#826).
function claudeLink(u) {
  return typeof u === "string" && /^https:\/\/(claude\.com|claude\.ai|platform\.claude\.com)\//.test(u);
}
// The person's own Claude provider, as the facts list it: its name.
function theirClaude() {
  const p = theirClaudeProvider();
  return p ? p.name : null;
}
// The person's own Claude as the facts give it, `works` and all (#819).
// `theirClaude` stays a name: "Claude is added" builds a sentence from it.
function theirClaudeProvider() {
  return providersOf().find((x) => x && x.kind === "claude-code" && x.whose === "yours") || null;
}
function startClaude(f) {
  const p = { v: 1, kind: "claude.start", request: f.request };
  if (f.row) p.row = f.row;
  send(p);
}
// The code, sealed to the handoff's key as KeyCard seals a key: a fresh
// ephemeral key pair and nonce, the plaintext's keys in this order.
function sealClaude(c, code) {
  const plaintext = JSON.stringify({ secret_type: "claude-code", provider: "claude", secret: String(code).trim() });
  const pair = nacl.box.keyPair();
  const nonce = nacl.randomBytes(24);
  const ct = nacl.box(new TextEncoder().encode(plaintext), nonce, KeyCard.b64decode(c.handoff_pk), pair.secretKey);
  return { payload: { v: 1, kind: "handoff.submit", handoff: c.handoff, epk: KeyCard.b64encode(pair.publicKey),
    nonce: KeyCard.b64encode(nonce), ct: KeyCard.b64encode(ct) } };
}

// **Claude's sign-in, drawn by Preact** (#1869 PR 4b-1). Each screen is
// keyed by the sign-in it's for (its `request`) and its step and branch, so
// a new sign-in's code field is never the last one's. **The code lives only
// in its field**: uncontrolled, read once when it's sealed (`wireClaude`),
// and emptied after; the page knows only whether one is typed
// (`SETUP_LIVE.keyState`).
function ClaudeFlowView({ sc }) {
  if (!SETUPF || SETUPF.flow !== "claude" || SETUPF.done) {
    try { SETUPF = JSON.parse(localStorage.getItem(SETUP_KEY) || "null"); } catch (e) { SETUPF = null; }
  }
  if (!SETUPF || SETUPF.done || SETUPF.flow !== "claude") {
    SETUPF = { flow: "claude", step: "about", nonce: newRequestId(), request: newRequestId(), row: sc.row || null,
      handoff: null, done: false };
    keepSetup();
  }
  const f = SETUPF;
  const ident = "claude:" + f.request;
  pontoFlowIdent(ident, f.step);
  const origin = setupOrigin();
  const backLabel = f.row ? "Tasks" : "Setup";
  const flow = (tag, back, label, cur, body, acts) => html`<${Flow} key=${ident + ":" + f.step + ":" + tag} back=${back}
    label=${label} cur=${cur} name="Add Claude" steps=${CLAUDE_STEPS} acts=${acts}>${body}<//>`;
  const toSetup = { go: origin };
  const backTo = html`<button class="quiet" data-setup-done=${origin}>${"Back to " + backLabel}</button>`;
  const bad = (title, text, note) => html`<${Bad} title=${title} text=${text} note=${note}/>`;
  const wait = (title, text, cap) => html`<${Wait} title=${title} text=${text} cap=${cap}/>`;
  if (!IDENTITY_PK) {
    return flow("noid", toSetup, backLabel, 0, bad("Setup isn't available yet",
      "The harness couldn't read its own key when it sent this app. It sends a new one when it can.", "Nothing was sent."), backTo);
  }
  const again = html`<button class="big" data-claude-again="1">Start again</button>${backTo}<${CloseLine}/>`;
  const view = f.handoff ? KeyCard.derive({ handoff: f.handoff }, HANDOFF_UPDATES) : null;
  if (view && view.result) {
    const r = view.result;
    const end = (tag, body, acts, cur) => flow(tag, toSetup, backLabel, cur, body, acts);
    if (r.opened === true && r.provider && r.provider.ok === true) {
      const name = theirClaude();
      return end("added", html`<${Ok} title="Claude is added" text=${(f.row ? "Its task is done. " : "") +
        (name ? "As \"" + name + "\", for all your agents." : "For all your agents.") + " Switch one to it on its page."}/>`,
        html`<button class="big" data-setup-done=${origin}>Done</button><${CloseLine}/>`, 4);
    }
    if (r.opened === true) {
      return end("notsigned", bad("That didn't sign in", "Claude said: " + String((r.provider && r.provider.reason) || "nothing"),
        "A code works once and for 15 minutes. Nothing was added."), again, 3);
    }
    if (r.reason === "no_login") {
      return end("timedout", bad("The sign-in timed out", "A sign-in waits 15 minutes for its code, and this one stopped waiting.",
        "Nothing was added."), again, 3);
    }
    if (r.reason === "unavailable") {
      return end("unavailable", bad("Something on our side isn't working", "This isn't anything you did.",
        "Your agent will come back to you when it's fixed."), html`${backTo}<${CloseLine}/>`, 3);
    }
    if (r.reason === "expired" || r.reason === "spent") {
      return end(r.reason, bad(r.reason === "expired" ? "This took too long" : "Already used",
        "Each seal works once, for a day.", "Nothing was added."), again, 3);
    }
    return end("invalid", bad("This isn't valid", "Nothing was added.", "This isn't something you did."),
      html`${backTo}<${CloseLine}/>`, 3);
  }
  if (f.step === "adding") {
    if (view && view.submitted) SETUP_LIVE.sending = false;
    if (!(view && view.submitted) && !SETUP_LIVE.sending) {
      f.step = "paste";
      f.handoff = null;
      keepSetup();
      pontoFlowIdent(ident, f.step);
    } else {
      return flow("adding", { setupstep: "paste" }, "Paste", 3,
        wait("Signing in", "Then confirming you're signed in.", "This can take a minute."), null);
    }
  }
  const said = CLAUDE_SAID.get(f.request) || { fetching: false, link: null, failed: null };
  const failed = SETUP_LIVE.sendFailed ? html`<p class="perr">Couldn't send just now. Check your connection and try again.</p>` : null;
  if (f.step === "paste") {
    askBundle(f);
    const bundle = setupBundle(f);
    if (bundle && bundle.fatal === "invalid") {
      return flow("invalidbox", toSetup, backLabel, 3, bad("This didn't come from your agent",
        "Don't type anything here. It wasn't sealed by the harness that runs your agents.", "Nothing was sent."), again);
    }
    if (bundle && bundle.fatal === "expired") {
      return flow("expired", toSetup, backLabel, 2, bad("This took too long",
        "The harness keeps a seal for a day, and this one closed before anything was sent.", "Nothing was sent."), again);
    }
    const ready = bundle && bundle.c;
    return flow("paste", { setupstep: "signin" }, "Sign in", 2, html`<h2>Paste the code</h2>
      <label for="setup-key">The code from Claude's page</label><input key=${"setup-key:" + ident} type="text" id="setup-key"
        data-setupkey="1" autocomplete="off" autocapitalize="off" spellcheck=${false} placeholder="the code"/>
      <p class="hint" id="setup-count">${ready ? "" : "Getting ready…"}</p>${failed}
      <p class="hint">It is typed into this sign-in and nowhere else. It never reaches the chat or your agents.</p>`,
      html`<button class="big" data-setup-submit="1" disabled=${ready && SETUP_LIVE.keyState === "ok" ? null : true}>Add Claude</button>
      <button class="quiet" data-claude-open="1">Open the sign-in page again</button>`);
  }
  if (f.step === "signin") {
    if (said.failed !== null) {
      return flow("nostart", toSetup, backLabel, 1, bad("The sign-in didn't start", said.failed || "Claude Code didn't start.",
        "Nothing was added."), again);
    }
    // **Only Claude's own page** is shown, or opened (`claudeLink`).
    if (said.link && !claudeLink(said.link)) {
      return flow("notclaude", toSetup, backLabel, 1, bad("That link isn't Claude's",
        "The sign-in page should be on claude.com, claude.ai or platform.claude.com, so it wasn't opened.", "Nothing was sent."), again);
    }
    if (said.link) {
      return flow("link", toSetup, backLabel, 1, html`<h2>Sign in to Claude</h2>
        <ol class="howto"><li>Open the sign-in page.</li><li>Sign in, and approve.</li><li>Copy the code it shows you.</li></ol>
        <p class="hint">The link works for 15 minutes.</p>`,
        html`<button class="big" data-claude-open="1">Open the sign-in page</button>
        <button class="quiet" data-setupstep="paste">I already have the code</button>`);
    }
    // Already on its way (#809): fetched in the background since the start.
    if (said.fetching && said.already) {
      return flow("stilldl", toSetup, backLabel, 0, wait("Claude Code is still downloading",
        "It is being fetched in the background already: about 223 MB.", "The sign-in link follows when it is done."), null);
    }
    if (said.fetching) {
      return flow("fetching", toSetup, backLabel, 0, wait("Fetching Claude Code",
        "It isn't installed here yet, so it is fetched first: about 223 MB.", "This can take a minute. The sign-in link follows."), null);
    }
    return flow("starting", toSetup, backLabel, 1, wait("Starting the sign-in", "Asking Claude for a sign-in link.",
      "This usually takes a few seconds."), null);
  }
  return flow("about", toSetup, backLabel, 0, html`<h2>Add Claude for your agents</h2>
    <dl class="facts"><dt>Does</dt><dd>Lets your agents run on Claude, on your own Claude subscription.</dd>
    <dt>Signing in</dt><dd>On Claude's own page. The code it gives you works once, and only for the sign-in that made the link.</dd>
    <dt>Cost</dt><dd>Your subscription. Checking it makes one small request.</dd></dl>
    <p class="hint">If Claude Code isn't on this install yet, it is fetched first: about 223 MB.</p>`,
    html`<button class="big" data-claude-start="1">Start</button>`);
}

// **Codex, on the person's own ChatGPT plan** (#986): About · Sign in ·
// Added. `codex.start` asks the harness to start codex's device sign-in,
// which answers with its link and one-time code (`codex.link`), after
// `codex.fetching` when codex must be fetched first. The person enters the
// code on OpenAI's page; nothing comes back through the app. Codex then
// finishes by itself, and the harness says how it ended: `codex.result`, or
// `codex.failed` (as it does when a start fails before any link).
const CODEX_STEPS = ["About", "Sign in", "Added"];
// What the harness said of each start, by its request id.
const CODEX_SAID = new Map();
// The start whose code was just copied, for "Copied".
let CODEX_COPIED = null;
function onCodex(p) {
  if (typeof p.request !== "string") return;
  const said = CODEX_SAID.get(p.request) || {};
  if (p.kind === "codex.fetching") { said.fetching = true; said.already = !!p.already; }
  if (p.kind === "codex.link" && typeof p.url === "string") {
    said.link = p.url;
    said.code = typeof p.code === "string" ? p.code : "";
  }
  if (p.kind === "codex.failed") said.failed = String(p.reason || "");
  if (p.kind === "codex.result" && p.ok === true) said.result = String(p.said || "");
  CODEX_SAID.set(p.request, said);
}
// **A link the app opens, and shows a code for, is OpenAI's own**: on
// https://auth.openai.com/ and no other, as Claude's are on Claude's.
function codexLink(u) {
  return typeof u === "string" && /^https:\/\/auth\.openai\.com\//.test(u);
}
// The person's own Codex as the facts give it, `works` and all.
function theirCodexProvider() {
  return providersOf().find((x) => x && x.kind === "codex" && x.whose === "yours") || null;
}
function startCodex(f) {
  const p = { v: 1, kind: "codex.start", request: f.request };
  if (f.row) p.row = f.row;
  send(p);
}
// The code on the clipboard, where there is one. It is on the screen either
// way, to be typed.
function copyCodexCode(request) {
  const said = CODEX_SAID.get(request);
  const clip = typeof navigator !== "undefined" && navigator.clipboard;
  if (!said || !said.code || !clip || typeof clip.writeText !== "function") return;
  clip.writeText(said.code).then(() => {
    CODEX_COPIED = request;
    scheduleRender();
  }, () => {});
}

// **Codex's sign-in, drawn by Preact** (#1869 PR 4b-1): its screens keyed by
// the sign-in they're for. It has no field: the code is shown, to be typed
// on OpenAI's own page.
function CodexFlowView({ sc }) {
  if (!SETUPF || SETUPF.flow !== "codex" || SETUPF.done) {
    try { SETUPF = JSON.parse(localStorage.getItem(SETUP_KEY) || "null"); } catch (e) { SETUPF = null; }
  }
  if (!SETUPF || SETUPF.done || SETUPF.flow !== "codex") {
    SETUPF = { flow: "codex", step: "about", request: newRequestId(), row: sc.row || null, done: false };
    keepSetup();
  }
  const f = SETUPF;
  const ident = "codex:" + f.request;
  pontoFlowIdent(ident, f.step);
  const origin = setupOrigin();
  const backLabel = f.row ? "Tasks" : "Setup";
  const flow = (tag, back, label, cur, body, acts) => html`<${Flow} key=${ident + ":" + f.step + ":" + tag} back=${back}
    label=${label} cur=${cur} name="Add Codex" steps=${CODEX_STEPS} acts=${acts}>${body}<//>`;
  const toSetup = { go: origin };
  const back = html`<button class="quiet" data-setup-done=${origin}>${"Back to " + backLabel}</button><${CloseLine}/>`;
  const again = html`<button class="big" data-codex-again="1">Start again</button>${back}`;
  // On every step while it waits (#986 review): after a restart the harness
  // has forgotten the sign-in and never says how it ended. A start while one
  // waits joins it.
  const restart = html`<button class="quiet" data-codex-again="1">Start again</button>`;
  const wait = (title, text, cap) => html`<${Wait} title=${title} text=${text} cap=${cap}/>`;
  if (f.step === "signin") {
    const said = CODEX_SAID.get(f.request) || {};
    if (said.result !== undefined) {
      return flow("added", toSetup, backLabel, 2, html`<${Ok} title="Codex is added" text=${(f.row ? "Its task is done. " : "") + said.result}/>`,
        html`<button class="big" data-setup-done=${origin}>Done</button><${CloseLine}/>`);
    }
    if (said.failed !== undefined) {
      return flow("failed", toSetup, backLabel, 1, html`<${Bad} title=${said.link ? "That didn't sign in" : "The sign-in didn't start"}
        text=${said.failed || "Codex didn't say why."} note="Nothing was added."/>`, again);
    }
    // **Only OpenAI's own page** is shown, or opened (`codexLink`).
    if (said.link && !codexLink(said.link)) {
      return flow("notopenai", toSetup, backLabel, 1, html`<${Bad} title="That link isn't OpenAI's"
        text="The sign-in page should be on auth.openai.com, so it wasn't opened." note="Nothing was sent."/>`, again);
    }
    if (said.link) {
      return flow("link", toSetup, backLabel, 1, html`<h2>Sign in to Codex</h2>
        <ol class="howto"><li>Open the sign-in page, and sign in to ChatGPT.</li><li>Enter this code there.</li></ol>
        <p class="devcode" data-codex-code="1">${said.code || ""}</p>
        <p class="hint">${(CODEX_COPIED === f.request ? "Copied. " : "") +
          "The code works for 15 minutes. This waits until you've entered it, then checks it with one small request."}</p>`,
        html`<button class="big" data-codex-open="1">Open the sign-in page</button>
        <button class="quiet" data-codex-copy="1">Copy the code</button>${restart}`);
    }
    if (said.fetching && said.already) {
      return flow("stilldl", toSetup, backLabel, 1, wait("Codex is still downloading",
        "It is being fetched in the background already: about 354 MB.", "The sign-in link follows when it is done."), restart);
    }
    if (said.fetching) {
      return flow("fetching", toSetup, backLabel, 1, wait("Fetching Codex",
        "It isn't installed here yet, so it is fetched first: about 354 MB.", "This can take a minute. The sign-in link follows."), restart);
    }
    return flow("starting", toSetup, backLabel, 1, wait("Starting the sign-in", "Asking Codex for a sign-in link and code.",
      "This usually takes a few seconds."), restart);
  }
  return flow("about", toSetup, backLabel, 0, html`<h2>Add Codex for your agents</h2>
    <dl class="facts"><dt>Does</dt><dd>Lets your agents run on Codex, on your own ChatGPT plan.</dd>
    <dt>First</dt><dd>In ChatGPT, turn on Settings → Security → Device code authorization. Without it, OpenAI refuses the code.</dd>
    <dt>Signing in</dt><dd>On OpenAI's own page, with a code shown here. It works once, and only for this sign-in.</dd>
    <dt>Cost</dt><dd>Your plan. Checking it makes one small request.</dd></dl>
    <p class="hint">If Codex isn't on this install yet, it is fetched first: about 354 MB.</p>`,
    html`<button class="big" data-codex-start="1">Start</button>`);
}

function wireCodex(list) {
  const all = (sel) => Array.from(list.querySelectorAll(sel));
  const f = SETUPF;
  for (const b of all("[data-codex-start]")) b.onclick = () => { f.step = "signin"; keepSetup(); startCodex(f); render(); };
  for (const b of all("[data-codex-open]")) b.onclick = () => {
    const said = CODEX_SAID.get(f.request);
    if (!said || !codexLink(said.link)) return;
    window.open(said.link, "_blank");
  };
  for (const b of all("[data-codex-copy]")) b.onclick = () => copyCodexCode(f.request);
  for (const b of all("[data-codex-again]")) b.onclick = () => {
    SETUPF = { flow: "codex", step: "signin", request: newRequestId(), row: f.row, done: false };
    keepSetup();
    startCodex(SETUPF);
    render();
  };
  for (const b of all("[data-setup-done]")) b.onclick = () => {
    const to = b.dataset.setupDone;
    const said = CODEX_SAID.get(f.request);
    FINISHED_FLOW = !!(said && said.result !== undefined && to.startsWith("row-"));
    SETUPF = { done: true };
    keepSetup();
    SETUPF = null;
    go(to);
  };
}

function wireClaude(list) {
  const all = (sel) => Array.from(list.querySelectorAll(sel));
  const f = SETUPF;
  for (const b of all("[data-setupstep]")) b.onclick = () => { SETUP_LIVE.sendFailed = false; setupStep(b.dataset.setupstep); };
  for (const b of all("[data-claude-start]")) b.onclick = () => { f.step = "signin"; keepSetup(); startClaude(f); render(); };
  for (const b of all("[data-claude-open]")) b.onclick = () => {
    const said = CLAUDE_SAID.get(f.request);
    if (!said || !claudeLink(said.link)) return;
    window.open(said.link, "_blank");
    setupStep("paste");
  };
  for (const b of all("[data-claude-again]")) b.onclick = () => {
    SETUPF = { flow: "claude", step: "signin", nonce: newRequestId(), request: newRequestId(), row: f.row, handoff: null, done: false };
    keepSetup();
    startClaude(SETUPF);
    render();
  };
  for (const b of all("[data-setup-done]")) b.onclick = () => {
    const to = b.dataset.setupDone;
    const v = f.handoff ? KeyCard.derive({ handoff: f.handoff }, HANDOFF_UPDATES) : null;
    FINISHED_FLOW = !!(v && v.result && v.result.opened === true && v.result.provider && v.result.provider.ok === true &&
      to.startsWith("row-"));
    SETUPF = { done: true };
    keepSetup();
    SETUPF = null;
    go(to);
  };
  const key = all("[data-setupkey]")[0];
  const submit = all("[data-setup-submit]")[0];
  if (key && submit) {
    // **Whether a code is typed, never what it is** (#1869 PR 4b-1): the
    // view draws Add Claude on or off from it.
    key.oninput = () => { SETUP_LIVE.keyState = String(key.value).trim() ? "ok" : ""; render(); };
    submit.onclick = () => {
      const b = setupBundle(f);
      if (!String(key.value).trim() || !b || !b.c) return;
      const update = sealClaude(b.c, key.value);
      key.value = "";
      SETUP_LIVE.keyState = "";
      sendSealed(update, b.c.handoff);
    };
  }
  // **What the view was drawn from matches the field** (as `wirePonto`).
  const now = key && String(key.value).trim() ? "ok" : "";
  if (now !== (SETUP_LIVE.keyState || "")) {
    SETUP_LIVE.keyState = now;
    scheduleRender();
  }
}

function ollamaSteps(s) {
  const { f, w, flow, bundle } = s;
  const mv = f.nonce && s.ready ? KeyCard.deriveModels(bundle.c, HANDOFF_UPDATES) : null;
  if (mv && SETUP_LIVE.listFrom !== null && mv.asks > SETUP_LIVE.listFrom) SETUP_LIVE.listFrom = null;
  const listing = mv && (mv.listing || SETUP_LIVE.listFrom !== null);
  const other = html`<button class="quiet" data-setupstep="where">Use another address</button>`;
  if (f.step === "pick" && listing) {
    return flow("listing", { setupstep: "where" }, "Where", 1,
      s.wait("Finding its models", "Asking your Ollama which models it has.", "This usually takes a few seconds."), other);
  }
  const m = mv && mv.models;
  if (f.step === "pick" && m && !m.error && m.models.length) {
    const pick = Math.min(SETUP_LIVE.pick, m.models.length - 1);
    return flow("pick", { setupstep: "where" }, "Where", 2, html`<h2>Pick a model</h2>
      <p class="lead">Your Ollama at <b>${m.address}</b> has these. Your agents run on the one you pick.</p>
      ${m.models.map((x, i) => html`<${Choice} attr="data-setup-model" value=${i} on=${i === pick} label=${x}/>`)}${s.failed}`,
      html`<button class="big" data-setup-check="1">Check and add</button>${other}`);
  }
  if (f.step === "where" || f.step === "pick") {
    askBundle(f);
    const said = SETUP_LIVE.listFailed ? "Couldn't ask just now. Check your connection and try again."
      : m && m.error ? String(m.error)
      : m && !m.models.length ? null : "";
    // Its address isn't a secret: drawn from what's typed, or what was asked.
    const typed = SETUP_LIVE.addr !== null && SETUP_LIVE.addr !== undefined ? SETUP_LIVE.addr
      : (mv && mv.asked) || (m && m.address) || "";
    return flow("where", { setupstep: "about" }, "About", 1, html`<h2>Where is your Ollama?</h2>
      <label for="setup-addr">Its address</label><input type="url" id="setup-addr" data-setupaddr="1" inputmode="url" autocomplete="off"
        autocapitalize="off" spellcheck=${false} placeholder="http://localhost:11434" value=${typed}/>
      ${said === null ? html`<p class="perr">${"Your Ollama at " + m.address + " has no models yet. Pull one there first, for example "}<b>ollama pull qwen3:4b</b>, then try again.</p>`
        : said ? html`<p class="perr">${said}</p>` : null}
      <p class="hint"><b>localhost</b>${" is the machine your agents run on. An Ollama on another computer must be " +
        "started so other machines can reach it (OLLAMA_HOST=0.0.0.0)."}</p>`,
      html`<button class="big" data-setup-list="1" disabled=${String(typed).trim() && s.ready ? null : true}>Find its models</button>`);
  }
  return aboutStep(s, "No key", "Only its address. The harness asks it for its models, from the machine your agents run on.", "Cost",
    html`<p class="hint">You'll need Ollama running, with at least one model pulled. About a minute.</p>`, "where");
}

// **Setup's question after mail is set up** (#2019, step 3; screen 5): by flow,
// what was answered and what the harness said. Yes asks for the quiet job; Not
// now asks for nothing.
const MAIL_DRAFTS = new Map();
function onMailDrafts(p) {
  if (p.kind !== "mail.drafts.result" || typeof p.request !== "string") return;
  for (const a of MAIL_DRAFTS.values()) {
    if (a.request === p.request) a.result = { ok: p.ok !== false, said: String(p.said || "") };
  }
}
function askMailDrafts(key, on) {
  if (MAIL_DRAFTS.has(key)) return;
  if (!on) {
    MAIL_DRAFTS.set(key, { request: null, on: false, result: { ok: true, said: "" } });
    return;
  }
  const request = newRequestId();
  MAIL_DRAFTS.set(key, { request, on: true, result: null });
  send({ v: 1, kind: "mail.drafts", request, on: true });
}
function mailDraftsKey() { return String((SETUPF && (SETUPF.nonce || SETUPF.flow)) || ""); }

// **The flow's last screen**, from the harness's result: KeyCard.endingFor's
// key, and what it said (`said`: who is connected, or why not, #892).
function keyEnding(s, key, said) {
  const { f, w, P, origin, backTo, steps } = s;
  const done = html`<button class="big" data-setup-done=${origin}>Done</button><${CloseLine}/>`;
  const again = html`${s.again}${backTo}<${CloseLine}/>`;
  const end = (body, acts) => s.flow(key, { go: origin }, s.backLabel, key === "added" ? steps.length : steps.length - 1, body, acts);
  const ok = (title, text) => end(html`<${Ok} title=${title} text=${text}/>`, done);
  // **Mail is set up, and one question** (#2019, step 3): Yes or Not now, then
  // what came of it. Nothing is on until the person says yes.
  const offered = (title, text) => {
    const a = MAIL_DRAFTS.get(mailDraftsKey());
    const mine = schedAgent({ agent: STANDING && STANDING.agent }) || "Your agent";
    if (a && a.on && !a.result) {
      return end(html`<${Ok} title=${title} text=${text}/><${Wait} title="Turning it on" text="The harness makes it as soon as this arrives."/>`, null);
    }
    if (a && a.result) {
      return end(html`<${Ok} title=${title} text=${text}/>${a.on && a.result.ok ? html`<p class="hint">${a.result.said}</p>`
        : a.on ? html`<p class="perr">${a.result.said}</p>` : null}`, done);
    }
    return end(html`<${Ok} title=${title} text=${text}/><div class="offer"><p class="q">Want an agent to look for mail that asks you something and draft replies?</p><p class="hint">It looks at new mail every 15 minutes, 8am to 8pm, every day. Nothing is sent without your tap.</p><p
      class="hint">${mine + " does it, in this chat."}</p></div>`,
    html`<button class="big" data-mail-drafts="yes">Yes</button><button class="quiet" data-mail-drafts="no">Not now</button>`);
  };
  const no = (title, text, note, acts) => end(s.bad(title, text, note), acts || again);
  const what = w.site ? "password" : "key";
  const unused = w.address ? "Nothing was added." : "Your " + what + " wasn't used for anything here.";
  // A website login (#1110 2c): the site kept, or why not. A new password
  // the site refused leaves the old one.
  if (key === "added" && w.site) {
    const site = typeof said.site === "string" && said.site ? said.site : siteHostOf(f);
    return f.login ? ok("Your login is changed", "Kept for your agents on " + site + ". An agent the site " +
        "refused is told to try again. They never see the password.")
      : ok("Kept for your agents", "When you ask one of them for something on " + site + ", it logs in with this; " +
        "the harness types the password, so it never sees it. Each time it's used shows on its page in Setup.");
  }
  if (key === "refused" && w.site) {
    return no(f.login ? "The change wasn't kept" : "That login wasn't kept", String(said.reason || "It wasn't kept."),
      f.login ? "The login is as it was." : "Nothing was kept.");
  }
  // Connected or linked again: a disconnect's words are done with (#984).
  if (key === "added" && (w.bluesky || w.icloud || w.gmail)) dropDisconnects(f.flow);
  if (key === "added" && w.bluesky) return ok("Bluesky is connected", String(said.note || "") + (said.note ? ". " : "") + P.added.next);
  if (key === "refused" && w.bluesky) return no("Bluesky isn't connected", String(said.reason || "It didn't log in."), "Nothing was kept.");
  // Begun from a task row, which the harness has closed (Gmail6t.png).
  const next = (f.row ? "Its task is done. " : "") + (said.calls === "voice" ? VOICE_ONLY : P.added.next);
  if (key === "added" && w.icloud) {
    return offered(typeof said.account === "string" && said.account ? said.account + " is linked" : P.name + " is set up", next);
  }
  if (key === "refused" && w.icloud) return no("That wasn't linked", String(said.reason || "Apple didn't accept it."), "Nothing was kept.");
  if (key === "added") {
    // **The account it linked, by name** (#985), when the harness says it.
    const linked = w.gmail && typeof said.account === "string" && said.account ? said.account + " is linked" : "";
    const title = w.address ? "Your Ollama is added" : linked || (w.gmail ? P.name + " is set up" : P.name + " is added");
    return w.gmail ? offered(title, next) : ok(title, next);
  }
  if (key === "refused" && w.gmail) {
    return no("That wasn't set up", "It didn't look like a Gmail address and a 16-letter app password.", "Nothing was saved.");
  }
  if (key === "refused") {
    return w.address ? no("Couldn't add your Ollama", "It no longer lists that model, or it stopped answering.", "Nothing was added.")
      : no(P.name + " didn't accept that key", "Usually one of two things: some of it didn't get copied, or the key " +
        "was deleted or has no credit left.", "Nothing was added.");
  }
  if (key === "expiredPost") {
    return no("This took too long", "The harness keeps a seal for a day, and this one closed before anything was added.", unused);
  }
  if (key === "spent") {
    return no("Already used", "Each seal works once. If " + (w.site ? "the login" : P.name) + " isn't " +
      (w.site ? "kept" : "added") + " yet, start again.", unused);
  }
  if (key === "unavailable") {
    // Our side, never the person's: no retry, and nothing to delete.
    return no("Something on our side isn't working", "This isn't anything you did" + (w.address ? "." : ", and your " + what + " is fine."),
      "Your agent will come back to you when it's fixed.", html`${backTo}<${CloseLine}/>`);
  }
  // unopenable: the hostile ending. No retry against anything.
  return no("This isn't valid", w.address ? "Nothing was added."
    : w.site ? "Nothing was kept. If you're worried about the password, change it on the site."
    : "Don't paste your key again. Delete the one you made on " + P.name + "'s keys page: nothing was added.",
  "This isn't something you did.", html`${w.address || w.site ? null
    : html`<button class="big" data-setup-keys-only="1">${"Open " + P.name + "'s keys page"}</button>`}${backTo}<${CloseLine}/>`);
}

// Send a sealed update: Adding at once, and back to the secret's step if it
// has not come back through the listener in time.
function sendSealed(update, handoff) {
  SETUP_LIVE.sendFailed = false;
  SETUP_LIVE.tooLong = false;
  SETUP_LIVE.sending = true;
  SETUPF.handoff = handoff;
  SETUPF.step = "adding";
  keepSetup();
  const f = SETUPF;
  const fail = () => {
    if (SETUPF !== f || !SETUP_LIVE.sending) return;
    if (KeyCard.derive({ handoff }, HANDOFF_UPDATES).submitted) return;
    SETUP_LIVE.sending = false;
    SETUP_LIVE.sendFailed = true;
    render();
  };
  setTimeout(fail, LANDS_WITHIN_MS);
  try {
    const p = window.webxdc.sendUpdate(update, "");
    if (p && typeof p.then === "function") p.catch(fail);
  } catch (e) { fail(); }
  render();
}

