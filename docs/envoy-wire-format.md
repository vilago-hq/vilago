# Envoys on a group's Board (#971 transparency)

What the Board in a group and the harness send each other about the group's
envoys. Yuki decided on 2026-10-20 that envoys can't be spies: everyone in a
group can read each envoy's Job there, and its notes for that group. The
design is `docs/designs/2026-10-19-visitors-and-envoys-lld.md` §4.5.

The examples below are tagged `example=<name>`, and both sides test against
them. The app's tests (`crates/vilago-board/test/app.test.mjs`) load them as
golden inputs and outputs. The Rust tests pin `vilago_board::Envoy`,
`envoy_asks_in` and the answers to the same shapes.

## In the facts

A group's facts carry `envoys`, one for each envoy among the chat's members,
whoever's it is. A one-to-one's card, and a group with no envoy, carry none.

- **`promise`** is the harness's own words for what an envoy is, the same
  words its announcement in the group uses.
- **`title` and `details`** are its Job as stored, and are absent when not
  written.

```json example=envoy
{"agent": "e1", "name": "Trip envoy - e1", "whose": "Yuki",
 "promise": "Trip envoy - e1 is Yuki's envoy. It follows only its Job, which Yuki sets and everyone here can read. Nothing from its private chats reaches this group, but Yuki can ask it about this one. It can't run commands, use a browser, or open Yuki's mail, files or calendar. Its notes for this group are in the Vilago app.",
 "title": "Trip planner", "details": "Plan the trip with everyone.\nAsk before booking."}
```

## Its notes, asked for

The notes aren't in the facts: they change with every turn, and they are sent
only when someone opens them. Anyone in the group may ask, and the answer goes
to the card in the chat, so everyone there sees the same.

**The list of an envoy's notes for this group.** Each note has its file name,
when it last changed (seconds since the epoch) and its size in bytes:

```json example=ask-notes
{"type": "envoyNotes", "agent": "e1"}
```

```json example=notes
{"type": "envoyNotes", "agent": "e1",
 "notes": [{"name": "plan.md", "at": 1760918400, "bytes": 15}]}
```

**One note.** It is named as the list names it. The text is at most 48 KB, and
`shortened` says whether it was cut there:

```json example=ask-note
{"type": "envoyNote", "agent": "e1", "name": "plan.md"}
```

```json example=note
{"type": "envoyNote", "agent": "e1", "name": "plan.md",
 "text": "Day 1: museum.\n", "shortened": false}
```

**What gets no answer:**
- an agent that isn't an envoy in this group;
- a name that isn't a `.md` file in that envoy's notes for this group;
- an ask on a one-to-one's card.

An answer is told apart from an ask by `notes` or `text`, so it is never
answered again.

**The groups an envoy can be for** (dedicated envoys), asked on a seat card's
New agent and answered on that card alone. Each is a group its person is in
where one of their agents may add it (an envoy only in its own group or its
person's own), and with nobody in it the install doesn't know. Where two share
a name, `name` tells them apart: "Trip (2), with Yuki, Sam".

```json
{"type": "envoyGroups"}
```

```json
{"type": "envoyGroups", "groups": [{"conv": "<grpid>", "name": "Trip"}]}
```

A New agent Create for an envoy may then carry `"group": "<grpid>"`, one of
those; the harness checks it again, and refuses it for an agent.

**What a card shows isn't proof.** Any member's copy of the card can post
updates, so a forged `envoys` or `envoyNote` can appear on it (the card's
trust model, #1025). The envoy's own announcement in the chat, sent from its
account, is the copy to trust.
