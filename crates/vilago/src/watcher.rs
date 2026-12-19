//! **The supersession watcher** (#1296; steps 3 and 4 of
//! `docs/designs/2026-10-29-supersession.md`): a message that arrives while
//! an answer turn it may stop is in flight is judged against what the turn is
//! answering, and on YES the turn is stopped.
//!
//! - **Hooked in at the queue push** (`serve::queue_with`), before the lane:
//!   a message that arrives while a walk holds its room isn't on the timeline
//!   until the walk ends, so nothing in the walk could see it. The hook starts
//!   the judge and returns, and the judge is resolved on its own thread, so
//!   the push never waits for it.
//! - **Only a fresh arrival, once per message,** from somebody who may stop
//!   that turn: whom it is answering, or the agent's own person. In a group,
//!   one of this install's agents too, by an answer that @-names another
//!   agent, and only against a turn answering it (step 4; Yuki, questions 2
//!   and 8, (a)). Never an envoy, a visitor or a stranger, nor an agent's
//!   other messages. A message the walk itself drained is that walk's, never
//!   judged against it, whichever account's copy it is.
//! - **One-to-ones and groups.** In a group, each answer turn in flight that
//!   the message's sender may stop gets its own verdict, the chorus's
//!   included. Who stopped it decides what the walk does: see
//!   `vilago_core::stop::Cause::ends_the_walk`.
//! - **The bounds:** one judge at a time per turn, the latest message from
//!   each writer that comes meanwhile judged next, in the order they came; a
//!   message that comes while a walk runs in its room kept, and judged against
//!   each answer turn that registers in that walk which its sender may stop,
//!   once per ask; one stop per burst, cleared when the turn after the stop
//!   ends; and a verdict that comes after its turn ended does nothing. A
//!   message the walk drained is remembered as judged past it.
//! - **On wherever a judge resolves** (`judge::judge_now`): the one
//!   `[supersede]` names, or by default the founder's first connection with
//!   one (step 8). Off with `[supersede] off = true`.
//! - **Never the text in a log,** nor a message's key, which can hold it.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use vilago_core::stop::{Cause, How};
use vilago_core::{ConvId, InstanceKey};

use crate::judge::Verdict;
use crate::stops::{Answering, By, StopKey};

/// **Where a queued message came from**: only a fresh arrival is judged. A
/// held message's turn, a message the last process handed back and a retry
/// are old news, and could otherwise stop the turn in flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Provenance {
    /// dc-core's `IncomingMsg`.
    Fresh,
    /// Handed back by the last process, or a retry (`serve::queue_again`).
    Again,
    /// A held message's turn (`serve::queue_resumed`).
    Resumed,
}

/// **A message, as the watcher judges it**: a person's, or in a group one of
/// this install's agents' (step 4).
#[derive(Clone, Debug)]
pub(crate) struct Wrote {
    pub(crate) by: By,
    /// Their name, as the room knows them: what the stop's cause says.
    pub(crate) name: String,
    pub(crate) text: String,
}

/// **A judge**: the configured one (`judge::judge_now`), or a test's.
pub(crate) type Judging = Arc<dyn Fn(&str, &str) -> Verdict + Send + Sync>;

/// How many messages are remembered as judged, as `seen.json` keeps 512.
const REMEMBERED: usize = 512;

/// **What a walk drained**: its copies, by (account, message id), and their
/// Message-IDs once the walk has read them (step 4). Every agent's account in
/// a group gets its own copy, so a copy that comes after the drain is the
/// walk's own by its Message-ID.
#[derive(Default)]
struct Drained {
    copies: BTreeSet<(u32, u32)>,
    ids: BTreeSet<String>,
}

impl Drained {
    fn holds(&self, copy: (u32, u32), id: &str) -> bool {
        self.copies.contains(&copy) || (!id.is_empty() && self.ids.contains(id))
    }
}

/// **The messages kept in a room while a walk runs there**: the walk's lane,
/// and from each who wrote, their last few, in the order they came.
struct Kept {
    lane: String,
    by: BTreeMap<By, VecDeque<KeptOne>>,
}

/// **How many of one writer's messages are kept** (deploy's review of
/// #1327, H2): by arrival, never by the sender's clock, which one person's
/// two devices needn't agree on. A turn takes the newest the walk didn't
/// drain, so a late copy of a drained message can't push out a newer one.
const KEPT_PER_WRITER: usize = 3;

/// **A message kept in a room** (steps 3 and 4): when it came, by the
/// watcher's own count, so kept messages are judged in the order they came
/// (deploy's review of #1326, H3); its Message-ID; and the verdicts it has
/// had, by the ask they were against (H2). A later turn in its walk with the
/// same ask, the ring's next candidate, is one decision, not another.
struct KeptOne {
    at: u64,
    id: String,
    wrote: Wrote,
    verdicts: BTreeMap<u64, bool>,
}

/// **An ask, as a verdict is kept against it**: its excerpt, hashed.
fn ask_key(excerpt: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    excerpt.hash(&mut h);
    h.finish()
}

/// **Queue `wrote` for the turn `identity`, behind the judge running there**:
/// the latest from each writer, in the order they came (deploy's review of
/// #1326, H3). A waiting message from the same writer gives way to it; one
/// from anybody else, who may stop the same turn, stays.
fn wait(waiting: &mut VecDeque<(u64, Wrote)>, identity: u64, wrote: Wrote) {
    waiting.retain(|(_, w)| w.by != wrote.by);
    waiting.push_back((identity, wrote));
}

#[derive(Default)]
struct Watch {
    /// The messages already judged or kept, by `serve::message_key`, oldest
    /// first, so each is judged once whichever copy comes first.
    seen: VecDeque<String>,
    seen_set: BTreeSet<String>,
    /// **The walks running**, by (home, lane): the messages each drained,
    /// which are that walk's own.
    walks: BTreeMap<(PathBuf, String), Drained>,
    /// **The latest message from each who wrote, kept while a walk runs in
    /// its room** (steps 3 and 4), by (home, conversation): judged against
    /// each answer turn that registers there in that walk which its writer
    /// may stop, since none of them sees it.
    kept: BTreeMap<(PathBuf, ConvId), Kept>,
    /// How many messages have been kept: each kept message's place.
    arrivals: u64,
    /// **The turns a judge is running for**, each with the messages waiting:
    /// the latest from each writer, in the order they came, each with the
    /// identity of the turn it waits for (deploy's reviews of #1317, H1, and
    /// #1326, H3).
    judging: BTreeMap<StopKey, VecDeque<(u64, Wrote)>>,
    /// **One stop per burst:** the identity of the turn stopped under each
    /// key, until a later turn there ends.
    stopped: BTreeMap<StopKey, u64>,
    /// **The moves each stopped turn made itself** (step 6), until its walk's
    /// arm takes them for the `Stopped` line.
    moves: BTreeMap<StopKey, vilago_core::stop::OwnMoves>,
}

impl Watch {
    /// Whether `key` is new, remembering it.
    fn remember(&mut self, key: String) -> bool {
        if !self.seen_set.insert(key.clone()) {
            return false;
        }
        self.seen.push_back(key);
        while self.seen.len() > REMEMBERED {
            if let Some(old) = self.seen.pop_front() {
                self.seen_set.remove(&old);
            }
        }
        true
    }

    /// **Judge what was kept for `key`'s turn `identity` while its walk ran**,
    /// in the order it came (deploy's reviews of #1320, its first's N2 and its
    /// second's H1, and of #1326, H3). For each writer:
    /// - **a message of theirs waits for this turn already:** the hook routed
    ///   it since the turn registered, so it is newer, and the kept one goes;
    /// - **otherwise,** with a judge running there, the kept one waits for
    ///   this turn, in place of anything of theirs waiting for the last turn,
    ///   which that judge would drop; with none, it is judged.
    fn judge_kept(
        &mut self,
        key: &StopKey,
        identity: u64,
        kept: Vec<Wrote>,
        judge: Option<Judging>,
    ) {
        let Some(waiting) = self.judging.get_mut(key) else {
            for wrote in kept {
                self.judge(key.clone(), identity, wrote, judge.clone());
            }
            return;
        };
        for wrote in kept {
            if waiting
                .iter()
                .any(|(waits_for, w)| *waits_for == identity && w.by == wrote.by)
            {
                continue;
            }
            wait(waiting, identity, wrote);
        }
    }

    /// **Judge `wrote` against the turn `identity` under `key`**: now, or
    /// once the judge already running there is done, behind what waits from
    /// others -- and only while that turn is still the one in flight. `judge`
    /// is a test's; `None` is the configured one, resolved on the judge's
    /// thread.
    fn judge(&mut self, key: StopKey, identity: u64, wrote: Wrote, judge: Option<Judging>) {
        if let Some(waiting) = self.judging.get_mut(&key) {
            wait(waiting, identity, wrote);
            return;
        }
        self.judging.insert(key.clone(), VecDeque::new());
        // **A judge that can't start leaves nothing behind** (deploy's review
        // of #1317, B2): its slot is removed here, through the lock this
        // already holds. `run_the_judge` never takes it, so it can't take it
        // twice.
        if !run_the_judge(key.clone(), identity, wrote, judge) {
            self.judging.remove(&key);
        }
    }

    /// **The verdict `wrote` had against `excerpt`**, kept with it if it is
    /// still kept in `conv` (deploy's review of #1326, H2).
    fn verdict_on(
        &mut self,
        home: &Path,
        conv: &ConvId,
        wrote: &Wrote,
        excerpt: &str,
        stops: bool,
    ) {
        let one = self
            .kept
            .get_mut(&(home.to_path_buf(), conv.clone()))
            .and_then(|k| k.by.get_mut(&wrote.by))
            .and_then(|q| q.iter_mut().rev().find(|one| one.wrote.text == wrote.text));
        if let Some(one) = one {
            one.verdicts.insert(ask_key(excerpt), stops);
        }
    }
}

/// **This module's state, the install's** (#1667, step 2 of #1661): what were
/// statics keyed by home, each read through its install now.
#[derive(Default)]
struct WatcherState {
    /// [`watch`].
    watch: Mutex<Watch>,
    /// The homes whose next judge thread a test says can't start.
    #[cfg(test)]
    cant_start: Mutex<BTreeSet<PathBuf>>,
}

/// `home`'s [`WatcherState`].
fn state(home: &Path) -> &'static WatcherState {
    vilago_core::install::Install::of(home).get::<WatcherState>()
}

/// **`home`'s watch**, locked: the install's (#1667, step 2 of #1661). Its messages
/// already judged (`seen`) and its count of arrivals are that install's too,
/// so each install remembers its own [`REMEMBERED`].
fn watch(home: &Path) -> MutexGuard<'static, Watch> {
    let watch = &state(home).watch;
    // **In a test, a lock held for a minute fails** (deploy's approval of
    // #1317, 4): a deadlock would otherwise hang every test after it.
    #[cfg(test)]
    {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            match watch.try_lock() {
                Ok(w) => return w,
                Err(std::sync::TryLockError::Poisoned(e)) => return e.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => {
                    assert!(
                        std::time::Instant::now() < until,
                        "the watcher's lock was held for a minute: a deadlock"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
        }
    }
    #[cfg(not(test))]
    watch.lock().unwrap_or_else(|e| e.into_inner())
}

/// **Whether `by` may stop `instance`'s turn answering `answering`**: whom it
/// answers, or the agent's own person. An agent only when it is whom the
/// turn answers (Yuki, question 8, (a)), and never the agent itself.
fn may_stop(answering: &Answering, instance: &InstanceKey, by: &By) -> bool {
    match by {
        By::Agent(agent) if agent == instance => false,
        By::Person(human) if *human == instance.human => true,
        _ => answering.asker.as_ref() == Some(by),
    }
}

/// **A walk running in `lane`**, until this drops: what keeps a message that
/// comes while it sets its turn up. Dropped before the lane's own guard.
pub(crate) struct Walking((PathBuf, String));

/// **A walk began in `lane`, having drained `drained`**: its messages, by
/// (account, message id), are its own.
pub(crate) fn walk_runs(
    home: &Path,
    lane: &str,
    drained: impl IntoIterator<Item = (u32, u32)>,
) -> Walking {
    let at = (home.to_path_buf(), lane.to_string());
    watch(home).walks.insert(
        at.clone(),
        Drained {
            copies: drained.into_iter().collect(),
            ids: BTreeSet::new(),
        },
    );
    Walking(at)
}

/// **The Message-IDs of what the walk in `lane` drained** (step 4), once it
/// has read them: a later copy of one, on another agent's account, is the
/// walk's own too. **And their keys** (`serve::message_key`), remembered as
/// judged, so a copy that comes after the walk has ended is never judged
/// either, in the next walk (deploy's review of #1326, H1): its message has
/// been answered, and the claim it would take is long gone.
pub(crate) fn walk_drained(
    home: &Path,
    lane: &str,
    ids: impl IntoIterator<Item = String>,
    keys: impl IntoIterator<Item = String>,
) {
    let mut w = watch(home);
    for key in keys {
        w.remember(key);
    }
    if let Some(d) = w.walks.get_mut(&(home.to_path_buf(), lane.to_string())) {
        d.ids.extend(ids);
    }
}

impl Drop for Walking {
    /// **What was kept in the walk's room goes with it**: a message no turn
    /// registered for had nothing in flight to stop, and every message drives
    /// the next walk anyway.
    fn drop(&mut self) {
        let mut w = watch(&self.0 .0);
        w.walks.remove(&self.0);
        let (home, lane) = &self.0;
        w.kept.retain(|(h, _), k| !(h == home && &k.lane == lane));
    }
}

/// **What the hook read of a message before its push**: the room whose
/// turns it may stop, and what is judged.
pub(crate) struct Arrival {
    home: PathBuf,
    conv: ConvId,
    lane: String,
    /// This copy, by (account, message id), and the message's Message-ID.
    message: (u32, u32),
    id: String,
    seen: String,
    wrote: Wrote,
}

/// **The hook's first half, before the queue push** (`serve::queue_with`):
/// a fresh message from a person of this install, or in a group one of its
/// agents' answers that @-name another agent (step 4), read and checked.
/// Everything that reads is here, so nothing awaits between the push and the
/// second half, [`after_the_push`] (deploy's review of #1320, N2). The judge
/// isn't resolved here: that can take as long as `mise`, and this holds the
/// push.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn before_the_push(
    home: &Path,
    st: &crate::state::State,
    ctx: &crate::dc::Context,
    inst: &vilago_core::Instance,
    chat_id: crate::dc::ChatId,
    msg_id: crate::dc::MsgId,
    spoken: Option<&str>,
    lane: &str,
    provenance: Provenance,
) -> Option<Arrival> {
    if provenance != Provenance::Fresh {
        return None;
    }
    // **Nothing in flight, nothing read** (deploy's review of #1317, N4): with
    // no walk in this lane and no answer turn of this agent's, there is
    // nothing to stop, so the message isn't read. A group's answer turns run
    // in its walk.
    let walking = watch(home)
        .walks
        .contains_key(&(home.to_path_buf(), lane.to_string()));
    if !walking && !crate::stops::answering_any(home, &inst.key()) {
        return None;
    }
    // **Nor with no judge that could run** (deploy's review of #1326, N1): a
    // group walk would read every copy's message, contact and answers for a
    // judge that is off.
    if !may_judge(home) {
        return None;
    }
    let Ok(msg) = crate::dc::Message::load_from_db(ctx, msg_id).await else {
        return None;
    };
    let Ok(chat) = crate::dc::chat(ctx, chat_id).await else {
        return None;
    };
    let group = ConvId::from_grpid(&chat.grpid);
    let Ok(contact) = crate::dc::Contact::get_by_id(ctx, msg.get_from_id()).await else {
        return None;
    };
    // **A person of this install, by the key that signed it** (#655), or in
    // a group one of its agents (step 4). A visitor, a visitor's agent or a
    // stranger stops nothing.
    let key = contact.fingerprint().map(|f| f.hex());
    let (by, name) = match st.registry.human_by_key(key.as_deref()) {
        Some(person) => (By::Person(person.id.clone()), person.display.clone()),
        None => {
            let agent = st.registry.instance_by_key(key.as_deref())?.key();
            // **Only an answer that @-names another agent** (Yuki, question
            // 2): what `answers.json` records, and what starts a walk
            // (`renewal.rs`). Never a harness notice from its account nor a
            // work turn's post, which aren't recorded; never in a one-to-one;
            // and never an envoy's, which speaks for visitors (question 3).
            if group.is_none() || st.registry.is_envoy(&agent) {
                return None;
            }
            if crate::answers::answers(home)
                .load()
                .named_by(msg.rfc724_mid())
                .is_empty()
            {
                return None;
            }
            let name = st.registry.party_name(&vilago_core::Party::Agent {
                instance: agent.clone(),
            });
            (By::Agent(agent), name)
        }
    };
    let conv = match group {
        Some(g) => g,
        None => match crate::rooms::direct_conv(ctx, &st.registry, &contact).await {
            Ok(Some(c)) => c,
            _ => return None,
        },
    };
    let text = match spoken {
        Some(words) => words.to_string(),
        None => msg.get_text(),
    };
    if text.trim().is_empty() {
        return None;
    }
    // **Never what `on_message` refuses or answers itself** (deploy's review
    // of #1317, B1): a pasted key must reach no provider before #341's guard
    // deletes it, and an ask answered with no turn mustn't stop the answer it
    // would replace.
    //
    // **A voice note's caption too** (deploy's approval of #1317, 2): what
    // `on_message` decides on is its text, which isn't the transcript judged.
    let file = msg.get_filename();
    if crate::renewal::may_take_no_turn(&text, file.as_deref())
        || crate::renewal::may_take_no_turn(&msg.get_text(), file.as_deref())
    {
        return None;
    }
    // **An agent's long reply, whole** (deploy's review of #1326, N3): one
    // goes out as a `.md` file under its lead line (`event::lead_to`), and
    // the judge reads the file, as the room does, not the lead line alone.
    //
    // **Only for an agent's answer, bounded, off the async path, and cut to
    // the judge's excerpt here** (deploy's review of #1327, N3): a person's
    // file isn't read, and no more than the judge reads is held.
    let text = match (&by, long_reply(ctx, &msg)) {
        (By::Agent(_), Some(path)) => tokio::task::spawn_blocking(move || {
            std::fs::File::open(path)
                .ok()
                .and_then(crate::stops::read_bounded)
        })
        .await
        .ok()
        .flatten()
        .map(|whole| vilago_core::supersede::excerpt(&whole))
        .unwrap_or(text),
        _ => text,
    };
    Some(Arrival {
        home: home.to_path_buf(),
        seen: crate::serve::message_key(&conv, &msg, contact.get_addr()),
        conv,
        lane: lane.to_string(),
        message: (inst.account, msg_id.to_u32()),
        id: msg.rfc724_mid().to_string(),
        wrote: Wrote { by, name, text },
    })
}

/// **Where `msg`'s `.md` file is**, if it has one: how an agent's long reply
/// goes out. dc-core's own copy, which no member writes.
fn long_reply(ctx: &crate::dc::Context, msg: &crate::dc::Message) -> Option<PathBuf> {
    if msg.get_viewtype() != crate::dc::Viewtype::File || !msg.get_filename()?.ends_with(".md") {
        return None;
    }
    msg.get_file(ctx)
}

/// **The hook's second half, after the push**: judged now, kept for the
/// turns its walk has yet to register, or nothing. In memory and
/// synchronous, so a walk that drained the message has marked it as its own,
/// and one that hadn't is running with it unjudged.
pub(crate) fn after_the_push(a: Arrival) {
    watch_for(
        &a.home, &a.conv, &a.lane, a.message, &a.id, a.seen, a.wrote, None,
    );
}

/// **Both halves of the hook, with nothing pushed between**, for the tests:
/// what `serve::queue_with` does around its push.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn on_arrival(
    home: &Path,
    st: &crate::state::State,
    ctx: &crate::dc::Context,
    inst: &vilago_core::Instance,
    chat_id: crate::dc::ChatId,
    msg_id: crate::dc::MsgId,
    spoken: Option<&str>,
    lane: &str,
    provenance: Provenance,
) {
    if let Some(a) = before_the_push(
        home, st, ctx, inst, chat_id, msg_id, spoken, lane, provenance,
    )
    .await
    {
        after_the_push(a);
    }
}

/// **A message in `conv`, for the answer turns there it may stop**: judged
/// now against each that is in flight, each with its own verdict (step 4),
/// and kept for those the walk in `lane` has yet to register, which won't see
/// it either. `message` is this copy, by (account, message id), `id` its
/// Message-ID, and `seen` the key it is judged once by, whichever copy comes
/// first. `judge` is a test's; `None` is the configured one, resolved on the
/// judge's thread.
#[allow(clippy::too_many_arguments)]
pub(crate) fn watch_for(
    home: &Path,
    conv: &ConvId,
    lane: &str,
    message: (u32, u32),
    id: &str,
    seen: String,
    wrote: Wrote,
    judge: Option<Judging>,
) {
    let mut w = watch(home);
    let walk = (home.to_path_buf(), lane.to_string());
    // **A message the walk drained is that walk's**, never judged against
    // the turns that answer it.
    if w.walks.get(&walk).is_some_and(|d| d.holds(message, id)) {
        return;
    }
    if !w.remember(seen) {
        return;
    }
    for (key, identity, answering) in crate::stops::answering_in(home, conv) {
        if may_stop(&answering, key.instance(), &wrote.by) {
            w.judge(key, identity, wrote.clone(), judge.clone());
        }
    }
    if w.walks.contains_key(&walk) {
        w.arrivals += 1;
        let at = w.arrivals;
        let here = w
            .kept
            .entry((home.to_path_buf(), conv.clone()))
            .or_insert_with(|| Kept {
                lane: lane.to_string(),
                by: BTreeMap::new(),
            });
        // **The last few of each writer's, by arrival** (deploy's reviews of
        // #1326, N2, and #1327, H2): see `KEPT_PER_WRITER`.
        let theirs = here.by.entry(wrote.by.clone()).or_default();
        theirs.push_back(KeptOne {
            at,
            id: id.to_string(),
            wrote,
            verdicts: BTreeMap::new(),
        });
        while theirs.len() > KEPT_PER_WRITER {
            theirs.pop_front();
        }
    }
}

/// **An answer turn registered under `key`** (`stops::register`), by
/// `enter`, which puts it in the registry: what was kept in its room while
/// its walk ran is judged now, each message its writer may stop it with --
/// never one the walk drained, on any account's copy (step 4).
///
/// **In memory and under the lock** (deploy's review of #1320, N2): this
/// runs as `take_turn_bounded` registers a turn, on the async path, and the
/// judge is resolved on its own thread. So no thread of this one's races the
/// hook, and a message the hook routed to the turn first stays the newest.
/// **The turn is entered under it too** (its second review's follow-up nit):
/// the hook can't route a message to it until what was kept for it is
/// judged, so the kept message, which is older, is judged first.
pub(crate) fn registered(key: &StopKey, enter: impl FnOnce()) {
    let mut w = watch(key.home());
    enter();
    let Some((stop, identity, answering)) = crate::stops::answering_now(key) else {
        return;
    };
    let Some(here) = w.kept.get(&(key.home().to_path_buf(), key.conv().clone())) else {
        return;
    };
    let own = w.walks.get(&(key.home().to_path_buf(), here.lane.clone()));
    let asked = ask_key(&answering.excerpt);
    // **One decision per ask** (deploy's review of #1326, H2): a message
    // already judged against this turn's ask, the walk's next candidate
    // answering the same message, isn't judged again. A NO leaves this turn
    // alone; a YES stops it too.
    let mut fresh: Vec<(u64, Wrote)> = Vec::new();
    let mut decided: Option<Wrote> = None;
    for theirs in here.by.values() {
        // **Each writer's newest the walk didn't drain** (#1327's review, H2).
        let drained =
            |one: &&KeptOne| own.is_some_and(|d| !one.id.is_empty() && d.ids.contains(&one.id));
        let Some(one) = theirs.iter().rev().find(|one| !drained(one)) else {
            continue;
        };
        if !may_stop(&answering, key.instance(), &one.wrote.by) {
            continue;
        }
        match one.verdicts.get(&asked) {
            Some(true) => {
                decided.get_or_insert_with(|| one.wrote.clone());
            }
            Some(false) => {}
            None => fresh.push((one.at, one.wrote.clone())),
        }
    }
    if let Some(wrote) = decided {
        stop_with(&w, key, identity, &stop, &wrote);
        return;
    }
    // **In the order they came** (H3), not by writer.
    fresh.sort_by_key(|(at, _)| *at);
    let kept = fresh.into_iter().map(|(_, wrote)| wrote).collect();
    w.judge_kept(key, identity, kept, None);
}

/// **The answer turn `identity` under `key` came back stopped**
/// (`stops::Registered::came_back_stopped`, from `take_turn_bounded`): the
/// burst's one stop, and the line step 7 counts. A late YES that its turn
/// outran, returning its reply, is neither (deploy's review of #1317, N1).
pub(crate) fn stopped(key: &StopKey, identity: u64, own: vilago_core::stop::OwnMoves) {
    {
        let mut w = watch(key.home());
        w.stopped.insert(key.clone(), identity);
        w.moves.insert(key.clone(), own);
    }
    println!(
        "vilago: supersession: stopped {}'s turn in {}",
        key.instance(),
        key.conv().0
    );
}

/// **The answer turn `identity` under `key` ended** (`stops::Registered`):
/// a turn after a stop clears its burst, whether it succeeded or failed.
pub(crate) fn ended(key: &StopKey, identity: u64) {
    let mut w = watch(key.home());
    if w.stopped
        .get(key)
        .is_some_and(|stopped| *stopped < identity)
    {
        w.stopped.remove(key);
    }
}

/// **The moves the turn stopped under `key` made itself** (step 6), taken:
/// what its walk's arm names its rows from.
pub(crate) fn stopped_moves(key: &StopKey) -> Option<vilago_core::stop::OwnMoves> {
    watch(key.home()).moves.remove(key)
}

/// **The judge, on a thread of its own**, for `key`'s turn `identity`:
/// `first`, then whatever message was kept while it ran, until none is.
/// Whether the thread started.
fn run_the_judge(key: StopKey, identity: u64, first: Wrote, judge: Option<Judging>) -> bool {
    // A test's thread that can't start, for its home only.
    #[cfg(test)]
    if state(key.home())
        .cant_start
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(key.home())
    {
        return false;
    }
    let spawned = std::thread::Builder::new()
        .name("supersession judge".into())
        .spawn({
            let key = key.clone();
            move || {
                let _slot = Slot(key.clone());
                // **Resolved here, on the judge's own thread** (deploy's
                // review of #1320, N2): the config, the judge's login, and
                // possibly `mise` with no timeout, which neither the hook
                // before its push nor a turn's registration may wait for. Off,
                // nothing is judged, and the slot goes.
                let Some(judge) = judge.or_else(|| the_judge(key.home())) else {
                    watch(key.home()).judging.remove(&key);
                    return;
                };
                let (mut identity, mut wrote) = (identity, first);
                loop {
                    // The verdict it had, against which ask, kept with the
                    // message if it is kept (deploy's review of #1326, H2).
                    // Not a judge that failed: that is no decision.
                    let mut had: Option<(String, bool)> = None;
                    // **Only against the turn it came for** (deploy's review
                    // of #1317, H1): a message that waited past its turn's end
                    // is dropped, never judged against the next turn, which
                    // may be the one answering it.
                    match crate::stops::answering_now(&key) {
                        Some((stop, now, answering)) if now == identity => {
                            let began = std::time::Instant::now();
                            let v = judge(&answering.excerpt, &wrote.text);
                            let ms = began.elapsed().as_millis();
                            let (agent, room) = (key.instance(), &key.conv().0);
                            match &v {
                                Verdict::Failed(e) => eprintln!(
                                    "vilago: supersession: judge failed for {agent}'s turn in \
                                     {room}: {e} ({ms}ms)"
                                ),
                                v => println!(
                                    "vilago: supersession: judged {agent}'s turn in {room}: {} \
                                     ({ms}ms)",
                                    if v.stops() { "YES" } else { "NO" }
                                ),
                            }
                            if !matches!(v, Verdict::Failed(_)) {
                                had = Some((answering.excerpt.clone(), v.stops()));
                            }
                            if v.stops() {
                                stop_it(&key, identity, &stop, &wrote);
                            }
                        }
                        _ => {}
                    }
                    let mut w = watch(key.home());
                    if let Some((excerpt, stops)) = had {
                        w.verdict_on(key.home(), key.conv(), &wrote, &excerpt, stops);
                    }
                    match w.judging.get_mut(&key).and_then(VecDeque::pop_front) {
                        Some(next) => (identity, wrote) = next,
                        None => {
                            w.judging.remove(&key);
                            break;
                        }
                    }
                }
            }
        });
    match spawned {
        Ok(_) => true,
        Err(e) => {
            eprintln!("vilago: supersession: the judge could not start: {e}");
            false
        }
    }
}

/// **A judge thread's slot, removed if the thread panics** (deploy's review
/// of #1317, N5): left set, no judge would run for that turn's conversation
/// again until a restart. Only on a panic: a thread that ends as it should has
/// removed its slot under the lock, and one started since may hold it now.
struct Slot(StopKey);

impl Drop for Slot {
    fn drop(&mut self) {
        if std::thread::panicking() {
            watch(self.0.home()).judging.remove(&self.0);
        }
    }
}

/// **Stop the turn `identity` under `key`, for `wrote`**: only if it is
/// still the turn in flight there, and nothing has stopped one there in this
/// burst.
fn stop_it(key: &StopKey, identity: u64, stop: &vilago_core::stop::Stop, wrote: &Wrote) {
    let w = watch(key.home());
    stop_with(&w, key, identity, stop, wrote);
}

/// [`stop_it`], **under the watcher's lock already held**: as a turn
/// registers, for a verdict its ask already had (deploy's review of #1326,
/// H2).
fn stop_with(
    w: &Watch,
    key: &StopKey,
    identity: u64,
    stop: &vilago_core::stop::Stop,
    wrote: &Wrote,
) {
    if w.stopped.contains_key(key) {
        println!(
            "vilago: supersession: {}'s turn in {} left: one stop per burst",
            key.instance(),
            key.conv().0
        );
        return;
    }
    // **A verdict after its turn ended does nothing.**
    let Some((_, now, answering)) = crate::stops::answering_now(key) else {
        return;
    };
    if now != identity {
        return;
    }
    // The burst's stop is taken when the turn comes back stopped, which a
    // turn past its last check doesn't: see `stopped`. **Whether whom it
    // answers stopped it** (step 4) decides whether its walk ends.
    stop.stop(Cause {
        by: wrote.name.clone(),
        how: How::WroteAgain {
            asker: answering.asker.as_ref() == Some(&wrote.by),
        },
    });
}

/// **Whether a judge could run for `home`**, cheaply: a test's is
/// registered, or `judge::could_judge` says one could: not `[supersede] off`,
/// and a provider named there or one of the founder's connections with a
/// default (step 8). Not whether it resolves, which can take as long as
/// `mise` (deploy's second review of #1320, N3).
pub(crate) fn may_judge(home: &Path) -> bool {
    #[cfg(test)]
    if scripted::for_home(home).is_some() {
        return true;
    }
    crate::providers::load_config(home).is_ok_and(|c| crate::judge::could_judge(home, &c))
}

/// **The judge for `home` now**: a test's, when one is registered, else the
/// one `config.toml` names or its default by connection, or `None` when
/// supersession is off.
fn the_judge(home: &Path) -> Option<Judging> {
    #[cfg(test)]
    if let Some(j) = scripted::for_home(home) {
        return Some(j);
    }
    let j = crate::judge::judge_now(home)?;
    Some(Arc::new(move |in_progress: &str, incoming: &str| {
        j.ask(in_progress, incoming)
    }))
}

/// **A judge per home, in place of the configured one** -- how the
/// watcher's tests run with no model, as `turn::scripted` runs a turn.
/// Compiled into test builds only.
#[cfg(test)]
pub(crate) mod scripted {
    use super::*;

    /// **Each home's judge**, by home as before: the install's (#1667, step
    /// 2 of #1661).
    #[derive(Default)]
    struct For(Mutex<BTreeMap<PathBuf, Judging>>);

    fn judges(home: &Path) -> &'static Mutex<BTreeMap<PathBuf, Judging>> {
        &vilago_core::install::Install::of(home).get::<For>().0
    }

    /// Registered until this drops.
    pub(crate) struct Registered(PathBuf);

    impl Drop for Registered {
        fn drop(&mut self) {
            judges(&self.0)
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.0);
        }
    }

    pub(crate) fn register(
        home: &Path,
        judge: impl Fn(&str, &str) -> Verdict + Send + Sync + 'static,
    ) -> Registered {
        judges(home)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(home.to_path_buf(), Arc::new(judge));
        Registered(home.to_path_buf())
    }

    pub(crate) fn for_home(home: &Path) -> Option<Judging> {
        judges(home)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(home)
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use vilago_core::stop::{Stop, Superseded};

    const WITHIN: Duration = Duration::from_secs(20);

    fn conv() -> ConvId {
        ConvId("d:yuki|w1".into())
    }

    fn agent() -> InstanceKey {
        InstanceKey::new("yuki", "w1")
    }

    /// The key an answer turn of `w1`'s in `home` is entered under.
    fn key_in(home: &Path) -> StopKey {
        StopKey::for_answer(home, &conv(), &agent())
    }

    /// **An answer turn of `w1`'s, answering `asker`**, entered as
    /// `take_turn_bounded` enters one.
    fn turn(home: &Path, asker: &str) -> (Stop, crate::stops::Registered) {
        crate::stops::register(
            home,
            &conv(),
            &agent(),
            &crate::turn_types::Phase::Answer,
            Some(Answering {
                excerpt: "book the room for Thursday".into(),
                asker: Some(By::Person(vilago_core::HumanId(asker.into()))),
            }),
        )
        .expect("an answer turn is entered")
    }

    fn wrote(by: &str, text: &str) -> Wrote {
        Wrote {
            by: By::Person(vilago_core::HumanId(by.into())),
            name: by.to_uppercase(),
            text: text.into(),
        }
    }

    /// A judge that says YES to a text that starts "stop" and NO to anything
    /// else, and what it was asked, in order.
    fn a_judge() -> (Judging, Arc<Mutex<Vec<String>>>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let judge: Judging = Arc::new(move |_: &str, incoming: &str| {
            seen.lock().unwrap().push(incoming.to_string());
            if incoming.starts_with("stop") {
                Verdict::Stop
            } else {
                Verdict::Keep
            }
        });
        (judge, asked)
    }

    /// **Until no judge runs for `key`**, bounded: its verdicts are applied.
    fn judged(key: &StopKey) {
        let until = std::time::Instant::now() + WITHIN;
        while watch(key.home()).judging.contains_key(key) {
            assert!(
                std::time::Instant::now() < until,
                "the judge never finished"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// `w1`'s message `n` in `home`, as the hook hands it on.
    fn arrives(home: &Path, lane: &str, n: u32, w: Wrote, judge: &Judging) {
        watch_for(
            home,
            &conv(),
            lane,
            (1, n),
            &format!("<m{n}@x>"),
            format!("{}|m{n}", home.display()),
            w,
            Some(judge.clone()),
        );
    }

    /// **YES stops the turn, NO doesn't**, and a stop says who wrote again.
    #[test]
    fn yes_stops_the_turn_and_no_doesnt() {
        let home = vilago_core::test_support::scratch("watch-verdicts");
        let (stop, _turn) = turn(&home, "yuki");
        let (judge, asked) = a_judge();
        arrives(&home, "l", 1, wrote("yuki", "and a projector"), &judge);
        judged(&key_in(&home));
        assert!(!stop.is_stopped(), "a NO stopped it");
        arrives(&home, "l", 2, wrote("yuki", "stop, Friday instead"), &judge);
        judged(&key_in(&home));
        assert_eq!(
            stop.superseded(),
            Some(Superseded(Cause {
                by: "YUKI".into(),
                how: How::WroteAgain { asker: true },
            }))
        );
        assert_eq!(
            *asked.lock().unwrap(),
            ["and a projector", "stop, Friday instead"]
        );
    }

    /// **A second message during the judge is judged next**, and of several,
    /// the latest: one judge at a time per turn.
    #[test]
    fn a_message_during_the_judge_is_judged_next() {
        let home = vilago_core::test_support::scratch("watch-next");
        let (_stop, _turn) = turn(&home, "yuki");
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let judge: Judging = Arc::new(move |_: &str, incoming: &str| {
            seen.lock().unwrap().push(incoming.to_string());
            if incoming == "first" {
                let _ = wait.lock().unwrap().recv_timeout(WITHIN);
            }
            Verdict::Keep
        });
        arrives(&home, "l", 1, wrote("yuki", "first"), &judge);
        let until = std::time::Instant::now() + WITHIN;
        while asked.lock().unwrap().is_empty() {
            assert!(std::time::Instant::now() < until, "the judge never began");
            std::thread::sleep(Duration::from_millis(10));
        }
        arrives(&home, "l", 2, wrote("yuki", "second"), &judge);
        arrives(&home, "l", 3, wrote("yuki", "third"), &judge);
        go.send(()).unwrap();
        judged(&key_in(&home));
        assert_eq!(*asked.lock().unwrap(), ["first", "third"]);
    }

    /// **A waiting message is judged only against the turn it came for**
    /// (deploy's review of #1317, H1): "first" is being judged and "second"
    /// waits; turn 1 ends and turn 2 registers, which may be the one
    /// answering "second"; "second" is never judged.
    #[test]
    fn a_waiting_message_is_judged_only_against_its_own_turn() {
        let home = vilago_core::test_support::scratch("watch-own-turn");
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let judge: Judging = Arc::new(move |_: &str, incoming: &str| {
            seen.lock().unwrap().push(incoming.to_string());
            if incoming == "first" {
                let _ = wait.lock().unwrap().recv_timeout(WITHIN);
            }
            Verdict::Stop
        });
        let (_first, t1) = turn(&home, "yuki");
        arrives(&home, "l", 1, wrote("yuki", "first"), &judge);
        let until = std::time::Instant::now() + WITHIN;
        while asked.lock().unwrap().is_empty() {
            assert!(std::time::Instant::now() < until, "the judge never began");
            std::thread::sleep(Duration::from_millis(10));
        }
        arrives(&home, "l", 2, wrote("yuki", "second"), &judge);
        drop(t1);
        let (next, _t2) = turn(&home, "yuki");
        go.send(()).unwrap();
        judged(&key_in(&home));
        assert_eq!(*asked.lock().unwrap(), ["first"], "judged past its turn");
        assert!(!next.is_stopped(), "the next turn was stopped by it");
    }

    /// **A judge that can't start leaves nothing behind** (deploy's review
    /// of #1317, B2): its slot goes under the lock already held, so nothing
    /// deadlocks, and the next message is judged.
    #[test]
    fn a_judge_that_cant_start_leaves_nothing_behind() {
        let home = vilago_core::test_support::scratch("watch-cant-start");
        let (judge, asked) = a_judge();
        let (_stop, t) = turn(&home, "yuki");
        // Never dropped: its drop takes the watcher's lock, and if this test
        // finds it deadlocked, the panic would hang there rather than fail.
        std::mem::forget(t);
        state(&home).cant_start.lock().unwrap().insert(home.clone());
        let (done, finished) = std::sync::mpsc::channel();
        let (h, j) = (home.clone(), judge.clone());
        std::thread::spawn(move || {
            arrives(&h, "l", 1, wrote("yuki", "never judged"), &j);
            let _ = done.send(());
        });
        finished
            .recv_timeout(WITHIN)
            .expect("a judge that couldn't start deadlocked the watcher");
        assert!(!watch(&home).judging.contains_key(&key_in(&home)));
        arrives(&home, "l", 2, wrote("yuki", "judged"), &judge);
        judged(&key_in(&home));
        assert_eq!(*asked.lock().unwrap(), ["judged"]);
    }

    /// **A judge that panics leaves its slot** (deploy's review of #1317,
    /// N5): else no judge would run for that conversation again.
    #[test]
    fn a_judge_that_panics_leaves_its_slot() {
        let home = vilago_core::test_support::scratch("watch-panics");
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let judge: Judging = Arc::new(move |_: &str, incoming: &str| {
            seen.lock().unwrap().push(incoming.to_string());
            assert_ne!(incoming, "boom", "a judge that panics");
            Verdict::Keep
        });
        let (_stop, _t) = turn(&home, "yuki");
        arrives(&home, "l", 1, wrote("yuki", "boom"), &judge);
        judged(&key_in(&home));
        arrives(&home, "l", 2, wrote("yuki", "after"), &judge);
        judged(&key_in(&home));
        assert_eq!(*asked.lock().unwrap(), ["boom", "after"]);
    }

    /// **A kept message never takes a newer one's place** (deploy's review
    /// of #1320, N2): with a message waiting for this turn, which the hook
    /// routed since it registered, the kept ones go. With a judge running and
    /// nothing waiting for this turn, the newest kept waits (its second
    /// review's H1). With none running, each is judged, the second after the
    /// first.
    #[test]
    fn a_kept_message_never_takes_a_newer_ones_place() {
        let home = vilago_core::test_support::scratch("watch-kept-late");
        let (judge, asked) = a_judge();
        let (_stop, _t) = turn(&home, "yuki");
        let key = key_in(&home);
        let identity = crate::stops::answering_now(&key).unwrap().1;
        let newer = (identity, wrote("yuki", "newer"));
        watch(key.home())
            .judging
            .insert(key.clone(), VecDeque::from([newer]));
        let kept = vec![wrote("yuki", "kept")];
        watch(key.home()).judge_kept(&key, identity, kept, Some(judge.clone()));
        let waits = |id: u64, text: &str| {
            watch(key.home())
                .judging
                .get(&key)
                .is_some_and(|q| q.len() == 1 && q[0].0 == id && q[0].1.text == text)
        };
        assert!(
            waits(identity, "newer"),
            "a kept message took a newer one's place"
        );
        for running in [
            VecDeque::new(),
            VecDeque::from([(identity.wrapping_sub(1), wrote("yuki", "the last turn's"))]),
        ] {
            watch(key.home()).judging.insert(key.clone(), running);
            let kept = vec![wrote("yuki", "kept later")];
            watch(key.home()).judge_kept(&key, identity, kept, Some(judge.clone()));
            assert!(
                waits(identity, "kept later"),
                "the kept message doesn't wait for its turn"
            );
        }
        watch(key.home()).judging.remove(&key);
        let kept = vec![wrote("yuki", "kept"), wrote("yuki", "kept too")];
        watch(key.home()).judge_kept(&key, identity, kept, Some(judge));
        judged(&key);
        assert_eq!(*asked.lock().unwrap(), ["kept", "kept too"]);
    }

    /// **A kept message waits behind the last turn's judge** (deploy's second
    /// review of #1320, H1). "first" is still being judged for turn 1 when it
    /// ends. "stop, Friday" comes while the walk sets up turn 2, and is kept.
    /// Turn 2 registers, and once the judge is free, it judges "stop,
    /// Friday" against turn 2 and stops it.
    #[test]
    fn a_kept_message_waits_behind_the_last_turns_judge() {
        let home = vilago_core::test_support::scratch("watch-kept-behind");
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let judge: Judging = Arc::new(move |_: &str, incoming: &str| {
            seen.lock().unwrap().push(incoming.to_string());
            if incoming == "first" {
                let _ = wait.lock().unwrap().recv_timeout(WITHIN);
                return Verdict::Keep;
            }
            Verdict::Stop
        });
        let (_first, t1) = turn(&home, "yuki");
        arrives(&home, "l", 1, wrote("yuki", "first"), &judge);
        let until = std::time::Instant::now() + WITHIN;
        while asked.lock().unwrap().is_empty() {
            assert!(std::time::Instant::now() < until, "the judge never began");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(t1);
        let walking = walk_runs(&home, "l", [(1, 1)]);
        arrives(&home, "l", 2, wrote("yuki", "stop, Friday"), &judge);
        let (second, _t2) = turn(&home, "yuki");
        go.send(()).unwrap();
        judged(&key_in(&home));
        assert_eq!(*asked.lock().unwrap(), ["first", "stop, Friday"]);
        assert!(
            second.is_stopped(),
            "a message kept behind the last turn's judge was dropped"
        );
        drop(walking);
    }

    /// **A message kept for a turn is judged before one the hook routes to
    /// it as it enters** (deploy's second review of #1320, its follow-up
    /// nit). "kept" comes while the walk sets turn 2 up. "newer" comes as
    /// turn 2 enters the registry, before what was kept for it is judged:
    /// entered under the watcher's lock, the hook waits, so "kept", which is
    /// older, is judged first.
    #[test]
    fn a_kept_message_is_judged_before_one_routed_as_its_turn_enters() {
        let home = vilago_core::test_support::scratch("watch-kept-first");
        let (judge, asked) = a_judge();
        let _scripted = scripted::register(&home, {
            let j = judge.clone();
            move |a: &str, b: &str| j(a, b)
        });
        let walking = walk_runs(&home, "l", [(1, 1)]);
        arrives(&home, "l", 2, wrote("yuki", "kept"), &judge);
        let (h, j) = (home.clone(), judge.clone());
        crate::stops::between::set(&home, move || {
            let (done, routed) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                arrives(&h, "l", 3, wrote("yuki", "newer"), &j);
                let _ = done.send(());
            });
            // Held off by the lock, it can't finish: given time, routed
            // into a gap, it would.
            let _ = routed.recv_timeout(Duration::from_millis(500));
        });
        let (_stop, _t) = turn(&home, "yuki");
        let until = std::time::Instant::now() + WITHIN;
        while asked.lock().unwrap().len() < 2 {
            assert!(std::time::Instant::now() < until, "not both judged");
            std::thread::sleep(Duration::from_millis(10));
        }
        judged(&key_in(&home));
        assert_eq!(*asked.lock().unwrap(), ["kept", "newer"]);
        drop(walking);
    }

    /// **With no judge, nothing is judged and nothing is left** (deploy's
    /// review of #1320, N2): the judge is resolved on its own thread, and
    /// one that is off removes its slot, so the next message starts again.
    #[test]
    fn with_no_judge_the_slot_goes() {
        let home = vilago_core::test_support::scratch("watch-off");
        let (stop, _t) = turn(&home, "yuki");
        let key = key_in(&home);
        for n in 1..=2 {
            watch_for(
                &home,
                &conv(),
                "l",
                (1, n),
                &format!("<m{n}@x>"),
                format!("{}|m{n}", home.display()),
                wrote("yuki", "stop"),
                None,
            );
            judged(&key);
        }
        assert!(!stop.is_stopped(), "stopped with no judge");
    }

    /// **A burst stops at most once**: the turn after a stop isn't stopped,
    /// and once it has ended, the next one can be.
    #[test]
    fn a_burst_stops_at_most_once() {
        let home = vilago_core::test_support::scratch("watch-burst");
        let (judge, _) = a_judge();
        let (first, t1) = turn(&home, "yuki");
        arrives(&home, "l", 1, wrote("yuki", "stop 1"), &judge);
        judged(&key_in(&home));
        assert!(
            first.is_stopped(),
            "the first wasn't stopped: this test is blind"
        );
        // As `take_turn_bounded` says it, once the turn is back.
        t1.came_back_stopped(first.own_moves());
        drop(t1);
        let (second, t2) = turn(&home, "yuki");
        arrives(&home, "l", 2, wrote("yuki", "stop 2"), &judge);
        judged(&key_in(&home));
        assert!(!second.is_stopped(), "the turn after a stop was stopped");
        drop(t2);
        let (third, _t3) = turn(&home, "yuki");
        arrives(&home, "l", 3, wrote("yuki", "stop 3"), &judge);
        judged(&key_in(&home));
        assert!(third.is_stopped(), "the burst never ended");
    }

    /// **A late YES that its turn outran is no stop** (deploy's review of
    /// #1317, N1): the turn came back with its reply, so the next turn can
    /// still be stopped.
    #[test]
    fn a_turn_that_outran_its_stop_doesnt_spend_the_burst() {
        let home = vilago_core::test_support::scratch("watch-outran");
        let (judge, _) = a_judge();
        let (first, t1) = turn(&home, "yuki");
        arrives(&home, "l", 1, wrote("yuki", "stop 1"), &judge);
        judged(&key_in(&home));
        assert!(first.is_stopped(), "this test is blind");
        // Back with its reply: not `came_back_stopped`.
        drop(t1);
        let (second, _t2) = turn(&home, "yuki");
        arrives(&home, "l", 2, wrote("yuki", "stop 2"), &judge);
        judged(&key_in(&home));
        assert!(
            second.is_stopped(),
            "a turn that outran its stop spent the burst"
        );
    }

    /// **Only its asker or the agent's own person may stop a turn**: Mia's
    /// message to Yuki's agent while it answers Yuki isn't judged; while it
    /// answers Mia, hers is, and Yuki's still is.
    #[test]
    fn only_its_asker_or_the_agents_person_may_stop_it() {
        let home = vilago_core::test_support::scratch("watch-who");
        let (judge, asked) = a_judge();
        let (stop, t) = turn(&home, "yuki");
        arrives(&home, "l", 1, wrote("mia", "stop it"), &judge);
        judged(&key_in(&home));
        assert!(asked.lock().unwrap().is_empty(), "Mia's message was judged");
        assert!(!stop.is_stopped());
        drop(t);
        let (_, _t) = turn(&home, "mia");
        arrives(&home, "l", 2, wrote("mia", "hers"), &judge);
        judged(&key_in(&home));
        arrives(&home, "l", 3, wrote("yuki", "his"), &judge);
        judged(&key_in(&home));
        assert_eq!(*asked.lock().unwrap(), ["hers", "his"]);
    }

    /// **A message that comes while the walk sets its turn up is judged when
    /// the turn registers**; with no walk running, nothing is kept.
    #[test]
    fn a_message_during_the_walks_setup_is_judged_when_the_turn_registers() {
        let home = vilago_core::test_support::scratch("watch-setup");
        let _judge = scripted::register(&home, |_, incoming| {
            if incoming.starts_with("stop") {
                Verdict::Stop
            } else {
                Verdict::Keep
            }
        });
        let (unused, _) = a_judge();
        arrives(&home, "l", 1, wrote("yuki", "stop: no walk"), &unused);
        let (early, t) = turn(&home, "yuki");
        judged(&key_in(&home));
        assert!(!early.is_stopped(), "kept with no walk running");
        drop(t);
        let walking = walk_runs(&home, "l", []);
        arrives(&home, "l", 2, wrote("yuki", "stop, Friday"), &unused);
        let (stop, _t) = turn(&home, "yuki");
        // Its judge starts on a thread of its own: waited for, bounded.
        let until = std::time::Instant::now() + WITHIN;
        while !stop.is_stopped() {
            assert!(
                std::time::Instant::now() < until,
                "the kept message wasn't judged"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(walking);
        assert!(!watch(&home).kept.contains_key(&(home.clone(), conv())));
    }

    /// **A message the walk drained is its own**, never judged against the
    /// turn that answers it; another is.
    #[test]
    fn a_message_the_walk_drained_is_its_own() {
        let home = vilago_core::test_support::scratch("watch-own");
        let (judge, asked) = a_judge();
        let _walking = walk_runs(&home, "l", [(1, 42)]);
        let (_stop, _t) = turn(&home, "yuki");
        arrives(&home, "l", 42, wrote("yuki", "its own"), &judge);
        arrives(&home, "l", 43, wrote("yuki", "a newcomer"), &judge);
        judged(&key_in(&home));
        assert_eq!(*asked.lock().unwrap(), ["a newcomer"]);
    }

    /// **A message is judged once**, whichever copy comes first.
    #[test]
    fn a_message_is_judged_once() {
        let home = vilago_core::test_support::scratch("watch-once");
        let (judge, asked) = a_judge();
        let (_stop, _t) = turn(&home, "yuki");
        for _ in 0..2 {
            arrives(&home, "l", 7, wrote("yuki", "once"), &judge);
            judged(&key_in(&home));
        }
        assert_eq!(*asked.lock().unwrap(), ["once"]);
    }

    /// **A verdict that comes after its turn ended does nothing**, to that
    /// turn or the next.
    #[test]
    fn a_late_verdict_does_nothing() {
        let home = vilago_core::test_support::scratch("watch-late");
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let began = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let b = began.clone();
        let judge: Judging = Arc::new(move |_: &str, _: &str| {
            b.store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = wait.lock().unwrap().recv_timeout(WITHIN);
            Verdict::Stop
        });
        let (first, t1) = turn(&home, "yuki");
        arrives(&home, "l", 1, wrote("yuki", "stop"), &judge);
        let until = std::time::Instant::now() + WITHIN;
        while !began.load(std::sync::atomic::Ordering::SeqCst) {
            assert!(std::time::Instant::now() < until, "the judge never began");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(t1);
        let (next, _t2) = turn(&home, "yuki");
        go.send(()).unwrap();
        judged(&key_in(&home));
        assert!(!first.is_stopped(), "a turn that had ended was stopped");
        assert!(
            !next.is_stopped(),
            "the next turn was stopped by its verdict"
        );
    }

    // **Groups** (#1296, step 4).

    fn crew() -> ConvId {
        ConvId("crew-grpid".into())
    }

    fn person(name: &str) -> By {
        By::Person(vilago_core::HumanId(name.into()))
    }

    /// **An answer turn of `instance`'s in the crew, answering `asker`**,
    /// told apart by its excerpt.
    fn crew_turn(
        home: &Path,
        instance: &InstanceKey,
        asker: By,
        excerpt: &str,
    ) -> (Stop, crate::stops::Registered) {
        crate::stops::register(
            home,
            &crew(),
            instance,
            &crate::turn_types::Phase::Answer,
            Some(Answering {
                excerpt: excerpt.into(),
                asker: Some(asker),
            }),
        )
        .expect("an answer turn is entered")
    }

    /// Message `n` in the crew, by `by`, as the hook hands it on.
    fn in_crew(home: &Path, n: u32, by: By, text: &str, judge: Option<Judging>) {
        let name = match &by {
            By::Person(h) => h.0.to_uppercase(),
            By::Agent(a) => a.agent.0.clone(),
        };
        watch_for(
            home,
            &crew(),
            "crew-grpid",
            (1, n),
            &format!("<c{n}@x>"),
            format!("{}|c{n}", home.display()),
            Wrote {
                by,
                name,
                text: text.into(),
            },
            judge,
        );
    }

    /// **Until no judge runs in `home`**, bounded.
    fn all_judged(home: &Path) {
        let until = std::time::Instant::now() + WITHIN;
        while watch(home).judging.keys().any(|k| k.home() == home) {
            assert!(std::time::Instant::now() < until, "a judge never finished");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// **In a group, each answer turn a message's writer may stop gets its own
    /// verdict, and no other** (step 4; Yuki, questions 2 and 8, (a)). In the
    /// crew, j1 and Mia's m1 answer Yuki, and k1 answers Yuki's agent j3. Yuki's
    /// j1 answers him in his one-to-one too.
    /// - Mia is judged against her own agent's turn only;
    /// - Yuki against each, as the asker of two and k1's own person;
    /// - Sam, another person, against none;
    /// - j3, an agent, only against the turn answering it;
    /// - an agent never against its own turn, nor one it didn't ask;
    /// - nothing in the crew against the one-to-one's turn.
    #[test]
    fn in_a_group_each_turn_its_writer_may_stop_gets_its_own_verdict() {
        let home = vilago_core::test_support::scratch("watch-group-who");
        let (j1, m1) = (
            InstanceKey::new("yuki", "j1"),
            InstanceKey::new("mia", "m1"),
        );
        let (k1, j3) = (
            InstanceKey::new("yuki", "k1"),
            InstanceKey::new("yuki", "j3"),
        );
        let _a = crew_turn(&home, &j1, person("yuki"), "j1's");
        let _b = crew_turn(&home, &m1, person("yuki"), "m1's");
        let _c = crew_turn(&home, &k1, By::Agent(j3.clone()), "k1's");
        let _d = crate::stops::register(
            &home,
            &ConvId("d:yuki|j1".into()),
            &j1,
            &crate::turn_types::Phase::Answer,
            Some(Answering {
                excerpt: "the one-to-one's".into(),
                asker: Some(person("yuki")),
            }),
        )
        .expect("entered");
        let asked: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let judge: Judging = Arc::new(move |turn: &str, _: &str| {
            seen.lock().unwrap().push(turn.to_string());
            Verdict::Keep
        });
        let mut n = 0;
        let mut said = |by: By, text: &str| -> Vec<String> {
            n += 1;
            asked.lock().unwrap().clear();
            in_crew(&home, n, by, text, Some(judge.clone()));
            all_judged(&home);
            let mut got = asked.lock().unwrap().clone();
            got.sort();
            got
        };
        assert_eq!(said(person("mia"), "stop"), ["m1's"], "Mia");
        assert_eq!(
            said(person("yuki"), "stop"),
            ["j1's", "k1's", "m1's"],
            "Yuki"
        );
        assert!(said(person("sam"), "stop").is_empty(), "another person");
        assert_eq!(
            said(By::Agent(j3), "@k1 stop"),
            ["k1's"],
            "the agent k1 answers"
        );
        assert!(said(By::Agent(k1), "@j1 stop").is_empty(), "k1, itself");
        assert!(
            said(By::Agent(j1), "@m1 stop").is_empty(),
            "j1, which asked nothing"
        );
    }

    /// **A message kept in a group is judged against each turn its writer
    /// may stop, as each registers** (step 4): Mia's "stop" and Yuki's "and
    /// snacks" come while the walk is between turns. j1, Yuki's agent
    /// answering Yuki, judges only Yuki's. Mia's m1, answering Yuki, judges both,
    /// and Mia's stops it: as its own person, not its asker, so its walk goes
    /// on. Then Yuki's "stop" stops j1 as its asker, which ends the walk.
    #[test]
    fn a_message_kept_in_a_group_is_judged_against_each_turn_its_writer_may_stop() {
        let home = vilago_core::test_support::scratch("watch-group-kept");
        let asked: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let _judge = scripted::register(&home, move |turn, incoming| {
            seen.lock().unwrap().push(format!("{turn}: {incoming}"));
            if incoming.starts_with("stop") {
                Verdict::Stop
            } else {
                Verdict::Keep
            }
        });
        let (j1, m1) = (
            InstanceKey::new("yuki", "j1"),
            InstanceKey::new("mia", "m1"),
        );
        let walking = walk_runs(&home, "crew-grpid", []);
        in_crew(&home, 1, person("mia"), "stop, not that", None);
        in_crew(&home, 2, person("yuki"), "and snacks", None);
        let (first, _t1) = crew_turn(&home, &j1, person("yuki"), "j1's");
        all_judged(&home);
        assert_eq!(*asked.lock().unwrap(), ["j1's: and snacks"]);
        assert!(!first.is_stopped(), "Mia's message stopped Yuki's agent");
        let (theirs, _t2) = crew_turn(&home, &m1, person("yuki"), "m1's");
        all_judged(&home);
        let cause = theirs.superseded().expect("Mia's own agent was stopped").0;
        assert_eq!(cause.by, "MIA");
        assert!(!cause.ends_the_walk(), "Mia isn't who it answers");
        let mut got = asked.lock().unwrap().clone();
        got.sort();
        assert_eq!(
            got,
            [
                "j1's: and snacks",
                "m1's: and snacks",
                "m1's: stop, not that"
            ]
        );
        in_crew(&home, 3, person("yuki"), "stop, Friday", None);
        all_judged(&home);
        let cause = first.superseded().expect("Yuki stopped his agent").0;
        assert!(cause.ends_the_walk(), "Yuki is who it answers");
        drop(walking);
        assert!(!watch(&home).kept.contains_key(&(home.clone(), crew())));
    }

    /// **A later copy of what the walk drained is its own** (step 4): every
    /// agent's account in a group gets a copy, and one that comes after the
    /// drain, on another account, is told by its Message-ID. It isn't judged
    /// against the turns answering it, nor kept; a newcomer is.
    #[test]
    fn a_later_copy_of_what_the_walk_drained_is_its_own() {
        let home = vilago_core::test_support::scratch("watch-group-copy");
        let (judge, asked) = a_judge();
        let _walking = walk_runs(&home, "crew-grpid", [(1, 5)]);
        walk_drained(&home, "crew-grpid", ["<c5@x>".to_string()], Vec::new());
        let m1 = InstanceKey::new("mia", "m1");
        let (_stop, _t) = crew_turn(&home, &m1, person("yuki"), "m1's");
        let copy = |account: u32, n: u32, id: &str, text: &str| {
            watch_for(
                &home,
                &crew(),
                "crew-grpid",
                (account, n),
                id,
                format!("{}|{id}", home.display()),
                wrote("yuki", text),
                Some(judge.clone()),
            )
        };
        copy(2, 50, "<c5@x>", "the message it drained");
        copy(2, 51, "<c6@x>", "a newcomer");
        all_judged(&home);
        assert_eq!(*asked.lock().unwrap(), ["a newcomer"]);
        let kept: Vec<String> = watch(&home).kept[&(home.clone(), crew())]
            .by
            .values()
            .flatten()
            .map(|one| one.id.clone())
            .collect();
        assert_eq!(kept, ["<c6@x>"]);
    }

    /// **A copy that comes after its walk has ended isn't judged in the
    /// next** (deploy's review of #1326, H1): the walk drained Yuki's first
    /// message, and ended. A copy of it reaches another agent's account while
    /// the next walk runs: it isn't judged against that walk's turn, nor kept.
    /// A newcomer is.
    #[test]
    fn a_copy_after_its_walk_has_ended_isnt_judged_in_the_next() {
        let home = vilago_core::test_support::scratch("watch-group-late");
        let (judge, asked) = a_judge();
        let seen = |n: u32| format!("{}|c{n}", home.display());
        let first = walk_runs(&home, "crew-grpid", [(1, 5)]);
        walk_drained(&home, "crew-grpid", ["<c5@x>".to_string()], [seen(5)]);
        drop(first);
        let _next = walk_runs(&home, "crew-grpid", [(1, 6)]);
        let m1 = InstanceKey::new("mia", "m1");
        let (_stop, _t) = crew_turn(&home, &m1, person("yuki"), "m1's");
        let copy = |account: u32, n: u32, text: &str| {
            watch_for(
                &home,
                &crew(),
                "crew-grpid",
                (account, n),
                &format!("<c{n}@x>"),
                seen(n),
                wrote("yuki", text),
                Some(judge.clone()),
            )
        };
        copy(2, 5, "stop, the first message");
        copy(2, 7, "a newcomer");
        all_judged(&home);
        assert_eq!(*asked.lock().unwrap(), ["a newcomer"]);
        let kept: Vec<String> = watch(&home).kept[&(home.clone(), crew())]
            .by
            .values()
            .flatten()
            .map(|one| one.id.clone())
            .collect();
        assert_eq!(kept, ["<c7@x>"]);
    }

    /// **A kept message is one decision per ask** (deploy's review of #1326,
    /// H2). Yuki's "and snacks" and Mia's "stop, not that" are kept while the
    /// walk runs. Three of Yuki's agents answer Yuki in turn, the ring's
    /// candidates with one ask: "and snacks" is judged once. Mia's two agents
    /// answer him too: her "stop" is judged against the first and stops it,
    /// and the second is stopped by the same decision. A turn with another
    /// ask, answering an agent, is judged.
    #[test]
    fn a_kept_message_is_one_decision_per_ask() {
        let home = vilago_core::test_support::scratch("watch-group-once");
        let asked: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let _judge = scripted::register(&home, move |turn, incoming| {
            seen.lock().unwrap().push(format!("{turn}: {incoming}"));
            if incoming.starts_with("stop") {
                Verdict::Stop
            } else {
                Verdict::Keep
            }
        });
        let walking = walk_runs(&home, "crew-grpid", []);
        in_crew(&home, 1, person("yuki"), "and snacks", None);
        in_crew(&home, 2, person("mia"), "stop, not that", None);
        for agent in ["j1", "j2", "j3"] {
            let t = crew_turn(
                &home,
                &InstanceKey::new("yuki", agent),
                person("yuki"),
                "Yuki's ask",
            );
            all_judged(&home);
            drop(t);
        }
        let mias = |agent: &str| InstanceKey::new("mia", agent);
        let (m1, _a) = crew_turn(&home, &mias("m1"), person("yuki"), "Yuki's ask");
        all_judged(&home);
        let (m2, _b) = crew_turn(&home, &mias("m2"), person("yuki"), "Yuki's ask");
        all_judged(&home);
        let j9 = By::Agent(InstanceKey::new("yuki", "j9"));
        let (_k1, _c) = crew_turn(&home, &InstanceKey::new("yuki", "k1"), j9, "j9's ask");
        all_judged(&home);
        assert_eq!(
            *asked.lock().unwrap(),
            [
                "Yuki's ask: and snacks",
                "Yuki's ask: stop, not that",
                "j9's ask: and snacks"
            ]
        );
        assert!(m1.is_stopped(), "Mia's first agent wasn't stopped");
        assert!(m2.is_stopped(), "the same decision didn't stop her second");
        drop(walking);
    }

    /// **Two writers who may stop one turn are both judged, in the order they
    /// came** (deploy's review of #1326, H3). While a judge runs on Yuki's
    /// "first" against Mia's m1, Mia writes "stop, not that" and then Yuki
    /// "thanks": each waits, neither replaces the other. And messages kept
    /// while a walk runs are judged in the order they came, not by writer:
    /// Mia's, then Yuki's.
    #[test]
    fn two_writers_on_one_turn_are_both_judged_in_the_order_they_came() {
        let home = vilago_core::test_support::scratch("watch-group-two");
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let judge: Judging = Arc::new(move |_: &str, incoming: &str| {
            seen.lock().unwrap().push(incoming.to_string());
            if incoming == "first" {
                let _ = wait.lock().unwrap().recv_timeout(WITHIN);
            }
            Verdict::Keep
        });
        let m1 = InstanceKey::new("mia", "m1");
        let (_stop, _t) = crew_turn(&home, &m1, person("yuki"), "m1's");
        in_crew(&home, 1, person("yuki"), "first", Some(judge.clone()));
        let until = std::time::Instant::now() + WITHIN;
        while asked.lock().unwrap().is_empty() {
            assert!(std::time::Instant::now() < until, "the judge never began");
            std::thread::sleep(Duration::from_millis(10));
        }
        in_crew(
            &home,
            2,
            person("mia"),
            "stop, not that",
            Some(judge.clone()),
        );
        in_crew(&home, 3, person("yuki"), "thanks", Some(judge.clone()));
        go.send(()).unwrap();
        all_judged(&home);
        assert_eq!(
            *asked.lock().unwrap(),
            ["first", "stop, not that", "thanks"]
        );

        let home = vilago_core::test_support::scratch("watch-group-order");
        let order = Arc::new(Mutex::new(Vec::new()));
        let seen = order.clone();
        let _judge = scripted::register(&home, move |_, incoming| {
            seen.lock().unwrap().push(incoming.to_string());
            Verdict::Keep
        });
        let _walking = walk_runs(&home, "crew-grpid", []);
        in_crew(&home, 1, person("mia"), "Mia's", None);
        in_crew(&home, 2, person("yuki"), "Yuki's", None);
        let (_stop, _t) = crew_turn(&home, &m1, person("yuki"), "m1's");
        all_judged(&home);
        assert_eq!(*order.lock().unwrap(), ["Mia's", "Yuki's"]);
    }

    /// **A stale copy doesn't push out a newer kept message** (deploy's
    /// reviews of #1326, N2, and #1327, H2): Yuki's "do A" and then "no,
    /// stop" are kept, in the order they came, whatever their senders'
    /// clocks. Then a copy of the message the walk drained reaches another
    /// account before the drain has read it. When the turn registers, Yuki's
    /// newest the walk didn't drain, "no, stop", is judged.
    #[test]
    fn a_stale_copy_doesnt_push_out_a_newer_kept_message() {
        let home = vilago_core::test_support::scratch("watch-group-stale");
        let asked: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let _judge = scripted::register(&home, move |_, incoming| {
            seen.lock().unwrap().push(incoming.to_string());
            Verdict::Keep
        });
        let _walking = walk_runs(&home, "crew-grpid", [(1, 5)]);
        let kept = |account: u32, n: u32, text: &str| {
            watch_for(
                &home,
                &crew(),
                "crew-grpid",
                (account, n),
                &format!("<c{n}@x>"),
                format!("{}|c{n}", home.display()),
                wrote("yuki", text),
                None,
            )
        };
        kept(1, 6, "do A");
        kept(1, 7, "no, stop");
        kept(2, 5, "the drained one");
        walk_drained(&home, "crew-grpid", ["<c5@x>".to_string()], Vec::new());
        let m1 = InstanceKey::new("mia", "m1");
        let (_stop, _t) = crew_turn(&home, &m1, person("yuki"), "m1's");
        all_judged(&home);
        assert_eq!(*asked.lock().unwrap(), ["no, stop"]);
    }
}

/// **The watcher end to end** (#1296, step 3), through the real queue: a
/// person's message, the hook, the judge, the walk's stop and the next turn.
#[cfg(test)]
mod end_to_end {
    use super::*;
    use crate::hermetic::{address, Arrived, Install, Says};
    use std::time::Duration;
    use vilago_core::{EventKind, Timeline};

    const WITHIN: Duration = Duration::from_secs(60);

    /// **A message that replaces the ask stops the answer, and the next turn
    /// answers both**: Yuki asks for Thursday, and while his agent answers,
    /// writes "no, Friday". The judge says YES, so the turn is stopped: no
    /// reply, no notice, no failure recorded, nothing retried, and a
    /// `Stopped` line. The next walk answers once, told its last turn was
    /// stopped, with both messages in front of it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_message_that_replaces_the_ask_stops_the_answer_and_the_next_turn_answers_both() {
        let mut i = Install::new("watch-e2e", &[("yuki", &["we1"])]).await;
        let _judge = scripted::register(&i.home, |_, incoming| {
            if incoming.contains("Friday") {
                Verdict::Stop
            } else {
                Verdict::Keep
            }
        });
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let held = std::sync::atomic::AtomicBool::new(true);
        // Set as the first answer begins: `Says` records an ask only after
        // `on_ask` returns.
        let began = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let b = began.clone();
        let answers = Arc::new(Says::new("Friday it is").on_ask(move || {
            // **The first answer is held** until the test lets it go, so
            // Yuki's second message comes while it runs.
            if held.swap(false, std::sync::atomic::Ordering::SeqCst) {
                b.store(true, std::sync::atomic::Ordering::SeqCst);
                let _ = wait.lock().unwrap().recv_timeout(WITHIN);
            }
        }));
        let quiet = Arc::new(Says::new(""));
        let a = answers.clone();
        i.answer_with(move |_, phase| match phase {
            crate::turn_types::Phase::Answer => {
                a.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>
            }
            _ => quiet.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>,
        });
        let chat = i.one_to_one("yuki", "we1").await;
        let (inst, ctx) = i.agent("we1");
        let st = Arc::new(i.st.clone());
        let queues: crate::serve::Queues = Default::default();
        let lanes = crate::cli::Lanes::new();
        let queue = |arrived: Vec<Arrived>| {
            let (st, queues, lanes, ctx, inst) = (
                st.clone(),
                queues.clone(),
                lanes.clone(),
                ctx.clone(),
                inst.clone(),
            );
            let (home, accounts) = (i.home.clone(), i.accounts.clone());
            async move {
                let mut walks = Vec::new();
                for a in arrived.iter().filter(|a| a.account.is_some()) {
                    walks.push(
                        crate::serve::queue_for_the_room(
                            &home, &accounts, &st, &queues, &lanes, &ctx, &inst, a.chat_id,
                            a.msg_id,
                        )
                        .await,
                    );
                }
                walks
            }
        };
        i.says("yuki", chat, "book the room for Thursday").await;
        let first = queue(i.deliver().await).await;
        crate::hermetic::until_within(
            "the first answer to begin",
            Duration::from_millis(50),
            WITHIN,
            || {
                let b = began.load(std::sync::atomic::Ordering::SeqCst);
                async move {
                    if b {
                        Ok(())
                    } else {
                        Err("not yet".to_string())
                    }
                }
            },
        )
        .await;
        i.says("yuki", chat, "no, Friday").await;
        let second = queue(i.deliver().await).await;
        let conv = ConvId::direct(&address("we1"), &address("yuki"));
        let stopped = || {
            Timeline::open(&i.home, &conv)
                .unwrap()
                .read_all()
                .unwrap()
                .into_iter()
                .filter(|e| matches!(&e.kind, EventKind::Stopped { .. }))
                .collect::<Vec<_>>()
        };
        crate::hermetic::until_within(
            "the first answer stopped",
            Duration::from_millis(50),
            WITHIN,
            || {
                let n = stopped().len();
                async move {
                    if n == 1 {
                        Ok(())
                    } else {
                        Err(format!("{n} stopped"))
                    }
                }
            },
        )
        .await;
        go.send(()).unwrap();
        for w in first.into_iter().chain(second) {
            tokio::time::timeout(WITHIN, w)
                .await
                .expect("a walk finished")
                .expect("a walk didn't panic");
        }
        let events = Timeline::open(&i.home, &conv).unwrap().read_all().unwrap();
        let line = stopped();
        assert!(
            matches!(&line[0].kind, EventKind::Stopped { instance, by, .. }
                if instance == &inst.key() && by == "Yuki"),
            "{line:?}"
        );
        let outcomes: Vec<_> = events
            .iter()
            .filter_map(|e| match &e.kind {
                EventKind::TurnOutcome { ok, reply, .. } => Some((*ok, reply.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            outcomes,
            [(true, Some("Friday it is".to_string()))],
            "one answer, and no failure recorded"
        );
        // **Nothing retried**: the stopped ask and the next one. Bounded: the
        // held first ask is recorded once its thread wakes from `go`
        // (deploy's review of #1317, N8).
        crate::hermetic::until_within(
            "both asks recorded",
            Duration::from_millis(50),
            WITHIN,
            || {
                let n = answers.asks().len();
                async move {
                    if n >= 2 {
                        Ok(())
                    } else {
                        Err(format!("{n} asks"))
                    }
                }
            },
        )
        .await;
        let asked = answers.asks();
        assert_eq!(asked.len(), 2, "{asked:?}");
        // Recorded as each ends, so the held first one comes last.
        let next = asked
            .iter()
            .find(|a| a.message.contains("no, Friday"))
            .map(|a| format!("{a:?}"))
            .expect("the next turn was asked about Friday");
        assert!(
            next.contains("your last turn here was stopped: Yuki wrote again"),
            "the next turn wasn't told: {next}"
        );
        assert!(
            next.contains("Thursday") && next.contains("no, Friday"),
            "the next turn doesn't have both messages: {next}"
        );
        // **What Yuki saw**: one reply, and no notice.
        let _ = i.deliver().await;
        let seen: Vec<String> = i
            .texts("yuki", chat)
            .await
            .into_iter()
            .filter(|t| !t.is_empty())
            .collect();
        let replies: Vec<&String> = seen
            .iter()
            .filter(|t| t.as_str() != "book the room for Thursday" && t.as_str() != "no, Friday")
            .collect();
        assert_eq!(
            replies,
            ["Friday it is"],
            "a notice, or a second reply: {seen:?}"
        );
    }

    /// **Only a fresh message from a person of this install is judged**: not
    /// another key carrying Yuki's address, nor a stranger, nor Yuki in a
    /// group, nor what `on_message` refuses or answers itself -- a pasted key,
    /// an ask by name, a voice note whose caption is a key -- nor Yuki's own
    /// message handed back or resumed. Yuki's, fresh, stops the turn.
    #[tokio::test(flavor = "multi_thread")]
    async fn only_a_fresh_message_from_a_person_of_this_install_is_judged() {
        let mut i = Install::new("watch-fresh", &[("yuki", &["wf1"])]).await;
        i.add_other_key_for("yuki").await;
        i.add_stranger("ann").await;
        let asked = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = asked.clone();
        let _judge = scripted::register(&i.home, move |_, incoming| {
            seen.lock().unwrap().push(incoming.to_string());
            Verdict::Stop
        });
        let (inst, ctx) = i.agent("wf1");
        let conv = ConvId::direct(&address("wf1"), &address("yuki"));
        let (stop, _turn) = crate::stops::register(
            &i.home,
            &conv,
            &inst.key(),
            &crate::turn_types::Phase::Answer,
            Some(Answering {
                excerpt: "book the room for Thursday".into(),
                asker: Some(By::Person(inst.key().human.clone())),
            }),
        )
        .unwrap();
        let key = StopKey::for_answer(&i.home, &conv, &inst.key());
        // **A voice note's caption** (deploy's approval of #1317, 2): its
        // transcript would be judged, its text is a key.
        let spoken = |a: Arrived, words: &'static str| {
            let (home, st, ctx, inst) = (i.home.clone(), i.st.clone(), ctx.clone(), inst.clone());
            async move {
                on_arrival(
                    &home,
                    &st,
                    &ctx,
                    &inst,
                    a.chat_id,
                    a.msg_id,
                    Some(words),
                    "l",
                    Provenance::Fresh,
                )
                .await;
            }
        };
        let hook = |a: Arrived, came: Provenance| {
            let (home, st, ctx, inst) = (i.home.clone(), i.st.clone(), ctx.clone(), inst.clone());
            async move {
                on_arrival(
                    &home, &st, &ctx, &inst, a.chat_id, a.msg_id, None, "l", came,
                )
                .await;
            }
        };
        let to_wf1 = |arrived: Vec<Arrived>| {
            arrived
                .into_iter()
                .find(|a| a.account == Some(inst.account))
                .expect("it reached wf1")
        };
        for who in ["yuki-other", "ann"] {
            let chat = i.one_to_one(who, "wf1").await;
            i.says(who, chat, &format!("{who}: stop")).await;
            hook(to_wf1(i.deliver().await), Provenance::Fresh).await;
        }
        // **Yuki in a group** (deploy's review of #1317, N7): `direct_conv`
        // would name his one-to-one from his key, so it's the group's own
        // room that keeps this from stopping his one-to-one turn: from step
        // 4 it is judged against the group's turns, and none is in flight.
        let group = i.group("yuki", "crew", &["wf1"]).await;
        let _ = i.deliver().await;
        i.says("yuki", group, "group: stop").await;
        hook(to_wf1(i.deliver().await), Provenance::Fresh).await;
        let chat = i.one_to_one("yuki", "wf1").await;
        // **What `on_message` refuses or answers itself** (B1): a pasted key,
        // which must reach no provider, and the Agent Config ask.
        for no_turn in [
            "here it is: `sk-or-v1-0123456789abcdef0123456789abcdef`.",
            crate::agentcard::ASK,
        ] {
            i.says("yuki", chat, no_turn).await;
            hook(to_wf1(i.deliver().await), Provenance::Fresh).await;
        }
        i.says(
            "yuki",
            chat,
            "here it is: `sk-or-v1-0123456789abcdef0123456789abcdef`.",
        )
        .await;
        spoken(to_wf1(i.deliver().await), "transcript: stop").await;
        i.says("yuki", chat, "yuki: stop").await;
        let yukis = to_wf1(i.deliver().await);
        for old in [Provenance::Again, Provenance::Resumed] {
            hook(yukis.clone(), old).await;
        }
        let until = std::time::Instant::now() + Duration::from_secs(20);
        while watch(key.home()).judging.contains_key(&key) {
            assert!(std::time::Instant::now() < until);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            asked.lock().unwrap().is_empty(),
            "{:?}",
            asked.lock().unwrap()
        );
        assert!(!stop.is_stopped());
        hook(yukis, Provenance::Fresh).await;
        let until = std::time::Instant::now() + Duration::from_secs(20);
        while !stop.is_stopped() {
            assert!(
                std::time::Instant::now() < until,
                "Yuki's fresh message didn't stop it"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(*asked.lock().unwrap(), ["yuki: stop"]);
    }

    /// **A test runtime that acts, then is held**: its first ask calls
    /// `calls` through the turn's tools and waits for the test; every later
    /// ask answers "Friday it is".
    struct ActsThenWaits {
        calls: Vec<(String, serde_json::Value)>,
        results: Mutex<Vec<String>>,
        began: Arc<std::sync::atomic::AtomicBool>,
        wait: Mutex<std::sync::mpsc::Receiver<()>>,
        first: std::sync::atomic::AtomicBool,
        asked: Mutex<Vec<String>>,
    }

    impl vilago_core::Runtime for ActsThenWaits {
        fn name(&self) -> &str {
            "acts then waits"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> anyhow::Result<vilago_core::Answer> {
            use std::sync::atomic::Ordering::SeqCst;
            self.asked.lock().unwrap().push(ask.message.to_string());
            let reply = if self.first.swap(false, SeqCst) {
                for (name, args) in &self.calls {
                    let said = ask.tools.call(name, args).text;
                    self.results.lock().unwrap().push(format!("{name}: {said}"));
                }
                self.began.store(true, SeqCst);
                let _ = self.wait.lock().unwrap().recv_timeout(WITHIN);
                "Thursday it is"
            } else {
                "Friday it is"
            };
            Ok(vilago_core::Answer {
                text: reply.into(),
                added: vec![
                    vilago_core::history::Entry::user(ask.message),
                    vilago_core::history::Entry::assistant(reply),
                ],
                handle: None,
                usage: None,
                tool_calls: 0,
            })
        }
    }

    /// **What a stopped turn did stays, and the next turn is told it by
    /// name** (#1296, step 6; Yuki's answer to question 1: leave them, and list
    /// them). The first answer takes on a row, queues a file and another for
    /// review (deploy's second review of #1320, N4), asks to call Yuki, asks to
    /// change its persona and for a group, and is held; Yuki's "no, Friday"
    /// stops it. Its `Stopped` line names all six, and not a row the same
    /// agent made in another room meanwhile (deploy's review of #1320, H1). Nothing is withdrawn: the row is there and not cancelled, and the
    /// file is still in the outbox. The next turn is told what stayed.
    #[tokio::test(flavor = "multi_thread")]
    async fn what_a_stopped_turn_left_stays_and_is_named() {
        use std::sync::atomic::Ordering::SeqCst;
        let mut i = Install::new("watch-left", &[("yuki", &["wl1"])]).await;
        let _judge = scripted::register(&i.home, |_, incoming| {
            if incoming.contains("Friday") {
                Verdict::Stop
            } else {
                Verdict::Keep
            }
        });
        let (inst, ctx) = i.agent("wl1");
        let workspace = crate::state::instance_dir(&i.home, &inst.key()).join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("plan.txt"), "a plan").unwrap();
        std::fs::write(workspace.join("notes.md"), "# notes\n").unwrap();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let began = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let acts = Arc::new(ActsThenWaits {
            calls: vec![
                (
                    "take_on".into(),
                    serde_json::json!({"title": "book the room", "pointer": "room booking"}),
                ),
                ("send_file".into(), serde_json::json!({"path": "plan.txt"})),
                (
                    "send_for_review".into(),
                    serde_json::json!({"path": "notes.md"}),
                ),
                (
                    "call_person".into(),
                    serde_json::json!({"about": "the room", "brief": "about the room"}),
                ),
                (
                    "create_group".into(),
                    serde_json::json!({"name": "Room crew", "people": [], "agents": [], "message": "the room"}),
                ),
            ],
            results: Mutex::new(Vec::new()),
            began: began.clone(),
            wait: Mutex::new(wait),
            first: std::sync::atomic::AtomicBool::new(true),
            asked: Mutex::new(Vec::new()),
        });
        let quiet = Arc::new(Says::new(""));
        let a = acts.clone();
        i.answer_with(move |_, phase| match phase {
            crate::turn_types::Phase::Answer => {
                a.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>
            }
            _ => quiet.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>,
        });
        let chat = i.one_to_one("yuki", "wl1").await;
        let st = Arc::new(i.st.clone());
        let queues: crate::serve::Queues = Default::default();
        let lanes = crate::cli::Lanes::new();
        let queue = |arrived: Vec<Arrived>| {
            let (st, queues, lanes, ctx, inst) = (
                st.clone(),
                queues.clone(),
                lanes.clone(),
                ctx.clone(),
                inst.clone(),
            );
            let (home, accounts) = (i.home.clone(), i.accounts.clone());
            async move {
                let mut walks = Vec::new();
                for a in arrived.iter().filter(|a| a.account.is_some()) {
                    walks.push(
                        crate::serve::queue_for_the_room(
                            &home, &accounts, &st, &queues, &lanes, &ctx, &inst, a.chat_id,
                            a.msg_id,
                        )
                        .await,
                    );
                }
                walks
            }
        };
        i.says("yuki", chat, "book the room for Thursday").await;
        let first = queue(i.deliver().await).await;
        crate::hermetic::until_within(
            "the first answer to act",
            Duration::from_millis(50),
            WITHIN,
            || {
                let b = began.load(SeqCst);
                async move {
                    if b {
                        Ok(())
                    } else {
                        Err("not yet".to_string())
                    }
                }
            },
        )
        .await;
        // **A row the same agent makes elsewhere while it's held** (deploy's
        // review of #1320, H1): not this turn's, so not listed.
        vilago_core::Tasks::open(&i.home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: ConvId("another-room".into()),
                by: Some(vilago_core::Party::Agent {
                    instance: inst.key(),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("not this turn's").unwrap(),
                to: vilago_core::Party::Agent {
                    instance: inst.key(),
                },
                ..Default::default()
            })
            .unwrap();
        i.says("yuki", chat, "no, Friday").await;
        let second = queue(i.deliver().await).await;
        let conv = ConvId::direct(&address("wl1"), &address("yuki"));
        let left = || {
            Timeline::open(&i.home, &conv)
                .unwrap()
                .read_all()
                .unwrap()
                .into_iter()
                .find_map(|e| match e.kind {
                    EventKind::Stopped { left, .. } => Some(left),
                    _ => None,
                })
        };
        crate::hermetic::until_within(
            "the first answer stopped",
            Duration::from_millis(50),
            WITHIN,
            || {
                let l = left();
                async move { l.ok_or_else(|| "no Stopped line".to_string()) }
            },
        )
        .await;
        go.send(()).unwrap();
        for w in first.into_iter().chain(second) {
            tokio::time::timeout(WITHIN, w)
                .await
                .expect("a walk finished")
                .expect("a walk didn't panic");
        }
        let left = left().unwrap();
        let tools = acts.results.lock().unwrap().clone();
        assert!(
            left.rows.len() == 1 && left.rows[0].starts_with("book the room (t"),
            "{left:?} {tools:?}"
        );
        assert_eq!(
            left.files,
            ["plan.txt", "notes.md, for review"],
            "{tools:?}"
        );
        assert_eq!(left.calls, ["Yuki"], "{tools:?}");
        // **Nothing it asked of its own person waits** (#2037): a change to
        // itself, a new agent, an invite and the operator's installs are made
        // as they are asked for, so none is left asking.
        assert!(left.asks.is_empty(), "{left:?} {tools:?}");
        assert_eq!(left.groups, ["Room crew"], "{tools:?}");
        // **Nothing withdrawn**: the row is there, not cancelled, and the
        // file is still in the outbox.
        let swept = vilago_core::Tasks::open(&i.home)
            .unwrap()
            .sweep(vilago_core::Sweep::Stopped)
            .unwrap();
        let row = swept
            .rows
            .iter()
            .find(|r| r.title.as_deref() == Some("book the room"))
            .expect("the row is there");
        assert_ne!(
            row.state,
            vilago_core::State::Cancelled,
            "the row was cancelled"
        );
        let queued = vilago_core::Outbox::open(&i.home)
            .unwrap()
            .sent_after(0, &inst.key().agent, &conv)
            .unwrap();
        assert_eq!(queued, ["plan.txt"], "the file was withdrawn");
        // **The next turn is told** what stayed.
        crate::hermetic::until_within(
            "the next turn asked",
            Duration::from_millis(50),
            WITHIN,
            || {
                let n = acts.asked.lock().unwrap().len();
                async move {
                    if n >= 2 {
                        Ok(())
                    } else {
                        Err(format!("{n} asks"))
                    }
                }
            },
        )
        .await;
        let next = acts.asked.lock().unwrap()[1].clone();
        for named in [
            "it raised or claimed book the room (t",
            "it queued plan.txt, notes.md, for review",
            "it asked to call Yuki",
            "it asked for the group Room crew",
        ] {
            assert!(next.contains(named), "{named} not told: {next}");
        }
    }

    // **Groups, end to end** (#1296, step 4).

    type Rt = Arc<dyn vilago_core::Runtime + Send + Sync>;

    fn phase_name(p: &crate::turn_types::Phase) -> &'static str {
        use crate::turn_types::Phase;
        match p {
            Phase::Triage { .. } => "triage",
            Phase::Answer => "answer",
            Phase::Rows => "rows",
            Phase::Work { .. } => "work",
            _ => "other",
        }
    }

    /// **Who says what in a group walk**, by agent and phase: a `Says` each,
    /// so a test reads who was asked what. Anything not set says nothing,
    /// which triage takes as taking the turn and an answer as a pass.
    #[derive(Clone, Default)]
    struct Cast(Arc<Mutex<Lines>>);

    /// Each agent's `Says` for each phase.
    type Lines = BTreeMap<(String, &'static str), Arc<Says>>;

    impl Cast {
        fn set(&self, agent: &str, phase: &'static str, says: Says) {
            self.0
                .lock()
                .unwrap()
                .insert((agent.to_string(), phase), Arc::new(says));
        }

        fn says(&self, agent: &str, phase: &'static str) -> Arc<Says> {
            self.0
                .lock()
                .unwrap()
                .entry((agent.to_string(), phase))
                .or_insert_with(|| Arc::new(Says::new("")))
                .clone()
        }

        fn runtime(&self, agent: &str, phase: &crate::turn_types::Phase) -> Rt {
            self.says(agent, phase_name(phase))
        }

        fn asked(&self, agent: &str, phase: &'static str) -> usize {
            self.says(agent, phase).asks().len()
        }
    }

    /// **An answer held until `go`**, the first time it is asked, and set as
    /// it begins.
    fn held(
        reply: &str,
    ) -> (
        Says,
        Arc<std::sync::atomic::AtomicBool>,
        std::sync::mpsc::Sender<()>,
    ) {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let once = AtomicBool::new(true);
        let began = Arc::new(AtomicBool::new(false));
        let b = began.clone();
        let says = Says::new(reply).on_ask(move || {
            if once.swap(false, SeqCst) {
                b.store(true, SeqCst);
                let _ = wait.lock().unwrap().recv_timeout(WITHIN);
            }
        });
        (says, began, go)
    }

    async fn until_set(what: &str, flag: &std::sync::atomic::AtomicBool) {
        crate::hermetic::until_within(what, Duration::from_millis(50), WITHIN, || {
            let b = flag.load(std::sync::atomic::Ordering::SeqCst);
            async move {
                if b {
                    Ok(())
                } else {
                    Err("not yet".to_string())
                }
            }
        })
        .await;
    }

    /// **Until no judge runs in `home`**, bounded.
    async fn settled(home: &Path) {
        crate::hermetic::until_within("the judges", Duration::from_millis(20), WITHIN, || {
            let busy = watch(home).judging.keys().any(|k| k.home() == home);
            async move {
                if busy {
                    Err("judging".to_string())
                } else {
                    Ok(())
                }
            }
        })
        .await;
    }

    /// The instance on `account`.
    fn inst_on(i: &Install, account: u32) -> vilago_core::Instance {
        i.st.registry
            .instances
            .iter()
            .find(|x| x.account == account)
            .expect("an agent account")
            .clone()
    }

    /// **Each agent's copy queued for its room**, as the event loop queues
    /// them: the walk the first starts, and the rest finding nothing.
    async fn queue_copies(
        i: &Install,
        st: &Arc<crate::state::State>,
        queues: &crate::serve::Queues,
        lanes: &crate::cli::Lanes,
        arrived: &[Arrived],
    ) -> Vec<tokio::task::JoinHandle<()>> {
        let mut walks = Vec::new();
        for a in arrived {
            let Some(account) = a.account else { continue };
            let inst = inst_on(i, account);
            let ctx = i.accounts[&account].clone();
            walks.push(
                crate::serve::queue_for_the_room(
                    &i.home,
                    &i.accounts,
                    st,
                    queues,
                    lanes,
                    &ctx,
                    &inst,
                    a.chat_id,
                    a.msg_id,
                )
                .await,
            );
        }
        walks
    }

    /// **Each agent's copy of a message through the hook**, as `queue_with`
    /// runs it, and no walk: a stop's message, whose own walk isn't what the
    /// test is about.
    async fn hook_copies(i: &Install, arrived: &[Arrived]) {
        for a in arrived {
            let Some(account) = a.account else { continue };
            let inst = inst_on(i, account);
            let ctx = i.accounts[&account].clone();
            let grpid = crate::dc::chat(&ctx, a.chat_id)
                .await
                .expect("its chat")
                .grpid;
            let lane = crate::rooms::lane_key_for(&grpid, account, a.chat_id);
            on_arrival(
                &i.home,
                &i.st,
                &ctx,
                &inst,
                a.chat_id,
                a.msg_id,
                None,
                &lane,
                Provenance::Fresh,
            )
            .await;
        }
    }

    async fn grpid_of(i: &Install, group: crate::dc::ChatId) -> String {
        crate::dc::Chat::load_from_db(i.person("yuki"), group)
            .await
            .expect("Yuki's group")
            .grpid
    }

    /// **`ctx`'s chat for the group `grpid`**, accepted: a person added by
    /// somebody else has it as a contact request until they do.
    async fn their_copy(ctx: &crate::dc::Context, grpid: &str) -> crate::dc::ChatId {
        let chat = crate::rooms::find_by_grpid(ctx, grpid)
            .await
            .expect("a lookup")
            .expect("in the group");
        chat.accept(ctx).await.expect("accepted");
        chat
    }

    /// The `Stopped` lines in `conv`: whose turn, and who stopped it.
    fn stopped_in(home: &Path, conv: &ConvId) -> Vec<(InstanceKey, String)> {
        Timeline::open(home, conv)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.kind {
                EventKind::Stopped { instance, by, .. } => Some((instance, by)),
                _ => None,
            })
            .collect()
    }

    async fn until_stopped(home: &Path, conv: &ConvId) {
        crate::hermetic::until_within("a turn stopped", Duration::from_millis(50), WITHIN, || {
            let n = stopped_in(home, conv).len();
            async move {
                if n > 0 {
                    Ok(())
                } else {
                    Err("none stopped".to_string())
                }
            }
        })
        .await;
    }

    /// Each turn outcome in `conv`: whose, whether ok, and its reply.
    fn outcomes_in(home: &Path, conv: &ConvId) -> Vec<(String, bool, Option<String>)> {
        Timeline::open(home, conv)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.kind {
                EventKind::TurnOutcome {
                    instance,
                    ok,
                    reply,
                    ..
                } => Some((instance.agent.0, ok, reply)),
                _ => None,
            })
            .collect()
    }

    /// **What the agents said in `group`, as Yuki sees it**: everything but
    /// the people's own words. `said` must be among it, and nothing may name
    /// `stopped`, the agent whose turn was stopped: no reply of its, and no
    /// notice saying it couldn't answer.
    async fn no_notice_for(
        i: &Install,
        group: crate::dc::ChatId,
        people: &[&str],
        said: Option<&str>,
        stopped: &[&str],
    ) {
        let _ = i.deliver().await;
        let theirs: Vec<String> = i
            .texts("yuki", group)
            .await
            .into_iter()
            .filter(|t| !t.is_empty() && !people.contains(&t.as_str()))
            .collect();
        if let Some(said) = said {
            assert!(
                theirs.iter().any(|t| t == said),
                "{said} not said: {theirs:?}"
            );
        }
        for agent in stopped {
            assert!(
                !theirs.iter().any(|t| t.to_lowercase().contains(agent)),
                "a notice, or {agent}'s reply: {theirs:?}"
            );
        }
    }

    /// **`agent`'s answer in the group `grpid`, @-naming `named`**, sent
    /// from its account and recorded as an answer, as its walk records one.
    async fn agent_answers(i: &Install, agent: &str, grpid: &str, text: &str, named: &str) {
        let ctx = i.agent(agent).1;
        let chat = their_copy(&ctx, grpid).await;
        let id = crate::dc::send_text_ungated(&ctx, chat, text.into())
            .await
            .expect("sent");
        let mid = crate::dc::Message::load_from_db(&ctx, id)
            .await
            .expect("its message")
            .rfc724_mid()
            .to_string();
        crate::answers::answers(&i.home)
            .update(|a| a.record(mid, vec![vilago_core::AgentId(named.into())]))
            .expect("recorded");
    }

    async fn until_stopped_n(home: &Path, conv: &ConvId, n: usize) {
        crate::hermetic::until_within(
            "the turns stopped",
            Duration::from_millis(50),
            WITHIN,
            || {
                let got = stopped_in(home, conv).len();
                async move {
                    if got >= n {
                        Ok(())
                    } else {
                        Err(format!("{got} stopped"))
                    }
                }
            },
        )
        .await;
    }

    /// **An agent's long answer is judged by its whole text** (deploy's
    /// review of #1326, N3): gl1's recorded answer goes out as a file under
    /// its lead line, as a long reply does, and the judge is given the file's
    /// text, against the turn answering gl1.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agents_long_answer_is_judged_by_its_whole_text() {
        let i = Install::new("watch-g-long", &[("yuki", &["gl1", "gl2"])]).await;
        let asked: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let _judge = scripted::register(&i.home, move |_, incoming| {
            seen.lock().unwrap().push(incoming.to_string());
            Verdict::Keep
        });
        let group = i.group("yuki", "crew", &["gl1", "gl2"]).await;
        i.says("yuki", group, "hello").await;
        let _ = i.deliver().await;
        let grpid = grpid_of(&i, group).await;
        let crew = ConvId(grpid.clone());
        let (gl1, gl2) = (i.agent("gl1").0.key(), i.agent("gl2").0.key());
        let _turn = crate::stops::register(
            &i.home,
            &crew,
            &gl2,
            &crate::turn_types::Phase::Answer,
            Some(Answering {
                excerpt: "gl2's".into(),
                asker: Some(By::Agent(gl1)),
            }),
        )
        .unwrap();
        let whole = "@gl2 the whole plan, at length, and at its end: stop the old one";
        let lead =
            "@gl2 the whole plan\n\n[the rest is in gl1-1.md, attached and in this room's folder]";
        let ctx = i.agent("gl1").1;
        let chat = their_copy(&ctx, &grpid).await;
        let mut m = crate::dc::Message::new(crate::dc::Viewtype::File);
        m.set_text(lead.to_string());
        m.set_file_from_bytes(&ctx, "gl1-1.md", whole.as_bytes(), None)
            .expect("the file set");
        let id = crate::dc::send(&ctx, chat, &mut m).await.expect("sent");
        let mid = crate::dc::Message::load_from_db(&ctx, id)
            .await
            .expect("its message")
            .rfc724_mid()
            .to_string();
        crate::answers::answers(&i.home)
            .update(|a| a.record(mid, vec![vilago_core::AgentId("gl2".into())]))
            .expect("recorded");
        hook_copies(&i, &i.deliver().await).await;
        settled(&i.home).await;
        assert_eq!(*asked.lock().unwrap(), [whole]);
    }

    /// **A turn answering an agent's @-naming answer is entered from it, and
    /// that agent's next answer stops it** (step 4; Yuki, question 8, (a);
    /// deploy's review of #1326, its first test gap). ga1's recorded answer
    /// names ga2 and drives a walk through the real queue. ga2's answer turn
    /// is entered with ga1 as whom it answers and ga1's words as its ask, from
    /// the recorded tail. ga1's next recorded answer stops it.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_answer_to_an_agent_is_entered_from_its_message_and_that_agent_stops_it() {
        let mut i = Install::new("watch-g-agent", &[("yuki", &["ga1", "ga2"])]).await;
        let _judge = scripted::register(&i.home, |_, incoming| {
            if incoming.contains("stop") {
                Verdict::Stop
            } else {
                Verdict::Keep
            }
        });
        let cast = Cast::default();
        let (answer, began, go) = held("ga2's answer");
        cast.set("ga2", "answer", answer);
        let c = cast.clone();
        i.answer_with(move |k, phase| c.runtime(&k.agent.0, phase));
        let group = i.group("yuki", "crew", &["ga1", "ga2"]).await;
        i.says("yuki", group, "hello").await;
        let _ = i.deliver().await;
        let grpid = grpid_of(&i, group).await;
        let crew = ConvId(grpid.clone());
        let st = Arc::new(i.st.clone());
        let (queues, lanes) = (crate::serve::Queues::default(), crate::cli::Lanes::new());
        let asked = "@ga2 what's the room's number?";
        agent_answers(&i, "ga1", &grpid, asked, "ga2").await;
        let walks = queue_copies(&i, &st, &queues, &lanes, &i.deliver().await).await;
        until_set("ga2's answer to begin", &began).await;
        let (ga1, ga2) = (i.agent("ga1").0.key(), i.agent("ga2").0.key());
        let entered = crate::stops::answering_in(&i.home, &crew);
        assert!(
            entered.iter().any(|(k, _, a)| k.instance() == &ga2
                && a.asker == Some(By::Agent(ga1.clone()))
                && a.excerpt == asked),
            "not entered from ga1's answer: {entered:?}"
        );
        agent_answers(&i, "ga1", &grpid, "@ga2 stop, I found it", "ga2").await;
        hook_copies(&i, &i.deliver().await).await;
        until_stopped(&i.home, &crew).await;
        go.send(()).unwrap();
        for w in walks {
            tokio::time::timeout(WITHIN, w)
                .await
                .expect("the walk finished")
                .expect("the walk didn't panic");
        }
        let stopped: Vec<InstanceKey> = stopped_in(&i.home, &crew)
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(stopped, [ga2]);
    }

    /// **In a group, only a person of this install, or one of its agents by
    /// a recorded answer, is judged, and each message once** (step 4; Yuki,
    /// questions 2, 3 and 8, (a)). In the crew, Mia's gm2 answers Yuki's gh2's
    /// @-naming answer, and gh1 answers the envoy ge1's.
    /// - Mia's message is judged against her agent's turn, once, whichever of
    ///   the agents' copies come;
    /// - a stranger's isn't;
    /// - gh2's recorded answer is judged against the turn answering it, not
    ///   gh1's;
    /// - gh2's message that isn't a recorded answer, as a harness notice from
    ///   its account isn't, never is;
    /// - nor is the envoy's recorded answer, even against the turn answering
    ///   it: an envoy speaks for visitors.
    #[tokio::test(flavor = "multi_thread")]
    async fn in_a_group_a_person_or_a_recorded_answer_is_judged_and_once() {
        let mut i = Install::new(
            "watch-g-hook",
            &[("yuki", &["gh1", "gh2", "ge1"]), ("mia", &["gm2"])],
        )
        .await;
        i.add_stranger("ann").await;
        let asked: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let _judge = scripted::register(&i.home, move |turn, incoming| {
            seen.lock().unwrap().push(format!("{turn}: {incoming}"));
            Verdict::Keep
        });
        let group = i
            .group("yuki", "crew", &["mia", "gh1", "gh2", "ge1", "gm2", "ann"])
            .await;
        i.says("yuki", group, "hello").await;
        let _ = i.deliver().await;
        let grpid = grpid_of(&i, group).await;
        let crew = ConvId(grpid.clone());
        let key = |n: &str| i.agent(n).0.key();
        let _a = crate::stops::register(
            &i.home,
            &crew,
            &key("gm2"),
            &crate::turn_types::Phase::Answer,
            Some(Answering {
                excerpt: "gm2's".into(),
                asker: Some(By::Agent(key("gh2"))),
            }),
        )
        .unwrap();
        let _b = crate::stops::register(
            &i.home,
            &crew,
            &key("gh1"),
            &crate::turn_types::Phase::Answer,
            Some(Answering {
                excerpt: "gh1's".into(),
                asker: Some(By::Agent(key("ge1"))),
            }),
        )
        .unwrap();
        let envoy = key("ge1");
        i.st.registry
            .set_instance_kind(&envoy, vilago_core::AgentKind::Envoy);
        let agent_says = |agent: &'static str, text: &'static str, recorded: bool| {
            let (ctx, home, grpid) = (i.agent(agent).1, i.home.clone(), grpid.clone());
            async move {
                let chat = their_copy(&ctx, &grpid).await;
                let id = crate::dc::send_text_ungated(&ctx, chat, text.into())
                    .await
                    .expect("sent");
                if recorded {
                    let mid = crate::dc::Message::load_from_db(&ctx, id)
                        .await
                        .expect("its message")
                        .rfc724_mid()
                        .to_string();
                    crate::answers::answers(&home)
                        .update(|a| a.record(mid, vec![vilago_core::AgentId("gm2".into())]))
                        .expect("recorded");
                }
            }
        };
        let mias = their_copy(i.person("mia"), &grpid).await;
        i.says("mia", mias, "mia: stop").await;
        hook_copies(&i, &i.deliver().await).await;
        settled(&i.home).await;
        let anns = their_copy(i.person("ann"), &grpid).await;
        i.says("ann", anns, "ann: stop").await;
        hook_copies(&i, &i.deliver().await).await;
        agent_says("gh2", "@gm2 gh2: stop", true).await;
        hook_copies(&i, &i.deliver().await).await;
        settled(&i.home).await;
        agent_says("gh2", "gh2: a notice", false).await;
        hook_copies(&i, &i.deliver().await).await;
        agent_says("ge1", "@gm2 ge1: stop", true).await;
        hook_copies(&i, &i.deliver().await).await;
        settled(&i.home).await;
        assert_eq!(
            *asked.lock().unwrap(),
            ["gm2's: mia: stop", "gm2's: @gm2 gh2: stop"]
        );
    }

    /// **Mia's word stops only her agent's answer, and the walk goes on**
    /// (step 4): Yuki asks gm1, Mia's agent, then gj1, his own. While gm1
    /// answers, Mia writes "stop": as gm1's own person, not whom it answers.
    /// gm1 stops, with no notice, no failure and no rows; gj1 is still
    /// offered, answers, and raises the rows.
    #[tokio::test(flavor = "multi_thread")]
    async fn mias_word_stops_only_her_agents_answer_and_the_walk_goes_on() {
        let mut i = Install::new("watch-g-own", &[("yuki", &["gj1"]), ("mia", &["gm1"])]).await;
        let _judge = scripted::register(&i.home, |_, incoming| {
            if incoming.starts_with("stop") {
                Verdict::Stop
            } else {
                Verdict::Keep
            }
        });
        let cast = Cast::default();
        let (answer, began, go) = held("gm1's answer");
        cast.set("gm1", "answer", answer);
        cast.set("gj1", "answer", Says::new("Thursday it is"));
        let c = cast.clone();
        i.answer_with(move |k, phase| c.runtime(&k.agent.0, phase));
        let group = i.group("yuki", "crew", &["mia", "gj1", "gm1"]).await;
        let st = Arc::new(i.st.clone());
        let (queues, lanes) = (crate::serve::Queues::default(), crate::cli::Lanes::new());
        let asked = "@gm1 @gj1 book the room for Thursday";
        i.says("yuki", group, asked).await;
        let walks = queue_copies(&i, &st, &queues, &lanes, &i.deliver().await).await;
        until_set("gm1's answer to begin", &began).await;
        let grpid = grpid_of(&i, group).await;
        let crew = ConvId(grpid.clone());
        let mias = their_copy(i.person("mia"), &grpid).await;
        i.says("mia", mias, "stop, not Thursday").await;
        hook_copies(&i, &i.deliver().await).await;
        until_stopped(&i.home, &crew).await;
        go.send(()).unwrap();
        for w in walks {
            tokio::time::timeout(WITHIN, w)
                .await
                .expect("the walk finished")
                .expect("the walk didn't panic");
        }
        assert_eq!(
            stopped_in(&i.home, &crew),
            [(i.agent("gm1").0.key(), "Mia".to_string())]
        );
        assert_eq!(
            outcomes_in(&i.home, &crew),
            [("gj1".to_string(), true, Some("Thursday it is".to_string()))],
            "gj1 answered, and no failure recorded"
        );
        assert_eq!(cast.asked("gj1", "rows"), 1, "gj1 raised the rows");
        assert_eq!(cast.asked("gm1", "rows"), 0, "the stopped turn raised rows");
        no_notice_for(
            &i,
            group,
            &[asked, "stop, not Thursday"],
            Some("Thursday it is"),
            &["gm1"],
        )
        .await;
    }

    /// **Yuki's word ends the walk** (step 4): Yuki asks gk1, gk2, Mia's gn1
    /// and gk3. gk1 answers and takes a row on, and gk2 answers too. While
    /// gn1 answers, Yuki writes "stop", as whom it answers: gn1 stops, with no
    /// notice, and the walk ends there. gk3 isn't offered, the round isn't
    /// marked closed, and gk1's work, which the walk started, carries on.
    #[tokio::test(flavor = "multi_thread")]
    async fn yukis_word_ends_the_walk_and_what_it_started_carries_on() {
        let mut i = Install::new(
            "watch-g-asker",
            &[("yuki", &["gk1", "gk2", "gk3"]), ("mia", &["gn1"])],
        )
        .await;
        let _judge = scripted::register(&i.home, |_, incoming| {
            if incoming.starts_with("stop") {
                Verdict::Stop
            } else {
                Verdict::Keep
            }
        });
        let cast = Cast::default();
        let (answer, began, go) = held("gn1's answer");
        cast.set("gn1", "answer", answer);
        cast.set(
            "gk1",
            "answer",
            Says::new("On it").calling(
                "take_on",
                serde_json::json!({"title": "book the room", "pointer": "room booking"}),
            ),
        );
        cast.set("gk2", "answer", Says::new("Me too"));
        let c = cast.clone();
        i.answer_with(move |k, phase| c.runtime(&k.agent.0, phase));
        let group = i
            .group("yuki", "crew", &["mia", "gk1", "gk2", "gk3", "gn1"])
            .await;
        let st = Arc::new(i.st.clone());
        let (queues, lanes) = (crate::serve::Queues::default(), crate::cli::Lanes::new());
        let asked = "@gk1 @gk2 @gn1 @gk3 book the room for Thursday";
        i.says("yuki", group, asked).await;
        let walks = queue_copies(&i, &st, &queues, &lanes, &i.deliver().await).await;
        until_set("gn1's answer to begin", &began).await;
        let grpid = grpid_of(&i, group).await;
        let crew = ConvId(grpid.clone());
        i.says("yuki", group, "stop, Friday instead").await;
        hook_copies(&i, &i.deliver().await).await;
        until_stopped(&i.home, &crew).await;
        go.send(()).unwrap();
        for w in walks {
            tokio::time::timeout(WITHIN, w)
                .await
                .expect("the walk finished")
                .expect("the walk didn't panic");
        }
        assert_eq!(
            stopped_in(&i.home, &crew),
            [(i.agent("gn1").0.key(), "Yuki".to_string())]
        );
        assert_eq!(
            (cast.asked("gk3", "triage"), cast.asked("gk3", "answer")),
            (0, 0),
            "gk3 was offered after the stop"
        );
        let closed = Timeline::open(&i.home, &crew)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .any(|e| matches!(&e.kind, EventKind::Decision { what, .. } if what == "the round is closed"));
        assert!(
            !closed,
            "the round was marked closed after its asker wrote again"
        );
        crate::hermetic::until_within("gk1's work", Duration::from_millis(50), WITHIN, || {
            let n = cast.asked("gk1", "work");
            async move {
                if n > 0 {
                    Ok(())
                } else {
                    Err("not yet".to_string())
                }
            }
        })
        .await;
        no_notice_for(
            &i,
            group,
            &[asked, "stop, Friday instead"],
            Some("On it"),
            &["gn1"],
        )
        .await;
    }

    /// **The chorus, with members stopped by `stopper`** (step 4): Yuki asks
    /// gc1, Mia's gd1 and gc2 for a joke each. gc1's triage hands the round
    /// to the chorus, and gc1 itself passes, so the chorus raises the rows.
    /// gd1, in the chorus, is held, and gc2 too when `both`; `stopper` writes
    /// "stop" while they run. Otherwise gc2 answers. What happened, by phase.
    async fn a_chorus_stopped_by(tag: &str, stopper: &str, both: bool) -> (Install, Cast, ConvId) {
        let mut i = Install::new(tag, &[("yuki", &["gc1", "gc2"]), ("mia", &["gd1"])]).await;
        let _judge = scripted::register(&i.home, |_, incoming| {
            if incoming.starts_with("stop") {
                Verdict::Stop
            } else {
                Verdict::Keep
            }
        });
        let cast = Cast::default();
        cast.set("gc1", "triage", Says::new("EVERYONE, a joke each"));
        let (answer, began, go) = held("gd1's joke");
        cast.set("gd1", "answer", answer);
        let (second, began_too, go_too) = held("gc2's joke");
        if both {
            cast.set("gc2", "answer", second);
        } else {
            cast.set("gc2", "answer", Says::new("gc2's joke"));
            let _ = go_too.send(());
            began_too.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        let c = cast.clone();
        i.answer_with(move |k, phase| c.runtime(&k.agent.0, phase));
        let group = i.group("yuki", "crew", &["mia", "gc1", "gd1", "gc2"]).await;
        let st = Arc::new(i.st.clone());
        let (queues, lanes) = (crate::serve::Queues::default(), crate::cli::Lanes::new());
        let asked = "@gc1 @gd1 @gc2 a joke each, please";
        i.says("yuki", group, asked).await;
        let walks = queue_copies(&i, &st, &queues, &lanes, &i.deliver().await).await;
        until_set("gd1's joke to begin", &began).await;
        until_set("gc2's joke to begin", &began_too).await;
        let grpid = grpid_of(&i, group).await;
        let crew = ConvId(grpid.clone());
        // **gc2's answer out before anybody writes**, unless it is held: it
        // runs beside gd1, and one still in flight would be judged too.
        if !both {
            crate::hermetic::until_within(
                "gc2's answer recorded",
                Duration::from_millis(20),
                WITHIN,
                || {
                    let out = outcomes_in(&i.home, &crew);
                    async move {
                        if out.iter().any(|(who, ok, _)| who == "gc2" && *ok) {
                            Ok(())
                        } else {
                            Err(format!("{out:?}"))
                        }
                    }
                },
            )
            .await;
        }
        let theirs = their_copy(i.person(stopper), &grpid).await;
        i.says(stopper, theirs, "stop the jokes").await;
        hook_copies(&i, &i.deliver().await).await;
        until_stopped_n(&i.home, &crew, if both { 2 } else { 1 }).await;
        go.send(()).unwrap();
        let _ = go_too.send(());
        for w in walks {
            tokio::time::timeout(WITHIN, w)
                .await
                .expect("the walk finished")
                .expect("the walk didn't panic");
        }
        if both {
            no_notice_for(&i, group, &[asked, "stop the jokes"], None, &["gd1", "gc2"]).await;
        } else {
            let said = Some("gc2's joke");
            no_notice_for(&i, group, &[asked, "stop the jokes"], said, &["gd1"]).await;
        }
        assert!(
            outcomes_in(&i.home, &crew).iter().all(|(_, ok, _)| *ok),
            "a failure recorded: {:?}",
            outcomes_in(&i.home, &crew)
        );
        (i, cast, crew)
    }

    /// **In the chorus, a member stopped by its own person raises no rows,
    /// and the others' rows step runs** (step 4): Mia stops gd1, and gc2,
    /// which answered, raises the rows.
    #[tokio::test(flavor = "multi_thread")]
    async fn in_the_chorus_a_stopped_member_raises_no_rows_and_the_rest_do() {
        let (i, cast, crew) = a_chorus_stopped_by("watch-g-chorus", "mia", false).await;
        assert_eq!(
            stopped_in(&i.home, &crew),
            [(i.agent("gd1").0.key(), "Mia".to_string())]
        );
        assert_eq!(
            cast.asked("gd1", "rows"),
            0,
            "the stopped member raised rows"
        );
        assert_eq!(
            cast.asked("gc2", "rows"),
            1,
            "the chorus's rows step didn't run"
        );
    }

    /// **In the chorus, a member stopped by whom it answers ends the walk**
    /// (step 4): Yuki stops gd1, and nothing runs after the chorus, not even
    /// the rows step for gc2, which answered.
    #[tokio::test(flavor = "multi_thread")]
    async fn in_the_chorus_whom_it_answers_stopping_one_ends_the_walk() {
        let (i, cast, crew) = a_chorus_stopped_by("watch-g-chorus-yuki", "yuki", false).await;
        assert_eq!(
            stopped_in(&i.home, &crew),
            [(i.agent("gd1").0.key(), "Yuki".to_string())]
        );
        for agent in ["gc1", "gd1", "gc2"] {
            assert_eq!(cast.asked(agent, "rows"), 0, "{agent} raised rows");
        }
    }

    /// **Each chorus member in flight gets its own verdict** (step 4;
    /// deploy's review of #1326, its second test gap): gd1 and gc2 are both
    /// held when Yuki writes "stop", whom both answer. Each is judged, and
    /// both stop, with no notice and no rows.
    #[tokio::test(flavor = "multi_thread")]
    async fn in_the_chorus_each_member_in_flight_gets_its_own_verdict() {
        let (i, cast, crew) = a_chorus_stopped_by("watch-g-chorus-both", "yuki", true).await;
        let mut stopped = stopped_in(&i.home, &crew);
        stopped.sort();
        let mut want = vec![
            (i.agent("gd1").0.key(), "Yuki".to_string()),
            (i.agent("gc2").0.key(), "Yuki".to_string()),
        ];
        want.sort();
        assert_eq!(stopped, want);
        for agent in ["gc1", "gd1", "gc2"] {
            assert_eq!(cast.asked(agent, "rows"), 0, "{agent} raised rows");
        }
    }
}
