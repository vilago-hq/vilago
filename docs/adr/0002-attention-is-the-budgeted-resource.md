# 2. Attention is the budgeted resource

## Status

**Proposed** (2026-09-12). Nothing here is implemented.

**§1 revised 2026-09-13**: the attention budget is held by the **harness**, per
person, not by the PA. The requirement is unchanged — something per-person must
see every interrupt — but the holder is no longer an agent, and the `Pa` role it
depended on is being removed. The reasoning is in §1; this note is here because
this ADR is cited from `vilago-core` and a reader arriving from the code needs
to know which version they are reading. It is a revision of a *proposal* rather
than a superseding of an accepted decision, which is why the section is edited
in place instead of being struck through.

References of the form `docs/adr/NNNN` and `CLAUDE.md` point into **n-way**, the
Go prototype this system descends from, not into this repository.

## Context

### The problem the product solves

Vilago exists to **scale a person's attention**. Not to produce more output,
not to run more agents — those are the mechanism. The thing a customer gets back
is time they were spending reading, routing and checking.

That is the through-line for most of the feature list rather than one feature
among them: tasks reduce chatter, emoji make status glanceable, agents route
context so the person does not hold it, webXDC cards replace threads, the
observer watches a muted room. Each of those is attention scaling. "Open" and
"no lock-in" are *principles*; this is the *problem*.

### Why it needs an ADR rather than a style guide

**Multi-agent systems make attention worse by default.** More participants, more
messages, more to read. "Several agents with tools in a chat" is a noise machine
unless something actively works against it. Every competitor in this category
gets louder as you add agents to it.

So the claim *more agents, less to read* is a contradiction of the default
behaviour of the architecture, and it will not survive unless it is enforced.
Left to per-feature judgement it erodes one reasonable decision at a time —
because **every individual decision to tell the person something is defensible**,
and the damage is only visible in aggregate.

### What n-way budgets, and why it is the wrong quantity

n-way has real resource discipline: the airbag under sustained work (ADR 0005),
the unattended bound (ADR 0020), `agentrunner.Usage` normalised across vendors,
and the measured decision to budget `Billable()` rather than `Input()` — because
one production turn read 2,376,988 input tokens of which **six** were fresh, so a
total-based bound charges an agent for having a long conversation rather than for
doing work.

That is careful, and it bounds the wrong thing for this product. Tokens are a
*cost* bound: they protect the operator's bill. Nothing in n-way bounds what it
spends of the **person's** attention, which is the resource the product is sold
on.

### The failure this prevents

Specific and near-certain: **each agent behaves reasonably and collectively they
bury you.** Five agents that each interrupt twice a day is ten interruptions,
and not one of them was a mistake by the agent that made it.

No single agent can see this. Only a per-human aggregator can — and one already
exists in the design, the PA / Chief of Staff, whose job is otherwise somewhat
vague.

## Decision

### 1. Attention is a budgeted resource, held per person by the harness

Every **agent-initiated interrupt of a person** is a withdrawal against that
person's budget, and **the harness is the holder**. All such interrupts are
visible to it, and it is the component that can say *"that is the fourth time
today, batch it."*

**Revised 2026-09-13.** This previously said the PA holds it, and gave the PA
"a concrete job: the attention aggregator, not merely the person's main agent."
Two things were wrong with that, and only one of them is about the PA.

**The requirement was never about an agent.** What §1 needs is that *something
per-person sees every interrupt* — the Context above says exactly that: "No
single agent can see this. Only a per-human aggregator can." The PA was named
because one already existed and, in this ADR's own words, its "job is otherwise
somewhat vague". That is a reason to reach for a component, not a reason it is
the right one.

**The harness already is that component.** It delivers every interrupt, so it
sees every one by construction rather than by being told. An agent holding the
budget would have to be *informed* of interrupts it did not send, which makes
the accounting a message it can miss, a prompt it can misread, or a number it
can be argued out of. `CONTEXT.md` already refuses this shape elsewhere: the
requester is "resolved by the harness from the message sender, **never claimed
by a model**, because a system that asks the model who requested something can
be talked out of its own boundary." A budget an agent holds is the same mistake
with a different noun.

**What this unblocks.** With the aggregator in the harness, no agent needs to be
distinguished, and `Role::Pa` can go. That matters because the product's shape
is now "any agent can ask the harness to create another agent, and the new one
introduces itself" — a flat set of agents with a naming convention rather than a
chief of staff and its subordinates. A role that exists only to hold a budget it
does not need to hold would be a permanent special case in provisioning,
deletion, group creation and the system prompt, in exchange for nothing.

**What does not change.** The budget is still per person. Every interrupt is
still a withdrawal. §2's ladder, §3's recording, §5's filtered-out digest and
§6's move-down-the-ladder rule are all untouched — they describe what an
interrupt costs and how it is disclosed, not who does the arithmetic.

An agent that wants to know what it is about to spend asks the harness, the same
way it asks for anything else it is not allowed to decide for itself.

### 2. The cost ladder

Not every surface costs the same attention. In ascending order:

| rung | surface | cost |
|---|---|---|
| **free** | emoji reaction, badge change | noticed only if looked at |
| **glance** | task board line, status card, digest | one look, no reading |
| **read** | a message in a chat | a sentence of attention |
| **interrupt** | a DM, a notification | breaks what the person was doing |

**The rule: use the cheapest rung that conveys it.**

> **Note (#884, 2026-10-11).** Completion is still never a message to a person.
> For agents it is one round in the row's room, asking whether a next step is
> theirs: an agent has no attention to spend, only turns.

This settles arguments that would otherwise be relitigated per feature, and it
is applicable in review — "why is this a message rather than a board line" is a
question with an answer.

It is also retroactively right about a decision n-way already made well: ADR
0012's slow-turn sign-of-life is a *reaction*, on the free rung, which is exactly
why it works. The ladder generalises what that got right.

### 3. Every interrupt is recorded in the log, with its rung

Not to enforce a hard limit in v1 — to make the aggregate visible at all. A
budget nobody can read is a budget nobody can set.

### 4. Instrument attention from day one

The success metric is not messages sent or tasks completed. It is something of
the shape **interrupts per outcome** — how much of the person's attention it cost
to get a thing done.

That number can only come out of the log, and it **cannot be reconstructed
later**: if the log does not record what was surfaced to a person and at what
cost, no amount of subsequent analysis recovers it. Since the log is already the
system's spine, this is a couple of fields, and it is the difference between
knowing whether the product works and believing it does.

### 5. Trust in an attention proxy is built by showing what it filtered out

**The killer failure mode is a miss, not a false alarm.** An attention-scaling
product that fails does not fail neutrally: if the observer misses the thing that
mattered, the person has *both* stopped watching the chat *and* missed it. They
are worse off than before they had an agent.

So false negatives cost far more than false positives, and the remedy is not a
more conservative filter — it is visibility. Any observer must offer a **digest
of what it did not surface**, on the glance rung. That is what lets a person
calibrate, and it is what turns the standing watch instruction (ADR 0001 §6) into
a feedback loop: *you woke me for that, don't* / *you should have woken me for
that*, stored on the `(agent, chat)` edge.

That loop is small and is probably the most valuable single thing in the
product. It belongs in v1.

### 6. When transparency and attention conflict, move down the ladder

They will conflict, and this is the sharpest internal tension in the design.
ADR 0001 requires that a cross-chat disclosure be visible; visibility costs
attention; the product exists to save attention.

**Resolve it by lowering the rung, never by dropping the disclosure.** A
crossing is marked on a glance surface — a badge, a board line, something
inspectable — not pushed as a message. Visible on inspection, not visible by
interruption.

### 7. Recording is free; delivering is not

n-way's #1069 cost three live runs because a refusal was delivered into a webXDC
app's payload and nowhere else, leaving it indistinguishable from the update
vanishing. The correct reading of that incident under this ADR: **the operator
log is off the ladder entirely.** Writing a decision and its reason to the log
costs a person nothing, so there is never an attention argument against logging.
The ladder governs what is *delivered to a person*, and nothing else.

## Rejected alternatives

**R1 — Per-agent rate limits.** Cap how often each agent may interrupt. Rejected
because it cannot see the aggregate, which is the whole failure: five
well-behaved agents under any per-agent cap still sum to an unusable day. The
budget has to be per person.

**R2 — Token budgets as a proxy for attention.** Already built in n-way and
tempting to reuse. Rejected because the two quantities are unrelated in the
direction that matters: a cheap turn can produce an expensive interruption, and
an enormous turn can produce a reaction. Keep the token budget — it protects the
bill — and do not let it stand in for this.

**R3 — Notification settings as the only control.** Let people mute and filter
per chat. Rejected as the *only* control because it puts the work of managing
attention back on the person, which is the problem being solved. Mute remains
essential — *mute the group, bring an agent* is the product shape — but it is the
person telling the system where to apply its own judgement, not a substitute for
having any.

**R4 — A hard interrupt cap in v1.** Attractive, and premature. Nobody knows the
right number, a cap set wrong silently drops things that mattered, and the
failure mode of a wrong cap is exactly §5's killer (a miss). Record first
(§3–§4), bound once there is data. Note this is the opposite call from ADR 0021's
budget-before-traffic reasoning, and deliberately: that bound restrains *agents*,
where being wrong is cheap; this one would restrain what reaches a *person*,
where being wrong is the product failing.

## Consequences

- The log records, per agent-initiated delivery: the rung, the recipient, and
  what prompted it.
- The harness holds a per-person budget and a view of every interrupt for that
  person. No agent is distinguished, and no agent has to be told what it did not
  send. (Revised 2026-09-13; this said the PA gained the role.)
- Every new surface in the product answers "which rung, and why not a cheaper
  one" before it ships.
- ADR 0001 §3 (mode visible in the agent's identity) and §9 (refusals recorded)
  are both discharged on the free rung and the log respectively, so neither
  spends the budget. That is not a coincidence — it is §6 and §7 applied.
