//! **The way out** (Ponto, step 2): a proxy that puts a connection's real
//! secret on a request to that connection's own hosts, and nowhere else.
//! Design: `docs/designs/2026-10-31-ponto.md`; plan: the room's
//! `docs/2026-10-31-ponto-plan.md`.
//!
//! An agent's sandbox holds a placeholder (`GH_TOKEN=vilago-secret:github`)
//! and `HTTPS_PROXY=http://<turn>:<secret>@127.0.0.1:<port>` (step 3). For a
//! `CONNECT` to one of the turn's connection hosts, the proxy ends TLS with a
//! certificate from the install's CA, swaps the placeholder where the
//! connection says it goes (a header, Basic, or a query parameter), and sends
//! the request on to that same host. Every other host is a tunnel the proxy
//! never looks inside, except on a local MCP server's call ([`Call`], step
//! 10a), where every host is decrypted. MEASURED with a prototype on home
//! on 2026-10-30 (`docs/j9-proxy-test-results.md` in the room): curl, git,
//! Python, Node, Go, `gh`, Rust native-tls and uv all work through it.
//!
//! **A process of its own** (D7). The proxy parses untrusted TLS and HTTP
//! from both sides, so it doesn't run in the harness, beside every Delta Chat
//! key and provider key. The harness re-executes its own binary as `vilago
//! proxy` ([`process_main`]), and hands it, over stdin, the install's CA and
//! then only the secrets of turns that are running ([`protocol`]). It reads
//! no file and keeps nothing on disk. It exits when stdin closes, which is
//! also what happens if the harness dies.
//!
//! **What it doesn't do** (as of #1579): it speaks HTTP/1.1 only to a
//! client -- one that prefers HTTP/2 falls back, MEASURED for curl, Go, `gh`
//! and Node -- and on a connection's host it drops a request's `Upgrade`, so
//! a WebSocket or `kubectl exec` there isn't one (to any other host, a
//! tunnel, both pass untouched). Both are step 18's, with kubeconfig, Docker
//! config, git hosts and mTLS. And SSH doesn't go through it: a turn's SSH
//! dials its server itself, which is why no turn behind the network wall
//! gets SSH (#1521 B18).
//!
//! **Prior art:** jdx's `fnox proxy` (MIT), read at `8aea9ed` on 2026-10-31.
//! Its address ranges and its resolve-once rule are used here. Its shape
//! isn't: it reads each request whole, up to 10 MB, and closes the
//! connection after one, and a `git push` to GitHub is a pack of any size
//! over a kept-alive connection. So this is hyper, streaming both ways.

mod aws;
mod ca;
mod destination;
mod held;
mod mask;
mod paste;
pub mod protocol;
mod rules;
mod server;
mod sigv4;
mod store;
mod swap;
#[cfg(test)]
mod tests;

pub use ca::Ca;
/// A secret's forms masked in the harness's own answers (step 8).
pub use mask::mask;
pub use protocol::{
    Allowed, Call, CallMode, Entry, FromProxy, Grant, HeldRequest, HostPort, Init, KeyedRead,
    LogLine, PasteOffer, Pasted, Placement, PrivateHost, Refuses, Rule, Scheme, Secret, SigV4,
    Store, StoreOffer, StorePath, SwapOnly, ToProxy, TokenEndpoint, What,
};
pub use server::Proxy;

/// Bump when the meaning of a paste approval changes. Old cards cannot
/// accept a key and old grants cannot authorize a send.
pub const PASTE_POLICY: u32 = 1;

use anyhow::{bail, ensure, Context as _, Result};
use std::net::{IpAddr, SocketAddr};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncWrite, AsyncWriteExt as _, BufReader};
use tokio::sync::mpsc;
use zeroize::Zeroize as _;

/// **`vilago proxy`**: the proxy as a process of its own, talking
/// [`protocol`] on stdin and stdout. Returns the exit status.
pub fn process_main() -> i32 {
    // **Nothing else running as this user may read its memory**: no
    // `ptrace` attach, no `/proc/<pid>/mem`, and no core file. Its memory is
    // the one place the secrets of running turns are.
    // SAFETY: prctl with these arguments only changes this process's flag.
    unsafe {
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
    }
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("vilago proxy: {e}");
            return 1;
        }
    };
    let result = rt.block_on(serve_stdio(tokio::io::stdin(), tokio::io::stdout()));
    // Tunnels still open don't keep the process up once the harness is gone.
    rt.shutdown_timeout(Duration::from_secs(1));
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("vilago proxy: {e:#}");
            1
        }
    }
}

/// [`protocol`] on any pair of streams: an [`Init`] first, then grants and
/// revokes, until the input ends.
pub async fn serve_stdio<R, W>(input: R, output: W) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = mpsc::unbounded_channel::<FromProxy>();
    let writer = tokio::spawn(async move {
        let mut w = output;
        while let Some(m) = rx.recv().await {
            let Ok(mut l) = serde_json::to_vec(&m) else {
                continue;
            };
            l.push(b'\n');
            if w.write_all(&l).await.is_err() || w.flush().await.is_err() {
                break;
            }
        }
    });
    let mut lines = BufReader::new(input).lines();
    let mut first = lines
        .next_line()
        .await?
        .context("the harness closed the pipe before init")?;
    let parsed = serde_json::from_str::<ToProxy>(&first);
    first.zeroize();
    let started = match parsed {
        Ok(ToProxy::Init(init)) => Proxy::start(init, tx.clone()).await,
        _ => Err(anyhow::anyhow!("the first message must be init")),
    };
    let proxy = match started {
        Ok(p) => p,
        Err(e) => {
            let _ = tx.send(FromProxy::Failed {
                error: format!("{e:#}"),
            });
            drop(tx);
            let _ = tokio::time::timeout(Duration::from_secs(1), writer).await;
            bail!("{e:#}");
        }
    };
    let _ = tx.send(FromProxy::Ready { addr: proxy.addr() });
    while let Some(mut l) = lines.next_line().await? {
        let parsed = serde_json::from_str::<ToProxy>(&l);
        l.zeroize();
        let failed = match parsed {
            Ok(ToProxy::Grant(g)) => proxy.grant(g).err().map(|e| format!("{e:#}")),
            Ok(ToProxy::Revoke { turn }) => {
                proxy.revoke(&turn);
                None
            }
            Ok(ToProxy::Init(_)) => Some("init was already given".into()),
            // **serde's own message can quote the input**, which may be a
            // secret, so only where it went wrong is said.
            Err(e) => Some(format!(
                "not a message the proxy knows ({:?} error at column {})",
                e.classify(),
                e.column()
            )),
        };
        if let Some(error) = failed {
            let _ = tx.send(FromProxy::Failed { error });
        }
    }
    drop(proxy);
    drop(tx);
    let _ = tokio::time::timeout(Duration::from_secs(1), writer).await;
    Ok(())
}

/// **A grant that could put a secret somewhere it shouldn't is refused
/// whole**, by the harness before it sends one ([`Spawned::grant`]) and by
/// the proxy when it gets one. No message names a secret.
pub fn check_grant(g: &Grant) -> Result<()> {
    ensure!(
        !g.turn.is_empty()
            && g.turn.len() <= 128
            && g.turn.bytes().all(|b| b.is_ascii_graphic() && b != b':'),
        "a turn's name is 1 to 128 visible ASCII characters with no `:`"
    );
    ensure!(
        g.secret.expose().len() >= 16,
        "turn {}: its secret is too short",
        g.turn
    );
    let placeholders: Vec<&str> = g.entries.iter().map(|e| e.placeholder.as_str()).collect();
    // **A server's call** (Ponto step 10a): its card was the yes, or there
    // was none, so it carries no yeses; and where else it may go is a host
    // name and a port each.
    if let Some(c) = &g.call {
        ensure!(
            g.allowed.is_empty(),
            "{}: a server's call carries no yeses: its card was the yes",
            g.turn
        );
        ensure!(
            c.reach.len() <= REACH_MAX,
            "{}: a server's call reaches at most {REACH_MAX} other hosts",
            g.turn
        );
        for r in &c.reach {
            ensure!(
                is_host_name(&r.host) && r.port != 0,
                "{}: `{}:{}` isn't a lowercase host name and a port",
                g.turn,
                r.host,
                r.port
            );
        }
    }
    // **A yes names a connection the grant holds, and a request** (step 4b).
    for y in &g.allowed {
        ensure!(
            !y.id.is_empty() && y.id.len() <= 128 && y.id.bytes().all(|b| b.is_ascii_graphic()),
            "a yes's id is 1 to 128 visible ASCII characters"
        );
        ensure!(
            g.entries.iter().any(|e| e.connection == y.connection),
            "a yes for {}, which this grant doesn't hold",
            y.connection
        );
        ensure!(
            !y.method.is_empty()
                && y.method.bytes().all(|b| b.is_ascii_uppercase())
                && y.path.starts_with('/')
                && y.body_sha256.len() == 64
                && y.body_sha256.bytes().all(|b| b.is_ascii_hexdigit()),
            "a yes for {} names no request it could be for",
            y.connection
        );
        // **A yes for a store names a connection whose key may be stored**
        // (#1947 PR 2), is for that request once, and isn't the service's.
        if let Some(from) = &y.store_from {
            ensure!(
                *from != y.connection
                    && g.entries
                        .iter()
                        .any(|e| e.connection == *from && e.storable),
                "a yes for {} stores {from}, which this grant doesn't hold as one that may be \
                 stored, or isn't once",
                y.connection
            );
        }
        // **A yes for a paste** (#1981) names a stand-in, and is never a
        // store's of another connection's key too: one key per request.
        if let Some(name) = &y.paste {
            ensure!(
                paste::name_ok(name) && y.store_from.is_none(),
                "a yes for {} names no paste it could be for",
                y.connection
            );
        }
    }
    // **A pasted key is for one paste's yes** (#1981), and long enough to
    // be masked out of what comes back.
    for p in &g.pasted {
        ensure!(
            g.allowed.iter().any(|y| y.id == p.yes && y.paste.is_some()),
            "a pasted key for {}, which isn't a yes for a paste in this grant",
            p.yes
        );
        ensure!(
            p.value.expose().len() >= mask::SHORTEST && p.value.expose().len() <= paste::VALUE_MAX,
            "a pasted key for {} is under {} characters, or too long",
            p.yes,
            mask::SHORTEST
        );
    }
    for e in &g.entries {
        for s in &e.stores {
            rules::route(&s.route)
                .map_err(|why| anyhow::anyhow!("{}: a store's {why}", e.connection))?;
            ensure!(
                !s.paths.is_empty()
                    && s.paths
                        .iter()
                        .all(|p| !p.path.is_empty() && p.path.split('.').all(|k| !k.is_empty())),
                "{}: a store names where its value is",
                e.connection
            );
        }
    }
    for (i, e) in g.entries.iter().enumerate() {
        let c = &e.connection;
        ensure!(!c.is_empty(), "a connection has no name");
        let ph = e.placeholder.as_str();
        ensure!(
            ph.len() >= 8 && ph.bytes().all(|b| b.is_ascii_graphic()),
            "{c}: a placeholder is at least 8 visible ASCII characters"
        );
        // **One placeholder inside another as a whole token** would let a
        // swap for one rewrite part of the other. A placeholder that only
        // begins another (`vilago-secret:gh`, `vilago-secret:gh-work`) is
        // fine: it's never matched there (`swap`).
        for (j, other) in placeholders.iter().enumerate() {
            ensure!(
                i == j || (ph != *other && !swap::occurs(other.as_bytes(), ph.as_bytes())),
                "{c}: its placeholder is inside another connection's"
            );
        }
        ensure!(!e.secret.expose().is_empty(), "{c}: no secret");
        ensure!(
            placeholders.iter().all(|p| !e.secret.expose().contains(p)),
            "{c}: its secret holds a placeholder"
        );
        // **A SigV4 one is signed again, never swapped** (step 18c): no
        // placement, and a key id that can go in a header.
        match &e.sigv4 {
            None => ensure!(!e.placements.is_empty(), "{c}: no placement for its secret"),
            Some(s) => {
                ensure!(
                    e.placements.is_empty(),
                    "{c}: a SigV4 key is signed with, not placed"
                );
                ensure!(
                    !s.key_id.is_empty()
                        && s.key_id.len() <= 128
                        && s.key_id
                            .bytes()
                            .all(|b| b.is_ascii_graphic() && !b"/,=".contains(&b)),
                    "{c}: its access key id is 1 to 128 visible characters, with no / , or ="
                );
                ensure!(!e.jwt, "{c}: a SigV4 key isn't JWT-shaped");
                // **One entry per key id** (step 18c, profiles): the way out
                // finds the key to sign with by it.
                ensure!(
                    g.entries[..i]
                        .iter()
                        .all(|o| o.sigv4.as_ref().is_none_or(|t| t.key_id != s.key_id)),
                    "{c}: another connection signs with the same access key id"
                );
            }
        }
        // **A JWT-shaped one is three base64url parts** (step 13a2), its
        // header and signature what it's matched by.
        if e.jwt {
            let b64 = |p: &[u8]| {
                !p.is_empty()
                    && p.iter()
                        .all(|&b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            };
            ensure!(
                swap::jwt_ends(ph).is_some_and(|(h, s)| b64(h) && b64(s))
                    && ph.split('.').nth(1).is_some_and(|p| b64(p.as_bytes())),
                "{c}: a JWT-shaped placeholder is three base64url parts"
            );
        }
        ensure!(
            !e.hosts.is_empty() || e.private_host.is_some(),
            "{c}: no host for its secret"
        );
        for h in &e.hosts {
            ensure!(is_host_name(h), "{c}: `{h}` isn't a lowercase host name");
        }
        // **An AWS operation's name is a SigV4 entry's** (step 18c, part
        // 2), in any of its lists.
        for r in e
            .money
            .iter()
            .chain(&e.changes)
            .chain(&e.reads)
            .chain(&e.others_writing)
        {
            if let Some(p) = rules::op_pattern(r) {
                p.map_err(|why| anyhow::anyhow!("{c}: {why}"))?;
                ensure!(
                    e.sigv4.is_some(),
                    "{c}: `{r}` names an AWS operation, and it doesn't sign with SigV4"
                );
            }
        }
        // **A family of them in `changes` would do nothing** (j2's N2 on
        // #1468): there only a whole name beats the reads, and past them
        // everything is a change anyway.
        for r in &e.changes {
            if let Some(Ok(p)) = rules::op_pattern(r) {
                ensure!(
                    p.whole(),
                    "{c}: `{r}` is a family of AWS operations, and in changes only a whole name \
                     does anything: name each"
                );
            }
        }
        // A GraphQL field always asks, is a change (j2's note 3 on #1425),
        // or is others' writing; never a read.
        for (list, is) in [
            (&e.money, "moves money"),
            (&e.changes, "is a change"),
            (&e.others_writing, "is others' writing"),
        ] {
            for r in list.iter().filter(|r| rules::op_pattern(r).is_none()) {
                match rules::graphql_ask(r) {
                    Some(Ok(_)) => ensure!(
                        e.graphql.is_some(),
                        "{c}: `{r}` {is}, and it has no GraphQL path"
                    ),
                    Some(Err(why)) => anyhow::bail!("{c}: {why}"),
                    None => {
                        rules::route(r).map_err(|why| anyhow::anyhow!("{c}: {why}"))?;
                    }
                }
            }
        }
        for r in e.reads.iter().filter(|r| rules::op_pattern(r).is_none()) {
            rules::route(r).map_err(|why| anyhow::anyhow!("{c}: {why}"))?;
        }
        // **A route read by its body's keys** (Ponto 10d): one method that
        // changes, a path, and at least one key, none blank. An AWS
        // operation or a GraphQL field isn't a route.
        for k in &e.reads_with_keys {
            let r = &k.route;
            rules::route(r).map_err(|why| anyhow::anyhow!("{c}: {why}"))?;
            ensure!(
                r.split_once(' ').is_some_and(
                    |(m, _)| m != "*" && rules::bare_kind(m, "/", None) != rules::Kind::Read
                ),
                "{c}: `{r}` is read by its body's keys, so it names one method that sends a body"
            );
            ensure!(
                !k.keys.is_empty() && k.keys.iter().all(|n| !n.trim().is_empty()),
                "{c}: `{r}` is read by its body's keys, and names none"
            );
        }
        if let Some(g) = &e.graphql {
            ensure!(
                g.starts_with('/') && rules::segments(g).is_some(),
                "{c}: its GraphQL path `{g}` isn't a path"
            );
        }
        for p in &e.placements {
            match p {
                // A lowercase token (RFC 9110), and none of step 1's
                // `NOT_A_SECRETS_HEADER`: what step 1 takes, this takes.
                Placement::Header(n) => ensure!(
                    !n.is_empty()
                        && n.len() <= 64
                        && n.bytes().all(|b| b.is_ascii_lowercase()
                            || b.is_ascii_digit()
                            || b"!#$%&'*+-.^_`|~".contains(&b))
                        && !matches!(
                            n.as_str(),
                            "host"
                                | "content-length"
                                | "transfer-encoding"
                                | "connection"
                                | "upgrade"
                                | "te"
                                | "trailer"
                                | "keep-alive"
                                | "expect"
                                | "proxy-authorization"
                                | "proxy-connection"
                        ),
                    "{c}: `{n}` isn't a header its secret can go in"
                ),
                Placement::Query(n) => ensure!(!n.is_empty(), "{c}: an empty query parameter"),
                Placement::Basic => {}
            }
        }
        if let Some(p) = &e.private_host {
            ensure!(
                p.port != 0 && !p.host.is_empty() && p.host == p.host.to_ascii_lowercase(),
                "{c}: its private host needs a lowercase host and a port"
            );
            if let Ok(ip) = p.host.parse::<IpAddr>() {
                ensure!(
                    !destination::never(ip),
                    "{c}: its private host is this machine or the metadata service"
                );
            } else {
                ensure!(is_host_name(&p.host), "{c}: `{}` isn't a host name", p.host);
            }
        }
        // **Swapped on one of its own hosts' routes alone** (#1966): the
        // routes in Ponto's words, at least one, and whose they are said.
        if let Some(o) = &e.swap_only {
            ensure!(
                e.hosts.contains(&o.host),
                "{c}: the host it's swapped on alone, `{}`, isn't one of its hosts",
                o.host
            );
            ensure!(!o.routes.is_empty(), "{c}: it's swapped on no route");
            for r in &o.routes {
                rules::route(r).map_err(|why| anyhow::anyhow!("{c}: {why}"))?;
            }
            ensure!(
                (1..=40).contains(&o.who.len())
                    && o.who.chars().all(|ch| ch.is_alphanumeric() || ch == ' '),
                "{c}: whose sign-in it is is 1 to 40 letters, digits and spaces"
            );
        }
        // **Writes it refuses** (#2078 PR 2): routes in Ponto's words, a
        // GraphQL field only on a GraphQL path and with the ids it's refused
        // for, and words to say, one line.
        if let Some(r) = &e.refuses {
            ensure!(
                !r.routes.is_empty() || !r.graphql.is_empty(),
                "{c}: it refuses nothing"
            );
            for x in &r.routes {
                rules::route(x).map_err(|why| anyhow::anyhow!("{c}: {why}"))?;
            }
            for g in &r.graphql {
                match rules::graphql_ask(g) {
                    Some(Ok(_)) => ensure!(
                        e.graphql.is_some(),
                        "{c}: it refuses `{g}`, and it has no GraphQL path"
                    ),
                    Some(Err(why)) => anyhow::bail!("{c}: {why}"),
                    None => anyhow::bail!(
                        "{c}: `{g}` isn't a GraphQL field, such as GRAPHQL createIssue"
                    ),
                }
            }
            ensure!(
                r.graphql.is_empty() == r.ids.is_empty(),
                "{c}: a GraphQL field it refuses is refused for ids, and ids for a field"
            );
            ensure!(
                r.ids.iter().all(
                    |i| (1..=128).contains(&i.len()) && i.bytes().all(|b| b.is_ascii_graphic())
                ),
                "{c}: an id it refuses for is 1 to 128 visible ASCII characters"
            );
            ensure!(
                (1..=400).contains(&r.why.chars().count()) && !r.why.chars().any(char::is_control),
                "{c}: what its refusal says is 1 to 400 characters on one line"
            );
        }
        // **A token endpoint on one of its own hosts** (step 13a): the
        // proxy answers it there, and nowhere else.
        if let Some(t) = &e.token_endpoint {
            ensure!(
                e.hosts.contains(&t.host),
                "{c}: its token endpoint's host `{}` isn't one of its hosts",
                t.host
            );
            ensure!(
                t.path.starts_with('/')
                    && t.path.len() <= 256
                    && t.path.bytes().all(|b| b.is_ascii_graphic())
                    && !t.path.contains(['?', '#']),
                "{c}: its token endpoint's path isn't a path"
            );
            if let Some(r) = &t.revoke {
                ensure!(
                    r.starts_with('/')
                        && r.len() <= 256
                        && r.bytes().all(|b| b.is_ascii_graphic())
                        && !r.contains(['?', '#'])
                        && r.trim_end_matches('/') != t.path.trim_end_matches('/'),
                    "{c}: its revocation endpoint's path isn't a path of its own"
                );
            }
            let r = t.refresh_placeholder.as_str();
            ensure!(
                (8..=256).contains(&r.len()) && r.bytes().all(|b| b.is_ascii_graphic()),
                "{c}: a refresh placeholder is 8 to 256 visible ASCII characters"
            );
            ensure!(
                r != e.secret.expose() && !placeholders.contains(&r),
                "{c}: its refresh placeholder is its secret or a placeholder"
            );
        }
    }
    Ok(())
}

/// **How many other hosts a server's call may name** (Ponto step 10a):
/// a description lists a few. One meant to reach anywhere says so instead.
const REACH_MAX: usize = 64;

fn is_host_name(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && h.parse::<IpAddr>().is_err()
        && !h.starts_with('.')
        && !h.ends_with('.')
        && !h.contains("..")
        && h.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
}

/// **The harness's side: the proxy started as a child**, and the pipe it's
/// told things over. Step 3 starts one at boot, when configured.
pub struct Spawned {
    child: tokio::process::Child,
    stdin: tokio::sync::Mutex<tokio::process::ChildStdin>,
    addr: SocketAddr,
}

impl Spawned {
    /// Starts `cmd`, which runs [`process_main`] (in the harness, this
    /// binary as `vilago proxy`), gives it `init`, and waits until it's
    /// listening. Log lines and refusals come on the receiver.
    pub async fn start(
        mut cmd: tokio::process::Command,
        init: &Init,
    ) -> Result<(Spawned, mpsc::UnboundedReceiver<FromProxy>)> {
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().context("starting the proxy")?;
        let mut stdin = child.stdin.take().context("the proxy's stdin")?;
        let stdout = child.stdout.take().context("the proxy's stdout")?;
        send(&mut stdin, &ToProxy::Init(init.clone())).await?;
        let mut lines = BufReader::new(stdout).lines();
        let ready = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let Some(l) = lines.next_line().await? else {
                    bail!("the proxy exited before it was listening");
                };
                // Anything that isn't one of ours (a test harness's own
                // lines) is passed over.
                match serde_json::from_str::<FromProxy>(&l) {
                    Ok(FromProxy::Ready { addr }) => return Ok(addr),
                    Ok(FromProxy::Failed { error }) => bail!("the proxy didn't start: {error}"),
                    _ => continue,
                }
            }
        })
        .await
        .context("the proxy wasn't listening after 10 s")??;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok(Some(l)) = lines.next_line().await {
                if let Ok(m) = serde_json::from_str::<FromProxy>(&l) {
                    if tx.send(m).is_err() {
                        break;
                    }
                }
            }
        });
        Ok((
            Spawned {
                child,
                stdin: tokio::sync::Mutex::new(stdin),
                addr: ready,
            },
            rx,
        ))
    }

    /// Where agents' `HTTPS_PROXY` points.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }

    /// What a turn may use, checked here first so a bad grant never reaches
    /// the proxy.
    pub async fn grant(&self, g: &Grant) -> Result<()> {
        check_grant(g)?;
        send(&mut *self.stdin.lock().await, &ToProxy::Grant(g.clone())).await
    }

    pub async fn revoke(&self, turn: &str) -> Result<()> {
        send(
            &mut *self.stdin.lock().await,
            &ToProxy::Revoke {
                turn: turn.to_string(),
            },
        )
        .await
    }
}

async fn send(w: &mut tokio::process::ChildStdin, m: &ToProxy) -> Result<()> {
    let mut l = serde_json::to_vec(m)?;
    l.push(b'\n');
    let sent = w.write_all(&l).await;
    // The line holds secrets; it's wiped whether or not it was sent.
    l.zeroize();
    sent.context("the proxy's pipe is closed")?;
    w.flush().await.context("the proxy's pipe is closed")
}

/// **A request of the harness's own, signed as an AWS tool signs it**
/// (#1935 section 3, step 1): `call_api` on a SigV4 connection, by its key
/// id with `secret`, which is its placeholder and never the key. The way
/// out signs it again with the real key, as it does for `aws` and `rclone`.
/// The headers to add, or `None` ([`sigv4::sign_as_harness`]).
#[allow(clippy::too_many_arguments)]
pub fn sigv4_sign(
    secret: &str,
    key_id: &str,
    region: &str,
    service: &str,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
    amz_date: &str,
) -> Option<Vec<(String, String)>> {
    sigv4::sign_as_harness(
        secret, key_id, region, service, method, url, headers, body, amz_date,
    )
}

/// **The header that asks the way out for a link** (#1935 section 3, step
/// 4): `X-Vilago-Link: share`, with an address presigned with a
/// connection's placeholder ([`sigv4_presign`]).
pub const LINK_HEADER: &str = sigv4::LINK_HEADER;

/// **An address presigned as an AWS tool presigns it** (#1935 section 3,
/// step 4): `call_api`'s link, by its key id with `secret`, which is its
/// placeholder and never the key, lasting `expires` seconds. Sent with
/// [`LINK_HEADER`], the way out answers with it signed with the real key.
/// `None` for an address with no host or one already presigned.
#[allow(clippy::too_many_arguments)]
pub fn sigv4_presign(
    secret: &str,
    key_id: &str,
    region: &str,
    service: &str,
    method: &str,
    url: &str,
    amz_date: &str,
    expires: u64,
) -> Option<String> {
    sigv4::presign(
        secret, key_id, region, service, method, url, amz_date, expires,
    )
}

/// **Whether a SigV4 connection on `hosts` signs for `host`**: one of them,
/// AWS's API endpoints where one is AWS's own domain, or a bucket's name in
/// front of one, as the way out has it ([`sigv4::signs_for`]).
pub fn sigv4_signs_for(hosts: &[String], host: &str) -> bool {
    sigv4::signs_for(hosts, host)
}

/// **The service and region AWS's tools sign a request to `host` for**, if
/// it's one of AWS's API endpoints ([`aws::scope`]).
pub fn aws_scope(host: &str) -> Option<(String, String)> {
    aws::scope(host)
}

/// **Whether `route` matches `method` and `path`** as the way out matches
/// one (step 4): for the harness, which offers "always" only where a route
/// its catalog lists does.
pub fn route_matches(route: &str, method: &str, path: &str) -> bool {
    rules::route_matches(route, method, path)
}

/// **Whether `path` is on GraphQL path `graphql`, as the way out matches
/// one** (#1527 S12): in any case, or with an extension (`/graphql.json`).
/// For the harness's offers, none of which is for the rest of a task
/// there: every mutation goes to it.
pub fn on_graphql_path(graphql: &str, path: &str) -> bool {
    rules::graphql_path(Some(graphql), path) != rules::OnGraphql::No
}

/// **Whether the way out takes `method` `path` for `e` as moving money**
/// (#2027, #2039), as it reads a request, on either view of an escaped `/`:
/// on the entry's `money` list, which asks under every rule and takes only a
/// yes once -- the only change that asks. For the harness's tests of a
/// catalog entry's list.
pub fn moves_money(e: &Entry, method: &str, path: &str) -> bool {
    let k = rules::kind(e, method, path, None, None, None, None);
    rules::as_money(e, k) == rules::Kind::Money
}

/// **Whether the way out takes AWS operation `op` of `service` as moving
/// money for `e`** (#2027), where AWS reads its name.
pub fn operation_moves_money(e: &Entry, service: &str, op: &str) -> bool {
    rules::as_money(e, rules::by_operation(e, service, op)) == rules::Kind::Money
}

/// **Whether the way out takes `method` `path` for `e` as a read**, never
/// held under any rule; with a GraphQL `document`, sent in the body. For
/// the harness's tests of a catalog entry's lists.
pub fn reads(e: &Entry, method: &str, path: &str, document: Option<&str>) -> bool {
    rules::kind(
        e,
        method,
        path,
        None,
        document.map(|_| "application/graphql"),
        document.map(str::as_bytes),
        None,
    ) == rules::Kind::Read
}

/// **Whether the way out takes AWS operation `op` of `service` as a read
/// for `e`**, where AWS reads its name (step 18c, part 2). For the
/// harness's tests of the catalog's AWS entry.
pub fn operation_reads(e: &Entry, service: &str, op: &str) -> bool {
    rules::by_operation(e, service, op) == rules::Kind::Read
}

/// **Whether the way out sends `method` `path` to `host` on `g` unasked,
/// with no connection's key on it** (Yuki's answer on t3844): ruled as the
/// way out rules one, by the strictest entry on its host.
/// For the harness's tests of its own exchanges -- the refresh owner's,
/// a device sign-in's, a revoke's -- which go keyless on grants of their
/// own.
pub fn passes_keyless(g: &Grant, host: &str, method: &str, path: &str) -> bool {
    let on: Vec<&Entry> = g
        .entries
        .iter()
        .filter(|e| sigv4::serves(e, host))
        .collect();
    rules::ruling(&on, &[], |e| {
        rules::kind(e, method, path, None, None, None, None)
    })
    .iter()
    .all(|(v, _)| *v == rules::Verdict::Pass)
}

/// **Whether the way out takes GraphQL `document`, sent to `e`'s GraphQL
/// path, as moving money**, as it reads one: by its mutation fields, or
/// one it can't read where `e` lists money fields. False where `e` has no
/// GraphQL path. For the harness's tests too.
pub fn graphql_moves_money(e: &Entry, document: &str) -> bool {
    e.graphql.as_deref().is_some_and(|path| {
        rules::kind(
            e,
            "POST",
            path,
            None,
            Some("application/graphql"),
            Some(document.as_bytes()),
            None,
        ) == rules::Kind::Money
    })
}
