# Approvals between the harness and the Tasks app (#840)

This is what the Tasks app and the harness send each other about requests. A
request is an approval or a confirmation: something an agent asked for,
which a person allows or doesn't. The design is
`docs/designs/2026-10-06-approvals-in-the-tasks-app-lld.md`.

The examples below are tagged `example=<name>`, and both sides test against
them. The app's tests (`crates/vilago-board/test/app.test.mjs`) load them as
golden inputs and outputs. The Rust tests pin `vilago_board::BoardRow`,
`Confirm` and the harness's `approval.result` to the same shapes.

## In the facts

Every row that stands for a request carries an `approval` block.

**On every card**, the block says which request the row stands for, and
nothing more:

```json example=row-waiting
{"id": "t5", "kind": "decision", "verb": "decide", "pointer": "aqua:BurntSushi/ripgrep", "room": "Dev Crew", "title": "install ripgrep", "state": "open", "from": "j1", "to": "yuki", "fromName": "j1", "toName": "Yuki", "legal": [], "updatedAt": 1791400000, "approval": {"ref": "installs:12", "decide": false}}
```

**On the deciding person's own seat card, while the request waits**, the block
also carries `decide: true` and what is asked, in the harness's own words:
- `agent` is who asks, as the person reads it: the agent, or for a join or a
  work ask the other person's agent ("Yuki's cj1");
- `body` is what is asked, in the harness's words, whole. A request too long
  for a card is settled before it is put (#840 PR 3), so none reaches one;
- `yes` and `no` are the answers' words;
- `always`, when present, is the words of the standing switch;
- `all` (#1879) and `service` (#1950) aren't sent since #2039, and the app
  draws no button for either where an older harness sends them;
- `reason`, when present, is the agent's own words for why it asks, at most
  500 characters, which the app shows apart from what the harness verified;
- `images`, when present (#892 PR 3b), is a Bluesky post's images, in order
  and at most four: each its `alt` text and `jpeg`, a preview the harness
  made from the very bytes that go out -- base64 of a JPEG at most 320 px a
  side. A request whose previews cannot all be had has no `asked` (#469:
  nothing approved unseen). The app draws a preview only when `jpeg` is
  base64 and at most 32,768 characters, and otherwise says the alt text
  alone.

```json example=row
{"id": "t5", "kind": "decision", "verb": "decide", "pointer": "aqua:BurntSushi/ripgrep", "room": "Dev Crew", "title": "install ripgrep", "state": "open", "from": "j1", "to": "yuki", "fromName": "j1", "toName": "Yuki", "legal": [], "updatedAt": 1791400000, "approval": {"ref": "installs:12", "decide": true, "asked": {"kind": "install", "agent": "j1", "body": "j1 asks to install ripgrep: aqua:BurntSushi/ripgrep 15.1.0.\nIt takes about 6.5 MiB, and there is 235.8 GiB free. It installs as the harness, outside every agent's sandbox, and is there for everyone here.", "yes": "Install it", "no": "Don't install it", "reason": "Yuki asked me to search the logs faster.", "at": 1791400000}}}
```

**A reply to a mail** (#2019, the mail reply card) also carries `reply` in
`asked`, which the app draws as the reply card (`docs/mocks/2026-11-25-mail-reply-card`):
- `name` is who it is for, the sender's name, else their address;
- `to` is the addresses it goes to: **the people on the mail's thread, fixed**,
  read from the mail by the harness, never the agent's or the person's;
- `her_mail` is the agent's one line on what the mail asks, and `subject` is
  the reply's, `Re:` the mail's;
- `text` is the draft, whole: what Send sends and Edit changes (the text only);
- `updated`, when true, says another mail came on the thread and the draft
  changed with it: **one card for each thread**, updated in place.
`body` still carries the same request in words, for an app from before it.

```json example=row-reply
{"id": "t9", "kind": "decision", "verb": "decide", "pointer": "mail", "room": "Yuki", "title": "send this mail from yuki@example.com to ana@example.org: \"Re: Dinner Friday?\"", "state": "open", "from": "j1", "to": "yuki", "fromName": "j1", "toName": "Yuki", "legal": [], "updatedAt": 1791400000, "approval": {"ref": "actions:41", "decide": true, "asked": {"kind": "act", "agent": "j1", "body": "j1 asks to send this mail from yuki@example.com to ana@example.org: \"Re: Dinner Friday?\"", "yes": "Send it", "no": "Don't send it", "at": 1791400000, "account": {"as": "Sends from", "value": "yuki@example.com", "main": true}, "reply": {"name": "Ana Ruiz", "to": ["ana@example.org"], "her_mail": "Ana asks if you're free for dinner on Friday, at 7pm at Lupa.", "subject": "Re: Dinner Friday?", "text": "Hi Ana,\n\nFriday at 7 sounds great.\n\nYuki"}}}}
```

**A key to paste** (#1981, a held store with a paste stand-in) also carries
`paste` in `asked`: `name` (what the field is for), `min` (the fewest
characters Store it takes, 8), and the card's own handoff -- `handoff`,
`handoff_pk`, `expires_at` and `handoff_sig`, as a `handoff.bundle` has them
(`docs/handoff-wire-format.md`), and `identity_pk`, which the app ignores:
it checks the bundle against the identity key it was built with, and draws
no Store it where it doesn't verify or has run out. A row for one offers
its screen, never Allow.

`decide` is true exactly where the harness takes `approval.decide`:
- the card is the person's own seat card;
- the request is that person's;
- it still waits;
- it isn't a new agent.

Everything in `asked` and in the row is agent-influenced text, and the app
escapes it.

A held request's row carries no `all` or `service` since #2039: only what
moves money is held, and it is allowed once. "Allow everything for this
task" (#1879) and "Always allow" (#1950) went.

A Bluesky post's row carries its images (#892 PR 3b; the previews shortened
here):

```json example=row-images
{"id": "t7", "kind": "decision", "verb": "decide", "pointer": "bluesky", "room": "Dev Crew", "title": "post on Bluesky", "state": "open", "from": "j1", "to": "yuki", "fromName": "j1", "toName": "Yuki", "legal": [], "updatedAt": 1791400000, "approval": {"ref": "actions:18", "decide": true, "asked": {"kind": "act", "agent": "j1", "body": "j1 asks to post this on Bluesky as @yuki.bsky.social, with 2 images: \"Sourdough at the bake sale\".\n\nAs @yuki.bsky.social\n\n> Sourdough at the bake sale\n\nWith 2 images:\n> image 1: Two loaves of sourdough on a cooling rack\n> image 2: The bake sale table, seen from the front\n\nThe harness does this itself, with your account -- your agents never see the password.", "yes": "Post it", "no": "Don't", "at": 1791400000, "images": [{"alt": "Two loaves of sourdough on a cooling rack", "jpeg": "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAA=="}, {"alt": "The bake sale table, seen from the front", "jpeg": "/9j/4AAQSkZJRgABAgAAAQABAAD/2wBDAA=="}], "account": {"as": "Posts as", "value": "@yuki.bsky.social", "main": true}}}}
```

A mail, a calendar write or a Bluesky write carries `account` (#985): what
it acts as -- `as` is "Sends from", "Posts as", "Likes as", "Reposts as",
"Messages as" or "Calendar <name> in" -- its `value`, the address or
`@handle`, and whether it is the person's `main` account now. Screen A
names it at the top, and says "Not your main" when it isn't.

**A confirmation** is something the person asked the seat's agent for in this
chat (LLD §1). It has no row. It goes out in the seat card's facts as
`confirms`:

```json example=confirm
{"ref": "installs:13", "asked": {"kind": "install", "agent": "j1", "body": "j1 asks to install agent-browser: npm:agent-browser 0.4.2.\nIt takes about 41 MiB, and there is 235.8 GiB free. It installs as the harness, outside every agent's sandbox, and is there for everyone here.", "yes": "Install it", "no": "Don't install it", "at": 1791400100}}
```

**A new agent an agent proposed** is never decided with Allow (LLD §1). It
is made in the New agent flow, which `#new-agent~create-<seq>` opens filled
in from it. The seat card's facts carry it, while it waits, as `creates`:

```json example=new-agent
{"ref": "provision:7", "agent": "j1", "title": "a tester for the bake sale", "details": "Tests the bake sale site.\n\n- check the forms", "provider": "cc", "reason": "Yuki wants the forms checked before the sale.", "at": 1791400200}
```

`provider` and `model` are present only when the agent named them. `reason`,
when present, is the proposing agent's own words for why, at most 500
characters, shown in the flow apart from what it proposed (#840 cleanup).

## The app's act

A tap on Allow or Don't allow, on the row or on screen A, or the Confirm
screen's button:
- `request` is 16 hex characters the app makes;
- `ref` names the request;
- `standing` is sent only when the switch is on;
- `scope` isn't sent since #2039. An older card sent `"task_all"` for
  "everything for this task" (#1879) and `"service"` for "Always allow"
  (#1950); the harness now refuses either and records nothing.

```json example=decide
{"v": 1, "kind": "approval.decide", "request": "0123456789abcdef", "ref": "installs:12", "allow": true}
```

```json example=decide-always
{"v": 1, "kind": "approval.decide", "request": "0123456789abcdef", "ref": "asks:3", "allow": true, "standing": true}
```

- `text` is sent only with a yes on a reply (#2019), and only when the person
  edited it: **the text Send sends**, replacing the draft's. It is the text
  alone; the people and the subject stay. A harness takes it only for a reply
  that still waits and only if it can go as a mail (not empty, within 20,000
  characters, no line a mail program would cut); otherwise nothing is sent and
  the answer says why. On any other request, or with a no, it is refused.

```json example=decide-text
{"v": 1, "kind": "approval.decide", "request": "0123456789abcdef", "ref": "actions:41", "allow": true, "text": "Hi Ana,\n\nFriday at 7 sounds great. I'll bring dessert!\n\nYuki"}
```

- `sealed` is sent only with a yes on a key to paste (#1981): a
  `handoff.submit`, as Setup's are, sealed to the card's `paste` handoff, whose
  plaintext is `{"secret_type": "paste", "secret": "<the key, trimmed>"}`. The
  harness keeps it sealed with the yes, and opens it only at the agent's next
  grant. A yes on a key to paste without it isn't taken.

The harness takes it only from the deciding person's own seat card, still in
their own one-to-one. From anywhere else nothing is answered.

## The harness's answer

The answer is `approval.result`, with fresh facts after it. `outcome` says what
the request came to:
- `allowed` or `not allowed`, by this tap, or by an earlier tap, another device
  or chat;
- `settled` when it was settled without a person's no (withdrawn, refused or
  expired);
- `refused` when this tap wasn't applied and the request stands as it was.

The same tap sent twice is answered the same way.

```json example=result-allowed
{"v": 1, "kind": "approval.result", "request": "0123456789abcdef", "ref": "installs:12", "outcome": "allowed", "said": "Installing ripgrep now. j1 can use it from its next turn after it is in."}
```

```json example=result-refused
{"v": 1, "kind": "approval.result", "request": "0123456789abcdef", "ref": "installs:12", "outcome": "refused", "said": "That request is not yours to decide."}
```

```json example=result-settled
{"v": 1, "kind": "approval.result", "request": "0123456789abcdef", "ref": "installs:12", "outcome": "settled", "said": "That was already settled: withdrawn by j1."}
```

## The links

Lines in chat open the app at:
- `index.html#approve-<row>`: screen A for an approval row;
- `index.html#confirm-<store>-<seq>`: the Confirm screen, for example
  `#confirm-installs-13`.

Both open only on the person's own seat card.
