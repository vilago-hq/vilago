//! What a model can do and what it costs, from the models.dev registry.
//!
//! Three things the harness needs and should not hand-maintain:
//!
//! - **whether a model calls tools at all**, which decides if an agent can be
//!   given one (`docs/feature-map.md`, capability tiers),
//! - **what its tokens cost**, so a budget can be money rather than a count,
//! - **how much context it has**, which is when compaction has to happen.
//!
//! Deliberately not an SDK. It is one GET, a cache file, and the four fields
//! above; a crate that wrapped the whole registry would be a second project.
//!
//! **A declared capability is not a measurement.** `tool_call` here is what the
//! registry says a model supports, which is a different claim from what it does
//! unprompted. MEASURED on this rig: Haiku 4.5 declares tool support and never
//! called one unprompted where Sonnet did, so the claude-code provider's
//! configured `model` is Sonnet.
//! Use `tool_call == false` to rule a model OUT; never read `true` as a promise
//! that memory will work.

use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

/// Where the registry lives. One JSON document, every provider.
pub const REGISTRY_URL: &str = "https://models.dev/api.json";

/// The most of it read: 16 MiB. MEASURED 2026-09-29 at 5,263,829 bytes.
pub const REGISTRY_LIMIT: u64 = 16 * 1024 * 1024;

/// Per-million-token prices, in US dollars.
///
/// The names line up with [`crate::Usage`]'s disjoint fields on purpose, so
/// pricing a turn is a multiply per field rather than a judgement about which
/// vendor counts what.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
pub struct Cost {
    #[serde(default, deserialize_with = "crate::json::null_is_absent")]
    pub input: f64,
    #[serde(default, deserialize_with = "crate::json::null_is_absent")]
    pub output: f64,
    #[serde(default, deserialize_with = "crate::json::null_is_absent")]
    pub cache_read: f64,
    #[serde(default, deserialize_with = "crate::json::null_is_absent")]
    pub cache_write: f64,
}

/// Token ceilings.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
pub struct Limit {
    /// The whole window: prompt plus reply.
    #[serde(default, deserialize_with = "crate::json::null_is_absent")]
    pub context: u64,
    /// The most it will generate in one reply.
    #[serde(default, deserialize_with = "crate::json::null_is_absent")]
    pub output: u64,
}

/// One model, as the registry describes it.
///
/// **Every field reads a present `null` as absent**
/// ([`crate::json::null_is_absent`]): one model's `null` would otherwise fail
/// the whole document, and every model of every provider with it.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Model {
    pub id: String,
    #[serde(default, deserialize_with = "crate::json::null_is_absent")]
    pub name: String,
    /// Whether the model supports tool calling **as declared**. See the module
    /// note: false rules a model out, true does not rule it in.
    #[serde(default, deserialize_with = "crate::json::null_is_absent")]
    pub tool_call: bool,
    #[serde(default, deserialize_with = "crate::json::null_is_absent")]
    pub reasoning: bool,
    #[serde(default, deserialize_with = "crate::json::null_is_absent")]
    pub cost: Cost,
    #[serde(default, deserialize_with = "crate::json::null_is_absent")]
    pub limit: Limit,
    /// What it reads and writes (#539). `Option` rather than `default`, so a
    /// present `null` reads as unknown instead of failing the whole document.
    #[serde(default)]
    pub modalities: Option<Modalities>,
    /// The day it was released, `YYYY-MM-DD`, as models.dev spells it.
    #[serde(default)]
    pub release_date: Option<String>,
}

/// What kinds of input and output a model takes: `"text"`, `"image"`, ...
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Modalities {
    #[serde(default)]
    pub input: Option<Vec<String>>,
    #[serde(default)]
    pub output: Option<Vec<String>>,
}

impl Model {
    /// What one turn cost, in dollars, from disjoint usage.
    ///
    /// Only correct because [`crate::Usage`]'s fields do not overlap. A vendor
    /// that reports the whole prompt with cache as a subset must be normalised
    /// at its adapter's edge first, or the cache read is charged twice.
    pub fn price(&self, u: &crate::Usage) -> f64 {
        let per = |tokens: u64, rate: f64| (tokens as f64) * rate / 1_000_000.0;
        per(u.fresh, self.cost.input)
            + per(u.cache_read, self.cost.cache_read)
            + per(u.cache_written, self.cost.cache_write)
            + per(u.output, self.cost.output)
    }

    /// Whether a prompt of this size still leaves room to answer.
    ///
    /// The failure it exists to stop is a turn that fits the window and has no
    /// room left to reply in, which reads as a model that went quiet.
    pub fn fits(&self, prompt_tokens: u64, want_output: u64) -> bool {
        self.limit.context == 0 || prompt_tokens + want_output <= self.limit.context
    }
}

#[derive(Deserialize)]
struct Provider {
    #[serde(default, deserialize_with = "crate::json::null_is_absent")]
    models: BTreeMap<String, Model>,
    /// The OpenAI-compatible address it is served at, where the registry
    /// gives one (199 of 225 providers on 2026-09-29; not OpenAI's own).
    #[serde(default)]
    api: Option<String>,
}

/// The registry, indexed by provider and then model id.
#[derive(Debug, Default)]
pub struct Catalog {
    by_provider: BTreeMap<String, BTreeMap<String, Model>>,
    /// Each provider's address, for [`Catalog::at_address`].
    api: BTreeMap<String, String>,
}

impl Catalog {
    /// Parse the registry document. No network, so this is what tests use.
    pub fn parse(json: &[u8]) -> Result<Self> {
        let raw: BTreeMap<String, Provider> = serde_json::from_slice(json)
            .context("models.dev registry is not the shape expected")?;
        let api = raw
            .iter()
            .filter_map(|(k, v)| Some((k.clone(), v.api.clone()?)))
            .collect();
        Ok(Self {
            by_provider: raw.into_iter().map(|(k, v)| (k, v.models)).collect(),
            api,
        })
    }

    /// **The one provider served at `base_url`** (#539), compared without a
    /// trailing `/` and without case. `None` when none is, and also when more
    /// than one is: four addresses are listed under two providers each, and
    /// guessing between them is [`Catalog::find`]'s mistake.
    pub fn at_address(&self, base_url: &str) -> Option<&str> {
        let norm = |u: &str| u.trim().trim_end_matches('/').to_ascii_lowercase();
        let want = norm(base_url);
        let mut hits = self
            .api
            .iter()
            .filter(|(_, u)| norm(u) == want)
            .map(|(k, _)| k.as_str());
        let first = hits.next()?;
        hits.next().is_none().then_some(first)
    }

    pub fn providers(&self) -> impl Iterator<Item = &str> {
        self.by_provider.keys().map(String::as_str)
    }

    pub fn is_empty(&self) -> bool {
        self.by_provider.is_empty()
    }

    /// A model under a known provider.
    pub fn get(&self, provider: &str, model: &str) -> Option<&Model> {
        self.by_provider.get(provider)?.get(model)
    }

    /// A model when the provider is not known, resolved to the first provider
    /// in sorted order.
    ///
    /// **Do not price from this.** MEASURED against the live registry:
    /// `find("claude-sonnet-4-6")` returns `302ai`, not `anthropic`, because
    /// aggregators list the same model ids and `302ai` sorts first. Sharing an
    /// id does not mean sharing a price, so a bill computed this way is an
    /// arbitrary reseller's rate. Ambiguity here is the common case, not an
    /// edge: use [`Catalog::providers_for`] to see it, and [`Catalog::get`]
    /// once you know which provider you are actually calling.
    pub fn find(&self, model: &str) -> Option<(&str, &Model)> {
        self.by_provider
            .iter()
            .find_map(|(p, ms)| ms.get(model).map(|m| (p.as_str(), m)))
    }

    /// Every provider offering this model id, sorted.
    ///
    /// The honest answer to "what does this model cost", because the question
    /// has more than one answer and picking one silently is how a budget ends
    /// up measuring a reseller.
    pub fn providers_for(&self, model: &str) -> Vec<(&str, &Model)> {
        self.by_provider
            .iter()
            .filter_map(|(p, ms)| ms.get(model).map(|m| (p.as_str(), m)))
            .collect()
    }

    /// Read a previously saved copy.
    pub fn load(path: &Path) -> Result<Self> {
        let b = std::fs::read(path)
            .with_context(|| format!("reading the model registry cache at {}", path.display()))?;
        Self::parse(&b)
    }
}

#[cfg(feature = "fetch")]
mod net {
    use super::*;
    use std::time::{Duration, SystemTime};

    impl Catalog {
        /// Fetch the registry.
        ///
        /// **Blocking, and it must not be called from inside an async context**
        /// — wrap it in `spawn_blocking` there, the way a turn is. The seam
        /// above this is synchronous for the same reason.
        pub fn fetch() -> Result<Self> {
            Self::parse(&fetch_raw()?)
        }

        /// The cached copy if it is younger than `max_age`, otherwise a fresh
        /// one, written back.
        ///
        /// **A failed refresh falls back to the stale file rather than
        /// failing.** Prices and context windows drift slowly; being offline
        /// should not stop a turn, and a harness that refused to run because a
        /// third-party registry was down would trade a real outage for a
        /// cosmetic one. The caller is told which it got.
        pub fn cached(path: &Path, max_age: Duration) -> Result<(Self, Freshness)> {
            let age = std::fs::metadata(path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok());
            if let Some(a) = age {
                if a < max_age {
                    if let Ok(c) = Self::load(path) {
                        return Ok((c, Freshness::Cached));
                    }
                }
            }
            let fresh = fetch_raw().and_then(|raw| {
                let c = Self::parse(&raw)?;
                Ok((c, raw))
            });
            match fresh {
                Ok((c, raw)) => {
                    if let Some(dir) = path.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    // The bytes that were fetched, not a re-encoding of the
                    // parsed form: the parse drops fields this version does not
                    // read, and writing those back would quietly shrink the
                    // cache into something a later version could not use.
                    let _ = std::fs::write(path, &raw);
                    Ok((c, Freshness::Fetched))
                }
                Err(e) => match Self::load(path) {
                    Ok(c) => Ok((c, Freshness::StaleAfterError(e.to_string()))),
                    Err(_) => Err(e),
                },
            }
        }
    }

    /// One request, shared by both entry points. Separate so `cached` can keep
    /// the bytes it parsed instead of asking twice.
    ///
    /// **Bounded** (#539): no redirect, at most [`REGISTRY_LIMIT`] bytes, and
    /// about a minute. It was a plain blocking GET, whose timeout does not end
    /// a body that keeps arriving.
    fn fetch_raw() -> Result<Vec<u8>> {
        let (status, body) =
            crate::http::get_bounded(REGISTRY_URL, None, REGISTRY_LIMIT, Duration::from_secs(30))?;
        if !(200..300).contains(&status) {
            anyhow::bail!("{REGISTRY_URL} answered {status}");
        }
        Ok(body.into_bytes())
    }

    /// Where a catalog came from. Reported rather than inferred, because "we
    /// are pricing against a registry from some unknown date" is exactly the
    /// kind of thing that should not be silent.
    #[derive(Clone, Debug, PartialEq)]
    pub enum Freshness {
        Cached,
        Fetched,
        /// The refresh failed and this is the old file, with the reason.
        StaleAfterError(String),
    }
}

#[cfg(feature = "fetch")]
pub use net::Freshness;

#[cfg(test)]
mod tests {
    use super::*;

    /// A slice of the real document, same shape, trimmed to what is read.
    const SAMPLE: &[u8] = br#"{
      "anthropic": {
        "id": "anthropic",
        "models": {
          "claude-sonnet-4-6": {
            "id": "claude-sonnet-4-6",
            "name": "Claude Sonnet 4.6",
            "tool_call": true,
            "reasoning": true,
            "cost": {"input": 3, "output": 15, "cache_read": 0.3, "cache_write": 3.75},
            "limit": {"context": 1000000, "output": 128000}
          },
          "claude-haiku-4-5": {
            "id": "claude-haiku-4-5",
            "name": "Claude Haiku 4.5",
            "tool_call": true,
            "cost": {"input": 1, "output": 5},
            "limit": {"context": 200000, "output": 64000}
          }
        }
      },
      "ollama": {
        "id": "ollama",
        "models": {
          "tinyllama": {
            "id": "tinyllama",
            "name": "TinyLlama",
            "tool_call": false,
            "cost": {},
            "limit": {"context": 2048, "output": 512}
          }
        }
      }
    }"#;

    /// **A present `null` is read as absent, and the rest of the document
    /// stands** (deploy's review of #629). None was in models.dev on
    /// 2026-09-30 (8,334 models); before this, one would have failed all of
    /// it.
    #[test]
    fn a_null_in_one_model_fails_nothing() {
        let c = Catalog::parse(
            br#"{
              "p": {"id": "p", "models": {
                "nulls": {"id": "nulls", "name": null, "tool_call": null, "reasoning": null,
                  "cost": {"input": null, "output": null, "cache_read": null, "cache_write": null},
                  "limit": {"context": null, "output": null}},
                "null-blocks": {"id": "null-blocks", "cost": null, "limit": null},
                "good": {"id": "good", "tool_call": true, "cost": {"input": 1, "output": 2},
                  "limit": {"context": 1000, "output": 100}}}},
              "empty": {"id": "empty", "models": null}
            }"#,
        )
        .unwrap();
        let nulls = c.get("p", "nulls").unwrap();
        assert_eq!(
            (nulls.name.as_str(), nulls.tool_call, nulls.reasoning),
            ("", false, false)
        );
        assert_eq!(nulls.cost, Cost::default());
        assert_eq!(nulls.limit, Limit::default());
        assert_eq!(c.get("p", "null-blocks").unwrap().cost, Cost::default());
        let good = c.get("p", "good").unwrap();
        assert!(good.tool_call);
        assert_eq!((good.cost.input, good.limit.context), (1.0, 1000));
    }

    #[test]
    fn a_model_that_cannot_call_tools_is_identifiable_before_an_agent_is_given_any() {
        let c = Catalog::parse(SAMPLE).unwrap();
        assert!(!c.get("ollama", "tinyllama").unwrap().tool_call);
        assert!(c.get("anthropic", "claude-sonnet-4-6").unwrap().tool_call);
    }

    #[test]
    fn a_declared_capability_is_not_a_measurement() {
        // Haiku 4.5 DECLARES tool support and, MEASURED on this rig, never
        // called one unprompted where Sonnet did. So the registry cannot be
        // read as a promise -- it rules models out, not in. This test exists to
        // stop someone later treating tool_call as sufficient.
        let c = Catalog::parse(SAMPLE).unwrap();
        let haiku = c.get("anthropic", "claude-haiku-4-5").unwrap();
        assert!(
            haiku.tool_call,
            "the registry says yes; the rig measured otherwise, and both are true statements \
             about different things"
        );
    }

    #[test]
    fn a_turn_is_priced_from_disjoint_usage_without_charging_the_cache_twice() {
        let c = Catalog::parse(SAMPLE).unwrap();
        let m = c.get("anthropic", "claude-sonnet-4-6").unwrap();
        // The shape that breaks naive accounting: almost all of the prompt was
        // a cache read, at a tenth the input rate.
        let u = crate::Usage {
            fresh: 1_000,
            cache_read: 1_000_000,
            cache_written: 0,
            output: 500,
        };
        // 1000*3/1e6 + 1_000_000*0.3/1e6 + 500*15/1e6
        let want = 0.003 + 0.3 + 0.0075;
        assert!((m.price(&u) - want).abs() < 1e-9, "got {}", m.price(&u));
        // Charging the whole prompt at the input rate instead would be ~333x.
        let naive = (u.input() as f64) * m.cost.input / 1_000_000.0;
        assert!(naive > m.price(&u) * 9.0, "the trap is worth this much");
    }

    #[test]
    fn a_prompt_that_fits_the_window_but_leaves_no_room_to_answer_does_not_fit() {
        let c = Catalog::parse(SAMPLE).unwrap();
        let m = c.get("ollama", "tinyllama").unwrap();
        assert!(m.fits(1_000, 512));
        assert!(
            !m.fits(2_000, 512),
            "2000 + 512 is over the 2048 window, and a reply with no room reads \
             as a model that went quiet"
        );
    }

    #[test]
    fn a_model_can_be_found_without_knowing_its_provider() {
        let c = Catalog::parse(SAMPLE).unwrap();
        let (p, m) = c.find("tinyllama").unwrap();
        assert_eq!(p, "ollama");
        assert_eq!(m.limit.context, 2048);
        assert!(c.find("no-such-model").is_none());
    }

    #[test]
    fn the_same_model_id_under_several_providers_is_several_prices() {
        // MEASURED against the live registry: find("claude-sonnet-4-6") returns
        // 302ai, not anthropic, because aggregators list the same ids and 302ai
        // sorts first. Pricing off find() would bill at an arbitrary reseller's
        // rate. Same shape here with a resold model at a different price.
        let doc = br#"{
          "anthropic": {"id":"anthropic","models":{
            "m1": {"id":"m1","cost":{"input":3,"output":15},"limit":{"context":200000}}}},
          "302ai": {"id":"302ai","models":{
            "m1": {"id":"m1","cost":{"input":9,"output":45},"limit":{"context":200000}}}}
        }"#;
        let c = Catalog::parse(doc).unwrap();
        let all = c.providers_for("m1");
        assert_eq!(all.len(), 2, "two providers, two prices");
        assert_eq!(c.find("m1").unwrap().0, "302ai", "sorted first, not best");
        assert_eq!(c.get("anthropic", "m1").unwrap().cost.input, 3.0);
        assert_eq!(c.get("302ai", "m1").unwrap().cost.input, 9.0);
    }

    /// **A provider is found by the address it is served at** (#539), and
    /// what its models read comes with them. Two providers at one address
    /// is no answer, as the live registry has four of.
    #[test]
    fn a_provider_is_found_by_its_address_and_only_when_it_is_the_only_one() {
        let doc = br#"{
          "deepseek": {"id":"deepseek","api":"https://api.deepseek.com","models":{
            "deepseek-chat": {"id":"deepseek-chat","tool_call":true,
              "limit":{"context":128000,"output":8192},
              "modalities":{"input":["text"],"output":["text"]}}}},
          "vision": {"id":"vision","api":"https://api.vision.example/v1/","models":{
            "v1": {"id":"v1","modalities":{"input":["text","image"]}},
            "v2": {"id":"v2","modalities":null},
            "v3": {"id":"v3","modalities":{"input":null}}}},
          "twin-a": {"id":"twin-a","api":"https://twin.example/v1","models":{}},
          "twin-b": {"id":"twin-b","api":"https://twin.example/v1","models":{}},
          "no-address": {"id":"no-address","models":{}}
        }"#;
        let c = Catalog::parse(doc).unwrap();
        assert_eq!(c.at_address("https://api.deepseek.com"), Some("deepseek"));
        assert_eq!(
            c.at_address("HTTPS://api.vision.example/v1"),
            Some("vision"),
            "no trailing slash, other case"
        );
        assert_eq!(c.at_address("https://twin.example/v1"), None, "two there");
        assert_eq!(c.at_address("http://localhost:11434/v1"), None);
        let reads = |p: &str, m: &str| {
            c.get(p, m)
                .unwrap()
                .modalities
                .clone()
                .and_then(|x| x.input)
        };
        assert_eq!(reads("vision", "v1").unwrap(), ["text", "image"]);
        assert_eq!(reads("deepseek", "deepseek-chat").unwrap(), ["text"]);
        assert_eq!(reads("vision", "v2"), None, "a present null is unknown");
        assert_eq!(reads("vision", "v3"), None);
    }

    #[test]
    fn an_unreadable_registry_is_an_error_not_an_empty_catalog() {
        // Same rule as the timeline and the task store: silently reporting
        // "this model is unknown" for every model would look like a registry
        // that simply has nothing in it.
        assert!(Catalog::parse(b"not json").is_err());
        assert!(Catalog::parse(b"{}").unwrap().is_empty());
    }

    /// Hits the real registry. Ignored so the gate stays offline; run with
    /// `cargo test -p vilago-core -- --ignored live_registry`.
    ///
    /// A positive control for the parse: the sample above is a slice this
    /// repository wrote, so on its own it only proves the code agrees with
    /// itself.
    #[cfg(feature = "fetch")]
    #[test]
    #[ignore = "network"]
    fn live_registry_parses_and_has_the_fields_the_harness_reads() {
        let c = Catalog::fetch().expect("fetch models.dev");
        assert!(
            c.providers().count() > 50,
            "got {} providers",
            c.providers().count()
        );
        let (p, m) = c
            .find("claude-sonnet-4-6")
            .or_else(|| c.find("gpt-5.5"))
            .expect("a well-known model is in the registry");
        assert!(m.limit.context > 0, "{p} reported no context window");
        assert!(m.cost.output > 0.0, "{p} reported no output price");
        eprintln!(
            "{p}/{}: context={} tool_call={} in=${}/M out=${}/M",
            m.id, m.limit.context, m.tool_call, m.cost.input, m.cost.output
        );
    }
}
