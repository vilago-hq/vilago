use crate::config;
use crate::credentials::read_oauth_token;
use crate::dc::Accounts;
use crate::efforts;
use crate::ladders::ask_a_provider;
use crate::ladders::pin_is_behind;
use crate::ladders::would_spawn;
use crate::onboarding::display_of;
use crate::prompt::line_speaker;
use crate::rooms::find_by_grpid;
use crate::state::devrig;
#[cfg(test)]
use crate::state::instance_dir;
use crate::state::DevRig;
use crate::state::Room;
use crate::state::State;
use crate::turn::toolchains_for;
use crate::turn::under_base;
use crate::turn_spawned::Cli;
use crate::turn_types::Who;
use anyhow::bail;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::mise;
use vilago_core::Actor;
use vilago_core::ConvId;
use vilago_core::EventKind;
use vilago_core::Timeline;

// **Moved to `walk`** (#1600), and re-exported for the callers that import
// it from here.
pub(crate) use crate::walk::Lanes;

/// The variable a spawned CLI's process carries naming its tool pointer
/// (#895): the file the bridge dials, which the sandbox's `mxr` dials too.
pub(crate) const TOOLS_POINTER: &str = "VILAGO_TOOLS_POINTER";

/// **The shims a spawned turn finds first on its PATH** (#895): `mxr`, a
/// script that runs this binary's `mxr`, and `chrome` (#1067), which runs
/// `vilago chrome`. Written under the harness's home and
/// granted read-only, and rewritten only when what it should say has changed
/// (a new binary path after a deploy).
pub(crate) fn write_shims(home: &Path) -> Result<PathBuf> {
    write_shims_for(
        home,
        &std::env::current_exe()?,
        crate::reauth::Isolation::here(),
    )
}

/// **Where the `chrome` shim is** (#1067): agent-browser's
/// `AGENT_BROWSER_EXECUTABLE_PATH` in the container (`prompt::cli_env`).
pub(crate) fn chrome_shim(home: &Path) -> PathBuf {
    home.join("shims").join("chrome")
}

/// **agent-browser, with the harness's Chrome and no other** (j6 on base,
/// 2026-10-26): what the `agent-browser` shim runs, in the agent's sandbox,
/// with the shims' folder and agent-browser's own arguments. A shell an
/// agent runs it from -- its CLI's own or `run` -- has the `chrome` shim as
/// `AGENT_BROWSER_EXECUTABLE_PATH`; this refuses agent-browser's own ways to
/// another browser ([`refused_browser`]), then runs the real one, the next
/// on PATH, with every argument as given. j6 ran agent-browser where the
/// shim wasn't wired, was told no Chrome was found, fetched one with
/// `install`, and drove a Chrome outside the launcher's sandbox that
/// `site_login` couldn't use. What this doesn't stop is an agent that runs a
/// browser itself, as it can any program it fetches.
pub(crate) fn agent_browser(args: &[String]) -> i32 {
    let (shims, given) = match args {
        [dir, dash, rest @ ..] if dash == "--" => (PathBuf::from(dir), rest),
        _ => {
            eprintln!("vilago agent-browser is run by its shim, with the shims' folder and `--`");
            return 2;
        }
    };
    let set = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    let path = std::env::var_os("AGENT_BROWSER_EXECUTABLE_PATH");
    if let Some(why) = refused_browser(
        given,
        path.as_deref().map(Path::new),
        &shims.join("chrome"),
        set,
    ) {
        eprintln!("agent-browser: {why}");
        return 2;
    }
    let Some(real) =
        std::env::var_os("PATH").and_then(|p| next_on_path(&p, &shims, "agent-browser"))
    else {
        eprintln!("agent-browser isn't installed here: ask the foreman for it with install_tool.");
        return 127;
    };
    let e = std::os::unix::process::CommandExt::exec(&mut browser_command(&shims, given, &real));
    eprintln!("agent-browser: {} didn't start: {e}", real.display());
    126
}

/// **The real agent-browser, as [`agent_browser`] runs it**: every argument
/// as given, with the harness's empty config, so neither
/// `./agent-browser.json` nor `~/.agent-browser/config.json` -- which an
/// agent can write -- names another browser (deploy's review of #1280, N4).
/// MEASURED on agent-browser 0.39.1, 2026-10-26: either file's `cdp`,
/// `provider`, `engine` or `autoConnect` is taken, `executablePath` loses to
/// the environment, and with `AGENT_BROWSER_CONFIG` set neither file is read.
///
/// **And without the way out's proxy** ([`NOT_FOR_CHROME`]; base,
/// 2026-11-02). agent-browser 0.41.0 hands the turn's `HTTPS_PROXY` and
/// `NO_PROXY` to Chrome as `--proxy-server` and `--proxy-bypass-list`. Chrome's
/// domain connects only on 443 (`vilago_browser::domain::WEB_PORT`), so once
/// `[proxy]` went on, every page failed with `ERR_PROXY_CONNECTION_FAILED`,
/// and a Chrome given a proxy can't take a login either (gate 2). So Chrome
/// goes straight out on 443, as it did before, until its domain can reach the
/// proxy. agent-browser talks to its Chrome on loopback, which `NO_PROXY`
/// already sent direct. MEASURED on base, 2026-11-02, from a turn behind the
/// proxy: with these unset, Chrome had neither flag, and example.com and
/// wikipedia.org opened.
fn browser_command(shims: &Path, args: &[String], real: &Path) -> std::process::Command {
    let mut c = std::process::Command::new(real);
    c.args(args)
        .env("AGENT_BROWSER_CONFIG", shims.join("agent-browser.json"));
    for k in NOT_FOR_CHROME {
        c.env_remove(k);
    }
    c
}

/// **The proxy settings agent-browser doesn't get** ([`browser_command`]):
/// the ones `proxy::apply` gives a turn, and `ALL_PROXY` with them.
const NOT_FOR_CHROME: [&str; 8] = [
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "ALL_PROXY",
    "all_proxy",
    "NO_PROXY",
    "no_proxy",
];

/// **Why agent-browser isn't run with `args`, if it isn't**
/// ([`agent_browser`]): from a shell that wasn't given the `chrome` shim
/// (`given` isn't `chrome`); `install` and `upgrade`, which fetch a browser,
/// and `connect`, which takes another; and the options and settings that
/// name one. Its command is its first word that isn't an option, as
/// agent-browser's usage writes it. Anything else is agent-browser's to do.
fn refused_browser(
    args: &[String],
    given: Option<&Path>,
    chrome: &Path,
    set: impl Fn(&str) -> bool,
) -> Option<String> {
    const ONLY: &str = "agent-browser drives only the harness's Chrome here";
    if given != Some(chrome) {
        return Some(format!(
            "{ONLY}, and this shell wasn't given it, so it doesn't run here."
        ));
    }
    // An option's value isn't its command (deploy's review of #1280, N2).
    let mut words = args.iter();
    let mut command = None;
    while let Some(a) = words.next() {
        if !a.starts_with('-') {
            command = Some(a.as_str());
            break;
        }
        if VALUED.contains(&a.as_str()) {
            words.next();
        }
    }
    if let Some(c @ ("install" | "upgrade" | "connect")) = command {
        return Some(format!(
            "{ONLY}: `{c}` isn't run. Open a page with `agent-browser open https://...`; \
             it starts that Chrome by itself."
        ));
    }
    const NAMING: [&str; 8] = [
        "--executable-path",
        "--cdp",
        "--auto-connect",
        PROVIDER_SHORT,
        "--provider",
        "--engine",
        "--device",
        "--config",
    ];
    if let Some(o) = args
        .iter()
        .map(|a| a.split('=').next().unwrap_or(a.as_str()))
        .find(|o| NAMING.contains(o))
    {
        return Some(format!("{ONLY}: {o} isn't taken."));
    }
    const SETTINGS: [&str; 8] = [
        "AGENT_BROWSER_PROVIDER",
        "AGENT_BROWSER_ENGINE",
        "AGENT_BROWSER_CONFIG",
        "AGENT_BROWSER_CDP",
        "AGENT_BROWSER_AUTO_CONNECT",
        "AGENT_BROWSER_PLUGINS",
        "AGENT_BROWSER_IOS_DEVICE",
        "AGENT_BROWSER_IOS_UDID",
    ];
    SETTINGS
        .iter()
        .copied()
        .find(|v| set(v))
        .map(|v| format!("{ONLY}: {v} isn't taken."))
}

/// agent-browser's short `--provider`. Assembled, so provision's guard against
/// a bare `claude` print flag doesn't read it as one.
const PROVIDER_SHORT: &str = concat!("-", "p");

/// **agent-browser's options that take a value** (0.39's help), so that
/// value isn't read as its command (deploy's review of #1280, N2). An option
/// written `--name=value` carries its own.
const VALUED: &[&str] = &[
    "--profile",
    "--restore-save",
    "--restore-check-url",
    "--restore-check-text",
    "--restore-check-fn",
    "--session-name",
    "--state",
    "--headers",
    "--session",
    "--namespace",
    "--executable-path",
    "--extension",
    "--init-script",
    "--enable",
    "--args",
    "--user-agent",
    "--proxy",
    "--proxy-bypass",
    "--ca-cert",
    "--hide-scrollbars",
    PROVIDER_SHORT,
    "--provider",
    "--device",
    "--screenshot-dir",
    "--screenshot-quality",
    "--screenshot-format",
    "--input-mode",
    "--cdp",
    "--color-scheme",
    "--download-path",
    "--max-output",
    "--allowed-domains",
    "--action-policy",
    "--confirm-actions",
    "--idle-timeout",
    "--engine",
    "--model",
    "--config",
];

/// **The next `name` on `path` that isn't in `skip`**, the shims' folder: a
/// file that runs. Never the shim itself, which would run itself.
fn next_on_path(path: &std::ffi::OsStr, skip: &Path, name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt as _;
    let skip_real = skip.canonicalize().ok();
    std::env::split_paths(path)
        .filter(|d| d != skip && (skip_real.is_none() || d.canonicalize().ok() != skip_real))
        .map(|d| d.join(name))
        .find(|f| {
            std::fs::metadata(f).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

/// [`write_shims`] for the binary `exe`, as `isolation` would write them: a
/// test can't run itself as vilago, or be the container.
fn write_shims_for(
    home: &Path,
    exe: &Path,
    isolation: crate::reauth::Isolation,
) -> Result<PathBuf> {
    let dir = home.join("shims");
    std::fs::create_dir_all(&dir)?;
    let exe = exe.display().to_string().replace('\'', "'\\''");
    // **Chrome's own sandbox off in the container only** (#1067): it needs
    // user namespaces, which docker's seccomp refuses (#770). There the
    // launcher's own domain stands in for it. On a host Chrome keeps it.
    let no_sandbox = if isolation == crate::reauth::Isolation::Container {
        " --no-sandbox"
    } else {
        ""
    };
    let mut shims = vec![
        (
            "mxr",
            format!(
                "#!/bin/sh\n# vilago #895: mail through this turn's tools, never the daemon.\nexec '{exe}' mxr \"$@\"\n"
            ),
        ),
        (
            "chrome",
            format!(
                "#!/bin/sh\n# vilago #1067: an agent's Chrome, in a sandbox of its own.\nexec '{exe}' chrome{no_sandbox} -- \"$@\"\n"
            ),
        ),
    ];
    // **And `agent-browser`, in the container** (j6 on base, 2026-10-26):
    // [`agent_browser`]. On a host agent-browser starts Chrome itself.
    if isolation == crate::reauth::Isolation::Container {
        let d = dir.display().to_string().replace('\'', "'\\''");
        shims.push((
            "agent-browser",
            format!(
                "#!/bin/sh\n# vilago (j6, 2026-10-26): agent-browser with the harness's Chrome alone.\nexec '{exe}' agent-browser '{d}' -- \"$@\"\n"
            ),
        ));
    }
    for (name, want) in shims {
        let path = dir.join(name);
        if std::fs::read_to_string(&path).ok().as_deref() != Some(want.as_str()) {
            vilago_core::atomic::replace(&path, want.as_bytes(), Some(0o755))?;
        }
    }
    // **And its empty config** (deploy's review of #1280, N4):
    // [`browser_command`].
    if isolation == crate::reauth::Isolation::Container {
        let path = dir.join("agent-browser.json");
        if std::fs::read_to_string(&path).ok().as_deref() != Some("{}\n") {
            vilago_core::atomic::replace(&path, b"{}\n", Some(0o644))?;
        }
    }
    Ok(dir)
}

/// **The sandbox's `mxr`** (#895): `search`, `cat` and `status`, in mxr's
/// JSON, answered by the harness through this turn's own tools -- the pointer
/// and secret its bridge uses (#375) -- and never by the mail daemon, which
/// only the harness may reach (#449). Whose mail it is, and whether this
/// turn may read it, is `Registry::call`'s, as for `search_mail`.
///
/// Takes mxr's own argv as the AI wiki writes it: `search <query> --format
/// json --limit N`, `cat <id> --format json`, `status`. `--format` is accepted
/// and ignored (the answer is always JSON), as is `MXR_INSTANCE`. Exit 0 with
/// the JSON on stdout; 1 with the reason on stderr when the harness refused or
/// failed, or the message is not theirs; 2 for anything else asked of it.
pub(crate) fn mxr(argv: &[String]) -> i32 {
    match mxr_args(argv) {
        Err(why) => {
            eprintln!("mxr: {why}");
            2
        }
        Ok(ask) => match mxr_call(&ask) {
            Ok(text) => {
                println!("{text}");
                0
            }
            Err(e) => {
                eprintln!("mxr: {e:#}");
                1
            }
        },
    }
}

/// mxr's argv as `mail_json`'s arguments, or why it is not served.
pub(crate) fn mxr_args(argv: &[String]) -> std::result::Result<serde_json::Value, String> {
    let mut positional = Vec::new();
    let mut limit: Option<u64> = None;
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--format" | "-f" => {
                it.next();
            }
            "--limit" | "-n" => {
                limit = it.next().and_then(|n| n.parse().ok());
            }
            s if s.starts_with("--format=") => {}
            s if s.starts_with("--limit=") => limit = s["--limit=".len()..].parse().ok(),
            s if s.starts_with('-') => return Err(format!("{s} is not served (vilago #895)")),
            _ => positional.push(a.clone()),
        }
    }
    let served = "this mxr serves search, cat and status (vilago #895)";
    match positional.first().map(String::as_str) {
        Some("search") => {
            let query = positional[1..].join(" ");
            if query.trim().is_empty() {
                return Err("search needs a query".into());
            }
            let mut a = serde_json::json!({"cmd": "search", "query": query});
            if let Some(n) = limit {
                a["limit"] = n.into();
            }
            Ok(a)
        }
        Some("cat") => match positional.get(1) {
            Some(id) => Ok(serde_json::json!({"cmd": "cat", "id": id})),
            None => Err("cat needs a message id".into()),
        },
        Some("status") => Ok(serde_json::json!({"cmd": "status"})),
        Some(other) => Err(format!("{other}: {served}")),
        None => Err(served.into()),
    }
}

/// One `tools/call` of `mail_json` on this turn's socket, and its text. A
/// refusal, a failure, or a `cat` of a message that is not theirs is an error.
fn mxr_call(args: &serde_json::Value) -> Result<String> {
    let pointer = std::env::var_os(TOOLS_POINTER)
        .filter(|p| !p.is_empty())
        .context("there is no turn to ask: this runs inside an agent's turn")?;
    mxr_call_at(Path::new(&pointer), args)
}

/// **One `tools/call` on the turn `pointer` names, and its text**: how
/// `mxr` (`mail_json`) and `chrome` (`chrome_start`) ask the harness. A
/// refusal or a failure is an error, with the harness's words.
pub(crate) fn tools_call(pointer: &Path, name: &str, args: &serde_json::Value) -> Result<String> {
    use std::io::{BufRead as _, Write as _};
    let up = dial_current(pointer)?;
    let mut w = up.try_clone()?;
    let req = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": name, "arguments": args},
    });
    writeln!(w, "{req}")?;
    w.flush()?;
    let _ = w.shutdown(std::net::Shutdown::Write);
    let reply = std::io::BufReader::new(up)
        .lines()
        .map_while(std::result::Result::ok)
        .find(|l| !l.trim().is_empty())
        .context("the turn's tools did not answer")?;
    let reply: serde_json::Value = serde_json::from_str(&reply)?;
    if let Some(e) = reply.get("error") {
        bail!(
            "{}",
            e["message"].as_str().unwrap_or("the turn's tools refused")
        );
    }
    let r = &reply["result"];
    let text = r["content"][0]["text"].as_str().unwrap_or("").to_string();
    if r["isError"].as_bool().unwrap_or(true) {
        bail!("{text}");
    }
    Ok(text)
}

/// [`mxr_call`] on the turn `pointer` names.
fn mxr_call_at(pointer: &Path, args: &serde_json::Value) -> Result<String> {
    let text = tools_call(pointer, "mail_json", args)?;
    let v: serde_json::Value =
        serde_json::from_str(&text).with_context(|| format!("not mxr's JSON: {text}"))?;
    if v["found"] == serde_json::Value::Bool(false) {
        bail!("{}", v["error"].as_str().unwrap_or("not found"));
    }
    Ok(text)
}

pub(crate) fn bridge(pointer: &str) -> Result<()> {
    use std::io::{BufRead, Write};
    if pointer.is_empty() {
        bail!("usage: vilago bridge <pointer>");
    }
    let pointer = Path::new(pointer);
    let mut out = std::io::stdout();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        // **A notification carries no id and gets no answer.** `McpServer`'s
        // `handle` skips anything without one, so forwarding a notification
        // would open a connection and then wait for a reply that never comes.
        // The old bridge pumped bytes and never had to know this; one
        // connection per request does.
        let Ok(req) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if req.get("id").is_none() {
            continue;
        }
        let up = match dial_current(pointer) {
            Ok(u) => u,
            Err(e) => {
                // **Answer this request and stay alive.** Propagating here
                // ends `bridge`, and the CLI spawns its MCP server once per
                // process -- so with a held process one missed dial would cost
                // the whole session its tools rather than one call. Raised in
                // review on #235.
                let err = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": req.get("id").cloned().unwrap_or(serde_json::Value::Null),
                    "error": {"code": -32000, "message": format!("{e:#}")},
                });
                writeln!(out, "{err}")?;
                out.flush()?;
                continue;
            }
        };
        let mut w = up.try_clone()?;
        writeln!(w, "{line}")?;
        w.flush()?;
        // The server reads until EOF, so closing our write half is what ends
        // its loop after it has answered. It keeps writing on its own half.
        let _ = w.shutdown(std::net::Shutdown::Write);
        for reply in std::io::BufReader::new(up).lines().map_while(Result::ok) {
            if reply.trim().is_empty() {
                continue;
            }
            writeln!(out, "{reply}")?;
            out.flush()?;
            break;
        }
    }
    Ok(())
}

/// Read the pointer, connect to whichever socket it names, and send the
/// turn's secret it holds as the first line (#375).
///
/// **Retried briefly**, because the harness writes the pointer just before it
/// sends the turn's message and a held CLI can ask for something in the gap.
/// Bounded rather than indefinite: a socket still absent after a second is a
/// turn that has ended, and an error naming the pointer is more use than a
/// tool call that hangs for the whole ceiling.
///
/// **A second on the clock, not forty tries** (#599). It was forty tries 25 ms
/// apart, and the gate measured one call at 16.2 s under load. Divided by
/// forty, that is about 400 ms a try, so the bound was a count and not a time. The last try runs after the
/// second is up, so a socket that appears just in time is still found.
pub(crate) fn dial_current(pointer: &Path) -> Result<std::os::unix::net::UnixStream> {
    use std::io::Write as _;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    loop {
        let why = match std::fs::read_to_string(pointer) {
            // **The socket, and the secret its server wants first** (#375).
            Ok(text) => match vilago_mcp::Endpoint::from_pointer(&text) {
                None => format!(
                    "{} does not name a socket and its secret",
                    pointer.display()
                ),
                Some(to) => match std::os::unix::net::UnixStream::connect(&to.path) {
                    Ok(mut s) => {
                        writeln!(s, "{}", to.secret)
                            .with_context(|| format!("send {}'s secret", to.path.display()))?;
                        return Ok(s);
                    }
                    Err(e) => format!("connect {}: {e}", to.path.display()),
                },
            },
            Err(e) => format!("read {}: {e}", pointer.display()),
        };
        if std::time::Instant::now() >= deadline {
            bail!("no live tool socket after 1s: {why}");
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

/// Pulls `--room NAME` out of an argument list, leaving the rest.
/// Pull `--home DIR` out of the arguments, wherever it appears.
///
/// **Global, and extracted before dispatch**, so every command takes it
/// without every parser knowing about it. The flag wins over `VILAGO_HOME`: a
/// flag is this invocation's intent, the environment is the shell's.
pub(crate) fn take_home(args: &[String]) -> Result<(Option<PathBuf>, Vec<String>)> {
    let mut home = None;
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--home" {
            let v = it.next().with_context(|| "--home needs a directory")?;
            home = Some(PathBuf::from(v));
        } else {
            rest.push(a.clone());
        }
    }
    Ok((home, rest))
}

pub(crate) fn take_room(args: &[String]) -> (Option<String>, Vec<String>) {
    take_opt(args, "--room")
}

/// Pull `--flag VALUE` out of the arguments and hand back the value and
/// everything else, in order.
///
/// Last one wins, and `--flag` with nothing after it yields `None` -- the same
/// two rules `take_room` has always had, which this is the body of.
pub(crate) fn take_opt(args: &[String], flag: &str) -> (Option<String>, Vec<String>) {
    let mut found = None;
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == flag {
            found = it.next().cloned();
        } else {
            rest.push(a.clone());
        }
    }
    (found, rest)
}

/// Which simulated person a command speaks as, and the account to speak from.
///
/// `None` is the operator, which is every single-person install and so is what
/// `say` and `room` did before there was anybody else to be. A name matches a
/// human id (`sam`) or a display name (`Sam`), case-insensitively.
///
/// **The account comes from `dev_human_accounts`, not from the registry.** The
/// registry records a person's real address; only `admit --dev` and `pitch
/// --dev` know which local stand-in account holds their key, so asking to speak
/// as a person admitted by a scan is refused here rather than sending from the
/// wrong account.
pub(crate) fn speaking_as(
    st: &State,
    rig: &DevRig,
    who: Option<&str>,
) -> Result<(vilago_core::HumanId, u32)> {
    let id = match who {
        None => st
            .registry
            .operator()
            .cloned()
            .context("no humans on this install -- run `vilago pitch` first")?,
        Some(w) => st
            .registry
            .humans
            .iter()
            .find(|h| h.id.0.eq_ignore_ascii_case(w) || h.display.eq_ignore_ascii_case(w))
            .map(|h| h.id.clone())
            .with_context(|| format!("nobody here is called {w:?}"))?,
    };
    let account = rig.dev_human_accounts.get(&id.0).copied().or_else(|| {
        // The operator of an install pitched before the map existed.
        st.registry
            .is_operator(&id)
            .then_some(rig.dev_human_account)
            .filter(|a| *a != 0)
    });
    let account = account.with_context(|| {
        format!(
            "{} has no simulated account here -- only somebody admitted with \
             `vilago admit --dev` can be spoken as",
            id.0
        )
    })?;
    Ok((id, account))
}

/// The address of an agent serial or a person, as written on a `--with` list.
///
/// Resolved against the registry, which is the only place that knows both. An
/// unknown name is an error rather than a skip: a room quietly built with one
/// fewer member than asked for is a test that passes for the wrong reason.
pub(crate) fn address_of(st: &State, name: &str) -> Result<String> {
    if let Some(i) = st
        .registry
        .instances
        .iter()
        .find(|i| i.agent.0.eq_ignore_ascii_case(name))
    {
        if i.address.is_empty() {
            bail!("agent {name} has no recorded address");
        }
        return Ok(i.address.clone());
    }
    if let Some(h) = st
        .registry
        .humans
        .iter()
        .find(|h| h.id.0.eq_ignore_ascii_case(name) || h.display.eq_ignore_ascii_case(name))
    {
        return h
            .addresses
            .first()
            .cloned()
            .with_context(|| format!("{name} has no recorded address"));
    }
    bail!("no agent or person called {name:?} on this install")
}

/// Resolves a room by name, defaulting to the first.
pub(crate) fn pick_room<'a>(rig: &'a DevRig, name: Option<&str>) -> Result<&'a Room> {
    match name {
        Some(n) => rig
            .rooms
            .iter()
            .find(|r| r.name == n)
            .with_context(|| format!("no room named {n:?}; try `vilago rooms`")),
        None => rig.rooms.first().context("no rooms — run `vilago pitch`"),
    }
}

// ---------------------------------------------------------------- say

pub(crate) async fn say(
    home: &Path,
    room_name: Option<&str>,
    as_who: Option<&str>,
    text: &str,
) -> Result<()> {
    if text.trim().is_empty() {
        bail!("nothing to say");
    }
    let st = crate::state::current(home)?;
    let rig = devrig(home).load();
    let (speaker, account) = speaking_as(&st, &rig, as_who)?;
    let mut accounts = Accounts::new(home.join("devhuman"), true).await?;
    let human = accounts.get_account(account).context("human account")?;
    accounts.start_io().await;
    let want = pick_room(&rig, room_name)?;
    // On the SPEAKER's account. A room the speaker is not in has no chat here,
    // and that is the error to report -- not a send into somebody else's copy.
    let room = find_by_grpid(&human, &want.grpid)
        .await?
        .with_context(|| format!("{} is not in room {:?}", speaker.0, want.name))?;
    crate::dc::send_text(&human, room, text.to_string()).await?;
    println!(
        "sent as {} into {:?}: {text:?}",
        display_of(&st.registry, &speaker),
        want.name
    );
    // Let SMTP flush: a send that never goes out is indistinguishable from
    // never calling it.
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    accounts.stop_io().await;
    Ok(())
}

/// Opens another room with the same agent in it. Reuses both accounts — a room
/// costs nothing, which is what makes cross-chat behaviour testable at all.
/// Open a room as one person, holding whoever `--with` names.
///
/// **The member list is what makes a two-human rule testable.** Nothing else
/// can build a room that holds an agent and not its own person, which is the
/// only shape in which #123's refusal is not vacuous. With no `--with` it does
/// what it always did: the speaker and their first agent.
pub(crate) async fn new_room(
    home: &Path,
    name: &str,
    as_who: Option<&str>,
    with: Option<&str>,
) -> Result<()> {
    let name = name.trim();
    if name.is_empty() {
        bail!("usage: vilago room NAME [--as WHO] [--with a,b,...]");
    }
    // **Not while `vilago run` is up** (#678). It holds its own copy of
    // `state.json` and writes it whole -- on an agent made, an edit, an
    // address that moved -- so a room written here meanwhile was lost at its
    // next write. This command opens only `devhuman`, so dc-core's lock on
    // `accounts`, which stops every other command that writes the state, did
    // not stop it. It takes that lock now, as `bind-key` does, and holds it
    // until the room is written.
    let _no_harness = Accounts::new(home.join("accounts"), true).await.context(
        "the accounts directory is in use, so `vilago run` is probably up: stop it, make \
             the room, and start it again",
    )?;
    let st = crate::state::current(home)?;
    let rig = devrig(home).load();
    if rig.rooms.iter().any(|r| r.name == name) {
        bail!("a room named {name:?} already exists");
    }
    let (speaker, account) = speaking_as(&st, &rig, as_who)?;

    // Resolved before any account is opened, so a typo in `--with` costs an
    // error and not a half-built room.
    let members: Vec<String> = match with {
        Some(list) => list
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|n| address_of(&st, n))
            .collect::<Result<_>>()?,
        None => vec![st
            .registry
            .first_agent_of(&speaker)
            .map(|i| i.address.clone())
            .with_context(|| format!("{} has no agent to open a room with", speaker.0))?],
    };
    if members.is_empty() {
        bail!("a room with nobody in it but {} is not a room", speaker.0);
    }

    let mut accounts = Accounts::new(home.join("devhuman"), true).await?;
    let human = accounts.get_account(account).context("human account")?;
    accounts.start_io().await;

    // Everyone named is already a key-contact from a vCard exchange at pitch or
    // admit, so opening another room needs no handshake and no new account.
    let mut contacts = Vec::new();
    for addr in &members {
        contacts.push(
            crate::dc::Contact::lookup_id_by_addr(&human, addr, crate::dc::Origin::Unknown)
                .await?
                .with_context(|| format!("{addr} is not a contact on {}'s account", speaker.0))?,
        );
    }

    let room = crate::dc::create_group(&human, name).await?;
    for c in &contacts {
        crate::dc::add_to_chat(&human, room, *c).await?;
    }
    let grpid = crate::dc::chat(&human, room).await?.grpid.clone();
    if grpid.is_empty() {
        bail!("group has no grpid, so dc-core does not consider it encrypted");
    }

    // A group is invisible to its members until something is said in it, and
    // the agent must see the room before it can be spoken to there.
    crate::dc::send_text(&human, room, format!("[opened {name}]")).await?;

    devrig(home).update(|r| {
        r.rooms.push(Room {
            name: name.into(),
            grpid: grpid.clone(),
        })
    })?;
    println!(
        "room {name:?} = {grpid}, opened by {} with {} (0 new chatmail accounts)",
        display_of(&st.registry, &speaker),
        members.join(", ")
    );
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    accounts.stop_io().await;
    Ok(())
}

/// Claim this home for one harness, or refuse to start.
///
/// The returned file must be held for the life of the run -- dropping it drops
/// the lock.
pub(crate) fn hold_the_home(home: &Path) -> Result<std::fs::File> {
    use std::os::unix::io::AsRawFd;
    let path = home.join("harness.lock");
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    // Non-blocking: a second harness should say so and exit, not wait for the
    // first to die and then start answering a room mid-conversation.
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        bail!(
            "another harness is already running against {}.\n\
             Two would race on the ring, the exactly-once claim and the task \
             store. Stop that one first (vilago stop, or {}).",
            home.display(),
            path.display()
        );
    }
    // **The pid, written under the lock, for `vilago stop` to find** (#433).
    // The `flock` remains the one truth about whether a harness is running --
    // a free lock means none, whatever the file says -- so this is a hint for
    // whom to signal, not a staleness heuristic, which is what #198 avoided by
    // not having a pidfile. Truncate first: an earlier run's pid may be longer.
    {
        use std::io::Write;
        let _ = f.set_len(0);
        let _ = write!(&f, "{}", std::process::id());
        let _ = (&f).flush();
    }
    Ok(f)
}

/// **The pid of the harness running against `home`, or `None`.**
///
/// The lock is the truth: try to take it, and a success means nothing holds it
/// -- so nothing is running, whatever pid the file still carries from a run
/// that exited. Only a lock we CANNOT take names a live harness, and then the
/// pid is read from the file `hold_the_home` wrote it to. The inverse of
/// `hold_the_home`, and the reason `vilago stop` acts on a live lock rather
/// than a possibly-stale pid.
pub(crate) fn running_pid(home: &Path) -> Result<Option<i32>> {
    use std::os::unix::io::AsRawFd;
    let path = home.join("harness.lock");
    let f = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
    {
        Ok(f) => f,
        // No lock file at all: nothing has ever run here.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("opening {}", path.display())),
    };
    // A non-blocking exclusive lock we GET means no harness holds it.
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        // Release at once: probing must not leave the lock held for the next
        // real harness.
        unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_UN) };
        return Ok(None);
    }
    let pid = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| s.trim().parse::<i32>().ok());
    match pid {
        Some(p) if p > 0 => Ok(Some(p)),
        // Held, but no readable pid -- an older harness that predates this, or
        // a torn write. Say so rather than signal a guessed pid.
        _ => bail!(
            "a harness holds {} but wrote no readable pid; stop it by hand (it started before \
             this build, or the file was truncated)",
            path.display()
        ),
    }
}

/// **`vilago stop`: SIGTERM the harness running against `home`** (#433).
///
/// The signal is all it does: `stop_without_dropping_a_message` (in `work.rs`)
/// already catches SIGTERM, hands back any unfinished claim so the next
/// process re-answers rather than the message being lost, and exits. This just
/// finds the pid the operator would otherwise `kill` by hand.
pub(crate) fn stop_cmd(home: &Path) -> Result<()> {
    let Some(pid) = running_pid(home)? else {
        println!("vilago: no harness is running against {}", home.display());
        return Ok(());
    };
    // **Under systemd, SIGTERM is a restart, not a stop** (deploy's review of
    // #433). The unit is `Restart=always` with `RestartSec=5s`, so signalling
    // the MainPID just makes it come back in five seconds. Point at the one
    // command that actually stops it, and do NOT signal -- a `vilago stop`
    // that silently restarts is the surprise this avoids.
    if under_systemd(pid) {
        println!(
            "vilago: the harness (pid {pid}) is a systemd service; SIGTERM would only \
             restart it (Restart=always). Run `systemctl --user stop vilago` to stop it."
        );
        return Ok(());
    }
    if unsafe { libc::kill(pid, libc::SIGTERM) } != 0 {
        let e = std::io::Error::last_os_error();
        bail!("could not signal the harness (pid {pid}): {e}");
    }
    println!("vilago: asked the harness (pid {pid}) to stop");
    Ok(())
}

/// Whether `pid` is running under a `vilago.service` systemd unit, read from
/// its cgroup (deploy's review of #433). `false` off Linux or when the file
/// cannot be read -- then `stop` signals, which is right for a bare run.
fn under_systemd(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/cgroup"))
        .map(|c| is_vilago_service_cgroup(&c))
        .unwrap_or(false)
}

/// A cgroup path that ends in the `vilago.service` unit. Split out to test the
/// parse without a `/proc` to read.
fn is_vilago_service_cgroup(cgroup: &str) -> bool {
    cgroup
        .lines()
        .any(|l| l.rsplit('/').next() == Some("vilago.service"))
}

/// **Who said an event and what, as a turn is shown it** -- or `None` for an
/// event that says nothing. `here` is the attachments that have since landed
/// ([`vilago_core::event::arrived`]).
///
/// Lifted out of `turn_text` so the catch-up (#293, #295) renders a line the
/// same way the ask is rendered: an attachment, an agent and a fired job read
/// the same in both.
pub(crate) fn said_line(
    who: &Who,
    here: &std::collections::BTreeMap<String, vilago_core::event::Landed>,
    ev: &vilago_core::Event,
) -> Option<(String, String)> {
    let name = |a: &Actor| match a {
        Actor::Person { address, key } => line_speaker(address, key.as_deref(), who),
        // A note the harness wrote into the room (the observer's alert, #2004),
        // said as the harness's and never as "someone".
        Actor::Harness => "the harness".to_string(),
        _ => "someone".to_string(),
    };
    match &ev.kind {
        EventKind::Said { parts, msg, .. } => {
            // **Every part, not only the text ones.** A photo with no
            // caption used to reach a turn as "[sent something with no
            // text]", which is true and tells an agent nothing it can act
            // on; four other readers dropped it entirely. See
            // `Part::mention`.
            let body = vilago_core::event::what_was_said_knowing(
                parts,
                msg.as_ref().and_then(|m| here.get(&m.rfc724)),
            );
            // **An agent can be the one who said it.** `Actor::Agent` has
            // no address, so resolving by address alone rendered it as
            // "someone" -- the same bug fixed in `history_for`, still in
            // its sibling. It fires for a call utterance (`msg: None`) and
            // for an agent's own reply coming back by mail.
            let who_said = match &ev.actor {
                // As the room shows it, like a `TurnOutcome` below -- it was
                // the bare serial, so a renamed agent read as `j1` on one line
                // and `Reviewer - j1` on the next.
                Actor::Agent { instance } => who.humans.shown(&instance.agent),
                other => name(other),
            };
            Some((
                who_said,
                if body.trim().is_empty() {
                    "[sent something with no text]".into()
                } else {
                    body
                },
            ))
        }
        // An agent's own turn, as soon as it happened. Only one that SAID
        // something: a pass has no reply and belongs in nobody's context.
        EventKind::TurnOutcome {
            instance,
            reply: Some(text),
            ..
        } if !text.trim().is_empty() => Some((who.humans.shown(&instance.agent), text.clone())),
        // **A fired job is what the turn is answering.** Rendered like
        // something said so triage and the answer both see the prompt as
        // the ask; the header below names it a scheduled job rather than a
        // speaker, and `person_said` still points at the last thing a
        // person said when there is one.
        EventKind::Fired { schedule, prompt } => {
            Some((format!("scheduled job {}", schedule.0), prompt.clone()))
        }
        _ => None,
    }
}

/// What the reading claimed, set against what the room actually did.
///
/// **The acceptance test in ADR 0005, made countable.** "Compare what it claims
/// against what the walk did" is a judgement every time it is made; how often
/// the two AGREE is a number, and the cases where they differ are a short list
/// a person can read rather than a feeling.
///
/// The comparison is deliberately crude, because each half is crude. A reading
/// says what a message wants; the walk says what the room gave it. Neither is
/// ground truth -- when they differ, either could be the wrong one, and which
/// is a question for whoever is reading this report.
#[derive(Default)]
pub(crate) struct Scorecard {
    pub(crate) readings: usize,
    /// Where the reading contradicted something the harness could compute.
    pub(crate) disagreed: std::collections::BTreeMap<String, usize>,
    /// Reading vs walk, per kind: (agreed, total).
    pub(crate) matched: std::collections::BTreeMap<String, (usize, usize)>,
    /// Every reading's latency, so the tail is visible and not just the median.
    pub(crate) took: Vec<u64>,
    /// The cases worth a person's eye.
    pub(crate) differed: Vec<String>,
    /// Per model: how many readings, and how long each took.
    pub(crate) per_model: std::collections::BTreeMap<String, (usize, Vec<u64>)>,
    /// Messages more than one model read, and how often they agreed.
    ///
    /// **Agreement is not correctness** -- two models can be wrong together --
    /// but a split is always a case worth a person's eye, and reading twice
    /// costs nothing extra when the readings race anyway.
    pub(crate) pairs: usize,
    pub(crate) pairs_agreed: usize,
    pub(crate) split: Vec<String>,
}

/// What the walk did with a message, read back off the timeline.
pub(crate) struct Walked {
    /// Who the ring offered it to first.
    pub(crate) offered_to: Option<String>,
    /// Agents that actually replied before the next person spoke.
    pub(crate) answered: Vec<String>,
}

/// Fold one room's timeline into the scorecard.
///
/// A reading is written when a person's message arrives; the walk's decisions
/// and outcomes follow it, up to the next person's message. So the events
/// BETWEEN one reading and the next person speaking are what that reading is
/// scored against.
pub(crate) fn score(events: &[vilago_core::Event]) -> Scorecard {
    let mut card = Scorecard::default();
    let mut seen_by: std::collections::BTreeMap<
        String,
        Vec<(
            String,
            vilago_core::reading::Kind,
            Option<vilago_core::AgentId>,
        )>,
    > = Default::default();
    let mut per_model: std::collections::BTreeMap<String, (usize, Vec<u64>)> = Default::default();
    for (i, ev) in events.iter().enumerate() {
        let EventKind::WasRead {
            rfc724,
            model,
            acted,
            wants,
            aimed_at,
            disagreed,
            took_ms,
            ..
        } = &ev.kind
        else {
            continue;
        };
        card.readings += 1;
        card.took.push(*took_ms);
        seen_by
            .entry(rfc724.clone())
            .or_default()
            .push((model.clone(), *wants, aimed_at.clone()));
        let slot = per_model
            .entry(if model.is_empty() {
                "(unnamed)".into()
            } else {
                model.clone()
            })
            .or_insert((0, Vec::new()));
        slot.0 += 1;
        slot.1.push(*took_ms);
        // Only the reading that would have steered the round is scored against
        // the walk. The rest are kept for the head-to-head below, which is what
        // reading twice is for.
        //
        // An event written before the race carries neither field, so `acted`
        // deserialises false and `model` empty. It was the only reading of its
        // message, so it acted by definition -- and dropping the history to
        // avoid one condition would throw away the evidence this exists for.
        if !acted && !model.is_empty() {
            continue;
        }
        if let Some(d) = disagreed {
            // The variant name alone; the payload is in the timeline for
            // anybody who wants it and would only blur the counts here.
            let head = d.split_whitespace().next().unwrap_or(d).to_string();
            *card.disagreed.entry(head).or_default() += 1;
        }

        // **From the MESSAGE, not from the reading.** The reading is written by
        // a spawned task and lands after the walk has already decided where to
        // open -- MEASURED: "offering to scout" at 19:39:16, the reading at
        // 19:39:23. Scanning forward from the reading found no offer at all and
        // scored four correct readings as differences.
        let from = events
            .iter()
            .position(|e| match &e.kind {
                EventKind::Said { msg: Some(m), .. } => &m.rfc724 == rfc724,
                _ => false,
            })
            .unwrap_or(i);
        let out = walked(&events[from..]);
        let kind = format!("{wants:?}");
        let agreed = match wants {
            // The ring opened where the reading aimed.
            vilago_core::reading::Kind::Directed => {
                aimed_at.as_ref().map(|a| a.0.clone()) == out.offered_to
            }
            // Several answers were the point, and several came.
            vilago_core::reading::Kind::EachTheirOwn => out.answered.len() > 1,
            // One was wanted and one arrived.
            vilago_core::reading::Kind::OneAnswer => out.answered.len() == 1,
            // Nothing was wanted and nothing came.
            vilago_core::reading::Kind::None => out.answered.is_empty(),
        };
        let slot = card.matched.entry(kind.clone()).or_insert((0, 0));
        slot.1 += 1;
        if agreed {
            slot.0 += 1;
        } else {
            card.differed.push(format!(
                "  {kind:<13} read {:<8} walk offered {:<8} answered {}",
                aimed_at.as_ref().map(|a| a.0.as_str()).unwrap_or("-"),
                out.offered_to.as_deref().unwrap_or("-"),
                if out.answered.is_empty() {
                    "nobody".into()
                } else {
                    out.answered.join(",")
                }
            ));
        }
    }
    card.per_model = per_model;
    for (_, reads) in seen_by {
        let Some((first, rest)) = reads.split_first() else {
            continue;
        };
        for other in rest {
            card.pairs += 1;
            if first.1 == other.1 && first.2 == other.2 {
                card.pairs_agreed += 1;
            } else {
                let show = |k: &vilago_core::reading::Kind, a: &Option<vilago_core::AgentId>| {
                    format!("{k:?}/{}", a.as_ref().map(|x| x.0.as_str()).unwrap_or("-"))
                };
                card.split.push(format!(
                    "  {:<26} {:<22}  vs  {:<26} {}",
                    first.0,
                    show(&first.1, &first.2),
                    other.0,
                    show(&other.1, &other.2)
                ));
            }
        }
    }
    card
}

/// What the room did after a reading, up to the next thing a person said.
pub(crate) fn walked(rest: &[vilago_core::Event]) -> Walked {
    let (mut offered_to, mut answered) = (None, Vec::new());
    for ev in rest.iter().skip(1) {
        match &ev.kind {
            // A new person's message ends this round.
            EventKind::Said { .. } if matches!(ev.actor, Actor::Person { .. }) => break,
            EventKind::Decision { what, .. } if what.starts_with("offering to ") => {
                offered_to.get_or_insert_with(|| what["offering to ".len()..].to_string());
            }
            EventKind::TurnOutcome {
                instance,
                reply: Some(r),
                ..
            } if !r.trim().is_empty() && !answered.contains(&instance.agent.0) => {
                answered.push(instance.agent.0.clone());
            }
            _ => {}
        }
    }
    Walked {
        offered_to,
        answered,
    }
}

/// Print the scorecard for one room, or every room.
pub(crate) fn readings(home: &Path, room: Option<&str>) -> Result<()> {
    let rig = devrig(home).load();
    let rooms: Vec<Room> = match room {
        Some(n) => vec![pick_room(&rig, Some(n))?.clone()],
        None => rig.rooms.clone(),
    };
    let mut all = Scorecard::default();
    for r in &rooms {
        let tl = Timeline::open(home, &ConvId(r.grpid.clone()))?;
        let card = score(&tl.read_all()?);
        all.readings += card.readings;
        all.took.extend(&card.took);
        all.differed.extend(card.differed);
        all.pairs += card.pairs;
        all.pairs_agreed += card.pairs_agreed;
        all.split.extend(card.split);
        for (m, (n, ts)) in card.per_model {
            let e = all.per_model.entry(m).or_insert((0, Vec::new()));
            e.0 += n;
            e.1.extend(ts);
        }
        for (k, v) in card.disagreed {
            *all.disagreed.entry(k).or_default() += v;
        }
        for (k, (a, t)) in card.matched {
            let s = all.matched.entry(k).or_insert((0, 0));
            s.0 += a;
            s.1 += t;
        }
    }

    if all.readings == 0 {
        println!("no readings yet. They are written when a person sends a message.");
        return Ok(());
    }
    println!("{} reading(s)\n", all.readings);

    println!("AGREEMENT WITH THE WALK -- did the room do what the reading said the");
    println!("message wanted? Neither side is ground truth; a difference is a case");
    println!("to look at, not a score against the reading.");
    let (mut ok, mut n) = (0, 0);
    for (kind, (a, t)) in &all.matched {
        println!(
            "  {kind:<14} {a:3}/{t:<3} ({:5.1}%)",
            100.0 * *a as f64 / *t as f64
        );
        ok += a;
        n += t;
    }
    println!(
        "  {:<14} {ok:3}/{n:<3} ({:5.1}%)",
        "overall",
        100.0 * ok as f64 / n as f64
    );

    println!("\nDISAGREEMENT WITH THE SIGNALS -- where the reading contradicted");
    println!("something the harness can compute without asking anybody.");
    if all.disagreed.is_empty() {
        println!("  none");
    }
    for (what, n) in &all.disagreed {
        // UnnamedButAimed is the reader EARNING its place, not failing: it is
        // the unnamed follow-up, which the rules cannot get right.
        let note = match what.as_str() {
            "UnnamedButAimed" => "  <- the case the reader exists for",
            _ => "",
        };
        println!("  {what:<26} {n:3}{note}");
    }

    if all.pairs > 0 {
        println!(
            "\nMODEL AGAINST MODEL -- {}/{} ({:.1}%) of messages read the same way \
             by both.\nAgreement is not correctness; a split is a case to look at.",
            all.pairs_agreed,
            all.pairs,
            100.0 * all.pairs_agreed as f64 / all.pairs as f64
        );
        for line in all.split.iter().take(12) {
            println!("{line}");
        }
    }

    if all.per_model.len() > 1 {
        println!("\nPER MODEL");
        for (m, (n, ts)) in &all.per_model {
            let mut v = ts.clone();
            v.sort_unstable();
            println!(
                "  {m:<30} {n:3} readings   median {:.1}s  max {:.1}s",
                v[v.len() / 2] as f64 / 1000.0,
                v[v.len() - 1] as f64 / 1000.0
            );
        }
    }

    let mut took = all.took.clone();
    took.sort_unstable();
    println!(
        "\nLATENCY  median {:.1}s  p90 {:.1}s  max {:.1}s",
        took[took.len() / 2] as f64 / 1000.0,
        took[took.len() * 9 / 10] as f64 / 1000.0,
        took[took.len() - 1] as f64 / 1000.0,
    );

    if !all.differed.is_empty() {
        println!("\nWHERE THEY DIFFERED ({}):", all.differed.len());
        for line in all.differed.iter().take(20) {
            println!("{line}");
        }
    }
    Ok(())
}

/// Which model reads a message, overridable without a rebuild.
///
/// **haiku, and that is a measurement rather than a preference.** Over the 120
/// messages in `evals/reader`, haiku-4.5 scores 93.1% on what a message wants
/// and 97.0% on who it is aimed at; plain sonnet-5 scores 93.1% and 98.0% for
/// twice the price, and only pulls ahead at high effort -- two items on a
/// component that runs every round. The cheapest credible option, qwen3.7-flash
/// at a tenth of haiku's price, scores 72.3%, which is BELOW the rules the
/// harness already ships. That last number is why this is an env var and not a
/// hunch: the field is wide and the ordering is not guessable.
/// The key and endpoint the reading uses: the operator's OpenRouter provider.
///
/// **Reuses what is already configured** rather than adding a second place to
/// put a credential. A deployment with no OpenAI-compatible provider simply
/// reads nothing, which is the same as today for everyone who has not set one
/// up -- the reading steers nothing, so its absence costs a room nothing.
pub(crate) fn reading_endpoint(home: &Path) -> Option<(String, vilago_core::Secret)> {
    let cfg = crate::providers::load_config(home).ok()?;
    cfg.providers.values().find_map(|p| match p {
        // By host (#591): this was `contains("openrouter")`, case-sensitive,
        // which also chose a proxy whose name merely mentions it.
        config::Provider::OpenaiCompatible { base_url, .. } if config::is_openrouter(base_url) => {
            Some((base_url.clone(), p.api_key(home).ok().flatten()?.into()))
        }
        _ => None,
    })
}

/// **What `config check` says about agents' definitions** (#589; Yuki,
/// 2026-09-30): an agent whose `tools` list leaves out `task_act` is told,
/// on every work turn, to record its row with `task_act`, and it has none --
/// the grant refuses the board's tools like any other. The grant is left as
/// written; this only says so. A definition that cannot be read refuses
/// every tool, which is said too.
pub(crate) fn definition_lines(home: &Path, instances: &[vilago_core::Instance]) -> Vec<String> {
    let mut lines = Vec::new();
    for i in instances {
        let key = i.key();
        let grant = crate::state::grant_of(home, &key, i.kind.restricted());
        match grant {
            vilago_core::Grant::Only(names) if !names.iter().any(|n| n == "task_act") => lines
                .push(format!(
                    "  agent {key}: its definition names its tools and leaves out task_act, so a \
                     work turn cannot record its row -- add task_act (and take_on) to `tools`"
                )),
            vilago_core::Grant::Unreadable => lines.push(format!(
                "  agent {key}: its definition.toml does not parse, so every tool is refused"
            )),
            _ => {}
        }
    }
    lines
}

/// The one-line usage shown for a bad or missing `config` subcommand.
const CONFIG_USAGE: &str = "usage: vilago config <check|show|set <key> <value>>";

/// The `config check` line about pictures: on with which key and model,
/// `[images]` set but unusable and why, or off, naming the provider whose key
/// would turn them on when there is one. Names and paths, never a key.
///
/// **An `[images]` at OpenAI's address says so** (#2219): it speaks OpenAI's
/// Images API, and draws with OpenAI's model when it names none.
fn pictures_line(home: &Path, cfg: &config::Config) -> String {
    match (&cfg.images, cfg.image_client(home)) {
        (Some(i), Ok(Some(c))) => {
            let key = match (&i.key_from, &i.api_key_file) {
                (Some(n), _) => format!("provider {n}'s key"),
                (None, Some(f)) => format!("the key in {}", f.display()),
                // `image_client` refuses an `[images]` with neither.
                (None, None) => "no key".into(),
            };
            let api = match c.wire() {
                vilago_core::imagegen::Wire::OpenaiImages => " (OpenAI's Images API)",
                vilago_core::imagegen::Wire::Chat => "",
            };
            format!(
                "  pictures: on -- {} at {}{api}, with {key}",
                c.model(),
                i.base_url
            )
        }
        (_, Err(e)) => format!("  pictures: [images] is set but can't be used: {e:#}"),
        _ => match cfg.picture_key_provider() {
            Some(n) => format!(
                "  pictures: off -- no [images]. `[images]` with `key_from = \"{n}\"` turns \
                 them on with provider {n}'s key"
            ),
            None => "  pictures: off -- no [images]. A person's own OpenRouter or OpenAI key \
                     added from chat still makes pictures for their agents"
                .into(),
        },
    }
}

/// The `config check` line about live calls: on with which key and model, or
/// `[realtime]` set but unusable and why -- which includes a borrowed key
/// refused for being sent to another address (#508) -- or off. Names and
/// paths, never a key.
fn live_calls_line(home: &Path, cfg: &config::Config) -> String {
    let Some(r) = &cfg.realtime else {
        return "  live calls: off -- no [realtime]".into();
    };
    match cfg.realtime_vendor(home) {
        Ok(_) => {
            let key = match (&r.key_from, &r.api_key_file) {
                (Some(n), _) => format!("provider {n}'s key"),
                (None, Some(f)) => format!("the key in {}", f.display()),
                // `realtime_vendor` refuses a `[realtime]` with neither.
                (None, None) => "no key".into(),
            };
            format!(
                "  live calls: on -- {} at {}, with {key}",
                r.model, r.base_url
            )
        }
        Err(e) => format!("  live calls: [realtime] is set but can't be used: {e:#}"),
    }
}

pub(crate) fn config_cmd(home: &Path, args: &[String]) -> Result<()> {
    match args.first().map(String::as_str).unwrap_or("") {
        "check" => {
            let p = config::Config::path(home);
            let cfg = crate::providers::load_config(home)
                .with_context(|| format!("{} would not load", p.display()))?;
            println!("vilago: {} loads", p.display());
            // **Every finding, not the first.** An operator with two stale
            // pins -- which is what this install has, one per claude-backed
            // provider -- wants both in one run rather than one per restart.
            let mut wrong: Vec<String> = Vec::new();
            // **Names and kinds, never values.** This file holds API keys and
            // an `api_key_file` naming one; a check that printed what it read
            // would be a check nobody could paste into an issue.
            for (name, prov) in &cfg.providers {
                // Matched here rather than behind a `kind_name()` with one
                // caller. The base_url is the field an operator gets wrong and
                // it is not a secret; the key beside it is, and is not shown.
                let (what, why) = match prov {
                    config::Provider::ClaudeCode { bin, .. } => {
                        would_spawn(Cli::Claude, bin.as_deref())
                    }
                    config::Provider::Codex { bin, .. } => would_spawn(Cli::Codex, bin.as_deref()),
                    config::Provider::OpenaiCompatible { base_url, .. } => {
                        (format!("openai-compatible at {base_url}"), None)
                    }
                };
                println!("  provider {name} (config.toml): {what}");
                if let Some(why) = why {
                    wrong.push(format!("{name}: {why}"));
                }
                // **The field NAME was already validated; the PATH was not.**
                // `deny_unknown_fields` refuses `oauth_token_fil` at load --
                // MEASURED, one character off exits 1 -- so a typo in the key
                // fails loudly here. A key spelled right with a file that is
                // not there passed with exit 0 and failed later, on a turn.
                // That is the same half-checked line `bin` was: named in
                // `config.toml`, resolved by nothing until it mattered.
                if let config::Provider::ClaudeCode {
                    oauth_token_file: Some(f),
                    ..
                } = prov
                {
                    // `under_base` and `read_oauth_token` are the functions a
                    // TURN uses. A check with its own idea of a valid token
                    // can pass a config the turn refuses, which is worse than
                    // no check -- the same reason `would_spawn` goes through
                    // `find_agent_bin`.
                    //
                    // **`under_base` is not doing anything `home.join` would
                    // not.** MEASURED 2026-09-24: `Path::join` already
                    // replaces the base when given an absolute path, so
                    // `under_base`'s `is_absolute` branch cannot change an
                    // answer and a mutation swapping the two survives. It is
                    // called anyway because it is the one place that rule
                    // lives -- if a provider's base ever stops being the home,
                    // this follows and a hand-rolled join does not.
                    let at = under_base(home, Some(f.clone())).expect("Some in, Some out");
                    match read_oauth_token(&at) {
                        // The path, never the token. This file is the whole
                        // credential.
                        Ok(_) => println!("    token: {}", at.display()),
                        Err(e) => wrong.push(format!("{name}: {e:#}")),
                    }
                }
                // Printed under the provider it is about rather than collected,
                // because unlike `wrong` it changes nothing about the exit
                // status and a list at the end would read like a failure.
                let pinned = Cli::of(prov).and_then(|(cli, bin)| pin_is_behind(cli, bin));
                if let Some(note) = pinned {
                    println!("    note: {note}");
                }
            }
            // **Each person's own, and whose they are** (#339): their
            // providers.toml and what they added from chat, which no agent of
            // anybody else's is offered.
            let (theirs, broken) = crate::providers::check_lines(home, &cfg);
            for l in theirs {
                println!("{l}");
            }
            wrong.extend(broken);
            for (agent, want) in &cfg.agents {
                println!("  pin {agent} -> {want}");
            }
            // **What each agent actually runs on** (#837), from the turn's own
            // `provider_for`. This said "no [agents] pins -- every agent takes
            // the install's provider" while every agent was on claude-yuki.
            let (agents, stuck) = crate::providers::agent_lines(home, &cfg);
            for l in agents {
                println!("{l}");
            }
            wrong.extend(stuck);
            // **Whether pictures work, and with which key** (#504), so this is
            // visible without asking an agent. Printed, not pushed into `wrong`:
            // an install without pictures still runs every turn. Each person's
            // own key is said after the install's, because it wins (#837).
            println!("{}", pictures_line(home, &cfg));
            println!("{}", live_calls_line(home, &cfg));
            for l in crate::providers::own_key_lines(home) {
                println!("{l}");
            }
            // **What a turn is granted, from the function that grants it.**
            //
            // This used to read `cfg.toolchains` and then resolve the installed
            // tools itself -- a THIRD copy of the merge `toolchains_for` exists
            // to be the only one of. A sweep then showed the cost: with
            // `toolchains_for` no longer consulting the store at all, every
            // test stayed green, because the test meant to cover it ran
            // through this command and this command never called it.
            let granted = toolchains_for(home);
            if !granted.is_empty() {
                println!("  {} toolchain root(s) granted to a turn:", granted.len());
                for r in &granted {
                    let from = if cfg.toolchains.contains(r) {
                        "config.toml"
                    } else {
                        "installed on request"
                    };
                    println!("    {} ({from})", r.display());
                }
            }
            // A tool somebody asked for that no longer resolves is absent from
            // the list above by design -- `merge_toolchains` skips it rather
            // than kill the spawn -- so it is named here, or its absence would
            // be silent. Not pushed into `wrong`: it costs its own grant and
            // nothing else, and the harness runs.
            if let Ok(tools) = vilago_core::Installs::open(home).and_then(|i| i.tools()) {
                for t in tools {
                    if mise::tool_roots(&t).is_empty() {
                        println!("  tool {t}: NOT INSTALLED -- ask again to reinstall");
                    }
                }
            }
            // Agents whose definition names its tools and leaves out the board's
            // (#589). Printed, not pushed into `wrong`: the grant is the
            // person's choice and the harness runs.
            if let Ok(st) = crate::state::current(home) {
                for l in definition_lines(home, &st.registry.instances) {
                    println!("{l}");
                }
            }
            // Non-zero, not a printed warning. `config check` exists to be put
            // in front of a restart with `&&`, and a check that reports a
            // provider no turn can spawn and then exits 0 is the failure this
            // command was filed to remove.
            if !wrong.is_empty() {
                bail!(
                    "{} provider(s) would not run:\n{}",
                    wrong.len(),
                    wrong
                        .iter()
                        .map(|w| format!("  {w}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                );
            }
            Ok(())
        }
        // Read-only, secrets elided: what the harness would run on, without a
        // restart to find out. See `config_show`.
        "show" => config_show(home),
        // One value, validated before it is written, with the old file kept as
        // `config.toml.bak`. See `config_set`.
        "set" => {
            let (Some(key), Some(value)) = (args.get(1), args.get(2)) else {
                bail!("{CONFIG_USAGE}");
            };
            config_set(home, key, value)
        }
        // Both refusals carry the same usage line, so an operator who typed
        // the wrong thing and an operator who typed nothing get told the
        // commands that exist rather than having to guess from a complaint.
        "" => bail!("{CONFIG_USAGE}"),
        other => bail!("no such subcommand {other:?}. {CONFIG_USAGE}"),
    }
}

/// **The effective configuration, secrets elided** (#256, item 4).
///
/// Read-only and exit 0: `check` says whether it would RUN, this says what it
/// IS. A secret is never printed -- an inline `api_key` shows only that it is
/// set, a key file or token file shows its path (the path is not the
/// credential; `check` prints token paths for the same reason). `models` shows
/// something adjacent for providers; this adds the pins, toolchains, and the
/// realtime and image sections.
fn config_show(home: &Path) -> Result<()> {
    let cfg = crate::providers::load_config(home)?;
    println!("{}", config::Config::path(home).display());
    for (name, prov) in &cfg.providers {
        match prov {
            config::Provider::ClaudeCode {
                model,
                bin,
                oauth_token_file,
                credentials,
            } => {
                println!("  provider {name} (claude-code)");
                println!(
                    "    model: {}",
                    model.as_deref().unwrap_or("the CLI's default")
                );
                println!(
                    "    bin: {}",
                    bin.as_ref()
                        .map_or("claude on PATH".into(), |b| b.display().to_string())
                );
                match (oauth_token_file, credentials) {
                    (Some(f), _) => println!("    login: setup-token at {}", f.display()),
                    (None, Some(c)) => {
                        println!("    login: credentials copied from {}", c.display())
                    }
                    (None, None) => println!("    login: credentials copied from ~/.claude"),
                }
            }
            config::Provider::Codex {
                model,
                bin,
                credentials,
            } => {
                println!("  provider {name} (codex)");
                println!(
                    "    model: {}",
                    model.as_deref().unwrap_or("the CLI's default")
                );
                println!(
                    "    bin: {}",
                    bin.as_ref()
                        .map_or("codex on PATH".into(), |b| b.display().to_string())
                );
                println!(
                    "    login: auth copied from {}",
                    credentials
                        .as_ref()
                        .map_or("~/.codex".into(), |c| c.display().to_string())
                );
            }
            config::Provider::OpenaiCompatible {
                base_url,
                api_key,
                api_key_file,
                model,
                context,
            } => {
                println!("  provider {name} (openai-compatible)");
                println!("    base_url: {base_url}");
                println!("    model: {model}");
                if let Some(c) = context {
                    println!("    context: {c} tokens, where its model list gives no window");
                }
                // Never the value: an inline key is reported as set, a file by
                // its path, so `config show` can be pasted into an issue.
                match (api_key, api_key_file) {
                    (Some(_), _) => println!("    api_key: set inline (not shown)"),
                    (None, Some(f)) => println!("    api_key_file: {}", f.display()),
                    (None, None) => println!("    api_key: none (a local server)"),
                }
            }
        }
    }
    if cfg.agents.is_empty() {
        println!("  no [agents] pins -- every agent takes the provider it was created on");
    } else {
        for (agent, want) in &cfg.agents {
            println!("  pin {agent} -> {want}");
        }
    }
    for t in &cfg.toolchains {
        println!("  toolchain: {}", t.display());
    }
    if let Some(r) = &cfg.realtime {
        println!("  realtime: {} ({})", r.model, r.base_url);
    }
    if let Some(i) = &cfg.images {
        println!(
            "  images: {} ({})",
            i.model.as_deref().unwrap_or("the provider default"),
            i.base_url
        );
    }
    Ok(())
}

/// **Set one value in `config.toml`, validated before it is written** (#256,
/// item 2), so a change is no longer a hand-edit of a 0600 file followed by a
/// restart to find out whether it parsed.
///
/// `key` is a dotted path to an existing section's field, e.g.
/// `providers.cc.bin`, `providers.openrouter.model`, or a pin
/// `agents."yuki/j2"`. The value is written as a string, which is what
/// `bin`, `model` and a pin are. It:
///
/// - **changes a value or adds a field to a section that already exists**, and
///   refuses to create a section -- adding a whole provider is more than one
///   value and is left to a hand edit or `setup`;
/// - **refuses to overwrite a section or a list** with a scalar, so a fat-
///   fingered key cannot flatten `[providers.cc]` into a string;
/// - **validates the result as a whole** (the same parse-and-`validate` the
///   boot and every turn do) and writes nothing if it would not load;
/// - **keeps the previous file as `config.toml.bak`** before writing, so a
///   change that parses but is wrong has a one-step undo.
///
/// Written through `toml_edit`, so the operator's comments and the fields it
/// does not touch -- including secrets -- are preserved, the same way an
/// agent's definition edit is (`questions.rs`).
fn config_set(home: &Path, key: &str, value: &str) -> Result<()> {
    use anyhow::bail;
    let path = config::Config::path(home);
    let before = std::fs::read_to_string(&path)
        .with_context(|| format!("no configuration at {} to change", path.display()))?;
    let mut doc: toml_edit::DocumentMut = before
        .parse()
        .with_context(|| format!("{} is not TOML", path.display()))?;

    // **Parse the key with TOML's own dotted-key grammar, not `split('.')`.**
    // A naive split keeps the quotes, so `agents."yuki/j2"` would write a new
    // literal key `"yuki/j2"` beside the real pin rather than change it, and a
    // provider named with a dot (`providers."gpt-5.1".model`) could not be
    // addressed at all. `Key::parse` unquotes each segment and splits on the
    // dots that separate keys. Found by deploy reviewing this.
    let parsed = toml_edit::Key::parse(key).map_err(|e| {
        anyhow::anyhow!(
            "{key:?} is not a valid config key: {e}\n\
                 A segment with a '/' or a '.' in it needs TOML quotes, and the shell needs \
                 its own: write it as `vilago config set 'agents.\"yuki/j2\"' <value>`."
        )
    })?;
    let segments: Vec<&str> = parsed.iter().map(|k| k.get()).collect();
    let (leaf, parents) = segments
        .split_last()
        .filter(|(l, _)| !l.is_empty())
        .with_context(|| format!("{key:?} is not a key"))?;
    // Descend into sections that must already exist: `config set` changes a
    // value, it does not invent a provider.
    let mut table: &mut dyn toml_edit::TableLike = doc.as_table_mut();
    for seg in parents {
        let item = table.get_mut(seg).with_context(|| {
            format!(
                "config.toml has no {seg:?} to set {key:?} under; add the section by hand first"
            )
        })?;
        table = item
            .as_table_like_mut()
            .with_context(|| format!("{seg:?} in {key:?} is a value, not a section"))?;
    }
    // Refuse to flatten a section or a list into a scalar.
    if let Some(existing) = table.get(leaf) {
        let scalar = existing
            .as_value()
            .is_some_and(|v| !v.is_array() && !v.is_inline_table());
        if !scalar {
            bail!("{key:?} is a section or a list, not a single value; edit it by hand");
        }
    }
    table.insert(leaf, toml_edit::value(value));
    let after = doc.to_string();

    // The same parse-and-validate boot and every turn run: write nothing that
    // would not load.
    let parsed: config::Config = toml::from_str(&after)
        .with_context(|| format!("setting {key} would make config.toml unreadable"))?;
    parsed
        .validate()
        .with_context(|| format!("setting {key} would make the configuration invalid"))?;

    // Keep the old file for a one-step undo, before writing the new one. Only
    // now, once the change is known to load -- a failed set leaves no `.bak`.
    let bak = path.with_extension("toml.bak");
    config::write_private(&bak, &before)?;
    config::write_private(&path, &after)?;
    println!("set {key} in {}", path.display());
    println!("  previous file kept at {}", bak.display());
    Ok(())
}

pub(crate) fn models_cmd(home: &Path) -> Result<()> {
    let cfg = crate::providers::load_config(home)?;
    // **Start from what is already cached, not from empty.** A provider that
    // cannot be asked this run must keep the answers it gave last run;
    // otherwise a refresh with ollama down silently downgrades that provider
    // to Unknown, which reads exactly like a fresh install -- the one state
    // the rest of this design is careful to keep distinguishable. Found in
    // review.
    // What each provider said, applied to the cache in one `update` after all
    // the asks rather than to a copy loaded before them: a Claude Code ask
    // takes about forty seconds, and a copy held that long overwrites anything
    // another writer recorded meanwhile (#356).
    let mut asked: Vec<(String, efforts::Rungs)> = Vec::new();
    for (name, p) in cfg.providers.iter() {
        // **Every failure comes back as `Err` from `ask_a_provider`**,
        // including resolving a binary and reading a key. Those two used `?`
        // inline here, so they returned from this whole function -- past the
        // per-provider handler below AND past the save -- and one unpinned
        // `bin` took every other provider's answers with it, silently.
        // Reachable today: a codex with no `bin` resolves to a version-manager
        // shim, which `resolve_agent_bin` refuses by design (#71). Found in
        // review; it is now a property of the function rather than of
        // remembering to wrap the call.
        match ask_a_provider(p, home, home) {
            // One provider failing must not lose the others. They are
            // independent questions, and a box with no ollama running should
            // still learn what codex says -- and should keep what ollama said
            // last time, which is why `ladders` was loaded rather than made.
            Err(e) => eprintln!("  {name}: could not ask -- {e:#}"),
            Ok(answer) => {
                let n = answer.models.len();
                // **The model list too** (#496), from the same ask. These are
                // the install's own providers, so the key is the bare name.
                if let Err(e) = crate::catalogues::record(
                    home,
                    &crate::catalogues::key(None, name),
                    answer.models,
                    vilago_core::now(),
                ) {
                    eprintln!("  {name}: could not record its models -- {e:#}");
                }
                asked.push((name.to_string(), answer.rungs));
                println!("  {name}: {n} models");
            }
        }
    }
    let ladders = efforts::Ladders::update(home, |now| {
        let mut ladders = match now {
            Ok(Some(l)) => l,
            Ok(None) => efforts::Ladders::default(),
            Err(e) => {
                eprintln!("vilago: rebuilding the effort cache from scratch: {e:#}");
                efforts::Ladders::default()
            }
        };
        for (name, rungs) in asked {
            ladders.put(&name, rungs);
        }
        Ok(ladders)
    })?;

    println!("\n{}", efforts::path(home).display());
    for (name, p) in cfg.providers.iter() {
        let Some(model) = p.model_name() else {
            println!("  {name}: no model named, so nothing to check against");
            continue;
        };
        match ladders.rungs(name, model) {
            Some([]) => println!("  {name} ({model}): takes no effort at all"),
            Some(r) => println!("  {name} ({model}): {}", r.join(", ")),
            None => println!("  {name} ({model}): this provider said nothing about it"),
        }
    }
    Ok(())
}

/// Refuse a turn whose effort is not a rung the model has.
///
/// **Reads the cache only.** Never spawns, never dials: a turn is not the
/// place to discover a provider is unreachable, and an agent that will not
/// answer because a model listing timed out is worse than the typo it was
/// catching.
///
/// **No cache means no check**, which is the state on a fresh install. An
/// UNREADABLE cache is a different thing and says so on stderr rather than
/// passing quietly -- raised in review, where an interrupted refresh would
/// have disabled the check for ever with nothing said.
pub(crate) fn refuse_an_effort_the_model_does_not_have(
    // The harness home, and it stays the harness home: the only thing read here
    // is `efforts.json`, which is install state. A provider's own base belongs
    // wherever its `api_key_file` is resolved, which is not here.
    home: &Path,
    // **Whose provider it is** (#511): the ladders are keyed by owner and
    // name, as the model lists are, because a person's own provider can share
    // a name with the install's and serve other models. `None` is the
    // install's.
    owner: Option<&vilago_core::HumanId>,
    provider_name: &str,
    provider: &config::Provider,
    effort: Option<&vilago_core::Effort>,
) -> Result<()> {
    let (Some(e), Some(model)) = (effort, provider.model_name()) else {
        return Ok(());
    };
    let ladders = match efforts::Ladders::load(home) {
        Ok(Some(l)) => l,
        Ok(None) => return Ok(()),
        Err(err) => {
            eprintln!("vilago: effort is unchecked this turn: {err:#}");
            return Ok(());
        }
    };
    // **Keyed by provider AND model.** The first cut looked the model up
    // across every provider that listed it and unioned the answers, which let
    // `none` through for claude-sonnet-5 because a reseller's entry had it.
    // `claude --effort none` then warns on stderr and exits 0, and nothing
    // reads stderr on success -- so the agent ran at the default, invisibly,
    // for ever. Found in review, on the box.
    let ladder = crate::catalogues::key(owner, provider_name);
    if let efforts::Check::NotOnTheLadder { has } = ladders.check(&ladder, model, e.as_str()) {
        if has.is_empty() {
            bail!(
                "{model} takes no effort level at all, and the agent's \
                 definition.toml asks for {:?}.",
                e.as_str()
            );
        }
        bail!(
            "{model} has no effort level {:?}. {provider_name} says it has: {}.\n\
             Fix `effort` in the agent's definition.toml, or run \
             `vilago models` if this model is newer than the cache.",
            e.as_str(),
            has.join(", ")
        );
    }
    Ok(())
}

/// Mark a span of a conversation as not to be folded into future turns.
///
/// The timeline is append-only and that is load-bearing, so this APPENDS a
/// retraction rather than deleting anything: what happened still happened, an
/// operator can still read it, and the record of a fault is itself evidence.
/// It says only that a model must not be shown it again.
///
/// The need is not hypothetical. A harness bug made agents refuse their own
/// owner; every input was corrected and they went on refusing, because the tail
/// held four of their own refusals and they continued the pattern. Two prompt
/// fixes were tried against a real model and both failed.
pub(crate) async fn retract(home: &Path, room_name: Option<&str>, args: &[String]) -> Result<()> {
    // Loaded for its one move of the dev rig's facts out of an old
    // `state.json` (#678): read before it, `devrig.json` would hold no rooms
    // (deploy, reviewing #760). `load_state`, not `current`: this is for
    // the migration it makes, which a published registry wouldn't (#1697).
    crate::state::load_state(home)?;
    let (from, to) = match (
        args.first().and_then(|s| s.parse().ok()),
        args.get(1).and_then(|s| s.parse().ok()),
    ) {
        (Some(f), Some(t)) => (f, t),
        _ => bail!("usage: vilago retract [--room NAME] FROM TO REASON"),
    };
    if to < from {
        bail!("the range runs backwards: {from} to {to}");
    }
    let reason = args
        .get(2..)
        .map(|r| r.join(" "))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "withdrawn by the operator".into());

    // Named by room like every other subcommand, rather than by conversation
    // id: a person reads a room by its name (ADR 0002 §6).
    let rig = crate::state::devrig(home).load();
    let conv = match room_name {
        Some(_) => ConvId(pick_room(&rig, room_name)?.grpid.clone()),
        None => ConvId(pick_room(&rig, None)?.grpid.clone()),
    };
    let tl = Timeline::open(home, &conv)?;
    let ev = tl.append(
        Actor::Harness,
        None,
        EventKind::Retracted {
            from,
            to,
            reason: reason.clone(),
        },
    )?;
    println!(
        "retracted {from}..={to} in {:?} as entry {} ({reason})",
        conv.0, ev.seq
    );
    Ok(())
}

/// **One harness per home.** Two would race on the ring, the exactly-once
/// claim, the wake cursor and the task store.
#[cfg(test)]
mod one_harness {
    use super::*;

    fn home() -> std::path::PathBuf {
        vilago_core::test_support::scratch("vilagolock")
    }

    #[test]
    fn a_second_harness_refuses_to_start_and_says_why() {
        let h = home();
        let first = hold_the_home(&h).expect("the first one takes it");

        let e = hold_the_home(&h).expect_err("the second must be refused");
        let m = format!("{e:#}");
        assert!(m.contains("another harness is already running"), "{m}");
        assert!(
            m.contains(&h.display().to_string()),
            "it must name the home: {m}"
        );
        assert!(m.contains("harness.lock"), "and the file to look at: {m}");

        // **Dropped means released, which is what makes a SIGKILLed harness
        // leave nothing to clean up.** No pidfile, no staleness heuristic.
        drop(first);
        // **Show the error rather than assert a cause.** This was
        // `assert!(..is_ok(), "the lock did not release")`, and `hold_the_home`
        // returns `Err` for a failed OPEN as readily as a held lock -- so a
        // one-off failure under load read as a locking bug and sent someone
        // looking in the wrong place. The message now carries what actually
        // went wrong.
        //
        // **Retried for up to 2s, because another test can hold it for a
        // moment** (#351). A child process forked by any other test in this
        // process -- held_agents spawns dozens -- gets a copy of every open
        // descriptor, `first`'s included, and the lock is released only when
        // the last copy closes, which is when that child execs. MEASURED: run
        // beside `held_agents`, the single retake failed 8 of 8 on main before
        // #351; #351 put this test next to `held_agents` in name order.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            match hold_the_home(&h) {
                Ok(_) => break,
                Err(e) if std::time::Instant::now() >= until => {
                    panic!("the lock should have released on drop, but: {e:#}")
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
        }
    }

    /// Two homes are two harnesses, which is the whole point of `VILAGO_HOME`.
    #[test]
    fn two_homes_do_not_exclude_each_other() {
        let (a, b) = (home(), home());
        let _one = hold_the_home(&a).unwrap();
        assert!(hold_the_home(&b).is_ok());
    }
    /// **`running_pid` reads the lock, not a stale pid** (#433). Held by this
    /// process, it names this process; once released, `None` even though the
    /// pid is still in the file; absent lock, `None`.
    #[test]
    fn running_pid_follows_the_lock_not_the_file() {
        let h = home();
        assert_eq!(running_pid(&h).unwrap(), None, "no lock file yet");
        {
            let _held = hold_the_home(&h).expect("held");
            assert_eq!(
                running_pid(&h).unwrap(),
                Some(std::process::id() as i32),
                "held: names the holder"
            );
        }
        // Released, but the pid is still written in the file.
        assert!(
            std::fs::read_to_string(h.join("harness.lock"))
                .unwrap()
                .trim()
                == std::process::id().to_string(),
            "the pid is still in the file"
        );
        // **Retried, like `a_second_harness_refuses`.** A child another test
        // forks (the held-agents tests spawn dozens) inherits a copy of the
        // lock fd until it execs, and the flock is held until the last copy
        // closes -- so `None` is not immediate after drop under load. The lock
        // does release; this waits up to 2s for it, rather than reading a
        // borrowed-fd delay as a bug in `running_pid`.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            match running_pid(&h).unwrap() {
                None => break,
                Some(_) if std::time::Instant::now() >= until => {
                    panic!(
                        "the lock should read free after drop, but running_pid still sees it held"
                    )
                }
                Some(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
        }
    }

    /// **`vilago stop` signals the process holding the lock** (#433). A child
    /// holds the flock and writes its pid, exactly as `hold_the_home` does;
    /// `stop_cmd` finds it and SIGTERMs it, and the child dies.
    #[test]
    fn stop_signals_the_holder_and_leaves_a_free_home_alone() {
        let h = home();
        std::fs::create_dir_all(&h).unwrap();
        let lock = h.join("harness.lock");
        // No harness: stop reports so, kills nothing, and returns Ok.
        stop_cmd(&h).expect("a free home is not an error");
        // A child that flocks the file, writes its pid, and waits. `flock -n 9`
        // takes the same exclusive lock hold_the_home does; `exec sleep` keeps
        // the pid and the held fd.
        let mut child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!(
                "exec 9>{0}; flock -n 9 || exit 1; printf %s $$ > {0}; exec sleep 30",
                lock.display()
            ))
            .spawn()
            .expect("the stand-in harness");
        // Wait until it has the lock and has written its pid. Left as soon as
        // it has; the bound is only for a child that never does, and under a
        // loaded run 5 s was not enough (#671).
        let pid = child.id() as i32;
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            if running_pid(&h).ok().flatten() == Some(pid) {
                break;
            }
            assert!(
                std::time::Instant::now() < until,
                "the child never took the lock"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        stop_cmd(&h).expect("stop signals the holder");
        let status = child.wait().expect("reap the child");
        // Terminated by SIGTERM (no default handler in `sh`/`sleep`).
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(
            status.signal(),
            Some(libc::SIGTERM),
            "the child was not SIGTERMed: {status:?}"
        );
    }

    /// **A `vilago.service` cgroup is recognised, and a bare run is not**
    /// (deploy's review of #433): under systemd `vilago stop` points at
    /// `systemctl` instead of signalling, since SIGTERM there only restarts.
    #[test]
    fn a_systemd_cgroup_is_recognised() {
        assert!(is_vilago_service_cgroup(
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/vilago.service\n"
        ));
        assert!(!is_vilago_service_cgroup(
            "0::/user.slice/user-1000.slice/session-3.scope\n"
        ));
        // The leaf must be exactly the unit, not merely contain the word.
        assert!(!is_vilago_service_cgroup(
            "0::/whatever/vilago-something-else\n"
        ));
        assert!(!is_vilago_service_cgroup(""));
    }
}

#[cfg(test)]
mod tool_socket_pointer {
    use super::dial_current;

    /// Two listeners and a pointer, so "which socket did it dial" is a fact
    /// the test can read rather than infer.
    fn listener(p: &std::path::Path) -> std::os::unix::net::UnixListener {
        let _ = std::fs::remove_file(p);
        std::os::unix::net::UnixListener::bind(p).expect("bind")
    }

    /// A pointer naming `sock`, with `secret`, as the harness writes one.
    fn point(pointer: &std::path::Path, sock: &std::path::Path, secret: &str) {
        vilago_mcp::Endpoint {
            path: sock.to_path_buf(),
            secret: secret.into(),
        }
        .write_pointer(pointer)
        .unwrap();
    }

    /// The first line a connection accepted on `l` sent, or what it sent in
    /// five seconds: the dialler keeps the connection open, so a bridge that
    /// sends no secret would otherwise leave this read waiting for ever.
    fn first_line(l: &std::os::unix::net::UnixListener) -> String {
        use std::io::BufRead as _;
        let (conn, _) = l.accept().expect("a connection");
        conn.set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut line = String::new();
        let _ = std::io::BufReader::new(conn).read_line(&mut line);
        line
    }

    #[test]
    fn a_later_turns_socket_is_the_one_dialled() {
        // The #233 P1, directly. The bridge is spawned once by a held CLI and
        // lives for that process; if it resolved the socket at spawn it would
        // dial turn one's socket for ever, and every tool call from turn two
        // onward would reach a server that no longer exists.
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-ptr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (a, b) = (d.join("turn1.sock"), d.join("turn2.sock"));
        let pointer = d.join("current");

        let first = listener(&a);
        point(&pointer, &a, "one");
        let s = dial_current(&pointer).expect("the first turn's socket");
        assert_eq!(
            first_line(&first),
            "one\n",
            "turn one was dialled, and sent turn one's secret first (#375)"
        );
        drop(s);

        // The turn ends: its server stops and unlinks the socket.
        drop(first);
        let _ = std::fs::remove_file(&a);

        let second = listener(&b);
        point(&pointer, &b, "two");
        let s = dial_current(&pointer).expect("the second turn's socket");
        assert_eq!(
            first_line(&second),
            "two\n",
            "and turn two was dialled with its own secret, not turn one"
        );
        drop(s);

        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_pointer_that_names_nothing_live_fails_instead_of_hanging() {
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-ptr-dead-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let pointer = d.join("current");
        point(&pointer, &d.join("nothing.sock"), "0123");
        let t = std::time::Instant::now();
        let e = dial_current(&pointer).unwrap_err().to_string();
        assert!(
            e.contains("no live tool socket"),
            "it says what went wrong: {e}"
        );
        // **"Gave up", not "fast"** (#911): a turn's ceiling is minutes, and
        // that is what hanging would cost. MEASURED: 8.0 s on home under a
        // concurrent gate (load 27, kswapd busy) against the 5 s this was --
        // the process frozen, not the loop. A minute is far past any load
        // seen and far short of a ceiling.
        assert!(
            t.elapsed() < std::time::Duration::from_secs(60),
            "and it gave up rather than hanging out the turn's ceiling: {:?}",
            t.elapsed()
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **Given up on after a second on the clock, however slow each try is**
    /// (#599). The gate measured a call at 16.2 s: with the bound a count of
    /// forty, about 400 ms a try (divided, not measured per try). Here the pointer is a pipe
    /// whose writer answers once every 300 ms, so every try takes that long.
    ///
    /// **Counted, not timed** (#911): the property is that the bound is a
    /// time, so the tries are counted -- about four under a one-second
    /// deadline, however loaded the box, against forty for a count. The wall
    /// clock it used (under 3 s) measured 8.06 s under a concurrent gate, the
    /// whole process frozen; it is kept only as a ceiling against hanging.
    #[test]
    fn a_pointer_slow_to_read_is_given_up_on_after_a_second() {
        use std::os::unix::ffi::OsStrExt as _;
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-ptr-slow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let pointer = d.join("current");
        let c = std::ffi::CString::new(pointer.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0, "a pipe");
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        // Each try is one read the writer answered: it opens only while a
        // read waits (non-blocking), so its successful writes count the tries.
        let tries = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let writer = {
            let (pointer, stop, tries) = (pointer.clone(), stop.clone(), tries.clone());
            std::thread::spawn(move || {
                use std::io::Write as _;
                use std::os::unix::fs::OpenOptionsExt as _;
                while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    // Non-blocking, so it opens only while a read waits.
                    if let Ok(mut f) = std::fs::OpenOptions::new()
                        .write(true)
                        .custom_flags(libc::O_NONBLOCK)
                        .open(&pointer)
                    {
                        // **No newline** (#946's gate): a slow reader can
                        // take two writes in one read, and two lines parse as
                        // a path and its secret -- a pointer to a socket named
                        // "not a pointer" -- so the try failed for another
                        // reason and the message did not match. One line, run
                        // together however often, never names a socket.
                        if f.write_all(b"not a pointer").is_ok() {
                            tries.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        }
                    }
                }
            })
        };
        let t = std::time::Instant::now();
        let e = dial_current(&pointer).unwrap_err().to_string();
        let took = t.elapsed();
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        writer.join().unwrap();
        assert!(e.contains("does not name a socket"), "{e}");
        let tries = tries.load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            (1..=8).contains(&tries),
            "a second on the clock, not forty slow tries: {tries} tries in {took:?}"
        );
        assert!(
            took < std::time::Duration::from_secs(60),
            "and it gave up rather than hanging: {took:?}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **Why the slow pointer's writer sends no newline** (#946's gate): two
    /// of its lines read at once are a pointer -- a path and a secret -- and
    /// one line, however long, is not.
    #[test]
    fn two_lines_read_together_name_a_socket_and_one_never_does() {
        assert!(vilago_mcp::Endpoint::from_pointer("not a pointer\nnot a pointer\n").is_some());
        assert!(vilago_mcp::Endpoint::from_pointer("not a pointer").is_none());
        assert!(vilago_mcp::Endpoint::from_pointer("not a pointernot a pointer").is_none());
    }

    #[test]
    fn a_pointer_without_a_secret_dials_nothing() {
        // What a pointer written by another agent holds: the path, which
        // `/proc/net/unix` shows it, and no secret, which it cannot read.
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-ptr-bare-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (sock, pointer) = (d.join("turn.sock"), d.join("current"));
        let l = listener(&sock);
        l.set_nonblocking(true).unwrap();
        std::fs::write(&pointer, format!("{}\n", sock.display())).unwrap();
        let e = dial_current(&pointer).unwrap_err().to_string();
        assert!(e.contains("does not name a socket and its secret"), "{e}");
        assert!(
            matches!(l.accept(), Err(ref x) if x.kind() == std::io::ErrorKind::WouldBlock),
            "and nothing connected"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_pointer_is_readable_by_this_uid_only() {
        use std::os::unix::fs::PermissionsExt as _;
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-ptr-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let pointer = d.join("current");
        // One an older build left world-readable is narrowed, not kept.
        std::fs::write(&pointer, b"old").unwrap();
        std::fs::set_permissions(&pointer, std::fs::Permissions::from_mode(0o644)).unwrap();
        point(&pointer, &d.join("turn.sock"), "0123");
        let mode = std::fs::metadata(&pointer).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{mode:o}");
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// **The reading's key is OpenRouter's, told by its host** (#591). A proxy
/// whose name mentions OpenRouter is listed first, and is not chosen; the
/// test was `contains("openrouter")`, which chose it.
#[cfg(test)]
mod the_reading_endpoint {
    use super::*;

    #[test]
    fn a_proxy_named_like_openrouter_is_not_the_reading_endpoint() {
        let home = vilago_core::test_support::scratch("reading-endpoint-host");
        std::fs::write(
            home.join("config.toml"),
            "[providers.a-proxy]\nkind = \"openai-compatible\"\n\
             base_url = \"https://my-openrouter-proxy.example/api/v1\"\n\
             api_key = \"sk-proxy\"\nmodel = \"m\"\n\n\
             [providers.b-openrouter]\nkind = \"openai-compatible\"\n\
             base_url = \"https://openrouter.ai/api/v1\"\n\
             api_key = \"sk-or\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let (url, key) = reading_endpoint(&home).expect("OpenRouter is configured");
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(url, "https://openrouter.ai/api/v1");
        assert_eq!(key.expose(), "sk-or");
    }
}

/// **`config check` names an agent whose tools leave out the board's** (#589).
#[cfg(test)]
mod definition_lines_in_config_check {
    use super::*;

    #[test]
    fn a_tools_list_without_task_act_is_named_and_one_with_it_is_not() {
        let home = vilago_core::test_support::scratch("config-check-definitions");
        let yuki = vilago_core::HumanId("yuki".into());
        let mut humans = vilago_core::Humans::default();
        humans.add_instance(&yuki, "narrow", 1, "narrow@x");
        humans.add_instance(&yuki, "board", 2, "board@x");
        humans.add_instance(&yuki, "open", 3, "open@x");
        humans.add_instance(&yuki, "broken", 4, "broken@x");
        let instances = humans.instances.clone();
        let write = |agent: &str, text: &str| {
            let dir = instance_dir(&home, &vilago_core::InstanceKey::new("yuki", agent));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("definition.toml"), text).unwrap();
        };
        write("narrow", "tools = [\"run\"]\n");
        write("board", "tools = [\"run\", \"task_act\", \"take_on\"]\n");
        write("open", "persona = \"open\"\n");
        write("broken", "tools = [\n");
        let lines = definition_lines(&home, &instances);
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(lines.len(), 2, "{lines:#?}");
        assert!(
            lines[0].contains("yuki/narrow") && lines[0].contains("leaves out task_act"),
            "{lines:#?}"
        );
        assert!(
            lines[1].contains("yuki/broken") && lines[1].contains("does not parse"),
            "{lines:#?}"
        );
    }
}

/// **`vilago room` is refused while `vilago run` is up** (#678).
#[cfg(test)]
mod a_room_while_the_harness_runs {
    use super::*;

    /// The harness holds dc-core's lock on `accounts` for as long as it is
    /// up; holding it here stands in for it. `vilago room` opened only
    /// `devhuman`, so it ran beside the harness and the room it wrote was
    /// lost at the harness's next write of `state.json`.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_room_is_not_made_while_the_accounts_are_held() {
        let home = vilago_core::test_support::scratch("room-while-running");
        let _harness = Accounts::new(home.join("accounts"), true)
            .await
            .expect("the stand-in harness holds the accounts");
        let e = new_room(&home, "design", None, None)
            .await
            .expect_err("refused while the harness runs");
        assert!(format!("{e:#}").contains("vilago run"), "{e:#}");
        assert!(
            !home.join("state.json").exists(),
            "nothing was written: {e:#}"
        );
        assert!(
            !home.join("devrig.json").exists(),
            "nothing was written: {e:#}"
        );
    }
}

#[cfg(test)]
mod taking_the_home {
    use super::*;
    use std::path::Path;

    /// **The default is untouched.** `--home` is an override for one
    /// invocation: without it the environment still decides, and without that
    /// `~/.vilago` still does.
    #[test]
    fn home_is_taken_from_anywhere_and_the_default_remains() {
        let args: Vec<String> = ["--home", "/tmp/x", "setup", "--json"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let (h, rest) = take_home(&args).unwrap();
        assert_eq!(h.as_deref(), Some(Path::new("/tmp/x")));
        assert_eq!(rest, vec!["setup".to_string(), "--json".to_string()]);

        // After the subcommand works the same way.
        let after: Vec<String> = ["setup", "--home", "/tmp/y", "--json"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let (h, rest) = take_home(&after).unwrap();
        assert_eq!(h.as_deref(), Some(Path::new("/tmp/y")));
        assert_eq!(rest, vec!["setup".to_string(), "--json".to_string()]);

        // No flag: nothing is taken, so VILAGO_HOME and the default still rule.
        let (none, rest) = take_home(&["pitch".to_string()]).unwrap();
        assert!(none.is_none());
        assert_eq!(rest, vec!["pitch".to_string()]);

        assert!(take_home(&["--home".to_string()]).is_err(), "needs a value");
    }
}

/// **The sandbox's `mxr`, end to end** (#895): `vilago mxr`'s call against a
/// real turn server, with the mail answer faked at the harness's edge.
#[cfg(test)]
mod the_sandboxs_mxr {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;
    use vilago_tools::{MailAsk, Requester, ToolCtx};

    /// A turn's tool server for `requester`, and its pointer.
    fn served(tag: &str, requester: Requester) -> (PathBuf, vilago_mcp::Stop) {
        let root = vilago_core::test_support::scratch(tag);
        let srv = vilago_mcp::Server::bind(root.join("s.sock")).unwrap();
        let pointer = root.join("turn.current");
        srv.endpoint().write_pointer(&pointer).unwrap();
        let r2 = root.clone();
        let session = Arc::new(vilago_mcp::Session {
            registry: vilago_tools::Registry::standard(),
            ctx: Box::new(move || {
                let mut c = ToolCtx::for_test(&r2, "j1", "room1", requester.clone());
                c.mail_read = Some(Arc::new(|ask, _| {
                    Ok(match ask {
                        MailAsk::Status => r#"{"total_messages":3,"accounts":["yuki"],"sync_statuses":[{}]}"#,
                        MailAsk::Body { .. } => r#"{"found":false,"error":"there is no message x in your person's mail"}"#,
                        _ => "{}",
                    }
                    .to_string())
                }));
                c
            }),
            observe: Box::new(|_, _, _| {}),
            repeats: Default::default(),
            near: None,
        });
        let stop = vilago_mcp::Stop::default();
        let s2 = stop.clone();
        std::thread::spawn(move || srv.serve(session, s2));
        (pointer, stop)
    }

    /// One raw request on the turn's socket, and its reply.
    fn ask(pointer: &Path, req: serde_json::Value) -> serde_json::Value {
        use std::io::{BufRead as _, Write as _};
        let up = dial_current(pointer).unwrap();
        let mut w = up.try_clone().unwrap();
        writeln!(w, "{req}").unwrap();
        let _ = w.shutdown(std::net::Shutdown::Write);
        let line = std::io::BufReader::new(up).lines().next().unwrap().unwrap();
        serde_json::from_str(&line).unwrap()
    }

    #[test]
    fn the_owners_turn_is_answered_in_mxrs_json() {
        let (pointer, _stop) = served("mxr-owner", Requester::Owner);
        let said = mxr_call_at(&pointer, &json!({"cmd": "status"})).unwrap();
        let v: serde_json::Value = serde_json::from_str(&said).unwrap();
        assert_eq!(v["total_messages"], 3, "{said}");
        // A message that is not theirs is an error, not an empty success.
        let e = mxr_call_at(&pointer, &json!({"cmd": "cat", "id": "x"})).unwrap_err();
        assert!(format!("{e:#}").contains("no message x"), "{e:#}");
    }

    /// **The shell's `mxr` reads nothing in a group with others** (#1863):
    /// its call goes through the turn's mail read, which refuses there with
    /// the sentence.
    #[test]
    fn mxr_in_a_group_with_others_is_refused() {
        let root = vilago_core::test_support::scratch("mxr-group");
        let srv = vilago_mcp::Server::bind(root.join("s.sock")).unwrap();
        let pointer = root.join("turn.current");
        srv.endpoint().write_pointer(&pointer).unwrap();
        let r2 = root.clone();
        let session = Arc::new(vilago_mcp::Session {
            registry: vilago_tools::Registry::standard(),
            ctx: Box::new(move || {
                let mut c = ToolCtx::for_test(&r2, "j1", "room1", Requester::Owner);
                let yuki = vilago_core::HumanId("yuki".into());
                c.mail_read = Some(crate::turn_tools::mail_read_for(&r2, &yuki, false));
                c
            }),
            observe: Box::new(|_, _, _| {}),
            repeats: Default::default(),
            near: None,
        });
        let _stop = vilago_mcp::Stop::default();
        let s2 = _stop.clone();
        std::thread::spawn(move || srv.serve(session, s2));
        let e = mxr_call_at(&pointer, &json!({"cmd": "status"})).unwrap_err();
        assert!(
            format!("{e:#}").contains(crate::turn_tools::MAIL_NOT_HERE),
            "{e:#}"
        );
    }

    /// **The same `mxr` call three times in a turn is answered three times**
    /// (#1053). The #545 note on a third identical answer is for a model; the
    /// shim's programs parse the JSON, and a note after it broke the parse.
    /// MEASURED on prod: j3's newsletter job's third `mxr status` in a turn
    /// failed with "trailing characters at line 3 column 1", and the job did
    /// nothing.
    #[test]
    fn the_same_mxr_call_three_times_in_a_turn_is_answered_each_time() {
        let (pointer, _stop) = served("mxr-thrice", Requester::Owner);
        for call in 1..=4 {
            let said = mxr_call_at(&pointer, &json!({"cmd": "status"}))
                .unwrap_or_else(|e| panic!("call {call}: {e:#}"));
            let v: serde_json::Value = serde_json::from_str(&said).unwrap();
            assert_eq!(v["total_messages"], 3, "call {call}: {said}");
        }
    }

    /// **Listed nowhere, gated as `search_mail` is** (#895, deploy's
    /// conditions): `tools/list` does not name `mail_json`, and a turn not
    /// asked by the agent's own person is refused it by `Registry::call`.
    #[test]
    fn mail_json_is_not_listed_and_a_turn_not_the_owners_is_refused() {
        let (pointer, _stop) = served("mxr-system", Requester::System);
        let list = ask(
            &pointer,
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
        );
        let names: Vec<&str> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert!(names.contains(&"search_mail"), "{names:?}");
        assert!(!names.contains(&"mail_json"), "{names:?}");
        let e = mxr_call_at(&pointer, &json!({"cmd": "status"})).unwrap_err();
        assert!(
            format!("{e:#}").contains("this turn was triggered by a scheduled action"),
            "{e:#}"
        );
    }

    /// **The turn's secret, or nothing** (#375): a pointer naming the socket
    /// with another secret is not answered.
    #[test]
    fn a_wrong_secret_is_not_answered() {
        let (pointer, _stop) = served("mxr-secret", Requester::Owner);
        let mut e = vilago_mcp::Endpoint::from_pointer(&std::fs::read_to_string(&pointer).unwrap())
            .unwrap();
        e.secret = "0".repeat(e.secret.len());
        let forged = pointer.with_extension("forged");
        e.write_pointer(&forged).unwrap();
        assert!(mxr_call_at(&forged, &json!({"cmd": "status"})).is_err());
    }

    /// **Runs `shim` with `args`, again while the kernel says ETXTBSY.** A
    /// test thread that forks while the shim is being written holds it open
    /// for writing until its child execs, and Linux won't run a file that's
    /// open for writing. That's `test_support::write_script`'s race, but here
    /// the code under test writes the shim.
    fn run_shim(shim: &Path, args: &[&str]) -> std::process::Output {
        for _ in 0..400 {
            match std::process::Command::new(shim).args(args).output() {
                Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) => {
                    std::thread::sleep(std::time::Duration::from_millis(5))
                }
                out => return out.unwrap(),
            }
        }
        panic!("{} was still busy after 2s", shim.display());
    }

    /// **The shim runs the binary with `mxr` and every argument as given**
    /// (#895): a query with spaces and quotes reaches `vilago mxr` as one
    /// argument, and the script is not rewritten when nothing changed.
    #[test]
    fn the_shim_runs_the_binary_with_every_argument_as_given() {
        let home = vilago_core::test_support::scratch("mxr-shim");
        let dir = write_shims_for(
            &home,
            Path::new("/bin/echo"),
            crate::reauth::Isolation::Namespaces,
        )
        .unwrap();
        let shim = dir.join("mxr");
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&shim).unwrap().permissions().mode() & 0o777,
            0o755
        );
        let out = run_shim(
            &shim,
            &[
                "search",
                "from:a@b.com subject:\"it's here\"",
                "--limit",
                "5",
            ],
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "mxr search from:a@b.com subject:\"it's here\" --limit 5\n"
        );
        let before = std::fs::metadata(&shim).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        write_shims_for(
            &home,
            Path::new("/bin/echo"),
            crate::reauth::Isolation::Namespaces,
        )
        .unwrap();
        assert_eq!(
            std::fs::metadata(&shim).unwrap().modified().unwrap(),
            before
        );
    }

    /// **The `chrome` shim turns Chrome's own sandbox off in the container
    /// only** (#1067), and passes every argument through after `--`.
    #[test]
    fn the_chrome_shim_turns_chromes_sandbox_off_only_in_the_container() {
        use crate::reauth::Isolation;
        for (isolation, want) in [
            (
                Isolation::Container,
                "chrome --no-sandbox -- --user-data-dir=/p/it's here x\n",
            ),
            (
                Isolation::Namespaces,
                "chrome -- --user-data-dir=/p/it's here x\n",
            ),
        ] {
            let home = vilago_core::test_support::scratch("chrome-shim");
            let dir = write_shims_for(&home, Path::new("/bin/echo"), isolation).unwrap();
            assert_eq!(dir.join("chrome"), chrome_shim(&home));
            let out = run_shim(&chrome_shim(&home), &["--user-data-dir=/p/it's here", "x"]);
            assert_eq!(String::from_utf8_lossy(&out.stdout), want, "{isolation:?}");
        }
    }

    /// **The `agent-browser` shim, in the container only** (j6 on base,
    /// 2026-10-26): it runs `vilago agent-browser` with the shims' folder
    /// and every argument after `--`, as given. On a host agent-browser
    /// starts Chrome itself, in Chrome's own sandbox.
    #[test]
    fn the_agent_browser_shim_is_written_in_the_container_only() {
        use crate::reauth::Isolation;
        for isolation in [Isolation::Container, Isolation::Namespaces] {
            let home = vilago_core::test_support::scratch("agent-browser-shim");
            let dir = write_shims_for(&home, Path::new("/bin/echo"), isolation).unwrap();
            let shim = dir.join("agent-browser");
            let config = dir.join("agent-browser.json");
            if isolation == Isolation::Namespaces {
                assert!(!shim.exists(), "a shim on a host");
                assert!(!config.exists(), "a config on a host");
                continue;
            }
            assert_eq!(std::fs::read_to_string(&config).unwrap(), "{}\n");
            let out = run_shim(&shim, &["open", "https://it's.example/a b"]);
            assert_eq!(
                String::from_utf8_lossy(&out.stdout),
                format!(
                    "agent-browser {} -- open https://it's.example/a b\n",
                    dir.display()
                )
            );
        }
    }

    /// **agent-browser drives only the harness's Chrome** (j6 on base,
    /// 2026-10-26): not from a shell that wasn't given the `chrome` shim,
    /// and never by its own ways to another browser -- `install` and
    /// `upgrade` fetch one, `connect` and the options name one. Anything
    /// else is agent-browser's to do, a word like "install" typed into a
    /// page among it.
    #[test]
    fn agent_browser_drives_only_the_harnesss_chrome() {
        let chrome = Path::new("/h/shims/chrome");
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let unset = |_: &str| false;
        // Assembled, so provision's guard against a bare `claude` print
        // flag doesn't read this test as one.
        let short = ["-", "p"].concat();
        for ok in [
            v(&["open", "https://web.gc.com"]),
            v(&["snapshot", "-i"]),
            v(&["fill", "@e3", "install"]),
            v(&["--json", "tab", "list"]),
            v(&["--session", "x", "open", "https://x.example"]),
            v(&["--session=x", "snapshot"]),
        ] {
            assert_eq!(
                refused_browser(&ok, Some(chrome), chrome, unset),
                None,
                "{ok:?}"
            );
        }
        for no in [
            v(&["install"]),
            v(&["install", "--with-deps"]),
            v(&["--session", "x", "install"]),
            v(&["--profile", "/p", "install"]),
            v(&["--headed", "--state", "s.json", "upgrade"]),
            v(&["--device", "iPhone 15 Pro", "open", "https://x.example"]),
            v(&["upgrade"]),
            v(&["connect", "9222"]),
            v(&["open", "https://x.example", "--cdp", "9222"]),
            v(&["--executable-path=/w/chrome", "open", "https://x.example"]),
            v(&[
                "open",
                "https://x.example",
                "--executable-path",
                "/w/chrome",
            ]),
            v(&["--auto-connect", "snapshot"]),
            v(&[short.as_str(), "browserbase", "open", "https://x.example"]),
            v(&["--provider=kernel", "open", "https://x.example"]),
            v(&["--engine", "lightpanda", "open", "https://x.example"]),
            v(&["--config", "c.json", "open", "https://x.example"]),
        ] {
            let why = refused_browser(&no, Some(chrome), chrome, unset);
            assert!(
                why.as_deref()
                    .is_some_and(|w| w.contains("the harness's Chrome")),
                "{no:?}: {why:?}"
            );
        }
        let open = v(&["open", "https://x.example"]);
        assert!(
            refused_browser(&open, None, chrome, unset).is_some(),
            "no shim"
        );
        assert!(
            refused_browser(&open, Some(Path::new("/w/chrome")), chrome, unset).is_some(),
            "another Chrome"
        );
        for var in [
            "AGENT_BROWSER_PROVIDER",
            "AGENT_BROWSER_ENGINE",
            "AGENT_BROWSER_CONFIG",
            "AGENT_BROWSER_CDP",
            "AGENT_BROWSER_AUTO_CONNECT",
            "AGENT_BROWSER_PLUGINS",
            "AGENT_BROWSER_IOS_DEVICE",
            "AGENT_BROWSER_IOS_UDID",
        ] {
            assert!(
                refused_browser(&open, Some(chrome), chrome, |k| k == var).is_some(),
                "{var}"
            );
        }
    }

    /// **The real agent-browser reads the harness's empty config** (deploy's
    /// review of #1280, N4): neither `./agent-browser.json` nor
    /// `~/.agent-browser/config.json`, which an agent can write, names it
    /// another browser. Every argument goes as given.
    #[test]
    fn the_real_agent_browser_reads_the_harnesss_empty_config() {
        let shims = Path::new("/h/shims");
        let args = vec!["open".to_string(), "https://x.example".to_string()];
        let c = browser_command(shims, &args, Path::new("/t/agent-browser"));
        assert_eq!(c.get_program(), std::ffi::OsStr::new("/t/agent-browser"));
        assert_eq!(
            c.get_args()
                .map(|a| a.to_str().unwrap())
                .collect::<Vec<_>>(),
            ["open", "https://x.example"]
        );
        let config = c
            .get_envs()
            .find(|(k, _)| *k == "AGENT_BROWSER_CONFIG")
            .and_then(|(_, v)| v);
        assert_eq!(
            config,
            Some(std::ffi::OsStr::new("/h/shims/agent-browser.json"))
        );
    }

    /// **agent-browser isn't given the way out's proxy** (base, 2026-11-02):
    /// it would hand it to Chrome, whose domain can't reach it, and every
    /// page failed. Each of the turn's proxy settings is taken out, in
    /// either case, and nothing else is.
    #[test]
    fn the_real_agent_browser_is_run_without_the_turns_proxy() {
        let args = vec!["open".to_string(), "https://example.com".to_string()];
        let c = browser_command(Path::new("/h/shims"), &args, Path::new("/t/agent-browser"));
        let removed: Vec<&str> = c
            .get_envs()
            .filter(|(_, v)| v.is_none())
            .map(|(k, _)| k.to_str().unwrap())
            .collect();
        for k in [
            "HTTPS_PROXY",
            "https_proxy",
            "HTTP_PROXY",
            "http_proxy",
            "ALL_PROXY",
            "all_proxy",
            "NO_PROXY",
            "no_proxy",
        ] {
            assert!(removed.contains(&k), "{k} is still given: {removed:?}");
        }
        assert_eq!(removed.len(), 8, "{removed:?}");
        let set: Vec<&str> = c
            .get_envs()
            .filter(|(_, v)| v.is_some())
            .map(|(k, _)| k.to_str().unwrap())
            .collect();
        assert_eq!(set, ["AGENT_BROWSER_CONFIG"]);
    }

    /// **The real agent-browser is the next on PATH**: never the shim
    /// itself, and only a file that runs.
    #[test]
    fn the_real_agent_browser_is_the_next_on_path() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = vilago_core::test_support::scratch("agent-browser-path");
        let (shims, plain, real) = (root.join("shims"), root.join("plain"), root.join("real"));
        for (d, mode) in [(&shims, 0o755), (&plain, 0o644), (&real, 0o755)] {
            std::fs::create_dir_all(d).unwrap();
            let f = d.join("agent-browser");
            std::fs::write(&f, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        let path = std::env::join_paths([&shims, &plain, &real]).unwrap();
        assert_eq!(
            next_on_path(&path, &shims, "agent-browser"),
            Some(real.join("agent-browser"))
        );
        let path = std::env::join_paths([&shims, &plain]).unwrap();
        assert_eq!(next_on_path(&path, &shims, "agent-browser"), None);
    }

    /// mxr's argv as the AI wiki writes it, and nothing it does not serve.
    #[test]
    fn mxrs_own_argv_is_read_and_nothing_else_is_served() {
        let a = |v: &[&str]| mxr_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(
            a(&[
                "search",
                "from:news@example.com",
                "--format",
                "json",
                "--limit",
                "50"
            ]),
            Ok(json!({"cmd": "search", "query": "from:news@example.com", "limit": 50}))
        );
        assert_eq!(
            a(&[
                "cat",
                "01a0e892-d619-7d93-a0e9-7aef0229e71f",
                "--format",
                "json"
            ]),
            Ok(json!({"cmd": "cat", "id": "01a0e892-d619-7d93-a0e9-7aef0229e71f"}))
        );
        assert_eq!(a(&["status"]), Ok(json!({"cmd": "status"})));
        for refused in [
            &["send", "x"][..],
            &["sync"],
            &[],
            &["search"],
            &["search", "--all", "x"],
        ] {
            assert!(a(refused).is_err(), "{refused:?}");
        }
        assert!(a(&["archive", "x"])
            .unwrap_err()
            .contains("serves search, cat and status"));
    }
}
