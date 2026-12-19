//! **Stoppable turns** (#1296; step 1 of
//! `docs/designs/2026-10-29-supersession.md`): the registry of turns that can
//! be stopped, and `take_turn_bounded`'s wait on a turn's stop.
//!
//! **Three kinds of turn are entered:**
//! - **work turns** (step 1): their stop is a row's cancel, or its
//!   reassignment by somebody else, which the work lane's watch sees
//!   (`work::watch_the_row`) and sets on the turn's token, found here;
//! - **answer turns that answer a person's message** (step 3), with what they
//!   answer: the watcher (`crate::watcher`) judges a person's next message
//!   against it, and sets the token on YES;
//! - **answer turns that answer one of this install's agents** (step 4), by
//!   the @-naming answer that drove the walk: in a group, that agent's next
//!   such answer may stop it (Yuki, question 8, (a)).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use vilago_core::stop::{Mode, Stop, Superseded};
use vilago_core::{ConvId, HumanId, InstanceKey, TaskId};

use crate::turn_types::Phase;

/// **Who wrote, or who asked** (#1296, steps 3 and 4): a person of this
/// install, or in a group one of its agents (Yuki, question 2).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum By {
    Person(HumanId),
    Agent(InstanceKey),
}

/// **What an answer turn answers**, entered with it (#1296, step 3): the
/// ask's last 1,200 characters, for the judge, and who asked, for the sender
/// rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Answering {
    pub(crate) excerpt: String,
    /// **Whom the turn answers**, its asker: the agent's own person for
    /// `Requester::Owner`, the person for a `Requester::Other` who is one,
    /// the agent whose @-naming answer drove the walk (step 4), else `None`.
    pub(crate) asker: Option<By>,
}

/// **What `phase`'s turn answers, if it is entered** (#1296, step 3): an
/// answer turn with no set prompt, whose ask is a person's message. Not a
/// first message or an introduction, which have a set prompt, and not a
/// fired job, whose ask is the `Fired` event: nobody wrote to be stopped by.
/// Nor an answer to an agent's message, which [`answering_turn`] enters from
/// the message itself (step 4). **Nor a turn that answers nobody**
/// (`Requester::System`), a review's wake say: its newest person's message
/// isn't what it answers (deploy's review of #1326, H4).
pub(crate) fn answering(
    phase: &Phase,
    prompt: Option<&str>,
    tail: &[vilago_core::Event],
    key: &InstanceKey,
    requester: &vilago_tools::Requester,
) -> Option<Answering> {
    use vilago_core::{Actor, EventKind};
    if !matches!(phase, Phase::Answer) || prompt.is_some() {
        return None;
    }
    let asker = match requester {
        vilago_tools::Requester::Owner => Some(By::Person(key.human.clone())),
        vilago_tools::Requester::Other {
            party: Some(vilago_core::Party::Human { human }),
            ..
        } => Some(By::Person(human.clone())),
        vilago_tools::Requester::Other {
            party: Some(vilago_core::Party::Agent { .. }),
            ..
        } => return None,
        vilago_tools::Requester::System => return None,
        _ => None,
    };
    let ask = crate::prompt::the_ask(tail, key)?;
    let (EventKind::Said { parts, .. }, Actor::Person { .. }) = (&ask.kind, &ask.actor) else {
        return None;
    };
    Some(Answering {
        excerpt: excerpt_of(parts),
        asker,
    })
}

/// **What `phase`'s turn answers, if it is entered**, for a turn started by
/// `turn`: as [`answering`], and from step 4 **an answer to one of this
/// install's agents** too, in a group. Its ask is the walk's driving message,
/// the agent's @-naming answer that started `turn`, not `the_ask`, which is
/// the newest person's message whenever one is in the tail (Yuki, question
/// 8, (a): only that agent's next answer may stop it).
///
/// **A person's ask only when it is what started the turn** (deploy's review
/// of #1326, H4's stricter half): `the_ask` is the newest person's message,
/// which in a group may be somebody else's than the one the walk answers.
/// A ring note's ask is matched by its echo, the line that showed its words.
///
/// **A long reply's whole text** (deploy's review of #1326, N3): one goes out
/// as a file under its lead line, and the file is copied into the room's
/// folder as it arrives. `read_room` reads it there, by its path in the
/// folder and the hash it was copied with, so the ask is the reply, not its
/// lead line.
pub(crate) fn answering_turn(
    phase: &Phase,
    prompt: Option<&str>,
    tail: &[vilago_core::Event],
    key: &InstanceKey,
    requester: &vilago_tools::Requester,
    turn: &vilago_core::TurnId,
    read_room: &dyn Fn(&str, &str) -> Option<String>,
) -> Option<Answering> {
    use vilago_core::{Actor, EventKind};
    let vilago_tools::Requester::Other {
        party: Some(vilago_core::Party::Agent { instance }),
        ..
    } = requester
    else {
        let found = answering(phase, prompt, tail, key, requester)?;
        return asks_what_started(tail, key, turn).then_some(found);
    };
    if !matches!(phase, Phase::Answer) || prompt.is_some() || instance == key {
        return None;
    }
    let id = turn.message_id()?;
    let ask = tail.iter().rev().find(|e| {
        matches!(&e.kind, EventKind::Said { msg: Some(m), .. } if m.rfc724 == id)
            && matches!(&e.actor, Actor::Agent { instance: by } if by == instance)
    })?;
    let EventKind::Said { parts, .. } = &ask.kind else {
        return None;
    };
    let whole = parts.iter().find_map(|p| match p {
        vilago_core::event::Part::Media {
            name: Some(name),
            copied: vilago_core::attach::Copied::At { path, sha256 },
            ..
        } if name.ends_with(".md") => read_room(path, sha256),
        _ => None,
    });
    Some(Answering {
        excerpt: match whole {
            Some(text) => vilago_core::supersede::excerpt(&text),
            None => excerpt_of(parts),
        },
        asker: Some(By::Agent(instance.clone())),
    })
}

/// **The most of a long reply's file that is read** for the judge (#1326's
/// review, N3), whose excerpt is its last 1,200 characters anyway.
pub(crate) const LONG_REPLY_MAX: u64 = 1 << 20;

/// **A long reply copied into `conv`'s room folder**, by its path there and
/// the hash it was copied with, as text (#1326's review, N3).
///
/// **The folder is its members' to write** (deploy's review of #1327, B1),
/// so the file is opened beneath it with no link at any component and as a
/// regular file only, never blocking (`atomic::open_regular_beneath`): a link
/// to another room, to `/dev/zero`, or a FIFO at its name, reads nothing. At
/// most [`LONG_REPLY_MAX`] bytes are read, and they must be the bytes it was
/// copied as.
pub(crate) fn read_in_room(home: &Path, conv: &ConvId, rel: &str, sha256: &str) -> Option<String> {
    let room = vilago_tools::room_dir(home, conv).ok()?;
    let f = vilago_core::atomic::open_regular_beneath(&room, Path::new(rel)).ok()?;
    let text = read_bounded(f)?;
    (sha256_hex(text.as_bytes()) == sha256).then_some(text)
}

/// **At most [`LONG_REPLY_MAX`] bytes of `f`, as text**: `None` past the
/// bound, or when it isn't UTF-8.
pub(crate) fn read_bounded(f: impl std::io::Read) -> Option<String> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    f.take(LONG_REPLY_MAX + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > LONG_REPLY_MAX {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// **Whether `the_ask` is the message that started `turn`**, by its
/// Message-ID, or a ring note's by its echo (#1327's review, N4).
fn asks_what_started(
    tail: &[vilago_core::Event],
    key: &InstanceKey,
    turn: &vilago_core::TurnId,
) -> bool {
    let Some(id) = turn.message_id().or_else(|| turn.echo()) else {
        return false;
    };
    crate::prompt::the_ask(tail, key).is_some_and(|ask| {
        matches!(&ask.kind, vilago_core::EventKind::Said { msg: Some(m), .. } if m.rfc724 == id)
    })
}

/// A message's words, cut for the judge.
fn excerpt_of(parts: &[vilago_core::event::Part]) -> String {
    let text: Vec<&str> = parts
        .iter()
        .filter_map(|p| match p {
            vilago_core::event::Part::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    vilago_core::supersede::excerpt(&text.join("\n"))
}

/// **How long `say` waits between looks at its turn's token.** A held Claude
/// Code process's reply is waited for in slices this long, so a stop is seen
/// within one.
pub(crate) const SAY_SLICE: Duration = Duration::from_millis(250);

/// **How long the wait gives a runtime that ends itself**, once its token is
/// stopped: the group's SIGTERM grace, one slice of `say`'s wait, and a
/// second more. Past it the turn is dropped anyway, and that is logged.
pub(crate) const ENDS_ITSELF_WITHIN: Duration = crate::claude_code::END_GRACE
    .saturating_add(SAY_SLICE)
    .saturating_add(Duration::from_secs(1));

/// **What a stoppable turn is found by.** `Phase` derives only `Clone` and
/// `PartialEq`, so the key holds a projection of it: its name, and a work
/// turn's row.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct StopKey {
    home: PathBuf,
    conv: ConvId,
    instance: InstanceKey,
    phase: &'static str,
    task: Option<TaskId>,
}

impl StopKey {
    /// **An answer turn's** (step 3): what the watcher looks the turn a
    /// person's message may stop up by.
    pub(crate) fn for_answer(home: &Path, conv: &ConvId, instance: &InstanceKey) -> Self {
        StopKey {
            home: home.to_path_buf(),
            conv: conv.clone(),
            instance: instance.clone(),
            phase: "answer",
            task: None,
        }
    }

    pub(crate) fn home(&self) -> &Path {
        &self.home
    }

    pub(crate) fn conv(&self) -> &ConvId {
        &self.conv
    }

    pub(crate) fn instance(&self) -> &InstanceKey {
        &self.instance
    }

    /// A work turn's: what the work lane's watch looks its row's turn up by.
    pub(crate) fn for_work(
        home: &Path,
        conv: &ConvId,
        instance: &InstanceKey,
        task: &TaskId,
    ) -> Self {
        StopKey {
            home: home.to_path_buf(),
            conv: conv.clone(),
            instance: instance.clone(),
            phase: "work",
            task: Some(task.clone()),
        }
    }
}

struct Entry {
    stop: Stop,
    /// This turn's own: `TurnId` is shared by every turn a message starts.
    identity: u64,
    /// What an answer turn answers (step 3); `None` for work.
    answering: Option<Answering>,
    /// What a work turn's row is (step 5); `None` for an answer turn.
    about: Option<std::sync::Arc<WorkAbout>>,
    /// When it was entered (step 5): how long the work has run, and which
    /// is newest.
    began: std::time::Instant,
}

/// **What a work turn's row is** (#1296, step 5), read from the row where
/// `work::work_turn` builds its turn: what its person's next message is told
/// is running for them (`working_for`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkAbout {
    pub(crate) for_whom: Option<vilago_core::ForWhom>,
    /// Its headline, and whose words those are (`Row::titler`).
    pub(crate) title: String,
    pub(crate) titler: Option<vilago_core::Party>,
    /// Its room's name, as its agent's Delta Chat names it.
    pub(crate) room: String,
}

/// **A work turn running for a person** (step 5), as `working_for` lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Working {
    pub(crate) task: TaskId,
    /// The row's room.
    pub(crate) conv: ConvId,
    pub(crate) about: std::sync::Arc<WorkAbout>,
    /// How long it has run.
    pub(crate) for_secs: u64,
}

/// **How many running rows an answer turn is told of** (step 5), newest first.
pub(crate) const WORKING_TOLD: usize = 3;

/// **The work `instance` is running in `home` for `person` now** (#1296,
/// step 5), newest first, at most [`WORKING_TOLD`]: only a running work turn
/// is entered, so this is what runs now, and nothing once it has ended.
pub(crate) fn working_for(home: &Path, instance: &InstanceKey, person: &HumanId) -> Vec<Working> {
    let m = stoppable_in(home).lock().unwrap_or_else(|e| e.into_inner());
    let theirs = |a: &WorkAbout| {
        matches!(
            &a.for_whom,
            Some(vilago_core::ForWhom::Person { human, .. }) if human == person
        )
    };
    let mut out: Vec<(std::time::Instant, Working)> = m
        .iter()
        .filter(|(k, _)| k.home == home && &k.instance == instance)
        .filter_map(|(k, e)| {
            let about = e.about.clone().filter(|a| theirs(a))?;
            let working = Working {
                task: k.task.clone()?,
                conv: k.conv.clone(),
                about,
                for_secs: e.began.elapsed().as_secs(),
            };
            Some((e.began, working))
        })
        .collect();
    drop(m);
    out.sort_by_key(|w| std::cmp::Reverse(w.0));
    out.into_iter().take(WORKING_TOLD).map(|(_, w)| w).collect()
}

/// **This module's state, the install's** (#1667, step 2 of #1661): the turns
/// that can be stopped, by their key, home included, as before.
#[derive(Default)]
struct StopState {
    /// [`stoppable_in`].
    stoppable: Mutex<BTreeMap<StopKey, Entry>>,
}

/// **The turns entered in `home`**, by key: the install's (#1667, step 2 of #1661).
fn stoppable_in(home: &Path) -> &'static Mutex<BTreeMap<StopKey, Entry>> {
    &vilago_core::install::Install::of(home)
        .get::<StopState>()
        .stoppable
}

static IDENTITIES: AtomicU64 = AtomicU64::new(1);

/// **A turn's place in the registry**, removed when this drops, and only its
/// own: a later turn under the same key keeps its entry.
pub(crate) struct Registered {
    key: StopKey,
    identity: u64,
}

impl Drop for Registered {
    fn drop(&mut self) {
        let mut m = stoppable_in(self.key.home())
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if m.get(&self.key)
            .is_some_and(|e| e.identity == self.identity)
        {
            m.remove(&self.key);
        }
        drop(m);
        // **The turn after a stop, ended** (step 3): what clears its burst.
        if self.key.task.is_none() {
            crate::watcher::ended(&self.key, self.identity);
        }
    }
}

impl Registered {
    /// **This turn came back stopped** (`take_turn_bounded`): for an answer
    /// turn, the watcher's burst and its log line, and the moves it made
    /// itself, for its `Stopped` line (`watcher::stopped`).
    pub(crate) fn came_back_stopped(&self, own: vilago_core::stop::OwnMoves) {
        if self.key.task.is_none() {
            crate::watcher::stopped(&self.key, self.identity, own);
        }
    }
}

/// **Whether an answer turn of `instance`'s in `home` is in flight** (step
/// 3): what the watcher's hook asks before anything costs a read.
pub(crate) fn answering_any(home: &Path, instance: &InstanceKey) -> bool {
    stoppable_in(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|(k, e)| k.home == home && &k.instance == instance && e.answering.is_some())
}

/// **Enter a turn that can be stopped**, with a fresh token, or `None` for
/// a turn that isn't entered: a work turn, or an answer turn that answers a
/// person's message (`answering`, step 3).
pub(crate) fn register(
    home: &Path,
    conv: &ConvId,
    instance: &InstanceKey,
    phase: &Phase,
    answering: Option<Answering>,
) -> Option<(Stop, Registered)> {
    let (key, about) = match (phase, &answering) {
        (Phase::Work { task, about, .. }, _) => {
            (StopKey::for_work(home, conv, instance, task), about.clone())
        }
        (Phase::Answer, Some(_)) => (StopKey::for_answer(home, conv, instance), None),
        _ => return None,
    };
    let stop = Stop::new();
    let identity = IDENTITIES.fetch_add(1, Ordering::SeqCst);
    let answers = answering.is_some();
    let entry = Entry {
        stop: stop.clone(),
        identity,
        answering,
        about,
        began: std::time::Instant::now(),
    };
    let enter = || {
        stoppable_in(home)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), entry);
        #[cfg(test)]
        between::run(home);
    };
    // **A message kept for this turn is judged now** (step 3): it came
    // while the walk was setting the turn up. **Entered under the watcher's
    // lock** (deploy's second review of #1320, its follow-up nit), so no
    // message the hook routes can reach the turn between, ahead of what was
    // kept for it.
    if answers {
        crate::watcher::registered(&key, enter);
    } else {
        enter();
    }
    Some((stop, Registered { key, identity }))
}

/// **What a test runs once a turn is entered, before what was kept for it
/// is judged** (deploy's second review of #1320, its follow-up nit): where
/// a message the hook routes in a gap would land. Per home, once.
#[cfg(test)]
pub(crate) mod between {
    use super::*;

    type Run = Box<dyn FnOnce() + Send>;

    /// **What each home runs**, by home as before: the install's (#1667, step 2 of #1661).
    #[derive(Default)]
    struct For(Mutex<BTreeMap<PathBuf, Run>>);

    fn for_home(home: &Path) -> &'static Mutex<BTreeMap<PathBuf, Run>> {
        &vilago_core::install::Install::of(home).get::<For>().0
    }

    pub(crate) fn set(home: &Path, run: impl FnOnce() + Send + 'static) {
        for_home(home)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(home.to_path_buf(), Box::new(run));
    }

    pub(super) fn run(home: &Path) {
        let run = for_home(home)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(home);
        if let Some(run) = run {
            run();
        }
    }
}

/// **Every answer turn in flight in `conv`** (step 4): in a group, each gets
/// its own verdict on a message there, the chorus's included.
pub(crate) fn answering_in(home: &Path, conv: &ConvId) -> Vec<(StopKey, u64, Answering)> {
    stoppable_in(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(k, _)| k.home == home && &k.conv == conv && k.task.is_none())
        .filter_map(|(k, e)| Some((k.clone(), e.identity, e.answering.clone()?)))
        .collect()
}

/// **The answer turn entered under `key` now** (step 3): its token, its
/// identity, and what it answers.
pub(crate) fn answering_now(key: &StopKey) -> Option<(Stop, u64, Answering)> {
    let m = stoppable_in(key.home())
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let e = m.get(key)?;
    Some((e.stop.clone(), e.identity, e.answering.clone()?))
}

/// The token of the turn entered under `key` now, if there is one.
pub(crate) fn stoppable(key: &StopKey) -> Option<Stop> {
    stoppable_in(key.home())
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .map(|e| e.stop.clone())
}

/// **How a turn's wait ended.**
#[derive(Debug)]
pub(crate) enum Waited<T> {
    /// The turn returned, whatever it returned.
    Done(T),
    /// Its phase's ceiling came first.
    Ceiling,
    /// It was stopped, and dropped.
    Stopped(Superseded),
}

/// **Wait for a turn, its ceiling, or its stop** (#1296, step 1): the wait
/// in `take_turn_bounded`, apart so that it can be tested without a runtime.
///
/// - **No token,** or a token nobody stops: the wait is the ceiling's, as
///   before.
/// - **A stop on an unset token does nothing,** and the wait goes on: its
///   runtime ignores the token, so the turn runs to its end and keeps its
///   lane. Every runtime sets one since step 1b, so this is the guard for one
///   added later without a stop.
/// - **"Drop at once":** the turn is dropped, and the wait says so.
/// - **"Ends itself":** the turn isn't dropped yet. It is waited for, for at
///   most `grace` more, because its runtime returns once it has ended its
///   process, and the lane it holds keeps the next turn from starting a
///   fresh process beside the dying one. **Whatever it returns is
///   returned:** an `Ok` that got past `record` before the stop stays an
///   `Ok`. Past `grace` it is dropped anyway.
///
/// Setting a mode wakes it, so a stop that landed before the mode was set
/// is acted on as soon as it is.
pub(crate) async fn until_stopped<T>(
    turn: impl std::future::Future<Output = T>,
    stop: Option<&Stop>,
    ceiling: tokio::time::Instant,
    grace: Duration,
) -> Waited<T> {
    let Some(stop) = stop else {
        return match tokio::time::timeout_at(ceiling, turn).await {
            Ok(r) => Waited::Done(r),
            Err(_) => Waited::Ceiling,
        };
    };
    let mut turn = std::pin::pin!(turn);
    loop {
        // Enabled before the token is read, so a change in between wakes it.
        let changed = stop.changed();
        let mut changed = std::pin::pin!(changed);
        changed.as_mut().enable();
        if let Some(why) = stop.acted_on() {
            return match stop.mode() {
                Some(Mode::EndsItself) => match tokio::time::timeout(grace, turn.as_mut()).await {
                    Ok(r) => Waited::Done(r),
                    Err(_) => {
                        eprintln!(
                            "vilago: a stopped turn hadn't ended itself {:.2}s on; it is \
                                 dropped",
                            grace.as_secs_f64()
                        );
                        Waited::Stopped(why)
                    }
                },
                _ => Waited::Stopped(why),
            };
        }
        tokio::select! {
            r = turn.as_mut() => return Waited::Done(r),
            _ = tokio::time::sleep_until(ceiling) => {
                // **And its process is ended first** (#1816): dropped at its
                // ceiling, a spawned turn's CLI ran on until its own limit, so
                // the row's next turn -- carried on, now -- started beside it.
                // Its runtime ends its process on the token, as for a stop,
                // and it's waited for, as a stopped turn is, for at most
                // `grace`. Then it's the ceiling all the same.
                if stop.mode() == Some(Mode::EndsItself) {
                    stop.stop(vilago_core::stop::Cause {
                        by: "the harness".into(),
                        how: vilago_core::stop::How::Ceiling,
                    });
                    let _ = tokio::time::timeout(grace, turn.as_mut()).await;
                }
                return Waited::Ceiling;
            }
            _ = changed => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vilago_core::stop::{Cause, How};

    fn cancelled() -> Cause {
        Cause {
            by: "Yuki".into(),
            how: How::Cancelled,
        }
    }

    fn far() -> tokio::time::Instant {
        tokio::time::Instant::now() + Duration::from_secs(60)
    }

    /// A turn that never returns.
    async fn never() -> &'static str {
        std::future::pending().await
    }

    /// The wait, bounded for the test itself: every await in a new test has
    /// a deadline (`AGENTS.md`).
    async fn bounded<T>(w: impl std::future::Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(20), w)
            .await
            .expect("the wait ended within the test's bound")
    }

    /// **The arm, tested by itself** (step 1): a stop on a token whose runtime
    /// set no mode never ends the wait, and setting the mode does.
    #[tokio::test]
    async fn an_unset_token_never_ends_the_wait_and_setting_its_mode_does() {
        let stop = Stop::new();
        stop.stop(cancelled());
        let s = stop.clone();
        let waited = tokio::spawn(async move {
            until_stopped(never(), Some(&s), far(), Duration::from_secs(5)).await
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            !waited.is_finished(),
            "a stop on an unset token ended the wait"
        );
        stop.set_mode(Mode::DropAtOnce);
        match bounded(waited).await.unwrap() {
            Waited::Stopped(why) => assert_eq!(why.to_string(), "stopped: Yuki cancelled it"),
            other => panic!("not stopped: {other:?}"),
        }
    }

    #[tokio::test]
    async fn drop_at_once_drops_the_turn_at_once() {
        let stop = Stop::new();
        stop.set_mode(Mode::DropAtOnce);
        let s = stop.clone();
        let waited = tokio::spawn(async move {
            until_stopped(never(), Some(&s), far(), Duration::from_secs(5)).await
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        stop.stop(cancelled());
        assert!(matches!(bounded(waited).await.unwrap(), Waited::Stopped(_)));
    }

    /// **"Ends itself" waits for the turn**, and returns what it returns: an
    /// `Ok` that got past `record` before the stop stays an `Ok`.
    #[tokio::test]
    async fn ends_itself_waits_for_the_turn_and_returns_what_it_returns() {
        let stop = Stop::new();
        stop.set_mode(Mode::EndsItself);
        let (done, ended) = tokio::sync::oneshot::channel::<&'static str>();
        let s = stop.clone();
        let waited = tokio::spawn(async move {
            until_stopped(
                async { ended.await.unwrap_or("dropped") },
                Some(&s),
                far(),
                Duration::from_secs(10),
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        stop.stop(cancelled());
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!waited.is_finished(), "it didn't wait for the turn to end");
        done.send("its reply").unwrap();
        match bounded(waited).await.unwrap() {
            Waited::Done(r) => assert_eq!(r, "its reply"),
            other => panic!("the turn's own return was lost: {other:?}"),
        }
    }

    #[tokio::test]
    async fn ends_itself_is_dropped_past_its_grace() {
        let stop = Stop::new();
        stop.set_mode(Mode::EndsItself);
        stop.stop(cancelled());
        let w = until_stopped(never(), Some(&stop), far(), Duration::from_millis(200));
        assert!(matches!(bounded(w).await, Waited::Stopped(_)));
    }

    /// **A stop that came before the mode is acted on when the mode is set.**
    #[tokio::test]
    async fn a_stop_before_the_mode_is_acted_on_once_it_is_set() {
        let stop = Stop::new();
        let s = stop.clone();
        let waited = tokio::spawn(async move {
            until_stopped(never(), Some(&s), far(), Duration::from_millis(200)).await
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        stop.stop(cancelled());
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!waited.is_finished());
        stop.set_mode(Mode::EndsItself);
        assert!(matches!(bounded(waited).await.unwrap(), Waited::Stopped(_)));
    }

    #[tokio::test]
    async fn with_no_token_the_ceiling_is_the_bound() {
        let ceiling = tokio::time::Instant::now() + Duration::from_millis(100);
        let w = until_stopped(never(), None, ceiling, Duration::from_secs(5));
        assert!(matches!(bounded(w).await, Waited::Ceiling));
        let w = until_stopped(async { 7 }, None, far(), Duration::from_secs(5));
        assert!(matches!(bounded(w).await, Waited::Done(7)));
    }

    /// **A late stop does nothing to the next turn:** each turn has its own
    /// token, and a turn that ended has left the registry, the next one's
    /// entry with it untouched.
    #[test]
    fn a_late_stop_does_nothing_to_the_next_turn() {
        let home = vilago_core::test_support::scratch("stops-late");
        let conv = ConvId("crew".into());
        let key = InstanceKey::new("yuki", "j1");
        let work = Phase::Work {
            task: TaskId("t1".into()),
            handed_on: false,
            hops: 0,
            about: None,
        };
        let (first, entered) =
            register(&home, &conv, &key, &work, None).expect("a work turn is entered");
        drop(entered);
        let at = StopKey::for_work(&home, &conv, &key, &TaskId("t1".into()));
        assert!(stoppable(&at).is_none(), "an ended turn left the registry");
        let (next, _entered) = register(&home, &conv, &key, &work, None).unwrap();
        first.stop(cancelled());
        assert!(
            !next.is_stopped(),
            "the old token's stop reached the next turn"
        );
        assert!(!stoppable(&at).unwrap().is_stopped());
    }

    /// **Only its own entry**: a turn that ends after a later one took its key
    /// leaves the later one's.
    #[test]
    fn a_turn_removes_only_its_own_entry() {
        let home = vilago_core::test_support::scratch("stops-own");
        let conv = ConvId("crew".into());
        let key = InstanceKey::new("yuki", "j1");
        let work = Phase::Work {
            task: TaskId("t2".into()),
            handed_on: false,
            hops: 0,
            about: None,
        };
        let (_, old) = register(&home, &conv, &key, &work, None).unwrap();
        let (new, _kept) = register(&home, &conv, &key, &work, None).unwrap();
        drop(old);
        let at = StopKey::for_work(&home, &conv, &key, &TaskId("t2".into()));
        let found = stoppable(&at).expect("the later entry stayed");
        found.stop(cancelled());
        assert!(new.is_stopped(), "it is the later turn's token");
    }

    /// **Work turns, and answer turns that answer a person's message, are
    /// entered; nothing else is** (step 3).
    #[test]
    fn only_work_and_a_persons_answer_turns_are_entered() {
        let home = vilago_core::test_support::scratch("stops-phases");
        let conv = ConvId("crew".into());
        let key = InstanceKey::new("yuki", "j1");
        assert!(register(&home, &conv, &key, &Phase::Answer, None).is_none());
        assert!(register(&home, &conv, &key, &Phase::Rows, None).is_none());
        let asked = Answering {
            excerpt: "book Thursday".into(),
            asker: Some(By::Person(key.human.clone())),
        };
        let (_, entered) =
            register(&home, &conv, &key, &Phase::Answer, Some(asked.clone())).unwrap();
        let (_, _, answers) = answering_now(&StopKey::for_answer(&home, &conv, &key)).unwrap();
        assert_eq!(answers, asked);
        drop(entered);
        assert!(answering_now(&StopKey::for_answer(&home, &conv, &key)).is_none());
    }

    /// A work turn on `task`, for `whom`.
    fn work_for(task: &str, whom: &str) -> Phase {
        Phase::Work {
            task: TaskId(task.into()),
            handed_on: false,
            hops: 0,
            about: Some(std::sync::Arc::new(WorkAbout {
                for_whom: Some(vilago_core::ForWhom::Person {
                    human: HumanId(whom.into()),
                    unattended: false,
                    call_when_done: false,
                }),
                title: format!("{task}'s title"),
                titler: None,
                room: "Crew".into(),
            })),
        }
    }

    /// **What runs for a person** (step 5): their agent's work turns on rows
    /// for them, newest first and at most three, gone once each ends -- not
    /// another person's, not another agent's, and no answer turn.
    #[test]
    fn working_for_lists_what_runs_for_them_now() {
        let home = vilago_core::test_support::scratch("stops-working");
        let (crew, key) = (ConvId("crew".into()), InstanceKey::new("yuki", "j1"));
        let yuki = HumanId("yuki".into());
        let mut kept = Vec::new();
        for t in ["t1", "t2", "t3", "t4"] {
            kept.push(register(&home, &crew, &key, &work_for(t, "yuki"), None).unwrap());
            std::thread::sleep(Duration::from_millis(5));
        }
        let _mias = register(&home, &crew, &key, &work_for("t5", "mia"), None).unwrap();
        let other = InstanceKey::new("yuki", "j2");
        let _j2s = register(&home, &crew, &other, &work_for("t6", "yuki"), None).unwrap();
        let asked = Answering {
            excerpt: "book the room".into(),
            asker: Some(By::Person(yuki.clone())),
        };
        let _answer = register(&home, &crew, &key, &Phase::Answer, Some(asked)).unwrap();
        let listed = |w: Vec<Working>| w.into_iter().map(|w| w.task.0).collect::<Vec<_>>();
        assert_eq!(listed(working_for(&home, &key, &yuki)), ["t4", "t3", "t2"]);
        let w = &working_for(&home, &key, &yuki)[0];
        assert_eq!(
            (w.conv.clone(), w.about.title.as_str()),
            (crew.clone(), "t4's title")
        );
        drop(kept.pop());
        assert_eq!(
            listed(working_for(&home, &key, &yuki)),
            ["t3", "t2", "t1"],
            "an ended turn is no longer listed"
        );
        let elsewhere = vilago_core::test_support::scratch("stops-working-other");
        assert!(working_for(&elsewhere, &key, &yuki).is_empty());
    }

    fn person_said(text: &str) -> vilago_core::Event {
        vilago_core::Event {
            seq: 1,
            at: 0,
            actor: vilago_core::Actor::Person {
                address: "yuki@x".into(),
                key: None,
            },
            conv: ConvId("crew".into()),
            cause: None,
            kind: vilago_core::EventKind::Said {
                parts: vec![vilago_core::event::Part::text(text)],
                msg: None,
                via: None,
            },
        }
    }

    /// **A turn that answers nobody isn't entered** (deploy's review of
    /// #1326, H4): a review's wake, `Requester::System`, whose newest person's
    /// message in the tail isn't what it answers.
    #[test]
    fn a_turn_that_answers_nobody_isnt_entered() {
        use vilago_tools::Requester;
        let key = InstanceKey::new("yuki", "j1");
        let said = [person_said("Mia's words from earlier")];
        assert!(answering(&Phase::Answer, None, &said, &key, &Requester::System).is_none());
        let wake = vilago_core::TurnId::generated("review");
        assert!(answering_turn(
            &Phase::Answer,
            None,
            &said,
            &key,
            &Requester::System,
            &wake,
            &|_, _| None
        )
        .is_none());
    }

    /// **Only an answer to a person's message is entered** (step 3): not a
    /// fired job, whose ask is the `Fired` event, and not a first message or
    /// an introduction, which have a set prompt. Its asker is who the
    /// requester resolves to.
    #[test]
    fn a_fired_job_a_first_message_and_an_introduction_arent_entered() {
        use vilago_tools::Requester;
        let key = InstanceKey::new("yuki", "j1");
        let said = [person_said("book the room for Thursday")];
        let got = answering(&Phase::Answer, None, &said, &key, &Requester::Owner).unwrap();
        assert_eq!(got.excerpt, "book the room for Thursday");
        assert_eq!(got.asker, Some(By::Person(key.human.clone())));
        let mia = Requester::Other {
            address: "mia@x".into(),
            party: Some(vilago_core::Party::Human {
                human: HumanId("mia".into()),
            }),
        };
        let theirs = answering(&Phase::Answer, None, &said, &key, &mia).unwrap();
        assert_eq!(theirs.asker, Some(By::Person(HumanId("mia".into()))));
        let stranger = Requester::Other {
            address: "who@x".into(),
            party: None,
        };
        assert_eq!(
            answering(&Phase::Answer, None, &said, &key, &stranger)
                .unwrap()
                .asker,
            None
        );
        // A first message and an introduction: a set prompt.
        assert!(answering(
            &Phase::Answer,
            Some("say hello"),
            &said,
            &key,
            &Requester::Owner
        )
        .is_none());
        // A fired job: its ask is the `Fired`.
        let fired = [vilago_core::Event {
            seq: 2,
            at: 0,
            actor: vilago_core::Actor::Harness,
            conv: ConvId("crew".into()),
            cause: None,
            kind: vilago_core::EventKind::Fired {
                schedule: vilago_core::schedule::ScheduleId("s1".into()),
                prompt: "check the board".into(),
            },
        }];
        assert!(answering(&Phase::Answer, None, &fired, &key, &Requester::System).is_none());
        // Not an answer turn.
        assert!(answering(&Phase::Rows, None, &said, &key, &Requester::Owner).is_none());
    }

    /// `j2`'s answer, sent as `<id>`, @-naming the agent that answers it.
    fn agent_said(seq: u64, id: &str, text: &str) -> vilago_core::Event {
        vilago_core::Event {
            seq,
            at: 0,
            actor: vilago_core::Actor::Agent {
                instance: InstanceKey::new("yuki", "j2"),
            },
            conv: ConvId("crew".into()),
            cause: None,
            kind: vilago_core::EventKind::Said {
                parts: vec![vilago_core::event::Part::text(text)],
                msg: Some(vilago_core::event::MsgRef {
                    rfc724: id.into(),
                    seen_at: vilago_core::ChatKey::new(vilago_core::AccountId(1), 2),
                    local_id: seq as u32,
                }),
                via: None,
            },
        }
    }

    /// **An answer to one of this install's agents is entered from its
    /// message** (step 4; Yuki, question 8, (a)): the walk's driving message,
    /// the agent's @-naming answer, never the newest person's message in the
    /// tail, and its asker is that agent. Not by `answering`, which a
    /// person's ask enters; not when the driving message isn't there; and
    /// never an agent's answer to itself.
    #[test]
    fn an_answer_to_an_agent_is_entered_from_its_message() {
        use vilago_tools::Requester;
        let key = InstanceKey::new("yuki", "j1");
        let j2 = InstanceKey::new("yuki", "j2");
        let tail = [
            agent_said(1, "<a1@x>", "@j1 what's the room's number?"),
            person_said("and book it for Thursday"),
        ];
        let by_j2 = Requester::Other {
            address: "j2@x".into(),
            party: Some(vilago_core::Party::Agent {
                instance: j2.clone(),
            }),
        };
        let turn = vilago_core::TurnId::message("<a1@x>");
        let got = answering_turn(&Phase::Answer, None, &tail, &key, &by_j2, &turn, &|_, _| {
            None
        })
        .unwrap();
        assert_eq!(got.excerpt, "@j1 what's the room's number?");
        assert_eq!(got.asker, Some(By::Agent(j2.clone())));
        assert!(
            answering(&Phase::Answer, None, &tail, &key, &by_j2).is_none(),
            "entered as the person's ask"
        );
        let elsewhere = vilago_core::TurnId::message("<a9@x>");
        assert!(answering_turn(
            &Phase::Answer,
            None,
            &tail,
            &key,
            &by_j2,
            &elsewhere,
            &|_, _| None
        )
        .is_none());
        let itself = Requester::Other {
            address: "j1@x".into(),
            party: Some(vilago_core::Party::Agent {
                instance: key.clone(),
            }),
        };
        assert!(answering_turn(
            &Phase::Answer,
            None,
            &tail,
            &key,
            &itself,
            &turn,
            &|_, _| None
        )
        .is_none());
        // A person's ask that didn't start the turn (deploy's review of
        // #1326, H4's stricter half).
        assert!(answering_turn(
            &Phase::Answer,
            None,
            &tail,
            &key,
            &Requester::Owner,
            &turn,
            &|_, _| None
        )
        .is_none());
    }

    /// **A long reply's file is read only as itself, and bounded** (deploy's
    /// review of #1327, B1): the room folder is its members' to write. Read
    /// with its hash: yes. Not with another's hash, nor through a link to
    /// another file or to `/dev/zero`, nor through a link on the way, nor a
    /// FIFO at its name (bounded, so a hang fails), nor past the bound.
    #[test]
    fn a_long_replys_file_is_read_only_as_itself_and_bounded() {
        let home = vilago_core::test_support::scratch("stops-long-file");
        let conv = ConvId("crew-grpid".into());
        let room = vilago_tools::room_dir(&home, &conv).unwrap();
        let chat = room.join("inbox").join("chat");
        std::fs::create_dir_all(&chat).unwrap();
        let text = "the whole reply";
        let sha = sha256_hex(text.as_bytes());
        std::fs::write(chat.join("r.md"), text).unwrap();
        let read = |rel: &str, sha: &str| read_in_room(&home, &conv, rel, sha);
        assert_eq!(read("inbox/chat/r.md", &sha).as_deref(), Some(text));
        assert_eq!(read("inbox/chat/r.md", "00"), None, "another file's hash");
        let elsewhere = home.join("elsewhere.md");
        std::fs::write(&elsewhere, text).unwrap();
        std::os::unix::fs::symlink(&elsewhere, chat.join("l.md")).unwrap();
        assert_eq!(read("inbox/chat/l.md", &sha), None, "through a link");
        std::os::unix::fs::symlink("/dev/zero", chat.join("z.md")).unwrap();
        assert_eq!(read("inbox/chat/z.md", &sha), None, "/dev/zero");
        std::os::unix::fs::symlink(&chat, room.join("inbox").join("via")).unwrap();
        assert_eq!(read("inbox/via/r.md", &sha), None, "a link on the way");
        let big = vec![b'a'; (LONG_REPLY_MAX + 1) as usize];
        std::fs::write(chat.join("b.md"), &big).unwrap();
        assert_eq!(
            read("inbox/chat/b.md", &sha256_hex(&big)),
            None,
            "past the bound"
        );
        let fifo = chat.join("f.md");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success(), "mkfifo");
        let (h, c) = (home.clone(), conv.clone());
        let (done, got) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(read_in_room(&h, &c, "inbox/chat/f.md", "00"));
        });
        let got = got
            .recv_timeout(Duration::from_secs(10))
            .expect("a FIFO blocked the read");
        assert_eq!(got, None, "a FIFO");
    }

    /// **A long reply is entered by its whole text** (deploy's review of
    /// #1326, N3): j2's answer went out as a file under its lead line, and the
    /// file is in the room's folder. Its ask is the file's text. With no file
    /// to read there, it is the lead line, as before.
    #[test]
    fn a_long_reply_is_entered_by_its_whole_text() {
        use vilago_tools::Requester;
        let key = InstanceKey::new("yuki", "j1");
        let lead = "@j1 the plan, in short\n\n[the rest is in j2-1.md, attached and in this room's folder]";
        let mut said = agent_said(1, "<a1@x>", lead);
        if let vilago_core::EventKind::Said { parts, .. } = &mut said.kind {
            parts.push(vilago_core::event::Part::Media {
                kind: vilago_core::event::MediaKind::File,
                name: Some("j2-1.md".into()),
                bytes: Some(64),
                readiness: vilago_core::event::Readiness::Ready,
                copied: vilago_core::attach::Copied::At {
                    path: "inbox/chat/j2-1.md".into(),
                    sha256: "0".into(),
                },
            });
        }
        let tail = [said];
        let by_j2 = Requester::Other {
            address: "j2@x".into(),
            party: Some(vilago_core::Party::Agent {
                instance: InstanceKey::new("yuki", "j2"),
            }),
        };
        let turn = vilago_core::TurnId::message("<a1@x>");
        let whole = "@j1 the plan, in full, and at its end: stop the old one";
        let in_room = |rel: &str, _: &str| (rel == "inbox/chat/j2-1.md").then(|| whole.to_string());
        let got = answering_turn(&Phase::Answer, None, &tail, &key, &by_j2, &turn, &in_room);
        assert_eq!(got.expect("entered").excerpt, whole);
        let none = answering_turn(&Phase::Answer, None, &tail, &key, &by_j2, &turn, &|_, _| {
            None
        });
        assert_eq!(none.expect("entered").excerpt, lead);
    }

    /// **A person's ask is entered only when it started the turn** (deploy's
    /// review of #1326, H4's stricter half). In the tail, Yuki's message and
    /// then Mia's: a turn Yuki's started isn't entered, since `the_ask` is
    /// Mia's, newer; one Mia's started is. Nor a turn no message started. A
    /// ring note's turn is, when its echo is the ask.
    #[test]
    fn a_persons_ask_is_entered_only_when_it_started_the_turn() {
        use vilago_tools::Requester;
        let key = InstanceKey::new("yuki", "j1");
        let said = |id: &str, text: &str| {
            let mut e = person_said(text);
            if let vilago_core::EventKind::Said { msg, .. } = &mut e.kind {
                *msg = Some(vilago_core::event::MsgRef {
                    rfc724: id.into(),
                    seen_at: vilago_core::ChatKey::new(vilago_core::AccountId(1), 2),
                    local_id: 1,
                });
            }
            e
        };
        let tail = [
            said("<p1@x>", "book the room for Thursday"),
            said("<p2@x>", "and a projector"),
        ];
        let entered = |turn: vilago_core::TurnId| {
            answering_turn(
                &Phase::Answer,
                None,
                &tail,
                &key,
                &Requester::Owner,
                &turn,
                &|_, _| None,
            )
        };
        assert!(
            entered(vilago_core::TurnId::message("<p1@x>")).is_none(),
            "entered with the newer message's words"
        );
        assert_eq!(
            entered(vilago_core::TurnId::message("<p2@x>"))
                .expect("the message that started it")
                .excerpt,
            "and a projector"
        );
        assert!(entered(vilago_core::TurnId::generated("test")).is_none());
        // A ring note's, by its echo (#1327's review, N4).
        assert!(entered(vilago_core::TurnId::pebble("<p2@x>")).is_some());
        assert!(entered(vilago_core::TurnId::pebble("<echo@x>")).is_none());
    }

    /// **Every answer turn in flight in a room** (step 4), and nothing else:
    /// not a work turn there, nor an answer turn in another room.
    #[test]
    fn answering_in_finds_each_answer_turn_in_the_room() {
        let home = vilago_core::test_support::scratch("stops-in-room");
        let (crew, other) = (ConvId("crew".into()), ConvId("other".into()));
        let asked = || {
            Some(Answering {
                excerpt: "book the room".into(),
                asker: Some(By::Person(HumanId("yuki".into()))),
            })
        };
        let (j1, m1) = (
            InstanceKey::new("yuki", "j1"),
            InstanceKey::new("mia", "m1"),
        );
        let _a = register(&home, &crew, &j1, &Phase::Answer, asked()).unwrap();
        let _b = register(&home, &crew, &m1, &Phase::Answer, asked()).unwrap();
        let _c = register(&home, &other, &j1, &Phase::Answer, asked()).unwrap();
        let _w = register(&home, &crew, &j1, &work_for("t1", "yuki"), None).unwrap();
        let mut found: Vec<InstanceKey> = answering_in(&home, &crew)
            .into_iter()
            .map(|(k, _, _)| k.instance().clone())
            .collect();
        found.sort();
        assert_eq!(found, [m1, j1]);
    }

    /// **At its ceiling, a turn that ends itself is told to, and waited
    /// for** (#1816): its process is gone before the wait says Ceiling, so a
    /// carried-on turn can't start beside it.
    #[tokio::test]
    async fn at_its_ceiling_a_turn_is_told_to_end_and_waited_for() {
        let s = Stop::default();
        s.set_mode(Mode::EndsItself);
        let ended = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (t, e) = (s.clone(), ended.clone());
        let turn = async move {
            // A runtime: runs until its token is stopped, then ends its
            // process, which takes a moment.
            while t.acted_on().is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            e.store(true, std::sync::atomic::Ordering::SeqCst);
        };
        let ceiling = tokio::time::Instant::now() + Duration::from_millis(20);
        let w = until_stopped(turn, Some(&s), ceiling, Duration::from_secs(5)).await;
        assert!(matches!(w, Waited::Ceiling));
        assert!(
            ended.load(std::sync::atomic::Ordering::SeqCst),
            "its process ended before the ceiling was said"
        );
    }
}
