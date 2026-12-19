# Handoff wire format v1: the key card and the harness

This is the protocol between the key card (the webXDC app of #338) and the harness (`crates/vilago/src/handoff.rs`, #337). The card encrypts a provider key on the person's device, and only the harness can open it, once.

It is ported from cubby's `cubby-handoff-wire-format.md` (2026-09-01, revised after a protocol review, in the old n-way group folder). There it carried a Google app password to cubby; here it carries a provider key to the harness. What changed is listed at the end. The design is `docs/designs/2026-09-25-adding-a-provider-from-chat.md`.

Everything is JSON. Binary values are **standard base64 with padding**. Encryption is NaCl box (Curve25519-XSalsa20-Poly1305) and the signature is Ed25519, matching TweetNaCl.js v1.0.3 on the card's side.

## Baked into the card when it is sent

These are constants in the card's HTML, written by the harness between markers. They are not transmitted, and nothing in the update stream can change them:

    {
      "v": 1,
      "handoff":     "<id: 32 lowercase hex digits>",
      "identity_pk": "<base64, 32 bytes, Ed25519>",
      "handoff_pk":  "<base64, 32 bytes, Curve25519>",
      "expires_at":  <unix seconds, integer>,
      "handoff_sig": "<base64, 64 bytes: Ed25519 signature by identity_pk over the signed payload>"
    }

The **signed payload** is a fixed byte layout, not JSON. Raw bytes keep it clear of canonicalization questions, and there are enough of them that the signature vouches for one key, for one handoff, until one moment:

    byte  0      : version, = 1
    bytes 1..32  : handoff_pk, raw 32 bytes
    bytes 33..40 : expires_at, unix seconds, big-endian uint64
    bytes 41..   : the handoff id, ascii, no terminator (its length is the remainder)

A signature over the bare key would vouch for it permanently: a stale bundle would stay valid for ever, and a retired key, if recovered, could be replayed.

**The card MUST verify `handoff_sig` before it encrypts anything**, and refuse to go on if it fails.

**The card MUST check `expires_at` when it opens**, not when it submits. That is why the expiry is in the bundle. Otherwise the person goes to the provider, makes a key, pastes it, and only then learns the link was dead.

## Golden vectors: pin both implementations to these, not to each other

The card is a file on somebody's phone and cannot be updated in place. A layout change therefore does not break a test; it breaks every card already sent, and surfaces days later as "the link my agent sent doesn't work". So each side asserts against these values, never against its own encoder.

The signature and box vectors were computed with TweetNaCl.js v1.0.3 (`nacl.min.js`, sha256 `973cc5733cc7432e30ee4682098f413094f494bccf76a567c23908c5035ddbbc`), the library the card vendors. The harness's tests in `handoff.rs` pin them literally, and the card's tests pin the same values.

**1. The layout** (verbatim from cubby's):

    handoff_pk  = 32 bytes, 0x00 through 0x1f
    expires_at  = 1788278400   (2026-09-01T16:00:00Z)
    handoff_id  = "0123456789abcdef"

    payload (hex) =
      01
      000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f
      000000006a96f680
      30313233343536373839616263646566

This vector catches two mutations that a self-referential test does not: writing `expires_at` little-endian, and adding a stray length prefix.

**2. The signature over that payload.** The identity seed is 32 bytes, 0x40 through 0x5f (`nacl.sign.keyPair.fromSeed`):

    identity_pk (hex) = 2543b92ff1095511476adc8369db6ddc933665a11978dda1404ee1066ca9559d
    handoff_sig (hex) = 7901d7063e7b63db999f329258a4edbbe46b4d80d0df9a6d92beaa251c656d96
                        061dbd7b0a12e1e77a853f9d86d882fdbe94559a314ef307fe970dcb5aeaf00e

Ed25519 is deterministic, so an implementation that signs this payload with this seed must produce these bytes exactly.

**3. A submission's box.**

    handoff secret key = 32 bytes, 0x60 through 0x7f
    handoff_pk (hex)   = 675dd574ed7789310b3d2e7681f3790b466c773b1521fecf36577958371ea52f
    ephemeral secret   = 32 bytes, 0x80 through 0x9f
    epk (base64)       = ST6C/HRGSlkmiBdiPSBTxeuOLMSpiLT+4XnsawENUx0=
    nonce              = 24 bytes, 0xa0 through 0xb7
    nonce (base64)     = oKGio6SlpqeoqaqrrK2ur7CxsrO0tba3
    plaintext          = {"secret_type":"provider-key","provider":"openrouter","secret":"sk-or-v1-golden-vector-not-a-real-key"}
    ct (base64)        = dhlckirZLfzYiq6kQmWHUymlAPdTvWR31HZC6SCs7D1H4kHcJFExXdskBcdzcj8M
                         /bnavkdr0EIg/aGhq9XwzFPZPKx8P81dkdI9KKIwTU9EuQCzsBPUnl0ntNjtI+KC
                         hwBsCUu0wggOimpxQfilOQKI3jxfnsU=

`ct` is `nacl.box(plaintext, nonce, handoff_pk, ephemeral secret)`. The harness must open it to exactly the plaintext.

If the layout ever genuinely has to change, that is a **version bump**, not an edit: version byte 2. The harness then keeps verifying version 1 for as long as a card already sent might still be opened.

## Card to harness: the submission

Sent with webXDC `sendUpdate`:

    {
      "v": 1,
      "kind": "handoff.submit",
      "handoff": "<handoff id>",
      "epk":   "<base64, 32 bytes: the card's ephemeral Curve25519 public key>",
      "nonce": "<base64, 24 bytes>",
      "ct":    "<base64: nacl.box(plaintext, nonce, handoff_pk, ephemeral secret)>"
    }

The plaintext inside is itself JSON, so a second kind of secret later needs no new protocol:

    { "secret_type": "provider-key", "provider": "openrouter", "secret": "sk-or-v1-…" }

- `provider` says which provider the key is for, as the card offered it.
  It travels inside the ciphertext, beside the key it names.
- The card strips whitespace from `secret` before encrypting.
- The card keeps no copy after sending, and never renders it again.
- The harness accepts a ciphertext of at most 2048 bytes. A real one is a few hundred.

## Harness to card: status updates

There are two messages: one when the work starts, and one when it finishes. The card rebuilds its state from the whole replayed sequence, so an intermediate update is safe:

    { "v":1, "kind":"handoff.progress", "handoff":"<id>", "stage":"decrypted" }

    {
      "v": 1,
      "kind": "handoff.result",
      "handoff": "<id>",
      "opened": true,
      "provider": { "ok": false, "reason": "<why, in words, never the key>" }
    }

When the harness could not open the submission at all:

    { "v": 1, "kind": "handoff.result", "handoff": "<id>",
      "opened": false, "reason": "expired" | "spent" | "unopenable" | "unavailable" }

**`opened` and `provider` are independent.** `opened: true` with `provider.ok: false` means the key was read, and then the provider refused it. The two call for opposite advice, and must never be collapsed into one boolean. `provider.ok: true` means the provider answered a request made with the key, which is the check a turn relies on (`provider_answers`, #283). It does not mean the harness stored the key.

## In the Tasks app: a bundle asked for, not built in (#805)

Since #805 a provider's key is typed into the Setup flow of the Tasks app, on the board card in a person's one-to-one with one of their agents (their seat card), and since #806 Gmail & Gcal's app password too. No key card is sent any more; one already sent keeps working through its own handler until its handoff expires.

A Tasks card stays in its chat for months and a handoff lives 24 hours, so no bundle is built into the card. What is built in is the harness's **identity**: the public half of `handoffs/identity`, as standard base64, written between `/*IDENTITY*/` and `/*IDENTITY_END*/` as the app's `IDENTITY_PK` (`vilago_board::card(identity_pk)`). Every Tasks card the harness sends carries it, a group's too. A card built with another identity than the harness's now is replaced, as a card of another version is (`CardRef.identity` in `cards.json`, `board::card_for`).

When a flow reaches the key, the app asks for a bundle:

```json example=handoff_request
{"v":1,"kind":"handoff.request","flow":"openrouter","nonce":"9f2a4c8e0b7d16e5","row":"t5"}
```

- `flow` is a provider kind -- `openrouter`, `openai`, `ollama-cloud` or `ollama` -- or `gmail` (#806), or `ponto` for a Ponto connection's key (Ponto step 5, below).
- `nonce` is 16 hex digits the app makes for this request.
- `row` is there only when the flow began from a task row: the row's id. The harness closes that row as the person, "added OpenRouter", once the key is kept, and leaves it open otherwise.

The harness answers on a seat card only, and only while its chat is still that person's one-to-one. It makes a handoff for the person and the flow, records it as this card's -- a `sent` line in `keycards.jsonl` with `request` 0, `flow` and `row` -- and posts the bundle with the request's nonce:

```json example=handoff_bundle
{"v":1,"kind":"handoff.bundle","nonce":"9f2a4c8e0b7d16e5","flow":"openrouter",
 "handoff":"00112233445566778899aabbccddeeff","handoff_pk":"Z13VdO13iTELPS52gfN5C0ZsdzsVIf7PNld5WDcepS8=",
 "expires_at":1790000000,
 "handoff_sig":"eQHXBj57Y9uZnzKSWKTtu+RrTYDQ35ptkr6qJRxlbZYGHb17ChLh53qFP52G2IL9vpRVmjFO8wf+lw3LWurwDg=="}
```

The bundle carries no `identity_pk`: the app checks it against the identity built into it, never against a key that came in an update. While a handoff of this card's for the same flow and row is live -- its key on disk, unspent and unexpired -- a second request is answered with that handoff's bundle, signed again (Ed25519 signs deterministically, so the bytes are the same), never with a new handoff. A person who opens a flow ten times costs one handoff.

The app checks the bundle as a key card checks its baked one -- the signature, then `expires_at` -- and that `nonce` is its own request's, before it encrypts anything.

For `gmail` the plaintext carries the address with the app password, as the key card's Gmail flow sealed it. The harness checks only their shape -- an address with a dotted domain, and 16 letters or digits once spaces are out -- and writes them 0600 where only it reads them:

```json example=gmail_plaintext
{"secret_type":"google-app-password","provider":"gmail","secret":"abcdefghijklmnop","account":"yuki@gmail.com"}
```

**Bluesky** (#892) seals the person's handle in `account` and the app
password in `secret`:

```json example=bluesky_plaintext
{"secret_type": "bluesky-app-password", "provider": "bluesky", "secret": "abcd-efgh-ijkl-mn12", "account": "yuki.bsky.social"}
```

**iCloud Mail & Calendar** (#1017) seals the person's iCloud address in
`account` and the app-specific password in `secret`, in the dashed form Apple
shows. The harness checks their shape -- an address on icloud.com, me.com or
mac.com, and 16 letters -- and then the pair with Apple, with one `PROPFIND`
at `https://caldav.icloud.com/`, before it keeps anything; the result's
`reason` says why when it did not:

```json example=icloud_plaintext
{"secret_type": "icloud-app-password", "provider": "icloud", "secret": "abcd-efgh-ijkl-mnop", "account": "jexample@mac.com"}
```

**Website logins** (#1110) seal the address of the page the person logs in
on in `login_url`, their username or email there in `account`, and the
password in `secret`, as typed. The harness keeps them as given, with no
check (agent-driven logins, 2026-10-24: the person's agents log in with
them, and the harness types the password; `site_login::add_with`): the
result's `site` names the site it kept, and its `reason` says why when it
kept nothing -- an address that isn't https or holds a username or a
password, or a second login for a site.

```json example=site_plaintext
{"secret_type": "site-login", "provider": "site", "secret": "correct-horse-battery", "account": "yuki@example.com", "login_url": "https://power.example.com/login"}
```

A Change of a login already kept names that login's `id`, as the facts
give it, in `login`, inside what is sealed, so it can't be changed in
transit, with its username in `account` and its password in `secret`. The
harness changes only a login of the person's own, as given, with no check;
it ends a refused password's hold, and the agent that found it refused is
told on its task to try again. A Change from a Board from before it carried
`account` keeps the login's own username:

```json example=site_password_plaintext
{"secret_type": "site-login", "provider": "site", "secret": "a-new-password", "login": "0123456789abcdef", "account": "yuki@example.com"}
```

**Disconnecting** (#892, #984, #985): Setup's Connections card sends this on
the person's seat card, for `bluesky`, `gmail` or `icloud`, naming the account by the
`id` the facts give it. It is taken only from their own one-to-one; the
harness deletes what it kept of that account -- for Gmail & Calendar, its
app password first, with its calendar sync held and the shared mail reader
stopped; then the reader's copy of it, and the store, which held the mail;
then its calendar sync's state and synced calendars -- and answers with
nothing to say. It leaves the person one task, in their one-to-one, to
revoke the app password at Google, Apple or Bluesky. `ok` is `false` when it could
not delete the password: nothing else was done, `said` says so, and the card
offers Disconnect again. A card from before #985 names no `account`: with
one linked that one is meant, and with two or more the answer is `ok: false`,
"Choose the account in Setup.":

```json example=connection_disconnect
{"v": 1, "kind": "connection.disconnect", "request": "d1", "connection": "bluesky", "account": "did:plc:yuki1"}
```

```json example=connection_result
{"v": 1, "kind": "connection.result", "request": "d1", "ok": true, "said": ""}
```

**Choosing main** (#985): with two or more of a kind, the card's radio sends
this. Only a linked account can be main; the answer is the same
`connection.result`, `ok: false` with what to say otherwise, and the facts
that follow tick it:

```json example=connection_main
{"v": 1, "kind": "connection.main", "request": "m1", "connection": "gmail", "account": "yuki@work.example"}
```

**Setup's question after mail is set up** (#2019, step 3): "Want an agent to
look for mail that asks you something and draft replies?" is asked at the end
of the Gmail and iCloud flows. Yes sends this, with `on: true`; the harness makes
the quiet job (woken by any mail, 8am to 8pm in the person's zone, in this
one-to-one, for the agent of the chat, with the mock's prompt) once, and
answers `mail.drafts.result`: `ok` with what the job does, or `ok: false` with
why not (their mail isn't set up). Not now sends nothing, and nothing is made.
`on: false` is answered `ok` and makes nothing:

```json example=mail_drafts
{"v": 1, "kind": "mail.drafts", "request": "d1", "on": true}
```

```json example=mail_drafts_result
{"v": 1, "kind": "mail.drafts.result", "request": "d1", "ok": true, "said": "Unu - j1 looks at new mail every 15 minutes, 8am to 8pm, every day, and drafts a reply to any that asks you something. Nothing is sent without your tap."}
```

**A website login's page** (#1110 2c, M7 and M10) asks for the login's use
log when it opens, for one of the person's own logins by its `id`, from
their own one-to-one only, answered `site.result`: the use log's last 50
lines, oldest first, each `{at, agent, row, from, outcome}`, never a secret.
An `id` that isn't the person's is answered `ok: false`. `site.again`, Log in
again now from a Board from before agent-driven logins, is answered `ok:
false`: the person's agents log in themselves now.

```json example=site_uses
{"v": 1, "kind": "site.uses", "request": "u1", "login": "0123456789abcdef"}
```

```json example=site_again
{"v": 1, "kind": "site.again", "request": "a1", "login": "0123456789abcdef"}
```

```json example=site_result
{"v": 1, "kind": "site.result", "request": "a1", "ok": false, "login": "0123456789abcdef", "said": "Your agents log in to it themselves now: ask one to open the site."}
```

Remove is `connection.disconnect` with `"connection": "site"` and the login's
`id` in `account`. The harness deletes the login's folder, its password
first, and ends any of the person's agents' browsers holding a website
login. It answers with nothing to say, and leaves no task: a site has no app
password to revoke.

A Gmail & Calendar flow's `handoff.result` names the account it linked,
`"provider": {"ok": true, "account": "yuki@work.example"}`, and its last
screen says "yuki@work.example is linked".

**The nonce is not signed, and nothing relies on it.** The signed payload is `version ‖ handoff_pk ‖ expires_at ‖ id`: it names no card and no flow, so a bundle carried from one place to another verifies wherever it lands. What makes a replayed bundle harmless is on both sides:

- **The app takes a bundle only on the card it was posted to** (#1025's 10-25 item). The harness posts it, as every update, signed for that card's own id (#1065, `cards::post`), and the app takes no `handoff.bundle` that isn't: one made for another card -- another person's seat card, or posted with no card id -- is neither sealed to nor kept as the first bundle for the flow's nonce. Only a seat card, whose bytes say so (`SEAT`, #1232), takes a handoff update at all. So a secret typed into Setup goes only to a handoff the harness made for that card's person. That binding is the update's signature, not the bundle's: the v1 payload names no person or card, and needs no v2 to.
- **The card binding, in the harness.** A `handoff.submit` on a seat card is opened only for a handoff recorded as that card's (`KeyCards::seat_handoffs`). One sealed with another card's bundle -- another person's, or the same person's in another one-to-one -- is answered `unopenable`, and that handoff is not touched.
- **The flow binding.** Once opened, the plaintext's `provider` must be the purpose in the handoff's key file, its `secret_type` the one that purpose takes (`provider-key`, `provider-address`, `google-app-password`, `icloud-app-password`, `bluesky-app-password`, `site-login` or `ponto-token`), and the purpose the flow the card recorded or the key card was sent for (`keycard::sealed_for`). Otherwise the answer is `unopenable` and nothing is kept; the handoff is spent. This applies to a key card's submission too.

A submission from a seat card whose chat is no longer the person's one-to-one is answered `unopenable` and its handoff destroyed, as a key card's is. The submission, its progress and its result are otherwise as above.

## Claude's sign-in in the Tasks app (#807)

A person adds Claude, on their own Claude subscription, from the Setup tab of the Tasks app on their seat card. The harness runs `claude setup-token` for them (`reauth::Renewal`, as a renewal from chat does), the app opens the sign-in link it prints, and the code Claude's page shows is sealed to a handoff like a key. It never passes through the chat.

The app starts the login:

```json example=claude_start
{"v":1,"kind":"claude.start","request":"0f1e2d3c4b5a6978"}
```

- `request` is 16 hex digits the app makes for this start. Every answer to it carries it.
- The harness answers on a seat card only, while its chat is still the person's one-to-one, as for `handoff.request`.
- **One login per person.** A second start while one is waiting, from this card or another of theirs, is given the same link, and starts nothing.

When Claude Code is not installed, the harness fetches it with mise first (about 223 MB), and says so. `already` is true when the background fetch at start (#809) is fetching it right now: the card then says it is still downloading rather than starting.

```json example=claude_fetching
{"v":1,"kind":"claude.fetching","request":"0f1e2d3c4b5a6978","already":false}
```

Then the link the CLI printed:

```json example=claude_link
{"v":1,"kind":"claude.link","request":"0f1e2d3c4b5a6978","url":"https://claude.ai/oauth/authorize?code=true&state=EXAMPLE"}
```

The app opens it only on `https://claude.ai/` or `https://platform.claude.com/`. Or why the login did not start, through `reauth::masked`, so nothing token-shaped the CLI printed reaches the card:

```json example=claude_failed
{"v":1,"kind":"claude.failed","request":"0f1e2d3c4b5a6978","reason":"Claude Code is not installed here, and there is no mise to fetch it with"}
```

The code is sealed as a key is. The app asks for a bundle with `"flow": "claude"` (`handoff.request` above), and seals:

```json example=claude_plaintext
{"secret_type":"claude-code","provider":"claude","secret":"the code Claude's page showed"}
```

The flow binding holds for it as for a key: the key file's purpose, the flow recorded for the card's handoff, and the plaintext's `provider` are all `claude`, and its `secret_type` is `claude-code`.

**Where the code goes.** The harness opens the submission and types the code into the waiting login of the person in the handoff's key file, never the card's (`keycard::claude_code`, `claudelogin::finish_from_card`). Then one `claude -p` call is made with the token the CLI printed. Only if that answers is the token moved to `secrets/<person>-claude-<person>` (0600) and `claude-<person>` recorded in their `providers.jsonl`. Signing in again replaces the token only once the new one has answered: a failed check leaves the old token and the provider as they were. The code is held in memory and typed into the login: nothing writes it, and the spent record holds only the outcome.

The answer is `handoff.result`:

- `"opened": true, "provider": {"ok": true}`: Claude is added.
- `"opened": true, "provider": {"ok": false, "reason": "..."}`: the sign-in or the check failed. `reason` is Claude's own words, through `reauth::masked`, with the CLI's echo of the code shown as `[the code]`.
- `"opened": false, "reason": "no_login"`: no login of the person's was waiting. It ended after 15 minutes, or the harness restarted. The app offers Start again, not the hostile screen. `no_login` is in the Tasks app's reasons from its first version with this flow, so no card already sent maps it to the hostile branch.

```json example=claude_no_login
{"v":1,"kind":"handoff.result","handoff":"00112233445566778899aabbccddeeff","opened":false,"reason":"no_login"}
```

A code pasted in the chat still finishes a login started in the chat, until that path is removed. It never finishes one started from the app.

## A website's sign-in code

There's no handoff for one now (#1992): the person replies with it in their
own one-to-one with the agent logging in (`docs/agent-config-wire-format.md`).

## A Ponto connection's key (Ponto step 5)

Setup's Connect a service asks for a bundle with `"flow": "ponto"`, one flow
for every connection, and seals the key in `secret` with what it is for in
`ponto`, so nothing in transit can point a key at another connection
(`ponto_setup::Sealed`). Exactly one of:

- `catalog`: a catalog entry, by the id the facts' `ponto_catalog` gives it,
  with its `private_host` as `http://name:port` for one on the person's own
  network (`asks_private_host`);
- `form`: the by-hand form, as the person typed it -- `name`, `about`,
  `hosts`, `private_host`, `placement` (a header with its template, Basic, or
  a query parameter, with `{}` where the key goes), `env` and `test_path`.
  The harness writes the description from it, with a fresh id
  (`ponto::form`). **For a remote MCP server** (Ponto step 9c), `mcp_url`
  is its `https://` address, and the form names no `hosts` but its host, no
  `private_host`, `env` or `test_path`: the address's host is its one host,
  and its check is listing its tools. **For a program's MCP server**
  (Ponto step 10a3), `local` names it: `tool`, mise's name for its release
  from a backend `install_tool` allows, or `npm:` and an npm package's
  name (step 10b2), or `pypi:` and a PyPI package's (step 10b3), or `mcpb:` and an MCPB
  bundle's `https://` address (step 10b4b); `version`, exact, or for a bundle its SHA-256 in
  lower-case hex, as its registry entry's `fileSha256` gives it; `command`, its
  program's name and its arguments, and for a bundle nothing, since its manifest says;
  `env`, each `NAME=value` it's given, a bundle's `user_config` values among them by their names,
  with `{key}` where its key's stand-in goes; `reach`, other hosts it
  reaches as `host:port`; and `now`, true when its person said to install
  a version under a week old (step 10b4), left out otherwise. `hosts` are where its key goes, with no
  `private_host`, `env` or `test_path`. The harness installs it in the
  server's own directory, then lists its tools as its check, and keeps
  nothing of it when either fails;
- `replace`: a connected one, by its id, whose key this replaces. Its rules
  stay as they are;
- `draft`: a connection an agent drafted (Ponto step 6b), by the id the
  facts' `ponto_drafts` give it. The harness builds the description from
  the draft it kept, checked again now, and forgets the draft once the key
  is kept. One dismissed, drafted again or a week old is gone, and keeps
  nothing; nothing of the person's own network comes with it.

`rule` and `groups` may come beside `catalog` or `form`; left out, they are
ask before changes and one-to-ones only. **`everyone`** (#1830), true, asks
for the connection to be for everyone on the vilago. The harness takes it
only from the install's operator, only for a new connection to a service
the catalog lets be shared (the facts' `shareable`; `everyone` there says
it's offered to this person), and refuses it otherwise, keeping nothing,
whatever a card sends. Until the install-wide store lands, it is refused
for that too. **What is sealed is never a
description**: a catalog entry's words and its terms line are the build's
own (j2's N1 on #1358).

```json example=ponto_plaintext
{"secret_type": "ponto-token", "provider": "ponto", "secret": "lin_api_0123456789abcdef", "ponto": {"catalog": "linear"}}
```

```json example=ponto_form_plaintext
{"secret_type": "ponto-token", "provider": "ponto", "secret": "0123456789abcdef0123", "ponto": {"form": {"name": "Forgejo at work", "about": "Our issues.", "hosts": ["code.example.com"], "placement": {"header": {"name": "Authorization", "template": "token {}"}}, "env": ["FORGEJO_TOKEN"], "test_path": "/api/v1/user"}}}
```

```json example=ponto_mcp_plaintext
{"secret_type": "ponto-token", "provider": "ponto", "secret": "ghp_0123456789abcdef0123", "ponto": {"form": {"name": "GitHub's MCP server", "about": "Issues and code.", "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}}, "mcp_url": "https://api.githubcopilot.com/mcp/"}}}
```

```json example=ponto_local_plaintext
{"secret_type": "ponto-token", "provider": "ponto", "secret": "ghp_0123456789abcdef0123", "ponto": {"form": {"name": "GitHub's MCP server", "about": "Issues and code.", "hosts": ["api.github.com"], "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}}, "local": {"tool": "github:github/github-mcp-server", "version": "0.20.1", "command": ["github-mcp-server", "stdio"], "env": ["GITHUB_PERSONAL_ACCESS_TOKEN={key}"], "reach": []}}}}
```

**A program that takes no key** (Ponto step 10c2): its command and values
put `{key}` nowhere, so its `secret` is empty and its `hosts` may be too.
The harness keeps it with a key of its own, which nothing is given. With
no host, it reaches nothing outside the machine:

```json example=ponto_keyless_plaintext
{"secret_type": "ponto-token", "provider": "ponto", "secret": "", "ponto": {"form": {"name": "Memory", "about": "A knowledge graph of what to remember.", "hosts": [], "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}}, "local": {"tool": "npm:@modelcontextprotocol/server-memory", "version": "2.0.1", "command": ["mcp-server-memory"], "env": ["MEMORY_FILE_PATH=~/memory.jsonl"], "reach": []}}}}
```

```json example=ponto_draft_plaintext
{"secret_type": "ponto-token", "provider": "ponto", "secret": "acme_0123456789abcdef", "ponto": {"draft": "d-0123456789abcdef"}}
```

```json example=ponto_replace_plaintext
{"secret_type": "ponto-token", "provider": "ponto", "secret": "lin_api_fedcba9876543210", "ponto": {"replace": "linear"}}
```

- **The flow binding** holds as for a key: the key file's purpose, the flow
  recorded for the card's handoff and the plaintext's `provider` are all
  `ponto`, and its `secret_type` is `ponto-token`.
- **The key is checked before it is kept**, with the connection's test
  request, through the way out on a grant of its own
  (`ponto_setup::check`). An MCP server's check is listing its tools, the
  same way (`mcp_adopt::list_tools`), and they are kept as its first list. One that fails keeps nothing, and the result's
  `reason` says why: `{"ok": false, "reason": "Linear didn't take the key:
  it answered 401: it doesn't take this key, or not for this"}`.
- **A key kept is answered with the card's line and the connection's id**,
  which the Board's Rules screen and the connection's page name it by; the
  chat is sent the harness's own line on what agents see and may do:

```json example=ponto_kept
{"v": 1, "kind": "handoff.result", "handoff": "00112233445566778899aabbccddeeff", "opened": true, "provider": {"ok": true, "note": "Linear is connected, signed in as Yuki.", "id": "linear"}}
```

**A connection's rules, and Disconnect**, by its id, from the person's own
seat card in their one-to-one only; `request` is 16 hex digits.
`ponto.rules` sets the connection's rule -- `read_only` or
`read_and_change`, for any connection (#2039) -- and whether it works in
the person's groups too, keeping its key. An older card's
`ask_before_changes` is taken as `read_and_change`, and its `trusts_hints`
is ignored: an MCP server's calls go with no card (#2039).
`ponto.unlink` forgets the key and leaves the person a task to revoke it
where they made it, as Bluesky's Disconnect does. Each is answered
`ponto.result`, `ok: false` with what to say when it was not done, and fresh
facts follow:

```json example=ponto_rules
{"v": 1, "kind": "ponto.rules", "request": "0123456789abcdef", "id": "linear", "rule": "read_only", "groups": true}
```

```json example=ponto_unlink
{"v": 1, "kind": "ponto.unlink", "request": "fedcba9876543210", "id": "linear"}
```

**Take back** an "always" yes (#1382) and **Always allow** (#1950) went
with #2039: no yes is kept for more than once. An older card's
`ponto.forget_always`, as below, or `ponto.service` is answered
`ponto.result` with `ok: false`, saying so, and nothing is written:

```json example=ponto_forget_always
{"v": 1, "kind": "ponto.forget_always", "request": "0123456789abcdef", "id": "github", "yes": "actions:7"}
```

**An MCP server's tools as listed now** (Ponto step 9c), from its page,
when the facts' `mcp.changed` says its server lists other tools than the
person approved: `ponto.approve_tools` names the connection, and the list
by the facts' `mcp.pin`. A list listed otherwise since isn't approved, and
it is answered `ponto.result` as above:

```json example=ponto_approve_tools
{"v": 1, "kind": "ponto.approve_tools", "request": "0123456789abcdef", "id": "github-s-mcp-server", "pin": "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"}
```

**A local server's newer version, installed** (Ponto step 10b5), from its
page, when the facts' `local.newer` names one: `ponto.update` names the
connection and the version, with `now: true` when its person said to
install it though it's under a week old, left out otherwise. It's
installed beside the one it replaces and listed, and the connection moves
to it only then. It is answered `ponto.result` as above once it's done,
which can be minutes on, with fresh facts:

```json example=ponto_update
{"v": 1, "kind": "ponto.update", "request": "0123456789abcdef", "id": "memory", "version": "2.2.0"}
```

**Back to the one an update replaced** (Ponto step 10b5), from its page,
when the facts' `local.back` names it: `ponto.revert` names the
connection. It is put back unless its files changed since, and the newer
one's folder goes. It is answered `ponto.result` as above:

```json example=ponto_revert
{"v": 1, "kind": "ponto.revert", "request": "0123456789abcdef", "id": "memory"}
```

**A local MCP server, looked up in the MCP registry** (Ponto step 10c1),
from Setup's program form: `ponto.registry` names a search's words, or a
server's name in the registry (`<namespace>/<server>`). It names no
connection, since there is none yet. It's asked through the way out and
never changes anything:

```json example=ponto_registry
{"v": 1, "kind": "ponto.registry", "request": "0123456789abcdef", "query": "io.github.example/demo"}
```

It is answered `ponto.registry_found`: the servers that can be installed
here, at most 10, each with its publisher as the registry checked it
(`{"github": owner}` or `{"domain": name}`) and each way to install it, as
the program form takes it. A name's npm `program` is from npm's record of
that version; a search's is left `null` until its person picks one, which
asks again by its name. `needs` are values or arguments it needs with no
default, for its person to give; `said` is what else there is to say; a
way with `refused` can't be offered, saying why. `ok: false` says what
went wrong:

```json example=ponto_registry_found
{"v": 1, "kind": "ponto.registry_found", "request": "0123456789abcdef", "query": "io.github.example/demo", "ok": true, "said": "", "servers": [{"name": "io.github.example/demo", "title": "Demo", "about": "Its notes.", "version": "1.2.3", "publisher": {"github": "example"}, "repository": "https://github.com/example/demo", "ways": [{"tool": "npm:@example/demo-mcp", "version": "1.2.3", "needs": [{"name": "DEMO_URL", "about": "Your instance's address"}], "said": ["It can also be given DEMO_DEBUG."], "program": "demo-mcp", "args": ["stdio"], "env": ["DEMO_TOKEN={key}", "DEMO_REGION=eu"]}]}]}
```

**Dismiss** a draft an agent made (Ponto step 6b), from its page under
"Drafted for you": `ponto.dismiss` names it by the id the facts'
`ponto_drafts` give it. It is forgotten, nothing is linked, and it is
answered `ponto.result` as above, `ok: false` when it isn't there any more:

```json example=ponto_dismiss
{"v": 1, "kind": "ponto.dismiss", "request": "0123456789abcdef", "id": "d-0123456789abcdef"}
```

```json example=ponto_result
{"v": 1, "kind": "ponto.result", "request": "0123456789abcdef", "id": "linear", "ok": true, "said": ""}
```

**An SSH connection** (Ponto step 17a), from the person's own seat card in
their one-to-one only; `request` is 16 hex digits, and `id` the
connection's.
`ponto.ssh_scan` asks a server for its host keys, by its address and port,
before the person pins one. It is answered `ponto.ssh_keys`: each key the
broker can check, with its fingerprint as `ssh-keygen -l` shows it, or
`ok: false` and what to say. Whatever answered at that address may not be
the server, so the person compares a fingerprint with the server's own
before pinning its key, or pastes a line from a `known_hosts` they trust.
`ponto.ssh_link` links a new one: its name, its servers -- each with the
name agents use, its address, port, the users it may sign in as and its
pinned host keys, as `known_hosts` has them -- and its switch for groups.
The harness makes its key, and its facts then carry the line for each
server's `authorized_keys` (`authorized`, starting `restrict`).
`ponto.ssh_rules` sets its switch for groups, keeping its key.
`ponto.ssh_unlink` forgets it and its key, and says which servers'
`authorized_keys` to take its line out of. The last three are answered
`ponto.result`, and fresh facts follow, each SSH connection as
`{"kind": "ponto_ssh", ...}` among the connections:

```json example=ponto_ssh_scan
{"v": 1, "kind": "ponto.ssh_scan", "request": "0123456789abcdef", "id": "home", "address": "100.101.102.103", "port": 22}
```

```json example=ponto_ssh_keys
{"v": 1, "kind": "ponto.ssh_keys", "request": "0123456789abcdef", "id": "home", "ok": true, "said": "", "keys": [{"line": "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOx0wd4m4zEhSYV0hQGZ6Yk4sT3U5HtnN4vT5bTq3H3S", "fingerprint": "SHA256:Ys0rthSTpoiC9LthpB43QR2FLCKwLgXD8pSDvCXY6WU"}]}
```

```json example=ponto_ssh_link
{"v": 1, "kind": "ponto.ssh_link", "request": "0123456789abcdef", "id": "home", "name": "Home server", "servers": [{"name": "home", "address": "100.101.102.103", "port": 22, "users": ["jexample"], "host_keys": ["ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOx0wd4m4zEhSYV0hQGZ6Yk4sT3U5HtnN4vT5bTq3H3S"]}], "groups": false}
```

```json example=ponto_ssh_rules
{"v": 1, "kind": "ponto.ssh_rules", "request": "0123456789abcdef", "id": "home", "groups": true}
```

```json example=ponto_ssh_unlink
{"v": 1, "kind": "ponto.ssh_unlink", "request": "fedcba9876543210", "id": "home"}
```

**The real key, handed to an agent** (Ponto step 8d, #1404), from the
connection's page: `ponto.hand_in` names the connection and one of the
person's own agents -- never an envoy -- and `on`. Turning it on needs
`understood: true`, which the card sends only after the person has said yes
to its warning: the agent, and anything it runs, can read the key and send
it anywhere; the connection's rule may not hold for it, since it can make
changes with the key without a card; and masking only keeps it out of
transcripts. Off takes it back. It is answered `ponto.result` as above, and the facts' `handed` lists
the agents that have it. On is refused for a connection whose facts say
`hands_in: false` (GitLab's, #1421), and the card offers no switch there:

```json
{"v": 1, "kind": "ponto.hand_in", "request": "0123456789abcdef", "id": "linear", "agent": "j1", "on": true, "understood": true}
```

**Signing in on another device** (Ponto step 13b, RFC 8628's device
grant), for a catalog entry whose facts say `signs_in`, instead of pasting
a key: `ponto.sign_in` names the entry, with the person's `rule` and
`groups` as a key's paste takes them. Signing in again to one connected
already keeps its rules, whatever these say. From the person's own seat
card in their one-to-one only; `request` is 16 hex digits.

```json example=ponto_sign_in
{"v": 1, "kind": "ponto.sign_in", "request": "0123456789abcdef", "catalog": "github", "rule": "read_and_change", "groups": false}
```

The harness asks the provider for codes, on the project's client id or the
install's operator's (`config.toml`'s `[ponto.client_ids]`), and answers
`ponto.code`: the code to type, `user_code`, and where to type it,
`verification_uri` -- always `https://` on the provider's own host -- with
`verification_uri_complete` when the provider gives one, and when the code
runs out, `expires_at`, in Unix seconds. Never the device code, which stays
with the harness:

```json example=ponto_code
{"v": 1, "kind": "ponto.code", "request": "0123456789abcdef", "id": "github", "user_code": "WDJB-MJHT", "verification_uri": "https://github.com/login/device", "expires_at": 1793400900}
```

Once the person says yes on the provider's page -- or no, or the code runs
out -- it answers `ponto.result`: `ok: true` with the card's line as `said`
("GitHub is connected, signed in as hiroyuki."), and fresh facts follow; or
`ok: false` with why. One that couldn't start is answered `ponto.result`
alone, with no `ponto.code`. Starting again ends the sign-in before it.
The tokens go to the connection, never to an agent: the access token is
its secret, and a refresh token its grant, which the refresh owner keeps
alive.

**Signing in on the service's own page** (Ponto step 14, OAuth's code with
PKCE), for a catalog entry whose facts say `sign_in: "code"`. The same
`ponto.sign_in` starts it. The harness checks vilago's client document
(`cimd::check`), finds the service's endpoints, makes the PKCE verifier and
a `state`, and answers `ponto.authorize`:
- `url`: the service's own page to say yes on, `https://` on one of the
  entry's hosts, carrying vilago's client id, the redirect, the `state` and
  the challenge;
- `host`: that page's host;
- `relay`: the redirect, vilago's sign-in page;
- `expires_at`: when the sign-in runs out, in Unix seconds.

The verifier never leaves the harness:

```json example=ponto_authorize
{"v": 1, "kind": "ponto.authorize", "request": "0123456789abcdef", "id": "linear", "url": "https://linear.app/oauth/authorize?response_type=code&client_id=https%3A%2F%2Fauth.vilago.dev%2Foauth%2Fclient.json&redirect_uri=https%3A%2F%2Fauth.vilago.dev%2Foauth%2Fcb&scope=read%2Cwrite&state=Wq3Jb1bS0rD7kXH2mN8pQe&code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM&code_challenge_method=S256", "host": "linear.app", "relay": "https://auth.vilago.dev/oauth/cb", "expires_at": 1793400900}
```

The service sends the person on to `relay`
(`site/auth.vilago.dev/oauth/cb.html`), which shows the whole address it was
opened at: the code, `state` and `iss`. The person copies it into the card.
The card checks that it's at `relay`, with the `state` that `url` carried,
and says so when the service said no (`error`). Then it sends it as
`ponto.paste`, with a `request` of its own and the entry. It comes from the
person's own seat card, in their one-to-one only:

```json example=ponto_paste
{"v": 1, "kind": "ponto.paste", "request": "fedcba9876543210", "catalog": "linear", "blob": "https://auth.vilago.dev/oauth/cb?code=lin_code_0123456789abcdef&state=Wq3Jb1bS0rD7kXH2mN8pQe&iss=https%3A%2F%2Flinear.app"}
```

**It isn't sealed:** with PKCE the code is no use without the verifier,
and the first paste with this sign-in's `state` spends it, good or bad.

The harness checks the address again, and `iss` (RFC 9207). It exchanges
the code with the verifier through the way out, and answers `ponto.result`
to the paste's `request`, as a device's sign-in is answered: `ok: true`
with the card's line, and fresh facts follow; or `ok: false` with why.
- **One that couldn't start** is answered `ponto.result` to the sign-in's
  `request`, with no `ponto.authorize`.
- **Starting again** ends the sign-in before it.
- **The tokens go to the connection,** as a device's do, and a connection
  signed in this way has `engine: "code_with_pkce"`.

**An MCP server added by its address** (Ponto step 11c), from Setup's MCP
form, signs in the same way where it asks for a sign-in. First the card
asks with `ponto.probe`, from the person's own seat card in their
one-to-one only. `form` is the form as the person typed it: the server's
`name`, what it's `about`, and its `mcp_url`, nothing else:

```json example=ponto_probe
{"v": 1, "kind": "ponto.probe", "request": "0123456789abcdef", "form": {"name": "Example", "about": "Its issues and docs.", "mcp_url": "https://mcp.example.com/mcp"}}
```

The harness sends the server an `initialize` with no token, through the
way out. A 401 asks for a sign-in. It finds the resource metadata the
401's `WWW-Authenticate` names on the server's own host (RFC 9728 §5.1),
else the well-known one, else, with none, the server's origin. The
metadata names its sign-in server, whose host joins the server's, and
every endpoint must be on one of the two. It answers `ponto.probed`:
- `sign_in`: `true` when it signs in this way;
- `hosts`: then, where its token would go, the server's host first;
- `resource`: then, the resource it signs in for, as its metadata names it:
  the address itself, or its origin or a prefix of its path ending at a
  segment, on the same scheme, host and port (j2 on #1455). Anything else is
  refused. The sign-in, the exchange and every refresh name it, and its
  grant keeps it where it isn't the address;
- `said`: why not, when something stopped it, for the card to say beside
  the paste. A server that answers without asking for a sign-in is
  `sign_in: false` with nothing said, and gets the paste as before.

```json example=ponto_probed
{"v": 1, "kind": "ponto.probed", "request": "0123456789abcdef", "sign_in": true, "hosts": ["mcp.example.com", "auth.example.com"], "said": "", "resource": "https://mcp.example.com/mcp"}
```

The card shows those hosts beside the paste. Then `ponto.sign_in` carries
the same form, the `hosts` shown, and the person's `rule` and `groups`, in
place of a catalog entry:

```json example=ponto_sign_in_by_address
{"v": 1, "kind": "ponto.sign_in", "request": "fedcba9876543210", "form": {"name": "Example", "about": "Its issues and docs.", "mcp_url": "https://mcp.example.com/mcp"}, "hosts": ["mcp.example.com", "auth.example.com"], "rule": "read_and_change", "groups": false}
```

- **The harness looks again,** and refuses a sign-in found on other hosts
  than `hosts`.
- **Then it answers `ponto.authorize` as above.** Its `id` is the new
  connection's, made from the name as a hand-made key's is.
- **The paste names that `id`** in place of an entry:

```json example=ponto_paste_by_address
{"v": 1, "kind": "ponto.paste", "request": "00112233445566ff", "id": "example", "blob": "https://auth.vilago.dev/oauth/cb?code=ex_code_0123456789abcdef&state=Wq3Jb1bS0rD7kXH2mN8pQe&iss=https%3A%2F%2Fauth.example.com"}
```

The connection is the person's own (`origin: "by_hand"`, terms not
checked), signed in with `engine: "code_with_pkce"`. Its check is listing
its tools, and its refresh names its `mcp_url` as its resource.

**Signing in to it again** is `ponto.sign_in` with its `id` in place of an
entry, from its page. Its rules stay as they are, whatever `rule` and
`groups` say, and a sign-in that has moved off its hosts is refused:

```json
{"v": 1, "kind": "ponto.sign_in", "request": "0123456789abcdef", "id": "example", "rule": "read_and_change", "groups": false}
```

## Codex's sign-in in the Board (#986)

A person adds Codex, on their own ChatGPT plan, from the Setup tab of the Board on their seat card. The harness runs `codex login --device-auth` for them (`reauth::Renewal`, `Login::CodexDeviceAuth`). It prints a link and a one-time code, which the person enters on OpenAI's page. Nothing comes back through the app or the chat: codex finishes by itself once the code is entered.

The app starts the sign-in. `row`, when the flow was opened from a row, is as `claude.start`'s:

```json example=codex_start
{"v":1,"kind":"codex.start","request":"0f1e2d3c4b5a6978"}
```

- `request`, the seat card only, and the person's own one-to-one only, as for `claude.start`.
- **One sign-in per person.** A second start while one waits, from this card or another of theirs, gets the same link and code, starts nothing, and is told how it ends.

When codex is not installed, the harness fetches it with mise first (about 354 MB), and says so. `already` means as it does for Claude:

```json example=codex_fetching
{"v":1,"kind":"codex.fetching","request":"0f1e2d3c4b5a6978","already":false}
```

Then the link and the code the CLI printed. The app opens the link, and shows the code, only on `https://auth.openai.com/`:

```json example=codex_link
{"v":1,"kind":"codex.link","request":"0f1e2d3c4b5a6978","url":"https://auth.openai.com/codex/device","code":"ABCD-EFG23"}
```

The person must first turn on ChatGPT Settings → Security → Device code authorization, or OpenAI refuses the code. The code works for 15 minutes.

**Once codex has signed in**, the harness checks the login under a directory of its own (`codexlogin::finish`):
1. It picks the account's top listed model from `codex debug models`.
2. It makes one `codex exec` request on that model.

Only if that answers is the login kept, as it stands after the check, at `secrets/<person>-codex-<person>` (0600). Then `codex-<person>` is recorded in their `providers.jsonl` on that model. Signing in again replaces the login and adds nothing:

```json example=codex_result
{"v":1,"kind":"codex.result","request":"0f1e2d3c4b5a6978","ok":true,"said":"Codex added, on gpt-6-luna. Choose it for an agent in that agent's settings."}
```

Or why not, before the link or after it: codex not found, the code expired, the sign-in refused, or the check unanswered. It goes through `reauth::masked`. Nothing was added:

```json example=codex_failed
{"v":1,"kind":"codex.failed","request":"0f1e2d3c4b5a6978","reason":"The code expired after 15 minutes. Start again."}
```

**The kept login is copied into each of the person's codex agents** (`credentials::seed_codex_auth`). A ChatGPT login's refresh token rotates, so a refresh in an agent's copy is copied back to the kept login after the turn (`credentials::after_codex_run`). That happens only when the copy is the same account's ChatGPT login, refreshed later; the person's other agents then get it at their next turn.

## The failure taxonomy: the ambiguous case takes the hostile advice

The two possible mistakes cost different amounts. Telling a person "safe to retry" when they were attacked hands the key over a second time. Telling them "cancel it and ask for a fresh link" when it was only corrupt costs them two minutes. So:

- **`expired`**: the id is known and its deadline has passed. This is harmless, and the harness can prove it. The card offers to ask for a fresh link and tells the person to keep the key.
- **`spent`**: the id matches a **spent record**, meaning the harness issued it and it has already been used. Harmless, and provable, because the record is the proof.
- **`unopenable`**: **anything else**. That includes an id the harness has no record of at all, and a live id whose ciphertext will not open. The harness cannot tell corruption from an attacker who swapped `identity_pk` and `handoff_pk` together, so the card verified happily against the attacker's own identity. This reason drives the hostile screen: no retry, revoke the key at the provider, and wait for a fresh link.
- **`unavailable`**: **the harness could not try.** It could not read or write its own files. That is our failure, and it must **not** take the hostile screen: the person's key is fine and nothing was tampered with. Retrying is safe, but pointless until the fault is fixed, so the card offers "tell my agent" rather than a retry button.

The distinction is made where it is known. A decrypt that fails is `unopenable`; failing to read the key file is `unavailable`. The harness is the consumer here, with no gate process between it and the key, so there is no exit code to misread. `Refused` in `handoff.rs` is the one place the four answers are produced.

**The general rule:** a failure caused by our own limit is never the hostile branch, **unless an attacker can choose to trigger it.** Where the input is attacker-shaped, the branch the attacker can pick must be the one they gain nothing from. An oversize ciphertext is therefore `unopenable`: the sender chooses its size, and a real one is far under the limit.

**"Never issued" cannot be proven, so it is not a harmless branch.** An attacker composing a whole bundle picks the id too, and a made-up id is the natural choice. So an unrecognised id is hostile, and a made-up id sent twice is still `unopenable`: no spent record is written for an id that was never issued.

    id matches a live handoff, opens          -> opened
    id matches a live handoff, past expiry    -> expired
    id matches a live handoff, will not open  -> unopenable  (hostile screen)
    id matches a spent record of an expiry    -> expired
    id matches any other spent record         -> spent       (harmless screen)
    id matches nothing                        -> unopenable  (hostile screen)
    the harness could not read its own files  -> unavailable

**What the hostile screen is not.** The result path is unauthenticated: something that can post into the card can fabricate a result, or suppress one. So the screen protects against an honestly broken system, and against a key substituter who did not also suppress the result. It is not an attacker-proof control.

## Where it lives in the harness

All of this is in the harness home, which no agent sandbox is granted:

- `handoffs/identity`: the Ed25519 seed. Made once, mode 0600, used only to sign.
- `handoffs/keys/<id>`: one handoff's private key, with its expiry, its person and what it was for. Mode 0600, and **deleted as soon as it is used**, or once it expires unused. A handoff lives 24 hours.
- `handoffs/spent/<id>`: the spent record, which outlives the key.
  - It is claimed first, with `O_EXCL`, so of two submissions racing for one id exactly one decrypts.
  - It holds the outcome, never the key.
  - It is kept 30 days past the handoff's expiry: a record swept too early turns a harmless late submission into the hostile screen.
- The directories are mode 0700.

## Rules that matter more than the encoding

- **The result is observed, never assumed.** `provider.ok: true` means the provider answered, not that the key was saved.
- **One handoff id is used once.**
- **No message ever carries the plaintext secret**, in any field or in any error string.
- **Adding a value to the `reason` enum is a compatibility change, not an additive one: ship the card first, then the harness.** A card already on a phone maps every reason it does not know to the hostile branch. That is deliberate, because the reason arrives through the relay and an unknown value must never reach a reassuring screen. A new value would therefore silently reclassify its outcome as "you may have been attacked" in every card already sent. In cubby that happened with `unavailable`.
- **Unknown fields are ignored on both sides**, so a v1.x addition does not break a card already in somebody's chat.

## What the signature does not prove

On a key card the bundle is baked into the same `.xdc` the harness sends, so the signature guards the bundle's integrity and its expiry. It does **not** prove the card came from the harness: a forged card is a whole forged app. That is the look-alike risk, which the design accepts with the mitigations of #341: `vilago_board::refusal` refuses to send an agent's app named like the Tasks app or the key card, or carrying either's marker.

In the Tasks app the identity built in proves only that a bundle came from the key built into this card. It does not prove the card is the harness's either.

## What changed from cubby's format

- The secret is a provider key: `secret_type: "provider-key"`. Cubby's `account` field, the Google address, is gone.
- The result carries `provider: {ok, reason}` in place of cubby's `mail` and `calendar`.
- There is no separate gate process. Cubby classified the gate's stdout; here `unavailable` is the harness failing to read or write its own files.
- The id is 32 lowercase hex digits. The layout vector's `"0123456789abcdef"` is a layout example only.
- The signature and box vectors are new. Cubby's tests cross-checked the box by calling node at test time; here TweetNaCl.js's output is pinned literally, so the harness's tests need no node.
