# Vilago — vocabulary

*Vilaĝo* is Esperanto for village, written without the diacritic. The naming of
agents has two parts: a friendly name from a list of a hundred (fairies, house
spirits, Norse dwarves), and a serial, `Ariel - j1`. Past the hundredth the name
is a number in Esperanto. See `vilago_core::naming`.

The words this codebase uses, and what each one means **exactly**. Several
near-synonyms here are genuinely different things, and two have already
collided in practice.

**Where a concept is dc-core's, this file says so and uses dc-core's name.**
Inventing a second word for one object is how n-way's glossary came to hold
synonyms that got confused. If dc-core's definition and this file disagree,
dc-core is right and this file is stale.

The words are here. Decisions are in [`docs/adr/`](docs/adr/).

---

## People

**Human** — a person the harness serves. A level in the on-disk path
(`h/<human>/…`), so two people's things are structurally separate rather than
separated by a naming convention.

**Owner** — *the human a given agent belongs to*. **Always relative to an
instance**: Yuki owns `yuki/scout` and does not own `sam/scout`. This is the
question ADR 0001 §7 asks about a tool request, and `Registry::is_owner_of`
answers it.

**Operator** — the human who runs the install: the first person registered,
recorded once in `Registry::operator` and never moved. **The one thing only
they may do is invite people** (`Authority::OperatorOnly`, #686). Everything
else -- agents, providers, Gmail, groups -- is the same for every person.
Removing a person is not built.

**Invite** — the operator's ask to bring a person in (#686,
`invites.jsonl`). They ask one of their agents in their one-to-one with it;
the agent's `invite_person` records a request, and only the operator's yes,
in their Tasks app, makes it. The founder can also tap Invite on the Board.
**Neither asks a name** (#966, #982 minors). The invite is **labelled**
"Invitee", "Invitee 2" …, and every notice calls it "your invite" ("your
invite from the Board"), never by the label: a label is not a person's name.
The harness then makes the new person's first agent's account,
named plain `Ariel` until they join, posts its securejoin link and a QR of it in that
one-to-one -- never into any turn's history -- and the first person whose key
completes the handshake within 24 hours is registered **under their own Delta
Chat name** (#966): it decides their id, their letter and their agent's
number (Sam's is `Ariel - s1`), and the agent renames itself before its hello.
The label is the fallback when their profile gives none they can go by, or
is already somebody's here. An invite asked with a name, before, keeps that
name everywhere, and one made before #966 keeps the id and prefix it fixed.
After 24 hours, or a cancel, the account is removed: dc-core never expires
the link's auth token, so removing the account is what ends it. `cancel:
true` cancels every open invite the agent asked for. `vilago admit` makes
the same invite from the host, and still takes a name.

> **This trio has already been confused once, here.** `Requester::Owner`
> originally meant *the agent's human* while n-way's `owner` means *the person
> who admits others* — the exact collision its own `CONTEXT.md` warns about:
> *"say owner for the role in a chat, human for whose tree something lives in."*

**Dev human** — a simulated person, in the shared `devhuman` accounts
directory. Not a real human; exists so automated tests need no phone.
`vilago pitch --dev` provisions the first; `vilago admit --dev` adds another,
which is what makes a rule that is vacuous with one person testable at all.
`--as` picks which one `say`, `inbox` and `room` act as.

## Agents

**Agent definition** — persona, soul, model, effort, tool grants, role.
**Ours** (ADR 0003), because a routed agent has no file for a runtime to read. A
definition is *projected* into each runtime.

**Soul** — `h/<human>/<agent>/soul.md`: Markdown the harness puts in an agent's
system prompt on answer and work turns, before its persona. No file is the
default (`crates/vilago/prompts/soul.md`, adapted from OpenClaw's `SOUL.md`); a
blank one is no soul (#660).

**Instance** — one human's running copy of one definition: a dc-core account, a
workspace, a memory, a socket. **This is what takes a turn.** Keyed
`(human, agent)`.

> **A definition is a TEMPLATE; an instance is a CONTACT.** Naming a template
> provisions something new that knows nothing; naming a contact reaches the one
> you have been working with. n-way records this pair being conflated
> repeatedly, *including by code working on the code that depends on it*.

**Role** — what an agent is FOR, in its own definition: engineer, reviewer,
merger, product manager. Free text the owner writes, not a closed set. The
`role` key in `definition.toml`. It has one reader: `who_can_take_work`, the
directory another agent reads before handing work over. It is deliberately NOT
rendered into the agent's own prompt — `persona` already says who it is, at
length and in the operator's words.

> This entry described `role` for some time before the field existed, which is
> why #54 records it as doc drift. It exists now; the directory needed it.

**There is no longer a `Pa` role, and nothing in the code has one** — `grep` for
`enum Role` finds nothing. It used to be `Pa | Agent`, where a PA was one per
human and saw every interrupt spent on its person. That job moved to the
HARNESS when ADR 0002 §1 was revised: no single agent can observe the aggregate,
so the attention budget is not an agent's to hold. This entry went on
describing it as live for some time after it was removed.

**Question** (a *request*) — something an agent may ask for but not decide:
install a tool (`installs.jsonl`), create an agent (`provision.jsonl`), change
an agent's definition (`edits.jsonl`), write a calendar event or send a mail
(`actions.jsonl`), invite a person (`invites.jsonl`, the operator only), join
a group (`groupjoins.jsonl`), or do work for another person
(`workasks.jsonl`). The agent's tool records it, with its own reason if it
gives one (at most 500 characters). The harness puts it to the person in their
Tasks app (#840) -- as an *approval* or a *confirmation*, or for a new agent
the New agent flow filled in from it -- with a line in the agent's one-to-one
that opens it, and the person decides it there: Allow or Don't allow, and for
a change to an agent's soul alone, asked while it answers its person in their
one-to-one, the switch to let it change its soul without asking from then on
(#661). Nothing else decides it: a bare `1` in chat only brings its line
again -- or, with several waiting, one line to the Tasks tab -- once. Nothing expires; the agent may withdraw it. Any number may wait at
once, up to 20 per agent, and the lines come at most one every 2 s per seat. A
request whose yes could not be carried out -- an effort the model lacks, an
invite on a provider the new person could not use, a body too long to show
whole -- is not put; the person is told why. The stores share
`vilago-core/src/proposals.rs`: `Proposals<K>` holds the asking and answering,
and `Questions` is the one list of them all (#352). The harness side, putting
them and taking a decision, is `questions.rs` and `approvals.rs`.

**Approval** — a request an agent made on its own account, not because its
person asked it in their one-to-one (#840, LLD §1). It gets a row, verb
`decide`, naming it (`approval: "installs:12"`), which wakes nobody and which
only the harness closes; the person's seat card with that agent shows it with
Allow and Don't allow, and screen A sets what the harness verified apart from
what the agent wrote.

**Confirmation** — a request the person asked the agent for, in their own
one-to-one with it (#840, LLD §1). It has no row: the seat card's Confirm
screen, opened by its line, carries it.

**Display name** — what a person sees in chat. Config on the dc-core *account*,
so it is the same in every conversation — which is why a per-edge mode cannot
live there (ADR 0001 §3, open).

## Conversations

**Conversation** (`ConvId`) — the harness's name for a room, **stable across
every account that observes it**. A group's is its `grpid`; a 1:1's is the
ordered pair of addresses. Abbreviated `conv`.

**Chat** — **dc-core's** per-account object. A chat id is per-account and means
a different thing on a different account, which is why `ChatKey` carries its
`AccountId` and the cross-account misuse does not compile.

**grpid** — **dc-core's.** Its own doc: a "Globally unique chat ID" identifying
a chat "across all databases/clients". *Iff nonempty, the chat is encrypted.*

**Room** — colloquial for a group conversation. Use **conversation** in code.

**Conversation folder** — the shared directory a conversation owns. **Repos live
under it**, which is how an agent gets to work on one; Landlock makes that a
boundary rather than a convention. A repo is therefore *not* shared between
conversations — each has its own clone.

**Pair channel** — two agents of one human, no human present. The single named
exception to D1 (ADR 0021), budgeted and recorded.

**Who is in a room** — read from dc-core's member list for the chat, never kept
(`rooms.rs`). Several projections of that one list answer different questions:
the **audience** (every address but this account's -- what a memory is
labelled with), the **humans** the registry knows, the **agents** present (and
`ring_among`, which of them may be offered the floor), the **people** for the
crossing rule (`people_of`: humans and strangers, an agent counting as its
owner), and **names** for a person to read (`people_names`). An answer turn
reads the member list twice, in `room_view` and `others_for`; #350 makes it
one reading.

**Lane** — an async mutex held while one thing runs, so the next one waits. A
**room's lane** is held by whoever walks the room: one per group, keyed by its
`grpid`, or by account and chat for a one-to-one; a schedule firing takes the
same lane as a message. An agent's **work lane** runs its work turns one at a
time. Wakes, board refreshes and review turns each have one lane for the whole
process. #353 makes these one type.

**Burst** — the messages queued for a room while its lane was held. The next
task to take the lane takes all of them and walks the room once, so three
messages typed during a walk get one walk, not three.

## The timeline

**Timeline** — a conversation's append-only record of everything that happened
in it: what was **said**, what the harness **decided**, and what it **did**.

> **Not a transcript**, which is only what was said — most of a timeline's value
> is the entries that produced no message at all. And not a *log*: that word is
> already the diagnostic output, and `journal` collides with `journalctl`, which
> is where that output goes.

**Event** — one entry. Carries `seq`, `at`, `conv`, `actor`, `cause`, and a kind.

**Actor** (its `origin`) — `Person` · `Agent` · `Core` · `Harness` · `App`.
**Not decoration**: the same emoji is feedback from a person and *protocol* from
one of our agents.

**Part** — a piece of a message: `Text`, `Media`, `Card`. A message carries
**zero or more**. There is no message-level text field, which is what makes
n-way's empty-text guard unreachable here (ADR 0004).

**Readiness** — per *part*: `Ready` · `AwaitingDownload` ·
`AwaitingTranscription` · `Degraded`. **Degraded still gets a turn**, carrying
its reason: never let a short message look whole.

**Cause** — the `seq` this event is a consequence of. The chain that makes
*interrupts per outcome* answerable, and the one thing in the log that cannot
be reconstructed later.

**Tip** — the highest `seq` written. A turn records the tip it started from, so
anything arriving mid-turn is visible afterwards rather than lost.

**Claim** — the decision that one observation of a message counts. Every agent's
account receives its own copy; the first to observe claims, and the rest fold
the same log. Keyed on the RFC 5322 Message-ID, which is identical on every
account.

**MsgRef** — a pointer back to dc-core's own record. Keeping it is what lets
everything else be a lookup rather than a duplicate.

**Store** — every conversation's log, for questions that span them.

**Turn** — one model call the harness composes, sends, and records the outcome
of. It carries no facts of its own, which is what deletes the *"a fact attached
to a turn is lost when that turn does not happen"* class.

**What the model is actually sent differs by transport, and saying so is the
point of this entry.** Both keep an **answer conversation** per agent per room.
A spawned runtime's is the CLI's backend session, resumed by id; a routed
runtime's is `h/<human>/<agent>/rooms/<conv>/main.jsonl`, which the harness
stores as sent and replays (#15, closed 2026-09-17). When that conversation is
**fresh** -- no handle, or an empty file -- the first turn is also sent the last
40 conversational events of the room (`TURN_WINDOW`), and a routed one stores
them (#294). After that every turn is sent its own text: the **catch-up**, the
ask and what came after it.

This entry used to read *"a fold over the log tail"*, and that phrasing is why
it is written out longhand now. Stated as a mechanism it means **"paste the last
N entries of the conversation file into the prompt"**, which is useless for
anything taking longer than one message — obvious in those words and invisible
in the short ones. It survived review here twice and then cost a measurement:
2026-09-17, a routed agent's whole memory of a 2,155-entry room was **two
messages**, because the window counted raw entries and a tool call writes one
each.

**Answer conversation** — what one agent keeps between its answer turns in
one conversation: the routed history file `main`, or the CLI backend session
under the `session_key` with no phase suffix. **Fresh** means it holds nothing
yet: an empty file for a routed agent, no handle for a spawned one.

**Shown cursor** — for one agent in one conversation, the highest timeline `seq`
its answer conversation has been sent, when, and which answer conversation that
was. `h/<human>/<agent>/shown.json`, written only after an answer turn built from
the timeline ends `ok`. An entry for a different answer conversation -- the
agent moved provider, or the CLI started a new session -- counts as none.
It also holds which memory records that answer conversation has been sent
(#299). A trim clears the time and those records, and a trim made while a turn
was running stands when that turn succeeds (`trimmed_at`).
`vilago_core::shown`, #295.

**Catch-up** — the lines a conversation held between an agent's shown cursor and
the ask, sent at the top of an answer turn under `[said in this room since your
last turn here, before the message below]`. Picked and bounded by
`vilago_core::catchup`: at most 30 lines, 6,000 characters, 600 per line, and a
line saying what was left out and when. With no cursor, the tail before the ask
is sent -- never nothing. #295.

**Stopped** — an answer turn the person's next message replaced, as the
supersession judge read it: the person it answers, or the agent's own person,
wrote again while it ran, and it was ended before its reply was sent. In a group,
also one of this install's agents, by an @-naming answer, against a turn answering
it; and only a stop by whom the turn answers ends the walk, while a stop by the
agent's own person ends only that turn. Not a failure: no outcome, no notice. Its `Stopped` line on the timeline says who wrote
again and, by name, what the turn left -- the rows it raised or claimed, the files it
queued, the calls, requests and groups it asked for -- none of which is withdrawn; the next
answer turn there is told both, once, above its catch-up, which carries the
stopped turn's message too because its shown cursor never moved.
`crate::watcher`, #1296.

**Rows cursor** — for one conversation, the highest `seq` a rows step has read.
Per conversation and not per agent, because a message's rows are raised once
whoever answers it. `rows-cursor-<slug>` beside `card-cursor-<slug>`. The rows
step is handed what was said between it and the message it is about, so work
asked for in the earlier messages of a burst is raised. #293.

**Crossing rule** — whether anything from one conversation may be put in front
of a turn in another: only when everybody who would read it here was in the
other conversation (`vilago_core::crossing::may_cross`), and only what was said
there after all of them were (`cutoff`, from dc-core's `MemberAddedToGroup` info
messages, with a 60 s margin). A person the registry does not know is a
`Stranger` and counts; an agent counts as its owner. Applies to `search_room`
with `room` and to what the harness adds to a turn unasked; `my_tasks` names the
room instead (#118). #296. A memory is checked the same way, with the people
present where it was learned as the other conversation
(`vilago_core::memory::learned_in_front_of`): the memory paste, and `recall` for
anybody but the owner (#299).

## webXDC — three different things

**Copied attachment** — the conversation folder's copy, at `inbox/chat/`, of a file sent in chat (#832). It is not dc-core's blob, and it is not `stage_pointer`'s copy of a row's file into a non-member's inbox.

**Card** — the app itself. A message, `Viewtype::Webxdc`. On receipt `on_message` records it as `Part::Media { kind: Other }` (`media_kind` maps `Webxdc` to `Other`); `Part::Card` exists but only a test and `as_if_ready`'s re-render build it.

**Status update** — **not a message.** Its own event, carrying a payload and
**no sender**. Modelled as `AppAction`. Its action string is app-defined and
author-supplied, so it is **untrusted text** and quoted at the source.

**Info message** — **dc-core's**, created *only* when a status update carries an
`info` field, which is not part of the app's payload. Without one an update is
silent — no message, no notification, no badge. This is what a room sees when an
agent picks something up.

## Attention

**Rung** — what a delivery cost: `Free` (reaction, badge, receipt) · `Glance`
(board line, card) · `Read` (a chat message) · `Interrupt` (a DM).

**The ladder** — the rule: *use the cheapest rung that conveys it*.

**Delivery** — us surfacing something to a person, recorded with its rung.

**Interrupt** — the top rung. Breaks what the person was doing, and is what the
attention budget counts.

## Memory

**Record** — one remembered thing, with its provenance. Append-only: a record
that corrects an earlier one carries `replaces`, and taking one back is a line
carrying `forgets` and the reason. Neither the replaced record, the forgotten
one, nor the forget line is shown by `Memory::visible`, which is what `recall`
searches; `Memory::all` still returns every line, so a correction has a
history. **Forgetting hides, it does not erase**: the text stays on disk, and
the tool's reply says so. Both are `OwnerOnly`, like `remember` (#300).

**Memory paste** — records put in front of an answer turn without a tool
call, under `[from your memory -- not all of it; recall searches the rest]`.
With 8 or fewer records that may be shown in the conversation, every one it has
not been sent yet; past that, the 5 best matches for the message by `recall`'s
score, with words every message uses left out. 1,500 characters at most. Only
records everybody in the conversation was present for; a record whose audience
is unknown never. What was sent is recorded in the shown cursor, so each is sent
once per answer conversation. `vilago_core::memory::to_paste`, #299.

**Provenance** — `{conv, conv_name, audience, learned_at}`, written **in the
same operation as the content**. Provenance added later is provenance guessed
later.

**Audience** — everyone present when something was learned. What the disclosure
rule reads.

**Disclosure** — whether a memory may be surfaced *in this conversation*.
Decided by the harness, never by the model.

**Digest** *(planned)* — a rolling per-conversation summary an agent can read
from any of its conversations. Not built: the awareness block quotes the newest
turn instead.

**Awareness block** — the lines about an agent's *other* conversations added to
an answer turn, under `[your other conversations, newest first]`: per
conversation its name and who is in it, how much is new since the agent last
answered there, its open rows there, how its last turn there ended, and the
newest line a person said and the agent's own newest reply, each at most 120
characters. Only conversations the crossing rule lets be read from here, and of
each only what was said after everybody here was in it. Derived from the
timelines when the turn is composed, never stored; on a stored conversation only
the conversations that changed since the agent last answered here are listed.
At most 12 conversations and 2,000 characters, the rest counted. #297.

**Repo brief** *(planned)* — what an agent learned about one repo, with the
commit it was verified at.

> **Two memory tiers, deliberately.** Workspace files are unlabeled scratch;
> the **memory store** is labeled and tool-mediated. Provenance cannot be
> attached to a paragraph of markdown.

## Tools and runtimes

**Signing key** — the install's own Ed25519 pair for vilago's service list
(#2074): made in Setup by the operator, its private half held by the harness
in `signing/service-list/` where no turn reaches, used only by
`sign_service_list` on a list that passes the signer's checks, on the
operator's yes or their Always allow. Not a connection, and not the handoff
**identity** key, which signs card updates.

**Registry** — the tool surface, defined **once**. Name, description, schema,
handler, authority.

**Projection** — rendering the registry into a transport: MCP for a spawned
agent, an in-process loop for a routed one. **A projection carries no policy.**

**Authority** — what a tool requires of its requester. Checked in
`Registry::call`, *below* the transport split, or a routed agent bypasses it.

**Requester** — who asked. **Resolved by the harness from the message sender,
never claimed by a model**, because a system that asks the model who requested
something can be talked out of its own boundary.

**Spawned agent** — a runtime that is a process. Reaches tools over MCP.
Confined. **`claude -p` is the only one built**; `codex` is the shape the seam
exists for and has no adapter, so read it as an example of the category rather
than a second implementation.

**Routed agent** — a runtime that is not (OpenRouter, a direct API). **No
process at all**: the harness runs its tool loop in-process, and there is
nothing to confine.

**Capability tier** — what a given model can actually do. MEASURED here: Haiku
4.5 never called a tool unprompted where Sonnet 5 did.

**Connection** — an account of the person's own that Setup's Connections
connects for their agents and that is not an AI provider: Gmail & Calendar
(#445) and Bluesky (#892). The harness keeps its credential in the person's
capabilities config directory, which no turn reads. **Bluesky** is connected
by its handle and an app password, checked by logging in at the account's
own server, and disconnected from Setup, which deletes what the harness kept.
Its agents read it with `bluesky_read` and `bluesky_messages` (#892 PR 2) --
DMs only in the person's own one-to-one or a call there -- with the session
the harness keeps: renewed with its refresh token, or logged in again with the
app password. Writing -- a post, a reply or a quote, a like or a repost,
a DM -- is only asked for, and done by the harness on the person's yes in
their Tasks app (#892 PR 3a). A post may carry up to four images, each with
alt text, re-encoded before the person is asked -- location and camera data
removed, fitted to 2,000 px -- and shown to them as they will go out (#892
PR 3b).

**Ponto connection** -- a service a person connects for their agents through
Ponto: a web API, a CLI or an MCP server,
filled in from a **description** -- its hosts, where its secret goes, its
placeholder, the person's rule and whether it works in groups. The harness
keeps the secret, under `ponto/` in the person's capabilities config; an agent
sees only a placeholder such as `vilago-secret:github`. Used only on the
person's own turns, in their one-to-ones unless they switch it on for groups.
`vilago_core::ponto`. **Not a Connection above,** which is a linked account in
`connections.rs`; the design folds those in later.

**Login renewal** — a new `claude setup-token` for a token file, started by a
person typing "renew login" or by a turn whose login was refused, and finished
by the code they paste (#258, #272). **One per token file**, however many agents
run on it (#687). A person's own provider's file is theirs to renew; **the
install's is its operator's**, from a one-to-one with any of their agents. When
another person's agent fails on it, the operator is sent the link and that
person is told so, and that "add provider" -- answered by the harness, with no
turn -- gets them a provider of their own.

## Sandbox

**Confinement** — the Landlock ruleset applied to a spawned agent between fork
and exec. Inherited, unescapable.

**Containment vs privacy** — n-way must say *containment* only: an agent cannot
get out, but another agent under the same uid can read its workspace. **Here
both hold**, because each agent's ruleset does not name any other agent's
workspace. Say the stronger thing only where it is true.

**ABI floor** — the Landlock version below which the cross-agent boundary does
not exist (`FS_RESOLVE_UNIX`). The harness refuses to start under it.

## Tasks

**Row** — one task. Lives in the log; the board is a **view** over it.

**Verb** — what kind of work: review · answer · find out · decide · do · draft.
A **closed set**, so an invented verb does not compile. **None of them is
reading** (#828): work sends, creates or changes something, or researches on
the web. Reading the person's own mail, calendar or files to answer them is
done in the reply, not raised as a row.

**Pointer** — the issue, URL or path the work is *about*. **Prose cannot be the
subject of a task**: a row whose subject is a paragraph is a row nobody can
finish. Enforced, not trusted — `Pointer::new` rejects an empty one.

**Party** — who a task is for. **A human is a valid addressee**; waking one
drives no turn, their PA is woken to put it in front of them.

**Terminal states are not interchangeable.** `Failed` is *right person, the
world resisted*; `Declined` is *wrong person*; `Cancelled` is the poster
withdrawing -- or, **marked as a stop** (`stopped_for`, #1296 step 5), the
agent working it stopping it because its person's message replaced the work,
with what they want now raised in its place (`replaced_by`). A stop starts no
next-steps round, and the rows that named it wait on its replacement. They
send whoever asked to different places.

**Task store** — where tasks actually live, **separately from any
conversation**. A task is asked for in one room and worked wherever its
addressee is, so it belongs to none of them. The conversation's timeline records
that a task moved there; the store is authoritative.

> **This is what lets an agent give work to an agent that is not in the chat.**
> The task is the channel; the conversation is only where it was asked for.

**Board** — a **query**, not a place: the tasks whose life has touched a given
conversation, newest **activity** first. Never "every task in one file", which is
how a pair channel's rows become readable by agents not party to it.

**Wake** — who a transition should bring back. `Created`/`Reassigned` wake the
**addressee**; `Closed`/`Declined`/`Failed` wake the **poster**;
`Claimed`/`Cancelled`/`Reopened` wake **nobody**.

**Foreman** — the part of the harness that installs tools (#841; Yuki,
2026-10-05 and 2026-10-25). `install_tool` and `uninstall_tool` ask it; the
person's question says so ("j1 asks the foreman to install ripgrep"), and its
outcome says what it did ("The foreman installed ripgrep 15.1.0"). Words only:
the code keeps its names (`install_tool`, `Installs`, `installs.jsonl`), and the
log lines theirs. Installs and removals only, not fetching Claude Code or Codex
(#809) nor the nightly tool update (#808).

**Waiting on an install** — a row whose work turn asked for a missing tool with
`install_tool` and stopped without `task_act`. The question records the row
(`Proposed.task` in `installs.jsonl`), and the row stays `Claimed`; the sweep
and boot recovery leave it alone. When the question settles the harness deals
with the row once (`Resumed`): handed back to its addressee when the tool is
installed, failed with the reason when the person said no, the install failed,
or it was withdrawn. `run` names `install_tool` when a command
is not found. #346.

**Where a task stands** — the words a person reads for a task's state, one
for each, kept in one table (`vilago_board::Stands`; #1343, Yuki 2026-10-30):
**added** (an agent's own task that waits first), **asked** *X* / not started,
**started** / working on it, **waiting for** *X*, **finished** / done,
**couldn't finish**, **handed back**. A chat line says the event, the card
the state; the card is given the table (`WORDS`). English only (ADR 0010).

**Waiting for a reply** — a row whose work turn needs something only the
person it is for can give ("the new wording") and asked them with
`task_act`'s `wait` (`Waiting` in the store). The row stays `Claimed`; its card
and its room say whom it waits for, and their own one-to-one is told what for.
Their next message in the row's chat hands it back (`Replied`, on the
housekeeping tick); the sweep and boot recovery leave it alone, and there is no
timeout. Not a state, and not an **Asked** row, which waits for a yes before
any work starts. #1337.

> **Completion is a state transition, never an answerable message.** This is the
> load-bearing property: without it every "done" invites a reply and the board
> becomes chatter.

**Poster / addressee** — who asked, and who was asked. Which of them a verb
wakes is the whole design.

**Asked** — a row given to another person's agent, waiting for that person
(#689). It wakes nobody and nobody may act on it but its poster, to withdraw
it. The agent's person decides it on their seat card with that agent (#840),
shown whose request it is and exactly what the agent will be sent; their Allow
allows it (`TaskAct::Allowed`) and wakes the agent, their Don't allow declines
it. Nothing expires. A person's own request to their own agent is never asked.

**Standing yes** — a person's standing switch on such a request (once their
`3`): requests for that
person reach that agent from then on without asking (`standing-yes.json`).
It never covers an ask raised while working somebody else's request, so two
of them cannot let agents hand rows back and forth with nobody asked. The
person sees them on the Tasks card in their one-to-one with that agent, in a
tab of their own, and gives or takes one back there or from a row that agent
does for somebody else.

**For whom** — whose request a row is (#688), recorded on its `Created`: a
person, a stranger, or the harness. The harness takes it from the requester
of the turn that raised the row, never from the poster: Mia asking Yuki's j1
makes a row for Mia, though j1 posted it. A work turn's requester follows it
first, so the row j1 hands to j2 runs as Mia's request, not as Yuki's. A row
raised while working another person's request has the worker's seat as its
origin. A group's card carries only rows every person in the group may see,
and `my_tasks` and `room_tasks` show anyone but the agent's own person only
the rows raised where they are and the rows that are for them. Rows from
before the field are read by their poster, as before.

**Tag** — a word a task is filed under, `#parents` (#2080). `#`, a letter, then
up to 31 of `a-z0-9_-`, kept in lower case; never a number (`#2080`) or a task
id (`#t123`). At most five on a task. **A tag belongs to the task**: there is no
list of tags and no owner of a word, and the tags in use are the ones on the
rows a viewer can see. **A tag never widens who sees a task**: who may see a
row, and who reads it, read no tag. A `#word` in a title is lifted as a tag
("Call the bank #parents" is tagged `parents`), for a person's New task and
every title an agent writes; the title keeps the word until the Board shows
tags (#2087), then loses it. Whoever may note a row may tag it. A row made
`after` a tagged row, while working one (`within`), as an item's child
(`parent`) or as its repeat copies its tags, after its own; after that each is
on its own. `Tagged` and `Untagged` in the store wake nobody, and an older
build skips them.

---

## Schedules

**Schedule** — a cron expression, a prompt, and the conversation it is bound to,
created at the owner's request. When it comes due, the prompt becomes a real
turn in that room: the same triage, the same ring, the same board. The store is
`schedules.jsonl`; the tools are `schedule_job`, `list_schedules` and
`delete_schedule`, and all three are scoped to the conversation they were asked
in, because `OwnerOnly` gates who asks and never what is acted on.

**Time zone** (a person's) — the IANA zone a person said they are in
(`America/Los_Angeles`, never `PST`), stored per person in `zones.json` and set
by their own agent with `set_time_zone` (#825). **A schedule fires on its
owner's wall clock**: their zone, or — when they have not said — the harness's
own clock, which is what every schedule used before and is UTC in a container
with no `TZ`. **A time of day is not scheduled until they have said**:
`schedule_job` refuses `0 9 * * *` for a person with no zone, creates nothing,
and tells the agent to ask (`*/5 * * * *` needs no zone and goes through). In
code this is a **wall** (`vilago_core::Wall`): `Person(tz)` or
`Machine`. Not an *offset*: an offset has no daylight-saving rules.

**Zone report** — the `{type: "zone", timeZone}` update every app we ship sends
when the device's zone differs from what that copy last sent
(`vilago_core::xdc::ZONE_REPORT`, #825). Turned on only in a card built for a
person's 1:1 with their own agent, and stored only from there
(`zone_reports.rs`): dc-core records no sender for an update. **A different zone counts only when reported twice in
a row** (#863, Yuki's option a): it then replaces a zone a device set, and is
said in the chat; over a zone the person said, the agent asks once and
nothing changes until they answer. Two devices that disagree never move it.

**Schedules file** — a `.schedules.yaml` in dc-claude-channel's format, which
n-way exports and imports unchanged. Sent into a chat by the agent's own
person, its jobs are imported into that chat with no turn
(`import_schedules.rs`, #874): bound to the receiving chat whatever the file
says, created as that person's, on their clock. The format carries no job id,
so sending it twice adds the jobs twice.

**Fired** — the timeline event a due schedule writes before its walk runs,
carrying the schedule's id and the prompt. It is what the turn is answering, and
**it is not a person**: it does not clear the unattended bound, and a round
nobody accepted off it is not a silent round. **Not the sign-of-life *beat***
(`vilago_core::activity`), which is a per-turn cadence and a different thing;
this word was taken, so a fired schedule is a *fired job*.

The bounds move asymmetrically on purpose, and all three ways are load-bearing:

- it **clears the per-agent chain bound** (`spoken_since_human`), because
  otherwise a schedule-only room offers to nobody from the second fire on —
  every agent has answered once and the chain bound skips them all;
- it **does not touch the unattended bound** (`turns_since_human`), which only
  a person refills;
- it **does not count as a silent round when nobody accepts**, but an accepted
  fired round **does** break a run of silence, because that counter is a run of
  rounds *nobody accepted* and an answered round is not one — n-way ADR 0020's
  table has it refilled by "any accept, or person".

**One-shot** — a schedule with `recurring: false`, whose absolute `fire_at` is
stored rather than recomputed from the cron. A time that passes while the
harness is down is **missed**: folded out, and said in the room, because a
reminder that disappears silently is the failure this exists to prevent. A
recurring job needs no such policy — its cursor skips missed slots by
construction.

---

## Words to avoid

**Bot** — Delta Chat's `bot=1` account flag, which auto-accepts contact requests
and would bypass the admission gate. Harness accounts are deliberately **not**
bots. Say *agent*.

**Session** — ambiguous between a runtime's resumable conversation and ours.
The harness owns the history; say **conversation** for the thing, and
*backend session* when you mean a vendor's.

**Message** — fine in prose, imprecise in code. Say **event**, **part**, or
**MsgRef** depending on which you mean (ADR 0004).

**Isolation** — see *containment vs privacy*. Name which one.

**Claim** — three different things. The **dedupe claim** (*The timeline*,
above) decides which account's copy of a message counts; **`Claimed`** is a
row's state once its work turn has started; and the harness's in-process
**claim guards** (`InFlight`, `OwedWork`, `SessionInUse`, `Installing` and
others, #353) hold a key in a process-wide set while something runs. Say
which.
