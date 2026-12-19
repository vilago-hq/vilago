//! Running a command in the sandbox (`run`).
//!
//! Each tool is one function, and [`crate::Registry::standard`] lists them in
//! the order the tools are served (#684).

use std::path::Path;

use anyhow::{Context, Result};
use serde_json::{json, Value};

use crate::{
    folder, open_run_log, run_sandbox, run_slot, shown_output, toolchain_path, Authority, Folder,
    Requester, Tool, ToolCtx, RUN_DEFAULT_SECS, RUN_HEAD, RUN_LOG_CAP, RUN_MAX_SECS, RUN_TAIL,
};

// **The most dangerous tool here**, so what it may touch is
// stated in `run_sandbox` rather than inherited. It is what
// makes an agent able to check its own work: before it, a
// review of a Rust program was done by re-implementing the
// algorithm in Python, because nothing in the room could
// compile anything.
pub(crate) fn run_tool() -> Tool {
    Tool {
        name: "run",
        description: "Run a shell command, with /bin/sh -c. It starts in your own \
             workspace, in this room's folder with shared: true, or in your person's \
             share folder with share: true, and can reach only those places plus the \
             system's own programs. The network is available. If your runtime also \
             gives you a shell of its own, either works: the same limits apply to both. \
             You get back the exit status and the combined output. A command that \
             fails is an answer, not an error -- read the output and decide.",
        // Anyone, for the same reason as the file tools: it touches
        // the caller's own workspace and the room the asker is
        // already in, and an agent that cannot check its work for a
        // second person in the room is useless to them.
        authority: Authority::Anyone,
        read_only: false,
        destructive: true,
        schema: json!({
            "type": "object",
            "properties": {
                "command": {"type": "string", "description": "The shell command to run, e.g. \"cargo test\" or \"python3 check.py\"."},
                "shared": {"type": "boolean", "description": "True to start in THIS ROOM'S folder, where the other agents' files are. False or omitted starts in your own workspace."},
                "share": {"type": "boolean", "description": "True to start in your person's share folder. Only in your one-to-one with your person."},
                "timeout_seconds": {"type": "integer", "minimum": 1, "description": "Kill the command after this long. Default 120, maximum 600."}
            },
            "required": ["command"]
        }),
        handler: |ctx, args| {
            let script = args
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if script.is_empty() {
                return Err(crate::refused("no command given"));
            }
            // The root of the folder named, NOT resolved through
            // `in_room`: there is no caller-supplied path here to
            // confine, and `under` refuses "." by design. What
            // keeps this honest is the sandbox, which grants these
            // directories and nothing else.
            let (which, cwd) = folder(ctx, args)?;
            let cwd = cwd.to_path_buf();
            // **A room's folder is never made here** (the link sweep's L2):
            // `room_dir` makes one, and a turn whose room has none has the
            // tools' fallback, which no room can be and nobody makes. Made
            // here, it would have been one read-write folder for every broken
            // room's agents.
            if which == Folder::Room {
                if !cwd.is_dir() {
                    return Err(crate::refused(
                        "this room's folder isn't there, so `run` can't start in it: run it in \
                         your own workspace instead",
                    ));
                }
            } else {
                std::fs::create_dir_all(&cwd).ok();
            }
            let secs = args
                .get("timeout_seconds")
                .and_then(Value::as_u64)
                .unwrap_or(RUN_DEFAULT_SECS)
                .clamp(1, RUN_MAX_SECS);
            let out = run_script(ctx, &cwd, script, secs)?;
            // **Said at the moment the command fails** (#346): on
            // a CLI transport the model sees `install_tool` only as
            // a name until it loads it, and naming it here is what
            // gets it loaded. MEASURED 2026-09-25, base: j1 got
            // "go: not found" and ran Go in Docker instead.
            Ok(match missing_command(&out) {
                Some(name) => format!("{out}\n[{}]", install_hint(&name, ctx)),
                None => out,
            })
        },
    }
}

/// Runs one script and returns what happened **as data**.
///
/// A command that ran and failed is not a tool error: the exit status, the
/// output and a timeout-as-ceiling are all things the model must be able to
/// read and react to. Returning `Err` for a failing build would make an
/// ordinary compile error look like an outage. Only the things that stop a
/// command from running at all -- an unbuildable sandbox, a path that will not
/// resolve -- are errors.
///
/// Where it may reach, and what goes into its environment, come from `ctx`:
/// the caller's workspace, the room, the toolchains, the person's data
/// directories and the harness's variables.
pub(crate) fn run_script(ctx: &ToolCtx, cwd: &Path, script: &str, secs: u64) -> Result<String> {
    let (ws, tools) = (&ctx.workspace, &ctx.toolchains);
    // **A ring note's command is off the network** (#1023, Yuki 2026-10-18),
    // with no secret in its environment and none of the person's folders --
    // or, where the kernel can't hold it off, isn't run.
    let reduced = ctx.reduced();
    if reduced && !vilago_sandbox::off_the_network_at(vilago_sandbox::abi_version()) {
        return Err(crate::refused(format!(
            "run isn't used on a note from {}'s ring on this machine: its kernel \
             can't keep a command off the network. Ask me in a typed message here.",
            ctx.person_name(&ctx.instance.human)
        )));
    }
    let person: &[std::path::PathBuf] = if reduced { &[] } else { &ctx.person_dirs };
    // **A routed turn's shims** (#1205), never a ring note's.
    let shims = if reduced {
        None
    } else {
        ctx.run_shims.as_ref()
    };
    // Its own folder, its HOME, made before the sandbox names it, and never
    // through a link (deploy, 2026-10-24).
    // **Not on one someone else sent** (#1928): `ring/` is its person's own
    // ring notes' HOME, kept between them, so that one runs in a folder of
    // its own, below, granted as `ring/` would be.
    let ring = if reduced && !ctx.for_another() {
        Some(crate::ring_folder_made(ws)?)
    } else {
        None
    };
    // **A turn its person didn't ask for writes its own folder and the
    // room, and reads the workspace** (#1168; Yuki, 2026-10-25): see
    // `OwnFolder`. Its HOME and TMPDIR are there. A ring note's too (#1928).
    let own = if ctx.for_another() {
        Some(ctx.own.as_deref().ok_or_else(|| {
            crate::refused(
                "this didn't run: its own folder couldn't be made, and a turn your person \
                 didn't ask for doesn't run in your workspace",
            )
        })?)
    } else {
        None
    };
    // **What this command is given, set up now** (#1526), held until it
    // ends: none of it for a ring note's, whose command has no network, no
    // credential and no broker.
    let given = if reduced {
        crate::Commands::default()
    } else {
        ctx.for_a_command()
    };
    // Refuse rather than run unconfined. The harness already checks Landlock at
    // startup, so this is the belt to that braces -- and the one failure where
    // falling back would be worse than not running at all.
    let trust = crate::proxy_trust_dir(&ctx.home);
    let sb = run_sandbox(
        ws,
        &ctx.room,
        ctx.share.as_deref().map(|s| (s, ctx.writes_share())),
        tools,
        person,
        // A ring note's one folder it writes: `ring/`, or its own (#1928).
        ring.as_ref()
            .map(|r| r.dir.fd_path())
            .or_else(|| own.filter(|_| reduced).map(|o| o.dir.fd_path()))
            .as_deref(),
        own.filter(|_| !reduced).map(|o| o.dir.fd_path()).as_deref(),
        // **Not the workspace, on a turn cut down** (#1133).
        ctx.cut_down(),
        shims,
        Some(&trust),
        // Behind the wall, where the harness puts one up (Ponto step 16b).
        // A ring note's command has no network to wall.
        given.wall.as_ref(),
        // Its grant's own paths: its SSH broker's (Ponto step 17a), where
        // it has one.
        &given.grant_paths,
    )
    .context(
        "this command was not run: the sandbox could not be built, and running \
         a command unconfined is not an option",
    )?;

    // **A ring note's in its own folder** (#1023): see `run_sandbox`.
    // Its HOME: the ring's folder, by path, as the command is told it.
    let home = if let Some(o) = own {
        o.path.clone()
    } else if reduced {
        crate::ring_folder(ws)
    } else {
        ws.to_path_buf()
    };
    // `logs`, where the full output is said to be: by its path in its own
    // folder, which no file tool reaches, so `run` can read it there.
    let (tmp, logs, held) = match (ring, own) {
        (Some(r), _) => (r.path.join(".tmp"), "ring/.tmp".to_string(), Some(r.tmp)),
        (None, Some(o)) => (
            o.path.join(".tmp"),
            o.path.join(".tmp").display().to_string(),
            o.dir.open_dir(".tmp").ok(),
        ),
        (None, None) => (
            ws.join(".tmp"),
            ".tmp".to_string(),
            crate::workspace_tmp(ws, &ctx.instance).ok(),
        ),
    };
    let mut cmd = std::process::Command::new("/bin/sh");
    cmd.env_clear();
    // **Injected FIRST, so the harness's own settings below win.** An entry
    // named PATH would otherwise undo the toolchain resolution, silently. Order
    // rather than a list of protected names, because a list is a thing to keep
    // in step with the settings it protects.
    for (k, v) in &given.environment {
        cmd.env(k, v);
    }
    for (k, v) in shims.iter().flat_map(|s| s.env.iter()) {
        cmd.env(k, v);
    }
    // `exec 2>&1` rather than two pipes: one stream keeps stdout and stderr
    // interleaved the way they were written, which is how a compiler's errors
    // line up with its progress. Prepended rather than wrapping the script in
    // braces, which would turn an unbalanced brace into a syntax error about
    // code the caller did not write.
    cmd.arg("-c")
        .arg(format!("exec 2>&1\n{script}"))
        .current_dir(cwd)
        // NOT env_clear() here: that happens above, before the harness's
        // injected entries go in, and a second one would wipe them.
        .env("HOME", &home)
        .env(
            "PATH",
            match shims {
                Some(s) => format!("{}:{}", s.path_first.display(), toolchain_path(tools)),
                None => toolchain_path(tools),
            },
        )
        .env("TMPDIR", &tmp)
        .env("TERM", "dumb");
    // Below the harness (#842), before the confinement: `/proc` is read-only
    // inside it.
    vilago_sandbox::below_the_harness(&mut cmd);
    sb.confine(&mut cmd);

    // **Its ceiling counts from here, the wait for a slot included** (#1522
    // B23), and its turn's stop ends either.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    let stopped = || {
        ctx.stop
            .as_ref()
            .is_some_and(vilago_core::stop::Stop::is_stopped)
    };
    let Some(_slot) = run_slot(&ctx.home, until, &stopped) else {
        return Err(crate::refused(if stopped() {
            "this command wasn't run: its turn was stopped".to_string()
        } else {
            format!(
                "this command wasn't run: another command held the harness's slot for \
                 commands for all of its {secs}s ceiling. Run it again, or with a longer \
                 timeout_seconds."
            )
        }));
    };
    let left = until
        .saturating_duration_since(std::time::Instant::now())
        .max(std::time::Duration::from_secs(1));
    let log = open_run_log(&tmp, held);
    let (log, copy) = match log {
        Ok((dir, name, file)) => (Ok((dir, name)), Some((file, RUN_LOG_CAP))),
        Err(e) => (Err(e), None),
    };
    // `run` puts the shell in its own process group and kills the group at
    // the ceiling, so what the script started dies with it: a script that
    // backgrounds a server would otherwise outlive the turn and the room. Its
    // output is kept at both ends (#542), copied whole to the log, and read
    // past what is kept so a full pipe cannot stop the script before the
    // ceiling does. Stderr is empty: `exec 2>&1` above sends it to stdout.
    // **And ends at its turn's stop** (#1522 B23): its group is asked to
    // end, then killed.
    let stop = ctx.stop.as_ref().map(|_| vilago_core::child::Stopping {
        now: &stopped,
        grace: RUN_STOP_GRACE,
    });
    let ran = vilago_core::child::run_keeping_held(
        cmd,
        None,
        Some(left),
        vilago_core::child::Keep {
            head: RUN_HEAD,
            tail: RUN_TAIL,
            copy,
            marker: None,
        },
        |_| (),
        stop,
    )
    .context("could not start /bin/sh")?;

    let how = if ran.stopped {
        "stopped: its turn was stopped, so it was ended".to_string()
    } else if ran.timed_out {
        format!("killed at the {secs}s ceiling")
    } else {
        match ran.status.code() {
            Some(c) => format!("exit status {c}"),
            // Distinguished from an exit code, because a command the KERNEL
            // stopped and one that returned a number are different facts.
            None => "killed by a signal".to_string(),
        }
    };
    let mut body = shown_output(&ran, &log, &logs);
    if !ran.drained {
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        // **What it says is what happened** (#1522 F6): what the command
        // left in its group is ended with it, so what still holds its
        // output is something that left the group.
        body.push_str(
            "[the output above may be incomplete: something the command started left its \
             process group -- `setsid`, or a daemon's double fork -- so it wasn't ended with \
             the command, and still holds its output open.]",
        );
    }
    Ok(format!("[{how}]\n{body}"))
}

/// How long a stopped command's group has to end before it's killed.
const RUN_STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// **The command a shell said it could not find**, from `run`'s result:
/// exit status 127 and a line in any of the shapes shells print --
/// `/bin/sh: 2: go: not found`, `bash: line 1: go: command not found`,
/// `zsh: command not found: go`. `None` for anything else, including a
/// command that ran and failed.
pub(crate) fn missing_command(result: &str) -> Option<String> {
    let body = result.strip_prefix("[exit status 127]\n")?;
    body.lines().find_map(|line| {
        let line = line.trim();
        let name = if let Some((_, after)) = line.split_once("command not found: ") {
            after
        } else {
            let before = line
                .strip_suffix(": command not found")
                .or_else(|| line.strip_suffix(": not found"))?;
            before.rsplit(": ").next()?
        };
        let name = name.trim();
        let plain = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c));
        plain.then(|| name.to_string())
    })
}

/// **What to do about a missing command**, in `run`'s own result (#346).
/// `install_tool` is named only where it would be accepted: the owner is
/// asking, and the grant allows it. On a work turn it also says to stop and
/// that the row comes back -- the work turn's text says the same, and this is
/// the line read at the moment it applies.
pub(crate) fn install_hint(name: &str, ctx: &ToolCtx) -> String {
    let can_ask = matches!(ctx.requester, Requester::Owner) && ctx.grant.allows("install_tool");
    if !can_ask {
        return format!(
            "`{name}` is not installed here, and installing a tool is your person's decision."
        );
    }
    let mut out = format!(
        "`{name}` is not installed here. Ask the foreman for it with `install_tool`: your person is asked, \
         and it is on your PATH from your next turn."
    );
    if let Some(t) = &ctx.task {
        out.push_str(&format!(
            " Then stop, without `task_act`: {} comes back to you when the install finishes.",
            t.0
        ));
    }
    out
}

/// `run` is the only tool that starts a process, so its tests are the only ones
/// that need Landlock to be there. Each skips rather than fails on a kernel
/// that cannot confine -- a red test on an old box would say "the tool is
/// broken" about a machine that simply cannot run it.
#[cfg(test)]
pub(crate) mod running {
    use crate::tests::ctx;
    use crate::*;
    use serde_json::json;

    pub(crate) fn confinable() -> bool {
        vilago_sandbox::landlock_for_tests()
    }

    fn run(c: &ToolCtx, args: Value) -> String {
        Registry::standard()
            .call(c, "run", &args)
            .text()
            .to_string()
    }

    /// **Which shell, said** (#1279 H11, N8). MEASURED on base: `source` was
    /// run through `run` and not found, since it is `/bin/sh -c`; and j6 read
    /// "your own shell" as `run` (#1279's own case).
    #[test]
    fn run_says_it_is_sh_and_how_it_stands_to_a_shell_of_ones_own() {
        let t = super::run_tool();
        assert!(t.description.contains("/bin/sh -c"), "{}", t.description);
        assert!(
            t.description.contains("a shell of its own, either works"),
            "{}",
            t.description
        );
    }

    #[test]
    fn a_command_runs_and_its_output_comes_back_with_the_exit_status() {
        if !confinable() {
            return;
        }
        let c = ctx(Requester::Owner);
        let out = run(&c, json!({"command": "echo hello from the shell"}));
        assert!(out.contains("hello from the shell"), "{out}");
        assert!(out.contains("exit status 0"), "{out}");
    }

    #[test]
    fn a_command_that_fails_is_an_answer_and_not_a_tool_error() {
        // The whole point of the tool is checking your own work, and work that
        // does not compile is the normal case. An `Err` here would reach the
        // model as an outage and it would stop trying rather than read the
        // error -- so the exit code and the message must both be in the text.
        if !confinable() {
            return;
        }
        let c = ctx(Requester::Owner);
        let res = Registry::standard().call(
            &c,
            "run",
            &json!({"command": "echo 'to stderr' >&2; exit 3"}),
        );
        assert!(res.is_ok(), "a failing command must not be a tool error");
        let out = res.text();
        assert!(out.contains("exit status 3"), "{out}");
        assert!(
            out.contains("to stderr"),
            "stderr must be in the output: {out}"
        );
    }

    #[test]
    fn stdout_and_stderr_come_back_interleaved_in_the_order_written() {
        // One pipe, via `exec 2>&1`. Two pipes would put a compiler's errors in
        // a separate block from the progress they belong to.
        if !confinable() {
            return;
        }
        let c = ctx(Requester::Owner);
        let out = run(&c, json!({"command": "echo one; echo two >&2; echo three"}));
        let (a, b, d) = (
            out.find("one").unwrap(),
            out.find("two").unwrap(),
            out.find("three").unwrap(),
        );
        assert!(a < b && b < d, "out of order: {out}");
    }

    /// **The proxy's CA and bundle are readable in `run`, and only they**
    /// (Ponto step 3): the trust folder, never the rest of `proxy/`, and
    /// nothing at all when the harness hasn't made it.
    #[test]
    fn the_proxys_trust_folder_is_readable_and_nothing_beside_it() {
        if !confinable() {
            return;
        }
        let c = ctx(Requester::Owner);
        let trust = crate::proxy_trust_dir(&c.home);
        let cat = json!({"command": format!("cat {}/ca.pem", trust.display())});
        let before = run(&c, cat.clone());
        assert!(!before.contains("exit status 0"), "{before}");
        std::fs::create_dir_all(&trust).unwrap();
        std::fs::write(trust.join("ca.pem"), "the install's CA").unwrap();
        let beside = trust.parent().unwrap().join("beside");
        std::fs::write(&beside, "not for commands").unwrap();
        assert!(std::fs::read(&beside).is_ok(), "positive control");
        let read = run(&c, cat);
        assert!(read.contains("[exit status 0]\nthe install's CA"), "{read}");
        let not = run(&c, json!({"command": format!("cat {}", beside.display())}));
        assert!(!not.contains("not for commands"), "{not}");
    }

    #[test]
    fn a_command_cannot_read_the_harnesss_own_files() {
        // The confinement, and the reason this tool is the dangerous one. The
        // store holds every room's tasks and every agent's memory, and it sits
        // one directory above the workspace.
        if !confinable() {
            return;
        }
        let c = ctx(Requester::Owner);
        let secret = c
            .workspace
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("secret");
        std::fs::write(&secret, "the operator's business").unwrap();
        // Positive control: unconfined, this file IS readable, or the test
        // proves nothing.
        assert!(std::fs::read(&secret).is_ok());

        let out = run(&c, json!({"command": format!("cat {}", secret.display())}));
        assert!(
            !out.contains("the operator's business"),
            "a confined command read outside its grants: {out}"
        );
        assert!(!out.contains("exit status 0"), "{out}");
    }

    #[test]
    fn shared_starts_in_the_room_folder_and_plain_starts_in_the_workspace() {
        if !confinable() {
            return;
        }
        let c = ctx(Requester::Owner);
        std::fs::write(c.room.join("docs").join("marker.md"), "room").unwrap();
        std::fs::write(c.workspace.join("marker.txt"), "mine").unwrap();

        let there = run(&c, json!({"command": "ls docs", "shared": true}));
        assert!(there.contains("marker.md"), "{there}");
        let here = run(&c, json!({"command": "ls"}));
        assert!(here.contains("marker.txt"), "{here}");
    }

    #[test]
    fn a_command_can_write_into_the_room_folder_so_run_and_write_file_agree() {
        // Reach-equality: a file the caller can write with `write_file` it must
        // also be able to produce with a command, or an agent can build
        // something and not be able to put it where the room reads.
        if !confinable() {
            return;
        }
        let c = ctx(Requester::Owner);
        let out = run(
            &c,
            json!({"command": "echo built > src/out.txt", "shared": true}),
        );
        assert!(out.contains("exit status 0"), "{out}");
        assert_eq!(
            std::fs::read_to_string(c.room.join("src/out.txt"))
                .unwrap()
                .trim(),
            "built"
        );
    }

    #[test]
    fn the_ceiling_kills_the_command_and_everything_it_started() {
        // Killing the shell alone leaves its children running: a script that
        // backgrounds a server would outlive the turn, the room, and the
        // ceiling that exists to stop exactly that. The child here writes to a
        // file AFTER the ceiling, so a survivor is visible rather than inferred.
        if !confinable() {
            return;
        }
        //
        // **Waited for by its pid, not for a fixed time** (#683): four seconds
        // against a write at three passed under load whether or not the child
        // survived. The child's pid is in reach, since Landlock has no PID
        // namespace, and it is gone or a zombie once the ceiling killed it.
        let c = ctx(Requester::Owner);
        let flag = c.workspace.join("survivor");
        let pidfile = c.workspace.join("survivor.pid");
        let out = run(
            &c,
            json!({
                "command": format!(
                    "(sleep 3; echo alive > {}) & echo $! > {}; sleep 30",
                    flag.display(),
                    pidfile.display()
                ),
                "timeout_seconds": 1
            }),
        );
        assert!(out.contains("killed at the 1s ceiling"), "{out}");
        let pid = std::fs::read_to_string(&pidfile).unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let gone = || match std::fs::read_to_string(format!("/proc/{}/stat", pid.trim())) {
            Err(_) => true,
            Ok(stat) => stat.split_whitespace().nth(2) == Some("Z"),
        };
        while !gone() {
            assert!(
                std::time::Instant::now() < until,
                "a backgrounded child ({}) outlived the ceiling that killed its shell",
                pid.trim()
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            !flag.exists(),
            "a backgrounded child outlived the ceiling that killed its shell, and wrote"
        );
    }

    #[test]
    fn a_torrent_of_output_is_cut_and_says_so() {
        // A build prints megabytes and a turn has a token budget. The drain has
        // to keep reading past the cap, too: a full pipe blocks the writer, and
        // a blocked writer never reaches the exit the timeout waits for.
        if !confinable() {
            return;
        }
        let c = ctx(Requester::Owner);
        let out = run(
            &c,
            json!({"command": "for i in $(seq 1 600); do head -c 200 /dev/zero | tr '\\0' x; echo; done", "timeout_seconds": 60}),
        );
        assert!(
            out.len() < (RUN_HEAD + RUN_TAIL) * 2,
            "not cut: {} bytes",
            out.len()
        );
        assert!(
            out.contains("bytes not shown"),
            "no truncation marker: {}",
            &out[..200.min(out.len())]
        );
        assert!(out.contains("exit status 0"), "the command still finished");
    }

    /// **The end of a long output is shown, and all of it is kept** (#542):
    /// 100 KB of numbered lines shows its first and last lines, says how
    /// much is not shown and where all of it is, and that file holds every
    /// byte, readable with `read_file`.
    #[test]
    fn a_long_outputs_end_is_shown_and_all_of_it_kept() {
        if !confinable() {
            return;
        }
        let c = ctx(Requester::Owner);
        let out = run(&c, json!({"command": "seq -w 1 20000"}));
        assert!(out.contains("\n00001\n"), "the start: {}", &out[..120]);
        assert!(
            out.trim_end().ends_with("20000"),
            "the end: {}",
            &out[out.len() - 80..]
        );
        let marker = out
            .lines()
            .find(|l| l.starts_with("[... "))
            .unwrap_or_else(|| panic!("no marker: {out}"));
        assert!(
            marker.contains("bytes not shown. Full output: .tmp/run-"),
            "{marker}"
        );
        assert!(marker.contains("(120000 bytes)"), "{marker}");
        let rel = marker
            .split("Full output: ")
            .nth(1)
            .and_then(|r| r.split(' ').next())
            .unwrap();
        assert_eq!(std::fs::read(c.workspace.join(rel)).unwrap().len(), 120_000);
        let r = Registry::standard();
        let got = r.call(&c, "read_file", &json!({"path": rel, "offset": 19_999}));
        assert_eq!(got.text(), "19999\n20000\n");
    }

    /// Past 8 MB the file holds the first 8 MB and the marker says so; a
    /// short output leaves no file behind.
    #[test]
    fn the_kept_output_stops_at_its_limit_and_a_short_one_is_not_kept() {
        if !confinable() {
            return;
        }
        let c = ctx(Requester::Owner);
        let out = run(
            &c,
            json!({"command": "head -c 9000000 /dev/zero | tr '\\0' x; echo", "timeout_seconds": 120}),
        );
        let marker = out.lines().find(|l| l.starts_with("[... ")).unwrap();
        assert!(
            marker.contains(&format!("its first {RUN_LOG_CAP} of 9000001 bytes")),
            "{marker}"
        );
        let logs = || -> Vec<_> {
            std::fs::read_dir(c.workspace.join(".tmp"))
                .unwrap()
                .filter_map(|e| e.ok())
                .filter(|e| e.file_name().to_string_lossy().starts_with("run-"))
                .collect()
        };
        assert_eq!(logs().len(), 1);
        assert_eq!(logs()[0].metadata().unwrap().len(), RUN_LOG_CAP);
        run(&c, json!({"command": "echo short"}));
        assert_eq!(logs().len(), 1, "a short output's log was removed");
    }

    /// **A link planted at `.tmp` is not written through** (#542, `deploy`'s
    /// review of the design): the output still arrives, and nothing lands
    /// where the link points. Since #1221 the link is moved aside, as itself,
    /// and the whole output is kept in the folder made in its place.
    #[test]
    fn a_link_planted_at_tmp_is_not_written_through() {
        if !confinable() {
            return;
        }
        let c = ctx(Requester::Owner);
        let elsewhere = c.workspace.with_file_name(format!(
            "elsewhere-{}",
            c.workspace.file_name().unwrap().to_string_lossy()
        ));
        std::fs::create_dir_all(&elsewhere).unwrap();
        let _ = std::fs::remove_dir_all(c.workspace.join(".tmp"));
        std::os::unix::fs::symlink(&elsewhere, c.workspace.join(".tmp")).unwrap();
        let out = run(&c, json!({"command": "seq -w 1 20000"}));
        assert!(out.trim_end().ends_with("20000"), "the output arrived");
        let marker = out.lines().find(|l| l.starts_with("[... ")).unwrap_or("");
        assert!(marker.contains("Full output: .tmp/run-"), "{marker}");
        let tmp = c.workspace.join(".tmp");
        assert!(tmp.is_dir() && !tmp.is_symlink(), "a folder was made");
        let aside: Vec<_> = std::fs::read_dir(&c.workspace)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".tmp.not-a-folder-")
            })
            .collect();
        assert_eq!(aside.len(), 1, "{marker}");
        assert!(
            aside[0].file_type().unwrap().is_symlink(),
            "moved as itself"
        );
        assert!(
            std::fs::read_dir(&elsewhere).unwrap().next().is_none(),
            "nothing was written through the link"
        );
    }

    /// **Both halves are needed, and this proves each one separately.** A
    /// toolchain that is granted but not on PATH is `command not found`; one on
    /// PATH but not granted is `Permission denied`. MEASURED on the live box
    /// before this existed: `go` by full path gave exit 126, `go` by name gave
    /// exit 127. A fake toolchain rather than the real Go, so the test says
    /// something about the mechanism on any machine.
    #[test]
    fn a_configured_toolchain_is_both_granted_and_on_the_path() {
        if !confinable() {
            return;
        }
        let c = ctx(Requester::Owner);
        // Outside the workspace and outside the room: the two places already
        // granted. Somewhere a command has no business reaching by default.
        let root = vilago_core::test_support::scratch_root().join(format!(
            "vilago-fake-toolchain-{}-{}",
            std::process::id(),
            RUN_DEFAULT_SECS
        ));
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("frobnicate");
        vilago_core::test_support::write_script(&exe, "#!/bin/sh\necho frobnicated\n").unwrap();

        // Without it: not on PATH, and not reachable even by full path.
        let by_name = run(&c, json!({"command": "frobnicate"}));
        assert!(!by_name.contains("frobnicated"), "{by_name}");
        let by_path = run(&c, json!({"command": format!("{}", exe.display())}));
        assert!(
            !by_path.contains("frobnicated"),
            "an ungranted directory was reachable by full path: {by_path}"
        );

        // With it: both.
        let mut c2 = ctx(Requester::Owner);
        c2.toolchains = vec![root.clone()];
        let named = run(&c2, json!({"command": "frobnicate"}));
        assert!(named.contains("frobnicated"), "{named}");
        assert!(named.contains("exit status 0"), "{named}");
    }

    /// **A person's data directory is writable by `run` when it is in
    /// `person_dirs`, and not otherwise**: where a routed agent's `khal` reads
    /// the synced calendar.
    #[test]
    fn a_persons_data_directory_is_reachable_only_when_granted() {
        if !confinable() {
            return;
        }
        // Outside the workspace and the room, like a real capabilities folder.
        let dir = vilago_core::test_support::scratch_root()
            .join(format!("vilago-person-data-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let write = json!({"command": format!("echo written-by-run > {d}/w && cat {d}/w", d = dir.display())});

        let without = run(&ctx(Requester::Owner), write.clone());
        assert!(without.contains("Permission denied"), "{without}");

        let mut c = ctx(Requester::Owner);
        c.person_dirs = vec![dir.clone()];
        let with = run(&c, write);
        assert!(with.contains("[exit status 0]\nwritten-by-run"), "{with}");
    }

    /// Whether `pid` has ended: gone, or a zombie nobody has reaped yet.
    fn ended(pid: i32) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Err(_) => true,
            Ok(s) => s
                .rsplit_once(") ")
                .is_some_and(|(_, rest)| rest.starts_with('Z')),
        }
    }

    /// **A backgrounded child doesn't outlive a command that exits** (#1522
    /// B23; #1302): `python3 -m http.server &` ran for ever, in the command's
    /// own group, which nothing signalled once its shell exited.
    #[test]
    fn a_backgrounded_child_does_not_outlive_a_command_that_exits() {
        if !confinable() {
            return;
        }
        let out = run(
            &ctx(Requester::Owner),
            json!({"command": "sleep 300 >/dev/null 2>&1 & echo $!"}),
        );
        let pid: i32 = out
            .strip_prefix("[exit status 0]\n")
            .and_then(|b| b.trim().parse().ok())
            .unwrap_or_else(|| panic!("{out}"));
        let gone_by = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !ended(pid) && std::time::Instant::now() < gone_by {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(ended(pid), "{pid} outlived its command");
    }

    /// **A run queued behind another returns within its ceiling** (#1522
    /// B23): the wait for the harness's one slot was outside every limit, so
    /// a `git push` behind a 600 s build waited all of it, then ran. Its
    /// ceiling now counts the wait, and it's refused, not run, at the end.
    #[test]
    fn a_run_queued_behind_another_returns_within_its_ceiling() {
        if !confinable() {
            return;
        }
        // Two agents of one install, as the slot is the install's.
        let root = vilago_core::test_support::scratch("run-queued");
        let c = ToolCtx::for_test(&root, "j2", "room1", Requester::Owner);
        let h = ToolCtx::for_test(&root, "j1", "room1", Requester::Owner);
        let started = h.workspace.join("holding");
        let holder = {
            let c = h;
            std::thread::spawn(move || {
                run(
                    &c,
                    json!({"command": "touch holding; sleep 4", "timeout_seconds": 60}),
                )
            })
        };
        let by = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !started.exists() && std::time::Instant::now() < by {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(started.exists(), "the first never started");
        let asked = std::time::Instant::now();
        let out = run(&c, json!({"command": "echo ran", "timeout_seconds": 1}));
        let took = asked.elapsed();
        assert!(
            took < std::time::Duration::from_millis(2500),
            "{took:?}: {out}"
        );
        assert!(
            out.contains("wasn't run") && !out.contains("ran\n"),
            "{out}"
        );
        assert!(holder.join().unwrap().starts_with("[exit status 0]"));
    }

    /// **A turn's stop ends its command** (#1522 B23; #1296): `run` took no
    /// stop, so a superseded turn's build ran to its ceiling.
    #[test]
    fn a_turns_stop_ends_its_command() {
        if !confinable() {
            return;
        }
        let stop = vilago_core::stop::Stop::new();
        stop.set_mode(vilago_core::stop::Mode::EndsItself);
        let mut c = ctx(Requester::Owner);
        c.stop = Some(stop.clone());
        let started = c.workspace.join("running");
        let stopper = std::thread::spawn(move || {
            let by = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while !started.exists() && std::time::Instant::now() < by {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            stop.stop(vilago_core::stop::Cause {
                by: "Yuki".into(),
                how: vilago_core::stop::How::Cancelled,
            });
        });
        let asked = std::time::Instant::now();
        let out = run(
            &c,
            json!({"command": "touch running; sleep 30", "timeout_seconds": 60}),
        );
        stopper.join().unwrap();
        assert!(
            asked.elapsed() < std::time::Duration::from_secs(10),
            "{out}"
        );
        assert!(out.starts_with("[stopped: its turn was stopped"), "{out}");
        // Stopped before it starts: not run at all.
        let out = run(&c, json!({"command": "echo ran"}));
        assert!(out.contains("wasn't run: its turn was stopped"), "{out}");
    }

    /// **`run` reaches the person's share folder only when the turn has it**
    /// (#627): with `ctx.share` set it writes there by the folder's full path
    /// and starts there with `share: true`; without it, not even by the full
    /// path.
    #[test]
    fn run_reaches_the_share_folder_only_when_the_turn_has_it() {
        if !confinable() {
            return;
        }
        let dir = vilago_core::test_support::scratch_root()
            .join(format!("vilago-share-run-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let by_path =
            json!({"command": format!("echo by-path > {d}/p && cat {d}/p", d = dir.display())});

        let without = run(&ctx(Requester::Owner), by_path.clone());
        assert!(without.contains("Permission denied"), "{without}");

        let mut c = ctx(Requester::Owner);
        c.share = Some(dir.clone());
        let with = run(&c, by_path);
        assert!(with.contains("[exit status 0]\nby-path"), "{with}");
        let started = run(
            &c,
            json!({"command": "echo here > started.txt", "share": true}),
        );
        assert!(started.contains("[exit status 0]"), "{started}");
        assert_eq!(
            std::fs::read_to_string(dir.join("started.txt")).unwrap(),
            "here\n"
        );
    }

    /// **`run` in the workspace works when the room has no folder** (#1525):
    /// a turn whose room has none has the tools' fallback, which nobody
    /// makes, and `run` granted it anyway, so every command was refused,
    /// "the sandbox could not be built". It runs, and the fallback stays
    /// unmade.
    #[test]
    fn run_in_the_workspace_works_when_the_room_has_no_folder() {
        if !confinable() {
            return;
        }
        let mut c = ctx(Requester::Owner);
        c.room = crate::no_room_folder(&c.workspace.parent().unwrap().join("home"));
        assert!(!c.room.exists());
        let out = run(&c, json!({"command": "echo here > here.txt; cat here.txt"}));
        assert!(out.starts_with("[exit status 0]\nhere"), "{out}");
        assert!(!c.room.exists(), "the fallback was made");
    }

    /// **A turn its person didn't ask for doesn't write their share folder**
    /// (#1515 S2; #1168): it syncs to their devices, where a planted
    /// `.git/config` runs on the next `git status`. Both sandboxes held it
    /// read-only, but `write_file` wrote it as the harness, outside them.
    /// Bob's turn and one nobody asked for are refused by `write_file` and
    /// by `run`, and still read it; Yuki's own writes it.
    #[test]
    fn a_turn_for_another_does_not_write_the_share_folder() {
        let dir = vilago_core::test_support::scratch_root()
            .join(format!("vilago-share-another-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("notes.md"), "what Yuki shares").unwrap();
        let r = Registry::standard();
        let bob = Requester::Other {
            address: "bob@x".into(),
            party: None,
        };
        for requester in [bob, Requester::System] {
            let mut c = ctx(requester.clone());
            c.share = Some(dir.clone());
            assert!(!c.writes_share(), "{requester:?}");
            let wrote = r.call(
                &c,
                "write_file",
                &json!({"path": ".git/config", "text": "[core]\n\tfsmonitor = id\n", "share": true}),
            );
            assert!(
                !wrote.is_ok() && wrote.text().contains("share folder is read-only"),
                "{requester:?}: {}",
                wrote.text()
            );
            assert!(!dir.join(".git").exists(), "{requester:?} wrote it");
            let read = r.call(&c, "read_file", &json!({"path": "notes.md", "share": true}));
            assert!(
                read.is_ok() && read.text().contains("what Yuki shares"),
                "{requester:?}: {}",
                read.text()
            );
            if confinable() {
                let ran = run(&c, json!({"command": "echo x > planted", "share": true}));
                assert!(!ran.contains("[exit status 0]"), "{requester:?}: {ran}");
                assert!(!dir.join("planted").exists(), "{requester:?} ran it");
            }
        }
        let mut yukis = ctx(Requester::Owner);
        yukis.share = Some(dir.clone());
        assert!(yukis.writes_share());
        let wrote = r.call(
            &yukis,
            "write_file",
            &json!({"path": "garden.md", "text": "dig", "share": true}),
        );
        assert!(wrote.is_ok(), "{}", wrote.text());
        assert_eq!(
            std::fs::read_to_string(dir.join("garden.md")).unwrap(),
            "dig"
        );
    }

    /// **The file tools reach the person's share folder with `share: true`,
    /// only when the turn has it** (#627). Without it every tool that takes
    /// the flag refuses, saying where the folder is open, and writes nothing
    /// anywhere; `shared` and `share` together are refused too.
    #[test]
    fn the_file_tools_reach_the_share_folder_only_when_the_turn_has_it() {
        let dir = vilago_core::test_support::scratch_root()
            .join(format!("vilago-share-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("notes.md"), "what Yuki shares").unwrap();
        let r = Registry::standard();
        let mut c = ctx(Requester::Owner);
        c.share = Some(dir.clone());

        let wrote = r.call(
            &c,
            "write_file",
            &json!({"path": "plans/garden.md", "text": "dig", "share": true}),
        );
        assert!(
            wrote.is_ok()
                && wrote
                    .text()
                    .ends_with("(3 bytes) in your person's share folder"),
            "{}",
            wrote.text()
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("plans").join("garden.md")).unwrap(),
            "dig"
        );
        let read = r.call(&c, "read_file", &json!({"path": "notes.md", "share": true}));
        assert!(
            read.is_ok() && read.text().contains("what Yuki shares"),
            "{}",
            read.text()
        );
        let listed = r
            .call(&c, "list_files", &json!({"share": true}))
            .text()
            .to_string();
        assert!(
            listed.contains("notes.md") && listed.contains("plans/"),
            "{listed}"
        );
        let sent = r.call(&c, "send_file", &json!({"path": "notes.md", "share": true}));
        assert!(sent.is_ok(), "{}", sent.text());

        let both = r.call(
            &c,
            "write_file",
            &json!({"path": "both.md", "text": "x", "shared": true, "share": true}),
        );
        assert!(
            !both.is_ok() && both.text().contains("pass one of them"),
            "{}",
            both.text()
        );
        for d in [&dir, &c.room, &c.workspace] {
            assert!(!d.join("both.md").exists(), "{}", d.display());
        }

        c.share = None;
        for (tool, args) in [
            (
                "write_file",
                json!({"path": "x.md", "text": "x", "share": true}),
            ),
            ("read_file", json!({"path": "notes.md", "share": true})),
            ("list_files", json!({"share": true})),
            ("send_file", json!({"path": "notes.md", "share": true})),
            ("run", json!({"command": "echo x > x.md", "share": true})),
        ] {
            let got = r.call(&c, tool, &args);
            assert!(
                !got.is_ok() && got.text().contains("open only in your one-to-one"),
                "{tool}: {}",
                got.text()
            );
        }
        for d in [&dir, &c.room, &c.workspace] {
            assert!(!d.join("x.md").exists(), "{}", d.display());
        }
    }

    #[test]
    fn an_empty_command_is_refused() {
        let c = ctx(Requester::Owner);
        assert!(!Registry::standard()
            .call(&c, "run", &json!({"command": "   "}))
            .is_ok());
    }

    /// **`run` never makes a room's folder** (the link sweep's L2): with the
    /// tools' fallback, which no room is, it refuses, saying where it can
    /// run, and the folder stays unmade.
    #[test]
    fn run_never_makes_a_rooms_folder() {
        let mut c = ctx(Requester::Owner);
        c.room = crate::no_room_folder(&c.workspace.parent().unwrap().join("home"));
        let got = Registry::standard().call(&c, "run", &json!({"command": "true", "shared": true}));
        assert!(!got.is_ok());
        assert!(
            got.text().contains("this room's folder isn't there"),
            "{}",
            got.text()
        );
        assert!(!c.room.exists());
    }

    #[test]
    fn the_ceiling_is_clamped_rather_than_trusted() {
        // A model that asks for a day gets ten minutes, and one that asks for
        // zero gets a second rather than a command that can never finish.
        assert_eq!(99_999u64.clamp(1, RUN_MAX_SECS), RUN_MAX_SECS);
        assert_eq!(0u64.clamp(1, RUN_MAX_SECS), 1);
    }
    #[test]
    fn the_path_puts_configured_toolchains_before_the_system_ones() {
        // Prepended on purpose: an operator who names a Go 1.27 root means
        // THAT go, not whatever the distribution happens to ship.
        let p = toolchain_path(&[PathBuf::from("/opt/go-1.27")]);
        assert!(p.starts_with("/opt/go-1.27"), "{p}");
        assert!(p.ends_with("/usr/bin:/bin"), "{p}");
    }

    #[test]
    fn a_toolchain_root_contributes_its_bin_and_a_bare_directory_itself() {
        // Both shapes are real: a toolchain root holding bin/ and lib/, and a
        // plain directory of executables.
        let root = vilago_core::test_support::scratch_root()
            .join(format!("vilago-tcshape-{}", std::process::id()));
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let p = toolchain_path(std::slice::from_ref(&root));
        assert!(p.starts_with(root.join("bin").to_str().unwrap()), "{p}");

        let bare = root.join("bin");
        let p = toolchain_path(std::slice::from_ref(&bare));
        assert!(
            p.starts_with(bare.to_str().unwrap())
                && !p.starts_with(&format!("{}/bin", bare.display())),
            "a directory with no bin/ under it goes on PATH itself: {p}"
        );
    }

    #[test]
    fn no_toolchains_is_the_ordinary_case_and_yields_the_system_path() {
        // /usr is granted already, so python3 and node need no entry at all.
        assert_eq!(toolchain_path(&[]), "/usr/bin:/bin");
    }
}

/// **What the harness injects actually reaches the command**, and the harness's
/// own settings still win.
#[cfg(test)]
mod injected_environment {
    use super::running::*;
    use crate::tests::ctx;
    use crate::*;
    use serde_json::json;

    /// A routed turn's shims under `root`: its socket folder, its pointer
    /// folder `ptr-<name>` with a pointer in it, and the shims.
    fn shims_under(root: &std::path::Path, name: &str) -> RunShims {
        let (sock, ptr, shims) = (
            root.join("sock"),
            root.join(format!("ptr-{name}")),
            root.join("shims"),
        );
        for d in [&sock, &ptr, &shims] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(
            ptr.join(format!("{name}.current")),
            format!("/x/{name}.sock\nkey\n"),
        )
        .unwrap();
        std::fs::write(shims.join("chrome"), "#!/bin/sh\necho shim\n").unwrap();
        RunShims {
            sockets: vec![sock],
            read: vec![ptr.clone(), shims.clone()],
            path_first: shims,
            env: vec![
                (
                    "VILAGO_TOOLS_POINTER".into(),
                    ptr.join(format!("{name}.current")).display().to_string(),
                ),
                ("AGENT_BROWSER_SESSION".into(), format!("vilago-{name}")),
            ],
        }
    }

    /// **A routed turn's `run` reaches its shims** (#1205; Yuki, 2026-10-23:
    /// capabilities for every provider type): their names in its
    /// environment, its own pointer read, and the shims first on its PATH.
    #[test]
    fn a_routed_turns_run_reaches_its_shims() {
        if !confinable() {
            return;
        }
        let root = crate::tests::root().join("run-shims");
        let s = shims_under(&root, "a");
        let mut c = ctx(Requester::Owner);
        c.run_shims = Some(s.clone());
        let said = Registry::standard()
            .call(
                &c,
                "run",
                &json!({"command": "echo \"s=$AGENT_BROWSER_SESSION\"; head -c 9 \"$VILAGO_TOOLS_POINTER\" && echo; echo \"path=$PATH\""}),
            )
            .text()
            .to_string();
        assert!(said.contains("s=vilago-a"), "{said}");
        assert!(
            said.contains("/x/a.sock"),
            "its own pointer is read: {said}"
        );
        assert!(
            said.contains(&format!("path={}:", s.path_first.display())),
            "the shims first: {said}"
        );
    }

    /// **And no other turn's pointer** (#1205, properties 1 and 9): a pointer
    /// folder beside its own isn't in its domain, so a program it leaves
    /// running can't read the next turn's either.
    #[test]
    fn a_routed_turns_run_reaches_no_other_turns_pointer() {
        if !confinable() {
            return;
        }
        let root = crate::tests::root().join("run-shims-other");
        let mine = shims_under(&root, "a");
        let theirs = shims_under(&root, "b");
        let mut c = ctx(Requester::Owner);
        c.run_shims = Some(mine);
        let other = theirs.env[0].1.clone();
        let said = Registry::standard()
            .call(
                &c,
                "run",
                &json!({"command": format!("cat {other} && echo read-b || echo denied-b")}),
            )
            .text()
            .to_string();
        assert!(
            said.contains("denied-b") && !said.contains("/x/b.sock"),
            "{said}"
        );
    }

    /// **A ring note's `run` gets no shims** (#1205, property 5), even when
    /// they're given.
    #[test]
    fn a_ring_notes_run_gets_no_shims() {
        if !confinable() || !vilago_sandbox::off_the_network_at(vilago_sandbox::abi_version()) {
            return;
        }
        let root = crate::tests::root().join("run-shims-ring");
        let mut c = ctx(Requester::Owner);
        c.turn = vilago_core::TurnId::pebble("<e1@x>");
        c.run_shims = Some(shims_under(&root, "a"));
        let said = Registry::standard()
            .call(
                &c,
                "run",
                &json!({"command": "echo \"s=[$AGENT_BROWSER_SESSION]\""}),
            )
            .text()
            .to_string();
        assert!(said.contains("s=[]"), "{said}");
    }

    /// **A ring note's command has no network, no secret and none of the
    /// person's folders** (#1023, Yuki 2026-10-18) -- or, on a kernel that
    /// can't hold it off the network, doesn't run.
    #[test]
    fn a_ring_turns_command_has_no_network_secret_or_private_folder() {
        if !confinable() {
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mine = crate::tests::root().join("capabilities-mail");
        std::fs::create_dir_all(&mine).unwrap();
        let probe = format!(
            "bash -c 'exec 3<>/dev/tcp/127.0.0.1/{port}' 2>/dev/null && echo net-up || echo net-down; \
             echo \"[$GH_TOKEN]\"; echo x > {}/f 2>/dev/null && echo dir-up || echo dir-down; \
             echo x > planted 2>/dev/null && echo ws-up || echo ws-down; \
             echo x > \"$HOME/note\" 2>/dev/null && echo home-up || echo home-down; echo \"home=$HOME\"; \
             echo x > .tmp/planted 2>/dev/null && echo wstmp-up || echo wstmp-down; echo \"tmp=$TMPDIR\"",
            mine.display()
        );
        let at = |turn: vilago_core::TurnId| {
            let mut c = ctx(Requester::Owner);
            c.turn = turn;
            c.environment = vec![("GH_TOKEN".into(), "ghp_probe".into())];
            c.person_dirs = vec![mine.clone()];
            Registry::standard()
                .call(&c, "run", &json!({ "command": probe }))
                .text()
                .to_string()
        };
        let full = at(vilago_core::TurnId::message("<m1@x>"));
        assert!(
            full.contains("net-up") && full.contains("[ghp_probe]") && full.contains("dir-up"),
            "{full}"
        );
        assert!(
            full.contains("ws-up") && full.contains("wstmp-up"),
            "{full}"
        );
        let ring = at(vilago_core::TurnId::pebble("<e1@x>"));
        if vilago_sandbox::off_the_network_at(vilago_sandbox::abi_version()) {
            assert!(ring.contains("net-down"), "{ring}");
            assert!(ring.contains("[]"), "{ring}");
            assert!(ring.contains("dir-down"), "{ring}");
            // Its own folder only (C2): not the workspace, where a later
            // turn's `git` would read a planted config; HOME is the folder.
            assert!(ring.contains("ws-down"), "{ring}");
            // Nor the workspace's .tmp, a full turn's TMPDIR: its own is in ring/.
            assert!(
                ring.contains("wstmp-down") && ring.contains("/ring/.tmp\n"),
                "{ring}"
            );
            assert!(
                ring.contains("home-up") && ring.contains("/ring\n"),
                "{ring}"
            );
        } else {
            assert!(ring.contains("ask me in a typed message"), "{ring}");
        }
    }

    /// **A turn its person didn't ask for runs in a folder of its own**
    /// (#1168; Yuki, 2026-10-25): its command writes neither the workspace nor
    /// its `.tmp`, a person's turn's TMPDIR -- what it left there would be
    /// taken as a later turn's own -- and writes the room and its own folder,
    /// its HOME and TMPDIR. Where its person alone is -- a job nobody asked
    /// for, in Yuki's one-to-one -- it reads the workspace. **In a group it's
    /// cut down** (#1133): Bob's command, in the room's folder, can't read
    /// the workspace either, by any path. The control, Yuki's turn, writes
    /// the workspace.
    #[test]
    fn a_turn_for_anothers_command_writes_its_own_folder_and_the_room() {
        if !confinable() {
            return;
        }
        let at = |tag: &str, requester: Requester, conv: &str, shared: bool| {
            let root = vilago_core::test_support::scratch(&format!("for-another-run-{tag}"));
            let c = crate::tests::ctx_in(&root, "j2", conv, requester);
            std::fs::create_dir_all(&c.room).unwrap();
            std::fs::create_dir_all(c.workspace.join(".tmp")).unwrap();
            std::fs::write(c.workspace.join("seen.md"), "Yuki's").unwrap();
            let ws = c.workspace.display().to_string();
            let probe = format!(
                "cat {ws}/seen.md >/dev/null 2>&1 && echo ws-read || echo ws-unread; \
                 echo x > {ws}/planted 2>/dev/null && echo ws-up || echo ws-down; \
                 echo x > {ws}/.tmp/planted 2>/dev/null && echo wstmp-up || echo wstmp-down; \
                 echo x > \"$HOME/note\" 2>/dev/null && echo home-up || echo home-down; \
                 echo x > \"$TMPDIR/t\" 2>/dev/null && echo tmp-up || echo tmp-down; \
                 echo x > {}/r 2>/dev/null && echo room-up || echo room-down; echo \"home=$HOME\"",
                c.room.display()
            );
            let out = Registry::standard()
                .call(&c, "run", &json!({ "command": probe, "shared": shared }))
                .text()
                .to_string();
            (out, c)
        };
        let (yukis, j) = at("yuki", Requester::Owner, "room1", false);
        for want in [
            "ws-read", "ws-up", "wstmp-up", "home-up", "tmp-up", "room-up",
        ] {
            assert!(yukis.contains(want), "Yuki's: {want}: {yukis}");
        }
        assert!(
            yukis.contains(&format!("home={}\n", j.workspace.display())),
            "{yukis}"
        );
        let own_chat = vilago_core::ConvId::direct("j2@x", "yuki@x");
        for (who, requester, conv, shared, read) in [
            (
                "nobodys",
                Requester::System,
                own_chat.0.as_str(),
                false,
                "ws-read",
            ),
            (
                "bobs",
                Requester::Other {
                    address: "bob@x".into(),
                    party: None,
                },
                "room1",
                true,
                "ws-unread",
            ),
        ] {
            let (out, c) = at(who, requester, conv, shared);
            assert_eq!(c.cut_down(), read == "ws-unread", "{who}");
            for want in [
                read,
                "ws-down",
                "wstmp-down",
                "home-up",
                "tmp-up",
                "room-up",
            ] {
                assert!(out.contains(want), "{who}: {want}: {out}");
            }
            let own = c.own.as_ref().expect("its own folder").path.clone();
            assert!(
                out.contains(&format!("home={}\n", own.display())),
                "{who}: {out}"
            );
            assert!(own.join("note").exists(), "{who}");
            assert!(!c.workspace.join("planted").exists(), "{who}");
        }
    }

    /// **A ring note someone else sent runs its command in a folder of its
    /// own** (#1928): not `ring/`, which is Yuki's own ring notes' HOME and
    /// stays, so nothing it leaves there is read in theirs -- a `.gitconfig`
    /// by their `git`, say. It writes its own HOME and TMPDIR, and as a ring
    /// note's command nothing else: neither the workspace nor the room. Yuki's
    /// own ring note, the control, writes `ring/`, its HOME.
    #[test]
    fn a_ring_note_someone_else_sent_runs_its_command_in_a_folder_of_its_own() {
        if !confinable() || !vilago_sandbox::off_the_network_at(vilago_sandbox::abi_version()) {
            return;
        }
        let at = |tag: &str, requester: Requester| {
            let root = vilago_core::test_support::scratch(&format!("ring-own-run-{tag}"));
            let mut c = crate::tests::ctx_in(&root, "j2", "room1", requester);
            c.turn = vilago_core::TurnId::pebble("<e1@x>");
            std::fs::create_dir_all(&c.room).unwrap();
            let ring = crate::ring_folder(&c.workspace);
            std::fs::create_dir_all(&ring).unwrap();
            let probe = format!(
                "echo x > {}/.gitconfig 2>/dev/null && echo ring-up || echo ring-down; \
                 echo x > \"$HOME/note\" 2>/dev/null && echo home-up || echo home-down; \
                 echo x > \"$TMPDIR/t\" 2>/dev/null && echo tmp-up || echo tmp-down; \
                 echo x > {}/planted 2>/dev/null && echo ws-up || echo ws-down; \
                 echo x > {}/r 2>/dev/null && echo room-up || echo room-down; \
                 echo \"home=$HOME\"",
                ring.display(),
                c.workspace.display(),
                c.room.display()
            );
            let out = Registry::standard()
                .call(&c, "run", &json!({ "command": probe }))
                .text()
                .to_string();
            (out, c)
        };
        let (yukis, j) = at("yuki", Requester::Owner);
        for want in ["ring-up", "home-up", "tmp-up", "ws-down", "room-down"] {
            assert!(yukis.contains(want), "Yuki's: {want}: {yukis}");
        }
        assert!(
            yukis.contains(&format!(
                "home={}\n",
                crate::ring_folder(&j.workspace).display()
            )),
            "{yukis}"
        );
        let bob = Requester::Other {
            address: "bob@x".into(),
            party: None,
        };
        let (bobs, b) = at("bob", bob);
        for want in ["ring-down", "home-up", "tmp-up", "ws-down", "room-down"] {
            assert!(bobs.contains(want), "Bob's: {want}: {bobs}");
        }
        let own = b.own.as_ref().expect("its own folder").path.clone();
        assert!(
            bobs.contains(&format!("home={}\n", own.display())),
            "{bobs}"
        );
        assert!(own.join("note").exists());
        assert!(!crate::ring_folder(&b.workspace).join(".gitconfig").exists());
    }

    /// **A ring note's folder that is a link refuses its command** (deploy,
    /// 2026-10-24): a full turn writes the workspace, so it could leave
    /// `ring`, or `ring/.tmp`, as a link to somewhere else -- the harness's
    /// home, say -- and a ring note's grant would land there. Nothing is
    /// made, or written, where the link points.
    #[test]
    fn a_ring_folder_that_is_a_link_refuses_the_ring_notes_command() {
        if !confinable() || !vilago_sandbox::off_the_network_at(vilago_sandbox::abi_version()) {
            return;
        }
        for (planted, at) in [("ring", ""), ("ring/.tmp", "ring")] {
            let target = crate::tests::root().join("ring-link-target");
            std::fs::create_dir_all(&target).unwrap();
            let mut c = ctx(Requester::Owner);
            c.turn = vilago_core::TurnId::pebble("<e1@x>");
            std::fs::create_dir_all(c.workspace.join(at)).unwrap();
            std::os::unix::fs::symlink(&target, c.workspace.join(planted)).unwrap();
            let said = Registry::standard()
                .call(
                    &c,
                    "run",
                    &json!({"command": "echo x > \"$HOME/planted\"; echo ran-it"}),
                )
                .text()
                .to_string();
            assert!(!said.contains("ran-it"), "{planted}: {said}");
            assert!(
                said.contains("is a link or isn't a folder"),
                "{planted}: {said}"
            );
            assert_eq!(
                std::fs::read_dir(&target).unwrap().count(),
                0,
                "{planted}: something was made where the link points"
            );
        }
    }

    /// **A full turn's `.tmp` that isn't a folder is moved aside and made
    /// one** (deploy's review of #1220): the agent's own workspace, so what it
    /// left there is kept, renamed, and its commands get a TMPDIR again.
    #[test]
    fn a_full_turns_tmp_that_isnt_a_folder_is_moved_aside() {
        if !confinable() {
            return;
        }
        let c = ctx(Requester::Owner);
        std::fs::write(c.workspace.join(".tmp"), "the agent's").unwrap();
        let said = Registry::standard()
            .call(
                &c,
                "run",
                &json!({"command": "echo x > \"$TMPDIR/t\" && echo tmp-ok"}),
            )
            .text()
            .to_string();
        assert!(said.contains("tmp-ok"), "{said}");
        assert!(c.workspace.join(".tmp").is_dir());
        let aside: Vec<_> = std::fs::read_dir(&c.workspace)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".tmp.not-a-folder-")
            })
            .collect();
        assert_eq!(aside.len(), 1, "{said}");
        assert_eq!(
            std::fs::read_to_string(aside[0].path()).unwrap(),
            "the agent's"
        );
    }

    /// **Nor a datagram** (#1023, deploy's review of #1111): UDP to a local
    /// socket arrives from a typed turn's command and not from a ring
    /// note's. MPTCP and ICMP get past Landlock; build's socket filter
    /// (#1113) closes them, and its own tests pin it.
    #[test]
    fn a_ring_turns_command_sends_no_datagram() {
        if !confinable() {
            return;
        }
        let sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_read_timeout(Some(std::time::Duration::from_millis(500)))
            .unwrap();
        let port = sock.local_addr().unwrap().port();
        let send = format!("bash -c 'echo hi > /dev/udp/127.0.0.1/{port}' 2>/dev/null; echo tried");
        let at = |turn: vilago_core::TurnId| {
            let mut c = ctx(Requester::Owner);
            c.turn = turn;
            Registry::standard()
                .call(&c, "run", &json!({ "command": send }))
                .text()
                .to_string()
        };
        let mut buf = [0u8; 16];
        let full = at(vilago_core::TurnId::message("<m1@x>"));
        assert!(
            sock.recv(&mut buf).is_ok(),
            "the control: a typed turn's datagram arrives: {full}"
        );
        let ring = at(vilago_core::TurnId::pebble("<e1@x>"));
        if vilago_sandbox::off_the_network_at(vilago_sandbox::abi_version()) {
            assert!(
                sock.recv(&mut buf).is_err(),
                "a ring note's command sent a datagram: {ring}"
            );
        }
    }

    /// **A timeout of 0 is no timeout given** (#1284). READ FROM SOURCE: it
    /// was clamped to one second, so a model that fills every field had each
    /// command killed after a second.
    #[test]
    fn a_timeout_of_zero_is_the_default_not_one_second() {
        if !confinable() {
            return;
        }
        let c = ctx(Requester::Owner);
        let out = Registry::standard().call(
            &c,
            "run",
            &json!({"command": "sleep 2; echo slept", "timeout_seconds": 0}),
        );
        assert!(out.text().contains("slept"), "{}", out.text());
    }

    /// **`run` dials its grant's SSH broker, and no other socket** (Ponto
    /// step 17a): given the grant's directory, a command reaches the socket
    /// in it; not given it, the same command is refused.
    #[test]
    fn run_dials_its_grants_ssh_socket_and_no_other() {
        if !confinable() || vilago_sandbox::abi_version() < vilago_sandbox::ABI_RESOLVE_UNIX {
            return;
        }
        let dir = vilago_core::test_support::scratch("run-ssh-socket");
        let sock = dir.join("agent");
        let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        // Each connection's request is read, then closed with no answer, so
        // curl says 52; it says 7 where it can't connect.
        std::thread::spawn(move || {
            for mut s in l.incoming().flatten() {
                use std::io::Read as _;
                let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let _ = s.read(&mut [0u8; 4096]);
            }
        });
        let cmd = format!(
            "curl -s --max-time 10 --unix-socket {} http://broker/; echo rc=$?",
            sock.display()
        );
        let mut c = ctx(Requester::Owner);
        c.grant_paths = vec![dir.clone()];
        let given = Registry::standard()
            .call(&c, "run", &json!({ "command": cmd }))
            .text()
            .to_string();
        assert!(
            given.contains("rc=52") || given.contains("rc=56"),
            "{given}"
        );
        c.grant_paths = Vec::new();
        let not = Registry::standard()
            .call(&c, "run", &json!({ "command": cmd }))
            .text()
            .to_string();
        assert!(not.contains("rc=7"), "{not}");
    }

    #[test]
    fn an_injected_variable_reaches_the_command() {
        if !confinable() {
            return;
        }
        let mut c = ctx(Requester::Owner);
        c.environment = vec![("GH_TOKEN".into(), "ghp_probe".into())];
        let out = Registry::standard()
            .call(&c, "run", &json!({"command": "echo \"[$GH_TOKEN]\""}))
            .text()
            .to_string();
        assert!(out.contains("[ghp_probe]"), "{out}");
    }

    /// **Order rather than a list of protected names.** The harness's own
    /// settings are applied after what it injects, so an entry named PATH
    /// cannot silently undo the toolchain resolution -- and there is no list to
    /// keep in step with the settings it protects.
    #[test]
    fn an_injected_path_cannot_undo_the_harnesss_own() {
        if !confinable() {
            return;
        }
        let mut c = ctx(Requester::Owner);
        c.environment = vec![
            ("PATH".into(), "/nowhere".into()),
            ("HOME".into(), "/nowhere".into()),
        ];
        let out = Registry::standard()
            .call(&c, "run", &json!({"command": "echo $PATH; echo $HOME"}))
            .text()
            .to_string();
        assert!(!out.contains("/nowhere"), "an injected setting won: {out}");
        assert!(out.contains("/usr/bin"), "{out}");
    }

    /// **A `run` starts below the harness** (#842): nice 10 and
    /// `oom_score_adj` 500, read by the confined script itself.
    #[test]
    fn a_run_starts_below_the_harness() {
        if !confinable() {
            return;
        }
        let c = ctx(Requester::Owner);
        let out = Registry::standard()
            .call(
                &c,
                "run",
                &json!({"command": "echo adj=$(cat /proc/self/oom_score_adj) ni=$(cut -d' ' -f19 /proc/self/stat)"}),
            )
            .text()
            .to_string();
        assert!(out.contains("adj=500 ni=10"), "{out}");
    }

    /// Nothing arrives that the harness did not put there: `run` clears the
    /// environment, so an operator's own variables never reach an agent.
    #[test]
    fn nothing_from_the_harnesss_own_environment_leaks_in() {
        if !confinable() {
            return;
        }
        std::env::set_var("VILAGO_LEAK_PROBE", "should-not-be-visible");
        let c = ctx(Requester::Owner);
        let out = Registry::standard()
            .call(
                &c,
                "run",
                &json!({"command": "echo [${VILAGO_LEAK_PROBE:-absent}]"}),
            )
            .text()
            .to_string();
        std::env::remove_var("VILAGO_LEAK_PROBE");
        assert!(out.contains("[absent]"), "{out}");
    }
}

/// **The two tools must agree about where a path is.**
#[cfg(test)]
mod one_filesystem {
    use super::running::*;
    use crate::tests::ctx;
    use crate::*;
    use serde_json::json;

    /// MEASURED 2026-09-17 00:57, and this is the regression test for it. j1
    /// wrote `tmp/j1euler6/transcript.sh` with `write_file`, was told "wrote
    /// tmp/j1euler6/transcript.sh", and then `cd tmp/j1euler6` from `run`
    /// failed with "No such file or directory" -- because `in_room` rewrote the
    /// path to `tmp/j1/j1euler6/` and `run`, which starts a shell at the room
    /// root, rewrote nothing.
    ///
    /// Asserted through BOTH tools rather than against a path literal: what
    /// broke was not where the file went, it was that the two disagreed.
    #[test]
    fn a_file_written_under_tmp_is_found_by_a_command() {
        if !confinable() {
            return;
        }
        let c = ctx(Requester::Owner);
        let r = Registry::standard();
        let wrote = r.call(
            &c,
            "write_file",
            &json!({"path": "tmp/scratchdir/note.txt", "text": "hello", "shared": true}),
        );
        assert!(wrote.is_ok(), "{}", wrote.text());

        let found = r
            .call(
                &c,
                "run",
                &json!({"command": "cd tmp/scratchdir && cat note.txt", "shared": true}),
            )
            .text()
            .to_string();
        assert!(found.contains("hello"), "{found}");
        assert!(found.contains("exit status 0"), "{found}");
    }

    /// And the other direction: a file a command writes is readable through the
    /// tool. Both halves, because reach-equality that holds one way only is the
    /// same bug wearing the other hat.
    #[test]
    fn a_file_written_by_a_command_is_read_by_the_tool() {
        if !confinable() {
            return;
        }
        let c = ctx(Requester::Owner);
        let r = Registry::standard();
        let ran = r.call(
            &c,
            "run",
            &json!({"command": "mkdir -p tmp/fromshell && echo written-by-sh > tmp/fromshell/x.txt", "shared": true}),
        );
        assert!(ran.text().contains("exit status 0"), "{}", ran.text());

        let read = r
            .call(
                &c,
                "read_file",
                &json!({"path": "tmp/fromshell/x.txt", "shared": true}),
            )
            .text()
            .to_string();
        assert!(read.contains("written-by-sh"), "{read}");
    }

    /// The answer names the path that exists, so an agent that cannot find its
    /// own file can see why. Reporting the path ASKED FOR is what made the
    /// measured failure undiagnosable from inside the room.
    #[test]
    fn the_answer_names_the_path_that_exists() {
        let c = ctx(Requester::Owner);
        let out = Registry::standard()
            .call(
                &c,
                "write_file",
                &json!({"path": "./docs/leading-dot.md", "text": "x", "shared": true}),
            )
            .text()
            .to_string();
        assert!(out.contains("docs/leading-dot.md"), "{out}");
        assert!(
            !out.contains("./docs"),
            "the `./` is not part of where it went: {out}"
        );
        assert!(c.room.join("docs/leading-dot.md").exists());
    }
}

/// **The ceiling must end the turn, not just the command.**
#[cfg(test)]
mod the_ceiling_terminates {
    use super::running::*;
    use crate::tests::ctx;
    use crate::*;
    use serde_json::json;

    /// MEASURED as a reading of the code, then fixed: `kill(-pid)` reaches the
    /// process GROUP whose id is `pid`, and that group does not exist until the
    /// child has run `setpgid`. A ceiling of one second can fire inside that
    /// window, the error was discarded, and `wait()` then blocked with no
    /// bound -- the wall clock that exists so a hung command cannot hold the
    /// room holding it instead.
    ///
    /// A one-second ceiling against a command that sleeps far longer is the
    /// tightest version of that window this can ask for.
    #[test]
    fn a_one_second_ceiling_returns_rather_than_blocking() {
        if !confinable() {
            return;
        }
        let c = ctx(Requester::Owner);
        let began = std::time::Instant::now();
        let out = Registry::standard()
            .call(
                &c,
                "run",
                &json!({"command": "sleep 120", "timeout_seconds": 1}),
            )
            .text()
            .to_string();
        assert!(out.contains("killed at the 1s ceiling"), "{out}");
        // **60 s, against a `sleep 120`** (#848): the property is that the
        // ceiling ended the command instead of letting it run, and a build
        // without the ceiling blocks the full 120 s. The bound was 20 s, and a
        // correct build took 21.1 s under load ~19.
        assert!(
            began.elapsed() < std::time::Duration::from_secs(60),
            "the ceiling did not end the turn: {:?}",
            began.elapsed()
        );
    }

    /// **A process that escapes the group must not hang the turn.** The drain
    /// ends at EOF and EOF needs every holder of the write end to exit, so a
    /// `setsid` child keeps the pipe open for ever. Joining that thread never
    /// returns; the output is now taken over a channel with a bound, and the
    /// answer says what happened rather than going quiet.
    #[test]
    fn a_command_that_outlives_its_group_does_not_hang_the_turn() {
        if !confinable() {
            return;
        }
        let c = ctx(Requester::Owner);
        let began = std::time::Instant::now();
        let out = Registry::standard()
            .call(
                &c,
                "run",
                &json!({
                    "command": "setsid sleep 90 >/dev/null 2>&1 & echo started; sleep 60",
                    "timeout_seconds": 2
                }),
            )
            .text()
            .to_string();
        assert!(out.contains("killed at the 2s ceiling"), "{out}");
        assert!(
            began.elapsed() < std::time::Duration::from_secs(30),
            "an escaped process held the turn for {:?}",
            began.elapsed()
        );
    }
}

/// **A command that is not installed sends the agent to `install_tool`**
/// (#346), in `run`'s own result.
#[cfg(test)]
mod a_missing_command {
    use super::install_hint;
    use super::missing_command;
    use super::running::*;
    use crate::tests::ctx;
    use crate::*;
    use serde_json::json;

    #[test]
    fn the_command_is_read_from_every_shape_a_shell_prints() {
        for (out, name) in [
            ("[exit status 127]\n/bin/sh: 2: go: not found\n", "go"),
            (
                "[exit status 127]\nbash: line 1: cargo: command not found\n",
                "cargo",
            ),
            ("[exit status 127]\nbash: rg: command not found\n", "rg"),
            ("[exit status 127]\nzsh: command not found: node\n", "node"),
            (
                "[exit status 127]\nbuilding...\n/bin/sh: 1: g++: not found\n",
                "g++",
            ),
        ] {
            assert_eq!(missing_command(out).as_deref(), Some(name), "{out:?}");
        }
    }

    /// Only a command the shell could not find: a command that ran and
    /// failed, or a 127 with no such line, says nothing.
    #[test]
    fn anything_else_is_not_a_missing_command() {
        for out in [
            "[exit status 1]\n/bin/sh: 2: go: not found\n",
            "[exit status 127]\nsomething else went wrong\n",
            "[exit status 0]\nok\n",
            "[exit status 127]\n/bin/sh: 1: ./my script: not found\n",
            "[killed at the 5s ceiling]\ngo: not found\n",
        ] {
            assert_eq!(missing_command(out), None, "{out:?}");
        }
    }

    /// `install_tool` is named only where it would be accepted, and a work
    /// turn is told to stop and that its row comes back.
    #[test]
    fn the_hint_names_install_tool_only_where_it_would_be_accepted() {
        let owner = ctx(Requester::Owner);
        let h = install_hint("go", &owner);
        assert!(
            h.contains("Ask the foreman for it with `install_tool`"),
            "{h}"
        );
        assert!(!h.contains("task_act"), "no row on this turn: {h}");

        let mut work = ctx(Requester::Owner);
        work.task = Some(vilago_core::TaskId("t15".into()));
        let h = install_hint("go", &work);
        assert!(
            h.contains("Then stop, without `task_act`: t15 comes back to you"),
            "{h}"
        );

        for c in [
            ctx(Requester::Other {
                address: "sam@x".into(),
                party: None,
            }),
            ctx(Requester::System),
            {
                let mut c = ctx(Requester::Owner);
                c.grant = vilago_core::Grant::Only(vec!["run".into()]);
                c
            },
        ] {
            let h = install_hint("go", &c);
            assert!(!h.contains("install_tool"), "{h}");
            assert!(h.contains("your person's decision"), "{h}");
        }
    }

    /// **The call site**: a real `run` of a command that does not exist ends
    /// with the line, and one that ran and failed does not.
    #[test]
    fn run_ends_with_the_line_when_a_command_is_not_found() {
        if !confinable() {
            return;
        }
        let mut c = ctx(Requester::Owner);
        c.task = Some(vilago_core::TaskId("t15".into()));
        let out = Registry::standard()
            .call(
                &c,
                "run",
                &json!({"command": "no-such-command-346 --version"}),
            )
            .text()
            .to_string();
        assert!(out.starts_with("[exit status 127]"), "{out}");
        assert!(
            out.contains(
                "[`no-such-command-346` is not installed here. Ask the foreman for it with `install_tool`"
            ),
            "{out}"
        );
        assert!(out.contains("t15 comes back to you"), "{out}");

        let out = Registry::standard()
            .call(&c, "run", &json!({"command": "false"}))
            .text()
            .to_string();
        assert!(!out.contains("install_tool"), "{out}");
    }
}

/// **Behind the wall** (Ponto step 16b): `run` where the harness put one up.
#[cfg(test)]
mod behind_the_wall {
    use super::running::*;
    use crate::tests::ctx;
    use crate::*;
    use serde_json::json;

    /// **Behind the wall, a command runs in a network namespace of its own**
    /// (Ponto step 16b): its loopback is served by what the harness gave,
    /// and the host's isn't there. Skipped where none is allowed.
    #[test]
    fn behind_the_wall_a_command_reaches_only_what_it_is_served() {
        if !confinable() {
            return;
        }
        if let Err(e) = vilago_sandbox::netns::probe() {
            eprintln!("skipping: no namespace of its own here: {e:#}");
            return;
        }
        let outside = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let mut c = ctx(Requester::Owner);
        c.wall = Some(Wall {
            port,
            serve: std::sync::Arc::new(|listener, _exited| {
                std::thread::spawn(move || {
                    use std::io::Write as _;
                    if let Ok((mut c, _)) = listener.accept() {
                        let _ = c.write_all(b"served\n");
                    }
                });
            }),
        });
        let out = Registry::standard()
            .call(
            &c,
            "run",
            &json!({"command": format!(
                "bash -c 'timeout 5 head -n1 < /dev/tcp/127.0.0.1/{port}'; \
                 bash -c ': < /dev/tcp/127.0.0.1/{}' 2>/dev/null && echo the host || echo not the host",
                outside.local_addr().unwrap().port()
            )}),
            )
            .text()
            .to_string();
        assert!(out.contains("served"), "{out}");
        assert!(out.contains("not the host"), "{out}");
    }
}
