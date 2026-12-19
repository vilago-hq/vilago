//! **Every model each provider says it serves** (#496), for the Agent Config
//! card's model step (`docs/designs/2026-09-29-agent-config-card.md` §E).
//!
//! Filled by the same asks as the effort ladders, `ladders::ask_a_provider`,
//! which returns both: at boot for a live provider with no list here, by
//! `vilago models`, and by [`catalogue_for`] when the card wants a list that
//! is missing or older than [`MAX_AGE_SECS`]. Kept as `models.json` beside
//! `efforts.json`, keyed by [`key`].
//!
//! A model the provider does not list cannot be offered, and nothing here
//! invents one. Anthropic's models are offered like any other (Yuki,
//! 2026-09-30); they were left out from #496 until then.

use crate::config;
use crate::efforts;
use crate::ladders::ask_a_provider;
use crate::ladders::record_ladder;
use crate::ladders::Asking;
use anyhow::Context as _;
use anyhow::Result;
use serde::Deserialize;
use serde::Serialize;
use std::path::Path;
use std::path::PathBuf;

/// **How old a list may be before the card asks the provider again**: a day.
/// Chosen, not measured -- OpenRouter adds models weekly, and a Claude Code
/// ask is a CLI run of up to 90 seconds, so a list is asked for at most once a
/// day per provider, and only when a card wants it.
pub(crate) const MAX_AGE_SECS: u64 = 24 * 3600;

/// **Which facts a list on disk records** (#625). 1 adds each model's output
/// kinds, reasoning, release date and price, which the card's filters read.
/// 2 adds codex's windows (#2187), which a codex turn compacts by.
/// A list recorded with fewer is asked for again, however young, so the card
/// has them on the first visit after an upgrade.
pub(crate) const FACTS: u32 = 2;

/// **The models `evals/` has measured**, by the id each was measured under:
/// the card marks them "in our evals" (#625). Read from `evals/` on
/// 2026-09-30; add one when an eval measures it.
pub(crate) const MEASURED: &[&str] = &[
    "deepseek/deepseek-v4.1-flash",
    "google/gemini-2.5-flash-lite",
    "openai/gpt-5.5",
    "qwen/qwen3.7-flash",
    "z-ai/glm-5.3-flash",
];

/// The lists on disk, keyed by [`key`].
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Catalogues {
    #[serde(default)]
    pub(crate) by_provider: std::collections::BTreeMap<String, Catalogue>,
}

/// One provider's list, and when it was asked for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Catalogue {
    pub(crate) models: Vec<efforts::Listed>,
    pub(crate) fetched_at: u64,
    /// [`FACTS`] when it was recorded; 0 for a list recorded before #625.
    #[serde(default)]
    pub(crate) facts: u32,
}

pub(crate) fn path(home: &Path) -> PathBuf {
    home.join("models.json")
}

/// **A provider's key here: its name, after its owner's when it is a
/// person's own.** A person's provider can share a name with the install's
/// and point somewhere else -- their own Ollama, their own key -- and its list
/// is its own. The install's is the bare name.
pub(crate) fn key(owner: Option<&vilago_core::HumanId>, name: &str) -> String {
    match owner {
        Some(h) => format!("{}/{name}", h.0),
        None => name.to_string(),
    }
}

impl Catalogues {
    /// `Ok(None)` when there is no file yet, and `Err` when there is one that
    /// cannot be read -- `efforts::Ladders::load`'s rule, for the same reason.
    pub(crate) fn load(home: &Path) -> Result<Option<Self>> {
        let p = path(home);
        let b = match std::fs::read(&p) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("reading {}", p.display())),
        };
        serde_json::from_slice(&b)
            .map(Some)
            .with_context(|| format!("{} is not a readable model list", p.display()))
    }

    /// Read, change and write under one lock, as `efforts::Ladders::update`.
    pub(crate) fn update<F>(home: &Path, change: F) -> Result<Self>
    where
        F: FnOnce(Result<Option<Self>>) -> Result<Self>,
    {
        let lock = vilago_core::atomic::Locked::take(&path(home))?;
        let next = change(Self::load(home))?;
        lock.replace(&serde_json::to_vec_pretty(&next)?, None)?;
        Ok(next)
    }
}

/// Put one provider's list on disk, **keeping everyone else's**.
pub(crate) fn record(
    home: &Path,
    key: &str,
    models: Vec<efforts::Listed>,
    fetched_at: u64,
) -> Result<()> {
    Catalogues::update(home, |now| {
        let mut all = now?.unwrap_or_default();
        all.by_provider.insert(
            key.to_string(),
            Catalogue {
                models,
                fetched_at,
                facts: FACTS,
            },
        );
        Ok(all)
    })
    .map(|_| ())
}

/// **What `models.json` says about one model** (#539), for a turn to be
/// built with. Read only: a turn never asks a provider, because a network
/// fetch inside the turn would be a new way for it to fail
/// (`turn_routed.rs`). `None` when the provider's list is missing or does not
/// have the model. `owner` is the provider's payer, as [`key`] takes it.
pub(crate) fn facts(
    home: &Path,
    owner: Option<&vilago_core::HumanId>,
    name: &str,
    model: &str,
) -> Option<efforts::Listed> {
    Catalogues::load(home)
        .ok()
        .flatten()?
        .by_provider
        .get(&key(owner, name))?
        .models
        .iter()
        .find(|m| m.id == model)
        .cloned()
}

/// One model, as the card offers it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Offer {
    /// The model as the list describes it: its id, its name, and whatever
    /// facts the provider or models.dev gave.
    pub(crate) model: efforts::Listed,
    /// The levels the provider named for it (`efforts.json`): `None` when it
    /// named none, `Some(empty)` when it said the model takes no effort.
    pub(crate) efforts: Option<Vec<String>>,
    /// Whether it is one of [`MEASURED`].
    pub(crate) measured: bool,
}

/// What the card is shown for one provider.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Offered {
    pub(crate) models: Vec<Offer>,
    /// When the list was asked for; `None` when there is none at all.
    pub(crate) fetched_at: Option<u64>,
    /// Why the list is missing or old, when it is: the ask failed, or one is
    /// already under way.
    pub(crate) error: Option<String>,
    /// Whether the card can ask this provider's speeds
    /// ([`crate::speeds::speeds_for`]): OpenRouter, with a key (#632).
    pub(crate) speeds: bool,
}

/// **The models `person` may pick from on their provider `name`** (#496).
///
/// - The provider is resolved among `person`'s own choices
///   (`Choices::for_person`): the install's, their own, and what they added
///   from chat. Another person's is refused by name, not asked.
/// - A list younger than [`MAX_AGE_SECS`] and recorded with every one of
///   [`FACTS`] is used as it is. Otherwise the
///   provider is asked -- the same ask as the effort ladders, recording both
///   -- unless an ask of it is already under way, and then the list on disk,
///   however old, is used with a note saying so.
/// - Each model carries the effort levels recorded for it.
///
/// **Blocking**: asking can be a CLI run of up to 90 seconds.
pub(crate) fn catalogue_for(
    home: &Path,
    cfg: &config::Config,
    person: &vilago_core::HumanId,
    name: &str,
    now: u64,
) -> Result<Offered> {
    let choices = crate::providers::Choices::for_person(home, cfg, person)?;
    let Some(chosen) = choices.get(name, None) else {
        anyhow::bail!(
            "{name} is not a provider {} may use; theirs are {}",
            person.0,
            choices.names()
        );
    };
    let k = key(chosen.paid_by.as_ref(), name);
    let on_disk = Catalogues::load(home)
        .ok()
        .flatten()
        .and_then(|c| c.by_provider.get(&k).cloned());
    let (models, fetched_at, error) = match on_disk {
        Some(c) if c.facts >= FACTS && now.saturating_sub(c.fetched_at) < MAX_AGE_SECS => {
            (c.models, Some(c.fetched_at), None)
        }
        old => {
            let (was, was_at) = match old {
                Some(c) => (c.models, Some(c.fetched_at)),
                None => (Vec::new(), None),
            };
            match Asking::claim(home, &k) {
                None => (
                    was,
                    was_at,
                    Some(format!("{name} is being asked for its models already")),
                ),
                Some(_claim) => match ask_a_provider(&chosen.provider, &chosen.base, home) {
                    Ok(answer) => {
                        let models = answer.models.clone();
                        if let Err(e) = record(home, &k, answer.models, now) {
                            eprintln!("vilago: could not record {name}'s models: {e:#}");
                        }
                        if let Err(e) = record_ladder(home, &k, answer.rungs) {
                            eprintln!("vilago: could not record {name}'s effort levels: {e:#}");
                        }
                        (models, Some(now), None)
                    }
                    Err(e) => (
                        was,
                        was_at,
                        Some(format!("{name} could not be asked: {e:#}")),
                    ),
                },
            }
        }
    };
    let ladders = efforts::Ladders::load(home)
        .ok()
        .flatten()
        .unwrap_or_default();
    let models = models
        .into_iter()
        .map(|m| Offer {
            efforts: ladders.rungs(&k, &m.id).map(<[String]>::to_vec),
            measured: MEASURED.contains(&m.id.as_str()),
            model: m,
        })
        .collect();
    // Asked of a key file at most: no request.
    let speeds = match &chosen.provider {
        config::Provider::OpenaiCompatible { base_url, .. } => {
            vilago_core::http::is_openrouter(base_url)
                && matches!(chosen.provider.api_key(&chosen.base), Ok(Some(_)))
        }
        _ => false,
    };
    Ok(Offered {
        models,
        fetched_at,
        error,
        speeds,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::refuse_an_effort_the_model_does_not_have;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// A stand-in `/models`, counting what it is asked: `body` to a request
    /// carrying `Authorization: Bearer <key>`, 401 to one without.
    fn models_at(key: &'static str, body: &'static str) -> (String, Arc<AtomicUsize>) {
        use std::io::{Read as _, Write as _};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let asked = Arc::new(AtomicUsize::new(0));
        let counted = asked.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { return };
                let mut buf = [0u8; 8192];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                // **Only the ask this stub is for is counted** (#591). A port
                // on the test machine is not this test's alone: in the full
                // gate on base, a_persons_providers_are_theirs counted 3 asks
                // where it made 1 -- the stray connections the key card's
                // Ollama stub already guards against by its path (MEASURED
                // there on 2026-09-27).
                let line = req.lines().next().unwrap_or("");
                if line.starts_with("get ") && line.contains("/models ") {
                    counted.fetch_add(1, Ordering::SeqCst);
                }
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
        (base, asked)
    }

    const LIST: &str = r#"{"data":[
        {"id":"anthropic/claude-x","name":"Claude X"},
        {"id":"z-ai/glm","name":"GLM","reasoning":{"supported_efforts":["low","high"]}},
        {"id":"plain/m"}]}"#;

    fn home_with(tag: &str, providers: &str) -> (PathBuf, config::Config) {
        let home = vilago_core::test_support::scratch(&format!("catalogues-{tag}"));
        std::fs::write(home.join("config.toml"), providers).unwrap();
        let cfg = crate::providers::load_config(&home).unwrap();
        (home, cfg)
    }

    fn yuki() -> vilago_core::HumanId {
        vilago_core::HumanId("yuki".into())
    }

    fn ids(o: &Offered) -> Vec<&str> {
        o.models.iter().map(|m| m.model.id.as_str()).collect()
    }

    /// **What Yuki is offered on an OpenRouter provider**: every model it
    /// lists, Anthropic's included, each with the levels it named, asked for
    /// once with the key and kept for a day; after that, asked again.
    #[test]
    fn a_list_is_asked_for_once_a_day_with_the_key() {
        let (base, asked) = models_at("sk-cat", LIST);
        let (home, cfg) = home_with(
            "openrouter",
            &format!(
                "[providers.cat-or]\nkind = \"openai-compatible\"\n\
                 base_url = \"{base}/openrouter/api/v1\"\napi_key = \"sk-cat\"\nmodel = \"z-ai/glm\"\n"
            ),
        );
        let now = 1_000_000;
        let o = catalogue_for(&home, &cfg, &yuki(), "cat-or", now).unwrap();
        assert_eq!(
            ids(&o),
            ["anthropic/claude-x", "z-ai/glm", "plain/m"],
            "{o:?}"
        );
        assert_eq!(o.error, None);
        assert_eq!(o.fetched_at, Some(now));
        assert_eq!(
            o.models[1],
            Offer {
                model: efforts::Listed {
                    id: "z-ai/glm".into(),
                    name: Some("GLM".into()),
                    ..Default::default()
                },
                efforts: Some(vec!["low".into(), "high".into()]),
                measured: false,
            }
        );
        assert_eq!(o.models[2].efforts, None, "nothing named, nothing invented");
        assert_eq!(asked.load(Ordering::SeqCst), 1);

        let again = catalogue_for(&home, &cfg, &yuki(), "cat-or", now + 60).unwrap();
        assert_eq!(again, o, "within a day, the list on disk");
        assert_eq!(asked.load(Ordering::SeqCst), 1, "and not asked again");

        let later = now + MAX_AGE_SECS + 1;
        let fresh = catalogue_for(&home, &cfg, &yuki(), "cat-or", later).unwrap();
        assert_eq!(fresh.fetched_at, Some(later));
        assert_eq!(asked.load(Ordering::SeqCst), 2, "a day later, asked again");
    }

    /// **A list recorded before the facts the card reads is asked for again**
    /// (#625), however young: otherwise the first visit after an upgrade
    /// would show up to a day of a list with no dates or prices.
    #[test]
    fn a_list_recorded_without_the_facts_is_asked_for_again() {
        let (base, asked) = models_at("sk-old", LIST);
        let (home, cfg) = home_with(
            "old-facts",
            &format!(
                "[providers.cat-old]\nkind = \"openai-compatible\"\n\
                 base_url = \"{base}/v1\"\napi_key = \"sk-old\"\nmodel = \"z-ai/glm\"\n"
            ),
        );
        let now = 1_000_000;
        // As a build before #625 wrote it: no `facts`.
        std::fs::write(
            path(&home),
            format!(
                r#"{{"by_provider":{{"cat-old":{{"models":[{{"id":"stale/m"}}],"fetched_at":{now}}}}}}}"#
            ),
        )
        .unwrap();
        let o = catalogue_for(&home, &cfg, &yuki(), "cat-old", now + 60).unwrap();
        assert_eq!(asked.load(Ordering::SeqCst), 1, "asked, a minute old");
        assert!(!ids(&o).contains(&"stale/m"), "{o:?}");
        catalogue_for(&home, &cfg, &yuki(), "cat-old", now + 120).unwrap();
        assert_eq!(asked.load(Ordering::SeqCst), 1, "and then kept for a day");
    }

    /// **Another person's provider is refused by name and never asked**, and
    /// a person's own provider named like the install's has its own list.
    #[test]
    fn a_persons_providers_are_theirs() {
        let (install, install_asked) = models_at("sk-install", r#"{"data":[{"id":"install/m"}]}"#);
        let (sams, sams_asked) = models_at("sk-sam", r#"{"data":[{"id":"sam/m"}]}"#);
        let (home, cfg) = home_with(
            "people",
            &format!(
                "[providers.cat-shared]\nkind = \"openai-compatible\"\n\
                 base_url = \"{install}/v1\"\napi_key = \"sk-install\"\nmodel = \"install/m\"\n"
            ),
        );
        let sam_dir = config::Config::person_dir(&home, "sam");
        std::fs::create_dir_all(&sam_dir).unwrap();
        std::fs::write(
            config::Config::person_path(&home, "sam"),
            format!(
                "[providers.cat-shared]\nkind = \"openai-compatible\"\n\
                 base_url = \"{sams}/v1\"\napi_key = \"sk-sam\"\nmodel = \"sam/m\"\n\n\
                 [providers.cat-sams-only]\nkind = \"openai-compatible\"\n\
                 base_url = \"{sams}/v1\"\napi_key = \"sk-sam\"\nmodel = \"sam/m\"\n"
            ),
        )
        .unwrap();
        let sam = vilago_core::HumanId("sam".into());

        let e = format!(
            "{:#}",
            catalogue_for(&home, &cfg, &yuki(), "cat-sams-only", 1).unwrap_err()
        );
        assert!(e.contains("not a provider yuki may use"), "{e}");
        assert_eq!(sams_asked.load(Ordering::SeqCst), 0, "and never asked");

        let yukis = catalogue_for(&home, &cfg, &yuki(), "cat-shared", 1).unwrap();
        let sams_view = catalogue_for(&home, &cfg, &sam, "cat-shared", 1).unwrap();
        assert_eq!(ids(&yukis), ["install/m"]);
        assert_eq!(ids(&sams_view), ["sam/m"], "Sam's own, not the install's");
        assert_eq!(install_asked.load(Ordering::SeqCst), 1);
        assert_eq!(sams_asked.load(Ordering::SeqCst), 1);
        let on_disk = Catalogues::load(&home).unwrap().unwrap();
        assert!(on_disk.by_provider.contains_key("cat-shared"));
        assert!(on_disk.by_provider.contains_key("sam/cat-shared"));
    }

    /// **Each owner's effort levels are their own** (#511): the install's
    /// `cat-levels` and Sam's own `cat-levels` serve the same model with
    /// different levels, and asking one does not overwrite the other. An
    /// effort is then checked against its own owner's levels.
    #[test]
    fn each_owners_effort_levels_are_their_own() {
        let (install, _) = models_at(
            "sk-lv-install",
            r#"{"data":[{"id":"m","reasoning":{"supported_efforts":["low","high"]}}]}"#,
        );
        let (sams, _) = models_at(
            "sk-lv-sam",
            r#"{"data":[{"id":"m","reasoning":{"supported_efforts":["max"]}}]}"#,
        );
        let block = |base: &str, key: &str| {
            format!(
                "[providers.cat-levels]\nkind = \"openai-compatible\"\n\
                 base_url = \"{base}/v1\"\napi_key = \"{key}\"\nmodel = \"m\"\n"
            )
        };
        let (home, cfg) = home_with("levels", &block(&install, "sk-lv-install"));
        std::fs::create_dir_all(config::Config::person_dir(&home, "sam")).unwrap();
        std::fs::write(
            config::Config::person_path(&home, "sam"),
            block(&sams, "sk-lv-sam"),
        )
        .unwrap();
        let sam = vilago_core::HumanId("sam".into());
        // The install's first, then Sam's: before, the second overwrote the first.
        let yukis = catalogue_for(&home, &cfg, &yuki(), "cat-levels", 1).unwrap();
        let sams_view = catalogue_for(&home, &cfg, &sam, "cat-levels", 1).unwrap();
        assert_eq!(
            yukis.models[0].efforts,
            Some(vec!["low".into(), "high".into()])
        );
        assert_eq!(sams_view.models[0].efforts, Some(vec!["max".into()]));
        let again = catalogue_for(&home, &cfg, &yuki(), "cat-levels", 2).unwrap();
        assert_eq!(
            again.models[0].efforts, yukis.models[0].efforts,
            "Sam's did not overwrite the install's"
        );

        let provider = cfg.providers["cat-levels"].clone();
        let high = vilago_core::Effort::new("high");
        let max = vilago_core::Effort::new("max");
        assert!(refuse_an_effort_the_model_does_not_have(
            &home,
            None,
            "cat-levels",
            &provider,
            Some(&high)
        )
        .is_ok());
        assert!(refuse_an_effort_the_model_does_not_have(
            &home,
            None,
            "cat-levels",
            &provider,
            Some(&max)
        )
        .is_err());
        assert!(refuse_an_effort_the_model_does_not_have(
            &home,
            Some(&sam),
            "cat-levels",
            &provider,
            Some(&max)
        )
        .is_ok());
        assert!(refuse_an_effort_the_model_does_not_have(
            &home,
            Some(&sam),
            "cat-levels",
            &provider,
            Some(&high)
        )
        .is_err());
    }

    /// **A list is recorded beside the others**, not over them.
    #[test]
    fn a_list_is_recorded_beside_the_others() {
        let home = vilago_core::test_support::scratch("catalogues-record");
        let m = |id: &str| efforts::Listed {
            id: id.into(),
            name: None,
            ..Default::default()
        };
        record(&home, "a", vec![m("a1")], 1).unwrap();
        record(&home, &key(Some(&yuki()), "b"), vec![m("b1")], 2).unwrap();
        let all = Catalogues::load(&home).unwrap().unwrap();
        assert_eq!(all.by_provider["a"].models, vec![m("a1")]);
        assert_eq!(all.by_provider["yuki/b"].fetched_at, 2);
    }
}
