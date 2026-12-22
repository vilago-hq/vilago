//! `vilago` — the Vilago harness.
//!
//! The walking skeleton: a message in a Delta Chat group produces a turn by a
//! **confined** agent, and the reply lands back in the group. One process holds
//! dc-core, the timeline and the sandbox; the agent holds none of them.
//!
//! Subcommands:
//!   vilago pitch   set up: provision accounts, pair them, create the room
//!   vilago run     the harness loop
//!   vilago say     send a message as the dev human (stands in for a real client)

// **Twice rustc's default of 128.** `walk_the_room`'s future is deep enough
// that checking it is `Send` -- where `reviews.rs` and `serve.rs` spawn it --
// ran out at 128 for small edits to the walk: a value held across one more
// `.await`, or one more closure. rustc then reported E0275 ("overflow
// evaluating `TcActionType: Send`") at the spawn in reviews.rs, nowhere near
// the edit. MEASURED 2026-10-03 on #685's sweeps: nine mutant builds of the
// walk failed that way across three sweeps, and one of them built at 256.
#![recursion_limit = "256"]

// **Moved to `vilago-home`** (#1641), and kept at these paths.
pub(crate) use vilago_home::accounts;
mod agentcard;
mod ai_login;
mod ai_renewal;
mod answers;
mod approvals;
mod asks;
mod attachments;
mod badge;
pub(crate) use vilago_integrations::bluesky;
mod board;
mod boot;
// **Moved to `vilago-integrations`** (#1633), and kept at these paths.
pub(crate) use vilago_integrations::calendar;
mod call_api;
mod call_video;
mod calls;
// **Moved to `vilago-integrations`** (#1633), and kept at these paths.
pub(crate) use vilago_integrations::captools;
mod capture;
mod card_taps;
mod cards;
mod catalogues;
// **Moved to `vilago-core`** (#1633), and kept at this path.
pub(crate) use vilago_core::children;
mod chrome;
mod cimd;
mod claude_code;
mod claudelogin;
mod cleanup;
pub(crate) use vilago_sshagent::{cleanup_child, ssh_broker};
mod cli;
mod cli_kind;
mod codex;
mod codexlogin;
// **Moved to `vilago-home`** (#1641), and kept at these paths.
pub(crate) use vilago_home::config;
// **Moved to `vilago-integrations`** (#1633), and kept at these paths.
pub(crate) use vilago_integrations::connections;
mod credentials;
// **Moved to `vilago-home`** (#1641), and kept at these paths.
pub(crate) use vilago_home::dc;
mod browser_pay;
mod dispatch;
mod drains;
mod efforts;
mod egress;
mod envoy_group;
mod envoy_job;
mod eval_turn;
#[cfg(test)]
mod fake_cli;
mod floor;
#[cfg(test)]
mod general_tests;
mod groups;
mod handing;
mod handoff;
mod health;
mod held;
#[cfg(test)]
mod hermetic;
mod holds;
#[cfg(test)]
mod home_tests;
mod import_schedules;
mod inbound;
#[cfg(test)]
mod integrations_tests;
mod inviting;
mod isolation;
mod jobs;
mod judge;
mod kept;
mod keycard;
mod keys;
mod ladders;
mod latefiles;
mod live_checks;
mod observing;
mod paused;
mod watching;
// **Moved to `vilago-integrations`** (#1633), and kept at these paths.
pub(crate) use vilago_integrations::mail_read;
// **Moved to `vilago-integrations`** (#1633), and kept at these paths.
pub(crate) use vilago_integrations::mail_send;
mod mcp_adopt;
mod mcp_local;
mod mcp_remote;
mod mcp_stdio;
mod media;
mod memory_lock;
mod names;
mod next_steps;
mod onboarding;
// **Moved to `vilago-home`** (#1641), and kept at these paths.
pub(crate) use vilago_home::once;
mod pass;
mod pebble;
mod pgp_check;
mod ponto_calls;
mod ponto_code;
mod ponto_connect;
mod ponto_dcr;
mod ponto_device;
mod ponto_refresh;
mod ponto_setup;
mod ponto_shared;
mod prefetch;
mod prompt;
mod providers;
mod provision;
mod proxy;
mod questions;
mod quiet;
mod reading;
mod reauth;
mod refusals;
mod renewal;
mod repeats;
mod report_bug;
mod reviews;
mod ring;
mod rooms;
mod round;
mod rows;
mod schedules;
mod serve;
mod service_list;
mod setup;
mod signin;
mod signing;
mod site_asks;
mod site_login;
mod site_shots;
mod sites;
mod souls;
mod spawn_place;
mod speeds;
mod ssh_grant;
mod ssh_setup;
#[cfg(test)]
mod statics_tests;
// **Moved to `vilago-home`** (#1641), and kept at these paths.
pub(crate) use vilago_home::state;
mod removing;
mod stops;
mod tick;
mod tools_facts;
mod toolupdate;
mod turn;
mod turn_failed;
mod turn_routed;
mod turn_spawned;
mod turn_tools;
mod turn_types;
mod typed_codes;
mod updating;
mod village;
mod visiting;
mod wakes;
mod walk;
mod watcher;
mod work;
mod work_guards;
mod zone_reports;

/// Where a file's code ends: at its first `#[cfg(test)]` module written
/// inline -- not a `mod name;` declaration, which is code -- whatever its
/// visibility. Only a bare `mod` was recognised at first, so `turn.rs`'s
/// `pub(crate) mod scripted` and `reauth.rs`'s `pub(crate) mod tests` were
/// read as the harness's code (#514).
/// One copy, in `vilago-core`'s test support, which the workspace's
/// source-reading guards use too (#683).
#[cfg(test)]
fn code_ends(f: &str) -> usize {
    vilago_core::test_support::code_ends(f)
}

/// Whether `line` opens an inline module: `mod x {`, with any visibility.
#[cfg(test)]
fn opens_a_module(line: &str) -> bool {
    vilago_core::test_support::opens_a_module(line)
}

/// **The crate's code as text, all of it, for the tests that read it** (#351,
/// #514).
///
/// #351 split `main.rs` into modules and marked what moved `pub(crate)`. A test
/// that read only `main.rs` would silently stop seeing what moved, and one
/// whose needle is a signature or the start of the next function would stop
/// matching the marked copy. So this is every file of the crate, with the
/// markers taken back out.
///
/// **Every `.rs` under `src/`, read from disk when the tests run** (#514). This
/// was a hand-kept list of the files #351 wrote, and the 15 modules added since
/// were not in it: a test searching the harness for something could not find
/// it in `agentcard.rs`, `mail_send.rs` (now in `vilago-integrations`, which
/// this reads too) or `providers.rs`, and a test forbidding something could
/// not see it there.
///
/// **All the code before all the tests**, as `main.rs` had it: a test that
/// takes the first match of a signature must find the definition, not its own
/// string literal naming it. So each file is cut at its first inline test
/// module, and a module that is only compiled for tests (`#[cfg(test)] mod x;`
/// in this file: `fake_cli`, `hermetic`, `general_tests`) is test, whole.
/// `main.rs` comes first, and the rest in path order, so `main.rs`'s own tests
/// come first among the tests, and `log_contract`'s "everything before me" is
/// the harness's code.
///
/// **And every `.rs` under `crates/vilago-integrations/src/`** (#1633): the
/// harness's code, moved into a crate of its own, is still the harness's, and
/// a test searching or forbidding something must see it there.
#[cfg(test)]
fn source() -> &'static str {
    static S: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    S.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let main = std::fs::read_to_string(root.join("main.rs")).expect("main.rs");
        let lines: Vec<&str> = main.lines().map(str::trim).collect();
        let test_only: std::collections::BTreeSet<PathBuf> = lines
            .windows(2)
            .filter(|w| w[0] == "#[cfg(test)]")
            .filter_map(|w| w[1].strip_prefix("mod ")?.strip_suffix(';'))
            .map(|m| root.join(format!("{m}.rs")))
            .collect();
        let mut files = Vec::new();
        // **And the children it runs** (#1634): the SSH broker and the
        // clean-up child, a crate of their own.
        let mut dirs = vec![root.clone(), integrations(), sshagent(), home()];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d).expect("src/") {
                let p = e.expect("an entry of src/").path();
                if p.is_dir() {
                    dirs.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    files.push(p);
                }
            }
        }
        // The moved crates' files by their path under their own `src/`, so
        // they fall where they did when they were here and the first match
        // of a signature is still the one it was (#1634, #1633).
        let (integrations, children, bottom) = (integrations(), sshagent(), home());
        files.sort_by_key(|p| {
            p.strip_prefix(&root)
                .or_else(|_| p.strip_prefix(&integrations))
                .or_else(|_| p.strip_prefix(&children))
                .or_else(|_| p.strip_prefix(&bottom))
                .map(Path::to_path_buf)
                .unwrap_or_else(|_| p.clone())
        });
        files.sort_by_key(|p| *p != root.join("main.rs"));
        let (mut code, mut tests) = (String::new(), String::new());
        for p in &files {
            let f = std::fs::read_to_string(p).expect("a source file");
            if test_only.contains(p) {
                tests.push_str(&f);
                continue;
            }
            let cut = code_ends(&f);
            code.push_str(&f[..cut]);
            tests.push_str(&f[cut..]);
        }
        (code + &tests).replace("pub(crate) ", "")
    })
}

/// `crates/vilago-integrations/src`, which [`source`] reads beside `src/`.
#[cfg(test)]
fn integrations() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../vilago-integrations/src")
}

/// `crates/vilago-sshagent/src`, which [`source`] reads beside `src/` too
/// (#1634).
#[cfg(test)]
fn sshagent() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../vilago-sshagent/src")
}

/// `crates/vilago-home/src`, the bottom layer, which [`source`] reads beside
/// `src/` too (#1641).
#[cfg(test)]
fn home() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../vilago-home/src")
}

// **mise lives in `vilago-core` now, not here.** The tool surface needs it:
// `install_tool` asks whether mise can reach a name, and what version and size
// the person is being asked to approve, at the moment of asking. It moved
// rather than being duplicated, and it moved cleanly because it depended on
// nothing in this crate -- only `anyhow` and std.
use crate::cli::bridge;
use crate::cli::config_cmd;
use crate::cli::models_cmd;
use crate::cli::new_room;
use crate::cli::readings;
use crate::cli::retract;
use crate::cli::say;
use crate::cli::stop_cmd;
use crate::cli::take_home;
use crate::cli::take_opt;
use crate::cli::take_room;
use crate::onboarding::admit;
use crate::onboarding::admit_dev;
use crate::onboarding::bind_key;
use crate::onboarding::group;
use crate::onboarding::invite;
use crate::onboarding::pitch;
use crate::prompt::system_prompt;
#[cfg(test)]
use crate::prompt::turn_text_since;
use crate::prompt::who_for;
#[cfg(test)]
use crate::ring::MAX_SILENT_ROUNDS;
#[cfg(test)]
use crate::ring::MAX_TURNS_UNATTENDED;
use crate::ring::TURN_WINDOW;
use crate::rooms::inbox;
use crate::serve::run;
use crate::serve::run_detached;
use crate::serve::run_inner;
use crate::serve::Misconfigured;
use crate::serve::EX_CONFIG;
#[cfg(test)]
use crate::serve::HOUSEKEEPING_SECS;
use crate::state::dirs_home;
use crate::state::load_state;
use crate::state::lock_down_home;
use crate::turn_types::Phase;
#[cfg(test)]
use crate::turn_types::Who;

use crate::dc::Accounts;
#[cfg(test)]
#[cfg(test)]
use crate::dc::Context;
#[cfg(test)]
use crate::dc::Message;
use anyhow::{bail, Context as _, Result};
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;
#[cfg(test)]
use vilago_core::{ConvId, EventKind, InstanceKey, Memory, Timeline};
#[cfg(test)]
use vilago_tools::Requester;

// **The tuning constants are with the modules that read them** (#1615,
// #1575 step 7.0): `TURN_WINDOW`, `TRIAGE_WINDOW`, `MAX_TURNS_UNATTENDED` and
// `MAX_SILENT_ROUNDS` in `ring`, `HOUSEKEEPING_SECS` and `SCHEDULER_SECS` in
// `serve`, `BURST_SAID_AT` in `walk`, and `TOOL_BUDGET` in `turn_routed`. The
// ones other modules name through `crate::` are imported above.
// `WORKER_STACK` stays: `runtime`, here, reads it.

/// **How much stack each runtime worker gets: 8 MiB, not tokio's 2 MiB.**
///
/// A message's walk runs in a task on a worker, and its poll chain -- the
/// walk, `on_message`, the turn, dc-core under them -- is deep. MEASURED
/// 2026-10-06 on the release build, with `RUST_MIN_STACK` on the path of
/// `the_renewal_words_are_the_harnesss_only_from_the_owner_in_a_one_to_one`:
/// it overflowed 1 MiB and fitted 2 MiB, so production ran with under 2x
/// headroom, and an overflow aborts the whole harness, not one turn. The debug
/// build overflowed 2 MiB once #882 grew `on_message`. Pages are committed only
/// as they are touched, so this costs address space, not memory. Tests get the
/// same through `RUST_MIN_STACK` in `.cargo/config.toml`.
pub(crate) const WORKER_STACK: usize = 8 * 1024 * 1024;

/// The harness's runtime: `Runtime::new()`'s, with [`WORKER_STACK`].
pub(crate) fn runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(WORKER_STACK)
        .build()
}

/// The command, and **exit status 78 for a boot refused for its
/// configuration** ([`Misconfigured`]), so the unit's `RestartPreventExitStatus`
/// leaves the service `failed` instead of restarting it (#256). Every other
/// error exits 1, as `main` returning it would, and the unit restarts it.
fn main() -> Result<()> {
    let out = command();
    if let Err(e) = &out {
        if e.downcast_ref::<Misconfigured>().is_some() {
            // What returning the error prints, then the status that says why.
            eprintln!("Error: {e:?}");
            std::process::exit(EX_CONFIG);
        }
    }
    out
}

/// What `vilago --version` prints (#488): the package version and the commit
/// the binary was built from, as `build.rs` found it.
fn version_line() -> String {
    format!(
        "vilago {} ({})",
        env!("CARGO_PKG_VERSION"),
        env!("VILAGO_COMMIT")
    )
}

fn command() -> Result<()> {
    // **The send gate before anything can send** (#971, #1641): `dc` refuses
    // every send until one is registered.
    floor::register_gate();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // **`vilago chrome` before anything else** (#1067). An agent's
    // agent-browser runs it inside the agent's sandbox, where there is no
    // `~/.vilago` to make, and every argument after it is Chrome's:
    // `take_home` must not take a `--home` out of them.
    if args.first().map(String::as_str) == Some("chrome") {
        std::process::exit(chrome::launch(&args[1..]));
    }
    // **`vilago agent-browser` too** (j6 on base, 2026-10-26): the
    // `agent-browser` shim's, in an agent's sandbox, with no `~/.vilago`;
    // every argument after `--` is agent-browser's.
    if args.first().map(String::as_str) == Some("agent-browser") {
        std::process::exit(cli::agent_browser(&args[1..]));
    }
    // **`vilago clean-builds` before anything else too** (build cleanup LLD
    // §2, #1139). The harness runs it on one folder, and it confines itself
    // to that folder before it reads anything, so there's no `~/.vilago` to
    // make or lock, and no other thread may start first.
    if args.first().map(String::as_str) == Some("clean-builds") {
        std::process::exit(cleanup_child::main(&args[1..]));
    }
    // **`vilago proxy` before anything else too** (Ponto step 2, D7): the
    // proxy is this binary run again, as a process of its own, so a parser
    // bug in it reaches only the secrets of turns that are running, never the
    // harness's keys. It's told everything on stdin and reads no `~/.vilago`.
    if args.first().map(String::as_str) == Some("proxy") {
        // **Confined before it reads a line** (Ponto step 3; deploy's T1 on
        // #1357): the system's files read-only and the network, and its own
        // folder for held bodies (#1970), nothing else.
        if let Err(e) = proxy::confine_self() {
            eprintln!("vilago proxy: cannot confine itself: {e:#}");
            std::process::exit(1);
        }
        std::process::exit(vilago_proxy::process_main());
    }
    // **`vilago ssh-agent`: one grant's SSH broker** (Ponto step 17a), a
    // process of its own, told its keys on stdin and handed its listening
    // socket as fd 3. Confined before it reads a line: no file, no network.
    if args.first().map(String::as_str) == Some("ssh-agent") {
        if let Err(e) = ssh_broker::confine_self() {
            eprintln!("vilago ssh-agent: cannot confine itself: {e:#}");
            std::process::exit(1);
        }
        std::process::exit(ssh_broker::process_main());
    }
    // **`vilago mcpb-unpack`: an MCPB bundle unpacked** (Ponto step 10b4b),
    // in the install's sandbox, which its parent confined it to: in the
    // server's new directory, reaching nothing, before any home is read.
    if args.first().map(String::as_str) == Some("mcpb-unpack") {
        std::process::exit(mcp_local::mcpb::unpack_main());
    }
    let (home_flag, args) = take_home(&args)?;
    // Before the home is made: asking which build this is must not create
    // `~/.vilago` or need one.
    if matches!(args.first().map(String::as_str), Some("--version" | "-V")) {
        println!("{}", version_line());
        return Ok(());
    }
    let home = match home_flag {
        Some(p) => p,
        None => std::env::var("VILAGO_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| dirs_home().join(".vilago")),
    };
    // **Read-only, before the home is touched** (#840 2c; deploy): what the
    // first 2c boot would settle, from the stores' files alone. It runs
    // against a live home mounted read-only beside the running build: no run
    // lock, no lock-down, nothing opened for writing.
    if matches!(args.first().map(String::as_str), Some("lapsed")) {
        println!("{}", approvals::lapsed_report(&home, vilago_core::now())?);
        return Ok(());
    }
    std::fs::create_dir_all(&home)?;
    lock_down_home(&home)?;
    // **The signed service list, where one is kept** (#1831): before
    // anything reads the catalog. Nothing while no key is pinned.
    service_list::load_at_start(&home);
    let rt = runtime()?;
    match args.first().map(String::as_str) {
        Some("admit") => {
            let dev = args.iter().any(|a| a == "--dev");
            let name = args
                .iter()
                .skip(1)
                .find(|a| !a.starts_with("--"))
                .cloned()
                .context("usage: vilago admit [--dev] \"<their name>\"")?;
            if dev {
                rt.block_on(admit_dev(&home, name.trim()))
            } else {
                rt.block_on(admit(&home, &name))
            }
        }
        Some("pitch") => {
            let dev = args.iter().any(|a| a == "--dev");
            rt.block_on(pitch(&home, dev))
        }
        Some("bind-key") => {
            let (Some(person), Some(fp)) = (args.get(1), args.get(2)) else {
                anyhow::bail!("usage: vilago bind-key <person> <fingerprint>");
            };
            rt.block_on(bind_key(&home, person, fp))
        }
        Some("invite") => rt.block_on(invite(&home)),
        // Sync for the provider half: it spawns CLIs and makes blocking HTTP
        // calls to prove the provider answers, neither of which belongs inside
        // the runtime. It hands off to `run` for the serve.
        Some("setup") => match setup::run(&home, &args[1..])? {
            setup::Outcome::Serve => rt.block_on(run_inner(&home, false)),
            setup::Outcome::Done => Ok(()),
        },
        // Sync on purpose: it spawns CLIs and makes a blocking HTTP call,
        // neither of which belongs inside the tokio runtime.
        Some("models") => models_cmd(&home),
        Some("catalog") => service_list::catalog_cmd(&args[1..]),
        // Sync: it sends a signal and returns; no runtime needed.
        Some("stop") => stop_cmd(&home),
        // Sync: it spawns mise and uv.
        Some("tools") => crate::captools::tools_cmd(&home),
        Some("config") => config_cmd(&home, &args[1..]),
        // Sync: one judge at a time over labelled cases (#1296, step 2).
        Some("supersede-check") => crate::judge::check_cmd(&home, &args[1..]),
        Some("observe-check") => crate::observing::check_cmd(&home, &args[1..]),
        // Sync: one Claude Code turn for the evals, confined (#1807). An
        // operator's command, and not listed: it's for `run.py --via vilago`.
        Some("eval-turn") => crate::eval_turn::eval_turn_cmd(&home, &args[1..]),
        Some("group") => rt.block_on(group(&home, args.get(1).map(String::as_str).unwrap_or(""))),
        Some("run") => {
            // `--detach` re-execs a fresh serving copy and returns; see
            // `run_detached` for why re-exec and not fork. Otherwise serve in
            // the foreground on the runtime already built above.
            if args.iter().any(|a| a == "--detach") {
                run_detached(&home)
            } else {
                rt.block_on(run(&home))
            }
        }
        Some("say") => {
            let (room, rest) = take_room(&args[1..]);
            let (as_who, rest) = take_opt(&rest, "--as");
            rt.block_on(say(
                &home,
                room.as_deref(),
                as_who.as_deref(),
                &rest.join(" "),
            ))
        }
        Some("inbox") => {
            let (room, rest) = take_room(&args[1..]);
            let (as_who, _) = take_opt(&rest, "--as");
            rt.block_on(inbox(&home, room.as_deref(), as_who.as_deref()))
        }
        Some("room") => {
            let (as_who, rest) = take_opt(&args[1..], "--as");
            let (with, rest) = take_opt(&rest, "--with");
            rt.block_on(new_room(
                &home,
                rest.first().map(String::as_str).unwrap_or(""),
                as_who.as_deref(),
                with.as_deref(),
            ))
        }
        Some("retract") => {
            let (room, rest) = take_room(&args[1..]);
            rt.block_on(retract(&home, room.as_deref(), &rest))
        }
        // Prints what each agent is actually told about itself, rendered.
        // The template is one file; what differs per agent is five values, and
        // a person should be able to SEE that rather than take it on trust.
        Some("prompt") => {
            let st = load_state(&home)?;
            let want = args.get(1).map(String::as_str);
            let mut found = false;
            for inst in st.registry.instances.iter() {
                let key = inst.key();
                let who = who_for(&home, inst, &st.registry, &Default::default(), None, None);
                if let Some(w) = want {
                    if w != inst.agent.0 && w != who.name && w != key.to_string() {
                        continue;
                    }
                }
                found = true;
                println!("======== {key} ({}) ========", who.name);
                println!("{}", system_prompt(&who));
                println!();
            }
            if !found {
                bail!(
                    "no such agent {:?}. This install has: {}",
                    want.unwrap_or(""),
                    st.registry
                        .instances
                        .iter()
                        .map(|i| i.agent.0.clone())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            Ok(())
        }
        Some("rooms") => {
            for r in crate::state::devrig(&home).load().rooms {
                println!("{:<12} {}", r.name, r.grpid);
            }
            Ok(())
        }
        // Relays this process's stdio to an instance's MCP socket. Spawned BY
        // the agent, inside the sandbox: Claude Code's stdio transport starts a
        // command and cannot dial a unix socket itself. Doing it here rather
        // than with socat keeps the dependency list at zero and means the only
        // binary the sandbox must grant is one we ship.
        Some("bridge") => bridge(args.get(1).map(String::as_str).unwrap_or("")),
        // **The sandbox's `mxr`** (#895): spawned by an agent's shell, inside
        // its sandbox, through the shim `cli::write_shims` puts first on its
        // PATH. One call to the turn's own tools, as the bridge makes.
        Some("mxr") => std::process::exit(cli::mxr(&args[1..])),
        // Step two of ADR 0005: the reading is written and acted on by
        // nothing, so this is the only thing that can say whether it is any
        // good.
        Some("readings") => {
            let room = match args.first().map(String::as_str) {
                Some("--room") => args.get(1).map(String::as_str),
                _ => None,
            };
            readings(&home, room)
        }
        _ => {
            eprintln!(
                "usage: vilago <pitch [--dev]|setup|admit [--dev] NAME|invite|run|\
                 room NAME [--as WHO] [--with a,b]|rooms|\
                 say [--room NAME] [--as WHO] TEXT|inbox [--room NAME] [--as WHO]|\
                 prompt [AGENT]|retract [--room NAME] FROM TO REASON>"
            );
            eprintln!("  vilago admit NAME   give another person an agent and an invite to scan");
            eprintln!(
                "  vilago admit --dev NAME  ... a simulated person instead, for automated tests"
            );
            eprintln!(
                "  vilago bind-key PERSON FINGERPRINT  a person's new key, with the service stopped"
            );
            eprintln!(
                "  vilago supersede-check CASES.jsonl [--runs N]  the supersession judge over \
                 labelled cases, counts only"
            );
            eprintln!(
                "  vilago observe-check CASES.jsonl (--agent H/A | --via PROVIDER [--model M]) \
                 [--runs N]  the observer's judge over made-up transcripts, counts only"
            );
            eprintln!("  --as WHO            act as that person rather than the operator");
            eprintln!("  --with a,b          who the new room holds: agent serials or people");
            eprintln!(
                "  vilago pitch        provision agents, then wait for you to scan the invite"
            );
            eprintln!(
                "  vilago pitch --dev  ... with a simulated human instead, for automated tests"
            );
            eprintln!(
                "  vilago setup        first run: provider, one agent, the invite, then serve"
            );
            eprintln!("  vilago invite       mint another invite for your first agent");
            eprintln!("  vilago prompt       print what each agent is told about itself, rendered");
            eprintln!("  vilago models       ask each provider what effort levels its model has");
            eprintln!("  vilago config check does config.toml still load? says what is wrong");
            eprintln!("  vilago prompt j1    ... for one agent. The template is prompts/system.md");
            eprintln!("  vilago run --detach  serve in the background and return, no systemd");
            eprintln!(
                "  vilago --version    the version and the commit this binary was built from"
            );
            eprintln!("  vilago stop         ask a running (detached) harness to stop");
            eprintln!("  vilago tools        make the mail and calendar tools ready now");
            eprintln!("  --home DIR        data dir for this run (wins over VILAGO_HOME)");
            eprintln!("  VILAGO_HOME       data dir (default ~/.vilago)");
            eprintln!(
                "  VILAGO_CHATMAIL   chatmail relay `setup` writes into config.toml when not given \
                 --chatmail (default nine.testrun.org)"
            );
            std::process::exit(2)
        }
    }
}

/// An agent with no name of its own, as every chat shows it: the number word.
/// Production renders through [`state::account_name`], which reads a
/// person-given name from the registry; this is for tests, which have only a
/// serial.
#[cfg(test)]
fn display_shown(serial: &str) -> String {
    vilago_core::display_for(serial)
}

/// The text with nothing known about what came before the ask -- what the
/// tests compose. Production composes through [`turn_text_since`], which
/// `turn_message` calls with what its transport knows (#295).
#[cfg(test)]
fn turn_text(who: &Who, tail: &[vilago_core::Event], offer: bool, phase: &Phase) -> String {
    turn_text_since(who, tail, offer, phase, None)
}

/// **The harness's log is an interface the rig reads.**
///
/// Not ideal, and it is what we have: whether every account came up exists
/// nowhere else a test can reach. What is avoidable is the dependency being
/// invisible from the side that changes it, and this is the invoice — change
/// one of these lines and one cheap test fails, naming what was counting on it.
///
/// **No gate and no feature flag, deliberately.** These protect LIVE tests but
/// must fail in the ordinary `cargo test` run: a live test that has quietly
/// stopped matching does not go red, it hangs for its whole timeout and then
/// blames the feature it was watching. Neither reaches the person who moved the
/// line. n-way's `logcontract_test.go`, and its reasoning.
#[cfg(test)]
mod log_contract {
    /// One line the rig reads, and what reads it.
    const PINNED: [(&str, &str); 2] = [
        (
            "listening as",
            "tests/rig/mod.rs: Rig::wait_until_listening counts these to know every \
             account is up. Change it and the rig waits its full two minutes and then \
             blames the harness for not starting.",
        ),
        (
            "dropped by a restart",
            "the restart-recovery tests and anyone reading a boot log to see what was \
             picked up after a crash.",
        ),
    ];

    /// **A doc comment repeated onto a single line**, which has happened six
    /// times in this file — one repaired in #221, five still here after it,
    /// including one with four copies. That fix went after the instance and
    /// never grepped for the shape.
    ///
    /// The result renders as one run-on line in rustdoc and reads as a stutter
    /// in the source.
    ///
    /// **This test caught its own documentation on the first run**, because
    /// the paragraph above used to spell the pattern out as an example — a
    /// line that begins with a slash-comment and contains another one is
    /// exactly what it scans for, whether it is code or prose about code. So
    /// the shape is described here and never written. The scanning literal
    /// lives in the body, on a line beginning with `let`, which the check
    /// cannot match.
    ///
    /// Not every repeat is a plain duplicate: one of the five had a SECOND
    /// copy that was longer and carried the clause the next line continues.
    /// Read the whole line before deleting half of it.
    /// **The check must be able to fire**, which is this module's own rule:
    /// a filter that never matches makes the test above pass on any file at
    /// all, for ever. Run against fixtures rather than the source, so it says
    /// something about the predicate and not about today's tree.
    #[test]
    fn the_doubling_check_finds_a_doubled_line_and_spares_an_ordinary_one() {
        assert!(doubled_on_one_line("/// one./// one."), "a plain duplicate");
        assert!(
            doubled_on_one_line("    /// indented./// indented."),
            "indented, which is how they appear inside a module"
        );
        assert!(
            !doubled_on_one_line("/// an ordinary doc comment."),
            "an ordinary line must not be flagged"
        );
        assert!(
            !doubled_on_one_line("let pat = \"///\"; // not a doc comment"),
            "the pattern must be anchored at the start of the line"
        );
        assert!(
            !doubled_on_one_line("//// four slashes is not a doubling"),
            "and a longer rule of slashes is not two comments"
        );
    }

    /// One line of the failure message.
    ///
    /// **Its own function so it can be tested.** It runs only when the check
    /// FAILS, and the check failing is the state this file forbids -- so
    /// inline it was code that could never execute under test, and a mutation
    /// sweep confirmed nothing caught breaking it.
    ///
    /// **Cut by characters, never by bytes.** `&l[..90]` panics on a
    /// non-boundary, and 112 doc lines here already carry multi-byte
    /// punctuation: a line of em dashes is 89 characters and 169 bytes. So the
    /// first doubled line with one near byte 90 would panic HERE, in the
    /// failure path, and report a slice error instead of the line that broke.
    /// Same defect `cut_to` was fixed for in #124.
    fn preview(n: usize, line: &str) -> String {
        format!(
            "  main.rs:{n}: {}",
            line.chars().take(90).collect::<String>()
        )
    }

    /// The failure message must survive the characters this file actually
    /// contains, or the report becomes a panic exactly when it is needed.
    #[test]
    fn the_failure_message_cuts_on_a_character_boundary() {
        let wide = format!("/// {}/// {}", "\u{2014}".repeat(60), "\u{2014}".repeat(60));
        assert!(wide.len() > 90, "the fixture must be past the cut in bytes");
        let out = preview(19025, &wide); // must not panic
        assert!(out.starts_with("  main.rs:19025: "));
        assert_eq!(
            out.chars().count(),
            "  main.rs:19025: ".chars().count() + 90,
            "it did cut, to exactly 90 characters"
        );
    }

    /// One predicate, so the test and its control cannot drift apart.
    fn doubled_on_one_line(line: &str) -> bool {
        let t = line.trim_start();
        t.starts_with("///") && t[3..].contains("///")
    }

    #[test]
    fn no_doc_comment_is_doubled_onto_one_line() {
        let doubled: Vec<(usize, &str)> = crate::source()
            .lines()
            .enumerate()
            .filter(|(_, l)| doubled_on_one_line(l))
            .map(|(i, l)| (i + 1, l))
            .collect();
        assert!(
            doubled.is_empty(),
            "doc comments doubled onto one line:\n{}",
            doubled
                .iter()
                .map(|(n, l)| preview(*n, l))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    #[test]
    fn the_lines_the_rig_reads_are_still_printed() {
        // The contract's own copy of each string does not count as the harness
        // printing it, or this file would satisfy itself for ever.
        let harness = crate::source()
            .split_once("mod log_contract {")
            .map(|(before, _)| before)
            .unwrap_or(crate::source());
        for (line, who_reads_it) in PINNED {
            assert!(
                harness.contains(line),
                "no log line contains {line:?} any more.\n\nThis is read by {who_reads_it}\n\n\
                 If the wording moved on purpose, update it here and in that reader together."
            );
        }
    }

    /// The check must be able to fail, or it is a file that only ever agrees
    /// with itself -- which is what the first version was: it looked for the
    /// string on the same SOURCE LINE as the `println!`, and every one of these
    /// is wrapped, so it went red against a harness that printed all of them.
    #[test]
    fn a_line_that_is_gone_is_noticed() {
        let harness = crate::source()
            .split_once("mod log_contract {")
            .map(|(before, _)| before)
            .unwrap_or(crate::source());
        assert!(
            !harness.contains("a line no harness has ever printed"),
            "the search finds things that are not there"
        );
        assert!(
            harness.contains("listening as"),
            "and does find things that are"
        );
    }
}

/// A real dc-core account in a temp directory, for the tests that need one.
///
/// **No network, and deliberately never configured.** Everything these tests do
/// is local database work, and leaving the account unconfigured is what makes
/// `the_agent_taking_the_turn_is_in_its_own_ring` exercise the case it is about.
///
/// #139 claimed this could not be done from this crate, reasoning from dc-core
/// declaring `mod test_utils` privately. That rules out dc-core's OWN
/// `TestContext` and nothing else: `Accounts` is public and `pitch` in this file
/// already builds one.
#[cfg(test)]
mod a_real_dc_core_account {
    use super::*;

    pub(super) async fn one() -> (deltachat::accounts::Accounts, Context) {
        let dir = vilago_core::test_support::scratch("vilagodc");
        let mut accounts = Accounts::new(dir, true).await.expect("accounts");
        let id = accounts.add_account().await.expect("account");
        let ctx = accounts.get_account(id).expect("context");
        (accounts, ctx)
    }

    /// **A key-contact for `addr` on `ctx`**: dc-core 2.70 took ad-hoc groups
    /// out, so a group admits only contacts with a key. Another account with
    /// that address makes its card, which holds its key, and `ctx` imports it.
    /// Importing a card needs `ctx`'s own key, which needs an address, so an
    /// account with none is given `me@example.org`.
    pub(super) async fn key_contact(
        ctx: &Context,
        name: &str,
        addr: &str,
    ) -> deltachat::contact::ContactId {
        if ctx.get_primary_self_addr().await.is_err() {
            crate::dc::give_test_address(ctx, "me@example.org")
                .await
                .expect("an address");
        }
        let (_accounts, other) = one().await;
        crate::dc::give_test_address(&other, addr)
            .await
            .expect("an address");
        other
            .set_config(crate::dc::Config::Displayname, Some(name))
            .await
            .expect("a name");
        let card = deltachat::contact::make_vcard(&other, &[deltachat::contact::ContactId::SELF])
            .await
            .expect("the card");
        deltachat::contact::import_vcard(ctx, &card)
            .await
            .expect("the card imported")[0]
    }
}

/// **`source()` holds every file of the crate** (#514), in the order its
/// readers depend on.
#[cfg(test)]
mod the_source_is_the_whole_crate {
    /// The modules compiled only for tests, which `source()` puts among the
    /// tests whole. Named here rather than read back the way `source()`
    /// reads them, so a change to that reading is caught.
    const TEST_ONLY: [&str; 6] = [
        "fake_cli.rs",
        "general_tests.rs",
        "hermetic.rs",
        "home_tests.rs",
        "integrations_tests.rs",
        "statics_tests.rs",
    ];

    fn files() -> Vec<std::path::PathBuf> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        let mut dirs = vec![
            root,
            crate::integrations(),
            crate::sshagent(),
            crate::home(),
        ];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    dirs.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    files.push(p);
                }
            }
        }
        files
    }

    /// Each `.rs` under `src/` is in it, found by its opening -- up to where
    /// its code ends, since the code and the tests are placed apart -- so a
    /// return to a hand-kept list that misses one fails here.
    #[test]
    fn every_file_under_src_is_in_the_source() {
        let files = files();
        assert!(
            files.len() >= 40,
            "found {} files: this test is blind",
            files.len()
        );
        for f in &files {
            let text = std::fs::read_to_string(f).unwrap();
            let head: String = text[..crate::code_ends(&text)].chars().take(300).collect();
            assert!(
                crate::source().contains(&head.replace("pub(crate) ", "")),
                "{} is not in source()",
                f.display()
            );
        }
    }

    /// **Nothing but code comes before `log_contract`**, whose tests read
    /// everything before it as the harness: `main.rs` comes first, so its
    /// tests open the test half, and no other file's test module is in the
    /// part they read.
    #[test]
    fn nothing_but_code_comes_before_the_log_contract() {
        let (harness, _) = crate::source()
            .split_once("mod log_contract {")
            .expect("log_contract");
        let inline_test_modules = harness
            .match_indices("\n#[cfg(test)]\n")
            .filter(|(at, _)| {
                harness[at + 1..]
                    .lines()
                    .nth(1)
                    .is_some_and(crate::opens_a_module)
            })
            .count();
        assert_eq!(
            inline_test_modules, 0,
            "a test module comes before log_contract"
        );
    }

    /// **A module compiled only for tests is among the tests**, after
    /// `log_contract`, not in the harness's code.
    #[test]
    fn a_test_only_module_is_among_the_tests() {
        let src = crate::source();
        let tests_start = src.find("mod log_contract {").expect("log_contract");
        for name in TEST_ONLY {
            let f = files()
                .into_iter()
                .find(|p| p.file_name().is_some_and(|n| n == name))
                .unwrap_or_else(|| panic!("{name} is gone: update TEST_ONLY"));
            let text = std::fs::read_to_string(f).unwrap();
            let head: String = text.chars().take(300).collect();
            let at = src
                .find(&head.replace("pub(crate) ", ""))
                .unwrap_or_else(|| panic!("{name} is not in source()"));
            assert!(
                at > tests_start,
                "{name} is placed among the harness's code"
            );
        }
    }
}
