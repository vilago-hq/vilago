//! **`vilago chrome`, the real binary, as agent-browser runs it** (#1110
//! LLD §4.1). It asks the turn's tools for a Chrome, and holds the relay's
//! hold until Chrome ends. The first three run against a fake tool server
//! and relay. The last runs against the real tool server, the real host and
//! a stand-in Chrome, end to end. That one needs Landlock, as the gate's
//! bookworm has.
//!
//! **Every wait here has a deadline**, [`WITHIN`]: a launcher that never
//! dials, never answers or never ends fails its test instead of holding the
//! gate.

use futures::{SinkExt as _, StreamExt as _};
use serde_json::{json, Value};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const VILAGO: &str = env!("CARGO_BIN_EXE_vilago");
const HOLD: &str = "0123456789abcdef0123456789abcdef";
const WITHIN: Duration = Duration::from_secs(20);

/// `ready` asked until it gives something; the test fails after [`WITHIN`].
fn within<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WITHIN;
    loop {
        if let Some(t) = ready() {
            return t;
        }
        assert!(Instant::now() < deadline, "{what}: not within {WITHIN:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The first connection a non-blocking listener's `accept` gives, within
/// [`WITHIN`].
fn accepted<S>(what: &str, mut accept: impl FnMut() -> std::io::Result<S>) -> S {
    within(what, || match accept() {
        Ok(s) => Some(s),
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => None,
        Err(e) => panic!("{what}: {e}"),
    })
}

/// A turn's tool server, faked: the secret, one `tools/call`, recorded and
/// answered with `result`.
fn fake_tools(dir: &Path, result: Value) -> (PathBuf, std::thread::JoinHandle<Value>) {
    let sock = dir.join("t.sock");
    let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    l.set_nonblocking(true).unwrap();
    let pointer = dir.join("t.current");
    std::fs::write(&pointer, format!("{}\nSECRET\n", sock.display())).unwrap();
    let h = std::thread::spawn(move || {
        let (s, _) = accepted("the launcher dialed the tools", || l.accept());
        s.set_nonblocking(false).unwrap();
        s.set_read_timeout(Some(WITHIN)).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "SECRET");
        line.clear();
        r.read_line(&mut line).unwrap();
        let req: Value = serde_json::from_str(&line).unwrap();
        let mut w = s;
        writeln!(
            w,
            "{}",
            json!({"jsonrpc": "2.0", "id": req["id"], "result": result})
        )
        .unwrap();
        req
    });
    (pointer, h)
}

fn answer(text: &str, error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": error})
}

/// **The launcher, ended with its test** however the test ends: a failed
/// test leaves nothing running.
struct Launched(std::process::Child);

impl Drop for Launched {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn launcher(pointer: Option<&Path>, args: &[&str]) -> Launched {
    let mut c = Command::new(VILAGO);
    c.arg("chrome")
        .arg("--no-sandbox")
        .arg("--")
        .args(args)
        .stderr(Stdio::piped())
        .env_remove("VILAGO_TOOLS_POINTER");
    if let Some(p) = pointer {
        c.env("VILAGO_TOOLS_POINTER", p);
    }
    Launched(c.spawn().unwrap())
}

/// **The request line a client sent on `s`**, read until it ends in
/// `\r\n` or 64 bytes came, within `s`'s read timeout. One `read` may
/// return only a prefix of it, under load (#1778).
fn request_line(s: &mut impl std::io::Read) -> String {
    let mut head = Vec::new();
    let mut buf = [0u8; 64];
    while !head.windows(2).any(|w| w == b"\r\n") && head.len() < buf.len() {
        let room = buf.len() - head.len();
        match s.read(&mut buf[..room]) {
            Ok(0) => break,
            Ok(n) => head.extend_from_slice(&buf[..n]),
            Err(e) => panic!(
                "the request line, after {:?}: {e}",
                String::from_utf8_lossy(&head)
            ),
        }
    }
    String::from_utf8_lossy(&head).into_owned()
}

/// How the launcher ended, within [`WITHIN`], and what it said.
fn stderr_of(mut l: Launched) -> (i32, String) {
    let mut pipe = l.0.stderr.take().unwrap();
    let (tx, said) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = pipe.read_to_string(&mut s);
        let _ = tx.send(s);
    });
    let status = within("the launcher ended", || l.0.try_wait().unwrap());
    (
        status.code().unwrap_or(-1),
        said.recv_timeout(WITHIN)
            .expect("the launcher's stderr closed"),
    )
}

#[test]
fn the_launcher_asks_for_chrome_and_holds_until_it_ends() {
    let dir = vilago_core::test_support::scratch("launcher-holds");
    let relay = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    relay.set_nonblocking(true).unwrap();
    let port = relay.local_addr().unwrap().port();
    let (pointer, tools) = fake_tools(
        &dir,
        answer(&json!({"port": port, "hold": HOLD}).to_string(), false),
    );
    let mut child = launcher(Some(&pointer), &["--user-data-dir=/x", "--headless=new"]);
    let req = tools.join().unwrap();
    assert_eq!(req["method"], "tools/call");
    assert_eq!(req["params"]["name"], "chrome_start");
    assert_eq!(
        req["params"]["arguments"]["args"],
        json!(["--user-data-dir=/x", "--headless=new"])
    );
    let (mut held, _) = accepted("the launcher dialed its hold", || relay.accept());
    held.set_nonblocking(false).unwrap();
    held.set_read_timeout(Some(WITHIN)).unwrap();
    let line = request_line(&mut held);
    assert!(
        line.starts_with(&format!("GET /vilago/hold/{HOLD} ")),
        "{line:?}"
    );
    held.write_all(b"HTTP/1.1 200 OK\r\n\r\nheld\n").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        child.0.try_wait().unwrap().is_none(),
        "it holds while Chrome runs"
    );
    drop(held);
    let (code, err) = stderr_of(child);
    assert_eq!(code, 1);
    assert!(err.contains("Chrome ended"), "{err}");
}

#[test]
fn with_no_turn_it_says_so() {
    let (code, err) = stderr_of(launcher(None, &["--user-data-dir=/x"]));
    assert_eq!(code, 1);
    assert!(
        err.contains("there is no turn to ask") && err.contains("Chrome was not started"),
        "{err}"
    );
}

#[test]
fn the_harnesss_refusal_reaches_agent_browser() {
    let dir = vilago_core::test_support::scratch("launcher-refused");
    let (pointer, _tools) = fake_tools(
        &dir,
        answer("the harness runs Chrome only in its container", true),
    );
    let (code, err) = stderr_of(launcher(Some(&pointer), &["--user-data-dir=/x"]));
    assert_eq!(code, 1);
    assert!(
        err.contains("only in its container") && err.contains("Chrome was not started"),
        "{err}"
    );
}

const STAND_IN: &str = "#!/bin/bash\n# A stand-in for Chrome (#1110).\n\
while IFS= read -r -d '' msg <&3; do\n\
  id=$(printf '%s' \"$msg\" | sed -n 's/.*\"id\":\\([0-9]*\\).*/\\1/p')\n\
  printf '{\"id\":%s,\"result\":{}}\\0' \"$id\" >&4\n\
done\n";

/// **End to end** (LLD §4.1): the real binary, the real tool server with
/// the standard registry, the real host and a stand-in Chrome. agent-browser's
/// part is played here: read `DevToolsActivePort`, call, close.
#[tokio::test(flavor = "multi_thread")]
async fn the_harness_starts_a_chrome_for_the_turn_and_ends_it_with_the_hold() {
    std::env::set_var("VILAGO_IN_CONTAINER", "1");
    let root = vilago_core::test_support::scratch("launcher-e2e");
    let home = vilago_core::test_support::short_scratch();
    let bin_dir = home.join("chrome/chrome-1.2.3.4/chrome-linux64");
    std::fs::create_dir_all(&bin_dir).unwrap();
    std::fs::write(bin_dir.join("chrome"), STAND_IN).unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(
        bin_dir.join("chrome"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let (r2, h2) = (root.clone(), home.clone());
    let ctx: vilago_tools::CtxFn = Box::new(move || {
        let mut c =
            vilago_tools::ToolCtx::for_test(&r2, "j1", "c1", vilago_tools::Requester::Owner);
        c.home = h2.clone();
        c.turn = vilago_core::TurnId("t-e2e".into());
        c
    });
    let profile =
        vilago_tools::ToolCtx::for_test(&root, "j1", "c1", vilago_tools::Requester::Owner)
            .workspace
            .join(".tmp/agent-browser-chrome-e2e");
    std::fs::create_dir_all(&profile).unwrap();
    let session = std::sync::Arc::new(vilago_mcp::Session {
        registry: vilago_tools::Registry::standard(),
        ctx,
        observe: Box::new(|_, _, _| {}),
        repeats: Default::default(),
        near: None,
    });
    let server = vilago_mcp::Server::bind(root.join("sock/t.sock")).unwrap();
    let pointer = root.join("sock/t.current");
    server.endpoint().write_pointer(&pointer).unwrap();
    let stop = vilago_mcp::Stop::default();
    let s2 = stop.clone();
    std::thread::spawn(move || server.serve(session, s2));

    let child = launcher(
        Some(&pointer),
        &[
            &format!("--user-data-dir={}", profile.display()),
            "--headless=new",
        ],
    );
    let active = profile.join("DevToolsActivePort");
    let deadline = Instant::now() + WITHIN;
    while !active.exists() {
        assert!(Instant::now() < deadline, "no DevToolsActivePort");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let text = std::fs::read_to_string(&active).unwrap();
    let mut lines = text.lines();
    let (port, path) = (lines.next().unwrap(), lines.next().unwrap());
    let (mut ws, _) = tokio::time::timeout(
        WITHIN,
        tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}{path}")),
    )
    .await
    .expect("the relay answered")
    .unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::Text(
        json!({"id": 1, "method": "Browser.getVersion"}).to_string(),
    ))
    .await
    .unwrap();
    let got = tokio::time::timeout(WITHIN, ws.next())
        .await
        .expect("Chrome answered")
        .unwrap()
        .unwrap()
        .into_text()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&got).unwrap(),
        json!({"id": 1, "result": {}})
    );
    assert_eq!(vilago_browser::host::running(&home).len(), 1);
    // **Its Chrome is this agent's, in this turn** (the review of PR 1): a
    // message's turn id is the same for every agent that answers it.
    let turn = vilago_browser::host::running(&home)[0].turn.clone();
    assert!(
        turn.contains("yuki/j1") && turn.ends_with("t-e2e"),
        "{turn}"
    );
    // The launcher killed, as agent-browser ending kills it: its hold closes.
    drop(child);
    let deadline = Instant::now() + WITHIN;
    while !vilago_browser::host::running(&home).is_empty() {
        assert!(Instant::now() < deadline, "Chrome outlived its hold");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    stop.stop();
}
