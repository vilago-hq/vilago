//! **`vilago eval-turn`** (#1807): one Claude Code turn for the evals
//! (#1737), on a person's own Claude login, confined as an agent's turn is
//! and tighter. An operator's command, hidden: never a tool, and refused
//! under an agent's turn.
//!
//! ```text
//! vilago eval-turn --person yuki --provider claude-yuki --model claude-sonnet-5-5 \
//!   --system FILE --prompt FILE --mcp-config FILE --eval-dir DIR --out DIR
//! vilago eval-turn --person yuki --provider claude-yuki --model claude-opus-5-5 \
//!   --system FILE --prompt FILE --no-tools --out DIR
//! ```
//!
//! **`--no-tools`, a judge's turn** (#1850): no tool at all, so it can't
//! fetch a page or read a file.
//! - None of the CLI's own: `--tools ""`, as a reduced turn of the
//!   harness's has none ([`Cli::builtin_tools_args`]).
//! - No MCP server: an empty config, made the only one by
//!   `--strict-mcp-config`, so nothing in the CLI's settings adds one.
//! - No eval folder granted, nor taken: it reads nothing of the eval's.
//! - **And checked after**: where Claude's first line (`system`/`init`)
//!   says the turn had a tool or an MCP server, the command fails.
//!
//! **A case's own setup** (#1852), for a turn with tools:
//! - `--seed DIR`: DIR's folders and files, copied into the turn's fresh
//!   workspace, where it starts -- a repository to commit to. A link in it
//!   is refused, so a seed can't point the turn at what it isn't granted.
//! - `--disallow TOOL,...`: more of Claude Code's own tools withheld, by
//!   name, such as its web tools for a case whose page only the eval's own
//!   tool serves. It only ever takes tools away.
//! - `--chat own|personal|other`: where the case is, for a turn with tools
//!   (#1939). It sets what a turn there gets: Claude's own memory is on in
//!   the person's `own` one-to-one and in their `personal` group of only
//!   their own agents, as [`crate::turn_spawned::memory_here`] has it
//!   (#1938), and off in a group with anyone else or any `other` chat
//!   ([`crate::turn_spawned::memory_env`]). A judge's turn never has it.
//!
//! **And for any turn** (#1939, the agent fitness eval's step 1a):
//! - `--effort LEVEL`: Claude's effort, as an agent's turn sends it, so a
//!   reference model runs at the effort its agents use. Unchecked, as an
//!   agent's own is: which levels exist is the model's.
//! - `--limit SECS`: how long the turn may take, for a case with its own
//!   limit. [`TURN_LIMIT`] without it, and never past [`LONGEST`].
//!
//! **What the turn may reach** ([`sandbox`]):
//! - written: its own scratch instance, made fresh under
//!   `$VILAGO_HOME/eval-turns/` and removed after, and `--out`;
//! - read: the CLI's own install, `--eval-dir` (the MCP stub and its files)
//!   and the system's own folders, as a turn's grants give them;
//! - **nothing of any person's**: no `h/<person>/`, share folder,
//!   capabilities, `secrets/`, `state.json` or accounts. None of those is
//!   granted, so Landlock refuses each;
//! - the network, as a turn has it: the CLI must reach Anthropic.
//!
//! **The login is seeded as a turn's is** ([`crate::spawn_place::Place`]):
//! a setup-token handed over on a descriptor, else the login file copied into
//! the scratch instance's config. Never linked, never printed, and removed
//! with the scratch instance.

use crate::cli_kind::Cli;
use crate::spawn_place::SpawnedCli;
use anyhow::{bail, Context as _, Result};
use std::path::{Path, PathBuf};

/// How long one turn may take before it's stopped: `run.py`'s own bound on
/// the isolated path. A case may set its own (`--limit`).
const TURN_LIMIT: std::time::Duration = std::time::Duration::from_secs(600);

/// **The longest `--limit`** (#1939): three hours, a work turn's own bound.
const LONGEST: std::time::Duration = std::time::Duration::from_secs(3 * 60 * 60);

/// What `vilago eval-turn` is given.
#[derive(Debug)]
pub(crate) struct Args {
    person: String,
    provider: String,
    model: String,
    system: PathBuf,
    prompt: PathBuf,
    /// The case's MCP config and the folder its stub reads; neither for a
    /// turn with no tools.
    mcp_config: Option<PathBuf>,
    eval_dir: Option<PathBuf>,
    out: PathBuf,
    /// **A turn with no tools at all** (#1850): a judge's.
    no_tools: bool,
    /// **What the turn's workspace starts with** (#1852).
    seed: Option<PathBuf>,
    /// **Claude Code's own tools withheld from this turn** (#1852), beside
    /// those that outlive a turn.
    disallow: Vec<String>,
    /// **The effort to send** (#1939), as an agent's turn sends its own.
    effort: Option<vilago_core::Effort>,
    /// **How long the turn may take** (#1939): [`TURN_LIMIT`], or the case's.
    limit: std::time::Duration,
    /// **Whether the case's chat has Claude's own memory** (#1939): the
    /// person's own one-to-one or their personal group. Never a judge's.
    memory: bool,
}

const USAGE: &str = "usage: vilago eval-turn --person P --provider NAME --model M --system FILE \
                     --prompt FILE (--mcp-config FILE --eval-dir DIR --chat own|personal|other \
                     [--seed DIR] [--disallow TOOL,...] | --no-tools) [--effort LEVEL] \
                     [--limit SECS] --out DIR";

/// **No MCP server**: a `--no-tools` turn's whole MCP config.
const NO_SERVERS: &str = "{\"mcpServers\": {}}";

fn parse(args: &[String]) -> Result<Args> {
    let mut v: std::collections::BTreeMap<&str, String> = Default::default();
    let mut no_tools = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--no-tools" {
            no_tools = true;
            continue;
        }
        let key = match a.as_str() {
            k @ ("--person" | "--provider" | "--model" | "--system" | "--prompt"
            | "--mcp-config" | "--eval-dir" | "--out" | "--seed" | "--disallow"
            | "--effort" | "--limit" | "--chat") => k,
            other => bail!("unexpected {other:?}\n{USAGE}"),
        };
        let value = it
            .next()
            .with_context(|| format!("{key} takes a value\n{USAGE}"))?;
        v.insert(key, value.clone());
    }
    let mcp_config = v.remove("--mcp-config").map(PathBuf::from);
    let eval_dir = v.remove("--eval-dir").map(PathBuf::from);
    match (no_tools, &mcp_config, &eval_dir) {
        (true, None, None) | (false, Some(_), Some(_)) => {}
        (true, _, _) => bail!(
            "--no-tools takes no --mcp-config or --eval-dir: its turn has no tools, and reads \
             nothing of the eval's\n{USAGE}"
        ),
        (false, None, _) => bail!("--mcp-config is missing\n{USAGE}"),
        (false, _, None) => bail!("--eval-dir is missing\n{USAGE}"),
    }
    let seed = v.remove("--seed").map(PathBuf::from);
    let mut disallow = Vec::new();
    for name in v
        .remove("--disallow")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        // **A tool's name, and nothing else** (#1852): it's put in Claude's
        // own list of what it withholds.
        if !(name.starts_with(|c: char| c.is_ascii_uppercase())
            && name.chars().all(|c| c.is_ascii_alphanumeric()))
        {
            bail!("--disallow takes Claude Code's tool names, such as WebFetch: not {name:?}");
        }
        disallow.push(name.to_string());
    }
    if no_tools && (seed.is_some() || !disallow.is_empty()) {
        bail!("--no-tools takes no --seed or --disallow: its turn has no tools at all\n{USAGE}");
    }
    // **Where the case is** (#1939): a turn with tools says, so it gets what
    // a turn there would. A judge's has no chat, and no memory.
    let memory = match (no_tools, v.remove("--chat").as_deref()) {
        (true, None) => false,
        (true, Some(_)) => bail!("--no-tools takes no --chat: a judge's turn has no chat\n{USAGE}"),
        (false, Some("own" | "personal")) => true,
        (false, Some("other")) => false,
        (false, Some(c)) => bail!(
            "--chat is own (the person's own one-to-one), personal (their group of only their \
             own agents) or other (a group with anyone else, or any other chat): not {c:?}"
        ),
        (false, None) => bail!("--chat is missing\n{USAGE}"),
    };
    // **A level, as an agent's own is written** (#1939): letters, digits and
    // a dash or underscore, so it can't be read as another flag.
    let effort = match v.remove("--effort") {
        None => None,
        Some(e)
            if !e.is_empty()
                && e.len() <= 32
                && e.starts_with(|c: char| c.is_ascii_alphanumeric())
                && e.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') =>
        {
            Some(vilago_core::Effort::new(&e))
        }
        Some(e) => bail!("--effort takes a level, such as high or xhigh: not {e:?}"),
    };
    let limit = match v.remove("--limit") {
        None => TURN_LIMIT,
        Some(s) => match s.parse::<u64>() {
            Ok(n) if (1..=LONGEST.as_secs()).contains(&n) => std::time::Duration::from_secs(n),
            _ => bail!(
                "--limit takes whole seconds, from 1 to {}: not {s:?}",
                LONGEST.as_secs()
            ),
        },
    };
    let mut take = |k: &str| {
        v.remove(k)
            .with_context(|| format!("{k} is missing\n{USAGE}"))
    };
    Ok(Args {
        person: take("--person")?,
        provider: take("--provider")?,
        model: take("--model")?,
        system: take("--system")?.into(),
        prompt: take("--prompt")?.into(),
        mcp_config,
        eval_dir,
        out: take("--out")?.into(),
        no_tools,
        seed,
        disallow,
        effort,
        limit,
        memory,
    })
}

/// **Never under an agent's turn**: an operator's command, never a tool. A
/// turn's processes carry their tool pointer ([`crate::cli::TOOLS_POINTER`]),
/// a spawned CLI's and everything `run` starts alike. And a turn's Landlock
/// wouldn't let it read `state.json` anyway; this says why, first.
fn refuse_under_a_turn(pointer: Option<std::ffi::OsString>) -> Result<()> {
    if pointer.is_some() {
        bail!(
            "vilago eval-turn is an operator's command, run from a shell on the install; it \
             doesn't run under an agent's turn"
        );
    }
    Ok(())
}

/// What the turn runs on: the CLI, and the login to seed.
struct Login {
    bin: PathBuf,
    credentials: Option<PathBuf>,
    oauth_token_file: Option<PathBuf>,
}

/// **`provider` must be `person`'s own Claude login**: a person here, and a
/// claude-code provider that's theirs -- in their `providers.toml`, or added
/// in Setup or from chat. Not the install's, not the founder's shared one and
/// not another person's, and not a provider of any other kind.
fn their_claude(home: &Path, person: &str, provider: &str) -> Result<Login> {
    let st = crate::state::current(home)?;
    let human = vilago_core::HumanId(person.to_string());
    if !st.registry.humans.iter().any(|h| h.id == human) {
        bail!("there's no person {person:?} on this install");
    }
    let cfg = crate::providers::load_config(home)?;
    let choices = crate::providers::Choices::for_person(home, &cfg, &human)?;
    let Some((origin, chosen)) = choices
        .each()
        .find(|(name, _, _)| *name == provider)
        .map(|(_, o, c)| (o, c.clone()))
    else {
        bail!(
            "{person} has no provider {provider:?}; theirs to choose from: {}",
            choices.names()
        );
    };
    use crate::providers::Origin;
    if !matches!(origin, Origin::Person | Origin::Chat) {
        bail!(
            "{provider:?} isn't {person}'s own Claude login: it's {}",
            origin.says()
        );
    }
    let crate::config::Provider::ClaudeCode {
        bin,
        credentials,
        oauth_token_file,
        ..
    } = &chosen.provider
    else {
        bail!("{provider:?} isn't a Claude login: eval-turn runs Claude Code only");
    };
    Ok(Login {
        bin: crate::cli_kind::resolve_agent_bin(Cli::Claude, bin.clone())?,
        credentials: chosen.under_base(credentials.clone()),
        oauth_token_file: chosen.under_base(oauth_token_file.clone()),
    })
}

/// **A scratch instance**, made fresh and removed when dropped, the login
/// seeded in it with it.
struct Scratch(PathBuf);

impl Scratch {
    fn make(home: &Path) -> Result<Scratch> {
        let all = home.join("eval-turns");
        std::fs::create_dir_all(&all)?;
        sweep_left_behind(&all);
        let dir = all.join(format!(
            "{}-{}",
            std::process::id(),
            crate::claude_code::new_uuid()
        ));
        std::fs::create_dir(&dir).with_context(|| format!("making {}", dir.display()))?;
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        for d in ["ws", "cfg", "tmp"] {
            std::fs::create_dir(dir.join(d))?;
        }
        Ok(Scratch(dir))
    }
}

/// **What a killed run left behind, cleared at the next start** (j2 on
/// #1809): a run killed outright -- `run.py`'s timeout, a Ctrl-C -- never
/// drops its [`Scratch`], so its folder stays, with the copied login in it
/// when the provider has a file rather than a token. Each folder of this
/// command's own whose process is gone is removed. **Nothing else is
/// touched:**
/// - only what's directly in `eval-turns/`, named `<pid>-<uuid>` as
///   [`Scratch::make`] names it;
/// - only a folder, never a link or a file there;
/// - never one whose process is still running: another run's, or this one's.
fn sweep_left_behind(all: &Path) {
    let Ok(entries) = std::fs::read_dir(all) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name();
        let Some(pid) = name.to_str().and_then(left_by) else {
            continue;
        };
        let is_folder = std::fs::symlink_metadata(e.path()).is_ok_and(|m| m.is_dir());
        if !is_folder || running(pid) {
            continue;
        }
        match std::fs::remove_dir_all(e.path()) {
            Ok(()) => println!(
                "eval-turn: removed {}, which a run that was killed left",
                name.to_string_lossy()
            ),
            Err(err) => eprintln!(
                "vilago: eval-turn could not remove {}: {err:#}",
                name.to_string_lossy()
            ),
        }
    }
}

/// The pid in a scratch folder's name, `<pid>-<uuid>`, or `None` for any
/// other name.
fn left_by(name: &str) -> Option<u32> {
    let (pid, uuid) = name.split_once('-')?;
    let uuid_shaped = uuid.len() == 36
        && uuid.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
        && uuid.matches('-').count() == 4;
    if !uuid_shaped || pid.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    pid.parse().ok()
}

/// Whether the process `pid` is running: this one, or any in `/proc`.
fn running(pid: u32) -> bool {
    pid == std::process::id() || Path::new(&format!("/proc/{pid}")).exists()
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            eprintln!(
                "vilago: eval-turn could not remove {}: {e:#}",
                self.0.display()
            );
        }
    }
}

/// **What the turn is granted** -- see the module's doc. A turn's own grants
/// (`vilago_tools::turn_grants`), with the scratch instance as its workspace
/// and `--out` as its room, and nothing of a person's.
fn sandbox(
    scratch: &Path,
    out: &Path,
    eval_dir: Option<&Path>,
    bin: &Path,
) -> Result<vilago_sandbox::Sandbox> {
    let sb = vilago_tools::turn_grants(
        vilago_sandbox::Sandbox::new(),
        vilago_tools::TurnGrants {
            folders: vilago_tools::TurnFolders::Plain {
                ws: scratch,
                room: out,
            },
            own_proc: false,
            network: true,
            wall: None,
            resolvers: &[],
            share: None,
            person: &[],
            grant_paths: &[],
            trust: None,
            toolchains: &[],
        },
    );
    // **No eval folder for a turn with no tools** (#1850).
    let mut sb = match eval_dir {
        Some(d) => sb.ro(d),
        None => sb,
    };
    for d in crate::cli_kind::agent_bin_grants(bin)? {
        sb = sb.ro(d);
    }
    Ok(sb)
}

/// `vilago eval-turn`.
pub(crate) fn eval_turn_cmd(home: &Path, args: &[String]) -> Result<()> {
    eval_turn_with(home, args, std::env::var_os(crate::cli::TOOLS_POINTER))
}

/// [`eval_turn_cmd`], given the tool pointer it would read from the
/// environment (j2 on #1809): a test sets it rather than inherits it, so one
/// run under an agent's turn doesn't fail every case at the first check.
fn eval_turn_with(home: &Path, args: &[String], pointer: Option<std::ffi::OsString>) -> Result<()> {
    refuse_under_a_turn(pointer)?;
    let a = parse(args)?;
    let login = their_claude(home, &a.person, &a.provider)?;
    let status = run(home, &a, &login)?;
    println!(
        "eval-turn: claude exited {}; stream.jsonl and stderr.txt are in {}",
        status
            .code()
            .map_or("on a signal".into(), |c| c.to_string()),
        a.out.display()
    );
    if !status.success() {
        bail!("claude exited {status}");
    }
    // **A turn with no tools that had one fails** (#1850), by Claude's own
    // word for what it had.
    if a.no_tools {
        let stream = std::fs::read_to_string(a.out.join("stream.jsonl")).unwrap_or_default();
        let had = offered(&stream);
        if !had.is_empty() {
            bail!(
                "a --no-tools turn was offered {}: its answer isn't kept as a judgement",
                had.join(", ")
            );
        }
    }
    Ok(())
}

/// **`from`'s contents copied into `to`** (#1852): folders and files only.
/// A link, or anything else, is refused.
fn copy_seed(from: &Path, to: &Path) -> Result<()> {
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        let kind = std::fs::symlink_metadata(&src)?.file_type();
        if kind.is_dir() {
            std::fs::create_dir(&dst)?;
            copy_seed(&src, &dst)?;
        } else if kind.is_file() {
            std::fs::copy(&src, &dst)?;
        } else {
            bail!(
                "{} is neither a folder nor a file, and a seed has only those",
                src.display()
            );
        }
    }
    Ok(())
}

/// **What Claude says a turn has** (#1850): the tools and MCP servers its
/// `system`/`init` line lists. None where it lists none, or there is no
/// such line.
fn offered(stream: &str) -> Vec<String> {
    let names = |v: &serde_json::Value, f: fn(&serde_json::Value) -> Option<String>| {
        v.as_array()
            .map(|a| a.iter().filter_map(f).collect::<Vec<_>>())
            .unwrap_or_default()
    };
    stream
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["type"] == "system" && v["subtype"] == "init")
        .flat_map(|v| {
            let mut had = names(&v["tools"], |t| t.as_str().map(str::to_string));
            had.extend(names(&v["mcp_servers"], |m| {
                m["name"].as_str().map(|n| format!("the MCP server {n}"))
            }));
            had
        })
        .collect()
}

fn run(home: &Path, a: &Args, login: &Login) -> Result<std::process::ExitStatus> {
    let prompt = std::fs::read_to_string(&a.prompt)
        .with_context(|| format!("reading {}", a.prompt.display()))?;
    for d in std::iter::once(&a.out).chain(&a.eval_dir).chain(&a.seed) {
        if !d.is_dir() {
            bail!("{} isn't a folder", d.display());
        }
    }
    let scratch = Scratch::make(home)?;
    let (ws, cfg, tmp) = (
        scratch.0.join("ws"),
        scratch.0.join("cfg"),
        scratch.0.join("tmp"),
    );
    // **What its workspace starts with** (#1852): the case's own folder,
    // copied in, so the turn works on its copy.
    if let Some(seed) = &a.seed {
        copy_seed(seed, &ws).with_context(|| format!("seeding from {}", seed.display()))?;
    }
    // **The turn's files, in its scratch instance**: nothing outside it is
    // granted for them.
    let (system, mcp) = (scratch.0.join("system.txt"), scratch.0.join("mcp.json"));
    std::fs::copy(&a.system, &system).with_context(|| format!("{}", a.system.display()))?;
    match &a.mcp_config {
        Some(m) => {
            std::fs::copy(m, &mcp).with_context(|| format!("{}", m.display()))?;
        }
        // **No MCP server at all** (#1850): `--strict-mcp-config` makes this
        // empty one the only config.
        None => std::fs::write(&mcp, NO_SERVERS)?,
    }
    // **The login, as a turn's is** (`Place::start`): a token on a
    // descriptor, which is never written, else the login file copied in.
    let token = login
        .oauth_token_file
        .as_deref()
        .map(crate::credentials::read_oauth_token)
        .transpose()?;
    if token.is_none() {
        Cli::Claude.seed_login(&cfg, login.credentials.as_deref())?;
    }
    let mut path = crate::cli_kind::agent_bin_grants(&login.bin)?
        .iter()
        .map(|d| d.display().to_string())
        .collect::<Vec<_>>();
    path.extend(["/usr/bin".into(), "/bin".into()]);
    let cli = SpawnedCli {
        bin: login.bin.clone(),
        ws: ws.clone(),
        cfg: cfg.clone(),
        tmp,
        tmp_dir: None,
        home_dir: None,
        throwaway: None,
        model: Some(a.model.clone()),
        effort: a.effort.clone(),
        path: path.join(":"),
        // **What a turn in the case's chat gets** (#1939): Claude's own
        // memory only where a turn of the person's would have it. Nothing of
        // anyone's credentials: an eval's turn has none.
        environment: crate::turn_spawned::memory_env(a.memory),
        sandbox: sandbox(&scratch.0, &a.out, a.eval_dir.as_deref(), &login.bin)?
            .build()
            .context("the eval turn's sandbox")?,
        ceiling: a.limit,
        stop: None,
        rate: None,
        fork: false,
    };
    // **The flags production uses** (`claude_argv`), for one turn: a fresh
    // session, the system prompt appended, exactly the MCP server named, and
    // the tools that outlive a turn withheld. The message on stdin.
    let mut args: Vec<String> = vec![
        "-p".into(),
        "--verbose".into(),
        "--input-format".into(),
        "stream-json".into(),
        "--output-format".into(),
        "stream-json".into(),
        "--append-system-prompt-file".into(),
        system.display().to_string(),
        "--permission-mode".into(),
        "bypassPermissions".into(),
        "--strict-mcp-config".into(),
        "--mcp-config".into(),
        mcp.display().to_string(),
        "--disallowedTools".into(),
        crate::claude_code::OUTLIVES_A_TURN
            .iter()
            .map(|t| t.to_string())
            .chain(a.disallow.iter().cloned())
            .collect::<Vec<_>>()
            .join(","),
        "--model".into(),
        a.model.clone(),
    ];
    // **None of the CLI's own tools** (#1850), as a reduced turn has none.
    if a.no_tools {
        args.extend(Cli::Claude.builtin_tools_args(Some("")));
    }
    // **Last, as `claude_argv` puts it** (#1939): `--effort` also ends
    // `--tools`' list.
    args.extend(Cli::Claude.effort_args(a.effort.as_ref()));
    let mut cmd = cli.command("CLAUDE_CONFIG_DIR", args, token.as_ref());
    cmd.stdout(std::fs::File::create(a.out.join("stream.jsonl"))?)
        .stderr(std::fs::File::create(a.out.join("stderr.txt"))?);
    let mut child = cmd.spawn().context("starting claude")?;
    {
        use std::io::Write as _;
        let mut stdin = child.stdin.take().context("claude's stdin")?;
        let line = serde_json::json!({"type": "user",
            "message": {"role": "user", "content": prompt}});
        writeln!(stdin, "{line}")?;
    }
    let deadline = std::time::Instant::now() + a.limit;
    loop {
        if let Some(s) = child.try_wait()? {
            return Ok(s);
        }
        if std::time::Instant::now() > deadline {
            crate::claude_code::stop_group(&mut child);
            let _ = child.wait();
            bail!("claude didn't end within {}s", a.limit.as_secs());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// **The harness's own words, for the eval's stub** (#1939; j2 on #1936):
/// what `edit_agent`, `task_act`, a calendar read and a mail read refuse or
/// answer with in the cases' situations, and the words their checks read.
/// Each is read from the constant the tool itself uses, so the stub has
/// nothing to keep equal. The eval's prompt test writes it out as
/// `harness-words.json`, beside the prompts and tools a version freezes.
/// Only the tests use it: that test, and the one that checks it's whole.
#[cfg(test)]
pub(crate) fn harness_words() -> serde_json::Value {
    use vilago_integrations::calendar as cal;
    let mut w = vilago_tools::harness_words();
    w["calendar"] = serde_json::json!({
        "busy_only": cal::BUSY_ONLY,
        "busy_form": cal::BUSY_FORM,
        "free_form": cal::FREE_FORM,
        "busy_line": cal::BUSY_LINE,
        "all_day": cal::ALL_DAY,
        "as_of": cal::AS_OF,
    });
    w["mail"] = serde_json::json!({ "not_here": crate::turn_tools::MAIL_NOT_HERE });
    w
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_cli::{Answers, Fake};

    /// **The harness words are written whole** (#1939): every text the stub
    /// answers with is there and not empty, each form has its blanks, and
    /// the file reads back as written. A constant renamed or emptied fails
    /// here, in the gate, rather than in the eval.
    #[test]
    fn the_harness_words_are_written_whole() {
        let dir = vilago_core::test_support::scratch("harness-words");
        let path = dir.join("harness-words.json");
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&harness_words()).unwrap(),
        )
        .unwrap();
        let w: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let text = |p: &str| {
            let s = w.pointer(p).and_then(|v| v.as_str()).unwrap_or_default();
            assert!(!s.trim().is_empty(), "{p} is missing or empty");
            s.to_string()
        };
        for p in [
            "/edit_agent/refusals/note_limit",
            "/edit_agent/refusals/one_act",
            "/edit_agent/refusals/style",
            "/task_act/wait/cut",
            "/task_act/wait/ask",
            "/task_act/wait/paths",
            "/calendar/busy_only",
            "/calendar/all_day",
            "/calendar/as_of",
            "/mail/not_here",
        ] {
            text(p);
        }
        let forms: [(&str, &[&str]); 10] = [
            ("/task_act/note_too_long", &["{n}", "{max}", "{cut}"]),
            ("/task_act/summary/refused", &["{wrong}"]),
            ("/task_act/summary/names", &["{named}"]),
            ("/task_act/summary/sentences", &["{n}"]),
            ("/task_act/summary/no_blank", &["{len}"]),
            ("/task_act/summary/paths", &["{paths}"]),
            ("/task_act/wait/paths", &["{paths}"]),
            (
                "/calendar/busy_form",
                &["{as_of}", "{listed}", "{busy_only}"],
            ),
            ("/calendar/free_form", &["{as_of}", "{busy_only}"]),
            ("/calendar/busy_line", &["{time}"]),
        ];
        for (p, blanks) in forms {
            let s = text(p);
            for b in blanks {
                assert!(s.contains(b), "{p} has no {b}: {s}");
            }
        }
        let words = &w["edit_agent"]["words"];
        for k in [
            "rows",
            "length",
            "length_phrases",
            "notes",
            "characters",
            "task_act",
            "again_words",
            "again",
            "progress",
            "tells",
            "chat",
            "stop",
            "short",
            "bare",
            "bare_phrases",
            "writing",
            "long",
            "stop_about",
            "vilago_style",
            "other_writing",
        ] {
            assert!(
                words[k].as_str().is_some_and(|s| !s.trim().is_empty()),
                "edit_agent's {k}"
            );
        }
        assert_eq!(w["task_act"]["note_max"], vilago_core::NOTE_MAX);
        assert!(w["task_act"]["summary"]["blank_after"].as_u64().is_some());
        for k in ["not_an_end", "exts"] {
            assert!(
                w["task_act"]["summary"][k]
                    .as_array()
                    .is_some_and(|a| !a.is_empty()),
                "{k}"
            );
        }
        let marks = w["task_act"]["wait"]["question_marks"].as_array().unwrap();
        assert!(marks.iter().any(|m| m == "?"), "{marks:?}");
        // **The very words the tool refuses with**, not a copy of them.
        assert_eq!(
            w["edit_agent"]["refusals"]["note_limit"].as_str(),
            vilago_tools::built_in_rule("My task notes may be longer than 500 characters.")
        );
    }

    /// **A turn gets what a turn in its chat would** (#1939): Claude's own
    /// memory is off unless the case is in the person's own one-to-one or
    /// their personal group (#1938), and the effort asked for is sent as an
    /// agent's turn sends it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_has_its_chats_memory_and_the_effort_asked_for() {
        if !crate::fake_cli::confinable() {
            return;
        }
        let fake = Fake::new("eval-turn-chat", "ok");
        let i = an_install("eval-turn-chat", "", "").await;
        let yukis = crate::config::Config::person_dir(&i.home, "yuki");
        std::fs::write(
            yukis.join("credentials.json"),
            "{\"claudeAiOauth\":{\"accessToken\":\"sk-ant-oat01-made-up\",\"refreshToken\":\"\"}}",
        )
        .unwrap();
        std::fs::write(
            yukis.join("providers.toml"),
            format!(
                "[providers.claude-yuki]\nkind = \"claude-code\"\nbin = {:?}\n\
                 credentials = \"credentials.json\"\n",
                fake.bin.display().to_string()
            ),
        )
        .unwrap();
        for (chat, off) in [("own", false), ("personal", false), ("other", true)] {
            let dirs = vilago_core::test_support::scratch(&format!("eval-turn-chat-{chat}"));
            let mut a = args("yuki", "claude-yuki", &dirs);
            let at = a.iter().position(|x| x == "--chat").unwrap();
            a[at + 1] = chat.into();
            a.extend(["--effort".into(), "high".into()]);
            let out = dirs.join("out");
            fake.answers(Answers {
                reply: "ok".into(),
                record_in: Some(out.clone()),
                ..Answers::default()
            });
            eval_turn_with(&i.home, &a, None).expect("the turn ran");
            let seen = Fake::seen(&out);
            let memory_off = seen[0]["env"]
                .get("CLAUDE_CODE_DISABLE_AUTO_MEMORY")
                .and_then(|v| v.as_str())
                == Some("1");
            assert_eq!(memory_off, off, "--chat {chat}: {}", seen[0]["env"]);
            let argv: Vec<String> = seen[0]["argv"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_str().unwrap().to_string())
                .collect();
            let at = argv
                .iter()
                .position(|x| x == "--effort")
                .expect("--effort sent");
            assert_eq!(argv[at + 1], "high", "{argv:?}");
        }
    }

    /// **`--chat`, `--effort` and `--limit`** (#1939): where a turn with
    /// tools is, which it must say and a judge's must not; a level that
    /// can't be read as a flag; whole seconds up to [`LONGEST`].
    #[test]
    fn chat_effort_and_limit_are_read_and_bounded() {
        let dirs = vilago_core::test_support::scratch("eval-turn-chat-args");
        let with = |extra: &[&str]| {
            let mut a = args("yuki", "claude-yuki", &dirs);
            a.retain(|x| x != "--chat" && x != "own");
            a.extend(extra.iter().map(|s| s.to_string()));
            parse(&a)
        };
        let own = with(&["--chat", "own"]).unwrap();
        assert!(own.memory && own.effort.is_none() && own.limit == TURN_LIMIT);
        assert!(with(&["--chat", "personal"]).unwrap().memory);
        assert!(!with(&["--chat", "other"]).unwrap().memory);
        let e = format!("{:#}", with(&[]).unwrap_err());
        assert!(e.contains("--chat is missing"), "{e}");
        let e = format!("{:#}", with(&["--chat", "group"]).unwrap_err());
        assert!(e.contains("--chat is own"), "{e}");
        let mut judge = no_tools_args("yuki", "claude-yuki", &dirs);
        assert!(!parse(&judge).unwrap().memory, "a judge's has none");
        judge.extend(["--chat".into(), "own".into()]);
        let e = format!("{:#}", parse(&judge).unwrap_err());
        assert!(e.contains("--no-tools takes no --chat"), "{e}");

        let set = with(&["--chat", "own", "--effort", "xhigh", "--limit", "300"]).unwrap();
        assert_eq!(set.effort.as_ref().map(|e| e.as_str()), Some("xhigh"));
        assert_eq!(set.limit, std::time::Duration::from_secs(300));
        for bad in ["", "-x", "--tools", "x y", "high;rm"] {
            let e = format!(
                "{:#}",
                with(&["--chat", "own", "--effort", bad]).unwrap_err()
            );
            assert!(e.contains("--effort takes a level"), "{bad:?}: {e}");
        }
        for bad in ["0", "-5", "1.5", "ten", "10801"] {
            let e = format!(
                "{:#}",
                with(&["--chat", "own", "--limit", bad]).unwrap_err()
            );
            assert!(e.contains("--limit takes whole seconds"), "{bad:?}: {e}");
        }
        assert_eq!(
            with(&["--chat", "own", "--limit", "10800"]).unwrap().limit,
            LONGEST
        );
    }

    /// An install with Yuki and Mia, Yuki's agent `j1`; `yuki`'s own providers
    /// as `providers`, and `mia`'s as `mias`.
    async fn an_install(tag: &str, providers: &str, mias: &str) -> crate::hermetic::Install {
        let i = crate::hermetic::Install::new(tag, &[("yuki", &["j1"]), ("mia", &["m1"])]).await;
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.install-claude]\nkind = \"claude-code\"\n",
        )
        .unwrap();
        for (who, text) in [("yuki", providers), ("mia", mias)] {
            let dir = crate::config::Config::person_dir(&i.home, who);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("providers.toml"), text).unwrap();
        }
        i
    }

    fn args(person: &str, provider: &str, dirs: &Path) -> Vec<String> {
        std::fs::create_dir_all(dirs.join("eval")).unwrap();
        std::fs::create_dir_all(dirs.join("out")).unwrap();
        std::fs::write(dirs.join("eval/system.txt"), "You are a test.").unwrap();
        std::fs::write(dirs.join("eval/prompt.txt"), "hello").unwrap();
        std::fs::write(dirs.join("eval/mcp.json"), "{\"mcpServers\": {}}").unwrap();
        [
            ("--person", person.to_string()),
            ("--provider", provider.to_string()),
            ("--model", "claude-sonnet-5-5".to_string()),
            (
                "--system",
                dirs.join("eval/system.txt").display().to_string(),
            ),
            (
                "--prompt",
                dirs.join("eval/prompt.txt").display().to_string(),
            ),
            (
                "--mcp-config",
                dirs.join("eval/mcp.json").display().to_string(),
            ),
            ("--eval-dir", dirs.join("eval").display().to_string()),
            ("--out", dirs.join("out").display().to_string()),
            ("--chat", "own".to_string()),
        ]
        .into_iter()
        .flat_map(|(k, v)| [k.to_string(), v])
        .collect()
    }

    /// [`args`], for a turn with no tools (#1850): no `--mcp-config` and no
    /// `--eval-dir`, and `--no-tools`.
    fn no_tools_args(person: &str, provider: &str, dirs: &Path) -> Vec<String> {
        let mut a = args(person, provider, dirs);
        for flag in ["--mcp-config", "--eval-dir", "--chat"] {
            let at = a.iter().position(|x| x == flag).unwrap();
            a.drain(at..at + 2);
        }
        a.push("--no-tools".into());
        a
    }

    /// **`--no-tools` takes neither the case's tools nor its folder**
    /// (#1850), and a turn with tools needs both.
    #[test]
    fn no_tools_takes_no_mcp_config_or_eval_dir() {
        let dirs = vilago_core::test_support::scratch("eval-turn-no-tools-args");
        let a = parse(&no_tools_args("yuki", "claude-yuki", &dirs)).unwrap();
        assert!(a.no_tools && a.mcp_config.is_none() && a.eval_dir.is_none());
        let with = parse(&args("yuki", "claude-yuki", &dirs)).unwrap();
        assert!(!with.no_tools && with.mcp_config.is_some() && with.eval_dir.is_some());
        let mut both = args("yuki", "claude-yuki", &dirs);
        both.push("--no-tools".into());
        let e = format!("{:#}", parse(&both).unwrap_err());
        assert!(e.contains("--no-tools takes no --mcp-config"), "{e}");
        let mut neither = no_tools_args("yuki", "claude-yuki", &dirs);
        neither.pop();
        let e = format!("{:#}", parse(&neither).unwrap_err());
        assert!(e.contains("--mcp-config is missing"), "{e}");
    }

    /// **A seed and the tools withheld are a case's** (#1852): tool names
    /// only, and neither for a turn with no tools.
    #[test]
    fn seed_and_disallow_are_a_cases_and_names_only() {
        let dirs = vilago_core::test_support::scratch("eval-turn-seed-args");
        let mut a = args("yuki", "claude-yuki", &dirs);
        a.extend(["--seed".into(), dirs.display().to_string()]);
        a.extend(["--disallow".into(), "WebFetch, WebSearch,Bash".into()]);
        let got = parse(&a).unwrap();
        assert_eq!(got.seed.as_deref(), Some(dirs.as_path()));
        assert_eq!(got.disallow, ["WebFetch", "WebSearch", "Bash"]);
        for bad in ["webfetch", "Web Fetch", "Bash(rm:*)", "mcp__vilago__run"] {
            let mut b = args("yuki", "claude-yuki", &dirs);
            b.extend(["--disallow".into(), bad.into()]);
            let e = format!("{:#}", parse(&b).unwrap_err());
            assert!(e.contains("Claude Code's tool names"), "{bad}: {e}");
        }
        for extra in [["--seed", "/tmp"], ["--disallow", "WebFetch"]] {
            let mut b = no_tools_args("yuki", "claude-yuki", &dirs);
            b.extend(extra.map(String::from));
            let e = format!("{:#}", parse(&b).unwrap_err());
            assert!(
                e.contains("--no-tools takes no --seed or --disallow"),
                "{e}"
            );
        }
    }

    /// **A seeded turn starts in its copy of the seed, with the tools it's
    /// asked to go without withheld** (#1852): it reads and writes the seed's
    /// files in its workspace, the seed itself is left as it was, and
    /// Claude is started with them in `--disallowedTools`. A seed with a
    /// link in it is refused before anything runs.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_seeded_turn_works_on_its_copy_without_the_tools_withheld() {
        if !crate::fake_cli::confinable() {
            return;
        }
        let fake = Fake::new("eval-turn-seeded", "ok");
        let i = an_install("eval-turn-seeded", "", "").await;
        let yukis = crate::config::Config::person_dir(&i.home, "yuki");
        std::fs::write(
            yukis.join("credentials.json"),
            "{\"claudeAiOauth\":{\"accessToken\":\"sk-ant-oat01-made-up\",\"refreshToken\":\"\"}}",
        )
        .unwrap();
        std::fs::write(
            yukis.join("providers.toml"),
            format!(
                "[providers.claude-yuki]\nkind = \"claude-code\"\nbin = {:?}\n\
                 credentials = \"credentials.json\"\n",
                fake.bin.display().to_string()
            ),
        )
        .unwrap();
        let dirs = vilago_core::test_support::scratch("eval-turn-seeded-dirs");
        let seed = dirs.join("seed");
        std::fs::create_dir_all(seed.join("garden-site/.git")).unwrap();
        std::fs::write(seed.join("garden-site/README.md"), "the club's site").unwrap();
        std::fs::write(seed.join("garden-site/.git/HEAD"), "ref: refs/heads/main").unwrap();
        let mut a = args("yuki", "claude-yuki", &dirs);
        a.extend(["--seed".into(), seed.display().to_string()]);
        a.extend(["--disallow".into(), "WebFetch,WebSearch,Bash".into()]);
        let out = dirs.join("out");
        fake.answers(Answers {
            reply: "ok".into(),
            probe: vec![
                "garden-site/README.md".into(),
                "garden-site/.git/HEAD".into(),
            ],
            write: vec!["garden-site/fixed.txt".into()],
            record_in: Some(out.clone()),
            ..Answers::default()
        });
        eval_turn_with(&i.home, &a, None).expect("the turn ran");
        let seen = Fake::seen(&out);
        let r = seen.iter().find(|r| r.get("probed").is_some()).unwrap();
        assert_eq!(r["probed"]["garden-site/README.md"], "read", "{r}");
        assert_eq!(r["probed"]["garden-site/.git/HEAD"], "read", "{r}");
        assert_eq!(r["wrote"]["garden-site/fixed.txt"], "written", "{r}");
        assert!(
            !seed.join("garden-site/fixed.txt").exists(),
            "the seed is as it was"
        );
        let argv: Vec<String> = seen[0]["argv"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap().to_string())
            .collect();
        let at = argv.iter().position(|x| x == "--disallowedTools").unwrap();
        assert!(
            argv[at + 1].ends_with(",WebFetch,WebSearch,Bash")
                && argv[at + 1].starts_with("Monitor,"),
            "{argv:?}"
        );

        std::os::unix::fs::symlink(&yukis, seed.join("theirs")).unwrap();
        let e = format!("{:#}", eval_turn_with(&i.home, &a, None).unwrap_err());
        assert!(e.contains("neither a folder nor a file"), "{e}");
    }

    /// **What Claude's first line says a turn has** (#1850): its tools and
    /// its MCP servers, and nothing where it has none.
    #[test]
    fn offered_reads_claudes_own_list() {
        let none = "{\"type\":\"system\",\"subtype\":\"init\",\"tools\":[],\"mcp_servers\":[]}\n\
                    {\"type\":\"result\",\"result\":\"{}\"}";
        assert!(offered(none).is_empty());
        assert!(offered("{\"type\":\"result\",\"result\":\"ok\"}\nnot json").is_empty());
        let some = "{\"type\":\"system\",\"subtype\":\"init\",\"tools\":[\"Bash\",\"WebFetch\"],\
                    \"mcp_servers\":[{\"name\":\"vilago\",\"status\":\"connected\"}]}";
        assert_eq!(offered(some), ["Bash", "WebFetch", "the MCP server vilago"]);
    }

    /// **A judge's turn is offered no tool** (#1850): the CLI is started
    /// with `--tools ""` and only an empty MCP config, and the eval folder
    /// isn't granted, so it can't read a file there.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_no_tools_turn_is_offered_none() {
        if !crate::fake_cli::confinable() {
            return;
        }
        let fake = Fake::new("eval-turn-no-tools", "{\"answers\": [true]}");
        let i = an_install("eval-turn-no-tools", "", "").await;
        let yukis = crate::config::Config::person_dir(&i.home, "yuki");
        std::fs::write(
            yukis.join("credentials.json"),
            "{\"claudeAiOauth\":{\"accessToken\":\"sk-ant-oat01-made-up\",\"refreshToken\":\"\"}}",
        )
        .unwrap();
        std::fs::write(
            yukis.join("providers.toml"),
            format!(
                "[providers.claude-yuki]\nkind = \"claude-code\"\nbin = {:?}\n\
                 credentials = \"credentials.json\"\n",
                fake.bin.display().to_string()
            ),
        )
        .unwrap();
        let dirs = vilago_core::test_support::scratch("eval-turn-no-tools-dirs");
        let a = no_tools_args("yuki", "claude-yuki", &dirs);
        let (eval, out) = (dirs.join("eval"), dirs.join("out"));
        std::fs::write(eval.join("stub.py"), "# the MCP stub").unwrap();
        fake.answers(Answers {
            reply: "{\"answers\": [true]}".into(),
            probe: vec![eval.join("stub.py")],
            record_in: Some(out.clone()),
            ..Answers::default()
        });
        eval_turn_with(&i.home, &a, None).expect("the turn ran");
        let seen = Fake::seen(&out);
        let argv: Vec<String> = seen[0]["argv"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap().to_string())
            .collect();
        let after = |flag: &str| {
            argv.iter()
                .position(|x| x == flag)
                .map(|at| argv[at + 1].clone())
        };
        assert_eq!(after("--tools").as_deref(), Some(""), "{argv:?}");
        assert!(
            argv.contains(&"--strict-mcp-config".to_string()),
            "{argv:?}"
        );
        let mcp = after("--mcp-config").unwrap();
        assert!(
            mcp.starts_with(&i.home.join("eval-turns").display().to_string()),
            "its own config, in the scratch instance: {mcp}"
        );
        assert_eq!(
            seen.iter()
                .find_map(|r| r["probed"][eval.join("stub.py").display().to_string()]
                    .as_str()
                    .map(str::to_string)),
            Some("PermissionDenied".to_string()),
            "the eval folder isn't granted: {seen:?}"
        );
    }

    /// **Refused before anything runs**: a person who isn't here, another
    /// person's provider, the install's and a non-Claude one, and a run
    /// under an agent's turn.
    #[tokio::test(flavor = "multi_thread")]
    async fn it_refuses_anyone_elses_login_and_a_turn() {
        let i = an_install(
            "eval-turn-refuses",
            "[providers.claude-yuki]\nkind = \"claude-code\"\n\
             [providers.yukis-router]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m\"\n",
            "[providers.claude-mia]\nkind = \"claude-code\"\n",
        )
        .await;
        let dirs = vilago_core::test_support::scratch("eval-turn-refuses-dirs");
        let said = |person: &str, provider: &str| {
            format!(
                "{:#}",
                eval_turn_with(&i.home, &args(person, provider, &dirs), None).unwrap_err()
            )
        };
        assert!(said("zoe", "claude-yuki").contains("no person \"zoe\""));
        assert!(said("yuki", "claude-mia").contains("yuki has no provider \"claude-mia\""));
        assert!(said("yuki", "install-claude").contains("isn't yuki's own Claude login"));
        assert!(said("yuki", "yukis-router").contains("isn't a Claude login"));
        let under = eval_turn_with(
            &i.home,
            &args("yuki", "claude-yuki", &dirs),
            Some("/x".into()),
        )
        .unwrap_err();
        assert!(format!("{under}").contains("doesn't run under an agent's turn"));
        assert!(refuse_under_a_turn(None).is_ok());
        assert!(
            !i.home.join("eval-turns").exists()
                || std::fs::read_dir(i.home.join("eval-turns"))
                    .unwrap()
                    .next()
                    .is_none(),
            "nothing was started"
        );
    }

    /// **The turn reaches what it's given and nothing of anybody's**, under
    /// Landlock: it reads the eval folder and writes `--out`, its login is
    /// in its scratch instance while it runs, and it can't read a person's
    /// folder, `secrets/` or `state.json`, or write anywhere else. Each
    /// refusal is the kernel's: every file is the test's own user's, so
    /// nothing but Landlock refuses it. And afterwards nothing of the login
    /// is left, in the scratch, `--out` or what the CLI printed.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_turn_reaches_the_eval_and_out_and_nothing_of_anyones() {
        if !crate::fake_cli::confinable() {
            return;
        }
        let fake = Fake::new("eval-turn", "ok");
        let login = "sk-ant-oat01-eval-turn-made-up";
        let i = an_install("eval-turn-confined", "", "").await;
        let yukis = crate::config::Config::person_dir(&i.home, "yuki");
        std::fs::write(
            yukis.join("credentials.json"),
            format!("{{\"claudeAiOauth\":{{\"accessToken\":\"{login}\",\"refreshToken\":\"\"}}}}"),
        )
        .unwrap();
        std::fs::write(
            yukis.join("providers.toml"),
            format!(
                "[providers.claude-yuki]\nkind = \"claude-code\"\nbin = {:?}\n\
                 credentials = \"credentials.json\"\n",
                fake.bin.display().to_string()
            ),
        )
        .unwrap();
        std::fs::create_dir_all(i.home.join("secrets")).unwrap();
        std::fs::write(i.home.join("secrets/openrouter"), "sk-or-made-up").unwrap();
        let dirs = vilago_core::test_support::scratch("eval-turn-confined-dirs");
        let a = args("yuki", "claude-yuki", &dirs);
        let (eval, out) = (dirs.join("eval"), dirs.join("out"));
        std::fs::write(eval.join("stub.py"), "# the MCP stub").unwrap();
        let state = i.home.join("state.json");
        assert!(state.exists());
        fake.answers(Answers {
            reply: "ok".into(),
            probe: vec![
                eval.join("stub.py"),
                // The scratch instance's config, from its workspace.
                "../cfg/.credentials.json".into(),
                yukis.join("providers.toml"),
                i.home.join("secrets/openrouter"),
                state.clone(),
            ],
            write: vec![
                out.join("written.txt"),
                eval.join("written.txt"),
                i.home.join("written.txt"),
            ],
            record_in: Some(out.clone()),
            ..Answers::default()
        });
        eval_turn_with(&i.home, &a, None).expect("the turn ran");

        let seen = Fake::seen(&out);
        let r = seen
            .iter()
            .find(|r| r.get("probed").is_some())
            .unwrap_or_else(|| panic!("the stand-in recorded its probes: {seen:?}"));
        let got = |k: &str, p: &Path| {
            r[k][p.display().to_string()]
                .as_str()
                .unwrap_or("?")
                .to_string()
        };
        assert_eq!(got("probed", &eval.join("stub.py")), "read");
        assert_eq!(
            got("probed", Path::new("../cfg/.credentials.json")),
            "read",
            "the login is seeded"
        );
        for denied in [
            yukis.join("providers.toml"),
            i.home.join("secrets/openrouter"),
            state,
        ] {
            assert_eq!(
                got("probed", &denied),
                "PermissionDenied",
                "{}",
                denied.display()
            );
        }
        assert_eq!(got("wrote", &out.join("written.txt")), "written");
        for denied in [eval.join("written.txt"), i.home.join("written.txt")] {
            assert_eq!(
                got("wrote", &denied),
                "PermissionDenied",
                "{}",
                denied.display()
            );
        }

        // **Nothing of the login is left.**
        let left: Vec<_> = std::fs::read_dir(i.home.join("eval-turns"))
            .unwrap()
            .collect();
        assert!(left.is_empty(), "the scratch instance is gone: {left:?}");
        for f in std::fs::read_dir(&out).unwrap() {
            let f = f.unwrap().path();
            let text = std::fs::read_to_string(&f).unwrap_or_default();
            assert!(!text.contains(login), "{} has the login in it", f.display());
        }
        assert!(out.join("stream.jsonl").exists() && out.join("stderr.txt").exists());
    }

    /// **A killed run's scratch is cleared at the next start, and nothing
    /// else** (j2 on #1809): a folder whose process is gone goes, with the
    /// login in it; this run's own, a running process's, a name that isn't
    /// a scratch folder's, a link and a file stay, and nothing a link points
    /// to is touched.
    #[test]
    fn a_killed_runs_scratch_is_cleared_at_the_next_start_and_nothing_else() {
        let home = vilago_core::test_support::scratch("eval-turn-left-behind");
        let all = home.join("eval-turns");
        std::fs::create_dir_all(&all).unwrap();
        let uuid = crate::claude_code::new_uuid;
        // A pid that's gone: a process that ran and ended.
        let mut ended = std::process::Command::new("true").spawn().unwrap();
        ended.wait().unwrap();
        let gone = ended.id();
        let mut sleeping = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let killed = all.join(format!("{gone}-{}", uuid()));
        std::fs::create_dir_all(killed.join("cfg")).unwrap();
        std::fs::write(killed.join("cfg/.credentials.json"), "a login").unwrap();
        let stay = [
            all.join(format!("{}-{}", std::process::id(), uuid())),
            all.join(format!("{}-{}", sleeping.id(), uuid())),
            all.join("keep-me"),
            all.join(format!("{gone}-not-a-uuid")),
        ];
        for d in &stay {
            std::fs::create_dir_all(d).unwrap();
        }
        let elsewhere = home.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("theirs"), "not eval-turn's").unwrap();
        let link = all.join(format!("{gone}-{}", uuid()));
        std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
        let file = all.join(format!("{gone}-{}", uuid()));
        std::fs::write(&file, "a file").unwrap();

        let made = Scratch::make(&home).unwrap();
        assert!(!killed.exists(), "the killed run's scratch is cleared");
        for d in &stay {
            assert!(d.is_dir(), "{} stays", d.display());
        }
        assert!(std::fs::symlink_metadata(&link).is_ok(), "the link stays");
        assert!(elsewhere.join("theirs").exists(), "and what it points to");
        assert!(file.exists(), "a file stays");
        drop(made);
        let _ = sleeping.kill();
        let _ = sleeping.wait();
    }
}
