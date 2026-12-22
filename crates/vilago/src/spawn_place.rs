//! **Starting a spawned CLI** (#1582, #1575 step 1c): where a spawned turn
//! runs (`Place`) and how it starts -- its config folder, its sandbox
//! (`CliGrants`, `cli_sandbox`), its tool socket and pointer folders, its
//! agent-browser daemon -- and the process it runs (`SpawnedCli`). Moved
//! from `turn_spawned.rs` as it was; `turn_spawned` re-exports what its
//! callers import from it, so they are unchanged.

use crate::claude_code::short_nonce;
use crate::claude_code::ClaudeCode;
#[cfg(test)]
use crate::cli_kind::find_agent_bin;
use crate::cli_kind::{agent_bin_grants, resolve_agent_bin, Cli};
use crate::codex::Codex;
use crate::config;
use crate::credentials::hand_token_on_fd;
use crate::credentials::read_oauth_token;
#[cfg(test)]
use crate::prompt::cli_env;
#[cfg(test)]
use crate::prompt::command_env;
use crate::ring::set_runtime_identity;
use crate::state::instance_dir;
use crate::turn::toolchains_from;
use crate::turn_spawned::{
    browser_session, config_dir, envoy_places, person_capability_dirs, read_in_agent_dir,
    share_for, spawned_env, spawned_path, write_in_agent_dir,
};
#[cfg(test)]
use crate::turn_spawned::{credential_requester, room_so_far, workspace_for, write_in};
use crate::turn_tools::{browsers_of, routed_shims, serve_tools, served_tools, EndShims};
use crate::turn_types::Phase;
use crate::turn_types::Who;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::ConvId;
use vilago_core::InstanceKey;
use vilago_mcp::Server as McpServer;
use vilago_mcp::Session as McpSession;
use vilago_sandbox::Sandbox;
use vilago_tools::Requester;
use vilago_tools::{TurnFolders, TurnGrants};

/// **A ring note's turn's own config folder** (#1023, deploy's review of
/// #1111). MEASURED on home with the real CLIs and a stand-in server:
/// Claude 2.1.292, with the harness's flags, sends its auto-memory index
/// (`projects/<cwd>/memory/MEMORY.md`) on every turn, and Codex 0.155.1 its
/// `skills/`. So what a reduced turn wrote in the agent's config folder would
/// reach later full-grant turns. It runs in a copy holding only the login and
/// identity, beside the real one (so the skills plugin, a sibling, is the
/// same). **Nothing comes back from it** (#1966): a person's ChatGPT login is
/// a stand-in in every turn, renewed by the harness, so what Codex writes
/// there is never taken as the login again. On drop the copy goes.
pub(crate) struct ThrowawayCfg {
    pub(crate) dir: PathBuf,
}

/// What a throwaway config starts with: the login and identity, nothing else.
const CARRIED_IN: [&str; 3] = [".credentials.json", "auth.json", ".claude.json"];

impl ThrowawayCfg {
    /// A copy of `real`: its login, which is a stand-in for a person's
    /// ChatGPT login (#1966), and its identity.
    pub(crate) fn make(real: &Path) -> Result<Self> {
        let dir = real.with_file_name(format!(
            "config-reduced-{}",
            crate::claude_code::short_nonce()
        ));
        std::fs::create_dir(&dir).with_context(|| format!("create {}", dir.display()))?;
        let me = Self { dir };
        for name in CARRIED_IN {
            // As far as the harness itself reads one (the review's M3).
            let cap = if name == ".claude.json" {
                crate::ring::IDENTITY_MAX
            } else {
                1 << 20
            };
            if let Some(text) = read_in_agent_dir(real, name, cap) {
                // **Claude's identity, and nothing else it keeps there**
                // (deploy's review of #1114, note 3): its projects, its MCP
                // servers and its history stay behind.
                let text = if name == ".claude.json" {
                    let doc: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
                    let mut only = serde_json::Map::new();
                    if let Some(a) = doc.get("oauthAccount") {
                        only.insert("oauthAccount".into(), a.clone());
                    }
                    serde_json::Value::Object(only).to_string()
                } else {
                    text
                };
                write_in_agent_dir(&me.dir, name, text.as_bytes())?;
            }
        }
        Ok(me)
    }

    /// **Left by a turn that never finished**, older than any turn runs.
    fn sweep(instance: &Path) {
        let Ok(all) = std::fs::read_dir(instance) else {
            return;
        };
        for e in all.flatten() {
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > std::time::Duration::from_secs(6 * 3600));
            if old
                && e.file_name()
                    .to_string_lossy()
                    .starts_with("config-reduced-")
            {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
}

impl Drop for ThrowawayCfg {
    /// **The copy goes off the async worker** (deploy's review of #1114,
    /// note 2): the removal, which may be large, waits for a blocking
    /// thread. Nothing in it comes back: no Claude login ever refreshes
    /// there (#269), and a ChatGPT login is a stand-in (#1966).
    fn drop(&mut self) {
        let dir = std::mem::take(&mut self.dir);
        let remove = move || {
            if let Err(e) = std::fs::remove_dir_all(&dir) {
                eprintln!("vilago: {} was not removed: {e:#}", dir.display());
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(h) => {
                h.spawn_blocking(remove);
            }
            Err(_) => remove(),
        }
    }
}

/// **What both spawned CLIs are run with** (#354): the binary, the agent's
/// workspace, config and scratch directories, the model and effort, the PATH
/// and environment its commands get, and the sandbox it runs in. [`ClaudeCode`]
/// and [`Codex`] each hold one, and differ only in their own flags.
pub(crate) struct SpawnedCli {
    pub(crate) bin: PathBuf,
    pub(crate) ws: PathBuf,
    /// The CLI's own config directory: `CLAUDE_CONFIG_DIR` or `CODEX_HOME`.
    pub(crate) cfg: PathBuf,
    pub(crate) tmp: PathBuf,
    /// **Its `.tmp`, held open as the turn made it** (deploy's review of
    /// #1220): what the harness writes, reads and removes there goes through
    /// this, so a ring note's `ring` flipped to a link meanwhile reaches
    /// nothing. `None` for a CLI built by a test: opened by path when used.
    pub(crate) tmp_dir: Option<std::sync::Arc<vilago_core::atomic::Dir>>,
    /// **HOME, when it is not the workspace**: a ring note's own folder
    /// (#1023), the one place its turn writes.
    pub(crate) home_dir: Option<PathBuf>,
    /// **A ring note's turn's throwaway config** (#1023), held for as long as
    /// the CLI may run, and dropped -- the login copied back -- with it.
    pub(crate) throwaway: Option<std::sync::Arc<ThrowawayCfg>>,
    pub(crate) model: Option<String>,
    /// Passed on as the CLI's effort flag -- see `Cli::effort_args`.
    pub(crate) effort: Option<vilago_core::Effort>,
    /// **The PATH the CLI and everything it spawns get**, built from the
    /// configured toolchains. Not `/usr/bin:/bin`: a spawned agent's Bash and a
    /// routed agent's `run` have to be able to build the same things.
    pub(crate) path: String,
    /// **The same environment `run` gets**, for the same reason the room folder
    /// is granted to both: a spawned agent's own Bash and a routed agent's
    /// `run` must be able to do the same things, or whether the room can push
    /// depends on which provider answered. This was wired to `run` alone first,
    /// and that is the room-folder parity bug over again.
    pub(crate) environment: Vec<(String, String)>,
    pub(crate) sandbox: vilago_sandbox::BuiltSandbox,
    /// **The phase's ceiling** (#585), after which the harness stops waiting
    /// for this turn. The CLI's process is killed [`PAST_THE_CEILING`] later:
    /// `take_turn_bounded` drops the wait but cannot reach a child running on
    /// a blocking thread, so without this a codex ran until it ended by itself
    /// and a held Claude process waited an hour for its reply in every phase.
    pub(crate) ceiling: std::time::Duration,
    /// **The turn's stop token, when it can be stopped** (#1296), read from
    /// `TURN_STOP` when the turn's CLI is built. Both CLIs take it and say they
    /// end themselves: Claude Code in `say` (step 1), Codex in the wait that
    /// owns its run (step 1b).
    pub(crate) stop: Option<vilago_core::stop::Stop>,
    /// **A handle it's given is a session to fork, not resume** (#2256 PR 3,
    /// D4): Claude Code's `--fork-session`, Codex's `exec fork`. With none,
    /// a new session starts, as without it.
    pub(crate) fork: bool,
    /// **Where the turn's plan events are handed up** (#2256 D9), read from
    /// `RATE_SEEN` when the CLI is built, as `stop` is from `TURN_STOP`: the
    /// ask runs on a blocking thread, which task-locals don't reach.
    pub(crate) rate: Option<crate::holds::Seen>,
}

/// **How long a spawned CLI waits on one tool call** (deploy's review of
/// #1212, 6): the longest any tool may take -- `run`'s ceiling, or a website
/// login through a code page -- and a minute more. Codex is told it as its MCP
/// tool timeout, and Claude Code as when a call would move to the background.
pub(crate) const TOOL_CALL_WAIT: std::time::Duration = std::time::Duration::from_secs(
    if vilago_tools::RUN_MAX_SECS > crate::site_login::LONGEST_ASK.as_secs() {
        vilago_tools::RUN_MAX_SECS
    } else {
        crate::site_login::LONGEST_ASK.as_secs()
    } + 60,
);

/// **The longest a spawned CLI's own command may wait, in milliseconds**
/// (#1302): the turn's ceiling, and never less than the 10 minutes Claude
/// Code allows when it is not told, so no phase waits less than it did.
pub(crate) fn longest_command(ceiling: std::time::Duration) -> u128 {
    ceiling.as_millis().max(600_000)
}

/// **How long past the phase's ceiling a spawned CLI is given before it is
/// killed** (#585). Long enough that the harness's own ceiling, which names
/// the phase to the room, fires first; short enough that the next turn in the
/// room does not run beside it for long. Half a second in tests, which give a
/// stand-in a zero ceiling to reach it.
pub(crate) const PAST_THE_CEILING: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(500)
} else {
    std::time::Duration::from_secs(30)
};

impl SpawnedCli {
    /// **Its `.tmp`, as the turn holds it** (deploy's review of #1220), or,
    /// for a CLI built by a test, opened now without following a link at it.
    pub(crate) fn tmp_handle(&self) -> Result<std::sync::Arc<vilago_core::atomic::Dir>> {
        if let Some(d) = &self.tmp_dir {
            return Ok(d.clone());
        }
        Ok(std::sync::Arc::new(
            vilago_core::atomic::Dir::open_nofollow(&self.tmp)
                .with_context(|| format!("open {} without following a link", self.tmp.display()))?,
        ))
    }

    /// When this turn's CLI is killed: the ceiling and the grace after it.
    pub(crate) fn deadline(&self) -> std::time::Duration {
        self.ceiling + PAST_THE_CEILING
    }

    /// **The command a spawned turn runs, and the only way it is built**
    /// (#354). Each step below was once missing at one of the sites that built
    /// it separately, so they are taken in one place and in this order:
    ///
    /// - **`args`, and no prompt among them.** The prompt goes on stdin, which
    ///   the caller writes: `/proc/<pid>/cmdline` is readable by any confined
    ///   agent that can run a command (#115).
    /// - **A cleared environment**, then `environment` first so an injected
    ///   `PATH` cannot undo the toolchain resolution, then `HOME`, `PATH`,
    ///   `TERM`, `TMPDIR` and `config_var` (the CLI's config directory).
    /// - **The workspace as the working directory.** The harness runs with cwd
    ///   `$HOME` -- `vilago.service` sets no `WorkingDirectory` -- so without
    ///   it the CLI resolves every relative path somewhere landlock denies.
    /// - **Its own process group** (#331), so a kill reaches what it starts.
    /// - **Confined, and then the token** on its descriptor, when there is
    ///   one: `hand_token_on_fd` must follow `confine`, whose closure passes
    ///   the landlock ruleset by descriptor number.
    /// - **Its own browser session**, where the browser is wired (#1110 LLD
    ///   §4.2): one per process, so here, as the process is spawned.
    pub(crate) fn command(
        &self,
        config_var: &str,
        args: Vec<String>,
        token: Option<&vilago_core::Secret>,
    ) -> std::process::Command {
        let mut cmd = std::process::Command::new(&self.bin);
        cmd.args(args).current_dir(&self.ws).env_clear();
        for (k, v) in &self.environment {
            cmd.env(k, v);
        }
        // **One agent-browser per CLI process** (#1110 LLD §4.2), where
        // `cli_env` wired the browser at all: the container, and never an
        // envoy or a ring note. Named here and not in `environment`, which a
        // held process is built from: a name made there differed every turn,
        // so every turn ended the held process and started a new one (#1146;
        // deploy's finding, 2026-10-22). Its daemon, and every Chrome it
        // starts, holds this process's tool pointer, which each turn
        // re-points at its own socket: a Chrome is always asked for by the
        // turn the process is in, and a daemon with no turn running dials a
        // socket that is gone.
        if self
            .environment
            .iter()
            .any(|(k, _)| k == "AGENT_BROWSER_EXECUTABLE_PATH")
        {
            cmd.env("AGENT_BROWSER_SESSION", browser_session());
        }
        cmd.env("HOME", self.home_dir.as_ref().unwrap_or(&self.ws))
            .env("PATH", &self.path)
            .env("TERM", "dumb")
            // **mise is the only thing that changes a CLI's version** (#808):
            // the nightly update installs, checks and can roll back. Claude
            // Code's own updater is switched off by this, its documented
            // switch (read, not measured). codex reads no such variable, and
            // carrying it costs nothing.
            .env("DISABLE_AUTOUPDATER", "1")
            // **Claude Code waits out the longest tool call** before it would
            // move one to the background, where a `-p` run's answer loses it
            // (deploy's review of #1212, 6). A defence only: 2.1.309's code
            // backgrounds none in a `-p` run unless CLAUDE_AUTO_BACKGROUND_TASKS
            // is set, and waits on a call ~28 h (MCP_TOOL_TIMEOUT unset), or 30
            // min without a word (its idle limit for a stdio server) -- read
            // from its binary, not run. codex reads no such variable; its wait
            // is in its argv.
            .env(
                "CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS",
                TOOL_CALL_WAIT.as_millis().to_string(),
            )
            // **No background work the model starts itself** (#1302): a
            // background Bash or subagent went on after the turn's reply,
            // with no tool socket, and its own `result` answered the next
            // turn. MEASURED 2026-10-29, claude 2.1.311 against a stub of
            // the API: with this set, `run_in_background` leaves the schemas
            // of Bash and Agent, a Bash call with it is refused, a subagent
            // runs in the foreground, and each turn ends on one `result`.
            // `Monitor` and the scheduling tools are not stopped by it:
            // `claude_code::OUTLIVES_A_TURN`. codex reads neither variable.
            .env("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1")
            // **And so a wait can last as long as the turn may** (#1302): with
            // nothing able to go to the background, a command's own timeout
            // is the only bound, and the CLI caps it at 10 minutes unless
            // told otherwise (2.1.311's code: `BASH_MAX_TIMEOUT_MS`, else
            // 600000). Never lower than that.
            .env(
                "BASH_MAX_TIMEOUT_MS",
                longest_command(self.ceiling).to_string(),
            )
            .env(config_var, &self.cfg)
            .env("TMPDIR", &self.tmp)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        // **Auto-compact stays on** (#2185): either variable turns it off,
        // and MEASURED beats `--settings` saying on (`claude_code::SETTINGS`).
        // `env_clear` leaves them out; this keeps a caller's `environment`
        // from putting them back.
        cmd.env_remove("DISABLE_AUTO_COMPACT")
            .env_remove("DISABLE_COMPACT");
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        // Below the harness (#842), before the confinement: `/proc` is
        // read-only inside it.
        vilago_sandbox::below_the_harness(&mut cmd);
        self.sandbox.confine(&mut cmd);
        if let Some(t) = token {
            hand_token_on_fd(&mut cmd, t);
        }
        cmd
    }
}

/// **What a spawned turn is run with**, besides the turn (#682): which CLI,
/// its model, and where its binary, its copied login and its token are.
pub(crate) struct Spawn {
    pub(crate) cli: Cli,
    pub(crate) model: Option<String>,
    /// The model's window as the harness knows it (#2187), which a codex
    /// thread compacts by (`codex::compact_at`); `None` when it doesn't.
    pub(crate) window: Option<vilago_core::Window>,
    pub(crate) bin: Option<PathBuf>,
    pub(crate) credentials: Option<PathBuf>,
    pub(crate) oauth_token_file: Option<PathBuf>,
}

/// **Where a spawned turn runs** (#682): the agent's workspace, config and
/// temp directories, created; its socket directory; and this turn's tool
/// socket, bound, with the pointer the CLI's bridge reads. [`Place::make`]
/// before the tools are wired, [`Place::start`] after.
pub(crate) struct Place {
    ws: PathBuf,
    cfg: PathBuf,
    tmp: PathBuf,
    /// `tmp`, held open (deploy's review of #1220).
    tmp_dir: Option<std::sync::Arc<vilago_core::atomic::Dir>>,
    /// An envoy's folder for this chat, which holds its config, TMPDIR and
    /// HOME (#971 PR 3c); `None` for an ordinary agent.
    chat: Option<PathBuf>,
    sockdir: PathBuf,
    mcp: McpServer,
    endpoint: vilago_mcp::Endpoint,
    pointer: PathBuf,
    /// The folder `pointer` is in, this turn's own (#1149).
    ptr: std::sync::Arc<PointerFolder>,
}

/// **What a spawned CLI's sandbox is granted**, from what `Place::start`
/// worked out (#1525): its folders, the system's, its own config, socket,
/// pointer folder and binaries, the person's data, the share folder, the
/// wall, the device nodes, the proxy's CA and the toolchains. Not built:
/// `Place::start` builds it, holding the handles `held` and `apart` name.
pub(crate) struct CliGrants<'a> {
    pub(crate) home: &'a Path,
    pub(crate) key: &'a InstanceKey,
    pub(crate) requester: &'a Requester,
    pub(crate) cli: Cli,
    pub(crate) ws: &'a Path,
    pub(crate) room: &'a Path,
    pub(crate) tmp: &'a Path,
    /// **In a group with a visitor** (F5): its folder there, granted as
    /// `held`. The group's, on its person's own turn; anyone else's turn's
    /// own (#1926).
    pub(crate) own: bool,
    /// A ring note's turn: its ring folder, granted as `held`.
    pub(crate) reduced: bool,
    pub(crate) visitor: bool,
    pub(crate) envoy: bool,
    /// The folder `own` or a ring note writes, through its handle.
    pub(crate) held: Option<&'a Path>,
    pub(crate) envoy_home: Option<&'a Path>,
    /// A turn for another's own folder, through its handle (#1168).
    pub(crate) apart: Option<&'a Path>,
    /// **That turn is cut down** (#1133, `ToolCtx::cut_down`): someone
    /// else's, in a chat that isn't its person's alone, so `apart` and the
    /// room, and not the workspace.
    pub(crate) closed: bool,
    pub(crate) run_cfg: &'a Path,
    pub(crate) sockdir: &'a Path,
    pub(crate) ptr: &'a Path,
    pub(crate) bin_dirs: &'a [PathBuf],
    pub(crate) shims: &'a Path,
    pub(crate) skills_plugin: &'a Path,
    pub(crate) share: Option<&'a Path>,
    pub(crate) writes_share: bool,
    /// **The chat is private to its person** (#1852,
    /// `turn_spawned::private_here`): their calendar's folder is granted.
    pub(crate) private: bool,
    pub(crate) lease: Option<&'a crate::proxy::Lease>,
    pub(crate) resolvers: &'a [&'a str],
    pub(crate) toolchains: &'a [PathBuf],
}

/// **The system's folders, read-only, each where it is**, as the recipe
/// grants them ([`vilago_tools::SYSTEM_DIRS`]): what a test's sandbox starts
/// from, so it builds on a host with no `/lib64` (#1561's review, 1).
#[cfg(test)]
pub(crate) fn system_ro() -> Sandbox {
    vilago_tools::SYSTEM_DIRS
        .iter()
        .filter(|d| Path::new(d).exists())
        .fold(Sandbox::new(), |sb, d| sb.ro(d))
}

/// **A spawned CLI's sandbox, not yet built** (#1525): see [`CliGrants`].
pub(crate) fn cli_sandbox(g: CliGrants<'_>) -> Result<Sandbox> {
    let CliGrants {
        home,
        key,
        requester,
        cli,
        ws,
        room,
        tmp,
        own,
        reduced,
        visitor,
        envoy,
        held,
        envoy_home,
        apart,
        closed,
        run_cfg,
        sockdir,
        ptr,
        bin_dirs,
        shims,
        skills_plugin,
        share,
        writes_share,
        private,
        lease,
        resolvers,
        toolchains,
    } = g;
    // Each granted as the folder it is, never what a link there points to.
    let folders = if let (true, Some(own)) = (own, held) {
        TurnFolders::Visiting { own, room }
    } else if let (true, Some(ring)) = (reduced, held) {
        TurnFolders::Ring { ws, ring, room }
    } else if envoy {
        // The config is granted below, as `run_cfg`.
        TurnFolders::Envoy {
            ws,
            tmp,
            home: envoy_home.unwrap_or(ws),
            room,
        }
    } else if let (Some(own), true) = (apart, closed) {
        // **Not the workspace, not even to read** (#1133): it holds what the
        // agent wrote in its person's other chats.
        TurnFolders::Closed { own, room }
    } else if let Some(own) = apart {
        TurnFolders::Apart { ws, own, room }
    } else {
        TurnFolders::Plain { ws, room }
    };
    // **This person's mail and calendar DATA, fenced to this person** (#444):
    // the stores read-write, keyed on `key.human` and only this person's --
    // another person's agent, whose turn resolves a different human, gets no
    // rule for this subtree, and Landlock denies it. The credential in
    // `config` is not granted to any turn (harness-only); see the function.
    // Not on a ring note's turn (#1023): its file tools would read the
    // mail `read_mail` refuses it.
    let person = if !reduced && !envoy && !visitor {
        person_capability_dirs(home, &key.human.0, requester, private)?
    } else {
        Vec::new()
    };
    // **And behind the wall, where it's up** (Ponto step 16b).
    let wall = lease.and_then(|l| crate::egress::wall(home, key, l));
    let grant_paths = lease.map(|l| l.sandbox_paths()).unwrap_or_default();
    // **The proxy's CA and bundle** (Ponto step 3), which the CLI's
    // `SSL_CERT_FILE` and its kind name, when the harness made them.
    let trust = vilago_tools::proxy_trust_dir(home);
    let mut sb = vilago_tools::turn_grants(
        Sandbox::new(),
        TurnGrants {
            folders,
            // **An envoy's `/proc` is its own, and the machine's** (#971,
            // before envoys answer visitors; Yuki, 2026-10-22): `/proc` whole
            // shows every process's command line, every agent's turn among
            // them. An agent's keeps it whole, since what its shell starts
            // would get no `/proc` of its own; an envoy has no shell.
            // **And a Claude Code turn's, in a group with a visitor** (#971
            // F-d; Yuki, 2026-10-24): it has no shell there
            // (`native_tools_with`: the web alone), so nothing it starts
            // needs a `/proc` of its own. **Not Codex's: a stated gap** (Yuki,
            // 2026-10-24). Codex has never run under a private `/proc` (no
            // envoy is on Codex), so a Codex turn in a group with a visitor
            // still reads the machine's whole `/proc`, every process's
            // command line among it, until it is measured there.
            own_proc: envoy || (own && cli == Cli::Claude),
            // The agent must reach its model API, a ring note's too.
            network: true,
            wall: wall.as_ref(),
            resolvers,
            // **And the person's share folder, in their one-to-one only**
            // (#627): the answer `run` and the file tools get, from the same
            // function. Written only where the turn may write it, as they're
            // told (`ToolCtx::writes_share`, #1168, #1515 S2).
            share: share.map(|s| (s, writes_share)),
            person: &person,
            // **Its grant's own paths** (#1526 P1 (b)): its SSH broker's
            // directory, where it has one (Ponto step 17a), its socket
            // dialled, and no other grant's.
            grant_paths: &grant_paths,
            // A ring note's too where it has a grant: its AI login's (#1966).
            trust: (!reduced || lease.is_some()).then_some(trust.as_path()),
            toolchains,
        },
    );
    sb = sb
        .rw(run_cfg)
        // The socket the agent's bridge dials, and the bridge binary itself.
        .ro_with_sockets(sockdir)
        // **This turn's own pointer folder** (#1149), and no other turn's.
        .ro(ptr)
        .ro(std::env::current_exe()?
            .parent()
            .context("vilago binary dir")?);
    for d in bin_dirs {
        sb = sb.ro(d);
    }
    // The sandbox's `mxr` (#895), a script that runs `vilago mxr`, and the
    // Chrome launcher (#1067). Not an envoy's: no shims at all.
    if !envoy {
        sb = sb.ro(shims);
    }
    // **The skills plugin, read-only** (#405): the agent reads its skills and
    // cannot rewrite them, unlike when they lived in the read-write config
    // dir. Granted only when it was seeded, so a codex agent -- which reads no
    // skills -- does not grant a directory that is not there.
    if skills_plugin.exists() {
        sb = sb.ro(skills_plugin);
    }
    Ok(sb)
}

/// **A turn's own folder in a group with a visitor** (#971 R3; Yuki
/// 2026-10-23, F5): its HOME and TMPDIR, one per group, beside the
/// workspace, which such a turn isn't granted. **Its person's own turns'
/// only** (#1926): a turn for anyone else there gets a folder of its own
/// (`vilago_tools::OwnFolder`), so nothing it leaves runs in theirs.
pub(crate) fn visiting_folder(
    home: &Path,
    key: &InstanceKey,
    conv: &vilago_core::ConvId,
) -> PathBuf {
    instance_dir(home, key).join("visiting").join(conv.slug())
}

/// **Every agent's folder for `group`'s visits, or for every group's**
/// (#971 R3, F5; deploy's review): when the group's last visit ends, and at
/// boot, when no turn runs. Only what those turns left is in them: nothing of
/// the real config or the workspace is copied there. A turn still running
/// in the group when its last visit ends loses its scratch.
pub(crate) fn remove_visiting(home: &Path, humans: &vilago_core::Humans, group: Option<&str>) {
    for i in &humans.instances {
        let all = instance_dir(home, &i.key()).join("visiting");
        let d = match group {
            Some(g) => all.join(vilago_core::ConvId(g.to_string()).slug()),
            None => all,
        };
        match std::fs::remove_dir_all(&d) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!("vilago: {} was not removed: {e:#}", d.display()),
        }
    }
}

/// What [`Place::start`] needs from the turn.
pub(crate) struct Start<'a> {
    pub(crate) home: &'a Path,
    /// The turn's config, parsed once in `take_turn` (#363).
    pub(crate) conf: &'a config::Config,
    pub(crate) key: &'a InstanceKey,
    pub(crate) conv: &'a ConvId,
    /// This turn, for a request its CLI's grant holds (Ponto step 4b).
    pub(crate) turn: &'a vilago_core::TurnId,
    pub(crate) phase: &'a Phase,
    pub(crate) who: &'a Who,
    pub(crate) humans: &'a vilago_core::Humans,
    pub(crate) requester: &'a Requester,
    /// Nobody present asked for this turn (#915): part of a held process's
    /// `built_from` (#1180's review, M1).
    pub(crate) unattended: bool,
    pub(crate) member_of: &'a std::collections::BTreeSet<ConvId>,
    pub(crate) spawn: Spawn,
    pub(crate) ctx: vilago_tools::CtxFn,
    pub(crate) observe: vilago_tools::ObserveFn,
    /// **The turn forks its session** (#2256 PR 3, D4): the handle it's
    /// handed is the trunk's, which its CLI forks rather than resumes.
    pub(crate) fork: bool,
}

/// A spawned turn, started: the runtime to ask, the tools its server
/// serves, the agent's config dir, and the guard that stops the server when
/// the turn ends.
pub(crate) struct Started {
    /// **A session kept by no one**, fresh each turn: a ring note's (#1023),
    /// and one in a group with a visitor (#971 R3, F5). Each runs in a
    /// throwaway config.
    pub(crate) fresh: bool,
    pub(crate) runtime: std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>,
    pub(crate) tools_seen: String,
    pub(crate) tool_prints: std::collections::BTreeMap<String, String>,
    pub(crate) cfg: PathBuf,
    pub(crate) end_server: vilago_mcp::StopOnDrop,
    /// **This turn's Chromes end with it** (#1110 LLD §4.1), however it ends.
    pub(crate) end_browsers: vilago_browser::host::EndTurn,
    /// **And its own tool pointer** (#1149).
    pub(crate) end_pointers: EndPointers,
    /// **And its `run`'s endpoint** (j6 on base, 2026-10-26; deploy's
    /// review of #1280, N1), when its `run` was given the harness's browser.
    pub(crate) end_shims: Option<EndShims>,
    /// **And its `run`'s agent-browser daemon** (j6 on base, 2026-10-26),
    /// when its `run` was given the harness's browser.
    pub(crate) end_daemon: Option<EndDaemon>,
    /// **And its grant on the proxy** (Ponto step 3), when one runs: its
    /// environment's proxy credentials stop working with it.
    pub(crate) end_proxy: Option<crate::proxy::Lease>,
    /// **And its hold on its agent's notes** (#2256 PR 7), on a task's turn
    /// that took it: another of the agent's tasks runs without them until
    /// this turn ends.
    pub(crate) end_memory: Option<crate::memory_lock::MemoryLock>,
}

/// **A spawned CLI's sandbox behind the wall, where it's up** (Ponto step
/// 16b), as [`cli_sandbox`] puts it there: the shared recipe's
/// [`vilago_tools::behind_the_wall`], with the wall `lease` is behind.
#[cfg(test)]
fn behind_the_wall(
    home: &Path,
    key: &InstanceKey,
    lease: Option<&crate::proxy::Lease>,
    sb: Sandbox,
    resolvers: &[&str],
) -> Sandbox {
    let wall = lease.and_then(|l| crate::egress::wall(home, key, l));
    vilago_tools::behind_the_wall(sb, true, wall.as_ref(), resolvers)
}

/// **A folder of one turn's own for its tool pointers** (#1149):
/// `ptr/<person>/<agent>/<nonce>/`, granted read-only to that turn's sandbox
/// and to no other. A pointer holds its turn's socket and secret, and every
/// turn of the agent is granted the agent's socket folder, `sock/<person>/
/// <agent>/` -- Landlock grants whole subtrees -- so pointers can't sit in it.
///
/// A held process the turn starts mints its pointer here too, since its
/// sandbox is the turn's, and holds the folder (`Live::folder`). The folder
/// is removed when the last of the turn and those processes lets it go: not
/// before, as a sandbox's grant is the folder that was there when it was
/// built, and one made again wouldn't be granted.
pub(crate) struct PointerFolder(PathBuf);

impl PointerFolder {
    /// Make `ptr/<person>/<agent>/<nonce>/`, which mustn't be there already.
    fn make(home: &Path, key: &InstanceKey, nonce: &str) -> Result<std::sync::Arc<Self>> {
        let all = home.join("ptr").join(&key.human.0).join(&key.agent.0);
        std::fs::create_dir_all(&all)?;
        let dir = all.join(nonce);
        // Not `create_dir_all`: a folder that's there already isn't this
        // turn's.
        std::fs::create_dir(&dir).with_context(|| format!("make {}", dir.display()))?;
        Ok(std::sync::Arc::new(PointerFolder(dir)))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for PointerFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
impl PointerFolder {
    /// A folder of its own under `base`, for a test that builds a runtime.
    pub(crate) fn under(base: &Path) -> std::sync::Arc<Self> {
        let dir = base.join("ptr").join(short_nonce());
        std::fs::create_dir_all(&dir).expect("a pointer folder");
        std::sync::Arc::new(PointerFolder(dir))
    }
}

/// **Every pointer folder, gone** (#1149): at boot, before any turn of this
/// run has made one. A previous run's held processes ended with it, so
/// nothing reads what it left, and each pointer there holds a secret.
pub(crate) fn clear_pointer_folders(home: &Path) {
    let _ = std::fs::remove_dir_all(home.join("ptr"));
    // **And the pointers an older build kept beside the sockets** (#1180's
    // review, M4): dead, as their servers ended with that run, but each
    // holds a secret. The sockets' own files stay.
    let older = folders_in(home.join("sock"))
        .flat_map(folders_in)
        .flat_map(|agent| std::fs::read_dir(agent).into_iter().flatten().flatten())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "current"));
    for p in older {
        let _ = std::fs::remove_file(p);
    }
}

/// **The folders in `d`, and no link to one** (#1180's review, its
/// follow-ups): a `DirEntry`'s type is the entry's own, never what a link
/// points at, so the boot sweep doesn't leave `sock/` by one.
fn folders_in(d: PathBuf) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(d)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
}

/// **A turn's own pointer goes when the turn does** (#1149): the server it
/// names has stopped. The folder goes with the last of the turn and any held
/// process started in it.
pub(crate) struct EndPointers {
    pub(crate) pointer: PathBuf,
    pub(crate) _folder: std::sync::Arc<PointerFolder>,
}

impl Drop for EndPointers {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.pointer);
    }
}

/// **A routed turn's agent-browser daemon ends with it** (#1205, property 10;
/// deploy's review): best effort, its `<session>.pid` in the `.agent-browser/`
/// of the turn's HOME -- the workspace, or its own folder on a turn for
/// another (#1168), held here so it is still there to read -- and only a
/// process that is agent-browser's.
pub(crate) struct EndDaemon {
    pub(crate) ws: PathBuf,
    pub(crate) session: String,
    pub(crate) _own: Option<std::sync::Arc<vilago_tools::OwnFolder>>,
}

impl Drop for EndDaemon {
    fn drop(&mut self) {
        use std::os::fd::{AsRawFd as _, FromRawFd as _};
        let Some(pid) = own_pid_file(
            &self
                .ws
                .join(".agent-browser")
                .join(format!("{}.pid", self.session)),
        ) else {
            return;
        };
        // **Held before it's checked** (#1205's review, R1): a pidfd is this
        // process for good, so a number taken by another process between the
        // check and the signal reaches nothing.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
        if fd < 0 {
            return;
        }
        let pidfd = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd as i32) };
        // **Only this session's daemon**: the pid file is the agent's, so it
        // may name another agent's daemon. Its environment holds this turn's
        // own random session name, which no other process was given.
        let own = format!("AGENT_BROWSER_SESSION={}", self.session);
        if environ_holds(pid, own.as_bytes()) {
            unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    pidfd.as_raw_fd(),
                    libc::SIGTERM,
                    std::ptr::null::<libc::siginfo_t>(),
                    0,
                )
            };
        }
    }
}

/// **A daemon's pid, from a file the agent controls** (#1205's review, R1):
/// no link followed, no FIFO waited on, a regular file only, and 32 bytes at
/// most.
fn own_pid_file(path: &Path) -> Option<i32> {
    use std::io::Read as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .ok()?;
    if !f.metadata().ok()?.is_file() {
        return None;
    }
    let mut s = String::new();
    f.take(32).read_to_string(&mut s).ok()?;
    s.trim().parse::<i32>().ok().filter(|p| *p > 1)
}

/// Whether process `pid`'s environment holds `want`, one entry exactly.
fn environ_holds(pid: i32, want: &[u8]) -> bool {
    use std::io::Read as _;
    let Ok(f) = std::fs::File::open(format!("/proc/{pid}/environ")) else {
        return false;
    };
    let mut b = Vec::new();
    if f.take(1 << 20).read_to_end(&mut b).is_err() {
        return false;
    }
    b.split(|c| *c == 0).any(|e| e == want)
}

/// **A turn's tool socket and its pointer** (#233, #375, #1149): the
/// instance's socket folder, a socket of this turn's own in it, and the
/// pointer to it in a folder of this turn's own. A spawned turn's
/// ([`Place::make`]) and a routed turn's shim endpoint (#1205) are made here,
/// so the two can't drift apart.
pub(crate) struct TurnSocket {
    pub(crate) sockdir: PathBuf,
    pub(crate) mcp: McpServer,
    pub(crate) endpoint: vilago_mcp::Endpoint,
    pub(crate) pointer: PathBuf,
    pub(crate) ptr: std::sync::Arc<PointerFolder>,
}

impl TurnSocket {
    pub(crate) fn make(home: &Path, key: &InstanceKey) -> Result<TurnSocket> {
        // The socket lives OUTSIDE the workspace: the agent is granted the socket
        // directory, and granting its own workspace would let it bind sockets of
        // its own there and confuse which path means which instance.
        // ONE DIRECTORY PER INSTANCE, not one per human. Landlock grants a
        // directory, and `ro()` includes FS_RESOLVE_UNIX — so a shared directory
        // grants every sibling's socket too. MEASURED: a confined agent dialled
        // another instance's socket and executed an OwnerOnly tool against that
        // instance's memory, with the Requester captured at ITS last turn. The
        // §7 gate was not bypassed; it was handed a stale Owner.
        let sockdir = home
            .join("sock")
            .join(key.human.0.clone())
            .join(key.agent.0.clone());
        std::fs::create_dir_all(&sockdir)?;
        // ONE SOCKET PER TURN, inside the per-instance directory.
        //
        // The name used to be the agent's, one path reused every turn. `bind`
        // unlinks a stale file before binding -- correct for a restart, and wrong
        // the moment two turns for one agent overlap, which they do now that walks
        // are spawned per room and a work turn outlives the walk that started it.
        // The second turn unlinked the first's socket and bound the same path, so
        // the first agent's next tool call reached the SECOND turn's server and its
        // Requester. That is the stale-Owner failure already measured across
        // instances, one directory in: a System work turn overlapping an Owner
        // answer turn would hand the work turn Owner authority.
        //
        // The isolation property is unchanged. It comes from the DIRECTORY, which
        // the sandbox grants and which is still one per instance; the filename
        // inside it was never what carried it. Short nonce, because a unix path is
        // capped at 108 bytes and `home` is not ours to bound.
        let nonce = short_nonce();
        let sock = sockdir.join(format!("{}-{nonce}.sock", key.agent.0));
        let mcp = McpServer::bind(&sock)?;
        // **The bridge is given this, not the socket** -- #233. The CLI reads
        // `--mcp-config` once, at startup, and spawns the bridge then, so a bridge
        // handed a socket path is pinned to the turn that spawned it. Harmless
        // while every turn spawned a fresh CLI; with a held process it means every
        // tool call from turn 2 onward dials a socket whose server ended with turn
        // 1, and the agent has no tools with nothing naming why.
        //
        // **Per SESSION and not per instance**, which `sockdir` is. A session is
        // one (agent, room, phase), and turns that share one are serialised -- work
        // on the agent's work lane, answers on the room lane. Two turns for one
        // agent that DO overlap are an answer turn against a work turn, which are
        // different phases and so different pointers. One pointer per instance
        // would hand a held answer process the work turn's socket, which is the
        // stale-Requester failure the per-turn socket name exists to prevent.
        // **Per TURN, derived from the socket's own nonce.** This one is for a
        // runtime that spawns a process per turn -- codex -- so it never has to
        // outlive the turn, and naming it after the session key would give two
        // concurrent turns that share a session one file between them. `Answer`
        // and `Work` DO share a session key, deliberately, so that a work turn
        // continues the agent's conversation; they are also the pair that actually
        // runs at once. A held Claude process needs a pointer that outlives the
        // turn and mints its own in `ClaudeCode::hold`.
        //
        // **It carries the turn's secret too** (#375): the server serves only a
        // connection that sends it first, which the socket itself did not ensure
        // below Landlock ABI 9.
        //
        // **So it's in a folder of this turn's own** (#1149), which only this
        // turn's sandbox is granted: in `sockdir`, every turn of the agent read
        // it -- another person's turn in a group, or an envoy's in another chat.
        let endpoint = mcp.endpoint();
        let ptr = PointerFolder::make(home, key, &nonce)?;
        let pointer = ptr.path().join(format!("{}-{nonce}.current", key.agent.0));
        endpoint.write_pointer(&pointer)?;
        Ok(TurnSocket {
            sockdir,
            mcp,
            endpoint,
            pointer,
            ptr,
        })
    }
}

impl Place {
    /// Create the agent's directories, bind this turn's tool socket and write
    /// the pointer to it.
    pub(crate) fn make(
        home: &Path,
        key: &InstanceKey,
        conv: &vilago_core::ConvId,
        envoy: bool,
    ) -> Result<Self> {
        let dir = instance_dir(home, key);
        // **An envoy's are this chat's** (#971 PR 3c): see [`envoy_places`].
        let (ws, cfg, tmp, chat) = if envoy {
            let p = envoy_places(home, key, conv);
            (
                p.notes,
                p.chat.join("config"),
                p.chat.join("tmp"),
                Some(p.chat),
            )
        } else {
            let ws = dir.join("workspace");
            let tmp = ws.join(".tmp");
            (ws, config_dir(home, key), tmp, None)
        };
        let home_dir = chat.as_ref().map(|c| c.join("home"));
        for p in [&ws, &cfg].into_iter().chain(home_dir.as_ref()) {
            std::fs::create_dir_all(p)?;
        }
        // **Its `.tmp`, held open** (deploy's review of #1220). An envoy's is in
        // its chat's folder, which no turn can replace. An agent's is in its
        // workspace, its own to write, so what isn't a folder there is renamed
        // aside and the folder made ([`vilago_tools::workspace_tmp`]).
        let tmp_dir = if chat.is_some() {
            std::fs::create_dir_all(&tmp)?;
            vilago_core::atomic::Dir::open_nofollow(&tmp).ok()
        } else {
            vilago_tools::workspace_tmp(&ws, key).ok()
        };
        ThrowawayCfg::sweep(&dir);
        let TurnSocket {
            sockdir,
            mcp,
            endpoint,
            pointer,
            ptr,
        } = TurnSocket::make(home, key)?;
        Ok(Place {
            ws,
            cfg,
            tmp,
            tmp_dir: tmp_dir.map(std::sync::Arc::new),
            chat,
            sockdir,
            mcp,
            endpoint,
            pointer,
            ptr,
        })
    }

    /// **Serve the turn's tools and build the runtime that will dial them**:
    /// the MCP server, the login and identity the CLI reads, its skills, the
    /// sandbox, and the runtime for `spawn.cli`.
    pub(crate) fn start(self, s: Start<'_>) -> Result<Started> {
        let Place {
            ws,
            cfg,
            tmp,
            tmp_dir,
            chat,
            sockdir,
            mcp,
            endpoint,
            pointer,
            ptr,
        } = self;
        let Start {
            home,
            conf,
            key,
            conv,
            turn: turn_id,
            phase,
            who,
            humans,
            requester,
            unattended,
            member_of,
            spawn:
                Spawn {
                    cli,
                    model,
                    window,
                    bin,
                    credentials,
                    oauth_token_file,
                },
            ctx,
            observe,
            fork,
        } = s;
        // **Offered what its grant allows** (#589), as a routed turn is
        // (`Surface::granted`); `Registry::call` is still what refuses.
        let grant = crate::state::grant_of(home, key, humans.is_envoy(key));
        // **A ring note's grant** (#1023, Yuki 2026-10-18), asked of the
        // turn's own tool context so it is the one `Registry::call` uses.
        // **And a group with a visitor** (#971 R3, Yuki 2026-10-23): nothing
        // of the person's -- the web alone from its CLI, no credential, no
        // mail or calendar data.
        // **And a turn its person didn't ask for** (#1168; Yuki, 2026-10-25):
        // the workspace read-only, its own folder and the room to write, and
        // a throwaway config with a fresh session -- the rest of its tools as
        // they are.
        // **And one cut down** (#1133): a turn for another in a chat that
        // isn't its person's alone gets no workspace at all.
        let (reduced, visitor, for_another, cut, writes_share, apart, turn) = {
            let first = ctx();
            (
                first.reduced(),
                first.visitor_here(),
                first.for_another(),
                first.cut_down(),
                first.writes_share(),
                first.own.clone(),
                vilago_tools::chromes_turn(&first),
            )
        };
        // Before the tools are served, so `chrome_start` sees it.
        let end_browsers = browsers_of(home, turn);
        // **An envoy's turn** (#971 PR 3a, 3c): the web and its notes' file
        // tools from its CLI, no shims, no credential, nothing of its person's.
        let envoy = humans.is_envoy(key);
        // **No login file in an envoy's folders** (#971 PR 3c; Yuki
        // 2026-10-20): its CLI's Read reaches its config, so a Claude envoy
        // runs only on a token handed over on a descriptor, and nothing is
        // copied there.
        if envoy && oauth_token_file.is_none() {
            anyhow::bail!(
                "{key} is an envoy, and an envoy on Claude runs only with a login token, so \
                 that no login file is ever in its folders: give its provider an \
                 `oauth_token_file` (`claude setup-token`)."
            );
        }
        // **Its `run` reaches the harness's Chrome too** (j6 on base,
        // 2026-10-26; Yuki: every provider type), through the endpoint a
        // routed turn's does (#1205): `chrome_start` and `mail_json` alone,
        // on a socket and pointer of its own, not the CLI's whole turn
        // socket (deploy's review of #1280, N1). What can't be made leaves
        // the turn without it rather than failing it, as a routed turn's
        // (#1205's review, F2; N5). Without it agent-browser in `run` found no
        // Chrome, and the agent fetched one of its own, which `site_login`
        // can't use. Its endpoint and daemon end with the turn.
        let shims = routed_shims(home, key, phase, humans, &grant, ctx, observe)?;
        let (end_shims, end_daemon) = (shims.end, shims.daemon);
        let session = std::sync::Arc::new(McpSession {
            registry: served_tools(phase, cli, unattended)
                .with_adopted(shims.adopted)
                .granted(&grant),
            ctx: shims.ctx,
            observe: shims.observe,
            repeats: Default::default(),
            // **Near a work turn's ceiling** (#1821), from its deadline.
            near: crate::turn::TURN_NEAR
                .try_with(|n| *n)
                .ok()
                .flatten()
                .zip(crate::turn::TURN_DEADLINE.try_with(|d| *d).ok())
                .map(|(from, until)| vilago_core::runtime::NearTheEnd::new(from, until)),
        });
        // **Resumed only while its tools are the ones it began with** (#421):
        // the digest of what the MCP session serves, read off the session so it
        // cannot be of another list. See where it is compared, below.
        let tools_seen = session.registry.digest();
        // And one digest per tool (#521), so a tool added since the session began
        // does not end it.
        let tool_prints = session.registry.prints();
        // The server ends with the turn. StopOnDrop rather than a call at the end,
        // because a turn that returns early or panics would otherwise leave a
        // listener answering with this turn's Requester forever.
        let stop = vilago_mcp::Stop::default();
        let end_server = vilago_mcp::StopOnDrop(stop.clone());
        serve_tools(&end_browsers, mcp, session, stop);

        // Each instance gets its own config partition, so the operator's login is
        // copied in rather than shared -- the agent must not be handed the whole
        // directory. Which file that is, is the CLI's to say.
        // **A token replaces the copy; it does not sit beside it.** Seeding a
        // `.credentials.json` alongside would put a refresh token back in this
        // directory for the CLI to rotate -- the race the token ends. A stale file
        // already here is harmless: MEASURED, the descriptor's token wins over a
        // gutted stored credential and leaves the file untouched.
        let oauth_token = oauth_token_file
            .as_deref()
            .map(read_oauth_token)
            .transpose()?;
        // **A person's ChatGPT login is a stand-in** (#1966): the real one
        // stays where Setup keeps it, and the way out puts its token on
        // Codex's own requests. With no way out running, the turn doesn't
        // start, rather than hold the real one.
        let ai_login = match cli {
            Cli::Codex => crate::ai_login::kept_chatgpt(home, credentials.as_deref()),
            Cli::Claude => None,
        };
        // **One ChatGPT ended is refused** (#1966 step 2), as a refused
        // sign-in is: said once in the chat, and Setup says sign in again.
        if let Some(why) = ai_login.as_deref().and_then(crate::ai_renewal::dead) {
            return Err(anyhow::Error::new(vilago_core::LoginRefused(why)));
        }
        if ai_login.is_some() && !crate::proxy::is_running(home) {
            return Err(crate::ai_login::no_way_out());
        }
        if oauth_token.is_none() {
            match &ai_login {
                Some(kept) => crate::ai_login::seed_standin(&cfg, kept, vilago_core::now())?,
                None => cli.seed_login(&cfg, credentials.as_deref())?,
            }
        }
        // Who the RUNTIME thinks this agent works for. See set_runtime_identity.
        // Claude's only: it reads `.claude.json`, and codex has no equivalent --
        // the third thing this adapter forced out, and the one with no answer
        // yet. A codex agent is whoever the copied login says it is.
        // Not an envoy's (deploy's review of #1134, M6): its Read reaches its
        // config, and its person's address isn't its to hand out.
        if let (true, false, Some(addr)) =
            (cli.records_its_owner(), envoy, who.human_addr.as_deref())
        {
            if let Err(e) = set_runtime_identity(&cfg, addr) {
                eprintln!("vilago: could not set the runtime identity: {e:#}");
            }
        }
        // The skills this runtime reads, written where it looks. Not fatal: an
        // agent without its skills still answers, it just works without what they
        // carry -- which is the whole reason a discovery failure needs a test of
        // its own rather than a silent turn.
        // **Into a plugin directory beside the config dir, not the config dir
        // itself** (#405): the config dir is granted read-write below, and skills
        // in a read-write directory are a directory a turn can also drop a
        // token-stealing `settings.json` into. `argv` refuses agent settings and
        // loads this with `--plugin-dir`.
        let skills_plugin = vilago_core::skills::plugin_dir(&cfg);
        if cli.reads_skills() {
            match vilago_core::skills::seed(&skills_plugin, vilago_core::skills::SKILLS) {
                // **Only after the plugin is written** (deploy's review of #418):
                // if the plugin seed failed, the pre-#405 copy in the config dir is
                // the only skills the agent has, so it is not removed on that path.
                Ok(()) => vilago_core::skills::remove_legacy(&cfg),
                Err(e) => eprintln!("vilago: could not seed skills: {e:#}"),
            }
        }

        let bin = resolve_agent_bin(cli, bin)?;
        let bin_dirs = agent_bin_grants(&bin)?;

        // **The room's folder, so the spawned runtime's own shell reaches what the
        // file tools reach.** Without it the two disagree: MEASURED on the live
        // board, pa read j1's `src/primes-rs/main.rs` through `read_file` (which
        // the HARNESS executes, unconfined) and could not open the same path from
        // Bash, so it reviewed the Rust by re-implementing the algorithm in Python.
        // The routed agents' `run` grants the same directory; granting it here is
        // what keeps one story true for both transports -- n-way's #753.
        //
        // The cost, stated: a shell in this directory can write any path under it,
        // so `in_room`'s `tmp/<agent>` partition is a convention from here on and
        // Landlock is the only boundary left. That follows from handing out a
        // shell at all, and it is now true of both transports rather than one.
        //
        // **An agent not in the room is granted its inbox there, not the room**,
        // the folder `ToolCtx::room` gives `run` and the file tools (#479). This
        // used to grant `room_dir` to every turn, so a non-member's work turn
        // could read and write every member's files from Bash while its own
        // `read_file` was refused them.
        // **Held until the sandbox is built** (#570): for a non-member, `path` is
        // its inbox's handle, `/proc/self/fd/N`, so the Landlock rule lands on the
        // directory that was opened without following a link, not on wherever a
        // member's link at `inbox/` points by then.
        let folder = vilago_tools::turn_folder(home, conv, key, member_of.contains(conv))?;
        let room = folder.path.clone();
        // **The same toolchains `run` gets.** A spawned agent's Bash and a routed
        // agent's `run` must be able to build the same things, or "can this room
        // compile Rust" depends on which provider answered -- the defect the
        // feature map calls "a tool granted on one runtime works on ALL of them".
        let toolchains = toolchains_from(home, Some(conf));
        let shims = crate::cli::write_shims(home)?;
        // **A ring note's turn writes only its own folder** (#1023, Yuki
        // 2026-10-18): the workspace and the room read-only, so nothing it
        // leaves is taken as a later turn's own. See `ring_folder`.
        let ring = vilago_tools::ring_folder(&ws);
        // **Only that group's folder, in a group with a visitor** (#971 R3;
        // Yuki 2026-10-23, F5): codex keeps `apply_patch` and `view_image`,
        // which no flag removes, so its process gets neither the workspace
        // every chat of the agent's shares nor its real config, which holds
        // every chat's sessions. The group's folder, a folder of its own for
        // this group (its HOME and TMPDIR) and a throwaway config, as a ring
        // note's turn has. An envoy's folders are already this chat's.
        let visiting = visitor && !envoy;
        // **A turn its person didn't ask for, in its own folder** (#1168):
        // see `vilago_tools::OwnFolder`, made with its tool context. A ring
        // note's has a folder of its own already. One that couldn't be made
        // refuses the turn: it doesn't run in the workspace, nor in the
        // group's folder.
        // **And in a group with a visitor** (#1926): the group's folder is
        // the person's own turns' HOME for the whole visit, and codex runs
        // what is there as it starts, shell or no shell. MEASURED on codex
        // 0.171.0, with this argv and a stand-in model: its shell snapshot
        // sources `$HOME/.bashrc`, and its plugins' `git ls-remote` reads
        // `$HOME/.gitconfig`, so a `.bashrc` or a `.gitconfig` one turn
        // wrote with `apply_patch` ran in the next turn there. So a turn for
        // anyone else in such a group, a ring note's too, runs in a folder of
        // its own, gone with it, and isn't granted the group's.
        // **And a ring note's** (#1928): `ring/` is its person's own ring
        // notes' HOME, kept between them, so one someone else sent runs in a
        // folder of its own too, granted as `ring/` would be.
        let no_folder =
            || format!("{key}'s turn for someone else got no folder of its own, so it didn't run");
        let (own_turn, apart) = if for_another && (visiting || reduced) {
            (Some(apart.with_context(no_folder)?), None)
        } else if for_another && !reduced {
            (None, Some(apart.with_context(no_folder)?))
        } else {
            (None, None)
        };
        // Where a turn in a group with a visitor runs: its own folder, or,
        // on its person's own turn, the group's.
        let own = visiting.then(|| {
            own_turn
                .as_ref()
                .map_or_else(|| visiting_folder(home, key, conv), |a| a.path.clone())
        });
        // **And its own config folder** (#1023, item 3 of deploy's review of
        // #1111): a throwaway copy; the real one isn't granted at all. And
        // on a turn for another (#1168): every chat's sessions are in the
        // real one, and what the CLI reads from there on the person's turns.
        // **And a quiet run's** (#1933): a fresh session every run, so it
        // neither resumes the chat's nor adds to it, kept by no one.
        let quiet = matches!(phase, crate::turn_types::Phase::Quiet);
        let throwaway = if reduced || quiet || own.is_some() || apart.is_some() {
            Some(std::sync::Arc::new(ThrowawayCfg::make(&cfg)?))
        } else {
            None
        };
        let run_cfg = throwaway
            .as_ref()
            .map_or_else(|| cfg.clone(), |t| t.dir.clone());
        // And its TMPDIR in its own folder, not a full turn's (deploy's
        // review of #1113): nothing planted there, no socket reached there.
        //
        // **Made with no link on the way** (deploy, 2026-10-24): a ring note's
        // folder is in the workspace, which a full turn writes, and a visit's
        // .tmp in the folder its own turns write, so either could be a link
        // left for this turn -- to the harness's home, say. One refuses the
        // turn, and nothing is made where it points.
        //
        // **And held open** (deploy's review of #1220): the folder is granted
        // through its handle (`held`, #570's pattern: the rule is made below, in
        // this process, while the handle is open), and the harness's own files
        // in its `.tmp` are written, read and removed through that one's
        // (`run_tmp_dir`), so a link put at either name afterwards reaches
        // nothing.
        let (run_tmp, run_tmp_dir, held) = if let Some(a) = &own_turn {
            // Made where nothing was (#1168); granted through its own
            // handle, below.
            (
                a.path.join(".tmp"),
                Some(std::sync::Arc::new(a.dir.open_dir(".tmp")?)),
                None,
            )
        } else if let Some(o) = &own {
            let dir = instance_dir(home, key);
            let rel = o.strip_prefix(&dir).unwrap_or(o);
            let (t, d) = vilago_core::atomic::make_dirs_beneath(&dir, rel)
                .and_then(|d| Ok((d.open_dir(".tmp")?, d)))
                .with_context(|| {
                    format!(
                        "{key}'s own folder for this group, or its .tmp, is a link or isn't a \
                         folder, so the turn didn't run"
                    )
                })?;
            (o.join(".tmp"), Some(std::sync::Arc::new(t)), Some(d))
        } else if reduced {
            let r = vilago_tools::ring_folder_made(&ws)?;
            (
                r.path.join(".tmp"),
                Some(std::sync::Arc::new(r.tmp)),
                Some(r.dir),
            )
        } else if let Some(a) = &apart {
            // Granted through its own handle, below.
            (
                a.path.join(".tmp"),
                Some(std::sync::Arc::new(a.dir.open_dir(".tmp")?)),
                None,
            )
        } else {
            (tmp.clone(), tmp_dir.clone(), None)
        };
        // **The CLI's environment, behind the proxy when one runs** (Ponto
        // step 3): made once, at its start, and its grant held for the turn.
        let mut environment = spawned_env(home, key, humans, requester, reduced || visitor, conv);
        // **One task at a time writes the agent's own notes** (#2256 PR 7):
        // a task's turn on Claude with auto memory on takes the agent's
        // memory lock, or runs with auto memory off. A throwaway config's
        // turn has it off already (`memory_here`), so takes nothing.
        let end_memory = if matches!(cli, Cli::Claude) && crate::memory_lock::takes_the_lock(phase)
        {
            crate::memory_lock::for_a_task(home, key, &mut environment)
        } else {
            None
        };
        let asker = crate::held::Asker {
            conv: conv.clone(),
            turn: turn_id.clone(),
            task: phase.task().cloned(),
            operator: humans.operator().cloned(),
        };
        // **A ring note's, and a group with a visitor's: its AI login alone**
        // (#1966), so its CLI reaches its model through the way out too, with
        // nothing else of its person's.
        let end_proxy = if reduced || visitor {
            ai_login.as_deref().and_then(|kept| {
                crate::proxy::apply_ai_alone(home, key, &mut environment, kept, asker)
            })
        } else {
            let turn = crate::proxy::turn_of(humans, key, requester, conv, visitor, unattended);
            crate::proxy::apply_with(
                home,
                key,
                &mut environment,
                &turn,
                asker,
                ai_login.as_deref(),
            )
        };
        if ai_login.is_some() && end_proxy.is_none() {
            return Err(crate::ai_login::no_way_out());
        }
        let envoy_home = chat.as_ref().map(|c| c.join("home"));
        let share = match share_for(home, humans, conv, key) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("vilago: no share folder for {}: {e:#}", key.human.0);
                None
            }
        };
        // Its handles' paths, held while the sandbox is built below.
        let held_at = own_turn
            .as_ref()
            .map(|a| a.dir.fd_path())
            .or_else(|| held.as_ref().map(|h| h.fd_path()));
        let apart_at = apart.as_ref().map(|a| a.dir.fd_path());
        // **Cut down** (#1133): only a turn for another in its own folder;
        // one in a group with a visitor has no workspace already.
        let closed = cut && apart.is_some();
        let sb = cli_sandbox(CliGrants {
            home,
            key,
            requester,
            cli,
            ws: &ws,
            room: &room,
            tmp: &tmp,
            own: own.is_some(),
            reduced,
            visitor,
            envoy,
            held: held_at.as_deref(),
            envoy_home: envoy_home.as_deref(),
            apart: apart_at.as_deref(),
            closed,
            run_cfg: &run_cfg,
            sockdir: &sockdir,
            ptr: ptr.path(),
            bin_dirs: &bin_dirs,
            shims: &shims,
            skills_plugin: &skills_plugin,
            share: share.as_deref(),
            writes_share,
            private: crate::turn_spawned::private_here(humans, conv, key),
            lease: end_proxy.as_ref(),
            resolvers: &vilago_tools::RESOLVERS,
            toolchains: &toolchains,
        })?
        .build()?;

        let spawned = SpawnedCli {
            bin,
            // Its own folder in a group with a visitor (F5), and on a turn
            // cut down (#1133): the workspace isn't granted there, so it
            // isn't where the CLI starts.
            ws: own
                .clone()
                .or_else(|| apart.as_ref().filter(|_| closed).map(|a| a.path.clone()))
                .unwrap_or_else(|| ws.clone()),
            cfg: run_cfg.clone(),
            tmp: run_tmp.clone(),
            tmp_dir: run_tmp_dir.clone(),
            // Its own folder, on a ring note's turn (#1023), and in a group
            // with a visitor (F5).
            home_dir: if let Some(o) = &own {
                Some(o.clone())
            } else if reduced {
                // `ring/`, or its own on one someone else sent (#1928).
                Some(
                    own_turn
                        .as_ref()
                        .map_or_else(|| ring.clone(), |a| a.path.clone()),
                )
            } else if let Some(a) = &apart {
                // Its own folder, on a turn for another (#1168).
                Some(a.path.clone())
            } else {
                chat.as_ref().map(|c| c.join("home"))
            },
            throwaway: throwaway.clone(),
            model,
            effort: who.effort.clone(),
            // **The shims first** (#895), so `mxr` is ours whatever else is
            // installed; the real mxr is under `captools`, granted to no turn.
            path: spawned_path(&shims, &vilago_tools::toolchain_path(&toolchains), envoy),
            environment,
            sandbox: sb,
            ceiling: phase.ceiling(),
            stop: crate::turn::TURN_STOP.try_with(Clone::clone).ok().flatten(),
            fork,
            rate: crate::turn::RATE_SEEN.try_with(Clone::clone).ok().flatten(),
        };
        // **Both spawned CLIs end their own process when the turn is stopped**
        // (#1296): Claude Code's `say` sees the token between slices of its
        // wait (step 1), and Codex's run is ended by the wait that owns it,
        // in `vilago_core::child` (step 1b). **Matched, not assumed**
        // (deploy's review of #1311, N6): a new CLI has to say how its turn
        // ends, or leave its token unset, which runs the turn to its end.
        if let Some(stop) = &spawned.stop {
            match cli {
                Cli::Claude | Cli::Codex => stop.set_mode(vilago_core::stop::Mode::EndsItself),
            }
        }
        // Everything above is the harness's: the workspace, the confinement, the
        // tool socket. Running the model is the runtime's, and this is the only
        // place that knows which runtime it is.
        let runtime: std::sync::Arc<dyn vilago_core::Runtime + Send + Sync> = match cli {
            Cli::Claude => std::sync::Arc::new(ClaudeCode {
                cli: spawned,
                sock: endpoint,
                sockdir: sockdir.clone(),
                ptr: ptr.clone(),
                requester: requester.clone(),
                unattended,
                native_tools: phase.native_tools_with(reduced, envoy, visitor),
                oauth_token,
                tools_served: tools_seen.clone(),
            }),
            Cli::Codex => std::sync::Arc::new(Codex {
                // Before `spawned` is moved: when its thread compacts (#2187).
                compact_at: crate::codex::compact_at_for(window, spawned.model.as_deref()),
                cli: spawned,
                native_tools: phase.native_tools_with(reduced, envoy, visitor),
                // The same pointer and the same bridge Claude's per-process
                // `--mcp-config` names (`ClaudeCode::hold`); codex takes them as
                // `-c` overrides rather than a file. A `cfg/mcp.json` was written
                // here on every turn and read by nothing (#586).
                sock: pointer.clone(),
                bridge: std::env::current_exe()?,
            }),
        };
        Ok(Started {
            fresh: reduced || quiet || own.is_some() || apart.is_some(),
            runtime,
            tools_seen,
            tool_prints,
            cfg,
            end_server,
            end_browsers,
            end_pointers: EndPointers {
                pointer,
                _folder: ptr,
            },
            end_shims,
            end_daemon,
            end_proxy,
            end_memory,
        })
    }
}

/// **Who an agent is to git, and when it carries a credential.**
#[cfg(test)]
mod credentials {
    use super::*;
    use crate::prompt::credential_note;
    use vilago_core::display_for;

    fn home() -> std::path::PathBuf {
        vilago_core::test_support::scratch("vilagocred")
    }

    fn with_token(h: &std::path::Path) {
        let d = vilago_core::secrets::shared_dir(h);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("github"), "ghp_the_secret\n").unwrap();
    }

    fn reg() -> vilago_core::Humans {
        vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .at("j1@blaze.org")
            .build()
    }

    fn env_of(h: &std::path::Path, r: Requester) -> std::collections::BTreeMap<String, String> {
        command_env(h, &InstanceKey::new("yuki", "j1"), &reg(), &r)
            .into_iter()
            .collect()
    }

    /// So `git log` and the board name the same party. A default an agent can
    /// override, not a guarantee -- but the two agree when nobody is trying to
    /// make them disagree.
    #[test]
    fn identity_is_the_name_the_room_shows_and_the_address_it_writes_from() {
        let e = env_of(&home(), Requester::Owner);
        assert_eq!(e.get("GIT_AUTHOR_NAME").unwrap(), &display_for("j1"));
        assert_eq!(e.get("GIT_AUTHOR_EMAIL").unwrap(), "j1@blaze.org");
        assert_eq!(e.get("GIT_COMMITTER_NAME").unwrap(), &display_for("j1"));
    }

    /// Identity always, credential only sometimes. An agent that can commit but
    /// not push is a usable state -- it can write a branch and say what it did.
    #[test]
    fn identity_is_carried_even_with_no_credential_configured() {
        let e = env_of(&home(), Requester::Owner);
        assert!(e.contains_key("GIT_AUTHOR_NAME"));
        assert!(!e.contains_key("GH_TOKEN"), "nothing to carry");
    }

    /// **The decision this issue turned on.** `run` stays open to everyone --
    /// having code written and tested is most of its value. The CREDENTIAL does
    /// not travel on a turn somebody else triggered, because a push under the
    /// owner's account asked for by another party is the invocation ADR 0001 §7
    /// gates, and there is no approval surface yet.
    #[test]
    fn a_credential_travels_on_the_owners_turn_and_no_other() {
        let h = home();
        with_token(&h);

        let owner = env_of(&h, Requester::Owner);
        assert_eq!(owner.get("GH_TOKEN").unwrap(), "ghp_the_secret");
        assert_eq!(owner.get("GITHUB_TOKEN").unwrap(), "ghp_the_secret");
        assert!(owner.contains_key("GIT_CONFIG_VALUE_0"), "and git can push");

        for r in [
            Requester::Other {
                address: "someone@else.org".into(),
                party: None,
            },
            Requester::System,
        ] {
            let e = env_of(&h, r.clone());
            assert!(!e.contains_key("GH_TOKEN"), "{r:?} carried a credential");
            assert!(!e.contains_key("GITHUB_TOKEN"), "{r:?}");
            assert!(!e.contains_key("GIT_CONFIG_VALUE_0"), "{r:?}");
            assert!(
                e.contains_key("GIT_AUTHOR_NAME"),
                "identity is not the thing being withheld"
            );
        }
    }

    /// The token must not reach a command line, where it would sit in `/proc`
    /// for anything that can read the process table -- which, under `run`'s
    /// grants, is every other agent. The helper reads it from the environment
    /// at use time instead.
    #[test]
    fn the_credential_helper_names_the_variable_rather_than_the_value() {
        let h = home();
        with_token(&h);
        let helper = env_of(&h, Requester::Owner)
            .get("GIT_CONFIG_VALUE_0")
            .cloned()
            .unwrap();
        assert!(!helper.contains("ghp_the_secret"), "{helper}");
        assert!(helper.contains("$GH_TOKEN"), "{helper}");
        assert!(
            helper.contains("username="),
            "a helper with no username makes git prompt, which hangs the turn"
        );
    }

    /// The turn `r` started in j1's one-to-one with Yuki, or in a group.
    fn reach(r: &Requester, place: vilago_core::ponto::Place) -> vilago_core::ponto::Turn {
        use vilago_core::ponto::StartedBy;
        vilago_core::ponto::Turn {
            agent: InstanceKey::new("yuki", "j1"),
            started_by: match r {
                Requester::Owner => StartedBy::TheirPerson,
                Requester::Other { .. } => StartedBy::SomebodyElse,
                Requester::System => StartedBy::Nobody,
            },
            envoy: false,
            place,
            unattended: false,
        }
    }

    fn note(h: &std::path::Path, r: Requester) -> Option<String> {
        credential_note(
            h,
            &InstanceKey::new("yuki", "j1"),
            &r,
            &reach(&r, vilago_core::ponto::Place::TheirOneToOne),
            &vilago_core::Grant::Everything,
        )
    }

    /// The cost of withholding, paid down: without this the only signal is an
    /// authentication failure, which reads as a broken token rather than a rule
    /// and which an agent will reasonably retry.
    #[test]
    fn an_agent_is_told_up_front_when_its_turn_carries_no_credential() {
        let h = home();
        with_token(&h);
        assert!(note(&h, Requester::Owner).is_none());
        let n = note(
            &h,
            Requester::Other {
                address: "x@y.org".into(),
                party: None,
            },
        )
        .unwrap();
        assert!(n.contains("x@y.org"), "{n}");
        assert!(n.contains("cannot push"), "{n}");
        assert!(n.contains("rather than retrying"), "{n}");
        assert!(!n.contains("ghp_the_secret"), "the note must not carry it");
        // **Nor in a group with a visitor** (#971 R3), on Yuki's own turn,
        // as `command_env` is given it (#1517).
        let n = credential_note(
            &h,
            &InstanceKey::new("yuki", "j1"),
            &Requester::Owner,
            &reach(
                &Requester::Owner,
                vilago_core::ponto::Place::Group { visitor: true },
            ),
            &vilago_core::Grant::Everything,
        )
        .expect("a visitor is here");
        assert!(n.contains("A visitor is in this group"), "{n}");
        assert!(n.contains("cannot push"), "{n}");
    }

    /// **MEASURED 2026-09-16.** j1 was asked to clone a repository, got
    /// `could not read Username for 'https://github.com'`, checked properly --
    /// `git --version`, `curl https://github.com` = 200,
    /// `api.github.com/repos/...` = 404 -- and concluded "the repo is the
    /// problem". Every step right except the last: GitHub answers 404 rather
    /// than 403 for a private repository when it cannot see who is asking, so
    /// that private names do not leak. The repository existed and was private.
    ///
    /// An agent cannot tell absence from concealment without being told which
    /// of the two situations it is in.
    #[test]
    fn an_agent_with_no_credential_is_told_that_private_looks_like_absent() {
        let n = note(&home(), Requester::Owner).unwrap();
        assert!(n.contains("404"), "the number it will actually see: {n}");
        assert!(n.contains("private"), "{n}");
        assert!(
            n.contains("not that it does not exist"),
            "the wrong conclusion has to be named: {n}"
        );
    }

    /// An agent that was never granted `run` cannot reach GitHub at all, so
    /// this would be a paragraph in every one of its turns about something it
    /// cannot do. scout is exactly that agent.
    #[test]
    fn an_agent_that_cannot_run_anything_is_told_nothing_about_credentials() {
        let h = home();
        let key = InstanceKey::new("yuki", "j1");
        let no_run = vilago_core::Grant::Only(vec!["read_file".into(), "task_act".into()]);
        let one_to_one = vilago_core::ponto::Place::TheirOneToOne;
        assert!(credential_note(
            &h,
            &key,
            &Requester::Owner,
            &reach(&Requester::Owner, one_to_one),
            &no_run
        )
        .is_none());
        with_token(&h);
        let x = Requester::Other {
            address: "x@y.org".into(),
            party: None,
        };
        assert!(credential_note(&h, &key, &x, &reach(&x, one_to_one), &no_run).is_none());
    }

    /// An instance's own credential wins over the shared one, which is the
    /// property that keeps one-token-for-now from being a one-way door: the
    /// split is more files, not a change here.
    #[test]
    fn an_instances_own_credential_is_preferred_without_changing_this_code() {
        let h = home();
        with_token(&h);
        let key = InstanceKey::new("yuki", "j1");
        let d = vilago_core::secrets::dir_for(&h, &key);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("github"), "ghp_just_j1\n").unwrap();

        let e: std::collections::BTreeMap<_, _> = command_env(&h, &key, &reg(), &Requester::Owner)
            .into_iter()
            .collect();
        assert_eq!(e.get("GH_TOKEN").unwrap(), "ghp_just_j1");
    }
}

/// **An agent's agent-browser starts Chrome through the launcher, in the
/// container only** (#1067). On a host, Chrome keeps its own sandbox and
/// agent-browser starts it directly. The variable can't be set in this
/// process, whose tests run in parallel threads, so each case runs in a
/// child copy of this binary.
#[cfg(test)]
mod chrome_through_the_launcher {
    use super::*;
    use crate::reauth::IN_CONTAINER;

    /// A spawned CLI with `environment`, built and never run.
    fn a_cli(environment: Vec<(String, String)>) -> SpawnedCli {
        SpawnedCli {
            bin: "/bin/claude".into(),
            ws: "/ws".into(),
            cfg: "/cfg".into(),
            tmp: "/tmp/x".into(),
            tmp_dir: None,
            home_dir: None,
            throwaway: None,
            model: None,
            effort: None,
            path: "/usr/bin".into(),
            environment,
            sandbox: vilago_sandbox::Sandbox::new().build().expect("a sandbox"),
            ceiling: std::time::Duration::from_secs(60),
            stop: None,
            rate: None,
            fork: false,
        }
    }

    /// **Each turn's tool pointer is in a folder of its own** (#1149),
    /// outside the agent's socket folder, which every turn of the agent is
    /// granted: the pointer holds the turn's secret. Two turns of one agent
    /// get two folders, and the sockets stay in the socket folder.
    #[test]
    fn each_turns_tool_pointer_is_in_a_folder_of_its_own() {
        let home = vilago_core::test_support::scratch("ptr-own");
        let key = vilago_core::InstanceKey::new("yuki", "j1");
        let conv = vilago_core::ConvId("d:yuki".into());
        let a = Place::make(&home, &key, &conv, false).unwrap();
        let b = Place::make(&home, &key, &conv, false).unwrap();
        let sock = home.join("sock").join("yuki").join("j1");
        let ptr = home.join("ptr").join("yuki").join("j1");
        for p in [&a, &b] {
            assert!(
                p.endpoint.path.starts_with(&sock),
                "{}",
                p.endpoint.path.display()
            );
            assert!(
                !p.pointer.starts_with(home.join("sock")),
                "a pointer in the socket folder: {}",
                p.pointer.display()
            );
            assert!(p.pointer.starts_with(&ptr), "{}", p.pointer.display());
            assert!(p.pointer.exists(), "{}", p.pointer.display());
        }
        assert_ne!(
            a.pointer.parent(),
            b.pointer.parent(),
            "two turns share a pointer folder"
        );
    }

    /// **A previous run's pointer folders are cleared at boot** (#1149): its
    /// held processes ended with it, so nothing reads them, and each pointer
    /// in them holds a secret.
    #[test]
    fn a_previous_runs_pointer_folders_are_cleared_at_boot() {
        let home = vilago_core::test_support::scratch("ptr-boot");
        let left = home.join("ptr").join("yuki").join("j1").join("0badf00d");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::write(left.join("held-0badf00d.current"), "/x.sock\nsecret\n").unwrap();
        // **And the pointers an older build kept beside the sockets**
        // (#1180's review, M4); a socket's own file stays.
        let sock = home.join("sock").join("yuki").join("j1");
        std::fs::create_dir_all(&sock).unwrap();
        let older = sock.join("j1-0badf00d.current");
        std::fs::write(&older, "/x.sock\nsecret\n").unwrap();
        std::fs::write(sock.join("j1-0badf00d.sock"), "").unwrap();
        clear_pointer_folders(&home);
        assert!(!home.join("ptr").exists());
        assert!(!older.exists(), "an older build's pointer in sock/");
        assert!(sock.join("j1-0badf00d.sock").exists(), "a socket's file");
    }

    /// **The boot sweep follows no link out of `sock/`** (#1180's review,
    /// its follow-ups): a link at a person's or an agent's place there is
    /// passed over, and nothing it points at is touched.
    #[test]
    fn the_boot_sweep_follows_no_link_out_of_sock() {
        let home = vilago_core::test_support::scratch("ptr-boot-links");
        let outside = vilago_core::test_support::scratch("ptr-boot-outside");
        std::fs::create_dir_all(outside.join("a1")).unwrap();
        let theirs = outside.join("a1").join("kept.current");
        std::fs::write(&theirs, "kept").unwrap();
        let sock = home.join("sock");
        std::fs::create_dir_all(sock.join("yuki")).unwrap();
        // At a person's place, and at an agent's.
        std::os::unix::fs::symlink(&outside, sock.join("eve")).unwrap();
        std::os::unix::fs::symlink(outside.join("a1"), sock.join("yuki").join("j9")).unwrap();
        clear_pointer_folders(&home);
        assert!(theirs.exists(), "the sweep followed a link out of sock/");
    }

    /// **An agent's `.tmp` that isn't a folder is moved aside, and the turn
    /// goes on** (deploy's review of #1220): a dangling link there, or a file,
    /// failed every later spawned turn of that agent.
    #[test]
    fn a_tmp_that_isnt_a_folder_is_moved_aside_for_the_turn() {
        for (tag, plant) in [("dangling", true), ("file", false)] {
            let home = vilago_core::test_support::scratch(&format!("tmp-aside-{tag}"));
            let key = vilago_core::InstanceKey::new("yuki", "j1");
            let conv = vilago_core::ConvId("d:yuki".into());
            let ws = instance_dir(&home, &key).join("workspace");
            std::fs::create_dir_all(&ws).unwrap();
            if plant {
                std::os::unix::fs::symlink(home.join("gone"), ws.join(".tmp")).unwrap();
            } else {
                std::fs::write(ws.join(".tmp"), "the agent's").unwrap();
            }
            let place = Place::make(&home, &key, &conv, false);
            assert!(place.is_ok(), "{tag}: {:#}", place.err().unwrap());
            assert!(ws.join(".tmp").is_dir(), "{tag}");
            let aside = std::fs::read_dir(&ws)
                .unwrap()
                .flatten()
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with(".tmp.not-a-folder-")
                })
                .count();
            assert_eq!(aside, 1, "{tag}");
        }
    }

    /// **A pointer folder goes when its last holder lets it go** (#1149;
    /// #1180's review, M3): not while a process started in it still holds
    /// it, since its sandbox was granted that folder and a folder made again
    /// wouldn't be.
    #[test]
    fn a_pointer_folder_goes_with_its_last_holder() {
        let home = vilago_core::test_support::scratch("ptr-last");
        let key = vilago_core::InstanceKey::new("yuki", "j1");
        let conv = vilago_core::ConvId("d:yuki".into());
        let place = Place::make(&home, &key, &conv, false).unwrap();
        let dir = place.ptr.path().to_path_buf();
        let held = place.ptr.clone();
        drop(place);
        assert!(dir.exists(), "gone while a process held it");
        drop(held);
        assert!(!dir.exists(), "still there after its last holder");
    }

    /// **`serve` clears the pointer folders before anything it awaits**
    /// (#1149; #1180's review, M3), so before any turn of the run: boot is
    /// the first thing `run_inner` does, and in boot (#1696) no step before
    /// the one that clears them awaits, nor does that one.
    #[test]
    fn serve_clears_the_pointer_folders_before_any_turn() {
        // **Code, not a comment** (#1180's review, its follow-ups): a call
        // commented out mustn't pass.
        let code = |src: &str| -> String {
            src.lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let (serve, boot) = (
            code(include_str!("serve.rs")),
            code(include_str!("boot.rs")),
        );
        let run = serve
            .find("pub(crate) async fn run_inner(")
            .expect("serve's boot");
        let booted = serve[run..]
            .find("crate::boot::boot(home, announce_pending).await?;")
            .expect("run_inner no longer boots first");
        assert!(
            !serve[run..run + booted].contains(".await"),
            "serve awaits something before it boots"
        );
        fn body<'a>(src: &'a str, head: &str) -> &'a str {
            src.split_once(head)
                .and_then(|(_, rest)| rest.split_once("\n}\n"))
                .map(|(b, _)| b)
                .unwrap_or_else(|| panic!("{head} moved; this test is now blind"))
        }
        let swept = body(&boot, "fn sweep_what_the_last_run_left(");
        assert!(
            swept.contains("crate::turn_spawned::clear_pointer_folders(home);"),
            "serve no longer clears the pointer folders at boot"
        );
        assert!(
            !swept.contains(".await"),
            "boot awaits before it clears them"
        );
        let steps = body(&boot, "pub(crate) async fn boot(");
        let clear = steps
            .find("sweep_what_the_last_run_left(home);")
            .expect("boot no longer sweeps what the last run left");
        assert!(
            !steps[..clear].contains(".await"),
            "boot awaits something before it clears the pointer folders"
        );
    }

    /// What a held Claude process started with `environment` was built from.
    fn held_from(environment: Vec<(String, String)>) -> String {
        ClaudeCode {
            cli: a_cli(environment),
            sock: vilago_mcp::Endpoint {
                path: "/run/vilago/this-turn.sock".into(),
                secret: "0123456789abcdef".into(),
            },
            sockdir: "/run/vilago".into(),
            ptr: PointerFolder::under(&vilago_core::test_support::scratch_root()),
            requester: vilago_tools::Requester::Owner,
            unattended: false,
            native_tools: None,
            oauth_token: None,
            tools_served: String::new(),
        }
        .built_from("the rules")
    }

    /// The browser session a process spawned with `environment` gets.
    fn session_of(environment: Vec<(String, String)>) -> Option<String> {
        a_cli(environment)
            .command("CLAUDE_CONFIG_DIR", Vec::new(), None)
            .get_envs()
            .find(|(k, _)| *k == "AGENT_BROWSER_SESSION")
            .and_then(|(_, v)| v)
            .map(|v| v.to_string_lossy().into_owned())
    }

    fn in_a_child(value: Option<&str>) {
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "spawn_place::chrome_through_the_launcher::follows_this_process",
            "--ignored",
            "--test-threads=1",
        ]);
        match value {
            Some(v) => cmd.env(IN_CONTAINER, v),
            None => cmd.env_remove(IN_CONTAINER),
        };
        let out = cmd.output().unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{said}");
        assert!(said.contains("1 passed"), "the child ran no test: {said}");
    }

    #[test]
    fn in_the_container_agent_browser_starts_the_launcher() {
        in_a_child(Some("1"));
    }

    #[test]
    fn on_a_host_agent_browser_starts_chrome_itself() {
        in_a_child(None);
    }

    /// Run by the two above.
    #[test]
    #[ignore = "run by the two tests above, in a child process"]
    fn follows_this_process() {
        let reg = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .build();
        let home = vilago_core::test_support::scratch("chrome-env");
        let env: std::collections::BTreeMap<_, _> = command_env(
            &home,
            &InstanceKey::new("yuki", "j1"),
            &reg,
            &Requester::Owner,
        )
        .into_iter()
        .collect();
        assert_eq!(
            env.get("AGENT_BROWSER_EXECUTABLE_PATH"),
            None,
            "command_env feeds `run` too, whose sandbox can't reach the shim"
        );
        let cli: std::collections::BTreeMap<_, _> = cli_env(
            &home,
            &InstanceKey::new("yuki", "j1"),
            &reg,
            &Requester::Owner,
        )
        .into_iter()
        .collect();
        let expected = match crate::reauth::Isolation::here() {
            crate::reauth::Isolation::Container => Some(
                crate::cli::chrome_shim(&home)
                    .to_string_lossy()
                    .into_owned(),
            ),
            crate::reauth::Isolation::Namespaces => None,
        };
        assert_eq!(
            cli.get("AGENT_BROWSER_EXECUTABLE_PATH").cloned(),
            expected,
            "the spawned CLI's own shell"
        );
        assert_eq!(
            cli.get("AGENT_BROWSER_ARGS"),
            None,
            "Chrome's flags are the launcher's, never the environment's"
        );
        // **One agent-browser per CLI process** (#1110 LLD §4.2), in the
        // container only, and never for `run`. Its session is minted as each
        // process is spawned, never in the environment a held process is
        // built from: a nonce there made every turn's `built_from` differ,
        // so the held process was ended and a new one started every turn
        // (#1146; deploy's finding, 2026-10-22).
        let turn = || {
            cli_env(
                &home,
                &InstanceKey::new("yuki", "j1"),
                &reg,
                &Requester::Owner,
            )
        };
        assert_eq!(
            held_from(turn()),
            held_from(turn()),
            "two turns of one agent, one held process"
        );
        // Two processes from one environment, as two held processes of one
        // agent are.
        let one = turn();
        let (first, second) = (session_of(one.clone()), session_of(one));
        match crate::reauth::Isolation::here() {
            crate::reauth::Isolation::Container => {
                let s = first.expect("a session in the container");
                assert!(s.starts_with("vilago-") && s.len() == 15, "{s}");
                assert_ne!(Some(s), second, "a new session per CLI process");
                assert_eq!(
                    cli.get("AGENT_BROWSER_IDLE_TIMEOUT_MS").map(String::as_str),
                    Some("600000")
                );
            }
            crate::reauth::Isolation::Namespaces => {
                assert_eq!((first, second), (None, None))
            }
        }
        assert_eq!(
            env.get("AGENT_BROWSER_SESSION"),
            None,
            "command_env feeds `run` too"
        );
        // **An envoy's CLI gets no browser** (#971 PR 3a), in the container
        // too, where an agent's does.
        let mut reg = reg;
        reg.add_instance(&vilago_core::HumanId("yuki".into()), "e1", 9, "e1@x");
        reg.set_instance_kind(
            &InstanceKey::new("yuki", "e1"),
            vilago_core::AgentKind::Envoy,
        );
        let envoy: std::collections::BTreeMap<_, _> = cli_env(
            &home,
            &InstanceKey::new("yuki", "e1"),
            &reg,
            &Requester::Owner,
        )
        .into_iter()
        .collect();
        assert_eq!(envoy.get("AGENT_BROWSER_EXECUTABLE_PATH"), None, "an envoy");
        assert_eq!(envoy.get("AGENT_BROWSER_SESSION"), None, "an envoy");
        assert_eq!(
            session_of(envoy.into_iter().collect()),
            None,
            "an envoy's process"
        );
    }

    /// **A visit's folders go when its group's last visit ends, and at boot**
    /// (#971 R3, F5; deploy's review): a group's alone, or every one.
    #[test]
    fn visit_folders_are_removed_for_their_group_or_all() {
        let home = vilago_core::test_support::scratch("visit-folders");
        let reg = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .agent("j2")
            .build();
        let made = |group: &str| -> Vec<PathBuf> {
            reg.instances
                .iter()
                .map(|i| {
                    let d = visiting_folder(&home, &i.key(), &vilago_core::ConvId(group.into()))
                        .join(".tmp");
                    std::fs::create_dir_all(&d).unwrap();
                    d
                })
                .collect()
        };
        let (crew, hikes) = (made("crew"), made("hikes"));
        assert_eq!(crew.len(), 2, "the premise: two agents");
        remove_visiting(&home, &reg, Some("crew"));
        assert!(crew.iter().all(|d| !d.exists()), "crew's were left");
        assert!(hikes.iter().all(|d| d.exists()), "hikes' were taken");
        remove_visiting(&home, &reg, None);
        assert!(hikes.iter().all(|d| !d.exists()), "at boot, every one");
    }

    /// **Claude's own notes load where the share folder opens, on the
    /// person's own turns** (#1938; Yuki, 2026-11-23; #971 R2): one
    /// `MEMORY.md` per agent is read in every chat, so it loads only where
    /// nobody but Yuki and his own agents is. On in his one-to-one with j1, and
    /// in a group of Yuki, j1 and j2. Off in a group with Bob, with a visitor,
    /// or with Yuki's envoy; in Bob's direct chat with j1; on a turn in Yuki's
    /// personal group that he didn't ask for, and a ring note's; and on an
    /// envoy's. **The verdict can't drift:** on Yuki's own turns, auto memory
    /// is on exactly where `share_for` opens the folder. Each group's verdict
    /// is made as the room's read makes it (`InRoom::from_view`), from its
    /// members through `share_opens`. So a group someone joins is read with
    /// them in it on its next turn, and runs without the notes; a turn already
    /// holding the folder there is stopped by `on_members_changed`.
    #[test]
    fn auto_memory_loads_where_the_share_folder_opens_on_the_persons_own_turns() {
        use crate::dc::ContactId;
        use crate::rooms::Member;
        const YUKI: &str = "A1A1A1";
        const J1: &str = "B2B2B2";
        const J2: &str = "C3C3C3";
        const E1: &str = "D4D4D4";
        const BOB: &str = "E5E5E5";
        let home = vilago_core::test_support::scratch("auto-memory");
        let mut reg = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .at("yuki@example.org")
            .key(YUKI)
            .agent("j1")
            .at("j1@example.org")
            .key(J1)
            .agent("j2")
            .at("j2@example.org")
            .key(J2)
            .agent("e1")
            .at("e1@example.org")
            .key(E1)
            .person("bob")
            .at("bob@example.org")
            .key(BOB)
            .build();
        let (j1, e1) = (
            InstanceKey::new("yuki", "j1"),
            InstanceKey::new("yuki", "e1"),
        );
        reg.set_instance_kind(&e1, vilago_core::AgentKind::Envoy);
        let inst = |k: &InstanceKey| {
            reg.instances
                .iter()
                .find(|i| i.key() == *k)
                .unwrap()
                .clone()
        };
        let m = |id: u32, key: Option<&str>| Member {
            id: ContactId::new(id),
            addr: format!("{id}@example.org"),
            key: key.map(String::from),
        };
        // SELF is the agent whose account read the members.
        let me = || m(1, None);
        let yuki = || m(10, Some(YUKI));
        let bob = Requester::Other {
            address: "bob@example.org".into(),
            party: Some(vilago_core::Party::Human {
                human: vilago_core::HumanId("bob".into()),
            }),
        };
        let one_to_one = reg.seat_of(&j1).expect("j1's seat");
        let bobs_chat = ConvId::direct("j1@example.org", "bob@example.org");
        let group = ConvId("g".into());
        /// One chat, a turn in it, and whether the notes load.
        struct Case<'a> {
            what: &'a str,
            key: &'a InstanceKey,
            conv: &'a ConvId,
            /// Its members as the agent's account read them; `None` for a
            /// direct chat.
            members: Option<Vec<Member>>,
            requester: Requester,
            /// A ring note's, or a visitor group's, bare environment.
            bare: bool,
            on: bool,
        }
        let personal = || Some(vec![me(), yuki(), m(11, Some(J2))]);
        fn case<'a>(
            what: &'a str,
            key: &'a InstanceKey,
            conv: &'a ConvId,
            members: Option<Vec<Member>>,
            requester: Requester,
            bare: bool,
            on: bool,
        ) -> Case<'a> {
            Case {
                what,
                key,
                conv,
                members,
                requester,
                bare,
                on,
            }
        }
        let cases = [
            case(
                "Yuki's one-to-one with j1",
                &j1,
                &one_to_one,
                None,
                Requester::Owner,
                false,
                true,
            ),
            case(
                "a group of Yuki, j1 and j2",
                &j1,
                &group,
                personal(),
                Requester::Owner,
                false,
                true,
            ),
            case(
                "a group of Yuki, Bob and j1",
                &j1,
                &group,
                Some(vec![me(), yuki(), m(12, Some(BOB))]),
                Requester::Owner,
                false,
                false,
            ),
            case(
                "a group of Yuki and j1 with a visitor",
                &j1,
                &group,
                Some(vec![me(), yuki(), m(13, None)]),
                Requester::Owner,
                true,
                false,
            ),
            case(
                "Yuki's personal group with his envoy e1 in it",
                &j1,
                &group,
                Some(vec![me(), yuki(), m(14, Some(E1))]),
                Requester::Owner,
                false,
                false,
            ),
            case(
                "Bob's direct chat with j1",
                &j1,
                &bobs_chat,
                None,
                bob.clone(),
                false,
                false,
            ),
            case(
                "a job nobody of Yuki's set, in his personal group",
                &j1,
                &group,
                personal(),
                Requester::System,
                false,
                false,
            ),
            case(
                "a ring note, in Yuki's personal group",
                &j1,
                &group,
                personal(),
                Requester::Owner,
                true,
                false,
            ),
            case(
                "e1's turn, in Yuki's personal group",
                &e1,
                &group,
                personal(),
                Requester::Owner,
                false,
                false,
            ),
        ];
        for Case {
            what,
            key,
            conv,
            members,
            requester,
            bare,
            on: want,
        } in cases
        {
            // **The room's verdict, as `InRoom::from_view` makes it.**
            let mut humans = reg.clone();
            let agent = inst(key);
            if !reg.is_envoy(key)
                && members
                    .as_deref()
                    .is_some_and(|ms| crate::turn_spawned::share_opens(&reg, &agent, ms))
            {
                humans.personal_here.insert((conv.clone(), key.clone()));
            }
            let on = !spawned_env(&home, key, &humans, &requester, bare, conv)
                .iter()
                .any(|(k, v)| k == "CLAUDE_CODE_DISABLE_AUTO_MEMORY" && v == "1");
            assert_eq!(on, want, "{what}");
            if requester == Requester::Owner && !bare {
                assert_eq!(
                    share_for(&home, &humans, conv, key).unwrap().is_some(),
                    on,
                    "{what}: the share folder and the notes disagree"
                );
            }
        }
    }

    /// **An envoy's turn** (#971 PR 3a, 3c): the web and its notes' file
    /// tools from its CLI; no credential, share folder or shims; auto-memory off. An agent's
    /// is as before.
    #[test]
    fn an_envoys_turn_has_no_credential_share_shims_or_auto_memory() {
        assert_eq!(
            Phase::Answer.native_tools_for(false, true),
            Some("WebSearch,WebFetch,Read,Write,Edit,Glob,Grep")
        );
        assert_eq!(
            Phase::Work {
                task: vilago_core::TaskId("t1".into()),
                handed_on: false,
                hops: 0,
                about: None,
            }
            .native_tools_for(false, true),
            Some("WebSearch,WebFetch,Read,Write,Edit,Glob,Grep")
        );
        assert_eq!(Phase::Answer.native_tools_for(true, true), Some(""));
        assert_eq!(Phase::Rows.native_tools_for(false, true), Some(""));
        assert_eq!(Phase::Answer.native_tools_for(false, false), None);

        let home = vilago_core::test_support::scratch("envoy-env");
        let mut reg = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .agent("e1")
            .build();
        let (j1, e1) = (
            InstanceKey::new("yuki", "j1"),
            InstanceKey::new("yuki", "e1"),
        );
        reg.set_instance_kind(&e1, vilago_core::AgentKind::Envoy);
        for k in [&j1, &e1] {
            let d = vilago_core::secrets::dir_for(&home, k);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("github"), "ghp_test").unwrap();
        }
        let env = |k: &InstanceKey| -> std::collections::BTreeMap<String, String> {
            spawned_env(
                &home,
                k,
                &reg,
                &Requester::Owner,
                false,
                &reg.seat_of(k).expect("a seat"),
            )
            .into_iter()
            .collect()
        };
        let (agent, envoy) = (env(&j1), env(&e1));
        // **No credential in a group with a visitor** (#971 R3), whoever asks.
        let there: std::collections::BTreeMap<String, String> = command_env(
            &home,
            &j1,
            &reg,
            &credential_requester(&Requester::Owner, true),
        )
        .into_iter()
        .collect();
        assert!(!there.contains_key("GH_TOKEN"), "{there:?}");
        let here: std::collections::BTreeMap<String, String> = command_env(
            &home,
            &j1,
            &reg,
            &credential_requester(&Requester::Owner, false),
        )
        .into_iter()
        .collect();
        assert!(here.contains_key("GH_TOKEN"), "{here:?}");
        assert!(
            agent.contains_key("GH_TOKEN"),
            "an agent keeps its credential"
        );
        assert!(!agent.contains_key("CLAUDE_CODE_DISABLE_AUTO_MEMORY"));
        assert!(!envoy.contains_key("GH_TOKEN"), "{envoy:?}");
        assert!(
            !envoy.keys().any(|k| k.starts_with("GIT_CONFIG")),
            "{envoy:?}"
        );
        assert_eq!(
            envoy
                .get("CLAUDE_CODE_DISABLE_AUTO_MEMORY")
                .map(String::as_str),
            Some("1")
        );

        let shims = home.join("shims");
        assert!(spawned_path(&shims, "/tc/bin", false).starts_with(&shims.display().to_string()));
        assert_eq!(spawned_path(&shims, "/tc/bin", true), "/tc/bin");

        for (k, want) in [(&j1, true), (&e1, false)] {
            let seat = reg.seat_of(k).expect("a seat");
            assert_eq!(
                share_for(&home, &reg, &seat, k).unwrap().is_some(),
                want,
                "{k}"
            );
        }
    }

    /// **A reduced turn's CLI keeps no shell to start a browser** (#1067;
    /// deploy's ask, for #1023's door). agent-browser is a command, and
    /// vilago serves no browser tool of its own. A ring note's reduced grant
    /// keeps a CLI's file tools at most, in every phase: for Claude a list
    /// with no `Bash`, for codex its shell taken away. Every phase is named,
    /// by an exhaustive match. That's the CLI's half. The other is
    /// the `run` tool, which a reduced turn keeps: it's off the network at
    /// ABI 10 and refused below (`vilago-tools`), and its sandbox grants
    /// neither the shims nor the vilago binary, so no Chrome starts there.
    #[test]
    fn a_reduced_turn_keeps_no_shell_to_start_a_browser() {
        let file_tools = ["Read", "Write", "Edit", "Glob", "Grep"];
        for phase in [
            Phase::Triage {
                alone: false,
                opening: false,
                answered: None,
            },
            Phase::Answer,
            Phase::Note,
            Phase::Capture,
            Phase::Rows,
            Phase::Work {
                task: vilago_core::TaskId("t1".into()),
                handed_on: false,
                hops: 0,
                about: None,
            },
            Phase::Check,
            Phase::NextStep { follows: vec![] },
            Phase::Connect { search: false },
            Phase::Connect { search: true },
            Phase::Quiet,
        ] {
            // A new phase doesn't compile until it's named here, and then it
            // belongs in the list above.
            let name = match &phase {
                Phase::Triage { .. } => "triage",
                Phase::Answer => "answer",
                Phase::Note => "note",
                Phase::Capture => "capture",
                Phase::Rows => "rows",
                Phase::Work { .. } => "work",
                Phase::Check => "check",
                Phase::NextStep { .. } => "next step",
                Phase::Connect { .. } => "connect",
                Phase::Quiet => "quiet",
            };
            let kept = phase
                .native_tools_for(true, false)
                .unwrap_or_else(|| panic!("{name}: a reduced turn names the tools it keeps"));
            for tool in kept.split(',').filter(|t| !t.is_empty()) {
                assert!(
                    file_tools.contains(&tool),
                    "{name} keeps {tool} on a reduced turn"
                );
            }
            assert_eq!(
                Cli::Codex.builtin_tools_args(Some(kept)),
                [
                    "--disable",
                    "shell_tool",
                    "--disable",
                    "multi_agent",
                    "-c",
                    "agents.enabled=false"
                ],
                "{name}"
            );
        }
        // **No tool a model is offered opens a browser, and none a ring
        // note may use** (#1110): `chrome_start` is the `chrome` shim's,
        // unlisted, and refused to a reduced turn.
        let registry = vilago_tools::Registry::standard();
        for name in registry.names() {
            assert!(
                !name.contains("browser") && !name.contains("chrome"),
                "a tool offered to a model opens a browser: {name}"
            );
        }
        for name in registry.unlisted_names() {
            if name.contains("browser") || name.contains("chrome") {
                assert!(
                    vilago_tools::REDUCED_REFUSES.contains(&name),
                    "a ring note may open a browser through {name}"
                );
            }
        }
    }
}

#[cfg(test)]
mod phase_bounds_the_cli {
    use super::*;

    /// **The skills a turn can read are not the skills a turn can write**
    /// (#405), and the plugin they live in is granted read-only. A source
    /// check, because seeding is in the spawn path and no unit test drives it;
    /// the mutation that turns it red is seeding into `cfg`, the read-write
    /// config dir. The needle is assembled so this test's text cannot match it.
    #[test]
    fn skills_are_seeded_into_the_read_only_plugin_not_the_config_dir() {
        let src = crate::source();
        let seed_into = ["skills::seed(&skills_", "plugin, "].concat();
        assert!(
            src.contains(&seed_into),
            "skills are no longer seeded into the plugin dir"
        );
        let from_cfg = ["skills::plugin_", "dir(&cfg)"].concat();
        assert!(
            src.contains(&from_cfg),
            "the plugin dir is no longer derived beside the config dir"
        );
        let grant = ["sb = sb.ro(skills_", "plugin);"].concat();
        assert!(
            src.contains(&grant),
            "the skills plugin is no longer granted READ-ONLY"
        );
        let rw = ["sb.rw(skills_", "plugin)"].concat();
        assert!(
            !src.contains(&rw),
            "the skills plugin is granted read-write"
        );

        let sweep = ["skills::remove_", "legacy(&cfg)"].concat();
        assert!(
            src.contains(&sweep),
            "the pre-#405 config-dir skills are no longer removed"
        );
    }

    /// **Built, never spawned and never applied.** These tests read the flag
    /// list; the sandbox is a field the struct requires and nothing here
    /// confines anything with it.
    fn runtime(native_tools: Option<&'static str>) -> Option<ClaudeCode> {
        Some(ClaudeCode {
            cli: SpawnedCli {
                bin: "/bin/claude".into(),
                ws: "/ws".into(),
                cfg: "/cfg".into(),
                tmp: "/tmp/x".into(),
                tmp_dir: None,
                home_dir: None,
                throwaway: None,
                model: None,
                effort: None,
                path: "/usr/bin".into(),
                environment: Vec::new(),
                sandbox: vilago_sandbox::Sandbox::new().build().ok()?,
                ceiling: std::time::Duration::from_secs(60),
                stop: None,
                rate: None,
                fork: false,
            },
            sock: vilago_mcp::Endpoint {
                path: "/run/vilago/this-turn.sock".into(),
                secret: "0123456789abcdef".into(),
            },
            sockdir: "/run/vilago".into(),
            ptr: PointerFolder::under(&vilago_core::test_support::scratch_root()),
            requester: vilago_tools::Requester::Owner,
            unattended: false,
            native_tools,
            oauth_token: None,
            tools_served: String::new(),
        })
    }

    /// **The real spawn leads its own process group** (#331), which is what
    /// lets `Live::end` reach the commands the CLI starts. The held-process
    /// tests spawn stand-ins with a group of their own, so without this a
    /// `command` that lost `process_group(0)` would leave all of them green.
    #[test]
    fn the_spawned_cli_leads_its_own_process_group() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-pgrp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        // Stands in for the CLI: ignores its flags and waits on stdin.
        let bin = d.join("claude");
        vilago_core::test_support::write_script(&bin, "#!/usr/bin/sh\nread x\n").unwrap();
        let mut sb = vilago_sandbox::Sandbox::new().ro(&d).ro("/usr").ro("/etc");
        if Path::new("/lib64").exists() {
            sb = sb.ro("/lib64");
        }
        let r = ClaudeCode {
            cli: SpawnedCli {
                bin: bin.clone(),
                ws: d.clone(),
                cfg: d.clone(),
                tmp: d.clone(),
                tmp_dir: None,
                home_dir: None,
                throwaway: None,
                model: None,
                effort: None,
                path: "/usr/bin".into(),
                environment: Vec::new(),
                sandbox: sb.build().expect("a ruleset"),
                ceiling: std::time::Duration::from_secs(60),
                stop: None,
                rate: None,
                fork: false,
            },
            sock: vilago_mcp::Endpoint {
                path: "/run/vilago/this-turn.sock".into(),
                secret: "0123456789abcdef".into(),
            },
            sockdir: "/run/vilago".into(),
            ptr: PointerFolder::under(&vilago_core::test_support::scratch_root()),
            requester: vilago_tools::Requester::Owner,
            unattended: false,
            native_tools: None,
            oauth_token: None,
            tools_served: String::new(),
        };
        let mut child = r
            .command("s1", false, &d.join("sys.txt"), &d.join("mcp.json"))
            .spawn()
            .expect("spawning the stand-in");
        let pid = child.id();
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        // After `(comm)`: state, ppid, pgrp.
        let pgrp: u32 = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().nth(2))
            .and_then(|g| g.parse().ok())
            .unwrap_or_else(|| panic!("no pgrp in {stat:?}"));
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(pgrp, pid, "the CLI leads its own group");
    }

    /// **Other tools, another process** (#589): a held Claude process reads
    /// its tool list once, at start, so one started with other tools is not
    /// reused -- a tool granted since would stay out of its list.
    #[test]
    fn the_tools_served_are_part_of_what_a_held_process_was_built_from() {
        let Some(mut r) = runtime(None) else { return };
        let before = r.built_from("the rules");
        r.tools_served = "another digest".into();
        assert_ne!(r.built_from("the rules"), before);
    }

    fn argv_of(native_tools: Option<&'static str>) -> Option<Vec<String>> {
        let r = runtime(native_tools)?;
        Some(r.argv(
            "s1",
            false,
            Path::new("/tmp/sys.txt"),
            Path::new("/cfg/mcp-abc.json"),
        ))
    }

    /// **The flag actually reaches the CLI.** MEASURED by a mutation: with
    /// `--tools` appended to the `Command` inline, deleting that line left the
    /// whole suite green -- and passing the flag is the entire fix for #227.
    #[test]
    fn a_phase_with_no_built_in_tools_says_so_on_the_command_line() {
        let Some(a) = argv_of(Some("")) else {
            eprintln!("skipping: landlock ABI too old to build a ruleset");
            return;
        };
        let i = a
            .iter()
            .position(|x| x == "--tools")
            .unwrap_or_else(|| panic!("--tools is on the command line: {a:?}"));
        assert_eq!(a[i + 1], "", "and it names the empty built-in set: {a:?}");
    }

    /// And a phase that keeps its tools passes nothing, rather than passing
    /// something that means "all of them" -- there is no such value to get
    /// wrong, and `default` would be a second way to spell the CLI's own.
    #[test]
    fn a_phase_that_keeps_its_tools_passes_no_flag_at_all() {
        let Some(a) = argv_of(None) else {
            eprintln!("skipping: landlock ABI too old to build a ruleset");
            return;
        };
        assert!(
            !a.iter().any(|x| x == "--tools"),
            "no --tools when the phase does not restrict: {a:?}"
        );
    }

    /// **Nothing that outlives a turn is offered** (#1302): `Monitor`, the
    /// scheduling tools, and the peer messaging that starts a turn in another
    /// held process, as one value, whatever else the phase keeps or drops.
    #[test]
    fn a_turn_is_offered_no_tool_that_outlives_it() {
        for tools in [None, Some("")] {
            let Some(a) = argv_of(tools) else {
                eprintln!("skipping: landlock ABI too old to build a ruleset");
                return;
            };
            let i = a
                .iter()
                .position(|x| x == "--disallowedTools")
                .unwrap_or_else(|| panic!("--disallowedTools is passed: {a:?}"));
            let mut named: Vec<&str> = a[i + 1].split(',').collect();
            named.sort_unstable();
            assert_eq!(
                named,
                [
                    "CronCreate",
                    "CronDelete",
                    "CronList",
                    "ListAgents",
                    "Monitor",
                    "ScheduleWakeup",
                    "SendMessage",
                    "Workflow"
                ],
                "{a:?}"
            );
        }
    }

    /// The flags that were already there are still there, so neither the
    /// extraction into `argv` nor the rebase onto #235 quietly dropped one.
    /// The last three are what make the process read messages instead of
    /// exiting after one, which is #235's whole change.
    #[test]
    fn the_flags_that_were_always_passed_are_still_passed() {
        let Some(a) = argv_of(None) else {
            eprintln!("skipping: landlock ABI too old to build a ruleset");
            return;
        };
        for flag in [
            "-p",
            "--session-id",
            "--append-system-prompt-file",
            "--permission-mode",
            "--strict-mcp-config",
            "--mcp-config",
            "--verbose",
            "--input-format",
            "--output-format",
        ] {
            assert!(a.iter().any(|x| x == flag), "{flag} survived: {a:?}");
        }
        assert!(
            a.iter().any(|x| x == "bypassPermissions"),
            "and the mode it takes: {a:?}"
        );
        assert_eq!(
            a.iter().filter(|x| *x == "stream-json").count(),
            2,
            "both the input and the output format: {a:?}"
        );
    }

    /// **The real `Command` carries the flag, not just `argv`.**
    ///
    /// MEASURED by a mutation: with `hold` assembling its own flag list,
    /// dropping `--tools` from it left every other test here green, because
    /// they all read `argv` and nothing read the `Command` that gets spawned.
    #[test]
    fn the_command_that_gets_spawned_carries_the_tool_bound() {
        let Some(r) = runtime(Some("")) else {
            eprintln!("skipping: landlock ABI too old to build a ruleset");
            return;
        };
        let cmd = r.command(
            "s1",
            false,
            Path::new("/tmp/sys.txt"),
            Path::new("/cfg/mcp-abc.json"),
        );
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let i = args
            .iter()
            .position(|x| x == "--tools")
            .unwrap_or_else(|| panic!("--tools reached the Command: {args:?}"));
        assert_eq!(args[i + 1], "", "{args:?}");
        // And the command is the one `argv` describes, rather than a second
        // list that happens to agree today.
        assert_eq!(
            args,
            r.argv(
                "s1",
                false,
                Path::new("/tmp/sys.txt"),
                Path::new("/cfg/mcp-abc.json")
            ),
            "the spawned command is argv verbatim"
        );
    }

    /// **A phase change recycles the held process.** Two runtimes that differ
    /// only in their tool bound must not look interchangeable to the recycle
    /// check, or a process started for one phase could answer for another.
    #[test]
    fn a_different_tool_bound_is_a_different_process() {
        let (Some(open), Some(shut)) = (runtime(None), runtime(Some(""))) else {
            eprintln!("skipping: landlock ABI too old to build a ruleset");
            return;
        };
        assert_ne!(
            open.built_from("same system prompt"),
            shut.built_from("same system prompt")
        );
    }

    /// **Every bare token on the command line is the value of the flag before
    /// it**, which is what keeps `--tools` from eating anything.
    ///
    /// `--tools` is variadic: it consumes following tokens until one begins
    /// with `-`. Today the only thing after it is `--effort <level>`, so the
    /// list ends immediately. Raised in review on #240, where the point was
    /// that this is an ORDERING property nothing enforced.
    ///
    /// Stated as "no token stands alone" rather than "the token after the
    /// tool list is a flag", because the narrow version missed the case that
    /// actually matters. A mutation appending a bare value at the END of
    /// `argv` passed it: that value is not swallowed by `--tools` -- `--effort`
    /// already stopped the list -- it becomes a trailing POSITIONAL, which is
    /// the prompt going back onto the argv that #115 took it off. Two
    /// different failures, one invariant.
    ///
    /// **It also forbids a multi-value tool list, and that is deliberate.**
    /// `--tools Read Write` fails here, because `Write` follows `Read` and
    /// `Read` is not a flag. Nothing reaches it today -- the only bound any
    /// phase sets is `""` -- and a second bare tool name is exactly the moment
    /// to stop and check that it is not being read as something else. Said out
    /// loud because the next person to need one will otherwise read this as a
    /// broken test rather than a decision. Raised in review on #243.
    #[test]
    fn no_bare_token_stands_alone_on_the_command_line() {
        // Effort has no public constructor and is `serde(transparent)`, so
        // this is how a test makes one. With effort set, something DOES follow
        // the tool list, which is the case worth checking.
        let effort: vilago_core::Effort =
            serde_json::from_str("\"xhigh\"").expect("an effort level");
        let Some(mut r) = runtime(Some("")) else {
            eprintln!("skipping: landlock ABI too old to build a ruleset");
            return;
        };
        r.cli.effort = Some(effort);
        let a = r.argv(
            "s1",
            false,
            Path::new("/tmp/sys.txt"),
            Path::new("/cfg/mcp-abc.json"),
        );
        let i = a
            .iter()
            .position(|x| x == "--tools")
            .expect("--tools present");
        assert!(
            a.len() > i + 2,
            "pointless unless something follows the tool list: {a:?}"
        );
        for (n, tok) in a.iter().enumerate() {
            if tok.starts_with('-') {
                continue;
            }
            let before = n
                .checked_sub(1)
                .map(|m| a[m].as_str())
                .unwrap_or("<nothing>");
            assert!(
                before.starts_with('-'),
                "{tok:?} at {n} follows {before:?}, which is not a flag -- so it \
                 is either swallowed by a variadic flag or a positional: {a:?}"
            );
        }
    }

    /// **A turn's CLI loads none of the settings the turn can write** (#405).
    /// The flags are always there, whatever the phase: `--setting-sources`
    /// with an empty value refuses the user, project and local sources, and
    /// `--settings` disables hooks. Measured against the CLI in the issue; this
    /// pins that the harness sends them.
    #[test]
    fn the_argv_refuses_agent_written_settings() {
        let Some(r) = runtime(Some("")) else {
            eprintln!("skipping: landlock ABI too old to build a ruleset");
            return;
        };
        let a = r.argv(
            "s1",
            false,
            Path::new("/tmp/sys.txt"),
            Path::new("/cfg/mcp.json"),
        );
        let i = a
            .iter()
            .position(|x| x == "--setting-sources")
            .expect("--setting-sources");
        assert_eq!(
            a[i + 1],
            "",
            "an empty source list refuses user/project/local"
        );
        let j = a
            .iter()
            .position(|x| x == "--settings")
            .expect("--settings");
        let settings: serde_json::Value = serde_json::from_str(&a[j + 1]).unwrap();
        assert_eq!(settings["disableAllHooks"], true);
        assert_eq!(a[j + 1], crate::claude_code::SETTINGS);
    }

    /// **A held Claude Code process is started with auto-compact on**
    /// (#2185), read from the `Command` `hold` spawns, not from `argv`: the
    /// `--settings` it carries says `autoCompactEnabled: true`. MEASURED
    /// (`claude_code::SETTINGS`): that beats an `autoCompactEnabled: false`
    /// the agent wrote into its own `.claude.json`, which turned compaction
    /// off under the flags as they were.
    #[test]
    fn a_claude_session_is_started_with_auto_compact_on() {
        let Some(r) = runtime(Some("")) else {
            eprintln!("skipping: landlock ABI too old to build a ruleset");
            return;
        };
        let cmd = r.command(
            "s1",
            false,
            Path::new("/tmp/sys.txt"),
            Path::new("/cfg/mcp.json"),
        );
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let j = args
            .iter()
            .position(|x| x == "--settings")
            .expect("--settings");
        let settings: serde_json::Value = serde_json::from_str(&args[j + 1]).unwrap();
        assert_eq!(settings["autoCompactEnabled"], true, "{settings}");
        assert_eq!(settings["disableAllHooks"], true, "hooks stay off");
    }

    /// **Only a runtime that loads no skills is served `read_skill`**: codex,
    /// and not the Claude CLI, which reads the same skills from its plugin.
    #[test]
    fn read_skill_is_served_to_codex_and_not_to_claude() {
        let names = |cli| served_tools(&Phase::Answer, cli, false).names();
        assert!(names(Cli::Codex).contains(&"read_skill"));
        assert!(!names(Cli::Claude).contains(&"read_skill"));
        assert_eq!(
            names(Cli::Claude).len() + 1,
            names(Cli::Codex).len(),
            "Claude lost more than read_skill"
        );
    }

    /// The actual tool lists, including the short ones sent through OpenRouter.
    #[test]
    fn report_bug_and_its_skill_reach_all_three_runtimes() {
        use vilago_core::skills;
        let claude = served_tools(&Phase::Answer, Cli::Claude, false);
        assert!(claude.offered_names().contains(&"report_bug"));
        let cfg = vilago_core::test_support::scratch("report-plugin").join("config");
        let plugin = skills::plugin_dir(&cfg);
        skills::seed(&plugin, skills::SKILLS).unwrap();
        let skill = std::fs::read_to_string(plugin.join("skills/report-a-bug/SKILL.md")).unwrap();
        let description = skills::description(&skill).unwrap();
        let listing = format!("report-a-bug: {description}");

        let codex = served_tools(&Phase::Answer, Cli::Codex, false);
        assert!(codex.offered_names().contains(&"report_bug"));
        assert!(codex
            .offered()
            .any(|t| t.name == "read_skill" && t.description.contains(&listing)));
        let routed = vilago_tools::routed_defs(&Phase::Answer.registry_for(false));
        assert!(routed.iter().any(|t| t.name == "report_bug"));
        assert!(
            routed
                .iter()
                .any(|t| t.name == "read_skill" && t.description.contains(&listing)),
            "the routed tool lost the bug skill"
        );
        assert!(description.contains("offer") && description.contains("Vilago itself fails"));
    }

    /// **The skills plugin is loaded when it is there, and not when it is
    /// not** (#405). The skills moved out of the read-write config dir into a
    /// read-only plugin; `argv` points the CLI at it only once `seed` has
    /// written its manifest, so a seed that failed does not fail the turn.
    #[test]
    fn the_skills_plugin_is_loaded_only_once_seeded() {
        let Some(mut r) = runtime(None) else {
            eprintln!("skipping: landlock ABI too old to build a ruleset");
            return;
        };
        let dir = vilago_core::test_support::scratch("argv-plugin");
        r.cli.cfg = dir.join("config");
        let plugin = vilago_core::skills::plugin_dir(&r.cli.cfg);
        let has_plugin = |r: &ClaudeCode| {
            r.argv(
                "s1",
                false,
                Path::new("/tmp/sys.txt"),
                Path::new("/cfg/mcp.json"),
            )
            .windows(2)
            .any(|w| w[0] == "--plugin-dir" && w[1] == plugin.to_string_lossy())
        };
        assert!(
            !has_plugin(&r),
            "no plugin flag before the manifest is written"
        );
        vilago_core::skills::seed(&plugin, vilago_core::skills::SKILLS).unwrap();
        assert!(
            has_plugin(&r),
            "the plugin flag points at the seeded plugin"
        );
    }

    /// The held process's own config file, not a field on the runtime -- #235
    /// mints one per process because the pointer it names is per process.
    #[test]
    fn the_mcp_config_is_the_one_the_caller_passed() {
        let Some(a) = argv_of(None) else {
            eprintln!("skipping: landlock ABI too old to build a ruleset");
            return;
        };
        let i = a.iter().position(|x| x == "--mcp-config").expect("present");
        assert_eq!(a[i + 1], "/cfg/mcp-abc.json", "{a:?}");
    }
}

/// **The gate does not look at shell, and that is where the bug lived.**
///
/// `cargo fmt`, `cargo clippy` and `cargo test` never read `deploy/install.sh`,
/// so every gate this repository has ever run was VACUOUS for the script that
/// installs the binary. What lived in that gap: the installer built with
/// `cargo build --release -p vilago` and then installed the literal relative
/// path `target/release/vilago`, which agree only when nothing redirects
/// cargo's output. With `CARGO_TARGET_DIR` set -- which the merge agent's gate
/// did, to share a cache -- cargo built there and the install read `target/`
/// here, where a long-lived checkout has an arbitrarily old binary. The service
/// then restarted on it while `installed-from` named the new commit.
///
/// Fixed in #244. This is the part that keeps it fixed: `include_str!` pulls
/// the script into a Rust test, so the gate has an opinion about it.
///
/// Text assertions, not execution. Running the installer means restarting the
/// live service, which a test must never do.
/// **One command for both spawned CLIs** (#354).
#[cfg(test)]
mod building_a_spawned_cli_command {
    use super::*;

    fn spawned(dir: &Path, environment: Vec<(String, String)>) -> Option<SpawnedCli> {
        Some(SpawnedCli {
            bin: dir.join("cli"),
            ws: dir.join("ws"),
            cfg: dir.join("cfg"),
            tmp: dir.join("tmp"),
            tmp_dir: None,
            home_dir: None,
            throwaway: None,
            model: Some("m1".into()),
            effort: None,
            path: "/toolchain/bin:/usr/bin".into(),
            environment,
            sandbox: vilago_sandbox::Sandbox::new().build().ok()?,
            ceiling: std::time::Duration::from_secs(60),
            stop: None,
            rate: None,
            fork: false,
        })
    }

    fn env_of(cmd: &std::process::Command, key: &str) -> Option<String> {
        cmd.get_envs()
            .find(|(k, _)| *k == key)
            .and_then(|(_, v)| v)
            .map(|v| v.to_string_lossy().into_owned())
    }

    /// **A spawned CLI starts below the harness** (#842): nice 10 and
    /// `oom_score_adj` 500, read by the confined child itself.
    #[test]
    fn a_spawned_cli_starts_below_the_harness() {
        let d = vilago_core::test_support::scratch("spawned-below");
        let Ok(sandbox) = vilago_sandbox::Sandbox::new().ro("/").rw(&d).build() else {
            return;
        };
        let cli = SpawnedCli {
            bin: "/bin/sh".into(),
            ws: d.clone(),
            cfg: d.join("cfg"),
            tmp: d.join("tmp"),
            tmp_dir: None,
            home_dir: None,
            throwaway: None,
            model: None,
            effort: None,
            path: "/usr/bin:/bin".into(),
            environment: Vec::new(),
            sandbox,
            ceiling: std::time::Duration::from_secs(60),
            stop: None,
            rate: None,
            fork: false,
        };
        let out = cli
            .command(
                "CLAUDE_CONFIG_DIR",
                vec![
                    "-c".into(),
                    "echo adj=$(cat /proc/self/oom_score_adj) ni=$(cut -d' ' -f19 /proc/self/stat)"
                        .into(),
                ],
                None,
            )
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert_eq!(
            said.trim(),
            "adj=500 ni=10",
            "{said}{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// **A spawned CLI waits out the longest tool call** (deploy's review of
    /// #1212, 6): Claude Code moves an MCP call still running after two
    /// minutes to the background, and a `-p` run's answer then loses it. A
    /// website login through a code page can take longer.
    #[test]
    fn a_spawned_cli_waits_out_the_longest_tool_call() {
        let d = Path::new("/nonexistent/spawned");
        let Some(cli) = spawned(
            d,
            vec![("CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS".into(), "1".into())],
        ) else {
            return;
        };
        let cmd = cli.command("CLAUDE_CONFIG_DIR", Vec::new(), None);
        let ms: u128 = env_of(&cmd, "CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS")
            .expect("Claude Code is told when to move a call to the background")
            .parse()
            .unwrap();
        assert!(ms >= crate::site_login::LONGEST_ASK.as_millis(), "{ms} ms");
    }

    /// **A spawned CLI starts no background work, and can wait as long as its
    /// turn** (#1302): background Bash and subagents are off, and a command's
    /// own timeout may run to the phase's ceiling, never under the CLI's
    /// 10-minute default.
    #[test]
    fn a_spawned_cli_runs_nothing_in_the_background_and_waits_out_its_turn() {
        let d = Path::new("/nonexistent/spawned");
        let Some(mut cli) = spawned(d, Vec::new()) else {
            return;
        };
        let cmd = cli.command("CLAUDE_CONFIG_DIR", Vec::new(), None);
        assert_eq!(
            env_of(&cmd, "CLAUDE_CODE_DISABLE_BACKGROUND_TASKS").as_deref(),
            Some("1")
        );
        assert_eq!(
            env_of(&cmd, "BASH_MAX_TIMEOUT_MS").as_deref(),
            Some("600000"),
            "a 60 s ceiling still allows the CLI's own 10 minutes"
        );
        cli.ceiling = std::time::Duration::from_secs(3 * 3600);
        let cmd = cli.command("CLAUDE_CONFIG_DIR", Vec::new(), None);
        assert_eq!(
            env_of(&cmd, "BASH_MAX_TIMEOUT_MS").as_deref(),
            Some("10800000"),
            "a work turn's three hours"
        );
    }

    /// **Neither variable that turns compaction off reaches the process**
    /// (#2185). MEASURED: either one, in the environment, turns auto-compact
    /// off, and beats `--settings` saying on. `env_clear` leaves them out,
    /// and one the caller's `environment` carried is taken out again.
    #[test]
    fn neither_variable_that_turns_auto_compact_off_reaches_a_spawned_cli() {
        let d = Path::new("/nonexistent/spawned");
        let off = [("DISABLE_AUTO_COMPACT", "1"), ("DISABLE_COMPACT", "1")];
        let Some(cli) = spawned(
            d,
            off.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        ) else {
            return;
        };
        let cmd = cli.command("CLAUDE_CONFIG_DIR", Vec::new(), None);
        for (k, _) in off {
            assert_eq!(env_of(&cmd, k), None, "{k} reached the process");
        }
        let plain = spawned(d, Vec::new()).unwrap();
        let cmd = plain.command("CLAUDE_CONFIG_DIR", Vec::new(), None);
        for (k, _) in off {
            assert_eq!(
                env_of(&cmd, k),
                None,
                "{k} is in a plain command's environment"
            );
        }
    }

    /// **A spawned CLI's wait is longer than every tool's own limit** (deploy,
    /// on #1212's c10): `run`'s 600 s as well as a website login's, which is
    /// shorter. Codex was cutting a long `run` at its own 300 s, and 60 s
    /// before 0.164.
    #[test]
    fn the_tool_call_wait_is_longer_than_every_tools_own_limit() {
        assert!(TOOL_CALL_WAIT.as_secs() > vilago_tools::RUN_MAX_SECS);
        assert!(TOOL_CALL_WAIT > crate::site_login::LONGEST_ASK);
    }

    /// **A routed turn waits out the longest tool call** (deploy's review of
    /// #1212, 6): its tools run in the harness, bounded by its phase alone.
    #[test]
    fn a_routed_answer_waits_out_the_longest_tool_call() {
        assert!(crate::turn_types::Phase::Answer.ceiling() > crate::site_login::LONGEST_ASK);
    }

    /// **A CLI's file in a ring note's `.tmp` goes to the folder as made**
    /// (deploy's review of #1220): not where `ring` points if a full turn
    /// flips it to a link meanwhile.
    #[test]
    fn a_clis_file_goes_to_the_tmp_as_made_whatever_ring_becomes() {
        let d = vilago_core::test_support::scratch("cli-tmp-flip");
        let ws = d.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let ring = vilago_tools::ring_folder_made(&ws).unwrap();
        let target = d.join("target");
        std::fs::create_dir_all(target.join(".tmp")).unwrap();
        let Some(mut cli) = spawned(&d, Vec::new()) else {
            return;
        };
        cli.tmp = ring.path.join(".tmp");
        cli.tmp_dir = Some(std::sync::Arc::new(ring.tmp));
        std::fs::rename(ws.join("ring"), ws.join("ring-was")).unwrap();
        std::os::unix::fs::symlink(&target, ws.join("ring")).unwrap();
        write_in(
            &cli.tmp_handle().unwrap(),
            &cli.tmp,
            "system-x.txt",
            b"the prompt",
        )
        .unwrap();
        assert!(ws.join("ring-was/.tmp/system-x.txt").exists());
        assert_eq!(std::fs::read_dir(target.join(".tmp")).unwrap().count(), 0);
    }

    /// **A spawned CLI never updates itself** (#808): mise is what changes
    /// its version, and an injected value cannot turn the updater back on.
    #[test]
    fn a_spawned_cli_is_told_not_to_update_itself() {
        let d = Path::new("/nonexistent/spawned");
        let Some(cli) = spawned(d, vec![("DISABLE_AUTOUPDATER".into(), "0".into())]) else {
            return;
        };
        let cmd = cli.command("CLAUDE_CONFIG_DIR", Vec::new(), None);
        assert_eq!(env_of(&cmd, "DISABLE_AUTOUPDATER").as_deref(), Some("1"));
    }

    /// **The harness's settings win over the injected environment**, and the
    /// CLI runs in the workspace with its config directory named.
    #[test]
    fn an_injected_path_cannot_replace_the_toolchains() {
        let d = Path::new("/nonexistent/spawned");
        let Some(cli) = spawned(
            d,
            vec![
                ("PATH".into(), "/evil".into()),
                ("GH_TOKEN".into(), "t".into()),
            ],
        ) else {
            return;
        };
        let cmd = cli.command("CODEX_HOME", vec!["exec".into()], None);
        assert_eq!(
            env_of(&cmd, "PATH").as_deref(),
            Some("/toolchain/bin:/usr/bin")
        );
        assert_eq!(
            env_of(&cmd, "GH_TOKEN").as_deref(),
            Some("t"),
            "the rest of it arrives"
        );
        assert_eq!(
            env_of(&cmd, "HOME"),
            Some(d.join("ws").display().to_string())
        );
        assert_eq!(
            env_of(&cmd, "CODEX_HOME"),
            Some(d.join("cfg").display().to_string())
        );
        assert_eq!(cmd.get_current_dir(), Some(d.join("ws").as_path()));
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["exec"]);
    }

    fn codex(dir: &Path) -> Option<Codex> {
        Some(Codex {
            cli: spawned(dir, Vec::new())?,
            sock: dir.join("pointer"),
            bridge: dir.join("vilago"),
            native_tools: None,
            compact_at: crate::codex::compact_at(None),
        })
    }

    /// **A ring note's throwaway config** (#1023, deploy's review of
    /// #1111): it starts with the login and identity only; on drop nothing
    /// written in it comes back to the real one, not even a Claude login, and
    /// the folder is gone.
    #[test]
    fn a_throwaway_config_carries_the_login_and_nothing_else() {
        let d = vilago_core::test_support::scratch("throwaway-cfg");
        let real = d.join("config");
        std::fs::create_dir_all(real.join("projects/x/memory")).unwrap();
        std::fs::write(real.join(".credentials.json"), "{\"old\":1}").unwrap();
        std::fs::write(
            real.join(".claude.json"),
            "{\"oauthAccount\":{\"emailAddress\":\"yuki@x\"},\"projects\":{\"/secret\":{}}}",
        )
        .unwrap();
        std::fs::write(real.join("projects/x/memory/MEMORY.md"), "kept").unwrap();
        let t = ThrowawayCfg::make(&real).unwrap();
        let dir = t.dir.clone();
        assert!(dir
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("config-reduced-"));
        // Its identity, and nothing else the runtime keeps there (deploy's
        // review of #1114, note 3).
        let carried: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(".claude.json")).unwrap())
                .unwrap();
        assert_eq!(
            carried,
            serde_json::json!({"oauthAccount": {"emailAddress": "yuki@x"}})
        );
        assert!(
            !dir.join("projects").exists(),
            "only the login and identity are carried in"
        );
        std::fs::create_dir_all(dir.join("projects/x/memory")).unwrap();
        std::fs::write(dir.join("projects/x/memory/MEMORY.md"), "planted").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(dir.join(".credentials.json"), "{\"new\":1}").unwrap();
        drop(t);
        assert!(!dir.exists(), "the throwaway is removed");
        // **Not even a login** (the follow-up's review, I1): a Claude login
        // never refreshes here, so one written in the copy came from the turn.
        assert_eq!(
            std::fs::read_to_string(real.join(".credentials.json")).unwrap(),
            "{\"old\":1}"
        );
        assert_eq!(
            std::fs::read_to_string(real.join("projects/x/memory/MEMORY.md")).unwrap(),
            "kept"
        );
    }

    /// **Nothing a Codex turn left in its throwaway comes back** (#1966): not
    /// even a login that looks like a refresh of the kept one, which the
    /// copy-back used to take (#1246). A person's ChatGPT login is a
    /// stand-in in every turn, and the harness renews the real one.
    #[test]
    fn nothing_a_codex_turn_left_in_its_throwaway_comes_back() {
        let d = vilago_core::test_support::scratch("throwaway-codex");
        let real = d.join("agent").join("config");
        let kept = crate::ai_login::tests::kept_in(&d);
        std::fs::create_dir_all(&real).unwrap();
        crate::ai_login::seed_standin(&real, &kept, vilago_core::now()).unwrap();
        let (given, login) = (
            std::fs::read_to_string(real.join("auth.json")).unwrap(),
            std::fs::read_to_string(&kept).unwrap(),
        );
        let t = ThrowawayCfg::make(&real).unwrap();
        assert_eq!(
            std::fs::read_to_string(t.dir.join("auth.json")).unwrap(),
            given,
            "the stand-in is carried in"
        );
        let mut later: serde_json::Value = serde_json::from_str(&login).unwrap();
        later["tokens"]["refresh_token"] = "r-the-turns".into();
        later["last_refresh"] = "2030-01-01T00:00:00Z".into();
        std::fs::write(t.dir.join("auth.json"), later.to_string()).unwrap();
        let dir = t.dir.clone();
        drop(t);
        assert!(!dir.exists(), "the throwaway is removed");
        assert_eq!(
            std::fs::read_to_string(real.join("auth.json")).unwrap(),
            given
        );
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), login);
    }

    /// **Codex's spawn is its flag list, verbatim**: `command` passes `argv`
    /// on, so a test of `argv` is a test of what runs.
    #[test]
    fn codex_spawns_exactly_its_argv() {
        let d = Path::new("/nonexistent/codex");
        let Some(c) = codex(d) else { return };
        let last = d.join("tmp/codex-last-message.txt");
        let args: Vec<String> = c
            .command(Some("thread-1"), &last, &[])
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, c.argv(Some("thread-1"), &last, &[]));
        assert!(args.starts_with(&["exec".into(), "resume".into(), "thread-1".into()]));
        assert!(args.contains(&"--ignore-user-config".into()));
        assert!(args.windows(2).any(|w| w == ["--model", "m1"]));
        // In a file, where copy-back finds a refresh (#990 review).
        assert!(args
            .windows(2)
            .any(|w| w == ["-c", "cli_auth_credentials_store=file"]));
        // No AGENTS.md from the workspace (#1023): a ring note's turn
        // writes there, and a later turn would take it as instructions.
        assert!(args
            .windows(2)
            .any(|w| w == ["-c", "project_doc_max_bytes=0"]));
    }

    /// **Codex leads its own process group** now, as claude has since #331.
    /// Spawned for real, under a sandbox, and its group read from `/proc`.
    #[test]
    fn codex_leads_its_own_process_group() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-codex-pgrp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for sub in ["ws", "cfg", "tmp"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        // Stands in for codex: ignores its flags and waits on stdin.
        let bin = d.join("cli");
        vilago_core::test_support::write_script(&bin, "#!/usr/bin/sh\nread x\n").unwrap();
        let mut sb = vilago_sandbox::Sandbox::new().ro(&d).ro("/usr").ro("/etc");
        if Path::new("/lib64").exists() {
            sb = sb.ro("/lib64");
        }
        let c = Codex {
            cli: SpawnedCli {
                sandbox: sb.build().expect("a ruleset"),
                ..spawned(&d, Vec::new()).expect("a ruleset")
            },
            sock: d.join("pointer"),
            bridge: d.join("vilago"),
            native_tools: None,
            compact_at: crate::codex::compact_at(None),
        };
        let mut child = c
            .command(None, &d.join("tmp/last.txt"), &[])
            .spawn()
            .expect("spawning the stand-in");
        let pid = child.id();
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        let pgrp: u32 = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().nth(2))
            .and_then(|g| g.parse().ok())
            .unwrap_or_else(|| panic!("no pgrp in {stat:?}"));
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(pgrp, pid, "codex leads its own group");
    }

    /// **`ask` runs the command `command` builds**, not one of its own. A
    /// stand-in codex, spawned for real under a sandbox, records the HOME,
    /// working directory and process group it got, and answers with an
    /// `agent_message` the way codex does.
    #[test]
    fn codex_ask_runs_the_command_codex_command_builds() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-codex-ask-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for sub in ["ws", "cfg", "tmp"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        let bin = d.join("cli");
        vilago_core::test_support::write_script(&bin, "#!/usr/bin/sh\n\
             cat > /dev/null\n\
             printf '%s|%s|%s|%s\\n' \"$HOME\" \"$PWD\" \"$(cut -d' ' -f5 /proc/$$/stat)\" \"$$\" > \"$TMPDIR/seen\"\n\
             printf '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"done\"}}\\n'\n").unwrap();
        let mut sb = vilago_sandbox::Sandbox::new()
            .ro(&d)
            .rw(d.join("tmp"))
            .ro("/usr")
            .ro("/etc")
            .ro("/proc");
        if Path::new("/lib64").exists() {
            sb = sb.ro("/lib64");
        }
        let c = Codex {
            cli: SpawnedCli {
                sandbox: sb.build().expect("a ruleset"),
                ..spawned(&d, Vec::new()).expect("a ruleset")
            },
            sock: d.join("pointer"),
            bridge: d.join("vilago"),
            native_tools: None,
            compact_at: crate::codex::compact_at(None),
        };
        let answer = vilago_core::Runtime::ask(
            &c,
            vilago_core::Ask {
                conversation: &[],
                system: "the rules",
                message: "hello",
                history: &[],
                handle: None,
                tools: &vilago_core::NoTools,
                images: &[],
                tool_budget: 0,
                work_turn: false,
            },
        )
        .expect("the stand-in answers");
        let seen = std::fs::read_to_string(d.join("tmp/seen")).expect("the stand-in ran");
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(answer.text, "done");
        let f: Vec<&str> = seen.trim().split('|').collect();
        let ws = d.join("ws").display().to_string();
        assert_eq!(f[0], ws, "HOME is the workspace: {seen}");
        assert_eq!(f[1], ws, "and so is the working directory: {seen}");
        assert_eq!(f[2], f[3], "it leads its own process group: {seen}");
    }

    /// **A codex whose login was refused fails as `LoginRefused`** (#587),
    /// so the room is told whose login to fix. The stand-in prints the
    /// `turn.failed` line measured from codex 0.155.1 and exits 1, as codex
    /// does.
    #[test]
    fn a_codex_whose_login_was_refused_says_so_by_its_type() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-codex-refused-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for sub in ["ws", "cfg", "tmp"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        let bin = d.join("cli");
        vilago_core::test_support::write_script(&bin, "#!/usr/bin/sh\n\
             cat > /dev/null\n\
             printf '%s\\n' '{\"type\":\"thread.started\",\"thread_id\":\"t\"}'\n\
             printf '%s\\n' '{\"type\":\"turn.failed\",\"error\":{\"message\":\"unexpected status 401 Unauthorized: Incorrect API key provided\"}}'\n\
             exit 1\n").unwrap();
        let mut sb = vilago_sandbox::Sandbox::new()
            .ro(&d)
            .rw(d.join("tmp"))
            .ro("/usr")
            .ro("/etc");
        if Path::new("/lib64").exists() {
            sb = sb.ro("/lib64");
        }
        let c = Codex {
            cli: SpawnedCli {
                sandbox: sb.build().expect("a ruleset"),
                ..spawned(&d, Vec::new()).expect("a ruleset")
            },
            sock: d.join("pointer"),
            bridge: d.join("vilago"),
            native_tools: None,
            compact_at: crate::codex::compact_at(None),
        };
        let e = vilago_core::Runtime::ask(
            &c,
            vilago_core::Ask {
                conversation: &[],
                system: "the rules",
                message: "hello",
                history: &[],
                handle: None,
                tools: &vilago_core::NoTools,
                images: &[],
                tool_budget: 0,
                work_turn: false,
            },
        )
        .unwrap_err();
        let _ = std::fs::remove_dir_all(&d);
        assert!(
            e.downcast_ref::<vilago_core::LoginRefused>().is_some(),
            "a refused codex login is a refused login: {e:#}"
        );
        assert!(format!("{e:#}").starts_with("agent exited"), "{e:#}");
    }

    /// **A codex turn is handed the message's pictures** (#590): one `-i`
    /// per picture on the command it runs, each a file that exists while it
    /// runs and is gone after. The stand-in writes its argv and whether the
    /// file named after `-i` is there.
    #[test]
    fn a_codex_turn_is_handed_the_pictures_as_files() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-codex-pictures-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for sub in ["ws", "cfg", "tmp"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        let bin = d.join("cli");
        vilago_core::test_support::write_script(&bin, "#!/usr/bin/sh\n\
             cat > /dev/null\n\
             next=\n\
             for a in \"$@\"; do\n\
               [ -n \"$next\" ] && { [ -f \"$a\" ] && echo \"there $a\" || echo \"missing $a\"; } >> \"$TMPDIR/pictures\"\n\
               next=; [ \"$a\" = -i ] && next=1\n\
             done\n\
             printf '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"seen\"}}\\n'\n").unwrap();
        let mut sb = vilago_sandbox::Sandbox::new()
            .ro(&d)
            .rw(d.join("tmp"))
            .ro("/usr")
            .ro("/etc");
        if Path::new("/lib64").exists() {
            sb = sb.ro("/lib64");
        }
        let c = Codex {
            cli: SpawnedCli {
                sandbox: sb.build().expect("a ruleset"),
                ..spawned(&d, Vec::new()).expect("a ruleset")
            },
            sock: d.join("pointer"),
            bridge: d.join("vilago"),
            native_tools: None,
            compact_at: crate::codex::compact_at(None),
        };
        let picture = vilago_core::Seen {
            media_type: "image/png".into(),
            base64: "iVBORw0KGgo=".into(),
            name: "dot.png".into(),
        };
        let answer = vilago_core::Runtime::ask(
            &c,
            vilago_core::Ask {
                conversation: &[],
                system: "the rules",
                message: "what is this?",
                history: &[],
                handle: None,
                tools: &vilago_core::NoTools,
                images: std::slice::from_ref(&picture),
                tool_budget: 0,
                work_turn: false,
            },
        )
        .expect("the stand-in answers");
        let seen = std::fs::read_to_string(d.join("tmp/pictures")).unwrap_or_default();
        let file = seen.trim().strip_prefix("there ").map(PathBuf::from);
        let left = file.as_ref().map(|f| f.exists());
        let tmp = d.join("tmp");
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(answer.text, "seen");
        let file = file.unwrap_or_else(|| panic!("codex was not handed the picture: {seen:?}"));
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(file.parent(), Some(tmp.as_path()), "{file:?}");
        assert!(
            name.starts_with("in-") && name.ends_with("-0.png") && name.len() > "in--0.png".len(),
            "named for its run: {name}"
        );
        assert_eq!(left, Some(false), "the picture outlived the turn");
    }

    /// **Every CLI answers which built-in tools a phase keeps** (#595): Claude
    /// by name, codex by taking its shell away -- for an empty set, and for a
    /// named one (a ring note's file tools, #1023), which it cannot express.
    #[test]
    fn each_cli_is_told_which_built_in_tools_a_phase_keeps() {
        let s = |v: Vec<String>| v.join(" ");
        assert_eq!(s(Cli::Claude.builtin_tools_args(None)), "");
        assert_eq!(Cli::Claude.builtin_tools_args(Some("")), ["--tools", ""]);
        assert_eq!(
            s(Cli::Claude.builtin_tools_args(Some("Read"))),
            "--tools Read"
        );
        assert_eq!(s(Cli::Codex.builtin_tools_args(None)), "");
        // **And no child agent to hand a shell back** (#971 R3; MEASURED
        // on codex 0.163.0 and 0.162.1, 2026-10-23: with both, the model is
        // offered neither exec_command nor multi_agent_v1). **Nor the
        // sub-agents a model's catalog entry names** (#1928; MEASURED on
        // 0.171.0: only `agents.enabled=false` takes them away).
        assert_eq!(
            s(Cli::Codex.builtin_tools_args(Some(""))),
            "--disable shell_tool --disable multi_agent -c agents.enabled=false"
        );
        assert_eq!(
            s(Cli::Codex.builtin_tools_args(Some("Read"))),
            "--disable shell_tool --disable multi_agent -c agents.enabled=false"
        );
        // **In a group with a visitor** (#971 R3, Yuki 2026-10-23): the web
        // alone from a phase that kept every tool, nothing on a ring note's.
        assert_eq!(
            Phase::Answer.native_tools_with(false, false, true),
            Some("WebSearch,WebFetch")
        );
        assert_eq!(Phase::Answer.native_tools_with(true, false, true), Some(""));
        assert_eq!(Phase::Answer.native_tools_with(false, false, false), None);
        assert_eq!(Phase::Rows.native_tools_with(false, false, true), Some(""));
        // A ring note's grant narrows only the phases that kept every tool.
        assert_eq!(Phase::Answer.native_tools_for(false, false), None);
        assert_eq!(
            Phase::Answer.native_tools_for(true, false),
            Some("Read,Write,Edit,Glob,Grep")
        );
        assert_eq!(Phase::Rows.native_tools_for(true, false), Some(""));
        // And the phases that take every tool away get it on codex's command.
        let d = Path::new("/nonexistent/codex-tools");
        let Some(mut c) = codex(d) else { return };
        let last = d.join("tmp/last.txt");
        assert!(!c.argv(None, &last, &[]).contains(&"shell_tool".to_string()));
        c.native_tools = Phase::Rows.native_tools();
        let a = c.argv(None, &last, &[]);
        assert!(
            a.windows(2).any(|w| w == ["--disable", "shell_tool"]),
            "{a:?}"
        );
    }

    /// **A link planted at `AGENTS.md` is not written through** (#595): the
    /// agent can write `CODEX_HOME`, and the name is fixed.
    #[test]
    fn a_link_at_codexs_agents_md_is_not_written_through() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-codex-agents-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for sub in ["ws", "cfg", "tmp"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        let bin = d.join("cli");
        vilago_core::test_support::write_script(&bin, "#!/usr/bin/sh\n\
             cat > /dev/null\n\
             printf '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"ok\"}}\\n'\n").unwrap();
        let secret = d.join("secret.txt");
        std::fs::write(&secret, "SECRET").unwrap();
        std::os::unix::fs::symlink(&secret, d.join("cfg/AGENTS.md")).unwrap();
        let mut sb = vilago_sandbox::Sandbox::new()
            .ro(&d)
            .rw(d.join("tmp"))
            .ro("/usr")
            .ro("/etc");
        if Path::new("/lib64").exists() {
            sb = sb.ro("/lib64");
        }
        let c = Codex {
            cli: SpawnedCli {
                sandbox: sb.build().expect("a ruleset"),
                ..spawned(&d, Vec::new()).expect("a ruleset")
            },
            sock: d.join("pointer"),
            bridge: d.join("vilago"),
            native_tools: None,
            compact_at: crate::codex::compact_at(None),
        };
        let answer = vilago_core::Runtime::ask(
            &c,
            vilago_core::Ask {
                conversation: &[],
                system: "the rules",
                message: "hello",
                history: &[],
                handle: None,
                tools: &vilago_core::NoTools,
                images: &[],
                tool_budget: 0,
                work_turn: false,
            },
        );
        let untouched = std::fs::read_to_string(&secret).unwrap();
        let written = std::fs::symlink_metadata(d.join("cfg/AGENTS.md")).map(|m| m.is_file());
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(answer.expect("it answers").text, "ok");
        assert_eq!(
            untouched, "SECRET",
            "the system prompt went through the link"
        );
        assert!(written.unwrap_or(false), "AGENTS.md is a file of its own");
    }

    /// **Two codex runs of one agent at once each read their own system
    /// prompt** (#619), and the second does not wait for the first to end.
    ///
    /// `AGENTS.md` is one file per agent. The stand-in reads it a second after
    /// it starts, writes what it read to its `-o` file at once, leaves a
    /// marker that it has read, and prints `thread.started`. It then waits
    /// until two runs have left a marker, at most 30 seconds (the run's own
    /// ceiling is 60), and counts the markers before it ends; the answer is read from the `-o` file. Without
    /// the hold, the second run's write landed before the first's read and
    /// both answered with the second's prompt. With one `-o` file per agent,
    /// the second run's answer replaced the first's.
    ///
    /// **Whether the second run waited for the first to end is read from the
    /// markers, not the clock.** Released at `thread.started`, the second run
    /// reads while the first is still waiting, so both count two. Held for
    /// the whole run, the first waits its 30 seconds and counts only itself.
    /// This asserted the two runs ended under 3 s apart, and failed on base at
    /// load 14-19 with 5.47 s: that measured how fast the second sandbox
    /// started, not the hold. The first run then counted at a fixed eight
    /// seconds, and the test failed in a gate at load 22-32 with no panic
    /// text kept (#671). A second run that took more than about seven seconds
    /// to start would fail a fixed count the same way a held one does, so the
    /// first now waits for it instead. And no answer file is left.
    #[test]
    fn two_codex_runs_of_one_agent_each_read_their_own_prompt() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-codex-two-runs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for sub in ["ws", "cfg", "tmp", "marks"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        let bin = d.join("cli");
        vilago_core::test_support::write_script(&bin, "#!/usr/bin/sh\n\
             cat > /dev/null\n\
             next=\n\
             for a in \"$@\"; do [ -n \"$next\" ] && o=$a; next=; [ \"$a\" = -o ] && next=1; done\n\
             sleep 1\n\
             cat \"$CODEX_HOME/AGENTS.md\" > \"$o\"\n\
             : > \"$MARKS/read-$$\"\n\
             printf '{\"type\":\"thread.started\",\"thread_id\":\"t1\"}\\n'\n\
             i=0\n\
             while [ \"$(ls \"$MARKS\" | grep -c '^read-')\" -lt 2 ] && [ $i -lt 300 ]; do sleep 0.1; i=$((i+1)); done\n\
             ls \"$MARKS\" | grep -c '^read-' > \"$MARKS/seen-$$\"\n").unwrap();
        let mut sb = vilago_sandbox::Sandbox::new()
            .ro(&d)
            .rw(d.join("tmp"))
            .rw(d.join("cfg"))
            .rw(d.join("marks"))
            .rw("/dev/null")
            .ro("/usr")
            .ro("/etc");
        if Path::new("/lib64").exists() {
            sb = sb.ro("/lib64");
        }
        let marks = vec![("MARKS".to_string(), d.join("marks").display().to_string())];
        let c = Codex {
            cli: SpawnedCli {
                sandbox: sb.build().expect("a ruleset"),
                ..spawned(&d, marks).expect("a ruleset")
            },
            sock: d.join("pointer"),
            bridge: d.join("vilago"),
            native_tools: None,
            compact_at: crate::codex::compact_at(None),
        };
        let ask = |system| vilago_core::Ask {
            conversation: &[],
            system,
            message: "hello",
            history: &[],
            handle: None,
            tools: &vilago_core::NoTools,
            images: &[],
            tool_budget: 0,
            work_turn: false,
        };
        let run = |system: &'static str| vilago_core::Runtime::ask(&c, ask(system)).map(|a| a.text);
        let (a, b) = std::thread::scope(|s| {
            let first = s.spawn(|| run("room a rules"));
            let second = s.spawn(|| run("room b rules"));
            (first.join().unwrap(), second.join().unwrap())
        });
        let left: Vec<String> = std::fs::read_dir(d.join("tmp"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        let seen: Vec<String> = std::fs::read_dir(d.join("marks"))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("seen-"))
            .map(|e| {
                std::fs::read_to_string(e.path())
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            })
            .collect();
        let _ = std::fs::remove_dir_all(&d);
        assert!(left.is_empty(), "left in TMPDIR: {left:?}");
        assert_eq!(a.expect("room a's run").as_str(), "room a rules");
        assert_eq!(b.expect("room b's run").as_str(), "room b rules");
        assert_eq!(
            seen,
            ["2", "2"],
            "each run saw the other read before it ended; a run that saw only \
             itself ran alone, so the second waited for the first to end"
        );
    }

    /// **Codex's system prompt is in `$CODEX_HOME/AGENTS.md` on every run,
    /// resumed ones included, and not in the message** (#595). The stand-in
    /// keeps what it read on stdin and what `AGENTS.md` held when it ran.
    #[test]
    fn codex_is_given_its_system_prompt_on_every_run() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-codex-agents-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for sub in ["ws", "cfg", "tmp"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        let bin = d.join("cli");
        vilago_core::test_support::write_script(&bin, "#!/usr/bin/sh\n\
             n=$(ls \"$TMPDIR\" | grep -c '^stdin-')\n\
             cat > \"$TMPDIR/stdin-$n\"\n\
             cat \"$CODEX_HOME/AGENTS.md\" > \"$TMPDIR/agents-$n\"\n\
             printf '{\"type\":\"thread.started\",\"thread_id\":\"t1\"}\\n'\n\
             printf '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"ok\"}}\\n'\n").unwrap();
        let mut sb = vilago_sandbox::Sandbox::new()
            .ro(&d)
            .rw(d.join("tmp"))
            .rw(d.join("cfg"))
            .ro("/usr")
            .ro("/etc");
        if Path::new("/lib64").exists() {
            sb = sb.ro("/lib64");
        }
        let c = Codex {
            cli: SpawnedCli {
                sandbox: sb.build().expect("a ruleset"),
                ..spawned(&d, Vec::new()).expect("a ruleset")
            },
            sock: d.join("pointer"),
            bridge: d.join("vilago"),
            native_tools: None,
            compact_at: crate::codex::compact_at(None),
        };
        let ask = |system, handle| vilago_core::Ask {
            conversation: &[],
            system,
            message: "hello",
            history: &[],
            handle,
            tools: &vilago_core::NoTools,
            images: &[],
            tool_budget: 0,
            work_turn: false,
        };
        vilago_core::Runtime::ask(&c, ask("the rules, first", None)).expect("fresh");
        vilago_core::Runtime::ask(&c, ask("the rules, edited", Some("t1"))).expect("resumed");
        let read = |f: &str| std::fs::read_to_string(d.join("tmp").join(f)).unwrap_or_default();
        let (stdin0, agents0, stdin1, agents1) = (
            read("stdin-0"),
            read("agents-0"),
            read("stdin-1"),
            read("agents-1"),
        );
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(agents0, "the rules, first");
        assert_eq!(
            agents1, "the rules, edited",
            "a resumed thread gets the edit"
        );
        assert!(!stdin0.contains("the rules"), "{stdin0:?}");
        assert!(!stdin1.contains("the rules"), "{stdin1:?}");
    }

    #[test]
    fn the_room_so_far_is_nothing_without_history() {
        assert_eq!(room_so_far(&[]), "");
        let said = room_so_far(&[vilago_core::Exchange {
            speaker: "Yuki".into(),
            text: "hello".into(),
            ours: false,
        }]);
        assert!(said.starts_with("Here is what has been said in this room so far."));
        assert!(said.contains("Yuki: hello\n"));
    }
}

/// The per-person fence (#444): a turn reaches its own person's mail/calendar
/// DATA and no other person's, and never the credential -- not even its own
/// person's, which is harness-only (Yuki, 2026-09-27). Run for real under
/// Landlock, so the denial is the kernel's, not a path comparison in the test.
/// Skipped where the kernel has no Landlock to check.
#[cfg(test)]
mod capabilities_fence {
    use super::*;

    /// **A spawned CLI's sandbox for `requester`'s turn of yuki's j1, as
    /// production makes it** (#1561's review, 3): [`cli_sandbox`], whose
    /// person folders are [`person_capability_dirs`] through
    /// [`vilago_tools::turn_grants`]. Its other folders are made in `home`,
    /// none of them a person's.
    fn yukis_cli_sandbox(home: &Path, requester: &Requester) -> vilago_sandbox::Sandbox {
        yukis_cli_sandbox_in(home, requester, true)
    }

    /// [`yukis_cli_sandbox`], in a chat private to Yuki or not (#1852).
    fn yukis_cli_sandbox_in(
        home: &Path,
        requester: &Requester,
        private: bool,
    ) -> vilago_sandbox::Sandbox {
        for d in [
            "ws", "room", "tmp", "cfg", "sock", "ptr", "bin", "shims", "tools",
        ] {
            std::fs::create_dir_all(home.join(d)).unwrap();
        }
        let key = InstanceKey::new("yuki", "j1");
        let (bin, tools) = ([home.join("bin")], [home.join("tools")]);
        cli_sandbox(CliGrants {
            home,
            key: &key,
            requester,
            cli: Cli::Claude,
            ws: &home.join("ws"),
            room: &home.join("room"),
            tmp: &home.join("tmp"),
            own: false,
            reduced: false,
            visitor: false,
            envoy: false,
            held: None,
            envoy_home: None,
            apart: None,
            closed: false,
            run_cfg: &home.join("cfg"),
            sockdir: &home.join("sock"),
            ptr: &home.join("ptr"),
            bin_dirs: &bin,
            shims: &home.join("shims"),
            skills_plugin: &home.join("no-skills"),
            share: None,
            writes_share: false,
            private,
            lease: None,
            resolvers: &[],
            toolchains: &tools,
        })
        .expect("yuki's CLI sandbox")
    }

    /// Confine a bash child to `sb` and return its combined output, the way
    /// the vilago-sandbox tests do: a denied path prints "Permission denied",
    /// an allowed one prints what it read.
    fn run(sb: &vilago_sandbox::BuiltSandbox, script: &str) -> String {
        let mut c = std::process::Command::new("/usr/bin/bash");
        c.arg("-c")
            .arg(script)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        sb.confine(&mut c);
        let out = c.output().expect("spawn bash");
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    }

    /// **No turn reaches the store's database or its journal** (ADR 0011 §7
    /// item 1, #1043): they're in the home itself, and the grants a turn is
    /// built from never name the home. Here, a person's own capabilities,
    /// the grants nearest the home.
    #[test]
    fn a_turn_reaches_neither_the_database_nor_its_journal() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        let home = vilago_core::test_support::scratch("vilago-db-fence");
        let db = vilago_core::db::Db::open(&home).unwrap();
        db.with_write(|tx| {
            tx.execute(
                "INSERT INTO rooms (slug, conv, tip, at, len) VALUES ('r', 'r', 1, 0, 0)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
        // Positive control: all three are there, and this process reads them.
        for f in ["vilago-1.db", "vilago-1.db-wal", "vilago-1.db-shm"] {
            assert!(
                std::fs::read(home.join(f)).is_ok(),
                "{f} is there to refuse"
            );
        }
        let sb = yukis_cli_sandbox(&home, &Requester::Owner)
            .build()
            .expect("a ruleset");
        for f in ["vilago-1.db", "vilago-1.db-wal", "vilago-1.db-shm"] {
            let p = home.join(f);
            assert!(
                run(&sb, &format!("cat {}", p.display())).contains("Permission denied"),
                "{f} read"
            );
            assert!(
                run(&sb, &format!("echo x >> {}", p.display())).contains("Permission denied"),
                "{f} written"
            );
        }
        drop(db);
    }

    /// **No turn reaches a person's signing key** (#2074; #2112 PR B, in
    /// `signing/people/<human>/`): it's at
    /// the home's top, beside `handoffs/`, which no grant a turn is built from
    /// names. Not the person's own turn, nor a job's, nor somebody else's: a
    /// read of the key and a listing of its folder are refused by the kernel.
    #[test]
    fn a_turn_never_reaches_the_signing_key() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        let home = vilago_core::test_support::scratch("vilago-signing-fence");
        let yuki = vilago_core::HumanId("yuki".into());
        crate::signing::make(&home, &yuki, true, 1).unwrap();
        let dir = crate::signing::key_folder(&home, &yuki).unwrap();
        let key = dir.join("key");
        // Positive control: the key is there, and this process reads it.
        assert!(std::fs::read(&key).is_ok(), "the key is there to refuse");
        for who in [
            Requester::Owner,
            Requester::System,
            Requester::Other {
                address: "mia@example.org".into(),
                party: None,
            },
        ] {
            let sb = yukis_cli_sandbox(&home, &who).build().expect("a ruleset");
            // Positive control: the turn reads its own workspace.
            std::fs::write(home.join("ws").join("note.txt"), "WSMARKER").unwrap();
            assert!(
                run(&sb, &format!("cat {}", home.join("ws/note.txt").display()))
                    .contains("WSMARKER"),
                "{who:?} can't read its own workspace"
            );
            for script in [
                format!("cat {}", key.display()),
                format!("ls {}", dir.display()),
                format!("cat {}", dir.join("public").display()),
            ] {
                assert!(
                    run(&sb, &script).contains("Permission denied"),
                    "{who:?}: {script}"
                );
            }
        }
    }

    /// **No turn reaches a key pasted on a card** (#1981): sealed, it's in
    /// `held-pastes.json` at the home's top, and the handoff key that opens
    /// it in `handoffs/keys/`, which no grant a turn is built from names.
    /// Opened, it's only in the harness's memory and the proxy's grant.
    #[test]
    fn a_turn_never_reaches_a_pasted_key() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        let home = vilago_core::test_support::scratch("vilago-paste-fence");
        let sealed = home.join("held-pastes.json");
        std::fs::write(&sealed, "PASTEMARKER").unwrap();
        let keys = home.join("handoffs").join("keys");
        std::fs::create_dir_all(&keys).unwrap();
        std::fs::write(keys.join("00112233445566778899aabbccddeeff"), "KEYMARKER").unwrap();
        for who in [
            Requester::Owner,
            Requester::System,
            Requester::Other {
                address: "mia@example.org".into(),
                party: None,
            },
        ] {
            let sb = yukis_cli_sandbox(&home, &who).build().expect("a ruleset");
            // Positive control: the turn reads its own workspace.
            std::fs::write(home.join("ws").join("note.txt"), "WSMARKER").unwrap();
            assert!(
                run(&sb, &format!("cat {}", home.join("ws/note.txt").display()))
                    .contains("WSMARKER"),
                "{who:?} can't read its own workspace"
            );
            for script in [
                format!("cat {}", sealed.display()),
                format!("ls {}", keys.display()),
                format!(
                    "cat {}",
                    keys.join("00112233445566778899aabbccddeeff").display()
                ),
            ] {
                let out = run(&sb, &script);
                assert!(
                    out.contains("Permission denied") && !out.contains("MARKER"),
                    "{who:?}: {script}: {out}"
                );
            }
        }
    }

    /// **A turn not asked by the person gets neither their mail nor their
    /// calendar** (#914): somebody else in a group, or a job its person did
    /// not set ("a scheduled action", `Requester::System`), reads neither
    /// directory -- **nor, since #1919, their crate registry**, which their
    /// next build runs. A job the person set runs as them (#900, #937) and
    /// does read them.
    #[test]
    fn a_turn_not_the_persons_reaches_neither_their_mail_nor_their_calendar() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        let home = vilago_core::test_support::scratch_root()
            .join(format!("vilago-fence-other-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let cal = config::Config::capabilities_calendar_dir(&home, "yuki");
        let mail = config::Config::capabilities_mail_dir(&home, "yuki");
        for d in [&cal, &mail] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(cal.join("e.ics"), "BEGIN:VEVENT CALMARKER").unwrap();
        for who in [
            Requester::Other {
                address: "mia@example.org".into(),
                party: None,
            },
            Requester::System,
        ] {
            let dirs = person_capability_dirs(&home, "yuki", &who, true).unwrap();
            assert!(dirs.is_empty(), "{who:?}: {dirs:?}");
            let sb = yukis_cli_sandbox(&home, &who).build().expect("a ruleset");
            let said = run(&sb, &format!("cat {}/e.ics 2>&1", cal.display()));
            assert!(
                !said.contains("CALMARKER"),
                "{who:?} read the calendar: {said}"
            );
        }
        // And the person's own turn does.
        let sb = yukis_cli_sandbox(&home, &Requester::Owner)
            .build()
            .expect("a ruleset");
        assert!(run(&sb, &format!("cat {}/e.ics", cal.display())).contains("CALMARKER"));
        // **But not in a chat with others in it** (#1852, #1863): no
        // calendar, which `read_calendar` gives free and busy, and no mail,
        // which isn't read there at all.
        let dirs = person_capability_dirs(&home, "yuki", &Requester::Owner, false).unwrap();
        assert_eq!(
            dirs,
            [config::Config::cargo_home(&home, "yuki")],
            "in a group"
        );
        std::fs::write(mail.join("m.eml"), "Subject: MAILMARKER").unwrap();
        let sb = yukis_cli_sandbox_in(&home, &Requester::Owner, false)
            .build()
            .expect("a ruleset");
        let said = run(&sb, &format!("cat {}/e.ics 2>&1", cal.display()));
        assert!(
            !said.contains("CALMARKER"),
            "a group's turn read the calendar: {said}"
        );
        let said = run(&sb, &format!("cat {}/m.eml 2>&1", mail.display()));
        assert!(
            !said.contains("MAILMARKER"),
            "a group's turn read the mail: {said}"
        );
        let sb = yukis_cli_sandbox(&home, &Requester::Owner)
            .build()
            .expect("a ruleset");
        assert!(run(&sb, &format!("cat {}/m.eml", mail.display())).contains("MAILMARKER"));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_turn_reaches_its_own_data_but_never_the_credential() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        let home = vilago_core::test_support::scratch_root()
            .join(format!("vilago-fence-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);

        // yuki is the turn's person; sam is another person whose subtree yuki
        // must not reach. The grant creates yuki's mail/calendar dirs; the
        // config dirs (harness-only, never granted) and sam's dirs are created
        // here so every refused path is a real one, not an absent one.
        let sb = yukis_cli_sandbox(&home, &Requester::Owner);

        let yuki_config = config::Config::capabilities_config_dir(&home, "yuki");
        let yuki_mail = config::Config::capabilities_mail_dir(&home, "yuki");
        let yuki_calendar = config::Config::capabilities_calendar_dir(&home, "yuki");
        let sam_config = config::Config::capabilities_config_dir(&home, "sam");
        let sam_mail = config::Config::capabilities_mail_dir(&home, "sam");
        for d in [&yuki_config, &sam_config, &sam_mail] {
            std::fs::create_dir_all(d).unwrap();
        }
        // The Gmail app password the harness wrote, in each person's config.
        std::fs::write(yuki_config.join("cred"), "YUKI-SECRET").unwrap();
        std::fs::write(sam_config.join("cred"), "SAM-SECRET").unwrap();

        // Positive control: both credentials are readable before anything
        // confines, so a later "Permission denied" is the fence and not a
        // missing file. yuki's included -- it is the harness (this process,
        // unconfined) reading it, which is exactly who is allowed to.
        assert_eq!(
            std::fs::read_to_string(yuki_config.join("cred")).unwrap(),
            "YUKI-SECRET"
        );
        assert_eq!(
            std::fs::read_to_string(sam_config.join("cred")).unwrap(),
            "SAM-SECRET"
        );

        let sb = sb.build().expect("a ruleset");

        // yuki writes its own mail and calendar stores (read-write) ...
        assert!(
            run(
                &sb,
                &format!("echo ok > {m}/w && cat {m}/w", m = yuki_mail.display())
            )
            .contains("ok"),
            "yuki must write its own mail store"
        );
        assert!(
            run(
                &sb,
                &format!("echo ok > {c}/w && cat {c}/w", c = yuki_calendar.display())
            )
            .contains("ok"),
            "yuki must write its own calendar store"
        );
        // ... but cannot read its OWN credential: config is harness-only, so a
        // prompt injection in an email cannot cat it and send it out.
        assert!(
            run(&sb, &format!("cat {}/cred", yuki_config.display())).contains("Permission denied"),
            "a turn must not read its own person's credential"
        );

        // The fence: sam's subtree is beyond every rule yuki's turn was given.
        assert!(
            run(&sb, &format!("cat {}/cred", sam_config.display())).contains("Permission denied"),
            "yuki must not read another person's credential"
        );
        assert!(
            run(&sb, &format!("echo x > {}/w", sam_mail.display())).contains("Permission denied"),
            "yuki must not write another person's mail store"
        );

        let _ = std::fs::remove_dir_all(&home);
    }
}

/// **A spawned CLI is stopped past its phase's ceiling** (#585): a held Claude
/// process by the bound on its reply, and a codex run by its deadline, each
/// the ceiling plus [`PAST_THE_CEILING`]. Stand-ins are spawned for real,
/// under a sandbox, with a zero ceiling.
#[cfg(test)]
mod a_cli_past_its_ceiling {
    use super::*;
    use crate::claude_code::held_agents;
    use crate::claude_code::ReplyTimedOut;
    use crate::claude_code::SPAWNED;

    /// A scratch directory holding `ws`, `cfg` and `tmp`, and the stand-in
    /// `script` as `cli` in it, run as [`cli_in`] says. `None` when this
    /// kernel cannot confine.
    pub(super) fn a_cli(tag: &str, script: &str) -> Option<(PathBuf, SpawnedCli)> {
        if !vilago_sandbox::landlock_for_tests() {
            return None;
        }
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-past-ceiling-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for sub in ["ws", "cfg", "tmp"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        let bin = d.join("cli");
        vilago_core::test_support::write_script(&bin, &format!("#!/usr/bin/sh\n{script}\n"))
            .unwrap();
        let cli = cli_in(&d, std::time::Duration::ZERO);
        Some((d, cli))
    }

    /// The stand-in in `d`, with `ceiling`, under a sandbox that can run it
    /// and write `d`.
    pub(super) fn cli_in(d: &Path, ceiling: std::time::Duration) -> SpawnedCli {
        // `/dev/null` as a real turn has it (`DEV_NODES`). Without it the
        // hang stand-in exited 0 at once on base, its `sleep 30 &` never
        // running; `sh` opening `/dev/null` as a background job's stdin is the
        // likely reason, inferred and not traced.
        let mut sb = vilago_sandbox::Sandbox::new()
            .rw(d)
            .rw("/dev/null")
            .ro("/usr")
            .ro("/etc")
            .ro("/proc");
        if Path::new("/lib64").exists() {
            sb = sb.ro("/lib64");
        }
        SpawnedCli {
            bin: d.join("cli"),
            ws: d.join("ws"),
            cfg: d.join("cfg"),
            tmp: d.join("tmp"),
            tmp_dir: None,
            home_dir: None,
            throwaway: None,
            model: None,
            effort: None,
            path: "/usr/bin:/bin".into(),
            environment: Vec::new(),
            sandbox: sb.build().expect("a ruleset"),
            ceiling,
            stop: None,
            rate: None,
            fork: false,
        }
    }

    fn ask<'a>(handle: Option<&'a str>) -> vilago_core::Ask<'a> {
        vilago_core::Ask {
            conversation: &[],
            system: "the rules",
            message: "hello",
            history: &[],
            handle,
            tools: &vilago_core::NoTools,
            images: &[],
            tool_budget: 0,
            work_turn: false,
        }
    }

    pub(super) fn codex(cli: SpawnedCli, d: &Path) -> Codex {
        Codex {
            cli,
            sock: d.join("pointer"),
            bridge: d.join("vilago"),
            native_tools: None,
            compact_at: crate::codex::compact_at(None),
        }
    }

    /// Whether `pid` is gone or a zombie, within two seconds: a group killed at
    /// the deadline is reaped by whoever inherits it, not at once.
    fn gone(pid: &str) -> bool {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            let zombie = stat
                .rsplit_once(')')
                .and_then(|(_, rest)| rest.split_whitespace().next())
                == Some("Z");
            if stat.is_empty() || zombie {
                return true;
            }
            if std::time::Instant::now() >= until {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// **A held Claude process that runs out of time is ended, not retried and
    /// not kept.** It answers the first message; then `hang` appears and it
    /// reads the second and says nothing. The second turn fails as
    /// [`ReplyTimedOut`] at the deadline, no second process is started for it
    /// -- a dead inherited process would get one -- and the session is not
    /// held afterwards, so no later turn reads a reply that comes late.
    #[test]
    fn a_held_claude_past_its_deadline_is_ended_and_not_retried() {
        let Some((d, cli)) = a_cli(
            "claude",
            &format!(
                "echo start >> {starts}\n\
                 while read -r _; do\n\
                   if [ ! -e {hang} ]; then\n\
                     echo '{{\"type\":\"result\",\"is_error\":false,\"result\":\"ok\"}}'\n\
                   fi\n\
                 done",
                starts = "\"$TMPDIR/starts\"",
                hang = "\"$TMPDIR/hang\"",
            ),
        ) else {
            return;
        };
        // Two runtimes over one stand-in, as two turns build two: the first
        // with time to answer under a loaded test run, the second with none.
        // The ceiling is not part of `built_from`, so the second finds the
        // first's process held.
        let claude = |cli: SpawnedCli| ClaudeCode {
            cli,
            sock: vilago_mcp::Endpoint {
                path: d.join("this-turn.sock"),
                secret: "0123456789abcdef".into(),
            },
            sockdir: d.join("tmp"),
            ptr: PointerFolder::under(&d),
            requester: vilago_tools::Requester::Owner,
            unattended: false,
            native_tools: None,
            oauth_token: None,
            tools_served: String::new(),
        };
        drop(cli);
        let r = claude(cli_in(&d, std::time::Duration::from_secs(20)));
        let first = vilago_core::Runtime::ask(&r, ask(None)).expect("the first turn answers");
        assert_eq!(first.text, "ok");
        let session = first.handle.expect("a session to resume");
        assert!(held_agents().lock().unwrap().contains_key(&session));

        std::fs::write(d.join("tmp/hang"), b"").unwrap();
        let r = claude(cli_in(&d, std::time::Duration::ZERO));
        let t = std::time::Instant::now();
        let e = vilago_core::Runtime::ask(&r, ask(Some(&session))).unwrap_err();
        let took = t.elapsed();
        let starts = std::fs::read_to_string(d.join("tmp/starts")).unwrap_or_default();
        let held = held_agents().lock().unwrap().contains_key(&session);
        let _ = std::fs::remove_dir_all(&d);

        assert!(
            e.downcast_ref::<ReplyTimedOut>().is_some(),
            "it ran out of time: {e:#}"
        );
        // The stand-in never answers, so only the kill ends this: the bound
        // is room for a loaded run (#671), not a measure of the ceiling.
        assert!(took < std::time::Duration::from_secs(20), "took {took:?}");
        assert_eq!(starts.lines().count(), 1, "no second process: {starts:?}");
        assert!(!held, "a process that ran out of time is not kept");
    }

    /// **A codex that runs past its deadline is killed, with what it started**
    /// (#585). It had no deadline: a hung one ran until it ended by itself.
    ///
    /// **A five-second ceiling, not none** (#671). With none the deadline is
    /// half a second, and in a gate at load 16-22 that passed before the
    /// stand-in had started its sleep, so there was no pid to check. The kill
    /// still comes well before the stand-in's own 30 s.
    #[test]
    fn a_codex_past_its_deadline_is_killed_with_its_group() {
        let Some((d, mut cli)) = a_cli(
            "codex-hang",
            "cat > /dev/null\nsleep 30 &\necho $! > \"$TMPDIR/sleep\"\nwait",
        ) else {
            return;
        };
        cli.ceiling = std::time::Duration::from_secs(5);
        let c = codex(cli, &d);
        let t = std::time::Instant::now();
        let e = vilago_core::Runtime::ask(&c, ask(None)).unwrap_err();
        let took = t.elapsed();
        let sleep = std::fs::read_to_string(d.join("tmp/sleep")).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&d);
        // The stand-in would end by itself at 30 s; well under that is the
        // kill, with room for a loaded run (#671).
        assert!(took < std::time::Duration::from_secs(15), "took {took:?}");
        assert!(format!("{e:#}").contains("no answer within"), "{e:#}");
        assert!(!sleep.trim().is_empty(), "the stand-in started its sleep");
        assert!(gone(sleep.trim()), "the sleep it started outlived the kill");
    }

    /// **A codex fork's fallback gets what's left of the turn** (j2's review
    /// of #2288, 3): one deadline for both runs, as Claude's has. The fork
    /// takes 3 s of a 4.5 s deadline and fails; the new thread would take 3
    /// more, so it's killed. With a new deadline of its own it answered.
    #[test]
    fn a_codex_forks_fallback_gets_only_the_time_thats_left() {
        let Some((d, mut cli)) = a_cli(
            "codex-fork-left",
            "if [ \"$1\" = exec ] && [ \"$2\" = --help ]; then\n\
             printf 'Commands:\\n  resume  Resume\\n  fork    Fork\\n  help    Help\\n'; exit 0; fi\n\
             cat > /dev/null\nsleep 3\n\
             if [ \"$2\" = fork ]; then echo 'Error: no rollout found' >&2; exit 1; fi\n\
             printf '{\"type\":\"thread.started\",\"thread_id\":\"t-new\"}\\n'\n\
             printf '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"done\"}}\\n'",
        ) else {
            return;
        };
        cli.ceiling = std::time::Duration::from_secs(4);
        cli.fork = true;
        let c = codex(cli, &d);
        let t = std::time::Instant::now();
        let r = vilago_core::Runtime::ask(&c, ask(Some("t-trunk")));
        let took = t.elapsed();
        let _ = std::fs::remove_dir_all(&d);
        let e = r
            .map(|a| a.text)
            .expect_err("the fallback ran past the turn's deadline");
        assert!(format!("{e:#}").contains("no answer within"), "{e:#}");
        assert!(took < std::time::Duration::from_secs(6), "took {took:?}");
    }

    /// **A codex run is in `SPAWNED` while it runs, and not after** (#585), so
    /// a stop with no supervisor signals it. It was never added.
    #[test]
    fn a_codex_run_is_in_the_spawned_set_while_it_runs() {
        let Some((d, mut cli)) = a_cli(
            "codex-held",
            "cat > /dev/null\necho $$ > \"$TMPDIR/pid\"\nsleep 1\n\
             printf '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"done\"}}\\n'",
        ) else {
            return;
        };
        cli.ceiling = std::time::Duration::from_secs(20);
        let c = codex(cli, &d);
        let running = std::thread::spawn(move || vilago_core::Runtime::ask(&c, ask(None)));
        let pidfile = d.join("tmp/pid");
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::fs::read_to_string(&pidfile).map_or(true, |p| p.trim().is_empty()) {
            assert!(
                std::time::Instant::now() < until,
                "the stand-in never started"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let during = SPAWNED.keys().contains(&pid);
        let answer = running.join().unwrap();
        let after = SPAWNED.keys().contains(&pid);
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(answer.expect("it answers").text, "done");
        assert!(during, "a running codex is not in SPAWNED");
        assert!(!after, "a finished codex is still in SPAWNED");
    }

    /// **A long event stream still gives its answer and its thread** (#585).
    /// Three MiB of command events sit between `thread.started` and the
    /// answer, and no `-o` file is written, so both have to come from the ends
    /// of stdout that are kept.
    #[test]
    fn a_long_codex_event_stream_keeps_its_thread_and_its_answer() {
        let Some((d, mut cli)) = a_cli(
            "codex-long",
            "cat > /dev/null\n\
             echo '{\"type\":\"thread.started\",\"thread_id\":\"t-long\"}'\n\
             yes '{\"type\":\"item.started\",\"item\":{\"type\":\"command_execution\"}}' | head -c 3145728\n\
             echo\n\
             echo '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"at the end\"}}'",
        ) else {
            return;
        };
        cli.ceiling = std::time::Duration::from_secs(20);
        let c = codex(cli, &d);
        let answer = vilago_core::Runtime::ask(&c, ask(None));
        let _ = std::fs::remove_dir_all(&d);
        let answer = answer.expect("it answers");
        assert_eq!(answer.text, "at the end");
        assert_eq!(answer.handle.as_deref(), Some("t-long"));
    }

    /// A file outside the agent's directories, holding `SECRET`, and a link
    /// to it at `name` in the stand-in's TMPDIR.
    fn a_link_in_tmp_to_a_secret(d: &Path, name: &str) -> PathBuf {
        let secret = d.join("secret.txt");
        std::fs::write(&secret, "SECRET").unwrap();
        std::os::unix::fs::symlink(&secret, d.join("tmp").join(name)).unwrap();
        secret
    }

    /// **A link planted at a picture's name is removed, not written through**
    /// (deploy's review of #608). The agent can write the directory, so a
    /// plain write would put the picture wherever the link points --
    /// `config.toml`, say. A run's names carry its nonce since #619 and are
    /// not known in advance; the nonce is fixed here so the link can be.
    #[test]
    fn a_link_at_a_pictures_name_is_not_written_through() {
        let Some((d, _)) = a_cli("pic-link", "cat > /dev/null") else {
            return;
        };
        let secret = a_link_in_tmp_to_a_secret(&d, "in-n1-0.png");
        let tmp = d.join("tmp");
        let held = std::sync::Arc::new(vilago_core::atomic::Dir::open_nofollow(&tmp).unwrap());
        let p = crate::codex::Pictures::write(
            &held,
            &tmp,
            "n1",
            &[vilago_core::Seen {
                media_type: "image/png".into(),
                base64: "iVBORw0KGgo=".into(),
                name: "dot.png".into(),
            }],
        )
        .unwrap();
        let there = std::fs::symlink_metadata(&p.0[0]).unwrap();
        let untouched = std::fs::read_to_string(&secret).unwrap();
        drop(p);
        let _ = std::fs::remove_dir_all(&d);
        assert!(there.is_file(), "the picture is a file of its own");
        assert_eq!(untouched, "SECRET", "the link's target was written");
    }

    /// **Codex's answer file is read without following a link** (deploy's
    /// review of #608). The stand-in -- the agent, as far as the harness can
    /// tell -- puts a link to a file it cannot otherwise show at its `-o` file
    /// and answers nothing else; the harness must not post the file.
    #[test]
    fn a_link_at_codexs_answer_file_is_not_read_as_the_answer() {
        let Some((d, cli)) = a_cli(
            "last-link",
            "cat > /dev/null\n\
             next=\n\
             for a in \"$@\"; do [ -n \"$next\" ] && o=$a; next=; [ \"$a\" = -o ] && next=1; done\n\
             ln -s \"$SECRET_FILE\" \"$o\"",
        ) else {
            return;
        };
        let secret = d.join("secret.txt");
        std::fs::write(&secret, "SECRET").unwrap();
        let mut cli = cli;
        cli.ceiling = std::time::Duration::from_secs(20);
        cli.environment = vec![("SECRET_FILE".into(), secret.display().to_string())];
        let c = codex(cli, &d);
        let out = vilago_core::Runtime::ask(&c, ask(None));
        let _ = std::fs::remove_dir_all(&d);
        match out {
            Ok(a) => panic!("the linked file was posted as the answer: {:?}", a.text),
            Err(e) => assert!(!format!("{e:#}").contains("SECRET"), "{e:#}"),
        }
    }

    /// **A Claude session's system prompt is not written through a link**
    /// (deploy's review of #608). The agent can read its session id from its
    /// transcripts, so it can plant a link at `system-<session>.txt` before
    /// the session's process next starts.
    #[test]
    fn a_link_at_a_sessions_system_file_is_not_written_through() {
        let Some((d, _)) = a_cli(
            "sys-link",
            "while read -r _; do\n\
               echo '{\"type\":\"result\",\"is_error\":false,\"result\":\"ok\"}'\n\
             done",
        ) else {
            return;
        };
        let secret = a_link_in_tmp_to_a_secret(&d, "system-s-known.txt");
        let r = ClaudeCode {
            cli: cli_in(&d, std::time::Duration::from_secs(20)),
            sock: vilago_mcp::Endpoint {
                path: d.join("this-turn.sock"),
                secret: "0123456789abcdef".into(),
            },
            sockdir: d.join("tmp"),
            ptr: PointerFolder::under(&d),
            requester: vilago_tools::Requester::Owner,
            unattended: false,
            native_tools: None,
            oauth_token: None,
            tools_served: String::new(),
        };
        let answer = vilago_core::Runtime::ask(&r, ask(Some("s-known")));
        held_agents().lock().unwrap().remove("s-known");
        let untouched = std::fs::read_to_string(&secret).unwrap();
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(answer.expect("it answers").text, "ok");
        assert_eq!(
            untouched, "SECRET",
            "the system prompt went through the link"
        );
    }
}

/// **The conformance suite, run on both spawned runtimes** (#588). It ran on
/// the routed adapter and a stand-in fake; `ClaudeCode` and `Codex` never ran
/// it. Hermetic: each runtime is the real adapter, spawning a stand-in CLI
/// under a sandbox. What the suite checks of a runtime that keeps its own
/// conversation: a turn completes with text, a handle comes back and is taken
/// back as the same handle, and the tool-surface checks are not its to have.
#[cfg(test)]
mod conformance_on_the_clis {
    use super::a_cli_past_its_ceiling::{a_cli, cli_in, codex};
    use super::*;
    use crate::claude_code::held_agents;
    use crate::state::dirs_home;
    use vilago_core::conformance::{run, Outcome, Report};

    fn outcome(r: &Report, name: &str) -> Outcome {
        r.checks
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("no {name} in {}", r.summary()))
            .outcome
            .clone()
    }

    /// What every spawned runtime must report, whichever CLI it is.
    fn conforms(r: &Report) {
        assert!(r.passed(), "{}", r.summary());
        assert_eq!(
            outcome(r, "a_turn_completes"),
            Outcome::Pass,
            "{}",
            r.summary()
        );
        assert_eq!(
            outcome(r, "a_handle_it_returned_is_taken_back"),
            Outcome::Pass,
            "{}",
            r.summary()
        );
        assert!(
            matches!(
                outcome(r, "the_tool_budget_is_a_ceiling"),
                Outcome::NotApplicable(_)
            ),
            "{}",
            r.summary()
        );
    }

    /// **Claude Code**: the adapter holds one process per session, so the
    /// suite's second turn, given the first's handle, is answered by the same
    /// process and hands back the same session id.
    #[test]
    fn claude_code_passes_the_conformance_suite() {
        let Some((d, _)) = a_cli(
            "conform-claude",
            "while read -r _; do\n\
               echo '{\"type\":\"result\",\"is_error\":false,\"result\":\"hello\"}'\n\
             done",
        ) else {
            return;
        };
        let r = ClaudeCode {
            cli: cli_in(&d, std::time::Duration::from_secs(20)),
            sock: vilago_mcp::Endpoint {
                path: d.join("this-turn.sock"),
                secret: "0123456789abcdef".into(),
            },
            sockdir: d.join("tmp"),
            ptr: PointerFolder::under(&d),
            requester: vilago_tools::Requester::Owner,
            unattended: false,
            native_tools: None,
            oauth_token: None,
            tools_served: String::new(),
        };
        let report = run(&r);
        // Held processes are process-wide; end the ones this test started.
        held_agents()
            .lock()
            .unwrap()
            .retain(|_, l| !l.sys_file.starts_with(&d));
        let _ = std::fs::remove_dir_all(&d);
        conforms(&report);
    }

    /// **Codex**: the thread id is read back from `thread.started`, and a
    /// resumed run reports the thread it resumed. The stand-in answers a
    /// fresh run with a thread of its own and a resume with the one it was
    /// given, as codex does.
    #[test]
    fn codex_passes_the_conformance_suite() {
        let Some((d, _)) = a_cli(
            "conform-codex",
            "cat > /dev/null\n\
             id=t-conform-$$\n\
             [ \"$2\" = resume ] && id=$3\n\
             printf '{\"type\":\"thread.started\",\"thread_id\":\"%s\"}\\n' \"$id\"\n\
             printf '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"hello\"}}\\n'",
        ) else {
            return;
        };
        let c = codex(cli_in(&d, std::time::Duration::from_secs(20)), &d);
        let report = run(&c);
        let _ = std::fs::remove_dir_all(&d);
        conforms(&report);
    }

    /// **The suite against a real CLI** (#588): run by name with `--ignored`,
    /// the CLI chosen by `VILAGO_CONFORMANCE_CLI=claude` or `codex`. Skipped
    /// without it. Yuki runs it; it costs two turns on the host's account.
    ///
    /// **A smoke test of the whole path, and named as one.** Its resume check
    /// re-proves the CLI's own resume, which is the CLI's to have (Yuki,
    /// 2026-09-28: test our adaptations, not the tool); the hermetic tests
    /// above are what check the adapter. This one is for an adapter that no
    /// longer fits the CLI it spawns -- a flag renamed, an event reshaped.
    ///
    /// - **The binary** is found as a turn finds it (`find_agent_bin`), never
    ///   the mise shim on `PATH`.
    /// - **Claude** runs on a setup-token read from
    ///   `VILAGO_CONFORMANCE_TOKEN_FILE`, on the token descriptor as a turn's
    ///   is, with a scratch config directory -- never a copy of the host's
    ///   login (#269).
    /// - **Codex** runs with the host's own `~/.codex` as `CODEX_HOME`: its
    ///   own directory, not a copy.
    /// - **The sandbox** reads everywhere, writes only the scratch directories
    ///   (and, for codex, its home), and reaches the network.
    #[test]
    #[ignore]
    fn live_conformance_on_a_real_cli() {
        let which = std::env::var("VILAGO_CONFORMANCE_CLI").unwrap_or_default();
        let cli = match which.as_str() {
            "claude" => Cli::Claude,
            "codex" => Cli::Codex,
            _ => {
                eprintln!("skipping: set VILAGO_CONFORMANCE_CLI=claude or codex");
                return;
            }
        };
        let (bin, found) = find_agent_bin(cli, None).expect("the CLI, as a turn finds it");
        eprintln!("{} at {} ({found:?})", cli.label(), bin.display());
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-live-conformance-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for sub in ["ws", "cfg", "tmp"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        let codex_home = dirs_home().join(".codex");
        let mut sb = vilago_sandbox::Sandbox::new()
            .ro("/")
            .rw(&d)
            .allow_network();
        for p in vilago_tools::DEV_NODES {
            if Path::new(p).exists() {
                sb = sb.rw(p);
            }
        }
        if cli == Cli::Codex {
            sb = sb.rw(&codex_home);
        }
        let spawned = SpawnedCli {
            bin,
            ws: d.join("ws"),
            cfg: match cli {
                Cli::Claude => d.join("cfg"),
                Cli::Codex => codex_home,
            },
            tmp: d.join("tmp"),
            tmp_dir: None,
            home_dir: None,
            throwaway: None,
            model: None,
            effort: None,
            path: "/usr/local/bin:/usr/bin:/bin".into(),
            environment: Vec::new(),
            sandbox: sb.build().expect("a ruleset"),
            ceiling: Phase::Answer.ceiling(),
            stop: None,
            rate: None,
            fork: false,
        };
        let report = match cli {
            Cli::Claude => {
                let token = std::env::var("VILAGO_CONFORMANCE_TOKEN_FILE")
                    .ok()
                    .and_then(|f| std::fs::read_to_string(f).ok())
                    .map(|t| vilago_core::Secret::from(t.trim()))
                    .expect("VILAGO_CONFORMANCE_TOKEN_FILE names a setup-token (#269)");
                let r = ClaudeCode {
                    cli: spawned,
                    sock: vilago_mcp::Endpoint {
                        path: d.join("this-turn.sock"),
                        secret: "0123456789abcdef".into(),
                    },
                    sockdir: d.join("tmp"),
                    ptr: PointerFolder::under(&d),
                    requester: vilago_tools::Requester::Owner,
                    unattended: false,
                    native_tools: Some(""),
                    oauth_token: Some(token),
                    tools_served: String::new(),
                };
                let report = vilago_core::conformance::run(&r);
                held_agents()
                    .lock()
                    .unwrap()
                    .retain(|_, l| !l.sys_file.starts_with(&d));
                report
            }
            Cli::Codex => vilago_core::conformance::run(&codex(spawned, &d)),
        };
        let _ = std::fs::remove_dir_all(&d);
        println!("{}", report.summary());
        conforms(&report);
    }

    /// **The control**: a codex that answers a resume with a new thread fails
    /// the suite. Without it, a check that passed everything would pass the
    /// two above.
    #[test]
    fn a_codex_that_starts_a_new_thread_on_resume_fails_the_suite() {
        let Some((d, _)) = a_cli(
            "conform-codex-new",
            "cat > /dev/null\n\
             printf '{\"type\":\"thread.started\",\"thread_id\":\"t-%s\"}\\n' \"$$\"\n\
             printf '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"hello\"}}\\n'",
        ) else {
            return;
        };
        let c = codex(cli_in(&d, std::time::Duration::from_secs(20)), &d);
        let report = run(&c);
        let _ = std::fs::remove_dir_all(&d);
        assert!(
            matches!(
                outcome(&report, "a_handle_it_returned_is_taken_back"),
                Outcome::Fail(_)
            ),
            "{}",
            report.summary()
        );
    }
}

/// **A turn's sockets fit under the live home with the longest names**
/// (#1200's follow-up; deploy's review of it). A Unix socket's path is at
/// most 107 bytes, and these are built from the person's id and the
/// agent's: four letters at most for a person (`naming`'s
/// `a_prefix_is_at_most_four_letters`), and that and a `u32` for an agent.
/// - **The turn's tool socket** ([`TurnSocket::make`]), a spawned turn's
///   and a routed turn's shim endpoint alike.
/// - **agent-browser's daemon's**, at `$HOME/.agent-browser/<session>.sock`.
///   HOME is the workspace, for a spawned CLI (Claude Code, Codex) and for a
///   routed turn's `run`. An envoy has no browser (`prompt::cli_env`); a ring
///   note's turn and a group's with a visitor are refused `chrome_start`
///   and have no shell to run agent-browser in.
///
/// Chrome's own socket is under the home alone, and `vilago_browser::host`
/// refuses a home with no room for it.
#[cfg(test)]
mod sockets_with_the_longest_names {
    use super::*;

    const SOCKET_MAX: usize = 107;

    fn live() -> &'static Path {
        let home = include_str!("../../../deploy/Containerfile")
            .lines()
            .find_map(|l| l.strip_prefix("ENV VILAGO_HOME="))
            .expect("the Containerfile names the harness's home");
        Path::new(home)
    }

    fn fits(what: &str, socket: &Path) {
        let n = socket.as_os_str().len();
        assert!(
            n <= SOCKET_MAX,
            "{what}: {n} bytes on a live install, at most {SOCKET_MAX}: {}",
            socket.display()
        );
    }

    /// The longest names: a person whose shorter prefixes are all taken,
    /// and their agent numbered `u32::MAX`.
    fn longest() -> InstanceKey {
        let person = vilago_core::naming::prefix("Bartholomew", &["b", "ba", "bar"]);
        assert_eq!(person, "bart");
        let agent = vilago_core::serial(&person, u32::MAX);
        assert_eq!(agent.len(), 14);
        InstanceKey::new(&person, &agent)
    }

    #[test]
    fn a_turns_tool_socket_fits() {
        let key = longest();
        let short = vilago_core::test_support::short_scratch();
        let t = TurnSocket::make(&short, &key).unwrap();
        let below = t.endpoint.path.strip_prefix(&short).unwrap();
        fits("the tool socket", &live().join(below));
    }

    #[test]
    fn agent_browsers_socket_fits() {
        let key = longest();
        let ws = workspace_for(live(), &key, &ConvId("c".into()), false);
        let socket = ws
            .join(".agent-browser")
            .join(format!("{}.sock", browser_session()));
        fits("agent-browser's socket", &socket);
    }
}

/// **The wall round an agent's commands** (Ponto step 16b): the CLI's
/// sandbox, and a turn's `run`, where `egress` put it up for the home.
#[cfg(test)]
mod behind_the_wall_tests {
    use super::behind_the_wall;
    use crate::general_tests::fixtures::call_scratch;
    use crate::state::{save_state, State};
    use vilago_core::{ponto, ConvId, InstanceKey};
    use vilago_sandbox::Sandbox;
    use vilago_tools::Requester;

    fn lease(home: &std::path::Path) -> crate::proxy::Lease {
        let key = InstanceKey::new("yuki", "j1");
        let turn = ponto::Turn {
            agent: key.clone(),
            started_by: ponto::StartedBy::TheirPerson,
            envoy: false,
            place: ponto::Place::TheirOneToOne,
            unattended: false,
        };
        let asker = crate::held::Asker {
            conv: ConvId("d:yuki".into()),
            turn: vilago_core::TurnId::generated("test"),
            task: None,
            operator: None,
        };
        crate::proxy::apply(home, &key, &mut Vec::new(), &turn, asker).expect("a lease")
    }

    /// **A spawned CLI starts in a network namespace of its own where the
    /// wall is up, and in the harness's where it isn't**: its sandbox as
    /// `Place::start` makes it, through a real child. **And the host's
    /// resolver is dialled only where it isn't**: a folder with a socket
    /// stands in for one. Skipped where no namespace is allowed; the
    /// resolver's part below ABI 9, where no unix socket is checked.
    #[test]
    fn a_spawned_cli_is_behind_the_wall_where_it_is_up() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        if let Err(e) = vilago_sandbox::netns::probe() {
            eprintln!("skipping: no namespace of its own here: {e:#}");
            return;
        }
        let checked = vilago_sandbox::abi_version() >= vilago_sandbox::ABI_RESOLVE_UNIX;
        let ours = std::fs::read_link("/proc/self/ns/net").unwrap();
        let resolver = vilago_core::test_support::short_scratch();
        std::fs::create_dir_all(&resolver).unwrap();
        let socket = resolver.join("r.sock");
        let _listening = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let resolver = resolver.to_string_lossy().into_owned();
        for walled in [false, true] {
            let home = vilago_core::test_support::scratch(&format!("cli-wall-{walled}"));
            let _proxy = crate::proxy::Fake::on(&home);
            if walled {
                crate::egress::put_up(&home);
            }
            let lease = lease(&home);
            let sb = behind_the_wall(
                &home,
                &InstanceKey::new("yuki", "j1"),
                Some(&lease),
                Sandbox::new().ro("/").allow_network(),
                &[resolver.as_str()],
            )
            .build()
            .unwrap();
            let mut cmd = std::process::Command::new("python3");
            cmd.args([
                "-c",
                "import os, socket, sys\n\
                 print(os.readlink('/proc/self/ns/net'))\n\
                 s = socket.socket(socket.AF_UNIX)\n\
                 try:\n    s.connect(sys.argv[1]); print('dialled')\n\
                 except OSError: print('refused')\n",
            ])
            .arg(&socket);
            sb.confine(&mut cmd);
            let out = cmd.output().unwrap();
            assert!(out.status.success(), "{out:?}");
            let said = String::from_utf8_lossy(&out.stdout);
            let mut lines = said.lines();
            let theirs = lines.next().unwrap_or_default();
            assert_eq!(
                theirs != ours.to_string_lossy(),
                walled,
                "walled {walled}: {theirs}"
            );
            if checked {
                let dialled = if walled { "refused" } else { "dialled" };
                assert_eq!(lines.next(), Some(dialled), "walled {walled}");
            }
        }
    }

    /// **`Place::start` puts the CLI's sandbox behind the wall before it's
    /// built**: code, not a comment.
    #[test]
    fn place_start_puts_the_cli_behind_the_wall() {
        let src: String = include_str!("spawn_place.rs")
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        let start = src
            .find("pub(crate) fn start(self, s: Start<'_>)")
            .expect("Place::start");
        let body = &src[start..];
        let body = &body[..body.find("\n    }\n").expect("its end")];
        let wall = body
            .find("lease: end_proxy.as_ref(),")
            .expect("Place::start no longer hands the CLI's sandbox its lease");
        let built = body
            .find(".build()?")
            .expect("Place::start builds the sandbox");
        assert!(wall < built, "behind the wall after it was built");
        // **And `cli_sandbox` puts it there** (#1525), through the shared
        // recipe.
        let f = src.find("pub(crate) fn cli_sandbox(").expect("cli_sandbox");
        let f = &src[f..f + src[f..].find("\n}\n").expect("its end")];
        assert!(
            f.contains("let wall = lease.and_then(|l| crate::egress::wall(home, key, l));")
                && f.contains("wall: wall.as_ref(),"),
            "cli_sandbox no longer puts the CLI behind the wall"
        );
    }

    /// **A turn's `run` is behind the wall where it's up** (Ponto step
    /// 16b): built through `tool_wiring`, as a turn builds it, with a proxy
    /// running for its home. Not where the wall isn't up.
    #[test]
    fn a_turns_run_is_behind_the_wall_where_it_is_up() {
        for walled in [false, true] {
            let home = call_scratch(&format!("run-wall-{walled}"));
            let mut st = State::default();
            st.registry.add_human("yuki", "Yuki", "yuki@x");
            let yuki = vilago_core::HumanId("yuki".into());
            st.registry.add_instance(&yuki, "j1", 1, "j1@x");
            save_state(&home, &st).unwrap();
            let _proxy = crate::proxy::Fake::on(&home);
            if walled {
                crate::egress::put_up(&home);
            }
            let activity = std::sync::Arc::new(std::sync::Mutex::new(
                vilago_core::activity::State::armed(std::time::Instant::now(), 1),
            ));
            let (make, _) = crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
                routed: false,
                follows: &[],
                home: &home,
                cfg: None,
                key: &InstanceKey::new("yuki", "j1"),
                conv: &ConvId("room".into()),
                conv_name: "room",
                turn: &vilago_core::TurnId::generated("test"),
                requester: &Requester::Owner,
                unattended: false,
                audience: &None,
                asked_by: None,
                humans: &st.registry,
                member_of: &std::collections::BTreeSet::new(),
                seat_rows: None,
                check_openpgp: None,
                envoys_kept_out: &Default::default(),
                others: &[],
                here: None,
                task: None,
                seated: false,
                soul: &vilago_core::soul::Soul::Default,
                activity,
            });
            let ctx = make();
            assert_eq!(
                ctx.for_a_command().wall.as_ref().map(|w| w.port),
                walled.then_some(4711),
                "walled {walled}"
            );
        }
    }
}

/// **What each kind of turn's CLI sandbox grants, pinned** (#1525):
/// rendered by `Sandbox::rules`, the device nodes left out, as they're the
/// host's. Changed only on purpose.
#[cfg(test)]
mod a_cli_sandbox_recipe {
    use super::*;

    fn cli_case(case: &str, t: &Path) -> Vec<String> {
        for d in [
            "ws",
            "room",
            "tmp",
            "ring",
            "visiting",
            "own",
            "cfg",
            "sock",
            "ptr",
            "bin",
            "shims",
            "share",
            "chat/home",
            "tools",
        ] {
            std::fs::create_dir_all(t.join(d)).unwrap();
        }
        let key = InstanceKey::new("yuki", "j1");
        let bob = Requester::Other {
            address: "bob@x".into(),
            party: None,
        };
        let (ws, room, tmp, cfg) = (t.join("ws"), t.join("room"), t.join("tmp"), t.join("cfg"));
        let (sock, ptr, shims) = (t.join("sock"), t.join("ptr"), t.join("shims"));
        let (share, home_dir) = (t.join("share"), t.join("chat/home"));
        let (ring, visiting, own) = (t.join("ring"), t.join("visiting"), t.join("own"));
        let bin = [t.join("bin")];
        let tools = [t.join("tools")];
        let skills = t.join("no-skills");
        let plain = CliGrants {
            home: t,
            key: &key,
            requester: &Requester::Owner,
            cli: Cli::Claude,
            ws: &ws,
            room: &room,
            tmp: &tmp,
            own: false,
            reduced: false,
            visitor: false,
            envoy: false,
            held: None,
            envoy_home: None,
            apart: None,
            closed: false,
            run_cfg: &cfg,
            sockdir: &sock,
            ptr: &ptr,
            bin_dirs: &bin,
            shims: &shims,
            skills_plugin: &skills,
            share: Some(&share),
            writes_share: true,
            private: true,
            lease: None,
            resolvers: &[],
            toolchains: &tools,
        };
        let g = match case {
            "plain" => plain,
            "ring" => CliGrants {
                reduced: true,
                held: Some(&ring),
                writes_share: false,
                ..plain
            },
            "apart" => CliGrants {
                requester: &bob,
                apart: Some(&own),
                writes_share: false,
                ..plain
            },
            // **Cut down** (#1133): no workspace, and no share folder, which
            // only a one-to-one or a personal group has.
            "closed" => CliGrants {
                requester: &bob,
                apart: Some(&own),
                closed: true,
                share: None,
                writes_share: false,
                ..plain
            },
            "visitor-claude" => CliGrants {
                own: true,
                visitor: true,
                held: Some(&visiting),
                share: None,
                ..plain
            },
            "visitor-codex" => CliGrants {
                cli: Cli::Codex,
                own: true,
                visitor: true,
                held: Some(&visiting),
                share: None,
                ..plain
            },
            "envoy" => CliGrants {
                requester: &Requester::System,
                envoy: true,
                envoy_home: Some(&home_dir),
                share: None,
                ..plain
            },
            other => panic!("no case {other}"),
        };
        let exe = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .display()
            .to_string();
        let rules: Vec<String> = cli_sandbox(g)
            .unwrap()
            .rules()
            .into_iter()
            .map(|r| r.replace(&exe, "<exe>"))
            .collect();
        let t = t.display().to_string();
        let mut out: Vec<String> = rules
            .into_iter()
            .filter(|r| !r.starts_with("rw /dev/"))
            .map(|r| r.replace(&t, "<t>"))
            .collect();
        out.sort();
        out
    }

    /// **A pin as this host has it** (#1561's review, 1): `/lib64` only where
    /// it is, as the recipe grants it -- arm64 has none.
    fn on_this_host(want: Vec<&str>) -> Vec<&str> {
        let lib64 = Path::new("/lib64").exists();
        want.into_iter()
            .filter(|g| lib64 || *g != "ro /lib64")
            .collect()
    }

    /// **Each kind of turn's CLI sandbox grants what it did** (#1525):
    /// pinned before the recipe was shared with `run`'s, and unchanged by it.
    #[test]
    fn each_kind_of_turns_cli_sandbox_is_pinned() {
        let t = vilago_core::test_support::scratch("cli-recipe");
        let pinned: [(&str, Vec<&str>); 7] = [
            (
                "plain",
                vec![
                    "network",
                    "ro /etc",
                    "ro /lib64",
                    "ro /proc",
                    "ro /usr",
                    "ro <exe>",
                    "ro <t>/bin",
                    "ro <t>/ptr",
                    "ro <t>/shims",
                    "ro <t>/tools",
                    "ro+sockets <t>/sock",
                    "rw <t>/cfg",
                    "rw <t>/h/yuki/capabilities/calendar",
                    "rw <t>/h/yuki/capabilities/mail",
                    "rw <t>/h/yuki/cargo",
                    "rw <t>/room",
                    "rw <t>/share",
                    "rw <t>/ws",
                ],
            ),
            (
                "ring",
                vec![
                    "network",
                    "ro /etc",
                    "ro /lib64",
                    "ro /proc",
                    "ro /usr",
                    "ro <exe>",
                    "ro <t>/bin",
                    "ro <t>/ptr",
                    "ro <t>/room",
                    "ro <t>/share",
                    "ro <t>/shims",
                    "ro <t>/tools",
                    "ro <t>/ws",
                    "ro+sockets <t>/sock",
                    "rw <t>/cfg",
                    "rw <t>/ring",
                ],
            ),
            (
                "apart",
                vec![
                    "network",
                    "ro /etc",
                    "ro /lib64",
                    "ro /proc",
                    "ro /usr",
                    "ro <exe>",
                    "ro <t>/bin",
                    "ro <t>/ptr",
                    "ro <t>/share",
                    "ro <t>/shims",
                    "ro <t>/tools",
                    "ro <t>/ws",
                    "ro+sockets <t>/sock",
                    "rw <t>/cfg",
                    "rw <t>/own",
                    "rw <t>/room",
                ],
            ),
            (
                "closed",
                vec![
                    "network",
                    "ro /etc",
                    "ro /lib64",
                    "ro /proc",
                    "ro /usr",
                    "ro <exe>",
                    "ro <t>/bin",
                    "ro <t>/ptr",
                    "ro <t>/shims",
                    "ro <t>/tools",
                    "ro+sockets <t>/sock",
                    "rw <t>/cfg",
                    "rw <t>/own",
                    "rw <t>/room",
                ],
            ),
            (
                "visitor-claude",
                vec![
                    "network",
                    "own /proc",
                    "ro /etc",
                    "ro /lib64",
                    "ro /usr",
                    "ro <exe>",
                    "ro <t>/bin",
                    "ro <t>/ptr",
                    "ro <t>/shims",
                    "ro <t>/tools",
                    "ro+sockets <t>/sock",
                    "rw <t>/cfg",
                    "rw <t>/room",
                    "rw <t>/visiting",
                ],
            ),
            (
                "visitor-codex",
                vec![
                    "network",
                    "ro /etc",
                    "ro /lib64",
                    "ro /proc",
                    "ro /usr",
                    "ro <exe>",
                    "ro <t>/bin",
                    "ro <t>/ptr",
                    "ro <t>/shims",
                    "ro <t>/tools",
                    "ro+sockets <t>/sock",
                    "rw <t>/cfg",
                    "rw <t>/room",
                    "rw <t>/visiting",
                ],
            ),
            (
                "envoy",
                vec![
                    "network",
                    "own /proc",
                    "ro /etc",
                    "ro /lib64",
                    "ro /usr",
                    "ro <exe>",
                    "ro <t>/bin",
                    "ro <t>/ptr",
                    "ro <t>/room",
                    "ro <t>/tools",
                    "ro+sockets <t>/sock",
                    "rw <t>/cfg",
                    "rw <t>/chat/home",
                    "rw <t>/tmp",
                    "rw <t>/ws",
                ],
            ),
        ];
        for (case, want) in pinned {
            assert_eq!(cli_case(case, &t), on_this_host(want), "{case}");
        }
    }
}
