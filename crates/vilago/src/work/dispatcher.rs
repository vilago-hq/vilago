//! **The dispatcher** (#2256 PR 2; D3 of
//! `docs/designs/2026-12-20-several-work-turns.md`): what starts a work
//! turn, in place of the work lanes. Those were two locks a turn waited on:
//! one per agent and room (`WORK_LANES`), and one per agent and pointer
//! (`SAME_WORK`, #1802), taken after the first.
//!
//! **Turns wait in a queue per agent and room** ([`super::LaneQueue`]). Its
//! rows go in [`super::place`]'s order: a stat, then a row a stat paused,
//! then urgent rows as they were marked, then the rest as they came. Its
//! next steps (`|next`) go before its rows, as they ran between rows on the
//! lane. [`dispatch`] asks [`slots::admit_held`] of every queued turn of the
//! install in that order, under the queues' lock, and starts each it lets
//! through on a slot.
//!
//! **The rules are the lanes'**, at `"per-chat"`, the default until PR 5:
//! - one turn at a time per agent and room. Two turns resuming one session
//!   at once is wrong, not slow: one conversation is dropped (#239). A row
//!   in one room no longer waits for the agent's work in another (#618);
//! - one turn at a time per agent on one thing. Two turns of one builder,
//!   on two rows about one issue in two rooms, worked one worktree together
//!   (#1802: t7719, and t7752 on t7719's issue with a `#fragment`). So the
//!   pointer is compared as the work it names (`Pointer::work`, #1798).
//!
//! **A turn told to wait holds nothing** (requirement 2.2). It stays in its
//! queue with its reason, and the turn behind it is asked in its turn. That
//! is the one change a person sees at `"per-chat"`. A row whose pointer its
//! agent is working in another chat used to wait on its own chat's lane, and
//! every row behind it waited with it. Now only it waits, and its chat is
//! told once what it waits for (D8, [`pointer_waits_text`]). A row waiting
//! for its pointer in its own chat gets the queued-behind line alone, as
//! before.
//!
//! **What each wait does:**
//! - **the update's hold, or a pause:** it stays queued, and the install
//!   looks again every [`LOOK_AGAIN`] while one does. Neither has an event
//!   of its own: each waiting turn looked as often for itself before, and
//!   held its lane while it did;
//! - **its agent going or gone:** it's let go, as its turn let it go before;
//! - **`after`:** it's let go, as its turn let it go before. The wake pass
//!   hands it out when what it comes after has ended;
//! - **its provider entry held:** its row waits on the hold, unclaimed, and
//!   the reset hands it back (`holds::waiting_on`, `work::hand_back_held`),
//!   as a turn that met the hold did. Its chat is told what a held job's
//!   chat is told ([`held_text`]); a rate limit says nothing, as before;
//! - **the same row, the same pointer, or its chat busy:** it stays queued,
//!   and the turn that ends asks again.
//!
//! **[`dispatch`] runs** when a turn is queued, when one ends, and while a
//! hold no event ends is held. There's no other polling. A turn's own waits
//! (`updating::wait_out`, `paused::wait_out`, the `after` check in
//! `prepare_work_turn`) stay, for a hold that begins between the dispatcher's
//! read and the turn, and for a test that runs `work_turn` itself.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use vilago_core::{ConvId, InstanceKey, TaskId};

use super::slots::{self, Admit, Holds, Running, Wait};
use super::{lane_queues, state, Back, LaneKey, LaneRun, OwedWork, Phase, Queued, Work};
use crate::serve::recording_a_panic;
use crate::stops::StopKey;

/// **How often a turn waiting on the update or a pause is looked at
/// again**: as often as `updating::wait_out` and `paused::wait_out` look.
#[cfg(not(test))]
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_secs(15);
#[cfg(test)]
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_millis(20);

/// **A next step's turn** (#884 PR 2), run once it has its slot. It records
/// its own panic.
pub(crate) type StepTurn = Box<dyn FnOnce() -> futures::future::BoxFuture<'static, ()> + Send>;

/// **A next step waiting at the front of its room's queue**, with the owed
/// work its round took for it.
pub(crate) struct QueuedStep {
    came: u64,
    run: StepTurn,
    _owed: OwedWork,
}

/// **What a next step is counted as in the slots**: one per agent and room,
/// so two of one room's next steps, on its one `|next` session, never run
/// together (`Wait::Row`). Never a row's id, which is `t<n>`. A log line
/// shows it as `slots::shown` does, without the room.
fn step_id(room: &ConvId) -> TaskId {
    TaskId(format!("|next {}", room.0))
}

/// **The next number in the install's hand-out order** (D3's fairness): what
/// a queued turn's `came` is.
pub(crate) fn came(home: &Path) -> u64 {
    state(home).handed.fetch_add(1, Ordering::Relaxed) + 1
}

/// **Queue `key`'s next step in `room`** (#884 PR 2): before the room's
/// rows, behind what runs there now. `owed` is taken when the round decides
/// on it, so the sweep sees the agent busy from then.
pub(crate) fn queue_step(
    home: &Path,
    key: &InstanceKey,
    room: &ConvId,
    owed: OwedWork,
    run: StepTurn,
) {
    {
        let mut all = lane_queues(home).lock().unwrap_or_else(|e| e.into_inner());
        all.entry((home.to_path_buf(), key.clone(), room.clone()))
            .or_default()
            .steps
            .push(QueuedStep {
                came: came(home),
                run,
                _owed: owed,
            });
    }
    dispatch(home);
}

/// **One agent's standing**, read once a pass for its queued turns.
struct AgentNow {
    gone: bool,
    paused: bool,
    /// Its provider entry, as [`Running::login`] names it.
    login: Option<String>,
    /// The hold on that entry now.
    held: Option<crate::holds::Held>,
    /// When that entry is near a plan limit until (D9), if it is.
    near: Option<u64>,
}

fn agent_now(home: &Path, key: &InstanceKey) -> AgentNow {
    // As `holds::sits_out` reads it: only `Phase::Rows` has another entry.
    let entry = crate::holds::entry_for(home, key, &Phase::Answer);
    AgentNow {
        gone: crate::paused::is_gone(home, key),
        paused: crate::paused::is_paused(home, key),
        login: entry.as_ref().map(|e| {
            format!(
                "{}/{}",
                e.paid_by.as_ref().map_or("install", |h| h.0.as_str()),
                e.name
            )
        }),
        held: entry
            .as_ref()
            .and_then(|e| crate::holds::held_now(home, e, vilago_core::now())),
        near: entry
            .as_ref()
            .and_then(|e| crate::holds::near_until(home, e, vilago_core::now())),
    }
}

/// One queued turn, as a pass asks it.
#[derive(Clone)]
enum Ask {
    Row(TaskId),
    /// A next step, by its `came`.
    Step(u64),
}

/// What a pass started, to spawn once the queues are let go.
enum Started {
    Row(LaneKey, Queued, slots::SlotHeld),
    Step(LaneKey, QueuedStep, slots::SlotHeld),
}

/// What a pass has a chat told, once the queues are let go.
enum Said {
    /// D8's pointer line: `id` waits for `on`.
    Pointer {
        w: Arc<Work>,
        room: ConvId,
        id: TaskId,
        on: TaskId,
    },
    /// A held job's line, for a row.
    Held {
        w: Arc<Work>,
        room: ConvId,
        id: TaskId,
        held: crate::holds::Held,
    },
    /// **D8's line for a cap** (#2256 PR 5): the agent's, the install's, a
    /// login's, or the taper's, which ends at `ends`.
    Cap {
        w: Arc<Work>,
        room: ConvId,
        id: TaskId,
        why: Wait,
        ends: Option<String>,
        /// Until when its entry is near a plan limit (D9), for `Near`'s line.
        near: Option<u64>,
    },
}

/// **Start what may start, in `home`** (D3). Every queued turn is asked
/// [`slots::admit_held`], next steps first, then rows by [`super::place`],
/// install-wide, under the queues' lock: a turn starts on its slot, or
/// waits with its reason and holds nothing. See the module's doc.
pub(crate) fn dispatch(home: &Path) {
    // **Read before the queues are locked**: the board, the settings and
    // the holds are files.
    let (all, rows) = vilago_core::Tasks::open(home)
        .and_then(|t| t.sweep(vilago_core::Sweep::HandOut))
        .map(|s| (s.all, s.rows))
        .unwrap_or_default();
    let settings = slots::Settings::read(home);
    let minute = slots::minute_now(home);
    let update = crate::updating::holding(home);
    let keys: BTreeSet<InstanceKey> = lane_queues(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .map(|l| l.1.clone())
        .collect();
    let agents: BTreeMap<InstanceKey, AgentNow> = keys
        .into_iter()
        .map(|k| {
            let now = agent_now(home, &k);
            (k, now)
        })
        .collect();
    let mut started = Vec::new();
    let mut said = Vec::new();
    let mut again = false;
    // **Agents with a stat newly told to wait** (D6): their running turns'
    // watches look again, for the one a stat at a cap pauses.
    let mut stat_waits: BTreeSet<InstanceKey> = BTreeSet::new();
    {
        let mut queues = lane_queues(home).lock().unwrap_or_else(|e| e.into_inner());
        let mut asks: Vec<((u8, u8, u64), LaneKey, Ask)> = Vec::new();
        for (lane, q) in queues.iter() {
            for st in &q.steps {
                asks.push(((0, 0, st.came), lane.clone(), Ask::Step(st.came)));
            }
            for o in &q.waiting {
                let (place, n) = super::place(rows.iter().find(|r| r.id == o.id), o.came);
                asks.push(((1, place, n), lane.clone(), Ask::Row(o.id.clone())));
            }
        }
        asks.sort_by_key(|a| a.0);
        let mut now = slots::running(home);
        for (_, lane, ask) in asks {
            // Queued after the read: its own pass follows.
            let Some(agent) = agents.get(&lane.1) else {
                continue;
            };
            let Some(q) = queues.get_mut(&lane) else {
                continue;
            };
            let row = match &ask {
                Ask::Row(id) => rows.iter().find(|r| r.id == *id),
                Ask::Step(_) => None,
            };
            let id = match &ask {
                Ask::Row(id) => id.clone(),
                Ask::Step(_) => step_id(&lane.2),
            };
            let turn = Running {
                row: id.clone(),
                agent: lane.1.clone(),
                room: lane.2.clone(),
                pointer: row.map(|r| r.pointer.work().to_string()),
                login: agent.login.clone(),
            };
            let holds = Holds {
                update,
                gone: agent.gone,
                paused: agent.paused,
                held: row.is_some() && agent.held.is_some(),
                // As `prepare_work_turn` reads it.
                after: row.is_some_and(|r| {
                    r.handed_seq != 0 && !vilago_core::named_waits(&r.id, &all, &rows).is_empty()
                }),
                near: agent.near.is_some(),
            };
            let wait = match slots::admit_held(&settings, &now, &turn, &holds, minute) {
                Admit::Start => {
                    let taken = take(q, &ask);
                    q.why.remove(&id);
                    q.told.remove(&id);
                    let Some(taken) = taken else {
                        continue;
                    };
                    q.running += 1;
                    let slot = slots::Slots::take(home, &settings, turn.clone(), minute);
                    now.push(turn);
                    started.push(match taken {
                        Taken::Row(o) => {
                            // Only a pause, or a hold, during the run that
                            // starts now puts a row back.
                            q.paused_now.remove(&o.id);
                            q.held_now.remove(&o.id);
                            Started::Row(lane, o, slot)
                        }
                        Taken::Step(st) => Started::Step(lane, st, slot),
                    });
                    continue;
                }
                Admit::Wait(w) => w,
            };
            let stat = row.is_some_and(|r| {
                r.mark
                    .as_ref()
                    .is_some_and(|m| m.level == vilago_core::Urgency::Stat)
            });
            match &wait {
                Wait::Update | Wait::Paused => again = true,
                Wait::Gone | Wait::After => {
                    println!(
                        "vilago: {} is not worked by {}: {}",
                        slots::shown(&id),
                        lane.1,
                        if wait == Wait::Gone {
                            "its agent is going"
                        } else {
                            "it comes after a row still open"
                        }
                    );
                    let _ = take(q, &ask);
                    q.why.remove(&id);
                    q.told.remove(&id);
                    continue;
                }
                Wait::Held => {
                    if let Some(h) = &agent.held {
                        crate::holds::waiting_on(
                            home,
                            &h.entry,
                            &lane.2,
                            &crate::holds::Waits::Row(&id),
                        );
                        // Recorded on the hold, so its reset hands it back:
                        // let go here. A hold that ended in between kept
                        // nothing, and the row stays for the next pass.
                        if crate::holds::held_rows(home).contains(&id.0) {
                            if let Some(Taken::Row(o)) = take(q, &ask) {
                                said.push(Said::Held {
                                    w: Arc::clone(&o.w),
                                    room: lane.2.clone(),
                                    id: id.clone(),
                                    held: h.clone(),
                                });
                            }
                            q.why.remove(&id);
                            q.told.remove(&id);
                            continue;
                        }
                        again = true;
                    }
                }
                Wait::SameWork(on) => {
                    // **D8's line is for a wait on another chat** (j2's
                    // review of #2276): in this one, the turn it waits for
                    // is the one its chat waits for, and `work_each_room`
                    // said the queued-behind line for it, as before.
                    let elsewhere = now
                        .iter()
                        .any(|r| r.row == *on && r.agent == lane.1 && r.room != lane.2);
                    let w = q.waiting.iter().find(|o| o.id == id).map(|o| &o.w);
                    // At `"slots"` there's no queued-behind line (#2256 PR
                    // 5): this one says it in its own chat too.
                    let line = elsewhere || settings.mode == crate::config::WorkMode::Slots;
                    if let (Some(w), true) = (w, line) {
                        if q.told.insert(id.clone()) {
                            said.push(Said::Pointer {
                                w: Arc::clone(w),
                                room: lane.2.clone(),
                                id: id.clone(),
                                on: on.clone(),
                            });
                        }
                    }
                }
                // **D8's lines for a cap** (#2256 PR 5), once per row. **Not
                // for a row paused for a stat** (D6), which was told it was,
                // nor for a stat that pauses one of its agent's plain rows to
                // start in a moment: a line each would be noise.
                Wait::Agent(_)
                | Wait::Install(_)
                | Wait::Login(_)
                | Wait::Taper
                | Wait::Near(_) => {
                    // **Near a plan limit, a turn's end isn't the only thing
                    // that frees it**: the reset passes, too (D9).
                    let near = matches!(wait, Wait::Near(_));
                    if near {
                        again = true;
                    }
                    let paused = row.is_some_and(|r| r.paused.is_some());
                    // A stat pauses nothing for the back-off, so it's told.
                    let pausing = stat
                        && !near
                        && now.iter().any(|r| {
                            r.agent == lane.1
                                && rows.iter().any(|x| x.id == r.row && x.mark.is_none())
                        });
                    let w = q.waiting.iter().find(|o| o.id == id).map(|o| &o.w);
                    if let (Some(w), false) = (w, paused || pausing) {
                        if q.told.insert(id.clone()) {
                            said.push(Said::Cap {
                                w: Arc::clone(w),
                                room: lane.2.clone(),
                                id: id.clone(),
                                why: wait.clone(),
                                ends: slots::taper_ends(&settings),
                                near: agent.near,
                            });
                        }
                    }
                }
                _ => {}
            }
            if stat && q.why.get(&id) != Some(&wait) {
                stat_waits.insert(lane.1.clone());
            }
            q.why.insert(id, wait);
        }
        for (lane, q) in queues.iter_mut() {
            if q.running > 0 && stat_waits.contains(&lane.1) {
                q.joined += 1;
            }
        }
        queues.retain(|_, q| {
            !q.waiting.is_empty()
                || !q.steps.is_empty()
                || q.running > 0
                || !q.paused_now.is_empty()
                || !q.held_now.is_empty()
        });
    }
    for s in started {
        match s {
            Started::Row(lane, o, slot) => {
                tokio::spawn(run_a_row(lane, o, slot));
            }
            Started::Step(lane, st, slot) => {
                tokio::spawn(run_a_step(lane, st, slot));
            }
        }
    }
    for s in said {
        tokio::spawn(say(s));
    }
    if again {
        look_again(home);
    }
}

/// What [`take`] took from a queue.
enum Taken {
    Row(Queued),
    Step(QueuedStep),
}

/// **Take `ask`'s turn out of `q`**, or `None` when it's gone already.
fn take(q: &mut super::LaneQueue, ask: &Ask) -> Option<Taken> {
    match ask {
        Ask::Row(id) => {
            let at = q.waiting.iter().position(|o| o.id == *id)?;
            Some(Taken::Row(q.waiting.remove(at)))
        }
        Ask::Step(came) => {
            let at = q.steps.iter().position(|s| s.came == *came)?;
            Some(Taken::Step(q.steps.remove(at)))
        }
    }
}

/// **Look again in [`LOOK_AGAIN`]**, once for the install however many
/// turns wait on a hold no event ends.
fn look_again(home: &Path) {
    #[cfg(test)]
    if state(home).no_looks.load(Ordering::SeqCst) {
        return;
    }
    if state(home).relook.swap(true, Ordering::SeqCst) {
        return;
    }
    let home = home.to_path_buf();
    tokio::spawn(async move {
        tokio::time::sleep(LOOK_AGAIN).await;
        state(&home).relook.store(false, Ordering::SeqCst);
        dispatch(&home);
    });
}

/// **One row's work turn, on its slot** (D3): its panic recorded in its
/// room. A row its watch paused for a stat goes back in its queue (#1649)
/// before the slot is given back, so nothing else of its chat starts in
/// between, and then the queues are asked again. So does a row its agent's
/// pause held (#2256 PR 6), saying nothing: it waits there, holding no
/// slot, until the agent is resumed.
async fn run_a_row(lane: LaneKey, q: Queued, slot: slots::SlotHeld) {
    let running = LaneRun::start(lane.clone(), &q.id);
    // For the panic record alone, which is built before the turn opens the
    // row. A row this cannot read still gets its panic said, which is what
    // `recording_a_panic`'s `Option` is for.
    let conv = vilago_core::Tasks::open(&q.w.home)
        .and_then(|t| super::row_conv(&t, &q.id))
        .ok()
        .flatten();
    recording_a_panic(&q.w.home, conv.as_ref(), &q.w.key, async {
        if let Err(e) = super::work_turn(&q.w, &q.id).await {
            eprintln!("vilago: {} could not work {}: {e:#}", q.w.key, q.id.0);
        }
    })
    .await;
    drop(running);
    let back = super::paused_this_run(&lane, &q);
    if back == Back::Paused {
        tokio::spawn(super::say_paused(
            Arc::clone(&q.w),
            lane.2.clone(),
            q.id.clone(),
        ));
    }
    ended(lane, (back != Back::No).then_some(q), slot);
}

/// **Why an agent's running work is stopped** (#2256 PR 6; D6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    /// Its person paused it: each row is held, and goes back in its queue.
    Paused,
    /// Its person is removing it: `Step::Rows` cancels each row next.
    Removed,
}

/// **The cause a stopped turn's outcome says** (#2256 PR 6): "stopped: Yuki
/// paused Ariel - q1", or "... removed ...".
fn stopped_by(
    registry: &vilago_core::Humans,
    key: &InstanceKey,
    why: Why,
) -> vilago_core::stop::Cause {
    let agent = registry.shown(&key.agent);
    vilago_core::stop::Cause {
        by: registry.party_name(&vilago_core::Party::Human {
            human: key.human.clone(),
        }),
        how: match why {
            Why::Paused => vilago_core::stop::How::Held(agent),
            Why::Removed => vilago_core::stop::How::Removed(agent),
        },
    }
}

/// **Stop every work turn `key` runs now** (#2256 PR 6; D6), for its
/// person's Pause or Remove: each of its rows with a slot whose turn is
/// running, in every chat and at either mode, through the row's `StopKey`.
/// Not its next steps, nor its answer turns, which hold no slot; and no
/// other agent's. A turn not yet entered is stopped as it enters
/// ([`held_if_paused`]). See [`hold`] for what a pause does to each row.
///
/// The turns stopped, for a removal to wait on.
pub(crate) fn stop_every_turn_of(
    home: &Path,
    registry: &vilago_core::Humans,
    key: &InstanceKey,
    why: Why,
) -> Vec<StopKey> {
    let cause = stopped_by(registry, key, why);
    let mut stopped = Vec::new();
    // A next step's slot is `step_id`'s.
    for r in slots::running(home)
        .into_iter()
        .filter(|r| r.agent == *key && !r.row.0.starts_with("|next "))
    {
        let at = StopKey::for_work(home, &r.room, key, &r.row);
        if let Some(stop) = crate::stops::stoppable(&at) {
            hold(home, key, &r.room, &r.row, &stop, &cause, why);
            stopped.push(at);
        }
    }
    stopped
}

/// **A work turn of an agent paused or going, stopped as it is entered**
/// (#2256 PR 6): a pause or a removal carried out while the turn was being
/// set up found no turn to stop. Asked once its token is in the registry
/// (`take_turn_bounded`), so whichever comes second sees the other.
pub(crate) fn held_if_paused(
    home: &Path,
    registry: &vilago_core::Humans,
    key: &InstanceKey,
    room: &ConvId,
    row: &TaskId,
    stop: &vilago_core::stop::Stop,
) {
    let why = if crate::paused::is_gone(home, key) {
        Why::Removed
    } else if crate::paused::is_paused(home, key) {
        Why::Paused
    } else {
        return;
    };
    hold(
        home,
        key,
        room,
        row,
        stop,
        &stopped_by(registry, key, why),
        why,
    );
}

/// **One row's turn, stopped** (#2256 PR 6). **For a pause**, the row is
/// marked first to go back in its queue when its run ends
/// (`work::paused_this_run`), so it holds no slot while its agent is paused
/// and goes first once it's resumed; then, its turn stopped, it gets one
/// `TaskAct::Held`, written by the harness only while it is still `Claimed`
/// and `key`'s: a row that ended or moved in the meantime gets nothing, and
/// doesn't go back. A stat row is stopped too: the pause wins. **For a
/// removal**, no line and no mark.
fn hold(
    home: &Path,
    key: &InstanceKey,
    room: &ConvId,
    row: &TaskId,
    stop: &vilago_core::stop::Stop,
    cause: &vilago_core::stop::Cause,
    why: Why,
) {
    if why == Why::Paused {
        lane_queues(home)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry((home.to_path_buf(), key.clone(), room.clone()))
            .or_default()
            .held_now
            .insert(row.clone());
    }
    println!("vilago: the work on {}: {cause}", row.0);
    stop.stop(cause.clone());
    #[cfg(test)]
    {
        let hook = state(home)
            .before_the_hold
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(hook) = hook {
            hook(row);
        }
    }
    if why == Why::Paused {
        let me = vilago_core::Party::Agent {
            instance: key.clone(),
        };
        let wrote = vilago_core::Tasks::open(home).and_then(|t| {
            t.apply_as_harness(
                row,
                room,
                None,
                None,
                vilago_core::TaskAct::Held {
                    why: "paused".into(),
                },
                |r| r.state == vilago_core::State::Claimed && r.addressee == me,
            )
        });
        if let Err(e) = wrote {
            eprintln!("vilago: {} wasn't noted held: {e:#}", row.0);
        }
    }
}

/// **What a test runs between a pause's stop of a row and its `Held`
/// line** ([`stop_every_turn_of`]), with the row: once, for its home.
#[cfg(test)]
pub(crate) type BeforeTheHold = Box<dyn FnOnce(&TaskId) + Send>;

/// See [`BeforeTheHold`].
#[cfg(test)]
pub(crate) fn before_the_hold(home: &Path, run: BeforeTheHold) {
    *state(home)
        .before_the_hold
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(run);
}

/// **A test's dispatcher that never looks again by itself**
/// ([`look_again`]): what waits on a pause starts only when an event asks,
/// as a resume does.
#[cfg(test)]
pub(crate) fn no_looks_again(home: &Path) {
    state(home).no_looks.store(true, Ordering::SeqCst);
}

/// **One next step's turn, on its slot**: then the queues are asked again.
async fn run_a_step(lane: LaneKey, st: QueuedStep, slot: slots::SlotHeld) {
    let QueuedStep { run, _owed, .. } = st;
    run().await;
    ended(lane, None, slot);
    drop(_owed);
}

/// **A turn on `lane` ended**: `back` goes back in its queue, once, as
/// [`super::enqueue`] keeps it (the wake pass after the stopped turn may
/// have queued it already), then its slot is given back, and the queues
/// are asked again.
fn ended(lane: LaneKey, back: Option<Queued>, slot: slots::SlotHeld) {
    let home = lane.0.clone();
    {
        let mut all = lane_queues(&home).lock().unwrap_or_else(|e| e.into_inner());
        let q = all.entry(lane).or_default();
        q.running = q.running.saturating_sub(1);
        if let Some(b) = back {
            if !q.waiting.iter().any(|o| o.id == b.id) {
                q.waiting.push(b);
            }
        }
        drop(slot);
    }
    dispatch(&home);
}

/// **What a row's chat is told when it waits for its pointer** (D8): the
/// row it waits for by its title, or "another task" when its room may not
/// see that row (#1826). Said once per row, as the agent, and only when that
/// row runs in another chat: in its own, the queued-behind line says it.
pub(crate) fn pointer_waits_text(waiting: Option<&str>, on: Option<&str>) -> String {
    let q = |t: Option<&str>, or: &str| t.map_or_else(|| or.to_string(), |t| format!("\"{t}\""));
    format!(
        "⏸️ {} waits for {}, which is on the same thing.",
        q(waiting, "A task"),
        q(on, "another task")
    )
}

/// **What a row's chat is told when its agent is at its cap** (D8; #2256
/// PR 5): the rows it's on that this chat may see, by title, and the rest
/// as "in another chat" (#1826; section 10's test 11). Never how many it
/// may run (Q5).
pub(crate) fn agent_cap_text(waiting: Option<&str>, named: &[String], unnamed: usize) -> String {
    let mut on: Vec<String> = named.iter().map(|t| format!("\"{t}\"")).collect();
    match unnamed {
        0 => {}
        1 => on.push("one in another chat".into()),
        n => on.push(format!("{n} in other chats")),
    }
    let on = match on.as_slice() {
        [] => "as much as I take on at once".to_string(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    };
    format!(
        "⏸️ {} waits: I'm already on {on}. I'll start it when one's done.",
        titled(waiting)
    )
}

/// **What a row's chat is told at the install's cap** (D8).
pub(crate) fn install_cap_text(waiting: Option<&str>) -> String {
    format!(
        "⏸️ {} waits: this server is running as much work as it can. I'll start it when \
         there's room.",
        titled(waiting)
    )
}

/// **What a row's chat is told at its login's cap** (#2256 PR 5).
pub(crate) fn login_cap_text(waiting: Option<&str>) -> String {
    format!(
        "⏸️ {} waits: the AI account I work on is running as much work as it can at once. \
         I'll start it when there's room.",
        titled(waiting)
    )
}

/// **What a row's chat is told near a Claude plan limit** (#2256 D9, D8):
/// work goes one task at a time until the limit's reset, which is in the
/// person's own time. Said once per waiting row; Codex never gets it.
pub(crate) fn near_text(waiting: Option<&str>, until: Option<&str>) -> String {
    format!(
        "⏸️ {} waits: your Claude plan is near its limit, so I'm doing one task at a time \
         until {}.",
        titled(waiting),
        until.unwrap_or("it resets")
    )
}

/// **What a row's chat is told during the taper** (D7, D8).
pub(crate) fn taper_text(waiting: Option<&str>, ends: Option<&str>) -> String {
    format!(
        "⏸️ {} waits until after tonight's update, about {}.",
        titled(waiting),
        ends.unwrap_or("03:45")
    )
}

/// A row's title in quotes, or "A task".
fn titled(t: Option<&str>) -> String {
    t.map_or_else(|| "A task".to_string(), |t| format!("\"{t}\""))
}

/// **What `w`'s agent runs now beside `id`, as `room` may name it** (D8):
/// the titles its people may see, and how many they may not.
fn on_now(w: &Work, room: &ConvId, id: &TaskId) -> (Vec<String>, usize) {
    let mut named = Vec::new();
    let mut unnamed = 0;
    for r in slots::running(&w.home) {
        if r.agent != w.key || r.row == *id || r.row.0.starts_with("|next ") {
            continue;
        }
        match super::running_title(&w.home, &r.row, room, &w.st.registry) {
            Some(t) => named.push(t),
            None => unnamed += 1,
        }
    }
    (named, unnamed)
}

/// **What a row's chat is told when its provider entry is held** (#957 PR
/// 2): what a held job's chat is told, with the row's title for the job's.
/// `None` for a rate limit, which says nothing.
pub(crate) fn held_text(
    w: &Work,
    room: &ConvId,
    id: &TaskId,
    h: &crate::holds::Held,
) -> Option<String> {
    let when = crate::refusals::clock(&w.home, &w.key.human);
    // **The founder's subscription is said as theirs** (#996), as
    // `holds::tell` says it.
    let payer = h
        .entry
        .paid_by
        .as_ref()
        .filter(|p| **p != w.key.human)
        .map(|p| crate::reviews::owner_of(&w.st.registry, p));
    let title = super::running_title(&w.home, id, room, &w.st.registry)
        .map_or_else(|| "A task".to_string(), |t| format!("\"{t}\""));
    crate::refusals::job_waits(&w.key.agent.0, &title, h, &when, payer.as_deref())
}

/// **Say `s` in its chat**, as the agent and on the room's timeline, as
/// `say_queued_behind` says its line.
async fn say(s: Said) {
    let (w, room, text, reason) = match s {
        Said::Pointer { w, room, id, on } => {
            let text = format!(
                "[{}] {}",
                w.key.agent.0,
                pointer_waits_text(
                    super::running_title(&w.home, &id, &room, &w.st.registry).as_deref(),
                    super::running_title(&w.home, &on, &room, &w.st.registry).as_deref(),
                )
            );
            (
                w,
                room,
                text,
                "an agent works one thing in one turn at a time",
            )
        }
        Said::Held { w, room, id, held } => {
            let Some(text) = held_text(&w, &room, &id, &held) else {
                return;
            };
            (
                w,
                room,
                text,
                "a held provider is asked nothing until its reset",
            )
        }
        Said::Cap {
            w,
            room,
            id,
            why,
            ends,
            near,
        } => {
            let title = super::running_title(&w.home, &id, &room, &w.st.registry);
            let line = match why {
                Wait::Near(_) => {
                    let when = crate::refusals::clock(&w.home, &w.key.human);
                    near_text(title.as_deref(), near.map(&when).as_deref())
                }
                Wait::Agent(_) => {
                    let (named, unnamed) = on_now(&w, &room, &id);
                    agent_cap_text(title.as_deref(), &named, unnamed)
                }
                Wait::Install(_) => install_cap_text(title.as_deref()),
                Wait::Login(_) => login_cap_text(title.as_deref()),
                _ => taper_text(title.as_deref(), ends.as_deref()),
            };
            let text = format!("[{}] {line}", w.key.agent.0);
            (
                w,
                room,
                text,
                "an agent runs as many tasks at once as its caps allow",
            )
        }
    };
    let Some(ctx) =
        w.st.registry
            .instances
            .iter()
            .find(|i| i.key() == w.key)
            .and_then(|i| w.accounts.get(&i.account))
    else {
        return;
    };
    if let Ok(tl) = vilago_core::Timeline::open(&w.home, &room) {
        let _ = tl.append(
            vilago_core::Actor::Harness,
            None,
            vilago_core::EventKind::Decision {
                what: text.clone(),
                reason: reason.into(),
            },
        );
    }
    let sent = match crate::rooms::reach_conv(ctx, &w.st.registry, &room).await {
        Ok(Some(chat)) => crate::dc::send_text(ctx, chat, text).await.map(|_| ()),
        Ok(None) => Err(anyhow::anyhow!("{} is not a chat on its account", room.0)),
        Err(e) => Err(e),
    };
    if let Err(e) = sent {
        eprintln!("vilago: {} could not say what waits: {e:#}", w.key);
    }
}

/// **What waits in `home`'s queues, and why**, as the last pass left it:
/// for a test's wait to say when it runs out.
#[cfg(test)]
pub(crate) fn waiting(home: &Path) -> Vec<(String, Option<Wait>)> {
    lane_queues(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .flat_map(|q| {
            q.waiting
                .iter()
                .map(|o| (o.id.0.clone(), q.why.get(&o.id).cloned()))
                .chain(
                    q.steps
                        .iter()
                        .map(|s| (format!("next step {}", s.came), None)),
                )
                .collect::<Vec<_>>()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **D8's line for a row waiting for its pointer**, by both titles, and
    /// "another task" for a row its room may not see (#1826).
    #[test]
    fn a_wait_for_the_pointer_is_said_by_both_titles() {
        assert_eq!(
            pointer_waits_text(Some("the report"), Some("fix #12")),
            "⏸️ \"the report\" waits for \"fix #12\", which is on the same thing."
        );
        assert_eq!(
            pointer_waits_text(Some("the report"), None),
            "⏸️ \"the report\" waits for another task, which is on the same thing."
        );
        assert_eq!(
            pointer_waits_text(None, None),
            "⏸️ A task waits for another task, which is on the same thing."
        );
    }

    /// **D8's lines for the caps** (#2256 PR 5): a row of another chat its
    /// people may not see is "one in another chat" (section 10's test 11),
    /// and no line says how many may run (Q5).
    #[test]
    fn the_cap_lines_name_what_this_chat_may_see_and_no_count() {
        assert_eq!(
            agent_cap_text(Some("the report"), &["A".into(), "B".into()], 1),
            "⏸️ \"the report\" waits: I'm already on \"A\", \"B\" and one in another \
             chat. I'll start it when one's done."
        );
        assert_eq!(
            agent_cap_text(Some("the report"), &[], 3),
            "⏸️ \"the report\" waits: I'm already on 3 in other chats. I'll start it when \
             one's done."
        );
        assert_eq!(
            agent_cap_text(None, &["A".into()], 0),
            "⏸️ A task waits: I'm already on \"A\". I'll start it when one's done."
        );
        assert_eq!(
            install_cap_text(Some("x")),
            "⏸️ \"x\" waits: this server is running as much work as it can. I'll start it \
             when there's room."
        );
        assert_eq!(
            taper_text(Some("x"), Some("03:45")),
            "⏸️ \"x\" waits until after tonight's update, about 03:45."
        );
        for line in [
            agent_cap_text(Some("x"), &["A".into(), "B".into()], 0),
            install_cap_text(Some("x")),
            login_cap_text(Some("x")),
            taper_text(Some("x"), None),
        ] {
            assert!(!line.contains(" of "), "no count of a cap: {line}");
        }
    }

    /// **D8's line near a plan limit** (#2256 D9), as the taper's is said:
    /// the reset in the person's time, no count, and the same for a row with
    /// no title.
    #[test]
    fn the_near_line_says_one_at_a_time_until_the_reset() {
        assert_eq!(
            near_text(Some("the report"), Some("3:40 PM")),
            "⏸️ \"the report\" waits: your Claude plan is near its limit, so I'm doing one \
             task at a time until 3:40 PM."
        );
        assert_eq!(
            near_text(None, None),
            "⏸️ A task waits: your Claude plan is near its limit, so I'm doing one task at \
             a time until it resets."
        );
        assert!(!near_text(Some("x"), Some("1:00 AM")).contains(" of "));
    }

    /// **A next step is counted by its room**: two of one room's are one
    /// slot's (`Wait::Row`), and two rooms' are two. Never a row's id.
    #[test]
    fn a_next_step_is_counted_by_its_room() {
        let (a, b) = (ConvId("a".into()), ConvId("b".into()));
        assert_eq!(step_id(&a), step_id(&a));
        assert_ne!(step_id(&a), step_id(&b));
        assert!(!step_id(&a).0.starts_with('t'));
    }
}
