//! **A local MCP server, run and confined** (Ponto step 10a2): a stand-in
//! server -- this test binary, run again as [`mcp_server_child`] -- started
//! as a connection's would be, behind a proxy that is only its pipe
//! (`proxy::Fake`), so each call's grant and its taking back are seen.

use super::*;
use serde_json::json;
use std::io::{BufRead as _, Write as _};

const CHILD: &str = "VILAGO_TEST_MCP_SERVER";
const WITHIN: Duration = Duration::from_secs(20);

fn yuki() -> HumanId {
    HumanId("yuki".into())
}

/// **The stand-in server**, when a test starts this binary as it:
/// `initialize`, a list of four tools, and each tool's answer. Otherwise
/// nothing.
#[test]
fn mcp_server_child() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let mut out = std::io::stdout().lock();
    // libtest's `test ... ` has no newline yet: the client passes the line
    // over, as it isn't a message.
    let _ = out.write_all(b"\n");
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let Ok(m) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if m["id"].is_null() {
            continue;
        }
        let result = match m["method"].as_str().unwrap_or("") {
            "initialize" if std::env::var_os("VILAGO_TEST_MCP_NO_START").is_some() => {
                std::process::exit(4)
            }
            "initialize" => json!({
                "protocolVersion": crate::mcp_remote::PROTOCOL,
                "serverInfo": {"name": "stand-in", "version": "1"},
                "capabilities": {"tools": {}},
            }),
            "tools/list" => json!({"tools": [
                {"name": "env", "annotations": {"readOnlyHint": true}},
                {"name": "probe", "annotations": {"readOnlyHint": true}},
                {"name": "sleep"},
                {"name": "die"},
                {"name": "fail"},
            ]}),
            "tools/call" if m["params"]["name"] == "fail" => {
                let no = json!({"jsonrpc": "2.0", "id": m["id"], "error": {
                    "code": -32000, "message": "no such note"}});
                let _ = writeln!(out, "{no}");
                let _ = out.flush();
                continue;
            }
            "tools/call" => {
                let text = match m["params"]["name"].as_str().unwrap_or("") {
                    "env" => json!({
                        "pid": std::process::id(),
                        "names": std::env::vars().map(|(k, _)| k).collect::<Vec<_>>(),
                        "HTTPS_PROXY": std::env::var("HTTPS_PROXY").unwrap_or_default(),
                        "NO_PROXY": std::env::var("NO_PROXY").unwrap_or_default(),
                        "HOME": std::env::var("HOME").unwrap_or_default(),
                        "API_KEY": std::env::var("API_KEY").unwrap_or_default(),
                        "cwd": std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_default(),
                    }),
                    "probe" => probe(&m["params"]["arguments"]),
                    "sleep" => {
                        std::thread::sleep(Duration::from_secs(60));
                        json!("slept")
                    }
                    _ => std::process::exit(3),
                };
                json!({"content": [{"type": "text", "text": text.to_string()}]})
            }
            _ => json!({}),
        };
        let _ = writeln!(
            out,
            "{}",
            json!({"jsonrpc": "2.0", "id": m["id"], "result": result})
        );
        let _ = out.flush();
    }
    std::process::exit(0);
}

/// **What the server can reach**, as an errno each, or "ok".
fn probe(args: &Value) -> Value {
    let errno = |r: std::io::Result<()>| match r {
        Ok(()) => "ok".to_string(),
        Err(e) => e.raw_os_error().map_or(e.to_string(), |n| n.to_string()),
    };
    let proxy = std::env::var("HTTPS_PROXY").unwrap_or_default();
    let port: u16 = proxy
        .rsplit(':')
        .next()
        .and_then(|p| p.parse().ok())
        .unwrap_or(0);
    let tcp = |p: u16| {
        errno(
            std::net::TcpStream::connect_timeout(
                &std::net::SocketAddr::from(([127, 0, 0, 1], p)),
                Duration::from_secs(2),
            )
            .map(|_| ()),
        )
    };
    let home = std::env::var("HOME").unwrap_or_default();
    let s = |k: &str| args[k].as_str().unwrap_or("").to_string();
    json!({
        "tcp_proxy": tcp(port),
        "tcp_other": tcp(port.wrapping_add(1)),
        "udp": errno(std::net::UdpSocket::bind("0.0.0.0:0").map(|_| ())),
        "write_data": errno(std::fs::write(Path::new(&home).join("note"), b"x")),
        "write_own": errno(std::fs::write(Path::new(&s("own")).join("note"), b"x")),
        "read_outside": errno(std::fs::read(s("outside")).map(|_| ())),
        "proc_other": errno(std::fs::read("/proc/1/cmdline").map(|_| ())),
        // **No listening** (j2's F4 on #1485): on a socket it never bound,
        // which would listen on every address.
        "listen": errno(listen_unbound()),
        // **The system's OpenSSL config, and only it** (Ponto step 10a4).
        "openssl_cnf": errno(std::fs::read("/etc/ssl/openssl.cnf").map(|_| ())),
        "etc_ssl": errno(std::fs::read_dir("/etc/ssl").map(|_| ())),
        // **Its files' limit** (j2's N3 on #1485): one past it doesn't grow.
        "big_file": errno(grown(&Path::new(&home).join("big"), FILE_MAX + 1)),
        "small_file": errno(grown(&Path::new(&home).join("small"), 1 << 20)),
    })
}

/// `listen()` on a TCP socket never bound.
fn listen_unbound() -> std::io::Result<()> {
    unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let r = libc::listen(fd, 4);
        let e = std::io::Error::last_os_error();
        libc::close(fd);
        if r == 0 {
            Ok(())
        } else {
            Err(e)
        }
    }
}

/// A file at `p`, made `len` long.
fn grown(p: &Path, len: u64) -> std::io::Result<()> {
    std::fs::File::create(p)?.set_len(len)
}

/// **A home with Yuki's connection `fake`**, a local server whose key goes
/// in `API_KEY`, started as this binary's [`mcp_server_child`], behind a
/// fake way out. And a file outside everything the server may read.
fn home_with_fake(tag: &str) -> (PathBuf, ponto::Connection, crate::proxy::Fake, PathBuf) {
    let home = vilago_core::test_support::scratch(tag);
    let fake = crate::proxy::Fake::on(&home);
    std::fs::create_dir_all(vilago_tools::proxy_trust_dir(&home)).unwrap();
    let d: Description = serde_json::from_value(json!({
        "id": "fake", "name": "Fake", "about": "",
        "kind": {"local_mcp": {
            "command": ["server"],
            "env": {"API_KEY": "{key}"},
            "reach": ["uploads.example.com:443"],
        }},
        "engine": "token", "hosts": ["api.example.com"],
        "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
        "terms": "not_checked", "origin": "by_hand"}))
    .unwrap();
    d.check().unwrap();
    let exe = std::env::current_exe().unwrap();
    crate::mcp_local::stand_ins(&home)
        .launch
        .lock()
        .unwrap()
        .insert(
            home.clone(),
            Launch {
                dir: exe.parent().unwrap().to_path_buf(),
                program: exe,
                args: vec![
                    "--exact".into(),
                    "mcp_local::tests::mcp_server_child".into(),
                    "--nocapture".into(),
                    "--test-threads=1".into(),
                ],
                runtime: vec![],
                env: vec![
                    ("API_KEY".into(), d.placeholder()),
                    (CHILD.into(), "1".into()),
                    // **One of the harness's own names, never given**: the
                    // way out stays the harness's.
                    ("HTTPS_PROXY".into(), "http://elsewhere.example:1".into()),
                ],
            },
        );
    let outside = home.join("outside.txt");
    std::fs::write(&outside, b"not the server's").unwrap();
    let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
    let secret = vilago_core::Secret::from("REAL-fake-key-0123456789");
    ponto::link(&cfg, &d, &secret, 1).unwrap();
    let c = ponto::load(&cfg)
        .connections
        .into_iter()
        .find(|c| c.description.id.as_str() == "fake")
        .expect("linked");
    (home, c, fake, outside)
}

/// Whether this kernel runs local servers at all: below ABI 9 the harness
/// refuses to start one ([`Server::start`]). Home is at 10, base at 11.
fn runs_here() -> bool {
    let abi = vilago_sandbox::abi_version();
    if abi < vilago_sandbox::ABI_RESOLVE_UNIX {
        eprintln!("skipped: Landlock ABI {abi} runs no local MCP server");
        return false;
    }
    true
}

async fn call_tool(
    home: &Path,
    c: &ponto::Connection,
    mode: CallMode,
    tool: &str,
    args: Value,
    within: Duration,
) -> Result<Value> {
    let called = call(home, &yuki(), c, mode, tool, &args, within).await?;
    Ok(serde_json::from_str(&called.text).unwrap_or(Value::String(called.text)))
}

/// **A server runs confined, with its values and nothing else** (the
/// design's "Running it"): the way out's port and no other, no UDP so no
/// DNS, its data directory and not its own, nothing outside, no other
/// process's `/proc`; its key's placeholder where `{key}` is, and none of
/// the harness's environment.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_runs_confined_with_its_values_and_nothing_else() {
    if !runs_here() {
        return;
    }
    let (home, c, _fake, outside) = home_with_fake("mcp-local-confined");
    let env = call_tool(&home, &c, CallMode::Reads, "env", json!({}), WITHIN)
        .await
        .unwrap();
    assert_eq!(env["API_KEY"], "vilago-secret:fake");
    assert!(
        env["HTTPS_PROXY"]
            .as_str()
            .unwrap()
            .starts_with("http://local.yuki.fake."),
        "{env}"
    );
    assert_eq!(env["NO_PROXY"], "", "nothing direct");
    let data = home.join("mcp/yuki/fake");
    assert_eq!(env["HOME"], data.display().to_string());
    assert_eq!(env["cwd"], data.display().to_string());
    let allowed = [
        "PATH",
        "HOME",
        "TMPDIR",
        "LANG",
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "NO_PROXY",
        "no_proxy",
        "NODE_USE_ENV_PROXY",
        "SSL_CERT_FILE",
        "REQUESTS_CA_BUNDLE",
        "CURL_CA_BUNDLE",
        "AWS_CA_BUNDLE",
        "GIT_SSL_CAINFO",
        "NODE_EXTRA_CA_CERTS",
        "API_KEY",
        CHILD,
    ];
    for n in env["names"].as_array().unwrap() {
        let n = n.as_str().unwrap();
        assert!(allowed.contains(&n), "{n} reached the server");
    }
    let own = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let p = call_tool(
        &home,
        &c,
        CallMode::Reads,
        "probe",
        json!({"own": own, "outside": outside}),
        WITHIN,
    )
    .await
    .unwrap();
    let refused = (libc::EACCES).to_string();
    assert_eq!(p["tcp_proxy"], (libc::ECONNREFUSED).to_string(), "{p}");
    assert_eq!(p["tcp_other"], refused, "{p}");
    assert_eq!(p["udp"], refused, "no DNS: {p}");
    assert_eq!(p["write_data"], "ok", "{p}");
    assert_eq!(p["write_own"], refused, "{p}");
    assert_eq!(p["read_outside"], refused, "{p}");
    assert_ne!(p["proc_other"], "ok", "{p}");
    assert_eq!(p["listen"], refused, "it listened: {p}");
    // **Node won't start without its OpenSSL config** (10a4), which is read
    // as itself, and not the folder its private keys are in.
    if Path::new("/etc/ssl/openssl.cnf").exists() {
        assert_eq!(p["openssl_cnf"], "ok", "{p}");
    } else {
        eprintln!("this host has no /etc/ssl/openssl.cnf: its grant isn't checked");
    }
    assert_eq!(p["etc_ssl"], refused, "{p}");
    assert_eq!(p["big_file"], (libc::EFBIG).to_string(), "{p}");
    assert_eq!(p["small_file"], "ok", "{p}");
    stop(&home, &yuki(), "fake");
}

/// **Each call has a grant of its own, taken back when it ends** (the
/// design's "The server's grant"): its listing reads only, a call carries
/// the mode it was given, to the hosts its description lists, and nothing
/// is granted between calls.
#[tokio::test(flavor = "multi_thread")]
async fn each_call_has_a_grant_of_its_own_taken_back_when_it_ends() {
    if !runs_here() {
        return;
    }
    let (home, c, mut fake, _) = home_with_fake("mcp-local-grants");
    call_tool(&home, &c, CallMode::Changes, "env", json!({}), WITHIN)
        .await
        .unwrap();
    let (grants, revoked) = fake.sent();
    assert_eq!(grants.len(), 2, "its listing's, then its call's");
    let turn = grants[0].turn.clone();
    assert!(turn.starts_with("local.yuki.fake."), "{turn}");
    assert!(grants
        .iter()
        .all(|g| g.turn == turn && g.allowed.is_empty()));
    assert_eq!(grants[0].call.as_ref().unwrap().mode, CallMode::Reads);
    let call = grants[1].call.as_ref().unwrap();
    assert_eq!(call.mode, CallMode::Changes);
    assert_eq!(
        call.reach,
        vec![HostPort {
            host: "uploads.example.com".into(),
            port: 443
        }]
    );
    assert!(!call.any_host);
    assert_eq!(grants[1].entries[0].hosts, ["api.example.com"]);
    assert_eq!(revoked, [turn.clone(), turn.clone()], "each taken back");
    // The next call: one grant, reading, and taken back.
    call_tool(&home, &c, CallMode::Reads, "env", json!({}), WITHIN)
        .await
        .unwrap();
    let (grants, revoked) = fake.sent();
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].call.as_ref().unwrap().mode, CallMode::Reads);
    assert_eq!(revoked, [turn]);
    stop(&home, &yuki(), "fake");
}

/// **A call it never answers ends its process, and its grant** (j2's B2
/// on #1477), so nothing it was doing runs on into the next call. The next
/// call starts it again, and that isn't counted as its dying.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_it_never_answers_ends_its_process_and_its_grant() {
    if !runs_here() {
        return;
    }
    let (home, c, mut fake, _) = home_with_fake("mcp-local-timeout");
    let env = call_tool(&home, &c, CallMode::Reads, "env", json!({}), WITHIN)
        .await
        .unwrap();
    let pid = env["pid"].as_u64().unwrap() as i32;
    let _ = fake.sent();
    let slow = call_tool(
        &home,
        &c,
        CallMode::Changes,
        "sleep",
        json!({}),
        Duration::from_millis(500),
    )
    .await;
    let why = format!("{:#}", slow.unwrap_err());
    assert!(why.contains("didn't answer tools/call"), "{why}");
    let (_, revoked) = fake.sent();
    assert_eq!(revoked.len(), 1, "its grant taken back");
    let gone = tokio::time::timeout(Duration::from_secs(10), async {
        while unsafe { libc::kill(pid, 0) } == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(gone.is_ok(), "its process {pid} still runs");
    for _ in 0..3 {
        let again = call_tool(&home, &c, CallMode::Reads, "env", json!({}), WITHIN)
            .await
            .unwrap();
        assert_ne!(again["pid"].as_u64().unwrap() as i32, pid);
        let _ = call_tool(
            &home,
            &c,
            CallMode::Reads,
            "sleep",
            json!({}),
            Duration::from_millis(200),
        )
        .await;
    }
    stop(&home, &yuki(), "fake");
}

/// **One that won't start isn't started again and again**: failing to
/// answer `initialize` counts as dying, so the third try is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_wont_start_isnt_started_again_and_again() {
    if !runs_here() {
        return;
    }
    let (home, c, _fake, _) = home_with_fake("mcp-local-no-start");
    crate::mcp_local::stand_ins(&home)
        .launch
        .lock()
        .unwrap()
        .get_mut(&home)
        .unwrap()
        .env
        .push(("VILAGO_TEST_MCP_NO_START".into(), "1".into()));
    for _ in 0..2 {
        let no = call_tool(&home, &c, CallMode::Reads, "env", json!({}), WITHIN).await;
        assert!(no.is_err());
    }
    let third = call_tool(&home, &c, CallMode::Reads, "env", json!({}), WITHIN).await;
    let why = format!("{:#}", third.unwrap_err());
    assert!(why.contains("stopped twice in the last minute"), "{why}");
    stop(&home, &yuki(), "fake");
}

/// **An error it answers with is its answer**: the call fails with its
/// words, and the server goes on, the same process.
#[tokio::test(flavor = "multi_thread")]
async fn an_error_it_answers_with_leaves_it_running() {
    if !runs_here() {
        return;
    }
    let (home, c, _fake, _) = home_with_fake("mcp-local-error");
    let pid = call_tool(&home, &c, CallMode::Reads, "env", json!({}), WITHIN)
        .await
        .unwrap()["pid"]
        .clone();
    for _ in 0..3 {
        let no = call_tool(&home, &c, CallMode::Reads, "fail", json!({}), WITHIN).await;
        let why = format!("{:#}", no.unwrap_err());
        assert!(why.contains("no such note"), "{why}");
    }
    let again = call_tool(&home, &c, CallMode::Reads, "env", json!({}), WITHIN)
        .await
        .unwrap();
    assert_eq!(again["pid"], pid, "the same process");
    stop(&home, &yuki(), "fake");
}

/// **One that died twice in the last minute isn't started a third time**,
/// saying so.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_died_twice_in_a_minute_isnt_started_again() {
    if !runs_here() {
        return;
    }
    let (home, c, _fake, _) = home_with_fake("mcp-local-deaths");
    for _ in 0..2 {
        let died = call_tool(&home, &c, CallMode::Reads, "die", json!({}), WITHIN).await;
        assert!(died.is_err());
    }
    let third = call_tool(&home, &c, CallMode::Reads, "env", json!({}), WITHIN).await;
    let why = format!("{:#}", third.unwrap_err());
    assert!(why.contains("stopped twice in the last minute"), "{why}");
    stop(&home, &yuki(), "fake");
}

/// **What it lists is kept, and a list its person hasn't approved stops
/// the call**: the first list is approved as it's linked; one that
/// differs after a restart isn't.
#[tokio::test(flavor = "multi_thread")]
async fn a_list_its_person_hasnt_approved_stops_the_call() {
    if !runs_here() {
        return;
    }
    let (home, c, _fake, _) = home_with_fake("mcp-local-pin");
    // Another list approved before: the stand-in's differs.
    let other = crate::mcp_remote::RemoteTool {
        name: "other".into(),
        description: String::new(),
        schema: json!({"type": "object"}),
        read_only: true,
        destructive: false,
    };
    crate::mcp_adopt::listed(&home, &yuki(), &c.description, vec![other], 1).unwrap();
    let refused = call_tool(&home, &c, CallMode::Reads, "env", json!({}), WITHIN).await;
    let why = format!("{:#}", refused.unwrap_err());
    assert!(why.contains("lists other tools now"), "{why}");
    let k = crate::mcp_adopt::kept(&home, &yuki(), "fake").unwrap();
    assert!(!k.approved());
    assert_eq!(
        k.tools.len(),
        5,
        "the list it gave is kept, to be asked about"
    );
    stop(&home, &yuki(), "fake");
}

/// **Its stderr goes to the log cut short**: a long line kept to its first
/// [`LINE_KEPT`] bytes, control characters out, and past
/// [`STDERR_LINES`] in a minute the rest passed over.
#[tokio::test]
async fn its_stderr_goes_to_the_log_cut_short() {
    let (mut w, r) = tokio::io::duplex(1 << 16);
    let said = Arc::new(Mutex::new(Vec::<String>::new()));
    let s = said.clone();
    let log = Said::new(move |l| s.lock().unwrap().push(l));
    let reading = tokio::spawn(log_stderr(r, log.clone()));
    use tokio::io::AsyncWriteExt as _;
    let long = format!("{}\x1b[2J\n", "e".repeat(10 * 1024 * 1024));
    w.write_all(long.as_bytes()).await.unwrap();
    for i in 0..(STDERR_LINES + 5) {
        w.write_all(format!("line {i}\n").as_bytes()).await.unwrap();
    }
    drop(w);
    tokio::time::timeout(WITHIN, reading)
        .await
        .expect("read in time")
        .unwrap();
    // **One limit for all it says** (j2's N1 on #1485): its stdout's lines
    // past it are passed over too.
    log.say("a stray line on its stdout".into());
    let said = said.lock().unwrap().clone();
    assert_eq!(said[0], "e".repeat(LINE_KEPT));
    assert_eq!(said.len(), STDERR_LINES, "the rest passed over");
    assert_eq!(said[1], "line 0");
    assert!(!said.iter().any(|l| l.contains("stray")), "{said:?}");
}

/// **The limit is shared, and counts what it passed over** (j2's N1 on
/// #1485): what its stdout says counts against its stderr's lines, and the
/// minute after says how many went unsaid.
#[test]
fn what_a_server_says_shares_one_limit() {
    let said = Arc::new(Mutex::new(Vec::<String>::new()));
    let s = said.clone();
    let log = Said::new(move |l| s.lock().unwrap().push(l));
    for i in 0..STDERR_LINES {
        log.say(format!("stdout {i}"));
    }
    log.say("one too many".into());
    log.say("and another".into());
    assert_eq!(said.lock().unwrap().len(), STDERR_LINES);
    log.0.lock().unwrap().minute -= Duration::from_secs(61);
    log.say("a new minute".into());
    let said = said.lock().unwrap().clone();
    assert_eq!(said[STDERR_LINES], "2 more of its lines passed over");
    assert_eq!(said[STDERR_LINES + 1], "a new minute");
}

/// **Disconnect removes its data directory, following nothing planted in
/// it**: a link to a file outside is unlinked, never followed, and the
/// file stays.
#[tokio::test(flavor = "multi_thread")]
async fn disconnect_removes_its_data_and_follows_no_link_in_it() {
    if !runs_here() {
        return;
    }
    let (home, c, _fake, outside) = home_with_fake("mcp-local-disconnect");
    call_tool(&home, &c, CallMode::Reads, "env", json!({}), WITHIN)
        .await
        .unwrap();
    let data = home.join("mcp/yuki/fake");
    std::fs::create_dir_all(data.join("deep/er")).unwrap();
    std::fs::write(data.join("deep/er/notes.json"), b"{}").unwrap();
    std::os::unix::fs::symlink(&outside, data.join("deep/to-outside")).unwrap();
    std::os::unix::fs::symlink(home.join("mcp-servers"), data.join("to-installs")).unwrap();
    crate::mcp_adopt::forget(&home, &yuki(), "fake");
    assert!(!data.exists(), "its data directory is gone");
    assert_eq!(std::fs::read(&outside).unwrap(), b"not the server's");
    assert!(
        home.join("mcp/yuki").exists(),
        "only its own directory went"
    );
}

/// Its server's pid, while one runs.
fn pid_now(home: &Path, id: &str) -> Option<u32> {
    places(home)
        .pool
        .lock()
        .unwrap()
        .iter()
        .filter(|(k, _)| k.0 == home && k.2 == id)
        .find_map(|(_, p)| {
            p.slot
                .try_lock()
                .ok()
                .and_then(|s| s.server.as_ref().map(Server::pid))
        })
}

/// Waits until `pid` has gone, or fails.
async fn gone(pid: i32) {
    let ended = tokio::time::timeout(Duration::from_secs(10), async {
        while unsafe { libc::kill(pid, 0) } == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(ended.is_ok(), "its process {pid} still runs");
}

/// **An idle server stops on its own timer, alone on its install** (j2's
/// F1 on #1485): nobody else's use is needed. One used again since isn't
/// stopped by the timer an earlier use set.
#[tokio::test(flavor = "multi_thread")]
async fn an_idle_server_stops_on_a_timer_even_alone() {
    if !runs_here() {
        return;
    }
    let (home, c, _fake, _) = home_with_fake("mcp-local-idle");
    crate::mcp_local::stand_ins(&home)
        .idle
        .lock()
        .unwrap()
        .insert(home.clone(), Duration::from_secs(2));
    let pid = |v: &Value| v["pid"].as_u64().unwrap() as i32;
    let first = call_tool(&home, &c, CallMode::Reads, "env", json!({}), WITHIN)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let again = call_tool(&home, &c, CallMode::Reads, "env", json!({}), WITHIN)
        .await
        .unwrap();
    assert_eq!(pid(&again), pid(&first));
    // Past the first use's timer, not the second's.
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(
        pid_now(&home, "fake"),
        Some(pid(&first) as u32),
        "stopped though it was used since"
    );
    gone(pid(&first)).await;
    assert_eq!(pid_now(&home, "fake"), None);
    stop(&home, &yuki(), "fake");
}

/// **A call that stops on its list still leaves an idle timer** (j2's nit
/// on #1485): a server it started, whose list its person hasn't approved,
/// stops on its own though no call ran on it.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_that_stops_on_its_list_still_leaves_an_idle_timer() {
    if !runs_here() {
        return;
    }
    let (home, c, _fake, _) = home_with_fake("mcp-local-idle-list");
    crate::mcp_local::stand_ins(&home)
        .idle
        .lock()
        .unwrap()
        .insert(home.clone(), Duration::from_secs(2));
    let other = crate::mcp_remote::RemoteTool {
        name: "other".into(),
        description: String::new(),
        schema: json!({"type": "object"}),
        read_only: true,
        destructive: false,
    };
    crate::mcp_adopt::listed(&home, &yuki(), &c.description, vec![other], 1).unwrap();
    let refused = call_tool(&home, &c, CallMode::Reads, "env", json!({}), WITHIN).await;
    let why = format!("{:#}", refused.unwrap_err());
    assert!(why.contains("lists other tools now"), "{why}");
    let pid = pid_now(&home, "fake").expect("started, and left running");
    gone(pid as i32).await;
    assert_eq!(pid_now(&home, "fake"), None);
    stop(&home, &yuki(), "fake");
}

/// **A way out that moves takes its servers with it** (j2's F2 on #1485):
/// one started behind the old one is ended, and the next call starts it
/// behind the new one, its port its sandbox's and its `HTTPS_PROXY`'s.
/// That isn't its dying: moved twice, it's started twice.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_behind_a_way_out_that_moved_starts_again_behind_the_new_one() {
    if !runs_here() {
        return;
    }
    let (home, c, _fake, _) = home_with_fake("mcp-local-moved");
    let env = call_tool(&home, &c, CallMode::Reads, "env", json!({}), WITHIN)
        .await
        .unwrap();
    let mut pid = env["pid"].as_u64().unwrap() as i32;
    let mut ways = Vec::new();
    for port in [4712u16, 4713] {
        ways.push(crate::proxy::Fake::on_at(&home, port));
        let env = call_tool(&home, &c, CallMode::Reads, "env", json!({}), WITHIN)
            .await
            .unwrap();
        let now = env["pid"].as_u64().unwrap() as i32;
        assert_ne!(now, pid, "the server behind the old way out was kept");
        assert!(
            env["HTTPS_PROXY"]
                .as_str()
                .unwrap()
                .ends_with(&format!("@127.0.0.1:{port}")),
            "{env}"
        );
        gone(pid).await;
        pid = now;
    }
    stop(&home, &yuki(), "fake");
}

/// **Disconnect during a call ends it, and its server, first** (j2's N4 on
/// #1485): the call fails at once, saying so, its process is gone, and
/// then its data directory is removed.
#[tokio::test(flavor = "multi_thread")]
async fn disconnect_during_a_call_ends_it_then_removes_its_data() {
    if !runs_here() {
        return;
    }
    let (home, c, _fake, _) = home_with_fake("mcp-local-disconnect-busy");
    let env = call_tool(&home, &c, CallMode::Reads, "env", json!({}), WITHIN)
        .await
        .unwrap();
    let pid = env["pid"].as_u64().unwrap() as i32;
    let (h, c2) = (home.clone(), c.clone());
    let sleeping = tokio::spawn(async move {
        call_tool(
            &h,
            &c2,
            CallMode::Changes,
            "sleep",
            json!({}),
            Duration::from_secs(30),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let data = home.join("mcp/yuki/fake");
    assert!(data.is_dir());
    stop(&home, &yuki(), "fake");
    let called = tokio::time::timeout(Duration::from_secs(10), sleeping)
        .await
        .expect("the call ended at once")
        .unwrap();
    let why = format!("{:#}", called.unwrap_err());
    assert!(why.contains("disconnected during the call"), "{why}");
    gone(pid).await;
    let removed = tokio::time::timeout(Duration::from_secs(10), async {
        while data.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(removed.is_ok(), "its data directory is left");
}

/// **An update's listing server ended, and only it** (j2's N1 on #1497):
/// the place for that description and key goes, its process with it; the
/// same connection's place under another key is left.
#[tokio::test(flavor = "multi_thread")]
async fn ending_one_server_ends_only_its_description_and_keys() {
    if !runs_here() {
        return;
    }
    let (home, c, _fake, _) = home_with_fake("mcp-local-end-one");
    let env = call_tool(&home, &c, CallMode::Reads, "env", json!({}), WITHIN)
        .await
        .unwrap();
    let pid = env["pid"].as_u64().unwrap() as i32;
    // **Its place held elsewhere too**, as in `end_then`'s test.
    let held: Vec<Arc<Place>> = places(&home)
        .pool
        .lock()
        .unwrap()
        .iter()
        .filter(|(k, _)| k.0 == home && k.2 == "fake")
        .map(|(_, p)| p.clone())
        .collect();
    assert_eq!(held.len(), 1);
    end_one(
        &home,
        &yuki(),
        &c.description,
        &vilago_core::Secret::from("another-0123456789abcdef"),
    );
    assert_eq!(
        pid_now(&home, "fake"),
        Some(pid as u32),
        "another key's ended it"
    );
    end_one(&home, &yuki(), &c.description, &c.secret);
    gone(pid).await;
    assert_eq!(pid_now(&home, "fake"), None);
    drop(held);
    stop(&home, &yuki(), "fake");
}

/// **Back's end, then its folder** (Ponto step 10b5): [`end_then`] ends the
/// connection's server, then does what follows, and removes nothing itself,
/// its data least of all.
#[tokio::test(flavor = "multi_thread")]
async fn ending_its_server_then_does_what_follows_and_removes_nothing() {
    if !runs_here() {
        return;
    }
    let (home, c, _fake, _) = home_with_fake("mcp-local-end-then");
    let env = call_tool(&home, &c, CallMode::Reads, "env", json!({}), WITHIN)
        .await
        .unwrap();
    let pid = env["pid"].as_u64().unwrap() as i32;
    // **Its place held elsewhere too**, as a call starting on it or another
    // connection's look at the pool holds it: ended all the same.
    let held: Vec<Arc<Place>> = places(&home)
        .pool
        .lock()
        .unwrap()
        .iter()
        .filter(|(k, _)| k.0 == home && k.2 == "fake")
        .map(|(_, p)| p.clone())
        .collect();
    assert_eq!(held.len(), 1);
    let (tx, rx) = std::sync::mpsc::channel();
    end_then(&home, &yuki(), "fake", move || tx.send(()).unwrap());
    rx.recv_timeout(Duration::from_secs(10))
        .expect("what follows was done");
    gone(pid).await;
    drop(held);
    assert_eq!(pid_now(&home, "fake"), None);
    assert!(home.join("mcp/yuki/fake").is_dir(), "its data was removed");
    stop(&home, &yuki(), "fake");
}

/// **Which servers stop**: those idle past the limit, and past the most
/// that run, the ones idle longest, leaving room for one more.
#[test]
fn idle_servers_stop_and_past_the_most_the_longest_idle() {
    let now = Instant::now() + Duration::from_secs(3600);
    let ago = |s: u64| now - Duration::from_secs(s);
    let idle = Duration::from_secs(600);
    assert_eq!(stopping(&[ago(10), ago(601)], now, idle, 8), [1]);
    assert!(stopping(&[ago(10), ago(599)], now, idle, 8).is_empty());
    // Three running, at most three: the longest idle goes.
    assert_eq!(stopping(&[ago(5), ago(50), ago(20)], now, idle, 3), [1]);
    // One idle out already makes room.
    assert_eq!(stopping(&[ago(5), ago(700), ago(20)], now, idle, 3), [1]);
}

/// **A connection's server starts from its own directory**, `{key}`
/// wherever it's named made its placeholder.
#[test]
fn a_connections_server_starts_from_its_own_directory_with_its_placeholder() {
    let home = vilago_core::test_support::scratch("mcp-local-launch");
    let d: Description = serde_json::from_value(json!({
        "id": "notes", "name": "Notes", "about": "",
        "kind": {"local_mcp": {
            "command": ["bin/notes-mcp", "--token", "{key}", "--verbose"],
            "env": {"NOTES_KEY": "Bearer {key}", "NOTES_DIR": "notes"},
        }},
        "engine": "token", "hosts": ["api.notes.example"],
        "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
        "terms": "not_checked", "origin": "by_hand"}))
    .unwrap();
    let l = launch_of(&home, &yuki(), &d).unwrap();
    assert_eq!(l.dir, home.join("mcp-servers/yuki/notes"));
    assert_eq!(l.program, home.join("mcp-servers/yuki/notes/bin/notes-mcp"));
    assert_eq!(l.args, ["--token", "vilago-secret:notes", "--verbose"]);
    assert!(l.env.contains(&(
        "NOTES_KEY".to_string(),
        "Bearer vilago-secret:notes".to_string()
    )));
    assert!(l
        .env
        .contains(&("NOTES_DIR".to_string(), "notes".to_string())));
}

/// **A server that takes no key reaches its hosts by its call** (Ponto
/// step 10c2): it has no key's entry to carry them, so they're its call's
/// to reach, on 443, beside what its description lists. One that takes a
/// key reaches them through its key's entry, as before.
#[test]
fn a_server_that_takes_no_key_reaches_its_hosts_by_its_call() {
    let (_, c, _fake, _) = home_with_fake("mcp-local-keyless-call");
    let keyed = call_of(&c.description, CallMode::Reads);
    assert!(!keyed.reach.iter().any(|r| r.host == "api.example.com"));
    let mut d = c.description.clone();
    if let Kind::LocalMcp { env, reach, .. } = &mut d.kind {
        env.clear();
        *reach = vec!["uploads.example.com:8443".into()];
    }
    assert!(d.keyless());
    let call = call_of(&d, CallMode::Reads);
    let reach: Vec<(String, u16)> = call
        .reach
        .iter()
        .map(|r| (r.host.clone(), r.port))
        .collect();
    assert_eq!(
        reach,
        [
            ("uploads.example.com".to_string(), 8443),
            ("api.example.com".to_string(), 443)
        ]
    );
    d.hosts.clear();
    assert_eq!(
        call_of(&d, CallMode::Reads).reach.len(),
        1,
        "with none named, only what it lists"
    );
}

/// **A listed server's call carries its reads** (Ponto 10d): Firecrawl's
/// map as a read, and its search by its keys, from today's catalog, in a
/// grant the way out takes. None where its hosts aren't the listed ones,
/// nor for a server not listed with reads, nor one that takes no key.
#[test]
fn a_listed_servers_call_carries_its_reads() {
    let (_, c, _fake, _) = home_with_fake("mcp-local-reads");
    let secret = vilago_core::Secret::from("REAL-fake-key-0123456789");
    let mut d = c.description.clone();
    d.hosts = vec![ponto::Host::parse("api.firecrawl.dev").unwrap()];
    if let Kind::LocalMcp { binary, .. } = &mut d.kind {
        *binary = Some(ponto::Binary {
            tool: "npm:firecrawl-mcp".into(),
            version: "3.36.0".into(),
        });
    }
    let entries = call_entries(&d, &secret);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].reads, ["POST /v2/map"]);
    assert_eq!(
        entries[0].reads_with_keys,
        [vilago_proxy::KeyedRead {
            route: "POST /v2/search".into(),
            keys: ponto::catalog::FIRECRAWL_SEARCH_KEYS
                .iter()
                .map(|k| k.to_string())
                .collect(),
        }]
    );
    vilago_proxy::check_grant(&Grant {
        turn: "mcp.yuki.firecrawl".into(),
        secret: Secret::new("0123456789abcdef0123456789abcdef"),
        entries,
        allowed: vec![],
        pasted: Vec::new(),
        call: Some(call_of(&d, CallMode::Reads)),
    })
    .unwrap();
    // **Not where it isn't the server they were measured on.**
    let mut more = d.clone();
    more.hosts.push(ponto::Host::parse("example.com").unwrap());
    let e = call_entries(&more, &secret);
    assert!(e[0].reads.is_empty() && e[0].reads_with_keys.is_empty());
    let e = call_entries(&c.description, &secret);
    assert!(e[0].reads.is_empty() && e[0].reads_with_keys.is_empty());
    let mut keyless = d.clone();
    if let Kind::LocalMcp { env, .. } = &mut keyless.kind {
        env.clear();
    }
    assert!(call_entries(&keyless, &secret).is_empty());
}
