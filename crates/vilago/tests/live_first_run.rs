//! **A first run, end to end, against real accounts and a real scan.**
//!
//! `docs/first-run.md` calls this *"the only thing that closes the loop"* for
//! the #87/#88/#97 series. The local run it records predates #159, #165 and
//! #176, so **the first-turn hello, the assembled persona and propose/confirm
//! have unit tests and no live proof** — and every previous live run of this
//! path found a defect the tests had not: a runtime that panicked, a
//! world-readable home, a board update dc-core refused, a read-check-append
//! race in `confirm`.
//!
//! ## The scan, without a phone
//!
//! The pairing path is the point, so this does not shortcut it with vCards the
//! way `pitch --dev` does. A second local account calls
//! `deltachat::securejoin::join_securejoin` on the invite `setup` printed,
//! which is the **same handshake a phone performs** — the joiner side of
//! setup-contact, byte for byte. Nothing in the harness has ever called it;
//! `get_securejoin_qr` mints invites at four sites and nothing scans them, so
//! until now the completing half could only be driven by a person.
//!
//! ## What this spends, said out loud
//!
//! **Two chatmail accounts per run**, on a real server: one `setup` provisions
//! for the first agent, one for the stand-in person. They are not reusable —
//! a first run that reuses a home is not a first run — so this is gated on
//! `VILAGO_FIRSTRUN=1` and is off by default even when `VILAGO_RIG_HOME` is
//! set. **No model is needed** (#2164): the provider is a stub on loopback
//! that answers anything with "OK" (`stub_model`), so these run on build,
//! which has no ollama and no cloud key. Only `VILAGO_FIRSTRUN=full`, which
//! drives propose/confirm and needs a model that chooses, keeps the local
//! ollama daemon.
//!
//! The `rig` module's "never provisions" rule is about a REUSED home and does
//! not apply here; this deliberately builds a home from nothing and throws it
//! away. It shares nothing with that module for the same reason.

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

/// Explicit, and separate from `VILAGO_RIG_HOME`: this one mints accounts.
///
/// `1` is pairing and the first hello, which is deterministic. `full` adds
/// agent creation, which spends a third account and depends on what a model
/// chooses to do -- so it is opted into separately rather than bundled.
/// **The harness binary** (#2164): `VILAGO_RUNTHROUGH_BIN` names a command that
/// runs the SHIPPED image's `vilago` (`dev/runthrough-bin.sh`), so the daily
/// run-through tests what base will run. Unset, it is the one cargo built.
/// (The same as `rig::vilago_bin`: this file shares nothing with `rig`.)
fn vilago_bin() -> PathBuf {
    match std::env::var_os("VILAGO_RUNTHROUGH_BIN") {
        Some(b) if !b.is_empty() => b.into(),
        _ => env!("CARGO_BIN_EXE_vilago").into(),
    }
}

fn require_asked() {
    assert!(
        asked(),
        "this live test mints chatmail accounts: set VILAGO_FIRSTRUN=1 to run it"
    );
}

fn asked() -> bool {
    matches!(
        std::env::var("VILAGO_FIRSTRUN").as_deref(),
        Ok("1") | Ok("full")
    )
}

#[test]
#[ignore = "live: needs VILAGO_FIRSTRUN=1 (mints two chatmail accounts)"]
fn a_fresh_install_pairs_and_its_first_agent_says_hello() {
    require_asked();

    let home = scratch_home();
    eprintln!("first-run: {}", home.display());

    // ---- 1. setup, non-interactive -------------------------------------
    //
    // Pinned rather than probed: the detection order takes
    // OPENROUTER_API_KEY first if the environment happens to carry one, and a
    // test that silently spends a cloud subscription depending on the shell it
    // inherited is not one to leave lying around. Pinned to a stub on
    // loopback (#2164), so it needs no ollama and no key; `full` is pinned
    // to ollama, since it needs a model that chooses.
    let out = vilago(&home)
        .arg("setup")
        .args(model_args())
        .arg("--no-serve")
        .output()
        .expect("running setup");
    assert!(
        out.status.success(),
        "setup failed:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let invite = std::fs::read_to_string(home.join("invite.txt"))
        .expect("setup writes the invite where it says it does")
        .trim()
        .to_string();
    assert!(
        invite.starts_with("https://i.delta.chat/"),
        "not an invite: {invite:?}"
    );

    // **The home is not world-readable.** A defect a live run found once
    // already (#138), and the kind that only a real `setup` can show, because
    // it is about what the process left on disk.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for p in [home.clone(), home.join("config.toml")] {
            let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o077;
            assert_eq!(mode, 0, "{} is group- or world-readable", p.display());
        }
    }

    // ---- 2. the harness serves, and the person scans --------------------
    let mut harness = serve(&home);
    // **The invite announcement, not "listening as".** MEASURED on the first
    // attempt: with nothing registered yet there are no instances to listen on,
    // so `run` prints no such line and the test waited out its deadline against
    // a harness that was working correctly. What `run` does in this state is
    // re-announce every pending invite through the same `announce_invite`
    // `setup` used -- which is the documented recovery path for `--no-serve`
    // and for a reboot.
    wait_for(&home, "Scan this with Delta Chat", Duration::from_secs(180))
        .unwrap_or_else(|e| fail(&mut harness, &home, &e));

    // **On its own thread, staying alive.** The handshake finishes over several
    // messages, and delivery on this server has been measured at minutes a hop
    // -- so the joiner has to keep its IO running while the assertions below
    // watch the harness. Joining on the main thread would mean either a fixed
    // sleep long enough for the worst case, or an account that stops answering
    // halfway through its own handshake.
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (say, hear) = std::sync::mpsc::channel::<String>();
    let person = {
        let invite = invite.clone();
        let done = done.clone();
        std::thread::spawn(move || join_as_a_person(&invite, done, hear, None))
    };

    // ---- 3. what pairing must produce -----------------------------------
    //
    // Read off the harness's own output rather than guessed at from timing:
    // `run` prints this line when `register_owner` returns.
    wait_for(&home, "is the operator", Duration::from_secs(300))
        .unwrap_or_else(|e| fail(&mut harness, &home, &e));

    let st = state(&home);
    let humans = st["registry"]["humans"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        humans.len(),
        1,
        "exactly one person after one scan: {humans:?}"
    );
    let instances = st["registry"]["instances"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(instances.len(), 1, "one agent, the one setup provisioned");
    // In `onboarding.json` since #678. `state.json` holds no
    // `pending_accounts` any more, so reading it there passed whether or not
    // the scan claimed the account. `setup` writes the file, so it must be
    // there, and hold an empty list.
    let onboarding: serde_json::Value = serde_json::from_slice(
        &std::fs::read(home.join("onboarding.json")).expect("onboarding.json, written by setup"),
    )
    .expect("onboarding.json is JSON");
    assert!(
        onboarding["pending_accounts"]
            .as_array()
            .is_some_and(|a| a.is_empty()),
        "the pending account was claimed by the scan: {onboarding}"
    );

    let who = instances[0]["human"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let agent = instances[0]["agent"]
        .as_str()
        .unwrap_or_default()
        .to_string();

    // **The person is named from their vCard**, which is what the handshake
    // carries and the reason pairing is not just "an account joined". The
    // joiner set this display name; the registry having it means the name
    // travelled over securejoin rather than being invented locally.
    assert_eq!(
        humans[0]["display"].as_str(),
        Some("Yuki"),
        "the display name did not come from the vCard: {:?}",
        humans[0]
    );
    assert_eq!(agent, "j1", "the first agent takes the first serial");

    // **The agent said hello** — #159's D3, and the half of this series with
    // no live proof. A `TurnOutcome` rather than a `Said`: the greeting is a
    // real turn, which is the whole decision, so what proves it is that a turn
    // ran and produced text. With the stub the text is its "OK": this proves
    // the wiring (the turn ran, in this 1:1, and its reply was sent), not what
    // a model makes of the persona.
    //
    // Matched to THIS instance in ITS 1:1, not "some turn somewhere": a test
    // that accepted any reply in any conversation would go green on a harness
    // that greeted from the wrong account or in the wrong chat, which is the
    // failure mode a first run is most likely to have.
    let hello = wait_for_turn(&home, &who, &agent, Duration::from_secs(420))
        .unwrap_or_else(|e| fail(&mut harness, &home, &e));
    eprintln!("first-run: {who}/{agent} said {} chars", hello.len());

    // And the persona it ran with is the assembled one (#165). Asserted on the
    // CONTENT, because a `definition.toml` that merely exists is also what an
    // empty one looks like, and an agent running with no persona is exactly
    // the defect this proves against.
    let def = home
        .join("h")
        .join(&who)
        .join(&agent)
        .join("definition.toml");
    let def = std::fs::read_to_string(&def)
        .unwrap_or_else(|e| fail(&mut harness, &home, &format!("no definition: {e}")));
    assert!(
        def.contains("persona = "),
        "the definition carries no persona:\n{def}"
    );
    assert!(
        def.len() > 200,
        "the persona is too short to be the assembled one:\n{def}"
    );

    // **The board was seeded**, which the hello above referred to. Rows rather
    // than the card file: `cards.json` existing says a card was rendered, and
    // the rows are what it renders.
    let rows = std::fs::read_to_string(home.join("tasks.jsonl")).unwrap_or_default();
    let created = rows
        .lines()
        .filter(|l| l.contains("\"act\":\"created\""))
        .count();
    assert!(created >= 1, "no board rows were seeded:\n{rows}");
    assert!(
        home.join("cards.json").exists(),
        "no board card was sent into the 1:1"
    );
    eprintln!("first-run: {created} board row(s), card sent");

    // ---- 4. propose -> confirm, only when asked -------------------------
    //
    // **Separately gated**, because it spends a THIRD chatmail account and
    // depends on what a model chooses to do. The pairing half above is
    // deterministic; this half is a conversation, and a test that made the two
    // inseparable would make the deterministic one as flaky as the other.
    if std::env::var("VILAGO_FIRSTRUN").as_deref() == Ok("full") {
        drive_agent_creation(&mut harness, &home, &say, &who);
    } else {
        eprintln!(
            "first-run: skipping agent creation (VILAGO_FIRSTRUN=full to drive \
             propose/confirm; spends a third account)"
        );
    }

    done.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = person.join();
    stop(&mut harness);
    eprintln!(
        "first-run: PASSED. home {} kept for inspection; its two chatmail \
         accounts are spent.",
        home.display()
    );
}

/// **`vilago run --detach` serves in the background and returns** (#198). The
/// parent exits 0, the child outlives it and announces, `run.log` grows, and a
/// second `--detach` is refused by the home lock rather than racing.
///
/// Gated like its neighbour: it mints a chatmail account for the agent. It
/// does not pair, so it needs no second account.
///
/// **This is about host processes** (#2164): the pid the parent prints is
/// checked and killed on THIS host, so it cannot run through
/// `dev/runthrough-bin.sh`, where it is a pid inside a container and the
/// container ends with its first process. The run-through points
/// `VILAGO_RUNTHROUGH_BIN` at the cargo-built harness for this one, and the
/// test refuses a pid that is not that binary rather than kill a stranger.
///
/// **On a home nobody has paired, the child prints no "listening as"** (the
/// first test says why: no instance is registered yet), so the parent says
/// "started pid N, still coming up after 60s" instead of "serving in the
/// background, pid N", after its 60 seconds. Both are an exit 0 with a pid;
/// the child's announcement is then the invite's or "listening as".
#[test]
#[ignore = "live: needs VILAGO_FIRSTRUN=1 (mints a chatmail account)"]
fn run_detach_serves_in_the_background_and_a_second_is_refused() {
    require_asked();
    let model = stub_model();
    let home = vilago_core::test_support::scratch("vilago-detach").join("home");
    std::fs::create_dir_all(&home).unwrap();
    let out = vilago(&home)
        .args([
            "setup",
            "--provider",
            "compatible",
            "--base-url",
            &model,
            "--model",
            "stub",
            "--no-serve",
        ])
        .output()
        .expect("running setup");
    assert!(
        out.status.success(),
        "setup failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // The parent returns, and quickly: it does not wait() on the child.
    let out = vilago(&home)
        .args(["run", "--detach"])
        .output()
        .expect("run --detach");
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "run --detach did not exit 0:\n{said}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let pid: i32 = said
        .lines()
        .find_map(|l| {
            l.strip_prefix("vilago: serving in the background, pid ")
                .or_else(|| {
                    l.strip_prefix("vilago: started pid ")
                        .and_then(|r| r.split(',').next())
                })
        })
        .and_then(|p| p.trim().parse().ok())
        .unwrap_or_else(|| panic!("no pid in:\n{said}"));

    // **A pid is only this host's if it is the harness we started**, or the
    // kill below could end a stranger's process (a container's pid 24 is
    // somebody else's here).
    let ran = std::fs::read_link(format!("/proc/{pid}/exe")).ok();
    let ours = std::fs::canonicalize(vilago_bin()).ok();
    assert!(
        ran.is_some() && ran == ours,
        "pid {pid} is not {} on this host (it is {ran:?}): this test needs a host \
         binary, not a container's",
        vilago_bin().display()
    );
    let _reap = KillOnDrop(pid);

    // The child outlives the parent and announced: the invite on a home
    // nobody has paired, "listening as" once somebody has.
    assert_eq!(
        unsafe { libc::kill(pid, 0) },
        0,
        "the detached child is not running"
    );
    let announced = log_of(&home);
    assert!(
        announced.contains("listening as") || announced.contains("Scan this with Delta Chat"),
        "the child never announced:\n{announced}"
    );

    // A second --detach is refused by the lock the first holds, not a race.
    let second = vilago(&home)
        .args(["run", "--detach"])
        .output()
        .expect("second run --detach");
    assert!(
        !second.status.success(),
        "a second detached harness was allowed to start"
    );
}

/// Ends the detached harness when the test does, passed or failed: a test
/// that panicked left it running, with the account it minted.
struct KillOnDrop(i32);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        unsafe { libc::kill(self.0, libc::SIGKILL) };
    }
}

/// **A join scanned before the harness first runs still pairs** (#1125).
/// `setup --no-serve` hands out the invite, and here the person scans it at
/// once, before `run` has ever opened the agent's inbox, as Yuki did on
/// 2026-10-19. dc-core starts a folder it opens for the first time at its
/// current end, so a request already waiting there was skipped, and the
/// person waited for ever.
///
/// Gated like its neighbours: it spends two chatmail accounts. Its model is a
/// stub on loopback, so it needs no ollama; only pairing is asked of it.
#[test]
#[ignore = "live: needs VILAGO_FIRSTRUN=1 (mints two chatmail accounts)"]
fn a_join_scanned_before_the_harness_runs_still_pairs() {
    require_asked();
    let model = stub_model();
    let home = vilago_core::test_support::scratch("vilago-scan-first").join("home");
    std::fs::create_dir_all(&home).unwrap();
    let out = vilago(&home)
        .args([
            "setup",
            "--provider",
            "compatible",
            "--base-url",
            &model,
            "--model",
            "stub",
            "--no-serve",
        ])
        .output()
        .expect("running setup");
    assert!(
        out.status.success(),
        "setup failed:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let invite = std::fs::read_to_string(home.join("invite.txt"))
        .expect("setup writes the invite")
        .trim()
        .to_string();

    // ---- the person scans now, while nothing serves --------------------
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (_say, hear) = std::sync::mpsc::channel::<String>();
    let (sent, sent_rx) = std::sync::mpsc::channel::<()>();
    let person = {
        let (invite, done) = (invite.clone(), done.clone());
        std::thread::spawn(move || join_as_a_person(&invite, done, hear, Some(sent)))
    };
    sent_rx
        .recv_timeout(Duration::from_secs(420))
        .expect("the person's scan never left");
    // Time for the relay to put it in the agent's inbox before `run` opens it.
    std::thread::sleep(Duration::from_secs(60));

    // ---- then the harness, which must still answer it ------------------
    let mut harness = serve(&home);
    wait_for(&home, "is the operator", Duration::from_secs(300))
        .unwrap_or_else(|e| fail(&mut harness, &home, &e));
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = person.join();
    stop(&mut harness);
    eprintln!("scan-first: PASSED; its two chatmail accounts are spent.");
}

/// **A first run with no AI, end to end** (#2123): `setup --no-provider`
/// asks for no key and still prints the invite with its QR, the person pairs,
/// and their first message is answered by the harness -- choose an AI in
/// Setup -- with no turn run, since there's no model anywhere to ask.
///
/// Gated like its neighbours: it spends two chatmail accounts, and no model.
#[test]
#[ignore = "live: needs VILAGO_FIRSTRUN=1 (mints two chatmail accounts)"]
fn a_first_run_with_no_ai_pairs_and_tells_the_person_to_choose_one() {
    require_asked();
    let home = vilago_core::test_support::scratch("vilago-no-ai").join("home");
    std::fs::create_dir_all(&home).unwrap();
    let out = vilago(&home)
        .env_remove("OPENROUTER_API_KEY")
        .args(["setup", "--no-provider", "--no-serve"])
        .output()
        .expect("running setup");
    let said = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "setup failed:\n{said}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        said.contains("choose an AI in the Vilago app's Setup"),
        "{said}"
    );
    // **The QR, as the install script picks it out** (#1793): whole lines of
    // block characters.
    assert!(
        said.lines()
            .any(|l| l.contains('█') && l.chars().all(|c| matches!(c, '█' | '▀' | '▄' | ' '))),
        "no QR in setup's output:\n{said}"
    );
    let cfg = std::fs::read_to_string(home.join("config.toml")).expect("config.toml");
    assert!(cfg.contains("[providers]"), "{cfg}");
    let invite = std::fs::read_to_string(home.join("invite.txt"))
        .expect("setup writes the invite")
        .trim()
        .to_string();

    let mut harness = serve(&home);
    wait_for(&home, "Scan this with Delta Chat", Duration::from_secs(180))
        .unwrap_or_else(|e| fail(&mut harness, &home, &e));
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (say, hear) = std::sync::mpsc::channel::<String>();
    let person = {
        let (invite, done) = (invite.clone(), done.clone());
        std::thread::spawn(move || join_as_a_person(&invite, done, hear, None))
    };
    wait_for(&home, "is the operator", Duration::from_secs(300))
        .unwrap_or_else(|e| fail(&mut harness, &home, &e));

    say.send("hello, are you there?".into()).unwrap();
    let line = "I need an AI to think with first: open Setup in the Vilago app and choose one.";
    let deadline = Instant::now() + Duration::from_secs(420);
    while !in_a_one_to_one(&home, |e| {
        e["kind"] == "delivery" && e["summary"].as_str().is_some_and(|s| s.contains(line))
    }) {
        if Instant::now() >= deadline {
            fail(
                &mut harness,
                &home,
                "the person was never told to choose an AI",
            );
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    assert!(
        !in_a_one_to_one(&home, |e| e["kind"] == "turn_outcome" && e["ok"] == true),
        "a turn ran, with no AI to run it on"
    );
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = person.join();
    stop(&mut harness);
    eprintln!("no-ai: PASSED; its two chatmail accounts are spent.");
}

/// Whether any event in a one-to-one's timeline is `is`.
fn in_a_one_to_one(home: &Path, is: impl Fn(&serde_json::Value) -> bool) -> bool {
    std::fs::read_dir(home.join("conv"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|c| c.file_name().to_string_lossy().starts_with("d_"))
        .filter_map(|c| std::fs::read_to_string(c.path()).ok())
        .any(|t| {
            t.lines()
                .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
                .any(|e| is(&e))
        })
}

/// The `setup` arguments that name the model (#2164): the stub on loopback,
/// so the run needs no ollama and no key; `VILAGO_FIRSTRUN=full`, which
/// drives propose/confirm and needs a model that chooses, keeps ollama.
fn model_args() -> Vec<String> {
    if std::env::var("VILAGO_FIRSTRUN").as_deref() == Ok("full") {
        return vec!["--provider".into(), "ollama".into()];
    }
    vec![
        "--provider".into(),
        "compatible".into(),
        "--base-url".into(),
        stub_model(),
        "--model".into(),
        "stub".into(),
    ]
}

/// **A model on loopback that answers anything with "OK"**, so a test that
/// asks only for pairing needs no ollama: `setup`'s probe and any turn get
/// one short streamed answer, and `/models` is a 404, which `setup` reads as
/// a server with no list.
fn stub_model() -> String {
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}/v1", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
            let Ok(c) = s.try_clone() else { continue };
            let mut r = BufReader::new(c);
            let mut first = String::new();
            if r.read_line(&mut first).is_err() {
                continue;
            }
            let mut len = 0usize;
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).is_err() || h.trim().is_empty() {
                    break;
                }
                if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; len];
            let _ = r.read_exact(&mut body);
            let reply = if first.starts_with("POST") && first.contains("/chat/completions") {
                let sse = concat!(
                    "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"OK\"}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                    "data: [DONE]\n\n",
                );
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                    sse.len()
                )
            } else {
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_string()
            };
            let _ = s.write_all(reply.as_bytes());
        }
    });
    url
}

// ------------------------------------------------------------------ the scan

/// Mint a person's account and complete the securejoin the invite encodes.
///
/// **A real handshake, not a vCard import.** `pitch --dev` exchanges vCards
/// because there is no shared chat to hand-shake over; here there is an invite,
/// and using it is the only way this test covers the path a person actually
/// takes. `join_securejoin` is the joiner half of setup-contact.
#[tokio::main(flavor = "multi_thread")]
async fn join_as_a_person(
    invite: &str,
    done: std::sync::Arc<std::sync::atomic::AtomicBool>,
    say: std::sync::mpsc::Receiver<String>,
    sent: Option<std::sync::mpsc::Sender<()>>,
) -> anyhow::Result<()> {
    use anyhow::Context as _;

    let dir = vilago_core::test_support::scratch_root()
        .join(format!("vilago-firstrun-person-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut accounts = deltachat::accounts::Accounts::new(dir, true).await?;
    let id = accounts.add_account().await?;
    let ctx = accounts.get_account(id).context("the account just added")?;

    // Provisioned the same way the harness provisions its own, because a
    // stand-in that is configured differently is testing a different client:
    // on the relay `setup` uses when given none.
    let relay = std::env::var("VILAGO_CHATMAIL")
        .ok()
        .filter(|d| !d.trim().is_empty())
        .unwrap_or_else(|| "nine.testrun.org".into());
    let body = std::process::Command::new("curl")
        .args(["-sS", "-X", "POST", &format!("https://{relay}/new")])
        .output()?;
    let doc: serde_json::Value = serde_json::from_slice(&body.stdout)
        .with_context(|| String::from_utf8_lossy(&body.stdout).to_string())?;
    ctx.set_config(
        deltachat::config::Config::Addr,
        Some(doc["email"].as_str().context("no email")?),
    )
    .await?;
    ctx.set_config(
        deltachat::config::Config::MailPw,
        Some(doc["password"].as_str().context("no password")?),
    )
    .await?;
    ctx.set_config(deltachat::config::Config::Displayname, Some("Yuki"))
        .await?;
    ctx.set_config(deltachat::config::Config::Bot, Some("0"))
        .await?;
    ctx.configure().await.context("configuring the person")?;
    accounts.start_io().await;

    eprintln!(
        "first-run: the person is {}",
        ctx.get_config(deltachat::config::Config::ConfiguredAddr)
            .await?
            .unwrap_or_default()
    );

    // This returns once the joiner's half is under way; the handshake finishes
    // over several messages, which is why the assertions above wait on what the
    // HARNESS printed rather than on this returning.
    // The chat the handshake creates: the person's 1:1 with the first agent,
    // and where anything this stand-in says has to go.
    let events = accounts.get_event_emitter();
    let chat = deltachat::securejoin::join_securejoin(&ctx, invite)
        .await
        .context("join_securejoin")?;
    eprintln!("first-run: scan accepted, handshake running");
    // **Told once the scan's request has left** (#1125), for a test that
    // starts the harness only once that request waits in the agent's inbox.
    if let Some(sent) = sent {
        let until = tokio::time::Instant::now() + Duration::from_secs(300);
        while let Ok(Some(e)) = tokio::time::timeout_at(until, events.recv()).await {
            if e.id == id && matches!(e.typ, deltachat::EventType::SmtpMessageSent(_)) {
                let _ = sent.send(());
                break;
            }
        }
    }

    // Held open until the test says it has what it needs. Dropping the accounts
    // here would stop IO mid-handshake, and the harness would wait for a reply
    // the joiner can no longer send.
    // **And it speaks when the test tells it to.** Phase two is a conversation
    // -- an agent proposes, puts a question, and can only confirm on a LATER
    // turn -- so the stand-in has to be able to answer, not just exist.
    let deadline = Instant::now() + Duration::from_secs(1800);
    while !done.load(std::sync::atomic::Ordering::Relaxed) && Instant::now() < deadline {
        match say.recv_timeout(Duration::from_millis(500)) {
            Ok(text) => {
                let mut m = deltachat::message::Message::new(deltachat::message::Viewtype::Text);
                m.set_text(text.clone());
                deltachat::chat::send_msg(&ctx, chat, &mut m)
                    .await
                    .with_context(|| format!("sending {text:?}"))?;
                eprintln!("first-run: the person said {text:?}");
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    accounts.stop_io().await;
    Ok(())
}

// ------------------------------------------------------------------ plumbing

fn vilago(home: &Path) -> Command {
    let mut c = Command::new(vilago_bin());
    c.env("VILAGO_HOME", home);
    c
}

fn scratch_home() -> PathBuf {
    vilago_core::test_support::scratch("vilago-firstrun").join("home")
}

fn serve(home: &Path) -> Child {
    use std::os::unix::process::CommandExt;
    let log = std::fs::File::create(home.join("run.log")).expect("the log");
    let mut cmd = vilago(home);
    cmd.arg("run")
        .env("RUST_BACKTRACE", "1")
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .stdin(std::process::Stdio::null());
    unsafe {
        cmd.pre_exec(|| {
            // Its own group, so stopping it takes the agents with it.
            if libc::setpgid(0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.spawn().expect("spawning the harness")
}

fn log_of(home: &Path) -> String {
    std::fs::read_to_string(home.join("run.log")).unwrap_or_default()
}

/// Wait for a line the harness printed, or say what it did print instead.
fn wait_for(home: &Path, needle: &str, give_up: Duration) -> Result<(), String> {
    let deadline = Instant::now() + give_up;
    loop {
        let log = log_of(home);
        if log.contains(needle) {
            return Ok(());
        }
        if let Some(bad) = log.lines().find(|l| l.starts_with("Error: ")) {
            return Err(format!("the harness refused to start: {bad}"));
        }
        if Instant::now() >= deadline {
            return Err(format!("never saw {needle:?} in {give_up:?}"));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// This agent's own turn, in its own 1:1: an outcome carrying a reply.
///
/// **Scoped to the instance and to a direct conversation.** Accepting any
/// `turn_outcome` anywhere would pass against a harness that greeted from the
/// wrong account or into the wrong chat -- and on a first run there is exactly
/// one of each, so a loose match proves nothing that the strict one does not.
fn wait_for_turn(
    home: &Path,
    human: &str,
    agent: &str,
    give_up: Duration,
) -> Result<String, String> {
    let deadline = Instant::now() + give_up;
    loop {
        for conv in std::fs::read_dir(home.join("conv"))
            .into_iter()
            .flatten()
            .flatten()
        {
            // A 1:1 is named for the pair of addresses; a group has a grpid.
            if !conv.file_name().to_string_lossy().starts_with("d_") {
                continue;
            }
            let Ok(t) = std::fs::read_to_string(conv.path()) else {
                continue;
            };
            for line in t.lines() {
                let Ok(e) = serde_json::from_str::<serde_json::Value>(line) else {
                    continue;
                };
                if e["kind"] != "turn_outcome" {
                    continue;
                }
                let inst = &e["actor"]["instance"];
                if inst["human"].as_str() != Some(human) || inst["agent"].as_str() != Some(agent) {
                    continue;
                }
                if let Some(r) = e["reply"].as_str() {
                    if !r.trim().is_empty() {
                        return Ok(r.to_string());
                    }
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "no agent turn produced a reply in {give_up:?}\n--- log ---\n{}",
                tail(&log_of(home), 40)
            ));
        }
        std::thread::sleep(Duration::from_millis(1000));
    }
}

fn state(home: &Path) -> serde_json::Value {
    std::fs::read_to_string(home.join("state.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(serde_json::Value::Null)
}

fn tail(s: &str, n: usize) -> String {
    let all: Vec<&str> = s.lines().collect();
    all[all.len().saturating_sub(n)..].join("\n")
}

fn stop(child: &mut Child) {
    let pid = child.id() as i32;
    unsafe { libc::kill(-pid, libc::SIGTERM) };
    let _ = child.kill();
    unsafe { libc::kill(-pid, libc::SIGKILL) };
    let _ = child.wait();
}

fn fail(child: &mut Child, home: &Path, why: &str) -> ! {
    let log = tail(&log_of(home), 60);
    stop(child);
    panic!("{why}\n\n--- harness log ---\n{log}");
}

// -------------------------------------------------- propose, then confirm

/// Ask for a second agent, answer the question, and watch the harness make it.
///
/// **#176's gate is the thing under test**: `create_agent` only ASKS, and a
/// confirm in the same turn is refused — so this has to be a real two-turn
/// conversation, not one call. The lifecycle is read off `provision.jsonl`,
/// which records `proposed` → `requested` → `created` → `introduced` as typed
/// entries, rather than off the harness's prose.
fn drive_agent_creation(
    harness: &mut Child,
    home: &Path,
    say: &std::sync::mpsc::Sender<String>,
    who: &str,
) {
    // Said plainly and with the persona details the tool asks for, because the
    // point is to exercise the harness's gate, not to measure how well a small
    // model infers an unstated request.
    say.send(
        "Please make me a second agent, to keep track of my reading list. \
         Call it whatever you like."
            .into(),
    )
    .expect("the person is still there");

    let proposed = wait_for_provision(home, "proposed", Duration::from_secs(420))
        .unwrap_or_else(|e| fail(harness, home, &format!("nothing was proposed: {e}")));
    eprintln!("first-run: proposed, token gate engaged");
    assert_eq!(
        proposed["human"].as_str(),
        Some(who),
        "proposed for the wrong person: {proposed}"
    );
    assert!(
        !proposed["token"].as_str().unwrap_or_default().is_empty(),
        "a proposal with no token cannot be confirmed: {proposed}"
    );

    // **The answer, which must land on a LATER turn.** That is the whole of
    // #176: the same turn cannot confirm its own proposal.
    say.send("Yes, go ahead.".into())
        .expect("the person is still there");

    let requested = wait_for_provision(home, "requested", Duration::from_secs(420))
        .unwrap_or_else(|e| fail(harness, home, &format!("never confirmed: {e}")));
    assert_eq!(
        requested["proposal"].as_u64(),
        proposed["seq"].as_u64(),
        "the request confirms a different proposal: {requested}"
    );

    // **What is observable here, and what is not.** `Requested` records no turn
    // — only `Proposed` carries one, because the gate lives inside `confirm`
    // and the store keeps what the confirmation supplied. So a live test
    // CANNOT see "the confirm ran in a different turn" directly, and an
    // assertion comparing the two entries' `turn` fields compares a real turn
    // id against a missing one: it passes, and it would pass just as well if
    // the gate were gone. (MEASURED — that is what the first version of this
    // did.) The refusal itself is pinned deterministically by
    // `provision::tests::a_proposal_cannot_be_confirmed_in_the_turn_that_made_it`.
    //
    // What a live run CAN show is that the exchange really spanned turns: the
    // person spoke twice and the agent answered more than once before the
    // request appeared. That is the shape a same-turn confirm would not have.
    let (spoke, turns) = exchange_so_far(home, who);
    assert!(
        spoke >= 2,
        "the person spoke {spoke} time(s); a confirm needs a second message"
    );
    assert!(
        turns >= 2,
        "{who}'s agent took {turns} turn(s); a proposal and a confirm are two"
    );
    eprintln!("first-run: confirmed across turns ({spoke} asks, {turns} turns)");

    let created = wait_for_provision(home, "created", Duration::from_secs(600))
        .unwrap_or_else(|e| fail(harness, home, &format!("never created: {e}")));
    let made = created["agent"].as_str().unwrap_or_default().to_string();
    assert_eq!(made, "j2", "the new agent takes the next serial: {created}");

    // **And it introduces itself in its OWN 1:1**, not in the chat where it was
    // asked for — the product's shape, and what `room: false` means.
    wait_for_provision(home, "introduced", Duration::from_secs(600))
        .unwrap_or_else(|e| fail(harness, home, &format!("never introduced: {e}")));

    let def = home.join("h").join(who).join(&made).join("definition.toml");
    let def = std::fs::read_to_string(&def)
        .unwrap_or_else(|e| fail(harness, home, &format!("{made} has no definition: {e}")));
    assert!(
        def.contains("persona = "),
        "{made} was made with no persona:\n{def}"
    );
    eprintln!("first-run: {who}/{made} created and introduced, with a persona");
}

/// The newest `provision.jsonl` entry of a kind, or what kinds are there.
fn wait_for_provision(
    home: &Path,
    kind: &str,
    give_up: Duration,
) -> Result<serde_json::Value, String> {
    let deadline = Instant::now() + give_up;
    loop {
        let text = std::fs::read_to_string(home.join("provision.jsonl")).unwrap_or_default();
        let mut seen: Vec<String> = Vec::new();
        for line in text.lines() {
            let Ok(e) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            match e["kind"].as_str() {
                Some(k) if k == kind => return Ok(e),
                Some(k) => seen.push(k.to_string()),
                None => {}
            }
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "no {kind:?} entry in {give_up:?}; the store holds {seen:?}"
            ));
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// How many times the person spoke, and how many turns their agents took, in
/// the 1:1 — the observable shape of a multi-turn exchange.
fn exchange_so_far(home: &Path, human: &str) -> (usize, usize) {
    let (mut spoke, mut turns) = (0, 0);
    for conv in std::fs::read_dir(home.join("conv"))
        .into_iter()
        .flatten()
        .flatten()
    {
        if !conv.file_name().to_string_lossy().starts_with("d_") {
            continue;
        }
        let Ok(t) = std::fs::read_to_string(conv.path()) else {
            continue;
        };
        for line in t.lines() {
            let Ok(e) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            match (e["kind"].as_str(), e["actor"]["origin"].as_str()) {
                (Some("said"), Some("person")) => spoke += 1,
                (Some("turn_outcome"), Some("agent"))
                    if e["actor"]["instance"]["human"].as_str() == Some(human) =>
                {
                    turns += 1
                }
                _ => {}
            }
        }
    }
    (spoke, turns)
}

/// **`exchange_so_far` counts the right things**, without a live run.
///
/// It reads event shapes by field path, which is the kind of thing that goes
/// quietly wrong when a field moves: a wrong path counts zero, and zero would
/// make the two-turn assertion fail loudly rather than pass wrongly — but only
/// on a run that costs three chatmail accounts to discover. This costs none.
///
/// The fixture is the shape a real 1:1 has, taken from a run on 2026-09-20
/// that produced two person messages and four agent turns.
#[test]
fn the_exchange_counter_reads_the_shapes_a_real_timeline_has() {
    let home = vilago_core::test_support::scratch_root()
        .join(format!("vilago-exchange-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("conv")).unwrap();

    let person = r#"{"seq":1,"kind":"said","actor":{"origin":"person","address":"p@x"}}"#;
    let mine = r#"{"seq":2,"kind":"turn_outcome","actor":{"origin":"agent","instance":{"human":"yuki","agent":"j1"}},"reply":"hi"}"#;
    let theirs = r#"{"seq":3,"kind":"turn_outcome","actor":{"origin":"agent","instance":{"human":"sam","agent":"s1"}},"reply":"hi"}"#;
    let harness =
        r#"{"seq":4,"kind":"decision","actor":{"origin":"harness"},"what":"x","reason":"y"}"#;
    std::fs::write(
        home.join("conv/d_a_b.jsonl"),
        format!("{person}\n{mine}\n{person}\n{mine}\n{theirs}\n{harness}\n"),
    )
    .unwrap();
    // A GROUP, which this must not count: the 1:1 is where the first run
    // happens, and a room's traffic would inflate both numbers.
    std::fs::write(
        home.join("conv/AbCdEf123.jsonl"),
        format!("{person}\n{mine}\n"),
    )
    .unwrap();

    let (spoke, turns) = exchange_so_far(&home, "yuki");
    assert_eq!(spoke, 2, "person messages in the 1:1");
    assert_eq!(
        turns, 2,
        "yuki's agents' turns, not sam's and not the harness's"
    );

    let _ = std::fs::remove_dir_all(&home);
}
