# 6. Where things live, and what a tool may touch

## Status

**Proposed** (2026-09-15). The three questions this opened with are answered and
recorded below with their reasoning; one smaller one is still open at the end.
Nothing here is built except where it says it already is.

## Context

### What exists, measured

```
~/.vilago/
  config.toml                    providers
  secrets/                       api keys
  state.json                     registry, rooms, which agent runs where
  accounts/<uuid>/dc.db          one dc-core account per agent and per person
  conv/<convid>.jsonl            one timeline per conversation
  h/<human>/<agent>/
    workspace/                   the agent's own files
    config/                      Claude Code's config -- spawned agents only
    memory.jsonl                 the agent's memory, across every chat
  sock/<instance>/               MCP sockets, one per turn, in one folder per instance
  ptr/<instance>/<nonce>/        a turn's tool pointer, and its held process's: one
                                 folder per turn, granted to that turn alone (#1149)
  tasks.jsonl                    the board -- ONE store for the whole install
  rings.json  sessions.json  seen.json  passes.json  cards.json
  invites.jsonl                  invites to the install: asked, answered, made,
                                 joined or ended (#686) -- install scope
  workasks.jsonl                 work asked of another person's agent, and that
                                 person's answer (#689) -- install scope
  standing-yes.json              each person's standing yeses: whose requests
                                 reach which of their agents unasked (#689) --
                                 person scope, keyed by the person
```

### The four scopes

Every piece of state belongs to exactly one:

| scope | what lives there | keyed by |
| --- | --- | --- |
| install | the install's providers and secrets, dc-core accounts, who exists | — |
| person | a human, **their own** providers and credentials, and their share folder (#627) | human id |
| instance | an agent's workspace, memory, runtime state | (human, agent) |
| room | the timeline, the ring | conv id |

**The board is the deliberate exception.** `tasks.jsonl` is global because a
task is asked for in one room and done wherever its addressee actually is. That
is the cross-chat property this product is for, and it should stay the one thing
that crosses, not become the pattern.
How the board is kept safe, fast and useful while it crosses is
[ADR 0011](0011-the-board-across-chats.md).

**Providers are in two scopes, and the person one reads only downward.** #119
gave each person `h/<human>/providers.toml` and credentials beside it; the
install keeps its own, which are the operator's. An agent resolves its own
person's first and the install's second — and **never a third person's**, in
either direction (design 2026-09-19 §D4e, owner 2026-09-20). So the install
scope is a pool that every person may draw on, and the person scope is not a
pool at all. Since #996 the operator's own subscriptions are in that pool too. That asymmetry is the whole rule: a scope one person can read out
of another person's would be an install scope wearing a human id.

### What is missing

**The room scope holds nothing an agent can write to.** A conversation has a
timeline and nothing else, so there is no place for what a room produces.

The consequences are already measured, and they are not only about
collaboration:

- j1 can write `parser.go` and j2 cannot see it. Instance workspaces are
  private by construction, which is right, and there is no alternative.
- A row's `pointer` is a free string -- `"fibonacci.go"`, `"#t16"`, a URL -- that
  names nothing real. When pa finished the fibonacci work the answer went into a
  close note, and the owner asked *"where is PA's answer about the fibonacci
  numbers?"* The row moved and the room learned nothing else.
- A declined row hands its successor no work in progress, only a sentence.

### What is already built

`write_file`, `read_file` and `list_files`, at instance scope, resolved through
`vilago_tools::under` -- which is the whole boundary for a routed agent, since
Landlock confines a spawned PROCESS and a routed agent does not have one.

## Decision (proposed)

### One directory per room

```
~/.vilago/shared/<convid>/
  docs/          artifacts meant for the room to read
  src/           source trees, checkouts, anything `run` builds
  tmp/<agent>/   scratch, one subdirectory per agent
  inbox/         one directory per non-member agent given a row here
  inbox/chat/    files people sent in this chat, copied on receipt (#832)
```

A new top level rather than `conv/<convid>/shared/`, which would mean moving
every existing timeline into a directory. Deliberately boring: no migration, and
a later tidy can consolidate when something else needs it.

**`src/` is not a new proposal.** `docs/feature-map.md` §2 already decided it:
*"For an agent to work on a repo, that repo must be a subfolder of the group's
or the 1:1's shared folder. Nothing outside it is reachable, and Landlock means
that is a kernel fact rather than an instruction."* This ADR is the layout that
decision implies, not a second decision.

Two consequences from there that belong here rather than only in a feature map.

**A repo is not shared across conversations.** Each group and each 1:1 has its
own clone, and work is exchanged through the REMOTE -- branches and pull requests
-- rather than by two agents editing one tree. That is the only model that stays
coherent when the workers are concurrent and share no filesystem lock, which is
exactly what the chorus made true.

**An agent in a room can read every repo in that room's folder**, and the
feature map asks for this to be said out loud, so: that is the sharing boundary.
It is not a side effect of the directory layout; it is the point of it.

**Shared read-write, not partitioned.** It is the room's, and a repo two people
work in is the shape being copied. One agent can overwrite another's file; that
is the cost, and it is not the per-instance socket lesson -- a shared SOCKET
directory leaked authority, because dialling a sibling's socket ran OwnerOnly
tools against that instance's memory. A shared data directory leaks none: files
do not carry a requester.

`tmp/<agent>/` is partitioned though, because scratch is where stomping actually
happens and a per-agent path costs nothing. An agent that wants privacy already
has its instance workspace, which no other agent can reach at all.

**A one-to-one gets the same layout.** It falls out rather than being added: a
direct chat has a `ConvId` like any other (`d_<addr>_<addr>`), and the harness
runs one code path for both -- `direct` is a branch inside `on_message`, not a
fork.

### The transcript stays out of it

The owner's first sketch put the transcript in the folder, under `conv/`. It is
left where it is, at `~/.vilago/conv/<convid>.jsonl`, and the reason is a
divergence from Delta Chat that would otherwise be silent.

MEASURED in dc-core: there is no backfill. A new member's client receives
messages from the moment it joins, and nothing sends what came before --
`Chat-Group-Past-Members` exists to REMEMBER who left, carrying removal
timestamps and key fingerprints for attribution and encryption, not to re-grant
anything. Every member holds their own copy in their own account database.

Our folder is not a copy per member. It lives once, on the harness's disk, and
membership is a permission over it. For `docs/`, `src/` and `tmp/` that is
right: a new collaborator on a repository sees the repository. For a transcript
it is not -- it would hand somebody who just joined everything said before they
arrived, which is precisely what Delta Chat withholds.

### Membership is read at turn time, so there is nothing to sync

The question this answers is "when an agent joins a room, how does it gain
visibility". It already does, and by construction.

`Sandbox::new()` is called inside `Place::start`, so the ruleset is built
fresh for every turn and Landlock applies it at exec. A routed agent has no
process, so `under` is its boundary, evaluated per call for the same reason.

**The grant follows the TURN'S room, not the agent's membership list.** A turn
happens in exactly one conversation and is granted that conversation's folder.
So an agent added to a room is granted the folder on its next turn there, and an
agent removed from one simply stops having turns there -- the harness already
refuses a turn for a non-member, recording "it is not a member of this
conversation". No grant is held between turns; the ruleset dies with the
process. There is no revocation step because there is nothing to revoke, and no
membership list anywhere that could fall out of step.

**Removal stops future access. It does not retrieve the past.** While an agent
is in a room it can read the folder and write its own instance workspace, so
with `run` -- and with the network -- it can copy files out, and leaving does not
reach that copy. This is not fixable with permissions, and it is Delta Chat's
own model: what a member already received stays on their disk when they are
removed. The difference is only that DC copies by DEFAULT, every member holding
their own account database, where here it takes a deliberate act. A room where
that is unacceptable does not want a better sandbox; it wants the thing kept out
of a shared folder.

**And nothing is cloned on a membership change.** Snapshotting the folder each
time somebody joins or leaves would break continuity for the thing it is most
useful for -- a `src/` checkout mid-work -- multiply storage per membership
event, and leave a set of directories whose relationship nobody can reconstruct
later. The only thing it buys is history privacy, and keeping the transcript out
of the folder buys that without any of it.

### Where continuity data lives

`docs/feature-map.md` §1e and §3 name artifacts that are neither a message nor a
file the room produced, and this ADR had nowhere to put them. They are instance
scope -- what THIS agent knows -- and they go beside its memory:

```
h/<human>/<agent>/
  workspace/             private files                        (built)
  memory.jsonl           what it learned, with provenance     (built)
  definition.toml        what it IS                           (ADR 0003)
  briefs/<convid>/<repo>.md    what it learned about that room's repo
  digests/<convid>.md          rolling summary + last-message pointer
```

**The brief is per room, not per repo, because a repo is.** §2's decision gives
every conversation its own clone, so two rooms holding the same project are at
different commits -- and the brief *"records the commit it was verified at,
because a stale brief is confidently wrong."* One brief for both would be stale
in one of them by construction.

**It is a cost saving, not an access workaround**, and §2 is explicit that this
reason CHANGED: n-way's agents could see a repo and were forbidden by prompt,
where ours genuinely can read the one in their folder. What survives is
*"onboarding is a write, not a read"* -- the measurement being that re-reading a
2,099-line `CLAUDE.md` every session spends the context every time and keeps
almost none of it.

**The cross-chat digest is derived, so it is not stored.** §1e wants *"what is
open, how the last turn ended, one line of what is live"*, and the reviewer's
push against it is that *"a digest is a judgement and can grow without bound. It
needs a size cap and a stated rule for what drops."* Folding it from the
per-room digests answers both: each `digests/<convid>.md` carries the cap, and
the cross-chat view is bounded by rooms × cap rather than by a second
unbounded judgement. *"What are you prepped on?"* is the same fold, and §1e
already says it must be **derived, never declared**.

**And the definition holds pointers, not the data.** ADR 0003's *"continuity
pointers -- the repo briefs and standing instructions the agent should load at
every start"* names which of these load when, which is why it is *"the only
channel loaded at every start"*. The briefs and digests are what it points AT.

> **Amended by #297** ([design](../designs/2026-09-24-memory-and-awareness-lld.md)
> §2), because it built the continuity data this section places and built it
> differently:
>
> - **The last-message pointer is `h/<human>/<agent>/shown.json`** (#295), one
>   file per instance keyed by conversation, because it is rewritten on every
>   answer turn under a lock and a markdown file per conversation is not a
>   structure a counter lives in.
> - **There is no rolling summary per conversation**, so no `digests/<convid>.md`.
>   The awareness block quotes each conversation's newest turn instead, which is
>   literal and costs no model call.
> - **The cross-conversation block is derived from the timelines**, not from
>   per-conversation files. The argument above for deriving it still holds: it
>   is bounded by conversations × lines (12 × 3, at most 2,000 characters), not by
>   a second unbounded judgement.

### Tools, by scope

Every tool operates at one scope, and the authority rule follows from it.

| tool | scope | authority | state |
| --- | --- | --- | --- |
| `remember` `recall` | instance | owner only (ADR 0001 §7) | built |
| `write_file` `read_file` `list_files` | instance workspace | anyone in the room | built |
| `assign_task` `task_act` `my_tasks` `room_tasks` | board | per row | built |
| `create_agent` | install | owner only | built |
| the same three file tools, with `shared: true` | room | anyone in the room | **proposed** |
| `run` | instance workspace + room folder, sandboxed | anyone in the room | **proposed** |
| the file tools and `run`, with `share: true` | person: `h/<human>/share/`, granted only in each of their agents' one-to-ones with them | the person, who is the only one there | built (#627) |

**A flag rather than three more tools.** `write_file(path, text, shared)` says
the same thing as a separate `write_shared`, and the file surface would
otherwise double for one bit of information. The risk is real and worth stating:
a weak model that forgets the flag writes somewhere nobody can see, and that
failure is SILENT. Two things answer it -- the flag's description says what each
place is for, and a work turn is told that what it produces belongs in the
room's folder.

### `run`

The tool that makes an agent able to check its own work. It is also the most
dangerous thing in this codebase, so what it may touch is stated rather than
inherited:

```
Sandbox::new()
    .rw(instance workspace)
    .rw(room folder)
    .ro("/usr") .ro("/etc") .ro("/lib64") .ro("/proc")
    .allow_network()
```

Tighter than the agent sandbox on the filesystem, which also grants the config
directory, the MCP socket and the vilago binary. A `run` needs none of those.

**The network grant is all or nothing, and that is worth saying rather than
discovering.** `Sandbox` blocks the network by default; `allow_network()` leaves
those rights unhandled, which means unchecked. Landlock's network rights are
PORT-scoped rather than host-scoped, so they cannot express "the package index
and nothing else" any more than they could express "the model API and nothing
else" for the agent turn (architecture §6). A command with the network can reach
whatever the machine can. That is the same exception the agent turn already
takes -- it is not new, and it is not narrow.

Three bounds that are not optional: a wall clock, so a hung command does not
hold the room; a cap on output, because a turn has a token budget; and a cleared
environment, because the harness's own environment holds the operator's paths.

### Where `run` may NOT reach

The owner's instruction is that agents do not get the source tree. Two separate
mechanisms keep that true, and they are independent on purpose: `under` confines
every path a tool resolves, and Landlock confines the process a command runs in.
Neither is asked to be sufficient alone.

## Order of work

Ordered so that each step is usable on its own and the risky one stands alone.
Steps 4 and 5 are ADR 0003's, sequenced here because they share the instance
directory and would otherwise be planned twice.

1. **The room folder and the `shared` flag.** Smallest useful change: agents can
   hand each other files. No new process, no new dependency, nothing to migrate.
2. **A row's pointer names a file in it.** What turns "the row moved" into "here
   is what it produced", and what makes a declined row worth inheriting. Needs
   step 1 and nothing else.
3. **`run`.** On its own, after the two above are in use, because it is the only
   step with a real failure mode and should not be entangled with a layout
   change. Carries the network, the wall clock and the output cap with it.
4. **The definition, read-only** (ADR 0003). `definition.toml` per instance,
   rendered into both runtimes, replacing the one shared `prompts/system.md`
   with its name substituted. This is what makes four agents four agents rather
   than one agent with four mailboxes, and it is worth having before
   self-editing exists to edit it.
5. **Self-editing** (ADR 0003's amendment). Persona and continuity pointers
   directly; model, effort and display name as requests; tool grants never. Last
   because drift is only visible once there is something to drift FROM, and
   because it is the step where a wrong move is hardest to notice.

**Continuity is its own track, not a sixth step.** `docs/feature-map.md` §1e is
an agenda in its own right -- the first word, answer-first-work-after, getting
caught up as a row, the repo brief, the two digests -- and it is comparable in
size to all five steps above. This ADR says where its data LIVES; it does not
plan the work. It depends on steps 1 and 4 (a brief is about a repo in a room's
folder, and the pointers live in the definition), so it cannot come first, but
folding it in would make a five-step plan read as a fifteen-step one.

**Not on this list either:** the multi-human work in ADR 0005. It is independent of all
five and has its own sequence there. Worth noting that a third instance of the
same gap turned up while writing this one -- `Memory::disclosable` is a stub
that always returns true, honest about it, with its invariant stated as "every
record was learned in a room the human was in". That invariant is exactly what a
second person in a room breaks, and memory WRITES are already OwnerOnly for the
same reason (ADR 0001 §7) while reads are not filtered at all.

> **Two corrections to that paragraph**, from
> [`docs/designs/2026-09-19-the-second-person.md`](../designs/2026-09-19-the-second-person.md),
> which is where the multi-human sequence now lives -- not in ADR 0005, whose
> step 3 is one input to it. The plan is tracked in #125.
>
> **The invariant is not what a second person breaks.** ADR 0001 §5 reads
> *"every agent's memory derives only from rooms **its human** was in"*, and
> Yuki's agent in a room with Yuki and Sam still derives its memory from a room
> Yuki was in. The invariant holds, so the restricted tier stays unreachable and
> ADR 0001 R5 still applies. What actually changes is that `Provenance::audience`
> **stops being a constant**: with one human every record's audience is Yuki, and
> with several it varies per record and is the only field that could tell two
> records apart.
>
> **This is a reading of §5's text, not a measurement**, and it decides whether
> a large unbuilt thing has to exist -- so it was checked twice rather than
> once. Re-read independently on 2026-09-20 against ADR 0001 §5's own wording,
> which requires the presence of the agent's **own** human and carries **no
> exclusivity clause** about other people in the room. Both readings agree, and
> the original sentence above was wrong rather than imprecise. If a third
> reading disagrees, the tier becomes reachable and has to be built -- that is
> the stake, and it is why this is recorded rather than quietly corrected.
>
> **What a second person does break is unguarded**, and it is a different thing:
> nothing stops an agent being in a room its own human is not in, which is the
> absent-human observation ADR 0001 R2 rejected for v1, arriving by accident.
> The design's D8 makes that a rule enforced at ingestion; #123 is the work.

## Open decisions

**Decided. Kept here because the reasoning is the useful part.**

**1. Shared read-write**, with `tmp/` partitioned per agent. See above.

**2. People should eventually see it**, through a webXDC app that browses the
room's storage. Nothing is planned for it now, and nothing in this proposal
blocks it: the folder is an ordinary directory, and a card that lists it needs
no cooperation from any of the above.

Until that exists the folder is reachable only by asking an agent, which is the
close-note problem one level up and is accepted knowingly rather than missed.

**3. `run` gets the network.**

With one thing said plainly rather than discovered: Landlock's network rights
are PORT-scoped, not host-scoped, so `allow_network()` is all or nothing
(architecture §6). A command with the network can reach whatever the machine
can. This is the same exception the agent turn already takes to reach its model
API -- it is not new, and it is not narrow.

### Still open

**Does `run` share the wall clock with the turn, or have its own?** A turn is
already bounded per phase; a command inside one needs a tighter bound, or a slow
build eats the whole work turn and the room learns nothing about why.

**Who clones a repo -- the person, or an agent with git?** Carried from
`docs/feature-map.md` §2, where it is left open. It decides whether `run` needs
network on its first use or only later, and whether a room can acquire a repo
without anybody at a terminal.

**Disk is rooms × repos.** Also from §2. A clone per conversation is the right
model and it is not free, and nothing currently bounds it or reclaims a clone
whose room has gone quiet.

## What this deliberately does not do

Rename `h/` to `people/`. Fold `rings.json` and `sessions.json` into per-room
directories. Make `conv/` readable rather than
`d_q7mk2wd9t_chatmail_example_n4vb8zc3r_chatmail_example.jsonl`. Move the board to
per-room storage.

All four are real improvements. None is needed for any of the above, and each is
a migration of live data for tidiness.

## Amendment, 2026-10-06 (#832): files sent in chat are copied into the folder

Files a person sends in chat are copied into the conversation folder at
`inbox/chat/`, so an agent can open them. **A member added later can therefore
read files sent before it joined**, as it can already read the earlier text of
its own conversation. This is a stated step back from "there is no backfill"
and from the transcript argument above, answered yes by Yuki on #t283. The way
back, if it is ever wanted, is a copy per member made at receipt in a
per-instance directory, which Landlock can grant per agent. Rows may point at
`inbox/chat/` paths (#t297); other agents' inboxes stay out of `room_file`.
Design: `docs/designs/2026-10-06-attachments-in-lld.md`. **Deploy note:**
remove `[attachments]` from `config.toml` before rolling back to a binary that
predates it, which denies unknown keys.
