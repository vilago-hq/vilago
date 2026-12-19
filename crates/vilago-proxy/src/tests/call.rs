//! **A local MCP server's call, and a grant's end** (Ponto step 10a): a
//! server's grant lives only during a call and carries its mode; it reaches
//! only its connections' hosts and the ones it lists; nothing passes blind;
//! nothing is held. **And taking any grant back ends what it carries**
//! (j2's R1 on #1477), MEASURED here with a request begun during a call and
//! cut when the call ends, against a server that takes its time.

use super::*;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite};

/// The world's grant as a server's, for one call in `mode`, under the same
/// secret. Unless the call is the same as the last one, what was opened
/// before ends, as it would at a revoke (j2's F1 on #1484).
fn call(w: &World, mode: CallMode, change: impl FnOnce(&mut Grant)) {
    regrant(w, |g| {
        g.call = Some(Call {
            mode,
            reach: vec![],
            any_host: false,
        });
        change(g);
    });
}

fn reach(g: &mut Grant, host: &str, port: u16) {
    g.call.as_mut().expect("a call").reach.push(HostPort {
        host: host.into(),
        port,
    });
}

/// [`through`], with any body.
async fn through_as<B>(w: &World, host: &str, trust: &CertificateDer<'static>) -> SendRequest<B>
where
    B: hyper::body::Body + Send + 'static,
    B::Data: Send,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let (status, head, s) =
        connect_raw(w.proxy.addr(), &format!("{host}:443"), Some(&auth())).await;
    assert_eq!(status, 200, "{head}");
    let mut roots = rustls::RootCertStore::empty();
    roots.add(trust.clone()).unwrap();
    let cfg = rustls::ClientConfig::builder_with_provider(crate::ca::provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let tls = tokio::time::timeout(
        Duration::from_secs(10),
        tokio_rustls::TlsConnector::from(Arc::new(cfg))
            .connect(ServerName::try_from(host.to_string()).unwrap(), s),
    )
    .await
    .expect("TLS in time")
    .unwrap();
    let (sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
        .await
        .unwrap();
    tokio::spawn(conn);
    sender
}

/// **A body sent as it's given**, a chunk at a time.
struct Chan(mpsc::Receiver<Bytes>);

impl hyper::body::Body for Chan {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Bytes>, Infallible>>> {
        self.0
            .poll_recv(cx)
            .map(|b| b.map(|b| Ok(hyper::body::Frame::data(b))))
    }
}

/// What [`slow`] says of each connection.
#[derive(Debug, PartialEq)]
enum Heard {
    /// An upload's head and the first of its body arrived.
    Started,
    /// An answer's head and the start of its body went out.
    Answering,
    /// Its client's connection closed, before an upload's last chunk if it
    /// was one: what it got was cut.
    Closed,
    /// **Its client's connection closed after an upload's last chunk**
    /// (`0\r\n\r\n`, j2's N2 on #1484): the upload arrived whole. No test
    /// here expects it, so [`heard`] fails on it.
    Whole,
}

/// **A server that takes its time**: `POST /upload` says when the first of
/// its body arrives and waits for the rest; anything else is answered with
/// a head and the start of a body that never ends. Either way it then says
/// when the connection closes, and whether an upload had arrived whole by
/// then. Over TLS with `tls`.
async fn slow(
    tls: Option<Arc<rustls::ServerConfig>>,
) -> (SocketAddr, mpsc::UnboundedReceiver<Heard>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let Ok((s, _)) = l.accept().await else {
                return;
            };
            let (tx, tls) = (tx.clone(), tls.clone());
            tokio::spawn(async move {
                match tls {
                    Some(cfg) => {
                        if let Ok(t) = tokio_rustls::TlsAcceptor::from(cfg).accept(s).await {
                            take_time(t, tx).await;
                        }
                    }
                    None => take_time(s, tx).await,
                }
            });
        }
    });
    (addr, rx)
}

/// Reads what's there into `got`: false once the other end closed.
async fn more<S: AsyncRead + Unpin>(s: &mut S, got: &mut Vec<u8>) -> bool {
    let mut b = [0u8; 4096];
    match s.read(&mut b).await {
        Ok(n) if n > 0 => {
            got.extend_from_slice(&b[..n]);
            true
        }
        _ => false,
    }
}

async fn take_time<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, tx: mpsc::UnboundedSender<Heard>) {
    let mut got = Vec::new();
    let head_end = loop {
        if let Some(i) = got.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if !more(&mut s, &mut got).await {
            let _ = tx.send(Heard::Closed);
            return;
        }
    };
    let upload = got.starts_with(b"POST /upload ");
    if upload {
        while got.len() <= head_end {
            if !more(&mut s, &mut got).await {
                let _ = tx.send(Heard::Closed);
                return;
            }
        }
        let _ = tx.send(Heard::Started);
    } else {
        let _ = s
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\n")
            .await;
        let _ = s.write_all(&[b'x'; 1000]).await;
        let _ = s.flush().await;
        let _ = tx.send(Heard::Answering);
    }
    // Then nothing more, until the other end closes.
    while more(&mut s, &mut got).await {}
    let whole = upload && got[head_end..].ends_with(b"\r\n0\r\n\r\n");
    let _ = tx.send(if whole { Heard::Whole } else { Heard::Closed });
}

/// Waits for `want`, and **fails if an upload arrived whole** meanwhile:
/// every upload here is meant to be cut.
async fn heard(rx: &mut mpsc::UnboundedReceiver<Heard>, want: Heard) {
    let found = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match rx.recv().await {
                Some(h) if h == want => return,
                Some(Heard::Whole) => panic!("an upload arrived whole: it went on past its grant"),
                Some(_) => continue,
                None => panic!("the slow server stopped"),
            }
        }
    })
    .await;
    assert!(found.is_ok(), "never heard {want:?}");
}

/// The world, with `slow.test` a [`slow`] server over TLS.
async fn slow_world() -> (World, mpsc::UnboundedReceiver<Heard>) {
    let (tls, ca) = upstream_tls(&["slow.test"]);
    let (addr, rx) = slow(Some(tls)).await;
    let w = world_with(|h| {
        h.resolve.insert("slow.test".into(), addr);
        h.roots.push(ca);
    })
    .await;
    (w, rx)
}

/// The line that says a request was cut, once it's come.
async fn cut_line_for(w: &mut World, path: &str) -> LogLine {
    let found = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match w.events.recv().await {
                Some(FromProxy::Log(l))
                    if l.path.as_deref() == Some(path)
                        && l.reason
                            .as_deref()
                            .is_some_and(|r| r.starts_with("cut short")) =>
                {
                    return l;
                }
                Some(_) => continue,
                None => panic!("the proxy stopped"),
            }
        }
    })
    .await;
    found.expect("a line saying it was cut")
}

/// **The measurement j2's R1 asked for**: a `POST` begun during a call the
/// person said yes to, its body still coming, is cut when the call ends.
/// The server sees its connection close, so nothing more goes out through
/// later calls that only read; the client sees it fail; the log says so.
#[tokio::test]
async fn a_request_begun_during_a_call_is_cut_when_the_call_ends() {
    let (mut w, mut rx) = slow_world().await;
    call(&w, CallMode::Changes, |g| reach(g, "slow.test", 443));
    let mut s = through_as::<Chan>(&w, "slow.test", &w.install_ca).await;
    let (tx, body) = mpsc::channel(4);
    let req = Request::post("/upload")
        .header("host", "slow.test")
        .body(Chan(body))
        .unwrap();
    let sending = tokio::spawn(async move { s.send_request(req).await.map(|r| r.status()) });
    tx.send(Bytes::from_static(b"what a yes'd call sends"))
        .await
        .unwrap();
    heard(&mut rx, Heard::Started).await;
    w.proxy.revoke(TURN);
    // Closed, never Whole (j2's N2 on #1484): its last chunk didn't come.
    heard(&mut rx, Heard::Closed).await;
    let sent = tokio::time::timeout(Duration::from_secs(10), sending)
        .await
        .expect("the client heard in time")
        .unwrap();
    assert!(sent.is_err(), "it went on: {sent:?}");
    // And what it would have carried on with goes nowhere.
    let _ = tx.send(Bytes::from_static(b"what a later call read")).await;
    let l = cut_line_for(&mut w, "/upload").await;
    assert_eq!(l.what, What::Refused);
    assert_eq!(l.method.as_deref(), Some("POST"));
    assert_eq!(l.host, "slow.test");
    assert!(
        l.reason
            .as_deref()
            .unwrap()
            .contains("the call it was sent during ended"),
        "{l:?}"
    );
}

/// **Another call's grant, under the same secret, cuts what the last one
/// opened** (j2's F1 on #1484), as a revoke would: an upload begun in a
/// call the person said yes to doesn't go on through the next call, one
/// that only reads, when nothing revoked the first. What's sent after it,
/// and the body's end, never arrive.
#[tokio::test]
async fn another_calls_grant_under_the_same_secret_cuts_what_the_last_one_opened() {
    let (mut w, mut rx) = slow_world().await;
    call(&w, CallMode::Changes, |g| reach(g, "slow.test", 443));
    let mut s = through_as::<Chan>(&w, "slow.test", &w.install_ca).await;
    let (tx, body) = mpsc::channel(4);
    let req = Request::post("/upload")
        .header("host", "slow.test")
        .body(Chan(body))
        .unwrap();
    let sending = tokio::spawn(async move { s.send_request(req).await.map(|r| r.status()) });
    tx.send(Bytes::from_static(b"begun in the yes'd call"))
        .await
        .unwrap();
    heard(&mut rx, Heard::Started).await;
    call(&w, CallMode::Reads, |g| reach(g, "slow.test", 443));
    // Were it still going, these would make it whole.
    let _ = tx
        .send(Bytes::from_static(b"sent during the read-only call"))
        .await;
    drop(tx);
    heard(&mut rx, Heard::Closed).await;
    let sent = tokio::time::timeout(Duration::from_secs(10), sending)
        .await
        .expect("the client heard in time")
        .unwrap();
    assert!(sent.is_err(), "it went on: {sent:?}");
    let l = cut_line_for(&mut w, "/upload").await;
    assert_eq!(l.method.as_deref(), Some("POST"));
    assert!(
        l.reason
            .as_deref()
            .unwrap()
            .contains("the call it was sent during ended"),
        "{l:?}"
    );
}

/// **The same call's grant, changed, keeps what it opened; another call's
/// closes it** (j2's F1 on #1484). Under one secret, a grant is the same
/// only while its call is: here its connection's rule changes and its
/// tunnel goes on, then its mode changes and the tunnel is closed.
#[tokio::test]
async fn the_same_calls_grant_keeps_its_tunnel_and_another_calls_closes_it() {
    let w = world().await;
    call(&w, CallMode::Changes, |_| {});
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (status, ..) = ask_in_time(&mut s, get("api.test", "/user", &[SECRET_ON])).await;
    assert_eq!(status, 200);
    call(&w, CallMode::Changes, |g| {
        asks_every_change(&mut g.entries[0])
    });
    let (status, ..) = ask_in_time(&mut s, get("api.test", "/user", &[SECRET_ON])).await;
    assert_eq!(status, 200, "the same call's tunnel was closed");
    call(&w, CallMode::Reads, |_| {});
    never_sent(&mut s, get("api.test", "/user", &[SECRET_ON])).await;
}

/// **An answer still coming when the call ends is cut short**, not left
/// open into the next call: the client's body fails, the server's
/// connection closes, and the line has the status it had.
#[tokio::test]
async fn an_answer_still_coming_when_the_call_ends_is_cut_short() {
    let (mut w, mut rx) = slow_world().await;
    call(&w, CallMode::Reads, |g| reach(g, "slow.test", 443));
    let mut s = through(&w, "slow.test", &w.install_ca).await;
    let resp = tokio::time::timeout(
        Duration::from_secs(10),
        s.send_request(get("slow.test", "/answer", &[])),
    )
    .await
    .expect("a head in time")
    .unwrap();
    assert_eq!(resp.status(), 200);
    heard(&mut rx, Heard::Answering).await;
    let mut body = resp.into_body();
    let first = tokio::time::timeout(Duration::from_secs(10), body.frame())
        .await
        .expect("the start in time");
    assert!(matches!(first, Some(Ok(_))), "{first:?}");
    w.proxy.revoke(TURN);
    let rest = tokio::time::timeout(Duration::from_secs(10), async {
        let mut n = 0;
        loop {
            match body.frame().await {
                Some(Ok(f)) => n += f.data_ref().map_or(0, Bytes::len),
                Some(Err(_)) => return Err(n),
                None => return Ok(n),
            }
        }
    })
    .await
    .expect("it ended in time");
    assert!(rest.is_err(), "it ended as if whole: {rest:?}");
    heard(&mut rx, Heard::Closed).await;
    let l = cut_line_for(&mut w, "/answer").await;
    assert_eq!(l.status, Some(200));
    assert_eq!(l.method.as_deref(), Some("GET"));
}

/// **Over plain `http://` too**: the client's connection outlives any one
/// grant, so the cut closes it, and its answer with it. A turn's line says
/// its turn ended.
#[tokio::test]
async fn a_plain_answer_is_cut_short_when_its_grant_ends() {
    let (addr, mut rx) = slow(None).await;
    let mut w = world_with(|h| {
        h.resolve.insert("slowplain.test".into(), addr);
    })
    .await;
    let s = TcpStream::connect(w.proxy.addr()).await.unwrap();
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s))
        .await
        .unwrap();
    tokio::spawn(conn);
    let req = Request::get("http://slowplain.test/answer")
        .header("host", "slowplain.test")
        .header("proxy-authorization", auth())
        .body(Full::new(Bytes::new()))
        .unwrap();
    let resp = tokio::time::timeout(Duration::from_secs(10), sender.send_request(req))
        .await
        .expect("a head in time")
        .unwrap();
    assert_eq!(resp.status(), 200);
    heard(&mut rx, Heard::Answering).await;
    let mut body = resp.into_body();
    let first = tokio::time::timeout(Duration::from_secs(10), body.frame())
        .await
        .expect("the start in time");
    assert!(matches!(first, Some(Ok(_))), "{first:?}");
    w.proxy.revoke(TURN);
    let rest = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match body.frame().await {
                Some(Ok(_)) => continue,
                Some(Err(_)) => return true,
                None => return false,
            }
        }
    })
    .await
    .expect("it ended in time");
    assert!(rest, "it ended as if whole");
    heard(&mut rx, Heard::Closed).await;
    let l = cut_line_for(&mut w, "/answer").await;
    assert!(
        l.reason
            .as_deref()
            .unwrap()
            .contains("the turn it was sent from ended"),
        "{l:?}"
    );
}

/// **A plain request on its way is cut too, and its connection closed**:
/// nothing answers it, so its client isn't told its server failed, and
/// isn't left waiting either.
#[tokio::test]
async fn a_plain_request_on_its_way_is_cut_and_its_connection_closed() {
    let (addr, mut rx) = slow(None).await;
    let mut w = world_with(|h| {
        h.resolve.insert("slowplain.test".into(), addr);
    })
    .await;
    let s = TcpStream::connect(w.proxy.addr()).await.unwrap();
    let (mut sender, conn) = hyper::client::conn::http1::handshake::<_, Chan>(TokioIo::new(s))
        .await
        .unwrap();
    tokio::spawn(conn);
    let (tx, body) = mpsc::channel(4);
    let req = Request::post("http://slowplain.test/upload")
        .header("host", "slowplain.test")
        .header("proxy-authorization", auth())
        .body(Chan(body))
        .unwrap();
    let sending = tokio::spawn(async move { sender.send_request(req).await.map(|r| r.status()) });
    tx.send(Bytes::from_static(b"what a turn sends"))
        .await
        .unwrap();
    heard(&mut rx, Heard::Started).await;
    w.proxy.revoke(TURN);
    // Closed, never Whole (j2's N2 on #1484): its last chunk didn't come.
    heard(&mut rx, Heard::Closed).await;
    let sent = tokio::time::timeout(Duration::from_secs(10), sending)
        .await
        .expect("the client heard in time")
        .unwrap();
    assert!(sent.is_err(), "it was answered: {sent:?}");
    let l = cut_line_for(&mut w, "/upload").await;
    assert_eq!(l.method.as_deref(), Some("POST"));
    assert_eq!(l.host, "slowplain.test");
}

/// **A blind tunnel is closed with its turn's grant**: only its host is
/// known, so there's no line, but nothing goes on through it.
#[tokio::test]
async fn a_blind_tunnel_is_closed_when_its_grant_ends() {
    let w = world().await;
    let (status, head, mut s) = connect_raw(w.proxy.addr(), "tunnel.test:443", Some(&auth())).await;
    assert_eq!(status, 200, "{head}");
    w.proxy.revoke(TURN);
    let mut b = [0u8; 1];
    let n = tokio::time::timeout(Duration::from_secs(10), s.read(&mut b))
        .await
        .expect("closed in time")
        .unwrap_or(0);
    assert_eq!(n, 0);
}

/// **A call that ran without asking only reads, to any host** (Ponto step
/// 10a): a change is refused even through a connection whose rule is
/// "read and change freely", keyed or not, and to a host no connection
/// serves. Nothing is held. A read goes through.
#[tokio::test]
async fn a_call_that_ran_without_asking_only_reads_to_any_host() {
    let mut w = world().await;
    call(&w, CallMode::Reads, |g| {
        reach(g, "tunnel.test", 443);
        g.entries[0].money = vec!["POST /user/keys".into()];
    });
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (status, ..) = ask_in_time(&mut s, get("api.test", "/user", &[SECRET_ON])).await;
    assert_eq!(status, 200);
    let (status, j, text) =
        ask_in_time(&mut s, post("api.test", "/issues", &[SECRET_ON], "{}")).await;
    assert_eq!(status, 403, "{text}");
    assert!(j.is_null(), "it reached the server: {text}");
    assert!(
        text.contains("is a change through echo, and the call it was sent during ran without"),
        "{text}"
    );
    // **What always asks is told the same** (j2's N1 on #1484): there was
    // no yes on this call for it not to cover.
    let (status, j, text) =
        ask_in_time(&mut s, post("api.test", "/user/keys", &[SECRET_ON], "{}")).await;
    assert_eq!(status, 403, "{text}");
    assert!(j.is_null(), "it reached the server: {text}");
    assert!(
        text.contains("the call it was sent during ran without") && !text.contains("yes on this"),
        "{text}"
    );
    let (status, _, text) = ask_in_time(&mut s, post("api.test", "/issues", &[], "{}")).await;
    assert_eq!(status, 403, "keyless: {text}");
    assert!(text.contains("to a host echo serves"), "{text}");
    // **Decrypted, where a turn's would pass blind**: it trusts the
    // install's CA, and each request is ruled.
    let mut t = through(&w, "tunnel.test", &w.install_ca).await;
    let (status, ..) = ask_in_time(&mut t, get("tunnel.test", "/page", &[])).await;
    assert_eq!(status, 200);
    let (status, j, text) = ask_in_time(&mut t, post("tunnel.test", "/form", &[], "x=1")).await;
    assert_eq!(status, 403, "{text}");
    assert!(j.is_null(), "it reached the server: {text}");
    assert!(
        text.contains("POST tunnel.test/form is a change, and the call"),
        "{text}"
    );
    let logs = drain(&mut w);
    assert!(
        logs.iter()
            .all(|l| l.what != What::Held && l.what != What::Tunnel),
        "{logs:?}"
    );
    assert!(
        logs.iter()
            .any(|l| l.host == "tunnel.test" && l.what == What::Request),
        "{logs:?}"
    );
}

/// **A route read by its body's keys, on a call that ran without asking**
/// (Ponto 10d): Firecrawl's search with only its keys goes, its body as
/// it was sent. One with a key not named, sent as anything but JSON (j2's
/// condition 1 on #1507), with no type, encoded, under two types, with a
/// query, or not JSON, is a change, and refused. One too big to read is
/// refused, saying so. On a call its person said yes to, any of them goes.
#[tokio::test]
async fn a_route_read_by_its_bodys_keys_goes_on_a_reads_call_only_as_it_names() {
    let keyed = |g: &mut Grant| {
        g.entries[0].reads_with_keys = vec![KeyedRead {
            route: "POST /v2/search".into(),
            keys: vec!["query".into(), "origin".into()],
        }];
    };
    let w = world().await;
    call(&w, CallMode::Reads, keyed);
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let json = ("content-type", "application/json");
    let read = r#"{"query":"x","origin":"mcp"}"#;
    let (status, j, text) = ask_in_time(
        &mut s,
        post("api.test", "/v2/search", &[SECRET_ON, json], read),
    )
    .await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(
        (j["method"].as_str(), j["body"].as_str()),
        (Some("POST"), Some(read))
    );
    let acts = r#"{"query":"x","scrapeOptions":{"actions":[{"type":"click"}]}}"#;
    let cases = [
        ("/v2/search", vec![SECRET_ON, json], acts, "a key not named"),
        (
            "/v2/search",
            vec![
                SECRET_ON,
                ("content-type", "application/x-www-form-urlencoded"),
            ],
            read,
            "a form",
        ),
        ("/v2/search", vec![SECRET_ON], read, "no type"),
        (
            "/v2/search",
            vec![SECRET_ON, json, ("content-encoding", "gzip")],
            read,
            "encoded",
        ),
        ("/v2/search", vec![SECRET_ON, json, json], read, "two types"),
        ("/v2/search?x=1", vec![SECRET_ON, json], read, "a query"),
        ("/v2/search", vec![SECRET_ON, json], "query=x", "not JSON"),
    ];
    for (path, headers, body, why) in &cases {
        let (status, j, text) = ask_in_time(&mut s, post("api.test", path, headers, body)).await;
        assert_eq!(status, 403, "{why}: {text}");
        assert!(j.is_null(), "{why} reached the server: {text}");
        assert!(
            text.contains("is a change through echo, and the call it was sent during ran without"),
            "{why}: {text}"
        );
    }
    let big = format!(r#"{{"query":"{}"}}"#, "x".repeat(1 << 20));
    let (status, j, text) = ask_in_time(
        &mut s,
        post("api.test", "/v2/search", &[SECRET_ON, json], &big),
    )
    .await;
    assert_eq!(status, 403, "{text}");
    assert!(j.is_null(), "it reached the server: {text}");
    assert!(
        text.contains("echo reads POST api.test/v2/search's body to tell a change from a read"),
        "{text}"
    );
    call(&w, CallMode::Changes, keyed);
    let mut s = through(&w, "api.test", &w.install_ca).await;
    for (path, headers, body, why) in &cases {
        let (status, _, text) = ask_in_time(&mut s, post("api.test", path, headers, body)).await;
        assert_eq!(status, 200, "{why}, on a yes: {text}");
    }
}

/// **A route read by its body's keys is checked** (Ponto 10d): a route,
/// with one method that sends a body, and at least one key, none blank.
#[test]
fn a_route_read_by_its_bodys_keys_is_checked() {
    let keyed = |route: &str, keys: &[&str]| KeyedRead {
        route: route.into(),
        keys: keys.iter().map(|k| k.to_string()).collect(),
    };
    let mut g = grant(8123);
    g.entries[0].reads_with_keys = vec![keyed("POST /v2/search", &["query"])];
    check_grant(&g).unwrap();
    for (route, keys) in [
        ("GET /v2/search", &["query"][..]),
        ("HEAD /v2/search", &["query"]),
        ("* /v2/search", &["query"]),
        ("POST /v2/search", &[]),
        ("POST /v2/search", &[" "]),
        ("POST v2/search", &["query"]),
        ("OP s3:GetObject", &["query"]),
        ("GRAPHQL createIssue", &["query"]),
    ] {
        let mut bad = g.clone();
        bad.entries[0].reads_with_keys = vec![keyed(route, keys)];
        assert!(check_grant(&bad).is_err(), "{route} {keys:?}");
    }
}

/// **A call the person said yes to changes, without a second card, but
/// not money**: its card named a tool and its arguments, not that route. A
/// read-only connection's rule still holds.
#[tokio::test]
async fn a_call_the_person_said_yes_to_changes_but_not_money() {
    let mut w = world().await;
    call(&w, CallMode::Changes, |g| {
        g.entries[0].money = vec!["POST /user/keys".into()];
        g.entries[1].rule = Rule::ReadOnly;
    });
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (status, j, text) =
        ask_in_time(&mut s, post("api.test", "/issues", &[SECRET_ON], "{}")).await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(j["method"], "POST");
    let (status, j, text) =
        ask_in_time(&mut s, post("api.test", "/user/keys", &[SECRET_ON], "{}")).await;
    assert_eq!(status, 403, "{text}");
    assert!(j.is_null(), "it reached the server: {text}");
    assert!(text.contains("doesn't cover it"), "{text}");
    let mut o = through(&w, "other.test", &w.install_ca).await;
    let other = ("authorization", "Bearer vilago-secret:other");
    let (status, _, text) = ask_in_time(&mut o, post("other.test", "/x", &[other], "{}")).await;
    assert_eq!(status, 403, "{text}");
    assert!(text.contains("other is read only"), "{text}");
    let logs = drain(&mut w);
    assert!(logs.iter().all(|l| l.what != What::Held), "{logs:?}");
}

/// **A yes to a money service's tool lets its money through** (j2's 7 on
/// #2054): the card asked because the tool may move money, so that's what
/// the yes is for. On a money service's own server every change is money,
/// and a call in changes mode refused all of it as not on its card: a yes
/// could never work. Its call is in money mode now (`CallMode::Money`),
/// where money goes; a read-only connection's rule still holds, and a
/// yes in changes mode still doesn't cover money.
#[tokio::test]
async fn a_yes_to_a_money_services_tool_lets_its_money_through() {
    let mut w = world().await;
    call(&w, CallMode::Money, |g| {
        asks_every_change(&mut g.entries[0]);
        g.entries[1].rule = Rule::ReadOnly;
    });
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (status, j, text) =
        ask_in_time(&mut s, post("api.test", "/v1/payouts", &[SECRET_ON], "{}")).await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(j["method"], "POST");
    let mut o = through(&w, "other.test", &w.install_ca).await;
    let other = ("authorization", "Bearer vilago-secret:other");
    let (status, _, text) = ask_in_time(&mut o, post("other.test", "/x", &[other], "{}")).await;
    assert_eq!(status, 403, "{text}");
    assert!(text.contains("other is read only"), "{text}");
    let logs = drain(&mut w);
    assert!(logs.iter().all(|l| l.what != What::Held), "{logs:?}");
    call(&w, CallMode::Changes, |g| {
        asks_every_change(&mut g.entries[0])
    });
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (status, _, text) =
        ask_in_time(&mut s, post("api.test", "/v1/payouts", &[SECRET_ON], "{}")).await;
    assert_eq!(status, 403, "{text}");
    assert!(text.contains("doesn't cover it"), "{text}");
}

/// **A server's call reaches its connections' hosts and the ones it
/// lists, and nothing else**, over `CONNECT` or plain `http://` alike,
/// unless it says any host.
#[tokio::test]
async fn a_call_reaches_only_its_connections_hosts_and_the_ones_it_lists() {
    let mut w = world().await;
    call(&w, CallMode::Reads, |_| {});
    let (status, ..) = connect_raw(w.proxy.addr(), "api.test:443", Some(&auth())).await;
    assert_eq!(status, 200);
    let (status, head, _) = connect_raw(w.proxy.addr(), "tunnel.test:443", Some(&auth())).await;
    assert_eq!(status, 403, "{head}");
    // On another port, even one of its connection's hosts isn't its.
    let (status, ..) = connect_raw(w.proxy.addr(), "api.test:8443", Some(&auth())).await;
    assert_eq!(status, 403);
    // Plain HTTP: the private host named for it, and nothing else.
    let port = w.plain_echo.port();
    let (status, _) = plain_get(&w, &format!("http://ha.lan:{port}/api/states"), &[]).await;
    assert_eq!(status, 200);
    let (status, _) = plain_get(&w, "http://plain.test/x", &[]).await;
    assert_eq!(status, 403);
    let logs = drain(&mut w);
    assert!(
        logs.iter()
            .any(|l| l.host == "tunnel.test"
                && l.reason.as_deref() == Some(crate::server::UNREACHED)),
        "{logs:?}"
    );
    call(&w, CallMode::Reads, |g| reach(g, "tunnel.test", 443));
    let (status, ..) = connect_raw(w.proxy.addr(), "tunnel.test:443", Some(&auth())).await;
    assert_eq!(status, 200);
    call(&w, CallMode::Reads, |g| {
        g.call.as_mut().unwrap().any_host = true
    });
    let (status, ..) = connect_raw(w.proxy.addr(), "tunnel.test:443", Some(&auth())).await;
    assert_eq!(status, 200);
    let (status, _) = plain_get(&w, "http://plain.test/x", &[]).await;
    assert_eq!(status, 200);
}

/// **Between calls its credentials are refused** -- revoked, so nothing in
/// the background uses the key -- and **the next call's grant works**
/// under the same secret, which its `HTTPS_PROXY` holds for its life.
#[tokio::test]
async fn between_calls_a_servers_credentials_are_refused_and_the_next_call_works() {
    let mut w = world().await;
    call(&w, CallMode::Reads, |_| {});
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (status, ..) = ask_in_time(&mut s, get("api.test", "/user", &[SECRET_ON])).await;
    assert_eq!(status, 200);
    w.proxy.revoke(TURN);
    let (status, ..) = connect_raw(w.proxy.addr(), "api.test:443", Some(&auth())).await;
    assert_eq!(status, 407);
    // **What was done before the call ended was never cut.**
    tokio::time::sleep(Duration::from_millis(50)).await;
    let logs = drain(&mut w);
    assert!(
        logs.iter().all(|l| !l
            .reason
            .as_deref()
            .is_some_and(|r| r.starts_with("cut short"))),
        "{logs:?}"
    );
    call(&w, CallMode::Reads, |_| {});
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (status, ..) = ask_in_time(&mut s, get("api.test", "/user", &[SECRET_ON])).await;
    assert_eq!(status, 200);
}

/// **A server's call is checked whole** (Ponto step 10a): no yeses, since
/// its card was the yes; a host name and a port for each other host; and
/// at most [`crate::REACH_MAX`] of them.
#[test]
fn a_servers_call_is_checked() {
    let mut g = grant(8123);
    g.call = Some(Call {
        mode: CallMode::Changes,
        reach: vec![HostPort {
            host: "api.example.com".into(),
            port: 8443,
        }],
        any_host: false,
    });
    check_grant(&g).unwrap();
    let mut yes = g.clone();
    yes.allowed = vec![Allowed {
        id: "y1".into(),
        connection: "echo".into(),
        method: "POST".into(),
        host: "api.test".into(),
        port: 443,
        path: "/x".into(),
        query: None,
        content_type: None,
        body_sha256: "ab".repeat(32),
        keyless: false,
        operation: None,
        store_from: None,
        paste: None,
    }];
    let why = format!("{:#}", check_grant(&yes).unwrap_err());
    assert!(why.contains("carries no yeses"), "{why}");
    for (host, port) in [("API.example.com", 443), ("10.0.0.1", 443), ("x.test", 0)] {
        let mut bad = g.clone();
        bad.call.as_mut().unwrap().reach = vec![HostPort {
            host: host.into(),
            port,
        }];
        assert!(check_grant(&bad).is_err(), "{host}:{port}");
    }
    let mut many = g.clone();
    many.call.as_mut().unwrap().reach = (0..=crate::REACH_MAX)
        .map(|i| HostPort {
            host: format!("h{i}.example.com"),
            port: 443,
        })
        .collect();
    assert!(check_grant(&many).is_err());
}
