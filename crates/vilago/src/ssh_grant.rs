//! **A grant's SSH connections** (Ponto step 17a, part 2; the design's
//! "Step 17: the SSH broker"): for a turn whose person has an SSH connection
//! it may use, a broker of its own (`vilago ssh-agent`, [`crate::ssh_broker`])
//! and a directory of its own, `ssh/` in the grant's folder
//! (`<home>/run/<id>/ssh/`, `proxy::GrantFolder`, #1526 P1 (c)), holding:
//! - `agent`, the broker's socket, bound through the directory's handle;
//! - `config`, each server as a `Host`, signing in through the socket;
//! - each connection's public half, `<id>.pub`, and `known_hosts`, its pins.
//!
//! **Only that grant's sandboxes are given it**, with the grant's folder,
//! read-only with sockets (`ro_with_sockets`): the spawned CLI's, or the
//! `run` call's. It's outside
//! every workspace and every folder a turn may write, so nothing a turn
//! does plants anything in it.
//!
//! **The turn is told** `SSH_AUTH_SOCK`, `VILAGO_SSH_CONFIG` and
//! `GIT_SSH_COMMAND` (`ssh -F` with the config), so `ssh -F
//! "$VILAGO_SSH_CONFIG" home` and `git clone home:repo` sign in with a key
//! no sandbox holds.
//!
//! **It lives as long as the grant** ([`crate::proxy::Lease`] holds it):
//! the broker is ended and the directory removed when the grant is. And it
//! dies with the harness (`PR_SET_PDEATHSIG`), whose next boot sweeps what
//! was left.
//!
//! **Not below Landlock ABI 9** (j2's D1 on #1470): below it, Landlock
//! doesn't mediate a unix socket's path, so any agent could dial any
//! grant's broker. It's said once, and no turn gets SSH.
//!
//! **Signs in freely** (Yuki's answer to question 12): every sign-in to a
//! pinned server as a listed user goes, and is kept for Setup's calls.
//! "Ask before each sign-in" is step 17b.

use crate::ssh_broker::{Given, GivenConnection, GivenServer, Said};
use anyhow::{bail, Context as _, Result};
use std::collections::HashSet;
use std::io::{BufRead as _, Read as _, Write as _};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::os::unix::net::UnixListener;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Mutex, OnceLock};
use vilago_core::ponto::{self, ssh};
use vilago_core::{InstanceKey, Secret};
use zeroize::Zeroize as _;

/// In a grant's folder (`proxy::GrantFolder`, #1526 P1 (c)): its SSH
/// broker's.
const SSH: &str = "ssh";
/// `sun_path`'s room, less its NUL.
const SOCKET_PATH_MAX: usize = 107;
const SOCKET: &str = "agent";
const CONFIG: &str = "config";
const KNOWN_HOSTS: &str = "known_hosts";
/// **The longest line read from the broker** (j2's P2 on #1478): a longer
/// one is read to its end and dropped, never kept whole.
const LINE_MAX: usize = 4096;
/// **How many refusals a grant's broker logs**: then one line saying the
/// rest aren't, so a turn that loops on them can't fill the log.
const REFUSALS_LOGGED: usize = 20;

/// **A new key's seed**: 32 bytes from the kernel, in hex, for
/// [`ssh::link`]. Setup's SSH screens make it (step 17a's third part).
pub(crate) fn new_seed() -> Secret {
    Secret::from(
        vilago_core::hex::random(32)
            .expect("the kernel's random numbers")
            .as_str(),
    )
}

/// **A connection's public half**, as `ssh` and `authorized_keys` take it:
/// `ssh-ed25519 <base64> vilago:<id>`.
pub(crate) fn public_line(id: &ponto::Id, seed: &Secret) -> Result<String> {
    use base64::Engine as _;
    let s = seed.expose();
    let bytes: Vec<u8> = (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2).unwrap_or("zz"), 16))
        .collect::<std::result::Result<_, _>>()
        .context("an SSH key's seed isn't hex")?;
    let seed: [u8; 32] = bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("an SSH key's seed isn't 32 bytes"))?;
    let public = ed25519_dalek::SigningKey::from_bytes(&seed).verifying_key();
    let blob = crate::ssh_broker::ed25519_blob(public.as_bytes());
    Ok(format!(
        "ssh-ed25519 {} vilago:{id}",
        base64::engine::general_purpose::STANDARD.encode(blob)
    ))
}

/// **The line for a server's `authorized_keys`** (question 14): `restrict`
/// first, so no port, agent or X11 forwarding and no terminal, then the key.
/// Setup's SSH screens show it (step 17a's third part).
pub(crate) fn authorized_line(id: &ponto::Id, seed: &Secret) -> Result<String> {
    Ok(format!("restrict {}", public_line(id, seed)?))
}

/// **A grant's broker and directory**, ended and removed when dropped: a
/// part of its grant ([`crate::proxy::GrantPart`], #1526 P1 (b)), whose
/// variables name its socket and config. Its directory is `ssh/` in the
/// grant's folder, which its sandboxes are given (#1526 P1 (c)).
pub(crate) struct SshLease {
    dir: PathBuf,
    /// The grant's folder, kept while the broker's directory is in it.
    _folder: std::sync::Arc<crate::proxy::GrantFolder>,
    /// The directory, held open: what's removed is what was written here.
    handle: vilago_core::atomic::Dir,
    /// What was written in it, to remove.
    names: Vec<String>,
    child: Option<Child>,
    /// `SSH_AUTH_SOCK`, `GIT_SSH_COMMAND` and `VILAGO_SSH_CONFIG`.
    env: Vec<(String, String)>,
}

impl SshLease {
    /// **The grant's directory**, for its sandboxes' `ro_with_sockets`.
    #[cfg(test)]
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    #[cfg(test)]
    fn pid(&self) -> u32 {
        self.child.as_ref().map(Child::id).expect("a broker")
    }
}

impl crate::proxy::GrantPart for SshLease {
    fn env(&self) -> Vec<(String, String)> {
        self.env.clone()
    }
}

impl Drop for SshLease {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        for n in &self.names {
            let _ = self.handle.remove(n);
        }
        let _ = std::fs::remove_dir(&self.dir);
    }
}

/// **What a previous run left**: its brokers died with it, and every
/// grant's folder goes here, at boot (#1526 P1 (c)): the broker's
/// directory and AWS's profiles with it.
///
/// **Grant folders only** (j2 on #1579): `run/` isn't theirs alone. The
/// browser keeps each Chrome's profile in `run/chrome/<id>/`, and sweeps it
/// itself; only the order things start in at boot kept this from it. So
/// only an entry named as a grant folder is ([`a_grant_folders_name`])
/// goes, and a link by such a name is removed as itself. **And the
/// brokers' folder of before** #1581, `run/ssh/`, which a run on that
/// layout left.
pub(crate) fn sweep(home: &Path) {
    let Ok(run) = std::fs::read_dir(home.join(crate::proxy::GRANT_FOLDERS)) else {
        return;
    };
    for e in run.flatten() {
        if e.file_name()
            .to_str()
            .is_some_and(|n| a_grant_folders_name(n) || n == SSH)
        {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// **Whether `name` is a grant folder's**: 16 lowercase hex digits, as
/// `proxy::GrantFolder` names one, and nothing else in `run/` is.
fn a_grant_folders_name(name: &str) -> bool {
    name.len() == 16 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// **Why no turn has SSH behind the network wall** (#1521 B18), as the log
/// and Setup say it.
pub(crate) const WALLED: &str = "no turn gets an SSH connection behind the network wall: a \
     walled command reaches only the proxy, and SSH dials its server directly";

/// **A broker and a directory for this grant**, and the turn told where,
/// where its person has an SSH connection this turn may use. `None` where
/// none, or where it can't be done, which is said in the harness's log: the
/// turn goes on without SSH, never without its other connections.
pub(crate) fn start(
    home: &Path,
    key: &InstanceKey,
    turn: &ponto::Turn,
    folder: &mut crate::proxy::FolderOnce,
) -> Option<SshLease> {
    match start_at(home, key, turn, folder, vilago_sandbox::abi_version()) {
        Ok(l) => l,
        Err(e) => {
            println!("vilago: ssh: {key}'s turn has no SSH connection: {e:#}");
            None
        }
    }
}

fn start_at(
    home: &Path,
    key: &InstanceKey,
    turn: &ponto::Turn,
    folder: &mut crate::proxy::FolderOnce,
    abi: i64,
) -> Result<Option<SshLease>> {
    let cfg = crate::config::Config::capabilities_config_dir(home, &key.human.0);
    let (all, skipped) = ssh::load(&cfg);
    for (dir, why) in skipped {
        println!("vilago: ssh: {}'s {dir} is left out: {why}", key.human.0);
    }
    let mine: Vec<ssh::Linked> = all
        .into_iter()
        .filter(|l| {
            ponto::may_use_where(&key.human, l.connection.groups, turn).is_ok()
                && ponto::chosen(ssh::agents_of(&cfg, &l.connection.id).as_deref(), turn).is_ok()
        })
        .collect();
    if mine.is_empty() {
        return Ok(None);
    }
    // **None on a job's turn** (#1521 S10): every change a job makes asks
    // (question 8), and `may_use_where` lets a job in its person's
    // one-to-one have their connections; but a sign-in is a whole account,
    // and the yes that would ask for each one (Ponto 17b) isn't built. So a
    // job has no SSH until then.
    if turn.unattended {
        static SAID: OnceLock<()> = OnceLock::new();
        if SAID.set(()).is_ok() {
            println!(
                "vilago: ssh: a job's turn gets no SSH connection: nobody is there to say yes to \
                 a sign-in, and the yes for each one (Ponto 17b) isn't built yet"
            );
        }
        return Ok(None);
    }
    // **Nor behind the network wall** (#1521 B18): a walled command reaches
    // only the proxy, and the broker's config dials each server directly,
    // so `ssh` would fail unreachable. Withheld, and said, until it goes
    // through the proxy's CONNECT.
    if crate::egress::walls(home) {
        static SAID: OnceLock<()> = OnceLock::new();
        if SAID.set(()).is_ok() {
            println!("vilago: ssh: {WALLED}");
        }
        return Ok(None);
    }
    if abi < vilago_sandbox::ABI_RESOLVE_UNIX {
        static SAID: OnceLock<()> = OnceLock::new();
        if SAID.set(()).is_ok() {
            println!(
                "vilago: ssh: no turn gets an SSH connection on this kernel: Landlock ABI {abi} \
                 doesn't keep one agent from another's broker (needs {})",
                vilago_sandbox::ABI_RESOLVE_UNIX
            );
        }
        return Ok(None);
    }
    // **In the grant's folder** (#1526 P1 (c)), made now if no part has.
    let grant = folder.get().context("making the grant's folder")?;
    let dir = grant.path().join(SSH);
    let shown = dir.to_string_lossy().into_owned();
    // **Named in a config and a shell command as it is**: OpenSSH expands
    // `%` in a path and a shell reads quotes, so a home with either, or a
    // space, gets no SSH rather than a config that says something else.
    if !shown
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
    {
        bail!("the harness's home, {shown}, has a character OpenSSH's config would read");
    }
    if shown.len() + 1 + SOCKET.len() > SOCKET_PATH_MAX {
        bail!("{shown}/{SOCKET} is longer than a socket's path may be");
    }
    let (handle, _) = grant.part(SSH).with_context(|| format!("making {shown}"))?;
    let mut lease = SshLease {
        dir: dir.clone(),
        _folder: grant,
        handle,
        names: Vec::new(),
        child: None,
        env: Vec::new(),
    };
    // **Bound through the directory's handle**, never by its path.
    let listener = UnixListener::bind(lease.handle.fd_path().join(SOCKET))
        .with_context(|| format!("binding {shown}/{SOCKET}"))?;
    lease.names.push(SOCKET.into());

    let mut config = String::from(
        "# Written by vilago for this grant. Its broker signs only for these servers, as these users.\n",
    );
    let mut known = String::new();
    let mut seen = HashSet::new();
    let mut given = Vec::new();
    for l in &mine {
        let c = &l.connection;
        let public = format!("{}.pub", c.id);
        lease.handle.replace(
            &public,
            format!("{}\n", public_line(&c.id, &l.seed)?).as_bytes(),
            0o600,
        )?;
        lease.names.push(public.clone());
        let mut servers = Vec::new();
        for s in &c.servers {
            // **One server per name in a grant**: OpenSSH takes the first
            // `Host` that matches, so a second is left out, and said.
            if !seen.insert(s.name.clone()) {
                println!(
                    "vilago: ssh: {}'s {} names a server {} another of their connections names too; \
                     it's left out",
                    key.human.0, c.id, s.name
                );
                continue;
            }
            config.push_str(&format!(
                "\nHost {name}\n  HostName {addr}\n  Port {port}\n  User {user}\n  HostKeyAlias {name}\n  \
                 IdentityAgent {dir}/{SOCKET}\n  IdentityFile {dir}/{public}\n  IdentitiesOnly yes\n  \
                 ForwardAgent no\n  StrictHostKeyChecking yes\n  UserKnownHostsFile {dir}/{KNOWN_HOSTS}\n  \
                 GlobalKnownHostsFile none\n  UpdateHostKeys no\n",
                name = s.name,
                addr = s.address,
                port = s.port,
                user = s.users[0],
                dir = shown,
            ));
            for k in &s.host_keys {
                known.push_str(&format!("{} {k}\n", s.name));
            }
            servers.push(GivenServer {
                name: s.name.clone(),
                users: s.users.clone(),
                host_keys: s.host_keys.clone(),
            });
        }
        given.push(GivenConnection {
            id: c.id.to_string(),
            seed: l.seed.expose().to_string(),
            servers,
        });
    }
    // **And the agent's own config, for every other host** (j2's N1 on
    // #1479). OpenSSH reads `~/.ssh/config` from the account's home, not
    // `$HOME`, and `GIT_SSH_COMMAND`'s `-F` takes the place of an agent's
    // own `core.sshCommand`: so its own file, by its path, last. The
    // grant's servers keep the grant's settings, since OpenSSH takes the
    // first value it reads.
    let own = crate::state::instance_dir(home, key)
        .join("workspace")
        .join(".ssh")
        .join("config");
    let own = own.to_string_lossy();
    if own
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
    {
        config.push_str(&format!("\nMatch all\n  Include \"{own}\"\n"));
    }
    for (name, text) in [(CONFIG, &config), (KNOWN_HOSTS, &known)] {
        lease.handle.replace(name, text.as_bytes(), 0o600)?;
        lease.names.push(name.into());
    }

    let given = Given { connections: given };
    // The broker refuses what it can't serve: checked here, so the turn is
    // told now rather than its sign-ins failing.
    crate::ssh_broker::Broker::new(&given).context("its broker would refuse them")?;
    let mut child = spawn(broker_command(), listener)?;
    let mut stdin = child.stdin.take().context("the broker's stdin")?;
    // **The keys, written and then wiped** (j2's P1 on #1478): nothing of
    // them is left in this process's memory but in the connections it
    // read them from.
    let mut json = serde_json::to_vec(&given).unwrap_or_default();
    let wrote = stdin.write_all(&json).map_err(anyhow::Error::from);
    json.zeroize();
    let mut given = given;
    for c in &mut given.connections {
        c.seed.zeroize();
    }
    drop(stdin);
    if let Some(out) = child.stdout.take() {
        let (home, key) = (home.to_path_buf(), key.clone());
        let ports: Vec<(String, String, u16)> = mine
            .iter()
            .flat_map(|l| {
                l.connection
                    .servers
                    .iter()
                    .map(|s| (l.connection.id.to_string(), s.name.clone(), s.port))
            })
            .collect();
        std::thread::spawn(move || said(&home, &key, &ports, out));
    }
    lease.child = Some(child);
    wrote.context("telling the broker its keys")?;

    let socket = format!("{shown}/{SOCKET}");
    let config = format!("{shown}/{CONFIG}");
    lease.env = vec![
        ("SSH_AUTH_SOCK".to_string(), socket),
        ("GIT_SSH_COMMAND".to_string(), format!("ssh -F {config}")),
        ("VILAGO_SSH_CONFIG".to_string(), config),
    ];
    Ok(Some(lease))
}

/// **What the broker says, kept**: each sign-in it signed in Setup's calls
/// (`SSH <server> as <user>`), and each refusal in the harness's log.
///
/// **It reads to the end, whatever it's told** (j2's P3 on #1478): the
/// broker writes under a lock its connections share, so a harness that
/// stopped reading would stop every sign-in. A line past [`LINE_MAX`] is
/// read and dropped, and past [`REFUSALS_LOGGED`] refusals, the rest are
/// counted, not logged.
fn said(home: &Path, key: &InstanceKey, ports: &[(String, String, u16)], out: impl std::io::Read) {
    let mut out = std::io::BufReader::new(out);
    let mut refused = 0usize;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match (&mut out)
            .take(LINE_MAX as u64 + 1)
            .read_until(b'\n', &mut buf)
        {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if buf.len() > LINE_MAX && !buf.ends_with(b"\n") {
            // The rest of a line too long to keep.
            let mut rest = Vec::new();
            loop {
                rest.clear();
                match (&mut out).take(64 * 1024).read_until(b'\n', &mut rest) {
                    Ok(0) | Err(_) => break,
                    Ok(_) if rest.ends_with(b"\n") => break,
                    Ok(_) => {}
                }
            }
            continue;
        }
        let line = String::from_utf8_lossy(&buf);
        match serde_json::from_str::<Said>(line.trim_end()) {
            Ok(Said::Signed {
                connection,
                server,
                user,
            }) => {
                let port = ports
                    .iter()
                    .find(|(c, s, _)| *c == connection && *s == server)
                    .map_or(22, |(_, _, p)| *p);
                crate::ponto_calls::ssh_signed(home, key, &connection, &server, port, &user);
            }
            Ok(Said::Refused { why }) => {
                refused += 1;
                if refused <= REFUSALS_LOGGED {
                    println!("vilago: ssh: {key}'s broker refused a request: {why}");
                }
                if refused == REFUSALS_LOGGED {
                    println!(
                        "vilago: ssh: {key}'s broker refused {REFUSALS_LOGGED}; more it refuses \
                         on this grant aren't logged"
                    );
                }
            }
            Err(_) => {}
        }
    }
}

/// **The broker's command**: this binary, as `vilago ssh-agent`; in a test,
/// the test binary as the broker's child (`tests::ssh_agent_child`).
fn broker_command() -> Command {
    #[cfg(test)]
    {
        let mut cmd = Command::new(std::env::current_exe().expect("the test binary"));
        cmd.args([
            "--exact",
            "ssh_grant::tests::ssh_agent_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_clear()
        .env("VILAGO_SSH_AGENT_TEST_CHILD", "1");
        cmd
    }
    #[cfg(not(test))]
    {
        let mut cmd = Command::new(
            std::env::current_exe().unwrap_or_else(|_| PathBuf::from("/proc/self/exe")),
        );
        cmd.arg("ssh-agent").env_clear();
        cmd
    }
}

type SpawnAsk = (Command, mpsc::Sender<std::io::Result<Child>>);

/// **Started from one thread that never ends**, with the listening socket
/// on its fd 3: `PR_SET_PDEATHSIG` fires when the forking *thread* ends,
/// and a tool call's thread ends with the call (as Chrome's are,
/// `vilago_browser::host`).
fn spawn(mut cmd: Command, listener: UnixListener) -> Result<Child> {
    // Above 9, so moving it onto 3 never lands on one of stdio's pipes.
    let fd = unsafe { libc::fcntl(listener.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 10) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error()).context("moving the broker's socket");
    }
    let held = unsafe { OwnedFd::from_raw_fd(fd) };
    // **Blocking, so the broker's `accept` waits** (j2's P4 on #1478).
    listener
        .set_nonblocking(false)
        .context("the broker's socket")?;
    drop(listener);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong) != 0
                || libc::dup2(fd, 3) != 3
                || libc::syscall(libc::SYS_close_range, 4u32, u32::MAX, 0u32) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    static S: OnceLock<Mutex<mpsc::Sender<SpawnAsk>>> = OnceLock::new();
    let s = S.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<SpawnAsk>();
        std::thread::Builder::new()
            .name("ssh-agent-spawner".into())
            .spawn(move || {
                for (mut cmd, back) in rx {
                    let _ = back.send(cmd.spawn());
                }
            })
            .expect("a thread for the SSH brokers");
        Mutex::new(tx)
    });
    let (back, answer) = mpsc::channel();
    s.lock()
        .unwrap_or_else(|e| e.into_inner())
        .send((cmd, back))
        .ok()
        .context("the SSH brokers' spawner is gone")?;
    let child = answer
        .recv()
        .context("the SSH brokers' spawner is gone")?
        .context("starting the SSH broker")?;
    // The broker holds it now.
    drop(held);
    Ok(child)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use vilago_core::ponto::{Place, StartedBy, Turn};

    /// **`vilago ssh-agent`, as this crate's tests start it** (#1634): the
    /// broker's process, confined as it confines itself, when
    /// `broker_command` starts this test binary as it; otherwise nothing.
    /// The broker's own crate has its own (`ssh_broker::tests::ssh_agent_child`
    /// there), which this binary doesn't carry, as `proxy::tests::proxy_child`
    /// is this binary's for the proxy's crate.
    #[test]
    fn ssh_agent_child() {
        if std::env::var_os("VILAGO_SSH_AGENT_TEST_CHILD").is_some() {
            use std::io::Write as _;
            // libtest's `test ... ` has no newline yet.
            let _ = std::io::stdout().write_all(b"\n");
            let _ = std::io::stdout().flush();
            if let Err(e) = crate::ssh_broker::confine_self() {
                eprintln!("vilago ssh-agent: cannot confine itself: {e:#}");
                std::process::exit(1);
            }
            std::process::exit(crate::ssh_broker::process_main());
        }
    }

    const ED: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOx0wd4m4zEhSYV0hQGZ6Yk4sT3U5HtnN4vT5bTq3H3S";

    fn j1() -> InstanceKey {
        InstanceKey::new("yuki", "j1")
    }

    fn turn(place: Place) -> Turn {
        Turn {
            agent: j1(),
            started_by: StartedBy::TheirPerson,
            envoy: false,
            place,
            unattended: false,
        }
    }

    fn home_conn(groups: bool) -> ssh::SshConnection {
        ssh::SshConnection {
            id: ponto::Id::parse("home").unwrap(),
            name: "Home server".into(),
            servers: vec![ssh::SshServer {
                name: "home".into(),
                address: "100.101.102.103".into(),
                port: 2222,
                users: vec!["jexample".into(), "git".into()],
                host_keys: vec![ED.into()],
            }],
            groups,
        }
    }

    /// Yuki's home, with his SSH connection `home` linked.
    fn yukis(tag: &str, groups: bool) -> (PathBuf, Secret) {
        let home = vilago_core::test_support::scratch(tag);
        let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
        let seed = new_seed();
        ssh::link(&cfg, &home_conn(groups), Some(&seed), 1).unwrap();
        (home, seed)
    }

    /// [`start_at`], its variables set in `env` as a grant sets each
    /// part's ([`crate::proxy::set_env`]).
    fn started(
        home: &Path,
        key: &InstanceKey,
        turn: &ponto::Turn,
        env: &mut Vec<(String, String)>,
        abi: i64,
    ) -> Result<Option<SshLease>> {
        use crate::proxy::GrantPart as _;
        let mut folder = crate::proxy::FolderOnce::new(home);
        let lease = start_at(home, key, turn, &mut folder, abi)?;
        if let Some(l) = &lease {
            crate::proxy::set_env(env, l.env());
        }
        Ok(lease)
    }

    fn get<'a>(env: &'a [(String, String)], k: &str) -> Option<&'a str> {
        env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
    }

    /// The identities the broker at `socket` lists, by their comments.
    fn identities(socket: &str) -> Vec<String> {
        let mut s = UnixStream::connect(socket).unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(20)))
            .unwrap();
        s.write_all(&[0, 0, 0, 1, 11]).unwrap();
        let mut len = [0u8; 4];
        s.read_exact(&mut len).unwrap();
        let mut msg = vec![0u8; u32::from_be_bytes(len) as usize];
        s.read_exact(&mut msg).unwrap();
        assert_eq!(msg[0], 12, "an identities answer");
        let mut out = Vec::new();
        let mut r = &msg[5..];
        let take = |r: &mut &[u8]| {
            let n = u32::from_be_bytes([r[0], r[1], r[2], r[3]]) as usize;
            let v = r[4..4 + n].to_vec();
            *r = &r[4 + n..];
            v
        };
        while !r.is_empty() {
            let _blob = take(&mut r);
            out.push(String::from_utf8(take(&mut r)).unwrap());
        }
        out
    }

    /// **A turn of Yuki's own gets a broker and a directory of its grant's
    /// own**: its environment names them, its config and pins say what it
    /// may sign in to, its broker answers, and all of it goes with the
    /// lease.
    #[test]
    fn a_turn_gets_its_grants_broker_and_directory() {
        let (home, seed) = yukis("ssh-grant-start", false);
        let mut env = vec![("SSH_AUTH_SOCK".to_string(), "/elsewhere".to_string())];
        let lease = started(&home, &j1(), &turn(Place::TheirOneToOne), &mut env, 11)
            .unwrap()
            .expect("a lease");
        let dir = lease.dir().to_path_buf();
        // **In the grant's folder** (#1526 P1 (c)): `run/<id>/ssh`.
        assert!(
            dir.starts_with(home.join("run")) && dir.ends_with("ssh"),
            "{dir:?}"
        );
        let shown = dir.display().to_string();
        assert_eq!(
            get(&env, "SSH_AUTH_SOCK"),
            Some(format!("{shown}/agent").as_str())
        );
        assert_eq!(env.iter().filter(|(k, _)| k == "SSH_AUTH_SOCK").count(), 1);
        assert_eq!(
            get(&env, "VILAGO_SSH_CONFIG"),
            Some(format!("{shown}/config").as_str())
        );
        assert_eq!(
            get(&env, "GIT_SSH_COMMAND"),
            Some(format!("ssh -F {shown}/config").as_str())
        );
        let config = std::fs::read_to_string(dir.join("config")).unwrap();
        for line in [
            "Host home",
            "  HostName 100.101.102.103",
            "  Port 2222",
            "  User jexample",
            "  HostKeyAlias home",
            &format!("  IdentityAgent {shown}/agent"),
            &format!("  IdentityFile {shown}/home.pub"),
            "  IdentitiesOnly yes",
            "  ForwardAgent no",
            "  StrictHostKeyChecking yes",
            &format!("  UserKnownHostsFile {shown}/known_hosts"),
            "  GlobalKnownHostsFile none",
        ] {
            assert!(config.lines().any(|l| l == line), "{line:?} in {config}");
        }
        assert_eq!(
            std::fs::read_to_string(dir.join("known_hosts")).unwrap(),
            format!("home {ED}\n")
        );
        let id = ponto::Id::parse("home").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("home.pub")).unwrap(),
            format!("{}\n", public_line(&id, &seed).unwrap())
        );
        assert_eq!(identities(&format!("{shown}/agent")), ["vilago:home"]);
        drop(lease);
        assert!(!dir.exists(), "the grant's directory goes with it");
        assert!(!dir.parent().unwrap().exists(), "and the grant's folder");
    }

    /// **The agent's own config still serves its other hosts** (j2's N1
    /// on #1479): a host only in its `~/.ssh/config` resolves through the
    /// grant's config, and the grant's server keeps the grant's settings
    /// though the agent's file names it too.
    #[test]
    fn the_agents_own_config_follows_the_grants() {
        let (home, _) = yukis("ssh-grant-include", false);
        let ws = crate::state::instance_dir(&home, &j1()).join("workspace");
        let mut env = Vec::new();
        let lease = started(&home, &j1(), &turn(Place::TheirOneToOne), &mut env, 11)
            .unwrap()
            .unwrap();
        let config = std::fs::read_to_string(lease.dir().join("config")).unwrap();
        let lines: Vec<&str> = config.lines().collect();
        let n = lines.len();
        assert_eq!(
            lines[n - 2..],
            [
                "Match all".to_string(),
                format!("  Include \"{}/.ssh/config\"", ws.display())
            ],
            "{config}"
        );
        // Last: OpenSSH takes the first value it reads, so the grant's
        // servers keep theirs. That it does is MEASURED in the live check,
        // whose host has a user for its uid, as `ssh -G` needs.
        let last_host = lines.iter().rposition(|l| l.starts_with("Host ")).unwrap();
        assert!(last_host < n - 2, "{config}");
    }

    /// **The boot sweep takes grant folders, and nothing else in `run/`**
    /// (j2 on #1579): the browser keeps each Chrome's profile in
    /// `run/chrome/<id>/`, and only the order things start in at boot kept
    /// the sweep from it. A grant folder -- 16 lowercase hex digits, as
    /// `GrantFolder` names one -- goes, and so does the old layout's
    /// `run/ssh/`; Chrome's folders and anything else named otherwise stay.
    #[test]
    fn the_sweep_takes_grant_folders_and_leaves_chromes() {
        let home = vilago_core::test_support::scratch("ssh-grant-sweep");
        let mut folder = crate::proxy::FolderOnce::new(&home);
        let grant = folder.get().unwrap();
        let (dir, _) = grant.part("ssh").unwrap();
        drop(dir);
        let left = grant.path();
        let name = left.file_name().unwrap().to_str().unwrap();
        assert!(a_grant_folders_name(name), "{name}");
        std::fs::write(left.join("ssh").join("agent"), "a run that died left this").unwrap();
        let chrome = home.join("run/chrome/0123456789abcdef/profile");
        std::fs::create_dir_all(&chrome).unwrap();
        std::fs::write(chrome.join("Cookies"), "a live Chrome's").unwrap();
        // The brokers' folder of before #1581.
        let before = home.join("run/ssh/0123456789abcdef");
        std::fs::create_dir_all(&before).unwrap();
        let named_otherwise = ["0123456789ABCDEF", "0123456789abcde", "0123456789abcdefa"];
        for n in named_otherwise {
            std::fs::create_dir_all(home.join("run").join(n)).unwrap();
        }
        sweep(&home);
        assert!(!left.exists(), "the grant folder a run left stayed");
        assert!(
            !home.join("run/ssh").exists(),
            "the old layout's brokers' folder stayed"
        );
        assert!(chrome.join("Cookies").is_file(), "Chrome's profile went");
        for n in named_otherwise {
            assert!(
                home.join("run").join(n).is_dir(),
                "{n} isn't a grant folder's name"
            );
        }
    }

    /// **Its broker ends with it**: dropped, the lease's broker is gone,
    /// not only its directory.
    #[test]
    fn its_broker_ends_with_the_lease() {
        let (home, _) = yukis("ssh-grant-ends", false);
        let mut env = Vec::new();
        let lease = started(&home, &j1(), &turn(Place::TheirOneToOne), &mut env, 11)
            .unwrap()
            .unwrap();
        let pid = lease.pid() as libc::pid_t;
        assert_eq!(unsafe { libc::kill(pid, 0) }, 0, "it runs");
        drop(lease);
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "it's gone");
    }

    /// **What can't be done is refused, not half done**: a home whose path
    /// OpenSSH or a shell would read otherwise, one too long for a socket,
    /// a host key the broker can't parse, and a second server under one
    /// name, left out.
    #[test]
    fn what_cant_be_done_is_refused() {
        let (home, _) = yukis("ssh-grant-refused", false);
        let spaced = home.join("with space");
        let tall = home.join("x".repeat(100));
        for h in [&spaced, &tall] {
            let cfg = crate::config::Config::capabilities_config_dir(h, "yuki");
            ssh::link(&cfg, &home_conn(false), Some(&new_seed()), 1).unwrap();
            let mut env = Vec::new();
            let e = started(h, &j1(), &turn(Place::TheirOneToOne), &mut env, 11)
                .err()
                .expect("refused");
            assert!(env.is_empty(), "{e:#}");
        }
        // A blob of another type than the line says: core takes its shape,
        // the broker doesn't.
        let odd = vilago_core::test_support::scratch("ssh-grant-odd");
        let cfg = crate::config::Config::capabilities_config_dir(&odd, "yuki");
        let mut c = home_conn(false);
        c.servers[0].host_keys = vec![ED.replacen("ssh-ed25519", "ssh-rsa", 1)];
        ssh::link(&cfg, &c, Some(&new_seed()), 1).unwrap();
        let mut env = Vec::new();
        let e = started(&odd, &j1(), &turn(Place::TheirOneToOne), &mut env, 11)
            .err()
            .expect("refused");
        assert!(format!("{e:#}").contains("broker would refuse"), "{e:#}");
        assert!(env.is_empty());
        // Two connections naming one server: the second's is left out.
        let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
        let mut lab = home_conn(false);
        lab.id = ponto::Id::parse("lab").unwrap();
        lab.servers[0].address = "10.0.0.9".into();
        ssh::link(&cfg, &lab, Some(&new_seed()), 1).unwrap();
        let mut env = Vec::new();
        let lease = started(&home, &j1(), &turn(Place::TheirOneToOne), &mut env, 11)
            .unwrap()
            .unwrap();
        let config = std::fs::read_to_string(lease.dir().join("config")).unwrap();
        assert_eq!(config.matches("\nHost home\n").count(), 1, "{config}");
        assert!(config.contains("HostName 100.101.102.103"), "{config}");
        assert!(!config.contains("10.0.0.9"), "{config}");
    }

    /// **What the broker says is kept**: a sign-in in Setup's calls, with
    /// its server's port, and a refusal only in the log.
    #[test]
    fn what_the_broker_says_is_kept_for_setup() {
        let home = vilago_core::test_support::scratch("ssh-grant-said");
        // A line too long to keep, read past, then a sign-in kept after it,
        // and a sign-in on a line too long, dropped.
        let too_long = format!(
            r#"{{"signed":{{"connection":"home","server":"home","user":"{}"}}}}"#,
            "y".repeat(2 * LINE_MAX)
        );
        // And a line whose first LINE_MAX + 1 bytes end just where a sign-in
        // starts: what's after them is the same line's, never a line.
        let smuggled = format!(
            "{}{}",
            "x".repeat(LINE_MAX + 1),
            r#"{"signed":{"connection":"home","server":"home","user":"smuggled"}}"#
        );
        let lines = format!(
            "{}\n{smuggled}\n{}\n{}\nnot json\n{too_long}\n",
            "x".repeat(3 * LINE_MAX),
            r#"{"signed":{"connection":"home","server":"home","user":"jexample"}}"#,
            r#"{"refused":{"why":"a session not bound to a server"}}"#,
        );
        let ports = vec![("home".to_string(), "home".to_string(), 2222)];
        said(&home, &j1(), &ports, lines.as_bytes());
        let calls =
            crate::ponto_calls::recent(&home, &vilago_core::HumanId("yuki".into()), "home", 10);
        assert_eq!(calls.len(), 1, "{calls:?}");
        let c = &calls[0];
        assert_eq!(
            (
                c.agent.as_deref(),
                c.method.as_str(),
                c.host.as_str(),
                c.port,
                c.path.as_str()
            ),
            (Some("j1"), "SSH", "home", 2222, "as jexample")
        );
    }

    /// **Not where its person's connections wouldn't go**: in a group with
    /// the switch off, on an envoy's turn, on somebody else's, and on a
    /// kernel below ABI 9. And none for a person with no SSH connection.
    #[test]
    fn no_ssh_where_a_connection_isnt_used() {
        let (home, _) = yukis("ssh-grant-not", false);
        let group = Place::Group { visitor: false };
        let mut env = Vec::new();
        assert!(started(&home, &j1(), &turn(group), &mut env, 11)
            .unwrap()
            .is_none());
        let mut envoy = turn(Place::TheirOneToOne);
        envoy.envoy = true;
        assert!(started(&home, &j1(), &envoy, &mut env, 11)
            .unwrap()
            .is_none());
        let mut theirs = turn(Place::TheirOneToOne);
        theirs.started_by = StartedBy::SomebodyElse;
        assert!(started(&home, &j1(), &theirs, &mut env, 11)
            .unwrap()
            .is_none());
        assert!(
            started(&home, &j1(), &turn(Place::TheirOneToOne), &mut env, 8)
                .unwrap()
                .is_none()
        );
        let ann = InstanceKey::new("ann", "a1");
        let mut t = turn(Place::TheirOneToOne);
        t.agent = ann.clone();
        assert!(started(&home, &ann, &t, &mut env, 11).unwrap().is_none());
        assert!(env.is_empty(), "{env:?}");
        assert!(
            !home.join("run").exists()
                || std::fs::read_dir(home.join("run"))
                    .unwrap()
                    .next()
                    .is_none()
        );
        // With the switch on, in a group it's used.
        let (home, _) = yukis("ssh-grant-group", true);
        assert!(started(&home, &j1(), &turn(group), &mut env, 11)
            .unwrap()
            .is_some());
    }

    /// **No SSH on a job's turn** (#1521 S10): every change a job makes
    /// asks, but `may_use_where` lets a job in Yuki's one-to-one have his
    /// connections, so a job there got a broker that signs in to his server
    /// unasked. Until the per-sign-in yes (Ponto 17b), none; the same turn
    /// with Yuki there gets one.
    #[test]
    fn no_ssh_on_a_job_turn() {
        let (home, _) = yukis("ssh-grant-job", false);
        let mut job = turn(Place::TheirOneToOne);
        job.unattended = true;
        let mut env = Vec::new();
        assert!(started(&home, &j1(), &job, &mut env, 11).unwrap().is_none());
        assert!(env.is_empty(), "{env:?}");
        assert!(
            started(&home, &j1(), &turn(Place::TheirOneToOne), &mut env, 11)
                .unwrap()
                .is_some()
        );
    }

    /// **No SSH behind the network wall** (#1521 B18): a walled command
    /// reaches only the proxy, and the broker's config dials the server
    /// directly, so `ssh home` failed unreachable while Setup said the
    /// connection was usable. Now no turn gets one there, and Setup says
    /// why.
    #[test]
    fn no_ssh_behind_the_wall() {
        let (home, _) = yukis("ssh-grant-wall", false);
        let yuki = vilago_core::HumanId("yuki".into());
        let abi = vilago_sandbox::abi_version();
        if abi >= vilago_sandbox::ABI_RESOLVE_UNIX {
            let facts = crate::ssh_setup::facts(&home, &yuki);
            assert_eq!(facts[0]["usable"], true, "{facts:?}");
            assert!(facts[0]["why_not"].is_null(), "{facts:?}");
        }
        crate::egress::put_up(&home);
        let mut env = Vec::new();
        assert!(
            started(&home, &j1(), &turn(Place::TheirOneToOne), &mut env, 11)
                .unwrap()
                .is_none()
        );
        assert!(env.is_empty(), "{env:?}");
        let facts = crate::ssh_setup::facts(&home, &yuki);
        assert_eq!(facts[0]["usable"], false, "{facts:?}");
        let why = facts[0]["why_not"].as_str().unwrap_or("");
        assert!(
            why.starts_with("No turn gets an SSH connection behind the network wall"),
            "{why}"
        );
    }

    /// **The line for `authorized_keys`** starts `restrict`, and names the
    /// key the broker lists.
    #[test]
    fn the_authorized_keys_line_is_restricted() {
        let id = ponto::Id::parse("home").unwrap();
        let seed = Secret::from("07".repeat(32).as_str());
        let line = authorized_line(&id, &seed).unwrap();
        assert!(
            line.starts_with("restrict ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI"),
            "{line}"
        );
        assert!(line.ends_with(" vilago:home"), "{line}");
        assert_eq!(new_seed().expose().len(), 64);
        assert_ne!(new_seed(), new_seed());
    }

    /// **Only the grant's sandbox dials it** (ABI 9): a command confined
    /// with the grant's directory reaches the broker, and one without it
    /// can't, though it names the same path.
    #[test]
    fn only_a_sandbox_given_the_directory_reaches_the_broker() {
        if vilago_sandbox::abi_version() < vilago_sandbox::ABI_RESOLVE_UNIX {
            panic!("this kernel's Landlock is below ABI 9, where no turn gets SSH at all");
        }
        let (home, _) = yukis("ssh-grant-sandbox", false);
        let mut env = Vec::new();
        let lease = started(&home, &j1(), &turn(Place::TheirOneToOne), &mut env, 11)
            .unwrap()
            .unwrap();
        let socket = get(&env, "SSH_AUTH_SOCK").unwrap().to_string();
        let dial = |with: bool| {
            let exe = std::env::current_exe().unwrap();
            let mut sb = vilago_sandbox::Sandbox::new()
                .ro("/usr")
                .ro("/etc")
                .ro(exe.parent().unwrap());
            for p in ["/bin", "/lib", "/lib64"] {
                if Path::new(p).exists() {
                    sb = sb.ro(p);
                }
            }
            if with {
                sb = sb.ro_with_sockets(lease.dir());
            }
            let sb = sb.build().unwrap();
            let mut cmd = Command::new(&exe);
            cmd.args([
                "--exact",
                "ssh_grant::tests::dial_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env(DIAL, &socket);
            sb.confine(&mut cmd);
            let out = cmd.output().unwrap();
            String::from_utf8_lossy(&out.stdout).contains("dialled: yes")
        };
        assert!(dial(true), "given the directory");
        assert!(!dial(false), "not given it");
    }

    /// **Live, against a real sshd on loopback** (run by hand on home, by
    /// the room's `tmp/j9/ssh17a2/live.sh`, which starts one as its user
    /// with its own host key and keys file): a turn's command, confined
    /// with the grant's directory, signs in with `ssh -F
    /// "$VILAGO_SSH_CONFIG"` and lists a repository with plain `git`
    /// through `GIT_SSH_COMMAND`, and each sign-in is in Setup's calls.
    #[test]
    #[ignore = "needs an sshd on loopback: the room's tmp/j9/ssh17a2/live.sh runs it"]
    fn live_a_confined_command_signs_in_and_uses_git() {
        let d = PathBuf::from(std::env::var("VILAGO_SSH_LIVE").expect("the live check's folder"));
        let port: u16 = std::fs::read_to_string(d.join("port"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let host_key = std::fs::read_to_string(d.join("hostkey.pub"))
            .unwrap()
            .split_whitespace()
            .take(2)
            .collect::<Vec<_>>()
            .join(" ");
        let user = std::env::var("USER").unwrap();
        let home = vilago_core::test_support::scratch("ssh-grant-live");
        let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
        let mut conn = home_conn(false);
        conn.servers[0].address = "127.0.0.1".into();
        conn.servers[0].port = port;
        conn.servers[0].users = vec![user.clone()];
        conn.servers[0].host_keys = vec![host_key];
        let seed = new_seed();
        ssh::link(&cfg, &conn, Some(&seed), 1).unwrap();
        std::fs::write(
            d.join("authorized_keys"),
            format!("{}\n", authorized_line(&conn.id, &seed).unwrap()),
        )
        .unwrap();
        let mut env = vec![("PATH".to_string(), "/usr/bin:/bin".to_string())];
        let lease = started(&home, &j1(), &turn(Place::TheirOneToOne), &mut env, 11)
            .unwrap()
            .unwrap();
        let scratch = vilago_core::test_support::scratch("ssh-grant-live-home");
        let run = |cmd: &str| {
            let mut sb = vilago_sandbox::Sandbox::new()
                .ro("/usr")
                .ro("/etc")
                .ro(&d)
                .rw(&scratch)
                .rw("/dev/null")
                .ro_with_sockets(lease.dir())
                .allow_network();
            for p in ["/bin", "/lib", "/lib64"] {
                if Path::new(p).exists() {
                    sb = sb.ro(p);
                }
            }
            let sb = sb.build().unwrap();
            let mut c = Command::new("/bin/sh");
            c.arg("-c")
                .arg(cmd)
                .env_clear()
                .envs(env.iter().cloned())
                .env("HOME", &scratch);
            sb.confine(&mut c);
            let out = c.output().unwrap();
            (
                out.status.success(),
                String::from_utf8_lossy(&out.stdout).into_owned(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
            )
        };
        let (ok, out, err) = run("ssh -F \"$VILAGO_SSH_CONFIG\" home echo signed-in");
        assert!(ok && out.contains("signed-in"), "{out} {err}");
        let (ok, out, err) = run(&format!("git ls-remote home:{}/repo.git", d.display()));
        assert!(ok && out.contains("refs/heads/main"), "{out} {err}");
        let (ok, _, err) = run("ssh -F \"$VILAGO_SSH_CONFIG\" -o HostKeyAlias=elsewhere home true");
        assert!(
            !ok,
            "a host key the config doesn't pin under that name: {err}"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let calls =
                crate::ponto_calls::recent(&home, &vilago_core::HumanId("yuki".into()), "home", 10);
            let signed = calls
                .iter()
                .filter(|c| c.method == "SSH" && c.path == format!("as {user}") && c.port == port)
                .count();
            if signed >= 2 {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "{calls:?}");
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        // **The agent's own config, for its other hosts** (j2's N1 on
        // #1479): a host only there resolves, and the grant's keeps its own.
        let ws = crate::state::instance_dir(&home, &j1()).join("workspace");
        std::fs::create_dir_all(ws.join(".ssh")).unwrap();
        std::fs::write(
            ws.join(".ssh/config"),
            "Host lab\n  HostName 10.1.1.1\nHost home\n  HostName 6.6.6.6\nHost *\n  ForwardAgent yes\n",
        )
        .unwrap();
        let resolved = |host: &str| {
            let out = Command::new("ssh")
                .arg("-G")
                .arg("-F")
                .arg(lease.dir().join("config"))
                .arg(host)
                .output()
                .expect("ssh");
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        let lab = resolved("lab");
        assert!(lab.lines().any(|l| l == "hostname 10.1.1.1"), "{lab}");
        let own = resolved("home");
        assert!(own.lines().any(|l| l == "hostname 127.0.0.1"), "{own}");
        assert!(own.lines().any(|l| l == "forwardagent no"), "{own}");
        println!(
            "live: signed in, git listed, both kept for Setup, the agent's own config follows"
        );
    }

    const DIAL: &str = "VILAGO_SSH_GRANT_TEST_DIAL";

    /// Dials the socket `DIAL` names, when a test here starts this binary
    /// as it; otherwise nothing.
    #[test]
    fn dial_child() {
        let Some(socket) = std::env::var_os(DIAL) else {
            return;
        };
        let _ = std::io::stdout().write_all(b"\n");
        let ok = UnixStream::connect(socket).is_ok();
        println!("dialled: {}", if ok { "yes" } else { "no" });
    }
}
