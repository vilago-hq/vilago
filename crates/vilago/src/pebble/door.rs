//! **The one way in** (#1023, `docs/designs/2026-10-18-pebble-ring-lld.md`
//! §1-4, ADR 0012): `POST /pebble/<token>`, and nothing else. A person's
//! Pebble ring app posts each recording here, through their secret link; the
//! door checks the token before it reads a byte of the body, keeps to the
//! limits, reads the app's form, and hands what it heard to the serve loop,
//! which owns the accounts and the registry ([`Knock`]).
//!
//! **Off unless an install turns it on** (`VILAGO_PEBBLE_URL`, https only).
//! TLS ends at Tailscale Funnel on the same host; this listens on the
//! host's loopback, or the container's own address.
//!
//! **Nothing of the words or the link is logged**: a line names the person,
//! the outcome and byte counts (`a_line_never_logs_what_was_said`).

use anyhow::{Context as _, Result};
use bytes::Bytes;
use http_body_util::{BodyExt as _, Full, Limited};
use hyper::header::{CONTENT_LENGTH, CONTENT_TYPE};
use hyper::{Request, Response, StatusCode};
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot, Semaphore};
use vilago_core::{AgentId, HumanId};

use super::form::{self, Bad};
use super::link;

/// The port, inside the container and on the host's loopback.
pub(crate) const PORT: u16 = 8790;
/// A five-minute recording is under 5 MiB; this is the most a body may be.
pub(crate) const BODY_MAX: usize = 8 * 1024 * 1024;
/// The most a request's line and headers may be.
const HEAD_MAX: usize = 16 * 1024;
const HEAD_WITHIN: Duration = if cfg!(test) {
    Duration::from_secs(2)
} else {
    Duration::from_secs(10)
};
const BODY_WITHIN: Duration = if cfg!(test) {
    Duration::from_secs(2)
} else {
    Duration::from_secs(60)
};
/// How long the door waits for the loop to keep a note before it says 503.
const KEPT_WITHIN: Duration = Duration::from_secs(10);
/// Bodies read at once, each through a link that checked out; past this,
/// 503 before the body is read.
const CONNECTIONS: usize = 4;
/// **Connections waiting for their headers** (deploy's security review of
/// #1108, M3): many, and apart from the bodies, so a flood of connections
/// that send nothing, or nothing with a link, does not hold a note's slot.
/// Past this, 503 without reading anything.
const HEADS: usize = 64;
/// Notes per person: a person talking to their ring, not a script.
const PER_MINUTE: usize = 6;
const PER_HOUR: usize = 60;
/// Audio-only notes held at once: one being heard, two waiting.
const HEARING: usize = 3;

/// Where the door is reached and where it listens.
pub(crate) struct Door {
    /// The public https base, e.g. `https://base.tailnet-name.ts.net`: a link
    /// is `<url>/pebble/<token>`.
    pub(crate) url: String,
    pub(crate) listen: SocketAddr,
}

/// **The door, from the environment** (LLD §1): `None` while
/// `VILAGO_PEBBLE_URL` is unset or empty; an error when it is not https, or
/// `VILAGO_PEBBLE_LISTEN` is not an address. An environment variable, not
/// `config.toml`, whose `deny_unknown_fields` would stop an older build
/// rolled back to.
pub(crate) fn from_env() -> Result<Option<Door>> {
    let url = std::env::var("VILAGO_PEBBLE_URL").unwrap_or_default();
    if url.trim().is_empty() {
        return Ok(None);
    }
    let url = origin(&url)?;
    let listen = match std::env::var("VILAGO_PEBBLE_LISTEN") {
        Ok(a) => a
            .trim()
            .parse()
            .with_context(|| format!("VILAGO_PEBBLE_LISTEN is not an address: {a:?}"))?,
        Err(_) if std::env::var("VILAGO_IN_CONTAINER").as_deref() == Ok("1") => {
            SocketAddr::from(([0, 0, 0, 0], PORT))
        }
        Err(_) => SocketAddr::from(([127, 0, 0, 1], PORT)),
    };
    Ok(Some(Door { url, listen }))
}

/// **The door's public address as an https origin** (the final review's
/// M12): scheme and host, a port if any, and nothing else -- a path, a
/// query or a space would make every link broken.
pub(crate) fn origin(url: &str) -> Result<String> {
    let url = url.trim().trim_end_matches('/');
    let host = url.strip_prefix("https://").unwrap_or("");
    anyhow::ensure!(
        !host.is_empty()
            && !host
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || "/?#@".contains(c)),
        "VILAGO_PEBBLE_URL must be the door's public https address, like \
         https://host.tailnet.ts.net, not {url:?}"
    );
    Ok(url.to_string())
}

/// **A count said at most once an hour** (the final review's M8): one line
/// per refused request would let anybody fill the log.
pub(crate) struct Hourly(Mutex<(u64, u64)>);

impl Hourly {
    pub(crate) const fn new() -> Self {
        Hourly(Mutex::new((0, 0)))
    }

    /// Count one in `hour`; the last hour's count, once, when it has turned.
    pub(crate) fn count(&self, hour: u64) -> Option<u64> {
        let mut c = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let said = (c.0 != hour && c.1 > 0).then_some(c.1);
        if c.0 != hour {
            *c = (hour, 0);
        }
        c.1 += 1;
        said
    }
}

/// **Where the door says it is open**: written once it listens, removed at
/// a boot that opens none, so Setup offers a link only on an install whose
/// door is really there.
const OPEN_FILE: &str = "pebble-door.json";

/// The door is open at `url`.
pub(crate) fn open_at(home: &std::path::Path, url: &str) -> Result<()> {
    let body = serde_json::json!({ "url": url }).to_string();
    vilago_core::atomic::replace(&home.join(OPEN_FILE), body.as_bytes(), Some(0o600))
}

/// The door is not open.
pub(crate) fn close(home: &std::path::Path) {
    let _ = std::fs::remove_file(home.join(OPEN_FILE));
}

/// **The public base a link is made on**, while the door is open.
pub(crate) fn opened(home: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(home.join(OPEN_FILE)).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    v["url"].as_str().map(str::to_string)
}

/// **What the door heard, for the serve loop to carry out.**
pub(crate) enum Knock {
    /// A note's words: `kept` says when it is echoed and kept, or why not.
    Note {
        person: HumanId,
        agent: Option<AgentId>,
        words: String,
        kept: oneshot::Sender<Result<()>>,
    },
    /// The app's "Send test event".
    Test {
        person: HumanId,
        agent: Option<AgentId>,
    },
    /// A recording with no words that could be made out.
    Unheard {
        person: HumanId,
        agent: Option<AgentId>,
    },
    /// A recording past `vilago_voice::MAX_SECS`, not heard.
    TooLong {
        person: HumanId,
        agent: Option<AgentId>,
    },
}

struct Shared {
    home: PathBuf,
    knocks: mpsc::Sender<Knock>,
    rates: Mutex<HashMap<HumanId, VecDeque<Instant>>>,
    hearing: Arc<Semaphore>,
    bodies: Arc<Semaphore>,
}

impl Shared {
    /// **Within the person's rate**, counting this one if so.
    fn within_rate(&self, person: &HumanId) -> bool {
        let now = Instant::now();
        let mut rates = self.rates.lock().unwrap_or_else(|p| p.into_inner());
        let times = rates.entry(person.clone()).or_default();
        while times
            .front()
            .is_some_and(|t| now.duration_since(*t) > Duration::from_secs(3600))
        {
            times.pop_front();
        }
        let last_minute = times
            .iter()
            .filter(|t| now.duration_since(**t) <= Duration::from_secs(60))
            .count();
        if last_minute >= PER_MINUTE || times.len() >= PER_HOUR {
            return false;
        }
        times.push_back(now);
        true
    }
}

/// **Listen until the process ends.** `bound` is told the address once it
/// is listening (a test's port 0).
pub(crate) async fn listen(
    door: Door,
    home: PathBuf,
    knocks: mpsc::Sender<Knock>,
    bound: Option<oneshot::Sender<SocketAddr>>,
) -> Result<()> {
    // **Not offered until it listens** (the final review's M5): an earlier
    // boot's door file goes first, so a bind that fails leaves none.
    close(&home);
    let listener = tokio::net::TcpListener::bind(door.listen)
        .await
        .with_context(|| format!("the Pebble door could not listen on {}", door.listen))?;
    let at = listener.local_addr()?;
    println!("vilago: the Pebble door listens on {at}");
    if let Err(e) = open_at(&home, &door.url) {
        eprintln!("vilago: the Pebble door listens, and could not say so for Setup: {e:#}");
    }
    if let Some(b) = bound {
        let _ = b.send(at);
    }
    let shared = Arc::new(Shared {
        home,
        knocks,
        rates: Mutex::new(HashMap::new()),
        hearing: Arc::new(Semaphore::new(HEARING)),
        bodies: Arc::new(Semaphore::new(CONNECTIONS)),
    });
    let slots = Arc::new(Semaphore::new(HEADS));
    loop {
        let mut stream = match listener.accept().await {
            Ok((s, _)) => s,
            Err(e) => {
                eprintln!("vilago: the Pebble door could not accept a connection: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let Ok(slot) = slots.clone().try_acquire_owned() else {
            tokio::spawn(async move {
                use tokio::io::AsyncWriteExt as _;
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 503 Service Unavailable\r\ncontent-type: text/plain\r\n\
                          content-length: 15\r\nconnection: close\r\n\r\nbusy, try again",
                    )
                    .await;
            });
            continue;
        };
        let shared = shared.clone();
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(move |req| {
                let shared = shared.clone();
                async move { Ok::<_, std::convert::Infallible>(handle(&shared, req).await) }
            });
            let conn = hyper::server::conn::http1::Builder::new()
                .timer(hyper_util::rt::TokioTimer::new())
                .keep_alive(false)
                .max_buf_size(HEAD_MAX)
                .header_read_timeout(HEAD_WITHIN)
                .serve_connection(hyper_util::rt::TokioIo::new(stream), svc);
            let _ = tokio::time::timeout(HEAD_WITHIN + BODY_WITHIN + KEPT_WITHIN, conn).await;
            drop(slot);
        });
    }
}

type Reply = Response<Full<Bytes>>;

fn reply(code: StatusCode, text: &'static str) -> Reply {
    Response::builder()
        .status(code)
        .header(CONTENT_TYPE, "text/plain; charset=utf-8")
        .header("connection", "close")
        .body(Full::new(Bytes::from_static(text.as_bytes())))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::from_static(b"error"))))
}

/// **Refused links, counted and said at most once an hour**: one line per
/// probe would let anybody fill the log.
fn refused() {
    static REFUSED: Hourly = Hourly::new();
    if let Some(n) = REFUSED.count(vilago_core::now() / 3600) {
        println!("vilago: {n} requests to the Pebble door were refused in an hour");
    }
}

fn header<'a>(h: &'a hyper::HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok()).map(str::trim)
}

/// **One request, answered** (LLD §4 steps 1-9).
async fn handle(shared: &Shared, req: Request<hyper::body::Incoming>) -> Reply {
    let Some(token) = req.uri().path().strip_prefix("/pebble/") else {
        return reply(StatusCode::NOT_FOUND, "not found");
    };
    if req.method() != hyper::Method::POST {
        return reply(StatusCode::NOT_FOUND, "not found");
    }
    // **The token before the body**: a wrong one costs a hash, never a read.
    let Some((person, link)) = link::resolve(&shared.home, token) else {
        refused();
        return reply(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    if !shared.within_rate(&person) {
        static OVER: Hourly = Hourly::new();
        if let Some(n) = OVER.count(vilago_core::now() / 3600) {
            println!("vilago: {n} ring notes were over a person's rate in an hour");
        }
        return reply(
            StatusCode::TOO_MANY_REQUESTS,
            "too many notes, wait a minute",
        );
    }
    let Some(boundary) = header(req.headers(), CONTENT_TYPE.as_str()).and_then(form::boundary)
    else {
        return reply(StatusCode::UNSUPPORTED_MEDIA_TYPE, "not multipart");
    };
    if header(req.headers(), CONTENT_LENGTH.as_str())
        .and_then(|v| v.parse::<u64>().ok())
        .is_some_and(|n| n > BODY_MAX as u64)
    {
        return reply(StatusCode::PAYLOAD_TOO_LARGE, "too large");
    }
    // **A body's slot, taken only now** that the link has checked out.
    let Ok(_body) = shared.bodies.clone().try_acquire_owned() else {
        return reply(StatusCode::SERVICE_UNAVAILABLE, "busy, try again");
    };
    let headers = req.headers().clone();
    let body = match tokio::time::timeout(
        BODY_WITHIN,
        Limited::new(req.into_body(), BODY_MAX).collect(),
    )
    .await
    {
        Err(_) => return reply(StatusCode::REQUEST_TIMEOUT, "too slow"),
        Ok(Err(_)) => return reply(StatusCode::PAYLOAD_TOO_LARGE, "too large"),
        Ok(Ok(c)) => c.to_bytes(),
    };
    let form = match form::parse(&body, &boundary) {
        Ok(f) => f,
        Err(Bad::TooLong) => return reply(StatusCode::PAYLOAD_TOO_LARGE, "too large"),
        Err(Bad::Malformed) => return reply(StatusCode::BAD_REQUEST, "no words"),
    };
    let agent = link.agent.clone().map(AgentId);
    if form.test || header(&headers, "x-index-test") == Some("true") {
        println!("vilago: a ring test for {}", person.0);
        let _ = shared.knocks.send(Knock::Test { person, agent }).await;
        return reply(StatusCode::OK, "ok");
    }
    let words = form
        .transcription
        .as_deref()
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(str::to_string);
    // **A recording waits for room before it is counted as seen** (the
    // final review's I3): a 503 must leave the app's retry a new delivery.
    let permit = match (&words, &form.audio) {
        (None, Some(_)) => match shared.hearing.clone().try_acquire_owned() {
            Ok(p) => Some(p),
            Err(_) => return reply(StatusCode::SERVICE_UNAVAILABLE, "busy, try again"),
        },
        _ => None,
    };
    // **Seen once** (LLD §4 step 7): the app can send a recording again
    // after it restarts. With nothing that names the delivery -- no id, no
    // file, no time -- the same words are a second note, not a resend.
    let key = header(&headers, "x-index-delivery")
        .map(|d| format!("d:{d}"))
        .or_else(|| form.audio.as_ref().map(|a| format!("a:{}", a.name)))
        .or_else(|| {
            let at = form.recorded_at?;
            let words = link::hash(form.transcription.as_deref().unwrap_or(""));
            Some(format!("t:{at}:{}", &words[..16]))
        });
    if let Some(key) = &key {
        match link::seen(&shared.home, &person, key, vilago_core::now()) {
            Ok(true) => {}
            Ok(false) => return reply(StatusCode::OK, "ok"),
            // A duplicate is better than a loss: the app never sends again.
            Err(e) => eprintln!(
                "vilago: a ring note for {} could not be checked as new: {e:#}",
                person.0
            ),
        }
    }
    // A note not kept is not seen: its retry must be heard.
    let unsee = || {
        if let Some(key) = &key {
            if let Err(e) = link::unsee(&shared.home, &person, key) {
                eprintln!(
                    "vilago: a ring note for {} not kept stays seen: {e:#}",
                    person.0
                );
            }
        }
    };
    if let Some(words) = words {
        let size = words.len();
        let (kept, said) = oneshot::channel();
        let knock = Knock::Note {
            person: person.clone(),
            agent,
            words,
            kept,
        };
        if shared.knocks.send(knock).await.is_err() {
            unsee();
            return reply(StatusCode::SERVICE_UNAVAILABLE, "busy, try again");
        }
        return match tokio::time::timeout(KEPT_WITHIN, said).await {
            Ok(Ok(Ok(()))) => reply(StatusCode::OK, "ok"),
            // Not answered in time: the loop may still keep it, so it stays
            // seen rather than risk the retry making a second.
            Err(_) => {
                eprintln!(
                    "vilago: a ring note for {} ({size} bytes) was not kept in time",
                    person.0
                );
                reply(StatusCode::SERVICE_UNAVAILABLE, "busy, try again")
            }
            _ => {
                unsee();
                eprintln!(
                    "vilago: a ring note for {} ({size} bytes) was not kept",
                    person.0
                );
                reply(StatusCode::SERVICE_UNAVAILABLE, "busy, try again")
            }
        };
    }
    if let (Some(audio), Some(permit)) = (form.audio, permit) {
        // **Audio only, the app's default** (LLD §4 step 8): answered now,
        // heard in memory, and dropped. A long clip could outrun the app's
        // two minutes.
        let (home, knocks) = (shared.home.clone(), shared.knocks.clone());
        tokio::spawn(async move {
            static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
            let size = audio.bytes.len();
            let heard = {
                let _one = ONE.lock().await;
                crate::media::hear_bytes(&home, audio.bytes).await
            };
            drop(permit);
            match heard.map(|w| w.trim().to_string()) {
                Ok(words) if !words.is_empty() => {
                    let (kept, said) = oneshot::channel();
                    let knock = Knock::Note {
                        person,
                        agent,
                        words,
                        kept,
                    };
                    if knocks.send(knock).await.is_ok() {
                        let _ = said.await;
                    }
                }
                Err(e) if e.downcast_ref::<vilago_voice::TooLong>().is_some() => {
                    println!(
                        "vilago: a ring recording for {} ({size} bytes) was too long",
                        person.0
                    );
                    let _ = knocks.send(Knock::TooLong { person, agent }).await;
                }
                other => {
                    if let Err(e) = other {
                        eprintln!(
                            "vilago: a ring recording for {} ({size} bytes) could not be heard: {e:#}",
                            person.0
                        );
                    }
                    let _ = knocks.send(Knock::Unheard { person, agent }).await;
                }
            }
        });
        return reply(StatusCode::ACCEPTED, "accepted");
    }
    reply(StatusCode::BAD_REQUEST, "no words")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    /// A door on a free port, and what it knocks with: notes are kept at
    /// once, and every knock is written down.
    async fn open(home: &Path) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
        open_with(home, 0).await
    }

    /// The same, with the first `fails` notes not kept.
    async fn open_with(home: &Path, fails: usize) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
        let (tx, mut rx) = mpsc::channel(16);
        let (b_tx, b_rx) = oneshot::channel();
        let door = Door {
            url: "https://door.example".into(),
            listen: "127.0.0.1:0".parse().unwrap(),
        };
        tokio::spawn(listen(door, home.to_path_buf(), tx, Some(b_tx)));
        let heard: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let h = heard.clone();
        tokio::spawn(async move {
            while let Some(k) = rx.recv().await {
                let line = match k {
                    Knock::Note { words, kept, .. } => {
                        let n = h
                            .lock()
                            .unwrap()
                            .iter()
                            .filter(|l| l.starts_with("note:"))
                            .count();
                        let _ = kept.send(if n < fails {
                            Err(anyhow::anyhow!("not kept"))
                        } else {
                            Ok(())
                        });
                        format!("note:{words}")
                    }
                    Knock::TooLong { .. } => "too long".to_string(),
                    Knock::Test { .. } => "test".to_string(),
                    Knock::Unheard { .. } => "unheard".to_string(),
                };
                h.lock().unwrap().push(line);
            }
        });
        (b_rx.await.unwrap(), heard)
    }

    fn form(parts: &[(&str, &[u8])]) -> Vec<u8> {
        let mut v = Vec::new();
        for (name, body) in parts {
            v.extend_from_slice(
                format!("--B\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n")
                    .as_bytes(),
            );
            v.extend_from_slice(body);
            v.extend_from_slice(b"\r\n");
        }
        v.extend_from_slice(b"--B--\r\n");
        v
    }

    async fn post(
        at: SocketAddr,
        path: &str,
        headers: &[(&str, &str)],
        body: Vec<u8>,
    ) -> (u16, String) {
        let mut r = reqwest::Client::new()
            .post(format!("http://{at}{path}"))
            .header("content-type", "multipart/form-data; boundary=B")
            .body(body);
        for (k, v) in headers {
            r = r.header(*k, *v);
        }
        let res = r.send().await.unwrap();
        (res.status().as_u16(), res.text().await.unwrap())
    }

    fn yukis_link(home: &Path) -> String {
        link::make(home, &HumanId("yuki".into()), None, vilago_core::now())
            .unwrap()
            .0
    }

    /// **One route; any failure of the token the same 401** (LLD §2, §4).
    #[tokio::test]
    async fn the_one_route_and_one_refusal() {
        let home = vilago_core::test_support::scratch("pebble-door-route");
        let t = yukis_link(&home);
        let (at, heard) = open(&home).await;
        let get = reqwest::get(format!("http://{at}/pebble/{t}"))
            .await
            .unwrap();
        assert_eq!(get.status().as_u16(), 404);
        let note = form(&[("transcription", b"hi")]);
        assert_eq!(
            post(at, "/other", &[], note.clone()).await,
            (404, "not found".into())
        );
        let wrong = post(
            at,
            &format!("/pebble/{}", "0".repeat(64)),
            &[],
            note.clone(),
        )
        .await;
        assert_eq!(wrong, (401, "unauthorized".into()));
        link::remove(&home, &HumanId("yuki".into())).unwrap();
        assert_eq!(
            post(at, &format!("/pebble/{t}"), &[], note).await,
            wrong,
            "a link ended"
        );
        assert!(heard.lock().unwrap().is_empty());
    }

    /// **The app's test, a note, the note again** (LLD §4 steps 6, 7, 9).
    #[tokio::test]
    async fn a_test_a_note_and_its_resend() {
        let home = vilago_core::test_support::scratch("pebble-door-note");
        let t = yukis_link(&home);
        let (at, heard) = open(&home).await;
        let path = format!("/pebble/{t}");
        let test = form(&[
            ("transcription", b"Index webhook test event"),
            ("test", b"true"),
            ("recordedAt", b"1760786400000"),
            ("client", b"ring"),
        ]);
        assert_eq!(
            post(at, &path, &[("x-index-test", "true")], test).await,
            (200, "ok".into())
        );
        let note = form(&[("transcription", b"  call me  "), ("client", b"ring")]);
        let d = [("x-index-delivery", "d1")];
        assert_eq!(post(at, &path, &d, note.clone()).await, (200, "ok".into()));
        assert_eq!(
            post(at, &path, &d, note).await,
            (200, "ok".into()),
            "the resend"
        );
        assert_eq!(*heard.lock().unwrap(), vec!["test", "note:call me"]);
    }

    /// **What isn't a note is refused by name** (LLD §4 steps 4, 8).
    #[tokio::test]
    async fn what_isnt_a_note_is_refused() {
        let home = vilago_core::test_support::scratch("pebble-door-refused");
        let t = yukis_link(&home);
        let (at, heard) = open(&home).await;
        let path = format!("/pebble/{t}");
        let words = form(&[("client", b"ring")]);
        assert_eq!(post(at, &path, &[], words).await, (400, "no words".into()));
        let json = reqwest::Client::new()
            .post(format!("http://{at}{path}"))
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(json.status().as_u16(), 415);
        let long = form(&[("transcription", &vec![b'a'; form::WORDS_MAX + 1])]);
        assert_eq!(post(at, &path, &[], long).await.0, 413);
        assert!(heard.lock().unwrap().is_empty());
    }

    /// **A wrong link is refused at once, its body never awaited** (deploy's
    /// security review of #1108, M4): 8 MiB declared and none sent.
    #[tokio::test]
    async fn a_wrong_link_is_refused_without_waiting_for_its_body() {
        let home = vilago_core::test_support::scratch("pebble-door-wrong-fast");
        yukis_link(&home);
        let (at, _) = open(&home).await;
        let mut s = tokio::net::TcpStream::connect(at).await.unwrap();
        s.write_all(
            format!(
                "POST /pebble/{} HTTP/1.1\r\nhost: x\r\ncontent-type: multipart/form-data; \
                 boundary=B\r\ncontent-length: {}\r\n\r\n",
                "0".repeat(64),
                BODY_MAX
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let mut got = vec![0u8; 256];
        let n = tokio::time::timeout(Duration::from_secs(1), s.read(&mut got))
            .await
            .expect("answered at once")
            .unwrap();
        assert!(
            String::from_utf8_lossy(&got[..n]).starts_with("HTTP/1.1 401"),
            "{:?}",
            String::from_utf8_lossy(&got[..n])
        );
    }

    /// **A recording with no words is answered at once and heard after**
    /// (LLD §4 step 8): 202, then the loop is told -- here, that nothing
    /// could be made out of bytes that are not audio.
    #[tokio::test]
    async fn a_recording_alone_is_accepted_then_heard() {
        let home = vilago_core::test_support::scratch("pebble-door-audio");
        let t = yukis_link(&home);
        let (at, heard) = open(&home).await;
        let mut body =
            b"--B\r\nContent-Disposition: form-data; name=\"audio\"; filename=\"r1.m4a\"\r\n\
            Content-Type: audio/mp4\r\n\r\nnot really audio\r\n"
                .to_vec();
        body.extend_from_slice(b"--B--\r\n");
        let r = post(at, &format!("/pebble/{t}"), &[], body).await;
        assert_eq!(r, (202, "accepted".into()));
        for _ in 0..50 {
            if !heard.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(*heard.lock().unwrap(), vec!["unheard"]);
    }

    /// **Too large is refused before it is read** (LLD §4 step 4).
    #[tokio::test]
    async fn too_large_is_refused_by_its_declared_length() {
        let home = vilago_core::test_support::scratch("pebble-door-large");
        let t = yukis_link(&home);
        let (at, _) = open(&home).await;
        let mut s = tokio::net::TcpStream::connect(at).await.unwrap();
        s.write_all(
            format!(
                "POST /pebble/{t} HTTP/1.1\r\nhost: x\r\ncontent-type: multipart/form-data; \
                 boundary=B\r\ncontent-length: {}\r\n\r\n",
                BODY_MAX + 1
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let mut got = vec![0u8; 256];
        let n = tokio::time::timeout(Duration::from_secs(5), s.read(&mut got))
            .await
            .expect("answered without the body")
            .unwrap();
        assert!(
            String::from_utf8_lossy(&got[..n]).starts_with("HTTP/1.1 413"),
            "{:?}",
            String::from_utf8_lossy(&got[..n])
        );
    }

    /// **A person talking, not a script** (LLD §4 step 3).
    #[tokio::test]
    async fn the_seventh_note_in_a_minute_waits() {
        let home = vilago_core::test_support::scratch("pebble-door-rate");
        let t = yukis_link(&home);
        let (at, _) = open(&home).await;
        let path = format!("/pebble/{t}");
        for n in 0..PER_MINUTE {
            let d = format!("d{n}");
            let r = post(
                at,
                &path,
                &[("x-index-delivery", &d)],
                form(&[("transcription", b"hi")]),
            )
            .await;
            assert_eq!(r.0, 200, "note {n}");
        }
        let r = post(
            at,
            &path,
            &[("x-index-delivery", "d9")],
            form(&[("transcription", b"hi")]),
        )
        .await;
        assert_eq!(r, (429, "too many notes, wait a minute".into()));
    }

    /// **A body that never finishes is cut off, and its slot comes back**
    /// (Review Focus 1); **a fifth connection at once is turned away**.
    #[tokio::test]
    async fn a_slow_body_is_cut_off_and_four_is_the_most_at_once() {
        let home = vilago_core::test_support::scratch("pebble-door-slow");
        let t = yukis_link(&home);
        let (at, _) = open(&home).await;
        let mut slow = tokio::net::TcpStream::connect(at).await.unwrap();
        slow.write_all(
            format!(
                "POST /pebble/{t} HTTP/1.1\r\nhost: x\r\ncontent-type: multipart/form-data; \
                 boundary=B\r\ncontent-length: 1024\r\n\r\n{}",
                "a".repeat(512)
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let mut got = vec![0u8; 256];
        let n = tokio::time::timeout(BODY_WITHIN + Duration::from_secs(3), slow.read(&mut got))
            .await
            .expect("cut off")
            .unwrap();
        let said = String::from_utf8_lossy(&got[..n]);
        assert!(n == 0 || said.starts_with("HTTP/1.1 408"), "{said:?}");
        // **Idle connections don't hold a note's slot** (deploy's security
        // review of #1108, M3): a flood of connections that send nothing,
        // or nothing with a link, waits for its headers among many; a note
        // still gets in.
        let mut idle = Vec::new();
        for _ in 0..CONNECTIONS + 2 {
            idle.push(tokio::net::TcpStream::connect(at).await.unwrap());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        let ok = post(
            at,
            &format!("/pebble/{t}"),
            &[],
            form(&[("transcription", b"hi")]),
        )
        .await;
        assert_eq!(ok.0, 200, "a note got in past idle connections");
        drop(idle);
        // **Four bodies at once is the most**: the fifth is told so. Mia's
        // link holds them, so Yuki's rate is not what turns him away.
        let mias = link::make(&home, &HumanId("mia".into()), None, vilago_core::now())
            .unwrap()
            .0;
        let mut slow = Vec::new();
        for _ in 0..CONNECTIONS {
            let mut c = tokio::net::TcpStream::connect(at).await.unwrap();
            c.write_all(
                format!(
                    "POST /pebble/{mias} HTTP/1.1\r\nhost: x\r\ncontent-type: multipart/form-data; \
                     boundary=B\r\ncontent-length: 1024\r\n\r\nab"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
            slow.push(c);
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let busy = post(
            at,
            &format!("/pebble/{t}"),
            &[("x-index-delivery", "late")],
            form(&[("transcription", b"hi")]),
        )
        .await;
        assert_eq!(busy, (503, "busy, try again".into()));
        drop(slow);
        tokio::time::sleep(BODY_WITHIN + Duration::from_millis(500)).await;
        let again = post(
            at,
            &format!("/pebble/{t}"),
            &[("x-index-delivery", "late")],
            form(&[("transcription", b"hi")]),
        )
        .await;
        assert_eq!(
            again.0, 200,
            "the slots came back, and the busy note wasn't marked seen"
        );
    }

    /// **A note not kept can be sent again** (the final review's I3): its
    /// delivery is not marked seen when the loop could not keep it, so the
    /// retry the 503 asks for is a note, not a silent "ok".
    #[tokio::test]
    async fn a_note_not_kept_can_be_sent_again() {
        let home = vilago_core::test_support::scratch("pebble-door-retry");
        let t = yukis_link(&home);
        let (at, heard) = open_with(&home, 1).await;
        let path = format!("/pebble/{t}");
        let d = [("x-index-delivery", "d1")];
        let note = form(&[("transcription", b"call me")]);
        assert_eq!(
            post(at, &path, &d, note.clone()).await,
            (503, "busy, try again".into())
        );
        assert_eq!(post(at, &path, &d, note).await, (200, "ok".into()));
        assert_eq!(*heard.lock().unwrap(), vec!["note:call me", "note:call me"]);
    }

    /// **Without a time, the same words are two notes** (the final review's
    /// M10): "yes" said twice is not a resend.
    #[tokio::test]
    async fn without_a_time_the_same_words_are_two_notes() {
        let home = vilago_core::test_support::scratch("pebble-door-twice");
        let t = yukis_link(&home);
        let (at, heard) = open(&home).await;
        let path = format!("/pebble/{t}");
        for _ in 0..2 {
            assert_eq!(
                post(at, &path, &[], form(&[("transcription", b"yes")]))
                    .await
                    .0,
                200
            );
        }
        assert_eq!(*heard.lock().unwrap(), vec!["note:yes", "note:yes"]);
    }

    /// **A recording is never written anywhere** (LLD §7): heard in memory,
    /// and no file under the home holds its bytes.
    #[tokio::test]
    async fn a_recordings_bytes_are_never_written() {
        let home = vilago_core::test_support::scratch("pebble-door-nowrite");
        let t = yukis_link(&home);
        let (at, heard) = open(&home).await;
        let marker = b"PEBBLE-AUDIO-MARKER-7f3a9c";
        let mut body =
            b"--B\r\nContent-Disposition: form-data; name=\"audio\"; filename=\"r2.m4a\"\r\n\r\n"
                .to_vec();
        body.extend_from_slice(marker);
        body.extend_from_slice(b"\r\n--B--\r\n");
        assert_eq!(post(at, &format!("/pebble/{t}"), &[], body).await.0, 202);
        for _ in 0..50 {
            if !heard.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        fn holds(dir: &Path, marker: &[u8]) -> Option<std::path::PathBuf> {
            for e in std::fs::read_dir(dir).ok()?.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if let Some(f) = holds(&p, marker) {
                        return Some(f);
                    }
                } else if std::fs::read(&p)
                    .is_ok_and(|b| b.windows(marker.len()).any(|w| w == marker))
                {
                    return Some(p);
                }
            }
            None
        }
        assert_eq!(holds(&home, marker), None);
    }

    /// **A door that can't listen says it is shut** (the final review's
    /// M5): a door file from an earlier boot goes, so Setup offers no link.
    #[tokio::test]
    async fn a_door_that_cannot_listen_is_not_offered() {
        let home = vilago_core::test_support::scratch("pebble-door-taken");
        open_at(&home, "https://old.example").unwrap();
        let taken = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let door = Door {
            url: "https://door.example".into(),
            listen: taken.local_addr().unwrap(),
        };
        let (tx, _rx) = mpsc::channel(1);
        assert!(listen(door, home.clone(), tx, None).await.is_err());
        assert_eq!(opened(&home), None);
    }

    /// **The door's address is an https origin, and nothing else** (the
    /// final review's M12): a path or a query would make broken links.
    #[test]
    fn the_url_must_be_an_https_origin() {
        assert_eq!(
            origin(" https://base.tailnet-name.ts.net/ ").unwrap(),
            "https://base.tailnet-name.ts.net"
        );
        assert_eq!(
            origin("https://h.example:8443").unwrap(),
            "https://h.example:8443"
        );
        for bad in [
            "http://h",
            "https://",
            "https://h/p",
            "https://h?x",
            "https://h x",
            "https://h#f",
            "https://u@h",
        ] {
            assert!(origin(bad).is_err(), "{bad}");
        }
    }

    /// **A count said once an hour** (the final review's M8): refusals and
    /// notes over the rate are counted, never a line each.
    #[test]
    fn an_hours_count_is_said_once() {
        let c = Hourly::new();
        assert_eq!(c.count(10), None);
        assert_eq!(c.count(10), None);
        assert_eq!(c.count(11), Some(2), "said when the hour turns");
        assert_eq!(c.count(11), None);
    }

    /// **No line names the words, the token or the path** (LLD §7): every
    /// `println!`/`eprintln!` here is read, and none of its arguments is
    /// one of them.
    #[test]
    fn a_line_never_logs_what_was_said() {
        let src = include_str!("door.rs");
        let src = &src[..src.find("#[cfg(test)]").unwrap()];
        for (at, _) in src.match_indices("println!(") {
            let call = &src[at..];
            let mut depth = 0;
            let end = call
                .char_indices()
                .find(|(_, c)| {
                    match c {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => {}
                    }
                    depth == 0 && *c == ')'
                })
                .map(|(i, _)| i)
                .unwrap();
            let call = &call[..end];
            for bad in [
                "words",
                "token",
                "path",
                "transcription",
                "body",
                "audio.bytes",
            ] {
                assert!(!call.contains(bad), "a log line holds {bad}: {call}");
            }
        }
    }
}
