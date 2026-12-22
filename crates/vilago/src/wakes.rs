//! **Wakes** (#1599): telling whose row ended, delivering the wakes that
//! follow, and the wakes held back until a row's own turn has run. Moved from
//! `work.rs`, which re-exports what the rest of the crate names.

use crate::accounts::AccountMap;
use crate::board::refresh_board;
use crate::board::refresh_seat_card;
use crate::board::wake_cursor;
use crate::dc::Context;
use crate::rooms::seat_of;
use crate::state::State;
use crate::work::{
    last_said, logged, result_line, said_under_its_line, work_each_room, Again, Posted, Work,
    AFTER_ITS_LINE, WAKE_LANE,
};
use anyhow::Result;
use std::path::Path;
use vilago_core::json;
use vilago_core::Actor;
use vilago_core::ConvId;
use vilago_core::EventKind;
use vilago_core::InstanceKey;
use vilago_core::Rung;
use vilago_core::Timeline;
use vilago_home::here::Here;

/// Whether an agent's own seat card should announce this row's movement.
///
/// **The row's own board announces it; the seat repeats it only if it is a
/// different chat.** In a one-to-one the room board and the seat card are the
/// SAME card -- both key off `by_conv[slug]` -- and an update carrying `href`
/// is exempt from dc-core's overwrite of consecutive info messages, so a row
/// covered by both passes lands twice. A call is exactly that overlap: always
/// a one-to-one, rows posted by the agent whose seat it is. Two rows read as
/// four messages, in the change that exists to make them appear at all.
///
/// **Nor when the person is in the row's chat** (#576, Yuki): they saw the
/// line there, and the same line in their one-to-one read as the work
/// happening in two places. It is still said here when the row lives in a
/// chat they are not in, where this is the only line they get. The seat and
/// the row's chat are compared by the names they go by now
/// ([`vilago_core::Humans::current_name`]).
pub(crate) fn seat_announces(
    row: &vilago_core::Row,
    me: &vilago_core::Party,
    seat: Option<&ConvId>,
    names: &vilago_core::Humans,
    person_sees_it: bool,
) -> bool {
    let concerns_me = row.addressee == *me || row.poster.as_ref() == Some(me);
    let elsewhere = seat.map(|s| names.current_name(s)) != Some(names.current_name(&row.origin));
    concerns_me && elsewhere && !person_sees_it
}

/// **Which board one transition belongs on.**
///
/// The row's origin, not the conversation the act was made in. Those are the
/// same thing only while acts happen where their rows live, and they do not:
/// a card tap is applied wherever the tapper has a card open, and an agent
/// with a board of its own has one in a chat nobody else is in. Reading the
/// act's own conversation would put a row's movement on a board belonging to
/// whoever last touched it -- or, for a private chat, on no board at all.
///
/// `None` for a transition whose row cannot be seen, which is the same answer
/// every other caller gives a row it cannot name.
pub(crate) fn board_of(rows: &[vilago_core::Row], t: &vilago_core::Transition) -> Option<ConvId> {
    rows.iter().find(|r| r.id == t.id).map(|r| r.origin.clone())
}

/// Which ended rows' notes have been said in a one-to-one (#925), by
/// transition: claimed before each is sent, and pruned below the wake cursor
/// a pass starts from, which no later pass looks behind.
fn told_results(home: &Path) -> vilago_core::json::Store<std::collections::BTreeSet<u64>> {
    vilago_core::json::Store::new(home.join("told-results.json"))
}

/// **A row its person asked for, ended in their own one-to-one, is said
/// there** (#925, #963): "✅ Tri - j3 finished \"find the link\": <the
/// note> (#t129)", from the one-to-one's agent -- naming the agent that did
/// it as the room does (#1330).
///
/// A work turn posts no message (see `work_turn`), so what it found went to
/// the row's close note and the board -- the Tasks app -- and nowhere a person
/// reads a chat. MEASURED on base, 2026-10-08: j3 put the Spotify sign-in link
/// Yuki was waiting for in #t129's close note, and Yuki never saw it (Yuki chose
/// this over posting the turn's own reply, or a prompt-only rule).
///
/// Only when all of these hold, so a group and a person's own doing stay quiet:
/// - the act ENDED the row -- done, failed or declined; never cancelled, which
///   a person asked for and knows of -- **or waits for their reply** (#1337),
///   which asks them for what it needs, and rings nobody;
/// - an agent made it, not the person;
/// - it carries a note;
/// - the row is for a person and was asked in that person's own one-to-one
///   with one of their agents -- which is who says it, though another agent
///   may have done the work.
///
/// **Claimed before it is sent**, as a send is everywhere since #881: a pass
/// that dies between the two loses the line rather than saying it twice.
///
/// **Under its row's line, only the summary** (#1495; Yuki, 2026-11-08): when
/// this pass put the row's info line in that chat -- `posted`, by
/// [`vilago_board::row_anchor`] -- tapping the line opens the notes, so the
/// text says the note's summary, not the note ([`said_under_its_line`]).
/// **Bare, with no marker or title, only directly under its own line**: the
/// last line the pass put there, for the row's last act said. Any other row
/// with a line there gets its summary with its marker and title, since a
/// bare one would read as the last line's (deploy's review, N1). **Sent a
/// moment after** ([`AFTER_ITS_LINE`]), so it lands below the lines, the bare
/// one first. Without a line the result is said whole, as it always was,
/// since it is all they get.
async fn tell_whose_row_ended(
    at: Here<'_>,
    batch: &[vilago_core::Transition],
    rows: &[vilago_core::Row],
    from: u64,
    posted: &Posted,
) {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    use vilago_core::{ForWhom, Party, TaskAct};
    let told = told_results(home);
    let mut ring_now = false;
    // **Said after the board's lines have gone** (#1495), off the wake lane:
    // whether it is bare, and what to send where.
    let mut below: Vec<(
        bool,
        Context,
        crate::dc::ChatId,
        String,
        vilago_core::TaskId,
    )> = Vec::new();
    for t in batch {
        let word = match &t.act {
            TaskAct::Closed { .. } => "done",
            TaskAct::Failed { .. } => "failed",
            TaskAct::Declined { .. } => "declined",
            TaskAct::Waiting { .. } => "waiting",
            _ => continue,
        };
        let note = match &t.act {
            TaskAct::Waiting { what, .. } => Some(what.as_str()),
            act => act.note(),
        };
        let Some(note) = note.map(str::trim).filter(|n| !n.is_empty()) else {
            continue;
        };
        let Some(Party::Agent { instance: by }) = &t.by else {
            continue;
        };
        let Some(row) = rows.iter().find(|r| r.id == t.id) else {
            continue;
        };
        // **Not a person's own item** (#1022 review I2): an agent ends one
        // only by recording the answer its person gave it, which is theirs,
        // not a result to say back to them.
        if row.kind.is_a_persons() {
            continue;
        }
        let Some(ForWhom::Person { human, .. }) = &row.for_whom else {
            continue;
        };
        let Some(inst) =
            st.registry.instances.iter().find(|i| {
                i.human == *human && st.registry.is_own_one_to_one(&row.origin, &i.key())
            })
        else {
            continue;
        };
        // **Unnamed when it is the agent's own** (#1068).
        let named = (*by != inst.key()).then(|| st.registry.shown(&by.agent));
        let anchor = vilago_board::row_anchor(&t.id);
        let here = posted.get(&st.registry.current_name(&row.origin));
        let lined = here.is_some_and(|l| l.contains(&anchor));
        let bare = here.and_then(|l| l.last()) == Some(&anchor) && last_said(batch, t);
        let line = if !lined {
            result_line(named.as_deref(), &t.act, row.headline(), note)
        } else if bare {
            said_under_its_line(&t.act, note)
        } else {
            said_under_its_line(&t.act, note)
                .and_then(|said| result_line(named.as_deref(), &t.act, row.headline(), &said))
        };
        let Some(line) = line else {
            continue;
        };
        let first = told.update(|s| s.insert(t.seq)).unwrap_or(false);
        if !first {
            continue;
        }
        // **And a call, when they asked to be rung for it** (#935 piece 3):
        // beside the line, which stays the written record. The call keeps
        // their quiet hours and the daily cap (`place_calls`).
        if word != "waiting"
            && matches!(
                &row.for_whom,
                Some(ForWhom::Person {
                    call_when_done: true,
                    ..
                })
            )
        {
            let what: String = row
                .title
                .clone()
                .unwrap_or_else(|| row.pointer.0.clone())
                .chars()
                .take(80)
                .collect();
            let ended = match word {
                "done" => "it's done",
                "failed" => "it failed",
                _ => "it was declined",
            };
            let asked = vilago_core::callrequests::Asked {
                about: format!("{what}: {ended}"),
                brief: note.to_string(),
                in_person: false,
                written: true,
                row: Some(row.id.clone()),
            };
            match vilago_core::callrequests::CallRequests::open(home).and_then(|c| {
                c.request(
                    human,
                    &inst.agent,
                    &row.origin,
                    &vilago_core::TurnId::generated("a row ended"),
                    asked,
                )
            }) {
                Ok(_) => ring_now = true,
                Err(e) => eprintln!("vilago: could not ask to ring about #{}: {e:#}", t.id.0),
            }
        }
        match crate::reviews::reach_room(accounts, st, &row.origin, &inst.agent).await {
            Ok((ctx, chat, _)) if lined => below.push((bare, ctx, chat, line, t.id.clone())),
            Ok((ctx, chat, _)) => {
                if let Err(e) = crate::dc::send_text(&ctx, chat, line).await {
                    eprintln!("vilago: could not say how #{} ended: {e:#}", t.id.0);
                }
            }
            Err(e) => eprintln!(
                "vilago: could not reach {} to say how #{} ended: {e:#}",
                row.origin.0, t.id.0
            ),
        }
    }
    // **Not held under the wake lane**: the wait is for dc-core's SMTP loop,
    // and every other room's wakes would wait with it.
    if !below.is_empty() {
        // The bare one straight under its line; at most one per chat.
        below.sort_by_key(|(bare, ..)| !*bare);
        tokio::spawn(async move {
            tokio::time::sleep(AFTER_ITS_LINE).await;
            for (_, ctx, chat, line, id) in below {
                if let Err(e) = crate::dc::send_text(&ctx, chat, line).await {
                    eprintln!("vilago: could not say how #{} ended: {e:#}", id.0);
                }
            }
        });
    }
    let _ = told.update(|s| s.retain(|seq| *seq > from));
    // Rung now, not at the next drain: a row that ended is news now.
    if ring_now {
        if let Err(e) = crate::calls::place_calls(home, accounts, st).await {
            eprintln!("vilago: could not ring about rows that ended: {e:#}");
        }
    }
}

/// Tell whoever a moved task now concerns.
///
/// [`vilago_core::wakes_for`] decides **who and at what cost**; this does the
/// delivering, which is the half that needs dc-core. The split is deliberate:
/// the decision is a fold over the store and is tested without a box, and this
/// function contains no policy at all.
/// **Returns a BOXED future, and that is load bearing rather than style.**
///
/// A work turn delivers wakes, and a wake now starts a work turn, so the two
/// futures contain each other and the compiler cannot prove either `Send`
/// through the cycle -- it is an infinite type. Erasing this one to
/// `dyn Future + Send` terminates it: `work_turn` awaits a concrete boxed type
/// that no longer mentions `work_turn`.
///
/// Boxing at the CALL site does not work, and the attempt is worth recording:
/// the coercion still has to prove the inner future `Send`, which is the thing
/// the cycle prevents. It has to be broken where a type is named.
pub(crate) fn deliver_wakes<'a>(
    home: &'a Path,
    accounts: &'a AccountMap,
    st: &'a State,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
    Box::pin(deliver_wakes_inner(Here::new(home, accounts, st)))
}

pub(crate) async fn deliver_wakes_inner(at: Here<'_>) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let _lane = WAKE_LANE.lock(home.to_path_buf()).await;
    let Some(Batch {
        from,
        all,
        rows,
        batch,
        high,
    }) = moves_since_the_cursor(home)?
    else {
        return Ok(());
    };
    let RoomBoards {
        touched,
        pair_lines,
        mut posted,
    } = refresh_room_boards(at, &batch, &rows).await;
    refresh_items_boards(at, &batch, &rows, &touched).await;
    refresh_concerned_seats(at, &batch, &rows, &pair_lines, &mut posted).await;

    // **A row its person asked for, ended in their own one-to-one, is said
    // there** (#925), after the boards -- the room's and the seats', whose
    // lines it is said under (#1495) -- and before the wakes.
    tell_whose_row_ended(at, &batch, &rows, from, &posted).await;

    hand_out_wakes(home, accounts, st, &batch, &all, &rows).await?;
    // **And a round for every end in the batch** (#884 PR 2), after the
    // glances: an agent hears a row ended through the round, not the wake.
    // Queued, not awaited -- the checks are model calls.
    crate::next_steps::queue(home, accounts, st, &batch, &rows);
    wake_cursor(home).update(|c| *c = (*c).max(high))?;
    Ok(())
}

/// **The moves a wake pass delivers** (#1699): the batch since the cursor,
/// with every transition and row it's read against, where the cursor was, and
/// the highest seq in it.
struct Batch {
    from: u64,
    all: Vec<vilago_core::Transition>,
    rows: Vec<vilago_core::Row>,
    batch: Vec<vilago_core::Transition>,
    high: u64,
}

/// **The moves since the wake cursor** (#1699), after a child's end has
/// settled its item and a repeat's next is made: `None` when there's nothing
/// new and nothing held.
fn moves_since_the_cursor(home: &Path) -> Result<Option<Batch>> {
    let tasks = vilago_core::Tasks::open(home)?;
    let from = wake_cursor(home).load();
    let waiting = held_wakes(home).load();
    // **Nothing new and nothing held: done before reading the store** (#363).
    // This runs after every walk and on every housekeeping tick, and the tip
    // is cached, where `all()` folds every transition ever written.
    if tasks.tip()? <= from && waiting.is_empty() {
        return Ok(None);
    }
    // **A sweep** (#1022): the moves since the cursor, whoever they concern.
    let mut swept = tasks.sweep(vilago_core::Sweep::Wakes)?;
    // **A child's end settles the item it works** (#1022 PR 7), before the
    // next of a repeat is made, so an item an agent finished makes its next
    // in this pass. When it settled any, they are swept in.
    let fresh: Vec<_> = swept.all.iter().filter(|t| t.seq > from).cloned().collect();
    match crate::handing::settle_parents(&tasks, &fresh, &swept.rows) {
        Ok(0) => {}
        Ok(_) => swept = tasks.sweep(vilago_core::Sweep::Wakes)?,
        Err(e) => eprintln!("vilago: could not settle an item an agent worked: {e:#}"),
    }
    // **Done on a repeating item makes the next** (#1022 PR 5), here, where
    // every way a row closes passes. When it made any, they are swept in, so
    // their boards move with this batch. A failure here holds no wake back.
    match crate::repeats::make_the_next(&tasks, &swept.rows) {
        Ok(0) => {}
        Ok(_) => swept = tasks.sweep(vilago_core::Sweep::Wakes)?,
        Err(e) => eprintln!("vilago: could not make the next of a repeat: {e:#}"),
    }
    let vilago_core::Swept { all, rows } = swept;
    let batch: Vec<_> = all.iter().filter(|t| t.seq > from).cloned().collect();
    if batch.is_empty() && waiting.is_empty() {
        return Ok(None);
    }
    let high = batch.iter().map(|t| t.seq).max().unwrap_or(from);
    Ok(Some(Batch {
        from,
        all,
        rows,
        batch,
        high,
    }))
}

/// **What the room boards' pass leaves the passes after it** (#1699).
struct RoomBoards {
    /// The rooms whose boards moved.
    touched: std::collections::BTreeSet<ConvId>,
    /// What moved on a pair's row, for its people's seat cards.
    pair_lines: std::collections::BTreeMap<InstanceKey, Vec<vilago_board::Move>>,
    /// The lines put in each chat so far.
    posted: Posted,
}

/// **Each room's board, for what moved on its rows** (#1699), before any
/// wake goes out.
// The moved code borrows what are references here; kept as it was.
#[allow(clippy::needless_borrow)]
async fn refresh_room_boards(
    at: Here<'_>,
    batch: &[vilago_core::Transition],
    rows: &[vilago_core::Row],
) -> RoomBoards {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    // The card is refreshed BEFORE any wake goes out. A wake says "look", and
    // a surface that has not caught up yet would show the reader the state
    // they already knew.
    // **Which board a transition belongs on is the ROW's question, not the
    // transition's.** This mapped each act to the conversation it was made in,
    // which is right only while acts are made where their rows live. They are
    // not: a tap is applied wherever the tapper has a card open, and an agent
    // with a board of its own has one in a chat that is nobody else's. Mapped
    // through the row to `Row::origin`, the board that moves is the board of
    // the room the row belongs to.
    let touched: std::collections::BTreeSet<ConvId> =
        batch.iter().filter_map(|t| board_of(&rows, t)).collect();
    // **A pair's row has no card of its own** (#1022 PR 6): what moved on it
    // is said on each of its two people's first seat cards, below.
    let mut pair_lines: std::collections::BTreeMap<InstanceKey, Vec<vilago_board::Move>> =
        Default::default();
    // **Every line this pass puts in each chat, in the order they go**
    // (#1495), by the name the chat goes by now: the board's here, and the
    // seat cards' below. A result is said under them once both have gone.
    let mut posted: Posted = Default::default();
    for conv in &touched {
        // Only what moved on THIS board. A task asked for here and closed
        // elsewhere still belongs here; what it must not do is appear on two.
        let here: Vec<_> = batch
            .iter()
            .filter(|t| board_of(&rows, t).as_ref() == Some(conv))
            .cloned()
            .collect();
        // **A seat's row its person is no longer on** (the final review's I5,
        // #1072): a handed repeat's next is its holder's own, raised in the
        // seat of whoever gave the first. Its moves are told to its parties,
        // as a pair's are -- never in that seat.
        let owner = st.registry.seat_owner(conv);
        let (here, away): (Vec<_>, Vec<_>) = here.into_iter().partition(|t| {
            conv.people().is_none()
                && owner.as_ref().is_none_or(|o| {
                    rows.iter()
                        .find(|r| r.id == t.id)
                        .is_none_or(|r| vilago_core::parties(r).contains(o))
                })
        });
        // **Told to its parties now** (the final review's I1): who gave it and
        // who has it -- not the two people its origin names.
        if !away.is_empty() {
            let mut told: std::collections::BTreeMap<
                vilago_core::HumanId,
                Vec<vilago_core::Transition>,
            > = Default::default();
            for t in &away {
                if let Some(r) = rows.iter().find(|r| r.id == t.id) {
                    for h in vilago_core::parties(r) {
                        told.entry(h).or_default().push(t.clone());
                    }
                }
            }
            for (h, theirs) in told {
                if let Some(first) = st.registry.first_agent_of(&h) {
                    // Said on that agent's seat card, its one-to-one with
                    // them, where it goes unnamed (#1068).
                    let own = vilago_core::Party::Agent {
                        instance: first.key(),
                    };
                    let line = vilago_board::moved(&theirs, &rows, &st.registry, Some(&own));
                    pair_lines.entry(first.key()).or_default().extend(line);
                }
            }
        }
        if conv.people().is_some() {
            continue;
        }
        // **A one-to-one's agent goes unnamed in it** (#1068; Yuki,
        // 2026-10-15): "Finished: …". A group names everyone.
        let own = st
            .registry
            .agent_of_one_to_one(conv)
            .map(|i| vilago_core::Party::Agent { instance: i.key() });
        let line = vilago_board::moved(&here, &rows, &st.registry, own.as_ref());
        match refresh_board(home, accounts, st, conv, &line).await {
            // **Which rows this chat now has a line for** (#1495): a result
            // said under its row's own line says only its summary.
            Ok(true) => posted
                .entry(st.registry.current_name(conv))
                .or_default()
                .extend(line.iter().map(|m| m.anchor.clone())),
            Ok(false) => {}
            Err(e) => eprintln!("vilago: could not refresh the board in {}: {e:#}", conv.0),
        }
    }
    RoomBoards {
        touched,
        pair_lines,
        posted,
    }
}

/// **The item's card, for what moved on its children** (#1699): each one
/// the room boards' pass didn't move already.
async fn refresh_items_boards(
    at: Here<'_>,
    batch: &[vilago_core::Transition],
    rows: &[vilago_core::Row],
    touched: &std::collections::BTreeSet<ConvId>,
) {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    // **And a child's moves move its item's card** (#1022 PR 7, the final
    // review's I4), silently: who has it and how it stands are its facts.
    let parents: std::collections::BTreeSet<ConvId> = batch
        .iter()
        .filter_map(|t| rows.iter().find(|r| r.id == t.id))
        .filter_map(|r| r.parent.as_ref())
        .filter_map(|p| rows.iter().find(|r| &r.id == p))
        .map(|p| p.origin.clone())
        .filter(|o| o.people().is_none() && !touched.contains(o))
        .collect();
    for conv in &parents {
        if let Err(e) = refresh_board(home, accounts, st, conv, &[]).await {
            eprintln!("vilago: could not refresh the board in {}: {e:#}", conv.0);
        }
    }
}

/// **The seat card of every agent a moved row concerns** (#1699), with what
/// moved that it's a party to, and its lines added to `posted`.
// The moved code borrows what are references here; kept as it was.
#[allow(clippy::needless_borrow)]
async fn refresh_concerned_seats(
    at: Here<'_>,
    batch: &[vilago_core::Transition],
    rows: &[vilago_core::Row],
    pair_lines: &std::collections::BTreeMap<InstanceKey, Vec<vilago_board::Move>>,
    posted: &mut Posted,
) {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    // **Every agent a moved row concerns**, not only the ones being woken: a
    // row reassigned AWAY should leave the old holder's board, and a row
    // closed by somebody else should stop sitting on the poster's. Both are
    // glances, so this costs nobody a turn.
    let concerned: std::collections::BTreeSet<InstanceKey> = batch
        .iter()
        .filter_map(|t| rows.iter().find(|r| r.id == t.id))
        .flat_map(|r| [Some(&r.addressee), r.poster.as_ref()])
        .flatten()
        .filter_map(|p| match p {
            vilago_core::Party::Agent { instance } => Some(instance.clone()),
            vilago_core::Party::Human { .. } => None,
        })
        .chain(pair_lines.keys().cloned())
        // **A child's moves move its item's people's seat cards** (#1022 PR 7,
        // the final review's I4): who has it, and how it stands.
        .chain(
            batch
                .iter()
                .filter_map(|t| rows.iter().find(|r| r.id == t.id))
                .filter_map(|r| r.parent.as_ref())
                .filter_map(|p| rows.iter().find(|r| &r.id == p))
                .flat_map(vilago_core::parties)
                .filter_map(|h| st.registry.first_agent_of(&h).map(|i| i.key())),
        )
        // **A gift moves its people's seat cards** (deploy's review of #1047):
        // a room's gift, given or said not for me, is on both their lists,
        // and no agent of theirs need be party to it.
        .chain(
            batch
                .iter()
                .filter_map(|t| rows.iter().find(|r| r.id == t.id))
                .filter(|r| vilago_core::giver(r).is_some())
                .flat_map(vilago_core::parties)
                .filter_map(|h| st.registry.first_agent_of(&h).map(|i| i.key())),
        )
        .collect();
    for key in &concerned {
        // **What moved that this agent is a party to.** Not the whole batch:
        // a seat is one agent's board, and announcing another agent's row
        // there would be the same noise `refresh_board` avoids by scoping to a
        // room. A row it neither holds nor posted is not its news.
        let me = vilago_core::Party::Agent {
            instance: key.clone(),
        };
        // **Not what the room pass already said.** In a one-to-one the room
        // board and this seat card are the SAME card, keyed on the same
        // `by_conv[slug]`, and an update carrying `href` is exempt from
        // dc-core's overwrite -- so a row announced by both passes lands
        // twice. A call is always a one-to-one and its rows are posted by the
        // agent whose seat it is, which is precisely the overlap: two rows
        // would have read as four messages.
        //
        // The row's own board wins, because that is where the row lives. The
        // facts snapshot still goes out below either way, so what this drops
        // is a duplicate message and never state.
        let seat = seat_of(&st.registry, key);
        // Whether this agent's person is in each moved row's chat (#576).
        let inst = st.registry.instances.iter().find(|i| i.key() == *key);
        let mut sees: std::collections::BTreeMap<ConvId, bool> = Default::default();
        for r in batch
            .iter()
            .filter_map(|t| rows.iter().find(|r| r.id == t.id))
        {
            if sees.contains_key(&r.origin) {
                continue;
            }
            let there = match inst.and_then(|i| accounts.get(&i.account).map(|c| (i, c))) {
                Some((i, ctx)) => {
                    crate::rooms::person_is_in(ctx, &st.registry, &r.origin, &i.human).await
                }
                None => false,
            };
            sees.insert(r.origin.clone(), there);
        }
        let mine: Vec<_> = batch
            .iter()
            .filter(|t| {
                rows.iter().any(|r| {
                    r.id == t.id
                        // A pair's row is said by the pass above (#1022 PR 6).
                        && r.origin.people().is_none()
                        && seat_announces(
                            r,
                            &me,
                            seat.as_ref(),
                            &st.registry,
                            sees.get(&r.origin).copied().unwrap_or(false),
                        )
                })
            })
            .cloned()
            .collect();
        // A seat card is in the agent's one-to-one: unnamed there (#1068).
        let mut line = vilago_board::moved(&mine, &rows, &st.registry, Some(&me));
        line.extend(pair_lines.get(key).cloned().unwrap_or_default());
        match refresh_seat_card(home, accounts, &st.registry, key, &line).await {
            // **A seat card's lines are in its one-to-one too** (#1495): a
            // row from another chat, said there, lands between a row of this
            // one and its summary.
            Ok(()) => {
                if let Some(seat) = &seat {
                    posted
                        .entry(st.registry.current_name(seat))
                        .or_default()
                        .extend(line.iter().map(|m| m.anchor.clone()));
                }
            }
            Err(e) => eprintln!("vilago: could not refresh {key}'s own board: {e:#}"),
        }
    }
}

/// **The wakes for what moved** (#1699): rows released from what held them,
/// a work turn for each agent woken, and a line on the card for each person.
/// A held row leaves the hold once its wake has gone out.
// The moved code borrows what are references here; kept as it was.
#[allow(clippy::needless_borrow)]
async fn hand_out_wakes(
    home: &Path,
    accounts: &AccountMap,
    st: &State,
    batch: &[vilago_core::Transition],
    all: &[vilago_core::Transition],
    rows: &[vilago_core::Row],
) -> Result<()> {
    // **A row waits for the rows asked for before it on the same file.** What
    // is handed out is the fresh batch minus the rows something is still in
    // front of, plus the ones that were held and are now clear -- see
    // [`vilago_core::waiting_on`] for why the order is by ask and not by disk.
    let handing = release_and_hold(home, &batch, &all, &rows)?;
    // **The held rows whose wake didn't go out** (#1531, B9): kept in the
    // hold, and released again on the next pass. Every other one released
    // here leaves it once this pass is done.
    let mut not_out: std::collections::BTreeSet<vilago_core::TaskId> = Default::default();
    for wake in vilago_core::wakes_for(&handing, &rows) {
        // A human is woken through their PA: waking a person drives no turn,
        // and the PA is what puts it in front of them.
        let target = match &wake.who {
            vilago_core::Party::Agent { instance } => st
                .registry
                .instances
                .iter()
                .find(|i| i.key() == *instance)
                .cloned(),
            vilago_core::Party::Human { human } => st.registry.first_agent_of(human).cloned(),
        };
        let Some(target) = target else {
            eprintln!(
                "vilago: wake for {:?} has no instance to deliver to",
                wake.who
            );
            continue;
        };

        // **Where the woken party can be REACHED**, which is a question about
        // them and not about the row.
        //
        // It used to be the row's conversation, and that is right only while
        // everyone involved is in the same room. The moment they are not, the
        // wake is written into a conversation the target cannot see -- the
        // human path says so itself, a few lines down, and drops the wake as
        // "cross-conversation delivery is not built yet". This is that,
        // built: an agent is reached in its own chat with its owner, and a
        // person through their first agent's chat with them, which is the
        // same conversation from the other side.
        //
        // No fallback. A party with no seat is a wake that says so rather
        // than one delivered somewhere nobody is looking.
        if rows.iter().all(|r| r.id != wake.task) {
            eprintln!(
                "vilago: {} has no row, so {:?} was not woken for it",
                wake.task.0, wake.who
            );
            continue;
        }
        let Some(conv) = seat_of(&st.registry, &target.key()) else {
            eprintln!(
                "vilago: {} has no seat, so it was not woken about {}",
                target.key(),
                wake.task.0
            );
            continue;
        };
        // **A record that can't be written is said, and the pass goes on**
        // (#1531, B9): returning here, before the cursor moved, handed every
        // wake before this one out again next pass, and lost the held rows
        // this pass had released. A wake whose record IS its delivery -- a
        // glance, a person's -- keeps its held rows held instead.
        let unwritten = |e: anyhow::Error| {
            eprintln!(
                "vilago: the wake for {:?} about {} wasn't recorded in {}: {e:#}",
                wake.who, wake.task.0, conv.0
            );
        };
        let timeline = match Timeline::open(home, &conv) {
            Ok(t) => Some(t),
            Err(e) => {
                unwritten(e);
                None
            }
        };
        let record = |kind: EventKind| -> bool {
            match timeline
                .as_ref()
                .map(|t| t.append(Actor::Harness, None, kind))
            {
                Some(Ok(_)) => true,
                Some(Err(e)) => {
                    unwritten(e);
                    false
                }
                None => false,
            }
        };
        let theirs = || std::iter::once(wake.task.clone()).chain(wake.also.iter().cloned());

        if wake.rung < Rung::Read {
            // The card IS the glance surface, and it was refreshed above. So
            // this is a real delivery, not a held one: the reader will see it
            // when they look, and it cost them nothing until then.
            if !record(EventKind::Delivery {
                to: target.address.clone(),
                rung: wake.rung,
                summary: wake.why.clone(),
            }) {
                not_out.extend(theirs());
            }
            continue;
        }

        // **WAKING AN AGENT IS A TURN. WAKING A PERSON IS A MESSAGE.**
        //
        // These were the same code, and the agent half did not work: the wake
        // was sent into the room FROM THE TARGET'S OWN ACCOUNT, and an agent's
        // own outgoing message is not incoming on that account. So it woke
        // nobody and announced itself to the room wearing the agent's name.
        //
        // MEASURED on the live board: j1 handed #t28 to j2, the log said "woke
        // yuki/j2 about t28", the room saw "[work] Review src/primes/main.go is
        // yours (t28)" attributed to j2, and the row was still Open afterwards.
        //
        // The agents are in THIS process. A handoff needs no mail, for the same
        // reason the ring walk carries on in process rather than waiting for a
        // copy to come back by IMAP.
        if let vilago_core::Party::Agent { instance } = &wake.who {
            // The person caused this, even though the harness started it: they
            // asked one agent, which handed it to another. A work turn that ran
            // as `Requester::System` had `remember` refused under ADR 0001 §7 --
            // true of the mechanism and wrong about who wanted it.
            let w = Work {
                handed_on: true,
                home: home.to_path_buf(),
                accounts: accounts.clone(),
                st: std::sync::Arc::new(st.clone()),
                key: instance.clone(),
                // Per row. `wakes_for` folds a party's rows into ONE wake with
                // no conversation check, so this batch can hold rows from
                // several rooms with several posters; resolving from
                // `wake.task` answered for all of them.
                requester: None,
                unattended: false,
            };
            // **EVERY ROW, not just the newest.** `wakes_for` folds a party's
            // rows into one wake -- the newest as the task, the rest in `also`
            // -- because "five wakes is five interruptions, which is the thing
            // this product exists to stop". That is right for a PERSON and
            // wrong for an agent: an agent has no attention to spend, it has
            // turns to run, and a work turn costs the room nothing. So the fold
            // stays for the human path below and is undone here.
            //
            // MEASURED 2026-09-16 21:56: scout created #t63 and #t64 for j1 in
            // one triage call. j1 worked t64. #t63 was never given a turn at
            // all -- it sat Claimed for fourteen minutes on a live process, and
            // j1 had even called `task_act claim` on it, which is an agent
            // trying to pick up its next row and having no way to start one.
            // A PM assigning two rows at once is the normal shape of this
            // room's work, not an edge case.
            //
            // Oldest first: `also` holds what was displaced, so the wake's own
            // task is the newest and goes last. Rows in one room queue on one
            // lane, and the order they run in should be the order they were
            // asked for -- the same rule the pointer wait uses.
            let mut todo: Vec<vilago_core::TaskId> = wake.also.clone();
            todo.push(wake.task.clone());
            // On the target's OWN lanes, so a handoff queues behind whatever
            // that agent is already doing in the same room, and runs beside
            // what it is doing in another.
            //
            // **Only what was handed is said** (#851). A row the agent already
            // has a turn on is skipped, and "handed tN" in the log is what a
            // search for a doubled row counts.
            let handed = work_each_room(w, todo, Again::IfNew);
            let Some((newest, older)) = handed.split_last() else {
                continue;
            };
            // Handed out already: the record is only its account.
            record(EventKind::Decision {
                what: format!("{} was given {}", instance, newest.0),
                reason: wake.why.clone(),
            });
            if older.is_empty() {
                println!("vilago: handed {} to {instance} in process", newest.0);
            } else {
                println!(
                    "vilago: handed {} rows to {instance} in process: {}, {}",
                    older.len() + 1,
                    older
                        .iter()
                        .map(|t| t.0.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    newest.0
                );
            }
            continue;
        }

        // **A person is told by the card, not by a message** (#581, Yuki). The
        // move was just announced on the card as an info line ("j1 asked Yuki:
        // …"), in the chat the row lives in or in the poster's one-to-one, and
        // the "[work] … is yours (tN)" message the harness also sent from the
        // agent's account said the same thing a second time, worse. MEASURED
        // on base for t57: j1's reply, the card's line, then "[work] Decide
        // webxdc classic arcade game choice is yours (t57)".
        let also = if wake.also.is_empty() {
            String::new()
        } else {
            format!(
                " (also {})",
                wake.also
                    .iter()
                    .map(|t| t.0.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        if !record(EventKind::Delivery {
            to: target.address.clone(),
            rung: Rung::Glance,
            summary: format!("on the card: {}{also}", wake.why),
        }) {
            not_out.extend(theirs());
            continue;
        }
        println!(
            "vilago: {} is told about {} by the card",
            target.key(),
            wake.task.0
        );
    }
    // **A hold leaves once its wake has gone out** (#1531, B9), not before:
    // a pass that stopped part-way keeps it, to be released again.
    logged(
        released_and_woken(home, &handing, &not_out),
        "the held rows this pass woke",
    );
    Ok(())
}

/// How long a row may sit behind another before it is handed over anyway.
///
/// **A release valve, not a schedule.** `#t28` was created on the live board at
/// 22:33:42 and never moved again; without a ceiling, the next row naming
/// `src/primes/main.go` would wait on it for the life of the process. Ten
/// minutes is longer than any turn measured so far (the longest was 28s) and
/// short enough that an abandoned row does not strand work for an afternoon.
/// Past it the wake goes out and the turn fails the way it did before this
/// existed, which is the behaviour being improved on rather than a new one.
///
/// **Only for the same file** (#884). A row named in `after` keeps a row held
/// until it ends: that is a dependency the asker wrote down, and "after the
/// merge" can take hours.
pub(crate) const HELD_FOR_AT_MOST: u64 = 600;

/// A wake deferred because something is in front of it.
///
/// The transition's `seq`, not a copy of it: the store is authoritative and a
/// second copy is a second thing to disagree. `since` is when it was first
/// held, for [`HELD_FOR_AT_MOST`].
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Held {
    pub(crate) seq: u64,
    pub(crate) since: u64,
}

pub(crate) fn held_wakes(home: &Path) -> json::Store<Vec<Held>> {
    json::Store::new(home.join("held-wakes.json"))
}

/// Splits new work into what goes out now and what waits, and returns the held
/// ones that have come clear.
///
/// Called inside the wake lane, and it writes the held set before any wake is
/// delivered: a crash mid-delivery must leave a row held rather than lose it.
/// **So a released one stays in it too** (#1531, B9), until
/// [`released_and_woken`] says its wake went out: removed here, a pass that
/// stopped part-way lost it.
pub(crate) fn release_and_hold(
    home: &Path,
    batch: &[vilago_core::Transition],
    all: &[vilago_core::Transition],
    rows: &[vilago_core::Row],
) -> Result<Vec<vilago_core::Transition>> {
    let now = vilago_core::now();
    // **One lock across the read, the decision and the write** (#884).
    // `start_work` puts rows in this set too (`hold_back`); a pass that loaded
    // it, decided, and wrote back the whole of what it had decided would drop
    // a row held in between.
    let (mut out, newly) = held_wakes(home).update(|held| {
        let mut out: Vec<vilago_core::Transition> = Vec::new();
        let mut newly: Vec<vilago_core::Transition> = Vec::new();
        held.retain(|h| {
            // Gone from the store: nothing to wake anybody about.
            let Some(tr) = all.iter().find(|t| t.seq == h.seq) else {
                return false;
            };
            // The row moved on while it waited -- somebody cancelled it, or did it
            // by hand. Waking its addressee now would hand out finished work.
            if rows
                .iter()
                .find(|r| r.id == tr.id)
                .is_none_or(|r| r.state.is_terminal())
            {
                return false;
            }
            let clear = vilago_core::waiting_on(&tr.id, all, rows).is_empty();
            // **A named wait lasts as long as the row it names** (#884). The
            // ceiling is for two rows on one file, where the one in front may be
            // abandoned; "after the merge" can take hours.
            let named = !vilago_core::named_waits(&tr.id, all, rows).is_empty();
            if clear || (!named && now.saturating_sub(h.since) >= HELD_FOR_AT_MOST) {
                // **A release is the harness acting** (#884), so it wakes the
                // row's addressee even when that agent raised the row: "nobody
                // wakes themselves" is about a turn's own act, and the turn that
                // raised this row is long over. Only this copy, which `wakes_for`
                // reads, loses the actor; the store keeps it.
                out.push(vilago_core::Transition {
                    by: None,
                    ..tr.clone()
                });
            }
            true
        });

        for tr in batch {
            // **Only hold what would actually have woken somebody.** Asked of
            // `wakes_for` rather than re-derived, so the two cannot disagree about
            // what a wake is -- and they did. MEASURED live: j1's triage created
            // #t37 for ITSELF, which `wakes_for` drops under "nobody wakes
            // themselves"; a row taken in your own triage is worked by that same
            // turn and never goes near a wake. The hold fired anyway, the log said
            // "t37 waits for t28" 4ms after "yuki/j1 is working t37", and the row
            // ran for 69 seconds while an entry for it sat in the held set.
            //
            // This also keeps a close from being held: telling a poster their row
            // finished is news about something already over, and holding it would
            // hold the very signal that releases what is waiting.
            //
            // **And a row an agent gives itself** (#884). `wakes_for` drops it,
            // and `taken_in` leaves it here when something is in front of it, so
            // this hold is the only thing that will hand it out.
            let own = matches!(
                &tr.act,
                vilago_core::TaskAct::Created {
                    to: to @ vilago_core::Party::Agent { .. },
                    ..
                } if tr.by.as_ref() == Some(to)
            );
            if own || !vilago_core::wakes_for(std::slice::from_ref(tr), rows).is_empty() {
                // Already held: `hold_back` got there first.
                if held.iter().any(|h| h.seq == tr.seq) {
                    continue;
                }
                if !vilago_core::waiting_on(&tr.id, all, rows).is_empty() {
                    held.push(Held {
                        seq: tr.seq,
                        since: now,
                    });
                    newly.push(tr.clone());
                    continue;
                }
            }
            out.push(tr.clone());
        }
        (out, newly)
    })?;
    // **Said, not returned** (#1531, B9): the hold is written, and returning
    // would stop the pass with the released rows unwoken.
    for tr in &newly {
        logged(note_the_hold(home, tr, all, rows), "a hold's note");
    }
    out.sort_by_key(|t| t.seq);
    Ok(out)
}

/// **The held rows of `handing` out of the hold, once woken** (#1531, B9):
/// each one but the rows in `not_out`, whose wake didn't go out. What
/// [`release_and_hold`] released stays held until this.
pub(crate) fn released_and_woken(
    home: &Path,
    handing: &[vilago_core::Transition],
    not_out: &std::collections::BTreeSet<vilago_core::TaskId>,
) -> Result<()> {
    let woken: std::collections::BTreeSet<u64> = handing
        .iter()
        .filter(|t| !not_out.contains(&t.id))
        .map(|t| t.seq)
        .collect();
    held_wakes(home).update(|held| held.retain(|h| !woken.contains(&h.seq)))
}

/// **Put rows a turn left waiting into the hold** (#884), keyed by their
/// `Created`, so the release hands each one out when what is in front of it
/// ends.
///
/// The wake pass alone used to decide that, by asking `waiting_on` when it
/// first read the row's `Created` -- in a group, after every agent has
/// answered. A row whose wait ended in between (its agent's own first row,
/// closed by that row's turn) was by then waiting on nothing, raised by the
/// agent it was for, and nobody's to hand out until the sweep; and a row the
/// turn only CLAIMED while it waits was never held at all. Found by #884 PR 1's
/// final review.
pub(crate) fn hold_back(
    home: &Path,
    ids: &[vilago_core::TaskId],
    all: &[vilago_core::Transition],
    rows: &[vilago_core::Row],
) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let now = vilago_core::now();
    let firsts: Vec<&vilago_core::Transition> = ids
        .iter()
        .filter_map(|id| all.iter().find(|t| &t.id == id && t.act.creates()))
        .collect();
    let added: Vec<vilago_core::Transition> = held_wakes(home).update(|held| {
        firsts
            .iter()
            .filter(|t| {
                let new = !held.iter().any(|h| h.seq == t.seq);
                if new {
                    held.push(Held {
                        seq: t.seq,
                        since: now,
                    });
                }
                new
            })
            .map(|t| (*t).clone())
            .collect()
    })?;
    for tr in &added {
        note_the_hold(home, tr, all, rows)?;
    }
    Ok(())
}

/// **A claimed row the hold has is neither stranded nor orphaned** (#884): a
/// turn claimed it while something was still in front of it, and the release
/// hands it out when that ends. Only while it still waits -- one that has come
/// clear goes out as it always did.
pub(crate) fn not_held_back(
    home: &Path,
    all: &[vilago_core::Transition],
    rows: &[vilago_core::Row],
    ids: Vec<vilago_core::TaskId>,
) -> Vec<vilago_core::TaskId> {
    let held = held_wakes(home).load();
    ids.into_iter()
        .filter(|id| {
            let in_hold = all
                .iter()
                .any(|t| &t.id == id && held.iter().any(|h| h.seq == t.seq));
            !in_hold || vilago_core::waiting_on(id, all, rows).is_empty()
        })
        .collect()
}

/// The timeline's line for a row put in the hold, and the log's.
fn note_the_hold(
    home: &Path,
    tr: &vilago_core::Transition,
    all: &[vilago_core::Transition],
    rows: &[vilago_core::Row],
) -> Result<()> {
    let list = |ids: &[vilago_core::TaskId]| {
        ids.iter()
            .map(|t| t.0.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let what = list(&vilago_core::waiting_on(&tr.id, all, rows));
    let named = vilago_core::named_waits(&tr.id, all, rows);
    let reason = if named.is_empty() {
        format!("{what} names the same file and has not finished")
    } else {
        format!("it comes after {}, which has not finished", list(&named))
    };
    Timeline::open(home, &tr.conv)?.append(
        Actor::Harness,
        None,
        EventKind::Decision {
            what: format!("{} is not handed out yet", tr.id.0),
            reason,
        },
    )?;
    println!("vilago: {} waits for {what}", tr.id.0);
    Ok(())
}

#[cfg(test)]
mod holding {
    use super::*;
    use vilago_core::task::{Pointer, Tasks, Verb};
    use vilago_core::Party;

    fn home() -> std::path::PathBuf {
        vilago_core::test_support::scratch("vilagohold")
    }

    fn who(n: &str) -> Party {
        Party::Agent {
            instance: InstanceKey::new("yuki", n),
        }
    }

    /// **New work moves the wake cursor past it; nothing new returns before
    /// reading the store** (#363). With no accounts nothing can be delivered,
    /// but the pass still has to look and advance -- which a pass that returned
    /// early every time would not.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pass_with_new_work_moves_the_cursor_past_it() {
        let home = home();
        let room = ConvId("room1".into());
        let t = Tasks::open(&home).unwrap();
        t.create(vilago_core::NewRow {
            conv: room.clone(),
            by: Some(who("j1")),
            verb: Verb::Do,
            pointer: Pointer::new("notes.md").unwrap(),
            to: who("j1"),
            ..Default::default()
        })
        .unwrap();
        let tip = t.tip().unwrap();
        assert!(tip > 0);
        deliver_wakes_inner(Here::new(&home, &AccountMap::default(), &State::default()))
            .await
            .unwrap();
        assert_eq!(wake_cursor(&home).load(), tip, "the pass looked at it");
        // Nothing new: the cursor stays where it was.
        deliver_wakes_inner(Here::new(&home, &AccountMap::default(), &State::default()))
            .await
            .unwrap();
        assert_eq!(wake_cursor(&home).load(), tip);
    }

    /// **A timeline error mid-delivery neither repeats a wake nor loses a
    /// held one** (#1531, B9). Two rows are held behind Yuki's own, one for
    /// Yuki and one for Mia; the next pass releases both, past the ceiling,
    /// with a new row for each. Mia's record can't be written in that pass.
    /// It carries on past her, and the cursor moves, so the next pass tells
    /// Yuki nothing twice. Her held row stays held, and is said to her then.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_timeline_error_mid_delivery_neither_loses_nor_repeats_wakes() {
        async fn bounded<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
            tokio::time::timeout(std::time::Duration::from_secs(60), f)
                .await
                .unwrap_or_else(|_| panic!("{what} took more than a minute"))
        }
        let home = home();
        let room = ConvId("room1".into());
        let t = Tasks::open(&home).unwrap();
        let mut registry = vilago_core::Humans::default();
        registry.add_human("yuki", "Yuki", "yuki@x");
        registry.add_human("mia", "Mia", "mia@x");
        registry.add_instance(&vilago_core::HumanId("yuki".into()), "j1", 1, "j1@x");
        registry.add_instance(&vilago_core::HumanId("mia".into()), "m3", 3, "m3@x");
        let st = State {
            registry,
            ..State::default()
        };
        let person = |h: &str| Party::Human {
            human: vilago_core::HumanId(h.into()),
        };
        let (yuki, mia) = (person("yuki"), person("mia"));
        let made = |by: &Party, to: &Party, p: &str| {
            t.create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(by.clone()),
                verb: Verb::Do,
                pointer: Pointer::new(p).unwrap(),
                to: to.clone(),
                ..Default::default()
            })
            .unwrap()
        };
        // In front: Yuki's own, which wake nobody. Held behind them: one for
        // Yuki and one for Mia.
        made(&yuki, &yuki, "docs/a.md");
        made(&yuki, &yuki, "docs/b.md");
        made(&mia, &yuki, "docs/a.md");
        let mias_held = made(&yuki, &mia, "docs/b.md");
        let none = AccountMap::default();
        let pass = || deliver_wakes_inner(Here::new(&home, &none, &st));
        bounded("the first pass", pass()).await.unwrap();
        assert_eq!(held_wakes(&home).load().len(), 2, "both held");
        held_wakes(&home)
            .update(|h| {
                for x in h.iter_mut() {
                    x.since = vilago_core::now() - HELD_FOR_AT_MOST - 1;
                }
            })
            .unwrap();
        let yukis_new = made(&mia, &yuki, "docs/c.md");
        made(&yuki, &mia, "docs/d.md");
        let seat = |h: &str, a: &str| st.registry.seat_of(&InstanceKey::new(h, a)).unwrap();
        let (yukis, mias) = (seat("yuki", "j1"), seat("mia", "m3"));
        // Mia's record can't be written: a folder where its file goes.
        let broken = home.join("conv").join(format!("{}.jsonl", mias.slug()));
        std::fs::create_dir_all(&broken).unwrap();
        let failing = bounded("the failing pass", pass()).await;
        std::fs::remove_dir_all(&broken).unwrap();
        bounded("the pass after", pass()).await.unwrap();
        let told = |conv: &ConvId| -> Vec<String> {
            Timeline::open(&home, conv)
                .unwrap()
                .read_all()
                .unwrap()
                .into_iter()
                .filter_map(|e| match e.kind {
                    EventKind::Delivery { summary, .. } => Some(summary),
                    _ => None,
                })
                .collect()
        };
        let about = |id: &vilago_core::TaskId| format!("{})", id.0);
        let to_yuki = told(&yukis);
        assert_eq!(
            to_yuki
                .iter()
                .filter(|s| s.contains(&about(&yukis_new.id)))
                .count(),
            1,
            "Yuki told twice: {to_yuki:?}"
        );
        let to_mia = told(&mias);
        assert!(
            to_mia.iter().any(|s| s.contains(&about(&mias_held.id))),
            "Mia's held row lost: {to_mia:?}"
        );
        assert!(failing.is_ok(), "the pass stopped: {failing:?}");
        assert!(
            held_wakes(&home).load().is_empty(),
            "{:?}",
            held_wakes(&home).load().len()
        );
    }

    /// **The cursor is what makes the held set necessary.**
    ///
    /// `deliver_wakes` advances the cursor past everything it looked at,
    /// including the rows it held -- so a held transition never appears in a
    /// batch again and `held-wakes.json` is the only thing that remembers it.
    /// This asserts the whole round trip: held out of the first hand-out,
    /// absent from the second batch entirely, and handed over on the pass after
    /// the row in front of it closes.
    #[test]
    fn a_held_row_survives_the_cursor_moving_past_it() {
        let home = home();
        let room = ConvId("room1".into());
        let t = Tasks::open(&home).unwrap();
        let ptr = || Pointer::new("src/primes-rs/main.rs").unwrap();
        let write = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(who("j1")),
                verb: Verb::Do,
                pointer: ptr(),
                to: who("j1"),
                ..Default::default()
            })
            .unwrap();
        let review = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(who("j1")),
                verb: Verb::Review,
                pointer: ptr(),
                to: who("pa"),
                ..Default::default()
            })
            .unwrap();

        let all = t.all().unwrap();
        let rows = t.rows().unwrap();
        let out = release_and_hold(&home, &all, &all, &rows).unwrap();
        assert_eq!(
            out.iter().map(|t| t.id.0.as_str()).collect::<Vec<_>>(),
            vec![write.id.0.as_str()],
            "the writing row goes out, the review is held"
        );
        assert_eq!(held_wakes(&home).load().len(), 1);

        // The second pass carries an EMPTY batch, exactly as it would once the
        // cursor has moved. The held row must still come out of the held set.
        t.append(
            &write.id,
            &room,
            Some(who("j1")),
            vilago_core::TaskAct::Closed {
                decided: false,
                note: None,
                files: vec!["src/primes-rs/main.rs".into()],
                links: Vec::new(),
            },
        )
        .unwrap();
        let all = t.all().unwrap();
        let rows = t.rows().unwrap();
        let out = release_and_hold(&home, &[], &all, &rows).unwrap();
        assert_eq!(
            out.iter().map(|t| t.id.0.as_str()).collect::<Vec<_>>(),
            vec![review.id.0.as_str()],
            "the review is handed over on the pass after the write closes"
        );
        // **Held until its wake has gone out** (#1531, B9).
        assert_eq!(held_wakes(&home).load().len(), 1, "still held");
        released_and_woken(&home, &out, &Default::default()).unwrap();
        assert!(held_wakes(&home).load().is_empty(), "and is not held twice");
    }

    #[test]
    fn a_row_that_finished_while_it_waited_is_dropped_not_handed_out() {
        // Somebody cancelled it, or did the work by hand. Waking its addressee
        // then would hand out work that is already over.
        let home = home();
        let room = ConvId("room1".into());
        let t = Tasks::open(&home).unwrap();
        let ptr = || Pointer::new("docs/plan.md").unwrap();
        t.create(vilago_core::NewRow {
            conv: room.clone(),
            by: Some(who("j1")),
            verb: Verb::Do,
            pointer: ptr(),
            to: who("j1"),
            ..Default::default()
        })
        .unwrap();
        let review = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(who("j1")),
                verb: Verb::Review,
                pointer: ptr(),
                to: who("pa"),
                ..Default::default()
            })
            .unwrap();
        let all = t.all().unwrap();
        release_and_hold(&home, &all, &all, &t.rows().unwrap()).unwrap();
        assert_eq!(held_wakes(&home).load().len(), 1);

        t.append(
            &review.id,
            &room,
            Some(who("pa")),
            vilago_core::TaskAct::cancelled(Some("never mind".into())),
        )
        .unwrap();
        let all = t.all().unwrap();
        let out = release_and_hold(&home, &[], &all, &t.rows().unwrap()).unwrap();
        assert!(out.is_empty(), "a cancelled row wakes nobody");
        assert!(held_wakes(&home).load().is_empty());
    }

    #[test]
    fn news_that_a_row_closed_is_never_held() {
        // The close is the thing that RELEASES what is waiting. Holding it
        // because its pointer matches an open row would hold the release
        // signal, and the queue would never drain.
        let home = home();
        let room = ConvId("room1".into());
        let t = Tasks::open(&home).unwrap();
        let ptr = || Pointer::new("src/a.rs").unwrap();
        let first = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(who("pa")),
                verb: Verb::Do,
                pointer: ptr(),
                to: who("j1"),
                ..Default::default()
            })
            .unwrap();
        // Still open, and named the same file -- so a naive rule would hold it.
        t.create(vilago_core::NewRow {
            conv: room.clone(),
            by: Some(who("pa")),
            verb: Verb::Review,
            pointer: ptr(),
            to: who("j2"),
            ..Default::default()
        })
        .unwrap();
        let done = t
            .append(
                &first.id,
                &room,
                Some(who("j1")),
                vilago_core::TaskAct::Closed {
                    decided: false,
                    note: None,
                    files: Vec::new(),
                    links: Vec::new(),
                },
            )
            .unwrap();
        let all = t.all().unwrap();
        let out =
            release_and_hold(&home, std::slice::from_ref(&done), &all, &t.rows().unwrap()).unwrap();
        assert_eq!(out.len(), 1, "the close goes straight through");
        assert_eq!(out[0].seq, done.seq);
    }

    #[test]
    fn the_ceiling_hands_a_row_over_rather_than_stranding_it() {
        // #t28 was created on the live board and never moved again. Without
        // this, the next row naming that file waits for the life of the process.
        let home = home();
        let room = ConvId("room1".into());
        let t = Tasks::open(&home).unwrap();
        let ptr = || Pointer::new("src/primes/main.go").unwrap();
        t.create(vilago_core::NewRow {
            conv: room.clone(),
            by: Some(who("j1")),
            verb: Verb::Review,
            pointer: ptr(),
            to: who("pa"),
            ..Default::default()
        })
        .unwrap();
        let late = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(who("j1")),
                verb: Verb::Review,
                pointer: ptr(),
                to: who("j2"),
                ..Default::default()
            })
            .unwrap();
        let all = t.all().unwrap();
        release_and_hold(&home, &all, &all, &t.rows().unwrap()).unwrap();
        assert_eq!(held_wakes(&home).load().len(), 1);

        // Backdate the hold past the ceiling; the row in front is still Open.
        held_wakes(&home)
            .update(|h| h[0].since = vilago_core::now() - HELD_FOR_AT_MOST - 1)
            .unwrap();
        let out = release_and_hold(&home, &[], &all, &t.rows().unwrap()).unwrap();
        assert_eq!(
            out.iter().map(|t| t.id.0.as_str()).collect::<Vec<_>>(),
            vec![late.id.0.as_str()],
            "past the ceiling it goes out anyway, and fails the way it used to"
        );
        released_and_woken(&home, &out, &Default::default()).unwrap();
        assert!(held_wakes(&home).load().is_empty());
    }

    /// **A named wait outlasts the ceiling** (#884). The ceiling exists for
    /// an abandoned row on the same file; "after the merge" can take hours,
    /// and handing the row out at ten minutes starts it before the merge.
    #[test]
    fn a_named_wait_outlasts_the_ceiling() {
        let home = home();
        let room = ConvId("room1".into());
        let t = Tasks::open(&home).unwrap();
        let merge = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(who("j3")),
                verb: Verb::Do,
                pointer: Pointer::new("src/release/").unwrap(),
                to: who("j2"),
                ..Default::default()
            })
            .unwrap();
        t.create(vilago_core::NewRow {
            conv: room.clone(),
            by: Some(who("j3")),
            verb: Verb::Do,
            pointer: Pointer::new("docs/notes.md").unwrap(),
            to: who("j1"),
            after: vec![merge.id.clone()],
            ..Default::default()
        })
        .unwrap();
        let all = t.all().unwrap();
        release_and_hold(&home, &all, &all, &t.rows().unwrap()).unwrap();
        assert_eq!(held_wakes(&home).load().len(), 1);

        held_wakes(&home)
            .update(|h| h[0].since = vilago_core::now() - HELD_FOR_AT_MOST - 1)
            .unwrap();
        let out = release_and_hold(&home, &[], &all, &t.rows().unwrap()).unwrap();
        assert!(out.is_empty(), "still held: {} has not ended", merge.id.0);
        assert_eq!(held_wakes(&home).load().len(), 1);
    }

    /// **On a busy file AND after a named row**: the ceiling waits for the
    /// named row, then applies to the file as before.
    #[test]
    fn the_ceiling_applies_only_once_the_named_row_has_ended() {
        let home = home();
        let room = ConvId("room1".into());
        let t = Tasks::open(&home).unwrap();
        let ptr = || Pointer::new("src/a.rs").unwrap();
        // Abandoned, on the same file.
        t.create(vilago_core::NewRow {
            conv: room.clone(),
            by: Some(who("pa")),
            verb: Verb::Do,
            pointer: ptr(),
            to: who("j1"),
            ..Default::default()
        })
        .unwrap();
        let merge = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(who("pa")),
                verb: Verb::Do,
                pointer: Pointer::new("src/release/").unwrap(),
                to: who("j2"),
                ..Default::default()
            })
            .unwrap();
        let late = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(who("pa")),
                verb: Verb::Review,
                pointer: ptr(),
                to: who("j3"),
                after: vec![merge.id.clone()],
                ..Default::default()
            })
            .unwrap();
        let all = t.all().unwrap();
        release_and_hold(&home, &all, &all, &t.rows().unwrap()).unwrap();
        held_wakes(&home)
            .update(|h| h[0].since = vilago_core::now() - HELD_FOR_AT_MOST - 1)
            .unwrap();
        let out = release_and_hold(&home, &[], &all, &t.rows().unwrap()).unwrap();
        assert!(out.is_empty(), "the merge is open");

        t.append(
            &merge.id,
            &room,
            Some(who("j2")),
            vilago_core::TaskAct::Closed {
                decided: false,
                note: None,
                files: Vec::new(),
                links: Vec::new(),
            },
        )
        .unwrap();
        let all = t.all().unwrap();
        let out = release_and_hold(&home, &[], &all, &t.rows().unwrap()).unwrap();
        assert_eq!(
            out.iter().map(|t| t.id.0.as_str()).collect::<Vec<_>>(),
            vec![late.id.0.as_str()],
            "past the ceiling on the file, and nothing named is open"
        );
    }
}

#[cfg(test)]
mod holding_ones_own {
    use super::*;
    use crate::work::taken_rows;
    use vilago_core::task::{Pointer, Tasks, Verb};
    use vilago_core::Party;

    fn who(n: &str) -> Party {
        Party::Agent {
            instance: InstanceKey::new("yuki", n),
        }
    }

    fn home() -> std::path::PathBuf {
        vilago_core::test_support::scratch("vilagoown")
    }

    fn closed() -> vilago_core::TaskAct {
        vilago_core::TaskAct::Closed {
            decided: false,
            note: None,
            files: Vec::new(),
            links: Vec::new(),
        }
    }

    /// **A row an agent gives itself waits too** (#884), and is handed to it
    /// when what is in front of it ends.
    ///
    /// MEASURED live at 23:22:24 (#t37): such a row used to be held AND run
    /// -- the triage that raised it took it, while the hold logged "t37 waits
    /// for t28". The cure then was not to hold it, and `after` on a row of
    /// one's own stopped meaning anything. The cure now is the other half:
    /// `taken_in` leaves a row with something in front of it alone, so the
    /// hold is the one thing that hands it out, once.
    #[test]
    fn a_row_an_agent_gave_itself_waits_and_is_handed_to_it_on_release() {
        let home = home();
        let room = ConvId("room1".into());
        let t = Tasks::open(&home).unwrap();
        let ptr = || Pointer::new("src/primes/main.go").unwrap();
        let first = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(who("j1")),
                verb: Verb::Review,
                pointer: ptr(),
                to: who("j2"),
                ..Default::default()
            })
            .unwrap();
        let mine = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(who("j1")),
                verb: Verb::Do,
                pointer: ptr(),
                to: who("j1"),
                ..Default::default()
            })
            .unwrap();

        let all = t.all().unwrap();
        let rows = t.rows().unwrap();
        let out = release_and_hold(&home, std::slice::from_ref(&mine), &all, &rows).unwrap();
        assert!(
            out.is_empty(),
            "held: {:?}",
            out.iter().map(|t| t.seq).collect::<Vec<_>>()
        );
        assert_eq!(held_wakes(&home).load().len(), 1);
        assert!(
            vilago_core::taken_in(std::slice::from_ref(&mine), &all, &rows, &who("j1")).is_empty(),
            "and the turn that raised it does not start it"
        );

        t.append(&first.id, &room, Some(who("j2")), closed())
            .unwrap();
        let all = t.all().unwrap();
        let rows = t.rows().unwrap();
        let out = release_and_hold(&home, &[], &all, &rows).unwrap();
        assert_eq!(
            out.iter().map(|t| t.seq).collect::<Vec<_>>(),
            vec![mine.seq]
        );
        let w = vilago_core::wakes_for(&out, &rows);
        assert_eq!(
            w.len(),
            1,
            "a release wakes the agent that raised it: {w:?}"
        );
        assert_eq!(w[0].who, who("j1"));
        assert_eq!(w[0].rung, Rung::Read);
        // Out of the hold once woken (#1531, B9).
        released_and_woken(&home, &out, &Default::default()).unwrap();
        assert!(held_wakes(&home).load().is_empty());
    }

    /// **A row after one that has already ended is not held**: `start_work`
    /// takes it, and the wake pass has nothing to do.
    #[test]
    fn a_row_of_ones_own_after_an_ended_row_is_not_held() {
        let home = home();
        let room = ConvId("room1".into());
        let t = Tasks::open(&home).unwrap();
        let merge = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(who("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("src/release/").unwrap(),
                to: who("j2"),
                ..Default::default()
            })
            .unwrap();
        t.append(&merge.id, &room, Some(who("j2")), closed())
            .unwrap();
        let mine = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(who("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("docs/notes.md").unwrap(),
                to: who("j1"),
                after: vec![merge.id.clone()],
                ..Default::default()
            })
            .unwrap();
        let all = t.all().unwrap();
        let rows = t.rows().unwrap();
        let out = release_and_hold(&home, std::slice::from_ref(&mine), &all, &rows).unwrap();
        assert_eq!(out.len(), 1, "passes straight through");
        assert!(
            vilago_core::wakes_for(&out, &rows).is_empty(),
            "and wakes nobody: start_work has it"
        );
        assert!(held_wakes(&home).load().is_empty());
    }

    /// **A held row of one's own survives a restart**: the held set keeps it,
    /// and boot's `unhanded` does not hand it out before what it is after.
    #[test]
    fn a_held_row_of_ones_own_is_not_handed_out_at_boot() {
        let home = home();
        let room = ConvId("room1".into());
        let t = Tasks::open(&home).unwrap();
        let merge = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(who("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("src/release/").unwrap(),
                to: who("j2"),
                ..Default::default()
            })
            .unwrap();
        let mine = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(who("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("docs/notes.md").unwrap(),
                to: who("j1"),
                after: vec![merge.id.clone()],
                ..Default::default()
            })
            .unwrap();
        let all = t.all().unwrap();
        let rows = t.rows().unwrap();
        release_and_hold(&home, &all, &all, &rows).unwrap();
        assert_eq!(held_wakes(&home).load().len(), 1);
        assert!(
            !vilago_core::unhanded(&all, &rows).contains(&mine.id),
            "boot leaves it held"
        );

        // After the restart, what it is after ends.
        t.append(&merge.id, &room, Some(who("j2")), closed())
            .unwrap();
        let all = t.all().unwrap();
        let out = release_and_hold(&home, &[], &all, &t.rows().unwrap()).unwrap();
        assert_eq!(
            out.iter().map(|t| t.id.clone()).collect::<Vec<_>>(),
            vec![mine.id]
        );
    }

    /// **A row a turn claimed while it waits goes to the hold** (#884, the
    /// final review). `taken_in` leaves it, and the wake pass never holds a
    /// `Claimed` -- so without this it was nobody's: reported as stranded
    /// mid-session, and handed out at boot before what it waits on ended.
    #[test]
    fn a_row_claimed_while_it_waits_is_held_and_released() {
        let home = home();
        let room = ConvId("room1".into());
        let t = Tasks::open(&home).unwrap();
        let merge = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(who("j3")),
                verb: Verb::Do,
                pointer: Pointer::new("src/release/").unwrap(),
                to: who("j2"),
                ..Default::default()
            })
            .unwrap();
        let given = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(who("j2")),
                verb: Verb::Do,
                pointer: Pointer::new("docs/notes.md").unwrap(),
                to: who("j1"),
                after: vec![merge.id.clone()],
                ..Default::default()
            })
            .unwrap();
        let since = t.tip().unwrap();
        // j1's answering turn claims it.
        t.append(
            &given.id,
            &room,
            Some(who("j1")),
            vilago_core::TaskAct::Claimed,
        )
        .unwrap();
        let taken = taken_rows(&home, &InstanceKey::new("yuki", "j1"), since).unwrap();
        assert!(taken.is_empty(), "not started: {taken:?}");
        assert!(
            held_wakes(&home).load().iter().any(|h| h.seq == given.seq),
            "held by its creation"
        );
        let all = t.all().unwrap();
        let rows = t.rows().unwrap();
        assert!(
            not_held_back(&home, &all, &rows, vec![given.id.clone()]).is_empty(),
            "neither stranded nor orphaned while the hold has it"
        );

        t.append(&merge.id, &room, Some(who("j2")), closed())
            .unwrap();
        let all = t.all().unwrap();
        let rows = t.rows().unwrap();
        assert_eq!(
            not_held_back(&home, &all, &rows, vec![given.id.clone()]),
            vec![given.id.clone()],
            "clear, it is everyone's again"
        );
        let out = release_and_hold(&home, &[], &all, &rows).unwrap();
        let w = vilago_core::wakes_for(&out, &rows);
        assert_eq!(w.len(), 1, "{w:?}");
        assert_eq!(w[0].who, who("j1"));
    }

    /// **The pass writes the held set under one lock with its read** (#884):
    /// a row `start_work` held after the pass began is not dropped by the
    /// pass writing back what it read.
    #[test]
    fn a_hold_written_beside_a_pass_survives_it() {
        let home = home();
        let room = ConvId("room1".into());
        let t = Tasks::open(&home).unwrap();
        let merge = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(who("j3")),
                verb: Verb::Do,
                pointer: Pointer::new("src/release/").unwrap(),
                to: who("j2"),
                ..Default::default()
            })
            .unwrap();
        let mine = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(who("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("docs/notes.md").unwrap(),
                to: who("j1"),
                after: vec![merge.id.clone()],
                ..Default::default()
            })
            .unwrap();
        let all = t.all().unwrap();
        hold_back(
            &home,
            std::slice::from_ref(&mine.id),
            &all,
            &t.rows().unwrap(),
        )
        .unwrap();
        // A pass over a batch that does not name it.
        release_and_hold(&home, &[], &all, &t.rows().unwrap()).unwrap();
        assert_eq!(
            held_wakes(&home)
                .load()
                .iter()
                .map(|h| h.seq)
                .collect::<Vec<_>>(),
            vec![mine.seq]
        );
        // And a batch that does: held once, not twice.
        release_and_hold(&home, std::slice::from_ref(&mine), &all, &t.rows().unwrap()).unwrap();
        assert_eq!(held_wakes(&home).load().len(), 1);
    }
}

/// **Which board a moved row shows up on.**
#[cfg(test)]
mod which_board_a_row_belongs_on {
    use super::*;
    use vilago_core::task::{Pointer, Tasks, Verb};
    use vilago_core::test_support::scratch;
    use vilago_core::Party;

    fn agent(a: &str) -> Party {
        Party::Agent {
            instance: InstanceKey::new("yuki", a),
        }
    }

    /// **A row worked or tapped from somewhere else still belongs to its own
    /// room.** Reading the act's conversation put the movement on a board
    /// belonging to whoever last touched the row -- and for an act made in an
    /// agent's private chat with its owner, on no board at all, so the room
    /// that asked would see the row go Open and never see it move again.
    #[test]
    fn an_act_made_elsewhere_moves_the_rooms_own_board() {
        let t = Tasks::open(&scratch("vilagoboard")).unwrap();
        let room = ConvId("crew1".into());
        let seat = ConvId::direct("j1@x", "yuki@x");
        let made = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(agent("scout")),
                verb: Verb::Do,
                pointer: Pointer::new("src/x.rs").unwrap(),
                to: agent("j1"),
                ..Default::default()
            })
            .unwrap();
        // Closed from the agent's own chat, which is where a tap on its own
        // card would land.
        let closed = t
            .append(
                &made.id,
                &seat,
                Some(agent("j1")),
                vilago_core::TaskAct::Closed {
                    decided: false,
                    note: Some("done".into()),
                    files: Vec::new(),
                    links: Vec::new(),
                },
            )
            .unwrap();
        let rows = t.rows().unwrap();

        assert_eq!(closed.conv, seat, "the act was made in the seat");
        assert_eq!(
            board_of(&rows, &closed),
            Some(room),
            "but the board that moves is the room the row belongs to"
        );
    }

    /// A transition whose row cannot be found names no board, rather than a
    /// default one. The same answer every other caller gives an unnameable
    /// row -- `shared/unrouted/` is what a fallback costs.
    #[test]
    fn a_transition_with_no_row_names_no_board() {
        let orphan = vilago_core::Transition {
            id: vilago_core::TaskId("t99".into()),
            seq: 1,
            at: 1,
            conv: ConvId("crew1".into()),
            by: None,
            act: vilago_core::TaskAct::Claimed,
        };
        assert_eq!(board_of(&[], &orphan), None);
    }
}
