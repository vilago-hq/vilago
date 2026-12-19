//! The host (#1110 LLD §4.1-4.3) against a stand-in Chrome. The stand-in
//! writes what it can reach into its temp folder, then answers each
//! DevTools call on fd 3 with `{"id":N,"result":{}}` on fd 4, as Chrome does
//! on `--remote-debugging-pipe`. Needs Landlock (ABI 4+), as the gate's
//! bookworm has on home.

use futures::{SinkExt as _, StreamExt as _};
use serde_json::{json, Value};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;
use vilago_browser::host::{self, Asked};

const STAND_IN: &str = r#"#!/bin/bash
# A stand-in for Chrome (#1110 tests).
here=$(dirname "$0")
t=$TMPDIR
tr '\0' '\n' < /proc/$$/environ | cut -d= -f1 | sort | tr '\n' ' ' > "$t/env"
ls -l /proc/$$/fd > "$t/fds" 2>&1
if cat "$(cat "$here/probe-path")" >/dev/null 2>&1; then echo yes; else echo no; fi > "$t/workspace"
if cat /proc/$PPID/environ >/dev/null 2>&1; then echo yes; else echo no; fi > "$t/parent"
printf '%s\n' "$@" > "$t/args"
while IFS= read -r -d '' msg <&3; do
  id=$(printf '%s' "$msg" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  printf '{"id":%s,"result":{}}\0' "$id" >&4
done
"#;

/// A home with a fresh stand-in copy, and an agent's workspace with the
/// profile folder agent-browser would have made, and a secret in it.
fn setup(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let root = vilago_core::test_support::scratch(name);
    let home = vilago_core::test_support::short_scratch();
    let dir = home.join("chrome/chrome-1.2.3.4/chrome-linux64");
    std::fs::create_dir_all(&dir).unwrap();
    let bin = dir.join("chrome");
    std::fs::write(&bin, STAND_IN).unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let ws = root.join("j1/workspace");
    let profile = ws.join(".tmp/agent-browser-chrome-1");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(ws.join("secret"), "SECRET").unwrap();
    std::fs::write(
        dir.join("probe-path"),
        ws.join("secret").display().to_string(),
    )
    .unwrap();
    (home, ws, profile)
}

fn agent_args(profile: &Path) -> Vec<String> {
    vec![
        format!("--user-data-dir={}", profile.display()),
        "--headless=new".into(),
        "--remote-debugging-port=0".into(),
        "--no-sandbox".into(),
    ]
}

/// The one Chrome's temp folder, and a probe it wrote there, once written.
fn probe(home: &Path, what: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(dir) = std::fs::read_dir(home.join("run/chrome"))
            .ok()
            .and_then(|mut d| d.next())
        {
            if let Ok(s) = std::fs::read_to_string(dir.unwrap().path().join("t").join(what)) {
                if !s.is_empty() {
                    return s;
                }
            }
        }
        assert!(Instant::now() < deadline, "no {what} probe");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn until(what: &str, mut ok: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ok() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// **No wait here is unbounded**: a Chrome that never answers fails its test
/// within this, instead of holding the gate.
const WITHIN: Duration = Duration::from_secs(20);

/// `f`, failing the test if it hasn't finished within [`WITHIN`].
async fn within<F: std::future::Future>(f: F) -> F::Output {
    tokio::time::timeout(WITHIN, f)
        .await
        .expect("no answer within WITHIN")
}

fn alive(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

fn start(home: &Path, ws: &Path, profile: &Path, turn: &str) -> host::Started {
    host::start(
        home,
        Asked {
            instance: "j1",
            turn,
            workspace: ws,
            chrome_args: &agent_args(profile),
        },
    )
    .unwrap()
}

#[tokio::test]
async fn a_started_chrome_answers_through_the_relay() {
    let (home, ws, profile) = setup("host-answers");
    let s = start(&home, &ws, &profile, "t1");
    let active = std::fs::read_to_string(profile.join("DevToolsActivePort")).unwrap();
    let mut lines = active.lines();
    assert_eq!(lines.next().unwrap(), s.port.to_string());
    let path = lines.next().unwrap();
    assert!(
        path.starts_with("/devtools/browser/") && path.len() == 18 + 32,
        "{path}"
    );
    let (mut ws_, _) = within(tokio_tungstenite::connect_async(format!(
        "ws://127.0.0.1:{}{path}",
        s.port
    )))
    .await
    .unwrap();
    ws_.send(Message::Text(
        json!({"id": 4, "method": "Browser.getVersion"}).to_string(),
    ))
    .await
    .unwrap();
    let a: Value = loop {
        if let Message::Text(t) = within(ws_.next()).await.unwrap().unwrap() {
            break serde_json::from_str(&t).unwrap();
        }
    };
    assert_eq!(a, json!({"id": 4, "result": {}}));
    host::end_turn(&home, "t1");
}

#[test]
fn chromes_environment_is_its_own_names_and_nothing_of_the_harnesss() {
    std::env::set_var("VILAGO_TEST_1110_SECRET", "LEAK");
    let (home, ws, profile) = setup("host-env");
    start(&home, &ws, &profile, "t1");
    let env = probe(&home, "env");
    assert_eq!(
        env.split_whitespace().collect::<Vec<_>>(),
        [
            "HOME",
            "PATH",
            "TMPDIR",
            "XDG_CACHE_HOME",
            "XDG_CONFIG_HOME"
        ]
    );
    host::end_turn(&home, "t1");
}

#[test]
fn chrome_cant_read_the_agents_workspace_or_the_harnesss_environment() {
    let (home, ws, profile) = setup("host-reach");
    start(&home, &ws, &profile, "t1");
    assert_eq!(probe(&home, "workspace").trim(), "no");
    assert_eq!(probe(&home, "parent").trim(), "no");
    host::end_turn(&home, "t1");
}

/// **Its pipes on 3 and 4, and nothing else of the harness's** (LLD §4.3):
/// above 2 only the two pipes, and bash's own copy of its script.
#[test]
fn chrome_holds_its_two_pipes_and_nothing_else() {
    let (home, ws, profile) = setup("host-fds");
    start(&home, &ws, &profile, "t1");
    let fds = probe(&home, "fds");
    let mut seen = Vec::new();
    for line in fds.lines().filter(|l| l.contains(" -> ")) {
        let (left, target) = line.split_once(" -> ").unwrap();
        let fd: u32 = left.rsplit(' ').next().unwrap().parse().unwrap();
        match fd {
            0..=2 => {}
            3 | 4 => assert!(target.starts_with("pipe:"), "{line}"),
            _ => assert!(
                target.ends_with("chrome-linux64/chrome"),
                "an fd the harness held: {line}"
            ),
        }
        seen.push(fd);
    }
    assert!(seen.contains(&3) && seen.contains(&4), "{fds}");
    host::end_turn(&home, "t1");
}

#[test]
fn chrome_is_given_the_pipe_its_own_profile_and_no_port() {
    let (home, ws, profile) = setup("host-args");
    start(&home, &ws, &profile, "t1");
    let args = probe(&home, "args");
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(args[..2], ["--remote-debugging-pipe", "--no-sandbox"]);
    assert!(
        args[2].starts_with(&format!(
            "--user-data-dir={}",
            home.join("run/chrome").display()
        )),
        "{args:?}"
    );
    assert!(args.contains(&"--headless=new"));
    assert!(!args
        .iter()
        .any(|a| a.starts_with("--remote-debugging-port")));
    assert_eq!(args.iter().filter(|a| **a == "--no-sandbox").count(), 1);
    host::end_turn(&home, "t1");
}

/// **Chrome is started as a person's Chrome of its version** (#t71:
/// GameChanger's API answered a signed-in headless Chrome 403): the user
/// agent of the copy that runs, and `navigator.webdriver` off, each its own
/// argument, and no `HeadlessChrome` for a site to see.
#[test]
fn chrome_is_started_as_a_persons_chrome_of_its_version() {
    let (home, ws, profile) = setup("host-persons");
    start(&home, &ws, &profile, "t1");
    let args = probe(&home, "args");
    let args: Vec<&str> = args.lines().collect();
    assert!(
        args.contains(
            &"--user-agent=Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
              Chrome/1.0.0.0 Safari/537.36"
        ),
        "{args:?}"
    );
    assert!(
        args.contains(&"--disable-blink-features=AutomationControlled"),
        "{args:?}"
    );
    assert!(
        !args.iter().any(|a| a.contains("HeadlessChrome")),
        "{args:?}"
    );
    host::end_turn(&home, "t1");
}

#[test]
fn ending_a_turn_ends_only_its_own_chromes() {
    let (home, ws, profile) = setup("host-turns");
    for turn in ["a", "a", "b"] {
        start(&home, &ws, &profile, turn);
    }
    let pids: Vec<(String, i32)> = host::running(&home)
        .into_iter()
        .map(|r| (r.turn, r.pid))
        .collect();
    assert_eq!(pids.len(), 3);
    host::end_turn(&home, "a");
    until("turn a's Chromes end", || {
        host::running(&home).iter().all(|r| r.turn == "b")
    });
    for (turn, pid) in &pids {
        if turn == "a" {
            until("its process is gone", || !alive(*pid));
        }
    }
    assert_eq!(host::running(&home).len(), 1);
    // The guard a turn's `Started` holds ends the rest when it's dropped.
    drop(host::EndTurn {
        home: home.clone(),
        turn: "b".into(),
    });
    until("turn b's Chrome ends", || host::running(&home).is_empty());
}

#[test]
fn closing_the_hold_ends_chrome_and_its_folders() {
    let (home, ws, profile) = setup("host-hold");
    let s = start(&home, &ws, &profile, "t1");
    let mut h = std::net::TcpStream::connect(("127.0.0.1", s.port)).unwrap();
    h.set_read_timeout(Some(WITHIN)).unwrap();
    write!(h, "GET /vilago/hold/{} HTTP/1.1\r\nHost: x\r\n\r\n", s.hold).unwrap();
    let mut ok = [0u8; 15];
    h.read_exact(&mut ok).unwrap();
    let pid = host::running(&home)[0].pid;
    drop(h);
    until("Chrome ends", || {
        host::running(&home).is_empty() && !alive(pid)
    });
    until("its folders go", || {
        std::fs::read_dir(home.join("run/chrome"))
            .unwrap()
            .next()
            .is_none()
    });
}

#[test]
fn a_chrome_that_dies_is_cleaned_up() {
    let (home, ws, profile) = setup("host-dies");
    let s = start(&home, &ws, &profile, "t1");
    let mut h = std::net::TcpStream::connect(("127.0.0.1", s.port)).unwrap();
    h.set_read_timeout(Some(WITHIN)).unwrap();
    write!(h, "GET /vilago/hold/{} HTTP/1.1\r\nHost: x\r\n\r\n", s.hold).unwrap();
    // Held first, as the launcher is before Chrome can die under it.
    let mut ok = [0u8; 15];
    h.read_exact(&mut ok).unwrap();
    assert_eq!(&ok, b"HTTP/1.1 200 OK");
    let pid = host::running(&home)[0].pid;
    unsafe { libc::kill(pid, libc::SIGKILL) };
    until("its entry goes", || host::running(&home).is_empty());
    until("its folders go", || {
        std::fs::read_dir(home.join("run/chrome"))
            .unwrap()
            .next()
            .is_none()
    });
    // And the hold closes, so the launcher learns Chrome ended.
    let mut rest = Vec::new();
    assert!(
        h.read_to_end(&mut rest).is_ok(),
        "the hold closed when Chrome died"
    );
}

#[test]
fn a_fourth_chrome_in_one_turn_is_refused() {
    let (home, ws, profile) = setup("host-cap");
    for _ in 0..host::MAX_PER_TURN {
        start(&home, &ws, &profile, "t1");
    }
    let e = host::start(
        &home,
        Asked {
            instance: "j1",
            turn: "t1",
            workspace: &ws,
            chrome_args: &agent_args(&profile),
        },
    )
    .unwrap_err();
    assert!(format!("{e:#}").contains("agent-browser close"), "{e:#}");
    host::end_turn(&home, "t1");
}

#[test]
fn a_profile_outside_the_workspace_or_an_argument_that_runs_a_program_starts_nothing() {
    let (home, ws, _) = setup("host-refused");
    let elsewhere = vilago_core::test_support::scratch("host-refused-elsewhere");
    let e = host::start(
        &home,
        Asked {
            instance: "j1",
            turn: "t1",
            workspace: &ws,
            chrome_args: &agent_args(&elsewhere),
        },
    )
    .unwrap_err();
    assert!(
        format!("{e:#}").contains("outside the agent's workspace"),
        "{e:#}"
    );
    let mut a = agent_args(&ws.join(".tmp/agent-browser-chrome-1"));
    a.push("--renderer-cmd-prefix=/bin/sh".into());
    let e = host::start(
        &home,
        Asked {
            instance: "j1",
            turn: "t1",
            workspace: &ws,
            chrome_args: &a,
        },
    )
    .unwrap_err();
    assert!(format!("{e:#}").contains("--renderer-cmd-prefix"), "{e:#}");
    assert!(host::running(&home).is_empty());
    assert!(
        !home.join("run/chrome").exists()
            || std::fs::read_dir(home.join("run/chrome"))
                .unwrap()
                .next()
                .is_none()
    );
}

#[test]
fn boot_removes_what_a_previous_run_left() {
    let (home, _, _) = setup("host-sweep");
    std::fs::create_dir_all(home.join("run/chrome/deadbeef/p")).unwrap();
    host::sweep(&home);
    assert!(!home.join("run/chrome").exists());
    assert!(
        home.join("chrome/chrome-1.2.3.4").exists(),
        "the copy stays"
    );
}

/// **The harness never goes through a link in the agent's path** (the
/// review of PR 1): it runs outside every sandbox, and an agent can swap
/// any folder in its workspace for a link at any moment. A profile reached
/// through one, even one that stays in the workspace, starts nothing, and
/// nothing is written where it points.
#[test]
fn a_profile_reached_through_a_link_starts_nothing() {
    let (home, ws, profile) = setup("host-link");
    std::os::unix::fs::symlink(&profile, ws.join("link")).unwrap();
    std::os::unix::fs::symlink(ws.join(".tmp"), ws.join("tmp-link")).unwrap();
    for through in [ws.join("link"), ws.join("tmp-link/agent-browser-chrome-1")] {
        let e = host::start(
            &home,
            Asked {
                instance: "j1",
                turn: "t1",
                workspace: &ws,
                chrome_args: &agent_args(&through),
            },
        )
        .unwrap_err();
        assert!(format!("{e:#}").contains("a link"), "{e:#}");
    }
    assert!(!profile.join("DevToolsActivePort").exists());
    assert!(host::running(&home).is_empty());
}

/// **Parallel starts in one turn stop at the cap** (deploy's review of PR
/// 1): the slot is taken under the lock that counts them.
#[test]
fn parallel_starts_in_one_turn_stop_at_the_cap() {
    let (home, ws, _) = setup("host-cap-parallel");
    let profiles: Vec<PathBuf> = (0..8)
        .map(|i| {
            let p = ws.join(format!(".tmp/agent-browser-chrome-p{i}"));
            std::fs::create_dir_all(&p).unwrap();
            p
        })
        .collect();
    let oks: usize = std::thread::scope(|s| {
        let hs: Vec<_> = profiles
            .iter()
            .map(|p| {
                let (home, ws) = (&home, &ws);
                s.spawn(move || {
                    host::start(
                        home,
                        Asked {
                            instance: "j1",
                            turn: "t1",
                            workspace: ws,
                            chrome_args: &agent_args(p),
                        },
                    )
                    .is_ok()
                })
            })
            .collect();
        hs.into_iter().map(|h| usize::from(h.join().unwrap())).sum()
    });
    assert_eq!(oks, host::MAX_PER_TURN);
    assert_eq!(host::running(&home).len(), host::MAX_PER_TURN);
    host::end_turn(&home, "t1");
    until("they end", || host::running(&home).is_empty());
}

/// **A Chrome's folder is its own** (deploy's review of PR 1): its id is
/// 128 bits, and its folder is made new, never one already there. The bits
/// are in 22 letters and digits since 2026-10-23, not 32 hex, so Chrome's
/// socket fits under the live home (`random_id`).
#[test]
fn a_chromes_id_is_128_bits() {
    let (home, ws, profile) = setup("host-id");
    start(&home, &ws, &profile, "t1");
    let id = host::running(&home)[0].id.clone();
    assert!(
        id.len() == 22 && id.chars().all(|c| c.is_ascii_alphanumeric()),
        "{id}"
    );
    host::end_turn(&home, "t1");
    until("it ends", || host::running(&home).is_empty());
}

/// **A turn that has ended starts no Chrome** (#1110 PR 2 gate 4): a
/// `chrome_start` that lands after its turn's end would start one that
/// nothing ends until its hold closes.
#[test]
fn a_turn_that_has_ended_starts_no_chrome() {
    let (home, ws, profile) = setup("host-ended");
    host::end_turn(&home, "t1");
    let e = host::start(
        &home,
        Asked {
            instance: "j1",
            turn: "t1",
            workspace: &ws,
            chrome_args: &agent_args(&profile),
        },
    )
    .unwrap_err();
    assert!(format!("{e:#}").contains("has ended"), "{e:#}");
    assert!(host::running(&home).is_empty());
    assert!(!profile.join("DevToolsActivePort").exists());
    start(&home, &ws, &profile, "t2");
    host::end_turn(&home, "t2");
}

/// **A turn ending while its Chrome starts leaves none behind** (gate 4):
/// the start is refused as it would be listed, and that Chrome ends.
#[test]
fn a_turn_ending_during_a_start_leaves_no_chrome() {
    let (home, ws, _) = setup("host-ending");
    for i in 0..5 {
        let turn = format!("t{i}");
        let p = ws.join(format!(".tmp/agent-browser-chrome-e{i}"));
        std::fs::create_dir_all(&p).unwrap();
        std::thread::scope(|s| {
            let (h, w, pp, t) = (&home, &ws, &p, &turn);
            let started = s.spawn(move || {
                host::start(
                    h,
                    Asked {
                        instance: "j1",
                        turn: t,
                        workspace: w,
                        chrome_args: &agent_args(pp),
                    },
                )
            });
            host::end_turn(&home, &turn);
            let _ = started.join().unwrap();
        });
        until("no Chrome of an ended turn is left", || {
            host::running(&home).iter().all(|r| r.turn != turn)
        });
    }
}

/// **One Chrome can't read another's profile** (deploy's review of #1131):
/// each Chrome's domain grants its own folder under `<home>/run/chrome/`
/// and no other, so a session in one is never in reach of another.
#[test]
fn one_chrome_cant_read_anothers_profile() {
    let (home, ws, profile) = setup("host-other");
    start(&home, &ws, &profile, "a");
    let first = host::running(&home)[0].id.clone();
    let theirs = home.join("run/chrome").join(&first).join("p/secret");
    std::fs::write(&theirs, "THEIRS").unwrap();
    // The stand-in reads the file probe-path names when it starts.
    let bin_dir = home.join("chrome/chrome-1.2.3.4/chrome-linux64");
    std::fs::write(bin_dir.join("probe-path"), theirs.display().to_string()).unwrap();
    let p2 = ws.join(".tmp/agent-browser-chrome-2");
    std::fs::create_dir_all(&p2).unwrap();
    start(&home, &ws, &p2, "b");
    let second = host::running(&home)
        .into_iter()
        .find(|r| r.turn == "b")
        .unwrap()
        .id;
    let probe = home.join("run/chrome").join(&second).join("t/workspace");
    until("the second Chrome's probe", || {
        std::fs::read_to_string(&probe).is_ok_and(|s| !s.is_empty())
    });
    assert_eq!(std::fs::read_to_string(&probe).unwrap().trim(), "no");
    host::end_turn(&home, "a");
    host::end_turn(&home, "b");
}

/// **A turn begun again under its key starts Chrome** (the final review of
/// PR 2a, C1): an agent's triage, answer and rows for one message share a
/// turn id, so the triage's end mustn't refuse the answer's browser.
#[test]
fn a_turn_begun_again_under_its_key_starts_chrome() {
    let (home, ws, profile) = setup("host-begun");
    host::end_turn(&home, "t1");
    assert!(host::ended_lately(&home, "t1"));
    host::begin_turn(&home, "t1");
    assert!(!host::ended_lately(&home, "t1"));
    start(&home, &ws, &profile, "t1");
    host::end_turn(&home, "t1");
}

/// A stand-in whose browser leaves a member of its process group behind
/// that ignores SIGTERM, as a hung renderer would, and says its pid.
const LEAVES_ONE: &str = r#"#!/bin/bash
( trap '' TERM; exec sleep 300 ) &
echo $! > "$TMPDIR/leftover"
while IFS= read -r -d '' msg <&3; do
  id=$(printf '%s' "$msg" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  printf '{"id":%s,"result":{}}\0' "$id" >&4
done
"#;

/// **A member of Chrome's group left behind dies with it** (deploy's review
/// of #1146, M1): the browser ends on SIGTERM in its grace and is unlisted,
/// so the delayed kill skips it, and a hung renderer would live on.
#[test]
fn a_member_of_chromes_group_left_behind_dies_with_it() {
    let (home, ws, profile) = setup("host-leftover");
    std::fs::write(
        home.join("chrome/chrome-1.2.3.4/chrome-linux64/chrome"),
        LEAVES_ONE,
    )
    .unwrap();
    start(&home, &ws, &profile, "t1");
    let pid: i32 = probe(&home, "leftover").trim().parse().unwrap();
    assert!(alive(pid));
    host::end_turn(&home, "t1");
    until("the leftover member is gone", || !alive(pid));
}

use vilago_browser::cookies::Cookie;

/// A stand-in that ignores SIGTERM: within its grace, only SIGKILL ends it.
const DEAF: &str = r#"#!/bin/bash
trap '' TERM
while IFS= read -r -d '' msg <&3; do
  id=$(printf '%s' "$msg" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  printf '{"id":%s,"result":{}}\0' "$id" >&4
done
"#;

fn cookie() -> Cookie {
    Cookie {
        name: "sid".into(),
        value: "v".into(),
        domain: "example.com".into(),
        path: "/".into(),
        secure: true,
        http_only: true,
        same_site: None,
        expires: None,
    }
}

const AGENT: &str = "h1/a1";

fn start_for(home: &Path, ws: &Path, profile: &Path, instance: &str, key: &str, extra: &[&str]) {
    let mut args = agent_args(profile);
    args.extend(extra.iter().map(|a| a.to_string()));
    host::start(
        home,
        Asked {
            instance,
            turn: key,
            workspace: ws,
            chrome_args: &args,
        },
    )
    .unwrap();
}

#[test]
fn a_session_goes_into_the_asking_turns_browser() {
    let (home, ws, profile) = setup("host-session");
    let key = host::turn_key(AGENT, "m1");
    start_for(&home, &ws, &profile, AGENT, &key, &[]);
    let _me = host::turn_running(&home, AGENT, &key);
    assert_eq!(
        host::load_session(&home, AGENT, &key, &[cookie()]).unwrap(),
        1
    );
    assert!(host::running(&home)[0].holds_session);
    host::end_turn(&home, &key);
}

#[test]
fn another_turn_of_the_agent_running_refuses_a_session() {
    let (home, ws, profile) = setup("host-session-other");
    let key = host::turn_key(AGENT, "m1");
    start_for(&home, &ws, &profile, AGENT, &key, &[]);
    let _other = host::turn_running(&home, AGENT, &host::turn_key(AGENT, "m2"));
    assert!(!host::only_turn(&home, AGENT, &key));
    let e = host::load_session(&home, AGENT, &key, &[cookie()]).unwrap_err();
    assert!(
        format!("{e:#}").contains("another conversation with this agent is running"),
        "{e:#}"
    );
    assert!(!host::running(&home)[0].holds_session);
    host::end_turn(&home, &key);
}

/// **The only-turn rule** (LLD §4.2): another turn starting ends a browser
/// holding a login at once, not after the grace a SIGTERM gets.
#[test]
fn another_turn_starting_ends_a_browser_holding_a_session_at_once() {
    let (home, ws, profile) = setup("host-session-ends");
    std::fs::write(
        home.join("chrome/chrome-1.2.3.4/chrome-linux64/chrome"),
        DEAF,
    )
    .unwrap();
    let key = host::turn_key(AGENT, "m1");
    start_for(&home, &ws, &profile, AGENT, &key, &[]);
    host::load_session(&home, AGENT, &key, &[cookie()]).unwrap();
    let pid = host::running(&home)[0].pid;
    let at = Instant::now();
    let _other = host::turn_running(&home, AGENT, &host::turn_key(AGENT, "m2"));
    until("the browser holding a login is gone", || {
        !alive(pid) && host::running(&home).is_empty()
    });
    // A SIGTERM ends this stand-in only by the SIGKILL after the 3 s grace.
    assert!(
        at.elapsed() < Duration::from_secs(3),
        "not at once: {:?}",
        at.elapsed()
    );
}

#[test]
fn the_same_turn_or_another_agent_leaves_it_be() {
    let (home, ws, profile) = setup("host-session-stays");
    let key = host::turn_key(AGENT, "m1");
    start_for(&home, &ws, &profile, AGENT, &key, &[]);
    host::load_session(&home, AGENT, &key, &[cookie()]).unwrap();
    let pid = host::running(&home)[0].pid;
    let _same = host::turn_running(&home, AGENT, &key);
    let _another_agent = host::turn_running(&home, "h1/a2", &host::turn_key("h1/a2", "m1"));
    std::thread::sleep(Duration::from_millis(500));
    assert!(alive(pid));
    assert!(host::running(&home)[0].holds_session);
    host::end_turn(&home, &key);
}

#[test]
fn a_browser_started_with_a_proxy_cant_take_a_session() {
    let (home, ws, profile) = setup("host-session-proxy");
    let key = host::turn_key(AGENT, "m1");
    start_for(
        &home,
        &ws,
        &profile,
        AGENT,
        &key,
        &["--proxy-server=http://10.0.0.1:443"],
    );
    let e = host::load_session(&home, AGENT, &key, &[cookie()]).unwrap_err();
    let e = format!("{e:#}");
    assert!(
        e.contains("--proxy-server") && e.contains("can't take a website login"),
        "{e}"
    );
    host::end_turn(&home, &key);
}

#[test]
fn a_turn_with_no_browser_is_told_to_open_one() {
    let (home, _ws, _profile) = setup("host-session-none");
    let e =
        host::load_session(&home, AGENT, &host::turn_key(AGENT, "m1"), &[cookie()]).unwrap_err();
    assert!(
        format!("{e:#}").contains("open the site's login page with agent-browser first"),
        "{e:#}"
    );
}

#[test]
fn a_turn_that_has_ended_no_longer_counts() {
    let (home, ws, profile) = setup("host-session-after");
    let key = host::turn_key(AGENT, "m1");
    start_for(&home, &ws, &profile, AGENT, &key, &[]);
    drop(host::turn_running(
        &home,
        AGENT,
        &host::turn_key(AGENT, "m2"),
    ));
    assert!(host::only_turn(&home, AGENT, &key));
    assert_eq!(
        host::load_session(&home, AGENT, &key, &[cookie()]).unwrap(),
        1
    );
    host::end_turn(&home, &key);
}

/// **A browser holding no login is left be** when another turn of its agent
/// starts (deploy's review of #1150, M2): the only-turn rule ends only a
/// browser holding one.
#[test]
fn a_browser_without_a_session_stays_when_another_turn_starts() {
    let (home, ws, profile) = setup("host-no-session-stays");
    let key = host::turn_key(AGENT, "m1");
    start_for(&home, &ws, &profile, AGENT, &key, &[]);
    let pid = host::running(&home)[0].pid;
    let _other = host::turn_running(&home, AGENT, &host::turn_key(AGENT, "m2"));
    std::thread::sleep(Duration::from_millis(500));
    assert!(alive(pid));
    assert_eq!(host::running(&home).len(), 1);
    host::end_turn(&home, &key);
}

/// **A marked agent takes no session** (the final review of 2b-3, I1): the
/// mark is recorded and read under the lock the only-turn rule takes, so a
/// turn for someone else and a session's load are ordered.
#[test]
fn a_marked_agent_takes_no_session() {
    let (home, ws, profile) = setup("host-session-marked");
    let key = host::turn_key(AGENT, "m1");
    start_for(&home, &ws, &profile, AGENT, &key, &[]);
    assert!(host::only_theirs(&home, AGENT));
    host::worked_for_another(&home, AGENT);
    assert!(!host::only_theirs(&home, AGENT));
    assert!(
        host::only_theirs(&home, "h1/a2"),
        "another agent isn't marked"
    );
    let e = host::load_session(&home, AGENT, &key, &[cookie()]).unwrap_err();
    assert!(
        format!("{e:#}").contains("worked for someone else"),
        "{e:#}"
    );
    assert!(!host::running(&home)[0].holds_session);
    host::end_turn(&home, &key);
}

/// **Whether a turn's browsers can take a session, without taking it**:
/// what `load_session` checks, read-only.
#[test]
fn whether_a_turn_can_take_a_session_is_read_without_taking_it() {
    let (home, ws, profile) = setup("host-can-take");
    let key = host::turn_key(AGENT, "m1");
    let e = host::can_take_session(&home, AGENT, &key).unwrap_err();
    assert!(format!("{e:#}").contains("no browser is open"), "{e:#}");
    start_for(&home, &ws, &profile, AGENT, &key, &[]);
    host::can_take_session(&home, AGENT, &key).unwrap();
    assert!(!host::running(&home)[0].holds_session, "only read");
    let other = host::turn_running(&home, AGENT, &host::turn_key(AGENT, "m2"));
    let e = host::can_take_session(&home, AGENT, &key).unwrap_err();
    assert!(format!("{e:#}").contains("another conversation"), "{e:#}");
    drop(other);
    let proxied = host::turn_key(AGENT, "m3");
    start_for(
        &home,
        &ws,
        &profile,
        AGENT,
        &proxied,
        &["--proxy-server=http://10.0.0.1:443"],
    );
    let e = host::can_take_session(&home, AGENT, &proxied).unwrap_err();
    assert!(
        format!("{e:#}").contains("can't take a website login"),
        "{e:#}"
    );
    host::end_turn(&home, &key);
    host::end_turn(&home, &proxied);
}

/// **A marked agent is told so when it asks** (deploy's review of #1156):
/// the read-only check refuses as `load_session` would.
#[test]
fn a_marked_agent_is_refused_by_the_read_only_check() {
    let (home, ws, profile) = setup("host-can-take-marked");
    let key = host::turn_key(AGENT, "m1");
    start_for(&home, &ws, &profile, AGENT, &key, &[]);
    host::worked_for_another(&home, AGENT);
    let e = host::can_take_session(&home, AGENT, &key).unwrap_err();
    assert!(
        format!("{e:#}").contains("worked for someone else"),
        "{e:#}"
    );
    host::end_turn(&home, &key);
}

/// **A turn in a network namespace of its own is told the port it reaches
/// its relay on** (Ponto step 16b): its namespace's, written into
/// `DevToolsActivePort` and answered. The relay listens on its own port,
/// where the harness finds it by the path written beside.
#[test]
fn a_turn_in_its_own_namespace_is_told_the_port_it_reaches_the_relay_on() {
    let (home, ws, profile) = setup("host-reached-on");
    let s = host::start_on(
        &home,
        Asked {
            instance: "j1",
            turn: "t1",
            workspace: &ws,
            chrome_args: &agent_args(&profile),
        },
        Some(4711),
    )
    .unwrap();
    assert_eq!(s.port, 4711);
    let active = std::fs::read_to_string(profile.join("DevToolsActivePort")).unwrap();
    let mut lines = active.lines();
    assert_eq!(lines.next(), Some("4711"));
    let path = lines.next().unwrap();
    let relay =
        vilago_browser::relay::port_for(path.as_bytes(), "j1").expect("the relay, by its path");
    assert_ne!(relay, 4711);
    assert_eq!(
        vilago_browser::relay::port_for(path.as_bytes(), "j2"),
        None,
        "another agent's wall"
    );
    std::net::TcpStream::connect(("127.0.0.1", relay)).expect("the relay, on its own port");
    host::end_turn(&home, "t1");
}
