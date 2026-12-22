//! **The loop's events** (#1696, architecture review W2 c): what
//! `serve::run_inner`'s loop does with each event dc-core raises on any of
//! the install's accounts, moved here from the loop as it was, in the same
//! order. [`on_event`] takes one event with what the loop handles it on
//! ([`Cx`]).
//!
//! In turn:
//! - a pending account's event, the owner arriving;
//! - nothing more for an account no agent has;
//! - a handshake on an agent an invite made;
//! - dc-core's errors, warnings and, when asked for, its Info;
//! - a visit that may have ended, and a chat awaiting acceptance;
//! - a file that landed after its message;
//! - an app's status update: a time zone, a board tap, any app's update;
//! - calls: one ringing, answered or ended;
//! - a message, queued for its room's walk.

use crate::accounts::AccountMap;
use crate::calls::take_or_decline_call;
use crate::calls::LiveCalls;
use crate::cli::Lanes;
use crate::dc::Accounts;
use crate::dc::EventType;
use crate::keys::follow_the_sender;
use crate::onboarding::accept_if_owned;
use crate::onboarding::accept_owned_requests;
use crate::onboarding::recheck_for;
use crate::onboarding::Recheck;
use crate::reviews::record_app_updates;
use crate::reviews::spawn_review_turn;
use crate::state::waiting;
use crate::state::State;
use crate::walk::queue_for_the_room;
use crate::walk::Queues;
use std::path::Path;
use std::sync::Arc;

/// **What an event is handled on**: the loop's own accounts, state and
/// snapshot, which an event may change, what its walks queue on, and the
/// calls in flight.
pub(crate) struct Cx<'a> {
    pub(crate) home: &'a Path,
    pub(crate) accounts: &'a Accounts,
    pub(crate) accts: &'a mut AccountMap,
    pub(crate) st: &'a mut Arc<State>,
    pub(crate) queues: &'a Queues,
    pub(crate) lanes: &'a Lanes,
    pub(crate) live_calls: &'a LiveCalls,
    /// dc-core's Info said too (`VILAGO_TRANSPORT_LOG`), read once at boot.
    pub(crate) transport_log: bool,
}

/// **One event, handled**: the loop's body after it takes the event, as it
/// was. Where the loop went on to the next event, this returns.
pub(crate) async fn on_event(
    cx: Cx<'_>,
    ev: crate::dc::Event,
) -> Option<tokio::task::JoinHandle<()>> {
    let Cx {
        home,
        accounts,
        accts,
        st,
        queues,
        lanes,
        live_calls,
        transport_log,
    } = cx;
    // **A scan that finishes on a pending account is the owner arriving.**
    // Handled BEFORE the registry lookup, which returns `None` for an
    // account that is not in it and would drop this event.
    //
    // **The registry first, in memory** (#678): `waiting` reads a file,
    // and this runs for every event of every account -- dc-core's Info
    // among them, thousands per IDLE cycle. An account an agent has is
    // never pending (`waiting` leaves it out), so an agent's own events,
    // nearly all of them, never reach the read.
    if st.registry.instance_for_account(ev.id).is_none()
        && waiting(home, &st.registry)
            .pending_accounts
            .contains(&ev.id)
    {
        crate::onboarding::on_pending_event(home, accounts, accts, st, &ev).await;
        return None;
    }
    let inst = st.registry.instance_for_account(ev.id).cloned()?;
    // **A handshake on an agent an invite made, after its person
    // joined** (#686): nobody is admitted, and the operator is told.
    if matches!(
        ev.typ,
        EventType::SecurejoinInviterProgress { progress: 1000, .. }
    ) {
        if let Err(e) = crate::inviting::after_use(home, accounts, st, ev.id, &ev.typ).await {
            eprintln!(
                "vilago: could not read a handshake on {}: {e:#}",
                inst.key()
            );
        }
    }
    let ctx = match accounts.get_account(inst.account) {
        Some(c) => c,
        None => return None,
    };
    // dc-core's own errors and warnings, which this loop used to drop.
    // A harness that cannot see its own transport failing is how a
    // multi-minute fetch delay stayed invisible: every symptom showed up as
    // a late message, and nothing said the connection was unhappy.
    // VILAGO_TRANSPORT_LOG=1 adds the chatty Info stream, which is where
    // IDLE and fetch decisions are reported.
    match &ev.typ {
        EventType::Error(m) => eprintln!("dc[{}]: error: {m}", ev.id),
        EventType::Warning(m) => eprintln!("dc[{}]: warning: {m}", ev.id),
        EventType::ConnectivityChanged => {
            println!("dc[{}]: connectivity changed", ev.id)
        }
        EventType::Info(m) if transport_log => {
            println!("dc[{}]: {m}", ev.id)
        }
        _ => {}
    }

    // A chat still awaiting acceptance is announced here: a new group's
    // `ChatModified`, and `MsgsChanged` for later messages in a chat not yet
    // accepted -- which are not `IncomingMsg`. (The first message in a chat
    // dc-core just created is `IncomingMsg`, and `on_message` accepts it.)
    // The one chat the event names is rechecked, and every chat only when
    // it names none (#360: every send emits one of these).
    // **A visit may have ended** (#971 §2.4): a member left, was
    // removed or was added again -- that group looked at now, not only on
    // the tick.
    crate::visiting::on_event(home, accts, st, ev.id, &ev.typ).await;
    // **And a personal group's turn with the share folder stopped, when
    // anyone else joins** (#1644).
    crate::turn_spawned::on_members_changed(home, accts, &st.registry, ev.id, &ev.typ).await;
    recheck_the_chats(&ctx, &inst, &st.registry, &ev.typ).await;
    // **A download that finished after its message was recorded.**
    // `download_full` emits exactly this when the state changes, so the
    // bytes landing is an event rather than something to poll for.
    //
    // **Spawned, not awaited** (LLD §6): the loop below is the one task
    // that reads EVERY account's events, and a copy of up to 50 MiB with
    // an fsync in it would stall every conversation on the install for
    // that long. The same reasoning that moved the board-card refresh off
    // this loop (#441). Two accounts' events for one message can now run
    // at once; the copy single-flights (`copy_once`) and readers fold
    // multiple `Arrived` events (`Copied::better`).
    //
    // **And a turn waiting for the file runs** (#832, `latefiles`).
    if let EventType::MsgsChanged { msg_id, .. } = ev.typ {
        let (h2, c2, s2) = (home.to_path_buf(), ctx.clone(), st.clone());
        let (a2, q2, l2) = (accts.clone(), queues.clone(), lanes.clone());
        tokio::spawn(async move {
            // **An edit that writes a secret key in** is deleted (#2112 PR D).
            crate::inbound::secret_key_edited_in(&h2, &s2.registry, &c2, msg_id).await;
            let _ = crate::latefiles::file_landed(&h2, &a2, &s2, &q2, &l2, &c2, msg_id).await;
        });
    }
    // A tap on the board card arrives as a status update, not a message.
    if let EventType::WebxdcStatusUpdate { msg_id, .. } = ev.typ {
        // **A device's time zone** (#825), from any app in a person's 1:1
        // with their own agent. Its own cursor, so it reads beside the
        // board's and `record_app_updates`'s rather than taking from them.
        if let Err(e) =
            crate::zone_reports::record_zone_reports(home, accts, &st.registry, ev.id, msg_id).await
        {
            eprintln!("vilago: could not read a zone report: {e:#}");
        }
        // **A board card's, off the loop** (#681): a tap applies rows,
        // refreshes cards and wakes agents, and the loop was held for it.
        // Recognised here, handled in its own task.
        let _ = crate::board::hand_off_tap(
            vilago_home::here::Here::new(home, accts, st),
            ev.id,
            msg_id,
        );
        // **And every OTHER app in the room.** This handler used to be the
        // board's alone: it looked the message up in the card index and
        // returned early when it was not there, so every update from every
        // other webXDC arrived, was recognised, and was discarded.
        match record_app_updates(home, accts, &st.registry, ev.id, msg_id).await {
            Err(e) => eprintln!("vilago: could not record an app update: {e:#}"),
            // **A review coming back is a turn for the agent that sent the
            // file**, and until this it was not: the comments were recorded
            // and then sat there until somebody next typed in the chat.
            Ok(wakes) => {
                for wake in wakes {
                    spawn_review_turn(home, accts, st, lanes, wake).await;
                }
            }
        }
        return None;
    }
    // **Calls, before messages, and off the lane.** A call has a
    // 120-second ring window and a room lane can be held for a
    // multi-minute turn, so queueing one behind the other is how a phone
    // rings out while the harness is busy being correct about chat.
    if let EventType::IncomingCall {
        msg_id,
        chat_id,
        ref place_call_info,
        has_video,
        ..
    } = ev.typ
    {
        if let Err(e) = take_or_decline_call(
            home,
            st,
            &inst,
            accts,
            &ctx,
            msg_id,
            chat_id,
            place_call_info,
            has_video,
            live_calls,
        )
        .await
        {
            eprintln!("vilago: could not answer or decline a call: {e:#}");
        }
        return None;
    }
    // **The person picked up a call their agent placed** (#935): their
    // SDP answer, to the task that rang them.
    if let EventType::OutgoingCallAccepted {
        msg_id,
        ref accept_call_info,
        ..
    } = ev.typ
    {
        if !crate::calls::placed_call_answered(home, ctx.get_id(), msg_id, accept_call_info.clone())
        {
            println!("vilago: an answer arrived for a call that is not ringing any more");
        }
        return None;
    }
    // The caller put the phone down. Without this the vendor's session
    // stays up talking to nobody, and it is billed by the minute.
    if let EventType::CallEnded { msg_id, .. } = ev.typ {
        // A call this agent placed first (#935): those are keyed by account
        // too, so one cannot end another account's call with the same id.
        if crate::calls::placed_call_ended(home, ctx.get_id(), msg_id) {
            return None;
        }
        crate::calls::hang_up(live_calls, ctx.get_id(), msg_id);
        return None;
    }
    let EventType::IncomingMsg { chat_id, msg_id } = ev.typ else {
        return None;
    };
    // **Before the walk**, so the turn it composes knows the sender by
    // the address they now send from.
    follow_the_sender(home, &ctx, msg_id, st).await;
    Some(queue_for_the_room(home, accts, st, queues, lanes, &ctx, &inst, chat_id, msg_id).await)
}

/// **A chat awaiting acceptance, rechecked** on the event that names it: the
/// one chat, or every chat when it names none. The loop's step, and the
/// hermetic tests' when they hand on what was sent (#1696).
pub(crate) async fn recheck_the_chats(
    ctx: &crate::dc::Context,
    inst: &vilago_core::Instance,
    registry: &vilago_core::Humans,
    typ: &EventType,
) {
    match recheck_for(typ) {
        Recheck::Nothing => {}
        // Said when it fails (#675): this is how a chat left as a contact
        // request -- the `Blocked::Request` trap in AGENTS.md -- is put
        // right, and a failure here used to leave no trace.
        Recheck::One(id) => {
            if let Err(e) = accept_if_owned(ctx, inst, registry, id).await {
                eprintln!("vilago: {} could not recheck chat {id}: {e:#}", inst.key());
            }
        }
        Recheck::All => {
            if let Err(e) = accept_owned_requests(ctx, inst, registry).await {
                eprintln!("vilago: {} could not recheck its chats: {e:#}", inst.key());
            }
        }
    }
}
