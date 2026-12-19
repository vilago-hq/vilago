//! **No provider key reaches any process's argv, while a real turn runs.**
//!
//! #115. `/proc` is granted read-only to every confined agent and there is no
//! PID namespace, so `/proc/<pid>/cmdline` is readable by any agent that can
//! run a command — including another person's. With one human that leaked a
//! key to its own owner; with two it leaks one person's key, and the room's
//! transcript, to somebody else's agent.
//!
//! **The existing tests for this read the source.** They assert that
//! `read_over_cli` never calls `.arg(&user)` and does send the message on
//! stdin through `vilago_core::child::run`, which is the right shape for asserting an ABSENCE and
//! is all a unit test can do. What none of them do is look at a running system.
//! This one scans `/proc` continuously while a real turn is in flight, which is
//! the only way to catch a key that arrives on an argv by a route nobody
//! thought to grep for — an env var expanded by a shell, a wrapper script, a
//! sandbox invocation built somewhere else.
//!
//! **Two positive controls, because a negative with no positive control is not
//! a measurement.**
//!
//! 1. *The secrets were found.* A scan for an empty list of strings finds
//!    nothing and passes. If this home holds no provider key at all, the test
//!    fails rather than reporting a clean sweep.
//! 2. *The scanner works, here, now.* A decoy process carrying a distinctive
//!    token on its argv runs for the length of the walk, and the scan must find
//!    it. Without this, a `/proc` that could not be read — a container, a
//!    hardened kernel, a permissions change — would report exactly the same
//!    clean sweep as a system that is genuinely clean.
//!
//! **What it does not cover, said plainly.** It sees the processes that exist
//! while it looks. A routed turn spawns nothing, so on a home whose providers
//! are all `openai-compatible` this exercises the in-process path and reports
//! how many child processes it saw — which will be none. The run says so.
//!
//! Gated on `VILAGO_RIG_HOME`, and it never provisions -- see `rig`.

mod rig;

use rig::Home;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const ROOM: &str = "main";

/// On the decoy's argv, and nowhere else in this repository.
const DECOY: &str = "vilago-rig-proc-scanner-positive-control";

#[test]
#[ignore = "live: needs VILAGO_RIG_HOME"]
fn no_provider_key_appears_on_any_argv_during_a_turn() {
    let home = Home::claim();
    let path = home.path.clone();
    let room = std::env::var("VILAGO_RIG_ROOM").unwrap_or_else(|_| ROOM.into());

    // **Control 1.** Gathered before anything starts: a home with no key is a
    // home this test cannot say anything about, and reporting that as a pass
    // is the failure the whole module exists to prevent.
    let secrets = secrets_of(&path);
    assert!(
        !secrets.is_empty(),
        "{} holds no provider key, so a scan that finds none proves nothing",
        path.display()
    );
    eprintln!("rig: scanning /proc for {} secret(s)", secrets.len());

    let rig = home.run(&room);

    // **Control 2**, running for as long as the walk does. The token is on the
    // shell's own argv by construction, so a scan that misses it has a broken
    // scanner and not a clean system.
    //
    // Through `sh -c` rather than `sleep 600 <token>` directly: MEASURED, GNU
    // sleep takes a list of NUMBERs, rejects the token with "Try 'sleep --help'"
    // and exits at once -- so the control was never running while the walk was,
    // and the test reported a clean sweep it had not made. `sh` takes the token
    // as $0 and keeps it on its own command line for as long as it waits.
    //
    // **A loop, not `sleep 600`.** MEASURED too: a shell whose script is one
    // simple command `exec`s it and is REPLACED by it, so the process that was
    // carrying the token stops existing and `sleep 600` is all that is left.
    // A compound command gives the shell something to come back to, so it stays.
    let mut decoy = std::process::Command::new("/bin/sh")
        .args(["-c", "while :; do sleep 1; done", DECOY])
        .spawn()
        .expect("spawning the decoy");

    let stop = Arc::new(AtomicBool::new(false));
    let leaked: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let saw_decoy = Arc::new(AtomicBool::new(false));
    let sweeps = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let others: Arc<Mutex<BTreeSet<String>>> = Arc::new(Mutex::new(BTreeSet::new()));

    let scanner = {
        let (stop, leaked, saw_decoy, sweeps, others) = (
            stop.clone(),
            leaked.clone(),
            saw_decoy.clone(),
            sweeps.clone(),
            others.clone(),
        );
        let secrets = secrets.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                for (pid, argv) in every_cmdline() {
                    if argv.contains(DECOY) {
                        saw_decoy.store(true, Ordering::Relaxed);
                        continue;
                    }
                    for s in &secrets {
                        if argv.contains(s.as_str()) {
                            // The pid and the FIRST WORD only. Printing the
                            // whole argv in a failure would put the key in the
                            // CI log, which is the leak this is about.
                            leaked.lock().unwrap().push(format!(
                                "pid {pid} ({})",
                                argv.split('\0').next().unwrap_or("?")
                            ));
                        }
                    }
                    if let Some(exe) = argv.split('\0').next() {
                        if exe.contains("claude") || exe.contains("codex") || exe.contains("vilago")
                        {
                            others.lock().unwrap().insert(exe.to_string());
                        }
                    }
                }
                sweeps.fetch_add(1, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(50));
            }
        })
    };

    let since = rig.says("rig check: please just say you are here").unwrap();
    // The operator's agents, not every agent on the install: a second person's
    // agent is in its own rooms and is never offered the floor here, so waiting
    // for it would burn the deadline on a turn nobody asked for.
    let mine = rig.agents_of(&rig.operator());
    let want: Vec<&str> = mine.iter().map(String::as_str).collect();
    let settled = rig.settle_these(&room, since, &want, Duration::from_secs(300));

    stop.store(true, Ordering::Relaxed);
    let _ = scanner.join();
    let _ = decoy.kill();
    let _ = decoy.wait();

    settled.unwrap_or_else(|e| {
        panic!(
            "{e}\n\n--- harness log ---\n{}",
            rig::log_tail(&rig.home, 40)
        )
    });

    let sweeps = sweeps.load(Ordering::Relaxed);
    rig_assert!(
        rig,
        saw_decoy.load(Ordering::Relaxed),
        "the scanner never saw its own decoy in {sweeps} sweeps of /proc, so a \
         clean result would mean nothing"
    );

    let found = leaked.lock().unwrap().clone();
    rig_assert!(
        rig,
        found.is_empty(),
        "a provider key was on the argv of: {found:?}"
    );

    let seen = others.lock().unwrap().clone();
    eprintln!(
        "rig: {sweeps} sweeps of /proc, decoy found, no key on any argv. \
         Processes seen: {seen:?}"
    );
}

/// Every provider key this home holds, inline or in a file.
///
/// **Both places, and every person's.** A key in `secrets/openrouter` and a key
/// written straight into `config.toml` leak identically off an argv, and #119
/// gave each person a `h/<them>/providers.toml` of their own — so a scan that
/// looked only at the install's would go green while one person's key was on a
/// command line.
fn secrets_of(home: &std::path::Path) -> Vec<String> {
    let mut out = BTreeSet::new();
    let mut configs = vec![home.join("config.toml")];
    if let Ok(people) = std::fs::read_dir(home.join("h")) {
        for p in people.flatten() {
            configs.push(p.path().join("providers.toml"));
        }
    }
    for c in configs {
        let Ok(text) = std::fs::read_to_string(&c) else {
            continue;
        };
        let Ok(doc) = text.parse::<toml::Value>() else {
            continue;
        };
        collect_keys(&doc, &mut out);
    }
    // The key files those configs point at, and any other secret beside them.
    // Read by directory rather than by name: `api_key_file` may be an absolute
    // path or one relative to the home, and a file that is in `secrets/` is a
    // secret whether or not something currently refers to it.
    for dir in [home.join("secrets")] {
        for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if let Ok(text) = std::fs::read_to_string(f.path()) {
                if let Some(line) = text.lines().next() {
                    if line.trim().len() >= 8 {
                        out.insert(line.trim().to_string());
                    }
                }
            }
        }
    }
    out.into_iter().collect()
}

/// Every `api_key` value anywhere in a parsed config.
///
/// Walked rather than indexed: the providers table is keyed by the provider's
/// own name, so there is no fixed path to read, and a new nesting would
/// otherwise be silently skipped.
fn collect_keys(v: &toml::Value, out: &mut BTreeSet<String>) {
    match v {
        toml::Value::Table(t) => {
            for (k, v) in t {
                if k == "api_key" {
                    if let Some(s) = v.as_str() {
                        if s.len() >= 8 {
                            out.insert(s.to_string());
                        }
                    }
                }
                collect_keys(v, out);
            }
        }
        toml::Value::Array(a) => a.iter().for_each(|v| collect_keys(v, out)),
        _ => {}
    }
}

/// Every readable `/proc/<pid>/cmdline`, as `(pid, argv-with-NULs)`.
///
/// Unreadable ones are skipped: processes exit between the readdir and the
/// read, and other users' are not ours to see. That is a limit on what this can
/// observe, which is why the decoy exists.
fn every_cmdline() -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return out;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !name.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if let Ok(bytes) = std::fs::read(e.path().join("cmdline")) {
            if !bytes.is_empty() {
                out.push((name, String::from_utf8_lossy(&bytes).to_string()));
            }
        }
    }
    out
}
