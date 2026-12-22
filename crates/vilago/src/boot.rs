//! **The harness's boot** (#1696, architecture review W2 d): what
//! `serve::run_inner` does before its event loop reads the first event,
//! moved here from it as it was, in the same order.
//!
//! **Named steps, their order on a list** (`STEPS`): each step is a
//! function of this module, and [`boot`] runs them in that order between the
//! few lines that make what the loop is handed ([`Booted`]): the home's
//! lock, the state, the configuration, the timelines, the lanes, the
//! queues and the clocks. The order was kept only by comments in
//! `run_inner`. Now what must come before what is asserted on the list
//! (`general_tests`, `spawn_place`, `live_checks`, `work`), and those tests
//! check that `boot` calls the list in order.

use crate::accounts::account_snapshot;
use crate::accounts::AccountMap;
use crate::calls::LiveCalls;
use crate::cli::hold_the_home;
use crate::cli::Lanes;
use crate::config;
use crate::dc::Accounts;
use crate::dc::Config;
use crate::keys::learn_keys;
use crate::ladders::top_up_ladders;
use crate::media::say_which_build_this_is;
use crate::onboarding::accept_owned_requests;
use crate::onboarding::addr;
use crate::onboarding::announce_invite;
use crate::provision::provision_pending;
use crate::questions::action_pending;
use crate::questions::install_pending;
use crate::schedules::reap_missed_schedules;
use crate::serve::catch_up_the_timelines;
use crate::serve::check_configuration;
use crate::serve::queue_what_was_handed_back;
use crate::serve::say_when_something_panics;
use crate::serve::Misconfigured;
use crate::serve::Queues;
use crate::serve::HOUSEKEEPING_SECS;
use crate::serve::SCHEDULER_SECS;
use crate::state::load_state;
use crate::state::save_state;
use crate::state::waiting;
use crate::state::State;
use crate::work::no_turns_are_running;
use crate::work::recover_dropped_work;
use crate::work::settle_rows_waiting_on_installs;
use crate::work::stop_without_dropping_a_message;
use anyhow::bail;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use std::sync::Arc;
use vilago_home::here::Here;
use vilago_sandbox::Sandbox;

/// **Boot's steps, in the order [`boot`] runs them** (#1696): each a
/// function of this module. What must come before what is asserted on this
/// list, and the tests that do so check that `boot` calls it in order.
#[cfg(test)]
pub(crate) const STEPS: &[&str] = &[
    "start_clean",
    "hold_the_boundary",
    "sweep_what_the_last_run_left",
    "move_old_call_keys",
    "open_the_way_out",
    "put_back_lost_tools",
    "rename_the_default_names",
    "open_the_accounts",
    "announce_the_invites_waiting",
    "accept_what_owners_sent",
    "learn_the_agents_keys",
    "tell_of_the_renames",
    "clear_the_visits_folders",
    "ready_the_mail_and_calendar_tools",
    "learn_the_peoples_keys",
    "fill_when_people_joined",
    "carry_the_accounts_over",
    "open_the_mail_reader",
    "settle_the_past_and_its_rows",
    "carry_out_what_was_said_yes_to",
    "settle_what_a_run_left_half_done",
    "take_back_the_handed_keys",
    "give_the_cards_their_facts",
    "recover_what_was_in_flight",
    "queue_what_waited",
    "open_the_pebble_door",
];

/// The Pebble door's knocks.
type Knocks = tokio::sync::mpsc::Receiver<crate::pebble::door::Knock>;

/// **What boot hands the event loop**: everything it made that the loop
/// reads, as `run_inner` had it in its locals.
pub(crate) struct Booted {
    /// One harness per home, held for the run.
    pub(crate) lock: std::fs::File,
    /// The timelines' database, held for the run.
    pub(crate) timelines: Option<Arc<vilago_core::db::Db>>,
    pub(crate) cfg: config::Config,
    pub(crate) accounts: Accounts,
    pub(crate) emitter: crate::dc::EventEmitter,
    pub(crate) lanes: Lanes,
    pub(crate) st: Arc<State>,
    pub(crate) state_handle: &'static crate::state::StateHandle,
    pub(crate) accts: AccountMap,
    pub(crate) queues: Queues,
    pub(crate) transport_log: bool,
    pub(crate) last_sweep: std::time::Instant,
    pub(crate) last_capture: std::time::Instant,
    pub(crate) housekeeping: tokio::time::Interval,
    pub(crate) live_calls: LiveCalls,
    pub(crate) scheduler: tokio::time::Interval,
    pub(crate) schedule_cursor: u64,
    pub(crate) knocks: Knocks,
    pub(crate) pebble_on: bool,
}

/// **Boot**: `STEPS`, in order, and what the loop is handed. `run_inner`'s
/// first half, as it was. `announce_pending` is false only for the `setup`
/// handoff, which has just printed the invite itself.
pub(crate) async fn boot(home: &Path, announce_pending: bool) -> Result<Booted> {
    // **One harness per home, and the kernel keeps the count.**
    //
    // Nothing enforced this. Two `vilago run` against one directory race on the
    // ring pointer, the dedupe claim, the wake cursor and the task store, and
    // every symptom of that reads as a defect in the harness rather than as two
    // of it. MEASURED in the small: the deduplication comment already records
    // the shape -- "both read the same seq, both build the same batch, and the
    // room gets every wake twice" -- which it prevents for two DELIVERERS in
    // one process and could not prevent for two processes.
    //
    // An `flock` rather than a pidfile, because a harness that is SIGKILLed is
    // routine and a staleness heuristic is a thing to get wrong; the kernel
    // drops this when the process dies. Held for the life of the run: the guard
    // is bound to a name so it is not dropped at the end of this statement.
    let _lock = hold_the_home(home)?;
    start_clean(home);
    let mut st = load_state(home)?;

    hold_the_boundary(home)?;
    sweep_what_the_last_run_left(home);

    // Read and validated once here, so a broken file refuses to start rather
    // than every turn failing identically with nothing saying which setting is
    // wrong. Re-read per turn, so moving an agent to another provider is an
    // edit rather than a restart.
    //
    // **Refused as `Misconfigured`**, so `main` exits with `EX_CONFIG` and the
    // unit stops rather than restarting every five seconds (#256).
    let cfg = check_configuration(home, &st).map_err(|e| e.context(Misconfigured))?;
    move_old_call_keys(home)?;
    open_the_way_out(home, &cfg).await;
    // **The timelines' database, brought up to every file before anything
    // reads it, and held for the run** (#1043, spec §2): `Db::for_home` keeps a
    // database only while someone holds it, or a while after.
    let _timelines = catch_up_the_timelines(home);
    put_back_lost_tools(home);
    rename_the_default_names(home, &mut st);

    let (mut accounts, emitter) = open_the_accounts(home, &st).await?;
    announce_the_invites_waiting(home, &accounts, &st, announce_pending).await;
    accept_what_owners_sent(&accounts, &st).await;
    learn_the_agents_keys(home, &accounts, &mut st).await;
    tell_of_the_renames(home, &accounts, &mut st).await;
    clear_the_visits_folders(home, &st);
    ready_the_mail_and_calendar_tools(home);
    learn_the_peoples_keys(home, &accounts, &mut st).await;
    fill_when_people_joined(home, &mut st);
    carry_the_accounts_over(home);
    open_the_mail_reader(home);
    settle_the_past_and_its_rows(home);

    // **The rooms' lanes, before anything that takes one** (#1533, C1): a new
    // agent's hello, started below, runs on its room's lane, as every walk
    // after it does. See where the loop's walks are spawned.
    let lanes = Lanes::new();
    carry_out_what_was_said_yes_to(home, &mut accounts, &mut st, &lanes).await;
    // **After provisioning, so an agent made on a provider nothing has asked
    // about is counted.** Detached: it spawns CLIs and the slowest takes
    // roughly 40 seconds, which a boot must not wait for. Does nothing at all
    // once every live provider has answered once.
    top_up_ladders(home, &cfg, &st);
    // **vilago's signed service list, fetched now and once a day** (#1831),
    // detached: a boot never waits on vilago.dev. Nothing while no key is
    // pinned.
    crate::service_list::fetch_daily(home, &cfg);
    // **Where bugs are reported** (#2078), said once: `[issues] repo`, or the
    // built-in public repo.
    println!("vilago: bugs are reported to {}", cfg.issue_repo());
    settle_what_a_run_left_half_done(home, &accounts, &st).await;

    // Exactly-once, per conversation. EVERY agent's account receives its own
    // copy of every group message, so N agents produce N IncomingMsg events for
    // one thing a person said. Without a claim the timeline gets N entries and
    // the room answers N times. Because the timeline is per CONVERSATION rather than per
    // agent, the claim is simply "first observation wins the append" and every
    // instance then folds the same log. The claim itself lives on disk -- see
    // [`Dedupe`] -- because copies of one message arrive minutes apart and a
    // restart in between used to make the late one claimable again.

    // #571, ported from n-way. The ring walk used to run inside this loop's own
    // iteration, so the loop was held for every turn it dispatched -- one
    // spawned Claude Code turn takes minutes, and during it NOTHING was
    // processed: not another room's message, not a reaction, not an accept.
    // n-way hit this too and its note is exact: "one five-minute deploy stopped
    // every message in the room for five minutes".
    //
    // A walk is spawned instead, and these serialise it. ONE LANE PER ROOM: two
    // walks in one room would race on the rotation pointer and the timeline,
    // while two walks in DIFFERENT rooms have nothing to share and should not
    // wait for each other.
    // **One lane per room, behind one lock of its own.** The map is shared
    // rather than local because two select branches reach for a lane — the
    // event loop for an arriving message, the scheduler for a due job — and
    // two mutable borrows of one local is not something `select!` can hold.
    // The lock is a `std::sync::Mutex` held for an entry lookup and never
    // across an await. Made above, before the boot's provisioning.
    // Snapshots handed to each walk. Rebuilt when provisioning changes them.
    let mut st = std::sync::Arc::new(st);
    // **The loop's registry, published** (#1697): what a reader in this
    // process has from here on (`state::current`), and again after each
    // save, before the loop waits for its next event.
    let state_handle = crate::state::StateHandle::of(home);
    state_handle.publish(&st);
    let accts = account_snapshot(&accounts);
    // **Visits looked at before anything is served** (deploy's review of
    // #1173, 3): one that ended while the harness was down identifies nobody.
    crate::visiting::visits_follow(home, &accts, &mut st).await;
    // What each room has waiting. A walk drains its room's queue whole.
    let queues: Queues = Default::default();

    // Read once. dc-core emits Info at fetch-decision rate -- thousands per
    // IDLE cycle -- and `std::env::var` walks the environment and allocates a
    // String for each one, on a path whose whole purpose is to be off.
    let transport_log = std::env::var("VILAGO_TRANSPORT_LOG").is_ok();

    // Work that no arriving message triggers: provisioning an agent that was
    // asked for just before a quiet period, and expiring marks whose copy never
    // came. See HOUSEKEEPING_SECS for what this tick used to also do and why it
    // no longer does.
    // **Boot has just swept**, via `recover_dropped_work`, so the first
    // periodic one is due a full interval from now rather than immediately.
    let last_sweep = std::time::Instant::now();
    // The first capture check is a full interval after boot, like the sweep.
    let last_capture = std::time::Instant::now();
    let mut housekeeping = tokio::time::interval(std::time::Duration::from_secs(HOUSEKEEPING_SECS));
    housekeeping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // The first tick is immediate and there is nothing to catch up on yet.
    housekeeping.tick().await;

    take_back_the_handed_keys(Here::new(home, &accts, &st)).await;
    // **The install's signing key, into its operator's folder** (#2112 PR
    // B), once, before any card's facts or any signing reads it.
    crate::signing::move_at_boot(Here::new(home, &accts, &st)).await;
    give_the_cards_their_facts(Here::new(home, &accts, &st)).await;
    recover_what_was_in_flight(Here::new(home, &accts, &st)).await;

    // Calls in flight, so `CallEnded` can reach the task holding one.
    let live_calls: LiveCalls = Default::default();

    // **What is due, on a clock of its own.** The cursor is the last instant
    // examined and starts at `now`, so a recurring slot missed while the
    // process was down fires zero catch-up turns by construction — `next(now)`
    // is strictly after now. A one-shot has no next slot, so a time that
    // passed is not skipped but MISSED, and the room is told.
    let mut scheduler = tokio::time::interval(std::time::Duration::from_secs(SCHEDULER_SECS));
    scheduler.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    scheduler.tick().await;
    let schedule_cursor = vilago_core::now();
    if let Err(e) = reap_missed_schedules(vilago_home::here::Here::new(home, &accts, &st)).await {
        eprintln!("vilago: could not reap missed one-shots: {e:#}");
    }
    queue_what_waited(home, &accts, &st, &queues, &lanes).await;
    let (knocks, pebble_on) = open_the_pebble_door(home, &accts, &st, &lanes).await;
    // **A hold that reset while the harness was down** (#957 PR 2), released
    // now rather than at the first tick. `take_due` takes each once.
    crate::holds::on_tick(home, &accts, &st, &queues, &lanes, vilago_core::now()).await;
    Ok(Booted {
        lock: _lock,
        timelines: _timelines,
        cfg,
        accounts,
        emitter,
        lanes,
        st,
        state_handle,
        accts,
        queues,
        transport_log,
        last_sweep,
        last_capture,
        housekeeping,
        live_calls,
        scheduler,
        schedule_cursor,
        knocks,
        pebble_on,
    })
}

/// **Say what's starting, and clear what a stopped process left**, before
/// anything else: a panic will say where it happened, the build is named,
/// no turn is running, a stop drops no message, and an update's hold is
/// gone.
fn start_clean(home: &Path) {
    say_when_something_panics();
    say_which_build_this_is(home);
    // **After the home lock, so only the process that owns this home clears
    // it.** A second harness refused at the lock above must not wipe the
    // running one's markers on its way out.
    no_turns_are_running(home);
    stop_without_dropping_a_message(home);
    // **And an update's hold** (#1637): this process is the update, or a
    // restart the deploy didn't make; either way nothing waits for one now.
    crate::updating::clear_at_boot(home);
}

/// **The sandbox's boundary, held or refused**, before anything is opened,
/// and what this kernel can't hold said.
fn hold_the_boundary(home: &Path) -> Result<()> {
    // Fail before opening anything if this kernel cannot hold the boundary.
    if let Err(e) = Sandbox::new().ro("/usr").build() {
        bail!("{e}");
    }
    // **And say what it cannot hold, every boot.** The floor is ABI 4
    // (ADR 0009): below ABI 9 the filesystem boundary stands but the socket one
    // does not, and a gap nobody is told about is a gap nobody remembers.
    let abi = vilago_sandbox::abi_version();
    println!("landlock ABI {abi} — boundary available");
    for gap in vilago_sandbox::unenforced(abi) {
        println!("vilago: NOT confined on this kernel: {gap}");
    }
    // **And what an agent's Chrome can't be held to, in the container**
    // (#1067; Yuki, 2026-10-19: Chrome runs anyway, with the gaps named).
    // The harness starts every agent's Chrome (#1110), so here is where
    // they are named.
    if crate::reauth::Isolation::here() == crate::reauth::Isolation::Container {
        for gap in vilago_browser::domain::gaps_at(abi) {
            println!("vilago: an agent's Chrome is NOT confined on this kernel: {gap}");
        }
        // **The harness runs agents' Chromes** (#1110 LLD §4.3): what a
        // previous run left goes, and its own Chrome is kept current.
        vilago_browser::host::boot(home);
    }
    Ok(())
}

/// **What the last run left, swept**, before any turn of this one: its
/// pointer folders, its SSH brokers' directories, its update check's
/// folders, the update's holds restored, and request lists cut to what
/// this run keeps.
fn sweep_what_the_last_run_left(home: &Path) {
    // **What a previous run's turns left in `ptr/`** (#1149), before any
    // turn of this one makes a folder there.
    crate::turn_spawned::clear_pointer_folders(home);
    // **And the SSH brokers' directories a previous run left** (Ponto step
    // 17a): its brokers died with it.
    crate::ssh_grant::sweep(home);
    // **And the update check's folders a previous run left** (#1233's
    // review, N4).
    crate::toolupdate::sweep_check_dirs(home);
    // **And the update's holds, before any turn looks a tool up** (#1233's
    // review, H3).
    crate::toolupdate::restore_holds(home);
    // **And the request lists a previous run let grow past what this one
    // keeps** (j2's note on #1971): the privacy page says "the latest
    // 500", true from boot rather than from each person's next request.
    crate::ponto_calls::trim_at_boot(home);
}

/// Run before handling new keys or publishing any card facts.
fn move_old_call_keys(home: &Path) -> Result<()> {
    crate::providers::ChatProviders::open(home).move_call_keys_once()
}

/// **The way out, and the wall round agents' commands**, before any turn.
async fn open_the_way_out(home: &Path, cfg: &config::Config) {
    // **The way out** (Ponto step 3): started before any turn, when
    // `[proxy]` asks for it.
    crate::proxy::start(home, cfg).await;
    // **And the wall round agents' commands, where it can go up** (Ponto
    // step 16b), and which is in force.
    crate::egress::boot(home, cfg.proxy_on());
}

/// **What a container replacement lost, put back**, off the boot path, and
/// the start the nightly tool update counts from.
fn put_back_lost_tools(home: &Path) {
    // **What a container replacement lost, put back** (#869), off the loop:
    // a download must not hold the boot, and a turn meanwhile is told a
    // missing command is not installed, as it was before.
    if let Some(mise) = vilago_core::mise::bin() {
        let h = home.to_path_buf();
        tokio::task::spawn_blocking(move || crate::turn::reinstall_lost_tools(&h, &mise));
    }
    // The nightly tool update waits for the process to have been up a while
    // (#808), so it reads the start from here.
    crate::toolupdate::started();
}

/// **Agents still called by their number are given a list name, once**
/// (#2222; the owner, 20 Dec 2026): before the accounts open, so each one's
/// profile name is set to the new name at this very boot. Behind a marker in
/// the registry, so a restart or a rollback renames nobody again.
fn rename_the_default_names(home: &Path, st: &mut State) {
    let first_time = st.registry.renamed_defaults_at.is_none();
    for (key, was, now) in st.registry.rename_defaults(vilago_core::now()) {
        println!("vilago: {key} was called {was} and is now called {now}");
    }
    if first_time {
        if let Err(e) = save_state(home, st) {
            eprintln!("vilago: could not persist the agents' new names: {e:#}");
        }
    }
}

/// **Each renamed agent says so to its person, once** (#2222): one line in
/// their one-to-one, as [`crate::names::tell_of_the_renames`] words it.
async fn tell_of_the_renames(home: &Path, accounts: &Accounts, st: &mut State) {
    crate::names::tell_of_the_renames(home, accounts, st).await;
}

/// **Every agent's account opened and reconciled**: its calls, its name,
/// its avatar; then the CLIs fetched and the grants kept alive, each on a
/// thread of its own. The accounts, and their events.
async fn open_the_accounts(home: &Path, st: &State) -> Result<(Accounts, crate::dc::EventEmitter)> {
    let mut accounts = Accounts::new(home.join("accounts"), true).await?;
    let emitter = accounts.get_event_emitter();
    accounts.start_io().await;

    for inst in &st.registry.instances {
        let ctx = accounts
            .get_account(inst.account)
            .with_context(|| format!("account {} for {}", inst.account, inst.key()))?;
        // **Reconciled at every boot, not just at provisioning.** An account
        // made before this existed inherits dc-core's default, and a default
        // deciding who can make an agent's phone ring is not a thing to leave
        // to an upstream bump. Idempotent and local -- no network.
        ctx.set_config(
            Config::WhoCanCallMe,
            Some(&(crate::dc::WhoCanCallMe::Contacts as u8).to_string()),
        )
        .await?;
        // **Its name, and whose it is in its profile note** (#124; Yuki,
        // 2026-10-10: no person in an agent's name). Reconciled here rather
        // than only at provisioning, for the same reason the line above is:
        // every account made before carries "j1 - Unu · Yuki's", and this is
        // what takes the person out of it. Idempotent and local -- dc-core
        // writes both to the account's own config, and they reach other
        // people on the next message.
        crate::names::name_account(&ctx, &st.registry, inst).await?;
        let shown = crate::state::account_name(&st.registry, inst);
        println!(
            "vilago: listening as {} ({}, shown as {shown:?})",
            addr(&ctx).await?,
            inst.key()
        );
    }
    // **Each agent's avatar** (#635): set for every agent that has none or
    // whose model, colour or effort changed since it was drawn. The tick
    // below keeps it so.
    crate::badge::reconcile(home, st, &accounts).await;
    // **Claude Code and codex, on disk before anybody asks** (#809): a thread
    // of its own, a minute from now, at low priority.
    crate::prefetch::start(home);
    // **The refresh owner** (Ponto step 12): each person's OAuth grants kept
    // alive, on a thread of its own.
    crate::ponto_refresh::start(home);
    // **And each person's ChatGPT login** (#1966 step 2): no turn holds the
    // real one any more, so nothing else renews it.
    crate::ai_renewal::start(home);
    Ok((accounts, emitter))
}

/// **An account nobody has scanned yet, announced again**, unless `setup`
/// just did.
async fn announce_the_invites_waiting(
    home: &Path,
    accounts: &Accounts,
    st: &State,
    announce_pending: bool,
) {
    // **A pending account is one nobody has scanned yet.** `setup` printed this
    // invite and handed off; a reboot or a `--no-serve` install gets here
    // instead. Re-announcing is the recovery path, and the same function
    // `setup` used, so the two print the same thing.
    if announce_pending {
        // **Not an invite's**: its link was posted to the operator, and
        // printing it here would put it in `invite.txt`, where the first
        // run tells people to look for theirs.
        let invited: Vec<u32> = vilago_core::Invites::open(home)
            .and_then(|s| s.made())
            .map(|m| m.iter().map(|m| m.account).collect())
            .unwrap_or_default();
        for account in waiting(home, &st.registry)
            .pending_accounts
            .into_iter()
            .filter(|a| !invited.contains(a))
        {
            if let Err(e) = announce_invite(home, accounts, account).await {
                eprintln!("vilago: could not announce the invite for account {account}: {e:#}");
            }
        }
    }
}

/// **Each agent's pending chats from its own person, accepted.**
async fn accept_what_owners_sent(accounts: &Accounts, st: &State) {
    for inst in &st.registry.instances {
        if let Some(ctx) = accounts.get_account(inst.account) {
            if let Err(e) = accept_owned_requests(&ctx, inst, &st.registry).await {
                eprintln!(
                    "vilago: could not accept pending chats for {}: {e:#}",
                    inst.key()
                );
            }
        }
    }
}

/// **Each agent's own key**, read from its account, and kept.
async fn learn_the_agents_keys(home: &Path, accounts: &Accounts, st: &mut State) {
    // Each agent's own key, read from its account (#655, D7): what every
    // other agent recognises its messages by.
    if crate::keys::learn_agent_keys(accounts, st).await {
        if let Err(e) = save_state(home, st) {
            eprintln!("vilago: could not persist the agents' keys: {e:#}");
        }
    }
}

/// **The turn folders of visits that ended while this was down.**
fn clear_the_visits_folders(home: &Path, st: &State) {
    // **The visits' turn folders** (#971 R3, F5): no turn runs yet, and a
    // visit that ended while this was down left its folder.
    crate::turn_spawned::remove_visiting(home, &st.registry, None);
}

/// **The calendar tools and mxr, made ready in the background.**
fn ready_the_mail_and_calendar_tools(home: &Path) {
    // **The calendar tools, made again if this image's Python is another**
    // (Debian 13; deploy): only where they were installed, and nothing when
    // they were made on this one. Off the boot path: a remake fetches wheels,
    // and a calendar sync meanwhile waits on the same install lock.
    if crate::captools::tools_were_installed(home) {
        let h = home.to_path_buf();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = crate::captools::ensure_calendar_mail_tools(&h) {
                eprintln!("vilago: the calendar tools weren't made ready at boot: {e:#}");
            }
        });
    }

    // **mxr ready ahead of the first ask** (deploy's review of PR B, m2):
    // where anyone has mail linked, installed in the background, as the
    // calendar tools are, so no ask waits on the download.
    if crate::mail_read::mail_is_linked(home) {
        crate::captools::install_mxr_in_background(home);
    }
}

/// **A key for each person recorded with none**, once, and kept.
async fn learn_the_peoples_keys(home: &Path, accounts: &Accounts, st: &mut State) {
    // A key for each person recorded with none, once, at boot. Until one is
    // recorded a person is recognised by nothing (#655). Doing it here rather
    // than mid-loop keeps state writes off the message path.
    if let Err(e) = learn_keys(accounts, st).await {
        eprintln!("vilago: could not bind people to their keys: {e:#}");
    } else if let Err(e) = save_state(home, st) {
        eprintln!("vilago: could not persist key bindings: {e:#}");
    }
}

/// **When each invited person joined**, filled once, and kept.
fn fill_when_people_joined(home: &Path, st: &mut State) {
    // **When each invited person joined** (#966): filled once from the
    // invites, for people registered before the field existed.
    match crate::inviting::fill_joined_dates(home, st) {
        Ok(true) => {
            if let Err(e) = save_state(home, st) {
                eprintln!("vilago: could not persist when people joined: {e:#}");
            }
        }
        Ok(false) => {}
        Err(e) => eprintln!("vilago: could not fill in when people joined: {e:#}"),
    }
}

/// **Today's accounts, carried over**, before anything reads them.
fn carry_the_accounts_over(home: &Path) {
    // **Today's accounts, carried over** (#985, spec §4): before anything
    // reads them -- a request carried out below, a tool, Setup -- the single
    // Google and Bluesky account an older build kept become each person's
    // main, and what an older build changed there is taken back.
    for said in crate::keycard::carry_accounts_over(home) {
        println!("vilago: accounts: {said}");
    }
}

/// **The mail reader opened**, in the background, after the accounts are
/// carried over.
fn open_the_mail_reader(home: &Path) {
    // **The mail reader opened now, not at the first ask** (#1218): an mxr
    // update's first open of the store takes minutes, and is better taken at
    // boot. After the accounts are carried over, which it reads; in the
    // background, once mxr is installed.
    if crate::mail_read::mail_is_linked(home) {
        crate::mail_read::open_in_background(home);
    }
}

/// **The past settled, once, and approval rows made to agree with their
/// requests**, before anything is carried out.
fn settle_the_past_and_its_rows(home: &Path) {
    // **A request and its approval row that disagree are made to agree**
    // (#840): a build rolled back to answers in chat without closing the
    // row, or lets the row be closed without an answer. Once, before
    // anything is carried out.
    // **The past settled, once** (#840 2c, LLD §5): every request unanswered
    // past the old 24-hour life, settled as lapsed with its row, before the
    // repair and before anything reads what waits -- nothing expires now.
    match crate::approvals::settle_the_past_once(home, vilago_core::now()) {
        Ok(Some(past)) => println!("vilago: settled the past: {past}"),
        Ok(None) => {}
        Err(e) => eprintln!("vilago: could not settle the past: {e:#}"),
    }
    match crate::approvals::reconcile(home) {
        Ok((0, 0)) => {}
        Ok((raised, closed)) => println!(
            "vilago: approval rows put right at boot: {raised} raised again, {closed} closed"
        ),
        Err(e) => eprintln!("vilago: could not put approval rows right at boot: {e:#}"),
    }
    // **Calendar writes don't ask** (#2026): the cards still waiting go
    // through, carried out below with every other yes.
    match crate::questions::settle_waiting_calendar_writes(home) {
        Ok(0) => {}
        Ok(n) => {
            println!("vilago: {n} waiting calendar writes allowed at boot: they don't ask now")
        }
        Err(e) => eprintln!("vilago: could not allow the waiting calendar writes: {e:#}"),
    }
}

/// **What was said yes to before the restart, carried out**: agents asked
/// for, invites, installs and actions.
async fn carry_out_what_was_said_yes_to(
    home: &Path,
    accounts: &mut Accounts,
    st: &mut State,
    lanes: &Lanes,
) {
    // Anything asked for before the last restart. Provisioning otherwise waits
    // for the next message to arrive, so an agent asked for just before a
    // restart would sit unmade with nothing saying why.
    if let Err(e) = provision_pending(home, accounts, st, lanes).await {
        eprintln!("vilago: provisioning failed at startup: {e:#}");
    }
    // And an invite said yes to (#686); then any that ended while it was
    // down, so a link past its 24 hours is removed before anything else.
    if let Err(e) =
        crate::inviting::invite_pending(home, accounts, st, &crate::inviting::Network).await
    {
        eprintln!("vilago: invites failed at startup: {e:#}");
    }
    if let Err(e) = crate::inviting::end_invites(home, accounts, st).await {
        eprintln!("vilago: could not end invites at startup: {e:#}");
    }
    // And an agent being removed when it stopped is taken on from where it
    // was (#2214).
    if crate::paused::something_asked(home) {
        crate::paused::carry_out(home, st);
        crate::removing::carry_out(home, accounts, st).await;
    }
    // Same reason: an install someone said yes to just before a restart would
    // otherwise wait for the next tick, and one that FINISHED just before it
    // would never be announced.
    if let Err(e) = install_pending(home, accounts, st).await {
        eprintln!("vilago: installs failed at startup: {e:#}");
    }
    // And an action said yes to, or finished, just before a restart (#447).
    if let Err(e) = action_pending(home, accounts, st).await {
        eprintln!("vilago: approved actions failed at startup: {e:#}");
    }
}

/// **What a run left half-done, settled, and what turns asked for, carried
/// out**: icons, groups and sends it stopped in, then every ask, then the
/// Agent Config cards' facts.
async fn settle_what_a_run_left_half_done(home: &Path, accounts: &Accounts, st: &State) {
    // Same reason: a turn that asked for a file to go out and then died with
    // the process would leave somebody waiting for it with nothing saying why.
    {
        let accts = account_snapshot(accounts);
        // What a run left half-done is settled first: an icon change it
        // claimed and never finished is failed, not done twice (#645), and a
        // group it was making is finished (#644).
        if let Err(e) = crate::badge::fail_unfinished_icon_requests(home) {
            eprintln!("vilago: could not read the icon requests at startup: {e:#}");
        }
        if let Err(e) =
            crate::groups::resume_groups(vilago_home::here::Here::new(home, &accts, st)).await
        {
            eprintln!("vilago: could not finish the groups left half-made: {e:#}");
        }
        // And a file or a Tasks-app line a run was sending when it stopped:
        // failed and said, never sent twice (#878).
        crate::drains::settle_unfinished_sends(Here::new(home, &accts, st)).await;
        // Then everything a turn asked for just before the restart, which
        // would otherwise wait for the next tick (#680).
        crate::drains::carry_out_what_turns_asked(Here::new(home, &accts, st), "at startup").await;
        // And fresh facts for every live Agent Config card (#499): a change
        // made while the harness was down shows at once.
        if let Err(e) =
            crate::agentcard::refresh_agent_cards(vilago_home::here::Here::new(home, &accts, st))
                .await
        {
            eprintln!("vilago: could not refresh the Agent Config cards at startup: {e:#}");
        }
    }
}

/// **Every key ever handed to an agent, taken back**, once (#1947): each
/// connection's `handed.json` deleted, and its person told.
async fn take_back_the_handed_keys(at: Here<'_>) {
    crate::ponto_setup::take_back_the_handed_keys(at).await;
}

/// **Every card already in a room gets its facts**, once; and the cards an
/// older harness replaced are deleted.
async fn give_the_cards_their_facts(at: Here<'_>) {
    let (home, accts, st) = (at.home(), at.accounts(), at.state());
    // **EVERY CARD ALREADY IN A ROOM GETS ITS FACTS ONCE, AT BOOT.**
    //
    // The arrival repair in `on_message` covers a card from the moment it is
    // sent. It cannot cover one that arrived BEFORE this build existed, or one
    // whose facts were dropped while the harness was down -- and a person's
    // Delta Chat never tells us its card is empty, so nothing else would ever
    // notice. A board nobody has used yet moves no tasks, so the only other
    // push never comes either.
    //
    // Bounded by design: one push per room per boot, and only for rooms that
    // already have a card. n-way MEASURED what unbounded pushing costs on this
    // exact surface -- 1,515 whole-board snapshots, 97.6 MB, replayed on every
    // open, because dc-core never prunes a live instance's update log.
    crate::board::refresh_every_card(vilago_home::here::Here::new(home, accts, st)).await;
    // **And the cards an older harness replaced, deleted once** (#1042): they
    // are still on every device with their whole history.
    crate::board::retire_replaced(home, accts).await;
}

/// **What was in flight when the last process stopped, taken up**: dropped
/// work, rounds owed, the live checks, signing, and rows an install
/// settled.
async fn recover_what_was_in_flight(at: Here<'_>) {
    let (home, accts, st) = (at.home(), at.accounts(), at.state());
    // **What was in flight when the last process stopped.**
    //
    // Here rather than earlier, because resuming a row needs the accounts open:
    // it runs the same `work_turn` an ordinary handoff does, rather than a
    // second path written for restarts.
    if let Err(e) = recover_dropped_work(vilago_home::here::Here::new(home, accts, st)).await {
        eprintln!("vilago: could not recover dropped work: {e:#}");
    }
    // **Rows that ended while no round could begin** (#884 PR 2): the
    // process stopped between the end and its round.
    if let Err(e) = crate::next_steps::at_boot(vilago_home::here::Here::new(home, accts, st)) {
        eprintln!("vilago: could not run the rounds owed at boot: {e:#}");
    }
    // **What to test after an update** (#1014): each check this build
    // carries that this install has not posted becomes a row for the
    // founder. After the cards, so the row is shown on a card already sent.
    if let Err(e) = crate::live_checks::at_boot(Here::new(home, accts, st)).await {
        eprintln!("vilago: could not post the live checks: {e:#}");
    }
    // **Board updates that can't be signed are said** (#1065).
    crate::cards::check_signing_at_boot(Here::new(home, accts, st)).await;
    // After recovery, which leaves these alone: an install that settled while
    // the harness was down hands its row back here, once (#346).
    if let Err(e) = settle_rows_waiting_on_installs(vilago_home::here::Here::new(home, accts, st)) {
        eprintln!("vilago: could not settle rows waiting on installs: {e:#}");
    }
}

/// **What the last process was answering, and what came while an update
/// waited, queued** before the first event is read.
async fn queue_what_waited(
    home: &Path,
    accts: &AccountMap,
    st: &Arc<State>,
    queues: &Queues,
    lanes: &Lanes,
) {
    // **What the last process was answering when it was stopped** (#422),
    // queued before the first event is read, so the older is answered first,
    // on the loop's own path: spawned, recorded if it panics, and followed by
    // the wakes and deliveries every walk has (deploy, reviewing #426).
    queue_what_was_handed_back(home, accts, st, queues, lanes).await;
    // **And what came while an update waited** (#1637), if this process
    // replaced one that was holding.
    crate::walk::queue_what_was_held(home, accts, st, queues, lanes).await;
}

/// **The Pebble ring's one way in**, when this install turns it on, and the
/// ring notes a stop left. Its knocks, and whether it's open.
async fn open_the_pebble_door(
    home: &Path,
    accts: &AccountMap,
    st: &Arc<State>,
    lanes: &Lanes,
) -> (Knocks, bool) {
    // **The Pebble ring's one way in** (#1023, ADR 0012), when this install
    // turns it on, and the ring notes a stop left echoed but unrecorded.
    // A door misconfigured is said and left shut: the agents work without
    // it.
    let (knocks_tx, knocks) = tokio::sync::mpsc::channel::<crate::pebble::door::Knock>(16);
    let pebble_on = match crate::pebble::door::from_env() {
        Ok(Some(door)) => {
            let (h, tx) = (home.to_path_buf(), knocks_tx.clone());
            tokio::spawn(async move {
                if let Err(e) = crate::pebble::door::listen(door, h, tx, None).await {
                    eprintln!("vilago: the Pebble door is shut: {e:#}");
                }
            });
            true
        }
        Ok(None) => {
            crate::pebble::door::close(home);
            false
        }
        Err(e) => {
            crate::pebble::door::close(home);
            eprintln!("vilago: the Pebble door is not opened: {e:#}");
            false
        }
    };
    drop(knocks_tx);
    crate::pebble::walk_pending(home, accts, st, lanes).await;
    (knocks, pebble_on)
}

/// **Agents still called by their number are renamed once** (#2222).
#[cfg(test)]
mod renaming_the_defaults {
    use super::*;

    /// **At boot, once, and kept**: the oldest agent first, each stored as if
    /// its person had given it; what is saved is what a second boot reads,
    /// and that renames nobody -- a new default-named agent, or a longer
    /// list, included.
    #[test]
    fn the_default_names_are_renamed_at_the_first_boot_only() {
        let home = vilago_core::test_support::scratch("boot-rename-defaults");
        let mut st = State::default();
        let yuki = st.registry.add_human("yuki", "Yuki", "yuki@x");
        for (n, serial) in ["j2", "j1", "j3"].iter().enumerate() {
            st.registry.add_instance(&yuki, serial, n as u32 + 1, "a@x");
        }
        rename_the_default_names(&home, &mut st);
        let shown = |s: &State, a: &str| s.registry.shown(&vilago_core::AgentId(a.into()));
        assert_eq!(shown(&st, "j1"), "Ariel - j1");
        assert_eq!(shown(&st, "j2"), "Nisse - j2");
        assert_eq!(shown(&st, "j3"), "Brownie - j3");
        // What was saved is what the next boot reads.
        let mut again = load_state(&home).unwrap();
        assert_eq!(shown(&again, "j2"), "Nisse - j2");
        assert!(again.registry.renamed_defaults_at.is_some());
        again.registry.add_instance(&yuki, "j4", 9, "a@x");
        rename_the_default_names(&home, &mut again);
        assert_eq!(shown(&again, "j4"), "Kvar - j4", "no second rename");
        assert_eq!(shown(&again, "j1"), "Ariel - j1");
        assert_eq!(again.registry.notices_due().len(), 3, "told once each");
        let _ = std::fs::remove_dir_all(&home);
    }
}
