//! **When a row ends, the room's agents take their next steps** (#884 PR 2).
//!
//! A finished row is still news on the card and the seat timeline
//! (`TaskAct::wakes`, `rung_for`). For agents it is also a round here:
//! - the agent who asked for the row, and every agent seated in its room,
//!   are asked one after another whether a next step is theirs
//!   (`Phase::Check`);
//! - each that says yes gets one turn on the board (`Phase::NextStep`), on
//!   its own work lane for the room.
//!
//! Rounds are per room and per person the rows are for, on a lane of their
//! own per room, so they never hold the room's chat lane. An end that comes
//! while its round is still waiting to start joins it. `next-steps.json`
//! records which ends' rounds have begun, so each runs once, and boot runs
//! the ones that never began.

use crate::accounts::AccountMap;
use crate::rooms::InRoom;
use crate::serve::recording_a_panic;
use crate::state::State;
use crate::turn::take_turn_bounded;
use crate::turn_types::Phase;
use crate::turn_types::Turn;
use anyhow::Result;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use vilago_core::json;
use vilago_core::Actor;
use vilago_core::ConvId;
use vilago_core::EventKind;
use vilago_core::InstanceKey;
use vilago_core::Timeline;
use vilago_home::here::Here;
use vilago_tools::Requester;

/// `next-steps.json`: which ends' rounds have begun (LLD "Restart").
pub(crate) fn next_steps(home: &Path) -> json::Store<vilago_core::NextSteps> {
    json::Store::new(home.join("next-steps.json"))
}

/// **The ends waiting for their round to start**, by home, room and whose
/// round it is. An end that comes while its round is still here joins it.
/// The round takes the entry when it starts, so a later end starts the next.
#[allow(clippy::type_complexity)]
fn waiting_ends(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::BTreeMap<(PathBuf, ConvId, String), Vec<u64>>> {
    &state(home).waiting
}

/// **One round at a time per room**, beside the room's chat lane and never
/// on it.
fn round_lanes(home: &Path) -> &'static vilago_core::held::KeyedLocks<(PathBuf, ConvId)> {
    &state(home).lanes
}

/// Rounds queued or running, by home. In memory, as `OWED_WORK` is: a
/// restart has none, and boot finds what they had not begun.
fn owed_rounds(home: &Path) -> &'static vilago_core::held::Held<PathBuf> {
    &state(home).owed
}

/// **This module's state, the install's** (#1667, step 2 of #1661): what were
/// statics keyed by home, each read through its install now, its key as
/// before.
#[derive(Default)]
#[allow(clippy::type_complexity)]
struct RoundState {
    /// [`waiting_ends`].
    waiting: std::sync::Mutex<std::collections::BTreeMap<(PathBuf, ConvId, String), Vec<u64>>>,
    /// [`round_lanes`].
    lanes: vilago_core::held::KeyedLocks<(PathBuf, ConvId)>,
    /// [`owed_rounds`].
    owed: vilago_core::held::Held<PathBuf>,
    /// [`ceilings`].
    #[cfg(test)]
    ceilings: std::sync::Mutex<std::collections::BTreeMap<PathBuf, usize>>,
}

/// `home`'s [`RoundState`].
fn state(home: &Path) -> &'static RoundState {
    vilago_core::install::Install::of(home).get::<RoundState>()
}

/// **A round for each end in `batch`** (#884 PR 2), called by
/// `deliver_wakes_inner` after the wakes and by boot. Returns at once: each
/// round runs on its own, so the wake pass waits for no model call.
pub(crate) fn queue(
    home: &Path,
    accounts: &AccountMap,
    st: &State,
    batch: &[vilago_core::Transition],
    rows: &[vilago_core::Row],
) {
    // **Recorded before the wake cursor moves past them** (the final review),
    // so boot can tell an end this harness owes from one an older harness
    // went past.
    //
    // **Each in its row's chat** -- or, for a pair's row, which has none, in
    // the seat of the agent that gave it (#1022 PR 6, the final review's
    // I5). One a person gave from their card has nobody to ask, and no round.
    let room_of = |row: &vilago_core::Row| -> Option<ConvId> {
        if row.origin.people().is_none() {
            return Some(row.origin.clone());
        }
        match &row.poster {
            Some(vilago_core::Party::Agent { instance }) => {
                crate::rooms::seat_of(&st.registry, instance)
            }
            _ => None,
        }
    };
    // **A stop starts no round** (#1296, step 5): its agent stopped it for
    // its person and raised what they want now. Marked begun here, so an
    // older build's pass, which reads a plain cancel, starts none either.
    let stops: Vec<u64> = batch
        .iter()
        .filter(|t| t.act.is_a_stop())
        .map(|t| t.seq)
        .collect();
    if !stops.is_empty() {
        if let Err(e) = next_steps(home).update(|n| n.mark_begun(&stops)) {
            eprintln!("vilago: could not mark the stops begun: {e:#}");
        }
    }
    let ended: Vec<(&vilago_core::Transition, &vilago_core::Row, ConvId)> = batch
        .iter()
        .filter(|t| vilago_core::starts_a_round(t, rows))
        .filter_map(|t| {
            let row = rows.iter().find(|r| r.id == t.id)?;
            Some((t, row, room_of(row)?))
        })
        .collect();
    let ends: Vec<u64> = ended.iter().map(|(t, _, _)| t.seq).collect();
    if ends.is_empty() {
        return;
    }
    if let Err(e) = next_steps(home).update(|n| n.note_queued(&ends)) {
        eprintln!("vilago: could not note the rounds queued: {e:#}");
    }
    for (t, row, room) in ended {
        let key = (home.to_path_buf(), room, vilago_core::whose_round(row));
        {
            let mut waiting = waiting_ends(home).lock().unwrap_or_else(|e| e.into_inner());
            if let Some(seqs) = waiting.get_mut(&key) {
                if !seqs.contains(&t.seq) {
                    seqs.push(t.seq);
                }
                continue;
            }
            waiting.insert(key.clone(), vec![t.seq]);
        }
        let owed = owed_rounds(home).hold(home.to_path_buf());
        let (accounts, st) = (accounts.clone(), Arc::new(st.clone()));
        tokio::spawn(async move {
            let _owed = owed;
            let (home, room) = (key.0.clone(), key.1.clone());
            let _lane = round_lanes(&home).lock((home.clone(), room.clone())).await;
            let seqs = waiting_ends(&home)
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key)
                .unwrap_or_default();
            if let Err(e) = run_round(&home, &accounts, &st, &room, &seqs).await {
                eprintln!("vilago: the round in {} could not run: {e:#}", room.0);
            }
        });
    }
}

/// **At boot, every end this harness queued whose round never began gets
/// it** (LLD "Restart"; the final review), folded as an end from the wake
/// pass is. The first boot with rounds starts at the store's tip, so history
/// is never replayed, and an end an older harness's pass went past -- rolled
/// back and forward again -- is not replayed either. An end no pass has
/// reached is left to the first one. A round that began and died with the
/// process is not run again.
pub(crate) fn at_boot(at: Here<'_>) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let tasks = vilago_core::Tasks::open(home)?;
    // **A sweep** (#1022): the next steps owed since before the restart.
    let vilago_core::Swept { all, rows } = tasks.sweep(vilago_core::Sweep::Boot)?;
    let tip = tasks.tip()?;
    // The cursor first: a pass records what it queued before moving it.
    let passed = crate::board::wake_cursor(home).load();
    let owed = next_steps(home).update(|n| n.at_boot(tip, passed, &all, &rows))?;
    let ends: Vec<vilago_core::Transition> = all
        .iter()
        .filter(|t| owed.contains(&t.seq))
        .cloned()
        .collect();
    if !ends.is_empty() {
        println!(
            "vilago: {} rows ended with no round begun; running them now",
            ends.len()
        );
    }
    queue(home, accounts, st, &ends, &rows);
    Ok(())
}

/// What one agent made of its check.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Said {
    /// It will take this step.
    Will(String),
    Passed,
    /// Held by a provider limit (#957): not asked, or held as it was asked.
    SatOut,
    /// Its check failed, timed out or panicked.
    Unasked,
}

/// **The round's line on the room's timeline** (LLD "The turn"): "after
/// t351: j3 will merge #855; j1 passed; j2 sat out (held)".
pub(crate) fn round_record(ended: &[vilago_core::TaskId], said: &[(String, Said)]) -> String {
    let ids: Vec<&str> = ended.iter().map(|t| t.0.as_str()).collect();
    let each: Vec<String> = said
        .iter()
        .map(|(a, s)| match s {
            Said::Will(line) => format!("{a} will {line}"),
            Said::Passed => format!("{a} passed"),
            Said::SatOut => format!("{a} sat out (held)"),
            Said::Unasked => format!("{a} could not be asked"),
        })
        .collect();
    format!("after {}: {}", ids.join(", "), each.join("; "))
}

/// **One round** (LLD "When a round runs"):
/// 1. its ends are read again and marked begun, so the round runs at most
///    once; an end reopened since is dropped;
/// 2. who is seated in the room is read;
/// 3. each agent asked is checked in turn, and the round is recorded.
async fn run_round(
    home: &Path,
    accounts: &AccountMap,
    st: &Arc<State>,
    room: &ConvId,
    seqs: &[u64],
) -> Result<()> {
    let tasks = vilago_core::Tasks::open(home)?;
    // **A sweep** (#1022): which ends start the round, and how long its
    // chain has run. What each agent is shown is filtered below.
    let vilago_core::Swept { all, rows } = tasks.sweep(vilago_core::Sweep::NextSteps)?;
    // **Marked before anything is asked**: a check that dies with the
    // process is lost, as a work turn is (LLD "Restart").
    let mine = next_steps(home).update(|n| n.claim(seqs, &all, &rows))?;
    let mut outcomes: Vec<(vilago_core::Transition, vilago_core::Row)> = Vec::new();
    for seq in mine {
        let Some(t) = all.iter().find(|t| t.seq == seq) else {
            continue;
        };
        let Some(row) = rows.iter().find(|r| r.id == t.id) else {
            continue;
        };
        if vilago_core::still_ended(t, &all) {
            outcomes.push((t.clone(), row.clone()));
        }
    }
    if outcomes.is_empty() {
        return Ok(());
    }
    // **No round in a silent room** (#971; Yuki, 2026-10-20: "Drop it"): its
    // ends are marked begun above, so what ended while somebody there was
    // unidentified isn't followed up afterwards, as nothing said then is
    // answered.
    if let Some(why) = silent_room(accounts, st, room).await {
        Timeline::open(home, room)?.append(
            Actor::Harness,
            None,
            EventKind::Decision {
                what: "no next step here".into(),
                reason: format!("{why}, so no new work starts here (#971)"),
            },
        )?;
        return Ok(());
    }
    let outcomes = held_to_the_ceiling(Here::new(home, accounts, st), room, &all, outcomes).await;
    if outcomes.is_empty() {
        return Ok(());
    }
    let seated = seated_in(Here::new(home, accounts, st), room, &outcomes).await;
    let ends: Vec<&vilago_core::Transition> = outcomes.iter().map(|(t, _)| t).collect();
    let asked = vilago_core::who_is_asked(&ends, &seated, &all, &rows);
    // Nobody left to ask: no round, and nothing to record.
    if asked.is_empty() {
        return Ok(());
    }
    let raised: Vec<Vec<vilago_core::Row>> = outcomes
        .iter()
        .map(|(t, _)| {
            vilago_core::raised_within(&all, &t.id)
                .iter()
                .filter_map(|id| rows.iter().find(|r| r.id == *id).cloned())
                .collect()
        })
        .collect();
    let mut said: Vec<(vilago_core::InstanceKey, Said)> = Vec::new();
    for key in asked {
        let Some(inst) = st
            .registry
            .instances
            .iter()
            .find(|i| i.key() == key)
            .cloned()
        else {
            continue;
        };
        // **A held agent sits out** (#957; Yuki, 2026-10-11).
        if crate::holds::sits_out(home, &inst) {
            said.push((key.clone(), Said::SatOut));
            continue;
        }
        // **Nor an envoy in a group it isn't for** (#971 dedicated envoys;
        // the final review's I3): it reads nothing there, so it isn't asked.
        if crate::envoy_group::kept_out_of(accounts, &st.registry, &inst, room).await {
            continue;
        }
        // **Only envoys follow up a visitor's task** (#971 PR 4b): one round
        // carries one requester's rows (`whose_round`).
        if outcomes[0]
            .1
            .for_whom
            .as_ref()
            .is_some_and(vilago_core::ForWhom::is_a_strangers)
            && !st.registry.is_envoy(&key)
        {
            continue;
        }
        let me = vilago_core::Party::Agent {
            instance: key.clone(),
        };
        let own_open: Vec<vilago_core::Row> = rows
            .iter()
            .filter(|r| r.addressee == me && r.origin == *room && !r.state.is_terminal())
            .cloned()
            .collect();
        // With whose agent said it (#1025): another person's agent's words
        // are quoted to this one.
        let earlier: Vec<(vilago_core::InstanceKey, String)> = said
            .iter()
            .filter_map(|(k, s)| match s {
                Said::Will(l) => Some((k.clone(), l.clone())),
                _ => None,
            })
            .collect();
        // **The round's person's authority** (LLD "The turn"): one round
        // carries one person's rows.
        let requester = crate::work::authority_for(&None, &outcomes[0].1, &key, &st.registry);
        let unattended = crate::work::unattended_by_its_row(&outcomes[0].1);
        let mut answer: Option<Result<(String, String)>> = None;
        recording_a_panic(home, Some(room), &key, async {
            answer = Some(
                check(
                    Here::new(home, accounts, st),
                    &inst,
                    room,
                    &requester,
                    unattended,
                    &outcomes,
                    &raised,
                    &earlier,
                    &own_open,
                )
                .await,
            );
        })
        .await;
        match answer {
            Some(Ok((context, reply))) => match crate::prompt::read_check(&reply) {
                Some(line) => {
                    // **A yes is a turn, queued; the checks go on** (LLD "The turn").
                    queue_next_step(NextStep {
                        home: home.to_path_buf(),
                        accounts: accounts.clone(),
                        st: Arc::clone(st),
                        key: key.clone(),
                        room: room.clone(),
                        requester: requester.clone(),
                        asked_by: outcomes[0].1.asked_by().cloned(),
                        unattended,
                        follows: outcomes.iter().map(|(t, _)| t.id.clone()).collect(),
                        prompt: crate::prompt::next_step_text(&context, &line),
                        line: line.clone(),
                    });
                    said.push((key.clone(), Said::Will(line)));
                }
                None => said.push((key.clone(), Said::Passed)),
            },
            Some(Err(e)) if e.downcast_ref::<crate::holds::Held>().is_some() => {
                said.push((key.clone(), Said::SatOut))
            }
            Some(Err(e)) => {
                eprintln!("vilago: {key} could not be asked about its next step: {e:#}");
                said.push((key.clone(), Said::Unasked));
            }
            None => said.push((key.clone(), Said::Unasked)),
        }
    }
    let ids: Vec<vilago_core::TaskId> = outcomes.iter().map(|(t, _)| t.id.clone()).collect();
    Timeline::open(home, room)?.append(
        Actor::Harness,
        None,
        EventKind::Decision {
            what: round_record(
                &ids,
                &said
                    .iter()
                    .map(|(k, s)| (k.agent.0.clone(), s.clone()))
                    .collect::<Vec<_>>(),
            ),
            reason: "a row here ended, so its agents were asked whether a next step is theirs"
                .into(),
        },
    )?;
    Ok(())
}

/// **How many steps with no person a chain may take here**: 100
/// (`NEXT_STEPS_BEFORE_A_PERSON`), or a test's own for its home.
fn ceiling(_home: &Path) -> usize {
    #[cfg(test)]
    if let Some(n) = ceilings(_home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(_home)
    {
        return *n;
    }
    vilago_core::NEXT_STEPS_BEFORE_A_PERSON
}

/// A test's own ceiling for its home, so a chain stops in three rounds.
#[cfg(test)]
pub(crate) fn ceilings(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::BTreeMap<PathBuf, usize>> {
    &state(home).ceilings
}

/// **The ceiling's line** (LLD "The chain ceiling").
pub(crate) fn ceiling_line(n: usize, row: &vilago_core::Row) -> String {
    format!(
        "Work here has gone {n} steps without you, most recently {} ({}). Nothing more starts \
         on its own until you move one of these rows.",
        row.id.0,
        row.headline()
    )
}

/// **Ends already at the ceiling start nothing** (LLD "The chain ceiling";
/// ruling 4). The room's card says so once per row, and its timeline records
/// it; nothing else is spent.
async fn held_to_the_ceiling(
    at: Here<'_>,
    room: &ConvId,
    all: &[vilago_core::Transition],
    outcomes: Vec<(vilago_core::Transition, vilago_core::Row)>,
) -> Vec<(vilago_core::Transition, vilago_core::Row)> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let n = ceiling(home);
    let (stopped, go): (Vec<_>, Vec<_>) = outcomes
        .into_iter()
        .partition(|(t, _)| vilago_core::steps_since_a_person(all, &t.id) >= n);
    for (_, row) in &stopped {
        let first = next_steps(home)
            .update(|s| s.said_at_ceiling.insert(row.id.clone()))
            .unwrap_or(false);
        if !first {
            continue;
        }
        let line = ceiling_line(n, row);
        let moved = vilago_board::Move {
            line: line.clone(),
            anchor: format!("index.html#row-{}", row.id.0),
        };
        if let Err(e) = crate::board::refresh_board(home, accounts, st, room, &[moved]).await {
            eprintln!("vilago: could not say the ceiling in {}: {e:#}", room.0);
        }
        if let Ok(tl) = Timeline::open(home, room) {
            let _ = tl.append(
                Actor::Harness,
                None,
                EventKind::Decision {
                    what: format!("no round after {}", row.id.0),
                    reason: line,
                },
            );
        }
    }
    go
}

/// **One agent's next step, as its check left it** (LLD "The turn").
pub(crate) struct NextStep {
    pub(crate) home: PathBuf,
    pub(crate) accounts: AccountMap,
    pub(crate) st: Arc<State>,
    pub(crate) key: InstanceKey,
    pub(crate) room: ConvId,
    pub(crate) requester: Requester,
    /// The visitor its round's rows are for (#971 PR 4b).
    pub(crate) asked_by: Option<vilago_core::AskedBy>,
    pub(crate) unattended: bool,
    /// The round's ends, which a row raised in the turn records.
    pub(crate) follows: Vec<vilago_core::TaskId>,
    pub(crate) prompt: String,
    /// What it said it will do, for its record.
    pub(crate) line: String,
}

/// **Queue a next step in its agent's queue for the room** (LLD "The
/// turn"; #2256 PR 2): before the rows waiting there and behind what it is
/// doing there, on a slot of its own, beside its other rooms and the other
/// agents (`work::dispatcher`). The round does not wait for it.
fn queue_next_step(n: NextStep) {
    // Owed from here, as a handed row is, so the sweep sees the agent busy.
    let owed = crate::work::OwedWork::on(&n.home, &n.key);
    let (home, key, room) = (n.home.clone(), n.key.clone(), n.room.clone());
    crate::work::dispatcher::queue_step(
        &home,
        &key,
        &room,
        owed,
        Box::new(move || {
            Box::pin(async move {
                recording_a_panic(&n.home, Some(&n.room), &n.key, async {
                    if let Err(e) = next_step_turn(&n).await {
                        eprintln!(
                            "vilago: {} could not take its next step in {}: {e:#}",
                            n.key, n.room.0
                        );
                    }
                })
                .await;
            })
        }),
    );
}

/// **The turn itself** (LLD "The turn"): a work turn's tools, the round's
/// context and its own line, and nothing it writes reaches the chat. Rows
/// it gives itself are handed out as an answering turn's are (#t224).
async fn next_step_turn(n: &NextStep) -> Result<()> {
    let Some(inst) =
        n.st.registry
            .instances
            .iter()
            .find(|i| i.key() == n.key)
            .cloned()
    else {
        return Ok(());
    };
    // **And none queued before the room turned silent** (#971): dropped.
    if let Some(why) = silent_room(&n.accounts, &n.st, &n.room).await {
        println!(
            "vilago: {}'s next step in {} is dropped: {why}",
            n.key, n.room.0
        );
        return Ok(());
    }
    // **And none for an envoy in a group it isn't for** (#971 dedicated
    // envoys; the final review's I3): dropped.
    if crate::envoy_group::kept_out_of(&n.accounts, &n.st.registry, &inst, &n.room).await {
        println!(
            "vilago: {}'s next step in {} is dropped: {}",
            n.key,
            n.room.0,
            crate::envoy_group::NOT_ITS_GROUP
        );
        return Ok(());
    }
    let since = vilago_core::Tasks::open(&n.home)?.tip()?;
    let phase = Phase::NextStep {
        follows: n.follows.clone(),
    };
    let mut room = InRoom::read(
        vilago_home::here::Here::new(&n.home, &n.accounts, &n.st),
        &inst,
        &n.room,
    )
    .await;
    room.asked_by = n.asked_by.clone();
    // **The room's record only where it is seated** (#123), as a work turn.
    let seated = room.member_of.contains(&n.room) && room.admits(&inst.human);
    let tail = if seated {
        Timeline::open(&n.home, &n.room)?.conversation_tail(crate::TURN_WINDOW)?
    } else {
        Vec::new()
    };
    let conv_name = match n.accounts.get(&inst.account) {
        Some(ctx) => crate::rooms::conv_name_on(ctx, &n.st.registry, &n.room).await,
        None => n.room.0.clone(),
    };
    // **Not while an update waits** (#1637): this step's turn waits for it.
    crate::updating::wait_out(&n.home).await;
    if !crate::paused::wait_out(&n.home, &n.key).await {
        return Ok(());
    }
    let _in_flight = crate::work::InFlight::mark(&n.home, &n.key.agent);
    let outcome = take_turn_bounded(Turn {
        room: room
            .for_phase(&n.accounts, &n.st, &inst, &n.room, &phase)
            .await,
        home: &n.home,
        key: &n.key,
        conv: &n.room,
        conv_name: &conv_name,
        turn: vilago_core::TurnId::generated("next"),
        requester: n.requester.clone(),
        unattended: n.unattended,
        tail: &tail,
        offer: false,
        prompt: Some(n.prompt.clone()),
        phase,
        activity: Arc::new(std::sync::Mutex::new(vilago_core::activity::State::armed(
            std::time::Instant::now(),
            crate::turn_spawned::turn_seed(),
        ))),
    })
    .await;
    // **Its record is the agent's own, in its seat** (ruling 8), where a
    // work turn's outcome goes.
    let ids: Vec<&str> = n.follows.iter().map(|t| t.0.as_str()).collect();
    let seat = crate::rooms::seat_of(&n.st.registry, &n.key).unwrap_or_else(|| n.room.clone());
    Timeline::open(&n.home, &seat)?.append(
        Actor::Harness,
        None,
        EventKind::Decision {
            what: format!("{} took its next step after {}", n.key, ids.join(", ")),
            reason: match &outcome {
                Ok(_) => format!("it said it will {}", n.line),
                Err(e) => format!("it said it will {}, and the turn stopped: {e:#}", n.line),
            },
        },
    )?;
    crate::work::start_work(
        crate::work::Work {
            handed_on: false,
            home: n.home.clone(),
            accounts: n.accounts.clone(),
            st: Arc::clone(&n.st),
            key: n.key.clone(),
            requester: Some(n.requester.clone()),
            unattended: n.unattended,
        },
        since,
    );
    // **Bounded, as a work turn's are** (#868); the tick carries out what
    // is cut.
    let after = tokio::time::timeout(crate::work::post_turn_ceiling(&n.home), async {
        crate::drains::carry_out_what_turns_asked(
            Here::new(&n.home, &n.accounts, &n.st),
            &format!("after {}'s next step", n.key),
        )
        .await;
        crate::work::deliver_wakes(&n.home, &n.accounts, &n.st).await
    })
    .await;
    match after {
        Ok(done) => done,
        Err(_) => {
            eprintln!(
                "vilago: {}'s steps after its next step were cut; the tick carries them out",
                n.key
            );
            Ok(())
        }
    }
}

/// **One agent's check** (LLD "The check"): the round as this agent may see
/// it, and the one question. Returns the round's context, for its next
/// step, and the reply.
#[allow(clippy::too_many_arguments)]
async fn check(
    at: Here<'_>,
    inst: &vilago_core::Instance,
    room: &ConvId,
    requester: &Requester,
    unattended: bool,
    outcomes: &[(vilago_core::Transition, vilago_core::Row)],
    raised: &[Vec<vilago_core::Row>],
    earlier: &[(vilago_core::InstanceKey, String)],
    own_open: &[vilago_core::Row],
) -> Result<(String, String)> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let key = inst.key();
    let phase = Phase::Check;
    let mut in_room = InRoom::read(vilago_home::here::Here::new(home, accounts, st), inst, room)
        .await
        .for_phase(accounts, st, inst, room, &phase)
        .await;
    in_room.asked_by = outcomes.first().and_then(|(_, r)| r.asked_by().cloned());
    let me = vilago_core::Party::Agent {
        instance: key.clone(),
    };
    // **Only rows it may see** (#884): a row raised while another was worked
    // can live in another person's one-to-one (#688). **And an envoy only by
    // the chat it's in** (deploy's pre-open list, M-1): its person's
    // one-to-one with it is one it may see, but not from a group.
    let envoy = st.registry.is_envoy(&key);
    let raised: Vec<Vec<vilago_core::Row>> = raised
        .iter()
        .map(|rs| {
            rs.iter()
                .filter(|r| vilago_core::may_see(r, &me, &in_room.member_of, &st.registry))
                .filter(|r| !envoy || vilago_core::envoy_sees(r, &key, Some(room), &st.registry))
                .cloned()
                .collect()
        })
        .collect();
    let context = crate::prompt::round_context(&crate::prompt::RoundView {
        reader: &inst.human,
        outcomes,
        raised: &raised,
        earlier,
        own_open,
    });
    let conv_name = match accounts.get(&inst.account) {
        Some(ctx) => crate::rooms::conv_name_on(ctx, &st.registry, room).await,
        None => room.0.clone(),
    };
    // **Not while an update waits** (#1637), as a next step's turn.
    crate::updating::wait_out(home).await;
    if !crate::paused::wait_out(home, &key).await {
        anyhow::bail!("{key} is being removed, so its check is dropped");
    }
    let _in_flight = crate::work::InFlight::mark(home, &key.agent);
    let reply = take_turn_bounded(Turn {
        room: in_room,
        home,
        key: &key,
        conv: room,
        conv_name: &conv_name,
        turn: vilago_core::TurnId::generated("check"),
        requester: requester.clone(),
        unattended,
        tail: &[],
        offer: false,
        prompt: Some(crate::prompt::check_text(&context)),
        phase,
        activity: Arc::new(std::sync::Mutex::new(vilago_core::activity::State::armed(
            std::time::Instant::now(),
            crate::turn_spawned::turn_seed(),
        ))),
    })
    .await?;
    Ok((context, reply))
}

/// **The agents seated in `room`, in the order a round with nobody named
/// offers them** (LLD "Who is asked"; ruling 2).
///
/// Read from the first account that reaches the room, trying the agents the
/// round's rows name first. Ordered by the room's ring from its pointer,
/// without moving it; an agent the ring doesn't know keeps the room's order
/// after the rest. Empty when no account reaches the room: only the askers
/// are asked then.
async fn seated_in(
    at: Here<'_>,
    room: &ConvId,
    outcomes: &[(vilago_core::Transition, vilago_core::Row)],
) -> Vec<InstanceKey> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let named: Vec<InstanceKey> = outcomes
        .iter()
        .flat_map(|(t, r)| [t.by.clone(), Some(r.addressee.clone()), r.poster.clone()])
        .flatten()
        .filter_map(|p| match p {
            vilago_core::Party::Agent { instance } => Some(instance),
            vilago_core::Party::Human { .. } => None,
        })
        .collect();
    let mut readers: Vec<&vilago_core::Instance> = st
        .registry
        .instances
        .iter()
        .filter(|i| named.contains(&i.key()))
        .collect();
    readers.extend(
        st.registry
            .instances
            .iter()
            .filter(|i| !named.contains(&i.key())),
    );
    let mut agents: Vec<vilago_core::Instance> = Vec::new();
    for inst in readers {
        let Some(ctx) = accounts.get(&inst.account) else {
            continue;
        };
        if let Some(p) = crate::rooms::presence(ctx, room, &st.registry, inst).await {
            agents = p.agents;
            break;
        }
    }
    let order = crate::ring::rings(home)
        .load()
        .by_conv
        .get(&room.slug())
        .map(|r| r.from_the_pointer())
        .unwrap_or_default();
    agents.sort_by_key(|i| {
        order
            .iter()
            .position(|a| *a == i.agent)
            .unwrap_or(usize::MAX)
    });
    agents.into_iter().map(|i| i.key()).collect()
}

/// **Why `room` is silent now**, or `None` (#971): read on the first
/// agent's account here that has it (`floor::silent_now`). A one-to-one, a
/// pair's row and a room no agent here has aren't.
async fn silent_room(accounts: &AccountMap, st: &State, room: &ConvId) -> Option<&'static str> {
    if room.is_direct() || room.people().is_some() {
        return None;
    }
    for inst in &st.registry.instances {
        let Some(ctx) = accounts.get(&inst.account) else {
            continue;
        };
        if let Ok(Some(chat)) = crate::rooms::find_by_grpid(ctx, &room.0).await {
            return crate::floor::silent_now(ctx, chat).await;
        }
    }
    None
}

/// **Wait until no round and no work is owed in `home`.** A round holds
/// [`owed_rounds`] until it has queued its next steps; a next step and a work turn
/// hold `OwedWork` until their own wake pass has queued what follows. So
/// both clear only when nothing is left to start.
#[cfg(test)]
pub(crate) async fn until_settled(home: &Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    loop {
        let rounds = owed_rounds(home).keys().iter().any(|h| h == home);
        let work = !crate::work::OwedWork::busy(home).is_empty();
        // **A broken rule fails it at once** (j2's review of #2271), as
        // `work::until_no_work_is_owed` does.
        crate::work::slots::no_rule_was_broken(home);
        if !rounds && !work {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "rounds ({rounds}) or work ({work}) still owed after two minutes"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// **The room's round lane, held by a test**, so ends queue behind it as
/// they would behind a round already running.
#[cfg(test)]
pub(crate) async fn holding_the_lane(
    home: &Path,
    room: &ConvId,
) -> vilago_core::held::KeyGuard<(PathBuf, ConvId)> {
    round_lanes(home)
        .lock((home.to_path_buf(), room.clone()))
        .await
}

#[cfg(test)]
mod the_rounds_record {
    use super::*;
    use vilago_core::TaskId;

    #[test]
    fn it_says_what_each_agent_made_of_its_check() {
        assert_eq!(
            round_record(
                &[TaskId("t5".into()), TaskId("t7".into())],
                &[
                    ("r3".into(), Said::Will("merge #855".into())),
                    ("r1".into(), Said::Passed),
                    ("r2".into(), Said::SatOut),
                    ("r4".into(), Said::Unasked),
                ]
            ),
            "after t5, t7: r3 will merge #855; r1 passed; r2 sat out (held); r4 could not be asked"
        );
    }
}

/// **A round when a row ends** (#884 PR 2, LLD tests 4, 6, 7, 9, 10, 13 and
/// 15), through `deliver_wakes` as production reaches it.
#[cfg(test)]
pub(crate) mod a_round_when_a_row_ends {
    use super::*;
    use crate::hermetic::{Install, Says};
    use vilago_core::{ForWhom, HumanId, Party, Pointer, TaskAct, TaskId, Tasks, Verb};

    pub(crate) type Log = Arc<std::sync::Mutex<Vec<(String, &'static str, Arc<Says>)>>>;

    /// The first person's group with `members` (people and agents) in it,
    /// delivered so each agent is in it.
    pub(crate) async fn in_a_group(
        tag: &str,
        who: &[(&str, &[&str])],
        members: &[&str],
    ) -> (Install, ConvId, deltachat::chat::ChatId) {
        let i = Install::new(tag, who).await;
        let group = i.group(who[0].0, "crew", members).await;
        let grpid = deltachat::chat::Chat::load_from_db(i.person(who[0].0), group)
            .await
            .unwrap()
            .grpid;
        // **A group reaches its members only once something is said in it**:
        // dc-core sends nothing for an unpromoted group. Delivered, not
        // walked, so no turn runs before a test scripts its answers.
        i.says(who[0].0, group, "hello, everyone").await;
        i.deliver().await;
        (i, ConvId(grpid), group)
    }

    /// Yuki and `agents`, in a group of his.
    pub(crate) async fn crew(
        tag: &str,
        agents: &[&str],
    ) -> (Install, ConvId, deltachat::chat::ChatId) {
        in_a_group(tag, &[("yuki", agents)], agents).await
    }

    /// Every turn answered by what `script` makes for its agent and phase,
    /// and each kept, in order.
    pub(crate) fn scripted(
        i: &mut Install,
        script: impl Fn(&InstanceKey, &Phase) -> Says + Send + Sync + 'static,
    ) -> Log {
        let log: Log = Default::default();
        let kept = log.clone();
        i.answer_with(move |k, phase| {
            let says = Arc::new(script(k, phase));
            kept.lock()
                .unwrap()
                .push((k.agent.0.clone(), phase.name(), says.clone()));
            says as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        log
    }

    /// What each turn of `phase` was asked, as (agent, message), in order.
    pub(crate) fn asked(log: &Log, phase: &str) -> Vec<(String, String)> {
        log.lock()
            .unwrap()
            .iter()
            .filter(|(_, p, _)| *p == phase)
            .flat_map(|(a, _, s)| s.asks().into_iter().map(move |x| (a.clone(), x.message)))
            .collect()
    }

    pub(crate) fn who(asked: &[(String, String)]) -> Vec<&str> {
        asked.iter().map(|(a, _)| a.as_str()).collect()
    }

    /// `who`, sorted: for agents a room may list in either order.
    pub(crate) fn sorted(asked: &[(String, String)]) -> Vec<String> {
        let mut v: Vec<String> = asked.iter().map(|(a, _)| a.clone()).collect();
        v.sort();
        v
    }

    pub(crate) fn agent(i: &Install, name: &str) -> Party {
        Party::Agent {
            instance: i.agent(name).0.key(),
        }
    }

    pub(crate) fn person(name: &str) -> Party {
        Party::Human {
            human: HumanId(name.into()),
        }
    }

    /// A row `by` asked of `to` in `room`, for `whose`: titled `title`, its
    /// pointer `docs/<title with dashes>.md`.
    pub(crate) fn row(
        i: &Install,
        room: &ConvId,
        by: Party,
        to: Party,
        whose: &str,
        title: &str,
        note: Option<&str>,
    ) -> TaskId {
        Tasks::open(&i.home)
            .unwrap()
            .create_checked(
                vilago_core::NewRow {
                    conv: room.clone(),
                    by: Some(by),
                    verb: Verb::Do,
                    pointer: Pointer::new(format!("docs/{}.md", title.replace(' ', "-"))).unwrap(),
                    to,
                    note: note.map(str::to_string),
                    title: Some(title.into()),
                    for_whom: Some(ForWhom::Person {
                        human: HumanId(whose.into()),
                        unattended: false,
                        call_when_done: false,
                    }),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap()
            .id
    }

    pub(crate) fn closed(note: &str) -> TaskAct {
        TaskAct::Closed {
            note: Some(note.into()),
            files: Vec::new(),
            decided: false,
            links: Vec::new(),
        }
    }

    /// `by` ends `id` with `act` and the wake pass runs; nothing is waited for.
    pub(crate) async fn end_now(i: &Install, room: &ConvId, id: &TaskId, by: Party, act: TaskAct) {
        Tasks::open(&i.home)
            .unwrap()
            .append(id, room, Some(by), act)
            .unwrap();
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
    }

    /// The same, then everything it started is waited for.
    pub(crate) async fn ends(i: &Install, room: &ConvId, id: &TaskId, by: Party, act: TaskAct) {
        end_now(i, room, id, by, act).await;
        until_settled(&i.home).await;
    }

    /// The rounds recorded on `room`'s timeline, oldest first.
    pub(crate) fn rounds(i: &Install, room: &ConvId) -> Vec<String> {
        Timeline::open(&i.home, room)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.kind {
                EventKind::Decision { what, .. } if what.starts_with("after t") => Some(what),
                _ => None,
            })
            .collect()
    }

    /// e1 is Yuki's envoy, and its group is another.
    fn envoy_elsewhere(i: &mut Install) {
        for x in
            i.st.registry
                .instances
                .iter_mut()
                .filter(|x| x.agent.0 == "e1")
        {
            x.kind = vilago_core::AgentKind::Envoy;
        }
        crate::state::save_state(&i.home, &i.st).unwrap();
        crate::envoy_group::claim(&i.home, &InstanceKey::new("yuki", "e1"), "trip-elsewhere")
            .unwrap();
    }

    /// **No round asks an envoy in a group it isn't for** (#971 dedicated
    /// envoys; the final review's I3): e1 asked q1 for a row here before its
    /// group was another; q1 closes it, and e1 isn't asked.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_round_asks_no_envoy_in_a_group_it_isnt_for() {
        let (mut i, room, _) = in_a_group(
            "rounds-envoy",
            &[("yuki", &["q1", "e1"]), ("sam", &[])],
            &["q1", "e1", "sam"],
        )
        .await;
        envoy_elsewhere(&mut i);
        let log = scripted(&mut i, |_, _| Says::new("PASS"));
        let (q1, e1) = (agent(&i, "q1"), agent(&i, "e1"));
        let fix = row(&i, &room, e1, q1.clone(), "yuki", "fix the docs", None);
        ends(&i, &room, &fix, q1, closed("fixed")).await;
        let checked = asked(&log, "check");
        assert!(!who(&checked).contains(&"e1"), "{:?}", who(&checked));
    }

    /// **Nor does a next step queued for it run there.**
    #[tokio::test(flavor = "multi_thread")]
    async fn a_next_step_for_an_envoy_in_a_group_it_isnt_for_is_dropped() {
        let (mut i, room, _) = in_a_group(
            "rounds-envoy-step",
            &[("yuki", &["q1", "e1"]), ("sam", &[])],
            &["q1", "e1", "sam"],
        )
        .await;
        envoy_elsewhere(&mut i);
        let log = scripted(&mut i, |_, _| Says::new("done"));
        super::next_step_turn(&NextStep {
            home: i.home.clone(),
            accounts: i.accounts.clone(),
            st: Arc::new(i.st.clone()),
            key: InstanceKey::new("yuki", "e1"),
            room: room.clone(),
            requester: vilago_tools::Requester::Owner,
            asked_by: None,
            unattended: false,
            follows: Vec::new(),
            prompt: "do the next thing".into(),
            line: "the next thing".into(),
        })
        .await
        .unwrap();
        assert!(
            log.lock().unwrap().is_empty(),
            "a turn ran in a group it isn't for"
        );
    }

    /// **No round in a silent group** (#971; Yuki, 2026-10-20: "Drop it"): a
    /// row that ends while somebody there is unidentified asks nobody, and
    /// the room's record says so. Nothing is followed up afterwards.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_silent_group_has_no_round() {
        let mut i = Install::new("rounds-silent", &[("yuki", &["q1", "q2"])]).await;
        i.add_stranger("ann").await;
        let group = i.group("yuki", "crew", &["q1", "q2", "ann"]).await;
        let grpid = deltachat::chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let room = ConvId(grpid);
        i.says("yuki", group, "hello, everyone").await;
        i.deliver().await;
        let log = scripted(&mut i, |_, _| Says::new("PASS"));
        let (q1, q2) = (agent(&i, "q1"), agent(&i, "q2"));
        let fix = row(&i, &room, q2, q1.clone(), "yuki", "fix the docs", None);
        ends(&i, &room, &fix, q1, closed("fixed")).await;
        assert!(asked(&log, "check").is_empty(), "a round in a silent group");
        let dropped = Timeline::open(&i.home, &room)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .any(|e| matches!(&e.kind, EventKind::Decision { what, .. } if what == "no next step here"));
        assert!(dropped, "the room's record says so");
    }

    /// **An envoy's check leaves out a row raised in a direct chat**
    /// (deploy's pre-open list, M-1; #1140's deferred M1): what it reads in a
    /// group is by `envoy_sees`, as every other envoy read is, not by
    /// `may_see` alone, which lets it see its person's one-to-one with it.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoys_check_leaves_out_a_row_raised_in_a_direct_chat() {
        let (mut i, room, _) = crew("rounds-envoy-raised", &["r1", "e1"]).await;
        let e1_key = InstanceKey::new("yuki", "e1");
        i.st.registry
            .set_instance_kind(&e1_key, vilago_core::AgentKind::Envoy);
        crate::state::save_state(&i.home, &i.st).unwrap();
        let log = scripted(&mut i, |_, _| Says::new("PASS"));
        let (r1, e1) = (agent(&i, "r1"), agent(&i, "e1"));
        let fix = row(
            &i,
            &room,
            person("yuki"),
            r1.clone(),
            "yuki",
            "fix the docs",
            None,
        );
        // What r1 raised, while working it, in Yuki's one-to-one with e1.
        let seat = i.st.registry.seat_of(&e1_key).expect("e1's seat");
        Tasks::open(&i.home)
            .unwrap()
            .create_checked(
                vilago_core::NewRow {
                    conv: seat.clone(),
                    by: Some(r1.clone()),
                    verb: Verb::Review,
                    pointer: Pointer::new("docs/plan.md").unwrap(),
                    to: e1,
                    title: Some("the private plan".into()),
                    within: Some(fix.clone()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        ends(&i, &room, &fix, r1, closed("fixed")).await;
        let checks = asked(&log, "check");
        let e1s: Vec<&(String, String)> = checks.iter().filter(|(a, _)| a == "e1").collect();
        assert!(!e1s.is_empty(), "e1 wasn't checked: {:?}", who(&checks));
        assert!(
            e1s.iter().all(|(_, m)| !m.contains("the private plan")),
            "{e1s:?}"
        );
    }

    /// **The #855 shape** (LLD test 4): r2 closes a row r3 asked for, in a
    /// room with r1, r2 and r3. r3 is checked first, then r1; r2 never.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_asker_is_checked_first_and_the_closer_not_at_all() {
        let (mut i, room, _) = crew("rounds-855", &["r1", "r2", "r3"]).await;
        let log = scripted(&mut i, |k, phase| match (k.agent.0.as_str(), phase) {
            ("r3", Phase::Check) => Says::new("merge #855"),
            (_, Phase::Check) => Says::new("PASS"),
            _ => Says::new(""),
        });
        let (r2, r3) = (agent(&i, "r2"), agent(&i, "r3"));
        let fix = row(
            &i,
            &room,
            r3,
            r2.clone(),
            "yuki",
            "fix the docs",
            Some("then I merge #855"),
        );
        // What r2 raised while working it.
        let links = Tasks::open(&i.home)
            .unwrap()
            .create_checked(
                vilago_core::NewRow {
                    conv: room.clone(),
                    by: Some(r2.clone()),
                    verb: Verb::Review,
                    pointer: Pointer::new("docs/links.md").unwrap(),
                    to: agent(&i, "r1"),
                    title: Some("check the links".into()),
                    follows: Vec::new(),
                    within: Some(fix.clone()),
                    choices: None,
                    due: None,
                    notes: None,
                    repeat: None,
                    repeats: None,
                    parent: None,
                    titled_by: None,
                    raised_from: None,
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap()
            .id;
        ends(
            &i,
            &room,
            &fix,
            r2,
            TaskAct::Closed {
                note: Some("fixed".into()),
                files: vec!["docs/fix-the-docs.md".into()],
                decided: false,
                links: Vec::new(),
            },
        )
        .await;
        let checks = asked(&log, "check");
        assert_eq!(who(&checks), vec!["r3", "r1"]);
        let r3s = &checks[0].1;
        for want in [
            format!(
                "- {} \"fix the docs\" (Do docs/fix-the-docs.md), asked by r3: then I merge #855\n",
                fix.0
            ),
            "  It was closed by r2: fixed. Files: docs/fix-the-docs.md\n".to_string(),
            format!(
                "  Raised while it was worked: {} \"check the links\" for r1\n",
                links.0
            ),
        ] {
            assert!(r3s.contains(&want), "{want:?} in {r3s}");
        }
        assert!(checks[1]
            .1
            .contains("\nAlready said in this round:\n- r3 will merge #855\n"));
        assert_eq!(
            rounds(&i, &room),
            vec![format!("after {}: r3 will merge #855; r1 passed", fix.0)]
        );
    }

    /// **Everyone passes** (LLD tests 6 and 13): no turn, no transition,
    /// nothing in chat; the round is recorded.
    #[tokio::test(flavor = "multi_thread")]
    async fn when_everyone_passes_nothing_follows() {
        let (mut i, room, group) = crew("rounds-pass", &["p1", "p2", "p3"]).await;
        let log = scripted(&mut i, |_, phase| match phase {
            Phase::Check => Says::new("PASS"),
            _ => Says::new(""),
        });
        let id = row(
            &i,
            &room,
            person("yuki"),
            agent(&i, "p1"),
            "yuki",
            "tidy up",
            None,
        );
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        until_settled(&i.home).await;
        i.deliver().await;
        let before = i.texts("yuki", group).await;
        ends(&i, &room, &id, agent(&i, "p1"), closed("tidied")).await;
        let tip = Tasks::open(&i.home).unwrap().tip().unwrap();
        i.deliver().await;
        assert_eq!(
            i.texts("yuki", group).await,
            before,
            "nothing reached the chat"
        );
        assert_eq!(sorted(&asked(&log, "check")), vec!["p2", "p3"]);
        assert!(asked(&log, "next_step").is_empty());
        assert_eq!(
            Tasks::open(&i.home).unwrap().tip().unwrap(),
            tip,
            "no transition after the close"
        );
        let said = rounds(&i, &room);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(
            said[0].starts_with(&format!("after {}: ", id.0)),
            "{}",
            said[0]
        );
        assert!(
            said[0].contains("p2 passed") && said[0].contains("p3 passed"),
            "{}",
            said[0]
        );
    }

    /// **Its next step is already on the board** (LLD test 7): w1's own row
    /// waits on the one w2 closes, so w1 is not checked. The row is handed
    /// out, told how the one it waited on ended.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_whose_row_already_waits_on_it_is_not_checked() {
        let (mut i, room, _) = crew("rounds-waits", &["w1", "w2"]).await;
        let log = scripted(&mut i, |_, _| Says::new(""));
        let build = row(
            &i,
            &room,
            person("yuki"),
            agent(&i, "w2"),
            "yuki",
            "build it",
            None,
        );
        let w1 = agent(&i, "w1");
        let mine = Tasks::open(&i.home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(w1.clone()),
                verb: Verb::Do,
                pointer: Pointer::new("docs/ship.md").unwrap(),
                to: w1,
                note: Some("ship it".into()),
                after: vec![build.clone()],
                ..Default::default()
            })
            .unwrap()
            .id;
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        until_settled(&i.home).await;
        ends(&i, &room, &build, agent(&i, "w2"), closed("built")).await;
        assert!(
            asked(&log, "check").is_empty(),
            "{:?}",
            asked(&log, "check")
        );
        let work: Vec<_> = asked(&log, "work")
            .into_iter()
            .filter(|(a, m)| a == "w1" && m.contains(&format!("[{}]", mine.0)))
            .collect();
        assert_eq!(work.len(), 1);
        assert!(work[0].1.contains(&format!(
            "- {} \"build it\" was closed by w2: built\n",
            build.0
        )));
        assert!(
            rounds(&i, &room).is_empty(),
            "nobody was asked, so no round"
        );
    }

    /// **Nobody is left to ask** (LLD test 9): a one-to-one whose only agent
    /// ended the row.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_one_to_one_whose_only_agent_ended_the_row_has_no_round() {
        let mut i = Install::new("rounds-1to1", &[("yuki", &["o1"])]).await;
        let chat = i.one_to_one("yuki", "o1").await;
        i.says("yuki", chat, "hello").await;
        i.deliver().await;
        let room = ConvId::direct(
            &crate::hermetic::address("o1"),
            &crate::hermetic::address("yuki"),
        );
        let log = scripted(&mut i, |_, _| Says::new("I will do more"));
        let id = row(
            &i,
            &room,
            person("yuki"),
            agent(&i, "o1"),
            "yuki",
            "send the link",
            None,
        );
        ends(&i, &room, &id, agent(&i, "o1"), closed("sent")).await;
        assert!(asked(&log, "check").is_empty());
        assert!(rounds(&i, &room).is_empty());
    }

    /// **Folding** (LLD test 10): two ends before the round starts are one round.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_ends_before_the_round_starts_are_one_round() {
        let (mut i, room, _) = crew("rounds-fold", &["f1", "f2"]).await;
        let log = scripted(&mut i, |_, phase| match phase {
            Phase::Check => Says::new("PASS"),
            _ => Says::new(""),
        });
        let a = row(
            &i,
            &room,
            person("yuki"),
            agent(&i, "f1"),
            "yuki",
            "part a",
            None,
        );
        let b = row(
            &i,
            &room,
            person("yuki"),
            agent(&i, "f1"),
            "yuki",
            "part b",
            None,
        );
        // Their work turns first, so none races the ends below.
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        until_settled(&i.home).await;
        let lane = holding_the_lane(&i.home, &room).await;
        end_now(&i, &room, &a, agent(&i, "f1"), closed("a done")).await;
        end_now(&i, &room, &b, agent(&i, "f1"), closed("b done")).await;
        drop(lane);
        until_settled(&i.home).await;
        let checks = asked(&log, "check");
        assert_eq!(who(&checks), vec!["f2"], "one round, one check");
        assert!(checks[0].1.contains("\"part a\"") && checks[0].1.contains("\"part b\""));
        assert_eq!(
            rounds(&i, &room),
            vec![format!("after {}, {}: f2 passed", a.0, b.0)]
        );
    }

    /// **Folding:** an end reopened before its round starts is dropped.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_row_reopened_before_its_round_starts_is_dropped() {
        let (mut i, room, _) = crew("rounds-reopen", &["g1", "g2"]).await;
        let log = scripted(&mut i, |_, _| Says::new("PASS"));
        let id = row(
            &i,
            &room,
            person("yuki"),
            agent(&i, "g1"),
            "yuki",
            "the draft",
            None,
        );
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        until_settled(&i.home).await;
        let lane = holding_the_lane(&i.home, &room).await;
        end_now(&i, &room, &id, agent(&i, "g1"), closed("drafted")).await;
        end_now(
            &i,
            &room,
            &id,
            person("yuki"),
            TaskAct::Reopened {
                note: Some("not yet".into()),
            },
        )
        .await;
        drop(lane);
        until_settled(&i.home).await;
        assert!(asked(&log, "check").is_empty());
        assert!(rounds(&i, &room).is_empty());
    }

    /// **Folding:** rows for two people are two rounds.
    #[tokio::test(flavor = "multi_thread")]
    async fn rows_for_two_people_are_two_rounds() {
        let (mut i, room, _) = in_a_group(
            "rounds-two",
            &[("yuki", &["h1", "h2"]), ("sam", &[])],
            &["h1", "h2", "sam"],
        )
        .await;
        let log = scripted(&mut i, |_, _| Says::new("PASS"));
        let yukis = row(
            &i,
            &room,
            person("yuki"),
            agent(&i, "h1"),
            "yuki",
            "yukis thing",
            None,
        );
        let sams = row(
            &i,
            &room,
            person("sam"),
            agent(&i, "h1"),
            "sam",
            "sams thing",
            None,
        );
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        until_settled(&i.home).await;
        let lane = holding_the_lane(&i.home, &room).await;
        end_now(&i, &room, &yukis, agent(&i, "h1"), closed("done")).await;
        end_now(&i, &room, &sams, agent(&i, "h1"), closed("done")).await;
        drop(lane);
        until_settled(&i.home).await;
        let mut said = rounds(&i, &room);
        said.sort();
        assert_eq!(
            said,
            vec![
                format!("after {}: h2 passed", yukis.0),
                format!("after {}: h2 passed", sams.0)
            ]
        );
        assert_eq!(asked(&log, "check").len(), 2);
    }

    /// **Review focus 5:** the same end queued twice is one round.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_end_queued_twice_is_one_round() {
        let (mut i, room, _) = crew("rounds-twice", &["q1", "q2"]).await;
        let log = scripted(&mut i, |_, _| Says::new("PASS"));
        let id = row(
            &i,
            &room,
            person("yuki"),
            agent(&i, "q1"),
            "yuki",
            "the thing",
            None,
        );
        ends(&i, &room, &id, agent(&i, "q1"), closed("done")).await;
        let tasks = Tasks::open(&i.home).unwrap();
        let (all, rows) = (tasks.all().unwrap(), tasks.rows().unwrap());
        let end: Vec<_> = all
            .into_iter()
            .filter(|t| t.id == id && matches!(t.act, TaskAct::Closed { .. }))
            .collect();
        queue(&i.home, &i.accounts, &i.st, &end, &rows);
        until_settled(&i.home).await;
        assert_eq!(who(&asked(&log, "check")), vec!["q2"]);
        assert_eq!(rounds(&i, &room).len(), 1);
    }

    /// **An agent hears through the round, not the wake** (LLD test 15):
    /// the asker still gets the glance on its seat, starts no work turn from
    /// it, and is checked.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_asker_hears_through_the_round_not_the_wake() {
        let (mut i, room, _) = crew("rounds-hears", &["e1", "e2"]).await;
        let log = scripted(&mut i, |_, _| Says::new("PASS"));
        let id = row(
            &i,
            &room,
            agent(&i, "e1"),
            agent(&i, "e2"),
            "yuki",
            "look it up",
            None,
        );
        ends(&i, &room, &id, agent(&i, "e2"), closed("found it")).await;
        assert_eq!(who(&asked(&log, "check")), vec!["e1"]);
        assert!(
            asked(&log, "work").iter().all(|(a, _)| a != "e1"),
            "the wake started no turn"
        );
        let (e1, _) = i.agent("e1");
        let seat = crate::rooms::seat_of(&i.st.registry, &e1.key()).unwrap();
        let glanced = Timeline::open(&i.home, &seat).unwrap().read_all().unwrap().into_iter().any(|e| {
            matches!(e.kind, EventKind::Delivery { rung: vilago_core::Rung::Glance, ref summary, .. } if summary.contains(&id.0))
        });
        assert!(glanced, "the glance on its seat is unchanged");
    }

    /// **A held agent sits out** (LLD "Decided"), and the round says so.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_held_agent_sits_out_and_the_round_says_so() {
        let (mut i, room, _) = crew("rounds-held", &["k1", "k2", "k3"]).await;
        std::fs::write(
            i.home.join("config.toml"),
            "[agents]\n\"k2\" = \"limited\"\n\"k3\" = \"plain\"\n\"k1\" = \"plain\"\n\n\
             [providers.limited]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n\n\
             [providers.plain]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let r = vilago_core::Refused {
            service: vilago_core::Service::Claude,
            kind: vilago_core::Kind::UsageLimit,
            until: Some(vilago_core::now() + 3600),
            raw: "x".into(),
        };
        let limited = crate::holds::Entry {
            paid_by: None,
            name: "limited".into(),
        };
        assert!(crate::holds::record(&i.home, &limited, Err(&r), vilago_core::now()).is_some());
        let log = scripted(&mut i, |_, _| Says::new("PASS"));
        let id = row(
            &i,
            &room,
            person("yuki"),
            agent(&i, "k1"),
            "yuki",
            "the report",
            None,
        );
        ends(&i, &room, &id, agent(&i, "k1"), closed("done")).await;
        assert_eq!(who(&asked(&log, "check")), vec!["k3"]);
        let said = rounds(&i, &room);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(
            said[0].contains("k2 sat out (held)") && said[0].contains("k3 passed"),
            "{}",
            said[0]
        );
    }

    /// The final review's I5: **a pair's row has no chat**, so its round runs
    /// in the seat of the agent that gave it: Mia says not for me, and j1 is
    /// checked there, her words quoted as hers; nothing is recorded under the
    /// pair's id.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pair_rows_round_runs_in_the_givers_seat() {
        let mut i = Install::new("rounds-pair", &[("yuki", &["pr1"]), ("mia", &["pr2"])]).await;
        let log = scripted(&mut i, |_, _| Says::new("PASS"));
        let between = ConvId::between(&HumanId("yuki".into()), &HumanId("mia".into()));
        let id = row(
            &i,
            &between,
            agent(&i, "pr1"),
            person("mia"),
            "yuki",
            "bring the tent",
            None,
        );
        let no = vilago_core::act_from(
            "decline",
            Some("no room in my car".into()),
            None,
            Vec::new(),
        )
        .unwrap();
        ends(&i, &between, &id, person("mia"), no).await;
        let checks = asked(&log, "check");
        assert_eq!(who(&checks), vec!["pr1"]);
        assert!(
            checks[0].1.contains(vilago_core::THEIR_WORDS)
                && checks[0].1.contains("no room in my car"),
            "{}",
            checks[0].1
        );
        let seat = crate::rooms::seat_of(&i.st.registry, &i.agent("pr1").0.key()).unwrap();
        assert_eq!(rounds(&i, &seat).len(), 1, "recorded in its seat");
        let convs = vilago_core::timeline::Store::open(&i.home)
            .conversations()
            .unwrap();
        assert!(!convs.contains(&between), "{convs:?}");
    }
}

/// **A yes gets one turn on the board** (#884 PR 2, LLD tests 4, 5, 8, 13
/// and 14; review focus 1 and 2).
#[cfg(test)]
mod a_next_step {
    use super::a_round_when_a_row_ends::*;
    use super::*;
    use crate::hermetic::Says;
    use serde_json::json;
    use vilago_core::{TaskAct, Tasks};

    /// **The #855 shape, its second half** (LLD test 4): r3's next step is
    /// told the round and its own line, and is the only one.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_yes_gets_one_turn_told_the_round_and_its_own_line() {
        let (mut i, room, _) = crew("steps-855", &["s1", "s2", "s3"]).await;
        let log = scripted(&mut i, |k, phase| match (k.agent.0.as_str(), phase) {
            ("s3", Phase::Check) => Says::new("merge #855"),
            (_, Phase::Check) => Says::new("PASS"),
            _ => Says::new(""),
        });
        let s2 = agent(&i, "s2");
        let fix = row(
            &i,
            &room,
            agent(&i, "s3"),
            s2.clone(),
            "yuki",
            "fix the docs",
            Some("then I merge #855"),
        );
        ends(&i, &room, &fix, s2, closed("fixed")).await;
        let steps = asked(&log, "next_step");
        assert_eq!(who(&steps), vec!["s3"]);
        let told = &steps[0].1;
        assert!(
            told.starts_with("Something on the board here has ended.\n"),
            "{told}"
        );
        assert!(
            told.contains("asked by s3: then I merge #855\n  It was closed by s2: fixed\n"),
            "{told}"
        );
        // **The step's own line ends its text**; the notes `prepare` adds
        // follow it, as every note it adds follows the text: here the share
        // folder's, since this crew is a personal group (#1644), then the
        // clock's (#1279 H14).
        let (step, notes) = told
            .split_once("\nYour person's share folder is open")
            .or_else(|| told.split_once("\n**It is "))
            .unwrap_or_else(|| panic!("no note: {told}"));
        let clock = notes;
        assert!(
            step.ends_with(
                "\nYou said you will: merge #855. Do it now, or put it on the board. Nothing you \
             write in this turn reaches the chat.\n"
            ),
            "{told}"
        );
        assert!(clock.contains(" UTC"), "{told}");
    }

    /// **Designer and architect** (LLD tests 5 and 13): both say yes, both
    /// get a turn, the second check carries the first's line, and nothing
    /// reaches the chat although both turns answer in prose.
    #[tokio::test(flavor = "multi_thread")]
    async fn designer_and_architect_both_take_their_steps() {
        let (mut i, room, group) = crew("steps-both", &["d1", "a1", "x1"]).await;
        let log = scripted(&mut i, |k, phase| match (k.agent.0.as_str(), phase) {
            ("d1", Phase::Check) => Says::new("draft the mockups"),
            ("a1", Phase::Check) => Says::new("sketch the architecture"),
            (_, Phase::NextStep { .. }) => Says::new("Done! I told everyone all about it."),
            _ => Says::new(""),
        });
        let reqs = row(
            &i,
            &room,
            person("yuki"),
            agent(&i, "x1"),
            "yuki",
            "write requirements",
            None,
        );
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        until_settled(&i.home).await;
        i.deliver().await;
        let before = i.texts("yuki", group).await;
        ends(&i, &room, &reqs, agent(&i, "x1"), closed("written")).await;
        let checks = asked(&log, "check");
        assert_eq!(checks.len(), 2, "{checks:?}");
        let (first, second) = (&checks[0], &checks[1]);
        let first_line = if first.0 == "d1" {
            "draft the mockups"
        } else {
            "sketch the architecture"
        };
        assert!(
            second
                .1
                .contains(&format!("- {} will {first_line}\n", first.0)),
            "{}",
            second.1
        );
        let mut stepped: Vec<_> = who(&asked(&log, "next_step"))
            .into_iter()
            .map(String::from)
            .collect();
        stepped.sort();
        assert_eq!(stepped, vec!["a1", "d1"]);
        i.deliver().await;
        assert_eq!(
            i.texts("yuki", group).await,
            before,
            "nothing reached the chat"
        );
    }

    /// **A cancel starts a round** (LLD test 8): the asker and the room are
    /// checked, and a row waiting on it is handed out saying so.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancel_starts_a_round_and_the_waiting_row_is_told() {
        let (mut i, room, _) = crew("steps-cancel", &["c1", "c2", "c3"]).await;
        let log = scripted(&mut i, |_, _| Says::new("PASS"));
        let t = row(
            &i,
            &room,
            agent(&i, "c1"),
            agent(&i, "c2"),
            "yuki",
            "the release",
            None,
        );
        let c3 = agent(&i, "c3");
        let waits = Tasks::open(&i.home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(c3.clone()),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("docs/notes.md").unwrap(),
                to: c3,
                note: Some("the release notes".into()),
                after: vec![t.clone()],
                ..Default::default()
            })
            .unwrap()
            .id;
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        until_settled(&i.home).await;
        ends(
            &i,
            &room,
            &t,
            person("yuki"),
            TaskAct::cancelled(Some("not shipping".into())),
        )
        .await;
        let checks = asked(&log, "check");
        assert_eq!(who(&checks), vec!["c1", "c2"]);
        for (_, m) in &checks {
            assert!(
                m.contains("  It was cancelled by yuki: not shipping\n"),
                "{m}"
            );
        }
        let c3s: Vec<_> = asked(&log, "work")
            .into_iter()
            .filter(|(a, m)| a == "c3" && m.contains(&format!("[{}]", waits.0)))
            .collect();
        assert_eq!(c3s.len(), 1);
        assert!(c3s[0].1.contains(&format!(
            "- {} \"the release\" was cancelled by yuki: not shipping\n",
            t.0
        )));
    }

    /// **A row a next step gives itself is handed out** (LLD test 14), and
    /// records what it follows.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_row_a_next_step_gives_itself_is_handed_out() {
        let (mut i, room, _) = crew("steps-own", &["b1", "b2"]).await;
        let log = scripted(&mut i, |k, phase| match (k.agent.0.as_str(), phase) {
            ("b1", Phase::Check) => Says::new("write the notes"),
            ("b1", Phase::NextStep { .. }) => Says::new("on it").calling(
                "take_on",
                json!({"title": "write the notes", "pointer": "docs/notes.md"}),
            ),
            _ => Says::new(""),
        });
        let t = row(
            &i,
            &room,
            person("yuki"),
            agent(&i, "b2"),
            "yuki",
            "ship it",
            None,
        );
        ends(&i, &room, &t, agent(&i, "b2"), closed("shipped")).await;
        let tasks = Tasks::open(&i.home).unwrap();
        let notes = tasks
            .rows()
            .unwrap()
            .into_iter()
            .find(|r| r.title.as_deref() == Some("write the notes"))
            .expect("the next step raised its row");
        let made = tasks
            .all()
            .unwrap()
            .into_iter()
            .find(|x| x.id == notes.id && x.act.creates())
            .unwrap();
        let TaskAct::Created { follows, .. } = made.act else {
            unreachable!()
        };
        assert_eq!(follows, vec![t.clone()]);
        let worked: Vec<_> = asked(&log, "work")
            .into_iter()
            .filter(|(a, m)| a == "b1" && m.contains(&format!("[{}]", notes.id.0)))
            .collect();
        assert_eq!(worked.len(), 1, "handed out once");
    }

    /// **Review focus 2:** a row a next step gives itself `after` an open
    /// one waits for it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_row_a_next_step_gives_itself_after_an_open_one_waits_for_it() {
        let (mut i, room, _) = crew("steps-after", &["v1", "v2"]).await;
        let ci = row(
            &i,
            &room,
            person("yuki"),
            agent(&i, "v2"),
            "yuki",
            "run ci",
            None,
        );
        let first = row(
            &i,
            &room,
            person("yuki"),
            agent(&i, "v2"),
            "yuki",
            "the fix",
            None,
        );
        let after = ci.0.clone();
        let log = scripted(&mut i, move |k, phase| match (k.agent.0.as_str(), phase) {
            ("v1", Phase::Check) => Says::new("merge once CI is green"),
            ("v1", Phase::NextStep { .. }) => Says::new("queued").calling(
                "take_on",
                json!({"title": "merge it", "pointer": "src/merge", "after": [after]}),
            ),
            _ => Says::new(""),
        });
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        until_settled(&i.home).await;
        ends(&i, &room, &first, agent(&i, "v2"), closed("fixed")).await;
        let merging = |log: &Log| {
            asked(log, "work")
                .into_iter()
                .filter(|(a, m)| a == "v1" && m.contains("\"merge it\""))
                .count()
        };
        assert_eq!(merging(&log), 0, "not before CI ends");
        ends(&i, &room, &ci, person("yuki"), closed("green")).await;
        assert_eq!(merging(&log), 1, "once CI has ended");
    }

    /// **Review focus 1:** a round for Mia's row runs as Mia's request,
    /// whoever's agent takes the step; Yuki's runs as Yuki's.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_round_for_another_persons_row_runs_as_their_request() {
        let (mut i, room, _) = in_a_group(
            "steps-mia",
            &[("yuki", &["m1", "m2"]), ("mia", &[])],
            &["m1", "m2", "mia"],
        )
        .await;
        let log = scripted(&mut i, |k, phase| match (k.agent.0.as_str(), phase) {
            ("m1", Phase::Check) => Says::new("remember it"),
            ("m1", Phase::NextStep { .. }) => Says::new("noted").calling("remember", json!({})),
            _ => Says::new(""),
        });
        let mias = row(
            &i,
            &room,
            person("mia"),
            agent(&i, "m2"),
            "mia",
            "mias thing",
            None,
        );
        ends(&i, &room, &mias, agent(&i, "m2"), closed("done")).await;
        let yukis = row(
            &i,
            &room,
            person("yuki"),
            agent(&i, "m2"),
            "yuki",
            "yukis thing",
            None,
        );
        ends(&i, &room, &yukis, agent(&i, "m2"), closed("done")).await;
        let results: Vec<String> = log
            .lock()
            .unwrap()
            .iter()
            .filter(|(a, p, _)| a == "m1" && *p == "next_step")
            .flat_map(|(_, _, s)| s.asks())
            .flat_map(|a| a.tool_results)
            .collect();
        assert_eq!(results.len(), 2, "{results:?}");
        assert!(
            results[0].contains("may only be used at the request of"),
            "Mia's: {}",
            results[0]
        );
        assert!(
            !results[1].contains("may only be used at the request of"),
            "Yuki's: {}",
            results[1]
        );
    }
    fn ann() -> vilago_core::AskedBy {
        vilago_core::AskedBy {
            key: "AAAA1111".into(),
            name: "Ann".into(),
        }
    }

    /// `names` are Yuki's envoys, and this group is theirs.
    fn envoys_here(i: &mut crate::hermetic::Install, room: &vilago_core::ConvId, names: &[&str]) {
        for x in
            i.st.registry
                .instances
                .iter_mut()
                .filter(|x| names.contains(&x.agent.0.as_str()))
        {
            x.kind = vilago_core::AgentKind::Envoy;
        }
        crate::state::save_state(&i.home, &i.st).unwrap();
        for n in names {
            crate::envoy_group::claim(&i.home, &vilago_core::InstanceKey::new("yuki", n), &room.0)
                .unwrap();
        }
    }

    /// A row Ann asked for, `by` of `to` in `room`.
    fn annes(
        i: &crate::hermetic::Install,
        room: &vilago_core::ConvId,
        by: vilago_core::Party,
        to: vilago_core::Party,
        title: &str,
    ) -> vilago_core::TaskId {
        Tasks::open(&i.home)
            .unwrap()
            .create_checked(
                vilago_core::NewRow {
                    conv: room.clone(),
                    by: Some(by),
                    verb: vilago_core::Verb::Do,
                    pointer: vilago_core::Pointer::new(format!(
                        "docs/{}.md",
                        title.replace(' ', "-")
                    ))
                    .unwrap(),
                    to,
                    title: Some(title.into()),
                    for_whom: Some(vilago_core::ForWhom::Stranger {
                        visitor: Some(ann()),
                    }),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap()
            .id
    }

    /// **A visitor's round asks only envoys, and its step is hers** (#971 PR
    /// 4b; LLD §4.4): q1 sits in the group and isn't asked, and the row e1's
    /// step raises says Ann asked.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visitors_round_asks_only_envoys_and_its_step_is_hers() {
        let (mut i, room, _) = crew("steps-visitor", &["q1", "e1", "e2"]).await;
        envoys_here(&mut i, &room, &["e1", "e2"]);
        let log = scripted(&mut i, |k, phase| match (k.agent.0.as_str(), phase) {
            ("e1", Phase::Check) => Says::new("find the timetable"),
            ("e1", Phase::NextStep { .. }) => Says::new("on it").calling(
                "take_on",
                json!({"title": "find the timetable", "pointer": "docs/timetable.md"}),
            ),
            _ => Says::new(""),
        });
        let pool = annes(&i, &room, agent(&i, "e1"), agent(&i, "e2"), "the pool");
        ends(&i, &room, &pool, agent(&i, "e2"), closed("open at nine")).await;
        let checked = asked(&log, "check");
        assert!(who(&checked).contains(&"e1"), "{:?}", who(&checked));
        assert!(!who(&checked).contains(&"q1"), "{:?}", who(&checked));
        let step = Tasks::open(&i.home)
            .unwrap()
            .rows()
            .unwrap()
            .into_iter()
            .find(|r| r.title.as_deref() == Some("find the timetable"))
            .expect("e1's step raised its row");
        assert_eq!(
            step.for_whom,
            Some(vilago_core::ForWhom::Stranger {
                visitor: Some(ann())
            })
        );
    }

    /// **An ordinary agent hands a visitor's row back unworked** (#971 PR
    /// 4b): one given it before only envoys could be. Nothing of Yuki's is read
    /// for Ann.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_ordinary_agent_hands_a_visitors_row_back_unworked() {
        let (mut i, room, _) = crew("steps-visitor-back", &["q1", "e1"]).await;
        envoys_here(&mut i, &room, &["e1"]);
        let log = scripted(&mut i, |_, _| Says::new(""));
        let boat = annes(&i, &room, agent(&i, "e1"), agent(&i, "q1"), "the boat");
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        until_settled(&i.home).await;
        let worked = asked(&log, "work");
        assert!(!who(&worked).contains(&"q1"), "{:?}", who(&worked));
        let row = Tasks::open(&i.home)
            .unwrap()
            .rows()
            .unwrap()
            .into_iter()
            .find(|r| r.id == boat)
            .unwrap();
        assert_eq!(row.state, vilago_core::State::Declined);
    }
}

/// **The chain ceiling** (#884 PR 2, LLD test 11; ruling 10: at 3 for this
/// home, with `steps_since_a_person`'s own test pinning 100).
#[cfg(test)]
mod the_chain_ceiling {
    use super::a_round_when_a_row_ends::*;
    use super::*;
    use crate::hermetic::Says;
    use serde_json::json;
    use vilago_core::{TaskAct, TaskId, Tasks};

    #[test]
    fn the_line_says_how_far_and_which_row() {
        let tasks = Tasks::open(&vilago_core::test_support::scratch("ceiling-line")).unwrap();
        let made = tasks
            .create_checked(
                vilago_core::NewRow {
                    conv: ConvId("crew".into()),
                    verb: vilago_core::Verb::Do,
                    pointer: vilago_core::Pointer::new("docs/x.md").unwrap(),
                    to: vilago_core::Party::Human {
                        human: vilago_core::HumanId("yuki".into()),
                    },
                    title: Some("fix the docs".into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        let row = tasks.row(&made.id).unwrap().unwrap();
        assert_eq!(
            ceiling_line(100, &row),
            format!(
                "Work here has gone 100 steps without you, most recently {} (fix the docs). \
                 Nothing more starts on its own until you move one of these rows.",
                made.id.0
            )
        );
    }

    /// cb's next step always hands ca another piece; ca's work turn closes
    /// each. The chain stops at the ceiling, says so once, and starts again
    /// when Yuki moves a row in it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_chain_with_no_person_stops_at_the_ceiling_and_a_person_starts_it_again() {
        let (mut i, room, _) = crew("ceiling-chain", &["ca", "cb"]).await;
        ceilings(&i.home).lock().unwrap().insert(i.home.clone(), 3);
        let log = scripted(&mut i, |k, phase| {
            match (k.agent.0.as_str(), phase) {
            ("ca", Phase::Work { task, .. }) => Says::new("done").calling(
                "task_act",
                json!({"id": task.0, "act": "close", "note": "done"}),
            ),
            ("cb", Phase::Check) => Says::new("hand ca the next piece"),
            ("cb", Phase::NextStep { .. }) => Says::new("handed").calling(
                "assign_task",
                json!({"title": "the next piece", "to": "ca", "verb": "do", "pointer": "docs/next.md"}),
            ),
            _ => Says::new("PASS"),
        }
        });
        row(
            &i,
            &room,
            person("yuki"),
            agent(&i, "ca"),
            "yuki",
            "the first piece",
            None,
        );
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        until_settled(&i.home).await;
        assert_eq!(
            asked(&log, "next_step").len(),
            3,
            "rounds at 0, 1 and 2 steps"
        );
        assert_eq!(
            asked(&log, "check").len(),
            3,
            "and no check at 3: nothing spent past it"
        );
        let said = next_steps(&i.home).load().said_at_ceiling;
        assert_eq!(said.len(), 1, "{said:?}");
        let stopped: TaskId = said.iter().next().unwrap().clone();
        // Yuki moves the row it stopped at: the chain starts again from nought.
        let tasks = Tasks::open(&i.home).unwrap();
        tasks
            .append(
                &stopped,
                &room,
                Some(person("yuki")),
                TaskAct::Reopened { note: None },
            )
            .unwrap();
        ends(&i, &room, &stopped, person("yuki"), closed("carry on")).await;
        assert_eq!(asked(&log, "next_step").len(), 6, "three more");
        assert_eq!(
            next_steps(&i.home).load().said_at_ceiling.len(),
            2,
            "said once per row"
        );
    }
}

/// **Restart** (#884 PR 2, LLD test 12).
#[cfg(test)]
mod after_a_restart {
    use super::a_round_when_a_row_ends::*;
    use super::*;
    use crate::hermetic::Says;
    use vilago_core::Tasks;

    /// A row ended in the store with no wake pass after it; the end's seq.
    fn ended_unseen(i: &crate::hermetic::Install, room: &ConvId, title: &str) -> u64 {
        let id = row(i, room, person("yuki"), agent(i, "n1"), "yuki", title, None);
        Tasks::open(&i.home)
            .unwrap()
            .append(&id, room, Some(agent(i, "n1")), closed("done"))
            .unwrap()
            .seq
    }

    /// A wake pass's cursor moved past `seq`, as one that saw it would leave it.
    fn passed(i: &crate::hermetic::Install, seq: u64) {
        crate::board::wake_cursor(&i.home)
            .update(|c| *c = (*c).max(seq))
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_end_whose_round_never_began_runs_once_at_boot() {
        let (mut i, room, _) = crew("restart-once", &["n1", "n2"]).await;
        let log = scripted(&mut i, |_, _| Says::new("PASS"));
        at_boot(Here::new(&i.home, &i.accounts, &i.st)).unwrap();
        // A pass queued it, and the process stopped before its round began.
        let seq = ended_unseen(&i, &room, "the report");
        next_steps(&i.home)
            .update(|n| n.note_queued(&[seq]))
            .unwrap();
        passed(&i, seq);
        at_boot(Here::new(&i.home, &i.accounts, &i.st)).unwrap();
        until_settled(&i.home).await;
        at_boot(Here::new(&i.home, &i.accounts, &i.st)).unwrap();
        until_settled(&i.home).await;
        assert_eq!(who(&asked(&log, "check")), vec!["n2"]);
    }

    /// **An end an older harness's pass went past gets no round** (the final
    /// review): rolled back and forward again, nothing it saw is replayed,
    /// and the floor moves past it.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_end_an_older_harness_passed_gets_no_round_after_a_roll_forward() {
        let (mut i, room, _) = crew("restart-forward", &["n1", "n2"]).await;
        let log = scripted(&mut i, |_, _| Says::new("PASS"));
        at_boot(Here::new(&i.home, &i.accounts, &i.st)).unwrap();
        let seq = ended_unseen(&i, &room, "seen by the old one");
        passed(&i, seq);
        at_boot(Here::new(&i.home, &i.accounts, &i.st)).unwrap();
        until_settled(&i.home).await;
        assert!(
            asked(&log, "check").is_empty(),
            "{:?}",
            asked(&log, "check")
        );
        assert!(next_steps(&i.home).load().floor >= Some(seq));
    }

    /// **An end no pass has reached is left to the first one**: boot does
    /// not run it, and the wake pass does, once.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_end_no_wake_pass_reached_is_left_to_the_first_one() {
        let (mut i, room, _) = crew("restart-unreached", &["n1", "n2"]).await;
        let log = scripted(&mut i, |_, _| Says::new("PASS"));
        at_boot(Here::new(&i.home, &i.accounts, &i.st)).unwrap();
        ended_unseen(&i, &room, "the late one");
        at_boot(Here::new(&i.home, &i.accounts, &i.st)).unwrap();
        until_settled(&i.home).await;
        assert!(asked(&log, "check").is_empty(), "boot left it");
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        until_settled(&i.home).await;
        assert_eq!(who(&asked(&log, "check")), vec!["n2"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_end_whose_round_began_does_not_run_again_at_boot() {
        let (mut i, room, _) = crew("restart-began", &["n1", "n2"]).await;
        let log = scripted(&mut i, |_, _| Says::new("PASS"));
        at_boot(Here::new(&i.home, &i.accounts, &i.st)).unwrap();
        let id = row(
            &i,
            &room,
            person("yuki"),
            agent(&i, "n1"),
            "yuki",
            "the report",
            None,
        );
        ends(&i, &room, &id, agent(&i, "n1"), closed("done")).await;
        at_boot(Here::new(&i.home, &i.accounts, &i.st)).unwrap();
        until_settled(&i.home).await;
        assert_eq!(who(&asked(&log, "check")), vec!["n2"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn history_before_the_first_boot_never_gets_a_round() {
        let (mut i, room, _) = crew("restart-history", &["n1", "n2"]).await;
        let log = scripted(&mut i, |_, _| Says::new("PASS"));
        ended_unseen(&i, &room, "an old one");
        at_boot(Here::new(&i.home, &i.accounts, &i.st)).unwrap();
        until_settled(&i.home).await;
        assert!(asked(&log, "check").is_empty());
    }
}
