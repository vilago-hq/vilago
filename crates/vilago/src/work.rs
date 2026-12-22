use crate::accounts::AccountMap;
use crate::board::refresh_board;
use crate::board::refresh_seat_card;
use crate::board::row_conv;
#[cfg(test)]
pub(crate) use crate::card_taps::envoy_away;
pub(crate) use crate::card_taps::{close_from_flow, on_card_tap, GiveScope};
use crate::claude_code::stop_spawned_agents;
use crate::prompt::work_text;
use crate::ring::what_the_room_is_told;
use crate::rooms::conv_name_on;
use crate::rooms::seat_of;
use crate::rooms::InRoom;
use crate::state::State;
use crate::turn::take_turn_bounded;
use crate::turn_spawned::turn_seed;
use crate::turn_types::Phase;
use crate::turn_types::Turn;
#[cfg(test)]
pub(crate) use crate::wakes::seat_announces;
pub(crate) use crate::wakes::{deliver_wakes, hold_back};
pub(crate) use crate::work_guards::{
    answered, give_back_unfinished_claims, hand_back, recorded, retries_due, say_it_waits,
    take_handed_back, Claimed,
};
#[cfg(test)]
pub(crate) use crate::work_guards::{redo, RETRY_AFTER};
use crate::TURN_WINDOW;
use anyhow::Result;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::Actor;
use vilago_core::ConvId;
use vilago_core::EventKind;
use vilago_core::InstanceKey;
use vilago_core::Timeline;
use vilago_home::here::Here;
use vilago_tools::Requester;

/// **Why a claimed row isn't being worked** (#1690): the seven ways, in one
/// registered list.
pub(crate) mod parked;

/// **Turn slots, counted** (#2256 PR 1): what runs, and what the design's
/// rules say of it.
pub(crate) mod slots;

/// **The dispatcher** (#2256 PR 2): what starts a work turn, in place of
/// the work lanes.
pub(crate) mod dispatcher;

/// **Trunk, fork and fold** (#2256 PR 3): which session a work turn gets
/// when another of its agent's is working in its chat.
pub(crate) mod branches;

/// **Siblings** (#2256 PR 4): an agent's work turns at once, each told of
/// the others, kept off their rows, and warned of a shared file changed.
pub(crate) mod siblings;

/// **Slots on** (#2256 PR 5): section 10's tests at `"slots"`.
#[cfg(test)]
mod slots_on;

/// **This module's state, the install's** (#1666, step 1 of #1661): what
/// were statics keyed by home, each read through its install now. Every one
/// keeps its key, home included, and its doc where the static was.
#[allow(clippy::type_complexity)]
struct WorkState {
    /// [`already_reported`].
    said: std::sync::Mutex<std::collections::BTreeSet<(PathBuf, String)>>,
    /// [`WAKE_LANE`].
    wake_lane: vilago_core::held::KeyedLocks<PathBuf>,
    /// [`BOARD_LANE`].
    board_lane: vilago_core::held::KeyedLocks<PathBuf>,
    /// [`IN_FLIGHT`].
    in_flight: vilago_core::held::Held<(PathBuf, String)>,
    /// [`live_sessions`].
    live_sessions: vilago_core::held::Held<(PathBuf, String)>,
    /// [`owed_work`].
    owed_work: vilago_core::held::Held<(PathBuf, InstanceKey)>,
    /// [`row_turns`].
    row_turns: std::sync::Mutex<std::collections::BTreeMap<RowKey, RowTurns>>,
    /// A moved row can reach another lane before its old turn exits.
    assignments: vilago_core::held::KeyedLocks<vilago_core::TaskId>,
    /// [`slots::Slots`].
    slots: slots::Slots,
    /// The install's hand-out order, for [`LaneQueue`]'s rows and next
    /// steps (`dispatcher::came`).
    handed: std::sync::atomic::AtomicU64,
    /// Whether the dispatcher will look again for a hold no event ends
    /// (`dispatcher::look_again`).
    relook: std::sync::atomic::AtomicBool,
    /// [`lane_runs`].
    lane_runs: std::sync::Mutex<
        std::collections::BTreeMap<LaneKey, (vilago_core::TaskId, std::time::Instant)>,
    >,
    /// [`lane_queues`].
    lane_queues: std::sync::Mutex<std::collections::BTreeMap<LaneKey, LaneQueue>>,
    /// [`held_rows`].
    held: std::sync::Mutex<std::collections::BTreeSet<(PathBuf, InstanceKey, vilago_core::TaskId)>>,
    /// [`withheld_act`].
    acts_withheld: std::sync::Mutex<std::collections::BTreeSet<String>>,
    /// [`saw`].
    turns_seen: std::sync::Mutex<std::collections::BTreeMap<String, TurnSeen>>,
    /// [`before_the_claim`].
    #[cfg(test)]
    before_the_claim: std::sync::Mutex<std::collections::BTreeMap<PathBuf, BeforeTheClaim>>,
    /// [`post_turn_ceilings`].
    #[cfg(test)]
    post_turn_ceilings: std::sync::Mutex<std::collections::BTreeMap<PathBuf, std::time::Duration>>,
    /// [`post_turn_waits`].
    #[cfg(test)]
    post_turn_waits: std::sync::Mutex<std::collections::BTreeMap<PathBuf, std::time::Duration>>,
    /// [`dispatcher::before_the_hold`].
    #[cfg(test)]
    before_the_hold: std::sync::Mutex<Option<dispatcher::BeforeTheHold>>,
    /// [`dispatcher::no_looks_again`].
    #[cfg(test)]
    no_looks: std::sync::atomic::AtomicBool,
    /// [`work_ceiling`].
    #[cfg(test)]
    work_ceilings: std::sync::Mutex<std::collections::BTreeMap<PathBuf, std::time::Duration>>,
}

impl Default for WorkState {
    /// Each empty, as its static started, and **[`IN_FLIGHT`]'s with its
    /// hooks**: the marker `deploy/install.sh` reads is written when an
    /// agent's first turn starts and removed when its last ends.
    fn default() -> Self {
        WorkState {
            said: Default::default(),
            wake_lane: Default::default(),
            board_lane: Default::default(),
            in_flight: vilago_core::held::Held::with_hooks(
                mark_in_flight_dir,
                unmark_in_flight_dir,
            ),
            live_sessions: Default::default(),
            owed_work: Default::default(),
            row_turns: Default::default(),
            assignments: Default::default(),
            slots: Default::default(),
            handed: Default::default(),
            relook: Default::default(),
            lane_runs: Default::default(),
            lane_queues: Default::default(),
            held: Default::default(),
            acts_withheld: Default::default(),
            turns_seen: Default::default(),
            #[cfg(test)]
            before_the_claim: Default::default(),
            #[cfg(test)]
            post_turn_ceilings: Default::default(),
            #[cfg(test)]
            post_turn_waits: Default::default(),
            #[cfg(test)]
            before_the_hold: Default::default(),
            #[cfg(test)]
            no_looks: Default::default(),
            #[cfg(test)]
            work_ceilings: Default::default(),
        }
    }
}

/// `home`'s [`WorkState`].
fn state(home: &Path) -> &'static WorkState {
    vilago_core::install::Install::of(home).get::<WorkState>()
}

/// **A lane of the install whose home its key names** (#1666): where a
/// static `KeyedLocks` was, so whoever locks it locks it as before, by the
/// same key.
pub(crate) struct ByHome<K: Ord + 'static> {
    locks: fn(&'static WorkState) -> &'static vilago_core::held::KeyedLocks<K>,
    home: fn(&K) -> &Path,
}

impl<K: Ord + Clone> ByHome<K> {
    /// Wait for `key`'s lock, in its home's install.
    pub(crate) async fn lock(&self, key: K) -> vilago_core::held::KeyGuard<K> {
        (self.locks)(state((self.home)(&key))).lock(key).await
    }
}

/// Rows already reported as stranded, so the notice is said once and not every
/// sweep.
///
/// **Dropped again the moment a row stops being stranded**, which is what
/// makes this a "said it already" set rather than a "said it ever" one. The
/// notice tells a person to close the row or reopen it; a reopened row that
/// is worked and abandoned a SECOND time is a second stranding and deserves a
/// second notice, and keying on the id alone with no removal would swallow it
/// silently. Raised in review of #219.
///
/// In memory, so a restart says them again -- which is right, because a
/// restart also runs [`recover_dropped_work`], and a row still stranded after
/// that is worth saying again.
///
/// **By home and row id** (#683): row ids start at `t1` in every home, and
/// the tests run many homes in one process, so one test's report silenced
/// another's.
#[allow(clippy::type_complexity)]
pub(crate) fn already_reported(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::BTreeSet<(PathBuf, String)>> {
    &state(home).said
}

/// Find rows nothing is going to reach, **while the harness is still up**.
///
/// [`recover_dropped_work`] runs once, at boot. A harness up for a week sweeps
/// once, so a row that strands mid-session waits for the next deploy -- #61,
/// and MEASURED 2026-09-18: j1 worked `#t189` for 473 seconds, wrote five
/// files, and passed without calling `task_act`. The turn ended cleanly, the
/// row stayed `Claimed` with nothing holding it, and it sat there for
/// twenty-five minutes until an unrelated restart picked it up. Nothing in the
/// running harness was looking.
///
/// **The two halves are not treated alike, and that is the whole design.**
///
/// An `Open` row addressed to an agent and waiting on nothing is **handed
/// out**, exactly as at boot. No turn has begun -- there is no work to
/// duplicate -- and being addressed IS the instruction. This is the shape that
/// killed four rows in one evening (`unhanded`'s own note, 2026-09-17), and it
/// strands for ever rather than until a restart, because the wake cursor has
/// already advanced past the row's creation.
///
/// A `Claimed` row nothing is holding is **reported and left alone**. At boot,
/// `Claimed` means the turn died with the process and the work is unfinished.
/// Mid-session it means the turn ENDED without moving the row -- which is what
/// #t189 did after writing five files. Those are different facts and re-handing
/// the second risks doing work that was already done. A notice on the board is
/// what a person needs to act, and the board is the surface they read.
///
/// **So the give-up counter is untouched by construction.** #61 lists it as a
/// thing that has to change -- `INTERRUPTIONS_BEFORE_GIVING_UP` counts the
/// marks boot's recovery writes on a row it hands back (#1530), and a sweep
/// that wrote them would fail a row no process ever dropped after three
/// sweeps. Nothing here writes one. `orphaned_claims`' give-up branch, and
/// its mark, are boot's alone.
pub(crate) async fn sweep_stranded_rows(at: Here<'_>) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let tasks = vilago_core::Tasks::open(home)?;
    // **A sweep** (#1022): the tick looks at every row for stranded ones.
    let vilago_core::Swept { all, rows } = tasks.sweep(vilago_core::Sweep::Tick)?;
    let busy = OwedWork::busy(home);
    let cutoff = vilago_core::now().saturating_sub(vilago_core::STRANDED_AFTER_SECS);

    // **`again` only, never `enough`.** The give-up branch fails a row with a
    // note, and doing that to a row whose agent is merely being lazy would turn
    // a visible problem into a closed one.
    let (again, _enough) = vilago_core::orphaned_claims(&all, &rows);
    // **Rows held in a silent room** (#971; the review's I1, I3): handed back
    // once their room may speak, and neither said to be stranded nor handed
    // out as lost while it can't. Settled first, so what is still held is
    // what the silent room's parker reads.
    let held = rows_still_held(at, &rows).await;
    // **A parked row is not stranded** (#1690): waiting on an install
    // (#346), a provider's hold (#957 PR 2), an ask to add a login (#1201),
    // its person's yes to a held request (Ponto step 4b), its person's reply
    // (#1337), what it comes after (#884), or its room (#971). Each one's
    // release hands it back.
    let again = parked::not_parked(
        &parked::Seen {
            home,
            all: &all,
            rows: &rows,
        },
        again,
    )?;
    let stranded = vilago_core::stranded_since(&all, &rows, &again, &busy, cutoff);
    // **Forget the rows that are no longer stranded**, before deciding what is
    // new. A row that was reported, reopened and then abandoned again is
    // stranded a second time and must be said a second time; without this the
    // set only ever grows and the second notice never fires.
    {
        let here: std::collections::BTreeSet<String> =
            stranded.iter().map(|i| i.0.clone()).collect();
        already_reported(home)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(h, said)| h != home || here.contains(said));
    }
    for id in stranded {
        if !already_reported(home)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((home.to_path_buf(), id.0.clone()))
        {
            continue;
        }
        let Some(row) = rows.iter().find(|r| r.id == id) else {
            continue;
        };
        println!(
            "vilago: {} is claimed and nobody is working it; leaving it for a person",
            id.0
        );
        if let Ok(tl) = Timeline::open(home, &row.origin) {
            let _ = tl.append(
                Actor::Harness,
                None,
                EventKind::Decision {
                    what: format!("{} is claimed and nobody is working it", id.0),
                    reason: "the turn that claimed it ended without moving it. It is not being \
                             handed out again here, because the work may have been done and \
                             only the row left behind -- close it, or reopen it to have it \
                             done again"
                        .into(),
                },
            );
        }
    }

    // The other half, which IS handed out: no turn has started, so there is
    // nothing to do twice.
    let owed: Vec<vilago_core::TaskId> = vilago_core::unhanded(&all, &rows)
        .into_iter()
        .filter(|id| !held.contains(id))
        .collect();
    let lost = vilago_core::stranded_since(&all, &rows, &owed, &busy, cutoff);
    if lost.is_empty() {
        return Ok(());
    }
    // The line is said by `hand_out`, which also names the agent -- printing
    // one here as well would put each row in the log twice.
    hand_out(
        home,
        accounts,
        st,
        &rows,
        &lost,
        Why {
            said: "was assigned and never handed out",
            because: "the wake that would have started it never ran, and the harness has \
                      not restarted since",
        },
    )
}

/// **The rows still held in a silent room** (#971): those whose room may
/// speak again are handed back (the review's I1), and those that ended or
/// went to someone else are forgotten (M2). A held turn wrote nothing, so a
/// claimed row goes back as it was left, and the give-up count is untouched.
async fn rows_still_held(
    at: Here<'_>,
    rows: &[vilago_core::Row],
) -> std::collections::BTreeSet<vilago_core::TaskId> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let mine: Vec<(InstanceKey, vilago_core::TaskId)> = held_rows(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(h, _, _)| h == home)
        .map(|(_, k, id)| (k.clone(), id.clone()))
        .collect();
    let mut still = std::collections::BTreeSet::new();
    let mut back = Vec::new();
    for (key, id) in mine {
        let me = vilago_core::Party::Agent {
            instance: key.clone(),
        };
        let live = rows
            .iter()
            .find(|r| r.id == id && !r.state.is_terminal() && r.addressee == me);
        let wait = match live {
            Some(row) => held_by_silence(accounts, &st.registry, &key, &row.origin).await,
            None => None,
        };
        if live.is_some() && wait.is_some() {
            still.insert(id);
            continue;
        }
        held_rows(home)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(home.to_path_buf(), key, id.clone()));
        if live.is_some() {
            back.push(id);
        }
    }
    if !back.is_empty() {
        let why = Why {
            said: "waited for its room to speak",
            because: "somebody in its room was unidentified, so its work waited (#971); the room \
                      may speak again",
        };
        if let Err(e) = hand_out(home, accounts, st, rows, &back, why) {
            eprintln!("vilago: rows held in a silent room weren't handed back: {e:#}");
        }
    }
    still
}

pub(crate) async fn recover_dropped_work(at: Here<'_>) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let tasks = vilago_core::Tasks::open(home)?;
    // **A sweep** (#1022): boot finds the claims a restart dropped.
    let vilago_core::Swept { all, rows } = tasks.sweep(vilago_core::Sweep::Boot)?;
    let (again, enough) = vilago_core::orphaned_claims(&all, &rows);
    // **A parked row was not dropped by a restart** (#1690): it is Claimed
    // because it waits on an install (#346), a provider's hold (#957 PR 2),
    // an ask to add a login (#1201), its person's yes to a held request
    // (Ponto step 4b), its person's reply (#1337), what it comes after
    // (#884), or its room (#971; none after a restart). Neither handed out
    // again nor counted towards giving up: each one's release deals with it.
    let at = parked::Seen {
        home,
        all: &all,
        rows: &rows,
    };
    let again = parked::not_parked(&at, again)?;
    let enough = parked::not_parked(&at, enough)?;

    for id in &enough {
        // A row that has been claimed enough times to give up on has certainly
        // been created, so this cannot miss -- but failing it into a room
        // nobody is in would hide the give-up notice, which is the one thing
        // this branch exists to make visible.
        //
        // **`Row::origin`, not where it last moved.** `conv_of` answered "the
        // most recent transition's conversation", and once a row can be worked
        // or tapped from somewhere else that is not the room watching for this
        // notice. The row it belongs to is where it was asked for.
        let Some(conv) = rows.iter().find(|r| r.id == *id).map(|r| r.origin.clone()) else {
            eprintln!(
                "vilago: {} has no conversation, so it cannot be failed",
                id.0
            );
            continue;
        };
        // **Failed, not resumed.** `failed` is the right person and a world
        // that resisted, which is exactly this: the row is somebody's, and
        // something about doing it keeps ending the process. Left Claimed it
        // would be picked up at every boot for ever, and the only symptom would
        // be a harness that never settles.
        tasks.append(
            id,
            &conv,
            None,
            vilago_core::TaskAct::Failed {
                note: Some(format!(
                    "Interrupted {} times by the harness stopping mid-turn, so it is not \
                     being tried again on its own. Something about this row may be ending \
                     the process; reopen it once that is understood.",
                    vilago_core::INTERRUPTIONS_BEFORE_GIVING_UP
                )),
                files: Vec::new(),
            },
        )?;
        eprintln!(
            "vilago: {} has been interrupted {} times; failing it rather than trying again",
            id.0,
            vilago_core::INTERRUPTIONS_BEFORE_GIVING_UP
        );
    }

    // **Each row handed back is marked as this restart's** (#1530, B5): a
    // `Claimed` with no actor (`vilago_core::resumed`), the only thing
    // `orphaned_claims` counts. Its turn claims nothing -- the row is
    // `Claimed` already -- so without the mark a row that kept ending the
    // process was worked again at every boot.
    //
    // **Not one its room holds** (#971): its turn waits there and starts
    // nothing, so a restart while it waits interrupted nothing. Under the
    // store's lock, and only while it is still in flight as read.
    for id in &again {
        let Some(row) = rows.iter().find(|r| r.id == *id) else {
            continue;
        };
        if let vilago_core::Party::Agent { instance } = &row.addressee {
            if held_by_silence(accounts, &st.registry, instance, &row.origin)
                .await
                .is_some()
            {
                continue;
            }
        }
        tasks.append_if(
            id,
            &row.origin,
            None,
            vilago_core::TaskAct::Claimed,
            |now| now.state == vilago_core::State::Claimed && now.addressee == row.addressee,
        )?;
    }

    let rows = tasks.sweep(vilago_core::Sweep::Boot)?.rows;
    // **One task per AGENT, looping in order -- not one task per row.**
    //
    // `orphaned_claims` returns rows in the order they were asked for and says
    // why: a restart hands several back at once and they should run the way the
    // pointer wait orders them. Spawning a task per row threw that away --
    // each raced independently for the same per-agent lane, and spawn order is
    // not poll order, so the ordering never reached the work. `deliver_wakes`
    // twenty lines up already does it correctly, which is what made this a
    // second implementation quietly losing a property the first one has.
    // **Both shapes a restart loses, through one path.** `orphaned_claims`
    // covers rows whose turn had STARTED -- Claimed, so the process holding
    // them is gone. `unhanded` covers rows that were assigned and whose turn
    // never started: the wake that would have begun one is queued on the
    // agent's work lane in memory, and a restart takes it leaving no trace at
    // all. MEASURED 2026-09-17, four rows dead that way in one evening.
    //
    // Concatenated rather than merged by seq: each list is already in
    // asked-for order, and work in flight should resume before work that has
    // not begun.
    let unhanded = vilago_core::unhanded(&all, &rows);
    for id in &unhanded {
        println!(
            "vilago: {} was assigned but never handed out; picking it up",
            id.0
        );
    }
    let resume: Vec<vilago_core::TaskId> = again.iter().chain(unhanded.iter()).cloned().collect();

    hand_out(
        home,
        accounts,
        st,
        &rows,
        &resume,
        Why {
            // **"dropped by a restart" is pinned**, by `log_contract`: the
            // restart-recovery tests read this line, and so does anyone
            // reading a boot log to see what was picked up after a crash.
            // Making the wording a parameter broke it, and that test is what
            // said so.
            said: "was dropped by a restart",
            because: "the harness stopped while it was in progress",
        },
    )
}

/// **What the seat says of a row a work turn left open**: why it is parked,
/// when it is (#1690), or that it was left. `row` is the row as the turn left
/// it, which a test may give in place of the store's.
fn left_open(
    home: &Path,
    key: &InstanceKey,
    id: &vilago_core::TaskId,
    row: Option<&vilago_core::Row>,
) -> EventKind {
    let (all, mut rows) = vilago_core::Tasks::open(home)
        .and_then(|t| t.sweep(vilago_core::Sweep::HandOut))
        .map(|s| (s.all, s.rows))
        .unwrap_or_default();
    if let Some(r) = row {
        rows.retain(|x| x.id != r.id);
        rows.push(r.clone());
    }
    let at = parked::Seen {
        home,
        all: &all,
        rows: &rows,
    };
    parked::why_parked(&at, key, id).unwrap_or_else(|| EventKind::Decision {
        what: format!("{key} left {} where it was", id.0),
        reason: "the work turn ended without closing, failing or declining the row".into(),
    })
}

/// The rows of `ids` that are not waiting on an install (#346) -- what the
/// sweep and boot recovery may report or hand out. Order kept.
pub(crate) fn not_waiting_on_an_install(
    home: &Path,
    ids: Vec<vilago_core::TaskId>,
) -> Result<Vec<vilago_core::TaskId>> {
    let waiting = vilago_core::Installs::open(home)?.waiting_rows()?;
    Ok(ids.into_iter().filter(|id| !waiting.contains(id)).collect())
}

/// The rows of `ids` not waiting for their person's reply (#1337) -- what
/// the sweep and boot recovery may report or hand out. Order kept.
pub(crate) fn not_waiting_on_a_reply(
    rows: &[vilago_core::Row],
    ids: Vec<vilago_core::TaskId>,
) -> Vec<vilago_core::TaskId> {
    ids.into_iter()
        .filter(|id| {
            !rows.iter().any(|r| {
                r.id == *id && r.state == vilago_core::State::Claimed && r.waiting.is_some()
            })
        })
        .collect()
}

/// **Hand back each row whose person has replied** (#1337). A work turn
/// that needed something only its person could give asked them with
/// `task_act`'s `wait` and left its row Claimed; their next message in the
/// row's chat picks it up again, on the housekeeping tick.
///
/// A message of theirs counts from when the turn that waited began
/// ([`vilago_core::Wait::since`]): one sent while it worked is one it hasn't
/// read. `Replied` is recorded BEFORE the hand-out, as an install's
/// `Resumed` is, and only while the row still waits as it was read: a row is
/// handed back once, and one that moved meanwhile is left as it is. No
/// timeout: one nobody answers waits on its person's card, where they can
/// cancel it.
pub(crate) fn settle_rows_waiting_on_replies(at: Here<'_>) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let tasks = vilago_core::Tasks::open(home)?;
    // **A sweep** (#1022): the rows waiting for a reply.
    let rows = tasks.sweep(vilago_core::Sweep::Tick)?.rows;
    let mut back = Vec::new();
    for row in &rows {
        let Some(w) = row
            .waiting
            .as_ref()
            .filter(|_| row.state == vilago_core::State::Claimed)
        else {
            continue;
        };
        if !replied_since(home, &st.registry, &row.origin, w) {
            continue;
        }
        let wrote = tasks.append_if(
            &row.id,
            &row.origin,
            None,
            vilago_core::TaskAct::Replied { by: w.on.clone() },
            |r| r.state == vilago_core::State::Claimed && r.waiting.as_ref() == Some(w),
        )?;
        if wrote.is_some() {
            back.push(row.id.clone());
        }
    }
    if back.is_empty() {
        return Ok(());
    }
    hand_out(
        home,
        accounts,
        st,
        &tasks.sweep(vilago_core::Sweep::Tick)?.rows,
        &back,
        Why {
            said: "was waiting for its person's reply, which has come",
            because: "the person it waited for wrote in its chat",
        },
    )
}

/// **`key`'s rows in `conv` waiting for its own person's reply** (#1337),
/// as that person sees them: what its answer turn in their one-to-one is
/// told, since their message there hands each back. **And one their reply
/// has just handed back, before its turn runs** (deploy's review of #1342,
/// N1): the tick may record `Replied` before the answer turn to that same
/// message is prepared. One whose turn runs, `running`, is step 5's to tell.
pub(crate) fn waiting_for_them(
    home: &Path,
    key: &InstanceKey,
    conv: &ConvId,
    running: &[vilago_core::TaskId],
) -> Vec<vilago_core::Row> {
    let me = vilago_core::Party::Agent {
        instance: key.clone(),
    };
    let theirs = |w: &Option<vilago_core::Wait>| w.as_ref().is_some_and(|w| w.on == key.human);
    vilago_core::Tasks::open(home)
        .and_then(|t| t.view(&vilago_core::Viewer::Person { human: &key.human }))
        .map(|v| {
            v.rows()
                .iter()
                .filter(|r| {
                    r.addressee == me
                        && r.origin == *conv
                        && r.state == vilago_core::State::Claimed
                        && (theirs(&r.waiting) || (theirs(&r.answered) && !running.contains(&r.id)))
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// **Whether `w`'s person has written in `conv` since it began waiting**
/// (#1337): a message of theirs, by the key that signed it, among the chat's
/// newest -- where one written since is.
///
/// **Written, not spoken** (#1882 §5, Yuki's decision 2): a line said on a
/// call is a `Said` with no `msg`, and it doesn't count. On Yuki's 14 Nov call
/// his first words handed j8's waiting row back, twice, mid-call. A spoken
/// answer reaches a row only when the voice agent jots it as one.
fn replied_since(
    home: &Path,
    registry: &vilago_core::Humans,
    conv: &ConvId,
    w: &vilago_core::Wait,
) -> bool {
    let Ok(tail) = Timeline::open(home, conv).and_then(|tl| tl.conversation_tail(TURN_WINDOW))
    else {
        return false;
    };
    tail.iter().any(|e| {
        e.at >= w.since
            && matches!(e.kind, EventKind::Said { msg: Some(_), .. })
            && matches!(&e.actor, Actor::Person { key, .. }
                if registry.human_by_key(key.as_deref()).is_some_and(|h| h.id == w.on))
    })
}

/// **Hand back the rows a provider's hold kept** (#957 PR 2), at its reset:
/// those still open, as an install's settling does.
pub(crate) fn hand_back_held(at: Here<'_>, rows: &std::collections::BTreeSet<String>) {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    if rows.is_empty() {
        return;
    }
    let back = || -> Result<()> {
        let tasks = vilago_core::Tasks::open(home)?;
        // **A sweep** (#1022): the rows a provider's hold kept, by id.
        let swept = tasks.sweep(vilago_core::Sweep::Tick)?;
        let all = swept.rows;
        let ids: Vec<vilago_core::TaskId> = all
            .iter()
            .filter(|r| rows.contains(&r.id.0) && !r.state.is_terminal())
            .map(|r| r.id.clone())
            .collect();
        // **Nor one another parker has** (#1690): one that waited for its
        // person's reply before the limit cut its turn (#1337; deploy's review
        // of #1342, H1) is handed back by that reply, and so for each.
        let ids = parked::not_parked_elsewhere(
            &parked::Seen {
                home,
                all: &swept.all,
                rows: &all,
            },
            ids,
            parked::PROVIDER_HOLD,
        )?;
        if ids.is_empty() {
            return Ok(());
        }
        hand_out(
            home,
            accounts,
            st,
            &all,
            &ids,
            Why {
                said: "was held for its provider's limit, which has reset",
                because: "the provider's limit has reset",
            },
        )
    };
    if let Err(e) = back() {
        eprintln!("vilago: could not hand back the rows a hold kept: {e:#}");
    }
}

/// **Hand back, or fail, each row whose install question has settled**
/// (#346). A work turn that asked for a tool with `install_tool` stopped and
/// left its row Claimed; this is what picks it up again.
///
/// `Resumed` is recorded BEFORE acting, like an install's `Announced`, so a
/// row is handed back or failed at most once -- a failure after that leaves a
/// Claimed row the sweep reports, which is visible, rather than a row handed
/// out on every tick. A row somebody already closed, failed, declined or
/// cancelled is left as it is.
pub(crate) fn settle_rows_waiting_on_installs(at: Here<'_>) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let installs = vilago_core::Installs::open(home)?;
    let settled = installs.settled_rows()?;
    let landed =
        installs.landed_unrowed(vilago_core::now().saturating_sub(CARRY_ON_AFTER_AN_INSTALL))?;
    if settled.is_empty() && landed.is_empty() {
        return Ok(());
    }
    let tasks = vilago_core::Tasks::open(home)?;
    // **A sweep** (#1022): the rows an install that finished was holding.
    let rows = tasks.sweep(vilago_core::Sweep::Tick)?.rows;
    let mut back = Vec::new();
    for o in settled {
        installs.resumed(o.proposal)?;
        let Some(row) = rows.iter().find(|r| r.id == o.task) else {
            continue;
        };
        if row.state.is_terminal() {
            println!(
                "vilago: {} was waiting on {}, and is already settled; leaving it",
                o.task.0, o.tool
            );
            continue;
        }
        let why = match &o.settled {
            vilago_core::installs::Settled::Installed { .. } => {
                back.push(o.task.clone());
                continue;
            }
            vilago_core::installs::Settled::Declined => {
                let who = st
                    .registry
                    .humans
                    .iter()
                    .find(|h| h.id == o.human)
                    .map(|h| h.display.clone())
                    .unwrap_or_else(|| o.human.0.clone());
                format!("{who} said no")
            }
            vilago_core::installs::Settled::Failed { reason } => reason.clone(),
        };
        println!(
            "vilago: {} waited on {} and it was not installed: {why}",
            o.task.0, o.tool
        );
        // **Not over an end since the sweep** (#1529, B7), and as the state
        // table takes it (#1630).
        tasks.apply_as_harness(
            &o.task,
            &row.origin,
            None,
            Some(vilago_core::Action::Fail),
            vilago_core::TaskAct::Failed {
                note: Some(format!("{} was not installed: {why}.", o.tool)),
                files: Vec::new(),
            },
            |now| !now.state.is_terminal(),
        )?;
    }
    // **An install asked from a turn with no row gives its agent one** (#2058),
    // in the chat it asked from, to carry on: "from my next turn", as the
    // room was told, is this one. Recorded before acting, at most once.
    let mut carried = Vec::new();
    for l in landed {
        installs.resumed(l.proposal)?;
        let key = InstanceKey {
            human: l.human.clone(),
            agent: l.asked_by.clone(),
        };
        let note = format!(
            "The foreman installed {} {}, which you asked for in this chat, in a turn that \
             wasn't on a task. It is on your PATH now: carry on with what your person asked you \
             here.",
            l.tool, l.version
        );
        if let Some(id) = parked::carry_on(
            &tasks,
            &l.conv,
            &key,
            &format!("Carry on with {}: it is installed", l.tool),
            &note,
            &l.tool,
        )? {
            carried.push(id);
        }
    }
    if back.is_empty() && carried.is_empty() {
        return Ok(());
    }
    let rows = tasks.sweep(vilago_core::Sweep::Tick)?.rows;
    if !back.is_empty() {
        hand_out(
            home,
            accounts,
            st,
            &rows,
            &back,
            Why {
                said: "was waiting on an install that has finished",
                because: "the tool its turn asked for is installed now",
            },
        )?;
    }
    if !carried.is_empty() {
        hand_out(
            home,
            accounts,
            st,
            &rows,
            &carried,
            Why {
                said: "carries on after an install its turn, on no row, asked for",
                because: "the tool its turn asked for is installed now",
            },
        )?;
    }
    Ok(())
}

/// **How long after an install lands its agent still carries on from it**
/// (#2058), with no row: an hour. One that landed longer ago -- while the
/// harness was down, or before this was kept -- starts nothing; its room
/// was told.
pub(crate) const CARRY_ON_AFTER_AN_INSTALL: u64 = 3600;

/// Why a row is being handed out, in the two places it has to be said.
///
/// A named pair rather than two `&str` parameters: they are both strings and
/// both about the same event, which is exactly the shape that gets passed in
/// the wrong order and reads fine either way.
#[derive(Clone, Copy)]
pub(crate) struct Why {
    /// For the log line, which reads `"<id> <said>; <agent> is picking it up"`.
    pub(crate) said: &'static str,
    /// For the room's own record, as a `Decision`'s reason.
    pub(crate) because: &'static str,
}

/// Give a set of rows back to their addressees and start them.
///
/// **One path, called by boot and by the sweep.** `recover_dropped_work` used
/// to hold this inline, and the comment above it records what a second
/// implementation cost last time -- a per-row spawn that threw away the
/// asked-for ordering the pure functions go to trouble to produce. A sweep
/// with its own copy would have found a new way to lose it.
pub(crate) fn hand_out(
    home: &Path,
    accounts: &AccountMap,
    st: &State,
    rows: &[vilago_core::Row],
    ids: &[vilago_core::TaskId],
    why: Why,
) -> Result<()> {
    let mut by_agent: Vec<(InstanceKey, Vec<vilago_core::TaskId>)> = Vec::new();
    for id in ids {
        let Some(row) = rows.iter().find(|r| r.id == *id) else {
            continue;
        };
        let vilago_core::Party::Agent { instance } = &row.addressee else {
            continue;
        };
        match by_agent.iter_mut().find(|(k, _)| k == instance) {
            Some((_, ids)) => ids.push(id.clone()),
            None => by_agent.push((instance.clone(), vec![id.clone()])),
        }
    }

    for (instance, ids) in by_agent {
        // **No conversation is resolved here**, and that is the fix rather than
        // an omission: these rows are grouped by AGENT and need not share a
        // room, so `conv_of(&all, &ids[0])` answered for the first row and
        // every other row in the group inherited it. `work_turn` reads each
        // row's own. A row with no conversation at all is caught there, by the
        // same `tasks.row` that reads it.
        for id in &ids {
            // Said in the room's record, because a row that silently changes
            // hands twice is a row nobody can account for afterwards.
            if let Some(tl) = rows
                .iter()
                .find(|r| r.id == *id)
                .and_then(|r| Timeline::open(home, &r.origin).ok())
            {
                let _ = tl.append(
                    Actor::Harness,
                    None,
                    EventKind::Decision {
                        what: format!("{} is being worked again", id.0),
                        reason: why.because.into(),
                    },
                );
            }
            println!("vilago: {} {}; {instance} is picking it up", id.0, why.said);
        }
        let w = Work {
            handed_on: true,
            home: home.to_path_buf(),
            accounts: accounts.clone(),
            st: std::sync::Arc::new(st.clone()),
            key: instance.clone(),
            // Resolved, not assumed: a restart must not promote a stranger's
            // row to the owner's authority just because the harness is what
            // picked it back up. **Per row**, because this group's rows can
            // have different posters and `&ids[0]` answered for all of them --
            // the same defect as the conversation above, on the field that
            // gates `remember` (ADR 0001 §7).
            requester: None,
            unattended: false,
        };
        work_each_room(w, ids, Again::Always);
    }
    Ok(())
}

/// **A step whose failure is said, not returned** (#1531, B8): what came
/// before it stands, and returning would leave the rest undone.
pub(crate) fn logged<T>(r: Result<T>, what: &str) {
    if let Err(e) = r {
        eprintln!("vilago: {what} failed: {e:#}");
    }
}

/// Only one wake delivery at a time.
///
/// The cursor advances AFTER delivery, deliberately -- see [`wake_cursor`].
/// That is safe for one deliverer and wrong for two: both read the same seq,
/// both build the same batch, and the room gets every wake twice. Advancing
/// first would remove the duplicate and reintroduce the loss this is written
/// to avoid, so the fix is to have one deliverer rather than to move the
/// advance.
///
/// In-process is enough. `deliver_wakes` is called by the harness only, and
/// both callers are in this file: the end of a walk, and the end of a call.
///
/// **The call is the second caller and it was missing.** This comment used to
/// say "exactly one caller, at the end of a walk". MEASURED 2026-09-19: a call
/// raised #t212 through its rows turn, the store recorded it, and nothing
/// else happened -- the row was not on its addressee's board and nobody was
/// told it existed. The write had genuinely succeeded, which is why neither
/// symptom points at the cause.
///
/// **One per home** (#683): the tests run many homes in one process, and one
/// lock for all of them made every test's deliveries wait for every other's.
///
/// **Each install's** (#1666), by the home it is locked for ([`ByHome`]).
pub(crate) static WAKE_LANE: ByHome<PathBuf> = ByHome {
    locks: |s| &s.wake_lane,
    home: PathBuf::as_path,
};

/// Only one board refresh at a time.
///
/// `refresh_board` reads the card index, and on a room that has none sends the
/// card and writes its message id back -- with the send in between, which is an
/// await and cannot be inside the index's lock. Two refreshes for one room
/// would each find no card and each send one, leaving the room with two boards
/// and the index pointing at whichever landed second.
///
/// Taken INSIDE [`WAKE_LANE`], never the other way round: `deliver_wakes`
/// refreshes every touched board before it wakes anybody. One per home, as
/// [`WAKE_LANE`] is.
///
/// **Each install's** (#1666), by the home it is locked for ([`ByHome`]).
pub(crate) static BOARD_LANE: ByHome<PathBuf> = ByHome {
    locks: |s| &s.board_lane,
    home: PathBuf::as_path,
};

/// Agents with a turn running right now, anywhere.
///
/// For the marker file `deploy/install.sh` reads ([`in_flight_dir`]), so a
/// deploy does not restart the harness under a running turn. Held in memory on
/// purpose: it describes THIS process's running turns, and a restart has none.
///
/// **The ring does not read it** (#621). It used to pass over an agent with a
/// turn running in another room, so a group message that named nobody went
/// to the next agent, or to nobody when that agent was the only one. What an
/// agent does in one room does not change whether it answers in another (Yuki,
/// 2026-09-30).
///
/// **A count, not a set** (#353). One agent can have turns running in two
/// rooms at once. As a set, the first to finish took the agent out of the
/// ring and removed the marker file `deploy/install.sh` reads while the second
/// was still running, so a deploy could restart the harness on top of it.
/// Found by reading the code, not reproduced. The marker is now written when
/// the first turn starts and removed when the last one ends, both under the
/// set's lock.
///
/// **By home and agent name** (#683). It was by name alone, with the home the
/// marker went under kept beside it as the first home a process served: the
/// tests run many homes in one process, and every test's marker went into
/// one of them.
///
/// **Each install's** (#1666), with its hooks ([`WorkState`]'s `Default`):
/// held in the install whose home its key names, and its keys read across
/// every install.
pub(crate) static IN_FLIGHT: InFlightTurns = InFlightTurns;

/// [`IN_FLIGHT`], over every install.
pub(crate) struct InFlightTurns;

impl InFlightTurns {
    /// Held for a turn of `key.1`'s, in `key.0`'s install.
    fn hold(&self, key: (PathBuf, String)) -> vilago_core::held::Hold<(PathBuf, String)> {
        state(&key.0).in_flight.hold(key)
    }

    /// **Every install's**, by home, as the static's keys were: the read
    /// across homes that `toolupdate` and `cleanup` make (#1666).
    pub(crate) fn keys(&self) -> Vec<(PathBuf, String)> {
        vilago_core::install::Install::each()
            .into_iter()
            .flat_map(|i| i.get::<WorkState>().in_flight.keys())
            .collect()
    }
}

/// **Whether `agent` has a turn running in `home`** (#2214): what a removal
/// waits out before it takes the agent's account away.
pub(crate) fn has_a_turn_running(home: &Path, agent: &vilago_core::AgentId) -> bool {
    IN_FLIGHT
        .keys()
        .iter()
        .any(|(h, a)| h == home && *a == agent.0)
}

/// Marks an agent as having a turn running for as long as this value lives.
///
/// RAII rather than a matching remove, because the walk `continue`s out of its
/// loop body from several places and a turn that failed to clear its mark would
/// leave its marker file behind and refuse every deploy until the harness
/// restarted.
pub(crate) struct InFlight {
    _held: vilago_core::held::Hold<(PathBuf, String)>,
}

/// CLI sessions with a turn running on them right now, and how many.
///
/// **A detector, and the thing it detected has been fixed** (#239). Two turns
/// sharing a session key both pass `--resume <same id>`. MEASURED 2026-09-22 on
/// claude 2.1.278: both succeed, both write into the one transcript, both new
/// entries carry the same `parentUuid`, and a later turn follows ONE of those
/// branches with no knowledge of the other. The loser's work is not corrupted;
/// it is dropped out of the agent's own conversation.
///
/// The pair that did it was an `Answer` and a `Work` for one agent in one
/// room, which shared an empty `session_suffix`. They no longer do, so on the
/// phase table as it stands this should never fire: every phase has its own
/// suffix, and two turns of one phase are serialised -- work on the agent's
/// work lane, answers on the room lane.
///
/// **Kept precisely because that is an argument rather than a mechanism.**
/// Nothing stops a later phase from sharing a suffix again, and the failure is
/// silent when it happens: the agent answers normally and the loss only shows
/// up later as a turn it has no memory of. A line in the journal is cheap; the
/// investigation that found this the first time was not.
///
/// Nothing here stops it, because both available fixes cost something real and
/// the choice belongs in #239. What this does is put it in the journal instead
/// of leaving it silent, which is why it took a separate investigation to find.
///
/// **Spawned turns only.** A routed turn's conversation is a `History` file the
/// harness appends to itself; two of those interleave rather than fork, which
/// is a different question and is not what was measured here.
///
/// A count rather than a set, for `owed_work`'s reason: two turns can be on one
/// session at once and a set would let the first to finish clear the second's
/// mark.
///
/// By home and session key (#683): a one-to-one's session key is made of its
/// two addresses, the same in every test install.
///
/// **The install's** (#1666).
fn live_sessions(home: &Path) -> &'static vilago_core::held::Held<(PathBuf, String)> {
    &state(home).live_sessions
}

/// Marks a CLI session busy for as long as this value lives, and says so if it
/// was already busy.
///
/// RAII for `InFlight`'s reason: a spawned turn returns early from several
/// places, and a mark left behind would report every later turn as a clash.
pub(crate) struct SessionInUse {
    _held: vilago_core::held::Hold<(PathBuf, String)>,
}

impl SessionInUse {
    pub(crate) fn mark(home: &Path, skey: &str) -> Self {
        let held = live_sessions(home).hold((home.to_path_buf(), skey.to_string()));
        let n = held.holders_when_taken();
        if n > 1 {
            // Not told to the agent: there is nothing it could do about it,
            // and a turn warned that its conversation may vanish would spend
            // the turn on that. This is for whoever reads the journal later
            // wondering why an agent has no memory of a turn it took.
            let said = format!(
                "vilago: {n} turns are running on session {skey} at once -- \
                 one of their conversations will be dropped (#239)"
            );
            // **A test can't pass with two** (#2256, D4): the #239 case is a
            // hard rule, MEASURED again on claude 2.1.352. It fails the test
            // even from a spawned turn, whose panic `recording_a_panic`
            // catches (j2's review of #2271).
            slots::broke(home, "#239", said);
        }
        Self { _held: held }
    }

    /// **The session, if nothing holds it** (#2256 PR 3, D4): the try-take
    /// on a work turn's trunk. A turn that loses doesn't wait, and holds
    /// nothing: it forks (`branches::choose`).
    pub(crate) fn try_take(home: &Path, skey: &str) -> Option<Self> {
        live_sessions(home)
            .claim((home.to_path_buf(), skey.to_string()))
            .map(|held| Self { _held: held })
    }
}

/// Agents with work turns **queued or running** in this process.
///
/// Not the same question as [`IN_FLIGHT`], which is about a turn that has
/// STARTED. A batch of rows handed to an agent waits on that agent's work
/// lane, and a row sitting in that queue is not stranded even though nothing
/// is running for it yet -- it is next. The sweep in [`sweep_stranded_rows`]
/// needs the wider question, because acting on a queued row would run it
/// twice.
///
/// A count rather than a set: two batches can be outstanding for one agent at
/// once, and a set would let the first to finish clear the second's mark.
///
/// **In memory on purpose**, like [`IN_FLIGHT`] and for the same reason: it
/// describes this process's own pending work, and a restart has none. The home
/// lock (`hold_the_home`) is what makes that complete rather than partial --
/// no second harness can be holding work against the same board.
///
/// **By home and agent** (#683): the tests run many homes in one process,
/// each with a yuki/j1, and one test's queued work made another's j1 look busy,
/// so its stranded rows were never reported.
///
/// **The install's** (#1666).
fn owed_work(home: &Path) -> &'static vilago_core::held::Held<(PathBuf, InstanceKey)> {
    &state(home).owed_work
}

/// Marks an agent as owed work for as long as this value lives.
///
/// Taken **before** the batch is spawned rather than inside it, so the window
/// between deciding to hand work over and the lane picking it up is covered.
/// That window is where a sweep would otherwise see an idle agent and a row
/// nobody appears to be on.
pub(crate) struct OwedWork {
    _held: vilago_core::held::Hold<(PathBuf, InstanceKey)>,
}

impl OwedWork {
    pub(crate) fn on(home: &Path, key: &InstanceKey) -> Self {
        Self {
            _held: owed_work(home).hold((home.to_path_buf(), key.clone())),
        }
    }

    /// Every agent of `home` with work queued or running here.
    ///
    /// **The key is the `InstanceKey` itself**, not its rendering. A map keyed
    /// by string would need parsing back, and a parse that cannot fail is the
    /// kind of thing that quietly starts failing when a name grows a slash.
    pub(crate) fn busy(home: &Path) -> Vec<InstanceKey> {
        owed_work(home)
            .keys()
            .into_iter()
            .filter(|(h, _)| h == home)
            .map(|(_, k)| k)
            .collect()
    }
}

/// **Which rows each agent has a work turn queued or running on** (#851), and
/// the row's newest transition when it was handed.
///
/// A row reaches a work turn by three paths: a delivered wake, `start_work` for
/// a row the answering turn claimed, and a sweep's `hand_out`. More than one can
/// fire for the same row. MEASURED in `hermetic::a_row_is_worked_once`, each
/// time as two asks for one row:
/// - a turn started by `hand_out` or `start_work` left the wake cursor behind
///   the row's creation, so the turn's own closing `deliver_wakes` handed the
///   row to the same agent again;
/// - a row the wake had already handed out was started a second time when the
///   answering turn claimed it, with no cursor behind at all.
///
/// Each double queued on the same lane and ran once the first had finished: a
/// second model call on a row the agent had already worked.
///
/// **What counts as a repeat:** the agent already has a turn on the row, and
/// nothing has happened to the row since it was handed except the agent's own
/// acts. Anything another party did since (a person allowing it, a row
/// reassigned back) is news the queued turn may not have seen, so that row is
/// handed out again.
///
/// In memory, for the reason [`owed_work`] is: it describes this process's own
/// queued work, and a restart has none.
///
/// **The install's** (#1666).
fn row_turns(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::BTreeMap<RowKey, RowTurns>> {
    &state(home).row_turns
}

/// A row's turns are counted per home, agent and row: the tests run many homes
/// in one process, each with a yuki/j1 and a t1 (#683).
type RowKey = (PathBuf, InstanceKey, vilago_core::TaskId);

/// How many turns one agent has queued or running on one row, and the store's
/// tip when the last of them was handed. Anything on the row after `seen` is
/// newer than every turn queued for it.
struct RowTurns {
    turns: usize,
    seen: u64,
}

/// One queued or running turn on a row, given back when dropped. RAII for the
/// reason `OwedWork` gives: a turn that panics must not leave the row looking
/// worked on for the life of the process, because then no wake could ever
/// reach it again.
struct RowTurn {
    key: RowKey,
}

impl Drop for RowTurn {
    fn drop(&mut self) {
        let mut turns = row_turns(&self.key.0)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(t) = turns.get_mut(&self.key) {
            t.turns = t.turns.saturating_sub(1);
            if t.turns == 0 {
                turns.remove(&self.key);
            }
        }
    }
}

/// Whether handing out a row may repeat a turn its agent already has on it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Again {
    /// A sweep or a finished install handing a row back on purpose. Always
    /// queued: the reason it is being handed is the row's own state, which no
    /// transition shows.
    Always,
    /// A wake, or a row the answering turn claimed. Not when it would be a
    /// repeat (see [`row_turns`]).
    IfNew,
}

/// A turn on `id` for `key`, or `None` when `again` forbids a repeat and this
/// would be one.
///
/// `tip` is the task store's tip now. `all` reads every transition, and is
/// called only when the row already has a turn and `again` is `IfNew`. A first
/// hand-out reads nothing, and that is every hand-out but a repeat: `all` is
/// O(history) (`Tasks::rows`).
fn take_row_turn(
    home: &Path,
    key: &InstanceKey,
    id: &vilago_core::TaskId,
    tip: u64,
    all: impl FnOnce() -> Vec<vilago_core::Transition>,
    again: Again,
) -> Option<RowTurn> {
    let me = vilago_core::Party::Agent {
        instance: key.clone(),
    };
    let k = (home.to_path_buf(), key.clone(), id.clone());
    let mut turns = row_turns(home).lock().unwrap_or_else(|e| e.into_inner());
    match turns.get_mut(&k) {
        Some(t) => {
            if again == Again::IfNew {
                let news = all()
                    .iter()
                    .any(|tr| tr.id == *id && tr.seq > t.seen && tr.by.as_ref() != Some(&me));
                if !news {
                    return None;
                }
            }
            t.turns += 1;
            t.seen = t.seen.max(tip);
        }
        None => {
            turns.insert(
                k.clone(),
                RowTurns {
                    turns: 1,
                    seen: tip,
                },
            );
        }
    }
    Some(RowTurn { key: k })
}

/// Give back what is owed, then stop.
///
/// **There was no signal handling anywhere in this workspace.** SIGTERM took
/// the default action and the process died wherever it was -- and because a
/// claim is written BEFORE the turn runs, a death in between left the claim
/// standing and the reply unsent. Every later copy of that message was then
/// correctly ignored as already-handled, so the person saw the sign-of-life
/// reaction and then nothing, for ever. No refusal, no error, no retry.
///
/// **Release rather than drain.** Waiting for the turn to finish would be
/// better for the person and is not available at a price worth paying: a work
/// turn's ceiling is an hour and a supervisor's stop timeout is thirty
/// seconds, so the wait would usually end in SIGKILL with the claim still held
/// -- the same failure, later. Handing the claim back turns a silent permanent
/// drop into a message the next process answers, which is the duplicate risk
/// the dedupe window already exists to handle.
///
/// **Both signals.** SIGINT is a person at a terminal and SIGTERM is the
/// supervisor; the message is equally lost either way, so they get the same
/// handler rather than the default action for one of them.
///
/// **What this does NOT do**, said plainly because the next reader will ask:
/// it does not wait for the in-flight turn, and it does not reach the spawned
/// agent processes. A held Claude Code process leads its own process group
/// (`process_group(0)` in `ClaudeCode::command`, #331) so that `Live::end` can
/// signal what it started; a Codex process does not. Neither is signalled
/// from here: under systemd's `KillMode=control-group` or a container's PID 1
/// they go with us because they are in our cgroup or PID namespace, not
/// because of any process group. A bare detached `vilago run` on a host with
/// neither would orphan them -- covered by neither this nor the supervisor,
/// and worth its own issue rather than a guess here.
pub(crate) fn stop_without_dropping_a_message(home: &Path) {
    let home = home.to_path_buf();
    tokio::spawn(async move {
        let mut term =
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(s) => s,
                Err(e) => {
                    // Said out loud: without this the old behaviour is back and
                    // nothing would announce it.
                    eprintln!(
                        "vilago: no SIGTERM handler, so a restart will drop a message: {e:#}"
                    );
                    return;
                }
            };
        let why = tokio::select! {
            _ = term.recv() => "SIGTERM",
            _ = tokio::signal::ctrl_c() => "SIGINT",
        };
        println!("vilago: {why} -- stopping");
        give_back_unfinished_claims(&home);
        // **Stop the CLI processes we spawned** (#434), before the exit below
        // runs no `Drop`. A supervised harness would have its cgroup or PID
        // namespace end them; a bare detached `vilago run` (#198) has neither.
        stop_spawned_agents();
        // **Exit here rather than unwinding.** The accounts directory takes one
        // process at a time, and the supervisor starts the replacement as soon
        // as this one is gone -- so holding dc-core open through a graceful
        // teardown is how the next process fails to open it. Everything that
        // had to be written has been.
        std::process::exit(0);
    });
}

/// Where a turn in flight is visible from OUTSIDE the process.
///
/// **So a deploy can refuse to kill one.** [`IN_FLIGHT`] is in memory, which is
/// useless to `deploy/install.sh`, a different process about to `systemctl
/// restart` this one.
///
/// MEASURED 2026-09-18, which is why this exists: a deploy landed 473 seconds
/// into j1's work turn on #t189. `recover_dropped_work` picked the row back up
/// and it was redone in 86s, so nothing was lost but time -- about
/// twenty-five minutes of it, and the person watching saw a build stall with
/// no reason given.
///
/// One empty file per agent, created when a turn starts and removed when it
/// ends. **Cleared at boot**, because a process that has just started has no
/// turns running, so a crash cannot leave a stale file blocking every future
/// deploy.
pub(crate) fn in_flight_dir(home: &Path) -> PathBuf {
    home.join("in-flight")
}

/// Forget any turn the last process was running. See [`in_flight_dir`].
pub(crate) fn no_turns_are_running(home: &Path) {
    let d = in_flight_dir(home);
    if let Ok(entries) = std::fs::read_dir(&d) {
        for e in entries.flatten() {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

impl InFlight {
    pub(crate) fn mark(home: &Path, agent: &vilago_core::AgentId) -> Self {
        Self {
            _held: IN_FLIGHT.hold((home.to_path_buf(), agent.0.clone())),
        }
    }
}

/// The agent's marker in its home's [`in_flight_dir`], written when its first
/// running turn starts. The signature is `Held`'s hook type.
///
/// **It says which process wrote it, and since when** (#868): `pid <pid>
/// since <unix seconds>`. A deploy check reading it can then say how long a
/// marker has been held, and that one whose process is gone is stale, rather
/// than only that something is in flight. A file that was empty before this
/// still counts as a marker: the check is that it exists.
fn mark_in_flight_dir((home, agent): &(PathBuf, String)) {
    let d = in_flight_dir(home);
    let _ = std::fs::create_dir_all(&d);
    let _ = std::fs::write(
        d.join(agent),
        format!("pid {} since {}\n", std::process::id(), vilago_core::now()),
    );
}

/// Removed when its last running turn ends.
fn unmark_in_flight_dir((home, agent): &(PathBuf, String)) {
    let _ = std::fs::remove_file(in_flight_dir(home).join(agent));
}

/// Start `ids` as `w.key`'s work: queued per room, for the dispatcher.
///
/// **Per room, not per batch** (#618). One batch can hold rows from several
/// rooms -- `wakes_for` folds a party's wakes into one with no room check, and
/// the sweep groups a restart's rows by agent -- and a row in one room has no
/// reason to wait for a row in another, because the two run on different
/// sessions. Within a room the rows run one at a time, in the order given,
/// which is the order they were asked for.
///
/// [`OwedWork`] is taken for each row **as it is queued**, so the agent
/// counts as owed work from here until its last row is done, with no window
/// in which `sweep_stranded_rows` sees it idle.
pub(crate) fn work_each_room(
    w: Work,
    ids: Vec<vilago_core::TaskId>,
    again: Again,
) -> Vec<vilago_core::TaskId> {
    // **A sweep** (#1022): handing rows out orders them install-wide.
    let (tasks, rows, tip) = match vilago_core::Tasks::open(&w.home)
        .and_then(|t| Ok((t.sweep(vilago_core::Sweep::HandOut)?.rows, t.tip()?, t)))
        .map(|(rows, tip, t)| (t, rows, tip))
    {
        Ok(read) => read,
        Err(e) => {
            eprintln!(
                "vilago: could not read the board to start {}'s work: {e:#}",
                w.key
            );
            return Vec::new();
        }
    };
    // **A turn per row is taken here, before anything is spawned** (#851), so
    // a second hand-out of the same row, from any path, sees this one.
    let mut handed = Vec::new();
    let mut turns: Vec<(vilago_core::TaskId, RowTurn)> = Vec::new();
    for id in ids {
        // A store that cannot be read shows no news, so the repeat is
        // refused: the turn already on the row is still there to do it.
        let all = || {
            tasks
                .sweep(vilago_core::Sweep::HandOut)
                .map(|s| s.all)
                .unwrap_or_default()
        };
        match take_row_turn(&w.home, &w.key, &id, tip, all, again) {
            Some(t) => {
                handed.push(id.clone());
                turns.push((id, t));
            }
            None => println!(
                "vilago: {} already has a turn on {}; not handing it again",
                w.key, id.0
            ),
        }
    }
    let w = std::sync::Arc::new(w);
    slots::note_operator(&w.home, &w.st.registry);
    // **At `"slots"` a row in a busy chat may start beside what runs** (#2256
    // PR 5): the dispatcher says why when one waits (D8), not this.
    let per_chat = slots::Settings::read(&w.home).mode == crate::config::WorkMode::PerChat;
    for (room, ids) in by_room(&rows, handed.clone()) {
        let mine: Vec<(vilago_core::TaskId, RowTurn)> = ids
            .into_iter()
            .filter_map(|id| {
                let at = turns.iter().position(|(t, _)| *t == id)?;
                Some(turns.remove(at))
            })
            .collect();
        let lane: LaneKey = (w.home.clone(), w.key.clone(), room.clone());
        // **Said before this batch queues** (#838): whatever is running on
        // the lane now is what these rows wait for.
        // A sweep handing back the running row itself is not waiting on it.
        if let Some((running, for_how_long)) = running_on(&lane).filter(|_| per_chat) {
            let waiting: Vec<vilago_core::TaskId> = mine
                .iter()
                .map(|(id, _)| id.clone())
                .filter(|id| *id != running)
                .collect();
            if !waiting.is_empty() {
                tokio::spawn(say_queued_behind(
                    std::sync::Arc::clone(&w),
                    room.clone(),
                    waiting,
                    running,
                    for_how_long,
                ));
            }
        }
        // **Queued on the lane, and taken from it in order** (#1649): a stat
        // row first, then a row a stat paused, then urgent rows in the order
        // they were marked, then the rest in the order they came.
        enqueue(&lane, &w, mine);
    }
    handed
}

/// **The turns waiting for one agent in one room** (#1649; #2256 PR 2):
/// its rows, each with its own turn and owed work ([`Queued`]), and its next
/// steps, at the front. The dispatcher starts them (`dispatcher::dispatch`).
#[derive(Default)]
pub(crate) struct LaneQueue {
    waiting: Vec<Queued>,
    /// Next steps (`|next`), asked before the rows, as they ran between
    /// rows on the lane.
    steps: Vec<dispatcher::QueuedStep>,
    /// How many of its turns run now: the queue is kept while one does,
    /// for its watch's `joined` and `paused_now`.
    running: usize,
    /// Bumped whenever a row joins, so a running turn's watch looks again.
    joined: u64,
    /// **The rows running now that their watch paused for a stat** (j2's
    /// review of #1819): set by the watch as it pauses one, read and cleared
    /// when its run ends (`dispatcher::run_a_row`). Only a pause during this
    /// run puts a row back: `Row::paused` lasts until the row moves, and a
    /// row paused once and stopped later for another reason is left as any
    /// stopped row is. A set, by row (#2256 PR 5): at `"slots"` a lane runs
    /// several rows, and another's run ending, or starting, must not take
    /// a paused row's mark with it.
    paused_now: std::collections::BTreeSet<vilago_core::TaskId>,
    /// **The rows running now that their agent's pause stopped** (#2256 PR
    /// 6; D6): set before each is stopped (`dispatcher::stop_every_turn_of`),
    /// read and cleared when its run ends, as [`Self::paused_now`] is. Apart
    /// from it, since a held row goes back saying nothing.
    held_now: std::collections::BTreeSet<vilago_core::TaskId>,
    /// Why each waiting row waits, as the last pass said (D3).
    why: std::collections::BTreeMap<vilago_core::TaskId, slots::Wait>,
    /// The rows told they wait for their pointer (D8): once each.
    told: std::collections::BTreeSet<vilago_core::TaskId>,
}

/// **A row waiting on its lane** (#1649): the `Work` it was handed with,
/// when it came, and its turn and owed work, held until its own work turn has
/// ended, which covers the closing `deliver_wakes` inside it.
struct Queued {
    id: vilago_core::TaskId,
    w: std::sync::Arc<Work>,
    came: u64,
    _turn: RowTurn,
    _owed: OwedWork,
}

/// The install's waiting rows, by lane (#1649).
fn lane_queues(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::BTreeMap<LaneKey, LaneQueue>> {
    &state(home).lane_queues
}

/// **`rows` join `lane`'s queue** (#1649), and the dispatcher is asked. A
/// row already waiting there keeps its place, and its new turn is let go.
fn enqueue(lane: &LaneKey, w: &std::sync::Arc<Work>, rows: Vec<(vilago_core::TaskId, RowTurn)>) {
    {
        let mut all = lane_queues(&lane.0)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let q = all.entry(lane.clone()).or_default();
        for (id, turn) in rows {
            if q.waiting.iter().any(|o| o.id == id) {
                continue;
            }
            q.waiting.push(Queued {
                id,
                w: std::sync::Arc::clone(w),
                came: dispatcher::came(&lane.0),
                _turn: turn,
                _owed: OwedWork::on(&w.home, &w.key),
            });
        }
        q.joined += 1;
    }
    dispatcher::dispatch(&lane.0);
}

/// **Where a waiting row goes in its queue** (#1649), lowest first: a stat,
/// then a row a stat paused or its agent's pause held (#2256 PR 6), then
/// urgent rows by when they were marked, then the rest by when they came,
/// install-wide (D3).
fn place(row: Option<&vilago_core::Row>, came: u64) -> (u8, u64) {
    use vilago_core::Urgency;
    let Some(r) = row else {
        return (3, came);
    };
    match &r.mark {
        Some(m) if m.level == Urgency::Stat => (0, m.seq),
        _ if r.paused.is_some() || r.held.is_some() => (1, came),
        Some(m) => (2, m.seq),
        None => (3, came),
    }
}

/// **Whether a row whose run just ended goes back in its queue**
/// (#1649; #2256 PR 6), and how.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Back {
    /// It doesn't.
    No,
    /// Paused for a stat during the run: back, and its chat is told.
    Paused,
    /// Held by its agent's pause during the run (D6): back, first, and
    /// nothing is said.
    Held,
}

/// **Whether `q`'s row was paused for a stat, or held by its agent's pause,
/// during the run that just ended** (#1649; j2's review of #1819; #2256 PR
/// 6): the watch, or the pause, said so, and the row is still its agent's
/// and `Claimed` -- paused, for a stat; and for a hold, not waiting for its
/// person's reply, which hands it back itself. A held row's `Held` line may
/// land after its turn has ended, so it isn't asked for. **Never a row of
/// an agent that is going or gone** (#2256 PR 6, must 1): a removal cancels
/// its rows, and none goes back.
fn paused_this_run(lane: &LaneKey, q: &Queued) -> Back {
    let (said, held) = lane_queues(&lane.0)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_mut(lane)
        .map_or((false, false), |l| {
            (l.paused_now.remove(&q.id), l.held_now.remove(&q.id))
        });
    if !(said || held) || crate::paused::is_gone(&q.w.home, &q.w.key) {
        return Back::No;
    }
    let me = vilago_core::Party::Agent {
        instance: q.w.key.clone(),
    };
    let row = vilago_core::Tasks::open(&q.w.home)
        .and_then(|t| t.sweep(vilago_core::Sweep::HandOut))
        .ok()
        .and_then(|s| s.rows.into_iter().find(|r| r.id == q.id))
        .filter(|r| r.state == vilago_core::State::Claimed && r.addressee == me);
    match row {
        Some(r) if held && r.waiting.is_none() => Back::Held,
        Some(r) if said && r.paused.is_some() => Back::Paused,
        _ => Back::No,
    }
}

/// **How many times a row has joined `lane`** (#1649), for a running
/// turn's watch to look again when one does.
fn joined_on(lane: &LaneKey) -> u64 {
    lane_queues(&lane.0)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(lane)
        .map_or(0, |q| q.joined)
}

/// **A stat row waiting on `lane`** (#1649), live and its agent's, that
/// isn't `running`: what the running turn is paused for.
fn stat_waiting<'a>(
    lane: &LaneKey,
    running: &vilago_core::TaskId,
    rows: &'a [vilago_core::Row],
) -> Option<&'a vilago_core::Row> {
    let me = vilago_core::Party::Agent {
        instance: lane.1.clone(),
    };
    let waiting: Vec<vilago_core::TaskId> = lane_queues(&lane.0)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(lane)
        .map(|q| q.waiting.iter().map(|o| o.id.clone()).collect())
        .unwrap_or_default();
    rows.iter().find(|r| {
        r.id != *running
            && waiting.contains(&r.id)
            && r.addressee == me
            && matches!(
                r.state,
                vilago_core::State::Open | vilago_core::State::Claimed
            )
            && r.mark
                .as_ref()
                .is_some_and(|m| m.level == vilago_core::Urgency::Stat)
    })
}

/// **The stat this running row is paused for, if it is** (#1649; D6).
///
/// At `"per-chat"`, a stat waiting in its own lane, as before. **At
/// `"slots"`** (#2256 PR 5), a stat with a slot free starts at once and
/// pauses nothing. **One told to wait at a cap** (its agent's, the
/// install's, its login's or the taper) pauses exactly one running row of
/// its agent's: the newest started that isn't stat or urgent, in the stat's
/// chat if one runs there, else in any. Each running row's watch asks, and
/// only that one is told yes. With none such, the stat waits first in its
/// queue: a stat never pauses a stat.
fn stat_pauses<'a>(
    home: &Path,
    lane: &LaneKey,
    running: &vilago_core::TaskId,
    rows: &'a [vilago_core::Row],
) -> Option<&'a vilago_core::Row> {
    if slots::Settings::read(home).mode == crate::config::WorkMode::PerChat {
        return stat_waiting(lane, running, rows);
    }
    let me = vilago_core::Party::Agent {
        instance: lane.1.clone(),
    };
    let at_a_cap: Vec<(vilago_core::TaskId, ConvId)> = lane_queues(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(l, _)| l.1 == lane.1)
        .flat_map(|(l, q)| {
            q.waiting
                .iter()
                .filter(|o| {
                    matches!(
                        q.why.get(&o.id),
                        Some(
                            slots::Wait::Agent(_)
                                | slots::Wait::Install(_)
                                | slots::Wait::Login(_)
                                | slots::Wait::Taper
                        )
                    )
                })
                .map(|o| (o.id.clone(), l.2.clone()))
                .collect::<Vec<_>>()
        })
        .collect();
    let (stat, room) = at_a_cap.iter().find_map(|(id, room)| {
        rows.iter()
            .find(|r| {
                r.id == *id
                    && r.addressee == me
                    && matches!(
                        r.state,
                        vilago_core::State::Open | vilago_core::State::Claimed
                    )
                    && r.mark
                        .as_ref()
                        .is_some_and(|m| m.level == vilago_core::Urgency::Stat)
            })
            .map(|r| (r, room))
    })?;
    let plain = |id: &vilago_core::TaskId| {
        rows.iter()
            .find(|r| r.id == *id)
            .is_some_and(|r| r.mark.is_none())
    };
    let mine: Vec<slots::Running> = slots::running(home)
        .into_iter()
        .filter(|r| r.agent == lane.1 && !r.row.0.starts_with("|next ") && plain(&r.row))
        .collect();
    let newest = mine
        .iter()
        .rev()
        .find(|r| r.room == *room)
        .or_else(|| mine.last())?;
    (newest.row == *running).then_some(stat)
}

/// **Which row each work lane is running, and since when** (#838), so a row
/// handed to a busy lane can say what it is waiting for.
///
/// A lane is (home, agent, room), the key of its [`LaneQueue`]. Rows in one
/// room run one at a time on it, so a one-second job waits behind whatever is
/// running, which can be a work turn of hours. The wait itself is kept: two
/// turns must never resume one session (`session_key` is per agent, room and
/// phase). What was missing is that nobody was told. On home, j1 had to say so
/// by hand.
///
/// In memory, for the reason [`owed_work`] is.
///
/// **The install's** (#1666).
#[allow(clippy::type_complexity)]
fn lane_runs(
    home: &Path,
) -> &'static std::sync::Mutex<
    std::collections::BTreeMap<LaneKey, (vilago_core::TaskId, std::time::Instant)>,
> {
    &state(home).lane_runs
}

type LaneKey = (PathBuf, InstanceKey, ConvId);

/// A lane's running row, cleared when dropped. RAII for the reason
/// [`RowTurn`] gives: a panicking turn must not leave its lane saying it is
/// still on that row.
struct LaneRun {
    key: LaneKey,
}

impl LaneRun {
    fn start(key: LaneKey, id: &vilago_core::TaskId) -> Self {
        lane_runs(&key.0)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), (id.clone(), std::time::Instant::now()));
        LaneRun { key }
    }
}

impl Drop for LaneRun {
    fn drop(&mut self) {
        lane_runs(&self.key.0)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

/// The row `lane` is running now, and for how long, or `None` when no work
/// turn is running on it.
fn running_on(lane: &LaneKey) -> Option<(vilago_core::TaskId, std::time::Duration)> {
    lane_runs(&lane.0)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(lane)
        .map(|(id, since)| (id.clone(), since.elapsed()))
}

/// What the room is told when rows wait behind a running one (#838).
///
/// From the agent, in the first person, because it is the agent's lane and
/// the person asked the agent. Whole minutes: the point is "a while" or
/// "just started", not a timer. It names the running row by its title
/// (#963), and no row by its number.
pub(crate) fn waits_text(
    waiting: usize,
    running: Option<&str>,
    for_how_long: std::time::Duration,
) -> String {
    let (rows, it) = if waiting == 1 {
        ("1 task waits".to_string(), "it")
    } else {
        (format!("{waiting} tasks wait"), "them")
    };
    let since = match for_how_long.as_secs() / 60 {
        0 => "under a minute ago".to_string(),
        1 => "a minute ago".to_string(),
        n => format!("{n} minutes ago"),
    };
    // A title in quotes; "another task" is no title, and has none.
    let running = running.map_or_else(|| "another task".to_string(), |t| format!("\"{t}\""));
    format!("⏸️ {rows} for {running}, which I started {since}. I'll start {it} when it's done.")
}

/// **What the room is told when urgent rows go ahead of the waiting ones**
/// (#1649): each by its title, or "an urgent task" when it has none here.
pub(crate) fn jumps_text(urgent: &[Option<String>], running: Option<&str>) -> String {
    let running = running.map_or_else(|| "another task".to_string(), |t| format!("\"{t}\""));
    let what = match urgent {
        [one] => one
            .as_ref()
            .map_or_else(|| "An urgent task".to_string(), |t| format!("\"{t}\"")),
        many => format!("{} urgent tasks", many.len()),
    };
    let it = if urgent.len() == 1 { "it" } else { "them" };
    format!("⏩ {what} jumped the queue: I'll start {it} next, after {running}.")
}

/// **What the room is told when a stat task pauses a running one** (#1649).
pub(crate) fn paused_text(paused: Option<&str>, stat: Option<&str>) -> String {
    let q = |t: Option<&str>, or: &str| t.map_or_else(|| or.to_string(), |t| format!("\"{t}\""));
    format!(
        "⏸️ I paused {} for the stat task {}, which starts now. I'll pick it up again right after.",
        q(paused, "a task"),
        q(stat, "another task")
    )
}

/// The running row's headline when it was raised in `room`, where the line
/// is posted; `None` -- "another task" -- for a row from anywhere else
/// (#1022), whose title is that room's business, and when the store can't be
/// read: never its number, which people don't see (#1070 PR 2b).
fn running_title(
    home: &Path,
    running: &vilago_core::TaskId,
    room: &ConvId,
    registry: &vilago_core::Humans,
) -> Option<String> {
    // A person's own one-to-one is theirs: its rows are named there.
    let persons: Vec<vilago_core::HumanId> = registry.seat_owner(room).into_iter().collect();
    let v = vilago_core::Tasks::open(home).and_then(|t| {
        t.view(&vilago_core::Viewer::Room {
            conv: room,
            persons: &persons,
            strangers: true,
            names: registry,
        })
    });
    v.ok()?.row(running).map(|r| r.headline().to_string())
}

/// **How a row ended, said in the one-to-one it was asked from** (#925,
/// #963): marker, who, what happened, the title in quotes, and the note. No
/// number (#1070 PR 2b): people see none on their card, so the title is how
/// the row is found. **The whole note** (Yuki, on #963's review): a note
/// is at most `NOTE_MAX` characters, and a clipped sign-in link -- #925's own
/// case -- is a broken one. `None` for an act that did not end the row.
///
/// `by` is the agent's name, or `None` when it did the work itself: the
/// line is its own message in its own one-to-one, and needs no name there
/// (#1068).
pub(crate) fn result_line(
    by: Option<&str>,
    act: &vilago_core::TaskAct,
    title: &str,
    note: &str,
) -> Option<String> {
    use vilago_core::TaskAct;
    // **In the room's words** (#1343): `vilago_board::Stands`.
    use vilago_board::Stands;
    let (mark, stands, name) = match act {
        TaskAct::Closed { .. } => ("✅", Stands::Done, ""),
        TaskAct::Failed { .. } => ("❌", Stands::Failed, ""),
        TaskAct::Declined { .. } => ("↩️", Stands::HandedBack, ""),
        // **A wait asks them** (#1337): the note is what it needs.
        TaskAct::Waiting { .. } => ("💬", Stands::Waiting, "your reply on"),
        _ => return None,
    };
    Some(match by {
        Some(by) => format!("{mark} {by} {} \"{title}\": {note}", stands.did(name)),
        None => format!("{mark} {} \"{title}\": {note}", stands.did_alone(name)),
    })
}

/// **How long a result under its row's line waits for that line** (#1495).
///
/// dc-core queues the board's status update in `smtp_status_updates`, and
/// its SMTP loop flushes that into the send queue only at the start of its
/// next pass (`send_smtp_messages`, smtp.rs at 2.72.0) -- behind any text
/// already queued. So a text sent straight after the board's line goes out
/// FIRST, and lands above the line it belongs under. The status update wakes
/// the loop at once, and the flush comes before any network, so a few
/// seconds is ample unless the loop is busy or rate-limited -- when the text
/// can still land first, as it always could. `flush_status_updates` is
/// `pub(crate)` there, so there is no flush to wait for instead.
///
/// **20 ms in tests, not none** (deploy's review, F2): the offline tier sends
/// no mail, so there is nothing to order, but the spawned send is the path
/// every summary takes and has to run in one.
pub(crate) const AFTER_ITS_LINE: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(20)
} else {
    std::time::Duration::from_secs(3)
};

/// **The info lines one wake pass put in each chat, in the order they went**
/// (#1495), keyed by the name the chat goes by now
/// ([`vilago_core::Humans::current_name`]), each line by its row's
/// [`vilago_board::row_anchor`].
pub(crate) type Posted = std::collections::BTreeMap<ConvId, Vec<String>>;

/// **Whether `t` is the last act on its row this batch that is said** --
/// a close, failure, decline or wait -- so the one its row's line is about.
/// A wait and a close in one batch are two acts and one line (N1).
pub(crate) fn last_said(batch: &[vilago_core::Transition], t: &vilago_core::Transition) -> bool {
    use vilago_core::TaskAct;
    !batch.iter().any(|o| {
        o.id == t.id
            && o.seq > t.seq
            && matches!(
                o.act,
                TaskAct::Closed { .. }
                    | TaskAct::Failed { .. }
                    | TaskAct::Declined { .. }
                    | TaskAct::Waiting { .. }
            )
    })
}

/// **What a person's one-to-one is told under a row's own info line**
/// (#1495; Yuki, 2026-11-08: "a 1, max 2 sentence summary", and no emoji,
/// since the line already has one). The line says who, how it ended and
/// what it was, and tapping it opens the row's notes, so this is the note's
/// summary alone ([`summary_of`]). A wait's note is the question they
/// answer, and is said whole. `None` for an act that is not said.
pub(crate) fn said_under_its_line(act: &vilago_core::TaskAct, note: &str) -> Option<String> {
    use vilago_core::TaskAct;
    match act {
        TaskAct::Closed { .. } | TaskAct::Failed { .. } | TaskAct::Declined { .. } => {
            Some(summary_of(note).to_string())
        }
        TaskAct::Waiting { .. } => Some(note.trim().to_string()),
        _ => None,
    }
}

/// **A note's summary**: its first paragraph, up to the first blank line --
/// the one to three sentences `task_act` and the vilago style ask a note to
/// start with (#1495). Never cut inside a paragraph: a clipped link is a
/// broken one (#963). **The whole note when its first paragraph leads into
/// the next** -- ends in a colon, "Two things:" -- since that alone says
/// nothing.
pub(crate) fn summary_of(note: &str) -> &str {
    let note = note.trim();
    // Up to the first line that is blank, or only spaces.
    let mut end = note.len();
    let mut at = 0;
    for line in note.split_inclusive('\n') {
        if line.trim().is_empty() {
            end = at;
            break;
        }
        at += line.len();
    }
    let first = note[..end].trim_end();
    if first.ends_with(':') {
        note
    } else {
        first
    }
}

/// Tell the room that `waiting` is queued behind `running`, as the agent.
///
/// **Marked `[agent]`**, as `say_it_waits` marks its notice: the harness wrote
/// this line, not the model, and the room should be able to tell. Recorded on
/// the room's timeline too, so the agents there read it in their next turn.
async fn say_queued_behind(
    w: std::sync::Arc<Work>,
    room: ConvId,
    waiting: Vec<vilago_core::TaskId>,
    running: vilago_core::TaskId,
    for_how_long: std::time::Duration,
) {
    let Some(ctx) =
        w.st.registry
            .instances
            .iter()
            .find(|i| i.key() == w.key)
            .and_then(|i| w.accounts.get(&i.account))
    else {
        return;
    };
    let running_named = running_title(&w.home, &running, &room, &w.st.registry);
    // **A marked row jumped the queue** (#1649): said as that, apart from the
    // rest. A stat says what it paused when it does.
    let rows = vilago_core::Tasks::open(&w.home)
        .and_then(|t| t.sweep(vilago_core::Sweep::HandOut))
        .map(|s| s.rows)
        .unwrap_or_default();
    let level = |id: &vilago_core::TaskId| {
        rows.iter()
            .find(|r| r.id == *id)
            .and_then(|r| r.mark.as_ref())
            .map(|m| m.level)
    };
    let urgent: Vec<Option<String>> = waiting
        .iter()
        .filter(|id| level(id) == Some(vilago_core::Urgency::Urgent))
        .map(|id| running_title(&w.home, id, &room, &w.st.registry))
        .collect();
    let rest = waiting.iter().filter(|id| level(id).is_none()).count();
    let mut said = Vec::new();
    if !urgent.is_empty() {
        said.push(jumps_text(&urgent, running_named.as_deref()));
    }
    if rest > 0 {
        said.push(waits_text(rest, running_named.as_deref(), for_how_long));
    }
    if said.is_empty() {
        return;
    }
    let text = format!("[{}] {}", w.key.agent.0, said.join("\n"));
    if let Ok(tl) = Timeline::open(&w.home, &room) {
        let _ = tl.append(
            Actor::Harness,
            None,
            EventKind::Decision {
                what: text.clone(),
                reason: "rows for one agent in one room run one at a time".into(),
            },
        );
    }
    let sent = match crate::rooms::reach_conv(ctx, &w.st.registry, &room).await {
        Ok(Some(chat)) => crate::dc::send_text(ctx, chat, text).await.map(|_| ()),
        Ok(None) => Err(anyhow::anyhow!("{} is not a chat on its account", room.0)),
        Err(e) => Err(e),
    };
    match sent {
        Ok(()) => println!(
            "vilago: {} said {} waits for {}",
            w.key,
            waiting
                .iter()
                .map(|t| t.0.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            running.0
        ),
        Err(e) => eprintln!("vilago: {} could not say what is waiting: {e:#}", w.key),
    }
}

/// **Tell the room a stat task paused `paused`** (#1649), as the agent,
/// marked `[agent]` as the queued-behind line is, and on the room's timeline.
async fn say_paused(w: std::sync::Arc<Work>, room: ConvId, paused: vilago_core::TaskId) {
    let Some(ctx) =
        w.st.registry
            .instances
            .iter()
            .find(|i| i.key() == w.key)
            .and_then(|i| w.accounts.get(&i.account))
    else {
        return;
    };
    // **Read as say_queued_behind reads it**: `Tasks::row` is the tests'.
    let stat = vilago_core::Tasks::open(&w.home)
        .and_then(|t| t.sweep(vilago_core::Sweep::HandOut))
        .ok()
        .and_then(|s| s.rows.into_iter().find(|r| r.id == paused))
        .and_then(|r| r.paused);
    let text = format!(
        "[{}] {}",
        w.key.agent.0,
        paused_text(
            running_title(&w.home, &paused, &room, &w.st.registry).as_deref(),
            stat.as_ref()
                .and_then(|s| running_title(&w.home, s, &room, &w.st.registry))
                .as_deref()
        )
    );
    if let Ok(tl) = Timeline::open(&w.home, &room) {
        let _ = tl.append(
            Actor::Harness,
            None,
            EventKind::Decision {
                what: text.clone(),
                reason: "a stat task pauses what its agent runs in its room".into(),
            },
        );
    }
    let sent = match crate::rooms::reach_conv(ctx, &w.st.registry, &room).await {
        Ok(Some(chat)) => crate::dc::send_text(ctx, chat, text).await.map(|_| ()),
        Ok(None) => Err(anyhow::anyhow!("{} is not a chat on its account", room.0)),
        Err(e) => Err(e),
    };
    if let Err(e) = sent {
        eprintln!("vilago: {} could not say what it paused: {e:#}", w.key);
    }
}

/// `ids` grouped by the room each row belongs to, its `origin`, keeping the
/// order given within each room. Rooms come in the order their first row does.
///
/// A row not on the board is left out and said: `work_turn` would have done
/// nothing with it either.
fn by_room(
    rows: &[vilago_core::Row],
    ids: Vec<vilago_core::TaskId>,
) -> Vec<(ConvId, Vec<vilago_core::TaskId>)> {
    let mut out: Vec<(ConvId, Vec<vilago_core::TaskId>)> = Vec::new();
    for id in ids {
        let Some(row) = rows.iter().find(|r| r.id == id) else {
            eprintln!("vilago: {} is not on the board; nothing to work", id.0);
            continue;
        };
        match out.iter_mut().find(|(room, _)| *room == row.origin) {
            Some((_, these)) => these.push(id),
            None => out.push((row.origin.clone(), vec![id])),
        }
    }
    out
}

/// Everything a work turn needs, owned, because it outlives the walk.
pub(crate) struct Work {
    /// True when this work was HANDED to the agent by another agent rather than
    /// taken in its own triage. One hop only -- see `Phase::registry`.
    pub(crate) handed_on: bool,
    pub(crate) home: PathBuf,
    pub(crate) accounts: AccountMap,
    pub(crate) st: std::sync::Arc<State>,
    pub(crate) key: InstanceKey,
    /// The turn's authority, **or `None` to resolve it from each row**.
    ///
    /// One `Work` runs SEVERAL rows -- `deliver_wakes` folds a party's wakes
    /// into one and the boot sweep groups a restart's rows by agent -- so
    /// anything that differs per row cannot live here. `conv` and `conv_name`
    /// used to and were read off whichever row happened to be first; they are
    /// now resolved in `work_turn` from the row it is about. This field is the
    /// one that could not simply follow them, because its two callers want
    /// different things:
    ///
    /// - `Some(r)` -- the answering turn's authority, carried into the work it
    ///   spawned. Inherited rather than rebuilt, and the paragraphs below are
    ///   why.
    /// - `None` -- no answering turn to inherit from (a wake, or a restart), so
    ///   each row's own poster decides. `requester_for_row`, per row.
    ///
    /// **Per-row resolution would be WRONG for the inherited case**, which is
    /// what stopped this being one rule. A stranger asks, the agent takes a row
    /// for itself, and the row's poster is then the agent -- so resolving from
    /// the row would return `Requester::Owner` and hand a stranger's request
    /// the owner's authority. That is the escalation the sentence below and
    /// `recover_dropped_work`'s own comment both exist to refuse.
    ///
    /// **Inherited from the turn that took the work on**, not rebuilt.
    ///
    /// This was `Requester::System` on the reasoning that no person started the
    /// turn -- the harness did, off a row. That is true of the mechanism and
    /// false about the request: the two halves are ONE ask, and the person who
    /// sent the message caused both. MEASURED on the live rig the first time a
    /// work turn ran: `tool remember REFUSED: remember may only be used at the
    /// request of yuki; this turn was triggered by a scheduled action`. An agent
    /// that cannot remember anything it learns while working can only remember
    /// what it learns while talking, which is the wrong half.
    ///
    /// ADR 0001 §7 is satisfied rather than bent: the authority is the one the
    /// answering turn was actually given, resolved by the harness from the
    /// message sender. A stranger's request produces a stranger's work turn.
    pub(crate) requester: Option<Requester>,
    /// **Inherited with `requester`** (#915): work a fired job took on is
    /// unattended too. Ignored when `requester` is `None`: each row's own
    /// `for_whom` says then.
    pub(crate) unattended: bool,
}

/// Whose authority a handed-on work turn carries.
///
/// **`Work::requester` says "a stranger's request produces a stranger's work
/// turn", and on this path it did not.** Both arms of the match that used to be
/// here returned `Requester::Owner`, so the guard comparing the poster's human
/// to the addressee's decided nothing. Every wake-driven turn ran as the owner
/// whoever had asked for the row.
///
/// That was cosmetic until the GitHub credential was gated on
/// `Requester::Owner`: a second person in the room could ask agent A for
/// something, A could raise a row for agent B, and B's handed-on turn would
/// carry a credential ADR 0001 §7 says it should not have.
///
/// `start_work` does not come here -- it INHERITS the requester from the
/// answering turn, which is the authority the harness already resolved from the
/// message sender. This path has no answering turn to inherit from, so it
/// resolves from who posted the row.
pub(crate) fn requester_for_row(
    rows: &[vilago_core::Row],
    task: &vilago_core::TaskId,
    doing_it: &InstanceKey,
    registry: &vilago_core::Humans,
) -> Requester {
    // **Whose request it is, when the row says** (#688), before who posted
    // it: a row Mia asked j1 for and j1 handed to j2 is Mia's, though j1 is
    // its poster and Yuki's.
    if let Some(w) = rows
        .iter()
        .find(|r| r.id == *task)
        .and_then(|r| r.for_whom.as_ref())
    {
        return requester_for_whom(w, doing_it, registry);
    }
    let Some(poster) = rows
        .iter()
        .find(|r| r.id == *task)
        .and_then(|r| r.poster.as_ref())
    else {
        // Nobody posted it that we can see -- the harness did, or the Created
        // is out of reach. No person is asking, which is what System means.
        return Requester::System;
    };
    let asked_by = match poster {
        vilago_core::Party::Human { human } => human,
        // **But an envoy asking is nobody asking** (#971 M5; Yuki,
        // 2026-10-23): it reads people who aren't its person's.
        vilago_core::Party::Agent { instance } if registry.is_envoy(instance) => {
            return Requester::System;
        }
        // An agent asking is its OWN human asking: an agent has no authority of
        // its own to lend, and treating one as a third party would let a
        // stranger launder a request through somebody's own agent.
        vilago_core::Party::Agent { instance } => &instance.human,
    };
    if *asked_by == doing_it.human {
        return Requester::Owner;
    }
    // A real person: the party the row already names (#655), which every
    // gate reads, and their address for what a refusal shows.
    Requester::Other {
        address: registry
            .humans
            .iter()
            .find(|h| h.id == *asked_by)
            .and_then(|h| h.addresses.first().cloned())
            .unwrap_or_else(|| asked_by.0.clone()),
        party: Some(vilago_core::Party::Human {
            human: asked_by.clone(),
        }),
    }
}

/// Start a turn for each row this agent just put on the board for itself.
///
/// **Spawned, and deliberately not awaited.** The point of the split is that
/// the ring moves on while the work happens; awaiting here would put the work
/// back inside the walk and change nothing but the shape of the code.
///
/// `since` is the task store's tip from before the answering turn, so what it
/// wrote is `seq > since`.
pub(crate) fn start_work(w: Work, since: u64) {
    let taken = match taken_rows(&w.home, &w.key, since) {
        Ok(t) if !t.is_empty() => t,
        Ok(_) => return,
        Err(e) => {
            eprintln!("vilago: could not read what {} took on: {e:#}", w.key);
            return;
        }
    };
    work_each_room(w, taken, Again::IfNew);
}

/// Which rows the turn left its own agent owing work on.
pub(crate) fn taken_rows(
    home: &Path,
    key: &InstanceKey,
    since: u64,
) -> Result<Vec<vilago_core::TaskId>> {
    let tasks = vilago_core::Tasks::open(home)?;
    // **A sweep** (#1022): what a turn put on the board, and what must wait.
    let vilago_core::Swept { all, rows } = tasks.sweep(vilago_core::Sweep::HandOut)?;
    let batch: Vec<_> = all.iter().filter(|t| t.seq > since).cloned().collect();
    if batch.is_empty() {
        return Ok(Vec::new());
    }
    let me = vilago_core::Party::Agent {
        instance: key.clone(),
    };
    // **What must wait goes to the hold** (#884), which hands it out when it
    // is clear: see `hold_back`.
    hold_back(
        home,
        &vilago_core::waiting_in(&batch, &all, &rows, &me),
        &all,
        &rows,
    )?;
    // **Not one waiting for its person's reply** (#1337; deploy's review of
    // #1342, H1): its own `wait` touched it, and only that reply hands it
    // back.
    Ok(not_waiting_on_a_reply(
        &rows,
        vilago_core::taken_in(&batch, &all, &rows, &me),
    ))
}

/// Whose authority this work turn carries: the answering turn's, or the row's.
///
/// Extracted from `work_turn` so the escalation it refuses can be tested. See
/// [`Work::requester`] for why the two cases are not one rule -- briefly, an
/// agent that takes a row for itself is its own poster, so resolving from the
/// row when there IS a turn to inherit from would hand a stranger's request
/// the owner's authority.
pub(crate) fn authority_for(
    inherited: &Option<Requester>,
    row: &vilago_core::Row,
    doing_it: &InstanceKey,
    registry: &vilago_core::Humans,
) -> Requester {
    use vilago_core::ForWhom;
    let own =
        matches!(&row.for_whom, Some(ForWhom::Person { human, .. }) if *human == doing_it.human);
    match (&row.for_whom, inherited) {
        // **Anyone else's request is theirs, whatever was inherited**
        // (#688): m3 claiming Yuki's row while answering Mia works it as
        // Yuki's, not as Mia's `Owner`; so does a call.
        (Some(w), _) if !own => requester_for_whom(w, doing_it, registry),
        // The doer's own person's row, or one from before rows said whose
        // they were: the answering turn's authority when there is one, which
        // is never more than the row's.
        (_, Some(r)) => r.clone(),
        (_, None) => requester_for_row(std::slice::from_ref(row), &row.id, doing_it, registry),
    }
}

/// **Only envoys work a visitor's task** (#971 §4.4, PR 4b): a stranger's
/// row handed on to an agent that isn't one is refused, with why.
pub(crate) fn only_envoys_refuse(
    row: &vilago_core::Row,
    to: &vilago_core::Party,
    registry: &vilago_core::Humans,
) -> Option<String> {
    let vilago_core::Party::Agent { instance } = to else {
        return None;
    };
    (row.for_whom
        .as_ref()
        .is_some_and(vilago_core::ForWhom::is_a_strangers)
        && !registry.is_envoy(instance))
    .then(|| {
        format!(
            "{}: hand it to an envoy, or to a person.",
            vilago_core::task::ONLY_ENVOYS
        )
    })
}

/// **What a work turn is told when its row is somebody else's request**
/// (#688): whose, and that its own person's things are not theirs. Empty
/// for a row for the doer's own person.
pub(crate) fn doing_it_for(row: &vilago_core::Row, registry: &vilago_core::Humans) -> String {
    // **And a visitor's** (#971 PR 4b), by the name they gave.
    let name = match (row.for_someone_else(), row.asked_by()) {
        (Some(human), _) => crate::reviews::owner_of(registry, human),
        (None, Some(v)) => v.shown(),
        (None, None) => return String::new(),
    };
    format!(
        "\n\nYou are doing this for {name}: it is their request, not your own \
         person's. What your own person has told you, and what is theirs, is not \
         {name}'s to be given."
    )
}

/// **The requester a row's `for_whom` gives the agent doing it** (#688):
/// `Owner` for its own person, `Other` with the person for anyone else on
/// the install, `Other` with nobody for a stranger, and `System`.
pub(crate) fn requester_for_whom(
    w: &vilago_core::ForWhom,
    doing_it: &InstanceKey,
    registry: &vilago_core::Humans,
) -> Requester {
    use vilago_core::ForWhom;
    match w {
        ForWhom::Person { human, .. } if *human == doing_it.human => Requester::Owner,
        ForWhom::Person { human, .. } => Requester::Other {
            address: registry
                .humans
                .iter()
                .find(|h| h.id == *human)
                .and_then(|h| h.addresses.first().cloned())
                .unwrap_or_else(|| human.0.clone()),
            party: Some(vilago_core::Party::Human {
                human: human.clone(),
            }),
        },
        ForWhom::Stranger { .. } => Requester::Other {
            address: "somebody who is not on this install".into(),
            party: None,
        },
        ForWhom::System => Requester::System,
    }
}

/// **Whether a row's own request was unattended** (#915): a fired job's,
/// unless it asked to be rung. Read off the row where no answering turn
/// hands its own down: a wake, a restart, a next step (#884 PR 2).
pub(crate) fn unattended_by_its_row(row: &vilago_core::Row) -> bool {
    matches!(
        &row.for_whom,
        Some(vilago_core::ForWhom::Person {
            unattended: true,
            call_when_done: false,
            ..
        })
    )
}

/// Put what the row points at where a non-member can read it.
///
/// A row pointing at `src/lantern-market/` names something an agent outside
/// that room cannot see, and nothing else in this design would tell anybody.
/// So the pointer's target is COPIED into the inbox -- the pointer, not the
/// folder containing it, which is the tight form of the argument that used to
/// justify granting the whole room.
///
/// **Only if the destination is absent.** A second turn on one row is
/// reachable: `work_turn` returns early only on a TERMINAL row, and
/// `Declined`/`Failed` then reassigned to the same agent produces a fresh
/// wake. Re-copying would overwrite what the first attempt left, which is
/// exactly what `task_act`'s own schema says to keep -- "Name them on a
/// decline or a failure too -- half-finished work is worth inheriting".
///
/// **The relative path is preserved**, so `src/foo.md` stages to
/// `inbox/<human>-<agent>/src/foo.md` and composes back into a room-relative
/// path when the close records it.
///
/// **A file only.** A directory is not copied recursively: the size is
/// unbounded and this runs on the turn path. `assign_task` warns about that
/// case at the call instead.
///
/// Divergence is NOT reconciled: a member may edit the room's copy while this
/// one is held. That is the same race two members already have in a shared
/// folder, and resolving it needs a locking model nothing else here has.
/// Best effort throughout -- a staging failure is a turn that works from the
/// row alone, which is the ordinary case anyway.
pub(crate) fn stage_pointer(
    home: &Path,
    conv: &ConvId,
    key: &InstanceKey,
    row: &vilago_core::Row,
) -> Vec<String> {
    let Some(rel) = vilago_core::room_file(&row.pointer) else {
        return Vec::new();
    };
    // **Both ends checked, and neither followed through a link** (#570).
    // Members can write the room's folder: a link at the pointer's file would
    // copy whatever it points at into an inbox every member can read, and a
    // link at `inbox/` would put the copy wherever it points. So the source is
    // resolved as `in_room` resolves it and read without following, and the
    // inbox is reached through its handle ([`vilago_tools::open_inbox`]).
    let (Ok(room), Ok(inbox)) = (
        vilago_tools::room_dir(home, conv),
        vilago_tools::open_inbox(home, conv, key),
    ) else {
        return Vec::new();
    };
    let into = inbox.fd_path();
    if vilago_tools::in_room(&room, &key.agent, rel).is_err()
        || vilago_tools::under(&into, rel).is_err()
    {
        return Vec::new();
    }
    let rel_path = Path::new(rel);
    // Already there: a retry inherits its own previous attempt.
    if vilago_core::atomic::open_regular_beneath(&into, rel_path).is_ok() {
        return vec![rel.to_string()];
    }
    // Each end opened beneath its own root with no link on the way (#574).
    let Ok(src) = vilago_core::atomic::open_regular_beneath(&room, rel_path) else {
        return Vec::new();
    };
    // **No more than a file named on a row may be** (#1003's review): the
    // room's file is every member's to write, and a sparse one of hundreds of
    // gigabytes, copied here on an async worker, filled the disk and held the
    // worker as long. Copied through `take`, since it can grow after the
    // check, and a copy that went past is removed through its folder's handle.
    let limit = vilago_tools::COPY_LIMIT;
    if src.metadata().map_or(true, |m| m.len() > limit) {
        eprintln!("vilago: {rel} is past {limit} bytes, so it is not staged for {key}");
        return Vec::new();
    }
    let copied = vilago_core::atomic::create_beneath(&into, rel_path).and_then(|mut dst| {
        let n = std::io::copy(&mut std::io::Read::take(src, limit + 1), &mut dst)?;
        if n > limit {
            return Err(std::io::Error::other(format!(
                "{rel} grew past {limit} bytes"
            )));
        }
        Ok(n)
    });
    if copied.is_err() {
        let parent = rel_path.parent().unwrap_or(Path::new(""));
        if let (Ok(dir), Some(name)) = (
            vilago_core::atomic::open_dir_beneath(&into, parent),
            rel_path.file_name().and_then(|n| n.to_str()),
        ) {
            let _ = dir.remove(name);
        }
    }
    match copied {
        Ok(_) => {
            println!("vilago: staged {rel} for {key} in {}", conv.0);
            vec![rel.to_string()]
        }
        Err(e) => {
            eprintln!("vilago: could not stage {rel} for {key}: {e}");
            Vec::new()
        }
    }
}

/// **The rows held in a silent room**, by home, agent and row: its record
/// says each once, and the sweep hands each back once the room may speak
/// (`rows_still_held`).
///
/// **The install's** (#1666).
#[allow(clippy::type_complexity)]
fn held_rows(
    home: &Path,
) -> &'static std::sync::Mutex<
    std::collections::BTreeSet<(PathBuf, InstanceKey, vilago_core::TaskId)>,
> {
    &state(home).held
}

/// **A turn whose `task_act` was withheld** (#1816): refused three times
/// running for one reason, it isn't offered again that turn (#1755), so a
/// work turn ends with its row as it was. Said by the tools' record, and
/// read once by [`act_was_withheld`] when the turn is settled.
pub(crate) fn withheld_act(home: &Path, turn: &vilago_core::TurnId) {
    state(home)
        .acts_withheld
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(turn.0.clone());
}

/// **What a work turn was seen to do** (#1821): its last commands, the files
/// it wrote, and how many other calls, by tool. Only what its calls to the
/// harness's tools show -- a spawned CLI's own shell and edits are never
/// seen -- and kept for a work turn alone, from [`seeing`] to
/// [`what_it_did`].
#[derive(Default, Debug)]
struct TurnSeen {
    ran: std::collections::VecDeque<String>,
    wrote: std::collections::VecDeque<String>,
    other: std::collections::BTreeMap<String, u32>,
    /// Every call, by tool: what a room that isn't its person's own is told
    /// (j2 on #1834).
    all: std::collections::BTreeMap<String, u32>,
}

/// How many commands and files [`TurnSeen`] keeps: the last.
const SEEN_KEPT: usize = 5;

impl TurnSeen {
    fn saw(&mut self, name: &str, args: &serde_json::Value, outcome: &vilago_tools::Outcome) {
        let arg = |k: &str| args.get(k).and_then(serde_json::Value::as_str);
        *self.all.entry(name.to_string()).or_default() += 1;
        match (name, outcome) {
            ("run", _) => {
                let command = arg("command").unwrap_or("");
                let how = match outcome {
                    vilago_tools::Outcome::Ok(out) => out
                        .lines()
                        .next()
                        .filter(|l| l.starts_with('[') && l.ends_with(']'))
                        .unwrap_or("[ran]")
                        .to_string(),
                    vilago_tools::Outcome::Refused { .. } => "[refused]".into(),
                    vilago_tools::Outcome::Failed { .. } => "[failed]".into(),
                };
                keep_last(&mut self.ran, format!("`{}` {how}", masked(command)));
            }
            ("write_file", vilago_tools::Outcome::Ok(_)) => {
                if let Some(path) = arg("path") {
                    let path = masked(path);
                    self.wrote.retain(|p| *p != path);
                    keep_last(&mut self.wrote, path);
                }
            }
            _ => *self.other.entry(name.to_string()).or_default() += 1,
        }
    }

    /// **What the row is told the turn did**, or `None` when it was seen to
    /// do nothing. Its commands and paths only with `detail`, in its
    /// person's own room ([`persons_own_room`]); its calls by tool anywhere
    /// else (j2 on #1834): a command or a path says what private work is
    /// about, and the masking takes out keys, not that.
    fn said(&self, detail: bool) -> Option<String> {
        if !detail {
            let total: u32 = self.all.values().sum();
            return (total > 0).then(|| {
                format!(
                    "What the harness saw it do: {total} call{} ({}).",
                    if total == 1 { "" } else { "s" },
                    by_tool(&self.all)
                )
            });
        }
        let mut parts: Vec<String> = self.ran.iter().map(|r| format!("ran {r}")).collect();
        if !self.wrote.is_empty() {
            parts.push(format!(
                "wrote {}",
                self.wrote.iter().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        let others: u32 = self.other.values().sum();
        if others > 0 {
            parts.push(format!(
                "{others} other call{} ({})",
                if others == 1 { "" } else { "s" },
                by_tool(&self.other)
            ));
        }
        (!parts.is_empty()).then(|| format!("What the harness saw it do: {}.", parts.join("; ")))
    }
}

/// Calls by tool, most first, the first four: "read_file 3, note 1".
fn by_tool(calls: &std::collections::BTreeMap<String, u32>) -> String {
    let mut by: Vec<(&String, &u32)> = calls.iter().collect();
    by.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    by.iter()
        .take(4)
        .map(|(t, n)| format!("{t} {n}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// **Whether `conv` is `w`'s agent's person's own room** (j2 on #1834):
/// its one-to-one with its person, or a group of only them and their own
/// agents with no envoy in it, by its members as its own account reads them
/// -- the test the share folder opens on (`turn_spawned::share_opens`,
/// #1813). Anywhere else, someone else reads the row.
async fn persons_own_room(w: &Work, conv: &ConvId) -> bool {
    let registry = &w.st.registry;
    if registry.is_own_one_to_one(conv, &w.key) {
        return true;
    }
    let Some(inst) = registry.instances.iter().find(|i| i.key() == w.key) else {
        return false;
    };
    let Some(ctx) = w.accounts.get(&inst.account) else {
        return false;
    };
    conv.group().is_some() && crate::turn_spawned::share_opens_now(ctx, registry, inst, conv).await
}

fn keep_last(q: &mut std::collections::VecDeque<String>, item: String) {
    q.push_back(item);
    while q.len() > SEEN_KEPT {
        q.pop_front();
    }
}

/// **A command or path as the row may show it** (#1821): its first line, at
/// most 100 characters, with what looks like a secret masked -- a value set
/// for a `…KEY`, `…TOKEN`, `…SECRET` or `…PASSWORD` name, an `Authorization`
/// or `Bearer` value, or any unbroken run of 24 or more letters and digits.
fn masked(text: &str) -> String {
    let line = text.lines().next().unwrap_or("");
    let mut hide_next = false;
    let words: Vec<String> = line
        .split(' ')
        .map(|w| {
            if hide_next && !w.is_empty() {
                hide_next = false;
                return "…".to_string();
            }
            let bare = w.trim_matches(|c| c == '"' || c == '\'');
            let lower = bare.to_ascii_lowercase();
            if lower == "bearer" || lower.ends_with("authorization:") {
                hide_next = true;
                return w.to_string();
            }
            if let Some((name, _)) = bare.split_once('=') {
                let n = name.to_ascii_uppercase();
                if ["KEY", "TOKEN", "SECRET", "PASSWORD", "PASS"]
                    .iter()
                    .any(|s| n.ends_with(s))
                {
                    return format!("{name}=…");
                }
            }
            let long = bare
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
                .any(|run| run.len() >= 24);
            if long {
                "…".to_string()
            } else {
                w.to_string()
            }
        })
        .collect();
    let line = words.join(" ");
    match line.char_indices().nth(100) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line,
    }
}

/// **Keep what `turn`, a work turn, is seen to do** (#1821), until
/// [`what_it_did`] takes it.
fn seeing(home: &Path, turn: &vilago_core::TurnId) {
    state(home)
        .turns_seen
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(turn.0.clone(), TurnSeen::default());
}

/// **One call of `turn`'s, seen** (#1821): kept only for a work turn being
/// seen ([`seeing`]). Said by the tools' observer.
pub(crate) fn saw(
    home: &Path,
    turn: &vilago_core::TurnId,
    name: &str,
    args: &serde_json::Value,
    outcome: &vilago_tools::Outcome,
) {
    if let Some(seen) = state(home)
        .turns_seen
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_mut(&turn.0)
    {
        seen.saw(name, args, outcome);
    }
}

/// **What `turn` was seen to do**, taken once (#1821).
fn what_it_did(home: &Path, turn: &vilago_core::TurnId) -> Option<TurnSeen> {
    state(home)
        .turns_seen
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&turn.0)
}

/// Whether `turn`'s `task_act` was withheld, said once (#1816).
fn act_was_withheld(home: &Path, turn: &vilago_core::TurnId) -> bool {
    state(home)
        .acts_withheld
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&turn.0)
}

/// The rows of `ids` not waiting on a provider's hold (#957 PR 2), order
/// kept: what [`parked::ProviderHold`] reads.
pub(crate) fn not_held(home: &Path, ids: Vec<vilago_core::TaskId>) -> Vec<vilago_core::TaskId> {
    let held = crate::holds::held_rows(home);
    ids.into_iter().filter(|id| !held.contains(&id.0)).collect()
}

/// **The rows of `home` held in a silent room**, whoever's they are: what
/// [`parked::SilentRoom`] reads (#1690).
pub(crate) fn silent_held(home: &Path) -> std::collections::BTreeSet<vilago_core::TaskId> {
    held_rows(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(h, _, _)| h == home)
        .map(|(_, _, id)| id.clone())
        .collect()
}

/// **Why `key`'s turn on a row of `conv` waits**, or `None` (#971): `conv`
/// is a group its agent is in, and it is silent there now
/// (`floor::silent_now`, which reads the install's people as a send does).
/// A one-to-one, a pair's row, and a group it isn't in, or was taken out
/// of, are as before. Chats that can't be read wait, as a send would be
/// refused.
pub(crate) async fn held_by_silence(
    accounts: &AccountMap,
    registry: &vilago_core::Humans,
    key: &InstanceKey,
    conv: &ConvId,
) -> Option<&'static str> {
    if conv.is_direct() || conv.people().is_some() {
        return None;
    }
    let inst = registry.instances.iter().find(|i| i.key() == *key)?;
    let ctx = accounts.get(&inst.account)?;
    // **A row from a group its agent watches waits** (#1987), as in a silent
    // room: the agent's sends there are refused, so its turn would have
    // nothing to say it in. The sweep takes the row up when the watch ends.
    if let Some(home) = crate::floor::home_of(ctx) {
        if crate::observing::watching_instance(&home, inst, &conv.0) {
            return Some(crate::floor::WATCHING_HERE);
        }
    }
    let chat = match crate::rooms::find_by_grpid(ctx, &conv.0).await {
        Ok(Some(chat)) => chat,
        Ok(None) => return None,
        Err(_) => return Some("its chats can't be read"),
    };
    match crate::dc::chat(ctx, chat).await {
        Ok(c) if !c.is_self_in_chat(ctx).await.unwrap_or(false) => return None,
        Ok(_) => {}
        Err(_) => return Some("it can't be read"),
    }
    // **And an envoy's row from a group it isn't for** (#971 dedicated
    // envoys): it waits, as nothing there may reach it.
    if let Some(why) = crate::envoy_group::kept_out(ctx, registry, inst, chat).await {
        return Some(why);
    }
    crate::floor::silent_now(ctx, chat).await
}

/// **A stopped work turn's whole line, to the agent's person** (#971 F-b), in
/// their one-to-one: what a group with a visitor isn't told. The group's name
/// is one line, and capped: anyone there can rename it (#1234's review).
async fn tell_why_it_stopped(w: &Work, room: &str, line: &str) {
    let Some(ctx) =
        w.st.registry
            .instances
            .iter()
            .find(|i| i.key() == w.key)
            .and_then(|i| w.accounts.get(&i.account))
    else {
        return;
    };
    let room = vilago_core::text::one_line(room, vilago_core::invites::MAX_NAME_CHARS);
    let text = format!("In {room}: {line}");
    if let Err(e) = crate::questions::post_question(ctx, &w.st.registry, &w.key, &text).await {
        eprintln!(
            "vilago: why {}'s work stopped wasn't told to its person: {e:#}",
            w.key
        );
    }
}

/// **How often a work lane looks at the row its turn is on** (#1296, step 1).
/// A look reads the store's tip and nothing else unless the tip has moved.
const WATCHED_EVERY: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(100)
} else {
    std::time::Duration::from_secs(3)
};

/// **The work lane's watch on the row its turn is on** (#1296; step 1 of
/// `docs/designs/2026-10-29-supersession.md`).
///
/// Rows are cancelled from too many places to wire each one -- the board, an
/// agent's `task_act`, the harness's own approvals and parents -- and they
/// meet only in the store, which can't reach the harness. So the lane
/// watches its own row instead: every [`WATCHED_EVERY`], the store's tip, and
/// when it has moved, the row's moves since `since`, read through a sweep of
/// its own (`Sweep::Watch`; the raw readers are test-only). **A cancel, or
/// the row given to somebody else, by any move but this turn's own** sets the
/// turn's token, found in `crate::stops` by `watched`. The turn's own moves
/// are the ones its tools recorded (`OwnMoves`), so "cancel that" from the
/// same agent's answer turn, beside the work, does stop it. Which moves stop
/// it, walked newest first, is `stops_the_work`'s.
///
/// Never returns: it runs beside the turn, which ends it by ending.
async fn watch_the_row(
    home: &Path,
    watched: &crate::stops::StopKey,
    id: &vilago_core::TaskId,
    since: u64,
    me: &vilago_core::Party,
    registry: &vilago_core::Humans,
    lane: &LaneKey,
) -> std::convert::Infallible {
    let mut seen = since;
    let mut joined = 0;
    loop {
        tokio::time::sleep(WATCHED_EVERY).await;
        // Not entered yet, or already over: look again, and keep `seen`.
        let Some(stop) = crate::stops::stoppable(watched) else {
            continue;
        };
        let Ok(tasks) = vilago_core::Tasks::open(home) else {
            continue;
        };
        let Ok(tip) = tasks.tip() else {
            continue;
        };
        // **And when a row joins its lane** (#1649): a stat handed out moves
        // nothing on the board after its mark.
        let now_joined = joined_on(lane);
        if tip <= seen && now_joined == joined {
            continue;
        }
        joined = now_joined;
        let swept = match tasks.sweep(vilago_core::Sweep::Watch) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("vilago: could not read the board to watch {}: {e:#}", id.0);
                continue;
            }
        };
        let own = stop.own_moves();
        let moves: Vec<&vilago_core::Transition> = swept
            .all
            .iter()
            .filter(|t| &t.id == id && t.seq > since)
            .collect();
        // Leave the cursor alone until a move's tool reply is out.
        if own.reply_pending() {
            continue;
        }
        if let Some(cause) = stops_the_work(&moves, me, &own, registry) {
            // Its cause says "stopped: …".
            println!("vilago: the work on {}: {cause}", id.0);
            stop.stop(cause);
            // **It waits here for ever** (#1653). Not once more round the
            // loop: the turn is stopped, and the lane's watch is ended by the
            // `select!` at the call site, which is why its return type is
            // uninhabited. Written as an expression with the type named,
            // rather than the `return std::future::pending().await` this was:
            // clippy on Rust 1.100 reads the code after that `return` as
            // unreachable and refuses it under `-D warnings`.
            std::future::pending::<std::convert::Infallible>().await;
        }
        // **A stat waiting in its lane pauses it** (#1649): the row stays
        // its agent's, `Claimed`, with a note naming the stat, and goes back
        // on the lane first after it. Written only while it is still the
        // agent's and running, and never on a stat row itself.
        if let Some(stat) = stat_pauses(home, lane, id, &swept.rows) {
            let origin = swept
                .rows
                .iter()
                .find(|r| &r.id == id)
                .map(|r| r.origin.clone());
            let wrote = origin.and_then(|conv| {
                tasks
                    .apply_as_harness(
                        id,
                        &conv,
                        None,
                        None,
                        vilago_core::TaskAct::Paused {
                            for_task: stat.id.clone(),
                        },
                        |r| {
                            r.state == vilago_core::State::Claimed
                                && r.addressee == *me
                                && !r
                                    .mark
                                    .as_ref()
                                    .is_some_and(|m| m.level == vilago_core::Urgency::Stat)
                        },
                    )
                    .ok()
                    .flatten()
            });
            if wrote.is_some() {
                if let Some(l) = lane_queues(&lane.0)
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(lane)
                {
                    l.paused_now.insert(id.clone());
                }
                let by = stat.mark.as_ref().map_or_else(
                    || "the harness".to_string(),
                    |m| {
                        registry.party_name(&vilago_core::Party::Human {
                            human: m.word.clone(),
                        })
                    },
                );
                let cause = vilago_core::stop::Cause {
                    by,
                    how: vilago_core::stop::How::PausedFor(stat.headline().to_string()),
                };
                println!("vilago: the work on {}: {cause}", id.0);
                stop.stop(cause);
                std::future::pending::<std::convert::Infallible>().await;
            }
        }
        seen = tip;
    }
}

/// **What a running row's work is stopped for**, if it is, from its `moves`
/// since the turn began, **walked newest first, the turn's own skipped**
/// (deploy's review of #1310):
/// - the first cancel or reopen left says whether it is **cancelled**;
/// - the first reassignment left says whether it is **no longer the agent's**
///   (`me`).
///
/// So a cancel undone by somebody's reopen, or a row given away and back,
/// stops nothing; and Yuki's cancel stops it even when the turn's own reopen
/// came after it, before the watch looked -- which reading the row's state
/// now would miss. Named as the room names them; the harness's own moves
/// carry no party.
fn stops_the_work(
    moves: &[&vilago_core::Transition],
    me: &vilago_core::Party,
    own: &vilago_core::stop::OwnMoves,
    registry: &vilago_core::Humans,
) -> Option<vilago_core::stop::Cause> {
    use vilago_core::stop::How;
    use vilago_core::TaskAct;
    let (mut cancelled, mut given) = (None, None);
    let (mut cancel_decided, mut given_decided) = (false, false);
    for t in moves.iter().rev() {
        // A move retires the assignment, even if the work came back
        // between polls. A turn's own cancel still does not stop it.
        if let TaskAct::Reassigned {
            to,
            reason: Some(_),
            ..
        } = &t.act
        {
            if to != me && !given_decided {
                given = Some(*t);
                given_decided = true;
            }
            continue;
        }
        if own.is_own(t.seq) {
            continue;
        }

        match &t.act {
            TaskAct::Cancelled { .. } if !cancel_decided => {
                cancel_decided = true;
                cancelled = Some(*t);
            }
            TaskAct::Reopened { .. } if !cancel_decided => cancel_decided = true,
            TaskAct::Reassigned { to, .. } if !given_decided => {
                given_decided = true;
                if to != me {
                    given = Some(*t);
                }
            }
            _ => {}
        }
    }
    let t = cancelled.or(given)?;
    let how = match &t.act {
        vilago_core::TaskAct::Reassigned { to, .. } => How::HandedTo(registry.party_name(to)),
        // **Its agent stopped it for its person** (#1296, step 5).
        vilago_core::TaskAct::Cancelled {
            stopped_for: Some(them),
            ..
        } => How::StoppedFor(registry.party_name(&vilago_core::Party::Human {
            human: them.clone(),
        })),
        _ => How::Cancelled,
    };
    let by =
        t.by.as_ref()
            .map(|p| registry.party_name(p))
            .unwrap_or_else(|| "the harness".to_string());
    Some(vilago_core::stop::Cause { by, how })
}

/// **Whether `now` is still the row `read` was, for a write made from that
/// read** (#1529, B7): live, and addressed as it was. Checked under the
/// store's lock, by [`work_turn`]'s writes.
fn still_as_read(now: &vilago_core::Row, read: &vilago_core::Row) -> bool {
    matches!(
        now.state,
        vilago_core::State::Open | vilago_core::State::Claimed
    ) && now.addressee == read.addressee
        && now.handed_seq == read.handed_seq
}

/// **A test's hook between [`work_turn`]'s read of its row and its claim**
/// (#1529, B7), run once for its home, as `board::tap_waits` holds a card's
/// taps between reading and applying them.
#[cfg(test)]
pub(crate) type BeforeTheClaim = Box<dyn FnOnce() + Send>;

/// See [`BeforeTheClaim`].
#[cfg(test)]
pub(crate) fn before_the_claim(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::BTreeMap<PathBuf, BeforeTheClaim>> {
    &state(home).before_the_claim
}

tokio::task_local! {
    /// The assignment read before the claim, passed into this turn's tools.
    pub(crate) static WORK_ASSIGNMENT: u64;
}

/// One row, one turn: [prepared](prepare_work_turn), [run](run_work_turn)
/// and [settled](settle_work_turn), then the steps after it.
async fn work_turn_once(w: &Work, id: &vilago_core::TaskId) -> Result<bool> {
    let Some(Prepared {
        the,
        given,
        assignment: _assignment,
        in_flight: _in_flight,
    }) = prepare_work_turn(w, id).await?
    else {
        return Ok(false);
    };
    let ran = WORK_ASSIGNMENT
        .scope(the.row.handed_seq, run_work_turn(w, id, &the, given))
        .await;
    let (stopped, carrying) = settle_work_turn(w, id, &the, ran).await?;
    drop(_assignment);
    let WorkRow { conv, .. } = the;
    // The board is how the room hears about it, and nothing else is going to
    // arrive to trigger a refresh. Silent when the turn WORKED, for the same
    // reason as a tap: `deliver_wakes` says what moved, from the batch it wakes
    // from. Loud when it stopped, because then nothing moved and nothing else
    // is coming.
    // **The steps after the model call are timed and bounded** (#868), and
    // still inside the in-flight guard. They send: files, questions, the lines
    // that open the Tasks app. Each is marked done only AFTER its send, so a
    // deploy that cut one in between would send it again at boot. Kept under
    // the guard for that reason, and bounded so a step that hangs can no
    // longer hold the marker, and refuse every deploy, for the life of the
    // process. MEASURED on home 2026-10-06: j2's marker outlived "work took"
    // by more than eight minutes with no j2 line in between. That is
    // consistent with this tail running, though the log to prove it is gone.
    let tail = std::time::Instant::now();
    let after = tokio::time::timeout(post_turn_ceiling(&w.home), async {
        #[cfg(test)]
        {
            // Read before the sleep: a lock guard held across it would not
            // be `Send`.
            let wait = post_turn_waits(&w.home)
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&w.home)
                .copied();
            if let Some(d) = wait {
                tokio::time::sleep(d).await;
            }
        }
        // **Logged, not returned** (#971): a silent room refuses its card,
        // and the steps below -- the agent's own card, every other room's
        // wakes -- are no less owed for that.
        if let Err(e) = refresh_board(&w.home, &w.accounts, &w.st, &conv, &stopped).await {
            eprintln!("vilago: could not refresh {}'s board: {e:#}", conv.0);
        }
        // And the agent's own, so its owner can see it working without opening
        // the room -- which for a room they may not be in is the only way.
        if let Err(e) = refresh_seat_card(&w.home, &w.accounts, &w.st.registry, &w.key, &[]).await {
            eprintln!("vilago: could not refresh {}'s own board: {e:#}", w.key);
        }
        // A work turn outlives the walk, so it carries out what it asked for
        // itself -- every queue, as a walk does (#680): an Agent Config card a
        // work turn asked for used to wait for the next tick.
        crate::drains::carry_out_what_turns_asked(
            Here::new(&w.home, &w.accounts, &w.st),
            &format!("after {}'s work turn", w.key),
        )
        .await;
        deliver_wakes(&w.home, &w.accounts, &w.st).await
    })
    .await;
    // Said either way, so a long tail shows as one instead of as an idle
    // agent with a marker.
    println!(
        "vilago: {} post-turn steps took {:.2}s",
        w.key,
        tail.elapsed().as_secs_f64()
    );
    let done = match after {
        Ok(done) => done,
        // **Cut, not failed.** Every step here is also run by the tick and at
        // boot, and a wake not delivered is delivered on the next pass.
        Err(_) => {
            eprintln!(
                "vilago: {}'s post-turn steps for {} took longer than {}s and were cut; the \
                 tick carries them out",
                w.key,
                id.0,
                post_turn_ceiling(&w.home).as_secs()
            );
            Ok(())
        }
    };
    done.map(|()| matches!(carrying, Carrying::On(..)))
}

/// **The row a work turn is on** (#1699): as [`prepare_work_turn`] read it,
/// with its store and its own room, by id and by name.
struct WorkRow {
    tasks: vilago_core::Tasks,
    row: vilago_core::Row,
    conv: ConvId,
    conv_name: String,
}

/// **What a work turn is given** (#1699), as [`prepare_work_turn`] read it
/// for [`run_work_turn`].
struct Given {
    requester: Requester,
    unattended: bool,
    inst: vilago_core::Instance,
    room: InRoom,
    seated_in_the_room: bool,
    room_folder: Option<PathBuf>,
    staged: Vec<String>,
    tail: Vec<vilago_core::Event>,
    hops: usize,
    waited: String,
}

/// **A work turn, ready to run** (#1699).
struct Prepared {
    the: WorkRow,
    given: Given,
    /// **Its in-flight mark**, held by [`work_turn_once`] to the end of its
    /// post-turn steps.
    in_flight: InFlight,
    /// Held through the turn and settlement across all agents in this install.
    assignment: vilago_core::held::KeyGuard<vilago_core::TaskId>,
}

/// **Whether a row is worked now, and what its turn is given** (#1699):
/// `None` when it isn't. A row worked is claimed first.
async fn prepare_work_turn(w: &Work, id: &vilago_core::TaskId) -> Result<Option<Prepared>> {
    // **Not while an update waits** (#1637): the row is left as it is, unread
    // and unclaimed, until the hold is over. A restart meanwhile finds it at
    // boot, as any row whose turn hadn't begun.
    crate::updating::wait_out(&w.home).await;
    // **Nor while its agent is paused** (#2214): the row stays open and
    // untouched until it is resumed.
    // A removal ends the wait: the turn is not run for an agent that is going.
    if !crate::paused::wait_out(&w.home, &w.key).await {
        return Ok(None);
    }
    // Wait for the old turn only after any agent pause. A stale queue
    // entry must never claim work now addressed to someone else.
    let assignment = state(&w.home).assignments.lock(id.clone()).await;
    let tasks = vilago_core::Tasks::open(&w.home)?;
    let sweep = tasks.sweep(vilago_core::Sweep::HandOut)?;
    let Some(row) = sweep.rows.iter().find(|r| &r.id == id) else {
        return Ok(None);
    };
    if !matches!(&row.addressee, vilago_core::Party::Agent { instance } if *instance == w.key)
        || !matches!(
            row.state,
            vilago_core::State::Open | vilago_core::State::Claimed
        )
        || row.waiting.is_some()
        || (row.handed_seq != 0
            && !vilago_core::named_waits(id, &sweep.all, &sweep.rows).is_empty())
    {
        return Ok(None);
    }
    let row = row.clone();
    drop(sweep);
    let tasks = tasks.working_on(id.clone(), row.handed_seq);
    // **This row's own room, and the one it BELONGS to.**
    //
    // Per row, not per batch: one `Work` runs several rows and they need not
    // share a room -- `wakes_for` folds a party's wakes into one with no
    // conversation check (`wake.rs`), and the boot sweep groups a restart's
    // rows by agent -- so reading it off whichever row was first sent a second
    // row's turn into the first row's room.
    //
    // And `origin` rather than `conv`: this picks the timeline the turn reads,
    // the folder it writes into, the conversation its transitions are stamped
    // with and the board that is refreshed, all of which are facts about the
    // row's own room. `conv` is where it LAST MOVED, which follows whoever
    // touched it most recently -- so with wakes seated in an agent's chat with
    // its owner, reading it would walk the work into a private conversation.
    let conv = row.origin.clone();
    let conv_name = match w
        .st
        .registry
        .instances
        .iter()
        .find(|i| i.key() == w.key)
        .and_then(|i| w.accounts.get(&i.account))
    {
        Some(ctx) => conv_name_on(ctx, &w.st.registry, &conv).await,
        None => conv.0.clone(),
    };
    // The same argument, and this is the half with an authority consequence:
    // `Requester` gates `remember` under ADR 0001 §7. See `Work::requester`
    // for why a wake resolves it per row and an answering turn hands its own
    // down instead.
    let requester = authority_for(&w.requester, &row, &w.key, &w.st.registry);
    // **Unattended, as the authority is decided** (#915): handed down with an
    // answering turn's authority -- a fired job's work is unattended, and work
    // a person started in a turn of theirs is not, whatever the row says --
    // and otherwise read off the row, where a fired job's request left it.
    let unattended = match &w.requester {
        Some(_) => w.unattended,
        None => unattended_by_its_row(&row),
    };
    // **Only envoys work a visitor's task** (#971 §4.4, PR 4b): one given an
    // ordinary agent before this, or by a way that missed the rule, isn't
    // started. It is handed back, saying why, and its round asks envoys.
    if row
        .for_whom
        .as_ref()
        .is_some_and(vilago_core::ForWhom::is_a_strangers)
        && !w.st.registry.is_envoy(&w.key)
    {
        println!(
            "vilago: {} hands {} back: {}",
            w.key,
            id.0,
            vilago_core::task::ONLY_ENVOYS
        );
        // **Not over a withdraw since the read** (#1529, B7).
        tasks.append_if(
            id,
            &conv,
            Some(vilago_core::Party::Agent {
                instance: w.key.clone(),
            }),
            vilago_core::TaskAct::Declined {
                note: Some(format!("{}.", vilago_core::task::ONLY_ENVOYS)),
                files: Vec::new(),
                dropped: false,
            },
            |now| still_as_read(now, &row),
        )?;
        return Ok(None);
    }
    // **No new work in a silent room** (#971; Yuki, 2026-10-20: "an agent
    // finishes its current work but takes no new work"). A turn on a group's
    // row waits while somebody there is unidentified: the row stays as it
    // is, and the sweep hands it back once the room may speak
    // (`rows_still_held`, every ten minutes). A turn already under way finishes,
    // and says nothing there (`floor::may_speak`).
    if let Some(why) = held_by_silence(&w.accounts, &w.st.registry, &w.key, &conv).await {
        println!("vilago: {}'s work on {} waits: {why}", w.key, id.0);
        let first = held_rows(&w.home)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((w.home.clone(), w.key.clone(), id.clone()));
        if first {
            if let Ok(tl) = Timeline::open(&w.home, &conv) {
                let _ = tl.append(
                    Actor::Harness,
                    None,
                    EventKind::Decision {
                        what: format!("{}'s work on {} waits", w.key, id.0),
                        reason: if why == crate::envoy_group::NOT_ITS_GROUP {
                            format!("{why}, so it does no work here (#971 dedicated envoys)")
                        } else {
                            format!("{why}, so no new work starts here until it may speak (#971)")
                        },
                    },
                );
            }
        }
        return Ok(None);
    }
    held_rows(&w.home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(w.home.clone(), w.key.clone(), id.clone()));
    // **Claim it before doing any of it**, so the board can tell a row somebody
    // is on from a row nobody has started -- and so a restart can tell which
    // rows were in flight. `Claimed` wakes nobody (`Rung::Free`), so this costs
    // the room nothing; see [`orphaned_claims`] for what reads it.
    //
    // Written before the model call, not after: the whole point is to survive
    // the process dying in the middle of that call.
    //
    // **Only while it is still live and still addressed as it was** (#1529,
    // B7), checked under the store's lock: the row was read before this
    // turn's awaits, and a withdraw since would be overwritten -- `Cancelled`
    // turned back into `Claimed`, and the next boot running withdrawn work.
    #[cfg(test)]
    {
        let hook = before_the_claim(&w.home)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&w.home);
        if let Some(hook) = hook {
            hook();
        }
    }
    if row.state != vilago_core::State::Claimed {
        let claimed = tasks.append_if(
            id,
            &conv,
            Some(vilago_core::Party::Agent {
                instance: w.key.clone(),
            }),
            vilago_core::TaskAct::Claimed,
            |now| still_as_read(now, &row),
        )?;
        if claimed.is_none() {
            println!(
                "vilago: {} moved before {} claimed it; leaving it",
                id.0, w.key
            );
            return Ok(None);
        }
    }
    let Some(inst) =
        w.st.registry
            .instances
            .iter()
            .find(|i| i.key() == w.key)
            .cloned()
    else {
        return Ok(None);
    };
    let mut room = InRoom::read(
        vilago_home::here::Here::new(&w.home, &w.accounts, &w.st),
        &inst,
        &conv,
    )
    .await;
    room.asked_by = row.asked_by().cloned();
    // **Seated only where its person is too** (#123). An agent in a room its
    // person is not in works the row from what it was given, like an agent
    // not in the room at all -- it is not handed the room's record.
    let seated_in_the_room = room.seated(&conv, &inst.human);
    // Its path, for the prompt (#1279 H9): made if it isn't there, as every
    // tool that reaches it does. **Not with a visitor here** (#971 R3;
    // deploy's review of #1285): the file tools and `run` are refused there,
    // and its CLI has the web alone, so the line would point at refusals.
    let room_folder = (seated_in_the_room
        && !vilago_tools::visitor_here_in(&conv, room.here.as_ref(), &room.humans, &w.home))
    .then(|| vilago_tools::room_dir(&w.home, &conv).ok())
    .flatten();
    let staged = if seated_in_the_room {
        Vec::new()
    } else {
        stage_pointer(&w.home, &conv, &w.key, &row)
    };
    // The ORIGIN's timeline, for reading: this is the room the row is about,
    // and its record is the context for the work. Nothing is written here --
    // see the outcome below, which goes to the seat.
    let timeline = Timeline::open(&w.home, &conv)?;
    // **Nothing, if this agent is not in the room.** The row is what it was
    // given: a verb, a pointer, a note and whatever was staged in its inbox.
    // The room's record is not part of that -- an agent handed one piece of
    // work does not thereby get the conversation it came out of.
    let tail = if seated_in_the_room {
        timeline.conversation_tail(TURN_WINDOW)?
    } else {
        Vec::new()
    };
    // In flight, for the deploy check: a work turn outlives the walk that
    // started it, so the walk's own mark does not cover it.
    let _in_flight = InFlight::mark(&w.home, &w.key.agent);
    // **Folded from the transitions the store already has**, so the handoff
    // budget needs nothing kept beside the row -- the same way
    // `orphaned_claims` counts interruptions.
    let vilago_core::Swept { all, rows: now } =
        tasks
            .sweep(vilago_core::Sweep::HandOut)
            .unwrap_or(vilago_core::Swept {
                all: Vec::new(),
                rows: Vec::new(),
            });
    let hops = vilago_core::handoffs_since_a_person(&all, id);
    // **How what it waited on ended** (#884): read here, at the turn, so a row
    // reopened since it released this one is said as open, not as its old end.
    let waited = {
        let rows = now;
        waited_here(
            &w.st.registry,
            &w.key,
            &row,
            &vilago_core::what_it_waited_on(id, &all, &rows),
            &rows,
        )
    };
    println!(
        "vilago: {} is working {} (hand-offs since a person: {hops})",
        w.key, id.0
    );
    Ok(Some(Prepared {
        assignment,
        the: WorkRow {
            tasks,
            row,
            conv,
            conv_name,
        },
        given: Given {
            requester,
            unattended,
            inst,
            room,
            seated_in_the_room,
            room_folder,
            staged,
            tail,
            hops,
            waited,
        },
        in_flight: _in_flight,
    }))
}

/// **How a work turn ran** (#1699): its outcome, whether it spent its tool
/// budget, when it began, and which turn it was (#1816).
struct Ran {
    outcome: Result<String>,
    spent: std::sync::Arc<std::sync::atomic::AtomicBool>,
    began: u64,
    turn: vilago_core::TurnId,
}

/// **A work turn, run** (#1699), its row watched while it runs.
// The moved code borrows what are references here; kept as it was.
#[allow(clippy::needless_borrow)]
async fn run_work_turn(w: &Work, id: &vilago_core::TaskId, the: &WorkRow, given: Given) -> Ran {
    let WorkRow {
        tasks,
        row,
        conv,
        conv_name,
    } = the;
    let Given {
        requester,
        unattended,
        inst,
        room,
        seated_in_the_room,
        room_folder,
        staged,
        tail,
        hops,
        waited,
    } = given;
    // Carried from the Work, so a turn that was handed on cannot hand on.
    let phase = Phase::Work {
        task: id.clone(),
        handed_on: w.handed_on,
        hops,
        // **What the row is, for its person's next message** (#1296, step
        // 5): see `stops::working_for`.
        about: Some(std::sync::Arc::new(crate::stops::WorkAbout {
            for_whom: row.for_whom.clone(),
            title: row.headline().to_string(),
            titler: row.titler().cloned(),
            room: conv_name.clone(),
        })),
    };
    // **Whose request, as this agent's Delta Chat names them** (#983): from
    // the room's own copy, before the room is handed to the turn.
    let doing_it_for_whom = doing_it_for(&row, &room.humans);
    // **A child reads its item** (#1071, LLD §6): its current title and
    // lines, through its person's view -- and the item's children there,
    // whose notes are its person's (the final review's I1). Read once, for
    // the prompt and `link_note` both (the board speed PR).
    let item = crate::handing::item_of(&tasks, &row, &w.st.registry, &w.key);
    // **Its row is watched while it runs** (#1296, step 1): a cancel, or the
    // row given to somebody else, stops it. Its own handoff counts too.
    // See `watch_the_row`.
    let watched = crate::stops::StopKey::for_work(&w.home, &conv, &w.key, id);
    let me = vilago_core::Party::Agent {
        instance: w.key.clone(),
    };
    // **Whether this turn spends its tool budget** (#1646), marked by its
    // routed answer; its row then carries on, from when this turn began.
    let spent = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let began = vilago_core::now();
    // **Which turn** (#1816): the tools' record says by it whether its
    // `task_act` was withheld.
    let this_turn = vilago_core::TurnId::generated("work");
    // **And what it does is seen** (#1821), for its row if it stalls.
    seeing(&w.home, &this_turn);
    // The room the work is happening in. Its audience was `Vec::new()`
    // once, with no comment saying why -- so every memory a work turn
    // wrote was labelled with no audience at all, and a work turn is the
    // one most likely to learn something worth remembering.
    let room = room
        .for_phase(&w.accounts, &w.st, &inst, &conv, &phase)
        .await;
    // **Its agent's other running rows** (#2256 PR 4, D10), named as the
    // crossing rule lets this chat read their chats (#296).
    let siblings = siblings::note(&w.home, &w.key, id, &conv, &room.others)
        .map(|n| format!("\n{n}"))
        .unwrap_or_default();
    // **Watched for a shared file changed** (D10) while another turn of its
    // agent runs in its room, in the room's own folder.
    let clash = room_folder
        .as_deref()
        .filter(|_| seated_in_the_room)
        .map(|folder| siblings::Clash::start(&w.home, &w.key, &conv, id, folder));
    let turn = crate::turn::BUDGET_SPENT.scope(
        spent.clone(),
        take_turn_bounded(Turn {
            room,
            home: &w.home,
            key: &w.key,
            conv: &conv,
            conv_name: &conv_name,
            turn: this_turn.clone(),
            // The authority the answering turn was given, carried forward. See
            // `Work::requester`.
            requester,
            unattended,
            tail: &tail,
            offer: false,
            prompt: Some(format!(
                "{}{}{}{siblings}",
                work_text(
                    &row,
                    item.as_ref().map(|(it, kin)| (it, kin.as_slice())),
                    &w.st.registry,
                    seated_in_the_room,
                    &staged,
                    w.handed_on && hops >= vilago_core::HANDOFFS_BEFORE_A_PERSON,
                    &waited,
                    // Not an envoy's: it has no shell, and its folders are its
                    // chat's notes (#971).
                    room_folder
                        .as_deref()
                        .filter(|_| !w.st.registry.is_envoy(&w.key)),
                ),
                doing_it_for_whom,
                crate::handing::link_note(&w.st.registry, &row, item.as_ref().map(|(it, _)| it))
            )),
            phase,
            // A turn that says nothing to the room shows no sign of life there.
            activity: std::sync::Arc::new(std::sync::Mutex::new(
                vilago_core::activity::State::armed(std::time::Instant::now(), turn_seed()),
            )),
        }),
    );
    // **Its lane** (#1649), which the watch looks at for a stat waiting.
    let lane: LaneKey = (w.home.clone(), w.key.clone(), row.origin.clone());
    let outcome = tokio::select! {
        biased;
        outcome = turn => outcome,
        never = watch_the_row(&w.home, &watched, id, row.last_moved, &me, &w.st.registry, &lane) => {
            match never {}
        }
    };
    if let Some(c) = clash {
        c.end();
    }
    Ran {
        outcome,
        spent,
        began,
        turn: this_turn,
    }
}

/// **What a work turn's outcome means** (#1699): for the row, its seat's
/// record and its room. Returns what the room's board is told, and what the
/// row is left to.
// The moved code borrows what are references here; kept as it was.
#[allow(clippy::needless_borrow)]
async fn settle_work_turn(
    w: &Work,
    id: &vilago_core::TaskId,
    the: &WorkRow,
    ran: Ran,
) -> Result<(Vec<vilago_board::Move>, Carrying)> {
    let WorkRow {
        tasks,
        row,
        conv,
        conv_name,
    } = the;
    let Ran {
        outcome,
        spent,
        began,
        turn,
    } = ran;
    // A runtime can return immediately after the tool, before the first
    // watch tick. Use the normal post-turn read to settle the handoff too.
    let (after, tip, handed) = {
        let sweep = tasks.sweep(vilago_core::Sweep::HandOut)?;
        let tip = sweep.all.last().map_or(0, |t| t.seq);
        let after = sweep.rows.into_iter().find(|r| &r.id == id);
        let moves: Vec<_> = sweep
            .all
            .iter()
            .filter(|t| {
                t.seq > row.last_moved
                    && &t.id == id
                    && matches!(
                        t.act,
                        vilago_core::TaskAct::Reassigned {
                            reason: Some(_),
                            ..
                        }
                    )
            })
            .collect();
        let me = vilago_core::Party::Agent {
            instance: w.key.clone(),
        };
        let handed = stops_the_work(&moves, &me, &Default::default(), &w.st.registry);
        (after, tip, handed)
    };
    let outcome = match handed {
        Some(cause) => Err(vilago_core::stop::Superseded(cause).into()),
        None => outcome,
    };
    // Read whatever the turn came to, so it's said once.
    let withheld = act_was_withheld(&w.home, &turn);
    // **What it was seen to do** (#1821), for the note its row carries on
    // with. Not where a visitor reads, as the stopped line's reason isn't.
    let seen = what_it_did(&w.home, &turn);
    // **Stopped at its ceiling** (#1816): see `turn::WorkCeiling`.
    let at_its_ceiling = outcome
        .as_ref()
        .err()
        .is_some_and(|e| e.downcast_ref::<crate::turn::WorkCeiling>().is_some());
    // **A stopped turn isn't a failure** (#1296, step 1): its note says what
    // stopped it, and the room isn't told it stopped -- whoever stopped it
    // knows, and the board shows the row as they left it.
    let superseded = outcome
        .as_ref()
        .err()
        .and_then(|e| e.downcast_ref::<vilago_core::stop::Superseded>())
        .cloned();

    // **A held turn's row waits on the hold** (#957 PR 2): it stays the
    // agent's and is handed back at the reset. A rate-limit hold says
    // nothing on the board either.
    let held = outcome
        .as_ref()
        .err()
        .and_then(|e| e.downcast_ref::<crate::holds::Held>())
        .cloned();
    if let Some(h) = &held {
        crate::holds::waiting_on(&w.home, &h.entry, &conv, &crate::holds::Waits::Row(id));
    }
    // **A Codex agent's decline hands the row back** (#1250; deploy's review
    // of #1259): it lasts while the agent is on Codex, so a row left Claimed
    // would only be tried and declined again. Declined by the agent, with
    // why: the move the room is told, so no "stopped" line beside it.
    let declined = outcome
        .as_ref()
        .err()
        .and_then(|e| e.downcast_ref::<crate::credentials::CodexDeclines>())
        .map(ToString::to_string);
    if let Some(why) = &declined {
        tasks.append(
            id,
            &conv,
            Some(vilago_core::Party::Agent {
                instance: w.key.clone(),
            }),
            vilago_core::TaskAct::Declined {
                note: Some(why.clone()),
                files: Vec::new(),
                dropped: false,
            },
        )?;
    }
    let (reply, ok, note) = match outcome {
        Ok(r) => (Some(r), true, None),
        Err(_) if superseded.is_some() => {
            (None, false, superseded.as_ref().map(ToString::to_string))
        }
        // **A provider's refusal in its words** (#957), so the board says
        // "Claude's usage limit is reached until 3:15 PM" and not the JSON.
        Err(e) => (
            None,
            false,
            Some(
                crate::refusals::stopped_because(
                    &e,
                    &crate::refusals::clock(&w.home, &w.key.human),
                )
                .unwrap_or_else(|| format!("{e:#}")),
            ),
        ),
    };
    // **What the room is told when the turn stopped**, built here because the
    // reason is here. A stopped turn leaves the row Claimed and unchanged, so
    // there is no transition for `moved` to announce and the board refresh
    // below would be silent -- which is how a stopped turn came to look exactly
    // like a working one. MEASURED 2026-09-17: j1's turn on #t77 stopped twice,
    // 301s after its last tool call each time, and the board said Claimed
    // throughout while the room waited.
    // One move-shaped thing, so it deep-links to the row it is about like every
    // other line on the board does.
    let stopped: Vec<vilago_board::Move> = if declined.is_some()
        || superseded.is_some()
        || held
            .as_ref()
            .is_some_and(|h| h.why == crate::holds::Why::Rate)
    {
        Vec::new()
    } else {
        // **Unnamed in its own one-to-one** (#1068), named anywhere else.
        let alone =
            w.st.registry
                .agent_of_one_to_one(&conv)
                .is_some_and(|i| i.key() == w.key);
        let told = what_the_room_is_told(
            (!alone).then_some(w.key.agent.0.as_str()),
            &row,
            ok,
            note.as_deref(),
        );
        // **Only that it stopped, where a visitor reads** (#971 F-b; Yuki,
        // 2026-10-24): see `stopped_line_here`. Asked only of a turn that
        // stopped, so one that went well reads nothing for it.
        let told = match told {
            Some(line) => {
                let visitor = vilago_tools::visitor_here_in(&conv, None, &w.st.registry, &w.home);
                let (line, detail) =
                    crate::turn_failed::stopped_line_here(line, &w.key.agent.0, &row, visitor);
                if let Some(d) = detail {
                    tell_why_it_stopped(w, &conv_name, &d).await;
                }
                Some(line)
            }
            None => None,
        };
        told.map(|line| vilago_board::Move {
            line,
            anchor: format!("index.html#row-{}", id.0),
        })
        .into_iter()
        .collect()
    };
    // **Recorded where the agent is reached, not in the room's own record.**
    //
    // A work turn posts no message, so this was never something the room saw
    // -- what the room gets is the board, the row's outcome note and the
    // `EventKind::Task` reference the tool writes. This is the agent's own
    // working log, and it belongs in the conversation it shares with its
    // owner, which is also the one surface a person can watch it from.
    //
    // **`None` for the cause, not `tip`.** `Event::cause` is a seq within the
    // same timeline and `tip` was read from the ORIGIN's -- a number that
    // means something else entirely in this file. The cause of a work turn is
    // the row, which the event names.
    let seat = seat_of(&w.st.registry, &w.key);
    let logged_in = match &seat {
        Some(s) => Timeline::open(&w.home, s)?,
        // No owner the registry can name. The turn still happened and its
        // record still has to land somewhere a reader will find it.
        None => {
            eprintln!(
                "vilago: {} has no seat, so its work on {} is recorded in {}",
                w.key, id.0, conv.0
            );
            Timeline::open(&w.home, &conv)?
        }
    };
    // **No reason in a room's own record** (#1234's review): with no seat it
    // lands in the room's, which every agent there reads, a visitor's group's
    // included, and a reason can carry what the CLI printed. Logged instead.
    let note = if seat.is_none() {
        if let Some(n) = &note {
            eprintln!("vilago: {}'s work on {} stopped: {n}", w.key, id.0);
        }
        None
    } else {
        note
    };
    logged_in.append(
        Actor::Agent {
            instance: w.key.clone(),
        },
        None,
        EventKind::WorkOutcome {
            instance: w.key.clone(),
            task: id.clone(),
            reply,
            ok,
            note,
            usage: None,
        },
    )?;

    // Whether the row MOVED is the only thing that counts, and it is checked
    // rather than assumed: a turn that talks about finishing and never calls
    // `task_act` leaves the row exactly where it was, and the board would say
    // so while the conversation file said the turn went fine.
    // **Did it reach an ending**, not "did the row move".
    //
    // This compared `last_moved` against the row as it was read at the top --
    // and `work_turn` appends its own `Claimed` in between, so the seq had
    // ALWAYS changed by the time it was checked and the notice could only
    // fire for a row that arrived already Claimed. The agent's own
    // `task_act claim` moves it again, so even re-reading after the pre-claim
    // would not have been enough.
    //
    // MEASURED on the live rig 2026-09-18, which is what found this: j1 built
    // five files for #t189 over 473 seconds, passed without calling
    // `task_act`, and left the row Claimed with nothing said anywhere -- the
    // exact failure the comment below describes, going unreported by the
    // check written to report it.
    //
    // A terminal state is what "finished" means, and no claim can fake one.
    // A decline above or another turn may have moved it since that read.
    let after = if tasks.tip()? == tip {
        after
    } else {
        tasks
            .sweep(vilago_core::Sweep::HandOut)?
            .rows
            .into_iter()
            .find(|r| &r.id == id)
    };
    // **Not after a stop** (#1296, step 1): a row given to somebody else isn't
    // left open by this agent, and a cancelled one is finished.
    // **A turn that ran out of tool calls carries its row on** (#1646), or
    // leaves it waiting for its person: said in the seat instead. **So does
    // one stopped at its ceiling, or whose `task_act` was withheld** (#1816).
    let stall = stalled(
        superseded.is_some() || held.is_some() || declined.is_some(),
        at_its_ceiling,
        ok && withheld,
        ok && spent.load(std::sync::atomic::Ordering::Relaxed),
    );
    // **What it was seen to do** (#1821), for the note its row carries on
    // with after a ceiling or a withheld `task_act`: its commands and paths
    // in its person's own room, its calls by tool in any other (j2 on
    // #1834), and nothing where a visitor reads, as the stopped line's
    // reason isn't written there.
    let did = match (stall, seen) {
        (Some(Stall::Ceiling | Stall::Withheld), Some(seen))
            if !vilago_tools::visitor_here_in(&conv, None, &w.st.registry, &w.home) =>
        {
            seen.said(persons_own_room(w, &conv).await)
        }
        _ => None,
    };
    let carrying = carries_on(
        &w.home,
        &tasks,
        &w.key,
        id,
        &conv,
        after.as_ref(),
        stall,
        did,
        began,
    )?;
    if let Some(said) = carrying.said(&w.key, id) {
        logged_in.append(Actor::Harness, None, said)?;
    } else if superseded.is_none() && after.as_ref().is_none_or(|r| !r.state.is_terminal()) {
        // Beside the outcome, in the seat: this is the turn's epilogue and a
        // fact about the agent, not about the room. The room is told the same
        // thing in the form it reads -- `stopped` goes onto its board below.
        logged_in.append(
            Actor::Harness,
            None,
            left_open(&w.home, &w.key, id, after.as_ref()),
        )?;
    }
    Ok((stopped, carrying))
}

/// **Work a row, and carry it on while its turns stall** (#1646; #1816):
/// each turn that leaves its row Claimed by it with nothing running -- its
/// whole tool budget spent, stopped at its ceiling, or its `task_act`
/// withheld ([`Stall`]) -- is followed by the next, which picks up from the
/// row's notes, at most [`CONTINUATIONS`] times; then the row waits for its
/// person.
pub(crate) async fn work_turn(w: &Work, id: &vilago_core::TaskId) -> Result<()> {
    while work_turn_once(w, id).await? {}
    Ok(())
}

/// **How many more turns a row gets when its work turns stall** (#1646, Yuki
/// 2026-11-15; #1816): three, so at most four turns go into a row, on the
/// agent's own provider, before its person is asked. One count for every
/// [`Stall`], so a row can't take three of each.
pub(crate) const CONTINUATIONS: u32 = 3;

/// **Why a work turn left its row Claimed with nothing running** (#1816):
/// one mechanism, #1646's carry-on, for each. A row its turn moved on --
/// closed, failed, handed on, made to wait -- isn't stalled, nor one whose
/// turn was stopped, held or declined: who stopped it, the hold's reset or
/// the decline says what happens to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stall {
    /// It spent its whole tool budget (#1646).
    Spent,
    /// It was stopped at its ceiling (#1816).
    Ceiling,
    /// Its `task_act` was withheld after refusals in a row (#1755), so it
    /// couldn't move the row.
    Withheld,
}

/// **Which [`Stall`] a work turn came to, if any** (#1816): none after a
/// stop, a hold or a decline; the ceiling, an error, before the rest; and a
/// withheld `task_act` before a spent budget, as what the next turn needs
/// to know.
fn stalled(
    stopped_held_or_declined: bool,
    ceiling: bool,
    withheld: bool,
    spent: bool,
) -> Option<Stall> {
    if stopped_held_or_declined {
        None
    } else if ceiling {
        Some(Stall::Ceiling)
    } else if withheld {
        Some(Stall::Withheld)
    } else if spent {
        Some(Stall::Spent)
    } else {
        None
    }
}

impl Stall {
    /// What the turn came to, for the seat: "{key} {it} on {row}".
    fn did(self) -> &'static str {
        match self {
            Stall::Spent => "ran out of tool calls",
            Stall::Ceiling => "reached the time limit for one turn",
            Stall::Withheld => "couldn't record its work (its task_act was withheld)",
        }
    }

    /// The reason the seat's line gives.
    fn why(self) -> &'static str {
        match self {
            Stall::Spent => "the work turn spent its whole tool budget with the row still Claimed",
            Stall::Ceiling => "the work turn was stopped at its ceiling with the row still Claimed",
            Stall::Withheld => {
                "the work turn's task_act was refused three times running and withheld, with \
                 the row still Claimed"
            }
        }
    }

    /// **What the row's next turn reads first** (#1816): a note by the
    /// harness on the row, since the turn that stalled can't say it. None
    /// for a spent budget, whose turn was asked to note as it went.
    fn noted(self, n: u32) -> Option<String> {
        let what = match self {
            Stall::Spent => return None,
            Stall::Ceiling => "was stopped at the time limit for one turn",
            Stall::Withheld => {
                "couldn't record its work: task_act was refused three times running for one \
                 reason and withheld for the rest of that turn"
            }
        };
        Some(format!(
            "The last turn on this {what}. This one carries on from the notes before this \
             ({n} of {CONTINUATIONS}); move the row when it's done."
        ))
    }
}

/// What a work turn that stalled leaves its row to (#1646; #1816).
enum Carrying {
    /// Its next turn, the `n`th since the first stalled, and why.
    On(u32, Stall),
    /// Waiting for its person's reply, after the last turn's stall.
    Waited(vilago_core::HumanId, Stall),
    No,
}

impl Carrying {
    /// What the seat says of it, in place of the row being left open.
    fn said(&self, key: &InstanceKey, id: &vilago_core::TaskId) -> Option<EventKind> {
        match self {
            Carrying::On(n, stall) if *stall != Stall::Spent => Some(EventKind::Decision {
                what: format!(
                    "{key} {} on {}, so its next turn picks up from its notes ({n} of \
                     {CONTINUATIONS})",
                    stall.did(),
                    id.0
                ),
                reason: stall.why().into(),
            }),
            Carrying::Waited(on, stall) if *stall != Stall::Spent => Some(EventKind::Decision {
                what: format!(
                    "{key}'s last {} turns on {} ended without moving it, the last as it {}, and \
                     it is waiting for {}'s reply",
                    CONTINUATIONS + 1,
                    id.0,
                    stall.did(),
                    on.0
                ),
                reason: format!(
                    "{}; the row is handed back with their next message in its chat",
                    stall.why()
                ),
            }),
            Carrying::On(n, _) => Some(EventKind::Decision {
                what: format!(
                    "{key} ran out of tool calls on {}, so its next turn picks up from its \
                     notes ({n} of {CONTINUATIONS})",
                    id.0
                ),
                reason: "the work turn spent its whole tool budget with the row still Claimed"
                    .into(),
            }),
            Carrying::Waited(on, _) => Some(EventKind::Decision {
                what: format!(
                    "{key} ran out of tool calls on {} {} turns running, and is waiting for {}'s \
                     reply",
                    id.0,
                    CONTINUATIONS + 1,
                    on.0
                ),
                reason: "each turn on the row spent its whole tool budget; the row is handed \
                         back with their next message in its chat"
                    .into(),
            }),
            Carrying::No => None,
        }
    }
}

/// The rows carried on so far, and how many times each (#1646).
fn carried(home: &Path) -> vilago_core::json::Store<std::collections::BTreeMap<String, u32>> {
    vilago_core::json::Store::new(home.join("carried-on.json"))
}

/// **Whether a work turn's row gets another turn** (#1646; #1816). When the
/// turn `stall`ed and left the row Claimed by its agent, and not waiting,
/// the row's next turn picks up from its notes, up to [`CONTINUATIONS`]
/// times, told by a note why the last ended ([`Stall::noted`]). After that
/// it waits for its person, saying why and what its agent last noted, as a
/// `wait` does. A row its turn closed, failed, handed on or made wait isn't
/// carried on, and its count starts again.
#[allow(clippy::too_many_arguments)]
fn carries_on(
    home: &Path,
    tasks: &vilago_core::Tasks,
    key: &InstanceKey,
    id: &vilago_core::TaskId,
    conv: &ConvId,
    row: Option<&vilago_core::Row>,
    stall: Option<Stall>,
    did: Option<String>,
    began: u64,
) -> Result<Carrying> {
    let me = vilago_core::Party::Agent {
        instance: key.clone(),
    };
    let store = carried(home);
    let mine = row.filter(|r| {
        r.state == vilago_core::State::Claimed && r.addressee == me && r.waiting.is_none()
    });
    let (Some(r), Some(stall)) = (mine, stall) else {
        store.update(|m| {
            m.remove(&id.0);
        })?;
        return Ok(Carrying::No);
    };
    let n = store.load().get(&id.0).copied().unwrap_or(0);
    if n < CONTINUATIONS {
        store.update(|m| {
            m.insert(id.0.clone(), n + 1);
        })?;
        // **With what the turn was seen to do** (#1821): a stopped turn's
        // work is on its row then, whatever it noted.
        if let Some(text) = stall.noted(n + 1).map(|t| match &did {
            Some(d) => format!("{t}\n\n{d}"),
            None => t,
        }) {
            let mine = me.clone();
            tasks.append_if(
                id,
                conv,
                None,
                vilago_core::TaskAct::Noted { text },
                |now| now.state == vilago_core::State::Claimed && now.addressee == mine,
            )?;
        }
        return Ok(Carrying::On(n + 1, stall));
    }
    store.update(|m| {
        m.remove(&id.0);
    })?;
    let on = match &r.for_whom {
        Some(vilago_core::ForWhom::Person { human, .. }) => human.clone(),
        _ => key.human.clone(),
    };
    // Its agent's, not the harness's own (#1816).
    let last: String = r
        .notes
        .iter()
        .rev()
        .find(|n| n.by.is_some())
        .map(|n| summary_of(&n.text).chars().take(280).collect())
        .unwrap_or_default();
    let ran = match stall {
        Stall::Spent => format!(
            "Ran out of tool calls on this {} turns running",
            CONTINUATIONS + 1
        ),
        Stall::Ceiling => format!(
            "The last {} turns on this ended unfinished, the last at the time limit for one turn",
            CONTINUATIONS + 1
        ),
        Stall::Withheld => format!(
            "The last {} turns on this ended unfinished, the last unable to record its work",
            CONTINUATIONS + 1
        ),
    };
    let what = if last.is_empty() {
        format!(
            "{ran}, with nothing noted on what's done, so it's waiting for you. Reply to carry on."
        )
    } else {
        format!("{ran}, so it's waiting for you. Last noted: {last} Reply to carry on.")
    };
    let mine = me.clone();
    tasks.append_if(
        id,
        conv,
        Some(me),
        vilago_core::TaskAct::Waiting {
            on: on.clone(),
            what,
            since: began,
        },
        |now| now.state == vilago_core::State::Claimed && now.addressee == mine,
    )?;
    Ok(Carrying::Waited(on, stall))
}

/// **How long a work turn's steps after the model call may take** (#868)
/// before they are cut and left to the tick. They are local writes and
/// messages queued in dc-core, which take seconds. Five minutes is far past
/// that, and well inside the hour a deploy window waits for a turn in flight.
const POST_TURN_CEILING: std::time::Duration = std::time::Duration::from_secs(300);

pub(crate) fn post_turn_ceiling(_home: &Path) -> std::time::Duration {
    #[cfg(test)]
    if let Some(d) = post_turn_ceilings(_home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(_home)
    {
        return *d;
    }
    POST_TURN_CEILING
}

/// A test's own ceiling for its home, so a hang can be cut in a second.
#[cfg(test)]
pub(crate) fn post_turn_ceilings(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::BTreeMap<PathBuf, std::time::Duration>> {
    &state(home).post_turn_ceilings
}

/// **A work turn's ceiling in `home`**: its phase's, or in a test the
/// home's own, so a ceiling stop takes a second (#1816).
pub(crate) fn work_ceiling(_home: &Path, phase: std::time::Duration) -> std::time::Duration {
    #[cfg(test)]
    if let Some(d) = work_ceilings(_home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(_home)
    {
        return *d;
    }
    phase
}

/// A test's own work-turn ceiling for its home.
#[cfg(test)]
pub(crate) fn work_ceilings(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::BTreeMap<PathBuf, std::time::Duration>> {
    &state(home).work_ceilings
}

/// The homes whose post-turn steps a test holds, and for how long: a hang,
/// as a step that never finished would be one.
#[cfg(test)]
pub(crate) fn post_turn_waits(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::BTreeMap<PathBuf, std::time::Duration>> {
    &state(home).post_turn_waits
}

/// **For a test that calls [`work_turn`] directly: the wake cursor past
/// everything in the store**, as the delivery that starts a work turn leaves
/// it in production.
///
/// Without it, the turn's own closing [`deliver_wakes`] finds the row's
/// creation undelivered and hands the row to the same agent again, in the
/// background. The test usually reads what the first turn did before the
/// second starts, so it passed alone and failed under load: a fake asked
/// twice ("the work turn was asked once", "ran the command once", "the held
/// process's bridge reached the server" -- left 2, right 1). MEASURED in
/// deploy's gate of main 9a23a29 at load ~20, each log showing "handed t1 to
/// ... in process" after the first turn ended (#848).
///
/// **That second hand-out is now refused** (#851): `work_each_room` will not
/// repeat a row the agent has a turn on. This still puts the cursor where
/// production leaves it, so a test reads the board a real turn would.
#[cfg(test)]
pub(crate) fn as_if_its_wake_started_it(home: &Path) {
    let tip = vilago_core::Tasks::open(home)
        .and_then(|t| t.tip())
        .expect("the task store's tip");
    crate::board::wake_cursor(home)
        .update(|c| *c = tip)
        .expect("the wake cursor");
}

/// **For a test: wait until no agent of `home` is owed work**, so what a turn
/// set off in the background has run before the test counts anything. A
/// count read straight after [`work_turn`] returns races whatever its closing
/// [`deliver_wakes`] handed on (#848), which is how a double ask passed alone
/// and failed under load. Waiting turns that race into a plain answer.
///
/// Bounded at a minute, which no turn on the stand-in comes near; a turn that
/// never ends is its own failure and is named.
///
/// **A broken rule fails it at once** (j2's review of #2271): two turns on
/// one session, or a slot the rules refuse, in a turn whose panic
/// `recording_a_panic` caught (`slots::broke`). And a wait that runs out
/// says what each queued turn waits for.
#[cfg(test)]
pub(crate) async fn until_no_work_is_owed(home: &Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        slots::no_rule_was_broken(home);
        if OwedWork::busy(home).is_empty() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "work is still owed after a minute: {:?}; queued: {:?}",
            OwedWork::busy(home),
            dispatcher::waiting(home)
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// **A `when` tap, as the act it makes** (#1022 PR 4 and 5): its day in the
/// person's zone, else the device's, else UTC; and its repeat. A cleared day
/// clears a repeat with it, and a repeat is checked against the day it will
/// have (LLD §7). Anything that does not read is refused, and nothing is
/// written.
/// **How what a row waited on ended, as its turn may read it** (#884; for
/// an envoy, #1140's review, M-a): an envoy's turn reads only the rows it
/// may see from the row's own chat (`envoy_sees`). Another agent of its
/// person's may name a direct chat's row in `after`, and its title, close
/// note, files and links would otherwise reach a group turn.
pub(crate) fn waited_here(
    registry: &vilago_core::Humans,
    key: &InstanceKey,
    row: &vilago_core::Row,
    waited: &[vilago_core::Waited],
    rows: &[vilago_core::Row],
) -> String {
    if !registry.is_envoy(key) {
        return crate::prompt::waited_text(waited, rows, &key.human);
    }
    // **And a group's row only from the row's own group** (#971 dedicated
    // envoys; deploy's second pass on #1160): one from anywhere else is said
    // to have been waited on, and nothing of it is shown.
    let readable = |r: &vilago_core::Row| {
        vilago_core::envoy_sees(r, key, Some(&row.origin), registry)
            && (r.origin.is_direct() || r.origin.people().is_some() || r.origin == row.origin)
    };
    let (seen, unseen): (Vec<vilago_core::Waited>, Vec<vilago_core::Waited>) = waited
        .iter()
        .cloned()
        .partition(|w| rows.iter().find(|r| r.id == w.id).is_some_and(readable));
    let mut text = crate::prompt::waited_text(&seen, rows, &key.human);
    if !unseen.is_empty() {
        if text.is_empty() {
            text.push_str("\nThis row waited on others.\n");
        }
        let (what, it) = match unseen.len() {
            1 => ("one task".to_string(), "it"),
            n => (format!("{n} tasks"), "them"),
        };
        text.push_str(&format!(
            "It also waited on {what} in a chat this turn can't read, so what came of {it} isn't \
             shown here.\n"
        ));
    }
    text
}

/// **A turn that finished nothing has to say so.**
#[cfg(test)]
mod a_turn_that_left_the_row_alone {
    use super::*;
    use vilago_core::task::{Pointer, State, Tasks, Verb};
    use vilago_core::test_support::scratch;
    use vilago_core::{Party, TaskAct};

    fn store() -> Tasks {
        Tasks::open(&scratch("vilagoleft")).unwrap()
    }

    fn j1() -> Party {
        Party::Agent {
            instance: InstanceKey::new("yuki", "j1"),
        }
    }

    fn raise(t: &Tasks, conv: &ConvId) -> vilago_core::TaskId {
        t.create(vilago_core::NewRow {
            conv: conv.clone(),
            by: Some(j1()),
            verb: Verb::Do,
            pointer: Pointer::new("src/hearts/").unwrap(),
            to: j1(),
            ..Default::default()
        })
        .unwrap()
        .id
    }

    /// **The predicate, and why it is not `last_moved`.**
    ///
    /// MEASURED live: j1 worked #t189 for 473 seconds, wrote five files,
    /// passed without calling `task_act`, and the row stayed Claimed with
    /// nothing said. The check compared `last_moved` against the row as read
    /// at the top of the turn -- but `work_turn` writes its own `Claimed`
    /// after that read, and the agent then wrote another, so the sequence had
    /// always moved and the notice could never fire for the case it exists
    /// for.
    #[test]
    fn a_claim_is_not_an_ending_however_many_of_them_there_are() {
        let (t, conv) = (store(), ConvId("crew".into()));
        let id = raise(&t, &conv);
        let before = t.row(&id).unwrap().unwrap().last_moved;

        // work_turn's own pre-claim, then the agent's.
        t.append(&id, &conv, Some(j1()), TaskAct::Claimed).unwrap();
        t.append(&id, &conv, Some(j1()), TaskAct::Claimed).unwrap();

        let after = t.row(&id).unwrap().unwrap();
        assert_ne!(
            after.last_moved, before,
            "the premise: two claims move the seq without finishing anything"
        );
        assert!(
            !after.state.is_terminal(),
            "and the state is what actually says nothing was finished"
        );
    }

    /// The other side: a turn that closed the row is silent.
    #[test]
    fn a_row_that_reached_an_ending_says_nothing() {
        let (t, conv) = (store(), ConvId("crew".into()));
        let id = raise(&t, &conv);
        t.append(&id, &conv, Some(j1()), TaskAct::Claimed).unwrap();
        t.append(
            &id,
            &conv,
            Some(j1()),
            TaskAct::Closed {
                decided: false,
                note: Some("built it".into()),
                files: Vec::new(),
                links: Vec::new(),
            },
        )
        .unwrap();
        let after = t.row(&id).unwrap().unwrap();
        assert_eq!(after.state, State::Closed);
        assert!(after.state.is_terminal());
    }

    /// A decline and a failure are endings too -- the turn reported, which is
    /// all this asks of it.
    #[test]
    fn declining_and_failing_are_endings() {
        for act in [
            TaskAct::Declined {
                note: Some("not mine".into()),
                files: Vec::new(),
                dropped: false,
            },
            TaskAct::Failed {
                note: Some("the world resisted".into()),
                files: Vec::new(),
            },
        ] {
            let (t, conv) = (store(), ConvId("crew".into()));
            let id = raise(&t, &conv);
            t.append(&id, &conv, Some(j1()), act).unwrap();
            assert!(t.row(&id).unwrap().unwrap().state.is_terminal());
        }
    }
}

/// **One `Work`, several rows: each resolves its own room and its own asker.**
///
/// `wakes_for` folds a party's rows into ONE wake with no conversation check,
/// and the boot sweep groups a restart's rows by agent -- so a `Work` runs rows
/// that need not share a room or a poster. Both paths used to resolve once,
/// from whichever row was first.
#[cfg(test)]
mod a_work_runs_rows_from_several_rooms {
    use super::*;
    use vilago_core::task::{Pointer, Tasks, Verb};
    use vilago_core::test_support::scratch;
    use vilago_core::Party;

    fn reg() -> vilago_core::Humans {
        vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .at("yuki@blaze.org")
            .agent("j1")
            .person("sam")
            .at("sam@elsewhere.org")
            .build()
    }

    fn j1() -> InstanceKey {
        InstanceKey::new("yuki", "j1")
    }

    /// Two rows for ONE agent, in two rooms, posted by two different people --
    /// the shape one wake actually delivers.
    fn two_rows() -> Vec<vilago_core::Row> {
        let t = Tasks::open(&scratch("vilagobatch")).unwrap();
        for (conv, poster) in [
            ("roomA", vilago_core::HumanId("yuki".into())),
            ("roomB", vilago_core::HumanId("sam".into())),
        ] {
            t.create(vilago_core::NewRow {
                conv: ConvId(conv.into()),
                by: Some(Party::Human { human: poster }),
                verb: Verb::Do,
                pointer: Pointer::new("src/x.rs").unwrap(),
                to: Party::Agent { instance: j1() },
                ..Default::default()
            })
            .unwrap();
        }
        t.rows().unwrap()
    }

    /// **The conversation half.** Resolving from the first row sent the second
    /// row's turn into the first row's room -- reading that timeline, writing
    /// into that folder, stamping that conversation.
    #[test]
    fn each_row_names_its_own_room() {
        let rows = two_rows();
        assert_eq!(rows.len(), 2);
        // **Found, not indexed.** `Tasks::rows` does not promise insertion
        // order and the first cut of this test assumed it did.
        let convs: std::collections::BTreeSet<_> = rows.iter().map(|r| r.conv.0.as_str()).collect();
        assert_eq!(
            convs,
            ["roomA", "roomB"].into_iter().collect(),
            "the fixture must hold two rooms or it proves nothing"
        );
    }

    /// **Grouped by the room each row belongs to, in the order given** (#618).
    /// Rows interleaved across two rooms come out as one list per room, each
    /// in the order asked, and a row not on the board is left out.
    #[test]
    fn rows_are_grouped_by_room_in_the_order_given() {
        let t = Tasks::open(&scratch("vilagobyroom")).unwrap();
        let mut ids = Vec::new();
        for conv in ["roomA", "roomB", "roomA"] {
            ids.push(
                t.create(vilago_core::NewRow {
                    conv: ConvId(conv.into()),
                    by: Some(Party::Human {
                        human: vilago_core::HumanId("yuki".into()),
                    }),
                    verb: Verb::Do,
                    pointer: Pointer::new("src/x.rs").unwrap(),
                    to: Party::Agent { instance: j1() },
                    ..Default::default()
                })
                .unwrap()
                .id,
            );
        }
        let (a1, b1, a2) = (ids[0].clone(), ids[1].clone(), ids[2].clone());
        let missing = vilago_core::TaskId("t999".into());
        assert_eq!(
            by_room(
                &t.rows().unwrap(),
                vec![a2.clone(), b1.clone(), missing, a1.clone()]
            ),
            vec![
                (ConvId("roomA".into()), vec![a2, a1]),
                (ConvId("roomB".into()), vec![b1]),
            ]
        );
    }

    /// **The authority half, which is the sharper one:** `Requester` gates
    /// `remember` under ADR 0001 §7 and decides whether a credential travels.
    /// Resolving from the first row gave a stranger's row the owner's
    /// authority, for no reason but its position in a batch.
    #[test]
    fn each_row_names_its_own_asker() {
        let rows = two_rows();
        let of = |conv: &str| {
            let row = rows
                .iter()
                .find(|r| r.conv.0 == conv)
                .expect("a row in that room");
            authority_for(&None, row, &j1(), &reg())
        };
        let (a, b) = (of("roomA"), of("roomB"));
        assert_eq!(a, Requester::Owner, "yuki's row is yuki's ask");
        assert_eq!(
            b,
            Requester::Other {
                address: "sam@elsewhere.org".into(),
                party: Some(Party::Human {
                    human: vilago_core::HumanId("sam".into()),
                }),
            },
            "sam's row is sam's ask, whatever else is in the batch"
        );
        assert_ne!(a, b, "a batch-wide answer cannot be right for both");
    }

    /// **The escalation `Work::requester` refuses**, and the reason the two
    /// cases are not one rule. An agent that takes a row for itself is its own
    /// poster, so per-row resolution would read `Owner` -- but a stranger
    /// asked, and the answering turn's authority is the truthful one.
    #[test]
    fn an_inherited_stranger_is_not_promoted_by_the_rows_own_poster() {
        let t = Tasks::open(&scratch("vilagoself")).unwrap();
        // j1 posts to itself, which is what taking work in triage looks like.
        t.create(vilago_core::NewRow {
            conv: ConvId("roomA".into()),
            by: Some(Party::Agent { instance: j1() }),
            verb: Verb::Do,
            pointer: Pointer::new("src/x.rs").unwrap(),
            to: Party::Agent { instance: j1() },
            ..Default::default()
        })
        .unwrap();
        let row = t.rows().unwrap().remove(0);
        assert_eq!(row.conv, ConvId("roomA".into()));
        let stranger = Requester::Other {
            address: "sam@elsewhere.org".into(),
            party: None,
        };

        assert_eq!(
            authority_for(&None, &row, &j1(), &reg()),
            Requester::Owner,
            "read from the row alone, a self-posted row is its own human's"
        );
        assert_eq!(
            authority_for(&Some(stranger.clone()), &row, &j1(), &reg()),
            stranger,
            "but a turn a stranger started hands its own authority down"
        );
    }
}

/// **Whose authority a handed-on work turn carries.**
#[cfg(test)]
mod handed_on_authority {
    use super::*;
    use crate::prompt::command_env;
    use vilago_core::task::{Pointer, Tasks, Verb};
    use vilago_core::Party;

    fn reg() -> vilago_core::Humans {
        vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .at("yuki@blaze.org")
            .agent("j1")
            .person("sam")
            .at("sam@elsewhere.org")
            .agent("s1")
            .build()
    }

    fn store() -> Tasks {
        Tasks::open(&vilago_core::test_support::scratch("vilagoauth")).unwrap()
    }

    fn row_posted_by(poster: Option<Party>) -> (Vec<vilago_core::Row>, vilago_core::TaskId) {
        let t = store();
        let tr = t
            .create(vilago_core::NewRow {
                conv: ConvId("room1".into()),
                by: poster,
                verb: Verb::Do,
                pointer: Pointer::new("src/x.rs").unwrap(),
                to: Party::Agent {
                    instance: InstanceKey::new("yuki", "j1"),
                },
                ..Default::default()
            })
            .unwrap();
        (t.rows().unwrap(), tr.id)
    }

    fn doing_it() -> InstanceKey {
        InstanceKey::new("yuki", "j1")
    }

    /// The agent's own person asked. This is the case that was already right,
    /// and the only one the old code could produce.
    #[test]
    fn a_row_its_own_human_posted_carries_the_owners_authority() {
        let (rows, id) = row_posted_by(Some(Party::Human {
            human: vilago_core::HumanId("yuki".into()),
        }));
        assert_eq!(
            requester_for_row(&rows, &id, &doing_it(), &reg()),
            Requester::Owner
        );
    }

    /// **The case that was wrong, and that a credential now rides on.** Both
    /// arms of the old match returned `Owner`, so a row a SECOND PERSON posted
    /// produced an owner's work turn -- and `command_env` hands a GitHub
    /// credential to an owner's turn and withholds it from anyone else's.
    #[test]
    fn a_row_another_person_posted_does_not_carry_the_owners_authority() {
        let (rows, id) = row_posted_by(Some(Party::Human {
            human: vilago_core::HumanId("sam".into()),
        }));
        let r = requester_for_row(&rows, &id, &doing_it(), &reg());
        assert_eq!(
            r,
            Requester::Other {
                address: "sam@elsewhere.org".into(),
                party: Some(Party::Human {
                    human: vilago_core::HumanId("sam".into()),
                }),
            },
            "the party the row names, which the gates read"
        );
        assert_ne!(r, Requester::Owner, "a stranger's row is not the owner's");
        // And the thing that actually matters: no credential travels on it.
        let h = vilago_core::test_support::scratch_root()
            .join(format!("vilagoauthenv-{}", std::process::id()));
        std::fs::create_dir_all(h.join("secrets")).unwrap();
        std::fs::write(h.join("secrets/github"), "ghp_x\n").unwrap();
        let env: std::collections::BTreeMap<_, _> = command_env(&h, &doing_it(), &reg(), &r)
            .into_iter()
            .collect();
        assert!(
            !env.contains_key("GH_TOKEN"),
            "a stranger's turn was given a credential"
        );
    }

    /// **An agent asking is its own human asking.** An agent has no authority
    /// of its own to lend, and treating one as a third party would let a
    /// stranger launder a request through somebody's own agent.
    #[test]
    fn an_agent_asks_with_its_own_humans_authority() {
        let (rows, id) = row_posted_by(Some(Party::Agent {
            instance: InstanceKey::new("yuki", "j2"),
        }));
        assert_eq!(
            requester_for_row(&rows, &id, &doing_it(), &reg()),
            Requester::Owner
        );
        let (rows, id) = row_posted_by(Some(Party::Agent {
            instance: InstanceKey::new("sam", "s1"),
        }));
        assert_eq!(
            requester_for_row(&rows, &id, &doing_it(), &reg()),
            Requester::Other {
                address: "sam@elsewhere.org".into(),
                party: Some(Party::Human {
                    human: vilago_core::HumanId("sam".into()),
                }),
            }
        );
    }

    /// No poster is no person asking, which is what System means. The harness
    /// picking a row back up after a restart must not invent an authority.
    #[test]
    fn a_row_with_no_poster_is_nobodys_request() {
        let (rows, id) = row_posted_by(None);
        assert_eq!(
            requester_for_row(&rows, &id, &doing_it(), &reg()),
            Requester::System
        );
    }

    /// **A row an envoy posted is nobody's** (#971 M5; deploy's review: the
    /// poster branch): resolved from its poster, as a row from before #688
    /// is, an envoy isn't its person asking -- it reads people who aren't
    /// theirs.
    #[test]
    fn a_row_an_envoy_posted_is_nobodys() {
        let mut reg = reg();
        let yuki = vilago_core::HumanId("yuki".into());
        reg.add_instance(&yuki, "e1", 9, "e1@blaze.org");
        let e1 = InstanceKey::new("yuki", "e1");
        reg.set_instance_kind(&e1, vilago_core::AgentKind::Envoy);
        let (rows, id) = row_posted_by(Some(Party::Agent { instance: e1 }));
        assert_eq!(
            requester_for_row(&rows, &id, &doing_it(), &reg),
            Requester::System
        );
    }
}

/// **A row's `for_whom` decides whose authority its work turn carries**
/// (#688), ahead of who posted it and of what was inherited.
#[cfg(test)]
mod whose_request {
    use super::*;
    use vilago_core::task::{Pointer, Tasks, Verb};
    use vilago_core::{ForWhom, HumanId, Party};

    fn reg() -> vilago_core::Humans {
        vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .agent("j2")
            .person("mia")
            .agent("m3")
            .build()
    }

    fn key(person: &str, agent: &str) -> InstanceKey {
        InstanceKey::new(person, agent)
    }

    fn person(h: &str) -> Option<ForWhom> {
        Some(ForWhom::Person {
            human: HumanId(h.into()),
            unattended: false,
            call_when_done: false,
        })
    }

    fn other(h: &str) -> Requester {
        Requester::Other {
            address: format!("{h}@x"),
            party: Some(Party::Human {
                human: HumanId(h.into()),
            }),
        }
    }

    /// A row j1 posted, for `for_whom`, addressed to `to`.
    fn row(for_whom: Option<ForWhom>, to: &InstanceKey) -> vilago_core::Row {
        let t = Tasks::open(&vilago_core::test_support::scratch("vilagowhose")).unwrap();
        t.create_checked(
            vilago_core::NewRow {
                conv: ConvId("family".into()),
                by: Some(Party::Agent {
                    instance: key("yuki", "j1"),
                }),
                verb: Verb::Do,
                pointer: Pointer::new("poster.md").unwrap(),
                to: Party::Agent {
                    instance: to.clone(),
                },
                title: Some("design the poster".into()),
                for_whom,
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap();
        t.rows().unwrap().remove(0)
    }

    /// **Mia's request, handed from j1 to j2, is Mia's**: j1, Yuki's agent,
    /// posted it, which used to make it Yuki's -- `Owner` for j2.
    #[test]
    fn a_row_mia_asked_for_handed_to_j2_runs_as_mias() {
        let j2 = key("yuki", "j2");
        let r = row(person("mia"), &j2);
        assert_eq!(
            requester_for_row(std::slice::from_ref(&r), &r.id, &j2, &reg()),
            other("mia")
        );
        assert_eq!(authority_for(&None, &r, &j2, &reg()), other("mia"));
        assert_eq!(
            authority_for(&Some(Requester::Owner), &r, &j2, &reg()),
            other("mia"),
            "whatever was inherited"
        );
    }

    /// **A row j1 gave itself while answering Mia runs as Mia's when it is
    /// released** (#884). A release hands it out with no answering turn to
    /// inherit from, so the row's `for_whom` is all the authority there is --
    /// and it must not resolve through the poster to Yuki's `Owner`.
    #[test]
    fn a_released_row_j1_gave_itself_for_mia_runs_as_mias() {
        let j1 = key("yuki", "j1");
        let r = row(person("mia"), &j1);
        assert_eq!(authority_for(&None, &r, &j1, &reg()), other("mia"));
    }

    /// **m3 claiming Yuki's row while answering Mia works it as Yuki's**, not
    /// as Mia's `Owner`; a call hands `Owner` down the same way.
    #[test]
    fn yukis_row_taken_by_m3_while_answering_mia_runs_as_yukis() {
        let m3 = key("mia", "m3");
        let r = row(person("yuki"), &m3);
        assert_eq!(
            authority_for(&Some(Requester::Owner), &r, &m3, &reg()),
            other("yuki")
        );
    }

    /// **The doer's own person's row**: `Owner` read from the row, and the
    /// answering turn's authority when it has less.
    #[test]
    fn a_row_for_the_doers_own_person_keeps_the_lesser() {
        let j1 = key("yuki", "j1");
        let r = row(person("yuki"), &j1);
        assert_eq!(authority_for(&None, &r, &j1, &reg()), Requester::Owner);
        let stranger = Requester::Other {
            address: "eve@x".into(),
            party: None,
        };
        assert_eq!(
            authority_for(&Some(stranger.clone()), &r, &j1, &reg()),
            stranger
        );
    }

    /// A stranger's row and the harness's are theirs, not the owner's.
    #[test]
    fn a_strangers_or_the_harnesss_row_is_not_the_owners() {
        let j1 = key("yuki", "j1");
        let s = authority_for(
            &Some(Requester::Owner),
            &row(Some(ForWhom::Stranger { visitor: None }), &j1),
            &j1,
            &reg(),
        );
        assert!(matches!(s, Requester::Other { party: None, .. }), "{s:?}");
        assert_eq!(
            authority_for(
                &Some(Requester::Owner),
                &row(Some(ForWhom::System), &j1),
                &j1,
                &reg()
            ),
            Requester::System
        );
    }

    /// **A work turn is told whose request it is**, and only when that is
    /// not its own person's.
    #[test]
    fn a_work_turn_is_told_whom_it_works_for() {
        let j2 = key("yuki", "j2");
        let told = doing_it_for(&row(person("mia"), &j2), &reg());
        assert!(told.contains("You are doing this for Mia"), "{told}");
        assert_eq!(doing_it_for(&row(person("yuki"), &j2), &reg()), "");
        assert_eq!(
            doing_it_for(&row(None, &j2), &reg()),
            "",
            "a row from before"
        );
    }

    /// **A visitor's row goes to envoys or to people** (#971 PR 4b): the
    /// Board's reassign asks this, and the work turn hands back what got past
    /// it. Any stranger's row, named or not.
    #[test]
    fn a_visitors_row_isnt_handed_to_an_ordinary_agent() {
        let mut r = reg();
        for i in r.instances.iter_mut().filter(|i| i.agent.0 == "j2") {
            i.kind = vilago_core::AgentKind::Envoy;
        }
        let ann = Some(ForWhom::Stranger {
            visitor: Some(vilago_core::AskedBy {
                key: "AAAA1111".into(),
                name: "Ann".into(),
            }),
        });
        let theirs = row(ann, &key("yuki", "j2"));
        let to = |a: &str| Party::Agent {
            instance: key("yuki", a),
        };
        assert!(
            only_envoys_refuse(&theirs, &to("j1"), &r).is_some_and(|w| w.contains("Only envoys")),
            "j1 isn't an envoy"
        );
        assert_eq!(only_envoys_refuse(&theirs, &to("j2"), &r), None);
        let yuki = Party::Human {
            human: HumanId("yuki".into()),
        };
        assert_eq!(only_envoys_refuse(&theirs, &yuki, &r), None);
        let yukis = row(person("yuki"), &key("yuki", "j2"));
        assert_eq!(only_envoys_refuse(&yukis, &to("j1"), &r), None);
        let anyones = row(
            Some(ForWhom::Stranger { visitor: None }),
            &key("yuki", "j2"),
        );
        assert!(only_envoys_refuse(&anyones, &to("j1"), &r).is_some());
    }

    /// **And a visitor's** (#971 PR 4b): by the name they gave, marked as a
    /// visitor's, so an envoy working it knows whose it is.
    #[test]
    fn a_work_turn_for_a_visitor_is_told_who_asked() {
        let e1 = key("yuki", "e1");
        let ann = ForWhom::Stranger {
            visitor: Some(vilago_core::AskedBy {
                key: "AAAA1111".into(),
                name: "Ann".into(),
            }),
        };
        let told = doing_it_for(&row(Some(ann), &e1), &reg());
        assert!(
            told.contains("You are doing this for Ann (visitor)"),
            "{told:?}"
        );
        assert_eq!(
            doing_it_for(&row(Some(ForWhom::Stranger { visitor: None }), &e1), &reg()),
            ""
        );
    }
}

/// Which agents the sweep considers busy — #61.
#[cfg(test)]
mod work_this_process_still_owes {
    use super::*;
    use vilago_core::test_support::scratch;

    /// **What a queued row tells the room** (#838, #963): how many wait,
    /// the running row by its title, and roughly how long it has run.
    #[test]
    fn the_waits_line_names_the_running_row_by_title() {
        let secs = std::time::Duration::from_secs;
        assert_eq!(
            waits_text(1, Some("build the market"), secs(42 * 60 + 5)),
            "⏸️ 1 task waits for \"build the market\", which I started 42 minutes ago. \
             I'll start it when it's done."
        );
        assert_eq!(
            waits_text(2, Some("build the market"), secs(61)),
            "⏸️ 2 tasks wait for \"build the market\", which I started a minute ago. \
             I'll start them when it's done."
        );
        assert!(waits_text(1, Some("x"), secs(59)).contains("under a minute ago"));
        assert!(
            !waits_text(2, Some("x"), secs(61)).contains('#'),
            "no row numbers"
        );
    }

    /// Review Focus 5: a running row that can't be found is "another task"
    /// (#1022): nothing says it is this room's to name. Nor one in a store
    /// that can't be read (#1070 PR 2b: no number for people).
    #[test]
    fn the_waits_line_says_another_task_without_quotes() {
        let secs = std::time::Duration::from_secs;
        let unreadable = scratch("waits-unquoted").join("a-file");
        std::fs::write(&unreadable, "not a home").unwrap();
        let line = waits_text(
            1,
            running_title(
                &unreadable,
                &vilago_core::TaskId("t9".into()),
                &vilago_core::ConvId("here".into()),
                &vilago_core::Humans::default(),
            )
            .as_deref(),
            secs(61),
        );
        assert!(line.contains("for another task, which"), "{line}");
    }

    #[test]
    fn the_waits_line_falls_back_to_another_task() {
        let unreadable = scratch("waits-unreadable").join("a-file");
        std::fs::write(&unreadable, "not a home").unwrap();
        assert_eq!(
            running_title(
                &unreadable,
                &vilago_core::TaskId("t9".into()),
                &vilago_core::ConvId("here".into()),
                &vilago_core::Humans::default(),
            ),
            None
        );
        assert_eq!(
            running_title(
                &scratch("waits-fallback"),
                &vilago_core::TaskId("t9".into()),
                &vilago_core::ConvId("here".into()),
                &vilago_core::Humans::default(),
            ),
            None
        );
    }

    /// **The waits line names another room's row as "another task"** (#1022):
    /// it is posted in the room that waits, and a title from elsewhere is
    /// that room's business, not this one's.
    #[test]
    fn the_waits_line_names_another_rooms_row_as_another_task() {
        let home = scratch("waits-elsewhere");
        let names = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .build();
        let t = vilago_core::Tasks::open(&home).unwrap();
        let here = vilago_core::ConvId("here".into());
        let there = vilago_core::ConvId("there".into());
        let j1 = vilago_core::Party::Agent {
            instance: vilago_core::InstanceKey::new("yuki", "j1"),
        };
        let raise = |conv: &vilago_core::ConvId, title: &str| {
            t.create_checked(
                vilago_core::NewRow {
                    conv: conv.clone(),
                    by: Some(j1.clone()),
                    verb: vilago_core::Verb::Do,
                    pointer: vilago_core::Pointer::new(title).unwrap(),
                    to: j1.clone(),
                    title: Some(title.into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap()
            .id
        };
        let mine = raise(&here, "draw the lantern");
        let theirs = raise(&there, "plan the surprise party");
        assert_eq!(
            running_title(&home, &mine, &here, &names).as_deref(),
            Some("draw the lantern")
        );
        assert_eq!(running_title(&home, &theirs, &here, &names), None);
        // **In a person's own one-to-one, its own row is named** (#1022): the
        // room there is the person's, who may see it.
        let seat = names
            .seat_of(&vilago_core::InstanceKey::new("yuki", "j1"))
            .unwrap();
        let own = raise(&seat, "renew the passport");
        assert_eq!(
            running_title(&home, &own, &seat, &names).as_deref(),
            Some("renew the passport")
        );
    }

    /// **How a row ended, in its person's one-to-one** (#925, #963): marker,
    /// who, what happened, the title and the note -- and no number, which
    /// people don't see (#1070 PR 2b).
    #[test]
    fn a_result_line_says_who_and_what_and_no_number() {
        use vilago_core::TaskAct;
        let closed = TaskAct::Closed {
            note: None,
            files: Vec::new(),
            decided: false,
            links: Vec::new(),
        };
        let failed = TaskAct::Failed {
            note: None,
            files: Vec::new(),
        };
        let declined = TaskAct::Declined {
            note: None,
            files: Vec::new(),
            dropped: false,
        };
        assert_eq!(
            result_line(Some("Tri - j3"), &closed, "find the link", "it's at /x").unwrap(),
            "✅ Tri - j3 finished \"find the link\": it's at /x"
        );
        assert_eq!(
            result_line(Some("j1"), &failed, "book the room", "full").unwrap(),
            "❌ j1 couldn't finish \"book the room\": full"
        );
        assert_eq!(
            result_line(Some("j1"), &declined, "book the room", "not mine").unwrap(),
            "↩️ j1 handed back \"book the room\": not mine"
        );
        assert!(result_line(Some("j1"), &TaskAct::Claimed, "x", "y").is_none());
        // **In its own one-to-one, unnamed** (#1068).
        assert_eq!(
            result_line(None, &closed, "find the link", "it's at /x").unwrap(),
            "✅ Finished \"find the link\": it's at /x"
        );
        assert_eq!(
            result_line(None, &failed, "book the room", "full").unwrap(),
            "❌ Couldn't finish \"book the room\": full"
        );
        assert_eq!(
            result_line(None, &declined, "book the room", "not mine").unwrap(),
            "↩️ Handed back \"book the room\": not mine"
        );
    }

    /// **Under its row's own line, a result is its summary alone** (#1495;
    /// Yuki, 2026-11-08): no marker and no title, which the line has, and no
    /// details, which the notes keep. A wait is its whole question.
    #[test]
    fn under_its_line_a_result_is_its_summary_alone() {
        use vilago_core::TaskAct;
        let closed = TaskAct::Closed {
            note: None,
            files: Vec::new(),
            decided: false,
            links: Vec::new(),
        };
        let failed = TaskAct::Failed {
            note: None,
            files: Vec::new(),
        };
        let declined = TaskAct::Declined {
            note: None,
            files: Vec::new(),
            dropped: false,
        };
        let note = "Fixed it in PR #12, and j2 has the review.\n\nThe cause was the cron \
                    parser. Tests: 14 new, all pass.";
        for act in [&closed, &failed, &declined] {
            assert_eq!(
                said_under_its_line(act, note).unwrap(),
                "Fixed it in PR #12, and j2 has the review."
            );
        }
        let waits = TaskAct::Waiting {
            on: vilago_core::HumanId("yuki".into()),
            what: "x".into(),
            since: 0,
        };
        assert_eq!(
            said_under_its_line(&waits, "Which domain?\n\nplaypbsf.org or a new one.").unwrap(),
            "Which domain?\n\nplaypbsf.org or a new one.",
            "the question they answer, whole"
        );
        assert!(said_under_its_line(&TaskAct::Claimed, note).is_none());
    }

    /// **A note's summary is its first paragraph** (#1495), never cut inside
    /// one -- a clipped link is a broken one (#963) -- and the whole note
    /// when that paragraph only leads into the next.
    #[test]
    fn a_notes_summary_is_its_first_paragraph() {
        assert_eq!(
            summary_of("Done. It's at https://x.example/a.b"),
            "Done. It's at https://x.example/a.b"
        );
        assert_eq!(summary_of("  One.\nTwo.\n\nThree.  "), "One.\nTwo.");
        assert_eq!(
            summary_of("One.\n   \nTwo."),
            "One.",
            "a blank line with spaces in it"
        );
        assert_eq!(summary_of("One.\r\n\r\nTwo."), "One.");
        assert_eq!(
            summary_of("Two things:\n\n- a\n- b"),
            "Two things:\n\n- a\n- b",
            "an opener alone says nothing"
        );
    }

    /// **A wait asks its person in their one-to-one** (#1337), as a result
    /// is said there: what it needs, under the row's title; named when
    /// another agent waits.
    #[test]
    fn a_wait_is_asked_as_a_result_is_said() {
        let waits = vilago_core::TaskAct::Waiting {
            on: vilago_core::HumanId("yuki".into()),
            what: "x".into(),
            since: 0,
        };
        assert_eq!(
            result_line(None, &waits, "update the email", "the new wording").unwrap(),
            "💬 Waiting for your reply on \"update the email\": the new wording"
        );
        assert_eq!(
            result_line(
                Some("Tri - j3"),
                &waits,
                "update the email",
                "the new wording"
            )
            .unwrap(),
            "💬 Tri - j3 is waiting for your reply on \"update the email\": the new wording"
        );
    }

    /// **The whole note is said** (#925, Yuki on #963's review): a sign-in
    /// link is often 250-400 characters, and a clipped one is a broken link
    /// in the very message that exists to deliver it. A note is at most
    /// `NOTE_MAX` (500) characters, and its line breaks are its own.
    #[test]
    fn a_result_line_says_the_whole_note_and_a_long_link_arrives_whole() {
        use vilago_core::TaskAct;
        let closed = TaskAct::Closed {
            note: None,
            files: Vec::new(),
            decided: false,
            links: Vec::new(),
        };
        let link = format!(
            "https://accounts.spotify.com/authorize?client_id={}&state={}",
            "c".repeat(150),
            "s".repeat(150)
        );
        let note = format!("Sign in here:\n{link}");
        let line = result_line(Some("j1"), &closed, "the sign-in", &note).unwrap();
        assert_eq!(
            line,
            format!("✅ j1 finished \"the sign-in\": {note}"),
            "the note whole, its line break kept"
        );
        assert!(!line.contains('…'), "{line}");
    }

    /// **A row is handed to an agent once while it has a turn on it** (#851):
    /// a repeat of the same wake is refused, and so is a wake that only shows
    /// the agent's own claim. Somebody else moving the row since is news and
    /// gets through, a sweep's deliberate hand-back always does, and once
    /// every turn has ended the row is free again.
    #[test]
    fn a_repeat_is_refused_and_news_or_an_ended_turn_is_not() {
        use vilago_core::Party;
        let home = scratch("row-turns");
        let j1 = InstanceKey::new("yuki", "j1");
        let me = Party::Agent {
            instance: j1.clone(),
        };
        let yuki = Party::Human {
            human: vilago_core::HumanId("yuki".into()),
        };
        let room = ConvId("roomA".into());
        let tasks = vilago_core::Tasks::open(&home).unwrap();
        let id = tasks
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(yuki.clone()),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("docs/a.md").unwrap(),
                to: me.clone(),
                ..Default::default()
            })
            .unwrap()
            .id;
        let take = |again| {
            take_row_turn(
                &home,
                &j1,
                &id,
                tasks.tip().unwrap(),
                || tasks.all().unwrap(),
                again,
            )
        };

        let first = take(Again::IfNew).expect("the first hand-out");
        assert!(take(Again::IfNew).is_none(), "the same wake again");
        tasks
            .append(&id, &room, Some(me.clone()), vilago_core::TaskAct::Claimed)
            .unwrap();
        assert!(take(Again::IfNew).is_none(), "the agent's own claim");
        let sweep = take(Again::Always).expect("a sweep hands it back on purpose");
        tasks
            .append(
                &id,
                &room,
                Some(yuki.clone()),
                vilago_core::TaskAct::reassigned(me.clone()),
            )
            .unwrap();
        let news = take(Again::IfNew).expect("somebody else moved it since");
        assert!(take(Again::IfNew).is_none(), "and that news only once");

        drop((first, sweep, news));
        assert!(
            row_turns(&home)
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .keys()
                .all(|(h, _, _)| *h != home),
            "every turn was given back"
        );
        assert!(take(Again::IfNew).is_some(), "a wake after the turns ended");
    }

    /// **Two outstanding batches for one agent, and the first to finish must
    /// not clear the second's mark.** A set would; a count does not. Both are
    /// reachable at once — a handoff and a restart resume can queue for the
    /// same agent before its lane takes either.
    #[test]
    fn an_agent_is_busy_until_every_batch_it_was_given_is_done() {
        let home = scratch("owed-batches");
        let j1 = InstanceKey::new("yuki", "j1");
        assert!(!OwedWork::busy(&home).contains(&j1), "nothing owed yet");

        let first = OwedWork::on(&home, &j1);
        let second = OwedWork::on(&home, &j1);
        assert!(OwedWork::busy(&home).contains(&j1));

        drop(first);
        assert!(
            OwedWork::busy(&home).contains(&j1),
            "one batch finishing does not make the agent idle"
        );

        drop(second);
        assert!(
            !OwedWork::busy(&home).contains(&j1),
            "and the last one does"
        );
    }

    /// One agent's work says nothing about another's, and one home's j1
    /// says nothing about another home's (#683).
    #[test]
    fn work_owed_to_one_agent_does_not_cover_another() {
        let (home, other) = (scratch("owed-one"), scratch("owed-one-other"));
        let j1 = InstanceKey::new("yuki", "j1");
        let j2 = InstanceKey::new("yuki", "j2");
        let held = OwedWork::on(&home, &j1);
        let busy = OwedWork::busy(&home);
        assert!(busy.contains(&j1));
        assert!(!busy.contains(&j2));
        assert!(
            !OwedWork::busy(&other).contains(&j1),
            "another home's j1 is not busy"
        );
        drop(held);
    }

    /// **A row reported, recovered, and stranded again is reported again.**
    ///
    /// The set exists so one stranding is one notice, not one notice per
    /// sweep. Keyed on the id with nothing ever removed, it would also swallow
    /// the SECOND stranding of a row somebody reopened — which is exactly what
    /// the notice asks them to do. Raised in review of #219.
    #[test]
    fn a_row_that_recovers_can_be_reported_again() {
        let id = (scratch("reported-again"), "t1".to_string());
        let said = already_reported(&id.0);

        let first = said
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone());
        assert!(first, "the first stranding is new");
        assert!(
            !said
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id.clone()),
            "and the next sweep says nothing while it is still stranded"
        );

        // The sweep finds it no longer stranded — reopened, closed, or picked
        // up — and forgets it.
        said.lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|s| *s != id);

        assert!(
            said.lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id.clone()),
            "stranding again is a new stranding and gets its own notice"
        );
        said.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    }

    /// **Owed before the batch's task is spawned** (#618), so a sweep between
    /// the hand-over and the task's first step sees the agent busy. On a
    /// one-thread runtime nothing spawned runs until the test yields, which it
    /// never does here, so this reads the state that window would show.
    #[tokio::test(flavor = "current_thread")]
    async fn work_is_owed_before_its_task_has_run() {
        let home = scratch("vilagoowedfirst");
        let j1 = InstanceKey::new("owed-test4", "j1");
        let id = vilago_core::Tasks::open(&home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: ConvId("roomA".into()),
                by: Some(vilago_core::Party::Human {
                    human: vilago_core::HumanId("owed-test4".into()),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("docs/a.md").unwrap(),
                to: vilago_core::Party::Agent {
                    instance: j1.clone(),
                },
                ..Default::default()
            })
            .unwrap()
            .id;
        work_each_room(
            Work {
                handed_on: true,
                home: home.clone(),
                accounts: AccountMap::new(),
                st: std::sync::Arc::new(State::default()),
                key: j1.clone(),
                requester: None,
                unattended: false,
            },
            vec![id],
            Again::Always,
        );
        assert!(OwedWork::busy(&home).contains(&j1));
    }

    /// **The mark is released even when the work panics.** RAII rather than a
    /// matching decrement, for the reason `InFlight` gives: a turn that failed
    /// to clear its mark would take the agent out of the sweep's reach until
    /// the harness restarted — and here that would mean a stranded row never
    /// being reported at all, which is the defect this exists to catch.
    #[test]
    fn a_panic_inside_the_work_still_releases_the_mark() {
        let home = scratch("owed-panic");
        let j1 = InstanceKey::new("yuki", "j1");
        let caught = std::panic::catch_unwind(|| {
            let _owed = OwedWork::on(&home, &j1);
            panic!("the turn died");
        });
        assert!(caught.is_err(), "the panic was raised");
        assert!(
            !OwedWork::busy(&home).contains(&j1),
            "and the mark went with the guard"
        );
    }
}

#[cfg(test)]
mod sessions_in_use {
    use super::{live_sessions, SessionInUse};

    fn home() -> std::path::PathBuf {
        vilago_core::test_support::scratch_root().join("sessions-in-use")
    }

    fn count(k: &str) -> usize {
        live_sessions(&home()).holders(&(home(), k.to_string()))
    }

    /// Keyed with this process's id because the map is process-wide and the
    /// suite runs in parallel: this asserts only about its own entries.
    fn key(tag: &str) -> String {
        format!("room1|yuki/j1-{}-{tag}", std::process::id())
    }

    /// **A second turn on one session fails a test** (#2256 PR 1, D4):
    /// the #239 case, which no test may pass with. In production it is
    /// still a line in the log.
    #[test]
    #[should_panic(expected = "turns are running on session")]
    fn a_second_turn_on_one_session_fails_a_test() {
        let k = key("two");
        let _a = SessionInUse::mark(&home(), &k);
        let _b = SessionInUse::mark(&home(), &k);
    }

    /// **And from a turn's own task** (j2's review of #2271, 1): a turn runs
    /// spawned, inside `recording_a_panic`, which catches the panic. The
    /// test's wait for its work says it, so the test still fails.
    #[tokio::test]
    #[should_panic(expected = "one of their conversations will be dropped (#239)")]
    async fn a_second_turn_on_one_session_in_a_spawned_turn_fails_its_test() {
        let home = vilago_core::test_support::scratch("sessions-in-a-turn");
        let k = key("spawned");
        let _first = SessionInUse::mark(&home, &k);
        let h = home.clone();
        tokio::spawn(async move {
            let who = vilago_core::InstanceKey::new("yuki", "j1");
            crate::serve::recording_a_panic(&h, None, &who, async {
                let _second = SessionInUse::mark(&h, &k);
            })
            .await;
        })
        .await
        .expect("its panic was caught where it happened");
        crate::work::until_no_work_is_owed(&home).await;
    }

    /// One turn on a session is counted, and the count comes back down to
    /// nothing, not to a stuck one.
    #[test]
    fn a_turn_on_a_session_is_counted_and_let_go() {
        let k = key("one");
        assert_eq!(count(&k), 0, "nothing before");
        let a = SessionInUse::mark(&home(), &k);
        assert_eq!(count(&k), 1);
        drop(a);
        assert_eq!(count(&k), 0);
    }

    /// **The mark is removed, not left behind.** A spawned turn returns early
    /// from several places; a leaked mark would report every later turn on that
    /// session as a clash, which is the way a detector stops being read.
    #[test]
    fn the_key_is_gone_entirely_once_the_last_turn_ends() {
        let k = key("gone");
        {
            let _m = SessionInUse::mark(&home(), &k);
        }
        assert!(
            !live_sessions(&home()).keys().contains(&(home(), k)),
            "the entry was removed, not left at zero"
        );
    }

    /// **The same session key in two homes is two sessions** (#683): a
    /// one-to-one's key is made of its addresses, the same in every install.
    #[test]
    fn the_same_session_key_in_two_homes_is_two_sessions() {
        let other = vilago_core::test_support::scratch_root().join("sessions-in-use-other");
        let k = key("homes");
        let _here = SessionInUse::mark(&home(), &k);
        let _there = SessionInUse::mark(&other, &k);
        assert_eq!(
            count(&k),
            1,
            "another home's turn was counted on this home's session"
        );
    }

    /// Two different sessions do not count against each other -- an answer turn
    /// in one room is not a clash with a work turn in another.
    #[test]
    fn different_sessions_are_counted_apart() {
        let (a, b) = (key("apart-a"), key("apart-b"));
        let _x = SessionInUse::mark(&home(), &a);
        let _y = SessionInUse::mark(&home(), &b);
        assert_eq!(count(&a), 1);
        assert_eq!(count(&b), 1);
    }
}

/// **A row whose work turn asked for a tool waits for it, and comes back**
/// (#346).
#[cfg(test)]
mod waiting_on_an_install {
    use super::*;

    fn scratch() -> std::path::PathBuf {
        vilago_core::test_support::scratch("vilago-install-wait")
    }

    fn room() -> ConvId {
        ConvId("room1".into())
    }

    fn j1() -> InstanceKey {
        InstanceKey::new("yuki", "j1")
    }

    /// A row j1 claimed: its work turn started, as the one that ran `go`.
    fn a_claimed_row(home: &Path) -> vilago_core::TaskId {
        let tasks = vilago_core::Tasks::open(home).unwrap();
        let id = tasks
            .create(vilago_core::NewRow {
                conv: room(),
                by: Some(vilago_core::Party::Human {
                    human: vilago_core::HumanId("yuki".into()),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("src/fib.go").unwrap(),
                to: vilago_core::Party::Agent { instance: j1() },
                ..Default::default()
            })
            .unwrap()
            .id;
        tasks
            .append(
                &id,
                &room(),
                Some(vilago_core::Party::Agent { instance: j1() }),
                vilago_core::TaskAct::Claimed,
            )
            .unwrap();
        id
    }

    /// The question j1's turn asked, naming the row.
    fn asked_for_go(home: &Path, row: &vilago_core::TaskId) -> u64 {
        let s = vilago_core::Installs::open(home).unwrap();
        let p = s
            .propose_for(
                &vilago_core::HumanId("yuki".into()),
                &j1().agent,
                &room(),
                &vilago_core::TurnId::message("m"),
                "go",
                "1.27.1",
                "core:go",
                Some(row),
            )
            .unwrap();
        s.asked(p.seq, 7).unwrap();
        p.seq
    }

    fn answered(home: &Path, proposal: u64, yes: bool) {
        let s = vilago_core::Installs::open(home).unwrap();
        if let Some(req) = s
            .answer(proposal, &vilago_core::HumanId("yuki".into()), yes)
            .unwrap()
        {
            s.installed_ok(req.request, "go", "1.27.1").unwrap();
        }
    }

    /// What the room's record says was handed out again.
    fn handed_back(home: &Path, row: &vilago_core::TaskId) -> bool {
        Timeline::open(home, &room())
            .unwrap()
            .read_all()
            .unwrap()
            .iter()
            .any(|e| {
                matches!(&e.kind, EventKind::Decision { what, .. }
                    if *what == format!("{} is being worked again", row.0))
            })
    }

    fn state_of(home: &Path, row: &vilago_core::TaskId) -> vilago_core::Row {
        vilago_core::Tasks::open(home)
            .unwrap()
            .row(row)
            .unwrap()
            .unwrap()
    }

    #[test]
    fn the_filter_keeps_every_row_but_the_waiting_ones() {
        let home = scratch();
        let waiting = a_claimed_row(&home);
        let other = a_claimed_row(&home);
        asked_for_go(&home, &waiting);
        assert_eq!(
            not_waiting_on_an_install(&home, vec![waiting.clone(), other.clone()]).unwrap(),
            vec![other]
        );
    }

    /// **Boot recovery leaves a waiting row alone**; the same row with no
    /// question out is handed back as dropped by a restart -- the control
    /// that shows the check could fail.
    #[tokio::test]
    async fn boot_recovery_does_not_hand_out_a_row_waiting_on_an_install() {
        let home = scratch();
        let row = a_claimed_row(&home);
        asked_for_go(&home, &row);
        recover_dropped_work(vilago_home::here::Here::new(
            &home,
            &AccountMap::new(),
            &State::default(),
        ))
        .await
        .unwrap();
        assert!(!handed_back(&home, &row), "a waiting row was handed out");

        let home = scratch();
        let row = a_claimed_row(&home);
        recover_dropped_work(vilago_home::here::Here::new(
            &home,
            &AccountMap::new(),
            &State::default(),
        ))
        .await
        .unwrap();
        assert!(handed_back(&home, &row), "the positive control");
    }

    /// **A row that keeps ending the process is failed at its third restart**
    /// (#1530, B5), through boot's own recovery: each boot marks the row it
    /// hands back, and the third finds it in flight with two marks. Here no
    /// turn runs, as none would finish if each one ended the process. Its
    /// agent's own claims, however many, count for nothing.
    #[tokio::test]
    async fn a_row_interrupted_three_times_through_recovery_is_failed() {
        let within = std::time::Duration::from_secs(60);
        for own_claims in [0, 3] {
            let home = scratch();
            let row = a_claimed_row(&home);
            let tasks = vilago_core::Tasks::open(&home).unwrap();
            for _ in 0..own_claims {
                tasks
                    .append(
                        &row,
                        &room(),
                        Some(vilago_core::Party::Agent { instance: j1() }),
                        vilago_core::TaskAct::Claimed,
                    )
                    .unwrap();
            }
            for boot in 1..=vilago_core::INTERRUPTIONS_BEFORE_GIVING_UP {
                tokio::time::timeout(
                    within,
                    recover_dropped_work(vilago_home::here::Here::new(
                        &home,
                        &AccountMap::new(),
                        &State::default(),
                    )),
                )
                .await
                .expect("boot's recovery took too long")
                .unwrap();
                let r = state_of(&home, &row);
                let at = format!("boot {boot}, {own_claims} claims of its own");
                if boot < vilago_core::INTERRUPTIONS_BEFORE_GIVING_UP {
                    assert_eq!(
                        r.state,
                        vilago_core::State::Claimed,
                        "{at}: {:?}",
                        r.outcome_note
                    );
                } else {
                    assert_eq!(r.state, vilago_core::State::Failed, "{at}");
                    let note = r.outcome_note.unwrap_or_default();
                    assert!(note.contains("Interrupted 3 times"), "{at}: {note}");
                }
            }
            let marks = tasks
                .all()
                .unwrap()
                .iter()
                .filter(|t| t.id == row && vilago_core::resumed(t))
                .count();
            assert_eq!(marks, 2, "one mark for each boot that handed it back");
        }
    }

    /// **Installed: the row comes back**, once, through `hand_out`.
    #[tokio::test]
    async fn an_install_that_lands_hands_the_row_back_once() {
        let home = scratch();
        let row = a_claimed_row(&home);
        let p = asked_for_go(&home, &row);
        settle_rows_waiting_on_installs(vilago_home::here::Here::new(
            &home,
            &AccountMap::new(),
            &State::default(),
        ))
        .unwrap();
        assert!(!handed_back(&home, &row), "nothing settled yet");

        answered(&home, p, true);
        settle_rows_waiting_on_installs(vilago_home::here::Here::new(
            &home,
            &AccountMap::new(),
            &State::default(),
        ))
        .unwrap();
        assert!(handed_back(&home, &row));
        assert_eq!(state_of(&home, &row).state, vilago_core::State::Claimed);
        let installs = vilago_core::Installs::open(&home).unwrap();
        assert!(installs.settled_rows().unwrap().is_empty(), "dealt with");
        assert!(installs.waiting_rows().unwrap().is_empty());
    }

    /// **An install asked from a turn with no row gives its agent one**
    /// (#2058), in the chat it asked from, to carry on, handed it at once;
    /// once, across a restart; and one that landed over an hour ago, or a no,
    /// starts nothing.
    #[tokio::test]
    async fn an_install_asked_with_no_row_gives_its_agent_one_to_carry_on_once() {
        let home = vilago_core::test_support::scratch("vilago-install-no-row");
        let ask = |tool: &str| {
            let s = vilago_core::Installs::open(&home).unwrap();
            let p = s
                .propose_for(
                    &vilago_core::HumanId("yuki".into()),
                    &j1().agent,
                    &room(),
                    &vilago_core::TurnId::message("m"),
                    tool,
                    "1.0",
                    &format!("core:{tool}"),
                    None,
                )
                .unwrap();
            s.asked(p.seq, 7).unwrap();
            p.seq
        };
        let settle = || {
            settle_rows_waiting_on_installs(vilago_home::here::Here::new(
                &home,
                &AccountMap::new(),
                &State::default(),
            ))
            .unwrap()
        };
        let mine = |home: &Path| -> Vec<vilago_core::Row> {
            vilago_core::Tasks::open(home)
                .unwrap()
                .sweep(vilago_core::Sweep::Tick)
                .unwrap()
                .rows
                .into_iter()
                .filter(|r| r.addressee == vilago_core::Party::Agent { instance: j1() })
                .collect()
        };
        let go = ask("go");
        settle();
        assert!(mine(&home).is_empty(), "nothing landed yet");
        answered(&home, go, true);
        settle();
        let rows = mine(&home);
        assert_eq!(rows.len(), 1, "{rows:?}");
        let r = &rows[0];
        assert_eq!(
            r.title.as_deref(),
            Some("Carry on with go: it is installed")
        );
        assert_eq!(r.origin, room());
        assert_eq!(
            r.poster,
            Some(vilago_core::Party::Agent { instance: j1() }),
            "its own"
        );
        let note = r.ask_note.clone().unwrap_or_default();
        assert!(
            note.contains("installed go 1.27.1") && note.contains("carry on with what"),
            "{note}"
        );
        assert!(handed_back(&home, &r.id), "handed to it at once");
        // A restart's next tick: the store says it was carried on from.
        settle();
        assert_eq!(mine(&home).len(), 1, "once");
        // **A no starts nothing; nor does one that landed over an hour ago.**
        let no = ask("rg");
        answered(&home, no, false);
        let old = ask("jq");
        let s = vilago_core::Installs::open(&home).unwrap();
        let req = s
            .answer(old, &vilago_core::HumanId("yuki".into()), true)
            .unwrap()
            .unwrap();
        s.installed_ok(req.request, "jq", "1.0").unwrap();
        let landed = s
            .landed_unrowed(vilago_core::now() + 1)
            .unwrap()
            .into_iter()
            .map(|l| l.tool)
            .collect::<Vec<_>>();
        assert!(landed.is_empty(), "landed before `since`: {landed:?}");
        settle();
        assert_eq!(mine(&home).len(), 2, "jq landed just now; rg's no is none");
        assert!(
            mine(&home)
                .iter()
                .all(|r| r.title.as_deref() != Some("Carry on with rg: it is installed")),
            "a no"
        );
    }

    /// **A no fails the row with the reason**, which tells its poster; and a
    /// second tick does not fail it again.
    #[tokio::test]
    async fn a_no_fails_the_row_with_the_reason_once() {
        let home = scratch();
        let row = a_claimed_row(&home);
        let p = asked_for_go(&home, &row);
        answered(&home, p, false);
        settle_rows_waiting_on_installs(vilago_home::here::Here::new(
            &home,
            &AccountMap::new(),
            &State::default(),
        ))
        .unwrap();
        settle_rows_waiting_on_installs(vilago_home::here::Here::new(
            &home,
            &AccountMap::new(),
            &State::default(),
        ))
        .unwrap();
        let r = state_of(&home, &row);
        assert_eq!(r.state, vilago_core::State::Failed);
        assert_eq!(
            r.outcome_note.as_deref(),
            Some("go was not installed: yuki said no.")
        );
        assert!(!handed_back(&home, &row));
        let failed = vilago_core::Tasks::open(&home)
            .unwrap()
            .all()
            .unwrap()
            .iter()
            .filter(|t| t.id == row && matches!(t.act, vilago_core::TaskAct::Failed { .. }))
            .count();
        assert_eq!(failed, 1, "failed once, not once per tick");
    }

    /// A row somebody already finished is left as it is, whatever the
    /// install did.
    #[tokio::test]
    async fn a_row_already_finished_is_left_alone() {
        let home = scratch();
        let row = a_claimed_row(&home);
        let p = asked_for_go(&home, &row);
        vilago_core::Tasks::open(&home)
            .unwrap()
            .append(
                &row,
                &room(),
                Some(vilago_core::Party::Agent { instance: j1() }),
                vilago_core::TaskAct::Closed {
                    decided: false,
                    note: Some("done another way".into()),
                    files: Vec::new(),
                    links: Vec::new(),
                },
            )
            .unwrap();
        answered(&home, p, false);
        settle_rows_waiting_on_installs(vilago_home::here::Here::new(
            &home,
            &AccountMap::new(),
            &State::default(),
        ))
        .unwrap();
        let r = state_of(&home, &row);
        assert_eq!(r.state, vilago_core::State::Closed);
        assert_eq!(r.outcome_note.as_deref(), Some("done another way"));
    }

    /// **A row a work turn left waiting on an ask to add a login is said so
    /// on its seat** (#1275's review, N1), as one waiting on an install is,
    /// not as a row left where it was.
    #[test]
    fn a_row_left_waiting_on_a_login_ask_is_said_so() {
        let home = vilago_core::test_support::scratch("work-left-open-login");
        crate::site_login::stand_ins(&home)
            .here
            .lock()
            .unwrap()
            .insert(home.clone());
        let key = InstanceKey::new("yuki", "j1");
        let id = vilago_core::TaskId("t7".into());
        let what = |k: EventKind| match k {
            EventKind::Decision { what, .. } => what,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            what(left_open(&home, &key, &id, None)),
            format!("{key} left t7 where it was")
        );
        crate::site_asks::ask(
            &home,
            &key.human,
            "j1",
            &vilago_core::ConvId("room".into()),
            Some("t7"),
            "web.gc.com",
        )
        .unwrap();
        assert_eq!(
            what(left_open(&home, &key, &id, None)),
            format!("{key} is waiting on its person to add a website login for t7")
        );
    }

    /// **A row its own `wait` touched isn't started by a turn that ends after
    /// it** (deploy's review of #1342, H1): an answering turn's `start_work`
    /// takes the agent's open rows any move touched since its walk began, and
    /// a wait is one; so is the provider's hold handing back what it kept.
    /// Only the reply hands it back. A row its agent claimed again still is
    /// taken, as before; a note no longer touches one (#1798).
    #[tokio::test]
    async fn a_waiting_row_is_not_started_again_without_its_reply() {
        let home = vilago_core::test_support::scratch("work-wait-not-taken");
        let key = InstanceKey::new("yuki", "j1");
        let j1 = vilago_core::Party::Agent {
            instance: key.clone(),
        };
        let dm = ConvId::direct("j1@x", "yuki@x");
        let tasks = vilago_core::Tasks::open(&home).unwrap();
        let claimed = |title: &str| {
            let id = tasks
                .create_checked(
                    vilago_core::NewRow {
                        conv: dm.clone(),
                        by: Some(j1.clone()),
                        verb: vilago_core::Verb::Do,
                        pointer: vilago_core::Pointer::new(title).unwrap(),
                        to: j1.clone(),
                        title: Some(title.into()),
                        for_whom: Some(vilago_core::ForWhom::Person {
                            human: key.human.clone(),
                            unattended: false,
                            call_when_done: false,
                        }),
                        ..Default::default()
                    },
                    |_| Ok(()),
                )
                .unwrap()
                .id;
            tasks
                .append(&id, &dm, Some(j1.clone()), vilago_core::TaskAct::Claimed)
                .unwrap();
            id
        };
        let (waits, again) = (claimed("the email"), claimed("the menu"));
        let since = tasks.tip().unwrap();
        tasks
            .append(
                &waits,
                &dm,
                Some(j1.clone()),
                vilago_core::TaskAct::Waiting {
                    on: key.human.clone(),
                    what: "the new wording".into(),
                    since: 0,
                },
            )
            .unwrap();
        tasks
            .append(&again, &dm, Some(j1.clone()), vilago_core::TaskAct::Claimed)
            .unwrap();
        assert_eq!(taken_rows(&home, &key, since).unwrap(), vec![again.clone()]);
        // The hold's hand-back: the one handed out is said to be worked again.
        let kept: std::collections::BTreeSet<String> =
            [waits.0.clone(), again.0.clone()].into_iter().collect();
        hand_back_held(
            vilago_home::here::Here::new(&home, &AccountMap::new(), &State::default()),
            &kept,
        );
        let said: Vec<String> = Timeline::open(&home, &dm)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.kind {
                EventKind::Decision { what, .. } => Some(what),
                _ => None,
            })
            .collect();
        assert!(
            said.contains(&format!("{} is being worked again", again.0)),
            "{said:?}"
        );
        assert!(
            !said.contains(&format!("{} is being worked again", waits.0)),
            "{said:?}"
        );
    }

    /// **What its answer turn in their one-to-one is told waits** (#1337;
    /// deploy's review of #1342, N1): a row waiting for its person's reply,
    /// and one their reply has just handed back whose turn isn't running --
    /// never one that runs, which step 5 tells, nor one that has ended.
    #[test]
    fn waiting_for_them_lists_one_its_reply_just_handed_back() {
        let home = vilago_core::test_support::scratch("work-waiting-for-them");
        let key = InstanceKey::new("yuki", "j1");
        let j1 = vilago_core::Party::Agent {
            instance: key.clone(),
        };
        let dm = ConvId::direct("j1@x", "yuki@x");
        let tasks = vilago_core::Tasks::open(&home).unwrap();
        let id = tasks
            .create_checked(
                vilago_core::NewRow {
                    conv: dm.clone(),
                    by: Some(j1.clone()),
                    verb: vilago_core::Verb::Do,
                    pointer: vilago_core::Pointer::new("the email").unwrap(),
                    to: j1.clone(),
                    title: Some("the email".into()),
                    for_whom: Some(vilago_core::ForWhom::Person {
                        human: key.human.clone(),
                        unattended: false,
                        call_when_done: false,
                    }),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap()
            .id;
        let act = |a| {
            tasks.append(&id, &dm, Some(j1.clone()), a).unwrap();
        };
        act(vilago_core::TaskAct::Claimed);
        let listed = |running: &[vilago_core::TaskId]| -> Vec<vilago_core::TaskId> {
            waiting_for_them(&home, &key, &dm, running)
                .into_iter()
                .map(|r| r.id)
                .collect()
        };
        assert!(listed(&[]).is_empty(), "not waiting yet");
        act(vilago_core::TaskAct::Waiting {
            on: key.human.clone(),
            what: "the new wording".into(),
            since: 0,
        });
        assert_eq!(listed(&[]), vec![id.clone()]);
        assert!(
            waiting_for_them(&home, &key, &ConvId("crew".into()), &[]).is_empty(),
            "another chat's"
        );
        tasks
            .append(
                &id,
                &dm,
                None,
                vilago_core::TaskAct::Replied {
                    by: key.human.clone(),
                },
            )
            .unwrap();
        assert_eq!(
            listed(&[]),
            vec![id.clone()],
            "handed back, not started yet"
        );
        assert!(
            listed(std::slice::from_ref(&id)).is_empty(),
            "its turn runs"
        );
        act(vilago_core::TaskAct::Closed {
            note: Some("done".into()),
            files: Vec::new(),
            decided: false,
            links: Vec::new(),
        });
        assert!(listed(&[]).is_empty(), "ended");
    }

    /// **A row a work turn left waiting for its person's reply** (#1337) is
    /// said so on its seat and passed over by the sweep and boot; and it is
    /// handed back, once, by their next message in its chat, by the key that
    /// signed it. Nobody else's message counts, nor another key carrying
    /// their address, nor one from before the turn that waited began.
    #[tokio::test]
    async fn a_row_waiting_for_a_reply_is_handed_back_by_it() {
        let home = vilago_core::test_support::scratch("work-wait-reply");
        let key = InstanceKey::new("yuki", "j1");
        let j1 = vilago_core::Party::Agent {
            instance: key.clone(),
        };
        let dm = ConvId::direct("j1@x", "yuki@x");
        let tasks = vilago_core::Tasks::open(&home).unwrap();
        let id = tasks
            .create_checked(
                vilago_core::NewRow {
                    conv: dm.clone(),
                    by: Some(j1.clone()),
                    verb: vilago_core::Verb::Do,
                    pointer: vilago_core::Pointer::new("backend/Pricing.gs").unwrap(),
                    to: j1.clone(),
                    title: Some("update the confirmation email".into()),
                    for_whom: Some(vilago_core::ForWhom::Person {
                        human: key.human.clone(),
                        unattended: false,
                        call_when_done: false,
                    }),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap()
            .id;
        tasks
            .append(&id, &dm, Some(j1.clone()), vilago_core::TaskAct::Claimed)
            .unwrap();
        let waits = |since| vilago_core::TaskAct::Waiting {
            on: key.human.clone(),
            what: "the new wording".into(),
            since,
        };
        let now = vilago_core::now();
        tasks
            .append(&id, &dm, Some(j1.clone()), waits(now - 10))
            .unwrap();
        // No instance for j1, so the hand-out starts no turn here.
        let st = State {
            registry: vilago_core::test_support::HumansBuilder::new()
                .person("yuki")
                .key("AAAA1111")
                .person("mia")
                .key("BBBB2222")
                .build(),
            ..State::default()
        };
        let row = || tasks.row(&id).unwrap().unwrap();
        match left_open(&home, &key, &id, Some(&row())) {
            EventKind::Decision { what, .. } => {
                assert_eq!(
                    what,
                    format!("{key} is waiting for yuki's reply on {}", id.0)
                )
            }
            other => panic!("{other:?}"),
        }
        assert!(
            not_waiting_on_a_reply(&tasks.rows().unwrap(), vec![id.clone()]).is_empty(),
            "the sweep would report it"
        );
        // Typed, with the message it came in, or spoken on a call, without.
        let line = |who: &str, fp: &str, typed: bool| {
            Timeline::open(&home, &dm)
                .unwrap()
                .append(
                    Actor::Person {
                        address: format!("{who}@x"),
                        key: Some(fp.into()),
                    },
                    None,
                    EventKind::Said {
                        parts: vec![vilago_core::event::Part::text("here it is")],
                        msg: typed.then(|| vilago_core::MsgRef {
                            rfc724: String::new(),
                            seen_at: vilago_core::ChatKey::new(vilago_core::AccountId(1), 7),
                            local_id: 1,
                        }),
                        via: None,
                    },
                )
                .unwrap();
        };
        let said = |who: &str, fp: &str| line(who, fp, true);
        let settle = || {
            settle_rows_waiting_on_replies(vilago_home::here::Here::new(
                &home,
                &AccountMap::new(),
                &st,
            ))
            .unwrap();
        };
        settle();
        assert!(row().waiting.is_some(), "handed back with nothing said");
        said("mia", "BBBB2222");
        said("yuki", "CCCC3333");
        settle();
        assert!(row().waiting.is_some(), "somebody else's message counted");
        // **Spoken on a call** (#1882 §5): Yuki's own key, and no message.
        line("yuki", "AAAA1111", false);
        settle();
        assert!(row().waiting.is_some(), "a line spoken on a call counted");
        said("yuki", "AAAA1111");
        settle();
        let r = row();
        assert_eq!(
            (r.state, r.waiting.clone()),
            (vilago_core::State::Claimed, None)
        );
        assert_eq!(
            r.answered.map(|w| w.what),
            Some("the new wording".to_string())
        );
        let tip = tasks.tip().unwrap();
        settle();
        assert_eq!(tasks.tip().unwrap(), tip, "handed back twice");
        assert_eq!(
            not_waiting_on_a_reply(&tasks.rows().unwrap(), vec![id.clone()]),
            vec![id.clone()]
        );
        // **Waiting again, from a turn that began after what was said.**
        tasks
            .append(&id, &dm, Some(j1.clone()), waits(now + 1_000))
            .unwrap();
        settle();
        assert!(
            row().waiting.is_some(),
            "a message from before the turn began counted"
        );
    }

    /// **The sweep leaves a claimed row that is waiting on an install
    /// alone** (#346), and still reports one that is not. Both rows were
    /// claimed long enough ago to count as stranded; one sweep sees both.
    #[tokio::test]
    async fn the_sweep_does_not_report_a_row_waiting_on_an_install() {
        let home = scratch();
        let sweeper = InstanceKey::new("yuki", "sweeper346");
        let tasks = vilago_core::Tasks::open(&home).unwrap();
        let claimed = || {
            let id = tasks
                .create(vilago_core::NewRow {
                    conv: room(),
                    by: Some(vilago_core::Party::Human {
                        human: vilago_core::HumanId("yuki".into()),
                    }),
                    verb: vilago_core::Verb::Do,
                    pointer: vilago_core::Pointer::new("src/fib.go").unwrap(),
                    to: vilago_core::Party::Agent {
                        instance: sweeper.clone(),
                    },
                    ..Default::default()
                })
                .unwrap()
                .id;
            tasks
                .append(
                    &id,
                    &room(),
                    Some(vilago_core::Party::Agent {
                        instance: sweeper.clone(),
                    }),
                    vilago_core::TaskAct::Claimed,
                )
                .unwrap();
            id
        };
        let (waiting, left) = (claimed(), claimed());
        asked_for_go(&home, &waiting);
        // Claimed long enough ago to be stranded: every transition moved back
        // past the cutoff, in the file the sweep reads.
        let path = home.join("tasks.jsonl");
        let earlier: Vec<String> = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|l| {
                let mut t: serde_json::Value = serde_json::from_str(l).unwrap();
                let at = t["at"].as_u64().expect("a time");
                t["at"] = (at - vilago_core::STRANDED_AFTER_SECS - 60).into();
                t.to_string()
            })
            .collect();
        std::fs::write(&path, earlier.join("\n") + "\n").unwrap();

        sweep_stranded_rows(vilago_home::here::Here::new(
            &home,
            &AccountMap::new(),
            &State::default(),
        ))
        .await
        .unwrap();
        let reported: Vec<String> = Timeline::open(&home, &room())
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.kind {
                EventKind::Decision { what, .. } => Some(what),
                _ => None,
            })
            .collect();
        assert!(
            reported.contains(&format!("{} is claimed and nobody is working it", left.0)),
            "the row with no question out is reported: {reported:?}"
        );
        assert!(
            !reported
                .iter()
                .any(|w| w.starts_with(&format!("{} ", waiting.0))),
            "the row waiting on an install was reported: {reported:?}"
        );
    }

    /// A row `agent` claimed in `home` long enough ago to be stranded.
    fn stranded_in(home: &Path, agent: &InstanceKey) -> vilago_core::TaskId {
        let tasks = vilago_core::Tasks::open(home).unwrap();
        let id = tasks
            .create(vilago_core::NewRow {
                conv: room(),
                by: Some(vilago_core::Party::Human {
                    human: vilago_core::HumanId("yuki".into()),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("src/fib.go").unwrap(),
                to: vilago_core::Party::Agent {
                    instance: agent.clone(),
                },
                ..Default::default()
            })
            .unwrap()
            .id;
        tasks
            .append(
                &id,
                &room(),
                Some(vilago_core::Party::Agent {
                    instance: agent.clone(),
                }),
                vilago_core::TaskAct::Claimed,
            )
            .unwrap();
        let path = home.join("tasks.jsonl");
        let earlier: Vec<String> = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|l| {
                let mut t: serde_json::Value = serde_json::from_str(l).unwrap();
                let at = t["at"].as_u64().expect("a time");
                t["at"] = (at - vilago_core::STRANDED_AFTER_SECS - 60).into();
                t.to_string()
            })
            .collect();
        std::fs::write(&path, earlier.join("\n") + "\n").unwrap();
        id
    }

    /// Whether the sweep in `home` said `id` is stranded.
    fn reported_in(home: &Path, id: &vilago_core::TaskId) -> bool {
        Timeline::open(home, &room())
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .any(|e| {
                matches!(e.kind, EventKind::Decision { what, .. }
                if what == format!("{} is claimed and nobody is working it", id.0))
            })
    }

    /// **Each home's sweep answers for its own rows** (#683). Two homes each
    /// have yuki/j1 with a stranded `t1`. Work owed to A's j1 does not make
    /// B's j1 busy, and B's report of its `t1` does not silence A's.
    #[tokio::test]
    async fn each_homes_sweep_reports_its_own_stranded_row() {
        let (a, b) = (scratch(), scratch());
        let j1 = InstanceKey::new("yuki", "j1");
        let (ta, tb) = (stranded_in(&a, &j1), stranded_in(&b, &j1));
        assert_eq!(ta, tb, "the premise: the same row id in both homes");
        let owed = OwedWork::on(&a, &j1);
        for home in [&a, &b] {
            sweep_stranded_rows(vilago_home::here::Here::new(
                home,
                &AccountMap::new(),
                &State::default(),
            ))
            .await
            .unwrap();
        }
        assert!(
            !reported_in(&a, &ta),
            "A's j1 is owed work, so A's row waits"
        );
        assert!(
            reported_in(&b, &tb),
            "B's j1 was taken for busy with A's work"
        );
        drop(owed);
        sweep_stranded_rows(vilago_home::here::Here::new(
            &a,
            &AccountMap::new(),
            &State::default(),
        ))
        .await
        .unwrap();
        assert!(reported_in(&a, &ta), "B's report of t1 silenced A's");
    }

    /// **The work turn is told the row's last notes, with who wrote each**
    /// (#535): the ask and what came of the row since, not the ask alone.
    #[test]
    fn the_work_turn_is_told_the_rows_last_notes() {
        let mut row = state_of_a_fresh_row();
        let note = |who: &str, act: &'static str, text: &str| vilago_core::RowNote {
            by: Some(vilago_core::Party::Agent {
                instance: InstanceKey::new("yuki", who),
            }),
            act,
            at: 1,
            seq: 0,
            text: text.into(),
        };
        row.notes = vec![
            note("j2", "asked", "the first ask"),
            note("j1", "handed back", "not mine"),
            note("j2", "reopened", "it is yours after all"),
        ];
        let text = work_text(
            &row,
            None,
            &vilago_core::Humans::default(),
            true,
            &[],
            false,
            "",
            None,
        );
        assert!(
            text.contains(
                "j2 asked: the first ask\nj1 handed back: not mine\nj2 reopened: it is yours after all\n"
            ),
            "{text}"
        );

        // **Past five, the ask stays and the middle goes** (`deploy`, on
        // #569): the ask is what the work is.
        for i in 0..2 {
            row.notes
                .push(note("j1", "handed back", &format!("still not mine {i}")));
            row.notes
                .push(note("j2", "reopened", &format!("yours {i}")));
        }
        let text = work_text(
            &row,
            None,
            &vilago_core::Humans::default(),
            true,
            &[],
            false,
            "",
            None,
        );
        assert!(
            text.contains(
                "j2 asked: the first ask\nj1 handed back: still not mine 0\nj2 reopened: yours 0\n\
                 j1 handed back: still not mine 1\nj2 reopened: yours 1\n"
            ),
            "{text}"
        );
        assert!(
            !text.contains("not mine\n"),
            "the middle is left out: {text}"
        );
    }

    /// **The work turn is told the row's title** (#533), beside its id,
    /// verb and pointer.
    #[test]
    fn the_work_turn_is_told_the_rows_title() {
        let mut row = state_of_a_fresh_row();
        row.title = Some("pick an image provider".into());
        let text = work_text(
            &row,
            None,
            &vilago_core::Humans::default(),
            true,
            &[],
            false,
            "",
            None,
        );
        assert!(
            text.contains(&format!(
                "[{}] \"pick an image provider\": {:?} {}",
                row.id.0, row.verb, row.pointer.0
            )),
            "{text}"
        );
    }

    #[test]
    fn the_work_turn_is_told_it_may_stop_for_an_install() {
        let row = state_of_a_fresh_row();
        let text = work_text(
            &row,
            None,
            &vilago_core::Humans::default(),
            true,
            &[],
            false,
            "",
            None,
        );
        assert!(
            text.contains(
                "If a command it needs is not installed, ask for it with `install_tool` and \
                 stop, without `task_act`: this row comes back to you when the install \
                 finishes, and is failed for you if it does not."
            ),
            "{text}"
        );
    }

    fn state_of_a_fresh_row() -> vilago_core::Row {
        let home = scratch();
        let row = a_claimed_row(&home);
        state_of(&home, &row)
    }

    /// **The work row reaches the tools**: a work phase's row is what
    /// `tool_wiring` puts in `ToolCtx.task`, and no other phase has one --
    /// which is what `install_tool` records and `run`'s line names.
    #[test]
    fn the_work_row_reaches_the_tools() {
        let t15 = vilago_core::TaskId("t15".into());
        let work = Phase::Work {
            task: t15.clone(),
            handed_on: false,
            hops: 0,
            about: None,
        };
        assert_eq!(work.task(), Some(&t15));
        assert_eq!(Phase::Answer.task(), None);

        let home = scratch();
        let activity = std::sync::Arc::new(std::sync::Mutex::new(
            vilago_core::activity::State::armed(std::time::Instant::now(), 1),
        ));
        let (make, _) = crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
            routed: false,
            follows: &[],
            home: &home,
            cfg: None,
            key: &j1(),
            conv: &room(),
            conv_name: "room",
            turn: &vilago_core::TurnId::generated("test"),
            requester: &Requester::Owner,
            unattended: false,
            audience: &None,
            asked_by: None,
            humans: &vilago_core::Humans::default(),
            member_of: &std::collections::BTreeSet::new(),
            seat_rows: None,
            check_openpgp: None,
            envoys_kept_out: &Default::default(),
            others: &[],
            here: None,
            task: work.task(),
            seated: false,
            soul: &vilago_core::soul::Soul::Default,
            activity,
        });
        assert_eq!(make().task, Some(t15));
    }

    /// **The call site no test reaches**: the settling step runs at boot and
    /// on the tick. `run_inner` is the event loop, so this is read as text.
    /// The sweep's filter is `the_sweep_does_not_report_a_row_waiting_on_an_install`
    /// above; the waiting work turn and the routed transport are run in
    /// `hermetic::what_the_tools_are_handed`, the spawned one in
    /// `fake_cli::a_spawned_turn_in_a_room`.
    #[test]
    fn the_call_sites_are_wired() {
        let body = |head: &str| -> String {
            crate::source()
                .split_once(head)
                .and_then(|(_, rest)| rest.split_once("\n}\n"))
                .map(|(b, _)| b)
                .unwrap_or_else(|| panic!("{head} exists"))
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect()
        };
        // At boot, in boot's steps (#1696), which run before the loop; on
        // the tick (and on a decision's nudge, #840) through
        // `carry_out_decisions`, which the tick arm calls.
        let run = body("async fn run_inner(");
        assert!(
            run.contains("crate::boot::boot(home,announce_pending).await?"),
            "run_inner no longer boots, so this test would be blind"
        );
        // `source()` takes `pub(crate) ` out of what it reads.
        let boot = body("async fn boot(home: &Path, announce_pending: bool)");
        // Once each in the run: in boot's file or in the loop.
        let once = |call: &str| {
            let booted: String = include_str!("boot.rs")
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            booted.matches(call).count() + run.matches(call).count()
        };
        // Boot's repair of approval rows (#840): once, before anything is
        // carried out -- and the past settled once before that (2c).
        assert_eq!(once("crate::approvals::reconcile(home)"), 1);
        assert_eq!(once("crate::approvals::settle_the_past_once(home"), 1);
        let past = body("fn settle_the_past_and_its_rows(");
        assert!(
            past.find("crate::approvals::settle_the_past_once(home")
                < past.find("crate::approvals::reconcile(home)"),
            "the past settled before the repair"
        );
        assert!(
            body("fn carry_out_what_was_said_yes_to(")
                .contains("provision_pending(home,accounts,st,lanes)")
                && boot.find("settle_the_past_and_its_rows(home)")
                    < boot.find("carry_out_what_was_said_yes_to(home,&mutaccounts,&mutst,&lanes)"),
            "before anything is carried out"
        );
        assert_eq!(
            once("settle_rows_waiting_on_installs(vilago_home::here::Here::new(home,accts,st))"),
            1,
            "at boot"
        );
        assert!(
            body("fn recover_what_was_in_flight(").contains(
                "settle_rows_waiting_on_installs(vilago_home::here::Here::new(home,accts,st))"
            ) && boot.contains("recover_what_was_in_flight(Here::new(home,&accts,&st))"),
            "at boot"
        );
        // On a decision's nudge, in the loop; and on the tick, in its job
        // (#1696), which the loop's housekeeping arm runs.
        assert_eq!(
            run.matches("carry_out_decisions(home,&mutaccounts,&mutst,&accts,&lanes)")
                .count(),
            1,
            "on a decision's nudge"
        );
        assert!(
            run.contains("crate::tick::housekeeping(home,&mutaccounts,&mutst,&mutaccts,"),
            "the loop no longer runs the tick, so this test would be blind"
        );
        assert!(
            crate::tick::JOBS.contains(&"carry_out_the_decisions")
                && body("async fn housekeeping(")
                    .contains("carry_out_the_decisions(home,accounts,st,accts,lanes).await"),
            "on the tick: a job on the tick's list, which it runs"
        );
        assert_eq!(
            body("fn carry_out_the_decisions(")
                .matches("carry_out_decisions(home,accounts,st,accts,lanes)")
                .count(),
            1,
            "on the tick"
        );
        // **Through the parked rows' registry** (#1690): carrying out
        // decisions settles each parker, and the install's settles the rows
        // waiting on installs.
        assert!(
            body("async fn carry_out_decisions(").contains(
                "crate::work::parked::settle_all(vilago_home::here::Here::new(home,accts,st))"
            ),
            "and carrying out decisions settles every parked row"
        );
        let flat: String = crate::source()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        assert!(
            flat.contains("crate::work::settle_rows_waiting_on_installs(at)"),
            "and the install's parker settles the rows waiting on installs"
        );
        // **The stop handler kills the spawned CLIs before it exits** (#434).
        // The handler ends in `std::process::exit`, which runs no `Drop` and
        // no test can follow, so the wiring is read as text: the sweep is
        // called, and before the exit.
        let stop = body("fn stop_without_dropping_a_message(");
        assert!(
            stop.contains("stop_spawned_agents()"),
            "the stop handler no longer ends the spawned CLIs"
        );
        let sweep = stop.find("stop_spawned_agents()").unwrap();
        let exit = stop
            .find("std::process::exit(0)")
            .expect("the handler exits");
        assert!(
            sweep < exit,
            "the sweep must run before the exit, or Drop-less exit skips it"
        );
    }
}

/// **An agent is in flight until its last turn ends** (#353).
#[cfg(test)]
mod in_flight_counts {
    use super::*;

    /// Two turns for one agent, in two rooms, and the first to finish. As a
    /// set, the first took the agent out of [`IN_FLIGHT`] and removed the
    /// marker file `deploy/install.sh` reads, while the second was still
    /// running.
    #[test]
    fn an_agent_is_in_flight_until_its_last_turn_ends() {
        let home = vilago_core::test_support::scratch("in-flight-home");
        let agent = vilago_core::AgentId("j1".into());
        let key = (home.clone(), agent.0.clone());
        let marker = in_flight_dir(&home).join(&agent.0);
        let first = InFlight::mark(&home, &agent);
        let second = InFlight::mark(&home, &agent);
        assert!(marker.exists(), "the marker is written when a turn starts");
        drop(first);
        assert!(
            IN_FLIGHT.keys().contains(&key),
            "one turn is still running, so the agent is still in flight"
        );
        assert!(
            marker.exists(),
            "and a deploy must still see it: the marker was removed under a running turn"
        );
        drop(second);
        assert!(!IN_FLIGHT.keys().contains(&key));
        assert!(!marker.exists(), "removed when the last turn ends");
    }

    /// **Each home's marker goes in that home** (#683). Two homes, each with
    /// a turn of j1's: each home's `in-flight/j1` is written, and ending one
    /// home's turn removes only that home's marker.
    #[test]
    fn each_homes_turn_is_marked_in_that_home() {
        let (a, b) = (
            vilago_core::test_support::scratch("in-flight-a"),
            vilago_core::test_support::scratch("in-flight-b"),
        );
        let j1 = vilago_core::AgentId("j1".into());
        let in_a = InFlight::mark(&a, &j1);
        let in_b = InFlight::mark(&b, &j1);
        let (ma, mb) = (in_flight_dir(&a).join("j1"), in_flight_dir(&b).join("j1"));
        assert!(ma.exists() && mb.exists(), "both homes are marked");
        drop(in_a);
        assert!(!ma.exists(), "A's turn ended");
        assert!(
            mb.exists(),
            "B's turn is still running, and its marker went with A's"
        );
        drop(in_b);
        assert!(!mb.exists());
    }

    /// **What is in flight is read across every install** (#1666): each
    /// home's turns are its install's, and `toolupdate` and `cleanup` read
    /// [`IN_FLIGHT`]'s keys for every home, as they read the static's.
    #[test]
    fn every_installs_turns_are_in_flight() {
        let (a, b) = (
            vilago_core::test_support::scratch("in-flight-every-a"),
            vilago_core::test_support::scratch("in-flight-every-b"),
        );
        let j1 = vilago_core::AgentId("j1".into());
        let (in_a, in_b) = (InFlight::mark(&a, &j1), InFlight::mark(&b, &j1));
        let keys = IN_FLIGHT.keys();
        for home in [&a, &b] {
            assert!(keys.contains(&(home.clone(), "j1".to_string())), "{keys:?}");
        }
        drop((in_a, in_b));
        let keys = IN_FLIGHT.keys();
        assert!(!keys.iter().any(|(h, _)| *h == a || *h == b), "{keys:?}");
    }
}

/// **Staging a row's file never follows a link** (#570).
#[cfg(test)]
mod staging_a_pointer {
    use super::*;
    use vilago_core::task::{Pointer, Tasks, Verb};
    use vilago_core::Party;

    /// A row in `room1` pointing at `src/brief.md`, for `j2`.
    fn a_row(home: &Path) -> vilago_core::Row {
        let key = InstanceKey::new("yuki", "j2");
        let conv = ConvId("room1".into());
        let t = Tasks::open(home).unwrap();
        let id = t
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                verb: Verb::Do,
                pointer: Pointer::new("src/brief.md").unwrap(),
                to: Party::Agent { instance: key },
                ..Default::default()
            })
            .unwrap()
            .id;
        t.row(&id).unwrap().unwrap()
    }

    /// The ordinary case, and the two links a member can plant: at the
    /// pointer's file, which would copy what it points at into the inbox, and
    /// at the inbox, which would put the copy where it points.
    #[test]
    fn a_file_is_staged_and_neither_link_is_followed() {
        let home = vilago_core::test_support::scratch("vilago-stage");
        let conv = ConvId("room1".into());
        let key = InstanceKey::new("yuki", "j2");
        let row = a_row(&home);
        let room = vilago_tools::room_dir(&home, &conv).unwrap();
        std::fs::write(room.join("src/brief.md"), "the brief").unwrap();
        assert_eq!(
            stage_pointer(&home, &conv, &key, &row),
            vec!["src/brief.md"]
        );
        let inbox = room.join("inbox/yuki-j2");
        assert_eq!(
            std::fs::read_to_string(inbox.join("src/brief.md")).unwrap(),
            "the brief"
        );

        // A link at the pointer's file: nothing is copied from where it points.
        std::fs::remove_file(inbox.join("src/brief.md")).unwrap();
        let secret = home.join("secret");
        std::fs::write(&secret, "SECRET").unwrap();
        std::fs::remove_file(room.join("src/brief.md")).unwrap();
        std::os::unix::fs::symlink(&secret, room.join("src/brief.md")).unwrap();
        assert!(stage_pointer(&home, &conv, &key, &row).is_empty());
        assert!(!inbox.join("src/brief.md").exists(), "SECRET was staged");

        // A link at the inbox: nothing is written where it points.
        std::fs::remove_file(room.join("src/brief.md")).unwrap();
        std::fs::write(room.join("src/brief.md"), "the brief").unwrap();
        let victim = home.join("victim");
        std::fs::create_dir_all(&victim).unwrap();
        std::fs::remove_dir_all(&inbox).unwrap();
        std::os::unix::fs::symlink(&victim, &inbox).unwrap();
        assert!(stage_pointer(&home, &conv, &key, &row).is_empty());
        assert!(
            !victim.join("src").exists(),
            "staged through the inbox link"
        );
    }
    /// **A room file past the limit is not staged** (#1003's review). Staging
    /// copies the room's file into the inbox on an async worker, and a sparse
    /// file of hundreds of gigabytes costs a member nothing: the copy filled
    /// the disk and held the worker for as long. Past the limit a file named
    /// on a row has anyway, it is not staged, and nothing is left half-copied.
    #[test]
    fn a_room_file_past_the_limit_is_not_staged() {
        let home = vilago_core::test_support::scratch("vilago-stage-big");
        let conv = ConvId("room1".into());
        let key = InstanceKey::new("yuki", "j2");
        let row = a_row(&home);
        let room = vilago_tools::room_dir(&home, &conv).unwrap();
        std::fs::File::create(room.join("src/brief.md"))
            .unwrap()
            .set_len(64 << 20)
            .unwrap();
        assert!(stage_pointer(&home, &conv, &key, &row).is_empty());
        assert!(
            !room.join("inbox/yuki-j2/src/brief.md").exists(),
            "a copy was left in the inbox"
        );
    }

    /// **A FIFO a member plants in the inbox is not waited on** (#1003).
    /// Every member can write every inbox, and staging runs on an async
    /// worker in `work_turn`: a FIFO at the copy's name made the open wait for
    /// a reader for ever. It is refused, and the turn works from the row.
    #[test]
    fn a_fifo_in_the_inbox_is_not_waited_on() {
        use std::os::unix::ffi::OsStrExt as _;
        let home = vilago_core::test_support::scratch("vilago-stage-fifo");
        let conv = ConvId("room1".into());
        let key = InstanceKey::new("yuki", "j2");
        let row = a_row(&home);
        let room = vilago_tools::room_dir(&home, &conv).unwrap();
        std::fs::write(room.join("src/brief.md"), "the brief").unwrap();
        let inbox = vilago_tools::open_inbox(&home, &conv, &key).unwrap();
        drop(inbox);
        let at = room.join("inbox/yuki-j2/src");
        std::fs::create_dir_all(&at).unwrap();
        let c = std::ffi::CString::new(at.join("brief.md").as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o644) }, 0);

        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(stage_pointer(&home, &conv, &key, &row));
        });
        let staged = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("staging waited on the FIFO");
        assert!(staged.is_empty(), "{staged:?}");
    }
}

#[cfg(test)]
mod rows_a_turn_raised_or_took {
    use crate::general_tests::fixtures::a_row;
    use crate::general_tests::fixtures::a_turn_on_the_homes_config;
    use crate::general_tests::fixtures::call_scratch;
    use vilago_core::display_for;
    use vilago_core::ConvId;
    use vilago_core::InstanceKey;

    /// **A row `take_on` raises while answering is one the work step picks
    /// up** (#505): taken through the context a turn builds (`tool_wiring`),
    /// then `work::taken_rows` from the board as it was before -- what
    /// `work_for` runs after the reply. Before this, "on it" left no row.
    #[test]
    fn a_row_taken_on_while_answering_gets_a_work_turn() {
        let home = call_scratch("take-on-work");
        std::fs::write(
            home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let ctx = a_turn_on_the_homes_config(&home);
        let tip = vilago_core::Tasks::open(&home).unwrap().tip().unwrap();
        let took = vilago_tools::Registry::standard().call(
            &ctx,
            "take_on",
            &serde_json::json!({"title": "paint a sailboat", "pointer": "watercolor of a sailboat"}),
        );
        assert!(took.is_ok(), "{}", took.text());
        let taken = crate::work::taken_rows(&home, &InstanceKey::new("yuki", "j1"), tip).unwrap();
        assert_eq!(taken.len(), 1, "{taken:?} -- {}", took.text());
        assert!(
            took.text().contains(&format!("({})", taken[0].0)),
            "{}",
            took.text()
        );
    }

    /// **A row raised for the agent's person gets no work turn** (#575): it is
    /// theirs to do or decide. MEASURED on base before this: "give me a task"
    /// became j1's own row, and its work turn failed and then declined it.
    #[test]
    fn a_row_raised_for_the_person_while_answering_gets_no_work_turn() {
        let home = call_scratch("take-on-for-person");
        std::fs::write(
            home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let ctx = a_turn_on_the_homes_config(&home);
        let tasks = vilago_core::Tasks::open(&home).unwrap();
        let tip = tasks.tip().unwrap();
        let raised = vilago_tools::Registry::standard().call(
            &ctx,
            "take_on",
            &serde_json::json!({"title": "pick an image provider", "verb": "decide",
                "pointer": "image provider", "for": "yuki"}),
        );
        assert!(raised.is_ok(), "{}", raised.text());
        let rows = tasks.rows().unwrap();
        let row = rows.last().unwrap();
        assert_eq!(
            row.addressee,
            vilago_core::Party::Human {
                human: vilago_core::HumanId("yuki".into())
            },
            "the row is Yuki's"
        );
        assert_eq!(
            row.poster,
            Some(vilago_core::Party::Agent {
                instance: InstanceKey::new("yuki", "j1")
            }),
            "raised by j1"
        );
        let taken = crate::work::taken_rows(&home, &InstanceKey::new("yuki", "j1"), tip).unwrap();
        assert!(taken.is_empty(), "no work turn: {taken:?}");
    }

    /// **A call can raise a row for somebody else, and that row is still the
    /// call's.** `taken_in` keeps only rows whose ADDRESSEE is the agent --
    /// "what did I take for myself" -- and `assign_task`'s own description says
    /// the addressee "does NOT have to be in this chat". Scoping the note by
    /// that dropped j1's row for j2 from the action items, told the room
    /// "Nothing went on the board", and skipped the wake: the #t212 failure
    /// again, for every addressee but the caller's own agent.
    #[test]
    fn a_row_raised_for_another_agent_belongs_to_the_call_that_raised_it() {
        let j1 = InstanceKey::new("yuki", "j1");
        let for_j2 = vilago_core::Party::Agent {
            instance: InstanceKey::new("yuki", "j2"),
        };
        let me = vilago_core::Party::Agent {
            instance: j1.clone(),
        };
        // What `taken_in` answers: nothing, because it is not addressed to j1.
        let row = vilago_core::Row {
            addressee: for_j2,
            ..a_row("t9", "package the thing", vilago_core::State::Claimed)
        };
        let t = vilago_core::Transition {
            id: vilago_core::TaskId("t9".into()),
            seq: 2,
            at: 2,
            conv: ConvId("room".into()),
            by: Some(me.clone()),
            act: vilago_core::TaskAct::Created {
                follows: Vec::new(),
                within: None,
                approval: None,
                title: None,
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer("src/thing/".into()),
                to: row.addressee.clone(),
                note: None,
                after: Vec::new(),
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
        };
        assert!(
            vilago_core::taken_in(
                std::slice::from_ref(&t),
                std::slice::from_ref(&t),
                std::slice::from_ref(&row),
                &me
            )
            .is_empty(),
            "taken_in asks who it is FOR, which is why it is the wrong question here"
        );
        // And what this call needs: the row, because j1 raised it.
        assert!(matches!(t.act, vilago_core::TaskAct::Created { .. }));
        assert_eq!(t.by.as_ref(), Some(&me));
    }

    /// **A self-raised row needs handing over, because a call has no walk.**
    ///
    /// `wakes_for` suppresses a self-wake -- an agent that posts work to itself
    /// during a turn would be handed a turn to tell itself what it just did,
    /// and a turn can post work, so that is a loop with no stop in it. Sound,
    /// and it holds for an ordinary turn because the WALK hands those rows over
    /// afterwards: `start_work` runs right after the answering turn replies.
    ///
    /// MEASURED 2026-09-19: a call to pa raised #t224 for pa and nothing picked
    /// it up. No wake, because pa posted it; no walk, because there was no
    /// message. It sat from 22:43 until Yuki asked about it by hand at 22:46,
    /// whereupon pa closed it and raised a duplicate for another agent.
    ///
    /// This pins the rule in `vilago-core` that the fix depends on, so that
    /// relaxing it there fails here rather than silently producing a second
    /// wake beside the handover.
    #[test]
    fn an_agent_is_not_woken_for_a_row_it_raised_itself() {
        let me = vilago_core::Party::Agent {
            instance: InstanceKey::new("yuki", "pa"),
        };
        let row = vilago_core::Row {
            addressee: me.clone(),
            poster: Some(me.clone()),
            ..a_row("t224", "the state fair image", vilago_core::State::Open)
        };
        let raised = vilago_core::Transition {
            id: vilago_core::TaskId("t224".into()),
            seq: 2,
            at: 2,
            conv: ConvId("room".into()),
            by: Some(me.clone()),
            act: vilago_core::TaskAct::Created {
                follows: Vec::new(),
                within: None,
                approval: None,
                title: None,
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer("the state fair image".into()),
                to: me.clone(),
                note: None,
                after: Vec::new(),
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
        };
        assert!(
            vilago_core::wakes_for(std::slice::from_ref(&raised), std::slice::from_ref(&row))
                .is_empty(),
            "nobody wakes themselves, so the call path must hand this over itself"
        );

        // The contrast: raised by somebody ELSE for this agent does wake it,
        // which is why the suppression above is about the poster and not about
        // self-addressed rows in general.
        let by_another = vilago_core::Transition {
            by: Some(vilago_core::Party::Agent {
                instance: InstanceKey::new("yuki", "j1"),
            }),
            ..raised.clone()
        };
        assert!(
            !vilago_core::wakes_for(
                std::slice::from_ref(&by_another),
                std::slice::from_ref(&row)
            )
            .is_empty(),
            "a row somebody else raised for this agent still wakes it"
        );
    }

    /// **The action items in the note are the rows in the STORE.** ADR 0008 §4
    /// says the harness does not read a turn's text for work, and the same rule
    /// decides what the note may claim: a row appears here because it was
    /// raised, so the note cannot describe work that does not exist.
    #[test]
    fn the_note_lists_only_rows_the_call_actually_raised() {
        let all = vec![
            a_row("t1", "the old thing", vilago_core::State::Claimed),
            a_row("t2", "the deploy checklist", vilago_core::State::Claimed),
        ];
        let raised = vec![vilago_core::TaskId("t2".into())];
        let s = crate::rows::rows_raised_section(&raised, &all, &vilago_core::Humans::default());
        assert!(s.contains("- **the deploy checklist** — for "), "{s}");
        assert!(!s.contains("#t"), "no number for people: {s}");
        assert!(
            !s.contains("the old thing"),
            "a row that was already there is not something this call raised: {s}"
        );
        // Named the way the room shows the agent, not by bare serial.
        assert!(s.contains(&display_for("j1")), "{s}");
    }

    /// **The section is driven by what THIS AGENT raised, not by what appeared
    /// in the store.** The first version diffed two reads of
    /// `Tasks::rows()`, which folds every transition in the deployment -- one
    /// file for every room, agent and person. Any row anybody raised anywhere
    /// while the turn was in flight was attributed to this call, and this
    /// change posts that file into the caller's chat. `taken_rows` scopes it by
    /// `seq` and party; this is the shape of the same guarantee.
    #[test]
    fn a_row_somebody_else_raised_is_not_claimed_by_this_call() {
        let all = vec![
            a_row("t9", "sam's unrelated work", vilago_core::State::Claimed),
            a_row("t2", "what the call agreed", vilago_core::State::Claimed),
        ];
        // Only #t2 is ours, however much else landed in the store meanwhile.
        let s = crate::rows::rows_raised_section(
            &[vilago_core::TaskId("t2".into())],
            &all,
            &vilago_core::Humans::default(),
        );
        assert!(s.contains("what the call agreed"), "{s}");
        assert!(
            !s.contains("sam's unrelated work"),
            "another agent's row is not this call's action item: {s}"
        );
    }
}

/// **What a group turn of an envoy's reads of what it waited on** (#1140's
/// review, M-a): only rows it may see from the row's own chat, so a direct
/// chat's row its person's agent named in `after` stays out, close note and
/// all. An ordinary agent's turn reads it, as before.
#[cfg(test)]
mod waited_on_by_an_envoy {
    use super::*;
    use vilago_core::task::{Pointer, Tasks, Verb};
    use vilago_core::{HumanId, Party};

    /// **Nor another group's row it waited on** (#971 dedicated envoys;
    /// deploy's second pass on #1160): its turn in Trip is told something
    /// it waited on ended in a chat it can't read, with no title or note.
    #[test]
    fn an_envoys_turn_reads_no_other_groups_row_it_waited_on() {
        let mut h = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .at("yuki@x")
            .agent("j1")
            .at("j1@x")
            .agent("j2")
            .at("j2@x")
            .build();
        let (j1, j2) = (
            InstanceKey::new("yuki", "j1"),
            InstanceKey::new("yuki", "j2"),
        );
        h.set_instance_kind(&j2, vilago_core::AgentKind::Envoy);
        let t = Tasks::open(&vilago_core::test_support::scratch("waited-envoy-group")).unwrap();
        let yuki = Party::Human {
            human: HumanId("yuki".into()),
        };
        let (trip, hikes) = (ConvId("trip".into()), ConvId("hikes".into()));
        let there = t
            .create(vilago_core::NewRow {
                conv: hikes.clone(),
                by: Some(yuki.clone()),
                verb: Verb::Do,
                pointer: Pointer::new("the-hut-booking").unwrap(),
                to: yuki.clone(),
                ..Default::default()
            })
            .unwrap();
        t.append(
            &there.id,
            &hikes,
            Some(yuki.clone()),
            vilago_core::act_from(
                "close",
                Some("hut booked for the 12th".into()),
                None,
                Vec::new(),
            )
            .unwrap(),
        )
        .unwrap();
        let mine = t
            .create(vilago_core::NewRow {
                conv: trip.clone(),
                by: Some(Party::Agent {
                    instance: j1.clone(),
                }),
                verb: Verb::Do,
                pointer: Pointer::new("hotel").unwrap(),
                to: Party::Agent {
                    instance: j2.clone(),
                },
                ..Default::default()
            })
            .unwrap();
        let rows = t.rows().unwrap();
        let row = rows.iter().find(|r| r.id == mine.id).unwrap().clone();
        let waited = [vilago_core::Waited {
            id: there.id.clone(),
            ended: None,
            instead_of: None,
        }];
        let envoy = waited_here(&h, &j2, &row, &waited, &rows);
        assert!(!envoy.contains("hut"), "{envoy}");
        assert!(envoy.contains("isn't shown here"), "{envoy}");
        let agent = waited_here(&h, &j1, &row, &waited, &rows);
        assert!(agent.contains("hut"), "an agent, as before: {agent}");
    }

    #[test]
    fn an_envoys_group_turn_reads_no_direct_chats_row_it_waited_on() {
        let mut h = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .at("yuki@x")
            .agent("j1")
            .at("j1@x")
            .agent("j2")
            .at("j2@x")
            .build();
        let (j1, j2) = (
            InstanceKey::new("yuki", "j1"),
            InstanceKey::new("yuki", "j2"),
        );
        h.set_instance_kind(&j2, vilago_core::AgentKind::Envoy);
        let t = Tasks::open(&vilago_core::test_support::scratch("waited-envoy")).unwrap();
        let yuki = Party::Human {
            human: HumanId("yuki".into()),
        };
        let dm = h.seat_of(&j1).unwrap();
        let group = ConvId("trip".into());
        let private = t
            .create(vilago_core::NewRow {
                conv: dm.clone(),
                by: Some(yuki.clone()),
                verb: Verb::Do,
                pointer: Pointer::new("card").unwrap(),
                to: yuki.clone(),
                ..Default::default()
            })
            .unwrap();
        t.append(
            &private.id,
            &dm,
            Some(yuki.clone()),
            vilago_core::act_from("close", Some("the 4417 card".into()), None, Vec::new()).unwrap(),
        )
        .unwrap();
        let mine = t
            .create(vilago_core::NewRow {
                conv: group.clone(),
                by: Some(Party::Agent {
                    instance: j1.clone(),
                }),
                verb: Verb::Do,
                pointer: Pointer::new("hotel").unwrap(),
                to: Party::Agent {
                    instance: j2.clone(),
                },
                ..Default::default()
            })
            .unwrap();
        let rows = t.rows().unwrap();
        let row = rows.iter().find(|r| r.id == mine.id).unwrap().clone();
        let waited = [vilago_core::Waited {
            id: private.id.clone(),
            ended: None,
            instead_of: None,
        }];
        let envoy = waited_here(&h, &j2, &row, &waited, &rows);
        assert!(!envoy.contains(&private.id.0), "{envoy}");
        let agent = waited_here(&h, &j1, &row, &waited, &rows);
        assert!(
            agent.contains(&private.id.0),
            "an agent, as before: {agent}"
        );
    }
}

/// **What stops a running row's work** (#1296, step 1; deploy's review of
/// #1310, nit 3): the row as it is now, and the moves that made it so --
/// not every cancel or reassignment the watch happened to see.
#[cfg(test)]
mod what_stops_the_work {
    use super::stops_the_work;
    use vilago_core::{ConvId, HumanId, Humans, InstanceKey, Party, Pointer, TaskAct, Tasks, Verb};

    fn agent(a: &str) -> Party {
        Party::Agent {
            instance: InstanceKey::new("yuki", a),
        }
    }

    fn yuki() -> Party {
        Party::Human {
            human: HumanId("yuki".into()),
        }
    }

    /// Yuki's row for w1, then `moves` on it, the ones at `own` made by the
    /// work turn itself: what stops w1's work, as its cause says it.
    fn after(tag: &str, moves: &[(Option<Party>, TaskAct)], own: &[usize]) -> Option<String> {
        let t = Tasks::open(&vilago_core::test_support::scratch(tag)).unwrap();
        let conv = ConvId("crew".into());
        let made = t
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(yuki()),
                verb: Verb::Do,
                pointer: Pointer::new("x.md").unwrap(),
                to: agent("w1"),
                ..Default::default()
            })
            .unwrap();
        let mine = vilago_core::stop::Stop::new().own_moves();
        for (n, (by, act)) in moves.iter().enumerate() {
            let moved = t.append(&made.id, &conv, by.clone(), act.clone()).unwrap();
            if own.contains(&n) {
                let _writing = mine.writing();
                mine.record(moved.seq);
            }
        }
        let swept = t.sweep(vilago_core::Sweep::Watch).unwrap();
        let since: Vec<&vilago_core::Transition> = swept
            .all
            .iter()
            .filter(|m| m.id == made.id && m.seq > made.seq)
            .collect();
        stops_the_work(&since, &agent("w1"), &mine, &Humans::default()).map(|c| c.to_string())
    }

    fn cancel() -> TaskAct {
        TaskAct::cancelled(None)
    }

    fn to(a: &str) -> TaskAct {
        TaskAct::reassigned(agent(a))
    }

    #[test]
    fn a_cancel_stops_it() {
        assert_eq!(
            after("stw-cancel", &[(Some(yuki()), cancel())], &[]).as_deref(),
            Some("stopped: yuki cancelled it")
        );
        assert_eq!(
            after("stw-harness", &[(None, cancel())], &[]).as_deref(),
            Some("stopped: the harness cancelled it")
        );
    }

    #[test]
    fn a_cancel_reopened_before_the_next_look_stops_nothing() {
        let reopen = TaskAct::Reopened { note: None };
        assert_eq!(
            after(
                "stw-reopened",
                &[(Some(yuki()), cancel()), (Some(yuki()), reopen)],
                &[]
            ),
            None
        );
    }

    #[test]
    fn a_row_given_away_stops_it() {
        let said = after("stw-away", &[(Some(yuki()), to("w2"))], &[]).expect("stopped");
        assert!(said.starts_with("stopped: yuki gave it to "), "{said}");
    }

    #[test]
    fn a_row_given_to_the_agent_itself_or_back_to_it_stops_nothing() {
        assert_eq!(after("stw-itself", &[(Some(yuki()), to("w1"))], &[]), None);
        assert_eq!(
            after(
                "stw-back",
                &[(Some(yuki()), to("w2")), (Some(yuki()), to("w1"))],
                &[]
            ),
            None
        );
    }

    /// **Yuki's cancel stops it even when the turn's own reopen came after**,
    /// before the watch looked (deploy's review of #1310): the row reads as
    /// open again, but the reopen is the turn's, and is skipped.
    #[test]
    fn a_persons_cancel_undone_by_the_turns_own_reopen_still_stops_it() {
        let reopen = TaskAct::Reopened { note: None };
        assert_eq!(
            after(
                "stw-own-reopen",
                &[(Some(yuki()), cancel()), (Some(agent("w1")), reopen)],
                &[1]
            )
            .as_deref(),
            Some("stopped: yuki cancelled it")
        );
    }

    #[test]
    fn the_turns_own_cancel_stops_nothing() {
        assert_eq!(
            after("stw-own", &[(Some(agent("w1")), cancel())], &[0]),
            None
        );
    }
}

/// **Each way a row is parked parks it alike** (#1690): in the filter the
/// sweep and boot recovery share, in boot recovery itself, and in what the
/// seat says of a row a work turn left open -- what three copies of the
/// filter could disagree on.
#[cfg(test)]
mod parked_alike {
    use super::*;
    use vilago_core::{HumanId, Party, Pointer, TaskAct, Verb};

    fn room() -> ConvId {
        ConvId("room1".into())
    }

    fn j1() -> InstanceKey {
        InstanceKey::new("yuki", "j1")
    }

    /// A row Yuki gave j1, `after` those given, and claimed by j1.
    fn a_claimed_row(home: &Path, after: Vec<vilago_core::TaskId>) -> vilago_core::TaskId {
        let tasks = vilago_core::Tasks::open(home).unwrap();
        let id = tasks
            .create_checked(
                vilago_core::NewRow {
                    conv: room(),
                    by: Some(Party::Human {
                        human: HumanId("yuki".into()),
                    }),
                    verb: Verb::Do,
                    pointer: Pointer::new("notes.md").unwrap(),
                    to: Party::Agent { instance: j1() },
                    after,
                    title: Some("the notes".into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap()
            .id;
        tasks
            .append(
                &id,
                &room(),
                Some(Party::Agent { instance: j1() }),
                TaskAct::Claimed,
            )
            .unwrap();
        id
    }

    /// **A claimed row in `home`, parked by `how`**, as that reason's own
    /// store has it.
    fn parked_by(how: &str, home: &Path) -> vilago_core::TaskId {
        let yuki = HumanId("yuki".into());
        match how {
            "install" => {
                let id = a_claimed_row(home, Vec::new());
                let s = vilago_core::Installs::open(home).unwrap();
                let p = s
                    .propose_for(
                        &yuki,
                        &j1().agent,
                        &room(),
                        &vilago_core::TurnId::message("m"),
                        "go",
                        "1.27.1",
                        "core:go",
                        Some(&id),
                    )
                    .unwrap();
                s.asked(p.seq, 7).unwrap();
                id
            }
            parked::PROVIDER_HOLD => {
                let id = a_claimed_row(home, Vec::new());
                let e = crate::holds::Entry {
                    paid_by: None,
                    name: "cc".into(),
                };
                let now = vilago_core::now();
                let refused = vilago_core::refusal::Refused {
                    service: vilago_core::refusal::Service::Claude,
                    kind: vilago_core::refusal::Kind::UsageLimit,
                    until: Some(now + 600),
                    raw: "raw".into(),
                };
                let _ = crate::holds::record(home, &e, Err(&refused), now);
                let _ = crate::holds::waiting_on(home, &e, &room(), &crate::holds::Waits::Row(&id));
                id
            }
            "login ask" => {
                let id = a_claimed_row(home, Vec::new());
                crate::site_login::stand_ins(home)
                    .here
                    .lock()
                    .unwrap()
                    .insert(home.to_path_buf());
                crate::site_asks::ask(
                    home,
                    &yuki,
                    "j1",
                    &room(),
                    Some(id.0.as_str()),
                    "web.gc.com",
                )
                .unwrap();
                id
            }
            "Ponto yes" => {
                let id = a_claimed_row(home, Vec::new());
                crate::held::wait_for(home, 1, Some(&id)).unwrap();
                id
            }
            "reply" => {
                let id = a_claimed_row(home, Vec::new());
                vilago_core::Tasks::open(home)
                    .unwrap()
                    .append(
                        &id,
                        &room(),
                        Some(Party::Agent { instance: j1() }),
                        TaskAct::Waiting {
                            on: yuki,
                            what: "the new wording".into(),
                            since: vilago_core::now() - 10,
                        },
                    )
                    .unwrap();
                id
            }
            "after" => {
                let first = a_claimed_row(home, Vec::new());
                let id = a_claimed_row(home, vec![first]);
                let swept = vilago_core::Tasks::open(home)
                    .unwrap()
                    .sweep(vilago_core::Sweep::Tick)
                    .unwrap();
                crate::wakes::hold_back(home, std::slice::from_ref(&id), &swept.all, &swept.rows)
                    .unwrap();
                id
            }
            "silent room" => {
                let id = a_claimed_row(home, Vec::new());
                held_rows(home)
                    .lock()
                    .unwrap()
                    .insert((home.to_path_buf(), j1(), id.clone()));
                id
            }
            other => panic!("no setup for {other}"),
        }
    }

    /// What the room's record says was handed out again.
    fn handed_back(home: &Path, row: &vilago_core::TaskId) -> bool {
        Timeline::open(home, &room())
            .unwrap()
            .read_all()
            .unwrap()
            .iter()
            .any(|e| {
                matches!(&e.kind, EventKind::Decision { what, .. }
                    if *what == format!("{} is being worked again", row.0))
            })
    }

    #[tokio::test]
    async fn each_way_a_row_is_parked_parks_it_alike() {
        // The control: a claimed row nothing parks is handed back at boot,
        // and the seat says it was left.
        let home = vilago_core::test_support::scratch("parked-none");
        let id = a_claimed_row(&home, Vec::new());
        assert_eq!(
            left_open(&home, &j1(), &id, None),
            EventKind::Decision {
                what: format!("{} left {} where it was", j1(), id.0),
                reason: "the work turn ended without closing, failing or declining the row".into(),
            }
        );
        recover_dropped_work(vilago_home::here::Here::new(
            &home,
            &AccountMap::new(),
            &State::default(),
        ))
        .await
        .unwrap();
        assert!(handed_back(&home, &id), "the control");
        assert_eq!(parked::PARKERS.len(), 7);
        for p in parked::PARKERS {
            let home = vilago_core::test_support::scratch(&format!(
                "parked-{}",
                p.name().replace(' ', "-")
            ));
            let id = parked_by(p.name(), &home);
            let tasks = vilago_core::Tasks::open(&home).unwrap();
            let swept = tasks.sweep(vilago_core::Sweep::Tick).unwrap();
            let at = parked::Seen {
                home: &home,
                all: &swept.all,
                rows: &swept.rows,
            };
            assert!(
                p.parked(&at, std::slice::from_ref(&id))
                    .unwrap()
                    .contains(&id),
                "{}: its own store",
                p.name()
            );
            assert_eq!(
                parked::not_parked(&at, vec![id.clone()]).unwrap(),
                Vec::<vilago_core::TaskId>::new(),
                "{}: the sweep's and boot recovery's filter",
                p.name()
            );
            assert_eq!(
                left_open(&home, &j1(), &id, None),
                p.why(&at, &j1(), &id),
                "{}: what the seat says",
                p.name()
            );
            recover_dropped_work(vilago_home::here::Here::new(
                &home,
                &AccountMap::new(),
                &State::default(),
            ))
            .await
            .unwrap();
            assert!(!handed_back(&home, &id), "{}: boot handed it out", p.name());
        }
    }
}

/// **Urgent and stat rows on a work lane** (#1649): urgent goes next, in
/// the order marked; stat pauses what runs, goes at once, and the paused row
/// comes straight after it, still Claimed.
#[cfg(test)]
mod urgent_and_stat_lanes {
    use super::*;
    use crate::hermetic::{Install, Says};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use vilago_core::{HumanId, Party, Pointer, TaskId};

    type Rt = Arc<dyn vilago_core::Runtime + Send + Sync>;

    /// Every wait here is bounded, well short of how long a held turn holds.
    const WITHIN: Duration = Duration::from_secs(20);

    /// **A work runtime that says which row each turn was on**, and closes
    /// it. Its first turn on `hold` waits until let go, or stopped.
    struct Order {
        seen: Mutex<Vec<String>>,
        hold: Mutex<Option<String>>,
        /// A row whose every turn but its held first one ends without
        /// moving it.
        leaves: Mutex<Option<String>>,
        held: Mutex<std::sync::mpsc::Receiver<()>>,
        started: AtomicBool,
    }

    impl vilago_core::Runtime for Order {
        fn name(&self) -> &str {
            "order"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            let id = ask
                .message
                .split('[')
                .filter_map(|s| s.split(']').next())
                .find(|s| s.starts_with('t') && s[1..].chars().all(|c| c.is_ascii_digit()))
                .unwrap_or("?")
                .to_string();
            self.seen.lock().unwrap().push(id.clone());
            // `*` holds whichever row's turn comes first.
            let held = self
                .hold
                .lock()
                .unwrap()
                .take_if(|h| *h == id || h == "*")
                .is_some();
            if held {
                self.started.store(true, Ordering::SeqCst);
                let _ = self
                    .held
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(60));
            }
            let leaves = !held && self.leaves.lock().unwrap().as_deref() == Some(id.as_str());
            if !leaves {
                ask.tools.call(
                    "task_act",
                    &serde_json::json!({"id": id, "act": "close", "note": "Done."}),
                );
            }
            Ok(vilago_core::Answer {
                text: "done".into(),
                added: vec![
                    vilago_core::history::Entry::user(ask.message),
                    vilago_core::history::Entry::assistant("done"),
                ],
                handle: None,
                usage: None,
                tool_calls: 1,
            })
        }
    }

    /// An install with Yuki's `q1`, rows for it in its one-to-one, and its
    /// work turns on an [`Order`] that holds the first turn on `hold`.
    struct Lane {
        i: Install,
        key: InstanceKey,
        seat: ConvId,
        order: Arc<Order>,
        let_go: std::sync::mpsc::Sender<()>,
    }

    async fn lane(tag: &str) -> Lane {
        lane_with(tag, &["q1"]).await
    }

    async fn lane_with(tag: &str, agents: &[&str]) -> Lane {
        let mut i = Install::new(tag, &[("yuki", agents)]).await;
        let key = i.agent("q1").0.key();
        let seat = seat_of(&i.st.registry, &key).unwrap();
        let (let_go, held) = std::sync::mpsc::channel();
        let order = Arc::new(Order {
            seen: Mutex::new(Vec::new()),
            hold: Mutex::new(None),
            leaves: Mutex::new(None),
            held: Mutex::new(held),
            started: AtomicBool::new(false),
        });
        let (o, mine) = (order.clone(), key.clone());
        i.answer_with(move |k, phase| -> Rt {
            match phase {
                Phase::Work { .. } if *k == mine => o.clone(),
                _ => Arc::new(Says::new("done")),
            }
        });
        as_if_its_wake_started_it(&i.home);
        Lane {
            i,
            key,
            seat,
            order,
            let_go,
        }
    }

    impl Lane {
        fn row(&self, pointer: &str) -> TaskId {
            self.row_in(&self.seat.clone(), pointer)
        }

        /// A row of Yuki's for `q1` raised in `room`.
        fn row_in(&self, room: &ConvId, pointer: &str) -> TaskId {
            vilago_core::Tasks::open(&self.i.home)
                .unwrap()
                .create(vilago_core::NewRow {
                    conv: room.clone(),
                    by: Some(Party::Human {
                        human: HumanId("yuki".into()),
                    }),
                    verb: vilago_core::Verb::Do,
                    pointer: Pointer::new(pointer).unwrap(),
                    to: Party::Agent {
                        instance: self.key.clone(),
                    },
                    ..Default::default()
                })
                .unwrap()
                .id
        }

        /// Yuki marks `id` on his card's path, [`vilago_core::Tasks::apply`].
        fn mark(&self, id: &TaskId, action: vilago_core::Action) {
            vilago_core::Tasks::open(&self.i.home)
                .unwrap()
                .apply(
                    id,
                    &self.seat,
                    &Party::Human {
                        human: HumanId("yuki".into()),
                    },
                    action,
                    vilago_core::mark(action, HumanId("yuki".into())).unwrap(),
                    None,
                    None,
                )
                .unwrap();
        }

        fn hand(&self, ids: &[&TaskId]) {
            work_each_room(
                Work {
                    handed_on: false,
                    home: self.i.home.clone(),
                    accounts: self.i.accounts.clone(),
                    st: Arc::new(self.i.st.clone()),
                    key: self.key.clone(),
                    requester: Some(Requester::Owner),
                    unattended: false,
                },
                ids.iter().map(|id| (*id).clone()).collect(),
                Again::Always,
            );
        }

        /// `id`'s first turn starts and holds the lane.
        async fn running(&self, id: &TaskId) {
            *self.order.hold.lock().unwrap() = Some(id.0.clone());
            self.hand(&[id]);
            let until = std::time::Instant::now() + WITHIN;
            while !self.order.started.load(Ordering::SeqCst) {
                assert!(std::time::Instant::now() < until, "{} never started", id.0);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }

        /// Yuki's group with `q1` in it, said hello in: another room.
        async fn another_room(&self) -> ConvId {
            let chat = self.i.group("yuki", "crew", &["q1"]).await;
            self.i.says("yuki", chat, "hello").await;
            self.i.deliver().await;
            ConvId(
                deltachat::chat::Chat::load_from_db(self.i.person("yuki"), chat)
                    .await
                    .unwrap()
                    .grpid,
            )
        }

        /// What has run so far, `for_a_while` after asking.
        async fn so_far(&self, for_a_while: Duration) -> Vec<String> {
            tokio::time::sleep(for_a_while).await;
            self.order.seen.lock().unwrap().clone()
        }

        async fn done(&self) -> Vec<String> {
            tokio::time::timeout(WITHIN, until_no_work_is_owed(&self.i.home))
                .await
                .expect("the lane emptied");
            self.order.seen.lock().unwrap().clone()
        }

        fn row_now(&self, id: &TaskId) -> vilago_core::Row {
            vilago_core::Tasks::open(&self.i.home)
                .unwrap()
                .row(id)
                .unwrap()
                .unwrap()
        }
    }

    fn ids(rows: &[&TaskId]) -> Vec<String> {
        rows.iter().map(|r| r.0.clone()).collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn agent_move_queues_in_its_room_and_skips_the_old_queue() {
        let l = tokio::time::timeout(
            Duration::from_secs(120),
            lane_with("move-queue", &["q1", "q2"]),
        )
        .await
        .unwrap();
        let busy = l.row("baking");
        let stale = l.row("packing");
        let next = l.row("icing");
        as_if_its_wake_started_it(&l.i.home);
        l.running(&busy).await;
        l.hand(&[&stale]);
        let t = vilago_core::Tasks::open(&l.i.home).unwrap();
        let owner = Party::Human {
            human: HumanId("yuki".into()),
        };
        let give = |id: &TaskId, agent: &str| {
            t.move_to(
                &l.row_now(id),
                &owner,
                Party::Agent {
                    instance: l.i.agent(agent).0.key(),
                },
                "take over",
                Default::default(),
                &l.i.st.registry,
            )
            .unwrap();
        };
        give(&stale, "q2");
        give(&next, "q2");
        give(&next, "q1");
        tokio::time::timeout(WITHIN, deliver_wakes(&l.i.home, &l.i.accounts, &l.i.st))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(l.so_far(Duration::from_millis(100)).await, ids(&[&busy]));
        assert_eq!(l.row_now(&next).state, vilago_core::State::Open);
        l.let_go.send(()).unwrap();
        assert_eq!(l.done().await, ids(&[&busy, &next]));
        assert_eq!(l.row_now(&next).state, vilago_core::State::Closed);
        let claims: Vec<_> = t
            .sweep(vilago_core::Sweep::Watch)
            .unwrap()
            .all
            .into_iter()
            .filter(|tr| tr.id == stale && matches!(tr.act, vilago_core::TaskAct::Claimed))
            .map(|tr| tr.by)
            .collect();
        assert_eq!(claims, vec![Some(l.row_now(&stale).addressee)]);
    }

    /// **Urgent rows go next, after the running one, in the order they were
    /// marked**, ahead of the three that were waiting.
    #[tokio::test(flavor = "multi_thread")]
    async fn urgent_rows_go_next_in_the_order_marked() {
        let l = lane("lane-urgent").await;
        let running = l.row("running.md");
        l.running(&running).await;
        let (b, c, d) = (l.row("b.md"), l.row("c.md"), l.row("d.md"));
        l.hand(&[&b, &c, &d]);
        let (u1, u2) = (l.row("u1.md"), l.row("u2.md"));
        // Marked the other way round from how they came.
        l.mark(&u2, vilago_core::Action::Urgent);
        l.mark(&u1, vilago_core::Action::Urgent);
        l.hand(&[&u1, &u2]);
        l.let_go.send(()).unwrap();
        assert_eq!(l.done().await, ids(&[&running, &u2, &u1, &b, &c, &d]));
    }

    /// **Rows handed together, as a restart hands them, go urgent first**:
    /// what the boot sweep's hand-out runs through.
    #[tokio::test(flavor = "multi_thread")]
    async fn rows_handed_together_go_urgent_first() {
        let l = lane("lane-together").await;
        let (a, b, u) = (l.row("a.md"), l.row("b.md"), l.row("u.md"));
        l.mark(&u, vilago_core::Action::Urgent);
        l.hand(&[&a, &b, &u]);
        assert_eq!(l.done().await, ids(&[&u, &a, &b]));
    }

    /// **A stat row pauses the running one and goes at once**: the paused
    /// row comes straight after it, ahead of an urgent row, Claimed and never
    /// cancelled, with a note naming the stat; and its turn says why it
    /// stopped.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stat_row_pauses_the_running_one_and_it_comes_next() {
        let l = lane("lane-stat").await;
        let long = l.row("long.md");
        l.running(&long).await;
        let urgent = l.row("urgent.md");
        l.mark(&urgent, vilago_core::Action::Urgent);
        l.hand(&[&urgent]);
        let stat = l.row("stat.md");
        l.mark(&stat, vilago_core::Action::Stat);
        l.hand(&[&stat]);
        let seen = l.done().await;
        let _ = l.let_go.send(());
        assert_eq!(seen, ids(&[&long, &stat, &long, &urgent]));
        let r = l.row_now(&long);
        assert_eq!(
            r.state,
            vilago_core::State::Closed,
            "finished on its next turn"
        );
        let history = vilago_core::Tasks::open(&l.i.home)
            .unwrap()
            .history(&long)
            .unwrap();
        assert!(
            !history
                .iter()
                .any(|t| matches!(t.act, vilago_core::TaskAct::Cancelled { .. })),
            "never cancelled: {history:?}"
        );
        assert!(
            r.notes
                .iter()
                .any(|n| n.act == "paused" && n.text == format!("for the stat task {}", stat.0)),
            "{:?}",
            r.notes
        );
    }

    /// **An agent's rows on one thing, in two rooms, run one after the
    /// other** (#1802; Yuki, 2026-11-19): q1's row on `here.md` in another
    /// room waits while its row on `here.md` in Yuki's one-to-one runs, and
    /// runs once it ends.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agents_rows_on_one_thing_in_two_rooms_run_one_after_the_other() {
        let l = lane("lane-same-thing").await;
        let crew = l.another_room().await;
        let here = l.row("here.md");
        l.running(&here).await;
        let there = l.row_in(&crew, "here.md");
        l.hand(&[&there]);
        assert_eq!(
            l.so_far(Duration::from_millis(1500)).await,
            ids(&[&here]),
            "the other room's row on the same thing waits"
        );
        l.let_go.send(()).unwrap();
        assert_eq!(l.done().await, ids(&[&here, &there]));
    }

    /// **And on two things, at once** (#1802; Yuki, 2026-11-19: work in two
    /// chats at once is normal): q1's row on `there.md` in another room
    /// runs, and ends, while its row on `here.md` here is still running.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agents_rows_on_two_things_in_two_rooms_run_at_once() {
        let l = lane("lane-two-things").await;
        let crew = l.another_room().await;
        let here = l.row("here.md");
        l.running(&here).await;
        let there = l.row_in(&crew, "there.md");
        l.hand(&[&there]);
        let until = std::time::Instant::now() + WITHIN;
        while l.row_now(&there).state != vilago_core::State::Closed {
            assert!(
                std::time::Instant::now() < until,
                "the other room's row waited for this one"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(l.row_now(&here).state, vilago_core::State::Claimed);
        l.let_go.send(()).unwrap();
        assert_eq!(l.done().await, ids(&[&here, &there]));
    }

    /// **The slots count what the lanes run** (#2256 PR 1; section 10's
    /// tests 1 to 3 at `"per-chat"`): q1's row here is in the slots, with
    /// its room and pointer, while it runs. Its next row here waits on the
    /// lane and isn't in them. Its row on another thing in another room runs
    /// beside it, which the slots let through (a disagreement panics). Once
    /// the work is done, the slots are empty.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_slots_count_what_the_lanes_run() {
        let l = lane("lane-slots").await;
        let crew = l.another_room().await;
        let here = l.row("here.md");
        l.running(&here).await;
        let next = l.row("next.md");
        let there = l.row_in(&crew, "there.md");
        l.hand(&[&next, &there]);
        // Closed by its turn, and that turn over: its slot given back.
        let until = std::time::Instant::now() + WITHIN;
        while l.row_now(&there).state != vilago_core::State::Closed
            || slots::running(&l.i.home).iter().any(|r| r.row == there)
        {
            assert!(
                std::time::Instant::now() < until,
                "the other room's row waited"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let now = slots::running(&l.i.home);
        assert_eq!(
            now,
            vec![slots::Running {
                row: here.clone(),
                agent: l.key.clone(),
                room: l.seat.clone(),
                pointer: Some("here.md".into()),
                login: None,
            }],
            "only the row running, and not its room's next"
        );
        l.let_go.send(()).unwrap();
        assert_eq!(l.done().await, ids(&[&here, &there, &next]));
        assert!(
            slots::running(&l.i.home).is_empty(),
            "every slot given back"
        );
    }

    /// The issue t7719 was on, and t7752's pointer for its continuation.
    const ISSUE: &str = "https://github.com/o/r/issues/1737";
    const CONTINUED: &str = "https://github.com/o/r/issues/1737#step-2-continued";

    /// **What handed j9 both its rows** (#1802 item 1, base's log of
    /// 38ee5e1): after an answer, `start_work` hands out every live row of
    /// the agent's that a move in the answer touched, beside the row the
    /// answer took on in another room for the same work, as t7752 was.
    /// t7719, still Claimed after its ceiling stop, was touched by a note;
    /// since #1798 a note touches nothing, and claiming it again is how it is
    /// carried on. The two went to two lanes and ran together; now they run
    /// in turn, though t7752's pointer had a `#fragment` (#1798).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stopped_row_an_answer_touched_runs_in_turn_with_what_it_took_on() {
        let l = lane("lane-after-an-answer").await;
        let crew = l.another_room().await;
        let me = Party::Agent {
            instance: l.key.clone(),
        };
        let tasks = vilago_core::Tasks::open(&l.i.home).unwrap();
        // Stopped at its ceiling: Claimed, and no turn on it.
        let stopped = l.row(ISSUE);
        tasks
            .append(
                &stopped,
                &l.seat,
                Some(me.clone()),
                vilago_core::TaskAct::Claimed,
            )
            .unwrap();
        // Whichever of the two gets the agent first holds it.
        *l.order.hold.lock().unwrap() = Some("*".to_string());
        let since = tasks.tip().unwrap();
        // The answer: claims it again, and takes a row on in another room.
        tasks
            .append(
                &stopped,
                &l.seat,
                Some(me.clone()),
                vilago_core::TaskAct::Claimed,
            )
            .unwrap();
        let taken = tasks
            .create(vilago_core::NewRow {
                conv: crew.clone(),
                by: Some(me.clone()),
                verb: vilago_core::Verb::Do,
                // The stopped row's own work, as t7752's was t7719's.
                pointer: Pointer::new(CONTINUED).unwrap(),
                to: me.clone(),
                ..Default::default()
            })
            .unwrap()
            .id;
        let mut both = taken_rows(&l.i.home, &l.key, since).unwrap();
        both.sort();
        let mut want = vec![stopped.clone(), taken.clone()];
        want.sort();
        assert_eq!(both, want, "both handed after the answer");
        start_work(
            Work {
                handed_on: false,
                home: l.i.home.clone(),
                accounts: l.i.accounts.clone(),
                st: Arc::new(l.i.st.clone()),
                key: l.key.clone(),
                requester: Some(Requester::Owner),
                unattended: false,
            },
            since,
        );
        let until = std::time::Instant::now() + WITHIN;
        while !l.order.started.load(Ordering::SeqCst) {
            assert!(
                std::time::Instant::now() < until,
                "the stopped row never ran"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let first = l.so_far(Duration::from_millis(1500)).await;
        assert_eq!(first.len(), 1, "the other waits: {first:?}");
        l.let_go.send(()).unwrap();
        let mut ran = l.done().await;
        assert_eq!(ran[0], first[0], "the first ran to its end first");
        ran.sort();
        assert_eq!(ran, want.iter().map(|t| t.0.clone()).collect::<Vec<_>>());
    }

    /// **A note from an answer leaves its stopped row alone** (#1798): the
    /// answer that took t7752 on noted t7719, "continues in t7752", and
    /// t7719 got a turn of its own beside it. Now only what the answer took
    /// on is handed out.
    #[tokio::test]
    async fn a_note_from_an_answer_leaves_its_stopped_row_alone() {
        let home = vilago_core::test_support::scratch("work-note-not-taken");
        let key = InstanceKey::new("yuki", "j1");
        let me = Party::Agent {
            instance: key.clone(),
        };
        let (dm, crew) = (ConvId::direct("j1@x", "yuki@x"), ConvId("crew".into()));
        let tasks = vilago_core::Tasks::open(&home).unwrap();
        let mine = |conv: &ConvId, pointer: &str| {
            tasks
                .create(vilago_core::NewRow {
                    conv: conv.clone(),
                    by: Some(me.clone()),
                    verb: vilago_core::Verb::Do,
                    pointer: Pointer::new(pointer).unwrap(),
                    to: me.clone(),
                    ..Default::default()
                })
                .unwrap()
                .id
        };
        let stopped = mine(&crew, ISSUE);
        tasks
            .append(
                &stopped,
                &crew,
                Some(me.clone()),
                vilago_core::TaskAct::Claimed,
            )
            .unwrap();
        let since = tasks.tip().unwrap();
        tasks
            .append(
                &stopped,
                &crew,
                Some(me.clone()),
                vilago_core::TaskAct::Noted {
                    text: "continues in the next row".into(),
                },
            )
            .unwrap();
        let taken = mine(&dm, CONTINUED);
        assert_eq!(taken_rows(&home, &key, since).unwrap(), vec![taken]);
    }

    /// **What the room is told** (#1649): an urgent row jumped the queue, by
    /// its title, and what a stat paused, both said as the agent.
    #[test]
    fn a_jump_and_a_pause_are_said_by_their_titles() {
        assert_eq!(
            jumps_text(&[Some("the outage".into())], Some("the report")),
            "⏩ \"the outage\" jumped the queue: I'll start it next, after \"the report\"."
        );
        assert_eq!(
            jumps_text(&[None, Some("x".into())], None),
            "⏩ 2 urgent tasks jumped the queue: I'll start them next, after another task."
        );
        assert_eq!(
            paused_text(Some("the report"), Some("the outage")),
            "⏸️ I paused \"the report\" for the stat task \"the outage\", which starts now. \
             I'll pick it up again right after."
        );
        assert!(paused_text(None, None).contains("I paused a task for the stat task another task"));
    }

    /// **A row paused once isn't put back on its lane for ever** (j2's
    /// review of #1819): resumed after its stat, its turn ends without moving
    /// it, so it is still Claimed and paused as the row reads, and it is
    /// taken that once and left as any such row is.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_row_paused_once_is_not_taken_again_after_another_stop() {
        let l = lane("lane-paused-once").await;
        let long = l.row("long.md");
        *l.order.leaves.lock().unwrap() = Some(long.0.clone());
        l.running(&long).await;
        let stat = l.row("stat.md");
        l.mark(&stat, vilago_core::Action::Stat);
        l.hand(&[&stat]);
        let seen = l.done().await;
        let _ = l.let_go.send(());
        assert_eq!(seen, ids(&[&long, &stat, &long]));
        let r = l.row_now(&long);
        assert_eq!(r.state, vilago_core::State::Claimed, "left as it was");
        assert!(r.paused.is_some(), "still paused, as the row reads");
    }

    /// The decisions said in `room` that hold `part`, once there is one, or
    /// none after [`WITHIN`].
    async fn said_in(l: &Lane, room: &ConvId, part: &str) -> Vec<String> {
        let until = std::time::Instant::now() + WITHIN;
        loop {
            let said: Vec<String> = Timeline::open(&l.i.home, room)
                .unwrap()
                .read_all()
                .unwrap()
                .into_iter()
                .filter_map(|e| match e.kind {
                    EventKind::Decision { what, .. } if what.contains(part) => Some(what),
                    _ => None,
                })
                .collect();
            if !said.is_empty() || std::time::Instant::now() > until {
                return said;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Why `id` waits in its queue, once the dispatcher has said.
    async fn waits_for(l: &Lane, id: &TaskId) -> slots::Wait {
        let until = std::time::Instant::now() + WITHIN;
        loop {
            let now = dispatcher::waiting(&l.i.home);
            if let Some((_, Some(w))) = now.iter().find(|(r, _)| *r == id.0) {
                return w.clone();
            }
            assert!(
                std::time::Instant::now() < until,
                "{} never waited: {now:?}",
                id.0
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// **A row waiting for its pointer holds up nothing behind it** (#2256
    /// PR 2; section 10's test 3, D3 and D8): q1 works `here.md` in another
    /// room. Its row on `here.md` in Yuki's one-to-one waits for that one,
    /// unclaimed and with no slot, and says so once: "another task", since
    /// this chat may not see the other's row. Its row on another thing,
    /// handed after it in the same chat, runs and ends meanwhile:
    /// before, it waited on the chat's lane behind the waiting row. Once
    /// the first ends, the waiting row runs.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_row_waiting_for_its_pointer_holds_up_nothing_behind_it() {
        let l = lane("lane-pointer-aside").await;
        let crew = l.another_room().await;
        let there = l.row_in(&crew, "here.md");
        l.running(&there).await;
        let same = l.row("here.md");
        let other = l.row("other.md");
        l.hand(&[&same, &other]);
        let until = std::time::Instant::now() + WITHIN;
        while l.row_now(&other).state != vilago_core::State::Closed {
            assert!(
                std::time::Instant::now() < until,
                "the row behind the waiting one waited with it: {:?}",
                dispatcher::waiting(&l.i.home)
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            l.row_now(&there).state,
            vilago_core::State::Claimed,
            "the first is still running"
        );
        assert_eq!(
            waits_for(&l, &same).await,
            slots::Wait::SameWork(there.clone())
        );
        assert_eq!(
            l.row_now(&same).state,
            vilago_core::State::Open,
            "unclaimed"
        );
        assert!(
            !slots::running(&l.i.home).iter().any(|r| r.row == same),
            "a slot held while it waits"
        );
        assert_eq!(
            said_in(&l, &l.seat, "which is on the same thing").await,
            vec![
                "[q1] ⏸️ \"here.md\" waits for another task, which is on the same thing."
                    .to_string()
            ]
        );
        l.let_go.send(()).unwrap();
        assert_eq!(l.done().await, ids(&[&there, &other, &same]));
        assert_eq!(
            said_in(&l, &l.seat, "which is on the same thing")
                .await
                .len(),
            1,
            "said once"
        );
    }

    /// **A routed runtime for two turns at once** (#2256 PR 3; section 10's
    /// test 5): each turn remembers its row and closes it, and hands back its
    /// whole exchange. The turn on `hold` waits for `let_go` after it has
    /// remembered.
    struct Remembers {
        hold: Mutex<Option<String>>,
        held: Mutex<std::sync::mpsc::Receiver<()>>,
        started: AtomicBool,
    }

    impl vilago_core::Runtime for Remembers {
        fn name(&self) -> &str {
            "remembers"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            let id = ask
                .message
                .split('[')
                .filter_map(|s| s.split(']').next())
                .find(|s| s.starts_with('t') && s[1..].chars().all(|c| c.is_ascii_digit()))
                .unwrap_or("?")
                .to_string();
            ask.tools.call(
                "remember",
                &serde_json::json!({"content": format!("learned on {id}")}),
            );
            if self.hold.lock().unwrap().take_if(|h| *h == id).is_some() {
                self.started.store(true, Ordering::SeqCst);
                let _ = self
                    .held
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(60));
            }
            ask.tools.call(
                "task_act",
                &serde_json::json!({"id": id, "act": "close", "note": "Done."}),
            );
            Ok(vilago_core::Answer {
                text: "done".into(),
                added: vec![
                    vilago_core::history::Entry::user(ask.message),
                    vilago_core::history::Entry::assistant(format!("did {id}")),
                ],
                handle: None,
                usage: None,
                tool_calls: 2,
            })
        }
    }

    /// **Two routed turns at once in one chat each remember, and each leave
    /// their whole exchange in `History`** (#2256 PR 3; section 10's test 5;
    /// D4's "routed agents keep `History` `main`"). At `"slots"`, q1's
    /// second row runs and ends while its first is still running. Both
    /// memories are kept, and the chat's conversation holds each exchange
    /// whole, the second's first. Green before this PR too, by design: a
    /// routed turn has no session to fork, and this guards that it needs none.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_routed_turns_at_once_each_remember_and_keep_their_exchange_whole() {
        let mut i = Install::new("lane-routed-at-once", &[("yuki", &["q1"])]).await;
        let key = i.agent("q1").0.key();
        let seat = seat_of(&i.st.registry, &key).unwrap();
        let (let_go, held) = std::sync::mpsc::channel();
        let rt = Arc::new(Remembers {
            hold: Mutex::new(None),
            held: Mutex::new(held),
            started: AtomicBool::new(false),
        });
        let (r, mine) = (rt.clone(), key.clone());
        i.answer_with(
            move |k, phase| -> Arc<dyn vilago_core::Runtime + Send + Sync> {
                match phase {
                    Phase::Work { .. } if *k == mine => r.clone(),
                    _ => Arc::new(Says::new("done")),
                }
            },
        );
        as_if_its_wake_started_it(&i.home);
        // A file that loads: `[work]` alone has no `providers`, and the
        // dispatcher reads a file that doesn't load as `"per-chat"`.
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n\
             [work]\nmode = \"slots\"\n",
        )
        .unwrap();
        let row = |pointer: &str| {
            vilago_core::Tasks::open(&i.home)
                .unwrap()
                .create(vilago_core::NewRow {
                    conv: seat.clone(),
                    by: Some(Party::Human {
                        human: HumanId("yuki".into()),
                    }),
                    verb: vilago_core::Verb::Do,
                    pointer: Pointer::new(pointer).unwrap(),
                    to: Party::Agent {
                        instance: key.clone(),
                    },
                    ..Default::default()
                })
                .unwrap()
                .id
        };
        let (first, second) = (row("first.md"), row("second.md"));
        *rt.hold.lock().unwrap() = Some(first.0.clone());
        work_each_room(
            Work {
                handed_on: false,
                home: i.home.clone(),
                accounts: i.accounts.clone(),
                st: Arc::new(i.st.clone()),
                key: key.clone(),
                requester: Some(Requester::Owner),
                unattended: false,
            },
            vec![first.clone(), second.clone()],
            Again::Always,
        );
        let done = |id: &TaskId| {
            vilago_core::Tasks::open(&i.home)
                .unwrap()
                .row(id)
                .unwrap()
                .unwrap()
                .state
                == vilago_core::State::Closed
        };
        let until = std::time::Instant::now() + WITHIN;
        while !done(&second) {
            assert!(
                std::time::Instant::now() < until,
                "the second row waited for the first: {:?}",
                dispatcher::waiting(&i.home)
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Under load the first may reach its runtime after the second
        // ended (#2256 PR 5): it's held there, so it can't have ended.
        let until = std::time::Instant::now() + WITHIN;
        while !rt.started.load(Ordering::SeqCst) {
            assert!(std::time::Instant::now() < until, "the first never ran");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!done(&first), "the first is still running");
        let_go.send(()).unwrap();
        tokio::time::timeout(WITHIN, until_no_work_is_owed(&i.home))
            .await
            .expect("both ended");
        let kept: Vec<String> = vilago_core::Memory::open(&i.home, &key)
            .unwrap()
            .all()
            .unwrap()
            .into_iter()
            .map(|r| r.text)
            .collect();
        for id in [&first, &second] {
            assert!(kept.contains(&format!("learned on {}", id.0)), "{kept:?}");
        }
        let path = vilago_core::history::History::path_for(
            &crate::state::instance_dir(&i.home, &key),
            &seat,
            Phase::Work {
                task: first.clone(),
                handed_on: false,
                hops: 0,
                about: None,
            }
            .history_name()
            .expect("a work turn keeps one"),
        );
        let (h, _) = vilago_core::history::History::open(path).unwrap();
        let entries: Vec<String> = h.entries().iter().map(|e| format!("{e:?}")).collect();
        let at = |what: &str| entries.iter().position(|e| e.contains(what));
        for id in [&second, &first] {
            let answered = at(&format!("did {}", id.0)).expect("its answer is kept");
            assert!(
                answered > 0 && entries[answered - 1].contains(&format!("[{}]", id.0)),
                "its exchange isn't whole: {entries:#?}"
            );
        }
        assert!(
            at(&format!("did {}", second.0)) < at(&format!("did {}", first.0)),
            "the second ended first: {entries:#?}"
        );
    }

    /// **A routed runtime for siblings** (#2256 PR 4, D10): each turn
    /// records what it was told, tries to close every other row it was told
    /// of and records what it was answered, then closes its own. The turn on
    /// `hold` waits for `let_go` first.
    struct Siblings {
        hold: Mutex<Option<String>>,
        held: Mutex<std::sync::mpsc::Receiver<()>>,
        told: Mutex<Vec<(String, String)>>,
        refused: Mutex<Vec<String>>,
    }

    impl vilago_core::Runtime for Siblings {
        fn name(&self) -> &str {
            "siblings"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            let ids: Vec<String> = ask
                .message
                .split(|c: char| !(c.is_ascii_alphanumeric()))
                .filter(|s| {
                    s.len() > 1 && s.starts_with('t') && s[1..].chars().all(|c| c.is_ascii_digit())
                })
                .map(str::to_string)
                .collect();
            let id = ids.first().cloned().unwrap_or_default();
            self.told
                .lock()
                .unwrap()
                .push((id.clone(), ask.message.to_string()));
            if self.hold.lock().unwrap().take_if(|h| *h == id).is_some() {
                let _ = self
                    .held
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(60));
            }
            for other in ids.iter().filter(|o| **o != id) {
                let told = ask.tools.call(
                    "task_act",
                    &serde_json::json!({"id": other, "act": "close", "note": "Done."}),
                );
                self.refused.lock().unwrap().push(told.text);
            }
            ask.tools.call(
                "task_act",
                &serde_json::json!({"id": id, "act": "close", "note": "Done."}),
            );
            Ok(vilago_core::Answer {
                text: "done".into(),
                added: Vec::new(),
                handle: None,
                usage: None,
                tool_calls: 2,
            })
        }
    }

    /// **A second turn in a chat is told its sibling, and kept off its row**
    /// (#2256 PR 4, D10). At `"slots"`, q1's first row is held while its
    /// second runs. The second is told the first by id, chat, pointer and
    /// scratch, and to leave it be; its close of the first is refused, and
    /// the first is still running when the second ends. Each is told its own
    /// scratch.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_turn_in_a_chat_is_told_its_sibling_and_kept_off_its_row() {
        let mut i = Install::new("lane-siblings", &[("yuki", &["q1"])]).await;
        let key = i.agent("q1").0.key();
        let seat = seat_of(&i.st.registry, &key).unwrap();
        let (let_go, held) = std::sync::mpsc::channel();
        let rt = Arc::new(Siblings {
            hold: Mutex::new(None),
            held: Mutex::new(held),
            told: Mutex::new(Vec::new()),
            refused: Mutex::new(Vec::new()),
        });
        let (r, mine) = (rt.clone(), key.clone());
        i.answer_with(
            move |k, phase| -> Arc<dyn vilago_core::Runtime + Send + Sync> {
                match phase {
                    Phase::Work { .. } if *k == mine => r.clone(),
                    _ => Arc::new(Says::new("done")),
                }
            },
        );
        as_if_its_wake_started_it(&i.home);
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n\
             [work]\nmode = \"slots\"\n",
        )
        .unwrap();
        let row = |pointer: &str| {
            vilago_core::Tasks::open(&i.home)
                .unwrap()
                .create(vilago_core::NewRow {
                    conv: seat.clone(),
                    by: Some(Party::Human {
                        human: HumanId("yuki".into()),
                    }),
                    verb: vilago_core::Verb::Do,
                    pointer: Pointer::new(pointer).unwrap(),
                    to: Party::Agent {
                        instance: key.clone(),
                    },
                    ..Default::default()
                })
                .unwrap()
                .id
        };
        let (first, second) = (row("first.md"), row("second.md"));
        *rt.hold.lock().unwrap() = Some(first.0.clone());
        work_each_room(
            Work {
                handed_on: false,
                home: i.home.clone(),
                accounts: i.accounts.clone(),
                st: Arc::new(i.st.clone()),
                key: key.clone(),
                requester: Some(Requester::Owner),
                unattended: false,
            },
            vec![first.clone(), second.clone()],
            Again::Always,
        );
        let state = |id: &TaskId| {
            vilago_core::Tasks::open(&i.home)
                .unwrap()
                .row(id)
                .unwrap()
                .unwrap()
                .state
        };
        let until = std::time::Instant::now() + WITHIN;
        while state(&second) != vilago_core::State::Closed {
            assert!(
                std::time::Instant::now() < until,
                "the second row waited for the first: {:?}",
                dispatcher::waiting(&i.home)
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_ne!(
            state(&first),
            vilago_core::State::Closed,
            "its sibling's close was refused"
        );
        let_go.send(()).unwrap();
        tokio::time::timeout(WITHIN, until_no_work_is_owed(&i.home))
            .await
            .expect("both ended");
        let told: std::collections::BTreeMap<String, String> =
            rt.told.lock().unwrap().iter().cloned().collect();
        let to_second = &told[&second.0];
        assert!(
            to_second.contains(&format!(
                "Your other turns are working on these rows now:\n- {}, in this chat, on \
                 first.md; its scratch is `tmp/q1/{}/`",
                first.0, first.0
            )),
            "{to_second}"
        );
        assert!(
            to_second.contains("Leave their rows to them. Add a note there if you must."),
            "{to_second}"
        );
        assert!(
            to_second.contains(&format!(
                "Your scratch for this row is `tmp/q1/{}/`.",
                second.0
            )),
            "{to_second}"
        );
        let to_first = &told[&first.0];
        assert!(
            to_first.contains(&format!(
                "Your scratch for this row is `tmp/q1/{}/`.",
                first.0
            )),
            "{to_first}"
        );
        assert!(
            rt.refused
                .lock()
                .unwrap()
                .iter()
                .any(|t| t.contains(&format!(
                    "#{} is being worked by your other turn: add a note instead.",
                    first.0
                ))),
            "{:?}",
            rt.refused.lock().unwrap()
        );
        assert_eq!(state(&first), vilago_core::State::Closed, "by its own turn");
    }

    /// **Two rows on one thing in one chat get the queued-behind line
    /// alone** (j2's review of #2276): the second waits for its pointer,
    /// which `admit` asks before the chat, but the turn it waits for is the
    /// one its chat waits for. So its chat is told that once, as before
    /// (#838), and not D8's line as well. It runs once the first ends.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_rows_on_one_thing_in_one_chat_are_told_the_queue_alone() {
        let l = lane("lane-pointer-here").await;
        let first = l.row("here.md");
        l.running(&first).await;
        let second = l.row("here.md");
        l.hand(&[&second]);
        assert_eq!(
            waits_for(&l, &second).await,
            slots::Wait::SameWork(first.clone())
        );
        let behind = said_in(&l, &l.seat, "1 task waits for").await;
        assert_eq!(behind.len(), 1, "{behind:?}");
        assert!(
            behind[0].starts_with("[q1] ⏸️ 1 task waits for \"here.md\", which I started"),
            "{behind:?}"
        );
        l.let_go.send(()).unwrap();
        assert_eq!(l.done().await, ids(&[&first, &second]));
        let pointer: Vec<String> = Timeline::open(&l.i.home, &l.seat)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.kind {
                EventKind::Decision { what, .. } if what.contains("which is on the same thing") => {
                    Some(what)
                }
                _ => None,
            })
            .collect();
        assert!(
            pointer.is_empty(),
            "D8's line said in the chat the queue was said in: {pointer:?}"
        );
    }

    /// **An `after` chain runs in turn, across two chats** (#2256 PR 2;
    /// section 10's test 3): q1's row in another room, after its row here,
    /// as the wake pass hands them both, isn't started while that one runs,
    /// though its own chat is free, and holds no slot. It runs once that
    /// one has ended.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_after_chain_runs_in_turn_across_two_chats() {
        let l = lane("lane-after").await;
        let crew = l.another_room().await;
        as_if_its_wake_started_it(&l.i.home);
        let first = l.row("first.md");
        let then = vilago_core::Tasks::open(&l.i.home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: crew.clone(),
                by: Some(Party::Human {
                    human: HumanId("yuki".into()),
                }),
                verb: vilago_core::Verb::Do,
                pointer: Pointer::new("then.md").unwrap(),
                to: Party::Agent {
                    instance: l.key.clone(),
                },
                after: vec![first.clone()],
                ..Default::default()
            })
            .unwrap()
            .id;
        *l.order.hold.lock().unwrap() = Some(first.0.clone());
        tokio::time::timeout(WITHIN, deliver_wakes(&l.i.home, &l.i.accounts, &l.i.st))
            .await
            .unwrap()
            .unwrap();
        let until = std::time::Instant::now() + WITHIN;
        while !l.order.started.load(Ordering::SeqCst) {
            assert!(std::time::Instant::now() < until, "the first never started");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            l.so_far(Duration::from_millis(1500)).await,
            ids(&[&first]),
            "it started before what it comes after ended"
        );
        assert!(!slots::running(&l.i.home).iter().any(|r| r.row == then));
        assert_eq!(l.row_now(&then).state, vilago_core::State::Open);
        l.let_go.send(()).unwrap();
        assert_eq!(l.done().await, ids(&[&first, &then]));
    }

    /// **A row on the update's hold, or its agent's pause, waits in its
    /// queue with no slot** (#2256 PR 2, D3's holds): unclaimed and
    /// unasked, saying why, and it runs once the hold is over. Before, it
    /// waited inside its turn, on its lane and its slot.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_row_on_a_hold_waits_in_its_queue_with_no_slot() {
        let l = lane("lane-holds").await;
        crate::updating::hold_since(&l.i.home, vilago_core::now());
        let a = l.row("a.md");
        l.hand(&[&a]);
        assert_eq!(waits_for(&l, &a).await, slots::Wait::Update);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            slots::running(&l.i.home).is_empty(),
            "a slot held for the update"
        );
        assert_eq!(l.row_now(&a).state, vilago_core::State::Open);
        std::fs::remove_file(l.i.home.join(crate::updating::MARKER)).unwrap();
        assert_eq!(l.done().await, ids(&[&a]));
        assert!(crate::paused::ask(
            &l.i.home,
            &l.i.st.registry,
            &l.key,
            crate::paused::Want::Pause
        ));
        let b = l.row("b.md");
        l.hand(&[&b]);
        assert_eq!(waits_for(&l, &b).await, slots::Wait::Paused);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            slots::running(&l.i.home).is_empty(),
            "a slot held for the pause"
        );
        assert_eq!(l.row_now(&b).state, vilago_core::State::Open);
        assert!(crate::paused::ask(
            &l.i.home,
            &l.i.st.registry,
            &l.key,
            crate::paused::Want::Resume
        ));
        assert_eq!(l.done().await, ids(&[&a, &b]));
    }

    /// **A row whose provider entry is held waits on the hold, unclaimed**
    /// (#2256 PR 2, D3's holds; #957 PR 2): no slot, nothing asked, kept by
    /// the hold for its reset to hand back, and its chat hears what a held
    /// job's chat hears. Before, its turn claimed it and stopped.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_row_on_a_held_entry_waits_on_the_hold_unclaimed() {
        let l = lane("lane-held").await;
        std::fs::write(
            l.i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let e = crate::holds::Entry {
            paid_by: None,
            name: "local".into(),
        };
        let r = vilago_core::Refused {
            service: vilago_core::Service::Claude,
            kind: vilago_core::Kind::UsageLimit,
            until: Some(vilago_core::now() + 3600),
            raw: "x".into(),
        };
        crate::holds::record(&l.i.home, &e, Err(&r), vilago_core::now());
        let a = l.row("a.md");
        l.hand(&[&a]);
        let said = said_in(&l, &l.seat, "waits for").await;
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(
            said[0].starts_with("[q1] \"a.md\" waits for Claude's usage limit to reset"),
            "{said:?}"
        );
        assert!(crate::holds::held_rows(&l.i.home).contains(&a.0));
        assert_eq!(l.row_now(&a).state, vilago_core::State::Open, "claimed");
        assert!(slots::running(&l.i.home).is_empty());
        assert_eq!(l.done().await, Vec::<String>::new(), "asked while held");
    }

    /// **A next step takes a slot, before the rows of its chat** (#2256 PR
    /// 2, D3): queued while a row runs, it runs when that ends, ahead of the
    /// row handed before it, and the row waits for it, as on the lane.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_next_step_takes_a_slot_before_the_rows_of_its_chat() {
        let l = lane("lane-next-step").await;
        let first = l.row("first.md");
        l.running(&first).await;
        let then = l.row("then.md");
        l.hand(&[&then]);
        let (go, gone) = tokio::sync::oneshot::channel::<()>();
        let order = l.order.clone();
        dispatcher::queue_step(
            &l.i.home,
            &l.key,
            &l.seat,
            OwedWork::on(&l.i.home, &l.key),
            Box::new(move || {
                Box::pin(async move {
                    order.seen.lock().unwrap().push("next".into());
                    let _ = gone.await;
                })
            }),
        );
        l.let_go.send(()).unwrap();
        let until = std::time::Instant::now() + WITHIN;
        while !slots::running(&l.i.home)
            .iter()
            .any(|r| r.row.0.starts_with("|next ") && r.room == l.seat)
        {
            assert!(
                std::time::Instant::now() < until,
                "the next step took no slot"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            l.so_far(Duration::from_millis(300)).await,
            vec![first.0.clone(), "next".to_string()],
            "the row went before the next step, or beside it"
        );
        go.send(()).unwrap();
        assert_eq!(
            l.done().await,
            vec![first.0.clone(), "next".to_string(), then.0.clone()]
        );
    }
}

/// **A work turn that stalled carries its row on, whatever stalled it**
/// (#1816): stopped at its ceiling, or its `task_act` withheld, as a spent
/// tool budget does (#1646), on one count, then the row waits for its
/// person.
#[cfg(test)]
mod a_stalled_turns_row {
    use super::*;
    use vilago_core::task::{Pointer, State, Tasks, Verb};
    use vilago_core::test_support::scratch;
    use vilago_core::{Party, TaskAct};

    fn key() -> InstanceKey {
        InstanceKey::new("yuki", "j8")
    }

    fn j8() -> Party {
        Party::Agent { instance: key() }
    }

    /// A row of j8's, Claimed, in `crew`, noted once by j8.
    fn claimed(home: &Path) -> (Tasks, ConvId, vilago_core::TaskId) {
        let t = Tasks::open(home).unwrap();
        let conv = ConvId("crew".into());
        let id = t
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(j8()),
                verb: Verb::Do,
                pointer: Pointer::new("src/board.rs").unwrap(),
                to: j8(),
                ..Default::default()
            })
            .unwrap()
            .id;
        t.append(&id, &conv, Some(j8()), TaskAct::Claimed).unwrap();
        t.append(
            &id,
            &conv,
            Some(j8()),
            TaskAct::Noted {
                text: "board.rs half done".into(),
            },
        )
        .unwrap();
        (t, conv, id)
    }

    fn carry(
        home: &Path,
        t: &Tasks,
        conv: &ConvId,
        id: &vilago_core::TaskId,
        s: Stall,
    ) -> Carrying {
        let row = t.row(id).unwrap().unwrap();
        carries_on(home, t, &key(), id, conv, Some(&row), Some(s), None, 7).unwrap()
    }

    /// **Which stall** (#1816): none after a stop, a hold or a decline;
    /// the ceiling, then a withheld `task_act`, then a spent budget.
    #[test]
    fn which_stall_a_turn_came_to() {
        assert_eq!(
            stalled(true, true, true, true),
            None,
            "stopped, held or declined"
        );
        assert_eq!(stalled(false, true, false, true), Some(Stall::Ceiling));
        assert_eq!(stalled(false, false, true, true), Some(Stall::Withheld));
        assert_eq!(stalled(false, false, false, true), Some(Stall::Spent));
        assert_eq!(
            stalled(false, false, false, false),
            None,
            "it ended as it chose"
        );
    }

    /// **Stopped at its ceiling, it carries on, told why** (#1816), up to
    /// three times; then it waits for its person, with its agent's last
    /// note, not the harness's.
    #[test]
    fn a_ceiling_stop_carries_on_then_waits() {
        let home = scratch("stall-ceiling");
        let (t, conv, id) = claimed(&home);
        for n in 1..=CONTINUATIONS {
            let c = carry(&home, &t, &conv, &id, Stall::Ceiling);
            assert!(matches!(c, Carrying::On(m, Stall::Ceiling) if m == n));
            let row = t.row(&id).unwrap().unwrap();
            let last = row.notes.last().unwrap();
            assert!(last.by.is_none(), "the harness's");
            assert_eq!(
                last.text,
                format!(
                    "The last turn on this was stopped at the time limit for one turn. This one \
                     carries on from the notes before this ({n} of 3); move the row when it's done."
                )
            );
            let Some(EventKind::Decision { what, .. }) = c.said(&key(), &id) else {
                panic!("said nothing")
            };
            assert_eq!(
                what,
                format!(
                    "yuki/j8 reached the time limit for one turn on {}, so its next turn picks \
                     up from its notes ({n} of 3)",
                    id.0
                )
            );
        }
        let c = carry(&home, &t, &conv, &id, Stall::Ceiling);
        assert!(matches!(c, Carrying::Waited(_, Stall::Ceiling)));
        let row = t.row(&id).unwrap().unwrap();
        let waiting = row.waiting.expect("waiting for its person");
        assert_eq!(
            waiting.what,
            "The last 4 turns on this ended unfinished, the last at the time limit for one \
             turn, so it's waiting for you. Last noted: board.rs half done Reply to carry on."
        );
    }

    /// **Its `task_act` withheld, it carries on, told why** (#1816), on the
    /// same count as the other stalls.
    #[test]
    fn a_withheld_task_act_carries_on_on_the_same_count() {
        let home = scratch("stall-withheld");
        let (t, conv, id) = claimed(&home);
        assert!(matches!(
            carry(&home, &t, &conv, &id, Stall::Spent),
            Carrying::On(1, _)
        ));
        let c = carry(&home, &t, &conv, &id, Stall::Withheld);
        assert!(matches!(c, Carrying::On(2, Stall::Withheld)));
        let row = t.row(&id).unwrap().unwrap();
        assert_eq!(
            row.notes.last().unwrap().text,
            "The last turn on this couldn't record its work: task_act was refused three times \
             running for one reason and withheld for the rest of that turn. This one carries on \
             from the notes before this (2 of 3); move the row when it's done."
        );
        assert!(matches!(
            carry(&home, &t, &conv, &id, Stall::Ceiling),
            Carrying::On(3, _)
        ));
        let c = carry(&home, &t, &conv, &id, Stall::Withheld);
        assert!(matches!(c, Carrying::Waited(_, Stall::Withheld)));
        let waiting = t.row(&id).unwrap().unwrap().waiting.expect("waiting");
        assert!(
            waiting.what.starts_with(
                "The last 4 turns on this ended unfinished, the last unable to record its work"
            ),
            "{}",
            waiting.what
        );
    }

    /// **The tools' record says it** (#1816): a turn whose `task_act` was
    /// withheld is read once, and only that turn.
    #[test]
    fn a_withheld_act_is_said_once_for_its_own_turn() {
        let home = scratch("stall-said-once");
        let (a, b) = (
            vilago_core::TurnId::generated("work"),
            vilago_core::TurnId::generated("work"),
        );
        withheld_act(&home, &a);
        assert!(!act_was_withheld(&home, &b));
        assert!(act_was_withheld(&home, &a));
        assert!(!act_was_withheld(&home, &a), "once");
    }

    /// Not Claimed by it, nothing carries on, and the count starts again.
    #[test]
    fn a_row_it_ended_isnt_carried_on() {
        let home = scratch("stall-ended");
        let (t, conv, id) = claimed(&home);
        assert!(matches!(
            carry(&home, &t, &conv, &id, Stall::Ceiling),
            Carrying::On(1, _)
        ));
        t.append(
            &id,
            &conv,
            Some(j8()),
            TaskAct::Closed {
                note: Some("done".into()),
                files: Vec::new(),
                decided: false,
                links: Vec::new(),
            },
        )
        .unwrap();
        let row = t.row(&id).unwrap().unwrap();
        assert_eq!(row.state, State::Closed);
        assert!(matches!(
            carry(&home, &t, &conv, &id, Stall::Ceiling),
            Carrying::No
        ));
    }
}

/// **What a work turn was seen to do** (#1821).
#[cfg(test)]
mod what_a_turn_was_seen_to_do {
    use super::*;
    use serde_json::json;
    use vilago_tools::Outcome;

    fn ok(s: &str) -> Outcome {
        Outcome::Ok(s.into())
    }

    /// Its last five commands with how they ended, the files it wrote, and
    /// the rest by tool, most first.
    #[test]
    fn its_commands_files_and_the_rest() {
        let mut s = TurnSeen::default();
        assert_eq!(s.said(true), None, "nothing seen");
        assert_eq!(s.said(false), None, "nothing seen");
        for n in 1..=6 {
            s.saw(
                "run",
                &json!({"command": format!("step {n}")}),
                &ok("[exit 0]\nfine"),
            );
        }
        s.saw(
            "run",
            &json!({"command": "cargo test\nsecond line"}),
            &Outcome::Failed {
                reason: "boom".into(),
            },
        );
        s.saw(
            "write_file",
            &json!({"path": "docs/plan.md", "text": "x"}),
            &ok("wrote"),
        );
        s.saw(
            "write_file",
            &json!({"path": "src/a.rs", "text": "x"}),
            &ok("wrote"),
        );
        s.saw(
            "write_file",
            &json!({"path": "docs/plan.md", "text": "y"}),
            &ok("wrote"),
        );
        s.saw(
            "write_file",
            &json!({"path": "nope.md"}),
            &Outcome::Refused {
                reason: "no".into(),
            },
        );
        for _ in 0..3 {
            s.saw("read_file", &json!({"path": "a"}), &ok("…"));
        }
        s.saw("note", &json!({}), &ok("noted"));
        assert_eq!(
            s.said(true).unwrap(),
            "What the harness saw it do: ran `step 3` [exit 0]; ran `step 4` [exit 0]; ran \
             `step 5` [exit 0]; ran `step 6` [exit 0]; ran `cargo test` [failed]; wrote src/a.rs, \
             docs/plan.md; 5 other calls (read_file 3, note 1, write_file 1)."
        );
        // **Elsewhere, its calls by tool alone** (j2 on #1834).
        assert_eq!(
            s.said(false).unwrap(),
            "What the harness saw it do: 15 calls (run 7, write_file 4, read_file 3, note 1)."
        );
    }

    /// What looks like a secret isn't shown, and a long line is cut.
    #[test]
    fn what_looks_like_a_secret_is_masked() {
        assert_eq!(
            masked("GH_TOKEN=ghp_abc gh pr list"),
            "GH_TOKEN=… gh pr list"
        );
        assert_eq!(
            masked("curl -H \"Authorization: Bearer abc.def\" https://x"),
            "curl -H \"Authorization: … abc.def\" https://x"
        );
        assert_eq!(
            masked("echo sk0123456789abcdefghijklmnop done"),
            "echo … done"
        );
        assert_eq!(masked("ls src/vilago/tests"), "ls src/vilago/tests");
        let long = masked(&"ab ".repeat(60));
        assert_eq!(long.chars().count(), 101, "{long}");
        assert!(long.ends_with('…'));
    }

    /// **Kept for a turn being seen, and said once**: another turn's calls,
    /// an answer's, aren't kept.
    #[test]
    fn kept_for_a_work_turn_and_said_once() {
        let home = vilago_core::test_support::scratch("seen-once");
        let (work, other) = (
            vilago_core::TurnId::generated("work"),
            vilago_core::TurnId::generated("answer"),
        );
        seeing(&home, &work);
        saw(
            &home,
            &work,
            "run",
            &json!({"command": "make"}),
            &ok("[exit 0]"),
        );
        saw(
            &home,
            &other,
            "run",
            &json!({"command": "ls"}),
            &ok("[exit 0]"),
        );
        assert_eq!(
            what_it_did(&home, &work)
                .and_then(|s| s.said(true))
                .as_deref(),
            Some("What the harness saw it do: ran `make` [exit 0].")
        );
        assert!(what_it_did(&home, &work).is_none(), "once");
        assert!(what_it_did(&home, &other).is_none(), "never seen");
    }

    /// **On the row with the carry-on line** (#1821), for a stopped turn.
    #[test]
    fn a_stopped_turns_row_carries_what_it_was_seen_to_do() {
        use vilago_core::{Party, TaskAct};
        let home = vilago_core::test_support::scratch("seen-on-the-row");
        let t = vilago_core::Tasks::open(&home).unwrap();
        let key = InstanceKey::new("yuki", "j8");
        let me = Party::Agent {
            instance: key.clone(),
        };
        let conv = ConvId("crew".into());
        let id = t
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(me.clone()),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("src/board.rs").unwrap(),
                to: me.clone(),
                ..Default::default()
            })
            .unwrap()
            .id;
        t.append(&id, &conv, Some(me), TaskAct::Claimed).unwrap();
        let row = t.row(&id).unwrap().unwrap();
        let did = Some("What the harness saw it do: ran `make` [exit 0].".to_string());
        let c = carries_on(
            &home,
            &t,
            &key,
            &id,
            &conv,
            Some(&row),
            Some(Stall::Ceiling),
            did,
            7,
        )
        .unwrap();
        assert!(matches!(c, Carrying::On(1, Stall::Ceiling)));
        let note = t
            .row(&id)
            .unwrap()
            .unwrap()
            .notes
            .last()
            .unwrap()
            .text
            .clone();
        assert!(
            note.starts_with("The last turn on this was stopped at the time limit for one turn.")
                && note.ends_with("\n\nWhat the harness saw it do: ran `make` [exit 0]."),
            "{note}"
        );
    }
}
