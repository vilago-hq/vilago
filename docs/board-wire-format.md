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

## From the card to the harness

### `act`: a person's tap on a row

Done, Not done yet, Cancel, a note and the rest. `action` is one of the
board's acts. `to` names whom a reassign or a hand-on goes to, and is `null`
otherwise. `self` is the card's `selfAddr`, which the harness matches to a
person. A note goes in `note`, empty when there is none. A date's act
(`when`) carries `due` and `repeat` instead. Make urgent, Make stat and Not
urgent, in the ⋯ of a page, send `urgent`, `stat` and `not_urgent` (#1649),
taken only from the person's own chat, for their own agents' work.

```json example=act
{"type": "act", "id": "t1", "action": "close", "to": null, "self": "yukis-hash", "note": ""}
```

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

`none: true` when it had no facts at all to replay, so the harness sends
them whole.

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

### `left`: What's left for a tag, from a seat card

Every open row with the tag, and how many are done, across the person's
chats (#2080). Asked from a seat card only: one from a group's card is
answered nothing, since its answer would reach every member's device.

```json example=left-ask
{"type": "left", "tag": "parents"}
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
`serverVersion`. The card says once that it was replaced, and stops.

```json example=version_mismatch
{"type": "version_mismatch", "appVersion": 50, "serverVersion": 99}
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
{"type": "facts", "v": 50, "rows": [{"id": "t1", "kind": "task", "verb": "do", "pointer": "docs/plan.md", "room": "Dev Crew", "title": "draft the plan", "state": "open", "from": "j1", "to": "yuki", "fromName": "j1", "toName": "Yuki", "legal": ["claim", "close", "decide", "decline", "fail", "reassign", "cancel"], "updatedAt": 1791400000}]}
```

**A card replaced by a newer one** is sent these facts, which every card
reads: one from v0.05 on stops on its "replaced by a newer one" screen, and
one from before draws no rows and shows `warn` (`replaced`).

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
{"type": "facts", "v": 50, "rows": [], "tags": [{"tag": "parents", "open": 5, "done": 2, "chats": 2}, {"tag": "hashtags", "open": 3, "done": 0, "chats": 1}, {"tag": "garden", "open": 0, "done": 4, "chats": 1}]}
```

```json example=facts-replaced
{"type": "facts", "v": 0, "replaced": true, "rows": [], "warn": "This board has been replaced by a newer one. Scroll down for the current card."}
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

### `giving`, answered

Each person and agent a task can go to, by `id`, with the chats it can be
given in. With `for` when it answers an ask for one row.

```json example=giving
{"type": "giving", "for": "t2", "people": [{"id": "sam", "name": "Sam", "rooms": [{"conv": "trip-grp", "name": "Trip"}]}, {"id": "mia", "name": "Mia", "rooms": [{"conv": "trip-grp", "name": "Trip"}, {"conv": "fam-grp", "name": "Family"}]}]}
```

### `envoyGroups`, answered

Each group the person is in where one of their agents is.

```json example=envoyGroups
{"type": "envoyGroups", "groups": [{"conv": "g1", "name": "Trip"}]}
```
