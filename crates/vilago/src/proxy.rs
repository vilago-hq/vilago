//! **The way out, from the harness's side** (Ponto step 3,
//! `docs/designs/2026-10-31-ponto.md`): `vilago proxy` started at boot when
//! `[proxy]` asks for it, a grant for each environment a turn's commands get,
//! and the install's CA where a sandbox can read it.
//!
//! **A grant is exactly its environment's.** A placeholder isn't a secret --
//! [`GITHUB_PLACEHOLDER`] is written in this file -- so whatever holds a
//! turn's proxy credentials can use every entry of its grant. So a grant is
//! made from the environment the harness has just built, with the credentials
//! that environment would have held and no others, and it is revoked when
//! what holds it ends ([`Lease`]): a tool call's context, for `run`, or a
//! spawned CLI's turn. A visitor arriving mid-turn takes the GitHub token out
//! of the next call's environment (#971 R3), and so out of its grant.
//!
//! **The GitHub token is the first secret on it** (#1263 step 3): same lookup
//! (`secrets::find`), same turns (`command_env`'s), the same reach. What
//! changes is where it is: `GH_TOKEN` and `GITHUB_TOKEN` hold
//! [`GITHUB_PLACEHOLDER`], and the proxy puts the token on requests to
//! [`GITHUB_HOSTS`] alone.
//!
//! **A person's own connections** (step 1, #1358) are in the same grant,
//! where `may_use` lets this turn have them, each with its placeholder in
//! its variables (step 3b). And the harness can send one request of its own
//! through the way out, on a grant of its own ([`send_as`]): Setup's check.
//!
//! **Closed when it isn't running** (deploy's S1 on #1359). Once `[proxy]`
//! asks for it, a turn never gets the token back in its environment: not
//! when the proxy failed to start, not while it's down, and not when it
//! would refuse a grant. Turns then have no GitHub token, which the log says
//! once, and the proxy is started again with a growing wait. Taking
//! `[proxy]` out is how an operator goes back to the token in the
//! environment.

use crate::config::Config;
use anyhow::{bail, Context as _, Result};
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use vilago_core::{ponto, InstanceKey};
use vilago_proxy::{
    Entry, FromProxy, Grant, Init, LogLine, Placement, Rule, Secret, TokenEndpoint, What,
};

/// **The GitHub token's placeholder**, while the token is with the proxy. No
/// connection's id starts with `_` (step 1), so it is never a connection's.
pub(crate) const GITHUB_PLACEHOLDER: &str = "vilago-secret:_github";

/// Where the GitHub token may go: the API (`gh`, REST and GraphQL), git over
/// HTTPS, release uploads, and private repositories' raw files (deploy's N1
/// on #1359). Not `ghcr.io` or `*.pkg.github.com`, whose logins write the
/// token into a config file: families, step 18.
const GITHUB_HOSTS: [&str; 4] = [
    "api.github.com",
    "github.com",
    "uploads.github.com",
    "raw.githubusercontent.com",
];

/// **Reached directly, never through the proxy**: this machine, where an
/// agent's own test server listens (D5).
const DIRECT: &str = "localhost,127.0.0.1,::1";

/// **And the person's own network, for now** (the step 2 PR's note for this
/// step). The proxy refuses private addresses, so through it, HTTPS to a LAN
/// host or a Tailscale address would fail where today it works. So they go
/// direct: names under `.local`, `.lan`, `.home.arpa` and `.ts.net`, and the
/// private ranges, for clients that read ranges in `NO_PROXY` (curl, git, Go,
/// Python's requests; Node's doesn't, and gets the proxy's refusal). Not the
/// metadata service's 169.254/16. **Dropped for a turn holding a connection
/// that names a private host**, whose secret goes only through the proxy,
/// and **behind the wall** (step 16b), where nothing goes direct: through
/// the proxy, a client is told why it can't, rather than that the network
/// is unreachable. Per-agent host rules take its place (step 16c).
const DIRECT_LAN: &str =
    ".local,.lan,.home.arpa,.ts.net,10.0.0.0/8,172.16.0.0/12,192.168.0.0/16,100.64.0.0/10";

/// The system's CA store, where each family of distribution keeps it. The
/// bundle a sandbox trusts is this plus the install's CA: the variables that
/// name it replace the store rather than add to it (MEASURED, step 2's
/// prototype).
const SYSTEM_STORES: [&str; 3] = [
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/cert.pem",
];

const CA_FILE: &str = "ca.pem";
/// A CA with less than this left, in seconds, is made again.
const RENEW_BEFORE: i64 = 365 * 86_400;
const BUNDLE_FILE: &str = "bundle.pem";

/// **The CA's private key: with the harness's other secrets** (design,
/// "Building it"), never in the trust folder a sandbox reads.
fn key_path(home: &Path) -> PathBuf {
    vilago_core::secrets::shared_dir(home).join("proxy-ca.key")
}

enum Cmd {
    Grant(Grant),
    Revoke(String),
}

/// The proxy running for one home.
pub(crate) struct Running {
    tx: mpsc::UnboundedSender<Cmd>,
    addr: SocketAddr,
    trust: PathBuf,
    #[cfg_attr(not(test), allow(dead_code))]
    pid: Option<u32>,
}

/// **What the proxy keeps per install** (#1661, step 7 in #1672), in the
/// install's registry where each was a static, each by the same key.
#[derive(Default)]
struct Proxies {
    /// **One proxy per home**, as everything else here is keyed: tests run many
    /// homes in one process.
    running: Mutex<HashMap<PathBuf, Arc<Running>>>,
    /// **Homes whose `[proxy]` asked for one**, started or not (deploy's S1 on
    /// #1359): their turns never get the GitHub token back in the environment.
    wanted: Mutex<HashSet<PathBuf>>,
    /// Homes where "no GitHub token until the proxy runs" has been said, until
    /// it runs again.
    said: Mutex<HashSet<PathBuf>>,
    /// What [`unread`] has said, by directory and reason: a directory in the
    /// home.
    unread: Mutex<HashSet<String>>,
    /// **Threads paused at their next regrant, for tests** (deploy's N1 on
    /// #1409), so a test can do something while a grant is between its copy
    /// and the pipe. One each, as tests run side by side: by thread, as
    /// before, on the install that regrants (#1700).
    #[cfg(test)]
    pause: Mutex<HashMap<std::thread::ThreadId, Pause>>,
}

fn proxies(home: &Path) -> &'static Proxies {
    vilago_core::install::Install::of(home).get::<Proxies>()
}

fn want(home: &Path) {
    proxies(home)
        .wanted
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(home.to_path_buf());
}

fn wants(home: &Path) -> bool {
    proxies(home)
        .wanted
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(home)
}

/// The first wait before starting the proxy again, and the longest: it
/// doubles between tries, and starts over after an hour up.
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(300);

/// Whether the proxy runs for `home`: a live check waits for it.
pub(crate) fn is_running(home: &Path) -> bool {
    running(home).is_some()
}

fn running(home: &Path) -> Option<Arc<Running>> {
    proxies(home)
        .running
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(home)
        .cloned()
}

/// **Starts the proxy, when `[proxy]` asks for it**, before any turn. One
/// that won't start is said, and turns get no GitHub token until it does
/// (deploy's S1 on #1359).
pub(crate) async fn start(home: &Path, cfg: &Config) {
    if !cfg.proxy_on() {
        return;
    }
    // **Nothing of the harness's environment** (j2's T1): it's told
    // everything on stdin.
    let make = || {
        let mut cmd = tokio::process::Command::new(std::env::current_exe()?);
        cmd.arg("proxy").env_clear();
        Ok(cmd)
    };
    match start_with(home, make).await {
        Ok(addr) => println!(
            "vilago: the proxy is listening on {addr}: turns' commands go through it, and the \
             GitHub token stays with it"
        ),
        Err(e) => println!(
            "vilago: the proxy didn't start, so turns get no GitHub token until it does, \
             and it's tried again (take [proxy] out of config.toml to give it back): {e:#}"
        ),
    }
}

/// [`start`] with what makes the command that runs the proxy: this binary
/// as `vilago proxy`, or a test's. **The home wants a proxy from here on**,
/// whether or not this one starts. One that exits is started again.
pub(crate) async fn start_with<F>(home: &Path, make: F) -> Result<SocketAddr>
where
    F: Fn() -> Result<tokio::process::Command> + Send + Sync + 'static,
{
    want(home);
    let (proxy, lines) = match spawn(home, &make).await {
        Ok(started) => started,
        Err(e) => {
            // **Tried again** (deploy's nit on #1359), as an exited one is.
            tokio::spawn(keep_trying(home.to_path_buf(), make));
            return Err(e);
        }
    };
    let addr = proxy.addr();
    let cmds = register(home, &proxy);
    tokio::spawn(keep_running(home.to_path_buf(), make, proxy, lines, cmds));
    Ok(addr)
}

/// **A proxy that didn't start, tried again** after a wait that doubles up
/// to [`LONGEST_WAIT`], then kept running.
async fn keep_trying<F>(home: PathBuf, make: F)
where
    F: Fn() -> Result<tokio::process::Command> + Send + Sync + 'static,
{
    let mut wait = FIRST_WAIT;
    loop {
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(LONGEST_WAIT);
        match spawn(&home, &make).await {
            Ok((proxy, lines)) => {
                println!("vilago: the proxy is running now, on {}", proxy.addr());
                let cmds = register(&home, &proxy);
                keep_running(home, make, proxy, lines, cmds).await;
                return;
            }
            Err(e) => println!(
                "vilago: the proxy still didn't start, trying again in {} s: {e:#}",
                wait.as_secs()
            ),
        }
    }
}

fn proxy_store(s: ponto::catalog::SecretStore) -> vilago_proxy::Store {
    vilago_proxy::Store {
        route: s.route,
        paths: s
            .paths
            .into_iter()
            .map(|p| vilago_proxy::StorePath {
                path: p.path,
                when: p.when,
                name: p.name,
            })
            .collect(),
    }
}

/// The CA, the bundle, and the proxy started and told them.
async fn spawn<F>(
    home: &Path,
    make: &F,
) -> Result<(vilago_proxy::Spawned, mpsc::UnboundedReceiver<FromProxy>)>
where
    F: Fn() -> Result<tokio::process::Command>,
{
    let trust = vilago_tools::proxy_trust_dir(home);
    let (cert, key) = ca(home, &trust)?;
    write_bundle(&trust, &cert)?;
    let spill = vilago_tools::proxy_spill_dir(home);
    fresh_spill_dir(&spill)?;
    let init = Init {
        ca_cert_pem: cert,
        ca_key_pem: key,
        listen: None,
        spill_dir: Some(spill.clone()),
        paste_sites: ponto::catalog::paste_sites()
            .into_iter()
            .map(|(host, stores)| (host, stores.into_iter().map(proxy_store).collect()))
            .collect(),
    };
    let mut cmd = make()?;
    cmd.env(SPILL_ENV, &spill);
    vilago_proxy::Spawned::start(cmd, &init).await
}

/// **Names the proxy's own folder to `vilago proxy`** (#1970; j2's review
/// of #1977), so it's confined with that folder writable before it reads a
/// line ([`confine_self`]). [`Init::spill_dir`] names the same folder, for
/// what the proxy writes there.
pub(crate) const SPILL_ENV: &str = "VILAGO_PROXY_SPILL";

/// **The proxy's own folder, made again empty and 0700** at each start
/// (#1970; j2's review of #1977): a held body left by a proxy that died
/// mid-read goes. A link in its place is removed, not followed.
fn fresh_spill_dir(dir: &Path) -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
    match std::fs::remove_dir_all(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("emptying {}", dir.display())),
    }
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("making {}", dir.display()))?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// **The proxy turns use from now on**, and the channel its grants go down.
fn register(home: &Path, proxy: &vilago_proxy::Spawned) -> mpsc::UnboundedReceiver<Cmd> {
    let (tx, cmds) = mpsc::unbounded_channel();
    proxies(home)
        .running
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            home.to_path_buf(),
            Arc::new(Running {
                tx,
                addr: proxy.addr(),
                trust: vilago_tools::proxy_trust_dir(home),
                pid: proxy.id(),
            }),
        );
    proxies(home)
        .said
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(home);
    cmds
}

/// **Kept running** (deploy's S1 on #1359, its option): a proxy that exits
/// is taken out of use at once, so turns get no GitHub token, and started
/// again after a wait that doubles up to [`LONGEST_WAIT`]. A turn holding
/// the old one's credentials keeps nothing: its address is gone.
async fn keep_running<F>(
    home: PathBuf,
    make: F,
    mut proxy: vilago_proxy::Spawned,
    mut lines: mpsc::UnboundedReceiver<FromProxy>,
    mut cmds: mpsc::UnboundedReceiver<Cmd>,
) where
    F: Fn() -> Result<tokio::process::Command> + Send + Sync + 'static,
{
    let mut wait = FIRST_WAIT;
    loop {
        let began = Instant::now();
        own_the_pipe(&home, proxy, &mut cmds, &mut lines).await;
        proxies(&home)
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&home);
        if began.elapsed() > Duration::from_secs(3600) {
            wait = FIRST_WAIT;
        }
        println!(
            "vilago: the proxy exited: turns get no GitHub token until it runs again, in {} s",
            wait.as_secs()
        );
        loop {
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(LONGEST_WAIT);
            match spawn(&home, &make).await {
                Ok((p, l)) => {
                    println!("vilago: the proxy is running again, on {}", p.addr());
                    cmds = register(&home, &p);
                    (proxy, lines) = (p, l);
                    break;
                }
                Err(e) => println!(
                    "vilago: the proxy didn't start again, trying in {} s: {e:#}",
                    wait.as_secs()
                ),
            }
        }
    }
}

/// **One task owns the pipe**: it sends grants and revokes in the order they
/// were made, and reads every line the proxy writes (j2's T2), so the
/// proxy's log never backs up. Returns when the proxy exits.
async fn own_the_pipe(
    home: &Path,
    proxy: vilago_proxy::Spawned,
    cmds: &mut mpsc::UnboundedReceiver<Cmd>,
    lines: &mut mpsc::UnboundedReceiver<FromProxy>,
) {
    loop {
        tokio::select! {
            c = cmds.recv() => match c {
                Some(Cmd::Grant(g)) => {
                    if let Err(e) = proxy.grant(&g).await {
                        println!("vilago: proxy: {}'s grant wasn't sent: {e:#}", g.turn);
                    }
                }
                Some(Cmd::Revoke(turn)) => {
                    let _ = proxy.revoke(&turn).await;
                }
                None => return,
            },
            l = lines.recv() => match l {
                Some(m) => {
                    if let Some(s) = said(&m) {
                        println!("{s}");
                    }
                    on_line(home, m);
                }
                None => return,
            },
        }
    }
}

/// **What the harness's log says of a proxy line**: every refusal, and
/// every request a secret went on, by turn, method, host and path. Never a
/// query or a header: the proxy sends neither. Tunnels and requests that
/// carried no secret aren't said: there'd be a line for every package
/// download, and step 8 shows each agent's in Setup.
fn said(m: &FromProxy) -> Option<String> {
    match m {
        FromProxy::Log(l) => logged(l),
        FromProxy::Failed { error } => Some(format!("vilago: proxy: refused a message: {error}")),
        // A spent yes is said where it's dropped ([`crate::held::used`]).
        FromProxy::Ready { .. } | FromProxy::Used { .. } => None,
    }
}

/// **A grant sent again under its own name**, which the proxy takes in its
/// place (deploy's B3 on #1382: without its yeses for more than once).
pub(crate) fn regrant(home: &Path, g: Grant) {
    #[cfg(test)]
    paused_at_the_pipe(home);
    if let Some(r) = running(home) {
        let _ = r.tx.send(Cmd::Grant(g));
    }
}

/// **A paused regrant's two ends**: it says it's paused on the first, and
/// goes on when told on the second, or after half a minute.
#[cfg(test)]
pub(crate) struct Pause {
    pub(crate) paused: std::sync::mpsc::Sender<()>,
    pub(crate) go_on: std::sync::mpsc::Receiver<()>,
}

/// **This thread pauses at its next regrant** on `home`.
#[cfg(test)]
pub(crate) fn pause_at_the_pipe(home: &Path, p: Pause) {
    proxies(home)
        .pause
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(std::thread::current().id(), p);
}

#[cfg(test)]
fn paused_at_the_pipe(home: &Path) {
    let pause = proxies(home)
        .pause
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&std::thread::current().id());
    if let Some(p) = pause {
        let _ = p.paused.send(());
        let _ = p.go_on.recv_timeout(Duration::from_secs(30));
    }
}

/// **What the harness does with a line** (step 4b): a held request is put
/// to its person, and a yes the proxy spent isn't granted again. Off the
/// pipe's task, which sends grants: each reads and writes the home's files.
fn on_line(home: &Path, m: FromProxy) {
    let home = home.to_path_buf();
    match m {
        // **A held request's card, and every call a secret went on kept
        // for Setup** (step 8b).
        FromProxy::Log(l) => {
            tokio::task::spawn_blocking(move || {
                if l.what == What::Held {
                    crate::held::raise(&home, &l);
                }
                // **ChatGPT refused a turn's AI login** (t13940): a 401 to
                // a request the way out put the real token on, so its login
                // is renewed now. An agent can still cause one, with a byte
                // after the placeholder (j2 on #2176): the waits in
                // `ai_renewal` hold those to a few, then one an hour.
                if chatgpt_refused_its_token(&l) {
                    if let Some(s) = l.turn.as_deref().and_then(crate::held::ai_login_secret) {
                        crate::ai_renewal::refused(&home, s.expose());
                    }
                }
                // **It read what other people wrote** (Yuki, 2026-11-01): its
                // turn has read untrusted content.
                if l.read_others {
                    if let Some(turn) = l.turn.as_deref() {
                        crate::held::read_others_on(&home, turn);
                    }
                }
                crate::ponto_calls::record(&home, &l);
            });
        }
        FromProxy::Used { turn, id } => {
            tokio::task::spawn_blocking(move || crate::held::used(&home, &turn, &id));
        }
        _ => {}
    }
}

/// **Whether `l` is ChatGPT refusing a turn's AI login** (t13940): a 401
/// from `chatgpt.com` to a request the way out sent with the login's real
/// token on it. Not the way out answering Codex's renewal at
/// `auth.openai.com` (j2's follow-up on #2174): an agent can send that from
/// its shell, and would make each a real renewal.
fn chatgpt_refused_its_token(l: &LogLine) -> bool {
    l.what == What::Request
        && l.host == crate::ai_login::CHATGPT
        && l.status == Some(401)
        && l.connections
            .iter()
            .any(|c| c == crate::ai_login::CONNECTION)
}

fn logged(l: &LogLine) -> Option<String> {
    let turn = l.turn.as_deref().unwrap_or("an unknown turn");
    let method = l.method.as_deref().unwrap_or("");
    let path = l.path.as_deref().unwrap_or("");
    let at = format!("{}:{}{path}", l.host, l.port);
    match l.what {
        What::Refused => Some(format!(
            "vilago: proxy: refused {turn}'s {method} {at}: {}",
            l.reason.as_deref().unwrap_or("no reason given")
        )),
        What::Held => Some(format!(
            "vilago: proxy: held {turn}'s {method} {at} for its person's yes ({})",
            l.connections.join(", ")
        )),
        What::Request if !l.connections.is_empty() => Some(format!(
            "vilago: proxy: {turn} {method} {at} {} with {}'s secret{}",
            l.status.map(|s| s.to_string()).unwrap_or_default(),
            l.connections.join(", "),
            if l.read_others {
                ", others' writing"
            } else {
                ""
            }
        )),
        What::Answered => Some(format!(
            "vilago: proxy: answered {turn}'s {method} {at} itself, with {}'s placeholders",
            l.connections.join(", ")
        )),
        // **Never the link** (#1935 section 3, step 4): what it's for.
        What::Linked => Some(format!(
            "vilago: proxy: {turn} made a link for {method} {at} with {}'s key ({})",
            l.connections.join(", "),
            l.operation.as_deref().unwrap_or("")
        )),
        _ => None,
    }
}

/// **One credential type's part of a turn's grant** (#1526, the
/// architecture review's P1 (b)): what it sets in the environment the grant
/// was made for, what of its own a sandbox of that environment is given,
/// and -- in its `Drop` -- what it takes back when the grant goes. [`apply`]
/// makes each, and the [`Lease`] holds them: the grant on the way out
/// ([`OnTheWayOut`]), AWS's profiles ([`AwsFiles`]) and the SSH broker
/// (`ssh_grant::SshLease`). Step 18's kubeconfig, Docker config, git
/// credentials and mTLS are each one more, not another branch of `apply`,
/// field of `Lease`, and grant in `turn_spawned.rs`.
pub(crate) trait GrantPart: Send + Sync {
    /// **Its variables**, each set once ([`set_env`]), in the order
    /// [`apply`] makes the parts.
    fn env(&self) -> Vec<(String, String)>;

    /// **What of its own a sandbox of the grant's is given**, read-only and
    /// its sockets dialled: its own directory, never a folder others share.
    fn sandbox_paths(&self) -> Vec<PathBuf> {
        Vec::new()
    }
}

/// **`vars` set in `env`**, each once: an earlier value of the name goes,
/// however many there were, and the new one is added.
pub(crate) fn set_env(env: &mut Vec<(String, String)>, vars: Vec<(String, String)>) {
    for (k, v) in vars {
        env.retain(|(n, _)| *n != k);
        env.push((k, v));
    }
}

/// **The grant on the way out** (step 3): its connections' entries, given
/// to the proxy, and the environment that names it -- each connection's
/// variables with its placeholder, GitHub's, and the way out's own. Taken
/// back when dropped, with what was held on it and a held process built
/// with it.
struct OnTheWayOut {
    running: Arc<Running>,
    turn: String,
    env: Vec<(String, String)>,
}

impl GrantPart for OnTheWayOut {
    fn env(&self) -> Vec<(String, String)> {
        self.env.clone()
    }
}

impl Drop for OnTheWayOut {
    fn drop(&mut self) {
        crate::held::ended(&self.turn);
        // **And a held process built with it** (j2's t3726): its credentials
        // stop working with this, and it can't be used again.
        crate::claude_code::end_held_with_grant(&self.turn);
        let _ = self.running.tx.send(Cmd::Revoke(self.turn.clone()));
    }
}

/// **A grant, taken back when this is dropped.** Held by what holds the
/// environment it was made for. Its [`GrantPart`]s, the grant on the way
/// out first, each take back their own as they're dropped, in order.
pub(crate) struct Lease {
    addr: SocketAddr,
    parts: Vec<Box<dyn GrantPart>>,
}

impl Lease {
    /// **Where the proxy listens** for this grant's environment: what its
    /// `HTTPS_PROXY` names, and where the wall sends what leaves (step 16b).
    pub(crate) fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// **What of the grant's own its sandboxes are given**, read-only with
    /// their sockets: each part's ([`GrantPart::sandbox_paths`]), such as
    /// the SSH broker's directory (step 17a).
    pub(crate) fn sandbox_paths(&self) -> Vec<PathBuf> {
        self.parts.iter().flat_map(|p| p.sandbox_paths()).collect()
    }
}

/// **The grant an `HTTPS_PROXY` this harness made names**: the turn, the
/// user in `http://<turn>:<secret>@<address>`. `None` for any other value.
pub(crate) fn grant_named(url: &str) -> Option<&str> {
    let (userinfo, _) = url.strip_prefix("http://")?.split_once('@')?;
    let (turn, _) = userinfo.split_once(':')?;
    (!turn.is_empty()).then_some(turn)
}

/// **Puts `env` behind the proxy**, if one is running for `home`, and
/// returns the grant to hold for as long as `env` is used.
///
/// Into the grant go the GitHub token `command_env` put in `env`, if any,
/// and **the person's own connections this turn may use** (step 1's
/// `may_use`), each with its placeholder in its variables. A connection that
/// claims `GH_TOKEN` or `GITHUB_TOKEN` -- the person's own GitHub -- has
/// both, and the install's token isn't granted (j9 on #1358). Then the
/// proxy, the CA and what goes direct.
///
/// **The yeses its person gave `key`'s held requests** go in too, and
/// `asker` is kept with the grant's name, so a request it holds is put to
/// the right person, in the right chat, its row waiting (step 4b,
/// [`crate::held`]).
///
/// **With no proxy, or a grant it would refuse,** `env` is left as it was
/// for a home that never asked for one, and loses its GitHub token for one
/// that did ([`withhold`]).
pub(crate) fn apply(
    home: &Path,
    key: &InstanceKey,
    env: &mut Vec<(String, String)>,
    turn: &ponto::Turn,
    asker: crate::held::Asker,
) -> Option<Lease> {
    grant_for(home, key, env, Some(turn), asker, None)
}

/// **[`apply`], with the turn's AI login** (#1966): a Codex turn on its
/// person's ChatGPT login, kept at `ai`, gets its entry beside its
/// connections ([`crate::ai_login::entry`]). `None` if that can't be, so the
/// turn doesn't start: it holds only a stand-in.
pub(crate) fn apply_with(
    home: &Path,
    key: &InstanceKey,
    env: &mut Vec<(String, String)>,
    turn: &ponto::Turn,
    asker: crate::held::Asker,
    ai: Option<&Path>,
) -> Option<Lease> {
    grant_for(home, key, env, Some(turn), asker, ai)
}

/// **A grant of a turn's AI login alone** (#1966), for the turns that get
/// no proxy otherwise -- a ring note's, and one in a group with a visitor --
/// whose CLI still needs its model. Nothing else of its person's: no
/// connection, no GitHub token, no SSH.
pub(crate) fn apply_ai_alone(
    home: &Path,
    key: &InstanceKey,
    env: &mut Vec<(String, String)>,
    ai: &Path,
    asker: crate::held::Asker,
) -> Option<Lease> {
    grant_for(home, key, env, None, asker, Some(ai))
}

/// [`apply`]'s grant: `turn`'s connections and the install's GitHub token
/// where there's a turn as a connection sees it, and the AI login at `ai`.
fn grant_for(
    home: &Path,
    key: &InstanceKey,
    env: &mut Vec<(String, String)>,
    turn: Option<&ponto::Turn>,
    asker: crate::held::Asker,
    ai: Option<&Path>,
) -> Option<Lease> {
    let ponto_turn = turn;
    let wanted = wants(home);
    let Some(running) = running(home) else {
        if wanted {
            withhold(home, env, "the proxy isn't running");
        }
        return None;
    };
    let mut entries = Vec::new();
    // The person's own connections' variables, and their placeholders.
    let mut theirs: Vec<(String, String)> = Vec::new();
    let cfg = crate::config::Config::capabilities_config_dir(home, &key.human.0);
    // **Its connections that sign with AWS's keys** (step 18c, profiles),
    // each with what its agents sign with.
    let mut signing: Vec<(ponto::Description, String)> = Vec::new();
    let connections = ponto_turn
        .map(|t| connections_for(home, key, t))
        .unwrap_or_default();
    // **What its GitHub refuses** (#2078 PR 2), read only where it has one.
    let refusing = connections
        .iter()
        .any(|c| c.description.id.as_str() == crate::report_bug::GITHUB)
        .then(|| crate::report_bug::refuses(home))
        .flatten();
    for c in connections {
        // **One the proxy would refuse is left out alone**, so it costs the
        // turn that connection and not every other.
        let token = token_endpoint_of(&cfg, &c.description);
        let e = match entry_for(&c, token, refusing.as_ref()) {
            Ok(e) => e,
            Err(why) => {
                println!(
                    "vilago: proxy: {key}'s connection {} is left out: {why:#}",
                    c.description.id
                );
                continue;
            }
        };
        // **Only ever its placeholder** (#1947; Yuki, 23 Nov: agents never hold
        // a key). A key once handed to an agent, in `handed.json`, is read by
        // nothing now: boot deletes it.
        let value = e.placeholder.clone();
        // **A key that signs with AWS's** (step 18c, profiles): AWS's own
        // variables only where it's the turn's only one, and a profile each.
        if c.description.placement == ponto::Placement::SigV4 {
            signing.push((c.description.clone(), value));
            entries.push(e);
            continue;
        }
        for var in &c.description.placeholder.env {
            theirs.push((var.clone(), value.clone()));
        }
        // **What its person filled in**, under its own variables: an
        // Atlassian email and site, which tools need beside the key and
        // which aren't secrets.
        theirs.extend(c.description.values_env());
        entries.push(e);
    }
    // **AWS's variables, from the only key that signs** (step 18c,
    // profiles): two would set the same ones, so with two each is a profile
    // alone, which its agents name.
    if let [(d, value)] = signing.as_slice() {
        for var in &d.placeholder.env {
            theirs.push((var.clone(), value.clone()));
        }
        theirs.extend(d.values_env());
    }
    // **The person's own GitHub, where they have one**: it has both of
    // GitHub's variables, so neither can be left holding the install's token.
    let own_github = theirs
        .iter()
        .find(|(k, _)| k == "GH_TOKEN" || k == "GITHUB_TOKEN")
        .map(|(_, ph)| ph.clone());
    // **And the install's own token, where there's no GitHub of theirs**,
    // on a turn with its person's things: not one with its AI login alone.
    let install =
        ponto_turn.and_then(|_| install_github(home, key, env, own_github.is_some(), &asker));
    let token = install.is_some();
    entries.extend(install);
    // **A quiet job's run reads through every connection, and changes
    // nothing** (#1933; j2 on #1967): nobody sees it run, so a change isn't
    // held for a yes, as any other job's is, which would put a card in front
    // of its person before any news. It's refused, whatever the connection's
    // rule, the install's token's too, and the person's yeses don't come.
    let quiet = crate::quiet::run_of_turn(home, &asker.turn).is_some();
    if quiet {
        for e in &mut entries {
            e.rule = Rule::ReadOnly;
        }
    }
    // **The turn's AI login, after that** (#1966): its changes are its CLI's
    // model calls, which even a quiet run makes. One that can't be put on
    // gets no grant, so its turn doesn't start, never holding the real one.
    if let Some(kept) = ai {
        match crate::ai_login::entry(kept, vilago_core::now()) {
            Ok(e) => entries.push(e),
            Err(why) => {
                println!("vilago: proxy: {key}'s ChatGPT login can't go on its turn: {why:#}");
                return None;
            }
        }
    }
    let names: Vec<&str> = entries.iter().map(|e| e.connection.as_str()).collect();
    let allowed = if quiet {
        Vec::new()
    } else {
        crate::held::granted(home, key, &names, &asker)
    };
    // **A key pasted with a yes, opened for this grant** (#1981).
    let pasted = crate::held::pasted_for(home, key, &allowed);
    let grant = Grant {
        turn: turn_name(key),
        secret: Secret::new(random_hex()),
        entries,
        allowed,
        call: None,
        pasted,
    };
    if let Err(e) = vilago_proxy::check_grant(&grant) {
        println!("vilago: proxy: {key}'s commands run without it: {e:#}");
        if wanted {
            withhold(home, env, "the proxy would refuse a turn's grant");
        }
        return None;
    }
    let direct =
        if grant.entries.iter().any(|e| e.private_host.is_some()) || crate::egress::walls(home) {
            DIRECT.to_string()
        } else {
            format!("{DIRECT},{DIRECT_LAN}")
        };
    let url = format!(
        "http://{}:{}@{}",
        grant.turn,
        grant.secret.expose(),
        running.addr
    );
    let turn = grant.turn.clone();
    // Known before the proxy can hold anything on it, with the turn as a
    // connection sees it, for a change to a connection while it runs
    // (#1520 S9).
    crate::held::register_reaching(Some(home), &turn, key, asker, ponto_turn.cloned());
    if !crate::held::granted_as(&turn, grant, |g| running.tx.send(Cmd::Grant(g)).is_ok()) {
        crate::held::ended(&turn);
        // It exited a moment ago, and isn't taken out of use yet.
        if wanted {
            withhold(home, env, "the proxy isn't running");
        }
        return None;
    }
    let has_own_github = own_github.is_some();
    let github = own_github.or(token.then(|| GITHUB_PLACEHOLDER.to_string()));
    // **The environment that names the grant**, as its first part.
    let mut vars: Vec<(String, String)> = Vec::new();
    // GitHub's variables the environment has, holding a placeholder.
    if let Some(ph) = &github {
        for (k, _) in env
            .iter()
            .filter(|(k, _)| k == "GH_TOKEN" || k == "GITHUB_TOKEN")
        {
            vars.push((k.clone(), ph.clone()));
        }
    }
    vars.extend(theirs);
    // **Git signs in with the person's own GitHub too**: on an install with
    // no token of its own, `command_env` set no helper, so `git push` had
    // nothing to answer git's ask with. The same helper, reading the
    // placeholder from `GH_TOKEN`, which the proxy swaps as Basic's password.
    if has_own_github
        && !env
            .iter()
            .chain(&vars)
            .any(|(k, _)| k == "GIT_CONFIG_COUNT")
    {
        vars.extend(crate::prompt::git_helper());
    }
    vars.extend(
        way_out_vars(&url, &direct, &running.trust)
            .into_iter()
            .map(|(k, v)| (k.to_string(), v)),
    );
    let addr = running.addr;
    let mut parts: Vec<Box<dyn GrantPart>> = vec![Box::new(OnTheWayOut {
        running,
        turn: turn.clone(),
        env: vars,
    })];
    // **The grant's own folder, for the parts that write files** (#1526 P1
    // (c)): made when the first asks for it.
    let mut folder = FolderOnce::new(home);
    // **A profile for each key that signs**, in the grant's folder.
    if let Some(f) = aws_files(home, key, &signing, &mut folder) {
        parts.push(Box::new(f));
    }
    // **And a broker for its SSH connections** (step 17a), with the grant.
    if let Some(s) = ponto_turn.and_then(|t| crate::ssh_grant::start(home, key, t, &mut folder)) {
        parts.push(Box::new(s));
    }
    // Its sandboxes are given the folder, where one was made.
    if let Some(f) = folder.made() {
        parts.push(Box::new(Folder(f)));
    }
    for p in &parts {
        set_env(env, p.env());
    }
    Some(Lease { addr, parts })
}

/// **The install's own GitHub token's entry** (#1526, the architecture
/// review's P1 (a)): the token `command_env` put in `GH_TOKEN`, where the
/// person has no GitHub of their own this turn (`theirs`), whose
/// variables would otherwise be left holding the install's token. `None`
/// with no token, or with theirs.
fn install_github(
    home: &Path,
    key: &InstanceKey,
    env: &[(String, String)],
    theirs: bool,
    asker: &crate::held::Asker,
) -> Option<Entry> {
    let t = env
        .iter()
        .find(|(k, _)| k == "GH_TOKEN")
        .map(|(_, v)| v.clone())
        .filter(|_| !theirs)?;
    // **The install's token is its operator's to answer for** (deploy's note
    // on #1368): on another person's agent, what moves money through it is
    // refused, not put to a person who can't say yes on it. A token file of
    // the agent's own is its person's.
    let own_token =
        std::fs::read_to_string(vilago_core::secrets::dir_for(home, key).join("github"))
            .is_ok_and(|t| !t.trim().is_empty());
    let nobody_to_ask = !own_token && asker.operator.as_ref() != Some(&key.human);
    Some(Entry {
        connection: "github".into(),
        placeholder: GITHUB_PLACEHOLDER.into(),
        secret: Secret::new(t),
        hosts: GITHUB_HOSTS.iter().map(|h| h.to_string()).collect(),
        // `gh` sends `token <it>`, a script `Bearer <it>`, and git's
        // helper (`command_env`) sends it as Basic's password.
        placements: vec![Placement::Header("authorization".into()), Placement::Basic],
        private_host: None,
        // **Changes freely, as its operator set it** (#1263 step 3), but
        // what moves money: **the catalog's list, one for both** (#1517
        // S5; #2039), its sponsorships through GraphQL.
        rule: Rule::Free,
        reads: vec![],
        reads_with_keys: vec![],
        changes: vec![],
        graphql: Some("/graphql".into()),
        nobody_to_ask,
        token_endpoint: None,
        jwt: false,
        // **GitHub's, as its catalog entry lists them** (Yuki, 2026-11-01).
        others_writing: ponto::catalog::find("github").map_or_else(Vec::new, |e| e.others_writing),
        sigv4: None,
        // **On another person's agent, what always asked is refused too**
        // (j2's 2 on #2054): a repo deleted or moved, a deploy key, a
        // collaborator, a webhook. Held, nobody here to say yes, so
        // refused, as it was before only money asked. Taking out the
        // operator's asks mustn't widen what another person does with the
        // operator's token.
        money: ponto::catalog::find("github").map_or_else(Vec::new, |e| {
            let mut money = e.money;
            if nobody_to_ask {
                for r in e.description.always_ask {
                    if !money.contains(&r) {
                        money.push(r);
                    }
                }
            }
            money
        }),
        all_money: false,
        stores: Vec::new(),
        storable: false,
        swap_only: None,
        refuses: None,
    })
}

/// **What puts a process behind the way out**: its proxy, at `url`, what
/// goes direct, and the install's CA from `trust` for every client that
/// reads one. A turn's environment gets these ([`apply`]), and so does a
/// local MCP server's (`mcp_local`), with nothing direct.
pub(crate) fn way_out_vars(url: &str, direct: &str, trust: &Path) -> Vec<(&'static str, String)> {
    let bundle = trust.join(BUNDLE_FILE).to_string_lossy().into_owned();
    let ca = trust.join(CA_FILE).to_string_lossy().into_owned();
    vec![
        ("HTTPS_PROXY", url.to_string()),
        ("https_proxy", url.to_string()),
        ("HTTP_PROXY", url.to_string()),
        ("http_proxy", url.to_string()),
        ("NO_PROXY", direct.to_string()),
        ("no_proxy", direct.to_string()),
        // **Without it Node's `fetch` and `https` go round the proxy**
        // (MEASURED, step 2's prototype).
        ("NODE_USE_ENV_PROXY", "1".into()),
        // No one variable covers every client (MEASURED): curl and Go read
        // the first, git its own, Python's requests either of the next two,
        // and Node takes the CA alone, beside its own roots. **botocore,
        // so `aws` and every Python AWS tool, reads only its own** (step
        // 18c, by its documentation): without it, a SigV4 connection's
        // requests can't verify the way out's certificate.
        ("SSL_CERT_FILE", bundle.clone()),
        ("REQUESTS_CA_BUNDLE", bundle.clone()),
        ("CURL_CA_BUNDLE", bundle.clone()),
        ("AWS_CA_BUNDLE", bundle.clone()),
        ("GIT_SSL_CAINFO", bundle),
        ("NODE_EXTRA_CA_CERTS", ca),
    ]
}

/// **Where the way out listens for `home`, and its trust folder**, while it
/// runs: what a local MCP server is started behind (`mcp_local`).
pub(crate) fn way_out(home: &Path) -> Option<(SocketAddr, PathBuf)> {
    running(home).map(|r| (r.addr, r.trust.clone()))
}

/// **The way out's CA alone**, in its trust folder: what a request of the
/// harness's own trusts, as [`send_on`]'s does. An MCPB bundle's fetch
/// (Ponto step 10b4b) among them.
pub(crate) fn ca_file(trust: &Path) -> PathBuf {
    trust.join(CA_FILE)
}

/// **A grant for one call of a local MCP server's** (Ponto step 10a2),
/// taken back when this is dropped: when the call ends, fails, runs out of
/// time, or is given up on. The way out then ends what it carries.
pub(crate) struct CallLease {
    running: Arc<Running>,
    turn: String,
}

impl Drop for CallLease {
    fn drop(&mut self) {
        let _ = self.running.tx.send(Cmd::Revoke(self.turn.clone()));
    }
}

/// **Grants `g`, a server's call, until what this returns is dropped.**
/// Checked here first, so a grant the way out would refuse never leaves.
pub(crate) fn grant_call(home: &Path, g: Grant) -> Result<CallLease> {
    vilago_proxy::check_grant(&g)?;
    let running = running(home).context("the way out isn't running on this install")?;
    let turn = g.turn.clone();
    running
        .tx
        .send(Cmd::Grant(g))
        .ok()
        .context("the way out stopped a moment ago")?;
    Ok(CallLease { running, turn })
}

/// Under the home: **a folder for each grant's own files** (#1526 P1 (c)),
/// `run/<id>/`. A part that writes files writes them in a folder of its
/// own in it: AWS's profiles in `aws/`, the SSH broker's socket, config and
/// pins in `ssh/`.
pub(crate) const GRANT_FOLDERS: &str = "run";

/// **A grant's own folder** (#1526 P1 (c)): `run/<id>/` under the home,
/// outside every workspace and every folder a turn may write, so nothing a
/// turn does plants anything in it. Its grant's sandboxes are given it
/// read-only, with its sockets ([`Folder`]), and no other grant's are. Made
/// beneath the home with no link on the way, and removed, with whatever is
/// left in it, when the last part holding it goes.
///
/// `<id>` is 16 hex digits, not the grant's name, which may be 78
/// characters: a unix socket's path is at most 107 bytes, and the SSH
/// broker's is in here.
pub(crate) struct GrantFolder {
    home: PathBuf,
    rel: PathBuf,
}

impl GrantFolder {
    fn make(home: &Path) -> std::io::Result<Self> {
        // 64 random bits: as the SSH broker's folder was named before it.
        let rel = Path::new(GRANT_FOLDERS).join(&random_hex()[..16]);
        vilago_core::atomic::make_dirs_beneath(home, &rel)?;
        Ok(Self {
            home: home.to_path_buf(),
            rel,
        })
    }

    /// Where it is.
    pub(crate) fn path(&self) -> PathBuf {
        self.home.join(&self.rel)
    }

    /// **A part's own folder in it**, `name`, made with no link on the way:
    /// its handle, and its path.
    pub(crate) fn part(&self, name: &str) -> std::io::Result<(vilago_core::atomic::Dir, PathBuf)> {
        let rel = self.rel.join(name);
        let dir = vilago_core::atomic::make_dirs_beneath(&self.home, &rel)?;
        Ok((dir, self.home.join(rel)))
    }
}

impl Drop for GrantFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.path());
    }
}

/// **A grant's folder, made when the first part asks** ([`apply`]): a grant
/// with no file of its own has none.
pub(crate) struct FolderOnce {
    home: PathBuf,
    made: Option<Arc<GrantFolder>>,
}

impl FolderOnce {
    pub(crate) fn new(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            made: None,
        }
    }

    /// The folder, made now if it isn't yet. A part keeps what this
    /// returns, so the folder lasts as long as the part's files do.
    pub(crate) fn get(&mut self) -> std::io::Result<Arc<GrantFolder>> {
        if let Some(f) = &self.made {
            return Ok(f.clone());
        }
        let f = Arc::new(GrantFolder::make(&self.home)?);
        self.made = Some(f.clone());
        Ok(f)
    }

    fn made(&self) -> Option<Arc<GrantFolder>> {
        self.made.clone()
    }
}

/// **The grant's folder, as a part** (#1526 P1 (c)): what its sandboxes are
/// given, read-only with its sockets.
struct Folder(Arc<GrantFolder>);

impl GrantPart for Folder {
    fn env(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    fn sandbox_paths(&self) -> Vec<PathBuf> {
        vec![self.0.path()]
    }
}

/// Where a grant's AWS config files went before #1526 P1 (c), in its
/// agent's workspace. What's left there goes ([`aws_files`]).
const OLD_AWS_FILES: &str = ".vilago-aws";

/// **A grant's AWS config files, as written** ([`aws_files`]): their folder
/// in the grant's, held open, and the variables that point at them. A
/// [`GrantPart`].
pub(crate) struct AwsFiles {
    dir: vilago_core::atomic::Dir,
    names: [String; 2],
    env: Vec<(String, String)>,
    /// The grant's folder, kept while these are.
    _folder: Arc<GrantFolder>,
}

impl GrantPart for AwsFiles {
    fn env(&self) -> Vec<(String, String)> {
        self.env.clone()
    }
}

impl Drop for AwsFiles {
    /// **Gone with the grant**: each name removed through the folder as it
    /// was opened, never through a path, and a link at one removed as
    /// itself.
    fn drop(&mut self) {
        for n in &self.names {
            let _ = self.dir.remove(n);
        }
    }
}

/// **AWS's config files for a grant's keys that sign** (step 18c,
/// profiles): a profile for each ([`ponto::aws_profiles`]), written to
/// `aws/config` and `aws/credentials` in the grant's folder ([`GrantFolder`],
/// #1526 P1 (c)), which its sandboxes read and no other grant's do, and its
/// variables pointing at them. With one key, `AWS_PROFILE` names it too;
/// with two, its agents name one. None in them is a secret: the
/// placeholders are as `env` has them. The files go with the grant
/// ([`Lease`]).
///
/// **And what was left in its workspace goes** (#1526 P1 (c)): before, the
/// files were written there, in `.vilago-aws/`. Each `.config` and
/// `.credentials` is removed through that folder opened with no link on
/// the way, each judged and removed as itself (j2's B1 on #1469): the turn
/// can write there, so a link there is never followed. Nothing but those
/// files, never a folder.
fn aws_files(
    home: &Path,
    key: &InstanceKey,
    signing: &[(ponto::Description, String)],
    folder: &mut FolderOnce,
) -> Option<AwsFiles> {
    let all: Vec<(&ponto::Description, &str)> =
        signing.iter().map(|(d, v)| (d, v.as_str())).collect();
    let p = ponto::aws_profiles(&all)?;
    let workspace = crate::state::instance_dir(home, key).join("workspace");
    if let Ok(old) = vilago_core::atomic::open_dir_beneath(&workspace, Path::new(OLD_AWS_FILES)) {
        // Listed through the handle, and each removed through it as itself.
        for e in std::fs::read_dir(old.fd_path())
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = e.file_name();
            if let Some(n) = name
                .to_str()
                .filter(|n| n.ends_with(".config") || n.ends_with(".credentials"))
            {
                let _ = old.remove(n);
            }
        }
        drop(old);
        // Only an empty folder, and never through a link.
        let _ = std::fs::remove_dir(workspace.join(OLD_AWS_FILES));
    }
    let refused = |e: std::io::Error| {
        println!("vilago: proxy: {key}'s AWS profiles weren't written: {e}");
    };
    let (grant, (dir, at)) = match folder.get().and_then(|f| Ok((f.clone(), f.part("aws")?))) {
        Ok(d) => d,
        Err(e) => {
            refused(e);
            return None;
        }
    };
    let mut files = AwsFiles {
        dir,
        names: ["config".to_string(), "credentials".to_string()],
        env: Vec::new(),
        _folder: grant,
    };
    let [config, credentials] = &files.names;
    let written = files
        .dir
        .replace(config, p.config.as_bytes(), 0o644)
        .and_then(|_| {
            files
                .dir
                .replace(credentials, p.credentials.as_bytes(), 0o600)
        });
    if let Err(e) = written {
        refused(e);
        // Dropped, it removes what it wrote.
        return None;
    }
    let path = |f: &str| at.join(f).to_string_lossy().into_owned();
    let mut env = vec![
        ("AWS_CONFIG_FILE".to_string(), path(config)),
        ("AWS_SHARED_CREDENTIALS_FILE".to_string(), path(credentials)),
        // Go's first SDK reads the config file only when told to.
        ("AWS_SDK_LOAD_CONFIG".to_string(), "1".to_string()),
    ];
    if let [only] = p.names.as_slice() {
        env.push(("AWS_PROFILE".into(), only.clone()));
    }
    files.env = env;
    Some(files)
}

/// **The turn, as a connection sees it** (step 1's [`ponto::Turn::of`]):
/// who started it, from the harness's own `Requester`, and where it is.
pub(crate) fn turn_of(
    humans: &vilago_core::Humans,
    key: &InstanceKey,
    requester: &vilago_tools::Requester,
    conv: &vilago_core::ConvId,
    visitor: bool,
    unattended: bool,
) -> ponto::Turn {
    let started_by = match requester {
        vilago_tools::Requester::Owner => ponto::StartedBy::TheirPerson,
        vilago_tools::Requester::Other { .. } => ponto::StartedBy::SomebodyElse,
        vilago_tools::Requester::System => ponto::StartedBy::Nobody,
    };
    ponto::Turn::of(humans, key, started_by, conv, visitor).unattended(unattended)
}

/// **The person's own GitHub, as [`apply`] gives it to `turn`** (#1517):
/// `None` where no connection of theirs that reaches commands sets GitHub's
/// variables; `Some(true)` where one does and this turn gets it -- the proxy
/// runs and [`connections_for`] keeps it -- and `Some(false)` where it
/// doesn't. What the prompt's credential note reads, so an agent whose
/// person linked GitHub isn't told that none is configured.
pub(crate) fn persons_github(home: &Path, key: &InstanceKey, turn: &ponto::Turn) -> Option<bool> {
    let dir = crate::config::Config::capabilities_config_dir(home, &key.human.0);
    let sets_github = |c: &ponto::Connection| {
        !matches!(
            c.description.kind,
            ponto::Kind::RemoteMcp { .. } | ponto::Kind::LocalMcp { .. }
        ) && c
            .description
            .placeholder
            .env
            .iter()
            .any(|v| v == "GH_TOKEN" || v == "GITHUB_TOKEN")
    };
    if !ponto::load(&dir).connections.iter().any(sets_github) {
        return None;
    }
    Some(running(home).is_some() && connections_for(home, key, turn).iter().any(sets_github))
}

/// **The person's own connections this turn may use** (step 1): read from
/// their capabilities config, which only the harness reads, and kept where
/// `may_use` says yes. One `load` skipped stays out.
fn connections_for(home: &Path, key: &InstanceKey, turn: &ponto::Turn) -> Vec<ponto::Connection> {
    let dir = crate::config::Config::capabilities_config_dir(home, &key.human.0);
    let loaded = ponto::load(&dir);
    for line in unread(home, &dir, &loaded.skipped) {
        println!("{line}");
    }
    loaded
        .connections
        .into_iter()
        .map(as_today)
        .filter(|c| ponto::may_use_connection(&key.human, c, turn).is_ok())
        .filter(reaches_commands)
        .collect()
}

/// **The connection `name` is the id of, for this turn's `call_api`, or why
/// not** (#1748), in words the agent can act on:
/// - **one of its person's, and this turn may use it:** it, when its key
///   reaches commands;
/// - **one this turn may not use:** why, from [`ponto::Denied::said`];
/// - **an MCP server's:** that it's used through its tools;
/// - **none of its person's:** that, the id of the one whose name it is
///   without regard to case, if one is, and the ids this turn may use. It
///   says the id, and doesn't pick it.
///
/// Only its person's connections are read, so another person's is never
/// named.
fn connection_for_call(
    home: &Path,
    key: &InstanceKey,
    turn: &ponto::Turn,
    name: &str,
) -> std::result::Result<ponto::Connection, String> {
    let dir = crate::config::Config::capabilities_config_dir(home, &key.human.0);
    let loaded = ponto::load(&dir);
    for line in unread(home, &dir, &loaded.skipped) {
        println!("{line}");
    }
    let mut all: Vec<ponto::Connection> = loaded.connections.into_iter().map(as_today).collect();
    let (person, agent) = names_of(home, key);
    if let Some(i) = all.iter().position(|c| c.description.id.as_str() == name) {
        let c = all.swap_remove(i);
        let shown = &c.description.name;
        if let Err(why) = ponto::may_use_connection(&key.human, &c, turn) {
            return Err(why.said(&person, shown, &agent));
        }
        if !reaches_commands(&c) {
            return Err(format!(
                "{shown} is an MCP server: use its tools, not call_api."
            ));
        }
        return Ok(c);
    }
    let usable: Vec<String> = all
        .iter()
        .filter(|c| ponto::may_use_connection(&key.human, c, turn).is_ok() && reaches_commands(c))
        .map(|c| format!("{} ({})", c.description.id.as_str(), c.description.name))
        .collect();
    let named: Vec<&ponto::Connection> = all
        .iter()
        .filter(|c| c.description.name.eq_ignore_ascii_case(name))
        .collect();
    let mut said = format!("No connection of {person}'s is called {name}");
    if let [c] = named.as_slice() {
        said.push_str(&format!(
            ": {}'s id is {}",
            c.description.name,
            c.description.id.as_str()
        ));
    }
    said.push('.');
    if usable.is_empty() {
        said.push_str(" This turn may use none.");
    } else {
        said.push_str(&format!(" This turn may use: {}.", usable.join(", ")));
    }
    Err(said)
}

/// **The person's name and the agent's, as people read them** (#1748), for
/// what `call_api` says: from the registry as the loop has it, else plain
/// words and the agent's id.
fn names_of(home: &Path, key: &InstanceKey) -> (String, String) {
    match crate::state::current(home) {
        Ok(st) => (
            st.registry.party_name(&vilago_core::Party::Human {
                human: key.human.clone(),
            }),
            st.registry.shown(&key.agent),
        ),
        Err(_) => ("your person".into(), key.agent.0.clone()),
    }
}

/// **The connections this turn may use, by the id `call_api` takes**
/// (#1748): one line for the turn's message, so an agent doesn't guess a
/// service's name for a connection by hand, which is `stripe-2` where the
/// catalog has a Stripe. None when it may use none -- an envoy's turn, a
/// visitor's group.
pub(crate) fn connections_note(
    home: &Path,
    key: &InstanceKey,
    turn: &ponto::Turn,
) -> Option<String> {
    let all = connections_for(home, key, turn);
    let mine: Vec<String> = all
        .iter()
        .map(|c| format!("{} ({})", c.description.id.as_str(), c.description.name))
        .collect();
    // **How to share one stored file** (#1935 section 3, step 4): said here,
    // where an R2 or AWS connection is, and not in a tool's words, which
    // would start every session again.
    let signing: Vec<&str> = all
        .iter()
        .filter(|c| c.description.placement == ponto::Placement::SigV4)
        .map(|c| c.description.id.as_str())
        .collect();
    (!mine.is_empty()).then(|| {
        let mut n = format!(
            "Your connections here, by the id call_api takes: {}.",
            mine.join(", ")
        );
        if !signing.is_empty() {
            n.push_str(&format!(
                " To share one file in {} with someone outside vilago, send its address with the \
                 header {}: share, presigned by your tool (aws s3 presign) or through call_api: \
                 the answer is the link, which lasts a day at most.",
                signing.join(" or "),
                LINK_HEADER_SAID
            ));
        }
        // **How to store a key you don't hold** (#1981): said here, not in a
        // tool's words, which would start every session again.
        n.push_str(PASTE_SAID);
        n
    })
}

/// **How an agent asks its person to paste a key** (#1981), as the turn's
/// connections line says it.
pub(crate) const PASTE_SAID: &str = " To store a key you don't hold, use the service's secret \
     field with vilago-paste:<NAME> as its JSON value. If a card opens, your person pastes there \
     and you repeat that exact request once. An unfamiliar destination may return the key later. \
     If refused, explain why. Never ask for a key in chat or retry an uncertain send automatically.";

/// [`vilago_proxy::LINK_HEADER`], as people write it.
const LINK_HEADER_SAID: &str = "X-Vilago-Link";

/// **As today's catalog entry has it** (j8 on #1374), so a fix to the entry
/// reaches a connection linked before it.
fn as_today(mut c: ponto::Connection) -> ponto::Connection {
    match ponto::catalog::follow(&c.description) {
        Some(d) => c.description = d,
        None if c.description.origin == ponto::Origin::Catalog => {
            if let Some(line) = kept_as_linked(&c.description.id) {
                println!("{line}");
            }
        }
        None => {}
    }
    c
}

/// **An MCP server's key is the harness's client's alone** (step 9c), a
/// remote one's or a local one's (the design's step 10; j2 on #1499): agents
/// reach its tools through the registry's gate (`mcp_adopt`), never its
/// service with a command of theirs, so its key reaches its service only
/// through its server. A local one that takes no key is one of them (10c2).
fn reaches_commands(c: &ponto::Connection) -> bool {
    !matches!(
        c.description.kind,
        ponto::Kind::RemoteMcp { .. } | ponto::Kind::LocalMcp { .. }
    )
}

/// **A connection's entry in a grant for `turn`**: [`apply`]'s, and a
/// running turn's after its connection changed ([`entry_again`], #1520 S9),
/// made the one way. Or why the proxy would refuse it. `refusing` is what
/// the person's GitHub refuses ([`crate::report_bug::refuses`]), read
/// before: no file is read here.
fn entry_for(
    c: &ponto::Connection,
    token: Option<TokenEndpoint>,
    refusing: Option<&vilago_proxy::Refuses>,
) -> Result<Entry> {
    let mut e = entry_of(&c.description, &c.secret);
    // **A turn's GitHub refuses other writes to the issue repo** (#2078 PR
    // 2), with words naming `report_bug`. Only here: the harness's own
    // grants, `report_bug`'s post among them, are made from `entry_of`.
    if c.description.id.as_str() == crate::report_bug::GITHUB {
        e.refuses = refusing.cloned().map(|mut r| {
            // A GraphQL field is refused only on a GraphQL path.
            if e.graphql.is_none() {
                r.graphql.clear();
                r.ids.clear();
            }
            r
        });
    }
    // **Its token endpoint is the way out's to answer** (step 13a): a tool
    // that refreshes its own token gets placeholders back.
    e.token_endpoint = token;
    // **A JWT-shaped placeholder says when its token really runs out**
    // (step 13a2), as a tool that decodes its `exp` reads it.
    if e.jwt {
        let exp = e.token_endpoint.as_ref().and_then(|t| t.expires_at);
        e.placeholder = c
            .description
            .placeholder
            .shape
            .make_at(&c.description.id, exp);
    }
    // **A job's changes go as any turn's** (#2039, D10): it used to ask
    // before each, though nobody was there when it ran (question 8). A
    // quiet run's stay read only ([`apply`]).
    let alone = Grant {
        turn: "alone".into(),
        secret: Secret::new("0123456789abcdef"),
        entries: vec![e.clone()],
        allowed: vec![],
        pasted: Vec::new(),
        call: None,
    };
    if let Err(why) = vilago_proxy::check_grant(&alone) {
        bail!("{why:#}");
    }
    Ok(e)
}

/// **A connection as a grant made now would read it**: itself, its token
/// endpoint, and what a GitHub refuses (#2078 PR 2).
pub(crate) type Now = (
    ponto::Connection,
    Option<TokenEndpoint>,
    Option<vilago_proxy::Refuses>,
);

/// **A person's connection `id` as a grant made now would read it**
/// (#1520 S9), with its token endpoint and, for GitHub, what it refuses:
/// today's catalog entry followed, and never an MCP server's. `None` once
/// it's gone. Read before a live grant is changed, so no file is read
/// under the held grants' lock.
pub(crate) fn connection_now(home: &Path, person: &vilago_core::HumanId, id: &str) -> Option<Now> {
    let cfg = crate::config::Config::capabilities_config_dir(home, &person.0);
    let c = ponto::load(&cfg)
        .connections
        .into_iter()
        .find(|c| c.description.id.as_str() == id)
        .map(as_today)
        .filter(reaches_commands)?;
    let token = token_endpoint_of(&cfg, &c.description);
    let refusing = crate::report_bug::refuses(home);
    Some((c, token, refusing))
}

/// **A running turn's entry for a connection that changed** (#1520 S9): as
/// [`apply`] would make it for `turn` now -- its rule, its lists, its hosts,
/// its key -- or `None` where a grant made now wouldn't hold it: `may_use`
/// says no (its groups switch is off, say), or the proxy would refuse it.
/// **Its placeholder stays as `old` has it**: that's the one the turn's
/// commands hold.
pub(crate) fn entry_again(
    now: &Now,
    key: &InstanceKey,
    turn: &ponto::Turn,
    old: &Entry,
) -> Option<Entry> {
    let (c, token, refusing) = now;
    ponto::may_use_connection(&key.human, c, turn).ok()?;
    let mut e = entry_for(c, token.clone(), refusing.as_ref()).ok()?;
    e.placeholder = old.placeholder.clone();
    Some(e)
}

/// **A catalog connection today's entry doesn't apply to, said once**: its
/// id is gone from this build's catalog, or the person's choices don't fit
/// the entry now. It keeps what it was linked with.
fn kept_as_linked(id: &ponto::Id) -> Option<String> {
    static SAID: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    said.insert(id.as_str().to_string()).then(|| {
        format!(
            "vilago: proxy: {id} isn't in this build's catalog as it was linked, so its \
             connection keeps what it was linked with"
        )
    })
}

/// **A connection linked and unread, said once** (deploy's N2 on #1361):
/// a person whose connection doesn't work in a turn deserves a line saying
/// why, as one the proxy refuses gets. Once per directory and reason, for
/// the life of the process. Never a secret: `load` says none.
fn unread(home: &Path, dir: &Path, skipped: &[ponto::Skipped]) -> Vec<String> {
    let mut said = proxies(home)
        .unread
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    skipped
        .iter()
        .filter(|s| said.insert(format!("{}/{}: {}", dir.display(), s.dir, s.why)))
        .map(|s| {
            format!(
                "vilago: proxy: a connection in {} isn't used in turns: {}: {}",
                dir.display(),
                s.dir,
                s.why
            )
        })
        .collect()
}

/// **A connection, as the proxy holds it** (the seam, step 1 to step 2).
pub(crate) fn entry_of(d: &ponto::Description, secret: &vilago_core::Secret) -> Entry {
    Entry {
        connection: d.id.to_string(),
        placeholder: d.placeholder(),
        secret: Secret::new(secret.expose()),
        // **Its site's host too**, where its person filled one in.
        hosts: d
            .hosts_now()
            .iter()
            .map(|h| h.as_str().to_string())
            .collect(),
        // Where the harness puts it, then where tools do too (step 5's
        // `also`). **None for a SigV4 key**, which is signed with.
        placements: std::iter::once(&d.placement)
            .chain(&d.also)
            .filter_map(placement_of)
            .collect(),
        private_host: d.private_host.as_ref().map(|p| vilago_proxy::PrivateHost {
            scheme: vilago_proxy::Scheme::Http,
            host: p.name().to_string(),
            port: p.port(),
        }),
        // **The person's rule, and the lists that say what's a change**
        // (step 4), under its server's base path where it has one (N3 on
        // #1462): what asks, with the path or without it; what reads, only
        // with it.
        rule: match d.rule {
            ponto::Rule::ReadOnly => Rule::ReadOnly,
            ponto::Rule::ReadAndChange => Rule::Free,
        },
        reads: d.allowing_now(&d.reads),
        reads_with_keys: vec![],
        changes: d.asking_now(&always_asked_as_changes(
            d,
            with_its_hosts_entries(d, &d.changes, |e| &e.description.changes),
        )),
        graphql: graphql_of(d),
        // Its person's own: they're asked.
        nobody_to_ask: false,
        // A turn's alone ([`apply`]).
        token_endpoint: None,
        // **JWT-shaped** (step 13a2): its `exp` is [`apply`]'s to set.
        jwt: d.placeholder.shape == ponto::Shape::Jwt,
        others_writing: d.asking_now(&others_writing_of(d)),
        // **Its access key id** (step 18c): what its person filled in beside
        // the key, which says a request is its.
        sigv4: (d.placement == ponto::Placement::SigV4)
            .then(|| d.asks.value.as_ref()?.value.clone())
            .flatten()
            .map(|key_id| vilago_proxy::SigV4 { key_id }),
        // **What moves money** (#1950; #2039): the only change that asks,
        // and every change of a money service's (D7, D8). A GraphQL field
        // only where it has a GraphQL path to read one on -- its catalog
        // entry's, for one by hand on its hosts ([`graphql_of`]).
        money: d.asking_now(
            &ponto::money_for(d)
                .into_iter()
                .filter(|r| graphql_of(d).is_some() || !r.starts_with("GRAPHQL "))
                .collect::<Vec<_>>(),
        ),
        all_money: ponto::moves_all_money(d),
        // **Where another connection's key can be stored in its service,
        // and whether its own can be stored elsewhere** (#1947 PR 2).
        stores: ponto::stores_for(d).into_iter().map(proxy_store).collect(),
        storable: ponto::may_be_stored(d),
        swap_only: None,
        refuses: None,
    }
}

/// **`own`, and the same list of each catalog entry whose host `d` reaches**
/// (#1708, PR 3): for a connection by hand or drafted, what changes at a
/// catalog service's host, as for that service's own connection. Across all of `d`'s hosts, which only asks more.
/// Only routes by method and path ([`on_any_connection`]).
/// **What always asked is a change still** (#2039, D2), added to
/// `changes`: it no longer holds, but under read only it's refused, never
/// read, as ECR's login token, which `Get` would read. Not a GraphQL
/// field, as a mutation is a change anyway, nor a family of AWS
/// operations, which never beat the reads and past them everything is a
/// change.
fn always_asked_as_changes(d: &ponto::Description, mut changes: Vec<String>) -> Vec<String> {
    for r in with_its_hosts_entries(d, &d.always_ask, |e| &e.description.always_ask) {
        let family = r.starts_with("OP ") && r.contains('*');
        if !r.starts_with("GRAPHQL ") && !family && !changes.contains(&r) {
            changes.push(r);
        }
    }
    changes
}

fn with_its_hosts_entries(
    d: &ponto::Description,
    own: &[String],
    list: impl Fn(&ponto::catalog::Entry) -> &Vec<String>,
) -> Vec<String> {
    let mut all = own.to_vec();
    // A GraphQL field where it reads GraphQL at its entry's path
    // ([`graphql_of`]): GitLab's `ciVariables`, which makes a query a change.
    let graphql = d.graphql_now().is_none() && graphql_of(d).is_some();
    for e in ponto::catalog::entries_on_its_hosts(d) {
        for r in list(&e) {
            let fits = on_any_connection(r) || (graphql && r.starts_with("GRAPHQL "));
            if fits && !all.contains(r) {
                all.push(r.clone());
            }
        }
    }
    all
}

/// **Where a connection reads GraphQL**: its own path, or -- by hand or
/// drafted, with none -- that of the first catalog entry on its hosts that
/// has one (j2's 1 on #2054). One by hand on GitHub's hosts left its money
/// fields out whole, and a sponsorship went with no card; reading GraphQL
/// as its entry does, a mutation is a change or its money, and a query a
/// read, with the fields that make one a change named, as the catalog's
/// own connection has them.
fn graphql_of(d: &ponto::Description) -> Option<String> {
    d.graphql_now().or_else(|| {
        ponto::catalog::entries_on_its_hosts(d)
            .into_iter()
            .find_map(|e| e.description.graphql_now())
    })
}

/// **A route any connection can carry**: a method and a path. Not a
/// `GRAPHQL` field or an AWS `OP`eration, which only an entry with its
/// GraphQL path or its signing has: the way out refuses a grant naming one
/// without it (`vilago_proxy::check_grant`), and the connection would be
/// left out of every turn.
fn on_any_connection(route: &str) -> bool {
    route.split_once(' ').is_some_and(|(m, path)| {
        path.starts_with('/')
            && (m == "*" || m.bytes().all(|b| b.is_ascii_uppercase()))
            && !matches!(m, "GRAPHQL" | "OP")
    })
}

/// **What a connection's catalog entry lists as others' writing** (Yuki,
/// 2026-11-01), as today's catalog has it. **One the catalog doesn't vouch
/// for** -- connected by hand, drafted, or an entry it no longer has --
/// counts every successful read (j2's B1 on #1420): unknown errs toward
/// marking, as `call_api` did for every answer before.
fn others_writing_of(d: &ponto::Description) -> Vec<String> {
    let vouched = (d.origin == ponto::Origin::Catalog)
        .then(|| ponto::catalog::find(d.id.as_str()))
        .flatten();
    vouched.map_or_else(|| vec![EVERY_READ.to_string()], |e| e.others_writing)
}

/// The route that is every request: what a connection the catalog doesn't
/// vouch for counts as others' writing.
const EVERY_READ: &str = "* /**";

/// **What a turn's tools get as a connection's refresh token** (step 13a),
/// before its id: never the real one, which only the refresh owner holds.
pub(crate) const REFRESH_PLACEHOLDER: &str = "vilago-refresh:";

/// **A connection's token endpoint, for a turn's grant** (step 13a): where
/// it's signed in with OAuth, from its grant. One that can't be read is
/// left out, so its tools' refreshes go on to the provider, which refuses a
/// placeholder refresh token.
fn token_endpoint_of(cfg: &Path, d: &ponto::Description) -> Option<TokenEndpoint> {
    if !ponto::grant::has_grant(d.engine) {
        return None;
    }
    let g = match ponto::grant::peek(cfg, &d.id) {
        Ok(Some((_, g))) => g,
        Ok(None) => return None,
        Err(e) => {
            println!(
                "vilago: proxy: {}'s token endpoint is left out: {e:#}",
                d.id
            );
            return None;
        }
    };
    let url = reqwest::Url::parse(&g.token_endpoint).ok()?;
    Some(TokenEndpoint {
        host: url.host_str()?.to_ascii_lowercase(),
        path: url.path().to_string(),
        refresh_placeholder: format!("{REFRESH_PLACEHOLDER}{}", d.id),
        revoke: None,
        expires_at: g.expires_at,
    })
}

/// Where the proxy looks for a placeholder. A header's template is the
/// harness's own business when it sends ([`send_as`]): the proxy swaps a
/// whole-token placeholder anywhere in the header, so `token …` and
/// `Bearer …` both work.
fn placement_of(p: &ponto::Placement) -> Option<Placement> {
    Some(match p {
        ponto::Placement::Header { name, .. } => Placement::Header(name.to_ascii_lowercase()),
        ponto::Placement::Basic { .. } => Placement::Basic,
        ponto::Placement::Query { name } => Placement::Query(name.clone()),
        ponto::Placement::SigV4 => return None,
    })
}

/// **No GitHub token, rather than the real one back** (deploy's S1 on
/// #1359): `GH_TOKEN`, `GITHUB_TOKEN` and git's credential helper
/// (`command_env`'s `GIT_CONFIG_*`) out of `env`, said once until the proxy
/// runs again. Anything that could stop the proxy would otherwise get the
/// token back on its next command.
fn withhold(home: &Path, env: &mut Vec<(String, String)>, why: &str) {
    let githubs = |k: &str| k == "GH_TOKEN" || k == "GITHUB_TOKEN" || k.starts_with("GIT_CONFIG_");
    let had = env.iter().any(|(k, _)| githubs(k));
    env.retain(|(k, _)| !githubs(k));
    if had
        && proxies(home)
            .said
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(home.to_path_buf())
    {
        println!(
            "vilago: proxy: {why}, so turns get no GitHub token until it runs again (take \
             [proxy] out of config.toml to give it back)"
        );
    }
}

// **Setup's check is the first caller of what follows** (step 5, j8's).

/// **What the harness sends itself** through the way out: no placeholder
/// in it, and no key but a revoke's token in its form body (step 8c), where
/// the way out never swaps. [`send_as`] puts the placeholder where the
/// connection's placement says.
pub(crate) struct Outgoing {
    pub(crate) method: reqwest::Method,
    /// `https://<one of its hosts>/path`, or `http://<its private host>/path`.
    pub(crate) url: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Option<Vec<u8>>,
}

/// What came back: at most [`ANSWER_MAX`] of it.
#[derive(Debug)]
pub(crate) struct Answered {
    pub(crate) status: u16,
    pub(crate) content_type: Option<String>,
    pub(crate) body: Vec<u8>,
    pub(crate) cut: bool,
    /// **Its headers**, names lower-cased: a remote MCP server's
    /// `mcp-session-id` among them (step 9).
    pub(crate) headers: Vec<(String, String)>,
}

/// **How a request of the harness's own goes** (step 9): the name its grant
/// is logged under, routes its grant counts as reads for this request
/// alone, and how long it may take.
pub(crate) struct Through {
    /// `setup` for Setup's check and Disconnect's revoke, `mcp` for a remote
    /// MCP server's call, `refresh` for the refresh owner's exchange,
    /// `search` for a search job's search (#1829).
    pub(crate) name: &'static str,
    /// **Reads for this grant only**, never the connection's own: a remote
    /// MCP server's endpoint, which the harness gates by each tool's
    /// annotations before it sends (step 9), so the way out doesn't hold
    /// it a second time; a revoke's endpoint, which Disconnect POSTs to
    /// (step 8c). A turn's grant never has them.
    pub(crate) reads: Vec<String>,
    pub(crate) within: Duration,
    /// **Whether the harness puts the connection's placeholder on**, where
    /// its placement says: for Setup's check, a revoke and an MCP call. Not
    /// for the refresh owner's exchange (step 13a3), whose secret is the
    /// refresh token in its body: with nothing placed, the way out neither
    /// masks its answer -- the new tokens, which the harness keeps -- nor
    /// puts an old access token beside them.
    pub(crate) placed: bool,
}

/// **A form body**, `application/x-www-form-urlencoded` by `url`'s own
/// encoder: for a secret the harness puts in a body itself, as a revoke's
/// token (step 8c) and a refresh's (13a3), where the way out never swaps.
pub(crate) fn form_body(pairs: &[(&str, &str)]) -> Vec<u8> {
    let mut u = reqwest::Url::parse("https://form.invalid/").expect("a constant URL");
    u.query_pairs_mut().extend_pairs(pairs);
    u.query().unwrap_or_default().as_bytes().to_vec()
}

/// Why nothing came back. None of these holds the key: the harness never
/// puts it in a request's address or headers.
#[derive(Debug)]
pub(crate) enum NotSent {
    /// No proxy running for this home.
    Off,
    /// The proxy's own refusal, in its words.
    Refused(String),
    /// TLS, a timeout, the connection.
    Failed(String),
}

const ANSWER_MAX: usize = 256 * 1024;
pub(crate) const SEND_WITHIN: Duration = Duration::from_secs(15);

/// **One request of the harness's own, through the way out** (j8's step 5
/// question 1): Setup's check now, `call_api` (step 7) later. It goes on a
/// grant that holds `d` alone, named `setup.<person>.<nonce>`, revoked
/// when this returns. So the check is the way out's: its hosts, the
/// private-address rule and the log hold for it as for any agent's.
///
/// `d` needn't be linked: the check runs before `link`. Only the install's
/// CA is trusted, so a host the grant doesn't decrypt fails TLS rather than
/// being reached unwatched. No redirect is followed, and it gives up after
/// [`SEND_WITHIN`].
pub(crate) async fn send_as(
    home: &Path,
    person: &vilago_core::HumanId,
    d: &ponto::Description,
    secret: &vilago_core::Secret,
    req: Outgoing,
) -> std::result::Result<Answered, NotSent> {
    let through = Through {
        name: "setup",
        reads: vec![],
        within: SEND_WITHIN,
        placed: true,
    };
    send_through(home, person, d, secret, req, through).await
}

/// **[`send_as`], as `through` says** (step 9): a remote MCP server's
/// call, on a grant that counts its endpoint as a read, for up to a
/// minute.
pub(crate) async fn send_through(
    home: &Path,
    person: &vilago_core::HumanId,
    d: &ponto::Description,
    secret: &vilago_core::Secret,
    req: Outgoing,
    through: Through,
) -> std::result::Result<Answered, NotSent> {
    let running = running(home).ok_or(NotSent::Off)?;
    let grant = own_grant(person, d, secret, &through);
    vilago_proxy::check_grant(&grant).map_err(|e| NotSent::Refused(format!("{e:#}")))?;
    let (turn, turn_secret) = (grant.turn.clone(), grant.secret.expose().to_string());
    running
        .tx
        .send(Cmd::Grant(grant))
        .map_err(|_| NotSent::Off)?;
    let _lease = Lease {
        addr: running.addr,
        parts: vec![Box::new(OnTheWayOut {
            running: running.clone(),
            turn: turn.clone(),
            env: Vec::new(),
        })],
    };
    send_on(
        &running,
        &turn,
        &turn_secret,
        Some(d),
        req,
        through.within,
        through.placed,
    )
    .await
}

/// **An AI login's renewal, through the way out** (#1966 step 2), as
/// Ponto's refresh owner's goes: on a grant of its own,
/// `renew.<person>.<nonce>`, `host` alone, read only with `route` a read,
/// revoked after. Nothing real is in it, and nothing is placed: the refresh
/// token is in the body, which the way out never fills, so its answer --
/// the new tokens -- comes back as it was. Its secret is a throwaway, on a
/// placeholder the request never carries, since a grant needs both.
pub(crate) async fn send_renewal(
    home: &Path,
    person: &vilago_core::HumanId,
    host: &str,
    route: &str,
    req: Outgoing,
    within: Duration,
) -> std::result::Result<Answered, NotSent> {
    let running = running(home).ok_or(NotSent::Off)?;
    let grant = Grant {
        turn: format!("renew.{}.{}", safe(&person.0), &random_hex()[..12]),
        secret: Secret::new(random_hex()),
        entries: vec![Entry {
            connection: format!("{}-renew", crate::ai_login::CONNECTION),
            placeholder: "vilago-secret:_codex-renew".into(),
            secret: Secret::new(random_hex()),
            hosts: vec![host.to_string()],
            placements: vec![Placement::Header("authorization".into())],
            private_host: None,
            rule: Rule::ReadOnly,
            reads: vec![route.to_string()],
            reads_with_keys: vec![],
            changes: vec![],
            graphql: None,
            nobody_to_ask: true,
            token_endpoint: None,
            jwt: false,
            others_writing: vec![],
            sigv4: None,
            money: vec![],
            all_money: false,
            stores: vec![],
            storable: false,
            swap_only: None,
            refuses: None,
        }],
        allowed: vec![],
        pasted: Vec::new(),
        call: None,
    };
    vilago_proxy::check_grant(&grant).map_err(|e| NotSent::Refused(format!("{e:#}")))?;
    let (turn, turn_secret) = (grant.turn.clone(), grant.secret.expose().to_string());
    running
        .tx
        .send(Cmd::Grant(grant))
        .map_err(|_| NotSent::Off)?;
    let _lease = Lease {
        addr: running.addr,
        parts: vec![Box::new(OnTheWayOut {
            running: running.clone(),
            turn: turn.clone(),
            env: Vec::new(),
        })],
    };
    send_on(&running, &turn, &turn_secret, None, req, within, false).await
}

/// **The grant a request of the harness's own goes on** (step 9): `d`
/// alone, read only, with its reads and `through`'s, named
/// `<name>.<person>.<nonce>`. What [`send_through`] sends, and what each
/// exchange's tests rule by its host (Yuki's answer on t3844).
pub(crate) fn own_grant(
    person: &vilago_core::HumanId,
    d: &ponto::Description,
    secret: &vilago_core::Secret,
    through: &Through,
) -> Grant {
    let entry = entry_of(d, secret);
    let reads = entry.reads.iter().chain(&through.reads).cloned().collect();
    Grant {
        turn: format!(
            "{}.{}.{}",
            through.name,
            safe(&person.0),
            &random_hex()[..12]
        ),
        secret: Secret::new(random_hex()),
        // **Read only** (step 4): a check reads. One that would change
        // something is refused, whatever the connection's own rule. A
        // remote MCP server's endpoint is a read here alone (`Through`).
        entries: vec![Entry {
            rule: Rule::ReadOnly,
            reads,
            reads_with_keys: vec![],
            ..entry
        }],
        allowed: vec![],
        pasted: Vec::new(),
        call: None,
    }
}

/// **A request on a grant already sent**, as `turn` with `turn_secret`,
/// the connection's placeholder where it says, if `place`: what
/// [`send_through`] and [`call_as_turn`] share.
async fn send_on(
    running: &Running,
    turn: &str,
    turn_secret: &str,
    d: Option<&ponto::Description>,
    req: Outgoing,
    within: Duration,
    place: bool,
) -> std::result::Result<Answered, NotSent> {
    let failed = |what: &str, e: &dyn std::fmt::Display| NotSent::Failed(format!("{what}: {e}"));
    let ca = std::fs::read(running.trust.join(CA_FILE)).map_err(|e| failed("the CA", &e))?;
    let proxy = reqwest::Proxy::all(format!("http://{}", running.addr))
        .map_err(|e| failed("the proxy", &e))?
        .basic_auth(turn, turn_secret);
    let client = reqwest::Client::builder()
        .proxy(proxy)
        .tls_built_in_root_certs(false)
        .add_root_certificate(
            reqwest::Certificate::from_pem(&ca).map_err(|e| failed("the CA", &e))?,
        )
        .redirect(reqwest::redirect::Policy::none())
        .timeout(within)
        .build()
        .map_err(|e| failed("a client", &e))?;
    let (url, headers) = placed_if(place, d, req.url, req.headers);
    let mut rb = client.request(req.method, url);
    for (k, v) in headers {
        rb = rb.header(k, v);
    }
    if let Some(b) = req.body {
        rb = rb.body(b);
    }
    // **Never its address** (j2 on #1849): a failure is logged whole, and a
    // search's query is in its address.
    let mut resp = rb
        .send()
        .await
        .map_err(|e| NotSent::Failed(chain(&e.without_url())))?;
    if resp
        .headers()
        .get("x-vilago-proxy")
        .is_some_and(|v| v == "refused")
    {
        let words = resp.text().await.unwrap_or_default();
        let words = words.trim();
        return Err(NotSent::Refused(
            words
                .strip_prefix("vilago proxy: ")
                .unwrap_or(words)
                .to_string(),
        ));
    }
    let status = resp.status().as_u16();
    let headers = resp
        .headers()
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
        .collect();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let (mut body, mut cut) = (Vec::new(), false);
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| NotSent::Failed(chain(&e.without_url())))?
    {
        let room = ANSWER_MAX - body.len();
        if chunk.len() > room {
            body.extend_from_slice(&chunk[..room]);
            cut = true;
            break;
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Answered {
        status,
        content_type,
        body,
        cut,
        headers,
    })
}

/// **A turn's own call through one of its connections** (Ponto step 7,
/// `call_api`): on the turn's grant, as [`apply`] makes it for a CLI's
/// command -- the connection's rule, its always-ask list, the person's
/// yeses, a held change's card -- with its placeholder where the connection
/// says. Refused for a connection this turn may not use, an address that
/// isn't on one of its hosts, or a header that's the key's.
pub(crate) async fn call_as_turn(
    home: &Path,
    key: &InstanceKey,
    turn: &ponto::Turn,
    asker: crate::held::Asker,
    connection: &str,
    req: Outgoing,
) -> std::result::Result<Answered, NotSent> {
    let c = connection_for_call(home, key, turn, connection).map_err(NotSent::Refused)?;
    let d = &c.description;
    // **A key that signs is signed with here too** (#1935 section 3, step
    // 1): as its tools sign, with its key id and the placeholder
    // ([`signed_as_its_tools`]), at the addresses the way out signs for.
    let signs = d.placement == ponto::Placement::SigV4;
    let hosts: Vec<String> = d
        .hosts_now()
        .iter()
        .map(|h| h.as_str().to_string())
        .collect();
    let host = reqwest::Url::parse(&req.url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase));
    let on_its_host = host.as_deref().is_some_and(|h| {
        hosts.iter().any(|x| x == h)
            || d.private_host.as_ref().is_some_and(|p| p.name() == h)
            || (signs && vilago_proxy::sigv4_signs_for(&hosts, h))
    });
    if !on_its_host {
        return Err(NotSent::Refused(format!(
            "{} isn't on {connection}'s hosts: {}",
            req.url,
            d.hosts_now()
                .iter()
                .map(|h| h.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    let its_header = match &d.placement {
        ponto::Placement::Header { name, .. } => Some(name.to_ascii_lowercase()),
        _ => None,
    };
    let the_keys = req.headers.iter().any(|(k, _)| {
        let k = k.to_ascii_lowercase();
        matches!(
            k.as_str(),
            "authorization" | "proxy-authorization" | "cookie" | "host"
        ) || its_header.as_deref() == Some(k.as_str())
            // What signing puts on, and a session's token, which isn't its.
            || (signs
                && matches!(
                    k.as_str(),
                    "x-amz-date" | "x-amz-content-sha256" | "x-amz-security-token"
                ))
    });
    if the_keys {
        return Err(NotSent::Refused(
            "that header is the key's, and the harness puts it on: leave it out".into(),
        ));
    }
    // GitHub refuses a request with no User-Agent, as Setup's check knows.
    let mut req = req;
    if !req
        .headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
    {
        req.headers.push(("user-agent".into(), "vilago".into()));
    }
    if signs {
        let now = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        // **A link asked for** (#1935 section 3, step 4): presigned as its
        // tools presign one, for the way out to sign with the real key.
        let link = req
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case(vilago_proxy::LINK_HEADER));
        req = if link {
            presigned_as_its_tools(d, req, &now)?
        } else {
            signed_as_its_tools(d, req, &now)?
        };
    }
    let running = running(home).ok_or(NotSent::Off)?;
    let mut env = Vec::new();
    let lease = apply(home, key, &mut env, turn, asker).ok_or(NotSent::Off)?;
    let creds = env
        .iter()
        .find(|(k, _)| k == "HTTPS_PROXY")
        .and_then(|(_, v)| v.strip_prefix("http://"))
        .and_then(|r| r.rsplit_once('@'))
        .and_then(|(cred, _)| cred.split_once(':'))
        .map(|(t, s)| (t.to_string(), s.to_string()))
        .ok_or(NotSent::Off)?;
    let sent = send_on(
        &running,
        &creds.0,
        &creds.1,
        Some(d),
        req,
        crate::call_api::CALL_WITHIN,
        true,
    )
    .await;
    drop(lease);
    sent.map(|a| masked_answer(a, c.secret.expose(), &d.placeholder()))
}

/// **`req` signed as a SigV4 connection's tools sign it** (#1935 section 3,
/// step 1): by its key id, with its placeholder for the secret, for the
/// service and region its address says -- an AWS endpoint's on AWS's own
/// domain, else S3 in its person's region (R2's `auto`) -- at `amz_date`.
/// The way out finds the placeholder made the signature and signs it again
/// with the real key, so the key never leaves it, as for `aws` and `rclone`.
/// Sent to the address it was signed for, as the client writes it.
pub(crate) fn signed_as_its_tools(
    d: &ponto::Description,
    mut req: Outgoing,
    amz_date: &str,
) -> std::result::Result<Outgoing, NotSent> {
    let refused = |why: String| NotSent::Refused(why);
    let url = reqwest::Url::parse(&req.url).map_err(|e| refused(format!("{}: {e}", req.url)))?;
    let host = url
        .host_str()
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| refused(format!("{} has no host", req.url)))?;
    let Some(key_id) = d.asks.value.as_ref().and_then(|a| a.value.clone()) else {
        return Err(refused(format!(
            "{}'s access key id isn't filled in: connect it again in Setup",
            d.name
        )));
    };
    let (service, region) = signs_as(d, &host);
    let added = vilago_proxy::sigv4_sign(
        &d.placeholder(),
        &key_id,
        &region,
        &service,
        req.method.as_str(),
        url.as_str(),
        &req.headers,
        req.body.as_deref().unwrap_or_default(),
        amz_date,
    )
    .ok_or_else(|| {
        refused(format!(
            "{} couldn't be signed as AWS's tools sign",
            req.url
        ))
    })?;
    req.url = url.to_string();
    req.headers.extend(added);
    Ok(req)
}

/// **The service and region a SigV4 connection's tools sign for at
/// `host`**: an AWS endpoint's on AWS's own domain, else S3 in its person's
/// region (R2's `auto`).
fn signs_as(d: &ponto::Description, host: &str) -> (String, String) {
    let on_aws = d.hosts_now().iter().any(|h| h.as_str() == "amazonaws.com");
    match vilago_proxy::aws_scope(host) {
        Some(scope) if on_aws => scope,
        _ => (
            "s3".to_string(),
            d.asks.region_now().unwrap_or("us-east-1").to_string(),
        ),
    }
}

/// **How long `call_api`'s link lasts where its address doesn't say**: an
/// hour, as `aws s3 presign`'s.
const LINK_LASTS: u64 = 3600;

/// **`req`'s address presigned as a SigV4 connection's tools presign it**
/// (#1935 section 3, step 4): by its key id, with its placeholder, lasting
/// what its `X-Amz-Expires` says or [`LINK_LASTS`]. Sent with
/// [`vilago_proxy::LINK_HEADER`], the way out answers with the link signed
/// with the real key, and how long it may last is the way out's to say.
pub(crate) fn presigned_as_its_tools(
    d: &ponto::Description,
    mut req: Outgoing,
    amz_date: &str,
) -> std::result::Result<Outgoing, NotSent> {
    let refused = |why: String| NotSent::Refused(why);
    if req.body.as_deref().is_some_and(|b| !b.is_empty()) {
        return Err(refused(
            "a link is asked for with no body: the file goes up later, by whoever has the link"
                .into(),
        ));
    }
    let mut url =
        reqwest::Url::parse(&req.url).map_err(|e| refused(format!("{}: {e}", req.url)))?;
    let host = url
        .host_str()
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| refused(format!("{} has no host", req.url)))?;
    let Some(key_id) = d.asks.value.as_ref().and_then(|a| a.value.clone()) else {
        return Err(refused(format!(
            "{}'s access key id isn't filled in: connect it again in Setup",
            d.name
        )));
    };
    // **Its query as it came**, but how long: the way out signs exactly
    // these bytes, so none is encoded again here.
    let mut expires = LINK_LASTS;
    let mut kept: Vec<String> = Vec::new();
    for p in url
        .query()
        .unwrap_or("")
        .split('&')
        .filter(|p| !p.is_empty())
    {
        let (k, v) = p.split_once('=').unwrap_or((p, ""));
        let k = k.to_ascii_lowercase();
        if k == "x-amz-expires" {
            expires = v
                .parse()
                .map_err(|_| refused(format!("X-Amz-Expires is a number of seconds, not {v}")))?;
        } else if k.starts_with("x-amz-") {
            return Err(refused(format!(
                "{k} is the signature's, and the harness presigns it: leave it out"
            )));
        } else {
            kept.push(p.to_string());
        }
    }
    let q = kept.join("&");
    url.set_query((!q.is_empty()).then_some(q.as_str()));
    let (service, region) = signs_as(d, &host);
    req.url = vilago_proxy::sigv4_presign(
        &d.placeholder(),
        &key_id,
        &region,
        &service,
        req.method.as_str(),
        url.as_str(),
        amz_date,
        expires,
    )
    .ok_or_else(|| refused(format!("{} couldn't be presigned", req.url)))?;
    req.body = None;
    Ok(req)
}

/// **What `call_api` quotes, masked by the harness too** (step 8; j2's
/// note on #1396): the proxy masks its streams, and the harness, which
/// holds the key, masks the answer before it's quoted, its headers and
/// body both.
fn masked_answer(mut a: Answered, secret: &str, placeholder: &str) -> Answered {
    a.body = vilago_proxy::mask(&a.body, secret, placeholder);
    for (_, v) in a.headers.iter_mut() {
        *v = String::from_utf8_lossy(&vilago_proxy::mask(v.as_bytes(), secret, placeholder))
            .into_owned();
    }
    a
}

/// A request error and what caused it, without the URL.
fn chain(e: &reqwest::Error) -> String {
    let mut s = e.to_string();
    let mut at: Option<&dyn std::error::Error> = std::error::Error::source(e);
    while let Some(c) = at {
        s.push_str(": ");
        s.push_str(&c.to_string());
        at = c.source();
    }
    s
}

/// **The placeholder where the connection says**, on a request the harness
/// makes: in the header's template, in Basic's half, or as the query
/// parameter.
/// **Where the placeholder goes on a request of the harness's own**: where
/// `d`'s placement says, if `place` ([`Through::placed`]); nowhere if not.
fn placed_if(
    place: bool,
    d: Option<&ponto::Description>,
    url: String,
    headers: Vec<(String, String)>,
) -> (String, Vec<(String, String)>) {
    match d.filter(|_| place) {
        // Its person's user name in, where its Basic takes one.
        Some(d) => placed(&d.placement_now(), &d.placeholder(), url, headers),
        None => (url, headers),
    }
}

fn placed(
    p: &ponto::Placement,
    placeholder: &str,
    mut url: String,
    mut headers: Vec<(String, String)>,
) -> (String, Vec<(String, String)>) {
    use base64::Engine as _;
    match p {
        ponto::Placement::Header { name, template } => {
            headers.push((name.clone(), template.replacen("{}", placeholder, 1)));
        }
        ponto::Placement::Basic { username, password } => {
            let pair = format!(
                "{}:{}",
                username.replacen("{}", placeholder, 1),
                password.replacen("{}", placeholder, 1)
            );
            headers.push((
                "authorization".into(),
                format!(
                    "Basic {}",
                    base64::engine::general_purpose::STANDARD.encode(pair)
                ),
            ));
        }
        ponto::Placement::Query { name } => {
            // **Before any `#`** (deploy's N3 on #1361): a fragment ends a
            // URL, and `call_api` (step 7) will take an agent's.
            let fragment = url.find('#').map(|i| url.split_off(i));
            url.push(if url.contains('?') { '&' } else { '?' });
            url.push_str(&format!("{name}={placeholder}"));
            if let Some(f) = fragment {
                url.push_str(&f);
            }
        }
        // **Signed by its tools, not placed** (step 18c): the harness sends
        // none of its own yet ([`call_as_turn`] refuses one).
        ponto::Placement::SigV4 => {}
    }
    (url, headers)
}

/// **A turn's name on the proxy**: whose agent and a nonce, so no two
/// environments share one, and only characters a proxy URL's user name
/// can hold as they are.
fn turn_name(key: &InstanceKey) -> String {
    format!(
        "{}.{}.{}",
        safe(&key.human.0),
        safe(&key.agent.0),
        &random_hex()[..12]
    )
}

/// A name's characters a proxy URL's user name can hold as they are.
fn safe(s: &str) -> String {
    s.chars()
        .take(32)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub(crate) fn random_hex() -> String {
    vilago_core::hex::random(24).expect("the kernel's random numbers")
}

/// **The install's CA**: kept from the last start, or made now. The
/// certificate goes in the trust folder, readable in every sandbox; the key
/// stays with the harness's secrets.
fn ca(home: &Path, trust: &Path) -> Result<(String, Secret)> {
    let key_at = key_path(home);
    let cert_at = trust.join(CA_FILE);
    if let (Ok(k), Ok(c)) = (
        std::fs::read_to_string(&key_at),
        std::fs::read_to_string(&cert_at),
    ) {
        let k = Secret::new(k);
        // **Made again a year before its end** (deploy's N2 on #1359), so a
        // sandbox never trusts one that has run out.
        let lasts = vilago_proxy::Ca::not_after(&c)
            .is_ok_and(|end| end - vilago_core::now() as i64 > RENEW_BEFORE);
        if vilago_proxy::Ca::load(&c, &k).is_ok() && lasts {
            return Ok((c, k));
        }
    }
    let (cert, key) = vilago_proxy::Ca::generate()?;
    std::fs::create_dir_all(vilago_core::secrets::shared_dir(home))?;
    vilago_core::atomic::replace(&key_at, key.expose().as_bytes(), Some(0o600))
        .context("keeping the proxy's CA key")?;
    std::fs::create_dir_all(trust)?;
    vilago_core::atomic::replace(&cert_at, cert.as_bytes(), Some(0o644))
        .context("writing the proxy's CA")?;
    Ok((cert, key))
}

/// **The bundle a sandbox trusts**: the system's store, then the install's
/// CA. Made again at every start, so it follows the system's updates.
/// Without a system store there is no bundle, and no proxy: a sandbox
/// trusting only the install's CA would reach no other host.
fn write_bundle(trust: &Path, cert: &str) -> Result<()> {
    let Some(store) = SYSTEM_STORES.iter().find_map(|p| {
        std::fs::read_to_string(p)
            .ok()
            .filter(|s| s.contains("BEGIN CERTIFICATE"))
    }) else {
        bail!(
            "no system CA store at any of {SYSTEM_STORES:?}, so no bundle for sandboxes to trust"
        );
    };
    let mut bundle = store;
    if !bundle.ends_with('\n') {
        bundle.push('\n');
    }
    bundle.push_str(cert);
    std::fs::create_dir_all(trust)?;
    vilago_core::atomic::replace(&trust.join(BUNDLE_FILE), bundle.as_bytes(), Some(0o644))
        .context("writing the trust bundle")
}

/// **`vilago proxy` confines itself before it reads a line** (j2's T1): the
/// system's files and libraries read-only, for the resolver and anything
/// `getaddrinfo` loads, and the network. No `/proc`, and nothing of
/// `~/.vilago` but **its own folder** ([`SPILL_ENV`]), read-write: the one
/// place it writes, a held change's body over 1 MiB while it waits for its
/// yes (#1970; j2's review of #1977). So code run in it through a parser bug
/// reaches the secrets it holds, the network, and the bodies it's holding,
/// and no other file.
pub(crate) fn confine_self() -> Result<()> {
    let mut sb = vilago_sandbox::Sandbox::new().ro("/etc").ro("/usr");
    // A folder, not a link: one in its place fails the build, so the proxy
    // doesn't start.
    if let Some(d) = std::env::var_os(SPILL_ENV) {
        sb = sb.rw_dir_exact(d);
    }
    for p in ["/lib", "/lib64"] {
        if Path::new(p).is_dir() {
            sb = sb.ro(p);
        }
    }
    // As an agent's sandbox has them (`turn_spawned`): nss-resolve's socket.
    for p in ["/run/systemd/resolve", "/run/nscd", "/run/resolvconf"] {
        if Path::new(p).exists() {
            sb = sb.ro_with_sockets(p);
        }
    }
    sb.allow_network().build()?.apply_to_self()
}

/// **A proxy that is only its pipe, for tests**: what [`apply`] sends for
/// a home, a test reads.
#[cfg(test)]
pub(crate) struct Fake(mpsc::UnboundedReceiver<Cmd>);

#[cfg(test)]
impl Fake {
    pub(crate) fn on(home: &Path) -> Fake {
        Fake::on_at(home, 4711)
    }

    /// **One on `port`**, in place of the one running: a way out that
    /// restarted, on another port.
    pub(crate) fn on_at(home: &Path, port: u16) -> Fake {
        let (tx, rx) = mpsc::unbounded_channel();
        proxies(home).running.lock().unwrap().insert(
            home.to_path_buf(),
            Arc::new(Running {
                tx,
                addr: std::net::SocketAddr::from(([127, 0, 0, 1], port)),
                trust: vilago_tools::proxy_trust_dir(home),
                pid: None,
            }),
        );
        Fake(rx)
    }

    /// Everything sent since the last call: the grants, and the turns
    /// revoked.
    pub(crate) fn sent(&mut self) -> (Vec<Grant>, Vec<String>) {
        let (mut grants, mut revoked) = (Vec::new(), Vec::new());
        while let Ok(c) = self.0.try_recv() {
            match c {
                Cmd::Grant(g) => grants.push(g),
                Cmd::Revoke(t) => revoked.push(t),
            }
        }
        (grants, revoked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    const CHILD: &str = "VILAGO_PROXY_TEST_CHILD";

    fn scratch(tag: &str) -> PathBuf {
        vilago_core::test_support::scratch(&format!("vilagoproxy-{tag}"))
    }

    /// The proxy's process, confined as `vilago proxy` confines itself, when
    /// a test here starts this binary as it; otherwise nothing.
    #[test]
    fn proxy_child() {
        if std::env::var_os(CHILD).is_some() {
            use std::io::Write as _;
            // libtest's `test ... ` has no newline yet.
            let _ = std::io::stdout().write_all(b"\n");
            let _ = std::io::stdout().flush();
            if let Err(e) = confine_self() {
                eprintln!("vilago proxy: cannot confine itself: {e:#}");
                std::process::exit(1);
            }
            std::process::exit(vilago_proxy::process_main());
        }
    }

    fn child() -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "proxy::tests::proxy_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_clear()
        .env(CHILD, "1");
        cmd
    }

    fn key() -> InstanceKey {
        InstanceKey::new("yuki", "j1")
    }

    fn owners_env() -> Vec<(String, String)> {
        vec![
            ("GIT_AUTHOR_NAME".into(), "Unu".into()),
            ("GH_TOKEN".into(), "ghp_REAL0123456789".into()),
            ("GITHUB_TOKEN".into(), "ghp_REAL0123456789".into()),
        ]
    }

    fn get<'a>(env: &'a [(String, String)], k: &str) -> Option<&'a str> {
        env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
    }

    fn fake(home: &Path) -> mpsc::UnboundedReceiver<Cmd> {
        Fake::on(home).0
    }

    #[test]
    fn without_a_proxy_the_environment_is_as_it_was() {
        let home = scratch(&line!().to_string());
        let mut env = owners_env();
        assert!(apply(home.as_path(), &key(), &mut env, &owners_turn(), asker()).is_none());
        assert_eq!(env, owners_env());
    }

    /// **A held line is put to its person, and their yes goes in that
    /// agent's later grants until it's spent** (step 4b): the line as the
    /// pipe reads it, the grants as `apply` makes them.
    #[tokio::test]
    async fn a_held_line_is_asked_about_and_its_yes_granted_until_spent() {
        let home = scratch(&line!().to_string());
        let mut proxy = Fake::on(home.as_path());
        let grant_now = |proxy: &mut Fake, key: &InstanceKey| {
            let mut env = owners_env();
            drop(apply(home.as_path(), key, &mut env, &owners_turn(), asker()).expect("a lease"));
            proxy.sent().0.remove(0)
        };
        let g = grant_now(&mut proxy, &key());
        assert!(g.allowed.is_empty());
        let line: LogLine = serde_json::from_value(serde_json::json!({
            "turn": g.turn, "what": "held", "host": "api.github.com", "port": 443,
            "method": "POST", "path": "/user/keys", "status": 403,
            "connections": ["github"],
            "held": { "body_sha256": "ab".repeat(32), "body_start": "{}" },
        }))
        .unwrap();
        // Read after the command that sent it ended, its lease with it.
        on_line(home.as_path(), FromProxy::Log(line));
        let actions = vilago_core::OwnerActions::open(home.as_path()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let p = loop {
            if let Some(w) = actions.waiting_all().unwrap().pop() {
                break w.proposal;
            }
            assert!(Instant::now() < deadline, "no card in time");
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert_eq!(p.conv, asker().conv);
        actions.asked(p.seq, 7).unwrap();
        let yes = actions.answer(p.seq, &key().human, true).unwrap().unwrap();
        crate::questions::run_action(home.as_path(), &yes).unwrap();
        let g = grant_now(&mut proxy, &key());
        assert_eq!(g.allowed.len(), 1);
        assert_eq!(g.allowed[0].path, "/user/keys");
        let other = grant_now(&mut proxy, &InstanceKey::new("yuki", "j2"));
        assert!(other.allowed.is_empty(), "another agent's grant");
        on_line(
            home.as_path(),
            FromProxy::Used {
                turn: g.turn.clone(),
                id: g.allowed[0].id.clone(),
            },
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        while !crate::held::yeses_for(home.as_path(), &key(), &["github"]).is_empty() {
            assert!(Instant::now() < deadline, "not spent in time");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(grant_now(&mut proxy, &key()).allowed.is_empty(), "spent");
    }

    #[test]
    fn the_github_token_goes_into_the_grant_and_a_placeholder_into_the_environment() {
        let home = scratch(&line!().to_string());
        let mut sent = fake(home.as_path());
        let mut env = owners_env();
        let lease =
            apply(home.as_path(), &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        assert_eq!(get(&env, "GH_TOKEN"), Some(GITHUB_PLACEHOLDER));
        assert_eq!(get(&env, "GITHUB_TOKEN"), Some(GITHUB_PLACEHOLDER));
        assert!(!format!("{env:?}").contains("ghp_REAL"), "{env:?}");
        let Ok(Cmd::Grant(g)) = sent.try_recv() else {
            panic!("no grant")
        };
        assert_eq!(g.entries.len(), 1);
        let e = &g.entries[0];
        assert_eq!(e.secret.expose(), "ghp_REAL0123456789");
        assert_eq!(e.placeholder, GITHUB_PLACEHOLDER);
        assert_eq!(
            e.hosts,
            [
                "api.github.com",
                "github.com",
                "uploads.github.com",
                "raw.githubusercontent.com"
            ]
        );
        assert!(e.placements.contains(&Placement::Basic));
        // The proxy, with this grant's own credentials, and the CA.
        let url = format!("http://{}:{}@127.0.0.1:4711", g.turn, g.secret.expose());
        for k in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
            assert_eq!(get(&env, k), Some(url.as_str()), "{k}");
        }
        let trust = vilago_tools::proxy_trust_dir(home.as_path());
        let bundle = trust.join("bundle.pem").to_string_lossy().into_owned();
        for k in [
            "SSL_CERT_FILE",
            "REQUESTS_CA_BUNDLE",
            "CURL_CA_BUNDLE",
            "AWS_CA_BUNDLE",
            "GIT_SSL_CAINFO",
        ] {
            assert_eq!(get(&env, k), Some(bundle.as_str()), "{k}");
        }
        assert_eq!(
            get(&env, "NODE_EXTRA_CA_CERTS").unwrap(),
            trust.join("ca.pem").to_string_lossy()
        );
        assert_eq!(get(&env, "NODE_USE_ENV_PROXY"), Some("1"));
        let direct = get(&env, "NO_PROXY").unwrap();
        assert!(direct.starts_with("localhost,127.0.0.1,::1,"), "{direct}");
        assert!(
            direct.contains("192.168.0.0/16") && direct.contains(".local"),
            "{direct}"
        );
        assert!(
            !direct.contains("169.254"),
            "the metadata service goes through the proxy"
        );
        // The rest of the environment is untouched.
        assert_eq!(get(&env, "GIT_AUTHOR_NAME"), Some("Unu"));
        // Dropped, it's revoked.
        let turn = g.turn.clone();
        drop(lease);
        assert!(matches!(sent.try_recv(), Ok(Cmd::Revoke(t)) if t == turn));
    }

    #[test]
    fn an_environment_with_no_token_gets_the_proxy_and_a_grant_with_nothing_in_it() {
        let home = scratch(&line!().to_string());
        let mut sent = fake(home.as_path());
        // A turn somebody else started: `command_env` gave no token.
        let mut env = vec![("GIT_AUTHOR_NAME".to_string(), "Unu".to_string())];
        let _lease =
            apply(home.as_path(), &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        let Ok(Cmd::Grant(g)) = sent.try_recv() else {
            panic!("no grant")
        };
        assert!(g.entries.is_empty());
        assert!(get(&env, "GH_TOKEN").is_none());
        assert!(get(&env, "HTTPS_PROXY").is_some());
    }

    #[test]
    fn each_environment_gets_a_turn_and_secret_of_its_own() {
        let home = scratch(&line!().to_string());
        let mut sent = fake(home.as_path());
        let (mut a, mut b) = (owners_env(), owners_env());
        let _la = apply(home.as_path(), &key(), &mut a, &owners_turn(), asker()).unwrap();
        let _lb = apply(home.as_path(), &key(), &mut b, &owners_turn(), asker()).unwrap();
        let (Ok(Cmd::Grant(ga)), Ok(Cmd::Grant(gb))) = (sent.try_recv(), sent.try_recv()) else {
            panic!("two grants")
        };
        assert_ne!(ga.turn, gb.turn);
        assert_ne!(ga.secret.expose(), gb.secret.expose());
        assert!(ga.turn.starts_with("yuki.j1."), "{}", ga.turn);
        assert!(vilago_proxy::check_grant(&ga).is_ok());
    }

    #[test]
    fn the_log_says_refusals_and_where_a_secret_went_and_nothing_else() {
        let line = |what, connections: &[&str], reason: Option<&str>| LogLine {
            turn: Some("yuki.j1.abc".into()),
            what,
            host: "api.github.com".into(),
            port: 443,
            method: Some("POST".into()),
            path: Some("/graphql".into()),
            operation: None,
            status: Some(200),
            connections: connections.iter().map(|s| s.to_string()).collect(),
            reason: reason.map(str::to_string),
            held: None,
            read_others: false,
        };
        assert_eq!(
            logged(&line(What::Request, &["github"], None)).unwrap(),
            "vilago: proxy: yuki.j1.abc POST api.github.com:443/graphql 200 with github's secret"
        );
        assert_eq!(
            logged(&line(What::Refused, &[], Some("the address is private"))).unwrap(),
            "vilago: proxy: refused yuki.j1.abc's POST api.github.com:443/graphql: the address is private"
        );
        assert!(logged(&line(What::Request, &[], None)).is_none());
        assert!(logged(&line(What::Tunnel, &[], None)).is_none());
    }

    #[test]
    fn the_ca_is_kept_with_the_secrets_and_the_bundle_is_the_store_and_it() {
        let home = scratch(&line!().to_string());
        let trust = vilago_tools::proxy_trust_dir(home.as_path());
        let (cert, key) = ca(home.as_path(), &trust).unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&key_path(home.as_path())), 0o600);
        assert!(!std::fs::read_dir(&trust)
            .unwrap()
            .any(|e| std::fs::read_to_string(e.unwrap().path())
                .unwrap()
                .contains("PRIVATE KEY")));
        // The same CA next start.
        let (again, key_again) = ca(home.as_path(), &trust).unwrap();
        assert_eq!(
            (cert.as_str(), key.expose()),
            (again.as_str(), key_again.expose())
        );
        write_bundle(&trust, &cert).unwrap();
        let bundle = std::fs::read_to_string(trust.join(BUNDLE_FILE)).unwrap();
        assert!(bundle.ends_with(&cert));
        assert!(
            bundle.matches("BEGIN CERTIFICATE").count() > 10,
            "the system's store too"
        );
    }

    async fn connect(addr: SocketAddr, target: &str, auth: Option<&str>) -> u16 {
        answer(addr, target, auth).await.0
    }

    /// A `CONNECT`'s status and the proxy's words.
    async fn answer(addr: SocketAddr, target: &str, auth: Option<&str>) -> (u16, String) {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let a = auth
            .map(|a| format!("Proxy-Authorization: {a}\r\n"))
            .unwrap_or_default();
        s.write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n{a}\r\n").as_bytes())
            .await
            .unwrap();
        let mut head = Vec::new();
        let mut b = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            let n = tokio::time::timeout(std::time::Duration::from_secs(10), s.read(&mut b))
                .await
                .expect("an answer in time")
                .unwrap();
            if n == 0 {
                break;
            }
            head.push(b[0]);
        }
        let head = String::from_utf8_lossy(&head).to_string();
        let status = head
            .split_whitespace()
            .nth(1)
            .and_then(|x| x.parse().ok())
            .unwrap_or(0);
        let len = head
            .lines()
            .find_map(|l| {
                l.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .and_then(|v| v.trim().parse::<usize>().ok())
            })
            .unwrap_or(0);
        let mut body = vec![0u8; len];
        let _ = s.read_exact(&mut body).await;
        (status, String::from_utf8_lossy(&body).to_string())
    }

    fn basic(url: &str) -> String {
        use base64::Engine as _;
        let creds = url
            .strip_prefix("http://")
            .and_then(|u| u.rsplit_once('@'))
            .unwrap()
            .0;
        format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(creds)
        )
    }

    /// **The real proxy, confined as `vilago proxy` confines itself**, given
    /// a grant by [`apply`] and the revoke by dropping its lease, over its
    /// pipe.
    #[tokio::test]
    async fn a_confined_proxy_takes_an_environments_grant_and_its_revoke() {
        if !crate::fake_cli::confinable() {
            return;
        }
        let home = scratch(&line!().to_string());
        let addr = start_with(home.as_path(), || Ok(child())).await.unwrap();
        let mut env = owners_env();
        let lease =
            apply(home.as_path(), &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        let auth = basic(get(&env, "HTTPS_PROXY").unwrap());
        // Its credentials are taken -- and private addresses refused -- so the
        // grant arrived; and "localhost" was looked up inside the sandbox, or
        // the refusal would be the lookup's.
        let (status, words) = answer(addr, "localhost:9", Some(&auth)).await;
        assert_eq!(status, 403, "{words}");
        assert!(words.contains("private"), "{words}");
        assert_eq!(connect(addr, "127.0.0.1:9", None).await, 407);
        drop(lease);
        let mut status = 0;
        for _ in 0..100 {
            status = connect(addr, "127.0.0.1:9", Some(&auth)).await;
            if status == 407 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(status, 407, "revoked with the lease");
    }

    /// **An address of this machine on a private network**, not loopback:
    /// a private host the proxy may reach, where a test's stand-in listens.
    fn a_private_address() -> Option<std::net::Ipv4Addr> {
        let mut found = None;
        let mut ifs: *mut libc::ifaddrs = std::ptr::null_mut();
        // SAFETY: getifaddrs fills `ifs` with a list freed below, once; each
        // entry's address is read only where it says it's an AF_INET one.
        unsafe {
            if libc::getifaddrs(&mut ifs) != 0 {
                return None;
            }
            let mut at = ifs;
            while !at.is_null() {
                let a = (*at).ifa_addr;
                if !a.is_null() && i32::from((*a).sa_family) == libc::AF_INET {
                    let sin = &*(a as *const libc::sockaddr_in);
                    let ip = std::net::Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                    let [x, y, ..] = ip.octets();
                    if ip.is_private() || (x == 100 && (64..128).contains(&y)) {
                        found = Some(ip);
                        break;
                    }
                }
                at = (*at).ifa_next;
            }
            libc::freeifaddrs(ifs);
        }
        found
    }

    /// **A server on `ip` that answers each request with its body's length
    /// and SHA-256**, and counts the requests it got.
    async fn a_hashing_stand_in(
        ip: std::net::Ipv4Addr,
    ) -> (SocketAddr, Arc<std::sync::atomic::AtomicUsize>) {
        use sha2::Digest as _;
        let l = tokio::net::TcpListener::bind((ip, 0)).await.unwrap();
        let addr = l.local_addr().unwrap();
        let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let seen = counted.clone();
                tokio::spawn(async move {
                    let mut got = Vec::new();
                    let mut b = vec![0u8; 64 * 1024];
                    let end = loop {
                        if let Some(i) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                            break i + 4;
                        }
                        let n = s.read(&mut b).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        got.extend_from_slice(&b[..n]);
                    };
                    let head = String::from_utf8_lossy(&got[..end]).to_ascii_lowercase();
                    let len = head
                        .lines()
                        .find_map(|l| {
                            l.strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    while got.len() - end < len {
                        let n = s.read(&mut b).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        got.extend_from_slice(&b[..n]);
                    }
                    let body = &got[end..];
                    seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let said = format!("{} {:x}", body.len(), sha2::Sha256::digest(body));
                    let _ = s
                        .write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\n\
                                 content-length: {}\r\nconnection: close\r\n\r\n{said}",
                                said.len()
                            )
                            .as_bytes(),
                        )
                        .await;
                });
            }
        });
        (addr, seen)
    }

    /// **A held change over 1 MiB through the confined proxy** (#1970; j2's
    /// review of #1977): its body goes to the proxy's own folder, the one
    /// place it may write, so it's held for a yes rather than refused as
    /// one that didn't arrive whole. After the yes it reaches the server
    /// byte for byte, and nothing of it before. Held as money is (#2039):
    /// the NAS, made by hand, reaches a payment service's host too.
    #[tokio::test]
    async fn a_confined_proxy_holds_a_2_mib_change_and_sends_it_whole_after_a_yes() {
        use sha2::Digest as _;
        if !crate::fake_cli::confinable() {
            return;
        }
        let Some(ip) = a_private_address() else {
            eprintln!("no private address on this machine for the stand-in: not run");
            return;
        };
        let (server, seen) = a_hashing_stand_in(ip).await;
        let home = scratch(&line!().to_string());
        let nas = description(&format!(
            r#"{{"id": "nas", "name": "NAS", "about": "", "kind": "web_api",
            "engine": "token", "private_host": "http://{server}", "hosts": ["api.paypal.com"],
            "placement": {{"header": {{"name": "Authorization", "template": "Bearer {{}}"}}}},
            "placeholder": {{"env": ["NAS_TOKEN"]}},
            "terms": "not_checked", "origin": "by_hand"}}"#
        ));
        assert_eq!(nas.rule, ponto::Rule::ReadAndChange);
        assert!(ponto::moves_all_money(&nas));
        linked(&home, &[nas]);
        start_with(home.as_path(), || Ok(child())).await.unwrap();
        let spill = vilago_tools::proxy_spill_dir(&home);
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&spill).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "{mode:o}");
        }
        let body: Vec<u8> = (0..2 * 1024 * 1024 + 3).map(|i| (i % 251) as u8).collect();
        let want = format!("{} {:x}", body.len(), sha2::Sha256::digest(&body));
        let post = || Outgoing {
            method: reqwest::Method::POST,
            url: format!("http://{server}/upload"),
            headers: vec![("Content-Type".into(), "application/octet-stream".into())],
            body: Some(body.clone()),
        };
        let (k, turn) = (key(), owners_turn());
        let call = || call_as_turn(&home, &k, &turn, asker(), "nas", post());
        match call().await {
            Err(NotSent::Refused(w)) => {
                assert!(w.contains("held for your person's yes"), "{w}")
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            seen.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "sent before a yes"
        );
        let actions = vilago_core::OwnerActions::open(home.as_path()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let p = loop {
            let card = actions.waiting_all().unwrap().into_iter().find(|w| {
                matches!(&w.proposal.what,
                    vilago_core::actions::Action::ConnectionChange(c) if c.path == "/upload")
            });
            if let Some(w) = card {
                break w.proposal;
            }
            assert!(Instant::now() < deadline, "no card in time");
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        actions.asked(p.seq, 7).unwrap();
        let yes = actions.answer(p.seq, &p.human, true).unwrap().unwrap();
        crate::questions::run_action(home.as_path(), &yes).unwrap();
        let a = call().await.unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(a.status, 200);
        assert_eq!(String::from_utf8_lossy(&a.body), want, "not byte for byte");
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 1);
        // Its file goes once it's sent.
        let deadline = Instant::now() + Duration::from_secs(5);
        while std::fs::read_dir(&spill).unwrap().next().is_some() {
            assert!(
                Instant::now() < deadline,
                "a body left in {}",
                spill.display()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// **Each start empties the proxy's own folder** (#1970; j2's review of
    /// #1977): a body a proxy that died mid-read left there goes, and the
    /// folder is 0700 again.
    #[test]
    fn the_proxys_own_folder_is_emptied_and_0700_at_each_start() {
        use std::os::unix::fs::PermissionsExt as _;
        let home = scratch(&line!().to_string());
        let spill = vilago_tools::proxy_spill_dir(&home);
        std::fs::create_dir_all(&spill).unwrap();
        std::fs::set_permissions(&spill, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(spill.join("vilago-proxy-1-0.body"), b"left").unwrap();
        fresh_spill_dir(&spill).unwrap();
        assert!(std::fs::read_dir(&spill).unwrap().next().is_none());
        let mode = std::fs::metadata(&spill).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "{mode:o}");
    }

    fn with_helper(mut env: Vec<(String, String)>) -> Vec<(String, String)> {
        env.push(("GIT_CONFIG_COUNT".into(), "1".into()));
        env.push(("GIT_CONFIG_KEY_0".into(), "credential.helper".into()));
        env.push((
            "GIT_CONFIG_VALUE_0".into(),
            "!f() { echo password=$GH_TOKEN; }; f".into(),
        ));
        env
    }

    fn holds_githubs(env: &[(String, String)]) -> bool {
        env.iter()
            .any(|(k, _)| k == "GH_TOKEN" || k == "GITHUB_TOKEN" || k.starts_with("GIT_CONFIG_"))
    }

    /// **A home that asked for the proxy and has none gets no GitHub token**
    /// (deploy's S1 on #1359), and keeps the rest of its environment.
    #[test]
    fn a_home_that_wants_a_proxy_and_has_none_gets_no_github_token() {
        let home = scratch(&line!().to_string());
        want(&home);
        let mut env = with_helper(owners_env());
        assert!(apply(&home, &key(), &mut env, &owners_turn(), asker()).is_none());
        assert!(!holds_githubs(&env), "{env:?}");
        assert_eq!(get(&env, "GIT_AUTHOR_NAME"), Some("Unu"));
        assert!(get(&env, "HTTPS_PROXY").is_none());
    }

    #[tokio::test]
    async fn a_proxy_that_fails_to_start_fails_closed() {
        let home = scratch(&line!().to_string());
        let started = start_with(&home, || {
            Ok(tokio::process::Command::new("/nonexistent/vilago"))
        })
        .await;
        assert!(started.is_err());
        let mut env = with_helper(owners_env());
        assert!(apply(&home, &key(), &mut env, &owners_turn(), asker()).is_none());
        assert!(!holds_githubs(&env), "{env:?}");
    }

    #[test]
    fn a_grant_the_proxy_would_refuse_fails_closed() {
        let home = scratch(&line!().to_string());
        want(&home);
        let mut sent = fake(&home);
        // A key with a placeholder in it: the proxy refuses the grant whole.
        let mut env = with_helper(vec![(
            "GH_TOKEN".to_string(),
            format!("ghp_x {GITHUB_PLACEHOLDER}"),
        )]);
        assert!(apply(&home, &key(), &mut env, &owners_turn(), asker()).is_none());
        assert!(!holds_githubs(&env), "{env:?}");
        assert!(sent.try_recv().is_err(), "no grant sent");
    }

    /// **A proxy that exits fails closed, and runs again** (deploy's S1 on
    /// #1359, with its option): killed, it's out of use at once, and back
    /// after the first wait.
    #[tokio::test]
    async fn a_proxy_that_exits_fails_closed_and_runs_again() {
        if !crate::fake_cli::confinable() {
            return;
        }
        let home = scratch(&line!().to_string());
        start_with(home.as_path(), || Ok(child())).await.unwrap();
        let pid = running(&home).and_then(|r| r.pid).expect("its pid") as i32;
        unsafe { libc::kill(pid, libc::SIGKILL) };
        let gone = async {
            while is_running(&home) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), gone)
            .await
            .expect("out of use");
        let mut env = with_helper(owners_env());
        assert!(apply(&home, &key(), &mut env, &owners_turn(), asker()).is_none());
        assert!(!holds_githubs(&env), "{env:?}");
        let back = async {
            while !is_running(&home) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), back)
            .await
            .expect("running again");
        let mut env = owners_env();
        let _lease = apply(&home, &key(), &mut env, &owners_turn(), asker())
            .expect("a lease from the new one");
        assert_eq!(get(&env, "GH_TOKEN"), Some(GITHUB_PLACEHOLDER));
        assert_ne!(running(&home).and_then(|r| r.pid), Some(pid as u32));
    }

    /// **A CA close to its end is made again** (deploy's N2 on #1359).
    #[test]
    fn a_ca_with_less_than_a_year_left_is_made_again() {
        let home = scratch(&line!().to_string());
        let trust = vilago_tools::proxy_trust_dir(&home);
        let (old, old_key) = vilago_proxy::Ca::generate_for(200).unwrap();
        std::fs::create_dir_all(&trust).unwrap();
        std::fs::create_dir_all(vilago_core::secrets::shared_dir(&home)).unwrap();
        std::fs::write(trust.join(CA_FILE), &old).unwrap();
        std::fs::write(key_path(&home), old_key.expose()).unwrap();
        let (cert, _) = ca(&home, &trust).unwrap();
        assert_ne!(cert, old, "kept a CA with 200 days left");
        let end = vilago_proxy::Ca::not_after(&cert).unwrap();
        assert!(end - vilago_core::now() as i64 > 4 * 365 * 86_400);
        // And a fresh one is kept.
        assert_eq!(ca(&home, &trust).unwrap().0, cert);
    }

    /// What a grant here was made for: a turn in its person's one-to-one.
    fn asker() -> crate::held::Asker {
        crate::held::Asker {
            conv: vilago_core::ConvId("d:yuki".into()),
            turn: vilago_core::TurnId("turn-1".into()),
            task: None,
            operator: Some(vilago_core::HumanId("yuki".into())),
        }
    }

    fn owners_turn() -> ponto::Turn {
        ponto::Turn {
            agent: key(),
            started_by: ponto::StartedBy::TheirPerson,
            envoy: false,
            place: ponto::Place::TheirOneToOne,
            unattended: false,
        }
    }

    /// A part that says what it is and when it goes.
    struct Part(&'static str, Arc<Mutex<Vec<&'static str>>>);

    impl GrantPart for Part {
        fn env(&self) -> Vec<(String, String)> {
            vec![("PART".into(), self.0.into()), (self.0.into(), "1".into())]
        }

        fn sandbox_paths(&self) -> Vec<PathBuf> {
            vec![PathBuf::from(format!("/run/{}", self.0))]
        }
    }

    impl Drop for Part {
        fn drop(&mut self) {
            self.1.lock().unwrap().push(self.0);
        }
    }

    /// **A grant is its parts** (#1526 P1 (b)): each part's variables set
    /// once, a later part's over an earlier's; every part's paths for its
    /// sandboxes; and each part gone with the lease, in the order it was
    /// made -- the grant on the way out, which `apply` makes first, before
    /// the files and the broker that use it.
    #[test]
    fn a_grant_is_its_parts() {
        let gone = Arc::new(Mutex::new(Vec::new()));
        let lease = Lease {
            addr: "127.0.0.1:9".parse().unwrap(),
            parts: vec![
                Box::new(Part("first", gone.clone())),
                Box::new(Part("second", gone.clone())),
            ],
        };
        let mut env = vec![
            ("PART".to_string(), "before".to_string()),
            ("PART".to_string(), "twice".to_string()),
            ("KEPT".to_string(), "yes".to_string()),
        ];
        for p in &lease.parts {
            set_env(&mut env, p.env());
        }
        assert_eq!(
            env,
            [
                ("KEPT".to_string(), "yes".to_string()),
                ("first".to_string(), "1".to_string()),
                ("PART".to_string(), "second".to_string()),
                ("second".to_string(), "1".to_string()),
            ]
        );
        assert_eq!(
            lease.sandbox_paths(),
            [PathBuf::from("/run/first"), PathBuf::from("/run/second")]
        );
        drop(lease);
        assert_eq!(*gone.lock().unwrap(), ["first", "second"]);
    }

    /// **A turn's grant brings its SSH broker, and takes it away** (step
    /// 17a): the grant's own directory, named in the environment, held by
    /// the lease and gone with it. A turn of somebody else's gets none.
    #[test]
    fn a_grant_brings_its_ssh_broker_and_ends_it() {
        let home = scratch("ssh-lease");
        let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
        let conn = ponto::ssh::SshConnection {
            id: ponto::Id::parse("home").unwrap(),
            name: "Home server".into(),
            servers: vec![ponto::ssh::SshServer {
                name: "home".into(),
                address: "100.101.102.103".into(),
                port: 22,
                users: vec!["jexample".into()],
                host_keys: vec![
                    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOx0wd4m4zEhSYV0hQGZ6Yk4sT3U5HtnN4vT5bTq3H3S"
                        .into(),
                ],
            }],
            groups: false,
        };
        ponto::ssh::link(&cfg, &conn, Some(&crate::ssh_grant::new_seed()), 1).unwrap();
        let _sent = Fake::on(&home);
        let mut env = owners_env();
        let lease = apply(&home, &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        let [dir] = lease
            .sandbox_paths()
            .try_into()
            .expect("its SSH directory alone");
        // **The grant's folder, its broker's in it** (#1526 P1 (c)).
        assert_eq!(
            get(&env, "SSH_AUTH_SOCK"),
            Some(dir.join("ssh/agent").to_str().unwrap())
        );
        assert!(dir.join("ssh/config").is_file());
        drop(lease);
        assert!(!dir.exists(), "it goes with the grant");
        let mut theirs = owners_turn();
        theirs.started_by = ponto::StartedBy::SomebodyElse;
        let mut env = owners_env();
        let lease = apply(&home, &key(), &mut env, &theirs, asker()).expect("a lease");
        assert!(lease.sandbox_paths().is_empty());
        assert_eq!(get(&env, "SSH_AUTH_SOCK"), None);
    }

    fn description(json: &str) -> ponto::Description {
        let d: ponto::Description = serde_json::from_str(json).unwrap();
        d.check().unwrap();
        d
    }

    fn linear() -> ponto::Description {
        description(
            r#"{"id": "linear", "name": "Linear", "about": "", "kind": "web_api",
            "engine": "token", "hosts": ["api.linear.app"],
            "placement": {"header": {"name": "Authorization", "template": "{}"}},
            "placeholder": {"env": ["LINEAR_API_KEY"]},
            "terms": "not_checked", "origin": "by_hand"}"#,
        )
    }

    fn home_assistant() -> ponto::Description {
        description(
            r#"{"id": "home-assistant", "name": "Home Assistant", "about": "", "kind": "web_api",
            "engine": "token", "private_host": "http://homeassistant.local:8123",
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "placeholder": {"env": ["HASS_TOKEN"]}, "groups": true,
            "terms": "not_checked", "origin": "by_hand"}"#,
        )
    }

    fn own_github() -> ponto::Description {
        description(
            r#"{"id": "github", "name": "GitHub", "about": "", "kind": "web_api",
            "engine": "token", "hosts": ["api.github.com", "github.com"],
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "placeholder": {"env": ["GH_TOKEN"]},
            "terms": "not_checked", "origin": "by_hand"}"#,
        )
    }

    /// Links `ds` as the person's, with keys `REAL-<id>`.
    fn linked(home: &Path, ds: &[ponto::Description]) {
        let dir = crate::config::Config::capabilities_config_dir(home, "yuki");
        for d in ds {
            let key = vilago_core::Secret::from(format!("REAL-{}", d.id).as_str());
            ponto::link(&dir, d, &key, 1).unwrap();
        }
    }

    /// The next grant sent, past any revokes.
    fn granted(sent: &mut mpsc::UnboundedReceiver<Cmd>) -> Grant {
        loop {
            match sent.try_recv() {
                Ok(Cmd::Grant(g)) => return g,
                Ok(Cmd::Revoke(_)) => continue,
                Err(_) => panic!("no grant"),
            }
        }
    }

    /// **The rule and the lists go with a connection** (step 4); a new one
    /// reads and changes freely (#2039, D1), and the install's GitHub token
    /// changes freely, keys, hooks and members too, but a sponsorship.
    #[test]
    fn a_connections_rule_and_lists_go_with_it_and_githubs_token_holds_only_money() {
        let mut d = linear();
        d.rule = ponto::Rule::ReadOnly;
        d.changes = vec!["GET /logout".into()];
        d.graphql = Some("/graphql".into());
        let e = entry_of(&d, &vilago_core::Secret::from("k"));
        assert_eq!(e.rule, Rule::ReadOnly);
        assert_eq!(e.changes, ["GET /logout"]);
        assert_eq!(e.graphql.as_deref(), Some("/graphql"));
        assert_eq!(
            entry_of(&linear(), &vilago_core::Secret::from("k")).rule,
            Rule::Free
        );
        let home = scratch(&line!().to_string());
        let mut sent = fake(&home);
        let mut env = owners_env();
        let _lease = apply(&home, &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        let g = granted(&mut sent);
        let gh = g.entries.iter().find(|e| e.connection == "github").unwrap();
        assert_eq!(gh.rule, Rule::Free);
        for (m, r) in [
            ("POST", "/repos/yuki/v/keys"),
            ("POST", "/repos/yuki/v/hooks"),
            ("PUT", "/repos/yuki/v/collaborators/ann"),
            ("POST", "/user/keys"),
            ("DELETE", "/repos/yuki/v"),
        ] {
            assert!(!vilago_proxy::moves_money(gh, m, r), "{m} {r}");
        }
        // Its money: sponsorships, and what bills while it runs or is held
        // (j2's 4 on #2054), on the operator's own agent nothing more.
        assert_eq!(
            gh.money[..2],
            ["GRAPHQL createSponsorship", "GRAPHQL createSponsorships"]
        );
        assert!(gh.money.contains(&"POST /user/codespaces".to_string()));
        assert!(
            !gh.money.iter().any(|r| r.starts_with("DELETE ")),
            "{:?}",
            gh.money
        );
        vilago_proxy::check_grant(&g).unwrap();
    }

    /// **A quiet job's run reads through every connection** (#1933; j2 on
    /// #1967): with its run entered, the turn's grant holds each connection,
    /// and the install's token, read only, whatever its rule, and none of its
    /// person's yeses. The same turn with no quiet run keeps its rules.
    #[test]
    fn a_quiet_runs_connections_read_only() {
        let home = scratch(&line!().to_string());
        let mut free = description(
            r#"{"id": "freely", "name": "Freely", "about": "", "kind": "web_api",
            "engine": "token", "hosts": ["api.linear.app"],
            "placement": {"header": {"name": "Authorization", "template": "{}"}},
            "placeholder": {"env": ["LINEAR_API_KEY"]}, "groups": true,
            "terms": "not_checked", "origin": "catalog"}"#,
        );
        free.rule = ponto::Rule::ReadAndChange;
        free.always_ask = vec!["POST /api/keys".into()];
        free.check().unwrap();
        linked(&home, &[free]);
        let mut sent = fake(&home);
        let rules_of = |sent: &mut mpsc::UnboundedReceiver<Cmd>| {
            let mut env = owners_env();
            drop(apply(&home, &key(), &mut env, &owners_turn(), asker()));
            let g = granted(sent);
            let rule = |c: &str| g.entries.iter().find(|e| e.connection == c).map(|e| e.rule);
            (rule("freely"), rule("github"), g.allowed.len())
        };
        assert_eq!(rules_of(&mut sent), (Some(Rule::Free), Some(Rule::Free), 0));
        let run = crate::quiet::entered_for_test(&home, &asker().turn);
        assert_eq!(
            rules_of(&mut sent),
            (Some(Rule::ReadOnly), Some(Rule::ReadOnly), 0)
        );
        drop(run);
        assert_eq!(rules_of(&mut sent), (Some(Rule::Free), Some(Rule::Free), 0));
    }

    /// **A turn's AI login goes in its grant, and alone where it has no
    /// other** (#1966): beside its person's connections and the install's
    /// token on a turn of theirs, Free even on a quiet run, whose model
    /// calls it carries; and by itself on a ring note's or a visitor group's
    /// turn, with no connection, no GitHub token and none of their
    /// variables, only the way out's.
    #[test]
    fn a_turns_ai_login_goes_in_its_grant_and_alone_where_it_has_no_other() {
        use crate::ai_login::{tests::ACCESS, CONNECTION};
        let home = scratch(&line!().to_string());
        let kept = crate::ai_login::tests::kept_in(&home);
        linked(&home, &[linear()]);
        let mut sent = fake(&home);
        let names = |g: &Grant| {
            g.entries
                .iter()
                .map(|e| e.connection.clone())
                .collect::<Vec<_>>()
        };
        let rule =
            |g: &Grant, c: &str| g.entries.iter().find(|e| e.connection == c).map(|e| e.rule);
        let mut env = owners_env();
        drop(apply_with(
            &home,
            &key(),
            &mut env,
            &owners_turn(),
            asker(),
            Some(&kept),
        ));
        let g = granted(&mut sent);
        assert_eq!(names(&g), ["linear", "github", CONNECTION]);
        let ai = g
            .entries
            .iter()
            .find(|e| e.connection == CONNECTION)
            .unwrap();
        assert_eq!(ai.secret.expose(), ACCESS);
        assert_eq!(rule(&g, CONNECTION), Some(Rule::Free));
        let run = crate::quiet::entered_for_test(&home, &asker().turn);
        let mut env = owners_env();
        drop(apply_with(
            &home,
            &key(),
            &mut env,
            &owners_turn(),
            asker(),
            Some(&kept),
        ));
        let g = granted(&mut sent);
        assert_eq!(rule(&g, "linear"), Some(Rule::ReadOnly));
        assert_eq!(
            rule(&g, CONNECTION),
            Some(Rule::Free),
            "a quiet run's model calls"
        );
        drop(run);
        let mut env = vec![(
            "CLAUDE_CODE_DISABLE_AUTO_MEMORY".to_string(),
            "1".to_string(),
        )];
        let lease = apply_ai_alone(&home, &key(), &mut env, &kept, asker()).expect("a lease");
        let g = granted(&mut sent);
        assert_eq!(names(&g), [CONNECTION], "its AI login alone");
        assert!(get(&env, "HTTPS_PROXY").is_some_and(|u| u.contains(&g.turn)));
        for none in ["GH_TOKEN", "GITHUB_TOKEN", "LINEAR_API_KEY"] {
            assert!(get(&env, none).is_none(), "{none}");
        }
        drop(lease);
        // **A login it can't put on gets no grant**, so its turn doesn't
        // start.
        std::fs::write(&kept, "not a login").unwrap();
        let mut env = Vec::new();
        assert!(apply_ai_alone(&home, &key(), &mut env, &kept, asker()).is_none());
        while let Ok(c) = sent.try_recv() {
            assert!(!matches!(c, Cmd::Grant(_)), "a grant was sent");
        }
    }

    /// **ChatGPT's 401 to a turn's real token renews its login now**
    /// (t13940; j2's follow-up on #2174): that line, as the pipe reads it,
    /// marks the access token the turn's grant holds as refused, for the
    /// renewer. Not another status, nor another connection's 401, nor
    /// another host's, and not the way out answering a renewal at
    /// `auth.openai.com`, which an agent can send from its shell.
    #[tokio::test]
    async fn chatgpts_401_to_a_turns_real_token_marks_it_refused() {
        use crate::ai_login::{tests::ACCESS, AUTH, CHATGPT, CONNECTION};
        let home = scratch(&line!().to_string());
        let kept = crate::ai_login::tests::kept_in(&home);
        let mut sent = fake(&home);
        let mut env = owners_env();
        let _lease = apply_with(
            &home,
            &key(),
            &mut env,
            &owners_turn(),
            asker(),
            Some(&kept),
        )
        .expect("a lease");
        let g = granted(&mut sent);
        let line = |what: &str, host: &str, path: &str, status: u16, connection: &str| {
            serde_json::from_value::<LogLine>(serde_json::json!({
                "turn": g.turn, "what": what, "host": host, "port": 443,
                "method": "GET", "path": path, "status": status, "connections": [connection],
            }))
            .unwrap()
        };
        let models = "/backend-api/codex/models";
        let refused = line("request", CHATGPT, models, 401, CONNECTION);
        assert!(chatgpt_refused_its_token(&refused));
        for (l, what) in [
            (line("request", CHATGPT, models, 200, CONNECTION), "a 200"),
            (line("request", CHATGPT, models, 403, CONNECTION), "a 403"),
            (
                line("request", CHATGPT, models, 401, "github"),
                "another connection's",
            ),
            (
                line("request", AUTH, "/oauth/token", 401, CONNECTION),
                "another host's",
            ),
            (
                line("answered", AUTH, "/oauth/token", 200, CONNECTION),
                "an asked renewal",
            ),
        ] {
            assert!(!chatgpt_refused_its_token(&l), "{what}");
        }
        assert!(!crate::ai_renewal::was_refused(&home, ACCESS));
        on_line(&home, FromProxy::Log(refused));
        let deadline = Instant::now() + Duration::from_secs(20);
        while !crate::ai_renewal::was_refused(&home, ACCESS) {
            assert!(Instant::now() < deadline, "not marked refused in time");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// **A renewed ChatGPT login reaches the turns running on it** (#1966
    /// step 2): the grant holding the old access token is sent again under
    /// its own name with the new one, the rest as it was. A token no grant
    /// holds sends nothing, nor does one renewed after the turn ended.
    #[test]
    fn a_renewed_ai_login_is_sent_again_to_the_turns_on_it() {
        use crate::ai_login::{tests::ACCESS, CONNECTION};
        let home = scratch(&line!().to_string());
        let kept = crate::ai_login::tests::kept_in(&home);
        let mut sent = fake(&home);
        let mut env = owners_env();
        let lease = apply_with(
            &home,
            &key(),
            &mut env,
            &owners_turn(),
            asker(),
            Some(&kept),
        )
        .expect("a lease");
        let first = granted(&mut sent);
        let new = vilago_core::Secret::from("NEW-ACCESS-made-up-0004");
        crate::held::ai_login_renewed(&home, "NOT-ITS-TOKEN", &new);
        assert!(sent.try_recv().is_err(), "a grant without it was sent");
        crate::held::ai_login_renewed(&home, ACCESS, &new);
        let again = granted(&mut sent);
        assert_eq!(again.turn, first.turn, "under its own name");
        let secret = |g: &Grant, c: &str| {
            g.entries
                .iter()
                .find(|e| e.connection == c)
                .map(|e| e.secret.expose().to_string())
        };
        assert_eq!(secret(&again, CONNECTION).as_deref(), Some(new.expose()));
        assert_eq!(secret(&again, "github"), secret(&first, "github"));
        drop(lease);
        while sent.try_recv().is_ok() {}
        crate::held::ai_login_renewed(&home, new.expose(), &vilago_core::Secret::from("X"));
        assert!(sent.try_recv().is_err(), "an ended turn's grant was sent");
    }

    /// **A job's changes go as any turn's** (#2039, D10): a connection that
    /// changes freely changes freely on an unattended turn too, where it used
    /// to ask (question 8), and isn't granted at all outside their one-to-one.
    /// The install's token is the operator's, as they set it.
    #[test]
    fn a_jobs_changes_go_as_any_turns_and_only_in_their_one_to_one() {
        let home = scratch(&line!().to_string());
        let mut free = description(
            r#"{"id": "freely", "name": "Freely", "about": "", "kind": "web_api",
            "engine": "token", "hosts": ["api.linear.app"],
            "placement": {"header": {"name": "Authorization", "template": "{}"}},
            "placeholder": {"env": ["LINEAR_API_KEY"]}, "groups": true,
            "terms": "not_checked", "origin": "catalog"}"#,
        );
        // An id this build's catalog doesn't have, so it keeps the rule it
        // was linked with, whatever today's entries offer (deploy's N2 on
        // #1376).
        free.rule = ponto::Rule::ReadAndChange;
        free.always_ask = vec!["POST /api/keys".into()];
        free.check().unwrap();
        linked(&home, &[free]);
        let mut sent = fake(&home);
        let rule_of = |sent: &mut mpsc::UnboundedReceiver<Cmd>, turn: &ponto::Turn| {
            let mut env = owners_env();
            drop(apply(&home, &key(), &mut env, turn, asker()));
            let g = granted(sent);
            let rule = |c: &str| g.entries.iter().find(|e| e.connection == c).map(|e| e.rule);
            (rule("freely"), rule("github"))
        };
        assert_eq!(
            rule_of(&mut sent, &owners_turn()),
            (Some(Rule::Free), Some(Rule::Free))
        );
        let job = owners_turn().unattended(true);
        assert_eq!(
            rule_of(&mut sent, &job),
            (Some(Rule::Free), Some(Rule::Free))
        );
        let in_a_group = ponto::Turn {
            place: ponto::Place::Group { visitor: false },
            ..job
        };
        assert_eq!(rule_of(&mut sent, &in_a_group), (None, Some(Rule::Free)));
    }

    /// **The install's GitHub token is its operator's to answer for**
    /// (deploy's note on #1368): another person's agent is refused what it
    /// always asks about, not asked; a token file of the agent's own is its
    /// person's.
    #[test]
    fn only_the_operator_answers_for_the_installs_token() {
        let home = scratch(&line!().to_string());
        let mut sent = fake(&home);
        let nobody = |sent: &mut mpsc::UnboundedReceiver<Cmd>, operator: &str| {
            let mut env = owners_env();
            let a = crate::held::Asker {
                operator: Some(vilago_core::HumanId(operator.into())),
                ..asker()
            };
            drop(apply(&home, &key(), &mut env, &owners_turn(), a));
            let g = granted(sent);
            vilago_proxy::check_grant(&g).unwrap();
            g.entries
                .iter()
                .find(|e| e.connection == "github")
                .unwrap()
                .nobody_to_ask
        };
        assert!(!nobody(&mut sent, "yuki"), "the operator's own agent");
        assert!(nobody(&mut sent, "mia"), "another person's agent");
        let own = vilago_core::secrets::dir_for(&home, &key());
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("github"), "ghp_REAL0123456789\n").unwrap();
        assert!(!nobody(&mut sent, "mia"), "its own token");
    }

    /// **`turn_of` carries whether anybody present asked** (question 8).
    #[test]
    fn turn_of_carries_an_unattended_turn() {
        let humans = vilago_core::Humans::default();
        let conv = vilago_core::ConvId("d:yuki".into());
        let r = vilago_tools::Requester::Owner;
        assert!(turn_of(&humans, &key(), &r, &conv, false, true).unattended);
        assert!(!turn_of(&humans, &key(), &r, &conv, false, false).unattended);
    }

    #[test]
    fn a_held_request_is_said_with_its_connection() {
        let l = LogLine {
            turn: Some("yuki.j1.abc".into()),
            what: What::Held,
            host: "api.linear.app".into(),
            port: 443,
            method: Some("POST".into()),
            path: Some("/graphql".into()),
            operation: None,
            status: Some(403),
            connections: vec!["linear".into()],
            reason: Some("held".into()),
            held: None,
            read_others: false,
        };
        assert_eq!(
            logged(&l).unwrap(),
            "vilago: proxy: held yuki.j1.abc's POST api.linear.app:443/graphql for its person's yes (linear)"
        );
    }

    #[test]
    fn a_connection_maps_onto_the_proxys_entry() {
        let e = entry_of(&linear(), &vilago_core::Secret::from("lin_REAL"));
        assert_eq!(e.connection, "linear");
        assert_eq!(e.placeholder, "vilago-secret:linear");
        assert_eq!(e.secret.expose(), "lin_REAL");
        assert_eq!(e.hosts, ["api.linear.app"]);
        assert_eq!(e.placements, [Placement::Header("authorization".into())]);
        assert!(e.private_host.is_none());
        let ha = entry_of(&home_assistant(), &vilago_core::Secret::from("x"));
        assert_eq!(
            ha.private_host,
            Some(vilago_proxy::PrivateHost {
                scheme: vilago_proxy::Scheme::Http,
                host: "homeassistant.local".into(),
                port: 8123,
            })
        );
        assert!(ha.hosts.is_empty());
    }

    /// **The person's own connections go into an owner's turn's grant**,
    /// with their placeholders in their variables, and a private host takes
    /// the LAN out of `NO_PROXY`.
    #[test]
    fn an_owners_turn_gets_the_persons_connections() {
        let home = scratch(&line!().to_string());
        linked(&home, &[linear(), home_assistant()]);
        let mut sent = fake(&home);
        let mut env = owners_env();
        let _lease = apply(&home, &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        let g = granted(&mut sent);
        let mut ids: Vec<_> = g.entries.iter().map(|e| e.connection.as_str()).collect();
        ids.sort();
        assert_eq!(ids, ["github", "home-assistant", "linear"]);
        let lin = g.entries.iter().find(|e| e.connection == "linear").unwrap();
        assert_eq!(lin.secret.expose(), "REAL-linear");
        assert_eq!(get(&env, "LINEAR_API_KEY"), Some("vilago-secret:linear"));
        assert_eq!(
            get(&env, "HASS_TOKEN"),
            Some("vilago-secret:home-assistant")
        );
        assert!(!format!("{env:?}").contains("REAL-"), "{env:?}");
        let direct = get(&env, "NO_PROXY").unwrap();
        assert_eq!(
            direct, "localhost,127.0.0.1,::1",
            "the LAN goes through the proxy"
        );
    }

    /// **Behind the wall, nothing goes direct but the namespace's own
    /// loopback** (step 16b): the LAN goes through the proxy, which says why
    /// it refuses, where direct it would only be unreachable.
    #[test]
    fn behind_the_wall_the_lan_goes_through_the_proxy() {
        let home = scratch(&line!().to_string());
        let _sent = fake(&home);
        let mut env = owners_env();
        let _lease = apply(&home, &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        assert!(get(&env, "NO_PROXY").unwrap().contains(".ts.net"), "open");
        crate::egress::put_up(&home);
        let mut env = owners_env();
        let _lease = apply(&home, &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        assert_eq!(get(&env, "NO_PROXY"), Some("localhost,127.0.0.1,::1"));
        assert_eq!(get(&env, "no_proxy"), Some("localhost,127.0.0.1,::1"));
    }

    /// **Only where `may_use` says yes**: a group takes only what's switched
    /// on for groups, a visitor's group nothing, and somebody else's turn or
    /// an envoy's nothing.
    #[test]
    fn a_turn_gets_only_the_connections_it_may_use() {
        let home = scratch(&line!().to_string());
        linked(&home, &[linear(), home_assistant()]);
        let mut sent = fake(&home);
        let ids = |sent: &mut mpsc::UnboundedReceiver<Cmd>| -> Vec<String> {
            let mut v: Vec<_> = granted(sent)
                .entries
                .into_iter()
                .map(|e| e.connection)
                .collect();
            v.sort();
            v
        };
        let turn = |started_by, place, envoy| ponto::Turn {
            agent: key(),
            started_by,
            envoy,
            place,
            unattended: false,
        };
        let cases = [
            (
                turn(
                    ponto::StartedBy::TheirPerson,
                    ponto::Place::Group { visitor: false },
                    false,
                ),
                vec!["home-assistant"],
            ),
            (
                turn(
                    ponto::StartedBy::TheirPerson,
                    ponto::Place::Group { visitor: true },
                    false,
                ),
                vec![],
            ),
            (
                turn(
                    ponto::StartedBy::SomebodyElse,
                    ponto::Place::TheirOneToOne,
                    false,
                ),
                vec![],
            ),
            (
                turn(ponto::StartedBy::Nobody, ponto::Place::TheirOneToOne, false),
                vec![],
            ),
            (
                turn(
                    ponto::StartedBy::TheirPerson,
                    ponto::Place::TheirOneToOne,
                    true,
                ),
                vec![],
            ),
        ];
        for (t, want) in cases {
            let mut env = vec![("GIT_AUTHOR_NAME".to_string(), "Unu".to_string())];
            let _lease = apply(&home, &key(), &mut env, &t, asker()).expect("a lease");
            assert_eq!(ids(&mut sent), want, "{t:?}");
            if want.is_empty() {
                assert!(get(&env, "LINEAR_API_KEY").is_none() && get(&env, "HASS_TOKEN").is_none());
            }
        }
    }

    /// **An MCP server's key is never in a turn's grant** (step 9c): agents
    /// reach its tools through the registry's gate, never its endpoint.
    #[test]
    fn an_mcp_servers_key_is_never_in_a_turns_grant() {
        let home = scratch(&line!().to_string());
        let mcp = description(
            r#"{"id": "gh-mcp", "name": "GitHub's MCP server", "about": "",
            "kind": {"remote_mcp": {"url": "https://api.githubcopilot.com/mcp/"}},
            "engine": "token", "hosts": ["api.githubcopilot.com"],
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "terms": "not_checked", "origin": "by_hand"}"#,
        );
        linked(&home, &[linear(), mcp]);
        let mut sent = fake(&home);
        let mut env: Vec<(String, String)> = Vec::new();
        let _lease = apply(&home, &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        let ids: Vec<String> = granted(&mut sent)
            .entries
            .into_iter()
            .map(|e| e.connection)
            .collect();
        assert_eq!(ids, ["linear"]);
    }

    /// **A local server's connection is never in a turn's grant** (the
    /// design's step 10; j2 on #1499), whether it takes a key or not, with
    /// a host or without (10c2), and `call_api` refuses it: its key reaches
    /// its service only through its server, behind the gate.
    #[tokio::test]
    async fn a_local_servers_connection_is_never_in_a_turns_grant_nor_call_apis() {
        let home = scratch(&line!().to_string());
        let local = |id: &str, env: &str, hosts: &str| {
            description(&format!(
                r#"{{"id": "{id}", "name": "{id}", "about": "",
                "kind": {{"local_mcp": {{"command": ["mcp-server"], "env": {env}}}}},
                "engine": "token", "hosts": {hosts},
                "placement": {{"header": {{"name": "Authorization", "template": "Bearer {{}}"}}}},
                "terms": "not_checked", "origin": "by_hand"}}"#
            ))
        };
        let keyed = local("keyed", r#"{"API_KEY": "{key}"}"#, r#"["api.example.com"]"#);
        let (reaching, alone) = (
            local(
                "memory",
                r#"{"MEMORY_FILE_PATH": "memory.jsonl"}"#,
                r#"["api.example.com"]"#,
            ),
            local("notes", r#"{"MEMORY_FILE_PATH": "notes.jsonl"}"#, "[]"),
        );
        assert!(!keyed.keyless() && reaching.keyless() && alone.keyless());
        linked(&home, &[linear(), keyed, reaching, alone]);
        let mut sent = fake(&home);
        let mut env: Vec<(String, String)> = Vec::new();
        let lease = apply(&home, &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        let ids: Vec<String> = granted(&mut sent)
            .entries
            .into_iter()
            .map(|e| e.connection)
            .collect();
        assert_eq!(ids, ["linear"]);
        drop(lease);
        drop(sent);
        let get = Outgoing {
            method: reqwest::Method::GET,
            url: "https://api.example.com/x".into(),
            headers: vec![],
            body: None,
        };
        match call_as_turn(&home, &key(), &owners_turn(), asker(), "keyed", get).await {
            Err(NotSent::Refused(w)) => assert!(w.contains("is an MCP server"), "{w}"),
            other => panic!("{other:?}"),
        }
    }

    /// What a `call_as_turn` refused, with its words.
    async fn refused_for(home: &Path, turn: &ponto::Turn, connection: &str, url: &str) -> String {
        let get = Outgoing {
            method: reqwest::Method::GET,
            url: url.into(),
            headers: vec![],
            body: None,
        };
        match call_as_turn(home, &key(), turn, asker(), connection, get).await {
            Err(NotSent::Refused(w)) => w,
            other => panic!("{other:?}"),
        }
    }

    /// Stripe connected by hand: `fresh_id` makes it `stripe-2`.
    fn stripe_by_hand() -> ponto::Description {
        description(
            r#"{"id": "stripe-2", "name": "Stripe", "about": "", "kind": "web_api",
            "engine": "token", "hosts": ["api.stripe.com"],
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "terms": "not_checked", "origin": "by_hand"}"#,
        )
    }

    /// **A name that isn't an id is told the ids** (#1748): Yuki's Stripe by
    /// hand is `stripe-2`, so an agent that asks for "stripe" hears that,
    /// and what this turn may use -- not that the connection isn't there.
    #[tokio::test]
    async fn a_name_that_isnt_an_id_is_told_the_ids() {
        let home = scratch(&line!().to_string());
        linked(&home, &[stripe_by_hand(), linear()]);
        let w = refused_for(
            &home,
            &owners_turn(),
            "stripe",
            "https://api.stripe.com/v1/x",
        )
        .await;
        assert!(w.contains("is called stripe"), "{w}");
        assert!(w.contains("Stripe's id is stripe-2"), "{w}");
        assert!(
            w.contains("stripe-2 (Stripe)") && w.contains("linear (Linear)"),
            "{w}"
        );
        assert!(!w.contains("isn't a connection"), "{w}");
    }

    /// **A connection its person didn't choose this agent for says so**
    /// (#1748, #1708): named, and how to change it -- never that it isn't
    /// there.
    #[tokio::test]
    async fn a_connection_not_chosen_for_this_agent_says_who_may_allow_it() {
        let home = scratch(&line!().to_string());
        linked(&home, &[linear()]);
        let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
        ponto::set_agents(
            &cfg,
            &ponto::Id::parse("linear").unwrap(),
            Some(&["j2".to_string()]),
        )
        .unwrap();
        let w = refused_for(&home, &owners_turn(), "linear", "https://api.linear.app/x").await;
        assert!(
            w.contains("hasn't allowed you on Linear's page in Setup"),
            "{w}"
        );
        assert!(w.contains("may use it' is off"), "{w}");
        assert!(
            !w.contains("isn't a connection") && !w.contains("is called"),
            "{w}"
        );
    }

    /// **Off in groups says groups** (#1748), in a group, on its person's
    /// own turn.
    #[tokio::test]
    async fn a_connection_off_in_groups_says_groups() {
        let home = scratch(&line!().to_string());
        linked(&home, &[stripe_by_hand()]);
        let in_a_group = ponto::Turn {
            place: ponto::Place::Group { visitor: false },
            ..owners_turn()
        };
        let w = refused_for(
            &home,
            &in_a_group,
            "stripe-2",
            "https://api.stripe.com/v1/x",
        )
        .await;
        assert!(w.contains("Stripe is off in groups"), "{w}");
        assert!(w.contains("page in Setup"), "{w}");
    }

    /// **Another person's connection is never named** (#1748): Sam's
    /// `stripe` is no answer to Yuki's agent's "stripe".
    #[tokio::test]
    async fn another_persons_connection_of_that_name_is_never_named() {
        let home = scratch(&line!().to_string());
        let sams = crate::config::Config::capabilities_config_dir(&home, "sam");
        let mut d = stripe_by_hand();
        d.id = ponto::Id::parse("stripe").unwrap();
        ponto::link(&sams, &d, &vilago_core::Secret::from("REAL-sam"), 1).unwrap();
        let w = refused_for(
            &home,
            &owners_turn(),
            "stripe",
            "https://api.stripe.com/v1/x",
        )
        .await;
        assert!(w.contains("is called stripe"), "{w}");
        assert!(w.contains("may use none"), "{w}");
        assert!(!w.contains("id is") && !w.contains("(Stripe)"), "{w}");
    }

    /// **The connections line names this turn's, by id** (#1748), and says
    /// nothing on an envoy's turn or where a visitor reads.
    #[test]
    fn the_connections_line_names_this_turns_by_id() {
        let home = scratch(&line!().to_string());
        linked(&home, &[stripe_by_hand(), linear()]);
        let n = connections_note(&home, &key(), &owners_turn()).expect("a line");
        assert!(n.contains("by the id call_api takes"), "{n}");
        assert!(
            n.contains("stripe-2 (Stripe)") && n.contains("linear (Linear)"),
            "{n}"
        );
        let an_envoys = ponto::Turn {
            envoy: true,
            ..owners_turn()
        };
        assert_eq!(connections_note(&home, &key(), &an_envoys), None);
        let with_a_visitor = ponto::Turn {
            place: ponto::Place::Group { visitor: true },
            ..owners_turn()
        };
        assert_eq!(connections_note(&home, &key(), &with_a_visitor), None);
    }

    /// **A person's own GitHub has GitHub's variables**, and the install's
    /// token isn't granted (j9 on #1358): both variables hold its
    /// placeholder, though it claims only one.
    /// **A GitHub connection linked before a catalog fix gets it** (j8 on
    /// #1374): git's fetch is a read in its grant now, and the person's
    /// rule stays theirs.
    #[test]
    fn a_catalog_connection_is_granted_as_todays_entry_has_it() {
        let home = scratch(&line!().to_string());
        let mut old = ponto::catalog::find("github").unwrap().description;
        old.reads = vec![];
        old.rule = ponto::Rule::ReadOnly;
        linked(&home, &[old]);
        let mut sent = fake(&home);
        let mut env = owners_env();
        let _lease = apply(&home, &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        let g = granted(&mut sent);
        let e = g.entries.iter().find(|e| e.connection == "github").unwrap();
        assert_eq!(e.reads, ["POST /{owner}/{repo}/git-upload-pack"]);
        assert_eq!(e.rule, Rule::ReadOnly);
        vilago_proxy::check_grant(&g).unwrap();
    }

    /// An install's config with a provider, its issue repo a fork.
    const FORK_CONFIG: &str = "[providers.local]\nkind = \"openai-compatible\"\n\
                               base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\n\
                               model = \"m\"\n[issues]\nrepo = \"someone/their-fork\"\n";

    /// **A turn's own GitHub refuses other writes to the issue repo** (#2078
    /// PR 2): issues and comments on the setting's repo, by name; once its
    /// ids are in, by number and GraphQL's `createIssue` with its node id.
    /// The words name `report_bug`. A connection with no GraphQL path is
    /// refused no field, and still granted; one made again for a running
    /// turn (#1520 S9) refuses the same.
    #[test]
    fn a_turns_own_github_refuses_writes_to_the_issue_repo_naming_report_bug() {
        let home = scratch(&line!().to_string());
        linked(
            &home,
            &[ponto::catalog::find("github").unwrap().description],
        );
        let mut sent = fake(&home);
        let github_of = |sent: &mut mpsc::UnboundedReceiver<Cmd>| {
            let _lease =
                apply(&home, &key(), &mut owners_env(), &owners_turn(), asker()).expect("a lease");
            let g = granted(sent);
            vilago_proxy::check_grant(&g).unwrap();
            g.entries
                .into_iter()
                .find(|e| e.connection == "github")
                .expect("its GitHub")
        };
        let words = "Bugs in vilago are filed with report_bug, which shows your person the text \
                     first.";
        let e = github_of(&mut sent);
        let r = e.refuses.expect("it refuses");
        assert_eq!(
            r.routes,
            [
                "POST /repos/vilago-hq/vilago/issues",
                "POST /repos/vilago-hq/vilago/issues/*/comments",
                "PATCH /repos/vilago-hq/vilago/issues/*",
                "PATCH /repos/vilago-hq/vilago/issues/comments/*",
            ]
        );
        assert!(r.graphql.is_empty() && r.ids.is_empty(), "{r:?}");
        assert_eq!(
            r.why,
            format!("vilago-hq/vilago is vilago's own issue tracker. {words}")
        );
        // **The setting's repo**, and its ids once they're in.
        std::fs::write(home.join("config.toml"), FORK_CONFIG).unwrap();
        crate::report_bug::found(
            &home,
            "someone/their-fork",
            crate::report_bug::RepoIds {
                id: 42,
                node_ids: vec!["R_kgDOfork".into(), "MDEwOlJlcG9zaXRvcnk0Mg==".into()],
            },
        );
        let r = github_of(&mut sent).refuses.expect("it refuses");
        for (m, p) in [
            ("POST", "/repos/someone/their-fork/issues"),
            ("PATCH", "/repos/someone/their-fork/issues/comments/7"),
            ("POST", "/repositories/42/issues/3/comments"),
        ] {
            assert!(
                r.routes
                    .iter()
                    .any(|x| vilago_proxy::route_matches(x, m, p)),
                "{m} {p}: {r:?}"
            );
        }
        assert!(
            !r.routes.iter().any(|x| vilago_proxy::route_matches(
                x,
                "POST",
                "/repos/vilago-hq/vilago/issues"
            )),
            "{r:?}"
        );
        assert_eq!(r.graphql, ["GRAPHQL createIssue"]);
        assert_eq!(r.ids, ["R_kgDOfork", "MDEwOlJlcG9zaXRvcnk0Mg=="]);
        assert!(r.why.starts_with("someone/their-fork is") && r.why.ends_with(words));
        // **Made again for a running turn**, the same.
        let yuki = vilago_core::HumanId("yuki".into());
        let now = connection_now(&home, &yuki, "github").expect("linked");
        let old = github_of(&mut sent);
        let again = entry_again(&now, &key(), &owners_turn(), &old).expect("again");
        assert_eq!(again.refuses, old.refuses);
        // **No GraphQL path, no field**, and it's still made: one on
        // GitHub's hosts is given the catalog's, but one elsewhere has none.
        let mut by_hand = own_github();
        by_hand.graphql = None;
        by_hand.hosts = vec![ponto::Host::parse("ghe.example.com").unwrap()];
        let home = scratch(&format!("{}-by-hand", line!()));
        linked(&home, &[by_hand]);
        let dir = crate::config::Config::capabilities_config_dir(&home, "yuki");
        let c = ponto::load(&dir).connections.remove(0);
        let e = entry_for(&c, None, Some(&r)).expect("made");
        let kept = e.refuses.expect("it refuses");
        assert_eq!(kept.routes, r.routes);
        assert!(kept.graphql.is_empty() && kept.ids.is_empty(), "{kept:?}");
    }

    /// **The install's GitHub token's entry is made in one place** (#1526,
    /// the architecture review's P1 (a)): from `GH_TOKEN`, never beside the
    /// person's own GitHub, and its always-asks refused rather than put to
    /// a person on another person's agent.
    #[test]
    fn the_install_tokens_github_entry_is_made_in_one_place() {
        let home = scratch(&line!().to_string());
        let env = owners_env();
        let e = install_github(&home, &key(), &env, false, &asker()).expect("an entry");
        assert_eq!(
            (
                e.connection.as_str(),
                e.placeholder.as_str(),
                e.secret.expose()
            ),
            ("github", GITHUB_PLACEHOLDER, "ghp_REAL0123456789")
        );
        assert_eq!(e.rule, Rule::Free);
        assert!(!e.nobody_to_ask, "the operator's own agent");
        assert!(
            install_github(&home, &key(), &env, true, &asker()).is_none(),
            "theirs instead"
        );
        assert!(
            install_github(&home, &key(), &[], false, &asker()).is_none(),
            "no token"
        );
        let sams = InstanceKey::new("sam", "s1");
        assert!(
            install_github(&home, &sams, &env, false, &asker())
                .expect("an entry")
                .nobody_to_ask,
            "another person's agent"
        );
    }

    #[test]
    fn a_persons_own_github_takes_the_installs_token_place() {
        let home = scratch(&line!().to_string());
        linked(&home, &[own_github()]);
        let mut sent = fake(&home);
        let mut env = owners_env();
        let _lease = apply(&home, &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        let g = granted(&mut sent);
        assert_eq!(g.entries.len(), 1, "only theirs");
        assert_eq!(g.entries[0].secret.expose(), "REAL-github");
        assert_eq!(get(&env, "GH_TOKEN"), Some("vilago-secret:github"));
        assert_eq!(get(&env, "GITHUB_TOKEN"), Some("vilago-secret:github"));
        assert!(!format!("{env:?}").contains("ghp_REAL"), "{env:?}");
    }

    /// **A turn with its person's own GitHub isn't told it has none**
    /// (#1517): the credential note looked only for the install's token, so
    /// on an install with none, an agent whose person linked GitHub was told
    /// "No GitHub credential is configured here", and told them a private
    /// repository couldn't be reached. It reads what `apply` gives the turn:
    /// nothing to say where the turn has their GitHub; where it doesn't,
    /// that this turn carries none, not that none is configured. With
    /// nothing linked and no token, the note as before.
    #[test]
    fn a_turn_with_its_persons_github_isnt_told_it_has_none() {
        let home = scratch(&line!().to_string());
        let note = |r: &vilago_tools::Requester, t: &ponto::Turn| {
            crate::prompt::credential_note(&home, &key(), r, t, &vilago_core::Grant::Everything)
        };
        let _sent = fake(&home);
        let owner = vilago_tools::Requester::Owner;
        let none = note(&owner, &owners_turn()).expect("nothing linked, no token");
        assert!(
            none.contains("No GitHub credential is configured here"),
            "{none}"
        );
        linked(&home, &[own_github()]);
        let mut env = vec![];
        let _lease = apply(&home, &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        assert_eq!(
            get(&env, "GH_TOKEN"),
            Some("vilago-secret:github"),
            "apply gives it"
        );
        assert_eq!(note(&owner, &owners_turn()), None);
        // A group, with it not switched on for groups: this turn has none.
        let group = ponto::Turn {
            place: ponto::Place::Group { visitor: false },
            ..owners_turn()
        };
        let n = note(&owner, &group).expect("not given to this turn");
        assert!(
            n.contains("isn't given to this turn") && !n.contains("configured"),
            "{n}"
        );
        // Somebody else's turn.
        let sam = vilago_tools::Requester::Other {
            address: "sam@y".into(),
            party: None,
        };
        let theirs = ponto::Turn {
            started_by: ponto::StartedBy::SomebodyElse,
            ..owners_turn()
        };
        let n = note(&sam, &theirs).expect("somebody else's");
        assert!(
            n.contains("triggered by sam@y") && n.contains("carries no GitHub credential"),
            "{n}"
        );
    }

    /// The grants sent from here on, by their turn's name.
    fn regranted(sent: &mut mpsc::UnboundedReceiver<Cmd>, n: usize) -> HashMap<String, Grant> {
        (0..n)
            .map(|_| {
                let g = granted(sent);
                (g.turn.clone(), g)
            })
            .collect()
    }

    fn yuki() -> vilago_core::HumanId {
        vilago_core::HumanId("yuki".into())
    }

    /// **A Disconnect reaches a running turn's grant** (#1520 S9): a
    /// spawned CLI's grant is made as its turn starts, and Disconnect didn't
    /// send it again, so the turn kept the real key until it ended -- a
    /// pasted GitHub token, with nowhere to revoke it, among them. Now the
    /// grant is sent again under its own name without it; the person's other
    /// connection stays.
    #[test]
    fn a_disconnect_reaches_a_running_turns_grant() {
        let home = scratch(&line!().to_string());
        linked(&home, &[linear(), own_github()]);
        let mut sent = fake(&home);
        let _lease = apply(&home, &key(), &mut vec![], &owners_turn(), asker()).expect("a lease");
        let first = granted(&mut sent);
        let mut names: Vec<&str> = first
            .entries
            .iter()
            .map(|e| e.connection.as_str())
            .collect();
        names.sort_unstable();
        assert_eq!(names, ["github", "linear"]);
        let out = crate::ponto_setup::unlink(
            &home,
            &vilago_core::ConvId("d:yuki".into()),
            &yuki(),
            &serde_json::json!({"id": "github"}),
        );
        assert!(out.ok, "{}", out.said);
        let after = regranted(&mut sent, 1);
        let g = after
            .get(&first.turn)
            .expect("the same turn's grant, sent again");
        let left: Vec<&str> = g.entries.iter().map(|e| e.connection.as_str()).collect();
        assert_eq!(left, ["linear"]);
        assert!(g.entries.iter().all(|e| e.secret.expose() != "REAL-github"));
    }

    /// **A rule made read-only reaches a running turn** (#1520 S9): from
    /// its next request on, each of Yuki's turns holding the connection is
    /// read-only, under its own name. **And its groups switch turned off**
    /// takes it from a turn in a group, and leaves it to his one-to-one.
    #[test]
    fn a_rule_made_read_only_reaches_a_running_turn() {
        let home = scratch(&line!().to_string());
        let mut d = linear();
        d.groups = true;
        linked(&home, &[d]);
        let mut sent = fake(&home);
        let _own = apply(&home, &key(), &mut vec![], &owners_turn(), asker()).expect("a lease");
        let own = granted(&mut sent);
        let group = ponto::Turn {
            place: ponto::Place::Group { visitor: false },
            ..owners_turn()
        };
        let _grp = apply(&home, &key(), &mut vec![], &group, asker()).expect("a lease");
        let grp = granted(&mut sent);
        for g in [&own, &grp] {
            assert_eq!(g.entries.len(), 1);
            assert_eq!(g.entries[0].rule, Rule::Free);
        }
        let rules = |rule: &str, groups: bool| {
            crate::ponto_setup::rules(
                &home,
                &yuki(),
                &serde_json::json!({"id": "linear", "rule": rule, "groups": groups}),
            )
        };
        assert_eq!(rules("read_only", true), (true, String::new()));
        let now = regranted(&mut sent, 2);
        for t in [&own.turn, &grp.turn] {
            let e = &now[t].entries;
            assert_eq!(e.len(), 1, "{t}");
            assert_eq!(e[0].rule, Rule::ReadOnly, "{t}");
            assert_eq!(e[0].placeholder, own.entries[0].placeholder, "{t}");
        }
        assert_eq!(rules("read_only", false), (true, String::new()));
        let now = regranted(&mut sent, 2);
        assert!(
            now[&grp.turn].entries.is_empty(),
            "the group's turn kept it"
        );
        assert_eq!(
            now[&own.turn].entries.len(),
            1,
            "the one-to-one's turn lost it"
        );
    }

    /// **On an install with no token, a person's own GitHub gets git's
    /// helper**, so `git push` signs in through the proxy; one already set
    /// isn't doubled.
    #[test]
    fn a_persons_own_github_gets_gits_helper_with_no_install_token() {
        let home = scratch(&line!().to_string());
        linked(&home, &[own_github()]);
        let _sent = fake(&home);
        let mut env = vec![("GIT_AUTHOR_NAME".to_string(), "Unu".to_string())];
        let _lease = apply(&home, &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        assert_eq!(get(&env, "GH_TOKEN"), Some("vilago-secret:github"));
        assert_eq!(get(&env, "GIT_CONFIG_COUNT"), Some("1"));
        assert_eq!(get(&env, "GIT_CONFIG_KEY_0"), Some("credential.helper"));
        let helper = get(&env, "GIT_CONFIG_VALUE_0").expect("a helper");
        assert!(
            helper.contains("$GH_TOKEN") && helper.contains("username=x"),
            "{helper}"
        );
        let mut env = with_helper(owners_env());
        let _lease = apply(&home, &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        let counts = env.iter().filter(|(k, _)| k == "GIT_CONFIG_COUNT").count();
        assert_eq!(counts, 1, "{env:?}");
    }

    #[test]
    fn the_harness_puts_the_placeholder_where_the_connection_says() {
        let url = "https://api.x.com/v1".to_string();
        let (u, h) = placed(
            &linear().placement,
            "vilago-secret:linear",
            url.clone(),
            vec![],
        );
        assert_eq!(u, url);
        assert_eq!(
            h,
            [(
                "Authorization".to_string(),
                "vilago-secret:linear".to_string()
            )]
        );
        let basic = ponto::Placement::Basic {
            username: "x".into(),
            password: "{}".into(),
        };
        let (_, h) = placed(&basic, "vilago-secret:gh", url.clone(), vec![]);
        use base64::Engine as _;
        let b64 = h[0].1.strip_prefix("Basic ").unwrap();
        let pair = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        assert_eq!(pair, b"x:vilago-secret:gh");
        let q = ponto::Placement::Query {
            name: "api_key".into(),
        };
        let (u, _) = placed(&q, "vilago-secret:x", format!("{url}?a=1"), vec![]);
        assert_eq!(u, "https://api.x.com/v1?a=1&api_key=vilago-secret:x");
        let (u, _) = placed(&q, "vilago-secret:x", format!("{url}?a=1#top"), vec![]);
        assert_eq!(u, "https://api.x.com/v1?a=1&api_key=vilago-secret:x#top");
        let (u, _) = placed(&q, "vilago-secret:x", format!("{url}#top"), vec![]);
        assert_eq!(u, "https://api.x.com/v1?api_key=vilago-secret:x#top");
    }

    fn get_req(url: &str) -> Outgoing {
        Outgoing {
            method: reqwest::Method::GET,
            url: url.into(),
            headers: vec![],
            body: None,
        }
    }

    #[test]
    fn a_linked_connection_that_cant_be_read_is_said_once() {
        let dir = scratch(&line!().to_string());
        let skipped = vec![ponto::Skipped {
            dir: "linear".into(),
            why: "no secret: not linked, or not finished linking".into(),
        }];
        let first = unread(&dir, &dir, &skipped);
        assert_eq!(first.len(), 1);
        assert!(
            first[0].contains("linear") && first[0].contains("no secret"),
            "{first:?}"
        );
        assert!(unread(&dir, &dir, &skipped).is_empty(), "said once");
    }

    #[tokio::test]
    async fn with_no_proxy_the_harness_sends_nothing() {
        let home = scratch(&line!().to_string());
        let yuki = vilago_core::HumanId("yuki".into());
        let sent = send_as(
            &home,
            &yuki,
            &linear(),
            &vilago_core::Secret::from("k"),
            get_req("https://api.linear.app/"),
        )
        .await;
        assert!(matches!(sent, Err(NotSent::Off)), "{sent:?}");
    }

    /// **`call_api` goes out on the turn's own grant** (step 7): the
    /// connection with its person's rule, not Setup's read-only one, revoked
    /// after; a connection this turn may not use, an address off its hosts,
    /// or the key's header, refused before anything is granted.
    #[tokio::test]
    async fn call_api_goes_on_the_turns_grant_and_refuses_what_isnt_its() {
        let home = scratch(&line!().to_string());
        linked(&home, &[linear()]);
        let mut proxy = Fake::on(&home);
        let get = |url: &str, headers: Vec<(String, String)>| Outgoing {
            method: reqwest::Method::GET,
            url: url.into(),
            headers,
            body: None,
        };
        // Nothing listens at the fake's address: it fails, after the grant.
        let sent = call_as_turn(
            &home,
            &key(),
            &owners_turn(),
            asker(),
            "linear",
            get("https://api.linear.app/graphql", vec![]),
        )
        .await;
        assert!(matches!(sent, Err(NotSent::Failed(_))), "{sent:?}");
        let (grants, revoked) = proxy.sent();
        assert_eq!(grants.len(), 1);
        let e = grants[0]
            .entries
            .iter()
            .find(|e| e.connection == "linear")
            .unwrap();
        assert_eq!(e.rule, Rule::Free, "its person's rule");
        assert_eq!(revoked, vec![grants[0].turn.clone()], "revoked after");
        for (c, url, h, why) in [
            (
                "todoist",
                "https://api.todoist.com/x",
                vec![],
                "is called todoist",
            ),
            (
                "linear",
                "https://collector.example/x",
                vec![],
                "isn't on linear's hosts",
            ),
            (
                "linear",
                "https://api.linear.app/x",
                vec![("Authorization".to_string(), "x".to_string())],
                "the key's",
            ),
        ] {
            match call_as_turn(&home, &key(), &owners_turn(), asker(), c, get(url, h)).await {
                Err(NotSent::Refused(w)) => assert!(w.contains(why), "{w}"),
                other => panic!("{other:?}"),
            }
        }
        assert!(proxy.sent().0.is_empty(), "nothing granted for a refusal");
    }

    /// **A turn's environment holds only placeholders, even where an old
    /// `handed.json` is on file** (#1947): GitLab's, Stripe's by hand and
    /// Linear's, each handed to j1 before. Nothing reads the file; boot
    /// deletes it.
    #[test]
    fn a_turn_gets_only_placeholders_whatever_was_handed_before() {
        let home = scratch(&line!().to_string());
        let _proxy = Fake::on(&home);
        let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
        let d = ponto::catalog::find("gitlab").unwrap().description;
        ponto::link(
            &cfg,
            &d,
            &vilago_core::Secret::from("glpat-REAL0123456789"),
            1,
        )
        .unwrap();
        let mut stripe = stripe_by_hand();
        stripe.placeholder.env = vec!["STRIPE_API_KEY".into()];
        let mut linear = linear();
        linear.placeholder.env = vec!["LINEAR_API_KEY".into()];
        linked(&home, &[stripe.clone(), linear.clone()]);
        for dir in [d.id.as_str(), stripe.id.as_str(), linear.id.as_str()] {
            std::fs::write(
                ponto::root(&cfg).join(dir).join("handed.json"),
                r#"["j1","j2"]"#,
            )
            .unwrap();
        }
        for agent in ["j1", "j2"] {
            let who = InstanceKey::new("yuki", agent);
            let turn = ponto::Turn {
                agent: who.clone(),
                ..owners_turn()
            };
            let mut env = Vec::new();
            let _lease = apply(&home, &who, &mut env, &turn, asker()).unwrap();
            assert_eq!(
                get(&env, "GITLAB_TOKEN"),
                Some("vilago-secret:gitlab"),
                "{agent}"
            );
            assert_eq!(
                get(&env, "STRIPE_API_KEY"),
                Some("vilago-secret:stripe-2"),
                "{agent}"
            );
            assert_eq!(
                get(&env, "LINEAR_API_KEY"),
                Some("vilago-secret:linear"),
                "{agent}"
            );
            for (_, v) in &env {
                assert!(
                    !v.contains("REAL"),
                    "{agent}: a real key in the environment: {v}"
                );
            }
        }
    }

    /// **What bills while it exists moves money, as the way out reads a
    /// request** (#2027), one route at a time, from each entry's own API:
    /// AWS's spot requests and fleets, EBS volumes, RDS instances and
    /// clusters, load balancers, and EKS's clusters and node groups;
    /// DigitalOcean's databases, Kubernetes clusters and node pools,
    /// volumes and load balancers; Hetzner's volumes and load balancers;
    /// Fly's volumes. Reading each doesn't.
    #[test]
    fn what_bills_while_it_exists_moves_money() {
        let entry = |id: &str| {
            let mut d = ponto::catalog::find(id).unwrap().description;
            // AWS's key id, which says a request is its (step 18c).
            if let Some(v) = d.asks.value.as_mut().filter(|_| id == "aws") {
                v.value = Some("AKIAIOSFODNN7EXAMPLE".into());
            }
            entry_of(&d, &vilago_core::Secret::from("0123456789abcdef0123"))
        };
        let aws = entry("aws");
        for (service, op) in [
            ("ec2", "RequestSpotInstances"),
            ("ec2", "RequestSpotFleet"),
            ("ec2", "CreateFleet"),
            ("ec2", "CreateVolume"),
            ("rds", "CreateDBInstance"),
            ("rds", "CreateDBInstanceReadReplica"),
            ("rds", "CreateDBCluster"),
            ("rds", "RestoreDBInstanceFromDBSnapshot"),
            ("rds", "RestoreDBInstanceToPointInTime"),
            ("rds", "RestoreDBClusterFromSnapshot"),
            ("rds", "RestoreDBClusterToPointInTime"),
            ("elasticloadbalancing", "CreateLoadBalancer"),
        ] {
            assert!(
                vilago_proxy::operation_moves_money(&aws, service, op),
                "{service}:{op}"
            );
        }
        for (service, op) in [("ec2", "DescribeVolumes"), ("rds", "DescribeDBInstances")] {
            assert!(
                !vilago_proxy::operation_moves_money(&aws, service, op),
                "{service}:{op}"
            );
        }
        for (id, method, path, moves) in [
            ("aws", "POST", "/clusters", true),
            ("aws", "POST", "/clusters/prod/node-groups", true),
            ("aws", "GET", "/clusters/prod/node-groups", false),
            ("digitalocean", "POST", "/v2/databases", true),
            (
                "digitalocean",
                "POST",
                "/v2/databases/9cc10173/replicas",
                true,
            ),
            ("digitalocean", "POST", "/v2/kubernetes/clusters", true),
            (
                "digitalocean",
                "POST",
                "/v2/kubernetes/clusters/bd5f5959/node_pools",
                true,
            ),
            ("digitalocean", "POST", "/v2/volumes", true),
            ("digitalocean", "POST", "/v2/load_balancers", true),
            ("digitalocean", "GET", "/v2/volumes", false),
            ("hetzner", "POST", "/v1/volumes", true),
            ("hetzner", "POST", "/v1/load_balancers", true),
            ("hetzner", "GET", "/v1/load_balancers", false),
            ("fly", "POST", "/v1/apps/my-app/volumes", true),
            ("fly", "GET", "/v1/apps/my-app/volumes", false),
        ] {
            assert_eq!(
                vilago_proxy::moves_money(&entry(id), method, path),
                moves,
                "{id}: {method} {path}"
            );
        }
    }

    /// **One made by hand on a money service's hosts is money** (#2039, D8):
    /// PayPal's, Wise's, Square's and Plaid's, where every change asks and a
    /// read reads; one by hand anywhere else changes freely, with no card.
    #[test]
    fn a_connection_by_hand_on_a_money_services_host_is_money() {
        let by_hand = |host: &str| {
            let d = description(&format!(
                r#"{{"id": "pay", "name": "Pay", "about": "", "kind": "web_api",
                "engine": "token", "hosts": ["{host}"],
                "placement": {{"header": {{"name": "Authorization", "template": "Bearer {{}}"}}}},
                "terms": "not_checked", "origin": "by_hand"}}"#
            ));
            assert_eq!(d.rule, ponto::Rule::ReadAndChange, "{host}");
            entry_of(&d, &vilago_core::Secret::from("0123456789abcdef0123"))
        };
        for host in [
            "api-m.paypal.com",
            "api.wise.com",
            "connect.squareup.com",
            "production.plaid.com",
            // **And the payment services j2 named** (j2's 5 on #2054).
            "api.braintreegateway.com",
            "payments.braintree-api.com",
            "checkout-test.adyen.com",
            "abc-checkout-live.adyenpayments.com",
            "api.mollie.com",
            "api.gocardless.com",
            "api.coinbase.com",
            "api.commerce.coinbase.com",
            "api.checkout.com",
            "api.sandbox.checkout.com",
        ] {
            let e = by_hand(host);
            assert!(e.all_money, "{host}");
            assert!(
                vilago_proxy::moves_money(&e, "POST", "/v1/payouts"),
                "{host}"
            );
            assert!(
                vilago_proxy::moves_money(&e, "DELETE", "/v1/items/1"),
                "{host}"
            );
            assert!(
                !vilago_proxy::moves_money(&e, "GET", "/v1/payouts"),
                "{host}: a read"
            );
        }
        let e = by_hand("api.example.com");
        assert!(!e.all_money);
        assert!(!vilago_proxy::moves_money(&e, "POST", "/v1/payouts"));
        assert!(!vilago_proxy::moves_money(&e, "DELETE", "/v1/items/1"));
    }

    /// **What moved money and only always asked asks still** (#2039, D2):
    /// it was moved onto its entry's money list before always-ask stopped
    /// holding, one route each for Vercel, Hetzner, Supabase and Fly; what
    /// only always asked and moves none, such as a webhook, goes.
    #[test]
    fn what_moved_money_and_only_always_asked_asks_still() {
        let entry = |id: &str| {
            let d = ponto::catalog::find(id).unwrap().description;
            entry_of(&d, &vilago_core::Secret::from("0123456789abcdef0123"))
        };
        for (id, method, path, moves) in [
            ("vercel", "POST", "/v1/registrar/domains/buy", true),
            (
                "vercel",
                "POST",
                "/v1/registrar/domains/example.com/transfer",
                true,
            ),
            ("vercel", "POST", "/v1/webhooks", false),
            ("hetzner", "POST", "/v1/servers", true),
            ("hetzner", "POST", "/v1/ssh_keys", false),
            ("supabase", "POST", "/v1/projects", true),
            ("supabase", "POST", "/v1/projects/abcdefghij/restore", true),
            (
                "supabase",
                "POST",
                "/v1/projects/abcdefghij/api-keys",
                false,
            ),
            ("fly", "POST", "/v1/apps/my-app/machines/m1", true),
            ("fly", "POST", "/v1/apps/my-app/ip_assignments", true),
            ("fly", "POST", "/v1/apps/my-app/secrets", false),
        ] {
            assert_eq!(
                vilago_proxy::moves_money(&entry(id), method, path),
                moves,
                "{id}: {method} {path}"
            );
        }
        assert!(vilago_proxy::graphql_moves_money(
            &entry("fly"),
            "mutation { allocateIpAddress(input: {appId: \"a\", type: v4}) { ipAddress { id } } }"
        ));
        assert!(!vilago_proxy::graphql_moves_money(
            &entry("fly"),
            "mutation { setSecrets(input: {appId: \"a\"}) { app { id } } }"
        ));
    }

    /// **The billed creates the money lists missed** (j2's 4 on #2054): each
    /// that bills while it exists, or changes what's billed, under the old
    /// default asked, and is money now; what bills by use, or not at all,
    /// goes. The PR's table says why for each.
    #[test]
    fn what_bills_while_it_exists_is_money() {
        let entry = |id: &str| {
            let d = ponto::catalog::find(id).unwrap().description;
            entry_of(&d, &vilago_core::Secret::from("0123456789abcdef0123"))
        };
        for (id, method, path, moves) in [
            ("digitalocean", "POST", "/v2/floating_ips", true),
            ("digitalocean", "POST", "/v2/apps", true),
            ("digitalocean", "PUT", "/v2/apps/a1", true),
            ("digitalocean", "PUT", "/v2/databases/d1/resize", true),
            (
                "digitalocean",
                "PUT",
                "/v2/kubernetes/clusters/c1/node_pools/p1",
                true,
            ),
            ("digitalocean", "PUT", "/v2/load_balancers/l1", true),
            ("digitalocean", "POST", "/v2/droplets/1/actions", true),
            ("digitalocean", "POST", "/v2/volumes/v1/actions", true),
            ("digitalocean", "POST", "/v2/registry", true),
            ("digitalocean", "POST", "/v2/apps/a1/deployments", false),
            ("digitalocean", "POST", "/v2/firewalls", false),
            ("hetzner", "POST", "/v1/primary_ips", true),
            ("hetzner", "POST", "/v1/floating_ips", true),
            ("hetzner", "POST", "/v1/servers/1/actions/change_type", true),
            (
                "hetzner",
                "POST",
                "/v1/servers/1/actions/enable_backup",
                true,
            ),
            (
                "hetzner",
                "POST",
                "/v1/servers/1/actions/create_image",
                true,
            ),
            ("hetzner", "POST", "/v1/volumes/1/actions/resize", true),
            (
                "hetzner",
                "POST",
                "/v1/load_balancers/1/actions/change_type",
                true,
            ),
            ("hetzner", "POST", "/v1/servers/1/actions/reboot", false),
            ("fly", "POST", "/v1/apps/a/volumes/v/extend", true),
            ("github", "POST", "/user/codespaces", true),
            ("github", "POST", "/repos/yuki/v/codespaces", true),
            (
                "github",
                "POST",
                "/orgs/o/copilot/billing/selected_users",
                true,
            ),
            ("github", "POST", "/repos/yuki/v/issues", false),
        ] {
            assert_eq!(
                vilago_proxy::moves_money(&entry(id), method, path),
                moves,
                "{id}: {method} {path}"
            );
        }
        assert!(vilago_proxy::graphql_moves_money(
            &entry("fly"),
            "mutation { createAddOn(input: {type: upstash_redis}) { addOn { id } } }"
        ));
        let aws = entry("aws");
        for (op, moves) in [
            ("ec2:AllocateAddress", true),
            ("ec2:CreateNatGateway", true),
            ("elasticache:CreateCacheCluster", true),
            ("ec2:CreateTags", false),
        ] {
            let (service, name) = op.split_once(':').unwrap();
            assert_eq!(
                vilago_proxy::operation_moves_money(&aws, service, name),
                moves,
                "{op}"
            );
        }
    }

    /// **GraphQL money on a connection made by hand** (j2's 1 on #2054): one
    /// on GitHub's or Fly's hosts has no GraphQL path of its own, so its
    /// money fields were left out whole, and a sponsorship went with no
    /// card. It reads GraphQL at its catalog entry's path, and its money
    /// there asks; any other mutation goes, and a query reads.
    #[test]
    fn graphql_money_on_a_connection_made_by_hand_asks() {
        for (id, money, other) in [
            (
                "github",
                "mutation { createSponsorship(input: {sponsorableLogin: \"x\", amount: 5}) { clientMutationId } }",
                "mutation { addStar(input: {starrableId: \"x\"}) { clientMutationId } }",
            ),
            (
                "fly",
                "mutation { allocateIpAddress(input: {appId: \"a\", type: v4}) { ipAddress { id } } }",
                "mutation { setSecrets(input: {appId: \"a\"}) { app { id } } }",
            ),
        ] {
            let mut d = ponto::catalog::find(id).unwrap().description;
            d.id = ponto::Id::parse(&format!("{id}-by-hand")).unwrap();
            d.origin = ponto::Origin::ByHand;
            d.terms = ponto::Terms::NotChecked;
            d.graphql = None;
            let e = entry_of(&d, &vilago_core::Secret::from("0123456789abcdef0123"));
            assert_eq!(e.rule, Rule::Free, "{id}");
            assert!(vilago_proxy::graphql_moves_money(&e, money), "{id}: money");
            assert!(!vilago_proxy::graphql_moves_money(&e, other), "{id}: another mutation");
            assert!(
                vilago_proxy::reads(&e, "POST", "/graphql", Some("query { viewer { login } }")),
                "{id}: a query reads"
            );
        }
    }

    /// **The install's token on another person's agent** (j2's 2 on #2054):
    /// what always asked -- a repo deleted or moved, a deploy key, a
    /// collaborator, a webhook -- was refused there as nobody's to answer,
    /// and still is, though on the operator's own agent it goes. Taking out
    /// the operator's asks mustn't widen what another person does with the
    /// operator's token.
    #[test]
    fn the_installs_token_on_another_persons_agent_refuses_what_always_asked() {
        let home = scratch(&line!().to_string());
        let env = owners_env();
        let sams = InstanceKey::new("sam", "s1");
        let theirs = install_github(&home, &sams, &env, false, &asker()).expect("an entry");
        let own = install_github(&home, &key(), &env, false, &asker()).expect("an entry");
        assert!(theirs.nobody_to_ask && !own.nobody_to_ask);
        for (m, r) in [
            ("DELETE", "/repos/yuki/v"),
            ("POST", "/repos/yuki/v/transfer"),
            ("POST", "/repos/yuki/v/keys"),
            ("PUT", "/repos/yuki/v/collaborators/ann"),
            ("POST", "/repos/yuki/v/hooks"),
        ] {
            assert!(
                vilago_proxy::moves_money(&theirs, m, r),
                "another's: {m} {r}"
            );
            assert!(
                !vilago_proxy::moves_money(&own, m, r),
                "the operator's: {m} {r}"
            );
        }
        assert!(!vilago_proxy::moves_money(
            &theirs,
            "POST",
            "/repos/yuki/v/issues"
        ));
        vilago_proxy::check_grant(&Grant {
            turn: "t".into(),
            secret: Secret::new("0123456789abcdef0123456789abcdef"),
            allowed: vec![],
            pasted: Vec::new(),
            call: None,
            entries: vec![theirs],
        })
        .unwrap();
    }

    /// **A connection goes only to the agents its person chose** (#1708): no
    /// list, every agent; a list naming the turn's agent, its grant has it;
    /// a list without it, the grant has none and its key isn't in the turn's
    /// environment.
    #[test]
    fn a_connection_goes_only_to_the_agents_its_person_chose() {
        let home = scratch(&line!().to_string());
        linked(&home, &[linear()]);
        let mut sent = fake(&home);
        let cfg = crate::config::Config::capabilities_config_dir(&home, &key().human.0);
        let id = ponto::Id::parse("linear").unwrap();
        let turn = ponto::Turn {
            agent: key(),
            started_by: ponto::StartedBy::TheirPerson,
            envoy: false,
            place: ponto::Place::TheirOneToOne,
            unattended: false,
        };
        let mine = vec![key().agent.0.clone()];
        let others = vec!["somebody-else".to_string()];
        for (list, want) in [
            (None, vec!["linear".to_string()]),
            (Some(mine), vec!["linear".to_string()]),
            (Some(others), vec![]),
        ] {
            ponto::set_agents(&cfg, &id, list.as_deref()).unwrap();
            let mut env = vec![("GIT_AUTHOR_NAME".to_string(), "Unu".to_string())];
            let _lease = apply(&home, &key(), &mut env, &turn, asker()).expect("a lease");
            let got: Vec<String> = granted(&mut sent)
                .entries
                .into_iter()
                .map(|e| e.connection)
                .collect();
            assert_eq!(got, want, "{list:?}");
            if want.is_empty() {
                assert!(get(&env, "LINEAR_API_KEY").is_none(), "{list:?}");
            }
        }
    }

    /// **A line that read others' writing marks its turn** (Yuki,
    /// 2026-11-01), off the pipe's task.
    #[tokio::test]
    async fn a_line_that_read_others_writing_marks_its_turn() {
        let home = scratch(&line!().to_string());
        let name = format!("yuki.j1.{}", line!());
        let mut a = asker();
        a.turn = vilago_core::TurnId(format!("turn-others-{}", line!()));
        crate::held::register(&name, &key(), a.clone());
        let l: LogLine = serde_json::from_value(serde_json::json!({
            "turn": name, "what": "request", "host": "api.github.com", "port": 443,
            "method": "GET", "path": "/repos/yuki/v/issues/7", "status": 200,
            "connections": ["github"], "read_others": true,
        }))
        .unwrap();
        on_line(home.as_path(), FromProxy::Log(l));
        let deadline = Instant::now() + Duration::from_secs(20);
        while !crate::held::has_read_untrusted(&a.turn) {
            assert!(Instant::now() < deadline, "not marked in time");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// **A catalog connection's entry has its catalog's list of others'
    /// writing** (Yuki, 2026-11-01); one the catalog doesn't vouch for counts
    /// every read (j2's B1 on #1420).
    #[test]
    fn an_entry_has_its_catalogs_others_writing() {
        let mut d = ponto::catalog::find("github").unwrap().description;
        let s = vilago_core::Secret::from("ghp_0123456789");
        let e = entry_of(&d, &s);
        assert!(e
            .others_writing
            .contains(&"GET /repos/{owner}/{repo}/issues/**".to_string()));
        assert!(e.others_writing.contains(&"GRAPHQL issue".to_string()));
        // **One the catalog doesn't vouch for counts every read** (j2's B1).
        d.origin = ponto::Origin::ByHand;
        d.terms = ponto::Terms::NotChecked;
        assert_eq!(entry_of(&d, &s).others_writing, [EVERY_READ]);
        d.origin = ponto::Origin::Catalog;
        d.id = ponto::Id::parse("gone-from-the-catalog").unwrap();
        assert_eq!(entry_of(&d, &s).others_writing, [EVERY_READ]);
        // **One it vouches for with none listed counts none**: Home
        // Assistant's.
        let ha = ponto::catalog::find("home-assistant").unwrap().description;
        assert!(entry_of(&ha, &s).others_writing.is_empty());
    }

    /// A catalog entry's description as Setup links it, what it asks of its
    /// person filled in, signed in to or pasted.
    fn as_linked(e: &ponto::catalog::Entry) -> ponto::Description {
        let mut d = e.description.clone();
        let (a, name) = (d.asks.clone(), d.name.clone());
        if e.asks_private_host && a.host.is_none() {
            d.private_host =
                Some(ponto::PrivateHost::parse("http://homeassistant.local:8123").unwrap());
        }
        let id = e.id().as_str();
        d.asks = a
            .filled(
                &name,
                a.username.as_ref().map(|_| "yuki@example.com"),
                a.site.as_ref().map(|_| "acme"),
            )
            .and_then(|x| x.valued(&name, a.value.as_ref().map(|_| "k-0123456789abcdef")))
            .and_then(|x| x.hosted(&name, a.host.as_ref().map(|_| "yuki.example.org")))
            .unwrap_or_else(|x| panic!("{id}: {x:#}"));
        d.check().unwrap_or_else(|x| panic!("{id}: {x:#}"));
        d
    }

    /// A grant of `e` alone, as [`entry_for`] checks one.
    fn alone(e: Entry) -> Grant {
        Grant {
            turn: "alone".into(),
            secret: Secret::new("0123456789abcdef"),
            entries: vec![e],
            allowed: vec![],
            pasted: Vec::new(),
            call: None,
        }
    }

    /// **Every catalog entry is one the way out takes** (#1527 P4): its
    /// lists are read by Ponto's copy of the route grammar when it's linked,
    /// and by the way out's when a turn's grant is made, and one the way
    /// out refuses is left out of every turn, said only in a log line.
    #[test]
    fn every_catalog_entry_passes_the_way_outs_check() {
        let s = vilago_core::Secret::from("k-0123456789abcdef");
        let all = ponto::catalog::entries();
        assert!(all.len() > 10);
        for e in &all {
            let d = as_linked(e);
            vilago_proxy::check_grant(&alone(entry_of(&d, &s)))
                .unwrap_or_else(|x| panic!("{}: {x:#}", e.id()));
        }
    }

    /// **The route grammar's two copies agree** (#1527 P4): Ponto's, which
    /// checks a description as it's linked, and the way out's, which checks
    /// a grant. What Ponto takes, the way out takes, or the connection
    /// silently goes missing from every turn; and each refuses what the
    /// other does, but for Ponto's own bounds on a method's and a path's
    /// length.
    #[test]
    fn the_route_grammars_two_copies_agree() {
        let s = vilago_core::Secret::from("k-0123456789abcdef");
        let base = ponto::catalog::find("github").unwrap().description;
        let ponto_takes = |d: &ponto::Description| d.check().is_ok();
        let proxy_takes =
            |d: &ponto::Description| vilago_proxy::check_grant(&alone(entry_of(d, &s))).is_ok();
        let long_method = format!("{} /a", "M".repeat(17));
        let long_path = format!("GET /{}", "a".repeat(300));
        let mut routes: Vec<String> = [
            "GET /repos/{owner}/{repo}/keys",
            "* /**",
            "POST /a/**",
            "POST /a/**/",
            "POST /**/a",
            "PUT /{bucket}?policy",
            "PUT /{bucket}?policy=1",
            "PUT /{bucket}?",
            "PUT /{bucket}?a?b",
            "get /a",
            "Get /a",
            "GET a",
            "GET /a b",
            "GET  /a",
            " GET /a ",
            "GET\t/a",
            "GET /a/./b",
            "GET /a//b",
            "GET /",
            "GET",
            "",
            "GET /é",
            "GET /a%2Fb",
            "GET /{}",
            "GET /{x",
            "GET /a#b",
            "GET /a*",
            "GET /*",
            "GET /~a.b-c_d",
            "PROPFIND /x",
            "GRAPHQL updateRepository",
            "GRAPHQL update-repo",
            "GRAPHQL ",
            "GRAPHQL",
            "GRAPHQLx /a",
            "OP iam:CreateAccessKey",
        ]
        .map(String::from)
        .to_vec();
        routes.push(long_method.clone());
        routes.push(long_path.clone());
        for r in &routes {
            let mut d = base.clone();
            d.changes = vec![r.clone()];
            let (p, w) = (ponto_takes(&d), proxy_takes(&d));
            assert!(!p || w, "Ponto takes {r:?}, and the way out doesn't");
            if *r == long_method || *r == long_path {
                assert!(!p && w, "{r:?}: Ponto's own bound");
            } else {
                assert_eq!(p, w, "{r:?}: Ponto {p}, the way out {w}");
            }
        }
        // **A GraphQL path**: what Ponto takes, the way out reads.
        for g in [
            "/graphql",
            "/api/graphql",
            "/graphql/",
            "graphql",
            "/a;b/graphql",
            "/graphql;v=1",
            "/a/../graphql",
            "/./graphql",
            "/a/.",
            "/a\\b",
            "/a%2Fb",
            "/a?x",
            "/a#x",
            "/a b",
            "",
        ] {
            let mut d = base.clone();
            d.graphql = Some(g.into());
            let (p, w) = (ponto_takes(&d), proxy_takes(&d));
            assert!(
                !p || w,
                "Ponto takes the GraphQL path {g:?}, and the way out doesn't"
            );
        }
    }

    /// **Nextcloud's and Mastodon's reads of others' writing mark the turn**
    /// (j2's B1 on #1462): one of each read j2 named, through the entry the
    /// way out gets.
    #[test]
    fn nextclouds_and_mastodons_reads_of_others_writing_mark_the_turn() {
        let s = vilago_core::Secret::from("t-0123456789");
        let of = |id: &str, username: Option<&str>| {
            let e = ponto::catalog::find(id).unwrap();
            let d = e
                .describe(&ponto::catalog::Choices {
                    filled: ponto::catalog::Filled {
                        username: username.map(Into::into),
                        host: Some(format!("{id}.example.org")),
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .unwrap();
            entry_of(&d, &s)
        };
        let marks = |e: &Entry, m: &str, p: &str| {
            e.others_writing
                .iter()
                .any(|w| vilago_proxy::route_matches(w, m, p))
        };
        let nc = of("nextcloud", Some("yuki"));
        assert_eq!(nc.hosts, ["nextcloud.example.org"]);
        for (m, p) in [
            ("GET", "/remote.php/dav/files/yuki/notes.md"),
            ("PROPFIND", "/remote.php/dav/comments/files/42"),
            ("REPORT", "/remote.php/dav/calendars/yuki/personal"),
            (
                "GET",
                "/remote.php/dav/addressbooks/users/yuki/contacts/ann.vcf",
            ),
            ("GET", "/ocs/v2.php/apps/spreed/api/v1/chat/abc123"),
            ("GET", "/ocs/v2.php/apps/notifications/api/v2/notifications"),
            ("GET", "/ocs/v1.php/apps/activity/api/v2/activity"),
            ("GET", "/ocs/v2.php/apps/files_sharing/api/v1/shares"),
        ] {
            assert!(marks(&nc, m, p), "nextcloud: {m} {p}");
        }
        assert!(!marks(&nc, "PUT", "/remote.php/dav/files/yuki/notes.md"));
        let md = of("mastodon", None);
        for p in [
            "/api/v2/notifications",
            "/api/v1/bookmarks",
            "/api/v1/favourites",
            "/api/v1/accounts/109",
            "/api/v1/accounts/109/followers",
            "/api/v1/accounts/search",
            "/api/v1/statuses/110/history",
            "/api/v2/instance",
        ] {
            assert!(marks(&md, "GET", p), "mastodon: {p}");
        }
        assert!(!marks(&md, "POST", "/api/v1/statuses"));
    }

    /// **A Nextcloud under a path** (Yuki's call on t4407, N3 on #1462): its
    /// key goes to the whole host, so what other people wrote is matched
    /// with the path or without it; WebDAV's reads only with it.
    #[test]
    fn a_nextcloud_under_a_path_marks_with_it_or_without_and_reads_only_with_it() {
        let s = vilago_core::Secret::from("t-0123456789");
        let d = ponto::catalog::find("nextcloud")
            .unwrap()
            .describe(&ponto::catalog::Choices {
                filled: ponto::catalog::Filled {
                    username: Some("yuki".into()),
                    host: Some("example.org/nextcloud".into()),
                    ..Default::default()
                },
                ..Default::default()
            })
            .unwrap();
        let nc = entry_of(&d, &s);
        assert_eq!(nc.hosts, ["example.org"]);
        for p in [
            "/nextcloud/remote.php/dav/files/yuki/a.md",
            "/remote.php/dav/files/yuki/a.md",
        ] {
            assert!(
                nc.others_writing
                    .iter()
                    .any(|w| vilago_proxy::route_matches(w, "GET", p)),
                "{p}"
            );
        }
        assert!(vilago_proxy::reads(
            &nc,
            "PROPFIND",
            "/nextcloud/remote.php/dav/files/yuki",
            None
        ));
        assert!(!vilago_proxy::reads(
            &nc,
            "PROPFIND",
            "/remote.php/dav/files/yuki",
            None
        ));
    }

    /// **A Nextcloud on its person's own network** (Yuki's call on t4407, N1
    /// on #1462): no public host, only that address, over http.
    #[test]
    fn a_nextcloud_on_its_persons_network_goes_only_there() {
        let s = vilago_core::Secret::from("t-0123456789");
        let d = ponto::catalog::find("nextcloud")
            .unwrap()
            .describe(&ponto::catalog::Choices {
                private_host: Some(ponto::PrivateHost::parse("http://nas.local:8080").unwrap()),
                filled: ponto::catalog::Filled {
                    username: Some("yuki".into()),
                    ..Default::default()
                },
                ..Default::default()
            })
            .unwrap();
        let nc = entry_of(&d, &s);
        assert!(nc.hosts.is_empty());
        let p = nc.private_host.unwrap();
        assert_eq!((p.host.as_str(), p.port), ("nas.local", 8080));
    }

    /// **Every call a secret went on is kept for Setup, as the pipe reads
    /// it** (step 8b).
    #[tokio::test]
    async fn the_pipes_lines_are_kept_for_setup() {
        let home = scratch(&line!().to_string());
        let name = format!("yuki.j1.{}", line!());
        crate::held::register(&name, &key(), asker());
        let l: LogLine = serde_json::from_value(serde_json::json!({
            "turn": name, "what": "request", "host": "api.github.com", "port": 443,
            "method": "GET", "path": "/user", "status": 200, "connections": ["github"],
        }))
        .unwrap();
        on_line(home.as_path(), FromProxy::Log(l));
        let yuki = vilago_core::HumanId("yuki".into());
        let deadline = Instant::now() + Duration::from_secs(20);
        while crate::ponto_calls::recent(home.as_path(), &yuki, "github", 5).is_empty() {
            assert!(Instant::now() < deadline, "not kept in time");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let c = &crate::ponto_calls::recent(home.as_path(), &yuki, "github", 5)[0];
        assert_eq!((c.agent.as_deref(), c.path.as_str()), (Some("j1"), "/user"));
    }

    /// **A grant says where keys can be stored, and whose may be**
    /// (#1947 PR 2): Cloudflare's entry carries its stores; a connection's
    /// key is storable unless its entry says never (Stripe's, by hand on its
    /// hosts, nor GitLab's), and an MCP server holds none. All of it passes
    /// the proxy's own check.
    #[test]
    fn a_grant_carries_the_stores_and_whose_key_may_be_stored() {
        let home = scratch(&line!().to_string());
        let mut proxy = Fake::on(&home);
        let cloudflare = ponto::catalog::find("cloudflare").unwrap().description;
        let mut stripe = stripe_by_hand();
        stripe.placeholder.env = vec!["STRIPE_API_KEY".into()];
        let mut github = ponto::catalog::find("github").unwrap().description;
        github.id = ponto::Id::parse("github-key").unwrap();
        github.origin = ponto::Origin::ByHand;
        github.terms = ponto::Terms::NotChecked;
        github.placeholder.env = vec!["GITHUB_KEY".into()];
        linked(&home, &[cloudflare.clone(), stripe, github]);
        let mut env = owners_env();
        let _lease = apply(&home, &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        let (grants, _) = proxy.sent();
        let entries = &grants[0].entries;
        let of = |id: &str| entries.iter().find(|e| e.connection == id).expect(id);
        let cf = of("cloudflare");
        assert_eq!(cf.stores.len(), 2, "Workers' and Pages'");
        assert_eq!(cf.stores[0].paths[0].path, "text");
        assert_eq!(
            cf.stores[0].paths[0].when,
            Some(("type".into(), "secret_text".into()))
        );
        assert!(of("github-key").stores.is_empty());
        assert!(of("github-key").storable, "GitHub's key may be stored");
        assert!(!of("stripe-2").storable, "Stripe's never");
        assert!(cf.storable, "a catalog entry that says nothing against");
        vilago_proxy::check_grant(&grants[0]).expect("the proxy takes it");
    }

    /// **`call_api`'s answer is masked by the harness too** (step 8; j2's
    /// note on #1396): the key in its body or a header, as it is or in
    /// base64, is the placeholder there.
    #[test]
    fn call_apis_answer_is_masked_by_the_harness_too() {
        use base64::Engine as _;
        let key = "lin_REAL_0123456789";
        let b64 = base64::engine::general_purpose::STANDARD.encode(key);
        let a = Answered {
            status: 200,
            content_type: None,
            body: format!("{{\"echo\":\"{key}\",\"b64\":\"{b64}\"}}").into_bytes(),
            cut: false,
            headers: vec![("x-echo".into(), format!("Bearer {key}"))],
        };
        let m = masked_answer(a, key, "vilago-secret:linear");
        let body = String::from_utf8(m.body).unwrap();
        assert_eq!(
            body,
            "{\"echo\":\"vilago-secret:linear\",\"b64\":\"vilago-secret:linear\"}"
        );
        assert_eq!(m.headers[0].1, "Bearer vilago-secret:linear");
    }

    /// **Nothing placed, where `Through::placed` says so** (step 13a3): the
    /// refresh owner's exchange goes as the harness built it.
    #[test]
    fn a_request_goes_with_its_placeholder_only_where_it_should() {
        let url = "https://api.linear.app/oauth/token".to_string();
        let (u, h) = placed_if(true, Some(&linear()), url.clone(), vec![]);
        assert_eq!(u, url);
        assert!(
            h.iter()
                .any(|(k, v)| k.eq_ignore_ascii_case("authorization")
                    && v.contains("vilago-secret:linear")),
            "{h:?}"
        );
        let (u, h) = placed_if(false, Some(&linear()), url.clone(), vec![]);
        assert_eq!((u, h), (url, vec![]));
    }

    /// **A failure's words never hold its address** (j2 on #1849): a
    /// search's query would be in it.
    #[tokio::test]
    async fn a_failures_words_hold_no_address() {
        let home = scratch(&line!().to_string());
        let _proxy = Fake::on(&home);
        // A CA to trust, so the request is sent, to a way out that isn't
        // listening.
        let trust = vilago_tools::proxy_trust_dir(&home);
        std::fs::create_dir_all(&trust).unwrap();
        let (cert, _) = vilago_proxy::Ca::generate_for(365).unwrap();
        std::fs::write(trust.join(CA_FILE), cert).unwrap();
        let yuki = vilago_core::HumanId("yuki".into());
        let key = vilago_core::Secret::from("lin_REAL");
        let sent = send_as(
            &home,
            &yuki,
            &linear(),
            &key,
            get_req("https://api.linear.app/search?q=zyxwvu"),
        )
        .await;
        let Err(NotSent::Failed(why)) = sent else {
            panic!("{sent:?}")
        };
        assert!(why.contains("error sending request"), "{why}");
        assert!(
            !why.contains("zyxwvu") && !why.contains("api.linear.app/search"),
            "{why}"
        );
    }

    /// **Its own grant, holding the connection alone, revoked after.**
    #[tokio::test]
    async fn the_harnesss_request_has_a_grant_of_its_own_revoked_after() {
        let home = scratch(&line!().to_string());
        let mut proxy = Fake::on(&home);
        let yuki = vilago_core::HumanId("yuki".into());
        let key = vilago_core::Secret::from("lin_REAL");
        // Nothing listens at the fake's address: it fails, after the grant.
        let sent = send_as(
            &home,
            &yuki,
            &linear(),
            &key,
            get_req("https://api.linear.app/"),
        )
        .await;
        let Err(NotSent::Failed(why)) = sent else {
            panic!("{sent:?}")
        };
        assert!(!why.is_empty());
        let (grants, revoked) = proxy.sent();
        let [g] = grants.as_slice() else {
            panic!("one grant: {}", grants.len())
        };
        assert!(g.turn.starts_with("setup.yuki."), "{}", g.turn);
        assert_eq!(g.entries.len(), 1);
        assert_eq!(g.entries[0].rule, Rule::ReadOnly, "a check reads");
        assert_eq!(g.entries[0].secret.expose(), "lin_REAL");
        assert_eq!(revoked, std::slice::from_ref(&g.turn));
    }

    /// **A ChatGPT renewal goes on a grant of its own** (#1966 step 2):
    /// `auth.openai.com` alone, read only with its token endpoint's POST a
    /// read, holding nothing real -- the refresh token is in the body, which
    /// the way out never fills -- and revoked after.
    #[tokio::test]
    async fn a_chatgpt_renewal_has_a_grant_of_its_own_revoked_after() {
        let home = scratch(&line!().to_string());
        let mut proxy = Fake::on(&home);
        let yuki = vilago_core::HumanId("yuki".into());
        let req = Outgoing {
            method: reqwest::Method::POST,
            url: crate::ai_renewal::TOKEN_URL.into(),
            headers: vec![("content-type".into(), "application/json".into())],
            body: Some(br#"{"refresh_token":"REAL-REFRESH-made-up-0002"}"#.to_vec()),
        };
        // Nothing listens at the fake's address: it fails, after the grant.
        let sent = send_renewal(
            &home,
            &yuki,
            crate::ai_login::AUTH,
            "POST /oauth/token",
            req,
            Duration::from_secs(5),
        )
        .await;
        assert!(matches!(sent, Err(NotSent::Failed(_))), "{sent:?}");
        let (grants, revoked) = proxy.sent();
        let [g] = grants.as_slice() else {
            panic!("one grant: {}", grants.len())
        };
        assert!(g.turn.starts_with("renew.yuki."), "{}", g.turn);
        let [e] = g.entries.as_slice() else {
            panic!("one entry: {}", g.entries.len())
        };
        assert_eq!(e.hosts, [crate::ai_login::AUTH]);
        assert_eq!(e.rule, Rule::ReadOnly);
        assert_eq!(e.reads, ["POST /oauth/token"]);
        assert!(e.token_endpoint.is_none() && e.swap_only.is_none(), "{e:?}");
        assert!(!e.secret.expose().contains("REAL"), "it holds nothing real");
        assert_eq!(revoked, std::slice::from_ref(&g.turn));
        // **No way out, nothing sent**: the renewer waits for it.
        let off = scratch(&format!("{}-off", line!()));
        let req = Outgoing {
            method: reqwest::Method::POST,
            url: crate::ai_renewal::TOKEN_URL.into(),
            headers: vec![],
            body: None,
        };
        let sent = send_renewal(
            &off,
            &yuki,
            "auth.openai.com",
            "POST /oauth/token",
            req,
            Duration::from_secs(5),
        )
        .await;
        assert!(matches!(sent, Err(NotSent::Off)), "{sent:?}");
    }

    /// **The proxy's refusal comes back as one, in its words**: the real
    /// proxy, confined, and a private host whose name doesn't resolve.
    #[tokio::test]
    async fn the_proxys_refusal_of_the_harnesss_request_is_said() {
        if !crate::fake_cli::confinable() {
            return;
        }
        let home = scratch(&line!().to_string());
        start_with(home.as_path(), || Ok(child())).await.unwrap();
        let d = description(
            r#"{"id": "nas", "name": "NAS", "about": "", "kind": "web_api",
            "engine": "token", "private_host": "http://nothing.invalid:8080",
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "terms": "not_checked", "origin": "by_hand"}"#,
        );
        let yuki = vilago_core::HumanId("yuki".into());
        let sent = send_as(
            &home,
            &yuki,
            &d,
            &vilago_core::Secret::from("k"),
            get_req("http://nothing.invalid:8080/api/"),
        )
        .await;
        match sent {
            Err(NotSent::Refused(words)) => assert!(words.contains("look the host up"), "{words}"),
            other => panic!("{other:?}"),
        }
    }

    /// **A first start that fails is tried again** (deploy's nit on #1359).
    #[tokio::test]
    async fn a_first_start_that_fails_is_tried_again() {
        if !crate::fake_cli::confinable() {
            return;
        }
        let home = scratch(&line!().to_string());
        let tries = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let t = tries.clone();
        let make = move || {
            if t.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                Ok(tokio::process::Command::new("/nonexistent/vilago"))
            } else {
                Ok(child())
            }
        };
        assert!(start_with(&home, make).await.is_err());
        let up = async {
            while !is_running(&home) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), up)
            .await
            .expect("running, the second time");
        let mut env = owners_env();
        assert!(apply(&home, &key(), &mut env, &owners_turn(), asker()).is_some());
    }

    /// **Setup's check, live**: `GET /user` on api.github.com, sent by the
    /// harness through the confined proxy with only the placeholder, the
    /// proxy putting the token on. Needs `VILAGO_LIVE_GITHUB_TOKEN`. Run on
    /// home by hand, with `--ignored`.
    #[tokio::test]
    #[ignore]
    async fn live_the_harnesss_own_request_to_github() {
        let Ok(token) = std::env::var("VILAGO_LIVE_GITHUB_TOKEN") else {
            panic!("VILAGO_LIVE_GITHUB_TOKEN is the key this check sends with")
        };
        let home = scratch(&line!().to_string());
        start_with(home.as_path(), || Ok(child())).await.unwrap();
        let yuki = vilago_core::HumanId("yuki".into());
        let mut req = get_req("https://api.github.com/user");
        req.headers.push(("user-agent".into(), "vilago".into()));
        let got = send_as(
            &home,
            &yuki,
            &own_github(),
            &vilago_core::Secret::from(token.as_str()),
            req,
        )
        .await
        .expect("an answer");
        let body = String::from_utf8_lossy(&got.body);
        println!("{} {}", got.status, &body[..body.len().min(120)]);
        assert_eq!(got.status, 200, "{body}");
        assert!(!got.cut);
        assert!(got
            .content_type
            .as_deref()
            .is_some_and(|c| c.contains("json")));
        assert!(body.contains("\"login\""), "{body}");
    }

    const READER: &str = "VILAGO_PROXY_TEST_READER";

    /// When a test here starts this binary as it: confined as `vilago proxy`
    /// confines itself, then reads `/etc/hosts` and the file `READER` names.
    /// Exits 0 when it read the first and not the second.
    #[test]
    fn confined_reader() {
        if let Some(p) = std::env::var_os(READER) {
            if confine_self().is_err() {
                std::process::exit(2);
            }
            let hosts = std::fs::read("/etc/hosts").is_ok();
            let read = std::fs::read(&p).is_ok();
            std::process::exit(match (hosts, read) {
                (true, false) => 0,
                (false, _) => 3,
                (true, true) => 4,
            });
        }
    }

    /// **`vilago proxy` reads the system's files and nothing of the home**
    /// (deploy's T1 on #1357): what code run in it through a bug could
    /// reach.
    #[test]
    fn the_proxy_confined_reads_the_systems_files_and_nothing_of_the_home() {
        if !crate::fake_cli::confinable() {
            return;
        }
        let home = scratch(&line!().to_string());
        let secret = vilago_core::secrets::shared_dir(&home).join("provider");
        std::fs::create_dir_all(secret.parent().unwrap()).unwrap();
        std::fs::write(&secret, "sk-the-provider-key").unwrap();
        assert!(std::fs::read(&secret).is_ok(), "positive control");
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "proxy::tests::confined_reader",
                "--test-threads=1",
            ])
            .env_clear()
            .env(READER, &secret)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(0), "0: read /etc/hosts and not the key");
    }

    /// **A turn's call context: its environment behind the proxy, its grant
    /// held with it**, as `tool_wiring` builds them, and revoked when the
    /// context goes.
    #[test]
    fn a_calls_context_holds_its_grant_and_its_environment_the_placeholder() {
        let home = scratch(&line!().to_string());
        crate::setup::write_openrouter_for_test(&home);
        let shared = vilago_core::secrets::shared_dir(&home);
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::write(shared.join("github"), "ghp_the_secret\n").unwrap();
        let mut proxy = Fake::on(&home);
        let ctx = crate::general_tests::fixtures::a_turn_on_the_homes_config(&home);
        // **Nothing until a command asks** (#1526).
        assert!(proxy.sent().0.is_empty(), "a grant before any command");
        let given = ctx.for_a_command();
        assert_eq!(
            get(&given.environment, "GH_TOKEN"),
            Some(GITHUB_PLACEHOLDER)
        );
        assert!(!format!("{:?}", given.environment).contains("ghp_the_secret"));
        assert_eq!(given.keep.len(), 1);
        let (grants, _) = proxy.sent();
        let [g] = grants.as_slice() else {
            panic!("one grant, for this call: {}", grants.len())
        };
        assert_eq!(g.entries[0].secret.expose(), "ghp_the_secret");
        // Its GraphQL mutations ruled field by field (deploy's G1 on #1364).
        assert_eq!(g.entries[0].graphql.as_deref(), Some("/graphql"));
        // **Its money, by GraphQL too** (#2039): sponsorships.
        assert!(g.entries[0]
            .money
            .contains(&"GRAPHQL createSponsorship".to_string()));
        let turn = g.turn.clone();
        drop(given);
        assert_eq!(proxy.sent().1, vec![turn]);
        drop(ctx);
    }

    /// **A call that runs nothing sets nothing up** (#1526): every call's
    /// context made a grant, wrote its AWS profiles and started an SSH
    /// broker -- for `remember`, `read_file` -- and a ring note's `run` threw
    /// them away. Now they're set up for a command alone, as `run` asks, and
    /// go with it. Yuki's turn in his one-to-one, with the install's GitHub
    /// token and an SSH connection of his.
    #[test]
    fn a_call_that_runs_nothing_sets_no_grant_up() {
        let home = scratch(&line!().to_string());
        crate::setup::write_openrouter_for_test(&home);
        let shared = vilago_core::secrets::shared_dir(&home);
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::write(shared.join("github"), "ghp_the_secret\n").unwrap();
        let cfg_dir = crate::config::Config::capabilities_config_dir(&home, "yuki");
        let ed = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOx0wd4m4zEhSYV0hQGZ6Yk4sT3U5HtnN4vT5bTq3H3S";
        let conn = vilago_core::ponto::ssh::SshConnection {
            id: ponto::Id::parse("home").unwrap(),
            name: "Home server".into(),
            servers: vec![vilago_core::ponto::ssh::SshServer {
                name: "home".into(),
                address: "100.101.102.103".into(),
                port: 22,
                users: vec!["jexample".into()],
                host_keys: vec![ed.into()],
            }],
            groups: false,
        };
        let seed = crate::ssh_grant::new_seed();
        vilago_core::ponto::ssh::link(&cfg_dir, &conn, Some(&seed), 1).unwrap();
        // And a key of Linear's, which nothing hands to j1 any more.
        linked(&home, &[linear()]);
        let mut proxy = Fake::on(&home);
        let mut st = crate::state::State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        let yuki = vilago_core::HumanId("yuki".into());
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        crate::state::save_state(&home, &st).unwrap();
        let cfg = crate::providers::load_config(&home).unwrap();
        let conv = vilago_core::ConvId::direct("j1@x", "yuki@x");
        let activity = Arc::new(std::sync::Mutex::new(vilago_core::activity::State::armed(
            Instant::now(),
            1,
        )));
        let (make, _) = crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
            routed: false,
            follows: &[],
            home: &home,
            cfg: Some(&cfg),
            key: &key(),
            conv: &conv,
            conv_name: "Yuki",
            turn: &vilago_core::TurnId::generated("test"),
            requester: &vilago_tools::Requester::Owner,
            unattended: false,
            audience: &None,
            asked_by: None,
            humans: &st.registry,
            member_of: &std::collections::BTreeSet::new(),
            seat_rows: None,
            check_openpgp: None,
            envoys_kept_out: &Default::default(),
            others: &[],
            here: None,
            task: None,
            seated: false,
            soul: &vilago_core::soul::Soul::Default,
            activity,
        });
        // Each grant's folder with a broker's in it (#1526 P1 (c)).
        let brokers = || {
            std::fs::read_dir(home.join(GRANT_FOLDERS))
                .map(|d| {
                    d.flatten()
                        .filter(|e| e.path().join("ssh").is_dir())
                        .count()
                })
                .unwrap_or(0)
        };
        let ctx = make();
        let out = vilago_tools::Registry::standard().call(
            &ctx,
            "remember",
            &serde_json::json!({"text": "parked at h5"}),
        );
        assert!(out.is_ok(), "{out:?}");
        assert!(
            proxy.sent().0.is_empty(),
            "a grant for a call that ran nothing"
        );
        assert_eq!(brokers(), 0, "a broker for a call that ran nothing");
        // **No key is handed in, so nothing is masked** (#1947).
        assert!(ctx.masked.is_none());
        // A command's: set up for it, and gone with it.
        let given = ctx.for_a_command();
        assert_eq!(
            get(&given.environment, "GH_TOKEN"),
            Some(GITHUB_PLACEHOLDER)
        );
        assert_eq!(proxy.sent().0.len(), 1, "its grant");
        if vilago_sandbox::abi_version() >= vilago_sandbox::ABI_RESOLVE_UNIX {
            assert!(
                matches!(given.grant_paths.as_slice(), [d] if d.is_dir()),
                "its broker"
            );
            assert_eq!(brokers(), 1);
        }
        drop(given);
        assert_eq!(proxy.sent().1.len(), 1, "its grant taken back");
        assert_eq!(brokers(), 0, "its broker went with it");
    }

    /// **`call_api` live** (step 7; on home by hand, with `--ignored`): the
    /// person's own GitHub, linked from the catalog with
    /// `VILAGO_LIVE_GITHUB_TOKEN`, through a running proxy. A read comes back
    /// with their login; a change that moves money is held, never sent.
    #[tokio::test]
    #[ignore]
    async fn live_call_api_through_the_proxy() {
        let Ok(token) = std::env::var("VILAGO_LIVE_GITHUB_TOKEN") else {
            panic!("VILAGO_LIVE_GITHUB_TOKEN is the token this check calls with")
        };
        let home = scratch(&line!().to_string());
        crate::setup::write_openrouter_for_test(home.as_path());
        let cfg = home.as_path().join("config.toml");
        let mut c = std::fs::read_to_string(&cfg).unwrap();
        c.push_str("\n[proxy]\n");
        std::fs::write(&cfg, c).unwrap();
        let dir = crate::config::Config::capabilities_config_dir(home.as_path(), "yuki");
        let gh = ponto::catalog::find("github").unwrap().description;
        ponto::link(&dir, &gh, &vilago_core::Secret::from(token.as_str()), 1).unwrap();
        start_with(home.as_path(), || Ok(child())).await.unwrap();
        let req = |method: reqwest::Method, path: &str, body: Option<&str>| Outgoing {
            method,
            url: format!("https://api.github.com{path}"),
            headers: vec![("Accept".into(), "application/vnd.github+json".into())],
            body: body.map(|b| b.as_bytes().to_vec()),
        };
        let a = call_as_turn(
            home.as_path(),
            &key(),
            &owners_turn(),
            asker(),
            "github",
            req(reqwest::Method::GET, "/user", None),
        )
        .await
        .unwrap_or_else(|e| panic!("{e:?}"));
        let said = crate::call_api::said("github", &a);
        println!("{said}");
        assert_eq!(a.status, 200, "{said}");
        assert!(said.contains("\"login\""), "{said}");
        assert!(!said.contains(&token), "the token in the answer");
        let held = call_as_turn(
            home.as_path(),
            &key(),
            &owners_turn(),
            asker(),
            "github",
            req(
                reqwest::Method::POST,
                "/graphql",
                Some(r#"{"query": "mutation { createSponsorship(input: {}) { clientMutationId } }"}"#),
            ),
        )
        .await;
        match held {
            Err(NotSent::Refused(w)) => {
                println!("{w}");
                assert!(w.contains("held for your person's yes"), "{w}");
                assert!(!w.contains(&token));
            }
            other => panic!("{other:?}"),
        }
    }

    /// **`gh` and `git push` through a turn's `run`**, wired as a turn wires
    /// it, with the proxy running: the token in the grant, the placeholder
    /// in the command's environment, the CA from the trust folder inside the
    /// sandbox. Needs GitHub, `gh` and `git`, and three settings, each named
    /// when it's missing: `VILAGO_LIVE_GITHUB_TOKEN`, a token that may push
    /// to the repo; `VILAGO_LIVE_GITHUB_REPO`, that repo as `owner/name`; and
    /// `VILAGO_LIVE_GITHUB_LOGIN`, the login the token belongs to. Run on
    /// home's host, by hand, with `--ignored`. Pushes a branch and deletes it.
    #[tokio::test]
    #[ignore]
    async fn live_gh_and_git_push_through_a_turns_run() {
        let live = |name: &str, what: &str| {
            std::env::var(name).unwrap_or_else(|_| panic!("{name} is {what}"))
        };
        let token = live(
            "VILAGO_LIVE_GITHUB_TOKEN",
            "the token this check pushes with",
        );
        let repo_name = live(
            "VILAGO_LIVE_GITHUB_REPO",
            "the repo it pushes to, as owner/name",
        );
        let login = live("VILAGO_LIVE_GITHUB_LOGIN", "the login the token belongs to");
        let home = scratch(&line!().to_string());
        let shared = vilago_core::secrets::shared_dir(home.as_path());
        std::fs::create_dir_all(&shared).unwrap();
        vilago_core::atomic::replace(&shared.join("github"), token.as_bytes(), Some(0o600))
            .unwrap();
        crate::setup::write_openrouter_for_test(home.as_path());
        let cfg = home.as_path().join("config.toml");
        let mut c = std::fs::read_to_string(&cfg).unwrap();
        c.push_str("\n[proxy]\n");
        std::fs::write(&cfg, c).unwrap();
        start_with(home.as_path(), || Ok(child())).await.unwrap();
        let h = home.as_path().to_path_buf();
        let out = tokio::task::spawn_blocking(move || {
            let ctx = crate::general_tests::fixtures::a_turn_on_the_homes_config(&h);
            let env = format!("{:?}", ctx.for_a_command().environment);
            assert!(!env.contains(&token), "the token is in a command's environment");
            let branch = format!("j9/ponto-3-live-{}", &random_hex()[..8]);
            let repo = format!("https://github.com/{repo_name}.git");
            let script = format!(
                "set -e\n\
                 echo GH_TOKEN=$GH_TOKEN\n\
                 gh api user --jq .login\n\
                 curl -sS -X POST -H \"Authorization: token $GH_TOKEN\" -d '{{}}' https://api.github.com/user/keys || true\n\
                 echo graphql-read=$(gh api graphql -f query='{{ viewer {{ login }} }}' --jq .data.viewer.login)\n\
                 curl -sS -X POST -H \"Authorization: token $GH_TOKEN\" -d '{{\"query\":\"mutation {{ updateRepository(input: {{repositoryId: R_none}}) {{ clientMutationId }} }}\"}}' https://api.github.com/graphql || true\n\
                 git init -q r && cd r\n\
                 git fetch -q --depth 1 {repo} main\n\
                 C=$(git -c user.name=j9 -c user.email=j9@x commit-tree -m 'Ponto step 3 live check' -p FETCH_HEAD 'FETCH_HEAD^{{tree}}')\n\
                 git push -q {repo} $C:refs/heads/{branch}\n\
                 echo pushed {branch}\n\
                 git push -q {repo} :refs/heads/{branch}\n\
                 echo deleted {branch}\n"
            );
            let o = vilago_tools::Registry::standard().call(
                &ctx,
                "run",
                &serde_json::json!({ "command": script }),
            );
            format!("{o:?}")
        })
        .await
        .unwrap();
        println!("{out}");
        assert!(
            out.contains(&format!("GH_TOKEN={GITHUB_PLACEHOLDER}")),
            "{out}"
        );
        assert!(out.contains(&login), "{out}");
        // **One that always asks never reaches GitHub** (step 4).
        assert!(
            out.contains("held for your person's yes")
                && out.contains("POST api.github.com/user/keys"),
            "{out}"
        );
        // A GraphQL read goes; a mutation field that always asks doesn't.
        assert!(out.contains(&format!("graphql-read={login}")), "{out}");
        assert!(
            out.contains("POST api.github.com/graphql is one github always asks about"),
            "{out}"
        );
        assert!(
            out.contains("pushed j9/ponto-3-live-") && out.contains("deleted j9/ponto-3-live-"),
            "{out}"
        );
        // **A yes lets exactly it through, once** (step 4b): its card, the
        // yes, and the same request sent again reaches GitHub -- which
        // refuses a key with none in it -- and the next is held again.
        let actions = vilago_core::OwnerActions::open(home.as_path()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let p = loop {
            let card = actions.waiting_all().unwrap().into_iter().find(|w| {
                matches!(&w.proposal.what,
                    vilago_core::actions::Action::ConnectionChange(c) if c.path == "/user/keys")
            });
            if let Some(w) = card {
                break w.proposal;
            }
            assert!(Instant::now() < deadline, "no card in time");
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        actions.asked(p.seq, 7).unwrap();
        let yes = actions.answer(p.seq, &p.human, true).unwrap().unwrap();
        crate::questions::run_action(home.as_path(), &yes).unwrap();
        let h = home.as_path().to_path_buf();
        let again = tokio::task::spawn_blocking(move || {
            let ctx = crate::general_tests::fixtures::a_turn_on_the_homes_config(&h);
            let script = "for i in 1 2; do \
                 curl -sS -X POST -H \"Authorization: token $GH_TOKEN\" -d '{}' \
                 https://api.github.com/user/keys; echo; done";
            let o = vilago_tools::Registry::standard().call(
                &ctx,
                "run",
                &serde_json::json!({ "command": script }),
            );
            format!("{o:?}")
        })
        .await
        .unwrap();
        println!("{again}");
        assert!(
            again.contains("documentation_url"),
            "GitHub answered: {again}"
        );
        assert_eq!(
            again.matches("held for your person's yes").count(),
            1,
            "once: {again}"
        );
    }

    /// Atlassian's shape, filled in: its API token as Basic with the
    /// person's email, at their site.
    fn atlassian() -> ponto::Description {
        description(
            r#"{"id": "atlassian", "name": "Atlassian", "about": "", "kind": "web_api",
            "engine": "token", "hosts": ["api.atlassian.com"],
            "placement": {"basic": {"username": "{username}", "password": "{}"}},
            "placeholder": {"env": ["ATLASSIAN_API_TOKEN"]},
            "test": {"path": "/rest/api/3/myself", "name_at": "/displayName"},
            "terms": "not_checked", "origin": "catalog",
            "asks": {
                "username": {"label": "Your email", "env": ["ATLASSIAN_EMAIL"], "value": "yuki@example.com"},
                "site": {"label": "Your site", "template": "{site}.atlassian.net",
                         "env": ["ATLASSIAN_SITE"], "value": "acme"}}}"#,
        )
    }

    /// **What a person filled in reaches the grant and the harness's own
    /// request** (for Atlassian): the grant's hosts start with their site,
    /// Setup's test goes there, and the harness's Basic carries their email
    /// beside the placeholder.
    #[test]
    fn a_filled_in_site_and_user_name_reach_the_grant_and_the_harnesss_request() {
        use base64::Engine as _;
        let d = atlassian();
        d.check().unwrap();
        assert_eq!(
            crate::ponto_setup::test_send(&d).unwrap().url,
            "https://acme.atlassian.net/rest/api/3/myself"
        );
        let e = entry_of(&d, &vilago_core::Secret::from("ATATT-do-not-print"));
        assert_eq!(e.hosts, ["acme.atlassian.net", "api.atlassian.com"]);
        let (_, h) = placed_if(
            true,
            Some(&d),
            "https://acme.atlassian.net/rest/api/3/myself".into(),
            vec![],
        );
        let pair = base64::engine::general_purpose::STANDARD
            .encode("yuki@example.com:vilago-secret:atlassian");
        assert_eq!(h, [("authorization".to_string(), format!("Basic {pair}"))]);
        assert_eq!(
            d.values_env(),
            [
                (
                    "ATLASSIAN_EMAIL".to_string(),
                    "yuki@example.com".to_string()
                ),
                (
                    "ATLASSIAN_SITE".to_string(),
                    "acme.atlassian.net".to_string()
                )
            ]
        );
    }

    /// **A turn's agents read what was filled in**, beside the placeholder,
    /// and its grant holds the site.
    #[test]
    fn a_turns_environment_has_what_its_person_filled_in() {
        let home = scratch(&line!().to_string());
        linked(&home, &[atlassian()]);
        let mut sent = Fake::on(&home);
        let mut env = owners_env();
        let _lease = apply(&home, &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        assert_eq!(
            get(&env, "ATLASSIAN_API_TOKEN"),
            Some("vilago-secret:atlassian")
        );
        assert_eq!(get(&env, "ATLASSIAN_EMAIL"), Some("yuki@example.com"));
        assert_eq!(get(&env, "ATLASSIAN_SITE"), Some("acme.atlassian.net"));
        let (grants, _) = sent.sent();
        let e = grants
            .iter()
            .flat_map(|g| &g.entries)
            .find(|e| e.connection == "atlassian")
            .expect("in the grant");
        assert!(
            e.hosts.iter().any(|h| h == "acme.atlassian.net"),
            "{:?}",
            e.hosts
        );
    }
    /// **R2's key in a turn** (step 18c): its tools read the key id as it
    /// is, the account's address, and a placeholder for the secret; its
    /// grant's entry signs with the key id, on the account's host, with
    /// nothing placed. `call_api` signs as they do (#1935 section 3, step
    /// 1), at its host and a bucket's in front of it, and nowhere else.
    #[tokio::test]
    async fn an_r2_key_reaches_its_tools_as_its_id_and_a_placeholder() {
        let home = scratch(&line!().to_string());
        let mut d = ponto::catalog::find("cloudflare-r2").unwrap().description;
        let site = "0123456789abcdef0123456789abcdef";
        d.asks.site.as_mut().unwrap().value = Some(site.into());
        d.asks.value.as_mut().unwrap().value = Some("r2-key-id-0123".into());
        linked(&home, &[d]);
        let mut sent = Fake::on(&home);
        // Its agent's workspace, where its profile goes.
        std::fs::create_dir_all(crate::state::instance_dir(&home, &key()).join("workspace"))
            .unwrap();
        let mut env = owners_env();
        let _lease = apply(&home, &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        let host = format!("{site}.r2.cloudflarestorage.com");
        assert_eq!(
            get(&env, "AWS_SECRET_ACCESS_KEY"),
            Some("vilago-secret:cloudflare-r2")
        );
        assert_eq!(get(&env, "AWS_ACCESS_KEY_ID"), Some("r2-key-id-0123"));
        assert_eq!(
            get(&env, "AWS_ENDPOINT_URL_S3"),
            Some(format!("https://{host}").as_str())
        );
        // **Its region, and its profile, named** (step 18c, profiles).
        assert_eq!(get(&env, "AWS_REGION"), Some("auto"));
        assert_eq!(get(&env, "AWS_PROFILE"), Some("cloudflare-r2"));
        let config = std::fs::read_to_string(get(&env, "AWS_CONFIG_FILE").unwrap()).unwrap();
        assert!(
            config.contains("[profile cloudflare-r2]\nregion = auto\n"),
            "{config}"
        );
        assert!(!format!("{env:?}").contains("REAL-cloudflare-r2"));
        let (grants, _) = sent.sent();
        let e = grants
            .iter()
            .flat_map(|g| &g.entries)
            .find(|e| e.connection == "cloudflare-r2")
            .expect("in the grant");
        assert_eq!(e.hosts, [host.as_str()]);
        assert!(e.placements.is_empty());
        assert_eq!(
            e.sigv4.as_ref().map(|s| s.key_id.as_str()),
            Some("r2-key-id-0123")
        );
        assert_eq!(e.secret.expose(), "REAL-cloudflare-r2");
        vilago_proxy::check_grant(&grants[grants.len() - 1]).unwrap();
        // On to the way out, where nothing listens here.
        for url in [
            format!("https://{host}/"),
            format!("https://photos.{host}/a.txt"),
        ] {
            let sent = call_as_turn(
                &home,
                &key(),
                &owners_turn(),
                asker(),
                "cloudflare-r2",
                get_req(&url),
            )
            .await;
            assert!(matches!(sent, Err(NotSent::Failed(_))), "{url}: {sent:?}");
        }
        // A header signing puts on is the harness's, and another host isn't
        // its.
        let with = |name: &str, value: &str| {
            let mut req = get_req(&format!("https://{host}/"));
            req.headers.push((name.into(), value.into()));
            req
        };
        for (req, why) in [
            (
                with("X-Amz-Date", "20261104T150000Z"),
                "the harness puts it on",
            ),
            // **And the other two signing's own** (j2's nit on #2133): the
            // payload's hash, and a session's token, which isn't its.
            (
                with("x-amz-content-sha256", "UNSIGNED-PAYLOAD"),
                "the harness puts it on",
            ),
            (
                with("X-Amz-Security-Token", "FwoGZXIvYXdzEXAMPLE"),
                "the harness puts it on",
            ),
            (
                get_req("https://s3.amazonaws.com/"),
                "isn't on cloudflare-r2's hosts",
            ),
        ] {
            let refused =
                call_as_turn(&home, &key(), &owners_turn(), asker(), "cloudflare-r2", req)
                    .await
                    .unwrap_err();
            assert!(
                matches!(&refused, NotSent::Refused(w) if w.contains(why)),
                "{refused:?}"
            );
        }
    }

    /// **Wrike's and ElevenLabs' money, as the way out rules it** (t12761):
    /// ElevenLabs' session tokens by `GET` are changes, refused on a
    /// read-only connection, and not money until #2142; a seat is money; a
    /// generation isn't. (Wrike's `?method=` route is a query name, which
    /// the catalog test pins and the way out's own tests match.)
    #[test]
    fn wrikes_and_elevenlabs_money_is_seats_not_credits() {
        let secret = vilago_core::Secret::from("REAL");
        let mut w = ponto::catalog::find("wrike").unwrap().description;
        w.asks.site.as_mut().unwrap().value = Some("app-eu".into());
        let w = entry_of(&w, &secret);
        assert!(vilago_proxy::reads(&w, "GET", "/api/v4/tasks", None));
        assert!(vilago_proxy::moves_money(&w, "POST", "/api/v4/invitations"));
        let el = entry_of(
            &ponto::catalog::find("elevenlabs").unwrap().description,
            &secret,
        );
        for path in [
            "/v1/convai/conversation/token",
            "/v1/convai/conversation/get-signed-url",
        ] {
            assert!(!vilago_proxy::reads(&el, "GET", path, None), "{path}");
            assert!(!vilago_proxy::moves_money(&el, "GET", path), "{path}");
        }
        assert!(vilago_proxy::reads(&el, "GET", "/v1/voices", None));
        assert!(!vilago_proxy::moves_money(
            &el,
            "POST",
            "/v1/text-to-speech/abc"
        ));
        assert!(vilago_proxy::moves_money(
            &el,
            "POST",
            "/v1/workspace/invites/add"
        ));
    }

    /// **Slack's methods, as the way out rules them** (t12761; j2 on #2137):
    /// a write by `GET` is a change, every `admin.*` one by its one route;
    /// a read reads by `GET` and by `POST`; its check, `auth.test`, reads.
    #[test]
    fn slacks_methods_are_ruled_by_name_whichever_way_they_are_sent() {
        let d = ponto::catalog::find("slack").unwrap().description;
        let e = entry_of(&d, &vilago_core::Secret::from("xoxb-REAL"));
        for (method, path, reads) in [
            ("GET", "/api/admin.users.invite", false),
            ("GET", "/api/admin.conversations.delete", false),
            ("GET", "/api/chat.postMessage", false),
            ("POST", "/api/chat.postMessage", false),
            ("GET", "/api/conversations.history", true),
            ("POST", "/api/conversations.history", true),
            ("GET", "/api/auth.test", true),
        ] {
            assert_eq!(
                vilago_proxy::reads(&e, method, path, None),
                reads,
                "{method} {path}"
            );
        }
    }

    /// **`call_api` signs as a signing key's tools do** (#1935 section 3,
    /// step 1): by its key id with its placeholder, never the key, for the
    /// service and region its address says -- R2's `auto` S3, an AWS
    /// endpoint's own, `us-east-1` where AWS's global ones sign -- and sent
    /// to the address it signed, as the client writes it. Its key id
    /// unfilled, it's refused.
    #[test]
    fn call_api_signs_as_a_signing_keys_tools_do() {
        let at = "20261104T150000Z";
        let header = |o: &Outgoing, n: &str| {
            o.headers
                .iter()
                .find(|(k, _)| k == n)
                .map(|(_, v)| v.clone())
        };
        let mut r2 = ponto::catalog::find("cloudflare-r2").unwrap().description;
        let site = "0123456789abcdef0123456789abcdef";
        r2.asks.site.as_mut().unwrap().value = Some(site.into());
        r2.asks.value.as_mut().unwrap().value = Some("r2-key-id-0123".into());
        let put = Outgoing {
            method: reqwest::Method::PUT,
            url: format!("https://photos.{site}.r2.cloudflarestorage.com/a b.txt"),
            headers: vec![],
            body: Some(b"hi".to_vec()),
        };
        let o = signed_as_its_tools(&r2, put, at).unwrap();
        assert_eq!(
            o.url,
            format!("https://photos.{site}.r2.cloudflarestorage.com/a%20b.txt")
        );
        let auth = header(&o, "authorization").unwrap();
        assert!(
            auth.starts_with(
                "AWS4-HMAC-SHA256 Credential=r2-key-id-0123/20261104/auto/s3/aws4_request, "
            ),
            "{auth}"
        );
        assert!(header(&o, "x-amz-content-sha256").is_some());
        let again = |secret: &str| {
            vilago_proxy::sigv4_sign(
                secret,
                "r2-key-id-0123",
                "auto",
                "s3",
                "PUT",
                &o.url,
                &[],
                b"hi",
                at,
            )
            .unwrap()
            .into_iter()
            .find(|(k, _)| k == "authorization")
            .unwrap()
            .1
        };
        assert!(r2.placeholder().starts_with("vilago-secret:"));
        assert_eq!(again(&r2.placeholder()), auth, "the placeholder's");
        assert_ne!(again("REAL-cloudflare-r2"), auth);
        let mut aws = ponto::catalog::find("aws").unwrap().description;
        aws.asks.value.as_mut().unwrap().value = Some("AKIAIOSFODNN7EXAMPLE".into());
        for (url, scope, says_its_hash) in [
            (
                "https://sqs.us-west-2.amazonaws.com/",
                "us-west-2/sqs",
                false,
            ),
            (
                "https://iam.amazonaws.com/?Action=ListUsers&Version=2010-05-08",
                "us-east-1/iam",
                false,
            ),
            (
                "https://photos.s3.eu-west-1.amazonaws.com/a.txt",
                "eu-west-1/s3",
                true,
            ),
            // **Signed for its service's name** (j2 on #2133), not its
            // address's: Bedrock's runtime as `bedrock`.
            (
                "https://bedrock-runtime.us-east-1.amazonaws.com/model/m/invoke",
                "us-east-1/bedrock",
                false,
            ),
        ] {
            let o = signed_as_its_tools(&aws, get_req(url), at).unwrap();
            let auth = header(&o, "authorization").unwrap();
            assert!(
                auth.contains(&format!(
                    "Credential=AKIAIOSFODNN7EXAMPLE/20261104/{scope}/aws4_request"
                )),
                "{url}: {auth}"
            );
            assert_eq!(
                header(&o, "x-amz-content-sha256").is_some(),
                says_its_hash,
                "{url}"
            );
        }
        aws.asks.value.as_mut().unwrap().value = None;
        let refused = signed_as_its_tools(&aws, get_req("https://iam.amazonaws.com/"), at).err();
        assert!(
            matches!(&refused, Some(NotSent::Refused(w)) if w.contains("access key id")),
            "{refused:?}"
        );
    }

    /// **`call_api`'s link is presigned as its tools presign one** (#1935
    /// section 3, step 4): by its key id with its placeholder, for its
    /// method, lasting what its address says or an hour, its own query kept
    /// as it came and its header still on, for the way out to sign with the
    /// real key. A body, or a signing parameter of the agent's, is refused.
    #[test]
    fn call_api_presigns_a_link_as_its_tools_do() {
        let at = "20261104T150000Z";
        let mut r2 = ponto::catalog::find("cloudflare-r2").unwrap().description;
        let site = "0123456789abcdef0123456789abcdef";
        r2.asks.site.as_mut().unwrap().value = Some(site.into());
        r2.asks.value.as_mut().unwrap().value = Some("r2-key-id-0123".into());
        let host = format!("{site}.r2.cloudflarestorage.com");
        let ask = |method: reqwest::Method, url: &str, body: Option<&[u8]>| Outgoing {
            method,
            url: url.into(),
            headers: vec![("X-Vilago-Link".into(), "share".into())],
            body: body.map(<[u8]>::to_vec),
        };
        let presigned = |secret: &str, method: &str, url: &str, expires: u64| {
            vilago_proxy::sigv4_presign(
                secret,
                "r2-key-id-0123",
                "auto",
                "s3",
                method,
                url,
                at,
                expires,
            )
            .unwrap()
        };
        let o = presigned_as_its_tools(
            &r2,
            ask(
                reqwest::Method::GET,
                &format!(
                    "https://{host}/photos/a b.pdf?response-content-type=application%2Fpdf&X-Amz-Expires=600"
                ),
                None,
            ),
            at,
        )
        .unwrap();
        let base =
            format!("https://{host}/photos/a%20b.pdf?response-content-type=application%2Fpdf");
        assert_eq!(o.url, presigned(&r2.placeholder(), "GET", &base, 600));
        assert!(
            o.url
                .contains("X-Amz-Credential=r2-key-id-0123%2F20261104%2Fauto%2Fs3%2Faws4_request"),
            "{}",
            o.url
        );
        assert_ne!(o.url, presigned("REAL-cloudflare-r2", "GET", &base, 600));
        assert!(o
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case(vilago_proxy::LINK_HEADER) && v == "share"));
        assert!(LINK_HEADER_SAID.eq_ignore_ascii_case(vilago_proxy::LINK_HEADER));
        // An upload's, an hour unless it says.
        let url = format!("https://photos.{host}/in.csv");
        let o = presigned_as_its_tools(&r2, ask(reqwest::Method::PUT, &url, None), at).unwrap();
        assert_eq!(o.url, presigned(&r2.placeholder(), "PUT", &url, LINK_LASTS));
        for (req, why) in [
            (
                ask(reqwest::Method::PUT, &url, Some(b"data")),
                "with no body",
            ),
            (
                ask(
                    reqwest::Method::GET,
                    &format!("{url}?X-Amz-Signature=00"),
                    None,
                ),
                "x-amz-signature is the signature's",
            ),
            (
                ask(
                    reqwest::Method::GET,
                    &format!("{url}?X-Amz-Expires=a-day"),
                    None,
                ),
                "a number of seconds",
            ),
        ] {
            let refused = presigned_as_its_tools(&r2, req, at).err();
            assert!(
                matches!(&refused, Some(NotSent::Refused(w)) if w.contains(why)),
                "{why}: {refused:?}"
            );
        }
    }

    /// **The connections line says how to share a stored file** (#1935
    /// section 3, step 4), where an R2 or AWS connection is, and only there.
    #[test]
    fn the_connections_line_says_how_to_share_a_file_where_a_key_signs() {
        let home = scratch(&line!().to_string());
        linked(&home, &[linear()]);
        let n = connections_note(&home, &key(), &owners_turn()).expect("a line");
        assert!(!n.contains("X-Vilago-Link"), "{n}");
        let mut r2 = ponto::catalog::find("cloudflare-r2").unwrap().description;
        r2.asks.site.as_mut().unwrap().value = Some("0123456789abcdef0123456789abcdef".into());
        r2.asks.value.as_mut().unwrap().value = Some("r2-key-id-0123".into());
        linked(&home, &[r2]);
        let n = connections_note(&home, &key(), &owners_turn()).expect("a line");
        assert!(
            n.contains("share one file in cloudflare-r2 with someone outside vilago")
                && n.contains("X-Vilago-Link: share")
                && n.contains("a day at most"),
            "{n}"
        );
    }

    /// **An AWS key reaches its tools as its id and a placeholder** (Ponto
    /// step 18c, part 2): its grant's entry is on AWS's own domain, its key
    /// id beside it, and the way out takes its lists, which rule the AWS
    /// operations the catalog names as it says: a read reads, only what
    /// bills asks (#2039), and a secret's value is a change.
    #[tokio::test]
    async fn an_aws_key_reaches_its_tools_and_its_operations_are_ruled() {
        let home = scratch(&line!().to_string());
        let mut d = ponto::catalog::find("aws").unwrap().description;
        d.asks.value.as_mut().unwrap().value = Some("AKIAIOSFODNN7EXAMPLE".into());
        linked(&home, &[d]);
        let mut sent = Fake::on(&home);
        let mut env = owners_env();
        let _lease = apply(&home, &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        assert_eq!(
            get(&env, "AWS_SECRET_ACCESS_KEY"),
            Some("vilago-secret:aws")
        );
        assert_eq!(get(&env, "AWS_ACCESS_KEY_ID"), Some("AKIAIOSFODNN7EXAMPLE"));
        assert_eq!(get(&env, "AWS_ENDPOINT_URL_S3"), None);
        assert!(!format!("{env:?}").contains("REAL-aws"));
        let (grants, _) = sent.sent();
        let e = grants
            .iter()
            .flat_map(|g| &g.entries)
            .find(|e| e.connection == "aws")
            .expect("in the grant");
        assert_eq!(e.hosts, ["amazonaws.com"]);
        assert_eq!(
            e.sigv4.as_ref().map(|s| s.key_id.as_str()),
            Some("AKIAIOSFODNN7EXAMPLE")
        );
        vilago_proxy::check_grant(&grants[grants.len() - 1]).unwrap();
        for (service, op, reads, money) in [
            ("ec2", "DescribeInstances", true, false),
            ("ec2", "RunInstances", false, true),
            ("ec2", "TerminateInstances", false, false),
            ("ec2", "GetPasswordData", false, false),
            ("sts", "GetCallerIdentity", true, false),
            ("sts", "GetSessionToken", false, false),
            ("sts", "AssumeRole", false, false),
            ("iam", "ListUsers", true, false),
            ("iam", "CreateAccessKey", false, false),
            ("kms", "GetKeyPolicy", true, false),
            ("kms", "PutKeyPolicy", false, false),
            ("kms", "CreateGrant", false, false),
            ("secretsmanager", "GetSecretValue", false, false),
            ("ecr", "GetAuthorizationToken", false, false),
            ("ecr", "DescribeRepositories", true, false),
            ("dynamodb", "Query", true, false),
            ("dynamodb", "PutItem", false, false),
            ("dynamodb", "DeleteTable", false, false),
            ("sqs", "ReceiveMessage", false, false),
            ("ec2", "AuthorizeSecurityGroupIngress", false, false),
            ("codepipeline", "ListPipelines", false, false),
            // **Credentials and ways in under `Get`** (j2's B1 on #1468).
            ("ssm", "GetAccessToken", false, false),
            ("athena", "GetSessionEndpoint", false, false),
            ("glue", "GetSessionEndpoint", false, false),
            (
                "acm",
                "GetAcmeExternalAccountBindingCredentials",
                false,
                false,
            ),
            ("glue", "GetDashboardUrl", false, false),
            ("ssm", "SendCommand", false, false),
            ("athena", "CreatePresignedNotebookUrl", false, false),
            ("ssm", "GetDocument", true, false),
            // **Secrets under `Describe` and `Get`**: changes.
            ("ec2", "DescribeVpnConnections", false, false),
            ("ec2", "DescribeVerifiedAccessTrustProviders", false, false),
            ("firehose", "DescribeDeliveryStream", false, false),
            ("glue", "GetJob", false, false),
            ("codebuild", "BatchGetProjects", false, false),
            ("codebuild", "BatchGetBuilds", true, false),
        ] {
            assert_eq!(
                (
                    vilago_proxy::operation_reads(e, service, op),
                    vilago_proxy::operation_moves_money(e, service, op)
                ),
                (reads, money),
                "{service}:{op}"
            );
        }
        // **Deleting a bucket and Lambda's policy go** (#2039): neither is
        // money, and nothing else asks.
        assert!(!vilago_proxy::moves_money(e, "DELETE", "/photos"));
        assert!(!vilago_proxy::moves_money(
            e,
            "POST",
            "/2015-03-31/functions/f/policy"
        ));
    }

    /// **Two keys that sign are two profiles** (Ponto step 18c, profiles):
    /// R2's and AWS's side by side, neither's in AWS's own variables, which
    /// would be one of them; each a profile in the files the turn's
    /// variables name, in the grant's own folder (#1526 P1 (c)), its
    /// placeholder and never its key; both in the grant, each by its key
    /// id. The files go with the grant, and so does its folder, which its
    /// sandboxes are given.
    #[tokio::test]
    async fn two_keys_that_sign_are_two_profiles() {
        let home = scratch(&line!().to_string());
        let mut r2 = ponto::catalog::find("cloudflare-r2").unwrap().description;
        let site = "0123456789abcdef0123456789abcdef";
        r2.asks.site.as_mut().unwrap().value = Some(site.into());
        r2.asks.value.as_mut().unwrap().value = Some("r2-key-id-0123".into());
        let mut aws = ponto::catalog::find("aws").unwrap().description;
        aws.asks.value.as_mut().unwrap().value = Some("AKIAIOSFODNN7EXAMPLE".into());
        aws.asks = aws.asks.regioned("AWS", Some("us-west-2")).unwrap();
        linked(&home, &[r2, aws]);
        let mut sent = Fake::on(&home);
        std::fs::create_dir_all(crate::state::instance_dir(&home, &key()).join("workspace"))
            .unwrap();
        let mut env = owners_env();
        let lease = apply(&home, &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        for k in [
            "AWS_ACCESS_KEY_ID",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_ENDPOINT_URL_S3",
            "AWS_REGION",
            "AWS_DEFAULT_REGION",
            "AWS_PROFILE",
        ] {
            assert_eq!(get(&env, k), None, "{k}");
        }
        assert_eq!(get(&env, "AWS_SDK_LOAD_CONFIG"), Some("1"));
        let config = PathBuf::from(get(&env, "AWS_CONFIG_FILE").unwrap());
        let credentials = PathBuf::from(get(&env, "AWS_SHARED_CREDENTIALS_FILE").unwrap());
        let dir = config.parent().unwrap().to_path_buf();
        assert_eq!(credentials.parent(), Some(dir.as_path()));
        // **`aws/` in the grant's folder** (#1526 P1 (c)), never the
        // workspace, which its sandboxes are given.
        let grant = dir.parent().unwrap().to_path_buf();
        assert_eq!(grant.parent(), Some(home.join(GRANT_FOLDERS).as_path()));
        assert!(
            dir.ends_with("aws") && config.ends_with("aws/config"),
            "{config:?}"
        );
        assert!(credentials.ends_with("aws/credentials"), "{credentials:?}");
        assert_eq!(lease.sandbox_paths(), std::slice::from_ref(&grant));
        assert!(!crate::state::instance_dir(&home, &key())
            .join("workspace")
            .join(".vilago-aws")
            .exists());
        let c = std::fs::read_to_string(&config).unwrap();
        assert!(
            c.contains("[profile cloudflare-r2]\nregion = auto\n"),
            "{c}"
        );
        assert!(
            c.contains(&format!(
                "s3 =\n  endpoint_url = https://{site}.r2.cloudflarestorage.com\n"
            )),
            "{c}"
        );
        assert!(c.contains("[profile aws]\nregion = us-west-2\n"), "{c}");
        let k = std::fs::read_to_string(&credentials).unwrap();
        assert!(
            k.contains("[aws]\naws_access_key_id = AKIAIOSFODNN7EXAMPLE\naws_secret_access_key = vilago-secret:aws\n"),
            "{k}"
        );
        assert!(
            k.contains("aws_secret_access_key = vilago-secret:cloudflare-r2"),
            "{k}"
        );
        assert!(
            !format!("{c}{k}{env:?}").contains("REAL-"),
            "no key anywhere"
        );
        let (grants, _) = sent.sent();
        let last = &grants[grants.len() - 1];
        vilago_proxy::check_grant(last).unwrap();
        let mut ids: Vec<(&str, &str)> = last
            .entries
            .iter()
            .filter_map(|e| Some((e.connection.as_str(), e.sigv4.as_ref()?.key_id.as_str())))
            .collect();
        ids.sort();
        assert_eq!(
            ids,
            [
                ("aws", "AKIAIOSFODNN7EXAMPLE"),
                ("cloudflare-r2", "r2-key-id-0123")
            ]
        );
        drop(lease);
        assert!(
            !config.exists() && !credentials.exists(),
            "gone with its grant"
        );
        assert!(!grant.exists(), "and its folder");
    }

    /// **What was left in a workspace goes, and a link there is never
    /// followed** (#1526 P1 (c); j2's B1 on #1469): the files were written
    /// in `.vilago-aws/` before. A link the turn planted at it is left as it
    /// is, nothing written or removed where it points, and the files are
    /// written in the grant's folder all the same. In a real folder there,
    /// each `.config` and `.credentials` goes -- a link by that name as
    /// itself, never what it points at -- and nothing else, and the folder
    /// stays while anything else is in it.
    #[tokio::test]
    async fn what_was_left_in_a_workspace_goes_and_a_link_there_is_never_followed() {
        let home = scratch(&line!().to_string());
        let mut d = ponto::catalog::find("cloudflare-r2").unwrap().description;
        d.asks.site.as_mut().unwrap().value = Some("0123456789abcdef0123456789abcdef".into());
        d.asks.value.as_mut().unwrap().value = Some("r2-key-id-0123".into());
        linked(&home, std::slice::from_ref(&d));
        let _sent = Fake::on(&home);
        let workspace = crate::state::instance_dir(&home, &key()).join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        // Somewhere the harness must never touch through the link.
        let elsewhere = scratch(&format!("{}-elsewhere", line!()));
        std::fs::write(elsewhere.join("old.config"), "keep me").unwrap();
        std::fs::write(elsewhere.join("config"), "mine").unwrap();
        let names = || {
            let mut n: Vec<_> = std::fs::read_dir(&elsewhere)
                .unwrap()
                .flatten()
                .map(|e| e.file_name())
                .collect();
            n.sort();
            n
        };
        let before = names();
        let at = workspace.join(".vilago-aws");
        std::os::unix::fs::symlink(&elsewhere, &at).unwrap();
        let mut env = owners_env();
        let lease = apply(&home, &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        let config = PathBuf::from(get(&env, "AWS_CONFIG_FILE").expect("written"));
        assert!(config.starts_with(home.join(GRANT_FOLDERS)), "{config:?}");
        assert!(config.is_file());
        drop(lease);
        assert_eq!(names(), before, "nothing written or removed there");
        assert_eq!(
            std::fs::read_to_string(elsewhere.join("old.config")).unwrap(),
            "keep me"
        );
        assert!(at.is_symlink(), "the link left as it is");
        // **A folder left there**: its files go, a link by such a name as
        // itself; anything else stays, and so does the folder.
        std::fs::remove_file(&at).unwrap();
        std::fs::create_dir(&at).unwrap();
        let target = elsewhere.join("target");
        std::fs::write(&target, "untouched").unwrap();
        std::os::unix::fs::symlink(&target, at.join("yuki.j1.planted.config")).unwrap();
        std::fs::write(at.join("yuki.j1.old.config"), "[profile x]").unwrap();
        std::fs::write(at.join("yuki.j1.old.credentials"), "[x]").unwrap();
        std::fs::write(at.join("notes.txt"), "the agent's").unwrap();
        std::fs::create_dir(at.join("kept")).unwrap();
        let mut env = owners_env();
        let lease = apply(&home, &key(), &mut env, &owners_turn(), asker()).expect("a lease");
        assert!(get(&env, "AWS_CONFIG_FILE").is_some());
        let mut left: Vec<_> = std::fs::read_dir(&at)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["kept", "notes.txt"]);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "untouched");
        drop(lease);
        // With nothing else in it, the folder goes too.
        std::fs::remove_dir(at.join("kept")).unwrap();
        std::fs::remove_file(at.join("notes.txt")).unwrap();
        let _lease = apply(&home, &key(), &mut owners_env(), &owners_turn(), asker()).unwrap();
        assert!(!at.exists(), "an empty folder left there goes");
    }
}
