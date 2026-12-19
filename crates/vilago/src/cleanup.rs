//! **The nightly build cleanup** (LLD
//! `docs/designs/2026-10-20-build-cleanup-lld.md`, #1139): agents' old
//! build output, deleted.
//!
//! - **When:** on the housekeeping tick, after that night's tool update
//!   (#808), or from 04:30 when it didn't run, until 05:30 in
//!   America/Los_Angeles, once a night (`vilago_core::cleanups::due`).
//! - **Only when idle:** the tool update's rule, and the tool update itself
//!   not running ([`idle`]). Checked before each folder and every [`POLL`]
//!   while a child runs. A turn that starts stops the night, and the next
//!   idle tick before 05:30 resumes it at the next place ([`Progress`]). The cleanup marks nothing in
//!   flight, so a deploy never waits for it.
//! - **What:** each agent's workspace, then each room's folder and each of
//!   its inboxes ([`places`]), one child each: `vilago clean-builds`
//!   ([`crate::cleanup_child`]), which confines itself to that folder.
//! - **The first night is a dry run** (Yuki, 2026-10-20): it says what it
//!   would delete.
//! - **Told:** the log only. One line per agent or room with something
//!   found, naming each folder by its last name and a short hash, never its
//!   path; and one for the night.

use crate::cleanup_child::{Said, Tally};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use vilago_core::cleanups::{Cleanups, Kind};

/// **How often a running child is checked on**: a turn that starts runs
/// beside a deleting child for at most this long.
const POLL: Duration = Duration::from_millis(250);

/// **The most of a child's output read**: [`crate::cleanup_child::MAX_FOLDERS`]
/// lines, with room. The rest is drained, so the child never blocks on a
/// full pipe. A folder said past it is still deleted, but isn't counted or
/// named; its tally is lost with it, so the place is logged as a list cut
/// short ([`unlisted`]) (#1139's deferred minors, 4).
const MAX_OUT: u64 = 1 << 20;

/// **How many folders a line names** for one place; the rest are counted.
const NAMED: usize = 5;

/// **The most of a folder's last name a line shows**, in characters
/// (#1139's deferred minors, 3): an agent chose it, and a 4 KB one would make
/// one long line. The hash still tells two apart.
const NAME_SHOWN: usize = 48;

/// One folder to clean: an agent's workspace, a room's folder or one of its
/// inboxes; who it is, for the log; the top-level folders its child
/// doesn't walk; and its device and inode as [`places`] reached it, which
/// its child checks (deploy's re-check of #1144, N1).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Place {
    pub(crate) who: String,
    pub(crate) folder: PathBuf,
    pub(crate) skip: Vec<String>,
    pub(crate) expect: (u64, u64),
}

/// **A folder as the filesystem knows it, reached from the home one name at
/// a time, never through a link** (deploy's re-check of #1144, N1), as
/// `open_inbox` reaches an inbox. A room's member can swap its `inbox` for
/// a link at any time; a place reached through one isn't listed, and its
/// child, told this (`--expect`), refuses any folder but this one.
fn reached(home: &Path, folder: &Path) -> std::io::Result<(u64, u64)> {
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
    use std::os::unix::ffi::OsStrExt as _;
    let open = |at: Option<&OwnedFd>, name: &std::ffi::OsStr| -> std::io::Result<OwnedFd> {
        let c = std::ffi::CString::new(name.as_bytes())
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        let at = at.map_or(libc::AT_FDCWD, |d| d.as_raw_fd());
        let fd = unsafe {
            libc::openat(
                at,
                c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    };
    let rel = folder
        .strip_prefix(home)
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let mut dir = open(None, home.as_os_str())?;
    for c in rel.components() {
        let std::path::Component::Normal(name) = c else {
            return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
        };
        dir = open(Some(&dir), name)?;
    }
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(dir.as_raw_fd(), &mut st) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((st.st_dev, st.st_ino))
}

/// **Every agent's workspace that is a folder, then every room's folder and
/// each of its inboxes**, each [`reached`] without a link, and what
/// couldn't be listed: who, and why.
///
/// - Envoys are left out: their folders are notes, and they can't run a
///   command (`ENVOY_ALLOWS`).
/// - **A room's child doesn't walk its `inbox/`; each inbox is a place of
///   its own** (deploy's review of #1144, C1). A non-member writes only its
///   own inbox, so its child is confined to what that one writer can reach.
/// - A link is never a place: the child would refuse it anyway.
pub(crate) fn places(
    home: &Path,
    registry: &vilago_core::Humans,
) -> (Vec<Place>, Vec<(String, String)>) {
    let mut out = Vec::new();
    let mut problems = Vec::new();
    for i in &registry.instances {
        let key = i.key();
        if registry.is_envoy(&key) {
            continue;
        }
        let ws = crate::state::instance_dir(home, &key).join("workspace");
        if let Ok(expect) = reached(home, &ws) {
            out.push(Place {
                who: key.to_string(),
                folder: ws,
                skip: Vec::new(),
                expect,
            });
        }
    }
    let folders_in = |p: &Path| -> std::io::Result<Vec<(String, PathBuf)>> {
        let mut v: Vec<(String, PathBuf)> = std::fs::read_dir(p)?
            .flatten()
            .filter(|e| e.metadata().is_ok_and(|m| m.is_dir()))
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
            .collect();
        v.sort();
        Ok(v)
    };
    let rooms = match folders_in(&home.join("shared")) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => {
            problems.push((
                "the rooms".to_string(),
                format!("could not list the rooms: {e}"),
            ));
            return (out, problems);
        }
    };
    for (name, folder) in rooms {
        let Ok(expect) = reached(home, &folder) else {
            continue;
        };
        let inbox = folder.join("inbox");
        out.push(Place {
            who: format!("room {name}"),
            folder,
            skip: vec!["inbox".to_string()],
            expect,
        });
        // Reached without a link, or not listed at all: a member can make
        // `inbox` a link. One that is there but can't be opened is said.
        let inboxes = match reached(home, &inbox).and_then(|_| folders_in(&inbox)) {
            Ok(i) => i,
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    || matches!(e.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) =>
            {
                continue;
            }
            Err(e) => {
                problems.push((
                    format!("room {name} inboxes"),
                    format!("could not list room {name}'s inboxes: {e}"),
                ));
                continue;
            }
        };
        for (who, f) in inboxes {
            if let Ok(expect) = reached(home, &f) {
                out.push(Place {
                    who: format!("room {name} inbox {who}"),
                    folder: f,
                    skip: Vec::new(),
                    expect,
                });
            }
        }
    }
    (out, problems)
}

/// **Idle, for the cleanup**: the tool update's rule
/// ([`crate::toolupdate::idle`]), and the tool update not running either,
/// since its marker is the one thing that rule lets through.
pub(crate) fn idle(home: &Path) -> bool {
    crate::toolupdate::idle(home) && !tool_update_running(home, &crate::work::IN_FLIGHT.keys())
}

fn tool_update_running(home: &Path, in_flight: &[(PathBuf, String)]) -> bool {
    in_flight
        .iter()
        .any(|(h, a)| h == home && a == crate::toolupdate::MARKER)
}

/// **What the cleanup keeps per install** (#1661, step 6 in #1671), in the
/// install's registry where each was a static, each by the same key.
#[derive(Default)]
struct Nights {
    /// One night's cleanup per home at a time.
    running: vilago_core::held::Held<PathBuf>,
    /// **Nights that were due while the install was busy, before they started**
    /// (#1139's deferred minors, 7): said once their window is over.
    waiting: std::sync::Mutex<std::collections::BTreeMap<PathBuf, String>>,
    /// **Each home's night so far** (the final review, M6), so a night a turn
    /// stopped resumes at the next place, and a room late in the list is
    /// reached even on a busy night. In memory: a restart starts the night
    /// over, as every night did before.
    #[allow(clippy::type_complexity)]
    tonight: std::sync::Mutex<std::collections::BTreeMap<PathBuf, (String, Progress)>>,
}

fn nights(home: &Path) -> &'static Nights {
    vilago_core::install::Install::of(home).get::<Nights>()
}

/// **On the housekeeping tick**: start tonight's cleanup when it's due and
/// the install is idle. Returns at once; the cleanup runs on the blocking
/// pool.
pub(crate) fn on_tick(home: &Path, st: &crate::state::State) {
    let now = chrono::Utc::now();
    let Some((night, dry, ends)) = tonight(home, now, crate::toolupdate::up_since()) else {
        if let Some(line) = skipped(home, now) {
            println!("vilago: build cleanup: {line}");
        }
        return;
    };
    if finished_tonight(home, &night) {
        return;
    }
    if !idle(home) {
        waited(home, &night);
        return;
    }
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("vilago: build cleanup: cannot find this binary: {e}");
            return;
        }
    };
    let Some(running) = nights(home).running.claim(home.to_path_buf()) else {
        return;
    };
    started(home);
    let (places, problems) = places(home, &st.registry);
    // **agent-browser's downloads only in the container** (deploy's review
    // of #1144, I1): on a host, agent-browser runs its own Chrome.
    let browsers = std::env::var(vilago_browser::IN_CONTAINER).as_deref() == Ok("1");
    let home = home.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let _running = running;
        let child = |p: &Place, dry: bool| command(&exe, p, dry, browsers);
        let still_idle = || idle(&home);
        let in_time = || chrono::Utc::now() < ends;
        let mut so_far = progress_for(&home, &night);
        for (who, why) in problems {
            if so_far.failed.insert(who) {
                println!("vilago: build cleanup: {why}");
            }
        }
        run_night(
            &home,
            &night,
            dry,
            &places,
            &mut so_far,
            &child,
            &still_idle,
            &in_time,
        );
        keep(&home, &night, so_far);
    });
}

/// `night` was due, and the install was busy: kept unless it started.
fn waited(home: &Path, night: &str) {
    let started = nights(home)
        .tonight
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(home)
        .is_some_and(|(n, _)| n == night);
    if !started {
        nights(home)
            .waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(home.to_path_buf(), night.to_string());
    }
}

/// `home`'s night started: not one that was skipped.
fn started(home: &Path) {
    nights(home)
        .waiting
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(home);
}

/// **A night that never started, said once its window is over**, as the
/// tool update says its own: none when it ran or started.
fn skipped(home: &Path, now: chrono::DateTime<chrono::Utc>) -> Option<String> {
    use chrono::Timelike as _;
    let zone = vilago_core::parse_zone(vilago_core::toolupdates::WINDOW_ZONE).ok()?;
    let mut w = nights(home)
        .waiting
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let night = w.get(home)?.clone();
    let local = now.with_timezone(&zone);
    let today = local.date_naive().format("%Y-%m-%d").to_string();
    let over = today.as_str() > night.as_str()
        || (today == night && (local.hour(), local.minute()) >= vilago_core::cleanups::ENDS);
    if !over {
        return None;
    }
    w.remove(home);
    let ran = Cleanups::open(home)
        .and_then(|s| s.ran(&night))
        .unwrap_or(true);
    (!ran).then(|| format!("{night}: skipped tonight, not idle by 05:30"))
}

/// `home`'s progress for `night`, or a fresh one for a new night.
fn progress_for(home: &Path, night: &str) -> Progress {
    let mut m = nights(home)
        .tonight
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match m.remove(home) {
        Some((n, p)) if n == night => p,
        _ => Progress::default(),
    }
}

/// **Whether `home`'s `night` has finished in this process** (deploy's
/// review of #1144): its record may not have been written, and the next
/// tick mustn't run it again.
fn finished_tonight(home: &Path, night: &str) -> bool {
    nights(home)
        .tonight
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(home)
        .is_some_and(|(n, p)| n == night && p.finished)
}

/// Keep `home`'s progress for `night`, for the next tick that resumes it.
fn keep(home: &Path, night: &str, p: Progress) {
    nights(home)
        .tonight
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(home.to_path_buf(), (night.to_string(), p));
}

/// A record that can't be read was said, once.
static RECORD_UNREADABLE_SAID: AtomicBool = AtomicBool::new(false);

/// **Tonight's night, whether it's a dry run, and when it must stop**,
/// when the cleanup is due: read from the tool update's record and the
/// cleanup's own. A cleanup record that can't be read counts as run, so the
/// cleanup waits until it can be read rather than running every tick, and
/// that is said once (deploy's review of #1144).
fn tonight(
    home: &Path,
    now: chrono::DateTime<chrono::Utc>,
    up_since: chrono::DateTime<chrono::Utc>,
) -> Option<(String, bool, chrono::DateTime<chrono::Utc>)> {
    let zone = vilago_core::parse_zone(vilago_core::toolupdates::WINDOW_ZONE).ok()?;
    let store = match Cleanups::open(home) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("vilago: build cleanup: cannot open its record: {e:#}");
            return None;
        }
    };
    let updates = vilago_core::toolupdates::ToolUpdates::open(home).ok();
    let night = vilago_core::cleanups::due(
        now,
        zone,
        up_since,
        |n| updates.as_ref().is_some_and(|u| u.ran(n).unwrap_or(false)),
        |n| match store.ran(n) {
            Ok(ran) => ran,
            Err(e) => {
                if !RECORD_UNREADABLE_SAID.swap(true, Ordering::SeqCst) {
                    eprintln!(
                        "vilago: build cleanup: cannot read its record, so it waits until it can: {e:#}"
                    );
                }
                true
            }
        },
    )?;
    let ends = vilago_core::cleanups::ends_at(now, zone)?;
    Some((night, store.dry_tonight().unwrap_or(true), ends))
}

/// **The child for one place**: this binary's `clean-builds`, below the
/// harness (#842), with none of the harness's environment, ended if the
/// thread that started it ends (deploy's review of #1144): a harness that
/// crashes leaves no child deleting unwatched. `browsers` takes
/// agent-browser's downloads too, in the container only.
fn command(exe: &Path, p: &Place, dry: bool, browsers: bool) -> Command {
    let mut cmd = Command::new(exe);
    cmd.arg("clean-builds")
        .arg(&p.folder)
        .arg("--days")
        .arg(vilago_core::cleanups::UNTOUCHED_DAYS.to_string());
    if dry {
        cmd.arg("--dry-run");
    }
    if browsers {
        cmd.arg("--browsers");
    }
    for s in &p.skip {
        cmd.arg("--skip").arg(s);
    }
    cmd.arg("--expect")
        .arg(format!("{}:{}", p.expect.0, p.expect.1));
    cmd.env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    vilago_sandbox::below_the_harness(&mut cmd);
    unsafe {
        cmd.pre_exec(|| {
            // Async-signal-safe: one syscall.
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd
}

/// What one run of a night's cleanup did.
#[derive(Debug, Default)]
pub(crate) struct Report {
    /// Every line, as logged.
    pub(crate) lines: Vec<String>,
    /// Every place was looked at, and the night recorded.
    pub(crate) finished: bool,
}

/// **A night's progress so far** (the final review, M6), kept across the
/// runs that turns stop: the places already cleaned, which a resumed night
/// skips, and the night's totals.
#[derive(Debug, Default)]
pub(crate) struct Progress {
    pub(crate) cleaned: std::collections::BTreeSet<String>,
    /// Folders deleted, or that a dry run would delete, and their bytes.
    pub(crate) folders: usize,
    pub(crate) bytes: u64,
    /// Places whose child couldn't clean them, or couldn't list them whole
    /// (deploy's review of #1144), and the rooms if they couldn't be listed.
    pub(crate) failed: std::collections::BTreeSet<String>,
    /// The night has finished in this process.
    pub(crate) finished: bool,
}

impl Report {
    fn say(&mut self, line: String) {
        println!("vilago: build cleanup: {line}");
        self.lines.push(line);
    }

    /// One place's folders: said when there are any, and added to the
    /// night's totals when `total`.
    fn count(&mut self, so_far: &mut Progress, who: &str, dry: bool, said: &[Said], total: bool) {
        if said.is_empty() {
            return;
        }
        if total {
            let gone: Vec<&Said> = said.iter().filter(|s| dry || s.removed).collect();
            so_far.folders += gone.len();
            so_far.bytes += gone.iter().map(|s| s.bytes).sum::<u64>();
        }
        self.say(line_for(who, dry, said));
    }
}

/// How one place's child ended.
enum Outcome {
    /// It got to its end, and what it couldn't list, if anything.
    Done(Vec<Said>, Option<String>),
    /// It was stopped, and why: a turn started, or 05:30.
    Stopped(Vec<Said>, &'static str),
    /// It couldn't start, or ended with an error, and what it said.
    Failed(Vec<Said>, String),
}

/// **One night's cleanup**: each place not yet cleaned tonight
/// (`so_far`), in turn, checking `in_time` and `still_idle` before each and
/// while its child runs. Stops, unrecorded, the moment either fails; a
/// later tick before 05:30 resumes at the next place.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_night(
    home: &Path,
    night: &str,
    dry: bool,
    places: &[Place],
    so_far: &mut Progress,
    child: &dyn Fn(&Place, bool) -> Command,
    still_idle: &dyn Fn() -> bool,
    in_time: &dyn Fn() -> bool,
) -> Report {
    let mut r = Report::default();
    for p in places {
        if so_far.cleaned.contains(&p.who) {
            continue;
        }
        if let Some(why) = stop_why(still_idle, in_time) {
            r.say(format!("stopped for {night}: {why}"));
            return r;
        }
        match clean(p, dry, child, still_idle, in_time) {
            Outcome::Done(said, unlisted) => {
                r.count(so_far, &p.who, dry, &said, true);
                so_far.cleaned.insert(p.who.clone());
                if let Some(why) = unlisted {
                    so_far.failed.insert(p.who.clone());
                    r.say(format!("{}: {why}", p.who));
                }
            }
            Outcome::Stopped(said, why) => {
                // Walked again on resume, so a dry run's folders count then.
                r.count(so_far, &p.who, dry, &said, !dry);
                r.say(format!("stopped for {night} in {}: {why}", p.who));
                return r;
            }
            Outcome::Failed(said, why) => {
                r.count(so_far, &p.who, dry, &said, true);
                so_far.failed.insert(p.who.clone());
                so_far.cleaned.insert(p.who.clone());
                r.say(format!("{}: could not clean: {why}", p.who));
            }
        }
    }
    let recorded = Cleanups::open(home).and_then(|s| {
        s.record(Kind::Ran {
            night: night.to_string(),
            dry_run: dry,
            failed: so_far.failed.len() as u32,
        })
    });
    if let Err(e) = recorded {
        r.say(format!("could not record {night} as run: {e:#}"));
    }
    let (tag, verb) = if dry {
        (" (dry run)", "would free")
    } else {
        ("", "freed")
    };
    let failed = match so_far.failed.len() {
        0 => String::new(),
        1 => "; 1 place could not be cleaned".to_string(),
        n => format!("; {n} places could not be cleaned"),
    };
    r.say(format!(
        "{night}{tag}: {verb} {} in {}{failed}",
        size(so_far.bytes),
        folders(so_far.folders)
    ));
    so_far.finished = true;
    r.finished = true;
    r
}

/// Why the night must stop now, if it must.
fn stop_why(still_idle: &dyn Fn() -> bool, in_time: &dyn Fn() -> bool) -> Option<&'static str> {
    if !in_time() {
        Some("it is 05:30")
    } else if !still_idle() {
        Some("not idle")
    } else {
        None
    }
}

/// **One place's child**, run to its end, or ended the moment a turn
/// starts or it is 05:30 -- **with what it started** (E3 on #1539): through
/// the shared child runner, whose stop ends its whole process group, and
/// which ends what it left running when it exited, so nothing it forked
/// deletes on unwatched or holds its output open. Its output is read to
/// [`MAX_OUT`] and the rest drained, so it never blocks on a full pipe.
fn clean(
    p: &Place,
    dry: bool,
    child: &dyn Fn(&Place, bool) -> Command,
    still_idle: &dyn Fn() -> bool,
    in_time: &dyn Fn() -> bool,
) -> Outcome {
    // Asked every [`POLL`], as before, though the runner asks more often.
    let why = std::cell::Cell::new(None);
    let asked = std::cell::Cell::new(None::<std::time::Instant>);
    let stop = || {
        if asked.get().is_none_or(|t| t.elapsed() >= POLL) {
            asked.set(Some(std::time::Instant::now()));
            why.set(stop_why(still_idle, in_time));
        }
        why.get().is_some()
    };
    let ran = vilago_core::child::run_keeping_held(
        child(p, dry),
        None,
        None,
        vilago_core::child::Keep {
            head: MAX_OUT as usize,
            tail: 0,
            copy: None,
            marker: None,
        },
        |_| (),
        Some(vilago_core::child::Stopping {
            now: &stop,
            grace: POLL,
        }),
    );
    let ran = match ran {
        Ok(ran) => ran,
        Err(e) => return Outcome::Failed(Vec::new(), format!("it would not start: {e}")),
    };
    let (said, tally) = said_lines(&ran.stdout);
    if ran.stopped {
        return Outcome::Stopped(said, why.get().unwrap_or("not idle"));
    }
    if ran.status.success() {
        return Outcome::Done(said, unlisted(tally.as_ref()));
    }
    let first: String = String::from_utf8_lossy(&ran.stderr)
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(300)
        .collect();
    Outcome::Failed(said, format!("{}: {first:?}", ran.status))
}

/// The child's lines that parse: one [`Said`] each, and its [`Tally`], or
/// the first that says something wasn't listed.
fn said_lines(out: &[u8]) -> (Vec<Said>, Option<Tally>) {
    let mut said = Vec::new();
    let mut tally: Option<Tally> = None;
    for l in String::from_utf8_lossy(out).lines() {
        if let Ok(s) = serde_json::from_str::<Said>(l) {
            said.push(s);
        } else if let Ok(t) = serde_json::from_str::<Tally>(l) {
            if tally
                .as_ref()
                .is_none_or(|old| old.unlisted == 0 && !old.capped)
            {
                tally = Some(t);
            }
        }
    }
    (said, tally)
}

/// **What the child couldn't list**, in the log's words, if anything
/// (deploy's review of #1144): no tally at all means its list was cut
/// short, past what the harness reads.
fn unlisted(tally: Option<&Tally>) -> Option<String> {
    let Some(t) = tally else {
        return Some("could not list it all: its list was cut short".to_string());
    };
    let mut why = Vec::new();
    if t.unlisted > 0 {
        why.push(format!("could not list {}", folders(t.unlisted)));
    }
    if t.capped {
        why.push(format!(
            "stopped at {}",
            folders(crate::cleanup_child::MAX_FOLDERS)
        ));
    }
    (!why.is_empty()).then(|| why.join("; "))
}

/// **A folder as the log names it** (deploy's review of #1144): its last
/// name, quoted, since an agent chose it, and a short hash of its path, to
/// tell two apart and match one night's line to the next. Never the path,
/// which can carry a person's own words.
fn named(folder: &str) -> String {
    use sha2::{Digest as _, Sha256};
    let mut last: String = Path::new(folder)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some((cut, _)) = last.char_indices().nth(NAME_SHOWN) {
        last.truncate(cut);
        last.push('…');
    }
    let hash: String = Sha256::digest(folder.as_bytes())
        .iter()
        .take(4)
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{last:?} #{hash}")
}

/// **One place's line**: what went, or would go, and what couldn't, each
/// folder [`named`]: its last name quoted, since an agent chose it and a
/// newline in it mustn't start a log line of its own.
fn line_for(who: &str, dry: bool, said: &[Said]) -> String {
    let (gone, kept): (Vec<&Said>, Vec<&Said>) = said.iter().partition(|s| dry || s.removed);
    let verb = if dry { "would free" } else { "freed" };
    let bytes = gone.iter().map(|s| s.bytes).sum();
    let mut line = format!("{who}: {verb} {} in {}", size(bytes), folders(gone.len()));
    if !gone.is_empty() {
        let named: Vec<String> = gone
            .iter()
            .take(NAMED)
            .map(|s| format!("{} ({})", named(&s.folder), size(s.bytes)))
            .collect();
        line += &format!(": {}", named.join(", "));
        if gone.len() > NAMED {
            line += &format!(", and {} more", gone.len() - NAMED);
        }
    }
    if !kept.is_empty() {
        let why: Vec<String> = kept
            .iter()
            .take(NAMED)
            .map(|s| {
                format!(
                    "{} ({:?})",
                    named(&s.folder),
                    s.error.as_deref().unwrap_or("not removed")
                )
            })
            .collect();
        line += &format!(
            "; could not delete {}: {}",
            folders(kept.len()),
            why.join(", ")
        );
    }
    line
}

fn folders(n: usize) -> String {
    format!("{n} folder{}", if n == 1 { "" } else { "s" })
}

/// Bytes in powers of ten.
fn size(b: u64) -> String {
    if b >= 1_000_000_000 {
        format!("{:.1} GB", b as f64 / 1e9)
    } else if b >= 1_000_000 {
        format!("{:.0} MB", b as f64 / 1e6)
    } else {
        format!("{} KB", b.div_ceil(1000))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup_child::Said;
    use std::time::Instant;

    const NIGHT: &str = "2026-10-21";

    fn always() -> bool {
        true
    }

    fn scratch(tag: &str) -> (PathBuf, PathBuf) {
        let d = vilago_core::test_support::scratch(&format!("vilago-cleanup-{tag}"));
        let home = d.join("home");
        std::fs::create_dir_all(&home).unwrap();
        (d, home)
    }

    /// A stand-in for `vilago clean-builds` that keeps state in `d`. It logs
    /// each call, prints `out-<folder name>`, then a tally of nothing
    /// unlisted unless `notally-<name>` exists. It fails when `fail-<name>`
    /// exists, runs on for 30 s when `slow-<name>` does, and prints 3 MB when
    /// `loud-<name>` does. With `fork-<name>` it first leaves a helper
    /// running for 30 s, holding its output, whose pid is in `forked-<name>`:
    /// renamed into place once written, so a file there is never half one.
    fn fake_child(d: &Path) -> PathBuf {
        let script = d.join("clean-builds");
        let body = r#"#!/bin/sh
echo "$*" >> "DIR/calls.log"
name=$(basename "$1")
if [ -f "DIR/fail-$name" ]; then echo "cannot confine to $1" >&2; exit 1; fi
cat "DIR/out-$name" 2>/dev/null
if [ -f "DIR/fork-$name" ]; then sleep 30 & echo $! > "DIR/forked-$name.part" && mv "DIR/forked-$name.part" "DIR/forked-$name"; fi
if [ -f "DIR/loud-$name" ]; then head -c 3000000 /dev/zero | tr '\0' 'x'; echo; fi
if [ -f "DIR/slow-$name" ]; then exec sleep 30; fi
[ -f "DIR/notally-$name" ] || echo '{"unlisted":0,"capped":false}'
exit 0
"#
        .replace("DIR", &d.display().to_string());
        vilago_core::test_support::write_script(&script, &body).unwrap();
        script
    }

    fn child_of(script: &Path) -> impl Fn(&Place, bool) -> Command + '_ {
        move |p, dry| {
            let mut c = Command::new(script);
            c.arg(&p.folder);
            if dry {
                c.arg("--dry-run");
            }
            c.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            c
        }
    }

    fn said(folder: &str, bytes: u64, removed: bool) -> String {
        let s = Said {
            folder: folder.into(),
            bytes,
            removed,
            error: None,
        };
        serde_json::to_string(&s).unwrap() + "\n"
    }

    fn calls(d: &Path) -> Vec<String> {
        std::fs::read_to_string(d.join("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn records(home: &Path) -> Vec<Kind> {
        Cleanups::open(home)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .map(|e| e.kind)
            .collect()
    }

    fn two_places(d: &Path) -> Vec<Place> {
        vec![
            Place {
                who: "j/a1".into(),
                folder: d.join("a1"),
                skip: Vec::new(),
                expect: (0, 0),
            },
            Place {
                who: "room r1".into(),
                folder: d.join("r1"),
                skip: Vec::new(),
                expect: (0, 0),
            },
        ]
    }

    #[test]
    fn each_place_is_cleaned_and_the_night_recorded() {
        let (d, home) = scratch("each");
        let script = fake_child(&d);
        std::fs::write(d.join("out-a1"), said("p/target", 8_200_000, true)).unwrap();
        std::fs::write(d.join("out-r1"), said("src/x/target", 3_000_000_000, true)).unwrap();
        let r = run_night(
            &home,
            NIGHT,
            false,
            &two_places(&d),
            &mut Progress::default(),
            &child_of(&script),
            &always,
            &always,
        );
        assert!(r.finished, "{:?}", r.lines);
        assert_eq!(calls(&d).len(), 2);
        assert!(!calls(&d).iter().any(|c| c.contains("--dry-run")));
        let a1 = r.lines.iter().find(|l| l.starts_with("j/a1:")).unwrap();
        assert!(
            a1.starts_with("j/a1: freed 8 MB in 1 folder: \"target\" #") && a1.ends_with(" (8 MB)"),
            "{a1}"
        );
        assert!(
            !r.lines
                .iter()
                .any(|l| l.contains("p/target") || l.contains("src/x/target")),
            "a path can carry a person's own words: {:?}",
            r.lines
        );
        assert!(
            r.lines
                .iter()
                .any(|l| l.starts_with("room r1: freed 3.0 GB")),
            "{:?}",
            r.lines
        );
        assert_eq!(
            r.lines.last().unwrap(),
            "2026-10-21: freed 3.0 GB in 2 folders"
        );
        assert_eq!(
            records(&home),
            [Kind::Ran {
                night: NIGHT.into(),
                dry_run: false,
                failed: 0
            }]
        );
    }

    #[test]
    fn a_dry_run_passes_the_flag_and_says_would_free() {
        let (d, home) = scratch("dry");
        let script = fake_child(&d);
        std::fs::write(d.join("out-a1"), said("p/target", 8_200_000, false)).unwrap();
        let r = run_night(
            &home,
            NIGHT,
            true,
            &two_places(&d),
            &mut Progress::default(),
            &child_of(&script),
            &always,
            &always,
        );
        assert!(r.finished);
        assert!(
            calls(&d).iter().all(|c| c.ends_with("--dry-run")),
            "{:?}",
            calls(&d)
        );
        assert!(
            r.lines
                .iter()
                .any(|l| l.starts_with("j/a1: would free 8 MB")),
            "{:?}",
            r.lines
        );
        assert_eq!(
            r.lines.last().unwrap(),
            "2026-10-21 (dry run): would free 8 MB in 1 folder"
        );
        assert_eq!(
            records(&home),
            [Kind::Ran {
                night: NIGHT.into(),
                dry_run: true,
                failed: 0
            }]
        );
    }

    /// **A turn that starts stops the night**, unrecorded, so a later idle
    /// tick before 05:30 starts it again. Whether it lands between places
    /// or during the first child, the room's child never starts.
    #[test]
    fn a_busy_install_stops_before_the_next_place_and_records_nothing() {
        let (d, home) = scratch("busy");
        let script = fake_child(&d);
        let idle_until_one_ran = || calls(&d).is_empty();
        let r = run_night(
            &home,
            NIGHT,
            false,
            &two_places(&d),
            &mut Progress::default(),
            &child_of(&script),
            &idle_until_one_ran,
            &always,
        );
        assert!(!r.finished);
        assert_eq!(calls(&d).len(), 1, "{:?}", calls(&d));
        assert!(
            r.lines
                .iter()
                .any(|l| l.starts_with("stopped for 2026-10-21")),
            "{:?}",
            r.lines
        );
        assert!(records(&home).is_empty());
    }

    /// **A turn that starts while a child runs kills it** within a poll.
    #[test]
    fn a_turn_that_starts_while_a_child_runs_stops_it() {
        let (d, home) = scratch("turn");
        let script = fake_child(&d);
        std::fs::write(d.join("slow-a1"), b"").unwrap();
        let started = Instant::now();
        let idle_until_one_ran = || calls(&d).is_empty();
        let r = run_night(
            &home,
            NIGHT,
            false,
            &two_places(&d),
            &mut Progress::default(),
            &child_of(&script),
            &idle_until_one_ran,
            &always,
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "not stopped: {:?}",
            started.elapsed()
        );
        assert!(!r.finished);
        assert_eq!(calls(&d).len(), 1);
        assert!(
            r.lines
                .contains(&"stopped for 2026-10-21 in j/a1: not idle".to_string()),
            "{:?}",
            r.lines
        );
        assert!(records(&home).is_empty());
    }

    #[test]
    fn half_past_five_stops_a_running_child_too() {
        let (d, home) = scratch("late");
        let script = fake_child(&d);
        std::fs::write(d.join("slow-a1"), b"").unwrap();
        let started = Instant::now();
        let in_time_until_one_ran = || calls(&d).is_empty();
        let r = run_night(
            &home,
            NIGHT,
            false,
            &two_places(&d),
            &mut Progress::default(),
            &child_of(&script),
            &always,
            &in_time_until_one_ran,
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "not stopped: {:?}",
            started.elapsed()
        );
        assert!(
            r.lines
                .contains(&"stopped for 2026-10-21 in j/a1: it is 05:30".to_string()),
            "{:?}",
            r.lines
        );
        assert!(records(&home).is_empty());
    }

    #[test]
    fn a_child_that_fails_is_said_and_the_night_goes_on() {
        let (d, home) = scratch("fail");
        let script = fake_child(&d);
        std::fs::write(d.join("fail-a1"), b"").unwrap();
        std::fs::write(d.join("out-r1"), said("t/target", 2_000_000, true)).unwrap();
        let r = run_night(
            &home,
            NIGHT,
            false,
            &two_places(&d),
            &mut Progress::default(),
            &child_of(&script),
            &always,
            &always,
        );
        assert!(r.finished);
        let a1 = r.lines.iter().find(|l| l.starts_with("j/a1:")).unwrap();
        assert!(
            a1.starts_with("j/a1: could not clean: exit status: 1")
                && a1.contains("cannot confine"),
            "{a1}"
        );
        assert!(
            r.lines.iter().any(|l| l.starts_with("room r1: freed 2 MB")),
            "{:?}",
            r.lines
        );
        assert_eq!(
            r.lines.last().unwrap(),
            "2026-10-21: freed 2 MB in 1 folder; 1 place could not be cleaned"
        );
        assert_eq!(
            records(&home),
            [Kind::Ran {
                night: NIGHT.into(),
                dry_run: false,
                failed: 1
            }]
        );
    }

    /// **An agent names its folders**, so a name is quoted: a newline in it
    /// can't start a log line of its own.
    #[test]
    fn a_folders_name_is_quoted_in_the_log() {
        let (d, home) = scratch("quoted");
        let script = fake_child(&d);
        std::fs::write(d.join("out-a1"), said("evil\nvilago: forged", 1000, true)).unwrap();
        let r = run_night(
            &home,
            NIGHT,
            false,
            &two_places(&d),
            &mut Progress::default(),
            &child_of(&script),
            &always,
            &always,
        );
        let l = r.lines.iter().find(|l| l.starts_with("j/a1:")).unwrap();
        assert!(
            !l.contains('\n') && l.contains("\"evil\\nvilago: forged\""),
            "{l}"
        );
    }

    /// **A planted long name makes no long line** (#1139's deferred minors,
    /// 3): a folder's last name is cut to [`NAME_SHOWN`] characters.
    #[test]
    fn a_planted_long_name_makes_no_long_line() {
        let s = Said {
            folder: format!("ws/{}", "n".repeat(4096)),
            bytes: 1000,
            removed: true,
            error: None,
        };
        let l = line_for("j/a1", false, &[s]);
        assert!(l.len() < 200, "{} bytes: {l}", l.len());
        assert!(l.contains('…'), "{l}");
    }

    /// A UTC instant for a wall-clock time in the tool update's zone.
    fn at_la(d: u32, h: u32, m: u32) -> chrono::DateTime<chrono::Utc> {
        use chrono::TimeZone as _;
        vilago_core::parse_zone(vilago_core::toolupdates::WINDOW_ZONE)
            .unwrap()
            .with_ymd_and_hms(2026, 10, d, h, m, 0)
            .single()
            .unwrap()
            .with_timezone(&chrono::Utc)
    }

    /// **A night busy until 05:30 is said skipped, once** (#1139's deferred
    /// minors, 7), as the tool update says its own; not one that ran, nor
    /// one that started.
    #[test]
    fn a_night_busy_until_half_past_five_is_said_skipped_once() {
        let (_, home) = scratch("skipped");
        waited(&home, NIGHT);
        assert_eq!(skipped(&home, at_la(21, 5, 29)), None, "not over yet");
        assert_eq!(
            skipped(&home, at_la(21, 5, 30)).as_deref(),
            Some("2026-10-21: skipped tonight, not idle by 05:30")
        );
        assert_eq!(skipped(&home, at_la(21, 5, 31)), None, "said once");
        waited(&home, "2026-10-22");
        Cleanups::open(&home)
            .unwrap()
            .record(Kind::Ran {
                night: "2026-10-22".into(),
                dry_run: true,
                failed: 0,
            })
            .unwrap();
        assert_eq!(skipped(&home, at_la(22, 6, 0)), None, "it ran");
        keep(&home, "2026-10-23", Progress::default());
        waited(&home, "2026-10-23");
        assert_eq!(skipped(&home, at_la(23, 6, 0)), None, "it started");
    }

    /// **The child's command clears the harness's environment and dies with
    /// the thread that started it** (#1139's deferred minors, 8): the glue,
    /// against a real process. A stand-in for this binary writes what it was
    /// given, then waits.
    #[test]
    fn the_childs_command_clears_the_environment_and_dies_with_its_thread() {
        use std::os::unix::process::ExitStatusExt as _;
        let (d, _) = scratch("glue");
        let exe = vilago_core::test_support::short_scratch().join("stand-in");
        vilago_core::test_support::write_script(
            &exe,
            "#!/bin/sh\n/usr/bin/env > \"$2/env\"\nprintf '%s\\n' \"$@\" > \"$2/args\"\nexec /bin/sleep 30\n",
        )
        .unwrap();
        let p = Place {
            who: "j/a1".into(),
            folder: d.clone(),
            skip: vec!["keep".into()],
            expect: (1, 2),
        };
        let at = d.join("args");
        let mut child = std::thread::spawn(move || {
            let c = command(&exe, &p, true, false).spawn().unwrap();
            let deadline = Instant::now() + Duration::from_secs(20);
            while !at.exists() {
                assert!(Instant::now() < deadline, "the stand-in never ran");
                std::thread::sleep(Duration::from_millis(20));
            }
            c
        })
        .join()
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let status = loop {
            if let Some(s) = child.try_wait().unwrap() {
                break s;
            }
            assert!(Instant::now() < deadline, "the child outlived its thread");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        let env = std::fs::read_to_string(d.join("env")).unwrap();
        for v in ["HOME=", "PATH=", "VILAGO"] {
            assert!(!env.lines().any(|l| l.starts_with(v)), "{v}: {env}");
        }
        let args = std::fs::read_to_string(d.join("args")).unwrap();
        let folder = d.display().to_string();
        assert_eq!(
            args.lines().collect::<Vec<_>>(),
            [
                "clean-builds",
                folder.as_str(),
                "--days",
                "7",
                "--dry-run",
                "--skip",
                "keep",
                "--expect",
                "1:2"
            ]
        );
    }

    /// **The test binary, started by this name, is the real `vilago
    /// clean-builds`** (#1139's deferred minors, 8). `CARGO_BIN_EXE_vilago`
    /// is set only for integration tests, and `command()` is private to this
    /// binary, so a unit test can't be handed the shipped `vilago`. The test
    /// binary holds the same child code, and the loader runs this before
    /// `main`, in every run of it: it returns at once unless the binary was
    /// started by this name with `clean-builds` first, as `command()` starts
    /// `vilago`. Then it does what `main` does for that word.
    const AS_CLEAN_BUILDS: &str = "vilago-test-clean-builds";

    #[used]
    #[link_section = ".init_array"]
    static RUN_AS_CLEAN_BUILDS: extern "C" fn(
        libc::c_int,
        *const *const libc::c_char,
        *const *const libc::c_char,
    ) = run_as_clean_builds;

    extern "C" fn run_as_clean_builds(
        argc: libc::c_int,
        argv: *const *const libc::c_char,
        _envp: *const *const libc::c_char,
    ) {
        if argc < 1 || argv.is_null() {
            return;
        }
        // SAFETY: glibc passes `init_array` functions the process's own argv:
        // `argc` valid, NUL-terminated strings.
        let args: Vec<String> = (0..argc as usize)
            .map(|i| unsafe { std::ffi::CStr::from_ptr(*argv.add(i)) })
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        let name = Path::new(&args[0]).file_name().and_then(|n| n.to_str());
        if name != Some(AS_CLEAN_BUILDS) {
            return;
        }
        if args.get(1).map(String::as_str) != Some("clean-builds") {
            eprintln!("{AS_CLEAN_BUILDS}: `clean-builds` isn't its first argument");
            std::process::exit(2);
        }
        std::process::exit(crate::cleanup_child::main(&args[2..]));
    }

    /// **The real child, started by `command()`, has no environment and dies
    /// with its thread** (#1139's deferred minors, 8): the test above runs
    /// the glue against a shell stand-in; this runs it against `vilago
    /// clean-builds` itself ([`AS_CLEAN_BUILDS`]). An empty environment the
    /// child can't live without, or a confined child that no longer dies
    /// with its parent, fails here and not there.
    ///
    /// The child is held by its own output: a dry run that says more than a
    /// pipe holds, with nobody reading, stops in `write` until the thread
    /// that started it ends and its parent-death signal kills it. Its
    /// environment is read from `/proc` while it is held, and a child given
    /// one is read first, so an empty answer means an empty environment. The
    /// child is read after it has said something, so after its exec is done.
    #[test]
    fn the_real_child_has_an_empty_environment_and_dies_with_its_thread() {
        use std::io::Read as _;
        use std::os::fd::AsRawFd as _;
        use std::os::unix::fs::{symlink, MetadataExt as _};
        use std::os::unix::process::ExitStatusExt as _;
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        const FOLDERS: usize = 600;
        let (d, _) = scratch("real-child");
        // The positive control: a child's environment is read as it was given.
        let mut control = Command::new("/bin/sleep")
            .arg("30")
            .env_clear()
            .env("A_MARK", "1")
            .spawn()
            .unwrap();
        // Read once it has started: a spawn returns as its exec begins, and
        // until the exec has set the process up its environment reads empty.
        let until = Instant::now() + Duration::from_secs(5);
        let marked = loop {
            let got = std::fs::read(format!("/proc/{}/environ", control.id()));
            let starting = matches!(&got, Ok(v) if v.is_empty());
            if !starting || Instant::now() >= until {
                break got;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let _ = control.kill();
        let _ = control.wait();
        assert_eq!(marked.unwrap(), b"A_MARK=1\0", "the control's environment");
        // 600 old build folders, each said in about 250 bytes: over the 64 KiB
        // a pipe holds.
        let work = d.join("work");
        let old = std::time::SystemTime::now() - Duration::from_secs(30 * 86_400);
        for i in 0..FOLDERS {
            let f = work.join(format!("build-{i:03}-{}", "x".repeat(200)));
            std::fs::create_dir_all(&f).unwrap();
            let tag = f.join("CACHEDIR.TAG");
            std::fs::write(&tag, "Signature: 8a477f597d28d172789f06886806bc55\n").unwrap();
            for p in [&tag, &f] {
                std::fs::File::open(p).unwrap().set_modified(old).unwrap();
            }
        }
        let exe = d.join(AS_CLEAN_BUILDS);
        symlink(std::env::current_exe().unwrap(), &exe).unwrap();
        let m = std::fs::metadata(&work).unwrap();
        let place = Place {
            who: "j/a1".into(),
            folder: work.clone(),
            skip: vec![],
            expect: (m.dev(), m.ino()),
        };
        let started = exe.clone();
        let (mut child, environ, cmdline) = std::thread::spawn(move || {
            let mut c = command(&started, &place, true, false).spawn().unwrap();
            let mut said = libc::pollfd {
                fd: c.stdout.as_ref().unwrap().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one `pollfd`, on the child's open stdout pipe.
            let ready = unsafe { libc::poll(&mut said, 1, 20_000) };
            assert_eq!(ready, 1, "the child said nothing within 20 s");
            assert!(
                said.revents & libc::POLLIN != 0,
                "the child ended without saying anything: {:?}",
                c.try_wait()
            );
            assert!(
                c.try_wait().unwrap().is_none(),
                "the child ended: it said no more than a pipe holds"
            );
            let of = |what: &str| std::fs::read(format!("/proc/{}/{what}", c.id())).unwrap();
            let (environ, cmdline) = (of("environ"), of("cmdline"));
            (c, environ, cmdline)
        })
        .join()
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let status = loop {
            if let Some(s) = child.try_wait().unwrap() {
                break s;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("the child outlived its thread");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        assert!(
            environ.is_empty(),
            "the child was given an environment, naming {:?}",
            environ
                .split(|b| *b == 0)
                .filter(|v| !v.is_empty())
                .map(|v| String::from_utf8_lossy(v.split(|b| *b == b'=').next().unwrap_or(v)))
                .collect::<Vec<_>>()
        );
        let args = format!("{}\0clean-builds\0{}\0", exe.display(), work.display());
        assert!(cmdline.starts_with(args.as_bytes()), "{cmdline:?}");
        // What it said before it was killed is the real child's dry run.
        let mut said = Vec::new();
        child.stdout.take().unwrap().read_to_end(&mut said).unwrap();
        let said = String::from_utf8_lossy(&said);
        let first = said.lines().next().unwrap_or_default();
        let one: Said = serde_json::from_str(first)
            .unwrap_or_else(|e| panic!("its first line isn't a Said: {e}: {first:?}"));
        assert!(!one.removed && one.folder.contains("build-"), "{first}");
        assert_eq!(std::fs::read_dir(&work).unwrap().count(), FOLDERS);
    }

    /// Whether the process whose pid is in `pidfile` has gone, within 5 s.
    fn gone(pidfile: &Path) -> bool {
        let pid: u32 = std::fs::read_to_string(pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let alive = || {
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|st| {
                st.rsplit(')')
                    .next()
                    .is_some_and(|r| !r.trim_start().starts_with('Z'))
            })
        };
        let until = Instant::now() + Duration::from_secs(5);
        while alive() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        !alive()
    }

    /// **What a child leaves running is ended with it** (E3 on #1539): a
    /// helper it forked held its output, and the night waited on it.
    #[test]
    fn a_child_that_leaves_a_helper_running_does_not_hold_the_night() {
        let (d, home) = scratch("forked");
        let script = fake_child(&d);
        std::fs::write(d.join("fork-a1"), b"").unwrap();
        let started = Instant::now();
        let r = run_night(
            &home,
            NIGHT,
            false,
            &two_places(&d),
            &mut Progress::default(),
            &child_of(&script),
            &always,
            &always,
        );
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        assert!(r.finished, "{:?}", r.lines);
        assert!(gone(&d.join("forked-a1")), "its helper outlived it");
    }

    /// **A stopped child is ended with everything it started** (E3 on
    /// #1539): only its leader was killed, and its helper ran on.
    #[test]
    fn a_stopped_child_is_ended_with_what_it_started() {
        let (d, home) = scratch("forked-stopped");
        let script = fake_child(&d);
        std::fs::write(d.join("fork-a1"), b"").unwrap();
        std::fs::write(d.join("slow-a1"), b"").unwrap();
        let started = Instant::now();
        // **Busy once its helper runs, not once it was called** (j2, #1651's
        // gate: `NotFound`). The child logs its call first and forks after,
        // so under load the stop came between the two: the helper never
        // started, its pid was never written, and there was nothing to test.
        let idle_until_its_helper_ran = || !d.join("forked-a1").exists();
        let r = run_night(
            &home,
            NIGHT,
            false,
            &two_places(&d),
            &mut Progress::default(),
            &child_of(&script),
            &idle_until_its_helper_ran,
            &always,
        );
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        assert!(
            r.lines
                .contains(&"stopped for 2026-10-21 in j/a1: not idle".to_string()),
            "{:?}",
            r.lines
        );
        assert!(gone(&d.join("forked-a1")), "its helper outlived it");
    }

    /// **A child that says too much doesn't block**: the harness reads 1 MiB
    /// and drains the rest.
    #[test]
    fn a_child_that_says_too_much_does_not_block() {
        let (d, home) = scratch("loud");
        let script = fake_child(&d);
        std::fs::write(d.join("loud-a1"), b"").unwrap();
        let started = Instant::now();
        let r = run_night(
            &home,
            NIGHT,
            false,
            &two_places(&d),
            &mut Progress::default(),
            &child_of(&script),
            &always,
            &always,
        );
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
        assert!(r.finished, "{:?}", r.lines);
    }

    #[test]
    fn places_are_agents_workspaces_then_rooms_and_never_an_envoy_or_a_link() {
        let (d, home) = scratch("places");
        let mut reg = vilago_core::Humans::default();
        let j = reg.add_human("j", "J", "j@example.org");
        for (n, a) in ["a1", "nows", "env", "lnk"].iter().enumerate() {
            reg.add_instance(&j, a, n as u32 + 1, &format!("{a}@example.org"));
        }
        let env = reg.instances[2].key();
        reg.set_instance_kind(&env, vilago_core::AgentKind::Envoy);
        for a in ["a1", "env"] {
            std::fs::create_dir_all(home.join("h/j").join(a).join("workspace")).unwrap();
        }
        std::fs::create_dir_all(d.join("elsewhere")).unwrap();
        std::fs::create_dir_all(home.join("h/j/lnk")).unwrap();
        std::os::unix::fs::symlink(d.join("elsewhere"), home.join("h/j/lnk/workspace")).unwrap();
        std::fs::create_dir_all(home.join("shared/room-b")).unwrap();
        std::fs::create_dir_all(home.join("shared/room-a/inbox/yuki-x")).unwrap();
        std::fs::create_dir_all(home.join("shared/room-a/inbox/yuki-y")).unwrap();
        std::fs::write(home.join("shared/room-a/inbox/a-file"), b"").unwrap();
        std::os::unix::fs::symlink(d.join("elsewhere"), home.join("shared/room-a/inbox/yuki-z"))
            .unwrap();
        std::os::unix::fs::symlink(d.join("elsewhere"), home.join("shared/room-b/inbox")).unwrap();
        std::fs::write(home.join("shared/a-file"), b"").unwrap();
        std::os::unix::fs::symlink(d.join("elsewhere"), home.join("shared/room-link")).unwrap();
        let (found, problems) = places(&home, &reg);
        assert!(problems.is_empty(), "{problems:?}");
        // **Each as the filesystem knows it** (deploy's re-check of #1144,
        // N1): its child refuses any other folder.
        for p in &found {
            use std::os::unix::fs::MetadataExt as _;
            let m = std::fs::symlink_metadata(&p.folder).unwrap();
            assert_eq!(p.expect, (m.dev(), m.ino()), "{}", p.who);
        }
        let got: Vec<(String, PathBuf, Vec<String>)> = found
            .into_iter()
            .map(|p| (p.who, p.folder, p.skip))
            .collect();
        let inbox = vec!["inbox".to_string()];
        assert_eq!(
            got,
            [
                ("j/a1".to_string(), home.join("h/j/a1/workspace"), vec![]),
                (
                    "room room-a".to_string(),
                    home.join("shared/room-a"),
                    inbox.clone()
                ),
                (
                    "room room-a inbox yuki-x".to_string(),
                    home.join("shared/room-a/inbox/yuki-x"),
                    vec![]
                ),
                (
                    "room room-a inbox yuki-y".to_string(),
                    home.join("shared/room-a/inbox/yuki-y"),
                    vec![]
                ),
                ("room room-b".to_string(), home.join("shared/room-b"), inbox),
            ]
        );
    }

    #[test]
    fn the_tool_updates_own_run_is_not_idle_for_the_cleanup() {
        let home = PathBuf::from("/h");
        let marker = crate::toolupdate::MARKER.to_string();
        assert!(tool_update_running(
            &home,
            &[(home.clone(), marker.clone())]
        ));
        assert!(!tool_update_running(
            &home,
            &[(PathBuf::from("/other"), marker)]
        ));
        assert!(!tool_update_running(&home, &[]));
    }

    #[test]
    fn the_child_is_this_binarys_clean_builds_for_seven_days() {
        let room = Place {
            who: "room r".into(),
            folder: PathBuf::from("/h/shared/r"),
            skip: vec!["inbox".into()],
            expect: (5, 7),
        };
        let args = |c: &Command| -> Vec<String> {
            c.get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        };
        let c = command(Path::new("/usr/local/bin/vilago"), &room, true, true);
        assert_eq!(
            args(&c),
            [
                "clean-builds",
                "/h/shared/r",
                "--days",
                "7",
                "--dry-run",
                "--browsers",
                "--skip",
                "inbox",
                "--expect",
                "5:7"
            ]
        );
        let on_a_host = command(Path::new("/usr/local/bin/vilago"), &room, false, false);
        assert_eq!(
            args(&on_a_host),
            [
                "clean-builds",
                "/h/shared/r",
                "--days",
                "7",
                "--skip",
                "inbox",
                "--expect",
                "5:7"
            ]
        );
        assert_eq!(c.get_program(), "/usr/local/bin/vilago");
    }

    #[test]
    fn sizes_read_in_powers_of_ten() {
        assert_eq!(size(0), "0 KB");
        assert_eq!(size(950), "1 KB");
        assert_eq!(size(8_200_000), "8 MB");
        assert_eq!(size(3_008_200_000), "3.0 GB");
    }

    /// **Tonight, from both records**: the tool update's says whether its
    /// night ran, and the cleanup's whether this one did and whether it's
    /// the first.
    #[test]
    fn tonight_reads_the_tool_updates_record_and_its_own() {
        use chrono::TimeZone as _;
        let (_, home) = scratch("tonight");
        let zone = vilago_core::parse_zone(vilago_core::toolupdates::WINDOW_ZONE).unwrap();
        let at = |d: u32, h: u32, m: u32| {
            zone.with_ymd_and_hms(2026, 10, d, h, m, 0)
                .single()
                .unwrap()
                .with_timezone(&chrono::Utc)
        };
        let up = at(20, 21, 0);
        assert_eq!(
            tonight(&home, at(21, 3, 40), up),
            None,
            "the update hasn't run"
        );
        vilago_core::toolupdates::ToolUpdates::open(&home)
            .unwrap()
            .record(vilago_core::toolupdates::Kind::Ran {
                night: "2026-10-21".into(),
            })
            .unwrap();
        assert_eq!(
            tonight(&home, at(21, 3, 40), up),
            Some(("2026-10-21".to_string(), true, at(21, 5, 30))),
            "after the update; the first night is dry"
        );
        Cleanups::open(&home)
            .unwrap()
            .record(Kind::Ran {
                night: "2026-10-21".into(),
                dry_run: true,
                failed: 0,
            })
            .unwrap();
        assert_eq!(tonight(&home, at(21, 3, 41), up), None, "once a night");
        assert_eq!(
            tonight(&home, at(22, 4, 30), up),
            Some(("2026-10-22".to_string(), false, at(22, 5, 30))),
            "the next night, from 04:30 without the update, deletes"
        );
    }

    /// **A stopped night resumes at the next place** (the final review, M6):
    /// a place already cleaned tonight isn't walked again, and the night's
    /// totals and failures carry over into its line and its record.
    #[test]
    fn a_stopped_night_resumes_at_the_next_place() {
        let (d, home) = scratch("resume");
        let script = fake_child(&d);
        std::fs::write(d.join("out-r1"), said("t/target", 2_000_000, true)).unwrap();
        let mut so_far = Progress {
            folders: 1,
            bytes: 1_000_000,
            ..Progress::default()
        };
        so_far.cleaned.insert("j/a1".to_string());
        so_far.failed.insert("j/a1".to_string());
        let r = run_night(
            &home,
            NIGHT,
            true,
            &two_places(&d),
            &mut so_far,
            &child_of(&script),
            &always,
            &always,
        );
        assert!(r.finished, "{:?}", r.lines);
        assert_eq!(calls(&d).len(), 1, "only the room: {:?}", calls(&d));
        assert_eq!(
            r.lines.last().unwrap(),
            "2026-10-21 (dry run): would free 3 MB in 2 folders; 1 place could not be cleaned"
        );
        assert_eq!(
            records(&home),
            [Kind::Ran {
                night: NIGHT.into(),
                dry_run: true,
                failed: 1
            }]
        );
        assert!(so_far.cleaned.contains("room r1"));
    }

    #[test]
    fn a_night_resumes_where_it_was_and_a_new_night_starts_over() {
        let (_, home) = scratch("progress");
        let mut p = Progress::default();
        p.cleaned.insert("j/a1".to_string());
        keep(&home, NIGHT, p);
        let back = progress_for(&home, NIGHT);
        assert!(back.cleaned.contains("j/a1"), "the same night resumes");
        keep(&home, NIGHT, back);
        assert!(
            progress_for(&home, "2026-10-22").cleaned.is_empty(),
            "a new night starts over"
        );
    }

    /// **A place the child couldn't list whole isn't counted as cleaned**
    /// (deploy's review of #1144): a folder it couldn't read, the cap, or a
    /// list cut short may hide build folders, so that night isn't the full
    /// dry run.
    #[test]
    fn a_place_not_listed_whole_is_said_and_keeps_the_dry_run() {
        let (d, home) = scratch("unlisted");
        let script = fake_child(&d);
        std::fs::write(d.join("out-a1"), "{\"unlisted\":2,\"capped\":false}\n").unwrap();
        std::fs::write(d.join("notally-r1"), b"").unwrap();
        let r = run_night(
            &home,
            NIGHT,
            true,
            &two_places(&d),
            &mut Progress::default(),
            &child_of(&script),
            &always,
            &always,
        );
        assert!(r.finished);
        assert!(
            r.lines
                .contains(&"j/a1: could not list 2 folders".to_string()),
            "{:?}",
            r.lines
        );
        assert!(
            r.lines
                .contains(&"room r1: could not list it all: its list was cut short".to_string()),
            "{:?}",
            r.lines
        );
        assert_eq!(
            records(&home),
            [Kind::Ran {
                night: NIGHT.into(),
                dry_run: true,
                failed: 2
            }]
        );
    }

    /// **Rooms that can't be listed are said** (deploy's review of #1144),
    /// not dropped without a word.
    #[test]
    fn rooms_that_cannot_be_listed_are_said() {
        use std::os::unix::fs::PermissionsExt as _;
        if unsafe { libc::geteuid() } == 0 {
            eprintln!("as root, a folder's mode stops nothing: not run");
            return;
        }
        let (_, home) = scratch("rooms-unlisted");
        std::fs::create_dir_all(home.join("shared/r1")).unwrap();
        std::fs::set_permissions(home.join("shared"), std::fs::Permissions::from_mode(0o000))
            .unwrap();
        let (found, problems) = places(&home, &vilago_core::Humans::default());
        std::fs::set_permissions(home.join("shared"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        assert!(found.is_empty());
        assert!(
            problems
                .iter()
                .any(|(who, why)| who == "the rooms" && why.starts_with("could not list the rooms")),
            "{problems:?}"
        );
    }

    /// **A finished night isn't run again** (deploy's review of #1144), even
    /// when its record couldn't be written.
    #[test]
    fn a_finished_night_is_not_run_again() {
        let (_, home) = scratch("finished");
        keep(
            &home,
            NIGHT,
            Progress {
                finished: true,
                ..Progress::default()
            },
        );
        assert!(finished_tonight(&home, NIGHT));
        assert!(!finished_tonight(&home, "2026-10-22"));
    }

    /// **A room's inboxes that can't be listed are said** (deploy's re-check
    /// of #1144), and keep that night from being the full dry run.
    #[test]
    fn a_rooms_inboxes_that_cannot_be_listed_are_said() {
        use std::os::unix::fs::PermissionsExt as _;
        if unsafe { libc::geteuid() } == 0 {
            eprintln!("as root, a folder's mode stops nothing: not run");
            return;
        }
        let (_, home) = scratch("inbox-unlisted");
        std::fs::create_dir_all(home.join("shared/r1/inbox/yuki-x")).unwrap();
        let inbox = home.join("shared/r1/inbox");
        std::fs::set_permissions(&inbox, std::fs::Permissions::from_mode(0o000)).unwrap();
        let (found, problems) = places(&home, &vilago_core::Humans::default());
        std::fs::set_permissions(&inbox, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            found.into_iter().map(|p| p.who).collect::<Vec<_>>(),
            ["room r1"]
        );
        assert!(
            problems.iter().any(|(who, why)| who == "room r1 inboxes"
                && why.starts_with("could not list room r1's inboxes")),
            "{problems:?}"
        );
    }
}
