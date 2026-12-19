//! The relay (#1110 LLD §4.4) against a fake Chrome: a thread that reads
//! NUL-separated calls from one pipe and answers on another, as Chrome does
//! on `--remote-debugging-pipe`.

use futures::{SinkExt as _, StreamExt as _};
use serde_json::{json, Value};
use std::io::{Read as _, Write as _};
use std::os::fd::{FromRawFd as _, OwnedFd};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest as _, Message};
use vilago_browser::cookies::Cookie;
use vilago_browser::filter::HARNESS_IDS;
use vilago_browser::relay::{self, Ended, Options, Relay};

fn pipe() -> (OwnedFd, OwnedFd) {
    let mut fds = [0; 2];
    assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
    unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) }
}

/// A fake Chrome: every call's method is recorded, and answered
/// `{"id":N,"result":{}}` unless `big` asks for a 5 MB answer. Returns the
/// relay's two ends, what it saw, and a writer for events.
struct Fake {
    seen: Arc<Mutex<Vec<String>>>,
    /// Every call as Chrome got it.
    raw: Arc<Mutex<Vec<String>>>,
    events: std::fs::File,
    /// **What the page answers the pay probe** (#2040): the value of its
    /// `Runtime.evaluate`.
    probe: Arc<Mutex<Value>>,
}

fn fake_chrome() -> (OwnedFd, OwnedFd, Fake) {
    let (to_chrome_rd, to_chrome_wr) = pipe();
    let (from_chrome_rd, from_chrome_wr) = pipe();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = Arc::clone(&seen);
    let raw = Arc::new(Mutex::new(Vec::new()));
    let r2 = Arc::clone(&raw);
    let mut out = std::fs::File::from(from_chrome_wr);
    let events = out.try_clone().unwrap();
    let probe = Arc::new(Mutex::new(json!({"error": "no page set"})));
    let probed = Arc::clone(&probe);
    std::thread::spawn(move || {
        let mut r = std::io::BufReader::new(std::fs::File::from(to_chrome_rd));
        loop {
            let mut msg = Vec::new();
            use std::io::BufRead as _;
            if r.read_until(0, &mut msg).unwrap_or(0) == 0 {
                return;
            }
            msg.pop();
            r2.lock()
                .unwrap()
                .push(String::from_utf8_lossy(&msg).into_owned());
            let v: Value = serde_json::from_slice(&msg).unwrap();
            let method = v["method"].as_str().unwrap_or("").to_string();
            s.lock().unwrap().push(method.clone());
            let result = match method.as_str() {
                "Page.captureScreenshot" => json!({"data": "A".repeat(5 << 20)}),
                "Storage.getCookies" => json!({"cookies": [
                    {"name": "sid", "value": FAKE_SECRET, "domain": "example.com", "path": "/"}
                ]}),
                "Target.getBrowserContexts" => json!({"browserContextIds": ["ctx-a", "ctx-b"]}),
                // A call the harness gives up on before it's answered.
                "Test.slow" => {
                    std::thread::sleep(Duration::from_millis(500));
                    json!({})
                }
                // Calls Chrome takes [`SLOWER`] to answer (#1835): the
                // harness's, and a client's page script.
                "Test.slower" => {
                    std::thread::sleep(SLOWER);
                    json!({})
                }
                "Runtime.evaluate"
                    if v["params"]["expression"]
                        .as_str()
                        .is_some_and(|e| e.contains("vilago-pay-probe")) =>
                {
                    json!({"result": {"type": "object", "value": probed.lock().unwrap().clone()}})
                }
                "Runtime.evaluate" if v["params"]["expression"] == "slower" => {
                    std::thread::sleep(SLOWER);
                    json!({})
                }
                _ => json!({}),
            };
            // A cookie named "echoed" is refused with its value in the
            // message, as a careless Chrome might word it.
            let answer = if method == "Storage.setCookies"
                && v["params"]["cookies"][0]["name"] == "echoed"
            {
                json!({"id": v["id"], "error": {"code": -32602, "message":
                    format!("Invalid cookie: {}", v["params"]["cookies"][0]["value"])}})
            } else {
                json!({"id": v["id"], "result": result})
            };
            let mut a = answer.to_string().into_bytes();
            a.push(0);
            if out.write_all(&a).is_err() {
                return;
            }
        }
    });
    (
        to_chrome_wr,
        from_chrome_rd,
        Fake {
            seen,
            raw,
            events,
            probe,
        },
    )
}

fn start(hold_wait: Duration) -> (Relay, Fake, mpsc::Receiver<Ended>) {
    start_with(Options {
        hold_wait,
        idle: LONG,
        backlog: 64 << 20,
        first_look_after: Duration::ZERO,
    })
}

fn start_with(opts: Options) -> (Relay, Fake, mpsc::Receiver<Ended>) {
    let (to, from, fake) = fake_chrome();
    let (tx, rx) = mpsc::channel();
    let relay = Relay::start(
        to,
        from,
        opts,
        Box::new(move |e| {
            let _ = tx.send(e);
        }),
    )
    .unwrap();
    (relay, fake, rx)
}

async fn client(
    r: &Relay,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let url = format!("ws://127.0.0.1:{}{}", r.port, r.path());
    within(tokio_tungstenite::connect_async(url))
        .await
        .unwrap()
        .0
}

async fn call(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    m: Value,
) -> Value {
    ws.send(Message::Text(m.to_string())).await.unwrap();
    loop {
        if let Message::Text(t) = within(ws.next()).await.unwrap().unwrap() {
            return serde_json::from_str(&t).unwrap();
        }
    }
}

/// A raw request's first response line.
fn raw(port: u16, head: &str) -> String {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(head.as_bytes()).unwrap();
    let mut b = Vec::new();
    let _ = s.read_to_end(&mut b);
    String::from_utf8_lossy(&b)
        .lines()
        .next()
        .unwrap_or("")
        .to_string()
}

/// **No wait here is unbounded**: a relay that never answers fails its test
/// within this, instead of holding the gate.
const WITHIN: Duration = Duration::from_secs(20);

/// A cookie value the fake Chrome holds, which no client may ever see.
const FAKE_SECRET: &str = "fake-session-value-0123";

/// `f`, failing the test if it hasn't finished within [`WITHIN`].
async fn within<F: std::future::Future>(f: F) -> F::Output {
    tokio::time::timeout(WITHIN, f)
        .await
        .expect("no answer within WITHIN")
}

const LONG: Duration = Duration::from_secs(60);

/// How long the fake Chrome takes over its slower calls (#1835): five times
/// [`QUICK_IDLE`].
const SLOWER: Duration = Duration::from_millis(1500);

/// An idle time short enough to wait for in a test (#1835).
const QUICK_IDLE: Duration = Duration::from_millis(300);

/// A relay whose Chrome ends after `idle` unused (#1835).
fn start_idle(idle: Duration) -> (Relay, Fake, mpsc::Receiver<Ended>) {
    start_with(Options {
        hold_wait: LONG,
        idle,
        backlog: 64 << 20,
        first_look_after: Duration::ZERO,
    })
}

#[tokio::test]
async fn a_call_goes_to_chrome_and_its_answer_comes_back() {
    let (r, fake, _) = start(LONG);
    let mut ws = client(&r).await;
    let a = call(&mut ws, json!({"id": 1, "method": "Browser.getVersion"})).await;
    assert_eq!(a, json!({"id": 1, "result": {}}));
    assert_eq!(*fake.seen.lock().unwrap(), ["Browser.getVersion"]);
}

#[tokio::test]
async fn a_cookie_read_never_reaches_chrome() {
    let (r, fake, _) = start(LONG);
    let mut ws = client(&r).await;
    let a = call(&mut ws, json!({"id": 2, "method": "Network.getAllCookies"})).await;
    assert_eq!(a["id"], 2);
    assert!(a["error"]["message"]
        .as_str()
        .unwrap()
        .contains("cookies stay with the harness"));
    call(&mut ws, json!({"id": 3, "method": "Browser.getVersion"})).await;
    assert_eq!(*fake.seen.lock().unwrap(), ["Browser.getVersion"]);
}

#[tokio::test]
async fn chromes_cookies_never_reach_the_client() {
    let (r, mut fake, _) = start(LONG);
    let mut ws = client(&r).await;
    call(&mut ws, json!({"id": 1, "method": "Network.enable"})).await;
    let mut e = json!({"method": "Network.responseReceivedExtraInfo",
        "params": {"headers": {"Set-Cookie": "sid=SECRET", "x": "y"}, "headersText": "Set-Cookie: sid=SECRET"}})
        .to_string().into_bytes();
    e.push(0);
    fake.events.write_all(&e).unwrap();
    let got = loop {
        if let Message::Text(t) = within(ws.next()).await.unwrap().unwrap() {
            break t;
        }
    };
    assert!(!got.contains("SECRET"), "{got}");
    assert!(got.contains("\"x\":\"y\""), "{got}");
}

#[test]
fn the_wrong_key_the_json_list_and_a_page_get_nothing() {
    let (r, _fake, _) = start(LONG);
    for path in ["/devtools/browser/0123", "/json/version", "/json/list", "/"] {
        let first = raw(
            r.port,
            &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
        );
        assert!(first.starts_with("HTTP/1.1 404"), "{path}: {first}");
    }
    // A page in a browser always sends Origin; agent-browser never does.
    let head = format!(
        "GET {} HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://evil.example\r\nUpgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
        r.path()
    );
    assert!(raw(r.port, &head).starts_with("HTTP/1.1 404"));
}

#[tokio::test]
async fn the_next_client_is_served_after_the_first_closes() {
    let (r, _fake, _) = start(LONG);
    let mut first = client(&r).await;
    let url = format!("ws://127.0.0.1:{}{}", r.port, r.path());
    assert!(
        within(tokio_tungstenite::connect_async(
            url.into_client_request().unwrap()
        ))
        .await
        .is_err(),
        "one client at a time"
    );
    call(&mut first, json!({"id": 1, "method": "Browser.getVersion"})).await;
    first.close(None).await.unwrap();
    drop(first);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut second = client(&r).await;
    assert_eq!(
        call(
            &mut second,
            json!({"id": 9, "method": "Browser.getVersion"})
        )
        .await["id"],
        9
    );
}

#[tokio::test]
async fn a_five_megabyte_answer_arrives_whole() {
    let (r, _fake, _) = start(LONG);
    let mut ws = client(&r).await;
    let a = call(
        &mut ws,
        json!({"id": 5, "method": "Page.captureScreenshot"}),
    )
    .await;
    assert_eq!(a["result"]["data"].as_str().unwrap().len(), 5 << 20);
}

#[test]
fn closing_the_hold_ends_the_relay() {
    let (r, _fake, ended) = start(LONG);
    let mut s = std::net::TcpStream::connect(("127.0.0.1", r.port)).unwrap();
    s.set_read_timeout(Some(WITHIN)).unwrap();
    write!(
        s,
        "GET /vilago/hold/{} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        r.hold
    )
    .unwrap();
    let mut line = [0u8; 15];
    s.read_exact(&mut line).unwrap();
    assert_eq!(&line, b"HTTP/1.1 200 OK");
    drop(s);
    assert_eq!(
        ended.recv_timeout(Duration::from_secs(5)).unwrap(),
        Ended::HoldClosed
    );
}

#[test]
fn no_hold_in_time_ends_the_relay() {
    let (_r, _fake, ended) = start(Duration::from_millis(300));
    assert_eq!(
        ended.recv_timeout(Duration::from_secs(5)).unwrap(),
        Ended::NoHold
    );
}

#[test]
fn chrome_closing_its_pipe_ends_the_relay() {
    let (to_rd_side, to_chrome_wr) = pipe();
    let (from_chrome_rd, from_chrome_wr) = pipe();
    let (tx, rx) = mpsc::channel();
    let _r = Relay::start(
        to_chrome_wr,
        from_chrome_rd,
        Options {
            hold_wait: LONG,
            idle: LONG,
            backlog: 64 << 20,
            first_look_after: Duration::ZERO,
        },
        Box::new(move |e| {
            let _ = tx.send(e);
        }),
    )
    .unwrap();
    drop(from_chrome_wr);
    drop(to_rd_side);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        Ended::ChromeClosed
    );
}

/// **An idle connection holds up no one** (the review of PR 1): any agent
/// can dial a relay's port and say nothing. The launcher's hold is still
/// answered at once, so no one can make a Chrome miss its hold.
#[test]
fn idle_connections_dont_hold_up_the_hold() {
    let (r, _fake, ended) = start(Duration::from_secs(3));
    let idle: Vec<_> = (0..4)
        .map(|_| std::net::TcpStream::connect(("127.0.0.1", r.port)).unwrap())
        .collect();
    std::thread::sleep(Duration::from_millis(100));
    let t = Instant::now();
    let mut s = std::net::TcpStream::connect(("127.0.0.1", r.port)).unwrap();
    s.set_read_timeout(Some(WITHIN)).unwrap();
    write!(
        s,
        "GET /vilago/hold/{} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        r.hold
    )
    .unwrap();
    let mut line = [0u8; 15];
    s.read_exact(&mut line).unwrap();
    assert_eq!(&line, b"HTTP/1.1 200 OK");
    assert!(
        t.elapsed() < Duration::from_secs(1),
        "the hold waited {:?} behind idle connections",
        t.elapsed()
    );
    assert!(ended.try_recv().is_err(), "the relay is still up");
    drop(idle);
}

/// **A client that stops reading is dropped, not queued for** (the review of
/// PR 1): Chrome's messages wait for it only up to the backlog, so one
/// agent's page can't fill the harness's memory. It can connect again.
#[tokio::test]
async fn a_client_that_stops_reading_is_dropped() {
    let (r, fake, _) = start_with(Options {
        hold_wait: LONG,
        idle: LONG,
        backlog: 1 << 20,
        first_look_after: Duration::ZERO,
    });
    let mut ws = client(&r).await;
    call(&mut ws, json!({"id": 1, "method": "Browser.getVersion"})).await;
    // 64 MB of events while the client reads none of them.
    let mut events = fake.events;
    let flood = std::thread::spawn(move || {
        let e = json!({"method": "Runtime.consoleAPICalled", "params": {"x": "a".repeat(1 << 20)}});
        let mut b = e.to_string().into_bytes();
        b.push(0);
        for _ in 0..64 {
            if events.write_all(&b).is_err() {
                return;
            }
        }
    });
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let mut got = 0;
    loop {
        match within(ws.next()).await {
            Some(Ok(Message::Text(_))) => got += 1,
            Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
            Some(Ok(_)) => {}
        }
    }
    assert!(
        got < 64,
        "all {got} events waited for a client that read none"
    );
    let _ = flood.join();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut again = client(&r).await;
    assert_eq!(
        call(&mut again, json!({"id": 2, "method": "Browser.getVersion"})).await["id"],
        2
    );
}

/// **Calls wait for Chrome only up to the backlog** (the review of PR 1): a
/// client that sends faster than Chrome reads is dropped.
#[tokio::test]
async fn a_client_sending_faster_than_chrome_reads_is_dropped() {
    let (to_rd, to_wr) = pipe();
    let (from_rd, from_wr) = pipe();
    let r = Relay::start(
        to_wr,
        from_rd,
        Options {
            hold_wait: LONG,
            idle: LONG,
            backlog: 1 << 20,
            first_look_after: Duration::ZERO,
        },
        Box::new(|_| {}),
    )
    .unwrap();
    let mut ws = client(&r).await;
    let big = json!({"id": 1, "method": "Runtime.evaluate", "params": {"expression": "a".repeat(1 << 20)}})
        .to_string();
    for _ in 0..64 {
        if ws.send(Message::Text(big.clone())).await.is_err() {
            break;
        }
    }
    within(async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {}
            }
        }
    })
    .await;
    // Chrome never read, and never closed its end.
    drop((to_rd, from_wr));
}

/// **Chrome gets each call as the filter read it** (deploy's review of PR
/// 1): a key given twice can't mean one thing to the filter and another to
/// Chrome.
#[tokio::test]
async fn chrome_gets_each_call_as_the_filter_read_it() {
    let (r, fake, _) = start(LONG);
    let mut ws = client(&r).await;
    ws.send(Message::Text(
        r#"{"id":1,"method":"Network.getAllCookies","method":"Browser.getVersion"}"#.into(),
    ))
    .await
    .unwrap();
    loop {
        if let Message::Text(_) = within(ws.next()).await.unwrap().unwrap() {
            break;
        }
    }
    let raw = fake.raw.lock().unwrap().clone();
    assert_eq!(raw.len(), 1, "{raw:?}");
    assert_eq!(raw[0].matches("\"method\"").count(), 1, "{}", raw[0]);
    assert!(raw[0].contains("Browser.getVersion"), "{}", raw[0]);
}

/// **One message from Chrome too big for agent-browser ends the relay**
/// (deploy's review of PR 1): agent-browser's WebSocket takes no more than
/// 64 MiB, and the harness holds no more of one message for it.
#[test]
fn a_message_from_chrome_too_big_for_agent_browser_ends_the_relay() {
    let (_r, fake, ended) = start(LONG);
    let mut events = fake.events;
    std::thread::spawn(move || {
        let chunk = vec![b'a'; 1 << 20];
        for _ in 0..65 {
            if events.write_all(&chunk).is_err() {
                return;
            }
        }
        let _ = events.write_all(&[0]);
    });
    assert!(
        ended.recv_timeout(Duration::from_secs(10)).is_ok(),
        "the relay held a 65 MiB message"
    );
}

/// **At the routing cap, the oldest connection makes room** (deploy's
/// review of #1131; the final review of PR 2a, I1): idle connections can't
/// take every descriptor the harness has, and turning the newest away would
/// let a refilling flood keep the launcher's hold out.
#[test]
fn the_oldest_routing_connection_makes_room_at_the_cap() {
    let (r, _fake, _ended) = start(LONG);
    let mut idle: Vec<_> = (0..vilago_browser::relay::ROUTING_MAX)
        .map(|_| std::net::TcpStream::connect(("127.0.0.1", r.port)).unwrap())
        .collect();
    std::thread::sleep(Duration::from_millis(300));
    let t = Instant::now();
    let _extra = std::net::TcpStream::connect(("127.0.0.1", r.port)).unwrap();
    let oldest = &mut idle[0];
    oldest.set_read_timeout(Some(WITHIN)).unwrap();
    let mut b = [0u8; 16];
    let n = oldest.read(&mut b).unwrap_or(0);
    assert_eq!(
        n,
        0,
        "answered, not closed: {:?}",
        String::from_utf8_lossy(&b[..n])
    );
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "closed only after {:?}",
        t.elapsed()
    );
}

/// **A refilling flood doesn't keep the hold out** (the final review of PR
/// 2a, I1): another agent re-opening silent connections as fast as they're
/// closed. The launcher's hold, which says what it wants at once, is still
/// answered.
#[test]
fn the_hold_is_answered_under_a_refilling_flood() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (r, _fake, ended) = start(LONG);
    let port = r.port;
    let stop = Arc::new(AtomicBool::new(false));
    for _ in 0..vilago_browser::relay::ROUTING_MAX {
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                if let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) {
                    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
                    let mut b = [0u8; 1];
                    let _ = s.read(&mut b);
                }
            }
        });
    }
    std::thread::sleep(Duration::from_millis(500));
    let t = Instant::now();
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(WITHIN)).unwrap();
    write!(
        s,
        "GET /vilago/hold/{} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        r.hold
    )
    .unwrap();
    let mut line = [0u8; 15];
    let got = s.read_exact(&mut line);
    stop.store(true, Ordering::SeqCst);
    assert!(got.is_ok(), "the hold was closed: {got:?}");
    assert_eq!(&line, b"HTTP/1.1 200 OK");
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    assert!(ended.try_recv().is_err(), "the relay is still up");
}

/// **A refilling flood, against a hold whose first look is late**: each
/// connection opened again as soon as it's closed, silent or with `first`
/// sent. The hold comes half a second in, and the relay looks at it `late`,
/// as a busy host does. Whether it was answered, and when.
fn hold_under_a_flood(
    first: &'static [u8],
    late: Duration,
) -> (std::io::Result<()>, [u8; 15], Duration) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (r, _fake, ended) = start_with(Options {
        hold_wait: LONG,
        idle: LONG,
        backlog: 64 << 20,
        first_look_after: late,
    });
    let port = r.port;
    let stop = Arc::new(AtomicBool::new(false));
    for _ in 0..vilago_browser::relay::ROUTING_MAX {
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                if let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) {
                    let _ = s.write_all(first);
                    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
                    let mut b = [0u8; 1];
                    let _ = s.read(&mut b);
                }
            }
        });
    }
    std::thread::sleep(Duration::from_millis(500));
    let t = Instant::now();
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(WITHIN)).unwrap();
    write!(
        s,
        "GET /vilago/hold/{} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        r.hold
    )
    .unwrap();
    let mut line = [0u8; 15];
    let got = s.read_exact(&mut line);
    let took = t.elapsed();
    stop.store(true, Ordering::SeqCst);
    assert!(ended.try_recv().is_err(), "the relay is still up");
    (got, line, took)
}

/// **A hold the relay looks at late isn't closed by a silent refilling
/// flood** (#1252): it has [`GRACE`] to say what it wants, and it said it at
/// once. Before, every accept closed the oldest connection, and the flood's
/// accepts closed the hold before the relay's late look.
///
/// [`GRACE`]: vilago_browser::relay::GRACE
#[test]
fn a_late_look_doesnt_lose_the_hold_to_a_silent_flood() {
    let (got, line, took) = hold_under_a_flood(b"", Duration::from_millis(600));
    assert!(got.is_ok(), "the hold was closed: {got:?}");
    assert_eq!(&line, b"HTTP/1.1 200 OK");
    assert!(took < Duration::from_secs(3), "{took:?}");
}

/// **Nor by a flood that sends a byte and no more** (#1252; deploy, reviewing
/// the plan): having sent something buys a connection no more time than a
/// silent one, so this flood can't hold the slots either.
#[test]
fn a_late_look_doesnt_lose_the_hold_to_a_one_byte_flood() {
    let (got, line, took) = hold_under_a_flood(b"G", Duration::from_millis(600));
    assert!(got.is_ok(), "the hold was closed: {got:?}");
    assert_eq!(&line, b"HTTP/1.1 200 OK");
    assert!(took < Duration::from_secs(3), "{took:?}");
}

/// **A newcomer to a relay full of young connections waits, and is
/// answered** (#1252): nothing is closed before [`GRACE`], so it waits in the
/// kernel's queue until the oldest is that old, and is not refused.
///
/// [`GRACE`]: vilago_browser::relay::GRACE
#[test]
fn a_newcomer_to_a_full_relay_waits_and_is_answered() {
    let (r, _fake, _ended) = start(LONG);
    let idle: Vec<_> = (0..vilago_browser::relay::ROUTING_MAX)
        .map(|_| std::net::TcpStream::connect(("127.0.0.1", r.port)).unwrap())
        .collect();
    let t = Instant::now();
    let mut s = std::net::TcpStream::connect(("127.0.0.1", r.port)).unwrap();
    s.set_read_timeout(Some(WITHIN)).unwrap();
    write!(
        s,
        "GET /vilago/hold/{} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        r.hold
    )
    .unwrap();
    let mut line = [0u8; 15];
    let got = s.read_exact(&mut line);
    assert!(got.is_ok(), "refused: {got:?}");
    assert_eq!(&line, b"HTTP/1.1 200 OK");
    let took = t.elapsed();
    assert!(
        took >= vilago_browser::relay::GRACE / 2,
        "answered before any slot was free: {took:?}"
    );
    assert!(took < Duration::from_secs(3), "{took:?}");
    drop(idle);
}

/// **The harness's answer comes back whole, and only to it** (#1110 PR
/// 2b): before the cookie scrub, and never to the client.
#[tokio::test]
async fn the_harness_gets_its_answer_whole_and_the_client_never_sees_it() {
    let (r, _fake, _ended) = start(LONG);
    let mut ws = client(&r).await;
    let h = r.harness();
    let got = tokio::task::spawn_blocking(move || h.call("Storage.getCookies", json!({}), WITHIN))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        got["cookies"][0]["value"], FAKE_SECRET,
        "not scrubbed for the harness"
    );
    // Chrome answers in order: had the harness's answer gone to the client,
    // the client would read it before this one.
    let a = call(&mut ws, json!({"id": 7, "method": "Page.enable"})).await;
    assert_eq!(a["id"], 7, "{a}");
    assert!(!a.to_string().contains(FAKE_SECRET));
}

#[tokio::test]
async fn a_client_call_with_the_harnesss_ids_is_refused() {
    let (r, fake, _ended) = start(LONG);
    let mut ws = client(&r).await;
    let a = call(&mut ws, json!({"id": HARNESS_IDS, "method": "Page.enable"})).await;
    assert!(
        a["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("the harness's"),
        "{a}"
    );
    assert!(!fake.seen.lock().unwrap().iter().any(|m| m == "Page.enable"));
}

/// **Gate 2** (Yuki, 2026-10-20): a Chrome holding a login refuses what
/// moves its traffic, and still passes what doesn't.
#[tokio::test]
async fn a_chrome_holding_a_login_refuses_what_moves_its_traffic() {
    let (r, fake, _ended) = start(LONG);
    let mut ws = client(&r).await;
    r.harness().take_session().unwrap();
    for (m, p) in [
        (
            "Security.setIgnoreCertificateErrors",
            json!({"ignore": true}),
        ),
        (
            "Target.createBrowserContext",
            json!({"proxyServer": "http://10.0.0.1:443"}),
        ),
    ] {
        let a = call(&mut ws, json!({"id": 3, "method": m, "params": p})).await;
        let why = a["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        assert!(why.contains("holding a website login"), "{m}: {a}");
    }
    let seen = fake.seen.lock().unwrap().clone();
    assert!(
        !seen
            .iter()
            .any(|m| m == "Security.setIgnoreCertificateErrors"
                || m == "Target.createBrowserContext"),
        "{seen:?}"
    );
    let a = call(
        &mut ws,
        json!({"id": 4, "method": "Security.setIgnoreCertificateErrors", "params": {"ignore": false}}),
    )
    .await;
    assert!(a.get("error").is_none(), "{a}");
}

#[tokio::test]
async fn a_chrome_that_took_a_traffic_setting_cant_take_a_login() {
    let (r, _fake, _ended) = start(LONG);
    let mut ws = client(&r).await;
    let a = call(
        &mut ws,
        json!({"id": 3, "method": "Target.createBrowserContext", "params": {"proxyServer": "http://10.0.0.1:443"}}),
    )
    .await;
    assert!(a.get("error").is_none(), "before a login it passes: {a}");
    let e = r.harness().take_session().unwrap_err();
    assert!(
        format!("{e:#}").contains("can't take a website login"),
        "{e:#}"
    );
    assert!(!r.harness().holds_session());
}

#[test]
fn a_chrome_started_with_a_traffic_setting_cant_take_a_login() {
    let (r, _fake, _ended) = start(LONG);
    let h = r.harness();
    h.moved("--proxy-server");
    let e = h.take_session().unwrap_err();
    assert!(format!("{e:#}").contains("--proxy-server"), "{e:#}");
    assert!(!h.holds_session());
}

fn cookie() -> Cookie {
    Cookie {
        name: "sid".into(),
        value: FAKE_SECRET.into(),
        domain: "example.com".into(),
        path: "/".into(),
        secure: true,
        http_only: true,
        same_site: None,
        expires: None,
    }
}

#[test]
fn cookies_go_only_into_a_chrome_that_took_the_login() {
    let (r, fake, _ended) = start(LONG);
    let e = r.harness().put_cookies(&[cookie()]).unwrap_err();
    assert!(
        format!("{e:#}").contains("hasn't taken a website login"),
        "{e:#}"
    );
    assert!(!fake
        .seen
        .lock()
        .unwrap()
        .iter()
        .any(|m| m == "Storage.setCookies"));
}

#[test]
fn cookies_go_into_every_context_chrome_has() {
    let (r, fake, _ended) = start(LONG);
    let h = r.harness();
    h.take_session().unwrap();
    h.put_cookies(&[cookie()]).unwrap();
    let sets: Vec<Value> = fake
        .raw
        .lock()
        .unwrap()
        .iter()
        .map(|m| serde_json::from_str::<Value>(m).unwrap())
        .filter(|v| v["method"] == "Storage.setCookies")
        .collect();
    let contexts: Vec<Value> = sets
        .iter()
        .map(|v| v["params"]["browserContextId"].clone())
        .collect();
    assert_eq!(contexts, vec![Value::Null, json!("ctx-a"), json!("ctx-b")]);
    for s in &sets {
        assert_eq!(s["params"]["cookies"][0]["value"], FAKE_SECRET);
        assert!(s["id"].as_i64().unwrap() >= HARNESS_IDS, "{s}");
    }
}

/// **A refused cookie never shows in the error** (the final review of
/// 2b-1, M2): whatever Chrome's words, the harness's are its own.
#[test]
fn a_refused_cookie_never_shows_in_the_error() {
    let (r, _fake, _ended) = start(LONG);
    let h = r.harness();
    h.take_session().unwrap();
    let mut c = cookie();
    c.name = "echoed".into();
    let e = format!("{:#}", h.put_cookies(&[c]).unwrap_err());
    assert!(!e.contains(FAKE_SECRET), "{e}");
    assert!(e.contains("didn't take the login's cookies"), "{e}");
}

/// **agent-browser's inspector counts its ids down from -1000** (deploy's
/// review of #1150, M1): a negative id is a client's, and passes.
#[tokio::test]
async fn an_inspector_call_with_a_negative_id_passes() {
    let (r, fake, _ended) = start(LONG);
    let mut ws = client(&r).await;
    let a = call(
        &mut ws,
        json!({"id": -1000, "method": "Target.attachToTarget", "params": {"targetId": "T"}}),
    )
    .await;
    assert_eq!(a["id"], -1000, "{a}");
    assert!(a.get("error").is_none(), "{a}");
    assert!(fake
        .seen
        .lock()
        .unwrap()
        .iter()
        .any(|m| m == "Target.attachToTarget"));
}

/// **A harness answer that comes after its call gave up is swallowed**
/// (deploy's review of #1150, M3): it has a harness id, so it never reaches
/// the client, waited for or not.
#[tokio::test]
async fn a_late_harness_answer_never_reaches_the_client() {
    let (r, _fake, _ended) = start(LONG);
    let mut ws = client(&r).await;
    let h = r.harness();
    let gave_up = tokio::task::spawn_blocking(move || {
        h.call("Test.slow", json!({}), Duration::from_millis(100))
    })
    .await
    .unwrap();
    assert!(gave_up.is_err());
    // The fake answers Test.slow after 500 ms: by now its answer has come.
    tokio::time::sleep(Duration::from_millis(700)).await;
    let a = call(&mut ws, json!({"id": 7, "method": "Page.enable"})).await;
    assert_eq!(a["id"], 7, "the late answer went to the client: {a}");
}

/// **What doesn't move traffic still passes a Chrome holding a login**
/// (deploy's review of #1150, M3): a context with no proxy.
#[tokio::test]
async fn a_context_without_a_proxy_passes_a_chrome_holding_a_login() {
    let (r, _fake, _ended) = start(LONG);
    let mut ws = client(&r).await;
    r.harness().take_session().unwrap();
    for p in [json!({}), json!({"proxyServer": null})] {
        let a = call(
            &mut ws,
            json!({"id": 3, "method": "Target.createBrowserContext", "params": p}),
        )
        .await;
        assert!(a.get("error").is_none(), "{p}: {a}");
    }
}

/// **A relay is found by its two paths while it runs, by its own agent's
/// wall** (Ponto step 16b; j2's N2 on #1423): the harness routes a command
/// in a namespace of its own to it by the path asked for. Not before it's
/// owned, not by another agent, not by another key or a part of one, and
/// not once it ended.
#[tokio::test]
async fn a_relay_is_found_by_its_paths_while_it_runs() {
    let (mut r, _fake, ended) = start(LONG);
    let hold = format!("/vilago/hold/{}", r.hold);
    assert_eq!(
        relay::port_for(r.path().as_bytes(), "yuki/j1"),
        None,
        "nobody's"
    );
    r.owned_by("yuki/j1");
    assert_eq!(
        relay::port_for(r.path().as_bytes(), "yuki/j1"),
        Some(r.port)
    );
    assert_eq!(relay::port_for(hold.as_bytes(), "yuki/j1"), Some(r.port));
    for other in ["yuki/j2", "ann/j1", ""] {
        assert_eq!(relay::port_for(r.path().as_bytes(), other), None, "{other}");
        assert_eq!(relay::port_for(hold.as_bytes(), other), None, "{other}");
    }
    let other = format!("/devtools/browser/{}", "0".repeat(32));
    for wrong in [
        other.as_str(),
        &r.path()[..r.path().len() - 1],
        "/devtools/browser/",
        "/",
    ] {
        assert_eq!(
            relay::port_for(wrong.as_bytes(), "yuki/j1"),
            None,
            "{wrong}"
        );
    }
    let path = r.path();
    r.stop();
    assert_eq!(
        ended.recv_timeout(Duration::from_secs(5)).unwrap(),
        Ended::Stopped
    );
    assert_eq!(
        relay::port_for(path.as_bytes(), "yuki/j1"),
        None,
        "it ended"
    );
    assert_eq!(
        relay::port_for(hold.as_bytes(), "yuki/j1"),
        None,
        "it ended"
    );
}

/// **An unused relay ends as idle** (#1835): once [`Options::idle`] has
/// passed since the client last used it, and not before. Its end is what
/// stops its Chrome (the host's `stop`).
#[tokio::test]
async fn an_unused_relay_ends_idle() {
    let (r, _fake, ended) = start_idle(QUICK_IDLE);
    let mut ws = client(&r).await;
    let sent = Instant::now();
    call(&mut ws, json!({"id": 1, "method": "Browser.getVersion"})).await;
    assert_eq!(ended.recv_timeout(WITHIN).unwrap(), Ended::Idle);
    assert!(
        sent.elapsed() >= QUICK_IDLE,
        "it ended {:?} after the client's call",
        sent.elapsed()
    );
}

/// **Any message from the client resets the clock** (#1835), a call the
/// filter refuses included: one sent short of the idle time puts the end
/// a whole idle time after it.
#[tokio::test]
async fn a_client_message_short_of_idle_resets_the_clock() {
    let idle = Duration::from_secs(2);
    let (r, _fake, ended) = start_idle(idle);
    let mut ws = client(&r).await;
    call(&mut ws, json!({"id": 1, "method": "Browser.getVersion"})).await;
    tokio::time::sleep(idle * 7 / 10).await;
    let second = Instant::now();
    // Refused here, so no answer of Chrome's counts for it.
    let a = call(&mut ws, json!({"id": 2, "method": "Network.getAllCookies"})).await;
    assert!(a["error"].is_object(), "{a}");
    assert_eq!(ended.recv_timeout(WITHIN).unwrap(), Ended::Idle);
    assert!(
        second.elapsed() >= idle,
        "it ended {:?} after the second message, short of {idle:?}",
        second.elapsed()
    );
}

/// **A call waiting on Chrome past the idle time keeps it** (#1835): its
/// answer comes, and only then, unused, does it end.
#[tokio::test]
async fn a_call_waiting_on_chrome_past_idle_keeps_it() {
    let (r, _fake, ended) = start_idle(QUICK_IDLE);
    let mut ws = client(&r).await;
    let a = call(
        &mut ws,
        json!({"id": 7, "method": "Runtime.evaluate", "params": {"expression": "slower"}}),
    )
    .await;
    assert_eq!(a, json!({"id": 7, "result": {}}));
    assert!(ended.try_recv().is_err(), "it ended while the call waited");
    assert_eq!(ended.recv_timeout(WITHIN).unwrap(), Ended::Idle);
}

/// **A ping isn't use** (#1835): agent-browser pings every 30 seconds,
/// used or not, so a client that only pings is closed all the same.
#[tokio::test]
async fn a_client_that_only_pings_is_unused() {
    let (r, _fake, ended) = start_idle(QUICK_IDLE);
    let mut ws = client(&r).await;
    let deadline = Instant::now() + WITHIN;
    loop {
        if let Ok(e) = ended.try_recv() {
            assert_eq!(e, Ended::Idle);
            break;
        }
        assert!(Instant::now() < deadline, "pings kept it open");
        let _ = ws.send(Message::Ping(Vec::new())).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// **The harness's own calls aren't use, but one under way holds the
/// clock** (#1835): a login's call past the idle time is answered, not cut
/// off; and calls of the harness's alone, one after another, don't keep
/// the Chrome open.
#[test]
fn the_harness_calls_hold_the_clock_but_arent_use() {
    let (r, _fake, ended) = start_idle(QUICK_IDLE);
    let h = r.harness();
    let got = h.call("Test.slower", json!({}), WITHIN);
    assert!(got.is_ok(), "cut off: {got:?}");
    let deadline = Instant::now() + WITHIN;
    loop {
        if let Ok(e) = ended.try_recv() {
            assert_eq!(e, Ended::Idle);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the harness's calls kept it open"
        );
        let _ = h.call("Browser.getVersion", json!({}), Duration::from_secs(1));
        std::thread::sleep(Duration::from_millis(50));
    }
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// **What Chrome tells agent-browser, told through the relay** (#1836):
/// the event is written as the fake Chrome's, and read off the client, so
/// the relay has noted it before the next call.
async fn told(ws: &mut Ws, fake: &mut Fake, event: Value) {
    let mut e = event.to_string().into_bytes();
    e.push(0);
    fake.events.write_all(&e).unwrap();
    loop {
        if let Message::Text(t) = within(ws.next()).await.unwrap().unwrap() {
            let got: Value = serde_json::from_str(&t).unwrap();
            if got["method"] == event["method"] && got["params"] == event["params"] {
                return;
            }
        }
    }
}

/// The answer to call `m`, past any event before it.
async fn answer(ws: &mut Ws, m: Value) -> Value {
    ws.send(Message::Text(m.to_string())).await.unwrap();
    loop {
        if let Message::Text(t) = within(ws.next()).await.unwrap().unwrap() {
            let got: Value = serde_json::from_str(&t).unwrap();
            if got["id"] == m["id"] {
                return got;
            }
        }
    }
}

/// Chrome attaching agent-browser to a page, `session` on target `page`.
fn page_attached(session: &str, page: &str) -> Value {
    json!({"method": "Target.attachedToTarget", "params": {"sessionId": session,
        "targetInfo": {"targetId": page, "type": "page", "url": "https://shop.example/"},
        "waitingForDebugger": false}})
}

/// Chrome attaching agent-browser, in the page's `in_session`, to a
/// cross-site frame `frame` at `url`, on `session`.
fn frame_attached(in_session: &str, session: &str, frame: &str, url: &str) -> Value {
    json!({"method": "Target.attachedToTarget", "sessionId": in_session, "params": {
        "sessionId": session,
        "targetInfo": {"targetId": frame, "type": "iframe", "url": url},
        "waitingForDebugger": true}})
}

const ANCHOR: &str = "https://www.google.com/recaptcha/api2/anchor?ar=1&k=6Le-wvkSAAAAAPBMRTvw0Q4Muexq9bi0DJwx_mJ-&hl=en&size=normal&sa=action&anchor-ms=20";
const INVISIBLE: &str = "https://www.google.com/recaptcha/api2/anchor?ar=1&k=6LcmDCcUAAAAAL5QmnMvDFnfPTP4iCUYRk2MwC0-&hl=en&size=invisible";
const BFRAME: &str =
    "https://www.google.com/recaptcha/api2/bframe?hl=en&k=6Le-wvkSAAAAAPBMRTvw0Q4Muexq9bi0DJwx_mJ-";
const HCAPTCHA: &str = "https://newassets.hcaptcha.com/captcha/v1/7b6de2b3/static/hcaptcha.html#frame=checkbox&id=0bglheiozce&host=accounts.hcaptcha.com";
const HCAPTCHA_PUZZLE: &str = "https://newassets.hcaptcha.com/captcha/v1/7b6de2b3/static/hcaptcha.html#frame=challenge&id=0bglheiozce&host=accounts.hcaptcha.com";
const TURNSTILE: &str = "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/b/turnstile/if/ov2/av0/rcv/x/0x4AAA/light/fbE/new/normal/auto/";

/// A click's press, a key, typed text and a touch, into `session`.
fn inputs(session: &str) -> Vec<Value> {
    vec![
        json!({"method": "Input.dispatchMouseEvent", "sessionId": session,
            "params": {"type": "mouseMoved", "x": 20, "y": 30}}),
        json!({"method": "Input.dispatchMouseEvent", "sessionId": session,
            "params": {"type": "mousePressed", "x": 20, "y": 30, "button": "left", "clickCount": 1}}),
        json!({"method": "Input.dispatchKeyEvent", "sessionId": session,
            "params": {"type": "keyDown", "key": "a"}}),
        json!({"method": "Input.insertText", "sessionId": session, "params": {"text": "me"}}),
        json!({"method": "Input.dispatchTouchEvent", "sessionId": session,
            "params": {"type": "touchStart", "touchPoints": [{"x": 20, "y": 30}]}}),
    ]
}

/// A scroll and two reads, into `session`.
fn reads(session: &str) -> Vec<Value> {
    vec![
        json!({"method": "Input.dispatchMouseEvent", "sessionId": session,
            "params": {"type": "mouseWheel", "x": 20, "y": 30, "deltaX": 0, "deltaY": 300}}),
        json!({"method": "Runtime.evaluate", "sessionId": session,
            "params": {"expression": "document.title"}}),
        json!({"method": "DOM.getDocument", "sessionId": session, "params": {}}),
    ]
}

/// Each of `calls`, given ids from `*next`: whether each was refused, and
/// what the refusals said.
async fn try_all(ws: &mut Ws, next: &mut i64, calls: Vec<Value>) -> Vec<(bool, String)> {
    let mut out = Vec::new();
    for mut c in calls {
        *next += 1;
        c["id"] = json!(*next);
        let a = answer(ws, c).await;
        let said = a["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        out.push((a.get("error").is_some(), said));
    }
    out
}

/// **A visible reCAPTCHA or hCaptcha stops input into its page and its
/// frame, but not scrolling or reading** (#1836): neither page can be sent
/// till a person ticks the box. The refusal says what it is and what to do,
/// and no refused call reaches Chrome. Another page in the same Chrome
/// takes input as before.
#[tokio::test]
async fn a_visible_recaptcha_or_hcaptcha_stops_input_into_its_page_not_scrolling_or_reading() {
    for (url, name) in [(ANCHOR, "reCAPTCHA"), (HCAPTCHA, "hCaptcha")] {
        let (r, mut fake, _) = start(LONG);
        let mut ws = client(&r).await;
        told(&mut ws, &mut fake, page_attached("S-page", "P1")).await;
        told(&mut ws, &mut fake, page_attached("S-other", "P2")).await;
        told(
            &mut ws,
            &mut fake,
            frame_attached("S-page", "S-frame", "F1", url),
        )
        .await;
        let mut next = 0;
        for session in ["S-page", "S-frame"] {
            for (refused, said) in try_all(&mut ws, &mut next, inputs(session)).await {
                assert!(refused, "{name}: input into {session} passed");
                assert!(
                    said.contains(&format!("a robot check ({name})"))
                        && said.contains("isn't yours to get past")
                        && said.contains("Tell your person")
                        && said.contains("site_login as failed"),
                    "{name}: {said}"
                );
            }
        }
        assert!(
            fake.seen
                .lock()
                .unwrap()
                .iter()
                .all(|m| !m.starts_with("Input.")),
            "{name}: refused input reached Chrome: {:?}",
            fake.seen.lock().unwrap()
        );
        for (refused, said) in try_all(&mut ws, &mut next, reads("S-page")).await {
            assert!(!refused, "{name}: a scroll or read was refused: {said}");
        }
        for (refused, said) in try_all(&mut ws, &mut next, inputs("S-other")).await {
            assert!(!refused, "{name}: another page's input was refused: {said}");
        }
    }
}

/// **A Turnstile stops input into its own frame only** (#1836): one on a
/// form often passes by itself, and its frame stays, showing "Success!"
/// (MEASURED on demo.turnstile.workers.dev, 2026-11-20), so the form around
/// it still takes typing. agent-browser clicks into a cross-site frame in
/// the frame's own session.
#[tokio::test]
async fn a_turnstile_stops_input_into_its_own_frame_only() {
    let (r, mut fake, _) = start(LONG);
    let mut ws = client(&r).await;
    told(&mut ws, &mut fake, page_attached("S-page", "P1")).await;
    told(
        &mut ws,
        &mut fake,
        frame_attached("S-page", "S-frame", "F1", TURNSTILE),
    )
    .await;
    let mut next = 0;
    for (refused, said) in try_all(&mut ws, &mut next, inputs("S-frame")).await {
        assert!(refused, "input into the Turnstile passed");
        assert!(
            said.contains("This is a robot check (Cloudflare)"),
            "{said}"
        );
    }
    for (refused, said) in try_all(&mut ws, &mut next, inputs("S-page")).await {
        assert!(!refused, "the form around it was refused: {said}");
    }
    for (refused, said) in try_all(&mut ws, &mut next, reads("S-frame")).await {
        assert!(
            !refused,
            "a scroll or read of the frame was refused: {said}"
        );
    }
}

/// **An invisible reCAPTCHA, and the puzzle frames that load hidden beside
/// every reCAPTCHA and hCaptcha, stop nothing** (#1836; the LLD's §4.6).
#[tokio::test]
async fn an_invisible_recaptcha_or_a_hidden_puzzle_frame_stops_nothing() {
    let (r, mut fake, _) = start(LONG);
    let mut ws = client(&r).await;
    told(&mut ws, &mut fake, page_attached("S-page", "P1")).await;
    for (i, url) in [INVISIBLE, BFRAME, HCAPTCHA_PUZZLE].into_iter().enumerate() {
        let (s, f) = (format!("S-frame{i}"), format!("F{i}"));
        told(&mut ws, &mut fake, frame_attached("S-page", &s, &f, url)).await;
    }
    let mut next = 0;
    for session in ["S-page", "S-frame0", "S-frame1", "S-frame2"] {
        for (refused, said) in try_all(&mut ws, &mut next, inputs(session)).await {
            assert!(!refused, "input into {session} was refused: {said}");
        }
    }
}

/// **A check that goes lifts the refusal** (#1836): its frame detached, its
/// target destroyed, or its frame gone elsewhere, as a Turnstile that
/// passes by itself on Cloudflare's own page does. A check in a frame of
/// the page's own process counts too, till it's detached.
#[tokio::test]
async fn a_check_that_goes_lifts_the_refusal() {
    let (r, mut fake, _) = start(LONG);
    let mut ws = client(&r).await;
    let mut next = 0;
    told(&mut ws, &mut fake, page_attached("S-page", "P1")).await;
    let refused = |got: Vec<(bool, String)>| got.iter().all(|(r, _)| *r);
    let passed = |got: Vec<(bool, String)>| got.iter().all(|(r, _)| !*r);
    let goes: [(&str, Value); 4] = [
        (
            "detached",
            json!({"method": "Target.detachedFromTarget", "sessionId": "S-page",
                "params": {"sessionId": "S-frame", "targetId": "F1"}}),
        ),
        (
            "destroyed",
            json!({"method": "Target.targetDestroyed", "params": {"targetId": "F1"}}),
        ),
        (
            "navigated away",
            json!({"method": "Page.frameNavigated", "sessionId": "S-frame", "params": {
                "frame": {"id": "F1", "parentId": "P1", "url": "https://shop.example/thanks"},
                "type": "Navigation"}}),
        ),
        (
            "its address changed",
            json!({"method": "Target.targetInfoChanged", "params": {"targetInfo": {
                "targetId": "F1", "type": "iframe", "url": "https://shop.example/ok"}}}),
        ),
    ];
    for (how, event) in goes {
        told(
            &mut ws,
            &mut fake,
            frame_attached("S-page", "S-frame", "F1", ANCHOR),
        )
        .await;
        assert!(
            refused(try_all(&mut ws, &mut next, inputs("S-page")).await),
            "{how}: before"
        );
        told(&mut ws, &mut fake, event).await;
        assert!(
            passed(try_all(&mut ws, &mut next, inputs("S-page")).await),
            "{how}: after"
        );
    }
    // In the page's own process: told by its navigation, gone when detached.
    told(
        &mut ws,
        &mut fake,
        json!({"method": "Page.frameNavigated", "sessionId": "S-page", "params": {
            "frame": {"id": "F9", "parentId": "P1", "url": HCAPTCHA.split('#').next().unwrap(),
                "urlFragment": format!("#{}", HCAPTCHA.split('#').nth(1).unwrap())},
            "type": "Navigation"}}),
    )
    .await;
    assert!(refused(try_all(&mut ws, &mut next, inputs("S-page")).await));
    told(
        &mut ws,
        &mut fake,
        json!({"method": "Page.frameDetached", "sessionId": "S-page",
            "params": {"frameId": "F9", "reason": "remove"}}),
    )
    .await;
    assert!(passed(try_all(&mut ws, &mut next, inputs("S-page")).await));
}

/// **A second session on the page detaching keeps its checks** (j2's
/// review of #1839): the harness opens one of its own on every page it
/// fills or reads (`fill.rs`, `storage.rs`), and its detach mustn't forget
/// the page's robot check. The page's last session going does, as its
/// target going does.
#[tokio::test]
async fn a_second_session_detaching_keeps_the_pages_checks() {
    let (r, mut fake, _) = start(LONG);
    let mut ws = client(&r).await;
    let mut next = 0;
    told(&mut ws, &mut fake, page_attached("S-page", "P1")).await;
    told(
        &mut ws,
        &mut fake,
        frame_attached("S-page", "S-frame", "F1", ANCHOR),
    )
    .await;
    // The harness's own session on the page, as a password's fill opens it.
    told(&mut ws, &mut fake, page_attached("H1", "P1")).await;
    told(
        &mut ws,
        &mut fake,
        json!({"method": "Target.detachedFromTarget", "params": {"sessionId": "H1", "targetId": "P1"}}),
    )
    .await;
    for session in ["S-page", "S-frame"] {
        for (refused, _) in try_all(&mut ws, &mut next, inputs(session)).await {
            assert!(
                refused,
                "input into {session} passed once a second session left"
            );
        }
    }
    // Its last session going does.
    told(
        &mut ws,
        &mut fake,
        json!({"method": "Target.detachedFromTarget", "params": {"sessionId": "S-page", "targetId": "P1"}}),
    )
    .await;
    for (refused, said) in try_all(&mut ws, &mut next, inputs("S-frame")).await {
        assert!(
            !refused,
            "the page's last session went, and its check with it: {said}"
        );
    }
}

// ---- A press that would pay (#2040) ----

/// A gate that answers as it is told, and keeps what it was asked.
struct Gate {
    asked: Mutex<Vec<vilago_browser::pay::PayAsk>>,
    answer: vilago_browser::pay::PayAnswer,
}

impl vilago_browser::pay::PayGate for Gate {
    fn ask(&self, what: &vilago_browser::pay::PayAsk) -> vilago_browser::pay::PayAnswer {
        self.asked.lock().unwrap().push(what.clone());
        self.answer.clone()
    }
}

fn gate(answer: vilago_browser::pay::PayAnswer) -> Arc<Gate> {
    Arc::new(Gate {
        asked: Mutex::new(Vec::new()),
        answer,
    })
}

fn press(id: i64) -> Value {
    json!({"id": id, "sessionId": "S1", "method": "Input.dispatchMouseEvent",
        "params": {"type": "mousePressed", "button": "left", "x": 5.0, "y": 6.0, "clickCount": 1}})
}

/// **A card field and a "Place order" press is held** (made-up page: a
/// card field, a total, and a button that places the order): refused to the
/// client in the gate's words, never sent to Chrome, and the gate was asked
/// what the page showed.
#[tokio::test]
async fn a_press_on_a_pay_button_is_held_and_never_reaches_chrome() {
    let (r, fake, _) = start(LONG);
    let g = gate(vilago_browser::pay::PayAnswer::Held(
        "held: asked Yuki".into(),
    ));
    r.harness().set_pay_gate(g.clone());
    *fake.probe.lock().unwrap() = json!({
        "host": "shop.example", "tag": "button", "button": "Place order", "cards": 3,
        "total": "Order total: $40.00", "frames": [],
    });
    let mut ws = client(&r).await;
    let a = call(&mut ws, press(7)).await;
    assert_eq!(a["id"], 7);
    assert_eq!(a["sessionId"], "S1");
    assert_eq!(a["error"]["message"], "held: asked Yuki", "{a}");
    assert_eq!(
        *fake.seen.lock().unwrap(),
        ["Runtime.evaluate"],
        "the page was asked, and the press went nowhere"
    );
    let asked = g.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].site, "shop.example");
    assert_eq!(asked[0].button, "Place order");
    assert_eq!(asked[0].total.as_deref(), Some("Order total: $40.00"));
}

/// **A yes lets the same press by**: the gate says go, and the press reaches
/// Chrome and is answered.
#[tokio::test]
async fn a_press_the_gate_lets_by_reaches_chrome() {
    let (r, fake, _) = start(LONG);
    r.harness()
        .set_pay_gate(gate(vilago_browser::pay::PayAnswer::Go));
    *fake.probe.lock().unwrap() = json!({
        "host": "shop.example", "button": "Place order", "cards": 3, "frames": [],
    });
    let mut ws = client(&r).await;
    let a = call(&mut ws, press(8)).await;
    assert_eq!(a, json!({"id": 8, "result": {}}));
    assert_eq!(
        *fake.seen.lock().unwrap(),
        ["Runtime.evaluate", "Input.dispatchMouseEvent"]
    );
}

/// **A Stripe-framed checkout is held**: the page's frame is a card form from
/// a payment provider, and the button says "Pay".
#[tokio::test]
async fn a_stripe_framed_checkout_is_held() {
    let (r, fake, _) = start(LONG);
    let g = gate(vilago_browser::pay::PayAnswer::Held("held".into()));
    r.harness().set_pay_gate(g.clone());
    *fake.probe.lock().unwrap() = json!({
        "host": "shop.example", "button": "Pay", "cards": 0,
        "frames": ["https://js.stripe.com/v3/elements-inner-card.html"],
    });
    let mut ws = client(&r).await;
    let a = call(&mut ws, press(9)).await;
    assert_eq!(a["error"]["message"], "held", "{a}");
    assert_eq!(g.asked.lock().unwrap().len(), 1);
}

/// **A search box's Enter passes**, with a card form elsewhere on the page,
/// and the gate is never asked.
#[tokio::test]
async fn a_search_boxs_enter_passes_without_asking() {
    let (r, fake, _) = start(LONG);
    let g = gate(vilago_browser::pay::PayAnswer::Held("held".into()));
    r.harness().set_pay_gate(g.clone());
    *fake.probe.lock().unwrap() = json!({
        "host": "shop.example", "tag": "input", "button": "", "cards": 3, "frames": [],
        "input": {"type": "search", "form": true},
    });
    let mut ws = client(&r).await;
    let enter = json!({"id": 10, "sessionId": "S1", "method": "Input.dispatchKeyEvent",
        "params": {"type": "keyDown", "key": "Enter", "code": "Enter"}});
    let a = call(&mut ws, enter).await;
    assert_eq!(a, json!({"id": 10, "result": {}}));
    assert!(g.asked.lock().unwrap().is_empty());
}

/// **Only a press is looked at**: a mouse move, a key up, and a page with
/// no gate set cost the page no question.
#[tokio::test]
async fn nothing_but_a_press_asks_the_page() {
    let (r, fake, _) = start(LONG);
    let mut ws = client(&r).await;
    // No gate yet: a press passes with no probe.
    let a = call(&mut ws, press(1)).await;
    assert_eq!(a, json!({"id": 1, "result": {}}));
    r.harness()
        .set_pay_gate(gate(vilago_browser::pay::PayAnswer::Held("held".into())));
    let moved = json!({"id": 2, "sessionId": "S1", "method": "Input.dispatchMouseEvent",
        "params": {"type": "mouseMoved", "x": 1.0, "y": 2.0}});
    assert_eq!(call(&mut ws, moved).await, json!({"id": 2, "result": {}}));
    let up = json!({"id": 3, "sessionId": "S1", "method": "Input.dispatchKeyEvent",
        "params": {"type": "keyUp", "key": "Enter", "code": "Enter"}});
    assert_eq!(call(&mut ws, up).await, json!({"id": 3, "result": {}}));
    assert_eq!(
        *fake.seen.lock().unwrap(),
        [
            "Input.dispatchMouseEvent",
            "Input.dispatchMouseEvent",
            "Input.dispatchKeyEvent"
        ]
    );
}

/// **A page that can't be read lets the press by**, and the gate isn't asked.
#[tokio::test]
async fn a_page_that_cannot_be_probed_lets_the_press_by() {
    let (r, fake, _) = start(LONG);
    let g = gate(vilago_browser::pay::PayAnswer::Held("held".into()));
    r.harness().set_pay_gate(g.clone());
    *fake.probe.lock().unwrap() = json!({"error": "no document"});
    let mut ws = client(&r).await;
    let a = call(&mut ws, press(4)).await;
    assert_eq!(a, json!({"id": 4, "result": {}}));
    assert!(g.asked.lock().unwrap().is_empty());
}
