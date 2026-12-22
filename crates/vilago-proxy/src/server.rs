//! **The proxy itself**: the turn's credentials and the 407, `CONNECT`, the
//! decrypted connection hosts, tunnels for every other host, and plain
//! `http://` URLs.
//!
//! HTTP/1.1 throughout, on hyper, with bodies streamed both ways: a `git
//! push` to a connection host is a pack of any size, so nothing is buffered
//! whole. Upgrades (WebSockets, `kubectl exec`) and HTTP/2 are step 18.

use crate::aws;
use crate::ca::{provider, Ca};
use crate::destination::{self, Reach, Refusal};
use crate::held;
use crate::mask;
use crate::protocol::{
    Allowed, CallMode, Entry, FromProxy, Grant, HeldRequest, Init, LogLine, Rule, Scheme,
    TokenEndpoint, What,
};
use crate::rules::{self, Verdict};
use crate::sigv4;
use crate::swap;
use crate::{paste, store};
use anyhow::{bail, Context as _, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use bytes::Bytes;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt as _, Empty, Full};
use hyper::body::Incoming;
use hyper::client::conn::http1::SendRequest;
use hyper::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT_ENCODING, CONNECTION, CONTENT_ENCODING,
    CONTENT_LENGTH, CONTENT_TYPE, EXPECT, HOST, PROXY_AUTHENTICATE, PROXY_AUTHORIZATION,
};
use hyper::http::uri::{Authority, Uri};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::task::{Context, Poll};
use std::time::Duration;
use subtle::ConstantTimeEq as _;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch, Notify};

type Body = BoxBody<Bytes, hyper::Error>;

/// What tests change: names that resolve to a local test server, and that
/// server's CA. Empty outside tests.
#[derive(Default)]
pub(crate) struct Hooks {
    #[cfg(test)]
    pub(crate) resolve: HashMap<String, SocketAddr>,
    #[cfg(test)]
    pub(crate) roots: Vec<rustls::pki_types::CertificateDer<'static>>,
    #[cfg(test)]
    pub(crate) within: Option<Duration>,
    /// Names that resolve to these addresses, which are then checked as a
    /// real answer is (`destination::keep`).
    #[cfg(test)]
    pub(crate) pretend: HashMap<String, Vec<SocketAddr>>,
}

/// **How long a connection or a handshake may take** (j2's T3), either way:
/// a `CONNECT` to an address that never answers waits this long, not the
/// kernel's SYN retries, and so does a client that never finishes TLS.
const WITHIN: Duration = Duration::from_secs(10);

impl Hooks {
    fn within(&self) -> Duration {
        #[cfg(test)]
        if let Some(d) = self.within {
            return d;
        }
        WITHIN
    }
}

/// `f`, given [`Shared::within`] to finish.
async fn within<T>(
    limit: Duration,
    what: &str,
    f: impl std::future::Future<Output = std::io::Result<T>>,
) -> Result<T> {
    match tokio::time::timeout(limit, f).await {
        Ok(r) => Ok(r?),
        Err(_) => bail!("{what} took longer than {} s", limit.as_secs_f32()),
    }
}

pub(crate) struct Shared {
    ca: Ca,
    paste_sites: std::collections::BTreeMap<String, Vec<crate::Store>>,
    grants: RwLock<HashMap<String, Granted>>,
    out: mpsc::UnboundedSender<FromProxy>,
    upstream_tls: Arc<rustls::ClientConfig>,
    within: Duration,
    /// Where a held change's body over 1 MiB is written ([`Init::spill_dir`]).
    spill_dir: std::path::PathBuf,
    /// **The yeses already spent** (step 4b), by id: each lets one request
    /// through, however often the harness grants it again before it hears.
    spent: std::sync::Mutex<std::collections::HashSet<String>>,
    #[cfg_attr(not(test), allow(dead_code))]
    hooks: Hooks,
}

/// **The proxy, running on this runtime.** [`crate::process_main`] runs one
/// in a process of its own; tests run one in theirs.
pub struct Proxy {
    addr: SocketAddr,
    shared: Arc<Shared>,
    task: tokio::task::JoinHandle<()>,
}

impl Proxy {
    /// Listens, and sends every log line to `out`.
    pub async fn start(init: Init, out: mpsc::UnboundedSender<FromProxy>) -> Result<Proxy> {
        Self::start_with(init, out, Hooks::default()).await
    }

    pub(crate) async fn start_with(
        init: Init,
        out: mpsc::UnboundedSender<FromProxy>,
        hooks: Hooks,
    ) -> Result<Proxy> {
        let ca = Ca::load(&init.ca_cert_pem, &init.ca_key_pem)?;
        let listen = init
            .listen
            .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 0)));
        if !listen.ip().is_loopback() {
            bail!("the proxy listens on loopback only, not {listen}");
        }
        let listener = TcpListener::bind(listen)
            .await
            .with_context(|| format!("listening on {listen}"))?;
        let addr = listener.local_addr()?;
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        #[cfg(test)]
        for r in &hooks.roots {
            roots.add(r.clone())?;
        }
        let mut tls = rustls::ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
        tls.alpn_protocols = vec![b"http/1.1".to_vec()];
        let shared = Arc::new(Shared {
            ca,
            paste_sites: init.paste_sites,
            grants: RwLock::new(HashMap::new()),
            out,
            upstream_tls: Arc::new(tls),
            within: hooks.within(),
            spill_dir: init.spill_dir.unwrap_or_else(std::env::temp_dir),
            spent: Default::default(),
            hooks,
        });
        let task = tokio::spawn(accept_loop(listener, shared.clone()));
        Ok(Proxy { addr, shared, task })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// What a turn may use from now on, replacing what it had.
    ///
    /// **The same grant, changed** -- its connections, its yeses -- keeps
    /// what it opened, ruled by it as it is now. **A new one under the
    /// name**, with another secret, ends whatever an older one opened, as
    /// a revoke does (j2's S1).
    ///
    /// **So does another call's** (j2's F1 on #1484). A server's secret is
    /// the same for its process's life, so the secret alone can't tell its
    /// calls apart: a grant is the same one only while its call is too.
    /// Otherwise an upload begun in a call the person said yes to, with no
    /// revoke before the next call's grant, would go on whole through a
    /// call that only reads. That the harness revokes at each call's end
    /// is its discipline; this is the proxy proving it.
    pub fn grant(&self, mut g: Grant) -> Result<()> {
        crate::check_grant(&g)?;
        let mut grants = self
            .shared
            .grants
            .write()
            .unwrap_or_else(|e| e.into_inner());
        // Lock order is grants, then spent. A regrant can arrive before
        // the harness has consumed Used. Never put a spent key back.
        if !g.pasted.is_empty() {
            let spent = self.shared.spent.lock().unwrap_or_else(|e| e.into_inner());
            g.pasted.retain(|p| !spent.contains(&p.yes));
        }
        match grants.get_mut(&g.turn) {
            Some(held) if same_secret(&held.grant, &g.secret) && held.grant.call == g.call => {
                held.grant = Arc::new(g)
            }
            _ => {
                grants.insert(
                    g.turn.clone(),
                    Granted {
                        grant: Arc::new(g),
                        end: watch::channel(()).0,
                    },
                );
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn holds_paste(&self, id: &str) -> bool {
        self.shared
            .grants
            .read()
            .unwrap()
            .values()
            .any(|g| g.grant.pasted.iter().any(|p| p.yes == id))
    }

    /// **The turn has ended, or the call** (Ponto step 10a): its
    /// credentials stop working, and **what it still has open ends now**
    /// (j2's R1 on #1477). A request on its way is cut, an answer still
    /// coming is cut short, and every connection it opened is closed, each
    /// cut said in a line. Otherwise a `POST` begun in a call somebody said
    /// yes to could go on streaming through later calls that only read,
    /// carrying what they read.
    pub fn revoke(&self, turn: &str) {
        let mut grants = self
            .shared
            .grants
            .write()
            .unwrap_or_else(|e| e.into_inner());
        grants.remove(turn);
    }
}

/// **A grant as the proxy holds it**, with what ends what it carries.
struct Granted {
    grant: Arc<Grant>,
    /// **Dropped with it** (j2's R1 on #1477): everything opened under it
    /// holds an [`Ended`] of this, and ends when it's dropped.
    end: watch::Sender<()>,
}

/// **Whether a grant was taken back**: what it carries waits on this, and
/// ends with it.
#[derive(Clone)]
pub(crate) struct Ended(watch::Receiver<()>);

impl Ended {
    /// Done when the grant is revoked, or another is granted in its place
    /// under a new secret or for another call. Nothing is ever sent on it:
    /// only its end counts.
    async fn wait(mut self) {
        while self.0.changed().await.is_ok() {}
    }

    /// Whether it has ended already.
    fn over(&self) -> bool {
        self.0.has_changed().is_err()
    }
}

fn same_secret(g: &Grant, secret: &crate::protocol::Secret) -> bool {
    bool::from(
        g.secret
            .expose()
            .as_bytes()
            .ct_eq(secret.expose().as_bytes()),
    )
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Shared {
    fn grant(&self, turn: &str) -> Option<Arc<Grant>> {
        self.held(turn).map(|(g, _)| g)
    }

    /// The grant, and what says when it ends.
    fn held(&self, turn: &str) -> Option<(Arc<Grant>, Ended)> {
        let grants = self.grants.read().unwrap_or_else(|e| e.into_inner());
        grants
            .get(turn)
            .map(|h| (h.grant.clone(), Ended(h.end.subscribe())))
    }

    fn log(&self, line: LogLine) {
        let _ = self.out.send(FromProxy::Log(line));
    }

    /// The caller's turn, from `Proxy-Authorization: Basic turn:secret`.
    fn caller(&self, h: &HeaderMap) -> Caller {
        let Some(v) = h.get(PROXY_AUTHORIZATION) else {
            return Caller::Missing;
        };
        let Some((turn, secret)) = basic_pair(v) else {
            return Caller::Wrong(None);
        };
        match self.held(&turn) {
            Some((g, ended))
                if bool::from(g.secret.expose().as_bytes().ct_eq(secret.as_bytes())) =>
            {
                Caller::Known(g, ended)
            }
            Some(_) => Caller::Wrong(Some(turn)),
            None => Caller::Unknown(turn),
        }
    }

    /// [`Shared::caller`], and **a turn's grant a moment behind it** (Ponto
    /// step 3): the harness sends a turn's grant as it builds the turn's
    /// environment, and a fast command can ask before the proxy has read it.
    /// So a name it doesn't know yet is waited for, up to [`GRANT_LAG`].
    async fn caller_waiting(&self, h: &HeaderMap) -> Caller {
        let start = std::time::Instant::now();
        loop {
            let c = self.caller(h);
            if !matches!(c, Caller::Unknown(_)) || start.elapsed() >= GRANT_LAG {
                return c;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn resolve(
        &self,
        host: &str,
        port: u16,
        reach: Reach,
    ) -> std::result::Result<Vec<SocketAddr>, Refusal> {
        #[cfg(test)]
        {
            // A local test server, unchecked.
            if let Some(a) = self.hooks.resolve.get(host) {
                return Ok(vec![*a]);
            }
            if let Some(found) = self.hooks.pretend.get(host) {
                return destination::keep(found.clone(), reach);
            }
        }
        destination::resolve(host, port, reach).await
    }
}

enum Caller {
    Known(Arc<Grant>, Ended),
    Missing,
    /// A turn it knows, by the name given, with the wrong secret; or no
    /// name and secret at all.
    Wrong(Option<String>),
    /// A turn it doesn't know (yet), by the name given.
    Unknown(String),
}

/// **The turn name a refused request gave, as its line may say it**
/// (j2's t3726: base's stale credentials took a night to place): a name
/// `turn_name` could have made -- letters, digits, `.`, `_` and `-`, at most
/// 128 -- or a word saying it wasn't one. Never the secret.
fn presented(name: &str) -> String {
    let fits = !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    if fits {
        format!("`{name}`")
    } else {
        "a name no turn has".to_string()
    }
}

/// How long a turn's grant may lag behind its first request.
const GRANT_LAG: Duration = Duration::from_secs(1);

fn basic_pair(v: &HeaderValue) -> Option<(String, String)> {
    let (scheme, rest) = v.to_str().ok()?.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let raw = String::from_utf8(STANDARD.decode(rest.trim()).ok()?).ok()?;
    let (turn, secret) = raw.split_once(':')?;
    Some((turn.to_string(), secret.to_string()))
}

impl Grant {
    /// **Whether a `CONNECT` to `host:port` is decrypted**: a connection
    /// host on 443, or a private host named for HTTPS. Anything else is a
    /// tunnel, and its placeholders arrive as they left.
    ///
    /// **On a server's call, everything** (Ponto step 10a; j2's B1 on
    /// #1477): the server trusts the install's CA already, and a blind
    /// tunnel would hide its requests from the call's mode, and outlive it.
    pub(crate) fn decrypts(&self, host: &str, port: u16) -> bool {
        self.call.is_some()
            || self
                .entries
                .iter()
                .any(|e| on_host(e, Scheme::Https, host, port))
    }

    /// **Whether a server's call may reach `scheme://host:port`** (Ponto
    /// step 10a): its connections' own hosts, the hosts and ports its call
    /// lists, or any public host where it says so. A turn's grant isn't
    /// bounded here.
    fn reaches(&self, scheme: Scheme, host: &str, port: u16) -> bool {
        let Some(c) = &self.call else {
            return true;
        };
        c.any_host
            || self.entries.iter().any(|e| on_host(e, scheme, host, port))
            || c.reach.iter().any(|r| r.host == host && r.port == port)
    }

    /// **Why what it carries was cut**, in its lines.
    fn cut_words(&self) -> &'static str {
        if self.call.is_some() {
            "cut short: the call it was sent during ended, so its grant was taken back and what \
             it still had open was closed"
        } else {
            "cut short: the turn it was sent from ended, so its grant was taken back and what it \
             still had open was closed"
        }
    }

    /// **Where `host:port` may be reached** (D5): at private addresses only
    /// when a connection names it as its person's own, the one way to reach
    /// one, and at public addresses otherwise.
    fn reach(&self, host: &str, port: u16) -> Reach {
        let named = self.entries.iter().any(|e| {
            e.private_host
                .as_ref()
                .is_some_and(|p| p.host == host && p.port == port)
        });
        if named {
            Reach::PrivateOnly
        } else {
            Reach::Public
        }
    }

    fn entries_for(&self, scheme: Scheme, host: &str, port: u16) -> Vec<&Entry> {
        self.entries
            .iter()
            .filter(|e| on_host(e, scheme, host, port))
            .collect()
    }
}

/// Whether `e`'s secret may go on a request to `scheme://host:port`.
/// **Never over plain HTTP, except to a private host named for it** (D5).
fn on_host(e: &Entry, scheme: Scheme, host: &str, port: u16) -> bool {
    let named = e
        .private_host
        .as_ref()
        .is_some_and(|p| p.scheme == scheme && p.host == host && p.port == port);
    named || (scheme == Scheme::Https && port == 443 && sigv4::serves(e, host))
}

async fn accept_loop(listener: TcpListener, shared: Arc<Shared>) {
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(_) => {
                // EMFILE and the like persist: wait rather than spin.
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                continue;
            }
        };
        if !peer.ip().is_loopback() {
            continue;
        }
        let shared = shared.clone();
        tokio::spawn(async move {
            let kill = Arc::new(Notify::new());
            let k = kill.clone();
            let svc = service_fn(move |req| outer(shared.clone(), k.clone(), req));
            let serving = hyper::server::conn::http1::Builder::new()
                .preserve_header_case(true)
                .title_case_headers(true)
                .serve_connection(TokioIo::new(stream), svc)
                .with_upgrades();
            // **Closed when a plain request on it was cut** (j2's R1 on
            // #1477; [`plain`]). An answer already coming fails by itself,
            // and hyper closes the connection then.
            tokio::select! {
                _ = serving => {}
                _ = kill.notified() => {}
            }
        });
    }
}

/// A request to the proxy itself: `CONNECT host:port`, or a full `http://`
/// URL.
async fn outer(
    shared: Arc<Shared>,
    kill: Arc<Notify>,
    req: Request<Incoming>,
) -> Result<Response<Body>, Infallible> {
    let (grant, ended) = match shared.caller_waiting(req.headers()).await {
        Caller::Known(g, ended) => (g, ended),
        // **A challenge, not a refusal** (MEASURED): git sends the proxy's
        // credentials only after a 407, on the same connection.
        Caller::Missing => return Ok(challenge(false)),
        c @ (Caller::Wrong(_) | Caller::Unknown(_)) => {
            let (host, port) = target(req.uri());
            let mut l = line(None, What::Refused, &host, port);
            l.method = Some(req.method().to_string());
            l.status = Some(407);
            l.reason = Some(match c {
                Caller::Unknown(name) => format!(
                    "wrong proxy credentials: {}, a turn it doesn't know (one that ended, \
                     or was never granted)",
                    presented(&name)
                ),
                Caller::Wrong(Some(name)) => format!(
                    "wrong proxy credentials: {}, with a secret that isn't its",
                    presented(&name)
                ),
                _ => "wrong proxy credentials: no turn's name and secret".into(),
            });
            shared.log(l);
            return Ok(challenge(true));
        }
    };
    if req.method() == Method::CONNECT {
        return Ok(connect(shared, grant, ended, req).await);
    }
    if req.uri().scheme_str() == Some("http") && req.uri().authority().is_some() {
        return Ok(plain(shared, grant, ended, kill, req).await);
    }
    Ok(text(
        StatusCode::BAD_REQUEST,
        "this proxy takes CONNECT host:port, or a full http:// URL",
    ))
}

async fn connect(
    shared: Arc<Shared>,
    grant: Arc<Grant>,
    ended: Ended,
    mut req: Request<Incoming>,
) -> Response<Body> {
    let Some(auth) = req.uri().authority().cloned() else {
        return text(StatusCode::BAD_REQUEST, "CONNECT needs host:port");
    };
    let Some(port) = auth.port_u16() else {
        return text(StatusCode::BAD_REQUEST, "CONNECT needs host:port");
    };
    let host = bare_host(auth.host());
    let turn = grant.turn.clone();
    if !grant.reaches(Scheme::Https, &host, port) {
        let why = UNREACHED;
        let mut l = line(Some(&turn), What::Refused, &host, port);
        l.method = Some("CONNECT".into());
        l.status = Some(403);
        l.reason = Some(why.into());
        shared.log(l);
        return text(StatusCode::FORBIDDEN, why);
    }
    let decrypt = grant.decrypts(&host, port);
    let addrs = match shared.resolve(&host, port, grant.reach(&host, port)).await {
        Ok(a) => a,
        Err(r) => {
            let why = r.words();
            let mut l = line(Some(&turn), What::Refused, &host, port);
            l.method = Some("CONNECT".into());
            l.status = Some(403);
            l.reason = Some(why.clone());
            shared.log(l);
            return text(StatusCode::FORBIDDEN, &why);
        }
    };
    let on_upgrade = hyper::upgrade::on(&mut req);
    if decrypt {
        let t = Arc::new(Tunnel {
            shared,
            turn,
            secret: grant.secret.clone(),
            cut: grant.cut_words(),
            host,
            port,
            addrs,
            upstream: tokio::sync::Mutex::new(None),
            requests: AtomicUsize::new(0),
            ended: ended.clone(),
        });
        tokio::spawn(async move {
            let serving = async {
                if let Ok(up) = on_upgrade.await {
                    decrypted(t.clone(), TokioIo::new(up)).await;
                }
            };
            // **Closed when its grant is taken back** (j2's R1 on #1477):
            // its requests with it, each still in flight said cut as it's
            // dropped ([`Flying`]), and its server's side as the tunnel
            // goes.
            tokio::select! {
                _ = ended.wait() => {}
                _ = serving => {}
            }
        });
        return Response::new(empty());
    }
    // **Not a connection host: the bytes pass through untouched**, and the
    // log has the host alone.
    let connecting = TcpStream::connect(&addrs[..]);
    let mut upstream = match within(shared.within, "connecting", connecting).await {
        Ok(s) => s,
        Err(e) => {
            return text(
                StatusCode::BAD_GATEWAY,
                &format!("could not reach {host}:{port}: {e:#}"),
            )
        }
    };
    shared.log(line(Some(&turn), What::Tunnel, &host, port));
    tokio::spawn(async move {
        let passing = async {
            if let Ok(up) = on_upgrade.await {
                let mut client = TokioIo::new(up);
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            }
        };
        // Closed with its grant too: only the host is known, so no line.
        tokio::select! {
            _ = passing => {}
            _ = ended.wait() => {}
        }
    });
    Response::new(empty())
}

/// **Why a server's call can't reach a host** (Ponto step 10a).
pub(crate) const UNREACHED: &str =
    "not one of the hosts this server may reach: its connection's own, and \
                         the ones its description lists";

/// One decrypted `CONNECT`: the client's TLS ends here, with a leaf from the
/// install's CA, and its requests go on to the same host, and only that host.
struct Tunnel {
    shared: Arc<Shared>,
    turn: String,
    /// **The secret the `CONNECT` came with** (j2's S1). A request goes on
    /// only while the turn's grant still has it, so a later turn granted
    /// under the same name never inherits this tunnel.
    secret: crate::protocol::Secret,
    /// What its lines say when its grant is taken back ([`Grant::cut_words`]).
    cut: &'static str,
    host: String,
    port: u16,
    /// Resolved and checked at `CONNECT`; never looked up again.
    addrs: Vec<SocketAddr>,
    upstream: tokio::sync::Mutex<Option<SendRequest<Body>>>,
    requests: AtomicUsize,
    /// **When its grant ends**, which ends it (j2's R1 on #1477).
    ended: Ended,
}

async fn decrypted(t: Arc<Tunnel>, io: TokioIo<hyper::upgrade::Upgraded>) {
    let cfg = match t.shared.ca.server_config(&t.host) {
        Ok(c) => c,
        Err(e) => {
            let mut l = line(Some(&t.turn), What::Refused, &t.host, t.port);
            l.reason = Some(format!("could not make a certificate for this host: {e:#}"));
            t.shared.log(l);
            return;
        }
    };
    let accepting = tokio_rustls::TlsAcceptor::from(cfg).accept(io);
    let mut slow = false;
    let served = match tokio::time::timeout(t.shared.within, accepting).await {
        Err(_) => {
            slow = true;
            false
        }
        Ok(Err(_)) => false,
        Ok(Ok(tls)) => {
            let tt = t.clone();
            let svc = service_fn(move |req| inner(tt.clone(), req));
            hyper::server::conn::http1::Builder::new()
                .preserve_header_case(true)
                .title_case_headers(true)
                .serve_connection(TokioIo::new(tls), svc)
                .await
                .is_ok()
        }
    };
    // **A client that closes before its first request** most likely doesn't
    // trust the install's CA (MEASURED: curl and git finish the handshake,
    // check the certificate, then close). Rust tools on webpki-roots do this
    // (design, "What the measurement settled"); the log says so.
    if t.requests.load(Ordering::Relaxed) == 0 {
        let mut l = line(Some(&t.turn), What::Refused, &t.host, t.port);
        l.reason = Some(if slow {
            format!(
                "the client didn't finish TLS within {} s",
                t.shared.within.as_secs_f32()
            )
        } else if served {
            "the client closed TLS before any request: it may not trust the install's CA".into()
        } else {
            "the TLS handshake failed: the client may not trust the install's CA".into()
        });
        t.shared.log(l);
    }
}

async fn inner(t: Arc<Tunnel>, req: Request<Incoming>) -> Result<Response<Body>, Infallible> {
    t.requests.fetch_add(1, Ordering::Relaxed);
    let method = req.method().to_string();
    let path = req.uri().path().to_string();
    // **The grant as it is now, and still this tunnel's turn's**: matched
    // by the secret the `CONNECT` came with, not the name, which a later
    // turn could be granted under (j2's S1). A turn that ended can't use a
    // tunnel it opened while it ran.
    let grant = match t.shared.grant(&t.turn) {
        Some(g)
            if bool::from(
                g.secret
                    .expose()
                    .as_bytes()
                    .ct_eq(t.secret.expose().as_bytes()),
            ) =>
        {
            g
        }
        // **No path kept**: the grant that says what to hide in it is gone.
        _ => {
            return Ok(t.refuse(
                &method,
                None,
                StatusCode::FORBIDDEN,
                "this turn has ended, so its connections can't be used",
            ))
        }
    };
    let shown = kept_path(&path, &grant);
    // **The `CONNECT` host decides everything after** (D6): a request for
    // another host on this tunnel is refused, never sent on.
    if !host_matches(&req, &t.host, t.port, 443) {
        return Ok(t.refuse(
            &method,
            Some(&shown),
            StatusCode::FORBIDDEN,
            "the request's Host isn't the host this tunnel was opened to",
        ));
    }
    if req.method() == Method::CONNECT {
        return Ok(t.refuse(
            &method,
            Some(&shown),
            StatusCode::BAD_REQUEST,
            "CONNECT inside a tunnel",
        ));
    }
    let (mut parts, body) = req.into_parts();
    // **As the tool sent them**, which a SigV4 signature is checked against.
    let sent = parts.headers.clone();
    hop_by_hop(&mut parts.headers);
    parts.headers.remove(EXPECT);
    let entries = grant.entries_for(Scheme::Https, &t.host, t.port);
    // **A connection's token endpoint is the proxy's to answer** (step
    // 13a): never sent on, whatever the turn put in it.
    if let Some((e, te, revoke)) = token_endpoint(&entries, &t.host, &path) {
        let a = Asked {
            turn: &t.turn,
            host: &t.host,
            port: t.port,
            method: &method,
            path: &path,
            shown_path: &shown,
            query: None,
            content_type: None,
            readable: false,
            overridden: None,
            named: None,
            in_headers: false,
            swapped: Default::default(),
            length: None,
            paste_headers: None,
            pasted: Default::default(),
        };
        if revoke {
            return Ok(revoke_answer(&t.shared, &a, e));
        }
        return Ok(token_answer(&t.shared, &a, e, te, body).await);
    }
    // **An entry swapped on its routes alone** (#1966): off them, its
    // placeholder is refused, and on its token endpoint's host anything else
    // is.
    let entries = match on_its_routes(
        entries,
        &t.host,
        &method,
        &path,
        &shown,
        &parts.headers,
        &parts.uri,
    ) {
        Ok(e) => e,
        Err(why) => return Ok(t.refuse(&method, Some(&shown), StatusCode::FORBIDDEN, &why)),
    };
    // **A paste stand-in goes in a JSON body** (#1981): one in the path,
    // the query or a header of a request to a connection's host is refused,
    // saying where it goes.
    if !entries.is_empty() && paste_outside_body(&path, parts.uri.query(), &parts.headers) {
        return Ok(t.refuse(&method, Some(&shown), StatusCode::FORBIDDEN, PASTE_WHERE));
    }
    // **A link asked for** (#1935 section 3, step 4): answered here, ruled
    // as the request it's for, and nothing sent.
    let authority = if t.port == 443 {
        t.host.clone()
    } else {
        format!("{}:{}", t.host, t.port)
    };
    match sigv4::link(&t.host, &authority, &parts.uri, &sent, &entries, &amz_now()) {
        Ok(None) => {}
        Err(why) => return Ok(t.refuse(&method, Some(&shown), StatusCode::FORBIDDEN, &why)),
        Ok(Some(link)) => {
            let e = entries
                .iter()
                .find(|e| e.connection == link.connection)
                .expect("its entry made it");
            if let Some(why) = link_ruled(&grant, e, &link.method, &path, parts.uri.query()) {
                return Ok(t.refuse(&link.method, Some(&shown), StatusCode::FORBIDDEN, &why));
            }
            return Ok(linked(&t.shared, &t.turn, &t.host, t.port, &shown, &link));
        }
    }
    // As the agent sent it, a key handed in shown as its placeholder (8d).
    let query = parts.uri.query().map(|q| hidden(q, &entries));
    let content_type = content_type_of(&parts.headers);
    let overridden = overridden_of(&parts.headers);
    // **What it says it is, at one of AWS's endpoints** (step 18c, part 2),
    // as it came.
    let facts = aws_facts(&t.host, &sent, &path, parts.uri.query(), &entries);
    let (body, read) = match read_first(&sent, &entries, facts.as_ref(), body).await {
        Ok(b) => b,
        Err(why) => return Ok(t.refuse(&method, Some(&shown), StatusCode::FORBIDDEN, &why)),
    };
    let named = facts.as_ref().map(|f| f.named(read.as_deref()));
    let mut used = swap::apply(&mut parts.headers, &mut parts.uri, &entries);
    // **Masked on the way back** (step 8): the answer to a request a secret
    // went on, uncompressed so it can be read.
    let masker = masker_for(&grant, &entries, &used, &parts.headers);
    if masker.is_some() {
        parts.headers.remove(ACCEPT_ENCODING);
    }
    // **Signed again with the real key** (step 18c), once every header the
    // way out takes off is off: over its body's hash, where it says none.
    let signed = match sigv4::resign(
        &method,
        &parts.uri,
        &sent,
        &mut parts.headers,
        &entries,
        read.as_deref(),
    ) {
        Ok(s) => s,
        Err(why) => return Ok(t.refuse(&method, Some(&shown), StatusCode::FORBIDDEN, &why)),
    };
    if let Some(s) = &signed {
        used.push(s.connection.clone());
    }
    let head = parts.method == Method::HEAD;
    origin_form(&mut parts.uri);
    let asked = Asked {
        turn: &t.turn,
        host: &t.host,
        port: t.port,
        method: &method,
        path: &path,
        shown_path: &shown,
        query: query.as_deref(),
        content_type: content_type.as_deref(),
        readable: readable_of(&parts.headers),
        overridden: overridden.as_deref(),
        named: named.as_ref(),
        in_headers: headers_carry(&grant, &parts.headers),
        swapped: Default::default(),
        length: length_of(&parts.headers),
        paste_headers: Some(&sent),
        pasted: Default::default(),
    };
    let (ruled, body, read) =
        rules_first(&t.shared, &grant, &asked, &used, &entries, body, read).await;
    if let Some(r) = ruled {
        return Ok(stopped(&t.shared, &asked, &r, used.is_empty()));
    }
    let pasted = asked.pasted.get().is_some();
    set_length(&mut parts.headers, read.as_deref());
    let swapped = asked.swapped.load(std::sync::atomic::Ordering::Relaxed);
    let others = reads_others(&entries, &asked, read.as_deref());
    let body = rechunked(body, signed);
    // **In flight from here until its answer is done** (j2's R1 on #1477).
    let mut flying = Flying::new(
        &t.shared,
        &t.ended,
        cut_line(&t.turn, &t.host, t.port, &method, &shown, &used, t.cut),
    );
    match t.send(Request::from_parts(parts, body)).await {
        Ok(resp) => {
            flying.answered(resp.status().as_u16());
            // **The AWS operation it named** (#1935 section 3, step 3).
            let operation = asked.operation();
            let mut l = line(Some(&t.turn), What::Request, &t.host, t.port);
            l.method = Some(method);
            l.path = Some(shown);
            l.operation = operation;
            l.status = Some(resp.status().as_u16());
            l.connections = used;
            l.read_others = others && shows_writing(resp.status());
            t.shared.log(l);
            Ok(kept(
                if pasted {
                    paste_receipt(resp.status())
                } else {
                    masked_after(cleaned(resp), masker, head, swapped)
                },
                flying,
            ))
        }
        Err(_) if pasted => Ok(paste_receipt(StatusCode::BAD_GATEWAY)),
        Err(e) => Ok(t.refuse(
            &method,
            Some(&shown),
            StatusCode::BAD_GATEWAY,
            &format!("{}:{} didn't answer: {e:#}", t.host, t.port),
        )),
    }
}

impl Tunnel {
    /// A refusal's line, with its path as kept ([`kept_path`]).
    fn refuse(
        &self,
        method: &str,
        path: Option<&str>,
        status: StatusCode,
        why: &str,
    ) -> Response<Body> {
        let mut l = line(Some(&self.turn), What::Refused, &self.host, self.port);
        l.method = Some(method.to_string());
        l.path = path.map(str::to_string);
        l.status = Some(status.as_u16());
        l.reason = Some(why.to_string());
        self.shared.log(l);
        text(status, why)
    }

    /// One upstream connection per tunnel, kept alive, and opened again if
    /// the server closed it between requests.
    async fn send(&self, mut req: Request<Body>) -> Result<Response<Incoming>> {
        let mut slot = self.upstream.lock().await;
        for _ in 0..2 {
            let fresh = match slot.as_ref() {
                Some(s) if !s.is_closed() => false,
                _ => {
                    *slot = Some(self.open().await?);
                    true
                }
            };
            let sender = slot.as_mut().expect("just set");
            if sender.ready().await.is_err() {
                *slot = None;
                if fresh {
                    bail!("the connection closed at once");
                }
                continue;
            }
            match sender.try_send_request(req).await {
                Ok(resp) => return Ok(resp),
                Err(mut e) => {
                    *slot = None;
                    match e.take_message() {
                        // Never sent, on a connection the server had
                        // closed while idle: once more on a new one.
                        Some(back) if !fresh => req = back,
                        _ => return Err(e.into_error().into()),
                    }
                }
            }
        }
        bail!("the connection kept closing")
    }

    async fn open(&self) -> Result<SendRequest<Body>> {
        let limit = self.shared.within;
        let tcp = within(limit, "connecting", TcpStream::connect(&self.addrs[..])).await?;
        let name = ServerName::try_from(self.host.clone())?;
        let tls =
            tokio_rustls::TlsConnector::from(self.shared.upstream_tls.clone()).connect(name, tcp);
        let tls = within(limit, "the server's TLS handshake", tls).await?;
        let (sender, conn) = hyper::client::conn::http1::Builder::new()
            .preserve_header_case(true)
            .title_case_headers(true)
            .handshake(TokioIo::new(tls))
            .await?;
        // **Closed with its tunnel**, and so with its grant (j2's R1 on
        // #1477): dropping the tunnel drops its sender and whatever it was
        // sending or getting, which ends this (MEASURED in `tests::call`).
        tokio::spawn(async move {
            let _ = conn.await;
        });
        Ok(sender)
    }
}

/// **A plain `http://` URL** arrives whole. It is forwarded, and **never
/// swapped, except to a private host a connection names for HTTP** (D5).
async fn plain(
    shared: Arc<Shared>,
    grant: Arc<Grant>,
    ended: Ended,
    kill: Arc<Notify>,
    req: Request<Incoming>,
) -> Response<Body> {
    let turn = grant.turn.clone();
    let method = req.method().to_string();
    let path = req.uri().path().to_string();
    let shown = kept_path(&path, &grant);
    let Some(auth) = req.uri().authority().cloned() else {
        return text(StatusCode::BAD_REQUEST, "a full http:// URL is needed");
    };
    let host = bare_host(auth.host());
    let port = auth.port_u16().unwrap_or(80);
    let refuse = |status: StatusCode, why: &str| {
        let mut l = line(Some(&turn), What::Refused, &host, port);
        l.method = Some(method.clone());
        l.path = Some(shown.clone());
        l.status = Some(status.as_u16());
        l.reason = Some(why.to_string());
        shared.log(l);
        text(status, why)
    };
    if auth.as_str().contains('@') || !host_matches(&req, &host, port, 80) {
        return refuse(
            StatusCode::FORBIDDEN,
            "the request's Host isn't the host in its URL",
        );
    }
    if !grant.reaches(Scheme::Http, &host, port) {
        return refuse(StatusCode::FORBIDDEN, UNREACHED);
    }
    let addrs = match shared.resolve(&host, port, grant.reach(&host, port)).await {
        Ok(a) => a,
        Err(r) => return refuse(StatusCode::FORBIDDEN, &r.words()),
    };
    let (mut parts, body) = req.into_parts();
    let sent = parts.headers.clone();
    hop_by_hop(&mut parts.headers);
    parts.headers.remove(EXPECT);
    let entries = grant.entries_for(Scheme::Http, &host, port);
    // **A paste stand-in goes in a JSON body** (#1981), as over https.
    if !entries.is_empty() && paste_outside_body(&path, parts.uri.query(), &parts.headers) {
        return refuse(StatusCode::FORBIDDEN, PASTE_WHERE);
    }
    // **A link is to an https:// address only** (#1935 section 3, step
    // 4): one over plain HTTP would carry its signature in the clear.
    if sent.contains_key(sigv4::LINK_HEADER) {
        return refuse(
            StatusCode::FORBIDDEN,
            "a link is made for an https:// address only",
        );
    }
    // As the agent sent it, a key handed in shown as its placeholder (8d).
    let query = parts.uri.query().map(|q| hidden(q, &entries));
    let content_type = content_type_of(&parts.headers);
    let overridden = overridden_of(&parts.headers);
    // Read first where signing it again needs its hash (step 18c, part 2):
    // no AWS endpoint is plain HTTP.
    let (body, read) = match read_first(&sent, &entries, None, body).await {
        Ok(b) => b,
        Err(why) => return refuse(StatusCode::FORBIDDEN, &why),
    };
    let mut used = swap::apply(&mut parts.headers, &mut parts.uri, &entries);
    // **Masked on the way back** (step 8): the answer to a request a secret
    // went on, uncompressed so it can be read.
    let masker = masker_for(&grant, &entries, &used, &parts.headers);
    if masker.is_some() {
        parts.headers.remove(ACCEPT_ENCODING);
    }
    // **Signed again with the real key** (step 18c): a private host's own
    // storage, such as MinIO over plain HTTP.
    let signed = match sigv4::resign(
        &method,
        &parts.uri,
        &sent,
        &mut parts.headers,
        &entries,
        read.as_deref(),
    ) {
        Ok(s) => s,
        Err(why) => return refuse(StatusCode::FORBIDDEN, &why),
    };
    if let Some(s) = &signed {
        used.push(s.connection.clone());
    }
    let head = parts.method == Method::HEAD;
    origin_form(&mut parts.uri);
    let asked = Asked {
        turn: &turn,
        host: &host,
        port,
        method: &method,
        path: &path,
        shown_path: &shown,
        query: query.as_deref(),
        content_type: content_type.as_deref(),
        readable: readable_of(&parts.headers),
        overridden: overridden.as_deref(),
        named: None,
        in_headers: headers_carry(&grant, &parts.headers),
        swapped: Default::default(),
        length: length_of(&parts.headers),
        paste_headers: None,
        pasted: Default::default(),
    };
    let (ruled, body, read) =
        rules_first(&shared, &grant, &asked, &used, &entries, body, read).await;
    if let Some(r) = ruled {
        return stopped(&shared, &asked, &r, used.is_empty());
    }
    let pasted = asked.pasted.get().is_some();
    set_length(&mut parts.headers, read.as_deref());
    let swapped = asked.swapped.load(std::sync::atomic::Ordering::Relaxed);
    let others = reads_others(&entries, &asked, read.as_deref());
    let req = Request::from_parts(parts, rechunked(body, signed));
    // **In flight from here until its answer is done** (j2's R1 on #1477):
    // its grant's end closes its server's side, below, and so fails it or
    // its answer. Then the client's connection is closed, and it's said cut.
    let mut flying = Flying::new(
        &shared,
        &ended,
        cut_line(
            &turn,
            &host,
            port,
            &method,
            &shown,
            &used,
            grant.cut_words(),
        ),
    );
    let sent = async {
        let tcp = within(shared.within, "connecting", TcpStream::connect(&addrs[..])).await?;
        let (mut sender, conn) = hyper::client::conn::http1::Builder::new()
            .preserve_header_case(true)
            .title_case_headers(true)
            .handshake(TokioIo::new(tcp))
            .await?;
        let ended = ended.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = conn => {}
                _ = ended.wait() => {}
            }
        });
        anyhow::Ok(sender.send_request(req).await?)
    }
    .await;
    match sent {
        Ok(resp) => {
            flying.answered(resp.status().as_u16());
            let mut l = line(Some(&turn), What::Request, &host, port);
            l.method = Some(method.clone());
            l.path = Some(shown.clone());
            l.status = Some(resp.status().as_u16());
            l.connections = used;
            l.read_others = others && shows_writing(resp.status());
            shared.log(l);
            kept(
                if pasted {
                    paste_receipt(resp.status())
                } else {
                    masked_after(cleaned(resp), masker, head, swapped)
                },
                flying,
            )
        }
        // **Cut, not failed**: no answer, and the connection is closed
        // ([`accept_loop`]), which drops this, and its line says so.
        Err(_) if ended.over() => {
            kill.notify_one();
            std::future::pending().await
        }
        Err(_) if pasted => paste_receipt(StatusCode::BAD_GATEWAY),
        Err(e) => {
            drop(flying);
            refuse(
                StatusCode::BAD_GATEWAY,
                &format!("{host}:{port} didn't answer: {e:#}"),
            )
        }
    }
}

/// **One request in flight**, from when it's sent until hyper drops its
/// answer, done or not (j2's R1 on #1477). **Dropped after its grant
/// ended, it says it was cut**: its grant's end closes its tunnel, or its
/// server's side, and so fails it or its answer, and drops this.
struct Flying {
    /// Its line, should it be cut ([`cut_line`]).
    cut: Option<LogLine>,
    shared: Arc<Shared>,
    ended: Ended,
}

impl Flying {
    fn new(shared: &Arc<Shared>, ended: &Ended, cut: LogLine) -> Flying {
        Flying {
            cut: Some(cut),
            shared: shared.clone(),
            ended: ended.clone(),
        }
    }

    /// Its answer's status, for the line that says it was cut short.
    fn answered(&mut self, status: u16) {
        if let Some(l) = &mut self.cut {
            l.status = Some(status);
        }
    }
}

impl Drop for Flying {
    fn drop(&mut self) {
        if let Some(l) = self.cut.take().filter(|_| self.ended.over()) {
            self.shared.log(l);
        }
    }
}

/// **The line for a request cut when its grant was taken back.**
fn cut_line(
    turn: &str,
    host: &str,
    port: u16,
    method: &str,
    shown: &str,
    used: &[String],
    why: &str,
) -> LogLine {
    let mut l = line(Some(turn), What::Refused, host, port);
    l.method = Some(method.to_string());
    l.path = Some(shown.to_string());
    l.connections = used.to_vec();
    l.reason = Some(why.to_string());
    l
}

/// **An answer held open as its request's** ([`Flying`]): until hyper
/// drops its body, done or not, its grant's end says it was cut.
fn kept(resp: Response<Body>, flying: Flying) -> Response<Body> {
    resp.map(|body| {
        Kept {
            body,
            _flying: flying,
        }
        .boxed()
    })
}

struct Kept {
    body: Body,
    _flying: Flying,
}

impl hyper::body::Body for Kept {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Bytes>, hyper::Error>>> {
        Pin::new(&mut self.get_mut().body).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.body.size_hint()
    }
}

/// How much of a request body the proxy reads to rule on it: a GraphQL
/// request, where a `mutation` is a change, or a held change, whose body's
/// hash a yes for it names.
const BODY_READ: usize = 1024 * 1024;

/// **The request, as the rules see it**: as the agent sent it, before any
/// swap, so nothing here is ever a secret.
struct Asked<'a> {
    turn: &'a str,
    host: &'a str,
    port: u16,
    method: &'a str,
    /// Its path as it came: what the rules route by.
    path: &'a str,
    /// **Its path as it's kept** ([`kept_path`]): in its line, so its card,
    /// and what a yes for it names.
    shown_path: &'a str,
    query: Option<&'a str>,
    content_type: Option<&'a str>,
    /// **Its body can be read for a route read by its keys** (Ponto 10d):
    /// it isn't sent encoded, and it has one `Content-Type` at most
    /// ([`readable_of`]). Otherwise it isn't read for one, and it's what its
    /// method says.
    readable: bool,
    /// Its method-override headers' values, if any (deploy's N1 on #1364).
    overridden: Option<&'a str>,
    /// **The AWS operation it names**, at one of AWS's endpoints (step 18c,
    /// part 2): to a SigV4 connection, what rules it where AWS reads it.
    named: Option<&'a aws::Named>,
    /// **A header carries a storable connection's placeholder** (#1947 PR 2):
    /// then the request is not a store.
    in_headers: bool,
    /// **A real key was put in this request's body** (#1947 PR 2), set where
    /// it is: its answer is then never passed on unmasked.
    swapped: std::sync::atomic::AtomicBool,
    /// **Its body's length, as its `Content-Length` says** (#1981): a JSON
    /// body up to [`BODY_READ`] is read to look for a paste stand-in; one
    /// whose length isn't said, or that's longer, passes unread.
    length: Option<u64>,
    /// A paste only goes over HTTPS. Bind the approval to the headers
    /// as the client sent them, before any credentials are added.
    paste_headers: Option<&'a HeaderMap>,
    pasted: std::sync::OnceLock<()>,
}

impl Asked<'_> {
    /// **The operation a held request names, and a yes for it**: only where
    /// AWS reads one ([`aws::Named::shown`]).
    fn operation(&self) -> Option<String> {
        self.named.and_then(aws::Named::shown)
    }
}

/// **What a request to one of AWS's endpoints says it is** (step 18c, part
/// 2), where a SigV4 connection serves its host.
fn aws_facts(
    host: &str,
    sent: &HeaderMap,
    path: &str,
    query: Option<&str>,
    entries: &[&Entry],
) -> Option<aws::Facts> {
    entries
        .iter()
        .any(|e| e.sigv4.is_some())
        .then(|| aws::facts(host, sent, path, query))
        .flatten()
}

/// **The body, read before anything else where it must be** (step 18c,
/// part 2): to sign a request again over its hash
/// ([`sigv4::hashes_body`]), or to see which operation a form names where
/// AWS reads one. Up to [`sigv4::BODY_MAX`]; one bigger is refused, saying
/// why. Otherwise it's left to [`rules_first`].
async fn read_first(
    sent: &HeaderMap,
    entries: &[&Entry],
    facts: Option<&aws::Facts>,
    body: Incoming,
) -> Result<(Option<Incoming>, Option<Bytes>), String> {
    if !(sigv4::hashes_body(sent, entries) || facts.is_some_and(aws::Facts::needs_body)) {
        return Ok((Some(body), None));
    }
    match http_body_util::Limited::new(body, sigv4::BODY_MAX)
        .collect()
        .await
    {
        Ok(c) => Ok((None, Some(c.to_bytes()))),
        Err(_) => Err(format!(
            "not sent: its body is over {} MiB, or didn't arrive whole, and the way out reads \
             it to sign it again or to see which AWS operation it names. Put something that \
             big in S3 and name it instead",
            sigv4::BODY_MAX >> 20
        )),
    }
}

/// **The rules, before anything is sent** (Ponto step 4): for each entry
/// whose secret went on this request, what it is to that entry and what the
/// entry's rule does with it. The first that doesn't pass, or none, and the
/// body to send.
///
/// **A request with no connection's secret on it** is ruled by the
/// strictest entry on its host ([`rules::ruling`]; Yuki's answer on t3844):
/// a token a read handed back is still that connection.
///
/// A body is read, up to [`BODY_READ`], where an entry's GraphQL path needs
/// it, and **for a change that would be held** (step 4b): a yes the person
/// gave for exactly this request -- its method, host, path, query and body
/// -- lets it through, once, and the harness is told it's spent.
#[allow(clippy::too_many_arguments)]
async fn rules_first(
    shared: &Shared,
    grant: &Grant,
    a: &Asked<'_>,
    used: &[String],
    entries: &[&Entry],
    body: Option<Incoming>,
    read: Option<Bytes>,
) -> (Option<Ruled>, Body, Option<Bytes>) {
    let send = |read: Option<Bytes>, body: Option<Incoming>| match read {
        Some(b) => Full::new(b).map_err(|n| match n {}).boxed(),
        None => body.expect("unread").boxed(),
    };
    let keyless = used.is_empty();
    let ruling: Vec<&Entry> = entries
        .iter()
        .copied()
        .filter(|e| keyless || used.contains(&e.connection))
        .collect();
    if ruling.is_empty() {
        // **A server's call rules every host it reaches** (Ponto step 10a):
        // where no connection serves it, by its method alone.
        let reads_only = grant
            .call
            .as_ref()
            .is_some_and(|c| c.mode == CallMode::Reads);
        if reads_only && rules::bare_kind(a.method, a.path, a.overridden) != rules::Kind::Read {
            return (Some(Ruled::NotOnThisCall(None)), empty(), None);
        }
        return (None, send(read.clone(), body), read);
    }
    // **On its GraphQL path as the rules match it** (#1527 S12): its body is
    // read there, `graphql.json` too, so a mutation is ruled by its fields.
    let on_graphql =
        |e: &&Entry| rules::graphql_path(e.graphql.as_deref(), a.path) != rules::OnGraphql::No;
    let mut body = body;
    let mut read = read;
    if a.method == "POST" && read.is_none() && ruling.iter().any(on_graphql) {
        match read_whole(body.take().expect("unread")).await {
            Some(b) => read = Some(b),
            None => {
                let c = ruling.iter().find(|e| on_graphql(e)).expect("one");
                return (Some(Ruled::Unread(c.connection.clone())), empty(), None);
            }
        }
    }
    // **A read only by its body's keys** (Ponto 10d): its body is read for
    // it only where it's sent as JSON and can be, so one sent encoded or
    // under two types is never read as one. One that doesn't arrive whole
    // within the bound is refused, as a GraphQL one is: it's been read.
    let keyed = |e: &&Entry| rules::keyed_route(e, a.method, a.path);
    if read.is_none() && a.readable && rules::json_typed(a.content_type) && ruling.iter().any(keyed)
    {
        match read_whole(body.take().expect("unread")).await {
            Some(b) => read = Some(b),
            None => {
                let c = ruling.iter().find(|e| keyed(e)).expect("one");
                return (Some(Ruled::BodyUnread(c.connection.clone())), empty(), None);
            }
        }
    }
    // **A store's body is read** (#1947 PR 2), sent as JSON, to see what it
    // stores. One that doesn't arrive whole within the bound is refused.
    let storing = |e: &&Entry| store::on_a_store(e, a.method, a.path);
    if read.is_none()
        && a.readable
        && rules::json_typed(a.content_type)
        && ruling.iter().any(storing)
    {
        match read_whole(body.take().expect("unread")).await {
            Some(b) => read = Some(b),
            None => {
                let c = ruling.iter().find(|e| storing(e)).expect("one");
                return (Some(Ruled::BodyUnread(c.connection.clone())), empty(), None);
            }
        }
    }
    // **A paste stand-in, looked for** (#1981): in a JSON body up to the
    // bound, read whole where its length is said. One longer, or whose
    // length isn't said, or that isn't JSON, passes unread, as it does
    // without this: a stand-in that goes as text leaks nothing.
    let json_body = a.readable && rules::json_typed(a.content_type);
    if read.is_none() && json_body && a.length.is_some_and(|n| n <= BODY_READ as u64) {
        match read_whole(body.take().expect("unread")).await {
            Some(b) => read = Some(b),
            // Shorter than it said: nothing whole to send on either.
            None => {
                return (
                    Some(Ruled::BodyUnread(ruling[0].connection.clone())),
                    empty(),
                    None,
                )
            }
        }
    }
    let pasting: Option<paste::Found> = match read.as_deref().filter(|_| json_body) {
        None => None,
        Some(b) => match paste::look(b) {
            paste::Look::None => None,
            paste::Look::Bad(why) => {
                return (
                    Some(Ruled::Paste(ruling[0].connection.clone(), why.to_string())),
                    empty(),
                    None,
                )
            }
            paste::Look::Found(f) => match paste_refused(grant, a, used, &ruling, b) {
                Some(r) => return (Some(r), empty(), None),
                None => Some(f),
            },
        },
    };
    // **The connection a paste is stored through** (#1981): the one whose
    // key went on it.
    let paste_to: Option<&str> = pasting.as_ref().and_then(|_| {
        ruling
            .iter()
            .find(|e| used.contains(&e.connection))
            .map(|e| e.connection.as_str())
    });
    // **A write its connection refuses, and where it goes instead** (#2078
    // PR 2): before any rule, a server's call's too, so no card asks about
    // what isn't sent anyway.
    let refusing = ruling.iter().find(|e| {
        rules::refuses(
            e,
            a.method,
            a.path,
            a.content_type,
            read.as_deref(),
            a.overridden,
        )
    });
    if let Some(e) = refusing {
        let why = e
            .refuses
            .as_ref()
            .map(|r| r.why.clone())
            .unwrap_or_default();
        return (
            Some(Ruled::Elsewhere(e.connection.clone(), why)),
            empty(),
            None,
        );
    }
    let kind_of = |e: &Entry| {
        let k = rules::kind(
            e,
            a.method,
            a.path,
            a.query,
            a.content_type,
            read.as_deref(),
            a.overridden,
        );
        // **By the AWS operation it names** (step 18c, part 2). Money, by
        // its list, is held under every rule; a read-only connection and a
        // server's call refuse it (#2027, #2039).
        rules::as_money(e, rules::with_operation(e, k, a.named))
    };
    // **A server's call is ruled by its mode, and nothing is held** (Ponto
    // step 10a): a hold would hold up the call. Every entry on its host has
    // its say, keyed or not, and the first that stops it does.
    if let Some(call) = &grant.call {
        let ruled = ruling
            .iter()
            .find_map(|e| on_the_call(call.mode, e, kind_of(e)));
        return match ruled {
            Some(r) => (Some(r), empty(), None),
            None => (None, send(read.clone(), body), read),
        };
    }
    let mut verdicts: Vec<(Verdict, &str)> = rules::ruling(&ruling, used, kind_of)
        .into_iter()
        .map(|(v, e)| (v, e.connection.as_str()))
        .collect();
    // **A key stored in another service** (#1947 PR 2): where the request
    // carries another connection's placeholder in the value its service
    // keeps as a secret. **It goes with no card** (#2039, D11), the real key
    // in that value alone, as any change; one that moves money is held as
    // money is, and its yes once is that store's.
    let stored: Option<store::Detected> = if keyless {
        None
    } else {
        ruling
            .iter()
            .filter(|e| used.contains(&e.connection))
            .find_map(|e| {
                store::detect(
                    grant,
                    e,
                    a.method,
                    a.path,
                    a.query,
                    a.content_type,
                    a.in_headers,
                    read.as_deref()?,
                )
            })
    };
    // **A store and a paste in one request** (j2's MUST 1 on #2154): one
    // key per request, however the placeholder was written.
    if stored.is_some() && pasting.is_some() {
        let c = stored
            .as_ref()
            .map_or("", |d| d.service.as_str())
            .to_string();
        return (Some(Ruled::Paste(c, ONE_KEY.to_string())), empty(), None);
    }
    // **A key stored elsewhere keeps its own connection's rule** (j2's 3 on
    // #2054): stored in a service whose changes go freely, it would reach,
    // from outside the way out, what its own connection can't. A read-only
    // connection's isn't stored at all; one with money routes, or a money
    // service's, is held once as money, for that store.
    if let Some(d) = &stored {
        let source = grant
            .entries
            .iter()
            .find(|e| e.connection == d.offer.source);
        if source.is_some_and(|s| s.rule == Rule::ReadOnly) {
            return (
                Some(Ruled::KeyOfReadOnly(
                    d.offer.source.clone(),
                    d.service.clone(),
                )),
                empty(),
                None,
            );
        }
        if source.is_some_and(|s| s.all_money || !s.money.is_empty()) {
            if let Some(v) = verdicts.iter_mut().find(|(_, c)| *c == d.service) {
                if v.0 == Verdict::Pass {
                    v.0 = Verdict::Hold(rules::Kind::Money);
                }
            }
        }
    }
    // **A paste is held under every rule** (#1981): only the person has
    // the key. Where its connection holds the request as money already, one
    // card asks for both, and says so (j2's nit on #2154).
    let mut paste_money = false;
    if let Some(c) = paste_to {
        if let Some(v) = verdicts.iter_mut().find(|(_, x)| *x == c) {
            match v.0 {
                Verdict::Pass => v.0 = Verdict::Hold(rules::Kind::Change),
                Verdict::Hold(_) => paste_money = true,
                Verdict::ReadOnly => {}
            }
        }
    }
    // Check before finding or spending any prior yes. The exact same
    // decision is used for the card and when the agent retries.
    let offer = match (&pasting, paste_to) {
        (Some(f), Some(c)) => {
            let service = ruling
                .iter()
                .find(|e| e.connection == c)
                .expect("paste connection");
            match paste_offer(
                shared,
                service,
                a,
                read.as_deref().expect("JSON"),
                f,
                paste_money,
            ) {
                Ok(offer) => Some(offer),
                Err(why) => return (Some(Ruled::Paste(c.to_owned(), why.into())), empty(), None),
            }
        }
        (Some(_), None) => {
            return (
                Some(Ruled::Paste(
                    ruling[0].connection.clone(),
                    PASTE_WHERE.into(),
                )),
                empty(),
                None,
            )
        }
        _ => None,
    };
    // A refusal before a hold: there's no yes to ask for.
    verdicts.sort_by_key(|(v, _)| match v {
        Verdict::ReadOnly => 0,
        Verdict::Hold(_) => 1,
        Verdict::Pass => 2,
    });
    let first = verdicts.first().copied();
    match first {
        Some((Verdict::ReadOnly, c)) => (Some(Ruled::ReadOnly(c.to_string())), empty(), None),
        Some((Verdict::Hold(_), c)) => {
            // A yes names a method, and this one might do another.
            if a.overridden.is_some() {
                return (Some(Ruled::Overridden(c.to_string())), empty(), None);
            }
            // **A yes nobody here can give** (deploy's note on #1368): refused,
            // not held, so no card goes to a person who can't answer for it.
            let nobody = verdicts.iter().find(|(v, c)| {
                matches!(v, Verdict::Hold(_))
                    && ruling.iter().any(|e| e.connection == *c && e.nobody_to_ask)
            });
            if let Some((_, c)) = nobody {
                return (Some(Ruled::NobodyToAsk(c.to_string())), empty(), None);
            }
            // **One yes per request** (deploy's N1 on #1368): a request two
            // connections both hold would need a card for each, and is
            // refused, saying so.
            let holding: Vec<String> = verdicts
                .iter()
                .filter(|(v, _)| matches!(v, Verdict::Hold(_)))
                .map(|(_, c)| c.to_string())
                .collect();
            if holding.len() > 1 {
                return (Some(Ruled::Several(holding)), empty(), None);
            }
            // **Read whole, as its yes names it** (#1970): in memory up to
            // 1 MiB, past that in a file of the proxy's own, which is what's
            // sent if a yes lets it through. Never more than one body over
            // 1 MiB in memory: none is.
            let mut spilled: Option<held::FileBody> = None;
            let mut big: Option<(String, u64, Option<u64>)> = None;
            if read.is_none() {
                match held::read(
                    body.take().expect("unread"),
                    &shared.spill_dir,
                    a.content_type,
                )
                .await
                {
                    Ok(w) if w.in_memory() => read = Some(w.head),
                    Ok(mut w) => {
                        let spill = w.spill.take().expect("spilled");
                        match held::FileBody::open(spill, w.len).await {
                            Ok(f) => spilled = Some(f),
                            Err(_) => {
                                return (Some(Ruled::TooBig(c.to_string(), None)), empty(), None)
                            }
                        }
                        big = Some((w.sha256, w.len, w.files));
                        // What the rules and a `git push`'s ref updates read.
                        read = Some(w.head);
                    }
                    Err(held::Unread::TooBig(n)) => {
                        return (Some(Ruled::TooBig(c.to_string(), Some(n))), empty(), None)
                    }
                    Err(held::Unread::Broken) => {
                        return (Some(Ruled::TooBig(c.to_string(), None)), empty(), None)
                    }
                }
            }
            let bytes = read.clone().expect("read");
            let (sha, start, body_len, files) = match &big {
                // **A body too big to show**: named by the hash of all of
                // it, shown by its size and files, never its start. A `git
                // push` is still named by its ref updates, at its start.
                Some((sha, len, files)) if git_push(a, &bytes).is_none() => {
                    (sha.clone(), String::new(), Some(*len), *files)
                }
                _ => {
                    let (sha, start, body_len) = named(a, &bytes);
                    let files = held::count_files(a.content_type, &bytes);
                    (sha, start, body_len, files)
                }
            };
            let sha = match &offer {
                Some(p) => paste_digest(a, &bytes, p),
                None => sha,
            };
            // The rules read no more than the first 1 MiB of a big one.
            if big.is_some() {
                read = None;
            }
            let held: Vec<&str> = verdicts
                .iter()
                .filter_map(|(v, c)| matches!(v, Verdict::Hold(_)).then_some(*c))
                .collect();
            // **Each held connection needs its own yes**, for exactly this.
            let yeses: Option<Vec<&Allowed>> = held
                .iter()
                .map(|c| {
                    let from = stored
                        .as_ref()
                        .filter(|d| d.service == *c)
                        .map(|d| d.offer.source.as_str());
                    let pasted = pasting
                        .as_ref()
                        .filter(|_| paste_to == Some(*c))
                        .map(|f| f.name.as_str());
                    shared.unspent(grant, c, a, &sha, keyless, from, pasted)
                })
                .collect();
            match yeses {
                Some(yeses) if store_yes_ok(&stored, &yeses) && shared.spend(&yeses) => {
                    // Each yes is once, and said spent.
                    for y in &yeses {
                        let _ = shared.out.send(FromProxy::Used {
                            turn: a.turn.to_string(),
                            id: y.id.clone(),
                        });
                    }
                    // A store is read in memory before `held::read`, so a
                    // spilled body (whose `read` is None) is never one.
                    let read = with_stored_key(grant, a, &stored, read);
                    let read = with_pasted_key(grant, a, &pasting, &yeses, read);
                    match spilled {
                        Some(f) => (None, f.boxed(), None),
                        None => (None, send(read.clone(), body), read),
                    }
                }
                _ => {
                    let c = held[0];
                    let request = HeldRequest {
                        query: a.query.map(str::to_string),
                        content_type: a.content_type.map(str::to_string),
                        body_sha256: sha,
                        body_start: hidden(&start, entries),
                        body_len,
                        files,
                        store: stored
                            .as_ref()
                            .filter(|d| d.service == c)
                            .map(|d| d.offer.clone()),
                        keyless,
                        operation: a.operation(),
                        paste: offer.filter(|_| paste_to == Some(c)),
                    };
                    (Some(Ruled::Held(c.to_string(), request)), empty(), None)
                }
            }
        }
        // **A store goes with its key** (#2039, D11): the real one, in its
        // value alone.
        _ => {
            let read = with_stored_key(grant, a, &stored, read);
            (None, send(read.clone(), body), read)
        }
    }
}

/// **The body with the real key in the place a store keeps it** (#1947 PR
/// 2): where `stored` found one, the source connection's key in that value
/// alone, and the request said swapped; otherwise `read` as it was.
fn with_stored_key(
    grant: &Grant,
    a: &Asked<'_>,
    stored: &Option<store::Detected>,
    read: Option<Bytes>,
) -> Option<Bytes> {
    match (stored, read.as_deref()) {
        (Some(d), Some(b)) => grant
            .entries
            .iter()
            .find(|e| e.connection == d.offer.source)
            .and_then(|e| store::swap(b, d, e.secret.expose()))
            .map(|n| {
                a.swapped.store(true, std::sync::atomic::Ordering::Relaxed);
                Bytes::from(n)
            })
            .or(read),
        _ => read,
    }
}

/// **The body with the pasted key at every place of its stand-in**
/// (#1981): the key pasted for the paste's yes among `yeses`, and the
/// request marked as pasted, so only a local receipt is returned. Otherwise
/// `read` as it was: a yes with no key for it isn't found ([`Shared::unspent`]).
fn with_pasted_key(
    grant: &Grant,
    a: &Asked<'_>,
    pasting: &Option<paste::Found>,
    yeses: &[&Allowed],
    read: Option<Bytes>,
) -> Option<Bytes> {
    let (Some(f), Some(b)) = (pasting, read.as_deref()) else {
        return read;
    };
    let value = yeses
        .iter()
        .filter(|y| y.paste.as_deref() == Some(f.name.as_str()))
        .find_map(|y| grant.pasted.iter().find(|p| p.yes == y.id));
    let Some(body) = value.and_then(|v| paste::swap(b, f, v.value.expose())) else {
        return read;
    };
    let _ = a.pasted.set(());
    Some(Bytes::from(body))
}

/// Where a paste stand-in goes, as an agent is told.
const PASTE_WHERE: &str = "a paste stand-in, `vilago-paste:<NAME>`, goes only as a value in the \
                           JSON body of a POST, PUT or PATCH, never in the path, the query or a \
                           header";

/// **Whether a stand-in is in the path, the query or a header** (#1981):
/// the path and query as a server reads them, percent-decoded.
fn paste_outside_body(path: &str, query: Option<&str>, headers: &HeaderMap) -> bool {
    paste::in_text(store::unescaped(path).as_bytes())
        || query.is_some_and(|q| paste::in_text(store::unescaped(q).as_bytes()))
        || headers.values().any(|v| paste::in_text(v.as_bytes()))
}

/// **Why a request with a paste stand-in in its body isn't held, or
/// `None`** (#1981): only a `POST`, `PUT` or `PATCH` with one connection's
/// own sign-in on it, which a person can be asked about, may ask for a key.
fn paste_refused(
    grant: &Grant,
    a: &Asked<'_>,
    used: &[String],
    ruling: &[&Entry],
    body: &[u8],
) -> Option<Ruled> {
    let c = ruling[0].connection.clone();
    let no = |why: &str| Some(Ruled::Paste(c.clone(), why.to_string()));
    if !matches!(a.method, "POST" | "PUT" | "PATCH") || a.overridden.is_some() {
        return no(PASTE_WHERE);
    }
    if used.is_empty() {
        return no(
            "it carries no connection's sign-in, so it can't be stored through one. Send it as \
             your tools send that service's calls, with its connection's placeholder",
        );
    }
    if grant.call.is_some() {
        return no("nothing is held during a server's call, so nobody can be asked to paste it");
    }
    // **One key per request**: no placeholder of any connection in the
    // body, as it's sent or as JSON decodes it (j2's MUST 1 on #2154): an
    // escaped one is what a store reads.
    if grant.entries.iter().any(|e| {
        body.windows(e.placeholder.len())
            .any(|w| w == e.placeholder.as_bytes())
            || paste::carries(body, &e.placeholder)
    }) {
        return no(ONE_KEY);
    }
    let through = ruling.iter().find(|e| used.contains(&e.connection))?;
    // **Not through an AWS connection** (j2's SHOULD 2 on #2154): the way
    // out signs it again over its body before the key would go in, so AWS
    // would refuse it, with the yes spent and the key forgotten. Any
    // connection whose key went on it, not only the one it's stored through.
    if let Some(aws) = ruling
        .iter()
        .find(|e| used.contains(&e.connection) && e.sigv4.is_some())
    {
        return Some(Ruled::Paste(
            aws.connection.clone(),
            "a key can't be pasted through an AWS connection yet: the way out signs the \
             request again over its body before the key would go in"
                .to_string(),
        ));
    }
    if through.nobody_to_ask {
        return Some(Ruled::Paste(
            through.connection.clone(),
            format!(
                "{} isn't your person's, so they can't be asked to paste it",
                through.connection
            ),
        ));
    }
    if through.rule == Rule::ReadOnly {
        return Some(Ruled::ReadOnly(through.connection.clone()));
    }
    None
}

/// Why a paste beside a connection's placeholder is refused.
const ONE_KEY: &str = "it carries a connection's placeholder too, and a request stores one key";

/// Only a genuinely unlisted service gets the fallback. Host, port
/// and grant are checked independently of the connection's nickname.
fn paste_offer(
    shared: &Shared,
    service: &Entry,
    a: &Asked<'_>,
    body: &[u8],
    f: &paste::Found,
    money: bool,
) -> Result<crate::PasteOffer, &'static str> {
    let headers = a
        .paste_headers
        .ok_or("a pasted key needs an HTTPS connection")?;
    let places = f.shown();
    let host = a.host.trim_end_matches('.').to_ascii_lowercase();
    let stores = shared.paste_sites.get(&host);
    if a.port != 443
        || a.path != a.shown_path
        || a.path.contains("//")
        || a.host.len() + a.path.len() > 512
        || a.query.is_some_and(|q| q.len() > 300)
        || a.path.contains('%')
        || rules::segments(a.path).is_none()
        || places.iter().any(|p| p.len() > 200)
        || [
            "x-original-url",
            "x-rewrite-url",
            "x-forwarded-host",
            "x-forwarded-uri",
            "x-original-uri",
            "x-forwarded-path",
            "forwarded",
        ]
        .iter()
        .any(|h| headers.contains_key(*h))
        || (stores.is_some() && a.query.is_some())
    {
        return Err("the destination of a pasted key must be unambiguous and fit on the card");
    }
    let listed = stores
        .map(|s| store::paste_fields(s, service, a.method, a.path, body, f))
        .transpose()?;
    Ok(crate::PasteOffer {
        name: f.name.clone(),
        places,
        listed: listed.is_some(),
        names: listed.as_ref().map(|l| l.0.clone()).unwrap_or_default(),
        target: listed.and_then(|l| l.1),
        money,
    })
}

/// The saved digest contains neither a pasted value nor a hash of one.
/// Include all client headers (including duplicates in order), so a new
/// routing header or changed target needs a new card. Header names are
/// sorted because distinct fields may arrive in a different order.
fn paste_digest(a: &Asked<'_>, body: &[u8], offer: &crate::PasteOffer) -> String {
    use ring::digest::{Context, SHA256};
    let headers = a.paste_headers.expect("checked HTTPS");
    let mut names: Vec<_> = headers.keys().map(|h| h.as_str()).collect();
    names.sort_unstable();
    let mut digest = Context::new(&SHA256);
    digest.update(b"vilago paste\0");
    digest.update(&crate::PASTE_POLICY.to_be_bytes());
    digest.update(&serde_json::to_vec(offer).expect("serializable offer"));
    for name in names {
        for value in headers.get_all(name) {
            digest.update(name.as_bytes());
            digest.update(b":");
            digest.update(value.as_bytes());
            digest.update(b"\n");
        }
    }
    digest.update(b"\n");
    digest.update(body);
    hex(digest.finish().as_ref())
}

/// No provider bytes, headers or reason phrases from a paste, even on
/// error or redirect. An uncertain send has already spent the approval.
fn paste_receipt(status: StatusCode) -> Response<Body> {
    let (code, message) = if status.is_success() {
        (
            StatusCode::OK,
            "the service accepted the request with the pasted key",
        )
    } else if status.is_client_error() {
        (
            StatusCode::BAD_REQUEST,
            "the service rejected the request with the pasted key",
        )
    } else {
        (
            StatusCode::BAD_GATEWAY,
            "the pasted key may have been sent. Check the service before trying again",
        )
    };
    let mut response = text(code, message);
    response.headers_mut().remove("x-vilago-proxy");
    response
}

/// **A body's length, as its `Content-Length` says**, if it says one.
fn length_of(h: &HeaderMap) -> Option<u64> {
    h.get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok())
}

/// **What a server's call does with a request that is `k` to `e`** (Ponto
/// step 10a): what proves "no change goes out during a call nobody
/// approved". A call that ran without asking only reads, and is told so
/// whatever the change, since there was no yes (j2's N1 on #1484). One the
/// person said yes to changes too, except what always asks, which its card
/// didn't name; and a read-only connection's rule still holds.
fn on_the_call(mode: CallMode, e: &Entry, k: rules::Kind) -> Option<Ruled> {
    let c = || Some(e.connection.clone());
    match (k, mode) {
        (rules::Kind::Read, _) => None,
        (rules::Kind::Change | rules::Kind::Money, CallMode::Reads) => {
            Some(Ruled::NotOnThisCall(c()))
        }
        (rules::Kind::Money, CallMode::Changes) => Some(Ruled::NotOnItsCard(e.connection.clone())),
        (rules::Kind::Change | rules::Kind::Money, _) if e.rule == Rule::ReadOnly => {
            Some(Ruled::ReadOnly(e.connection.clone()))
        }
        // **A money yes's call** (j2's 7 on #2054): its card was for money.
        (rules::Kind::Change, CallMode::Changes | CallMode::Money)
        | (rules::Kind::Money, CallMode::Money) => None,
    }
}

/// **Why a link for `method` and `path` through `e` isn't made**, or `None`
/// (#1935 section 3, step 4): ruled as that request would be, by the
/// connection's rule and the call's. A read-only connection, or a call
/// that only reads, gets links to download; a connection's refusal list
/// refuses one too. **A route that moves money gets none**, under any rule
/// and any yes: a yes is for one call, and a link is any number of them,
/// by anyone holding it, until it ends.
fn link_ruled(
    grant: &Grant,
    e: &Entry,
    method: &str,
    path: &str,
    query: Option<&str>,
) -> Option<String> {
    if rules::refuses(e, method, path, None, None, None) {
        return Some(
            e.refuses
                .as_ref()
                .map(|r| r.why.clone())
                .unwrap_or_default(),
        );
    }
    let c = &e.connection;
    let k = rules::as_money(e, rules::kind(e, method, path, query, None, None, None));
    if k == rules::Kind::Money {
        return Some(format!(
            "{method} {path} moves money, which {c} asks your person about each time, and a link \
             could do it any number of times: no link is made for it"
        ));
    }
    let reads_only = e.rule == Rule::ReadOnly
        || grant
            .call
            .as_ref()
            .is_some_and(|call| call.mode == CallMode::Reads);
    (k != rules::Kind::Read && reads_only).then(|| {
        format!("{c} only reads here, so its links are to download: presign a GET, not a {method}")
    })
}

/// **A link, answered here** (#1935 section 3, step 4): its line says what
/// it's for and how long, under its connection, and never the link.
fn linked(
    shared: &Shared,
    turn: &str,
    host: &str,
    port: u16,
    shown: &str,
    link: &sigv4::Link,
) -> Response<Body> {
    let mut l = line(Some(turn), What::Linked, host, port);
    l.method = Some(link.method.clone());
    l.path = Some(shown.to_string());
    l.operation = Some(link.said());
    l.status = Some(StatusCode::OK.as_u16());
    l.connections = vec![link.connection.clone()];
    shared.log(l);
    let mut r = Response::new(
        Full::new(Bytes::from(format!("{}\n", link.url)))
            .map_err(|n| match n {})
            .boxed(),
    );
    let h = r.headers_mut();
    h.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    h.insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static("no-store"),
    );
    // **The way out's own answer**, not the service's.
    h.insert(
        HeaderName::from_static("x-vilago-proxy"),
        HeaderValue::from_static("link"),
    );
    r
}

/// **Now, as SigV4 says a time**: `20261203T101500Z`.
fn amz_now() -> String {
    let t = time::OffsetDateTime::now_utc();
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    )
}

/// **`body`, its chunks signed again where its signature said they're
/// signed** (step 18c, [`sigv4::Rechunked`]); otherwise as it is.
fn rechunked(body: Body, signed: Option<sigv4::Signed>) -> Body {
    match signed.and_then(|s| s.chunks) {
        Some(c) => sigv4::Rechunked::new(body, c).boxed(),
        None => body,
    }
}

/// **The entry whose token endpoint `host` and `path` are** (step 13a):
/// its path with or without a last `/`. Or its revocation endpoint's
/// (#1966), which the last part says.
fn token_endpoint<'e>(
    entries: &[&'e Entry],
    host: &str,
    path: &str,
) -> Option<(&'e Entry, &'e TokenEndpoint, bool)> {
    let same = |a: &str| a.trim_end_matches('/') == path.trim_end_matches('/');
    entries.iter().find_map(|e| {
        let t = e.token_endpoint.as_ref().filter(|t| t.host == host)?;
        if same(&t.path) {
            Some((*e, t, false))
        } else {
            t.revoke
                .as_deref()
                .filter(|r| same(r))
                .map(|_| (*e, t, true))
        }
    })
}

/// **What an entry swapped on its routes alone leaves of `entries`**
/// (#1966, [`Entry::swap_only`]). On its host, one of its routes keeps it;
/// off them, a request carrying its placeholder is refused, and one that
/// doesn't is the entry's no more. On any other of its hosts -- its token
/// endpoint's, answered before this -- whatever comes is refused.
fn on_its_routes<'e>(
    entries: Vec<&'e Entry>,
    host: &str,
    method: &str,
    path: &str,
    shown: &str,
    headers: &HeaderMap,
    uri: &Uri,
) -> Result<Vec<&'e Entry>, String> {
    let mut kept = Vec::with_capacity(entries.len());
    for e in entries {
        let Some(only) = &e.swap_only else {
            kept.push(e);
            continue;
        };
        if only.host != host {
            return Err(format!(
                "`{shown}` on {host} isn't one {} uses: there, only its renewal and its sign-out \
                 are, and the way out answers those itself",
                only.who
            ));
        }
        if only
            .routes
            .iter()
            .any(|r| rules::route_matches(r, method, path))
        {
            kept.push(e);
        } else if swap::placed(headers, uri, e) {
            return Err(format!(
                "`{shown}` isn't one {} uses, so its sign-in isn't put on it",
                only.who
            ));
        }
    }
    Ok(kept)
}

/// **A turn's sign-out at a connection's revocation endpoint, answered
/// here** (#1966): `200`, and nothing goes on, so the real login a turn
/// never held isn't revoked. Only the harness's own sign-out revokes it.
fn revoke_answer(shared: &Shared, a: &Asked<'_>, e: &Entry) -> Response<Body> {
    let mut l = line(Some(a.turn), What::Answered, a.host, a.port);
    l.method = Some(a.method.to_string());
    l.path = Some(a.shown_path.to_string());
    l.connections = vec![e.connection.clone()];
    l.status = Some(StatusCode::OK.as_u16());
    shared.log(l);
    token_json(StatusCode::OK, &serde_json::json!({}), false)
}

/// The shortest `expires_in` a token endpoint's answer gives: one for an
/// access token about to run out still lets a tool use it a while, since
/// the harness puts the fresh one on.
const EXPIRES_IN_MIN: u64 = 60;

/// **A turn's call to a connection's token endpoint, answered here** (Ponto
/// step 13a). A refresh gets placeholders: the connection's own as the
/// access token, which the proxy swaps for the real one the harness keeps
/// fresh, and its refresh placeholder. Anything else -- a code, a device
/// code, a password -- is refused, since signing in is Setup's. Nothing goes
/// on to the provider.
async fn token_answer(
    shared: &Shared,
    a: &Asked<'_>,
    e: &Entry,
    t: &TokenEndpoint,
    body: Incoming,
) -> Response<Body> {
    let grant_type = if a.method == "POST" {
        read_whole(body).await.and_then(|b| grant_type(&b))
    } else {
        None
    };
    let mut l = line(Some(a.turn), What::Answered, a.host, a.port);
    l.method = Some(a.method.to_string());
    l.path = Some(a.shown_path.to_string());
    l.connections = vec![e.connection.clone()];
    if grant_type.as_deref() != Some("refresh_token") {
        let why = "a connection's token endpoint only refreshes through the proxy; signing in \
                   is done in Setup";
        l.what = What::Refused;
        l.status = Some(StatusCode::BAD_REQUEST.as_u16());
        l.reason = Some(why.to_string());
        shared.log(l);
        let j = serde_json::json!({
            "error": "unsupported_grant_type",
            "error_description": format!("vilago proxy: {why}"),
        });
        return token_json(StatusCode::BAD_REQUEST, &j, true);
    }
    l.status = Some(StatusCode::OK.as_u16());
    shared.log(l);
    let mut j = serde_json::json!({
        "access_token": e.placeholder,
        "token_type": "Bearer",
        "refresh_token": t.refresh_placeholder,
    });
    if let Some(at) = t.expires_at {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        j["expires_in"] = at.saturating_sub(now).max(EXPIRES_IN_MIN).into();
    }
    token_json(StatusCode::OK, &j, false)
}

/// **A token endpoint's answer** (RFC 6749 §5): JSON, never cached, and a
/// refusal marked as the proxy's own.
fn token_json(status: StatusCode, j: &serde_json::Value, refused: bool) -> Response<Body> {
    let mut r = Response::new(
        Full::new(Bytes::from(j.to_string()))
            .map_err(|n| match n {})
            .boxed(),
    );
    *r.status_mut() = status;
    let h = r.headers_mut();
    h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    h.insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static("no-store"),
    );
    h.insert(
        HeaderName::from_static("pragma"),
        HeaderValue::from_static("no-cache"),
    );
    if refused {
        h.insert(
            HeaderName::from_static("x-vilago-proxy"),
            HeaderValue::from_static("refused"),
        );
    }
    r
}

/// **A token request's `grant_type`**: from its form (RFC 6749 §4), or from
/// a JSON object, which some clients send.
fn grant_type(body: &[u8]) -> Option<String> {
    if let Ok(serde_json::Value::Object(m)) = serde_json::from_slice(body) {
        return m.get("grant_type")?.as_str().map(str::to_string);
    }
    std::str::from_utf8(body).ok()?.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (form_decoded(k) == "grant_type").then(|| form_decoded(v))
    })
}

/// A form value, `+` and `%XX` decoded.
fn form_decoded(v: &str) -> String {
    let b = v.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = b
            .get(i + 1..i + 3)
            .filter(|h| h.iter().all(u8::is_ascii_hexdigit))
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (b[i], hex) {
            (b'+', _) => out.push(b' '),
            (b'%', Some(x)) => {
                out.push(x);
                i += 2;
            }
            (c, _) => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A body read whole, if it's at most [`BODY_READ`].
async fn read_whole(body: Incoming) -> Option<Bytes> {
    http_body_util::Limited::new(body, BODY_READ)
        .collect()
        .await
        .ok()
        .map(|c| c.to_bytes())
}

/// Not `vilago_core::hex::encode`: this crate doesn't depend on
/// vilago-core, which brings sqlite along (#1615).
pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// **A request's path as it's kept** (deploy's N1 on #1410): in its line,
/// a held card and a yes, any of its grant's secrets shown as its
/// placeholder -- a key handed in can be put in a path, and Telegram's go
/// there. The rules route by the path as it came.
fn kept_path(path: &str, grant: &Grant) -> String {
    hidden(path, &grant.entries.iter().collect::<Vec<_>>())
}

/// **`s` with each entry's secret shown as its placeholder** (Ponto step
/// 8d): a key handed in arrives as itself, and what the rules keep of a
/// request -- its query, which a yes names, and its body's start on a card
/// -- never holds a secret.
fn hidden(s: &str, entries: &[&Entry]) -> String {
    let mut b = s.as_bytes().to_vec();
    for e in entries
        .iter()
        .filter(|e| e.secret.expose().len() >= mask::SHORTEST)
    {
        b = mask::mask(&b, e.secret.expose(), &e.placeholder);
    }
    String::from_utf8_lossy(&b).into_owned()
}

/// **What a yes names of a held request's body, and what its card shows**:
/// the body's SHA-256 and its start -- or, for a `git push`, its ref
/// updates and push options. git builds the pack again on every push, and
/// not byte for byte the same, so a yes for one push's bytes never matched
/// the push sent again (home, 2026-10-31). The same refs moved from and to
/// the same commits are the same change: the pack has to hold the new
/// commits' objects, whose names are their hashes. **Its push options are
/// named too** (deploy's F1 on #1381): GitLab acts on them, `git push -o
/// merge_request.create` opening a merge request.
fn named(a: &Asked<'_>, body: &[u8]) -> (String, String, Option<u64>) {
    let sha = |b: &[u8]| hex(ring::digest::digest(&ring::digest::SHA256, b).as_ref());
    match git_push(a, body) {
        Some(push) => {
            let mut shown: Vec<String> = push
                .updates
                .iter()
                .map(|(old, new, r)| {
                    let short = |h: &str| h.chars().take(7).collect::<String>();
                    let zero = |h: &str| h.bytes().all(|b| b == b'0');
                    match (zero(old), zero(new)) {
                        (true, _) => format!("{r}: new, at {}", short(new)),
                        (_, true) => format!("{r}: deleted, was {}", short(old)),
                        _ => format!("{r}: {} to {}", short(old), short(new)),
                    }
                })
                .collect();
            shown.extend(push.options.iter().map(|o| format!("push option: {o}")));
            let mut whole = push
                .updates
                .iter()
                .map(|(old, new, r)| format!("{old} {new} {r}\n"))
                .collect::<String>();
            for o in &push.options {
                whole += &format!("push-option {o}\n");
            }
            (
                sha(format!("git-receive-pack\n{whole}").as_bytes()),
                shown.join("\n").chars().take(300).collect(),
                None,
            )
        }
        None => {
            let text = String::from_utf8_lossy(body);
            // **Only its start, said so** (j2's N1 on #1388).
            let cut = text.chars().nth(300).is_some();
            (
                sha(body),
                text.chars().take(300).collect(),
                cut.then_some(body.len() as u64),
            )
        }
    }
}

/// **A `git push`, as a yes names it**: its ref updates, and its push
/// options if it sent any.
struct GitPush {
    /// `(old, new, ref)` each, capabilities left off.
    updates: Vec<(String, String, String)>,
    /// `git push -o`'s, in order.
    options: Vec<String>,
}

/// **A `git push`'s ref updates and push options**, from the pkt-lines its
/// body starts with: the updates to the first flush, and with the
/// `push-options` capability, the options to the next. `None` for a body
/// that isn't one, or that has anything else before its pack (shallow
/// lines, a push certificate), or is compressed: it's then named by its
/// bytes.
fn git_push(a: &Asked<'_>, body: &[u8]) -> Option<GitPush> {
    if a.method != "POST" || !a.path.ends_with("/git-receive-pack") {
        return None;
    }
    let oid =
        |s: &str| (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit());
    // Each pkt-line from `i` to the next flush, and where reading stopped.
    let lines = |mut i: usize| -> Option<(Vec<&[u8]>, usize)> {
        let mut out = Vec::new();
        loop {
            let len = std::str::from_utf8(body.get(i..i + 4)?)
                .ok()
                .and_then(|l| usize::from_str_radix(l, 16).ok())?;
            if len == 0 {
                return Some((out, i + 4));
            }
            if len < 4 {
                return None;
            }
            out.push(body.get(i + 4..i.checked_add(len)?)?);
            i += len;
        }
    };
    let (commands, after) = lines(0)?;
    let mut updates = Vec::new();
    let mut options_on = false;
    for (n, raw) in commands.iter().enumerate() {
        let mut parts = raw.splitn(2, |b| *b == 0);
        let line = std::str::from_utf8(parts.next()?)
            .ok()?
            .trim_end_matches('\n');
        if n == 0 {
            let caps = std::str::from_utf8(parts.next().unwrap_or_default()).ok()?;
            options_on = caps.split_whitespace().any(|c| c == "push-options");
        }
        match line.split(' ').collect::<Vec<_>>().as_slice() {
            [old, new, r] if oid(old) && oid(new) && r.starts_with("refs/") => {
                updates.push((old.to_string(), new.to_string(), r.to_string()));
            }
            _ => return None,
        }
    }
    if updates.is_empty() {
        return None;
    }
    // **Nothing that could fake the card** (deploy's nit on #1383): a ref
    // name with a control character, a bidi mark or a line separator is
    // named by its bytes.
    if updates.iter().any(|(_, _, r)| fakes_text(r)) {
        return None;
    }
    let options = if options_on {
        lines(after)?
            .0
            .iter()
            .map(|o| {
                std::str::from_utf8(o)
                    .ok()
                    .map(|o| o.trim_end_matches('\n').to_string())
            })
            .collect::<Option<Vec<_>>>()?
    } else {
        Vec::new()
    };
    // And the same for its options.
    if options.iter().any(|o| fakes_text(o)) {
        return None;
    }
    Some(GitPush { updates, options })
}

/// **Whether `s` could fake or reorder what the card shows**: a control
/// character (C0, DEL, C1), a bidi mark or a line or paragraph separator.
fn fakes_text(s: &str) -> bool {
    s.chars().any(|c| {
        c.is_control()
            || matches!(c,
                '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}' | '\u{2028}' | '\u{2029}')
    })
}

impl Shared {
    /// **A yes for exactly this request** through connection `c`, not yet
    /// spent: the same method, host, port, path, query as the agent sent it,
    /// content type and body. **Only ever a yes once** (#2039): every yes is
    /// for one held call, which is money, and nothing lets the next through.
    ///
    /// **Keyed or not, as it was asked** (Yuki's answer on t3844): a yes for
    /// a change with the connection's key never lets one without it
    /// through, and the other way round. **A store's is that store's**
    /// (#1947 PR 2), and only a store's carries a key into one. **The same
    /// AWS operation** (step 18c, part 2): a query or JSON API sends every
    /// one to the same path.
    #[allow(clippy::too_many_arguments)]
    fn unspent<'g>(
        &self,
        grant: &'g Grant,
        c: &str,
        a: &Asked<'_>,
        sha: &str,
        keyless: bool,
        store_from: Option<&str>,
        paste: Option<&str>,
    ) -> Option<&'g Allowed> {
        let spent = self.spent.lock().unwrap_or_else(|e| e.into_inner());
        let operation = a.operation();
        grant.allowed.iter().find(|y| {
            y.connection == c
                && y.host == a.host
                && y.port == a.port
                && y.keyless == keyless
                && y.store_from.as_deref() == store_from
                // **A paste's yes is that paste's** (#1981), and only with
                // its key: one whose key is gone gets a new card.
                && y.paste.as_deref() == paste
                && (paste.is_none() || grant.pasted.iter().any(|p| p.yes == y.id))
                && y.operation == operation
                && y.method == a.method
                && y.path == a.shown_path
                && y.query.as_deref() == a.query
                && y.content_type.as_deref() == a.content_type
                && y.body_sha256 == sha
                && !spent.contains(&y.id)
        })
    }

    /// **Spends them, all or none**: each is good for one request, however
    /// many times the harness grants it again before it hears.
    fn spend(&self, yeses: &[&Allowed]) -> bool {
        let mut spent = self.spent.lock().unwrap_or_else(|e| e.into_inner());
        let once: Vec<&&Allowed> = yeses.iter().collect();
        if once.iter().any(|y| spent.contains(&y.id)) {
            return false;
        }
        for y in once {
            spent.insert(y.id.clone());
        }
        drop(spent);
        if yeses.iter().any(|y| y.paste.is_some()) {
            // Drop the proxy's stored copies across all live grants. Only
            // in-flight snapshots live until their requests are dropped.
            let mut grants = self.grants.write().unwrap_or_else(|e| e.into_inner());
            let used = |p: &crate::Pasted| yeses.iter().any(|y| y.id == p.yes);
            for held in grants
                .values_mut()
                .filter(|g| g.grant.pasted.iter().any(used))
            {
                Arc::make_mut(&mut held.grant).pasted.retain(|p| !used(p));
            }
        }
        true
    }
}

/// **Whether a yes is the store's own** (#1947 PR 2; j2's fix 1): for a
/// request that stores another connection's key, the yes found is a yes
/// once, for that key, on that service. Checked again where the key goes in,
/// whatever `unspent` found.
fn store_yes_ok(stored: &Option<store::Detected>, yeses: &[&Allowed]) -> bool {
    stored.as_ref().is_none_or(|d| {
        yeses.iter().any(|y| {
            y.connection == d.service && y.store_from.as_deref() == Some(d.offer.source.as_str())
        })
    })
}

/// **An answer, masked; and refused where it can't be** (#1947 PR 2): the
/// answer to a request that had a real key put in it, which a server
/// compressed though asked for nothing compressed, can't be read here, so it
/// isn't passed on.
fn masked_after(
    resp: Response<Body>,
    masker: Option<mask::Masker>,
    head: bool,
    swapped: bool,
) -> Response<Body> {
    let compressed = resp
        .headers()
        .get(CONTENT_ENCODING)
        .is_some_and(|e| !e.as_bytes().eq_ignore_ascii_case(b"identity"));
    let no_body = head
        || resp.status() == StatusCode::NO_CONTENT
        || resp.status() == StatusCode::NOT_MODIFIED;
    if swapped && compressed && !no_body {
        return text(
            StatusCode::BAD_GATEWAY,
            "the service answered a request that stored a key with an answer it compressed, \
             which can't be checked for the key, so it isn't passed on. The key was sent.",
        );
    }
    masked(resp, masker, head)
}

/// **Whether a header carries a storable connection's placeholder**
/// (#1947 PR 2): then the request isn't a store.
fn headers_carry(grant: &Grant, headers: &HeaderMap) -> bool {
    grant.entries.iter().filter(|e| e.storable).any(|e| {
        headers.values().any(|v| {
            v.as_bytes()
                .windows(e.placeholder.len())
                .any(|w| w == e.placeholder.as_bytes())
        })
    })
}

/// **The mask for the answer to a request** (step 8): each used connection's
/// key. **And, where a service stores keys** (#1947 PR 2), the key of every
/// connection that may be stored, so an answer that echoed one back is masked
/// as any is.
fn masker_for(
    grant: &Grant,
    entries: &[&Entry],
    used: &[String],
    sent: &HeaderMap,
) -> Option<mask::Masker> {
    if !entries.iter().any(|e| !e.stores.is_empty()) {
        return mask::Masker::for_request(entries, used, sent);
    }
    let mut all: Vec<&Entry> = entries.to_vec();
    let mut who = used.to_vec();
    let also: Vec<&Entry> = grant
        .entries
        .iter()
        .filter(|e| e.storable && !all.iter().any(|m| m.connection == e.connection))
        .collect();
    for e in also {
        all.push(e);
        who.push(e.connection.clone());
    }
    mask::Masker::for_request(&all, &who, sent)
}

/// **The body's length as it now is** (#1947 PR 2): a store's body is sent
/// with the key put in it, which is not the length the agent's said.
fn set_length(headers: &mut HeaderMap, read: Option<&[u8]>) {
    let (Some(body), Some(said)) = (read, headers.get(CONTENT_LENGTH)) else {
        return;
    };
    if said.to_str().ok().and_then(|s| s.parse::<usize>().ok()) != Some(body.len()) {
        headers.insert(CONTENT_LENGTH, HeaderValue::from(body.len()));
    }
}

/// **What a held request's agent does next** (step 4b's harness half): the
/// harness puts it to the person, keeps a task's row waiting, and hands it
/// back with their answer.
const NEXT: &str = "A card asks them, and a task you're working now waits for their answer: \
                    stop this turn here, and don't fail or close the task -- it comes back to \
                    you with their answer. On a yes, send exactly this request again, and it \
                    goes through once.";

/// **What a request without a connection's key carried**, as the agent is
/// told and the card says (Yuki's answer on t3844).
const KEYLESS: &str = "with a credential that isn't its key, or none";

/// Why a request wasn't sent, by its connection.
#[allow(clippy::large_enum_variant)]
enum Ruled {
    ReadOnly(String),
    Held(String, HeldRequest),
    Unread(String),
    /// **A body read for its keys that didn't arrive whole within the
    /// bound** (Ponto 10d).
    BodyUnread(String),
    /// **A held change whose body can't be asked about** (#1970): over
    /// [`held::HELD_MAX`], with the bytes that had come, or none when it
    /// didn't arrive whole.
    TooBig(String, Option<u64>),
    /// A held change with a method-override header, which a yes can't name.
    Overridden(String),
    /// A change that would be held, on a connection nobody this turn
    /// answers to can say yes on.
    NobodyToAsk(String),
    /// A change two or more connections would each hold.
    Several(Vec<String>),
    /// **A change during a server's call that ran without asking** (Ponto
    /// step 10a), through this connection or to its host, or to a host no
    /// connection serves. What always asks too: there was no yes for it
    /// not to cover.
    NotOnThisCall(Option<String>),
    /// **What always asks, during a server's call the person said yes to**:
    /// its card named a tool and its arguments, not this.
    NotOnItsCard(String),
    /// **A read-only connection's key, stored in another service** (j2's 3
    /// on #2054): its source, then the service.
    KeyOfReadOnly(String, String),
    /// **A write its connection refuses** ([`Entry::refuses`], #2078 PR 2):
    /// the connection, then the words saying where it goes instead.
    Elsewhere(String, String),
    /// **A paste stand-in that can't ask for a key** (#1981): the
    /// connection, then why.
    Paste(String, String),
}

impl Ruled {
    /// What the agent is told, and what the log says: what kind of line it
    /// is, and the words. `keyless` when it carried no connection's key, so
    /// it's ruled as its host's ([`rules::ruling`]).
    fn said(&self, method: &str, host: &str, path: &str, keyless: bool) -> (What, String) {
        let at = format!("{method} {host}{path}");
        // **To its host, not through it** (Yuki's answer on t3844).
        let via = |c: &str| {
            if keyless {
                format!("to a host {c} serves, {KEYLESS},")
            } else {
                format!("through {c}")
            }
        };
        match self {
            Ruled::ReadOnly(c) if keyless => (
                What::Refused,
                format!(
                    "not sent: {at} is a change {} and {c} is read only. Its person can change \
                     its rule in Setup",
                    via(c)
                ),
            ),
            Ruled::Held(c, _) if keyless => (
                What::Held,
                format!(
                    "held for your person's yes, and not sent: {at} moves money, which {c} \
                     asks about whatever its rule, sent to its host {KEYLESS}. {NEXT}"
                ),
            ),
            Ruled::ReadOnly(c) => (
                What::Refused,
                format!(
                    "not sent: {c} is read only, and {at} is a change. Its person can change its \
                     rule in Setup"
                ),
            ),
            // **A paste** (#1981): the person is asked for the key.
            Ruled::Held(_, h) if h.paste.is_some() => {
                let name = h.paste.as_ref().map_or("", |p| p.name.as_str());
                (
                    What::Held,
                    format!(
                        "held, and not sent: your person is asked to paste {name}, for {at}. \
                         Send this same request again, stand-in and all, once they've stored \
                         it. {NEXT}"
                    ),
                )
            }
            Ruled::Held(c, _) => (
                What::Held,
                format!(
                    "held for your person's yes, and not sent: {at} moves money, which {c} \
                     asks about whatever its rule. {NEXT}"
                ),
            ),
            Ruled::Unread(c) => (
                What::Refused,
                format!(
                    "not sent: {c} reads a GraphQL request to tell a change from a read, and \
                     {at}'s is over 1 MiB"
                ),
            ),
            Ruled::BodyUnread(c) => (
                What::Refused,
                format!(
                    "not sent: {c} reads {at}'s body to tell a change from a read, and it's over \
                     1 MiB, or didn't arrive whole"
                ),
            ),
            Ruled::Several(cs) => (
                What::Refused,
                format!(
                    "not sent: {at} carries the secrets of {}, and each would hold it for its \
                     own yes. Send it with one connection's secret",
                    cs.join(" and ")
                ),
            ),
            Ruled::NobodyToAsk(c) => (
                What::Refused,
                format!(
                    "not sent: {at} needs a yes on {c}, and {c} isn't your person's, so they \
                     can't give it. Ask whoever {c} belongs to"
                ),
            ),
            Ruled::TooBig(c, Some(_)) => (
                What::Refused,
                format!(
                    "not sent: {at} is a change {} that needs its person's yes, and its body is \
                     over {} MiB, too big to ask about",
                    via(c),
                    held::HELD_MAX >> 20
                ),
            ),
            Ruled::TooBig(c, None) => (
                What::Refused,
                format!(
                    "not sent: {at} is a change {} that needs its person's yes, and its body \
                     didn't arrive whole, so it can't be asked about",
                    via(c)
                ),
            ),
            Ruled::Overridden(c) => (
                What::Refused,
                format!(
                    "not sent: {at} is a change {} that needs its person's yes, and its \
                     method-override header would make a yes for it unclear. Send the method \
                     itself",
                    via(c)
                ),
            ),
            Ruled::NotOnThisCall(c) => (
                What::Refused,
                format!(
                    "not sent: {at} is a change{}, and the call it was sent during ran without \
                     its person's yes, so it may only read",
                    c.as_deref()
                        .map(|c| format!(" {}", via(c).trim_end_matches(',')))
                        .unwrap_or_default()
                ),
            ),
            Ruled::NotOnItsCard(c) => (
                What::Refused,
                format!(
                    "not sent: {at} moves money, which {c} asks about whatever its rule, and the \
                     yes on this call doesn't cover it: its card named a tool and its arguments, \
                     not this. An agent can send it itself, with call_api or a command, where its \
                     card shows it"
                ),
            ),
            Ruled::Elsewhere(c, why) => (
                What::Refused,
                format!(
                    "not sent: {at} isn't made {}: {why}",
                    via(c).trim_end_matches(',')
                ),
            ),
            Ruled::Paste(_, why) => (
                What::Refused,
                format!("not sent: {at} carries a paste stand-in, and {why}"),
            ),
            Ruled::KeyOfReadOnly(source, service) => (
                What::Refused,
                format!(
                    "not sent: {at} stores {source}'s key in {service}, and {source} is read \
                     only, so its key isn't stored where {service} could use it to make \
                     changes. Its person can change {source}'s rule in Setup"
                ),
            ),
        }
    }

    fn connection(&self) -> &str {
        match self {
            Ruled::ReadOnly(c)
            | Ruled::Held(c, _)
            | Ruled::Unread(c)
            | Ruled::BodyUnread(c)
            | Ruled::TooBig(c, _)
            | Ruled::Overridden(c)
            | Ruled::NobodyToAsk(c)
            | Ruled::NotOnItsCard(c)
            | Ruled::KeyOfReadOnly(c, _)
            | Ruled::Paste(c, _)
            | Ruled::Elsewhere(c, _) => c,
            Ruled::Several(cs) => cs.first().map_or("", String::as_str),
            Ruled::NotOnThisCall(c) => c.as_deref().unwrap_or(""),
        }
    }
}

/// **Whether a request reads what other people wrote** (Yuki, 2026-11-01),
/// to any entry on its host, whether or not its secret went on: a public
/// issue read without the key is the same writing. Its line says so on a
/// 2xx, and the harness marks the turn.
fn reads_others(entries: &[&Entry], a: &Asked<'_>, read: Option<&[u8]>) -> bool {
    entries.iter().any(|e| {
        rules::reads_others(e, a.method, a.path, a.query, a.content_type, read)
            || a.named
                .is_some_and(|n| rules::reads_others_by_operation(e, n))
    })
}

/// **An answer that shows the agent what was written**: a 2xx, or a 304,
/// whose writing the client has from before (j2's note 2 on #1420).
fn shows_writing(status: StatusCode) -> bool {
    status.is_success() || status == StatusCode::NOT_MODIFIED
}

/// The line and the answer for a request [`rules_first`] stopped, `keyless`
/// when it carried no connection's key.
fn stopped(shared: &Shared, a: &Asked<'_>, r: &Ruled, keyless: bool) -> Response<Body> {
    let shown = if a.port == 443 || a.port == 80 {
        a.host.to_string()
    } else {
        format!("{}:{}", a.host, a.port)
    };
    let (what, words) = r.said(a.method, &shown, a.shown_path, keyless);
    let mut l = line(Some(a.turn), what, a.host, a.port);
    l.method = Some(a.method.to_string());
    l.path = Some(a.shown_path.to_string());
    l.operation = a.operation();
    l.status = Some(403);
    l.connections = Some(r.connection())
        .filter(|c| !c.is_empty())
        .map(str::to_string)
        .into_iter()
        .collect();
    l.reason = Some(words.clone());
    if let Ruled::Held(_, request) = r {
        l.held = Some(Box::new(request.clone()));
    }
    shared.log(l);
    text(StatusCode::FORBIDDEN, &words)
}

/// **A request's method-override headers' values**, joined with commas
/// (deploy's N1 on #1364): some frameworks take one for the method, so the
/// rules do too. One that isn't text is an empty value, ruled as a `POST`.
fn overridden_of(h: &HeaderMap) -> Option<String> {
    let values: Vec<&str> = [
        "x-http-method-override",
        "x-http-method",
        "x-method-override",
    ]
    .iter()
    .flat_map(|n| h.get_all(*n))
    .map(|v| v.to_str().unwrap_or(""))
    .collect();
    (!values.is_empty()).then(|| values.join(","))
}

/// **Whether a body can be read for the rules** (Ponto 10d): not sent
/// encoded (a `Content-Encoding` other than `identity`, which its server
/// might unpack), and under one `Content-Type` at most, since two might be
/// read either way.
fn readable_of(h: &HeaderMap) -> bool {
    h.get_all(CONTENT_ENCODING).iter().all(|v| {
        v.to_str().is_ok_and(|s| {
            s.split(',')
                .all(|e| e.trim().eq_ignore_ascii_case("identity"))
        })
    }) && h.get_all(CONTENT_TYPE).iter().count() <= 1
}

fn content_type_of(h: &HeaderMap) -> Option<String> {
    h.get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

/// Whether the request's `Host`, and its URI's authority if it has one, are
/// `host:port`.
fn host_matches<B>(req: &Request<B>, host: &str, port: u16, default_port: u16) -> bool {
    let is = |a: &str| {
        let Ok(a) = a.to_ascii_lowercase().parse::<Authority>() else {
            return false;
        };
        !a.as_str().contains('@')
            && bare_host(a.host()) == host
            && a.port_u16().unwrap_or(default_port) == port
    };
    if let Some(a) = req.uri().authority() {
        if !is(a.as_str()) {
            return false;
        }
    }
    // **Exactly one `Host`** (j2's S2). Hyper passes a second one on, and a
    // front end that routes on the last would take the key to another
    // tenant. RFC 9112 §3.2 refuses it too, but the wall doesn't lean on that.
    let mut hosts = req.headers().get_all(HOST).iter();
    match (hosts.next(), hosts.next()) {
        (Some(only), None) => only.to_str().ok().is_some_and(is),
        _ => false,
    }
}

fn bare_host(h: &str) -> String {
    h.trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase()
}

/// The host and port a request to the proxy names, for a log line.
fn target(uri: &Uri) -> (String, u16) {
    match uri.authority() {
        Some(a) => (
            bare_host(a.host()),
            a.port_u16().unwrap_or(if uri.scheme_str() == Some("http") {
                80
            } else {
                443
            }),
        ),
        None => (String::new(), 0),
    }
}

fn origin_form(uri: &mut Uri) {
    *uri = match uri.path_and_query() {
        Some(pq) => Uri::from(pq.clone()),
        None => Uri::from_static("/"),
    };
}

/// The headers that belong to one hop, and any the `Connection` header names.
fn hop_by_hop(h: &mut HeaderMap) {
    let named: Vec<HeaderName> = h
        .get_all(CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|n| HeaderName::from_bytes(n.trim().as_bytes()).ok())
        .collect();
    for n in named {
        h.remove(n);
    }
    for n in [
        "connection",
        "proxy-connection",
        "keep-alive",
        "proxy-authorization",
        "proxy-authenticate",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ] {
        h.remove(n);
    }
}

/// **The answer to a request a secret went on, masked** (step 8;
/// [`mask`]): its headers now, its body as it streams, its length dropped
/// since masking changes it. One with no body to mask (a `HEAD`'s, a 204's,
/// a 304's) keeps its length. One the server compressed though asked for
/// nothing compressed is passed as it is: its bytes can't be read here.
fn masked(resp: Response<Body>, masker: Option<mask::Masker>, head: bool) -> Response<Body> {
    let Some(m) = masker else {
        return resp;
    };
    let (mut parts, body) = resp.into_parts();
    for v in parts.headers.values_mut() {
        let w = m.whole(v.as_bytes());
        if w != v.as_bytes() {
            if let Ok(n) = HeaderValue::from_bytes(&w) {
                *v = n;
            }
        }
    }
    let no_body =
        head || parts.status == StatusCode::NO_CONTENT || parts.status == StatusCode::NOT_MODIFIED;
    let compressed = parts
        .headers
        .get(CONTENT_ENCODING)
        .is_some_and(|e| !e.as_bytes().eq_ignore_ascii_case(b"identity"));
    if compressed && !no_body {
        // Said, never its bytes (deploy's note on #1398).
        eprintln!(
            "vilago proxy: a connection host compressed its answer though asked for nothing \
             compressed, so it wasn't masked"
        );
    }
    if no_body || compressed {
        return Response::from_parts(parts, body);
    }
    parts.headers.remove(CONTENT_LENGTH);
    Response::from_parts(parts, mask::Masked::new(body, m).boxed())
}

fn cleaned(resp: Response<Incoming>) -> Response<Body> {
    let (mut parts, body) = resp.into_parts();
    hop_by_hop(&mut parts.headers);
    // **Only the proxy says it refused** (deploy's F1 on #1361): a server
    // sending this would pass its own words off as the way out's.
    parts.headers.remove("x-vilago-proxy");
    Response::from_parts(parts, body.boxed())
}

fn line(turn: Option<&str>, what: What, host: &str, port: u16) -> LogLine {
    LogLine {
        turn: turn.map(str::to_string),
        what,
        host: host.to_string(),
        port,
        method: None,
        path: None,
        operation: None,
        status: None,
        connections: Vec::new(),
        reason: None,
        held: None,
        read_others: false,
    }
}

fn challenge(close: bool) -> Response<Body> {
    let mut r = text(
        StatusCode::PROXY_AUTHENTICATION_REQUIRED,
        "the proxy needs this turn's credentials, which are in HTTPS_PROXY",
    );
    r.headers_mut().insert(
        PROXY_AUTHENTICATE,
        HeaderValue::from_static("Basic realm=\"vilago\""),
    );
    if close {
        r.headers_mut()
            .insert(CONNECTION, HeaderValue::from_static("close"));
    }
    r
}

/// **Every refusal says it's the proxy's, and why**, so an agent can act on
/// it rather than blame the service.
fn text(status: StatusCode, msg: &str) -> Response<Body> {
    let mut r = Response::new(
        Full::new(Bytes::from(format!("vilago proxy: {msg}\n")))
            .map_err(|n| match n {})
            .boxed(),
    );
    *r.status_mut() = status;
    r.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    // **Its own, not an upstream's** (Ponto step 3b): the harness's own
    // request tells a refusal from a server's 403 by this.
    r.headers_mut().insert(
        HeaderName::from_static("x-vilago-proxy"),
        HeaderValue::from_static("refused"),
    );
    r
}

fn empty() -> Body {
    Empty::<Bytes>::new().map_err(|n| match n {}).boxed()
}

#[cfg(test)]
mod git_push_tests {
    use super::*;

    fn asked<'a>(method: &'a str, path: &'a str) -> Asked<'a> {
        Asked {
            turn: "t",
            host: "github.com",
            port: 443,
            method,
            path,
            shown_path: path,
            query: None,
            content_type: Some("application/x-git-receive-pack-request"),
            readable: true,
            overridden: None,
            named: None,
            in_headers: false,
            swapped: Default::default(),
            length: None,
            paste_headers: None,
            pasted: Default::default(),
        }
    }

    fn pkt(line: &str) -> String {
        format!("{:04x}{line}", line.len() + 4)
    }

    /// **A push's options are named and shown too** (deploy's F1 on #1381):
    /// the same updates with `-o merge_request.create` are another push, and
    /// the card says so; a push without the capability has none read.
    #[test]
    fn a_git_pushs_options_are_named_and_shown() {
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        let push = asked("POST", "/yuki/v.git/git-receive-pack");
        let with = |caps: &str, opts: &[&str]| {
            let mut s = pkt(&format!("{a} {b} refs/heads/main\0report-status {caps}\n")) + "0000";
            // git sends the options section only with the capability.
            if caps.contains("push-options") {
                for o in opts {
                    s += &pkt(&format!("{o}\n"));
                }
                s += "0000";
            }
            s + "PACKxyz"
        };
        let plain = named(&push, with("", &[]).as_bytes());
        let none = named(&push, with("push-options", &[]).as_bytes());
        let mr = named(
            &push,
            with(
                "push-options",
                &[
                    "merge_request.create",
                    "merge_request.merge_when_pipeline_succeeds",
                ],
            )
            .as_bytes(),
        );
        assert_ne!(mr.0, plain.0, "options are another push");
        assert_eq!(
            mr.1,
            "refs/heads/main: aaaaaaa to bbbbbbb\npush option: merge_request.create\n\
             push option: merge_request.merge_when_pipeline_succeeds"
        );
        assert_eq!(none.0, plain.0, "the capability with no options");
        let other = named(&push, with("push-options", &["ci.skip"]).as_bytes());
        assert_ne!(other.0, mr.0);
        // Options it can't read: named by its bytes.
        let broken = pkt(&format!("{a} {b} refs/heads/main\0push-options\n")) + "0000zzzz";
        assert!(git_push(&push, broken.as_bytes()).is_none());
    }

    /// **A push option or ref name that could fake the card is named by its
    /// bytes** (deploy's nit on #1383): a line break, a right-to-left mark,
    /// any control character; a plain one stays named.
    #[test]
    fn a_push_that_could_fake_the_card_is_named_by_its_bytes() {
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        let push = asked("POST", "/yuki/v.git/git-receive-pack");
        let body = |r: &str, opt: &str| {
            pkt(&format!("{a} {b} {r}\0report-status push-options\n"))
                + "0000"
                + &pkt(&format!("{opt}\n"))
                + "0000PACKxyz"
        };
        assert!(git_push(&push, body("refs/heads/main", "ci.skip").as_bytes()).is_some());
        for (r, opt) in [
            (
                "refs/heads/main",
                "ci.skip\nrefs/heads/main: aaaaaaa to bbbbbbb",
            ),
            ("refs/heads/main", "ci.skip\u{202e}gnissap"),
            ("refs/heads/main", "ci\u{2028}skip"),
            ("refs/heads/main", "ci\u{7f}skip"),
            ("refs/heads/main", "ci\u{9b}skip"),
            ("refs/heads/ma\u{1b}[2Jin", "ci.skip"),
            ("refs/heads/\u{2067}main", "ci.skip"),
        ] {
            assert!(
                git_push(&push, body(r, opt).as_bytes()).is_none(),
                "{r:?} {opt:?}"
            );
        }
    }

    /// **A push's ref updates, and only a push's**: a new ref, a deleted one
    /// and a move are shown in words; a body with anything else before its
    /// pack, a compressed one, or one to another path is named by its bytes.
    #[test]
    fn a_git_push_is_named_by_its_ref_updates() {
        let (z, a, b) = ("0".repeat(40), "a".repeat(40), "b".repeat(40));
        let body = pkt(&format!("{z} {a} refs/heads/new\0report-status\n"))
            + &pkt(&format!("{b} {z} refs/heads/gone\n"))
            + &pkt(&format!("{a} {b} refs/tags/v1\n"))
            + "0000PACKxyz";
        let push = asked("POST", "/yuki/v.git/git-receive-pack");
        let (sha, shown, _) = named(&push, body.as_bytes());
        assert_eq!(
            shown,
            "refs/heads/new: new, at aaaaaaa\nrefs/heads/gone: deleted, was bbbbbbb\n\
             refs/tags/v1: aaaaaaa to bbbbbbb"
        );
        let other_pack = body.replace("PACKxyz", "PACKabc");
        assert_eq!(
            named(&push, other_pack.as_bytes()).0,
            sha,
            "the pack isn't named"
        );
        let shallow = pkt(&format!("shallow {a}\n")) + &body;
        let gzip = [&[0x1f, 0x8b][..], body.as_bytes()].concat();
        for (a, b) in [
            (
                asked("POST", "/yuki/v.git/git-upload-pack"),
                body.as_bytes(),
            ),
            (push, shallow.as_bytes()),
            (asked("POST", "/yuki/v.git/git-receive-pack"), &gzip[..]),
            (asked("POST", "/yuki/v.git/git-receive-pack"), b"0000PACK"),
        ] {
            assert!(git_push(&a, b).is_none());
            let bytes_sha = hex(ring::digest::digest(&ring::digest::SHA256, b).as_ref());
            assert_eq!(named(&a, b).0, bytes_sha);
        }
    }
}

#[cfg(test)]
mod mask_tests {
    use super::*;

    /// **An answer's headers and body are masked; one with no body keeps
    /// its length** (step 8).
    #[tokio::test]
    async fn an_answers_headers_and_body_are_masked() {
        let m = || {
            mask::Masker::new(
                mask::forms("REAL-secret-0001")
                    .into_iter()
                    .map(|f| (f, b"vilago-secret:x".to_vec()))
                    .collect(),
            )
        };
        let resp = |body: &'static str| {
            let mut r = Response::new(Full::new(Bytes::from(body)).map_err(|n| match n {}).boxed());
            r.headers_mut().insert(
                "location",
                "https://x/cb?api_key=REAL-secret-0001".parse().unwrap(),
            );
            r.headers_mut().insert(CONTENT_LENGTH, body.len().into());
            r
        };
        let r = masked(resp("{\"key\":\"REAL-secret-0001\"}"), m(), false);
        assert_eq!(
            r.headers()["location"],
            "https://x/cb?api_key=vilago-secret:x"
        );
        assert!(
            r.headers().get(CONTENT_LENGTH).is_none(),
            "its length changed"
        );
        let body = r.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], b"{\"key\":\"vilago-secret:x\"}");
        let r = masked(resp(""), m(), true);
        assert!(
            r.headers().get(CONTENT_LENGTH).is_some(),
            "a HEAD's length stays"
        );
        let r = masked(resp("REAL-secret-0001"), None, false);
        let body = r.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], b"REAL-secret-0001", "no secret went on it");
    }
}
