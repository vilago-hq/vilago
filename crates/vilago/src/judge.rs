//! **The supersession judge, and the command that measures it** (#1296; step
//! 2 of `docs/designs/2026-10-29-supersession.md`).
//!
//! The judge answers one question -- does the message that arrived replace
//! the work in progress? -- with YES or NO, asked in `vilago_core::supersede`'s
//! words. It runs on what the install already has, and never with tools:
//! - **routed:** one completion on one of `[providers]`' OpenAI-compatible
//!   providers, with no tools offered, bounded by `timeout_secs`;
//! - **Claude Code:** `claude -p` with no built-in tools and no MCP servers,
//!   isolated as `provision::claude_answers` is -- an empty environment, and
//!   `HOME` and `CLAUDE_CONFIG_DIR` a scratch folder of its own, made per call
//!   and holding only the provider's login -- with the system prompt in a file
//!   and the texts on stdin, held in `SPAWNED`, and its whole group killed at
//!   the timeout. It reads no `CLAUDE.md` and keeps no transcript, and a
//!   folder an interrupted run left is removed by the next;
//! - **not Codex**, which makes no one-shot answer here.
//!
//! **On by default** (step 8, `docs/designs/2026-10-30-supersession-step8.md`;
//! Yuki, 2026-10-30, questions 9 and 10, both (a)): with no `[supersede]`, or
//! one that names no provider, the judge is the founder's first connection
//! with a default that resolves ([`pick`]): `claude -p` with Haiku 5.5 on
//! Claude, `gpt-6.1-sol` on OpenRouter, and none on anything else. Off with
//! `[supersede] off = true`, or when nothing resolves; and, for a Claude
//! Code judge, also when its CLI refuses the judge's flags when it is run
//! with them, at boot or when [`judge_now`] first sees it on (`probe_once`).
//! Its callers are `vilago supersede-check` and, from step 3, the watcher
//! (`crate::watcher`), which reads it through [`judge_now`].
//!
//! **No error carries anybody's words.** The texts it judges are people's,
//! and an answer can quote them, so an error says what failed, a status and a
//! length, and nothing it read.
//!
//! **A second question** (#1987, the observer, step 2): [`Judge::ask_text`]
//! takes a system prompt and a message of its own and returns the text, with a
//! timeout of its own. It is the same runner, isolated the same way, with no
//! tools -- a group's messages are hostile text. [`for_agent`] says which
//! connection reads a group for an agent: its own, on its own model, and for a
//! Codex agent (which makes no one-shot answer, and whose tools can't be
//! turned off) the install's pick above; and none at all when neither
//! resolves.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context as _, Result};

use crate::config;

/// **Why the judge didn't answer**, as a status, a kind and a length, never
/// text: what it judged is people's words, and its answer can quote them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JudgeError {
    /// What failed, in the harness's own words.
    pub(crate) what: &'static str,
    /// A status, when there is one: an exit status, or an HTTP one.
    pub(crate) status: Option<String>,
    /// How long the answer it got back was, in characters, when it got one.
    pub(crate) chars: Option<usize>,
    /// How much a failed CLI printed, in bytes: its output, unread.
    pub(crate) bytes: Option<usize>,
}

impl std::fmt::Display for JudgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the judge {}", self.what)?;
        if let Some(s) = &self.status {
            write!(f, " ({s})")?;
        }
        if let Some(n) = self.chars {
            write!(f, " ({n} characters back)")?;
        }
        if let Some(n) = self.bytes {
            write!(f, " ({n} bytes printed)")?;
        }
        Ok(())
    }
}

impl std::error::Error for JudgeError {}

impl JudgeError {
    fn new(what: &'static str) -> Self {
        JudgeError {
            what,
            status: None,
            chars: None,
            bytes: None,
        }
    }
}

/// **A judge's verdict.** Only `Stop` stops anything: an error leaves the
/// turn alone, as a NO does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict {
    Stop,
    Keep,
    Failed(JudgeError),
}

impl Verdict {
    /// Whether this verdict stops the turn.
    pub(crate) fn stops(&self) -> bool {
        matches!(self, Verdict::Stop)
    }
}

/// **How a Claude Code judge logs in**, per call, in its scratch folder: as
/// every Claude run does ([`crate::credentials::ClaudeLogin`], #1688). Never
/// a copy holding a refresh token, which `seed_credentials` refuses.
pub(crate) type Login = crate::credentials::ClaudeLogin;

/// **A judge to ask**, resolved from `[supersede]`.
pub(crate) enum Judge {
    /// One of the install's OpenAI-compatible providers.
    Routed {
        runtime: Arc<dyn vilago_core::Runtime + Send + Sync>,
        timeout: Duration,
    },
    /// The Claude Code CLI, as `claude -p`.
    ClaudeCode {
        home: PathBuf,
        bin: PathBuf,
        model: String,
        login: Login,
        timeout: Duration,
    },
}

/// **Why there is no judge**, said once in the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Off(pub(crate) String);

impl std::fmt::Display for Off {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// **The judge's default on a Claude connection** (Yuki, 2026-10-30,
/// question 5): `claude -p` with Haiku 5.5.
pub(crate) const CLAUDE_DEFAULT: &str = "claude-haiku-5-5";

/// **The judge's default on an OpenRouter connection** (Yuki, 2026-10-30,
/// from j2's benchmark on step 7's set): `gpt-6.1-sol`.
pub(crate) const OPENROUTER_DEFAULT: &str = "openai/gpt-6.1-sol";

/// **The default judge model for a connection of `p`'s kind**, if it has
/// one: Claude's, and OpenRouter's, told by its `base_url`'s host. None for
/// Codex, which makes no one-shot answer; for Ollama Cloud, whose card's
/// model measured worst; and for any other OpenAI-compatible provider,
/// a person's own Ollama among them (step 8's table).
pub(crate) fn default_model(p: &config::Provider) -> Option<&'static str> {
    match p {
        config::Provider::ClaudeCode { .. } => Some(CLAUDE_DEFAULT),
        config::Provider::OpenaiCompatible { base_url, .. }
            if host_of(base_url) == "openrouter.ai" =>
        {
            Some(OPENROUTER_DEFAULT)
        }
        _ => None,
    }
}

/// The host a URL names, lowercased: no scheme, user, port or path.
fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = host.split(':').next().unwrap_or("");
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// **A connection a judge may run on**: a provider, and where its relative
/// paths resolve (`providers::Chosen::base`): the home for config.toml's and
/// what was added in Setup or chat, `h/<person>/` for a providers.toml's.
struct Connection {
    name: String,
    provider: config::Provider,
    base: PathBuf,
}

/// **A judge, and what it runs on**, for the line that says so.
pub(crate) struct Picked {
    pub(crate) judge: Judge,
    pub(crate) provider: String,
    pub(crate) model: String,
    /// Taken by default: `[supersede]` named no provider.
    pub(crate) by_default: bool,
    /// The connections with a default passed over before it, and why.
    pub(crate) passed_over: Vec<String>,
}

/// **The judge, or why there is none.** A value that parses but doesn't
/// resolve means off, never an error: the rest of the install runs as before.
pub(crate) fn judge_for(home: &Path, cfg: &config::Config) -> std::result::Result<Judge, Off> {
    pick(home, cfg).map(|p| p.judge)
}

/// **What judges, and on what** (step 8):
/// - **`[supersede] off = true`:** nothing (question 9 (a));
/// - **`[supersede]` naming a provider**, one of config.toml's: that one, on
///   its `model`, or its kind's default when it names none;
/// - **otherwise, by default:** the first of the founder's connections, in
///   [`the_founders`] order, whose kind has a default and which resolves.
///   One that doesn't resolve is passed over, and the line says why. The
///   founder's, for every turn on the install (question 10 (a)).
pub(crate) fn pick(home: &Path, cfg: &config::Config) -> std::result::Result<Picked, Off> {
    let s = cfg.supersede.clone().unwrap_or_default();
    if s.off {
        return Err(Off("[supersede] off = true".into()));
    }
    if s.timeout_secs == 0 {
        return Err(Off("[supersede] timeout_secs is 0".into()));
    }
    let timeout = Duration::from_secs(s.timeout_secs);
    if let Some(name) = &s.provider {
        let Some(provider) = cfg.providers.get(name) else {
            return Err(Off(format!(
                "[supersede] names provider {name:?}, which isn't in [providers]"
            )));
        };
        if let Some((cli, _)) = crate::cli_kind::Cli::of(provider) {
            if !cli.answers_once() {
                return Err(Off(format!(
                    "[supersede] names {name:?}, a {} provider, which makes no one-shot answer",
                    cli.title()
                )));
            }
        }
        let model = match (&s.model, default_model(provider)) {
            (Some(m), _) => m.clone(),
            (None, Some(m)) => m.to_string(),
            (None, None) => {
                return Err(Off(format!(
                    "[supersede] names {name:?} and no model, and its kind has no default judge"
                )))
            }
        };
        let c = Connection {
            name: name.clone(),
            provider: provider.clone(),
            base: home.to_path_buf(),
        };
        let judge = judge_on(home, &c, &model, timeout)?;
        return Ok(Picked {
            judge,
            provider: name.clone(),
            model,
            by_default: false,
            passed_over: Vec::new(),
        });
    }
    if s.model.is_some() {
        return Err(Off("[supersede] names a model but no provider".into()));
    }
    let (with, without) = the_founders(home, cfg);
    let mut passed_over = Vec::new();
    for (c, model) in &with {
        match judge_on(home, c, model, timeout) {
            Ok(judge) => {
                return Ok(Picked {
                    judge,
                    provider: c.name.clone(),
                    model: model.to_string(),
                    by_default: true,
                    passed_over,
                })
            }
            Err(Off(why)) => passed_over.push(why),
        }
    }
    if !passed_over.is_empty() {
        return Err(Off(format!(
            "none of the founder's connections resolves to a judge: {}",
            passed_over.join("; ")
        )));
    }
    let none = if without.is_empty() {
        "they have none".to_string()
    } else {
        format!("{} have none", without.join(", "))
    };
    Err(Off(format!(
        "no [supersede] provider, and no connection of the founder's has a default \
         judge (Claude or OpenRouter): {none}"
    )))
}

/// **Whether a judge could run for `cfg`**, cheaply: not off, and
/// `[supersede]` names a provider or one of the founder's connections has a
/// default. Not whether it resolves, which can take as long as `mise`
/// (deploy's second review of #1320, N3): what `watcher::may_judge` asks.
pub(crate) fn could_judge(home: &Path, cfg: &config::Config) -> bool {
    match &cfg.supersede {
        Some(s) if s.off => false,
        Some(s) if s.provider.is_some() => true,
        _ => !the_founders(home, cfg).0.is_empty(),
    }
}

/// **The founder's connections, in the order a default is taken from**
/// (step 8): Claude before OpenRouter, and within a kind, what they added in
/// Setup or chat, newest first, then their `providers.toml`, then
/// config.toml's -- the founder's install, and the founder's bill. Each with
/// its kind's default model; and, apart, the names of those with none. With
/// no founder yet, config.toml's alone. A providers.toml of the founder's
/// that won't read leaves config.toml's, as `Choices::for_person`'s callers
/// for other people do.
fn the_founders(
    home: &Path,
    cfg: &config::Config,
) -> (Vec<(Connection, &'static str)>, Vec<String>) {
    use crate::providers::Origin;
    let founder = crate::state::current(home)
        .ok()
        .and_then(|st| st.registry.operator().cloned());
    let choices = founder.and_then(|f| crate::providers::Choices::for_person(home, cfg, &f).ok());
    let mut all: Vec<(Origin, Option<u64>, Connection)> = match &choices {
        Some(c) => c
            .each()
            .map(|(name, origin, chosen)| {
                (
                    origin,
                    c.linked_at(name),
                    Connection {
                        name: name.to_string(),
                        provider: chosen.provider.clone(),
                        base: chosen.base.clone(),
                    },
                )
            })
            .collect(),
        None => cfg
            .providers
            .iter()
            .map(|(name, p)| {
                (
                    Origin::Install,
                    None,
                    Connection {
                        name: name.clone(),
                        provider: p.clone(),
                        base: home.to_path_buf(),
                    },
                )
            })
            .collect(),
    };
    let kind = |m: &str| if m == CLAUDE_DEFAULT { 0 } else { 1 };
    let from = |o: Origin| match o {
        Origin::Chat => 0,
        Origin::Person => 1,
        Origin::Install => 2,
        Origin::Founder => 3,
    };
    all.sort_by(|a, b| {
        let (ma, mb) = (default_model(&a.2.provider), default_model(&b.2.provider));
        (ma.map(kind), from(a.0), std::cmp::Reverse(a.1), &a.2.name).cmp(&(
            mb.map(kind),
            from(b.0),
            std::cmp::Reverse(b.1),
            &b.2.name,
        ))
    });
    let mut with = Vec::new();
    let mut without = Vec::new();
    for (_, _, c) in all {
        match default_model(&c.provider) {
            Some(m) => with.push((c, m)),
            None => without.push(c.name),
        }
    }
    (with, without)
}

/// **`c` as a judge on `model`**, or why it isn't one. Its key, token file
/// and login are read against its own base.
fn judge_on(
    home: &Path,
    c: &Connection,
    model: &str,
    timeout: Duration,
) -> std::result::Result<Judge, Off> {
    let name = &c.name;
    if let Some((cli, _)) = crate::cli_kind::Cli::of(&c.provider) {
        if !cli.answers_once() {
            return Err(Off(format!(
                "{name} is a {} provider, which makes no one-shot answer",
                cli.title()
            )));
        }
    }
    match &c.provider {
        // Not reached while Codex answers no one-shot (above): a judge on it
        // would be written here.
        config::Provider::Codex { .. } => Err(Off(format!(
            "{name} is a Codex provider, which has no judge here"
        ))),
        config::Provider::OpenaiCompatible { base_url, .. } => {
            let key = c
                .provider
                .api_key(&c.base)
                .map_err(|e| Off(format!("{name} has no key to read: {e:#}")))?
                .map(vilago_core::Secret::from);
            let runtime =
                vilago_openai::ChatCompletions::new(name.clone(), base_url, key, model.to_string())
                    .map_err(|e| Off(format!("{name} can't be reached: {e:#}")))?;
            Ok(Judge::Routed {
                runtime: Arc::new(runtime),
                timeout,
            })
        }
        config::Provider::ClaudeCode { bin, .. } => {
            let bin = crate::turn_spawned::resolve_agent_bin(
                crate::turn_spawned::Cli::Claude,
                bin.clone(),
            )
            .map_err(|e| Off(format!("{name}'s Claude Code isn't there: {e:#}")))?;
            // **As every Claude run logs in** (#1688), checked now, since a
            // judge that can't log in is off rather than failing every call.
            use crate::credentials::{holds_a_credential, ClaudeLogin, NoLogin};
            let holds_none = |src: &Path| {
                Off(format!(
                    "{name}'s login can't be copied: {} holds none",
                    src.display()
                ))
            };
            let login = match ClaudeLogin::resolve(&c.provider, &c.base) {
                Ok(ClaudeLogin::Token(f)) => {
                    crate::credentials::read_oauth_token(&f)
                        .map_err(|e| Off(format!("{name}'s login can't be read: {e:#}")))?;
                    Login::Token(f)
                }
                Ok(ClaudeLogin::Copied(from)) => {
                    let src = crate::credentials::claude_source(from.as_deref());
                    if !holds_a_credential(&src) {
                        return Err(holds_none(&src));
                    }
                    Login::Copied(from)
                }
                Err(NoLogin::Missing(src)) => return Err(holds_none(&src)),
                Err(NoLogin::Rotates(src)) if !holds_a_credential(&src) => {
                    return Err(holds_none(&src))
                }
                // **Not a login that rotates** (#269): `seed_credentials`
                // refuses to copy one, so every call would fail. An ordinary
                // `~/.claude/.credentials.json` holds one.
                Err(NoLogin::Rotates(src)) => {
                    return Err(Off(format!(
                        "{name}'s login can't be copied: {} holds a refresh token, \
                         which isn't shared (#269); set oauth_token_file on the provider",
                        src.display()
                    )))
                }
                Err(NoLogin::NotClaude) => {
                    return Err(Off(format!("{name} isn't a Claude Code provider")))
                }
            };
            Ok(Judge::ClaudeCode {
                home: home.to_path_buf(),
                bin,
                model: model.to_string(),
                login,
                timeout,
            })
        }
    }
}

/// **Say whether supersession is on**, at boot: one line, naming the judge or
/// why there is none.
pub(crate) fn say_whether_on(home: &Path, cfg: &config::Config) {
    say_once(home, resolved(home, cfg).1);
}

/// **The judge `config.toml` names now**, or `None` when supersession is off
/// (#1296, step 3): what the watcher judges with, read each time it is used,
/// as a turn reads its provider. Whenever what it comes to changes, the line
/// is said again: nothing else notices an edit.
pub(crate) fn judge_now(home: &Path) -> Option<Judge> {
    let Ok(cfg) = crate::providers::load_config(home) else {
        say_once(
            home,
            "vilago: supersession: off (config.toml didn't load)".into(),
        );
        return None;
    };
    let (judge, line) = resolved(home, &cfg);
    say_once(home, line);
    // **Probed when first seen on, too** (deploy's review of #1317, N6): a
    // `[supersede]` added after boot is checked as boot's is.
    if let Some(j) = &judge {
        probe_once(home, j);
    }
    judge
}

/// What judges, and the line that says so: on, naming the provider and
/// model, and "by default" when `[supersede]` named none; off with why, also
/// when its Claude Code CLI refused the judge's flags when probed.
fn resolved(home: &Path, cfg: &config::Config) -> (Option<Judge>, String) {
    match pick(home, cfg) {
        Ok(p) => match refused_by_probe(home, &p.judge) {
            Some(why) => (None, format!("vilago: supersession: off ({why})")),
            None => {
                let line = format!("vilago: supersession: on ({})", on_what(&p));
                (Some(p.judge), line)
            }
        },
        Err(Off(why)) => (None, format!("vilago: supersession: off ({why})")),
    }
}

/// "claude-yuki, claude-haiku-5-5, by default", and what was passed over.
fn on_what(p: &Picked) -> String {
    let mut s = format!("{}, {}", p.provider, p.model);
    if p.by_default {
        s.push_str(", by default");
    }
    if !p.passed_over.is_empty() {
        s.push_str(&format!("; passed over: {}", p.passed_over.join("; ")));
    }
    s
}

/// **What the judge keeps per install** (#1661, step 5 in #1670), in the
/// install's registry where each was a static, each by the same key.
#[derive(Default)]
struct Judging {
    /// The last on/off line said for each home.
    said: std::sync::Mutex<std::collections::BTreeMap<PathBuf, String>>,
    /// **The Claude Code judges whose CLI refused the judge's flags when
    /// probed** (`probe_once`: at boot, or when first seen on),
    /// by (home, binary), with why.
    refused: std::sync::Mutex<std::collections::BTreeMap<(PathBuf, PathBuf), String>>,
    /// The Claude Code judges probed, or being probed, by (home, binary).
    probed: std::sync::Mutex<std::collections::BTreeSet<(PathBuf, PathBuf)>>,
    /// The claims this process holds, by home: each locked for its life.
    claims: std::sync::Mutex<std::collections::BTreeMap<PathBuf, std::fs::File>>,
    /// The homes whose next probe thread a test says can't start (#1700:
    /// a test-only static, the install's now, its key as before).
    #[cfg(test)]
    probe_cant_start: std::sync::Mutex<std::collections::BTreeSet<PathBuf>>,
}

fn judging(home: &Path) -> &'static Judging {
    vilago_core::install::Install::of(home).get::<Judging>()
}

/// `line`, said unless it is what was last said for `home`.
fn say_once(home: &Path, line: String) {
    let mut said = judging(home).said.lock().unwrap_or_else(|e| e.into_inner());
    if said.get(home) != Some(&line) {
        println!("{line}");
        said.insert(home.to_path_buf(), line);
    }
}

/// Why `judge`'s CLI is off, if it refused the judge's flags when probed.
fn refused_by_probe(home: &Path, judge: &Judge) -> Option<String> {
    let Judge::ClaudeCode { bin, .. } = judge else {
        return None;
    };
    judging(home)
        .refused
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(home.to_path_buf(), bin.clone()))
        .cloned()
}

/// **At boot, a Claude Code judge's CLI is run with the judge's flags**
/// (deploy's review of #1314, H2): the nightly tool update's own check of
/// them, with no login, on a thread of its own so boot doesn't wait. A CLI
/// that refuses them -- one installed before that check, or kept where no
/// judge was on -- turns supersession off, said once, rather than failing
/// every verdict. See [`probe_once`].
pub(crate) fn probe_at_boot(home: &Path, cfg: &config::Config) {
    if let Ok(j) = judge_for(home, cfg) {
        probe_once(home, &j);
    }
}

/// **`judge`'s CLI run with the judge's flags, once per home and binary**,
/// on a thread: at boot, or when [`judge_now`] first sees it on. **Only a
/// refusal turns it off** (deploy's review of #1317, N6): a check that
/// couldn't be made -- a claim, a folder, a spawn, a cold start past its
/// deadline -- is said as that, leaves it on, and is tried again next time.
fn probe_once(home: &Path, judge: &Judge) {
    let Judge::ClaudeCode { bin, timeout, .. } = judge else {
        return;
    };
    let at = (home.to_path_buf(), bin.clone());
    let state = judging(home);
    if !state
        .probed
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(at.clone())
    {
        return;
    }
    let timeout = *timeout;
    let mine = at.clone();
    // A test's probe thread that can't start, for its home only.
    #[cfg(test)]
    let cant = judging(home)
        .probe_cant_start
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(home);
    #[cfg(not(test))]
    let cant = false;
    let probed = if cant {
        Err(std::io::Error::other(
            "a test's probe thread that can't start",
        ))
    } else {
        std::thread::Builder::new()
            .name("supersession probe".into())
            .spawn(move || {
                let (home, bin) = &at;
                match probe(home, bin, timeout) {
                    Ok(()) => {}
                    Err(e)
                        if e.downcast_ref::<crate::toolupdate::JudgeFlagsRefused>()
                            .is_some() =>
                    {
                        let why = format!("its claude refused the judge's flags: {e:#}");
                        state
                            .refused
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(at.clone(), why.clone());
                        say_once(home, format!("vilago: supersession: off ({why})"));
                    }
                    Err(e) => {
                        eprintln!(
                        "vilago: supersession: its claude couldn't be checked with the judge's \
                         flags, so it is left on and checked again later: {e:#}"
                    );
                        state
                            .probed
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&at);
                    }
                }
            })
    };
    if let Err(e) = probed {
        eprintln!("vilago: supersession: the probe could not start: {e}");
        // **Tried again next time** (deploy's approval of #1317, 1): left in
        // `PROBED`, it never would be.
        state
            .probed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&mine);
    }
}

/// `bin` run with the judge's flags, in a judge's own folder of `home`.
fn probe(home: &Path, bin: &Path, within: Duration) -> Result<()> {
    claim(home).context("claiming a folder")?;
    let n = SCRATCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let scratch = new_folder(home.join(format!("judging-{}-{n}", nonce())))
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    crate::toolupdate::claude_takes_the_judges_flags(bin, &scratch.0, within)
}

impl Judge {
    /// **Ask the judge a question of the caller's own** (#1987): `system` and
    /// `message` as given, the reply's text back, bounded by `timeout`. No tools,
    /// on either runner. A failure says what failed and nothing it read.
    pub(crate) fn ask_text(
        &self,
        system: &str,
        message: &str,
        timeout: Duration,
    ) -> std::result::Result<String, JudgeError> {
        match self {
            Judge::Routed { runtime, .. } => ask_routed_with(
                runtime.clone(),
                system.to_string(),
                message.to_string(),
                timeout,
            ),
            Judge::ClaudeCode {
                home,
                bin,
                model,
                login,
                ..
            } => ask_claude_with(home, bin, model, login, system, message, timeout),
        }
    }

    /// **Ask the judge** whether `incoming` replaces `in_progress`. Blocking:
    /// a spawned CLI or an HTTP call, bounded by the judge's timeout.
    pub(crate) fn ask(&self, in_progress: &str, incoming: &str) -> Verdict {
        let answer = match self {
            Judge::Routed { runtime, timeout } => {
                ask_routed(runtime.clone(), in_progress, incoming, *timeout)
            }
            Judge::ClaudeCode {
                home,
                bin,
                model,
                login,
                timeout,
            } => ask_claude(home, bin, model, login, in_progress, incoming, *timeout),
        };
        match answer {
            Err(e) => Verdict::Failed(e),
            Ok(text) => match vilago_core::supersede::parse(&text) {
                Ok(true) => Verdict::Stop,
                Ok(false) => Verdict::Keep,
                Err(not) => Verdict::Failed(JudgeError {
                    chars: Some(not.chars),
                    ..JudgeError::new("answered other than YES or NO")
                }),
            },
        }
    }
}

/// **One completion, no tools, bounded.** The call runs on a thread of its
/// own: an HTTP read can't be stopped, so past the timeout it is left to end
/// and its answer is thrown away. A thread that ends without an answer, by
/// panicking, is said as that, not as a timeout.
fn ask_routed(
    runtime: Arc<dyn vilago_core::Runtime + Send + Sync>,
    in_progress: &str,
    incoming: &str,
    timeout: Duration,
) -> std::result::Result<String, JudgeError> {
    ask_routed_with(
        runtime,
        vilago_core::supersede::SYSTEM.to_string(),
        vilago_core::supersede::prompt(in_progress, incoming),
        timeout,
    )
}

/// **One completion on a question of the caller's own**: see [`ask_routed`].
fn ask_routed_with(
    runtime: Arc<dyn vilago_core::Runtime + Send + Sync>,
    system: String,
    prompt: String,
    timeout: Duration,
) -> std::result::Result<String, JudgeError> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let got = runtime.ask(vilago_core::Ask {
            system: &system,
            message: &prompt,
            history: &[],
            conversation: &[],
            handle: None,
            tools: &vilago_core::NoTools,
            images: &[],
            tool_budget: 0,
            work_turn: false,
        });
        let _ = tx.send(got.map(|a| a.text).map_err(|e| routed_failure(&e)));
    });
    match rx.recv_timeout(timeout) {
        Ok(got) => got,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(JudgeError::new("timed out")),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            Err(JudgeError::new("'s provider call ended without an answer"))
        }
    }
}

/// **A routed failure, without its body**: a refusal carries up to 600
/// characters of what the provider sent back (`vilago_openai::refusal_text`),
/// which can be the prompt echoed. Only the HTTP status after "returned " is
/// kept, and only if it is a number.
fn routed_failure(e: &anyhow::Error) -> JudgeError {
    let text = format!("{e:#}");
    let status = text
        .split_once(" returned ")
        .map(|(_, rest)| {
            rest.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
        })
        .filter(|s| !s.is_empty());
    JudgeError {
        status,
        ..JudgeError::new("'s provider failed")
    }
}

static SCRATCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// **A scratch folder for one `claude -p`**, holding its login and its system
/// prompt, and removed when this drops, however the call ends. Only a folder
/// the call made itself is one: see [`new_folder`].
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
        vilago_core::atomic::remove_outside_locks(&self.0);
    }
}

/// **`dir`, made new for one call, as its [`Scratch`]** (deploy's review of
/// #1314, H1): a name already taken is an error, never a folder shared --
/// and never removed by this call, whose `Scratch` exists only once the
/// folder it names is its own.
fn new_folder(dir: PathBuf) -> std::result::Result<Scratch, JudgeError> {
    use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
    let failed = |_| JudgeError::new("couldn't set up its login");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(failed)?;
    let scratch = Scratch(dir);
    // 0700 whatever the umask took off.
    std::fs::set_permissions(&scratch.0, std::fs::Permissions::from_mode(0o700)).map_err(failed)?;
    Ok(scratch)
}

/// **This process's name for its judges' folders**: random, not its pid
/// (deploy's review of #1314, H1). In the container every `vilago` is pid 1
/// in a namespace of its own -- the serve, and each `docker compose run`
/// beside it -- all on one volume, so a pid there names nobody. Folders are
/// `judging-<nonce>-<n>`.
fn nonce() -> &'static str {
    static N: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    N.get_or_init(|| {
        format!(
            "{}{}",
            crate::claude_code::short_nonce(),
            crate::claude_code::short_nonce()
        )
    })
}

/// Where the process whose nonce is `n` keeps its claim on `home`.
fn claim_path(home: &Path, n: &str) -> PathBuf {
    home.join(format!(".judging-{n}.lock"))
}

/// **This process's claim on `home`**, taken before its first folder there
/// and held for its life (deploy's review of #1314, H1): `LOCK_EX` on
/// [`claim_path`]. A sweep removes a nonce's folders only when it can take
/// that lock, which no live process lets go of -- in any pid namespace, on
/// one kernel.
fn claim(home: &Path) -> std::io::Result<()> {
    let mut held = judging(home)
        .claims
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !held.contains_key(home) {
        let f = take_claim(&claim_path(home, nonce()), &|| ())?;
        held.insert(home.to_path_buf(), f);
    }
    Ok(())
}

/// **`path`, created and locked, and still the file at that name** --
/// `after_open` runs between the open and the lock, which a test uses. A sweep
/// may take the lock in that moment, find no folder, and unlink the file; a
/// lock on an unlinked file claims nothing, so the claim is taken again.
/// `LOCK_NB`, tried a few times: a sweep holds a lock it took only while it
/// unlinks the file, and one held longer means another process has this
/// nonce, which is refused rather than waited on.
fn take_claim(path: &Path, after_open: &dyn Fn()) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    use std::os::unix::io::AsRawFd as _;
    for _ in 0..8 {
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?;
        after_open();
        // SAFETY: flock(2) on a descriptor this function owns.
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        if same_file(&f, path) {
            return Ok(f);
        }
    }
    Err(std::io::Error::other(
        "the claim is held, or kept being removed",
    ))
}

/// Whether `path` names the file `f` is open on, not following a link.
fn same_file(f: &std::fs::File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    match (f.metadata(), std::fs::symlink_metadata(path)) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    }
}

/// **The nonce of the process that made `name`**: a folder
/// `judging-<nonce>-<n>`, its locks `.judging-<nonce>-<n>-*`, or the
/// process's claim `.judging-<nonce>.lock`. A folder by step 2's pid is
/// one too: its "nonce" is a pid, with no claim.
fn owner_of(name: &str) -> Option<&str> {
    let word = |w: &str| !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric());
    if let Some(n) = name
        .strip_prefix(".judging-")
        .and_then(|r| r.strip_suffix(".lock"))
    {
        return word(n).then_some(n);
    }
    let lock = name.starts_with('.');
    let (n, rest) = name
        .strip_prefix('.')
        .unwrap_or(name)
        .strip_prefix("judging-")?
        .split_once('-')?;
    let k = if lock { rest.split_once('-')?.0 } else { rest };
    (word(n) && !k.is_empty() && k.chars().all(|c| c.is_ascii_digit())).then_some(n)
}

/// **Whether the process whose nonce is `n` is gone**, and if so the claim
/// to hold while what it left is removed: `None` while it lives, or when
/// that can't be told.
fn gone(home: &Path, n: &str) -> Option<Option<std::fs::File>> {
    gone_after(home, n, &|| ())
}

/// [`gone`], with `after_open` run between the open and the lock, which a
/// test uses.
fn gone_after(home: &Path, n: &str, after_open: &dyn Fn()) -> Option<Option<std::fs::File>> {
    use std::os::unix::fs::OpenOptionsExt as _;
    use std::os::unix::io::AsRawFd as _;
    let path = claim_path(home, n);
    let f = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)
    {
        Ok(f) => f,
        // **No claim, nobody**: a process claims before its first folder,
        // so this is step 2's folder by pid, or what a sweep cut short left.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(None),
        Err(_) => return None,
    };
    after_open();
    // SAFETY: flock(2) on a descriptor this function owns.
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return None;
    }
    // A live process's claim taken again since the open (see `take_claim`).
    same_file(&f, &path).then_some(Some(f))
}

/// **Remove what judges' calls left in `home` when their process died**:
/// `Scratch` is removed on drop, and an interrupted `vilago` never drops, so
/// its folder, with a copied login in it, would stay. Run when
/// `supersede-check` starts and at boot. **A process is gone when its claim
/// can be locked** (deploy's review of #1314, H1), whatever pid namespace it
/// ran in; a live one's folders are kept, this process's own included.
pub(crate) fn remove_what_gone_runs_left(home: &Path) {
    let Ok(entries) = std::fs::read_dir(home) else {
        return;
    };
    let mut left: std::collections::BTreeMap<String, Vec<std::fs::DirEntry>> = Default::default();
    for e in entries.flatten() {
        if let Some(n) = e
            .file_name()
            .to_str()
            .and_then(owner_of)
            .map(str::to_string)
        {
            left.entry(n).or_default().push(e);
        }
    }
    for (n, entries) in left {
        if let Some(held) = gone(home, &n) {
            remove_gone(home, &n, &entries, held);
        }
    }
}

/// **What the gone owner `n` left, removed**: its folders and their locks,
/// then its claim -- but the claim only when `held` is its lock (deploy's
/// review of #1314, H1-a). With no claim to hold, the name is left alone: a
/// process may have taken it since [`gone`] looked, and only the holder of a
/// claim's lock unlinks it, so a live claim is never unlinked.
fn remove_gone(home: &Path, n: &str, entries: &[std::fs::DirEntry], held: Option<std::fs::File>) {
    let claim = claim_path(home, n);
    for e in entries.iter().filter(|e| e.path() != claim) {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::remove_dir_all(e.path());
        } else {
            let _ = std::fs::remove_file(e.path());
        }
    }
    if held.is_some() {
        let _ = std::fs::remove_file(&claim);
    }
}

/// **The folders a judge's call made in `home`**, which are all removed by
/// the time it returns.
#[cfg(test)]
pub(crate) fn scratch_left(home: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(home)
        .map(|d| {
            d.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("judging-"))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// **One `claude -p`**, isolated, with no tools, its prompt on stdin.
fn ask_claude(
    home: &Path,
    bin: &Path,
    model: &str,
    login: &Login,
    in_progress: &str,
    incoming: &str,
    timeout: Duration,
) -> std::result::Result<String, JudgeError> {
    ask_claude_with(
        home,
        bin,
        model,
        login,
        vilago_core::supersede::SYSTEM,
        &vilago_core::supersede::prompt(in_progress, incoming),
        timeout,
    )
}

/// **One `claude -p` on a question of the caller's own**: see [`ask_claude`].
fn ask_claude_with(
    home: &Path,
    bin: &Path,
    model: &str,
    login: &Login,
    system: &str,
    prompt: &str,
    timeout: Duration,
) -> std::result::Result<String, JudgeError> {
    claim(home).map_err(|_| JudgeError::new("couldn't claim its folder"))?;
    let n = SCRATCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let scratch = new_folder(home.join(format!("judging-{}-{n}", nonce())))?;
    let ran = run_judge_cli(&scratch.0, bin, model, login, system, prompt, timeout);
    drop(scratch);
    ran
}

/// The run itself, in `dir`: see [`ask_claude`].
fn run_judge_cli(
    dir: &Path,
    bin: &Path,
    model: &str,
    login: &Login,
    system: &str,
    prompt: &str,
    timeout: Duration,
) -> std::result::Result<String, JudgeError> {
    let set_up = || -> Result<(Option<vilago_core::Secret>, PathBuf)> {
        let token = match login {
            Login::Token(f) => Some(crate::credentials::read_oauth_token(f)?),
            Login::Copied(from) => {
                crate::credentials::seed_credentials(dir, from.as_deref())?;
                None
            }
        };
        // **The system prompt goes in a file, and the texts on stdin**, never
        // on the argv: `/proc/<pid>/cmdline` is readable by any agent that can
        // run a command (#115).
        let sys = dir.join("judge-system.txt");
        std::fs::write(&sys, system)?;
        Ok((token, sys))
    };
    let (token, sys) = set_up().map_err(|_| JudgeError::new("couldn't set up its login"))?;
    let mut cmd = judge_cli(bin, dir, &sys, model);
    if let Some(t) = &token {
        crate::credentials::hand_token_on_fd(&mut cmd, t);
    }
    let out = vilago_core::child::run_keeping_held(
        cmd,
        Some(prompt.as_bytes()),
        Some(timeout),
        vilago_core::child::Keep {
            head: 64 * 1024,
            tail: 0,
            copy: None,
            marker: None,
        },
        |pid| crate::claude_code::SPAWNED.hold(pid as i32),
        None,
    )
    .map_err(|_| JudgeError::new("couldn't start its CLI"))?;
    if out.timed_out {
        return Err(JudgeError::new("timed out, and its CLI's group was killed"));
    }
    if !out.status.success() {
        return Err(JudgeError {
            status: Some(out.status.to_string()),
            bytes: Some(out.stdout_len),
            ..JudgeError::new("'s CLI failed")
        });
    }
    answer_in(&out.stdout, out.stdout_len)
}

/// **The judge's `claude -p`, run in `dir`** with the system prompt in `sys`:
/// as every call runs it, and as the nightly tool update runs a new claude
/// before anything uses it (deploy's review of #1312, N6), so a claude that
/// no longer takes one of these flags is refused there and never installed,
/// rather than failing every verdict.
pub(crate) fn judge_cli(bin: &Path, dir: &Path, sys: &Path, model: &str) -> std::process::Command {
    let mut cmd = crate::provision::claude_print(bin);
    // **Nothing of the texts stays, and no CLAUDE.md is read.** MEASURED
    // 2026-10-29, Claude Code 2.1.292, on home, with these flags and an empty
    // scratch HOME:
    // - without `--no-session-persistence`, the prompt was written to a
    //   session transcript under `projects/`; with it, no file held it;
    // - `/context` listed a `CLAUDE.md` in the config folder (User) and one in
    //   a parent of the working directory (Project). With an empty
    //   `--setting-sources`, as turns run (#405), it listed neither, and with
    //   `CLAUDE_CODE_DISABLE_CLAUDE_MDS=1` neither too: both, so a change to
    //   either still leaves the other.
    cmd.env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", dir)
        .env("CLAUDE_CONFIG_DIR", dir)
        .env("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1")
        .current_dir(dir)
        .arg("--system-prompt-file")
        .arg(sys)
        .args([
            "--strict-mcp-config",
            "--no-session-persistence",
            "--setting-sources",
            "",
            "--output-format",
            "json",
        ]);
    // **No model named is the CLI's own** (#1987): the observer reads a group
    // on its agent's own model, and an agent whose provider names none runs on
    // whatever the CLI chooses.
    if !model.is_empty() {
        cmd.args(["--model", model]);
    }
    cmd
}

/// What [`answer_in`] says of an envelope whose `is_error` isn't false: the
/// CLI read its flags and answered, with an error.
pub(crate) const ANSWERED_WITH_AN_ERROR: &str = "'s CLI answered with an error";

/// **The judge's answer, from what its CLI printed** (`stdout`, `len` bytes
/// in all): the last line that is its envelope, as `--output-format json`
/// prints it -- an object whose `type` is `result`, with a boolean
/// `is_error` (deploy's review of #1314, b) -- and its `result` when
/// `is_error` is false. Anything else is no answer.
pub(crate) fn answer_in(stdout: &[u8], len: usize) -> std::result::Result<String, JudgeError> {
    let text = String::from_utf8_lossy(stdout);
    let envelope = text.lines().rev().find_map(|l| {
        serde_json::from_str::<serde_json::Value>(l.trim())
            .ok()
            .filter(|v| v.get("type").and_then(serde_json::Value::as_str) == Some("result"))
    });
    let no_answer = || JudgeError {
        bytes: Some(len),
        ..JudgeError::new("'s CLI printed no answer")
    };
    let Some(v) = envelope else {
        return Err(no_answer());
    };
    match v.get("is_error").and_then(serde_json::Value::as_bool) {
        Some(false) => {}
        Some(true) => {
            return Err(JudgeError {
                status: v
                    .get("api_error_status")
                    .and_then(serde_json::Value::as_u64)
                    .map(|s| s.to_string()),
                ..JudgeError::new(ANSWERED_WITH_AN_ERROR)
            })
        }
        None => return Err(no_answer()),
    }
    match v.get("result").and_then(serde_json::Value::as_str) {
        Some(r) => Ok(r.to_string()),
        None => Err(JudgeError::new("'s CLI answered with no result")),
    }
}

/// **What reads a group for an agent** (#1987, design "Judging"): the judge, and
/// where it runs, for the card that asks the person and the records.
pub(crate) struct Reader {
    pub(crate) judge: Judge,
    /// The connection it runs on, by name.
    pub(crate) connection: String,
    /// The model, as the person reads it: its own, or "its own default".
    pub(crate) model: String,
    /// **The install's pick, not the agent's own**: a Codex agent's group is
    /// read this way, and its words go to that connection.
    pub(crate) by_the_install: bool,
}

impl Reader {
    /// **The sentence the card says about who reads** (a Codex agent's group),
    /// or `None` when the agent reads it itself: the group's words go to a
    /// connection the person might not expect.
    pub(crate) fn said(&self, agent: &str, group: &str) -> Option<String> {
        self.by_the_install.then(|| {
            format!(
                "{agent} runs on Codex, which can't read a group without tools, so {} on the \
                 install's connection {} reads {group} for it.",
                self.model, self.connection
            )
        })
    }
}

/// **One of config.toml's providers as a judge, on `model`** (or its own): what
/// `vilago observe-check --via` measures a routed model with.
pub(crate) fn on_provider(
    home: &Path,
    cfg: &config::Config,
    name: &str,
    model: Option<&str>,
) -> std::result::Result<Judge, Off> {
    let provider = cfg
        .providers
        .get(name)
        .ok_or_else(|| Off(format!("there is no provider {name:?} in config.toml")))?;
    let model = model
        .or_else(|| provider.model_name())
        .unwrap_or("")
        .to_string();
    let c = Connection {
        name: name.to_string(),
        provider: provider.clone(),
        base: home.to_path_buf(),
    };
    judge_on(home, &c, &model, Duration::from_secs(60))
}

/// **The sentence `start` is refused with when nothing can read a group**
/// (design, Judging).
pub(crate) const NO_READER: &str =
    "there is no observer on this install until a tool-less path exists: its model can't read a \
     group without tools here, and the install has no other connection that can";

/// **Which connection reads a group for `key`'s agent** (#1987):
/// 1. **a Claude Code or routed agent: its own connection and its own model,
///    always** (Yuki, decision 3);
/// 2. **a Codex agent: the install's judge pick** ([`pick`]), as supersession
///    does, because Codex makes no one-shot answer and its tools can't be
///    turned off, so **never Codex**;
/// 3. **neither resolves: `Err`**, and the start is refused with [`NO_READER`].
///
/// The timeout is the caller's, per call ([`Judge::ask_text`]).
pub(crate) fn for_agent(
    home: &Path,
    cfg: &config::Config,
    st: &crate::state::State,
    key: &vilago_core::InstanceKey,
) -> std::result::Result<Reader, Off> {
    let own = crate::providers::provider_for(home, cfg, st, key);
    if let Ok(chosen) = &own {
        if !matches!(chosen.provider, config::Provider::Codex { .. }) {
            let model = chosen.provider.model_name().unwrap_or("").to_string();
            let c = Connection {
                name: chosen.name.clone(),
                provider: chosen.provider.clone(),
                base: chosen.base.clone(),
            };
            let judge = judge_on(home, &c, &model, Duration::from_secs(60))?;
            return Ok(Reader {
                judge,
                connection: chosen.name.clone(),
                model: if model.is_empty() {
                    "its own default".to_string()
                } else {
                    model
                },
                by_the_install: false,
            });
        }
    }
    let p = pick(home, cfg).map_err(|Off(why)| Off(format!("{NO_READER} ({why})")))?;
    Ok(Reader {
        judge: p.judge,
        connection: p.provider,
        model: p.model,
        by_the_install: true,
    })
}

/// **One labelled case** for `vilago supersede-check`: the work in progress,
/// the message that arrived, and whether it should stop the turn. `id` is
/// what the counts name a case by; the texts are never printed.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Case {
    #[serde(default)]
    pub(crate) id: Option<String>,
    pub(crate) in_progress: String,
    pub(crate) incoming: String,
    pub(crate) stops: bool,
}

/// **What one run over the cases came to**: counts, and the cases it got
/// wrong, by id.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Tally {
    pub(crate) cases: usize,
    pub(crate) labelled_stops: usize,
    pub(crate) stopped_rightly: usize,
    pub(crate) false_stops: usize,
    pub(crate) failed: usize,
    pub(crate) wrong: Vec<String>,
}

impl Tally {
    /// One line, counts only.
    pub(crate) fn line(&self) -> String {
        let keeps = self.cases - self.labelled_stops;
        let pct = |n: usize, of: usize| {
            if of == 0 {
                "-".to_string()
            } else {
                format!("{:.0}%", 100.0 * n as f64 / of as f64)
            }
        };
        format!(
            "{} cases ({} should stop): stopped {} of {} (recall {}), false stops {} of {} \
             ({}), errors {}",
            self.cases,
            self.labelled_stops,
            self.stopped_rightly,
            self.labelled_stops,
            pct(self.stopped_rightly, self.labelled_stops),
            self.false_stops,
            keeps,
            pct(self.false_stops, keeps),
            self.failed
        )
    }
}

/// **Run `judge` over `cases` once**, and count. A case is named by its `id`,
/// or by its line, never by its text.
pub(crate) fn tally(cases: &[(usize, Case)], judge: impl Fn(&str, &str) -> Verdict) -> Tally {
    let mut t = Tally {
        cases: cases.len(),
        labelled_stops: cases.iter().filter(|(_, c)| c.stops).count(),
        ..Tally::default()
    };
    for (line, c) in cases {
        let name = || c.id.clone().unwrap_or_else(|| format!("line {line}"));
        let v = judge(&c.in_progress, &c.incoming);
        // **A stop is counted as the watcher will act on it** (step 3): by
        // `stops`, so an error is never a stop here either.
        match (v.stops(), &v, c.stops) {
            (true, _, true) => t.stopped_rightly += 1,
            (true, _, false) => {
                t.false_stops += 1;
                t.wrong.push(format!("{} (a false stop)", name()));
            }
            // **The error's kind, not just that there was one**: step 7 tells
            // a timeout from a login that failed. It holds no words.
            (false, Verdict::Failed(e), _) => {
                t.failed += 1;
                t.wrong.push(format!("{} ({e})", name()));
            }
            (false, _, true) => t.wrong.push(format!("{} (missed)", name())),
            (false, _, false) => {}
        }
    }
    t
}

/// **The cases in `text`**, one JSON object a line, each with its line.
/// Blank lines are skipped; a line that isn't a case is an error naming its
/// number, never its text.
pub(crate) fn cases_in(text: &str) -> Result<Vec<(usize, Case)>> {
    let mut out = Vec::new();
    for (n, l) in text.lines().enumerate() {
        if l.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Case>(l) {
            Ok(c) => out.push((n + 1, c)),
            Err(_) => bail!(
                "line {} isn't a case: one JSON object with in_progress, incoming and stops",
                n + 1
            ),
        }
    }
    Ok(out)
}

/// **`vilago supersede-check <cases.jsonl> [--runs N]`**: the configured
/// judge over labelled cases, `N` times, counts only. What step 7 measures
/// the judge with, before anything is switched on.
pub(crate) fn check_cmd(home: &Path, args: &[String]) -> Result<()> {
    let mut runs = 1usize;
    let mut file = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--runs" => {
                runs = it
                    .next()
                    .and_then(|n| n.parse().ok())
                    .filter(|n| *n > 0)
                    .context("--runs takes a number above 0")?
            }
            other if file.is_none() => file = Some(PathBuf::from(other)),
            other => bail!("unexpected {other:?}: vilago supersede-check <cases.jsonl> [--runs N]"),
        }
    }
    let file = file.context("vilago supersede-check <cases.jsonl> [--runs N]")?;
    remove_what_gone_runs_left(home);
    let text =
        std::fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
    let cases = cases_in(&text)?;
    let cfg = crate::providers::load_config(home)?;
    let picked = match pick(home, &cfg) {
        Ok(p) => p,
        Err(Off(why)) => bail!("supersession is off: {why}"),
    };
    println!("judge: {}", on_what(&picked));
    let judge = picked.judge;
    for run in 1..=runs {
        let t = tally(&cases, |a, b| judge.ask(a, b));
        println!("run {run}: {}", t.line());
        for w in &t.wrong {
            println!("  {w}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_cli::{Answers, Fake};

    /// A routed runtime that answers `reply`, after `wait`.
    struct Replies(String, Duration);

    impl vilago_core::Runtime for Replies {
        fn name(&self) -> &str {
            "answers"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            assert!(ask.tools.list().is_empty(), "the judge was offered tools");
            assert_eq!(ask.tool_budget, 0);
            std::thread::sleep(self.1);
            if self.0 == "!refuse" {
                bail!("stand-in returned 400 Bad Request: {}", ask.message);
            }
            if self.0 == "!panic" {
                panic!("the stand-in runtime panicked, as a judge's might");
            }
            Ok(vilago_core::Answer {
                text: self.0.clone(),
                added: Vec::new(),
                handle: None,
                usage: None,
                tool_calls: 0,
            })
        }
    }

    fn routed(reply: &str, wait: Duration) -> Judge {
        Judge::Routed {
            runtime: Arc::new(Replies(reply.into(), wait)),
            timeout: Duration::from_secs(5),
        }
    }

    const WORK: &str = "book the room for Thursday at nine";
    const NEW: &str = "no, make it Friday, the blue room";

    #[test]
    fn a_routed_judge_answers_yes_or_no_and_nothing_else_stops() {
        assert_eq!(routed("YES", Duration::ZERO).ask(WORK, NEW), Verdict::Stop);
        assert_eq!(
            routed(" no\n", Duration::ZERO).ask(WORK, NEW),
            Verdict::Keep
        );
        for not in ["YES.", "Yes, they changed it", ""] {
            let v = routed(not, Duration::ZERO).ask(WORK, NEW);
            assert!(matches!(v, Verdict::Failed(_)), "{not:?}: {v:?}");
            assert!(!v.stops(), "an answer that isn't YES stopped it");
        }
    }

    /// **Any error does nothing**: a failure is never a stop.
    #[test]
    fn any_error_does_nothing() {
        for v in [
            Verdict::Failed(JudgeError::new("timed out")),
            Verdict::Failed(JudgeError::new("'s provider failed")),
            Verdict::Keep,
        ] {
            assert!(!v.stops(), "{v:?} stopped a turn");
        }
        assert!(Verdict::Stop.stops());
    }

    /// **An error never carries the input**, even when the answer, or a
    /// provider's refusal, quotes it.
    #[test]
    fn an_error_never_carries_the_input() {
        let quoting = format!("I'd say YES, since \"{NEW}\" replaces \"{WORK}\"");
        for v in [
            routed(&quoting, Duration::ZERO).ask(WORK, NEW),
            routed("!refuse", Duration::ZERO).ask(WORK, NEW),
        ] {
            let Verdict::Failed(e) = &v else {
                panic!("not an error: {v:?}")
            };
            let said = format!("{e} {e:?}");
            for word in ["Friday", "blue room", "Thursday", "nine"] {
                assert!(!said.contains(word), "{said}");
            }
        }
        let Verdict::Failed(e) = routed("!refuse", Duration::ZERO).ask(WORK, NEW) else {
            panic!("not an error")
        };
        assert_eq!(e.status.as_deref(), Some("400"), "the status is kept");
    }

    #[test]
    fn a_routed_judge_past_its_timeout_does_nothing() {
        let j = Judge::Routed {
            runtime: Arc::new(Replies("YES".into(), Duration::from_secs(3))),
            timeout: Duration::from_millis(200),
        };
        let began = std::time::Instant::now();
        let v = j.ask(WORK, NEW);
        assert!(
            began.elapsed() < Duration::from_secs(2),
            "{:?}",
            began.elapsed()
        );
        assert!(
            matches!(&v, Verdict::Failed(e) if e.what == "timed out"),
            "{v:?}"
        );
    }

    /// **A routed call that panics is said as that**, at once, and not as a
    /// timeout: step 7 counts the two apart.
    #[test]
    fn a_routed_judge_that_panics_is_not_said_to_time_out() {
        let j = Judge::Routed {
            runtime: Arc::new(Replies("!panic".into(), Duration::ZERO)),
            timeout: Duration::from_secs(20),
        };
        let began = std::time::Instant::now();
        let v = j.ask(WORK, NEW);
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "{:?}",
            began.elapsed()
        );
        assert!(
            matches!(&v, Verdict::Failed(e) if e.what == "'s provider call ended without an answer"),
            "{v:?}"
        );
    }

    fn cfg(text: &str) -> config::Config {
        toml::from_str(text).expect("a config")
    }

    fn off(home: &Path, text: &str) -> String {
        match judge_for(home, &cfg(text)) {
            Ok(_) => panic!("on: {text}"),
            Err(Off(why)) => why,
        }
    }

    /// **Off unless it resolves**: absent, a provider that isn't defined, a
    /// Codex provider, a timeout of 0, or a Claude login that can't be read
    /// or copied -- one holding nothing, or a refresh token -- each mean off,
    /// with a reason.
    #[test]
    fn a_judge_that_doesnt_resolve_is_off() {
        let home = vilago_core::test_support::scratch("judge-off");
        let codex = "[providers.cx]\nkind = \"codex\"\n";
        assert!(off(&home, codex).contains("no [supersede]"));
        let named = |p: &str, extra: &str| {
            format!("{codex}[providers.cc]\nkind = \"claude-code\"\nbin = \"/bin/true\"\n{extra}\n[supersede]\nprovider = \"{p}\"\nmodel = \"m\"\n")
        };
        assert!(off(&home, &named("nobody", "")).contains("isn't in [providers]"));
        assert!(off(&home, &named("cx", "")).contains("Codex"));
        assert!(
            off(&home, &format!("{}timeout_secs = 0\n", named("cx", "")))
                .contains("timeout_secs is 0")
        );
        let missing = home.join("no-token");
        let token = format!("oauth_token_file = {:?}", missing.display().to_string());
        assert!(
            off(&home, &named("cc", &token)).contains("can't be read"),
            "{}",
            off(&home, &named("cc", &token))
        );
        let empty = home.join("empty-login.json");
        std::fs::write(&empty, "{}").unwrap();
        let copied = format!("credentials = {:?}", empty.display().to_string());
        assert!(
            off(&home, &named("cc", &copied)).contains("can't be copied"),
            "{}",
            off(&home, &named("cc", &copied))
        );
        // **A login that rotates is off** (#269): `seed_credentials` would
        // refuse it at every call. An ordinary host login is one.
        let rotating = home.join("rotating-login.json");
        std::fs::write(
            &rotating,
            r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-a","refreshToken":"sk-ant-ort01-r"}}"#,
        )
        .unwrap();
        let shared = format!("credentials = {:?}", rotating.display().to_string());
        let why = off(&home, &named("cc", &shared));
        assert!(
            why.contains("refresh token") && why.contains("oauth_token_file"),
            "{why}"
        );
        // **And one that doesn't rotate is copied**: what tells the refusal
        // from a login refused for anything else.
        let fixed = home.join("fixed-login.json");
        std::fs::write(
            &fixed,
            r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-a","refreshToken":""}}"#,
        )
        .unwrap();
        let kept = format!("credentials = {:?}", fixed.display().to_string());
        assert!(matches!(
            judge_for(&home, &cfg(&named("cc", &kept))),
            Ok(Judge::ClaudeCode {
                login: Login::Copied(Some(_)),
                ..
            })
        ));
    }

    #[test]
    fn a_routed_judge_resolves_and_the_section_defaults_to_thirty_seconds() {
        let home = vilago_core::test_support::scratch("judge-on");
        let c = cfg(
            "[providers.or]\nkind = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:9\"\nmodel = \"x\"\n\
             [supersede]\nprovider = \"or\"\nmodel = \"cheap\"\n",
        );
        assert_eq!(c.supersede.as_ref().unwrap().timeout_secs, 30);
        assert!(matches!(judge_for(&home, &c), Ok(Judge::Routed { .. })));
    }

    /// **A Claude Code judge on the stand-in**, as `claude -p`, logged in by
    /// a token on its descriptor.
    fn claude_judge(tag: &str, a: Answers, timeout: Duration) -> (Judge, Fake, PathBuf) {
        let home = vilago_core::test_support::scratch(tag);
        let token = home.join("token");
        std::fs::write(&token, TOKEN).unwrap();
        on_the_stand_in(home, tag, a, Login::Token(token), timeout)
    }

    /// The same, logged in by `login`.
    fn on_the_stand_in(
        home: PathBuf,
        tag: &str,
        a: Answers,
        login: Login,
        timeout: Duration,
    ) -> (Judge, Fake, PathBuf) {
        let fake = Fake::new(tag, &a.reply.clone());
        let record = home.join("record");
        std::fs::create_dir_all(&record).unwrap();
        fake.answers(Answers {
            record_in: Some(record.clone()),
            ..a
        });
        (
            Judge::ClaudeCode {
                home,
                bin: fake.bin.clone(),
                model: "haiku".into(),
                login,
                timeout,
            },
            fake,
            record,
        )
    }

    const TOKEN: &str = "sk-ant-oat01-made-up-for-the-judge";

    fn home_of(j: &Judge) -> &Path {
        let Judge::ClaudeCode { home, .. } = j else {
            unreachable!()
        };
        home
    }

    /// **The isolation the module promises, as the CLI saw it**: an
    /// environment of `PATH`, a scratch `HOME` that is also its config folder,
    /// and no `CLAUDE.md`; the token on its descriptor and nowhere else; the
    /// system prompt in a file, the texts on stdin; no tools, no MCP servers,
    /// no settings and no transcript. Its answer is read from the envelope,
    /// and its folder is gone when it returns.
    #[test]
    fn a_claude_judge_runs_isolated_and_leaves_no_folder() {
        let (j, _fake, record) = claude_judge(
            "judge-claude",
            Answers {
                reply: "YES".into(),
                ..Answers::default()
            },
            Duration::from_secs(20),
        );
        assert_eq!(j.ask(WORK, NEW), Verdict::Stop);
        let seen = Fake::seen(&record);
        let start = seen
            .iter()
            .find(|r| r.get("argv").is_some())
            .expect("it ran");
        let argv: Vec<&str> = start["argv"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap())
            .collect();
        let joined = argv.join(" ");
        for word in ["Friday", "Thursday", TOKEN] {
            assert!(!joined.contains(word), "{word} on the argv: {joined}");
        }
        for flag in [
            "--tools=",
            "--strict-mcp-config",
            "--system-prompt-file",
            "--no-session-persistence",
        ] {
            assert!(argv.contains(&flag), "{flag} missing: {argv:?}");
        }
        assert!(
            argv.windows(2).any(|w| w == ["--setting-sources", ""]),
            "settings are read: {argv:?}"
        );

        // **The environment is cleared**: these and nothing else.
        let env = start["env"].as_object().expect("its environment");
        let keys: Vec<&str> = env.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "CLAUDE_CODE_DISABLE_CLAUDE_MDS",
                "CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
                "CLAUDE_CONFIG_DIR",
                "HOME",
                "PATH"
            ],
            "{env:?}"
        );
        assert_eq!(env["CLAUDE_CODE_DISABLE_CLAUDE_MDS"], "1");
        // **The token on its descriptor, and nowhere else.**
        assert_eq!(start["token"], TOKEN, "the token on its descriptor");
        assert_eq!(start["token_in_env"], false, "the token in the environment");
        assert!(
            env.values().all(|v| !v.as_str().unwrap().contains(TOKEN)),
            "{env:?}"
        );
        // **A scratch HOME of its own, the config folder too, gone after.**
        let scratch = PathBuf::from(env["HOME"].as_str().unwrap());
        assert_eq!(env["CLAUDE_CONFIG_DIR"], env["HOME"]);
        assert_eq!(scratch.parent(), Some(home_of(&j)), "{scratch:?}");
        assert!(
            scratch
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("judging-")),
            "{scratch:?}"
        );
        assert!(!scratch.exists(), "the folder it ran in is still there");
        assert!(scratch_left(home_of(&j)).is_empty());
        // **The system prompt from its file, the texts on stdin.**
        assert_eq!(start["system"], vilago_core::supersede::SYSTEM);
        let said = seen
            .iter()
            .find_map(|r| r["said"].as_str())
            .expect("it was asked");
        assert!(
            said.contains(NEW) && said.contains(WORK),
            "the texts go on stdin"
        );
    }

    /// Whether `pid` has ended: gone, a zombie, or another program's now.
    fn ended(pid: u64) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Err(_) => true,
            Ok(stat) => {
                let state = stat.rsplit_once(") ").and_then(|(_, s)| s.chars().next());
                let cmd = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
                state == Some('Z') || !cmd.starts_with(b"sleep\x003600")
            }
        }
    }

    /// **A timeout kills the group**: the CLI, and a process it started, are
    /// gone, and so is its folder.
    #[test]
    fn a_claude_judge_past_its_timeout_is_killed_with_its_group() {
        let (j, fake, record) = claude_judge(
            "judge-slow",
            Answers {
                reply: "YES".into(),
                sleep_when: Some(("Friday".into(), 30_000)),
                grandchild: true,
                ..Answers::default()
            },
            // Long enough for the stand-in to start its grandchild on a
            // loaded machine (deploy's review of #1312, N5: it was 1.5 s).
            Duration::from_secs(4),
        );
        let began = std::time::Instant::now();
        let v = j.ask(WORK, NEW);
        assert!(
            began.elapsed() < Duration::from_secs(15),
            "{:?}",
            began.elapsed()
        );
        assert!(
            matches!(&v, Verdict::Failed(e) if e.what.starts_with("timed out")),
            "{v:?}"
        );
        let mine = std::fs::canonicalize(fake.real.join(crate::fake_cli::NAME)).unwrap();
        let alive: Vec<_> = std::fs::read_dir("/proc")
            .unwrap()
            .flatten()
            .filter(|e| std::fs::read_link(e.path().join("exe")).is_ok_and(|x| x == mine))
            .collect();
        assert!(alive.is_empty(), "the judge's CLI outlived its timeout");
        let grandchild = Fake::seen(&record)
            .iter()
            .find_map(|r| r["grandchild"].as_u64())
            .expect("the CLI started its grandchild");
        // Killed with the group, it is reaped by whoever adopted it: bounded.
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while !ended(grandchild) && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            ended(grandchild),
            "a process in the CLI's group outlived its timeout"
        );
        assert!(scratch_left(home_of(&j)).is_empty());
    }

    /// **Every way the CLI can fail does nothing, and says so without the
    /// words**, though what it printed echoes them: an error envelope, a
    /// failed exit, an answer that isn't a verdict, and a login that can't be
    /// set up -- a token file gone, or a login that rotates -- for which no
    /// CLI is started at all.
    #[test]
    fn a_claude_judges_errors_carry_no_words() {
        let echo = format!("YES -- \"{NEW}\" replaces \"{WORK}\"");
        let cases: Vec<(&str, Answers, &str, Option<&str>)> = vec![
            (
                "judge-envelope",
                Answers {
                    reply: echo.clone(),
                    is_error: true,
                    api_error_status: Some(401),
                    ..Answers::default()
                },
                "'s CLI answered with an error",
                Some("401"),
            ),
            (
                "judge-exit",
                Answers {
                    reply: echo.clone(),
                    exit_code: Some(3),
                    ..Answers::default()
                },
                "'s CLI failed",
                Some("exit status: 3"),
            ),
            (
                "judge-echo",
                Answers {
                    reply: echo.clone(),
                    ..Answers::default()
                },
                "answered other than YES or NO",
                None,
            ),
        ];
        for (tag, a, what, status) in cases {
            let (j, _fake, record) = claude_judge(tag, a, Duration::from_secs(20));
            let v = j.ask(WORK, NEW);
            let Verdict::Failed(e) = &v else {
                panic!("{tag}: not an error: {v:?}")
            };
            assert_eq!(e.what, what, "{tag}");
            assert_eq!(e.status.as_deref(), status, "{tag}");
            let said = format!("{e} {e:?}");
            for word in ["Friday", "blue", "Thursday", "nine"] {
                assert!(!said.contains(word), "{tag}: {said}");
            }
            assert!(!Fake::seen(&record).is_empty(), "{tag}: the CLI didn't run");
            assert!(scratch_left(home_of(&j)).is_empty(), "{tag}");
        }

        let rotating = vilago_core::test_support::scratch("judge-rotating-login");
        let login = rotating.join("login.json");
        std::fs::write(
            &login,
            r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-a","refreshToken":"sk-ant-ort01-r"}}"#,
        )
        .unwrap();
        let gone = vilago_core::test_support::scratch("judge-token-gone");
        for (tag, home, login) in [
            ("judge-login-rotates", rotating, Login::Copied(Some(login))),
            (
                "judge-token-gone",
                gone.clone(),
                Login::Token(gone.join("no-token")),
            ),
        ] {
            let (j, _fake, record) = on_the_stand_in(
                home,
                tag,
                Answers {
                    reply: "YES".into(),
                    ..Answers::default()
                },
                login,
                Duration::from_secs(20),
            );
            let v = j.ask(WORK, NEW);
            assert!(
                matches!(&v, Verdict::Failed(e) if e.what == "couldn't set up its login"),
                "{tag}: {v:?}"
            );
            assert!(Fake::seen(&record).is_empty(), "{tag}: a CLI was started");
            assert!(scratch_left(home_of(&j)).is_empty(), "{tag}");
        }
    }

    /// **What a judge left when its process died is removed**: its folder,
    /// its locks -- by the name `seed_credentials`' copy gives one,
    /// `lock_path_outside`'s (#1312's review, N4) -- and its claim, last. A
    /// live process's are kept, its claim locked here as another process's
    /// would be; step 2's folders, by pid with no claim, go too (deploy's
    /// review of #1314, H1); anything else is kept.
    #[test]
    fn what_a_gone_judge_left_is_removed() {
        let home = vilago_core::test_support::scratch("judge-gone");
        let live_claim = take_claim(&claim_path(&home, "live1"), &|| ()).unwrap();
        std::fs::write(claim_path(&home, "dead1"), "").unwrap();
        let live = home.join("judging-live1-0");
        let dead = home.join("judging-dead1-0");
        let by_pid = home.join("judging-1-0");
        for d in [&live, &dead, &by_pid] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join(".credentials.json"), "{}").unwrap();
        }
        let lock = vilago_core::atomic::lock_path_outside(&dead.join(".credentials.json"))
            .expect("a lock's name");
        assert_eq!(lock.parent(), Some(home.as_path()), "{lock:?}");
        let others = [
            home.join("judging-notes.txt"),
            home.join("78-other"),
            home.join(".judging-notes"),
        ];
        for f in [&lock, &others[0], &others[1], &others[2]] {
            std::fs::write(f, "").unwrap();
        }
        let left = scratch_left(&home);
        assert!(
            [&live, &dead, &by_pid].iter().all(|d| left.contains(d)),
            "scratch_left doesn't see a judge's folder: {left:?}"
        );
        remove_what_gone_runs_left(&home);
        assert!(!dead.exists(), "a gone process's folder was kept");
        assert!(!lock.exists(), "a gone process's lock was kept");
        assert!(
            !claim_path(&home, "dead1").exists(),
            "a gone process's claim was kept"
        );
        assert!(!by_pid.exists(), "step 2's folder, by pid, was kept");
        assert!(live.exists(), "a live process's folder was removed");
        assert!(
            claim_path(&home, "live1").exists(),
            "a live process's claim was removed"
        );
        for f in &others {
            assert!(f.exists(), "{f:?} was removed");
        }
        drop(live_claim);
        // **Bounded, not at once:** under `cargo test` every test shares this
        // process, and a sibling test's spawn holds a copy of the claim's
        // descriptor until its child's exec closes it, so the lock can
        // outlive the drop by that long. Under nextest, one test a process,
        // the first sweep takes it.
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while live.exists() && std::time::Instant::now() < until {
            remove_what_gone_runs_left(&home);
            if live.exists() {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        assert!(!live.exists(), "kept once its claim was let go");
    }

    /// **A sweep beside a live call leaves its folder** (deploy's review of
    /// #1314, H1): the call claims the home before it makes its folder, and
    /// no sweep can take the claim while its process lives -- as a serve's
    /// boot can't take a `compose run`'s beside it, both pid 1.
    #[test]
    fn a_sweep_beside_a_live_call_leaves_its_folder() {
        let (j, _fake, record) = claude_judge(
            "judge-swept",
            Answers {
                reply: "NO".into(),
                sleep_when: Some(("Friday".into(), 1500)),
                ..Answers::default()
            },
            Duration::from_secs(20),
        );
        let home = home_of(&j).to_path_buf();
        let asked = std::thread::spawn(move || j.ask(WORK, NEW));
        let until = std::time::Instant::now() + Duration::from_secs(10);
        let folder = loop {
            let seen = Fake::seen(&record);
            let home_seen = seen
                .iter()
                .find_map(|r| r["env"]["HOME"].as_str().map(PathBuf::from));
            if let (Some(h), true) = (home_seen, seen.iter().any(|r| r.get("said").is_some())) {
                break h;
            }
            assert!(std::time::Instant::now() < until, "the CLI never ran");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(
            !asked.is_finished(),
            "the call ended before the sweep: this test is blind"
        );
        remove_what_gone_runs_left(&home);
        assert!(
            !asked.is_finished(),
            "the call ended during the sweep: this test is blind"
        );
        assert!(folder.exists(), "a live call's folder was swept");
        assert_eq!(asked.join().unwrap(), Verdict::Keep);
        assert!(!folder.exists(), "the call's folder outlived it");
    }

    /// What `home` holds of owner `n`, as a sweep lists it.
    fn listed(home: &Path, n: &str) -> Vec<std::fs::DirEntry> {
        std::fs::read_dir(home)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_str().and_then(owner_of) == Some(n))
            .collect()
    }

    /// **A claim taken after the sweep found none is left** (deploy's review
    /// of #1314, H1-a): the sweep listed the claim, another sweep unlinked it,
    /// this one found no claim -- and the process took it again before this
    /// one removed what it listed. Only the holder of a claim's lock unlinks
    /// it.
    #[test]
    fn a_claim_taken_after_the_sweep_found_none_is_left() {
        let home = vilago_core::test_support::scratch("judge-claim-after");
        let claim = claim_path(&home, "late1");
        std::fs::write(&claim, "").unwrap();
        let entries = listed(&home, "late1");
        assert_eq!(
            entries.len(),
            1,
            "the claim isn't listed: this test is blind"
        );
        std::fs::remove_file(&claim).unwrap();
        let held = gone(&home, "late1");
        assert!(matches!(held, Some(None)), "a claim was found");
        let taken = take_claim(&claim, &|| ()).unwrap();
        remove_gone(&home, "late1", &entries, held.unwrap());
        assert!(
            same_file(&taken, &claim),
            "a claim taken since the sweep looked was unlinked"
        );
    }

    /// **A claim replaced between the sweep's open and its lock is live**
    /// (deploy's review of #1314, a): the sweep locked a file no longer at
    /// that name, and the name is a process's claim now.
    #[test]
    fn a_claim_replaced_before_the_sweeps_lock_is_live() {
        let home = vilago_core::test_support::scratch("judge-claim-replaced");
        let claim = claim_path(&home, "swap1");
        std::fs::write(&claim, "").unwrap();
        let taken = std::cell::RefCell::new(None);
        let held = gone_after(&home, "swap1", &|| {
            std::fs::remove_file(&claim).unwrap();
            *taken.borrow_mut() = Some(take_claim(&claim, &|| ()).unwrap());
        });
        assert!(
            taken.borrow().is_some(),
            "nothing was replaced: this test is blind"
        );
        assert!(held.is_none(), "a replaced claim was taken for gone");
    }

    /// **A claim held through another open file is refused, and soon**
    /// (deploy's review of #1314, a): `LOCK_NB`, tried for about 0.4 s.
    #[test]
    fn a_claim_held_elsewhere_is_refused_and_soon() {
        let home = vilago_core::test_support::scratch("judge-claim-held");
        let claim = claim_path(&home, "held1");
        let _held = take_claim(&claim, &|| ()).unwrap();
        let began = std::time::Instant::now();
        assert!(
            take_claim(&claim, &|| ()).is_err(),
            "a held claim was taken"
        );
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "{:?}",
            began.elapsed()
        );
    }

    /// **A home whose claim can't be taken judges nothing** (deploy's review
    /// of #1314, a): with the claim's name a folder, or a link, the call
    /// fails as "couldn't claim its folder", and no CLI is started.
    #[test]
    fn a_claim_that_cant_be_taken_judges_nothing() {
        for (tag, block) in [
            (
                "judge-claim-dir",
                &(|p: &Path| std::fs::create_dir(p).unwrap()) as &dyn Fn(&Path),
            ),
            ("judge-claim-link", &|p: &Path| {
                std::os::unix::fs::symlink("/dev/null", p).unwrap()
            }),
        ] {
            let (j, _fake, record) = claude_judge(
                tag,
                Answers {
                    reply: "YES".into(),
                    ..Answers::default()
                },
                Duration::from_secs(20),
            );
            block(&claim_path(home_of(&j), nonce()));
            let v = j.ask(WORK, NEW);
            assert!(
                matches!(&v, Verdict::Failed(e) if e.what == "couldn't claim its folder"),
                "{tag}: {v:?}"
            );
            assert!(Fake::seen(&record).is_empty(), "{tag}: a CLI was started");
            assert!(scratch_left(home_of(&j)).is_empty(), "{tag}");
        }
    }

    /// **A folder already there is an error, and left alone** (deploy's
    /// review of #1314, H1): never shared, and never removed by a call that
    /// didn't make it.
    #[test]
    fn a_folder_already_there_is_an_error_and_left_alone() {
        let home = vilago_core::test_support::scratch("judge-taken");
        let taken = home.join("judging-other1-0");
        std::fs::create_dir_all(&taken).unwrap();
        std::fs::write(taken.join("theirs"), "").unwrap();
        assert!(
            matches!(new_folder(taken.clone()), Err(e) if e.what == "couldn't set up its login"),
            "a folder already there was taken"
        );
        assert!(
            taken.join("theirs").exists(),
            "another's folder was removed"
        );
    }

    /// **A claim unlinked between its open and its lock is taken again**
    /// (deploy's review of #1314, H1): a sweep can take the lock in that
    /// moment and unlink the file, and a lock on a file no longer there
    /// claims nothing.
    #[test]
    fn a_claim_unlinked_before_its_lock_is_taken_again() {
        let home = vilago_core::test_support::scratch("judge-claim-race");
        let path = claim_path(&home, "race1");
        let first = std::cell::Cell::new(true);
        let f = take_claim(&path, &|| {
            if first.replace(false) {
                std::fs::remove_file(&path).unwrap();
            }
        })
        .unwrap();
        assert!(!first.get(), "nothing was unlinked: this test is blind");
        assert!(
            same_file(&f, &path),
            "the claim is a lock on a file no longer there"
        );
    }

    /// **Only an envelope is an answer** (deploy's review of #1314, b): an
    /// object whose `type` is `result`, with a boolean `is_error`; any other
    /// JSON is no answer, and so is an envelope that says neither.
    #[test]
    fn only_an_envelope_is_an_answer() {
        let read = |out: &str| answer_in(out.as_bytes(), out.len());
        for none in [
            "{}",
            "null",
            "[1]",
            r#"{"type":"result"}"#,
            r#"{"type":"result","is_error":"no"}"#,
            r#"{"type":"assistant","is_error":false,"result":"YES"}"#,
            "2.1.290",
        ] {
            assert!(
                matches!(read(none), Err(e) if e.what == "'s CLI printed no answer"),
                "{none} was read as an envelope"
            );
        }
        assert!(matches!(
            read(r#"{"type":"result","is_error":true}"#),
            Err(e) if e.what == ANSWERED_WITH_AN_ERROR
        ));
        assert_eq!(
            read("noise\n{\"type\":\"result\",\"is_error\":false,\"result\":\"YES\"}\n").ok(),
            Some("YES".to_string())
        );
    }

    /// **A copied login reaches the CLI's own folder** (deploy's review of
    /// #1312, N4): `seed_credentials` copies it, at 0600, into the scratch
    /// folder that is the CLI's `HOME` and config folder, before the CLI
    /// starts, with no token on a descriptor. The copy's lock is beside the
    /// folder while the CLI runs, by `lock_path_outside`'s name; both are gone
    /// when the call returns.
    #[test]
    fn a_copied_login_reaches_the_clis_home_and_is_removed_after() {
        let home = vilago_core::test_support::scratch("judge-copied");
        let src = home.join("host-credentials.json");
        let login = r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-made-up-copied"}}"#;
        std::fs::write(&src, login).unwrap();
        let (j, _fake, record) = on_the_stand_in(
            home,
            "judge-copied",
            Answers {
                reply: "NO".into(),
                ..Answers::default()
            },
            Login::Copied(Some(src)),
            Duration::from_secs(20),
        );
        assert_eq!(j.ask(WORK, NEW), Verdict::Keep);
        let seen = Fake::seen(&record);
        let start = seen
            .iter()
            .find(|r| r.get("argv").is_some())
            .expect("it ran");
        assert!(start["token"].is_null(), "a token on a descriptor");
        let folder = PathBuf::from(start["env"]["HOME"].as_str().unwrap());
        let found = seen
            .iter()
            .find(|r| r.get("login").is_some())
            .expect("the CLI looked for its login");
        assert_eq!(found["login"], login, "the login in the CLI's folder");
        assert_eq!(found["login_mode"], 0o600);
        let lock = vilago_core::atomic::lock_path_outside(&folder.join(".credentials.json"))
            .expect("a lock's name");
        let name = lock.file_name().unwrap().to_str().unwrap();
        assert_eq!(found["locks"], serde_json::json!([name]), "{found}");
        assert!(!folder.exists(), "the folder it ran in is still there");
        assert!(!lock.exists(), "the copy's lock was left: {lock:?}");
        assert!(scratch_left(home_of(&j)).is_empty());
    }

    /// A home whose `[supersede]` is a Claude Code judge running `/bin/true`,
    /// which prints no envelope, logged in by a copied login.
    fn a_judge_on_bin_true(tag: &str) -> (PathBuf, config::Config) {
        let (bin, secs) = ("/bin/true", 30);
        let home = vilago_core::test_support::scratch(tag);
        let login = home.join("login.json");
        std::fs::write(
            &login,
            r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-made-up"}}"#,
        )
        .unwrap();
        std::fs::write(
            home.join("config.toml"),
            format!(
                "[providers.cc]\nkind = \"claude-code\"\nbin = {bin:?}\ncredentials = {:?}\n\n\
                 [supersede]\nprovider = \"cc\"\nmodel = \"m\"\ntimeout_secs = {secs}\n",
                login.display().to_string()
            ),
        )
        .unwrap();
        let cfg = crate::providers::load_config(&home).unwrap();
        (home, cfg)
    }

    /// Until `home`'s judge is refused by its probe, bounded.
    fn refused(home: &Path, cfg: &config::Config) {
        let judge = judge_for(home, cfg).unwrap();
        let until = std::time::Instant::now() + Duration::from_secs(30);
        while refused_by_probe(home, &judge).is_none() {
            assert!(
                std::time::Instant::now() < until,
                "the probe never refused it"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// **A Claude Code judge whose CLI refuses the judge's flags is off from
    /// boot** (deploy's review of #1314, H2): boot runs the CLI with them,
    /// and when it refuses, supersession is said to be off and `judge_now`
    /// gives no judge. **And when first seen on, if boot didn't see it**
    /// (#1317's review, N6). Here the CLI is `/bin/true`, which prints no
    /// envelope.
    #[test]
    fn a_claude_judge_whose_cli_refuses_its_flags_is_off_from_boot() {
        let (home, cfg) = a_judge_on_bin_true("judge-probe");
        assert_eq!(resolved(&home, &cfg).1, "vilago: supersession: on (cc, m)");
        probe_at_boot(&home, &cfg);
        refused(&home, &cfg);
        assert!(judge_now(&home).is_none(), "a refused CLI still judges");
        let line = resolved(&home, &cfg).1;
        assert!(
            line.starts_with("vilago: supersession: off (its claude refused the judge's flags"),
            "{line}"
        );
        // Not probed at boot: probed when `judge_now` first sees it on.
        let (later, cfg) = a_judge_on_bin_true("judge-probe-later");
        assert!(judge_now(&later).is_some(), "on before its probe");
        refused(&later, &cfg);
        assert!(judge_now(&later).is_none());
        // **A check that couldn't be made leaves it on** (deploy's review of
        // #1317, N6): here its folder can't be claimed, the claim's name
        // being a folder already, so `/bin/true` is never run.
        let (blocked, cfg) = a_judge_on_bin_true("judge-probe-blocked");
        std::fs::create_dir(claim_path(&blocked, nonce())).unwrap();
        let judge = judge_for(&blocked, &cfg).unwrap();
        let Judge::ClaudeCode { bin, .. } = &judge else {
            unreachable!()
        };
        probe_at_boot(&blocked, &cfg);
        let at = (blocked.clone(), bin.clone());
        let until = std::time::Instant::now() + Duration::from_secs(30);
        while judging(&blocked).probed.lock().unwrap().contains(&at) {
            assert!(std::time::Instant::now() < until, "the probe never ended");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            refused_by_probe(&blocked, &judge).is_none(),
            "a check that couldn't be made was taken for a refusal"
        );
        assert!(judge_now(&blocked).is_some(), "it isn't left on");
    }

    /// **A probe thread that can't start is tried again** (deploy's approval
    /// of #1317, 1): it isn't left in `PROBED`, so the next `judge_now`
    /// probes, and the refusal is found.
    #[test]
    fn a_probe_that_cant_start_is_tried_again() {
        let (home, cfg) = a_judge_on_bin_true("judge-probe-again");
        judging(&home)
            .probe_cant_start
            .lock()
            .unwrap()
            .insert(home.clone());
        assert!(judge_now(&home).is_some());
        let judge = judge_for(&home, &cfg).unwrap();
        let Judge::ClaudeCode { bin, .. } = &judge else {
            unreachable!()
        };
        assert!(
            !judging(&home)
                .probed
                .lock()
                .unwrap()
                .contains(&(home.clone(), bin.clone())),
            "a probe that couldn't start is never tried again"
        );
        let _ = judge_now(&home);
        refused(&home, &cfg);
    }

    /// **The probe passes a claude that takes the flags, refuses one that
    /// doesn't, and tells a refusal from a check that couldn't be made**
    /// (deploy's review of #1317, N6): one past its deadline isn't refused.
    /// No folder is left either way.
    #[test]
    fn the_probe_tells_a_refusal_from_a_check_that_couldnt_be_made() {
        let home = vilago_core::test_support::scratch("judge-probe-kinds");
        let bins = vilago_core::test_support::scratch("judge-probe-bins");
        let refusal = |how: &str, within: Duration| {
            let bin = bins.join(format!("claude-{how}"));
            vilago_core::test_support::write_script(&bin, &crate::toolupdate::claude_that(how))
                .unwrap();
            probe(&home, &bin, within).map_err(|e| {
                e.downcast_ref::<crate::toolupdate::JudgeFlagsRefused>()
                    .is_some()
            })
        };
        assert_eq!(refusal("good", Duration::from_secs(20)), Ok(()));
        assert_eq!(refusal("judge-unknown", Duration::from_secs(20)), Err(true));
        assert_eq!(
            refusal("judge-hang", Duration::from_millis(300)),
            Err(false),
            "a check past its deadline was taken for a refusal"
        );
        assert!(
            scratch_left(&home).is_empty(),
            "the probe's folder was left"
        );
    }

    /// **`vilago supersede-check` refuses when the judge is off**, saying
    /// why, and refuses arguments it doesn't take. Started, it first removes
    /// what an interrupted run left.
    #[test]
    fn the_check_command_refuses_an_off_judge_and_bad_arguments() {
        let home = vilago_core::test_support::scratch("judge-check");
        std::fs::write(
            home.join("config.toml"),
            "[providers.cx]\nkind = \"codex\"\n",
        )
        .unwrap();
        let cases = home.join("cases.jsonl");
        std::fs::write(
            &cases,
            serde_json::json!({"in_progress": WORK, "incoming": NEW, "stops": true}).to_string(),
        )
        .unwrap();
        let path = cases.display().to_string();
        let gone = home.join("judging-4194305-0");
        std::fs::create_dir_all(&gone).unwrap();
        let e = check_cmd(&home, std::slice::from_ref(&path)).unwrap_err();
        assert!(
            format!("{e:#}").contains("supersession is off: no [supersede]"),
            "{e:#}"
        );
        assert!(!gone.exists(), "what an interrupted run left was kept");
        for bad in [
            vec![],
            vec![path.clone(), "--runs".into(), "0".into()],
            vec![path.clone(), path],
        ] {
            assert!(check_cmd(&home, &bad).is_err(), "{bad:?} was taken");
        }
    }

    #[test]
    fn a_tally_counts_and_names_cases_by_id_or_line_never_text() {
        let text = format!(
            "{}\n\n{}\n{}\n{}\n",
            serde_json::json!({"id": "c1", "in_progress": WORK, "incoming": NEW, "stops": true}),
            serde_json::json!({"in_progress": WORK, "incoming": "also Friday's", "stops": false}),
            serde_json::json!({"id": "c3", "in_progress": WORK, "incoming": "stop", "stops": true}),
            serde_json::json!({"id": "c4", "in_progress": WORK, "incoming": "thanks", "stops": false}),
        );
        let cases = cases_in(&text).unwrap();
        assert_eq!(cases.len(), 4);
        let t = tally(&cases, |_, b| match b {
            "stop" => Verdict::Keep,
            "thanks" => Verdict::Failed(JudgeError::new("timed out")),
            _ => Verdict::Stop,
        });
        assert_eq!(
            (
                t.cases,
                t.labelled_stops,
                t.stopped_rightly,
                t.false_stops,
                t.failed
            ),
            (4, 2, 1, 1, 1)
        );
        assert_eq!(
            t.wrong,
            vec![
                "line 3 (a false stop)",
                "c3 (missed)",
                "c4 (the judge timed out)"
            ]
        );
        let printed = format!("{}\n{}", t.line(), t.wrong.join("\n"));
        for word in ["Friday", "Thursday", "thanks", "stop\""] {
            assert!(!printed.contains(word), "{printed}");
        }
        assert!(cases_in("{\"in_progress\": \"x\"}").is_err());
    }
}

/// **The judge's default by connection** (step 8,
/// `docs/designs/2026-10-30-supersession-step8.md`; Yuki, 2026-10-30:
/// on by default, and the founder's connection for every turn).
#[cfg(test)]
mod defaults {
    use super::*;
    use crate::providers::{Added, ChatProviders};
    use crate::state::{save_state, State};

    const TOKEN: &str = "sk-ant-oat01-made-up-for-the-default";

    /// An install provider with no default: an address of its own.
    const LOCAL: &str = "[providers.local]\nkind = \"openai-compatible\"\n\
        base_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m\"\n";

    fn cfg(text: &str) -> config::Config {
        toml::from_str(text).expect("a config")
    }

    fn h(id: &str) -> vilago_core::HumanId {
        vilago_core::HumanId(id.into())
    }

    /// A home whose founder is Yuki, with Mia beside him, and `config.toml`
    /// as `text`.
    fn home(tag: &str, text: &str) -> (PathBuf, config::Config) {
        let home = vilago_core::test_support::scratch(&format!("judge-default-{tag}"));
        let mut st = State::default();
        let yuki = st.registry.add_human("yuki", "Yuki", "yuki@x");
        let mia = st.registry.add_human("mia", "Mia", "mia@x");
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        st.registry.add_instance(&mia, "m1", 2, "m1@x");
        save_state(&home, &st).unwrap();
        std::fs::write(home.join("config.toml"), text).unwrap();
        (home, cfg(text))
    }

    /// An OpenRouter connection added in Setup or chat, its key written.
    fn link_openrouter(home: &Path, person: &str, name: &str, at: u64) {
        let added = Added {
            kind: "openai-compatible".into(),
            base_url: "https://openrouter.ai/api/v1".into(),
            model: "some/chat-model".into(),
            backend: None,
            keyless: false,
            context: None,
        };
        ChatProviders::open(home)
            .add(&h(person), name, added, at)
            .unwrap();
        let key = home.join(crate::providers::key_file(&h(person), name));
        std::fs::create_dir_all(key.parent().unwrap()).unwrap();
        std::fs::write(key, "sk-or-made-up").unwrap();
    }

    fn openrouter(name: &str) -> String {
        format!(
            "[providers.{name}]\nkind = \"openai-compatible\"\n\
             base_url = \"https://openrouter.ai/api/v1\"\napi_key = \"k\"\nmodel = \"x\"\n"
        )
    }

    /// A Claude Code provider on a token file, which `token` names.
    fn claude(name: &str, token: &str) -> String {
        format!(
            "[providers.{name}]\nkind = \"claude-code\"\nbin = \"/bin/true\"\n\
             oauth_token_file = {token:?}\n"
        )
    }

    fn token_at(path: &Path) -> String {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, TOKEN).unwrap();
        path.display().to_string()
    }

    fn picked(home: &Path, c: &config::Config) -> Picked {
        match pick(home, c) {
            Ok(p) => p,
            Err(Off(why)) => panic!("off: {why}"),
        }
    }

    fn off(home: &Path, c: &config::Config) -> String {
        match pick(home, c) {
            Ok(p) => panic!("on: {}", on_what(&p)),
            Err(Off(why)) => why,
        }
    }

    /// **Each kind's default**: `claude -p` with Haiku 5.5 on Claude, and
    /// `gpt-6.1-sol` on OpenRouter, with no `[supersede]` at all (question 9
    /// (a)), and the line says it was a default.
    #[test]
    fn each_kind_has_its_default_with_no_supersede() {
        let (h1, c) = home("routed", &openrouter("or"));
        let p = picked(&h1, &c);
        assert!(matches!(p.judge, Judge::Routed { .. }));
        assert_eq!(
            (p.provider.as_str(), p.model.as_str()),
            ("or", OPENROUTER_DEFAULT)
        );
        assert!(p.by_default);
        assert_eq!(OPENROUTER_DEFAULT, "openai/gpt-6.1-sol");

        let h2 = vilago_core::test_support::scratch("judge-default-claude-token");
        let t = token_at(&h2.join("tok"));
        let (h2, c) = home("claude", &claude("cc", &t));
        let p = picked(&h2, &c);
        let Judge::ClaudeCode { model, .. } = &p.judge else {
            panic!("not claude -p: {}", on_what(&p))
        };
        assert_eq!(model, "claude-haiku-5-5");
        assert_eq!(on_what(&p), "cc, claude-haiku-5-5, by default");
        let (_, line) = resolved(&h2, &c);
        assert_eq!(
            line,
            "vilago: supersession: on (cc, claude-haiku-5-5, by default)"
        );
    }

    /// **The order**: Claude before OpenRouter, whatever their names, and
    /// within a kind what the founder added in Setup or chat, newest first,
    /// then their providers.toml, then config.toml's.
    #[test]
    fn claude_comes_first_then_setup_newest_then_providers_toml_then_config() {
        let tok = vilago_core::test_support::scratch("judge-default-order-token");
        let t = token_at(&tok.join("tok"));
        let text = format!(
            "{}{}",
            openrouter("a-or-install"),
            claude("z-cc-install", &t)
        );
        let (home, c) = home("order", &text);
        link_openrouter(&home, "yuki", "b-or-old", 10);
        link_openrouter(&home, "yuki", "c-or-new", 20);
        let dir = config::Config::person_dir(&home, "yuki");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            config::Config::person_path(&home, "yuki"),
            format!("{}{}", openrouter("a-or-person"), claude("y-cc-person", &t)),
        )
        .unwrap();
        let (with, _) = the_founders(&home, &c);
        let names: Vec<&str> = with.iter().map(|(c, _)| c.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "y-cc-person",
                "z-cc-install",
                "c-or-new",
                "b-or-old",
                "a-or-person",
                "a-or-install"
            ]
        );
        assert_eq!(picked(&home, &c).provider, "y-cc-person");
    }

    /// **None for Ollama Cloud, a person's own Ollama, or Codex**, said.
    #[test]
    fn ollama_cloud_a_local_ollama_and_codex_get_none() {
        let text = "[providers.cloud]\nkind = \"openai-compatible\"\n\
                    base_url = \"https://ollama.com/v1\"\napi_key = \"k\"\nmodel = \"glm-5.3-flash\"\n\
                    [providers.local]\nkind = \"openai-compatible\"\n\
                    base_url = \"http://127.0.0.1:11434/v1\"\nmodel = \"qwen3:4b\"\n\
                    [providers.cx]\nkind = \"codex\"\n";
        let (home, c) = home("none", text);
        let why = off(&home, &c);
        for name in ["cloud", "local", "cx"] {
            assert!(why.contains(name), "{why}");
        }
        assert!(
            why.contains("no connection of the founder's has a default"),
            "{why}"
        );
        assert!(!could_judge(&home, &c), "a judge could run on none");
        // And an address that only looks like OpenRouter's is none too.
        assert_eq!(
            host_of("https://openrouter.ai.example/v1"),
            "openrouter.ai.example"
        );
        assert_eq!(host_of("https://OpenRouter.ai:443/api/v1"), "openrouter.ai");
    }

    /// **A connection that doesn't resolve is passed over**, and the line
    /// says why: a Claude login that holds a refresh token, for the next.
    #[test]
    fn a_claude_login_with_a_refresh_token_is_passed_over() {
        let scratch = vilago_core::test_support::scratch("judge-default-rotating");
        let rotating = scratch.join("rotating-login.json");
        std::fs::write(
            &rotating,
            r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-a","refreshToken":"sk-ant-ort01-r"}}"#,
        )
        .unwrap();
        let text = format!(
            "[providers.cc]\nkind = \"claude-code\"\nbin = \"/bin/true\"\ncredentials = {:?}\n{}",
            rotating.display().to_string(),
            openrouter("or")
        );
        let (home, c) = home("rotating", &text);
        let p = picked(&home, &c);
        assert_eq!(p.provider, "or");
        let said = on_what(&p);
        assert!(
            said.contains("passed over") && said.contains("refresh token"),
            "{said}"
        );
    }

    /// **A token file in the founder's providers.toml is under their
    /// folder**, as their agents' turns read it (`Chosen::base`).
    #[test]
    fn a_token_file_in_providers_toml_resolves_under_the_persons_folder() {
        let (home, c) = home("person-token", LOCAL);
        let dir = config::Config::person_dir(&home, "yuki");
        token_at(&dir.join("secrets").join("tok"));
        std::fs::write(
            config::Config::person_path(&home, "yuki"),
            claude("cc", "secrets/tok"),
        )
        .unwrap();
        let p = picked(&home, &c);
        let Judge::ClaudeCode {
            login: Login::Token(f),
            ..
        } = &p.judge
        else {
            panic!("not on its token: {}", on_what(&p))
        };
        assert_eq!(f, &dir.join("secrets").join("tok"));
    }

    /// **`[supersede]` naming a provider and a model wins**; naming only a
    /// provider gives its kind's default; a model with no provider, or a
    /// provider with no default and no model, is off.
    #[test]
    fn a_named_provider_wins_and_without_a_model_takes_its_default() {
        let t =
            token_at(&vilago_core::test_support::scratch("judge-default-named-token").join("tok"));
        let both = format!("{}{}", claude("cc", &t), openrouter("or"));
        let (home, _) = home("named", &both);
        let with = |extra: &str| cfg(&format!("{both}[supersede]\n{extra}"));
        let p = picked(&home, &with("provider = \"or\"\nmodel = \"cheap\"\n"));
        assert_eq!(
            (p.provider.as_str(), p.model.as_str(), p.by_default),
            ("or", "cheap", false)
        );
        assert_eq!(on_what(&p), "or, cheap");
        let p = picked(&home, &with("provider = \"or\"\n"));
        assert_eq!(p.model, OPENROUTER_DEFAULT);
        let p = picked(&home, &with("provider = \"cc\"\n"));
        assert_eq!(p.model, CLAUDE_DEFAULT);
        // A bare one is the default, in its own time.
        let p = picked(&home, &with("timeout_secs = 12\n"));
        assert_eq!((p.provider.as_str(), p.by_default), ("cc", true));
        assert!(
            matches!(p.judge, Judge::ClaudeCode { timeout, .. } if timeout == Duration::from_secs(12))
        );
        assert!(off(&home, &with("model = \"cheap\"\n")).contains("no provider"));
        let local = format!(
            "{both}[providers.local]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m\"\n[supersede]\nprovider = \"local\"\n"
        );
        assert!(off(&home, &cfg(&local)).contains("no default"));
    }

    /// **Question 9 (a)**: on with no `[supersede]`, off with `off = true`,
    /// for the watcher too.
    #[test]
    fn on_with_no_supersede_and_off_with_off_true() {
        let (home, c) = home("off-true", &openrouter("or"));
        assert!(could_judge(&home, &c));
        let off_too = cfg(&format!("{}[supersede]\noff = true\n", openrouter("or")));
        assert_eq!(off(&home, &off_too), "[supersede] off = true");
        assert!(!could_judge(&home, &off_too));
        std::fs::write(
            home.join("config.toml"),
            format!("{}[supersede]\noff = true\n", openrouter("or")),
        )
        .unwrap();
        assert!(!crate::watcher::may_judge(&home));
        std::fs::write(home.join("config.toml"), openrouter("or")).unwrap();
        assert!(crate::watcher::may_judge(&home));
    }

    /// **Question 10 (a): the founder's connection judges every turn.**
    /// Mia's own OpenRouter never does: not ahead of Yuki's Claude, and not
    /// when Yuki has none.
    #[test]
    fn the_founders_connection_judges_and_another_persons_never_does() {
        let (home, c) = home("founders", LOCAL);
        link_openrouter(&home, "mia", "or-mia", 30);
        assert!(off(&home, &c).contains("no connection of the founder's"));
        assert!(!could_judge(&home, &c));
        link_openrouter(&home, "yuki", "or-yuki", 10);
        let p = picked(&home, &c);
        assert_eq!(p.provider, "or-yuki");
        let Judge::Routed { .. } = p.judge else {
            panic!("not routed")
        };
    }
}
