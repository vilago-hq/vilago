'use strict';
// **The key card's logic** (#805): `KeyCard`, which began as a copy of the
// old key card's own page and has moved on from it since; the key card is
// gone (#1583). TweetNaCl.js v1.0.3 above it is its nacl-fast.min.js, sha256
// 973cc5733cc7432e30ee4682098f413094f494bccf76a567c23908c5035ddbbc, as
// vendor/tweetnacl.min.js holds it for the tests. The Setup flows below draw
// its screens; this holds no DOM.
/* Wire format v1 (docs/handoff-wire-format.md): NaCl box for the key, and an
   Ed25519 signature by the harness's identity over the fixed-layout signed
   payload. The card is a file on somebody's phone and cannot be updated in
   place, so everything below is pinned to the golden vectors in that
   document, not to the harness's encoder. */
const KeyCard = (function (nacl) {
  const WIRE_V = 1;

  /* The providers this card takes a key for. `prefix` is how a key from
     there starts, and the paste waits for it and for `minLength`: a
     half-copied key is the commonest failure, and this catches it before
     anything is sent.

     **Which one a card is for is its entry point** (#416): the harness bakes
     `provider` in beside the bundle, and the card opens on that provider's
     screens. `title`, `does`, `billing` and `added` are what each is for,
     in the person's words. */
  const PROVIDERS = {
    openrouter: {
      name: 'OpenRouter',
      title: 'Add OpenRouter for your agents',
      keysUrl: 'https://openrouter.ai/settings/keys',
      prefix: 'sk-or-',
      minLength: 40,
      /* What the key is for, and what it bills, on the first screen, per
         provider. OpenRouter's also makes pictures, for any of the person's
         agents, whatever they run on (#407, #408). */
      does: 'Lets your agents run on OpenRouter, and lets any of your agents make pictures, ' +
        'whatever they run on. On your own account.',
      billing: 'What your agents use, pictures included, is billed to your OpenRouter account. ' +
        'You can set a limit on the key there.',
      added: { row: 'Working. Your agents can use it.', next: 'Ask one of your agents to switch to it.' }
    },
    /* **For live calls** (#416): Yuki, 2026-09-27, "a card for live calling
       and an openai key". The harness answers a call to your agent with it,
       where the install has no [realtime] of its own. **And pictures**
       (#2219, Yuki 2026-12-19): any of the person's agents draws with it,
       unless they use OpenRouter's for pictures in Setup. OpenAI may ask
       for its organization to be verified before it draws. OpenAI's keys
       start sk-proj-, sk-svcacct- or, for older ones, sk-. */
    openai: {
      name: 'OpenAI',
      title: 'Add OpenAI for live calls and pictures',
      keysUrl: 'https://platform.openai.com/api-keys',
      prefix: 'sk-',
      /* OpenRouter's and Anthropic's keys start sk- too. */
      notPrefixes: ['sk-or-', 'sk-ant-'],
      minLength: 40,
      does: 'Lets you call your agents and talk with them out loud, live, and lets any of your agents ' +
        'make pictures, whatever they run on. On your own account. For pictures, OpenAI may first ask ' +
        'you to verify your organization on its site.',
      billing: 'The calls and pictures are billed to your OpenAI account. You can set a limit on the key there.',
      added: { row: 'Working. Your agents can answer calls and make pictures with it.', next: 'Call one of your agents to try it.' }
    },
    /* **Ollama's hosted models** (#432). Its keys have no prefix its docs
       name, so the paste waits for length alone -- and still turns away a
       key that starts like another company's. */
    'ollama-cloud': {
      name: 'Ollama Cloud',
      title: 'Add Ollama Cloud for your agents',
      keysUrl: 'https://ollama.com/settings/keys',
      prefix: '',
      notPrefixes: ['sk-or-', 'sk-ant-', 'sk-proj-', 'sk-svcacct-'],
      minLength: 32,
      does: 'Lets your agents run on Ollama\'s hosted models, on your own account.',
      billing: 'What your agents use counts against your Ollama plan. You can see your usage there.',
      added: { row: 'Working. Your agents can use it.', next: 'Ask one of your agents to switch to it.' }
    },
    /* **An Ollama the person runs** (#437): no key. The card asks where it
       is, the harness asks that address for its models from the machine the
       agents run on -- this card has no network of its own -- and the person
       picks one. */
    ollama: {
      name: 'Ollama',
      title: 'Add your own Ollama',
      takes: 'address',
      does: 'Lets your agents run on a model from an Ollama you run yourself, on your own computer or on the machine your agents run on.',
      billing: 'Nothing to pay anyone: the model runs on your own machine.',
      added: { row: 'Working. Your agents can use it.', next: 'Ask one of your agents to switch to it.' }
    },
    /* **Gmail & Gcal** (#445): not a provider, but the Setup card sets it up
       the same way. It takes the Gmail address and one Google app password,
       which the harness alone reads, to run the mail and calendar tools:
       Yuki, 2026-09-27, "harness-only". Google shows the
       password as four groups of four letters. */
    gmail: {
      name: 'Gmail & Gcal',
      title: 'Set up Gmail & Gcal for your agents',
      takes: 'app-password',
      keysUrl: 'https://myaccount.google.com/apppasswords',
      // Gmail's own settings, at Forwarding and POP/IMAP, where Folder size
      // limits are (#1274): the first signed-in account's.
      imapUrl: 'https://mail.google.com/mail/u/0/#settings/fwdandpop',
      does: 'Lets your agents read your Gmail and your Google Calendar, on your own account.',
      billing: 'Nothing to pay: it is your own Google account.',
      added: { row: 'Kept by the harness for your mail and calendar.', next: 'Ask one of your agents about your mail or your calendar.' }
    },
    /* **iCloud Mail & Calendar** (#1017): not a provider either. It takes
       the person's iCloud address and one Apple app-specific password, which
       the harness checks with Apple and alone keeps. */
    icloud: {
      name: 'iCloud Mail & Calendar',
      title: 'Set up iCloud Mail & Calendar for your agents',
      takes: 'icloud-app-password',
      keysUrl: 'https://account.apple.com/account/manage',
      does: 'Lets your agents read your iCloud Mail and calendars, and send mail and add events when you ask.',
      billing: 'Nothing to pay: it is your own Apple account.',
      added: { row: 'Kept by the harness for your mail and calendar.', next: 'Ask one of your agents about your mail.' }
    },
    /* **Bluesky** (#892): not a provider either. It takes the person's
       handle and one Bluesky app password, which the harness checks by
       logging in, and alone keeps. */
    bluesky: {
      name: 'Bluesky',
      title: 'Connect Bluesky for your agents',
      takes: 'bluesky-app-password',
      keysUrl: 'https://bsky.app/settings/app-passwords',
      does: 'Lets your agents read your Bluesky and post for you when you ask.',
      billing: 'Nothing to pay: it is your own Bluesky account.',
      added: { row: 'Kept by the harness for your agents.', next: 'Your agents will read your Bluesky with it, and post when you ask.' }
    },
    /* **A website login** (#1110): not a provider either. It takes the
       address of the page the person logs in on, their username there and
       its password, which the harness alone keeps, as given (agent-driven
       logins, 2026-10-24): the person's agents log in with them, and the
       harness types the password. */
    site: {
      name: 'Website login',
      title: 'Add a website login',
      takes: 'site-login',
      does: 'Your agents can use this site as you, in their browser. They log in themselves; the harness types the password into the site\'s own password box, so they never see it, and keeps the site\'s session so they don\'t log in every time.',
      billing: 'Nothing to pay: it is your own account on the site.',
      added: { row: 'Kept by the harness for your agents.', next: 'When you ask one of your agents for something on this site, it logs in with this. If the site refuses it, you\'re told in this chat.' }
    }
  };
  function provider(id) {
    return Object.prototype.hasOwnProperty.call(PROVIDERS, id) ? PROVIDERS[id] : null;
  }

  function b64encode(bytes) {
    let s = '';
    for (let i = 0; i < bytes.length; i++) s += String.fromCharCode(bytes[i]);
    return btoa(s);
  }
  function b64decode(str) {
    const bin = atob(String(str));
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
    return out;
  }
  function hex(bytes) {
    let s = '';
    for (let i = 0; i < bytes.length; i++) s += bytes[i].toString(16).padStart(2, '0');
    return s;
  }

  /* Spaces and line breaks don't matter: strip them, never scold. */
  function stripSecret(s) { return String(s).replace(/\s+/g, ''); }

  /* **A Google app password** (#445): 16 letters or digits once spaces are
     out. The harness checks the same. */
  function validateAppPassword(s) {
    const stripped = stripSecret(s);
    return { stripped: stripped, complete: /^[A-Za-z0-9]{16}$/.test(stripped) };
  }
  /* **A Bluesky handle** (#892): an @ at the start dropped, lower-cased, a
     dotted domain name. The harness checks the same. */
  function validateHandle(s) {
    const t = String(s).trim().replace(/^@/, '').toLowerCase();
    return { handle: t, complete: t.length <= 253 &&
      /^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$/.test(t) };
  }
  /* **A Bluesky app password** (#892): four groups of four letters or
     digits, joined by hyphens. The harness checks the same. */
  function validateBlueskyPassword(s) {
    const stripped = stripSecret(s).toLowerCase();
    return { stripped: stripped, complete: /^[a-z0-9]{4}(-[a-z0-9]{4}){3}$/.test(stripped) };
  }
  /* An address as a person types one: one @, and a dotted domain after it. */
  function validateAccount(s) {
    const t = String(s).trim();
    return { trimmed: t, complete: /^[^\s@]+@[^\s@.]+(\.[^\s@.]+)+$/.test(t) };
  }
  /* **An iCloud address** (#1017): an address on icloud.com, me.com or
     mac.com, in any case, lower-cased. The harness checks the same. */
  function validateIcloudAddress(s) {
    const t = String(s).trim().toLowerCase();
    return { trimmed: t, complete: /^[^\s@]+@(icloud\.com|me\.com|mac\.com)$/.test(t) };
  }
  /* **An Apple app-specific password** (#1017): 16 letters once spaces and
     dashes are out, sealed as Apple shows it, xxxx-xxxx-xxxx-xxxx, in lower
     case. The harness checks the same. */
  function validateApplePassword(s) {
    const stripped = String(s).replace(/[\s-]+/g, '').toLowerCase();
    const complete = /^[a-z]{16}$/.test(stripped);
    return { stripped: stripped, complete: complete,
      dashed: complete ? stripped.replace(/^(.{4})(.{4})(.{4})(.{4})$/, '$1-$2-$3-$4') : '' };
  }

  function validateKey(providerId, s) {
    const p = provider(providerId);
    const stripped = stripSecret(s);
    /* A key that starts like another company's is not sealed at all: sent,
       it would go to a provider it is not for (deploy, reviewing #417). */
    const foreign = !!p && (p.notPrefixes || []).some(function (x) { return stripped.indexOf(x) === 0; });
    return {
      stripped: stripped,
      foreign: foreign,
      complete: !!p && !foreign && stripped.length >= p.minLength && stripped.indexOf(p.prefix) === 0
    };
  }

  /* The signed payload is a fixed-layout byte string, not JSON:
     byte 0       version, = 1
     bytes 1..32  handoff_pk, raw 32 bytes
     bytes 33..40 expires_at, unix seconds, big-endian uint64
     bytes 41..   handoff id, ascii, no terminator (length is the remainder) */
  function signedPayload(c) {
    if (!c || typeof c !== 'object') throw new Error('bundle: not an object');
    if (c.v !== WIRE_V) throw new Error('bundle: version');
    if (typeof c.handoff !== 'string' || !c.handoff.length || c.handoff.length > 64) {
      throw new Error('bundle: handoff id');
    }
    const pk = b64decode(c.handoff_pk);
    if (pk.length !== 32) throw new Error('bundle: handoff_pk');
    if (!Number.isInteger(c.expires_at) || c.expires_at < 0) throw new Error('bundle: expires_at');
    const idBytes = new TextEncoder().encode(c.handoff);
    const out = new Uint8Array(41 + idBytes.length);
    out[0] = WIRE_V;
    out.set(pk, 1);
    for (let i = 0; i < 8; i++) out[33 + i] = Math.floor(c.expires_at / Math.pow(2, 56 - 8 * i)) & 0xff;
    out.set(idBytes, 41);
    return out;
  }

  /* Checked when the card opens. ORDER IS LOAD-BEARING: the signature first,
     and only a bundle whose signature verifies may have its expiry believed
     -- the signature covers expires_at, so an expiry read off a bundle that
     failed verification is whatever an attacker chose. A signature failure
     is the hostile screen, since a corrupted bundle and a substituted one
     look the same; a verified bundle past its deadline is the harmless
     expired one. Anything malformed takes the hostile reading. */
  function verifyBundle(c, nowSec) {
    try {
      const ipk = b64decode(c.identity_pk);
      const sig = b64decode(c.handoff_sig);
      if (ipk.length !== 32 || sig.length !== 64) return { ok: false, fatal: 'invalid' };
      const payload = signedPayload(c);
      if (!nacl.sign.detached.verify(payload, sig, ipk)) return { ok: false, fatal: 'invalid' };
      if (nowSec >= c.expires_at) return { ok: false, fatal: 'expired' };
      return { ok: true };
    } catch (e) {
      return { ok: false, fatal: 'invalid' };
    }
  }

  /* One submission: a fresh ephemeral key pair and nonce per attempt. The
     plaintext is JSON, so a second kind of secret later needs no new
     protocol, and its keys are in a fixed order -- secret_type, provider,
     secret -- because the golden vector's ciphertext is over exactly that
     text. The card keeps no copy of the key. */
  function newSubmit(c, providerId, secret) {
    if (!provider(providerId)) throw new Error('provider');
    return sealedUpdate(c, JSON.stringify({
      secret_type: 'provider-key',
      provider: providerId,
      secret: stripSecret(secret)
    }));
  }

  /* **Gmail & Gcal** (#445): the app password and the address it is for,
     sealed as a key is. */
  function newAppPasswordSubmit(c, providerId, account, password) {
    const p = provider(providerId);
    if (!p || p.takes !== 'app-password') throw new Error('provider');
    const a = validateAccount(account), pw = validateAppPassword(password);
    if (!a.complete || !pw.complete) throw new Error('app password');
    return sealedUpdate(c, JSON.stringify({
      secret_type: 'google-app-password',
      provider: providerId,
      secret: pw.stripped,
      account: a.trimmed
    }));
  }

  /* **Bluesky** (#892): the app password and the handle it is for, sealed
     as a key is. */
  function newBlueskySubmit(c, providerId, handle, password) {
    const p = provider(providerId);
    if (!p || p.takes !== 'bluesky-app-password') throw new Error('provider');
    const h = validateHandle(handle), pw = validateBlueskyPassword(password);
    if (!h.complete || !pw.complete) throw new Error('app password');
    return sealedUpdate(c, JSON.stringify({
      secret_type: 'bluesky-app-password',
      provider: providerId,
      secret: pw.stripped,
      account: h.handle
    }));
  }

  /* **iCloud Mail & Calendar** (#1017): the app-specific password and the
     address it is for, sealed as a key is. */
  function newIcloudSubmit(c, providerId, account, password) {
    const p = provider(providerId);
    if (!p || p.takes !== 'icloud-app-password') throw new Error('provider');
    const a = validateIcloudAddress(account), pw = validateApplePassword(password);
    if (!a.complete || !pw.complete) throw new Error('app password');
    return sealedUpdate(c, JSON.stringify({
      secret_type: 'icloud-app-password',
      provider: providerId,
      secret: pw.dashed,
      account: a.trimmed
    }));
  }

  /* **A website login's address** (#1110): the page the person logs in
     on, https only, as the harness checks too; its host, lower-cased, says
     which site. */
  function validateSiteAddress(s) {
    const t = String(s).trim();
    const m = /^https:\/\/([A-Za-z0-9.-]+)(:[0-9]{1,5})?([/?#]\S*)?$/.exec(t);
    return { url: t, host: m ? m[1].toLowerCase() : '',
      complete: !!m && t.length <= 500 && m[1].indexOf('.') > 0 && m[1].slice(-1) !== '.' };
  }
  /* A username or an email there: anything but empty, without its outer
     spaces or a control character. */
  function validateSiteUser(s) {
    const t = String(s).trim();
    return { user: t, complete: t.length > 0 && t.length <= 254 && !/[\u0000-\u001f\u007f]/.test(t) };
  }
  /* What the harness opens: a ciphertext of at most 2048 bytes, 16 of them
     the box's own. */
  const MAX_PLAIN = 2048 - 16;
  /* **A website login** (#1110): the password as typed -- one may begin or
     end with a space -- with the address and the username, or for a new
     password the login's id, which the harness takes only for one of the
     person's own. What is too long to seal throws 'too long'. */
  function newSiteSubmit(c, providerId, login, password) {
    const p = provider(providerId);
    if (!p || p.takes !== 'site-login') throw new Error('provider');
    const pw = String(password);
    if (!pw.length) throw new Error('password');
    let plain;
    if (login && login.id) {
      if (!/^[0-9a-f]{1,64}$/.test(login.id)) throw new Error('login');
      const u = validateSiteUser(login.user || '');
      if (!u.complete) throw new Error('site');
      plain = { secret_type: 'site-login', provider: providerId, secret: pw, login: login.id, account: u.user };
    } else {
      const a = validateSiteAddress(login ? login.url : ''), u = validateSiteUser(login ? login.user : '');
      if (!a.complete || !u.complete) throw new Error('site');
      plain = { secret_type: 'site-login', provider: providerId, secret: pw, account: u.user, login_url: a.url };
    }
    const text = JSON.stringify(plain);
    if (new TextEncoder().encode(text).length > MAX_PLAIN) throw new Error('too long');
    return sealedUpdate(c, text);
  }

  /* **An Ollama the person runs** (#437): its address, as the harness's
     listing wrote it, and the model picked from that listing, sealed as a
     key is. */
  function newAddressSubmit(c, providerId, address, model) {
    const p = provider(providerId);
    if (!p || p.takes !== 'address') throw new Error('provider');
    if (typeof address !== 'string' || !address || typeof model !== 'string' || !model) {
      throw new Error('address');
    }
    return sealedUpdate(c, JSON.stringify({
      secret_type: 'provider-address',
      provider: providerId,
      secret: address,
      model: model
    }));
  }

  /* Asks the harness for the models at `address`: not sealed, because an
     address is not a secret, and the harness answers only this card's own
     handoff, from the person's own one-to-one. */
  function listModels(c, address) {
    return { payload: { v: WIRE_V, kind: 'keycard.list_models', handoff: c.handoff,
      address: String(address).trim().slice(0, 300) } };
  }

  function sealedUpdate(c, plaintext) {
    const pair = nacl.box.keyPair();
    const nonce = nacl.randomBytes(24);
    const ct = nacl.box(new TextEncoder().encode(plaintext), nonce, b64decode(c.handoff_pk), pair.secretKey);
    /* The submission is the update's `payload`: a webxdc update is an item
       `{payload, info?, ...}`, and dc-core refuses one without `payload`
       ("missing field `payload`"). Sent bare, it never left Yuki's desktop,
       and the card waited on Checking (#338, 2026-09-27). */
    return {
      update: {
        payload: {
          v: WIRE_V,
          kind: 'handoff.submit',
          handoff: c.handoff,
          epk: b64encode(pair.publicKey),
          nonce: b64encode(nonce),
          ct: b64encode(ct)
        }
      }
    };
  }

  /* State over the WHOLE replayed sequence: setUpdateListener replays from
     serial 0 on every open, on any device. Updates naming another handoff
     id, or none, are ignored outright, and so are unknown kinds and unknown
     fields -- the wire format's rule, which lets a v1.x result reach a card
     that cannot be replaced.
     `awaiting` is a fresh attempt in flight: a submit after the latest
     result, so the card shows checking rather than a stale ending. An
     opened result stays the ending even if a later resubmit is refused.
     A result whose `opened` is neither true nor false is malformed, and the
     ambiguous case takes the hostile reading: it lands on unopenable. */
  function derive(c, updates) {
    const view = { submitted: false, stage: null, success: null, refusal: null, result: null, awaiting: false };
    let submitIdx = -1;
    let resultIdx = -1;
    for (let i = 0; i < updates.length; i++) {
      let u;
      try { u = typeof updates[i] === 'string' ? JSON.parse(updates[i]) : updates[i]; }
      catch (e) { continue; }
      if (!u || typeof u !== 'object' || u.v !== WIRE_V) continue;
      if (!c || typeof u.handoff !== 'string' || u.handoff !== c.handoff) continue;
      if (u.kind === 'handoff.submit') { view.submitted = true; submitIdx = i; }
      else if (u.kind === 'handoff.progress' && typeof u.stage === 'string') { view.stage = u.stage; }
      else if (u.kind === 'handoff.result') {
        if (u.opened === true) view.success = u;
        else view.refusal = u;
        resultIdx = i;
      }
    }
    view.result = view.success || view.refusal;
    view.awaiting = view.submitted && submitIdx > resultIdx;
    return view;
  }

  /* **An Ollama's models** (#437), over the same replay and by the same
     rules: how many asks, the latest one, and the latest answer, which says
     either the models or why there are none. `listing` is an ask the
     harness has not answered yet. */
  function deriveModels(c, updates) {
    const view = { asks: 0, asked: '', models: null, listing: false };
    let askIdx = -1;
    let modelsIdx = -1;
    for (let i = 0; i < updates.length; i++) {
      let u;
      try { u = typeof updates[i] === 'string' ? JSON.parse(updates[i]) : updates[i]; }
      catch (e) { continue; }
      if (!u || typeof u !== 'object' || u.v !== WIRE_V) continue;
      if (!c || typeof u.handoff !== 'string' || u.handoff !== c.handoff) continue;
      if (u.kind === 'keycard.list_models') {
        view.asks += 1;
        view.asked = typeof u.address === 'string' ? u.address : '';
        askIdx = i;
      }
      else if (u.kind === 'keycard.models') {
        const models = Array.isArray(u.models)
          ? u.models.filter(function (m) { return typeof m === 'string' && m; }).slice(0, 200) : [];
        view.models = {
          address: typeof u.address === 'string' ? u.address : '',
          models: models,
          error: typeof u.error === 'string' ? u.error.slice(0, 300)
            : Array.isArray(u.models) ? null : 'The answer had no list of models.'
        };
        modelsIdx = i;
      }
    }
    view.listing = askIdx > modelsIdx;
    return view;
  }

  /* The ambiguous case takes the hostile reading: telling a person "safe to
     retry" when they were attacked hands the key over a second time;
     telling them to delete it when it was merely corrupt costs two minutes.
     So an opened:false with a reason this card does not know is
     unopenable -- but `unavailable` is a known reason, and the one refusal
     that must never read as hostile: the harness could not try at all. */
  function endingFor(r) {
    if (!r) return null;
    if (r.opened === true) {
      return { key: r.provider && r.provider.ok === true ? 'added' : 'refused' };
    }
    if (r.reason === 'expired') return { key: 'expiredPost' };
    if (r.reason === 'spent') return { key: 'spent' };
    if (r.reason === 'unavailable') return { key: 'unavailable' };
    return { key: 'unopenable' };
  }

  return {
    WIRE_V: WIRE_V, PROVIDERS: PROVIDERS, provider: provider,
    b64encode: b64encode, b64decode: b64decode, hex: hex,
    stripSecret: stripSecret, validateKey: validateKey,
    validateAppPassword: validateAppPassword, validateAccount: validateAccount,
    newAppPasswordSubmit: newAppPasswordSubmit,
    validateHandle: validateHandle, validateBlueskyPassword: validateBlueskyPassword,
    newBlueskySubmit: newBlueskySubmit,
    validateIcloudAddress: validateIcloudAddress, validateApplePassword: validateApplePassword,
    newIcloudSubmit: newIcloudSubmit,
    validateSiteAddress: validateSiteAddress, validateSiteUser: validateSiteUser, newSiteSubmit: newSiteSubmit,
    MAX_PLAIN: MAX_PLAIN,
    signedPayload: signedPayload, verifyBundle: verifyBundle,
    newSubmit: newSubmit, newAddressSubmit: newAddressSubmit, listModels: listModels,
    derive: derive, deriveModels: deriveModels, endingFor: endingFor
  };
})(nacl);
self.KeyCard = KeyCard;
