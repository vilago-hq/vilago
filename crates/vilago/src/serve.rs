use crate::accounts::account_snapshot;
use crate::accounts::AccountMap;
use crate::cli::Lanes;
use crate::config;
use crate::dc::Accounts;
use crate::providers::provider_for;
use crate::provision::provision_pending;
use crate::questions::action_pending;
use crate::questions::apply_pending_edits;
use crate::questions::install_pending;
use crate::schedules::say_undelivered;
use crate::state::instance_dir;
use crate::state::State;
use anyhow::bail;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use vilago_core::Actor;
use vilago_core::ConvId;
use vilago_core::EventKind;
use vilago_core::InstanceKey;
use vilago_core::Timeline;

// **Moved to `walk`** (#1600), and re-exported for the callers that import
// them from here.
pub(crate) use crate::walk::{
    dedupe, fire_due, fire_held, message_key, queue_resumed, queue_what_was_handed_back, Observed,
    Queues,
};
#[cfg(test)]
pub(crate) use crate::walk::{queue_for_the_room, queue_the_retries};

/// How often to do the work that no message triggers.
///
/// **This used to also interrupt IMAP IDLE to force a fetch, and that was
/// wrong.** Inbound messages were arriving 61-660 seconds after they were sent
/// and dc-core's IDLE_TIMEOUT is 5 minutes, so the band looked like the timeout
/// firing. It is not. MEASURED after adding the interrupt: the fetch cycle ran
/// every 30 seconds exactly, for every account, and messages still took 5-10
/// minutes -- so they were NOT ON THE SERVER during that time and no amount of
/// fetching could have found them. Removed.
///
/// Where the delay actually is: the same message reached one agent in 0s and
/// two others 514s later. One send, one Date header, different arrival per
/// recipient -- so it is not the sender's submission either. It is between the
/// chatmail server accepting a message and it appearing in each recipient's
/// mailbox.
///
/// Left here as a warning, because "messages are late" leads straight back to
/// this fix and it does not work.
pub(crate) const HOUSEKEEPING_SECS: u64 = 30;

/// How often the scheduler asks what is due.
///
/// **A latency knob, not a correctness one.** Due is decided by a cursor — the
/// last instant examined — so a tick that is late misses nothing: the next
/// pass finds every slot whose time has come. A schedule with a finer grain
/// than this simply fires on the next tick.
pub(crate) const SCHEDULER_SECS: u64 = 30;

/// Make a panic say where it happened, once, at boot.
///
/// **A panic in a spawned task reaches nobody by default.** `tokio::spawn`
/// reports one through its `JoinHandle`, and every spawn in this harness drops
/// the handle -- six of them. So the task dies, the walk or the work turn it was
/// carrying simply stops, and the only difference a person can see is silence,
/// which the room already uses to mean "nothing to add".
///
/// MEASURED 2026-09-17 on a rig install: a turn printed `turn for rig-human/r1`
/// and then produced no triage, no sign of life and no `TurnOutcome`. The whole
/// trace was one line of default panic output on stdout:
///
///   thread 'tokio-rt-worker' panicked at tokio/src/runtime/blocking/shutdown.rs:51
///   Cannot drop a runtime in a context where blocking is not allowed.
///
/// **Triage has a ninety-second ceiling and it never fired**, because a turn
/// that panics is not hung -- it is gone. This hook does not stop that. It makes
/// the next one legible instead of leaving somebody to infer it from an absence.
pub(crate) fn say_when_something_panics() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let where_ = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "an unknown place".into());
        let what = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a panic with no message".into());
        let thread = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_string();
        // Its own line, prefixed like everything else the harness says, so it
        // is greppable beside the turn it killed rather than buried in default
        // panic output.
        eprintln!("vilago: PANIC on {thread} at {where_}: {what}");
        previous(info);
    }));
}

/// Run a turn and record it even if it panics.
///
/// **A turn that dies must leave the same trace as a turn that failed.** The
/// room reads silence as "nothing to add", so a vanished turn is
/// indistinguishable from a deliberate pass -- and every later question, from
/// `vilago readings` to a rig assertion, is blind to it.
///
/// `catch_unwind` rather than reading the `JoinHandle`, because the handle is
/// dropped at the spawn site and the caller is what knows the room and the
/// instance to record against.
pub(crate) async fn recording_a_panic<F>(
    home: &Path,
    conv: Option<&ConvId>,
    key: &InstanceKey,
    turn: F,
) where
    F: std::future::Future<Output = ()>,
{
    use futures::FutureExt;
    if std::panic::AssertUnwindSafe(turn)
        .catch_unwind()
        .await
        .is_ok()
    {
        return;
    }
    // Always said, even when there is no room to record it against: a walk on a
    // one-to-one is keyed by account and chat id rather than by a grpid, and a
    // panic there still has to reach somebody.
    eprintln!(
        "vilago: {key}'s turn panicked{}",
        conv.map(|c| format!(" in {}", c.0)).unwrap_or_default()
    );
    let Some(conv) = conv else {
        return;
    };
    let Ok(tl) = Timeline::open(home, conv) else {
        return;
    };
    let _ = tl.append(
        Actor::Harness,
        None,
        EventKind::TurnOutcome {
            instance: key.clone(),
            reply: None,
            ok: false,
            note: Some(
                "the turn panicked; the harness log has the reason. This is not a \
                 pass -- nothing was decided."
                    .into(),
            ),
            usage: None,
        },
    );
}

// ---------------------------------------------------------------- run

pub(crate) async fn run(home: &Path) -> Result<()> {
    run_inner(home, true).await
}

/// The line the serve prints once its accounts are up. `run --detach` waits
/// for it to know the child is serving rather than about to fail.
const LISTENING: &str = "listening as";

/// **`vilago run --detach`: serve in the background and return** (#198, the
/// `first-run` design §5 reqs 5-6). Spawn packaging needs a harness that
/// survives the SSH session that started it, without systemd.
///
/// **Re-exec, not fork.** By the time `run` is reached the process has already
/// built a tokio runtime (`main`), so it has threads; `fork()` there gives a
/// child where only the calling thread survives and any lock another thread
/// held is held forever. A fresh `current_exe()` avoids the whole class.
///
/// The child is `run` with the same `--home` and no `--detach`, in a session
/// of its own (`setsid`, so the `SIGHUP` at session end does not reach it),
/// with stdin from `/dev/null` and stdout/stderr appended to
/// `$VILAGO_HOME/run.log`. The parent does not `wait`: it polls until the
/// child announces it is listening -- then prints the pid and returns -- or
/// exits first, in which case it prints the tail of `run.log` so the reason is
/// visible rather than lost with the session. The child takes the home
/// `flock` itself, so a second `--detach` is refused by the lock rather than
/// racing, and there is no pidfile: `harness.lock` already identifies the run.
pub(crate) fn run_detached(home: &Path) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let log_path = home.join("run.log");
    // Append, so a prior run's log is kept; remember where this run begins so
    // an older "listening as" is not read as this child's.
    let start = std::fs::metadata(&log_path).map(|m| m.len()).unwrap_or(0);
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .with_context(|| format!("opening {}", log_path.display()))?;
    let exe = std::env::current_exe().context("finding this binary to re-exec")?;
    let mut cmd = std::process::Command::new(exe);
    // `--home` explicitly, so the child does not depend on the environment or
    // cwd the launching shell happened to have.
    cmd.arg("--home")
        .arg(home)
        .arg("run")
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().context("dup run.log")?)
        .stderr(log);
    // SAFETY: `setsid` is async-signal-safe and touches only this new child.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = cmd.spawn().context("spawning the detached harness")?;
    wait_until_serving(child, &log_path, start)
}

/// Poll a just-spawned detached child until it is serving or has given up.
///
/// Split from [`run_detached`] so the decision -- announced, exited, or slow --
/// is testable with a stand-in child, without re-exec or real accounts.
fn wait_until_serving(mut child: std::process::Child, log_path: &Path, start: u64) -> Result<()> {
    use std::time::{Duration, Instant};
    // Long enough for accounts to connect on an ordinary restart; a first-run
    // account mint can take longer, and then the child is left running with a
    // note rather than failed, since it IS serving in the background.
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(status) = child.try_wait().context("waiting on the detached child")? {
            bail!(
                "the harness exited before it was listening ({status}). Its log:
{}",
                tail_from(log_path, start, 40)
            );
        }
        if fresh_from(log_path, start).contains(LISTENING) {
            println!("vilago: serving in the background, pid {}", child.id());
            println!("  log: {}", log_path.display());
            return Ok(());
        }
        if Instant::now() >= deadline {
            println!(
                "vilago: started pid {}, still coming up after 60s -- it is running; watch {}",
                child.id(),
                log_path.display()
            );
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// What `run.log` gained since `start`.
fn fresh_from(path: &Path, start: u64) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return String::new();
    };
    if f.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut s = String::new();
    let _ = f.read_to_string(&mut s);
    s
}

/// The last `n` lines of what `run.log` gained since `start`.
fn tail_from(path: &Path, start: u64, n: usize) -> String {
    let all = fresh_from(path, start);
    let lines: Vec<&str> = all.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// **Status 78, `EX_CONFIG`**: a boot refused for its configuration. The unit
/// names it in `RestartPreventExitStatus`, so systemd leaves the service
/// `failed` with this status rather than restarting it every five seconds while
/// `systemctl --user status` reads `activating (auto-restart)` (#256).
pub(crate) const EX_CONFIG: i32 = 78;

/// **A boot refused for its configuration**: `config.toml`, an agent's
/// definition, a provider or its key file -- the errors
/// [`check_configuration`] returns, and no others. Restarting cannot change a
/// file, so `main` exits with [`EX_CONFIG`] for this and exit status 1 for
/// everything else, which the unit still restarts: a network that is not up
/// yet, or another harness holding the home.
#[derive(Debug)]
pub(crate) struct Misconfigured;

impl std::fmt::Display for Misconfigured {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "not starting: the configuration does not load, and restarting will not change \
             that. Fix it, check it with `vilago config check`, then restart the service",
        )
    }
}

/// **What boot reads from the configuration, and refuses on**: `config.toml`,
/// every agent's definition, and every agent's provider with its key. The
/// caller marks an error from here [`Misconfigured`].
pub(crate) fn check_configuration(home: &Path, st: &State) -> Result<config::Config> {
    let cfg = crate::providers::load_config(home)?;
    config::Config::warn_if_readable(home);
    // **Whether supersession is on, and why not** (#1296, step 2), after
    // removing what an interrupted judge left; and a Claude Code judge's CLI
    // run with the judge's flags, which turns it off if they're refused
    // (step 3).
    crate::judge::remove_what_gone_runs_left(home);
    crate::judge::say_whether_on(home, &cfg);
    crate::judge::probe_at_boot(home, &cfg);
    // Every agent definition, read once at boot as the file above is: a file
    // that will not parse should refuse to start rather than quietly render every
    // agent as the generic one. A MISSING file is not an error -- four agents
    // are live with none -- so this only catches something written wrong.
    for inst in &st.registry.instances {
        let dir = instance_dir(home, &inst.key());
        let def = vilago_core::Definition::load(&dir)?;
        for key in def.retired_keys() {
            eprintln!(
                "vilago: {} sets `{key}`, which is no longer read and is ignored; remove it \
                 from {} (a later release will refuse it)",
                inst.key(),
                vilago_core::Definition::path(&dir).display()
            );
        }
        if let Some(p) = def.persona_text() {
            println!(
                "vilago: {} has a definition ({} chars of persona)",
                inst.key(),
                p.len()
            );
        }
        // **Its soul, when it is not the default** (#660). Not refused on:
        // a soul grants nothing, and an unreadable one is left out of the
        // prompt and said on every turn too.
        match vilago_core::soul::Soul::load(&dir) {
            vilago_core::soul::Soul::Default => {}
            vilago_core::soul::Soul::None => {
                println!("vilago: {} has no soul: its soul.md is blank", inst.key())
            }
            vilago_core::soul::Soul::Text(t) => println!(
                "vilago: {} has its own soul ({} chars)",
                inst.key(),
                t.chars().count()
            ),
            vilago_core::soul::Soul::Unreadable(why) => {
                eprintln!("vilago: {} is given no soul: {why}", inst.key())
            }
        }
    }
    for inst in &st.registry.instances {
        let c = match provider_for(home, &cfg, st, &inst.key()) {
            Ok(c) => c,
            // **No AI yet is an install, not a misconfiguration** (#2123): a
            // first run with none, whose person chooses one in Setup. Its
            // turns stop before any model and say so.
            Err(e) if e.is::<crate::providers::NothingToRunOn>() => {
                println!(
                    "vilago: {} has no AI yet: {} chooses one in the Vilago app's Setup, and \
                     until then its turns say so",
                    inst.key(),
                    inst.human.0
                );
                continue;
            }
            Err(e) => return Err(e),
        };
        // Resolve the key too. A key file that is missing or empty should
        // refuse to boot, not surface later as a 401 from the provider -- which
        // reads as a bad key rather than an absent one.
        //
        // Through `Chosen`, so it is read against the provider's OWN base: a
        // person's `api_key_file` is relative to their directory.
        c.api_key()
            .with_context(|| format!("provider {:?}, used by {}", c.name, inst.key()))?;
        // **Whose subscription this turn will spend, said at boot.** Automatic
        // is not the same as invisible: the failure that matters is the quiet
        // one, where somebody's agents spend the operator's for a month and the
        // first sign is a rate limit nobody can attribute.
        let whose = match &c.paid_by {
            Some(h) => format!(" (their own provider, {})", h.0),
            None => " (the install's provider)".to_string(),
        };
        println!(
            "vilago: {} runs on {} — {}{whose}",
            inst.key(),
            c.name,
            c.provider.describe()
        );
    }
    Ok(cfg)
}

/// **Brings `vilago-1.db` up to every timeline file at boot** (#1043, spec
/// §2), says how much it read, and returns the database for the run to hold.
/// The first boot of a build with the store imports everything; a later one,
/// only what was appended since (an older build's, after a rollback). A file
/// that differs from what was imported is followed from where they agree, and
/// a damaged database is set aside and rebuilt.
///
/// **A database that can't be used doesn't stop the boot** (#1050's review,
/// M3): before the store the boot never needed one, and every read and write
/// falls back to the files, as it does while running.
pub(crate) fn catch_up_the_timelines(home: &Path) -> Option<std::sync::Arc<vilago_core::db::Db>> {
    let started = std::time::Instant::now();
    match vilago_core::timeline::Store::open(home).catch_up() {
        Ok((db, caught)) => {
            let lines: u64 = caught.iter().map(|(_, c)| c.lines).sum();
            println!(
                "timelines: {} rooms in {}, {lines} new lines read in {:.1} s",
                caught.len(),
                vilago_core::db::file_name(),
                started.elapsed().as_secs_f64()
            );
            Some(db)
        }
        Err(e) => {
            eprintln!(
                "vilago: {} can't be used ({e:#}); the timelines are read and written from \
                 their files",
                vilago_core::db::file_name()
            );
            None
        }
    }
}

/// The serve, with one difference for callers: `announce_pending` is false only
/// for the `setup` handoff, which has just printed the invite itself.
pub(crate) async fn run_inner(home: &Path, announce_pending: bool) -> Result<()> {
    // **Booted first** (#1696): boot's steps, in the order `boot::STEPS`
    // keeps, and what they hand the loop.
    let crate::boot::Booted {
        lock: _lock,
        timelines: _timelines,
        cfg,
        mut accounts,
        emitter,
        lanes,
        mut st,
        state_handle,
        mut accts,
        queues,
        transport_log,
        mut last_sweep,
        mut last_capture,
        mut housekeeping,
        live_calls,
        mut scheduler,
        mut schedule_cursor,
        mut knocks,
        pebble_on,
    } = crate::boot::boot(home, announce_pending).await?;
    // **When mail-woken jobs were last looked for** (#1933, step 4).
    let mut last_mail_look = 0u64;

    loop {
        // **What the last pass saved, published** (#1697).
        state_handle.publish_saved(&st);
        let ev = tokio::select! {
            ev = emitter.recv() => match ev {
                Some(e) => e,
                None => break,
            },
            // **A decision acts at once** (#840): the executors that carry a
            // decision out need the loop's own accounts and state, so the
            // decision nudges the loop rather than waiting up to 30 s for the
            // tick. Only those executors run here, not the whole tick.
            // **A hold Setup released runs at once** (#957 PR 2).
            // **A ring note, test or unheard recording** (#1023), carried out
            // on its own task: the door waits for a note to be kept.
            Some(k) = knocks.recv(), if pebble_on => {
                crate::pebble::answer(home, &accts, &st, &lanes, k);
                continue;
            }
            _ = crate::holds::nudged() => {
                crate::holds::on_tick(home, &accts, &st, &queues, &lanes, vilago_core::now())
                    .await;
                continue;
            }
            // **A sign-in code's wait opened or ended** (#1208 PR B1): its
            // card is asked, or told, at once. And a picture of where a
            // login got to goes to its person (Yuki, 2026-11-24).
            _ = crate::typed_codes::nudged() => {
                crate::typed_codes::post_owed(vilago_home::here::Here::new(home, &accts, &st)).await;
                crate::site_shots::post_owed(vilago_home::here::Here::new(home, &accts, &st)).await;
                continue;
            }
            _ = crate::approvals::nudged() => {
                carry_out_decisions(home, &mut accounts, &mut st, &accts, &lanes).await;
                accts = account_snapshot(&accounts);
                continue;
            }
            _ = housekeeping.tick() => {
                // **The tick's jobs** (#1696), in the order `tick::JOBS` keeps.
                crate::tick::housekeeping(
                    home,
                    &mut accounts,
                    &mut st,
                    &mut accts,
                    &cfg,
                    &queues,
                    &lanes,
                    &mut last_capture,
                    &mut last_sweep,
                )
                .await;
                continue;
            }
            _ = scheduler.tick() => {
                // **Not while an update waits** (#1637): the cursor stays
                // where it is, so what falls due meanwhile fires once the
                // hold is over.
                if crate::updating::holding(home) {
                    continue;
                }
                let now = vilago_core::now();
                // **Mail-woken quiet jobs** (#1933, step 4): a look a
                // minute, at what the mail sync brought in, on a task of its
                // own, since it waits on mxr.
                if now.saturating_sub(last_mail_look) >= crate::quiet::LOOK_EVERY_SECS {
                    last_mail_look = now;
                    let (h, a, s, l) = (home.to_path_buf(), accts.clone(), st.clone(), lanes.clone());
                    tokio::spawn(async move {
                        crate::quiet::look_for_mail(&h, &a, &s, &l, now).await;
                    });
                }
                match vilago_core::Schedules::open(home) {
                    // Each schedule on its owner's clock (#825).
                    Ok(store) => match store.due_in(
                        schedule_cursor,
                        now,
                        &vilago_core::Zones::open(home),
                    ) {
                        Ok(found) => {
                            // **An unreadable row is folded out and said, not
                            // re-reported every 30 seconds for ever.** `cron`
                            // is immutable once written, so a bad row would
                            // otherwise hit this arm 2,880 times a day; and
                            // stderr is not where the owner reads. `Missed`
                            // takes it out of `live()` and the notice reaches
                            // the person.
                            for (s, why) in found.unreadable {
                                let why = format!(
                                    "its cron expression cannot be read ({why})"
                                );
                                if let Err(e) = store.missed(&s.id, now, &why) {
                                    eprintln!(
                                        "vilago: could not fold out schedule {}: {e:#}",
                                        s.id.0
                                    );
                                    continue;
                                }
                                if let Err(e) =
                                    say_undelivered(vilago_home::here::Here::new(home, &accts, &st), &s, &why, false, false).await
                                {
                                    eprintln!(
                                        "vilago: could not say that {} was unreadable: {e:#}",
                                        s.id.0
                                    );
                                }
                            }
                            for s in found.due {
                                fire_due(home, &accts, &st, &lanes, &s, now).await;
                            }
                            // **Only a pass that completed moves the cursor.**
                            // Advancing on the error arm would skip every slot
                            // in a window that was never examined.
                            schedule_cursor = now;
                        }
                        Err(e) => eprintln!("vilago: could not read the schedules: {e:#}"),
                    },
                    Err(e) => eprintln!("vilago: could not open the schedules: {e:#}"),
                }
                continue;
            }
        };
        // **The event, handled** (#1696).
        crate::dispatch::on_event(
            crate::dispatch::Cx {
                home,
                accounts: &accounts,
                accts: &mut accts,
                st: &mut st,
                queues: &queues,
                lanes: &lanes,
                live_calls: &live_calls,
                transport_log,
            },
            ev,
        )
        .await;
    }
    Ok(())
}

/// **A turn that panics must leave the same trace as a turn that failed.**
#[cfg(test)]
mod panicking_turns {
    use super::*;

    fn home() -> std::path::PathBuf {
        vilago_core::test_support::scratch("vilagopanic")
    }

    fn outcomes(h: &std::path::Path, c: &ConvId) -> Vec<(bool, Option<String>)> {
        Timeline::open(h, c)
            .and_then(|t| t.read_all())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|e| match e.kind {
                EventKind::TurnOutcome { ok, note, .. } => Some((ok, note)),
                _ => None,
            })
            .collect()
    }

    /// MEASURED 2026-09-17: a turn printed `turn for rig-human/r1` and then
    /// produced no triage, no sign of life and no outcome. The room reads
    /// silence as "nothing to add", so a vanished turn was indistinguishable
    /// from a deliberate pass.
    #[tokio::test]
    async fn a_panicking_turn_is_recorded_rather_than_vanishing() {
        let (h, c, k) = (
            home(),
            ConvId("room1".into()),
            InstanceKey::new("yuki", "j1"),
        );
        // The hook prints; the panic itself is expected, so keep the noise down.
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        recording_a_panic(&h, Some(&c), &k, async {
            panic!("the model runtime fell over");
        })
        .await;
        std::panic::set_hook(prev);

        let out = outcomes(&h, &c);
        assert_eq!(out.len(), 1, "exactly one outcome: {out:?}");
        assert!(!out[0].0, "it must not read as a turn that worked");
        let note = out[0].1.clone().unwrap_or_default();
        assert!(note.contains("panicked"), "{note}");
        assert!(
            note.contains("not a pass"),
            "a pass and a death must not read alike: {note}"
        );
    }

    /// The ordinary case writes nothing, or every turn would carry a second
    /// outcome and the board would double-count.
    #[tokio::test]
    async fn a_turn_that_returns_records_nothing_extra() {
        let (h, c, k) = (
            home(),
            ConvId("room1".into()),
            InstanceKey::new("yuki", "j1"),
        );
        recording_a_panic(&h, Some(&c), &k, async {}).await;
        assert!(outcomes(&h, &c).is_empty());
    }

    /// A one-to-one walk is keyed by account and chat id, so there is no
    /// ConvId to record against. It must still not take the process down.
    #[tokio::test]
    async fn a_panic_with_no_room_is_survived_and_said() {
        let (h, k) = (home(), InstanceKey::new("yuki", "j1"));
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        recording_a_panic(&h, None, &k, async { panic!("no room for this") }).await;
        std::panic::set_hook(prev);
        // Reaching here at all is the assertion: catch_unwind held.
    }
}

/// **`run --detach`'s poll: announced, exited, or slow** (#198).
///
/// The spawn-and-`setsid` half matches the live test's own `serve` helper and
/// is exercised by the real thing; this pins the decision the parent makes,
/// with a stand-in child so it needs no re-exec and no accounts.
#[cfg(test)]
mod detach_polls {
    use super::*;

    fn tmp() -> std::path::PathBuf {
        vilago_core::test_support::scratch("vilago-detach")
    }

    /// A child that appends `script` to the log at `path` and then behaves as
    /// told. `start` is the log length before it runs, as `run_detached`
    /// records.
    fn child(path: &std::path::Path, script: &str) -> (std::process::Child, u64) {
        let start = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let c = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            // **No inherited output** (#1712): the stand-in writes only to
            // its log, by path, so holding the test's stdout and stderr is
            // what made nextest mark it LEAK.
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("the stand-in child");
        (c, start)
    }

    /// **Announced: the parent returns Ok while the child keeps running.**
    #[test]
    fn a_child_that_announces_is_a_success_and_outlives_the_wait() {
        let home = tmp();
        let log = home.join("run.log");
        let (c, start) = child(
            &log,
            &format!(
                // **exec** (#1712): the shell replaces itself with sleep, so the pid the
                // test kills is the process that is left, and none is.
                "echo 'vilago: {LISTENING} someone' >> {0}; exec sleep 5",
                log.display()
            ),
        );
        let pid = c.id() as i32;
        wait_until_serving(c, &log, start).expect("an announcing child is a success");
        // Still alive: kill(pid, 0) succeeds for a running process we spawned.
        assert_eq!(
            unsafe { libc::kill(pid, 0) },
            0,
            "the child did not outlive the wait"
        );
        unsafe { libc::kill(pid, libc::SIGKILL) };
        // **Reaped** (#1712): the `Child` was moved into
        // `wait_until_serving`, which drops it without waiting, so the kill
        // would leave a zombie holding the test's output.
        unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) };
    }

    /// **Exited first: an error carrying the log tail, not a hang.**
    #[test]
    fn a_child_that_exits_before_listening_is_an_error_with_the_log() {
        let home = tmp();
        let log = home.join("run.log");
        let (c, start) = child(
            &log,
            &format!(
                "echo 'Error: two of me, the lock is held' >> {0}; exit 1",
                log.display()
            ),
        );
        let e = wait_until_serving(c, &log, start).unwrap_err().to_string();
        assert!(e.contains("exited before it was listening"), "{e}");
        assert!(
            e.contains("the lock is held"),
            "the log tail is not in the error: {e}"
        );
    }

    /// **An older `listening as` in the log is not read as this run's.** The
    /// child writes nothing and exits; the pre-run marker must not count.
    #[test]
    fn a_prior_runs_marker_does_not_count() {
        let home = tmp();
        let log = home.join("run.log");
        std::fs::write(&log, format!("vilago: {LISTENING} a previous run\n")).unwrap();
        let (c, start) = child(&log, "exit 3");
        let e = wait_until_serving(c, &log, start).unwrap_err().to_string();
        assert!(
            e.contains("exited before it was listening"),
            "read a stale marker as success: {e}"
        );
    }
}

/// **Rows recovered by a restart run in the order they were asked for.**
#[cfg(test)]
mod recovery_order {
    use super::*;
    use vilago_core::task::{Pointer, Tasks, Verb};
    use vilago_core::Party;

    /// `orphaned_claims` computes the order; this asserts the SHAPE the caller
    /// needs to preserve it — rows grouped per agent, so one task can loop them
    /// in sequence. Spawning a task per row raced for the lane, and spawn order
    /// is not poll order, so the ordering never reached the work.
    #[test]
    fn orphaned_rows_group_per_agent_in_the_order_they_were_asked_for() {
        let home = vilago_core::test_support::scratch_root()
            .join(format!("vilagorec-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let t = Tasks::open(&home).unwrap();
        let conv = ConvId("room1".into());
        let mut made = Vec::new();
        // Interleaved on purpose: j1, j2, j1. Grouping must not reorder j1's
        // two relative to each other.
        for who in ["j1", "j2", "j1"] {
            let tr = t
                .create(vilago_core::NewRow {
                    conv: conv.clone(),
                    by: Some(Party::Agent {
                        instance: InstanceKey::new("yuki", "scout"),
                    }),
                    verb: Verb::Do,
                    pointer: Pointer::new("src/x.rs").unwrap(),
                    to: Party::Agent {
                        instance: InstanceKey::new("yuki", who),
                    },
                    ..Default::default()
                })
                .unwrap();
            t.append(
                &tr.id,
                &conv,
                Some(Party::Agent {
                    instance: InstanceKey::new("yuki", who),
                }),
                vilago_core::TaskAct::Claimed,
            )
            .unwrap();
            made.push(tr.id);
        }

        let (again, _) = vilago_core::orphaned_claims(&t.all().unwrap(), &t.rows().unwrap());
        assert_eq!(again, made, "oldest first, whoever they are for");

        // The grouping the caller performs, asserted here so a change to it has
        // something to break.
        let rows = t.rows().unwrap();
        let mut by_agent: Vec<(String, Vec<String>)> = Vec::new();
        for id in &again {
            let row = rows.iter().find(|r| r.id == *id).unwrap();
            let Party::Agent { instance } = &row.addressee else {
                panic!("agent rows only")
            };
            match by_agent.iter_mut().find(|(k, _)| *k == instance.agent.0) {
                Some((_, ids)) => ids.push(id.0.clone()),
                None => by_agent.push((instance.agent.0.clone(), vec![id.0.clone()])),
            }
        }
        assert_eq!(by_agent.len(), 2, "two agents, two tasks: {by_agent:?}");
        let j1 = &by_agent.iter().find(|(k, _)| k == "j1").unwrap().1;
        // t1 and t5: an id advances per TRANSITION, and each create is
        // followed by a claim, so the three rows are t1, t3, t5.
        assert_eq!(
            j1,
            &vec!["t1".to_string(), "t5".to_string()],
            "one agent's rows keep their order within the group"
        );
    }
}

/// **The unit and the exit status agree** (#256): the status `main` exits with
/// for a configuration refusal is the one the unit does not restart, and the
/// unit still restarts everything else.
#[cfg(test)]
mod the_unit {
    /// The `[Service]` section's settings, comments dropped.
    fn service_settings() -> Vec<String> {
        let unit = include_str!("../../../deploy/vilago.service");
        let service = unit
            .split("\n[Service]\n")
            .nth(1)
            .expect("the unit has a [Service] section");
        let service = service.split("\n[").next().unwrap_or(service);
        service
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn the_unit_does_not_restart_a_configuration_refusal_and_restarts_the_rest() {
        let settings = service_settings();
        assert!(
            settings.contains(&format!("RestartPreventExitStatus={}", super::EX_CONFIG)),
            "the unit restarts the status a configuration refusal exits with: {settings:?}"
        );
        assert!(
            settings.contains(&"Restart=always".to_string()),
            "the unit no longer restarts everything else: {settings:?}"
        );
    }
}

/// **What carries out a decision** (#840): the executors that need the loop's
/// own accounts and state. Run on every housekeeping tick, and at once when a
/// decision nudges the loop (`approvals::nudge`).
pub(crate) async fn carry_out_decisions(
    home: &Path,
    accounts: &mut Accounts,
    st: &mut std::sync::Arc<State>,
    accts: &AccountMap,
    lanes: &Lanes,
) {
    // Provisioning does not need a message to arrive. An agent asked for
    // just before a quiet period would otherwise wait for the next one.
    if let Err(e) = provision_pending(home, accounts, std::sync::Arc::make_mut(st), lanes).await {
        eprintln!("vilago: provisioning failed: {e:#}");
    }
    if let Err(e) = crate::inviting::invite_pending(
        home,
        accounts,
        std::sync::Arc::make_mut(st),
        &crate::inviting::Network,
    )
    .await
    {
        eprintln!("vilago: invites failed: {e:#}");
    }
    // **Make visitor** (#971 §2.3): dark until visitors open.
    if let Err(e) = crate::visiting::visitor_pending(home, accts, st).await {
        eprintln!("vilago: visitors failed: {e:#}");
    }
    if let Err(e) = install_pending(home, accounts, st).await {
        eprintln!("vilago: installs failed: {e:#}");
    }
    if let Err(e) = action_pending(home, accounts, st).await {
        eprintln!("vilago: approved actions failed: {e:#}");
    }
    // **Every parked row whose wait has settled is handed back** (#1690),
    // every tick, not only the sweep's: an install that landed (#346), an
    // ask to add a login settled (#1201), a held request answered (Ponto step
    // 4b), its person's reply (#1337). Each parker says where the others are
    // released.
    crate::work::parked::settle_all(vilago_home::here::Here::new(home, accts, st));
    if let Err(e) = apply_pending_edits(home, accounts, std::sync::Arc::make_mut(st)).await {
        eprintln!("vilago: definition edits failed: {e:#}");
    }
}

#[cfg(test)]
mod catching_up_at_boot {
    use super::*;

    fn decision(what: &str) -> String {
        format!(
            "{{\"seq\":1,\"at\":1,\"conv\":\"room\",\"actor\":{{\"origin\":\"harness\"}},\"cause\":null,\"kind\":\"decision\",\"what\":\"{what}\",\"reason\":\"r\"}}\n"
        )
    }

    /// **The boot brings every timeline into the database, and holds it**
    /// (#1043, spec §2).
    #[test]
    fn the_boot_reads_every_timeline_and_holds_the_database() {
        let home = vilago_core::test_support::scratch("serve-catch-up");
        let tl = vilago_core::timeline::Timeline::open(&home, &vilago_core::ConvId("room".into()))
            .unwrap();
        std::fs::write(tl.path(), decision("w")).unwrap();
        let db = catch_up_the_timelines(&home).unwrap();
        let rows: i64 = db
            .with_read(|c| Ok(c.query_row("SELECT count(*) FROM events", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(rows, 1);
    }

    /// **A timeline that differs is followed, and the boot goes on** (Yuki,
    /// 2026-10-14, on #1050's I1): the file is the record, and the database
    /// only its copy.
    #[test]
    fn a_timeline_that_differs_is_followed_at_boot() {
        let home = vilago_core::test_support::scratch("serve-differs");
        let tl = vilago_core::timeline::Timeline::open(&home, &vilago_core::ConvId("room".into()))
            .unwrap();
        std::fs::write(tl.path(), decision("one")).unwrap();
        drop(catch_up_the_timelines(&home).unwrap());
        // The same length, then longer, and different under what was read.
        std::fs::write(tl.path(), [decision("two"), decision("three")].concat()).unwrap();
        let db = catch_up_the_timelines(&home).expect("the boot goes on");
        let read: Vec<String> = db
            .with_read(|c| {
                let mut st = c.prepare("SELECT line FROM events ORDER BY off")?;
                let v = st
                    .query_map([], |r| r.get::<_, String>(0))?
                    .collect::<std::result::Result<Vec<String>, _>>()?;
                Ok(v)
            })
            .unwrap();
        assert_eq!(read.len(), 2);
        assert!(read[0].contains("\"two\""), "{read:?}");
    }

    /// **A database that can't be opened doesn't stop the boot** (#1050's
    /// review, M3): the timelines are read and written from their files.
    #[test]
    fn the_boot_runs_on_the_files_when_the_database_cannot_be_opened() {
        let home = vilago_core::test_support::scratch("serve-no-db");
        let tl = vilago_core::timeline::Timeline::open(&home, &vilago_core::ConvId("room".into()))
            .unwrap();
        std::fs::write(tl.path(), decision("w")).unwrap();
        std::fs::create_dir(home.join(vilago_core::db::file_name())).unwrap();
        assert!(catch_up_the_timelines(&home).is_none());
    }
}
