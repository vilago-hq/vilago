//! A conversation's **timeline**: an append-only event log, one per
//! conversation, plus a store that reads across all of them.
//!
//! It is an event log in the technical sense — ordered, append-only, folded to
//! derive state — and it is called a **timeline** because "log" is already the
//! diagnostic output this process writes to stderr, and "journal" is where that
//! output lands (`journalctl`). Two names for two different things; the word
//! *log* in this file always means the technical shape, never our record.
//!
//! Architecture decision 2. **Before each turn the harness reads the last N entries of this file and
//! pastes them into the agent's prompt.** A turn carries no facts of its own — which is what deletes n-way's *"a fact attached to a
//! turn is lost when that turn does not happen"* class rather than patching it a
//! sixth time. Anything a person needs to know is on the timeline before the
//! turn starts, so a turn that fails loses nothing.
//!
//! **Storage is JSONL, indexed by SQLite** (#1043,
//! `docs/designs/2026-10-13-sqlite-store.md`). Every line is written to the
//! JSONL file first, which stays the record, and imported into the install's
//! database in the same write; the windows and the room list read the
//! database. The shape -- actor, conversation, cause, parts, readiness
//! (ADR 0004) -- is what the rest of the system is built on, and none of it
//! changed. Retention is **not** designed: see `docs/architecture.md` open
//! question 5, and note dc-core's own webxdc update log, which nothing
//! prunes, ever.
//!
//! **A reader that needs only some of a room asks the database for those
//! rows** ([`Narrow`], [`Timeline::newest`], [`Timeline::corrections`],
//! [`Timeline::for_catch_up`]): SQL narrows, and the reader's own rule, in
//! Rust, still judges each row it's handed (#1043 PR 3).

use crate::db::{timelines::EveryRoom, Db};
use crate::event::{Actor, Event, EventKind};
use crate::ids::{ConvId, InstanceKey};
use crate::jsonl::{self, Appender};
use anyhow::{Context, Result};
use rusqlite::types::Value as Sql;
use rusqlite::OptionalExtension;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// One conversation's timeline.
pub struct Timeline {
    conv: ConvId,
    /// The install's home, for its database (#1043).
    root: PathBuf,
    /// The append mechanism, shared with the task store: one lock, one seq
    /// discipline, one reader that refuses a file it cannot parse. **The
    /// file is still the record** (spec §2): every line goes here first.
    entries: Appender<Event>,
    /// Tests compare the database's answers with the file's: this reads the
    /// file for the windows, as before #1043.
    #[cfg(test)]
    from_file: bool,
}

impl jsonl::Seq for Event {
    fn seq(&self) -> u64 {
        self.seq
    }
}

/// **What the database narrows a read to** (#1043 PR 3, spec §3). It only
/// narrows: the reader's own rule, in Rust, still judges every entry it's
/// handed, so a narrowed read and a whole one give the reader the same answer.
/// The fields are ANDed, except that `kinds` and `conversation` are ORed with
/// each other.
///
/// **A row the importing build couldn't read is always handed over** (PR 1's
/// I3): its columns are empty, so no condition can say it doesn't match. It
/// then doesn't parse, and is skipped. When the database fails, every entry
/// of the file is handed over.
#[derive(Clone, Copy, Debug, Default)]
pub struct Narrow<'a> {
    /// Entries of these kinds, by their `kind` tag (`"said"`,
    /// `"turn_outcome"`).
    pub kinds: &'a [&'a str],
    /// And conversation entries ([`EventKind::is_conversation`]).
    pub conversation: bool,
    /// Only an agent's outcomes (`TurnOutcome`, `WorkOutcome`, `Changed`), by
    /// the agent they're about.
    pub instance: Option<&'a InstanceKey>,
    /// Only seqs strictly after this.
    pub after: Option<u64>,
    /// Only seqs strictly before this.
    pub before: Option<u64>,
    /// **Few rows match, so read them by index** (#1043 PR 4): the rows of
    /// `kinds` by `events_kind`, and the rows this build couldn't read by
    /// `events_convo`, sorted by their place in the file. Otherwise a read
    /// walks the room from one end, which is cheap for a read that stops soon
    /// and a scan of the whole room for one that doesn't. MEASURED at x100 on
    /// a 16,520-row room: the corrections took 9.1 ms walking for 320 rows,
    /// and 0.19 ms by index. Only with `kinds`, and not with `conversation`,
    /// which most rows are.
    pub sparse: bool,
}

/// Rows whose columns the importing build couldn't fill: every narrowing
/// counts them in (PR 1's I3). **Two spellings of one set** (#1043 PR 4's
/// review): `convo` is empty exactly when `actor_origin` is (`Columns::of`
/// fills both or neither, pinned by `convo_and_origin_are_empty_together`).
/// - **A walk says [`UNREAD`]**, by `actor_origin`, which has no index, so a
///   read that stops soon stays a walk from one end. With every term
///   indexable, SQLite may read them all by index and sort them first.
/// - **A sparse read says [`UNREAD_BY_INDEX`]**, by `convo`, so that half is
///   read through `events_convo` (#1043 PR 4).
const UNREAD: &str = "actor_origin IS NULL";
/// [`UNREAD`], by `events_convo`: for a sparse read's halves.
const UNREAD_BY_INDEX: &str = "convo IS NULL";

impl Narrow<'_> {
    /// The SQL condition on `events`, and its parameters, numbered from `?2`
    /// (`?1` is the room).
    pub(crate) fn condition(&self) -> (String, Vec<Sql>) {
        let mut ps = Vec::new();
        let mut all = Vec::new();
        let mut either = Vec::new();
        if !self.kinds.is_empty() {
            let marks: Vec<String> = self
                .kinds
                .iter()
                .map(|k| mark(&mut ps, Sql::Text((*k).to_owned())))
                .collect();
            either.push(format!("kind IN ({})", marks.join(", ")));
        }
        if self.conversation {
            either.push("convo = 1".to_owned());
        }
        if !either.is_empty() {
            either.push(UNREAD.to_owned());
            all.push(format!("({})", either.join(" OR ")));
        }
        if let Some(i) = self.instance {
            let m = mark(&mut ps, Sql::Text(i.to_string()));
            all.push(format!("(instance = {m} OR {UNREAD})"));
        }
        if let Some(a) = self.after {
            let m = mark(&mut ps, Sql::Integer(a as i64));
            all.push(format!("seq > {m}"));
        }
        if let Some(b) = self.before {
            let m = mark(&mut ps, Sql::Integer(b as i64));
            all.push(format!("seq < {m}"));
        }
        let cond = if all.is_empty() {
            "1".to_owned()
        } else {
            all.join(" AND ")
        };
        (cond, ps)
    }

    /// The whole `SELECT` of the lines this narrows to, newest first or in
    /// file order, and its parameters (`?1` is the room).
    pub(crate) fn sql(&self, newest: bool) -> (String, Vec<Sql>) {
        if !self.sparse || self.kinds.is_empty() || self.conversation {
            let (cond, ps) = self.condition();
            return (select_where(&cond, newest), ps);
        }
        // **Two reads by index, not a walk** (`sparse`): the rows of the kinds,
        // by `events_kind`, and the other rows this build couldn't read, by
        // `events_convo`: a row's `convo` is empty exactly when its
        // `actor_origin` is (`Columns::of` fills both or neither). Disjoint by
        // kind, so nothing comes twice. MEASURED: a kinds half that also said
        // `convo IS NOT NULL` was planned as a range of `events_convo`, which
        // is nearly every row.
        let mut ps = Vec::new();
        let kinds: Vec<String> = self
            .kinds
            .iter()
            .map(|k| mark(&mut ps, Sql::Text((*k).to_owned())))
            .collect();
        let kinds = kinds.join(", ");
        let mut read = format!("kind IN ({kinds})");
        if let Some(i) = self.instance {
            let m = mark(&mut ps, Sql::Text(i.to_string()));
            read += &format!(" AND (instance = {m} OR {UNREAD_BY_INDEX})");
        }
        let mut seqs = String::new();
        if let Some(a) = self.after {
            seqs += &format!(" AND seq > {}", mark(&mut ps, Sql::Integer(a as i64)));
        }
        if let Some(b) = self.before {
            seqs += &format!(" AND seq < {}", mark(&mut ps, Sql::Integer(b as i64)));
        }
        let sql = format!(
            "SELECT line FROM (\
             SELECT off, line FROM events WHERE slug = ?1 AND {read}{seqs} \
             UNION ALL \
             SELECT off, line FROM events WHERE slug = ?1 AND {UNREAD_BY_INDEX} \
             AND (kind IS NULL OR kind NOT IN ({kinds})){seqs}\
             ) ORDER BY off {}",
            if newest { "DESC" } else { "ASC" }
        );
        (sql, ps)
    }
}

/// A parameter's mark, `?2` on: `?1` is the room.
fn mark(ps: &mut Vec<Sql>, v: Sql) -> String {
    ps.push(v);
    format!("?{}", ps.len() + 1)
}

/// The lines of the room that `cond` keeps, newest first or in file order.
fn select_where(cond: &str, newest: bool) -> String {
    format!(
        "SELECT line FROM events WHERE slug = ?1 AND ({cond}) ORDER BY off {}",
        if newest { "DESC" } else { "ASC" }
    )
}

impl Timeline {
    /// Opens (creating if needed) the timeline for `conv` under `root`.
    pub fn open(root: &Path, conv: &ConvId) -> Result<Self> {
        let dir = Self::dir(root);
        fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
        Ok(Self {
            conv: conv.clone(),
            root: root.to_path_buf(),
            entries: Appender::new(dir.join(format!("{}.jsonl", conv.slug()))),
            #[cfg(test)]
            from_file: false,
        })
    }

    fn dir(root: &Path) -> PathBuf {
        root.join("conv")
    }

    pub fn path(&self) -> &Path {
        self.entries.path()
    }

    pub fn conv(&self) -> &ConvId {
        &self.conv
    }

    /// Appends, assigning the sequence number and stamping the conversation.
    ///
    /// A caller supplies the actor, the cause and the kind, and nothing else:
    /// `seq`, `at` and `conv` are the timeline's to assign, so an entry cannot
    /// claim to be somewhere it is not.
    /// **Assigning the seq and writing the line are one critical section.**
    /// Both halves were defects, and each destroyed data on its own:
    ///
    /// - The tip was cached per *handle*, and `main.rs` opens a timeline at
    ///   three separate sites. Two handles on one conversation each answered
    ///   from their own cache, so both assigned the same number. MEASURED:
    ///   three appends produced two distinct seqs.
    /// - `writeln!` issues more than one `write` syscall, so two writers could
    ///   split each other's lines. The reader then discards the halves as
    ///   unparseable -- silently, one entry at a time. MEASURED: 8 threads x 25
    ///   appends wrote **197** lines, not 200.
    ///
    /// **The lock is what fixes both.** The cache is then validated against the
    /// file's actual length -- a length that moved means somebody else appended
    /// and the cached tip is a lie -- which is what covers two handles used
    /// sequentially, where there is no concurrency for the lock to exclude.
    ///
    /// Each half is pinned by its own mutation: making the lock a no-op turns
    /// the concurrency test red, and trusting a stale cached tip turns both red.
    ///
    /// The line is also built as one buffer including its newline rather than
    /// via `writeln!`, which issues a syscall per fragment. **That part is
    /// defence in depth and nothing tests it**: MEASURED, reverting it to
    /// `writeln!` while the lock stands leaves both tests green. It is kept
    /// because it costs nothing and bounds the damage if a future writer ever
    /// reaches this file without taking the lock -- not because it is load
    /// bearing today.
    ///
    /// **Something said is on disk before this returns** (#676): a `Said`
    /// line is synced (`sync_data`), once the database's write lock is let
    /// go (#1043). The claim that this message was
    /// taken (the dedupe store) is written before the append by
    /// `atomic::replace`, which syncs it, so without this a power loss after
    /// the append returned could keep the claim and lose the line -- and the
    /// next process, finding the claim, would not take the message again. A
    /// power loss between the claim and the append still loses the message;
    /// this does not change that. Other events are not synced, since each
    /// sync is a disk flush. One of them also follows a claim: the vilago
    /// crate's `groups::finish` claims the first message of a group it made
    /// and records it as a `TurnOutcome`. Losing that line loses the record of
    /// a message the agent sent, not one a person is waiting on an answer to.
    ///
    /// **Written to both, the file first** (#1043, spec §2). Under the
    /// database's write lock, the room is caught up, the line appended to the
    /// file, and caught up again, which imports it. Lock order: the database,
    /// then the file. Its seq is never below the database's tip, which a file
    /// cut short by a power cut can be (the review's I2). A commit that fails
    /// after the line is written still returns the line, as the file has it,
    /// and the next read or write of the room imports it.
    pub fn append(&self, actor: Actor, cause: Option<u64>, kind: EventKind) -> Result<Event> {
        let durable = matches!(kind, EventKind::Said { .. });
        let slug = self.conv.slug();
        // Taken when the line is built, so still here for the file alone
        // when the database failed first.
        let mut parts = Some((actor, cause, kind));
        let mut written: Option<Event> = None;
        let stored = Db::for_home(&self.root).and_then(|db| {
            db.with_write(|tx| {
                let tip = crate::db::timelines::catch_up(tx, &self.root, &slug)?.tip;
                written = Some(
                    self.entries
                        .append(|file_next| self.event(file_next.max(tip + 1), &mut parts))?,
                );
                crate::db::timelines::catch_up(tx, &self.root, &slug)?;
                Ok(())
            })
        });
        let e = match (stored, written) {
            (Ok(()), Some(e)) => e,
            (Err(err), Some(e)) => {
                eprintln!(
                    "vilago: {} has seq {} and the database does not yet ({err:#}); the next \
                     read or write of the room imports it",
                    self.path().display(),
                    e.seq
                );
                e
            }
            // **The file is the record** (#1043 review, I-1): a database that
            // failed before the line was written doesn't stop it growing. The
            // next catch-up imports the line, following the file from where
            // they agree; a damaged database is rebuilt at boot.
            (Err(err), None) if parts.is_some() => {
                // **Past the tip the database had, when it can be read**
                // (#1050's re-review, minor 1): a read connection doesn't
                // wait on the writer, so a database busy past its timeout
                // still says which seqs a power cut took from the file.
                let tip =
                    Db::for_home(&self.root)
                        .and_then(|db| {
                            db.with_read(|c| {
                                Ok(c.query_row(
                                    "SELECT tip FROM rooms WHERE slug = ?1",
                                    [&slug],
                                    |r| r.get::<_, i64>(0),
                                )
                                .optional()?)
                            })
                        })
                        .ok()
                        .flatten()
                        .unwrap_or(0) as u64;
                eprintln!(
                    "vilago: {} is appended to without the database ({err:#}); the next \
                     catch-up imports it",
                    self.path().display()
                );
                self.entries
                    .append(|file_next| self.event(file_next.max(tip + 1), &mut parts))?
            }
            (Err(err), None) => return Err(err),
            (Ok(()), None) => unreachable!("an append that stored nothing wrote nothing"),
        };
        // **Synced once the database's lock is let go** (#1043): the lock is
        // the whole install's, and a sync inside it held every room's writes,
        // and `vilago retract`'s, up for its length. MEASURED in the suite: a
        // second process refused after 5 s behind 25 synced appends.
        if durable {
            self.entries.sync_data()?;
        }
        Ok(e)
    }

    /// The line `append` writes, from what the caller gave, taken once.
    fn event(&self, seq: u64, parts: &mut Option<(Actor, Option<u64>, EventKind)>) -> Event {
        let (actor, cause, kind) = parts.take().expect("an append builds its line once");
        Event {
            seq,
            at: crate::now(),
            conv: self.conv.clone(),
            actor,
            cause,
            kind,
        }
    }

    /// The highest sequence number in the file, or 0. Remembered rather than
    /// re-derived: computing it by reading the whole timeline made writing N
    /// entries O(N²). **The file's, not the database's** (#1043): a file this
    /// build can't read must make this fail, and an append's seq is kept past
    /// the database's tip in `append` itself.
    pub fn tip(&self) -> Result<u64> {
        self.entries.tip()
    }

    pub fn is_empty(&self) -> Result<bool> {
        Ok(self.tip()? == 0)
    }

    /// Every entry, from the file: the CLI, the test rig and the eval scripts
    /// read it, and may run beside the harness without the database (#1043).
    pub fn read_all(&self) -> Result<Vec<Event>> {
        self.entries.read_all()
    }

    /// The last `n` events, oldest first. This is what a turn folds over.
    ///
    /// Read newest first (#361), from the database since #1043: these run
    /// several times a round, and the file only grows.
    pub fn tail(&self, n: usize) -> Result<Vec<Event>> {
        if n == 0 {
            return Ok(Vec::new());
        }
        let mut left = n;
        let mut out = self.newest_first(|_| {
            left -= 1;
            left == 0
        })?;
        out.reverse();
        Ok(out)
    }

    /// The last `n` events **that carry something somebody said**, plus
    /// everything after the oldest of them.
    ///
    /// **Counting raw entries counts the wrong thing.** A turn's context came
    /// from `tail(20)`, and the timeline is mostly `Decision` records -- one per
    /// tool call. MEASURED 2026-09-16 on a live room of 2,155 entries: the last
    /// twenty held 17 decisions, 2 messages and 1 outcome, so a routed agent's
    /// whole memory of the conversation was **two messages**. One work turn
    /// making 16 `run` calls flushes the window on its own, and that only became
    /// possible the day `run` shipped.
    ///
    /// A stopgap, and named as one: it makes the window bigger and better
    /// chosen, and a window is still the wrong shape. The harness owns the
    /// conversation (`docs/architecture.md` §2) and does not yet keep one --
    /// see the routed-history issue for what replaces this.
    ///
    /// Everything after the oldest kept message is included rather than
    /// filtered, because the callers need the other kinds too: `retracted`
    /// reads `Retracted` events to know what to drop, and the pass sweep reads
    /// decisions. Filtering here would break them in a way no test would catch.
    ///
    /// **One exception, and it is counted rather than filtered in passing: a
    /// fired job spends a slot once.** `is_conversation` is true for `Fired`
    /// because it is what the turn is answering, but a `*/5` schedule is 288 a
    /// day — twenty of them with no human traffic would leave every turn shown
    /// twenty fired jobs and none of the conversation. So the backward scan
    /// counts at most one `Fired`, and the returned slice carries at most the
    /// newest one; older ones are dropped even though they sit after the oldest
    /// kept message. Room search reads every conversation row and still finds
    /// them all.
    ///
    /// **A second exception, for the same reason: a call spends a bounded
    /// number of slots.** Every utterance on a call is written as a `Said` as
    /// it is spoken, so a fifteen-exchange call is thirty conversational
    /// events. Against a window of twenty, the next person to type in that room
    /// gets the last twenty phone utterances and NOTHING ELSE -- every chat
    /// message from before the call gone from `history_for`, `turn_text` and
    /// `room_did`. Somebody asks "so what did we decide?" and the agent cannot
    /// see the discussion the call was about.
    ///
    /// That is this comment's own stated cost -- "an owner's chat evicted from
    /// its own window" -- arriving by a second route. `Fired` is bounded at
    /// one because a fired job is a beat; a call is a conversation and worth
    /// more than one slot, so it is bounded at [`CALL_IN_TAIL`] rather than
    /// reduced to its last line.
    ///
    /// **Two questions, separated.** Is this in the record: always, and
    /// `room_search` still finds every word. Does it count against the window:
    /// not without a bound.
    ///
    /// A spoken event is a `Said` carrying no `MsgRef` -- `said_on_the_call` is
    /// the only producer of one, so the absence of a message id is what tells
    /// a spoken line from a typed one.
    ///
    /// **A third exception, the other way: a settled change to an agent's
    /// settings counts as a slot** though nobody said it. `room_did` tells the
    /// next turn about it, and the window is what `room_did` reads; a change
    /// made before anything was said in a conversation -- the Agent Config
    /// card chosen in a new one-to-one -- sat before the oldest kept message,
    /// outside the window, and no turn was told. Changes are a person's
    /// explicit act, so they cannot crowd the conversation out. Counted here
    /// only: `is_conversation` stays false for it everywhere else.
    pub fn conversation_tail(&self, n: usize) -> Result<Vec<Event>> {
        // Declared here rather than at module scope: it is a property of this
        // window, and nothing else has a reason to read it.
        const CALL_IN_TAIL: usize = 6;

        // Read newest first (#361), from the database since #1043, stopping on the record that
        // makes the count -- so what has been read is everything from the
        // oldest kept message on, which is the slice this used to cut from a
        // whole-file read. `counted_at` trims what a read to the start of the
        // file brought in before the oldest counted one.
        let mut kept = 0usize;
        let mut read = 0usize;
        let mut counted_at = 0usize;
        let mut newest_fired: Option<u64> = None;
        let mut spoken = 0usize;
        let mut spoken_keep: std::collections::BTreeSet<u64> = std::collections::BTreeSet::new();
        let mut newest_first = self.newest_first(|e| {
            read += 1;
            if !e.kind.is_conversation() && !matches!(e.kind, EventKind::Changed { .. }) {
                return false;
            }
            if matches!(e.kind, EventKind::Fired { .. }) {
                if newest_fired.is_some() {
                    return false;
                }
                newest_fired = Some(e.seq);
            }
            // A call spends at most `CALL_IN_TAIL` slots, newest first. Past
            // that its utterances are skipped entirely -- not counted, not
            // kept -- so the window keeps filling with what was typed.
            if e.is_call_utterance() {
                if spoken == CALL_IN_TAIL {
                    return false;
                }
                spoken += 1;
                spoken_keep.insert(e.seq);
            }
            kept += 1;
            counted_at = read;
            kept == n
        })?;
        newest_first.truncate(counted_at);
        newest_first.reverse();
        let mut out = newest_first;
        out.retain(|e| !matches!(e.kind, EventKind::Fired { .. }) || Some(e.seq) == newest_fired);
        // The counted ones only. An older utterance sitting after the oldest
        // kept message would otherwise ride along and undo the bound.
        out.retain(|e| !e.is_call_utterance() || spoken_keep.contains(&e.seq));
        Ok(out)
    }

    /// Events after `seq`. A turn records the tip it started from, so anything
    /// arriving mid-turn is visible afterwards rather than lost.
    ///
    /// Read newest first (#361), from the database since #1043, stopping at
    /// the first event at or before `seq`: seqs are handed out in file order,
    /// so nothing past it is newer.
    pub fn since(&self, seq: u64) -> Result<Vec<Event>> {
        let mut out = self.newest_first(|e| e.seq <= seq)?;
        out.retain(|e| e.seq > seq);
        out.reverse();
        Ok(out)
    }

    /// The windows read the file again, as before #1043, so a test can
    /// compare the database's answers with the file's.
    #[cfg(test)]
    pub(crate) fn reading_the_file(mut self) -> Self {
        self.from_file = true;
        self
    }

    /// **This process's database, brought up to the file first** (spec §2):
    /// one `stat` and one read when nothing changed, and an import under the
    /// write lock when the file has moved.
    fn caught_up(&self) -> Result<Arc<Db>> {
        let db = Db::for_home(&self.root)?;
        let slug = self.conv.slug();
        let now = match fs::metadata(self.path()) {
            Ok(m) => m.len(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
            Err(e) => return Err(e).with_context(|| format!("stat {}", self.path().display())),
        };
        let read = db.with_read(|c| {
            Ok(
                c.query_row("SELECT len FROM rooms WHERE slug = ?1", [&slug], |r| {
                    r.get::<_, i64>(0)
                })
                .optional()?
                .unwrap_or(0) as u64,
            )
        })?;
        if now != read {
            db.with_write(|tx| crate::db::timelines::catch_up(tx, &self.root, &slug))?;
        }
        Ok(db)
    }

    /// **Entries newest first, until `stop` says so** (#361), from the
    /// database (#1043): rows in file order, newest first, each parsed as it
    /// comes, so a window reads only what it keeps. The same rules as
    /// [`jsonl::read_back`]: a line this build can't read is skipped, and a
    /// room none of whose lines it can read is refused.
    fn newest_first(&self, mut stop: impl FnMut(&Event) -> bool) -> Result<Vec<Event>> {
        #[cfg(test)]
        if self.from_file {
            return jsonl::read_back::<Event>(self.path(), stop);
        }
        let db = match self.caught_up() {
            Ok(db) => db,
            Err(e) => return self.read_the_file(e, stop),
        };
        let slug = self.conv.slug();
        let mut begun = false;
        let got = db.with_read(|c| {
            let mut st =
                c.prepare_cached("SELECT line FROM events WHERE slug = ?1 ORDER BY off DESC")?;
            let mut rows = st.query([&slug])?;
            let mut out = Vec::new();
            let mut seen = 0usize;
            let mut first_err: Option<String> = None;
            while let Some(row) = rows.next()? {
                let line: String = row.get(0)?;
                seen += 1;
                match serde_json::from_str::<Event>(&line) {
                    Ok(e) => {
                        begun = true;
                        let done = stop(&e);
                        out.push(e);
                        if done {
                            return Ok(out);
                        }
                    }
                    Err(e) => {
                        first_err.get_or_insert_with(|| e.to_string());
                    }
                }
            }
            if seen > 0 && out.is_empty() {
                anyhow::bail!(
                    "{} holds {seen} entries and this build can read none of them. That is a \
                     format change, not corruption, and carrying on would write over history it \
                     cannot see. First error: {}. Move the file aside and restart.",
                    self.path().display(),
                    first_err.unwrap_or_default()
                );
            }
            Ok(out)
        });
        match got {
            // A database error before any entry reached `stop`: the file
            // answers. One after can't start again, and goes to the caller.
            Err(e) if !begun && e.chain().any(|c| c.is::<rusqlite::Error>()) => {
                self.read_the_file(e, stop)
            }
            got => got,
        }
    }

    /// **The file answers when the database can't** (#1043 review, I-1): it
    /// is the record, and the database only its index. A damaged database is
    /// rebuilt at the next boot.
    fn read_the_file(
        &self,
        why: anyhow::Error,
        stop: impl FnMut(&Event) -> bool,
    ) -> Result<Vec<Event>> {
        eprintln!(
            "vilago: {} is read from the file ({why:#})",
            self.path().display()
        );
        jsonl::read_back::<Event>(self.path(), stop)
    }

    /// **Entries newest first that `narrow` keeps, until `stop` says so**
    /// (#1043 PR 3): for a reader that walks from the newest end and stops
    /// once it has what it needs. `stop` is handed each entry, and the one it
    /// says yes to is the last returned.
    pub fn newest(
        &self,
        narrow: &Narrow<'_>,
        stop: impl FnMut(&Event) -> bool,
    ) -> Result<Vec<Event>> {
        let (sql, ps) = narrow.sql(true);
        self.read_where(&sql, ps, true, stop)
    }

    /// **Entries in file order that `narrow` keeps** (#1043 PR 3).
    pub fn oldest(&self, narrow: &Narrow<'_>) -> Result<Vec<Event>> {
        let (sql, ps) = narrow.sql(false);
        self.read_where(&sql, ps, false, |_| false)
    }

    /// **The room's corrections, in file order** (#1043 PR 3): every
    /// `Retracted` and `Arrived`. Each changes how an earlier entry reads
    /// (`event::retracted`, `event::arrived`) and lands after it, so a reader
    /// that stops early reads these whole first.
    pub fn corrections(&self) -> Result<Vec<Event>> {
        let n = Narrow {
            kinds: &["retracted", "arrived"],
            sparse: true,
            ..Narrow::default()
        };
        Ok(self
            .oldest(&n)?
            .into_iter()
            .filter(|e| {
                matches!(
                    e.kind,
                    EventKind::Retracted { .. } | EventKind::Arrived { .. }
                )
            })
            .collect())
    }

    /// **What `catchup::between(_, after, before, _)` reads, in file order**
    /// (#1043 PR 3; spec §3): every correction; every reply, since a mail
    /// copy is matched against its agent's earlier reply; and every entry
    /// strictly between `after` and `before`. `between` and `event::arrived`
    /// give the same answer over these as over the whole timeline.
    pub fn for_catch_up(&self, after: u64, before: u64) -> Result<Vec<Event>> {
        self.read_where(
            &select_where(
                &format!(
                    "kind IN ('retracted', 'arrived', 'turn_outcome') OR (seq > ?2 AND seq < ?3) OR {UNREAD}"
                ),
                false,
            ),
            vec![Sql::Integer(after as i64), Sql::Integer(before as i64)],
            false,
            |_| false,
        )
    }

    /// **The seq of the newest `Said` of message `rfc724`** (#1043 PR 3): the
    /// message a rows step is about. `None` for no such message, or none named.
    pub fn said_seq(&self, rfc724: &str) -> Result<Option<u64>> {
        if rfc724.is_empty() {
            return Ok(None);
        }
        let is = |e: &Event| matches!(&e.kind, EventKind::Said { msg: Some(m), .. } if m.rfc724 == rfc724);
        Ok(self
            .read_where(
                &select_where(
                    &format!("(kind = 'said' AND rfc724 = ?2) OR {UNREAD}"),
                    true,
                ),
                vec![Sql::Text(rfc724.to_owned())],
                true,
                is,
            )?
            .last()
            .filter(|e| is(e))
            .map(|e| e.seq))
    }

    /// **Entries the database narrows to by `cond`, until `stop`** (#1043 PR
    /// 3): newest first when `newest`, else in file order, each parsed as it
    /// comes, and one this build can't read skipped. When the database fails
    /// before anything was handed over, the whole file is read instead, which
    /// only widens what the caller's rule judges.
    ///
    /// **Not under `newest_first`, the windows' reader:** that one also
    /// refuses a room of which this build can read no line, which a
    /// narrowed read must not (the plan's ruling 4).
    fn read_where(
        &self,
        sql: &str,
        ps: Vec<Sql>,
        newest: bool,
        mut stop: impl FnMut(&Event) -> bool,
    ) -> Result<Vec<Event>> {
        #[cfg(test)]
        if self.from_file {
            return self.whole_file(newest, stop);
        }
        let db = match self.caught_up() {
            Ok(db) => db,
            Err(e) => return self.whole_file_because(e, newest, stop),
        };
        let mut params = vec![Sql::Text(self.conv.slug())];
        params.extend(ps);
        let mut begun = false;
        let got = db.with_read(|c| {
            let mut st = c.prepare_cached(sql)?;
            let mut rows = st.query(rusqlite::params_from_iter(params.iter()))?;
            let mut out = Vec::new();
            while let Some(row) = rows.next()? {
                let line: String = row.get(0)?;
                let Ok(e) = serde_json::from_str::<Event>(&line) else {
                    continue;
                };
                begun = true;
                let done = stop(&e);
                out.push(e);
                if done {
                    break;
                }
            }
            Ok(out)
        });
        match got {
            Err(e) if !begun && e.chain().any(|c| c.is::<rusqlite::Error>()) => {
                self.whole_file_because(e, newest, stop)
            }
            got => got,
        }
    }

    /// The whole file, newest first or in order, until `stop`.
    fn whole_file(&self, newest: bool, mut stop: impl FnMut(&Event) -> bool) -> Result<Vec<Event>> {
        if newest {
            return jsonl::read_back::<Event>(self.path(), stop);
        }
        let mut out = Vec::new();
        for e in self.read_all()? {
            let done = stop(&e);
            out.push(e);
            if done {
                break;
            }
        }
        Ok(out)
    }

    /// [`Self::whole_file`], when the database can't answer (#1043, I-1).
    fn whole_file_because(
        &self,
        why: anyhow::Error,
        newest: bool,
        stop: impl FnMut(&Event) -> bool,
    ) -> Result<Vec<Event>> {
        eprintln!(
            "vilago: {} is read from the file ({why:#})",
            self.path().display()
        );
        self.whole_file(newest, stop)
    }
}

/// Every conversation's timeline, for the questions that span them.
///
/// The cross-chat digest and *"what are you prepped on?"* both ask across
/// conversations, which is why the conversation id lives **inside** each event
/// rather than only in a filename: there has to be something to join on.
pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn open(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }

    /// Every conversation with a timeline here, by the id in its first
    /// readable entry: the slug is lossy (#302). **From the database since
    /// #1043**, after catching every file up, at a `stat` a file.
    pub fn conversations(&self) -> Result<Vec<ConvId>> {
        let listed = Db::for_home(&self.root).and_then(|db| {
            crate::db::timelines::catch_up_all(&db)?;
            db.with_read(|c| {
                let mut st = c.prepare(
                    "SELECT DISTINCT conv FROM rooms WHERE conv IS NOT NULL ORDER BY conv",
                )?;
                let v = st
                    .query_map([], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<String>>>()?;
                Ok(v.into_iter().map(ConvId).collect())
            })
        });
        match listed {
            // **The files answer when the database can't** (#1043 review,
            // I-1), as they did before it: capture and the digest go on.
            Err(e) => {
                eprintln!(
                    "vilago: the room list is read from the files in {} ({e:#})",
                    Timeline::dir(&self.root).display()
                );
                self.conversations_from_the_files()
            }
            listed => listed,
        }
    }

    /// The room list as it was read before #1043: each file's first entry
    /// this build can read (#302).
    fn conversations_from_the_files(&self) -> Result<Vec<ConvId>> {
        let dir = Timeline::dir(&self.root);
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let p = entry?.path();
            if p.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            if let Some(first) = jsonl::read_first::<Event>(&p)? {
                out.push(first.conv);
            }
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    /// **Every timeline caught up, for the harness's boot** (spec §2): the
    /// database, for the run to hold, and what each room imported.
    ///
    /// **A database found damaged is set aside and rebuilt** (#1043 review,
    /// I-1; spec §2): the open checks only its first page, and restarting
    /// into the same damage looped the boot.
    pub fn catch_up(&self) -> Result<(Arc<Db>, EveryRoom)> {
        let db = Db::for_home(&self.root)?;
        match crate::db::timelines::catch_up_all(&db) {
            Ok(caught) => Ok((db, caught)),
            Err(e) if crate::db::damaged(&e) => {
                eprintln!(
                    "vilago: {} is damaged ({e:#}); it is set aside and rebuilt from the JSONL \
                     files",
                    db.path().display()
                );
                drop(db);
                Db::set_aside_for_home(&self.root)?;
                let db = Db::for_home(&self.root)?;
                let caught = crate::db::timelines::catch_up_all(&db)?;
                Ok((db, caught))
            }
            Err(e) => Err(e),
        }
    }

    /// The last `n` events of every conversation. Bounded per conversation
    /// rather than in total: a digest wants a little from each, not everything
    /// from the loudest.
    pub fn tails(&self, n: usize) -> Result<Vec<(ConvId, Vec<Event>)>> {
        let mut out = Vec::new();
        for conv in self.conversations()? {
            let timeline = Timeline::open(&self.root, &conv)?;
            out.push((conv, timeline.tail(n)?));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{MsgRef, Part, Rung};
    use crate::ids::{AccountId, ChatKey, InstanceKey};
    use crate::test_support::{synthetic_timeline, write_timeline, Mix};

    fn tmp() -> PathBuf {
        crate::test_support::scratch("vilagolog")
    }

    fn yuki() -> Actor {
        Actor::Person {
            address: "yuki@x".into(),
            key: None,
        }
    }

    fn j2() -> Actor {
        Actor::Agent {
            instance: InstanceKey::new("yuki", "j2"),
        }
    }

    /// A line spoken on a call: a `Said` with no `MsgRef`, which is what
    /// `said_on_the_call` writes and what tells a spoken line from a typed one.
    fn spoke(text: &str) -> EventKind {
        EventKind::Said {
            parts: vec![Part::text(text)],
            msg: None,
            via: None,
        }
    }

    /// **Something said is synced, and nothing else is** (#676): see
    /// `append`. Whether the sync reaches the disk is the kernel's; this pins
    /// which events ask for it.
    #[test]
    fn only_what_was_said_is_synced() {
        let t = Timeline::open(&tmp(), &ConvId("synced".into())).unwrap();
        let synced = || {
            jsonl::SYNCED
                .lock()
                .unwrap()
                .iter()
                .filter(|p| p.as_path() == t.path())
                .count()
        };
        t.append(
            Actor::Harness,
            None,
            EventKind::Decision {
                what: "w".into(),
                reason: "r".into(),
            },
        )
        .unwrap();
        assert_eq!(synced(), 0, "a decision asked for a sync");
        t.append(yuki(), None, spoke("hello")).unwrap();
        assert_eq!(synced(), 1, "a line said did not ask for a sync");
    }

    /// **Reading from the end gives what reading everything gave** (#361).
    ///
    /// The references below are `tail`, `conversation_tail` and `since` as
    /// they were before #361, over a whole-file read. Each timeline is random
    /// -- typed messages, spoken lines, fired jobs, decisions, outcomes with
    /// and without a reply -- and some texts are long enough that a read
    /// crosses the 64 KiB chunk boundary several times.
    #[test]
    fn reading_from_the_end_matches_reading_everything() {
        fn ref_tail(all: &[Event], n: usize) -> Vec<Event> {
            all[all.len().saturating_sub(n)..].to_vec()
        }
        fn ref_since(all: &[Event], seq: u64) -> Vec<Event> {
            all.iter().filter(|e| e.seq > seq).cloned().collect()
        }
        fn ref_conversation_tail(all: &[Event], n: usize) -> Vec<Event> {
            const CALL_IN_TAIL: usize = 6;
            let (mut kept, mut start) = (0usize, all.len());
            let mut newest_fired: Option<u64> = None;
            let mut spoken = 0usize;
            let mut spoken_keep = std::collections::BTreeSet::new();
            for (i, e) in all.iter().enumerate().rev() {
                if e.kind.is_conversation() {
                    if matches!(e.kind, EventKind::Fired { .. }) {
                        if newest_fired.is_some() {
                            continue;
                        }
                        newest_fired = Some(e.seq);
                    }
                    if e.is_call_utterance() {
                        if spoken == CALL_IN_TAIL {
                            continue;
                        }
                        spoken += 1;
                        spoken_keep.insert(e.seq);
                    }
                    kept += 1;
                    start = i;
                    if kept == n {
                        break;
                    }
                }
            }
            let mut out = all[start..].to_vec();
            out.retain(|e| {
                !matches!(e.kind, EventKind::Fired { .. }) || Some(e.seq) == newest_fired
            });
            out.retain(|e| !e.is_call_utterance() || spoken_keep.contains(&e.seq));
            out
        }
        // xorshift: deterministic, and no crate for it.
        let mut x: u64 = 0x9e3779b97f4a7c15;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for case in 0..24 {
            let root = tmp();
            let t = Timeline::open(&root, &ConvId(format!("case-{case}"))).unwrap();
            let len = (next() % 220) as usize;
            for i in 0..len {
                let big = next() % 5 == 0;
                let text = if big {
                    format!("{i}-{}", "x".repeat(2_000 + (next() % 3_000) as usize))
                } else {
                    format!("line {i}")
                };
                let kind = match next() % 6 {
                    0 => said(&text),
                    1 => spoke(&text),
                    2 => EventKind::Fired {
                        schedule: crate::schedule::ScheduleId(format!("s{i}")),
                        prompt: text,
                    },
                    3 => EventKind::Decision {
                        what: text,
                        reason: "r".into(),
                    },
                    4 => EventKind::TurnOutcome {
                        instance: InstanceKey::new("yuki", "j2"),
                        reply: Some(text),
                        ok: true,
                        note: None,
                        usage: None,
                    },
                    _ => EventKind::TurnOutcome {
                        instance: InstanceKey::new("yuki", "j2"),
                        reply: None,
                        ok: true,
                        note: None,
                        usage: None,
                    },
                };
                let who = if next() % 2 == 0 { yuki() } else { j2() };
                t.append(who, None, kind).unwrap();
            }
            let all = t.read_all().unwrap();
            assert_eq!(all.len(), len);
            for n in [0, 1, 2, 3, 7, 20, 40, 100, len, len + 5] {
                assert_eq!(
                    t.tail(n).unwrap(),
                    ref_tail(&all, n),
                    "tail({n}), case {case}"
                );
                assert_eq!(
                    t.conversation_tail(n).unwrap(),
                    ref_conversation_tail(&all, n),
                    "conversation_tail({n}), case {case}"
                );
            }
            let tip = all.last().map(|e| e.seq).unwrap_or(0);
            for seq in [0, 1, tip / 2, tip.saturating_sub(1), tip, tip + 10] {
                assert_eq!(
                    t.since(seq).unwrap(),
                    ref_since(&all, seq),
                    "since({seq}), case {case}"
                );
            }
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    fn said(text: &str) -> EventKind {
        EventKind::Said {
            parts: vec![Part::text(text)],
            msg: Some(MsgRef {
                rfc724: format!("<{text}@host>"),
                seen_at: ChatKey::new(AccountId(1), 7),
                local_id: 1,
            }),
            via: None,
        }
    }

    /// **A conversation whose only content is an app's output still has a
    /// window.**
    ///
    /// MEASURED 2026-09-19 before the fix: this timeline returned ZERO events.
    /// The backward scan looks for `is_conversation`, and with `AppSaid` false
    /// it found none, so `start` stayed at the end and the slice was empty --
    /// a person who sends a file for review and then answers only by leaving
    /// comments is exactly that conversation, and the agent woke to nothing.
    ///
    /// The same day, also MEASURED: with ANY message present the `AppSaid` did
    /// reach the window even while the predicate was false, because this
    /// returns everything after the oldest kept message. So the fix is for the
    /// no-message case specifically, not for app output in general.
    #[test]
    fn an_app_speaking_into_a_silent_conversation_is_still_a_window() {
        let root = tmp();
        let t = Timeline::open(&root, &ConvId("only-the-app-spoke".into())).unwrap();
        t.append(
            crate::event::Actor::App {
                app: "reviewer.xdc".into(),
            },
            None,
            EventKind::AppSaid {
                app: "reviewer.xdc".into(),
                info: "Yuki sent 3 comments for spec.md".into(),
                summary: None,
                body: vec!["yuki@x on spec.md:12: this drops the error".into()],
            },
        )
        .unwrap();
        let kept = t.conversation_tail(20).unwrap();
        assert_eq!(
            kept.len(),
            1,
            "the app's output is the only content there is"
        );
    }

    /// **A work record must not evict the conversation it is filed beside.**
    ///
    /// A work turn's outcome is recorded in the agent's own chat with its
    /// owner -- which is the SAME conversation the owner uses to talk to it.
    /// `conversation_tail` keeps the last N things SAID, so if a work record
    /// counted, an agent that worked twenty rows would answer its owner's next
    /// message having been shown twenty pieces of work about other rooms and
    /// none of the conversation it was replying to.
    ///
    /// Red if `is_conversation` returns true for `WorkOutcome`, and red if a
    /// work turn goes back to writing `TurnOutcome`.
    /// **A call must not evict the room's chat from every later turn.** Every
    /// utterance is a `Said` written as it is spoken, so a fifteen-exchange
    /// call is thirty conversational events against a window of twenty: the
    /// next person to type would get the last twenty phone utterances and
    /// nothing else, with every earlier chat message gone from `history_for`,
    /// `turn_text` and `room_did`. Somebody asks "so what did we decide?" and
    /// the agent cannot see the discussion the call was about.
    ///
    /// Same cost this function's own doc names for fired jobs -- "an owner's
    /// chat evicted from its own window" -- by a second route.
    #[test]
    fn a_call_does_not_push_the_rooms_chat_out_of_the_tail() {
        let root = tmp();
        let t = Timeline::open(&root, &ConvId::direct("j2@x", "yuki@x")).unwrap();
        for i in 0..8 {
            t.append(yuki(), None, said(&format!("typed {i}"))).unwrap();
        }
        // A long call afterwards: thirty utterances, more than the window.
        for i in 0..30 {
            t.append(j2(), None, spoke(&format!("utterance {i}")))
                .unwrap();
        }

        let tail = t.conversation_tail(20).unwrap();
        let text = |e: &Event| match &e.kind {
            EventKind::Said { parts, .. } => parts
                .iter()
                .map(|p| match p {
                    Part::Text { text, .. } => text.clone(),
                    _ => String::new(),
                })
                .collect::<String>(),
            _ => String::new(),
        };
        let spoken: Vec<String> = tail
            .iter()
            .filter(|e| matches!(e.kind, EventKind::Said { msg: None, .. }))
            .map(text)
            .collect();
        let typed: Vec<String> = tail
            .iter()
            .filter(|e| matches!(e.kind, EventKind::Said { msg: Some(_), .. }))
            .map(text)
            .collect();

        assert_eq!(spoken.len(), 6, "a call spends a bounded number of slots");
        assert_eq!(
            spoken.last().map(String::as_str),
            Some("utterance 29"),
            "and they are the NEWEST of the call, not its opening: {spoken:?}"
        );
        assert_eq!(
            typed.len(),
            8,
            "every typed message survives the call: {typed:?}"
        );
        assert!(
            typed.iter().any(|t| t == "typed 0"),
            "including the oldest, which a flooded window would have evicted: {typed:?}"
        );
    }

    #[test]
    fn work_records_do_not_push_the_conversation_out_of_the_tail() {
        let root = tmp();
        let t = Timeline::open(&root, &ConvId::direct("j2@x", "yuki@x")).unwrap();
        t.append(yuki(), None, said("what did you decide about the spec?"))
            .unwrap();
        for i in 0..TAIL_PROBE {
            t.append(
                j2(),
                None,
                EventKind::WorkOutcome {
                    instance: InstanceKey::new("yuki", "j2"),
                    task: crate::task::TaskId(format!("t{i}")),
                    reply: Some(format!("finished row {i}")),
                    ok: true,
                    note: None,
                    usage: None,
                },
            )
            .unwrap();
        }
        let tail = t.conversation_tail(20).unwrap();
        let spoken: Vec<_> = tail.iter().filter(|e| e.kind.is_conversation()).collect();
        assert_eq!(
            spoken.len(),
            1,
            "only the question was said; {} work records counted as conversation",
            spoken.len().saturating_sub(1)
        );
        assert!(
            tail.iter()
                .any(|e| matches!(&e.kind, EventKind::Said { parts, .. }
                if parts.iter().any(|p| format!("{p:?}").contains("decide")))),
            "the owner's own question fell out of its own window"
        );
    }

    /// Twenty-five, so the probe above overflows a twenty-entry window.
    const TAIL_PROBE: usize = 25;

    /// **Fired jobs do not evict the conversation either, and only the newest
    /// one is shown.**
    ///
    /// `is_conversation` is true for `Fired` because it is what the turn is
    /// answering. That alone would let a `*/5` schedule (288 a day) fill the
    /// window with prompts and no conversation. The scan counts one `Fired`;
    /// this pins that the message survives and the window carries exactly one
    /// fired job, the newest.
    #[test]
    fn fired_jobs_do_not_push_the_conversation_out_of_the_tail() {
        let root = tmp();
        let t = Timeline::open(&root, &ConvId::direct("j2@x", "yuki@x")).unwrap();
        t.append(yuki(), None, said("what did you decide about the spec?"))
            .unwrap();
        for i in 0..TAIL_PROBE {
            t.append(
                Actor::Harness,
                None,
                EventKind::Fired {
                    schedule: crate::schedule::ScheduleId(format!("s{i}")),
                    prompt: format!("check the board, pass {i}"),
                },
            )
            .unwrap();
        }
        let tail = t.conversation_tail(20).unwrap();
        let fired: Vec<_> = tail
            .iter()
            .filter(|e| matches!(e.kind, EventKind::Fired { .. }))
            .collect();
        assert_eq!(fired.len(), 1, "one fired job in the window, not twenty");
        assert_eq!(fired[0].seq, t.tip().unwrap(), "and it is the newest");
        assert!(
            tail.iter()
                .any(|e| matches!(e.kind, EventKind::Said { .. })),
            "the conversation survived the fires"
        );
    }

    /// **A change made before anything was said is still in the window**,
    /// so the next turn is told of it, and the records before it are not:
    /// the change counts as a slot, and nothing else about it is conversation.
    #[test]
    fn a_settled_change_holds_its_place_in_the_tail() {
        let root = tmp();
        let t = Timeline::open(&root, &ConvId::direct("j2@x", "yuki@x")).unwrap();
        let decision = || EventKind::Decision {
            what: "a record".into(),
            reason: "no turn is shown it".into(),
        };
        t.append(Actor::Harness, None, decision()).unwrap();
        t.append(
            Actor::Harness,
            None,
            EventKind::Changed {
                instance: InstanceKey::new("yuki", "j2"),
                fields: vec!["effort".into()],
                by: crate::HumanId("yuki".into()),
                in_card: true,
                without_asking: false,
                ok: true,
                note: Some("router m, effort low".into()),
            },
        )
        .unwrap();
        t.append(Actor::Harness, None, decision()).unwrap();
        t.append(yuki(), None, said("hi")).unwrap();
        let tail = t.conversation_tail(20).unwrap();
        let kinds: Vec<&str> = tail
            .iter()
            .map(|e| match e.kind {
                EventKind::Changed { .. } => "changed",
                EventKind::Decision { .. } => "decision",
                EventKind::Said { .. } => "said",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, ["changed", "decision", "said"]);
        assert!(!tail[0].kind.is_conversation(), "counted, not conversation");
    }

    #[test]
    fn a_whole_file_this_build_cannot_read_is_an_error_not_an_empty_timeline() {
        // The live-data bug. A schema change makes every line fail; skipping
        // them all reports an EMPTY conversation, so tip() is 0 and the next
        // append writes seq 1 over seq 1..N. MEASURED on a real install: 31
        // entries in, 0 out.
        let root = tmp();
        let conv = ConvId("old".into());
        let tl = Timeline::open(&root, &conv).unwrap();
        // Exactly the shape the previous schema wrote.
        std::fs::write(
            tl.path(),
            concat!(
                r#"{"seq":1,"at":"1789255930.821","kind":"utterance","text":"hi"}"#,
                "\n",
                r#"{"seq":2,"at":"1789255931.000","kind":"utterance","text":"there"}"#,
                "\n"
            ),
        )
        .unwrap();

        let err = tl.read_all().unwrap_err().to_string();
        assert!(err.contains("format change"), "got: {err}");
        assert!(err.contains("2 entries"), "say how much is at stake: {err}");
        assert!(
            tl.tip().is_err(),
            "tip must not answer 0 over unreadable history"
        );
        assert!(
            tl.append(yuki(), None, said("x")).is_err(),
            "and append must refuse rather than overwrite"
        );
    }

    #[test]
    fn one_bad_line_among_good_ones_is_still_skipped() {
        // The behaviour the above must not break: a single corrupt entry does
        // not hide the rest of the record.
        let root = tmp();
        let conv = ConvId("mixed".into());
        Timeline::open(&root, &conv)
            .unwrap()
            .append(yuki(), None, said("one"))
            .unwrap();
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(Timeline::open(&root, &conv).unwrap().path())
                .unwrap();
            writeln!(f, "{{not json at all").unwrap();
        }
        let tl = Timeline::open(&root, &conv).unwrap();
        assert_eq!(tl.read_all().unwrap().len(), 1, "the good entry survives");
    }

    #[test]
    fn appends_are_ordered_and_survive_reopen() {
        let root = tmp();
        let conv = ConvId("grp1".into());
        {
            let tl = Timeline::open(&root, &conv).unwrap();
            tl.append(yuki(), None, said("one")).unwrap();
            tl.append(yuki(), None, said("two")).unwrap();
        }
        let tl = Timeline::open(&root, &conv).unwrap();
        let all = tl.read_all().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!((all[0].seq, all[1].seq), (1, 2));
    }

    #[test]
    fn the_log_stamps_identity_so_a_caller_cannot_invent_it() {
        let root = tmp();
        let conv = ConvId("grp2".into());
        let ev = Timeline::open(&root, &conv)
            .unwrap()
            .append(yuki(), None, said("hi"))
            .unwrap();
        assert_eq!(ev.seq, 1);
        assert_eq!(
            ev.conv, conv,
            "an entry cannot claim to be somewhere it is not"
        );
        assert!(ev.at > 0);
    }

    #[test]
    fn a_failed_turn_loses_nothing_that_was_already_logged() {
        // The whole point of decision 2: what was said is on the timeline
        // BEFORE the turn runs, so a turn that fails cannot take it with it.
        let root = tmp();
        let tl = Timeline::open(&root, &ConvId("grp3".into())).unwrap();
        let asked = tl
            .append(yuki(), None, said("please do the thing"))
            .unwrap();
        let tip = tl.tip().unwrap();
        tl.append(
            j2(),
            Some(asked.seq),
            EventKind::TurnOutcome {
                instance: InstanceKey::new("yuki", "j2"),
                reply: None,
                ok: false,
                note: Some("spawn failed".into()),
                usage: None,
            },
        )
        .unwrap();

        let survived = tl.read_all().unwrap();
        assert!(matches!(survived[0].kind, EventKind::Said { .. }));
        assert_eq!(
            tl.since(tip).unwrap().len(),
            1,
            "only the failed outcome is new"
        );
    }

    #[test]
    fn cause_links_a_delivery_back_to_what_prompted_it() {
        // "Interrupts per outcome" is a join along this chain, and it cannot be
        // reconstructed later because nothing else records it.
        let root = tmp();
        let tl = Timeline::open(&root, &ConvId("grp4".into())).unwrap();
        let asked = tl
            .append(yuki(), None, said("what is the deadline"))
            .unwrap();
        let turn = tl
            .append(
                j2(),
                Some(asked.seq),
                EventKind::TurnOutcome {
                    instance: InstanceKey::new("yuki", "j2"),
                    reply: Some("the 3rd".into()),
                    ok: true,
                    note: None,
                    usage: None,
                },
            )
            .unwrap();
        let delivered = tl
            .append(
                j2(),
                Some(turn.seq),
                EventKind::Delivery {
                    to: "yuki@x".into(),
                    rung: Rung::Read,
                    summary: "the 3rd".into(),
                },
            )
            .unwrap();

        let all = tl.read_all().unwrap();
        let by_seq = |s: u64| all.iter().find(|e| e.seq == s).unwrap().clone();
        let caused_by = by_seq(delivered.cause.unwrap());
        assert_eq!(caused_by.seq, turn.seq);
        assert_eq!(by_seq(caused_by.cause.unwrap()).seq, asked.seq);
    }

    #[test]
    fn tail_is_oldest_first_and_bounded() {
        let root = tmp();
        let tl = Timeline::open(&root, &ConvId("grp5".into())).unwrap();
        for i in 0..5 {
            tl.append(yuki(), None, said(&format!("m{i}"))).unwrap();
        }
        let t = tl.tail(2).unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(
            (t[0].seq, t[1].seq),
            (4, 5),
            "oldest of the tail comes first"
        );
    }

    #[test]
    fn two_conversations_do_not_share_a_log() {
        let root = tmp();
        Timeline::open(&root, &ConvId("x".into()))
            .unwrap()
            .append(yuki(), None, said("x"))
            .unwrap();
        assert!(Timeline::open(&root, &ConvId("y".into()))
            .unwrap()
            .is_empty()
            .unwrap());
    }

    #[test]
    fn the_store_reads_across_conversations() {
        // What the cross-chat digest and "what are you prepped on?" both need:
        // the conversation id is INSIDE the event, so there is a key to join on
        // rather than a filename to parse.
        let root = tmp();
        for name in ["planning", "review"] {
            Timeline::open(&root, &ConvId(name.into()))
                .unwrap()
                .append(yuki(), None, said(&format!("in {name}")))
                .unwrap();
        }
        let store = Store::open(&root);
        assert_eq!(store.conversations().unwrap().len(), 2);
        for (conv, events) in store.tails(10).unwrap() {
            assert!(
                events.iter().all(|e| e.conv == conv),
                "every entry knows its conversation"
            );
        }
        // A timeline written straight to its file, by an older build say, is
        // found too.
        write_timeline(
            &root,
            "from-before",
            &synthetic_timeline("from-before", 3, 9, Mix::default()),
            false,
        );
        assert_eq!(store.conversations().unwrap().len(), 3);
    }

    #[test]
    fn a_conversation_id_survives_a_lossy_slug() {
        // The filename is a slug: "d:a@x|b@y" becomes underscores. The id is
        // read back from the entries, so a 1:1's real id is not lost.
        let root = tmp();
        let conv = ConvId::direct("a@x", "b@y");
        Timeline::open(&root, &conv)
            .unwrap()
            .append(yuki(), None, said("hi"))
            .unwrap();
        assert_eq!(Store::open(&root).conversations().unwrap(), vec![conv]);
    }

    #[test]
    fn a_task_transition_prompts_no_turn_by_itself() {
        // Completion is a state transition, never an answerable message. WHO a
        // transition wakes is a property of the act, decided separately.
        use crate::task::{TaskAct, TaskId};
        let root = tmp();
        let tl = Timeline::open(&root, &ConvId("work3".into())).unwrap();
        let ev = tl
            .append(
                yuki(),
                None,
                EventKind::Task {
                    id: TaskId("t".into()),
                    act: TaskAct::Closed {
                        decided: false,
                        note: None,
                        files: Vec::new(),
                        links: Vec::new(),
                    },
                },
            )
            .unwrap();
        assert!(!ev.can_prompt_a_turn());
    }

    #[test]
    fn the_tip_is_remembered_rather_than_re_derived() {
        // append() used to compute the next sequence number by reading the
        // whole timeline, so writing N entries was O(N^2).
        let root = tmp();
        let tl = Timeline::open(&root, &ConvId("grp6".into())).unwrap();
        tl.append(yuki(), None, said("a")).unwrap();
        assert_eq!(tl.tip().unwrap(), 1);
        tl.append(yuki(), None, said("b")).unwrap();
        assert_eq!(tl.tip().unwrap(), 2);

        // The cache is now (seq, the file length it was observed at), because
        // a remembered tip is only usable while nobody else has appended.
        // Another writer moving the length must invalidate it -- otherwise the
        // cache is exactly the duplicate-seq bug it was cached into.
        let other = Timeline::open(&root, &ConvId("grp6".into())).unwrap();
        other.append(yuki(), None, said("c")).unwrap();
        assert_eq!(
            tl.tip().unwrap(),
            3,
            "a stale cached tip must be re-derived once the file has moved"
        );
    }

    #[test]
    fn two_handles_on_one_conversation_do_not_hand_out_the_same_seq() {
        // main.rs opens a Timeline at three separate sites, so two handles on
        // one conversation is the production shape, not a hypothetical. Each
        // handle cached its own tip, so both assigned the same next seq and the
        // timeline gained two entries claiming to be the same event.
        let root = tmp();
        let conv = ConvId("room".into());
        let a = Timeline::open(&root, &conv).unwrap();
        let b = Timeline::open(&root, &conv).unwrap();
        a.append(yuki(), None, said("from a")).unwrap();
        b.append(yuki(), None, said("from b")).unwrap();
        a.append(yuki(), None, said("from a again")).unwrap();

        let all = a.read_all().unwrap();
        assert_eq!(all.len(), 3, "every append must survive");
        let mut seqs: Vec<u64> = all.iter().map(|e| e.seq).collect();
        let before = seqs.len();
        seqs.sort_unstable();
        seqs.dedup();
        assert_eq!(seqs.len(), before, "seqs must be unique, got {seqs:?}");
    }

    #[test]
    fn concurrent_appends_neither_interleave_nor_are_lost() {
        // `writeln!` issues more than one write syscall, so two writers can
        // split each other's lines down the middle -- which the reader then
        // discards as unparseable, silently, one entry at a time.
        use std::sync::Arc;
        let root = Arc::new(tmp());
        let conv = ConvId("room".into());
        const WRITERS: usize = 8;
        const EACH: usize = 25;

        let mut hs = Vec::new();
        for w in 0..WRITERS {
            let root = Arc::clone(&root);
            let conv = conv.clone();
            hs.push(std::thread::spawn(move || {
                // Its OWN handle, exactly as separate call sites get.
                let tl = Timeline::open(&root, &conv).unwrap();
                for i in 0..EACH {
                    tl.append(yuki(), None, said(&format!("w{w}-{i}"))).unwrap();
                }
            }));
        }
        for h in hs {
            h.join().unwrap();
        }

        // Read the RAW file: read_all() skips a corrupt line, which is exactly
        // the silence being tested for.
        let path = Timeline::open(&root, &conv).unwrap().path().to_path_buf();
        let raw = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(
            lines.len(),
            WRITERS * EACH,
            "every append must be exactly one line"
        );
        let mut seqs = Vec::new();
        for l in &lines {
            let e: Event = serde_json::from_str(l)
                .unwrap_or_else(|e| panic!("a torn line is unreadable forever: {e}\n{l}"));
            seqs.push(e.seq);
        }
        let before = seqs.len();
        seqs.sort_unstable();
        seqs.dedup();
        assert_eq!(seqs.len(), before, "every entry needs its own seq");

        // **And the database agrees with the file** (#1043): every line in it,
        // each once.
        let t = Timeline::open(&root, &conv).unwrap();
        let in_db: Vec<u64> = t
            .tail(WRITERS * EACH + 10)
            .unwrap()
            .iter()
            .map(|e| e.seq)
            .collect();
        assert_eq!(in_db.len(), WRITERS * EACH, "every line is in the database");
    }

    /// **A home whose database is damaged past its first page** (#1043
    /// review, I-1): it opens, since the open reads only the first page, and
    /// fails at the first query that reaches a table. `room-1` holds 300
    /// lines, imported before the damage.
    fn damaged_home() -> PathBuf {
        let root = tmp();
        let lines = synthetic_timeline("room-1", 300, 7, Mix::default());
        write_timeline(&root, "room-1", &lines, false);
        let db = crate::db::Db::open(&root).unwrap();
        crate::db::timelines::catch_up_all(&db).unwrap();
        drop(db);
        let path = root.join(crate::db::file_name());
        let c = rusqlite::Connection::open(&path).unwrap();
        c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .unwrap();
        let page: i64 = c.query_row("PRAGMA page_size", [], |r| r.get(0)).unwrap();
        let page = page as u64;
        drop(c);
        let size = fs::metadata(&path).unwrap().len();
        assert!(size > 4 * page, "tables past the first page");
        let mut bytes = fs::read(&path).unwrap();
        for b in &mut bytes[page as usize..] {
            *b = 0x55;
        }
        fs::write(&path, bytes).unwrap();
        root
    }

    /// **An append reaches the file when the database is damaged** (#1043
    /// review, I-1): the file is the record, and a database that fails after
    /// it opened must not stop it growing.
    #[test]
    fn an_append_reaches_the_file_when_the_database_is_damaged() {
        let root = damaged_home();
        let t = Timeline::open(&root, &ConvId("room-1".into())).unwrap();
        let e = t.append(yuki(), None, said("after the damage")).unwrap();
        assert_eq!(e.seq, 301);
        let all = t.read_all().unwrap();
        assert_eq!(all.len(), 301);
        assert_eq!(all.last().unwrap().seq, 301);
    }

    /// **The windows read the file when the database is damaged** (#1043
    /// review, I-1).
    #[test]
    fn the_windows_read_the_file_when_the_database_is_damaged() {
        let root = damaged_home();
        let t = Timeline::open(&root, &ConvId("room-1".into())).unwrap();
        let file = Timeline::open(&root, &ConvId("room-1".into()))
            .unwrap()
            .reading_the_file();
        assert_eq!(t.tail(5).unwrap(), file.tail(5).unwrap());
        assert_eq!(t.since(290).unwrap(), file.since(290).unwrap());
    }

    /// **The room list reads the files when the database is damaged**
    /// (#1043 review, I-1): capture and the digest go on.
    #[test]
    fn the_room_list_reads_the_files_when_the_database_is_damaged() {
        let root = damaged_home();
        assert_eq!(
            Store::open(&root).conversations().unwrap(),
            vec![ConvId("room-1".into())]
        );
    }

    /// **A database found damaged at boot is set aside and rebuilt** (#1043
    /// review, I-1; spec §2): restarting into the same damage looped the
    /// boot, and repairing the database must never need a person.
    #[test]
    fn a_database_damaged_past_its_first_page_is_set_aside_and_rebuilt_at_boot() {
        let root = damaged_home();
        let (db, caught) = Store::open(&root).catch_up().unwrap();
        assert_eq!(caught.len(), 1);
        assert_eq!(caught[0].1.lines, 300, "every line read again");
        let rows: i64 = db
            .with_read(|c| Ok(c.query_row("SELECT count(*) FROM events", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(rows, 300);
        assert!(root
            .join(format!("{}.aside", crate::db::file_name()))
            .exists());
    }

    /// Ten lines appended, then a power cut: the file keeps seven, and the
    /// database, whose commits outlived the cut, all ten.
    fn cut_after_ten(conv: &ConvId) -> (PathBuf, Timeline) {
        let root = tmp();
        let t = Timeline::open(&root, conv).unwrap();
        for i in 0..10 {
            t.append(yuki(), None, said(&format!("{i}"))).unwrap();
        }
        let raw = fs::read(t.path()).unwrap();
        let keep: usize = raw
            .split_inclusive(|b| *b == b'\n')
            .take(7)
            .map(<[u8]>::len)
            .sum();
        fs::write(t.path(), &raw[..keep]).unwrap();
        (root, t)
    }

    /// **A power cut, then an older build appending, then rolled forward:
    /// it boots** (Yuki, 2026-10-14, on #1050's I1). The older build wrote its
    /// lines where the cut left off, under bytes the database had read; the
    /// file is the record, so the database keeps what they agree on and reads
    /// the rest from the file. The tip stays: seq 10 was handed out.
    #[test]
    fn a_power_cut_then_an_older_build_appending_is_followed_at_the_next_boot() {
        let conv = ConvId("rolled".into());
        let (root, t) = cut_after_ten(&conv);
        let older = jsonl::Appender::<Event>::new(t.path().to_path_buf());
        for i in 0..2 {
            older
                .append(|seq| Event {
                    seq,
                    at: crate::now(),
                    conv: conv.clone(),
                    actor: yuki(),
                    cause: None,
                    kind: said(&format!("from the older build {i}")),
                })
                .unwrap();
        }
        let (_db, caught) = Store::open(&root).catch_up().unwrap();
        assert_eq!(caught.len(), 1, "the boot went on");
        let t = Timeline::open(&root, &conv).unwrap();
        let file: Vec<u64> = t.read_all().unwrap().iter().map(|e| e.seq).collect();
        assert_eq!(file, (1..=9).collect::<Vec<_>>());
        let read: Vec<u64> = t.tail(100).unwrap().iter().map(|e| e.seq).collect();
        assert_eq!(read, file, "the database holds what the file holds");
        assert_eq!(t.tail(1).unwrap(), t.read_all().unwrap()[8..].to_vec());
        assert_eq!(t.append(yuki(), None, said("after")).unwrap().seq, 11);
    }

    /// **An append that went to the file alone after a power cut is
    /// followed** (#1050's I1, the room the boot skipped): the database
    /// couldn't be written, so the line went where the cut left off, with a
    /// seq past the tip it had, which a read connection gives without waiting
    /// on the writer (#1050's re-review, minor 1).
    #[test]
    fn an_append_to_the_file_alone_after_a_power_cut_is_followed() {
        let conv = ConvId("fell-back".into());
        let (root, t) = cut_after_ten(&conv);
        // Held for the test, as the harness holds its own for the run: in the
        // suite, other tests' homes pushed this one out of the registry's
        // recent list during the 5 s wait, and reopening it takes the write
        // lock the other process holds.
        let _held = crate::db::Db::for_home(&root).unwrap();
        // Another process holds the database's write lock past the timeout.
        let other = rusqlite::Connection::open(root.join(crate::db::file_name())).unwrap();
        other.execute_batch("BEGIN IMMEDIATE;").unwrap();
        let e = t.append(yuki(), None, said("while it was busy")).unwrap();
        other.execute_batch("COMMIT;").unwrap();
        assert_eq!(
            e.seq, 11,
            "past the tip the database had: read without waiting on the writer"
        );
        let read: Vec<u64> = t.tail(100).unwrap().iter().map(|e| e.seq).collect();
        assert_eq!(read, vec![1, 2, 3, 4, 5, 6, 7, 11]);
        assert_eq!(t.append(yuki(), None, said("after")).unwrap().seq, 12);
    }

    fn rows_in_db(root: &Path, conv: &str) -> i64 {
        let db = crate::db::Db::for_home(root).unwrap();
        db.with_read(|c| {
            Ok(c.query_row(
                "SELECT count(*) FROM events WHERE slug = ?1",
                [ConvId(conv.into()).slug()],
                |r| r.get(0),
            )?)
        })
        .unwrap()
    }

    /// **The database answers as the file does** (#1043, spec §5): the same
    /// windows over the same synthetic timelines, with lines of a kind no
    /// build knows, a torn last line, retractions, fired jobs and calls.
    #[test]
    fn the_database_answers_the_windows_as_the_file_does() {
        let cases: [(usize, usize, bool); 6] = [
            (1, 0, true),
            (37, 0, false),
            (37, 7, true),
            (300, 0, false),
            (900, 41, true),
            (2500, 0, false),
        ];
        for (case, (n, unknown, torn)) in cases.into_iter().enumerate() {
            let root = tmp();
            let conv = format!("parity-{case}");
            let lines = synthetic_timeline(
                &conv,
                n,
                case as u64 + 1,
                Mix {
                    unknown_every: unknown,
                    ..Mix::default()
                },
            );
            write_timeline(&root, &conv, &lines, torn);
            let db = Timeline::open(&root, &ConvId(conv.clone())).unwrap();
            let file = Timeline::open(&root, &ConvId(conv.clone()))
                .unwrap()
                .reading_the_file();
            let n = n as u64;
            for k in [0, 1, 2, 7, 20, 40, 100, n as usize, n as usize + 3] {
                assert_eq!(
                    db.tail(k).unwrap(),
                    file.tail(k).unwrap(),
                    "tail({k}), case {case}"
                );
                assert_eq!(
                    db.conversation_tail(k).unwrap(),
                    file.conversation_tail(k).unwrap(),
                    "conversation_tail({k}), case {case}"
                );
            }
            for s in [0, 1, n / 2, n.saturating_sub(1), n, n + 5] {
                assert_eq!(
                    db.since(s).unwrap(),
                    file.since(s).unwrap(),
                    "since({s}), case {case}"
                );
            }
        }
    }

    /// **What an append wrote is in the database before it returns**: the
    /// catch-up after the line, in the same transaction, imported it.
    #[test]
    fn the_line_appended_is_in_the_database_when_the_append_returns() {
        let root = tmp();
        let t = Timeline::open(&root, &ConvId("both".into())).unwrap();
        t.append(yuki(), None, said("one")).unwrap();
        assert_eq!(rows_in_db(&root, "both"), 1);
        t.append(
            Actor::Harness,
            None,
            EventKind::Decision {
                what: "w".into(),
                reason: "r".into(),
            },
        )
        .unwrap();
        assert_eq!(rows_in_db(&root, "both"), 2);
    }

    /// **A power cut that took lines from the file never reuses their seqs**
    /// (Yuki, 2026-10-13, the review's I2).
    #[test]
    fn an_append_after_the_file_lost_lines_takes_a_seq_past_them() {
        let root = tmp();
        let conv = ConvId("cut".into());
        let t = Timeline::open(&root, &conv).unwrap();
        for i in 0..10 {
            t.append(yuki(), None, said(&format!("{i}"))).unwrap();
        }
        let raw = fs::read(t.path()).unwrap();
        let keep: usize = raw
            .split_inclusive(|b| *b == b'\n')
            .take(7)
            .map(<[u8]>::len)
            .sum();
        fs::write(t.path(), &raw[..keep]).unwrap();
        // A new handle, as after the restart a power cut means.
        let t = Timeline::open(&root, &conv).unwrap();
        let e = t.append(yuki(), None, said("after")).unwrap();
        assert_eq!(e.seq, 11, "seqs 8 to 10 were handed out before the cut");
        let seqs: Vec<u64> = t.tail(100).unwrap().iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3, 4, 5, 6, 7, 11]);
    }

    /// **A file of no records reads as empty, and still refuses an append**
    /// (the plan's ruling 3): the database holds no rows for lines with no
    /// seq, while the file's own reader still guards the next seq.
    #[test]
    fn a_file_with_no_records_reads_empty_and_still_refuses_an_append() {
        let root = tmp();
        let t = Timeline::open(&root, &ConvId("garbage".into())).unwrap();
        fs::write(t.path(), "not json\nnor this\n").unwrap();
        assert!(t.tail(10).unwrap().is_empty());
        assert!(t.append(yuki(), None, said("x")).is_err());
    }
    /// **Another process appending at once** (`vilago retract` is one, #1043):
    /// three processes, 25 lines each, through the database's write lock and
    /// the file's `flock`. None is lost, none shares a seq, and the database
    /// holds what the file holds.
    #[test]
    fn appends_from_another_process_are_neither_lost_nor_given_a_used_seq() {
        let root = tmp();
        let conv = ConvId("two-processes".into());
        let me = std::env::current_exe().unwrap();
        let child = |tag: &str| {
            std::process::Command::new(&me)
                .args([
                    "--exact",
                    "timeline::tests::append_as_another_process",
                    "--ignored",
                    "--test-threads=1",
                ])
                .env("VILAGO_TEST_APPEND_HOME", &root)
                .env("VILAGO_TEST_APPEND_TAG", tag)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        };
        let kids = [child("a"), child("b")];
        let t = Timeline::open(&root, &conv).unwrap();
        for i in 0..25 {
            t.append(yuki(), None, said(&format!("here-{i}"))).unwrap();
        }
        for k in kids {
            let out = k.wait_with_output().unwrap();
            assert!(
                out.status.success(),
                "the other process appended: {}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
        let all = t.read_all().unwrap();
        assert_eq!(all.len(), 75);
        let mut seqs: Vec<u64> = all.iter().map(|e| e.seq).collect();
        seqs.sort_unstable();
        seqs.dedup();
        assert_eq!(seqs.len(), 75, "every line has its own seq");
        assert_eq!(
            rows_in_db(&root, "two-processes"),
            75,
            "the database holds them all"
        );
        assert_eq!(t.tail(100).unwrap(), all, "and answers as the file does");
    }

    /// The kind tag an entry was written with.
    fn tag(e: &Event) -> String {
        serde_json::to_value(e).unwrap()["kind"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// What a narrowing keeps, said in Rust, for the parity tests.
    fn keeps(n: &Narrow<'_>, e: &Event) -> bool {
        let kind = (n.kinds.is_empty() && !n.conversation)
            || n.kinds.contains(&tag(e).as_str())
            || (n.conversation && e.kind.is_conversation());
        let agent = n.instance.is_none_or(|i| match &e.kind {
            EventKind::TurnOutcome { instance, .. }
            | EventKind::WorkOutcome { instance, .. }
            | EventKind::Changed { instance, .. }
            | EventKind::Stopped { instance, .. } => instance == i,
            _ => false,
        });
        kind && agent && n.after.is_none_or(|a| e.seq > a) && n.before.is_none_or(|b| e.seq < b)
    }

    /// A synthetic room of `n` entries, every 37th of a kind no build knows.
    fn synthetic_room(n: usize, seed: u64) -> Timeline {
        let root = tmp();
        let mix = Mix {
            unknown_every: 37,
            ..Mix::default()
        };
        write_timeline(
            &root,
            "narrow",
            &synthetic_timeline("narrow", n, seed, mix),
            false,
        );
        Timeline::open(&root, &ConvId("narrow".into())).unwrap()
    }

    /// **A narrowed read hands over exactly what it narrows to** (#1043 PR
    /// 3): in file order and newest first, for each narrowing the readers use.
    #[test]
    fn a_narrowed_read_hands_over_exactly_what_it_narrows_to() {
        let t = synthetic_room(1500, 3);
        let all = t.read_all().unwrap();
        let j1 = InstanceKey::new("yuki", "j1");
        let narrows = [
            Narrow {
                kinds: &["said"],
                ..Narrow::default()
            },
            Narrow {
                kinds: &["retracted", "arrived"],
                ..Narrow::default()
            },
            Narrow {
                conversation: true,
                ..Narrow::default()
            },
            Narrow {
                kinds: &["work_outcome"],
                conversation: true,
                ..Narrow::default()
            },
            Narrow {
                kinds: &["task"],
                conversation: true,
                ..Narrow::default()
            },
            Narrow {
                kinds: &["turn_outcome"],
                instance: Some(&j1),
                ..Narrow::default()
            },
            Narrow {
                conversation: true,
                after: Some(700),
                ..Narrow::default()
            },
            Narrow {
                after: Some(699),
                before: Some(701),
                ..Narrow::default()
            },
            Narrow::default(),
        ];
        for n in &narrows {
            let want: Vec<Event> = all.iter().filter(|e| keeps(n, e)).cloned().collect();
            assert!(!want.is_empty(), "{n:?} keeps something");
            assert_eq!(t.oldest(n).unwrap(), want, "{n:?} in file order");
            let mut newest = t.newest(n, |_| false).unwrap();
            newest.reverse();
            assert_eq!(newest, want, "{n:?} newest first");
        }
    }

    /// **Newest first, a narrowed read stops where it's told.**
    #[test]
    fn a_narrowed_read_stops_where_it_is_told() {
        let t = synthetic_room(600, 4);
        let said = Narrow {
            kinds: &["said"],
            ..Narrow::default()
        };
        let every = t.newest(&said, |_| false).unwrap();
        let mut n = 0;
        let got = t
            .newest(&said, |_| {
                n += 1;
                n == 3
            })
            .unwrap();
        assert_eq!(got, every[..3].to_vec());
    }

    /// **The corrections are every retraction and arrival, in file order.**
    #[test]
    fn the_corrections_are_every_retraction_and_arrival() {
        let t = synthetic_room(1500, 5);
        let want: Vec<Event> = t
            .read_all()
            .unwrap()
            .into_iter()
            .filter(|e| {
                matches!(
                    e.kind,
                    EventKind::Retracted { .. } | EventKind::Arrived { .. }
                )
            })
            .collect();
        assert!(want.len() > 10);
        assert_eq!(t.corrections().unwrap(), want);
    }

    /// **A catch-up read narrowly says what it said reading everything**
    /// (#1043 PR 3; spec §3): `catchup::between`, and the arrivals its lines
    /// are rendered with, over many ranges, for each agent and none.
    #[test]
    fn a_catch_up_read_narrowly_says_what_it_said_reading_everything() {
        let t = synthetic_room(1500, 6);
        let all = t.read_all().unwrap();
        let (j1, j2) = (
            InstanceKey::new("yuki", "j1"),
            InstanceKey::new("yuki", "j2"),
        );
        for (after, before) in [
            (0, 1501),
            (0, 2),
            (10, 40),
            (700, 760),
            (1200, 1499),
            (1490, 1501),
            (900, 900),
        ] {
            let narrow = t.for_catch_up(after, before).unwrap();
            assert_eq!(crate::event::arrived(&narrow), crate::event::arrived(&all));
            for me in [None, Some(&j1), Some(&j2)] {
                assert_eq!(
                    crate::catchup::between(&narrow, after, before, me),
                    crate::catchup::between(&all, after, before, me),
                    "({after}, {before}) for {me:?}"
                );
            }
        }
    }

    /// **The message a turn is about is found by its id** (#1043 PR 3): the
    /// newest `Said` of it, as `rows::driving_seq` found it in everything.
    #[test]
    fn the_message_a_turn_is_about_is_found_by_its_id() {
        let t = synthetic_room(1500, 7);
        let all = t.read_all().unwrap();
        let ids: Vec<String> = all
            .iter()
            .filter_map(|e| match &e.kind {
                EventKind::Said { msg: Some(m), .. } => Some(m.rfc724.clone()),
                _ => None,
            })
            .collect();
        assert!(ids.len() > 50);
        for id in ids.iter().step_by(7) {
            let want = all
                .iter()
                .rev()
                .find(
                    |e| matches!(&e.kind, EventKind::Said { msg: Some(m), .. } if m.rfc724 == *id),
                )
                .map(|e| e.seq);
            assert_eq!(t.said_seq(id).unwrap(), want, "{id}");
        }
        assert_eq!(t.said_seq("nobody@x").unwrap(), None);
        assert_eq!(t.said_seq("").unwrap(), None);
    }

    /// **A row this build couldn't read is never narrowed out** (#1043 PR 3;
    /// PR 1's I3): its columns are empty, and a later build sharing the
    /// database may know its kind. The reader then skips it.
    #[test]
    fn a_row_this_build_could_not_read_is_never_narrowed_out() {
        let root = tmp();
        let conv = ConvId("newer".into());
        let t = Timeline::open(&root, &conv).unwrap();
        t.append(yuki(), None, said("before")).unwrap();
        let mut f = fs::OpenOptions::new().append(true).open(t.path()).unwrap();
        std::io::Write::write_all(
            &mut f,
            b"{\"seq\":2,\"at\":2,\"conv\":\"newer\",\"actor\":{\"origin\":\"harness\"},\"cause\":null,\"kind\":\"from_a_newer_build\"}\n",
        )
        .unwrap();
        t.append(yuki(), None, said("after")).unwrap();
        let j1 = InstanceKey::new("yuki", "j1");
        let n = Narrow {
            conversation: true,
            instance: Some(&j1),
            ..Narrow::default()
        };
        let (cond, ps) = n.condition();
        let mut params = vec![rusqlite::types::Value::Text(conv.slug())];
        params.extend(ps);
        let db = crate::db::Db::for_home(&root).unwrap();
        let seqs: Vec<i64> = db
            .with_read(|c| {
                let mut st = c.prepare(&format!(
                    "SELECT seq FROM events WHERE slug = ?1 AND ({cond}) ORDER BY off"
                ))?;
                let v = st
                    .query_map(rusqlite::params_from_iter(params.iter()), |r| r.get(0))?
                    .collect::<rusqlite::Result<Vec<i64>>>()?;
                Ok(v)
            })
            .unwrap();
        assert_eq!(
            seqs,
            vec![2],
            "the row no build here can read is handed over"
        );
        assert!(t.newest(&n, |_| false).unwrap().is_empty(), "and skipped");
    }

    /// **Narrowed reads answer from the file when the database is damaged**
    /// (#1043 PR 3, and I-1): the whole file is read, and the reader's own
    /// rule judges every entry of it, so it gives the same answer.
    #[test]
    fn narrowed_reads_answer_from_the_file_when_the_database_is_damaged() {
        let root = damaged_home();
        let t = Timeline::open(&root, &ConvId("room-1".into())).unwrap();
        let all = t.read_all().unwrap();
        let is_said = |e: &Event| matches!(e.kind, EventKind::Said { .. });
        let n = Narrow {
            kinds: &["said"],
            ..Narrow::default()
        };
        assert_eq!(
            t.newest(&n, |e| is_said(e)).unwrap().last(),
            all.iter().rev().find(|e| is_said(e))
        );
        assert_eq!(
            t.oldest(&n)
                .unwrap()
                .into_iter()
                .filter(|e| is_said(e))
                .collect::<Vec<_>>(),
            all.iter()
                .filter(|e| is_said(e))
                .cloned()
                .collect::<Vec<_>>()
        );
        assert_eq!(
            t.corrections().unwrap().len(),
            all.iter()
                .filter(|e| matches!(
                    e.kind,
                    EventKind::Retracted { .. } | EventKind::Arrived { .. }
                ))
                .count()
        );
    }

    /// The other process, for the test above. It does nothing unless that
    /// test runs it.
    #[test]
    #[ignore = "run by appends_from_another_process_are_neither_lost_nor_given_a_used_seq"]
    fn append_as_another_process() {
        let (Ok(root), Ok(tag)) = (
            std::env::var("VILAGO_TEST_APPEND_HOME"),
            std::env::var("VILAGO_TEST_APPEND_TAG"),
        ) else {
            return;
        };
        let t = Timeline::open(Path::new(&root), &ConvId("two-processes".into())).unwrap();
        for i in 0..25 {
            t.append(yuki(), None, said(&format!("{tag}-{i}"))).unwrap();
        }
    }
    /// The seqs the rows `sql` selects, unread ones included.
    fn seqs_selected(root: &Path, conv: &str, (sql, ps): (String, Vec<Sql>)) -> Vec<u64> {
        let mut params = vec![Sql::Text(ConvId(conv.into()).slug())];
        params.extend(ps);
        crate::db::Db::for_home(root)
            .unwrap()
            .with_read(|c| {
                let mut st = c.prepare(&sql)?;
                let lines = st
                    .query_map(rusqlite::params_from_iter(params.iter()), |r| {
                        r.get::<_, String>(0)
                    })?
                    .collect::<rusqlite::Result<Vec<String>>>()?;
                Ok(lines
                    .iter()
                    .map(|l| {
                        serde_json::from_str::<serde_json::Value>(l).unwrap()["seq"]
                            .as_u64()
                            .unwrap()
                    })
                    .collect())
            })
            .unwrap()
    }

    /// **A sparse read hands over what the walk does** (#1043 PR 4): the same
    /// rows in the same order, the ones this build couldn't read among them,
    /// newest first and in file order, for an agent or none and a seq range or
    /// none.
    #[test]
    fn a_sparse_read_hands_over_what_the_walk_does() {
        use crate::test_support::{synthetic_timeline, write_timeline, Mix};
        let root = tmp();
        let mut lines = synthetic_timeline(
            "sparse",
            1500,
            7,
            Mix {
                unknown_every: 23,
                ..Mix::default()
            },
        );
        // **Unread rows of a kind a sparse read asks for, and of no kind at
        // all** (#1043 PR 4's review): each must come once, from one half.
        let next = lines.len() as u64 + 1;
        let mut broken = lines
            .iter()
            .find(|l| l["kind"] == "turn_outcome")
            .unwrap()
            .clone();
        broken["seq"] = next.into();
        broken["ok"] = "not a bool".into();
        let mut kindless = lines[0].clone();
        kindless["seq"] = (next + 1).into();
        kindless.as_object_mut().unwrap().remove("kind");
        lines.extend([broken, kindless]);
        write_timeline(&root, "sparse", &lines, false);
        let t = Timeline::open(&root, &ConvId("sparse".into())).unwrap();
        let agents: Vec<InstanceKey> = lines
            .iter()
            .filter_map(|l| {
                let i = &l["instance"];
                Some((
                    i["human"].as_str()?.to_owned(),
                    i["agent"].as_str()?.to_owned(),
                ))
            })
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .map(|(h, a)| InstanceKey::new(&h, &a))
            .collect();
        assert!(!agents.is_empty(), "the timeline has agents' outcomes");
        let nobody = InstanceKey::new("yuki", "nobody");
        let kinds: [&[&str]; 2] = [&["retracted", "arrived"], &["turn_outcome"]];
        let mut unread_seen = false;
        for kinds in kinds {
            for instance in std::iter::once(None)
                .chain(agents.iter().map(Some))
                .chain([Some(&nobody)])
            {
                for (after, before) in [(None, None), (Some(300), None), (Some(300), Some(900))] {
                    let walk = Narrow {
                        kinds,
                        instance,
                        after,
                        before,
                        ..Narrow::default()
                    };
                    let sparse = Narrow {
                        sparse: true,
                        ..walk
                    };
                    let case = format!("{kinds:?} {instance:?} {after:?} {before:?}");
                    for newest in [false, true] {
                        let want = seqs_selected(&root, "sparse", walk.sql(newest));
                        assert_eq!(
                            seqs_selected(&root, "sparse", sparse.sql(newest)),
                            want,
                            "{case} newest {newest}"
                        );
                    }
                    let read = t.oldest(&walk).unwrap();
                    // More rows selected than parse: unread ones were among them.
                    unread_seen |=
                        seqs_selected(&root, "sparse", walk.sql(false)).len() > read.len();
                    assert_eq!(t.oldest(&sparse).unwrap(), read, "{case}");
                    let mut n = 0;
                    let mut m = 0;
                    assert_eq!(
                        t.newest(&sparse, |_| {
                            n += 1;
                            n == 5
                        })
                        .unwrap(),
                        t.newest(&walk, |_| {
                            m += 1;
                            m == 5
                        })
                        .unwrap(),
                        "{case}"
                    );
                }
            }
        }
        assert!(
            unread_seen,
            "rows no build here can read were among those handed over"
        );
        for kinds in [&["turn_outcome"][..], &["retracted", "arrived"][..]] {
            let sparse = Narrow {
                kinds,
                instance: Some(&nobody),
                sparse: true,
                ..Narrow::default()
            };
            let got = seqs_selected(&root, "sparse", sparse.sql(false));
            assert!(
                got.contains(&next) && got.contains(&(next + 1)),
                "{kinds:?}: the broken turn_outcome and the kindless line: {got:?}"
            );
        }
    }

    /// **A sparse read is planned by its indexes, not as a walk of the room**
    /// (#1043 PR 4): the rows of its kinds by `events_kind`, and the rows this
    /// build couldn't read by `events_convo`. A walk scans the whole room
    /// when the read goes to the end.
    #[test]
    fn a_sparse_read_is_planned_by_its_indexes() {
        let root = tmp();
        let t = Timeline::open(&root, &ConvId("planned".into())).unwrap();
        t.append(yuki(), None, said("hello")).unwrap();
        let (sql, ps) = Narrow {
            kinds: &["retracted", "arrived"],
            sparse: true,
            ..Narrow::default()
        }
        .sql(false);
        let mut params = vec![Sql::Text(ConvId("planned".into()).slug())];
        params.extend(ps);
        let plan: Vec<String> = crate::db::Db::for_home(&root)
            .unwrap()
            .with_read(|c| {
                let mut st = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
                let v = st
                    .query_map(rusqlite::params_from_iter(params.iter()), |r| {
                        r.get::<_, String>(3)
                    })?
                    .collect::<rusqlite::Result<Vec<String>>>()?;
                Ok(v)
            })
            .unwrap();
        assert!(
            plan.iter().any(|d| d.contains("USING INDEX events_kind")),
            "{plan:?}"
        );
        assert!(
            plan.iter()
                .any(|d| d.contains("USING INDEX events_convo (slug=? AND convo=?)")),
            "{plan:?}"
        );
        assert!(
            !plan.iter().any(|d| d.contains("convo>?")),
            "a range of events_convo is every readable row: {plan:?}"
        );
    }
}

/// **Counting raw entries counted the wrong thing.**
#[cfg(test)]
mod conversation_window {
    use super::*;
    use crate::event::{Actor, EventKind, Part};
    use crate::ids::ConvId;

    fn tl() -> Timeline {
        Timeline::open(
            &crate::test_support::scratch("vilagoconvwin"),
            &ConvId("room1".into()),
        )
        .unwrap()
    }

    fn said(t: &Timeline, text: &str) {
        t.append(
            Actor::Harness,
            None,
            EventKind::Said {
                parts: vec![Part::text(text)],
                msg: None,
                via: None,
            },
        )
        .unwrap();
    }

    fn decision(t: &Timeline, what: &str) {
        t.append(
            Actor::Harness,
            None,
            EventKind::Decision {
                what: what.into(),
                reason: String::new(),
            },
        )
        .unwrap();
    }

    /// MEASURED 2026-09-16 on a live room of 2,155 entries: the last twenty
    /// held 17 decisions, 2 messages and 1 outcome. A routed agent's entire
    /// memory of the conversation was two messages, because one work turn
    /// making 16 `run` calls flushes the window on its own.
    #[test]
    fn a_burst_of_tool_calls_no_longer_flushes_the_conversation() {
        let t = tl();
        for i in 0..5 {
            said(&t, &format!("message {i}"));
        }
        for i in 0..16 {
            decision(&t, &format!("tool run ok {i}"));
        }

        let raw = t.tail(20).unwrap();
        let in_raw = raw.iter().filter(|e| e.kind.is_conversation()).count();
        assert!(
            in_raw < 5,
            "the old window should lose messages to the tool calls, got {in_raw}"
        );

        let kept = t.conversation_tail(5).unwrap();
        assert_eq!(
            kept.iter().filter(|e| e.kind.is_conversation()).count(),
            5,
            "every message is kept however many tool calls follow it"
        );
    }

    /// Everything after the oldest kept message comes too: `retracted` reads
    /// `Retracted` events to know what to drop, and the pass sweep reads
    /// decisions. Filtering them out here would break both silently.
    #[test]
    fn the_other_kinds_after_the_oldest_message_are_carried_along() {
        let t = tl();
        said(&t, "first");
        decision(&t, "a decision between");
        said(&t, "second");
        let kept = t.conversation_tail(2).unwrap();
        assert_eq!(kept.len(), 3, "the decision between them is still there");
    }

    /// A PASS is a TurnOutcome with no reply. An agent that passed said
    /// nothing, so it must not consume one of the slots.
    #[test]
    fn a_pass_does_not_count_as_something_said() {
        let t = tl();
        for _ in 0..3 {
            t.append(
                Actor::Harness,
                None,
                EventKind::TurnOutcome {
                    instance: crate::ids::InstanceKey::new("yuki", "j1"),
                    reply: None,
                    ok: true,
                    note: None,
                    usage: None,
                },
            )
            .unwrap();
        }
        said(&t, "the only thing anybody said");
        let kept = t.conversation_tail(3).unwrap();
        assert_eq!(kept.iter().filter(|e| e.kind.is_conversation()).count(), 1);
    }

    /// Fewer messages than asked for is the ordinary case in a new room, and
    /// must return what there is rather than nothing.
    #[test]
    fn a_short_room_returns_everything_it_has() {
        let t = tl();
        said(&t, "hello");
        assert_eq!(t.conversation_tail(20).unwrap().len(), 1);
        assert_eq!(tl().conversation_tail(20).unwrap().len(), 0);
    }
}
