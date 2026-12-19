//! Which effort levels a model has, **asked of the provider that will run it**.
//!
//! Every provider this harness talks to can answer this about its own models,
//! and the four answers disagree with each other and with every third-party
//! catalogue. MEASURED 2026-09-19:
//!
//! | source | says about gpt-5.6-terra |
//! |---|---|
//! | `codex debug models` | `low, medium, high, xhigh, max, ultra` |
//! | models.dev | `none, low, medium, high, xhigh, max` |
//! | OpenRouter | no `ultra` |
//! | the API itself, probed | accepted `none`, rejected `minimal` |
//!
//! `ultra` exists on that model and appears in neither third party. `none` is
//! accepted by the API and appears in neither CLI catalogue. Claude Code says
//! haiku supports no effort at all, where models.dev calls it a reasoning
//! model. An earlier cut of this work read models.dev and was wrong about both
//! of this install's configured models, in opposite directions.
//!
//! So: ask the provider. Each parser below is written against bytes captured
//! from the real tool, kept verbatim in the tests.
//!
//! **Nothing here runs during a turn.** Two of the three sources are process
//! spawns and one of them starts a real Claude Code session -- MEASURED at
//! roughly 40 seconds. A turn reads the cache this writes, and a turn with no
//! cache is not checked at all.
//!
//! Three things fill it (#85), and none of them is a turn: `vilago setup`,
//! which was already asking as part of proving the login and threw the answer
//! away; a background task at boot, for a provider the cache holds nothing
//! for; and `vilago models`, which a person types to re-ask everything.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What one provider says about the models it serves.
///
/// **An empty vector is not the same as a missing key.** Claude Code reports
/// haiku with no `supportedEffortLevels` at all, which means that model takes
/// no effort -- so any level is wrong for it. A model this file has never
/// heard of is a different situation and must not be refused.
pub type Rungs = BTreeMap<String, Vec<String>>;

/// The cached answers, keyed `provider/model`.
#[derive(Default, Serialize, Deserialize)]
pub struct Ladders {
    #[serde(default)]
    pub by_model: Rungs,
}

/// What the cache can say about one level on one model.
#[derive(Debug, PartialEq)]
pub enum Check {
    /// The provider named a ladder and this rung is on it.
    OnTheLadder,
    /// The provider named a ladder and this rung is not on it. `has` is empty
    /// when the model takes no effort at all.
    NotOnTheLadder { has: Vec<String> },
    /// Nothing has been cached for this model. **Not a refusal** -- it is the
    /// ordinary state before the first `vilago models refresh`.
    Unknown,
}

pub fn path(home: &Path) -> PathBuf {
    home.join("efforts.json")
}

fn key(provider: &str, model: &str) -> String {
    format!("{provider}/{model}")
}

impl Ladders {
    /// `Ok(None)` when there is no cache yet. **`Err` when there is one and it
    /// cannot be read**, which is a different situation and must be said out
    /// loud: both end in no check, and collapsing them means a cache corrupted
    /// by an interrupted refresh silently disables the check for ever. Raised
    /// in review of the first cut, where the two were one `.ok()?`.
    pub fn load(home: &Path) -> Result<Option<Self>> {
        let p = path(home);
        let b = match std::fs::read(&p) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("reading {}", p.display())),
        };
        serde_json::from_slice(&b)
            .map(Some)
            .with_context(|| format!("{} is not a readable effort cache", p.display()))
    }

    /// **Read, change and write under one lock** (#356).
    ///
    /// `change` is handed what is on disk now -- `Ok(None)` for no cache, `Err`
    /// for one that cannot be read, as [`Ladders::load`] tells them apart --
    /// and returns the cache to write, which is also returned. The lock is
    /// `vilago_core::atomic`'s: the write is a synced temporary renamed over
    /// the file, and a second writer waits for the first instead of loading a
    /// copy the first is about to replace.
    ///
    /// It replaces `save`, which renamed a per-writer temporary over the file
    /// with no lock around the load before it. Every writer loaded, changed and
    /// saved, so two at once kept only the last one's change -- the window
    /// `record_ladder` documents, and `vilago models` held its copy for the
    /// forty seconds its asks take.
    pub fn update<F>(home: &Path, change: F) -> Result<Self>
    where
        F: FnOnce(Result<Option<Self>>) -> Result<Self>,
    {
        let lock = vilago_core::atomic::Locked::take(&path(home))?;
        let next = change(Self::load(home))?;
        lock.replace(&serde_json::to_vec_pretty(&next)?, None)?;
        Ok(next)
    }

    pub fn put(&mut self, provider: &str, rungs: Rungs) {
        for (model, levels) in rungs {
            self.by_model.insert(key(provider, &model), levels);
        }
    }

    /// Whether this provider has EVER been asked and answered.
    ///
    /// **The question the background top-up asks, and deliberately not "is
    /// this model known".** A provider answers with its whole catalogue, so a
    /// model missing from it is the provider saying it does not serve that
    /// model -- asking again returns the same answer and costs another 40
    /// seconds. Re-asking on a model the provider has never heard of would
    /// spawn a CLI at every boot for ever. A model genuinely newer than the
    /// cache is what `vilago models` is for, and the refusal message says so.
    pub fn knows_anything_about(&self, provider: &str) -> bool {
        let prefix = format!("{provider}/");
        self.by_model.keys().any(|k| k.starts_with(&prefix))
    }

    pub fn rungs(&self, provider: &str, model: &str) -> Option<&[String]> {
        self.by_model
            .get(&key(provider, model))
            .map(|v| v.as_slice())
    }

    pub fn check(&self, provider: &str, model: &str, effort: &str) -> Check {
        match self.rungs(provider, model) {
            None => Check::Unknown,
            Some(rungs) if rungs.iter().any(|r| r == effort) => Check::OnTheLadder,
            Some(rungs) => Check::NotOnTheLadder {
                has: rungs.to_vec(),
            },
        }
    }
}

// ---------------------------------------------------------------------------
// The three parsers. Pure, so the shapes can be tested against captured bytes
// without spawning anything.
// ---------------------------------------------------------------------------

/// Claude Code's `list_models` control response.
///
/// **Indexed by BOTH `value` and `resolvedModel`.** The reply carries an alias
/// (`sonnet`) and what it resolves to (`claude-sonnet-5`), and `config.toml`
/// may name either -- this install names the resolved form. Storing one would
/// silently miss the other.
///
/// A model with no `supportedEffortLevels` is recorded as an EMPTY ladder, not
/// skipped: MEASURED, haiku comes back without the field, and that is the
/// provider saying the model takes no effort.
pub fn parse_claude(out: &[u8]) -> Result<Rungs> {
    let mut rungs = Rungs::new();
    for line in out.split(|b| *b == b'\n') {
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(line) else {
            continue;
        };
        if v.get("type").and_then(|t| t.as_str()) != Some("control_response") {
            continue;
        }
        // Doubly nested: the envelope's `response` holds the control reply,
        // whose own `response` holds the payload.
        let Some(models) = v
            .pointer("/response/response/models")
            .and_then(|m| m.as_array())
        else {
            continue;
        };
        for m in models {
            // **Read from the `supportsEffort` boolean the provider sends,
            // not inferred from a missing list.** MEASURED: sonnet arrives
            // with `"supportsEffort":true` and a list; haiku arrives with
            // neither field, which is the provider saying it takes none.
            // Inferring "empty" from an absent list would also swallow a shape
            // nobody has seen -- supports-effort-but-named-no-levels -- and
            // record it as "refuses everything", which is the expensive
            // direction to be wrong in. That shape is left UNRECORDED, so it
            // reads as Unknown and refuses nothing.
            let listed = m.get("supportedEffortLevels").and_then(|l| l.as_array());
            let levels: Vec<String> =
                match (m.get("supportsEffort").and_then(|b| b.as_bool()), listed) {
                    (_, Some(a)) => a
                        .iter()
                        .filter_map(|s| s.as_str().map(str::to_string))
                        .collect(),
                    (Some(true), None) => continue,
                    _ => Vec::new(),
                };
            for field in ["value", "resolvedModel"] {
                if let Some(name) = m.get(field).and_then(|s| s.as_str()) {
                    rungs.insert(name.to_string(), levels.clone());
                }
            }
        }
        return Ok(rungs);
    }
    anyhow::bail!("no control_response with a model list in Claude Code's output")
}

/// `codex debug models`, whose rungs are objects carrying a description.
pub fn parse_codex(out: &[u8]) -> Result<Rungs> {
    let v: serde_json::Value =
        serde_json::from_slice(out).context("codex debug models did not return JSON")?;
    let models = v
        .get("models")
        .and_then(|m| m.as_array())
        .context("codex debug models has no `models` array")?;
    let mut rungs = Rungs::new();
    for m in models {
        let Some(slug) = m.get("slug").and_then(|s| s.as_str()) else {
            continue;
        };
        let levels = m
            .get("supported_reasoning_levels")
            .and_then(|l| l.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|o| o.get("effort").and_then(|e| e.as_str()))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        rungs.insert(slug.to_string(), levels);
    }
    Ok(rungs)
}

/// **One model a provider lists**, as the Agent Config card offers it (#496):
/// the id the harness passes as the model, and the provider's own name for
/// it when it gives one.
///
/// **And what it can take (#539)**: its whole window in tokens, the most it
/// writes in one reply, the kinds of input it reads, and whether it calls
/// tools. From the provider's own `/models` (OpenRouter gives all four) or
/// from models.dev by the provider's address ([`fill_from_models_dev`]).
/// `None` or empty when neither says, and every use then does what it did
/// before these existed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Listed {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u64>,
    /// `"text"`, `"image"`, ... as the source spells them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<bool>,
    /// What it writes: `"text"`, `"image"`, ... (#625). A model that writes
    /// pictures or sound and no text cannot answer in a chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<Vec<String>>,
    /// Whether it reasons before it answers (#625).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    /// The day it was released, or first listed where that is all the source
    /// says, as `YYYY-MM-DD` (#625).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released: Option<String>,
    /// Dollars per million tokens (#625).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<Price>,
}

/// What a model costs: dollars per million tokens read and written.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Price {
    pub input: f64,
    pub output: f64,
}

impl Listed {
    /// Whether it reads pictures; `None` when nothing said what it reads.
    pub fn sees_images(&self) -> Option<bool> {
        self.input.as_ref().map(|i| i.iter().any(|k| k == "image"))
    }

    /// No fact at all: what a plain `/models` listing gives.
    pub fn says_nothing(&self) -> bool {
        self.context.is_none()
            && self.max_output.is_none()
            && self.input.is_none()
            && self.tools.is_none()
    }
}

/// **Fill in what models.dev says about each model the list says nothing
/// about** (#539), when models.dev lists exactly one provider at `base_url`
/// ([`vilago_core::Catalog::at_address`]). A model the list already
/// described is left as the provider said it.
pub fn fill_from_models_dev(models: &mut [Listed], base_url: &str, dev: &vilago_core::Catalog) {
    let Some(provider) = dev.at_address(base_url) else {
        return;
    };
    for m in models.iter_mut().filter(|m| m.says_nothing()) {
        let Some(d) = dev.get(provider, &m.id) else {
            continue;
        };
        m.context = (d.limit.context > 0).then_some(d.limit.context);
        m.max_output = (d.limit.output > 0).then_some(d.limit.output);
        m.input = d.modalities.as_ref().and_then(|x| x.input.clone());
        m.tools = Some(d.tool_call);
        // The rest only where the list said nothing of its own: a plain
        // `/models` can carry a `created` date, and the provider's word wins.
        if m.output.is_none() {
            m.output = d.modalities.as_ref().and_then(|x| x.output.clone());
        }
        if m.reasoning.is_none() {
            m.reasoning = Some(d.reasoning);
        }
        if m.released.is_none() {
            m.released = d.release_date.clone().filter(|r| !r.is_empty());
        }
        // models.dev's cost defaults to 0 when absent, so 0 and 0 is not
        // read as free.
        if m.price.is_none() && (d.cost.input > 0.0 || d.cost.output > 0.0) {
            m.price = Some(Price {
                input: d.cost.input,
                output: d.cost.output,
            });
        }
    }
}

/// **Whether models.dev could list `base_url` at all.** Its addresses are
/// public ones; a loopback or private address -- a local Ollama, a stand-in
/// in a test -- never matches, so the registry is not fetched for it.
pub fn could_be_in_models_dev(base_url: &str) -> bool {
    let Some(host) = reqwest::Url::parse(base_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
    else {
        return false;
    };
    match host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<std::net::IpAddr>()
    {
        // CGNAT's 100.64.0.0/10 (Tailscale gives out these) and IPv6
        // link-local fe80::/10 are local too (deploy's review of #551).
        Ok(std::net::IpAddr::V4(ip)) => {
            let [a, b, ..] = ip.octets();
            let cgnat = a == 100 && (b & 0xc0) == 64;
            !(ip.is_loopback() || ip.is_private() || ip.is_link_local() || cgnat)
        }
        Ok(std::net::IpAddr::V6(ip)) => {
            let link_local = (ip.segments()[0] & 0xffc0) == 0xfe80;
            !(ip.is_loopback() || ip.is_unique_local() || link_local)
        }
        Err(_) => host != "localhost" && !host.ends_with(".localhost") && !host.ends_with(".local"),
    }
}

/// **What one ask of a provider says**: the effort ladders, and every model it
/// lists (#496).
///
/// Two answers because they are not the same set. The ladder map leaves out a
/// model on purpose where the answer about its effort is unknown -- a Claude
/// model that says it takes effort and names no level, an OpenAI-compatible
/// model with no `reasoning` block -- so its keys are not the list of models,
/// and a card offering them would hide models the provider serves.
#[derive(Debug, Default)]
pub struct Answer {
    pub rungs: Rungs,
    pub models: Vec<Listed>,
}

/// Every model in Claude Code's `list_models` reply: its `value` (`sonnet`,
/// the name its own picker sets) and its `displayName`. The ladder map is
/// keyed by both `value` and `resolvedModel`, so a model chosen by `value`
/// finds its ladder.
pub fn list_claude(out: &[u8]) -> Result<Vec<Listed>> {
    for line in out.split(|b| *b == b'\n') {
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(line) else {
            continue;
        };
        if v.get("type").and_then(|t| t.as_str()) != Some("control_response") {
            continue;
        }
        let Some(models) = v
            .pointer("/response/response/models")
            .and_then(|m| m.as_array())
        else {
            continue;
        };
        return Ok(models
            .iter()
            .filter_map(|m| {
                Some(Listed {
                    id: m.get("value")?.as_str()?.to_string(),
                    name: m
                        .get("displayName")
                        .and_then(|s| s.as_str())
                        .map(str::to_string),
                    ..Listed::default()
                })
            })
            .collect());
    }
    anyhow::bail!("no control_response with a model list in Claude Code's output")
}

/// Every model in `codex debug models`, by `slug`. Its `display_name` is taken
/// when there is one; the captured listing these tests hold has none, so that
/// field has never been seen from the real tool.
///
/// **Its `context_window` is the model's window** (#2187): MEASURED on 0.177.1,
/// codex compacts a thread at 90% of it (`codex::compact_at`), and it is not
/// models.dev's -- 500,000 for gpt-6.1-terra, which models.dev lists at
/// 1,050,000.
pub fn list_codex(out: &[u8]) -> Result<Vec<Listed>> {
    let v: serde_json::Value =
        serde_json::from_slice(out).context("codex debug models did not return JSON")?;
    let models = v
        .get("models")
        .and_then(|m| m.as_array())
        .context("codex debug models has no `models` array")?;
    Ok(models
        .iter()
        .filter_map(|m| {
            Some(Listed {
                id: m.get("slug")?.as_str()?.to_string(),
                name: m
                    .get("display_name")
                    .and_then(|s| s.as_str())
                    .map(str::to_string),
                context: m.get("context_window").and_then(|w| w.as_u64()),
                ..Listed::default()
            })
        })
        .collect())
}

/// **Codex's own top listed model** in `codex debug models` (#986): the
/// lowest `priority` of those with `visibility: "list"`, which is how codex
/// orders its own picker. What a person's Codex is added on, named.
pub fn top_listed_codex(out: &[u8]) -> Result<String> {
    let v: serde_json::Value =
        serde_json::from_slice(out).context("codex debug models did not return JSON")?;
    let models = v
        .get("models")
        .and_then(|m| m.as_array())
        .context("codex debug models has no `models` array")?;
    models
        .iter()
        .filter(|m| m.get("visibility").and_then(|v| v.as_str()) == Some("list"))
        .filter_map(|m| {
            Some((
                m.get("priority")?.as_i64()?,
                m.get("slug")?.as_str()?.to_string(),
            ))
        })
        .min()
        .map(|(_, slug)| slug)
        .context("codex debug models lists no model")
}

/// Every model in an OpenAI-compatible `/models` listing: each `data[].id`,
/// with its `name` where the server gives one (OpenRouter does).
pub fn list_openai(out: &[u8]) -> Result<Vec<Listed>> {
    let v: serde_json::Value = serde_json::from_slice(out).context("models list is not JSON")?;
    let data = v
        .get("data")
        .and_then(|d| d.as_array())
        .context("models list has no `data` array")?;
    // A count of 0 is no count: it is how a listing says "unknown".
    let count = |v: Option<&serde_json::Value>| v.and_then(|n| n.as_u64()).filter(|n| *n > 0);
    let kinds = |v: Option<&serde_json::Value>| -> Option<Vec<String>> {
        v.and_then(|a| a.as_array()).map(|a| {
            a.iter()
                .filter_map(|k| k.as_str().map(str::to_string))
                .collect()
        })
    };
    // OpenRouter's prices are dollars per token, as strings; a negative one
    // (`-1`) is how a router that picks the model says "it depends".
    let per_million = |v: Option<&serde_json::Value>| -> Option<f64> {
        let v = v?;
        let per_token = v.as_f64().or_else(|| v.as_str()?.parse().ok())?;
        // Kept to a millionth of a dollar, so 5e-8 a token reads as 0.05.
        (per_token >= 0.0).then_some((per_token * 1e12).round() / 1e6)
    };
    Ok(data
        .iter()
        .filter_map(|m| {
            let top = m.get("top_provider");
            Some(Listed {
                id: m.get("id")?.as_str()?.to_string(),
                name: m.get("name").and_then(|s| s.as_str()).map(str::to_string),
                // OpenRouter's fields, as pi reads them
                // (`packages/ai/scripts/openrouter-catalog.ts:65-85`): the
                // serving provider's window before the model's own.
                context: count(top.and_then(|t| t.get("context_length")))
                    .or_else(|| count(m.get("context_length"))),
                max_output: count(top.and_then(|t| t.get("max_completion_tokens"))),
                input: kinds(m.pointer("/architecture/input_modalities")),
                tools: m
                    .get("supported_parameters")
                    .and_then(|a| a.as_array())
                    .map(|a| a.iter().any(|p| p.as_str() == Some("tools"))),
                output: kinds(m.pointer("/architecture/output_modalities")),
                reasoning: m
                    .get("supported_parameters")
                    .and_then(|a| a.as_array())
                    .map(|a| {
                        a.iter()
                            .any(|p| matches!(p.as_str(), Some("reasoning" | "include_reasoning")))
                    }),
                // Seconds since 1970: the day OpenRouter listed it, or the day
                // OpenAI's own `/models` says it was made.
                released: m
                    .get("created")
                    .and_then(|c| c.as_i64())
                    .filter(|c| *c > 0)
                    .and_then(|c| chrono::DateTime::from_timestamp(c, 0))
                    .map(|d| d.format("%Y-%m-%d").to_string()),
                price: per_million(m.pointer("/pricing/prompt"))
                    .zip(per_million(m.pointer("/pricing/completion")))
                    .map(|(input, output)| Price { input, output }),
            })
        })
        .collect())
}

/// An OpenAI-compatible `/models` listing.
///
/// **Only OpenRouter actually answers.** MEASURED: OpenAI's own `/v1/models`
/// returns `id, object, created, owned_by` and nothing about capabilities, and
/// ollama's OpenAI-compatible view is the same. A model with no `reasoning`
/// object is left out of the map entirely, which reads as `Unknown` and means
/// no check -- rather than being recorded as an empty ladder, which would
/// refuse every level on every plain OpenAI-compatible server.
pub fn parse_openai(out: &[u8]) -> Result<Rungs> {
    let v: serde_json::Value = serde_json::from_slice(out).context("models list is not JSON")?;
    let data = v
        .get("data")
        .and_then(|d| d.as_array())
        .context("models list has no `data` array")?;
    let mut rungs = Rungs::new();
    for m in data {
        let (Some(id), Some(efforts)) = (
            m.get("id").and_then(|s| s.as_str()),
            m.pointer("/reasoning/supported_efforts")
                .and_then(|e| e.as_array()),
        ) else {
            continue;
        };
        rungs.insert(
            id.to_string(),
            efforts
                .iter()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect(),
        );
    }
    Ok(rungs)
}

// ---------------------------------------------------------------------------
// Asking each provider. Thin wrappers so the parsing above stays testable.
// ---------------------------------------------------------------------------

/// Ask Claude Code, over the control protocol its own SDK uses.
///
/// `--verbose` is not optional: without it the CLI refuses
/// `--output-format=stream-json` under `--print`, which is how this was found.
///
/// **`cfg_dir` is the config directory to ask under**, or `None` for the
/// ambient environment.
///
/// A catalogue can differ by account, and a turn does not use the ambient one:
/// it runs the CLI with a seeded per-instance `CLAUDE_CONFIG_DIR` holding that
/// provider's own credential. Asking ambiently was correct only by
/// construction -- seeding COPIES the operator's login when a provider names
/// no `credentials`, so the two are the same account -- and stopped being
/// correct the moment a provider set `credentials` to a different login, which
/// is a supported configuration. The caller seeds a directory through
/// `Cli::seed_login` whenever the provider names one, so the listing and the
/// turn read the same account (#85).
///
/// **`token`** is a `claude setup-token` token to ask under, handed over on a
/// descriptor exactly as a turn gets it, so the listing and the turn read the
/// same account.
/// **How long a model listing may take**, for claude and codex alike. Chosen,
/// not measured: the same 90 seconds `vilago setup` gives its login check. A
/// listing is one request, and one still waiting after that is waiting on
/// something that will not come, such as a browser login. These had no bound
/// before #355.
const LISTING_DEADLINE: std::time::Duration = std::time::Duration::from_secs(90);

pub fn ask_claude(
    bin: &Path,
    cfg_dir: Option<&Path>,
    token: Option<&vilago_core::Secret>,
) -> Result<Answer> {
    // `claude_print`: no built-in tools, like every probe the harness runs
    // outside a sandbox (#284). This one never lets the model take a turn,
    // but a fourth copy of the bare `-p` is how the other three came about.
    let mut cmd = crate::provision::claude_print(bin);
    if let Some(d) = cfg_dir {
        cmd.env("CLAUDE_CONFIG_DIR", d);
    }
    // No sandbox on this probe, so the ordering rule `hand_token_on_fd`
    // documents has nothing to order against here.
    if let Some(t) = token {
        crate::credentials::hand_token_on_fd(&mut cmd, t);
    }
    cmd.args([
        "--verbose",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
    ]);
    let out = vilago_core::child::run(
        cmd,
        Some(b"{\"type\":\"control_request\",\"request_id\":\"1\",\"request\":{\"subtype\":\"list_models\"}}\n"),
        Some(LISTING_DEADLINE),
        None,
    )
    .with_context(|| format!("spawning {}", bin.display()))?
    .complete()?;
    // **Checked, like `ask_codex` and like `ClaudeCode::ask`.** Without this a
    // CLI that refused to start produced "no control_response with a model
    // list", which names the parser rather than the cause. Raised in review.
    if !out.status.success() {
        anyhow::bail!(
            "claude exited {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(Answer {
        rungs: parse_claude(&out.stdout)?,
        models: list_claude(&out.stdout)?,
    })
}

/// Ask codex for its model catalogue.
///
/// **Without `--ignore-user-config`, which a turn does pass.** MEASURED
/// 2026-09-19: `codex debug models` rejects that flag outright -- "unexpected
/// argument" -- in any position. So this listing reads `~/.codex/config.toml`
/// where a turn deliberately does not, and an operator who pins a model there
/// could in principle be told about a catalogue the turn would not use. Said
/// out loud rather than left as a difference somebody finds later; the
/// catalogue itself comes from the account, not the file.
///
/// **`cfg_dir` is the `CODEX_HOME` to ask under**, or `None` for the ambient
/// environment -- the same argument as [`ask_claude`], and the same #85 fix.
pub fn ask_codex(bin: &Path, cfg_dir: Option<&Path>) -> Result<Answer> {
    let mut cmd = std::process::Command::new(bin);
    if let Some(d) = cfg_dir {
        cmd.env("CODEX_HOME", d);
    }
    // The login in its file, as a turn's (#990 review).
    cmd.args(["debug", "models", "-c", "cli_auth_credentials_store=file"]);
    let out = vilago_core::child::run(cmd, None, Some(LISTING_DEADLINE), None)
        .with_context(|| format!("spawning {}", bin.display()))?
        .complete()?;
    if !out.status.success() {
        anyhow::bail!(
            "codex debug models exited {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(Answer {
        rungs: parse_codex(&out.stdout)?,
        models: list_codex(&out.stdout)?,
    })
}

/// Fetch `{base_url}/models`, with the status checked before the body.
///
/// **No redirect is followed, and at most `MODEL_LIST_LIMIT` bytes are read,
/// for no more than about a minute** (#496): `vilago_core::http::get_bounded`.
/// This used to follow redirects and read without a bound, and the boot
/// top-up sends a person-typed Ollama address through it. **The key is sent
/// when there is one**, which the keyless bounded read could not do; OpenRouter
/// answers without it, so only a server that wants it would have shown that.
fn get_models(base_url: &str, api_key: Option<&str>) -> Result<(reqwest::StatusCode, Vec<u8>)> {
    let url = models_url(base_url, api_key.is_some());
    let key = api_key.map(vilago_core::Secret::from);
    let (status, body) = vilago_core::http::get_bounded(
        &url,
        key.as_ref(),
        vilago_core::http::MODEL_LIST_LIMIT,
        std::time::Duration::from_secs(30),
    )?;
    let status = reqwest::StatusCode::from_u16(status)
        .with_context(|| format!("GET {url} answered status {status}"))?;
    Ok((status, body.into_bytes()))
}

/// **Where a provider's model list is**: `{base_url}/models`, or, for
/// OpenRouter with a key, `{base_url}/models/user` (#632): its documented
/// list "filtered by user provider preferences, privacy settings, and
/// guardrails", in the same shape. With "may train" turned off in the
/// account's privacy settings, a model only such providers serve is not
/// listed, so the card does not offer one every request would be refused for.
/// Without a key it answers 401, so the plain list is asked for then.
fn models_url(base_url: &str, keyed: bool) -> String {
    let base = base_url.trim_end_matches('/');
    if keyed && vilago_core::http::is_openrouter(base) {
        format!("{base}/models/user")
    } else {
        format!("{base}/models")
    }
}

/// Ask an OpenAI-compatible server for its model list and their effort rungs.
///
/// **The 200 is not an auth check on every server.** MEASURED 2026-09-19:
/// OpenRouter answers 200 with no `Authorization` header and with a garbage
/// bearer, so a caller that needs proof the key works must also generate
/// something (`vilago setup` does; this function is the cheap existence check
/// and the effort ladder).
pub fn ask_openai(base_url: &str, api_key: Option<&str>) -> Result<Answer> {
    let (status, body) = get_models(base_url, api_key)?;
    if !status.is_success() {
        anyhow::bail!("GET {base_url}/models answered {status}");
    }
    Ok(Answer {
        rungs: parse_openai(&body)?,
        models: list_openai(&body)?,
    })
}

/// What one GET of `/models` says: **every id the server lists**, and the
/// effort ladders of the subset that advertises reasoning. `None` when the
/// server has no `/models` endpoint at all (404/405).
///
/// The two answers come from one request because `vilago setup` needs both and
/// they are the same bytes; it used to take the ids, check the model name and
/// discard the ladders, which is half of why nothing ever populated the effort
/// cache (#85). `parse_openai` keeps only models with a
/// `reasoning.supported_efforts` block, which is right for an effort ladder
/// and wrong for "does this model exist": most of a catalogue has no such
/// block, and `vilago setup` refused those as unknown. A real 401 is still an
/// `Err`.
pub fn catalogue(base_url: &str, api_key: Option<&str>) -> Result<Option<(Vec<String>, Rungs)>> {
    let (status, body) = get_models(base_url, api_key)?;
    if status == reqwest::StatusCode::NOT_FOUND || status == reqwest::StatusCode::METHOD_NOT_ALLOWED
    {
        return Ok(None);
    }
    if !status.is_success() {
        anyhow::bail!("GET {base_url}/models answered {status}");
    }
    Ok(Some((parse_openai_ids(&body)?, parse_openai(&body)?)))
}

/// Every `data[].id`, with no reasoning filter.
pub fn parse_openai_ids(out: &[u8]) -> Result<Vec<String>> {
    let v: serde_json::Value = serde_json::from_slice(out).context("models list is not JSON")?;
    let data = v
        .get("data")
        .and_then(|d| d.as_array())
        .context("models list has no `data` array")?;
    Ok(data
        .iter()
        .filter_map(|m| m.get("id").and_then(|s| s.as_str()).map(str::to_string))
        .collect())
}

/// **Every id, not only the reasoning ones.** The filtered map dropped a model
/// with no `reasoning` block, and `vilago setup` then refused it as "not one
/// of its models".
#[test]
fn the_id_list_keeps_models_with_no_reasoning_block() {
    let body = br#"{"data":[
        {"id":"deepseek/deepseek-v4.1-flash","reasoning":{"supported_efforts":["low"]}},
        {"id":"plain/model","object":"model"},
        {"id":"another/one"}
    ]}"#;
    let ids = parse_openai_ids(body).unwrap();
    assert_eq!(ids.len(), 3);
    assert!(ids.contains(&"plain/model".to_string()));
    // And the effort map still keeps only what it is for.
    assert_eq!(parse_openai(body).unwrap().len(), 1);
}

/// **What a model can take comes with it from OpenRouter's list** (#539):
/// the serving provider's window before the model's own, its reply limit,
/// what it reads, and whether it calls tools. A plain listing -- OpenAI's,
/// Ollama's -- says none of it, and nothing is made up.
#[test]
fn openrouters_list_says_what_each_model_can_take_and_a_plain_one_says_nothing() {
    let body = br#"{"data":[
        {"id":"deepseek/deepseek-v4.1-flash","name":"DeepSeek",
         "context_length":163840,
         "top_provider":{"context_length":131072,"max_completion_tokens":32768},
         "architecture":{"input_modalities":["text"]},
         "supported_parameters":["tools","reasoning"]},
        {"id":"google/gemini-3-flash","context_length":1048576,
         "top_provider":{"context_length":null,"max_completion_tokens":0},
         "architecture":{"input_modalities":["text","image","file"]},
         "supported_parameters":["temperature"]},
        {"id":"plain/model","object":"model"}
    ]}"#;
    let got = list_openai(body).unwrap();
    assert_eq!(
        got[0].context,
        Some(131_072),
        "the serving provider's window"
    );
    assert_eq!(got[0].max_output, Some(32_768));
    assert_eq!(got[0].sees_images(), Some(false));
    assert_eq!(got[0].tools, Some(true));
    assert_eq!(
        got[1].context,
        Some(1_048_576),
        "a null falls back to the model's"
    );
    assert_eq!(got[1].max_output, None, "0 is no count");
    assert_eq!(got[1].sees_images(), Some(true));
    assert_eq!(got[1].tools, Some(false));
    assert!(got[2].says_nothing(), "{:?}", got[2]);
    assert_eq!(got[2].sees_images(), None);
}

/// **OpenRouter's list is the one its privacy settings allow, when there is a
/// key to ask with** (#632); anywhere else, and without a key, `/models`.
#[test]
fn openrouters_list_with_a_key_is_the_users() {
    assert_eq!(
        models_url("https://openrouter.ai/api/v1/", true),
        "https://openrouter.ai/api/v1/models/user"
    );
    assert_eq!(
        models_url("https://openrouter.ai/api/v1", false),
        "https://openrouter.ai/api/v1/models"
    );
    assert_eq!(
        models_url("http://127.0.0.1:9/openrouter/api/v1", true),
        "http://127.0.0.1:9/openrouter/api/v1/models"
    );
}

/// **models.dev fills in what a list does not say, by the provider's
/// address** (#539), and leaves alone what the provider said itself.
#[test]
fn models_dev_fills_what_the_list_left_out_at_that_address_only() {
    let dev = vilago_core::Catalog::parse(
        br#"{"deepseek":{"id":"deepseek","api":"https://api.deepseek.com","models":{
            "deepseek-chat":{"id":"deepseek-chat","tool_call":true,
              "limit":{"context":128000,"output":8192},
              "modalities":{"input":["text"]}},
            "described":{"id":"described","limit":{"context":1}}}}}"#,
    )
    .unwrap();
    let listed = |id: &str| Listed {
        id: id.into(),
        ..Listed::default()
    };
    let mut models = vec![
        listed("deepseek-chat"),
        listed("not-in-the-registry"),
        Listed {
            context: Some(64_000),
            ..listed("described")
        },
    ];
    fill_from_models_dev(&mut models, "https://api.deepseek.com/", &dev);
    assert_eq!(models[0].context, Some(128_000));
    assert_eq!(models[0].max_output, Some(8_192));
    assert_eq!(models[0].sees_images(), Some(false));
    assert_eq!(models[0].tools, Some(true));
    assert!(models[1].says_nothing());
    assert_eq!(
        models[2].context,
        Some(64_000),
        "the provider's word stands"
    );

    let mut elsewhere = vec![listed("deepseek-chat")];
    fill_from_models_dev(&mut elsewhere, "https://other.example/v1", &dev);
    assert!(
        elsewhere[0].says_nothing(),
        "another address is not this provider"
    );
}

/// **The facts the card's filters read** (#625): what a model writes,
/// whether it reasons, the day it was listed, and its price per million
/// tokens, from strings or numbers. A router's `-1` ("it depends") is no
/// price, and a plain listing says none of it.
#[test]
fn openrouters_list_says_when_what_it_costs_and_what_it_writes() {
    let body = br#"{"data":[
        {"id":"z-ai/glm-5.3-flash","created":1787745600,
         "architecture":{"input_modalities":["text"],"output_modalities":["text"]},
         "supported_parameters":["tools","include_reasoning"],
         "pricing":{"prompt":"0.00000005","completion":"0.0000004"}},
        {"id":"openai/gpt-5.4-image-2",
         "architecture":{"output_modalities":["image","text"]},
         "supported_parameters":["temperature"],
         "pricing":{"prompt":0.000005,"completion":0.00004}},
        {"id":"openrouter/auto","pricing":{"prompt":"-1","completion":"-1"}},
        {"id":"plain/model","object":"model"}
    ]}"#;
    let got = list_openai(body).unwrap();
    assert_eq!(got[0].released.as_deref(), Some("2026-08-26"));
    assert_eq!(
        got[0].price,
        Some(Price {
            input: 0.05,
            output: 0.4
        })
    );
    assert_eq!(got[0].reasoning, Some(true));
    assert_eq!(got[0].output, Some(vec!["text".to_string()]));
    assert_eq!(
        got[1].price,
        Some(Price {
            input: 5.0,
            output: 40.0
        }),
        "numbers as well as strings"
    );
    assert_eq!(got[1].reasoning, Some(false));
    assert_eq!(got[1].released, None);
    assert_eq!(got[2].price, None, "a router's -1");
    assert_eq!(
        (
            &got[3].price,
            &got[3].released,
            got[3].reasoning,
            &got[3].output
        ),
        (&None, &None, None, &None)
    );
}

/// **models.dev's date, price, reasoning and output kinds fill what the list
/// left out** (#625). A list's own date stands, and a cost of 0 and 0 --
/// what models.dev's defaults give when it names none -- is not read as free.
#[test]
fn models_dev_fills_the_date_and_the_price_where_the_list_has_none() {
    let dev = vilago_core::Catalog::parse(
        br#"{"deepseek":{"id":"deepseek","api":"https://api.deepseek.com","models":{
            "deepseek-chat":{"id":"deepseek-chat","reasoning":true,"release_date":"2025-12-01",
              "cost":{"input":0.28,"output":0.42},
              "modalities":{"input":["text"],"output":["text"]}},
            "no-cost":{"id":"no-cost"},
            "dated":{"id":"dated","release_date":"2024-01-01"}}}}"#,
    )
    .unwrap();
    let listed = |id: &str| Listed {
        id: id.into(),
        ..Listed::default()
    };
    let mut models = vec![
        listed("deepseek-chat"),
        listed("no-cost"),
        Listed {
            released: Some("2026-01-02".into()),
            ..listed("dated")
        },
    ];
    fill_from_models_dev(&mut models, "https://api.deepseek.com/", &dev);
    assert_eq!(models[0].released.as_deref(), Some("2025-12-01"));
    assert_eq!(
        models[0].price,
        Some(Price {
            input: 0.28,
            output: 0.42
        })
    );
    assert_eq!(models[0].reasoning, Some(true));
    assert_eq!(models[0].output, Some(vec!["text".to_string()]));
    assert_eq!(models[1].price, None, "0 and 0 is not free");
    assert_eq!(
        models[2].released.as_deref(),
        Some("2026-01-02"),
        "the list's own date stands"
    );
}

/// Only a public address can be in models.dev, so only one is worth fetching
/// it for -- which also keeps every loopback stand-in in the tests offline.
#[test]
fn a_local_address_is_never_looked_up_in_models_dev() {
    for local in [
        "http://127.0.0.1:8080/v1",
        "http://localhost:11434/v1",
        "http://[::1]:11434/v1",
        "http://192.168.1.5/v1",
        "http://10.0.0.2/v1",
        "http://ollama.local/v1",
        "http://100.101.2.3:11434/v1",
        "http://[fe80::1]:11434/v1",
        "not a url",
    ] {
        assert!(!could_be_in_models_dev(local), "{local}");
    }
    for public in [
        "https://api.deepseek.com",
        "https://openrouter.ai/api/v1",
        "http://100.128.0.1/v1",
        "http://99.64.0.1/v1",
    ] {
        assert!(could_be_in_models_dev(public), "{public}");
    }
}

#[test]
fn a_refused_key_says_the_status_rather_than_naming_the_parser() {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        if let Ok((mut s, _)) = listener.accept() {
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let _ = s.write_all(b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 2\r\n\r\n{}");
        }
    });
    let e = ask_openai(&format!("http://{addr}/v1"), Some("sk-bad")).unwrap_err();
    let m = format!("{e:#}");
    assert!(m.contains("401"), "{m}");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **The model a person's Codex is added on** (#986): codex's own top
    /// listed one, the lowest `priority` of those with `visibility: "list"`.
    #[test]
    fn the_top_listed_codex_model_is_the_lowest_priority_listed() {
        let out = br#"{"models":[{"slug":"gpt-hidden","visibility":"hide","priority":1},{"slug":"gpt-other","visibility":"list","priority":9},{"slug":"gpt-top","visibility":"list","priority":4}]}"#;
        assert_eq!(top_listed_codex(out).unwrap(), "gpt-top");
        let none = br#"{"models":[{"slug":"h","visibility":"hide","priority":1}]}"#;
        assert!(top_listed_codex(none).is_err());
        assert!(top_listed_codex(b"not json").is_err());
    }

    /// **Verbatim from `claude -p --verbose --input-format stream-json
    /// --output-format stream-json`**, 2.1.269, trimmed to the fields read.
    /// The haiku entry is kept exactly as it came: no `supportsEffort`, no
    /// `supportedEffortLevels`.
    const CLAUDE: &[u8] = br#"{"type":"system","subtype":"init"}
{"type":"control_response","response":{"request_id":"1","subtype":"success","response":{"models":[{"value":"sonnet","resolvedModel":"claude-sonnet-5","displayName":"Sonnet","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]},{"value":"haiku","resolvedModel":"claude-haiku-4-5-20251001","displayName":"Haiku"}]}}}
"#;

    /// **Verbatim from `codex debug models`**, 0.155.0.
    const CODEX: &[u8] = br#"{"models":[
      {"slug":"gpt-5.6-luna","default_reasoning_level":"medium","supported_reasoning_levels":[
        {"effort":"low","description":"Fast responses with lighter reasoning"},
        {"effort":"medium","description":"Balances speed and reasoning depth for everyday tasks"},
        {"effort":"high","description":"Greater reasoning depth for complex problems"},
        {"effort":"xhigh","description":"Extra high reasoning depth for complex problems"},
        {"effort":"max","description":"Maximum reasoning depth for the hardest problems"}]},
      {"slug":"gpt-5.6-terra","default_reasoning_level":"medium","supported_reasoning_levels":[
        {"effort":"low","description":"x"},{"effort":"max","description":"x"},
        {"effort":"ultra","description":"Maximum reasoning with automatic task delegation"}]}
    ]}"#;

    /// **Verbatim from `GET https://openrouter.ai/api/v1/models`**, trimmed.
    /// The third entry has no `reasoning` object, which is what every plain
    /// OpenAI-compatible server looks like.
    const OPENROUTER: &[u8] = br#"{"data":[
      {"id":"openai/gpt-5.6-luna","reasoning":{"mandatory":false,"supported_efforts":["max","xhigh","high","medium","low","none"],"default_effort":"medium"}},
      {"id":"deepseek/deepseek-v4.1-flash","reasoning":{"mandatory":false,"supported_efforts":["max","high","low"],"default_effort":"high"}},
      {"id":"some/plain-model","context_length":8192}
    ]}"#;

    /// **The alias and the resolved name both resolve.** `config.toml` here
    /// names `claude-sonnet-5`, the picker calls it `sonnet`, and storing only
    /// one would silently skip the check for anyone who wrote the other.
    #[test]
    fn claude_models_are_found_by_alias_and_by_resolved_name() {
        let r = parse_claude(CLAUDE).unwrap();
        for name in ["sonnet", "claude-sonnet-5"] {
            assert_eq!(
                r.get(name).unwrap(),
                &["low", "medium", "high", "xhigh", "max"]
            );
        }
    }

    /// **A model that takes no effort is recorded, not skipped.** MEASURED:
    /// haiku comes back with no `supportedEffortLevels`. That is the provider
    /// saying "no levels", which must refuse every level -- and is a different
    /// answer from a model nobody has asked about.
    #[test]
    fn a_model_with_no_effort_support_refuses_every_level() {
        let mut l = Ladders::default();
        l.put("claude-code", parse_claude(CLAUDE).unwrap());
        assert_eq!(
            l.check("claude-code", "haiku", "low"),
            Check::NotOnTheLadder { has: vec![] }
        );
        assert_eq!(
            l.check("claude-code", "claude-sonnet-5", "xhigh"),
            Check::OnTheLadder
        );
    }

    /// **A model that claims effort but names no levels is left unrecorded.**
    /// Nobody has seen this shape; recording it as an empty ladder would
    /// refuse every level on a model that says it supports them, which is the
    /// expensive direction. Unknown refuses nothing.
    #[test]
    fn supports_effort_with_no_levels_is_unknown_rather_than_none() {
        const ODD: &[u8] = br#"{"type":"control_response","response":{"request_id":"1","subtype":"success","response":{"models":[{"value":"weird","supportsEffort":true}]}}}"#;
        let r = parse_claude(ODD).unwrap();
        assert!(
            !r.contains_key("weird"),
            "a model claiming effort with no list must not be recorded as having none"
        );
    }

    /// **`ultra` is real and no third party lists it.** It is the rung that
    /// settled the argument for asking the provider instead of a catalogue.
    #[test]
    fn codex_reports_a_rung_no_third_party_knows_about() {
        let r = parse_codex(CODEX).unwrap();
        assert!(r["gpt-5.6-terra"].contains(&"ultra".to_string()));
        assert_eq!(
            r["gpt-5.6-luna"],
            vec!["low", "medium", "high", "xhigh", "max"]
        );
    }

    /// A server that says nothing about reasoning is left UNKNOWN rather than
    /// recorded as having no rungs. Every plain OpenAI-compatible endpoint --
    /// OpenAI's own, and ollama's -- looks like this, and recording an empty
    /// ladder would refuse every effort on all of them.
    #[test]
    fn a_model_that_says_nothing_about_reasoning_is_not_recorded_as_having_none() {
        let r = parse_openai(OPENROUTER).unwrap();
        assert!(!r.contains_key("some/plain-model"));
        let mut l = Ladders::default();
        l.put("openrouter", r);
        assert_eq!(
            l.check("openrouter", "some/plain-model", "high"),
            Check::Unknown
        );
    }

    /// The provider's own answer is narrower than the aggregate one, which is
    /// the whole point: models.dev's union claimed seven rungs for this model
    /// including `minimal`, and OpenRouter serves three.
    #[test]
    fn openrouter_answers_per_model_and_narrowly() {
        let r = parse_openai(OPENROUTER).unwrap();
        assert_eq!(
            r["deepseek/deepseek-v4.1-flash"],
            vec!["max", "high", "low"]
        );
        let mut l = Ladders::default();
        l.put("openrouter", r);
        assert!(matches!(
            l.check("openrouter", "deepseek/deepseek-v4.1-flash", "medium"),
            Check::NotOnTheLadder { .. }
        ));
    }

    /// A model nobody has cached is not refused. This is the state on a fresh
    /// install, before the first `vilago models refresh`.
    #[test]
    fn an_uncached_model_is_unknown_rather_than_refused() {
        let l = Ladders::default();
        assert_eq!(l.check("codex", "gpt-5.6-luna", "max"), Check::Unknown);
    }

    /// **A corrupt cache is not a missing one.** An interrupted refresh used
    /// to be indistinguishable from a fresh install: both silently skipped the
    /// check, for ever, with nothing said. Raised in review.
    #[test]
    fn a_missing_cache_and_an_unreadable_one_are_different_answers() {
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-eff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();

        assert!(Ladders::load(&d).unwrap().is_none(), "no file yet");

        std::fs::write(path(&d), b"{ truncated").unwrap();
        assert!(
            Ladders::load(&d).is_err(),
            "an unreadable cache must be an error somebody can print"
        );

        let mut l = Ladders::default();
        l.put("p", Rungs::from([("m".into(), vec!["low".into()])]));
        Ladders::update(&d, |_| Ok(l)).unwrap();
        assert_eq!(
            Ladders::load(&d).unwrap().unwrap().check("p", "m", "low"),
            Check::OnTheLadder
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **A provider is asked again only until it has answered once.** The
    /// background top-up spawns a CLI, and Claude Code's listing takes roughly
    /// 40 seconds -- so the condition cannot be "this model is unknown", which
    /// stays true for ever for a model the provider does not serve and would
    /// fork a process at every boot.
    #[test]
    fn a_provider_that_has_answered_is_not_asked_again() {
        let mut l = Ladders::default();
        l.put("codex", Rungs::from([("luna".into(), vec!["low".into()])]));

        assert!(l.knows_anything_about("codex"));
        assert!(
            !l.knows_anything_about("openrouter"),
            "a provider that has never answered is the one to ask"
        );
        // The model codex did not list stays Unknown -- no check, and no
        // reason to pay for the listing a second time.
        assert_eq!(l.check("codex", "gpt-6", "low"), Check::Unknown);
    }

    /// The prefix is `provider/`, so one provider's name cannot be a prefix of
    /// another's and answer for it.
    #[test]
    fn one_providers_answer_does_not_count_as_another_whose_name_extends_it() {
        let mut l = Ladders::default();
        l.put(
            "codex-work",
            Rungs::from([("luna".into(), vec!["low".into()])]),
        );
        assert!(!l.knows_anything_about("codex"));
    }

    /// **One GET answers both questions `vilago setup` asks.** The model-name
    /// check needs every id and the effort cache needs the reasoning subset;
    /// they are the same bytes, and asking twice was a second round trip for
    /// an answer already in hand.
    #[test]
    fn the_catalogue_is_one_request_and_carries_both_answers() {
        use std::io::{Read as _, Write as _};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let counted = hits.clone();
        std::thread::spawn(move || {
            // Two accepts on offer; the assertion below is that only one is
            // taken.
            for _ in 0..2 {
                let Ok((mut sock, _)) = listener.accept() else {
                    return;
                };
                counted.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf);
                let _ = sock.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                         content-length: {}\r\nconnection: close\r\n\r\n",
                        OPENROUTER.len()
                    )
                    .as_bytes(),
                );
                let _ = sock.write_all(OPENROUTER);
            }
        });

        let (ids, rungs) = catalogue(&format!("http://{addr}/v1"), None)
            .unwrap()
            .expect("a server that answers 200 has a catalogue");
        assert_eq!(
            ids.len(),
            3,
            "every id, including the one with no reasoning"
        );
        assert_eq!(rungs.len(), 2, "only the ones that advertise reasoning");
        assert_eq!(
            rungs["deepseek/deepseek-v4.1-flash"],
            vec!["max", "high", "low"]
        );
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "both answers come from one request"
        );
    }

    /// **A second update waits for the first and sees what it wrote**
    /// (#356). Forced, not raced: the first `update` holds the lock inside its
    /// `change`, and returns only once `/proc/self/fd` shows the second has the
    /// lock file open. An `update` that loaded before taking the lock would
    /// write "beta" over a copy without "alpha".
    #[test]
    fn a_second_update_sees_the_first_ones_write() {
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-eff-order-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let rungs = |mark: &str| -> Rungs {
            [(format!("{mark}/m"), vec!["low".to_string()])]
                .into_iter()
                .collect()
        };
        let sidecar = d.join(".efforts.json.vilago-lock");
        let open_on_sidecar = |sidecar: &Path| {
            std::fs::read_dir("/proc/self/fd")
                .unwrap()
                .flatten()
                .filter(|e| std::fs::read_link(e.path()).is_ok_and(|l| l == sidecar))
                .count()
        };
        let (inside, is_inside) = std::sync::mpsc::channel();
        let first = {
            let (d, sidecar) = (d.clone(), sidecar.clone());
            let alpha = rungs("alpha");
            std::thread::spawn(move || {
                Ladders::update(&d, |now| {
                    let mut l = now.unwrap().unwrap_or_default();
                    l.put("alpha", alpha);
                    inside.send(()).unwrap();
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
                    while open_on_sidecar(&sidecar) < 2 {
                        assert!(std::time::Instant::now() < until, "the second never came");
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Ok(l)
                })
                .unwrap()
            })
        };
        is_inside.recv().unwrap();
        Ladders::update(&d, |now| {
            let mut l = now.unwrap().unwrap_or_default();
            l.put("beta", rungs("beta"));
            Ok(l)
        })
        .unwrap();
        first.join().unwrap();
        let l = Ladders::load(&d).unwrap().unwrap();
        assert_eq!(
            l.check("alpha", "alpha/m", "low"),
            Check::OnTheLadder,
            "alpha was lost"
        );
        assert_eq!(l.check("beta", "beta/m", "low"), Check::OnTheLadder);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **Two writers must not be able to corrupt the cache.**
    ///
    /// While `vilago models` was the only writer, every `save` could share one
    /// `efforts.json.tmp`. It is not any more -- `vilago setup` writes it and
    /// so does the background top-up -- and a shared temporary is worse than a
    /// lost update, because the two writers are operating on one file that
    /// neither owns.
    ///
    /// MEASURED, by putting the shared name back: this fails as a writer whose
    /// `rename` finds no file, because the other writer renamed the shared
    /// temporary away first -- `renaming into .../efforts.json: No such file
    /// or directory`. The reader's half of the assertion covers the other
    /// outcome of the same cause, where the bytes renamed into place are a
    /// partial write; only the first was observed.
    ///
    /// Written as a race rather than as an assertion about the file name,
    /// because the name is the fix and not the property.
    ///
    /// **And neither loses the other's provider** (#356): both write through
    /// `Ladders::update`, under one lock, and each ends present.
    #[test]
    fn two_writers_cannot_corrupt_the_cache() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-eff-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();

        // Big enough that a write is not one syscall's worth of bytes; a
        // truncation needs a window to happen in.
        let fat = |mark: &str| -> Rungs {
            (0..400)
                .map(|i| {
                    (
                        format!("{mark}/model-with-a-long-enough-name-{i}"),
                        vec!["low".into(), "medium".into(), "high".into(), "max".into()],
                    )
                })
                .collect()
        };

        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let writers: Vec<_> = ["alpha", "beta"]
            .into_iter()
            .map(|mark| {
                let (d, rungs) = (d.clone(), fat(mark));
                std::thread::spawn(move || {
                    // Each writer records ITS provider over what is there, as
                    // `record_ladder` does: a lost update drops the other's.
                    for _ in 0..60 {
                        Ladders::update(&d, |now| {
                            let mut now = now.ok().flatten().unwrap_or_default();
                            now.put(mark, rungs.clone());
                            Ok(now)
                        })
                        .expect("a writer must not tread on another's update");
                    }
                })
            })
            .collect();

        let reader = {
            let (d, stop) = (d.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut torn = 0usize;
                while !stop.load(Ordering::Relaxed) {
                    if Ladders::load(&d).is_err() {
                        torn += 1;
                    }
                }
                torn
            })
        };

        let panicked = writers.into_iter().any(|w| w.join().is_err());
        stop.store(true, Ordering::Relaxed);
        let torn = reader.join().unwrap();
        assert!(!panicked, "a writer's save failed while another was saving");
        assert_eq!(torn, 0, "a reader saw a half-written cache");
        let l = Ladders::load(&d).unwrap().expect("and it is readable now");
        for mark in ["alpha", "beta"] {
            assert_eq!(
                l.check(
                    mark,
                    &format!("{mark}/model-with-a-long-enough-name-0"),
                    "low"
                ),
                Check::OnTheLadder,
                "{mark}'s ladder was lost to the other writer's update"
            );
        }

        // A unique temporary is never overwritten by the next writer, so a
        // save that got as far as renaming must not leave one behind.
        let left: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
            .filter(|n| n.contains(".tmp"))
            .collect();
        assert!(left.is_empty(), "temporary files left behind: {left:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Two providers can serve the same model name without colliding.
    #[test]
    fn the_cache_is_keyed_by_provider_as_well_as_model() {
        let mut l = Ladders::default();
        l.put("a", Rungs::from([("m".into(), vec!["low".into()])]));
        l.put("b", Rungs::from([("m".into(), vec!["high".into()])]));
        assert_eq!(l.check("a", "m", "low"), Check::OnTheLadder);
        assert_eq!(
            l.check("b", "m", "low"),
            Check::NotOnTheLadder {
                has: vec!["high".into()]
            }
        );
    }

    // ---- the model lists (#496) ---------------------------------------------

    /// **Every model a provider lists is kept**, including the ones the
    /// ladder map leaves out on purpose -- a Claude model that claims effort
    /// and names no level, an OpenRouter model with no `reasoning` block --
    /// because the card must offer every model the provider serves.
    #[test]
    fn every_listed_model_is_kept_whatever_is_known_of_its_effort() {
        assert_eq!(
            list_claude(CLAUDE).unwrap(),
            vec![
                Listed {
                    id: "sonnet".into(),
                    name: Some("Sonnet".into()),
                    ..Listed::default()
                },
                Listed {
                    id: "haiku".into(),
                    name: Some("Haiku".into()),
                    ..Listed::default()
                },
            ]
        );
        const ODD: &[u8] = br#"{"type":"control_response","response":{"request_id":"1","subtype":"success","response":{"models":[{"value":"weird","supportsEffort":true}]}}}"#;
        assert!(!parse_claude(ODD).unwrap().contains_key("weird"));
        assert_eq!(
            list_claude(ODD).unwrap(),
            vec![Listed {
                id: "weird".into(),
                name: None,
                ..Listed::default()
            }],
            "left out of the ladders, kept in the list"
        );
        let codex: Vec<String> = list_codex(CODEX)
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(codex, ["gpt-5.6-luna", "gpt-5.6-terra"]);
        let or: Vec<String> = list_openai(OPENROUTER)
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(
            or,
            [
                "openai/gpt-5.6-luna",
                "deepseek/deepseek-v4.1-flash",
                "some/plain-model"
            ]
        );
    }

    /// A stand-in `/models` that answers `body` to a request carrying
    /// `Authorization: Bearer <key>` and 401 to one without, for as many
    /// requests as come.
    fn wants_a_key(key: &'static str, body: &'static str) -> String {
        use std::io::{Read as _, Write as _};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { return };
                let mut buf = [0u8; 8192];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                let (status, text) = if req.contains(&format!("authorization: bearer {key}")) {
                    ("200 OK", body)
                } else {
                    ("401 Unauthorized", "no key")
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
            }
        });
        base
    }

    /// **The key is sent** (deploy's review of #503): the bounded read used to
    /// be keyless, and moved there as it was every provider that wants a key
    /// on `/models` would answer 401. OpenRouter answers without one, so only
    /// a server like this shows it.
    #[test]
    fn the_model_list_is_asked_for_with_the_key() {
        let base = wants_a_key("sk-list", r#"{"data":[{"id":"m1","name":"Model One"}]}"#);
        let a = ask_openai(&base, Some("sk-list")).unwrap();
        assert_eq!(
            a.models,
            vec![Listed {
                id: "m1".into(),
                name: Some("Model One".into()),
                ..Listed::default()
            }]
        );
        let e = format!("{:#}", ask_openai(&base, None).unwrap_err());
        assert!(e.contains("401"), "without the key: {e}");
    }

    /// **A redirect is not followed** (#496): the server at a person-typed
    /// address answers 302 to a second one, and the second is never asked.
    #[test]
    fn a_model_list_follows_no_redirect() {
        use std::io::{Read as _, Write as _};
        let second = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        second.set_nonblocking(true).unwrap();
        let elsewhere = format!("http://{}/v1/models", second.local_addr().unwrap());
        let first = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1", first.local_addr().unwrap());
        let answered = std::thread::spawn(move || {
            let (mut s, _) = first.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            write!(
                s,
                "HTTP/1.1 302 Found\r\nLocation: {elsewhere}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
        });
        let e = format!("{:#}", ask_openai(&base, None).unwrap_err());
        answered.join().unwrap();
        assert!(e.contains("302"), "{e}");
        assert!(
            matches!(second.accept(), Err(ref x) if x.kind() == std::io::ErrorKind::WouldBlock),
            "the redirect was followed"
        );
    }

    /// **A model list reads no more than its limit** (#496): an answer that
    /// keeps coming is refused once it passes `MODEL_LIST_LIMIT`.
    ///
    /// **The stand-in stops by bytes, not by time** (#599): at the limit plus
    /// a margin, so the reader always sees more than the limit. It stopped
    /// after two seconds of wall clock before, and under load in the gate it
    /// had written 1.77 MB by then, short of 4 MiB, so the reader got a short
    /// body and "not JSON". A read without the limit still fails here: it
    /// reads to the end and finds the JSON cut off. The time bound stays only
    /// as the outer stop, for a reader that stops reading (the memory note
    /// behind `vilago_core::http::get_json_without_key`).
    #[test]
    fn a_model_list_reads_no_more_than_its_limit() {
        use std::io::{Read as _, Write as _};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1", l.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{{\"data\":[{{\"id\":\""
            );
            let started = std::time::Instant::now();
            let piece = vec![b'x'; 8192];
            let enough = vilago_core::http::MODEL_LIST_LIMIT + 64 * 1024;
            let mut written: u64 = 0;
            while written <= enough
                && started.elapsed() < std::time::Duration::from_secs(60)
                && s.write_all(&piece).is_ok()
            {
                written += piece.len() as u64;
            }
        });
        let e = format!("{:#}", ask_openai(&base, None).unwrap_err());
        assert!(
            e.contains(&format!(
                "longer than {} bytes",
                vilago_core::http::MODEL_LIST_LIMIT
            )),
            "{e}"
        );
    }
}
