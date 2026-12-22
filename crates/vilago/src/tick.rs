//! **The housekeeping tick** (#1696, architecture review W2 e): the work no
//! arriving message triggers, which `serve::run_inner`'s loop does every
//! [`HOUSEKEEPING_SECS`](crate::serve::HOUSEKEEPING_SECS), moved here from its
//! arm as it was, in the same order.
//!
//! **A list of jobs** (`JOBS`): each a function of this module, and
//! [`housekeeping`] runs them in that order. What must come before what is
//! asserted on the list (`general_tests`, `work`), and those tests check that
//! `housekeeping` calls it in order.
//!
//! **What uses the network runs beside the loop** and is taken up on a later
//! pass: an agent's, an edit's and an invite's provider checks
//! (`provision::check_off_the_loop`, whose end nudges the loop), an approved
//! action or install (`questions`, on the blocking pool), tonight's tool
//! update, local servers' versions, the old build output's clean-up, a quiet
//! conversation's capture and idle CLIs' ends. The jobs awaited here read
//! and write this install's files and dc-core's own database.

use crate::accounts::account_snapshot;
use crate::accounts::AccountMap;
use crate::capture;
use crate::capture::capture_quiet;
use crate::claude_code::reap_idle_agents;
use crate::cli::Lanes;
use crate::config;
use crate::dc::Accounts;
use crate::handoff;
use crate::ladders::top_up_ladders;
use crate::ring::expire_owed;
use crate::schedules::SWEEP_EVERY_SECS;
use crate::serve::carry_out_decisions;
use crate::state::State;
use crate::walk::queue_the_retries;
use crate::walk::Queues;
use crate::work::sweep_stranded_rows;
use std::path::Path;
use std::sync::Arc;

/// **The tick's jobs, in the order [`housekeeping`] runs them** (#1696): each
/// a function of this module. What must come before what is asserted on this
/// list, and the tests that do so check that `housekeeping` calls it in order.
#[cfg(test)]
pub(crate) const JOBS: &[&str] = &[
    "post_the_codes_owed",
    "carry_out_the_decisions",
    "keep_the_avatars_and_ladders",
    "carry_out_what_turns_left",
    "start_the_background_work",
    "queue_what_is_due",
    "keep_the_cards_current",
    "follow_names_and_visits",
    "tell_what_code_has_to_say",
    "expire_what_has_run_out",
    "now_and_then",
];

/// **One housekeeping tick**: `JOBS`, in order, on the loop's own accounts,
/// state and snapshot, which a job may change. `run_inner`'s housekeeping
/// arm, as it was.
// Nine, each one of the loop's own: grouping them would be a second shape of
// the loop's locals, made only to be taken apart here.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn housekeeping(
    home: &Path,
    accounts: &mut Accounts,
    st: &mut Arc<State>,
    accts: &mut AccountMap,
    cfg: &config::Config,
    queues: &Queues,
    lanes: &Lanes,
    last_capture: &mut std::time::Instant,
    last_sweep: &mut std::time::Instant,
) {
    post_the_codes_owed(home, accts, st).await;
    carry_out_the_decisions(home, accounts, st, accts, lanes).await;
    keep_the_avatars_and_ladders(home, accounts, st, cfg).await;
    *accts = account_snapshot(accounts);
    carry_out_what_turns_left(home, accts, st).await;
    // **Not while an update waits** (#1637): each of the steps
    // this holds starts a turn, or (the tool update) holds
    // `in-flight/` as a turn does.
    let update_waits = crate::updating::holding(home);
    start_the_background_work(home, accts, st, update_waits);
    queue_what_is_due(home, accts, st, queues, lanes, update_waits).await;
    keep_the_cards_current(home, accts, st).await;
    follow_names_and_visits(home, accts, st).await;
    tell_what_code_has_to_say(home, accts, st).await;
    expire_what_has_run_out(home);
    now_and_then(home, accts, st, last_capture, last_sweep).await;
}

/// **A code's ask or end that wasn't posted, tried again.**
async fn post_the_codes_owed(home: &Path, accts: &AccountMap, st: &Arc<State>) {
    // **A code's ask or end that wasn't posted is tried again**
    // (#1208 PR B1; deploy's flow review of #1232, F4).
    crate::typed_codes::post_owed(vilago_home::here::Here::new(home, accts, st)).await;
    // And a login's picture that wasn't posted (Yuki, 2026-11-24).
    crate::site_shots::post_owed(vilago_home::here::Here::new(home, accts, st)).await;
}

/// **What was decided, carried out**, and the invites that ended, ended:
/// before the snapshot, so an account added or removed here is in it.
async fn carry_out_the_decisions(
    home: &Path,
    accounts: &mut Accounts,
    st: &mut Arc<State>,
    accts: &AccountMap,
    lanes: &Lanes,
) {
    // Provisioning does not need a message to arrive. An agent
    // asked for just before a quiet period would otherwise wait
    // for the next one.
    // Before the snapshot below, so an account added or removed
    // here is in it.
    carry_out_decisions(home, accounts, st, accts, lanes).await;
    // **Pauses and resumes asked on a card, saved; and an agent being
    // removed, taken a step further** (#2214).
    if crate::paused::something_asked(home) {
        let st = std::sync::Arc::make_mut(st);
        crate::paused::carry_out(home, st);
        crate::removing::carry_out(home, accounts, st).await;
    }
    if let Err(e) = crate::inviting::end_invites(home, accounts, std::sync::Arc::make_mut(st)).await
    {
        eprintln!("vilago: could not end invites: {e:#}");
    }
}

/// **Each agent's avatar kept current, and every live provider's effort
/// ladder listed.**
async fn keep_the_avatars_and_ladders(
    home: &Path,
    accounts: &Accounts,
    st: &Arc<State>,
    cfg: &config::Config,
) {
    // After the edits, so a model or effort just applied is drawn
    // within the same tick; and a colour picked on the card, an
    // agent just made, or a model edited in config.toml within the
    // next (#635). Costs file reads for an agent whose avatar is
    // already right.
    crate::badge::reconcile(home, st, accounts).await;
    // An agent asked for mid-run can be the first thing to put a
    // provider in use, and its effort would go unchecked until the
    // next restart. Reads the cache and returns when every live
    // provider has already answered, which is every tick after the
    // first; `Asking` is what stops a 40-second listing being
    // started again by the next tick.
    top_up_ladders(home, cfg, st);
}

/// **What turns asked for and a transient failure left, carried out**: the
/// backstop.
async fn carry_out_what_turns_left(home: &Path, accts: &AccountMap, st: &Arc<State>) {
    // **The backstop, not the usual path** (#680). What a turn
    // asks for is carried out the moment it ends; this catches
    // what a transient failure left, and the NEXT question once
    // the one before it is answered -- answering is not a turn,
    // so nothing else follows it.
    crate::drains::carry_out_what_turns_asked(
        vilago_home::here::Here::new(home, accts, st),
        "on the tick",
    )
    .await;
}

/// **Tonight's tool update, local servers' newer versions, and agents' old
/// build output**: each started in the background when it's due.
fn start_the_background_work(home: &Path, accts: &AccountMap, st: &Arc<State>, update_waits: bool) {
    // Tonight's tool update, when it is due and the install is
    // idle (#808). Returns at once; it runs in the background.
    if !update_waits {
        crate::toolupdate::on_tick(home, accts, st);
    }
    // **Local servers' newer versions, looked for** once a day
    // (Ponto step 10b5): never installed, only offered on their
    // pages. Returns at once.
    crate::mcp_local::update::on_tick(home);
    // **Then agents' old build output** (#1139), once tonight's
    // update is done and the install is idle. Returns at once.
    crate::cleanup::on_tick(home, st);
}

/// **What waited and is due now, queued**: retries, late files, holds
/// that reset, and what came while an update waited.
async fn queue_what_is_due(
    home: &Path,
    accts: &AccountMap,
    st: &Arc<State>,
    queues: &Queues,
    lanes: &Lanes,
    update_waits: bool,
) {
    // A message handed back in this run, a minute on (#697). One
    // due under an update's hold is kept as any message then is.
    let now = std::time::Instant::now();
    queue_the_retries(home, accts, st, queues, lanes, now).await;
    if !update_waits {
        // A message waiting for its file, a minute on (#832).
        crate::latefiles::on_tick(home, accts, st, queues, lanes, vilago_core::now()).await;
        // A provider's hold whose reset has come (#957 PR 2).
        crate::holds::on_tick(home, accts, st, queues, lanes, vilago_core::now()).await;
    }
    // What came while an update waited, once it is over (#1637).
    crate::walk::queue_what_was_held(home, accts, st, queues, lanes).await;
    // And what came for an agent its person paused, now it answers (#2214).
    crate::walk::queue_what_was_held_while_paused(home, accts, st, queues, lanes).await;
}

/// **The seat cards' people, the Agent Config cards, and replaced board
/// cards kept current.**
async fn keep_the_cards_current(home: &Path, accts: &AccountMap, st: &Arc<State>) {
    // **Who is unidentified in the founder's groups** (#971 §2.3),
    // for his seat facts just below.
    crate::visiting::note_people(vilago_home::here::Here::new(home, accts, st), false).await;
    // After `apply_pending_edits`, so a change written this tick
    // reaches the card after its result.
    if let Err(e) =
        crate::agentcard::refresh_agent_cards(vilago_home::here::Here::new(home, accts, st)).await
    {
        eprintln!("vilago: could not refresh the Agent Config cards: {e:#}");
    }
    // **Replaced board cards, deleted once due** (#1042).
    crate::board::retire_replaced(home, accts).await;
}

/// **Profile notes, envoys' names and Jobs, and visits, following what
/// changed.**
async fn follow_names_and_visits(home: &Path, accts: &AccountMap, st: &mut Arc<State>) {
    // **Profile notes follow people's names** (#983).
    crate::names::notes_follow(accts, &st.registry).await;
    // **An envoy's name follows its group** (#971 dedicated
    // envoys), saved by the loop.
    crate::envoy_group::names_follow(home, accts, st).await;
    // **A visit ends when they leave the group** (#971 §2.4).
    crate::visiting::visits_follow(home, accts, st).await;
    // **A watch ends when its person leaves the group, or its agent is taken
    // out of it** (#1987).
    crate::observing::follow(home, accts, st).await;
    // **A watch's due batch is judged, and its held alerts sent** (#1987).
    crate::observing::on_tick(home, accts, st).await;
    // **An envoy's changed Job is shown in its groups** (#971).
    crate::envoy_job::on_tick(vilago_home::here::Here::new(home, accts, st)).await;
}

/// **Lines for people from code with no chat at hand.**
async fn tell_what_code_has_to_say(home: &Path, accts: &AccountMap, st: &Arc<State>) {
    // **A person's mail copied again from the start, and caught up again**
    // (#2012): each said once, by the reader's record of it.
    if crate::mail_read::mail_is_linked(home) {
        // **Mail's reader started again when it stops** (#2167): one stopped
        // from outside -- deploy's pause stops it as the harness does -- isn't
        // otherwise started until something asks for mail. And mail down an
        // hour said once, and that it's back.
        for (person, text) in crate::mail_read::keep_reading(home) {
            crate::questions::tell_person_later(&person, text);
        }
        for (person, text) in crate::mail_read::copying_news(home) {
            crate::questions::tell_person_later(&person, text);
        }
    }
    // **Lines for people from code with no chat at hand** (#1246).
    crate::questions::tell_people(accts, st).await;
}

/// **Handoff keys and owed marks that ran out, gone, and idle CLIs ended.**
fn expire_what_has_run_out(home: &Path) {
    // **A handoff key that expired unused is deleted on this
    // clock** (#337): nothing else would, and until it goes, the
    // ciphertext it was made for could still be opened.
    if let Err(e) = handoff::Handoffs::open(home).and_then(|h| h.sweep(vilago_core::now())) {
        eprintln!("vilago: could not sweep expired handoffs: {e:#}");
    }
    expire_owed(home);
    // **A removed agent's files are deleted 30 days on** (#2214).
    crate::removing::delete_old(home, vilago_core::now());
    // **Idle CLI processes end on this clock** (#330), not only
    // when another Claude Code turn happens to start. On the
    // blocking pool and not awaited: ending one can wait up to
    // `END_GRACE`, and the loop must not.
    tokio::task::spawn_blocking(reap_idle_agents);
}

/// **What runs less often than the tick**: quiet conversations' capture,
/// and the board's sweep.
async fn now_and_then(
    home: &Path,
    accts: &AccountMap,
    st: &Arc<State>,
    last_capture: &mut std::time::Instant,
    last_sweep: &mut std::time::Instant,
) {
    // **Not every tick.** `Tasks::all` folds every transition ever
    // written, so this is `O(transitions)` and grows for ever; see
    // `SWEEP_EVERY_SECS` for why ten minutes is inside the window
    // that matters. A failure here is reported and never fatal --
    // a board that cannot be swept must not stop the harness
    // answering.
    // **What is worth keeping from conversations gone quiet**
    // (#302), shadowed. Spawned: each capture is a model call, and
    // the loop must not wait on one.
    if last_capture.elapsed().as_secs() >= capture::CHECK_EVERY_SECS {
        *last_capture = std::time::Instant::now();
        tokio::spawn(capture_quiet(
            home.to_path_buf(),
            accts.clone(),
            st.clone(),
            vilago_core::now(),
        ));
    }
    if last_sweep.elapsed().as_secs() >= SWEEP_EVERY_SECS {
        *last_sweep = std::time::Instant::now();
        if let Err(e) = sweep_stranded_rows(vilago_home::here::Here::new(home, accts, st)).await {
            eprintln!("vilago: could not sweep the board: {e:#}");
        }
        // **The groups' one repaint in the 14** (#1868), here and not at
        // boot: ten minutes on, the accounts have fetched, so a picture
        // someone set during the deploy reads as theirs. Each group once, by
        // its marker; one no account of ours is in is tried at the next sweep.
        crate::badge::repaint_groups_once(vilago_home::here::Here::new(home, accts, st)).await;
    }
}
