//! **The message queue and the walk** (#1600, #1575 step 1e): the room
//! lanes, the queue every module that sends work to a room uses, a burst
//! read and walked, what was handed back and the retries queued again,
//! held and due jobs fired, and the dedupe claim and an observed message.
//! Moved from `serve.rs` and `cli.rs` (`Lanes`) as they were; both re-export
//! what their callers import from them, so they are unchanged.

use crate::accounts::AccountMap;
use crate::dc::ChatId;
use crate::dc::Context;
use crate::dc::Message;
use crate::dc::MsgId;
use crate::inbound::coalesces_with;
use crate::inbound::drivers_among;
use crate::media::look_at;
use crate::media::words_of;
use crate::renewal::on_message;
use crate::rooms::lane_key_for;
use crate::schedules::fire_scheduled;
use crate::schedules::schedule_fire_account;
use crate::serve::recording_a_panic;
use crate::state::State;
use serde::Deserialize;
use serde::Serialize;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::json;
use vilago_core::ConvId;
#[cfg(test)]
use vilago_core::EventKind;
#[cfg(test)]
use vilago_core::Timeline;

/// **How many copies a room's queue holds before the log says so**, and again
/// at every multiple of it.
///
/// A burst is normally two or three. This was a cap that dropped the oldest
/// copy, which was then never claimed or recorded (#675): a person's message
/// lost with one line on stderr, and since every agent's account queues its
/// own copy, 64 copies was 16 messages in a room of four agents. Nothing is
/// dropped now. Whichever drain holds the lane takes the whole queue, every
/// message in it is recorded, and only the newest from each sender drives
/// (`drivers`); a queue that keeps growing is said out loud instead.
const BURST_SAID_AT: usize = 64;

// **Moved to `vilago-home`** (#1641), and kept at this path. `Queues` stays:
// what it holds, `Queued`, carries `latefiles::Resume`, which is the walk's.
pub(crate) use vilago_home::Lanes;

/// **The order messages reached the harness** (#1898): a number taken as each
/// is handed to its room's queue, in the event loop, before the task that
/// reads it is spawned. A drain walks its burst in this order, whichever
/// copy's task was ready first.
static ARRIVALS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// What each room has waiting. A walk drains its room's queue whole.
pub(crate) type Queues =
    std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, Vec<Queued>>>>;

/// **One message into its room's queue, and a drain for the room**: what the
/// event loop does for every `IncomingMsg`, and what boot does for a message
/// the last process handed back (#422). Returns once the drain is spawned,
/// with its handle: the loop drops it, and a test awaits it to know the
/// room's walk has finished rather than sleeping and hoping (#683).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn queue_for_the_room(
    home: &Path,
    accts: &AccountMap,
    st: &std::sync::Arc<State>,
    queues: &Queues,
    lanes: &Lanes,
    ctx: &Context,
    inst: &vilago_core::Instance,
    chat_id: ChatId,
    msg_id: MsgId,
) -> tokio::task::JoinHandle<()> {
    queue_with(
        home,
        accts,
        st,
        queues,
        lanes,
        ctx,
        inst,
        chat_id,
        msg_id,
        None,
        crate::watcher::Provenance::Fresh,
    )
    .await
}

/// **A held message's turn into its room's queue** (#832): what
/// [`queue_for_the_room`] does, for a message already recorded whose file
/// landed or whose wait ran out. On the room's lane like any other walk, so it
/// cannot race one; in a burst with newer messages, the newest drives.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn queue_resumed(
    home: &Path,
    accts: &AccountMap,
    st: &std::sync::Arc<State>,
    queues: &Queues,
    lanes: &Lanes,
    ctx: &Context,
    inst: &vilago_core::Instance,
    chat_id: ChatId,
    msg_id: MsgId,
    why: crate::latefiles::Resume,
) -> tokio::task::JoinHandle<()> {
    queue_with(
        home,
        accts,
        st,
        queues,
        lanes,
        ctx,
        inst,
        chat_id,
        msg_id,
        Some(why),
        crate::watcher::Provenance::Resumed,
    )
    .await
}

/// **A burst, read for who drives it** (#1534, B12): each copy's sender
/// group and Message-ID, the supersession watcher's key for each in a group,
/// and which copies drive -- each sender's newest message that may take a
/// turn ([`drivers_among`]). One function, for the drain and for
/// `hermetic::walk_burst`, which kept a copy of this by hand.
pub(crate) struct Burst {
    pub(crate) ids: Vec<(String, String)>,
    pub(crate) keys: Vec<String>,
    pub(crate) drives: Vec<bool>,
}

/// [`Burst`], for `copies` -- each the account that holds it (`None` for a
/// copy on no agent's account), its id, and its words when it was a voice
/// note -- in the conversation `group`, `None` for a one-to-one.
pub(crate) async fn read_burst(
    registry: &vilago_core::Humans,
    group: Option<&ConvId>,
    copies: &[(Option<&Context>, MsgId, Option<&str>)],
) -> Burst {
    let mut ids: Vec<(String, String)> = Vec::with_capacity(copies.len());
    let mut keys: Vec<String> = Vec::new();
    let mut takes: Vec<bool> = Vec::with_capacity(copies.len());
    for (agent, msg_id, spoken) in copies {
        let read = match agent {
            Some(a) => Message::load_from_db(a, *msg_id)
                .await
                .ok()
                .map(|m| (*a, m)),
            None => None,
        };
        // Unreadable: give it its own slot rather than folding it into
        // another message's.
        let Some((agent, m)) = read else {
            ids.push((
                format!("?{}", msg_id.to_u32()),
                format!("?{}", msg_id.to_u32()),
            ));
            takes.push(true);
            continue;
        };
        // WHO sent it, so one person's run of messages coalesces and two
        // people's do not. Unresolvable is its own group for the same reason
        // an unknown sender is: never fold a message into somebody else's by
        // accident.
        let contact = crate::dc::Contact::get_by_id(agent, m.get_from_id())
            .await
            .ok();
        let from = contact
            .as_ref()
            .map(|c| c.get_addr().to_string())
            .unwrap_or_else(|| format!("?from{}", m.get_from_id().to_u32()));
        let key = contact
            .as_ref()
            .and_then(|c| c.fingerprint())
            .map(|f| f.hex());
        if let Some(g) = group {
            keys.push(message_key(g, &m, &from));
        }
        ids.push((
            coalesces_with(&from, key.as_deref(), registry),
            m.rfc724_mid().to_string(),
        ));
        // **Whether it takes a turn of its own** (#1534, B12): not an info
        // message -- a rename, a member added -- nor an ask `on_message`
        // answers itself with nothing for an agent. Not the supersession
        // watcher's superset (j2's review): a bare link looks like a
        // renewal's code, and left out, the question before it drove, and
        // its turn ran before the link was recorded.
        let file = m.get_filename();
        let text = spoken.map(str::to_string).unwrap_or_else(|| m.get_text());
        takes.push(
            !m.is_info()
                && !crate::renewal::answered_without_an_agent(&text, file.as_deref())
                && !crate::renewal::answered_without_an_agent(&m.get_text(), file.as_deref()),
        );
    }
    let all: Vec<(String, String, bool)> = ids
        .iter()
        .zip(&takes)
        .map(|((g, id), t)| (g.clone(), id.clone(), *t))
        .collect();
    Burst {
        drives: drivers_among(&all),
        ids,
        keys,
    }
}

/// `came` is where the message came from (#1296, step 3): only a fresh
/// arrival is judged by the supersession watcher.
#[allow(clippy::too_many_arguments)]
async fn queue_with(
    home: &Path,
    accts: &AccountMap,
    st: &std::sync::Arc<State>,
    queues: &Queues,
    lanes: &Lanes,
    ctx: &Context,
    inst: &vilago_core::Instance,
    chat_id: ChatId,
    msg_id: MsgId,
    resume: Option<crate::latefiles::Resume>,
    came: crate::watcher::Provenance,
) -> tokio::task::JoinHandle<()> {
    // **Not while an update waits** (#1637): no walk starts, so no turn does.
    // The message is kept for the tick to queue once the hold is over, or
    // the next boot ([`queue_what_was_held`]). One resumed for its file comes
    // from the late files' tick, which the hold stops too.
    if resume.is_none() && crate::updating::holding(home) {
        crate::updating::hold_message(home, inst.account, msg_id.to_u32());
        return tokio::spawn(async {});
    }
    // **Not for an agent its person paused** (#2214): kept before the walk
    // claims it, and answered -- with what else came -- once it is resumed.
    // One resumed for its file is one that was already taken.
    if resume.is_none() && crate::paused::is_paused_in(home, &st.registry, &inst.key()) {
        return crate::paused::hold(home, ctx, &st.registry, inst, chat_id, msg_id).await;
    }
    // **Its place in the order messages arrived** (#1898), before anything
    // is awaited: the loop hands messages on one at a time.
    let arrived = ARRIVALS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // The board taps the loop handed off before it read this message: the
    // message is walked after they are applied (#681).
    let taps = crate::board::taps_before(home);
    // One lane per room. The grpid IS the conversation; a 1:1 has none, and
    // is per-account anyway. `lane_key_for` is shared with the scheduler,
    // because a fire and a message must take the SAME lane or the two walks
    // race on the ring and the timeline.
    let lane_key = match crate::dc::chat(ctx, chat_id).await {
        Ok(c) => lane_key_for(&c.grpid, inst.account, chat_id),
        _ => lane_key_for("", inst.account, chat_id),
    };
    let lane = lanes.clone();

    // QUEUED, not dispatched. The burst is whatever accumulates while the
    // previous walk runs -- no timer, and none needed. n-way's inbox says
    // it exactly: "one drain closure is submitted per arrival, so whichever
    // runs first takes the lot and the rest find nothing."
    let (home2, accts2, st2, queues2, lane_key2) = (
        home.to_path_buf(),
        accts.clone(),
        st.clone(),
        queues.clone(),
        lane_key.clone(),
    );
    let (agent2, inst2) = (ctx.clone(), inst.clone());

    // SPAWNED. This is the whole of #571: the loop goes back to reading
    // events now, while the walk takes as long as its turns take.
    tokio::spawn(async move {
        // **The words and the pictures, in this task and not the event
        // loop** (#359).
        //
        // MEASURED 2026-09-18: 6.0s of voice took 1.2s to transcribe, 21.1s
        // took 1.8s and 31.0s took 3.0s -- roughly a tenth of real time plus
        // a fixed second. Done inside the walk that held the ROOM LANE for
        // that long, so it was moved before the lane; but it was awaited in
        // the event loop, which held EVERY room and every account for that
        // long instead. Here it holds only this message.
        //
        // The consequence, accepted deliberately (owner, 2026-09-18): a
        // message typed while a note is being transcribed reaches the room
        // first, because it joins the queue first, and a walk free to drain
        // it takes it alone. "We want to keep the lane clear, even if a
        // typed message gets in front of a transcription... the most likely
        // place where that matters is multi humans so not blocking is the
        // right call." An image being fitted is the same case, shorter.
        // **In one burst they're walked in the order they arrived**
        // (#1898), by `arrived`, not the order they joined the queue: the
        // newest drives, and a copy that was slower to read was taken for
        // the newest, two typed messages included, under load.
        let spoken = words_of(&home2, &agent2, &st2, msg_id).await;
        // **Fitted here, where the account that received it is in hand.** A
        // routed turn has a conversation and a tail and no filesystem, so
        // the bytes have to be resolved before the walk and found by
        // Message-ID.
        if let Ok(m) = Message::load_from_db(&agent2, msg_id).await {
            look_at(&st2, m, agent2.clone()).await;
        }
        // **After the board taps before it** (#681). The loop used to finish a
        // tap before it read the next event, so a message sent after a tap was
        // walked with the tap's rows written. A tap is handled in its own task
        // now, and this waits for the ones the loop handed off before this
        // message. Before the queue, not after: a drain takes every message
        // queued for the room.
        if !taps.applied().await {
            eprintln!(
                "vilago: a board tap was not applied within {}s; a message is walked without it",
                crate::board::TAP_WAIT.as_secs()
            );
        }
        // **A sign-in code replied in chat, for the login waiting on it**
        // (#1989): taken here, before the room's lane, so a turn waiting on it
        // in the room doesn't hold it past the wait; never queued, so it takes
        // no turn and isn't judged. A fresh arrival only.
        if came == crate::watcher::Provenance::Fresh
            && crate::typed_codes::took_from_chat(&home2, &st2, &agent2, &inst2, chat_id, msg_id)
                .await
        {
            return;
        }
        // **For the supersession watcher, read before the push** (#1296,
        // steps 3 and 6): the message and its sender. The rest comes after
        // the push, with nothing awaited between, and the judge is resolved
        // on its own thread, so neither holds the push (deploy's review of
        // #1320, N2).
        let watched = crate::watcher::before_the_push(
            &home2,
            &st2,
            &agent2,
            &inst2,
            chat_id,
            msg_id,
            spoken.as_deref(),
            &lane_key2,
            came,
        )
        .await;
        {
            let mut q = queues2.lock().unwrap_or_else(|e| e.into_inner());
            let lane_q = q.entry(lane_key2.clone()).or_default();
            lane_q.push(Queued {
                agent: agent2,
                inst: inst2,
                chat_id,
                msg_id,
                spoken,
                resume,
                arrived,
            });
            // **Nothing is dropped; a queue that keeps growing is said out
            // loud** (#675). See `BURST_SAID_AT`.
            if lane_q.len() % BURST_SAID_AT == 0 {
                eprintln!(
                    "vilago: {} copies are waiting for {lane_key2}: the walk in it has not \
                     finished",
                    lane_q.len()
                );
            }
        }
        // **And after it, synchronously** (#1296, step 3): a walk that drained
        // it has marked it as its own, and one that hadn't yet is running with
        // it unjudged. It starts the judge and returns.
        if let Some(w) = watched {
            crate::watcher::after_the_push(w);
        }
        // THE LANE IS TAKEN BEFORE THE QUEUE IS DRAINED, and that ordering
        // is the whole of the coalescing. Taking it afterwards -- which is
        // what an earlier version did, to get observation out from behind a
        // walk -- means a drain never waits for the walk in flight, so each
        // message drains alone and three messages get three walks. The
        // burst is what accumulates WHILE THE PREVIOUS WALK RUNS, and there
        // is no such window if nothing waits.
        let _lane = lane.lock(lane_key2.clone()).await;
        // Whichever drain holds the lane takes everything queued for the
        // room; the rest find nothing, which is the normal case rather than
        // an error.
        // **The walk is running, with what it drained** (#1296, step 3), for
        // the supersession watcher: a message that comes while it sets its
        // turn up is kept for that turn, and one it drained is its own. Taken
        // with the drain, under the queue's lock, and dropped before the lane.
        let (burst, _walking): (Vec<Queued>, _) = {
            let mut q = queues2.lock().unwrap_or_else(|e| e.into_inner());
            let mut burst = q.remove(&lane_key2).unwrap_or_default();
            // **In the order they arrived** (#1898), not the order their
            // tasks pushed them: `drivers` takes the last as the newest.
            burst.sort_by_key(|b| b.arrived);
            let walking = crate::watcher::walk_runs(
                &home2,
                &lane_key2,
                burst.iter().map(|b| (b.inst.account, b.msg_id.to_u32())),
            );
            (burst, walking)
        };
        if burst.is_empty() {
            return;
        }
        // WHICH ITEM DRIVES is not simply the last one, and getting that
        // wrong means NOBODY ANSWERS.
        //
        // Every agent's account receives its own copy of a group message,
        // and all copies share one dedupe key, so exactly one of them
        // claims. A claim is what the drive needs: on_message returns early
        // for a copy that did not claim, above the drive gate. Pick the
        // last item positionally and, whenever the claiming copy is not the
        // last to be queued, the burst is observed and never answered.
        //
        // So: the newest message in the burst, and its FIRST copy, which is
        // the one that will claim. Loading the Message-ID is the cheapest
        // way to tell copies of one message from different messages.
        // **And each one's key** (`message_key`), in a group, which the
        // supersession watcher remembers past this walk: a copy that reaches
        // another agent's account after it has ended isn't judged in the next
        // (deploy's review of #1326, H1). A one-to-one has one copy.
        let group = crate::rooms::group_of_lane(&lane_key2);
        let copies: Vec<(Option<&Context>, MsgId, Option<&str>)> = burst
            .iter()
            .map(|item| (Some(&item.agent), item.msg_id, item.spoken.as_deref()))
            .collect();
        let Burst { ids, keys, drives } = read_burst(&st2.registry, group.as_ref(), &copies).await;
        // **And what it drained, by Message-ID** (#1296, step 4), for the
        // supersession watcher: a copy of one of these that reaches another
        // agent's account later is this walk's own too, never judged against
        // the turns that answer it, nor in a later walk.
        crate::watcher::walk_drained(
            &home2,
            &lane_key2,
            ids.iter().map(|(_, id)| id.clone()),
            keys,
        );

        // The beat is a UNION over the burst (n-way #521): a burst that ends
        // in agent chatter must still clear what a person's message in the
        // middle of it cleared, or the room stays armed against somebody
        // plainly there.
        let mut person_earlier = false;
        for (i, item) in burst.into_iter().enumerate() {
            let who = item.inst.key();
            let observed = Observed {
                home: home2.clone(),
                accounts: accts2.clone(),
                agent: item.agent,
                inst: item.inst,
                st: st2.clone(),
                chat_id: item.chat_id,
                msg_id: item.msg_id,
                spoken: item.spoken,
                drive: drives.get(i).copied().unwrap_or(false),
                person_earlier,
                resume: item.resume,
            };
            // The walk is the spawn that MEASURED this: a panic inside
            // on_message killed the whole walk, and the room's only signal
            // was that nobody answered.
            // The grpid IS the conversation -- the same derivation the lane
            // key uses. **A one-to-one's lane is no conversation** (#1535,
            // B22): `d:<account>:<chat>` read as a grpid made a timeline for
            // a conversation that doesn't exist, and the real one-to-one had
            // no record. It is named by its pair, as `on_message` names it.
            let c = walk_conv(&lane_key2, &observed.agent, &st2.registry, observed.msg_id).await;
            let (h, k) = (home2.clone(), observed.inst.key());
            let mut outcome = None;
            recording_a_panic(&h, c.as_ref(), &k, async {
                outcome = Some(on_message(observed).await);
            })
            .await;
            match outcome {
                Some(Ok(from_person)) => person_earlier |= from_person,
                Some(Err(e)) => eprintln!("vilago: turn failed for {who}: {e:#}"),
                None => {}
            }
        }
        // **What the walk's turns asked for, on the walk's lane** (#680):
        // sending needs dc-core, which the tool surface cannot reach, and
        // riding the lane means a file, a question or a card lands with the
        // reply that promised it rather than up to a tick later.
        crate::drains::after_a_walk(
            vilago_home::here::Here::new(&home2, &accts2, &st2),
            "after a walk",
        )
        .await;
    })
}

/// **The conversation a walk on `lane` records a panic in** (#1535, B22): a
/// group's, from its lane, which is its grpid; a one-to-one's, from the
/// message's sender, as `on_message` names it. `None` when it can't be read:
/// the panic is still said in the log.
async fn walk_conv(
    lane: &str,
    agent: &Context,
    registry: &vilago_core::Humans,
    msg_id: MsgId,
) -> Option<ConvId> {
    if let Some(g) = crate::rooms::group_of_lane(lane) {
        return Some(g);
    }
    let m = Message::load_from_db(agent, msg_id).await.ok()?;
    let from = crate::dc::Contact::get_by_id(agent, m.get_from_id())
        .await
        .ok()?;
    crate::rooms::direct_conv(agent, registry, &from)
        .await
        .ok()
        .flatten()
}

/// **Queue what the last process was answering when it stopped** (#422):
/// each message it handed back goes into its room's queue as if
/// `IncomingMsg` had come again, and its claim, forgotten on the way down,
/// is taken afresh. See [`crate::work::take_handed_back`]. Returns each
/// drain's handle, as [`queue_for_the_room`] does.
pub(crate) async fn queue_what_was_handed_back(
    home: &Path,
    accts: &AccountMap,
    st: &std::sync::Arc<State>,
    queues: &Queues,
    lanes: &Lanes,
) -> Vec<tokio::task::JoinHandle<()>> {
    let back = crate::work::take_handed_back(home);
    let why = "the last process stopped during its turn";
    queue_again(home, accts, st, queues, lanes, back, why).await
}

/// **Queue what an update's hold kept** (#1637): each message that came
/// while an update waited goes into its room's queue as boot's handed-back
/// ones do -- at boot, and on the tick once the hold is over. Nothing while
/// it still holds.
pub(crate) async fn queue_what_was_held(
    home: &Path,
    accts: &AccountMap,
    st: &std::sync::Arc<State>,
    queues: &Queues,
    lanes: &Lanes,
) -> Vec<tokio::task::JoinHandle<()>> {
    if crate::updating::holding(home) {
        return Vec::new();
    }
    let held = crate::updating::take_held(home);
    let why = "it came while an update was waiting";
    queue_again(home, accts, st, queues, lanes, held, why).await
}

/// **Queue what a pause kept, for the agents that answer now** (#2214):
/// each message goes into its room's queue oldest first, so a chat's run of
/// them is one burst and gets one answer. Nothing for an agent that is still
/// paused.
pub(crate) async fn queue_what_was_held_while_paused(
    home: &Path,
    accts: &AccountMap,
    st: &std::sync::Arc<State>,
    queues: &Queues,
    lanes: &Lanes,
) -> Vec<tokio::task::JoinHandle<()>> {
    let held = crate::paused::take_for_resumed(home, st);
    if held.is_empty() {
        return Vec::new();
    }
    let why = "its agent was paused, and is answering again";
    queue_again(home, accts, st, queues, lanes, held, why).await
}

/// **Try once more what this process handed back a minute ago** (#697): each
/// message whose retry [`crate::work::retries_due`] says is due at `now` goes
/// into its room's queue as boot's do. It stays in `redo.json` until it is
/// recorded, so a stop before then leaves it for the next process.
pub(crate) async fn queue_the_retries(
    home: &Path,
    accts: &AccountMap,
    st: &std::sync::Arc<State>,
    queues: &Queues,
    lanes: &Lanes,
    now: std::time::Instant,
) -> Vec<tokio::task::JoinHandle<()>> {
    let due = crate::work::retries_due(home, now);
    let why = "its first try failed before it was recorded";
    queue_again(home, accts, st, queues, lanes, due, why).await
}

/// Each `(account, message id)` into its room's queue, as if `IncomingMsg`
/// had come again; `why` is what the log says. Returns each drain's handle.
async fn queue_again(
    home: &Path,
    accts: &AccountMap,
    st: &std::sync::Arc<State>,
    queues: &Queues,
    lanes: &Lanes,
    which: Vec<(u32, u32)>,
    why: &str,
) -> Vec<tokio::task::JoinHandle<()>> {
    let mut drains = Vec::new();
    for (account, msg) in which {
        let Some(ctx) = accts.get(&account).cloned() else {
            eprintln!("vilago: message {msg} was handed back on account {account}, which is gone");
            continue;
        };
        let Some(inst) = st
            .registry
            .instances
            .iter()
            .find(|i| i.account == account)
            .cloned()
        else {
            continue;
        };
        let msg_id = MsgId::new(msg);
        let chat_id = match Message::load_from_db(&ctx, msg_id).await {
            Ok(m) => m.get_chat_id(),
            Err(e) => {
                eprintln!(
                    "vilago: message {msg} handed back to {} is gone: {e:#}",
                    inst.key()
                );
                continue;
            }
        };
        println!(
            "vilago: answering message {msg} for {} now: {why}",
            inst.key()
        );
        drains.push(
            queue_with(
                home,
                accts,
                st,
                queues,
                lanes,
                &ctx,
                &inst,
                chat_id,
                msg_id,
                None,
                crate::watcher::Provenance::Again,
            )
            .await,
        );
    }
    drains
}

/// Resume rows that were being worked when the process stopped, and give up on
/// the ones that keep being interrupted.
///
/// **Nothing is reopened and nothing is reassigned.** A `Claimed` row is still
/// legitimately its agent's and the work is still undone -- what was lost is
/// the process, not the assignment. So the board state is right already and the
/// harness simply runs the turn again, through the same `work_turn` an ordinary
/// handoff uses.
///
/// `Reopened` would have been the obvious choice and is the wrong one: it wakes
/// nobody, deliberately, because for a PERSON reopening is "a request for
/// attention the poster then has to make themselves, rather than a way to poke
/// somebody repeatedly". A restart is not somebody poking.
///
/// MEASURED 2026-09-16: a deploy landed three seconds into a walk. pa and j1
/// had answered, scout's turn died mid-flight, j2 was never offered one, and
/// the only symptom a person had was one delivery mark instead of four. Work
/// turns are lost the same way and more expensively, because a row nobody is
/// working still reads on the board as somebody's.
/// **The jobs a provider's hold kept, each run once** (#957 PR 2): after
/// its reset, however often it fired meanwhile. Unlike `fire_due` it waits
/// for the room's lane, in the job's own task -- the run was owed, and
/// skipping it would lose it --
/// and records no `Fired`: the held fire consumed its slot. A job deleted
/// meanwhile, or expired, is not run.
pub(crate) async fn fire_held(
    home: &Path,
    accounts: &AccountMap,
    st: &std::sync::Arc<State>,
    lanes: &Lanes,
    jobs: &std::collections::BTreeSet<String>,
    now: u64,
) {
    let store = match vilago_core::Schedules::open(home) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("vilago: could not open the schedules for held jobs: {e:#}");
            return;
        }
    };
    for id in jobs {
        let id = vilago_core::ScheduleId(id.clone());
        let s = match (store.get(&id), store.deleted(&id)) {
            (Ok(Some(s)), Ok(false)) if s.expires_at.is_none_or(|e| e > now) => s,
            (Ok(_), Ok(_)) => {
                println!("vilago: held job {} is gone; not run", id.0);
                continue;
            }
            (Err(e), _) | (_, Err(e)) => {
                eprintln!("vilago: could not read held job {}: {e:#}", id.0);
                continue;
            }
        };
        let Some((inst, ctx, chat_id)) = schedule_fire_account(accounts, &st.registry, &s).await
        else {
            println!(
                "vilago: held job {} has no member agent in {}",
                s.id.0, s.conv.0
            );
            continue;
        };
        // **Not for an agent its person paused** (#2214): the held run's
        // slot was spent when it was held, so it is dropped.
        if crate::paused::is_paused_in(home, &st.registry, &inst.key()) {
            println!(
                "vilago: held job {} is not run: {} is paused",
                s.id.0,
                inst.key()
            );
            continue;
        }
        let grpid = if s.conv.is_direct() {
            ""
        } else {
            s.conv.0.as_str()
        };
        // **A quiet job's own lane, not its room's** (#1933).
        let key = if s.quiet {
            crate::quiet::lane(&s)
        } else {
            lane_key_for(grpid, inst.account, chat_id)
        };
        let (home, accounts, st, lanes) = (
            home.to_path_buf(),
            accounts.clone(),
            st.clone(),
            lanes.clone(),
        );
        tokio::spawn(async move {
            // **The lane is waited for here, in the job's own task** (the final
            // review; #571): awaited on the main loop, a walk in the room
            // would stop every room until it ended.
            let _lane = lanes.lock(key).await;
            recording_a_panic(&home, Some(&s.conv), &inst.key(), async {
                if let Err(e) =
                    fire_scheduled(&home, &accounts, &st, &s, &inst, &ctx, chat_id).await
                {
                    eprintln!("vilago: held job {} failed to fire: {e:#}", s.id.0);
                }
            })
            .await;
            crate::drains::after_a_walk(
                vilago_home::here::Here::new(&home, &accounts, &st),
                "after a held job",
            )
            .await;
        });
    }
}

/// Submit one due schedule to its room's lane.
///
/// The lane is `try_lock`ed, and a held lane **skips the slot**: the
/// alternative is one waiter per tick behind a long turn, unbounded, for a job
/// that is allowed to be frequent. A recurring job arms for its next slot; a
/// one-shot stays due and is retried every tick.
pub(crate) async fn fire_due(
    home: &Path,
    accounts: &AccountMap,
    st: &std::sync::Arc<State>,
    lanes: &Lanes,
    s: &vilago_core::Schedule,
    now: u64,
) {
    let Some((inst, ctx, chat_id)) = schedule_fire_account(accounts, &st.registry, s).await else {
        println!(
            "vilago: scheduled job {} has no member agent in {}",
            s.id.0, s.conv.0
        );
        if !s.recurring {
            if let Ok(store) = vilago_core::Schedules::open(home) {
                let _ = store.missed(&s.id, now, "no agent of yours is in that room");
            }
        }
        return;
    };
    // **Not for an agent its person paused** (#2214): a recurring job
    // takes its next slot, and a one-time one that fell due is recorded as
    // missed. Nothing is said in the room.
    if crate::paused::is_paused_in(home, &st.registry, &inst.key()) {
        println!(
            "vilago: scheduled job {} is due but {} is paused; skipped",
            s.id.0,
            inst.key()
        );
        if let Ok(store) = vilago_core::Schedules::open(home) {
            let spent = if s.recurring {
                store.fired(&s.id, now)
            } else {
                store.missed(
                    &s.id,
                    now,
                    &format!("{} was paused", st.registry.shown(&inst.agent)),
                )
            };
            if let Err(e) = spent {
                eprintln!(
                    "vilago: could not record that {} was skipped: {e:#}",
                    s.id.0
                );
            }
        }
        return;
    }
    let grpid = if s.conv.is_direct() {
        ""
    } else {
        s.conv.0.as_str()
    };
    // **A quiet job's own lane, not its room's** (#1933): the room's
    // messages don't wait for its run, and its runs never overlap.
    let lane = if s.quiet {
        crate::quiet::lane(s)
    } else {
        lane_key_for(grpid, inst.account, chat_id)
    };
    let Some(guard) = lanes.try_lock(lane) else {
        println!(
            "vilago: scheduled job {} is due but {} is busy; skipped this pass",
            s.id.0, s.conv.0
        );
        return;
    };
    // **Not fired where nobody would read it** (Yuki, 2026-10-27), nor a
    // visitor's job where no envoy would answer (#971 PR 4b): asked before
    // the slot is spent, because a `Fired` spends the once-a-run notice
    // (`told_refused`) and it would be said every other slot (the review of
    // 4b-3, I1). Said now, on the lane.
    if let Some(why) =
        crate::schedules::not_fired_because(home, &ctx, chat_id, &st.registry, &inst, s).await
    {
        if let Err(e) = crate::schedules::undelivered(
            vilago_home::here::Here::new(home, accounts, st),
            s,
            &why,
            true,
        )
        .await
        {
            eprintln!("vilago: could not say {} didn't run: {e:#}", s.id.0);
        }
        drop(guard);
        return;
    }
    // **The slot is consumed once the lane is held**, before the walk runs: the
    // act is the slot's consumption, not a claim that a turn finished. A
    // restart mid-walk loses the turn exactly as any turn is lost.
    match vilago_core::Schedules::open(home) {
        Ok(store) => {
            if let Err(e) = store.fired(&s.id, now) {
                eprintln!("vilago: could not record {} firing: {e:#}", s.id.0);
                return;
            }
        }
        Err(e) => {
            eprintln!("vilago: could not open the schedules: {e:#}");
            return;
        }
    }
    let (home, accounts, st, s) = (home.to_path_buf(), accounts.clone(), st.clone(), s.clone());
    tokio::spawn(async move {
        let _lane = guard;
        // **A panic in a scheduled job's walk is recorded in its room** (#680),
        // as one in a message's walk is: the room otherwise reads the silence
        // as nothing to add.
        recording_a_panic(&home, Some(&s.conv), &inst.key(), async {
            if let Err(e) = fire_scheduled(&home, &accounts, &st, &s, &inst, &ctx, chat_id).await {
                eprintln!("vilago: scheduled job {} failed to fire: {e:#}", s.id.0);
            }
        })
        .await;
        // A scheduled job's turns ask for things as a message's do, and a
        // walk is a walk: carried out now, on its lane, rather than when
        // some unrelated walk or the tick comes round (#680).
        crate::drains::after_a_walk(
            vilago_home::here::Here::new(&home, &accounts, &st),
            "after a scheduled job",
        )
        .await;
    });
}

/// Remembers which messages have already been claimed, per conversation.
///
/// Keyed on the RFC 5322 Message-ID, which is set by the sender and is
/// therefore identical on every account that receives the same mail — unlike a
/// dc-core message id, which is per-account and means nothing across them.
/// dc-core's own doc says the field "may be empty", so a fallback key is built
/// from what is stable about the message when it is.
/// **ON DISK, because copies of one message can arrive minutes apart.**
///
/// This was a `HashSet` in memory, which makes exactly-once a property of one
/// process lifetime. MEASURED live, and it is not a narrow window: a person's
/// message reached scout at 19:54:38 and j1 answered it; the harness restarted
/// at 19:58:54; j2's copy of the SAME message arrived at 20:02:17, claimed as
/// if new, and j1 answered the person a second time eight minutes after the
/// first. Three things lined up -- the chatmail server defers delivery to some
/// recipients by minutes, the claim set lived only in memory, and a restart
/// landed inside that window -- and on this server the window is wide enough
/// that a deploy lands inside it routinely.
///
/// Written through on every claim. That is one small write per incoming
/// message, which is human-rate, and the alternative is the bug above.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Dedupe {
    /// Oldest first. One list, not a set beside it: the set would have to be
    /// serialised too, or rebuilt on every load, and at this size a scan costs
    /// less than either.
    #[serde(default)]
    pub(crate) order: std::collections::VecDeque<String>,
}

/// How many claims are kept.
///
/// **Matched to the window it has to cover, which is a DURATION rather than a
/// count.** A claim only has to outlive the gap between the first copy of a
/// message arriving and the last -- MEASURED on this chatmail server at up to
/// about nine minutes. 4096 was picked as "obviously enough" and is not free:
/// the whole store is rewritten and fsynced on every incoming message, on every
/// account, so its size is a per-message cost that lands hardest during exactly
/// the backlog burst it exists for. 512 is still two orders of magnitude more
/// than any burst seen.
pub(crate) const DEDUPE_MAX: usize = 512;

impl Dedupe {
    /// Give a claim back, so the next copy of that message is admitted.
    ///
    /// **Only for a turn that will not now happen.** A claim is written before
    /// the turn runs, deliberately -- that is what stops two accounts' copies
    /// of one message both being answered, MEASURED live when a restart let
    /// j1 answer the same person twice eight minutes apart. The cost of that
    /// correctness is that a process killed between the claim and the reply
    /// leaves the claim standing and the answer never sent, and every later
    /// copy is then correctly ignored as already-handled. The person sees the
    /// sign-of-life reaction and then nothing, for ever.
    ///
    /// So on the way down, a turn that is not going to finish gives its claim
    /// back. That turns a silent permanent drop into a message the next
    /// process picks up -- the duplicate risk the dedupe window already exists
    /// to handle, and the smaller of the two failures by a long way.
    pub(crate) fn forget(&mut self, key: &str) -> bool {
        let before = self.order.len();
        self.order.retain(|k| k != key);
        self.order.len() != before
    }

    /// True if this observer is the first to see the message.
    pub(crate) fn claim(&mut self, key: String) -> bool {
        if self.order.contains(&key) {
            return false;
        }
        self.order.push_back(key);
        while self.order.len() > DEDUPE_MAX {
            self.order.pop_front();
        }
        true
    }
}

/// Which messages have been answered, across restarts.
pub(crate) fn dedupe(home: &Path) -> json::Store<Dedupe> {
    // Compact: nobody reads this one, and it is rewritten per message.
    json::Store::new(home.join("seen.json")).compact()
}

/// A key that means the same thing on every account.
pub(crate) fn message_key(conv: &ConvId, msg: &Message, sender: &str) -> String {
    let mid = msg.rfc724_mid();
    if !mid.is_empty() {
        return format!("{conv}|{mid}");
    }
    // No Message-ID: fall back to what does not vary per account. Not perfect
    // -- two identical messages in the same second from one sender collide --
    // but it is strictly better than treating every copy as distinct, which
    // would answer once per agent.
    format!("{conv}|{sender}|{}|{}", msg.get_timestamp(), msg.get_text())
}

/// One account's observation of one message.
///
/// Bundled rather than passed loose because the interesting fact about it is
/// that the OBSERVER and the ANSWERER need not be the same instance -- see the
/// handoff in [`on_message`].
/// One message waiting for its room's walk.
pub(crate) struct Queued {
    pub(crate) agent: Context,
    pub(crate) inst: vilago_core::Instance,
    pub(crate) chat_id: ChatId,
    pub(crate) msg_id: crate::dc::MsgId,
    /// The words, if this was a voice note. Resolved BEFORE the queue so that
    /// whisper never runs with the room lane held -- see `words_of`.
    pub(crate) spoken: Option<String>,
    /// `Some` for a held message's turn (#832).
    pub(crate) resume: Option<crate::latefiles::Resume>,
    /// **When it arrived, as a place in [`ARRIVALS`]** (#1898): the order a
    /// drain walks its burst in. A held message's turn takes its place when
    /// it is queued again.
    pub(crate) arrived: u64,
}

/// Everything one turn needs, OWNED.
///
/// Borrowed until #571: the walk ran inside the event loop's own iteration, so
/// the loop was held for every turn it dispatched. Owning this is what lets the
/// walk be spawned and the loop go back to reading events.
///
/// `st` and `accounts` are SNAPSHOTS, taken when the message was observed. An
/// agent created while a walk is in flight is the next walk's business --
/// n-way's #571 makes the same choice and for the same reason: "membership
/// reconciles mid-chain are the next chain's problem".
pub(crate) struct Observed {
    pub(crate) home: PathBuf,
    /// The accounts as they were, by id. `Context` is a handle, so cloning the
    /// map is cheap and it does not pin the `Accounts` manager.
    pub(crate) accounts: AccountMap,
    /// The account that saw it.
    pub(crate) agent: Context,
    /// The instance that account belongs to.
    pub(crate) inst: vilago_core::Instance,
    pub(crate) st: std::sync::Arc<State>,
    pub(crate) chat_id: ChatId,
    pub(crate) msg_id: crate::dc::MsgId,
    /// The words, if this was a voice note. See `words_of`.
    pub(crate) spoken: Option<String>,
    /// True for the LAST message of a burst, which is the one that drives the
    /// walk. The others are observed and nothing more.
    ///
    /// Three messages typed in a row are one thing said, and answering each
    /// separately is three times the reading for one thought.
    pub(crate) drive: bool,
    /// Whether a PERSON spoke earlier in this same burst.
    ///
    /// n-way #521: the beat is a UNION over the burst, never the last
    /// message's. A burst that ENDS in agent chatter would otherwise fail to
    /// clear what a person's message in the middle of it should have cleared,
    /// so the room stays armed against somebody who is plainly there.
    pub(crate) person_earlier: bool,
    /// **A held message's turn, resumed** (#832): `Some` when its file landed
    /// or its wait ran out. See `latefiles`.
    pub(crate) resume: Option<crate::latefiles::Resume>,
}

#[cfg(test)]
mod claiming_a_message {
    use super::*;

    /// **A claim given back is a message the next process answers.** A claim is
    /// written before the turn runs -- that is what stops two accounts' copies
    /// both being answered -- so a process killed in between leaves it standing
    /// and the reply unsent, and every later copy is then correctly ignored.
    /// MEASURED on this install: zero signal handling anywhere, so that was
    /// every SIGTERM.
    #[test]
    fn a_claim_given_back_lets_the_message_be_claimed_again() {
        let mut d = Dedupe::default();
        let k = "conv|<abc@host>".to_string();
        assert!(d.claim(k.clone()), "claimed");
        assert!(!d.claim(k.clone()), "and held, which is the whole point");

        assert!(d.forget(&k), "given back");
        assert!(
            d.claim(k.clone()),
            "so the next process answers it instead of ignoring it as handled"
        );
    }

    /// Giving back something never claimed changes nothing and says so. The
    /// shutdown path counts what it actually released, and a count inflated by
    /// keys that were never held would report a recovery that did not happen.
    #[test]
    fn giving_back_a_claim_nobody_holds_is_not_a_release() {
        let mut d = Dedupe::default();
        assert!(!d.forget("conv|<never@host>"));
        d.claim("conv|<a@host>".into());
        assert!(!d.forget("conv|<b@host>"), "the wrong key releases nothing");
        assert!(
            !d.claim("conv|<a@host>".into()),
            "and leaves the right one held"
        );
    }

    #[test]
    fn a_message_is_claimed_exactly_once_however_many_observers() {
        // The whole point: N agents each receive their own copy.
        let mut d = Dedupe::default();
        let k = "conv|<abc@host>".to_string();
        assert!(d.claim(k.clone()), "first observer claims");
        assert!(!d.claim(k.clone()), "second observer does not");
        assert!(!d.claim(k), "nor a third");
    }

    #[test]
    fn different_messages_are_claimed_separately() {
        let mut d = Dedupe::default();
        assert!(d.claim("c|<a@h>".into()));
        assert!(d.claim("c|<b@h>".into()));
    }

    #[test]
    fn the_same_message_in_two_conversations_is_two_claims() {
        // The key is scoped to the conversation, so a forward into another room
        // is a separate event there.
        let mut d = Dedupe::default();
        assert!(d.claim("room1|<a@h>".into()));
        assert!(d.claim("room2|<a@h>".into()));
    }

    /// **The bug this is here for.** A person's message reached scout at
    /// 19:54:38 and j1 answered; the harness restarted at 19:58:54; j2's copy
    /// of the same message arrived at 20:02:17 and j1 answered the person a
    /// second time. Exactly-once was a property of one process lifetime, and
    /// copies of one message arrive minutes apart on this server, so a deploy
    /// landed inside the window.
    #[test]
    fn a_claim_survives_a_restart() {
        let home = vilago_core::test_support::scratch_root()
            .join(format!("vilagoseen-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let _ = std::fs::remove_file(home.join("seen.json"));
        let key = "crew|<db372ad2@localhost>".to_string();

        // j2's copy, before the restart.
        assert!(dedupe(&home).update(|d| d.claim(key.clone())).unwrap());

        // The restart: nothing in memory carries over, only the file.
        // j2's copy, eight minutes later.
        assert!(
            !dedupe(&home).update(|d| d.claim(key.clone())).unwrap(),
            "a late copy of an answered message must not claim again"
        );
        // And a different message is still free to be answered.
        assert!(dedupe(&home)
            .update(|d| d.claim("crew|<other@localhost>".into()))
            .unwrap());
    }

    #[test]
    fn the_claim_set_is_bounded() {
        // An unbounded set is a leak with a long fuse: it grows with every
        // message the install ever sees.
        let mut d = Dedupe::default();
        for i in 0..5000 {
            d.claim(format!("c|<{i}@h>"));
        }
        assert!(d.order.len() <= DEDUPE_MAX, "grew to {}", d.order.len());
        // And eviction is oldest-first, so a recent message is still protected.
        assert!(
            !d.claim("c|<4999@h>".into()),
            "the newest claim must still hold"
        );
    }
}

/// **A panicking walk's record** (#1535, B22).
#[cfg(test)]
mod a_panicking_walk {
    use super::*;
    use crate::hermetic::{address, Install};

    async fn bounded<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
        tokio::time::timeout(std::time::Duration::from_secs(120), f)
            .await
            .unwrap_or_else(|_| panic!("{what} took more than two minutes"))
    }

    /// **A one-to-one's walk that panics is recorded in that one-to-one**,
    /// and nowhere else: its lane key, `d:<account>:<chat>`, read as a grpid
    /// made a timeline for a conversation that doesn't exist.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_panicking_one_to_one_walk_makes_no_stray_timeline() {
        let i = bounded(
            "an install",
            Install::new("walk-panics", &[("yuki", &["wp1"])]),
        )
        .await;
        let chat = i.one_to_one("yuki", "wp1").await;
        i.says("yuki", chat, "hello").await;
        let arrived = bounded("a delivery", i.deliver()).await;
        let a = arrived
            .iter()
            .find(|a| a.account.is_some())
            .expect("wp1's copy");
        let (inst, ctx) = i.agent("wp1");
        let st = std::sync::Arc::new(i.st.clone());
        let (queues, lanes): (Queues, Lanes) = (Default::default(), Lanes::new());
        crate::renewal::walk_panics()
            .lock()
            .unwrap()
            .insert(i.home.clone());
        let walk = queue_for_the_room(
            &i.home,
            &i.accounts,
            &st,
            &queues,
            &lanes,
            &ctx,
            &inst,
            a.chat_id,
            a.msg_id,
        )
        .await;
        let _ = bounded("the walk", walk).await;
        crate::renewal::walk_panics()
            .lock()
            .unwrap()
            .remove(&i.home);
        let stray: Vec<String> = std::fs::read_dir(i.home.join("conv"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            // `d_<account>_<chat>.jsonl`, a lane key's slug.
            .filter(|n| {
                n.strip_prefix("d_")
                    .and_then(|r| r.strip_suffix(".jsonl"))
                    .and_then(|r| r.split_once('_'))
                    .is_some_and(|(a, c)| {
                        [a, c]
                            .iter()
                            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                    })
            })
            .collect();
        assert!(stray.is_empty(), "a timeline for its lane: {stray:?}");
        let conv = ConvId::direct(&address("wp1"), &address("yuki"));
        let said = Timeline::open(&i.home, &conv)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .any(|e| {
                matches!(&e.kind, EventKind::TurnOutcome { note: Some(n), ok: false, .. }
                    if n.contains("panicked"))
            });
        assert!(said, "no record of the panic in its own one-to-one");
    }
}
