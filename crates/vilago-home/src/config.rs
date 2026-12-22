//! Providers, their keys, and which agent uses which.
//!
//! Lives at `$VILAGO_HOME/config.toml`, beside the accounts and the timelines,
//! because **it holds API keys and the account databases already hold private
//! OpenPGP keys** — splitting secrets across two directories buys nothing and
//! makes "what do I back up, what do I lock down" two questions instead of one.
//!
//! ## Why a file and not environment variables
//!
//! One variable can name one runtime. The product is several agents on several
//! providers *in the same room* — a cheap model for triage and a strong one for
//! the work — so the shape has to be a mapping, and `VILAGO_RUNTIME` could not
//! express it. TOML rather than JSON because an operator edits this by hand and
//! JSON cannot carry the comments that say what a setting is for.
//!
//! ## The claude-code provider is not special
//!
//! It is one provider among several. Its settings differ (a binary to spawn, a
//! credential to seed) because a *spawned* runtime differs from a routed one,
//! not because it is the default.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use vilago_core::InstanceKey;

/// The file, inside the data directory.
pub const FILE: &str = "config.toml";

/// **The chatmail relay an install's accounts are made on when nothing names
/// another**: Delta Chat's public relay. dc-core lists it among the servers
/// it knows (`net/dns.rs`), and its page offers
/// `DCACCOUNT:https://nine.testrun.org/new`, the endpoint an account is made
/// at (MEASURED 2026-10-03).
pub const DEFAULT_CHATMAIL: &str = "nine.testrun.org";

/// **Whether `domain` can name a chatmail relay**: a host name alone, such as
/// `nine.testrun.org`. Not a URL: the harness makes the URL,
/// `https://<domain>/new`, and a scheme, a path or a port here would make one
/// that goes somewhere else.
pub fn check_chatmail(domain: &str) -> Result<()> {
    let labels: Vec<&str> = domain.split('.').collect();
    let fits = domain.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        });
    if !fits {
        bail!("chatmail {domain:?} is not a relay's host name, such as {DEFAULT_CHATMAIL:?}");
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// **The chatmail relay this install's new accounts are made on**: every
    /// agent's, and an invited person's stand-in. `vilago setup` writes it
    /// (`--chatmail`, else `VILAGO_CHATMAIL`, else [`DEFAULT_CHATMAIL`]), and
    /// `vilago config set chatmail <domain>` changes it. An account already
    /// made stays where it is. See `onboarding::chatmail`.
    #[serde(default)]
    pub chatmail: Option<String>,
    /// **Optional operator pins**, `"human/agent" = "provider"` or
    /// `"agent" = "provider"` to cover every human's copy of a definition.
    ///
    /// There is no `default` here on purpose. Which provider an agent runs on
    /// is decided by asking for it — creating an agent on one, or switching an
    /// agent to one — and the harness remembers, in `state.json`. A default in
    /// configuration would be a fourth answer to a question that already has
    /// three, and the one nobody would remember setting.
    ///
    /// A pin here wins over anything the harness remembers, which is what makes
    /// it useful: it is how you say "this one, whatever anyone asks for later".
    #[serde(default)]
    pub agents: BTreeMap<String, String>,
    pub providers: BTreeMap<String, Provider>,
    /// **The vendor that answers the phone**, if calls are wanted at all.
    ///
    /// Separate from `providers` and deliberately not assignable to an agent as
    /// one. A realtime voice session is not a chat completion endpoint: it
    /// speaks a different protocol, and an operator who pointed an agent at it
    /// for chat would get failures that name the wrong thing.
    ///
    /// **Separate for a reason that was found by deploying.** The first version
    /// of this read the agent's own chat provider and required it to be
    /// OpenAI's. Every agent on this install runs on OpenRouter or a spawned
    /// CLI, so calls were unreachable by construction -- and nothing said so
    /// until an agent was dialled. ADR 0007 §3's "the realtime model IS the
    /// agent" is about persona, tools and memory; it does not say the voice
    /// vendor has to be the same company as the chat vendor, and there is no
    /// reason an agent whose chat runs on OpenRouter cannot answer its phone
    /// through OpenAI.
    #[serde(default)]
    pub realtime: Option<Realtime>,
    /// The image model, if one is configured. See [`Images`].
    #[serde(default)]
    pub images: Option<Images>,
    /// **The model the rows step runs on**, if not the agent's own (#544).
    /// See [`RowsModel`].
    #[serde(default)]
    pub rows: Option<RowsModel>,
    /// **The supersession judge** (#1296, step 2). See [`Supersede`].
    /// Absent means the judge's default by connection (step 8), on wherever
    /// one of the founder's connections has one.
    #[serde(default)]
    pub supersede: Option<Supersede>,
    /// **The way out** (Ponto step 3). See [`ProxySection`]. Absent means
    /// off: no proxy, and every turn gets what it got before.
    #[serde(default)]
    pub proxy: Option<ProxySection>,
    /// **Ponto's sign-ins on the operator's own apps** (step 13b). See
    /// [`PontoSection`]. Read on its own by `ponto_device`, so a sign-in
    /// doesn't need the rest of the file to be valid; here so a file that
    /// has it still loads.
    #[serde(default)]
    #[allow(dead_code)]
    pub ponto: Option<PontoSection>,
    /// **vilago's signed service list** (#1831). See [`ServiceListSection`].
    /// Absent means it's fetched.
    #[serde(default)]
    pub service_list: Option<ServiceListSection>,
    /// **Where bugs in vilago are reported** (#2078). See [`IssuesSection`].
    /// Absent means the built-in repo, vilago's public `vilago-hq/vilago`.
    #[serde(default)]
    pub issues: Option<IssuesSection>,
    /// **How many work turns run at once** (#2256). See [`WorkSection`].
    /// Absent means `mode = "slots"` with every default (#2256 PR 5).
    #[serde(default)]
    pub work: Option<WorkSection>,
    /// **Toolchain directories a command may reach**, each granted read-only
    /// and put on the PATH of anything the harness runs.
    ///
    /// Two separate things are needed and neither is enough alone. MEASURED
    /// under `run`'s grants: `go` at its full path fails with
    /// `Permission denied` (exit 126) because it lives under `$HOME`, which
    /// nothing grants; and `go` by bare name fails with `command not found`
    /// (exit 127) because PATH is fixed to `/usr/bin:/bin`. `python3` and
    /// `node` work with no configuration because they are in `/usr/bin`, which
    /// `.ro("/usr")` already covers.
    ///
    /// **Named by an operator rather than probed off the box**, deliberately.
    /// n-way probes with `go env GOROOT`; on this machine `command -v go`
    /// resolves to a mise SHIM — a script that runs `mise use -g` and
    /// re-downloads the toolchain — which is the exact trap `is_script`
    /// already refuses for the agent binary. A probe walks into it; a list
    /// cannot.
    ///
    /// Give the toolchain ROOT (`.../go/1.27.1`, `.../toolchains/stable-...`).
    /// `bin` under it goes on PATH when it exists, and the root itself is
    /// granted so a compiler can find its own `lib` and `src` beside it —
    /// which is how `go` and `rustc` locate GOROOT and their sysroot without
    /// being told.
    #[serde(default)]
    pub toolchains: Vec<PathBuf>,
    /// **Attachment copies** (#832). `max_mib` is the most a copy may be; 0
    /// turns copying off and every mention then says so. dc-core recommends
    /// at most 18 MiB per file (`RECOMMENDED_FILE_SIZE`), so the cap mostly
    /// guards against relays that allow more.
    #[serde(default)]
    pub attachments: Attachments,
}

/// See [`Config::attachments`].
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Attachments {
    pub max_mib: u64,
}

impl Default for Attachments {
    fn default() -> Self {
        Attachments { max_mib: 50 }
    }
}

use vilago_core::Secret;

/// How one provider is reached.
///
/// Tagged by `kind` rather than guessed from which fields are present: a typo
/// in a field name should be an error naming the field, not a silent fall
/// through to a different kind of provider.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Provider {
    /// A confined process, tools over MCP, and it keeps the conversation.
    ClaudeCode {
        /// `None` lets the CLI choose. See `docs/running-it.md` on why this
        /// install names Sonnet.
        #[serde(default)]
        model: Option<String>,
        /// The REAL binary, never a version-manager shim — a shim re-downloads
        /// a toolchain inside the sandbox on every turn. `None` looks for
        /// `claude` on PATH and refuses it if it turns out to be a script.
        #[serde(default)]
        bin: Option<PathBuf>,
        /// Where to copy the model credential from. `None` means
        /// `~/.claude/.credentials.json`.
        #[serde(default)]
        credentials: Option<PathBuf>,
        /// A long-lived token from `claude setup-token`, used INSTEAD of
        /// copying `credentials` into each agent.
        ///
        /// **Why this exists.** A copied `.credentials.json` carries a refresh
        /// token, and refresh tokens rotate: whichever copy refreshes first
        /// invalidates every other copy. MEASURED 2026-09-23 on the live
        /// install, j1 and j2 held the same refresh token and were both blanked
        /// by the CLI 1.28 seconds apart when it expired, hours after j6 had
        /// refreshed with it. A setup-token has no refresh token, so there is
        /// nothing to rotate and nothing to race. It is inference-only, which is
        /// all an agent uses.
        ///
        /// Handed to the CLI over a pipe on
        /// `CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR`, never an environment
        /// variable: `/proc` is readable by every confined agent, and an env var
        /// would sit in `/proc/<pid>/environ` for the life of the turn.
        #[serde(default)]
        oauth_token_file: Option<PathBuf>,
    },
    /// A confined process like [`Provider::ClaudeCode`], reaching tools over
    /// the same MCP socket and keeping its own conversation.
    ///
    /// **It is the OpenAI CLI, not the OpenAI API.** Those are different
    /// providers and only one of them is this: `kind = "openai-compatible"`
    /// with `base_url = "https://api.openai.com/v1"` is the API, routed and
    /// billed per token. This one is spawned and uses whatever the CLI is
    /// logged in as, which is how a ChatGPT plan reaches a room.
    Codex {
        /// **Name it.** `None` does NOT fall back to the operator's
        /// `~/.codex/config.toml`: the adapter passes `--ignore-user-config`
        /// to keep the MCP server list closed, and that discards `model` and
        /// `model_reasoning_effort` along with it. So `None` is whatever the
        /// CLI ships as its built-in default, which is not a choice anybody
        /// made and can change under you on an update.
        ///
        /// This comment said the opposite until the owner asked which model
        /// an agent would actually get, 2026-09-19. The flag and the fallback
        /// are three lines apart and contradicted each other.
        ///
        /// Effort is not carried at all yet -- see #6, of which this is
        /// another instance rather than a new problem.
        #[serde(default)]
        model: Option<String>,
        /// The REAL binary, never a version-manager shim -- the same trap
        /// `claude` has here, and `codex` is installed the same way on this
        /// machine. `None` looks for `codex` on PATH and refuses a script.
        #[serde(default)]
        bin: Option<PathBuf>,
        /// Where to copy `auth.json` from. `None` means `~/.codex/auth.json`.
        ///
        /// Codex keeps auth in `CODEX_HOME`, and each instance gets its own,
        /// so the operator's login is copied in rather than shared -- the same
        /// shape as Claude's credential, and for the same reason: the agent
        /// must not be handed the operator's whole config directory.
        #[serde(default)]
        credentials: Option<PathBuf>,
    },
    /// An HTTP API speaking OpenAI Chat Completions: OpenRouter, OpenAI,
    /// Ollama, and the providers that adopted the same wire format. No process,
    /// so the harness runs the tool loop.
    OpenaiCompatible {
        base_url: String,
        /// Absent for a local server. An empty bearer token is rejected by some
        /// servers and ignored by others, so it is left off rather than sent
        /// blank.
        ///
        /// [`Secret`] rather than `String` so that `{:?}` on this provider, or
        /// on anything holding one, cannot print it.
        #[serde(default)]
        api_key: Option<Secret>,
        /// A file holding the key instead, one line. Relative paths resolve
        /// against `$VILAGO_HOME`, so `secrets/openrouter` means what it looks
        /// like and the file stays portable between installs.
        ///
        /// Worth having even though it protects nothing extra on its own: it
        /// keeps the key out of `config.toml`, so that file can be pasted into
        /// an issue without redacting it, and rotating becomes writing one file
        /// rather than editing configuration. n-way kept its key this way.
        #[serde(default)]
        api_key_file: Option<PathBuf>,
        /// The PROVIDER's id, not the bare name the Claude Code CLI takes —
        /// `z-ai/glm-5.3-flash` on OpenRouter, say.
        model: String,
        /// **The model's window in tokens, for a server whose model list gives
        /// none** (#592): a local Ollama's `/v1/models` has no window, and
        /// models.dev is not asked about a local address, so without this the
        /// fit check before a turn never runs for one. For Ollama it is the
        /// server's `num_ctx`, not the model's maximum -- a request through
        /// `/v1` cannot set `num_ctx`, so the server's is what a turn gets.
        ///
        /// Used only when `models.json` has no window for the model; a listed
        /// one wins. `Option`, with `serde(default)`, so a config written
        /// before it reads as it did.
        #[serde(default)]
        context: Option<u32>,
    },
}

impl Provider {
    /// The same provider, running a different model.
    ///
    /// "A developer agent on GLM 5.3 from OpenRouter" is one endpoint and one
    /// model, not a second provider block with the key and URL copied into it.
    pub fn with_model(&self, m: Option<&str>) -> Provider {
        let Some(m) = m else {
            return self.clone();
        };
        match self.clone() {
            // Every field carried, not `..`-dropped: an agent with a model
            // override is still the same provider and still needs its token.
            Provider::ClaudeCode {
                bin,
                credentials,
                oauth_token_file,
                ..
            } => Provider::ClaudeCode {
                model: Some(m.to_string()),
                bin,
                credentials,
                oauth_token_file,
            },
            Provider::Codex {
                bin, credentials, ..
            } => Provider::Codex {
                model: Some(m.to_string()),
                bin,
                credentials,
            },
            Provider::OpenaiCompatible {
                base_url,
                api_key,
                api_key_file,
                context,
                ..
            } => Provider::OpenaiCompatible {
                base_url,
                api_key,
                api_key_file,
                model: m.to_string(),
                context,
            },
        }
    }

    /// One line, for the boot log. **Never the key.**
    /// The model this provider will run, when it names one.
    ///
    /// `None` means the CLI's own built-in default, which is not a name the
    /// harness knows -- so nothing that needs the model, including the effort
    /// ladder, can be resolved for it.
    pub fn model_name(&self) -> Option<&str> {
        match self {
            Provider::ClaudeCode { model, .. } | Provider::Codex { model, .. } => model.as_deref(),
            Provider::OpenaiCompatible { model, .. } => Some(model),
        }
    }

    /// Whether this provider is reached over a wire rather than by spawning a
    /// process.
    ///
    /// **An exhaustive match, here, beside the other per-variant questions.**
    /// The call sites that care used to ask with a wildcard --
    /// `OpenaiCompatible {..} => routed, spawned => not` -- which is safe for
    /// every spawned variant and wrong for a routed one. `docs/feature-map.md`
    /// lists the Anthropic Messages adapter as "the other ROUTED wire format",
    /// planned, and it is the next variant likely to exist: under a wildcard it
    /// lands in the spawned arm, is refused the escalation tool on a call, and
    /// fails with a message calling it spawned, which is false for it. Nothing
    /// fails to compile.
    ///
    /// #62 replaced an exhaustive match at the call site for a fair reason --
    /// it turned every new variant into a compile error in voice-call code,
    /// which is where #60's Codex adapter hit it. The error belongs in this
    /// module instead, where adding a variant is already a matter of answering
    /// `api_key`, `describe` and `model` for it. One more question, in the
    /// place a new variant is already being written.
    pub fn is_routed(&self) -> bool {
        match self {
            Provider::ClaudeCode { .. } | Provider::Codex { .. } => false,
            Provider::OpenaiCompatible { .. } => true,
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Provider::ClaudeCode { model, .. } => format!(
                "claude-code, spawned, {}",
                model.as_deref().unwrap_or("the CLI's default model")
            ),
            Provider::Codex { model, .. } => format!(
                "codex, spawned, {}",
                model.as_deref().unwrap_or("the CLI's default model")
            ),
            Provider::OpenaiCompatible {
                base_url,
                model,
                api_key,
                api_key_file,
                context,
            } => format!(
                "routed, {model} at {base_url}{}{}",
                match (api_key, api_key_file) {
                    (_, Some(f)) => format!(", key from {}", f.display()),
                    (Some(_), None) => String::new(),
                    (None, None) => ", no API key".into(),
                },
                context.map_or(String::new(), |c| format!(
                    ", a {c}-token window if its list gives none"
                )),
            ),
        }
    }
}

impl Provider {
    /// The key to send, read from wherever it is configured.
    ///
    /// Errors never quote the key, only where it was meant to come from: this
    /// is called from a turn, and a turn's error goes to the journal.
    pub fn api_key(&self, home: &Path) -> Result<Option<String>> {
        let (inline, file) = match self {
            // Neither spawned runtime is sent a key: the CLI is already
            // logged in, and what it is logged in AS is copied into that
            // instance's own config partition.
            Provider::ClaudeCode { .. } | Provider::Codex { .. } => return Ok(None),
            Provider::OpenaiCompatible {
                api_key,
                api_key_file,
                ..
            } => (api_key, api_key_file),
        };
        match (inline, file) {
            // Ambiguous rather than a precedence rule nobody would remember,
            // and the wrong guess is a key sent to a provider that then bills
            // the wrong account.
            (Some(_), Some(f)) => bail!(
                "both api_key and api_key_file ({}) are set; use one",
                f.display()
            ),
            // **Blank is absent, matching the file branch and this field's own
            // doc.** `api_key` says an empty bearer token "is left off rather
            // than sent blank" because some servers reject one and others
            // ignore it -- and the inline branch did not do that, so
            // `api_key = ""` produced `Some("")` and a request carrying
            // `Authorization: Bearer ` with nothing after it. Raised in review
            // of #164.
            //
            // Absent rather than an error, unlike the file branch: a file that
            // was named and turns out to be empty is a mistake somebody made,
            // while an empty inline value is indistinguishable from not having
            // written the line. The comment described this behaviour before the
            // code had it, which is the reading that made it look correct.
            (Some(k), None) if k.is_empty() => Ok(None),
            // The one caller that has to have it -- see `Secret::expose`.
            (Some(k), None) => Ok(Some(k.expose().to_string())),
            (None, None) => Ok(None),
            (None, Some(f)) => {
                let path = if f.is_absolute() {
                    f.clone()
                } else {
                    home.join(f)
                };
                let raw = std::fs::read_to_string(&path)
                    .with_context(|| format!("reading the API key at {}", path.display()))?;
                // Trimmed: a key file written by `echo` or an editor ends with a
                // newline, and a bearer token with a newline in it is rejected
                // with an authentication error that says nothing about why.
                let k = raw.trim().to_string();
                if k.is_empty() {
                    bail!("the API key at {} is empty", path.display());
                }
                Ok(Some(k))
            }
        }
    }
}

/// Where a call's audio goes.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Realtime {
    /// Defaults to OpenAI's, which is the only endpoint this has been measured
    /// against.
    #[serde(default = "default_realtime_url")]
    pub base_url: String,
    /// The realtime model id.
    #[serde(default = "default_realtime_model")]
    pub model: String,
    /// A file holding the key, one line. Relative paths resolve against
    /// `$VILAGO_HOME`, so `secrets/openai` means what it looks like.
    #[serde(default)]
    pub api_key_file: Option<PathBuf>,
    /// **Or borrow another provider's key by name.**
    ///
    /// For an install whose chat provider is already the same vendor: naming it
    /// keeps one key in one place, and rotating it is one edit rather than two
    /// that can drift apart.
    ///
    /// Only works for a provider that holds an API key. A **spawned** provider
    /// authenticates with a copied credentials file -- Claude Code's, and
    /// whatever a Codex adapter ends up using -- and those are scoped to that
    /// CLI's own backend rather than the public API, so there is nothing here
    /// to borrow. That case is refused with its reason rather than failing
    /// mid-call.
    #[serde(default)]
    pub key_from: Option<String>,
    /// GPT-Live uses `openai-live` by default. The older voice-only
    /// model uses `openai-realtime` (#2216).
    ///
    /// Overrides the model prefix. Accepted since #2226, so remove any
    /// hand-set fields before rolling back past that build.
    #[serde(default)]
    pub backend: Option<vilago_core::calls::CallBackend>,
    /// **The model a backend hands tool calls and the camera to** (#2216):
    /// GPT-Live uses this for Responses delegation with either source
    /// of the call key. Defaults to gpt-6-luna. Realtime ignores it.
    ///
    /// [Standard prices](https://developers.openai.com/api/docs/pricing)
    /// on 2026-12-20 in USD per million tokens, separate from voice time.
    ///
    /// | Model | Context | Input | Cached input | Output |
    /// | --- | --- | ---: | ---: | ---: |
    /// | gpt-6-luna | short | 0.10 | 0.01 | 0.50 |
    /// | gpt-6-luna | long | 0.20 | 0.02 | 0.75 |
    #[serde(default)]
    pub backend_model: Option<String>,
}

/// **Where a rows step goes when `[rows]` applies to it** (#544): the
/// provider's name, its address and key, and the model.
#[derive(Debug, Clone, PartialEq)]
pub struct RowsRoute {
    pub provider: String,
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    /// The rows provider's `context` (#592), for the model's window.
    pub context: Option<u32>,
}

/// **A cheaper model for the rows step** (#544): `[rows] provider` and
/// `model`. The step decides one thing -- whether a message carries work for
/// the board -- and `evals/single-turn` scored it 25 of 27 on
/// deepseek-v4.1-flash against 21 of 27 on Sonnet (#544). Applies to an agent
/// on one of the install's OpenAI-compatible providers (`providers::rows_model_for`).
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RowsModel {
    /// One of `[providers]`, an OpenAI-compatible one.
    pub provider: String,
    pub model: String,
}

/// **The supersession judge** (#1296; step 2 of
/// `docs/designs/2026-10-29-supersession.md`): `[supersede] provider`, one of
/// `[providers]`, `model`, `timeout_secs`, 30 when not set, and `off`.
///
/// **Every key is optional** (step 8, `2026-10-30-supersession-step8.md`).
/// With no `provider`, the judge is the founder's first connection with a
/// default (`judge::pick`), and a provider named with no `model` gets its
/// kind's default. **`off = true` turns it off** wherever a default would
/// resolve (Yuki, 2026-10-30, question 9 (a)).
///
/// **Its shape is checked as every section's is**, so a misspelt key fails the
/// config. **What it names is not checked here**, unlike `[rows]`: a provider
/// that isn't defined, a Codex provider, a timeout of 0 or a login that can't
/// be read means the judge is off, said in the log (`judge::judge_for`), and
/// the rest of the install runs as before. A binary from before step 8
/// requires `provider` and `model` and refuses `off`, and one from before
/// step 2 refuses the section, so take out what it can't read before rolling
/// back.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Supersede {
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default = "Supersede::thirty")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub off: bool,
}

impl Supersede {
    fn thirty() -> u64 {
        30
    }
}

impl Default for Supersede {
    /// What no `[supersede]` means: the default by connection, in 30 s.
    fn default() -> Self {
        Supersede {
            provider: None,
            model: None,
            timeout_secs: Supersede::thirty(),
            off: false,
        }
    }
}

/// **`[proxy]`: the harness's proxy, which keeps secrets out of agents'
/// sandboxes** (Ponto step 3, `docs/designs/2026-10-31-ponto.md`).
///
/// With it, the harness starts `vilago proxy` at boot, and every turn's
/// commands go through it, with the install's CA to trust. **The GitHub token
/// stays with the proxy:** `GH_TOKEN` holds `vilago-secret:_github`, and the
/// proxy puts the token on requests to GitHub's own hosts and nowhere else.
/// It's the same token, on the same turns, with the same reach as before.
///
/// An empty `[proxy]` is on, and `off = true` is as if it weren't there.
/// **It fails closed** (deploy's S1 on #1359): while the proxy isn't running
/// -- it wouldn't start, or it exited and is being started again -- turns get
/// no GitHub token at all, never the token itself, and the log says so.
/// Taking `[proxy]` out is how to give agents the token in their environment
/// again.
///
/// **Rollback:** a binary from before step 3 refuses the section, so take it
/// out first. Nothing else on disk needs undoing: the CA stays for next time.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProxySection {
    #[serde(default)]
    pub off: bool,
}

/// **Sign-ins on the install's operator's own apps** (Ponto step 13b):
/// `[ponto.client_ids]`, a catalog entry's id to the public client id of
/// an app the operator registered with device flow on -- for an entry whose
/// project app isn't in this build yet, or one the operator registers
/// (Microsoft's, until the project's is verified: question 6). One named
/// here is used instead of the build's. A public client has no secret, so
/// nothing here is one.
///
/// **An app for a sign-in through the browser** (#1503) is named here by
/// its app's name, not an entry's: `google-workspace`, Google's, serves
/// Gmail, Drive and Calendar. It's a confidential client, so its secret is
/// kept apart, alone in the install's `secrets/ponto-<name>`, which no agent
/// reaches; never here.
///
/// ```toml
/// [ponto.client_ids]
/// github = "Ov23liExample0123"
/// google-workspace = "123-example.apps.googleusercontent.com"
/// ```
///
/// **Rollback:** a binary from before step 13b refuses the section, so take
/// it out first.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PontoSection {
    #[serde(default)]
    pub client_ids: std::collections::BTreeMap<String, String>,
}

/// **`[service_list]`: whether the harness fetches vilago's signed service
/// list** (#1831; j2's review of #1844) from vilago.dev, at boot and once a
/// day. The fetch is two GETs of public files, with nothing of the
/// install's in them. `fetch = false` stops it, and the cached or built-in
/// list is used as now.
///
/// ```toml
/// [service_list]
/// fetch = false
/// ```
///
/// **Rollback:** a binary from before #1831 refuses the section, so take it
/// out first.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ServiceListSection {
    #[serde(default = "fetched")]
    pub fetch: bool,
}

fn fetched() -> bool {
    true
}

/// **`[issues]`: where an agent reports a bug in vilago itself** (#2078,
/// `report_bug`), as `owner/name`. The operator's, for the whole install.
/// Absent, it's `vilago_core::bug_reports::ISSUE_REPO`: the public
/// `vilago-hq/vilago`, from launch (#487). Until then it was a private repo,
/// so an install that set nothing filed in public only from Yuki's go.
///
/// ```toml
/// [issues]
/// repo = "someone/example"
/// ```
///
/// **Rollback:** a binary from before #2078 refuses the section, so take it
/// out first.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct IssuesSection {
    pub repo: Option<String>,
}

/// **`[work]`: how many work turns run at once** (#2256; D2 of
/// `docs/designs/2026-12-20-several-work-turns.md`). The operator's, for
/// the whole install. Every key is optional.
///
/// ```toml
/// [work]
/// mode = "slots"          # or "per-chat", the rollback
/// install_at_once = 8     # every work turn on the install: 1 to 32
/// login_at_once = 6       # work turns on one provider entry: 1 to 16
/// taper = "02:00-03:45"   # its operator's time; caps are lowered then. Or "none"
/// ```
///
/// **`"slots"` is the default since #2256's PR 5**: each agent runs up to 3
/// work turns across its chats, several in one chat too, within the
/// install's and each login's caps. **The 3 is nobody's setting** (the owner,
/// 20 Dec 22:57 PT): it's `work::slots::AT_ONCE`, the same for every agent,
/// so `at_once` and `[work.agents]` are refused here. **`"per-chat"` is the rollback**, the
/// lanes' behaviour: one row at a time per (agent, chat), with no cross-chat
/// cap, no install cap and no login cap; the other keys are read and
/// checked, and act only at `"slots"`. With no `install_at_once`, it comes
/// from the machine's memory (`work::slots::install_default`).
///
/// **The taper** (D7) is `"02:00-03:45"` when the key is absent, the run-up
/// to the nightly update and its window, in the time zone of the person who
/// runs the install; `"none"` is no taper. `vilago setup` writes `"none"`
/// into a config it makes new: a new install has no nightly update to make
/// room for.
///
/// **Rollback:** a binary from before #2256 refuses the section, so take it
/// out first.
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct WorkSection {
    #[serde(default)]
    pub mode: WorkMode,
    #[serde(default)]
    pub install_at_once: Option<u32>,
    #[serde(default)]
    pub login_at_once: Option<u32>,
    #[serde(default)]
    pub taper: Option<String>,
}

/// **`[work] mode`** (#2256, D2).
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum WorkMode {
    /// The lanes': one row at a time per (agent, chat), chats side by side.
    /// The rollback.
    PerChat,
    /// The design's caps: per agent across chats, per install, per login.
    /// The default since #2256's PR 5.
    #[default]
    Slots,
}

/// **`[work] taper` that means no taper** (#2256 PR 5).
pub const NO_TAPER: &str = "none";

/// **A `[work] taper` as minutes after local midnight**, from and to:
/// `"HH:MM-HH:MM"`, which may run past midnight. The same time twice is
/// refused: it would be a taper of nothing, or of the whole day.
pub fn taper_minutes(span: &str) -> Result<(u16, u16)> {
    let minute = |t: &str| -> Option<u16> {
        let (h, m) = t.trim().split_once(':')?;
        let (h, m): (u16, u16) = (h.parse().ok()?, m.parse().ok()?);
        (h < 24 && m < 60 && t.trim().len() == 5).then_some(h * 60 + m)
    };
    let parsed = span
        .split_once('-')
        .and_then(|(a, b)| Some((minute(a)?, minute(b)?)));
    match parsed {
        Some((a, b)) if a != b => Ok((a, b)),
        _ => bail!("[work] taper {span:?} isn't a span of local time, such as \"02:00-03:45\""),
    }
}

impl WorkSection {
    /// Each number in its range, and the taper readable.
    fn validate(&self) -> Result<()> {
        if let Some(n) = self.install_at_once.filter(|n| !(1..=32).contains(n)) {
            bail!("[work] install_at_once is {n}: give 1 to 32");
        }
        if let Some(n) = self.login_at_once.filter(|n| !(1..=16).contains(n)) {
            bail!("[work] login_at_once is {n}: give 1 to 16");
        }
        if let Some(t) = self.taper.as_deref().filter(|t| *t != NO_TAPER) {
            taper_minutes(t)?;
        }
        Ok(())
    }
}

impl Config {
    /// **The repo bugs in vilago are reported to** (#2078): `[issues] repo`,
    /// or the built-in one.
    pub fn issue_repo(&self) -> &str {
        self.issues
            .as_ref()
            .and_then(|i| i.repo.as_deref())
            .unwrap_or(vilago_core::bug_reports::ISSUE_REPO)
    }

    /// **Whether the service list is fetched**: unless `[service_list]`
    /// says `fetch = false`.
    pub fn fetches_the_service_list(&self) -> bool {
        self.service_list.as_ref().is_none_or(|s| s.fetch)
    }
}

/// **The image model**, if pictures are wanted at all.
///
/// Separate from `providers` and not assignable to an agent, for the same
/// reason `[realtime]` is: an image endpoint is not a chat completion endpoint
/// for the agent's own turns, and an operator who pointed an agent at it for
/// chat would get failures naming the wrong thing.
///
/// **Its absence is a configuration state, not a missing feature.** The tool is
/// always registered and says it is unconfigured when asked -- see the
/// `generate_image` handler. A tool that disappeared would teach every agent it
/// does not exist.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Images {
    /// Defaults to OpenRouter, which serves the models this was measured
    /// against.
    #[serde(default = "default_image_url")]
    pub base_url: String,
    /// `None` uses `vilago_core::imagegen::DEFAULT_MODEL`.
    #[serde(default)]
    pub model: Option<String>,
    /// A file holding the key, one line, resolved against `$VILAGO_HOME`.
    #[serde(default)]
    pub api_key_file: Option<PathBuf>,
    /// **Or borrow a provider's key by name**, for an install already talking
    /// to the same vendor for chat. One key in one place, rotated once.
    #[serde(default)]
    pub key_from: Option<String>,
}

fn default_image_url() -> String {
    vilago_core::imagegen::DEFAULT_BASE_URL.into()
}

/// Whether `base_url` is the image endpoint `[images]` uses by default,
/// ignoring case and a trailing `/`.
///
/// **The whole address, not "contains openrouter"**, and not only the host:
/// this decides where a provider's key gets SENT, so a key for another server
/// whose address merely mentions OpenRouter must not go to openrouter.ai.
pub fn is_picture_endpoint(base_url: &str) -> bool {
    same_endpoint(base_url, vilago_core::imagegen::DEFAULT_BASE_URL)
}

/// **Whether an address is OpenRouter's**, by its host (#591). It chooses
/// which provider's key the reading uses (`reading_endpoint`), so it is the
/// host and not "contains openrouter": `https://my-openrouter-proxy.example`
/// is somebody else's server.
pub fn is_openrouter(base_url: &str) -> bool {
    vilago_core::http::is_openrouter(base_url)
}

/// Whether two API addresses are the same endpoint: equal once surrounding
/// whitespace and a trailing `/` are dropped, ignoring ASCII case.
pub fn same_endpoint(a: &str, b: &str) -> bool {
    a.trim()
        .trim_end_matches('/')
        .eq_ignore_ascii_case(b.trim().trim_end_matches('/'))
}

/// One line out of a key file, resolved against `$VILAGO_HOME` when relative.
///
/// Trimmed, for the reason `Provider::api_key` gives: a file written by `echo`
/// ends with a newline, and a bearer token with a newline in it is rejected
/// with an authentication error that says nothing about why.
pub fn key_in(home: &Path, f: &Path) -> Result<String> {
    let path = if f.is_absolute() {
        f.to_path_buf()
    } else {
        home.join(f)
    };
    let raw = std::fs::read_to_string(&path)
        .with_context(|| format!("reading the API key at {}", path.display()))?;
    let k = raw.trim().to_string();
    if k.is_empty() {
        bail!("the API key at {} is empty", path.display());
    }
    Ok(k)
}

fn default_realtime_url() -> String {
    "https://api.openai.com/v1".into()
}

fn default_realtime_model() -> String {
    "gpt-live-1.2".into()
}

impl Config {
    /// Whether `[proxy]` asks for the proxy.
    pub fn proxy_on(&self) -> bool {
        self.proxy.as_ref().is_some_and(|p| !p.off)
    }

    /// The voice vendor: `(base_url, api_key, model)`.
    ///
    /// `Err` is the answer to "why can this agent not take a call", so every
    /// arm says what to do about it rather than what went wrong.
    pub fn realtime_vendor(&self, home: &Path) -> Result<(String, String, String)> {
        let r = self.realtime.as_ref().context(
            "there is no [realtime] section in config.toml, so nothing can answer a call",
        )?;
        let key = match (&r.api_key_file, &r.key_from) {
            // Ambiguous rather than a precedence rule nobody would remember --
            // the same call `Provider::api_key` makes, for the same reason.
            (Some(f), Some(n)) => bail!(
                "[realtime] sets both api_key_file ({}) and key_from ({n}); use one",
                f.display()
            ),
            (Some(f), None) => key_in(home, f)?,
            (None, Some(n)) => self.borrowed_key(
                home,
                "realtime",
                n,
                &r.base_url,
                "A spawned provider authenticates with its own credentials file, which is \
                 scoped to that CLI's backend and not to the realtime endpoint",
            )?,
            (None, None) => bail!("[realtime] needs api_key_file or key_from"),
        };
        Ok((r.base_url.clone(), key, r.model.clone()))
    }

    /// **The provider whose key also makes pictures** (#504): the first
    /// `openai-compatible` provider, by name, whose `base_url` is the image
    /// endpoint's own ([`is_picture_endpoint`]) and which holds a key.
    /// `[images]` with `key_from` naming it sends that key to the address the
    /// provider already sends it to.
    pub fn picture_key_provider(&self) -> Option<&str> {
        self.providers.iter().find_map(|(name, p)| match p {
            Provider::OpenaiCompatible {
                base_url,
                api_key,
                api_key_file,
                ..
            } if is_picture_endpoint(base_url) && (api_key.is_some() || api_key_file.is_some()) => {
                Some(name.as_str())
            }
            _ => None,
        })
    }

    /// **The key `[<section>]` borrows with `key_from = "<name>"`** (#508):
    /// that provider's own key, and only for the address it already sends the
    /// key to.
    ///
    /// **Checked here, where the key is read,** not only when `setup` writes
    /// `key_from` (#504 writes it only for a provider at the image endpoint's
    /// address). Otherwise a later edit to either address -- the provider's
    /// `base_url`, or the section's -- would send one service's key to another.
    /// The comparison is [`same_endpoint`].
    ///
    /// `no_key` says why a provider of another kind has no key to lend.
    fn borrowed_key(
        &self,
        home: &Path,
        section: &str,
        name: &str,
        to: &str,
        no_key: &str,
    ) -> Result<String> {
        let p = self.provider(name).with_context(|| {
            format!(
                "[{section}] key_from names {name:?}, which is not a defined provider. \
                 Defined: {}",
                self.defined()
            )
        })?;
        if let Provider::OpenaiCompatible { base_url, .. } = p {
            if !same_endpoint(base_url, to) {
                bail!(
                    "[{section}] key_from = {name:?} would send provider {name:?}'s key to \
                     {to}, but that provider sends it to {base_url}. Set [{section}] \
                     base_url to {base_url}, or give [{section}] its own api_key_file"
                );
            }
        }
        p.api_key(home)?.with_context(|| {
            format!(
                "provider {name:?} holds no API key to borrow. {no_key} -- give \
                 [{section}] its own api_key_file instead"
            )
        })
    }

    /// The image client, or `None` when `[images]` is absent.
    ///
    /// **Absent is `Ok(None)`, broken is `Err`.** An install with no image
    /// model is ordinary and must not fail a turn; one that names a key file
    /// it cannot read is a mistake somebody should be told about, and saying
    /// so here means it is said once at the turn rather than inside a tool
    /// call the agent then has to interpret.
    pub fn image_client(&self, home: &Path) -> Result<Option<vilago_core::imagegen::Client>> {
        let Some(i) = self.images.as_ref() else {
            return Ok(None);
        };
        let key = match (&i.api_key_file, &i.key_from) {
            // Ambiguous rather than a precedence rule nobody would remember --
            // the same call `[realtime]` and `Provider::api_key` both make.
            (Some(f), Some(n)) => bail!(
                "[images] sets both api_key_file ({}) and key_from ({n}); use one",
                f.display()
            ),
            (Some(f), None) => key_in(home, f)?,
            (None, Some(n)) => self.borrowed_key(
                home,
                "images",
                n,
                &i.base_url,
                "A spawned provider authenticates with a copied credentials file scoped to \
                 that CLI's own backend, which the image endpoint will not take",
            )?,
            (None, None) => bail!("[images] needs api_key_file or key_from"),
        };
        Ok(Some(vilago_core::imagegen::Client::new(
            i.base_url.clone(),
            key,
            i.model.clone(),
        )))
    }

    pub fn path(home: &Path) -> PathBuf {
        home.join(FILE)
    }

    /// **One person's own providers**, from `h/<human>/providers.toml`.
    ///
    /// Same `[providers.<name>]` shape as this file's, and deliberately only
    /// that: a person says what they can run on, not who may be admitted or
    /// which agent is pinned to what. Those are the install's.
    ///
    /// **Relative paths in here resolve under `h/<human>/`, not under
    /// `$VILAGO_HOME`.** So `api_key_file = "credentials/openrouter"` means
    /// that person's, and two people writing the same line do not share a key.
    /// [`Provider::api_key`] takes the base for exactly this reason; the caller
    /// passes whichever one the provider came from.
    ///
    /// Missing is not an error and is the ordinary case — today it is the case
    /// for everybody. A person with no providers of their own uses the
    /// install's, which is the operator's.
    pub fn of_person(home: &Path, human: &str) -> Result<Option<Self>> {
        let p = Self::person_path(home, human);
        let Ok(s) = std::fs::read_to_string(&p) else {
            return Ok(None);
        };
        let c: Self = toml::from_str(&s)
            .with_context(|| format!("{} is not valid configuration", p.display()))?;
        c.validate()?;
        Ok(Some(c))
    }

    // **Moved to `vilago_core::home`** (#1615), with their docs: a person's
    // directories under the home. Each of these calls the one there, so
    // callers are unchanged.
    pub fn person_dir(home: &Path, human: &str) -> PathBuf {
        vilago_core::home::person_dir(home, human)
    }

    pub fn person_path(home: &Path, human: &str) -> PathBuf {
        vilago_core::home::person_path(home, human)
    }

    pub fn cargo_home(home: &Path, human: &str) -> PathBuf {
        vilago_core::home::cargo_home(home, human)
    }

    pub fn capabilities_config_dir(home: &Path, human: &str) -> PathBuf {
        vilago_core::home::capabilities_config_dir(home, human)
    }

    pub fn capabilities_mail_dir(home: &Path, human: &str) -> PathBuf {
        vilago_core::home::capabilities_mail_dir(home, human)
    }

    pub fn capabilities_calendar_dir(home: &Path, human: &str) -> PathBuf {
        vilago_core::home::capabilities_calendar_dir(home, human)
    }

    pub fn share_dir(home: &Path, human: &str) -> PathBuf {
        vilago_core::home::share_dir(home, human)
    }

    /// Read and validate.
    ///
    /// Called at boot so a broken file refuses to start, and again per turn so
    /// changing an agent's provider is an edit rather than a restart.
    ///
    /// **Not whether anybody has a provider at all** (#837): that is
    /// `providers::load_config`'s, which every caller in the harness takes
    /// (#1641), so this file names nothing above it.
    pub fn load(home: &Path) -> Result<Self> {
        let p = Self::path(home);
        let s = std::fs::read_to_string(&p).with_context(|| {
            format!(
                "no provider configuration at {}. Write one — `deploy/config.toml.example` \
                 is a starting point",
                p.display()
            )
        })?;
        let c: Config = toml::from_str(&s)
            .with_context(|| format!("{} is not valid configuration", p.display()))?;
        c.validate()?;
        Ok(c)
    }

    /// Every name that is used must exist.
    ///
    /// An agent pointed at a provider that is not defined would otherwise take
    /// its turns on the default and look like it was simply ignoring the
    /// setting, which is the kind of quiet wrong answer this repository keeps
    /// paying for.
    ///
    /// **Not that there is a provider** (#837): an install whose people all
    /// have their own needs none, and only `providers::load_config` can see theirs.
    pub fn validate(&self) -> Result<()> {
        if let Some(d) = &self.chatmail {
            check_chatmail(d)?;
        }
        // **`[issues] repo` is `owner/name`** (#2078): a typo would send every
        // bug report nowhere, or somewhere else.
        if !vilago_core::bug_reports::repo_ok(self.issue_repo()) {
            bail!(
                "[issues] repo {:?} isn't a GitHub repo: give it as owner/name, such as \
                 \"someone/example\"",
                self.issue_repo()
            );
        }
        // `[rows]` names one of the install's OpenAI-compatible providers (#544).
        if let Some(r) = &self.rows {
            match self.providers.get(&r.provider) {
                Some(Provider::OpenaiCompatible { .. }) => {}
                Some(_) => bail!(
                    "[rows] provider {:?} is a spawned CLI; the rows step's model must be on an \
                     OpenAI-compatible provider",
                    r.provider
                ),
                None => bail!(
                    "[rows] names provider {:?}, which is not defined. Defined: {}",
                    r.provider,
                    self.names()
                ),
            }
        }
        if let Some(w) = &self.work {
            w.validate()?;
        }
        for (agent, want) in &self.agents {
            if !self.providers.contains_key(want) {
                bail!(
                    "agent {agent:?} is assigned provider {want:?}, which is not defined. \
                     Defined: {}",
                    self.names()
                );
            }
        }
        // **A toolchain that is not there is an operator typo, said out loud.**
        // The grant itself is existence-guarded, because an unguarded Landlock
        // rule on a missing path is a hard error at spawn and would kill every
        // turn with a message about a directory. That guard would also make a
        // misspelled path silently do nothing, which is the failure this
        // refuses: the operator wrote it down expecting `go` to work.
        for t in &self.toolchains {
            if !t.is_dir() {
                bail!(
                    "toolchain {} is not a directory. Give the toolchain ROOT, \
                     e.g. the directory holding bin/ and lib/",
                    t.display()
                );
            }
        }
        Ok(())
    }

    fn names(&self) -> String {
        self.providers
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The provider this agent runs on, and what it is called.
    ///
    /// An operator pin for this agent, if there is one.
    ///
    /// Two forms, most specific first:
    ///
    /// - `"yuki/j2"` — this human's copy, and nobody else's
    /// - `"j2"` — every human's copy of that definition
    ///
    /// Both, because an instance is one human's copy of a definition. Keying
    /// only on the instance would make "pin every scout" a line per human,
    /// added again at each onboarding; keying only on the name would make
    /// "everyone's scout except mine" impossible.
    pub fn pinned(&self, key: &InstanceKey) -> Option<&str> {
        self.agents
            .get(&key.to_string())
            .or_else(|| self.agents.get(&key.agent.0))
            .map(String::as_str)
    }

    pub fn provider(&self, name: &str) -> Option<&Provider> {
        self.providers.get(name)
    }

    /// The only provider, when there is exactly one.
    ///
    /// The last resort before refusing: an install with one provider has no
    /// ambiguity to resolve, and making someone name it would be ceremony.
    /// With two or more there is a real choice and guessing would be wrong.
    pub fn sole(&self) -> Option<(&str, &Provider)> {
        let mut it = self.providers.iter();
        match (it.next(), it.next()) {
            (Some((n, p)), None) => Some((n.as_str(), p)),
            _ => None,
        }
    }

    pub fn defined(&self) -> String {
        self.names()
    }

    /// Warn if a file holding keys is readable by anyone else.
    ///
    /// A warning rather than a refusal: an install that will not start is worse
    /// than one that tells you to run chmod, and the operator may have reasons.
    #[cfg(unix)]
    pub fn warn_if_readable(home: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let p = Self::path(home);
        if let Ok(m) = std::fs::metadata(&p) {
            let mode = m.permissions().mode() & 0o077;
            if mode != 0 {
                eprintln!(
                    "vilago: {} is readable by others (mode {:o}) and it holds API keys.\n\
                     vilago:   chmod 600 {}",
                    p.display(),
                    m.permissions().mode() & 0o7777,
                    p.display()
                );
            }
        }
    }
}

// **Moved to `vilago_core::atomic`** (#1633), and re-exported for the
// callers that import them from here.
pub use vilago_core::atomic::{set_mode, write_private};

#[cfg(test)]
mod tests {

    /// **A chatmail relay is a host name**: the harness makes the URL,
    /// `https://<chatmail>/new`, so a scheme, a path or a port would send the
    /// ask somewhere else. A config naming one that is not is refused when it
    /// loads.
    #[test]
    fn a_chatmail_relay_is_a_host_name() {
        for yes in ["nine.testrun.org", "blazemarks.org", "relay-2.example.org"] {
            assert!(super::check_chatmail(yes).is_ok(), "{yes}");
        }
        for no in [
            "",
            "localhost",
            "https://nine.testrun.org",
            "nine.testrun.org/new",
            "nine.testrun.org:443",
            "-x.org",
            "x-.org",
            "a..org",
            ".org",
            "nine testrun.org",
        ] {
            assert!(super::check_chatmail(no).is_err(), "{no:?}");
        }
        let with = |relay: &str| -> super::Config {
            toml::from_str(&format!("chatmail = {relay:?}\n[providers.p]\nkind = \"openai-compatible\"\nbase_url = \"https://openrouter.ai/api/v1\"\napi_key_file = \"secrets/p\"\nmodel = \"m\"\n")).unwrap()
        };
        with("nine.testrun.org").validate().unwrap();
        let e = with("https://x.org").validate().unwrap_err();
        assert!(
            format!("{e:#}").contains("not a relay's host name"),
            "{e:#}"
        );
    }

    /// **The host is what `is_openrouter` compares** (#591): not a substring
    /// of the address, so a proxy whose name mentions OpenRouter is not it.
    #[test]
    fn openrouter_is_told_by_its_host() {
        for yes in [
            "https://openrouter.ai/api/v1",
            "https://OpenRouter.ai/api/v1/",
            "https://user@openrouter.ai:443/api/v1",
        ] {
            assert!(is_openrouter(yes), "{yes}");
        }
        for no in [
            "https://my-openrouter-proxy.example/api/v1",
            "https://openrouter.ai.example/api/v1",
            "http://127.0.0.1:9/openrouter/api/v1",
            "openrouter",
        ] {
            assert!(!is_openrouter(no), "{no}");
        }
    }

    /// **`context` is read from a provider, and survives a model override**
    /// (#592). `with_model` rebuilds the provider field by field, so a new
    /// field left out of the rebuild would compile and be dropped for every
    /// agent with a model of its own.
    #[test]
    fn a_providers_context_is_read_and_kept_by_a_model_override() {
        let c: Config = toml::from_str(
            "[providers.own-ollama]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:11434/v1\"\nmodel = \"qwen3:4b\"\ncontext = 8192\n",
        )
        .unwrap();
        let p = c.provider("own-ollama").unwrap();
        let context = |p: &Provider| match p {
            Provider::OpenaiCompatible { context, .. } => *context,
            _ => None,
        };
        assert_eq!(context(p), Some(8192));
        assert_eq!(context(&p.with_model(Some("gemma4:4b"))), Some(8192));
        // Without it, a config reads as it did.
        let c: Config = toml::from_str(
            "[providers.or]\nkind = \"openai-compatible\"\n\
             base_url = \"https://openrouter.ai/api/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();
        assert_eq!(context(c.provider("or").unwrap()), None);
    }

    /// **A per-agent model override must not drop the token.** `with_model`
    /// rebuilds the provider field by field; filling the new field with `None`
    /// would compile and leave any agent with an override on the old copied
    /// credential -- the shared-refresh-token race, for exactly the agents
    /// someone had bothered to configure.
    #[test]
    fn a_model_override_keeps_the_claude_token() {
        let p: Provider = toml::from_str(
            "kind = \"claude-code\"\noauth_token_file = \"secrets/claude-oauth-token\"\n",
        )
        .expect("a claude-code provider with a token parses");
        match p.with_model(Some("claude-sonnet-5")) {
            Provider::ClaudeCode {
                model,
                oauth_token_file,
                ..
            } => {
                assert_eq!(model.as_deref(), Some("claude-sonnet-5"));
                assert_eq!(
                    oauth_token_file.as_deref(),
                    Some(std::path::Path::new("secrets/claude-oauth-token")),
                    "the override dropped the token"
                );
            }
            other => panic!("with_model changed the provider kind: {other:?}"),
        }
    }
    use super::*;

    const SAMPLE: &str = r#"
[agents]
"yuki/j2" = "openrouter"

[providers.local]
kind = "openai-compatible"
base_url = "http://localhost:11434/v1"
model = "qwen3"

[providers.openrouter]
kind = "openai-compatible"
base_url = "https://openrouter.ai/api/v1"
api_key = "sk-or-test"
model = "z-ai/glm-5.3-flash"

[providers.cc]
kind = "claude-code"
model = "claude-sonnet-5"
"#;

    fn parsed() -> Config {
        let c: Config = toml::from_str(SAMPLE).unwrap();
        c.validate().unwrap();
        c
    }

    /// **The example config turns the key proxy on** (#2181). `install.sh`
    /// copies it to a new install's `config.toml`, so a build from source gets
    /// `[proxy]` the way `vilago setup` writes it for the image.
    #[test]
    fn the_example_config_turns_the_key_proxy_on() {
        let c: Config = toml::from_str(include_str!("../../../deploy/config.toml.example"))
            .expect("the example config parses");
        assert!(c.proxy_on());
    }

    /// **`[work]` is read and checked** (#2256, D2): no section is
    /// `"slots"` (PR 5); each cap in its range; a taper is a span of local
    /// time, or `"none"`. **`at_once` and `[work.agents]` are refused**:
    /// every agent's cap is 3, and nobody sets it (the owner, 20 Dec 22:57).
    #[test]
    fn the_work_section_is_read_and_checked() {
        assert_eq!(parsed().work, None);
        let with = |w: &str| -> Result<Config> {
            let c: Config = toml::from_str(&format!("{SAMPLE}\n[work]\n{w}\n"))?;
            c.validate()?;
            Ok(c)
        };
        let c = with(
            "mode = \"slots\"\ninstall_at_once = 8\nlogin_at_once = 6\n\
             taper = \"02:00-03:45\"",
        )
        .unwrap();
        let w = c.work.unwrap();
        assert_eq!(w.mode, WorkMode::Slots);
        assert_eq!((w.install_at_once, w.login_at_once), (Some(8), Some(6)));
        assert_eq!(WorkSection::default().mode, WorkMode::Slots);
        assert_eq!(
            with("mode = \"per-chat\"\ntaper = \"none\"")
                .unwrap()
                .work
                .unwrap()
                .mode,
            WorkMode::PerChat
        );
        for bad in [
            "at_once = 3",
            "at_once = 2",
            "[work.agents]\nj1 = 1",
            "[work.agents]\n\"yuki/j1\" = 3",
            "install_at_once = 0",
            "install_at_once = 33",
            "login_at_once = 17",
            "taper = \"2:00-03:45\"",
            "taper = \"02:00-02:00\"",
            "taper = \"02:00\"",
            "mode = \"lanes\"",
            "at_onse = 2",
        ] {
            assert!(with(bad).is_err(), "{bad:?} was let through");
        }
        assert_eq!(taper_minutes("23:30-00:30").unwrap(), (1410, 30));
    }

    #[test]
    fn several_agents_can_be_on_several_providers_at_once() {
        // The requirement the single VILAGO_RUNTIME variable could not express:
        // one install, different providers, same room.
        let c = parsed();
        let (n, p) = (
            c.pinned(&InstanceKey::new("yuki", "j2")).unwrap(),
            c.provider("openrouter").unwrap(),
        );
        assert_eq!(n, "openrouter");
        assert!(
            matches!(p, Provider::OpenaiCompatible { model, .. } if model == "z-ai/glm-5.3-flash")
        );

        // Not listed, so the default -- a different provider, at the same time.
        let (n, p) = ("local", c.provider("local").unwrap());
        assert_eq!(n, "local");
        assert!(matches!(p, Provider::OpenaiCompatible { model, .. } if model == "qwen3"));
    }

    #[test]
    fn an_agent_assigned_a_provider_that_does_not_exist_is_refused_by_name() {
        // The alternative is that it silently takes its turns on the default
        // and looks like it is ignoring the setting.
        let s = SAMPLE.replace(r#""yuki/j2" = "openrouter""#, r#""yuki/j2" = "openrutter""#);
        let c: Config = toml::from_str(&s).unwrap();
        let e = c.validate().unwrap_err();
        let m = format!("{e:#}");
        assert!(m.contains("yuki/j2"), "{m}");
        assert!(m.contains("openrutter"), "{m}");
        assert!(m.contains("openrouter"), "the defined ones are listed: {m}");
    }

    /// **An Anthropic model on a reseller is a provider like any other** (Yuki,
    /// 2026-09-30: "on anthropic, don't block it at all"). The config check
    /// refused it from 2026-09-20 until then.
    #[test]
    fn an_anthropic_model_over_openrouter_is_accepted() {
        let c: Config = toml::from_str(
            "[providers.openrouter]\nkind = \"openai-compatible\"\n\
             base_url = \"https://openrouter.ai/api/v1\"\nmodel = \"anthropic/claude-sonnet-4.6\"\n",
        )
        .unwrap();
        c.validate().expect("accepted");
    }

    /// **`Config::load` reads and validates, and that is all** (#1641):
    /// whether anybody has a provider is `providers::load_config`'s, which
    /// every caller takes, so an install with none anywhere loads here.
    /// **Bugs go to the built-in public repo unless `[issues]` says
    /// otherwise** (#2078; Yuki's decision 1; public from launch, #487), and a
    /// repo that isn't `owner/name` stops the boot, naming it. An unknown
    /// field in the section is an error too.
    #[test]
    fn the_issue_repo_is_the_public_one_unless_issues_says_and_is_checked() {
        let home = vilago_core::test_support::scratch("config-issues");
        std::fs::write(home.join("config.toml"), "[providers]\n").unwrap();
        let c = Config::load(&home).unwrap();
        assert_eq!(c.issue_repo(), "vilago-hq/vilago");
        std::fs::write(
            home.join("config.toml"),
            "[providers]\n[issues]\nrepo = \"someone/their-fork\"\n",
        )
        .unwrap();
        assert_eq!(
            Config::load(&home).unwrap().issue_repo(),
            "someone/their-fork"
        );
        std::fs::write(
            home.join("config.toml"),
            "[providers]\n[issues]\nrepo = \"https://github.com/a/b\"\n",
        )
        .unwrap();
        let e = Config::load(&home).unwrap_err();
        assert!(format!("{e:#}").contains("isn't a GitHub repo"), "{e:#}");
        let e = toml::from_str::<Config>("[issues]\nrepoo = \"a/b\"\n").unwrap_err();
        assert!(format!("{e}").contains("repoo"), "{e}");
    }

    #[test]
    fn config_load_alone_does_not_ask_who_has_a_provider() {
        let home = vilago_core::test_support::scratch("config-load-alone");
        std::fs::write(home.join("config.toml"), "[providers]\n").unwrap();
        let c = Config::load(&home).expect("parsed and valid");
        assert!(c.providers.is_empty());
    }

    #[test]
    fn a_misspelled_field_is_an_error_naming_it_rather_than_a_different_provider() {
        // deny_unknown_fields plus an explicit `kind` tag. Guessing the kind
        // from which fields are present would turn a typo into a provider of
        // the wrong sort.
        let s = r#"
[providers.x]
kind = "openai-compatible"
base_url = "http://h/v1"
modle = "typo"
"#;
        let e = toml::from_str::<Config>(s).unwrap_err();
        assert!(format!("{e}").contains("modle"), "{e}");
    }

    #[test]
    fn a_provider_description_never_contains_the_key() {
        // It goes in the boot log.
        let c = parsed();
        let p = c.provider("openrouter").unwrap();
        let d = p.describe();
        assert!(!d.contains("sk-or-test"), "{d}");
        assert!(d.contains("openrouter.ai"), "{d}");
    }

    #[test]
    fn a_local_provider_reports_that_it_has_no_key() {
        let c = parsed();
        let p = c.provider("local").unwrap();
        assert!(p.describe().contains("no API key"), "{}", p.describe());
    }

    #[test]
    fn a_bare_agent_name_covers_every_humans_copy_and_an_instance_overrides_it() {
        // An instance is ONE HUMAN'S copy of a definition, so both forms are
        // needed: "every j2 on the cheap model" should not become a line per
        // human that has to be added again at each onboarding, and "everyone's
        // j2 except mine" has to stay expressible.
        let s = r#"
[agents]
j2 = "local"
"dana/j2" = "openrouter"

[providers.local]
kind = "openai-compatible"
base_url = "http://localhost:11434/v1"
model = "qwen3"

[providers.openrouter]
kind = "openai-compatible"
base_url = "https://openrouter.ai/api/v1"
api_key = "k"
model = "z-ai/glm-5.3-flash"
"#;
        let c: Config = toml::from_str(s).unwrap();
        c.validate().unwrap();
        assert_eq!(c.pinned(&InstanceKey::new("yuki", "j2")).unwrap(), "local");
        assert_eq!(
            c.pinned(&InstanceKey::new("dana", "j2")).unwrap(),
            "openrouter",
            "the instance-specific entry beats the bare name"
        );
        assert_eq!(
            c.pinned(&InstanceKey::new("yuki", "j1")),
            None,
            "unpinned is None -- what it runs on is the harness's to remember, not \
             a default to fall through to"
        );
    }

    fn tmp() -> PathBuf {
        let d = vilago_core::test_support::scratch("vilagokey");
        std::fs::create_dir_all(d.join("secrets")).unwrap();
        d
    }

    fn routed(extra: &str) -> Config {
        let s = format!(
            "[providers.p]\nkind = \"openai-compatible\"\n\
             base_url = \"http://h/v1\"\nmodel = \"m\"\n{extra}"
        );
        toml::from_str(&s).unwrap()
    }

    /// **Two people writing the same line must not share a key** — #119.
    ///
    /// `api_key_file = "credentials/openrouter"` means *mine* when it is in
    /// `h/<human>/providers.toml`, and the base is what makes that true. Read
    /// against `$VILAGO_HOME` instead, both people would resolve to one file —
    /// and the symptom would not be an error, it would be one person's
    /// subscription quietly billed for another's turns.
    #[test]
    fn one_relative_path_in_two_peoples_files_is_two_different_keys() {
        let home = tmp();
        for (who, key) in [("yuki", "sk-yuki"), ("sam", "sk-sam")] {
            let dir = Config::person_dir(&home, who);
            std::fs::create_dir_all(dir.join("credentials")).unwrap();
            std::fs::write(dir.join("credentials/openrouter"), key).unwrap();
            std::fs::write(
                Config::person_path(&home, who),
                "[providers.p]\nkind = \"openai-compatible\"\n\
                 base_url = \"http://h/v1\"\nmodel = \"m\"\n\
                 api_key_file = \"credentials/openrouter\"\n",
            )
            .unwrap();
        }

        let yukis = Config::of_person(&home, "yuki").unwrap().expect("yuki's");
        let sams = Config::of_person(&home, "sam").unwrap().expect("sam's");
        let read = |c: &Config, who: &str| {
            c.provider("p")
                .unwrap()
                .api_key(&Config::person_dir(&home, who))
                .unwrap()
                .unwrap()
        };
        assert_eq!(read(&yukis, "yuki"), "sk-yuki");
        assert_eq!(read(&sams, "sam"), "sk-sam");
    }

    /// Nobody has one of these today, so the ordinary answer must be "none"
    /// rather than an error — that is what makes the person-first lookup free
    /// to add before anybody uses it.
    #[test]
    fn a_person_with_no_providers_of_their_own_is_not_an_error() {
        let home = tmp();
        assert!(Config::of_person(&home, "nobody").unwrap().is_none());
    }

    /// A person's file is still validated. A broken one must name itself rather
    /// than silently falling through to the install's, which would run their
    /// agents on somebody else's provider without saying so.
    #[test]
    fn a_broken_file_of_a_persons_own_is_reported_not_skipped() {
        let home = tmp();
        std::fs::create_dir_all(Config::person_dir(&home, "yuki")).unwrap();
        std::fs::write(Config::person_path(&home, "yuki"), "this is not toml {{{").unwrap();
        let e = Config::of_person(&home, "yuki").unwrap_err().to_string();
        assert!(e.contains("providers.toml"), "{e}");
    }

    #[test]
    fn a_key_file_is_read_relative_to_the_data_directory() {
        let home = tmp();
        std::fs::write(home.join("secrets/openrouter"), "sk-or-v1-abc\n").unwrap();
        let c = routed("api_key_file = \"secrets/openrouter\"");
        let p = c.provider("p").unwrap();
        assert_eq!(p.api_key(&home).unwrap().as_deref(), Some("sk-or-v1-abc"));
    }

    #[test]
    fn a_trailing_newline_is_trimmed_off_the_key() {
        // A file written by `echo` or an editor ends with one, and a bearer
        // token containing a newline comes back as an authentication error that
        // says nothing about why.
        let home = tmp();
        std::fs::write(home.join("secrets/k"), "  sk-or-v1-xyz \n\n").unwrap();
        let c = routed("api_key_file = \"secrets/k\"");
        let p = c.provider("p").unwrap();
        assert_eq!(p.api_key(&home).unwrap().as_deref(), Some("sk-or-v1-xyz"));
    }

    #[test]
    fn setting_both_a_key_and_a_key_file_is_refused_rather_than_ranked() {
        // A precedence rule nobody would remember, whose wrong guess is a key
        // sent to a provider that bills the wrong account.
        let home = tmp();
        std::fs::write(home.join("secrets/k"), "sk-b").unwrap();
        let c = routed("api_key = \"sk-a\"\napi_key_file = \"secrets/k\"");
        let p = c.provider("p").unwrap();
        let m = format!("{:#}", p.api_key(&home).unwrap_err());
        assert!(m.contains("use one"), "{m}");
        assert!(
            !m.contains("sk-a") && !m.contains("sk-b"),
            "never quote it: {m}"
        );
    }

    #[test]
    fn a_missing_or_empty_key_file_names_the_path_and_not_the_key() {
        let home = tmp();
        let c = routed("api_key_file = \"secrets/absent\"");
        let p = c.provider("p").unwrap();
        let m = format!("{:#}", p.api_key(&home).unwrap_err());
        assert!(m.contains("secrets/absent"), "{m}");

        std::fs::write(home.join("secrets/blank"), "\n  \n").unwrap();
        let c = routed("api_key_file = \"secrets/blank\"");
        let p = c.provider("p").unwrap();
        let m = format!("{:#}", p.api_key(&home).unwrap_err());
        assert!(m.contains("is empty"), "{m}");
    }

    #[test]
    fn the_boot_line_says_where_the_key_came_from_and_never_what_it_is() {
        let c = routed("api_key_file = \"secrets/openrouter\"");
        let p = c.provider("p").unwrap();
        let d = p.describe();
        assert!(d.contains("key from secrets/openrouter"), "{d}");
        assert!(!d.contains("sk-"), "{d}");
    }

    #[test]
    fn a_spawned_provider_has_no_api_key_to_resolve() {
        for kind in ["claude-code", "codex"] {
            let c: Config = toml::from_str(&format!("[providers.c]\nkind = \"{kind}\"\n")).unwrap();
            let p = c.provider("c").unwrap();
            assert!(p.api_key(Path::new("/nonexistent")).unwrap().is_none());
        }
    }

    /// **The spelling of the tag, and that all three fields are optional.**
    ///
    /// `Provider` is a tagged enum with `deny_unknown_fields`, so a binary
    /// whose enum lacks this variant refuses to parse the WHOLE file at boot
    /// -- not just the block. MEASURED 2026-09-19, the expensive way: a live
    /// `~/.vilago/config.toml` was given `kind = "codex"` while this branch
    /// was unmerged, so any binary built from `main` would have failed to
    /// start. The config was reverted; this test is what would have made the
    /// spelling a compile-time fact before a live file depended on it.
    #[test]
    fn a_codex_block_parses_bare_and_with_every_field() {
        let bare: Config = toml::from_str("[providers.c]\nkind = \"codex\"\n").unwrap();
        assert!(matches!(
            bare.provider("c").unwrap(),
            Provider::Codex {
                model: None,
                bin: None,
                credentials: None
            }
        ));

        let full: Config = toml::from_str(
            "[providers.c]\nkind = \"codex\"\nmodel = \"gpt-5.6-luna\"\n\
             bin = \"/opt/codex\"\ncredentials = \"/home/j/.codex/auth.json\"\n",
        )
        .unwrap();
        let Provider::Codex { model, bin, .. } = full.provider("c").unwrap() else {
            panic!("expected a codex provider");
        };
        assert_eq!(model.as_deref(), Some("gpt-5.6-luna"));
        assert_eq!(bin.as_deref(), Some(Path::new("/opt/codex")));
        assert!(full
            .provider("c")
            .unwrap()
            .describe()
            .starts_with("codex, spawned"));
    }
}

#[cfg(test)]
mod toolchain_paths {
    use super::*;

    fn with(body: &str) -> Result<Config> {
        let c: Config = toml::from_str(body)?;
        c.validate()?;
        Ok(c)
    }

    const PROVIDER: &str = r#"
[providers.p]
kind = "openai-compatible"
base_url = "http://localhost:1/v1"
model = "m"
"#;

    #[test]
    fn no_toolchains_is_valid_because_usr_is_granted_already() {
        let c = with(PROVIDER).unwrap();
        assert!(c.toolchains.is_empty());
    }

    #[test]
    fn a_toolchain_that_is_not_there_is_refused_by_name() {
        // The grant itself is existence-guarded, so a misspelled path would
        // otherwise do nothing at all and `go` would still be missing with no
        // indication why. The operator wrote it down expecting it to work.
        let e = with(&format!(
            "toolchains = [\"/no/such/toolchain/here\"]\n{PROVIDER}"
        ))
        .unwrap_err();
        let m = format!("{e:#}");
        assert!(m.contains("/no/such/toolchain/here"), "{m}");
        assert!(m.contains("ROOT"), "the message must say what to give: {m}");
    }

    #[test]
    fn a_file_is_refused_the_same_way_a_missing_path_is() {
        // A likely typo is naming the executable rather than the root.
        let f = vilago_core::test_support::scratch_root()
            .join(format!("vilago-tc-file-{}", std::process::id()));
        std::fs::write(&f, "x").unwrap();
        let e = with(&format!("toolchains = [\"{}\"]\n{PROVIDER}", f.display())).unwrap_err();
        assert!(format!("{e:#}").contains("not a directory"));
    }

    #[test]
    fn a_real_directory_is_accepted() {
        let d = vilago_core::test_support::scratch_root();
        let c = with(&format!("toolchains = [\"{}\"]\n{PROVIDER}", d.display())).unwrap();
        assert_eq!(c.toolchains.len(), 1);
    }
}

/// **What a provider does with the key it was configured with.**
///
/// `Secret`'s own redaction is tested in `vilago-core`; these are the two
/// things only this file can say — that a `Config` parsed from real TOML is
/// covered, and that redacting it did not break sending it.
#[cfg(test)]
mod the_key_a_provider_was_given {
    use super::*;

    const KEY: &str = "sk-do-not-print-me-0123456789";

    fn with_key(v: &str) -> Config {
        toml::from_str(&format!(
            "[providers.p]\nkind = \"openai-compatible\"\n\
             base_url = \"http://x/v1\"\napi_key = \"{v}\"\nmodel = \"m\"\n"
        ))
        .unwrap()
    }

    /// The whole config, which is the widest thing anybody is likely to
    /// format: `Config` derives `Debug` and holds a map of providers.
    #[test]
    fn debugging_a_parsed_config_does_not_print_the_key() {
        let shown = format!("{:?}", with_key(KEY));
        assert!(!shown.contains(KEY), "a key reached a formatter: {shown}");
        // Positive controls: without these this passes against a `Debug` that
        // printed nothing, or a provider that failed to parse at all.
        assert!(
            shown.contains("x/v1"),
            "the rest of the provider must still be debuggable: {shown}"
        );
        assert!(
            shown.contains("redacted"),
            "and a present key must not look absent: {shown}"
        );
    }

    /// **And it still reaches the one caller that needs it.** A redaction that
    /// also broke sending the key would satisfy every assertion above.
    #[test]
    fn the_key_still_reaches_the_caller_that_sends_it() {
        let c = with_key(KEY);
        let got = c
            .provider("p")
            .expect("it is defined")
            .api_key(Path::new("/nonexistent"))
            .expect("an inline key needs no file");
        assert_eq!(got.as_deref(), Some(KEY));
    }

    /// **`api_key = ""` is absent, not a blank bearer token.** The field's doc
    /// said so before the code did: an empty token is rejected by some servers
    /// and ignored by others, so it is left off rather than sent. The
    /// `api_key_file` branch already refused an empty file; this one returned
    /// `Some("")` and sent `Authorization: Bearer ` with nothing after it.
    #[test]
    fn an_empty_inline_key_is_treated_as_no_key() {
        let c = with_key("");
        let got = c
            .provider("p")
            .expect("it is defined")
            .api_key(Path::new("/nonexistent"))
            .expect("an empty inline key is not an error");
        assert_eq!(got, None, "a blank key must not be sent as one");
    }

    /// The other half, so the rule above cannot be satisfied by returning
    /// `None` for everything.
    #[test]
    fn a_real_inline_key_is_still_returned() {
        let c = with_key(KEY);
        assert!(c
            .provider("p")
            .unwrap()
            .api_key(Path::new("/nonexistent"))
            .unwrap()
            .is_some());
    }
}

/// [`write_private`] is what stands between a crash and a `config.toml` the
/// harness will not parse — which is not a failed service but a restart loop
/// reading as `active (auto-restart)`.
#[cfg(test)]
mod writing_safely {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        vilago_core::test_support::scratch(&format!("vilago-wp-{tag}"))
    }

    #[cfg(unix)]
    fn mode_of(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn the_contents_arrive_and_the_mode_is_600() {
        let d = scratch("ok");
        let f = d.join("config.toml");
        // Surrounding whitespace on purpose: the documented behaviour is
        // `contents.trim()` plus exactly one newline, and a caller reading the
        // signature alone would expect the bytes back unchanged.
        write_private(&f, "\n[providers.x]\nkind = \"codex\"\n\n\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(&f).unwrap(),
            "[providers.x]\nkind = \"codex\"\n",
            "trimmed, with exactly one trailing newline"
        );
        #[cfg(unix)]
        assert_eq!(mode_of(&f), 0o600, "and it is readable only by its owner");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **A file that was already there with a looser mode does not keep it.**
    /// MEASURED 2026-09-19 on `base`: a `config.toml` written under a 022
    /// umask was left 644, and every boot afterwards warned about it.
    ///
    /// The rename is what does this, not a chmod afterwards: the old file is
    /// replaced inode and all, and the mode that lands is the temp file's. So
    /// this test also fails if `write_private` ever stops going through a
    /// rename -- which is the point of it, the looser mode being the visible
    /// consequence rather than the mechanism.
    #[test]
    fn an_existing_looser_mode_does_not_survive_the_write() {
        let d = scratch("mode");
        let f = d.join("config.toml");
        std::fs::write(&f, "old").unwrap();
        set_mode(&f, 0o644).unwrap();
        #[cfg(unix)]
        assert_eq!(mode_of(&f), 0o644, "the fixture is actually loose");
        write_private(&f, "new").unwrap();
        #[cfg(unix)]
        assert_eq!(mode_of(&f), 0o600);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **A failed write leaves the old file intact and no temp file behind.**
    ///
    /// This is the whole reason for the temp-and-rename, and it is what a
    /// plain `fs::write` does not give: that truncates in place, so a crash
    /// mid-write leaves a `config.toml` the harness refuses to parse.
    ///
    /// **It fails at `open`, so it does not reach the cleanup.** The
    /// directory is read-only, no temp file is ever created, and "nothing
    /// left behind" is true here without anything removing anything.
    /// `a_failed_rename_leaves_nothing_behind` is the one that gets a temp
    /// file created first.
    /// The failure the other test does NOT reach: `a_failed_write_...` makes
    /// the DIRECTORY read-only, so `open` fails and no temp file is ever
    /// created -- the cleanup line is never executed and "nothing left behind"
    /// is vacuously true. Here the write succeeds and the RENAME fails.
    #[test]
    fn a_failed_rename_leaves_nothing_behind() {
        let d = scratch("rename");
        // A directory where the file should go: the write and the chmod both
        // succeed, and `rename(file, dir)` is what fails.
        let f = d.join("config.toml");
        std::fs::create_dir(&f).unwrap();
        let err = write_private(&f, "the replacement").unwrap_err();
        assert!(format!("{err:#}").contains("config.toml"), "{err:#}");
        let left: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "a temp file was left behind: {left:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_write_does_not_touch_what_was_there() {
        let d = scratch("fail");
        let f = d.join("config.toml");
        write_private(&f, "the good config").unwrap();
        // The directory is what a temp file has to be created in, so a
        // read-only directory is how the write is made to fail without
        // touching the target.
        set_mode(&d, 0o500).unwrap();
        let err = write_private(&f, "the replacement").unwrap_err();
        set_mode(&d, 0o700).unwrap();
        assert!(
            format!("{err:#}").contains("config.toml"),
            "the error names the file: {err:#}"
        );
        assert_eq!(
            std::fs::read_to_string(&f).unwrap(),
            "the good config\n",
            "the file that was there is untouched"
        );
        let left: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "no temp file was left behind: {left:?}");
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod a_borrowed_key_stays_at_its_address {
    use super::*;

    /// `[images]` and `[realtime]`, both borrowing provider `or`'s key, each at
    /// its own address.
    fn cfg(provider: &str, images: &str, realtime: &str) -> Config {
        toml::from_str(&format!(
            "[providers.or]\nkind = \"openai-compatible\"\nbase_url = \"{provider}\"\n\
             api_key_file = \"secrets/or\"\nmodel = \"m\"\n\n\
             [images]\nkey_from = \"or\"\nbase_url = \"{images}\"\n\n\
             [realtime]\nkey_from = \"or\"\nbase_url = \"{realtime}\"\n"
        ))
        .unwrap()
    }

    /// **A borrowed key is read only for its provider's own address** (#508),
    /// for `[images]` and `[realtime]` alike, whichever address changed after
    /// `key_from` was written; the refusal names both addresses. The same
    /// address written differently -- case, a trailing `/` -- is still the same.
    #[test]
    fn a_key_from_is_refused_for_another_address() {
        let home = vilago_core::test_support::scratch("vilago-key-from-address");
        std::fs::create_dir_all(home.join("secrets")).unwrap();
        std::fs::write(home.join("secrets/or"), "sk-or-test\n").unwrap();
        let here = "https://openrouter.ai/api/v1";

        let same = cfg(here, "HTTPS://openrouter.ai/api/v1/", here);
        assert!(same.image_client(&home).unwrap().is_some());
        assert_eq!(same.realtime_vendor(&home).unwrap().1, "sk-or-test");

        // The provider moved after `key_from` was written ...
        let moved = cfg("https://api.example.test/v1", here, here);
        for e in [
            format!("{:#}", moved.image_client(&home).unwrap_err()),
            format!("{:#}", moved.realtime_vendor(&home).unwrap_err()),
        ] {
            assert!(
                e.contains("would send provider \"or\"'s key to https://openrouter.ai/api/v1")
                    && e.contains("sends it to https://api.example.test/v1"),
                "{e}"
            );
        }

        // ... or the section did.
        let pointed = cfg(
            here,
            "https://images.example.test/v1",
            "https://api.openai.com/v1",
        );
        let e = format!("{:#}", pointed.image_client(&home).unwrap_err());
        assert!(e.contains("key to https://images.example.test/v1"), "{e}");
        let e = format!("{:#}", pointed.realtime_vendor(&home).unwrap_err());
        assert!(e.contains("key to https://api.openai.com/v1"), "{e}");
        assert!(!e.contains("sk-or-test"), "the key is in the refusal: {e}");
    }
}

#[cfg(test)]
mod the_call_backend {
    use super::*;

    #[test]
    fn live_unknown_backend_is_refused_by_name_at_load() {
        let e = toml::from_str::<Config>(
            "[providers]\n[realtime]\nbackend = 'opneai-live'\nmodel = 'gpt-live-1.2'",
        )
        .expect_err("an unknown backend must not silently select either protocol");
        assert!(e.message().contains("opneai-live"), "{e}");
    }

    /// Both the call backend and the delegation model load.
    #[test]
    fn a_config_naming_the_call_backend_loads() {
        let c: Config = toml::from_str(
            "[providers]\n[realtime]\napi_key_file = \"secrets/openai\"\nmodel = \"gpt-live-1.2\"\n\
             backend = \"openai-live\"\nbackend_model = \"gpt-6-luna\"\n",
        )
        .expect("a [realtime] with backend and backend_model loads");
        let r = c.realtime.expect("its [realtime]");
        assert_eq!(r.backend, Some(vilago_core::calls::CallBackend::OpenaiLive));
        assert_eq!(r.backend_model.as_deref(), Some("gpt-6-luna"));
        assert_eq!(r.model, "gpt-live-1.2");
    }

    /// **Absent, as every config written so far has them**: nothing is
    /// filled in, so nothing is written back.
    #[test]
    fn a_config_without_them_reads_as_before() {
        let c: Config =
            toml::from_str("[providers]\n[realtime]\napi_key_file = \"secrets/openai\"\n").unwrap();
        let r = c.realtime.unwrap();
        assert_eq!((r.backend, r.backend_model), (None, None));
        assert_eq!(r.model, "gpt-live-1.2");
    }

    /// **Still strict about anything else** in `[realtime]`: a typo is
    /// refused, not ignored.
    #[test]
    fn an_unknown_key_in_realtime_is_still_refused() {
        let e = toml::from_str::<Config>("[providers]\n[realtime]\nbakend = \"openai-live\"\n")
            .map(|_| ())
            .expect_err("a typo is refused");
        assert!(format!("{e}").contains("bakend"), "{e}");
    }
}
