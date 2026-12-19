# 8. What a call leaves behind

## Status

**Partly built** (2026-09-19). Steps 1 to 3 of the order of work are in;
steps 4 and 5 are not.

**What has actually run.** Steps 1 and 2 both have, against real calls.

Step 1: utterances reach the timeline as they are spoken.

Step 2, MEASURED 2026-09-19 on a 72-second call to `yuki/pa`: a note was derived
at hangup and **every one of its nine citations matched the log exactly**,
checked by extracting the timestamps from both and diffing them rather than by
reading it. §3's rule — every claim cites the time it came from, so a person
can check it in seconds — holds against a model, which until this call was an
intention rather than a finding. The note also reported the negative for the
cut-off rule ("the call ended normally; no mid-sentence cutoff") and dropped an
utterance that was only "Hm", neither of which was asked for line by line.

It ran on `claude-code`, a **spawned** provider, which is the case that could
not produce a note at all until the note became an ordinary turn through
`take_turn`. That matters for what this ADR can claim: a note is not a property
of the routed adapter.

Three things had to be fixed first, and all three were found by calling the
phone rather than by any test:

- The note came out as the model's tool-call markup, as literal text, written
  to the room's docs as the record of the call. The agent's own system prompt
  promises tools and nothing on this path said there were none.
- Spawned providers were skipped entirely, so half the agents on an install had
  no record of their calls.
- Saying "you have no tools" while a spawned agent's MCP socket still offered
  the full set. A note turn now has an empty registry, which is what makes the
  sentence true rather than asserted.

**Step 3 is built and not yet measured.** The rows turn, the action-item
section in the note and posting the note to the room all have tests and have
never run against a live call. Everything step 2 got wrong -- tool-call markup
as the note, spawned providers skipped, a false claim about tools -- was found
by calling the phone and none of it by a test, so treat step 3 the same way
until a call has exercised it.

**Still not measured:** steps 4 and 5. And one note on one call is not an eval —
step 4 exists because a single good result says nothing about the calls where
an action item is agreed in passing, or where the transcript is long enough to
push the beginning out of the prompt.

What building step 2 changed about the text below: the note is derived from
`Timeline::since`, which returns the ROOM's log and not the call's. Anything
appended while the call is up lands in it. So the transcript is filtered twice —
to the two actors on the call (the agent by its whole `InstanceKey`, the caller
by address), **and** to events with no message id, which is what distinguishes a
line that was spoken from one that was typed.

Both halves are needed, and the second is the one that is easy to miss. Filter
by identity alone and the caller typing a chat message into the same room from
their laptop mid-call still reads as something they said on the phone: same
person, same room, real timestamp. §3 treats a citable timestamp as what makes
a claim checkable — and a line that was never spoken, cited with a timestamp
that checks out because the line really is in the log, defeats exactly that.
A wrong claim that survives its own citation check is worse than an
unfalsifiable one, and this ADR did not anticipate it.

Written alongside [ADR 0007](0007-calls.md) but deliberately separate from it.
That ADR decides how a call happens and has already been reversed once on
measurement; this one decides what a call is worth afterwards, and it holds
whatever transport ends up carrying the audio. It would also hold for a
transcript that arrived some other way entirely.

Claims about the vendor's transcript events are **vendor-documented and seen on
the wire** ([spike](../spikes/2026-09-18-call-relay.md)); everything about what
the harness does with them is design intent and has been measured by nobody.

## Context

### A call is not a long voice note

The obvious move is to reuse the voice-note path, and it is wrong. A voice note
is **one speaker, one span**, and the transcript *becomes the message text* — it
enters the ordinary turn machinery as a message and nothing summarises anything.
A call is **two speakers interleaved over minutes**, with interruptions and
backchannel, and nothing about it becomes a message.

They share "text derived from speech" and little else. The differences that
matter are speaker count, length, and the fact that a call has an ending state:
it can be hung up, dropped, or ended by a session that died — MEASURED, all
three happened in one afternoon.

### What exists already, and is not to be rebuilt

- **The task store and the board.** `assign_task` resolves an addressee from the
  registry rather than from room membership, `TaskAct::wakes` decides who is
  woken, and a human addressee wakes their PA. None of that needs a call.
- **The room's folder** ([ADR 0006](0006-where-things-live.md)) — every
  conversation has one, and a row's pointer can name a file in it, which is what
  turns "the row moved" into "here is what it produced".
- **The rule that work is declared, not parsed.** *The agent declares the work by
  calling `assign_task`; the harness never reads prose for it.* That is the only
  lever that does not depend on a model following instructions.
- **The attention ladder** (ADR 0002): board and card are a **Glance**, a chat
  message is a **Read**, and the rule is to use the cheapest rung that conveys
  it.

### The constraint that shapes everything below

`Pointer::new` rejects an empty pointer, and the rule behind it is deliberate:
**prose cannot be the subject of a task**, because a row whose subject is a
paragraph is a row nobody can finish.

Speech is prose. *"Can you look at the deploy thing"* has no pointer, and a
transcript is full of that. So a call cannot be turned into rows by a machine
that is willing to invent subjects, and some calls will produce a note and **no
rows at all**. That is the design working rather than failing, and it has to be
said out loud or somebody will make the extractor more eager.

## Decision

### 1. One derivation at hangup, served on request

When a call ends, the harness runs **one ordinary turn** on the agent's own
configured runtime — not the realtime model — with the transcript as input. It
produces a note and whatever rows it can justify. The result is stored.

**Derived once, not on every ask.** Deriving when asked means deriving from a
transcript that may no longer fit, and giving a different answer each time the
question is put. Deriving at hangup makes the answer stable, pays for it once,
and is the same discipline as provenance being written in the same operation as
the content: record it when you know it.

**On the agent's own model**, because nothing here is latency-sensitive and the
realtime model is the weaker one. This is the opposite trade from the call
itself, where latency is everything.

### 2. Rows are pushed, and so is the note

- **Rows go to the board.** They are a Glance, their wakes are already governed,
  and an action item nobody surfaces does not get done.
- **The note is posted to the room**, as the file itself, with one line saying
  how many rows the call raised.

**This reverses the original decision, on the owner's say-so (2026-09-19).**
This section used to say the note waits to be asked for, because *"a summary
nobody asked for is a Read-rung delivery on something that may not matter"*.
That argument is about spending one person's attention, and after a day of
using it that person asked for the note to be posted every time — which is
better evidence than the reasoning it overturns, because the reasoning was a
prediction about their preference and this is the preference.

The Read-rung cost is real and is now being spent deliberately rather than
avoided. What it buys: a note nobody opens is a note nobody reads, and
*"pullable"* only helps someone who remembers the call produced something.

The file is sent rather than its text pasted. A note is a document with
timestamps down its left edge, which is a wall in a chat window, and it already
exists at the path a row's pointer can name — so sending the same file means
the thing in the room and the thing on disk cannot drift.

### 3. The note is a file in the room's folder, and it cites times

`<conv folder>/docs/calls/<date>-<time>.md`, so the room can read it and a row's
pointer can name it.

**Every claim in it carries the timestamp it came from.** We have per-utterance
times, and a note that says *"14:03 — you asked for the deploy checklist"* is
checkable against the record by a person in seconds. That is the only real
answer to a summary being unfalsifiable: not a better summary, a citable one.

### 4. Action items are tool calls, never parsed prose — and never during the call

The summary turn calls `assign_task`. The harness does not read its text for
work. This is the existing rule and it is not relaxed because the input happens
to be a transcript.

Its tool set is narrow for the reason the phases are narrow — MEASURED: an agent
told to answer *and* to assign wrote "I'm taking it on" and called nothing. A
turn asked to do two things does one of them.

**So there are two turns, not one.** The note turn writes prose with an empty
tool set; the rows turn calls `assign_task` and nothing else. Asking one turn
for both is the measured failure above, with a transcript as the input.

**And the agent on the call cannot raise rows at all** (owner, 2026-09-19).
`assign_task` was in the in-call tool set and is not any more. An agent holding
a conversation out loud is the worst case for the finding above, not the best —
and removing it closes §6's duplicate window by construction rather than by
care. Slow work still becomes a row, because the summary turn puts it there
minutes later; what the agent no longer does is promise a row id mid-sentence.

### 5. It runs on a partial transcript

A call that dropped after three seconds still produced something, and MEASURED
2026-09-18, calls do end badly: a session reset mid-sentence never sends
`response.output_audio_transcript.done`, and a spike that only recorded on
`.done` threw away the transcript it was already holding, twice, before anybody
noticed.

So the harness writes utterances to the timeline **as they arrive**, and the
summary turn runs on whatever is there. A failed call loses nothing, because
nothing was waiting inside it.

### 6. A row is not raised twice

The summary turn is **handed the rows that already exist**, read off the store —
never out of anybody's reply — exactly as the answer phase is handed triage's
rows today.

This originally guarded against the realtime model having called `assign_task`
**during** the call, which §4 now prevents outright. It stays anyway, because
the board is not empty between calls: another agent's turn, a schedule, or an
earlier call can all have put something there, and a summary turn that cannot
see the board raises a row somebody is already working.

Without this the failure is already documented: `#t31`/`#t32` produced one
spurious `Failed` row and one duplicate, and that was inside a single turn. A
call gives the same mistake a wider window.

### 7. Evals, because length fails silently

A summary of a forty-minute call that quietly drops the last ten minutes **looks
exactly like a good summary**. That is this project's compaction problem
verbatim — *the turn succeeds, `is_error` is false, and no field separates
answered-what-you-sent from answered-what-fitted* — and it is why this needs
evaluation where a voice note does not.

**The eval does not ask whether a summary is good.** That judgement is
unfalsifiable, the same way "was this reading good" is (ADR 0005). It counts
things that can be counted against a hand-labelled set, built once:

| measure | what it catches |
|---|---|
| rows created with a valid pointer, vs. items that could not become rows | an extractor inventing subjects, or one too timid to raise anything |
| rows duplicating those raised during the call | §6 failing |
| recall of explicit commitments — "I'll do X" | the silent-truncation failure, especially late in a long call |
| position of missed items in the transcript | whether loss is uniform or is the end of the call |

That last row is the one that earns the eval. If misses cluster at the end, the
answer is chunking; if they are uniform, the answer is a better prompt; and
without the measurement those are indistinguishable.

## Rejected alternatives

**R1 — Summarise only when asked.** Cheaper, and it fails the moment somebody
asks two days later about a long call: the transcript may not fit, and the
answer changes between askings. Rejected for stability, not cost.

**R2 — Deliver the summary as a chat message.** The Zoom-shaped instinct, and it
spends a Read rung on every call whether or not anything was decided. The board
already conveys what was agreed at a Glance. Rejected as a default; it stays
available as something a person asks for.

**R3 — Reuse the voice-note path.** Considered seriously and rejected on shape:
one speaker versus two, seconds versus minutes, and a voice note's transcript
already *is* the message. They share an input format and no requirements.

**R4 — Let the realtime model write the note during the call.** It is already in
the conversation and needs no second turn. Rejected because it is the weaker
model, because writing prose mid-call competes with talking, and because a call
that drops takes the note with it — the exact class decision 2 exists to delete.

## Consequences

- **A call costs one more model call than the call itself.** Small against
  realtime audio pricing, and it is a turn like any other: recorded, with usage.
- **Some calls produce no rows**, and the product has to present that as a
  correct outcome rather than a failure. The note still exists.
- **The note is only as good as the transcript**, and ADR 0007 records the trap:
  the caller's half exists as text only if `input_audio_transcription` is
  enabled. A one-sided transcript makes a confidently one-sided note.
- **An eval set becomes a thing this repo owns** — hand-labelled, and stale the
  moment the prompt changes. That is a real maintenance cost and the first one of
  its kind here.
- **It is reusable.** Nothing above is specific to calls except where the
  transcript comes from. A meeting recording, or any two-party transcript, lands
  in the same machinery.

## Order of work

1. ~~**Write utterances to the timeline as they arrive**, with speaker and
   timestamp. Needed by everything below, and it is the half that makes a
   dropped call survivable.~~ **Done.**
2. ~~**The note**, with citations, into the room folder. No rows yet — a note
   alone is already useful and has no way to be wrong about the board.~~
   **Done.** One derivation at hangup, on the agent's own model with no tools,
   written to `<room>/docs/calls/<timestamp>.md`.
3. ~~**Rows**, handed what already exists, with the pointer rule enforced by
   `assign_task` rather than by the prompt.~~ **Done**, as a second turn after
   the note, with the note's action-item list read back off the store. The
   original text said **Next.** Note that step 2's turn
   has an empty registry, so this is the step that decides what a note turn is
   allowed to reach — and "handed what already exists" means the rows go in as
   input, not that the note turn gains `assign_task`.
4. **The eval set**, hand-labelled once, including at least one call where an
   action item is agreed across a chunk boundary.
5. **Chunking, only if the eval says misses cluster at the end.** Not before:
   map-reduce has its own failure, where an item agreed across a boundary is
   lost by both halves, and there is no reason to buy that without evidence.

## Open questions

**How long is a long call?** The chunking decision needs a number and there is
no data. The first calls will produce it.

**Does the note belong in memory as well as in the folder?** `remember` would
make it recallable from other conversations, with provenance. That is either
obviously right or a way to fill the memory store with transcripts nobody reads.

**Who is the note addressed to?** Written for the person, it is a record.
Written for the agent, it is context for the next turn. The two want different
lengths and different detail, and this assumes one document serves both.

## What this deliberately does not do

Send the transcript to anybody. Store audio — ADR 0007 already refuses that.
Summarise chat. Decide anything about how the call itself works, which is
ADR 0007's and has already changed once.
