//! **Removing an agent** (#2214): its person's tap on "Remove", carried out
//! a step at a time, and what is kept of it for 30 days.
//!
//! A tap writes a request (`paused::ask`, [`Want::Remove`]); the tick takes it
//! on from the step it recorded, so a crash carries on where it was. From the
//! tap on the agent is held as a paused one is -- nothing is answered, and
//! what comes for it is kept and dropped with its account -- and **no line
//! goes out from it** but the one a group is told it left. The steps, each
//! safe to run again:
//!
//! 1. [`Step::Turns`]: its running work turns are stopped (#2256 PR 6; D6),
//!    in every chat, and waited for a few seconds at most
//!    (`stops::ENDS_ITSELF_WITHIN`); an answer or next-step turn running
//!    finishes, and [`Step::Account`] waits for it;
//! 2. [`Step::Rows`]: its open rows are cancelled, "removed"; rows it asked
//!    others for stay open, noted "asked by <name>, which was removed";
//! 3. [`Step::Jobs`]: its scheduled jobs are deleted;
//! 4. [`Step::Watches`]: its watches end;
//! 5. [`Step::Groups`]: each group is told it left, and it leaves;
//! 6. [`Step::Cards`]: the cards it sent are told they are replaced;
//! 7. [`Step::Account`]: **its login copies are scrubbed, then its folder and
//!    `dc.db` are moved into `removed/<person>/<serial>-<date>/`** (mode
//!    0700) once its IO has stopped, and the account removed;
//! 8. [`Step::Registry`]: its line, its provider and its standing yeses go;
//! 9. [`Step::Clean`]: it comes off every connection's list of agents (a
//!    list stays a list), its envoy group is released, what was kept for it
//!    is dropped.
//!
//! **Its serial is never given again** (`Humans::serials_given`), and the
//! archive is deleted 30 days on ([`delete_old`]), by a tick.
//!
//! **A person's last agent is not removed**: they would have none to open
//! this page from.

use crate::accounts::AccountMap;
use crate::dc::Accounts;
use crate::paused::{Request, Want};
use crate::state::State;
use anyhow::{Context as _, Result};
use std::path::{Path, PathBuf};
use vilago_core::{HumanId, InstanceKey};

/// **How long an archive is kept**: 30 days.
pub(crate) const KEEP_SECS: u64 = 30 * 24 * 60 * 60;

/// **Every file the harness seeds a login into an agent's folder with**, by
/// name. [`scrub`] deletes each wherever it is under an archive; the writers
/// (`credentials::seed_credentials`, `seed_codex_auth`) are held to this list
/// by `a_login_the_harness_seeds_is_scrubbed`, so one added there is not
/// archived with its token.
pub(crate) const LOGIN_FILES: [&str; 2] = [".credentials.json", "auth.json"];

/// Where the archives are.
pub(crate) fn removed_root(home: &Path) -> PathBuf {
    home.join("removed")
}

/// The serials a person's folders carry: `h/<person>/<serial>` and
/// `removed/<person>/<serial>-<date>`. A name that isn't one is skipped
/// by whoever reads these as serials.
pub(crate) fn serials_on_disk(home: &Path, human: &HumanId) -> Vec<String> {
    let mut out = Vec::new();
    let names = |dir: PathBuf| -> Vec<String> {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect()
    };
    out.extend(names(vilago_core::home::person_dir(home, &human.0)));
    out.extend(
        names(removed_root(home).join(&human.0))
            .into_iter()
            .map(|n| n.split('-').next().unwrap_or("").to_string()),
    );
    out
}

/// **Whether a folder for `serial` is there** -- its own, or an archive of one
/// that was removed: either keeps the number taken.
pub(crate) fn folder_exists(home: &Path, human: &HumanId, serial: &str) -> bool {
    vilago_core::home::person_dir(home, &human.0)
        .join(serial)
        .exists()
        || serials_on_disk(home, human).iter().any(|s| s == serial)
}

/// **Why `key` may not be removed**, when it may not: it is its person's
/// last agent. An envoy is not counted as one.
pub(crate) fn refusal(registry: &vilago_core::Humans, key: &InstanceKey) -> Option<String> {
    if registry.is_envoy(key) {
        return None;
    }
    let others = registry
        .instances_of(&key.human)
        .into_iter()
        .filter(|i| i.key() != *key && i.kind.is_agent())
        .count();
    (others == 0).then(|| "Make another agent first.".to_string())
}

/// **What removing an agent ends**, for the page that asks you to confirm.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub(crate) groups: usize,
    pub(crate) tasks: usize,
    pub(crate) jobs: usize,
}

/// The agent's open rows: those it is to do.
fn open_rows_of(home: &Path, key: &InstanceKey) -> Vec<vilago_core::Row> {
    let Ok(tasks) = vilago_core::Tasks::open(home) else {
        return Vec::new();
    };
    let Ok(swept) = tasks.sweep(vilago_core::Sweep::Tick) else {
        return Vec::new();
    };
    swept
        .rows
        .into_iter()
        .filter(|r| !r.state.is_terminal())
        .filter(
            |r| matches!(&r.addressee, vilago_core::Party::Agent { instance } if instance == key),
        )
        .collect()
}

/// **The agent's jobs**: those it set up on a work turn, and those bound to
/// its own one-to-one.
pub(crate) fn jobs_of(
    home: &Path,
    registry: &vilago_core::Humans,
    key: &InstanceKey,
) -> Vec<vilago_core::Schedule> {
    let seat = registry.seat_of(key);
    let Ok(store) = vilago_core::Schedules::open(home) else {
        return Vec::new();
    };
    store
        .live(vilago_core::now())
        .unwrap_or_default()
        .into_iter()
        .filter(|s| match &s.agent {
            Some(a) => a == key,
            None => seat.as_ref() == Some(&s.conv),
        })
        .collect()
}

/// **How many groups, rows and jobs removing `key` would end.**
pub(crate) async fn counts(
    home: &Path,
    accts: &AccountMap,
    st: &State,
    key: &InstanceKey,
) -> Counts {
    let groups = match st
        .registry
        .instances
        .iter()
        .find(|i| i.key() == *key)
        .and_then(|i| accts.get(&i.account))
    {
        Some(ctx) => crate::rooms::all_conversations(ctx, &st.registry)
            .await
            .into_iter()
            .filter(|l| !l.direct)
            .count(),
        None => 0,
    };
    Counts {
        groups,
        tasks: open_rows_of(home, key).len(),
        jobs: jobs_of(home, &st.registry, key).len(),
    }
}

/// `YYYYMMDD` of `secs` since the epoch, in UTC.
fn date_of(secs: u64) -> String {
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}{m:02}{d:02}")
}

#[cfg(unix)]
fn private(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
fn private(_: &Path, _: u32) {}

/// **Delete every login file under `dir`** ([`LOGIN_FILES`]), however deep,
/// without following a link. How many went.
pub(crate) fn scrub(dir: &Path) -> usize {
    let mut gone = 0;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    for e in entries.flatten() {
        let path = e.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            gone += scrub(&path);
        } else if e
            .file_name()
            .to_str()
            .is_some_and(|n| LOGIN_FILES.contains(&n))
            && std::fs::remove_file(&path).is_ok()
        {
            gone += 1;
        }
    }
    gone
}

/// **Where `key`'s archive is**, named by the time the removal was asked
/// (`at`), not by when a step ran: a step run again, even after midnight,
/// finds the same folder.
fn archive_dir(home: &Path, key: &InstanceKey, at: u64) -> PathBuf {
    removed_root(home)
        .join(&key.human.0)
        .join(format!("{}-{}", key.agent.0, date_of(at)))
}

/// **Move `key`'s folder into `removed/<person>/<serial>-<date>/`**, its
/// login copies scrubbed first, with a copy of `db` (its account's
/// `dc.db`, and its `dc.db-wal` where there is one: core keeps the newest
/// messages there until a checkpoint) in `account/`. All of it mode 0700.
/// The archive, and when the removal was asked (`removed-at`, which
/// [`delete_old`] reads, written once).
pub(crate) fn archive(
    home: &Path,
    key: &InstanceKey,
    db: Option<&Path>,
    at: u64,
) -> Result<PathBuf> {
    let src = crate::state::instance_dir(home, key);
    let root = removed_root(home);
    let theirs = root.join(&key.human.0);
    std::fs::create_dir_all(&theirs).with_context(|| format!("making {}", theirs.display()))?;
    private(&root, 0o700);
    private(&theirs, 0o700);
    // An archive this removal already began is carried on, not made again.
    let dest = archive_dir(home, key, at);
    if src.exists() {
        // **Scrubbed where it is, then moved** (#2214): a copy that is
        // archived is never one that held a token.
        scrub(&src);
        if dest.exists() {
            // Left by a run that stopped between making and moving.
            let _ = std::fs::remove_dir(&dest);
        }
        vilago_core::atomic::move_aside(&src, &dest)?;
    } else {
        std::fs::create_dir_all(&dest)?;
    }
    private(&dest, 0o700);
    if let Some(db) = db.filter(|d| d.exists()) {
        let account = dest.join("account");
        std::fs::create_dir_all(&account)?;
        private(&account, 0o700);
        // **The log beside it** (core opens the database in WAL mode): the
        // newest messages can be only there. Its IO is stopped, so the two
        // are of one moment.
        let mut wal = db.as_os_str().to_owned();
        wal.push("-wal");
        let wal = PathBuf::from(wal);
        if wal.exists() {
            let to = account.join("dc.db-wal");
            std::fs::copy(&wal, &to).with_context(|| format!("keeping {}", wal.display()))?;
            private(&to, 0o600);
        }
        let copy = account.join("dc.db");
        std::fs::copy(db, &copy).with_context(|| format!("keeping {}", db.display()))?;
        private(&copy, 0o600);
    }
    // And whatever the move brought that is a login, in case a copy was made
    // after the scrub.
    scrub(&dest);
    // **Written once**: a step run again would put the 30 days out.
    let stamp = dest.join("removed-at");
    if !stamp.exists() {
        std::fs::write(&stamp, format!("{at}\n"))?;
        private(&stamp, 0o600);
    }
    Ok(dest)
}

/// **A folder that came back after its archive was made** (a turn that
/// ran on, and its CLI made its config again): scrubbed, and moved into the
/// archive as `recreated`, so a token it refreshed is neither left in `h/`
/// nor kept.
pub(crate) fn archive_late(home: &Path, key: &InstanceKey, at: u64) -> Result<Option<PathBuf>> {
    let src = crate::state::instance_dir(home, key);
    if !src.exists() {
        return Ok(None);
    }
    scrub(&src);
    let dest = archive_dir(home, key, at);
    std::fs::create_dir_all(&dest)?;
    private(&dest, 0o700);
    let mut to = dest.join("recreated");
    let mut n = 1;
    while to.exists() {
        n += 1;
        to = dest.join(format!("recreated-{n}"));
    }
    vilago_core::atomic::move_aside(&src, &to)?;
    private(&to, 0o700);
    scrub(&to);
    let stamp = dest.join("removed-at");
    if !stamp.exists() {
        std::fs::write(&stamp, format!("{at}\n"))?;
        private(&stamp, 0o600);
    }
    Ok(Some(to))
}

/// **Delete the archives that are 30 days old** ([`KEEP_SECS`]), by the time
/// each was made. How many went.
pub(crate) fn delete_old(home: &Path, now: u64) -> usize {
    let root = removed_root(home);
    if !root.is_dir() {
        return 0;
    }
    let mut gone = 0;
    for person in std::fs::read_dir(&root).into_iter().flatten().flatten() {
        for one in std::fs::read_dir(person.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            let dir = one.path();
            if !dir.is_dir() {
                continue;
            }
            let made = std::fs::read_to_string(dir.join("removed-at"))
                .ok()
                .and_then(|t| t.trim().parse::<u64>().ok())
                .or_else(|| {
                    let m = std::fs::metadata(&dir).and_then(|m| m.modified()).ok()?;
                    Some(m.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs())
                })
                .unwrap_or(now);
            if now.saturating_sub(made) >= KEEP_SECS {
                match std::fs::remove_dir_all(&dir) {
                    Ok(()) => {
                        println!(
                            "vilago: the archive {} is 30 days old: deleted",
                            dir.display()
                        );
                        gone += 1;
                    }
                    Err(e) => eprintln!("vilago: could not delete {}: {e}", dir.display()),
                }
            }
        }
    }
    gone
}

/// What one step came to.
enum Then {
    /// Done; the next step.
    On,
    /// Not yet: asked again on a later pass.
    Wait,
}

/// The steps, in order. A request keeps the number of the one it is at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u32)]
enum Step {
    Turns = 0,
    Rows = 1,
    Jobs = 2,
    Watches = 3,
    Groups = 4,
    Cards = 5,
    Account = 6,
    Registry = 7,
    Clean = 8,
}

impl Step {
    fn at_number(n: u32) -> Option<Step> {
        Some(match n {
            0 => Step::Turns,
            1 => Step::Rows,
            2 => Step::Jobs,
            3 => Step::Watches,
            4 => Step::Groups,
            5 => Step::Cards,
            6 => Step::Account,
            7 => Step::Registry,
            8 => Step::Clean,
            _ => return None,
        })
    }
}

/// **Take each removal a step further**, as far as it goes this pass. A step
/// that has to wait leaves the request where it is. Called from the tick and
/// at boot, with the state the loop saves.
pub(crate) async fn carry_out(home: &Path, accounts: &mut Accounts, st: &mut State) {
    let asked: Vec<Request> = crate::paused::pending(home)
        .into_iter()
        .filter(|r| r.want == Want::Remove)
        .collect();
    for r in asked {
        let key = r.key();
        let mut at = r.step;
        loop {
            let Some(step) = Step::at_number(at) else {
                crate::paused::finish(home, &key);
                println!("vilago: {key} is removed");
                break;
            };
            // An agent the registry has lost has nothing left but the
            // clearing up.
            let known = st.registry.instances.iter().any(|i| i.key() == key);
            if !known && step < Step::Registry {
                at = Step::Clean as u32;
                continue;
            }
            match run(home, accounts, st, &r, step).await {
                Ok(Then::On) => {
                    at += 1;
                    crate::paused::progress(home, &key, at);
                }
                Ok(Then::Wait) => break,
                Err(e) => {
                    eprintln!("vilago: removing {key} stopped at {step:?}: {e:#}");
                    break;
                }
            }
        }
    }
}

async fn run(
    home: &Path,
    accounts: &mut Accounts,
    st: &mut State,
    r: &Request,
    step: Step,
) -> Result<Then> {
    let key = r.key();
    let now = vilago_core::now();
    let inst = st
        .registry
        .instances
        .iter()
        .find(|i| i.key() == key)
        .cloned();
    let name = st.registry.shown(&key.agent);
    match step {
        // **Its work is stopped, not waited out** (#2256 PR 6; D6): each
        // turn ends itself within `ENDS_ITSELF_WITHIN`, or is dropped then.
        // No `Held` line, and nothing goes back in a queue: `Step::Rows`
        // cancels each row next, once.
        Step::Turns => {
            let stopped = crate::work::dispatcher::stop_every_turn_of(
                home,
                &st.registry,
                &key,
                crate::work::dispatcher::Why::Removed,
            );
            let until = tokio::time::Instant::now() + crate::stops::ENDS_ITSELF_WITHIN;
            while stopped.iter().any(|k| crate::stops::stoppable(k).is_some())
                && tokio::time::Instant::now() < until
            {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Ok(Then::On)
        }
        Step::Rows => {
            let tasks = vilago_core::Tasks::open(home)?;
            let swept = tasks.sweep(vilago_core::Sweep::Tick)?;
            for row in swept.rows.iter().filter(|r| !r.state.is_terminal()) {
                let its = matches!(&row.addressee, vilago_core::Party::Agent { instance } if *instance == key);
                let asked = matches!(&row.poster, Some(vilago_core::Party::Agent { instance }) if *instance == key);
                if its {
                    tasks.append(
                        &row.id,
                        &row.origin,
                        None,
                        vilago_core::TaskAct::cancelled(Some(format!("{name} was removed"))),
                    )?;
                } else if asked {
                    let text = format!("asked by {name}, which was removed");
                    if !row.notes.iter().any(|n| n.text == text) {
                        tasks.append(
                            &row.id,
                            &row.origin,
                            None,
                            vilago_core::TaskAct::Noted { text },
                        )?;
                    }
                }
            }
            Ok(Then::On)
        }
        Step::Jobs => {
            let store = vilago_core::Schedules::open(home)?;
            for s in jobs_of(home, &st.registry, &key) {
                store.delete(&s.id, now)?;
            }
            Ok(Then::On)
        }
        Step::Watches => {
            let watches = vilago_core::watches::Watches::open(home)?;
            for w in watches.live()? {
                if w.human == key.human && w.agent == key.agent {
                    watches.stop(&w.id, &format!("{name} was removed"), now)?;
                }
            }
            Ok(Then::On)
        }
        Step::Groups => {
            let Some(inst) = inst else {
                return Ok(Then::On);
            };
            let Some(ctx) = accounts.get_account(inst.account) else {
                return Ok(Then::On);
            };
            for l in crate::rooms::all_conversations(&ctx, &st.registry).await {
                if l.direct {
                    continue;
                }
                // The line is said where it is allowed; leaving is not
                // refused for want of it.
                let line = format!("{name} was removed by its person, and is leaving.");
                if let Err(e) = crate::dc::send_text(&ctx, l.chat, line).await {
                    println!("vilago: {key} did not say it was leaving {}: {e:#}", l.name);
                }
                if let Err(e) = crate::dc::leave_chat(&ctx, l.chat).await {
                    eprintln!("vilago: {key} could not leave {}: {e:#}", l.name);
                }
            }
            Ok(Then::On)
        }
        Step::Cards => {
            let Some(inst) = inst else {
                return Ok(Then::On);
            };
            let accts = crate::accounts::account_snapshot(accounts);
            let mine: Vec<(String, crate::board::CardRef)> = crate::board::cards(home)
                .load()
                .by_conv
                .into_iter()
                .filter(|(_, c)| c.account == inst.account)
                .collect();
            for (conv, card) in &mine {
                crate::board::tell_replaced(home, &accts, card).await;
                let _ = crate::board::cards(home).update(|c| {
                    c.by_conv.remove(conv);
                });
            }
            Ok(Then::On)
        }
        Step::Account => {
            // **Not under a turn that is still running** (deploy's review):
            // `Step::Turns` stops only work turns, so an answer, chorus,
            // next-step or check turn runs on to its own ceiling, and moving
            // its folder would let its CLI make the config again, with a
            // refreshed token, where nothing scrubs it. Every turn has a
            // ceiling, so this ends.
            if crate::work::has_a_turn_running(home, &key.agent) {
                return Ok(Then::Wait);
            }
            let Some(inst) = inst else {
                return Ok(Then::On);
            };
            let ctx = accounts.get_account(inst.account);
            if let Some(ctx) = &ctx {
                // **Stopped first, in a task of its own** (deploy, holding
                // #699): the database is copied once nothing writes to it.
                if !crate::inviting::io_stopped(home, ctx) {
                    return Ok(Then::Wait);
                }
            }
            let db = ctx.as_ref().map(|c| c.get_dbfile().to_path_buf());
            let kept = archive(home, &key, db.as_deref(), r.at)?;
            println!("vilago: {key}'s files are kept in {}", kept.display());
            if !crate::inviting::remove_when_stopped(home, accounts, inst.account).await? {
                return Ok(Then::Wait);
            }
            Ok(Then::On)
        }
        Step::Registry => {
            let account = inst.as_ref().map(|i| i.account);
            st.registry.remove_instance(&key);
            st.providers.agents.remove(&key.to_string());
            crate::state::save_state(home, st)?;
            if let Some(a) = account {
                crate::paused::drop_for(home, a, &key);
            }
            // A folder made again since the move is not left in `h/`.
            if let Some(late) = archive_late(home, &key, r.at)? {
                println!(
                    "vilago: {key}'s folder came back; kept in {}",
                    late.display()
                );
            }
            Ok(Then::On)
        }
        Step::Clean => {
            let caps = vilago_core::home::capabilities_config_dir(home, &key.human.0);
            let lists = vilago_core::ponto::forget_agent(&caps, &key.agent.0);
            if lists > 0 {
                println!("vilago: {key} came off {lists} connection lists");
            }
            vilago_core::workasks::Standing::open(home).forget_agent(&key.human, &key.agent)?;
            crate::envoy_group::store(home).update_if_parses(|g| {
                g.envoys.remove(&key.to_string());
            })?;
            Ok(Then::On)
        }
    }
}

#[cfg(test)]
mod the_archive {
    use super::*;

    fn home(tag: &str) -> PathBuf {
        let h = vilago_core::test_support::scratch(tag);
        std::fs::create_dir_all(&h).unwrap();
        h
    }

    /// **Every login the harness seeds is in [`LOGIN_FILES`]**, so a new one
    /// is not archived with its token. The seeders are named: a third,
    /// or a file one of them writes that isn't listed, turns this red.
    #[test]
    fn a_login_the_harness_seeds_is_scrubbed() {
        let src = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("src/credentials.rs"),
        )
        .unwrap();
        let seeders: Vec<&str> = src
            .match_indices("fn seed_")
            .map(|(i, _)| &src[i..])
            .collect();
        assert_eq!(
            seeders.len(),
            2,
            "a login seeder was added: list the file it writes in LOGIN_FILES, then update this"
        );
        for (f, file) in [
            ("fn seed_credentials(", ".credentials.json"),
            ("fn seed_codex_auth(", "auth.json"),
        ] {
            let body = src.split_once(f).expect(f).1;
            let body = &body[..body.find("\n}\n").unwrap_or(body.len())];
            assert!(
                body.contains(&format!("join(\"{file}\")")),
                "{f} no longer writes {file}"
            );
            assert!(
                LOGIN_FILES.contains(&file),
                "{file} is seeded and not scrubbed"
            );
        }
        let kinds =
            std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cli_kind.rs"))
                .unwrap();
        let login = kinds.split_once("fn seed_login(").expect("seed_login").1;
        let login = &login[..login.find("\n    }\n").unwrap_or(login.len())];
        assert_eq!(
            login.matches("Self::").count(),
            2,
            "a runtime seeds a login too: {login}"
        );
    }

    #[test]
    fn dates_are_written_year_month_day() {
        assert_eq!(date_of(0), "19700101");
        assert_eq!(date_of(1_700_000_000), "20231114");
        assert_eq!(date_of(1_797_638_400), "20261219");
    }

    /// **The scrub takes a login wherever it is, and leaves the rest**, and
    /// follows no link out of the folder.
    #[test]
    fn the_scrub_deletes_every_login_and_nothing_else() {
        let h = home("scrub");
        let dir = h.join("agent");
        std::fs::create_dir_all(dir.join("config/deeper")).unwrap();
        std::fs::write(dir.join("config/.credentials.json"), "a").unwrap();
        std::fs::write(dir.join("config/deeper/auth.json"), "b").unwrap();
        std::fs::write(dir.join("memory.jsonl"), "keep").unwrap();
        let outside = h.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("auth.json"), "not ours").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("link")).unwrap();
        assert_eq!(scrub(&dir), 2);
        assert!(dir.join("memory.jsonl").exists());
        assert!(outside.join("auth.json").exists(), "a link was followed");
    }

    /// **An archive is deleted 30 days on, and not before**, by the time it
    /// was made.
    #[test]
    fn an_archive_is_deleted_after_thirty_days() {
        let h = home("archive-old");
        let mine = removed_root(&h).join("yuki").join("j2-20260101");
        std::fs::create_dir_all(&mine).unwrap();
        std::fs::write(mine.join("removed-at"), "1000000\n").unwrap();
        assert_eq!(delete_old(&h, 1_000_000 + KEEP_SECS - 1), 0);
        assert!(mine.exists());
        assert_eq!(delete_old(&h, 1_000_000 + KEEP_SECS), 1);
        assert!(!mine.exists());
        assert_eq!(delete_old(&h, u64::MAX / 2), 0);
    }

    /// **The archive is named by when the removal was asked, and its date is
    /// written once**: a step run again, after midnight and with a later
    /// clock, finds the same folder and does not put the 30 days out.
    #[test]
    fn a_step_run_again_finds_the_same_archive_and_keeps_its_date() {
        let h = home("archive-again");
        let key = InstanceKey::new("yuki", "j2");
        let at = 1_797_638_000; // 19 Dec 2026, just before midnight UTC
        let first = archive(&h, &key, None, at).unwrap();
        // The retry is asked with the same request time, though the clock
        // has moved on; and the stamp is not rewritten.
        std::fs::write(first.join("removed-at"), "1797638000\n").unwrap();
        let second = archive(&h, &key, None, at).unwrap();
        assert_eq!(first, second);
        assert_eq!(
            std::fs::read_to_string(second.join("removed-at")).unwrap(),
            "1797638000\n"
        );
        let all: Vec<_> = std::fs::read_dir(removed_root(&h).join("yuki"))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(all.len(), 1, "one archive, not one a day");
    }

    /// **What is only in the database's log is kept**: core opens the
    /// database in WAL mode, so the newest messages are in `dc.db-wal`
    /// until a checkpoint, and a copy of `dc.db` alone loses them.
    #[test]
    fn a_write_still_in_the_wal_is_in_the_kept_copy() {
        let h = home("archive-wal");
        let key = InstanceKey::new("yuki", "j2");
        let acct = h.join("acct");
        std::fs::create_dir_all(&acct).unwrap();
        std::fs::write(acct.join("dc.db"), "main file").unwrap();
        std::fs::write(acct.join("dc.db-wal"), "newest messages").unwrap();
        let kept = archive(&h, &key, Some(&acct.join("dc.db")), 1_000).unwrap();
        assert_eq!(
            std::fs::read_to_string(kept.join("account/dc.db-wal")).unwrap(),
            "newest messages"
        );
        assert_eq!(
            std::fs::read_to_string(kept.join("account/dc.db")).unwrap(),
            "main file"
        );
    }

    /// **A folder that comes back after its move is scrubbed and kept**, not
    /// left in `h/` with whatever token its CLI refreshed.
    #[test]
    fn a_folder_that_came_back_is_scrubbed_and_moved_into_the_archive() {
        let h = home("archive-late");
        let key = InstanceKey::new("yuki", "j2");
        archive(&h, &key, None, 1_000).unwrap();
        let src = crate::state::instance_dir(&h, &key);
        std::fs::create_dir_all(src.join("config")).unwrap();
        std::fs::write(src.join("config/.credentials.json"), "refreshed").unwrap();
        std::fs::write(src.join("memory.jsonl"), "later").unwrap();
        let to = archive_late(&h, &key, 1_000)
            .unwrap()
            .expect("it was there");
        assert!(!src.exists(), "nothing left in h/");
        assert!(to.join("memory.jsonl").exists());
        assert!(!to.join("config/.credentials.json").exists(), "scrubbed");
        assert!(archive_late(&h, &key, 1_000).unwrap().is_none());
    }

    /// **A turn still marked in flight holds the move of its folder**, past
    /// `Step::Turns`, which stops only work turns; nothing is moved while it
    /// runs.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_still_running_holds_the_move_of_its_folder() {
        use crate::hermetic::Install;
        let mut i = Install::new("rm-live-turn", &[("yuki", &["uh1", "uh2"])]).await;
        let key = InstanceKey::new("yuki", "uh2");
        let folder = crate::state::instance_dir(&i.home, &key);
        std::fs::create_dir_all(folder.join("config")).unwrap();
        std::fs::write(folder.join("memory.jsonl"), "keep").unwrap();
        let r = Request {
            human: "yuki".into(),
            agent: "uh2".into(),
            want: Want::Remove,
            at: 1, // long ago: the grace is over
            step: Step::Account as u32,
        };
        let home = i.home.clone();
        let turn = crate::work::InFlight::mark(&home, &key.agent);
        // Many passes, enough for the account's IO to have stopped (the
        // other reason a pass waits): only the turn holds it now.
        for pass in 0..30 {
            let (accounts, st) = i.agents_and_state();
            let then = run(&home, accounts, st, &r, Step::Account).await.unwrap();
            assert!(
                matches!(then, Then::Wait),
                "held while a turn runs (pass {pass})"
            );
            assert!(
                folder.join("memory.jsonl").exists(),
                "its folder was moved (pass {pass})"
            );
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(!removed_root(&home).join("yuki").exists());
        drop(turn);
        // The turn is over: the folder goes, so a later pass can finish.
        for _ in 0..60 {
            let (accounts, st) = i.agents_and_state();
            if matches!(
                run(&home, accounts, st, &r, Step::Account).await.unwrap(),
                Then::On
            ) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(!folder.exists(), "its folder moved once the turn ended");
    }

    /// **A person's last agent is not removed; an envoy is not counted.**
    #[test]
    fn the_last_agent_is_not_removed() {
        let mut r = vilago_core::Humans::default();
        let yuki = r.add_human("yuki", "Yuki", "yuki@x");
        r.add_instance(&yuki, "j1", 1, "j1@x");
        let j1 = InstanceKey::new("yuki", "j1");
        assert_eq!(
            refusal(&r, &j1).as_deref(),
            Some("Make another agent first.")
        );
        r.add_instance(&yuki, "e1", 2, "e1@x");
        r.set_instance_kind(
            &InstanceKey::new("yuki", "e1"),
            vilago_core::AgentKind::Envoy,
        );
        assert!(refusal(&r, &j1).is_some(), "an envoy is not another agent");
        assert!(refusal(&r, &InstanceKey::new("yuki", "e1")).is_none());
        r.add_instance(&yuki, "j2", 3, "j2@x");
        assert!(refusal(&r, &j1).is_none());
    }
}
