//! **The types a turn is made of** (#685): what kind of turn it is (`Phase`),
//! everything one turn is given (`Turn`), who it is for (`Who`), which chat
//! it answers (`ThisChat`) and what came since it last answered (`Since`).
//! They were in `turn.rs`, `reading.rs`, `turn_spawned.rs` and `prompt.rs`,
//! so a module that needed one type imported the module that runs turns.

use crate::rooms::InRoom;
use std::path::Path;
use vilago_core::ConvId;
use vilago_core::InstanceKey;
use vilago_tools::Registry;
use vilago_tools::Requester;

/// A turn does ONE of three things, and is told, tooled and remembered
/// differently for each.
///
/// The split exists because a turn asked to do two things does one of them.
/// MEASURED on the live rig: told to answer AND to put its work on the board,
/// an agent wrote "I'm taking it on" and called no tool -- so no row, no work
/// turn, and a promise the board did not reflect. It complied with the prose
/// and skipped the mechanism, which is what a single instruction with two
/// verbs in it buys.
#[derive(Clone, PartialEq)]
pub(crate) enum Phase {
    /// **Is this yours?** Its text is read for nothing but a pass, and it
    /// produces nothing else: the rows come after the reply (#278). Cheap, so
    /// a pass costs a small call rather than a whole answer -- which is what
    /// makes the ring walk faster, not slower, for having one more call in it.
    Triage {
        /// True when nobody else could take this -- a one-to-one, where the
        /// agent is the only one there. It removes the pass condition that
        /// cannot be true, and an agent that passes anyway leaves the person
        /// with silence and no one to fall through to.
        alone: bool,
        /// True for the round's FIRST candidate, which is additionally asked to
        /// say what KIND of message this is -- see [`EVERYONE_TOKEN`]. Only the
        /// first: once it has answered, the rest of the round knows.
        opening: bool,
        /// Who has already answered, when the opening triage established that
        /// this round has ONE answer in it. None on a round that asks everyone,
        /// and None before anybody has answered -- see [`already_answered`].
        answered: Option<String>,
    },
    /// **The reply the room sees.** It cannot assign: a message's work goes on
    /// the board after the reply, in one step (`raise_the_rows`), so it is told
    /// to say it will do the work rather than do it here or refuse it.
    Answer,
    /// **The note derived when a call ends** (ADR 0008 §1). A turn nobody
    /// addressed, like the scheduled turn [`Turn::prompt`] describes.
    ///
    /// Its own phase for the session key. `Answer` shares a session with the
    /// agent's ordinary conversation, so deriving a note there would append
    /// the note request and its output to the conversation the agent resumes
    /// on its next real turn -- it would read its own summary back as
    /// something that was said in the room, which is the class of bug
    /// `history_for` exists to prevent.
    Note,
    /// **What is worth keeping from a conversation that has gone quiet**
    /// (#302). A call of its own, handed what was said, with no tools: its
    /// answer is written by the harness to `captured.jsonl`, shadowed. Its
    /// own phase for the session key, for the reason `Note` has one.
    Capture,
    /// **The rows a call produced** (ADR 0008 §4). A second turn, after the
    /// note, and not the same one.
    ///
    /// §4 is measured, not stylistic: "an agent told to answer *and* to assign
    /// wrote 'I'm taking it on' and called nothing. A turn asked to do two
    /// things does one of them." So the note turn writes prose and this one
    /// calls `assign_task`, and neither is asked for the other's job.
    Rows,
    /// **One row**, outside the ring. Reports by moving the row, never by
    /// speaking.
    Work {
        task: vilago_core::TaskId,
        /// True when this turn was HANDED to the agent by another agent rather
        /// than taken in its own triage. See [`Phase::registry`].
        handed_on: bool,
        /// How many times this row has changed hands since a person touched
        /// it, from [`vilago_core::handoffs_since_a_person`].
        ///
        /// **Read here rather than in `registry`** so that function stays pure
        /// and testable: the store is open where the phase is built, and is
        /// not where the tool list is decided.
        hops: usize,
        /// **What its row is** (#1296, step 5): whom it is for, its title
        /// and whose words those are, and its room's name, read where
        /// `work::work_turn` builds the turn from the row. Entered with it
        /// (`stops::register`), for its person's next message to be told
        /// what runs for them. `None` for a turn a test builds.
        about: Option<std::sync::Arc<crate::stops::WorkAbout>>,
    },
    /// **Is a next step yours?** (#884 PR 2) Asked of each agent a round
    /// reaches when a row ends, one after another. Triage's costs: a short
    /// ceiling, no shell, no history, no soul, and `room_tasks` alone, to see
    /// the board. Its reply is `PASS` or one line (`prompt::read_check`).
    Check,
    /// **The step an agent said it will take** (#884 PR 2): one turn on the
    /// board with a work turn's tools, queued on its own lane for the room.
    /// Not a row, so nothing ends and no round starts from it. A row raised
    /// in it records `follows`, the ends its round carried.
    NextStep { follows: Vec<vilago_core::TaskId> },
    /// **Setup's job of working out a connection** (#1808): one turn of the
    /// person's first agent, from a link they pasted in Setup, in the
    /// background. Its tools are `read_page` and `draft_connection` alone
    /// ([`Registry::connect_job`]), it keeps no history and says nothing in
    /// any chat, and it ends with one outcome, which the harness keeps
    /// (`ponto_connect`). The job's link and budget are found by its turn's
    /// id there, so the phase carries none of them. **`search`** for one
    /// started from a search, not a link (#1829): its tools are
    /// [`Registry::connect_search_job`]'s, `web_search` too.
    Connect { search: bool },
    /// **A quiet job's run** (#1933, step 2): one turn of the job's own
    /// agent, off the room's lane, with no walk, triage, chorus or rows. Its
    /// reply is never posted: the harness keeps it as the job's note for its
    /// next run. It tells its person only through `job_speaks`, which it
    /// alone has ([`Registry::quiet_run`]); what writes the chat, the board
    /// or the room is refused it. A fresh session each run, which keeps no
    /// history, so it neither resumes the chat's nor adds to it. Its job and
    /// what it said are found by its turn's id (`quiet::run_of_turn`).
    Quiet,
}

impl Phase {
    /// The row a work turn is on (#346); `None` for every other phase.
    pub(crate) fn task(&self) -> Option<&vilago_core::TaskId> {
        match self {
            Self::Work { task, .. } => Some(task),
            _ => None,
        }
    }

    /// The ends a next step follows (#884 PR 2); empty for every other phase.
    pub(crate) fn follows(&self) -> &[vilago_core::TaskId] {
        match self {
            Self::NextStep { follows } => follows,
            _ => &[],
        }
    }

    /// **How long this job may take before the harness stops waiting.**
    ///
    /// A turn had no wall-clock bound at all. The routed adapter times out ONE
    /// HTTP request at 300s, but a turn may make `TOOL_BUDGET` of them, so its
    /// worst case was over an hour; the spawned transport had no bound of any
    /// kind. And the room lane is held for the whole walk, so a single slow
    /// provider stopped everything in that room -- another person's message,
    /// a task moving, all of it -- with no way to say why, because the thing
    /// that would say so is the thing that is stuck.
    ///
    /// MEASURED: j1 sat in one generation for over four minutes while three
    /// other agents had already answered, and nothing in the harness could tell
    /// that apart from a hang.
    ///
    /// Per phase, because the jobs are not alike. Triage answers one question
    /// with two tools and should be quick; an answer may think; work may
    /// legitimately grind. A ceiling that suited the slowest would not bound
    /// the fastest at all.
    /// What this phase is called in the log.
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::Triage { .. } => "triage",
            Self::Answer => "answer",
            Self::Work { .. } => "work",
            Self::Note => "note",
            Self::Capture => "capture",
            Self::Rows => "rows",
            Self::Check => "check",
            Self::NextStep { .. } => "next_step",
            Self::Connect { .. } => "connect",
            Self::Quiet => "quiet",
        }
    }

    /// How long this job may take before the harness stops waiting.
    ///
    /// **An answer is 30 minutes and work is 3 hours** (Yuki, 2026-10-06,
    /// #862; they were 5 minutes and an hour). The cost, accepted: a walk
    /// holds its room's lane for its answer turns, so a stuck answer now holds
    /// that room up to half an hour where it was five minutes; and work rows
    /// queue per agent and room, so a small one can wait up to 3 hours behind
    /// a long one (#838). `HELD_FOR_AT_MOST` still releases a row held behind
    /// another on the same file after 10 minutes, which was already shorter
    /// than the hour -- tracked on #862; a row named in `after` holds until it
    /// ends (#884).
    ///
    /// **Work was an hour** (owner, 2026-09-18). It was 900s, and a build that
    /// is going fine can exceed that: MEASURED on the live rig the same day,
    /// j1 took 473s and then 547s on two ordinary rows, so the old ceiling was
    /// under two of those. A bound a succeeding turn reaches is not a bound on
    /// failure.
    ///
    /// This is a WALL CLOCK stop, and it is not the thing that catches a dead
    /// connection -- `SILENCE_BEFORE_GIVING_UP` does that, on the routed path,
    /// by resetting on every streamed chunk. The two are separate on purpose:
    /// a generation that streams for an hour is fine and a connection quiet
    /// for ninety seconds is not, and a total timeout cannot tell them apart.
    pub(crate) fn ceiling(&self) -> std::time::Duration {
        std::time::Duration::from_secs(match self {
            Self::Triage { .. } | Self::Check => 90,
            Self::Answer => 30 * 60,
            Self::Work { .. } | Self::NextStep { .. } => 3 * 60 * 60,
            // **Longer than an answer, because a spawned CLI has to start.**
            // Nothing waits on this: the call is over and the caller has hung
            // up, so the only cost of being generous is a process that lingers.
            // Losing the note to a timeout costs the record of the call.
            Self::Note | Self::Rows | Self::Capture => 600,
            // **Ten minutes for at most ten pages** (#1808): nobody waits on
            // it in a chat, and its card says it's looking until it ends.
            Self::Connect { .. } => 600,
            // **Ten minutes** (#1933): a quiet job runs at most that often
            // (`vilago_core::QUIET_FLOOR_SECS`), so a run never overlaps the
            // next, and nobody waits on it.
            Self::Quiet => vilago_core::QUIET_FLOOR_SECS,
        })
    }

    /// **Whether a turn of this phase reads the agent's other conversations**
    /// ([`InRoom::others`] and [`InRoom::here`]): when its tools include
    /// `search_room` or `recall`, which take them. The memory paste and the
    /// awareness block also take them, and are on answer turns, which have
    /// both tools. Read from [`Phase::registry`] rather than listed, so the
    /// two cannot disagree. The reading walks every chat the agent is in
    /// (#362), which is why triage, on every walked message, does not.
    pub(crate) fn reads_other_rooms(&self) -> bool {
        let names = self.registry().names();
        names.contains(&"search_room") || names.contains(&"recall")
    }

    /// The tools this job needs, and none of the others.
    ///
    /// Narrowing is the only lever here that does not depend on the model
    /// following instructions: a triage call offered `remember` can spend its
    /// turn remembering instead of deciding.
    pub(crate) fn registry(&self) -> Registry {
        match self {
            // **Deciding, not assigning** (#278). `room_tasks` so it can see
            // what somebody is already on -- "work already on the board" is
            // one of the reasons the pass rule gives to speak up. Nothing that
            // writes: a message's rows come from `raise_the_rows`, after the
            // reply, and nowhere else.
            Self::Triage { .. } => Registry::standard().only(&["room_tasks"]),
            // Everything but assigning work to somebody else: the rows step after
            // the reply does that, and a second place to do it is a duplicate row
            // for one piece of work. **Work it takes on itself it raises here,
            // with `take_on`** (#505): leaving that to the rows step left "on it"
            // with no row whenever that step raised nothing.
            //
            // **And nothing to read the roster with either.** The directory is
            // only actionable where assigning is; offered without it, it costs
            // prompt and tells an agent about colleagues it cannot hand
            // anything to (#54).
            Self::Answer => Registry::standard().without(&["assign_task", "who_can_take_work"]),
            // **Nothing at all.** ADR 0008: "No tools, and no rows" -- rows are
            // step 3 and they are `assign_task` calls handed rows that already
            // exist, never prose parsed back out of a note.
            //
            // This is what makes the prompt's "you have no tools" TRUE rather
            // than merely asserted, on every provider: a routed turn builds its
            // surface from this, and a spawned one reaches the same registry
            // over MCP, so an empty registry is an empty tool list in both. The
            // first version told a spawned agent it had no tools while its MCP
            // socket still offered the full set.
            Self::Note => Registry::standard().only(&[]),
            // **Nothing, for the note's reason.** Its answer is data the
            // harness writes; a tool call would be a second way to write it.
            Self::Capture => Registry::standard().only(&[]),
            // **`assign_task` and nothing else.** ADR 0008 §4: action items are
            // tool calls, never parsed prose, and the harness does not read
            // this turn's text for work. Narrow for the reason every phase is
            // narrow -- a turn offered more spends its budget on the more.
            Self::Rows => Registry::standard().only(&["assign_task", "who_can_take_work"]),
            // **A check reads the board and writes nothing** (#884 PR 2):
            // triage's one tool. What it will do waits for its own turn.
            Self::Check => Registry::standard().only(&["room_tasks"]),
            // **A next step is a work turn's tools, at no hop ceiling**: it is
            // not a hand-off, and its own ceiling is the chain's
            // (`NEXT_STEPS_BEFORE_A_PERSON`).
            Self::NextStep { .. } => {
                Registry::standard().without(&["create_group", "change_icon", "invite_person"])
            }
            // **Setup's job: the pasted site's pages, and its one outcome**
            // (#1808). No chat, memory, files or other connection. **A
            // search's, the web's results first** (#1829).
            Self::Connect { search: false } => Registry::connect_job(),
            Self::Connect { search: true } => Registry::connect_search_job(),
            // **A quiet run: the answer's tools, and `job_speaks`** (#1933).
            // The writers stay listed and are refused there, with why.
            Self::Quiet => Registry::quiet_run(),
            // **A handoff chain is BOUNDED, not forbidden** (#229). A work
            // turn delivers wakes and a wake starts a work turn, so agents
            // handing a row back and forth is a runaway if nothing counts it.
            //
            // This used to take `assign_task` away from any turn that was
            // itself handed on -- one hop, full stop. That bound was cheap and
            // it cost the second half of every loop: a reviewer could read a
            // change and had no way to send it back to whoever wrote it, so a
            // person had to carry the findings by hand at every bounce.
            //
            // The ring never forbade agent-to-agent chains either. It counts
            // them (`Rotation::spoken_since_human`) and stops once everyone has
            // had a say, resetting when a person speaks. This is that, for the
            // board: `hops` is how many times this row has changed hands since
            // a person touched it, and the tool goes away at the ceiling rather
            // than at one.
            //
            // **A turn at the ceiling is told so** -- see `work_text`. An
            // absent tool with no explanation is how j1 reported `assign_task`
            // as "disconnected" when it was withheld by design.
            Self::Work {
                handed_on: true,
                hops,
                ..
            } if *hops >= vilago_core::HANDOFFS_BEFORE_A_PERSON => Registry::standard().without(&[
                "assign_task",
                "who_can_take_work",
                "create_group",
                "change_icon",
                "invite_person",
            ]),
            // **No `create_group`, no `change_icon` and no `invite_person`**
            // (#644, #645, #686): a row the person's own agent posted counts
            // as their ask (`requester_for_row`), so offered here any of them
            // could act with no person asking. All three are answer-turn
            // tools.
            Self::Work { .. } => {
                Registry::standard().without(&["create_group", "change_icon", "invite_person"])
            }
        }
    }

    /// **The tools a turn of this phase is offered** (#2191): its registry,
    /// less what needs its person present when a scheduled job started the
    /// turn. A quiet run keeps them listed: it is refused them with the
    /// reason ([`Registry::quiet_run`]).
    pub(crate) fn registry_for(&self, unattended: bool) -> Registry {
        let tools = self.registry();
        if unattended && !matches!(self, Self::Quiet) {
            tools.withholding_in_person_tools()
        } else {
            tools
        }
    }

    /// The conversation file this phase reads and appends to, **or `None` for a
    /// phase that keeps none.**
    ///
    /// A filename rather than a key, so it has to be safe as a path segment and
    /// stable across restarts.
    ///
    /// **Triage keeps no conversation, and this is not the same split as
    /// [`session_suffix`](Self::session_suffix).** A triage turn is a
    /// per-message classification, self-contained by construction: `turn_text`
    /// puts the ask, what the room has said since, and the entire rule in the
    /// message itself. Storing that and replaying it does two kinds of harm.
    ///
    /// MEASURED 2026-09-17: the fixed rule text is 4,782 characters -- roughly
    /// 1,200 tokens -- and it is in EVERY triage prompt. Stored, a hundred
    /// messages in one room leave that agent replaying ~120,000 tokens of
    /// duplicate copies of its own instructions before deciding anything, and
    /// it never stops growing until the wall, after which it lives at the wall.
    ///
    /// And the worse half: `docs/feature-map.md` carries *"a recorded refusal
    /// must not teach a permanent lesson -- observed here: an agent read its
    /// own past refusal and declined a call it was now allowed"*. Triage is the
    /// phase whose usual answer is PASS. A stored triage conversation shows an
    /// agent fifty examples of itself passing immediately before asking whether
    /// to pass, which is few-shot prompting for silence -- and the room going
    /// quiet is not a symptom anything in the log explains.
    ///
    /// The measurement this whole file exists for -- an agent whose entire
    /// memory of a 2,155-entry room was two messages -- was a WORK turn losing
    /// its own tool calls. Triage was never the thing that was broken.
    ///
    /// `Option` rather than a caller-side match, so "triage has none" is
    /// something the type says once instead of something every call site has to
    /// remember.
    pub(crate) fn history_name(&self) -> Option<&'static str> {
        match self {
            Self::Triage { .. } => None,
            // **The note reads and writes no history.** Its input is the
            // transcript it is handed. Giving it `main` would put the note
            // request and the note itself into the conversation the agent
            // resumes next turn, so it would read its own summary back as
            // something said in the room.
            Self::Note | Self::Rows | Self::Capture => None,
            // **A check is self-contained, as triage is, and a next step's
            // prompt carries its round** (#884 PR 2): neither reads or writes
            // the agent's conversation.
            Self::Check | Self::NextStep { .. } => None,
            // **Setup's job reads and writes none** (#1808): it's the
            // harness's own, about a link, not a conversation.
            Self::Connect { .. } => None,
            // **A quiet run reads and writes none** (#1933): its prompt
            // carries its last note, and its runs are kept with the job.
            Self::Quiet => None,
            Self::Answer | Self::Work { .. } => Some("main"),
        }
    }

    /// The built-in tools a spawned CLI may have this phase, as `--tools`
    /// takes them, or `None` to leave its own default alone.
    ///
    /// **`registry` governs one surface and this governs the other** (#227).
    /// A spawned agent's `Bash`, `Read`, `Write` and `Edit` are not MCP tools:
    /// they are not in `Registry::standard()`, they never pass through
    /// `Registry::call`, and until this existed no phase could take them away.
    ///
    /// MEASURED 2026-09-21 from j1's own transcripts: a TRIAGE turn -- whose
    /// whole job is "is this mine?" under a 90-second ceiling -- reached
    /// exactly the three MCP tools `Triage` allows, and also ran `Bash` thirty
    /// times and wrote a 7KB file through a heredoc. The narrowing was working
    /// and governing half the surface.
    ///
    /// It also cost something. j1's triage session wrote a file into the shared
    /// workspace; its ANSWER session, which is a different CLI session by
    /// design, then found a file it had no memory of writing and reported it to
    /// its person as unexplained. Nothing was wrong with the agent -- a phase
    /// did work it is not supposed to be able to do.
    ///
    /// **`--allowedTools` is not this flag.** That one is inert under
    /// `bypassPermissions`, which is the mode the harness spawns with, and
    /// `definition.rs` records it -- which is why the grant moved to the
    /// registry in the first place. `--tools` is a different lever: it sets
    /// which built-in tools EXIST. MEASURED 2026-09-22 on claude 2.1.278,
    /// reading the `system`/`init` line's own tool list under
    /// `--permission-mode bypassPermissions`: no flag gives 26 built-in tools,
    /// `--tools ""` gives 0, and `--tools Read` gives exactly `Read`. An MCP
    /// tool attached over `--mcp-config` survives all three, so an empty
    /// built-in set is not an empty tool list -- triage keeps its three.
    pub(crate) fn native_tools(&self) -> Option<&'static str> {
        match self {
            // Its three MCP tools and nothing else. It decides one thing and
            // has ninety seconds to do it.
            Self::Triage { .. } | Self::Check => Some(""),
            // ADR 0008: "No tools, and no rows." This is what makes the
            // prompt's "you have no tools" true for a spawned agent as well as
            // a routed one -- `Self::Note => Registry::standard().only(&[])`
            // was only ever half of it. The input is the transcript it is
            // handed, so there is nothing to read and nothing to run.
            Self::Note | Self::Capture => Some(""),
            // `assign_task` over MCP is the whole job: ADR 0008 §4 says action
            // items are tool calls and never prose parsed back out.
            Self::Rows => Some(""),
            // **Setup's job: no shell, no files, no web of its own** (#1808).
            // Its pages come through `read_page`, on the pasted site only.
            Self::Connect { .. } => Some(""),
            // **Left alone, deliberately.** An answer turn legitimately reads
            // a file to answer about it, and a work turn is the phase whose
            // job IS running things. Narrowing either is a product decision
            // with no measurement behind it, and this issue has one only for
            // the phases above.
            // **A quiet run checks as an answer would** (#1933): the page,
            // the shell, the web.
            Self::Answer | Self::Work { .. } | Self::NextStep { .. } | Self::Quiet => None,
        }
    }

    /// **Whether this phase's turn can run a program** (#1110 LLD §4.2): with
    /// the CLI's own tools, a shell among them, or with `run`. Any program
    /// can reach the agent-browser daemons in the agent's workspace, so only
    /// these count for the only-turn rule.
    pub(crate) fn can_run_programs(&self) -> bool {
        // No wildcard (the final review of 2b-1, I2): a phase added later is
        // decided here, or doesn't compile.
        match self {
            Self::Answer | Self::Work { .. } | Self::NextStep { .. } | Self::Quiet => true,
            Self::Triage { .. }
            | Self::Note
            | Self::Capture
            | Self::Rows
            | Self::Check
            | Self::Connect { .. } => false,
        }
    }

    /// [`Self::native_tools`], **on a turn with a ring note's reduced grant**
    /// (#1023, Yuki 2026-10-18) **or an envoy's** (#971 PR 3a). A phase that
    /// keeps the CLI's own set keeps:
    /// - on a ring note, only its file tools -- no shell, no web;
    /// - for an envoy, the web and file tools its sandbox keeps to this
    ///   chat's notes -- no shell;
    /// - for an envoy on a ring note, what both allow: nothing.
    pub(crate) fn native_tools_for(&self, reduced: bool, envoy: bool) -> Option<&'static str> {
        match (self.native_tools(), reduced, envoy) {
            (Some(kept), _, _) => Some(kept),
            (None, true, true) => Some(""),
            (None, true, false) => Some("Read,Write,Edit,Glob,Grep"),
            // The web, and file tools its sandbox keeps to this chat's notes
            // (#971 PR 3c).
            (None, false, true) => Some("WebSearch,WebFetch,Read,Write,Edit,Glob,Grep"),
            (None, false, false) => None,
        }
    }

    /// [`Self::native_tools_for`], **in a group with a visitor** (#971 R3,
    /// Yuki 2026-10-23): no shell and no files -- the web alone from a phase
    /// that kept every tool, nothing on a ring note's. An envoy's are as
    /// they are: its file tools reach only this chat's notes.
    pub(crate) fn native_tools_with(
        &self,
        reduced: bool,
        envoy: bool,
        visitor: bool,
    ) -> Option<&'static str> {
        if !visitor || envoy {
            return self.native_tools_for(reduced, envoy);
        }
        match (self.native_tools(), reduced) {
            (Some(kept), _) => Some(kept),
            (None, true) => Some(""),
            (None, false) => Some("WebSearch,WebFetch"),
        }
    }

    /// Which stored conversation this phase continues.
    ///
    /// **Two, not three: triage has its own, and working shares answering's.**
    /// (owner, 2026-09-17)
    ///
    /// Triage is a different kind of thinking -- short, repetitive "is this
    /// mine?" decisions -- and letting it accumulate into the prompt of a turn
    /// doing actual work is paying for noise on every call.
    ///
    /// Answering and working are ONE piece of thought that the harness splits
    /// for latency: the reply goes out so the room is not held while the work
    /// runs (MEASURED: reply at 16s, work finished at 85s). Splitting the
    /// thought is necessary; splitting its memory is not, and a work turn that
    /// starts from nothing is one that re-derives what it just said.
    ///
    /// Work used to key per ROW -- `|task:<id>` -- so every row began with no
    /// memory of any other. That also grew `sessions.json` by one entry per
    /// task for ever; the entries already there are harmless and are left
    /// alone.
    ///
    /// **Working no longer shares answering's session, as of #239.**
    ///
    /// It used to, and the argument for it was that answering and working are
    /// one piece of thought the harness splits for latency, so splitting the
    /// thought is necessary and splitting its memory is not. That argument was
    /// sound and the mechanism did not deliver it.
    ///
    /// The comment here also claimed sharing was SAFE, because a turn marks
    /// its agent in flight for its whole length so the two cannot run at once.
    /// That was false. `in_flight` is advisory -- its own doc says it is read
    /// when the ring plans, so a walk does not spend a turn on an agent
    /// already mid-turn in another room. It steers the ring; it does not
    /// serialise an agent's work lane against a room lane, and those are
    /// different locks.
    ///
    /// **What sharing actually cost, MEASURED 2026-09-22 on claude 2.1.278.**
    /// One session, then two `--resume` of the same id started together. Both
    /// answered. Both wrote into the one transcript, and both new user entries
    /// carried the SAME `parentUuid` -- the conversation forks. A third turn
    /// resumed afterwards, asked which of the two words it had been given,
    /// answered with one and had no knowledge of the other.
    ///
    /// So the loser's turn was not corrupted, it was DROPPED: the work
    /// happened and the agent's own conversation never contained it. That is
    /// #231's symptom -- an agent that denies doing work it did -- by a second
    /// route. Sharing was not buying continuity; it was buying a coin flip
    /// over which half of the history survived, and paying the full price of
    /// sharing for it.
    ///
    /// **The alternative that was rejected**, so nobody re-proposes it:
    /// serialising the two phases. An answer turn would then wait behind a
    /// work turn's ceiling (an hour then, 3 hours since #862), so a person could wait that long for a
    /// reply because their agent is compiling. That failure is worse and it is
    /// user-visible.
    ///
    /// **What a work turn loses, said plainly.** It no longer starts from the
    /// answer turn's own reasoning and tool calls. It is seeded instead by
    /// `Ask::history` on its first turn, which is the room's recent
    /// conversation -- the same seed every other new session gets. That is a
    /// real loss, and it is the point: it is predictable, in one direction,
    /// and fixable by deciding what a work turn should be handed. A forked
    /// transcript is none of those things and cannot be reasoned about from
    /// inside the agent.
    ///
    /// **Every row still shares this one session**, which
    /// `two_rows_are_not_two_conversations` pins. Keying per row was the older
    /// mistake -- every row beginning with no memory of any other work the
    /// agent had done.
    ///
    /// **Only the spawned side changes.** `History::path_for` keys the
    /// harness-kept conversation by `history_name`, which is still `main` for
    /// both, so a routed agent's work turn continues to read the answer turn's
    /// history. The fork this fixes is the CLI's `--resume`; a routed
    /// `History` appends and interleaves rather than forking, which is a
    /// different question. It does mean the two providers now hand a work turn
    /// different context, which is worth settling rather than leaving.
    pub(crate) fn session_suffix(&self) -> String {
        match self {
            Self::Triage { .. } => "|triage".into(),
            Self::Note => "|note".into(),
            Self::Capture => "|capture".into(),
            Self::Rows => "|rows".into(),
            // **Its own, so a check is never read back into the agent's
            // conversation** (#884 PR 2), as with `Note` and `Capture`.
            Self::Check => "|check".into(),
            // **Its own, not `|work`**: no two phases share a session (#239).
            Self::NextStep { .. } => "|next".into(),
            // **Its own** (#1808), so a job is never read back into the
            // agent's conversation.
            Self::Connect { .. } => "|connect".into(),
            // **Its own** (#1933), and never resumed: every run starts in a
            // throwaway config (`spawn_place`).
            Self::Quiet => "|quiet".into(),
            Self::Answer => String::new(),
            // **Its own, since #239.** See the doc above: sharing did not
            // deliver the continuity it was for.
            Self::Work { .. } => "|work".into(),
        }
    }
}

/// Spawns the agent, confined, with its own MCP socket, and returns its reply.
/// Everything one turn needs. A struct rather than eight parameters, because
/// the next thing to add — a model override, a tool subset, a deadline — would
/// make the positional form unreadable and easy to transpose.
pub(crate) struct Turn<'a> {
    pub(crate) home: &'a Path,
    pub(crate) key: &'a InstanceKey,
    pub(crate) conv: &'a ConvId,
    pub(crate) conv_name: &'a str,
    /// **What turn this is.** Two tool calls in one turn share it and a later
    /// turn does not; a proposal records it. The token is the triggering
    /// message's id when a message started the turn. See
    /// [`vilago_core::TurnId`].
    pub(crate) turn: vilago_core::TurnId,
    pub(crate) requester: Requester,
    /// **Nobody present asked for this turn** (#915): a job that fired as the
    /// owner, or work it handed on. See `ToolCtx::unattended`.
    pub(crate) unattended: bool,
    pub(crate) tail: &'a [vilago_core::Event],
    /// **What this turn knows about its room**, from [`InRoom::read`] (#349).
    pub(crate) room: InRoom,
    /// True when the ring offered this to an agent it was NOT addressed to, so
    /// the turn text can spell out how to decline. An ADDRESSED offer carries
    /// no such reminder: the message named this agent, and telling it that it
    /// may pass would push exactly the wrong way.
    pub(crate) offer: bool,
    /// What to answer, when the HARNESS started this turn rather than a message.
    ///
    /// Every turn until now has been a reply to something someone said, so the
    /// text was always derivable from the room. A newly created agent has
    /// nothing to reply to, and waiting for someone to speak first would mean
    /// it appears in a room silently and stays there.
    ///
    /// This is the seam a scheduled turn and the observer will need too — both
    /// are turns nobody addressed.
    pub(crate) prompt: Option<String>,
    /// **Which of the three jobs this turn is.** See [`Phase`].
    pub(crate) phase: Phase,
    /// This turn's sign of life, so a tool call can record what the turn is
    /// doing. Shared with the beat that shows it -- see `show_alive`.
    pub(crate) activity: std::sync::Arc<std::sync::Mutex<vilago_core::activity::State>>,
}

/// The prompt is rebuilt from the conversation file every turn. Nothing here
/// is remembered by the agent
/// between turns yet — memory lands with the tool surface.
/// Who this agent is, who it serves, and who else is in the room.
///
/// Without this a model infers its own identity from the transcript, and with
/// more than one agent present it infers the WRONG one — observed live: the PA
/// answered "I'm j2, not chied", having read j2's replies as its own.
#[derive(Clone)]
pub(crate) struct Who {
    /// **How hard this agent should think**, from its definition.
    ///
    /// Here rather than passed alongside because it is part of what the
    /// agent IS -- ADR 0003's definition carries persona, model and effort
    /// together -- and because this is already the one place per turn that
    /// reads `definition.toml`.
    pub(crate) effort: Option<vilago_core::Effort>,
    /// What a PERSON sees: `Unu - j1`. Not what the agent is called in code.
    pub(crate) name: String,
    /// **Who this agent IS, which is what identity is compared on.**
    ///
    /// The whole key and not the serial. A chosen name is unique per person and
    /// not globally, so Yuki's `scout` and Sam's `scout` in one room compare
    /// equal on `agent.0` alone -- and Yuki's would read Sam's turn back as its
    /// own words, `role: assistant`, in its own prompt. Comparing the key makes
    /// that a different agent, which it is.
    ///
    /// It also cannot be compared against [`Who::name`], which is a DISPLAY
    /// string: `display_for("j2")` is `"Du - j2"`, so `instance.agent.0 ==
    /// who.name` is `"j2" == "Du - j2"`. That was the bug fixed in #72. It was
    /// false for serial-named agents whose display name actually differs from
    /// the serial -- **not for every agent**: `display_for` at the time
    /// returned `ak1` unchanged, so for those the comparison was true and
    /// `ours` worked. The two cases either side of it, `j2` and `scout`, are
    /// the ones the tests covered, which is why nothing caught the middle.
    ///
    /// The suite stayed green because `who_fixture` set `name: "j2"`, a value
    /// production never produces. A fixture that cannot occur is a test of
    /// nothing.
    pub(crate) key: vilago_core::InstanceKey,
    pub(crate) human: String,
    pub(crate) peers: Vec<String>,
    /// **What this agent is for**, from its own `definition.toml`, or nothing
    /// when there is no file. Read here rather than at each call site so no
    /// caller can render a prompt that silently omits it -- which would make an
    /// agent's identity depend on which code path built its turn.
    pub(crate) persona: Option<String>,
    /// **This agent's soul** (#660), as its `soul.md` was when the turn's
    /// room was read: the default when there is none, nothing when it is
    /// blank or unreadable ([`vilago_core::soul::Soul`]). Read in `who_for`
    /// for the persona's reason: no caller can build a prompt that leaves it
    /// out by accident. Only answer and work turns' prompts carry it
    /// (`turn::prepare`, which gives the others [`Soul::None`]).
    ///
    /// **The state, not only its text**, so the turn's tools record the soul
    /// the agent was shown when it asks to change it (#661), even if the file
    /// changed while the turn ran.
    ///
    /// [`Soul::None`]: vilago_core::soul::Soul::None
    pub(crate) soul: vilago_core::soul::Soul,
    /// Everyone whose address the agent might see, by address, as the name a
    /// person would use. **Without this the transcript is a wall of chatmail
    /// addresses** -- see [`speaker_name`].
    pub(crate) known: std::collections::BTreeMap<String, String>,
    /// The registry, so a board move can name who a row is FOR the way the
    /// card names them. `known` maps addresses and a row names parties, which
    /// are different questions.
    pub(crate) humans: vilago_core::Humans,
    /// **Each row's words, by id** (#533, #963): its headline, and what its
    /// line needs (a request? its asker's own?), so a board move in the tail
    /// says the row as the card's line does. Read from the task store once
    /// per turn, in `who_for`.
    pub(crate) row_names: std::collections::BTreeMap<String, vilago_board::RowWords>,
    /// The address the agent's own person writes from, so the prompt can say
    /// it OUT LOUD.
    ///
    /// The agent runs on the operator's model-runtime credentials, and the
    /// runtime injects its own account identity into every system prompt --
    /// MEASURED in the agents' own transcripts here:
    ///
    ///   `# userEmail\nThe user's email address is <operator>@<provider>`
    ///
    /// So an agent was carrying THREE identities: the person named in this
    /// preamble, that injected account address, and the chatmail address its
    /// messages actually arrive from. None matched, and it concluded it was
    /// being messaged by a stranger. Naming the chatmail address here is what
    /// ties the three together, and it costs one line.
    pub(crate) human_addr: Option<String>,
    /// **The addresses they wrote from before, newest first**: the
    /// registry's others (`Humans::follow_key` keeps them). Named in the
    /// prompt beside `human_addr`, because the prompt says any other address
    /// belongs to the software -- and an agent shown only the new one told
    /// Yuki his old address was "the software I run on" (base, 2026-09-29).
    pub(crate) human_before: Vec<String>,
    /// **The chat this turn is in** (#401): a one-to-one and with whom, or a
    /// group and what it is called. `None` outside a chat -- `vilago prompt`,
    /// a call, the reader -- where the prompt keeps its general line.
    pub(crate) chat: Option<ThisChat>,
}

/// The chat a turn is in, as [`crate::prompt::system_prompt`] names it.
///
/// MEASURED on base, 2026-09-27 (#401): in Yuki's one-to-one with j1, j1 told
/// him three times that the key card was "in our one-to-one chat, not here".
/// Nothing a turn was given said which kind of chat it was: the prompt's only
/// line about it was "Other people may be in this chat", and the awareness
/// block describes the agent's OTHER conversations.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ThisChat {
    /// A one-to-one with `with`, by the name the room shows, and whether that
    /// is this agent's own person.
    OneToOne { with: String, theirs: bool },
    /// A group, by the name its members see, and the people in it that the
    /// registry knows.
    Group { name: String, people: Vec<String> },
}

/// **What an answer turn is sent of what came before its ask** (#295), worked
/// out by the transport that knows whether its stored conversation is fresh.
///
/// `cursor` is the highest `seq` the stored conversation has been sent, when
/// that is known; lines at or below it are not sent again. `lines` is the
/// catch-up itself, already bounded.
pub(crate) struct Since {
    pub(crate) cursor: Option<u64>,
    pub(crate) lines: Option<String>,
    /// When this agent's answer conversation here was last sent its text,
    /// when that is known and a trim has not cleared it. The awareness block
    /// lists only conversations that changed since (#297).
    pub(crate) at: Option<u64>,
    /// **Which memory records this answer conversation has been sent** (#299),
    /// so the paste sends each once. Empty after a trim.
    pub(crate) memory: std::collections::BTreeSet<u64>,
}

#[cfg(test)]
mod tests {
    /// **The ceilings Yuki set** (#862): pinned, so a change to either is a
    /// decision someone makes rather than a number that drifts.
    #[test]
    fn an_answer_may_take_30_minutes_and_work_3_hours() {
        use std::time::Duration;
        assert_eq!(Phase::Answer.ceiling(), Duration::from_secs(30 * 60));
        assert_eq!(
            Phase::Work {
                task: vilago_core::TaskId("t1".into()),
                handed_on: false,
                hops: 0,
                about: None,
            }
            .ceiling(),
            Duration::from_secs(3 * 60 * 60)
        );
    }

    use super::*;

    /// **A note turn offers no tools, on every provider.** The prompt tells
    /// the model it has none; this is what makes that true rather than
    /// asserted. A routed turn builds its surface from this registry and a
    /// spawned one reaches the same registry over MCP, so an empty one is an
    /// empty tool list either way -- and ADR 0008's "no tools, and no rows" is
    /// enforced rather than requested.
    #[test]
    fn a_note_turn_can_reach_no_tools_at_all() {
        let names = Phase::Note.registry().names();
        assert!(
            names.is_empty(),
            "a note must not be able to call anything: {names:?}"
        );
        // The contrast: an answer turn really does have a surface, so the
        // assertion above is about `Note` and not about `names()` being broken.
        assert!(!Phase::Answer.registry().names().is_empty());
    }

    /// **A turn a job started isn't offered what needs its person present,
    /// and a quiet run is** (#2191): the answer turn and a work turn drop every
    /// tool of that authority, a quiet run lists them and refuses them with the
    /// reason, and a runtime reads the same list. The digest a session is kept
    /// by is the whole list's either way.
    #[test]
    fn a_turn_a_job_started_is_not_offered_what_needs_its_person_present() {
        use vilago_tools::{Authority, Registry};
        let needs: Vec<&str> = Registry::standard()
            .tools()
            .iter()
            .filter(|t| t.authority == Authority::OwnerInPerson)
            .map(|t| t.name)
            .collect();
        assert!(needs.contains(&"remember") && needs.contains(&"schedule_job"));
        let work = Phase::Work {
            task: vilago_core::TaskId("t1".into()),
            handed_on: false,
            hops: 0,
            about: None,
        };
        for phase in [Phase::Answer, work] {
            let held = phase.registry().names();
            assert_eq!(phase.registry_for(false).offered_names(), held);
            let kept = phase.registry_for(true).offered_names();
            let wanted: Vec<&str> = held
                .iter()
                .copied()
                .filter(|n| !needs.contains(n))
                .collect();
            assert_eq!(kept, wanted);
            assert!(held.contains(&"remember"), "the control: it holds one");
            assert_eq!(
                phase.registry_for(true).digest(),
                phase.registry().digest(),
                "a session is kept by the whole list"
            );
        }
        let quiet = Phase::Quiet;
        let listed = quiet.registry_for(true).offered_names();
        assert_eq!(listed, quiet.registry().names());
        for t in ["remember", "schedule_job", "job_speaks"] {
            assert!(listed.contains(&t), "a quiet run lists {t}: {listed:?}");
        }
        for cli in [crate::cli_kind::Cli::Claude, crate::cli_kind::Cli::Codex] {
            let served = crate::turn_tools::served_tools(&Phase::Answer, cli, true);
            for t in &needs {
                assert!(!served.offered_names().contains(t), "{cli:?} lists {t}");
            }
            let served = crate::turn_tools::served_tools(&Phase::Answer, cli, false);
            assert!(served.offered_names().contains(&"remember"), "{cli:?}");
        }
    }

    /// **An invite is asked for in the answer turn only** (#686). Offered in
    /// a work turn, a row the operator's own agent posted would count as
    /// their ask (`requester_for_row`), and could invite somebody with
    /// nobody asking.
    #[test]
    fn an_invite_is_asked_for_in_the_answer_turn_only() {
        let tool = "invite_person";
        assert!(Phase::Answer.registry().names().contains(&tool));
        assert!(!Phase::Rows.registry().names().contains(&tool));
        for (handed_on, hops) in [
            (false, 0),
            (true, 0),
            (true, vilago_core::HANDOFFS_BEFORE_A_PERSON),
        ] {
            let work = Phase::Work {
                task: vilago_core::TaskId("t1".into()),
                handed_on,
                hops,
                about: None,
            };
            assert!(
                !work.registry().names().contains(&tool),
                "a work turn ({handed_on}, {hops}) holds {tool}"
            );
        }
    }

    /// **Why `Who` carries a serial as well as a name.** A serial-named agent's
    /// display name is not its id — `display_for("j2")` is `"Du - j2"` — so
    /// comparing `instance.agent.0` against `who.name` is false for every such
    /// agent, always. That is what made `ours` never true.
    ///
    /// This test is here so a later edit cannot collapse the two fields back
    /// together: if it ever passes with `serial` removed, the bug is back.
    #[test]
    fn an_agents_display_name_is_not_its_id() {
        assert_eq!(vilago_core::display_for("j2"), "Du - j2");
        assert_ne!(vilago_core::display_for("j2"), "j2");
        // A chosen name is its own display, which is why this hid for so long:
        // rooms with named agents were unaffected.
        assert_eq!(vilago_core::display_for("scout"), "scout");
        // **A multi-letter prefix is the ordinary case, not an edge.**
        // `naming::prefix` hands out `ak` to the second person with an "a", and
        // `display_for` used to return "ak1" unchanged -- so the room labelled
        // that agent `ak1` while its account said `Unu - ak1`.
        assert_eq!(vilago_core::display_for("ak1"), "Unu - ak1");
        assert_eq!(vilago_core::display_for("yuki2"), "Du - yuki2");
    }

    /// **An agent's name comes from its owner, not from this file.** `pitch`
    /// used to provision from `const FIRST: &str = "j1"` beside
    /// `const HUMAN: &str = "yuki"`, so every install on earth named Alice's
    /// first two agents j1 and j2.
    ///
    /// The names are derived the same way `name_agents` derives them, so this
    /// asserts the RELATIONSHIP -- a different owner gives different serials --
    /// rather than any particular spelling, which `vilago_core::naming` owns.
    /// **Taking work is taking the turn**, and the two halves disagree about
    /// what silence means. Both P1s from a review live here.
    /// **A phase must not be told to use a tool it was not given.** MEASURED
    /// live: `tool recall failed: no such tool: recall`, on every triage call,
    /// because the shared prompt told every agent to recall before answering
    /// while triage's registry did not include it. A wasted
    /// call and an error, per message, per agent.
    /// **A handoff chain is bounded by a budget, not stopped at one hop**
    /// (#229).
    ///
    /// This test used to assert the opposite, and it was right to: the bound
    /// WAS one hop. It cost the second half of every loop -- a reviewer handed
    /// a change could read it and had no way to send it back, so a person
    /// carried the findings by hand. The chain still has to end; it now ends at
    /// `HANDOFFS_BEFORE_A_PERSON` rather than at one.
    #[test]
    fn a_handed_on_work_turn_may_hand_back_until_the_budget_runs_out() {
        let mine = Phase::Work {
            task: vilago_core::TaskId("t1".into()),
            handed_on: false,
            hops: 0,
            about: None,
        };
        let given = Phase::Work {
            task: vilago_core::TaskId("t1".into()),
            handed_on: true,
            hops: 0,
            about: None,
        };
        let spent = Phase::Work {
            task: vilago_core::TaskId("t1".into()),
            handed_on: true,
            hops: vilago_core::HANDOFFS_BEFORE_A_PERSON,
            about: None,
        };
        let has = |p: &Phase| p.registry().tools().iter().any(|t| t.name == "assign_task");
        assert!(has(&mine), "a row an agent took itself may hand work on");
        assert!(
            has(&given),
            "and one handed TO it may hand it back, or a review has no route to \
             the author except a person retyping it"
        );
        assert!(
            !has(&spent),
            "but the chain ends: a work turn delivers wakes and a wake starts a \
             work turn, so two agents handing to each other needs something \
             counting it. At the ceiling the tool goes away and the row waits \
             for a person."
        );
        // Everything else survives: this is a bound on chaining, not a lesser
        // turn. A handed-on row still writes files and closes itself.
        for t in ["write_file", "read_file", "task_act", "recall"] {
            assert!(
                given.registry().tools().iter().any(|x| x.name == t),
                "a handed-on turn still needs `{t}` to do the work"
            );
        }
    }

    /// **The tool lists the routed adapter sends, for `evals/tools`** (#546):
    /// the answer phase's and the work phase's, each as `tools_json` renders
    /// it. Ignored: `evals/tools/run.py` runs it and sends each list to each
    /// model measured.
    #[test]
    #[ignore]
    fn write_tool_lists_for_the_tools_eval() {
        let Ok(out) = std::env::var("TOOLS_EVAL_OUT") else {
            panic!("set TOOLS_EVAL_OUT; see evals/tools/README.md");
        };
        let render = |r: vilago_tools::Registry| -> Vec<serde_json::Value> {
            r.tools()
                .iter()
                .map(|t| {
                    serde_json::json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.schema,
                        }
                    })
                })
                .collect()
        };
        let lists = serde_json::json!({
            "answer": render(Phase::Answer.registry()),
            "work": render(vilago_tools::Registry::standard()),
        });
        std::fs::write(out, lists.to_string()).unwrap();
    }

    /// **The phases counted for the only-turn rule are the ones that can run
    /// a program** (#1110 LLD §4.2): the CLI's own tools (a shell among
    /// them), or `run`. A phase added later that can run one fails here
    /// until it's counted.
    #[test]
    fn the_phases_that_count_are_the_ones_that_can_run_a_program() {
        for (name, p) in every_phase() {
            let can = p.native_tools().is_none() || p.registry().names().contains(&"run");
            assert_eq!(p.can_run_programs(), can, "{name}");
        }
    }

    /// **Every phase**, each with a label. A phase added later doesn't
    /// compile here until it's listed (the final review of 2b-1, I2).
    fn every_phase() -> Vec<(&'static str, Phase)> {
        let task = || vilago_core::TaskId("t1".into());
        let all = vec![
            (
                "triage",
                Phase::Triage {
                    alone: true,
                    opening: true,
                    answered: None,
                },
            ),
            ("answer", Phase::Answer),
            ("note", Phase::Note),
            ("capture", Phase::Capture),
            ("rows", Phase::Rows),
            (
                "work",
                Phase::Work {
                    task: task(),
                    handed_on: false,
                    hops: 0,
                    about: None,
                },
            ),
            (
                "work at the ceiling",
                Phase::Work {
                    task: task(),
                    handed_on: true,
                    hops: vilago_core::HANDOFFS_BEFORE_A_PERSON,
                    about: None,
                },
            ),
            ("check", Phase::Check),
            (
                "next step",
                Phase::NextStep {
                    follows: vec![task()],
                },
            ),
            ("connect", Phase::Connect { search: false }),
            ("connect search", Phase::Connect { search: true }),
            ("quiet", Phase::Quiet),
        ];
        for (_, p) in &all {
            match p {
                Phase::Triage { .. }
                | Phase::Answer
                | Phase::Note
                | Phase::Capture
                | Phase::Rows
                | Phase::Work { .. }
                | Phase::Check
                | Phase::NextStep { .. }
                | Phase::Connect { .. }
                | Phase::Quiet => {}
            }
        }
        all
    }
}
