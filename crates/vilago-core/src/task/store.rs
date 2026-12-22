//! The store: every task, across every conversation, and its appends.

use super::action::Action;
use super::authority::{authorize_named, harness_state_allows, marks_allow, state_allows};
use super::fold::fold_rows;
use super::model::{
    is_a_flow, Choices, DueDate, ForWhom, Party, Pointer, Row, State, TaskAct, TaskId, Verb,
};
use super::repeat::Repeat;
use super::tags::{add_tag, title_and_tags, LIFT_REMOVES_FROM_TITLE};
use crate::ids::HumanId;
use serde::{Deserialize, Serialize};

/// Every task, across every conversation.
///
/// **Tasks are lifted out of any single conversation on purpose.** A
/// conversation's timeline records what happened *in that room*; a task is not
/// a thing that happens in a room. It is created in one conversation, worked
/// wherever its addressee actually is, and its completion wakes the poster back
/// where they asked — so folding it out of one timeline could only ever
/// describe a task whose whole life happened in one place.
///
/// Two things follow, and the second is the point:
///
/// - **The questions become answerable.** *Was this done? Who did it? When?*
///   are queries over structured transitions rather than a reading of prose.
/// - **An agent can assign work to an agent who is not in the chat.** The task
///   is the channel; the conversation is only where it was asked for. That is
///   not a loophole in D1 — no message crosses, and both parties see a row —
///   but it is the mechanism, and it is why this store exists separately.
///
/// The conversation's own timeline still records that a task moved there, so
/// reading a room is complete. **This store is authoritative; that entry is a
/// reference.**
pub struct Tasks {
    /// The same append mechanism the timeline uses: one lock, one seq
    /// discipline, one reader that refuses a file it cannot parse. This store
    /// had all three defects independently -- an O(N²) seq derived by reading
    /// the whole file, assigned outside any lock, written with `writeln!` --
    /// and fixing them in a second place is how the first fix rots.
    pub(super) entries: crate::jsonl::Appender<Transition>,
    /// **The rows a reduced turn moved** (#1023), beside the store rather
    /// than in a transition, so an older build reads both files as before.
    reduced: crate::jsonl::Appender<Reduced>,
    /// **Every row written through this handle** (#1023): a tool call opens
    /// its own, so this is exactly what the call moved. See [`Tasks::touched`].
    touched: std::sync::Mutex<Vec<TaskId>>,
    /// **The moves a stoppable turn made itself** (#1296, step 1): a work
    /// turn's tools open their handle with its token's [`crate::stop::OwnMoves`],
    /// so the work lane's watch can tell this turn's own cancel from anybody
    /// else's. Each write holds its lock from before the append until its seq
    /// is recorded. `None` for every other handle.
    own: Option<crate::stop::OwnMoves>,
    working: Option<(TaskId, u64)>,
}

/// **Rows whose mark couldn't be written**, by store, held as marked until
/// the process ends (#1023, deploy's review of #1111). The install's
/// (#1669, step 4 of #1661): that of the home the store is in.
#[derive(Default)]
struct Unmarked(std::sync::Mutex<Vec<(std::path::PathBuf, TaskId)>>);

/// [`Unmarked`], for the store at `store`.
fn unmarked(
    store: &std::path::Path,
) -> &'static std::sync::Mutex<Vec<(std::path::PathBuf, TaskId)>> {
    &crate::install::Install::of(store.parent().unwrap_or(store))
        .get::<Unmarked>()
        .0
}

/// **One row a reduced turn moved** (#1023, Yuki 2026-10-18): a line of
/// `tasks-reduced.jsonl`. See [`Tasks::is_reduced`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reduced {
    seq: u64,
    id: TaskId,
}

impl crate::jsonl::Seq for Reduced {
    fn seq(&self) -> u64 {
        self.seq
    }
}

impl crate::jsonl::Seq for Transition {
    fn seq(&self) -> u64 {
        self.seq
    }
}

/// **A row to make** (code review E7): everything its `Created` says, for
/// [`Tasks::create`] and [`Tasks::create_checked`] to write. Its id, seq and
/// time are the store's, minted as it's written.
///
/// Every row sets its room, verb, pointer and addressee; the rest default to
/// what a row that doesn't say has: nobody's, no note, no title, waiting on
/// nothing, not asked, raised nowhere in particular. So a call names only
/// what it sets, and ends `..Default::default()`.
#[derive(Clone, Debug, PartialEq)]
pub struct NewRow {
    /// **The room it's made in.**
    pub conv: crate::ids::ConvId,
    /// **Who made it**: resolved by the harness, never a caller's claim.
    pub by: Option<Party>,
    pub verb: Verb,
    pub pointer: Pointer,
    /// **Whom it's for to do.**
    pub to: Party,
    pub note: Option<String>,
    /// **The rows it waits for.** Not checked here: this is the store, and
    /// what exists is the caller's question. `waiting_on` will not wait on a
    /// row created after this one, so a name it cannot place holds nothing for
    /// ever -- but an id that is simply wrong is a mistake worth refusing at
    /// the tool, where there is somebody to tell.
    pub after: Vec<TaskId>,
    pub title: Option<String>,
    pub for_whom: Option<ForWhom>,
    pub asked: bool,
    /// **The flow its button opens in the Tasks app** (#804): one of
    /// [`FLOWS`](super::model::FLOWS); anything else is refused, before it is
    /// stored.
    pub opens: Option<String>,
    pub approval: Option<String>,
    /// **Where it was raised** (#884 PR 2): the ends a `NextStep` turn
    /// followed, and the row a work turn was on. The task tools set them.
    pub follows: Vec<TaskId>,
    pub within: Option<TaskId>,
    /// **A decision's options** (#1021), from the tool that raised it.
    pub choices: Option<Choices>,
    /// **When a person's item is due** (#1022 PR 4), from the tool.
    pub due: Option<DueDate>,
    /// **How it repeats, its notes, and the item it repeats** (#1022 PR 5).
    pub repeat: Option<Repeat>,
    pub notes: Option<String>,
    pub repeats: Option<TaskId>,
    /// **The item a child works** (#1022 PR 7).
    pub parent: Option<TaskId>,
    /// **Who titled it, when not its poster** (deploy's review of #1049).
    pub titled_by: Option<Party>,
    /// **The message it was raised from** (#1937), from the turn and never
    /// from an argument.
    pub raised_from: Option<String>,
    /// Set only by the assigning turn, never from tool arguments.
    pub from_their_words: bool,
    /// **The tags it's given** (#2080, §2), `#` optional, beside those
    /// lifted from its title and those it copies (§3). A word that isn't a
    /// tag is left out: the tool says so first.
    pub tags: Vec<String>,
}

/// **No row, until a call says what it is.** The room, pointer and
/// addressee are empty and the verb is `Do`: placeholders a call replaces,
/// never a row anybody means.
impl Default for NewRow {
    fn default() -> Self {
        NewRow {
            conv: crate::ids::ConvId(String::new()),
            by: None,
            verb: Verb::Do,
            pointer: Pointer(String::new()),
            to: Party::Human {
                human: HumanId(String::new()),
            },
            note: None,
            after: Vec::new(),
            title: None,
            for_whom: None,
            asked: false,
            opens: None,
            approval: None,
            follows: Vec::new(),
            within: None,
            choices: None,
            due: None,
            repeat: None,
            notes: None,
            repeats: None,
            parent: None,
            titled_by: None,
            raised_from: None,
            from_their_words: false,
            tags: Vec::new(),
        }
    }
}

impl NewRow {
    /// **Its `opens`, refused here unless it's a flow** (#804).
    fn opens_a_flow(&self) -> anyhow::Result<()> {
        if let Some(o) = &self.opens {
            if !is_a_flow(o) {
                anyhow::bail!("{o:?} is not a flow the Tasks app opens");
            }
        }
        Ok(())
    }

    /// **The rows it copies tags from** (#2080, §3, decision 2): each of its
    /// `after`, in the order it names them; the row whose work turn raised it
    /// (`within`); the item it works, as its agent's child (`parent`); and
    /// the item it repeats (`repeats`), which is the same task again.
    fn tag_sources(&self) -> impl Iterator<Item = &TaskId> {
        self.after
            .iter()
            .chain(&self.within)
            .chain(&self.parent)
            .chain(&self.repeats)
    }

    /// **Whether it copies tags**, so its write reads the store first.
    fn copies_tags(&self) -> bool {
        self.tag_sources().next().is_some()
    }

    /// **The tags it copies, from `all`** (#2080, §3): each source's, in
    /// order. **Never from a row its poster can't see** (§7, "a copy doesn't
    /// reach across"): only one its poster is a party to, as its addressee
    /// or poster, or one raised in the room it's made in, which its poster is
    /// in. That's [`may_see`](super::may_see) with no other room, so never
    /// more than it allows. `assign_task` refuses an `after` its caller
    /// can't see before this, and `within` and `parent` are the harness's;
    /// this holds whoever calls.
    fn copied_tags(&self, all: &[Transition]) -> Vec<String> {
        let mut out = Vec::new();
        for id in self.tag_sources() {
            let Some(from) = Row::fold(all.iter().filter(|t| &t.id == id), id) else {
                continue;
            };
            let a_party = self
                .by
                .as_ref()
                .is_some_and(|by| from.addressee == *by || from.poster.as_ref() == Some(by));
            if a_party || from.origin == self.conv {
                out.extend(from.tags);
            }
        }
        out
    }

    /// **The one place a `Created` is built**: this row, as transition `seq`,
    /// made at `at`. Its id is `t{seq}`. It copies no tags: a row that copies
    /// is made by [`NewRow::made_from`], from the store as it is.
    pub(crate) fn made(self, seq: u64, at: u64) -> Transition {
        self.made_from(seq, at, &[])
    }

    /// [`NewRow::made`], **with the tags it copies from `all`**, the store's
    /// every transition, read under its lock (#2080, §3).
    ///
    /// **Its tags** (§2): those lifted from its title (§1), then those it was
    /// given, then those it copies, each once, at most five. Its title is
    /// written as typed until [`LIFT_REMOVES_FROM_TITLE`] (j2 on #2091), and
    /// without them after.
    pub(crate) fn made_from(self, seq: u64, at: u64, all: &[Transition]) -> Transition {
        let copied = self.copied_tags(all);
        let NewRow {
            conv,
            by,
            verb,
            pointer,
            to,
            note,
            after,
            title,
            for_whom,
            asked,
            opens,
            approval,
            follows,
            within,
            choices,
            due,
            repeat,
            notes,
            repeats,
            parent,
            titled_by,
            raised_from,
            from_their_words,
            tags: given,
        } = self;
        let (title, lifted) = match title {
            Some(t) => {
                let (t, lifted) = title_and_tags(&t, LIFT_REMOVES_FROM_TITLE);
                (Some(t), lifted)
            }
            None => (None, Vec::new()),
        };
        let mut tags = Vec::new();
        for t in lifted.iter().chain(&given).chain(&copied) {
            add_tag(&mut tags, t);
        }
        Transition {
            id: TaskId(format!("t{seq}")),
            seq,
            at,
            conv,
            by,
            act: TaskAct::Created {
                approval,
                verb,
                pointer,
                to,
                note,
                after,
                title,
                for_whom,
                asked,
                opens,
                follows,
                within,
                choices,
                due,
                repeat,
                notes,
                repeats,
                parent,
                titled_by,
                raised_from,
                from_their_words,
                tags,
            },
        }
    }
}

/// **A stop, as [`Tasks::stop_for`] writes it** (#1296, step 5).
pub struct StopFor<'a> {
    /// The row whose work is stopped.
    pub id: &'a TaskId,
    /// The agent working it, which stops it.
    pub agent: &'a crate::ids::InstanceKey,
    /// Its person, whose message replaced the work.
    pub person: &'a HumanId,
    /// Their one-to-one with it: where the stop is made, and the
    /// replacement raised.
    pub here: &'a crate::ids::ConvId,
    /// The two, by the names people read: the stop's note is the harness's,
    /// "<agent> stopped it for <person>", and names nobody else.
    pub agent_name: &'a str,
    pub person_name: &'a str,
    /// What they want now, if anything.
    pub then: Option<Then>,
}

/// **What they want now, raised in a stopped row's place** (#1296, step 5):
/// `take_on`'s title, verb, pointer and note, and no `after`, so it can't
/// name a row and close a cycle.
#[derive(Clone, Debug, PartialEq)]
pub struct Then {
    pub verb: Verb,
    pub pointer: Pointer,
    pub title: String,
    pub note: Option<String>,
}

/// **What a stop wrote** (#1296, step 5).
#[derive(Clone, Debug)]
pub struct StopWrote {
    pub stopped: Transition,
    pub replacement: Option<Transition>,
    /// The rows its agent asked for that wait on it by name, and stay
    /// waiting, each with the harness's note: only with no replacement.
    pub kept_waiting: Vec<TaskId>,
}

/// **Why a stop was refused**, under the store's lock (#1296, step 5).
#[derive(Clone, Debug, PartialEq)]
pub enum StopRefused {
    NoSuchRow,
    /// Not the agent's, or not for its person.
    NotTheirs,
    /// Not running: over, or not started.
    NotRunning(State),
    /// Rows somebody else asked for wait on it by name, and nothing would
    /// take its place: each, with who asked for it.
    WaitedOn(Vec<(TaskId, Option<Party>)>),
    /// **What they want now is open already** (deploy's review of #1324,
    /// N4): this row asks the same of the same agent there, as `take_on`
    /// refuses a second one.
    Duplicate(TaskId),
}

impl std::fmt::Display for StopRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StopRefused::NoSuchRow => f.write_str("there is no such task"),
            StopRefused::NotTheirs => f.write_str("it isn't yours, for your person"),
            StopRefused::NotRunning(s) => write!(f, "it is {s:?}, not running"),
            StopRefused::WaitedOn(w) => write!(f, "{} row(s) wait on it", w.len()),
            StopRefused::Duplicate(d) => write!(f, "#{} already asks this, and is open", d.0),
        }
    }
}

impl std::error::Error for StopRefused {}

/// What the harness established before moving a task to an agent.
#[derive(Default)]
pub struct MoveOptions {
    /// Whether the receiving agent needs its person's permission.
    pub asked: bool,
    /// Whether the moving agent's person prompted this turn directly.
    pub from_their_words: bool,
}

/// One transition, with where and by whom it was made.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transition {
    pub id: TaskId,
    /// Monotonic across the whole store, so "which came first" needs no clock.
    pub seq: u64,
    pub at: u64,
    /// **Which conversation this act was made in.** A task's transitions may
    /// come from several, which is the whole reason the store is not per-room.
    pub conv: crate::ids::ConvId,
    /// Who did it. Resolved by the harness; never a caller's claim.
    pub by: Option<Party>,
    pub act: TaskAct,
}

impl Tasks {
    pub fn open(root: &std::path::Path) -> anyhow::Result<Self> {
        std::fs::create_dir_all(root)?;
        Ok(Self {
            entries: crate::jsonl::Appender::new(root.join("tasks.jsonl")),
            reduced: crate::jsonl::Appender::new(root.join("tasks-reduced.jsonl")),
            touched: Default::default(),
            own: None,
            working: None,
        })
    }

    /// **This handle, recording what it writes in `own`** (#1296, step 1).
    pub fn with_own_moves(mut self, own: crate::stop::OwnMoves) -> Self {
        self.own = Some(own);
        self
    }

    /// Pin this work turn to the assignment it started on. In particular
    /// the old holder might still be the poster, or already have it back.
    pub fn working_on(mut self, id: TaskId, handed_seq: u64) -> Self {
        self.working = Some((id, handed_seq));
        self
    }

    /// Does this row still have the assignment this work turn started on?
    pub fn current(&self, r: &Row) -> bool {
        self.working
            .as_ref()
            .is_none_or(|(id, seq)| id != &r.id || *seq == r.handed_seq)
    }

    /// Move one existing agent row. The caller resolves the destination as
    /// for assignment. Check the holder, state and destination's available
    /// priority slots together, immediately before writing the one line.
    pub fn move_to(
        &self,
        read: &Row,
        by: &Party,
        to: Party,
        note: &str,
        options: MoveOptions,
        names: &crate::Humans,
    ) -> anyhow::Result<Transition> {
        use super::model::{AgentMove, Urgency};
        // The person's confirmation is enough. An agent must say why.
        anyhow::ensure!(
            matches!(by, Party::Human { .. }) || !note.trim().is_empty(),
            "A move needs a note saying why"
        );
        super::check_note(Some(note)).map_err(anyhow::Error::msg)?;
        let _writing = self.own.as_ref().map(|o| o.writing());
        let wrote = self.entries.update(|all, seq| {
            let rows = fold_rows(all);
            let row = rows.iter().find(|r| r.id == read.id)
                .ok_or_else(|| anyhow::anyhow!("No such task"))?;
            anyhow::ensure!(
                self.current(row) && read.handed_seq == row.handed_seq && read.addressee == row.addressee,
                "This task has moved already. Check the board first."
            );
            authorize_named(row, by, "move", Some(names), None).map_err(anyhow::Error::msg)?;
            super::may_go_to(row, &to).map_err(anyhow::Error::msg)?;
            let Party::Agent { instance } = &to else {
                anyhow::bail!("Give the name of another agent");
            };
            anyhow::ensure!(row.addressee != to, "That agent already has this task");
            if row.parent.is_some() {
                let same_person = matches!(&row.addressee, Party::Agent { instance: old } if old.human == instance.human);
                anyhow::ensure!(same_person, "This task works on a person's item. Keep it with their agents.");
            }

            let mut moved = row.clone();
            moved.addressee = to.clone();
            let fits = |action| marks_allow(&rows, &moved, action).is_ok();
            let level = match &row.mark {
                None => None,
                // A mark is the agent's own person's word.
                Some(m) if m.word != instance.human => None,
                Some(m) if m.level == Urgency::Stat && fits(Action::Stat) => Some(Urgency::Stat),
                Some(_) if fits(Action::Urgent) => Some(Urgency::Urgent),
                _ => None,
            };
            let mut line = format!("➡️ from {} to {}.",
                names.party_name(&row.addressee), names.party_name(&to));
            if !note.trim().is_empty() {
                line.push(' ');
                line.push_str(note.trim());
            }
            if let Some(old) = row.mark.as_ref().filter(|old| Some(old.level) != level) {
                line.push_str(&format!(" Priority lowered from {} to {}.",
                    old.level.as_str(), level.map_or("normal", Urgency::as_str)));
            }
            Ok(Transition {
                id: row.id.clone(),
                conv: row.origin.clone(),
                by: Some(by.clone()),
                at: crate::now(),
                seq,
                act: TaskAct::Reassigned {
                    to,
                    reason: Some(AgentMove { line, asked: options.asked, level }),
                    from_their_words: options.from_their_words,
                },
            })
        });
        self.noted(wrote)
    }

    pub fn path(&self) -> &std::path::Path {
        self.entries.path()
    }

    /// Post new work, **minting the id from the transition's own sequence
    /// number**.
    ///
    /// A task's id is the seq of the `Created` transition that made it, which
    /// is assigned under the append lock and therefore unique by the same
    /// mechanism that protects everything else here. Two concurrent posters
    /// cannot collide, and no clock, pid or counter appears in the id.
    ///
    /// That matters because **the id is read by people**, in a chat, in a
    /// product whose whole thesis is scaling attention. The first cut minted
    /// `t1789275372-2155819-0` from time and pid; `t4` carries exactly as much
    /// information and can be said out loud.
    pub fn create(&self, row: NewRow) -> anyhow::Result<Transition> {
        row.opens_a_flow()?;
        let at = crate::now();
        let _writing = self.own.as_ref().map(|o| o.writing());
        // **A row that copies tags reads its sources under the lock** (#2080,
        // §3), so a tag added a moment before is copied. The rest are
        // appended as before, reading nothing.
        if row.copies_tags() {
            self.noted(
                self.entries
                    .update(|all, seq| Ok(row.made_from(seq, at, all))),
            )
        } else {
            self.noted(self.entries.append(|seq| row.made(seq, at)))
        }
    }

    /// [`create`](Self::create), but only if `check` passes on the board
    /// **as it is under the append lock**.
    ///
    /// For a creation that depends on what is already there -- *is this ask
    /// already open?* (#13). Checked on rows read before the lock, two callers
    /// can both find nothing and both create: the shape
    /// [`Appender::update`](crate::jsonl::Appender::update) exists for. Here
    /// the rows `check` sees are folded from the same read the new row's seq
    /// comes from, so nothing can be created between the check and the write.
    /// Nothing is written when `check` errors, and its error is returned as is.
    pub fn create_checked<F>(&self, row: NewRow, check: F) -> anyhow::Result<Transition>
    where
        F: FnOnce(&[Row]) -> anyhow::Result<()>,
    {
        row.opens_a_flow()?;
        let at = crate::now();
        let _writing = self.own.as_ref().map(|o| o.writing());
        self.noted(self.entries.update(|all, seq| {
            check(&fold_rows(all))?;
            Ok(row.made_from(seq, at, all))
        }))
    }

    /// **A move written only while `keep` holds of its row** (deploy's
    /// review of #1049), checked under the store's lock: `None` when it
    /// didn't, or there is no such row.
    pub fn append_if(
        &self,
        id: &TaskId,
        conv: &crate::ids::ConvId,
        by: Option<Party>,
        act: TaskAct,
        keep: impl FnOnce(&Row) -> bool,
    ) -> anyhow::Result<Option<Transition>> {
        let at = crate::now();
        let _writing = self.own.as_ref().map(|o| o.writing());
        let wrote = self.entries.update(|all, seq| {
            match fold_rows(all).into_iter().find(|r| &r.id == id) {
                Some(r) if self.current(&r) && keep(&r) => Ok(Transition {
                    id: id.clone(),
                    seq,
                    at,
                    conv: conv.clone(),
                    by,
                    act,
                }),
                _ => Err(Finished.into()),
            }
        });
        match wrote {
            Ok(t) => Ok(Some(self.noted(Ok(t))?)),
            Err(e) if e.downcast_ref::<Finished>().is_some() => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// **One function that moves a task** (#1604): `by`'s `action`, written
    /// as `act`, only if it is allowed of the row as it is when written.
    /// Under the store's lock, in one write, as [`Tasks::append_if`]: the row
    /// is folded, [`crate::authorize_in`]'s rule asked with `names` and the
    /// install's `standing` yeses, then the state table ([`state_allows`]),
    /// and the act appended. A row that ended or moved since the caller read
    /// it isn't written over (#1529, B7).
    ///
    /// The timeline's copy is the caller's: it is written in the caller's
    /// words for who acted, to the room it is acting in.
    #[allow(clippy::too_many_arguments)]
    pub fn apply(
        &self,
        id: &TaskId,
        conv: &crate::ids::ConvId,
        by: &Party,
        action: Action,
        act: TaskAct,
        names: Option<&crate::Humans>,
        standing: Option<&crate::workasks::Standing>,
    ) -> Result<Transition, ApplyRefused> {
        let at = crate::now();
        let _writing = self.own.as_ref().map(|o| o.writing());
        let mut why = None;
        let wrote = self.entries.update(|all, seq| {
            let rows = fold_rows(all);
            let Some(r) = rows.iter().find(|r| &r.id == id) else {
                return Err(Finished.into());
            };
            if !self.current(r) {
                why = Some("This task has moved. Your turn on it has ended.".into());
                return Err(Finished.into());
            }
            // **And the limits on marks** (#1649), against every row.
            let ruled = authorize_named(r, by, action.as_str(), names, standing)
                .and_then(|()| state_allows(r, by, action))
                .and_then(|()| marks_allow(&rows, r, action));
            match ruled {
                Ok(()) => Ok(Transition {
                    id: id.clone(),
                    seq,
                    at,
                    conv: conv.clone(),
                    by: Some(by.clone()),
                    act,
                }),
                Err(w) => {
                    why = Some(w);
                    Err(Finished.into())
                }
            }
        });
        match wrote {
            Ok(t) => self.noted(Ok(t)).map_err(ApplyRefused::Store),
            Err(e) if e.downcast_ref::<Finished>().is_some() => {
                Err(why.map_or(ApplyRefused::NoTask, ApplyRefused::Not))
            }
            Err(e) => Err(ApplyRefused::Store(e)),
        }
    }

    /// **A move the harness writes** (#1626): `act`, by `by` -- nobody, or
    /// whoever the harness writes it for -- only while `keep` holds of the
    /// row and the state table takes `action` ([`harness_state_allows`]).
    /// Under the store's lock, in one write, as [`Tasks::apply`]; `None` when
    /// the row isn't there or either says no. `action` is `None` for a move
    /// no act names: an ask's yes ([`TaskAct::Allowed`]). [`crate::authorize`]
    /// isn't asked, as it wasn't: the harness is no party to the row.
    pub fn apply_as_harness(
        &self,
        id: &TaskId,
        conv: &crate::ids::ConvId,
        by: Option<Party>,
        action: Option<Action>,
        act: TaskAct,
        keep: impl FnOnce(&Row) -> bool,
    ) -> anyhow::Result<Option<Transition>> {
        self.append_if(id, conv, by, act, |r| {
            action.is_none_or(|a| harness_state_allows(r, a)) && keep(r)
        })
    }

    /// **Stop a row's running work for its person, and raise what they want
    /// now in its place** (#1296, step 5): one write, under the store's lock.
    ///
    /// Written only while the row is still `Claimed`, addressed to `agent`
    /// and for `person`; so a close that lands first refuses the stop, and no
    /// replacement is left raised for a row that closed meanwhile. With a
    /// replacement, its `Created` comes first and the stop names it; the rows
    /// that name the stopped one follow it there (`crate::waiting_on`).
    /// Without one, a row somebody else asked for that waits on it by name
    /// refuses the stop, and one `agent` asked for stays waiting, with a note.
    /// A refusal is a [`StopRefused`].
    pub fn stop_for(&self, s: StopFor<'_>) -> anyhow::Result<StopWrote> {
        let at = crate::now();
        let me = Party::Agent {
            instance: s.agent.clone(),
        };
        let _writing = self.own.as_ref().map(|o| o.writing());
        let wrote = self.entries.update_many(|all, seq| {
            let rows = fold_rows(all);
            let Some(row) = rows.iter().find(|r| &r.id == s.id) else {
                return Err(StopRefused::NoSuchRow.into());
            };
            let theirs = matches!(
                &row.for_whom,
                Some(ForWhom::Person { human, .. }) if human == s.person
            );
            if !self.current(row) || row.addressee != me || !theirs {
                return Err(StopRefused::NotTheirs.into());
            }
            if row.state != State::Claimed {
                return Err(StopRefused::NotRunning(row.state).into());
            }
            let waiting = crate::wake::waits_named_on(s.id, all, &rows);
            let (mine, others): (Vec<&Row>, Vec<&Row>) = waiting
                .iter()
                .filter_map(|w| rows.iter().find(|r| &r.id == w))
                .partition(|w| w.poster.as_ref() == Some(&me));
            if s.then.is_none() && !others.is_empty() {
                return Err(StopRefused::WaitedOn(
                    others
                        .iter()
                        .map(|w| (w.id.clone(), w.poster.clone()))
                        .collect(),
                )
                .into());
            }
            // **What they want now, checked as `take_on` checks a row**
            // (deploy's review of #1324, N4): never a second open row asking
            // the same of the same agent where it would be raised. The row
            // being stopped, which this write ends, doesn't count.
            if let Some(then) = &s.then {
                let open = rows.iter().find(|r| {
                    &r.id != s.id
                        && r.verb == then.verb
                        && r.pointer == then.pointer
                        && &r.origin == s.here
                        && r.addressee == me
                        && !r.state.is_terminal()
                });
                if let Some(dup) = open {
                    return Err(StopRefused::Duplicate(dup.id.clone()).into());
                }
            }
            let mut out = Vec::new();
            let mut next = seq;
            let replaced_by = match &s.then {
                Some(then) => {
                    // **A child's replacement is posted as its person**, as
                    // `hand_to` posts a handed item's child: it is the item's
                    // new child, and its close settles the item.
                    let (by, titled_by) = match &row.parent {
                        Some(_) => (
                            Party::Human {
                                human: s.person.clone(),
                            },
                            Some(me.clone()),
                        ),
                        None => (me.clone(), None),
                    };
                    // **Whom it was for, attended**: they asked, in person.
                    let for_whom = ForWhom::Person {
                        human: s.person.clone(),
                        unattended: false,
                        call_when_done: matches!(
                            &row.for_whom,
                            Some(ForWhom::Person {
                                call_when_done: true,
                                ..
                            })
                        ),
                    };
                    let made = NewRow {
                        conv: s.here.clone(),
                        by: Some(by),
                        verb: then.verb,
                        pointer: then.pointer.clone(),
                        to: me.clone(),
                        note: then.note.clone(),
                        title: Some(then.title.clone()),
                        for_whom: Some(for_whom),
                        parent: row.parent.clone(),
                        titled_by,
                        ..Default::default()
                    }
                    .made_from(next, at, all);
                    let id = made.id.clone();
                    out.push(made);
                    next += 1;
                    Some(id)
                }
                None => None,
            };
            out.push(Transition {
                id: s.id.clone(),
                seq: next,
                at,
                conv: s.here.clone(),
                by: Some(me.clone()),
                act: TaskAct::Cancelled {
                    note: Some(format!("{} stopped it for {}", s.agent_name, s.person_name)),
                    stopped_for: Some(s.person.clone()),
                    replaced_by,
                },
            });
            next += 1;
            // **Its own rows that wait on it stay waiting**, each told why.
            if s.then.is_none() {
                for w in mine {
                    out.push(Transition {
                        id: w.id.clone(),
                        seq: next,
                        at,
                        conv: w.origin.clone(),
                        by: None,
                        act: TaskAct::Noted {
                            text: format!(
                                "waits on #{}, which {} stopped for {}",
                                s.id.0, s.agent_name, s.person_name
                            ),
                        },
                    });
                    next += 1;
                }
            }
            Ok(out)
        })?;
        let (mut replacement, mut stopped, mut kept_waiting) = (None, None, Vec::new());
        for t in wrote {
            let t = self.noted(Ok(t))?;
            match &t.act {
                TaskAct::Created { .. } => replacement = Some(t),
                TaskAct::Cancelled { .. } => stopped = Some(t),
                _ => kept_waiting.push(t.id),
            }
        }
        Ok(StopWrote {
            stopped: stopped.ok_or_else(|| anyhow::anyhow!("the stop wasn't written"))?,
            replacement,
            kept_waiting,
        })
    }

    pub fn append(
        &self,
        id: &TaskId,
        conv: &crate::ids::ConvId,
        by: Option<Party>,
        act: TaskAct,
    ) -> anyhow::Result<Transition> {
        let at = crate::now();
        if self.working.as_ref().is_some_and(|(task, _)| task == id) {
            return self
                .append_if(id, conv, by, act, |_| true)?
                .ok_or_else(|| anyhow::anyhow!("This task has moved"));
        }
        let _writing = self.own.as_ref().map(|o| o.writing());
        self.noted(self.entries.append(|seq| Transition {
            id: id.clone(),
            seq,
            at,
            conv: conv.clone(),
            by,
            act,
        }))
    }

    /// The sequence number of the most recent transition, or 0.
    ///
    /// Read BEFORE a turn so that afterwards "what this turn put on the board"
    /// is `seq > tip` -- the same way `deliver_wakes` finds what has moved
    /// since it last looked, and for the same reason: the store is the record,
    /// so nothing has to be carried out of the turn to find out what it did.
    pub fn tip(&self) -> anyhow::Result<u64> {
        self.entries.tip()
    }

    /// Every transition, oldest first.
    ///
    /// A line this build cannot parse is skipped; a file it can parse **none**
    /// of is an error. This used to warn to stderr and carry on, so a format
    /// change would have read as "there are no tasks" -- every row silently
    /// forgotten, and the next append renumbering from 1 over them.
    pub(crate) fn all_raw(&self) -> anyhow::Result<Vec<Transition>> {
        self.entries.read_all()
    }

    /// Note what this handle wrote, for [`Self::touched`].
    fn noted(&self, t: anyhow::Result<Transition>) -> anyhow::Result<Transition> {
        if let Ok(t) = &t {
            if let Ok(mut all) = self.touched.lock() {
                all.push(t.id.clone());
            }
            // Under the writer's lock, which every write takes first.
            if let Some(own) = &self.own {
                own.record(t.seq);
            }
        }
        t
    }

    /// **The rows written through this handle** (#1023), each once, in the
    /// order first written.
    pub fn touched(&self) -> Vec<TaskId> {
        let mut out: Vec<TaskId> = Vec::new();
        for id in self.touched.lock().map(|t| t.clone()).unwrap_or_default() {
            if !out.contains(&id) {
                out.push(id);
            }
        }
        out
    }

    /// **A ring note's gift, on its person's yes** (#1023, Yuki: "Ask me
    /// first"): raised as `raise_row` would have -- by the agent, for its
    /// person, onto the recipient's list -- unless one like it is open there.
    pub fn give(&self, g: &crate::actions::TaskGift) -> anyhow::Result<Transition> {
        let to = Party::Human {
            human: g.to.clone(),
        };
        self.create_checked(
            NewRow {
                conv: g.origin.clone(),
                by: Some(Party::Agent {
                    instance: g.by.clone(),
                }),
                verb: g.verb,
                pointer: g.pointer.clone(),
                to: to.clone(),
                note: g.note.clone(),
                after: g.after.clone(),
                title: Some(g.title.clone()),
                for_whom: Some(g.for_whom.clone()),
                follows: g.follows.clone(),
                within: g.within.clone(),
                choices: g.choices.clone(),
                due: g.due.clone(),
                tags: g.tags.clone(),
                ..Default::default()
            },
            |rows| {
                if let Some(dup) = rows.iter().find(|r| {
                    r.verb == g.verb
                        && r.pointer == g.pointer
                        && r.origin == g.origin
                        && r.addressee == to
                        && !r.state.is_terminal()
                }) {
                    anyhow::bail!("#{} already asks them this, and is still open", dup.id.0);
                }
                Ok(())
            },
        )
    }

    /// **Whether a mark can be kept now** (#1023, deploy's review of #1111):
    /// the store reads, and opens to be added to. A reduced call asks this
    /// before it acts, and is refused when it can't.
    pub fn can_mark(&self) -> anyhow::Result<()> {
        self.marked()?;
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.reduced.path())
            .map(|_| ())
            .map_err(|e| anyhow::anyhow!("{}: {e}", self.reduced.path().display()))
    }

    /// **Mark rows a reduced turn moved** (#1023, Yuki 2026-10-18): work on
    /// them, and on a row that repeats, works within or waits on one, then
    /// runs reduced ([`Self::is_reduced`]). A mark is never cleared. Returns
    /// how many rows it newly marked.
    pub fn mark_reduced(&self, ids: &[TaskId]) -> anyhow::Result<usize> {
        // **Held until restart, however it fails** (fail closed; the
        // follow-up's review, M1): the act stood, so its rows read as marked
        // though no line was written.
        let hold = |e: anyhow::Error| {
            let mut held = unmarked(self.reduced.path())
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            held.extend(
                ids.iter()
                    .map(|i| (self.reduced.path().to_path_buf(), i.clone())),
            );
            e
        };
        let marked = self.marked().map_err(hold)?;
        let mut n = 0;
        for id in ids.iter().filter(|id| !marked.contains(*id)) {
            self.reduced
                .append(|seq| Reduced {
                    seq,
                    id: id.clone(),
                })
                .map_err(hold)?;
            n += 1;
        }
        Ok(n)
    }

    /// **Whether work on `id` runs reduced** (#1023): it, or a row it repeats,
    /// works within or waits on, all the way up, was moved by a reduced turn.
    pub fn is_reduced(&self, id: &TaskId) -> anyhow::Result<bool> {
        let mut marked = self.marked()?;
        {
            let held = unmarked(self.reduced.path())
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let here = self.reduced.path();
            marked.extend(
                held.iter()
                    .filter(|(p, _)| p == here)
                    .map(|(_, i)| i.clone()),
            );
        }
        if marked.is_empty() {
            return Ok(false);
        }
        let all = self.all_raw()?;
        let rows = fold_rows(&all);
        let mut todo = vec![id.clone()];
        let mut seen = std::collections::BTreeSet::new();
        while let Some(at) = todo.pop() {
            if marked.contains(&at) {
                return Ok(true);
            }
            if !seen.insert(at.clone()) {
                continue;
            }
            if let Some(r) = rows.iter().find(|r| r.id == at) {
                todo.extend(r.repeats.iter().chain(&r.parent).cloned());
            }
            todo.extend(
                all.iter()
                    .filter(|t| t.id == at)
                    .flat_map(|t| t.act.after().iter().cloned()),
            );
        }
        Ok(false)
    }

    fn marked(&self) -> anyhow::Result<std::collections::BTreeSet<TaskId>> {
        Ok(self.reduced.read_all()?.into_iter().map(|m| m.id).collect())
    }

    /// Every row, newest **activity** first.
    ///
    /// **O(history), and a turn does this more than once.** `all` parses every
    /// transition ever written; `rows` calls it, `board_for` calls `rows`, and
    /// `taken_rows` calls both -- so a turn reads the whole append-only store
    /// two or three times. Invisible at today's size and not free forever.
    /// Recorded rather than fixed: the answer is one read threaded through a
    /// turn, or a fold cached against `tip`, and neither is worth doing before
    /// the store is big enough to measure.
    pub(crate) fn rows_raw(&self) -> anyhow::Result<Vec<Row>> {
        Ok(fold_rows(&self.all_raw()?))
    }

    /// One row.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn row_raw(&self, id: &TaskId) -> anyhow::Result<Option<Row>> {
        Ok(self.rows_raw()?.into_iter().find(|r| &r.id == id))
    }

    /// What this party is on the hook for, **across every conversation**. This
    /// is what lets an agent be given work from a room it is not in.
    pub fn for_party(&self, who: &Party) -> anyhow::Result<Vec<Row>> {
        Ok(self
            .rows_raw()?
            .into_iter()
            .filter(|r| &r.addressee == who)
            .collect())
    }

    /// What this party asked for, across every conversation.
    pub fn posted_by(&self, who: &Party) -> anyhow::Result<Vec<Row>> {
        Ok(self
            .rows_raw()?
            .into_iter()
            .filter(|r| r.poster.as_ref() == Some(who))
            .collect())
    }

    /// **Everything associated with this conversation** — every task whose life
    /// has touched it, whether it was asked for here, reassigned here, worked
    /// here or finished here.
    ///
    /// Deliberately not "created here": a room that asked for something wants to
    /// know whether it got done, and a room that did the work should show what
    /// it did. Both are associated with it.
    ///
    /// Deliberately **not** every task addressed to a member of this room
    /// either. Scout may hold work from another conversation, and surfacing it
    /// here would move one room's business into another — an ADR 0001
    /// disclosure question, not a display convenience. An agent sees its own
    /// full load through [`Tasks::for_party`]. Whether a room should be able to
    /// see that a member is *busy* without seeing *with what* is an open
    /// product question.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn board_for_raw(&self, conv: &crate::ids::ConvId) -> anyhow::Result<Vec<Row>> {
        self.board_where_raw(|c| c == conv)
    }

    /// [`board_for_raw`](Self::board_for_raw) for every conversation `here` accepts
    /// (#567): one chat can have more than one name. A one-to-one is named by
    /// the addresses it was made with, so after a person's address moves, the
    /// rows raised before the move are under the old name and the rows since
    /// are under the new one.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn board_where_raw(
        &self,
        here: impl Fn(&crate::ids::ConvId) -> bool,
    ) -> anyhow::Result<Vec<Row>> {
        let touched: std::collections::BTreeSet<TaskId> = self
            .all_raw()?
            .into_iter()
            .filter(|t| here(&t.conv))
            .map(|t| t.id)
            .collect();
        Ok(self
            .rows_raw()?
            .into_iter()
            .filter(|r| touched.contains(&r.id))
            .collect())
    }

    /// **The rows touched in `conv`'s chat, under any name it has had**
    /// (#567, #572): [`board_where_raw`](Self::board_where_raw) with names compared by
    /// [`Humans::current_name`](crate::Humans::current_name).
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn board_in_raw(
        &self,
        conv: &crate::ids::ConvId,
        names: &crate::Humans,
    ) -> anyhow::Result<Vec<Row>> {
        let here = names.current_name(conv);
        self.board_where_raw(|c| names.current_name(c) == here)
    }

    /// Where a task has been. *"Who did this, and where"* — the query the whole
    /// separation exists to make answerable.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn history_raw(&self, id: &TaskId) -> anyhow::Result<Vec<Transition>> {
        Ok(self
            .all_raw()?
            .into_iter()
            .filter(|t| &t.id == id)
            .collect())
    }

    // **The raw readers, for tests only** (#1022). In a build that is not a
    // test they are `pub(crate)`, so outside vilago-core every read names its
    // viewer ([`Tasks::view`]) or its sweep ([`Tasks::sweep`]).
    #[cfg(any(test, feature = "test-support"))]
    pub fn all(&self) -> anyhow::Result<Vec<Transition>> {
        self.all_raw()
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn rows(&self) -> anyhow::Result<Vec<Row>> {
        self.rows_raw()
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn row(&self, id: &TaskId) -> anyhow::Result<Option<Row>> {
        self.row_raw(id)
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn board_for(&self, conv: &crate::ids::ConvId) -> anyhow::Result<Vec<Row>> {
        self.board_for_raw(conv)
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn board_where(
        &self,
        here: impl Fn(&crate::ids::ConvId) -> bool,
    ) -> anyhow::Result<Vec<Row>> {
        self.board_where_raw(here)
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn board_in(
        &self,
        conv: &crate::ids::ConvId,
        names: &crate::Humans,
    ) -> anyhow::Result<Vec<Row>> {
        self.board_in_raw(conv, names)
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn history(&self, id: &TaskId) -> anyhow::Result<Vec<Transition>> {
        self.history_raw(id)
    }
}

/// **Why [`Tasks::apply`] wrote nothing** (#1604).
#[derive(Debug)]
pub enum ApplyRefused {
    /// There is no such task: said apart from a refusal, as `task_act` says
    /// each.
    NoTask,
    /// Not allowed, in [`crate::authorize`]'s words or the state table's.
    Not(String),
    /// The store could not be read or written.
    Store(anyhow::Error),
}

impl std::fmt::Display for ApplyRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApplyRefused::NoTask => f.write_str("no such task"),
            ApplyRefused::Not(why) => f.write_str(why),
            ApplyRefused::Store(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for ApplyRefused {}

/// The stop of a guarded write (`append_if`, [`Tasks::apply`]): the row may
/// not be written as it is, or isn't there.
#[derive(Debug)]
struct Finished;

impl std::fmt::Display for Finished {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the row is finished")
    }
}

impl std::error::Error for Finished {}
