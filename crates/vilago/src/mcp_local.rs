//! **A local MCP server, run by the harness** (Ponto step 10a2; the design's
//! "Running it", "The server's grant" and "How long it runs"): a connection
//! of kind `LocalMcp`, started outside every turn in a sandbox of its own
//! and spoken to over its stdio ([`crate::mcp_stdio`]).
//!
//! **Its sandbox** ([`Server::start`]):
//! - it reads its own directory, its runtime's, `/usr` and the install's CA;
//! - it writes only its data directory, `<home>/mcp/<person>/<connection>/`,
//!   which no agent's sandbox is given, and `/dev/null` and `/dev/urandom`;
//! - it sees its own `/proc/<pid>`, never another process's;
//! - **its network is the way out's port and nothing else** (question 18):
//!   Landlock's TCP rule names that one port, and the socket filter refuses
//!   every other kind of socket, so it has no DNS and reaches a host by name
//!   only through the way out;
//! - only on Landlock ABI 9 or later, so it can't dial an agent's sockets.
//!
//! **Its environment is cleared**, then given its `PATH`, its `HOME` and
//! `TMPDIR` in its data directory, the way out's variables with nothing
//! direct, and the values its description names, the connection's
//! placeholder where `{key}` is. Nothing of the harness's or any turn's.
//!
//! **Its grant lives only during a call** ([`Server::call`]): the way out
//! refuses its credentials between calls, and taking the grant back ends
//! whatever it still had open (10a1). A call it doesn't answer in time
//! ends its process too, so nothing it was doing runs on into the next
//! call's grant.
//!
//! **One process per person and connection** (question 19), started on
//! first use, stopped after [`IDLE`] by a timer each use sets (j2's F1 on
//! #1485), and at most [`RUNNING_MAX`] at once. One that died twice in the
//! last minute isn't started a third time. One behind a way out that has
//! since moved is ended and started again, which isn't its dying (F2).

use crate::mcp_stdio::Stdio;
use anyhow::{bail, Context as _, Result};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio as Piped};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use vilago_core::ponto::{self, Description, Kind};
use vilago_core::HumanId;
use vilago_proxy::{Call, CallMode, Grant, HostPort, Secret};

/// **How long a server may sit idle** before it's stopped (question 19).
pub(crate) const IDLE: Duration = Duration::from_secs(600);
/// **The most that run at once on an install**: past it, the one idle
/// longest is stopped first.
const RUNNING_MAX: usize = 8;
/// **A server that died twice within this** isn't started a third time.
const DEATHS_WITHIN: Duration = Duration::from_secs(60);
/// Starting it, `initialize`, and listing its tools.
const START_WITHIN: Duration = Duration::from_secs(30);
/// **The most its private memory may hold** (`RLIMIT_DATA`; j2's N4 on
/// #1477). A server is third-party code running as the harness's user.
/// Not `RLIMIT_AS`: Node reserves address space it never touches, which
/// that would count; this counts what it writes. 10a4 measures it.
const DATA_MAX: u64 = 1 << 30;
/// The most of its stderr kept, in lines a minute, before it's passed over.
const STDERR_LINES: usize = 60;
/// The most of one of its stderr's lines kept, in bytes: the rest is read
/// and dropped, so an endless line costs nothing.
const LINE_KEPT: usize = 300;
/// **The biggest file it may write** (`RLIMIT_FSIZE`; j2's N3 on #1485): a
/// write past it fails, `EFBIG`. What it writes in all isn't bounded yet:
/// that needs a quota or a filesystem of its own.
const FILE_MAX: u64 = 256 << 20;

mod install;
#[cfg(test)]
pub(crate) use install::fake_mise;
pub(crate) use install::install;
pub(crate) use install::{remove as remove_install, tree_hash, COOLDOWN};
mod confined;
mod npm;
#[cfg(test)]
pub(crate) use npm::fake_node;
mod pypi;
#[cfg(test)]
pub(crate) use pypi::fake_python;
mod fetch;
pub(crate) mod mcpb;
pub(crate) mod registry;
pub(crate) mod update;

/// **A connection's program, as installed**: its command, starting from
/// its program's path in its own directory; the values it's given; what
/// runs it, a package's Node or Python, or nothing for a program of its
/// own; and its tree's hash.
pub(crate) struct Installed {
    pub(crate) command: Vec<String>,
    pub(crate) env: std::collections::BTreeMap<String, String>,
    pub(crate) runtime: Option<ponto::Runtime>,
    pub(crate) tree: String,
}

/// **Installs a connection's program in its own directory** (10a3, 10b2,
/// 10b3, 10b4b): a binary through mise, an npm or PyPI package in a sandbox
/// of its own, or an MCPB bundle unpacked in one. `command` and `env` are
/// its description's: a program's name then its arguments, or none for a
/// bundle, whose manifest says.
#[allow(clippy::too_many_arguments)]
pub(crate) fn install_program(
    home: &Path,
    person: &HumanId,
    id: &str,
    b: &ponto::Binary,
    command: &[String],
    env: &std::collections::BTreeMap<String, String>,
    mise: &Path,
    now: bool,
) -> Result<Installed> {
    // **Dependencies a week old** (10b4). Said now, npm takes the newest of
    // every one, since it can't hold back all but the package; uv keeps
    // the week for its dependencies and lets the package alone through.
    let week = install::cooled_since(vilago_core::now());
    let before = (!now).then(|| week.clone());
    let program = command.first().map(String::as_str).unwrap_or_default();
    let with = |(at, rt): (String, Option<ponto::Runtime>)| {
        (
            std::iter::once(at)
                .chain(command.iter().skip(1).cloned())
                .collect(),
            env.clone(),
            rt,
        )
    };
    let (command, env, runtime) = if b.mcpb().is_some() {
        let m = mcpb::install(home, person, id, b, env, mise)?;
        (m.command, m.env, m.runtime)
    } else if b.npm().is_some() {
        let (at, rt) = npm::install(home, person, id, b, program, mise, before.as_deref())?;
        with((at, Some(rt)))
    } else if b.pypi().is_some() {
        let (at, rt) = pypi::install(home, person, id, b, program, mise, Some(&week), now)?;
        with((at, Some(rt)))
    } else {
        with((install(home, person, id, b, program, mise)?, None))
    };
    // **Its tree's hash, kept** (10b4); nothing kept when it can't be read.
    let tree = install::tree_hash(&install_dir(home, person, id)).inspect_err(|_| {
        let _ = install::remove(home, person, id);
    })?;
    Ok(Installed {
        command,
        env,
        runtime,
        tree,
    })
}

/// **Where a connection's server is installed**: its own directory, which it
/// reads and never writes. Setup installs its program there ([`install`]).
/// `id` is the connection's, or an update's folder beside it
/// ([`installed_in`]).
pub(crate) fn install_dir(home: &Path, person: &HumanId, id: &str) -> PathBuf {
    home.join("mcp-servers").join(&person.0).join(id)
}

/// **The folder a connection's server is installed in**: its id, or the
/// folder an update put it in beside that (10b5).
pub(crate) fn installed_in(d: &Description) -> String {
    match &d.kind {
        Kind::LocalMcp { dir: Some(dir), .. } => dir.clone(),
        _ => d.id.to_string(),
    }
}

/// **Its data directory** (the design's): below the home, made through
/// directory handles, since the server writes it.
fn data_rel(person: &HumanId, id: &str) -> PathBuf {
    Path::new("mcp").join(&person.0).join(id)
}

/// **How a server is started**: its program and arguments, what it reads
/// beside `/usr` and the CA, and the values it's given.
#[derive(Clone, Debug)]
pub(crate) struct Launch {
    /// Its own directory, read-only to it.
    pub(crate) dir: PathBuf,
    /// Its program, in `dir` or in `runtime`.
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<String>,
    /// Its runtime's directories, read-only, `bin` of each first on its
    /// `PATH`. None for a binary.
    pub(crate) runtime: Vec<PathBuf>,
    /// The values its description names, its placeholder in.
    pub(crate) env: Vec<(String, String)>,
}

/// **A connection's server, as its description starts it**: its program in
/// its own directory, and `{key}` wherever it's named made the
/// connection's placeholder.
pub(crate) fn launch_of(home: &Path, person: &HumanId, d: &Description) -> Result<Launch> {
    let Kind::LocalMcp {
        command,
        env,
        runtime,
        ..
    } = &d.kind
    else {
        bail!("{} isn't a local MCP server", d.name);
    };
    let ph = d.placeholder();
    let placed = |s: &str| s.replace(ponto::KEY_HERE, &ph);
    // **A shared server's install is everyone's** (#1830), whichever
    // person's instance this is.
    let owner = crate::ponto_shared::owner_of(home, person, d.id.as_str());
    let dir = install_dir(home, &owner, &installed_in(d));
    let program = command.first().context("its command is empty")?;
    let args = command[1..].iter().map(|a| placed(a));
    // **A package's script, run by its runtime** (10b2, 10b3): never by
    // its `#!`. An npm package's by its Node; a PyPI package's by its
    // environment's Python, a link to its runtime's, so that it finds the
    // packages installed beside it.
    let (program, args, runtime) = match runtime {
        Some(rt) => {
            let r = npm::runtime_dir(home, rt);
            let script = dir.join(program).to_string_lossy().into_owned();
            let run = match rt.tool.as_str() {
                "python" => dir.join(pypi::VENV).join("bin/python"),
                _ => r.join("bin/node"),
            };
            (run, std::iter::once(script).chain(args).collect(), vec![r])
        }
        None => (dir.join(program), args.collect(), Vec::new()),
    };
    Ok(Launch {
        program,
        dir,
        args,
        runtime,
        env: env.iter().map(|(k, v)| (k.clone(), placed(v))).collect(),
    })
}

/// **Whether this kernel confines a server, and its install** (j2's N1 on
/// #1490): Landlock at ABI 9 or later. Below it, either could dial any
/// agent's sockets by path.
fn confinable(home: &Path) -> Result<()> {
    #[cfg(test)]
    let abi = crate::mcp_local::stand_ins(home)
        .abi
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(home)
        .copied()
        .unwrap_or_else(vilago_sandbox::abi_version);
    #[cfg(not(test))]
    let abi = {
        let _ = home;
        vilago_sandbox::abi_version()
    };
    if abi < vilago_sandbox::ABI_RESOLVE_UNIX {
        bail!(
            "a local MCP server runs only where Landlock is at ABI {} or later, and this \
             kernel's is {abi}: below it, a server could dial any agent's sockets",
            vilago_sandbox::ABI_RESOLVE_UNIX
        );
    }
    Ok(())
}

/// **The entries a server's call carries.** None for one that takes no key
/// (Ponto step 10c2): its key is the harness's own and goes nowhere, and an
/// entry needs a host, which it may not name. Otherwise its connection's,
/// with **a listed server's reads** (Ponto 10d): today's catalog's, never
/// its description's, and only where it's the server they were measured on
/// ([`ponto::catalog::local_reads`]).
fn call_entries(d: &Description, secret: &vilago_core::Secret) -> Vec<vilago_proxy::Entry> {
    if d.keyless() {
        return Vec::new();
    }
    let mut e = crate::proxy::entry_of(d, secret);
    if let Some(Ok(l)) = ponto::catalog::local_reads(d) {
        for r in l.reads {
            match r.keys {
                None => e.reads.push(r.route.to_string()),
                Some(keys) => e.reads_with_keys.push(vilago_proxy::KeyedRead {
                    route: r.route.to_string(),
                    keys: keys.iter().map(|k| k.to_string()).collect(),
                }),
            }
        }
    }
    vec![e]
}

/// **Where a server's call may reach besides its hosts**, from its
/// description.
fn call_of(d: &Description, mode: CallMode) -> Call {
    let (mut reach, any_host): (Vec<HostPort>, bool) = match &d.kind {
        Kind::LocalMcp {
            reach, any_host, ..
        } => (
            reach
                .iter()
                .filter_map(|r| ponto::local_mcp_reach(r).ok())
                .map(|(h, port)| HostPort {
                    host: h.as_str().to_string(),
                    port,
                })
                .collect(),
            *any_host,
        ),
        _ => (Vec::new(), false),
    };
    // **One that takes no key** (Ponto step 10c2) has no key's entry to
    // carry its hosts, so they're its call's to reach, on 443.
    if d.keyless() {
        reach.extend(d.hosts.iter().map(|h| HostPort {
            host: h.as_str().to_string(),
            port: 443,
        }));
    }
    Call {
        mode,
        reach,
        any_host,
    }
}

/// **A server running**: its process, its stdio, and its name and secret on
/// the way out, which its `HTTPS_PROXY` holds for its life.
pub(crate) struct Server {
    /// Taken only as it's dropped, to be reaped.
    child: Option<Child>,
    stdio: Stdio,
    turn: String,
    secret: Secret,
    /// **The harness ended it**, for a call it never answered: not a death.
    ended: std::sync::atomic::AtomicBool,
    /// **The way out it was started behind** (j2's F2 on #1485): its one
    /// port, and its `HTTPS_PROXY`'s.
    way_out: std::net::SocketAddr,
    /// Its data directory, held open as made.
    _data: vilago_core::atomic::Dir,
}

impl Server {
    /// **Starts `launch` for `person`'s connection `id`**, confined as above,
    /// behind the way out as `turn`. Its stdio speaks as `server`.
    pub(crate) fn start(
        home: &Path,
        person: &HumanId,
        id: &str,
        server: &str,
        launch: &Launch,
    ) -> Result<Server> {
        confinable(home)?;
        let (addr, trust) = crate::proxy::way_out(home)
            .context("a local MCP server runs behind the way out, which isn't running")?;
        let rel = data_rel(person, id);
        let data_dir = vilago_core::atomic::make_dirs_beneath(home, &rel)
            .with_context(|| format!("making {}", rel.display()))?;
        let data = home.join(&rel);
        vilago_core::atomic::make_dirs_beneath(home, &rel.join("tmp"))
            .context("making its temp folder")?;
        // **A shared server's instance says so** (j2's review of #1845): its
        // calls are counted as the shared one's, never a person's own.
        let shared =
            if crate::ponto_shared::is_owner(&crate::ponto_shared::owner_of(home, person, id)) {
                crate::ponto_calls::SHARED
            } else {
                ""
            };
        let turn = format!(
            "local.{}.{id}.{shared}{}",
            person.0,
            &crate::proxy::random_hex()[..12]
        );
        let secret = Secret::new(crate::proxy::random_hex());
        let mut sb = vilago_sandbox::Sandbox::new()
            .ro(&launch.dir)
            .ro("/usr")
            .ro(&trust);
        for r in &launch.runtime {
            sb = sb.ro(r);
        }
        // **The system's OpenSSL config, as itself** (Ponto step 10a4): a
        // Node or Python linked to the system's OpenSSL reads it as it
        // starts, and Node won't start when it's refused rather than
        // missing. MEASURED on home: "OpenSSL configuration error ...
        // fopen(/etc/ssl/openssl.cnf) Permission denied". Debian's
        // `/usr/lib/ssl/openssl.cnf` is a link to it. Not `/etc/ssl` whole:
        // its private keys' folder is beside it.
        for p in ["/etc/localtime", "/etc/ssl/openssl.cnf", "/lib", "/lib64"] {
            if Path::new(p).exists() {
                sb = sb.ro(p);
            }
        }
        let sb = sb
            .rw_dir_exact(&data)
            .rw("/dev/null")
            .rw("/dev/urandom")
            .own_proc()
            .connect_tcp(addr.port())
            // **No listening** (j2's F4 on #1485): a `listen()` with no
            // `bind()` would listen on every address at a port the kernel
            // picks, which Landlock's port rule never sees.
            .no_listening()
            .build()
            .context("its sandbox")?;
        let url = format!("http://{turn}:{}@{addr}", secret.expose());
        let mut path: Vec<String> = launch
            .runtime
            .iter()
            .map(|r| r.join("bin").to_string_lossy().into_owned())
            .collect();
        path.push("/usr/bin:/bin".into());
        let mut env: Vec<(String, String)> = vec![
            ("PATH".into(), path.join(":")),
            ("HOME".into(), data.to_string_lossy().into_owned()),
            (
                "TMPDIR".into(),
                data.join("tmp").to_string_lossy().into_owned(),
            ),
            ("LANG".into(), "C.UTF-8".into()),
        ];
        // **Nothing direct**: even loopback goes to the way out, which
        // refuses it.
        env.extend(
            crate::proxy::way_out_vars(&url, "", &trust)
                .into_iter()
                .map(|(k, v)| (k.to_string(), v)),
        );
        for (k, v) in &launch.env {
            if !ponto::local_mcp_reserved(k) {
                env.push((k.clone(), v.clone()));
            }
        }
        let mut cmd = Command::new(&launch.program);
        cmd.args(&launch.args)
            .env_clear()
            .envs(env)
            .current_dir(&data)
            .stdin(Piped::piped())
            .stdout(Piped::piped())
            .stderr(Piped::piped());
        dies_with_the_harness(&mut cmd);
        vilago_sandbox::below_the_harness(&mut cmd);
        sb.confine(&mut cmd);
        let mut child = spawn(cmd).with_context(|| format!("starting {server}"))?;
        // **The gaps, said once** (j2's N4 on #1477, N3 on #1485): no cgroup
        // of its own yet, so what bounds it is its memory's limit and its
        // files', and nothing bounds its disk in all.
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            println!(
                "vilago: local MCP servers run with their private memory capped at {} MiB \
                 (RLIMIT_DATA), each file they write at {} MiB (RLIMIT_FSIZE), and no cgroup \
                 or quota of their own yet, so how many processes one starts, and how much it \
                 writes in all, aren't bounded",
                DATA_MAX >> 20,
                FILE_MAX >> 20
            );
        });
        let stdin = tokio::process::ChildStdin::from_std(child.stdin.take().context("its stdin")?)?;
        let stdout =
            tokio::process::ChildStdout::from_std(child.stdout.take().context("its stdout")?)?;
        let stderr =
            tokio::process::ChildStderr::from_std(child.stderr.take().context("its stderr")?)?;
        // **One limit for all it says** (j2's N1 on #1485): its stderr, its
        // stdout's stray lines and its own messages.
        let who = format!("{}'s {id}", person.0);
        let said = Said::new(move |l| println!("vilago: mcp: {who}: {l}"));
        tokio::spawn(log_stderr(stderr, said.clone()));
        let stdio = Stdio::new(server, stdout, stdin, move |l| said.say(l));
        Ok(Server {
            child: Some(child),
            stdio,
            turn,
            secret,
            ended: Default::default(),
            way_out: addr,
            _data: data_dir,
        })
    }

    /// **Whether it's still there**: its process running, and its stdio
    /// not done with.
    pub(crate) fn alive(&mut self) -> bool {
        !self.ended.load(std::sync::atomic::Ordering::Relaxed)
            && self.child.as_ref().is_some_and(|c| !exited(c.id()))
            && !self.stdio.is_done()
    }

    fn pid(&self) -> u32 {
        self.child.as_ref().map_or(0, Child::id)
    }

    /// **Its tools**, on a grant that reads only (j2's B2 on #1477): a
    /// listing has no card. `initialize` first, when it's just started.
    async fn list(
        &self,
        home: &Path,
        d: &Description,
        secret: &vilago_core::Secret,
        start: bool,
    ) -> Result<Vec<crate::mcp_remote::RemoteTool>> {
        let _lease = self.grant(home, d, secret, CallMode::Reads)?;
        if start {
            self.stdio.start(START_WITHIN).await?;
        }
        self.stdio.tools(START_WITHIN).await
    }

    /// **One call, on a grant for it alone**, in `mode`: taken back when the
    /// call ends, however it ends. One it doesn't answer within `within`
    /// ends its process too.
    #[allow(clippy::too_many_arguments)]
    async fn call(
        &self,
        home: &Path,
        d: &Description,
        secret: &vilago_core::Secret,
        mode: CallMode,
        tool: &str,
        args: &Value,
        within: Duration,
        mut gone: tokio::sync::watch::Receiver<bool>,
    ) -> Result<crate::mcp_remote::Called> {
        let lease = self.grant(home, d, secret, mode)?;
        // **Given up on, it's ended** (j2's B2 on #1477): this future
        // dropped before the answer leaves the guard armed.
        let mut guard = Ender {
            pid: self.pid(),
            ended: &self.ended,
            armed: true,
        };
        // **Disconnected during it, it's ended now** (j2's N4 on #1485).
        let (called, end) = tokio::select! {
            c = self.stdio.call(tool, args, within) => {
                // **Answered, it goes on**: an error the server gave is an
                // answer. One it never gave ends it, as a dropped call does.
                let end = matches!(&c, Err(e) if e.is::<crate::mcp_stdio::NoAnswer>());
                (c, end)
            }
            _ = gone.wait_for(|g| *g) => {
                (Err(anyhow::anyhow!("{} was disconnected during the call", d.name)), true)
            }
        };
        drop(lease);
        guard.armed = end;
        drop(guard);
        called
    }

    fn grant(
        &self,
        home: &Path,
        d: &Description,
        secret: &vilago_core::Secret,
        mode: CallMode,
    ) -> Result<crate::proxy::CallLease> {
        crate::proxy::grant_call(
            home,
            Grant {
                turn: self.turn.clone(),
                secret: self.secret.clone(),
                entries: call_entries(d, secret),
                allowed: vec![],
                pasted: Vec::new(),
                call: Some(call_of(d, mode)),
            },
        )
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            end(child.id());
            // Reaped off this thread: it's gone at once, after SIGKILL.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

/// **What ends a server's process if its call is given up on**, or never
/// answered: dropped armed, it ends it, and says the harness did.
struct Ender<'s> {
    pid: u32,
    ended: &'s std::sync::atomic::AtomicBool,
    armed: bool,
}

impl Drop for Ender<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.ended.store(true, std::sync::atomic::Ordering::Relaxed);
            end(self.pid);
        }
    }
}

/// **Whether a server's process has exited, without reaping it**
/// (`WNOWAIT`): unreaped, its pid can't be another process's, so ending its
/// group later never reaches anyone else's ([`end`]). It's reaped when
/// dropped, after that.
fn exited(pid: u32) -> bool {
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let r = unsafe {
        libc::waitid(
            libc::P_PID,
            pid,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    // An error is a process that isn't ours to wait for: gone.
    r != 0 || unsafe { info.si_pid() } != 0
}

/// **Ends a server and whatever it started**: its process group, which it
/// leads.
fn end(pid: u32) {
    if let Ok(pid) = i32::try_from(pid) {
        if pid > 0 {
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
}

/// **In the child, before Landlock**: die with the spawner thread, lead a
/// process group of its own, limit what its memory holds and how big a file
/// it writes, and leave no core file. Syscalls only: this runs between fork
/// and exec.
fn dies_with_the_harness(cmd: &mut Command) {
    unsafe {
        cmd.pre_exec(|| {
            let data = libc::rlimit {
                rlim_cur: DATA_MAX,
                rlim_max: DATA_MAX,
            };
            let core = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            let file = libc::rlimit {
                rlim_cur: FILE_MAX,
                rlim_max: FILE_MAX,
            };
            // **A file past its limit fails to grow, `EFBIG`**, rather than
            // killing the server: an ignored signal stays ignored past exec.
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong) != 0
                || libc::setpgid(0, 0) != 0
                || libc::setrlimit(libc::RLIMIT_DATA, &data) != 0
                || libc::setrlimit(libc::RLIMIT_CORE, &core) != 0
                || libc::setrlimit(libc::RLIMIT_FSIZE, &file) != 0
                || libc::signal(libc::SIGXFSZ, libc::SIG_IGN) == libc::SIG_ERR
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

type SpawnAsk = (Command, mpsc::Sender<std::io::Result<Child>>);

/// **Servers are forked from one thread that never ends**:
/// `PR_SET_PDEATHSIG` fires when the forking *thread* ends, and a tool
/// call's thread ends with the call (as Chrome's are,
/// `vilago_browser::host`).
fn spawn(cmd: Command) -> Result<Child> {
    static S: OnceLock<Mutex<mpsc::Sender<SpawnAsk>>> = OnceLock::new();
    let s = S.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<SpawnAsk>();
        std::thread::Builder::new()
            .name("mcp-server-spawner".into())
            .spawn(move || {
                for (mut cmd, back) in rx {
                    let _ = back.send(cmd.spawn());
                }
            })
            .expect("a thread for local MCP servers");
        Mutex::new(tx)
    });
    let (tx, rx) = mpsc::channel();
    s.lock()
        .unwrap_or_else(|e| e.into_inner())
        .send((cmd, tx))
        .ok()
        .context("the MCP servers' spawner has stopped")?;
    Ok(rx
        .recv()
        .ok()
        .context("the MCP servers' spawner has stopped")??)
}

/// **One server's lines in the harness's log** (j2's N1 on #1485): its
/// stderr, its stdout's stray lines and what it says for itself share
/// [`STDERR_LINES`] a minute. Past that they're counted, and the count is
/// said when the minute's up.
#[derive(Clone)]
pub(crate) struct Said(Arc<Mutex<Saying>>);

pub(crate) struct Saying {
    minute: Instant,
    said: usize,
    passed: usize,
    out: Box<dyn FnMut(String) + Send>,
}

impl Said {
    pub(crate) fn new(out: impl FnMut(String) + Send + 'static) -> Said {
        Said(Arc::new(Mutex::new(Saying {
            minute: Instant::now(),
            said: 0,
            passed: 0,
            out: Box::new(out),
        })))
    }

    pub(crate) fn say(&self, line: String) {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if s.minute.elapsed() > Duration::from_secs(60) {
            let passed = s.passed;
            if passed > 0 {
                (s.out)(format!("{passed} more of its lines passed over"));
            }
            s.minute = Instant::now();
            s.said = 0;
            s.passed = 0;
        }
        if s.said < STDERR_LINES {
            s.said += 1;
            (s.out)(line);
        } else {
            s.passed += 1;
        }
    }
}

/// **Its stderr, to the harness's log** (`said`), each line cut to
/// [`LINE_KEPT`] bytes as it's read, never to a model.
async fn log_stderr<R: tokio::io::AsyncRead + Unpin>(mut stderr: R, said: Said) {
    use tokio::io::AsyncReadExt as _;
    let say = |l: &[u8]| {
        let text: String = String::from_utf8_lossy(l)
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        said.say(text.trim_end().to_string());
    };
    let mut buf = [0u8; 8192];
    let mut line: Vec<u8> = Vec::new();
    loop {
        let n = match stderr.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        for &b in &buf[..n] {
            if b == b'\n' {
                say(&line);
                line.clear();
            } else if line.len() < LINE_KEPT {
                line.push(b);
            }
        }
    }
    if !line.is_empty() {
        say(&line);
    }
}

// ---------------------------------------------------------------------------
// One per person and connection
// ---------------------------------------------------------------------------

/// A server's place: the home, the person, the connection, and a
/// fingerprint of its key and its description, so either changed starts a
/// new one.
type Key = (PathBuf, String, String, String);

/// **A server's place in the pool**, running or not.
#[derive(Default)]
struct Slot {
    server: Option<Server>,
    last: Option<Instant>,
    /// When it died, its last two times.
    deaths: VecDeque<Instant>,
}

impl Slot {
    /// **A server that didn't start right is ended, and counted as dying**:
    /// one that never initializes isn't started again and again.
    fn failed(&mut self) {
        self.server = None;
        self.deaths.push_back(Instant::now());
        while self.deaths.len() > 2 {
            self.deaths.pop_front();
        }
    }

    /// **A server behind a way out that has since moved is ended** (j2's F2
    /// on #1485): a way out that restarts listens on another port, which
    /// the server's sandbox and its `HTTPS_PROXY` don't name, so it could
    /// reach nothing. Ended by the harness, so not a death: the next use
    /// starts it again, behind the way out as it is now.
    fn moved_on(&mut self, home: &Path) {
        let now = crate::proxy::way_out(home).map(|(addr, _)| addr);
        if self.server.as_ref().is_some_and(|s| Some(s.way_out) != now) {
            self.server = None;
        }
    }

    /// **A server that died is counted, and its place freed.** One the
    /// harness stopped isn't a death: its place is freed by setting it to
    /// `None`.
    fn bury(&mut self) {
        let Some(s) = self.server.as_mut() else {
            return;
        };
        if s.alive() {
            return;
        }
        let died = !s.ended.load(std::sync::atomic::Ordering::Relaxed);
        self.server = None;
        if died {
            self.deaths.push_back(Instant::now());
            while self.deaths.len() > 2 {
                self.deaths.pop_front();
            }
        }
    }
}

/// **Which running servers stop**, by when each was last used: those idle
/// past `idle`, and past `max` the ones idle longest. Indices into `last`.
fn stopping(last: &[Instant], now: Instant, idle: Duration, max: usize) -> Vec<usize> {
    let mut stop: Vec<usize> = (0..last.len())
        .filter(|&i| now.duration_since(last[i]) > idle)
        .collect();
    let mut left: Vec<usize> = (0..last.len()).filter(|i| !stop.contains(i)).collect();
    if left.len() >= max {
        left.sort_by_key(|&i| last[i]);
        stop.extend(left.iter().take(left.len() + 1 - max));
    }
    stop.sort_unstable();
    stop
}

/// **A slot, and what says its connection was disconnected** (j2's N4 on
/// #1485): a call under way when it is ends at once, its process with it.
struct Place {
    slot: tokio::sync::Mutex<Slot>,
    gone: tokio::sync::watch::Sender<bool>,
}

impl Default for Place {
    fn default() -> Place {
        Place {
            slot: Default::default(),
            gone: tokio::sync::watch::channel(false).0,
        }
    }
}

/// **What local servers keep per install** (#1661, step 7 in #1672): their
/// places, by [`Key`], in the install's registry where they were a static.
#[derive(Default)]
struct Places {
    pool: Mutex<HashMap<Key, Arc<Place>>>,
}

fn places(home: &Path) -> &'static Places {
    vilago_core::install::Install::of(home).get::<Places>()
}

/// **This module's test stand-ins, the install's** (#1700, after #1661's
/// steps): what were test-only statics keyed by home, each read through its
/// install now, its key as before. `npm` and `fetch` read theirs here too.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct StandIns {
    /// **A test's kernel**, by home: the Landlock ABI [`confinable`] sees.
    pub(crate) abi: Mutex<HashMap<PathBuf, i64>>,
    /// **How long a test's servers may sit idle**, by home ([`idle`]).
    pub(crate) idle: Mutex<HashMap<PathBuf, Duration>>,
    /// **How a test starts a server in place of a connection's install**.
    pub(crate) launch: Mutex<HashMap<PathBuf, Launch>>,
    /// **A test's answers to what's fetched**, by home: each address's
    /// status, redirect and body, in place of the way out (`fetch::getter`).
    pub(crate) fetch: Mutex<HashMap<PathBuf, fetch::Answers>>,
    /// **A test's Node**, by home: a directory with `bin/node` and npm's
    /// script, in place of mise's (`npm::node`, `pypi`'s Python too).
    pub(crate) runtime: Mutex<HashMap<PathBuf, PathBuf>>,
}

/// `home`'s [`StandIns`].
#[cfg(test)]
pub(crate) fn stand_ins(home: &Path) -> &'static StandIns {
    vilago_core::install::Install::of(home).get::<StandIns>()
}

/// How long `home`'s servers may sit idle: [`IDLE`], or a test's.
fn idle(home: &Path) -> Duration {
    #[cfg(test)]
    if let Some(d) = crate::mcp_local::stand_ins(home)
        .idle
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(home)
    {
        return *d;
    }
    let _ = home;
    IDLE
}

/// **Stops `place`'s server once it's sat idle long enough** (j2's F1 on
/// #1485): each use sets one, so a server alone on its install isn't left
/// running for want of another's use. A later use moves `last` on, so this
/// one then finds it in use, or used since, and leaves it. A slot no
/// longer in the pool is gone with its server.
fn stop_when_idle(home: &Path, place: &Arc<Place>) {
    let (after, place) = (idle(home), Arc::downgrade(place));
    tokio::spawn(async move {
        tokio::time::sleep(after + Duration::from_millis(10)).await;
        let Some(place) = place.upgrade() else {
            return;
        };
        // In a call: that call sets another.
        let Ok(mut slot) = place.slot.try_lock() else {
            return;
        };
        if slot.last.is_some_and(|t| t.elapsed() >= after) {
            slot.server = None;
        }
    });
}

fn print(d: &Description, secret: &vilago_core::Secret) -> String {
    use sha2::Digest as _;
    let mut h = sha2::Sha256::new();
    h.update(secret.expose().as_bytes());
    h.update(serde_json::to_vec(d).unwrap_or_default());
    h.finalize()
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// **The place for `person`'s `d`**, made if new; idle servers stopped, and
/// the one idle longest past [`RUNNING_MAX`].
async fn slot(
    home: &Path,
    person: &HumanId,
    d: &Description,
    secret: &vilago_core::Secret,
) -> Arc<Place> {
    let key = (
        home.to_path_buf(),
        person.0.clone(),
        d.id.to_string(),
        print(d, secret),
    );
    let (mine, mut others): (Arc<Place>, Vec<Arc<Place>>) = {
        let mut pool = places(home).pool.lock().unwrap_or_else(|e| e.into_inner());
        // **Another key or description for the same connection** is
        // another server: the old one stops.
        let stale: Vec<Key> = pool
            .keys()
            .filter(|k| k.0 == key.0 && k.1 == key.1 && k.2 == key.2 && k.3 != key.3)
            .cloned()
            .collect();
        for k in stale {
            pool.remove(&k);
        }
        let mine = pool.entry(key.clone()).or_default().clone();
        let others = pool
            .iter()
            .filter(|(k, _)| **k != key)
            .map(|(_, s)| s.clone())
            .collect();
        (mine, others)
    };
    // **Every other install's servers too**, as when all were in one pool
    // (#1672): at most [`RUNNING_MAX`] run in this process, whatever home
    // they're in.
    for i in vilago_core::install::Install::each() {
        if i.home() != home {
            let pool = i
                .get::<Places>()
                .pool
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            others.extend(
                pool.iter()
                    .filter(|(k, _)| **k != key)
                    .map(|(_, s)| s.clone()),
            );
        }
    }
    // **Idle ones stop**, and past the most, the one idle longest. One
    // in a call is busy, and left alone.
    let mut idle: Vec<tokio::sync::MutexGuard<'_, Slot>> = others
        .iter()
        .filter_map(|p| p.slot.try_lock().ok())
        .filter(|g| g.server.is_some())
        .collect();
    let now = Instant::now();
    let last: Vec<Instant> = idle.iter().map(|g| g.last.unwrap_or(now)).collect();
    for i in stopping(&last, now, IDLE, RUNNING_MAX) {
        idle[i].server = None;
    }
    mine
}

/// **`person`'s server for `d`, running**: started now if it isn't, unless
/// it died twice in the last minute.
fn running<'s>(
    home: &Path,
    person: &HumanId,
    d: &Description,
    slot: &'s mut Slot,
) -> Result<&'s mut Server> {
    slot.bury();
    if slot.server.is_none() {
        let twice = slot.deaths.len() == 2
            && slot
                .deaths
                .front()
                .is_some_and(|t| t.elapsed() < DEATHS_WITHIN);
        if twice {
            bail!(
                "{} stopped twice in the last minute, so it isn't started again yet. Try again \
                 in a minute, or ask its person to look at it in Setup",
                d.name
            );
        }
        #[cfg(test)]
        let stand_in = crate::mcp_local::stand_ins(home)
            .launch
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(home)
            .cloned();
        #[cfg(not(test))]
        let stand_in: Option<Launch> = None;
        let launch = match stand_in {
            Some(l) => l,
            None => launch_of(home, person, d)?,
        };
        let server = crate::mcp_adopt::server_of(d);
        slot.server = Some(Server::start(
            home,
            person,
            d.id.as_str(),
            &server,
            &launch,
        )?);
    }
    Ok(slot.server.as_mut().expect("just started"))
}

/// **One call to `person`'s local server for `c`**, in `mode`, within
/// `within`: started and listed first if it isn't running.
pub(crate) async fn call(
    home: &Path,
    person: &HumanId,
    c: &ponto::Connection,
    mode: CallMode,
    tool: &str,
    args: &Value,
    within: Duration,
) -> Result<crate::mcp_remote::Called> {
    let d = &c.description;
    let place = slot(home, person, d, &c.secret).await;
    let mut slot = place.slot.lock().await;
    slot.last = Some(Instant::now());
    // **A timer from the start** (j2's nit on #1485): a call that stops on
    // its list -- it failed, or wasn't kept, or isn't approved -- leaves a
    // server it started, which this stops when idle. One still in its call
    // then is left to the timer the call sets as it ends.
    stop_when_idle(home, &place);
    slot.moved_on(home);
    let fresh = slot.server.as_mut().is_none_or(|s| !s.alive());
    let server = running(home, person, d, &mut slot)?;
    // **Listed as it starts, and after it says its list changed**: what it
    // lists is kept, and a list its person hasn't approved stops the call,
    // as the gate would have.
    if fresh || server.stdio.list_changed() {
        let tools = match server.list(home, d, &c.secret, fresh).await {
            Ok(t) => t,
            Err(e) => {
                slot.failed();
                return Err(e);
            }
        };
        let k = crate::mcp_adopt::listed(home, person, d, tools, vilago_core::now())?;
        if !k.approved() {
            bail!(
                "{} lists other tools now than its person approved, so none is used until they \
                 say yes to them, which a card asks",
                d.name
            );
        }
    }
    let called = server
        .call(
            home,
            d,
            &c.secret,
            mode,
            tool,
            args,
            within,
            place.gone.subscribe(),
        )
        .await;
    slot.last = Some(Instant::now());
    stop_when_idle(home, &place);
    if called.is_err() {
        slot.bury();
    }
    called
}

/// **Its tools, listed now** (Setup's check, and a refresh), starting it if
/// it isn't running.
pub(crate) async fn list_tools(
    home: &Path,
    person: &HumanId,
    c: &ponto::Connection,
) -> Result<Vec<crate::mcp_remote::RemoteTool>> {
    let d = &c.description;
    let place = slot(home, person, d, &c.secret).await;
    let mut slot = place.slot.lock().await;
    slot.last = Some(Instant::now());
    slot.moved_on(home);
    let fresh = slot.server.as_mut().is_none_or(|s| !s.alive());
    let server = running(home, person, d, &mut slot)?;
    let listed = server.list(home, d, &c.secret, fresh).await;
    slot.last = Some(Instant::now());
    stop_when_idle(home, &place);
    if listed.is_err() {
        slot.failed();
    }
    listed
}

/// **Stops `person`'s server for connection `id`, and removes its data
/// directory and what was installed for it** (10a3), on Disconnect:
/// through directory handles, never by path, so nothing the server planted
/// in its data, or a release in its program's directory, is followed (j2's
/// B1 on #1469).
///
/// **The server is ended before its directories are emptied** (j2's N4 on
/// #1485), so it isn't writing there while they are. A call under way is
/// ended at once, its process with it; its directories are removed once
/// that call has let go of its slot, which it then does.
pub(crate) fn stop(home: &Path, person: &HumanId, id: &str) {
    let (h, who, i) = (home.to_path_buf(), person.clone(), id.to_string());
    end_then(home, person, id, move || {
        if let Err(e) = crate::cleanup_child::remove_beneath(&h, &data_rel(&who, &i)) {
            println!(
                "vilago: mcp: {}'s {i}: its data directory wasn't all removed: {e}",
                who.0
            );
        }
        if let Err(e) = install::remove_all(&h, &who, &i) {
            println!(
                "vilago: mcp: {}'s {i}: what was installed for it wasn't all removed: {e}",
                who.0
            );
        }
    });
}

/// **Ends the server `person`'s `d` with `secret` started**, if it's
/// running, and only that one (j2's N1 on #1497): an update's listing ends
/// its server before the connection moves, so its first call starts afresh
/// and lists, and the old version's approval never covers the new one.
pub(crate) fn end_one(
    home: &Path,
    person: &HumanId,
    d: &Description,
    secret: &vilago_core::Secret,
) {
    let key = (
        home.to_path_buf(),
        person.0.clone(),
        d.id.to_string(),
        print(d, secret),
    );
    // Nothing calls on it before the connection moves to it, so its slot is
    // free; were it not, its server would end with the call that held it.
    let gone = places(home)
        .pool
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key);
    if let Some(p) = gone {
        if let Ok(mut slot) = p.slot.try_lock() {
            slot.server = None;
        };
    }
}

/// **Ends `person`'s servers for connection `id`, then does `then`**, once
/// each has let go of its slot: at once when none is in a call, or after a
/// call under way has been ended, its process with it. [`stop`] removes its
/// directories so; Back removes the newer one's folder so (10b5), so no
/// server is running from a folder as it goes.
pub(crate) fn end_then(
    home: &Path,
    person: &HumanId,
    id: &str,
    then: impl FnOnce() + Send + 'static,
) {
    let gone: Vec<Arc<Place>> = {
        let mut pool = places(home).pool.lock().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<Key> = pool
            .keys()
            .filter(|k| k.0 == home && k.1 == person.0 && k.2 == id)
            .cloned()
            .collect();
        keys.iter().filter_map(|k| pool.remove(k)).collect()
    };
    let mut busy = Vec::new();
    for p in gone {
        p.gone.send_replace(true);
        let taken = match p.slot.try_lock() {
            Ok(mut slot) => {
                slot.server = None;
                true
            }
            Err(_) => false,
        };
        if !taken {
            busy.push(p);
        }
    }
    if busy.is_empty() {
        then();
        return;
    }
    match tokio::runtime::Handle::try_current() {
        Ok(h) => {
            h.spawn(async move {
                for p in busy {
                    p.slot.lock().await.server = None;
                }
                then();
            });
        }
        Err(_) => {
            for p in busy {
                p.slot.blocking_lock().server = None;
            }
            then();
        }
    }
}

#[cfg(test)]
mod tests;

/// Node's and Python's HTTP clients, confined, live (Ponto step 10a4).
#[cfg(test)]
mod live;
