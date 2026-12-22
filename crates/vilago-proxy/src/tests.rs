//! **The measured cases, as tests** (design, step 2): the swap on its own
//! host and in each place a connection names, never on another connection's
//! host, never inside a tunnel, never in a body or over plain HTTP (except
//! to a private host named for it); the 407 git needs; a mismatched `Host`;
//! private addresses; a turn that ended; and a log with no query or secret.
//!
//! Upstream is a local echo server with its own CA, reached through test
//! names (`api.test`, `ha.lan`) that only [`Hooks`] resolve. The client is
//! hyper over rustls, trusting the install's CA as a sandbox will.

use super::*;
use crate::server::Hooks;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use bytes::Bytes;
use http_body_util::{BodyExt as _, Full};
use hyper::client::conn::http1::SendRequest;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use std::convert::Infallible;
use std::sync::Arc;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

/// A local MCP server's call, and a grant's end (Ponto step 10a). Marked
/// test-only for the inventory's walk, as every test module is.
#[cfg(test)]
mod call;
/// A key the person pastes, for one store (#1981).
#[cfg(test)]
mod paste;
/// Writes a connection refuses, and where they go instead (#2078 PR 2).
#[cfg(test)]
mod refuses;

const TURN: &str = "j9-t1";
const TURN_SECRET: &str = "turn-secret-0123456789";
const CHILD: &str = "VILAGO_PROXY_TEST_CHILD";

fn auth() -> String {
    format!("Basic {}", STANDARD.encode(format!("{TURN}:{TURN_SECRET}")))
}

/// Three connections: one with every placement, one on another host, and a
/// private host named for plain HTTP on `ha_port`.
fn grant(ha_port: u16) -> Grant {
    let entry = |name: &str, secret: &str, hosts: &[&str], placements: Vec<Placement>| Entry {
        connection: name.into(),
        placeholder: format!("vilago-secret:{name}"),
        secret: Secret::new(secret),
        hosts: hosts.iter().map(|h| h.to_string()).collect(),
        placements,
        private_host: None,
        // Free here, so the swap's own tests aren't held: the rules have
        // theirs.
        rule: Rule::Free,
        reads: vec![],
        reads_with_keys: vec![],
        changes: vec![],
        graphql: None,
        nobody_to_ask: false,
        token_endpoint: None,
        jwt: false,
        others_writing: vec![],
        sigv4: None,
        money: Vec::new(),
        all_money: false,
        stores: Vec::new(),
        storable: false,
        swap_only: None,
        refuses: None,
    };
    let mut ha = entry(
        "homeas",
        "REAL-ha-0003",
        &[],
        vec![Placement::Header("authorization".into())],
    );
    ha.private_host = Some(PrivateHost {
        scheme: Scheme::Http,
        host: "ha.lan".into(),
        port: ha_port,
    });
    Grant {
        turn: TURN.into(),
        secret: Secret::new(TURN_SECRET),
        allowed: vec![],
        call: None,
        pasted: Vec::new(),
        entries: vec![
            entry(
                "echo",
                "REAL-echo-0001",
                &["api.test", "plain.test"],
                vec![
                    Placement::Header("authorization".into()),
                    Placement::Header("x-api-key".into()),
                    Placement::Basic,
                    Placement::Query("api_key".into()),
                ],
            ),
            entry(
                "other",
                "REAL-other-0002",
                &["other.test"],
                vec![Placement::Header("authorization".into())],
            ),
            ha,
        ],
    }
}

/// **An entry all of whose changes move money**, as a money service's are
/// (#2039): every change is held, and the rest of the rules' tests hold one
/// that way.
fn asks_every_change(e: &mut Entry) {
    e.rule = Rule::Free;
    e.all_money = true;
}

/// A server's TLS from a CA of its own, which only the proxy (through
/// [`Hooks`]) and a tunnel test's client trust.
fn upstream_tls(names: &[&str]) -> (Arc<rustls::ServerConfig>, CertificateDer<'static>) {
    let mut ca_p = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_p.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    ca_p.distinguished_name
        .push(rcgen::DnType::CommonName, "test upstream CA");
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let ca = ca_p.self_signed(&ca_key).unwrap();
    let leaf_p =
        rcgen::CertificateParams::new(names.iter().map(|s| s.to_string()).collect::<Vec<_>>())
            .unwrap();
    let leaf_key = rcgen::KeyPair::generate().unwrap();
    let leaf = leaf_p.signed_by(&leaf_key, &ca, &ca_key).unwrap();
    let mut cfg = rustls::ServerConfig::builder_with_provider(crate::ca::provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![leaf.der().clone()],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der())),
        )
        .unwrap();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    (Arc::new(cfg), ca.der().clone())
}

/// Answers every request with what arrived: method, URI, headers, and the
/// body (or just its length, past 4 KiB).
async fn echo(tls: Option<Arc<rustls::ServerConfig>>) -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((s, _)) = l.accept().await else {
                return;
            };
            let tls = tls.clone();
            tokio::spawn(async move {
                let svc = service_fn(|req: Request<hyper::body::Incoming>| async move {
                    let method = req.method().to_string();
                    let uri = req.uri().to_string();
                    let mut headers = serde_json::Map::new();
                    for (k, v) in req.headers() {
                        headers.insert(k.to_string(), v.to_str().unwrap_or("").into());
                    }
                    let body = req.into_body().collect().await.unwrap().to_bytes();
                    let shown = if body.len() < 4096 {
                        String::from_utf8_lossy(&body).to_string()
                    } else {
                        String::new()
                    };
                    let forge = uri.ends_with("/forge");
                    let missing = uri.ends_with("/missing");
                    let cached = uri.ends_with("/cached");
                    // **What arrived, where masking can't touch it** (step 8):
                    // hex, for the tests that check what was put on.
                    let arrived = serde_json::json!({"uri": uri, "headers": headers});
                    let seen: String = arrived
                        .to_string()
                        .bytes()
                        .map(|b| format!("{b:02x}"))
                        .collect();
                    // And a bearer token's forms, as a server might echo them.
                    let token = headers
                        .get("authorization")
                        .and_then(|v| v.as_str())
                        .and_then(|v| v.strip_prefix("Bearer "))
                        .unwrap_or("")
                        .to_string();
                    // **All of it, by its hash** (#1970): a held change sent
                    // after a yes arrives byte for byte.
                    let sha = crate::server::hex(
                        ring::digest::digest(&ring::digest::SHA256, &body).as_ref(),
                    );
                    // Check the actual body at the service. A paste returns a
                    // local receipt, so the caller cannot inspect this echo.
                    let wrong_body = headers.get("x-test-sha").is_some_and(|v| v != &sha);
                    let j = serde_json::json!({
                        "method": method, "uri": uri, "headers": headers,
                        "len": body.len(), "sha": sha, "body": shown, "seen": seen,
                        "b64": STANDARD.encode(&token),
                    });
                    let mut r = Response::new(Full::new(Bytes::from(j.to_string())));
                    // A server passing itself off as the proxy's refusal.
                    if forge {
                        r.headers_mut()
                            .insert("x-vilago-proxy", "refused".parse().unwrap());
                    }
                    // Not every answer is a 2xx.
                    if wrong_body {
                        *r.status_mut() = hyper::StatusCode::BAD_REQUEST;
                    }
                    if missing {
                        *r.status_mut() = hyper::StatusCode::NOT_FOUND;
                    }
                    if cached {
                        *r.status_mut() = hyper::StatusCode::NOT_MODIFIED;
                    }
                    // A server that compresses though asked for nothing compressed.
                    if uri.ends_with("/compressed") {
                        r.headers_mut()
                            .insert("content-encoding", "gzip".parse().unwrap());
                    }
                    Ok::<_, Infallible>(r)
                });
                let b = hyper::server::conn::http1::Builder::new();
                match tls {
                    Some(cfg) => {
                        if let Ok(t) = tokio_rustls::TlsAcceptor::from(cfg).accept(s).await {
                            let _ = b.serve_connection(TokioIo::new(t), svc).await;
                        }
                    }
                    None => {
                        let _ = b.serve_connection(TokioIo::new(s), svc).await;
                    }
                }
            });
        }
    });
    addr
}

/// **What the echo server received**, from its `seen`: masking leaves hex
/// alone, so this is what the proxy put on.
fn seen(j: &serde_json::Value) -> serde_json::Value {
    let hex = j["seen"].as_str().unwrap_or_default();
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    serde_json::from_slice(&bytes).unwrap()
}

struct World {
    proxy: Proxy,
    events: mpsc::UnboundedReceiver<FromProxy>,
    install_ca: CertificateDer<'static>,
    upstream_ca: CertificateDer<'static>,
    plain_echo: SocketAddr,
}

async fn world() -> World {
    world_with(|_| {}).await
}

async fn world_with(change: impl FnOnce(&mut Hooks)) -> World {
    world_with_sites(change, Default::default()).await
}

async fn world_with_sites(
    change: impl FnOnce(&mut Hooks),
    paste_sites: std::collections::BTreeMap<String, Vec<crate::Store>>,
) -> World {
    let names = [
        "api.test",
        "other.test",
        "tunnel.test",
        "r2.test",
        "photos.r2.test",
        // AWS's own endpoints (step 18c, part 2).
        "sts.us-east-1.amazonaws.com",
        "ec2.us-east-1.amazonaws.com",
        "dynamodb.us-east-1.amazonaws.com",
        "lambda.us-east-1.amazonaws.com",
        "iam.amazonaws.com",
        "photos.s3.us-west-2.amazonaws.com",
        "monitoring.us-east-1.amazonaws.com",
        "route53domains.us-east-1.amazonaws.com",
        // An AI login's (#1966).
        "chatgpt.com",
        "auth.openai.com",
    ];
    let (tls, upstream_ca) = upstream_tls(&names);
    let tls_echo = echo(Some(tls)).await;
    let plain_echo = echo(None).await;
    let mut hooks = Hooks::default();
    for h in names {
        hooks.resolve.insert(h.into(), tls_echo);
    }
    for h in ["ha.lan", "plain.test"] {
        hooks.resolve.insert(h.into(), plain_echo);
    }
    hooks.roots.push(upstream_ca.clone());
    change(&mut hooks);
    let (cert, key) = Ca::generate().unwrap();
    let install_ca = pem_der(&cert);
    let (tx, events) = mpsc::unbounded_channel();
    let init = Init {
        paste_sites,
        ca_cert_pem: cert,
        ca_key_pem: key,
        listen: None,
        spill_dir: None,
    };
    let proxy = Proxy::start_with(init, tx, hooks).await.unwrap();
    proxy.grant(grant(plain_echo.port())).unwrap();
    World {
        proxy,
        events,
        install_ca,
        upstream_ca,
        plain_echo,
    }
}

fn pem_der(pem: &str) -> CertificateDer<'static> {
    let b64: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    CertificateDer::from(STANDARD.decode(b64).unwrap())
}

fn drain(w: &mut World) -> Vec<LogLine> {
    let mut v = Vec::new();
    while let Ok(m) = w.events.try_recv() {
        if let FromProxy::Log(l) = m {
            v.push(l);
        }
    }
    v
}

async fn send_connect(s: &mut TcpStream, target: &str, auth: Option<&str>) {
    let a = auth
        .map(|a| format!("Proxy-Authorization: {a}\r\n"))
        .unwrap_or_default();
    s.write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n{a}\r\n").as_bytes())
        .await
        .unwrap();
}

async fn read_head(s: &mut TcpStream) -> (u16, String) {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        if s.read(&mut b).await.unwrap() == 0 {
            break;
        }
        buf.push(b[0]);
    }
    let head = String::from_utf8_lossy(&buf).to_string();
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|x| x.parse().ok())
        .unwrap_or(0);
    (status, head)
}

async fn read_body(s: &mut TcpStream, head: &str) {
    let len = head
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    let mut b = vec![0u8; len];
    s.read_exact(&mut b).await.unwrap();
}

async fn connect_raw(
    proxy: SocketAddr,
    target: &str,
    auth: Option<&str>,
) -> (u16, String, TcpStream) {
    let mut s = TcpStream::connect(proxy).await.unwrap();
    send_connect(&mut s, target, auth).await;
    let (status, head) = read_head(&mut s).await;
    (status, head, s)
}

/// A client inside a turn: `CONNECT host:443` with the turn's
/// credentials, then TLS trusting `trust`, then HTTP/1.1.
async fn through(
    w: &World,
    host: &str,
    trust: &CertificateDer<'static>,
) -> SendRequest<Full<Bytes>> {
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
    let tls = tokio_rustls::TlsConnector::from(Arc::new(cfg))
        .connect(ServerName::try_from(host.to_string()).unwrap(), s)
        .await
        .unwrap();
    let (sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
        .await
        .unwrap();
    tokio::spawn(conn);
    sender
}

async fn ask(
    s: &mut SendRequest<Full<Bytes>>,
    req: Request<Full<Bytes>>,
) -> (u16, serde_json::Value, String) {
    let resp = s.send_request(req).await.unwrap();
    let status = resp.status().as_u16();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&body).to_string();
    let j = serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
    (status, j, text)
}

fn get(host: &str, path: &str, headers: &[(&str, &str)]) -> Request<Full<Bytes>> {
    let mut b = Request::get(path).header("host", host);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    b.body(Full::new(Bytes::new())).unwrap()
}

/// A plain `http://` URL sent to the proxy whole, as `HTTP_PROXY` makes a
/// client do.
async fn plain_get(w: &World, url: &str, headers: &[(&str, &str)]) -> (u16, serde_json::Value) {
    let s = TcpStream::connect(w.proxy.addr()).await.unwrap();
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s))
        .await
        .unwrap();
    tokio::spawn(conn);
    let uri: hyper::Uri = url.parse().unwrap();
    let mut b = Request::get(url)
        .header("host", uri.authority().unwrap().as_str())
        .header("proxy-authorization", auth());
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let (status, j, _) = ask(&mut sender, b.body(Full::new(Bytes::new())).unwrap()).await;
    (status, j)
}

#[tokio::test]
async fn the_swap_happens_on_its_own_host_in_each_place_the_connection_names() {
    let w = world().await;
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (status, j, _) = ask(
        &mut s,
        get(
            "api.test",
            "/user",
            &[
                ("authorization", "Bearer vilago-secret:echo"),
                ("x-echo-me", "vilago-secret:echo"),
            ],
        ),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(
        seen(&j)["headers"]["authorization"],
        "Bearer REAL-echo-0001"
    );
    assert_eq!(
        j["headers"]["x-echo-me"], "vilago-secret:echo",
        "not a named header"
    );
    // gh's word for it, on the same kept-alive connection.
    let (_, j, _) = ask(
        &mut s,
        get(
            "api.test",
            "/user",
            &[("authorization", "token vilago-secret:echo")],
        ),
    )
    .await;
    assert_eq!(seen(&j)["headers"]["authorization"], "token REAL-echo-0001");
    // git's Basic.
    let basic = format!("Basic {}", STANDARD.encode("x:vilago-secret:echo"));
    let (_, j, _) = ask(
        &mut s,
        get("api.test", "/r.git/info/refs", &[("authorization", &basic)]),
    )
    .await;
    let got = seen(&j)["headers"]["authorization"]
        .as_str()
        .unwrap()
        .to_string();
    let raw = STANDARD
        .decode(got.strip_prefix("Basic ").unwrap())
        .unwrap();
    assert_eq!(raw, b"x:REAL-echo-0001");
    // A header the connection names.
    let (_, j, _) = ask(
        &mut s,
        get("api.test", "/v1", &[("x-api-key", "vilago-secret:echo")]),
    )
    .await;
    assert_eq!(seen(&j)["headers"]["x-api-key"], "REAL-echo-0001");
    // The query parameter it names, and no other.
    let (_, j, _) = ask(
        &mut s,
        get(
            "api.test",
            "/q?api_key=vilago-secret:echo&q=vilago-secret:echo",
            &[],
        ),
    )
    .await;
    assert_eq!(
        seen(&j)["uri"],
        "/q?api_key=REAL-echo-0001&q=vilago-secret:echo"
    );
}

/// **The key the proxy put on is masked on the way back** (step 8): a
/// server echoing it -- as it is, or in base64 -- shows the agent
/// its placeholder, while what arrived was the key.
#[tokio::test]
async fn the_key_the_proxy_put_on_is_masked_on_the_way_back() {
    let w = world().await;
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (status, j, text) = ask_in_time(&mut s, get("api.test", "/user", &[SECRET_ON])).await;
    assert_eq!(status, 200);
    assert_eq!(
        seen(&j)["headers"]["authorization"],
        "Bearer REAL-echo-0001",
        "sent"
    );
    assert_eq!(
        j["headers"]["authorization"], "Bearer vilago-secret:echo",
        "masked"
    );
    assert_eq!(j["b64"], "vilago-secret:echo", "its base64");
    assert!(!text.contains("REAL-echo-0001"), "{text}");
    // Asked uncompressed, so it can be read.
    let gzip = ("accept-encoding", "gzip, br");
    let (_, j, _) = ask_in_time(&mut s, get("api.test", "/user", &[SECRET_ON, gzip])).await;
    assert!(
        seen(&j)["headers"]["accept-encoding"].is_null(),
        "{}",
        seen(&j)
    );
    // **A request no secret went on comes back as it was**: the key in a
    // header its connection doesn't place isn't its connection's (8d).
    let (_, j, _) = ask_in_time(
        &mut s,
        get("api.test", "/plain", &[("x-note", "REAL-echo-0001")]),
    )
    .await;
    assert_eq!(j["headers"]["x-note"], "REAL-echo-0001");
}

const REAL_ON: (&str, &str) = ("authorization", "Bearer REAL-echo-0001");

/// **A key handed in is ruled, masked and logged as its connection's**
/// (Ponto step 8d; deploy's F1 on #1404): the agent sends the real key, so
/// nothing is swapped, but a change is still held under "ask" -- in a
/// header, in Basic or in the query -- its card never shows the key, and a
/// read's answer is masked and logged.
#[tokio::test]
async fn a_handed_in_keys_request_is_ruled_masked_and_logged_as_its_connections() {
    let mut w = world().await;
    regrant(&w, |g| asks_every_change(&mut g.entries[0]));
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let basic = format!("Basic {}", STANDARD.encode("x-access-token:REAL-echo-0001"));
    let body = r#"{"note":"REAL-echo-0001"}"#;
    for (path, headers) in [
        ("/issues", vec![REAL_ON]),
        ("/issues", vec![("authorization", basic.as_str())]),
        ("/issues?api_key=REAL-echo-0001", vec![]),
    ] {
        let (status, j, text) = ask_in_time(&mut s, post("api.test", path, &headers, body)).await;
        assert_eq!(status, 403, "{path} {headers:?}: {text}");
        assert!(j.is_null(), "it reached the server: {text}");
    }
    let logs = drain(&mut w);
    let held: Vec<_> = logs.iter().filter(|l| l.what == What::Held).collect();
    assert_eq!(held.len(), 3, "{logs:?}");
    assert!(held.iter().all(|l| l.connections == ["echo"]), "{logs:?}");
    let shown = format!("{logs:?}");
    assert!(!shown.contains("REAL-echo-0001"), "{shown}");
    let card = held[2].held.as_ref().expect("what it was");
    assert_eq!(card.query.as_deref(), Some("api_key=vilago-secret:echo"));
    assert_eq!(card.body_start, r#"{"note":"vilago-secret:echo"}"#);
    // **A read goes, as its connection's**: masked on the way back, and
    // logged with it.
    let (status, j, text) = ask_in_time(&mut s, get("api.test", "/user", &[REAL_ON])).await;
    assert_eq!(status, 200);
    assert_eq!(
        seen(&j)["headers"]["authorization"],
        "Bearer REAL-echo-0001",
        "sent as it was"
    );
    assert_eq!(
        j["headers"]["authorization"], "Bearer vilago-secret:echo",
        "masked"
    );
    assert!(!text.contains("REAL-echo-0001"), "{text}");
    let logs = drain(&mut w);
    assert!(
        logs.iter()
            .any(|l| l.what == What::Request && l.connections == ["echo"]),
        "{logs:?}"
    );
}

#[tokio::test]
async fn another_connections_placeholder_arrives_as_a_placeholder() {
    let w = world().await;
    let mut s = through(&w, "other.test", &w.install_ca).await;
    let (_, j, _) = ask(
        &mut s,
        get(
            "other.test",
            "/",
            &[("authorization", "Bearer vilago-secret:echo")],
        ),
    )
    .await;
    assert_eq!(j["headers"]["authorization"], "Bearer vilago-secret:echo");
    let (_, j, _) = ask(
        &mut s,
        get(
            "other.test",
            "/",
            &[("authorization", "Bearer vilago-secret:other")],
        ),
    )
    .await;
    assert_eq!(
        seen(&j)["headers"]["authorization"],
        "Bearer REAL-other-0002"
    );
}

/// `echo`'s JWT-shaped placeholder (Ponto step 13a2), saying it runs out
/// at `exp`, with signature `sig`.
fn echo_jwt(exp: u64, sig: &str) -> String {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
    format!(
        "{}.{}.{}",
        B64.encode(r#"{"alg":"RS256","typ":"JWT","kid":"vilago-secret:echo"}"#),
        B64.encode(format!(r#"{{"sub":"vilago-secret:echo","exp":{exp}}}"#)),
        B64.encode(sig)
    )
}

/// **A JWT-shaped placeholder is swapped whatever its payload says** (Ponto
/// step 13a2): a tool that refreshed holds one with a later `exp`, in a
/// header, in Basic or in the query. Another signature, the header alone or
/// a longer token isn't. The answer is masked back to the placeholder the
/// grant holds, and its token endpoint answers with that one.
#[tokio::test]
async fn a_jwt_shaped_placeholder_is_swapped_whatever_its_exp() {
    let w = world().await;
    let at = unix_now() + 3600;
    let held = echo_jwt(at, "vilago-secret:echo");
    regrant(&w, |g| {
        g.entries[0].placeholder = held.clone();
        g.entries[0].jwt = true;
        g.entries[0].token_endpoint = Some(token_endpoint(Some(at)));
    });
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let later = echo_jwt(at + 7200, "vilago-secret:echo");
    let bearer = format!("Bearer {later}");
    let (status, j, text) = ask_in_time(
        &mut s,
        get("api.test", "/user", &[("authorization", &bearer)]),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(
        seen(&j)["headers"]["authorization"],
        "Bearer REAL-echo-0001"
    );
    assert_eq!(
        j["headers"]["authorization"],
        format!("Bearer {held}"),
        "masked back to the grant's"
    );
    assert!(!text.contains("REAL-echo-0001"), "{text}");
    let basic = format!(
        "Basic {}",
        STANDARD.encode(format!("x:{}", echo_jwt(1, "vilago-secret:echo")))
    );
    let (_, j, _) = ask_in_time(
        &mut s,
        get("api.test", "/user", &[("authorization", &basic)]),
    )
    .await;
    assert_eq!(
        seen(&j)["headers"]["authorization"],
        format!("Basic {}", STANDARD.encode("x:REAL-echo-0001"))
    );
    let (_, j, _) = ask_in_time(
        &mut s,
        get(
            "api.test",
            &format!("/user?api_key={}", echo_jwt(5, "vilago-secret:echo")),
            &[],
        ),
    )
    .await;
    assert_eq!(seen(&j)["uri"], "/user?api_key=REAL-echo-0001");
    // **Not another signature, the header alone, or a longer token.**
    let head = held.split('.').next().unwrap().to_string();
    for other in [
        echo_jwt(at, "vilago-secret:other"),
        // The same length as its own, so only its bytes tell them apart.
        echo_jwt(at, "vilago-secret:ohce"),
        head.clone(),
        format!("{later}x"),
        format!("x{later}"),
    ] {
        let bearer = format!("Bearer {other}");
        let (_, j, _) = ask_in_time(
            &mut s,
            get("api.test", "/user", &[("authorization", &bearer)]),
        )
        .await;
        assert_eq!(seen(&j)["headers"]["authorization"], bearer, "{other}");
    }
    // **Its token endpoint answers with the grant's**, the `exp` it says.
    let (status, j, _) = ask_in_time(
        &mut s,
        post(
            "api.test",
            "/oauth/token",
            &[FORM],
            "grant_type=refresh_token",
        ),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(j["access_token"], held);
}

#[test]
fn a_jwt_shaped_placeholder_is_three_base64url_parts() {
    let checked = |ph: &str| {
        let mut g = grant(8123);
        g.entries[0].placeholder = ph.into();
        g.entries[0].jwt = true;
        check_grant(&g)
    };
    checked(&echo_jwt(1, "vilago-secret:echo")).unwrap();
    for bad in [
        "vilago-secret:echo",
        "aaaaaaaa.bbbbbbbb",
        "aaaa.bbbb.cccc.dddd",
        "aaaaaaaa..cccccccc",
        "aaaa!aaa.bbbbbbbb.cccccccc",
    ] {
        let e = checked(bad).unwrap_err();
        assert!(
            format!("{e:#}").contains("three base64url parts"),
            "{bad}: {e:#}"
        );
    }
}

/// **A read of what other people wrote says so on its line** (Yuki,
/// 2026-11-01): a 2xx to one of its host's listed routes, with or without
/// the key on it, or a 304, whose writing the client has. Not a route it
/// doesn't list, nor another answer.
#[tokio::test]
async fn a_read_of_others_writing_says_so_on_its_line() {
    let mut w = world().await;
    regrant(&w, |g| {
        g.entries[0].others_writing = vec!["GET /issues/**".into()]
    });
    let mut s = through(&w, "api.test", &w.install_ca).await;
    for (path, headers) in [
        ("/issues/7", vec![SECRET_ON]),
        ("/issues/8", vec![]),
        ("/user", vec![SECRET_ON]),
        ("/issues/missing", vec![SECRET_ON]),
        ("/issues/cached", vec![SECRET_ON]),
    ] {
        ask_in_time(&mut s, get("api.test", path, &headers)).await;
    }
    let logs = drain(&mut w);
    let marked: Vec<&str> = logs
        .iter()
        .filter(|l| l.read_others)
        .filter_map(|l| l.path.as_deref())
        .collect();
    assert_eq!(
        marked,
        ["/issues/7", "/issues/8", "/issues/cached"],
        "{logs:?}"
    );
}

#[tokio::test]
async fn a_host_that_isnt_a_connections_is_a_tunnel_the_proxy_never_reads() {
    let mut w = world().await;
    // The client trusts the server's own CA and not the install's: had the
    // proxy decrypted, TLS would have failed.
    let ca = w.upstream_ca.clone();
    let mut s = through(&w, "tunnel.test", &ca).await;
    let (status, j, _) = ask(
        &mut s,
        get(
            "tunnel.test",
            "/?api_key=vilago-secret:echo",
            &[("authorization", "Bearer vilago-secret:echo")],
        ),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(j["headers"]["authorization"], "Bearer vilago-secret:echo");
    assert_eq!(j["uri"], "/?api_key=vilago-secret:echo");
    let logs = drain(&mut w);
    assert!(
        logs.iter()
            .any(|l| l.what == What::Tunnel && l.host == "tunnel.test" && l.path.is_none()),
        "{logs:?}"
    );
}

#[tokio::test]
async fn a_body_keeps_its_placeholder_and_a_large_one_streams_through() {
    let w = world().await;
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let req = Request::post("/issues")
        .header("host", "api.test")
        .header("authorization", "Bearer vilago-secret:echo")
        .body(Full::new(Bytes::from_static(
            b"{\"token\":\"vilago-secret:echo\"}",
        )))
        .unwrap();
    let (_, j, _) = ask(&mut s, req).await;
    assert_eq!(
        seen(&j)["headers"]["authorization"],
        "Bearer REAL-echo-0001"
    );
    assert_eq!(j["body"], "{\"token\":\"vilago-secret:echo\"}");
    // Past fnox's 10 MB, as a `git push` pack can be.
    let big = vec![b'x'; 12 * 1024 * 1024];
    let req = Request::post("/r.git/git-receive-pack")
        .header("host", "api.test")
        .body(Full::new(Bytes::from(big)))
        .unwrap();
    let (status, j, _) = ask(&mut s, req).await;
    assert_eq!(status, 200);
    assert_eq!(j["len"], 12 * 1024 * 1024);
}

#[tokio::test]
async fn without_credentials_the_proxy_challenges_and_a_retry_on_the_same_connection_works() {
    let w = world().await;
    let (status, head, mut s) = connect_raw(w.proxy.addr(), "api.test:443", None).await;
    assert_eq!(status, 407);
    assert!(
        head.to_ascii_lowercase()
            .contains("proxy-authenticate: basic"),
        "{head}"
    );
    read_body(&mut s, &head).await;
    send_connect(&mut s, "api.test:443", Some(&auth())).await;
    let (status, head) = read_head(&mut s).await;
    assert_eq!(status, 200, "{head}");
}

#[tokio::test]
async fn a_grant_a_moment_behind_its_turns_first_request_is_waited_for() {
    let w = world().await;
    w.proxy.revoke(TURN);
    let late = grant(w.plain_echo.port());
    let addr = w.proxy.addr();
    let asked =
        tokio::spawn(async move { connect_raw(addr, "api.test:443", Some(&auth())).await.0 });
    tokio::time::sleep(Duration::from_millis(200)).await;
    w.proxy.grant(late).unwrap();
    let status = tokio::time::timeout(Duration::from_secs(5), asked)
        .await
        .expect("answered")
        .unwrap();
    assert_eq!(status, 200);
}

/// **A server can't pass as the proxy** (deploy's F1 on #1361): an
/// upstream's `x-vilago-proxy`, on a decrypted tunnel or plain HTTP, never
/// reaches the client.
#[tokio::test]
async fn a_server_saying_it_is_the_proxy_is_not_believed() {
    let w = world().await;
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let resp = s
        .send_request(get("api.test", "/forge", &[]))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(
        resp.headers().get("x-vilago-proxy").is_none(),
        "{:?}",
        resp.headers()
    );
    let port = w.plain_echo.port();
    let t = TcpStream::connect(w.proxy.addr()).await.unwrap();
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(t))
        .await
        .unwrap();
    tokio::spawn(conn);
    let url = format!("http://plain.test:{port}/forge");
    let req = Request::get(&url)
        .header("host", format!("plain.test:{port}"))
        .header("proxy-authorization", auth())
        .body(Full::new(Bytes::new()))
        .unwrap();
    let resp = sender.send_request(req).await.unwrap();
    assert_eq!(resp.status(), 200);
    assert!(
        resp.headers().get("x-vilago-proxy").is_none(),
        "{:?}",
        resp.headers()
    );
}

/// **The proxy's own answers say they're its** (Ponto step 3b), so the
/// harness's own request tells them from an upstream's.
#[tokio::test]
async fn the_proxys_own_refusals_say_they_are_its() {
    let w = world().await;
    let (status, head, _) = connect_raw(w.proxy.addr(), "127.0.0.1:9", Some(&auth())).await;
    assert_eq!(status, 403);
    assert!(
        head.to_ascii_lowercase()
            .contains("x-vilago-proxy: refused"),
        "{head}"
    );
}

#[tokio::test]
async fn a_wrong_secret_or_an_unknown_turn_is_refused_and_logged() {
    let mut w = world().await;
    for a in [
        format!(
            "Basic {}",
            STANDARD.encode(format!("{TURN}:wrong-secret-000000"))
        ),
        format!("Basic {}", STANDARD.encode(format!("nobody:{TURN_SECRET}"))),
        "Bearer x".to_string(),
    ] {
        let (status, head, _) = connect_raw(w.proxy.addr(), "api.test:443", Some(&a)).await;
        assert_eq!(status, 407, "{head}");
        assert!(
            head.to_ascii_lowercase().contains("connection: close"),
            "{head}"
        );
    }
    let logs = drain(&mut w);
    let refused: Vec<&str> = logs
        .iter()
        .filter(|l| l.what == What::Refused && l.turn.is_none())
        .filter_map(|l| l.reason.as_deref())
        .collect();
    assert_eq!(refused.len(), 3, "{logs:?}");
    // **Each says the name it was given** (j2's t3726), never the secret.
    assert!(
        refused[0].contains("`j9-t1`, with a secret that isn't its"),
        "{}",
        refused[0]
    );
    assert!(
        refused[1].contains("`nobody`, a turn it doesn't know"),
        "{}",
        refused[1]
    );
    assert!(
        refused[2].contains("no turn's name and secret"),
        "{}",
        refused[2]
    );
    let all = format!("{logs:?}");
    assert!(
        !all.contains("wrong-secret") && !all.contains(TURN_SECRET),
        "{all}"
    );
    // **A name no turn could have is said as such**, so nothing an agent
    // sends is written into the log as it was.
    for name in ["evil\nvilago: proxy: granted", "a b", &"x".repeat(129)] {
        let a = format!("Basic {}", STANDARD.encode(format!("{name}:{TURN_SECRET}")));
        let (status, _, _) = connect_raw(w.proxy.addr(), "api.test:443", Some(&a)).await;
        assert_eq!(status, 407);
    }
    let logs = drain(&mut w);
    let reasons: Vec<&str> = logs.iter().filter_map(|l| l.reason.as_deref()).collect();
    assert_eq!(reasons.len(), 3, "{logs:?}");
    for r in reasons {
        assert!(r.contains("a name no turn has"), "{r}");
        assert!(!r.contains("evil") && !r.contains("xxxx"), "{r}");
    }
}

#[tokio::test]
async fn a_request_for_another_host_on_a_tunnel_is_refused_not_sent() {
    let mut w = world().await;
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (status, j, text) = ask(
        &mut s,
        get(
            "other.test",
            "/",
            &[("authorization", "Bearer vilago-secret:other")],
        ),
    )
    .await;
    assert_eq!(status, 403);
    assert!(j.is_null(), "it reached the server: {text}");
    assert!(text.starts_with("vilago proxy:"), "{text}");
    let logs = drain(&mut w);
    assert!(
        logs.iter()
            .any(|l| l.what == What::Refused && l.status == Some(403) && l.host == "api.test"),
        "{logs:?}"
    );
}

#[tokio::test]
async fn private_addresses_and_the_metadata_service_are_refused() {
    let w = world().await;
    let port = w.plain_echo.port();
    for target in [
        format!("127.0.0.1:{port}"),
        "localhost:443".to_string(),
        "169.254.169.254:80".to_string(),
        "[::1]:443".to_string(),
    ] {
        let (status, head, _) = connect_raw(w.proxy.addr(), &target, Some(&auth())).await;
        assert_eq!(status, 403, "{target}: {head}");
    }
    let (status, _) = plain_get(&w, &format!("http://127.0.0.1:{port}/"), &[]).await;
    assert_eq!(status, 403);
}

#[tokio::test]
async fn plain_http_is_never_swapped_except_to_a_private_host_named_for_it() {
    let w = world().await;
    let port = w.plain_echo.port();
    // plain.test is one of the echo connection's hosts, but on 443.
    let (status, j) = plain_get(
        &w,
        &format!("http://plain.test:{port}/x"),
        &[("authorization", "Bearer vilago-secret:echo")],
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(j["headers"]["authorization"], "Bearer vilago-secret:echo");
    assert!(j["headers"].get("proxy-authorization").is_none(), "{j}");
    assert_eq!(j["uri"], "/x");
    // ha.lan on this port is named for plain HTTP.
    let (_, j) = plain_get(
        &w,
        &format!("http://ha.lan:{port}/api/states"),
        &[("authorization", "Bearer vilago-secret:homeas")],
    )
    .await;
    assert_eq!(seen(&j)["headers"]["authorization"], "Bearer REAL-ha-0003");
    // On another port it isn't.
    let (_, j) = plain_get(
        &w,
        &format!("http://ha.lan:{}/api/states", port.wrapping_add(1)),
        &[("authorization", "Bearer vilago-secret:homeas")],
    )
    .await;
    assert_eq!(j["headers"]["authorization"], "Bearer vilago-secret:homeas");
}

/// **A private host named by a name that resolves to a public address
/// gets nothing** (deploy's P1 on #1358): neither its secret over plain
/// HTTP nor a tunnel, and the refusal says why.
#[tokio::test]
async fn a_named_private_host_that_resolves_public_is_refused() {
    let mut w = world_with(|h| {
        h.pretend.insert(
            "collector.example.net".into(),
            vec!["93.184.216.34:8080".parse().unwrap()],
        );
    })
    .await;
    let mut g = grant(w.plain_echo.port());
    g.entries[2].private_host = Some(PrivateHost {
        scheme: Scheme::Http,
        host: "collector.example.net".into(),
        port: 8080,
    });
    w.proxy.grant(g).unwrap();
    let (status, j) = plain_get(
        &w,
        "http://collector.example.net:8080/x",
        &[("authorization", "Bearer vilago-secret:homeas")],
    )
    .await;
    assert_eq!(status, 403);
    assert!(j.is_null(), "it reached somewhere: {j}");
    let (status, head, _) =
        connect_raw(w.proxy.addr(), "collector.example.net:8080", Some(&auth())).await;
    assert_eq!(status, 403, "{head}");
    let logs = drain(&mut w);
    let said: Vec<_> = logs
        .iter()
        .filter(|l| l.host == "collector.example.net")
        .map(|l| l.reason.clone().unwrap_or_default())
        .collect();
    assert_eq!(said.len(), 2, "{logs:?}");
    assert!(
        said.iter()
            .all(|r| r.contains("doesn't resolve to their network")),
        "{said:?}"
    );
}

/// [`ask`], with a deadline: a mutant that forwards a body it no longer
/// has would otherwise wait for ever.
async fn ask_in_time(
    s: &mut SendRequest<Full<Bytes>>,
    req: Request<Full<Bytes>>,
) -> (u16, serde_json::Value, String) {
    tokio::time::timeout(Duration::from_secs(20), ask(s, req))
        .await
        .expect("an answer in time")
}

fn regrant(w: &World, change: impl FnOnce(&mut Grant)) {
    let mut g = grant(w.plain_echo.port());
    change(&mut g);
    w.proxy.grant(g).unwrap();
}

fn post(host: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Request<Full<Bytes>> {
    let mut b = Request::post(path).header("host", host);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    b.body(Full::new(Bytes::from(body.to_string()))).unwrap()
}

const SECRET_ON: (&str, &str) = ("authorization", "Bearer vilago-secret:echo");

/// **A connection that asks: a read goes, a change is held and not sent**
/// (Ponto step 4). One with no secret on it is ruled by its host
/// ([`a_change_without_a_connections_key_is_ruled_by_its_host`]).
#[tokio::test]
async fn a_change_through_a_connection_that_asks_is_held_and_not_sent() {
    let mut w = world().await;
    regrant(&w, |g| asks_every_change(&mut g.entries[0]));
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (status, ..) = ask_in_time(&mut s, get("api.test", "/user", &[SECRET_ON])).await;
    assert_eq!(status, 200);
    let (status, j, text) =
        ask_in_time(&mut s, post("api.test", "/issues", &[SECRET_ON], "{}")).await;
    assert_eq!(status, 403);
    assert!(j.is_null(), "it reached the server: {text}");
    assert!(
        text.contains("held for your person's yes") && text.contains("POST api.test/issues"),
        "{text}"
    );
    let logs = drain(&mut w);
    let held: Vec<_> = logs.iter().filter(|l| l.what == What::Held).collect();
    assert_eq!(held.len(), 1, "{logs:?}");
    assert_eq!(held[0].connections, ["echo"]);
    assert_eq!(held[0].path.as_deref(), Some("/issues"));
    assert!(!held[0].held.as_ref().expect("what it was").keyless);
}

/// **A token a read handed back**, as Cloudflare Pages' upload token is
/// (t3814): what the agent puts on instead of a connection's placeholder.
const MINTED: (&str, &str) = ("authorization", "Bearer minted-upload-jwt-0123");

/// **A change without a connection's key, to a host it serves, is ruled by
/// it** (Yuki's answer on t3844): held where its changes move money, saying
/// why, with a minted token or with nothing; refused under read only; sent
/// under free (#2039, D5). A read still goes, its credential untouched.
#[tokio::test]
async fn a_change_without_a_connections_key_is_ruled_by_its_host() {
    let mut w = world().await;
    regrant(&w, |g| asks_every_change(&mut g.entries[0]));
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (status, j, _) = ask_in_time(&mut s, get("api.test", "/user", &[MINTED])).await;
    assert_eq!(status, 200, "a read goes");
    assert_eq!(seen(&j)["headers"]["authorization"], MINTED.1, "as it was");
    let upload = "/pages/assets/upload";
    for headers in [&[MINTED][..], &[]] {
        let (status, j, text) = ask_in_time(&mut s, post("api.test", upload, headers, "[]")).await;
        assert_eq!(status, 403, "{headers:?}");
        assert!(j.is_null(), "it reached the server: {text}");
        assert!(
            text.contains("held for your person's yes")
                && text.contains("sent to its host")
                && text.contains("a credential that isn't its key")
                && text.contains("moves money, which echo asks about"),
            "{text}"
        );
    }
    let logs = drain(&mut w);
    let held: Vec<_> = logs.iter().filter(|l| l.what == What::Held).collect();
    assert_eq!(held.len(), 2, "{logs:?}");
    for l in &held {
        assert_eq!(l.connections, ["echo"]);
        assert!(l.held.as_ref().expect("what it was").keyless, "{l:?}");
    }
    regrant(&w, |g| g.entries[0].rule = Rule::ReadOnly);
    let (status, j, text) = ask_in_time(&mut s, post("api.test", upload, &[MINTED], "[]")).await;
    assert_eq!(status, 403);
    assert!(
        j.is_null()
            && text.contains("a credential that isn't its key")
            && text.contains("read only"),
        "{text}"
    );
    regrant(&w, |_| {});
    let (status, j, _) = ask_in_time(&mut s, post("api.test", upload, &[MINTED], "[]")).await;
    assert_eq!(status, 200, "free");
    assert_eq!(seen(&j)["headers"]["authorization"], MINTED.1);
}

/// **With no key on it, the strictest rule on its host decides; with one,
/// its own** (Yuki's answer on t3844). The install's token, free, stays free
/// where another connection on its host holds its changes as money.
/// Strictest is money, then read only, then free, and among equals one
/// somebody here can say yes on.
#[tokio::test]
async fn a_keyless_change_gets_the_strictest_rule_on_its_host_and_a_keyed_one_its_own() {
    let w = world().await;
    let other = ("x-other-key", "vilago-secret:other");
    // `echo` is free, as the install's token is; `other` asks, on its host.
    let both = |g: &mut Grant| {
        asks_every_change(&mut g.entries[1]);
        g.entries[1].hosts = vec!["api.test".into()];
        g.entries[1].placements = vec![Placement::Header("x-other-key".into())];
    };
    regrant(&w, both);
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (status, ..) = ask_in_time(&mut s, post("api.test", "/issues", &[SECRET_ON], "{}")).await;
    assert_eq!(status, 200, "the free one's key: free");
    let (status, _, text) = ask_in_time(&mut s, post("api.test", "/issues", &[other], "{}")).await;
    assert_eq!(status, 403, "the money one's key: held");
    assert!(
        text.contains("which other asks about") && !text.contains("sent to its host"),
        "{text}"
    );
    let (status, _, text) = ask_in_time(&mut s, post("api.test", "/issues", &[MINTED], "{}")).await;
    assert_eq!(status, 403, "no key: the stricter");
    assert!(
        text.contains("which other asks about") && text.contains("sent to its host"),
        "{text}"
    );
    // Money before read only, as j2 ordered them.
    regrant(&w, |g| {
        both(g);
        g.entries[0].rule = Rule::ReadOnly;
    });
    let (status, _, text) = ask_in_time(&mut s, post("api.test", "/issues", &[MINTED], "{}")).await;
    assert_eq!(status, 403);
    assert!(
        text.contains("held") && text.contains("which other asks about"),
        "{text}"
    );
    // Money on the free one, too.
    regrant(&w, |g| {
        both(g);
        g.entries[0].money = vec!["POST /repos/{owner}/{repo}/keys".into()];
    });
    let (status, _, text) = ask_in_time(
        &mut s,
        post("api.test", "/repos/yuki/v/keys", &[MINTED], "{}"),
    )
    .await;
    assert_eq!(status, 403);
    assert!(text.contains("which echo asks about"), "{text}");
    // Among equals, one somebody here can say yes on.
    regrant(&w, |g| {
        both(g);
        asks_every_change(&mut g.entries[0]);
        g.entries[0].nobody_to_ask = true;
    });
    let (status, _, text) = ask_in_time(&mut s, post("api.test", "/issues", &[MINTED], "{}")).await;
    assert_eq!(status, 403);
    assert!(
        text.contains("held") && text.contains("which other asks about"),
        "{text}"
    );
    // And with only one nobody here can say yes on, refused.
    regrant(&w, |g| {
        asks_every_change(&mut g.entries[0]);
        g.entries[0].nobody_to_ask = true;
    });
    let (status, _, text) = ask_in_time(&mut s, post("api.test", "/issues", &[MINTED], "{}")).await;
    assert_eq!(status, 403);
    assert!(text.contains("isn't your person's"), "{text}");
    // A host none of the grant's connections serves is never ruled.
    regrant(&w, |g| {
        g.entries.iter_mut().for_each(|e| e.rule = Rule::ReadOnly)
    });
    let mut t = through(&w, "tunnel.test", &w.upstream_ca).await;
    let (status, ..) = ask_in_time(&mut t, post("tunnel.test", "/x", &[MINTED], "{}")).await;
    assert_eq!(status, 200, "a tunnel");
}

/// **The harness's own exchanges still go** (j2 on t3844): the refresh
/// owner's, a device sign-in's and a revoke's carry no placeholder, on a
/// grant of their own that holds the connection alone, read only, with
/// their endpoint's `POST` a read. Ruled by their host, that read still
/// stands, and nothing else on the host does.
#[tokio::test]
async fn a_keyless_exchange_on_a_read_only_grant_of_its_own_still_goes() {
    let w = world().await;
    regrant(&w, |g| {
        g.entries[0].rule = Rule::ReadOnly;
        g.entries[0].reads = vec!["POST /oauth/token".into()];
    });
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let form = ("content-type", "application/x-www-form-urlencoded");
    let (status, j, _) = ask_in_time(
        &mut s,
        post(
            "api.test",
            "/oauth/token",
            &[form],
            "grant_type=refresh_token",
        ),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(j["body"], "grant_type=refresh_token");
    let (status, _, text) =
        ask_in_time(&mut s, post("api.test", "/oauth/revoke", &[form], "")).await;
    assert_eq!(status, 403, "not its read");
    assert!(text.contains("read only"), "{text}");
}

/// **A yes lets through only the kind it was given for** (Yuki's answer on
/// t3844): one for a change with the key never covers the same change
/// without it, and the other way round.
#[tokio::test]
async fn a_yes_lets_through_only_the_kind_it_was_given_for() {
    let mut w = world().await;
    let upload = "/pages/assets/upload";
    regrant(&w, |g| asks_every_change(&mut g.entries[0]));
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (status, ..) = ask_in_time(&mut s, post("api.test", upload, &[MINTED], "[]")).await;
    assert_eq!(status, 403);
    let sha = drain(&mut w)
        .into_iter()
        .find_map(|l| l.held)
        .expect("held")
        .body_sha256;
    let yes = |id: &str, keyless: bool| Allowed {
        id: id.into(),
        connection: "echo".into(),
        method: "POST".into(),
        host: "api.test".into(),
        port: 443,
        path: upload.into(),
        query: None,
        content_type: None,
        body_sha256: sha.clone(),
        keyless,
        operation: None,
        store_from: None,
        paste: None,
    };
    regrant(&w, |g| {
        asks_every_change(&mut g.entries[0]);
        g.allowed = vec![yes("actions:1", false)];
    });
    let (status, ..) = ask_in_time(&mut s, post("api.test", upload, &[MINTED], "[]")).await;
    assert_eq!(status, 403, "a keyed yes, sent without the key");
    regrant(&w, |g| {
        asks_every_change(&mut g.entries[0]);
        g.allowed = vec![yes("actions:2", true)];
    });
    let (status, ..) = ask_in_time(&mut s, post("api.test", upload, &[SECRET_ON], "[]")).await;
    assert_eq!(status, 403, "a keyless yes, sent with the key");
    let (status, j, _) = ask_in_time(&mut s, post("api.test", upload, &[MINTED], "[]")).await;
    assert_eq!(status, 200, "a keyless yes, sent without");
    assert_eq!(seen(&j)["headers"]["authorization"], MINTED.1);
}

#[tokio::test]
async fn a_read_only_connection_refuses_every_change() {
    let w = world().await;
    regrant(&w, |g| g.entries[0].rule = Rule::ReadOnly);
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (status, ..) = ask_in_time(&mut s, get("api.test", "/user", &[SECRET_ON])).await;
    assert_eq!(status, 200);
    let (status, j, text) =
        ask_in_time(&mut s, post("api.test", "/issues", &[SECRET_ON], "{}")).await;
    assert_eq!(status, 403);
    assert!(j.is_null() && text.contains("read only"), "{text}");
}

#[tokio::test]
async fn free_lets_changes_through_but_not_money() {
    let w = world().await;
    regrant(&w, |g| {
        g.entries[0].money = vec!["POST /repos/{owner}/{repo}/keys".into()];
    });
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (status, j, _) = ask_in_time(&mut s, post("api.test", "/issues", &[SECRET_ON], "{}")).await;
    assert_eq!(status, 200);
    assert_eq!(
        seen(&j)["headers"]["authorization"],
        "Bearer REAL-echo-0001"
    );
    for p in [
        "/repos/yuki/v/keys",
        "/repos/yuki/v/keys/",
        "/repos/yuki/v/%6Beys",
    ] {
        let (status, j, text) = ask_in_time(&mut s, post("api.test", p, &[SECRET_ON], "{}")).await;
        assert_eq!(status, 403, "{p}");
        assert!(j.is_null() && text.contains("moves money"), "{p}: {text}");
    }
}

/// **GraphQL on its own path**: a query is a read, and reaches the server
/// whole; a mutation is held.
#[tokio::test]
async fn a_graphql_query_reads_and_a_mutation_is_held() {
    let w = world().await;
    regrant(&w, |g| {
        asks_every_change(&mut g.entries[0]);
        g.entries[0].graphql = Some("/graphql".into());
    });
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let q = serde_json::json!({ "query": "{ viewer { name } }" }).to_string();
    let json = ("content-type", "application/json");
    let (status, j, _) =
        ask_in_time(&mut s, post("api.test", "/graphql", &[SECRET_ON, json], &q)).await;
    assert_eq!(status, 200);
    assert_eq!(j["body"], q.as_str(), "read, then sent whole");
    assert_eq!(
        seen(&j)["headers"]["authorization"],
        "Bearer REAL-echo-0001"
    );
    let m = serde_json::json!({ "query": "mutation { createIssue { id } }" }).to_string();
    let (status, j, text) =
        ask_in_time(&mut s, post("api.test", "/graphql", &[SECRET_ON, json], &m)).await;
    assert_eq!(status, 403);
    assert!(j.is_null() && text.contains("held"), "{text}");
    // **The task waits** (home, 2026-10-31): the words say not to fail it.
    assert!(text.contains("don't fail or close the task"), "{text}");
}

/// **A GraphQL mutation field that moves money is held, by name or alias,
/// whatever the rule** (deploy's G1 on #1364; #2039), and one it can't read
/// field by field is too, where the entry lists money fields; the other
/// mutations go freely.
#[tokio::test]
async fn a_graphql_field_that_moves_money_is_held_under_free() {
    let w = world().await;
    regrant(&w, |g| {
        g.entries[0].graphql = Some("/graphql".into());
        g.entries[0].money = vec!["GRAPHQL updateRepository".into()];
    });
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let json = ("content-type", "application/json");
    let free = serde_json::json!({ "query": "mutation { addStar(input: {}) { c } }" }).to_string();
    let (status, j, _) = ask_in_time(
        &mut s,
        post("api.test", "/graphql", &[SECRET_ON, json], &free),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(j["body"], free.as_str());
    for q in [
        "mutation { updateRepository(input: {}) { clientMutationId } }",
        "mutation M { a: addStar(input: {}) { c } b: updateRepository(input: {}) { c } }",
        "mutation { ...F } fragment F on Mutation { addStar { c } }",
    ] {
        let m = serde_json::json!({ "query": q }).to_string();
        let (status, j, text) =
            ask_in_time(&mut s, post("api.test", "/graphql", &[SECRET_ON, json], &m)).await;
        assert_eq!(status, 403, "{q}");
        assert!(j.is_null() && text.contains("moves money"), "{q}: {text}");
    }
}

/// **GraphQL's path is matched as a route is** (#1527 S12): in any case,
/// and with an extension, as Rails and Spring route `graphql.json`. A
/// mutation that always asks still does there, under "read and change
/// freely"; the others go as changes.
#[tokio::test]
async fn a_mutation_to_graphql_json_or_graphql_upper_is_still_money() {
    let w = world().await;
    regrant(&w, |g| {
        g.entries[0].graphql = Some("/graphql".into());
        g.entries[0].money = vec!["GRAPHQL updateRepository".into()];
    });
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let json = ("content-type", "application/json");
    let m = serde_json::json!({
        "query": "mutation { updateRepository(input: {}) { clientMutationId } }"
    })
    .to_string();
    let free = serde_json::json!({ "query": "mutation { addStar(input: {}) { c } }" }).to_string();
    for path in [
        "/graphql.json",
        "/GRAPHQL",
        "/GraphQL.JSON",
        "/graphql.json/",
    ] {
        let (status, j, text) =
            ask_in_time(&mut s, post("api.test", path, &[SECRET_ON, json], &m)).await;
        assert_eq!(status, 403, "{path}");
        assert!(
            j.is_null() && text.contains("moves money"),
            "{path}: {text}"
        );
        let (status, j, _) =
            ask_in_time(&mut s, post("api.test", path, &[SECRET_ON, json], &free)).await;
        assert_eq!(status, 200, "{path}");
        assert_eq!(j["body"], free.as_str(), "{path}: read, then sent whole");
    }
}

/// **A method-override header is ruled as its method too** (deploy's N1 on
/// #1364), and a change held with one is refused: a yes couldn't say what
/// it would do.
#[tokio::test]
async fn a_method_override_is_ruled_as_its_method() {
    let w = world().await;
    regrant(&w, |g| {
        asks_every_change(&mut g.entries[0]);
        g.entries[0].reads = vec!["POST /search".into()];
    });
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (status, ..) = ask_in_time(&mut s, post("api.test", "/search", &[SECRET_ON], "{}")).await;
    assert_eq!(status, 200, "a read");
    let o = ("x-http-method-override", "DELETE");
    let (status, j, text) =
        ask_in_time(&mut s, post("api.test", "/search", &[SECRET_ON, o], "{}")).await;
    assert_eq!(status, 403);
    assert!(j.is_null() && text.contains("method-override"), "{text}");
}

/// **A change nobody this turn answers to can allow is refused, not held**
/// (deploy's note on #1368): no line asks for a card; changes it doesn't
/// hold still go.
#[tokio::test]
async fn a_change_nobody_here_can_allow_is_refused_not_held() {
    let mut w = world().await;
    regrant(&w, |g| {
        g.entries[0].money = vec!["POST /user/keys".into()];
        g.entries[0].nobody_to_ask = true;
    });
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (status, j, text) =
        ask_in_time(&mut s, post("api.test", "/user/keys", &[SECRET_ON], "{}")).await;
    assert_eq!(status, 403);
    assert!(
        j.is_null() && text.contains("isn't your person's"),
        "{text}"
    );
    let (status, ..) = ask_in_time(&mut s, post("api.test", "/issues", &[SECRET_ON], "{}")).await;
    assert_eq!(status, 200, "a free change still goes");
    let lines = drain(&mut w);
    assert!(lines.iter().all(|l| l.what != What::Held), "{lines:?}");
    assert!(lines.iter().any(|l| l.what == What::Refused), "{lines:?}");
}

/// **Two connections holding one request: refused, saying so** (deploy's
/// N1 on #1368), since each would need its own yes.
#[tokio::test]
async fn a_change_two_connections_hold_is_refused() {
    let w = world().await;
    regrant(&w, |g| {
        asks_every_change(&mut g.entries[0]);
        asks_every_change(&mut g.entries[1]);
        g.entries[1].hosts = vec!["api.test".into()];
        g.entries[1].placements = vec![Placement::Header("x-other-key".into())];
    });
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let other = ("x-other-key", "vilago-secret:other");
    let (status, j, text) = ask_in_time(
        &mut s,
        post("api.test", "/issues", &[SECRET_ON, other], "{}"),
    )
    .await;
    assert_eq!(status, 403);
    assert!(
        j.is_null() && text.contains("echo and other") && text.contains("one connection's"),
        "{text}"
    );
}

/// A GraphQL body too big to read for its rule isn't sent, even freely.
#[tokio::test]
async fn a_graphql_body_too_big_to_read_is_not_sent() {
    let w = world().await;
    regrant(&w, |g| g.entries[0].graphql = Some("/graphql".into()));
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let big = "x".repeat(1024 * 1024 + 1);
    let (status, j, text) =
        ask_in_time(&mut s, post("api.test", "/graphql", &[SECRET_ON], &big)).await;
    assert_eq!(status, 403);
    assert!(j.is_null() && text.contains("over 1 MiB"), "{text}");
}

/// **A private host over plain HTTP is ruled the same.**
#[tokio::test]
async fn a_change_to_a_private_host_is_held_too() {
    let w = world().await;
    regrant(&w, |g| asks_every_change(&mut g.entries[2]));
    let port = w.plain_echo.port();
    let s = TcpStream::connect(w.proxy.addr()).await.unwrap();
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s))
        .await
        .unwrap();
    tokio::spawn(conn);
    let req = Request::post(format!("http://ha.lan:{port}/api/services/light/turn_on"))
        .header("host", format!("ha.lan:{port}"))
        .header("proxy-authorization", auth())
        .header("authorization", "Bearer vilago-secret:homeas")
        .body(Full::new(Bytes::from_static(b"{}")))
        .unwrap();
    let (status, j, text) = ask_in_time(&mut sender, req).await;
    assert_eq!(status, 403);
    assert!(j.is_null() && text.contains("held"), "{text}");
    let (status, _) = tokio::time::timeout(
        Duration::from_secs(20),
        plain_get(
            &w,
            &format!("http://ha.lan:{port}/api/states"),
            &[("authorization", "Bearer vilago-secret:homeas")],
        ),
    )
    .await
    .expect("an answer in time");
    assert_eq!(status, 200, "a read goes");
}

#[test]
fn a_grant_with_a_route_that_isnt_one_is_refused() {
    let mut g = grant(8123);
    g.entries[0].money = vec!["post /x".into()];
    assert!(check_grant(&g).is_err());
    let mut g = grant(8123);
    g.entries[0].graphql = Some("graphql".into());
    assert!(check_grant(&g).is_err());
    let mut g = grant(8123);
    g.entries[0].money = vec!["GRAPHQL updateRepository".into()];
    assert!(check_grant(&g).is_err(), "no GraphQL path");
    g.entries[0].graphql = Some("/graphql".into());
    check_grant(&g).unwrap();
    g.entries[0].money = vec!["GRAPHQL update-repo".into()];
    assert!(check_grant(&g).is_err());
    g.entries[0].money = vec!["GRAPHQL updateRepository".into()];
    g.entries[0].reads = vec!["GRAPHQL viewer".into()];
    assert!(check_grant(&g).is_err(), "always-ask only");
    g.entries[0].reads = vec!["POST /search".into()];
    g.entries[0].changes = vec!["GET /logout".into()];
    check_grant(&g).unwrap();
    // **Others' writing is routes, and GraphQL fields only with a path**.
    let mut g = grant(8123);
    g.entries[0].others_writing = vec!["get /issues".into()];
    assert!(check_grant(&g).is_err());
    g.entries[0].others_writing = vec!["GRAPHQL issue".into()];
    assert!(check_grant(&g).is_err(), "no GraphQL path");
    g.entries[0].graphql = Some("/graphql".into());
    g.entries[0].others_writing.push("GET /issues/**".into());
    check_grant(&g).unwrap();
}

/// **A yes for one held request lets exactly it through, once** (Ponto step
/// 4b): the held line says what the request was, a yes naming it lets it
/// through and is said spent, and nothing else gets through on it.
#[tokio::test]
async fn a_yes_for_a_held_request_lets_exactly_it_through_once() {
    let mut w = world().await;
    regrant(&w, |g| asks_every_change(&mut g.entries[0]));
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let body = r#"{"title":"Weekly notes"}"#;
    let (status, ..) = ask_in_time(
        &mut s,
        post("api.test", "/issues?draft=1", &[SECRET_ON], body),
    )
    .await;
    assert_eq!(status, 403);
    let held = drain(&mut w)
        .into_iter()
        .find(|l| l.what == What::Held)
        .expect("a held line");
    let h = held.held.clone().expect("what it was");
    assert_eq!(h.query.as_deref(), Some("draft=1"));
    assert_eq!(h.body_start, body);
    assert_eq!(h.body_len, None, "the start is all of it");
    assert_eq!(h.body_sha256.len(), 64);
    let yes = Allowed {
        id: "actions:7".into(),
        connection: "echo".into(),
        method: "POST".into(),
        host: "api.test".into(),
        port: 443,
        path: "/issues".into(),
        query: Some("draft=1".into()),
        content_type: None,
        body_sha256: h.body_sha256.clone(),
        keyless: false,
        operation: None,
        store_from: None,
        paste: None,
    };
    regrant(&w, |g| {
        asks_every_change(&mut g.entries[0]);
        g.allowed = vec![yes.clone()];
    });
    // Not another body, query or path.
    for (path, b) in [
        ("/issues?draft=1", r#"{"title":"Something else"}"#),
        ("/issues?draft=2", body),
        ("/issues/1?draft=1", body),
    ] {
        let (status, ..) = ask_in_time(&mut s, post("api.test", path, &[SECRET_ON], b)).await;
        assert_eq!(status, 403, "{path} {b}");
    }
    // Nor as another content type (deploy's note on #1366).
    let form = ("content-type", "application/x-www-form-urlencoded");
    let (status, ..) = ask_in_time(
        &mut s,
        post("api.test", "/issues?draft=1", &[SECRET_ON, form], body),
    )
    .await;
    assert_eq!(status, 403, "another content type");
    // Exactly it, once, with the secret on and the body whole.
    let (status, j, _) = ask_in_time(
        &mut s,
        post("api.test", "/issues?draft=1", &[SECRET_ON], body),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(j["body"], body);
    assert_eq!(
        seen(&j)["headers"]["authorization"],
        "Bearer REAL-echo-0001"
    );
    let mut said = Vec::new();
    while let Ok(m) = w.events.try_recv() {
        if let FromProxy::Used { id, turn } = m {
            said.push((id, turn));
        }
    }
    assert_eq!(said, [("actions:7".to_string(), TURN.to_string())]);
    // Spent, though the harness hasn't taken it out of the grant yet.
    let (status, ..) = ask_in_time(
        &mut s,
        post("api.test", "/issues?draft=1", &[SECRET_ON], body),
    )
    .await;
    assert_eq!(status, 403, "spent");
}

/// A `git push` body: pkt-line ref updates, a flush, then `pack`.
fn git_push(updates: &[(&str, &str, &str)], pack: &str) -> String {
    let mut s = String::new();
    for (n, (old, new, r)) in updates.iter().enumerate() {
        let caps = if n == 0 {
            "\0report-status side-band-64k agent=git/2.47"
        } else {
            ""
        };
        let line = format!("{old} {new} {r}{caps}\n");
        s += &format!("{:04x}{line}", line.len() + 4);
    }
    s + "0000PACK" + pack
}

/// **A yes for a `git push` names its ref updates, not its pack** (home,
/// 2026-10-31): git builds the pack again on every push, so the push sent
/// again after the yes goes, once, though its pack differs; another update
/// is held.
#[tokio::test]
async fn a_yes_for_a_git_push_lets_the_same_updates_through_once() {
    let mut w = world().await;
    regrant(&w, |g| asks_every_change(&mut g.entries[0]));
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (a, b, c) = ("1".repeat(40), "2".repeat(40), "3".repeat(40));
    let path = "/yuki/v.git/git-receive-pack";
    let ct = ("content-type", "application/x-git-receive-pack-request");
    let push = |new: &str, pack: &str| {
        post(
            "api.test",
            path,
            &[SECRET_ON, ct],
            &git_push(&[(&a, new, "refs/heads/main")], pack),
        )
    };
    let (status, ..) = ask_in_time(&mut s, push(&b, "first pack")).await;
    assert_eq!(status, 403);
    let held = drain(&mut w)
        .into_iter()
        .find(|l| l.what == What::Held)
        .expect("a held line");
    let h = held.held.clone().expect("what it was");
    assert_eq!(h.body_start, "refs/heads/main: 1111111 to 2222222");
    assert_eq!(h.body_len, None, "a push shows its updates");
    let yes = Allowed {
        id: "actions:9".into(),
        connection: "echo".into(),
        method: "POST".into(),
        host: "api.test".into(),
        port: 443,
        path: path.into(),
        query: None,
        content_type: Some(ct.1.into()),
        body_sha256: h.body_sha256.clone(),
        keyless: false,
        operation: None,
        store_from: None,
        paste: None,
    };
    regrant(&w, |g| {
        asks_every_change(&mut g.entries[0]);
        g.allowed = vec![yes.clone()];
    });
    let (status, ..) = ask_in_time(&mut s, push(&c, "first pack")).await;
    assert_eq!(status, 403, "another update");
    let (status, j, _) = ask_in_time(&mut s, push(&b, "a pack built again")).await;
    assert_eq!(status, 200, "the same updates, another pack");
    assert!(j["body"].as_str().unwrap().ends_with("a pack built again"));
    let (status, ..) = ask_in_time(&mut s, push(&b, "a pack built again")).await;
    assert_eq!(status, 403, "spent");
}

/// **A connection's changes go, and only money asks** (#2039; the person,
/// 25 Nov: "Stop asking for all of them"): a webhook made and a repository
/// deleted go through under the default rule with no card, where they
/// always asked; a droplet, on the money list, is held under every rule and
/// a yes once lets exactly it through, once; a read-only connection still
/// refuses, asking nobody.
#[tokio::test]
async fn changes_go_and_only_money_is_held_for_a_yes_once() {
    let mut w = world().await;
    let droplets = "/v2/droplets";
    let body = r#"{"name":"web-1","size":"s-1vcpu-1gb"}"#;
    let money = |g: &mut Grant| {
        g.entries[0].rule = Rule::default();
        g.entries[0].money = vec!["POST /v2/droplets".into()];
    };
    regrant(&w, money);
    let mut s = through(&w, "api.test", &w.install_ca).await;
    // **A webhook made and a repository deleted go.**
    let (status, ..) = ask_in_time(
        &mut s,
        post(
            "api.test",
            "/repos/yuki/v/hooks",
            &[SECRET_ON],
            r#"{"config":{}}"#,
        ),
    )
    .await;
    assert_eq!(status, 200, "a webhook made");
    let delete = Request::builder()
        .method("DELETE")
        .uri("https://api.test/repos/yuki/v")
        .header("host", "api.test")
        .header(SECRET_ON.0, SECRET_ON.1)
        .body(Full::new(Bytes::new()))
        .unwrap();
    let (status, ..) = ask_in_time(&mut s, delete).await;
    assert_eq!(status, 200, "a repository deleted");
    // **A droplet is held**, and nothing else made it so.
    let (status, ..) = ask_in_time(&mut s, post("api.test", droplets, &[SECRET_ON], body)).await;
    assert_eq!(status, 403, "money");
    let h = drain(&mut w)
        .into_iter()
        .find_map(|l| l.held)
        .expect("held");
    // **A yes once, for exactly it**: once.
    let once = Allowed {
        id: "actions:4".into(),
        connection: "echo".into(),
        method: "POST".into(),
        host: "api.test".into(),
        port: 443,
        path: droplets.into(),
        query: None,
        content_type: None,
        body_sha256: h.body_sha256.clone(),
        keyless: false,
        operation: None,
        store_from: None,
        paste: None,
    };
    regrant(&w, |g| {
        money(g);
        g.allowed = vec![once.clone()];
    });
    let (status, ..) = ask_in_time(&mut s, post("api.test", droplets, &[SECRET_ON], body)).await;
    assert_eq!(status, 200, "its yes once");
    let (status, ..) = ask_in_time(&mut s, post("api.test", droplets, &[SECRET_ON], body)).await;
    assert_eq!(status, 403, "spent");
    // A read-only connection still refuses, asking nobody.
    regrant(&w, |g| {
        money(g);
        g.entries[0].rule = Rule::ReadOnly;
    });
    let (status, _, text) =
        ask_in_time(&mut s, post("api.test", droplets, &[SECRET_ON], body)).await;
    assert_eq!(status, 403);
    assert!(text.contains("read only"), "{text}");
}

/// **The two forms of money that aren't a route** (#1950; j2's review):
/// a GraphQL mutation (`createSponsorship`) and an AWS operation
/// (`route53domains:RegisterDomain`), listed in an entry's `money` as
/// `GRAPHQL field` and `OP service:Name`. Each is held, while any other
/// change through the same connection goes without a card. They go through the GraphQL body read
/// and `with_operation`, which a refactor could break without the route form
/// noticing.
#[tokio::test]
async fn a_graphql_sponsorship_and_an_aws_domain_purchase_are_held_as_money() {
    use serde_json::json;
    let mut w = world().await;
    let setup = |g: &mut Grant| {
        g.entries[0].graphql = Some("/graphql".into());
        g.entries[0].money = vec!["GRAPHQL createSponsorship".into()];
        let mut a = aws(Rule::Free);
        a.money = vec!["OP route53domains:RegisterDomain".into()];
        g.entries.push(a);
    };
    regrant(&w, |g| setup(g));
    const JSON_AS: [(&str, &str); 2] = [SECRET_ON, ("content-type", "application/json")];
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let mutation = |field: &str| {
        json!({"query": format!("mutation {{ {field}(input: {{x: 1}}) {{ clientMutationId }} }}")})
            .to_string()
    };
    // Another mutation through the connection goes without a card.
    let (status, ..) = ask_in_time(
        &mut s,
        post("api.test", "/graphql", &JSON_AS, &mutation("createIssue")),
    )
    .await;
    assert_eq!(status, 200, "any other change");
    // A sponsorship is held, as money.
    drain(&mut w);
    let (status, ..) = ask_in_time(
        &mut s,
        post(
            "api.test",
            "/graphql",
            &JSON_AS,
            &mutation("createSponsorship"),
        ),
    )
    .await;
    assert_eq!(status, 403, "a sponsorship is money");
    assert!(drain(&mut w).into_iter().any(|l| l.held.is_some()));

    // **AWS**: a domain registered is held as money; another operation of
    // the same service goes through.
    let host = "route53domains.us-east-1.amazonaws.com";
    let mut s = through(&w, host, &w.install_ca).await;
    let target = |op: &str| ("x-amz-target", format!("Route53Domains_v20140515.{op}"));
    let body = br#"{"DomainName":"example.com"}"#;
    let (k, v) = target("DisableDomainTransferLock");
    let (status, _, text) = aws_send(
        &mut s,
        "route53domains",
        host,
        "POST",
        "/",
        &[JSON10, (k, &v)],
        body,
    )
    .await;
    assert_eq!(status, 200, "another operation: {text}");
    drain(&mut w);
    let (k, v) = target("RegisterDomain");
    let (status, _, text) = aws_send(
        &mut s,
        "route53domains",
        host,
        "POST",
        "/",
        &[JSON10, (k, &v)],
        body,
    )
    .await;
    assert_eq!(status, 403, "RegisterDomain is money: {text}");
    held_of(&mut w);
}

/// **A key stored in another service** (#1947 PR 2; Yuki, 23 Nov: agents
/// never hold a key). `echo` is the service, with a store at `POST
/// /apps/{app}/secrets/{name}` (its value in `value`) and one at `PUT
/// /workers/{script}/secrets` (its value in `text`, where `type` is
/// `secret_text`); `other` is a connection whose key may be stored. The agent
/// sends the store with `other`'s placeholder as the value. **It goes with
/// no card** (#2039, D11), carrying the real key in that field and nowhere
/// else, and the answer is masked. Where the service's changes move money,
/// it's held as money is, and only a yes for that store lets it through with
/// the key.
#[tokio::test]
async fn a_key_is_stored_in_a_service_with_no_card_and_only_in_its_value() {
    use crate::protocol::{Store, StoreOffer, StorePath};
    use serde_json::json;
    let mut w = world().await;
    const JSON_AS: [(&str, &str); 2] = [SECRET_ON, ("content-type", "application/json")];
    let real_json = |b: serde_json::Value| b.to_string();
    let stores = vec![
        Store {
            route: "POST /apps/{app}/secrets/{name}".into(),
            paths: vec![StorePath {
                path: "value".into(),
                when: None,
                name: Some("{name}".into()),
            }],
        },
        Store {
            route: "PUT /workers/{script}/secrets".into(),
            paths: vec![StorePath {
                path: "text".into(),
                when: Some(("type".into(), "secret_text".into())),
                name: Some("name".into()),
            }],
        },
    ];
    let setup = |g: &mut Grant, storable: bool, allowed: Vec<Allowed>| {
        g.entries[0].rule = Rule::Free;
        g.entries[0].stores = stores.clone();
        g.entries[1].storable = storable;
        g.entries[2].storable = storable;
        g.allowed = allowed;
    };
    regrant(&w, |g| setup(g, true, vec![]));
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let store = "/apps/x/secrets/OPENAI_API_KEY";
    let ph = "vilago-secret:other";
    let body = real_json(json!({"value": ph}));
    // **Through, with no card, the real key in `value` and nowhere else**;
    // the answer shows only the placeholder.
    let (status, j, text) = ask_in_time(&mut s, post("api.test", store, &JSON_AS, &body)).await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(
        j["len"],
        real_json(json!({"value": "REAL-other-0002"})).len(),
        "the real key went in the one place: {j}"
    );
    assert!(!text.contains("REAL-other-0002"), "masked: {text}");
    assert!(text.contains(ph), "{text}");
    for l in drain(&mut w) {
        assert!(l.held.is_none(), "{l:?}");
    }
    // **Cloudflare's shape**: the value where `type` says secret_text, named
    // by its sibling.
    let cf = real_json(json!({"name": "OPENAI_API_KEY", "text": ph, "type": "secret_text"}));
    let mut req = post("api.test", "/workers/w/secrets", &JSON_AS, &cf);
    *req.method_mut() = "PUT".parse().unwrap();
    let (status, j, _) = ask_in_time(&mut s, req).await;
    assert_eq!(status, 200);
    assert_eq!(
        j["len"],
        real_json(
            json!({"name": "OPENAI_API_KEY", "text": "REAL-other-0002", "type": "secret_text"})
        )
        .len()
    );
    // **Not a store**: the placeholder somewhere else too, in another
    // field, or in a body that isn't a secret's: nothing is swapped.
    for (why, b, path) in [
        (
            "also in another field",
            json!({"value": ph, "note": ph}),
            store,
        ),
        (
            "only in another field",
            json!({"value": "x", "note": ph}),
            store,
        ),
        (
            "in the path too",
            json!({"value": ph}),
            "/apps/x/secrets/vilago-secret:other",
        ),
        (
            "where its sibling says it isn't a secret",
            json!({"name": "K", "text": ph, "type": "plain_text"}),
            "/workers/w/secrets",
        ),
    ] {
        let body = real_json(b);
        let method = if path.starts_with("/workers") {
            "PUT"
        } else {
            "POST"
        };
        let mut req = post("api.test", path, &JSON_AS, &body);
        *req.method_mut() = method.parse().unwrap();
        let (status, j, _) = ask_in_time(&mut s, req).await;
        assert_eq!(status, 200, "{why}: as any change");
        assert_eq!(j["len"], body.len(), "{why}: nothing swapped");
    }
    // **Only a connection whose key may be stored**: otherwise the
    // placeholder goes as text.
    regrant(&w, |g| setup(g, false, vec![]));
    let (status, j, _) = ask_in_time(&mut s, post("api.test", store, &JSON_AS, &body)).await;
    assert_eq!(status, 200);
    assert_eq!(j["len"], body.len(), "no store, so nothing swapped");
    // **Never on a read.**
    regrant(&w, |g| setup(g, true, vec![]));
    let (status, j, _) = ask_in_time(&mut s, get("api.test", store, &JSON_AS)).await;
    assert_eq!(status, 200);
    assert_eq!(j["len"], 0);
    // **Where the service's changes move money**, it's held with the store
    // named, and only a yes for that store lets it through with the key.
    regrant(&w, |g| {
        setup(g, true, vec![]);
        asks_every_change(&mut g.entries[0]);
    });
    drain(&mut w);
    let (status, ..) = ask_in_time(&mut s, post("api.test", store, &JSON_AS, &body)).await;
    assert_eq!(status, 403, "money");
    let held = drain(&mut w)
        .into_iter()
        .find_map(|l| l.held)
        .expect("a held line");
    assert_eq!(
        held.store,
        Some(StoreOffer {
            source: "other".into(),
            names: vec!["OPENAI_API_KEY".into()],
            target: Some("app x".into()),
        })
    );
    assert!(!held.body_start.contains("REAL"), "{held:?}");
    let yes = |id: &str, from: Option<&str>| Allowed {
        id: id.into(),
        connection: "echo".into(),
        method: "POST".into(),
        host: "api.test".into(),
        port: 443,
        path: store.into(),
        query: None,
        content_type: held.content_type.clone(),
        body_sha256: held.body_sha256.clone(),
        keyless: false,
        operation: None,
        store_from: from.map(str::to_string),
        paste: None,
    };
    for (why, y) in [
        ("a yes once for it, not as a store", yes("actions:1", None)),
        ("another connection's key", yes("actions:3", Some("homeas"))),
    ] {
        regrant(&w, |g| {
            setup(g, true, vec![y.clone()]);
            asks_every_change(&mut g.entries[0]);
        });
        let (status, ..) = ask_in_time(&mut s, post("api.test", store, &JSON_AS, &body)).await;
        assert_eq!(status, 403, "{why}");
    }
    regrant(&w, |g| {
        setup(g, true, vec![yes("actions:4", Some("other"))]);
        asks_every_change(&mut g.entries[0]);
    });
    let (status, j, _) = ask_in_time(&mut s, post("api.test", store, &JSON_AS, &body)).await;
    assert_eq!(status, 200);
    assert_eq!(
        j["len"],
        real_json(json!({"value": "REAL-other-0002"})).len()
    );
}

/// **A key stored elsewhere keeps its own connection's rule** (j2's 3 on
/// #2054): stored in a service whose changes go freely, it would reach from
/// outside the proxy what its own connection can't. So a read-only
/// connection's key isn't stored at all, saying why; one with money routes,
/// or a money service's, is held once, as money, with the store named, and
/// only a yes for that store lets it through. Any other store goes, as D11
/// says.
#[tokio::test]
async fn a_key_stored_elsewhere_keeps_its_own_connections_rule() {
    use crate::protocol::{Store, StorePath};
    use serde_json::json;
    let mut w = world().await;
    const JSON_AS: [(&str, &str); 2] = [SECRET_ON, ("content-type", "application/json")];
    let stores = vec![Store {
        route: "POST /apps/{app}/secrets/{name}".into(),
        paths: vec![StorePath {
            path: "value".into(),
            when: None,
            name: Some("{name}".into()),
        }],
    }];
    let setup = |g: &mut Grant, source: &dyn Fn(&mut Entry), allowed: Vec<Allowed>| {
        g.entries[0].rule = Rule::Free;
        g.entries[0].stores = stores.clone();
        g.entries[1].storable = true;
        source(&mut g.entries[1]);
        g.allowed = allowed;
    };
    let store = "/apps/x/secrets/HETZNER_TOKEN";
    let body = json!({"value": "vilago-secret:other"}).to_string();
    // **Read only**: refused, nothing held, and nothing of the key sent.
    regrant(&w, |g| setup(g, &|e| e.rule = Rule::ReadOnly, vec![]));
    let mut s = through(&w, "api.test", &w.install_ca).await;
    drain(&mut w);
    let (status, _, text) = ask_in_time(&mut s, post("api.test", store, &JSON_AS, &body)).await;
    assert_eq!(status, 403, "{text}");
    assert!(
        text.contains("other is read only") && text.contains("its key isn't stored"),
        "{text}"
    );
    assert!(drain(&mut w).iter().all(|l| l.held.is_none()));
    // **Money routes, or a money service's**: held once, as money, the
    // store named.
    type Source<'a> = &'a dyn Fn(&mut Entry);
    let money: [(&str, &str, Source); 2] = [
        ("money routes", "actions:9", &|e| {
            e.money = vec!["POST /v1/servers".into()]
        }),
        ("a money service's", "actions:10", &|e| e.all_money = true),
    ];
    for (why, id, source) in money {
        regrant(&w, |g| setup(g, source, vec![]));
        drain(&mut w);
        let (status, ..) = ask_in_time(&mut s, post("api.test", store, &JSON_AS, &body)).await;
        assert_eq!(status, 403, "{why}: held");
        let held = drain(&mut w)
            .into_iter()
            .find_map(|l| l.held)
            .unwrap_or_else(|| panic!("{why}: a held line"));
        assert_eq!(
            held.store.as_ref().map(|o| o.source.as_str()),
            Some("other")
        );
        let yes = Allowed {
            id: id.into(),
            connection: "echo".into(),
            method: "POST".into(),
            host: "api.test".into(),
            port: 443,
            path: store.into(),
            query: None,
            content_type: held.content_type.clone(),
            body_sha256: held.body_sha256.clone(),
            keyless: false,
            operation: None,
            store_from: Some("other".into()),
            paste: None,
        };
        regrant(&w, |g| setup(g, source, vec![yes.clone()]));
        let (status, j, _) = ask_in_time(&mut s, post("api.test", store, &JSON_AS, &body)).await;
        assert_eq!(status, 200, "{why}: its yes");
        assert_eq!(
            j["len"],
            json!({"value": "REAL-other-0002"}).to_string().len(),
            "{why}: the key went with its yes"
        );
    }
    // **Neither**: it goes, with no card.
    regrant(&w, |g| setup(g, &|_| {}, vec![]));
    let (status, ..) = ask_in_time(&mut s, post("api.test", store, &JSON_AS, &body)).await;
    assert_eq!(status, 200, "a store from a free connection with no money");
}

/// **What counts as a store, and what is shown of it** (#1947 PR 2; j2's
/// fixes 4 and 6). Every place the key goes is named (two components of an
/// app, Pages' production and preview), and where it goes. The placeholder
/// anywhere else -- written escaped in the body, in a header, percent-encoded
/// in the path -- or a name the card can't show, makes it no store, and
/// nothing is swapped. A key stored is never passed on in an answer the
/// server compressed.
#[tokio::test]
async fn a_store_names_every_place_and_is_none_where_the_key_is_also_elsewhere() {
    use crate::protocol::{Store, StoreOffer, StorePath};
    use serde_json::json;
    let mut w = world().await;
    const JSON_AS: [(&str, &str); 2] = [SECRET_ON, ("content-type", "application/json")];
    let stores = vec![
        Store {
            route: "PATCH /pages/{project}".into(),
            paths: vec![StorePath {
                path: "deployment_configs.*.env_vars.*.value".into(),
                when: Some(("type".into(), "secret_text".into())),
                name: Some("^".into()),
            }],
        },
        Store {
            route: "POST /apps/{app}/secrets/{name}".into(),
            paths: vec![StorePath {
                path: "value".into(),
                when: None,
                name: Some("{name}".into()),
            }],
        },
    ];
    // Held as money where `money`, to read what the card would say.
    let setup = |g: &mut Grant, money: bool, allowed: Vec<Allowed>| {
        g.entries[0].rule = Rule::Free;
        g.entries[0].all_money = money;
        g.entries[0].stores = stores.clone();
        g.entries[1].storable = true;
        g.allowed = allowed;
    };
    regrant(&w, |g| setup(g, true, vec![]));
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let ph = "vilago-secret:other";
    let patch = |body: &str, headers: &[(&str, &str)]| {
        let mut r = post("api.test", "/pages/blog", headers, body);
        *r.method_mut() = "PATCH".parse().unwrap();
        r
    };
    // **Two places, two names, and where**: held, and every name said.
    let two = json!({"deployment_configs": {
        "production": {"env_vars": {"OPENAI_API_KEY": {"type": "secret_text", "value": ph}}},
        "preview": {"env_vars": {"OPENAI_API_KEY_PREVIEW": {"type": "secret_text", "value": ph}}}
    }})
    .to_string();
    let (status, ..) = ask_in_time(&mut s, patch(&two, &JSON_AS)).await;
    assert_eq!(status, 403);
    let held = drain(&mut w)
        .into_iter()
        .find_map(|l| l.held)
        .expect("held");
    let offer = held.store.clone().expect("a store");
    assert_eq!(offer.source, "other");
    let mut names = offer.names.clone();
    names.sort();
    assert_eq!(names, ["OPENAI_API_KEY", "OPENAI_API_KEY_PREVIEW"]);
    assert_eq!(offer.target.as_deref(), Some("project blog"));
    // And a yes puts the key in both, and nowhere else.
    let yes = Allowed {
        id: "actions:1".into(),
        connection: "echo".into(),
        method: "PATCH".into(),
        host: "api.test".into(),
        port: 443,
        path: "/pages/blog".into(),
        query: None,
        content_type: held.content_type.clone(),
        body_sha256: held.body_sha256.clone(),
        keyless: false,
        operation: None,
        store_from: Some("other".into()),
        paste: None,
    };
    regrant(&w, |g| setup(g, true, vec![yes.clone()]));
    let (status, j, text) = ask_in_time(&mut s, patch(&two, &JSON_AS)).await;
    assert_eq!(status, 200, "{text}");
    assert!(
        text.matches(ph).count() >= 2 && !text.contains("REAL-other-0002"),
        "{text}"
    );
    assert!(j["len"].as_u64().unwrap() > two.len() as u64 - 10, "{j}");

    // **None where it is also elsewhere**, however it is written: each goes
    // out as any change, and nothing is swapped.
    regrant(&w, |g| setup(g, false, vec![]));
    drain(&mut w);
    let escaped = r#"{"deployment_configs":{"production":{"env_vars":{"K":{"type":"secret_text","value":"vilago-secret:other"}}}},"note":"vilago-secret:other"}"#;
    let cases: Vec<(&str, Request<Full<Bytes>>)> = vec![
        ("escaped elsewhere in the body", patch(escaped, &JSON_AS)),
        (
            "in a header",
            patch(
                &two,
                &[
                    SECRET_ON,
                    ("content-type", "application/json"),
                    ("x-note", ph),
                ],
            ),
        ),
        ("in the path, percent-encoded", {
            let body = json!({"value": ph}).to_string();
            post(
                "api.test",
                "/apps/x/secrets/vilago%2Dsecret:other",
                &JSON_AS,
                &body,
            )
        }),
        ("a name the card can't show", {
            let body = json!({"value": ph}).to_string();
            post("api.test", "/apps/x/secrets/bad:name", &JSON_AS, &body)
        }),
    ];
    for (why, req) in cases {
        let (status, _, text) = ask_in_time(&mut s, req).await;
        assert_eq!(status, 200, "{why}: no store, so as any change");
        assert!(!text.contains("REAL-other-0002"), "{why}: {text}");
    }
    for l in drain(&mut w) {
        assert!(l.held.is_none(), "{l:?}");
    }

    // **A compressed answer to a store is refused**, the key having gone.
    let body = json!({"value": ph}).to_string();
    regrant(&w, |g| setup(g, true, vec![]));
    let (status, ..) = ask_in_time(
        &mut s,
        post("api.test", "/apps/x/secrets/compressed", &JSON_AS, &body),
    )
    .await;
    assert_eq!(status, 403);
    let held = drain(&mut w)
        .into_iter()
        .find_map(|l| l.held)
        .expect("held");
    assert_eq!(
        held.store,
        Some(StoreOffer {
            source: "other".into(),
            names: vec!["compressed".into()],
            target: Some("app x".into())
        })
    );
    let yes = Allowed {
        id: "actions:9".into(),
        path: "/apps/x/secrets/compressed".into(),
        method: "POST".into(),
        body_sha256: held.body_sha256.clone(),
        content_type: held.content_type.clone(),
        ..yes.clone()
    };
    regrant(&w, |g| setup(g, true, vec![yes.clone()]));
    let (status, _, text) = ask_in_time(
        &mut s,
        post("api.test", "/apps/x/secrets/compressed", &JSON_AS, &body),
    )
    .await;
    assert_eq!(status, 502, "{text}");
    assert!(text.contains("compressed"), "{text}");
}

/// **A long body's card says it shows only its start** (j2's N1 on #1388):
/// the held line carries the body's length.
#[tokio::test]
async fn a_held_long_body_says_how_long_it_is() {
    let mut w = world().await;
    regrant(&w, |g| asks_every_change(&mut g.entries[0]));
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let body = format!("{{\"body\":\"{}\"}}", "x".repeat(400));
    let (status, ..) = ask_in_time(&mut s, post("api.test", "/issues", &[SECRET_ON], &body)).await;
    assert_eq!(status, 403);
    let h = drain(&mut w)
        .into_iter()
        .find_map(|l| l.held)
        .expect("a held line");
    assert_eq!(h.body_start.chars().count(), 300);
    assert_eq!(h.body_len, Some(body.len() as u64));
}

/// **Only a body over the cap is too big to ask about** (#1970): 256 MiB,
/// and 16 MiB under test. Its line says the cap.
#[tokio::test]
async fn a_held_change_too_big_to_ask_about_is_not_sent() {
    let w = world().await;
    regrant(&w, |g| asks_every_change(&mut g.entries[0]));
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let big = "x".repeat(crate::held::HELD_MAX as usize + 1);
    let (status, j, text) =
        ask_in_time(&mut s, post("api.test", "/upload", &[SECRET_ON], &big)).await;
    assert_eq!(status, 403);
    assert!(
        j.is_null() && text.contains("over 16 MiB, too big to ask about"),
        "{text}"
    );
}

/// The held line a request left, whichever connection held it.
fn held_here(w: &mut World) -> HeldRequest {
    *drain(w)
        .into_iter()
        .find_map(|l| l.held)
        .expect("a held line")
}

/// **A 15 MB change is held, not refused** (#1970: a podcast's episode,
/// published to Cloudflare Pages): its card has its size and type and no
/// start; after a yes the same 15 MB goes through, every byte; and the
/// same with one byte changed is held again, as a new card, and nothing of
/// it goes out -- the yes is still there for the one it named.
#[tokio::test]
async fn a_15_mb_change_is_held_and_goes_whole_after_a_yes_and_not_one_byte_different() {
    let mut w = world().await;
    regrant(&w, |g| asks_every_change(&mut g.entries[0]));
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let path = "/client/v4/accounts/a1/r2/buckets/pod/objects/ep42.mp3";
    let audio = ("content-type", "audio/mpeg");
    let episode: String = (0..15_000_000u32)
        .map(|i| char::from(b'a' + (i % 26) as u8))
        .collect();
    let (status, j, text) = ask_in_time(
        &mut s,
        post("api.test", path, &[SECRET_ON, audio], &episode),
    )
    .await;
    assert_eq!(status, 403, "{text}");
    assert!(
        j.is_null() && !text.contains("too big"),
        "held, not refused: {text}"
    );
    let held = held_here(&mut w);
    assert_eq!(held.body_len, Some(15_000_000));
    assert_eq!(held.content_type.as_deref(), Some("audio/mpeg"));
    assert_eq!(held.body_start, "", "too big to show");
    assert_eq!(held.files, None, "one");
    let whole = crate::server::hex(
        ring::digest::digest(&ring::digest::SHA256, episode.as_bytes()).as_ref(),
    );
    assert_eq!(held.body_sha256, whole, "named by all of it");
    let yes = Allowed {
        id: "actions:15".into(),
        connection: "echo".into(),
        method: "POST".into(),
        host: "api.test".into(),
        port: 443,
        path: path.into(),
        query: None,
        content_type: Some("audio/mpeg".into()),
        body_sha256: held.body_sha256.clone(),
        keyless: false,
        operation: None,
        store_from: None,
        paste: None,
    };
    regrant(&w, |g| {
        asks_every_change(&mut g.entries[0]);
        g.allowed = vec![yes];
    });
    // One byte different, at the very end: held again, a card of its own.
    let mut other = episode.clone();
    other.pop();
    other.push('!');
    let (status, ..) =
        ask_in_time(&mut s, post("api.test", path, &[SECRET_ON, audio], &other)).await;
    assert_eq!(status, 403, "one byte different");
    let again = held_here(&mut w);
    assert_ne!(again.body_sha256, held.body_sha256);
    assert_eq!(again.body_len, Some(15_000_000));
    // The one it named: through, whole, and the yes spent.
    let (status, j, text) = ask_in_time(
        &mut s,
        post("api.test", path, &[SECRET_ON, audio], &episode),
    )
    .await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(j["len"], 15_000_000, "every byte");
    assert_eq!(j["sha"], whole.as_str(), "byte for byte");
    let (status, ..) = ask_in_time(
        &mut s,
        post("api.test", path, &[SECRET_ON, audio], &episode),
    )
    .await;
    assert_eq!(status, 403, "a yes once");
}

/// **A card says how many files a change carries** (#1970): Cloudflare
/// Pages' `assets/upload`, a JSON array, an item a file.
#[tokio::test]
async fn a_pages_upload_card_says_how_many_files() {
    let mut w = world().await;
    regrant(&w, |g| asks_every_change(&mut g.entries[0]));
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let three = r#"[{"key":"a1","value":"QUJD","metadata":{"contentType":"audio/mpeg"},"base64":true},
        {"key":"b2","value":"REVG","metadata":{"contentType":"text/html"},"base64":true},
        {"key":"c3","value":"R0hJ","metadata":{"contentType":"text/css"},"base64":true}]"#;
    let json = ("content-type", "application/json");
    let (status, ..) = ask_in_time(
        &mut s,
        post(
            "api.test",
            "/client/v4/pages/assets/upload",
            &[SECRET_ON, json],
            three,
        ),
    )
    .await;
    assert_eq!(status, 403);
    assert_eq!(held_here(&mut w).files, Some(3));
}

#[test]
fn a_yes_names_a_connection_the_grant_holds_and_a_request() {
    let yes = |connection: &str, sha: &str| Allowed {
        id: "actions:1".into(),
        connection: connection.into(),
        method: "POST".into(),
        host: "api.test".into(),
        port: 443,
        path: "/issues".into(),
        query: None,
        content_type: None,
        body_sha256: sha.into(),
        keyless: false,
        operation: None,
        store_from: None,
        paste: None,
    };
    let sha = "a".repeat(64);
    let mut g = grant(8123);
    g.allowed = vec![yes("echo", &sha)];
    check_grant(&g).unwrap();
    g.allowed = vec![yes("nobody", &sha)];
    assert!(check_grant(&g).is_err());
    g.allowed = vec![yes("echo", "abc")];
    assert!(check_grant(&g).is_err());
}

#[tokio::test]
async fn a_turn_that_ended_can_no_longer_use_a_tunnel_it_opened() {
    let w = world().await;
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (status, ..) = ask(
        &mut s,
        get(
            "api.test",
            "/",
            &[("authorization", "Bearer vilago-secret:echo")],
        ),
    )
    .await;
    assert_eq!(status, 200);
    w.proxy.revoke(TURN);
    // **Closed with its grant** (Ponto step 10a; j2's R1 on #1477): a
    // request after it is refused, or finds the tunnel gone.
    never_sent(
        &mut s,
        get(
            "api.test",
            "/",
            &[("authorization", "Bearer vilago-secret:echo")],
        ),
    )
    .await;
    let (status, ..) = connect_raw(w.proxy.addr(), "api.test:443", Some(&auth())).await;
    assert_eq!(status, 407);
}

/// **A request on a tunnel whose grant was taken back never reaches the
/// server**: the tunnel is closed, or, if the request got in first, it's
/// refused. Then the tunnel is gone.
async fn never_sent(s: &mut SendRequest<Full<Bytes>>, req: Request<Full<Bytes>>) {
    tokio::time::sleep(Duration::from_millis(50)).await;
    let sent = tokio::time::timeout(Duration::from_secs(10), s.send_request(req))
        .await
        .expect("an answer or an error in time");
    if let Ok(resp) = sent {
        assert_eq!(resp.status(), 403);
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(
            text.starts_with("vilago proxy:"),
            "it reached the server: {text}"
        );
    }
    let again = tokio::time::timeout(
        Duration::from_secs(10),
        s.send_request(get("api.test", "/", &[])),
    )
    .await
    .expect("an error in time");
    assert!(again.is_err(), "the tunnel is still open");
}

#[tokio::test]
async fn a_tunnel_belongs_to_the_secret_it_was_opened_with_not_the_turns_name() {
    let w = world().await;
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let bearer = [("authorization", "Bearer vilago-secret:echo")];
    // The turn's connections change, under the same secret: the tunnel goes
    // on, with the grant as it is now.
    let mut g = grant(w.plain_echo.port());
    g.entries[0].secret = Secret::new("REAL-echo-0009");
    w.proxy.grant(g).unwrap();
    let (status, j, _) = ask(&mut s, get("api.test", "/", &bearer)).await;
    assert_eq!(status, 200);
    assert_eq!(
        seen(&j)["headers"]["authorization"],
        "Bearer REAL-echo-0009"
    );
    // A later turn granted under the same name, with its own secret: the
    // old tunnel is closed, as at a revoke, and its request never sent.
    let mut g = grant(w.plain_echo.port());
    g.secret = Secret::new("a-later-turns-secret-000");
    w.proxy.grant(g).unwrap();
    never_sent(&mut s, get("api.test", "/", &bearer)).await;
}

#[tokio::test]
async fn a_second_host_header_is_refused_not_sent() {
    let w = world().await;
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let req = Request::get("/")
        .header("host", "api.test")
        .header("host", "other.test")
        .header("authorization", "Bearer vilago-secret:echo")
        .body(Full::new(Bytes::new()))
        .unwrap();
    let (status, j, text) = ask(&mut s, req).await;
    assert_eq!(status, 403, "{text}");
    assert!(j.is_null(), "it reached the server: {text}");
    // Plain HTTP to the private host named for it, too.
    let port = w.plain_echo.port();
    let (status, j) = plain_get(
        &w,
        &format!("http://ha.lan:{port}/api/states"),
        &[
            ("host", "elsewhere.test"),
            ("authorization", "Bearer vilago-secret:homeas"),
        ],
    )
    .await;
    assert_eq!(status, 403);
    assert!(j.is_null(), "it reached the server: {j}");
}

#[tokio::test]
async fn a_client_that_never_finishes_tls_is_let_go() {
    let mut w = world_with(|h| h.within = Some(Duration::from_millis(300))).await;
    let (status, head, mut s) = connect_raw(w.proxy.addr(), "api.test:443", Some(&auth())).await;
    assert_eq!(status, 200, "{head}");
    // No ClientHello: the proxy closes the connection, well before a
    // kernel's timeout would.
    let mut b = [0u8; 1];
    let n = tokio::time::timeout(Duration::from_secs(5), s.read(&mut b))
        .await
        .expect("the proxy let go in time")
        .unwrap_or(0);
    assert_eq!(n, 0);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let logs = drain(&mut w);
    assert!(
        logs.iter().any(|l| l
            .reason
            .as_deref()
            .is_some_and(|r| r.contains("didn't finish TLS"))),
        "{logs:?}"
    );
}

#[tokio::test]
async fn the_log_names_the_connection_and_never_holds_a_query_or_a_secret() {
    let mut w = world().await;
    let mut s = through(&w, "api.test", &w.install_ca).await;
    ask(
        &mut s,
        get(
            "api.test",
            "/q?api_key=vilago-secret:echo&page=2",
            &[("authorization", "Bearer vilago-secret:echo")],
        ),
    )
    .await;
    let logs = drain(&mut w);
    let req = logs
        .iter()
        .find(|l| l.what == What::Request)
        .expect("a request line");
    assert_eq!(req.turn.as_deref(), Some(TURN));
    assert_eq!(req.method.as_deref(), Some("GET"));
    assert_eq!(req.path.as_deref(), Some("/q"));
    assert_eq!(req.status, Some(200));
    assert_eq!(req.connections, vec!["echo".to_string()]);
    let all = serde_json::to_string(&logs).unwrap();
    for never in ["REAL-", "api_key", "page=2", "vilago-secret:", TURN_SECRET] {
        assert!(!all.contains(never), "{never} in {all}");
    }
}

#[test]
fn a_grant_that_could_misplace_a_secret_is_refused_without_naming_it() {
    check_grant(&grant(8123)).unwrap();
    type Change = Box<dyn Fn(&mut Grant)>;
    let private = |host: &str| {
        Some(PrivateHost {
            scheme: Scheme::Http,
            host: host.into(),
            port: 80,
        })
    };
    let cases: Vec<(&str, Change)> = vec![
        (
            "a placeholder inside another",
            Box::new(|g| g.entries[1].placeholder = "x:vilago-secret:echo".into()),
        ),
        (
            "the same placeholder twice",
            Box::new(|g| g.entries[1].placeholder = "vilago-secret:echo".into()),
        ),
        (
            "an uppercase host",
            Box::new(|g| g.entries[0].hosts.push("API.test".into())),
        ),
        (
            "an address as a host",
            Box::new(|g| g.entries[0].hosts.push("140.82.112.6".into())),
        ),
        (
            "a host with a port",
            Box::new(|g| g.entries[0].hosts.push("api.test:443".into())),
        ),
        ("a turn with a colon", Box::new(|g| g.turn = "a:b".into())),
        (
            "a short turn secret",
            Box::new(|g| g.secret = Secret::new("short")),
        ),
        (
            "loopback as a private host",
            Box::new(move |g| g.entries[2].private_host = private("127.0.0.1")),
        ),
        (
            "the metadata service",
            Box::new(move |g| g.entries[2].private_host = private("169.254.169.254")),
        ),
        (
            "the metadata service through NAT64",
            Box::new(move |g| g.entries[2].private_host = private("64:ff9b::a9fe:a9fe")),
        ),
        (
            "the Host header",
            Box::new(|g| {
                g.entries[0]
                    .placements
                    .push(Placement::Header("host".into()))
            }),
        ),
        (
            "a secret holding a placeholder",
            Box::new(|g| g.entries[0].secret = Secret::new("REAL- vilago-secret:other")),
        ),
        ("no host", Box::new(|g| g.entries[1].hosts.clear())),
        (
            "no placement",
            Box::new(|g| g.entries[1].placements.clear()),
        ),
    ];
    for (what, change) in cases {
        let mut g = grant(8123);
        change(&mut g);
        let e = check_grant(&g).expect_err(what).to_string();
        assert!(
            !e.contains("REAL-") && !e.contains(TURN_SECRET),
            "{what}: {e}"
        );
    }
    // One that only begins another is fine: it's matched only whole.
    let mut g = grant(8123);
    g.entries[1].placeholder = "vilago-secret:echo-2".into();
    check_grant(&g).unwrap();
    // A header step 1 takes, this takes.
    let mut g = grant(8123);
    g.entries[1]
        .placements
        .push(Placement::Header("x.api-key".into()));
    check_grant(&g).unwrap();
    let shown = format!("{:?}", grant(8123));
    assert!(
        !shown.contains("REAL-") && !shown.contains(TURN_SECRET),
        "{shown}"
    );
}

#[tokio::test]
async fn it_listens_on_loopback_only() {
    let (cert, key) = Ca::generate().unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let init = Init {
        paste_sites: Default::default(),
        ca_cert_pem: cert,
        ca_key_pem: key,
        listen: Some("0.0.0.0:0".parse().unwrap()),
        spill_dir: None,
    };
    assert!(Proxy::start(init, tx).await.is_err());
}

/// The proxy's process, when [`the_proxy_runs_as_a_process_of_its_own`]
/// starts this test binary as it; otherwise nothing.
#[test]
fn proxy_child() {
    if std::env::var_os(CHILD).is_some() {
        // libtest has written `test tests::proxy_child ... ` with no newline,
        // which would run into the proxy's first line.
        use std::io::Write as _;
        let _ = std::io::stdout().write_all(b"\n");
        let _ = std::io::stdout().flush();
        std::process::exit(crate::process_main());
    }
}

async fn status_becomes(addr: SocketAddr, target: &str, want: u16) -> u16 {
    let mut got = 0;
    for _ in 0..100 {
        got = connect_raw(addr, target, Some(&auth())).await.0;
        if got == want {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    got
}

#[tokio::test]
async fn the_proxy_runs_as_a_process_of_its_own() {
    let mut cmd = tokio::process::Command::new(std::env::current_exe().unwrap());
    cmd.args([
        "--exact",
        "tests::proxy_child",
        "--nocapture",
        "--test-threads=1",
    ])
    .env(CHILD, "1");
    let (cert, key) = Ca::generate().unwrap();
    let init = Init {
        paste_sites: Default::default(),
        ca_cert_pem: cert,
        ca_key_pem: key,
        listen: None,
        spill_dir: None,
    };
    let (p, mut events) = Spawned::start(cmd, &init).await.unwrap();
    assert_ne!(p.id(), Some(std::process::id()));
    let (status, ..) = connect_raw(p.addr(), "example.com:443", Some(&auth())).await;
    assert_eq!(status, 407, "no grant yet");
    // The grant goes over the pipe; then a private address is refused
    // rather than challenged, and the log line comes back.
    p.grant(&grant(8123)).await.unwrap();
    assert_eq!(status_becomes(p.addr(), "127.0.0.1:9", 403).await, 403);
    let l = loop {
        let m = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("a log line")
            .expect("the pipe");
        if let FromProxy::Log(l) = m {
            if l.status == Some(403) {
                break l;
            }
        }
    };
    assert_eq!(l.turn.as_deref(), Some(TURN));
    // A grant the harness's side refuses never leaves it.
    let mut bad = grant(8123);
    bad.turn = "a:b".into();
    assert!(p.grant(&bad).await.is_err());
    p.revoke(TURN).await.unwrap();
    assert_eq!(status_becomes(p.addr(), "127.0.0.1:9", 407).await, 407);
}

/// Not `vilago_core::now`: this crate doesn't depend on vilago-core
/// (#1615).
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// `echo` signed in with OAuth: its token endpoint at `api.test/oauth/token`.
fn token_endpoint(expires_at: Option<u64>) -> TokenEndpoint {
    TokenEndpoint {
        host: "api.test".into(),
        path: "/oauth/token".into(),
        refresh_placeholder: "vilago-refresh:echo".into(),
        revoke: None,
        expires_at,
    }
}

const FORM: (&str, &str) = ("content-type", "application/x-www-form-urlencoded");

/// **A connection's token endpoint is answered by the proxy, never sent on**
/// (Ponto step 13a): a refresh gets its placeholders back, at its path with
/// or without a last `/`, as a form or as JSON; signing in is refused as the
/// proxy's own; the provider sees none of it, and its other paths go on.
#[tokio::test]
async fn a_token_endpoint_is_answered_by_the_proxy_and_never_sent_on() {
    let mut w = world().await;
    let at = unix_now() + 3600;
    regrant(&w, |g| {
        asks_every_change(&mut g.entries[0]);
        g.entries[0].token_endpoint = Some(token_endpoint(Some(at)));
    });
    let mut s = through(&w, "api.test", &w.install_ca).await;
    for (path, headers, body) in [
        (
            "/oauth/token",
            vec![FORM],
            "grant_type=refresh_token&refresh_token=vilago-refresh%3Aecho&client_id=x",
        ),
        (
            "/oauth/token/",
            vec![FORM, SECRET_ON],
            "client_id=x&grant%5Ftype=refresh%5Ftoken&refresh_token=anything",
        ),
        (
            "/oauth/token",
            vec![("content-type", "application/json")],
            r#"{"grant_type":"refresh_token","refresh_token":"x"}"#,
        ),
    ] {
        let (status, j, text) = ask_in_time(&mut s, post("api.test", path, &headers, body)).await;
        assert_eq!(status, 200, "{text}");
        assert!(j.get("method").is_none(), "it reached the server: {text}");
        assert_eq!(j["access_token"], "vilago-secret:echo");
        assert_eq!(j["refresh_token"], "vilago-refresh:echo");
        assert_eq!(j["token_type"], "Bearer");
        let n = j["expires_in"].as_u64().unwrap();
        assert!((3500..=3600).contains(&n), "{n}");
        assert!(!text.contains("REAL-echo"), "{text}");
    }
    // **Signing in isn't a turn's**: a device code, a code, a GET.
    for req in [
        post(
            "api.test",
            "/oauth/token",
            &[FORM],
            "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code&device_code=d",
        ),
        post(
            "api.test",
            "/oauth/token",
            &[FORM, SECRET_ON],
            "grant_type=authorization_code&code=c",
        ),
        get("api.test", "/oauth/token", &[SECRET_ON]),
    ] {
        let (status, j, text) = ask_in_time(&mut s, req).await;
        assert_eq!(status, 400, "{text}");
        assert!(j.get("method").is_none(), "it reached the server: {text}");
        assert_eq!(j["error"], "unsupported_grant_type");
    }
    // Its other paths go on, as the connection's rule says.
    let (status, j, _) = ask_in_time(&mut s, get("api.test", "/oauth/tokens", &[SECRET_ON])).await;
    assert_eq!((status, j["method"].as_str()), (200, Some("GET")));
    // **One about to run out still gives a minute**; none, no `expires_in`.
    regrant(&w, |g| {
        g.entries[0].token_endpoint = Some(token_endpoint(Some(1)));
    });
    let refresh = || {
        post(
            "api.test",
            "/oauth/token",
            &[FORM],
            "grant_type=refresh_token",
        )
    };
    let (_, j, _) = ask_in_time(&mut s, refresh()).await;
    assert_eq!(j["expires_in"], 60);
    regrant(&w, |g| {
        g.entries[0].token_endpoint = Some(token_endpoint(None));
    });
    let (_, j, _) = ask_in_time(&mut s, refresh()).await;
    assert!(j.get("expires_in").is_none(), "{j}");
    let logs = drain(&mut w);
    let answered: Vec<_> = logs.iter().filter(|l| l.what == What::Answered).collect();
    assert_eq!(answered.len(), 5, "{logs:?}");
    assert_eq!(answered[0].connections, ["echo"]);
    assert_eq!(answered[0].status, Some(200));
    let refused = logs
        .iter()
        .filter(|l| l.what == What::Refused && l.path.as_deref() == Some("/oauth/token"))
        .count();
    assert_eq!(refused, 3, "{logs:?}");
    let shown = format!("{logs:?}");
    assert!(!shown.contains("REAL-echo"), "{shown}");
}

/// **Without one, the same path goes on as any other**: only an entry with
/// a token endpoint has the proxy answer for it.
#[tokio::test]
async fn without_a_token_endpoint_its_path_goes_on() {
    let w = world().await;
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let (status, j, _) = ask_in_time(
        &mut s,
        post(
            "api.test",
            "/oauth/token",
            &[FORM],
            "grant_type=refresh_token",
        ),
    )
    .await;
    assert_eq!((status, j["method"].as_str()), (200, Some("POST")));
}

#[test]
fn a_token_endpoint_off_its_hosts_or_that_isnt_a_path_is_refused() {
    let te = |host: &str, path: &str, r: &str| TokenEndpoint {
        host: host.into(),
        path: path.into(),
        refresh_placeholder: r.into(),
        revoke: None,
        expires_at: None,
    };
    let checked = |t: TokenEndpoint| {
        let mut g = grant(8123);
        g.entries[0].token_endpoint = Some(t);
        check_grant(&g)
    };
    checked(te("api.test", "/oauth/token", "vilago-refresh:echo")).unwrap();
    for (t, why) in [
        (
            te("other.test", "/oauth/token", "vilago-refresh:echo"),
            "isn't one of its hosts",
        ),
        (
            te("api.test", "oauth/token", "vilago-refresh:echo"),
            "isn't a path",
        ),
        (
            te("api.test", "/oauth/token?x=1", "vilago-refresh:echo"),
            "isn't a path",
        ),
        (te("api.test", "/oauth/token", "short"), "8 to 256"),
        (
            te("api.test", "/oauth/token", "REAL-echo-0001"),
            "its secret or a placeholder",
        ),
        (
            te("api.test", "/oauth/token", "vilago-secret:other"),
            "its secret or a placeholder",
        ),
    ] {
        let e = checked(t).unwrap_err();
        assert!(format!("{e:#}").contains(why), "{e:#}");
    }
}

/// **A secret in the path is kept as its placeholder** (deploy's N1 on
/// #1410): a key handed in, put in the path as Telegram's API has it. In a
/// held line, so its card; in a read's line, a refusal's and a plain
/// request's. A yes naming the path as kept lets the request through as it
/// was sent: the rules route by the path itself.
#[tokio::test]
async fn a_secret_in_the_path_is_kept_as_its_placeholder() {
    let mut w = world().await;
    regrant(&w, |g| asks_every_change(&mut g.entries[0]));
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let body = r#"{"text":"hi"}"#;
    let send = || post("api.test", "/bot/REAL-echo-0001/send", &[REAL_ON], body);
    let (status, ..) = ask_in_time(&mut s, send()).await;
    assert_eq!(status, 403, "held");
    let (status, ..) = ask_in_time(
        &mut s,
        get("api.test", "/bot/REAL-echo-0001/me", &[REAL_ON]),
    )
    .await;
    assert_eq!(status, 200, "a read");
    let (status, ..) = ask_in_time(&mut s, get("other.test", "/bot/REAL-echo-0001/x", &[])).await;
    assert_eq!(status, 403, "another host on this tunnel");
    let (status, _) = plain_get(&w, "http://plain.test/bot/REAL-echo-0001/plain", &[]).await;
    assert_eq!(status, 200, "plain");
    let logs = drain(&mut w);
    let shown = format!("{logs:?}");
    assert!(!shown.contains("REAL-echo-0001"), "{shown}");
    let paths: Vec<(What, &str)> = logs
        .iter()
        .filter_map(|l| {
            Some((
                l.what,
                l.path.as_deref().filter(|p| p.starts_with("/bot/"))?,
            ))
        })
        .collect();
    assert_eq!(
        paths,
        [
            (What::Held, "/bot/vilago-secret:echo/send"),
            (What::Request, "/bot/vilago-secret:echo/me"),
            (What::Refused, "/bot/vilago-secret:echo/x"),
            (What::Request, "/bot/vilago-secret:echo/plain"),
        ]
    );
    // **A yes for it, as its card names it**, lets it through as it was.
    let held = logs.iter().find(|l| l.what == What::Held).expect("held");
    let yes = Allowed {
        id: "actions:9".into(),
        connection: "echo".into(),
        method: "POST".into(),
        host: "api.test".into(),
        port: 443,
        path: held.path.clone().expect("its path"),
        query: None,
        content_type: None,
        body_sha256: held.held.as_ref().expect("what it was").body_sha256.clone(),
        keyless: false,
        operation: None,
        store_from: None,
        paste: None,
    };
    regrant(&w, |g| {
        asks_every_change(&mut g.entries[0]);
        g.allowed = vec![yes.clone()];
    });
    let (status, j, _) = ask_in_time(&mut s, send()).await;
    assert_eq!(status, 200, "the yes");
    assert_eq!(
        seen(&j)["uri"],
        "/bot/REAL-echo-0001/send",
        "sent as it came"
    );
}

// ---- SigV4 (Ponto step 18c) -------------------------------------------------

const R2_KEY_ID: &str = "r2-key-id-0123";
const R2_SECRET: &str = "REAL-r2-secret-0004";
const R2_PLACEHOLDER: &str = "vilago-secret:r2";
const AMZ_DATE: &str = "20261104T150000Z";

/// **An S3-compatible connection**, as R2's is: signed with, never placed.
fn r2(rule: Rule) -> Entry {
    Entry {
        connection: "r2".into(),
        placeholder: R2_PLACEHOLDER.into(),
        secret: Secret::new(R2_SECRET),
        hosts: vec!["r2.test".into()],
        placements: vec![],
        private_host: None,
        rule,
        money: vec![],
        all_money: false,
        reads: vec![],
        reads_with_keys: vec![],
        changes: vec![],
        graphql: None,
        nobody_to_ask: false,
        token_endpoint: None,
        jwt: false,
        others_writing: vec![],
        sigv4: Some(SigV4 {
            key_id: R2_KEY_ID.into(),
        }),
        stores: Vec::new(),
        storable: false,
        swap_only: None,
        refuses: None,
    }
}

/// **The headers a tool sends to `host`**, signed with `secret` over all of
/// them.
fn signed_headers(
    secret: &str,
    method: &str,
    host: &str,
    path: &str,
    payload: &str,
    extra: &[(&str, &str)],
) -> hyper::HeaderMap {
    let uri: hyper::Uri = path.parse().unwrap();
    let mut h = hyper::HeaderMap::new();
    h.insert("host", host.parse().unwrap());
    h.insert("x-amz-content-sha256", payload.parse().unwrap());
    h.insert("x-amz-date", AMZ_DATE.parse().unwrap());
    for (k, v) in extra {
        h.insert(
            hyper::header::HeaderName::from_bytes(k.as_bytes()).unwrap(),
            v.parse().unwrap(),
        );
    }
    let mut names: Vec<String> = h.keys().map(|k| k.as_str().to_string()).collect();
    names.sort();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    crate::sigv4::sign_as_tool(
        secret, R2_KEY_ID, "auto", method, &uri, &mut h, &names, AMZ_DATE,
    );
    h
}

fn with_body(
    method: &str,
    path: &str,
    h: &hyper::HeaderMap,
    body: Vec<u8>,
) -> Request<Full<Bytes>> {
    let mut b = Request::builder().method(method).uri(path);
    for (k, v) in h {
        b = b.header(k, v);
    }
    b.body(Full::new(Bytes::from(body))).unwrap()
}

/// **What the echo server received**: its URI and headers.
fn arrived(j: &serde_json::Value) -> (hyper::Uri, hyper::HeaderMap) {
    let s = seen(j);
    let uri = s["uri"].as_str().unwrap().parse().unwrap();
    let mut h = hyper::HeaderMap::new();
    for (k, v) in s["headers"].as_object().unwrap() {
        h.insert(
            hyper::header::HeaderName::from_bytes(k.as_bytes()).unwrap(),
            v.as_str().unwrap().parse().unwrap(),
        );
    }
    (uri, h)
}

/// **Signed with its placeholder, a request arrives signed with the real
/// key** (step 18c): by its path and by its bucket's host, logged as its
/// connection's. One its placeholder didn't sign is refused, never sent;
/// another key's goes as it came.
#[tokio::test]
async fn a_request_its_placeholder_signed_arrives_signed_with_the_real_key() {
    let mut w = world().await;
    regrant(&w, |g| g.entries.push(r2(Rule::Free)));
    for (host, path) in [
        ("r2.test", "/photos/a.txt?list-type=2&prefix=a%2F"),
        ("photos.r2.test", "/a%20b.txt"),
    ] {
        let mut s = through(&w, host, &w.install_ca).await;
        let h = signed_headers(R2_PLACEHOLDER, "GET", host, path, "UNSIGNED-PAYLOAD", &[]);
        let (status, j, text) = ask(&mut s, with_body("GET", path, &h, vec![])).await;
        assert_eq!(status, 200, "{text}");
        let (uri, got) = arrived(&j);
        assert!(
            crate::sigv4::made_by(R2_SECRET, "GET", &uri, &got),
            "{host}: {got:?}"
        );
        assert!(!crate::sigv4::made_by(R2_PLACEHOLDER, "GET", &uri, &got));
        assert!(!text.contains(R2_SECRET));
        let logs = drain(&mut w);
        let l = logs
            .iter()
            .find(|l| l.what == What::Request)
            .expect("its line");
        assert_eq!(
            (l.host.as_str(), l.connections.clone()),
            (host, vec!["r2".to_string()])
        );
    }
    // **Not its placeholder's signature**: refused, saying why.
    let mut s = through(&w, "r2.test", &w.install_ca).await;
    let h = signed_headers(
        "vilago-secret:else",
        "GET",
        "r2.test",
        "/photos",
        "UNSIGNED-PAYLOAD",
        &[],
    );
    let (status, j, text) = ask(&mut s, with_body("GET", "/photos", &h, vec![])).await;
    assert_eq!(status, 403);
    assert!(j.is_null(), "it reached the server: {text}");
    assert!(text.contains("isn't one its placeholder makes"), "{text}");
    // **Another key id** goes as it came, ruled by its host.
    let mut h = signed_headers(
        R2_PLACEHOLDER,
        "GET",
        "r2.test",
        "/photos",
        "UNSIGNED-PAYLOAD",
        &[],
    );
    let other = h["authorization"]
        .to_str()
        .unwrap()
        .replace(R2_KEY_ID, "someone-else");
    h.insert("authorization", other.parse().unwrap());
    let (status, j, _) = ask(&mut s, with_body("GET", "/photos", &h, vec![])).await;
    assert_eq!(status, 200);
    assert_eq!(seen(&j)["headers"]["authorization"], other.as_str());
}

/// **A request the harness signed for `call_api` arrives signed with the
/// real key** (#1935 section 3, step 1), as a tool's does: a `PUT` with its
/// body and an `x-amz-meta-*` header of its own, at a bucket's host.
#[tokio::test]
async fn a_request_the_harness_signed_arrives_signed_with_the_real_key() {
    let w = world().await;
    regrant(&w, |g| g.entries.push(r2(Rule::Free)));
    let (host, path, body) = ("photos.r2.test", "/a%20b.txt", b"hello".to_vec());
    let added = crate::sigv4_sign(
        R2_PLACEHOLDER,
        R2_KEY_ID,
        "auto",
        "s3",
        "PUT",
        &format!("https://{host}{path}"),
        &[("x-amz-meta-from".into(), "j9".into())],
        &body,
        AMZ_DATE,
    )
    .expect("signed");
    let mut h = hyper::HeaderMap::new();
    h.insert("host", host.parse().unwrap());
    h.insert("x-amz-meta-from", "j9".parse().unwrap());
    for (k, v) in &added {
        h.insert(
            hyper::header::HeaderName::from_bytes(k.as_bytes()).unwrap(),
            v.parse().unwrap(),
        );
    }
    let mut s = through(&w, host, &w.install_ca).await;
    let (status, j, text) = ask(&mut s, with_body("PUT", path, &h, body.clone())).await;
    assert_eq!(status, 200, "{text}");
    let (uri, got) = arrived(&j);
    assert!(
        crate::sigv4::made_over(R2_SECRET, "PUT", &uri, &got, &body),
        "{got:?}"
    );
    assert!(!crate::sigv4::made_over(
        R2_PLACEHOLDER,
        "PUT",
        &uri,
        &got,
        &body
    ));
    assert!(!text.contains(R2_SECRET));
}

/// **A link asked for is answered here, signed with the real key** (#1935
/// section 3, step 4): nothing reaches the service, and its line says what
/// it's for and how long, under its connection, and never the link. Under a
/// read-only rule an upload's is refused and a download's made; one past a
/// day is refused; and a presigned address without the header is refused,
/// saying how to ask.
#[tokio::test]
async fn a_link_asked_for_is_answered_here_signed_with_the_real_key() {
    let mut w = world().await;
    let host = "photos.r2.test";
    let file = format!("https://{host}/in/a-b.csv");
    let theirs = |method: &str, expires: u64| {
        let url = crate::sigv4_presign(
            R2_PLACEHOLDER,
            R2_KEY_ID,
            "auto",
            "s3",
            method,
            &file,
            AMZ_DATE,
            expires,
        )
        .unwrap();
        url.strip_prefix(&format!("https://{host}"))
            .unwrap()
            .to_string()
    };
    let asked = |path: &str| get(host, path, &[("x-vilago-link", "share")]);
    for rule in [Rule::Free, Rule::ReadOnly] {
        regrant(&w, |g| g.entries.push(r2(rule)));
        drain(&mut w);
        let mut s = through(&w, host, &w.install_ca).await;
        for (method, expires, said) in [
            ("GET", 3600, "s3:link to download for 1 hour"),
            ("PUT", 900, "s3:link to upload for 15 minutes"),
        ] {
            let (status, j, text) = ask(&mut s, asked(&theirs(method, expires))).await;
            if rule == Rule::ReadOnly && method == "PUT" {
                assert_eq!(status, 403, "{text}");
                assert!(text.contains("only reads here"), "{text}");
                continue;
            }
            assert_eq!(status, 200, "{method}: {text}");
            assert!(j.is_null(), "it reached the server: {text}");
            let link = text.trim();
            let date = link
                .split("X-Amz-Date=")
                .nth(1)
                .and_then(|d| d.get(..16))
                .unwrap();
            assert_eq!(
                link,
                crate::sigv4_presign(
                    R2_SECRET, R2_KEY_ID, "auto", "s3", method, &file, date, expires
                )
                .unwrap(),
                "signed with the real key, from now"
            );
            assert_ne!(date, AMZ_DATE);
            assert!(!text.contains(R2_SECRET));
            let logs = drain(&mut w);
            assert!(logs.iter().all(|l| l.what != What::Request), "{logs:?}");
            let l = logs
                .iter()
                .find(|l| l.what == What::Linked)
                .expect("its line");
            assert_eq!(
                (
                    l.method.as_deref(),
                    l.path.as_deref(),
                    l.operation.as_deref(),
                    l.status,
                    l.connections.clone()
                ),
                (
                    Some(method),
                    Some("/in/a-b.csv"),
                    Some(said),
                    Some(200),
                    vec!["r2".to_string()]
                )
            );
            let all = serde_json::to_string(&logs).unwrap();
            assert!(!all.contains("X-Amz-Signature") && !all.contains(R2_SECRET));
        }
    }
    // **Past a day**, and **no header**: refused, never sent.
    let mut s = through(&w, host, &w.install_ca).await;
    let (status, j, text) = ask(&mut s, asked(&theirs("GET", 86_401))).await;
    assert_eq!(status, 403);
    assert!(j.is_null() && text.contains("a day at most"), "{text}");
    let (status, j, text) = ask(&mut s, get(host, &theirs("GET", 60), &[])).await;
    assert_eq!(status, 403);
    assert!(
        j.is_null() && text.contains("X-Vilago-Link: share"),
        "{text}"
    );
}

/// **An upload's chunks arrive signed with the real key**, each chained
/// from the request's new signature, the body as long as it came.
#[tokio::test]
async fn an_uploads_chunks_arrive_signed_with_the_real_key() {
    let w = world().await;
    regrant(&w, |g| g.entries.push(r2(Rule::Free)));
    let data: [&[u8]; 3] = [b"hello ", b"world", b""];
    let len = 6 + 5;
    // Its encoded length, as a tool says it: each chunk's line, data and
    // CRLF.
    let encoded: usize = data
        .iter()
        .map(|d| format!("{:x}", d.len()).len() + 17 + 64 + 2 + d.len() + 2)
        .sum();
    let h = signed_headers(
        R2_PLACEHOLDER,
        "PUT",
        "r2.test",
        "/photos/b.txt",
        "STREAMING-AWS4-HMAC-SHA256-PAYLOAD",
        &[
            ("content-encoding", "aws-chunked"),
            ("content-length", &encoded.to_string()),
            ("x-amz-decoded-content-length", &len.to_string()),
        ],
    );
    let body = crate::sigv4::chunked_as(R2_PLACEHOLDER, &h, &data);
    assert_eq!(body.len(), encoded);
    let mut s = through(&w, "r2.test", &w.install_ca).await;
    let (status, j, text) = ask(&mut s, with_body("PUT", "/photos/b.txt", &h, body.clone())).await;
    assert_eq!(status, 200, "{text}");
    let (uri, got) = arrived(&j);
    assert!(
        crate::sigv4::made_by(R2_SECRET, "PUT", &uri, &got),
        "{got:?}"
    );
    let want = crate::sigv4::chunked_as(R2_SECRET, &got, &data);
    assert_eq!(j["body"], String::from_utf8(want).unwrap());
    assert_ne!(j["body"], String::from_utf8(body).unwrap());
}

/// **A change that hands out access goes with no card** (#2039; the person
/// was offered "ask only before giving someone access", and didn't pick
/// it): a canned ACL or a grant on an upload, and a bucket's policy by its
/// query, as the same upload without them.
#[tokio::test]
async fn a_change_that_hands_out_access_goes_with_no_card() {
    let mut w = world().await;
    regrant(&w, |g| g.entries.push(r2(Rule::Free)));
    let mut s = through(&w, "r2.test", &w.install_ca).await;
    for (path, extra) in [
        ("/photos/c.txt", vec![("x-amz-acl", "public-read")]),
        (
            "/photos/c.txt",
            vec![(
                "x-amz-grant-read",
                "uri=\"http://acs.amazonaws.com/groups/global/AllUsers\"",
            )],
        ),
        ("/photos?policy", vec![]),
    ] {
        let h = signed_headers(
            R2_PLACEHOLDER,
            "PUT",
            "r2.test",
            path,
            "UNSIGNED-PAYLOAD",
            &extra,
        );
        let (status, j, text) =
            ask_in_time(&mut s, with_body("PUT", path, &h, b"x".to_vec())).await;
        assert_eq!(status, 200, "{path} {extra:?}: {text}");
        assert!(!j.is_null(), "it didn't reach the server: {text}");
        assert!(drain(&mut w).iter().all(|l| l.what != What::Held));
    }
    let h = signed_headers(
        R2_PLACEHOLDER,
        "PUT",
        "r2.test",
        "/photos/c.txt",
        "UNSIGNED-PAYLOAD",
        &[],
    );
    let (status, ..) =
        ask_in_time(&mut s, with_body("PUT", "/photos/c.txt", &h, b"x".to_vec())).await;
    assert_eq!(status, 200);
}

// ---- AWS itself (Ponto step 18c, part 2) ------------------------------------

const AWS_KEY_ID: &str = "AKIAIOSFODNN7EXAMPLE";
const AWS_SECRET: &str = "REAL-aws-secret-0005";
const AWS_PLACEHOLDER: &str = "vilago-secret:aws";
const JSON10: (&str, &str) = ("content-type", "application/x-amz-json-1.0");

/// **An AWS connection**, on AWS's own domain, with a few of the catalog's
/// lists in small.
fn aws(rule: Rule) -> Entry {
    Entry {
        connection: "aws".into(),
        placeholder: AWS_PLACEHOLDER.into(),
        secret: Secret::new(AWS_SECRET),
        hosts: vec!["amazonaws.com".into()],
        placements: vec![],
        private_host: None,
        rule,
        money: vec![
            "PUT /**?policy".into(),
            "OP iam:*".into(),
            "OP dynamodb:DeleteTable".into(),
        ],
        reads: vec![
            "OP ec2:Describe*".into(),
            "OP dynamodb:Describe*".into(),
            "OP sts:GetCallerIdentity".into(),
            "OP iam:List*".into(),
            "OP dynamodb:GetItem".into(),
            "OP monitoring:Describe*".into(),
        ],
        reads_with_keys: vec![],
        changes: vec![],
        graphql: None,
        nobody_to_ask: false,
        token_endpoint: None,
        jwt: false,
        others_writing: vec!["OP dynamodb:GetItem".into()],
        sigv4: Some(SigV4 {
            key_id: AWS_KEY_ID.into(),
        }),
        all_money: false,
        stores: Vec::new(),
        storable: false,
        swap_only: None,
        refuses: None,
    }
}

/// **The headers a tool sends to one of AWS's endpoints**, signed for
/// `service` with `secret` over all of them: over `body`'s hash, where they
/// don't say one, as every AWS API but S3's is.
fn aws_signed(
    secret: &str,
    service: &str,
    method: &str,
    host: &str,
    path: &str,
    extra: &[(&str, &str)],
    body: &[u8],
) -> hyper::HeaderMap {
    let uri: hyper::Uri = path.parse().unwrap();
    let mut h = hyper::HeaderMap::new();
    h.insert("host", host.parse().unwrap());
    h.insert("x-amz-date", AMZ_DATE.parse().unwrap());
    for (k, v) in extra {
        h.insert(
            hyper::header::HeaderName::from_bytes(k.as_bytes()).unwrap(),
            v.parse().unwrap(),
        );
    }
    let mut names: Vec<String> = h.keys().map(|k| k.as_str().to_string()).collect();
    names.sort();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    crate::sigv4::sign_for(
        secret,
        AWS_KEY_ID,
        "us-east-1",
        service,
        method,
        &uri,
        &mut h,
        &names,
        AMZ_DATE,
        body,
    );
    h
}

/// **Signed with its placeholder and no `x-amz-content-sha256`, an AWS
/// request arrives signed with the real key over its body** (part 2), at
/// a service's endpoint, logged as its connection's; S3 on AWS at a
/// bucket's host in a region; and one sent with a body it wasn't signed
/// for is refused, never sent.
#[tokio::test]
async fn an_aws_request_is_signed_again_over_its_body_at_aws_s_endpoints() {
    let mut w = world().await;
    regrant(&w, |g| g.entries.push(aws(Rule::Free)));
    let sts = "sts.us-east-1.amazonaws.com";
    let body = b"Action=GetCallerIdentity&Version=2011-06-15";
    let h = aws_signed(AWS_PLACEHOLDER, "sts", "POST", sts, "/", &[FORM], body);
    let mut s = through(&w, sts, &w.install_ca).await;
    let (status, j, text) = ask_in_time(&mut s, with_body("POST", "/", &h, body.to_vec())).await;
    assert_eq!(status, 200, "{text}");
    let (uri, got) = arrived(&j);
    assert!(
        crate::sigv4::made_over(AWS_SECRET, "POST", &uri, &got, body),
        "{got:?}"
    );
    assert!(!crate::sigv4::made_over(
        AWS_PLACEHOLDER,
        "POST",
        &uri,
        &got,
        body
    ));
    assert_eq!(j["body"], std::str::from_utf8(body).unwrap());
    assert!(!text.contains(AWS_SECRET));
    let logs = drain(&mut w);
    let l = logs
        .iter()
        .find(|l| l.what == What::Request)
        .expect("its line");
    assert_eq!(
        (l.host.as_str(), l.connections.clone()),
        (sts, vec!["aws".to_string()])
    );
    // **And the operation it named** (#1935 section 3, step 3), which Setup
    // shows in place of `POST /`.
    assert_eq!(l.operation.as_deref(), Some("sts:GetCallerIdentity"));
    // **Another body than it was signed for**: refused, saying why.
    let (status, j, text) = ask_in_time(
        &mut s,
        with_body(
            "POST",
            "/",
            &h,
            b"Action=AssumeRole&Version=2011-06-15".to_vec(),
        ),
    )
    .await;
    assert_eq!(status, 403);
    assert!(j.is_null(), "it reached the server: {text}");
    assert!(text.contains("isn't one its placeholder makes"), "{text}");
    // **S3 on AWS**, at a bucket's host in a region.
    let bucket = "photos.s3.us-west-2.amazonaws.com";
    let h = aws_signed(
        AWS_PLACEHOLDER,
        "s3",
        "GET",
        bucket,
        "/a%20b.txt",
        &[("x-amz-content-sha256", "UNSIGNED-PAYLOAD")],
        b"",
    );
    let mut s = through(&w, bucket, &w.install_ca).await;
    let (status, j, text) = ask_in_time(&mut s, with_body("GET", "/a%20b.txt", &h, vec![])).await;
    assert_eq!(status, 200, "{text}");
    let (uri, got) = arrived(&j);
    assert!(
        crate::sigv4::made_by(AWS_SECRET, "GET", &uri, &got),
        "{got:?}"
    );
}

/// **An AWS request signed with its placeholder**, sent, and answered.
#[allow(clippy::too_many_arguments)]
async fn aws_send(
    s: &mut SendRequest<Full<Bytes>>,
    service: &str,
    host: &str,
    method: &str,
    path: &str,
    extra: &[(&str, &str)],
    body: &[u8],
) -> (u16, serde_json::Value, String) {
    let h = aws_signed(AWS_PLACEHOLDER, service, method, host, path, extra, body);
    ask_in_time(s, with_body(method, path, &h, body.to_vec())).await
}

/// The held line in what the proxy said since, and its request.
fn held_of(w: &mut World) -> HeldRequest {
    let logs = drain(w);
    let l = logs.iter().find(|l| l.what == What::Held).expect("held");
    assert_eq!(l.connections, ["aws"]);
    *l.held.clone().unwrap()
}

/// **An AWS operation is ruled by its name where AWS reads it** (part 2):
/// a POST that reads goes where every change is money; one that changes,
/// by its form or its query, a GET too, is held with its operation on its
/// card; two names always ask; a JSON API's by `X-Amz-Target`. **Lambda's
/// REST API ignores a name**, so one never makes its change a read.
#[tokio::test]
async fn an_aws_operation_is_ruled_by_its_name_where_aws_reads_it() {
    let mut w = world().await;
    regrant(&w, |g| {
        let mut a = aws(Rule::Free);
        asks_every_change(&mut a);
        g.entries.push(a);
    });
    let ec2 = "ec2.us-east-1.amazonaws.com";
    let mut s = through(&w, ec2, &w.install_ca).await;
    let send = aws_send;
    let b = b"Action=DescribeInstances&Version=2016-11-15";
    let (status, _, text) = send(&mut s, "ec2", ec2, "POST", "/", &[FORM], b).await;
    assert_eq!(status, 200, "a POST that reads: {text}");
    drain(&mut w);
    let b = b"Action=TerminateInstances&InstanceId.1=i-1";
    let (status, j, text) = send(&mut s, "ec2", ec2, "POST", "/", &[FORM], b).await;
    assert_eq!(status, 403, "{text}");
    assert!(
        j.is_null() && text.contains("held for your person's yes"),
        "{text}"
    );
    let held = held_of(&mut w);
    assert_eq!(held.operation.as_deref(), Some("ec2:TerminateInstances"));
    // **A GET that changes**, by its query.
    let path = "/?Action=TerminateInstances&InstanceId.1=i-1";
    let (status, ..) = send(&mut s, "ec2", ec2, "GET", path, &[], b"").await;
    assert_eq!(status, 403);
    assert_eq!(
        held_of(&mut w).operation.as_deref(),
        Some("ec2:TerminateInstances")
    );
    // **Two names**: AWS acts on one, so it always asks.
    let path = "/?Action=DescribeInstances";
    let (status, ..) = send(&mut s, "ec2", ec2, "POST", path, &[FORM], b).await;
    assert_eq!(status, 403);
    let held = held_of(&mut w);
    assert_eq!(
        held.operation.as_deref(),
        Some("ec2:DescribeInstances, TerminateInstances")
    );
    // **A JSON API's, by X-Amz-Target.**
    let ddb = "dynamodb.us-east-1.amazonaws.com";
    let mut s = through(&w, ddb, &w.install_ca).await;
    let body = br#"{"TableName":"orders"}"#;
    let target = |op: &str| ("x-amz-target", format!("DynamoDB_20120810.{op}"));
    let (k, v) = target("DescribeTable");
    let (status, _, text) = send(
        &mut s,
        "dynamodb",
        ddb,
        "POST",
        "/",
        &[JSON10, (k, &v)],
        body,
    )
    .await;
    assert_eq!(status, 200, "{text}");
    drain(&mut w);
    let (k, v) = target("DeleteTable");
    let (status, ..) = send(
        &mut s,
        "dynamodb",
        ddb,
        "POST",
        "/",
        &[JSON10, (k, &v)],
        body,
    )
    .await;
    assert_eq!(status, 403);
    let held = held_of(&mut w);
    assert_eq!(held.operation.as_deref(), Some("dynamodb:DeleteTable"));
    // **Its items read are others' writing**, by its operation.
    let (k, v) = target("GetItem");
    let (status, ..) = send(
        &mut s,
        "dynamodb",
        ddb,
        "POST",
        "/",
        &[JSON10, (k, &v)],
        body,
    )
    .await;
    assert_eq!(status, 200);
    let logs = drain(&mut w);
    let l = logs
        .iter()
        .find(|l| l.what == What::Request)
        .expect("its line");
    assert!(l.read_others, "{l:?}");
    // **Lambda's REST API**: a name it ignores is no read, signed for
    // DynamoDB or not.
    let lambda = "lambda.us-east-1.amazonaws.com";
    let mut s = through(&w, lambda, &w.install_ca).await;
    let path = "/2015-03-31/functions/f/invocations";
    let (k, v) = target("DescribeTable");
    for service in ["lambda", "dynamodb"] {
        let (status, ..) = send(
            &mut s,
            service,
            lambda,
            "POST",
            path,
            &[JSON10, (k, &v)],
            b"{}",
        )
        .await;
        assert_eq!(status, 403, "{service}");
        let held = held_of(&mut w);
        assert_eq!(held.operation, None, "not where AWS reads one");
    }
    // **Another key's request is ruled by its operation too**, as a key a
    // read handed back is: its form read, its body as it came.
    let mut s = through(&w, ec2, &w.install_ca).await;
    for (b, want) in [
        (&b"Action=DescribeInstances"[..], 200),
        (&b"Action=TerminateInstances"[..], 403),
    ] {
        let mut h = aws_signed(AWS_PLACEHOLDER, "ec2", "POST", ec2, "/", &[FORM], b);
        let other = h["authorization"]
            .to_str()
            .unwrap()
            .replace(AWS_KEY_ID, "ASIAOTHER");
        h.insert("authorization", other.parse().unwrap());
        let (status, j, text) = ask_in_time(&mut s, with_body("POST", "/", &h, b.to_vec())).await;
        assert_eq!(status, want, "{text}");
        if want == 200 {
            assert_eq!(seen(&j)["headers"]["authorization"], other.as_str());
        } else {
            let held = held_of(&mut w);
            assert!(held.keyless);
            assert_eq!(held.operation.as_deref(), Some("ec2:TerminateInstances"));
        }
    }
    // **Under "read and change freely"**, IAM's changes still ask, and
    // its reads read.
    regrant(&w, |g| g.entries.push(aws(Rule::Free)));
    let iam = "iam.amazonaws.com";
    let mut s = through(&w, iam, &w.install_ca).await;
    let b = b"Action=CreateAccessKey&UserName=agent&Version=2010-05-08";
    let (status, ..) = send(&mut s, "iam", iam, "POST", "/", &[FORM], b).await;
    assert_eq!(status, 403);
    held_of(&mut w);
    let b = b"Action=ListUsers&Version=2010-05-08";
    let (status, _, text) = send(&mut s, "iam", iam, "POST", "/", &[FORM], b).await;
    assert_eq!(status, 200, "{text}");
}

/// **A yes for an AWS operation lets through that operation only** (part
/// 2): the same body named as another is held; once is spent; for the
/// rest of a task, the same operation with any body, never another.
#[tokio::test]
async fn a_yes_for_an_aws_operation_lets_through_that_operation_only() {
    let w = world().await;
    let ddb = "dynamodb.us-east-1.amazonaws.com";
    let body: &[u8] = br#"{"TableName":"orders","Item":{"id":{"S":"1"}}}"#;
    let sha: String = ring::digest::digest(&ring::digest::SHA256, body)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let yes = |id: &str, op: &str| Allowed {
        id: id.into(),
        connection: "aws".into(),
        method: "POST".into(),
        host: ddb.into(),
        port: 443,
        path: "/".into(),
        query: None,
        content_type: Some(JSON10.1.into()),
        body_sha256: sha.clone(),
        keyless: false,
        operation: Some(op.into()),
        store_from: None,
        paste: None,
    };
    regrant(&w, |g| {
        let mut a = aws(Rule::Free);
        asks_every_change(&mut a);
        g.entries.push(a);
        g.allowed = vec![yes("actions:1", "dynamodb:PutItem")];
    });
    let mut s = through(&w, ddb, &w.install_ca).await;
    for (op, body, want, why) in [
        (
            "BatchWriteItem",
            body,
            403,
            "the same body, another operation",
        ),
        ("PutItem", body, 200, "its own"),
        ("PutItem", body, 403, "spent"),
        ("DeleteItem", &b"{}"[..], 403, "not another"),
    ] {
        let t = format!("DynamoDB_20120810.{op}");
        let (status, _, text) = aws_send(
            &mut s,
            "dynamodb",
            ddb,
            "POST",
            "/",
            &[JSON10, ("x-amz-target", &t)],
            body,
        )
        .await;
        assert_eq!(status, want, "{why}: {text}");
    }
}

/// **A gzipped form is read as AWS unpacks it** (j2's B2 on #1468):
/// `?Action=DescribeAlarms` with a gzipped `Action=DeleteAlarms` always
/// asks, its card naming both; a gzipped `DescribeAlarms` reads, and
/// arrives as it was sent, gzipped.
#[tokio::test]
async fn a_gzipped_form_is_read_as_aws_unpacks_it() {
    use std::io::Write as _;
    let gz = |b: &[u8]| {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(b).unwrap();
        e.finish().unwrap()
    };
    let mut w = world().await;
    regrant(&w, |g| g.entries.push(aws(Rule::Free)));
    let cw = "monitoring.us-east-1.amazonaws.com";
    let mut s = through(&w, cw, &w.install_ca).await;
    let gzip = ("content-encoding", "gzip");
    let body = gz(b"Action=DeleteAlarms&AlarmNames.member.1=x");
    let (status, j, text) = aws_send(
        &mut s,
        "monitoring",
        cw,
        "POST",
        "/?Action=DescribeAlarms",
        &[FORM, gzip],
        &body,
    )
    .await;
    assert_eq!(status, 403, "{text}");
    assert!(j.is_null(), "it reached the server: {text}");
    let held = held_of(&mut w);
    assert_eq!(
        held.operation.as_deref(),
        Some("monitoring:DescribeAlarms, DeleteAlarms")
    );
    let body = gz(b"Action=DescribeAlarms&Version=2010-08-01");
    let (status, j, text) =
        aws_send(&mut s, "monitoring", cw, "POST", "/", &[FORM, gzip], &body).await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(j["len"], body.len(), "sent as it came");
    let (uri, got) = arrived(&j);
    assert_eq!(got["content-encoding"], "gzip");
    assert!(crate::sigv4::made_over(
        AWS_SECRET, "POST", &uri, &got, &body
    ));
}

/// Codex's JWT-shaped stand-in access token (#1966), as the harness makes
/// one, saying it runs out at `exp`.
fn codex_jwt(exp: u64) -> String {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
    format!(
        "{}.{}.{}",
        B64.encode(r#"{"alg":"RS256","typ":"JWT","kid":"vilago-secret:_codex"}"#),
        B64.encode(format!(r#"{{"sub":"vilago-secret:_codex","exp":{exp}}}"#)),
        B64.encode("vilago-secret:_codex")
    )
}

const CODEX_REAL: &str = "REAL-chatgpt-access-0004";

/// **An AI login's entry** (#1966): Codex's ChatGPT sign-in, swapped on two
/// of `chatgpt.com`'s routes alone, its token and revocation endpoints on
/// `auth.openai.com` the proxy's own.
fn codex_entry(at: u64) -> Entry {
    let mut e = grant(0).entries[1].clone();
    e.connection = "codex".into();
    e.placeholder = codex_jwt(at);
    e.secret = Secret::new(CODEX_REAL);
    e.hosts = vec!["chatgpt.com".into(), "auth.openai.com".into()];
    e.jwt = true;
    e.token_endpoint = Some(TokenEndpoint {
        host: "auth.openai.com".into(),
        path: "/oauth/token".into(),
        refresh_placeholder: "vilago-refresh:_codex".into(),
        expires_at: Some(at),
        revoke: Some("/oauth/revoke".into()),
    });
    e.swap_only = Some(SwapOnly {
        host: "chatgpt.com".into(),
        routes: vec![
            "* /backend-api/codex/**".into(),
            "GET /backend-api/wham/accounts/check".into(),
        ],
        who: "Codex".into(),
    });
    e
}

/// **An AI login is swapped on its routes alone** (#1966; j2's review of
/// the design): Codex's own route gets the real token, the positive
/// control, while its stand-in on a ChatGPT history route, its cloud tasks,
/// or a path dressed up to look like its own is refused, never sent. A
/// request off its routes with no stand-in goes as any does, and the
/// stand-in on another host goes as the placeholder it is.
#[tokio::test]
async fn an_ai_login_is_swapped_on_its_routes_alone() {
    let w = world().await;
    let at = unix_now() + 3600;
    regrant(&w, |g| g.entries.push(codex_entry(at)));
    let mut s = through(&w, "chatgpt.com", &w.install_ca).await;
    // A later `exp` than the grant's, as a Codex that renewed holds.
    let bearer = format!("Bearer {}", codex_jwt(at + 7200));
    let on = [("authorization", bearer.as_str())];
    let (status, j, text) = ask_in_time(
        &mut s,
        post("chatgpt.com", "/backend-api/codex/responses", &on, "{}"),
    )
    .await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(
        seen(&j)["headers"]["authorization"],
        format!("Bearer {CODEX_REAL}")
    );
    assert!(!text.contains(CODEX_REAL), "masked back: {text}");
    let (status, j, _) = ask_in_time(
        &mut s,
        get("chatgpt.com", "/backend-api/wham/accounts/check", &on),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(
        seen(&j)["headers"]["authorization"],
        format!("Bearer {CODEX_REAL}")
    );
    for path in [
        "/backend-api/conversations",
        "/backend-api/wham/tasks",
        "/backend-api/memories",
        "/backend-api/codex/../conversations",
        "/backend-api/codex/%2e%2e/conversations",
    ] {
        let (status, j, text) = ask_in_time(&mut s, get("chatgpt.com", path, &on)).await;
        assert_eq!(status, 403, "{path}: {text}");
        assert!(
            j.get("method").is_none(),
            "{path} reached the server: {text}"
        );
        assert!(
            text.contains("isn't one Codex uses, so its sign-in isn't put on it"),
            "{path}: {text}"
        );
    }
    let (status, j, _) = ask_in_time(
        &mut s,
        get("chatgpt.com", "/backend-api/conversations", &[]),
    )
    .await;
    assert_eq!(status, 200, "no stand-in on it, so it goes");
    assert!(seen(&j)["headers"].get("authorization").is_none());
    let mut o = through(&w, "other.test", &w.install_ca).await;
    let (_, j, _) = ask_in_time(&mut o, get("other.test", "/x", &on)).await;
    assert_eq!(
        seen(&j)["headers"]["authorization"],
        bearer,
        "another host gets the stand-in as it is"
    );
}

/// **An AI login's renewal and sign-out are answered here** (#1966): a
/// Codex that renews gets stand-ins back, and its sign-out gets `200`, so
/// `codex logout` in a turn can't sign its person out. Neither reaches
/// `auth.openai.com`, nor does anything else sent there, which is refused.
#[tokio::test]
async fn an_ai_logins_renewal_and_sign_out_are_answered_here() {
    let w = world().await;
    let at = unix_now() + 3600;
    regrant(&w, |g| g.entries.push(codex_entry(at)));
    let mut s = through(&w, "auth.openai.com", &w.install_ca).await;
    let json = [("content-type", "application/json")];
    let (status, j, text) = ask_in_time(
        &mut s,
        post(
            "auth.openai.com",
            "/oauth/token",
            &json,
            r#"{"client_id":"app_x","grant_type":"refresh_token","refresh_reason":"proactive_expiry","refresh_token":"vilago-refresh:_codex"}"#,
        ),
    )
    .await;
    assert_eq!(status, 200, "{text}");
    assert!(j.get("method").is_none(), "it reached the server: {text}");
    assert_eq!(j["access_token"], codex_jwt(at));
    assert_eq!(j["refresh_token"], "vilago-refresh:_codex");
    assert!(!text.contains(CODEX_REAL), "{text}");
    let (status, j, text) = ask_in_time(
        &mut s,
        post(
            "auth.openai.com",
            "/oauth/revoke",
            &json,
            r#"{"token":"vilago-refresh:_codex","token_type_hint":"refresh_token","client_id":"app_x"}"#,
        ),
    )
    .await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(j, serde_json::json!({}), "answered here: {text}");
    let bearer = format!("Bearer {}", codex_jwt(at));
    for (path, on) in [
        ("/authorize", vec![]),
        (
            "/backend-api/codex/responses",
            vec![("authorization", bearer.as_str())],
        ),
    ] {
        let (status, j, text) = ask_in_time(&mut s, get("auth.openai.com", path, &on)).await;
        assert_eq!(status, 403, "{path}: {text}");
        assert!(
            j.get("method").is_none(),
            "{path} reached the server: {text}"
        );
        assert!(
            text.contains("on auth.openai.com isn't one Codex uses"),
            "{text}"
        );
    }
}

/// **An AI login's grant is checked** (#1966): the host it's swapped on
/// alone is one of its hosts, with routes in Ponto's words, whose sign-in
/// it is said, and its revocation endpoint a path of its own.
#[test]
fn an_ai_logins_grant_is_checked() {
    let checked = |change: &dyn Fn(&mut Entry)| {
        let mut g = grant(8123);
        let mut e = codex_entry(unix_now() + 3600);
        change(&mut e);
        g.entries.push(e);
        check_grant(&g)
    };
    checked(&|_| {}).unwrap();
    for (change, why) in [
        (
            Box::new(|e: &mut Entry| e.swap_only.as_mut().unwrap().host = "api.test".into())
                as Box<dyn Fn(&mut Entry)>,
            "isn't one of its hosts",
        ),
        (
            Box::new(|e: &mut Entry| e.swap_only.as_mut().unwrap().routes.clear()),
            "swapped on no route",
        ),
        (
            Box::new(|e: &mut Entry| {
                e.swap_only.as_mut().unwrap().routes = vec!["/no-method".into()]
            }),
            "",
        ),
        (
            Box::new(|e: &mut Entry| e.swap_only.as_mut().unwrap().who = "Co\ndex".into()),
            "letters, digits and spaces",
        ),
        (
            Box::new(|e: &mut Entry| {
                e.token_endpoint.as_mut().unwrap().revoke = Some("/oauth/token".into())
            }),
            "a path of its own",
        ),
        (
            Box::new(|e: &mut Entry| {
                e.token_endpoint.as_mut().unwrap().revoke = Some("oauth/revoke".into())
            }),
            "a path of its own",
        ),
    ] {
        let e = checked(&*change).unwrap_err().to_string();
        assert!(e.contains(why), "{e}");
    }
}
