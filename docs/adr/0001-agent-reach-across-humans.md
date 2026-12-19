# 1. Agent reach across humans

## Status

**Proposed** (2026-09-12). Nothing here is implemented.

This ADR records a decision taken in design conversation before any code
exists. Read its evidence accordingly: **claims about n-way are measured and
sourced; claims about Vilago are design intent and have been measured by
nobody.** Where a sentence does not say which it is, it is design intent.

References of the form `docs/adr/NNNN` and `CLAUDE.md` point into **n-way**, the
Go prototype this system descends from, not into this repository.

## Context

### What forces the question

Vilago's headline claim is that **agents route context between a person's
chats automatically**, so the person stops doing it by hand. That is the
differentiator against single-chat agent products, and it is the reason someone
would switch.

It is also, mechanically, a disclosure channel. Chat A and chat B contain
different people. An agent that carries information between them without a rule
is an agent that will eventually carry something from a private conversation
into a room that should not have heard it. Vilago's other pillar is private
partitioning on an end-to-end encrypted transport, and one such incident is not
a bug report — it ends the positioning.

**The headline feature and the headline risk are the same mechanism.** The rule
that separates them is the most load-bearing decision in the system, which is
why it is ADR 0001.

### What n-way already settled, and what it left open

Four inherited constraints, all real and all sourced:

- **D1** — agents post only into chats a human is in, enforced in the harness
  rather than by prompt (`internal/routing/routing.go:763`). ADR 0002 states
  the purpose: *"D1 exists so there is no invisible agent-to-agent traffic. That
  requires a human in the chat."* Note D1 says **a** human, not **their** human.
- **ADR 0002 / #62** — two humans' copies of one agent definition must not share
  a workspace. The memories merge and nothing errors. That is the present
  question one step in: a memory shared across humans is the same hazard as a
  memory shared across chats, without even a rule to break.
- **ADR 0021** — agents may hand each other work with no human present: same
  human only, harness-opened, budgeted, recorded. The single named carve-out
  from D1, deliberately narrow.
- **ADR 0009** — agent isolation is enforced by routing and trust gates, not by
  the filesystem, because `Read` is not path-confined under
  `bypassPermissions` (MEASURED 2026-08-16, CC 2.1.220). The ADR names the
  honest remedy as *"per-agent OS users or containers — a decision about process
  privilege."* Vilago intends to take that remedy (Landlock), which changes
  what a policy decision can rely on.

None of them settles the case this ADR exists for: **an agent in more than one
room, carrying what it learned between them.** n-way's agents have memory — D1's
companion rule is that an agent's wiki is its own and follows it into every chat
— so the capability exists today with no rule governing it. It has not bitten
because n-way is a single-operator prototype. In Vilago it is the product.

### The existing binary this generalises

n-way already has a two-valued version of this policy. A **private agent**
(`instance.Record.Private`, `set_agent_private`) is an instance whose owner
forbids it in rooms with other humans, enforced in two halves: `routing.Decide`
refuses a 1:1 from anybody but its owner, and `groupreg.PrivateExclusions` makes
it announce itself and leave a mixed room.

That is this ADR's `not allowed` mode, already built, with two limitations Big
Vilago should not inherit: it is a property of the **instance** rather than of a
relationship, and it is applied after the message has already arrived.

## Decision

### 1. Two axes, not one

Reach is governed by two independent things, and folding them together is what
made "trusted" feel dangerous and underspecified in design conversation:

- **Presence and speech** — may this agent be in this room, and may it talk?
  Three modes, §2. A property of an **edge**.
- **Disclosure** — may this agent say *this particular thing* in this room? One
  principle, §4. Not a mode, not configurable, and not a decision the model
  makes.

### 2. The three modes are properties of an edge

The mode is `mode(agent, chat)`, defaulted from `mode(agent, other-human)`.
**Not a field on the agent.** The person's real mental model is
per-relationship — *my research agent may engage with my partner's agents and
must not engage with my coworker's* — and a single global field cannot express
it. The first person to hit that limit will resolve it in the permissive
direction.

| mode | in the room? | speaks? | meaning |
|---|---|---|---|
| **not allowed** | no | — | the room is not for this agent; it does not join, and leaves if already there |
| **observe** | yes | no | an attention proxy: silent in the room, reports to its human out of band (§6) |
| **trusted** | yes | yes | an ordinary participant, with tool use by non-owners gated (§7) |

There is no default to argue about. **Adding an agent to a chat is the consent
moment**, and the mode is chosen there. This matches the transport's grain:
adding a member to a group is already a deliberate, visible act.

"Trusted" names the **person's judgement about the other people**, not a
capability of the agent. Keep the word — it says the right thing to whoever is
setting it — but do not let code read it as a trust level of the agent itself.

### 3. The mode is part of the agent's visible identity

Every person in a room can see each agent's mode, and **a mode change is an
event in the chat**, not a silent config edit.

This is not decoration. A silent agent that reports elsewhere is, from the other
participants' side, indistinguishable from surveillance unless they can see it
is there and what it does. Every participant can enumerate who is in the room
and what each one is set to do.

*Open implementation question, not a settled one:* n-way's display name is
config on the **account**, so it is necessarily the same in every chat, while
mode is per-edge. Either the badge carries it, or identity becomes per-chat
(rejected for v1 in R6).

> **Still open, and it now has a second caller.**
> [`docs/designs/2026-09-19-the-second-person.md`](../designs/2026-09-19-the-second-person.md)
> §7: with several people in a room, an account-level display name also cannot
> say **whose agent this is**. The serial carries it (`y1` is Yuki's, `s1` is
> Sam's, allocated once per person and stable), so the room is not without
> information — but the name a person reads does not.
>
> R6 weighed one concern and called per-chat identity too large a change for a
> display one. Two concerns may not change that verdict, and ownership is not a
> display concern in quite the same sense: §3 above requires that every
> participant can enumerate who is in the room and what each is set to do.
> **Re-argue R6 rather than inheriting it.**
>
> **And the cheap alternative that made deferring comfortable does not exist.**
> Measured for #124, 2026-09-20: putting the owner in the account display name
> was estimated at "one string change". It is not. Every other place an agent is
> labelled has to match it or the room and the notes disagree — `display_for`
> has **twelve** production call sites in `main.rs`, `party_name` exists twice
> (there and in `vilago-tools`), and the board renders rows besides.
> `party_name`'s own comment names the failure: *"a row in a note naming `j1`
> while every line in the chat says `j1 - Unu` is the identity mismatch #73 was
> about, one surface along."*
>
> **The two copies already disagree.** `main.rs::party_name` returns the
> `j1 - Unu` form; `vilago-tools::party_name` (`lib.rs:827`) returns the bare
> serial. Every task description an agent reads names `j1` while the chat says
> `j1 - Unu` — the mismatch that comment describes, live, before anybody adds a
> suffix. So consistency is not a cost of adding ownership; it is a prerequisite
> that has not been paid. Doing it IS a change to how every agent is named
> everywhere, which is the thing R6 called too large. The interim and the thing
> it deferred are the same size.

Mode changes are **forward-only**. Downgrading `trusted` to `observe` cannot
unlearn what was already learned. Say so in the interface, or people will assume
otherwise at exactly the wrong moment.

**Amended 2026-11-24 for the observer (#1987).** Yuki decided that an agent that
observes a group says nothing in it: no line when it starts, none when it
stops, and the same in a group with people outside the install. So `observe` is
**not** an event in the chat, and what the other members have is the member list
and Delta Chat's "added" line, which show that an agent is there and not that it
only reads. This departs from the rule above on purpose. The observer is the
product's headline feature, Yuki weighed what the others are told against what
telling them costs, and chose silence ("Say nothing, member list only"; "Watch
and say nothing there"). What keeps it from being worse: the agent never posts,
so nothing it does is visible or attributable in the group; any member can
remove it; and its person is a member, who could read every message
themselves. If it proves wrong, a line on start and stop is the cheap fix, one
exempt send. Enforced at the send gate, where nothing an observing agent sends
into a watched group gets through. See
[`docs/designs/2026-11-24-the-observer.md`](../designs/2026-11-24-the-observer.md)
§8 and its decisions 1 and 2.

### 4. The disclosure principle

> **An agent may say to a room anything its human could have said to that room.**

That is the whole rule. It is intuitive — *my agent acts as me* is what people
already assume — and it is mechanically checkable, which a judgement about
sensitivity is not.

It resolves into two cases:

- Learned in a room **the human was present in** → the human knows it → the
  agent may surface it anywhere the human could speak. **Unrestricted.** This is
  the entire headline feature: an agent carrying context between its person's own
  chats is exactly that person being able to mention in one room something they
  heard in another.
- Learned where **the human was not present** → the agent knows more than its
  human. **Restricted:** reportable to the human, not disclosable elsewhere.

The wrinkle, stated rather than papered over: once the agent reports to its
human, the human knows it, and it becomes disclosable one step later. **The
principle bounds the agent; it does not bound the human.** That is also true of
a human assistant, so it is the right call — but it means a restricted mode
routes a flow through a person who is accountable for it rather than preventing
the flow. Claim that, and not more.

### 5. The v1 invariant: observation requires presence

> **Every agent's memory derives only from rooms its human was in.**

`observe` therefore requires the agent's **own human to be a member of the
chat**. The observer is an attention proxy for someone who is in the room and
not reading it — not a way to see a room one is not in.

This collapses §4's second case to empty for v1, which is worth the constraint
on its own: there is no such thing as an agent knowing something its human does
not, so the disclosure check is trivially satisfied and **the restricted memory
tier is not built**. Provenance is still recorded (§8), because the invariant
will eventually be broken on purpose; the *filtering* is not.

It holds across the other paths. Same-human delegation over an ADR 0021-style
pair channel is transitively fine — both agents' knowledge traces back to the
same person's rooms. Cross-human agent-to-agent private channels would break it,
and D1 already refuses them.

So **D1 tightens from "a human is in the chat" to "their human is in the
chat"**, with the same-human pair channel as the single named exception.

Anything that later breaks this invariant — an absent-human proxy mode,
cross-human agent channels, ingesting a corpus the person never read — **must
bring the restricted tier with it in the same change.**

**Amended 2026-10-01 for work across people (#689).** Yuki's j1 may ask Mia's
m3 to do something. Mia is asked first, in her one-to-one with m3, and is
shown exactly what m3 will receive: the row's title, its note, and the one
file it names. **A person's yes to a shown ask counts as their presence, for
exactly that content and nothing else of the room it came from.** m3 is sent
that content and the named file, staged into its inbox; it is not given the
room. So m3's knowledge still traces to what its own person saw, and the
invariant holds without the restricted tier.

**Amended 2026-10-13 for the waited line (#884, #1033).** When a row ends,
the doer of each row that waited on it is told how it ended in full: its
title, who ended it, their note and its files. That holds even when the doer
is another person's agent and its person was never shown the row. Yuki chose
this on 2026-10-12 ("Remove the restriction"), told first what it reopens.
**It breaks the invariant on purpose, for exactly that content:** how a row
the agent's own row waited on ended. The restricted tier is not built for it.
The content is quoted as another person's words, never given as instructions
(#1025), but nothing stops the agent from keeping it.
[ADR 0011](0011-the-board-across-chats.md) lists it as crossing X1.

### 6. What the observer mode requires

Three things, and the second is not optional:

- **Presence of its own human** in the observed chat (§5).
- **An out-of-band alert channel.** The observer cannot alert in the chat it
  observes — that is precisely the chat its person muted. Alerts go to its 1:1
  with them, or through one of their own agents. *Mute the group, bring an agent* is the
  product shape, and it is built from stock messaging conventions rather than
  anything invented.
- **A standing watch instruction** on the edge — *"tell me if they settle on a
  date, or if anyone brings up the budget"* — plus the feedback loop that
  corrects it. See ADR 0002 §5: trust in an attention proxy is built by showing
  what it filtered out, not only what it surfaced.

### 7. Tool use requested by a non-owner is gated

Under `trusted`, another person or their agent may converse with the agent, but
a tool invocation they requested requires the owner's approval.

Two implementation constraints decide whether this works at all:

- **The requesting principal is resolved by the harness from the message
  sender, never from the model.** n-way has the primitive — resolving the person
  from the sender address against the humans registry, a map read with nothing
  that can go stale (ADR 0007 as amended, #248/#250). A system that asks the
  model who requested something can be talked out of its own boundary with
  *"Alice said it was fine."*
- **Watch for laundering through memory.** Bob asks; the agent defers pending
  approval; the agent writes a note; the next turn, triggered by Alice, reads
  the note and acts "for Alice." The requester is now genuinely Alice. This is
  the same provenance problem as §8, and it is why memory needs labels rather
  than being free text.

The approval itself is the clearest webXDC case in the product: a card carrying
the request, the requester, and the tool.

### 8. Enforcement points

Four, and each was a mistake available to make -- the second was made:

- **Policy is enforced at ingestion**, before anything reaches a turn or a
  memory write. **Leaving a room is hygiene, not the boundary.** The transport
  delivers first and policy runs second, so by the time a `not allowed` agent
  leaves, it has already received everything said up to that point.
  `groupreg.PrivateExclusions` has this shape today. Leaving is also fiddly on
  its own: `DeleteChat` does not leave a group, `LeaveGroup` must go first, and
  SMTP must flush or a leave that never went out is indistinguishable from never
  calling it.
- **And at the ring, which is a second site and not the same one.** Ingestion
  governs what an agent reads *on its own account*. It cannot govern a walk
  driven by a different account, because that walk never passes through it.
  MEASURED on the live rig, 2026-09-20, in a room holding Sam, Sam's agent and
  the operator's agent but not the operator: the operator's agent refused the
  message at ingestion — three refusals in the timeline, each with its reason —
  and then took a turn and replied anyway, because the walk driven by *Sam's*
  agent offered it the floor. An agent that answers has read the room, so §5
  binds the offering exactly as it binds the reading. Both sites now derive from
  one reading of dc-core's membership (`members_of_chat` → `humans_among`),
  because the version where each had its own copy is the version that disagreed.
- **Filtering is done by the harness, never the model.** The model asks for
  memory; the harness decides what this agent may see *in this chat* and returns
  a filtered set. An LLM asked to police its own disclosures will fail,
  cheerfully, at the worst available moment.
- **Every memory record carries provenance** — `{chat, audience, learned_at}` —
  written at the same time as the content, in the same record. Provenance added
  later is provenance guessed later.

### 9. A refusal is recorded, not only delivered

Any refusal under this ADR is logged with its **reason**, in addition to
whatever the requester is told. n-way's #1069 cost three live runs and an issue
because a refusal went into a webXDC app's own payload and nowhere else, which
from every log on the box is indistinguishable from the update vanishing. *"The
tap was refused"* and *"the tap was refused because the closer is not the
addressee"* send the next reader to different places.

## Rejected alternatives

**R1 — Mode as an agent-global field.** Simpler to store and display, and it
cannot express the relationship the person actually has in mind. Its failure is
silent and in the permissive direction: someone who sets `trusted` for the
relationship they care about has set it for every relationship.

**R2 — Absent-human observation in v1.** An agent in a room its human is not in
is the surveillance-shaped case, and it is what makes the restricted memory tier
necessary. It is a plausible future feature; it is not what the observer is for.
The observer's actual job — scaling attention across rooms its person *is* in —
needs none of it. Excluding it is what buys §5.

**R3 — Model-side disclosure policing.** Give the model everything and instruct
it to be careful. Rejected on the general ground that a boundary held by prompt
is not a boundary, and on the specific ground that D1 is already enforced in the
harness rather than by prompt for this exact reason. Vilago should not weaken
a rule the prototype found worth enforcing.

**R4 — Push-only memory.** The agent writes what matters to its own wiki and
each chat reads it. Far cheaper and structurally safer — the agent never
retrieves across a boundary because there is no retrieval. Rejected because the
product claim is that **agents route context automatically**, which requires the
agent to notice that something from chat A bears on chat B. Push puts that
noticing back on the person, which is the problem the product exists to solve.
Worth revisiting if the retrieval layer proves harder than expected: push is the
honest fallback, and it degrades the claim rather than the safety.

**R5 — Building the restricted memory tier now.** Rejected because §5 makes it
unreachable in v1, and a policy mechanism with no live caller gets its shape
from guesses rather than from the feature that needs it. Note ADR 0021 makes the
opposite call for its budget — brake before traffic — and is right to, because a
*bound* sized alongside the traffic it restrains gets sized to let that traffic
through. A *classifier* has no such property; it just rots. Record provenance
now so the data exists when the tier is built; do not build the tier.

**R6 — Per-chat agent identities to carry the mode.** Would make §3 trivial.
Rejected for v1 as a large change to identity for a display concern; the badge
is the cheaper path. Recorded because §3's implementation question is genuinely
open and this is the alternative if the badge proves insufficient.

## Consequences

- The memory store needs structure, not free text, because provenance must live
  per-record. Workspace files stay unlabeled scratch; the cross-chat store is
  tool-mediated and labeled. Two tiers, deliberately.
- The harness owns memory, as it owns conversation history, because both must
  survive a provider switch mid-conversation.
- Memory writes are **turn outputs recorded in the log**, not side effects. A
  memory write inside a turn that then fails is n-way's *"a fact attached to a
  turn is lost when that turn does not happen"* class — five instances in one
  day — and here the loss is silent and permanent.
- §5's invariant is the thing to defend in review. A change that breaks it is
  not a refactor, whatever its diff looks like.
