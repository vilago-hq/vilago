# 4. What a message is

## Status

**Accepted** (2026-09-12). Shapes the timeline, which is why it comes before it.

## Context

n-way answers *"is there anything here to act on?"* by asking whether the text
field is non-empty. That is wrong for most of what Delta Chat actually
delivers, and it failed in production:

> `Decide`'s empty-text guard is not "no content" — it is "no text". A
> captionless voice note has `Text == ""` and was discarded as "empty text"
> before voice transcription could ever run: the harness logged a normal-looking
> turn for a message it had thrown away. **The agent told the owner "there isn't
> one available to me" while the harness held a working transcriber.**

That is one instance of a general problem. The harness has a single notion of
"a message" and Delta Chat has at least five, arriving through three different
event types, in two readiness states, from four kinds of origin. Each was bolted
on separately in n-way — voice, attachments, reactions, webXDC and scheduled
wakes all have their own path — and each bolt-on rediscovered the same edges.

### What dc-core can actually hand us

**Content types** (`Viewtype`): `Text`, `Image`, `Gif`, `Sticker`, `Audio`,
`Voice`, `Video`, `File`, `Vcard`, `Webxdc`, `Call`, `Unknown`.

**Delivery states** (`DownloadState`): `Done`, `Available` (a *stub* — the body
has not arrived), `InProgress`, `Failure`, `Undecipherable`. Encrypted
attachments over 140 KiB always arrive this way, and `DownloadFullMessage` only
*kicks* the fetch; it does not wait.

**Separate event types that are not messages at all**: `IncomingReaction` /
`ReactionsChanged`, `WebxdcStatusUpdate`, `IncomingWebxdcNotify`,
`MsgsChanged` (which is how a new group first appears).

**Messages dc-core writes itself**: info messages for membership changes,
encryption notices, and webXDC info lines. Two are seeded into every new chat.

**And things with no message at all**: a schedule firing, a task wake, an
app action. n-way records what that costs: *"a new wake kind inherits none of
the direct path's three sender assumptions — conv, chat id, sender — and each
one fails differently, two silently."*

## Decision

**An event has an origin, a list of parts, and a readiness. Nothing decides
whether there is something to act on by looking at text.**

### 1. Origin — who or what caused this

| | meaning |
|---|---|
| **Person** | someone in the room |
| **Agent** | one of *our* instances |
| **Core** | dc-core itself: membership changes, encryption notices |
| **Harness** | us: a schedule firing, a task wake, a backstop |
| **App** | a webXDC instance acting on somebody's tap |

Origin is not decoration. **The same emoji means opposite things depending on
it**: a 👍 from a person is feedback, possibly an approval; a reaction from one
of our own agents is *protocol* — the thinking indicator, or a pass. n-way sends
reactions itself and then had to discover that its own `GetMessage` broke on any
message carrying one.

### 2. Parts — a list, never a single text field

A message carries zero or more parts: **Text**, **Media** (image, gif, sticker,
audio, voice, video, file, vcard — carrying dc-core's own kind, not ours), or
**Card** (a webXDC instance).

Zero parts is legal and meaningful: an info message about membership has none.

**A reaction is not a part.** It targets *another* message, so it is its own
event kind. An emoji *sent as a message* is a Text part that happens to be one
emoji — a different thing, and the two must not be conflated.

### 3. Readiness — per part, not per message

| | meaning |
|---|---|
| **Ready** | act on it |
| **AwaitingDownload** | dc-core gave a stub; the body has not arrived |
| **AwaitingTranscription** | voice or audio with no text yet |
| **Degraded** | it arrived incomplete and cannot be repaired — say so |

Per *part*, because a message can carry text that is ready and an image that is
still downloading.

**And readiness is a sequence, not a single choice.** The bytes come first:
`AwaitingDownload` → `AwaitingTranscription` → `Ready`. Only once a file is
actually here does *"does this still need transcribing?"* become answerable, and
asking about transcription first marks an undownloaded voice note
`AwaitingTranscription` — whatever transcribes it is then handed a file that is
not there.

**Any attachment can be a stub, not just speech.** dc-core splits every
encrypted send over 140 KiB into a pre- and a post-message, so a photo is as
likely to be pending as a voice note. The first cut of this decided readiness
from the *kind* alone — speech awaits transcription, everything else is ready —
so `AwaitingDownload` was documented, had a variant, and **nothing ever
produced it**. The rule now lives in one pure function
(`Readiness::for_media`) with dc-core's `DownloadState` mapped onto it in
exactly one place.

### 4. The rules that follow

1. **"Is there something to act on?" is answered by origin and parts, never by
   text being non-empty.** This is the rule the whole ADR exists for. Under it
   the captionless voice note is `parts: [Media(Voice)], readiness:
   AwaitingTranscription` — there is no text field for a guard to find empty,
   so the bug is unreachable rather than fixed.
2. **A turn runs on Ready, or on Degraded *with its notice*. Never on silence.**
   A part that arrived incomplete produces a turn that says so. n-way's
   `TruncationNotice` is the right instinct: *never let a short message look
   whole*, because agents answered half a briefing confidently.
3. **Waiting for readiness is bounded, and the ceiling firing is recorded.**
   A body that never arrives must release the lane and let the person be told,
   not spin.
4. **Agent- and Harness-origin events drive no turn.** They are protocol. This
   is already true for messages (an agent's reply must not prompt another
   agent); it must be true for reactions the moment we send one, which the
   thinking indicator will do.
5. **An event with no sender is first class.** A schedule firing, a task wake
   and an app action have an origin and a conversation and *no sender at all*.
   Nothing downstream may assume one. n-way's #828 is what happens otherwise:
   three assumptions, two failing silently.
6. **Repair happens after the claim, never before.** Truncation recovery and
   transcription both change the text, and the dedupe key is computed from the
   message's identity — repair it before claiming and one message hashes two
   ways, no copy sees a duplicate, and the group answers twice.

### 5. webXDC is three different things, and only one is a message

Worth separating, because conflating them is how the app surface gets bolted on:

**The card** is a message — `Viewtype::Webxdc`, a `Part::Card`. Ordinary.

**A status update is not a message and carries no sender.** It arrives as its
own event, and the read API returns exactly
`[{"payload": …, "serial": N, "max_serial": N}]` — MEASURED in n-way, having
first been read from dc-core's source (`uid: None, // Erase UIDs…`). **There is
no sender field.** So an update tells us *which account observed it* and nothing
about who tapped.

That is modelled as `AppAction`, and the action string is **whatever the app
says** — apps define their own protocols, and the harness must not hardcode a
verb set for all of them. Two consequences:

- **The action is author-supplied and untrusted.** n-way's #1020: an `action` of
  `"close\n2026/09/07 03:00:00 atp: …"` produced a **second log line
  indistinguishable from the harness's own**. Quote it at the source, so every
  surface — card, tool reply, operator log — inherits the quoting.
- **Authorising a tap is an open problem, not a solved one.** ADR 0001 §7 wants
  the requester resolved by the harness and never claimed by the caller — and
  here the transport gives us nobody to resolve. An app can put an actor in its
  payload, but that is self-asserted, which is exactly what §7 forbids. This is
  named here rather than discovered later.

**An info message is dc-core's, and only exists if the update asked for one.**
A status update is created `hidden: true`; dc-core adds a visible info message
**only** when the update carries an `info` field — which is not part of the
app's payload and never reaches the app. So:

- *"arch asked planner to review #42"* appearing in a room is an **info
  message**, caused by an update we sent with `info` set.
- An update **without** `info` produces no message, no notification and no
  badge. Every subsequent update into a reused card is silent by default, and
  the common path is the silent one.
- `href` decides whether that line is **added or overwrites the previous one**,
  and the surviving text can describe a different event than the one it
  replaced.

In this model an info message we author is a **`Delivery` at the Glance rung** —
it is us telling a room something, at a cost — and when the same line arrives
back on our other agents' accounts it is a `Said` from `Actor::Core` or
`Actor::App`, which prompts no turn. Both are needed: one is the act, the other
is the observation of it.

### 6. A task is not a conversation's

Tasks are **deliberately lifted out of any single conversation** into their own
store, with each transition recording which conversation it was made in.

A conversation's timeline still records that a task moved there, so reading a
room is complete — but **that entry is a reference and the task store is
authoritative.**

Two reasons, and the second is the point:

- **The questions become answerable.** *Was this done? Who did it? Where?* are
  queries over structured transitions rather than a reading of prose. A board
  folded from one room's entries can only ever answer them about that room.
- **An agent can be given work from a chat it is not in.** The task is the
  channel; the conversation is only where it was asked for. A board folded out
  of one timeline cannot express that at all — the addressee would have to be a
  member of the room to see the row exists.

This is **not** a loophole in D1. No message crosses rooms and no context moves.
What crosses is a **pointer and a state** — and unlike prose, a row says who
asked, who holds it, and what happened.

Board visibility is therefore a **query**, not a property of storage: a room's
board is the tasks whose life has touched it. n-way's #1187 is what happens
otherwise — every board, *including pair channels the reader is not party to*,
readable by any agent from one file.

## Rejected alternatives

**R1 — Keep a text field and special-case the exceptions.** What n-way does.
Every new content type is a new special case, and the failure mode is silent: a
guard somewhere reads the text, finds it empty, and drops something real.

**R2 — One event kind per Delta Chat type.** A `VoiceMessage`, an
`ImageMessage`, a `ReactionEvent` and so on. Rejected because the *interesting*
distinctions are origin and readiness, which cut across content type — and
because a message carrying text and an image is then two events or a new type.

**R3 — Model readiness per message.** Simpler, and wrong: it forces a message
with ready text and a pending image to be entirely one or the other.

**R4 — Treat reactions as messages.** Tempting because dc-core surfaces them
close together. Rejected because a reaction *targets* something, and flattening
that loses the only thing it means.

## Consequences

- The dedupe claim keys on the stable message id (RFC 5322 Message-ID), which is
  the same on every account — not on text, which repair changes.
- `read_attachment` and transcription become readiness transitions rather than
  separate features bolted beside the turn.
- A file's copy into the conversation folder is a field on the part, not a
  readiness state (#832; the attachments LLD, §7, "Why a field, not a
  readiness state").
- A person's reaction becomes available as content — which n-way has no way to
  use at all, and which the task board's human-shaped rows will want.
- Info messages from dc-core are recorded, not discarded: "who joined this room
  and when" is conversation history even though nobody typed it.
