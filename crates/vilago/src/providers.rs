//! **What one person's agents may run on** (#339): the install's providers,
//! the person's own, and the ones the person added from chat.
//!
//! Three files, each written by somebody different:
//!
//! - `config.toml` -- the operator's, for everybody;
//! - `h/<person>/providers.toml` -- the operator's, for one person;
//! - `providers.jsonl` -- the harness's, for one person: a provider added
//!   from chat (#340). The harness never writes `config.toml` ("that file is
//!   the operator's; this one is the harness's", `installs.rs`), which is why
//!   this third file exists.
//!
//! [`Choices::for_person`] merges the three, and it is what every place a
//! provider is chosen or offered reads: `provider_for`, the list the
//! `create_agent` and `edit_agent` tools check (`tool_wiring`), the harness's
//! own checks when it places or switches an agent, and `vilago config check`.
//! So a provider one person added is never offered to, or resolved for,
//! another person's agent (D4d and D4e of the second-person design: a person
//! authorizes a provider for themselves, not to lend it).
//!
//! **A name clash goes to the operator's files.** The person's own file wins
//! over `config.toml`, as it always has, and both win over a provider added
//! from chat. A chat provider shadowed that way is not used, and
//! [`Choices::unused`] says so -- `config check` prints it.

use crate::state::State;
use crate::turn::under_base;
use anyhow::{bail, Context as _, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use vilago_core::InstanceKey;

use crate::config;

/// The store, in the harness home.
pub(crate) const FILE: &str = "providers.jsonl";

/// **A provider added from chat.** Two kinds:
///
/// - `openai-compatible`, what the key card makes: an API speaking OpenAI
///   Chat Completions, with its key in a file of its own, never inline -- or,
///   for an Ollama the person runs, no key at all;
/// - `claude-code` (#794): the Claude CLI on the person's own subscription,
///   with the token `claude setup-token` printed in a file of its own.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Added {
    pub(crate) kind: String,
    /// Empty for `claude-code`, which has none, and then left out of the
    /// line. Every line written before #794 carries one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) base_url: String,
    pub(crate) model: String,
    /// Decode when loading this person's calls. Rejecting a provider line
    /// during replay would skip it and silently revive an older backend.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) backend: Option<serde_json::Value>,
    /// **Reached with no key** (#437): an Ollama the person runs, added by
    /// its address. No key file is written or read for it. Left out of the
    /// line when false, so every line written before it reads as it did.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) keyless: bool,
    /// **The model's window, where the server's list gives none** (#592):
    /// see `Provider::OpenaiCompatible`'s `context`. `Option` with
    /// `serde(default)`, so a line written before it -- or one carrying a
    /// present `null` -- reads as `None`, and left out of a line when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) context: Option<u32>,
}

/// **Pictures from a key added from chat** (#407): an image client for the
/// first of `person`'s providers added from chat whose kind makes pictures,
/// at that provider's own address, with its key and the image module's
/// default model for that address -- the provider's chat model draws
/// nothing. `Ok(None)` when they have none.
///
/// The person's choice in Setup wins. Without it, or if that key has
/// gone, use the first remaining key in `keycards::PICTURES_FROM` (#2219).
///
/// MEASURED on base, 2026-09-27: Yuki added OpenRouter from the card at 10:40,
/// asked j1 for a picture at 10:49, and `generate_image` said no image model
/// was configured, because it read only config.toml's `[images]`.
pub(crate) fn image_client_from_chat(
    home: &Path,
    person: &vilago_core::HumanId,
) -> Result<Option<vilago_core::imagegen::Client>> {
    let theirs = ChatProviders::open(home).of(person)?;
    let Some(k) = drawing_key(home, person, &theirs) else {
        return Ok(None);
    };
    let name = k.name_for(person);
    let key = media_key(home, person, k)?;
    Ok(Some(vilago_core::imagegen::Client::new(
        theirs[&name].base_url.clone(),
        key,
        None,
    )))
}

/// Only a saved OpenAI key reports picture and voice results (#2261).
/// Attach the owner at selection time, so fallback to an install key
/// cannot update the person's entry. A replacement while the request is
/// out is covered by the same start time check as a chat turn.
pub(crate) fn media_key(
    home: &Path,
    person: &vilago_core::HumanId,
    kind: &vilago_core::keycards::ProviderKind,
) -> Result<vilago_core::openai_key::Key> {
    use crate::health::{record, Outcome, Whose};
    let name = kind.name_for(person);
    let began = vilago_core::now();
    let key = crate::config::key_in(home, &key_file(person, &name))?;
    let key = vilago_core::openai_key::Key::from(key);
    if kind.kind != "openai" {
        return Ok(key);
    }
    let home = home.to_path_buf();
    let person = person.clone();
    Ok(key.observing(move |answer| {
        let outcome = match answer {
            Ok(()) => Outcome::Accepted,
            Err(why) => Outcome::Refused(why.to_string()),
        };
        record(
            &home,
            Whose::Person(&person),
            &name,
            began,
            vilago_core::now(),
            &outcome,
        );
    }))
}

/// The person's own picture keys, preferred first, then in default order.
/// Both the provider entry and its key file must still exist. The card can
/// name a kind only, never a provider address or another person's key.
fn picture_keys(
    home: &Path,
    person: &vilago_core::HumanId,
    theirs: &BTreeMap<String, Added>,
    preferred: impl FnOnce() -> Option<String>,
) -> Vec<&'static vilago_core::keycards::ProviderKind> {
    let mut keys: Vec<_> = vilago_core::keycards::picture_kinds()
        .filter(|k| {
            let name = k.name_for(person);
            theirs.contains_key(&name) && home.join(key_file(person, &name)).is_file()
        })
        .collect();
    if keys.len() > 1 {
        let from = preferred();
        keys.sort_by_key(|k| Some(k.kind) != from.as_deref());
    }
    keys
}

fn drawing_key(
    home: &Path,
    person: &vilago_core::HumanId,
    theirs: &BTreeMap<String, Added>,
) -> Option<&'static vilago_core::keycards::ProviderKind> {
    picture_keys(home, person, theirs, || {
        crate::agentcard::picture_preference(home, person)
    })
    .into_iter()
    .next()
}

/// Setup offers a choice only when more than one key can draw.
pub(crate) fn picture_choice(
    home: &Path,
    person: &vilago_core::HumanId,
    preferred: Option<&str>,
) -> Option<&'static str> {
    let theirs = ChatProviders::open(home).of(person).ok()?;
    let keys = picture_keys(home, person, &theirs, || preferred.map(str::to_owned));
    (keys.len() > 1).then(|| keys[0].kind)
}

/// Which key to name in the message after a key is added.
pub(crate) fn picture_kind_of(
    home: &Path,
    person: &vilago_core::HumanId,
) -> Option<&'static vilago_core::keycards::ProviderKind> {
    let theirs = ChatProviders::open(home).of(person).ok()?;
    drawing_key(home, person, &theirs)
}

/// **The install's `config.toml`, as every turn and command reads it**
/// (#837, #1641): [`config::Config::load`], which parses and validates.
///
/// **No providers anywhere is an install too** (#2123, Yuki 2026-12-01): a
/// first run with no AI, whose person chooses one in Setup after joining.
/// It was refused here (#837) when nobody had one, which stopped the
/// harness; now each agent's turn stops before any model with
/// [`NothingToRunOn`], and its person is told once per chat to choose one in
/// Setup. A file with no `[providers]` at all still doesn't parse.
pub(crate) fn load_config(home: &Path) -> Result<config::Config> {
    config::Config::load(home)
}

/// **Nothing at all to run on** (#837, #2123): config.toml defines no
/// providers, and the agent's person has added none of their own. A turn
/// stops on it before any model is asked, and its person is told to choose
/// one in the Vilago app's Setup (`turn_failed`).
#[derive(Debug)]
pub(crate) struct NothingToRunOn {
    pub(crate) key: InstanceKey,
}

impl std::fmt::Display for NothingToRunOn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} has nothing to run on: config.toml defines no providers, and {} has not \
             added one of their own. They choose one in the Vilago app's Setup, or the operator \
             adds one in config.toml.",
            self.key, self.key.human.0
        )
    }
}

impl std::error::Error for NothingToRunOn {}

/// **Whether `human` has nothing at all to run on** (#2123): what
/// [`provider_for`] refuses with [`NothingToRunOn`], asked without choosing.
pub(crate) fn nothing_to_run_on(
    home: &Path,
    cfg: &config::Config,
    human: &vilago_core::HumanId,
) -> Result<bool> {
    Ok(Choices::for_person(home, cfg, human)?
        .each()
        .next()
        .is_none())
}

/// **The rows step's own model, when `[rows]` says one and this turn is
/// one it applies to** (#544): the provider's name, address, key and the
/// model. `None` -- the agent's own model, as always -- for any other
/// phase, with no `[rows]`, for an agent on a spawned CLI (whose rows step
/// keeps a session there), and for an agent on a person's own provider,
/// whose rows the install does not pay for.
pub(crate) fn rows_model_for(
    cfg: &config::Config,
    phase: &crate::Phase,
    agent_on: &crate::providers::Chosen,
    home: &Path,
) -> Result<Option<config::RowsRoute>> {
    let (Some(r), crate::Phase::Rows) = (&cfg.rows, phase) else {
        return Ok(None);
    };
    // `is_routed`, not a match on today's one routed variant: its doc says
    // why a wildcard here would send a future routed provider down the
    // spawned arm with nothing failing to compile (#586).
    if agent_on.paid_by.is_some() || !agent_on.provider.is_routed() {
        return Ok(None);
    }
    let Some(
        p @ config::Provider::OpenaiCompatible {
            base_url, context, ..
        },
    ) = cfg.providers.get(&r.provider)
    else {
        // `validate` refused this at load; said again rather than panicking.
        bail!(
            "[rows] provider {:?} is not an OpenAI-compatible provider",
            r.provider
        );
    };
    Ok(Some(config::RowsRoute {
        provider: r.provider.clone(),
        base_url: base_url.clone(),
        api_key: p.api_key(home)?,
        model: r.model.clone(),
        context: *context,
    }))
}

/// **Whether anybody has a provider of their own** (#837): one added from
/// chat, or a providers.toml under `h/<person>/` that defines one. What lets
/// an install's config.toml define none.
///
/// **What will not read is not theirs, and is not an error here** (review of
/// #858). This ran inside [`load_config`], every turn, whenever `[providers]`
/// was empty, and a `?` on one person's malformed providers.toml refused the
/// whole load -- every agent of every person stopped for one person's typo.
/// Since #2123 it's `config check`'s: an install where nobody has one is a
/// first run with no AI, not a finding.
/// It is said on stderr; that person's own turns fail on it through
/// `Choices::for_person`, and `config check` lists it (`check_lines`).
pub(crate) fn anyone_has_their_own(home: &Path) -> bool {
    match ChatProviders::open(home).current() {
        Ok(all) if all.values().any(|theirs| !theirs.is_empty()) => return true,
        Ok(_) => {}
        Err(e) => eprintln!("vilago: providers added from chat cannot be read: {e:#}"),
    }
    let Ok(people) = std::fs::read_dir(home.join("h")) else {
        return false;
    };
    for p in people.flatten() {
        let name = p.file_name().to_string_lossy().into_owned();
        match config::Config::of_person(home, &name) {
            Ok(Some(c)) if !c.providers.is_empty() => return true,
            Ok(_) => {}
            Err(e) => eprintln!("vilago: {name}'s providers.toml does not count: {e:#}"),
        }
    }
    false
}

/// **The install's providers of a card's kind** (#837): config.toml's, at the
/// kind's own address. What a person adding their own of the same kind is
/// told sits beside it.
pub(crate) fn install_of_kind(
    cfg: &config::Config,
    kind: &vilago_core::keycards::ProviderKind,
) -> Vec<String> {
    let at = |u: &str| u.trim_end_matches('/').to_ascii_lowercase();
    if kind.base_url.is_empty() {
        return Vec::new();
    }
    cfg.providers
        .iter()
        .filter(|(_, p)| match p {
            config::Provider::OpenaiCompatible { base_url, .. } => {
                at(base_url) == at(kind.base_url)
            }
            _ => false,
        })
        .map(|(n, _)| n.clone())
        .collect()
}

/// The first saved provider that answers calls, and its key kind
/// (#416). Validate its protocol before trying to read the key.
pub(crate) fn realtime_from_chat(
    home: &Path,
    person: &vilago_core::HumanId,
) -> Result<Option<(Added, &'static vilago_core::keycards::ProviderKind)>> {
    let theirs = ChatProviders::open(home).of(person)?;
    for k in vilago_core::keycards::PROVIDER_KINDS
        .iter()
        .filter(|k| k.answers_calls)
    {
        let name = k.name_for(person);
        let Some(added) = theirs.get(&name) else {
            continue;
        };
        return Ok(Some((added.clone(), k)));
    }
    Ok(None)
}

/// The kind of `person`'s provider `name`, when it is one a card adds that
/// agents do not run on -- OpenAI's, for calls (#416) and pictures (#2219).
fn not_for_agents(
    person: &vilago_core::HumanId,
    name: &str,
) -> Option<&'static vilago_core::keycards::ProviderKind> {
    vilago_core::keycards::PROVIDER_KINDS
        .iter()
        .find(|k| !k.runs_agents && k.name_for(person) == name)
}

/// **Where a provider added from chat keeps its key**: `secrets/<person>-<name>`
/// under the harness home -- an API key, a `claude-code` provider's token, or a
/// `codex` provider's login (#986).
/// Derived, never stored or taken from a caller, so no entry can name another
/// person's key.
pub(crate) fn key_file(person: &vilago_core::HumanId, name: &str) -> PathBuf {
    PathBuf::from("secrets").join(format!("{}-{name}", person.0))
}

impl Added {
    pub(crate) fn call_backend(&self) -> Result<vilago_core::calls::CallBackend> {
        let configured = self
            .backend
            .clone()
            .map(serde_json::from_value)
            .transpose()
            .context("unknown call backend")?;
        Ok(vilago_core::calls::CallBackend::select(
            configured,
            &self.model,
        ))
    }

    /// **A `claude-code` provider on `model`** (#794), its token at
    /// [`key_file`].
    pub(crate) fn claude(model: &str) -> Added {
        Added {
            kind: "claude-code".into(),
            base_url: String::new(),
            model: model.into(),
            backend: None,
            keyless: false,
            context: None,
        }
    }

    /// **A `codex` provider on `model`** (#986): the person's own ChatGPT
    /// sign-in, kept at [`key_file`] and copied into each agent's `CODEX_HOME`
    /// (`credentials::seed_codex_auth`), with a refresh copied back after
    /// each turn (`credentials::after_codex_run`).
    pub(crate) fn codex(model: &str) -> Added {
        Added {
            kind: "codex".into(),
            base_url: String::new(),
            model: model.into(),
            backend: None,
            keyless: false,
            context: None,
        }
    }

    /// The provider this entry describes, refused as `config.toml`'s would
    /// be: a kind a provider from chat cannot be.
    pub(crate) fn provider(
        &self,
        person: &vilago_core::HumanId,
        name: &str,
    ) -> Result<config::Provider> {
        if self.kind == "claude-code" {
            // Only a line written by hand can carry these, and the CLI would
            // ignore both: refused rather than run as something else.
            if !self.base_url.is_empty() || self.keyless {
                bail!("a claude-code provider has no base_url and is never keyless");
            }
            // No `bin`: a turn finds the installed one and follows its
            // upgrades, as setup's provider does. The token file is derived,
            // as an API key's is, so no line can name another's.
            return Ok(config::Provider::ClaudeCode {
                model: Some(self.model.clone()),
                bin: None,
                credentials: None,
                oauth_token_file: Some(key_file(person, name)),
            });
        }
        if self.kind == "codex" {
            if !self.base_url.is_empty() || self.keyless {
                bail!("a codex provider has no base_url and is never keyless");
            }
            // No `bin`, as Claude's. The login is derived, as a key is.
            return Ok(config::Provider::Codex {
                model: Some(self.model.clone()),
                bin: None,
                credentials: Some(key_file(person, name)),
            });
        }
        if self.kind != "openai-compatible" {
            bail!(
                "a provider added from chat is openai-compatible, claude-code or codex, not {:?}",
                self.kind
            );
        }
        let p = config::Provider::OpenaiCompatible {
            base_url: self.base_url.clone(),
            api_key: None,
            api_key_file: (!self.keyless).then(|| key_file(person, name)),
            model: self.model.clone(),
            context: self.context,
        };
        Ok(p)
    }
}

/// One line of the store: something that happened to one person's provider.
#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "event", rename_all = "lowercase")]
enum Line {
    Added {
        at: u64,
        person: String,
        name: String,
        #[serde(flatten)]
        provider: Added,
    },
    Replaced {
        at: u64,
        person: String,
        name: String,
        #[serde(flatten)]
        provider: Added,
    },
    Removed {
        at: u64,
        person: String,
        name: String,
    },
}

/// **The providers people added from chat**: `providers.jsonl`, one line per
/// event -- added, replaced, removed -- and what is current is those lines
/// replayed in order.
pub(crate) struct ChatProviders {
    path: PathBuf,
}

impl ChatProviders {
    pub(crate) fn open(home: &Path) -> ChatProviders {
        ChatProviders {
            path: home.join(FILE),
        }
    }

    /// Move only the old implicit call default (#2263). Replay stays literal.
    pub(crate) fn move_call_keys_once(&self) -> Result<()> {
        let _lock = vilago_core::atomic::Locked::take(&self.path)?;
        let marker = self.path.with_file_name("call-keys-live-v1.done");
        if marker.try_exists()? {
            return Ok(());
        }
        for (id, mut entries) in self.current()? {
            if is_a_name(&id).is_err() {
                continue;
            }
            let person = vilago_core::HumanId(id);
            for kind in vilago_core::keycards::PROVIDER_KINDS
                .iter()
                .filter(|k| k.answers_calls)
            {
                let name = kind.name_for(&person);
                let Some(mut provider) = entries.remove(&name) else {
                    continue;
                };
                if provider.model != "gpt-realtime-2.1" || provider.backend.is_some() {
                    continue;
                }
                provider.model = "gpt-live-1.2".into();
                provider.backend = Some("openai-live".into());
                self.append_locked(&Line::Replaced {
                    at: vilago_core::now(),
                    person: person.0.clone(),
                    name: name.clone(),
                    provider,
                })?;
                println!(
                    "vilago: moved call key for {} ({name}) to GPT-Live",
                    person.0
                );
            }
        }
        // Also mark a fresh install. A later voice-only key (or a manual
        // rollback) must survive every subsequent boot. A crash before
        // this point leaves only the remaining old entries eligible.
        vilago_core::atomic::replace(&marker, b"1\n", Some(0o600))
    }

    /// Every provider added and not since removed: person, then name.
    ///
    /// A line that does not parse -- the torn tail a kill mid-append leaves --
    /// is skipped and said, rather than costing everybody their providers.
    pub(crate) fn current(&self) -> Result<BTreeMap<String, BTreeMap<String, Added>>> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", self.path.display())),
        };
        let mut now: BTreeMap<String, BTreeMap<String, Added>> = BTreeMap::new();
        for (n, l) in text
            .lines()
            .enumerate()
            .filter(|(_, l)| !l.trim().is_empty())
        {
            match serde_json::from_str::<Line>(l) {
                Ok(Line::Added {
                    person,
                    name,
                    provider,
                    ..
                })
                | Ok(Line::Replaced {
                    person,
                    name,
                    provider,
                    ..
                }) => {
                    now.entry(person).or_default().insert(name, provider);
                }
                Ok(Line::Removed { person, name, .. }) => {
                    if let Some(theirs) = now.get_mut(&person) {
                        theirs.remove(&name);
                    }
                }
                Err(e) => eprintln!(
                    "vilago: {} line {} is not a provider event, and is skipped: {e}",
                    self.path.display(),
                    n + 1
                ),
            }
        }
        now.retain(|_, theirs| !theirs.is_empty());
        Ok(now)
    }

    /// One person's providers added from chat.
    pub(crate) fn of(&self, person: &vilago_core::HumanId) -> Result<BTreeMap<String, Added>> {
        Ok(self.current()?.remove(&person.0).unwrap_or_default())
    }

    /// **When each of `person`'s current providers was linked** (#996): the
    /// `at` of the line that added it. A model change (`Replaced`) keeps its
    /// time; removing it and adding it again gives it a new one.
    pub(crate) fn linked_of(&self, person: &vilago_core::HumanId) -> Result<BTreeMap<String, u64>> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", self.path.display())),
        };
        let mut at: BTreeMap<String, u64> = BTreeMap::new();
        for l in text.lines().filter(|l| !l.trim().is_empty()) {
            match serde_json::from_str::<Line>(l) {
                Ok(Line::Added {
                    at: t,
                    person: p,
                    name,
                    ..
                }) if p == person.0 => {
                    at.insert(name, t);
                }
                Ok(Line::Replaced {
                    at: t,
                    person: p,
                    name,
                    ..
                }) if p == person.0 => {
                    at.entry(name).or_insert(t);
                }
                Ok(Line::Removed {
                    person: p, name, ..
                }) if p == person.0 => {
                    at.remove(&name);
                }
                _ => {}
            }
        }
        Ok(at)
    }
}

impl ChatProviders {
    /// Record that `person` added `name`. Refused if they already have one
    /// by that name -- that is a replace -- or if it would be refused when
    /// resolved.
    pub(crate) fn add(
        &self,
        person: &vilago_core::HumanId,
        name: &str,
        provider: Added,
        now: u64,
    ) -> Result<()> {
        self.write(person, name, |exists| {
            if exists {
                bail!(
                    "{} already has a provider called {name:?}; replace it",
                    person.0
                );
            }
            provider.provider(person, name)?;
            Ok(Line::Added {
                at: now,
                person: person.0.clone(),
                name: name.to_string(),
                provider: provider.clone(),
            })
        })
    }

    /// Record that `person`'s `name` is now `provider` -- a new key, say.
    pub(crate) fn replace(
        &self,
        person: &vilago_core::HumanId,
        name: &str,
        provider: Added,
        now: u64,
    ) -> Result<()> {
        self.write(person, name, |exists| {
            if !exists {
                bail!("{} has no provider called {name:?} to replace", person.0);
            }
            provider.provider(person, name)?;
            Ok(Line::Replaced {
                at: now,
                person: person.0.clone(),
                name: name.to_string(),
                provider: provider.clone(),
            })
        })
    }

    /// Record that `person` removed `name`. It stops resolving at once.
    // Nothing removes a provider from chat yet; the store can, and is tested
    // to, so the removal a later tool asks for already has its semantics.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn remove(&self, person: &vilago_core::HumanId, name: &str, now: u64) -> Result<()> {
        self.write(person, name, |exists| {
            if !exists {
                bail!("{} has no provider called {name:?} to remove", person.0);
            }
            Ok(Line::Removed {
                at: now,
                person: person.0.clone(),
                name: name.to_string(),
            })
        })?;
        // **Gone, so nothing is known about it** (#819): one added again by
        // this name starts unknown rather than inheriting a refusal.
        if let Some(home) = self.path.parent() {
            crate::health::forget(home, crate::health::Whose::Person(person), name);
        }
        Ok(())
    }

    /// **Read, decide and append under one lock**, so two writers cannot
    /// both see a name as free and both add it.
    fn write(
        &self,
        person: &vilago_core::HumanId,
        name: &str,
        decide: impl FnOnce(bool) -> Result<Line>,
    ) -> Result<()> {
        is_a_name(name)?;
        // The person names the key file too.
        is_a_name(&person.0)?;
        let _lock = vilago_core::atomic::Locked::take(&self.path)?;
        let exists = self.of(person)?.contains_key(name);
        self.append_locked(&decide(exists)?)
    }

    fn append_locked(&self, event: &Line) -> Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .create(true)
            .append(true)
            .open(&self.path)
            .with_context(|| format!("opening {}", self.path.display()))?;
        let len = f.metadata()?.len();
        let line = vilago_core::jsonl::line_after(&mut f, len, event)?;
        f.write_all(&line)
            .with_context(|| format!("appending to {}", self.path.display()))?;
        f.sync_all()?;
        Ok(())
    }
}

/// A provider name a person can give: lowercase letters, digits and dashes,
/// starting with a letter or digit. It names a key file, so nothing else.
pub(crate) fn is_a_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 40
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-');
    if !ok {
        bail!("{name:?} is not a provider name: lowercase letters, digits and dashes");
    }
    Ok(())
}

/// Where a provider came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    /// `config.toml`, the operator's, for everybody.
    Install,
    /// `h/<person>/providers.toml`, the operator's, for that person.
    Person,
    /// `providers.jsonl`, added from chat by that person.
    Chat,
    /// **The founder's own, in another person's list** (#996): their
    /// `providers.toml` and what they added in Setup or chat, shared as
    /// `config.toml`'s are, and paid by them.
    Founder,
}

impl Origin {
    /// Where it came from, in the words `config check` prints.
    pub(crate) fn says(self) -> &'static str {
        match self {
            Origin::Install => "config.toml",
            Origin::Person => "their providers.toml",
            Origin::Chat => "added from chat",
            Origin::Founder => "the founder's",
        }
    }
}

/// **Every provider one person's agents may run on**, by name.
pub(crate) struct Choices {
    person: vilago_core::HumanId,
    offered: BTreeMap<String, (Origin, Chosen)>,
    /// The install's only provider, when it has exactly one: the last answer
    /// `provider_for` gives, after the person's own.
    install_sole: Option<String>,
    /// **When each provider added in Setup or chat was linked** (#996),
    /// the person's own and the founder's: what `newest_link` reads.
    linked: BTreeMap<String, u64>,
    /// Providers added from chat that are not offered, and why.
    pub(crate) unused: Vec<String>,
}

impl Choices {
    /// `person`'s choices: `config.toml`'s providers, their own file's over
    /// those, and theirs from chat under both.
    pub(crate) fn for_person(
        home: &Path,
        cfg: &config::Config,
        person: &vilago_core::HumanId,
    ) -> Result<Choices> {
        let mut offered: BTreeMap<String, (Origin, Chosen)> = BTreeMap::new();
        let mut linked: BTreeMap<String, u64> = BTreeMap::new();
        let mine_at = ChatProviders::open(home).linked_of(person)?;
        for (name, p) in &cfg.providers {
            offered.insert(
                name.clone(),
                (
                    Origin::Install,
                    Chosen {
                        name: name.clone(),
                        provider: p.clone(),
                        paid_by: None,
                        base: home.to_path_buf(),
                    },
                ),
            );
        }
        if let Some(mine) = config::Config::of_person(home, &person.0)? {
            for (name, p) in &mine.providers {
                offered.insert(
                    name.clone(),
                    (
                        Origin::Person,
                        Chosen {
                            name: name.clone(),
                            provider: p.clone(),
                            paid_by: Some(person.clone()),
                            base: config::Config::person_dir(home, &person.0),
                        },
                    ),
                );
            }
        }
        let mut unused = Vec::new();
        for (name, added) in ChatProviders::open(home).of(person)? {
            // **A key for calls is not a provider to run on** (#416): the
            // realtime model answers no chat request. `check_lines` lists it.
            if not_for_agents(person, &name).is_some() {
                continue;
            }
            // Checked on read as on write (deploy, on #397): a line written
            // past the store names a key file too.
            if let Err(e) = is_a_name(&name) {
                unused.push(format!(
                    "a provider added from chat by {} is not used: {e:#}",
                    person.0
                ));
                continue;
            }
            if let Some((origin, _)) = offered.get(&name) {
                unused.push(format!(
                    "{name}, added from chat by {}, is not used: {} defines a provider \
                     called {name:?}, and that one is",
                    person.0,
                    origin.says()
                ));
                continue;
            }
            match added.provider(person, &name) {
                Ok(p) => {
                    if let Some(t) = mine_at.get(&name) {
                        linked.insert(name.clone(), *t);
                    }
                    offered.insert(
                        name.clone(),
                        (
                            Origin::Chat,
                            Chosen {
                                name,
                                provider: p,
                                paid_by: Some(person.clone()),
                                base: home.to_path_buf(),
                            },
                        ),
                    );
                }
                Err(e) => unused.push(format!(
                    "{name}, added from chat by {}, is not used: {e:#}",
                    person.0
                )),
            }
        }
        // **The founder's, for everyone else** (#996; Yuki, 2026-10-11): the
        // operator's subscriptions are the install's shared pool, as
        // `config.toml`'s are -- on everyone's list, and paid by them. After
        // the person's own, and only under a name not already offered, so a
        // person's own and the install's win. Found through `state.json`, as
        // `holds::entry_for` finds the registry: no state, no founder, and
        // nothing shared. Their file failing to load costs nobody else their
        // choices; their own `config check` says it.
        let founder = crate::state::current(home)
            .ok()
            .and_then(|st| st.registry.operator().cloned())
            .filter(|f| f != person);
        if let Some(f) = &founder {
            if let Ok(Some(theirs)) = config::Config::of_person(home, &f.0) {
                for (name, p) in &theirs.providers {
                    if offered.contains_key(name) {
                        continue;
                    }
                    offered.insert(
                        name.clone(),
                        (
                            Origin::Founder,
                            Chosen {
                                name: name.clone(),
                                provider: p.clone(),
                                paid_by: Some(f.clone()),
                                base: config::Config::person_dir(home, &f.0),
                            },
                        ),
                    );
                }
            }
            let store = ChatProviders::open(home);
            let at = store.linked_of(f).unwrap_or_default();
            for (name, added) in store.of(f).unwrap_or_default() {
                // A call-only key runs no agent (#416), and a name a hand
                // edit put past the store is nobody's.
                if not_for_agents(f, &name).is_some()
                    || is_a_name(&name).is_err()
                    || offered.contains_key(&name)
                {
                    continue;
                }
                if let Ok(p) = added.provider(f, &name) {
                    if let Some(t) = at.get(&name) {
                        linked.insert(name.clone(), *t);
                    }
                    offered.insert(
                        name.clone(),
                        (
                            Origin::Founder,
                            Chosen {
                                name,
                                provider: p,
                                paid_by: Some(f.clone()),
                                base: home.to_path_buf(),
                            },
                        ),
                    );
                }
            }
        }
        Ok(Choices {
            person: person.clone(),
            offered,
            install_sole: cfg.sole().map(|(n, _)| n.to_string()),
            linked,
            unused,
        })
    }

    /// `name`, with `model` in place of its own when one is given.
    pub(crate) fn get(&self, name: &str, model: Option<&str>) -> Option<Chosen> {
        self.offered.get(name).map(|(_, c)| Chosen {
            provider: c.provider.with_model(model),
            ..c.clone()
        })
    }

    /// Every name offered, for an error that lists them.
    pub(crate) fn names(&self) -> String {
        self.offered
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Name and model of each, as the `create_agent` and `edit_agent` tools
    /// list and check them.
    pub(crate) fn listed(&self) -> Vec<(String, String)> {
        self.offered
            .iter()
            .map(|(n, (_, c))| {
                (
                    n.clone(),
                    c.provider
                        .model_name()
                        .unwrap_or("the provider's default")
                        .to_string(),
                )
            })
            .collect()
    }

    /// **The offered providers that take no list of tools** (#971 PR 3a,
    /// #1687): an envoy is never made on one
    /// ([`crate::cli_kind::takes_no_tool_list`]).
    pub(crate) fn no_tool_list_names(&self) -> Vec<String> {
        self.offered
            .iter()
            .filter(|(_, (_, c))| crate::cli_kind::takes_no_tool_list(&c.provider))
            .map(|(n, _)| n.clone())
            .collect()
    }

    /// Each provider with where it came from, for `config check`.
    pub(crate) fn each(&self) -> impl Iterator<Item = (&str, Origin, &Chosen)> {
        self.offered.iter().map(|(n, (o, c))| (n.as_str(), *o, c))
    }

    /// **What an agent runs on when nothing names a provider**: the person's
    /// own, when their providers.toml has exactly one, else the install's,
    /// when it has exactly one.
    ///
    /// **Not a provider added from chat.** One of those is used once it is
    /// named -- asked for when an agent is made, or switched to. Counted
    /// here, adding one would move every agent with nothing recorded onto it
    /// the moment it was added, which nobody asked for.
    pub(crate) fn unnamed(&self) -> Option<Chosen> {
        let mut own = self.offered.values().filter(|(o, _)| *o == Origin::Person);
        if let (Some((_, c)), None) = (own.next(), own.next()) {
            return Some(c.clone());
        }
        self.install_sole.as_deref().and_then(|n| self.get(n, None))
    }

    /// **Where an agent with nothing to run on goes once its person adds an
    /// AI** (#2123; j2's review of #2129): on an install that defines none
    /// of its own, for a person with no providers.toml, their FIRST link --
    /// or, with none of their own, the founder's first. Not the newest, so a
    /// second add doesn't move an agent the first one took in. `None`
    /// anywhere else, where [`Choices::unnamed`] decides as it always has.
    ///
    /// Links with no time recorded come after those with one, by name.
    pub(crate) fn first_link_when_stranded(&self) -> Option<Chosen> {
        if self
            .offered
            .values()
            .any(|(o, _)| matches!(o, Origin::Install | Origin::Person))
        {
            return None;
        }
        let oldest = |origin: Origin| {
            self.offered
                .iter()
                .filter(|(_, (o, _))| *o == origin)
                .map(|(n, (_, c))| (self.linked.get(n).copied().unwrap_or(u64::MAX), n, c))
                .min_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)))
                .map(|(_, _, c)| c.clone())
        };
        oldest(Origin::Chat).or_else(|| oldest(Origin::Founder))
    }

    /// **The newest link** (#996; Yuki, 2026-10-11, per person): the newest
    /// provider this person added in Setup or chat. When they have no
    /// provider of their own at all, the founder's newest instead. `None`
    /// when neither applies.
    pub(crate) fn newest_link(&self) -> Option<Chosen> {
        let newest = |origin: Origin| {
            self.offered
                .iter()
                .filter(|(_, (o, _))| *o == origin)
                .filter_map(|(n, (_, c))| self.linked.get(n).map(|at| (*at, n.clone(), c)))
                .max_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)))
                .map(|(_, _, c)| c.clone())
        };
        if let Some(c) = newest(Origin::Chat) {
            return Some(c);
        }
        let own_any = self
            .offered
            .values()
            .any(|(o, _)| matches!(o, Origin::Person | Origin::Chat));
        if own_any {
            return None;
        }
        newest(Origin::Founder)
    }

    pub(crate) fn person(&self) -> &vilago_core::HumanId {
        &self.person
    }

    /// **When `name` was linked in Setup or chat** (#996), if it was: what
    /// orders the supersession judge's defaults, newest first (step 8).
    pub(crate) fn linked_at(&self, name: &str) -> Option<u64> {
        self.linked.get(name).copied()
    }
}

/// **What each agent runs on, as a turn would decide it** (#837), for
/// `config check`: `provider_for`, the turn's own function, so the line cannot
/// say "the install's" about an agent on a person's own. An agent with
/// nothing to run on is a finding, except on an install where nobody has any
/// (#2123): that's a first run with no AI, whose person chooses one in Setup.
pub(crate) fn agent_lines(home: &Path, cfg: &config::Config) -> (Vec<String>, Vec<String>) {
    let (mut lines, mut wrong) = (Vec::new(), Vec::new());
    let Ok(st) = crate::state::current(home) else {
        return (lines, wrong);
    };
    for inst in &st.registry.instances {
        let key = inst.key();
        match provider_for(home, cfg, &st, &key) {
            // **Whose it is, when it is not the agent's own person's** (#996):
            // an agent on the founder's subscription.
            Ok(c) => lines.push(format!(
                "  agent {key} runs on {}{}",
                c.name,
                match &c.paid_by {
                    Some(p) if *p != key.human => format!(" ({}'s)", p.0),
                    _ => String::new(),
                }
            )),
            Err(e)
                if e.is::<NothingToRunOn>()
                    && cfg.providers.is_empty()
                    && !anyone_has_their_own(home) =>
            {
                lines.push(format!(
                    "  agent {key}: no AI yet; {} chooses one in the Vilago app's Setup",
                    key.human.0
                ));
            }
            Err(e) => {
                lines.push(format!("  agent {key}: nothing to run on"));
                wrong.push(format!("{e:#}"));
            }
        }
    }
    (lines, wrong)
}

/// **Whose key each person's pictures and calls use** (#837), for `config
/// check`: their own from chat, which wins (Yuki, 2026-10-05), or the
/// install's, said once by `pictures_line`/`live_calls_line`. Names only.
pub(crate) fn own_key_lines(home: &Path) -> Vec<String> {
    let mut lines = Vec::new();
    let Ok(st) = crate::state::current(home) else {
        return lines;
    };
    let theirs = ChatProviders::open(home).current().unwrap_or_default();
    for h in &st.registry.humans {
        let Some(added) = theirs.get(&h.id.0) else {
            continue;
        };
        let named = |k: &vilago_core::keycards::ProviderKind| k.name_for(&h.id);
        let has = |n: &String| added.contains_key(n);
        // The key that draws, in the order pictures are drawn in (#2219).
        if let Some(n) = drawing_key(home, &h.id, added).map(named) {
            lines.push(format!(
                "  pictures for {}'s agents: their own key, {n} (it wins over [images])",
                h.id.0
            ));
        }
        if let Some(n) = vilago_core::keycards::PROVIDER_KINDS
            .iter()
            .filter(|k| k.answers_calls)
            .map(named)
            .find(has)
        {
            lines.push(format!(
                "  calls to {}'s agents: their own key, {n} (it wins over [realtime])",
                h.id.0
            ));
        }
    }
    lines
}

/// **What `config check` says about people's own providers**: each one with
/// where it came from and whose it is, and each added from chat that is not
/// used, with why. Names, kinds and addresses; never a key.
///
/// Returns the lines to print, and the findings that make the check fail: a
/// person's providers that will not load are a turn that will not run. A
/// provider added from chat and shadowed is said, and fails nothing -- the
/// operator's provider of that name is the one that runs.
pub(crate) fn check_lines(home: &Path, cfg: &config::Config) -> (Vec<String>, Vec<String>) {
    let (mut lines, mut wrong) = (Vec::new(), Vec::new());
    let st = match crate::state::current(home) {
        Ok(st) => st,
        Err(_) => {
            lines.push("  no state.json yet, so nobody has providers of their own".into());
            return (lines, wrong);
        }
    };
    for h in &st.registry.humans {
        match Choices::for_person(home, cfg, &h.id) {
            Ok(c) => {
                // The founder's are said once, under the founder (#996).
                for (name, origin, chosen) in c
                    .each()
                    .filter(|(_, o, _)| !matches!(o, Origin::Install | Origin::Founder))
                {
                    lines.push(format!(
                        "  provider {name} ({}'s, {}): {}",
                        h.id.0,
                        origin.says(),
                        chosen.provider.describe()
                    ));
                    // **A person's Claude provider is checked as one in
                    // `config.toml` is** (#794), whether their providers.toml
                    // names it or they added it from chat: the CLI a turn
                    // would spawn, and the token a turn would read, through
                    // the turn's own functions. The path is printed, never
                    // the token.
                    if let config::Provider::ClaudeCode {
                        bin,
                        oauth_token_file,
                        ..
                    } = &chosen.provider
                    {
                        let (_, why) = crate::ladders::would_spawn(
                            crate::turn_spawned::Cli::Claude,
                            bin.as_deref(),
                        );
                        if let Some(why) = why {
                            wrong.push(format!("{name} ({}'s): {why}", h.id.0));
                        }
                        if let Some(at) = under_base(&chosen.base, oauth_token_file.clone()) {
                            match crate::credentials::read_oauth_token(&at) {
                                Ok(_) => lines.push(format!("    token: {}", at.display())),
                                Err(e) => wrong.push(format!("{name} ({}'s): {e:#}", h.id.0)),
                            }
                        }
                    }
                }
                for u in &c.unused {
                    lines.push(format!("  not used: {u}"));
                }
            }
            Err(e) => wrong.push(format!("{}'s providers: {e:#}", h.id.0)),
        }
        // Keys added from chat that agents do not run on: OpenAI's, for live
        // calls (#416), used where the install has no [realtime], and for
        // pictures (#2219).
        match ChatProviders::open(home).of(&h.id) {
            Ok(theirs) => {
                for (name, added) in theirs {
                    if let Some(k) = not_for_agents(&h.id, &name) {
                        // OpenAI's does both (#2219).
                        let what = match (k.answers_calls, k.makes_images) {
                            (true, true) => "for live calls and pictures",
                            (true, false) => "for live calls",
                            (false, true) => "for pictures",
                            (false, false) => "not used",
                        };
                        lines.push(format!(
                            "  key {name} ({}'s, added from chat, {what}): {} at {}, key from {}",
                            h.id.0,
                            added.model,
                            added.base_url,
                            key_file(&h.id, &name).display()
                        ));
                    }
                }
            }
            Err(e) => wrong.push(format!("{}'s keys from chat: {e:#}", h.id.0)),
        }
    }
    (lines, wrong)
}

/// **What an instance runs on, and whose it is** -- #119.
///
/// The second half is the reason this is a struct rather than the pair it used
/// to be. A caller that cannot say which person is paying cannot record it, and
/// a usage figure per person is not derivable afterwards -- the same property
/// ADR 0002 gives for a delivery's cost.
#[derive(Clone)]
pub(crate) struct Chosen {
    pub(crate) name: String,
    pub(crate) provider: config::Provider,
    /// Whose provider definition this came from.
    ///
    /// `None` is the install's own `config.toml`, which is the operator's, and
    /// is what a person with no providers of their own uses. That fallback is
    /// automatic by decision (owner, 2026-09-19): a household member without a
    /// subscription is the expected case, not an exception somebody enables.
    ///
    /// **`Some(founder)` in another person's list is the founder's own
    /// subscription** (#996), shared as `config.toml`'s is.
    ///
    /// **Whether sharing one subscription that way is permitted by the provider
    /// is unverified** -- #121. If it is not, this is the field that has to
    /// start refusing rather than falling back, which is why it is a value
    /// rather than an implicit default.
    pub(crate) paid_by: Option<vilago_core::HumanId>,
    /// Where relative paths inside `provider` resolve: `$VILAGO_HOME` for the
    /// install's, `h/<human>/` for a person's. Passed to
    /// [`config::Provider::api_key`] instead of `home`, so two people writing
    /// `api_key_file = "credentials/openrouter"` do not share a key.
    pub(crate) base: PathBuf,
}

impl Chosen {
    /// This provider's key, read against **its own** base.
    ///
    /// A method rather than `provider.api_key(&base)` at the call site, because
    /// a loose `base` beside the harness `home` is two interchangeable
    /// `&Path`s and the compiler cannot tell them apart. One of them was
    /// already passed to the wrong function once -- see the note in
    /// `take_turn` -- where it compiled and then did nothing visible.
    pub(crate) fn api_key(&self) -> Result<Option<String>> {
        self.provider.api_key(&self.base)
    }

    /// A provider's `credentials` path, resolved against its own base the same
    /// way `api_key_file` is -- so a person's own ClaudeCode provider seeds
    /// from their credential and not from a path under the install root. An
    /// absolute one is left alone.
    pub(crate) fn under_base(&self, p: Option<PathBuf>) -> Option<PathBuf> {
        under_base(&self.base, p)
    }
}

/// What this agent runs on, and what to call it.
///
/// Four answers, most deliberate first, and **no configured default** — a
/// default is the setting nobody remembers choosing, and every answer here is
/// one somebody actually gave:
///
/// 1. an operator pin in `config.toml`, which is how you say "this one,
///    whatever anyone asks for later";
/// 2. what this agent was created on, or last switched to;
/// 3. the last provider this person chose for anything — what they mean when
///    they ask for an agent and do not say;
/// 4. the only provider there is, when there is exactly one.
///
/// Otherwise it refuses and says how to decide, because guessing between two
/// providers is guessing about someone's bill.
pub(crate) fn provider_for(
    home: &Path,
    cfg: &config::Config,
    st: &State,
    key: &InstanceKey,
) -> Result<Chosen> {
    // **Theirs first, then the install's, then what they added from chat**
    // (#339): `Choices` is the one place the three are merged, and this
    // person's are the only ones it reads. Loaded per call rather than held,
    // for the reason `Config::load` is re-read per turn: giving a person a
    // provider is an edit, not a restart.
    let choices = crate::providers::Choices::for_person(home, cfg, &key.human)?;
    let named = |name: &str, model: Option<&str>| -> Result<Chosen> {
        choices.get(name, model).with_context(|| {
            format!(
                "{key} runs on provider {name:?}, which is not defined for {}. Defined: {}",
                key.human.0,
                choices.names()
            )
        })
    };

    if let Some(pin) = cfg.pinned(key) {
        return named(pin, None);
    }
    if let Some(a) = st.providers.agents.get(&key.to_string()) {
        return named(&a.provider, a.model.as_deref());
    }
    if let Some(a) = st.providers.last.get(&key.human.0) {
        return named(&a.provider, a.model.as_deref());
    }
    // A person with exactly one of their own needs no more said than a person
    // with exactly one on the install does.
    if let Some(c) = choices.unnamed() {
        return Ok(c);
    }
    // **An agent stranded until its person added an AI** (#2123): a first
    // run with no AI, where nothing else can name what it runs on.
    if let Some(c) = choices.first_link_when_stranded() {
        return Ok(c);
    }
    // **Nothing at all to choose from** (#837): an install with no providers
    // of its own, and a person who has added none. Typed (#2123), so a turn
    // and boot can tell it from a provider that's wrong.
    if choices.each().next().is_none() {
        return Err(NothingToRunOn { key: key.clone() }.into());
    }
    bail!(
        "nothing says what {key} runs on, and there is more than one provider to choose from \
         ({}). Ask for an agent on a named provider, or pin it in config.toml under [agents].",
        choices.names()
    )
}

#[cfg(test)]
mod the_store {
    use super::*;

    fn home(tag: &str) -> PathBuf {
        vilago_core::test_support::scratch(&format!("chat-providers-{tag}"))
    }

    fn yuki() -> vilago_core::HumanId {
        vilago_core::HumanId("yuki".into())
    }

    pub(super) fn openrouter(model: &str) -> Added {
        Added {
            kind: "openai-compatible".into(),
            base_url: "https://openrouter.ai/api/v1".into(),
            model: model.into(),
            backend: None,
            keyless: false,
            context: None,
        }
    }

    #[test]
    fn live_move_only_replaces_current_unpinned_call_keys() {
        let dir = home("move-live");
        let store = ChatProviders::open(&dir);
        let old = Added {
            context: Some(8192),
            ..openrouter("gpt-realtime-2.1")
        };
        let mut expected = BTreeMap::new();
        for (id, model, backend) in [
            ("first", "gpt-realtime-2.1", None),
            ("second", "gpt-realtime-2.1", None),
            ("explicit", "gpt-realtime-2.1", Some("openai-realtime")),
            ("current", "gpt-live-1.2", None),
            ("custom", "another", None),
            ("removed", "gpt-realtime-2.1", None),
        ] {
            let who = vilago_core::HumanId(id.into());
            let name = format!("openai-{id}");
            store.add(&who, &name, old.clone(), 1).unwrap();
            store.add(&who, "another", old.clone(), 2).unwrap();
            let mut saved = Added {
                model: model.into(),
                backend: backend.map(serde_json::Value::from),
                ..old.clone()
            };
            store.replace(&who, &name, saved.clone(), 3).unwrap();
            let mut theirs = BTreeMap::from([("another".to_string(), old.clone())]);
            if id == "removed" {
                store.remove(&who, &name, 4).unwrap();
            } else {
                if matches!(id, "first" | "second") {
                    saved.model = "gpt-live-1.2".into();
                    saved.backend = Some("openai-live".into());
                }
                theirs.insert(name, saved);
            }
            expected.insert(id.to_string(), theirs);
        }
        let before = std::fs::read_to_string(&store.path).unwrap();
        store.move_call_keys_once().unwrap();
        let after = std::fs::read_to_string(&store.path).unwrap();
        let appended = after.strip_prefix(&before).unwrap();
        assert_eq!(appended.lines().count(), 2);
        for line in appended.lines() {
            assert!(matches!(
                serde_json::from_str::<Line>(line).unwrap(),
                Line::Replaced { .. }
            ));
        }
        assert_eq!(store.current().unwrap(), expected);
    }

    #[test]
    fn live_move_separates_a_torn_tail_before_writing_the_event() {
        let dir = home("live-torn");
        let store = ChatProviders::open(&dir);
        let who = vilago_core::HumanId("test".into());
        store
            .add(&who, "openai-test", openrouter("gpt-realtime-2.1"), 1)
            .unwrap();
        std::fs::OpenOptions::new()
            .append(true)
            .open(&store.path)
            .unwrap()
            .write_all(b"{")
            .unwrap();
        store.move_call_keys_once().unwrap();
        assert_eq!(store.of(&who).unwrap()["openai-test"].model, "gpt-live-1.2");
    }

    #[test]
    fn live_move_respects_manual_rollback_after_restart() {
        let dir = home("stay-voice");
        let store = ChatProviders::open(&dir);
        let who = vilago_core::HumanId("test".into());
        let name = "openai-test";
        let old = openrouter("gpt-realtime-2.1");
        store.add(&who, name, old.clone(), 1).unwrap();
        store.move_call_keys_once().unwrap();
        assert_eq!(store.of(&who).unwrap()[name].model, "gpt-live-1.2");
        store.replace(&who, name, old.clone(), 3).unwrap();
        let restarted = ChatProviders::open(&dir);
        restarted.move_call_keys_once().unwrap();
        assert_eq!(restarted.of(&who).unwrap()[name], old);
        assert_eq!(
            std::fs::read_to_string(&store.path)
                .unwrap()
                .lines()
                .count(),
            3
        );
    }

    /// **Whose key draws** (#2219): a person with only OpenAI's draws with
    /// it, through OpenAI's Images API and its own picture model; a person
    /// with OpenRouter's too draws with OpenRouter's by default.
    #[test]
    fn only_openai_draws_with_openai_and_with_both_openrouter_draws() {
        let home = home("pictures-from");
        let store = ChatProviders::open(&home);
        let keyed = |name: &str| {
            let at = home.join(key_file(&yuki(), name));
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, "sk-test\n").unwrap();
        };
        assert!(image_client_from_chat(&home, &yuki()).unwrap().is_none());
        let openai = vilago_core::keycards::provider_kind("openai").unwrap();
        store
            .add(
                &yuki(),
                &openai.name_for(&yuki()),
                Added {
                    kind: "openai-compatible".into(),
                    base_url: openai.base_url.into(),
                    model: openai.model.into(),
                    backend: None,
                    keyless: false,
                    context: None,
                },
                1,
            )
            .unwrap();
        keyed("openai-yuki");
        let c = image_client_from_chat(&home, &yuki())
            .unwrap()
            .expect("OpenAI's key draws");
        assert_eq!(
            (c.wire(), c.model()),
            (
                vilago_core::imagegen::Wire::OpenaiImages,
                vilago_core::imagegen::OPENAI_MODEL
            )
        );
        store
            .add(&yuki(), "openrouter-yuki", openrouter("z-ai/glm-5"), 2)
            .unwrap();
        keyed("openrouter-yuki");
        let c = image_client_from_chat(&home, &yuki())
            .unwrap()
            .expect("a key draws");
        assert_eq!(
            (c.wire(), c.model()),
            (
                vilago_core::imagegen::Wire::Chat,
                vilago_core::imagegen::DEFAULT_MODEL
            )
        );
    }

    /// **Added, replaced, removed**, each read back as the file now says.
    /// **A line's `context` reaches the provider, and a present `null`
    /// reads as none** (#592): the repo has lost data to a present `null`
    /// under a field that only had a default.
    #[test]
    fn a_lines_context_reaches_its_provider_and_null_is_none() {
        let line = |context: &str| {
            format!(
                r#"{{"kind":"openai-compatible","base_url":"http://127.0.0.1:11434/v1","model":"qwen3:4b","keyless":true{context}}}"#
            )
        };
        let context = |a: &Added| match a.provider(&yuki(), "ollama-yuki").unwrap() {
            config::Provider::OpenaiCompatible { context, .. } => context,
            _ => None,
        };
        let with: Added = serde_json::from_str(&line(r#","context":8192"#)).unwrap();
        assert_eq!(context(&with), Some(8192));
        let null: Added = serde_json::from_str(&line(r#","context":null"#)).unwrap();
        assert_eq!(context(&null), None);
        let absent: Added = serde_json::from_str(&line("")).unwrap();
        assert_eq!(context(&absent), None);
        // And a line with none is written as it was before the field.
        assert!(!serde_json::to_string(&absent).unwrap().contains("context"));
    }

    #[test]
    fn the_store_round_trips_add_replace_and_remove() {
        let s = ChatProviders::open(&home("round"));
        s.add(&yuki(), "openrouter", openrouter("z-ai/glm-5"), 1)
            .unwrap();
        assert_eq!(s.of(&yuki()).unwrap()["openrouter"].model, "z-ai/glm-5");
        s.replace(&yuki(), "openrouter", openrouter("deepseek/v4"), 2)
            .unwrap();
        assert_eq!(s.of(&yuki()).unwrap()["openrouter"].model, "deepseek/v4");
        s.remove(&yuki(), "openrouter", 3).unwrap();
        assert!(s.of(&yuki()).unwrap().is_empty());
        assert!(s.current().unwrap().is_empty());
    }

    #[test]
    fn a_name_is_added_once_and_only_what_exists_is_replaced_or_removed() {
        let s = ChatProviders::open(&home("once"));
        s.add(&yuki(), "openrouter", openrouter("m"), 1).unwrap();
        assert!(s.add(&yuki(), "openrouter", openrouter("m"), 2).is_err());
        assert!(s.replace(&yuki(), "other", openrouter("m"), 3).is_err());
        assert!(s.remove(&yuki(), "other", 4).is_err());
        // Another person may use the same name: it is theirs.
        let sam = vilago_core::HumanId("sam".into());
        s.add(&sam, "openrouter", openrouter("m"), 5).unwrap();
        assert_eq!(s.current().unwrap().len(), 2);
    }

    /// **A person's Codex runs on their kept login** (#986): kind `codex`,
    /// the model named, and the login at the derived `secrets/<p>-<name>`.
    /// Never at an address, never keyless; and any other kind is refused.
    #[test]
    fn a_persons_codex_runs_on_their_kept_login() {
        let yuki = vilago_core::HumanId("yuki".into());
        match Added::codex("gpt-6-luna")
            .provider(&yuki, "codex-yuki")
            .unwrap()
        {
            config::Provider::Codex {
                model,
                bin,
                credentials,
            } => {
                assert_eq!(model.as_deref(), Some("gpt-6-luna"));
                assert_eq!(bin, None);
                assert_eq!(credentials, Some(PathBuf::from("secrets/yuki-codex-yuki")));
            }
            other => panic!("{other:?}"),
        }
        for wrong in [
            Added {
                base_url: "https://openrouter.ai/api/v1".into(),
                ..Added::codex("m")
            },
            Added {
                keyless: true,
                ..Added::codex("m")
            },
        ] {
            let e = format!("{:#}", wrong.provider(&yuki, "codex-yuki").unwrap_err());
            assert!(
                e.contains("a codex provider has no base_url and is never keyless"),
                "{e}"
            );
        }
        let e = format!(
            "{:#}",
            Added {
                kind: "ollama".into(),
                ..Added::codex("m")
            }
            .provider(&yuki, "o")
            .unwrap_err()
        );
        assert!(
            e.contains("is openai-compatible, claude-code or codex, not \"ollama\""),
            "{e}"
        );
    }

    /// Refused when written, as it would be when read.
    #[test]
    fn what_would_be_refused_is_not_written() {
        let s = ChatProviders::open(&home("refused"));
        for (name, p) in [
            (
                "cli",
                Added {
                    kind: "codex".into(),
                    ..openrouter("m")
                },
            ),
            (
                "claude-at-an-address",
                Added {
                    kind: "claude-code".into(),
                    ..openrouter("m")
                },
            ),
            (
                "keyless-claude",
                Added {
                    keyless: true,
                    ..Added::claude("sonnet")
                },
            ),
            ("../escape", openrouter("m")),
            ("Upper", openrouter("m")),
            ("", openrouter("m")),
        ] {
            assert!(s.add(&yuki(), name, p, 1).is_err(), "{name}");
        }
        assert!(s.current().unwrap().is_empty());
        // An Anthropic model is written like any other (Yuki, 2026-09-30).
        s.add(
            &yuki(),
            "openrouter",
            openrouter("anthropic/claude-sonnet-4.6"),
            2,
        )
        .unwrap();
        assert_eq!(s.current().unwrap().len(), 1);
    }

    /// **The key file is the person's and the name's, and nothing else**:
    /// derived, so no entry names another person's key, and a person id that
    /// could leave `secrets/` is refused.
    #[test]
    fn the_key_file_is_derived_and_stays_in_secrets() {
        let h = home("keyfile");
        let s = ChatProviders::open(&h);
        s.add(&yuki(), "openrouter", openrouter("m"), 1).unwrap();
        let p = s.of(&yuki()).unwrap()["openrouter"]
            .provider(&yuki(), "openrouter")
            .unwrap();
        assert!(
            p.describe().ends_with("key from secrets/yuki-openrouter"),
            "{}",
            p.describe()
        );
        let outside = vilago_core::HumanId("../yuki".into());
        assert!(s.add(&outside, "openrouter", openrouter("m"), 2).is_err());
    }

    /// A torn last line -- a kill mid-append -- costs that line, not the
    /// store.
    #[test]
    fn a_torn_line_is_skipped() {
        let h = home("torn");
        let s = ChatProviders::open(&h);
        s.add(&yuki(), "openrouter", openrouter("m"), 1).unwrap();
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(h.join(FILE))
            .unwrap();
        write!(f, r#"{{"event":"removed","at":2,"person":"jo"#).unwrap();
        assert_eq!(s.of(&yuki()).unwrap().len(), 1);
    }
}

/// **One person's providers, and nobody else's**, through every place a
/// provider is chosen or offered: `provider_for`, the tools' list, the
/// harness's own checks, and `config check`.
#[cfg(test)]
mod per_person {
    use super::the_store::openrouter;
    use super::*;
    use crate::providers::provider_for;
    use crate::provision::assignment_for;
    use crate::questions::target_assignment;
    use crate::state::save_state;
    use crate::state::Assignment;
    use crate::state::State;
    use crate::turn_spawned::tool_wiring;
    use crate::turn_spawned::Wiring;
    use crate::*;

    const INSTALL: &str = "[providers.install]\nkind = \"openai-compatible\"\n\
        base_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m\"\n";

    /// Yuki with j1 and Sam with s1 on an install with one provider, and Yuki
    /// has added `yukis-router` from chat. **Ann runs the install** (#996): the
    /// founder's providers are shared, so these are two people of their own,
    /// and D4e is about them.
    fn home(tag: &str) -> (PathBuf, config::Config, State) {
        let home = vilago_core::test_support::scratch(&format!("per-person-{tag}"));
        std::fs::write(home.join("config.toml"), INSTALL).unwrap();
        let mut st = State::default();
        st.registry.add_human("ann", "Ann", "ann@x");
        let yuki = st.registry.add_human("yuki", "Yuki", "yuki@x");
        let sam = st.registry.add_human("sam", "Sam", "sam@x");
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        st.registry.add_instance(&sam, "s1", 2, "s1@x");
        save_state(&home, &st).unwrap();
        ChatProviders::open(&home)
            .add(&yuki, "yukis-router", openrouter("z-ai/glm-5"), 1)
            .unwrap();
        let cfg = crate::providers::load_config(&home).unwrap();
        (home, cfg, st)
    }

    fn j1() -> InstanceKey {
        InstanceKey::new("yuki", "j1")
    }

    fn s1() -> InstanceKey {
        InstanceKey::new("sam", "s1")
    }

    fn assigned(st: &mut State, key: &InstanceKey, provider: &str) {
        st.providers.agents.insert(
            key.to_string(),
            Assignment {
                provider: provider.into(),
                model: None,
            },
        );
    }

    /// **A first run with no AI, then its person adds one in Setup** (#2123;
    /// j2's review of #2129): j1, with nothing recorded, runs on it -- through
    /// the resolver a turn uses, and on its Agent Config card -- and stays on
    /// it when a second is added, and when a new agent is made on another.
    #[test]
    fn a_stranded_agent_runs_on_the_first_ai_its_person_adds_and_stays_there() {
        let home = vilago_core::test_support::scratch("per-person-stranded");
        std::fs::write(home.join("config.toml"), "[providers]\n").unwrap();
        let mut st = State::default();
        let yuki = st.registry.add_human("yuki", "Yuki", "yuki@x");
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        save_state(&home, &st).unwrap();
        let cfg = crate::providers::load_config(&home).unwrap();
        let Err(e) = provider_for(&home, &cfg, &st, &j1()) else {
            panic!("j1 ran on something before anything was added");
        };
        assert!(e.is::<NothingToRunOn>(), "{e:#}");

        ChatProviders::open(&home)
            .add(&yuki, "yukis-router", openrouter("z-ai/glm-5"), 10)
            .unwrap();
        let on = |st: &State, key: &InstanceKey| {
            provider_for(&home, &cfg, st, key)
                .map(|c| c.name)
                .map_err(|e| format!("{e:#}"))
        };
        assert_eq!(on(&st, &j1()), Ok("yukis-router".to_string()));
        let facts = crate::agentcard::facts_for(&home, &cfg, &st, &yuki, None).unwrap();
        assert!(
            facts["agents"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["agent"] == "j1" && a["provider"] == "yukis-router"),
            "j1 isn't on its Agent Config card: {facts}"
        );

        ChatProviders::open(&home)
            .add(&yuki, "yukis-other", openrouter("z-ai/glm-5"), 20)
            .unwrap();
        assert_eq!(
            on(&st, &j1()),
            Ok("yukis-router".to_string()),
            "a second add moved it"
        );

        // **A new agent, made on the second**, as `record_agent` makes one.
        st.registry.add_instance(&yuki, "j2", 2, "j2@x");
        let j2 = InstanceKey::new("yuki", "j2");
        crate::turn::keep_agents_where_they_run(&home, &mut st, &j2);
        crate::turn::remember_provider(
            &mut st,
            &j2,
            Assignment {
                provider: "yukis-other".into(),
                model: None,
            },
        );
        assert_eq!(
            on(&st, &j1()),
            Ok("yukis-router".to_string()),
            "making j2 moved j1"
        );
        assert_eq!(on(&st, &j2), Ok("yukis-other".to_string()));
    }

    /// **Resolves for Yuki's agent until it is removed**, and never for Sam's.
    #[test]
    fn a_chat_provider_resolves_for_its_person_only_and_stops_when_removed() {
        let (home, cfg, mut st) = home("resolve");
        assigned(&mut st, &j1(), "yukis-router");
        assigned(&mut st, &s1(), "yukis-router");
        let c = provider_for(&home, &cfg, &st, &j1()).expect("Yuki's agent runs on it");
        assert_eq!(c.name, "yukis-router");
        assert_eq!(c.paid_by, Some(vilago_core::HumanId("yuki".into())));
        assert!(
            c.provider.describe().contains("openrouter.ai"),
            "{}",
            c.provider.describe()
        );
        assert!(
            provider_for(&home, &cfg, &st, &s1()).is_err(),
            "Sam's agent resolved Yuki's provider"
        );

        ChatProviders::open(&home)
            .remove(&vilago_core::HumanId("yuki".into()), "yukis-router", 2)
            .unwrap();
        assert!(
            provider_for(&home, &cfg, &st, &j1()).is_err(),
            "a removed provider still resolves"
        );
    }

    /// **A Claude provider added from chat** (#794) resolves for its person's
    /// agent once named: the Claude CLI, no `bin` of its own, the model it was
    /// added with, and its token in `secrets/<person>-<name>`, derived and
    /// never taken from the line. It moves no agent that did not name it, and
    /// is never another person's.
    #[test]
    fn a_claude_provider_from_chat_resolves_with_its_own_token_and_moves_nobody() {
        let (home, cfg, mut st) = home("claude");
        let yuki = vilago_core::HumanId("yuki".into());
        ChatProviders::open(&home)
            .add(&yuki, "claude-yuki", Added::claude("sonnet"), 2)
            .unwrap();
        assert_eq!(
            provider_for(&home, &cfg, &st, &j1()).unwrap().name,
            "install",
            "adding it moved an agent that named nothing"
        );

        assigned(&mut st, &j1(), "claude-yuki");
        assigned(&mut st, &s1(), "claude-yuki");
        let c = provider_for(&home, &cfg, &st, &j1()).expect("Yuki's agent runs on it");
        assert_eq!(c.name, "claude-yuki");
        assert_eq!(c.paid_by, Some(yuki.clone()));
        let config::Provider::ClaudeCode {
            model,
            bin,
            credentials,
            oauth_token_file,
        } = &c.provider
        else {
            panic!("not the Claude CLI: {}", c.provider.describe())
        };
        assert_eq!(model.as_deref(), Some("sonnet"));
        assert_eq!(bin, &None);
        assert_eq!(credentials, &None);
        assert_eq!(
            oauth_token_file.as_deref(),
            Some(Path::new("secrets/yuki-claude-yuki"))
        );
        assert!(
            provider_for(&home, &cfg, &st, &s1()).is_err(),
            "Sam's agent resolved Yuki's Claude"
        );

        // The line carries no address, and reads back as it was written.
        let line = std::fs::read_to_string(home.join(FILE)).unwrap();
        let claude = line.lines().find(|l| l.contains("claude-yuki")).unwrap();
        assert!(!claude.contains("base_url"), "{claude}");
        assert_eq!(
            ChatProviders::open(&home).of(&yuki).unwrap()["claude-yuki"],
            Added::claude("sonnet")
        );
    }

    /// **`config check` checks a Claude provider from chat as it does one in
    /// `config.toml`** (#794): a token that is not there is wrong, and one
    /// that is there is listed by its path, never its contents.
    #[test]
    fn config_check_reads_a_claude_provider_from_chats_token() {
        let (home, cfg, _st) = home("claude-check");
        let yuki = vilago_core::HumanId("yuki".into());
        ChatProviders::open(&home)
            .add(&yuki, "claude-yuki", Added::claude("sonnet"), 2)
            .unwrap();
        let token = home.join("secrets/yuki-claude-yuki");
        let (_, wrong) = check_lines(&home, &cfg);
        assert!(
            wrong
                .iter()
                .any(|w| w.starts_with("claude-yuki (yuki's): reading the claude token at")),
            "{wrong:?}"
        );

        std::fs::create_dir_all(token.parent().unwrap()).unwrap();
        std::fs::write(&token, "sk-ant-oat01-NOT-A-REAL-TOKEN\n").unwrap();
        let (lines, wrong) = check_lines(&home, &cfg);
        assert!(
            !wrong.iter().any(|w| w.contains("claude token")),
            "{wrong:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains(&format!("token: {}", token.display()))),
            "{lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("NOT-A-REAL-TOKEN")),
            "the token was printed"
        );
    }

    /// **`config check` checks the CLI a person's Claude provider would
    /// spawn** (#794), with `find_agent_bin` as a turn does: a `bin` in their
    /// providers.toml that is not there is wrong, named by provider and
    /// person. A token in their own directory is read from there.
    #[test]
    fn config_check_reads_the_cli_a_persons_claude_provider_names() {
        let (home, cfg, _st) = home("claude-bin");
        let gone = home.join("no-such-claude");
        let dir = config::Config::person_dir(&home, "yuki");
        std::fs::create_dir_all(dir.join("secrets")).unwrap();
        std::fs::write(
            config::Config::person_path(&home, "yuki"),
            format!(
                "[providers.yukis-claude]\nkind = \"claude-code\"\nbin = {:?}\n\
                 oauth_token_file = \"secrets/t\"\n",
                gone.display().to_string()
            ),
        )
        .unwrap();
        std::fs::write(dir.join("secrets/t"), "sk-ant-oat01-NOT-A-REAL-TOKEN\n").unwrap();

        let (lines, wrong) = check_lines(&home, &cfg);
        assert!(
            wrong
                .iter()
                .any(|w| w.starts_with("yukis-claude (yuki's): ")
                    && w.contains(&gone.display().to_string())),
            "{wrong:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l == &format!("    token: {}", dir.join("secrets/t").display())),
            "{lines:?}"
        );
    }

    /// **A name that could leave `secrets/` is refused on read too**, as it is
    /// on write (deploy, on #397): a line written past the store names a key
    /// file as much as one written through it.
    #[test]
    fn a_bad_name_written_past_the_store_is_not_used() {
        let (home, cfg, _) = home("badname");
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(home.join(FILE))
            .unwrap();
        writeln!(
            f,
            r#"{{"event":"added","at":3,"person":"yuki","name":"../sam-openrouter","kind":"openai-compatible","base_url":"https://openrouter.ai/api/v1","model":"m"}}"#
        )
        .unwrap();
        let choices =
            Choices::for_person(&home, &cfg, &vilago_core::HumanId("yuki".into())).unwrap();
        assert!(choices.get("../sam-openrouter", None).is_none());
        assert!(
            choices
                .unused
                .iter()
                .any(|u| u.contains("is not a provider name")),
            "{:?}",
            choices.unused
        );
    }

    /// **Added from chat, used only when named**: an agent with nothing
    /// recorded stays on the install's provider.
    #[test]
    fn a_chat_provider_moves_no_agent_that_did_not_ask_for_it() {
        let (home, cfg, st) = home("unnamed");
        let c = provider_for(&home, &cfg, &st, &j1()).unwrap();
        assert_eq!(c.name, "install");
    }

    /// **A clash goes to the operator's provider, and is said**; so is a
    /// provider in the file that would be refused if it were added now.
    #[test]
    fn a_name_the_install_uses_resolves_to_the_installs_and_says_so() {
        let (home, cfg, mut st) = home("clash");
        let yuki = vilago_core::HumanId("yuki".into());
        ChatProviders::open(&home)
            .add(&yuki, "install", openrouter("z-ai/glm-5"), 2)
            .unwrap();
        assigned(&mut st, &j1(), "install");
        let c = provider_for(&home, &cfg, &st, &j1()).unwrap();
        assert!(
            c.provider.describe().contains("127.0.0.1:9"),
            "the chat provider won the clash: {}",
            c.provider.describe()
        );
        assert_eq!(
            c.paid_by, None,
            "and it is the install's, paid by nobody's own"
        );

        // Written past the store's own check, as a hand edit would be.
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(home.join(FILE))
            .unwrap();
        writeln!(
            f,
            r#"{{"event":"added","at":3,"person":"yuki","name":"sonnet","kind":"codex","base_url":"https://openrouter.ai/api/v1","model":"sonnet"}}"#
        )
        .unwrap();

        let choices = Choices::for_person(&home, &cfg, &yuki).unwrap();
        let said = choices.unused.join("\n");
        assert!(
            said.contains("install, added from chat by yuki, is not used: config.toml defines"),
            "{said}"
        );
        assert!(
            said.contains("sonnet")
                && said.contains("a codex provider has no base_url and is never keyless"),
            "{said}"
        );
        assert!(choices.get("sonnet", None).is_none());
        let (lines, wrong) = check_lines(&home, &cfg);
        assert!(wrong.is_empty(), "{wrong:?}");
        assert!(
            lines
                .iter()
                .any(|l| l.contains("not used: install, added from chat by yuki")),
            "{lines:?}"
        );
    }

    /// **`config check` says where each came from and whose it is.**
    #[test]
    fn config_check_names_the_origin_and_the_owner() {
        let (home, cfg, _) = home("check");
        let (lines, wrong) = check_lines(&home, &cfg);
        assert!(wrong.is_empty(), "{wrong:?}");
        assert_eq!(
            lines,
            vec![
                "  provider yukis-router (yuki's, added from chat): routed, z-ai/glm-5 at \
                 https://openrouter.ai/api/v1, key from secrets/yuki-yukis-router"
                    .to_string()
            ]
        );
    }

    /// **`config check` says what each agent runs on**, from the turn's own
    /// `provider_for` (#837): it said "every agent takes the install's
    /// provider" while every agent was on a person's own.
    #[test]
    fn config_check_says_what_each_agent_actually_runs_on() {
        let (home, cfg, mut st) = home("agents");
        assigned(&mut st, &j1(), "yukis-router");
        save_state(&home, &st).unwrap();
        let (lines, wrong) = agent_lines(&home, &cfg);
        assert!(wrong.is_empty(), "{wrong:?}");
        assert!(
            lines.contains(&"  agent yuki/j1 runs on yukis-router".to_string()),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"  agent sam/s1 runs on install".to_string()),
            "{lines:?}"
        );
    }

    /// **An install with no providers of its own, and an agent whose person
    /// has none either** (#837): the install loads, because Yuki has his own,
    /// and Sam's agent is named as having nothing to run on -- by the check,
    /// and in the turn's own words.
    #[test]
    fn with_no_install_providers_an_agent_with_nothing_is_a_finding() {
        let (home, _, st) = home("no-install");
        std::fs::write(home.join("config.toml"), "[providers]\n").unwrap();
        let cfg = crate::providers::load_config(&home).expect("Yuki's own is enough to load");
        let (lines, wrong) = agent_lines(&home, &cfg);
        assert!(
            lines.contains(&"  agent sam/s1: nothing to run on".to_string()),
            "{lines:?}"
        );
        assert!(
            wrong
                .iter()
                .any(|w| w.contains("sam/s1 has nothing to run on")),
            "{wrong:?}"
        );
        let Err(e) = provider_for(&home, &cfg, &st, &s1()) else {
            panic!("Sam's agent resolved a provider");
        };
        let e = format!("{e:#}");
        assert!(e.contains("config.toml defines no providers"), "{e}");
    }

    /// **One person's broken providers.toml does not stop everybody** (review
    /// of #858): with no install providers, the load asks whether anybody has
    /// their own, and Sam's malformed file refused the load -- which runs
    /// every turn, so Yuki's agents stopped too. It now loads on Yuki's, and
    /// `config check` still names Sam's file.
    #[test]
    fn one_persons_broken_file_does_not_stop_the_install_loading() {
        let (home, _, _) = home("broken-person");
        std::fs::write(home.join("config.toml"), "[providers]\n").unwrap();
        // Both people's own are files here, so the load reads them: a
        // provider added from chat answers before any file is read.
        ChatProviders::open(&home)
            .remove(&vilago_core::HumanId("yuki".into()), "yukis-router", 2)
            .unwrap();
        let yuki = config::Config::person_path(&home, "yuki");
        std::fs::create_dir_all(yuki.parent().unwrap()).unwrap();
        std::fs::write(&yuki, INSTALL).unwrap();
        let sam = config::Config::person_path(&home, "sam");
        std::fs::create_dir_all(sam.parent().unwrap()).unwrap();
        std::fs::write(&sam, "[providers.mine\nthis is not toml").unwrap();
        let cfg = crate::providers::load_config(&home).expect("Yuki's own still loads the install");
        let (_, wrong) = check_lines(&home, &cfg);
        assert!(
            wrong.iter().any(|w| w.starts_with("sam's providers:")),
            "{wrong:?}"
        );

        // **Sam's broken file alone is nobody having their own**, which since
        // #2123 is an install with no AI yet: it loads, and Sam's typo is
        // still named rather than stopping everybody.
        std::fs::remove_file(&yuki).unwrap();
        let cfg = crate::providers::load_config(&home).expect("an install with no AI loads");
        let (_, wrong) = check_lines(&home, &cfg);
        assert!(
            wrong.iter().any(|w| w.starts_with("sam's providers:")),
            "{wrong:?}"
        );
    }

    /// **Whose key pictures and calls use** (#837): a person's own, said as
    /// winning over the install's.
    #[test]
    fn config_check_says_a_persons_own_key_makes_their_pictures() {
        let (home, _, _) = home("own-key");
        let yuki = vilago_core::HumanId("yuki".into());
        let name = vilago_core::keycards::provider_kind("openrouter")
            .unwrap()
            .name_for(&yuki);
        ChatProviders::open(&home)
            .add(&yuki, &name, openrouter("z-ai/glm-5"), 1)
            .unwrap();
        let path = home.join(key_file(&yuki, &name));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "sk-test").unwrap();
        assert_eq!(
            own_key_lines(&home),
            vec![
                "  pictures for yuki's agents: their own key, openrouter-yuki (it wins over [images])"
                    .to_string()
            ]
        );
    }

    /// **The install's providers of a card's kind, by address** (#837), with
    /// or without a trailing slash, and not another address.
    #[test]
    fn the_installs_provider_of_a_kind_is_found_by_its_address() {
        let cfg: config::Config = toml::from_str(
            "[providers.openrouter]\nkind = \"openai-compatible\"\n\
             base_url = \"https://OpenRouter.ai/api/v1/\"\nmodel = \"m\"\n\n\
             [providers.local]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let k = vilago_core::keycards::provider_kind("openrouter").unwrap();
        assert_eq!(install_of_kind(&cfg, k), vec!["openrouter".to_string()]);
        let ollama = vilago_core::keycards::provider_kind("ollama").unwrap();
        assert!(install_of_kind(&cfg, ollama).is_empty());
    }

    /// The tool context an agent's turn is given, from `tool_wiring` itself.
    fn ctx_for(
        home: &Path,
        cfg: &config::Config,
        st: &State,
        key: &InstanceKey,
    ) -> vilago_tools::ToolCtx {
        let activity = std::sync::Arc::new(std::sync::Mutex::new(
            vilago_core::activity::State::armed(std::time::Instant::now(), 1),
        ));
        let conv = ConvId(format!("d:{}", key.human.0));
        let (make, _) = tool_wiring(Wiring {
            routed: false,
            follows: &[],
            home,
            cfg: Some(cfg),
            key,
            conv: &conv,
            conv_name: "their one-to-one",
            // A message the person typed (#2037): what `create_agent` is made on.
            turn: &vilago_core::TurnId::message("test"),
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
        make()
    }

    /// **Sam's agent is not offered Yuki's provider, and cannot be given it**,
    /// through the two tools that choose one and through the harness's own
    /// checks behind them. Yuki's agent can.
    #[test]
    fn another_persons_provider_is_not_offered_and_cannot_be_assigned() {
        let (home, cfg, st) = home("tools");
        let tools = vilago_tools::Registry::standard();
        let create = serde_json::json!({
            "purpose": "watch the deploys",
            "preamble": "You watch the deploys.",
            "provider": "yukis-router"
        });
        let edit = serde_json::json!({"provider": "yukis-router"});

        let sams = ctx_for(&home, &cfg, &st, &s1());
        assert!(
            !sams.providers.iter().any(|(n, _)| n == "yukis-router"),
            "{:?}",
            sams.providers
        );
        for (tool, args) in [("create_agent", &create), ("edit_agent", &edit)] {
            let out = tools.call(&sams, tool, args).text().to_string();
            assert!(
                out.contains("there is no provider called \"yukis-router\""),
                "{tool}: {out}"
            );
        }
        assert!(sams
            .questions
            .provisioning
            .waiting_all()
            .unwrap()
            .is_empty());
        assert!(sams.questions.edits.waiting_all().unwrap().is_empty());

        let yukis = ctx_for(&home, &cfg, &st, &j1());
        assert!(
            yukis.providers.iter().any(|(n, _)| n == "yukis-router"),
            "{:?}",
            yukis.providers
        );
        let out = tools
            .call(&yukis, "create_agent", &create)
            .text()
            .to_string();
        assert!(!out.contains("there is no provider"), "{out}");
        // Made at once, with no card (#2037): allowed, for the harness to make.
        assert!(
            yukis
                .questions
                .provisioning
                .waiting_all()
                .unwrap()
                .is_empty(),
            "{out}"
        );
        assert_eq!(
            yukis.questions.provisioning.pending().unwrap().len(),
            1,
            "{out}"
        );

        // And the harness's own checks, which a proposal reaches whatever the
        // tool said.
        let sam = vilago_core::HumanId("sam".into());
        let sams_choices = Choices::for_person(&home, &cfg, &sam).unwrap();
        let req = vilago_core::Pending {
            kind: vilago_core::AgentKind::Agent,
            seq: 1,
            proposal: 1,
            human: sam.clone(),
            asked_by: vilago_core::AgentId("s1".into()),
            conv: ConvId("d:sam".into()),
            purpose: "watch the deploys".into(),
            provider: Some("yukis-router".into()),
            model: None,
            room: false,
            persona: Default::default(),
            job: None,
            card: None,
            request: None,
            row: None,
        };
        assert!(assignment_for(&sams_choices, &st, &sam, &req).is_err());
        let changes = vilago_core::edits::Changes {
            provider: Some("yukis-router".into()),
            ..Default::default()
        };
        assert!(target_assignment(&home, &cfg, &st, &s1(), &changes).is_err());
        assert!(target_assignment(&home, &cfg, &st, &j1(), &changes).is_ok());
    }
}

/// **The founder's subscriptions are everyone's to run on** (#996; Yuki,
/// 2026-10-11): on every person's list, paid by the founder, after a
/// person's own.
#[cfg(test)]
mod the_founders {
    use super::the_store::openrouter;
    use super::*;
    use crate::state::save_state;
    use crate::state::Assignment;
    use crate::state::State;

    const INSTALL: &str = "[providers.install]\nkind = \"openai-compatible\"\n\
        base_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m\"\n";

    fn h(id: &str) -> vilago_core::HumanId {
        vilago_core::HumanId(id.into())
    }

    /// Yuki runs the install (j1); Mia (m1) and Sam (s1) have nothing of
    /// their own. Yuki linked his call key, then Claude, and his
    /// providers.toml names `yukis-box`.
    fn home(tag: &str) -> (PathBuf, config::Config, State) {
        let home = vilago_core::test_support::scratch(&format!("founders-{tag}"));
        std::fs::write(home.join("config.toml"), INSTALL).unwrap();
        let mut st = State::default();
        let yuki = st.registry.add_human("yuki", "Yuki", "yuki@x");
        let mia = st.registry.add_human("mia", "Mia", "mia@x");
        let sam = st.registry.add_human("sam", "Sam", "sam@x");
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        st.registry.add_instance(&mia, "m1", 2, "m1@x");
        st.registry.add_instance(&sam, "s1", 3, "s1@x");
        save_state(&home, &st).unwrap();
        let store = ChatProviders::open(&home);
        store
            .add(&yuki, "openai-yuki", openrouter("gpt-live-1.2"), 10)
            .unwrap();
        store
            .add(&yuki, "claude-yuki", Added::claude("sonnet"), 20)
            .unwrap();
        let dir = config::Config::person_dir(&home, "yuki");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            config::Config::person_path(&home, "yuki"),
            "[providers.yukis-box]\nkind = \"openai-compatible\"\n\
             base_url = \"http://yukis-box/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let cfg = crate::providers::load_config(&home).unwrap();
        (home, cfg, st)
    }

    fn origin_of(c: &Choices, name: &str) -> Option<Origin> {
        c.each().find(|(n, _, _)| *n == name).map(|(_, o, _)| o)
    }

    #[test]
    fn another_person_is_offered_the_founders_providers() {
        let (home, cfg, mut st) = home("offered");
        let mias = Choices::for_person(&home, &cfg, &h("mia")).unwrap();
        let claude = mias
            .get("claude-yuki", None)
            .expect("Yuki's Claude is Mia's to choose");
        assert_eq!(claude.paid_by, Some(h("yuki")));
        assert_eq!(claude.base, home, "his token is read where it lies");
        assert_eq!(origin_of(&mias, "claude-yuki"), Some(Origin::Founder));
        let boxed = mias
            .get("yukis-box", None)
            .expect("and his providers.toml's");
        assert_eq!(boxed.paid_by, Some(h("yuki")));
        assert_eq!(boxed.base, config::Config::person_dir(&home, "yuki"));

        st.providers.agents.insert(
            "mia/m1".into(),
            Assignment {
                provider: "claude-yuki".into(),
                model: None,
            },
        );
        let c = provider_for(&home, &cfg, &st, &InstanceKey::new("mia", "m1"))
            .expect("Mia's agent runs on Yuki's Claude");
        assert_eq!(c.paid_by, Some(h("yuki")));
        let config::Provider::ClaudeCode {
            oauth_token_file, ..
        } = &c.provider
        else {
            panic!("not the Claude CLI: {}", c.provider.describe())
        };
        assert_eq!(
            oauth_token_file.as_deref(),
            Some(Path::new("secrets/yuki-claude-yuki"))
        );
    }

    #[test]
    fn the_founders_call_key_is_not_offered() {
        let (home, cfg, _) = home("callkey");
        let mias = Choices::for_person(&home, &cfg, &h("mia")).unwrap();
        assert!(mias.get("openai-yuki", None).is_none());
    }

    /// **A person's own wins a name, and so does the install's.**
    #[test]
    fn a_persons_own_and_the_installs_win_a_name() {
        let (home, _, _) = home("clash");
        ChatProviders::open(&home)
            .add(&h("mia"), "claude-yuki", Added::claude("opus"), 30)
            .unwrap();
        std::fs::write(
            home.join("config.toml"),
            format!(
                "{INSTALL}[providers.yukis-box]\nkind = \"openai-compatible\"\n\
                 base_url = \"http://install-box/v1\"\nmodel = \"m\"\n"
            ),
        )
        .unwrap();
        let cfg2 = crate::providers::load_config(&home).unwrap();
        let mias = Choices::for_person(&home, &cfg2, &h("mia")).unwrap();
        assert_eq!(
            mias.get("claude-yuki", None).unwrap().paid_by,
            Some(h("mia"))
        );
        assert_eq!(mias.get("yukis-box", None).unwrap().paid_by, None);
    }

    #[test]
    fn the_founders_own_choices_are_unchanged() {
        let (home, cfg, _) = home("own");
        let yukis = Choices::for_person(&home, &cfg, &h("yuki")).unwrap();
        assert_eq!(origin_of(&yukis, "claude-yuki"), Some(Origin::Chat));
        assert_eq!(origin_of(&yukis, "yukis-box"), Some(Origin::Person));
        assert!(yukis.each().all(|(_, o, _)| o != Origin::Founder));
    }

    /// **Review focus 3**: Yuki's file not parsing costs Mia nothing.
    #[test]
    fn an_unreadable_founders_file_breaks_nobody_elses_choices() {
        let (home, cfg, _) = home("unreadable");
        std::fs::write(config::Config::person_path(&home, "yuki"), "not = [toml").unwrap();
        let mias = Choices::for_person(&home, &cfg, &h("mia")).expect("Mia's still load");
        assert!(mias.get("claude-yuki", None).is_some());
        assert!(mias.get("install", None).is_some());
    }

    /// **Review focus 4**: no state, no founder, nothing shared.
    #[test]
    fn with_no_state_nothing_is_shared() {
        let (home, cfg, _) = home("nostate");
        std::fs::remove_file(home.join("state.json")).unwrap();
        let mias = Choices::for_person(&home, &cfg, &h("mia")).unwrap();
        assert!(mias.get("claude-yuki", None).is_none());
        assert!(mias.get("install", None).is_some());
    }

    /// **`config check` lists the founder's once, under the founder**, and
    /// says whose an agent on one is paid by.
    #[test]
    fn config_check_lists_the_founders_once_and_names_the_payer() {
        let (home, cfg, mut st) = home("check");
        st.providers.agents.insert(
            "mia/m1".into(),
            Assignment {
                provider: "claude-yuki".into(),
                model: None,
            },
        );
        save_state(&home, &st).unwrap();
        let (lines, _) = check_lines(&home, &cfg);
        assert_eq!(
            lines
                .iter()
                .filter(|l| l.starts_with("  provider claude-yuki ("))
                .count(),
            1,
            "{lines:?}"
        );
        let (agents, _) = agent_lines(&home, &cfg);
        assert!(
            agents.contains(&"  agent mia/m1 runs on claude-yuki (yuki's)".to_string()),
            "{agents:?}"
        );
        // Sam, with nothing recorded and nothing of his own, is on the
        // install's only provider, and no payer is named.
        assert!(
            agents.contains(&"  agent sam/s1 runs on install".to_string()),
            "{agents:?}"
        );
    }

    /// **When each provider was linked**: a model change keeps the time;
    /// removing and adding again moves it.
    #[test]
    fn a_link_is_when_it_was_added() {
        let (home, _, _) = home("linked");
        let store = ChatProviders::open(&home);
        store
            .replace(&h("yuki"), "claude-yuki", Added::claude("opus"), 40)
            .unwrap();
        assert_eq!(store.linked_of(&h("yuki")).unwrap()["claude-yuki"], 20);
        store.remove(&h("yuki"), "claude-yuki", 50).unwrap();
        store
            .add(&h("yuki"), "claude-yuki", Added::claude("sonnet"), 60)
            .unwrap();
        assert_eq!(store.linked_of(&h("yuki")).unwrap()["claude-yuki"], 60);
        assert!(store.linked_of(&h("mia")).unwrap().is_empty());
    }
}
