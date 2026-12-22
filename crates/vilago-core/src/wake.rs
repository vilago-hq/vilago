//! Who to wake when work moves, and **what it costs them**.
//!
//! [`crate::task::TaskAct::wakes`] says which *role* a transition concerns —
//! addressee, poster, nobody. That is a property of the act alone. Turning it
//! into "wake this instance, at this cost, once" needs the row (to know who
//! those roles are), the actor (so nobody wakes themselves) and the whole batch
//! (so five moves do not cost five interruptions).
//!
//! **Attention is the budgeted resource** (ADR 0002 §2), so this is the module
//! that spends it. A wake is not "send a message": it is a claim on a person or
//! an agent's turn, and the rung says how much.

use crate::event::Rung;
use crate::task::{Party, Pointer, Row, TaskAct, TaskId, Transition, Wakes};

/// One party to wake, once, for a reason a person could read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wake {
    pub who: Party,
    /// What moved. The most recent transition is what the wake is *about*;
    /// earlier ones for the same party are folded into `also`.
    pub task: TaskId,
    pub why: String,
    /// How much of their attention this is allowed to spend.
    pub rung: Rung,
    /// Other tasks that moved for this party in the same batch. Listed rather
    /// than delivered separately, because five wakes is five interruptions and
    /// the product exists to stop exactly that.
    pub also: Vec<TaskId>,
}

/// What a single act costs whoever it concerns.
///
/// **New work outranks news about old work.** Being given something to do needs
/// a turn; being told the thing you asked for is finished does not, and pushing
/// it as a message is how a board becomes chatter — the failure
/// [`TaskAct::wakes`] exists to prevent, one layer up.
///
/// **An agent hears an end through its round** (#884 PR 2), not this rung:
/// the glance stays the card's and the seat's.
fn rung_for(act: &TaskAct) -> Rung {
    match act {
        // You have been given work, or it has just become yours.
        // Allowed (#689): asked work its person said may be done is now yours.
        TaskAct::Created { .. } | TaskAct::Reassigned { .. } | TaskAct::Allowed { .. } => {
            Rung::Read
        }
        // An answer to something you asked for. Worth seeing, not worth
        // interrupting for: the state changed, and nothing is owed in reply.
        TaskAct::Closed { .. } | TaskAct::Declined { .. } | TaskAct::Failed { .. } => Rung::Glance,
        // Wakes::Nobody already covers these; the arm exists so a new variant
        // has to choose rather than inherit.
        TaskAct::Claimed | TaskAct::Cancelled { .. } | TaskAct::Reopened { .. } => Rung::Free,
        // A person's own date, Later and Now (#1022 PR 4).
        TaskAct::Edited { .. } | TaskAct::PutOff { .. } | TaskAct::BroughtBack => Rung::Free,
        // An offer and its answer (#1022 PR 7).
        TaskAct::Offered { .. } | TaskAct::OfferAnswered { .. } => Rung::Free,
        // **A note, or a comment from an older card** (#1071): read when the
        // task is worked, never a wake.
        TaskAct::Commented { .. } | TaskAct::Noted { .. } => Rung::Free,
        // **A wait and its reply** (#1337): the person is asked in the chat,
        // and the harness hands the row back.
        TaskAct::Waiting { .. } | TaskAct::Replied { .. } => Rung::Free,
        // **A mark and a pause** (#1649): the lane reorders itself. **A
        // hold** (#2256 PR 6): its agent's resume starts it.
        TaskAct::Marked { .. } | TaskAct::Paused { .. } | TaskAct::Held { .. } => Rung::Free,
        // **A tag** (#2080): a note's kind of act, never a wake.
        TaskAct::Tagged { .. } | TaskAct::Untagged { .. } => Rung::Free,
    }
}

fn describe(act: &TaskAct, id: &TaskId) -> String {
    match act {
        TaskAct::Created { verb, pointer, .. } => {
            format!("{:?} {} is yours ({})", verb, pointer.0, id.0)
        }
        TaskAct::Reassigned { .. } => format!("{} is now yours", id.0),
        TaskAct::Allowed { .. } => format!("{} is yours: your person said you may do it", id.0),
        // The files go on the CARD and in the row, not into a notification --
        // a wake is the cheapest rung that says the state changed, and a list
        // of paths in it would be the chatter the board exists to replace.
        TaskAct::Closed { note, .. } => finished(id, "was closed", note),
        TaskAct::Declined { note, .. } => finished(id, "was declined", note),
        TaskAct::Failed { note, .. } => finished(id, "failed", note),
        TaskAct::Cancelled {
            stopped_for: Some(_),
            note,
            ..
        } => finished(id, "was stopped", note),
        TaskAct::Cancelled { note, .. } => finished(id, "was cancelled", note),
        TaskAct::Reopened { note } => finished(id, "was reopened", note),
        TaskAct::Claimed => format!("{} was claimed", id.0),
        TaskAct::Edited { .. } => format!("{} was given a date", id.0),
        TaskAct::PutOff { .. } => format!("{} was put off", id.0),
        TaskAct::BroughtBack => format!("{} was brought back", id.0),
        TaskAct::Offered { .. } => format!("{} was offered to be taken", id.0),
        TaskAct::OfferAnswered { yes, .. } => format!(
            "{} had an offer {}",
            id.0,
            if *yes { "taken" } else { "turned down" }
        ),
        TaskAct::Commented { text } => format!("{} has a note: {text}", id.0),
        TaskAct::Noted { .. } => format!("{} has a new note", id.0),
        TaskAct::Waiting { .. } => format!("{} is waiting for a reply", id.0),
        TaskAct::Replied { .. } => format!("{} has its reply", id.0),
        TaskAct::Marked {
            level: Some(level), ..
        } => format!("{} was marked {}", id.0, level.as_str()),
        TaskAct::Marked { level: None, .. } => format!("{} was unmarked", id.0),
        TaskAct::Paused { for_task } => {
            format!("{} was paused for the stat task {}", id.0, for_task.0)
        }
        TaskAct::Held { why } => format!("{} was held: its agent was {why}", id.0),
        TaskAct::Tagged { tag } => format!("{} was tagged #{tag}", id.0),
        TaskAct::Untagged { tag } => format!("{} was untagged #{tag}", id.0),
    }
}

fn finished(id: &TaskId, what: &str, note: &Option<String>) -> String {
    match note {
        Some(n) => format!("{} {what}: {n}", id.0),
        None => format!("{} {what}", id.0),
    }
}

/// The wakes a batch of new transitions owes, **deduplicated per party**.
///
/// `rows` must be the folded state *after* the batch, because a wake targets
/// whoever the work is for **now** — a task reassigned twice in one batch wakes
/// only its final addressee, and waking the intermediate one would be work that
/// is no longer theirs.
pub fn wakes_for(batch: &[Transition], rows: &[Row]) -> Vec<Wake> {
    let mut out: Vec<Wake> = Vec::new();
    for tr in batch {
        let Some(row) = rows.iter().find(|r| r.id == tr.id) else {
            // A transition with no row is one whose Created we cannot see --
            // nothing to address a wake to.
            continue;
        };
        // **An approval row wakes nobody** (#840; deploy's review of #894,
        // P2.4): its person is asked by the harness, and what came of the
        // request reaches the agent as it always has, not through the row.
        if row.approval.is_some() || row.state == crate::task::State::Asked {
            continue;
        }
        // **Reopen on an agent's task, by its own person** (#1070, LLD
        // proposed 9): a work turn, with the notes added since. Anyone
        // else's wakes nobody: another person's agent works on its own
        // person's yes (#689).
        let reopened = matches!(
            (&tr.act, &tr.by, &row.addressee),
            (TaskAct::Reopened { .. }, Some(Party::Human { human: by }), Party::Agent { instance })
                if instance.human == *by
        );
        let who = match tr.act.wakes() {
            _ if reopened => row.addressee.clone(),
            Wakes::Addressee => row.addressee.clone(),
            Wakes::Poster => match &row.poster {
                Some(p) => p.clone(),
                None => continue,
            },
            Wakes::Nobody => continue,
        };
        // **Nobody wakes themselves.** An agent that posts work to itself, or
        // closes something it also asked for, would otherwise be handed a turn
        // to tell itself what it just did -- and since a turn can post work,
        // that is a loop with no stop in it.
        if tr.by.as_ref() == Some(&who) {
            continue;
        }
        let rung = if reopened {
            Rung::Read
        } else {
            rung_for(&tr.act)
        };
        if let Some(prev) = out.iter_mut().find(|w| w.who == who) {
            // Already waking them. Keep the most expensive rung and the newest
            // reason; the rest become a list.
            let older = std::mem::replace(&mut prev.task, tr.id.clone());
            if older != tr.id && !prev.also.contains(&older) {
                prev.also.push(older);
            }
            prev.why = describe(&tr.act, &tr.id);
            if rung > prev.rung {
                prev.rung = rung;
            }
        } else {
            out.push(Wake {
                who,
                task: tr.id.clone(),
                why: describe(&tr.act, &tr.id),
                rung,
                also: Vec::new(),
            });
        }
    }
    out
}

/// A pointer that names a file in this room's folder, normalised.
///
/// `docs/`, `src/` and `tmp/` are the three directories the layout gives a room
/// and the three the system prompt tells an agent about, so a pointer under one
/// of them is a path and anything else is not. `inbox/chat/` is the fourth
/// (#832): a copied attachment, where two rows on the same file queue in the
/// order asked for, and a row given to an agent outside the room gets the file
/// staged into its own inbox. The check is deliberately narrow:
/// `nytimes.com` and `chat://fruit-fly-joke-request` are real pointers on the
/// live board, they parse as relative paths, and nothing about them has an
/// order -- treating them as files would make two people asking about the same
/// website take turns.
pub fn room_file(p: &Pointer) -> Option<&str> {
    let s = p.0.trim().trim_start_matches("./");
    (s.starts_with("docs/")
        || s.starts_with("src/")
        || s.starts_with("tmp/")
        // #832: a copied attachment. `inbox/chat/` only -- `inbox/` also holds
        // one directory per NON-MEMBER (`<human>-<agent>`), and a row naming
        // somebody else's inbox is a pointer at a person's handoff, not a file
        // two rows can queue on.
        || s.starts_with("inbox/chat/"))
    .then_some(s)
}

/// The rows that must finish before this one is handed to anybody.
///
/// **Two rows naming the same file in the same room run in the order they were
/// asked for.** A row is held while any row asked for earlier, in the same
/// conversation, with the same pointer, has not reached a terminal state.
///
/// MEASURED, and the reason this exists: j1 created `#t31` (write
/// `src/primes-rs/main.rs`) and `#t32` (review `src/primes-rs/main.rs`) in one
/// tool call. Both wakes went out at once, pa read the file 13 seconds before
/// j1 wrote it, and `#t32` failed with "doesn't exist yet". j1 had said in the
/// room "once it lands I'll raise the review row for pa" -- it knew the order
/// and had no way to write it down.
///
/// **Ordering by ask, not by whether the file is on disk.** Checking existence
/// needs to know which row PRODUCES the file, or `#t31` -- whose whole job was
/// to create it -- waits for itself forever. Creation order needs no such
/// guess, cannot form a cycle, and also covers the case a file check misses: a
/// review of a file that exists and is about to be rewritten.
///
/// **And a row may say what it comes after, in as many words.**
///
/// The pointer rule is real and it is not enough: it only fires when two
/// pointers MATCH, and a pointer says what a row is ABOUT rather than what it
/// waits for. MEASURED 2026-09-17: scout split one job into six rows, five
/// pointing at `src/lantern-market/` and the packaging row at
/// `src/lantern-market/lantern-market.xdc`. Its own note said "once pieces 1-5
/// are closed". Different string, no wait, handed out beside the first piece --
/// and it failed reporting the precondition nothing had enforced. That
/// packaging pointer was *correct*; the two questions simply have different
/// answers.
///
/// **The two rules add rather than replace.** Both are real signals -- the same
/// file genuinely is a conflict, and a named row genuinely is a dependency --
/// and a union can only make a row wait longer, never shorter, which is the
/// direction a mistake should fall.
///
/// **A named row is named in any room** (#884); the same file is the same file
/// only in one. A row raised while working another person's request lives in
/// the agent's own one-to-one (#688), and its `after` names the room the work
/// came from -- `assign_task` only takes an id the agent may see.
///
/// **A row its agent stopped for its person** (#1296, step 5) is followed:
/// a row that names it waits on what replaced it, at the end of the chain of
/// replacements ([`Replaced`]), and the replacement takes its place in the
/// file's order. With nothing in its place it counts as open for the rows
/// that name it, and as ended for the rows on its file.
///
/// Returns them oldest first. Empty means nothing is in the way.
pub fn waiting_on(id: &TaskId, all: &[Transition], rows: &[Row]) -> Vec<TaskId> {
    let Some(mine) = created(id, all) else {
        return Vec::new();
    };
    let replaced = Replaced::on(rows);
    // Same room file, when there is one. A row pointing outside the room's
    // folder -- a URL, a chat reference -- has no file to queue on.
    let file = mine.act.pointer().and_then(room_file);
    let named = replaced.named_by(mine);
    let (at, at_here) = (replaced.place(mine, all), replaced.place_here(mine, all));
    let mut out: Vec<TaskId> = all
        .iter()
        .filter(|t| t.act.creates())
        .filter_map(|t| {
            let same_file = t.conv == mine.conv
                && file.is_some()
                && t.act.pointer().and_then(room_file) == file;
            if named.contains(&t.id) {
                (replaced.place(t, all) < at && replaced.named_open(&t.id, rows))
                    .then(|| t.id.clone())
            } else if same_file {
                // **On the file, by the room's own order** (deploy's review
                // of #1324, N2): see `Replaced::place_here`. **Never behind
                // a row that waits on this one by name** (its review of
                // #1327, H1): a row that named the one this replaced waits on
                // this, and the two would wait on each other.
                let waits_on_me = replaced.named_by(t).contains(&mine.id);
                (!waits_on_me && replaced.place_here(t, all) < at_here && still_open(&t.id, rows))
                    .then(|| t.id.clone())
            } else {
                None
            }
        })
        .collect();
    out.dedup();
    out
}

/// **The half of [`waiting_on`] a row asked for in as many words**: the rows
/// in its `after` that have not ended, oldest first.
///
/// Apart because the two halves are released differently (#884). Two rows on
/// one file are ordering, and the one in front may be abandoned, so a ceiling
/// hands the later one over in the end. A named row is a dependency: "after the
/// merge" can take hours, and handing the row out early starts it before what
/// it is after.
pub fn named_waits(id: &TaskId, all: &[Transition], rows: &[Row]) -> Vec<TaskId> {
    let Some(mine) = created(id, all) else {
        return Vec::new();
    };
    let replaced = Replaced::on(rows);
    let named = replaced.named_by(mine);
    earlier(mine, all, &replaced)
        .filter(|t| named.contains(&t.id))
        .filter(|t| replaced.named_open(&t.id, rows))
        .map(|t| t.id.clone())
        .collect()
}

/// A row this one named in `after`, and how it ended (#884).
#[derive(Clone, Debug, PartialEq)]
pub struct Waited {
    pub id: TaskId,
    /// The act that ended it -- `Closed`, `Declined`, `Failed` or `Cancelled`
    /// -- or `None` while it is open, including open again after a reopen.
    pub ended: Option<Transition>,
    /// **The row it named, when `id` replaced it** (#1296, step 5): its
    /// agent stopped that one for its person, and raised `id` in its place.
    pub instead_of: Option<TaskId>,
}

/// **How each row this one waited on ended**, oldest first, for the turn that
/// works it (#884).
///
/// A released row used to be handed out the same way however what it waited on
/// ended, and its turn worked as if that had succeeded. The cascade a cancel
/// needs is this: the waiting row's own agent reads "was cancelled" and decides
/// what its row should do. Named rows only -- a same-file wait is ordering, and
/// the row in front says nothing about this one's work.
///
/// **A stopped row is said as what replaced it** (#1296, step 5): by its id,
/// and how that ended -- never the stopped row's note.
pub fn what_it_waited_on(id: &TaskId, all: &[Transition], rows: &[Row]) -> Vec<Waited> {
    let Some(mine) = created(id, all) else {
        return Vec::new();
    };
    let replaced = Replaced::on(rows);
    let named = replaced.named_by(mine);
    earlier(mine, all, &replaced)
        .filter(|t| named.contains(&t.id))
        .map(|t| Waited {
            id: t.id.clone(),
            instead_of: mine
                .act
                .after()
                .iter()
                .find(|n| **n != t.id && replaced.standing_in(n) == t.id)
                .cloned(),
            ended: if replaced.named_open(&t.id, rows) {
                None
            } else {
                all.iter()
                    .rev()
                    .find(|e| e.id == t.id && ends(&e.act))
                    .cloned()
            },
        })
        .collect()
}

/// **The live rows that wait on `id` by name** (#1296, step 5), through any
/// replacements, oldest first: what a stop with nothing in its place keeps
/// waiting.
pub fn waits_named_on(id: &TaskId, all: &[Transition], rows: &[Row]) -> Vec<TaskId> {
    let replaced = Replaced::on(rows);
    let Some(theirs) = created(id, all) else {
        return Vec::new();
    };
    let at = replaced.place(theirs, all);
    all.iter()
        .filter(|t| t.act.creates() && replaced.place(t, all) > at)
        .filter(|t| replaced.named_by(t).contains(id))
        .filter(|t| still_open(&t.id, rows))
        .map(|t| t.id.clone())
        .collect()
}

/// **How far a chain of replacements is followed** (#1296, step 5). Each
/// replacement is created after the row it replaced, so a chain can't loop;
/// this bounds it anyway.
pub const REPLACEMENTS: usize = 8;

/// **The rows their agents stopped for their people** (#1296, step 5): each
/// by what replaced it, and those with nothing in their place, read once for
/// one question.
struct Replaced<'a> {
    /// Each stopped row, by what replaced it.
    of: std::collections::BTreeMap<&'a TaskId, &'a TaskId>,
    /// Each stopped row's replacement, by the row.
    by: std::collections::BTreeMap<&'a TaskId, &'a TaskId>,
    /// The rows stopped with nothing in their place.
    left: std::collections::BTreeSet<&'a TaskId>,
}

impl<'a> Replaced<'a> {
    fn on(rows: &'a [Row]) -> Self {
        let mut r = Replaced {
            of: Default::default(),
            by: Default::default(),
            left: Default::default(),
        };
        for row in rows {
            match row.stopped.as_ref().map(|s| &s.replaced_by) {
                Some(Some(with)) => {
                    r.of.insert(with, &row.id);
                    r.by.insert(&row.id, with);
                }
                Some(None) => {
                    r.left.insert(&row.id);
                }
                None => {}
            }
        }
        r
    }

    /// **What stands in for `id`**: the end of its chain of replacements, or
    /// `id` itself.
    fn standing_in(&self, id: &TaskId) -> TaskId {
        let mut at = id;
        for _ in 0..REPLACEMENTS {
            match self.by.get(at) {
                Some(next) => at = next,
                None => break,
            }
        }
        at.clone()
    }

    /// The rows `mine` names in its `after`, each as what stands in for it.
    fn named_by(&self, mine: &Transition) -> Vec<TaskId> {
        mine.act
            .after()
            .iter()
            .map(|n| self.standing_in(n))
            .collect()
    }

    /// **Where a row stands in the order rows are asked for**: its own
    /// `Created`'s seq, or for a replacement, the row it replaced's. So a
    /// replacement never waits on a row that waited on the one it replaced.
    fn place(&self, t: &Transition, all: &[Transition]) -> u64 {
        let mut at = &t.id;
        let mut seq = t.seq;
        for _ in 0..REPLACEMENTS {
            match self.of.get(at).and_then(|s| created(s, all)) {
                Some(stopped) => {
                    at = &stopped.id;
                    seq = stopped.seq;
                }
                None => break,
            }
        }
        seq
    }

    /// **[`place`](Self::place), for a room's file** (deploy's review of
    /// #1324, N2): a replacement stands at the place of the row it replaced
    /// only while that row is in its own room. Raised in the person's
    /// one-to-one for a row stopped in a group, it keeps its own place among
    /// that one-to-one's rows on the file, behind those asked for there
    /// before it. The named half still follows the chain across rooms.
    fn place_here(&self, t: &Transition, all: &[Transition]) -> u64 {
        let mut at = &t.id;
        let mut seq = t.seq;
        for _ in 0..REPLACEMENTS {
            match self.of.get(at).and_then(|s| created(s, all)) {
                Some(stopped) if stopped.conv == t.conv => {
                    at = &stopped.id;
                    seq = stopped.seq;
                }
                _ => break,
            }
        }
        seq
    }

    /// **Whether a named row is open for the rows that name it**: not ended,
    /// or stopped with nothing in its place.
    fn named_open(&self, id: &TaskId, rows: &[Row]) -> bool {
        self.left.contains(id) || still_open(id, rows)
    }
}

fn created<'a>(id: &TaskId, all: &'a [Transition]) -> Option<&'a Transition> {
    all.iter().find(|t| &t.id == id && t.act.creates())
}

/// The rows asked for before `mine`.
///
/// **Earlier, always.** This is what makes a cycle impossible rather than
/// something to detect: a row can only wait on one that already existed when it
/// was asked for. It bounds the named rows too, so `after: ["t99"]` on a row
/// created before t99 waits for nothing instead of waiting for ever.
///
/// **A replacement stands at the place of the row it replaced** (#1296, step
/// 5), on both sides of the comparison: see [`Replaced::place`].
fn earlier<'a>(
    mine: &'a Transition,
    all: &'a [Transition],
    replaced: &'a Replaced<'a>,
) -> impl Iterator<Item = &'a Transition> + 'a {
    let at = replaced.place(mine, all);
    all.iter()
        .filter(move |t| t.act.creates() && replaced.place(t, all) < at)
}

/// Not terminal, or not found -- a row the fold cannot see is treated as
/// unfinished, as it always was.
fn still_open(id: &TaskId, rows: &[Row]) -> bool {
    rows.iter()
        .find(|r| &r.id == id)
        .is_none_or(|r| !r.state.is_terminal())
}

fn ends(act: &TaskAct) -> bool {
    matches!(
        act,
        TaskAct::Closed { .. }
            | TaskAct::Declined { .. }
            | TaskAct::Failed { .. }
            | TaskAct::Cancelled { .. }
    )
}

/// How many interruptions a row survives before it is failed rather than tried
/// again.
///
/// **A restart loop is otherwise invisible.** A row whose work reliably kills
/// the process would be picked up at every boot for ever, and the only symptom
/// would be a harness that never settles. Three because two is a coincidence --
/// a deploy landing twice on one long row is ordinary -- and four is somebody
/// watching a loop they have already noticed.
pub const INTERRUPTIONS_BEFORE_GIVING_UP: usize = 3;

/// **How many times a row may change hands before a person is asked.**
///
/// A handed-on turn used to lose `assign_task` outright, which is one hop and
/// no more -- so a reviewer could read a change and had no way to send it back
/// to whoever wrote it. The loop needed a person at every bounce (#229).
///
/// The bound is right and the blunt version was not: an agent-to-agent chain
/// with nothing counting it is a runaway, which is why `Rotation` carries
/// `spoken_since_human`. That does not FORBID agents talking to each other; it
/// stops the chain once everyone has had a say and resets when a person
/// speaks. This is the same shape for the board.
///
/// **Twenty-four, chosen by the owner (2026-09-21), and it is a choice rather
/// than a derivation.** That is twelve full rounds: assign, send back, twelve
/// times over.
///
/// The number trades two things against each other. Low, and an ordinary
/// review that turns up something on the re-read runs out of budget and lands
/// on a person who did not need to see it -- which is the cost this constant
/// exists to avoid. High, and two agents that are not converging burn the
/// whole budget before anybody notices.
///
/// **This sits a long way towards permissive, deliberately.** The owner wants
/// the loop to finish on its own, and the budget is here to catch a runaway
/// rather than to referee a disagreement. Two agents that cannot settle a
/// change in twelve rounds have a problem no ceiling fixes.
///
/// It is the airbag, not the schedule. If rows routinely reach it, the thing
/// to fix is why two agents cannot settle a change, not this number. **What it
/// costs when it is wrong**: a provider call per hop, so a pathological loop
/// spends twenty-four of them before a person is asked -- which is the trade
/// being made, not an oversight.
pub const HANDOFFS_BEFORE_A_PERSON: usize = 24;

/// How many times this row has changed hands **since a person last touched
/// it**.
///
/// **Derived, with nothing kept beside it.** Every hand-off already writes a
/// transition carrying who did it and who it is now for, so the count is a
/// fold over what the store has -- the same trick `orphaned_claims` uses to
/// count interruptions without a counter of its own.
///
/// Three rules, and the middle one is the point:
///
/// - **A person touching the row resets it to zero.** That is
///   `Rotation::person_spoke` for the board: the budget exists to stop a chain
///   running unwatched, and a person is what "watched" means.
/// - **Handing a row to somebody else is a hop.** The actor and the addressee
///   differ.
/// - **Taking a row on for yourself is not.** `start_work`'s rows are an agent
///   assigning to itself out of its own triage, and a chain of one agent doing
///   its own work is not the shape being bounded.
pub fn handoffs_since_a_person(all: &[Transition], id: &TaskId) -> usize {
    let mut hops = 0;
    for t in all.iter().filter(|t| &t.id == id) {
        let to = match &t.act {
            TaskAct::Created { to, .. } | TaskAct::Reassigned { to, .. } => to,
            _ => continue,
        };
        match &t.by {
            Some(Party::Human { .. }) => hops = 0,
            Some(by) if by != to => hops += 1,
            _ => {}
        }
    }
    hops
}

/// Rows that somebody was working when the process stopped.
///
/// **At boot nothing is running, so a `Claimed` row is by definition
/// orphaned**: the turn that claimed it is gone with the process that held it.
/// No new state and no heuristic -- `Claimed` already means "somebody is on
/// it", and the only thing that was missing was anything writing it.
///
/// MEASURED 2026-09-16: a deploy landed three seconds into a walk. pa and j1
/// had answered, scout's turn died in flight, j2 was never offered one, and the
/// person saw one delivery mark and had to guess. Work turns lose the same way,
/// and more expensively -- a row nobody is working still reads as somebody's.
///
/// Returns `(to wake again, to give up on)`. A row found in flight
/// [`INTERRUPTIONS_BEFORE_GIVING_UP`] times since it last opened is given up
/// on: this boot is one, and each [`resumed`] mark since it opened is a boot
/// before it that handed it back.
///
/// **Counted by those marks, and nothing else** (#1530, B5). This used to
/// count every `Claimed`, on the premise that each restart adds one. None
/// did: a resumed row is `Claimed` already, so its turn claims nothing, and a
/// row that kept ending the process was worked again at every boot. And an
/// agent's own `claim`s were counted, so one restart could give up on a row.
pub fn orphaned_claims(all: &[Transition], rows: &[Row]) -> (Vec<TaskId>, Vec<TaskId>) {
    let (mut again, mut enough) = (Vec::new(), Vec::new());
    // **Walked in the order the rows were ASKED FOR**, not whatever order the
    // fold returns them in. A restart hands several rows back at once, and they
    // should go out the way the pointer wait orders them -- oldest first --
    // rather than in an order that changes between runs.
    for created in all.iter().filter(|t| t.act.creates()) {
        let Some(row) = rows.iter().find(|r| r.id == created.id) else {
            continue;
        };
        if row.state != crate::task::State::Claimed {
            continue;
        }
        // A row addressed to a person was not being worked by a process, so
        // nothing about it was interrupted.
        if !matches!(row.addressee, Party::Agent { .. }) {
            continue;
        }
        // Since it last opened: a reopened row starts again.
        let resumes = all.iter().filter(|t| t.id == row.id).fold(0, |n, t| {
            if resumed(t) {
                n + 1
            } else if t
                .act
                .state()
                .is_some_and(|s| s != crate::task::State::Claimed)
            {
                0
            } else {
                n
            }
        });
        if resumes + 1 >= INTERRUPTIONS_BEFORE_GIVING_UP {
            enough.push(row.id.clone());
        } else {
            again.push(row.id.clone());
        }
    }
    (again, enough)
}

/// **A restart's mark on a row it handed back** (#1530, B5): the `Claimed`
/// with no actor that boot's recovery writes on a row it found in flight,
/// before it hands it to its agent again. A work turn's claim, and an
/// agent's own `claim`, name their actor, so neither is one. What
/// [`orphaned_claims`] counts.
pub fn resumed(t: &Transition) -> bool {
    matches!(t.act, TaskAct::Claimed) && t.by.is_none()
}

/// Rows that were assigned and never handed to anybody.
///
/// **The other half of what a restart loses, and the half nothing was
/// catching.** [`orphaned_claims`] covers a row whose turn had STARTED: it is
/// `Claimed`, and `Claimed` at boot means the process holding it is gone. A row
/// that was assigned but whose turn had not started yet leaves no such trace.
/// The wake that would have started it is spawned into a task, and that task
/// waits on the agent's work lane for the row's room -- in memory. If the agent
/// is busy there when the row is released, the wake sits in that queue, and a
/// restart takes it with no record anywhere that it existed.
///
/// The row is then `Open`, addressed to an agent, with nothing in front of it,
/// and **nothing will ever pick it up**: the wake cursor has advanced past its
/// creation, so `deliver_wakes` will not see it again either.
///
/// MEASURED 2026-09-17. scout raised six rows; j1 closed the first and was
/// handed the second, which queued behind the turn j1 was already running. A
/// deploy restarted the harness three minutes later. `#t88` has been Open ever
/// since, and `#t89`, `#t90` and `#t91` are held behind it for ever, because a
/// row that never terminates never releases what waits on it. Four of six
/// pieces dead, with a scaffold and a package on disk and no game between them.
///
/// **An Open row addressed to an agent is always owed a turn.** An agent does
/// not consider a row and leave it; being addressed IS the instruction, which
/// is why `Created` wakes the addressee. So there is no heuristic here: if it
/// is Open, addressed to an agent, and waiting on nothing, the turn it was owed
/// never happened.
///
/// **Except another person's agent's row reopened without that person's yes**
/// (#689; #1530, S4): `wakes_for` owed it no turn, and handing it out here
/// would get round the ask.
///
/// A row addressed to a PERSON is left alone -- that reaches them through their
/// PA and no turn is owed.
///
/// **Boot only, which is a real limit.** A wake lost to a panic mid-session
/// strands its row until the next restart rather than for ever. That is the
/// same bound [`orphaned_claims`] has, and the same one a periodic sweep would
/// lift for both.
pub fn unhanded(all: &[Transition], rows: &[Row]) -> Vec<TaskId> {
    let mut out = Vec::new();
    // Asked-for order, the same as `orphaned_claims` and for the same reason:
    // a restart hands several back at once and they should go out the way the
    // pointer wait orders them, not however the fold happened to return them.
    for created in all.iter().filter(|t| t.act.creates()) {
        let Some(row) = rows.iter().find(|r| r.id == created.id) else {
            continue;
        };
        if row.state != crate::task::State::Open {
            continue;
        }
        if !matches!(row.addressee, Party::Agent { .. }) {
            continue;
        }
        // Held rows are not lost, they are waiting. Handing one out here would
        // undo the ordering the board just spent a field recording.
        if !waiting_on(&row.id, all, rows).is_empty() {
            continue;
        }
        // **Nor is a row reopened without its person's yes** (#689; #1530,
        // S4): `wakes_for` wakes nobody for it, and nothing was lost.
        if reopened_without_their_yes(row, all) {
            continue;
        }
        out.push(row.id.clone());
    }
    out
}

/// **Whether `row` is open because somebody reopened it whose reopen needs
/// its agent's person's yes** (#1530, S4): its last move that set a state is
/// a `Reopened` by such a party. One from before [`crate::authorize`]
/// refused them, still in a store; the harness's own (no actor) is not one.
fn reopened_without_their_yes(row: &Row, all: &[Transition]) -> bool {
    let last = all
        .iter()
        .rev()
        .find(|t| t.id == row.id && t.act.state().is_some());
    matches!(
        last,
        Some(Transition { act: TaskAct::Reopened { .. }, by: Some(by), .. })
            if crate::task::reopen_needs_their_yes(row, by).is_some()
    )
}

/// **How long a row must have sat still before this process can say nothing
/// in it is going to act on the row.**
///
/// The two lists this filters are exact at BOOT, where nothing is running.
/// Mid-session they are not: a row can be `Claimed` by a turn that is still
/// going, and a row can be `Open` with the wake that starts it already queued
/// on its agent's lane. The agent-busy test below covers both while the work
/// is in this process's hands; this covers the window before it gets there --
/// a row created and not yet woken, a row handed to a lane in the same tick.
///
/// Five minutes, and it is a floor rather than a measurement: the failure it
/// is bounding took twenty-five minutes to matter and nobody noticed until
/// they were asked (#61), so being late by five is not the cost. Being early
/// is -- a row acted on while something is still on its way to it is a second
/// turn on one piece of work.
pub const STRANDED_AFTER_SECS: u64 = 300;

/// Of `ids`, the rows that nothing in this process is going to reach.
///
/// **The mid-session half of [`orphaned_claims`] and [`unhanded`].** Both of
/// those rest on a certainty that only holds at boot -- *"at boot nothing is
/// running"* -- and neither is safe to run against a live harness on its own:
/// a `Claimed` row is usually somebody working normally, and an `Open` one can
/// have its wake already queued.
///
/// Two filters restore the certainty, and they cover different windows:
///
/// - **`busy`** is every agent with a work turn running or queued here. One
///   harness holds the home (`hold_the_home`), so this process's own knowledge
///   is complete: an agent that is not in this list has nothing of its own
///   coming. Per AGENT rather than per row or room, which is conservative in
///   the safe direction -- an agent working row X is not asked about row Y,
///   in any room, until all its work here drains -- and it converges, because
///   the work does drain.
/// - **`cutoff`** is the window before work reaches a lane at all. A row is
///   created, and the wake that starts it is queued at the END of the walk
///   that created it; in between, its agent can be idle and the row looks
///   abandoned. Without this, the sweep would race every ordinary handoff.
pub fn stranded_since(
    all: &[Transition],
    rows: &[Row],
    ids: &[TaskId],
    busy: &[crate::InstanceKey],
    cutoff: u64,
) -> Vec<TaskId> {
    ids.iter()
        .filter(|id| {
            let Some(row) = rows.iter().find(|r| &&r.id == id) else {
                return false;
            };
            let Party::Agent { instance } = &row.addressee else {
                return false;
            };
            if busy.contains(instance) {
                return false;
            }
            // **The LAST thing that happened to this row**, not when it was
            // created: a row claimed a minute ago has been around for hours,
            // and asking the wrong question here would sweep a live claim the
            // moment its row was old.
            all.iter()
                .filter(|t| &&t.id == id)
                .map(|t| t.at)
                .max()
                .is_some_and(|last| last <= cutoff)
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{ConvId, HumanId, InstanceKey};
    use crate::task::{NewRow, Pointer, Tasks, Verb};

    /// **A comment is a note** (#1070 PR 2b): an agent woken by one written
    /// before notes is told the task has a note. An agent's wake keeps the
    /// id: it acts on the task by it.
    #[test]
    fn a_comment_is_described_as_a_note() {
        let id = TaskId("t1".into());
        assert_eq!(
            describe(
                &TaskAct::Commented {
                    text: "and towing".into()
                },
                &id
            ),
            "t1 has a note: and towing"
        );
    }

    fn agent(n: &str) -> Party {
        Party::Agent {
            instance: InstanceKey::new("yuki", n),
        }
    }

    fn tmp() -> std::path::PathBuf {
        crate::test_support::scratch("vilagowake")
    }

    fn store() -> Tasks {
        Tasks::open(&tmp()).unwrap()
    }

    /// **An approval row wakes nobody** (#840; deploy's review of #894,
    /// P2.4): its person is asked by the harness, beside the chat question,
    /// and what came of the request reaches the agent as it always has --
    /// the install, the change, the invite -- not through this row. Raised
    /// or closed, no turn. A plain row in the same batch still wakes.
    #[test]
    fn an_approval_row_wakes_nobody() {
        let t = store();
        let crew = ConvId("crew".into());
        let yuki = Party::Human {
            human: HumanId("yuki".into()),
        };
        let made = t
            .create_checked(
                NewRow {
                    conv: crew.clone(),
                    by: Some(agent("j1")),
                    verb: Verb::Decide,
                    pointer: Pointer::new("ripgrep").unwrap(),
                    to: yuki.clone(),
                    title: Some("install ripgrep".into()),
                    approval: Some("installs:1".into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        t.append(
            &made.id,
            &crew,
            Some(yuki),
            TaskAct::Closed {
                note: Some("allowed".into()),
                files: Vec::new(),
                decided: true,
                links: Vec::new(),
            },
        )
        .unwrap();
        let plain = t
            .create(NewRow {
                conv: crew.clone(),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("#1").unwrap(),
                to: agent("j2"),
                ..Default::default()
            })
            .unwrap();
        let wakes = wakes_for(&t.all().unwrap(), &t.rows().unwrap());
        assert_eq!(
            wakes.iter().map(|w| (&w.who, &w.task)).collect::<Vec<_>>(),
            vec![(&agent("j2"), &plain.id)],
            "{wakes:?}"
        );
    }

    /// Build a store holding one row claimed by `j1`, and rewrite the
    /// timestamps so the row's last move was `age` seconds ago.
    ///
    /// The transitions are rewritten rather than the clock moved, because
    /// `stranded_since` takes the cutoff as an argument precisely so this can
    /// be tested without one.
    fn a_claimed_row(age: u64) -> (Vec<Transition>, Vec<Row>, u64) {
        let t = store();
        let made = t
            .create(NewRow {
                conv: ConvId("room1".into()),
                by: Some(agent("j2")),
                verb: Verb::Do,
                pointer: Pointer::new("#1").unwrap(),
                to: agent("j1"),
                ..Default::default()
            })
            .unwrap();
        t.append(
            &made.id,
            &ConvId("room1".into()),
            Some(agent("j1")),
            TaskAct::Claimed,
        )
        .unwrap();
        let mut all = t.all().unwrap();
        let now = 1_000_000u64;
        // Created well before the claim, so a test can tell the two apart.
        all[0].at = now - age - 10_000;
        all[1].at = now - age;
        (all, t.rows().unwrap(), now)
    }

    /// **A claim nobody is holding, old enough that nothing is on its way to
    /// it.** The shape #61 was filed for: MEASURED 2026-09-18, j1 worked #t189
    /// for 473 seconds and passed without calling `task_act`, leaving the row
    /// Claimed with nothing holding it for twenty-five minutes.
    #[test]
    fn a_claim_nobody_is_holding_is_stranded() {
        let (all, rows, now) = a_claimed_row(STRANDED_AFTER_SECS + 60);
        let (again, _) = orphaned_claims(&all, &rows);
        assert_eq!(again.len(), 1, "the row is claimed and was never given up");
        let got = stranded_since(&all, &rows, &again, &[], now - STRANDED_AFTER_SECS);
        assert_eq!(got, again);
    }

    /// **An agent with work queued or running is left alone**, whichever of
    /// its rows the sweep is asking about. Conservative on purpose: an agent
    /// working row X is not asked about row Y until its queue drains, and the
    /// queue does drain.
    #[test]
    fn a_row_whose_agent_is_busy_is_not_stranded() {
        let (all, rows, now) = a_claimed_row(STRANDED_AFTER_SECS + 60);
        let (again, _) = orphaned_claims(&all, &rows);
        let got = stranded_since(
            &all,
            &rows,
            &again,
            &[InstanceKey::new("yuki", "j1")],
            now - STRANDED_AFTER_SECS,
        );
        assert!(got.is_empty(), "a live turn's row must not be swept");
        // Somebody ELSE being busy says nothing about this row.
        let got = stranded_since(
            &all,
            &rows,
            &again,
            &[InstanceKey::new("yuki", "j2")],
            now - STRANDED_AFTER_SECS,
        );
        assert_eq!(got.len(), 1);
    }

    /// **A row that has just moved is not stranded**, which is the window
    /// between a row reaching its state and the path that would act on it
    /// being registered.
    #[test]
    fn a_row_that_moved_a_moment_ago_is_left_alone() {
        let (all, rows, now) = a_claimed_row(5);
        let (again, _) = orphaned_claims(&all, &rows);
        let got = stranded_since(&all, &rows, &again, &[], now - STRANDED_AFTER_SECS);
        assert!(
            got.is_empty(),
            "a claim five seconds old is somebody working"
        );
    }

    /// **The age is of the LAST thing that happened to the row, not of the
    /// row.** A row asked for yesterday and claimed a minute ago is being
    /// worked; reading the creation time would sweep it the moment it was old.
    #[test]
    fn the_age_that_counts_is_the_last_move_not_the_creation() {
        // Created ~2.8 hours before the claim by `a_claimed_row`, claimed five
        // seconds ago.
        let (all, rows, now) = a_claimed_row(5);
        assert!(
            all[0].at < now - STRANDED_AFTER_SECS,
            "the fixture's row is old enough to be swept if creation were read"
        );
        let (again, _) = orphaned_claims(&all, &rows);
        assert!(stranded_since(&all, &rows, &again, &[], now - STRANDED_AFTER_SECS).is_empty());
    }

    /// A row addressed to a PERSON is nobody's turn, so it cannot be stranded
    /// work. `orphaned_claims` already skips these; this says the filter does
    /// not put one back.
    #[test]
    fn a_row_addressed_to_a_person_is_never_swept() {
        let t = store();
        let made = t
            .create(NewRow {
                conv: ConvId("room1".into()),
                by: Some(agent("j1")),
                verb: Verb::Answer,
                pointer: Pointer::new("#2").unwrap(),
                to: Party::Human {
                    human: HumanId("yuki".into()),
                },
                ..Default::default()
            })
            .unwrap();
        let all = t.all().unwrap();
        let rows = t.rows().unwrap();
        let got = stranded_since(&all, &rows, &[made.id], &[], u64::MAX);
        assert!(got.is_empty());
    }

    /// **A review that can be sent back**, which is the loop #229 is about:
    /// j2 hands a PR to j1, j1 sends the fix back, j2 hands it on again. Under
    /// the old one-hop bound the second of those was impossible and a person
    /// had to carry every finding by hand.
    #[test]
    fn a_row_can_be_handed_back_and_forth_and_the_count_follows_it() {
        let t = store();
        let room = ConvId("room1".into());
        // j2 raises the row for ITSELF -- its own triage, not a hand-off.
        let made = t
            .create(NewRow {
                conv: room.clone(),
                by: Some(agent("j2")),
                verb: Verb::Do,
                pointer: Pointer::new("#1").unwrap(),
                to: agent("j2"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            handoffs_since_a_person(&t.all().unwrap(), &made.id),
            0,
            "taking a row on for yourself is not a hand-off"
        );

        // j2 -> j1: the review. One hop.
        t.append(
            &made.id,
            &room,
            Some(agent("j2")),
            TaskAct::reassigned(agent("j1")),
        )
        .unwrap();
        assert_eq!(handoffs_since_a_person(&t.all().unwrap(), &made.id), 1);

        // j1 -> j2: the fix. The hop the old bound made impossible.
        t.append(
            &made.id,
            &room,
            Some(agent("j1")),
            TaskAct::reassigned(agent("j2")),
        )
        .unwrap();
        assert_eq!(handoffs_since_a_person(&t.all().unwrap(), &made.id), 2);
    }

    /// **A person touching the row resets the budget**, which is
    /// `Rotation::person_spoke` for the board. Without it a long-lived row
    /// eventually cannot move at all.
    #[test]
    fn a_person_touching_the_row_resets_the_budget() {
        let t = store();
        let room = ConvId("room1".into());
        let made = t
            .create(NewRow {
                conv: room.clone(),
                by: Some(agent("j2")),
                verb: Verb::Do,
                pointer: Pointer::new("#1").unwrap(),
                to: agent("j1"),
                ..Default::default()
            })
            .unwrap();
        for _ in 0..4 {
            t.append(
                &made.id,
                &room,
                Some(agent("j1")),
                TaskAct::reassigned(agent("j2")),
            )
            .unwrap();
            t.append(
                &made.id,
                &room,
                Some(agent("j2")),
                TaskAct::reassigned(agent("j1")),
            )
            .unwrap();
        }
        let before = handoffs_since_a_person(&t.all().unwrap(), &made.id);
        assert!(before > 4, "the chain ran: {before}");

        let yuki = Party::Human {
            human: HumanId("yuki".into()),
        };
        t.append(
            &made.id,
            &room,
            Some(yuki),
            TaskAct::reassigned(agent("j2")),
        )
        .unwrap();
        assert_eq!(
            handoffs_since_a_person(&t.all().unwrap(), &made.id),
            0,
            "a person spoke, so the budget starts again"
        );
    }

    /// The ceiling is reachable, and reaching it is what hands the row to a
    /// person. Walked hop by hop rather than asserted at the end, so a change
    /// to what counts as a hop shows up here.
    #[test]
    fn the_budget_runs_out_after_the_ceiling() {
        let t = store();
        let room = ConvId("room1".into());
        let made = t
            .create(NewRow {
                conv: room.clone(),
                by: Some(agent("j2")),
                verb: Verb::Do,
                pointer: Pointer::new("#1").unwrap(),
                to: agent("j2"),
                ..Default::default()
            })
            .unwrap();
        let (mut from, mut to) = ("j2", "j1");
        for expected in 1..=HANDOFFS_BEFORE_A_PERSON {
            t.append(
                &made.id,
                &room,
                Some(agent(from)),
                TaskAct::reassigned(agent(to)),
            )
            .unwrap();
            assert_eq!(
                handoffs_since_a_person(&t.all().unwrap(), &made.id),
                expected
            );
            std::mem::swap(&mut from, &mut to);
        }
        assert_eq!(
            handoffs_since_a_person(&t.all().unwrap(), &made.id),
            HANDOFFS_BEFORE_A_PERSON,
            "at the ceiling, which is where `assign_task` goes away"
        );
    }

    #[test]
    fn the_attention_ladder_is_ordered_cheapest_first() {
        // wakes_for folds several notices into one and keeps the most expensive
        // rung. That fold is only correct if the ladder is ordered, and the
        // order comes from the declaration order of the enum -- so reordering
        // the variants would silently invert which notice wins.
        assert!(Rung::Free < Rung::Glance);
        assert!(Rung::Glance < Rung::Read);
        assert!(Rung::Read < Rung::Interrupt);
    }

    #[test]
    fn new_work_wakes_its_addressee_and_costs_a_read() {
        let t = store();
        let tr = t
            .create(NewRow {
                conv: ConvId("room1".into()),
                by: Some(agent("j2")),
                verb: Verb::Review,
                pointer: Pointer::new("#42").unwrap(),
                to: agent("j1"),
                ..Default::default()
            })
            .unwrap();
        let w = wakes_for(&[tr], &t.rows().unwrap());
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].who, agent("j1"));
        assert_eq!(w[0].rung, Rung::Read, "being given work needs a turn");
    }

    #[test]
    fn a_completion_wakes_the_poster_at_a_glance_not_an_interrupt() {
        // Completion is a state transition, never an answerable message. If it
        // cost the same as new work, a board would become chatter -- which is
        // the whole thing the wake ruling exists to prevent.
        let t = store();
        let made = t
            .create(NewRow {
                conv: ConvId("room1".into()),
                by: Some(agent("j2")),
                verb: Verb::Do,
                pointer: Pointer::new("#1").unwrap(),
                to: agent("j1"),
                ..Default::default()
            })
            .unwrap();
        let done = t
            .append(
                &made.id,
                &ConvId("room2".into()),
                Some(agent("j1")),
                TaskAct::Closed {
                    decided: false,
                    note: Some("done".into()),
                    files: Vec::new(),
                    links: Vec::new(),
                },
            )
            .unwrap();
        let w = wakes_for(&[done], &t.rows().unwrap());
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].who, agent("j2"), "the poster is told");
        assert_eq!(w[0].rung, Rung::Glance);
        assert!(w[0].why.contains("done"), "{}", w[0].why);
    }

    #[test]
    fn claiming_wakes_nobody() {
        let t = store();
        let made = t
            .create(NewRow {
                conv: ConvId("r".into()),
                by: Some(agent("j2")),
                verb: Verb::Do,
                pointer: Pointer::new("#1").unwrap(),
                to: agent("j1"),
                ..Default::default()
            })
            .unwrap();
        let claim = t
            .append(
                &made.id,
                &ConvId("r".into()),
                Some(agent("j1")),
                TaskAct::Claimed,
            )
            .unwrap();
        assert!(wakes_for(&[claim], &t.rows().unwrap()).is_empty());
    }

    #[test]
    fn nobody_wakes_themselves() {
        // An agent posting work to itself would otherwise be handed a turn to
        // tell itself what it just did -- and a turn can post work, so that is
        // a loop with no stop in it.
        let t = store();
        let tr = t
            .create(NewRow {
                conv: ConvId("r".into()),
                by: Some(agent("j2")),
                verb: Verb::Do,
                pointer: Pointer::new("#1").unwrap(),
                to: agent("j2"),
                ..Default::default()
            })
            .unwrap();
        assert!(
            wakes_for(&[tr], &t.rows().unwrap()).is_empty(),
            "self-assignment must not wake"
        );
    }

    #[test]
    fn five_moves_for_one_party_cost_one_wake() {
        // Five wakes is five interruptions, which is the product's own failure
        // mode. They fold into one, and the others are listed.
        let t = store();
        let mut batch = Vec::new();
        for i in 0..5 {
            batch.push(
                t.create(NewRow {
                    conv: ConvId("r".into()),
                    by: Some(agent("j2")),
                    verb: Verb::Do,
                    pointer: Pointer::new(format!("#{i}")).unwrap(),
                    to: agent("j1"),
                    ..Default::default()
                })
                .unwrap(),
            );
        }
        let w = wakes_for(&batch, &t.rows().unwrap());
        assert_eq!(w.len(), 1, "one party, one wake");
        assert_eq!(w[0].also.len(), 4, "the rest are listed, not delivered");
    }

    #[test]
    fn a_batch_that_mixes_news_and_new_work_costs_the_higher_rung() {
        let t = store();
        let mine = t
            .create(NewRow {
                conv: ConvId("r".into()),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("#old").unwrap(),
                to: agent("j2"),
                ..Default::default()
            })
            .unwrap();
        // scout finishes j1's task -> pa gets news (Glance)
        let closed = t
            .append(
                &mine.id,
                &ConvId("r".into()),
                Some(agent("j2")),
                TaskAct::Closed {
                    decided: false,
                    note: None,
                    files: Vec::new(),
                    links: Vec::new(),
                },
            )
            .unwrap();
        // and scout also hands pa new work -> Read
        let fresh = t
            .create(NewRow {
                conv: ConvId("r".into()),
                by: Some(agent("j2")),
                verb: Verb::Do,
                pointer: Pointer::new("#new").unwrap(),
                to: agent("j1"),
                ..Default::default()
            })
            .unwrap();
        let w = wakes_for(&[closed, fresh], &t.rows().unwrap());
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].rung, Rung::Read, "the expensive rung wins the fold");
    }

    #[test]
    fn a_task_reassigned_twice_wakes_only_who_holds_it_now() {
        // rows are folded AFTER the batch, so the wake goes to whoever the work
        // is for now. Waking the intermediate holder would hand somebody a turn
        // about work that is no longer theirs.
        let t = store();
        let made = t
            .create(NewRow {
                conv: ConvId("r".into()),
                by: Some(agent("j2")),
                verb: Verb::Do,
                pointer: Pointer::new("#1").unwrap(),
                to: agent("j1"),
                ..Default::default()
            })
            .unwrap();
        let moved = t
            .append(
                &made.id,
                &ConvId("r".into()),
                Some(agent("j2")),
                TaskAct::reassigned(agent("j3")),
            )
            .unwrap();
        let w = wakes_for(&[made, moved], &t.rows().unwrap());
        assert_eq!(w.len(), 1, "only the current holder: {w:?}");
        assert_eq!(w[0].who, agent("j3"));
    }

    #[test]
    fn a_human_addressee_is_a_wake_too() {
        // Asking a person to decide something is the point of half the board.
        // Delivering it is the PA's job; producing it is this module's.
        let t = store();
        let tr = t
            .create(NewRow {
                conv: ConvId("r".into()),
                by: Some(agent("j2")),
                verb: Verb::Decide,
                pointer: Pointer::new("#budget").unwrap(),
                to: Party::Human {
                    human: HumanId("yuki".into()),
                },
                ..Default::default()
            })
            .unwrap();
        let w = wakes_for(&[tr], &t.rows().unwrap());
        assert_eq!(
            w[0].who,
            Party::Human {
                human: HumanId("yuki".into())
            }
        );
    }
}

#[cfg(test)]
mod waits {
    use super::*;
    use crate::ids::{ConvId, InstanceKey};
    use crate::task::{NewRow, Pointer, Tasks, Verb};

    fn agent(n: &str) -> Party {
        Party::Agent {
            instance: InstanceKey::new("yuki", n),
        }
    }

    fn store() -> Tasks {
        Tasks::open(&crate::test_support::scratch("vilagowait")).unwrap()
    }

    /// Replays the trace this rule was written for, 2026-09-15 22:49:38.
    #[test]
    fn a_review_waits_for_the_row_that_writes_the_file() {
        let t = store();
        let room = ConvId("room1".into());
        let write = t
            .create(NewRow {
                conv: room.clone(),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("src/primes-rs/main.rs").unwrap(),
                to: agent("j1"),
                ..Default::default()
            })
            .unwrap();
        let review = t
            .create(NewRow {
                conv: room.clone(),
                by: Some(agent("j1")),
                verb: Verb::Review,
                pointer: Pointer::new("src/primes-rs/main.rs").unwrap(),
                to: agent("pa"),
                ..Default::default()
            })
            .unwrap();

        let (all, rows) = (t.all().unwrap(), t.rows().unwrap());
        assert_eq!(
            waiting_on(&review.id, &all, &rows),
            vec![write.id.clone()],
            "the review must wait for the row that writes the file"
        );
        // THE DEADLOCK CHECK. The row whose job is to create the file names a
        // file that does not exist; if the rule looked at the disk it would
        // hold this one too and neither would ever run.
        assert!(
            waiting_on(&write.id, &all, &rows).is_empty(),
            "the earliest row on a pointer is never held"
        );

        t.append(
            &write.id,
            &room,
            Some(agent("j1")),
            TaskAct::Closed {
                decided: false,
                note: None,
                files: vec!["src/primes-rs/main.rs".into()],
                links: Vec::new(),
            },
        )
        .unwrap();
        assert!(
            waiting_on(&review.id, &t.all().unwrap(), &t.rows().unwrap()).is_empty(),
            "closing the writing row releases the review"
        );
    }

    #[test]
    fn a_failed_row_releases_what_was_waiting_on_it() {
        // Terminal, not successful. A row held behind work that failed is a row
        // nobody would ever see again -- and `Failed` and `Declined` are the two
        // states most likely to need somebody.
        let t = store();
        let room = ConvId("room1".into());
        let first = t
            .create(NewRow {
                conv: room.clone(),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("docs/plan.md").unwrap(),
                to: agent("j1"),
                ..Default::default()
            })
            .unwrap();
        let second = t
            .create(NewRow {
                conv: room.clone(),
                by: Some(agent("j1")),
                verb: Verb::Review,
                pointer: Pointer::new("docs/plan.md").unwrap(),
                to: agent("pa"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            waiting_on(&second.id, &t.all().unwrap(), &t.rows().unwrap()).len(),
            1
        );
        t.append(
            &first.id,
            &room,
            Some(agent("j1")),
            TaskAct::Failed {
                note: None,
                files: Vec::new(),
            },
        )
        .unwrap();
        assert!(waiting_on(&second.id, &t.all().unwrap(), &t.rows().unwrap()).is_empty());
    }

    #[test]
    fn pointers_that_are_not_room_files_have_no_order() {
        // Both of these are on the live board: #t14 and #t24 are `find_out
        // nytimes.com`. Two people asking about the same website are not two
        // people editing the same file, and making the second wait for the
        // first would be a delay with nothing behind it.
        let t = store();
        let room = ConvId("room1".into());
        for who in ["j1", "pa"] {
            t.create(NewRow {
                conv: room.clone(),
                by: Some(agent("j2")),
                verb: Verb::FindOut,
                pointer: Pointer::new("nytimes.com").unwrap(),
                to: agent(who),
                ..Default::default()
            })
            .unwrap();
        }
        let (all, rows) = (t.all().unwrap(), t.rows().unwrap());
        for tr in &all {
            assert!(waiting_on(&tr.id, &all, &rows).is_empty(), "{:?}", tr.id);
        }
    }

    #[test]
    fn the_same_file_in_another_room_is_another_file() {
        // Each room has its own folder, so `docs/plan.md` in two rooms is two
        // paths on disk. Ordering across them would make one room's work wait
        // on a room it cannot see.
        let t = store();
        let ptr = || Pointer::new("docs/plan.md").unwrap();
        t.create(NewRow {
            conv: ConvId("room1".into()),
            by: Some(agent("j1")),
            verb: Verb::Do,
            pointer: ptr(),
            to: agent("j1"),
            ..Default::default()
        })
        .unwrap();
        let there = t
            .create(NewRow {
                conv: ConvId("room2".into()),
                by: Some(agent("j1")),
                verb: Verb::Review,
                pointer: ptr(),
                to: agent("pa"),
                ..Default::default()
            })
            .unwrap();
        assert!(waiting_on(&there.id, &t.all().unwrap(), &t.rows().unwrap()).is_empty());
    }

    #[test]
    fn three_rows_on_one_file_queue_behind_each_other() {
        // t26/t27/t28 on the live board: one `do` and two `review`s, all on
        // src/primes/main.go. The third waits for both, and the list is oldest
        // first so a held row can say what it is behind.
        let t = store();
        let room = ConvId("room1".into());
        let ids: Vec<_> = (0..3)
            .map(|i| {
                t.create(NewRow {
                    conv: room.clone(),
                    by: Some(agent("j1")),
                    verb: if i == 0 { Verb::Do } else { Verb::Review },
                    pointer: Pointer::new("src/primes/main.go").unwrap(),
                    to: agent("pa"),
                    ..Default::default()
                })
                .unwrap()
                .id
            })
            .collect();
        let (all, rows) = (t.all().unwrap(), t.rows().unwrap());
        assert!(waiting_on(&ids[0], &all, &rows).is_empty());
        assert_eq!(waiting_on(&ids[1], &all, &rows), vec![ids[0].clone()]);
        assert_eq!(
            waiting_on(&ids[2], &all, &rows),
            vec![ids[0].clone(), ids[1].clone()]
        );
    }
}

/// **What a restart does about work that was in flight.**
#[cfg(test)]
mod orphans {
    use super::*;
    use crate::ids::{ConvId, InstanceKey};
    use crate::task::{NewRow, Pointer, Tasks, Verb};

    fn agent(n: &str) -> Party {
        Party::Agent {
            instance: InstanceKey::new("yuki", n),
        }
    }

    fn store() -> Tasks {
        Tasks::open(&crate::test_support::scratch("vilagoorph")).unwrap()
    }

    fn row(t: &Tasks, to: Party) -> TaskId {
        t.create(NewRow {
            conv: ConvId("room1".into()),
            by: Some(agent("j1")),
            verb: Verb::Do,
            pointer: Pointer::new("src/x.rs").unwrap(),
            to,
            ..Default::default()
        })
        .unwrap()
        .id
    }

    fn claim(t: &Tasks, id: &TaskId, by: Party) {
        t.append(id, &ConvId("room1".into()), Some(by), TaskAct::Claimed)
            .unwrap();
    }

    fn split(t: &Tasks) -> (Vec<String>, Vec<String>) {
        let (a, e) = orphaned_claims(&t.all().unwrap(), &t.rows().unwrap());
        (
            a.iter().map(|i| i.0.clone()).collect(),
            e.iter().map(|i| i.0.clone()).collect(),
        )
    }

    /// **Open and Claimed are the distinction this function rests on**, and it
    /// is about which function does the work rather than about whether the row
    /// is owed a turn. An Open row addressed to an agent IS picked back up --
    /// by [`unhanded`], which was written after a restart stranded four of them
    /// -- and this one must leave it alone, or the same row is worked twice.
    #[test]
    fn a_row_nobody_had_started_is_not_this_functions_business() {
        let t = store();
        row(&t, agent("pa"));
        assert_eq!(split(&t), (vec![], vec![]));
    }

    /// At boot nothing is running, so a Claimed row is by definition orphaned.
    #[test]
    fn a_row_somebody_was_working_is_picked_up_again() {
        let t = store();
        let id = row(&t, agent("pa"));
        claim(&t, &id, agent("pa"));
        assert_eq!(split(&t), (vec!["t1".to_string()], vec![]));
    }

    /// A row that finished is not in flight, whatever happened before it.
    #[test]
    fn a_row_that_reached_a_terminal_state_is_left_alone() {
        let t = store();
        let id = row(&t, agent("pa"));
        claim(&t, &id, agent("pa"));
        t.append(
            &id,
            &ConvId("room1".into()),
            Some(agent("pa")),
            TaskAct::Closed {
                decided: false,
                note: None,
                files: Vec::new(),
                links: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(split(&t), (vec![], vec![]));
    }

    /// A row addressed to a PERSON was never being worked by a process, so
    /// nothing about it was interrupted and nothing should wake them for it.
    #[test]
    fn a_row_waiting_on_a_person_is_not_a_dropped_turn() {
        let t = store();
        let id = row(
            &t,
            Party::Human {
                human: crate::ids::HumanId("yuki".into()),
            },
        );
        claim(&t, &id, agent("j1"));
        assert_eq!(split(&t), (vec![], vec![]));
    }

    /// What boot's recovery writes on a row it hands back (#1530, B5).
    fn resume(t: &Tasks, id: &TaskId) {
        t.append(id, &ConvId("room1".into()), None, TaskAct::Claimed)
            .unwrap();
    }

    /// **The loop bound.** A row whose work reliably kills the process would be
    /// picked up at every boot for ever, and the only symptom would be a
    /// harness that never settles. Each boot that hands it back marks it
    /// (#1530, B5), so the count is already in the store: the third boot to
    /// find it in flight gives up on it.
    #[test]
    fn a_row_interrupted_too_often_is_given_up_on_rather_than_retried() {
        let t = store();
        let id = row(&t, agent("pa"));
        claim(&t, &id, agent("pa"));
        for boot in 1..=INTERRUPTIONS_BEFORE_GIVING_UP {
            let (again, enough) = split(&t);
            if boot < INTERRUPTIONS_BEFORE_GIVING_UP {
                assert_eq!(again, vec!["t1".to_string()], "boot {boot} should retry");
                assert!(enough.is_empty(), "boot {boot}");
                resume(&t, &id);
            } else {
                assert!(again.is_empty(), "boot {boot} should stop retrying");
                assert_eq!(enough, vec!["t1".to_string()], "boot {boot}");
            }
        }
    }

    /// **Only a restart's mark counts** (#1530, B5): its agent's own claims,
    /// however many, are no restarts, and a row reopened since is counted
    /// again from its reopen.
    #[test]
    fn only_a_restarts_mark_counts_and_a_reopen_starts_the_count_again() {
        let t = store();
        let id = row(&t, agent("pa"));
        for _ in 0..INTERRUPTIONS_BEFORE_GIVING_UP + 2 {
            claim(&t, &id, agent("pa"));
        }
        assert_eq!(
            split(&t),
            (vec!["t1".to_string()], vec![]),
            "its own claims"
        );
        for _ in 1..INTERRUPTIONS_BEFORE_GIVING_UP {
            resume(&t, &id);
        }
        assert_eq!(split(&t), (vec![], vec!["t1".to_string()]), "restarts");
        t.append(
            &id,
            &ConvId("room1".into()),
            Some(agent("j1")),
            TaskAct::Reopened { note: None },
        )
        .unwrap();
        claim(&t, &id, agent("pa"));
        assert_eq!(
            split(&t),
            (vec!["t1".to_string()], vec![]),
            "counted again from its reopen"
        );
    }

    /// Several rooms and several agents at once: everything in flight comes
    /// back, and nothing else does.
    #[test]
    fn every_dropped_row_comes_back_and_only_those() {
        let t = store();
        let working = row(&t, agent("pa"));
        claim(&t, &working, agent("pa"));
        let also = row(&t, agent("j2"));
        claim(&t, &also, agent("j2"));
        row(&t, agent("scout"));
        let (again, enough) = split(&t);
        assert_eq!(again, vec!["t1".to_string(), "t3".to_string()]);
        assert!(enough.is_empty());
    }
}

/// **The fold is an attention budget, and an agent has no attention.**
#[cfg(test)]
mod folding {
    use super::*;
    use crate::ids::{ConvId, HumanId, InstanceKey};
    use crate::task::{NewRow, Pointer, Tasks, Verb};

    fn agent(n: &str) -> Party {
        Party::Agent {
            instance: InstanceKey::new("yuki", n),
        }
    }

    fn store() -> Tasks {
        Tasks::open(&crate::test_support::scratch("vilagofold")).unwrap()
    }

    fn three_for(to: Party) -> (Vec<Transition>, Vec<Row>) {
        let t = store();
        let mut batch = Vec::new();
        for i in 0..3 {
            batch.push(
                t.create(NewRow {
                    conv: ConvId("room1".into()),
                    by: Some(agent("scout")),
                    verb: Verb::Do,
                    pointer: Pointer::new(format!("src/{i}.rs")).unwrap(),
                    to: to.clone(),
                    ..Default::default()
                })
                .unwrap(),
            );
        }
        (batch, t.rows().unwrap())
    }

    /// MEASURED 2026-09-16 21:56: scout created #t63 and #t64 for j1 in one
    /// triage call. j1 worked t64; #t63 was never given a turn and sat Claimed
    /// for fourteen minutes on a live process.
    ///
    /// The wake itself is still ONE -- the fold is not undone here, because the
    /// rung and the reason are about the party. What matters is that every row
    /// is still NAMED, so the deliverer can give an agent a turn for each.
    #[test]
    fn a_folded_wake_still_names_every_row_it_folded() {
        let (batch, rows) = three_for(agent("j1"));
        let w = wakes_for(&batch, &rows);
        assert_eq!(w.len(), 1, "one party, one wake");

        let mut all: Vec<&str> = w[0].also.iter().map(|t| t.0.as_str()).collect();
        all.push(w[0].task.0.as_str());
        all.sort();
        assert_eq!(
            all,
            vec!["t1", "t2", "t3"],
            "nothing may be dropped: {all:?}"
        );
    }

    /// The newest is the wake's own task and the displaced ones are `also`, so
    /// a deliverer running `also` then `task` runs them oldest first -- the
    /// order they were asked for, which is the rule the pointer wait uses too.
    #[test]
    fn the_wakes_own_task_is_the_newest_so_also_then_task_is_oldest_first() {
        let (batch, rows) = three_for(agent("j1"));
        let w = &wakes_for(&batch, &rows)[0];
        assert_eq!(w.task.0, "t3", "the newest is the reason for the wake");
        assert_eq!(
            w.also.iter().map(|t| t.0.as_str()).collect::<Vec<_>>(),
            vec!["t1", "t2"],
            "and the rest are in the order they were asked for"
        );
    }

    /// **The human half is untouched.** Five rows for a person is still one
    /// interruption: "five wakes is five interruptions, which is the thing this
    /// product exists to stop". A person has attention to spend; an agent has
    /// turns to run, and a turn costs the room nothing.
    #[test]
    fn a_person_still_gets_one_wake_for_three_rows() {
        let (batch, rows) = three_for(Party::Human {
            human: HumanId("yuki".into()),
        });
        let w = wakes_for(&batch, &rows);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].also.len(), 2, "listed, not delivered one by one");
        assert!(matches!(w[0].who, Party::Human { .. }));
    }
}

/// **Saying what a row comes after, instead of hoping the pointers match.**
#[cfg(test)]
mod saying_what_it_comes_after {
    use super::*;
    use crate::ids::ConvId;
    use crate::task::{Party, Pointer, TaskAct, Verb};

    fn made(seq: u64, id: &str, pointer: &str, after: &[&str]) -> Transition {
        Transition {
            id: TaskId(id.into()),
            seq,
            at: seq,
            conv: ConvId("crew2".into()),
            by: None,
            act: TaskAct::Created {
                follows: Vec::new(),
                within: None,
                approval: None,
                title: None,
                verb: Verb::Do,
                pointer: Pointer(pointer.into()),
                to: Party::Agent {
                    instance: crate::InstanceKey::new("yuki", "j1"),
                },
                note: None,
                after: after.iter().map(|a| TaskId((*a).into())).collect(),
                for_whom: None,
                asked: false,
                opens: None,
                choices: None,
                due: None,
                notes: None,
                repeat: None,
                repeats: None,
                parent: None,
                titled_by: None,
                raised_from: None,
                from_their_words: false,
                tags: Vec::new(),
            },
        }
    }

    fn done(seq: u64, id: &str) -> Transition {
        Transition {
            id: TaskId(id.into()),
            seq,
            at: seq,
            conv: ConvId("crew2".into()),
            by: None,
            act: TaskAct::Closed {
                decided: false,
                note: None,
                files: Vec::new(),
                links: Vec::new(),
            },
        }
    }

    /// **Grouped by id before folding**, which is `Row::fold`'s contract: it
    /// walks whatever it is given and the first `Created` makes the row. Handed
    /// the whole store, every row comes back wearing the FIRST task's history --
    /// a helper that silently makes every fixture mean something else.
    fn rows(all: &[Transition]) -> Vec<Row> {
        let mut ids: Vec<TaskId> = all.iter().map(|t| t.id.clone()).collect();
        ids.sort();
        ids.dedup();
        ids.iter()
            .filter_map(|i| {
                let mine: Vec<&Transition> = all.iter().filter(|t| &t.id == i).collect();
                Row::fold(mine, i)
            })
            .collect()
    }

    fn held(id: &str, all: &[Transition]) -> Vec<String> {
        waiting_on(&TaskId(id.into()), all, &rows(all))
            .iter()
            .map(|i| i.0.clone())
            .collect()
    }

    /// `made`, in another room.
    fn made_in(conv: &str, seq: u64, id: &str, pointer: &str, after: &[&str]) -> Transition {
        Transition {
            conv: ConvId(conv.into()),
            ..made(seq, id, pointer, after)
        }
    }

    fn ended(seq: u64, id: &str, act: TaskAct) -> Transition {
        Transition {
            act,
            ..done(seq, id)
        }
    }

    fn named(id: &str, all: &[Transition]) -> Vec<String> {
        named_waits(&TaskId(id.into()), all, &rows(all))
            .iter()
            .map(|i| i.0.clone())
            .collect()
    }

    /// **A named row is named by id, in any room** (#884). A row raised
    /// while working another person's request lives in the agent's own
    /// one-to-one (#688), so its `after` named a row in the room the work
    /// came from -- and was silently dropped, because the rule also asked for
    /// the same room. `assign_task` only accepts an id the agent may see.
    #[test]
    fn a_row_waits_for_a_named_row_in_another_room() {
        let all = vec![
            made_in("family", 1, "t1", "src/release/", &[]),
            made_in("seat-j1", 2, "t2", "docs/notes.md", &["t1"]),
        ];
        assert_eq!(held("t2", &all), vec!["t1"]);
        assert_eq!(named("t2", &all), vec!["t1"]);
    }

    /// **The same file in another room is still another file**: only the
    /// named half crosses rooms.
    #[test]
    fn the_same_file_in_another_room_still_does_not_wait() {
        let all = vec![
            made_in("family", 1, "t1", "src/a.rs", &[]),
            made_in("seat-j1", 2, "t2", "src/a.rs", &[]),
        ];
        assert!(held("t2", &all).is_empty());
    }

    /// **The named half alone**, so the ceiling can tell the two apart.
    #[test]
    fn named_waits_leaves_out_the_same_file_rule() {
        let all = vec![
            made(1, "t1", "src/a.js", &[]),
            made(2, "t2", "docs/plan.md", &[]),
            made(3, "t3", "src/a.js", &["t2"]),
        ];
        assert_eq!(held("t3", &all), vec!["t1", "t2"]);
        assert_eq!(named("t3", &all), vec!["t2"]);
        let all = [all, vec![done(4, "t2")]].concat();
        assert!(named("t3", &all).is_empty(), "t2 ended");
        assert_eq!(held("t3", &all), vec!["t1"], "t1 still holds it by file");
    }

    /// **How each named row ended**, oldest first: the act that ended it, or
    /// nothing while it is open.
    #[test]
    fn what_it_waited_on_says_how_each_named_row_ended() {
        let all = vec![
            made(1, "t1", "src/release/", &[]),
            made(2, "t2", "docs/a.md", &[]),
            made(3, "t3", "docs/b.md", &[]),
            made(4, "t4", "docs/notes.md", &["t1", "t2", "t3"]),
            ended(
                5,
                "t1",
                TaskAct::Failed {
                    note: Some("CI is red".into()),
                    files: Vec::new(),
                },
            ),
            ended(6, "t3", TaskAct::cancelled(None)),
        ];
        let got = what_it_waited_on(&TaskId("t4".into()), &all, &rows(&all));
        assert_eq!(
            got.iter().map(|w| w.id.0.as_str()).collect::<Vec<_>>(),
            vec!["t1", "t2", "t3"]
        );
        assert_eq!(got[0].ended.as_ref().map(|t| t.seq), Some(5));
        assert_eq!(got[1].ended, None, "t2 is still open");
        assert!(matches!(
            got[2].ended.as_ref().map(|t| &t.act),
            Some(TaskAct::Cancelled { .. })
        ));
    }

    /// **Reopened since it ended**: open again, so no ending is reported.
    #[test]
    fn a_named_row_reopened_since_has_not_ended() {
        let all = vec![
            made(1, "t1", "src/release/", &[]),
            made(2, "t2", "docs/notes.md", &["t1"]),
            done(3, "t1"),
            ended(4, "t1", TaskAct::Reopened { note: None }),
        ];
        let got = what_it_waited_on(&TaskId("t2".into()), &all, &rows(&all));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].ended, None);
    }

    /// A same-file wait is ordering, not dependency: nothing to report.
    #[test]
    fn a_same_file_wait_is_not_something_it_waited_on() {
        let all = vec![
            made(1, "t1", "src/a.js", &[]),
            made(2, "t2", "src/a.js", &[]),
            done(3, "t1"),
        ];
        assert!(what_it_waited_on(&TaskId("t2".into()), &all, &rows(&all)).is_empty());
    }

    /// **The defect, in the shape it occurred.** MEASURED 2026-09-17: scout
    /// split one job into six rows. Five pointed at `src/lantern-market/` and
    /// chained correctly. The packaging row pointed at
    /// `src/lantern-market/lantern-market.xdc` -- a DIFFERENT string -- and its
    /// note said "once pieces 1-5 are closed". Nothing enforced that, so it was
    /// handed out beside the first piece and failed reporting the very
    /// precondition that had been written down in prose.
    ///
    /// Note the packaging pointer was *right*: the `.xdc` is what that row
    /// produces. The pointer answers "what is this about", and that is simply a
    /// different question from "what does this wait for".
    #[test]
    fn a_row_on_a_different_file_waits_when_it_says_it_does() {
        let all = vec![
            made(87, "t87", "src/lantern-market/", &[]),
            made(88, "t88", "src/lantern-market/", &[]),
            made(92, "t92", "src/lantern-market/lantern-market.xdc", &[]),
        ];
        assert_eq!(held("t92", &all), Vec::<String>::new(), "the old behaviour");

        let all = vec![
            made(87, "t87", "src/lantern-market/", &[]),
            made(88, "t88", "src/lantern-market/", &[]),
            made(
                92,
                "t92",
                "src/lantern-market/lantern-market.xdc",
                &["t87", "t88"],
            ),
        ];
        assert_eq!(held("t92", &all), vec!["t87", "t88"]);
    }

    /// **The two rules add rather than replace.** Both are real signals, and a
    /// union can only make a row wait longer -- the direction a mistake should
    /// fall.
    #[test]
    fn the_pointer_rule_still_applies_alongside_a_named_row() {
        let all = vec![
            made(1, "t1", "src/a.js", &[]),
            made(2, "t2", "docs/plan.md", &[]),
            // Same file as t1 AND names t2.
            made(3, "t3", "src/a.js", &["t2"]),
        ];
        assert_eq!(held("t3", &all), vec!["t1", "t2"], "both, oldest first");
    }

    /// A row released the moment what it waited for is finished -- and not
    /// before. This is the whole behaviour, so it is asserted on both sides.
    #[test]
    fn it_waits_until_the_named_row_is_terminal_and_not_after() {
        let mut all = vec![
            made(1, "t1", "docs/spec.md", &[]),
            made(2, "t2", "lantern.xdc", &["t1"]),
        ];
        assert_eq!(held("t2", &all), vec!["t1"]);
        all.push(done(3, "t1"));
        assert_eq!(held("t2", &all), Vec::<String>::new());
    }

    /// **A cycle cannot be formed, rather than being detected.** A row may only
    /// wait on one that already existed when it was asked for, so there is no
    /// graph to walk and no deadlock to find.
    #[test]
    fn a_row_cannot_wait_on_itself_or_on_anything_later() {
        // Naming itself.
        let all = vec![made(1, "t1", "docs/a.md", &["t1"])];
        assert_eq!(held("t1", &all), Vec::<String>::new());

        // Naming each other.
        let all = vec![
            made(1, "t1", "docs/a.md", &["t2"]),
            made(2, "t2", "docs/b.md", &["t1"]),
        ];
        assert_eq!(
            held("t1", &all),
            Vec::<String>::new(),
            "t2 did not exist yet"
        );
        assert_eq!(held("t2", &all), vec!["t1"], "and t1 did");
    }

    /// An id nothing knows holds nothing. `waiting_on` treats a row it cannot
    /// find as unfinished, which is right for one that exists and would be a
    /// permanent stall for one that never did -- so the seq rule covers it here,
    /// and `assign_task` refuses it at the point where somebody can be told.
    #[test]
    fn an_unknown_id_does_not_stall_the_row_for_ever() {
        let all = vec![made(1, "t1", "docs/a.md", &["t999"])];
        assert_eq!(held("t1", &all), Vec::<String>::new());
    }

    /// #832: a row may name a copied attachment. Two rows on the same
    /// `inbox/chat/` file in one room run in the order they were asked for --
    /// the ordering rule that #832's two orphan rows had no way to get.
    #[test]
    fn two_rows_on_one_copied_attachment_run_in_the_order_asked() {
        let p = "inbox/chat/2026-10-05-3f9a2c-notes.zip";
        let all = vec![made(1, "t1", p, &[]), made(2, "t2", p, &[])];
        assert_eq!(
            held("t2", &all),
            vec!["t1"],
            "the second waits for the first"
        );
        assert!(held("t1", &all).is_empty(), "the first waits for nothing");
    }

    /// Other agents' inboxes stay out: only `inbox/chat/` is a room file.
    #[test]
    fn a_pointer_into_another_agents_inbox_has_no_order() {
        let p = Pointer::new("inbox/yuki-j1/notes.zip").unwrap();
        assert!(room_file(&p).is_none());
    }

    /// A row pointing outside the room's folder has no file to queue on, and
    /// must still be able to wait on a named row.
    #[test]
    fn a_pointer_that_is_not_a_room_file_can_still_name_what_it_waits_for() {
        let all = vec![
            made(1, "t1", "src/x.js", &[]),
            made(2, "t2", "https://github.com/hiroyuki/euler/pull/3", &["t1"]),
        ];
        assert_eq!(held("t2", &all), vec!["t1"]);
    }

    /// `id`, stopped by its agent for Yuki, `with` in its place.
    fn stopped(seq: u64, id: &str, with: Option<&str>) -> Transition {
        ended(
            seq,
            id,
            TaskAct::Cancelled {
                note: Some("j1 stopped it for Yuki".into()),
                stopped_for: Some(crate::HumanId("yuki".into())),
                replaced_by: with.map(|w| TaskId(w.into())),
            },
        )
    }

    fn ids(v: Vec<TaskId>) -> Vec<String> {
        v.into_iter().map(|i| i.0).collect()
    }

    /// **A row that named a stopped one waits on what replaced it** (#1296,
    /// step 5), until that ends, and is told it took the stopped row's place.
    #[test]
    fn a_named_wait_follows_a_stop_to_its_replacement() {
        let all = vec![
            made(1, "t1", "docs/a.md", &[]),
            made(2, "t2", "docs/b.md", &["t1"]),
            made(3, "t3", "docs/c.md", &[]),
            stopped(4, "t1", Some("t3")),
        ];
        assert_eq!(held("t2", &all), vec!["t3"]);
        assert_eq!(
            named("t2", &all),
            vec!["t3"],
            "a named wait, with no ceiling"
        );
        let got = what_it_waited_on(&TaskId("t2".into()), &all, &rows(&all));
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(
            (
                got[0].id.0.as_str(),
                got[0].instead_of.as_ref().map(|i| i.0.as_str())
            ),
            ("t3", Some("t1"))
        );
        assert_eq!(got[0].ended, None, "the replacement is still open");
        let all = [all, vec![done(5, "t3")]].concat();
        assert!(held("t2", &all).is_empty(), "the replacement ended");
        let got = what_it_waited_on(&TaskId("t2".into()), &all, &rows(&all));
        assert_eq!(got[0].ended.as_ref().map(|t| t.seq), Some(5));
    }

    /// **A withdraw after a stop keeps the replacement** (deploy's review of
    /// #1324, H2): #t1 is stopped with #t3 in its place, then a stale card's
    /// Withdraw ends #t1 again. #t2, which named #t1, still waits on #t3.
    #[test]
    fn a_withdraw_after_a_stop_keeps_the_replacement() {
        let all = vec![
            made(1, "t1", "docs/a.md", &[]),
            made(2, "t2", "docs/b.md", &["t1"]),
            made(3, "t3", "docs/c.md", &[]),
            stopped(4, "t1", Some("t3")),
            ended(5, "t1", TaskAct::cancelled(None)),
        ];
        assert_eq!(held("t2", &all), vec!["t3"], "released by the withdraw");
    }

    /// **On the file, a replacement takes the stopped row's place only in its
    /// room** (deploy's review of #1324, N2): #t12 is stopped in the crew,
    /// and #t14 raised in its place in Yuki's one-to-one, on the same file as
    /// #t13, asked there before it. #t14 waits for #t13, by that room's order,
    /// and #t13 doesn't wait for #t14.
    #[test]
    fn a_replacement_in_another_room_keeps_its_own_place_on_the_file() {
        let f = "docs/report.md";
        let all = vec![
            made_in("crew", 12, "t12", f, &[]),
            made_in("dm", 13, "t13", f, &[]),
            made_in("dm", 14, "t14", f, &[]),
            stopped(15, "t12", Some("t14")),
        ];
        assert_eq!(held("t14", &all), vec!["t13"]);
        assert!(held("t13", &all).is_empty(), "{:?}", held("t13", &all));
    }

    /// **And no cycle when the follow-up named the stopped row** (deploy's
    /// review of #1327, H1): #t13, in Yuki's one-to-one on the crew's file,
    /// names #t12, and #t14 replaces #t12 there. #t13 waits on #t14 by name,
    /// and #t14 doesn't wait on #t13 by the file.
    #[test]
    fn a_replacement_doesnt_wait_on_a_row_that_waits_on_it_by_name() {
        let f = "docs/report.md";
        let all = vec![
            made_in("crew", 12, "t12", f, &[]),
            made_in("dm", 13, "t13", f, &["t12"]),
            made_in("dm", 14, "t14", f, &[]),
            stopped(15, "t12", Some("t14")),
        ];
        assert!(held("t14", &all).is_empty(), "{:?}", held("t14", &all));
        assert_eq!(held("t13", &all), vec!["t14"]);
    }

    /// **Deploy's case** (its review of #1318, H-B): #t12 and #t13 share a
    /// file, and #t13 names #t12. #t12 is stopped with #t14 on the same file.
    /// #t14 takes #t12's place, so it waits on nothing, and #t13 runs after it
    /// -- with no ceiling reached.
    #[test]
    fn a_replacement_on_the_same_file_takes_the_stopped_rows_place() {
        let f = "docs/report.md";
        let all = vec![
            made(12, "t12", f, &[]),
            made(13, "t13", f, &["t12"]),
            made(14, "t14", f, &[]),
            stopped(15, "t12", Some("t14")),
        ];
        assert!(held("t14", &all).is_empty(), "{:?}", held("t14", &all));
        assert_eq!(held("t13", &all), vec!["t14"]);
        let all = [all, vec![done(16, "t14")]].concat();
        assert!(held("t13", &all).is_empty());
        // And a row asked for on the file between them waits behind the
        // replacement too.
        let all = vec![
            made(12, "t12", f, &[]),
            made(13, "t13", f, &[]),
            made(14, "t14", f, &[]),
            stopped(15, "t12", Some("t14")),
        ];
        assert_eq!(held("t13", &all), vec!["t14"]);
    }

    /// **A stopped replacement is followed to the end of its chain.**
    #[test]
    fn a_stopped_replacement_is_followed_to_the_end_of_the_chain() {
        let all = vec![
            made(1, "t1", "docs/a.md", &[]),
            made(2, "t2", "docs/b.md", &["t1"]),
            made(3, "t3", "docs/c.md", &[]),
            stopped(4, "t1", Some("t3")),
            made(5, "t5", "docs/d.md", &[]),
            stopped(6, "t3", Some("t5")),
        ];
        assert_eq!(held("t2", &all), vec!["t5"]);
        let got = what_it_waited_on(&TaskId("t2".into()), &all, &rows(&all));
        assert_eq!(
            (
                got[0].id.0.as_str(),
                got[0].instead_of.as_ref().map(|i| i.0.as_str())
            ),
            ("t5", Some("t1"))
        );
        assert_eq!(
            ids(waits_named_on(&TaskId("t5".into()), &all, &rows(&all))),
            vec!["t2"],
            "what waits on the end of the chain"
        );
    }

    /// **With nothing in its place, a stopped row holds the rows that name
    /// it** -- its agent decides about them -- **and lets go of its file**.
    #[test]
    fn a_stop_with_nothing_in_its_place_holds_what_names_it_and_frees_its_file() {
        let all = vec![
            made(1, "t1", "docs/a.md", &[]),
            made(2, "t2", "docs/b.md", &["t1"]),
            made(3, "t3", "docs/a.md", &[]),
        ];
        assert_eq!(
            ids(waits_named_on(&TaskId("t1".into()), &all, &rows(&all))),
            vec!["t2"]
        );
        let all = [all, vec![stopped(4, "t1", None)]].concat();
        assert_eq!(held("t2", &all), vec!["t1"]);
        assert_eq!(named("t2", &all), vec!["t1"], "a named wait: no ceiling");
        assert!(held("t3", &all).is_empty(), "on its file, it ended");
        let got = what_it_waited_on(&TaskId("t2".into()), &all, &rows(&all));
        assert_eq!(
            (got[0].ended.clone(), got[0].instead_of.clone()),
            (None, None)
        );
    }
}

/// **Rows that were assigned and never handed to anybody.**
#[cfg(test)]
mod work_that_never_started {
    use super::*;
    use crate::ids::ConvId;
    use crate::task::{Party, Pointer, State, TaskAct, Verb};

    fn to_agent() -> Party {
        Party::Agent {
            instance: crate::InstanceKey::new("yuki", "j1"),
        }
    }

    fn made_for(seq: u64, id: &str, pointer: &str, to: Party, after: &[&str]) -> Transition {
        Transition {
            id: TaskId(id.into()),
            seq,
            at: seq,
            conv: ConvId("crew2".into()),
            by: None,
            act: TaskAct::Created {
                follows: Vec::new(),
                within: None,
                approval: None,
                title: None,
                verb: Verb::Do,
                pointer: Pointer(pointer.into()),
                to,
                note: None,
                after: after.iter().map(|a| TaskId((*a).into())).collect(),
                for_whom: None,
                asked: false,
                opens: None,
                choices: None,
                due: None,
                notes: None,
                repeat: None,
                repeats: None,
                parent: None,
                titled_by: None,
                raised_from: None,
                from_their_words: false,
                tags: Vec::new(),
            },
        }
    }

    fn made(seq: u64, id: &str, pointer: &str) -> Transition {
        made_for(seq, id, pointer, to_agent(), &[])
    }

    fn act(seq: u64, id: &str, act: TaskAct) -> Transition {
        Transition {
            id: TaskId(id.into()),
            seq,
            at: seq,
            conv: ConvId("crew2".into()),
            by: None,
            act,
        }
    }

    fn closed(seq: u64, id: &str) -> Transition {
        act(
            seq,
            id,
            TaskAct::Closed {
                decided: false,
                note: None,
                files: Vec::new(),
                links: Vec::new(),
            },
        )
    }

    /// **Grouped by id before folding**, which is `Row::fold`'s contract: it
    /// walks whatever it is given and the first `Created` makes the row. Handed
    /// the whole store, every row comes back wearing the FIRST task's history --
    /// a helper that silently makes every fixture mean something else.
    fn rows(all: &[Transition]) -> Vec<Row> {
        let mut ids: Vec<TaskId> = all.iter().map(|t| t.id.clone()).collect();
        ids.sort();
        ids.dedup();
        ids.iter()
            .filter_map(|i| {
                let mine: Vec<&Transition> = all.iter().filter(|t| &t.id == i).collect();
                Row::fold(mine, i)
            })
            .collect()
    }

    fn swept(all: &[Transition]) -> Vec<String> {
        unhanded(all, &rows(all))
            .iter()
            .map(|i| i.0.clone())
            .collect()
    }

    /// **The defect, in the exact shape it occurred.** MEASURED 2026-09-17:
    /// scout raised six rows at 21:38. j1 closed the first at 21:41:17, which
    /// released the second -- and j1 was still busy, so that wake queued on its
    /// work lane, in memory. A deploy restarted the harness at 21:45:48 and the
    /// queue died with the process.
    ///
    /// `#t88` was Open, addressed to an agent, waiting on nothing, and nothing
    /// would ever pick it up: `orphaned_claims` only sees Claimed rows, and the
    /// wake cursor had advanced past its creation so `deliver_wakes` was done
    /// with it too. `#t89` through `#t91` were held behind it for ever, because
    /// a row that never terminates never releases what waits on it.
    #[test]
    fn a_row_whose_wake_died_with_the_process_is_picked_back_up() {
        let all = vec![
            made(87, "t87", "src/lantern-market/"),
            made(88, "t88", "src/lantern-market/"),
            made(89, "t89", "src/lantern-market/"),
            act(94, "t87", TaskAct::Claimed),
            closed(96, "t87"),
        ];
        // t87 is done; t88 is released and owed a turn; t89 is still behind t88.
        assert_eq!(swept(&all), vec!["t88"]);
    }

    /// **Held rows are waiting, not lost.** Handing one out here would undo the
    /// ordering the board just spent a field recording -- and would re-create
    /// the review-before-write bug the pointer wait exists for.
    #[test]
    fn a_row_still_waiting_for_another_is_left_alone() {
        let all = vec![
            made(1, "t1", "src/a.js"),
            made(2, "t2", "src/a.js"),
            made_for(3, "t3", "dist/a.xdc", to_agent(), &["t1"]),
        ];
        assert_eq!(
            swept(&all),
            vec!["t1"],
            "only the one with nothing in front"
        );
    }

    /// A row somebody is ON is `orphaned_claims`'s business, not this one.
    /// Both lists feeding one loop is fine; the same row in both is a row
    /// worked twice.
    #[test]
    fn a_claimed_row_is_not_this_sweeps_business() {
        let all = vec![made(1, "t1", "src/a.js"), act(2, "t1", TaskAct::Claimed)];
        assert!(swept(&all).is_empty());
        assert_eq!(
            orphaned_claims(&all, &rows(&all)).0,
            vec![TaskId("t1".into())]
        );
    }

    /// Terminal rows stay terminal. A restart must not reopen work that ended.
    #[test]
    fn finished_rows_are_not_dug_back_up() {
        for end in [
            TaskAct::Closed {
                decided: false,
                note: None,
                files: Vec::new(),
                links: Vec::new(),
            },
            TaskAct::Failed {
                note: None,
                files: Vec::new(),
            },
            TaskAct::Declined {
                note: None,
                files: Vec::new(),
                dropped: false,
            },
            TaskAct::cancelled(None),
        ] {
            let all = vec![made(1, "t1", "src/a.js"), act(2, "t1", end.clone())];
            assert!(swept(&all).is_empty(), "{end:?} was dug back up");
        }
    }

    /// **A person's row reaches them through their PA**, and no turn is owed.
    /// Waking a human drives nothing, so sweeping one here would spawn a work
    /// turn for a party that cannot take one.
    #[test]
    fn a_row_addressed_to_a_person_is_left_alone() {
        let all = vec![made_for(
            1,
            "t1",
            "src/a.js",
            Party::Human {
                human: crate::HumanId("yuki".into()),
            },
            &[],
        )];
        assert!(swept(&all).is_empty());
    }

    /// Asked-for order, the same rule the pointer wait uses, so a restart hands
    /// several back the way they were raised rather than however the fold
    /// happened to return them.
    #[test]
    fn they_come_back_in_the_order_they_were_asked_for() {
        let all = vec![
            made(3, "t3", "src/c.js"),
            made(1, "t1", "src/a.js"),
            made(2, "t2", "src/b.js"),
        ];
        // Different files, so nothing waits on anything.
        assert_eq!(
            swept(&all),
            vec!["t3", "t1", "t2"],
            "creation order in `all`"
        );
        let rows_now = rows(&all);
        assert!(rows_now.iter().all(|r| r.state == State::Open));
    }
}

/// **Reopen on an agent's task** (#1070, LLD proposed 9): a work turn when
/// its own person reopens it, and nobody else's.
#[cfg(test)]
mod reopening {
    use super::*;
    use crate::ids::{ConvId, HumanId, InstanceKey};
    use crate::task::{ForWhom, NewRow, Tasks, Verb};

    fn person(h: &str) -> Party {
        Party::Human {
            human: HumanId(h.into()),
        }
    }
    fn agent(h: &str, a: &str) -> Party {
        Party::Agent {
            instance: InstanceKey::new(h, a),
        }
    }
    /// A row s1 asked of j1, for Sam, done by j1, then reopened by `by`.
    fn reopened_by(by: Party) -> (Vec<Transition>, Vec<Row>) {
        let t = Tasks::open(&crate::test_support::scratch("wake-reopen")).unwrap();
        reopened_in(&t, Some(by))
    }

    /// [`reopened_by`], in `t`, by `by` or the harness.
    fn reopened_in(t: &Tasks, by: Option<Party>) -> (Vec<Transition>, Vec<Row>) {
        let made = t
            .create_checked(
                NewRow {
                    conv: ConvId("trip".into()),
                    by: Some(agent("sam", "s1")),
                    verb: Verb::Do,
                    pointer: Pointer::new("tent").unwrap(),
                    to: agent("yuki", "j1"),
                    title: Some("book the campsite".into()),
                    for_whom: Some(ForWhom::Person {
                        human: HumanId("sam".into()),
                        unattended: false,
                        call_when_done: false,
                    }),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        t.append(
            &made.id,
            &made.conv,
            Some(agent("yuki", "j1")),
            crate::task::act_from("close", None, None, Vec::new()).unwrap(),
        )
        .unwrap();
        let tr = t
            .append(&made.id, &made.conv, by, TaskAct::Reopened { note: None })
            .unwrap();
        (vec![tr], t.rows().unwrap())
    }

    /// **Reopen on an agent's task by its own person is a work turn**
    /// (#1070, LLD proposed 9), with the notes added since.
    #[test]
    fn an_agents_own_person_reopening_its_task_wakes_it() {
        let (batch, rows) = reopened_by(person("yuki"));
        let w = wakes_for(&batch, &rows);
        assert_eq!(w.len(), 1);
        assert_eq!(
            (w[0].who.clone(), w[0].rung),
            (agent("yuki", "j1"), Rung::Read)
        );
    }

    /// Nobody else's reopen wakes another person's agent (#689).
    #[test]
    fn anyone_elses_reopen_wakes_nobody() {
        for by in [agent("sam", "s1"), person("sam")] {
            let (batch, rows) = reopened_by(by.clone());
            assert!(wakes_for(&batch, &rows).is_empty(), "{by:?}");
        }
    }

    /// **Nor does the sweep hand it out** (#1530, S4): `unhanded` -- the
    /// stranded sweep's and boot's -- leaves j1's row Sam or s1 reopened, as
    /// `wakes_for` does, so j1 never works Sam's request on no yes of Yuki's.
    /// Yuki's own reopen, his other agent's, and the harness's are handed out
    /// as before.
    #[test]
    fn unhanded_skips_a_reopen_by_someone_else() {
        for (by, handed) in [
            (Some(agent("sam", "s1")), false),
            (Some(person("sam")), false),
            (Some(person("yuki")), true),
            (Some(agent("yuki", "j2")), true),
            (None, true),
        ] {
            let t = Tasks::open(&crate::test_support::scratch("wake-reopen-sweep")).unwrap();
            let (_, rows) = reopened_in(&t, by.clone());
            let all = t.all().unwrap();
            assert_eq!(
                unhanded(&all, &rows) == vec![all[0].id.clone()],
                handed,
                "reopened by {by:?}"
            );
        }
    }
}
