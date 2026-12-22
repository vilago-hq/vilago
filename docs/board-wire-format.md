# The board between the harness and the Tasks app (#1643)

This is what the Tasks app (the board card) and the harness send each other
in the board's own protocol: the updates with a `type`. The other protocols
on the same card, each with a `kind`, have docs of their own:
`agent-config-wire-format.md`, `approval-wire-format.md`,
`envoy-wire-format.md` and `handoff-wire-format.md`.

The examples below are tagged `example=<name>`, and both sides test against
them:
- the harness's tests (`vilago-board`, `the_board_wire_format`) parse each
  one the card sends with the parser the harness uses, and build each one the
  harness sends with the function that sends it;
- the app's tests (`crates/vilago-board/test/55-board-wire.test.mjs`) check
  the page sends each of its own, field for field, from what a person does,
  and draws each of the harness's.

Every update is a webxdc status update, `{"payload": …}`. A card's log holds
both sides' updates, and each side reads past its own. Whatever the card
sends is attacker-shaped -- a webview on somebody else's device wrote it --
so the harness trusts its shape and nothing else, and a tap is applied only
for the person whose key the card's `self` matches (#532, #655).

Pebble's kinds aren't here: they're a different protocol, between a watch
and the harness, and are left for a later PR.

## Where a board line opens (#2254)

The `href` sits beside `info` and `payload` on the update. A move names its
row even if the row's facts are still waiting. An approval row opens in the
list, while the approval's own link opens its request. A link to Setup waits
for the settings. The card also makes the What's left fragment itself when
a person opens a tag. Keep the file name on links sent to the client.

```json example=info-links
{
  "work": "index.html",
  "row": "index.html#row-t2",
  "approvalRow": "index.html#row-t5",
  "approval": "index.html#approve-t5",
  "left": "index.html#left-parents",
  "setup": "index.html#setup-openai",
  "settings": "index.html#setup",
  "tasks": "index.html#tasks",
  "agent": "index.html#agent-j1",
  "new": "index.html#new-agent",
  "proposal": "index.html#new-agent~create-7",
  "confirm": "index.html#confirm-installs-13"
}
```

## From the card to the harness

### `act`: a person's tap on a row

Done, Not done yet, Cancel, a note and the rest. `action` is one of the
board's acts. `to` names whom a move, reassign or hand-on goes to, and is `null`
otherwise. `self` is the card's `selfAddr`, which the harness matches to a
person. A note goes in `note`, empty when there is none. A date's act
(`when`) carries `due` and `repeat` instead. Make urgent, Make stat and Not
urgent, in the ⋯ of a page, send `urgent`, `stat` and `not_urgent` (#1649),
taken only from the person's own chat, for their own agents' work.

```json example=act
{"type": "act", "id": "t1", "action": "close", "to": null, "self": "yukis-hash", "note": ""}
```

**Move to…** (#2253) sends `act` with `action` set to `move`, the new agent
in `to` and the row's `assignment` (zero when absent). The person confirms
from their own chat. The note is optional. A later assignment invalidates
the tap even if the task has since returned to the same agent. The new
facts keep the id, give the move time in `handedBy.at` and put that time
in `moved` on the corresponding note line.

**A tag added or taken off** (#2080) is `tag` or `untag`, with the tag in
`tag`, `#` optional, on the note's rule. One that isn't a tag, or a sixth,
is `refused`, in the harness's words.

```json example=act-tag
{"type": "act", "id": "t41", "action": "tag", "tag": "parents", "to": null, "self": "yukis-hash", "note": ""}
```

### `add`: a new item, from the person's own seat card

`title` alone for the person themselves. For someone else it also names
`for` and the chat `in`, and a date `due` with `zone` where one is set.

```json example=add
{"type": "add", "title": "buy milk", "self": "yukis-hash"}
```

### `open`: Open in the reviewer, for one of a row's results

`file` is the result's place in the row's `results`.

```json example=open
{"type": "open", "id": "t1", "file": 0, "self": "yukis-hash"}
```

### `opened`: a seat card has replayed its log, and asks for its lists

A card with no board or with a gap in the board it replayed requests
a full view with `none: true`. Signed readers from v0.18 include `boardRev`
and `configRev`, the last applied signed revisions or zero when absent.
Only the board uses revision repair. For a one-to-one issued with the
reader, a difference from the last successful signed board send forces a
full view, even if only the final update went missing. Two different board
revisions in one batch get a single full reply. These numbers never grant
a capability. Settings still use the separate full request.

"Replayed" means the listener's promise has resolved **and** what came with
it has been checked (#2221): what came before the promise resolved, as the
webxdc spec and Delta Chat have it, or else the first batch after it -- to
its last update by `max_serial`, or to about a second with nothing more.
Parla 0.13 resolves the promise first and hands the history over after, so
the promise alone sent this before the replay. With nothing handed over at
all, the card waits that second before it asks, in any client. A history
slower than that, a batch with more behind it as the first thing to come,
is still read as the replay. It has the same quiet deadline in case
the final serial never arrives. After 15 seconds a seat card still missing
its board retries the request once, after outstanding checks finish.

Signed cards include these diagnostics for this open (#2277).

- `checks` reports the verifier. Both WebCrypto modes require Ed25519 to
  accept RFC 8032 §7.1 test 2 and reject a changed message. `tweetnacl`
  means native key import was unavailable. `webcrypto-refused` means
  the self-check failed and the card uses tweetnacl for every update.
- From v0.16, `webcrypto` uses native verification at any size on Chromium
  (`Chrome/` in the user agent) and Apple WebKit (`AppleWebKit` with
  `iPhone`, `iPad` or `Macintosh`). Other clients, including those with an
  unknown or missing user agent, report `webcrypto-capped` and use
  tweetnacl above 60,000 signed bytes.
- `largeNacl` counts checks by tweetnacl over 60,000 bytes, including
  failed checks. The size includes the domain, card ID, counter and
  canonical payload in UTF-8. Older cards omit this count.
- `board` and `agentconfig` count board updates and Agent Config facts
  separately. `arrived` counts listener deliveries, excluding saved state.
  `checked` counts verdicts, `failed` counts negative verdicts and
  `accepted` counts new views applied. An older snapshot can be
  skipped without a check. A valid duplicate can be checked and ignored.
- `asks.sent` and `asks.failed` count settings requests whose send returned
  or threw. `openFailed` counts earlier throws sending board requests.
  A successful call only means the client took the request.
- `report: true` marks one extra sample when settings need a retry or
  missing data has since arrived, including after the 15-second wait.
  The harness logs each open or sample separately and ignores a sample
  when combining requests for fresh lists. Only counts, flags and
  recognised verifier labels go in the log. A dash means unknown.

```json example=opened
{"type": "opened"}
```

### `more`: Show 20 more, on a seat card's list

`before` is the last row the list shows. The harness answers with a `page`.

```json example=more
{"type": "more", "list": "done", "before": "t20"}
```

**What's left's ended rows** (#2080) page the same way, as `list: "left"`
with the tag.

```json example=more-left
{"type": "more", "list": "left", "tag": "parents", "before": "t30"}
```

A link from a chat info message can reach the seat card before its row
does, or after the row has left the first twenty (#2254). Once replay
ends, the card asks for that row by `id` if it is still missing.

```json example=more-linked
{"type": "more", "list": "linked", "id": "t21"}
```

### `left`: What's left for a tag, from a seat card

Every open row with the tag, and how many are done, across the person's
chats (#2080). Asked from a seat card only: one from a group's card is
answered nothing, since its answer would reach every member's device.

```json example=left-ask
{"type": "left", "tag": "parents"}
```

### `rowNotes`: an ended row's notes, opened on a seat card

A seat card's ended rows are lean (see `facts`). When a person opens one,
the card asks for what it left off, once for each row and `lean` mark it
draws (#2221). The harness answers with a `rowNotes`. Asked from a seat
card only: one from a group's card is answered nothing, since its answer
would reach every member's device, and a group's rows are never lean.

```json example=rowNotes-ask
{"type": "rowNotes", "id": "t30"}
```

### `standing`: a standing yes given or taken back

From a seat card's agent page: `forWhom`'s requests reach `agent` without
asking (`allow: true`), or ask each time again (`false`). **No card sends it
since v1.57** (#2038): other people's work for a person's agents asks nobody
now, so there is nothing to let through. The harness still takes one from an
older card.

```json example=standing
{"type": "standing", "forWhom": "yuki", "allow": false, "self": "mias-hash", "agent": "m3"}
```

### `version_mismatch`: facts newer than the card can read

The card's own `ASSET_VERSION` as `appVersion`, and the facts' `v` as
`serverVersion`. The card reports the mismatch once and waits. It directs the
reader to a newer copy only when it receives `replaced`.

```json example=version_mismatch
{"type": "version_mismatch", "appVersion": 51, "serverVersion": 99}
```

### `update`: the person asks for the newer card

From the card's Update line (#1741), which it shows when the facts' `app`
names a newer card than its own. The harness replaces this chat's card with
its own, once within its cooldown, and only when this one is older. Nothing
else sends a newer card: not a deploy, nor a boot.

```json example=update
{"type": "update"}
```

### `zone`: the device's time zone

From the zone report every app carries (`vilago_core::xdc::ZONE_REPORT`, on
a person's own one-to-one only), after the replay, against the newest facts.
The harness reads it in `zone_reports`.

```json example=zone
{"type": "zone", "timeZone": "Europe/Berlin"}
```

### `giving`, asked: whom this person can give a task to

With `for`, whom this one row can go to; without, whom any task can.
An ask has no `people`: that is how the harness tells it from its own answer.

```json example=giving-ask
{"type": "giving", "for": "t2"}
```

```json example=giving-ask-any
{"type": "giving"}
```

### `envoyGroups`, asked: the groups an envoy can be for

From the new agent's page, when an envoy is picked. A person's tap, like
every other update here (`vilago_board::kinds`, #1643).

```json example=envoyGroups-ask
{"type": "envoyGroups"}
```

## From the harness to the card

### `facts`: the board

Every row the card shows, as `BoardRow`s, and what the card needs to draw
them. `v` is `ASSET_VERSION`: a card that reads an older `v` draws, and one
whose own is older says so (`version_mismatch`). `app` is the harness's own
card's name (`Board v1.12`): a card whose own is older offers it, on demand
(`update`, #1741). The harness signs every
update it posts (`sig`, #1065), and the card takes no facts unsigned.
Shown here without it. The row's fields are the approval wire format's. A
row marked urgent or stat carries `mark`, `{"level": "urgent", "by": "yuki",
"byName": "Yuki"}`, which the card draws before its title and lists first
(#1649).

```json example=facts
{"type": "facts", "v": 51, "rows": [{"id": "t1", "kind": "task", "verb": "do", "pointer": "docs/plan.md", "room": "Dev Crew", "title": "draft the plan", "state": "open", "from": "j1", "to": "yuki", "fromName": "j1", "toName": "Yuki", "legal": ["claim", "close", "decide", "decline", "fail", "reassign", "cancel"], "updatedAt": 1791400000}]}
```

**A seat card's ended rows are lean** (#2221): a closed, failed, declined
or cancelled row in its facts, its pages and What's left carries what its
line shows -- its title, how it ended, when and who -- and `lean`, the
revision of the stored row it shows (its last move, a sequence number every
act on it moves), never a mark of how it is shown. It leaves off its `ask`,
`lines`, `offers`, `personNotes`, `results`,
`resultsMore` and `links`; its `notes`, unless it is an approval or its last
note decided it; and its `outcome`'s `text`, unless it decided it.
`linesMore` counts every line it has had. A row with nothing to leave off
has no `lean`. The card asks for the rest with `rowNotes` when the row is
opened. A group's card carries every row whole. An older card doesn't
ask, so the facts' `v` went to 51 with it: one from before sends
`version_mismatch` and is replaced.

**When a view is sent** (#2272). Both refresh paths build the same seat
view. A board or Agent Config refresh compares with the last signed view
dc-core accepted for that copy and stream. The comparison still ignores
changing free space and Agent Config's opening page. Each move keeps its own
signed line and link. When the board is unchanged or waiting, even the
first line carries a small `move` instead of `facts`.

After the first send, the newest changed view waits until the minute is
up (five minutes past the ceiling). Returning to the last sent view
cancels the wait. An open catches up at once if behind. An empty open,
an explicit settings request or a tap requiring a reply gets that reply
even if the view matches. The sender saves the view, card id and signature
counter together after a successful send. A missing or uncertain record
causes a full refresh. These records stay on the sender.

The `vilago: snapshots` log gives cumulative counts since startup for the
whole installation, split by stream (0 board, 1 Agent Config) and cause.
Read the last totals per pair, or subtract two readings. A send or the first skip logs
immediately. Quiet repeats are sampled once per minute.

| Cause | What offered the view |
| --- | --- |
| 1 | Seat refresh |
| 2 | Background refresh, including Agent Config |
| 3 | Explicit answer, including settings requests |
| 4 | Room refresh |
| 5 | Open with existing facts |
| 6 | Empty open |
| 7 | Restoring the board after a tap or delivery |
| 8 | First move of a batch |

`sent` counts snapshots accepted by dc-core, including delayed ones under
their original cause. `with_line` and `silent` split that count. `forced`
counts replies that bypass the comparison. `bytes` counts the serialized
snapshot envelopes supplied to dc-core. `skipped` counts matches,
`held` counts offers that waited, and `combined` counts those replacing
a waiting offer. Standalone moves and other updates are outside these
totals. Use the whole history to measure the renewal budget.

**Board deltas** (#2272). Enabled from v0.18. A change to the board
stream needs both the server switch and a one-to-one seat copy recorded
at issuance as having the reader.
A card cannot claim support. Older and unknown copies, all groups (even
personal ones) and Agent Config keep full views.

When enabled, `factsDelta` is a separate signed payload. Its `v` describes
the delta format. The underlying board keeps the `v` of its full `facts`.
For example, if the previous page held t1 and t2, this change evicts t1,
adds t3 first, clears the zone and drops a warning. The signature is
omitted here.

```json
{
  "type": "factsDelta", "v": 1, "base": 72,
  "rows": [{"id": "t3", "title": "Check the list"}],
  "remove": ["t1"], "order": ["t3", "t2"],
  "set": {"zone": null}, "unset": ["warn"]
}
```

- Verify the usual signature for this copy. Apply only to the board whose
  revision equals `base`, the `sig.n` of the last board view dc-core
  accepted for that copy. The delta's own higher `sig.n` becomes the new
  revision. Other updates can use intervening numbers.
- Remove the named ids, then insert or replace each complete row in
  `rows` by id. A removal can mean a row left the visible page. Whenever
  membership or sequence changes, `order` gives every resulting id once,
  including an empty list for an empty page. Otherwise keep the old order.
- For top-level fields other than rows, delete the keys in `unset` and
  replace the complete values in `set`. Null is a value. Omitted operations
  leave the corresponding data alone.

The sender picks the smaller payload at send time. A tie, missing or
uncertain base, changed format, ambiguous row ids, open needing a send,
forced reply or repair gets full facts. After 31 consecutive deltas the
next board send is full. There is no timer to send an idle refresh. A full
view starts the chain again. Move lines and links follow the same rules
as before.

The reader checks signatures in slices, skips history superseded by a
verified full, and holds at most 31 out-of-order changes for their exact
bases. Until they link up, the previous view says “Catching up…”. A live
gap gets two seconds to settle. The reader sends at most three requests
per gap, at least 30 seconds apart. A signed replacement stops the copy
even during repair.

The device caches the signed full and all linked changes with one cursor
and replay guards. It can update pending actions during a gap but never
advances the saved cursor past it. A broken chain, a damaged checkpoint,
or an unwriteable or oversize copy means replay from zero.

The sender's saved view is complete. Only its local `_sent` receipt carries
the chain length (`deltas`, absent for full). The log's `deltas` and
`delta_bytes` count the parts of `sent` and `bytes` sent as deltas for
that stream and cause.

**A card replaced by a newer one** gets `facts-replaced`. From Tasks v0.05
on, `replaced` stops the card on its own notice. From Vilago v0.14 the notice
leads with “This copy stopped updating.” on every tab, including during
replay. Earlier pages keep their own wording. Cards from before Tasks v0.05
clear their rows and display `warn`.

**Tags** (#2080): a row carries `tags`, in the order added, and none when
it has none. A card's facts carry `tags`, every tag on the rows the card
counts, **counted by the harness**: on a seat card over all of the person's
rows, the ended and Someday ones its facts page included; on a group's card
over the rows it carries. Most `open` first, then by name, at most 200.
`open` counts open, claimed, asked and put-off rows; `done` counts ended
ones, not deleted ones; `chats` is how many chats the open ones are in. **The
bar shows only those with `open` above 0**: the rest are for suggestions and
What's left's "0 left".

```json example=facts-tags
{"type": "facts", "v": 51, "rows": [], "tags": [{"tag": "parents", "open": 5, "done": 2, "chats": 2}, {"tag": "hashtags", "open": 3, "done": 0, "chats": 1}, {"tag": "garden", "open": 0, "done": 4, "chats": 1}]}
```

```json example=facts-replaced
{"type": "facts", "v": 0, "replaced": true, "rows": [], "warn": "This copy stopped updating. Close it and open the newest Vilago below."}
```

### `refused`: a tap the harness didn't apply

For the person `to` alone, on row `row`, in the harness's words. The card
puts the row back as its facts have it and says why.

```json example=refused
{"type": "refused", "to": "yuki", "row": "t1", "text": "This has already ended: reopen it first"}
```

### `page`: the next rows of a seat card's list

The answer to a `more`: up to 20 rows before the one it named, and whether
there are more.

```json example=page
{"type": "page", "list": "done", "rows": [{"id": "t21", "kind": "task", "verb": "do", "pointer": "docs/plan.md", "room": "Dev Crew", "title": "done 21", "state": "closed", "from": "j1", "to": "yuki", "fromName": "j1", "toName": "Yuki", "legal": ["reopen"], "updatedAt": 79}], "more": false}
```

The linked page repeats the requested id and contains only the matching
row from this seat, or no rows if it is unavailable. Ended rows use the
same `lean` and `rowNotes` as any other page. A group never gets an answer.
The card ignores replayed answers and answers to a link it has left.

```json example=page-linked
{"type": "page", "list": "linked", "id": "t21", "rows": [{"id": "t21", "kind": "task", "verb": "do", "pointer": "docs/plan.md", "room": "Dev Crew", "title": "done 21", "state": "closed", "from": "j1", "to": "yuki", "fromName": "j1", "toName": "Yuki", "legal": ["reopen"], "updatedAt": 79}], "more": false}
```

A page of What's left's ended rows names its tag.

```json example=page-left
{"type": "page", "list": "left", "tag": "parents", "rows": [], "more": false}
```

### `left`: What's left, answered

The answer to a `left`, for that seat card: `open`, `done` and `chats` as
`tags` counts them; `rows`, every open row with the tag (at most 100, the
newest); `ended`, the newest 20 ended ones; and `more`, whether there are
more, which `more` with `list: "left"` pages in. The card groups `rows` by
who has them.

```json example=left
{"type": "left", "tag": "parents", "open": 1, "done": 1, "chats": 1, "rows": [{"id": "t41", "kind": "task", "verb": "do", "pointer": "bank", "title": "Call the bank", "tags": ["parents"], "state": "open", "from": "j1", "to": "yuki", "fromName": "j1", "toName": "Yuki", "legal": ["claim", "close", "decide", "reassign", "cancel"], "updatedAt": 1791400000}], "ended": [{"id": "t30", "kind": "task", "verb": "do", "pointer": "pharmacy", "title": "Ring the pharmacy", "tags": ["parents"], "state": "closed", "from": "j1", "to": "yuki", "fromName": "j1", "toName": "Yuki", "legal": ["reopen"], "updatedAt": 1791300000}], "more": false}
```

### `rowNotes`, answered

The answer to a `rowNotes`, for that seat card: the row's `id`, the `lean`
mark the harness's lean row carries now, and in `row` the fields its lean
rows leave off, as the harness has them. **The card draws them only on a
row with the same mark**: an answer to a row that has moved since is
never drawn on it, and the card asks again for the new mark.

A page with a lean row, and its answer:

```json example=page-lean
{"type": "page", "list": "done", "rows": [{"id": "t30", "kind": "task", "verb": "do", "pointer": "pharmacy", "title": "Ring the pharmacy", "state": "closed", "from": "j1", "to": "yuki", "fromName": "j1", "toName": "Yuki", "legal": ["reopen"], "updatedAt": 1791300000, "outcome": {"by": "j1", "byName": "j1", "act": "closed", "at": 1791300000}, "linesMore": 2, "lean": "4711"}], "more": false}
```

```json example=rowNotes
{"type": "rowNotes", "id": "t30", "lean": "4711", "row": {"ask": {"by": "j1", "byName": "j1", "text": "Ask whether the new prescription is ready"}, "lines": [{"by": "yuki", "byName": "Yuki", "text": "They open at nine; I'll ring then."}, {"by": "j1", "byName": "j1", "text": "Ready on Thursday, and paid for.", "linked": [0]}], "links": ["https://example.com/pharmacy"], "notes": [{"by": "j1", "act": "finished", "at": 1791300000, "text": "Ready on Thursday, and paid for."}], "outcome": {"by": "j1", "byName": "j1", "act": "closed", "at": 1791300000, "text": "Ready on Thursday, and paid for."}}}
```

### `giving`, answered

Each person and agent a task can go to, by `id`, with the chats it can be
given in. With `for` when it answers an ask for one row.

```json example=giving
{"type": "giving", "for": "t2", "people": [{"id": "sam", "name": "Sam", "rooms": [{"conv": "trip-grp", "name": "Trip"}]}, {"id": "mia", "name": "Mia", "rooms": [{"conv": "trip-grp", "name": "Trip"}, {"conv": "fam-grp", "name": "Family"}]}]}
```

For an agent's row, the answer has empty `people`, the eligible ids in
`agents` and the current `assignment`. The picker uses only a matching
answer. `noNote` hides the note box when a child task's group would see
the words typed in the person's own chat. The harness checks the same
rules again on the tap.

### `envoyGroups`, answered

Each group the person is in where one of their agents is.

```json example=envoyGroups
{"type": "envoyGroups", "groups": [{"conv": "g1", "name": "Trip"}]}
```
