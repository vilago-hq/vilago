# 5. Readings and the ledger

## Status

**Proposed** (2026-09-15). Written to be argued with; the open questions at the
end are real. Several things would depend on this, so it comes before them.

## Context

### What runs today

A person's message opens a walk. Each agent in the ring gets two model calls:

1. **Triage** — *is this mine, and what is the work?* Tools: `assign_task`,
   `room_tasks`. Writing nothing means yes; `PASS` means no. The round's first
   triage is also asked whether the message wants each agent's own answer
   (`EVERYONE`) or one answer somebody gets right.
2. **Answer** — the reply the room sees, with every tool except `assign_task`.

That is 2N model calls for N agents, less the answers saved by passes.

### Every conversational rule is carried by every agent

An agent's prompt today contains `SYSTEM_PROMPT`, `TRIAGE_OFFERED` or
`TRIAGE_ADDRESSED`, `TRIAGE_RULE`, `OPENING_QUESTION`, `PASS_WHEN_OTHERS` or
`PASS_WHEN_ALONE`, `already_answered`, `TRIAGE_TAIL` and `ANSWER_RULE`. All of it
is about how to behave in a conversation, all of it is identical for every agent,
and all of it has to be applied correctly by whatever model that agent runs on.

MEASURED, one day of live use. Every failure was an agent getting the
*conversational* judgement wrong, never its actual job:

- j1 gave a good answer to a question scout had already answered correctly, in
  scout's own order, reworded. The answer was fine. Giving it was not.
- scout passed on "everyone tell me a joke about fruit flies" while going first,
  with nothing above it and nobody better placed.
- j1 called `assign_task` to give itself a board row for telling a joke, took a
  separate 17.8s work turn, told the joke, closed the row, and reported
  *"Done — joke delivered and row #t16 closed."*
- Two of four agents answered a joke request with nothing but the news that they
  had called `remember`.

Three of those four have a rule forbidding them, and the rules were in the
prompt at the time.

### The premise the triage phase was built on is false

Triage was justified as a cheap gate: *"a pass costs a short call instead of a
whole answer -- which is what makes the ring walk faster, not slower, for having
one more call in it."* MEASURED:

| round | triage | answers | total |
| --- | --- | --- | --- |
| "everyone tell me a joke", 4 agents | **52.3s** (4 calls) | 25.9s (4 calls) | 78.2s |
| "summarize the biggest difference…", 4 agents | **26.8s** (4 calls) | 21.8s (2 calls) | 48.6s |

Triage costs more than the answers it exists to avoid. It carries tools and a
long rule block; the answers are often one or two lines.

### A round is not a thing when two people are talking

Three places assume one person speaks and the room answers. One is fixed.

**Fixed.** The burst kept the newest message and observed the rest without
answering them. Its justification — *"three messages typed in a row are one thing
said"* — is true of one person and false of two, so whoever landed second
silently erased the other's question, with nothing logged as a drop. Coalescing
is now per sender.

**Open.** `turn_text` frames every turn on the last message a PERSON sent,
whoever that was. Ann asks for a summary, Bob asks something else, and Ann's
question becomes context underneath Bob's.

**Open.** `spoken_since_human` is a `BTreeSet<AgentId>` with no person in it, and
`person_spoke()` clears it wholesale. Bob typing "thanks" re-opens the floor to
every agent on *Ann's* question.

### Facts and readings

Two attempts were made to sort decisions into "the harness can compute this" and
"a model must judge this", and both drew the line in the wrong place. The second
claimed the harness could track which agent had answered which ask. It cannot:
Delta Chat has a quote header, people mostly do not use it, and an unquoted
message carries nothing about what it is about.

That is one instance of a general problem, and the evidence is this repository.
Every row below encodes a judgement as a rule, and every one broke in a day:

| claims to know | actually does | how it broke |
| --- | --- | --- |
| `addressed()` — who was named | matches `@token` with boundaries | needed a fix for `@j1 - Unu`; cannot see "scout, what do you think?", "you two", "whoever told the gazebo one" |
| `exchange_partner` — who you are talking to | walks the tail under four bounds | three separate bugs in one day |
| burst coalescing — "one thing said" | newest message in a window | assumed one speaker; dropped a person's question with no log line |
| `spoken_since_human` — who has had a turn | one set, cleared by anyone | cannot represent two people |
| `triage_declined` — did it decline | exact match on `"PASS"` | `"PASS - not mine"` is treated as taking the turn |
| the `EVERYONE` classification | exact match on the whole reply | `"EVERYONE — he's asking each of us"` silently fails |
| `turn_text` framing | "the ask is the last thing a person said" | wrong as soon as two people talk |

`exchange_partner` is the clearest case. It now carries a named start, a stop at
that start, a second-agent rule, a four-message bound and an eight-turn bound.
That is not converging on correctness; it is accumulating special cases around
something that is not rule-shaped.

So the question is not *can the harness compute it* but **is it a fact about the
envelope, or a reading of what somebody meant.**

## Decision (proposed)

**Move every conversational judgement out of the agents and into one small,
fast, tool-less call. A model proposes readings; the harness keeps the ledger.**

The primary benefit is not cost — see below, it is roughly a wash — it is that
**an agent definition becomes purely functional.** An agent describes what it is
good at and what it can reach. It carries no rules about passing, no rules about
who is mid-exchange, no rules about whether several answers are wanted. It is
handed a situation and asked for a response. That removes the class of failure
that produced every bug listed above, and it makes an agent testable in
isolation: fixed situation in, response out, no room to simulate.

### Two prompts, not one

The jobs are not the same kind of job, and bundling them is how "tight
instructions" stops being tight.

**The reader** — runs on each new message. Cheap, structured, no tools:

1. **Link it.** Which open ask does this belong to — a new one, a follow-up, or
   an answer to one?
2. **Who it is aimed at.** Named, implied ("can *you* explain it"), or the room.
3. **What kind.** One answer somebody gets right, each agent's own, or directed.
4. **Is it still open.** Did that reply answer it, or merely respond to it?

**The extractor** — runs only when the reader says the message implies work.
Most turns never pay for it: a joke round, a follow-up question, an agent's
reply.

5. **What needs doing**, as rows, with an owner.

### The ledger is the harness's

Which asks are open, per person. Who has spoken to each. The bound, the ring, the
marks, the closure. These are recorded from what the reader said, not asked
about. A wrong reading misroutes one message; it cannot corrupt the bound,
duplicate a mark, or lose a person's question.

### No tools. Input in, structured output out.

A model with tools is a loop — call, result, call again. A model with structured
output is one round trip. Today's triage has `assign_task` and `room_tasks`
attached and is the most expensive phase we have; giving the reader tools would
rebuild the thing it replaces.

So the contract is: **here is the new message, the recent transcript, the open
asks, the open rows, and the computed signals → here are the labels and any new
rows.** The harness performs every write, which buys validation (does the owner
exist, is the pointer well-formed, is there already an identical open row),
idempotency (key extraction by the message it came from), and a single
structured artifact per turn that can be logged and replayed.

The open rows go in the prompt for the same reason today's triage has
`room_tasks`: *"two agents doing one job is the failure this exists to prevent."*
That stops being a tool call and becomes a few lines of input.

### Three tiers of signal

**Structural facts — never asked.** Sender, timestamp, which account observed it,
which agent the harness dispatched for which ask, whether this agent has already
been offered this one. Records of the envelope and of the harness's own actions.

**The quote header is the only hard fact about linking.** If `quoted_message`
says this replies to M, that is settled. Apply it; tell the reader rather than
asking it.

**`@j1` is a strong signal, not a fact.** *"j1 already covered this, so can
everyone else weigh in?"* names j1 and is addressed to everyone but j1. It goes
in the prompt as evidence — *"the text names j1"* — and the harness then
validates the reading against it and records disagreements.

### What the agent receives

```
[from Yuki, 13:27]
Can someone summarize the biggest difference between the
last two major D&D editions?

[what this is]
A new question from Yuki. It wants one answer that somebody
gets right. Not aimed at anyone in particular.

[where it stands]
scout answered it 20 seconds ago:
  "The last two major editions are 5e (2014) and the 2024
   revision — and the headline is that the second one isn't…"

[your turn]
Speak only if you'd correct scout or add something it didn't
say — the correction or the addition, not the answer again.
Otherwise reply PASS.
```

**The raw message comes first, before the reading.** One reading is consistently
wrong when it is wrong, where four independent readings are noisy but
self-correcting. Showing the agent the actual words is what keeps it able to
notice the reader was wrong.

**The last block is the whole simplification.** Today that slot holds a general
rulebook the agent must apply to its situation. Here it is one sentence about
this situation, already applied — the difference between asking a cheap model to
reason about a policy and asking it to follow an instruction.

It varies by what the reader said: *answer it or PASS* / *speak only to correct
or add* / *give yours, the others' answers are not a reason to hold back* / *Yuki
asked you directly* / *Yuki asked scout; speak only if you know something that
changes the answer*.

Rows arrive the same way, and say they can be refused:

```
[on your board]
#t19 Do  deploy.sh — find out why the staging deploy failed
You'll get a separate turn for this. Decline it if it isn't yours.
```

### The plan is a bias, never a filter

Every agent is still offered the turn. The reader says what kind of ask this is
and what work exists; it does not decide who may speak. *Can I add something
nobody has said* stays with each agent, because it depends on what that agent
privately knows — j1 told a joke about a therapist and, seven minutes later,
could not say so; scout held an exchange about pergolas. Centralise that and the
room is a dispatcher with four mouths.

## Extraction is separable from doing, and the decline loop is what makes it safe

The facilitator may assign a row to the wrong agent. That is acceptable because
the agent can push back, and the vocabulary for it already exists:

```rust
/// **Wrong person.** Not a failure; a routing answer.
Declined,
/// The poster withdrew it.
Cancelled,
```

Declining is the doer's act; cancelling is the poster's. An agent saying "not me"
is routing information; an agent deciding a task should not exist would be
overreach, and the type already says so. `Reassigned { to }` covers a direct
handoff, and `Failed` is the different claim that the right person hit a wall.

**The missing piece is the loop.** Today a decline wakes the poster at
`Rung::Glance` — *"an answer to something you asked for. Worth seeing, not worth
interrupting for."* That is right when a person posted the row. When the
*harness* posted it, a glance aimed at the harness goes nowhere and the row sits
in `Declined` forever. So a declined row whose poster is the harness must
re-enter the room as an ask. `Reopened` already exists for this, and its comment
says *"wakes nobody by design — reopening is a request for attention the poster
then has to make themselves"*; under this design the harness is the poster and
can make it.

Two bounds. A row declined by *everyone* becomes a question to the person rather
than circulating. And the person keeps the right to cancel, which means a row
must record the message it came from.

**The decline loop also corrects over-extraction**, which matters more than it
sounds. Central extraction makes "is this a thing to say or a thing to do" the
reader's mistake to make — and it is the judgement that failed three times in a
day. But an agent handed a bad row can decline it: *"this didn't need a row, I'll
just answer."* Today the agent that creates the bad row is the only one who could
notice, and it is the one that just got it wrong. The decline is the room's check
on the reader.

## Cost

It is roughly a wash, and that is fine.

A reader per turn plus a response per turn is 2N — the same as triage plus answer
today. But the calls are not equivalent: today's expensive call *is* the triage,
because it is a capable model doing subtle social reasoning with tools attached
and tool round-trips inside it. A small fast model on a narrow classification job
with no tools costs a fraction of that.

Two refinements. On an everyone-round the agents run concurrently and do not need
to see each other, so the reader runs once and it really is 1+N. And most turns
never pay for extraction, because the reader has already said there is no work in
them.

## Consequences

**Agent definitions become purely functional.** This is the point. It also means
the conversational prompt is written once, tested once, and improved in one
place — against one model we choose for the job, rather than against whatever
each agent happens to run on.

**Rounds stop being the unit; asks are.** Closing marks, the ring pointer and the
bound key off an ask id. This is most of the work and most of the risk.

**A new failure mode on the critical path.** The reader runs before each turn. It
needs a wall-clock bound like turns have, and on failure or timeout it falls back
to the computed signals — `addressed()` plus the ring pointer *is* today's
behaviour, so a failed reading degrades to what runs now rather than stalling the
room.

## Alternatives considered

**Keep per-agent triage.** Its appeal is that each agent judges for itself. But
the judgement it makes is mostly round-level, the part that is not survives in
the single answer-or-decline call, and it is no more robust to two people talking
since it inherits the same framing.

**No triage at all** — n-way's shape. One call per agent: answer or decline.
Cheapest of the three; on the second round above it would have been roughly 29s
against 48.6s. It gives up structured work extraction and any notion of what is
open, which is what two people in a room need. Worth keeping as the fallback,
since it is strictly simpler than what runs today.

**A reader that also routes** — picking who answers. Rejected: it cannot know
what each agent privately knows, which is the one input that matters.

## How we will know it is good enough

Build the reader first and **act on none of it**. Run it beside the current walk,
write its output to the timeline, change no behaviour.

The acceptance test is a number, not a judgement: **how often does the reading
disagree with the signals we can compute?** Compare its `aimed_at` against
`addressed()`, and its link against the quote header where one exists.

- Near-zero disagreement — the reader is at least as good as the rules we have,
  and switching is safe.
- Frequent disagreement, and the reader is right — that is the case for
  switching, with examples.
- Frequent disagreement, and the reader is wrong — the prompt is wrong, learned
  for free, with nothing depending on it.

## Order of work

1. The reader: types, prompt, call, output to the timeline. Acts on nothing.
   Spawned so it adds no latency to the walk.
2. The disagreement metric.
3. Asks as stored state, with the bound keyed off them. This is the multi-human
   fix.
4. The framing in `turn_text`.
5. The extractor, and the decline loop that re-opens a refused row.
6. Removing the per-agent triage phase and stripping the conversational rules out
   of the agent prompt — last, once the rest holds.

## Open questions

1. **Does the reader run on agent messages, or only on people's?** An agent
   asking another agent for something may need a reading to route it; an agent's
   reply inside a round the harness dispatched does not.
2. **Which model, and what is its wall-clock bound?**
3. **How much transcript does the reader see?** It has no agent memory by
   construction. Is "what is open" answerable from the room alone?
4. **How does a person correct a wrong reading?** If it decides Ann's question is
   answered and Ann disagrees, what does she do, and must the harness notice?
5. ~~**With several people, is the ring one ring or one per person?**~~
   **Answered: one ring per room** —
   [`docs/designs/2026-09-19-the-second-person.md`](../designs/2026-09-19-the-second-person.md)
   D6. `turns_since_human` and `silent_rounds` bound how much a room does while
   nobody is watching, and that is a fact about the room. Two rings are two
   copies of both counters with neither able to see the other, so a room with
   two people runs twice the agent traffic before either brake trips and neither
   brake was wrong — which is ADR 0002 §7's reason for putting the interrupt
   budget outside any single agent (*"no single agent can see the aggregate"*),
   one level up.

   **This does not answer step 3 of the order of work above**, and the two are
   easy to confuse. What is per-person is the bound on *whose ask is still
   open* — the defects this ADR already names, `turn_text` framing every turn on
   the last message a person sent and `person_spoke()` clearing
   `spoken_since_human` wholesale. That stays this ADR's, deliberately: a second
   answer to it, invented in a design document, is how one problem acquires two
   mechanisms.
6. **Is an ask ever closed, or only superseded?** Nothing today marks a question
   finished; rounds simply stop.
