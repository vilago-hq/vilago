//! **Which spawned CLI a turn is for, and where its binary is** (#1582,
//! #1575 step 1c): `Cli`, what each agent runs on, and finding the binary --
//! pinned, on `PATH`, or through mise -- and refusing a version manager's
//! shim. Moved from `turn_spawned.rs` as it was; `turn_spawned` re-exports
//! what its callers import from it, so they are unchanged.

use crate::config;
use crate::credentials::seed_codex_auth;
use crate::credentials::seed_credentials;
use crate::media::VERSION_MANAGERS;
use crate::providers::provider_for;
use anyhow::bail;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::mise;

/// Which spawned CLI a turn is for.
///
/// **Everything the harness prepares for a spawned turn is the same for
/// both** -- the workspace, the landlock boundary, the config partition, the
/// MCP socket and the stdio bridge over it. This names the three places that
/// are not, so they are a short list somebody can read rather than two copies
/// of a long function that drift.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Cli {
    Claude,
    Codex,
}

impl Cli {
    /// **The CLI a provider's turns spawn, and the binary its config pins**
    /// (#682), or `None` for a routed provider. The pin check, the readings,
    /// the login refusal and setup each matched the variants for this; a new
    /// spawned CLI is answered here, beside what else `Cli` knows about it.
    /// A caller that reads a variant's other fields (the turn, the renewal,
    /// the model listing, setup's config writer) still matches it.
    pub(crate) fn of(p: &config::Provider) -> Option<(Cli, Option<&Path>)> {
        match p {
            config::Provider::ClaudeCode { bin, .. } => Some((Cli::Claude, bin.as_deref())),
            config::Provider::Codex { bin, .. } => Some((Cli::Codex, bin.as_deref())),
            config::Provider::OpenaiCompatible { .. } => None,
        }
    }

    /// Its name in a stored conversation's identity (#295): `claude:<handle>`.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Cli::Claude => "claude",
            Cli::Codex => "codex",
        }
    }

    /// What to look for on PATH when no binary is configured.
    pub(crate) fn bin_name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    /// **How this CLI is told how hard to think**, or nothing when it was not
    /// asked. The fourth entry on the short list this type exists to be.
    ///
    /// The two spellings are genuinely different, which is why this is a
    /// projection and not a shared string. MEASURED 2026-09-19 against the
    /// installed CLIs:
    ///
    /// - `claude --effort <level>`
    /// - `codex -c model_reasoning_effort=<level>`. A `-c` override survives
    ///   `--ignore-user-config`, which discards the FILE and not the
    ///   overrides; that is what makes effort reachable on codex at all.
    ///
    /// **The level is passed through verbatim.** Which rungs exist belongs to
    /// the MODEL, not to the CLI: MEASURED 2026-09-19, codex on gpt-5.6-terra
    /// accepts `none` and `xhigh` and rejects `minimal`, while the registry
    /// gives `gpt-5-pro` a single rung, `high`. A projection here would have
    /// to know every model, and would be wrong the next time one ships.
    ///
    /// **An empty vector is "not asked", never "not supported".** Both of
    /// these CLIs have the concept. A runtime that does not would have to say
    /// so here rather than return nothing, because a silently dropped effort
    /// and an honoured one look identical afterwards -- and `claude` will not
    /// help: an unknown `--effort` value warns and runs at the default.
    pub(crate) fn effort_args(self, effort: Option<&vilago_core::Effort>) -> Vec<String> {
        let Some(e) = effort else {
            return Vec::new();
        };
        match self {
            Self::Claude => vec!["--effort".into(), e.as_str().into()],
            Self::Codex => vec![
                "-c".into(),
                format!("model_reasoning_effort={}", e.as_str()),
            ],
        }
    }

    /// **The flags that leave this CLI only the built-in tools a phase keeps**
    /// (#595), from `Phase::native_tools`: `None` leaves the CLI's own set,
    /// `Some("")` takes every one away, and `Some(list)` keeps those names.
    /// Every CLI has to answer it; codex did not, so its shell stayed in
    /// triage, note, rows and capture turns.
    ///
    /// - **Claude:** `--tools <list>`, which takes names (#227).
    /// - **Codex:** `--disable shell_tool` for an empty set. MEASURED against
    ///   0.155.1 on 2026-09-30 (#595): asked to run a command, it answered
    ///   that it had no tool for it and ran none, where the control ran it.
    ///   **What it cannot take away:** codex still edited a file through its
    ///   `apply_patch` tool with the shell disabled (MEASURED the same day),
    ///   and nothing found turns that off; the sandbox is still the bound on
    ///   what it can write. Codex takes no list of names, so a non-empty one
    ///   (a ring note's file tools, #1023) disables its shell too.
    ///   **And its child agents** (#971 R3): `--disable multi_agent` as well,
    ///   so no child is started with a shell. MEASURED on codex 0.163.0 and
    ///   0.162.1, 2026-10-23: with both, the model is offered neither
    ///   `exec_command` nor `multi_agent_v1`; and a feature name codex doesn't
    ///   know stops it before it calls the model, so a renamed flag fails
    ///   closed rather than giving the shell back.
    ///   **And `-c agents.enabled=false`** (#1928): the feature alone no
    ///   longer keeps sub-agents away. MEASURED on codex 0.171.0, 2026-11-23,
    ///   with a stand-in model: with the two `--disable`s, a model whose
    ///   catalog entry names sub-agents v2 (11 of its 14) was offered
    ///   `collaboration.spawn_agent` and the rest, and a call of it started
    ///   one. Codex takes the model's version over the feature (its
    ///   `Config::multi_agent_version_for_model`, read), and only
    ///   `agents.enabled` overrides that: with it, none of the 14 was offered
    ///   one, and a call was "unsupported". It holds on `exec resume` too
    ///   (read, the same function; a resumed call was "unsupported"). A
    ///   renamed key is ignored rather than refused, so the update check
    ///   renders a narrowed turn's tools and refuses a codex that offers
    ///   `spawn_agent` (`toolupdate`, `codex_offers_a_narrowed_turn_no_agent`).
    pub(crate) fn builtin_tools_args(self, native: Option<&str>) -> Vec<String> {
        match (self, native) {
            (_, None) => Vec::new(),
            (Self::Claude, Some(t)) => vec!["--tools".into(), t.into()],
            // A list of names codex can't take: what it can say is no shell
            // (#1023), the most any narrowed set keeps of its own.
            (Self::Codex, Some(_)) => vec![
                "--disable".into(),
                "shell_tool".into(),
                "--disable".into(),
                "multi_agent".into(),
                "-c".into(),
                "agents.enabled=false".into(),
            ],
        }
    }

    /// Put the operator's login where this CLI looks for it.
    ///
    /// **Here rather than an inline `match cli` at the call site**, which is
    /// what the first cut did. The doc above promises a short list somebody
    /// can read; with the differences open-coded in the spawned turn the
    /// list did not exist, and forgetting this one compiles fine and produces
    /// an agent spawned with no credential.
    pub(crate) fn seed_login(self, cfg: &Path, from: Option<&Path>) -> Result<()> {
        match self {
            Self::Claude => seed_credentials(cfg, from),
            Self::Codex => seed_codex_auth(cfg, from),
        }
    }

    /// Whether this CLI records who the agent works for, and can be told.
    ///
    /// Claude reads `.claude.json`; codex has no equivalent, so a codex agent
    /// is whoever the copied login says it is. Named here rather than left as
    /// a bare `if let (Cli::Claude, ..)` so the gap is in the list with the
    /// others.
    pub(crate) fn records_its_owner(self) -> bool {
        matches!(self, Self::Claude)
    }

    /// Whether this CLI reads skills out of its config directory.
    ///
    /// Claude does, at `$CLAUDE_CONFIG_DIR/skills/<name>/SKILL.md` -- measured,
    /// see [`vilago_core::skills::seed`]. Codex has no equivalent, so a codex
    /// agent reads them through the `read_skill` tool instead ([`served_tools`]).
    /// Named here with the others rather than left as a bare
    /// `if let (Cli::Claude, ..)`.
    pub(crate) fn reads_skills(self) -> bool {
        matches!(self, Self::Claude)
    }

    /// **Whether it can be held to a list of tools**, and so run an envoy
    /// (#971 PR 3a, #1687). Claude takes `--tools`. Codex always keeps its own
    /// way to edit files and takes no list of names ([`Cli::builtin_tools_args`]),
    /// so it can't be held to an envoy's limits.
    pub(crate) fn takes_tool_list(self) -> bool {
        match self {
            Self::Claude => true,
            Self::Codex => false,
        }
    }

    /// **Whether the agent can read the login it runs on** (#1250, #1687):
    /// Codex's is in the config directory it runs in, so a Codex agent
    /// answers only its person.
    pub(crate) fn login_readable_by_agent(self) -> bool {
        match self {
            Self::Claude => false,
            Self::Codex => true,
        }
    }

    /// **Whether the check before an agent is made or moved generates text**
    /// (#1687). Claude's asks its model; Codex's runs only the binary and the
    /// login, so a model it doesn't serve is checked against its own list.
    pub(crate) fn probe_generates(self) -> bool {
        match self {
            Self::Claude => true,
            Self::Codex => false,
        }
    }

    /// **Whether it gives a one-shot answer**, as a judge needs (#1687):
    /// `claude -p` does, and Codex makes none here.
    pub(crate) fn answers_once(self) -> bool {
        match self {
            Self::Claude => true,
            Self::Codex => false,
        }
    }

    /// Its name as a person reads it.
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
        }
    }
}

/// **Whether `p` can't be held to a list of tools**, so no envoy runs on it
/// (#971 PR 3a, #1687): a spawned CLI that takes none
/// ([`Cli::takes_tool_list`]). A routed provider's tools are the harness's
/// own, so one can.
pub(crate) fn takes_no_tool_list(p: &config::Provider) -> bool {
    Cli::of(p).is_some_and(|(c, _)| !c.takes_tool_list())
}

/// **Whether a model on `p` is checked against `p`'s own list** (#1687): a
/// spawned CLI whose check before an agent is made or moved doesn't
/// generate ([`Cli::probe_generates`]), so a model it doesn't serve would
/// pass that check and fail at the first turn. A routed provider's check
/// generates, with the model.
pub(crate) fn checks_model_against_its_list(p: &config::Provider) -> bool {
    Cli::of(p).is_some_and(|(c, _)| !c.probe_generates())
}

/// What each of `human`'s agents runs on, by serial, as `my_agents` shows it.
pub(crate) fn runs_on_for(
    home: &Path,
    cfg: Option<&config::Config>,
    humans: &vilago_core::Humans,
    human: &vilago_core::HumanId,
) -> std::collections::BTreeMap<String, String> {
    let (Some(cfg), Ok(st)) = (cfg, crate::state::current(home)) else {
        return Default::default();
    };
    humans
        .instances_of(human)
        .into_iter()
        .filter_map(|i| {
            let chosen = provider_for(home, cfg, &st, &i.key()).ok()?;
            let model = chosen
                .provider
                .model_name()
                .unwrap_or("its default model")
                .to_string();
            let pinned = if cfg.pinned(&i.key()).is_some() {
                ", pinned in config.toml"
            } else {
                ""
            };
            Some((
                i.agent.0.clone(),
                format!("{} ({model}){pinned}", chosen.name),
            ))
        })
        .collect()
}

impl Found {
    pub(crate) fn how(self) -> &'static str {
        match self {
            Self::Configured => "pinned in config.toml",
            Self::OnPath => "on PATH",
            Self::ViaMise => "via mise",
        }
    }
}

/// Where [`find_agent_bin`] found a binary, for a caller that wants to say so.
/// It lived in `turn_routed.rs`, under a doc about a Claude Code turn (#586).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Found {
    /// `bin = "..."` under the provider.
    Configured,
    /// On `PATH`, and not a shim.
    OnPath,
    /// mise had it installed.
    ViaMise,
}

/// A turn on a spawned CLI: the binary, and where it was found.
///
/// **Three places, most specific first**, and an operator's pin always wins:
///
/// 1. `bin = "..."` under the provider. Checked for existence and the execute
///    bit, because nothing else does -- see below.
/// 2. `PATH`, if what is there is the real binary rather than a shim.
/// 3. mise's newest installed version.
///
/// **Step 3 is what makes a pin optional** (#252). Before it, an install whose
/// CLI came from mise had to name an exact path, because mise puts a SHIM on
/// PATH and this harness refuses those -- so `config.toml` carried
/// `installs/claude/2.1.278/claude`, which stops following upgrades the moment
/// one happens. MEASURED 2026-09-24 on this box, hours after `config check`
/// shipped: `latest` had moved to 2.1.280 and both providers still pinned
/// 2.1.278, so every turn ran two versions behind while `config check` passed.
/// Resolving here means there is nothing to go stale.
///
/// **Shared by the turn and by `vilago models`**, which asks the same binaries
/// what effort levels they have. Open-coding it twice would mean the listing
/// could succeed against a shim the turn refuses, and report a ladder no turn
/// could ever use.
pub(crate) fn find_agent_bin(cli: Cli, configured: Option<PathBuf>) -> Result<(PathBuf, Found)> {
    if let Some(p) = configured {
        // **A configured path was never checked for existence.** Nothing else
        // does it either: `shim_reason` returns `None` for a path that is not
        // there, because `is_script` cannot open it and `canonicalize` fails,
        // so a dead pin walked through here and failed at `spawn` -- as ENOENT
        // on somebody's turn, with no mention of `config.toml`.
        if !p.is_file() {
            bail!(
                "the agent binary named in `config.toml` is not there:\n  {}\n\
                 An upgrade leaves this pin behind. Either drop the `bin` line \
                 and let the harness resolve it, or repoint it to:\n  \
                 mise which {}",
                p.display(),
                cli.bin_name()
            );
        }
        if !is_executable(&p) {
            bail!(
                "the agent binary named in `config.toml` is not executable:\n  {}",
                p.display()
            );
        }
        // Naming a path does not make it an executable, so the shim check
        // applies to a configured path as much as to one found on PATH.
        if let Some(why) = shim_reason(&p) {
            bail!(
                "{why}\n\
                 Name the real binary under that provider in `config.toml`:\n  \
                 bin = \"<path>\"\n\
                 Find it with:  mise which {}",
                cli.bin_name()
            );
        }
        return Ok((p, Found::Configured));
    }

    // **A shim on PATH is not an error any more, it is a miss.** On a
    // workstation with mise, `claude` on PATH IS the shim -- so the old code
    // refused here and the operator had to paste a path. Now it falls through
    // to the thing that shim would have asked anyway, without the sandbox,
    // the network call, or the global state.
    let on_path = which(cli.bin_name());
    let path_refused = match &on_path {
        Some(p) => match shim_reason(p) {
            None => return Ok((p.clone(), Found::OnPath)),
            Some(why) => Some(why),
        },
        None => None,
    };

    if let Some(p) = mise::newest_binary(cli.bin_name()) {
        // mise's own answer still goes through the shim check. It resolves
        // `--tool=` to a real binary today; a future mise that pointed at its
        // own shim directory would otherwise be trusted on its say-so.
        if let Some(why) = shim_reason(&p) {
            bail!("mise resolved {} and {why}", cli.bin_name());
        }
        return Ok((p, Found::ViaMise));
    }

    // **Say what was tried.** "not found" on a box where the binary is plainly
    // on PATH, refused for being a shim, is the answer that wastes an hour.
    match path_refused {
        Some(why) => bail!(
            "{why}\n\
             mise has no {} installed either. Install it with:\n  \
             mise install {}@latest",
            cli.bin_name(),
            cli.bin_name()
        ),
        None => bail!(
            "agent binary {:?} is not on PATH and mise has none installed. \
             Install it with:\n  mise install {}@latest",
            cli.bin_name(),
            cli.bin_name()
        ),
    }
}

/// **Where a spawned agent's sandbox must let it run its binary from**: the
/// directory the binary is named in, and the one it really is in.
///
/// Landlock checks the file an exec lands on, not the path it was asked for.
/// MEASURED on `base` 2026-09-25: Claude's native installer makes
/// `~/.local/bin/claude` a symlink into `~/.local/share/claude/versions/`, and
/// granting only `~/.local/bin` refused every turn with "Permission denied
/// (os error 13)". A mise install worked by luck: its `latest` is a symlinked
/// DIRECTORY, and a rule opened on a directory path follows the link.
pub(crate) fn agent_bin_grants(bin: &Path) -> Result<Vec<PathBuf>> {
    let named = bin
        .parent()
        .context("agent binary has no parent dir")?
        .to_path_buf();
    let mut dirs = vec![named];
    if let Some(real) = std::fs::canonicalize(bin)
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        if !dirs.contains(&real) {
            dirs.push(real);
        }
    }
    Ok(dirs)
}

/// The binary alone, for the callers that do not report where it came from.
pub(crate) fn resolve_agent_bin(cli: Cli, configured: Option<PathBuf>) -> Result<PathBuf> {
    find_agent_bin(cli, configured).map(|(p, _)| p)
}

/// Why `p` is a version-manager shim rather than the real binary, or `None`.
///
/// Two shapes, both MEASURED on this box 2026-09-19:
///
/// - **A `#!` script.** `claude` on `PATH` was a bash script running
///   `mise use -g claude`, re-downloading a 98 MB toolchain on every turn.
/// - **A symlink to the version manager's own binary.**
///   `~/.local/share/mise/shims/codex` is a symlink to `/usr/bin/mise`, which
///   is an ELF -- so the `#!` test walks straight past it. Spawned inside the
///   sandbox it exited 1 in 0.10s reading `~/.config/mise/config.toml`, the
///   path landlock does not grant, and the turn failed with a mise error
///   rather than anything about the agent.
///
/// The second test is by RESOLVED FILE NAME, not by directory: asking for
/// `codex` and landing on a file called `mise` is the fact that matters, and
/// it stays true whatever the shim directory happens to be called.
pub(crate) fn shim_reason(p: &Path) -> Option<String> {
    if is_script(p) {
        return Some(format!(
            "{} is a script (a version-manager shim), not an executable.",
            p.display()
        ));
    }
    let real = std::fs::canonicalize(p).ok()?;
    let landed = real.file_name()?.to_str()?;
    VERSION_MANAGERS.contains(&landed).then(|| {
        format!(
            "{} resolves to {}, which is {landed}, a version manager -- not the agent binary.",
            p.display(),
            real.display()
        )
    })
}

/// True if anyone may execute the file.
///
/// Any of the three bits, not the owner's: the harness and the agent run as
/// the same user here, but a binary installed 0o711 by a package manager is
/// ordinary and refusing it would be wrong.
#[cfg(unix)]
pub(crate) fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p)
        .map(|m| m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
pub(crate) fn is_executable(p: &Path) -> bool {
    p.is_file()
}

/// True if the file begins with a `#!` line.
pub(crate) fn is_script(p: &Path) -> bool {
    use std::io::Read;
    let mut buf = [0u8; 2];
    std::fs::File::open(p)
        .map(|mut f| f.read_exact(&mut buf).is_ok() && &buf == b"#!")
        .unwrap_or(false)
}

pub(crate) fn which(bin: &str) -> Option<PathBuf> {
    let p = Path::new(bin);
    if p.is_absolute() {
        return p.exists().then(|| p.to_path_buf());
    }
    std::env::var("PATH").ok()?.split(':').find_map(|d| {
        let c = Path::new(d).join(bin);
        c.exists().then_some(c)
    })
}

/// **An agent binary reached through a symlink runs under the sandbox.**
///
/// Against a real Landlock sandbox and a real child, because the defect was in
/// what the kernel checks, not in any string: MEASURED on `base` 2026-09-25,
/// the native installer's `~/.local/bin/claude` links into
/// `~/.local/share/claude/versions/`, and granting only the link's directory
/// refused every turn. Skipped where the kernel has no Landlock to check.
#[cfg(test)]
mod a_linked_agent_binary {
    use super::*;

    #[test]
    fn is_granted_where_it_really_is_and_runs() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        let root = vilago_core::test_support::scratch_root()
            .join(format!("vilago-binlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (named, real) = (root.join("bin"), root.join("share/claude/versions"));
        std::fs::create_dir_all(&named).unwrap();
        std::fs::create_dir_all(&real).unwrap();
        let target = real.join("2.1.280");
        vilago_core::test_support::write_script(&target, "#!/bin/sh\necho ran\n").unwrap();
        let link = named.join("claude");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let grants = agent_bin_grants(&link).unwrap();
        assert_eq!(grants, vec![named.clone(), real.clone()]);

        let run = |dirs: &[PathBuf]| {
            let mut sb = crate::turn_spawned::system_ro();
            for d in dirs {
                sb = sb.ro(d);
            }
            let sb = sb.build().unwrap();
            let mut c = std::process::Command::new(&link);
            c.stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            sb.confine(&mut c);
            c.output()
        };
        // The failure this is about, first, so the test is known to see it.
        let refused = run(&grants[..1]).expect_err("the link's directory alone ran it");
        assert_eq!(refused.raw_os_error(), Some(libc::EACCES), "{refused}");
        let out = run(&grants).expect("both grants still refused it");
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ran");
        let _ = std::fs::remove_dir_all(&root);
    }

    // That `Place::start` grants every one of them is run for real in
    // `fake_cli::a_spawned_turn`, on a stand-in whose real directory is not
    // the one the turn grants anyway.
}

/// **Each runtime's abilities** (#1687): a new `Cli` answers each one in
/// `row`, which doesn't compile until it does, rather than compiling past
/// every place that asks.
#[cfg(test)]
mod abilities {
    use super::Cli;

    /// `(takes a tool list, login readable by the agent, probe generates,
    /// answers once)`.
    fn row(c: Cli) -> (bool, bool, bool, bool) {
        match c {
            Cli::Claude => (true, false, true, true),
            Cli::Codex => (false, true, false, false),
        }
    }

    #[test]
    fn each_cli_answers_every_ability() {
        for c in [Cli::Claude, Cli::Codex] {
            assert_eq!(
                (
                    c.takes_tool_list(),
                    c.login_readable_by_agent(),
                    c.probe_generates(),
                    c.answers_once()
                ),
                row(c),
                "{c:?}"
            );
        }
    }
}

#[cfg(test)]
mod version_manager_shims {

    /// A scratch dir per test, removed on drop.
    struct Scratch(std::path::PathBuf);
    impl Scratch {
        fn new(tag: &str) -> Self {
            let d = vilago_core::test_support::scratch_root()
                .join(format!("vilago-shim-{}-{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Self(d)
        }
        fn join(&self, n: &str) -> std::path::PathBuf {
            self.0.join(n)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The shape the old `#!` test already caught: `claude` on PATH was a
    /// bash script running `mise use -g`.
    #[test]
    fn a_shebang_shim_is_refused() {
        let d = Scratch::new("script");
        let bin = d.join("claude");
        std::fs::write(&bin, b"#!/bin/sh\nexec mise x -- claude \"$@\"\n").unwrap();
        let why = crate::cli_kind::shim_reason(&bin).expect("a #! script is a shim");
        assert!(why.contains("is a script"), "{why}");
    }

    /// **The case the `#!` test walks straight past, and the one that failed
    /// live.** `~/.local/share/mise/shims/codex` is a symlink to
    /// `/usr/bin/mise`, an ELF -- so reading two bytes finds no `#!` and the
    /// old check passed it through. MEASURED 2026-09-19: j2's first codex
    /// turn then died in 0.10s inside the sandbox with a mise error reading
    /// `~/.config/mise/config.toml`.
    ///
    /// Reverting `shim_reason` to `is_script` alone fails THIS test and no
    /// other, which is what makes it worth having.
    #[test]
    fn a_binary_shim_that_resolves_to_the_version_manager_is_refused() {
        let d = Scratch::new("symlink");
        let mise = d.join("mise");
        // ELF magic: emphatically not a `#!` script.
        std::fs::write(&mise, b"\x7fELF\x02\x01\x01\x00").unwrap();
        let shim = d.join("codex");
        std::os::unix::fs::symlink(&mise, &shim).unwrap();

        assert!(
            !crate::cli_kind::is_script(&shim),
            "the shim is a binary, not a script"
        );
        let why = crate::cli_kind::shim_reason(&shim).expect("a symlink to mise is a shim");
        assert!(why.contains("mise"), "{why}");
        assert!(why.contains("version manager"), "{why}");
    }

    /// The real binary passes, which is the half that must not regress: the
    /// live fix is `bin = ".../installs/codex/0.155.0/bin/codex"`, and a
    /// check that refused that would refuse every correct configuration.
    #[test]
    fn the_real_binary_is_not_a_shim() {
        let d = Scratch::new("real");
        let bin = d.join("codex");
        std::fs::write(&bin, b"\x7fELF\x02\x01\x01\x00").unwrap();
        assert!(crate::cli_kind::shim_reason(&bin).is_none());
    }

    /// A real binary reached through a symlink of the SAME name is fine --
    /// `mise which` hands back exactly that shape for a versioned install,
    /// so keying on the resolved name rather than "is a symlink" matters.
    #[test]
    fn a_symlink_to_a_real_binary_of_the_same_name_passes() {
        let d = Scratch::new("versioned");
        let real = d.join("codex-0.155.0");
        std::fs::write(&real, b"\x7fELF\x02\x01\x01\x00").unwrap();
        let link = d.join("codex");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(crate::cli_kind::shim_reason(&link).is_none());
    }
}
