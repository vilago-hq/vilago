//! **The harness's Chromes** (#1110 LLD §4.1-4.3). One per agent-browser
//! launch, started by the harness, in [`crate::domain`]'s Landlock domain
//! and no agent's. Its profile and temp folder are the harness's
//! (`<home>/run/chrome/<id>/`), and it speaks DevTools only on a pipe to its
//! [`crate::relay`]. A Chrome ends with the turn that started it
//! ([`EndTurn`]), when its relay ends (the hold closed, none came, or it sat
//! unused for [`relay::IDLE`]), or with the harness: `PR_SET_PDEATHSIG` from
//! a spawner thread that lives as long as the process.
//!
//! **After an idle close, the turn's next start is refused once, saying
//! why** (#1835). agent-browser 0.39.1 and 0.43.0 start a new Chrome by
//! themselves when theirs has gone, and say nothing (MEASURED with 0.43.0,
//! 2026-11-20: the next `get title` printed a blank title), so the agent
//! would go on in a blank page. A refused start's words are what
//! agent-browser shows: the launcher prints them, and it quotes the
//! launcher's last lines.

use crate::cookies::Cookie;
use crate::{args, copy, domain, random_id, relay};
use anyhow::{bail, Context as _, Result};
use std::collections::{HashSet, VecDeque};
use std::ffi::{CStr, CString, OsStr};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

/// At most this many Chromes per turn. agent-browser runs one per session.
pub const MAX_PER_TURN: usize = 3;
/// How long the launcher has to take hold (LLD §4.1).
const HOLD_WAIT: Duration = Duration::from_secs(30);
/// SIGTERM, then this long, then SIGKILL.
const STOP_GRACE: Duration = Duration::from_secs(3);
/// The most that waits for a slow reader on a relay, either way
/// ([`relay::Options::backlog`]): a screenshot's answer passes it whole.
const BACKLOG: usize = 32 << 20;

pub struct Asked<'a> {
    /// The agent's instance key (`human/agent`): its turns are counted for
    /// the only-turn rule (LLD §4.2).
    pub instance: &'a str,
    /// The key of the agent's turn asking (`vilago_tools::chromes_turn`):
    /// its Chrome ends with it.
    pub turn: &'a str,
    /// The agent's workspace, or a turn's own folder on a turn its person
    /// didn't ask for (#1168): agent-browser's profile folder must be in it.
    pub workspace: &'a Path,
    /// agent-browser's arguments for Chrome, as the launcher got them.
    pub chrome_args: &'a [String],
}

#[derive(Debug)]
pub struct Started {
    pub port: u16,
    pub hold: String,
}

#[derive(Debug, Clone)]
pub struct Running {
    pub id: String,
    pub turn: String,
    pub pid: i32,
    pub holds_session: bool,
}

struct Live {
    home: PathBuf,
    id: String,
    instance: String,
    turn: String,
    pid: i32,
    harness: relay::Harness,
    _relay: relay::Relay,
}

fn lock() -> MutexGuard<'static, Vec<Live>> {
    static L: OnceLock<Mutex<Vec<Live>>> = OnceLock::new();
    L.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// The Chromes running for `home`.
pub fn running(home: &Path) -> Vec<Running> {
    lock()
        .iter()
        .filter(|l| l.home == home)
        .map(|l| Running {
            id: l.id.clone(),
            turn: l.turn.clone(),
            pid: l.pid,
            holds_session: l.harness.holds_session(),
        })
        .collect()
}

/// **Start a Chrome for a turn**, and write where its relay is into
/// agent-browser's `DevToolsActivePort`. The port and the hold key are
/// returned; the drive key is never.
pub fn start(home: &Path, asked: Asked<'_>) -> Result<Started> {
    start_on(home, asked, None)
}

/// [`start`], for a turn whose commands reach the relay on `reached_on`
/// rather than on its own port: their network namespace's loopback, on the
/// proxy's port, which the harness serves and routes to the relay by its
/// path (Ponto step 16b, [`crate::relay::port_for`]). That port is the one
/// written and returned.
pub fn start_on(home: &Path, asked: Asked<'_>, reached_on: Option<u16>) -> Result<Started> {
    start_on_with(home, asked, reached_on, None)
}

/// [`start_on`], with **the gate a press that would pay goes to** (#2040):
/// the harness's, which holds it for its person's yes.
pub fn start_on_with(
    home: &Path,
    asked: Asked<'_>,
    reached_on: Option<u16>,
    pay: Option<std::sync::Arc<dyn crate::pay::PayGate>>,
) -> Result<Started> {
    let read = args::read(asked.chrome_args)?;
    let theirs = profile_dir(&read.profile, asked.workspace)?;
    let found = copy::ready(&home.join("chrome"))?;
    let slot = reserve(home, asked.turn)?;
    let Dirs {
        id,
        base,
        profile,
        tmp,
        chrome_home,
    } = new_chrome_dirs(home)?;
    let started = launch(
        home,
        &id,
        asked.instance,
        asked.turn,
        &found,
        &profile,
        &tmp,
        &chrome_home,
        &read.pass,
        &theirs,
        slot,
        reached_on,
        pay,
    );
    if started.is_err() {
        let _ = std::fs::remove_dir_all(&base);
    }
    started
}

/// **A Chrome's own folders**, new and private, under `<home>/run/chrome/`,
/// which boot sweeps: its profile, its temp folder, and the `HOME` it's given.
pub(crate) struct Dirs {
    pub(crate) id: String,
    pub(crate) base: PathBuf,
    pub(crate) profile: PathBuf,
    pub(crate) tmp: PathBuf,
    pub(crate) chrome_home: PathBuf,
}

/// [`Dirs`], new, under a 128-bit id.
///
/// **Short enough for Chrome's socket** (Yuki, 2026-10-23): Chrome binds one
/// in its temp folder, and aborts at start if its path passes 107 bytes. As
/// 32 hex, the id made it 111 under the live home, `/home/vilago/.vilago`,
/// and every Chrome on a live install aborted. In 22 letters and digits
/// ([`random_id`]), it is 101. **A home with no room for it is refused**,
/// before anything is made ([`room_for_chromes_socket`]).
pub(crate) fn new_chrome_dirs(home: &Path) -> Result<Dirs> {
    let id = random_id()?;
    let base = home.join("run").join("chrome").join(&id);
    let (profile, tmp) = (base.join("p"), base.join("t"));
    room_for_chromes_socket(home, &tmp)?;
    let chrome_home = profile.join("home");
    std::fs::create_dir_all(home.join("run").join("chrome"))?;
    new_dir(&base)?;
    for d in [&profile, &tmp] {
        private_dir(d)?;
    }
    for d in [chrome_home.join(".config"), chrome_home.join(".cache")] {
        std::fs::create_dir_all(&d)?;
    }
    Ok(Dirs {
        id,
        base,
        profile,
        tmp,
        chrome_home,
    })
}

/// **The longest path a Unix socket can have**: `sun_path`'s 108 bytes,
/// less its NUL.
const SOCKET_MAX: usize = 107;

/// **Chrome's socket, below its temp folder**: its ProcessSingleton's, at
/// `$TMPDIR/org.chromium.Chromium.XXXXXX/SingletonSocket`.
const CHROME_SOCKET: &str = "/org.chromium.Chromium.XXXXXX/SingletonSocket";

/// **Whether Chrome's socket fits below `tmp`, its temp folder under
/// `home`** (#1200's follow-up). If it doesn't, the refusal says so, and how
/// long a home has room: Chrome would abort at start, and a website login
/// would say only that its browser had closed.
fn room_for_chromes_socket(home: &Path, tmp: &Path) -> Result<()> {
    let socket = tmp.as_os_str().len() + CHROME_SOCKET.len();
    if socket <= SOCKET_MAX {
        return Ok(());
    }
    let own = home.as_os_str().len();
    bail!(
        "this install's home, {} ({own} bytes), is too long for Chrome: its \
         socket would be {socket} bytes, and a socket's path is at most \
         {SOCKET_MAX}. A home of at most {} bytes has room",
        home.display(),
        SOCKET_MAX.saturating_sub(socket - own)
    )
}

/// **A Chrome started outside every agent's sandbox**, in its own domain
/// ([`domain`]), with DevTools on its pipe: the child, then the harness's
/// two ends (to Chrome, from Chrome). Its stderr is piped for the caller.
pub(crate) fn spawn_chrome(
    found: &copy::Found,
    profile: &Path,
    tmp: &Path,
    chrome_home: &Path,
    pass: &[String],
) -> Result<(Child, OwnedFd, OwnedFd)> {
    let (chrome_reads, to_chrome) = pipe()?;
    let (from_chrome, chrome_writes) = pipe()?;
    let sandbox = domain::domain(&found.dir, profile, tmp)
        .sandbox()
        .build()
        .context("Chrome's sandbox")?;
    let mut cmd = Command::new(&found.bin);
    cmd.arg("--remote-debugging-pipe")
        .arg("--no-sandbox")
        .arg(format!("--user-data-dir={}", profile.display()))
        .args(args::as_a_persons(&found.version))
        .args(pass)
        .env_clear()
        .envs(domain::chrome_env(chrome_home, tmp, None))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // Order matters: the /proc write before Landlock takes /proc's write
    // away, Landlock before the descriptors move.
    vilago_sandbox::below_the_harness(&mut cmd);
    sandbox.confine(&mut cmd);
    onto_3_and_4(
        &mut cmd,
        chrome_reads.as_raw_fd(),
        chrome_writes.as_raw_fd(),
    );
    let child = spawn(cmd).with_context(|| format!("start {}", found.bin.display()));
    drop((chrome_reads, chrome_writes));
    Ok((child?, to_chrome, from_chrome))
}

#[allow(clippy::too_many_arguments)]
fn launch(
    home: &Path,
    id: &str,
    instance: &str,
    turn: &str,
    found: &copy::Found,
    profile: &Path,
    tmp: &Path,
    chrome_home: &Path,
    pass: &[String],
    theirs: &OwnedFd,
    slot: Slot,
    reached_on: Option<u16>,
    pay: Option<std::sync::Arc<dyn crate::pay::PayGate>>,
) -> Result<Started> {
    let (mut child, to_chrome, from_chrome) = spawn_chrome(found, profile, tmp, chrome_home, pass)?;
    let pid = child.id() as i32;
    let (h, i, t) = (home.to_path_buf(), id.to_string(), turn.to_string());
    let relay = match relay::Relay::start(
        to_chrome,
        from_chrome,
        relay::Options {
            hold_wait: HOLD_WAIT,
            idle: idle_after(home),
            backlog: BACKLOG,
            first_look_after: Duration::ZERO,
        },
        // **An idle close stops it as any other end does** (#1835), so it
        // keeps what a turn's end keeps.
        Box::new(move |why| {
            if why == relay::Ended::Idle {
                idled_out(&h, &t);
            }
            stop(&h, &i)
        }),
    ) {
        Ok(r) => r,
        Err(e) => {
            kill_group(pid, libc::SIGKILL);
            let _ = child.wait();
            return Err(e);
        }
    };
    // **Found through a wall only by its own agent's** (j2's N2 on #1423).
    relay.owned_by(instance);
    let harness = relay.harness();
    if let Some(gate) = pay {
        harness.set_pay_gate(gate);
    }
    // **Gate 2, at the start** (Yuki, 2026-10-20): a Chrome given a setting
    // that moves its traffic can't take a login.
    if let Some(what) = args::moves_traffic(pass) {
        harness.moved(&what);
    }
    let port = reached_on.unwrap_or(relay.port);
    let started = Started {
        port,
        hold: relay.hold.clone(),
    };
    let written = write_active_port(theirs, port, &relay.path());
    let base = profile
        .parent()
        .expect("the profile is in its Chrome's folder")
        .to_path_buf();
    #[cfg(test)]
    {
        let hook = {
            let mut h = BEFORE_LISTING.lock().unwrap_or_else(|e| e.into_inner());
            if h.as_ref().is_some_and(|(at, _)| at == home) {
                h.take()
            } else {
                None
            }
        };
        if let Some((_, f)) = hook {
            f();
        }
    }
    let mut live = lock();
    if has_ended(home, turn) {
        // The turn ended while this started: nothing is listed, and this
        // Chrome ends here. The relay goes outside the lock, since its end
        // calls `stop`, which takes it.
        drop(live);
        drop(slot);
        drop(relay);
        kill_group(pid, libc::SIGKILL);
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&base);
        bail!("this turn has ended, so its browser was stopped as it started");
    }
    // Listed, and its slot given back, under the one lock.
    live.push(Live {
        home: home.to_path_buf(),
        id: id.to_string(),
        instance: instance.to_string(),
        turn: turn.to_string(),
        pid,
        harness,
        _relay: relay,
    });
    drop(slot);
    drop(live);
    watch(home.to_path_buf(), id.to_string(), base, child);
    if let Err(e) = written {
        stop(home, id);
        return Err(e);
    }
    Ok(started)
}

/// **End a Chrome**: SIGTERM to its process group, SIGKILL after
/// [`STOP_GRACE`]. Its watcher removes its entry and folders.
pub fn stop(home: &Path, id: &str) {
    let pid = lock()
        .iter()
        .find(|l| l.home == home && l.id == id)
        .map(|l| l.pid);
    let Some(pid) = pid else { return };
    kill_group(pid, libc::SIGTERM);
    kill_later(home.to_path_buf(), id.to_string(), pid, STOP_GRACE);
}

pub(crate) fn kill_group(pid: i32, sig: i32) {
    unsafe { libc::kill(-pid, sig) };
}

/// **SIGKILL to `pid`'s group, `after` from now, if it's still the listed
/// Chrome `id`** (deploy's review of #1131): one that ended in its grace is
/// unlisted by its watcher, and its process id may be another's by then.
fn kill_later(home: PathBuf, id: String, pid: i32, after: Duration) {
    std::thread::spawn(move || {
        std::thread::sleep(after);
        let listed = lock()
            .iter()
            .any(|l| l.home == home && l.id == id && l.pid == pid);
        if listed {
            kill_group(pid, libc::SIGKILL);
        }
    });
}

/// **A turn begins under `turn`** (the final review of PR 2a, C1): a key
/// can come back, since an agent's triage, answer and rows for one message
/// share a turn id, so an earlier phase's end is forgotten here. A late
/// start from that phase is then listed under the key, and ends with this
/// turn.
pub fn begin_turn(home: &Path, turn: &str) {
    let _live = lock();
    ended().retain(|(h, t, _)| !(h == home && t == turn));
    idled().retain(|(h, t)| !(h == home && t == turn));
}

/// Whether `turn` has ended lately, and not begun again.
pub fn ended_lately(home: &Path, turn: &str) -> bool {
    let _live = lock();
    has_ended(home, turn)
}

/// **End every Chrome `turn` started**, and remember that it ended, so a
/// start still under way, or one that lands later, is refused (#1110 PR 2
/// gate 4).
pub fn end_turn(home: &Path, turn: &str) {
    let ids: Vec<String> = {
        let live = lock();
        let mut e = ended();
        let now = std::time::Instant::now();
        e.retain(|(_, _, at)| now.duration_since(*at) < ENDED_FOR);
        e.push((home.to_path_buf(), turn.to_string(), now));
        drop(e);
        // Nothing of the turn is left to tell of an idle close (#1835).
        idled().retain(|(h, t)| !(h == home && t == turn));
        live.iter()
            .filter(|l| l.home == home && l.turn == turn)
            .map(|l| l.id.clone())
            .collect()
    };
    for id in ids {
        stop(home, &id);
    }
}

/// **A turn's Chromes end when this does** (LLD §4.1): held on the turn's
/// `Started`, as its tool server's `StopOnDrop` is, so a turn that returns
/// early or panics still ends them.
pub struct EndTurn {
    pub home: PathBuf,
    pub turn: String,
}

impl Drop for EndTurn {
    fn drop(&mut self) {
        end_turn(&self.home, &self.turn);
    }
}

/// **The key a turn's Chromes are kept under**: the agent's and the turn's
/// (the review of PR 1). A message's turn id is the same for every agent
/// answering it.
pub fn turn_key(instance: &str, turn: &str) -> String {
    format!("{instance} {turn}")
}

/// **The turns running now that can run a program** (LLD §4.2, the
/// only-turn rule), by home, instance and key: one entry per
/// [`RunningTurn`]. Taken before [`lock`], never after it.
fn turns() -> MutexGuard<'static, Vec<(PathBuf, String, String)>> {
    static T: OnceLock<Mutex<Vec<(PathBuf, String, String)>>> = OnceLock::new();
    T.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// **A turn of `instance`, running under `key`, that can run a program**
/// (LLD §4.2): any program it runs can reach the agent-browser daemons in
/// the agent's workspace, and through them every browser of the agent. So
/// a browser of the agent's holding a website login under another key ends
/// here, at once. While this lives, no other key's browser takes one.
pub fn turn_running(home: &Path, instance: &str, key: &str) -> RunningTurn {
    let mut t = turns();
    t.push((home.to_path_buf(), instance.to_string(), key.to_string()));
    {
        let live = lock();
        for l in live.iter().filter(|l| {
            l.home == home && l.instance == instance && l.turn != key && l.harness.holds_session()
        }) {
            // At once, not after a grace: the turn starting could drive it.
            // Under the lock, so the Chrome is still listed (as `kill_later`).
            kill_group(l.pid, libc::SIGKILL);
        }
    }
    drop(t);
    RunningTurn {
        home: home.to_path_buf(),
        instance: instance.to_string(),
        key: key.to_string(),
    }
}

/// **End every Chrome of `person`'s agents that holds a website login**, at
/// once (2c: a login removed), so its cookies don't outlive it in a running
/// browser. As [`turn_running`] does: under the lock, so each is still
/// listed. Answers how many.
pub fn end_sessions_of(home: &Path, person: &str) -> usize {
    let live = lock();
    let mut n = 0;
    for l in live.iter().filter(|l| {
        l.home == home && l.instance.split('/').next() == Some(person) && l.harness.holds_session()
    }) {
        kill_group(l.pid, libc::SIGKILL);
        n += 1;
    }
    n
}

/// A running turn, counted until this is dropped ([`turn_running`]).
pub struct RunningTurn {
    home: PathBuf,
    instance: String,
    key: String,
}

impl Drop for RunningTurn {
    fn drop(&mut self) {
        let mut t = turns();
        if let Some(i) = t
            .iter()
            .position(|(h, i, k)| *h == self.home && *i == self.instance && *k == self.key)
        {
            t.remove(i);
        }
    }
}

/// Whether no turn of `instance` that can run a program runs under a key
/// other than `key`.
pub fn only_turn(home: &Path, instance: &str, key: &str) -> bool {
    !others_running(&turns(), home, instance, key)
}

fn others_running(t: &[(PathBuf, String, String)], home: &Path, instance: &str, key: &str) -> bool {
    t.iter()
        .any(|(h, i, k)| h == home && i == instance && k != key)
}

const ANOTHER_TURN: &str =
    "another conversation with this agent is running; try again when it ends";
const MARKED: &str = "this agent has worked for someone else since the harness last started, so it can't take a website login";
const NO_BROWSER: &str =
    "no browser is open in this turn; open the site's login page with agent-browser first, then ask again. \
     Only the harness's Chrome, which agent-browser starts by itself, can take a login";

/// **The agents that have worked for someone else** since the harness
/// started (Yuki, 2026-10-21, only-you agents): a turn that can run a program,
/// asked by anyone but the agent's person. In memory, since a restart ends
/// every program an agent left. Taken only while [`turns`] is held, so a
/// turn for someone else and a session's load are ordered (the final review
/// of 2b-3, I1).
fn marked() -> MutexGuard<'static, HashSet<(PathBuf, String)>> {
    static M: OnceLock<Mutex<HashSet<(PathBuf, String)>>> = OnceLock::new();
    M.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// **`instance` runs a turn that can run a program for someone other than
/// its person**: it takes no website login until the harness restarts.
pub fn worked_for_another(home: &Path, instance: &str) {
    let _t = turns();
    marked().insert((home.to_path_buf(), instance.to_string()));
}

/// Whether `instance` has worked for its person alone since the harness
/// started.
pub fn only_theirs(home: &Path, instance: &str) -> bool {
    let _t = turns();
    !marked().contains(&(home.to_path_buf(), instance.to_string()))
}

/// **Whether the browsers `key` has open could take a website login now**,
/// without taking one: what [`load_session`] checks, so `site_login` asks
/// before a login it couldn't use (the final review of 2b-3).
pub fn can_take_session(home: &Path, instance: &str, key: &str) -> Result<()> {
    let t = turns();
    if others_running(&t, home, instance, key) {
        bail!(ANOTHER_TURN);
    }
    if marked().contains(&(home.to_path_buf(), instance.to_string())) {
        bail!(MARKED);
    }
    let live = lock();
    let mine: Vec<&Live> = live
        .iter()
        .filter(|l| l.home == home && l.turn == key)
        .collect();
    if mine.is_empty() {
        bail!(NO_BROWSER);
    }
    for l in mine {
        l.harness.could_take_session()?;
    }
    Ok(())
}

/// **A website login's cookies into the browsers `key` has open** (LLD
/// §4.5 step 2). Refused:
/// - while another turn of `instance` that can run a program runs (the
///   only-turn rule);
/// - once `instance` has worked for someone else (only-you agents);
/// - when the turn has no browser open;
/// - when one of them moved its traffic (gate 2).
///
/// Answers how many browsers took them.
pub fn load_session(home: &Path, instance: &str, key: &str, cookies: &[Cookie]) -> Result<usize> {
    let mine = taking_a_login(home, instance, key)?;
    for h in &mine {
        h.put_cookies(cookies)?;
    }
    Ok(mine.len())
}

/// **The browsers `key` has open, each now holding a website login**, under
/// [`load_session`]'s rules: not while another turn of `instance` that can
/// run a program runs, nor once it has worked for someone else, nor with no
/// browser open, nor into one that moved its traffic (gate 2).
fn taking_a_login(home: &Path, instance: &str, key: &str) -> Result<Vec<relay::Harness>> {
    let mine = turn_browsers(home, instance, key)?;
    // A browser that took it before another refused keeps refusing
    // traffic settings: the safe side.
    for h in &mine {
        h.take_session()?;
    }
    Ok(mine)
}

/// **The browsers `key` has open**, under [`load_session`]'s rules, but
/// holding no login for being read.
fn turn_browsers(home: &Path, instance: &str, key: &str) -> Result<Vec<relay::Harness>> {
    let t = turns();
    if others_running(&t, home, instance, key) {
        bail!(ANOTHER_TURN);
    }
    if marked().contains(&(home.to_path_buf(), instance.to_string())) {
        bail!(MARKED);
    }
    let live = lock();
    let mine: Vec<relay::Harness> = live
        .iter()
        .filter(|l| l.home == home && l.turn == key)
        .map(|l| l.harness.clone())
        .collect();
    if mine.is_empty() {
        bail!(NO_BROWSER);
    }
    Ok(mine)
}

/// **A picture of where a login in the browsers `key` has open got to**
/// (Yuki, 2026-11-24), for the person alone: [`crate::fill::site_screenshot`]
/// of the first browser with a page, under [`load_session`]'s rules. `None`
/// with no page.
pub fn site_screenshot(
    home: &Path,
    instance: &str,
    key: &str,
    site: &crate::fill::Site<'_>,
) -> Result<Option<String>> {
    for h in &turn_browsers(home, instance, key)? {
        if let Some(s) = crate::fill::site_screenshot(h, site)? {
            return Ok(Some(s));
        }
    }
    Ok(None)
}

/// **A login's password into the one focused password box of the browsers
/// `key` has open, on `site`** (agent-driven logins, LLD 2026-10-24):
/// [`crate::fill::password`], under [`load_session`]'s rules. The outer
/// error is a rule's; the inner, why the fill didn't go in. The browsers
/// hold a login from here on (gate 2).
pub fn fill_password(
    home: &Path,
    instance: &str,
    key: &str,
    site: &crate::fill::Site<'_>,
    password: &str,
) -> Result<std::result::Result<String, crate::fill::NotFilled>> {
    let mine = taking_a_login(home, instance, key)?;
    let calls: Vec<&dyn crate::fill::Calls> =
        mine.iter().map(|h| h as &dyn crate::fill::Calls).collect();
    Ok(crate::fill::password(&calls, site, password))
}

/// **The cookies of a login's own site, from the browsers `key` has open**
/// (agent-driven logins, `keep`), under [`load_session`]'s rules: from the
/// browser context of each page on `site`, those under that page's
/// registrable domain as Chrome reckons it (I3), or for its very host when it
/// has none. Never another site's, an identity provider's included.
pub fn site_cookies(
    home: &Path,
    instance: &str,
    key: &str,
    site: &crate::fill::Site<'_>,
) -> Result<Vec<Cookie>> {
    let mine = taking_a_login(home, instance, key)?;
    let mut kept: Vec<Cookie> = Vec::new();
    for h in &mine {
        for c in crate::fill::site_cookies(h, site)? {
            if !kept
                .iter()
                .any(|k| k.name == c.name && k.domain == c.domain && k.path == c.path)
            {
                kept.push(c);
            }
        }
    }
    Ok(kept)
}

/// **The local storage of a login's own site, from the browsers `key` has
/// open** (`keep`; t71), under [`load_session`]'s rules: each origin once,
/// a browser's read with something in it over another's empty one
/// ([`crate::storage::site_storage`]).
pub fn site_storage(
    home: &Path,
    instance: &str,
    key: &str,
    site: &crate::fill::Site<'_>,
) -> Result<Vec<crate::storage::Origin>> {
    let mine = taking_a_login(home, instance, key)?;
    let mut kept: Vec<crate::storage::Origin> = Vec::new();
    for h in &mine {
        for o in crate::storage::site_storage(h, site)? {
            match kept.iter_mut().find(|k| k.origin == o.origin) {
                Some(k) if k.items.is_empty() => *k = o,
                Some(_) => {}
                None => kept.push(o),
            }
        }
    }
    Ok(kept)
}

/// **A login's kept local storage into the browsers `key` has open**
/// (`open`; t71), under [`load_session`]'s rules
/// ([`crate::storage::put_storage`]). Answers the origins it went into, and
/// those no browser took that one had a page on.
pub fn load_storage(
    home: &Path,
    instance: &str,
    key: &str,
    site: &crate::fill::Site<'_>,
    kept: &[crate::storage::Origin],
) -> Result<crate::storage::Put> {
    let mine = taking_a_login(home, instance, key)?;
    let mut all = crate::storage::Put::default();
    for h in &mine {
        let p = crate::storage::put_storage(h, site, kept)?;
        for (from, into) in [(p.put, &mut all.put), (p.refused, &mut all.refused)] {
            for o in from {
                if !into.contains(&o) {
                    into.push(o);
                }
            }
        }
    }
    let put = all.put.clone();
    all.refused.retain(|o| !put.contains(o));
    Ok(all)
}

/// **What a previous run left**: its Chromes died with it (pdeathsig), and
/// their folders go here.
pub fn sweep(home: &Path) {
    let _ = std::fs::remove_dir_all(home.join("run").join("chrome"));
}

/// **At the harness's boot, in the container**: [`sweep`], and the copy
/// kept current (`copy::keep_current`).
pub fn boot(home: &Path) {
    sweep(home);
    copy::keep_current(home.join("chrome"));
}

/// Wait for Chrome; then drop its entry (and so its relay, outside the
/// lock) and its folders. What it said last is logged if it failed.
fn watch(home: PathBuf, id: String, base: PathBuf, mut child: Child) {
    let tail: Arc<Mutex<VecDeque<String>>> = Arc::default();
    if let Some(err) = child.stderr.take() {
        let t = Arc::clone(&tail);
        std::thread::spawn(move || {
            use std::io::BufRead as _;
            for line in std::io::BufReader::new(err).lines().map_while(Result::ok) {
                let mut t = t.lock().unwrap_or_else(|e| e.into_inner());
                if t.len() == 5 {
                    t.pop_front();
                }
                t.push_back(line);
            }
        });
    }
    let pid = child.id() as i32;
    std::thread::spawn(move || {
        let status = child.wait();
        // **What's left of its group goes too** (deploy's review of #1146,
        // M1): a hung renderer outlives a browser that ended in its grace,
        // and the delayed kill skips a Chrome no longer listed. The group's
        // id is held while any member lives, so it is no one else's.
        kill_group(pid, libc::SIGKILL);
        let gone = {
            let mut l = lock();
            l.iter()
                .position(|x| x.home == home && x.id == id)
                .map(|i| l.remove(i))
        };
        drop(gone);
        let _ = std::fs::remove_dir_all(&base);
        let failed = !matches!(&status, Ok(s) if s.success() || s.code().is_none());
        if failed {
            std::thread::sleep(Duration::from_millis(100));
            let said: Vec<String> = tail
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .cloned()
                .collect();
            eprintln!(
                "vilago: an agent's Chrome ended ({status:?}): {}",
                said.join(" | ")
            );
        }
    });
}

/// **agent-browser's profile folder, held open** (the review of PR 1): in
/// the agent's workspace, and reached from it one folder at a time, never
/// through a link. The harness runs outside every sandbox, and an agent can
/// swap any folder of its workspace for a link at any moment, so the folder
/// is held from here to the write.
fn profile_dir(profile: &Path, workspace: &Path) -> Result<OwnedFd> {
    let outside = || {
        anyhow::anyhow!(
            "--user-data-dir={} is outside the agent's workspace",
            profile.display()
        )
    };
    let rel = profile.strip_prefix(workspace).map_err(|_| outside())?;
    let mut dir = open_dir(None, workspace.as_os_str(), false)
        .with_context(|| format!("{} isn't there", workspace.display()))?;
    for c in rel.components() {
        match c {
            Component::Normal(name) => {
                dir = open_dir(Some(&dir), name, true).with_context(|| {
                    format!(
                        "--user-data-dir={} isn't a folder in the agent's workspace, reached without a link",
                        profile.display()
                    )
                })?;
            }
            Component::CurDir => {}
            _ => return Err(outside()),
        }
    }
    Ok(dir)
}

/// `name` opened as a folder, from `at` (or as a path); with `no_link`,
/// never through a link.
fn open_dir(at: Option<&OwnedFd>, name: &OsStr, no_link: bool) -> std::io::Result<OwnedFd> {
    let name = CString::new(name.as_bytes())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let mut flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;
    if no_link {
        flags |= libc::O_NOFOLLOW;
    }
    let at = at.map_or(libc::AT_FDCWD, |d| d.as_raw_fd());
    let fd = unsafe { libc::openat(at, name.as_ptr(), flags) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// **Where agent-browser finds Chrome** (agent-browser's `cdp/chrome.rs`
/// reads `<user-data-dir>/DevToolsActivePort`: a port, then a path). A new
/// file in the folder [`profile_dir`] holds, never through a link.
fn write_active_port(dir: &OwnedFd, port: u16, path: &str) -> Result<()> {
    use std::io::Write as _;
    const NAME: &CStr = c"DevToolsActivePort";
    unsafe { libc::unlinkat(dir.as_raw_fd(), NAME.as_ptr(), 0) };
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            NAME.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600 as libc::c_uint,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error())
            .context("write DevToolsActivePort in agent-browser's profile");
    }
    let mut out = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
    write!(out, "{port}\n{path}\n")?;
    Ok(())
}

/// **Starts under way**, by home and turn: counted with the running ones,
/// so starts in parallel can't pass the cap together (deploy's review of
/// PR 1). Taken after [`lock`], never before it.
fn starting() -> MutexGuard<'static, Vec<(PathBuf, String)>> {
    static S: OnceLock<Mutex<Vec<(PathBuf, String)>>> = OnceLock::new();
    S.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// **A test's hook, run just before a start is listed** (the final review
/// of PR 2a, I2), for one home: a test ends the turn there, so the start's
/// ended branch runs every time.
#[cfg(test)]
#[allow(clippy::type_complexity)]
static BEFORE_LISTING: Mutex<Option<(PathBuf, Box<dyn FnOnce() + Send>)>> = Mutex::new(None);

/// **How long an ended turn is remembered** (#1110 PR 2 gate 4): longer
/// than any start takes, so a `chrome_start` that lands after its turn's
/// end is refused rather than starting a Chrome nothing ends.
const ENDED_FOR: Duration = Duration::from_secs(600);

/// **Turns that have ended lately**, by home and turn. Taken after
/// [`lock`], never before it.
fn ended() -> MutexGuard<'static, Vec<(PathBuf, String, std::time::Instant)>> {
    static E: OnceLock<Mutex<Vec<(PathBuf, String, std::time::Instant)>>> = OnceLock::new();
    E.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// **The Chromes closed for sitting unused** (#1835), one entry each, by
/// home and turn, till a start in that turn tells of it or the turn ends.
/// Taken after [`lock`], never before it.
fn idled() -> MutexGuard<'static, Vec<(PathBuf, String)>> {
    static I: OnceLock<Mutex<Vec<(PathBuf, String)>>> = OnceLock::new();
    I.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// **A Chrome of `turn` closed for sitting unused** (#1835): the turn's next
/// start says so. Not once the turn has ended: nothing will ask.
fn idled_out(home: &Path, turn: &str) {
    let _live = lock();
    if !has_ended(home, turn) {
        idled().push((home.to_path_buf(), turn.to_string()));
    }
}

/// **What the start after an idle close says** (#1835): agent-browser shows
/// it, after the launcher's `vilago chrome:`, for whatever command the agent
/// ran. A login kept with `site_login` comes back with `site_login`; one
/// not kept is gone.
fn idle_closed() -> String {
    format!(
        "this browser closed after {} minutes unused, and its page with it, so this command \
         didn't run. Run agent-browser open <address> to start again; a site you were logged \
         in to needs site_login again",
        relay::IDLE.as_secs() / 60
    )
}

/// **How long a Chrome may sit unused under `home`**: [`relay::IDLE`], but
/// in a test that set its home's own ([`IDLE_AFTER`]).
fn idle_after(home: &Path) -> Duration {
    #[cfg(test)]
    if let Some((_, d)) = IDLE_AFTER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(h, _)| h == home)
    {
        return *d;
    }
    let _ = home;
    relay::IDLE
}

/// **A test's own idle time**, for one home (#1835): ten minutes is too
/// long to wait.
#[cfg(test)]
static IDLE_AFTER: Mutex<Vec<(PathBuf, Duration)>> = Mutex::new(Vec::new());

/// Whether `turn` has ended. Called with [`lock`] held, so an end can't
/// land between this and the listing that follows it.
fn has_ended(home: &Path, turn: &str) -> bool {
    ended()
        .iter()
        .any(|(h, t, at)| h == home && t == turn && at.elapsed() < ENDED_FOR)
}

/// A start's place under [`MAX_PER_TURN`], given back when it is dropped.
struct Slot {
    home: PathBuf,
    turn: String,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut s = starting();
        if let Some(i) = s
            .iter()
            .position(|(h, t)| *h == self.home && *t == self.turn)
        {
            s.remove(i);
        }
    }
}

/// **A place for one more Chrome in `turn`**, or why not.
fn reserve(home: &Path, turn: &str) -> Result<Slot> {
    let live = lock();
    if has_ended(home, turn) {
        bail!("this turn has ended, so it starts no browser");
    }
    // **A start in place of a Chrome closed for sitting unused** (#1835):
    // agent-browser would go on in a blank page and say nothing, so one start
    // per idle close is refused, saying why. The next one starts.
    {
        let mut idl = idled();
        if let Some(i) = idl.iter().position(|(h, t)| h == home && t == turn) {
            idl.remove(i);
            bail!(idle_closed());
        }
    }
    let mut s = starting();
    let n = live
        .iter()
        .filter(|l| l.home == home && l.turn == turn)
        .count()
        + s.iter().filter(|(h, t)| h == home && t == turn).count();
    if n >= MAX_PER_TURN {
        bail!("{n} browsers are open in this turn already; close one (`agent-browser close`), then try again");
    }
    s.push((home.to_path_buf(), turn.to_string()));
    Ok(Slot {
        home: home.to_path_buf(),
        turn: turn.to_string(),
    })
}

/// `d`, made new and private: a folder already there is never taken over
/// (deploy's review of PR 1).
fn new_dir(d: &Path) -> Result<()> {
    std::fs::create_dir(d).with_context(|| format!("make {}", d.display()))?;
    std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn private_dir(d: &Path) -> Result<()> {
    std::fs::create_dir_all(d).with_context(|| format!("make {}", d.display()))?;
    std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// A pipe, both ends close-on-exec and above 9, so moving Chrome's ends
/// onto 3 and 4 can never overwrite one with the other.
fn pipe() -> Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(std::io::Error::last_os_error()).context("a pipe for Chrome");
    }
    let (r, w) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    Ok((above_9(r)?, above_9(w)?))
}

fn above_9(fd: OwnedFd) -> Result<OwnedFd> {
    let n = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 10) };
    if n < 0 {
        return Err(std::io::Error::last_os_error()).context("move a pipe's end");
    }
    Ok(unsafe { OwnedFd::from_raw_fd(n) })
}

/// **In the child, after Landlock**: die with the spawner thread, lead a
/// process group of its own, take its pipe on 3 (read) and 4 (write), and
/// close everything above. Syscalls only: this runs between fork and exec.
fn onto_3_and_4(cmd: &mut Command, read: RawFd, write: RawFd) {
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong) != 0
                || libc::setpgid(0, 0) != 0
                || libc::dup2(read, 3) != 3
                || libc::dup2(write, 4) != 4
                || libc::syscall(libc::SYS_close_range, 5u32, u32::MAX, 0u32) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

type SpawnAsk = (Command, mpsc::Sender<std::io::Result<Child>>);

/// **Chromes are forked from one thread that never ends**:
/// `PR_SET_PDEATHSIG` fires when the forking *thread* ends, and a tool
/// call's thread ends with the call.
fn spawn(cmd: Command) -> Result<Child> {
    static S: OnceLock<Mutex<mpsc::Sender<SpawnAsk>>> = OnceLock::new();
    let s = S.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<SpawnAsk>();
        std::thread::Builder::new()
            .name("chrome-spawner".into())
            .spawn(move || {
                for (mut cmd, back) in rx {
                    let _ = back.send(cmd.spawn());
                }
            })
            .expect("start the Chrome spawner");
        Mutex::new(tx)
    });
    let (tx, rx) = mpsc::channel();
    s.lock()
        .unwrap_or_else(|e| e.into_inner())
        .send((cmd, tx))
        .map_err(|_| anyhow::anyhow!("the Chrome spawner has stopped"))?;
    Ok(rx
        .recv()
        .map_err(|_| anyhow::anyhow!("the Chrome spawner has stopped"))??)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Chrome's socket fits under the live home** (Yuki, 2026-10-23: a
    /// website login was never kept). Chrome binds its ProcessSingleton
    /// socket at `$TMPDIR/org.chromium.Chromium.XXXXXX/SingletonSocket`, and
    /// aborts at start if that path is longer than a Unix socket's 107 bytes
    /// (`sun_path`, with its NUL). MEASURED on home: four logins, each
    /// "Socket path too long" at 111. A test's own home, under `/tmp`, is
    /// longer than the live one, so this measures what a Chrome's folder
    /// adds to the home the Containerfile gives the harness.
    #[test]
    fn chromes_socket_fits_under_the_live_home() {
        let live = include_str!("../../../deploy/Containerfile")
            .lines()
            .find_map(|l| l.strip_prefix("ENV VILAGO_HOME="))
            .expect("the Containerfile names the harness's home");
        assert_eq!(live, "/home/vilago/.vilago");
        let home = vilago_core::test_support::short_scratch();
        let d = new_chrome_dirs(&home).unwrap();
        let below = d.tmp.strip_prefix(&home).unwrap();
        let socket = format!("{live}/{}{CHROME_SOCKET}", below.display());
        assert!(
            socket.len() <= SOCKET_MAX,
            "{} bytes on a live install, at most {SOCKET_MAX}: {socket}",
            socket.len()
        );
    }

    /// **A home too long for Chrome's socket is refused, saying why**
    /// (#1200's follow-up): Chrome would abort at start, and a website login
    /// would say only that its browser had closed. One byte past room,
    /// nothing is made; at room, a Chrome's folders are.
    #[test]
    fn a_home_too_long_for_chromes_socket_is_refused_saying_why() {
        let short = vilago_core::test_support::short_scratch();
        assert!(short.as_os_str().len() < 25, "{}", short.display());
        let of = |bytes: usize| short.join("h".repeat(bytes - short.as_os_str().len() - 1));
        let long = of(27);
        let e = match new_chrome_dirs(&long) {
            Ok(_) => panic!("a {}-byte home was taken", long.as_os_str().len()),
            Err(e) => format!("{e:#}"),
        };
        assert!(
            e.contains("too long for Chrome") && e.contains("at most 26 bytes"),
            "{e}"
        );
        assert!(!long.exists(), "nothing made under {}", long.display());
        let fits = of(26);
        let d = new_chrome_dirs(&fits).unwrap();
        assert!(d.tmp.is_dir());
    }

    /// **The delayed SIGKILL only reaches a Chrome still listed** (deploy's
    /// review of #1131): a Chrome that ended in its grace is unlisted, and
    /// its process id may already be someone else's.
    #[test]
    fn the_delayed_kill_spares_a_process_that_isnt_a_listed_chrome() {
        use std::os::unix::process::CommandExt as _;
        let mut other = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = other.id() as i32;
        kill_later(
            PathBuf::from("/no/such/home"),
            "not-listed".into(),
            pid,
            Duration::ZERO,
        );
        std::thread::sleep(Duration::from_millis(300));
        let alive = other.try_wait().unwrap().is_none();
        kill_group(pid, libc::SIGKILL);
        let _ = other.wait();
        assert!(alive, "an unlisted process group was killed");
    }

    /// A home with a stand-in Chrome that answers each call on its pipe,
    /// as `tests/host.rs`'s does, and an agent's workspace with a profile
    /// folder in it.
    fn stand_in(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt as _;
        let root = vilago_core::test_support::scratch(name);
        let home = vilago_core::test_support::short_scratch();
        let dir = home.join("chrome/chrome-1.2.3.4/chrome-linux64");
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("chrome");
        std::fs::write(
            &bin,
            r#"#!/bin/bash
while IFS= read -r -d '' msg <&3; do
  id=$(printf '%s' "$msg" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  printf '{"id":%s,"result":{}}\0' "$id" >&4
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let ws = root.join("j1/workspace");
        let profile = ws.join(".tmp/agent-browser-chrome-1");
        std::fs::create_dir_all(&profile).unwrap();
        (home, ws, profile)
    }

    /// **A start whose turn ends just before it's listed leaves nothing**
    /// (the final review of PR 2a, I2): its Chrome is stopped, its folders
    /// removed and its slot given back, and the start says so.
    #[test]
    fn a_start_whose_turn_ends_just_before_listing_leaves_nothing() {
        let (home, ws, profile) = stand_in("host-ends-at-listing");
        let h = home.clone();
        *BEFORE_LISTING.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((home.clone(), Box::new(move || end_turn(&h, "t1"))));
        let args = vec![
            format!("--user-data-dir={}", profile.display()),
            "--headless=new".to_string(),
            "--remote-debugging-port=0".to_string(),
            "--no-sandbox".to_string(),
        ];
        let e = start(
            &home,
            Asked {
                instance: "j1",
                turn: "t1",
                workspace: &ws,
                chrome_args: &args,
            },
        )
        .unwrap_err();
        assert!(format!("{e:#}").contains("stopped as it started"), "{e:#}");
        assert!(running(&home).is_empty());
        assert!(
            std::fs::read_dir(home.join("run/chrome"))
                .unwrap()
                .next()
                .is_none(),
            "its folders are gone"
        );
        assert!(
            !starting().iter().any(|(h, t)| *h == home && t == "t1"),
            "its slot is given back"
        );
    }

    /// **An ended turn is remembered for `ENDED_FOR`, no longer** (deploy's
    /// review of #1146, M4): an old record left unpruned doesn't count.
    #[test]
    fn an_ended_turn_is_forgotten_after_ended_for() {
        let home = PathBuf::from("/no/such/home-ended-for");
        let Some(long_ago) =
            std::time::Instant::now().checked_sub(ENDED_FOR + Duration::from_secs(1))
        else {
            eprintln!("this machine hasn't been up ENDED_FOR: not run");
            return;
        };
        let _live = lock();
        ended().push((home.clone(), "old".to_string(), long_ago));
        assert!(!has_ended(&home, "old"));
    }

    /// [`stand_in`], whose stand-in stays once its pipe closes, so only a
    /// stop ends it (#1835): a relay's end alone doesn't.
    fn stand_in_staying(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let (home, ws, profile) = stand_in(name);
        std::fs::write(
            home.join("chrome/chrome-1.2.3.4/chrome-linux64/chrome"),
            r#"#!/bin/bash
while IFS= read -r -d '' msg <&3; do
  id=$(printf '%s' "$msg" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  printf '{"id":%s,"result":{}}\0' "$id" >&4
done
sleep 60
"#,
        )
        .unwrap();
        (home, ws, profile)
    }

    /// agent-browser's arguments for a profile folder.
    fn agent_args(profile: &Path) -> Vec<String> {
        vec![
            format!("--user-data-dir={}", profile.display()),
            "--headless=new".to_string(),
            "--remote-debugging-port=0".to_string(),
            "--no-sandbox".to_string(),
        ]
    }

    fn start_in(home: &Path, ws: &Path, profile: &Path, turn: &str) -> Result<Started> {
        start(
            home,
            Asked {
                instance: "yuki/j1",
                turn,
                workspace: ws,
                chrome_args: &agent_args(profile),
            },
        )
    }

    fn alive(pid: i32) -> bool {
        unsafe { libc::kill(pid, 0) == 0 }
    }

    /// `ok`, within 20 seconds, or the test fails saying `what`.
    fn until(what: &str, mut ok: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while !ok() {
            assert!(std::time::Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Every file under `home` but a Chrome's own folders, with what it holds.
    fn kept(home: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        fn walk(d: &Path, home: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.starts_with(home.join("run/chrome")) {
                    continue;
                }
                if p.is_dir() {
                    walk(&p, home, out);
                } else {
                    out.push((p.clone(), std::fs::read(&p).unwrap_or_default()));
                }
            }
        }
        let mut out = Vec::new();
        walk(home, home, &mut out);
        out.sort();
        out
    }

    /// **An unused Chrome is stopped, and its turn's next start says why**
    /// (#1835): its relay closes the launcher's hold and its Chrome ends, as
    /// a closed hold ends it. agent-browser would start another by itself
    /// and go on in a blank page, so the turn's next start is refused once,
    /// in words agent-browser shows; the one after starts. Another turn's
    /// start isn't refused.
    #[test]
    fn an_unused_chrome_is_stopped_and_the_next_start_says_why() {
        use std::io::{Read as _, Write as _};
        let (home, ws, profile) = stand_in_staying("host-idle");
        IDLE_AFTER
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((home.clone(), Duration::from_secs(2)));
        let s = start_in(&home, &ws, &profile, "t1").unwrap();
        let pid = running(&home)[0].pid;
        // The launcher's hold, as `vilago chrome` holds it.
        let mut hold = std::net::TcpStream::connect(("127.0.0.1", s.port)).unwrap();
        hold.set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        write!(
            hold,
            "GET /vilago/hold/{} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
            s.hold
        )
        .unwrap();
        let mut said = Vec::new();
        let closed = hold.read_to_end(&mut said);
        assert!(closed.is_ok(), "the hold wasn't closed: {closed:?}");
        until("its Chrome is stopped", || {
            running(&home).is_empty() && !alive(pid)
        });
        let other = start_in(&home, &ws, &profile, "t2");
        assert!(other.is_ok(), "another turn's start: {other:?}");
        let e = format!("{:#}", start_in(&home, &ws, &profile, "t1").unwrap_err());
        assert!(
            e.contains("closed after 10 minutes unused") && e.contains("agent-browser open"),
            "{e}"
        );
        assert!(start_in(&home, &ws, &profile, "t1").is_ok(), "once only");
        end_turn(&home, "t1");
        end_turn(&home, "t2");
        until("they end", || running(&home).is_empty());
    }

    /// **A Chrome holding a website login, closed for sitting unused, keeps
    /// what one closed by its turn's end keeps** (#1835): both go by
    /// [`stop`], their folders go, and everything else under the home stays
    /// as it was -- the Chrome copy, and a login kept with `site_login`.
    #[test]
    fn an_idle_close_keeps_what_a_turns_end_keeps() {
        let (home, ws, profile) = stand_in_staying("host-idle-keeps");
        // A login kept with `site_login keep`, as `sites` keeps it.
        let session = home.join("config/yuki/site/l1/session");
        std::fs::create_dir_all(session.parent().unwrap()).unwrap();
        std::fs::write(&session, r#"[{"name":"sid"}]"#).unwrap();
        let before = kept(&home);
        IDLE_AFTER
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((home.clone(), Duration::from_millis(1500)));
        let c = Cookie {
            name: "sid".into(),
            value: "v".into(),
            domain: "login.example.com".into(),
            path: "/".into(),
            secure: true,
            http_only: true,
            same_site: None,
            expires: None,
        };
        for turn in ["ends", "idles"] {
            start_in(&home, &ws, &profile, turn).unwrap();
            load_session(&home, "yuki/j1", turn, std::slice::from_ref(&c)).unwrap();
        }
        assert!(running(&home).iter().all(|r| r.holds_session));
        end_turn(&home, "ends");
        until("the turn's end stops its Chrome", || {
            running(&home).iter().all(|r| r.turn != "ends")
        });
        assert_eq!(kept(&home), before, "after the turn's end");
        until("the unused one is stopped", || running(&home).is_empty());
        assert_eq!(kept(&home), before, "after the idle close");
        until("both Chromes' folders are gone", || {
            std::fs::read_dir(home.join("run/chrome"))
                .unwrap()
                .next()
                .is_none()
        });
    }

    /// **Ending a person's sessions ends only their session-holding
    /// Chromes** (2c: a login removed): another person's, and one of theirs
    /// holding none, run on.
    #[test]
    fn ending_a_persons_sessions_ends_only_their_session_holding_chromes() {
        let (home, ws, profile) = stand_in("host-end-sessions");
        let root = home.parent().unwrap().to_path_buf();
        let start_for = |instance: &str, turn: &str, ws: &Path, profile: &Path| {
            std::fs::create_dir_all(profile).unwrap();
            let args = vec![
                format!("--user-data-dir={}", profile.display()),
                "--headless=new".to_string(),
                "--remote-debugging-port=0".to_string(),
                "--no-sandbox".to_string(),
            ];
            start(
                &home,
                Asked {
                    instance,
                    turn,
                    workspace: ws,
                    chrome_args: &args,
                },
            )
            .unwrap();
        };
        start_for("yuki/j1", "yuki/j1 t1", &ws, &profile);
        let sam = root.join("s1/workspace");
        start_for(
            "sam/s1",
            "sam/s1 t2",
            &sam,
            &sam.join(".tmp/agent-browser-chrome-1"),
        );
        let j2 = root.join("j2/workspace");
        start_for(
            "yuki/j2",
            "yuki/j2 t3",
            &j2,
            &j2.join(".tmp/agent-browser-chrome-1"),
        );
        let c = Cookie {
            name: "sid".into(),
            value: "v".into(),
            domain: "login.example.com".into(),
            path: "/".into(),
            secure: true,
            http_only: true,
            same_site: None,
            expires: None,
        };
        load_session(&home, "yuki/j1", "yuki/j1 t1", std::slice::from_ref(&c)).unwrap();
        load_session(&home, "sam/s1", "sam/s1 t2", &[c]).unwrap();
        assert_eq!(end_sessions_of(&home, "yuki"), 1);
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while running(&home).iter().any(|r| r.turn == "yuki/j1 t1") {
            assert!(
                std::time::Instant::now() < deadline,
                "Yuki's session-holding Chrome ended"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        let left: Vec<String> = running(&home).into_iter().map(|r| r.turn).collect();
        for r in running(&home) {
            stop(&home, &r.id);
        }
        assert!(
            left.contains(&"sam/s1 t2".to_string()) && left.contains(&"yuki/j2 t3".to_string()),
            "{left:?}"
        );
    }
}
