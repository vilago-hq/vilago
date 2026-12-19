//! **Claim guards** (#1599): a claim this process holds, given back if its
//! turn ends without finishing the row, and the redo or retry that follows.
//! Moved from `work.rs`, which re-exports what the rest of the crate names.

use crate::dc::Context;
use crate::dc::Message;
use crate::dc::MsgId;
use crate::serve::dedupe;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::json;
use vilago_core::Actor;
use vilago_core::EventKind;
use vilago_core::Rung;
use vilago_core::Timeline;

/// **This module's state, the install's** (#1666, step 1 of #1661): what
/// were statics keyed by home. Each keeps its key, and its doc where the
/// static was.
#[derive(Default)]
#[allow(clippy::type_complexity)]
struct GuardState {
    /// [`claimed_at`].
    claimed_at: std::sync::Mutex<std::collections::BTreeMap<String, (PathBuf, u32, u32)>>,
    /// [`retries`].
    retries: std::sync::Mutex<std::collections::BTreeMap<(PathBuf, String), Retry>>,
}

/// `home`'s [`GuardState`].
fn state(home: &Path) -> &'static GuardState {
    vilago_core::install::Install::of(home).get::<GuardState>()
}

/// Claims held by turns that have not delivered yet.
///
/// **Written before the turn runs and given back if it will not finish.** See
/// [`Dedupe::forget`] for why the claim is early and what that costs on the way
/// down. An entry lives from the moment a message is claimed until the walk
/// that claimed it returns, whatever it returns -- a reply, a pass, or an
/// error. Only a process that dies in between leaves one standing, and that is
/// exactly the set [`give_back_unfinished_claims`] hands back.
///
/// In memory, because it is only ever read by this process on its way out. The
/// on-disk `in-flight/` beside it answers a different question for a different
/// reader: whether `deploy/install.sh` may restart us at all.
pub(crate) static UNFINISHED_CLAIMS: vilago_core::held::Held<String> =
    vilago_core::held::Held::new();

/// Holds a claim for as long as the walk that made it is running.
///
/// RAII for the same reason [`InFlight`] is: the walk leaves its loop body from
/// several places, and a claim that outlived its turn would be handed back on
/// the next SIGTERM long after the reply had gone out -- re-admitting a message
/// that was already answered, which is the duplicate this whole mechanism
/// exists to prevent.
pub(crate) struct Claimed {
    key: String,
    /// Whose install keeps where its message is (#1666).
    home: PathBuf,
    _held: vilago_core::held::Hold<String>,
}

impl Claimed {
    /// Held for the walk of the message at `msg` on `account`, in the
    /// harness home `home`, whose claim is `key`.
    pub(crate) fn new(key: String, home: &Path, account: u32, msg: u32) -> Self {
        if let Ok(mut at) = claimed_at(home).lock() {
            at.insert(key.clone(), (home.to_path_buf(), account, msg));
        }
        Self {
            _held: UNFINISHED_CLAIMS.hold(key.clone()),
            key,
            home: home.to_path_buf(),
        }
    }
}

impl Drop for Claimed {
    /// The last holder takes the message's place with it. `_held` drops
    /// after this body, so it still counts here.
    fn drop(&mut self) {
        if UNFINISHED_CLAIMS.holders(&self.key) <= 1 {
            if let Ok(mut at) = claimed_at(&self.home).lock() {
                at.remove(&self.key);
            }
        }
    }
}

/// **Where each unfinished claim's message is** (#422): `(home, account,
/// message id)` by claim key, so a claim handed back on the way down can be
/// answered by the next process.
///
/// **With its home**, because this is process-wide and a process can serve
/// more than one: the tests run many installs in one binary. MEASURED by
/// deploy, gating #427: another test's claim was open when
/// `a_message_answered_before_a_restart_is_not_answered_again` handed its own
/// back ("gave back 1 of 2 claim(s)"), and that test's message went into this
/// one's `redo.json`. A home's record gets its own messages only.
///
/// dc-core hands the harness a message once, as `IncomingMsg`, and
/// `on_message` marks it seen when it claims it. A group message has other
/// agents' copies still to arrive; a one-to-one has none. MEASURED on base,
/// 2026-09-27: a deploy stopped the harness one second into j1's turn on
/// Yuki's "What about adding openai for calling?", the claim was handed back
/// ("gave back 1 of 1 claim(s)"), and nothing looked at the message again.
///
/// **The install's** (#1666): each claim's place is kept in the install of
/// the home it names.
#[allow(clippy::type_complexity)]
fn claimed_at(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::BTreeMap<String, (std::path::PathBuf, u32, u32)>> {
    &state(home).claimed_at
}

/// The messages a stopping process handed back, to be answered by the next
/// one: `(account, message id)`, oldest first.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Redo {
    #[serde(default)]
    pub(crate) messages: Vec<(u32, u32)>,
}

pub(crate) fn redo(home: &Path) -> json::Store<Redo> {
    json::Store::new(home.join("redo.json"))
}

/// **Take what the last process handed back** (#422): the messages it was
/// answering when it stopped, oldest first, for boot to queue again. Taken,
/// not read, before any of them runs, so a stop during one of these hands
/// that message back again rather than answering it twice.
pub(crate) fn take_handed_back(home: &Path) -> Vec<(u32, u32)> {
    match redo(home).update(|r| std::mem::take(&mut r.messages)) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("vilago: could not read the messages handed back at the last stop: {e:#}");
            Vec::new()
        }
    }
}

/// **Its reply is out, so a restart must not answer it again** (deploy,
/// reviewing #426). The walk goes on after the reply -- the rows turn, and
/// in a group the rest of the ring -- with the claim still held; a stop in
/// that window would otherwise put an answered message in `redo.json`. The
/// claim itself is still handed back, as before.
///
/// **Whichever install's it is** (#1666): a claim names no home, so each
/// install is asked.
pub(crate) fn answered(claim: &str) {
    for i in vilago_core::install::Install::each() {
        if let Ok(mut at) = i.get::<GuardState>().claimed_at.lock() {
            at.remove(claim);
        }
    }
}

/// **Hand back one message that was claimed and not recorded** (#675): its
/// claim forgotten, so a copy still to arrive can take it, and the message put
/// in `redo.json` for the next process to answer -- what
/// [`give_back_unfinished_claims`] does on the way down, for one claim whose
/// walk failed before the message was written down.
///
/// **Then one more try in this process, and one notice** (#697). The first
/// hand-back of a claim makes it due again [`RETRY_AFTER`] from now, for the
/// tick to queue ([`retries_due`]). A hand-back of that retry returns `true`:
/// the caller tells the person, once, and the message waits in `redo.json`.
/// Any later hand-back of the same claim returns `false` and queues nothing,
/// so a failure that repeats -- a full disk, a store that cannot be read --
/// costs one retry and one notice per message.
pub(crate) fn hand_back(home: &Path, claim: &str, account: u32, msg: u32) -> bool {
    if let Err(e) = redo(home).update(|r| {
        if !r.messages.contains(&(account, msg)) {
            r.messages.push((account, msg));
        }
    }) {
        eprintln!(
            "vilago: message {msg} on account {account} could not be queued for the next \
             process: {e:#}"
        );
    }
    let (tell, then) = {
        let mut all = retries(home).lock().unwrap_or_else(|e| e.into_inner());
        let key = (home.to_path_buf(), claim.to_string());
        match all.get(&key).map(|r| r.owed) {
            None => {
                all.insert(
                    key,
                    Retry {
                        account,
                        msg,
                        owed: Owed::Retry(std::time::Instant::now() + RETRY_AFTER),
                    },
                );
                (false, "it is tried once more in about a minute")
            }
            Some(Owed::Retrying) => {
                if let Some(r) = all.get_mut(&key) {
                    r.owed = Owed::Told;
                }
                (
                    true,
                    "its retry failed too, so the person is told and the next process will \
                     answer it",
                )
            }
            Some(Owed::Retry(_)) => (false, "its retry is already due"),
            Some(Owed::Told) => (false, "the next process will answer it"),
        }
    };
    match dedupe(home).update(|d| d.forget(claim)) {
        Ok(_) => eprintln!(
            "vilago: message {msg} on account {account} was claimed and not recorded; its claim \
             is handed back, and {then}"
        ),
        Err(e) => eprintln!(
            "vilago: message {msg} on account {account} was claimed and not recorded, and its \
             claim could not be handed back: {e:#}"
        ),
    }
    tell
}

/// **Tell the person that their message waits for the next process** (#697):
/// once, after [`hand_back`] says its retry failed too. A reply quoting the
/// message, in the chat it came in. Recorded on the room's timeline when it
/// can be, as `say_the_turn_broke` records its notice; what failed may be
/// the timeline, so the notice is sent first and a failed record only logged.
pub(crate) async fn say_it_waits(
    ctx: &Context,
    chat_id: crate::dc::ChatId,
    msg_id: MsgId,
    timeline: &Timeline,
    sender: &str,
    agent: &str,
    e: &anyhow::Error,
) {
    let reason = format!("{e:#}");
    let first: String = reason
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(160)
        .collect();
    let notice = format!(
        "[{agent}] I could not take in this message, and a second try a minute later failed \
         too: {first}. It is kept, and it will be answered after the harness next restarts."
    );
    let mut reply = Message::new_text(notice.clone());
    if let Ok(original) = Message::load_from_db(ctx, msg_id).await {
        if let Err(e) = reply.set_quote(ctx, Some(&original)).await {
            eprintln!("vilago: the notice for message {msg_id} cannot quote it: {e:#}");
        }
    }
    if let Err(e) = crate::dc::send(ctx, chat_id, &mut reply).await {
        eprintln!("vilago: could not tell the room that message {msg_id} waits: {e:#}");
        return;
    }
    if let Err(e) = timeline.append(
        Actor::Harness,
        None,
        EventKind::Delivery {
            to: sender.to_string(),
            rung: Rung::Read,
            summary: notice,
        },
    ) {
        eprintln!(
            "vilago: the notice that message {msg_id} waits was sent and not recorded: {e:#}"
        );
    }
}

/// How long after its first hand-back a message is tried again (#697). A
/// tick queues it, so it runs up to `HOUSEKEEPING_SECS` later than this.
pub(crate) const RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(60);

/// What a claim handed back in this process is owed next.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Owed {
    /// Its retry, at this instant.
    Retry(std::time::Instant),
    /// Its retry is queued: another hand-back tells the person.
    Retrying,
    /// The person has been told. Nothing more.
    Told,
}

struct Retry {
    account: u32,
    msg: u32,
    owed: Owed,
}

/// **Every claim handed back in this process**, by home and claim key, with
/// the copy that was handed back. By home: the tests run many homes in one
/// process, and their account and message ids repeat. In memory: the next
/// process answers from `redo.json` and owes nothing.
///
/// **The install's** (#1666).
#[allow(clippy::type_complexity)]
fn retries(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::BTreeMap<(PathBuf, String), Retry>> {
    &state(home).retries
}

/// **The handed-back messages of `home` whose retry is due at `now`**, as
/// `(account, message id)`, each marked as retrying so it is returned once.
pub(crate) fn retries_due(home: &Path, now: std::time::Instant) -> Vec<(u32, u32)> {
    let mut all = retries(home).lock().unwrap_or_else(|e| e.into_inner());
    let mut due = Vec::new();
    for ((h, _), r) in all.iter_mut() {
        if h == home && matches!(r.owed, Owed::Retry(at) if at <= now) {
            r.owed = Owed::Retrying;
            due.push((r.account, r.msg));
        }
    }
    due
}

/// **A claim handed back earlier is recorded now**, by its retry or by another
/// account's copy: what was put in `redo.json` for it comes out, or the next
/// process would queue it again. Its claim stops a second answer only while
/// it is among the last `DEDUPE_MAX`.
pub(crate) fn recorded(home: &Path, claim: &str) {
    let Some(r) = retries(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(home.to_path_buf(), claim.to_string()))
    else {
        return;
    };
    if let Err(e) = redo(home).update(|d| d.messages.retain(|m| *m != (r.account, r.msg))) {
        eprintln!(
            "vilago: message {} on account {} is answered, and could not be taken out of \
             redo.json: {e:#}",
            r.msg, r.account
        );
    }
}

/// Hand back every claim whose turn will not now finish.
///
/// Called on the way down and nowhere else. Best effort by design: a claim that
/// cannot be written back is a message that stays dropped, which is where we
/// already were, so it is said out loud and the shutdown continues rather than
/// being held up by it.
pub(crate) fn give_back_unfinished_claims(home: &Path) {
    let keys: Vec<String> = UNFINISHED_CLAIMS.keys();
    if keys.is_empty() {
        return;
    }
    let n = keys.len();
    // Where they are, for the next process to answer (#422) -- this home's
    // only.
    let at: Vec<(u32, u32)> = claimed_at(home)
        .lock()
        .map(|m| {
            keys.iter()
                .filter_map(|k| m.get(k))
                .filter(|(h, _, _)| h == home)
                .map(|(_, account, msg)| (*account, *msg))
                .collect()
        })
        .unwrap_or_default();
    if let Err(e) = redo(home).update(|r| {
        for w in &at {
            if !r.messages.contains(w) {
                r.messages.push(*w);
            }
        }
    }) {
        eprintln!(
            "vilago: could not record {} message(s) for the next process to answer: {e:#}",
            at.len()
        );
    }
    match dedupe(home).update(|d| {
        let mut given = 0usize;
        for k in &keys {
            if d.forget(k) {
                given += 1;
            }
        }
        given
    }) {
        Ok(given) => println!(
            "vilago: gave back {given} of {n} claim(s) so the messages are answered after restart"
        ),
        Err(e) => eprintln!(
            "vilago: could not give back {n} claim(s); those messages stay unanswered: {e:#}"
        ),
    }
}

#[cfg(test)]
mod claims_given_back {
    use super::*;

    /// **A home's record of what to answer holds its own messages only**
    /// (#422). Claims are process-wide; a process can serve more than one
    /// home -- the tests do -- and MEASURED by deploy, gating #427, another
    /// test's open claim went into this test's `redo.json`.
    #[test]
    fn giving_back_records_only_this_homes_messages() {
        let (a, b) = (
            vilago_core::test_support::scratch("redo-home-a"),
            vilago_core::test_support::scratch("redo-home-b"),
        );
        let pid = std::process::id();
        let _ours = Claimed::new(format!("a|<ours-{pid}@h>"), &a, 1, 11);
        let _theirs = Claimed::new(format!("b|<theirs-{pid}@h>"), &b, 1, 22);
        give_back_unfinished_claims(&a);
        assert_eq!(crate::work::redo(&a).load().messages, vec![(1, 11)]);
        assert!(
            crate::work::redo(&b).load().messages.is_empty(),
            "another home's record was written"
        );
    }

    #[test]
    fn a_claim_stops_being_unfinished_when_its_walk_returns() {
        let k = format!("conv|<raii-{}@host>", std::process::id());
        let held = |k: &str| UNFINISHED_CLAIMS.holders(&k.to_string()) > 0;
        assert!(!held(&k), "nothing to start with");
        let placed = |k: &str| {
            claimed_at(std::path::Path::new("/nowhere"))
                .lock()
                .unwrap()
                .contains_key(k)
        };
        {
            let _c = Claimed::new(k.clone(), std::path::Path::new("/nowhere"), 1, 1);
            assert!(held(&k), "held for as long as the walk runs");
            assert!(placed(&k), "and where its message is, for a restart (#422)");
        }
        assert!(
            !held(&k),
            "and released when it returns, however it returns"
        );
        assert!(!placed(&k), "its place is not kept once its walk returns");
    }

    /// **An answered claim's place is forgotten, whichever install's it is**
    /// (#1666): `answered` names no home, so each install is asked.
    #[test]
    fn an_answered_claims_place_is_forgotten_in_its_install() {
        let home = vilago_core::test_support::scratch("answered-claim");
        let k = format!("conv|<answered-{}@h>", std::process::id());
        let _c = Claimed::new(k.clone(), &home, 1, 7);
        let placed = || claimed_at(&home).lock().unwrap().contains_key(&k);
        assert!(placed(), "its place is kept while its walk runs");
        answered(&k);
        assert!(!placed(), "and forgotten once its reply is out");
    }
}
