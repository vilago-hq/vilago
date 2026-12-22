//! `vilago setup` — the first run.
//!
//! It chooses and authenticates the provider, writes `config.toml` and
//! `secrets/`, provisions ONE agent's chatmail account, prints that account's
//! invite (also written to `$VILAGO_HOME/invite.txt`) and then serves — the
//! same process waits for the scan, and `run` completes the pairing
//! ([`docs/designs/2026-09-19-first-run.md`](../../../docs/designs/2026-09-19-first-run.md),
//! issue #109). `--no-serve` stops after the invite for scripted and Spawn
//! installs; `vilago run` is the same serve on later boots.
//!
//! **The probe is the auth check.** There is no separate "is this key valid"
//! path: a routed provider is asked for its model list, and a spawned CLI is
//! asked to generate one word. MEASURED 2026-09-19: the model-list probes
//! (`ask_claude`, `ask_codex`) succeed with an EMPTY config directory, so they
//! prove the binary runs and nothing about login; only a generation does.
//!
//! **Claude's generation is asked with the token a turn will use** (#304),
//! through `provider_answers`, never with this machine's own login. A turn
//! will not copy that login (#269), so a probe on it passed a provider that
//! then failed every turn. At a terminal setup gets the token itself, through
//! `claude setup-token` ([`crate::reauth::token_at_a_terminal`]).
//!
//! **The environment is read here and nowhere else.** `OPENROUTER_API_KEY` is
//! the Spawn contract, and it is written to `secrets/<name>` before the config
//! that references it — so there is one record of where a key came from, and
//! the harness never grows a second, per-process source.

use crate::config::{Config, Provider};
use crate::efforts;
use crate::onboarding::mint_agents;
use crate::onboarding::write_invite;
use crate::state::save_state;
use crate::state::waiting_only;
use crate::state::State;
use crate::turn_spawned::resolve_agent_bin;
use crate::turn_spawned::Cli;
use anyhow::{bail, Context as _, Result};
use std::io::{BufRead, IsTerminal as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const USAGE: &str = "\
vilago setup [--provider KIND] [--key KEY] [--model ID] [--base-url URL]
             [--bin PATH] [--credentials PATH] [--oauth-token-file PATH]
             [--name NAME] [--chatmail DOMAIN] [--force] [--json] [--no-serve]
             [--no-provider]

  The first run. Chooses and authenticates a provider, writes config.toml and
  secrets/<name>, provisions ONE agent's chatmail account, prints its invite
  (also written to $VILAGO_HOME/invite.txt), then serves: it waits for the scan
  and carries on as `vilago run`. --no-serve stops after the invite.

  KIND is openrouter, ollama, claude, codex or openai-compatible.
  Without --provider, at a terminal setup asks which to use. Without one it
  probes in this order and takes the first that works: OPENROUTER_API_KEY,
  claude (only with --oauth-token-file), codex, ollama. --key without
  --provider means openrouter.

  claude runs every agent turn on a login token of its own, from
  `claude setup-token`, not on this machine's login. At a terminal setup runs
  that for you: open the link it shows, sign in, and paste the code back.
  Without a terminal, pass --oauth-token-file with a token you made that way.
  --oauth-token-file without --provider means claude.

  --no-provider sets up with no AI at all: config.toml gets an empty
  [providers], and after joining, the person chooses one in the Board's
  Setup. With no terminal, setup does that by itself when nothing names a
  provider (no --provider, --key, --model, --base-url, --bin, --credentials,
  --oauth-token-file, --name or OPENROUTER_API_KEY) and nothing it probes
  answers. A key here is the less safe way: Setup keeps it off this
  machine's command line and out of a cloud's user-data.

  A config.toml that setup writes new holds an empty [proxy], which keeps real
  tokens out of agents' reach; taking it out turns that off. --force leaves a
  config.toml's [proxy] as it is. It holds [work] taper = \"none\" too: work
  isn't held back at night for an update this install doesn't have.

  DOMAIN is the chatmail relay this install's accounts are made on, written
  into config.toml as `chatmail`. Without --chatmail it is VILAGO_CHATMAIL,
  else nine.testrun.org. `vilago config set chatmail DOMAIN` changes it later,
  for the accounts made after.";

/// The provider shapes setup can configure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Openrouter,
    Ollama,
    Claude,
    Codex,
    /// Any other OpenAI-compatible endpoint: `--base-url` and `--model`.
    Compatible,
}

impl Kind {
    /// The detection order. **Quality first** (owner, 2026-09-19): a local,
    /// free model does not outrank a logged-in cloud CLI.
    pub const DETECT: [Kind; 4] = [Kind::Openrouter, Kind::Claude, Kind::Codex, Kind::Ollama];

    fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "openrouter" => Self::Openrouter,
            "ollama" => Self::Ollama,
            "claude" | "claude-code" => Self::Claude,
            "codex" => Self::Codex,
            "openai-compatible" | "compatible" => Self::Compatible,
            // **Not an alias for any endpoint** (#591). On the key card
            // `openai` is a key for live calls and pictures, and not offered
            // to agents to run on (#416, #2219); here it named a generic
            // endpoint. One word, two meanings, so it names neither.
            "openai" => bail!(
                "an OpenAI key is for calls and pictures (#416, #2219). To run agents on \
                 OpenAI, use --provider compatible --base-url https://api.openai.com/v1"
            ),
            other => bail!("unknown provider {other:?}. {USAGE}"),
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Openrouter => "openrouter",
            Self::Ollama => "ollama",
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Compatible => "openai-compatible",
        }
    }

    /// The default model, in the provider's own spelling.
    fn default_model(self) -> Option<&'static str> {
        match self {
            // The key card's row, so the two cannot disagree (#591).
            Self::Openrouter => vilago_core::keycards::provider_kind("openrouter").map(|k| k.model),
            Self::Ollama => Some("deepseek-v4.1-flash:cloud"),
            Self::Claude => Some("sonnet"),
            Self::Codex => Some("gpt-5.6-terra"),
            // A custom endpoint has no default: the model id is the operator's.
            Self::Compatible => None,
        }
    }

    fn default_base_url(self) -> Option<&'static str> {
        match self {
            Self::Openrouter => {
                vilago_core::keycards::provider_kind("openrouter").map(|k| k.base_url)
            }
            Self::Ollama => Some("http://localhost:11434/v1"),
            _ => None,
        }
    }

    /// How the refusal names what each shape would need.
    fn requirement(self) -> &'static str {
        match self {
            Self::Openrouter => "set OPENROUTER_API_KEY, or pass --key",
            Self::Ollama => "start ollama with the model pulled or signed in",
            Self::Claude => "install claude; setup gets it a token (or pass --oauth-token-file)",
            Self::Codex => "install codex and log in (codex login)",
            Self::Compatible => "pass --base-url and --model",
        }
    }
}

/// What the caller should do after setup returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Hand off to `run` in this process: the invite is printed, the harness
    /// serves, and the scan completes the pairing.
    Serve,
    /// Nothing left to do: `--no-serve`, or a `--force` reconfiguration of an
    /// install that already has agents.
    Done,
}

/// The command line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    provider: Option<Kind>,
    /// The `--key` value, straight off argv. [`Secret`] because this struct
    /// derives `Debug`, and a command line is the one place a key on this
    /// install is most likely to be echoed back at somebody.
    key: Option<vilago_core::Secret>,
    model: Option<String>,
    base_url: Option<String>,
    bin: Option<PathBuf>,
    credentials: Option<PathBuf>,
    /// A `claude setup-token` token already made, for a claude provider set
    /// up without a terminal. Absolute: it is read after setup may have
    /// changed nothing about where it runs, but a relative path on a command
    /// line means the shell's directory, and the harness resolves relative
    /// paths under its home.
    oauth_token_file: Option<PathBuf>,
    name: Option<String>,
    /// The chatmail relay to write into `config.toml`, from `--chatmail`.
    chatmail: Option<String>,
    force: bool,
    json: bool,
    no_serve: bool,
    /// **`--no-provider`: a first run with no AI** (#2123). The person
    /// chooses one in the Vilago app's Setup after joining.
    no_provider: bool,
}

impl Options {
    /// **Whether anything on the command line shapes a provider**, so a first
    /// run with no AI isn't what was meant (#2123).
    fn names_a_provider(&self) -> Option<&'static str> {
        [
            ("--provider", self.provider.is_some()),
            ("--key", self.key.is_some()),
            ("--model", self.model.is_some()),
            ("--base-url", self.base_url.is_some()),
            ("--bin", self.bin.is_some()),
            ("--credentials", self.credentials.is_some()),
            ("--oauth-token-file", self.oauth_token_file.is_some()),
            ("--name", self.name.is_some()),
        ]
        .into_iter()
        .find_map(|(flag, set)| set.then_some(flag))
    }

    pub fn parse(args: &[String]) -> Result<Self> {
        let mut o = Self::default();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            let mut value = |what: &str| -> Result<String> {
                it.next()
                    .cloned()
                    .with_context(|| format!("{a} needs {what}"))
            };
            match a.as_str() {
                "--provider" => o.provider = Some(Kind::parse(&value("a provider kind")?)?),
                "--key" => o.key = Some(value("a key")?.into()),
                "--model" => o.model = Some(value("a model id")?),
                "--base-url" => o.base_url = Some(value("a URL")?),
                "--bin" => o.bin = Some(PathBuf::from(value("a path")?)),
                "--credentials" => o.credentials = Some(PathBuf::from(value("a path")?)),
                "--oauth-token-file" => {
                    o.oauth_token_file = Some(
                        std::path::absolute(value("a path")?)
                            .context("making --oauth-token-file absolute")?,
                    )
                }
                "--name" => o.name = Some(value("a name")?),
                "--chatmail" => {
                    let d = value("a relay's host name")?;
                    crate::config::check_chatmail(&d)?;
                    o.chatmail = Some(d);
                }
                "--force" => o.force = true,
                "--json" => o.json = true,
                "--no-serve" => o.no_serve = true,
                "--no-provider" => o.no_provider = true,
                "--help" | "-h" => {
                    println!("{USAGE}");
                    std::process::exit(0);
                }
                other => bail!("unknown argument {other:?}. {USAGE}"),
            }
        }
        if let Some(n) = &o.name {
            if n.trim().is_empty() {
                bail!("--name cannot be empty");
            }
            // **It names a TOML block and a file under secrets/**, so a name
            // with a separator or a quote is a path escape or a broken config.
            if !n
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                bail!(
                    "--name may hold letters, digits, '-' and '_' only: {n:?} names a \
                     TOML block and a file under secrets/"
                );
            }
        }
        // **No AI means none named** (#2123), and it's a first run's: `--force`
        // rewrites a provider, and there isn't one to write.
        if o.no_provider {
            if let Some(flag) = o.names_a_provider() {
                bail!("--no-provider sets up with no AI, so it doesn't go with {flag}");
            }
            if o.force {
                bail!(
                    "--no-provider is for a first run. To add a provider to an install, \
                     `vilago setup --force --provider KIND`; its people can also add their \
                     own in Setup"
                );
            }
        }
        // **A key names its provider when nobody else does.** OpenRouter is the
        // only kind a key can arrive for on the command line, so `--key`
        // without `--provider` is that, rather than a detection that would
        // probe four kinds to reach the one the operator already named.
        if o.provider.is_none() && o.key.is_some() {
            o.provider = Some(Kind::Openrouter);
        }
        // And a Claude token names Claude, for the same reason.
        if o.oauth_token_file.is_some() {
            match o.provider {
                None => o.provider = Some(Kind::Claude),
                Some(Kind::Claude) => {}
                Some(k) => bail!(
                    "--oauth-token-file is a claude token; it does not go with --provider {}",
                    k.name()
                ),
            }
        }
        Ok(o)
    }
}

/// One provider setup could configure, with everything the probe needs.
#[derive(Debug)]
struct Candidate {
    kind: Kind,
    /// The block's name in `config.toml`.
    name: String,
    provider: Provider,
    model: String,
    /// The routed key, when there is one. [`Secret`]: this struct derives
    /// `Debug` and is passed to a `Prober`, so it is exactly the sort of value
    /// that ends up in an `anyhow` context on a probe failure.
    key: Option<vilago_core::Secret>,
    base_url: Option<String>,
    /// **A person named this kind, rather than detection reaching it.**
    ///
    /// The only thing this gates is installing a missing runtime (#253), and
    /// it exists because detection must stay cheap: `setup` with no arguments
    /// probes openrouter, claude, codex and ollama in order and takes the
    /// first that authenticates. Installing inside that loop would fetch
    /// 222 MB to answer "is claude available", and answer it wrong -- it
    /// would be, afterwards, having chosen for the person.
    named: bool,
}

/// Build the candidate for one kind from the options and the environment key.
///
/// `Err` is "this kind cannot even be attempted" — no key for OpenRouter, no
/// model for a custom endpoint — and it is what lets detection skip a kind
/// without a probe.
fn candidate_for(kind: Kind, o: &Options, env_key: Option<&str>) -> Result<Candidate> {
    // Detection is the caller that does NOT set `named`, so the default here
    // is the safe one: a candidate nobody asked for by name installs nothing.
    let name = o.name.clone().unwrap_or_else(|| kind.name().to_string());
    let model = match o
        .model
        .clone()
        .or_else(|| kind.default_model().map(str::to_string))
    {
        Some(m) => m,
        None => bail!("{} needs --model: it has no default", kind.name()),
    };
    let base_url = o
        .base_url
        .clone()
        .or_else(|| kind.default_base_url().map(str::to_string));
    match kind {
        Kind::Openrouter | Kind::Ollama | Kind::Compatible => {
            let key = match kind {
                Kind::Openrouter => o.key.clone().or_else(|| env_key.map(Into::into)),
                _ => o.key.clone(),
            };
            if kind == Kind::Openrouter && key.is_none() {
                bail!("no key — {}", kind.requirement());
            }
            let base_url = base_url.with_context(|| format!("{} needs --base-url", kind.name()))?;
            Ok(Candidate {
                kind,
                name,
                provider: Provider::OpenaiCompatible {
                    base_url: base_url.clone(),
                    api_key: None,
                    api_key_file: None,
                    model: model.clone(),
                    context: None,
                },
                model,
                key,
                base_url: Some(base_url),
                named: false,
            })
        }
        Kind::Claude | Kind::Codex => Ok(Candidate {
            kind,
            name,
            provider: match kind {
                Kind::Claude => Provider::ClaudeCode {
                    model: Some(model.clone()),
                    bin: o.bin.clone(),
                    credentials: o.credentials.clone(),
                    // Given, or got at the terminal after `choose` (#304). It
                    // is never left `None`: `write` refuses a claude provider
                    // without one, because no turn can run on it.
                    oauth_token_file: o.oauth_token_file.clone(),
                },
                Kind::Codex => Provider::Codex {
                    model: Some(model.clone()),
                    bin: o.bin.clone(),
                    credentials: o.credentials.clone(),
                },
                // The outer arm is `Kind::Claude | Kind::Codex`. Named rather
                // than `_` so that a new CLI kind is a compile error here
                // instead of a Codex provider (#586).
                Kind::Openrouter | Kind::Ollama | Kind::Compatible => {
                    unreachable!("a routed kind in the spawned arm")
                }
            },
            model,
            key: None,
            base_url: None,
            named: false,
        }),
    }
}

/// The auth check for one candidate, returning a line for the report.
/// What a probe found.
///
/// **The catalogue is carried out rather than dropped.** Proving a spawned CLI
/// already asks it which models it has -- that is how the model name is
/// checked -- and asking Claude Code takes roughly 40 seconds. Throwing the
/// answer away meant a fresh install had no effort cache and therefore no
/// effort check at all until somebody typed `vilago models`, which is the gap
/// #85 is about. `rungs` is empty when the probe did not ask: ollama's one-shot
/// chat proves the login without a catalogue.
struct Probed {
    note: String,
    rungs: efforts::Rungs,
    /// **A claude provider with no token yet**, at a terminal: the binary
    /// runs and knows the model, and `run` gets the token next and asks
    /// again with it. Never true without a terminal -- there it is a refusal.
    needs_token: bool,
}

impl From<String> for Probed {
    fn from(note: String) -> Self {
        Self {
            note,
            rungs: efforts::Rungs::new(),
            needs_token: false,
        }
    }
}

type Prober<'a> = dyn Fn(&Candidate) -> Result<Probed> + 'a;

/// Pick a candidate and prove it answers.
///
/// With `--provider` there is nothing to choose: that kind is attempted and a
/// failure is the command's failure. Without it, the kinds are probed in
/// `Kind::DETECT` order and the first success wins; the failures are kept so
/// the refusal can say what each one wanted.
fn choose(o: &Options, env_key: Option<&str>, probe: &Prober<'_>) -> Result<(Candidate, Probed)> {
    if let Some(kind) = o.provider {
        // `--provider claude` is a person naming it, so a missing runtime is
        // fetched rather than reported as "claude did not authenticate".
        let c = candidate_for(kind, o, env_key)?.named();
        let note = probe(&c).with_context(|| format!("{} did not authenticate", kind.name()))?;
        return Ok((c, note));
    }
    let mut tried: Vec<(Kind, String)> = Vec::new();
    for kind in Kind::DETECT {
        let c = match candidate_for(kind, o, env_key) {
            Ok(c) => c,
            Err(e) => {
                tried.push((kind, format!("{e:#}")));
                continue;
            }
        };
        match probe(&c) {
            Ok(note) => return Ok((c, note)),
            Err(e) => tried.push((kind, format!("{e:#} ({})", kind.requirement()))),
        }
    }
    let lines: Vec<String> = tried
        .iter()
        .map(|(k, why)| format!("  {}: {why}", k.name()))
        .collect();
    bail!(
        "no provider could be authenticated. Probed, in order:\n{}\n\
         Name one with --provider, or fix the one you want.",
        lines.join("\n")
    )
}

/// Ask a routed endpoint for its model list and check the model is on it.
fn probe_routed(c: &Candidate) -> Result<Probed> {
    let base_url = c.base_url.as_deref().context("a base_url")?;
    // **Cheap check first**: when the server lists models, a typo is refused
    // before a generation is spent. The list is the FULL `data[].id` set, not
    // the reasoning-filtered map -- most of a catalogue has no `reasoning`
    // block, and using the filtered map refused working models.
    //
    // **The list is not the auth proof.** MEASURED 2026-09-19: OpenRouter
    // answers 200 to `/models` with no `Authorization` header and with a
    // garbage bearer, so the generation below is what proves the key. A server
    // with no `/models` at all (404/405) skips straight to it.
    let (listed, rungs) =
        match efforts::catalogue(base_url, c.key.as_ref().map(vilago_core::Secret::expose)) {
            Ok(Some((ids, rungs))) => {
                check_model(&ids, &c.model, base_url)?;
                (Some(ids.len()), rungs)
            }
            Ok(None) => (None, efforts::Rungs::new()),
            Err(e) => return Err(e),
        };
    let chat = probe_chat(c)?.note;
    Ok(Probed {
        note: match listed {
            Some(n) => format!("{n} models listed, {} among them; {chat}", c.model),
            None => chat,
        },
        rungs,
        needs_token: false,
    })
}

/// The model must be one the server lists, when it lists any.
fn check_model(ids: &[String], model: &str, base_url: &str) -> Result<()> {
    if ids.iter().any(|i| i == model) {
        return Ok(());
    }
    let tail = model.split('/').next_back().unwrap_or(model);
    let mut near: Vec<&str> = ids
        .iter()
        .filter(|i| i.contains(tail))
        .map(String::as_str)
        .take(5)
        .collect();
    if near.is_empty() {
        near = ids.iter().take(5).map(String::as_str).collect();
    }
    bail!(
        "{base_url} answered, but {model} is not one of its models. Near: {}",
        near.join(", ")
    )
}

/// The one-shot chat: the proof for ollama and for a routed endpoint whose
/// server has no model list.
fn probe_chat(c: &Candidate) -> Result<Probed> {
    use vilago_core::Runtime as _;
    let base_url = c.base_url.as_deref().context("a base_url")?;
    let rt = vilago_openai::ChatCompletions::new(
        c.name.clone(),
        base_url,
        c.key.clone(),
        c.model.clone(),
    )?;
    let answer = rt.ask(vilago_core::Ask {
        system: "You are a connectivity probe. Answer with one word.",
        message: "reply with the single word OK",
        history: &[],
        conversation: &[],
        handle: None,
        tools: &vilago_core::NoTools,
        images: &[],
        tool_budget: 0,
        work_turn: false,
    })?;
    Ok(format!("answered a one-shot chat ({:?})", first_line(&answer.text)).into())
}

/// The proof for a spawned CLI: run it once and see whether it is logged in.
///
/// MEASURED 2026-09-19: the model-list probes succeed with an empty config
/// directory, so they are used for the model-name check (free) and this is
/// what proves the login. The prompt is fixed and the ceiling is bounded.
fn probe_cli(c: &Candidate, home: &Path, interactive: bool) -> Result<Probed> {
    // **One choice of CLI, and every later difference matches on it** (#586).
    // It was a `claude` flag read four times with codex as the `else`, so a
    // third CLI would have been probed as codex with nothing failing to build.
    let cli = match c.kind {
        Kind::Claude => Cli::Claude,
        Kind::Codex => Cli::Codex,
        Kind::Openrouter | Kind::Ollama | Kind::Compatible => {
            bail!("{} is not a CLI to spawn", c.kind.name())
        }
    };
    let bin_name = cli.bin_name();
    // **Fetch it if a person named this provider and it is not there** (#253).
    //
    // Here rather than after `write`, because everything below this line needs
    // the binary: the model check and the login proof both spawn it. And at
    // configure time rather than on the first turn -- a turn blocking on a
    // 223 MB download, with nothing in the room explaining the delay, is the
    // failure that ordering exists to avoid.
    //
    // `c.named` is what keeps detection cheap. `setup` with no arguments
    // probes four kinds in order and takes the first that authenticates; an
    // install in that loop would fetch 223 MB to answer "is claude available"
    // and answer it wrong -- it would be, afterwards, having chosen for the
    // person.
    //
    // A failure to install is NOT fatal here. It falls through to
    // `resolve_agent_bin`, which says what it looked for and where, and that
    // is the better message: the person may have the binary somewhere this
    // does not know about.
    //
    // **`ensure` decides whether an install is needed, not this.** There was a
    // `mise::newest_binary(bin_name).is_none()` here too, which asked mise the
    // same question `ensure` asks first thing. MEASURED 2026-09-24 from a fake
    // mise that logs its argv: a single `setup --provider claude` ran
    // `latest claude --installed` THREE times. Two decisions about the same
    // fact is also how they come to disagree.
    if c.named && c.bin_clone().is_none() {
        let found = vilago_core::mise::bin().context(
            "there is no `mise` to install a missing runtime with. Install it \
             yourself and name it under that provider:\n  bin = \"<path>\"",
        );
        if let Err(e) = found.and_then(|m| {
            // One fetch of a tool at a time in this process (#809).
            // Under its own in-flight marker, proved by `--version` or
            // removed (deploy, after #907).
            crate::prefetch::one_at_a_time(bin_name, || {
                crate::prefetch::ensure_proved(home, &m, bin_name, &c.name)
            })
        }) {
            // Names the PROVIDER, not just the tool. #253: "fail usefully --
            // name the provider it was for, rather than leaving a later turn
            // dying on `agent binary not found`."
            eprintln!(
                "vilago: could not install {bin_name} for provider {:?}: {e:#}",
                c.name
            );
        }
    }
    let bin = resolve_agent_bin(cli, c.bin_clone())?;
    // The model name is checked from the CLI's own list, which costs nothing.
    // MEASURED 2026-09-19: that list arrives with an EMPTY config directory,
    // so it proves the binary and not the login -- the generation below is
    // what proves the login.
    //
    // **Asked in the ambient environment, which is what `vilago setup` has.**
    // A provider's `credentials` is written by this command, from the login
    // that is already there, so there is no other account to ask under yet;
    // `ask_a_provider` is the path that seeds one, for a config somebody wrote
    // by hand afterwards.
    let rungs = match cli {
        Cli::Claude => efforts::ask_claude(&bin, None, None)?,
        Cli::Codex => efforts::ask_codex(&bin, None)?,
    }
    .rungs;
    if !rungs.contains_key(&c.model) {
        bail!(
            "{} is not a model {bin_name} knows. Near: {}",
            c.model,
            rungs.keys().take(5).cloned().collect::<Vec<_>>().join(", ")
        );
    }
    // **Claude is asked with the token a turn will use, never this machine's
    // login** (#304). A turn will not copy that login (#269), so proving it
    // passed a provider that then failed every turn -- MEASURED on `base`
    // 2026-09-24, where the first message the person saw was that failure.
    if let Cli::Claude = cli {
        return if matches!(
            &c.provider,
            Provider::ClaudeCode {
                oauth_token_file: Some(_),
                ..
            }
        ) {
            crate::provision::provider_answers(home, &c.name, &c.provider)
                .context("claude did not answer with that token")?;
            Ok(Probed {
                note: "claude answered with its own token".into(),
                rungs,
                needs_token: false,
            })
        } else {
            without_a_token(rungs, interactive)
        };
    }
    let out = vilago_core::child::run(login_proof(&bin), None, Some(Duration::from_secs(90)), None)
        .with_context(|| format!("spawning {}", bin.display()))?
        .complete()?;
    if !out.status.success() {
        let said = first_line(&String::from_utf8_lossy(&out.stdout));
        let err = first_line(&String::from_utf8_lossy(&out.stderr));
        bail!(
            "{bin_name} exited {}: {}",
            out.status,
            if said.is_empty() { err } else { said }
        );
    }
    Ok(Probed {
        note: format!("{bin_name} answered a one-shot prompt"),
        rungs,
        needs_token: false,
    })
}

/// What a claude provider with no token is: next in line for one at a
/// terminal, and a refusal without one, because nothing else can get it one.
fn without_a_token(rungs: efforts::Rungs, interactive: bool) -> Result<Probed> {
    if interactive {
        return Ok(Probed {
            note: String::new(),
            rungs,
            needs_token: true,
        });
    }
    bail!(
        "claude needs a login token of its own, from `claude setup-token`: agents do not \
         run on this machine's login, because sharing its refresh token logs them out in \
         turn (#269). Run `vilago setup` in a terminal and it will get one, or pass \
         --oauth-token-file with a token you made"
    )
}

/// The one-shot prompt that proves codex is logged in.
///
/// Claude has none: it is asked with its own token, through
/// `provider_answers` (#304), so its CLI has no built-in tools there (#284).
fn login_proof(bin: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new(bin);
    cmd.args([
        "exec",
        "--skip-git-repo-check",
        "reply with the single word OK",
    ]);
    cmd
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or("").trim().to_string()
}

/// What was written.
#[derive(Debug)]
struct Written {
    config: PathBuf,
    key_file: Option<PathBuf>,
    /// `None` for a first run with no AI (#2123).
    provider: Option<String>,
    model: Option<String>,
    /// The chatmail relay the config names.
    chatmail: String,
}

/// **The key proxy, on** (#2181): an empty `[proxy]`, which
/// `Config::proxy_on` reads as on. Every config setup writes where there was
/// none holds it, so a fresh install keeps real tokens out of agents' reach:
/// without it Setup's "Connect a service" was off, a ChatGPT sign-in through
/// Codex was refused, and the GitHub token sat in agents' environment. A
/// config that's there is the operator's, and taking `[proxy]` out of it is
/// how they give agents the token back, so a merge leaves it as it finds it.
fn turn_proxy_on(root: &mut toml::value::Table) {
    root.insert(
        "proxy".into(),
        toml::Value::Table(toml::value::Table::new()),
    );
}

/// The header line that says what a new config's `[proxy]` is for.
const PROXY_NOTE: &str =
    "# [proxy] keeps real tokens out of agents' reach. Taking it out turns it off.\n";

/// **No taper on a new install** (#2256 PR 5, D7): `[work] taper = "none"`.
/// The taper holds new work back from 02:00 to make room for a nightly
/// update, and a new install has none. Absent, the key is that taper, which
/// is what an install set up before PR 5 keeps. Only a file setup writes
/// new, as [`turn_proxy_on`].
fn no_taper(root: &mut toml::value::Table) {
    let mut work = toml::value::Table::new();
    work.insert("taper".into(), crate::config::NO_TAPER.into());
    root.insert("work".into(), toml::Value::Table(work));
}

/// The header line that says what a new config's `[work]` is for.
const TAPER_NOTE: &str = "# [work] taper \"none\": nothing here holds new work back at night. \
     \"02:00-03:45\" would, for a nightly update.\n";

/// The TOML for the config, with a header saying where it came from.
///
/// `chatmail` is `--chatmail`: written when given. Without it the file keeps
/// the relay it names, and a file that names none is given
/// [`crate::state::chatmail_default`]'s, so every config setup writes names
/// the relay its accounts are made on.
fn render_config(
    existing: Option<&str>,
    c: &Candidate,
    key_file: Option<&Path>,
    chatmail: Option<&str>,
) -> Result<String> {
    // **`--force` adds this provider; it does not throw the file away.** The
    // operator's `[agents]`, `[realtime]` and `toolchains` are theirs, and
    // clobbering them to add one block is the kind of quiet loss this
    // repository keeps paying for. Comments are the one casualty -- a merge
    // through `toml::Value` cannot keep them -- and the header says so.
    let mut root: toml::value::Table = match existing {
        Some(text) => match toml::from_str::<toml::Value>(text) {
            Ok(toml::Value::Table(t)) => t,
            Ok(_) => bail!("the existing config.toml is not a table; refusing to merge"),
            Err(e) => bail!(
                "the existing config.toml is not valid TOML ({e}); refusing to replace \
                 sections this build cannot read"
            ),
        },
        None => toml::value::Table::new(),
    };
    if !root.contains_key("providers") {
        root.insert(
            "providers".into(),
            toml::Value::Table(toml::value::Table::new()),
        );
    }
    let providers = root
        .get_mut("providers")
        .and_then(|v| v.as_table_mut())
        .context("the existing config.toml's [providers] is not a table")?;

    let mut p = toml::value::Table::new();
    match c.kind {
        Kind::Openrouter | Kind::Ollama | Kind::Compatible => {
            p.insert("kind".into(), "openai-compatible".into());
            p.insert(
                "base_url".into(),
                c.base_url.clone().unwrap_or_default().into(),
            );
            if let Some(f) = key_file {
                p.insert("api_key_file".into(), f.display().to_string().into());
            }
            p.insert("model".into(), c.model.clone().into());
        }
        Kind::Claude | Kind::Codex => {
            p.insert(
                "kind".into(),
                if c.kind == Kind::Claude {
                    "claude-code"
                } else {
                    "codex"
                }
                .into(),
            );
            p.insert("model".into(), c.model.clone().into());
            if let Provider::ClaudeCode {
                bin, credentials, ..
            }
            | Provider::Codex {
                bin, credentials, ..
            } = &c.provider
            {
                if let Some(b) = bin {
                    p.insert("bin".into(), b.display().to_string().into());
                }
                if let Some(cr) = credentials {
                    p.insert("credentials".into(), cr.display().to_string().into());
                }
            }
            if let Provider::ClaudeCode {
                oauth_token_file: Some(f),
                ..
            } = &c.provider
            {
                p.insert("oauth_token_file".into(), f.display().to_string().into());
            }
        }
    }
    providers.insert(c.name.clone(), toml::Value::Table(p));
    // **Pictures with the same key** (#504). A provider at the image
    // endpoint's own address holds a key that makes pictures too, so setup
    // writes `[images]` borrowing it -- unless the file already has an
    // `[images]`, which is the operator's and is kept. MEASURED 2026-09-29 on a
    // Spawn droplet: without this an OpenRouter install had no image model, and
    // its agent answered a request for a picture by asking for OpenRouter.
    let pictures = matches!(c.kind, Kind::Openrouter | Kind::Ollama | Kind::Compatible)
        && key_file.is_some()
        && c.base_url
            .as_deref()
            .is_some_and(crate::config::is_picture_endpoint)
        && !root.contains_key("images");
    if pictures {
        let mut images = toml::value::Table::new();
        images.insert("key_from".into(), c.name.clone().into());
        root.insert("images".into(), toml::Value::Table(images));
    }
    match chatmail {
        Some(d) => {
            root.insert("chatmail".into(), d.into());
        }
        None if !root.contains_key("chatmail") => {
            root.insert("chatmail".into(), crate::state::chatmail_default()?.into());
        }
        None => {}
    }
    // **Only a file setup is writing new** (#2181); see [`turn_proxy_on`].
    let new_file = existing.is_none();
    if new_file {
        turn_proxy_on(&mut root);
        no_taper(&mut root);
    }
    let body = toml::to_string(&toml::Value::Table(root))?;
    let proxy_note = if new_file {
        format!("{PROXY_NOTE}{TAPER_NOTE}")
    } else {
        String::new()
    };
    let pictures_note = if pictures {
        format!(
            "# [images] borrows provider {:?}'s key to make pictures.\n",
            c.name
        )
    } else {
        String::new()
    };
    Ok(format!(
        "# Provider {:?} (model {:?}) written by `vilago setup`.\n\
         {pictures_note}\
         {proxy_note}\
         # Other sections are left as they were; comments are not preserved by \
         # a merge, so this file is regenerated from its data.\n{body}",
        c.name, c.model
    ))
}

/// Write the secret and then the config.
///
/// **The secret first**: a crash between the two leaves an unused key file
/// rather than a config pointing at nothing.
fn write(home: &Path, c: &Candidate, force: bool, chatmail: Option<&str>) -> Result<Written> {
    let config = Config::path(home);
    let existing = match std::fs::read_to_string(&config) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("reading {}", config.display())),
    };
    if existing.is_some() && !force {
        bail!(
            "{} already exists. `vilago setup --force` adds this provider and leaves \
             the other sections alone; adding it by hand is also fine.",
            config.display()
        );
    }
    // **Never a claude provider no turn can run on** (#304). This is what
    // setup wrote on `base` on 2026-09-24, and the person's first message got
    // the failure. Checked here, the one place every path writes through, so a
    // path that forgets to get the token cannot write the config either.
    if let Provider::ClaudeCode {
        oauth_token_file: None,
        ..
    } = &c.provider
    {
        bail!(
            "refusing to write provider {:?}: a claude provider needs oauth_token_file, \
             or every turn fails (#269, #304)",
            c.name
        );
    }
    let mut key_file = None;
    if let Some(k) = &c.key {
        let dir = home.join("secrets");
        std::fs::create_dir_all(&dir)?;
        crate::config::set_mode(&dir, 0o700)?;
        let rel = PathBuf::from("secrets").join(&c.name);
        let path = home.join(&rel);
        crate::config::write_private(&path, k.expose())?;
        key_file = Some(rel);
    }
    let text = render_config(existing.as_deref(), c, key_file.as_deref(), chatmail)?;
    // Parsed before it is written, so setup cannot leave a file the harness
    // refuses to start on.
    let parsed: Config = toml::from_str(&text).context("the generated config is not valid")?;
    parsed.validate()?;
    // **Mode 600, like the secret beside it, and atomically.** A `config.toml`
    // can name key files and is written by the same command as one; MEASURED
    // 2026-09-19 on `base` and here, it was left 644 under a 022 umask and
    // every boot after warned about it.
    //
    // This was a plain `fs::write` while the key eight lines above went
    // through a temp-and-rename that exists precisely so a crash cannot
    // truncate it. `config::write_private` is now that function, for both.
    crate::config::write_private(&config, &text)?;
    Ok(Written {
        config,
        key_file: key_file.map(|r| home.join(r)),
        provider: Some(c.name.clone()),
        model: Some(c.model.clone()),
        chatmail: parsed
            .chatmail
            .clone()
            .context("the config setup wrote names no chatmail relay")?,
    })
}

/// The invite, when this run minted one.
struct Invite<'a> {
    url: &'a str,
    file: &'a Path,
}

/// The machine-readable result. **Never the key.**
fn result_json(
    w: &Written,
    probe: &str,
    invite: Option<&Invite<'_>>,
    serving: bool,
) -> serde_json::Value {
    serde_json::json!({
        "provider": w.provider,
        "model": w.model,
        "chatmail": w.chatmail,
        "config": w.config.display().to_string(),
        "key_file": w.key_file.as_ref().map(|p| p.display().to_string()),
        "probe": probe,
        "invite": invite.map(|i| i.url),
        "invite_file": invite.map(|i| i.file.display().to_string()),
        "next": if serving { "serving; the scan completes the pairing" } else { "vilago run" },
    })
}

fn report(
    w: &Written,
    probe: &str,
    json: bool,
    invite: Option<&Invite<'_>>,
    serving: bool,
) -> Result<()> {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&result_json(w, probe, invite, serving))?
        );
        return Ok(());
    }
    match (&w.provider, &w.model) {
        (Some(p), Some(m)) => {
            println!("provider: {p}");
            println!("model:    {m}");
        }
        _ => {
            println!("provider: none yet. After you join, choose an AI in the Vilago app's Setup.")
        }
    }
    if let Some(k) = &w.key_file {
        println!("key:      {} (mode 600, never printed)", k.display());
    }
    println!("probe:    {probe}");
    println!("chatmail: {}", w.chatmail);
    println!("config:   {}", w.config.display());
    if let Some(i) = invite {
        println!("\n{}", crate::state::render_qr(i.url));
        println!("Scan this with Delta Chat, or open the link on the device running it:\n");
        println!("  {}\n", i.url);
        println!("(the link is also in {})", i.file.display());
    }
    if serving {
        println!(
            "\nvilago: serving. The scan completes the pairing; ^C stops it and \
             `vilago run` starts it again."
        );
    } else {
        println!("\nnext: vilago run");
    }
    Ok(())
}

/// The entry point behind `vilago setup`.
///
/// **Sync for the provider half, on purpose.** The probes spawn CLIs and make
/// blocking HTTP calls, neither of which belongs inside the tokio runtime the
/// serve will use; provisioning gets a small runtime of its own, dropped
/// before the caller starts `run`.
pub fn run(home: &Path, args: &[String]) -> Result<Outcome> {
    let o = Options::parse(args)?;
    let state = crate::state::state_path(home);
    let fresh = !state.exists();
    if !fresh && !o.force {
        bail!(
            "{} already exists — this home is already set up. `vilago run` serves it; \
             `vilago setup --force` rewrites the provider config and leaves the agents alone.",
            state.display()
        );
    }
    let env_key = std::env::var("OPENROUTER_API_KEY")
        .ok()
        .filter(|k| !k.trim().is_empty());
    // `--json` is for a script reading the result, which cannot answer a
    // question or paste a code, whatever stdin happens to be.
    let interactive = std::io::stdin().is_terminal() && !o.json;
    // **No AI at all, chosen in Setup after joining** (#2123): asked for with
    // `--no-provider`, and what a first run with no terminal does when
    // nothing names a provider and nothing here answers. A provider that WAS
    // named and doesn't answer still fails: that's a mistake to fix, not an
    // install to make without it.
    let chosen = if o.no_provider {
        None
    } else {
        match choose_or_ask(&o, env_key.as_deref(), home, interactive) {
            Ok(found) => Some(found),
            Err(e) if goes_on_without_one(&o, env_key.is_some(), interactive, fresh) => {
                eprintln!(
                    "vilago: no AI was found here, so this install starts with none. After \
                     you join, choose one in the Vilago app's Setup.\n  ({e:#})"
                );
                None
            }
            Err(e) => return Err(e),
        }
    };
    let Some((mut c, mut probed)) = chosen else {
        let w = write_without_a_provider(home, o.chatmail.as_deref())?;
        service_path(home, std::env::var_os("PATH").as_deref())?;
        return finish(home, &o, fresh, &w, NO_PROVIDER_YET);
    };
    if probed.needs_token {
        probed.note = token_at_the_terminal(home, &mut c)?;
    } else {
        adopt_the_token(home, &mut c)?;
    }
    let w = write(home, &c, o.force, o.chatmail.as_deref())?;
    service_path(home, std::env::var_os("PATH").as_deref())?;
    // **The effort cache, filled from the answer the probe already paid for.**
    // Before this, nothing populated it until a person typed `vilago models`,
    // so a fresh install ran every turn with the effort check off -- #85. The
    // provider is named the same way `config.toml` names it, because that is
    // the key a turn looks the model up under.
    //
    // After `write`, so a crash leaves a config with no cache rather than a
    // cache for a provider that was never written. A failure here is reported
    // and not fatal: an install that works with no effort check is what every
    // install did until now.
    if !probed.rungs.is_empty() {
        if let Err(e) = crate::ladders::record_ladder(home, &c.name, probed.rungs.clone()) {
            eprintln!("vilago: effort levels are not cached, so they go unchecked: {e:#}");
        }
    }
    finish(home, &o, fresh, &w, &probed.note)
}

/// What the probe line says for a first run with no AI (#2123).
const NO_PROVIDER_YET: &str = "none: no AI yet";

/// **Whether setup goes on with no AI when it finds none** (#2123): only on a
/// first run, with no terminal to ask at, and when nothing names a provider
/// -- no flag for one, and no `OPENROUTER_API_KEY`.
fn goes_on_without_one(o: &Options, env_key: bool, interactive: bool, fresh: bool) -> bool {
    fresh && !interactive && !env_key && o.names_a_provider().is_none()
}

/// **The config for a first run with no AI** (#2123): `[providers]` there
/// and empty, which is what "none yet" is -- a file with no `[providers]` at
/// all doesn't parse -- and the relay, as [`render_config`] names it.
fn write_without_a_provider(home: &Path, chatmail: Option<&str>) -> Result<Written> {
    let config = Config::path(home);
    if config.exists() {
        bail!(
            "{} already exists, and setting up with no AI is for a first run. \
             `vilago setup --force --provider KIND` adds one to it.",
            config.display()
        );
    }
    let relay = match chatmail {
        Some(d) => d.to_string(),
        None => crate::state::chatmail_default()?,
    };
    let mut root = toml::value::Table::new();
    root.insert("chatmail".into(), relay.clone().into());
    root.insert(
        "providers".into(),
        toml::Value::Table(toml::value::Table::new()),
    );
    turn_proxy_on(&mut root);
    no_taper(&mut root);
    let text = format!(
        "# No AI yet, written by `vilago setup` (#2123). After joining, the person\n\
         # chooses one in the Vilago app's Setup; `vilago setup --force --provider KIND`\n\
         # adds one here instead.\n{PROXY_NOTE}{TAPER_NOTE}{}",
        toml::to_string(&toml::Value::Table(root))?
    );
    let parsed: Config = toml::from_str(&text).context("the generated config is not valid")?;
    parsed.validate()?;
    crate::config::write_private(&config, &text)?;
    Ok(Written {
        config,
        key_file: None,
        provider: None,
        model: None,
        chatmail: relay,
    })
}

/// **After the config is written**: a `--force` on a set-up home stops
/// there, and a first run provisions its agent and prints the invite.
fn finish(home: &Path, o: &Options, fresh: bool, w: &Written, note: &str) -> Result<Outcome> {
    // A `--force` on a set-up home rotates the provider and nothing else: the
    // agents exist, and minting beside them would leave an account nobody owns.
    if !fresh {
        report(w, note, o.json, None, false)?;
        return Ok(Outcome::Done);
    }

    let rt = provisioning_runtime()?;
    let (_account, qr) = rt.block_on(provision_one(home))?;
    drop(rt);
    let invite_file = write_invite(home, &qr)?;
    let invite = Invite {
        url: &qr,
        file: &invite_file,
    };
    report(w, note, o.json, Some(&invite), !o.no_serve)?;
    Ok(if o.no_serve {
        Outcome::Done
    } else {
        Outcome::Serve
    })
}

/// The runtime provisioning runs on.
///
/// **Multi-threaded, because dc-core's sql layer says so.** `sql.rs` calls
/// `tokio::task::block_in_place`, which panics with *"can call blocking only
/// when running on the multi-threaded runtime"* on a current-thread runtime.
/// MEASURED 2026-09-19 on `base`: a fresh `vilago setup` panicked there before
/// it minted an account, because this was built with `new_current_thread`.
fn provisioning_runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(crate::WORKER_STACK)
        .build()
        .context("a runtime for provisioning")
}

/// Provision the first agent: one chatmail account, recorded pending.
///
/// **One, not two.** `pitch` mints two because a room with a single voice
/// cannot exercise turn-taking; the first run has one 1:1 and no room, and a
/// second mailbox is a standing cost with nobody to talk to (D2, D6).
///
/// The account is saved as pending BEFORE the invite is minted: a crash
/// between the two leaves an account `run` will announce rather than an
/// account nothing knows about.
///
/// **And its inbox is opened once before the invite exists** (#1125).
/// dc-core starts a folder it opens for the first time at the folder's
/// current end (`select_folder`'s `uid_next`), so a scan whose request was
/// already in the inbox then was never read: `--no-serve`'s invite, scanned
/// before the first `run` (Yuki, 2026-10-19). Once the inbox has been opened,
/// a request that comes later is read whenever `run` starts.
async fn provision_one(home: &Path) -> Result<(u32, String)> {
    let mut accounts = crate::Accounts::new(home.join("accounts"), true).await?;
    // Nothing is spoken for: this is the FIRST run, and it goes on to write a
    // default `State`. Adopting by position is what makes a re-run reuse the
    // account it minted last time rather than minting beside it.
    let (minted, provisioned) = mint_agents(home, &mut accounts, 1, &[]).await?;
    let id = *minted.first().context("no account was minted")?;
    println!(
        "chatmail accounts: {provisioned} newly provisioned, {} reused",
        minted.len() - provisioned
    );
    save_state(home, &State::default())?;
    waiting_only(home, &[id])?;
    let events = accounts.get_event_emitter();
    accounts.start_io().await;
    let ctx = accounts
        .get_account(id)
        .context("the account just minted")?;
    if let Err(e) = inbox_opened(&ctx, &events, id, INBOX_WAIT).await {
        accounts.stop_io().await;
        return Err(e);
    }
    let qr = crate::dc::securejoin_qr(&ctx, None)
        .await
        .context("mint the invite")?;
    accounts.stop_io().await;
    Ok((id, qr))
}

/// How long `setup` waits for a new agent's inbox to open (#1125).
const INBOX_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// **Wait until account `id` has opened its inbox once**: dc-core's
/// `ImapInboxIdle`, emitted once the inbox has been fetched, before it first
/// goes idle there. `events` is taken before IO starts, so the event can't
/// come before anyone listens.
async fn inbox_opened(
    ctx: &crate::dc::Context,
    events: &crate::dc::EventEmitter,
    id: u32,
    wait: std::time::Duration,
) -> Result<()> {
    let until = tokio::time::Instant::now() + wait;
    while let Ok(Some(e)) = tokio::time::timeout_at(until, events.recv()).await {
        if e.id == id && matches!(e.typ, crate::dc::EventType::ImapInboxIdle) {
            return Ok(());
        }
    }
    let relay = ctx
        .get_primary_self_addr()
        .await
        .ok()
        .and_then(|a| a.split('@').nth(1).map(str::to_string))
        .unwrap_or_else(|| "its mail server".into());
    bail!(
        "the new agent's inbox on {relay} didn't open within {}s, so no invite was made yet. \
         The agent's account is kept: once {relay} is reachable, `vilago run` opens its inbox \
         and shows the invite",
        wait.as_secs()
    )
}

/// **The service's PATH, written where the service reads it** (#304).
///
/// The unit reads `vilago.env` from the home, and a systemd user manager
/// starts with a short PATH of its own: MEASURED on Ubuntu 24.04, 2026-09-24,
/// it has neither `~/.local/bin` (claude's installer, `install.sh`) nor
/// Homebrew's mise, so a service that found nothing setup had found failed
/// every turn. Setup runs in the person's shell, which found them, and on a
/// host that is shipped a binary it is the only step that runs there --
/// `install.sh` writes the same line, for a host that builds its own.
///
/// Starts from `deploy/vilago.env.example` when there is no file, and adds a
/// PATH only when the file has none: one already there is the operator's.
fn service_path(home: &Path, path: Option<&std::ffi::OsStr>) -> Result<()> {
    // **Absolute directories only** (`deploy`, reviewing #311). A relative
    // entry -- `.`, `bin`, an empty one -- means wherever the service happens
    // to be, which is not where setup ran.
    let path = path
        .and_then(|p| p.to_str())
        .unwrap_or("")
        .split(':')
        .filter(|e| Path::new(e).is_absolute())
        .collect::<Vec<_>>()
        .join(":");
    if path.is_empty() {
        return Ok(());
    }
    let file = home.join("vilago.env");
    let existing = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            include_str!("../../../deploy/vilago.env.example").to_string()
        }
        Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
    };
    if existing
        .lines()
        .any(|l| l.trim_start().starts_with("PATH="))
    {
        return Ok(());
    }
    crate::config::write_private(
        &file,
        &format!(
            "{}\n# The PATH `vilago setup` ran with, for the service (#304).\nPATH=\"{path}\"",
            existing.trim_end()
        ),
    )
}

/// Where a claude provider's token lives in the home: beside the others in
/// `secrets/`, named for the provider.
fn token_path(c: &Candidate) -> PathBuf {
    PathBuf::from("secrets").join(format!("{}-oauth-token", c.name))
}

fn set_token(c: &mut Candidate, rel: PathBuf) {
    if let Provider::ClaudeCode {
        oauth_token_file, ..
    } = &mut c.provider
    {
        *oauth_token_file = Some(rel);
    }
}

fn secrets_dir(home: &Path) -> Result<()> {
    let dir = home.join("secrets");
    std::fs::create_dir_all(&dir).with_context(|| format!("making {}", dir.display()))?;
    crate::config::set_mode(&dir, 0o700)
}

/// **Get a claude provider its token at the terminal, then ask with it** (#304).
///
/// The same `claude setup-token` exchange the in-chat renewal relays (#258),
/// run where the person already is: they see the CLI's link and paste its
/// code into it. Then the provider is asked through `provider_answers`, the
/// check a turn relies on, so what setup passes is what a turn runs on.
fn token_at_the_terminal(home: &Path, c: &mut Candidate) -> Result<String> {
    let bin = resolve_agent_bin(Cli::Claude, c.bin_clone())?;
    let rel = token_path(c);
    secrets_dir(home)?;
    println!(
        "\nclaude runs each agent turn on a login token of its own, not on this \
         machine's login\n(sharing that one would log the agents out in turn). \
         `claude setup-token` makes one now:\nopen the link it shows, sign in, and \
         paste the code back here.\n"
    );
    crate::reauth::token_at_a_terminal(&bin, &home.join(&rel), std::process::Stdio::inherit())?;
    set_token(c, rel);
    crate::provision::provider_answers(home, &c.name, &c.provider)
        .context("the token was saved, but claude did not answer with it")?;
    Ok("claude answered with its own token".into())
}

/// **A token given with `--oauth-token-file` becomes the home's own copy.**
///
/// It was already asked with, from where it was given. Copied rather than
/// pointed at, because it may be somewhere temporary, and the harness resolves
/// the path under its home at every turn. Nothing to do for any other kind, or
/// for a claude provider whose token is already under `secrets/`.
fn adopt_the_token(home: &Path, c: &mut Candidate) -> Result<()> {
    let Provider::ClaudeCode {
        oauth_token_file: Some(given),
        ..
    } = &c.provider
    else {
        return Ok(());
    };
    if !given.is_absolute() {
        return Ok(());
    }
    let token = crate::credentials::read_oauth_token(given)?;
    let rel = token_path(c);
    secrets_dir(home)?;
    crate::config::write_private(&home.join(&rel), &format!("{}\n", token.expose()))?;
    set_token(c, rel);
    Ok(())
}

/// Pick a provider: **ask, at a terminal**, and detect without one.
///
/// A person at a terminal chooses (#304, owner 2026-09-24: "why am I not
/// getting to pick which provider"). It used to detect even then and take the
/// first kind that authenticated, so on a machine with `claude` logged in
/// nobody was asked. Detection stays for an install with no terminal, where it
/// is the only thing that can decide and is deterministic.
fn choose_or_ask(
    o: &Options,
    env_key: Option<&str>,
    home: &Path,
    interactive: bool,
) -> Result<(Candidate, Probed)> {
    // One closure for both paths, so the detect attempt and the interactive
    // pick cannot end up probing differently.
    let probe = |c: &Candidate| probe(c, home, interactive);
    let mut input = std::io::stdin().lock();
    choose_or_ask_from(o, env_key, &probe, interactive, &mut input)
}

/// The choice, with the reader passed in so a test can script it.
fn choose_or_ask_from(
    o: &Options,
    env_key: Option<&str>,
    probe: &Prober<'_>,
    interactive: bool,
    input: &mut dyn BufRead,
) -> Result<(Candidate, Probed)> {
    if interactive && o.provider.is_none() {
        return ask_provider_from(o, env_key, probe, input);
    }
    choose(o, env_key, probe)
}

/// The asking, with the reader passed in so a test can script it.
fn ask_provider_from(
    o: &Options,
    env_key: Option<&str>,
    probe: &Prober<'_>,
    input: &mut dyn BufRead,
) -> Result<(Candidate, Probed)> {
    println!("Which provider should your agents use?");
    for (i, k) in Kind::DETECT.iter().enumerate() {
        println!("  {}. {} — {}", i + 1, k.name(), k.requirement());
    }
    let kind = loop {
        print!("provider [1-{}]: ", Kind::DETECT.len());
        std::io::Write::flush(&mut std::io::stdout())?;
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            bail!("no answer on stdin");
        }
        match line.trim().parse::<usize>() {
            Ok(n) if (1..=Kind::DETECT.len()).contains(&n) => break Kind::DETECT[n - 1],
            _ => println!("say a number from 1 to {}.", Kind::DETECT.len()),
        }
    };
    let mut chosen = o.clone();
    chosen.provider = Some(kind);
    if kind == Kind::Openrouter && chosen.key.is_none() {
        print!("OpenRouter API key: ");
        std::io::Write::flush(&mut std::io::stdout())?;
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            bail!("no key on stdin");
        }
        let key = line.trim().to_string();
        if key.is_empty() {
            bail!("an empty key is not a key");
        }
        chosen.key = Some(key.into());
    }
    choose(&chosen, env_key, probe)
}

/// The real probe, dispatched by kind.
///
/// **`home` is here for one reason**: a CLI probe may have to install the
/// runtime first (#253), and the free-space check before that download has to
/// ask about the filesystem the install lands on. `choose` and
/// `ask_provider_from` already take a prober, so `run` passes a closure that
/// captures the home rather than this becoming a threaded argument everywhere.
fn probe(c: &Candidate, home: &Path, interactive: bool) -> Result<Probed> {
    match c.kind {
        Kind::Openrouter | Kind::Compatible => probe_routed(c),
        // **The chat is primary for ollama**, not the model list: the default
        // is a `:cloud` tag, and the local server can LIST it while not being
        // signed in to ollama.com.
        Kind::Ollama => probe_chat(c),
        Kind::Claude | Kind::Codex => probe_cli(c, home, interactive),
    }
}

// The dispatch above is the only caller of `probe_chat` for Ollama; the routed
// arm reaches it through `probe_routed`. Both prove auth with a generation.

impl Candidate {
    /// A person asked for this kind by name. See the field.
    fn named(mut self) -> Self {
        self.named = true;
        self
    }

    fn bin_clone(&self) -> Option<PathBuf> {
        Cli::of(&self.provider).and_then(|(_, bin)| bin.map(Path::to_path_buf))
    }
}

/// **An OpenRouter install, written the way `vilago setup` writes one**, for
/// tests elsewhere that need the config setup produces (#504): the key in
/// `secrets/openrouter`, and `config.toml` rendered, validated and written by
/// [`write`]. No probe runs.
#[cfg(test)]
pub(crate) fn write_openrouter_for_test(home: &Path) {
    let o = Options::parse(&["--provider", "openrouter", "--key", "sk-or-test"].map(String::from))
        .expect("the flags parse");
    let c = candidate_for(Kind::Openrouter, &o, None).expect("an openrouter candidate");
    write(home, &c, false, None).expect("setup writes the config");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Setup waits for the new agent's inbox to open, and says which server
    /// didn't** (#1125). Another account's event doesn't count.
    #[tokio::test(flavor = "multi_thread")]
    async fn setup_waits_for_the_new_inbox_and_names_the_server_when_it_doesnt_open() {
        let dir = vilago_core::test_support::scratch("setup-inbox-wait");
        let mut accounts = crate::Accounts::new(dir.join("accounts"), true)
            .await
            .unwrap();
        let (id, other) = (
            accounts.add_account().await.unwrap(),
            accounts.add_account().await.unwrap(),
        );
        let ctx = accounts.get_account(id).unwrap();
        let events = accounts.get_event_emitter();
        let short = std::time::Duration::from_millis(300);
        accounts
            .get_account(other)
            .unwrap()
            .emit_event(crate::dc::EventType::ImapInboxIdle);
        let e = inbox_opened(&ctx, &events, id, short).await.unwrap_err();
        assert!(
            e.to_string().contains("didn't open") && e.to_string().contains("mail server"),
            "{e}"
        );
        // **What works next** (deploy's review): the account is already saved, so
        // `setup` refuses a second run; `run` opens the inbox and shows the invite.
        assert!(
            e.to_string().contains("`vilago run`") && !e.to_string().contains("run setup again"),
            "{e}"
        );
        ctx.emit_event(crate::dc::EventType::ImapInboxIdle);
        inbox_opened(&ctx, &events, id, std::time::Duration::from_secs(5))
            .await
            .unwrap();
    }

    /// **One OpenRouter default, Yuki's** (#591, decision 2): setup and the
    /// key card offer the same model, and it is the one the evals measured.
    #[test]
    fn openrouter_defaults_to_the_model_yuki_chose_here_and_on_the_card() {
        assert_eq!(
            Kind::Openrouter.default_model(),
            Some("deepseek/deepseek-v4.1-flash")
        );
        assert_eq!(
            vilago_core::keycards::provider_kind("openrouter").map(|k| k.model),
            Some("deepseek/deepseek-v4.1-flash")
        );
        assert_eq!(
            Kind::Openrouter.default_base_url(),
            Some("https://openrouter.ai/api/v1")
        );
    }

    /// **`openai` names no endpoint** (#591): it is a calls key on the card,
    /// so setup refuses it and says how to run agents on OpenAI instead. The
    /// two spellings that stay are still taken.
    #[test]
    fn openai_is_refused_with_the_way_to_run_agents_on_openai() {
        let e = Kind::parse("openai").unwrap_err().to_string();
        assert!(e.contains("--provider compatible"), "{e}");
        assert!(e.contains("https://api.openai.com/v1"), "{e}");
        for ok in ["compatible", "openai-compatible"] {
            assert_eq!(Kind::parse(ok).unwrap(), Kind::Compatible, "{ok}");
        }
    }

    /// **Only codex has a login proof here.** Claude is asked with its own
    /// token through `provider_answers` (#304), whose command comes from
    /// `claude_print`, so the no-built-in-tools rule (#284) is pinned where
    /// it now runs: `claude_print_removes_the_built_in_tools`.
    #[test]
    fn the_codex_login_proof_is_one_exec() {
        let codex: Vec<String> = login_proof(Path::new("codex"))
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            codex,
            vec![
                "exec",
                "--skip-git-repo-check",
                "reply with the single word OK"
            ]
        );
    }
    use vilago_core::InstanceKey;

    fn opts(args: &[&str]) -> Options {
        Options::parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
    }

    /// **`--no-provider`** (#2123): a first run with no AI, which goes with
    /// nothing that names one, and isn't a `--force`.
    #[test]
    fn no_provider_parses_and_refuses_what_names_one() {
        assert!(
            opts(&[
                "--no-provider",
                "--no-serve",
                "--chatmail",
                "relay.example.org"
            ])
            .no_provider
        );
        for named in [
            &["--key", "sk-or-test"][..],
            &["--provider", "ollama"],
            &["--oauth-token-file", "/t"],
            &["--model", "m"],
            &["--name", "mine"],
            &["--force"],
        ] {
            let mut args = vec!["--no-provider".to_string()];
            args.extend(named.iter().map(|s| s.to_string()));
            let Err(e) = Options::parse(&args) else {
                panic!("--no-provider went with {named:?}");
            };
            assert!(format!("{e:#}").contains(named[0]), "{named:?}: {e:#}");
        }
    }

    /// **With no terminal and nothing named, finding nothing is a first run
    /// with no AI** (#2123), and anything that names a provider, a terminal
    /// to ask at, or a home already set up keeps the refusal.
    #[test]
    fn with_nothing_named_and_nobody_to_ask_setup_goes_on_without_one() {
        let none = opts(&["--no-serve"]);
        assert!(goes_on_without_one(&none, false, false, true));
        assert!(
            !goes_on_without_one(&none, true, false, true),
            "OPENROUTER_API_KEY names one"
        );
        assert!(
            !goes_on_without_one(&none, false, true, true),
            "a terminal asks"
        );
        assert!(
            !goes_on_without_one(&none, false, false, false),
            "not a first run"
        );
        for named in [
            &["--key", "k"][..],
            &["--provider", "ollama"],
            &["--model", "m"],
        ] {
            assert!(
                !goes_on_without_one(&opts(named), false, false, true),
                "{named:?}"
            );
        }
    }

    /// **The config a first run with no AI writes** (#2123): it loads as
    /// every turn reads it, names no provider and names the relay, and it is
    /// never written over a config that's there.
    #[test]
    fn a_config_with_no_ai_loads_and_names_its_relay() {
        let home = vilago_core::test_support::scratch("setup-no-provider");
        let w = write_without_a_provider(&home, Some("relay.example.org")).unwrap();
        assert!(w.provider.is_none() && w.key_file.is_none());
        let c = crate::providers::load_config(&home).expect("an install with no AI loads");
        assert!(c.providers.is_empty());
        assert_eq!(c.chatmail.as_deref(), Some("relay.example.org"));
        assert!(
            write_without_a_provider(&home, None).is_err(),
            "written over"
        );
        let j = result_json(&w, NO_PROVIDER_YET, None, false).to_string();
        assert!(j.contains("\"provider\":null"), "{j}");
    }

    #[test]
    fn flags_parse_and_unknown_ones_are_refused() {
        let o = opts(&[
            "--provider",
            "ollama",
            "--model",
            "m",
            "--json",
            "--force",
            "--no-serve",
        ]);
        assert_eq!(o.provider, Some(Kind::Ollama));
        assert_eq!(o.model.as_deref(), Some("m"));
        assert!(o.json && o.force && o.no_serve);
        assert!(Options::parse(&["--nope".into()]).is_err());
        assert!(
            Options::parse(&["--provider".into()]).is_err(),
            "missing value"
        );
    }

    /// **A key names its provider when nobody else does.** The alternative is
    /// probing four kinds to reach the one the operator already named.
    #[test]
    fn a_key_with_no_provider_means_openrouter() {
        let o = opts(&["--key", "sk-or-test"]);
        assert_eq!(o.provider, Some(Kind::Openrouter));
        // And an explicit provider still wins.
        let o = opts(&["--provider", "ollama", "--key", "sk-or-test"]);
        assert_eq!(o.provider, Some(Kind::Ollama));
    }

    #[test]
    fn the_detection_order_is_quality_first() {
        assert_eq!(
            Kind::DETECT,
            [Kind::Openrouter, Kind::Claude, Kind::Codex, Kind::Ollama]
        );
    }

    #[test]
    fn the_first_kind_that_authenticates_wins() {
        // Only claude answers: it is chosen even though ollama is "available".
        let o = Options::default();
        let probe = |c: &Candidate| -> Result<Probed> {
            if c.kind == Kind::Claude {
                Ok(String::from("claude said yes").into())
            } else {
                bail!("nope")
            }
        };
        let (c, note) = choose(&o, Some("sk-or-test"), &probe).unwrap();
        assert_eq!(
            c.kind,
            Kind::Claude,
            "env key present but no key reaches a probe? \
             openrouter probes with it and fails, so claude is next"
        );
        assert_eq!(note.note, "claude said yes");
    }

    #[test]
    fn an_env_key_wins_when_it_authenticates() {
        let o = Options::default();
        let probe = |c: &Candidate| -> Result<Probed> {
            if c.kind == Kind::Openrouter {
                assert_eq!(
                    c.key.as_ref().map(vilago_core::Secret::expose),
                    Some("sk-or-test")
                );
                Ok(String::from("openrouter said yes").into())
            } else {
                bail!("nope")
            }
        };
        let (c, _) = choose(&o, Some("sk-or-test"), &probe).unwrap();
        assert_eq!(c.kind, Kind::Openrouter);
    }

    #[test]
    fn nothing_available_names_every_kind_and_what_it_wanted() {
        let o = Options::default();
        let probe = |_: &Candidate| -> Result<Probed> { bail!("refused") };
        let e = choose(&o, None, &probe).map(|(c, _)| c).unwrap_err();
        let m = format!("{e:#}");
        for k in Kind::DETECT {
            assert!(m.contains(k.name()), "{m}");
            assert!(m.contains(k.requirement()), "{m}");
        }
    }

    #[test]
    fn an_explicit_provider_is_attempted_even_when_detection_would_not() {
        let o = opts(&["--provider", "ollama", "--model", "m"]);
        let probe = |c: &Candidate| -> Result<Probed> {
            assert_eq!(c.kind, Kind::Ollama);
            Ok(String::from("ok").into())
        };
        let (c, _) = choose(&o, None, &probe).unwrap();
        assert_eq!(c.kind, Kind::Ollama);
    }

    #[test]
    fn the_generated_config_loads_and_carries_the_key_file() {
        let o = opts(&["--provider", "openrouter", "--key", "sk-or-test"]);
        let c = candidate_for(Kind::Openrouter, &o, None).unwrap();
        let text = render_config(None, &c, Some(Path::new("secrets/openrouter")), None).unwrap();
        let parsed: Config = toml::from_str(&text).unwrap();
        parsed.validate().unwrap();
        let p = parsed.provider("openrouter").unwrap();
        assert!(matches!(
            p,
            Provider::OpenaiCompatible { base_url, model, api_key: None, api_key_file: Some(f), context: None }
                if base_url == "https://openrouter.ai/api/v1"
                && model == "deepseek/deepseek-v4.1-flash"
                && f.as_path() == Path::new("secrets/openrouter")
        ));
        assert!(
            !text.contains("sk-or-test"),
            "the key is never in config.toml"
        );
    }

    /// **The config setup writes names the chatmail relay**: `--chatmail`'s
    /// when given, replacing one already there; otherwise the one the file
    /// already names, and on a new file the default.
    #[test]
    fn the_config_names_the_chatmail_relay() {
        let o = opts(&["--provider", "codex", "--chatmail", "relay.example.org"]);
        assert_eq!(o.chatmail.as_deref(), Some("relay.example.org"));
        let c = candidate_for(Kind::Codex, &o, None).unwrap();
        let named = |text: &str| toml::from_str::<Config>(text).unwrap().chatmail;
        let given = render_config(None, &c, None, Some("relay.example.org")).unwrap();
        assert_eq!(named(&given).as_deref(), Some("relay.example.org"));
        let kept = render_config(Some(&given), &c, None, None).unwrap();
        assert_eq!(named(&kept).as_deref(), Some("relay.example.org"), "kept");
        let replaced = render_config(Some(&given), &c, None, Some("other.example.org")).unwrap();
        assert_eq!(
            named(&replaced).as_deref(),
            Some("other.example.org"),
            "replaced"
        );
        if std::env::var("VILAGO_CHATMAIL").map_or(true, |d| d.trim().is_empty()) {
            let fresh = render_config(None, &c, None, None).unwrap();
            assert_eq!(
                named(&fresh).as_deref(),
                Some(crate::config::DEFAULT_CHATMAIL),
                "a new file names the default"
            );
        }
        assert!(
            Options::parse(&["--chatmail".into(), "https://x.org".into()]).is_err(),
            "a URL is not a relay"
        );
    }

    #[test]
    fn a_spawned_config_carries_the_model_and_nothing_else_by_default() {
        let o = opts(&["--provider", "codex"]);
        let c = candidate_for(Kind::Codex, &o, None).unwrap();
        let text = render_config(None, &c, None, None).unwrap();
        let parsed: Config = toml::from_str(&text).unwrap();
        parsed.validate().unwrap();
        let Provider::Codex {
            model,
            bin,
            credentials,
        } = parsed.provider("codex").unwrap()
        else {
            panic!("expected codex");
        };
        assert_eq!(model.as_deref(), Some("gpt-5.6-terra"));
        assert!(
            bin.is_none() && credentials.is_none(),
            "defaults are the CLI's"
        );
    }

    /// **A new config turns the key proxy on** (#2181). Every config setup
    /// writes where there was none holds an empty `[proxy]`, which is on,
    /// through [`render_config`] and through [`write`], the way a first run
    /// reaches it. Without it a fresh install had no proxy: Setup's "Connect a
    /// service" was off, a ChatGPT sign-in through Codex was refused, and the
    /// GitHub token sat in agents' environment.
    #[test]
    fn a_new_config_has_the_key_proxy_on() {
        let o = opts(&["--provider", "codex"]);
        let c = candidate_for(Kind::Codex, &o, None).unwrap();
        let text = render_config(None, &c, None, Some("relay.example.org")).unwrap();
        assert!(text.contains("\n[proxy]\n"), "{text}");
        let parsed: Config = toml::from_str(&text).unwrap();
        parsed.validate().unwrap();
        assert!(parsed.proxy_on(), "{text}");

        let home = tmp();
        write(&home, &c, false, Some("relay.example.org")).unwrap();
        let written = std::fs::read_to_string(Config::path(&home)).unwrap();
        let loaded: Config = toml::from_str(&written).unwrap();
        assert!(loaded.proxy_on(), "{written}");
    }

    /// **`--no-provider` writes it too** (#2181): that path builds its own
    /// file, not through [`render_config`].
    #[test]
    fn a_config_with_no_ai_has_the_key_proxy_on() {
        let home = vilago_core::test_support::scratch("setup-no-provider-proxy");
        write_without_a_provider(&home, Some("relay.example.org")).unwrap();
        let c = crate::providers::load_config(&home).expect("an install with no AI loads");
        assert!(c.proxy_on());
    }

    /// **A new install has no taper** (#2256 PR 5, D7): both ways setup
    /// writes a config new say `taper = "none"`, which the slots read as no
    /// taper. A merge into a config that's there adds no `[work]`, so an
    /// install set up before keeps the taper its absent key means.
    #[test]
    fn a_new_config_has_no_taper_and_a_merge_adds_none() {
        let o = opts(&["--provider", "codex"]);
        let c = candidate_for(Kind::Codex, &o, None).unwrap();
        let text = render_config(None, &c, None, Some("relay.example.org")).unwrap();
        let parsed: Config = toml::from_str(&text).unwrap();
        parsed.validate().unwrap();
        let taper = |c: &Config| c.work.as_ref().and_then(|w| w.taper.clone());
        assert_eq!(taper(&parsed).as_deref(), Some("none"), "{text}");
        assert!(text.contains(TAPER_NOTE), "{text}");
        let slots = crate::work::slots::Settings::from_section(parsed.work.as_ref(), 16_000_000);
        assert_eq!(slots.mode, crate::config::WorkMode::Slots, "{text}");
        assert_eq!(slots.taper, None, "{text}");

        let home = vilago_core::test_support::scratch("setup-no-provider-taper");
        write_without_a_provider(&home, Some("relay.example.org")).unwrap();
        let c2 = crate::providers::load_config(&home).expect("an install with no AI loads");
        assert_eq!(taper(&c2).as_deref(), Some("none"));

        let merged =
            render_config(Some("chatmail = \"relay.example.org\"\n"), &c, None, None).unwrap();
        let parsed: Config = toml::from_str(&merged).unwrap();
        assert!(parsed.work.is_none(), "{merged}");
    }

    /// **Merging into a config that's there leaves `[proxy]` as it is**
    /// (#2181). An operator who took it out did so on purpose, which is how
    /// `config.rs` says to give agents the token back, and `off = true` is
    /// theirs too. `--force` adds a provider and nothing else.
    #[test]
    fn merging_into_a_config_leaves_the_proxy_as_it_was() {
        let o = opts(&["--provider", "codex"]);
        let c = candidate_for(Kind::Codex, &o, None).unwrap();
        let merged = |existing: &str| -> (String, Config) {
            let text = render_config(Some(existing), &c, None, None).unwrap();
            let parsed = toml::from_str(&text).unwrap();
            (text, parsed)
        };
        let relay = "chatmail = \"relay.example.org\"\n";

        let (text, none) = merged(relay);
        assert!(
            none.proxy.is_none() && !none.proxy_on(),
            "added one: {text}"
        );
        assert!(!text.contains("[proxy]"), "{text}");

        let (text, off) = merged(&format!("{relay}[proxy]\noff = true\n"));
        assert!(off.proxy.is_some() && !off.proxy_on(), "{text}");

        let (text, on) = merged(&format!("{relay}[proxy]\n"));
        assert!(on.proxy_on(), "{text}");
    }

    fn tmp() -> PathBuf {
        vilago_core::test_support::scratch("vilagosetup")
    }

    /// **An OpenRouter setup makes pictures with the same key** (#504):
    /// through [`write`], the config it leaves has `[images]` borrowing the
    /// provider's key, and that resolves to an image client. The header says
    /// so, for whoever opens the file.
    #[test]
    fn an_openrouter_setup_turns_on_pictures_with_its_key() {
        let home = tmp();
        write_openrouter_for_test(&home);
        let text = std::fs::read_to_string(Config::path(&home)).unwrap();
        let cfg = crate::providers::load_config(&home).unwrap();
        let images = cfg.images.as_ref().expect("[images] written");
        assert_eq!(images.key_from.as_deref(), Some("openrouter"), "{text}");
        assert!(images.api_key_file.is_none(), "{text}");
        assert!(
            matches!(cfg.image_client(&home), Ok(Some(_))),
            "the borrowed key does not resolve:\n{text}"
        );
        assert!(text.contains("borrows provider \"openrouter\""), "{text}");
    }

    /// **Only a provider at the image endpoint's own address with a key**: an
    /// ollama setup (no key), another OpenAI-compatible server (a key, but
    /// elsewhere) and OpenRouter's address with no key get no `[images]`, so no
    /// key is sent where it was not meant to go and none is borrowed from a
    /// provider that has none.
    #[test]
    fn a_setup_elsewhere_writes_no_images() {
        for (tag, args, kind) in [
            (
                "ollama",
                vec!["--provider", "ollama", "--model", "m"],
                Kind::Ollama,
            ),
            (
                "elsewhere",
                vec![
                    "--provider",
                    "openai-compatible",
                    "--base-url",
                    "https://llm.example.org/v1",
                    "--model",
                    "m",
                    "--key",
                    "sk-x",
                ],
                Kind::Compatible,
            ),
            // OpenRouter's own address but no key: `key_from` would name a
            // provider with nothing to borrow.
            (
                "keyless",
                vec![
                    "--provider",
                    "openai-compatible",
                    "--base-url",
                    "https://openrouter.ai/api/v1",
                    "--model",
                    "z-ai/glm-5.3-flash",
                ],
                Kind::Compatible,
            ),
        ] {
            let home = vilago_core::test_support::scratch(&format!("setup-noimages-{tag}"));
            let c = candidate_for(kind, &opts(&args), None).unwrap();
            write(&home, &c, false, None).unwrap();
            let cfg = crate::providers::load_config(&home).unwrap();
            assert!(cfg.images.is_none(), "{tag}: {:?}", cfg.images);
        }
    }

    /// **An existing `[images]` is the operator's and is kept** (#504): a
    /// `--force` setup of OpenRouter over a config with its own image key does
    /// not replace it with `key_from`.
    #[test]
    fn an_existing_images_block_is_kept() {
        let home = tmp();
        std::fs::create_dir_all(home.join("secrets")).unwrap();
        std::fs::write(home.join("secrets/images-key"), "sk-img\n").unwrap();
        std::fs::write(
            Config::path(&home),
            "[providers.local]\nkind = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\n\
             model = \"m\"\n\n[images]\napi_key_file = \"secrets/images-key\"\n",
        )
        .unwrap();
        let o = opts(&["--provider", "openrouter", "--key", "sk-or-test"]);
        let c = candidate_for(Kind::Openrouter, &o, None).unwrap();
        write(&home, &c, true, None).unwrap();
        let images = crate::providers::load_config(&home)
            .unwrap()
            .images
            .expect("[images] kept");
        assert_eq!(
            images.api_key_file.as_deref(),
            Some(Path::new("secrets/images-key"))
        );
        assert!(images.key_from.is_none(), "{images:?}");
    }

    #[test]
    fn write_puts_the_key_in_a_600_file_and_the_config_beside_it() {
        let home = tmp();
        let o = opts(&["--provider", "openrouter", "--key", "sk-or-test"]);
        let c = candidate_for(Kind::Openrouter, &o, None).unwrap();
        let w = write(&home, &c, false, None).unwrap();
        assert!(w.config.exists());
        let key = w.key_file.as_ref().unwrap();
        assert_eq!(std::fs::read_to_string(key).unwrap().trim(), "sk-or-test");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(key).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "mode {mode:o}");
            let dir = std::fs::metadata(home.join("secrets"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir, 0o700, "dir mode {dir:o}");
            let cfg = std::fs::metadata(&w.config).unwrap().permissions().mode() & 0o777;
            assert_eq!(cfg, 0o600, "config mode {cfg:o}");
        }
    }

    #[test]
    fn an_existing_config_is_not_replaced_without_force() {
        let home = tmp();
        let o = opts(&["--provider", "codex"]);
        let c = candidate_for(Kind::Codex, &o, None).unwrap();
        write(&home, &c, false, None).unwrap();
        let before = std::fs::read_to_string(Config::path(&home)).unwrap();
        let e = write(&home, &c, false, None).unwrap_err();
        assert!(format!("{e:#}").contains("--force"), "{e:#}");
        assert_eq!(
            before,
            std::fs::read_to_string(Config::path(&home)).unwrap()
        );
        write(&home, &c, true, None).unwrap();
    }

    #[test]
    fn the_json_result_never_carries_the_key() {
        let w = Written {
            config: PathBuf::from("/h/config.toml"),
            key_file: Some(PathBuf::from("/h/secrets/openrouter")),
            provider: Some("openrouter".into()),
            model: Some("deepseek/deepseek-v4.1-flash".into()),
            chatmail: "nine.testrun.org".into(),
        };
        let j = result_json(&w, "6 models listed", None, false).to_string();
        assert!(!j.contains("sk-"), "{j}");
        assert!(j.contains("deepseek/deepseek-v4.1-flash"), "{j}");
        assert!(j.contains("/h/secrets/openrouter"), "{j}");
    }

    /// The invite is a field, so a scripted install can read it without the
    /// terminal; the QR is for people and stays out of the JSON.
    #[test]
    fn the_json_result_carries_the_invite_when_there_is_one() {
        let w = Written {
            config: PathBuf::from("/h/config.toml"),
            key_file: None,
            provider: Some("ollama".into()),
            model: Some("m".into()),
            chatmail: "relay.example.org".into(),
        };
        let invite = Invite {
            url: "https://i.delta.chat/#abc",
            file: Path::new("/h/invite.txt"),
        };
        let j = result_json(&w, "probe", Some(&invite), true).to_string();
        assert!(j.contains("i.delta.chat"), "{j}");
        assert!(j.contains("/h/invite.txt"), "{j}");
        assert!(j.contains("\"chatmail\":\"relay.example.org\""), "{j}");
    }

    /// **Setup is for a fresh install.** A home that already has a state is
    /// refused before anything is probed or minted; `--force` rotates the
    /// provider instead.
    #[test]
    fn an_existing_state_is_refused_without_force() {
        let home = tmp();
        std::fs::write(home.join("state.json"), "{}").unwrap();
        let e = run(&home, &["--provider".into(), "codex".into()]).unwrap_err();
        assert!(format!("{e:#}").contains("already set up"), "{e:#}");
    }

    /// **The runtime dc-core's sql layer requires.** `block_in_place` panics on
    /// a current-thread runtime, which is what a fresh setup did MEASURED
    /// 2026-09-19 on `base`: *"can call blocking only when running on the
    /// multi-threaded runtime"*.
    #[test]
    fn the_provisioning_runtime_can_block_in_place() {
        let rt = provisioning_runtime().unwrap();
        rt.block_on(async {
            tokio::task::block_in_place(|| {});
        });
    }

    /// **At a terminal the person picks, even when a kind would have
    /// authenticated on its own** (#304). OpenRouter has a key here and would
    /// have won detection; the person says 2 and gets claude, and nothing
    /// else is probed first.
    #[test]
    fn a_terminal_is_asked_which_provider_even_when_one_would_authenticate() {
        let probed = std::cell::RefCell::new(Vec::new());
        let probe = |c: &Candidate| -> Result<Probed> {
            probed.borrow_mut().push(c.kind);
            Ok(String::from("yes").into())
        };
        let mut input = std::io::Cursor::new(b"2\n".to_vec());
        let (c, _) = choose_or_ask_from(
            &Options::default(),
            Some("sk-or-test"),
            &probe,
            true,
            &mut input,
        )
        .unwrap();
        assert_eq!(c.kind, Kind::DETECT[1]);
        assert_eq!(
            *probed.borrow(),
            vec![Kind::DETECT[1]],
            "it probed before asking"
        );
    }

    /// And without a terminal nothing is asked: detection decides, in its
    /// order, as it always has -- a scripted install has nobody to answer.
    #[test]
    fn without_a_terminal_detection_decides_and_nothing_is_read() {
        let probed = std::cell::RefCell::new(Vec::new());
        let probe = |c: &Candidate| -> Result<Probed> {
            probed.borrow_mut().push(c.kind);
            if c.kind == Kind::Codex {
                Ok(String::from("codex said yes").into())
            } else {
                bail!("nope")
            }
        };
        let mut input = std::io::Cursor::new(b"1\n".to_vec());
        let (c, _) =
            choose_or_ask_from(&Options::default(), None, &probe, false, &mut input).unwrap();
        assert_eq!(c.kind, Kind::Codex);
        assert_eq!(
            input.position(),
            0,
            "it read an answer nobody could have typed"
        );
    }

    /// **A claude provider with no token waits for one at a terminal and is
    /// refused without one**, saying how to supply it (#304).
    #[test]
    fn claude_without_a_token_waits_at_a_terminal_and_is_refused_without_one() {
        let at = without_a_token(efforts::Rungs::new(), true).unwrap();
        assert!(
            at.needs_token,
            "at a terminal it is next in line for a token"
        );
        let Err(e) = without_a_token(efforts::Rungs::new(), false) else {
            panic!("a claude provider with no token passed without a terminal");
        };
        assert!(format!("{e:#}").contains("--oauth-token-file"), "{e:#}");
    }

    fn claude(o: &Options) -> Candidate {
        candidate_for(Kind::Claude, o, None).unwrap()
    }

    fn a_home(tag: &str) -> PathBuf {
        vilago_core::test_support::scratch(&format!("vilago-setup304-{tag}"))
    }

    /// **Setup never writes a claude provider no turn can run on.** This is
    /// the config it wrote on `base` on 2026-09-24. With a token it writes the
    /// `oauth_token_file` the harness reads, and that parses back.
    #[test]
    fn a_claude_provider_is_written_only_with_its_token() {
        let home = a_home("write");
        let mut c = claude(&opts(&["--provider", "claude"]));
        let e = write(&home, &c, false, None).unwrap_err();
        assert!(format!("{e:#}").contains("needs oauth_token_file"), "{e:#}");
        assert!(!Config::path(&home).exists(), "it wrote the config anyway");

        let rel = token_path(&c);
        set_token(&mut c, rel);
        write(&home, &c, false, None).unwrap();
        let cfg: Config =
            toml::from_str(&std::fs::read_to_string(Config::path(&home)).unwrap()).unwrap();
        match cfg.provider("claude") {
            Some(Provider::ClaudeCode {
                oauth_token_file, ..
            }) => assert_eq!(
                oauth_token_file.as_deref(),
                Some(Path::new("secrets/claude-oauth-token"))
            ),
            other => panic!("not a claude provider: {other:?}"),
        }
    }

    /// **A token given on the command line becomes the home's own copy**,
    /// mode 0600 under `secrets/`, and the config names that copy.
    #[test]
    fn a_given_token_becomes_the_homes_own_copy() {
        use std::os::unix::fs::PermissionsExt;
        let home = a_home("adopt");
        let given = home.join("elsewhere-token");
        std::fs::write(&given, "sk-ant-oat01-given\n").unwrap();
        let mut c = claude(&opts(&["--oauth-token-file", given.to_str().unwrap()]));
        adopt_the_token(&home, &mut c).unwrap();
        let copy = home.join("secrets/claude-oauth-token");
        assert_eq!(
            std::fs::read_to_string(&copy).unwrap().trim(),
            "sk-ant-oat01-given"
        );
        assert_eq!(
            std::fs::metadata(&copy).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(matches!(
            &c.provider,
            Provider::ClaudeCode { oauth_token_file: Some(f), .. }
                if f == Path::new("secrets/claude-oauth-token")
        ));
    }

    /// **Both of setup's claude paths ask through the turn's own check.** The
    /// probe with a given token, and the terminal path after it stores one,
    /// both call `provider_answers` with the provider being written -- the
    /// check `make_agent` uses (#283) -- and never the host-login proof,
    /// which is codex's alone now. A source check, because that call spawns
    /// a real `claude` resolved through `resolve_agent_bin`, which refuses a
    /// script stand-in; `claude_answers` itself is tested in main.rs.
    #[test]
    fn setup_asks_claude_through_the_turns_own_check() {
        let src = include_str!("setup.rs");
        let body = |name: &str| -> String {
            let b = src
                .split_once(&format!("fn {name}("))
                .unwrap_or_else(|| panic!("{name} moved or was renamed; this test is now blind"))
                .1;
            b[..b.find("\nfn ").unwrap_or(b.len())]
                .lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .flat_map(|l| l.chars().filter(|c| !c.is_whitespace()))
                .collect()
        };
        let ask = "crate::provision::provider_answers(home,&c.name,&c.provider)";
        let probe = body("probe_cli");
        let (claude, rest) = probe
            .split_once("without_a_token(rungs,interactive)")
            .expect("probe_cli no longer hands an untokened claude on");
        assert!(claude.contains(ask), "a given token is not asked with");
        // The branch itself, not just the words naming claude: the model
        // check above it names claude too, and matched a disabled branch --
        // the mutation sweep's `if false && claude` survived the first
        // version of this. A match on the CLI since #586.
        assert!(
            claude.contains("ifletCli::Claude=cli{returnifmatches!(")
                && rest.contains("login_proof(&bin)"),
            "claude reaches the host-login proof again"
        );
        assert!(
            body("run").contains("service_path(home,std::env::var_os(\"PATH\").as_deref())?;"),
            "setup no longer leaves the service a PATH"
        );
        let terminal = body("token_at_the_terminal");
        assert!(
            terminal.contains(&format!("set_token(c,rel);{ask}")),
            "the terminal path does not ask with the token it just stored"
        );
    }

    /// **Setup leaves the service a PATH** (#304): from the example when
    /// there is no file, once, mode 0600, and never over one already there.
    #[test]
    fn setup_leaves_the_service_its_path_once_and_keeps_the_operators() {
        use std::os::unix::fs::PermissionsExt;
        let home = a_home("envpath");
        let path = std::ffi::OsStr::new("/home/x/.local/bin:/usr/bin:/bin");
        service_path(&home, Some(path)).unwrap();
        service_path(&home, Some(path)).unwrap();
        let file = home.join("vilago.env");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("RUST_LOG=error"),
            "it did not start from the example: {text}"
        );
        assert_eq!(
            text.lines()
                .filter(|l| l.starts_with("PATH="))
                .collect::<Vec<_>>(),
            vec!["PATH=\"/home/x/.local/bin:/usr/bin:/bin\""]
        );
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );

        std::fs::write(&file, "RUST_LOG=error\nPATH=/mine\n").unwrap();
        service_path(&home, Some(path)).unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "RUST_LOG=error\nPATH=/mine\n",
            "it wrote over the operator's PATH"
        );
    }

    /// Only absolute directories reach the service's PATH: a relative one
    /// would mean wherever the service runs, not where setup did.
    #[test]
    fn the_service_path_keeps_absolute_directories_only() {
        let home = a_home("envabs");
        service_path(
            &home,
            Some(std::ffi::OsStr::new(
                ".:bin::/usr/local/bin:relative/x:/usr/bin",
            )),
        )
        .unwrap();
        let text = std::fs::read_to_string(home.join("vilago.env")).unwrap();
        assert!(text.contains("PATH=\"/usr/local/bin:/usr/bin\""), "{text}");
        let none = a_home("envnone");
        service_path(&none, Some(std::ffi::OsStr::new(".:bin"))).unwrap();
        assert!(
            !none.join("vilago.env").exists(),
            "it wrote a PATH with nothing in it"
        );
    }

    /// `--oauth-token-file` names claude, is made absolute, and does not go
    /// with another provider.
    #[test]
    fn a_token_file_names_claude_and_nothing_else() {
        let o = opts(&["--oauth-token-file", "relative/token"]);
        assert_eq!(o.provider, Some(Kind::Claude));
        assert!(o.oauth_token_file.as_deref().is_some_and(Path::is_absolute));
        let e = Options::parse(&[
            "--provider".to_string(),
            "openrouter".to_string(),
            "--oauth-token-file".to_string(),
            "t".to_string(),
        ])
        .unwrap_err();
        assert!(format!("{e:#}").contains("does not go with"), "{e:#}");
    }

    /// The question a person gets when detection finds nothing and there is a
    /// terminal: a numbered kind, then a key when that kind needs one.
    #[test]
    fn nothing_authenticated_asks_and_takes_a_key() {
        let o = Options::default();
        let probe = |c: &Candidate| -> Result<Probed> {
            if c.kind == Kind::Openrouter
                && c.key.as_ref().map(vilago_core::Secret::expose) == Some("sk-asked")
            {
                Ok(String::from("openrouter said yes").into())
            } else {
                bail!("nope")
            }
        };
        let mut input = std::io::Cursor::new(b"1\nsk-asked\n".to_vec());
        let (c, note) = ask_provider_from(&o, None, &probe, &mut input).unwrap();
        assert_eq!(c.kind, Kind::Openrouter);
        assert_eq!(
            c.key.as_ref().map(vilago_core::Secret::expose),
            Some("sk-asked")
        );
        assert_eq!(note.note, "openrouter said yes");
    }

    /// **`--force` adds the provider; it does not throw the file away.**
    #[test]
    fn force_merges_and_leaves_the_other_sections_alone() {
        let home = tmp();
        // Root keys BEFORE the first table: `toolchains` after `[providers.old]`
        // would belong to that table and the parse would refuse it.
        std::fs::write(
            Config::path(&home),
            "toolchains = [\"/usr\"]\n\n[agents]\nj1 = \"old\"\n\n\
             [providers.old]\nkind = \"codex\"\n",
        )
        .unwrap();
        let o = opts(&["--provider", "openrouter", "--key", "sk-or-test", "--force"]);
        let c = candidate_for(Kind::Openrouter, &o, None).unwrap();
        write(&home, &c, true, None).unwrap();
        let text = std::fs::read_to_string(Config::path(&home)).unwrap();
        let parsed: Config = toml::from_str(&text).unwrap();
        parsed.validate().unwrap();
        assert_eq!(parsed.pinned(&InstanceKey::new("yuki", "j1")), Some("old"));
        assert_eq!(parsed.toolchains.len(), 1, "toolchains survived");
        assert!(
            parsed.provider("old").is_some(),
            "the other provider survived"
        );
        assert!(
            parsed.provider("openrouter").is_some(),
            "and the new one is in"
        );
    }

    #[test]
    fn a_name_that_is_a_path_is_refused() {
        for bad in ["../x", "a/b", "a b", "a\"b", ""] {
            let e = Options::parse(&[
                "--provider".into(),
                "ollama".into(),
                "--name".into(),
                bad.into(),
            ]);
            assert!(e.is_err(), "{bad:?} should be refused");
        }
        assert!(Options::parse(&["--name".into(), "my-provider_1".into()]).is_ok());
    }

    /// **The mode is reasserted on rotation.** A secret written when the file
    /// already existed with a looser mode used to keep it.
    #[test]
    fn the_secret_mode_is_reasserted_on_rotation() {
        let home = tmp();
        let dir = home.join("secrets");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("openrouter");
        std::fs::write(&path, "old").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let o = opts(&["--provider", "openrouter", "--key", "sk-new"]);
        let c = candidate_for(Kind::Openrouter, &o, None).unwrap();
        write(&home, &c, false, None).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), "sk-new");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "mode {mode:o}");
        }
        // And no temporary file is left behind. The `.lock` sidecar is
        // expected: the write takes an exclusive lock on it, which is what makes
        // sweeping a killed writer's temp safe (#270). It is empty, so the
        // leak scan that reads every file in `secrets/` for a key skips it.
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            vec![".openrouter.vilago-lock".to_string(), "openrouter".into()],
            "{left:?}"
        );
        assert_eq!(
            std::fs::metadata(dir.join(".openrouter.vilago-lock"))
                .unwrap()
                .len(),
            0
        );
    }

    /// The existence check uses the full list, so a model with no `reasoning`
    /// block is not refused.
    #[test]
    fn the_model_check_uses_the_full_list() {
        let ids = vec!["plain/model".to_string(), "other/one".to_string()];
        check_model(&ids, "plain/model", "http://h/v1").unwrap();
        let e = check_model(&ids, "plain/mode", "http://h/v1").unwrap_err();
        let m = format!("{e:#}");
        assert!(m.contains("plain/mode"), "{m}");
        assert!(m.contains("plain/model"), "the near match is offered: {m}");
    }
}
